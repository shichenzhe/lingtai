# 部署与运维（deployment）

中文 | [English](deployment.md)

> **定位**：本文件是 LingTai 存储运维与部署形态的权威文档——备份与灾备、PG 三件套部署、图引擎适配层、PG 单写者守卫、凭证与日志面安全（token/cookie/DSN）及 doctor、export/清理运维面，以及单机/团队/集群三种部署形态与待人工验收清单。配置键参考见 [configuration.md](configuration.md)；测试容器环境见 [testing.md](testing.md)。

## 1. 备份与灾备

- **备份**：`[backup] strategy="snapshot" interval_secs=300 keep=24`——SQLite 文件快照滚动保留；PG 走 `pg_dump -Fc`（密码经 **PGPASSWORD env** 不进 argv；pg_dump 路径可经 PG_DUMP_BIN 覆盖；缺失启动 warn）。快照两后端同走**临时名 + rename 原子写**（强退/断电至多留 `.tmp` 残留——正式名要么完整要么不在）。**pg_search 形态灾备**：dump 产物内嵌 bm25 索引 DDL 与扩展项——恢复目标库必须具备 pg_search ≥ 0.25 + `shared_preload_libraries='pg_search'`（否则 restore 建索引处硬失败，正确拦下"恢复到跑不了 BM25 的库"）；paradedb 镜像全新库 restore 的 `schema "paradedb" already exists` 为已知良性 ignore。恢复链路有验收冒烟（accept-m3 段 B：dump → 全新库 restore → connect → bm25 命中；脚本体系见 [testing.md](testing.md)）。

## 2. PostgreSQL 三件套部署

- **PG 三件套部署**：三形态——paradedb 官方镜像（自带 pg_search+pgvector+preload）/ 既有 PG 装 deb/rpm/pkg（PG15+，`shared_preload_libraries='pg_search'` 必需）/ 托管 PG 无法 preload → `bm25_backend="tantivy"` 逃生舱。connect 教义：`CREATE EXTENSION IF NOT EXISTS pg_search` + extversion ≥ 0.25 代际门 + v9 索引自愈。部署形态全景见本文 §7；团队模板 `config.server.example.toml` 的键位说明见 [configuration.md](configuration.md)。

最小 PG 配置（dsn 缺失 / 连不上启动**明确报错，绝不回退 sqlite**）：

```toml
[storage]
backend = "postgres"
data_dir = "./data"            # pg_search 模式下仅承载快照目录

[storage.postgres]
dsn = "postgresql://user:pass@host:5432/lingtai"
max_pool = 8                   # bm25_backend 缺省 pg_search；"tantivy" = 显式逃生舱
```

## 3. 图引擎适配层（GraphBackend）

- **图引擎适配层**：`GraphBackend` 独立 trait（`graph_neighborhood` / `sync_edges` / `rebuild_graph` 三法）三实现——**RelationalGraph**（递归 CTE，双后端通用，缺省零漂移）、**AgeGraph**（Apache AGE openCypher，PG 同库同事务强一致镜像；openCypher 无参数绑定——字符串值经 `cypher_escape` 转义拼接，seed id 走白名单）、**Neo4jGraph**（neo4rs bolt 原生 `$param` 绑定——注入结构性闭死；跨服务**最终一致**：边写经 `EdgeMirrorHook` 追写镜像，失败 warn + 计数不回滚，启动 rebuild 全量收敛；hops 钳 1..=2 白名单两条字面语句分派）。**memory_edges 表恒为事实源**：图引擎只作查询面镜像，节点元数据实时自 memories 表装配；检索融合路径零触碰。**图/存储后端解耦**：权威键 `[storage.graph] graph_backend`（未设回落 `[storage.postgres] graph_backend`），`"neo4j"` 与存储正交（sqlite/PG + Neo4j 均合法；sqlite+age 启动拒绝——同库同事务前提），`[storage.graph.neo4j] {uri,user,password}` 三键必填。三实现同数据同查询集合一致由真容器用例锁定（容器矩阵见 [testing.md](testing.md)）。

## 4. PG 单写者守卫

