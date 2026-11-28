# 配置参考（configuration）

[English](configuration.md) | 简体中文

本文是 lingtai **全部节/键/缺省的权威参考**（服务端 + 客户端）。示例文件约定：

- **`config.example.toml` 是唯一示例源**（本地单机形态）；团队 PG 部署模板另见 `config.server.example.toml`。
- **零生效键铁则**：`config.example.toml` 全部键只以注释示例存在、零生效键（`example_config_effective_keys_frozen` 测试锁定）——铁则本体见 [docs/frozen-contracts.md](frozen-contracts.md)。
- 降级铁则：`[llm.*]` 全部可选——未配置 = 能力关闭不报错（检索退化纯 BM25、L0/gen 降级省段）。
- 部署形态与运维背景见 [docs/deployment.md](deployment.md)；架构背景见 [docs/architecture.md](architecture.md)。

## 1. 服务器（[server]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `server.bind` | `0.0.0.0:8420` | 监听 |
| `server.auth_token` | 无 | bootstrap 超管（可选；users 表多用户的管理通道） |
| `server.role` | `all` | 集群角色：`all`（缺省，零漂移）/ `api`（无状态读扩容副本——不持守卫锁、不 spawn 调度器）/ `worker`（调度器持有者，行为同 all）；`LINGTAI_ROLE` env 覆盖（env > toml；未设/空串不覆盖，未知值启动报错）；集群角色仅 PG，`api` 拒绝 `bm25_backend="tantivy"`。见 [docs/deployment.md](deployment.md) §7 形态 C |
| `server.cookie_secure` | false | 登录 cookie Secure 标记（M54 SEC-3）：`true` 时登录 cookie（`?token=` 换发与 `/login` 表单两流）追加 `Secure`——HTTPS（TLS 终结/反代）部署用；纯 HTTP 勿开（浏览器拒收 Secure cookie，登录失效）。见 [docs/deployment.md](deployment.md) §5 |
| `server.rate_limit_per_min` | 0（关） | per-user 限流（M68）：**60s 固定窗内每 token 指纹**的最大请求数（键 = sha256(token) 前 16 hex；提取与鉴权三通道 Bearer / X-Lingtai-Token / cookie 同源，不查身份表；不豁免超管）。一层中间件覆盖 `/api/*` + `/mcp`（HTTP 层 429 传输防护——MCP wire 零变化）。超限 → `429` + `Retry-After: <窗剩余秒>` + `X-RateLimit-Limit`/`X-RateLimit-Remaining: 0`；启用期间每个被计数的响应恒挂 Limit/Remaining 两头。**0 = 关——不挂中间件、零头、零行为漂移**；无 token 请求恒透传（无键不计数不挂头）。hooks/watch 轮询形态推荐 ≥ 300/min |
| `[auth]`（tokens/admins 等旧键） | — | **已移除（M15）**：TOML **解析层**即拒、报错指名键；账号走 users 表 |
| `[auth]` 空段（ldap/oauth 两子键皆缺） | — | **已移除（M15）**：唯一能走到启动检查的形态——启动报错附迁移指引 |
| `[auth.ldap]` | 段缺失 = 关（零漂移） | **LDAP 身份源（M50）**——键表见下；绑定形态二选一 |
| `[auth.oauth]` | 段缺失 = 关（零漂移） | **OAuth 授权层（M73）**——远程托管 MCP 的内置轻量 AS；见下 1b 小节 |

最小定制示例（完整注释字典见冻结的 `config.example.toml`——该文件零生效键）：

```toml
[server]
bind = "0.0.0.0:8420"
# auth_token = "<长随机串>"   # Token 鉴权：缺省不写 = 关闭；写入非空值 = 开启（bootstrap 超管通道）
#                             # 生成建议 openssl rand -hex 32；多用户账号由超管经 POST /api/users 建号入库
```

### 1a. LDAP 身份源（[auth.ldap]，M50）

