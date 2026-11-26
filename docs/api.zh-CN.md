# 服务接口全景（api）

[English](api.md) | 简体中文

本文是 lingtai 对外接口的**全景参考**：REST 路由表、MCP 工具、Web UI 路由与 CLI 子命令。架构背景（五层拓扑、数据模型、写入治理）见 [docs/architecture.md](architecture.md)；接入手册见 [docs/integrations.md](integrations.md)；CLI 参数细节即本文 §5；MCP wire 的扩展授权口径见 [docs/frozen-contracts.md](frozen-contracts.md)。

**接口契约地位**：权限矩阵与错误码语义（401/403/404/409/422 严格区分——401 未认证 / 403 越权 / 404 存在性不泄露 / 409 状态机冲突 / 422 请求体不合法）是接口契约，逐行如下表，不得凭记忆改写。

## 1. REST（38 route 项 / 47 个 method handler，role 矩阵在 api.rs）

| 路由 | 方法 | 权限 |
|---|---|---|
| `/api/search` | GET | 已认证 reader+（?q/&limit/&offset/&scope=（含尾星）/&status/&since/&until/&explain=1；additive `graph_hits` 键） |
| `/api/memories` | GET/POST | list（全过滤参数）· save（恒 pending） |
| `/api/memories/upsert-by-source` | POST | writer+（mtime 仲裁，响应含 skipped_stale；新 source 受门禁） |
| `/api/memories/{id}` | GET/PATCH | 读 · 编辑（版本链） |
| `/api/memories/{id}/status` | POST | admin+（审核裁决） |
| `/api/memories/{id}/versions` | GET | 读 |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ |
| `/api/capture` | POST | writer+（transcripts/事件；transcripts 落请求者名下 owner——未鉴权/单 token 恒 "default"，payload owner 字段忽略） |
| `/api/index` | GET | 读（索引视图） |
| `/api/graph` | GET | 读（图谱邻域查询 ?seed=&hops=1\|2&scope=——ACL 同 index_view + 行级 fail-closed 两道；seed 悬空 404 / hops 越界或非数字 400；additive REST-only） |
| `/api/admin/embed-backfill` | POST | 超管（向量回填） |
| `/api/stats` | GET | 已认证 |
| `/api/l0` | GET | 已认证（[gen] l0=false → 404） |
| `/api/transcripts/{id}` | GET | 已认证（T0 原文回溯，双语义：`:id` = ULID 行 id 直读（行 owner 门）或 URL 编码 `lt:t:` 指针（`?owner=` 必带且 == 请求者，缺/空 400；两代指针分径——新格式哈希门控 exact/changed / 旧格式行 id 回表；无行 200+missing 与 404 分层）；`?max_chars=` 钳 [1,24000] 缺省 24000；**交接单窄放行**见下文第 2 节；原文未脱敏——本人租户限制是安全边界） |
| `/api/handoffs` | POST/GET | 已认证（建单 from_user=请求者强制，工作位校验：from==to 须 machine/agent 至少一项差异否则 400；列表 `?direction=in\|out\|all` + `?status=` 缺省活跃单，超管全量；响应不含 bundle 全文） |
| `/api/handoffs/{id}` | GET | from/to/超管可读（全量 bundle；越权 404——存在性不泄露；additive `declined` 键） |
| `/api/handoffs/{id}/accept` | POST | 仅 to（非 pending 409） |
| `/api/handoffs/{id}/done` | POST | to + from + 超管（非 accepted 409；from 关单=收回读权的正当场景） |
| `/api/handoffs/{id}/cancel` | POST | from + 超管（任意态；幂等：cancelled 再 cancel 204） |
| `/api/handoffs/{id}/redirect` | POST | pending 态 from+超管 / accepted 态仅超管（body `{to_user}` 改单不换 id；to 方不可原地改道——脱手走 decline/forward） |
| `/api/handoffs/{id}/decline` | POST | 仅 to 且 pending（body `{reason}`；单保持 pending 归 from 处置，不自动 cancel） |
| `/api/acl`、`/api/acl/{scope}` | GET / PUT·DELETE | **仅超管** |
| `/api/project-team`、`/api/project-team/{project}` | GET / PUT·DELETE | **仅超管**（项目归属映射：PUT UPSERT body `{team}` 回读行 DTO / DELETE 幂等 204；promote L2 的目标解析表；PUT 挂 GitLab 式天花板校验——目标 team private 且 project 档位更开放 → 409，形状见下） |
| `/api/teams`、`/api/teams/{team}/members`、`/api/teams/{team}/members/{user}` | GET · GET / PUT·DELETE | **仅超管**（403 face `teams`；团队根聚合 `{team, members, visibility}`——档位缺行读 internal / 成员行 `{team, user, role, created_at, modified_at}` 升序 / PUT body `{role}` UPSERT 回读行 DTO——首个成员隐式建团 / DELETE 幂等 204；审计 `team.member_added` / `team.member_role_changed` / `team.member_removed`） |
| `/api/scope-meta`、`/api/scope-meta/{scope}` | GET / PUT·DELETE | **仅超管**（403 face `scope-meta`；档位行 `{scope, visibility}` 升序 / PUT body `{visibility}` UPSERT 回 `{scope, visibility}`——天花板校验，违例 409 列明细 / DELETE 删行 = 回缺省 internal，project 侧视同调档 internal 校验，幂等 204；审计 `scope_meta.visibility_changed`） |
| `/api/users`、`/api/users/{u}/…` | GET/POST · POST reset-token/disable/enable · PATCH is_admin · DELETE · GET tokens · DELETE tokens/{id} | **仅超管**（建/重置/login 的 token 一次性返回或 cookie 落地；`PATCH {is_admin}` 翻超管位——把含自己在内的最后超管降级 → 409，单语句条件判定，审计 `user.role_changed`；`GET …/tokens` 列 `[{id, label, created_at}]` 升序——库里本就无 hash 可泄；`DELETE …/tokens/{id}` 单枚吊销，幂等 204，审计 `user.token_revoked`——仅实际删行时落；reset-token **吊销该用户全部 token 并发一枚新**（多 token 下「重置 = 核弹」心智保持成立，v16）；最后超管行禁删——单语句条件判定） |
| `/api/auth/login` | POST | **免鉴权公开端点**——LDAP 登录（M50）：body `{username, password, label?}` → JIT 建号（恒非超管，审计 `user.created`）或既有同名号 → 发一枚 token 入 `user_tokens`（审计 `user.ldap_login` + `user.token_issued`）；200 `{username, token, created}`。错误码语义（管道序）：未配置 `[auth.ldap]` → **404**（能力不暴露、零漂移——畸形 body 也恒 404）；缺 username/password 或坏 body → **422**；username 不过白名单/保留名 → **400**（先于 LDAP 外呼）；凭据错 → **401**；LDAP 上游不可达/超时 → **503**（通用文案，细节只进服务端日志）；账号禁用 → **403**（拒登不自动恢复——LDAP 验证通过后才查禁用） |
| `/mcp` | POST | streamable-http MCP（多用户模式仅超管直连；非 `/api` REST 面，不计入 38 route 项——lib.rs `route_service` 挂载） |