- **PG 单写者守卫**：PG 形态 connect 成功 = 已取 session advisory lock（专用守卫连接长持）；同库第二个抢锁实例启动 fail-fast 明确报错——机器级互斥强制（集群角色拆分将语义自「一库一 serve」降位为「一库一调度器持有者」：`role=api` 副本走无守卫连接可与持锁者并存，见 §7 形态 C；守卫恒占 max_pool 1 条）。**周期探活**：serve 启动 spawn 周期任务（缺省 30s，`guard_probe_secs` 可配，0 = 关闭）经守卫连接自检 `pg_locks` 锁持有（既探活又验锁在，探针 10s 超时封顶），失联/失锁/超时 → `error!` + `exit(1)` fail-closed（宁可停服不可双写）；成功静默零日志。部署注记：勿对 lingtai 角色开 `idle_session_timeout`（静默掐守卫 = split-brain 窗口）。SQLite 形态零触碰（tantivy 文件锁）。

## 5. 凭证与日志面安全及 doctor

- **凭证与日志面（`?token=`，M54 SEC-4）**：在任意页面带 `?token=<t>` 命中一次换取 cookie 是浏览器登录的官方姿势，而 query string 的旅程远不止地址栏——**服务端 access log**（反向代理缺省 `combined` 格式完整记录请求行）与**浏览器历史/书签**都会留存明文 token；换发后的 redirect 剥参只救地址栏，救不了日志。缓解按杠杆排序：
  - **日志不落 query string**：随仓 `environments/cluster/nginx.conf` 显式声明 `log_format`，以 `$uri`（归一化路径）替代 `$request`（完整请求行）——token 参数不进 access log（样例受 serve 静态测试锁定）；自管反代照抄同款配方——log_format 中不得出现 `$request`/`$args`。
  - **凭证不走 URL**：配置 `[auth.ldap]` 后人类走 `/login` 表单或 CLI `lingtai login`（密码在 POST body / 隐藏读，永不进 URL）；`?token=` 留给程序化/书签用法。
  - **压缩暴露窗口**：login 可选 TTL——REST body 键 `expires_in_secs` / CLI `lingtai login --ttl-secs`——签短寿命 token（服务端钳 60 秒..365 天；缺省 = 永久，零漂移）。见 [configuration.md](configuration.md) §1a。
- **无鉴权启动警告（SEC-2）**：未配置 `auth_token` **且** bind 非回环（缺省 `0.0.0.0:8420` 即命中）时启动打一行 warn 指路 `[server] auth_token`——「内网信任期」定位的显性化：无鉴权亮全网卡就该有提示。配置鉴权（token 或 LDAP 块）或改回环监听即静默；三个已鉴权形态恒不警。
- **cookie Secure 标记（SEC-3）**：TLS 终结在反代的部署设 `[server] cookie_secure = true`——登录 cookie（`?token=` 换发与 `/login` 表单两流）追加 `Secure`（仅经 HTTPS 发送）。纯 HTTP 勿开（浏览器拒收 Secure cookie，登录失效）。键参考见 [configuration.md](configuration.md) §1。
- **DSN 安全**：日志/错误链全程 `redact_dsn`；`strip_dsn_password` 用于展示。
- **静态加密（T-8 裁定：应用层递延，磁盘层兜底为配方）**：自托管同类（开源 mem0/Zep）同样不内置应用层列加密——安全边界下放部署层（磁盘/卷加密），云 KMS 属托管 SaaS 形态。对灵台停在部署层的结构性理由：**检索语料即秘密**——transcripts/memory 正文恰是 BM25 与向量索引必须直视的内容，加密列无法参与任一索引（应用层列加密在灵台适用面近乎空集；凭证已 sha256 哈希不落明文）。SQLCipher 形态的整库加密又只覆盖 SQLite 无 PG 等价物，破双后端等价铁则。配方：宿主开全盘/卷加密（FileVault/LUKS/云卷加密按环境取）+ 收紧 `data_dir` 文件系统权限；传输面 TLS 仍归反向代理（§7）。
- **doctor**：探测 serve 健康（连通/索引/鉴权三态行；黑洞地址 5s 超时判 FAIL 不挂起）。

## 6. export 与残留清理

- **export**：Markdown 逃生舱（按 scope/status 导出记忆层；`--with-transcripts` opt-in 追加 T0 原文——`--transcript-max-chars` 缺省 24000 沿 dream 24k 口径、0 不截断，截断行标 `truncated`/`chars_total` 不静默；`--owner <u>`（M56）过滤为该用户的 `personal:<u>` 全 status 记忆 + owner=u transcripts——与 REST 导出端点同款投影 DAO；本地直读 = 文件系统权限即授权）。UI 侧 `/ui/export` 页 + `/ui/export/download` 单文件下载（逐条口径与 CLI 同源复用）。
- **cleanup-tmp.sh**（已归档 `scripts/archive/`——随两轮脚本精简裁定）：残留清理（dry-run 缺省；`--yes <path>` + `--count N` 锁 + 24h 年龄保护）。