整段可选——段缺失 = LDAP 登录能力关闭、既有行为逐字节不变（零漂移：`/api/auth/login` 恒 404；`/login` 保持提示页，POST 无凭证落既有 401、带有效凭证 404）。`[auth]` 段内仅 `ldap` 与 `oauth` 两个子键合法（其余键 TOML 解析层即拒）。示例文件整段保持注释形态（零生效键铁则）。绑定形态二选一：**直绑**（只配 `dn_template`）或**搜索**（`user_base`+`user_filter` 必备，服务账号可选）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `auth.ldap.url` | `""`（空串） | LDAP 服务器 `ldap://host:389` 或 `ldaps://host:636`（连接即 TLS）；段在场而 url 空启动报错（规则 1） |
| `auth.ldap.starttls` | false | 明文端口上协商 STARTTLS；与 `ldaps://` 互斥（规则 4） |
| `auth.ldap.timeout_secs` | 5 | 连接/绑定/搜索超时秒（每登录新建连接，无池化） |
| `auth.ldap.dn_template` | 无 | 直绑形态：用户 DN 模板，`{login}` 占位（如 `uid={login},ou=people,dc=example,dc=com`）——免服务账号 |
| `auth.ldap.service_dn` | 无 | 搜索形态：预绑定的服务账号 DN；无 `service_password` 合法（匿名服务 bind），配置时与之间配 |
| `auth.ldap.service_password` | 无 | 服务账号密码；在场而无 `service_dn` 启动报错（规则 6——孤儿键属配置残迹） |
| `auth.ldap.user_base` | 无 | 用户搜索基 DN（搜索形态必备，规则 3） |
| `auth.ldap.user_filter` | 无 | 用户搜索过滤器，`{login}` 占位，如 `(&(objectClass=person)(uid={login}))`（搜索形态必备，规则 3） |

**启动校验六条（fail-fast——配置错误不得静默；空串 `auth_token` 先例）**：

1. 段在场而 `url` 空 → 报错（配了段却没给服务器地址是最糟状态，不得静默当关闭）；
2. `dn_template` 与 service 形态键（`service_dn`/`service_password`/`user_base`/`user_filter` 任一）同配 → 报错（直绑与搜索二选一）；
3. service 形态缺 `user_base` 或 `user_filter` → 报错（两者是定位用户 DN 的必备键；`service_dn`/`service_password` 可缺省——匿名 bind/search 形态有意允许）；
4. `ldaps://`（大小写不敏感）+ `starttls = true` → 报错（双重 TLS 封装，多数服务器将拒）；
5. 绑定形态一个都没配（只配 `url`）→ 报错（无从定位用户 DN——每次登录恒 Unreachable，启动即拒优于运行期排障）；
6. 孤儿 `service_password`（无 `service_dn`）→ 报错（密码只与服务账号 DN 成对使用）。

LDAP 登录行为（管道/JIT/多 token）见 [docs/architecture.md](architecture.md) §5；登录三面见 [docs/api.md](api.md)。

**token TTL（M54 SEC-1）——按次登录可选，无全局缺省**：`POST /api/auth/login` 带 additive body 键 `expires_in_secs`（u64；0/缺省 = 永久），CLI 以 `lingtai login --ttl-secs <N>` 透传；取值服务端钳 60..31_536_000（1 分钟..365 天），不回 400。签出 token 的到期落 `user_tokens.expires_at`（迁移 v17），认证时强制——过期 token 与未知 token 同答 401；JIT 建号首枚同样尊重 TTL（带请求的到期）。watch 守护进程这类长寿命凭证缺省恒永久——**刻意不做全局 TTL 缺省**，避免自动过期它们（spec 裁定 R-M54-2）；管理动作 `reset-token` 恒发永久 token（重置 = 重新开始）。

### 1b. OAuth 授权层（[auth.oauth]，M73）

整段可选——段缺失 = 全部 OAuth 端点不挂载（404）、JWT 凭证通道不激活，既有行为逐字节不变（**零漂移**；五条路由与通道语义见 [docs/api.md](api.md) §1）。**启用前提**：`[server] auth_token` 必须在场——OAuth 没有身份面即是死路（authorize 流以登录态为前提），故鉴权关闭 + 本段在场**启动报错**（错误文案附指引）。示例文件整段保持注释形态（零生效键铁则）。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `auth.oauth.signing_key` | `""`（空串） | JWT HS256 签发密钥——**事实必填**：不足 32 字节启动报错（RFC 7518 对 HS256 的密钥强度下限）；用 `openssl rand -base64 48` 生成 |
| `auth.oauth.token_ttl_secs` | 3600 | access token 有效期秒（60 分钟）；低于 60 启动报错（过短 TTL 令客户端拿到 token 即过期） |