**档位天花板 409 形状**——四个天花板写入点共用（`PUT /api/scope-meta/{project:…}` 调档 / `PUT /api/scope-meta/{team:…}` 收紧 / `PUT /api/project-team/{project}` 挂映射 / `DELETE /api/scope-meta/{project:…}` 回落 internal；team 侧 DELETE 免——回落 internal 恒不违例）：

```json
HTTP/1.1 409 Conflict
{
  "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
  "violations": [ { "project": "<slug>", "team": "team:<name>" } ]
}
```

不变式：经映射的 project 档位不得比所属 team 更开放（internal > private）；响应体逐项列出违例 `(project, team)` 对；不级联、不静默改写。校验失败答 400 `{"error": ...}`：scope 非 `team:<name>` / `project:<slug>` 两段根（白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`）、`personal:*`（personal 私有语义不入档位面）、`visibility` / `role` 值超出 `private|internal` / `reader|writer|admin`。

## 2. 交接单通道与 transcripts 窄放行

交接单是**独立通道**（新表 + 新端点 + 单播语义），与记忆体系（promote/审核/检索/ACL）完全解耦，唯一交点是建单时读 from 的记忆/会话。核心设计约束：

- **自包含 bundle**：docs 与 memory_snapshots 均为**定稿快照**内联提交（服务端禁代取——代取会绕过 from 的行级可见性）；建单后不可编辑（无 PATCH），改内容 = cancel 重开；forward 靠快照复制传递，原文指针不随链传递。
- **放行不变式 `owner == from_user`**：交接通道只能搬运 from 自己的 transcripts——无此不变式则交接单是越权泄露管道。`GET /api/transcripts/{id}` 行级守卫扩展（两径同款）：

```sql
-- 既有：row.owner = :me
-- 新增放行（OR 叠加）：
EXISTS (SELECT 1 FROM handoffs h
        WHERE h.status IN ('pending','accepted')
          AND h.to_user = :me
          AND h.from_user = :row_owner            -- 不变式
          AND json_contains(h.session_refs, :machine, :session_id))