### per-user GDPR / 离职 runbook（M56）

per-user 面 = `GET /api/users/{u}/export`（超管或本人；jsonl|md）+ `POST /api/users/{u}/purge`（仅超管；body `{"scope":"memories"|"full"}`，缺省 memories）；CLI `lingtai export --owner <u>` 是导出的 sqlite 本地直读对齐面。建议顺序：

1. **先 export**（Art.20 可携带权——删除前先归档导出件）：`?format=jsonl` 机器可读全字段形态、`md` 人类可读形态；bundle 覆盖全 status——pending/conflict/archived 含。
2. **后 purge**：`memories` 档 = `personal:<u>` 子树（记忆 + 版本链 + 向量 + 触碰边 + personal 实体图谱）；`full` 档加 transcripts（owner=u）+ handoffs（from/to）。共享 project/team 资产按设计不删；events 审计流匿名化、恒不删。幂等——重跑答全 0 计数 + 再落一条 tombstone。
3. **离职终态** = purge **再** 既有 `DELETE /api/users/{u}`（DELETE 级联 user_tokens/scope_acl；只 purge 不删号 = 账号行保留的「重置」语义，R-M56-8）。
4. **tombstone 查证**：每次 purge 在同事务落一条 `user.purged` 事件行（actor = 操作超管；payload = scope + 十键 counts + `username_purged` = `human:purged:<sha8>`）——合规用的处理记录；双后端查 events 表即得，如 `sqlite3 data/lingtai.db "select at, actor, payload from events where kind='user.purged'"`（PG：events 表同谓词）。
5. **索引补偿指引**：DB 提交是事实源。serve 日志出现 purge 索引清理 warn（tantivy）时，用原命中关键词做 search 探针——残留文档由下次 serve 重启清除（启动时按 memories 表全量重建 tantivy 索引）；pg_search 部署无须动作（BM25 行内联表行、随 DELETE 同死）。AGE/Neo4j 图引擎部署形态下，purge 对 `memory_edges`/entities 的原生 DELETE 不经过边镜像写钩子，镜像侧行可能残留：REST 面自愈（节点元数据从 memories/entities 表侧实时装配、端点剔除源行已缺席的行），但 DB 级镜像残留须重建——现成补偿口是 `rebuild_graph`，AGE 与 Neo4j 均在 serve 启动时全量执行（重启即把镜像收敛回邻接表事实源）。

## 7. 部署形态

**形态 A 单机**：`lingtai serve`（sqlite）+ Claude Code hooks 指本机（接入物见 [integrations.md](integrations.md)）；`lingtai local` 8421 网关可选。

**形态 B 团队**：服务器 PG 三件套（事实表 + pgvector + pg_search——paradedb 镜像 / deb+rpm+pkg + preload / 托管 PG 走 tantivy 逃生舱，见本文 §2），`config.server.example.toml` 模板；成员配 `~/.lingtai/config.toml`（server_url+token）+ watch 同步（见 [integrations.md](integrations.md)）；管理员用 UI 审核/ACL。同一 PG 库只跑一个 serve 实例（session advisory lock 启动强制，第二实例明确报错退出——见本文 §4 单写者守卫）。多团队 runbook 按序：建号 → 成员持本人 token 走 local 网关 → 开门禁（`[governance] require_approval`）→ 落 ACL → project-team 映射。**接企业 LDAP/AD 时（M50）**：服务端配置加 `[auth.ldap]` 段（键表与启动校验六条见 [configuration.md](configuration.md) §1a；直绑 `dn_template` 或服务账号搜索，目录允许哪种形态问目录管理员），账号流随之倒转——成员**自助接入**：每台机器 `lingtai login`（用户名+密码 → JIT 建号，恒非超管，token 落本机 `[client] auth_token`），替代管理员「建号 → 发 token」的逐人循环；token 多枚并存（v16 `user_tokens`——一机一枚，`/users` 页可单枚吊销）；超管只能由既有超管在 `/users` 页授予（PATCH is_admin）——LDAP 登录路径本身不提供任何提权；禁用账号（登录 403）与吊销即时生效。