最小启用配置（远程托管 MCP 配方——见 [docs/deployment.md](deployment.md) §7；建议另配 LDAP 表单登录供普通用户；bootstrap 单管理员部署可不经表单——授权 URL 直接附 `&token=<bootstrap>` 走换发流〔见形态 D 实测注记〕走浏览器流）：

```toml
[server]
auth_token = "<openssl rand -hex 32>"   # 前提：鉴权须开启

[auth.oauth]
signing_key = "<openssl rand -base64 48>" # 强制 ≥32 字节
token_ttl_secs = 3600                   # 可选（本即缺省值）
```

## 2. 存储（[storage] / [storage.postgres] / [storage.graph]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `storage.data_dir` | `./data` | SQLite 目录/索引/快照 |
| `storage.backend` | `sqlite` | `postgres` 时须 `[storage.postgres] dsn`（缺失/连不上启动报错**不回退**）+ `max_pool=8` |
| `storage.postgres.bm25_backend` | `pg_search` | BM25 通道：`pg_search`（内置，需 ≥ 0.25 + preload）/ `tantivy`（逃生舱）；未知值启动报错 |
| `storage.postgres.graph_backend` | `relational` | 图谱查询面引擎（**回落键**）：`relational` / `age`（PG 专用，需 `CREATE EXTENSION age`）/ `neo4j`（参数在 `[storage.graph.neo4j]`） |
| `storage.postgres.guard_probe_secs` | 30 | 守卫连接 split-brain 探活周期秒；失联/失锁/超时 → fail-closed 退出；**0=关**。见 [docs/deployment.md](deployment.md) |
| `storage.graph.graph_backend` | 无（回落 postgres 键） | **权威键**（两键同设以本键为准）；`neo4j` 与存储后端正交（sqlite/PG + Neo4j 合法，sqlite+age 启动拒绝） |
| `storage.graph.neo4j.uri/user/password` | 无 | `graph_backend = "neo4j"` 时三键必填（缺任一启动指名报错） |

## 3. 备份（[backup]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `backup.strategy/interval_secs/keep` | `snapshot/300/24` | 快照滚动 |

## 4. LLM 能力（[llm.chat] / [llm.chat_small] / [llm.embedding] / [llm.reranker] / [llm.vision]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `llm.chat.base_url/model/api_key` | 无=能力关 | OpenAI 兼容；eval `--qa-judge` 同源消费 |
| `llm.chat.enable_thinking` | 不发送 | 思考模式开关透传——关思考实测大幅提速；缺省请求体零漂移 |
| `llm.chat_small.base_url/model/api_key/enable_thinking`（M82） | 无=判别 pass 全走主模型（零漂移） | 判别/抽取**小模型**（对齐 Graphiti 分级口径）——独立完整 ChatCfg 形状。缺省或配置无效（base_url 不可解析等）时启动单次 warn 后回落主 `[llm.chat]` 客户端（同一 Arc 实例——行为逐字节一致）。路由表（见 [docs/architecture.zh-CN.md](architecture.zh-CN.md) §7）：**小** = audit / audit_write（encode 内挂 on-write 钩子）/ entity / link / merge / promote；**主** = encode 总结 / upgrade / profile。`dream scheduler started` 日志带 additive `chat_small` 字段 |
| `llm.embedding.base_url/model/api_key/dims` | 无=纯 BM25 | dims 缺省 1024 |
| `llm.embedding.query_prefix`（M67） | 缺省不配 = 两面裸文本（零漂移） | instruction-aware 嵌入模型（如 Qwen3-Embedding `"Instruct: …\nQuery: "`）的 query 侧指令前缀——只作用于检索/查询嵌入（`embed_queries`）；文档面（播种/backfill）按官方 passage 侧口径恒裸文本 |
| `llm.reranker.base_url/api_key/format/model` | 无=不精排 | 双形态：`format` 缺省 `"tei"` / `"cohere"`；`model` 仅 cohere 形态透传；未知 format 启动明确报错 |
| `llm.vision.base_url/model/api_key/enable_thinking`（M82） | 无=图片引用原样保留（零漂移） | docs 摄取的 VLM 图片描述——OpenAI 兼容**多模态**端点（图片走 user 消息 `image_url` data URL 分量）。仅增量采集调度面的 `docs` agent 消费；配置无效单次 warn 降级（图片原样保留、不阻断调度）。识别面：仅 markdown **内嵌相对路径**引用——`http(s)://` 与绝对路径原样跳过；PDF 摄取已裁定递延（外部先转 md）。预处理口径（常量硬编码不可配）：长边 >1568 等比缩 + JPEG q85 重编码；小图字节级透传；GIF 取首帧。思考模型须配 `enable_thinking = false`（否则正文留在 `reasoning_content`、该次调用按失败计——fail-open 保留原行）。缓存：以**原图** sha256 为键落 `<data_dir>/imgcache/`——客户端面见 §10 |