```

- `lt:t:` 指针的 `?owner=` 参数随之放宽为 `owner != 请求者` 当且仅当上述放行成立；放行不成立的既有语义逐字节不变。多张活跃单引用同会话：EXISTS 天然 OR；done/cancel 即刻收权。session_refs 存 `(machine, session_id)` 键而非行 id——**免疫 Rewrite**（同会话重捕获换行 id 后按键回查仍命中）。
- **状态机**：`pending ──accept(to)──> accepted ──done(to|from|超管)──> done`；decline（仅 to，保持 pending 归 from 处置）/ redirect（pending 改 to_user 单据不换 id；accepted 仅超管）/ cancel（from/超管任意态）；forward = 建新单 + parent_handoff_id 指回原单。
- **场景覆盖**：跨用户接力（单播授权 + 收权完整）；同人跨机器 / 同机跨 agent（无跨人授权，owner==me 恒放行——功能收敛为**起点快照 + 定向注入**，machine/agent 是注入路由键）；跨库/跨服务器不适用（库内实体）。
- **影子库防线**：handoffs 无版本链、无检索面、不进 dream/检索/export——防演化成第二记忆库。v1 REST-only（无 MCP 工具、无 UI 页——留后手）。

## 3. MCP 工具（5 个，wire 冻结——additive 键为明示授权扩展面，破例记档见 docs/frozen-contracts.md）

`mem_search(query, type?, scope?)`（scope 支持尾星前缀值语法；无时间参数；**返回包络 `{hits, graph_hits?}`**——`hits` 条目形状与排序不变，`graph_hits` 为实体图谱独立上下文块：命中实体的 1-2 跳关系子图线性化文本，每条 `src_name → predicate → dst_name` + `source_memory_id` 下钻锚 + `src_status` 溯源记忆当前状态；disabled / scope 无锚 / 实体无匹配时键缺席）、`mem_get(id)`（additive `sources_readable` 键——存在可下钻指针（`lt:t:` 或记忆指针族 `lt:e:`/`lt:promote:`/`lt:generalize:` 任一）→ true）、`mem_add`（恒 pending）、`mem_capture(kind, payload?)`（会话流水归档，经 core 门面单点）、`mem_source(id)`（聚合回溯：`lt:t:` 指针 T0 原文 + 记忆指针族三前缀按 id 回表——status ∈ exact/changed（+note）/missing；未命中 → null）。

stdio（DirectBackend 进程内直调 core）与 http（RestBackend→REST，被 REST 全部治理语义覆盖）双传输同工具面；指针解析原语单点在 core `tpointer`。实体图谱查询侧起步用关键词/规范化名子串匹配（LLM 抽查询实体递延）；**不做**图路加权重排、结果集注入、兜底触发——graph_hits 是独立上下文块，怎么用由消费方决定（避开检索图路〔已废止〕当年的死因：图信号与向量信号同排序冗余竞争）。

`sources` 携带的溯源指针族（五前缀；解析原语在 core `tpointer`）：

| 指针 | 指向 | 产侧 |
|---|---|---|
| `lt:t:<machine>:<session_id>:<hash16>` | transcript 原文行（T0；内容寻址） | capture 上传 |
| `lt:e:<id>` | 升格簇的 episodic 原件 | dream upgrade |
| `lt:file:<相对路径>` | watch 同步的源文件 | watch push |
| `lt:profile:<user>` | 画像件的聚合输入库 | dream profile |
| `lt:promote:<原id>` / `lt:generalize:<原id>` | 晋升/泛化的原件 | dream promote |

`mem_source` / `GET /api/transcripts/{id}` 消费 `lt:t:`；记忆指针族按 id 回表仅认 `lt:e:` / `lt:promote:` / `lt:generalize:` 三前缀（archived 放行、不递归）——`lt:file:` / `lt:profile:` 只作 sources 数据面，不经指针解析回表。

**mem_search 包络破例注记**：MCP wire 稳定铁则（工具签名/参数形状不变）下，`mem_search` 返回包络是已记档的授权破例（见 [docs/frozen-contracts.md](frozen-contracts.md)）——工具名/参数名/hits 条目形状不动，数组顶层无法 additive 挂键，旧索引式消费者按 `.hits` 适配。

## 4. Web UI（零 JS，html_escape 全覆盖，29 路由）

`/`（home）、`/review`（审核队列——含 promote 低置信 pending 提议 + 「自动批准（dream）」观测段）、`/stats`、`/acl`、`/users`（账号管理，token 一次性显示；每行带设/撤超管表单；per-user 令牌子页 `/users/{username}/tokens`——label/created_at 列表 + 行级吊销 + 重置换发，超管门）、`/project-team`（项目归属管理，303 PRG）、`/teams`（团队管理——成员名册 + 档位表单 + 天花板 409 明细展示，303 PRG）、`/memories/{id}`（详情）、`/graph`（SVG 邻域页：种子居中两环辐射、边深浅映射 weight、节点点击换种子——种子本体 reader 门）+ `/ui/export` 与 `/ui/export/download`（超管门，逐条口径与 CLI 同源）+ 17 个 POST（edit/status/rollback/acl-set/acl-delete/users-create/users-reset-token/users-set-admin/users-token-revoke/users-disable/users-enable/users-delete/project-team-set/project-team-delete/teams-set/teams-delete/teams-meta）+ `/login`（仅鉴权开启时入路由，不计入 ui::router 的 29 项：配置了 `[auth.ldap]` 时渲染用户名+密码表单、走与 REST 同一 login 管道——成功 Set-Cookie + 302 `/`，失败重渲染带错误消息不回填密码；未配置时逐字节保持提示页，POST 按呈递分岔——无凭证落既有 401（中间件非 GET 臂）、带有效凭证穿到 handler 404（能力不暴露）；无鉴权态 `/login` 整个不挂载；既有 `?token=` 换 cookie 流不变）。管理入口顶部导航仅超管可见（无鉴权信任态同屏）。

## 5. CLI（18 顶层子命令 + config 3 子命令）

二进制 `lingtai`（`crates/lingtai-cli`）。全局选项：`-l/--log-level <error|warn|info|debug|trace>`（缺省 warn——日志走 stderr，stdout 是数据通道）与 `--config <PATH>`（客户端配置路径覆盖；serve/local 另带同名 `--config` 且语义不同——serve 是服务端 TOML、local 是网关客户端配置，以子命令为准）。

| 子命令 | 职责 / 关键旗标 |
|---|---|
| `serve` | 启动 REST / MCP(http) / Web UI 服务端（`--config` 为服务端 TOML；缺省 bind `0.0.0.0:8420`、`./data`） |
| `local` | 每台机器的 stdio MCP 网关 + `/mcp` http 反代（缺省 `127.0.0.1:8421`），统一转发 serve |
| `save <TEXT>` | 写入记忆（恒 pending 待审；`--type` / `--title` / `--scope` / `--tags`；成功时末行打印 ULID） |
| `search <QUERY>` | 检索（`--type` / `--scope` / `--limit` 缺省 20 / `--csv` / `--json`；默认表格输出含 id 列） |
| `get <ID>` | 按 ULID 读单条记忆，打印 JSON；未命中退出码 1 |
| `index` | 打印 scope 索引视图（MEMORY.md 列表文本；`--scope` 缺省 `personal:default`、`--max-lines` 缺省 200） |
| `export` | Markdown 逃生舱：直连数据目录导出、不走 REST（sqlite 专属——PG 逃生舱 = pg_dump；`--with-transcripts` 追加 T0 原文） |
| `gen` | 生成物：`--target agents-md \| cursor-rules` 必填（语义见 [docs/architecture.md](architecture.md) 生成物节）；`--project` / `--machine` / `--agent` 注入路由 |
| `config` | 客户端配置管理：`init` 建骨架 / `show` 查看 / `set <KEY> <VALUE>`（auth_token 展示尾 4 位脱敏） |
| `doctor` | 连通性自检：REST /api/index + MCP /mcp initialize 握手，任一失败退出码 1 |
| `embed` | 向量回填（REST 调 `POST /api/admin/embed-backfill`，服务端持有 embedder；幂等；`--batch` 缺省 32） |
| `import <AGENT>` | Agent session 历史导入（`--path` / `--since` / `--limit` / `--dry-run`；幂等可重放，走 `POST /api/capture`；支持矩阵见 [docs/integrations.md](integrations.md)） |
| `pull` | 共享记忆 OKF 文件树拉取——离线检索兜底（快照视图语义；`--out` 缺省 `[client] shared_cache_dir` → `~/.lingtai/shared-cache`） |
| `watch` | auto memory 目录跨机双向同步（`--dir` / `--debounce-ms` 缺省 2000 / `--pull-secs` 缺省 30；启动先 pull 后 push） |
| `eval` | 检索质量评测（自起临时 serve 不碰真实库；recall@k / MRR；全套旗标见 [docs/testing.md](testing.md)） |
| `login` | LDAP 凭证换发（M50）：交互读用户名（可见）+ 密码（隐藏读，或 `LINGTAI_PASSWORD` env 走 CI——绝不进 argv）→ `POST /api/auth/login` → 换发 token 落盘 `[client] auth_token`（复用 `config set` 写入路径；配置文件不存在时骨架起步——首登机器无须先 `config init`）；`--label` 缺省 `hostname -s`；stdout 确认行只打 username/label/token 尾 4 位（绝不打完整 token）；任一失败（401/403/404/503/网络错）退出码 1、既有 token 不动 |
| `install <TARGET>` | 一键接入客户端（`claude-code`：MCP 注册 `~/.claude.json` + hooks 三脚本 `~/.lingtai/hooks/` + hooks 配置 `~/.claude/settings.json` + 记忆规范 `~/.claude/CLAUDE.md` marker 段；`codex`：`~/.codex/config.toml` 的 `[mcp_servers.lingtai]`；`cursor`：`~/.cursor/mcp.json` 的 `mcpServers.lingtai`）——stdio `lingtai local`、写入二进制绝对路径，凭证收敛 `~/.lingtai/config.toml`；不读客户端配置（纯接线动作）；幂等；落点清单见 [docs/integrations.md](integrations.md) §4.6 |
| `uninstall <TARGET>` | 对称卸载——只移除 `install` 写入的内容（不动用户其他配置；无已安装内容即幂等无操作） |

`--type` 取值五件：`episodic | semantic | procedural | feedback | user`。`config` 三个子命令见上表行。客户端配置 `~/.lingtai/config.toml`（`[client]` 七键：server_url/gateway_bind/auth_token/memory_dir/shared_cache_dir/watch_scope/default_user——键表见 [docs/configuration.md](configuration.md)）。