**形态 C 集群（集群角色拆分；读/并发扩容）**：「无状态 api 副本 × N + 单例 worker」范式（业界同构：GitLab web+Sidekiq / Mastodon / Django+Celery），落在形态 B 的 PG 三件套之上——共享 PG 恒为唯一事实源，后台调度任务收口到唯一 worker。角色键 `[server] role`（`all` / `api` / `worker`，缺省 `all`；`LINGTAI_ROLE` env 按容器覆盖 toml——env > toml，同镜像同配置的唯一分叉点；未知值启动明确报错）：

| role | HTTP 面（REST/MCP/UI/auth） | 守卫（advisory lock） | 三调度器（dream/ingest/backup） |
|---|---|---|---|
| `all`（缺省） | ✅ | ✅ 拿不到 fail-fast | ✅ |
| `api` | ✅ | ❌ 不取锁不占守卫连接 | ❌ 不 spawn |
| `worker` | ✅ | ✅ 同 all | ✅ 同 all |

`all` 与 `worker` 当前行为等价（双名 = 语义自文档——单机 vs 集群调度器持有者——并预留将来 worker 分化枚举空间）；worker 保留 HTTP 面（doctor 零改动可探任何角色；LB 只把 api 服务指进 upstream，worker 短暂接流亦无害——它本就是全功能实例）。守卫互斥随集群角色拆分自「一库一 serve」降位为**「一库一调度器持有者」**：`api` 走无守卫连接路径（不持锁不占守卫连接），可与持锁 worker 并存；同库第二个 `worker`/`all` 实例照旧 fail-fast。启动校验（fail-fast）：集群角色仅支持 PG（`api`/`worker` + `backend=sqlite` 启动拒绝——sqlite 文件多进程共享会锁竞争）；`api` + `bm25_backend="tantivy"` 启动拒绝、报错文案指路 pg_search——**tantivy 逃生舱（托管 PG 场景）无读扩容能力**（worker 用 tantivy 合法：单例本地索引 = 现行为）。

参考栈交付于 `environments/cluster/`（docker-compose，与测试容器环境同风格）：

```
nginx（:8420 对外；轮询 upstream 两 api 服务，无粘性——token 无会话状态）
 ├─ lingtai-api ×2（副本数可调）  LINGTAI_ROLE=api     匿名卷 /data 兜底（api 不跑备份循环）
 └─ lingtai-worker ×1            LINGTAI_ROLE=worker  restart: always；worker-snapshots 快照卷（backup 专属
                                                                  worker，api 零快照竞争）+ 多 Agent 采集源路径按需
                                                                  挂载（ingest adapters 读会话文件，源须进 worker）
db（paradedb 镜像——PG 三件套自包含）+ neo4j（可选服务，--profile graph）
```

部署裁定：

- **worker 恒 1 副本**：双 worker 会 fail-fast 重启循环（重启风暴）——不是 HA 手段。worker 可用性 = `restart: always` + api 面独立存活（worker 挂掉调度停但 api 副本继续服务读/在线写，dream 产物等 worker 拉起；起停 / doctor / 冒烟三步与滚动升级命令见 `environments/cluster/README.md`）。
- **PG 连接预算**：N × api `max_pool` + worker `max_pool` + 守卫 1 条 ≤ PG `max_connections`——按副本数在 server.toml 调整。
- **滚动升级顺序**：先 api 逐个，worker 最后（dream 轮中断可接受——水位键下次续跑）。
- **成员接入零变化**：`server_url` 指 nginx 地址，watch / `lingtai local` 网关照旧（见 [integrations.md](integrations.md)）。
- nginx 加固注记：MCP streamable-http 长连接（SSE）如遇 60s 空闲断（nginx 缺省 `proxy_read_timeout` 60s），按需设 `proxy_read_timeout`；随仓 `environments/cluster/nginx.conf` 另带 M54 access log 配方（query string 不落日志——见本文 §5）。