## 5. dream 离线固化（[dream] / [dream.link] / [dream.entity_graph]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `dream.schedule_secs` | 3600 | 调度间隔 |
| `dream.default_user` | `default` | owner=="default" 的 dream 落库映射用户（encode 落点/audit 反解/profile 聚合三处同源映射） |
| `dream.audit_sample` | 20 | 0=关 |
| `dream.upgrade_scan` | 2000 | 0=关（含批准对账） |
| `dream.merge_scan` | 1000 | 0=关 |
| `dream.decay_soft_days` | 90 | ×0.9 地板 0.1；0=关软级 |
| `dream.decay_hard_days` | 180 | 且 conf<0.2 → conflict 提议；两参全 0=整级关 |
| `dream.redact` | true | LLM 管道双重过滤开关 |
| `dream.audit_on_write` | true | on-write audit 矛盾钩子开关 |
| `dream.profile` | true | 画像级开关 |
| `dream.invalidate_on_rewrite` | true | 会话回退软失效联动——Rewrite 重捕获时旧 source 记忆批量置 conflict（软失效不删除，可人工回滚）；false = 三态判定仍返回但不联动 |
| `dream.promote` | true | 晋升级总开关（false=整体短路；缺省零漂移由 ACL 资格门保证） |
| `dream.promote_scan` | 500 | 每轮候选上限（无水位近窗；0=关） |
| `dream.promote_confidence_floor` | 0.7 | L1 低置信人审阈 |
| `dream.generalize_confidence_floor` | 0.8 | L2 泛化人审阈（比 L1 严） |
| `dream.promote_dedup_sim` | 0.6 | 目标库前置查重下限（L1/L2 共用） |
| `dream.entity_graph.enabled` | **false** | 实体图谱总开关（成本闸门；false=整体 skip 不消费水位，重新启用从水位续扫） |
| `dream.entity_graph.hops` | 1 | 实体邻接遍历跳数上限（查询面参数；钳 1..=2 防深链爆炸） |
| `dream.link.top_n` | 8 | 链接级 knn 候选邻居数；0=关该级 |
| `dream.link.sim_floor` | 0.35 | 链接级候选余弦下限 |

## 6. 写入门禁（[governance]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `governance.require_approval` | `[]`=直通 | scope 前缀门禁列表 |

## 7. 生成物（[gen]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `gen.l0` | true | L0 端点开关（false→404） |
| `gen.l0_sessions` | 8 | 输入窗口 |
| `gen.l0_lines` | 15 | 产出行数上限 |

## 8a. Webhook 事件外发（[webhook]，M64 + M69）