**形态 D——远程托管 MCP（OAuth 授权层，M73）**：把 `/mcp` 暴露给信任边界外的 MCP client（其他机器上的 agent 直连，而非经每机 `lingtai local` 网关）。叠在形态 B/C 之上——启用配方是三段配置齐备：`[server] auth_token`（前提——鉴权须开启；鉴权关闭 + `[auth.oauth]` 在场启动报错）、`[auth.ldap]`（表单登录——浏览器流完整支持面；bootstrap-token-only 部署无表单，但**换发流通路实测可用**〔联调 2026-11-28〕：浏览器打开授权 URL 时直接附 `&token=<bootstrap>` ——`?token=` 换发分支 302 剥 token 回 authorize + Set-Cookie，登录态即成；表单 UX 仍限 LDAP 形态）、`[auth.oauth]`（键表见 [configuration.md](configuration.md) §1b；整段缺席 = 全部 OAuth 面 404 零漂移）。MCP client 接入（Claude Code 直连形态）走 [architecture.md](architecture.md) §5 的七步流：client 发现（无凭证 /mcp → 401 挑战头 → protected-resource 元数据 → AS 元数据）→ 动态注册 → 浏览器授权（同意页）→ token → `Bearer <JWT>` 连 /mcp。**超管授权 = 超管权限 client**（同意页对管理员身份带警示横幅）——最小权限实践：为 MCP 用途建专用普通账号则 client 权限受限，且 M76 起其 /mcp 直连在工具层身份钳制下可用（scope 锁 `personal:<账号>`、capture owner 强制、行级门；[architecture.md](architecture.md) §5）——team/project 共享库作业仍走 local 网关 / REST（JWT 过 REST 完整 ACL 不受影响）。反代注意：`issuer` 从请求 **Host** 头推导——反代须透传 Host（不支持 `X-Forwarded-Host`；v1 请按真实 Host 配置反代）。**匿名注册限流边界**：`POST /oauth/register` 开放无认证（RFC 7591），且 M68 限流中间件对匿名流量空转（无 token 即无键）——公网暴露形态须在反代配 `limit_req` 收口注册面（灵台定位内网信任期，程序性匿名限流递延）。递延：无 refresh token——60min TTL 到期后 client 重走授权流（R-M73-8）。

## 7a. Transcripts 保留运维（M83）

原始会话层自动过期**默认启用**（`[transcripts] retention_days = 30`，R-M83-1；业界对齐——Claude Code 本地 `cleanupPeriodDays` 30/云端 30）。运维要点：① **需要活得比保留期长的内容**走 `lingtai export`/per-user export（逃生舱）——过期行留元数据与指针链占位但内容不可恢复；② 调度器首轮清理前会以 `warn` 打存量计数（旧库命运可见——先看日志再判断是否丢数据）；③ 两档豁免全自动（active `lt:t:` 引用、dream 未提炼行），无需运维介入；④ 要恢复旧的永续行为设 `retention_days = 0`（调度器完全不 spawn）；⑤ 清理可观测面 = `transcripts.purged` 事件（payload：purged/retention_days/batch）；⑥ M56 `full` 档抹除仍物理删 transcripts（含 tombstone 行）——两机制正交。

## 8. 待人工验收清单

**待人工验收**（需真实环境；本清单为权威完整面，README 验收速览链接至此）：

- 双机 watch 同步；
- Claude Code 全链路（SessionEnd→transcripts→dream→review→gen + PreCompact 三项）；
- 真实 PG 服务器部署（含 pg_search 三形态之一 + pg_dump 备份恢复演练——恢复目标库须具备 pg_search + preload）；
- 集群 compose 实机冒烟（`environments/cluster/`：起栈 → 经 nginx 入口 `lingtai doctor`；两 api 容器日志零调度行；worker 日志有守卫持锁行与 `role=worker`；kill 一个 api 容器后另一 api 继续服务）；
- 多用户三角色走查；
- 真企业 LDAP/AD 接入（M50）：三面真跑通一次登录——REST `POST /api/auth/login`、`/login` 网页表单、CLI `lingtai login`（容器矩阵只覆盖 osixia/openldap；组映射/SCIM/OIDC 为已记档非目标）；
- 内网 vLLM/Embedding/Reranker 实探（reranker 形状探测定 `format` 取值——tei/cohere 双形态在管，其余形状仍不进管线）；
- 图引擎部署实探（AGE 扩展安装 + `graph_backend="age"`，或独立 Neo4j 实例 + `[storage.graph] graph_backend="neo4j"`——三实现同查询面）；
- LOCOMO/LongMemEval 真基线实跑（转换命令链见 [testing.md](testing.md) eval 外部基准节）；
- 多 Agent 采集实机矩阵（fixture 落地的 adapter 待真机验证——见 [integrations.md](integrations.md)）。