只承载调度参数——订阅清单在 `webhooks` 表、经 REST（`/api/webhooks`，users 族超管门）动态管理，建订阅即刻生效无须重启。投递模型：拉取游标调度器（at-least-once；失败事件按**指数退避**重投（M69）——下次可试时刻 = now + min(base×2^(attempts-1), cap)，逐事件持久 kv、跨重启不丢——`max_attempts` 轮耗尽跳过并落可观测的 `webhook.skipped` 事件；单订阅保序头阻塞）。死信自动禁用（M69）：每次跳过对订阅级连续 skip 计数 +1（任一成功投递清零）；达 `disable_after_skips` 即置订阅 `enabled=false` 并落 `webhook.disabled` 审计事件（payload：webhook_id/url/consecutive_skips/threshold）——`PATCH enabled=true` 重启用后从零重新计数。每投 POST 完整事件 envelope + HMAC-SHA256 签名头（`X-Lingtai-Signature`；secret 建订阅时服务端生成、唯一一次可见）。键：`interval_secs`（缺省 10，钳 ≥1）/ `batch`（缺省 100，单订阅单轮拉取上限）/ `max_attempts`（缺省 5）/ `backoff_base_secs`（缺省 10，钳 ≥1）/ `backoff_cap_secs`（缺省 3600）/ `disable_after_skips`（缺省 3；**0 = 关自动禁用**）。退避与死信禁用缺省即启用（安全默认——Stripe/GitHub 惯例）；旧配置缺新键经 serde 缺省兼容，仅重投节奏升级。注意：与 `[ingest]`（`agents` 空 = 不起调度）不同，webhook 调度器在调度器持有角色上**恒起**（R-M64-7——订阅动态增删；`[webhook]` 段缺席 = 缺省值而非关闭；零订阅时每轮 tick 首查即短路、零写入）。订阅 `url` 受超管门（users 族）——SSRF 面（localhost/内网/metadata 端点）在该信任边界内（R-M64-4 口径）。

## 8. 增量采集（[ingest]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `ingest.agents` | `[]` | 启用的 adapter 名（空 = 不 spawn 采集调度；M74 增 `docs` 形态——本地目录 markdown 摄取，CLI 必填 `--path`，无默认根） |
| `ingest.roots.<agent>` | _(缺省)_ | per-agent 扫描根覆盖（M75 `[ingest.roots]` 表：键 = agent wire 名，值 = 路径数组）。键存在（含空数组）即**完全取代**该 agent 的默认根（空 = 显式不扫）；缺键 = 默认根原行为——既有 13 家零漂移路径。目录缺失启动时 warn 一次、按空扫描 |
| `ingest.interval_secs` | 300 | 扫描间隔（钳 ≥1） |
| `ingest.quiet_secs` | 120 | 会话静默判定（mtime 距今超过才算写完） |

## 8b. Transcripts 保留策略（[transcripts]，M83）

原始会话层保留策略——**硬默认启用**（R-M83-1 用户裁定；业界锚点：Claude Code 本地转录 `cleanupPeriodDays` 30 天默认/云端 30 天）。段缺失 = 缺省值生效而非关闭；`retention_days = 0` 是显式关闭。过期是 **tombstone 化而非物理删**：`content` 置空、`purged_at` 落清理时刻，行与元数据留驻（id/machine/project/session_id/agent/at/owner）——`lt:t:` 行 id 指针消费面回 `purged` 占位（200），不断链 404。两档豁免保活：**被引用**（active 记忆 `sources` 含指向该行的 `lt:t:` 行 id 指针；新代内容寻址指针清后落 changed→purged 降级路径，同样不断链）与 **dream 未提炼**（行 id 超该 owner 水位 `enc:o:<owner>`，或无水位）。调度器只在持调度角色跑，单轮批 ≤500（最老先清），首轮清理前 warn 存量预警（旧库命运可见；需要保留的原文先经 `lingtai export`/per-user export 导出），有清理轮落一条 `transcripts.purged` 事件。

| 配置键 | 缺省 | 说明 |
|---|---|---|
| `transcripts.retention_days` | 30 | `at` 距今超过该天数即清理（两档豁免后）；**0 = 关闭**（回到旧的永续行为） |
| `transcripts.interval_secs` | 3600 | 清理循环间隔（秒；钳 ≥60） |

## 9. 检索参数（[search] / [search.type_weights]）

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `search.recency_weight` | 0.1 | w_r |
| `search.confidence_weight` | 0.0 | w_c（实测有害因子） |
| `search.recency_tau_days` | 30 | τ |
| `search.rrf_k` | 60 | RRF 常数（0 钳 1） |
| `search.query_rewrite` | false | BM25 路查询改写（双重闸：需 `[llm.chat]`；失败回落原查询） |
| ~~`search.graph_weight`~~ / ~~`search.edge_weight_floor`~~ | — | **2026-11-25 已移除**：检索图路经真实语料 A/B 判负废弃（MRR -19.4%，与权重无关）。仍配此两键的部署重启时 TOML 报 unknown key——删除该两行即可 |
| `search.rerank_top` | 20 | 精排窗口（0 钳 1） |
| `search.bm25_road_weight` | 1.0 | RRF BM25 路权重（0=该路零贡献；负值钳 0；NaN 报错；inf 合法） |
| `search.vec_road_weight` | 1.0 | RRF 向量路权重 |
| `search.rerank_context` | `plain` | 精排文本上下文：`plain` / `meta`（追加日期+tags）；未知值解析即报错 |
| `search.query_rewrite_roads` | `bm25` | 查询改写喂哪几路：`bm25` / `both` |
| `search.hybrid_recall` | 30 | 两路召回条数（0 钳 1；over-fetch 窗受 CAP 200 钳制） |
| `search.mmr_lambda` | 0.0 | MMR 多样性重排 λ：>0 时对精排/加权窗做 MMR 选择出 limit 条；缺省关 |
| `search.type_weights.<type>` | 无子表=全 1 | type 路由权重：五 type 显式键，混合排序段逐行乘 w_type；0 = 不合法（解析拒） |

## 10. 客户端（~/.lingtai/config.toml，[client]）

客户端配置优先级：`LINGTAI_URL` / `LINGTAI_TOKEN` 环境变量 > `~/.lingtai/config.toml` > 内置默认。`lingtai config init` 建骨架、`config set` 逐键改写。

| 节.键 | 缺省 | 说明 |
|---|---|---|
| `client.server_url` | 内置默认 | serve 根地址（REST `/api` 与 MCP `/mcp` 同源） |
| `client.gateway_bind` | 内置默认 | `lingtai local` 的 http 反代监听地址（缺省 127.0.0.1:8421） |
| `client.auth_token` | 空=不发送 | serve 鉴权 token（生效优先级 `LINGTAI_TOKEN` env > 本键） |
| `client.memory_dir` | 空=未启用 | `lingtai watch` 的 auto memory 同步根目录（与 Claude Code 的 autoMemoryDirectory 指向同一目录） |
| `client.watch_scope` | 内置默认 | `lingtai watch` 同步的 scope |
| `client.default_user` | `default` | MCP 缺省落点的用户段：`lingtai local` 网关 mem_add 无 scope 时落 `personal:<default_user>`——与上游 serve `[dream] default_user` 对齐 |
| `client.shared_cache_dir` | 空=缺省路径 | `lingtai pull` 的共享缓存根目录（空 = 落 `~/.lingtai/shared-cache`；**非空时 watch 叠加刷新启用**） |
| `llm.vision.base_url/model/api_key/enable_thinking`（M82） | 段缺席 = 不做图片识别 | **客户端面** `[llm.vision]`——仅 `lingtai ingest docs` 消费（推送前本地 markdown 图片描述；占位行格式与预处理口径同 serve 面，见 §4）。缓存落 `~/.lingtai/imgcache/`，键 = 原图 sha256（目录不可配键）。**`lingtai config set` 未开此键通道——须手编 TOML**（set 只覆盖上表七个 `[client]` 键；`config init` 骨架输出逐字节不变，该段仅在配置时才序列化落盘）。本段无 env 覆盖通道 |

客户端网络行为：对 lingtai 自有面（serve / `lingtai local` 网关 / REST，地址恒为本机或内网）的请求恒直连、不走系统代理（Clash 等系统代理劫持回环流量只会带来启动停顿与断链面）；用户配置的外部 LLM/嵌入/重排端点（`[llm.*]`）保留系统代理（公司网络可能依赖代理出公网）。

---

服务端缺省 sqlite；**团队部署模板 `config.server.example.toml`**（PG 三件套前提：服务端装 pgvector + 缺省模式下 pg_search（≥ 0.25 + `shared_preload_libraries`，三形态部署见 [docs/deployment.md](deployment.md) / README），缺失启动报错；部署机 PATH 有 pg_dump，缺失 warn）。
