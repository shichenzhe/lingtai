# 服务接口全景（api）

[English](api.md) | 简体中文

> **本文是什么**：lingtai 对外接口的全景参考——REST 路由表、MCP 工具集、Web UI 路由与 CLI 子命令。每条路由给出方法、权限门与一句话概要；参数族、边界行为与错误码语义在 §1（REST）各功能族分节以及 §3–§5 展开。
>
> **给谁看**：对接 lingtai 服务端的所有人——调 REST 的脚本与服务作者、经 MCP 使用记忆的 Agent 客户端用户、用 Web UI 的运维者，以及驱动 `lingtai` CLI 的任何人。架构背景（五层拓扑、数据模型、写入治理）见 [docs/architecture.md](architecture.zh-CN.md)；接入手册见 [docs/integrations.md](integrations.zh-CN.md)；MCP wire 的扩展授权规则见 [docs/frozen-contracts.md](frozen-contracts.zh-CN.md)。

**接口契约地位**：权限矩阵与错误码语义是接口契约，逐条有效——401 未认证 / 403 越权 / 404 存在性不泄露 / 409 状态机冲突 / 422 请求体不合法，严格区分，不得凭记忆改写。

## 接口面速览

| 接口面 | 入口 | 数量 | 覆盖面 |
|---|---|---|---|
| REST | `http://<host>:8420/api/...` | 81 route 项 / 101 个 method handler | memories、search、transcripts、conflicts、dream runs、handoffs、实体图谱与 entities admin（实体管理）、events、stats/metrics、治理（含审计浏览）、库级导出、users、团队与项目实体、webhooks、模型接入设置、自助 `/api/me`、auth/OAuth、到期触发 due/ack |
| MCP | `POST /mcp`（streamable http）或 `lingtai local`（stdio 网关——只有工具面） | 10 个工具 + 可选的原生 skills 面（缺省关；只在直连 `/mcp` 的 http 形态上，网关不带） | 工具 wire 冻结：agent 面检索/读取/写入/提案/到期提醒确认/交接单列读接手；另有显式开启的 SEP-2640 skills/resources 供给面 |
| Web UI | `http://<host>:8420/` | `/app` 工作台（21 页）+ `/login` | `/app` 静态工作台（原生 JS 模块走 REST，无构建链）：search / memories / entities / transcripts / review 批量+veto / handoffs / stats / profile 自助 / OAuth 授权同意 + 超管组（acl / users / teams / webhooks / audit / system / export / settings） |
| CLI | `lingtai <子命令>` | 15 个顶层子命令（`memory`/`session`/`handoff` 名词组叶 + `config` 3 子命令；`pull` 已于 2026-12-16 退役） | 运维与客户端侧入口 |

## 1. REST（81 route 项 / 101 个 method handler）

计数说明（脚本实核——对 `.route(` 链做括号配对计数）：`api/mod.rs` 69 项 / 84 handler（含 ack + due 两路由、实体管理四端点、`/api/me` 自助四路由（tokens / peers / teams / profile）、账号状态两路由 `/api/users/{username}/disable` 与 `/enable`、`/api/scope-facets` 路由、`/api/audit` 审计浏览路由、`/api/admin/integrity` 存量自检路由、`/api/memories/{id}/restore` 归档行恢复路由、`/api/export` 导出下载；团队 / 项目实体写路由；`/api/events/kinds`）+ `llm_settings.rs` 2 / 4 + `webhooks.rs` 3 / 5 + 配置 `[auth.oauth]` 时由 `lib.rs` 挂载的 OAuth AS 组 6 项 / 7 handler（`/oauth/authorize` 带 GET+POST；须登录的同意页展示信息路由 `/api/oauth/consent` 归本组）+ `lib.rs` 挂载的 `/metrics` 1 / 1。（`/api/system/*` 两 handler 位于 `api/system.rs`，路由挂载在 `api/mod.rs`。）`/mcp` 经 `route_service` 挂载，**不计入**（见 §1.10 末行）。修正注记：上一版数字（66 / 81）漏计了 `api/mod.rs` 里 `/api/users/{username}/disable` 与 `/enable` 两条账号状态路由——现在全部计入，本节 provenance 可按上述括号配对口径从源码复算。`GET /api/l0` 已于 2026-12-16（奥卡姆批 H）从 `api/mod.rs` 移除——上数为移除后的数（mod.rs 恰又回到 66 / 81，但成因不同）。

整个 `/api` 面通用的约定：

- **权限速记**：`reader+ / writer+ / admin+` = 在生效 scope 上具备该 ACL 角色及以上（scope ACL 表 + 按档位的缺省策略）；**超管** = 超管身份门；**已认证** = 任意有效凭证即通过（中间件的 401 已拒绝其余请求）。鉴权关闭时处于信任态，管理面开放——这是单机内网部署的姿态。
- **404 即存在性不泄露（owner 门面）**：owner 门面上（transcript 详情、handoffs、per-user 导出），未知 id 与越权 id 同答 404。scope-ACL 门面相反——行在场但超出调用者角色答 **403**、行不存在答 404，这一面的区分会泄露存在性（`GET` / `PATCH /api/memories/{id}`、status、rollback、restore、versions、两条提案路由、`POST /api/conflicts/{id}/resolve`）。upsert-by-source 另有一面：`source` 键命中别的 scope 里的既有行、而调用者对那个旧 scope 没有 writer 权时答 `403`，新键答 `200`——写者据此能分辨某个 `source` 键在它无权写的库里是否存在。
- **`x-lingtai-storage` 响应头**：全部 `/api/*` 响应（含错误响应）携带 `sqlite|postgres`（后端探测）；UI 与 `/mcp` 不带。不带的例外：被外层中间件截断的响应（鉴权中间件的 401、匿名限流器的 429），以及 OAuth 组的 `/api/oauth/consent`（挂在该层之外）。
- **限流**：`[server] rate_limit_per_min > 0` 时（缺省 0，即不挂载、零漂移），`/api`、`/mcp` 与 OAuth 组启用 per-user 固定窗限流；超限返回 **429**，携带 `X-RateLimit-Limit` / `X-RateLimit-Remaining`（+ `Retry-After`）。认证判定（401）先于限流。另设第二重**匿名窗**：`[server] rate_limit_anon_per_min > 0`（缺省 0 = 关）只限流三通道均无凭据的请求，且只罩程序化前缀（`/api`、`/mcp`、`/oauth`、`/.well-known`——UI 静态面透传，浏览器加载 css/js 永不被限流），超限同款 429 响应头；命中计数在 stats `auth.anon_throttled` 浮现。依赖 peer 地址扩展（真实 serve 恒挂载）；无扩展时 fail-open 放行。
- **失败登录限流**：配置了 `[auth.ldap]` 时，`POST /api/auth/login` 与 `POST /login` 表单（共用一份计数；CLI 走 REST）上的错口令登录按账号与客户端地址（IPv6 按 /64 计）两个维度在滑动窗内计数（缺省 15 分钟内 10 / 30 次）。到阈值后不再外呼 LDAP，直到最早一次失败出窗——REST 答 **429** + `Retry-After`，表单答 303 带错误横幅；每次真做了校验的失败落一条 `user.login_failed` 审计事件（不含口令）。键说明见 [docs/configuration.zh-CN.md](configuration.zh-CN.md) §2.1。

### 1.1 memories：写入、审核、版本

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/search` | GET | reader+ | 混合检索：BM25 + 向量召回 + RRF 融合 + 条件 rerank（§1.2） |
| `/api/memories` | GET | 已认证（带 `scope=` 逐 scope 判 reader） | 带过滤栈与分页的记忆列表 |
| `/api/memories` | POST | writer+ | 写入记忆——先落 **pending**（201）；**系统判定**置信度 `>= x` 的行同调用内自动批 active，`x` = `[governance] auto_approve_min_confidence`——鉴权链已挂载且未配：恒 pending；鉴权链未挂载（无鉴权部署）且未配：`x` 缺省取 0.5（客户端自报的 `confidence` 不采信——见写入说明；procedural 恒豁免）；`[governance] extract_on_add` 开启时，长正文（≥ `extract_min_chars` 字符，缺省 200）经 LLM 拆为至多 `extract_max_items`（缺省 8，钳 [1,32]）条自包含原子事实，逐条过同一道 pending → 自动审门（原文行不落库；拆分行继承 `occurred_at`、不带 `trigger_at` / `expires_at`）——201 DTO 带 additive `extracted_ids`（全部拆分行 id）；LLM 失败或 <2 条回退原文单条（fail-open） |
| `/api/memories/upsert-by-source` | POST | writer+ | 机器 source 幂等写入，mtime 仲裁 |
| `/api/memories/{id}` | GET | 行 scope 的 reader | 读单条；可选 `?at=` as-of 历史读、`?quiet=true` 静默读（不刷 recency） |
| `/api/memories/{id}` | PATCH | writer+ | 编辑——先入版本链快照 |
| `/api/memories/{id}/status` | POST | admin+ | 审核裁决；同时是提案的批准面 |
| `/api/memories/status-batch` | POST | 逐条行级 admin（单条面同门） | 批量状态翻转——逐条结果 `{results:[{id,ok,memory?} | {id,ok:false,error,code}]}`，部分失败不上 4xx；ids 1..=100（空/超限/非法 status → 400）；提案 apply 随单条路径；可选键 `expected_target_pinned`（通告式 additive，布尔——值不是布尔则整个请求 422、零副作用）只作用于「批准在途提案」的条目——与目标现值不符该条答 `code:"stale"`、提案与目标都不动；`true` 即知情批准置顶行上的提案（提案应用、目标改写、置顶位不动）——其余条目忽略该键，不带键与此前逐位相同；可选键 `expected_proposal_versions`（通告式 additive，对象 `{id: 版本号}`——单条面 `expected_proposal_version` 的逐行形态，内容版本是每条提案行一个；值不是整数整个请求 422、负数 400，都零副作用）同样只作用于它点名的「批准在途提案」条目——与提案行链上最新快照号不符该条答 `code:"stale"`；表里的 id 不在批里、或那条不是这种批准，条目对逐行比对无效（任何一处负数照样让整批 400）；失败项的 `code` ∈ `forbidden` / `not_found` / `invalid` / `illegal_transition` / `stale` / `error`；超出调用者 admin 角色的行逐条答 `{id, ok:false, error:"forbidden", code:"forbidden"}`，缺省 `reason` 为 `"status change via REST (batch)"` |
| `/api/memories/{id}/ack` | POST | 行 scope 的 admin（status 面同门） | 到期提醒消费确认——`trigger_at`/`fired_at` 归零、行保留；幂等 `200 {acked:n}` |
| `/api/memories/{id}/versions` | GET | reader | 版本链列表 |
| `/api/memories/{id}/rollback/{version_no}` | POST | admin+ | 回滚到第 N 号快照（可选请求体 `{expected_latest_version}`：读过之后行被改过则 `409`、请求体解不出或值为负 `400`、超过 2 MiB 上限 `413`；会让已应用的提案行离开归档态的回滚 `422`；落 `memories.rolled_back` 审计事件；成功后重嵌向量） |
| `/api/memories/{id}/restore` | POST | admin+ | 归档行的恢复转移——只翻状态位（2026-12-30 起）：状态回到归档前那一版（归档动作自己那条快照里的状态——归档时仍在途的提案行回到 `pending`、`conflict` 行回到 `conflict`；链上没有更早的非归档快照则 `active`——建行即归档、再在归档态编辑的行也回 `active`），其余一律不动：归档后对标题 / 正文 / 标签 / 类型 / 所属范围 / 置信度 / 置顶位 / 来源的编辑都保留（这是与回滚的区别——回滚整体覆盖）；当前行先再快照（reason `restore from archive`）；可选请求体 `{expected_latest_version}`、语义与回滚相同——读过之后行被改过则 `409`、请求体解不出或值为负 `400`、超过 2 MiB 上限 `413`、版本链上有解不出的快照 `500`（数据损坏，不是请求写错）；非归档行 `422`（`memory <id> is <status>, not archived; only archived rows can be restored`）、已应用的提案行 `422`（与回滚同一句文案）；落 `memories.restored` 审计事件（`{memory_id, from_status, to_status}`，`from_status` 恒为 `archived`）；只对没有向量行的行重嵌；响应 = 恢复后的行（与回滚端点同一个 DTO） |
| `/api/memories/{id}/edit-proposal` | POST | 目标 scope 的 writer | 编辑提案——个人库且自动审开启、编辑后内容判定达阈值时同调用内应用，否则门禁（批准前目标不动） |
| `/api/memories/{id}/deprecate-proposal` | POST | 目标 scope 的 writer | 弃用提案——个人库且自动审开启时同调用内应用，否则门禁 |
| `/api/capture` | POST | writer+ | 归档会话 transcript/事件，落请求者名下 owner；请求体上限 64 MiB（仅本路由放宽，留给单次大体量的导入；2026-12-22 起 kind 首个点分段落在服务端自有的事件域里的非 transcript 事件被拒——`400`、零写入；kind 另受形态约束——非空、至多 128 个字符、不含空白与控制字符（与订阅面的条目共用一个校验器；原样判、不 trim），不合的同样 `400` 零写入；其余 JSON 端点沿框架缺省 2 MiB。session-end hook 自 2026-12-13 起经适配器路径逐段上送，不再整文件上送） |
| `/api/index` | GET | reader | scope 索引视图（MEMORY.md 式列表） |
| `/api/due` | GET | 带 `scope=` 逐段 reader + 行级视图 | 到期目录——已触发未 ack 行（缺省不限时间窗——已触发行 ack 前一直在列），hooks 会话启动注入的数据面 |
| `/api/scope-facets` | GET | 已认证（可见性同列表面） | 去重 scope 清单 `{scopes, meta}`——`meta` 给每个 scope 带显示名（用户姓名 / 团队 / 项目名称），Web UI 各处据此显示友好的范围标签（零手输） |
| `/api/admin/embed-backfill` | POST | 本人 `personal:<user>` 的 writer（`/api/capture` 同门） | 全库向量回填（记忆与会话段）——幂等；补没有向量的行，2026-12-23 起也重算掉队的向量（向量行带的内容哈希对不上当前内容的行——嵌入失败之后内容又变了，或 2026-12-29 起哈希是按另一个嵌入模型记的；哈希列落地前写入的向量不带哈希、不动，要重算用 `?force=true`）；掉队行计入同样的 `embedded` / `errors`。可选 `?batch=`（缺省 32），响应 `{embedded, errors, stale, skipped, segments_embedded, segment_errors, backoff, aborted}`——`stale` 是本轮掉队扫描列出的行数（退避中的行也在其中、不进入重算；强制重嵌那一步不扫掉队、恒 0），`skipped` 是条件写跳过的次数（嵌入期间行被改写或已不在：不写、不计入 `embedded`，留给后写者自己的重嵌或下一轮；2026-12-29 起），`backoff` 是本轮因按轮退避没有试的行数——只有内容被端点拒的行（恰 400 / 413 / 422 三类；401 / 404 / 405 / 429 等别的 4xx 不算）才退避，按被拒次数跳轮（1、3、7……轮，`2^fails − 1`，封顶 63；只有前三次被拒记 warn、之后降 debug）；端点类失败（宕机、超时、5xx、限流、鉴权、维度守卫）不进退避、每轮照旧重试；两条早退都以 `aborted: true` 收尾（余下的行不试、不记账，下一轮照常）：**系统性失败**（维度守卫答 `VectorDimMismatch`、401 / 403 / 404 / 429）试到第一行就停、打一条 `warn`；**连续失败刹车**在整轮连续第 5 次非「内容被拒」的失败处停（一条 `warn`；内容被拒不计入、一次成功清零）；跑完整轮是 `aborted: false`（均 2026-12-29 起）；账在进程内（重启即清）、嵌入成功即销、不带 `force` 的手动回填与换嵌入模型都先清账、强制重嵌不走它（强制那一步恒 0；2026-12-29 起）。`?force=true` 是一步**强制重嵌**——用现行嵌入模型重算已有向量（换模型后跑）：每步至多 `batch` 条，先记忆后会话段、各按 id 升序，响应另带 `cursor`；原样回传为 `?force=true&cursor=…` 续跑，直到返回 `null`（连接中断只丢当前步）。`cursor` 不与 `force` 搭配、或游标畸形 → 400。同一进程同一时刻只跑一次回填：另一次在飞（调度器的一轮、或别的调用方）时非 `force` 答 409 `{"error":"embed backfill already running"}`，`force` 那一步答 200 且带 `"busy": true` 与原样回传的 `cursor`（这一步没跑；`lingtai embed --force` 等 2 秒再带同一游标重试，至多 150 次——`busy` 为 true 时以 `busy` 为准，`cursor` 只是原样回传，请求没带就是 `null`、不表示跑完）；不 busy 的响应不多 `busy` 键（2026-12-29 起） |

**列表**（`GET /api/memories`）参数——`type` / `status` / `scope` / `source` / `tags` / `order` / `limit` / `offset` / `since` / `until` / `include_expired` / `pinned`：

- `type`（记忆类型枚举）、`status`（省略 = 不过滤——pending / conflict / archived 行一并返回；generate 等消费方显式传 `status=active`）、`scope`（单值，允许尾星前缀；纯星 → 400）；`limit` 钳制 ≥1、缺省 100；`offset` 缺省 0。分页窗口取在全部谓词过滤后的行集上。
- `since`/`until`（RFC3339 **必带时区**，闭区间，作用于业务发生时间 `occurred_at`（缺值行回落 `created_at`）；非法 → 400）。
- `as_of` 历史回看时点（RFC3339 **必带时区**；G2 通道）——与 `since`/`until` **互斥**（同时给 → 400）。时间效果：行时间（`occurred_at`，缺值回落 `created_at`）≤ 时点的行才可见（折叠为 `time.until`，下推/后滤全链复用）；状态效果：可见集放宽为 active|conflict|archived（pending 仍不放——未审内容不因历史回看泄漏）。不带 `as_of` 的默认面逐字节零漂移。业界对标：Graphiti SearchFilters 的显式 valid_at/invalid_at 区间过滤；与单条 GET `?at=` 同型。
- `as_of` 空串守卫：显式传空或纯空白 → 400（与 `since`/`until` 同族）。
- `tags`（逗号分段多值）：清单内 **OR**（行的 tags 数组含任一所列值即命中——精确、区分大小写的全等），跨过滤字段与其余参数 **AND**；经共享 query IR 双后端 SQL 下推（分页窗口取在过滤后行集上）；空段或超 64 段 → 400。
- `source`（前缀过滤）：行的 sources 数组存在以该前缀开头的元素即命中（逐字节等值字符窗，无 LIKE 语义——`lt:t:` 尾段 content-addressed hash16 不可枚举，前缀是 transcript 反查硬约束）；走窄路径（行级可见谓词 + status + 分页窗全下推，返回序 id ASC——窄路径不滤 TTL，过期行无视 `include_expired` 照常返回，且忽略 `order=`）；**仅可与 `status` 组合**，与其余任一过滤参数同现 → 400（组合语义未定 fail-closed；唯一例外是 `order=`——接受并静默忽略）；会话详情页「提炼产出」反查专用。
- **空串守卫**：六个字符串参数（`type`/`status`/`scope`/`source`/`since`/`until`）任一显式传空或纯空白 → 400（`tags` 空串经多值守卫的空段判定同样 400）。省略即不过滤，这是唯一的免过滤方式。
- `include_expired`（缺省 false）：TTL 过期行默认从列表隐身；`true` 使其显式可见（治理巡检用）。
- `pinned`（等值过滤）：`true` / `false` 各取一边——人置顶的常驻档（见 [architecture.zh-CN.md](architecture.zh-CN.md) §3.6）；省略 = 不过滤；其它取值（空串、`1`、`TRUE`）→ 400（serde 布尔解析错，不是 wire 枚举）。可与上列除 `source` 外的参数组合（同现 → 400——窄路径不开放组合）。不是排序输入：检索（`/api/search`、MCP `memory_search`）不看 `pinned`——置顶是常驻、不是相关；命中的 DTO 带该位。
- `order`（排序白名单）：五个 wire 值——`modified_at`（缺省，`modified_at DESC`）、`created_at`（`created_at DESC`）、`created_at_asc`、`confidence`（`confidence DESC`）、`confidence_asc`（裸列名 = 降序直觉缺省，`_asc` 后缀 = 升序）；非法值 → 400；每种排序恒附 `id ASC` tie-break（同时间戳行分页稳定——ULID 随机段使同毫秒插入顺序不定）；喂 Web UI 表头排序（点击循环 升/降/关）。
- **`X-Total-Count` 响应头**：每次成功列表在分页窗口之外回答过滤后行集总数（GitHub 惯例——窗口元数据与页内行数解耦；Web UI pager 渲染「共 N 条」）；`source` 窄路径经同一契约原语计数，两路一致。
- **scope facets**（`GET /api/scope-facets`）：从调用者**可见行**取去重 scope 清单 + 逐 scope 显示名（行级可见叠加——普通用户见的是行级可见集：本人的 personal scope 加全部非 private 的 team / project scope；超管/无鉴权见全量），`{"scopes": [...], "meta": {"<scope>": {"name": ...}}}` 字典序，上限 200；`meta` 只列解析得出名称的 scope（用户的 `display_name`，或团队 / 项目档位行的名称）——解析不出的 scope 不出现，界面回落通用标签（`SCOPE_FACET_LIMIT`）；无查询参数（空库 → 空数组）；喂记忆页 scope 下拉——数据取 facet 替代手输 scope（超管 scope-meta 路由是 admin 门，为此用途不可达——刻意取「从可见数据取 facet」形态）。
- 门：带 `scope=` 时按去星后的基名判 reader；不带 `scope=` 时走已认证门，普通用户叠加行级可见谓词（超管/无鉴权可看全量）。

**写入**（`POST /api/memories`，201 + 记忆 DTO）——body `{type, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?, occurred_at?}`（`type` 与 `body` 必填——缺键由 JSON 提取器答 422 而非 400；`sources` = 可选的来源串——这条记忆从哪来（文件路径、URL、文档名或会话引用）；`lt:` 打头的条目被拒——见下）。配了 embedder 时行落库后内联重嵌（嵌入失败只 warn——缺的向量由回填补，2026-12-23 起停在旧内容上的向量也由回填重算；重嵌落库时比对内容——读行之后该行被改写或删除就不写）；重嵌是维护性读，不触 `last_accessed_at`——save 落的行出生不带访问时刻（2026-12-19 起；recency 项自 recency 锚点起算、含写入时刻，见 §1.2 的检索条目）。校验 400：`body` 空白、scope 不在 `personal:` / `team:` / `project:` 三前缀内、scope 含 `,`（`scope=` 过滤按逗号切分，带逗号的行无法被单值过滤命中；写 scope 根的管理面同样拒逗号；旧版写入的此类存量行在 scope 不变的前提下照常可更新）、`semantic` / `procedural` 正文不足 10 字符、未知 `type`：

- 行先落 **pending**，自动批是叠加其上的同调用内一步，阈值 `x` = `[governance] auto_approve_min_confidence`。鉴权链已挂载且未配该键时 `x` 不存在，用户写入恒 pending（人工审核是写入治理政策）。鉴权链未挂载（无鉴权部署）且未配时 `x` 缺省取 0.5：系统判定置信度 ≥ 0.5 的非 procedural 行同调用内批准（actor `auto`、reason `auto:confidence>=0.5`、落 `memories.approved`）——而无判定器时置信度缺省即 0.5，所以缺省单机形态下非 procedural 写入会直接落 active。procedural 豁免；判定调用失败则留 pending；显式配置的阈值优先。`sources` 里以 `lt:` 指针命名空间打头的条目，这样的写入根本落不了库：写面在行存在之前就拒（`400`、零写入、文案点名该条目——判定在后端入口，先于抽取与置信度判定，不花模型调用；整个命名空间系统专属，见 §3 的指针族表与下文 edit-proposal 小节）。
- **置信度由系统判定**——请求里的 `confidence` 为兼容既有调用方而保留，但**不采信**：`[governance] judge_confidence` 开（缺省）且配了 `[llm.chat]` 时，由模型在写入时给分；没有判定器（开关关，或未配主模型）取缺省 0.5；判定调用失败时取缺省分**并**不对该行自动批准（fail-closed——留在待审）。Web UI 不再提供置信度输入。
- `scope` 缺省时：多用户形态回填请求者本人的 `personal:<user>`，其他形态用服务器缺省值。
- `expires_at`（可选）：绝对时间 RFC3339，落库时归一为 UTC。非法值 → 400，不传 = 永续；DTO 携带 `expires_at` 键且 skip-None（永续行不出现 null 键）。
- TTL 语义 = 检索不可见，而非数据删除：过期行默认退出列表与检索，`include_expired=true` 时显式可见，`GET /api/memories/{id}` 仍照常返回该行与字段。
- `trigger_at`（可选，到期触发记忆）：绝对时间 RFC3339 到期触发时刻，与 `expires_at` 同一单点归一为 UTC——非法 → 400；**不校验「必须未来」**（过去时间合法 = 下轮扫描即触发）；不传 = 普通记忆。行走同一道 pending → 自动审门——pending 行不触发，审批（→ active）后才进扫描面。DTO 携带 `trigger_at` / `fired_at` 且 skip-None（普通记忆不出现 null 键；ack 后两键同时缺席）。TTL 的镜像：`expires_at` 到点 = 消失，`trigger_at` 到点 = 浮现（`memory.due` 事件 + 会话启动到期目录）。
- `occurred_at`（可选）：这条记忆所述的事发生或被得知的时刻——RFC3339 带时区，与 `expires_at` 同一单点归一为 UTC；非法 → 400；**不校验方向**（过去时间是主用例）；不传 = 取创建时刻。DTO 恒带 `occurred_at`（库内缺值的行读回创建时刻）与 additive 的 `created_at`（Web UI 列表面消费；旧 wire 缺键）。亚微秒输入在同一归一点截到微秒——两后端落库串逐字节相同。
- **PATCH 编辑面**：传入 `trigger_at` 即重挂触发——`fired_at` 强制重置 null（新触发周期）；不传则两键保旧。`occurred_at` 只有双态：传入即归一设值、不传保留库内现值。`pinned` 同为双态：传入即设、不传保留库内现值（`null` 视同不传）。**upsert update 分支**同键三态语义与他键一致：传入即归一设值、不传保旧、空串视同缺席（裸 `""` 绝不入库——字典序下会恒 due 的伪触发）。

**PATCH 编辑**（`PATCH /api/memories/{id}`）——body `{type?, title?, body?, tags?, confidence?, expires_at?, trigger_at?, occurred_at?, pinned?}`：缺键保旧，这里的 `confidence` 按客户端值写入（与写入面不同），`scope` / `status` / `sources` 不可改。任何 PATCH——包括空 `{}`——都会追加一条版本链快照并刷新 `modified_at`；只带 `pinned` 一个键的 PATCH 也是一次编辑（链上 reason 沿用 `edit via PATCH`，不新增常量）。`pinned` 双态：传 `true` / `false` 即置值，不传或 `null` 保留旧值（非布尔值——数字、字符串、对象——是 422；JSON 语法错才是 400）。`expires_at` 只能设值或保旧：没有显式清空（改回永续）的通道（传空串是 400，不是清空）。

**upsert-by-source**（`POST /api/memories/upsert-by-source`）——import 机器 source 写入面，按 `source` 串幂等。body `{source, body, mtime, title?, type?, scope?, tags?, expires_at?, trigger_at?, fired_at?, occurred_at?, pinned?}`（`mtime` 必填，epoch 秒；`type` 缺省 episodic）；响应 `{id, created, skipped_stale, status}`。门：目标 scope 的 writer——既有行在另一 scope 时，还须同时是该旧 scope 的 writer（不得借 source 键把他人库的条目「接走」）。分支：

- body 全同 → no-op（零副作用；响应读作 `created:false` + `skipped_stale:false`——`unchanged` 不是 wire 取值）；
- 服务端副本比推送 `mtime` 新 → 跳过旧值（保留服务端版本；响应带 `skipped_stale: true`）；
- 否则 update——title 为空保留旧值、tags 整体替换、`expires_at` 传入即归一设值、不传保留旧值；`trigger_at` 同款三态（传入即归一设值 / 不传或空串保旧）；`occurred_at` 双态（传入即归一设值 / 不传保旧）；`pinned` 双态（传入即设 / 不传保旧——create 分支同款取值，镜像导入的置顶位往返也走它）；
- 新 source 受 `[governance] require_approval` 门禁约束——命中范围的写入落 pending，未命中的直接落 active。
- `source` 以 `lt:` 指针命名空间打头在入口即拒——`400`、零写入，文案点名该值（与其余写面同一条 `sources entry uses a reserved pointer prefix …`）；`source` 去空白后为空（空串或纯空白）同样拒，文案 ``parameter `source` must not be empty``（空白前缀会命中全库）。两道判定都先于 writer 门、类型解析与判存探测，所以保留指针与空白键都探不出有没有在途提案、也探不出别的行（2026-12-19 起）；
- 判存探测走静默查询：一次静默查询取 sources 以该键打头的候选行，按 id 升序取首个精确命中——只是前缀相同的候选行不再被触 `last_accessed_at`，判存探测本身在任何 upsert 路径上都不再触既有行（此前探测每次调用都触它；2026-12-19 起）。新建臂与更新臂落库后会重嵌，重嵌是维护性读——走静默读取行，不触 `last_accessed_at`（2026-12-19 之前配了 embedder 时是一次响读）；内容相同 no-op 与 stale 跳过两臂什么都不触——upsert 的任何一臂都不触该行的 recency。

**状态裁决**（`POST /api/memories/{id}/status`）——body `{status, reason?, expected_target_pinned?, expected_proposal_version?, expected_scope?}`（`reason` 缺省为 `"status change via REST"`；空串永不进入版本链）。`expected_scope`（2026-12-31 起）是**通用**状态路径的对象级前置条件：调用方声明读取时看到的行 scope，store 事务在行锁内快照之后比对，不符答 `409`（Stale）零写入——与 rollback 的 `expected_latest_version` 同族；批准路径（应用在途提案）带它答 `400`（`expected_scope applies only to the generic status path`——批准在 apply 事务内已复判目标 scope）。批量面逐条门同构（非批准条目带调用方 `expected_scope`、批准条目恒不带）。`expected_target_pinned` 是批准在途提案的知情确认前置条件：调用方声明确认时看到的目标置顶态，apply 事务内比对（读后比对、同款条件下沉目标 UPDATE 的 WHERE、0 行臂重读区分过期与归档），不符答 `409`，提案与目标都不动；「批准在途提案」以外的路径上该键没有对象，带它的请求答 `400`。`expected_proposal_version`（整数，通告式 additive）是同一批准的内容前置条件——审核人看到的是什么内容、批准的就是什么内容：调用方声明确认时看到的提案行自身版本链上最新快照号（提出来之后没人改过的提案是 `0`；提案行每次 PATCH 落一条快照），apply 事务在锁住提案行之后（PG：事务的第一个取锁点仍是目标行——先无锁读提案行一次取目标 id，锁目标行，再锁提案行并重读，比对的数在这把锁之后读；SQLite：连接互斥内）、置顶检查之前比对，不符答 `409`（`{"error": "proposal <id> changed since review: latest version is <actual>, expected <expected>"}`），什么都不写。负数答 `400`（`expected_proposal_version must be a version number (>= 0), got <n>`）；「批准在途提案」以外的路径上带该键同样答 `400`（与置顶键同口径）。不带键的批准与此前逐位相同。批准版本链里已有这条快照的待审提案行（2026-12-23 回滚守卫之前回到待审的存量行）答 `422`（`{"error": "proposal <id> was already applied: it is final and cannot be applied again (undo on the target row's version chain; a new change needs a new proposal)"}`），提案行、目标行与两条版本链都不动——批量面逐条 `illegal_transition`；判定紧跟指针复核（PG 上在两把行锁之后）、自身不取锁；Web UI 详情页对这种行不出「批准启用」。保留 reason：`"proposal applied"` 是 apply 事务归档提案行时落的快照 reason（Web UI 详情页据它判「已应用」），通用路径带上它即拒——单条面 `400`、批量面逐条 `invalid`——行与版本链都不动。简化状态机：仅 `archived → 任意` 被拒（复活须走 rollback，返回 422），其余转换均合法：

- pending→active = 批准；→archived = 驳回；active→conflict = 标记矛盾；conflict→active = 裁决通过；
- **veto 约定**：conflict 行恢复 active 时 `reason` 携带 `veto:` 前缀（Web UI 审核页恒发 `veto:review`）= **人工否决 dream 自动失效**——reason 原样落 `memories.approved` 事件与版本链快照，stats `invalidation.vetoed` 计数恰好扫描该前缀；不带前缀的普通恢复是常规消解，不计入 veto；
- archived 守卫是单事务条件更新，get→act 竞态不能复活归档行。
- 置顶前置条件沿同一条件更新形态：并发置顶下照样成立，不靠确认窗口够窄——Web UI 三个批准入口都带上确认框据以渲染的置顶位——详情页与审核页单条在弹框前重取本行（静默读 `?quiet=true`，2026-12-30 起不刷本行 recency）、409 时重读（详情页重读本行、审核页重读本页）；审核页批量把目标置顶的提案排除在批量外（恒留人审）、其余提案带「期望未置顶」，`stale` 的条目单独提示并重读；选中的条目若不在当前页（选择集跨页保留），弹框前并行 `GET /api/memories/{id}?quiet=true`（同时最多 6 条在途，静默读——不刷这些行的 recency）重取后再判（重取期间两个批量按钮禁用，以重取完成后的选择集为准）；重取答 `404` 的行已不在——跳过、从选择集清掉，出确认框时在确认正文里说明（不出确认框的早退路径走提示条）；其它读不到的照旧整批不发。批量面（status-batch）的键只对「批准在途提案」的条目生效——批里的行异构，其余条目忽略它、不报 400。不带键的批准与此前逐位相同。内容前置条件（2026-12-29 起）同样接三个批准入口：详情页带它已在展示的版本链上的最新快照号——取页面加载时的链，页面加载之后提案被改过则答 `409`、页面重读（版本链一起）；审核页的行 DTO 没有版本号，单条入口在弹框前读一次 `GET /api/memories/{id}/versions`（静默读，排在重取本行之前——两次读之间落进的一次写只会让令牌过期），批量入口对随批的每条提案各读一次（并行、弹框之前，读的期间两个批量按钮禁用）。读完链之后两个入口都再重取本行、与加载时的列表行比对内容字段（`type` / `scope` / `title` / `body` / `tags` / `confidence` / `status` / `pinned` / `modified_at`——每一次写都刷新 `modified_at`）：不同即「在你看到之后被改过」——不开框、不发请求，单条入口提示并重读本页，批量入口整批不发（提示、重读本页）。令牌在审核页盖的因此是「列表加载（别页行：批量前的重取）到确认」这一整段，在详情页是「页面加载到确认」；重取本行之后落进的改动由服务端 `409` 兜住。版本链读不到——审核页上重取本行读不到也一样——就不批准：入口提示、不出确认框，批量入口整批不发（不带令牌发出去等于静默丢掉保护）；详情页的链读失败时页面照常（链表空）但记一位，批准入口在重读成功之前一律拒。批量面的逐行键是 `expected_proposal_versions`——`{id: 版本号}`、点名它作用的提案行（内容版本是逐行的，置顶键那种单标量装不下）；表里的 id 不在批里、或那条不是这种批准，条目对逐行比对无效；对象里任何一处负数都在任何条目处理之前让整批答 `400`。本面的状态码：`409` 前置条件不符（三个前置条件任一——`expected_target_pinned` / `expected_proposal_version` / `expected_scope`——`error` 文案点名是哪个）；`422` 不可达的状态转换（`archived → 任意`）、目标在别的 scope 的提案行、已应用过的提案行（2026-12-24 起——批量面逐条失败）、或键的 JSON 类型不符（非布尔的 `expected_target_pinned` / 非整数的 `expected_proposal_version` 被请求体解析器拒）；`400` JSON 语法错、负数的 `expected_proposal_version`、或在「批准在途提案」以外的路径上带该键；`404` id 不存在。
- apply 事务拒绝目标在别的 scope 的提案行（`422`、零写入）：合法提案行恒创建在目标所在 scope，批准权查的是提案行所在 scope；客户端自带的指针只可能是写面开始拒绝保留指针之前的伪造行——守卫让那个 scope 恒等于目标所在 scope。2026-12-19 起写面直接拒绝整个 `lt:` 指针命名空间：REST save、MCP `memory_add`（两形态）与 upsert-by-source 遇 `sources` 里——或 upsert 的 `source`——以 `lt:` 打头的条目（含裸 `lt:`、未知族与嵌套前缀）答 `400` / `invalid_params`，文案点名该条目：`sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}`。判定按前缀、区分大小写——`LT:` 打头的条目不是指针，照常接受；条目中部带 `lt:` 的（如 `file:lt:edit:01AB`）同样照常接受。命名空间系统专属——它的行只由 capture、dream 各 pass 与 `propose_*` 产生——不变量是两句：提案行只经 `propose_*` 出生（领域层守——`MemoryService::add` / `update` 仍只守提案两族，dream 各 pass 经它们合法地落其余族）；`lt:` 条目不来自客户端（三个客户端入口守：MCP 工具层、REST save 所走的后端入口 `DirectBackend::add`、upsert 入口）。MCP 的判定在工具层，所以 `lingtai local` 网关同样答 `invalid_params`（而不是它对上游拒绝一贯答的 `internal_error`）。PATCH 沿用行上既有的 `sources`，不会新增。守卫之前落库的伪造行留在底账里不动（不做数据迁移）：批准仍被上面的同 scope 检查拦下，且 2026-12-19 起读路径也按 scope 判——单开互斥与 409 的 `existing_proposal_id` 只认目标所在 scope 的 pending 提案行，`proposal_target_pinned` 回填（单条与列表同口径）在目标行不在提案行所在 scope 时读作 `false`——所以只剩一种效应：pending 形态的伪造行留在属主的待审队列里，由该 scope 的 admin 归档即清。其余边界见 architecture §10 已知边界。

**到期提醒确认**（`POST /api/memories/{id}/ack`）——prospective memory 的消费面；无请求体（fire 的 `fired_at` 落账由存储层扫描循环独占——wire 无输入面）：

- 语义 = store `ack_trigger` 单事务：`trigger_at`/`fired_at` 双置 NULL，行本体保留为普通可检索记忆（不再提醒、绝不删除），刷新 `modified_at`，落 `memory.ack` 事件（payload `{memory_id}`——与 `memory.due` 成对可查的 due→ack 观测闭环；actor = 调用者身份，set_status 同款 `human:<user>`、缺失回退 `x-lingtai-actor` 头——fire 侧 actor 恒系统常量 `"prospective"`，两口径有意分流：fire 是系统行为，ack 是人机消费确认）；
- **幂等**：对无 trigger 的行 ack（重复 ack / 迟到 ack）是 no-op 答 `200 {acked: 0}`，不报错；响应 `{acked: n}`，n = 归零行数；
- 门 = 行 scope 的 admin（status 面同门）；预取走 quiet 读（不触 `last_accessed_at`）；**未知 id 在此显式 404**（store 原语对未知 id 静默 0，路由预取收口——幂等只对「行在场的重复 ack」成立）。

**到期目录**（`GET /api/due?scope=&window_secs=`）——已触发未 ack 行列表，CLI/hooks 会话启动注入的数据面：

- 谓词 = `fired_at IS NOT NULL AND fired_at > now − window AND trigger_at IS NOT NULL`（ack 双置 NULL 天然出局），`fired_at ASC` 排序（最老先呈现——待办队列语义）；响应 = `MemoryDto` 裸数组（与列表面同 schema）；
- `window_secs` 缺省不限（已触发行 ack 前一直在列；要 24h 窗显式传如 86400），饱和钳 1e11（chrono 域安全）；`scope` 为单值的尾星语法（空串/纯空白 → 400，严格式；reader 门判去星后的基名——本面不做逗号多值）；
- 门沿 `GET /api/memories`：带 `scope=` 时逐段判去星基名 reader；**行级可见视图在场即无条件叠加**（ACL 精确行授根不因前缀段查询放宽子树可见性——与列表/检索面同款两层正交形态）；`now` 取服务端墙钟；
- 目录上限 200 行、保最老（`DUE_CATALOG_LIMIT` 单源，与 MCP 面共用）；LIMIT 截断发生在行过滤前（不可见行病态堆积可挤占可见行——已记档边界）；逐行渲染（`<id>：<body 首行>（due <trigger_at>）`）单源于 MCP 侧 `render_due_catalog`，`lingtai due` 消费；会话启动 hook 的注入截 30 行（`lingtai due --max-lines`）。不限窗下最老的未 ack 行先占满带上限的列面：`lingtai due` 截断时段尾出一行报未列出的条数（到 200 行上限前是准确数，到上限后写「至少」）——先 ack 掉已处理的，或用 `--due-window-secs` 缩小范围查看其余。

**版本与回滚**——`GET /api/memories/{id}/versions` 列出版本链；`POST .../rollback/{version_no}` 恢复某快照（本身是一次新的链上变更）。2026-12-30 起归档行另有一条只翻状态的出路——`POST /api/memories/{id}/restore` 恢复转移（见上面的路由行）：状态位回到归档前那一版、归档后的编辑全部保留，当前行先以 reason `restore from archive` 再快照、`memories.restored`（`{memory_id, from_status, to_status}`）在同一事务里落；带与回滚相同的可选 `expected_latest_version`，非归档行与已应用的提案行同样答 `422`。Web UI 详情页归档行上的「恢复」发的就是这条恢复转移（2026-12-30 起；此前发回滚）。回滚另落一条 `memories.rolled_back` 审计事件（2026-12-22 起；payload `{memory_id, version_no, from_status, to_status}`——`from_status` 取回滚事务内被快照的旧行状态，归档行的恢复即 `from_status: "archived"` 的那一支；不落 `memories.approved` / `memories.invalidated`——恢复不是新批准，stats 计数不把它读成一次批准）。2026-12-23 起事件在回滚事务内写（store 层）：回滚提交了事件就在、回滚失败了事件就不落；事件写不进去时整个回滚失败（500），不再「回滚成功而没留痕」；PG 上回滚等行锁（别的会话扣着同一行）超过 5 秒同样以 500 失败、什么都不写，不会一直挂着——此前事件在事务提交之后旁路写、写失败只记日志、不上抛。versions 面是 quiet 读，不影响 `last_accessed_at`。每行除 `version_no`/`actor`/`reason`/`at` 外带结构化 `snapshot` 对象（additive）：改动前记忆形态的 14 键 JSON 对象（id / type / scope / title / body / confidence / status / tags / sources / created_at / modified_at / last_accessed_at / occurred_at / pinned——TTL 与 prospective 三键 `expires_at` / `trigger_at` / `fired_at` 不入快照），供内容 diff（Web UI「对比相邻版本」与回滚摘要消费）；服务端解析，损坏快照降级为 `null` 不炸列表。每行另带 `proposal_applied`（additive 布尔键；2026-12-29 起）：只有 apply 事务归档提案行时落的那条快照（保留 reason `"proposal applied"`——「已应用」的事实源）是 `true`，其余行一律 `false`；Web UI 读这个结构化键、不再比对 `reason` 字面（`reason` 留在 DTO 里只作展示）。未知 id 在此答 200 `[]` 而非 404。回滚只覆盖 type / scope / title / body / confidence / status / tags / sources / created_at / occurred_at / pinned（列落地前写入的 12 键快照保留该行现值；置顶列落地前的 13 键快照同样保留该行置顶现值）——不还原这三个未入快照的键（行保留当前 TTL / 触发状态）——未知版本号 → 404。回滚成功后内联重嵌向量（2026-12-22 起；2026-12-29 起只在回滚改了 title / body、或这一行还没有向量行时调——store 把事务内读到的前像与「有没有向量行」带出来，归档行恢复这类纯状态回退前后 title / body 逐字相同、这一行有向量、不打嵌入端点（没有向量行的照样重嵌补上）；重嵌排在索引同步之后——审计事件这时已在回滚事务里落定，端点挂着时这两步都不受它拖累、回滚应答最长等约 60 秒〔嵌入客户端缺省总超时〕；多出的一次嵌入调用与 PATCH 同量级；嵌入失败——含向量写入被维度守卫拒绝——只 warn、回滚照常成功：行原本有向量的，向量停在回退前内容，直到下一次回填——2026-12-23 起向量行带内容哈希，回填按哈希认出它掉队、重算，不带 `--force` 的 `lingtai embed` 也收敛〔回填此前只补没有向量的行、修不了它；升级前写入的向量不带哈希、不重算——要清它们用 `lingtai embed --force` 全库重算〕；重嵌走静默读，不触 `last_accessed_at`）。Web UI 详情页归档行上的「恢复」发的是恢复转移（见上面的路由行）——状态面拒绝 `archived → active`（422），页面改给「恢复」：目标状态 = 最新一条 `status` 在场且非归档的快照里的状态（即归档前一刻；归档后的编辑 / 置顶落下的快照是归档态、被跳过——与服务端同一条规则），请求体只有 `{ expected_latest_version }`。确认框写明将恢复为哪种状态、归档后的修改保持原样、当前状态将作为新版本入链（可再回滚），并给出归档原因（快照存的是改动前的行，归档操作落的那条就是恢复目标，带着当时的 `reason` / `actor`）；dream 归档的行（快照 actor 为 `dream`）另带「下一轮提炼可能再次归档、要长期保留请置顶」的警示——恢复转移不动置顶位。没有这样的快照（版本链为空——含取数失败——或每条都是归档态 / 解析失败）就不出「恢复」。版本链里有应用快照（reason `"proposal applied"`）的提案行是终局：不出「恢复」，版本链上回到非归档状态的快照也不提供「回滚到此版」（归档后的内容修改仍可回退）——撤销去目标行的版本链；2026-12-23 起回滚端点自己也拒同样的回滚（422，见下）；2026-12-24 起状态列回到待审的这种行（那道守卫之前的存量）也不出「批准启用」——状态面对它答 `422`（见上面的状态裁决）。版本链自己的「回滚到此版」确认在目标快照的状态与当前不同时点明状态变化。回滚本身的留痕是上面的 `memories.rolled_back` 事件与版本链。2026-12-23 起回滚端点接受可选的 JSON 请求体 `{ "expected_latest_version": <整数> }`——防旧视图的前置条件：调用方声明确认时看到的链上最新快照号（`GET …/versions` 的最后一行；版本链还空时为 `0`），回滚事务在事务内、取到行锁之后、写回之前比对（判负时事务整体回滚、什么都不落）——版本链是回滚所覆盖字段的完整变更计数，不符即「这条行在你读过之后被改过」。不符答 `409`（`{ "error": "memory <id> moved on: latest version is <实得>, expected <期望>" }`）且什么都不写，调用方重读后再确认（Web UI 的「回滚到此版」在回滚请求上带键、「恢复」在恢复请求上带键，409 时都提示并重读本行）。空请求体、`{}` 与键值为 `null` 同义于不带前置条件——不带键的请求行为与之前逐位相同；解不成这个对象的请求体（含非整数值；`[5]` 这样的 JSON 序列与对象同义——serde 缺省，与其余带结构体请求体的端点一致）或负数答 `400`，绝不静默当成「不带键」；超过框架缺省 2 MiB 上限的请求体答 `413`、不回滚（2026-12-23 之前该路由不读请求体，这样的请求照常回滚）。这个 `413` 是进 handler 之前的请求体上限拒收，先于 handler 里的角色判定——非管理员同样答 `413`；未认证的请求仍先被鉴权中间件答 `401`（那一层在 handler 之外）。同日「终局」成为服务端规则：会让已应用的提案行（带 `lt:edit:` / `lt:deprecate:` 指针、版本链上有 `"proposal applied"` 快照的行）离开归档态的回滚答 `422`（`proposal <id> was already applied: it is final and cannot be rolled back to a non-archived state (undo on the target row's version chain; a new change needs a new proposal)`），提案行、它的版本链与目标行都不动，带不带键都一样；回到该行归档态快照的回滚照常。此前端点会把这样一条行复活成在途提案、可以再被批准一次——只有 Web UI 不出入口。视图过期先答（`409`）——重读之后页面看到的是终态，而不是一句干巴巴的拒绝。

**门禁提案**——创建独立的 **pending 提案行**；个人库且自动审开启时提案同调用内应用（edit 须编辑后内容判定达阈值，deprecate 不设阈值——见上面两条路由行）、目标随即改动，其余情况提案待审期间目标不动：

- edit：`POST /api/memories/{id}/edit-proposal` body `{body?, title?, tags?, confidence?}`（至少一项内容字段）；deprecate：`POST /api/memories/{id}/deprecate-proposal` body `{reason}`（必填）。两者都返回 200——个人库自动审形态返回应用后的目标行，其余返回提案行 DTO。
- 提案的 `sources` 携带 `lt:edit:<目标id>` / `lt:deprecate:<目标id>` 溯源指针，评审期间目标行照常提供检索服务；
- 门 = 目标 scope 的 writer——先判权后响读：PATCH 与两条提案路由统一先静默读行、缺 id 404、无权 403、通过后才响读（2026-12-19 起；有权限的写算目标行一次访问，被拒的什么都不触；404 / 403 次序与 404 应答体不变）；actor = guard 身份，缺失时回退到 `x-lingtai-actor` 头；
- 错误映射：400 请求不合法（patch 全空 / reason 缺失 / 提案嵌套提案）、**409** 单开提案互斥（body 带 `existing_proposal_id`，即目标上、且在目标所在 scope 已在席的 pending 提案行 id，前端可跳转该提案；2026-12-29 起在席行已应用过时（被复活的行仍占着互斥位）正文另带 `existing_proposal_applied: true`、`error` 以 `invalid: ` 前缀带出整句——`invalid: an open proposal already exists for memory <id>: proposal <pid> was already applied — archive it in the review queue before proposing again`（MCP 没有驳回工具，agent 只能从这句读到出路：直连形态以 `invalid_params` 答同一句，`lingtai local` 网关形态以 `internal_error` 带出上游状态与整个 409 正文、出路句在内——见「双传输」一段的错误码注记）；普通在途提案的 409 照旧、不带这个键；2026-12-19 起别的 scope 里的 pending 提案行——守卫之前造出的伪造行，或目标事后被迁了 scope 的合法提案行——既不占互斥、也不被点名）、403 越权、404 目标不存在、422 非法状态（目标非 active / 提案非 pending）；
- 提案行在记忆 DTO 中显式标注：`proposal_kind`（"edit" | "deprecate"）+ `proposal_target`（目标记忆 id）自 sources 指针派生——审阅面渲染「⚠ 提案」tag、tooltip 按类型分「批准将改写目标 #<id>」/「批准将下线目标 #<id>」；普通行两键缺席（wire 形状零漂移）；列表面（主路径与 `source=` 窄路径同）在提案行上额外标注 `proposal_target_pinned`（布尔——目标行现值 `pinned` 的快照，批取不经列表可见谓词；目标已删、或目标不在提案行所在 scope 按 `false`；普通行与单条 GET 的 `?at=` 历史读 / PATCH / search / due 及 MCP 面均不带该键），审核面据此渲染「目标已置顶」标记。单条 GET 缺省路径在提案行上回填同一键（目标行 quiet 读——不触目标行的 recency；目标行已不在、或目标不在提案行所在 scope（伪造行——不为他人的行泄露那 1 bit）按 `false`；目标读失败与列表面同样报错），所以详情页不再回查目标行：标记直接取自提案行，批准确认点明目标与置顶态——弹框前重读一次提案行（静默读 `?quiet=true`：既不触目标行、也不触提案行自身的 recency）。提案 tag 的 tooltip 按状态取：在途行是上面的将来时；其它状态「提案行已不在待审面——不会被应用，目标行不受影响」。详情页另按版本链给归档的提案行标终态：链上有应用快照（reason `"proposal applied"`）→「已应用」（终局——tooltip 以历史陈述点明当次对目标行做了什么、撤销去处）且不出「恢复」；否则「未应用」（可恢复——恢复后重新进入待审面）；链为空不出标注。同一份版本链读法也覆盖状态列回到待审的这种行（回滚守卫之前的存量，2026-12-24 起）：详情页给它「已应用」标注而不是在途的「提案」标注、不出「批准启用」、会离开归档状态的快照不出「回滚到此版」，卡片说明它不能再批准（要了结可在审核队列里禁用）；审核队列自己没有版本链数据，靠状态面的 `422`。CLI 的 `lingtai memory get` 同样不带该键——进程内直连与经远端 serve 两种接法都不带（后者走与 MCP rest 形态相同的网关投影）。
- 记忆 DTO 另有两个只属 REST 读面的可选键（2026-12-30 起；单条 GET 的缺省分支与 `?quiet=true`、列表面每一行都带，`?at=` 历史读与写面应答不带）：`viewer_role`——请求者对该行 scope 的有效角色 `reader` / `writer` / `admin`（与判权同一份 `role_for`、同一份 guard 快照算出，无鉴权信任态恒 `admin`；行既已可见，角色不低于 reader），Web UI 据此出 / 不出动作按钮（审核页行内裁决与勾选框、详情页的批准 / 禁用 / 恢复 / 回滚要 admin，编辑 / 置顶要 writer）、按钮不出的位置给一句权限说明——前端不复制角色判定；`proposal_applied`——只对「归档 × 带提案指针」的行出，布尔，版本链上有 apply 事务落的保留 reason 快照即 `true`（判法同版本端点的结构化键），记忆列表页据此给归档的提案行标「已应用 / 未应用」（详情页另读版本链）；逐行的版本链读失败时列表整页报错（500）、单条读报错（500）——与 `proposal_target_pinned`「目标读失败同样报错」同一记法。MCP 两形态与 CLI 都不带这两个键（rest 网关抹掉、direct 恒缺席）。
- 批准与驳回**不新增端点**：上方的 status 面经 core 门面分支自动获得 apply 语义。批准 edit 提案 = 单事务改写目标行（先做版本链快照）；批准 deprecate 提案 = 目标置 conflict；驳回只归档提案行，目标不动；
- 审计留痕四类事件：创建时落 `memory.edit_proposed` / `memory.deprecate_proposed`，批准时落 `memory.edit_applied` / `memory.deprecate_applied`；apply 分支先于通用批准路径返回，所以被批准的提案不落 `memories.approved`。两类 applied 事件带 `target_pinned`（应用时目标行的置顶位）——`true` 记应用时目标已置顶——不出自两条内置自动路径——只来自它们之外的批准（自动审的应用带「期望目标未置顶」的前置条件，写面直接拒绝一切 `lt:` 条目，提案行进不了置信度自动批）；知情确认是请求的属性（带键），不是 actor 的属性。2026-12-21 起两类 applied 事件另带 `expected_target_pinned`（知情位——请求带的那个布尔值，没带键是 `null`）与 `reason`（调用方 reason 原文）——additive 键：`/api/events` 的 id 键投影把它们滤掉（经它取数的 MCP rest 网关同样看不到），webhook 投原始 payload、看得到（与 `memories.approved` / `invalidated` 早已带的调用方 reason 同类）。入口由此读：actor `auto` 是自动审；人工面里 `reason` 为 `review batch` 是 Web UI 批量、`status change via REST (batch)` 是 REST 批量缺省。两类 applied 事件的 payload 是 `{proposal_id, target_id, actor, target_pinned, expected_target_pinned, reason}`。审计页对这两类的摘要把治理位前置成 tag（目标已置顶 / 知情确认 / 无知情确认——键出现之前写入的存量事件不出），其后是提案与目标的短 id；对 `memories.rolled_back` 显示「<记忆短 id> 回滚到第 {version} 版：{from} → {to}」（状态名本地化；2026-12-22 起——认不得的状态线值原样显示）；对 `memories.restored`（2026-12-30 起）显示「<记忆短 id> 从归档恢复：{from} → {to}」，状态名走同一份映射。

**capture**（`POST /api/capture`）——transcripts 归档在请求者名下（未鉴权与单 token 形态下恒为 `"default"`，payload 中的 owner 字段被忽略——超管除外，见下文「超管通道」）：

- `kind="transcript"` 时 payload 为 `{machine, project, session_id, agent, content, at?, owner?, untrusted?, compact?}`（前五必填；可选 `at` = RFC3339 事件时间，缺省服务端墙钟，非法 → 400 零写入）；
- 其它 `kind` 的事件以请求者本人的名义追加进底账（payload 自由形态，actor = 请求者）。2026-12-22 起 kind 的首个点分段落在服务端自有的事件域里（种类目录的 16 个域——即 `GET /api/events/kinds` 的 `domains`：`memories` / `memory` / `dream` / …；按域表派生——目录里还没有的同域 kind 同样拒）即拒：`400`、正文 `{"error": "kind uses a reserved event domain (<域>): <kind>"}`（回显的 kind 截到 64 个字符，截了补 `…`）、零写入，对任何请求者一致（超管与无鉴权信任态同拒）。比对逐字节（区分大小写、不 trim）：`Memories.rolled_back` 仍是 writer 自有的 kind；
- 可选 `untrusted` 布尔（缺省 false）即外部上下文标记：落库、读面与 `lt:t:` 溯源不受影响；dream encode 门**与** transcript 段检索召回（段索引/段向量守卫）都将其排除（防污染）；
- 可选 `compact`（布尔，缺省 false）标记这次采集来自压缩边界（PreCompact hook 的登记）：行落库后 serve 写 dream_state 键 `wk:dream`，dream 调度循环取到标记即开一轮提炼（最坏约 13 秒后；上一轮开轮不满一分钟时要等满一分钟，上一轮仍在跑时要等它结束且满一分钟），不等 `[dream] schedule_secs`；`schedule_secs` 不大于 60 秒时不会有唤醒轮、由定时轮在 `schedule_secs` 内取走；旧 serve 忽略该键
- 它是 payload 键而非配置键，且只有采集面能设——`session ingest` 无旗标，`POST /api/transcripts` 恒写 `false`。

**静默读**——`GET /api/memories/{id}?quiet=true` 看一眼、不刷 recency（既有 GET 上的 additive 参数，2026-12-30 起）：应答与缺省读同形（提案行照常回填 `proposal_target_pinned`，也带 `viewer_role` / `proposal_applied`），只是不写本行的 `last_accessed_at`；判权次序不变——静默读之后先对该行 scope 判 `reader`，读不到的行照样 403 / 404（`quiet` 不是绕过判权的通道）；显式 `quiet=false` 与缺省读相同（触 recency）；与 `at` 并带以 `at` 为准（as-of 本来静默）。Web UI 审核页批量前的重取与批准在途提案的弹框前重取本行都走它（此前走缺省的响读、会刷 `last_accessed_at`）。

**as-of 读**——`GET /api/memories/{id}?at=<RFC3339 必须带时区>` 返回**T 时刻的行形态**（既有 GET 上的 additive 参数，不是新路由；REST-only）：

- 机制：按 version_no 升序扫版本链，**直取第一条 `at > T` 的快照**（快照 N = 第 N 次变更前的状态，不做重放；`T < at(v1)` → v1 初态；全部快照 `at <= T` 或空链 → 当前行；回滚过的行跨回滚正确，因为回滚本身也是链上变更）。
- 响应：MemoryDto 之上 additive 双键——`as_of`（回显归一 UTC 的 T）与 `as_of_version`（命中快照的 version_no；**当前行 → JSON null**）。不带 `at` 时两键不出现，行为与普通 GET 逐字节一致（未知查询参数被忽略）。
- as-of 是 **quiet 读**，不影响 `last_accessed_at`（普通 GET 仍计入 recency，但只对过了读权门的请求：2026-12-19 起缺省分支先静默读行、对行所在 scope 判 `reader`、通过后才响读——被拒的请求答 403，不触该行的 `last_accessed_at`；404 / 403 次序不变，行不在场答 404、在场才 403，成功应答体同样不变）。
- 门 = **命中形态 scope** 的 reader（快照的 scope 可与当前行不同，门判定针对返回的数据）。
- 校验：`at` 空串/纯空白 → 400；非 RFC3339 或缺时区 → 400；未知 id → 404。
- 已知边界：
  - ① `last_accessed_at` 不入链，快照里的值是偶然值（且不会返回：DTO 无此键）；
  - ② 时钟回拨可致链上 `at` 与 version_no 不同序（as-of 以 `at` 为权威序）；
  - ③ 命中快照的响应不带 `expires_at` / `trigger_at` / `fired_at` 三键——三键不入快照（只有当前行形态才带）；`occurred_at` **入**快照，as-of 按快照值回答（列落地前的 12 键快照回落其 `created_at`）；
  - 本能力只覆盖 system-time——回答「T 时刻这条记忆长什么样」，不回答 business-time 的「T 时刻哪些事实为真」（见 docs/architecture.zh-CN.md §3.3）。

### 1.2 search

`GET /api/search`——未配置 embedder 时等价于纯 BM25，wire 不变。参数全族：

| 参数 | 语义 |
|---|---|
| `q`（必填） | 查询文本；关键词匹配对拉丁字母不分大小写（查询 token 折成小写，去匹配两后端的小写索引词项）；查询语法错误 → 400 |
| `type` | 记忆类型枚举，**逗号分隔多值**（`type=episodic,semantic`）——字段内 OR、跨字段 AND；空段（含纯空白/整参空串）→ 400；每参超 64 段 → 400；任一段非法 → 400 |
| `scope` | 与 `type` 同款多值；逗号即分隔符——scope 名含逗号在本面会被切成多段，所以 scope 名不得含逗号；逐段精确或尾星前缀（`scope=team:a,project:*`；纯星段 → 400）；reader 门逐段判去星后的基名——**任一段 denied 即 403**，不静默裁剪段 |
| `not_type` / `not_scope` | 布尔 NOT 排除，与 `type`/`scope` 完全对称（同套切分规则：空段 400 / 每参超 64 段 400 / scope 逐段沿用尾星语法）；语义 `NOT（匹配任一排除值）`、与正面过滤跨字段 AND 组合；REST-only——MCP wire 冻结不动 |
| `not_scope` 与 ACL | `not_scope` 段**有意不进 ACL 判定**：排除只收窄结果集、不引入新检索锚——无 `scope=` 参数时，普通用户的行级可见谓词照常叠加，排除面无越权通道 |
| `tags` | 逗号分段多值 tag 过滤（REST-only——MCP wire 冻结，同 `not_*` 先例）；字段内 OR（行的 `tags` 数组含**任一**所列 tag 即命中，精确区分大小写全等）、与正面过滤跨字段 AND；同套切分规则（空段 → 400、超 64 段 → 400）；检索面在门面候选级过滤（与 NOT 同模型——被滤项占召回位不重拉，3× 超取 + CAP 窗）；`GET /api/memories` 同款 `tags=`（SQL 下推，分页窗口取在过滤后行集） |
| `limit` | 缺省 20，钳 ≥1 |
| `offset` | 缺省 0（REST-only——MCP wire 冻结）：翻页窗在融合排序**完成后**取（召回 `limit + offset` 条再 skip——融合序确定性：BM25/向量两路 tie 均按 id 升序定序；跨写入抖动为业界检索翻页通例）。`graph_hits`/transcript 通道不裁窗（页码只作用于 hits 主列） |
| `since` / `until` | RFC3339 **必带时区**，闭区间作用于业务发生时间 `occurred_at`（缺值行回落 `created_at`）；非法/缺时区/空串 → 400 |
| `explain` | 取 `1` 或 `true`（大小写不敏感），其余取值 → 400。附带每条命中的融合分路贡献分解，以及带外的 `rewritten_query`（改写器关键词产物，仅在注入改写器时出现）与 `rewritten_time`（改写器解析的时间窗 `{since, until}`，归一 UTC 形态；无时间意图时缺席。**呈现 ≠ 生效**：显式 `since`/`until` 优先） |
| `include_expired` | 缺省 false——TTL 过期行检索面隐身；`true` 显式含过期（与列表端点同参数名同语义） |

响应形状：

- `hits` 数组（条目形状与排序不变）+ 实体图谱命中时的 additive 顶层 `graph_hits` 键（形状见 §1.7 / §3）+ transcript 检索通道开且命中时的 additive `transcript_hits` 键（形状见 §1.4 的 transcript 检索面段；通道自 2026-12-31 三轮 G1 门 §2.20 起缺省开——`[search] transcript_enabled = false` 时键缺席）；
- 普通用户无 `scope=` 走行级可见路径（over-fetch 3× → 融合 → 内存谓词 → 截断）；超管/无鉴权走原路径；
- 缺省命中集**仅 active 行**——pending / conflict / archived 永不出现（本面没有 `status=`；`include_expired=true` 只解除 active 行的 TTL 隐身）；
- 结果偏弱时带 additive 顶层 `retrieval` 键（`[search] confidence_hint`，缺省 true）：`{hint: "low", reasons: [...], suggestion: "rephrase-or-graph"}`——返回命中不足 3 条时 `reasons: ["thin"]`；置信时缺席。
- 2026-12-20 起命中行回填走静默读（单点 `hit_rows`）：逐命中取行不再写 `last_accessed_at`——该面上只有引擎的命中回写写它；底账里已不在的命中行跳过（索引与底账瞬时不一致），应答形状不变。带 `explain` 时 `recency_boost` 自 recency 锚点（访问 / 创建 / 修改的最晚者）起算，行的三个时间都不可解析或 `recency_weight = 0` 时缺席；

### 1.3 检索反馈（已退役）

检索反馈线已于 2026-12-13 退役（奥卡姆批 B），不设弃用期。它的两条 REST 路由——信号采集与聚合下钻——已摘线，请求答路由层的 404（`tests/retired_feedback.rs` 锁定）；检索也不再落 `memory.exposed` 事件。节号保留，交叉引用不受影响。

- **纠正记忆**：发现记忆有误或过时走门禁提案——MCP `memory_edit` / `memory_deprecate`（§3）或 §1.1 的两条提案路由——落一条 pending 提案行交人工审批；个人库且自动审开启时提案同调用内应用（edit 须编辑后内容判定达阈值，deprecate 不设阈值），团队 / 项目库、procedural 与置顶记忆仍留 pending。
- **采集会话原文**：只走采集单点——REST `POST /api/capture`（§1.1）：`lingtai session ingest` 与会话结束、压缩前两个 hook 的投递进程逐段 POST，serve 的 `[ingest]` 调度器则在进程内直调同一门面方法。MCP 面没有采集工具。
- **存量事件**：`memory.feedback` / `memory.exposed` 行在审计浏览里仍可读（§1.8）——这两个种类只为读取存量而保留。

已记录的 wire 破例见 [docs/frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md)。

### 1.4 transcripts 与保留策略

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/transcripts` | GET | 已认证（owner 硬门） | 会话底账列表/检索，裸数组摘要投影 |
| `/api/transcripts` | POST | 本人 `personal:<user>` 的 writer（`/api/capture` 同门——比读面更严）；可选 `owner` 仅超管生效 | 段直写：带显式事件时间 upsert 一条 transcript 段（200 + 落库行回显） |
| `/api/transcripts/{id}` | GET | 已认证（行 owner 门 + 交接窄放行 + 超管通道） | 按 ULID 行 id 或 `lt:t:` 指针回溯 T0 原文 |

**列表**——`GET /api/transcripts?owner=&machine=&session_id=&project=&q=&since=&until=&limit=&offset=&include_purged=`（十个可选参数）：

- 四组等值过滤（owner/machine/session_id/project）、`q` 内容子串、`since`/`until` 闭区间（RFC3339 必带时区，作用于 `at` 列；非法 → 400）、`limit`/`offset` 分页（`limit` 钳制 [1,100]、缺省 20；窗口取在全部过滤后的行集上），以及 `include_purged`（默认滤除 tombstone 行；`true` 供治理巡检可见，摘要投影携带 `purged_at`）。
- **owner 硬门**：普通用户（多用户形态下的非超管）被服务端强制 `owner = 本人`，该入参被静默忽略（「租户不可由客户端声明」的规则；transcripts 无 team/project 共享语义，比 memories 的行级可见更严格）。超管/无鉴权可用 `owner` 过滤任意 owner，缺省全量。
- **空串守卫**：七个字符串参数（owner/machine/session_id/project/q/since/until）任一显式传空/纯空白 → 400。
- `q` 匹配 = 子串包含，通配符按字面处理（`%`/`_`/`\` 经 core `escape_like` 单点转义；sqlite `LIKE` / pg `ILIKE`，ASCII 大小写不敏感天然对齐）。
- 响应是摘要投影行的**裸数组** `{id, owner, machine, project, session_id, agent, at, excerpt, content_len, untrusted}`——`excerpt` = content 前 200 字符，`content_len` = 字符数（两个后端都按字符而非字节计数，中文同样如此）。**本端点不返回 content**，全文经详情路由下钻。排序 `at DESC, id ASC`。**`X-Total-Count` 响应头**携带过滤后行集总数，与分页窗口解耦（同 `GET /api/memories` 惯例；Web UI pager 渲染「共 N 条」）。
- 已知边界：LIKE 子串无相关性排序；content 无索引（带 `q` 的查询是全表扫描，单机底账量级可接受；FTS 升级留待后续）。

**段直写**（`POST /api/transcripts`）——请求体 `{machine, project, session_id, agent, content, at?, owner?}`（前五必填；`at` = RFC3339 事件时间，缺键 = 服务端墙钟）：

- 写入语义 = **capture 单点**：`(owner, machine, session_id)` upsert 轮换 + ReplaceKind 三态 + Rewrite 联动旧 source 记忆软失效 + 段索引/段向量联动——与 `POST /api/capture` 的 transcript 分支同径；差异仅在响应面（200 + 落库 `TranscriptDto` 回显、`status = "exact"`、`GET /{id}` 同 wire 形态；capture 是 204）。
- 坏 `at` → 400 零写入——门面 fail-closed 拒绝，不静默回落墙钟（事件时间保真）。
- **普通用户的 owner 不可客户端声明**：恒取 token 解析出的用户名，未鉴权 `"default"`；body 携带的外来 owner 字段被忽略。超管（及无鉴权信任态）可带 `owner` 代他人写入——用户名不合法 → 400 指名、零写入。capture 的 transcript 载荷内同一键同款生效。
- **写门口径显式记档**：经 `system_write_denied` 判本人 `personal:<user>` 的 writer——**与 `/api/capture` 同门，比读面更严**（owner/admin 缺省可写、显式降权行可封禁；普通用户恒写本人行——owner 由身份解析强制，构造即保证）。eval 管线（`--sow pipeline`）与自举形态是预期调用方；日常会话采集仍走 capture/ingest 通路；
- `untrusted` 不能在此设置——行恒落 `false`（标记经 `POST /api/capture` 传入）；落库行回显的 `content` 截到 24000 字符（`truncated` 标示）。

**transcript 检索面**——`[search] transcript_enabled = true` 时（缺省 **false**——键缺席，零漂移），`GET /api/search` 增 additive `transcript_hits` 块（见 §1.2）：

- 条目 `{id, session_id, at, score, agent, project, snippet, adjacent?}`——检索单位 = ingest 段；`at` = 事件时间；`snippet` = 渲染产物（框架标签 `<past_conversation index="k">` + 自然日期前缀 + 相对表达标注——`timeannot` 单点）；`adjacent`（`[search] adjacent_w > 0` 时）随附同会话 ±w 邻段同款投影（空 → 键缺席）。
- 分层排序：`transcript_hits` 排在 `hits`（及 `graph_hits`）之后，是自带 `transcript_top_k`（缺省 20）与 token 预算（超预算尾裁）的独立证据块；不与 memory 排序做跨层 RRF 融合。
- owner 走身份链（无鉴权 `"default"`）；存储错丢块 fail-open（graph_hits 先例）；MCP `memory_search` 包络同块（§3）。
- 通道全貌（通道内 RRF、会话重排、四机制、双层按需机制注记）：architecture.zh-CN.md §6.6。

**详情**（`GET /api/transcripts/{id}`）——双语义：`:id` 为 ULID 行 id（行 owner 门下直读）或 URL 编码的 `lt:t:` 指针：

- 指针形态要求带 `?owner=`（缺失/空 → 400），普通用户须 == 本人；两代指针走不同路径——新格式经哈希门控区分 exact/changed，旧格式回表到行 id。行缺失时按指针代次分层：新格式答 200+`missing`，旧格式答 404；
- `?max_chars=` 钳制 [1,24000]，缺省 24000；
- 已过期（tombstone）行返回 **200 + status=purged**，携带 `purged_at`、无 content——指针链永不变成断链 404；
- **交接单窄放行**（§2）扩展行级守卫；原文不做脱敏，本人租户限制是普通用户一侧的安全边界；
- **超管通道**：超管（及无鉴权信任态）在两条路径上可读任意 owner 的行——他人 owner 的指针同样答三态（含 `200+missing`），防探测限制（他人 owner 的缺失 → 404）只对普通用户成立。检索面不随之放宽：`/api/search` 的 transcript 命中仍以请求者为 owner 锚。

**保留策略**——原始会话层自动过期（原始层短、提炼层长）：

- `[transcripts] retention_days` 缺省 **30 且默认启用**；`0` = 显式关闭；
- 过期是 tombstone 化——`content` 置空、行与元数据留驻（API 可见面见上方详情段）；purged 行同时退出 dream encode 候选集；
- 两档豁免保内容：**active** 记忆的 `sources` 经任一形态 `lt:t:` 指针引用该行——行 id 指针，或内容寻址的 `lt:t:<machine>:<session_id>:<hash16>` 形态（同会话各段共享豁免）；行 id 超出 owner 的 dream 水位（尚未提炼）；
- 调度器单轮批 ≤500（最老先清）、首轮前 warn 存量预警、有清理轮落一条 `transcripts.purged` 事件；
- MCP `source_view` 同款占位：purged 指针解析为 `status=purged` 并附说明 note（与 `missing` 分层：行在场，内容已清）。

### 1.5 conflicts 与 dream runs

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/conflicts` | GET | 已认证（owner 门） | 矛盾审阅队列（conflicts 表） |
| `/api/conflicts/{id}/resolve` | POST | owner 门 | 人工裁决终态 |
| `/api/dream/runs` | GET | 已认证 | dream run 聚合列表 |
| `/api/dream/runs/{id}` | GET | 已认证 | 单 run 全明细 |

**审阅队列**（`GET /api/conflicts?status=&owner=&limit=&offset=`）：

- `?status=` 取 `open`（缺省）/ `resolved` / `dismissed` / `all`（两个终态各自可筛，`all` 全量兜底；未知取值与空串/纯空白串 → 400）；`?limit=` 钳制 1..=100、缺省 20；`?offset=` 缺省 0（分页窗口——与 `/api/memories` 同形）；
- **owner 门**沿 transcripts 列表形态，外加一处有意收紧：超管/无鉴权可用 owner 入参（缺省全量）；普通用户硬门本人库——显式 `owner=他人` → **403**（裁决面上显式索取他人队列属越权意图，不是拼错的过滤参数）；
- 裸数组响应，`created_at DESC`；行透出全字段（id/owner/kind/left_id/right_id/status/evidence/resolution/resolved_by/resolved_at/created_at——治理审计面；evidence 已是 redact 通道产物）；
- **行内双侧快照**：每行附 additive 可空 `left_memory` / `right_memory` 两键 = 两侧记忆体（serve 侧 `to_dto` 的 MemoryDto 投影）；purged/缺行 → `null`（审核 UI 显式呈现「已不在」——证据链断裂可见而非隐藏）；单侧矛盾（right_id null）→ `right_memory` 为 null。快照 = 批量形态逐 id 静默点查（`get_memory_quiet`，limit ≤ 100 × 2 次本地点查量级可忽略；列队列不触两侧行的 `last_accessed_at`——此前会刷），避免前端 N+1（merge-UI 业界默认）；
- 队列的现行来源 = encode 内挂的横向对账（on-write cross_check）——落行时追加一条 `conflicts.opened` 审计事件（payload conflict_id/left/right/kind，单侧形态 right 显式 null；行 `kind` 为 `on_write_suspect`），这是队列唯一的现行生产者。`audit_unverifiable` 行由抽查 pass 产生至其退役（2026-12-15）为止，此前也由 feedback pass 的隔离产生（反馈线于 2026-12-13 退役）——feedback 存量是单侧形态，其 `conflicts.opened` 事件带 additive 的 `trigger:"feedback"` 标记。现在没有 pass 再落这类行；存量行仍留在队列里、按现行流程裁决。

**裁决**（`POST /api/conflicts/{id}/resolve`；后端 = core 门面单点）——body `{action}`（`confirm` | `dismiss`，必填）+ `{keep}`（`left` | `right`，可选，仅双侧 confirm 消费）。四分支状态机（action × 矛盾对形态）：

- 双侧 confirm（right_id 存在，必须带 keep）：保留侧从 Conflict 态恢复 active；被弃侧走版本链快照归档（reason `conflict resolved by <actor>: keep <kept_id>`，可回滚）；
- 单侧 confirm（right 为 null）：裁决对象即 left 本身，恢复 active，无弃置；
- dismiss——误报：在场两侧恢复 active（本就 active 的侧幂等跳过），行转 dismissed；
- **keep 形态约束**（keep 存在 ⟺ confirm 且双侧）：双侧 confirm 缺 keep、单侧 confirm 带 keep、dismiss 带 keep → 一律 400（静默忽略会掩盖调用方把单侧当双侧的建模错误）。

门序与结果：

- 先读行（未知 → 404），再过 owner 门（普通用户访问他人行 → 403——可见性已立、仅缺归属），最后校验 body 值域（400）；
- 成功答 200 + 更新后的矛盾行；某一侧记忆此后已不在 → 404（事务中止，零迁移）；
- **409 两形态**：对已终态行再裁 / 目标记忆状态与迁移预期不符；
- actor 取 `human:<user>`（guard 身份），缺失时回退 `x-lingtai-actor` 头 / `human:anonymous`；成功后逐迁移行同步检索索引；
- `conflicts.resolved` 审计事件（payload conflict_id/action/keep/actor）warn-not-fail——行与记忆迁移已事务提交，事件是审计旁路。

**dream runs**——`GET /api/dream/runs?limit=`（返回 run 行数上限，缺省 20，钳制 1..=100）：

- events 行按 payload `run_id` 聚合（dream.* 倒序）为 run 行 `{run_id, started_at, ended_at, pass_count, passes[]}`（`pass_count` = 组内事件条数——`conflicts.opened` 等 pass 内事件计入，所以不是 pass 的个数；组内 passes 重排为 `at ASC, id ASC`，payload 全透出）；裸数组，最新 run 在前；
- `run_id` 语义：scheduler 每轮开始时生成一个小写 ULID，整轮 dream pass 事件（含 pass 内 `conflicts.opened` / `memories.approved` / `memories.added`）自动附同一 additive `run_id` 键。调度器轮外的事件（REST/MCP 用户面、CLI 直跑、人工裁决）不带 run_id；无 run_id 的历史事件被省略，不构造伪 run；
- **截尾边界**：取回窗口 = limit × 16 条事件；深于窗口的 run 在窗口内截尾（按 run_id 聚合不分裂，只是尾段 pass 缺席，属低频深 run 形态）；
- `GET /api/dream/runs/{id}`——单 run 全明细：run_id 精确过滤直取（SQL 侧 payload 键过滤，不受列表窗口深度限制）；单 run 取回上限 512 条事件（防御性上限，实践中单 run 事件数为个位数量级）；未知 id / 无 run_id 历史 → 404。

### 1.6 handoffs

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/handoffs` | POST/GET | 已认证 | 建单（from_user 强制；`to_user` 可选——经 `to_team` 或下述缺省物化建团队池单）/ 带 direction+status 过滤的列表 |
| `/api/handoffs/{id}` | GET | from / to / 超管（+ pending/accepted 期间的池团队成员） | 全量 bundle 读；越权 404——done/cancelled 收窄回 from / to / 超管 |
| `/api/handoffs/{id}/accept` | POST | to，或池团队成员（认领） | pending → accepted（非 pending 409）；池单认领是单语句 CAS——并发认领一人 200 一人 409，认领把 `to_user` 物化为认领人（`to_team` 保留） |
| `/api/handoffs/{id}/done` | POST | to + from + 超管（显式的第二道角色门） | accepted → done（非 accepted 409；from 关单 = 收回读权）；池团队的可见性是旁观可见——未认领的成员得 403 |
| `/api/handoffs/{id}/cancel` | POST | from + 超管 | pending / accepted → cancelled（done → 409）；幂等（cancelled 再 cancel → 204） |
| `/api/handoffs/{id}/redirect` | POST | pending：from+超管 / accepted：仅超管 | 改写 `to_user`、单据不换 id；`to_team` 保留（被改写的池单仍对团队可见——一张池出身的定向单） |
| `/api/handoffs/{id}/decline` | POST | 仅 to 且 pending | body `{reason}`；单保持 pending 归 from 处置；池单（无 `to_user`）：不可见方先落 404（可见性门在角色门之前），可见方（团队成员 / from / 超管）缺 decline 角色 → 403——不认领就是池的无操作 |

- 建单强制 `from_user` = 请求者。body `{to_user?, to_team?, from_machine?, from_agent?, to_machine?, to_agent?, note, docs, session_refs, parent_handoff_id?}`：投递目标三选一——显式 `to_user` 建定向单（语义不变），显式 `to_team` 建**团队池单**（`team:<code>` scope 形态，悬空团队 → 400），**两者缺省或空串 = 缺省物化**：serve 解析创建者的团队，恰一个在建单时物化为 `to_team`（零团队 → 400 指路先建团队或显式指定 `to_user`；多于一个 → 400 要求显式传 `to_team`）；纯空白值**不**归一——按显式目标走，store 的目标校验拒以 400；两键同传 → 400（一单一投递目标——歧义从创建面掐掉）。`note` 须为对象且 `state` / `decisions` / `next_steps` / `pitfalls` 四键齐；各键值按契约为字符串或字符串数组（工作台写数组，REST 调用方两形态皆可；存储层只校验键在场，不校验值形态）；`session_refs` 与 `docs` 须为数组（逐项 `machine` + `session_id` / `name` 非空白）；`parent_handoff_id` 悬空 → 400；并校验工作位对——`from == to` 时 machine/agent 须至少一项差异，否则 400（池单无 `to_user`，同工作位拒绝对它不适用）。成功 = 201 + 全量 DTO；
- 列表收 `?direction=in|out|all`（缺省 `all`，非法值 → 400）与 `?status=`（单值或逗号分隔多值 `pending|accepted|done|cancelled`；缺省只列活跃单；未知值 → 400）；`in`（收件箱）含池单支——`to_team` 命中调用者所在团队的活跃单（成员资格由 serve 从花名册解析；store 只收调用者团队作参数、不做权限判定）——`out` 不含池单支、`all` 两支全含；池单走到 done/cancelled 即退出团队支（可见性窗：pending/accepted 对团队可见，终态收窄回 from/to/超管）；超管看全量；行序 `created_at DESC, id ASC`，列表响应不含 bundle 全文——瘦身行以 `docs_count` / `memory_count` 计数键替代；每个 DTO（详情与瘦身行）都带 `to_team`（定向单为 `null`）与可空的 `to_user`（`null` = 未认领的池单），客户端可据此分辨两形态；
- 详情响应携带 additive `declined` 键；每个成功的动作答 200 + 全量 DTO（幂等的重复 cancel 是 204 例外）；redirect 改写 `to_user` 并清空 `to_machine` / `to_agent`（`to_team` 保留）；接手池单把 `to_user` 物化为认领人、`to_team` 留作池出身标记（团队继续看得见这张单）；每次状态变更落一条 `handoff.*` 审计事件——`created` / `accepted` / `done` / `cancelled` / `redirected` / `declined`（payload 只含标识，不含快照内容；payload additive 带 `to_team`——认领的 `accepted` 事件已借物化后的 `to_user` 点名接手人）；状态机、自包含 bundle 设计与 transcripts 窄放行见 §2。
- **Agent 消费面**：session-start hook 注入 `lingtai handoff inbox`（发给我的或我的团队池中可认领的活跃单，至多 5 张，其余以指路行带过），并声明单据内容是其他用户写下的数据；MCP 面为 `handoff_list`（同一瘦身列表）→ `handoff_get`（单据全文）→ `handoff_accept`（受赠人或池团队成员，幂等）。接手留给用户的明确决定，办结（`done`）仍是人的动作——见 §3。

### 1.7 实体图谱、实体管理与观测

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/graph/entities` | GET | reader（+ 行级 fail-closed） | 实体图谱邻域查询 |
| `/api/entities` | GET | reader+ | 实体管理清单：逐 scope 行含别名聚合 + 无向度数 + `q` 子串过滤 |
| `/api/entities/{id}` | GET | reader+ | 实体详情：溯源别名 + 有向关系 + 源记忆摘要 |
| `/api/entities/{id}/aliases` | POST | writer+ | 人工补链（误合并纠正面） |
| `/api/entities/{id}/aliases/{alias}` | DELETE | admin+ | 人工拆链 |
| `/api/events` | GET | 已认证 | 事件游标增量读（`{events, next}`；仅记忆变更 + due/ack 类 kind + payload 白名单投影） |
| `/api/stats` | GET | 已认证 | 只读统计（dream 段冻结为六键：encode/audit/upgrade/merge/decay/quality——`audit`、`decay` 与 `quality` 已退役、恒为 `null`）；additive `auto_review` 段：用户面自动批质量两键（`auto_approved` / `conflict_opened_after`，每 kind 最近 2000 条事件扫描窗——只计 reason `auto:confidence` 前缀，dream 管道批准不混入）；additive `prospective` 段：`pending`（挂账未触发：`trigger_at` 在场、`fired_at` 为 null）+ `fired_24h`（24h 窗内已触发未 ack）——「配了没反应」排障定位：`pending` 不动 = 没进扫描面（还在待审），`fired_24h` 有数 = fire 了没消费；additive `llm_usage` 段：进程生命周期 LLM 用量总账 `{approximate: true, reset: "process", calls, prompt_tokens, completion_tokens}`——不落 events/DB、重启清零，`complete_with_usage` 是唯一写点（usage 缺失端按 0 值计调用事实）；additive `invalidation` 段：dream 自动失效质量——最近 2000 条失效扫描事件中 `actor=="dream"` 的按版本链落款前缀分列（`by_decay` = `decay candidate: `、`by_feedback` = `feedback quarantine: ` 与 `by_audit` = `audit: unverifiable`——三者均仅历史读数：对应 pass 已退役，数字只反映存量事件；`auto_invalidated` = 三者之和），外加 `vetoed`（人工否决自动失效——`memories.approved` 事件 `reason` 带 `veto:` 前缀者，即审核页恢复约定）与 `conflict_open`（未决矛盾行数，复用 `memories_by_status` 的 conflict 计数——零二次扫描）；additive `auth` 段：`{invalid_token_5m, anon_throttled}`——进程生命周期内存计数直读（认证失败节流器 5 分钟窗内的认证失败次数含重复——按任一通道呈递凭证计，Bearer、`X-Lingtai-Token` 或 cookie + 匿名限流器 429 拦截数）；限流关时两键读 0，重启清零，不落 events；additive `daily` 段：`{days, added, approved, opened}`——30 天事件日计数（`DAILY_DAYS`，day 轴 = 今日往前含今日，`YYYY-MM-DD`）；`added` = `memories.added`；`approved` = `memories.approved` + `conflicts.resolved` **合并**（人工审核裁决审计面一列承载）；`opened` = `conflicts.opened`；零日 Rust 侧补齐（连续轴，客户端不补洞）；一次 `event_daily_counts` 契约下推，服务端按 kind 分桶；键缺席 = 旧形态服务端（Web UI 整卡隐去） |
| `/metrics` | GET | 已认证（401 形态，无 UI 302） | Prometheus 文本暴露：`text/plain; version=0.0.4`；门 = `[server] metrics_enabled`（缺省 true；路由恒挂载——关闭时由 handler 自身答 404） |

- `GET /api/graph`（记忆图谱邻域）已于 2026-12-14 退役（奥卡姆批 C），带凭证请求答路由层 404（空响应体）——由 `tests/retired_memory_graph.rs` 锁定；`GET /api/graph/entities` 路径不变、行为不变。
- `GET /api/graph/entities?seed=<名>&hops=1|2&scope=`——实体图谱邻域：seed 是实体名，归一化后先精确匹配 canonical 名、再查别名表，两处都未命中 → 404。TTL 隐身：边的源记忆 `expires_at` 已过期（含 ≤ now 边界）即从图查询隐身——源记忆过期的三元组不返回，全部邻边均隐身时 seed 以 degree=0 单节点形态 200 返回（与「无关系的 hit」同形态）；`expires_at` 解析失败 fail-open 不过滤；底账行保留不删。
  - 节点携带**子图内**无向 `degree`；边保持有向三元组并携带溯源 `source_memory_id`（底账语义，不按状态过滤）；
  - 命中但无关系时返回 200 单节点、degree=0；hops 越界 → 400；
  - REST-only——MCP wire 不动。
- **实体管理**（`/api/entities*`）——实体图谱别名表的人工纠正面：dream 归一化只做小写，抽取漏检与误合并（一个 canonical id 吞并两个不同事物，或同一事物分裂为两个 canonical 名）此前无补救通道。四端点三档门——**Reader 读、Writer 补链、Admin 拆链**（scope 级角色；不是超管门——实体是 scope 数据不是账号数据；不是 require_approval 门——那面只管记忆写入）：
  - `GET /api/entities?scope=&q=&limit=&offset=` ——行 `{id, name, type, aliases[], degree, created_at}`；`aliases` 从别名表聚合；`degree` 计两侧关联关系数（无向）；`q` 小写子串匹配，canonical 名与别名**皆命中**；`limit` 钳 ≥1（缺省 100），`offset` 在全过滤行集上取窗；响应包络 `{total, items}`；`q=` 显式传空 → 400；`scope` 可省略——有身份时回落 `personal:<user>`，否则 `personal:default`——只有显式空 `scope` 才 400；
  - `GET /api/entities/{id}?scope=` ——详情：带**溯源**的别名 `{alias, source, created_at}`（`source` 区分 `dream.entity` 与 `human:*` 写入）+ 携源记忆摘要 `{id, title, status}` 的有向关系（记忆已被 purge 时为 `null`）+ `degree`；未知 id / 实体不在所声明 scope → 同一 404（存在性不泄露）；
  - `POST /{id}/aliases?scope=` body `{alias}` ——插入前归一为小写；解析到另一 canonical id → **400**（409 会分叉双后端错误形态；单一 400 通道保双方言一致）；别名已指向本 canonical id → 幂等 `200` 且**不落第二起事件**（`link_entity_alias` 返回 `bool`，调用方只审计真实变更）；与既有 canonical 名冲突 → 400；canonical id 未知 → 404；`alias` 为空 → 400。成功答 `200 {alias}`（归一后的值）。审计 `entities.alias_linked`（`{entity_id, canonical_id, alias, scope, source}`）；
  - `DELETE /{id}/aliases/{alias}?scope=` ——拆链，`204`；归属条件就是删除语句自身的条件——别名须在 scope 内链到路径 `{id}`，挂在别的 canonical id 上的别名原样保留（校验与删除是同一条语句，中间没有窗口）；实体不在 scope / 别名不在 scope / 别名归属别的实体三种情形同答 404，零删除、零事件；关系解析即刻失效，实体本体与账本行保留（账本事实原则）。审计 `entities.alias_unlinked`（`{entity_id, canonical_id, alias, scope, source}`）——每次人工拆链都落。事后补回同一别名即完整纠偏回路。
  - 事件 `entities.alias_linked` / `entities.alias_unlinked` **不在** `/api/events` 白名单内（该流保持八类记忆变更 kind）；订阅方经 webhook `entities.*` 通配到达。不落事件面：只有幂等 no-op 补链（dream 的 `entity_alias_invalidated` 计数不受人工写入影响）。
- `/api/events?after=&limit=`——事件游标增量读：webhook 投递面消费的同一 `list_events_since` 游标原语的 REST 形态，也是 MCP 订阅 listen 循环 rest 网关形态的数据源。**仅白名单八类 kind**（`memories.approved` / `memories.invalidated` / `memories.rolled_back` / `memories.restored` / `memory.edit_applied` / `memory.deprecate_applied` + `memory.due` / `memory.ack`——到期触发与消费确认对，共用同一事件流）出路由，payload 做 **id 键白名单投影**（仅 `memory_id` / `target_id` / `memory_ids` / `trigger_at` 四键保留——到期时刻对订阅方有信息量；无正文、无用户输入回显、无 `pipeline`/`reason` 管道元数据、无管理面配置字段）：
  - `after` = 事件 ULID 游标（缺省/空 = 从头——core 原语同口径；不透明游标，不校验字形）；`limit` 缺省 100、钳 [1,500]（非数字/负值由 Query 提取器 400 拒收）；
  - 行 = `{id, kind, actor, payload, at}` 自游标升序（`Event` 无 serde derive → `json!` 手拼，stats handler 先例）；
  - `next` = **原始批**批末 id（空批 null）——kind 过滤不回退游标（webhook 投递面同款口径：被滤 kind 照推游标），回填为 `after` 即向后翻页，不漏行不重读；
  - 已认证全局门（stats 同款——本树 auth_mw 统一 401 早退，不做逐 scope 判定）；
  - 审计浏览（超管、全量 payload、全 kind、时间窗）→ `/api/audit`（§1.8）；
  - 审核底账的存量自检（超管：回到待审的已应用提案行）→ `GET /api/admin/integrity`（§1.8）。
- `/api/l0`（L0 会话摘要）已于 2026-12-16 退役（奥卡姆批 H）——路由卸载、答路由层 404；`[gen] l0*` 配置键随之删除（存量配置带 `[gen]` 段启动失败并报键名）。
- `/metrics`——Prometheus 文本暴露，标准 pull 采集端直接抓。响应 `Content-Type: text/plain; version=0.0.4; charset=utf-8`；只有 `# TYPE` 行（宏记录不带 description，无 `# HELP`）。指标族：`lingtai_http_requests_total`（标签 `method`/`route`/`status`）、`lingtai_http_request_duration_seconds`（标签 `route`）、`lingtai_dream_llm_tokens_total`（标签 `pass`/`direction`——逐 dream pass 的 prompt/completion token 计量，含 encode 内的写入时校验（`pass="check"`），另有 `query_rewrite`）、`lingtai_dream_pass_duration_seconds`（标签 `pass`）、`lingtai_search_duration_seconds`、`lingtai_scheduler_ticks_total`（标签 `scheduler`）、`lingtai_webhook_deliveries_total`（标签 `result`）。基数守卫：`route` 标签恒为**路由模板**（`/api/memories/{id}`——具体 id 值不入标签；未匹配与 404 fallback 读 `unmatched`）。HTTP 计数层是最外层中间件——401/404 响应同样被观测。计数器进程生命周期（Prometheus 抓取约定：重启 reset 由抓取端 `rate()` 处理）。鉴权开时无凭据答 **401** 带 `WWW-Authenticate: Bearer`（机器面形态——302 到登录页会让抓取端拿到 HTML）。

### 1.8 治理：ACL、project-team、teams、scope-meta、审计浏览、存量自检

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/acl` | GET | 仅超管 | scope ACL 表列表 |
| `/api/acl/{scope}` | PUT/DELETE | 仅超管 | 设/删单 scope 的角色授权（PUT body `{user, role}` → `{scope, user, role}`；DELETE 带 `?user=`） |
| `/api/project-team` | GET | 仅超管 | project → team 映射列表 |
| `/api/project-team/{project}` | PUT/DELETE | 仅超管 | 映射 UPSERT（天花板校验）/ 幂等删除 |
| `/api/teams` | GET/POST | 仅超管 | 团队根聚合 `{team, name?, note?, members, visibility, modified_at?}` / 新建团队——body `{code, name[, note][, visibility]}`（不必带首名成员；服务端补 `team:` 前缀）；代码在册 → **409 带 `field: "code"`**；审计 `team.created` |
| `/api/teams/{team}` | PUT/DELETE | 仅超管 | 编辑团队信息——body `{[name][, note][, visibility]}`（代码不可改；缺键保留旧值）；删除——成员行与档位行同删、记忆不动；仍被项目引用 → **409 `{projects}`** |
| `/api/projects` | GET/POST | 仅超管 | 项目清单行 `{project, name?, note?, visibility, teams, modified_at?}` / 新建——body `{code, name[, note][, visibility][, teams]}`；`teams` 至多一个团队代码（项目**一对一**归属，或暂不归属）：多于一个 → 400，团队不在册 → 400，代码在册 → **409 带 `field: "code"`**；审计 `project.created` |
| `/api/projects/{project}` | PUT/DELETE | 仅超管 | 编辑项目信息——body `{[name][, note][, visibility][, teams]}`（`teams: []` 解除归属、`["team:x"]` 改归属；改归属时相对新团队判档位天花板）；删除——范围下仍有记忆 → **409 `{memories}`** |
| `/api/events/kinds` | GET | 已认证 | 事件类型目录 `{kinds: [{kind, domain, zh, en}], domains: [{id, zh, en}]}`——类型本地化标题的单源（审计页类型列与下拉、订阅的事件类型多选）；域 = kind 线值首段；审计白名单 68 项 + 采集 3 项（`dream.audit` 等已退役 pass 的条目保留，旧事件靠它取标题）；`domains` 同时是 `POST /api/capture` 的保留域——首个点分段落在其中的非 transcript kind 一律 `400` |
| `/api/teams/{team}/members` | GET | 仅超管 | 成员名册升序 |
| `/api/teams/{team}/members/{user}` | PUT/DELETE | 仅超管 | 角色 UPSERT（首成员隐式建团）/ 幂等删除 |
| `/api/scope-meta` | GET | 仅超管 | 档位行升序——`{scope, visibility, name, note}` |
| `/api/scope-meta/{scope}` | PUT/DELETE | 仅超管 | 档位 UPSERT（天花板校验）——body `{visibility, name?, note?}` → `{scope, visibility, name, note}` / 回退 internal |
| `/api/audit` | GET | 仅超管 | 审计事件浏览——全量 payload 行 `{events, total, kinds}`；过滤 kind×N（逗号分段，闭集白名单，未知 / 空段 / 超 64 段 400）/ actor / since-until（RFC3339）/ payload×N（`payload=<key>=<value>`，可重复 AND——见下方按值筛选一条；2026-12-29 起） |
| `/api/admin/integrity` | GET | 仅超管 | 审核底账的存量自检——`{revived_applied_proposals: [id…], checked_at}`：**回到待审的已应用提案行**（状态 `pending`、带提案指针、版本链上有保留 reason `proposal applied` 的应用归档快照——审核页出「批准」但批准必被拒 422 的行）的 id 列表（升序）；`checked_at` 为 RFC3339；待审行按 500 一页枚举、上限 10 000 行，到上限还没走完响应多一个 `truncated: true`（不超不带这个键；此时列表只是下界——被挤出上限的复活行不报）；按 `modified_at DESC` 活序做的非快照读，扫描期间有待审行离开集合时可能漏报（id 去重；存量以重跑为准）；门同 `/api/audit`（401 / 403）；只读、零写入；`lingtai doctor` 把条数打成一行显示行（2026-12-29 起） |
| `/api/system/config` | GET | 仅超管 | 配置白名单包络，六组 `capability` / `auth` / `runtime` / `governance` / `backup` / `ingest`；五类敏感值（api_key / service_password / postgres DSN / oauth signing_key / auth_token）零输出，只回已配置布尔；模型能力位 `llm_*` 与密钥位 `llm_*_api_key` 读**运行态**（随设置面的保存即时变化），其余为启动快照 |
| `/api/system/settings/llm` | GET/PUT/DELETE | 仅超管 | 模型接入设置（存库，AES-256-GCM 加密落库；按槽覆盖配置文件 `[llm.*]` 基线——chat / chat_small / embedding / reranker / vision）。`GET` → `{saved, running, vector_dims, secrets_ready, key_source, key_path, unreadable}`，密钥一律脱敏为 `api_key_set` + 尾 4 位 `api_key_hint`（仅密钥 ≥8 字符时出现）；`PUT` body 按槽三态（键不在 = 不动、`null` = 清除覆盖、对象 = 整槽替换——`api_key` 留空沿用〔上一份库内覆盖，没有则取配置文件基线〕、`""` 清空；重排槽的 `format` / `model` 键不在同样沿用，不带这两个键不会把它们重置成缺省值），200 `{saved, slots, cleared}`，任一槽校验失败 → 400 带 `field` 且整次不写；`DELETE` 清空整份覆盖（幂等，200 `{}`）；主密钥不可用时 `PUT` / `DELETE` 答 503 `{error, code:"unavailable"}`；审计 `settings.updated`（payload 只含槽位名——密钥与地址都不进事件）。槽对象里的 `timeout_secs` 同样三态——键不在 = 沿用（库内覆盖，没有则取配置文件基线）、`null` = 回缺省、数字 = 覆盖（配 0 → 400，`field` = `<槽>.timeout_secs`）；设置页不发这个键，在页面上保存不会冲掉现行的超时 |
| `/api/system/settings/llm/test` | POST | 仅超管 | 用表单里未保存的值探测一个槽——body `{slot, config}`（不带的 `api_key` / `format` / `model` 沿用已存配置：库内覆盖，没有则取配置文件基线——探测与保存后的真实请求同一形状）；恒 200 `{ok, latency_ms, detail[, dims]}`（端点故障 / 鉴权失败 / 维度不符都是「结果」不是错误；探测超时恒 15s，不看槽位的 `timeout_secs`）；请求形态不合法——未知槽位、配置非法——答 400 带 `field`；不落库 |
| `/api/system/backup` | GET | 仅超管 | 备份快照清单 `{snapshots: [{name, size_bytes, modified(RFC3339 Z)}], keep, latest_success}`；文件名含 UTC 时间戳，字典序倒序即新→旧；`.tmp` 中间产物不进；目录缺席/读失败 = 空清单 + null（观测面降级不 500） |
| `/api/export` | GET | 仅超管 | 库级 Markdown 导出附件（`text/markdown`）：全状态记忆逐条；可选 `scope` 过滤（逗号多值——对应 Web UI 的范围勾选；每段是一个范围或尾星前缀；空段 / 超 64 段 → 400；而整个 `scope=` 为空或纯空白 = **不过滤** = 全库导出）、`with_transcripts=1` 追加 T0 原文（**不受 `scope` 过滤**——底账部分跨全部 owner 读取，故带 scope 的导出仍带每个 owner 的原始会话原文；导出页在勾选框旁明示这一点，附带底账时文件头同步标注）、`max_chars` 截断上限（缺省 24000，0 = 不截断；截断如实标注，不静默）、`archive=zip` 换 zip 形态——同一行集打成 ZIP 附件（`application/zip`，顶层目录 `lingtai-export-<ts>/`——OKF 树：`personal/<用户>/memories/<id>.md` + `team/<团队>/memories/<id>.md` + 根 `INDEX.md`，`with_transcripts` 追加 `transcripts/<owner>/<id>.md`；无法映射到目录的 scope 跳过并 warn、不失败）——非法值（显式空串/纯空白/未知值）答 400、不静默折回 md（与 per-user `format` 同款惯例）；逐条 frontmatter 与 `lingtai memory export` 同口径——`/app/export` 页的数据面；非超管 403 `forbidden for scope export as admin`（面名 2026-12-30 起由误写的 `users` 订正为 `export`，判定不变） |

- **ACL**——`PUT /api/acl/{scope}` body `{user, role}` 做 UPSERT 并返回 `{scope, user, role}`；`DELETE /api/acl/{scope}?user=` 删一行（204，行不存在同样 204）；两者都不落审计事件。`{scope}` 含逗号 → 400（`scope=` 过滤按逗号切分，带逗号的行永远命中不了），其余形态不限。
- **project-team**——promote L2 的目标解析表：`PUT` body `{team}` 做 UPSERT 并返回行 DTO `{project, team, created_at, modified_at}`；`DELETE` 幂等 204；审计 `project.team.set` / `project.team.delete`。路径形态：`{project}` 是裸 slug（无冒号、无逗号，≤64 字符），body 的 `team` 是两段 `team:<name>`（name ≤64、无逗号）——否则 400。`PUT` 挂 GitLab 式天花板校验（目标 team 为 private 且 project 档位更开放 → **409**，形状见下）。
- **teams / projects（实体）**——团队即 `team:<代码>`、项目即 `project:<代码>`：代码在建时录入（校验 + 唯一，重名 409 带 `field: "code"`，界面据此落到代码字段）且不可改；**名称必填**（清单与范围标签靠它显示），可与备注、可见性一起编辑（「编辑团队信息」/「编辑项目信息」）。项目至多归属一个团队（映射表以项目为主键），也可暂不归属——界面有「未归属项目」入口，重新挂回走编辑。天花板：项目不得比所属团队更开放（改归属时相对新团队判）。删除有守卫：团队仍被项目引用 → 409 `{projects}`，项目范围下仍有记忆 → 409 `{memories}`；两种行都带 `modified_at`。路径与字段规则：`{team}` 须是两段 `team:<code>`，`{project}` 是裸 slug；未登记的根 PUT 答 404 / DELETE 答 204；`name` ≤64 字符、`note` ≤1000；`visibility` 缺省 `internal`；新建答 201 + 行；审计 `team.updated` / `team.deleted` / `project.updated` / `project.deleted`。
- **模型接入设置**——五个槽位作为覆盖文档存库，**保存后即时生效**——在处理这次请求的进程上（热刷新：运行中的客户端槽位——检索 embedder/reranker/查询改写、写入面 extractor/judge、dream 双模型、采集 vision——原地重建；飞行中的请求持旧客户端跑完）。**其余进程约 30 秒内收敛**：热刷新是进程内的，所以每个 serve 进程（api 副本与 worker 一视同仁）每 30 秒从库里重读一次文档，密文变了才重建自己的槽位（没变不解密、不重建）；`GET` 应答前先重读，设置页读数恒为库内现行值。没有 `restart_required` 标志——没有任何改动需要等重启。嵌入模型的 `dims` 锁定为库内向量维度。在已有配置上**更换向量模型**（接口地址或模型名）并保存，内联不重算任何已有向量——它们仍是旧模型算出的，直到定时回填的下一轮：2026-12-29 起那一轮把全部带指纹的记忆向量按新模型重算（此前写入的向量与段向量不动——仍靠强制重嵌）——所以设置页会在表单上方给出提示——带指纹的记忆向量在下一轮回填自动重算，升级前写入的向量与会话段向量仍要执行下面的命令一次——和要在服务器上执行的命令：`lingtai embed --force`（按游标分步、中断后带 `--cursor` 续跑，见下文 `embed` 命令行一行）。提示由页面比对保存前后生效的模型得出，所以清除已保存的覆盖、回落到配置文件里的另一个模型时同样会出。提示不落库：页面刷新后不保留；「先清除、之后另配一个模型」也不会出（页面看到的是首次配置）——这种情形请手动跑一次 `lingtai embed --force`。设置页按槽位分页签（当前页签记在网址里，如 `/app/settings#reranker`，页签标题带来源标签）；重排槽有「接口形态」下拉（TEI / Cohere），TEI 形态不收模型名；保存时留空的密钥沿用——先看上一份库内覆盖，没有则取配置文件基线（页面提示「留空则保持不变」对两者都成立）。主密钥取 `[security] secrets_key`，缺省 `<data_dir>/secrets.key`（自动生成，0600）——须随数据库一起备份，多节点部署须显式配置同一把；主密钥不可用时设置页只读（`secrets_ready: false`）。`/app/settings` 页的数据面。
- **teams**——成员名册是授权数据（决定 `team:<name>` 子树的可见主体）：档位缺行时读 `internal`；成员行 `{team, user, role, created_at, modified_at}` 升序；`PUT` body `{role}` 做 UPSERT 并返回行 DTO `{team, user, role, created_at, modified_at}`；`DELETE` 幂等 204——行不存在同样答 204 且照落审计事件（project-team 与 scope-meta 的 DELETE 路由同口径）。审计 `team.member_added` / `team.member_role_changed` / `team.member_removed`。
- **scope-meta**——档位写入面：`PUT` body `{visibility, name?, note?}` 做 UPSERT 并返回 `{scope, visibility, name, note}`，天花板校验、违例 409 列明细；`DELETE` 删行 = 回退缺省 `internal`（project 侧视同调档 internal 校验），幂等 204。审计 `scope_meta.visibility_changed`。
- **`/api/audit` kind 白名单**——审计浏览的 `kind` 过滤是**闭集白名单**（`AUDIT_KINDS`，68 项）：组合根聚合各域事件常量（memories 含 `memories.rolled_back` / `memories.restored` / memory 提案-到期-确认，外加已退役的 feedback / exposed 两类（留给存量事件）/ conflicts / monitor-retention / user 账号族含 `user.login_failed` 与 `user.purged` / dream 各 pass（含已退役的 audit / decay / quality / feedback / link，留给只读目录）/ webhook 族含 `webhook.skipped`+`webhook.disabled` / entities / team+scope-meta / handoffs / 模型接入设置（`settings.updated`）/ `transcripts.purged`）；未知 kind → **400**，绝不静默空集。白名单漏列的 kind 仍全量可见（漏 = 损失过滤面不损失可见性）；新增事件 kind 落库须同批同步本表。
- **`/api/audit` 包络与时间界**——行携带**全量 payload**（无投影——Langfuse audit log 同态；对照 `/api/events`：那条 authed 流保持 id 键投影），包络 `{events, total, kinds}`，其中 `kinds` 回显白名单全集 = 前端下拉单源。`since`/`until` 为带时区 RFC3339，作用 `at` 列成**半开区间 `[since, until)`**——**不是** memories 面作用 `created_at` 的闭区间 `[since, until]`：`at` 恰等于 `until` 值的行**被排除**，拿某事件自身时间戳当 `until` 传会差掉那一行。
- **`/api/audit` 排序与分页**——`total` 与分页窗口解耦；`limit` 缺省 50 钳 [1,200]，`offset` 在过滤后行集上取窗；行序 `at DESC, id ASC`（最新在前，ULID 定平局）。门：未鉴权 401、已认证非超管 403、鉴权关信任态开放（users 族门口径）。
- **`/api/audit` 按值筛选（payload）**——`payload=<key>=<value>` 按事件载荷里的一个值收窄行（可重复；多条之间 AND，与 kind / actor / 时间窗同栈叠加；`total` 与分页窗口同栈）。`<key>` 须匹配 `^[A-Za-z_][A-Za-z0-9_]*$`（键作为 JSON 路径参数绑定、不拼进 SQL——带点 / 引号 / 空白或数字起头的键 → **400**）。`<value>` 四种字面形态：`true` / `false`（只命中 JSON 布尔：字符串 `"true"` 或数字 `1` 都**不**算）、`null`（JSON null **或键缺席或 payload 不是对象**——三者在两后端同读数）、`!null`（非空的任何值）；其余文本是对 JSON **字符串**的精确等值（大小写与空格都算；写成数字或布尔的拼写的那种文本不命中任何行）。一条里没有 `=`、以 `!` 起头又不是 `!null`、值含控制字符（NUL、制表、换行等——PostgreSQL 的 text 参数不可含 NUL，解析器在两后端一致地拒掉，而不是一边 500、一边空集）、同一键出现两次、`payload=` 超过 64 条 → **400**。Web UI 审计页的两个下拉建在它上面（目标置顶位 → `target_pinned=true/false`；知情确认 → `expected_target_pinned=!null/null`）。

**档位天花板 409 形状**——七个天花板写入点共用：此处点名的四个（`PUT /api/scope-meta/{project:…}` 调档 / `PUT /api/scope-meta/{team:…}` 收紧 / `PUT /api/project-team/{project}` 挂映射 / `DELETE /api/scope-meta/{project:…}` 回退 internal）外加 `PUT /api/teams/{team}` 改可见性、`POST /api/projects` 带团队新建、`PUT /api/projects/{project}` 编辑（team 侧 DELETE 豁免——回退 internal 恒不违例）：

```json
HTTP/1.1 409 Conflict
{
  "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
  "code": "conflict",
  "violations": [ { "project": "<slug>", "team": "team:<name>" } ]
}
```

不变式：经映射的 project 档位不得比所属 team 更开放（internal > private）；响应体逐项列出违例 `(project, team)` 对；不级联、不静默改写。校验失败返回 400 `{"error": ...}`：scope 非 `team:<name>` / `project:<slug>` 两段根（scope-meta 面：白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`；project-team 面更宽——路径 `project` 是无冒号的裸 slug、≤64 字符，body 的 `team` 是两段 `team:<name>`、name ≤64）、`personal:*`（personal 私有语义不入档位面）、`visibility` / `role` 值超出 `private|internal` / `reader|writer|admin`。

### 1.9 users、导出/抹除、webhooks

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/users` | GET/POST | 仅超管 | 账号列表 / 建号——body `{username, is_admin?, display_name?, email?}`，201 `{username, token}`（token 仅返回一次）；重名 → 409 |
| `/api/users/{username}` | PATCH/DELETE | 仅超管 | 翻超管位——`is_admin` 必填，可选 `display_name` / `email` 一并改 / 删号 |
| `/api/users/{username}/reset-token` | POST | 仅超管 | 吊销全部 token、签发一枚新（恒永久） |
| `/api/users/{username}/login-code` | POST | 仅超管 | 签发一次性登录码（短时效、一次性；`?code=` 浏览器换发） |
| `/api/users/{username}/disable` · `/api/users/{username}/enable` | POST | 仅超管 | 禁用 / 启用账号 |
| `/api/users/{username}/tokens` | GET | 仅超管 | 令牌列表 `[{id, label, created_at}]`（本 DTO 无 `expires_at`） |
| `/api/users/{username}/tokens/{id}` | DELETE | 仅超管 | 单枚吊销，幂等 204 |
| `/api/users/{username}/export` | GET | 超管或本人 | GDPR 数据导出（jsonl / md / zip） |
| `/api/users/{username}/purge` | POST | 仅超管 | 分层抹除（memories / full） |
| `/api/me/tokens` | GET | 已认证（本人） | 本人 token 元数据 `[{id, label, created_at}]`——无 hash 无明文 |
| `/api/me/profile` | GET/PATCH | 已认证（本人） | 本人档案读 / 自编辑 `{display_name?, email?}` |
| `/api/me/peers` | GET | 已认证（本人） | 本人姓名目录——本人 + 所在团队全部成员 `{peers: [{username, display_name}]}`（未登记为 `null`） |
| `/api/me/teams` | GET | 已认证（本人） | 本人团队隶属 `{teams: [{team, role}]}`——建单表单团队下拉的数据源（§1.6） |
| `/api/webhooks` | GET/POST | 仅超管 | 订阅列表 / 建订阅 |
| `/api/webhooks/{id}` | PATCH/DELETE | 仅超管 | 部分更新 / 删订阅 |
| `/api/webhooks/{id}/replay` | POST | 仅超管 | 回拨投递游标做回放 |

**账号管理**：

- 建号/重置时 token 仅返回一次：明文永不写入存储、日志或事件。建号 body `{username, is_admin?, display_name?, email?}` → 201 `{username, token}`；`display_name` 可缺键，但显式传入时须非空白且 ≤64 字符（否则 400）；用户名已被占用 → 409（并发撞主键同答 409）；审计 `user.created`；
- `PATCH {is_admin, display_name?, email?}` 翻超管位——`is_admin` 必填（缺键是 extractor 的 422）；把含自己在内的最后超管降级 → 409（单语句条件判定；审计 `user.role_changed`）；带档案字段时另落 `user.profile_updated`；响应 `{username, is_admin, display_name, email}`。最后超管行同理禁用/禁删（409）；
- `disable` / `enable` 答 200 + 用户行并落 `user.disabled` / `user.enabled`；`DELETE …/{username}` 连同该用户的 `user_tokens` 与 `scope_acl` 行一并删除（memories / events 不动）——204，审计 `user.deleted`；
- `GET …/tokens` 升序列出 `[{id, label, created_at}]`（本 DTO 无 `expires_at`）——库里只存 sha256 token hash，列表连 hash 也不带；
- `DELETE …/tokens/{id}`——审计 `user.token_revoked`（仅实际删行时落）；
- `reset-token` 吊销该用户全部 token 并签发一枚新的**永久** token（reset 不吃任何 TTL）。
- `login-code` 签发一次性登录码（#20 签名 URL）：`ttl_secs`（缺省 900、钳 60–86400）。响应 `201 {username, code, expires_at}`——code 明文唯一一次可见（库存 sha256），兑换后即该用户的普通令牌（任意页 `?code=` → Set-Cookie `Path=/` + 302；登录 cookie 两流同一全站形态——cookie Path 限定试过当日退役：Path 只限浏览器发送范围、不是安全边界，`Path=/app` 反把壳页 JS 的 /api 调用全打 401）。旧 `path` 请求键退役，勿再携带。审计 `user.login_code_issued` / `user.login_code_used`（payload 不含码）。ttl 违例 400。

**自助面 `/api/me`**——token 持有者本人的面；身份取认证态（路径**零参数**——不存在「探测别人 id」的面），超管同样走此面（管理面 `PATCH /api/users/{u}` 保留不动；审计 `actor` 字段区分操作方）：

- `GET /api/me/tokens` ——调用者本人 token 元数据 `[{id, label, created_at}]`，与超管列表同一 `TokenDto` 契约（无 hash 无明文——凭证等价物不出存储）；
- `GET /api/me/peers` ——本人的同事姓名表：`{peers: [{username, display_name}]}`，覆盖**本人 + 所在团队的全部成员**，按用户名排序（`display_name` 未登记为 `null`，工作台回落用户名）。团队成员关系不对外，暴露面限定在同队同事、不开全量用户目录：他队成员与陌生用户不出面（工作台团队页本身——成员名册——仅超管可见）。本面 401 只表示「无身份」——鉴权关闭形态恒 401，工作台先问身份、已登录才取。
- `GET /api/me/teams` ——本人的团队隶属：`{teams: [{team, role}]}`，`team` 为完整 `team:<code>` scope 形态（即 `to_team` 存储的形态，建单表单的团队下拉与缺省物化规则说的是同一种形态——§1.6）。暴露面与 peers 同界：只含本人团队、不开更宽目录（完整名册仍在超管团队页）。本面 401 只表示「无身份」。
- `GET /api/me/profile` ——`{username, display_name, email, created_at, disabled_at}` + additive `is_super`（取认证态而非档案列；/app 工作台侧边栏消费它裁剪管理组；外壳在回到本页时再探一次，探到确定形态〔有登录身份或信任态〕且与建文档时不同才整页重载〔切回 / 网络恢复那一次遇到页面主体里的草稿或开着的模态框就让路〕）+ `has_profile`——档案表单初值数据源。**有效凭据恒 200**：bootstrap 超管（`[server] auth_token`）是不入 `users` 表的配置身份（保留名 `default` 不可建），答 `has_profile: false`、档案列全 `null`、`is_super` 取认证态——本面上 401 只表示「无身份」；
- `PATCH /api/me/profile` body `{display_name?, email?}` ——逐字段 PATCH 语义：**缺键保旧**，传字符串即覆盖（空串清列——落 NULL，读回 `null`）；响应 200 + `{username, display_name, email}`（服务端权威终态）；审计 `user.profile_updated`（payload 镜像请求；`actor = human:<本人>`——与超管面同 kind 事件，经 actor 区分操作方）。LDAP 用户可编辑本地列；密码面维持上游教义。没有档案行的身份（bootstrap 超管）答 **404**——零写入、零审计；
- **鉴权关 = 恒 401**：与 stats 的「已认证全局门」（信任态开放）不同，`/api/me` 面是身份绑定面——无身份即无「本人」，无鉴权部署同样答 401。（这种形态由工作台自行处理：侧栏摘掉「个人设置」入口，直开 `/app/profile` 显示说明而不是跳走；通用的 401 处置自 2026-12-27 的 api-401-routing 批起也认这个形态——读答 401 先现探一次身份面，这种形态下按普通失败落地、不跳转。）

**导出**（`GET /api/users/{u}/export?format=jsonl|md|zip`，缺省 jsonl）——数据主体本人的数据（Art.20 可携带权）：

- 内容 = `personal:<u>` scope 的**全 status** 记忆（含 pending/conflict/archived——数据主体有权拿到全部）+ `owner=u` 的 transcripts 全字段（指针消费面所需的 id/machine/session_id 在列）；他人行与共享 scope 完全不混入；
- **jsonl**（`application/x-ndjson`）：首行 `{"kind":"export.meta", username, generated_at, counts}`，随后每行一条——`{"kind":"memory", …}`（18 键——`kind` + `Memory` 全字段，含 `expires_at` / `trigger_at` / `fired_at` / `occurred_at` / `pinned`）/ `{"kind":"transcript", …}` 全字段含 content；
- **md**（`text/markdown; charset=utf-8`）：单流——头部（用户/时间/计数）+ 逐记忆 `memory_md` frontmatter 块 + 逐转录 `transcript_md` 块，**不截断**（导出是全量快照；UI 导出的 24k 截断只作用于浏览面，这是两处唯一的有意差异）；
- **zip**（`application/zip`）：同一行集按 OKF 树打包——顶层 `lingtai-export-<u>/` 目录，`personal/<u>/memories/<id>.md` + 根 `INDEX.md`，本人 transcripts 按 `transcripts/<u>/<id>.md` 收录（不截断——`max_chars=0` 同 md；UI 导出的浏览面截断口径不适用于 per-user 导出）；
- 三种形态都返回 `Content-Disposition: attachment; filename="lingtai-export-<u>.<ext>"`（用户名经白名单折叠，无头注入面）。响应是**原文、不做 redact**（授权态访问，脱敏会破坏用途）；
- 权限：超管放行；普通用户被服务端强制 `u == 请求者`——他人用户名答 404 且与无行同文案（存在性不泄露）；未认证 401；
- **用户不存在 404 前置检查仅多用户形态生效**（users 表有行或 LDAP 已配置；bootstrap 超管 "default" 是 users 表外的配置身份，恒过自身前置检查）：信任态按谓词直取——default 部署返回该名下全库，ghost 用户名返回空 bundle 200；
- `format` 校验走 Query 面 **400** 惯例（非法/显式空串/纯空白值答 400 并附用法指路；purge 的 body 面是 422）。

**抹除**（`POST /api/users/{u}/purge`，body `{"scope":"memories"|"full"}`）：

- 空 body / `{}` / 缺键 = 缺省 **memories** 档：物理删除 `personal:<u>` 子树——记忆 + 版本链 + 向量 + 涉及的边 + personal 实体图谱（图谱档在两后端先清 `entity_aliases` 再清 `entities`，对应响应 counts 的第十一个键）；
- **full** 档追加 transcripts（owner=u）+ handoffs（from/to 双向全清——幸存交接单指向被抹除父单的 `parent_handoff_id` 在 DELETE 前先置空，第三方交接单不会被外键阻塞）；
- **共享资产不删**（`project:*`/`team:*` 记忆与图谱保留——即使源自该用户，晋升后是团队资产）；
- 幸存行里的个人痕迹匿名化为 `human:purged:<sha256(username)[..8]>`（同人同标识、不可逆、可区分）：events 审计流**永不删除、只匿名化**（actor + 九个白名单 `user.*` kind 的 payload username 键——`created` / `token_reset` / `disabled` / `enabled` / `deleted` / `role_changed` / `token_revoked` / `token_issued` / `ldap_login`；GDPR Art.30 要求保留处理记录；`user.profile_updated`、`handoff.*`、`team.member_*` 及其余 kind 的 payload 不动），幸存共享 scope 版本链的 actor 同款匿名化；
- owner 键缓存同趟清理——l0 摘要缓存与 per-owner 的 dream 水位键；
- 事务末落一条 `user.purged` **tombstone** 事件（actor = 操作超管；payload = scope + counts + `username_purged`，是「抹除发生过」的自证）。**幂等**：对空集重跑 = 全计数 0 + 再落一条 tombstone；
- 权限 = **仅超管**（不可逆且离职场景本人常失联——无自毁路径；门序 403/404 先于 body，body 不合法也先答 403；无鉴权 = 信任态）；
- 错误面：`scope` 键存在但值非字符串、未知值、坏 JSON、**整个 body 非对象**（数组/数字/字符串/整 body `null`）→ **422**（破坏性端点不静默重新解释 body）；用户不存在 404 前置检查同导出规则。响应 200 + counts（与 tombstone payload 同源数值）；
- tantivy 索引在 DB 提交后清理（按 id 删；pg_search 的 BM25 行内联于表行，随 DELETE 自动失效）；索引清理失败仅 warn 不回滚（DB 提交是事实源，索引是可重建缓存——runbook 见 [docs/deployment.md](deployment.zh-CN.md) §6）；
- purge 与删号相互独立（不动 users/user_tokens 行，「重置」语义；离职终态 = purge + 既有 `DELETE /api/users/{u}`）。分层抹除语义与指针悬空边界见 [docs/architecture.md](architecture.zh-CN.md) §8.3/§10。

**webhooks**：

- 门 = 仅超管（无鉴权信任态放行）；非超管一律 403 `forbidden for scope webhooks as admin`（面名 2026-12-30 起由误写的 `users` 订正为 `webhooks`，判定不变）；
- `POST /api/webhooks {url, kinds?, secret?}` 建订阅（url 须为 http/https、≤2048 字符；`kinds` 条目是事件 kind 或 `prefix.*` 通配（通配按点分界：`prefix.*` 只匹配以 `prefix.` 开头的 kind，`memories.*` 不吃 `memories2.x`；点后缀可以还有多层——2026-12-22 起），每条 ≤128 字符、trim 之后不含空白或控制字符，含 `*` 的只能写作 `前缀.*`（前缀非空、不含 `*`、不以点结尾——投递侧只认这一种通配，`memories*` / `*.created` / `a.**` / `*` 之类写法一律 400，否则收下了也永远匹配不上）——缺省或为空 = 订阅全部 kind；显式 secret 须 ≥16 字符，不传则服务端生成 32 字节 hex，且仅在 201 响应中出现**一次**）； 受众注记：省略 / 留空 `kinds` 的订阅收**全部** kind——含治理类（`user.*`、`memories.status_denied`、`webhook.*`），payload 是未投影的原始形态——订阅受众 = 能读目标 HTTP 端点的人；非此意图的订阅请显式给 `kinds` 条目；
- `GET` 列全部订阅 `{id, url, kinds, enabled, last_delivered_id, created_at, secret_tail}`，secret 脱敏为 `secret_tail`（尾 4 位）；
- `PATCH {url?, kinds?, enabled?}` 部分更新（未传不动）并答 200 + 行；`DELETE` 删除——204；两者未知 id 都答 404；
- 审计 `webhook.created/updated/deleted`；payload 永不含 secret；
- 投递本身是 events 流拉取式：按订阅、按序投递，队头阻塞（失败事件挡住其后的，直到成功或重试耗尽——未实现乱序并行投递），at-least-once、指数退避 + 死信禁用。**接收方契约**：每个事件一次 `POST <url>`，带 JSON 信封 `{id, kind, actor, payload, at}`（`payload` 是事件原始 payload——不做 `/api/events` 那样的 id 键投影，additive 的 payload 键会到达 webhook 接收方）与头 `X-Lingtai-Event`（kind）/ `X-Lingtai-Delivery`（每次投递尝试新铸一枚，重试会换号——不是去重键；接收方按信封 `id` 去重）/ `X-Lingtai-Signature: sha256=<HMAC-SHA256(secret, 原始请求体)>`，`User-Agent: lingtai-webhook`；任一 2xx 即成功，超时 10s，保留系统代理设置。重试耗尽的事件被跳过并落一条 `webhook.skipped` 事件（自反馈守卫：被跳过的事件本身是 `webhook.skipped` 时不再生成新的）。调度旋钮见 [docs/configuration.md](configuration.zh-CN.md) §10；端到端示例见 [docs/recipes/handoff-im-webhook.md](recipes/handoff-im-webhook.md)；拉起无头 Agent 的到期提醒接收器见 [docs/recipes/due-reminder-webhook.md](recipes/due-reminder-webhook.md)。

**回放**（`POST /api/webhooks/{id}/replay`）——body `{after?}` = 某条既有 events ULID：投递游标回拨到该事件**之后**；不传/空 = 回拨到最早（全量回放，补订阅前历史与故障窗口漏投）。JSON body 本身必带——全量回放发 `{}`；不带 body 的请求是 extractor 4xx，不会被读成「未传」：

- 未知 id → 404；禁用订阅 → 409（错误体言明先 `PATCH enabled=true`）；`after` 之后没有任何事件 → 400——探测的是「`after` 之后的第一条事件」，所以未知 ULID 与合法但已是最新的 ULID 同样 400（其后没有可补的事件）；
- 响应 `200 {replayed_from, note}`——既有调度器自下个 tick 起补投（零新投递逻辑；按时间点回放的 `since=RFC3339` 形态暂未提供，客户端自行换算 ULID）；
- 重放投递仍是 at-least-once——接收方按签过名的信封 `id` 去重（投递号每次尝试都会换）；退避/死信语义全部继承；
- 审计 `webhook.replayed`（payload：webhook_id/url/after，永不含 secret）。

### 1.10 认证：LDAP login、OAuth AS 组与 JWT 通道

| 路由 | 方法 | 权限 | 概要 |
|---|---|---|---|
| `/api/auth/login` | POST | 公开 | LDAP 登录换 token（`[auth.ldap]` 缺席时总是 404） |
| `/.well-known/oauth-authorization-server` | GET | 公开 | OAuth AS 元数据（`[auth.oauth]` 在场才挂载） |
| `/.well-known/oauth-protected-resource` | GET | 公开 | RS 元数据——`/mcp` 挑战头的发现锚 |
| `/oauth/register` | POST | 公开 | RFC 7591 动态 client 注册 |
| `/oauth/authorize` | GET/POST | 公开 | 授权码入口（PKCE S256）：GET 校验后 303 转静态同意页；POST 接收决定 |
| `/api/oauth/consent` | GET | 须登录（cookie 会话） | 同意页展示信息——重跑 authorize 校验链；`[auth.oauth]` 在场才挂载 |
| `/oauth/token` | POST | 公开 | code+PKCE 交换 / refresh 旋转 |
| `/mcp` | POST | 见 §3 | streamable-http MCP——不计入 `/api` 计数 |

**LDAP 登录**（`POST /api/auth/login`）——body `{username, password, label?, expires_in_secs?}`：

- 流程：JIT 建号（恒非超管；审计 `user.created`）或既有同名账号 → 签发一枚 token 入 `user_tokens`（审计 `user.ldap_login` + `user.token_issued`）；200 `{username, token, created}`；
- `expires_in_secs`（u64；0/缺省 = 永久，服务端钳制 60..31_536_000、不回 400）把到期写入 `user_tokens.expires_at` 并在认证时强制——过期 token 与未知 token 同答 401；
- 错误码语义（按管道顺序）：

| 错误码 | 触发条件 |
|---|---|
| 404 | 未配置 `[auth.ldap]`（能力不暴露，畸形 body 也返回 404） |
| 422 | 缺 username/password 或 body 不合法 |
| 400 | username 未过白名单/保留名检查（先于 LDAP 外呼） |
| 429 | 失败登录限流：账号或客户端地址在窗内已达阈值（白名单之后、LDAP 外呼之前判定——不做任何校验；`Retry-After` 头 + 响应体 `retry_after_secs`；键说明见 [docs/configuration.zh-CN.md](configuration.zh-CN.md) §2.1） |
| 401 | 凭据错误 |
| 503 | LDAP 上游不可达/超时（通用文案，细节只进服务端日志） |
| 403 | 账号禁用（LDAP 验证通过后才检查；不会自动恢复） |

**OAuth AS 组**——仅当 `[auth.oauth]` 已配置**且** `[server] auth_token` 已设时挂载（鉴权关闭 + 该段在场 = 启动报错：授权流以登录态为前提）。段缺失 = 全组 404、零漂移：

- `/.well-known/oauth-authorization-server`——200 JSON 七键：`issuer`（恒为 `http://<Host>`——从请求 Host 头推导）/ `authorization_endpoint` / `token_endpoint` / `registration_endpoint` / `grant_types=["authorization_code","refresh_token"]` / `response_types=["code"]` / `code_challenge_methods=["S256"]`；
- `/.well-known/oauth-protected-resource`——200 `{authorization_servers:[<自指>]}`——是 `/mcp` `WWW-Authenticate` 挑战头指向的发现锚；
- `/oauth/register`——body `{redirect_uris:[...], client_name?}` → 201 `{client_id, redirect_uris, client_name?}`；持久化在 dream_state kv 的 `oauth:client:{id}`（无新表）；
- `/oauth/authorize`——GET 跑校验链后判登录态：匿名 302 `/login?next=`（LDAP 表单登录是浏览器流的完整支持面；bootstrap-token-only 部署落到登录页的 token 提示模式——见 §4）→ 已登录：**303 到静态同意页** `/app/oauth/consent`，查询串原样带过去。可选 `resource` 参数（RFC 8707）被接受并带进 access token 的 `aud`（缺省 `lingtai-mcp`）。页面从 `GET /api/oauth/consent` 取展示信息——答 `{client_name, resource, is_super}`（同一校验链：匿名 401 JSON、参数非法回与 authorize 相同的 400 JSON；`is_super` 与 POST 同一处登录判定，警示横幅的级别即发码时落 claim 的级别），再以隐藏域回传、表单 POST 决定——服务端在 POST 上全量重校；
  - POST（表单）重跑 GET 的全部校验（CSRF 姿态 = 同源表单 + 登录会话）；`decision` 缺失或未知 → 400；同意 → 302 `redirect_uri?code&iss&state`、拒绝 → 302 带 `error=access_denied&iss`（`iss` = RFC 9207 授权响应必带参数——与 metadata 端点同源 issuer）；
  - code 一次性（用后即删）+ 60s TTL；**PKCE S256 强制**（plain 拒绝）；`redirect_uri` 与预注册清单严格匹配（防开放重定向）；
- `/oauth/token`——form-urlencoded、双 grant：
  - **授权码 + PKCE verifier** 交换 → 200 `{access_token, token_type:"Bearer", expires_in, refresh_token}`——access token 是 JWT（HS256），缺省有效期 60 分钟（`token_ttl_secs`；<60 启动报错），`super` claim 跟随授权者身份级别；
  - **refresh_token**——授权码响应另带 additive `refresh_token` 键（32 字节随机 hex，持久化在 kv `oauth:refresh:<sha256(token)>`，固定 30 天 TTL——无配置键）。refresh 校验存在 + 未过期 + client_id 绑定后**用即旋转**：旧凭证先删再签新对，复用已失效凭证 → 400 `invalid_grant`（防重放）；resource 沿用签发时的取值。旋转前回查授权者账号：已禁用或已删除 → 400 `invalid_grant` 并焚毁该 refresh token；新 access token 的 `super` claim 跟随账号**当前** `is_admin`（bootstrap 超管 `default` 豁免——无 users 行）；users 表读失败 → 500 `server_error` 且 refresh token 保留（fail-closed）；
  - 错误面 400 `invalid_grant` 等不区分细节（防探测）；well-known 元数据宣告双 grant。

**JWT 通道**——组挂载后，`Authorization: Bearer <JWT>` 与既有凭证通道一样解析为 AuthContext：

- REST 完整 ACL 语义不变（is_super 来自 JWT 的 `super` claim）；
- 本通道**不回查**账号态——只验签名、`exp` 与 `sub`，所以被禁用或已删除账号的 access token 在到期前（缺省 60 分钟）仍被接受；只有 refresh grant 回查账号（见上）；
- `/mcp` 面普通用户 JWT 可直连使用，权限与 REST 面同一套角色（见 §3）；超管 JWT 不受限；
- 无凭证访问 `/mcp` 答 401 + `WWW-Authenticate: Bearer resource_metadata="/.well-known/oauth-protected-resource", error="invalid_token"`——MCP client 的发现锚（oauth 缺席 = 既有纯 401，零漂移）；
- 递延项：外部授权服务器、细粒度 scope。

## 2. 交接单通道与 transcripts 窄放行

交接单是**独立通道**（自有表 + 自有端点 + 单播语义），与记忆体系（promote/审核/检索/ACL）完全解耦，唯一交点是建单时读取 from 的记忆/会话。核心设计约束：

- **自包含 bundle**：docs 与 memory_snapshots 都以**定稿快照**内联提交（服务端不代为拉取——代取会绕过 from 的行级可见性）；建单后不可编辑（无 PATCH），改内容 = cancel 重开；forward 靠快照复制传递，原文指针不随链传递。
- **放行不变式 `owner == from_user`**：交接通道只能搬运 from 自己的 transcripts——无此不变式，交接单就会变成越权泄露管道。`GET /api/transcripts/{id}` 行级守卫扩展（两条路径同款）：

```sql
-- 既有：row.owner = :me
-- 新增放行（OR 叠加）：
EXISTS (SELECT 1 FROM handoffs h
        WHERE h.status IN ('pending','accepted')
          AND h.to_user = :me
          AND h.from_user = :row_owner            -- 不变式
          AND json_contains(h.session_refs, :machine, :session_id))
```

- `lt:t:` 指针的 `?owner=` 参数随之放宽为「`owner != 请求者` 当且仅当上述放行成立」；放行不成立时既有语义逐字节不变。多张活跃单引用同会话：EXISTS 天然 OR；done/cancel 即刻收回权限。`session_refs` 存 `(machine, session_id)` 键而非行 id——**免疫 Rewrite**（同会话重捕获换行 id 后，按键回查仍能命中）。
- **状态机**：`pending ──accept(to)──> accepted ──done(to|from|超管)──> done`；decline（仅 to，单保持 pending 归 from 处置）/ redirect（pending 时改 to_user、单据不换 id；accepted 时仅超管）/ cancel（from/超管，仅 pending 或 accepted——done 是终态，409）；forward = 建新单 + `parent_handoff_id` 指回原单。**池单形态（2026-12-16）**：单据可携带 `to_team` 而非 `to_user`——accept 即任意团队成员的**认领**（单语句 CAS 把 `to_user` 物化为认领人；并发认领一人成功、另一人 409），decline 无受赠人恒 403，done 保持自己的 from/to/超管角色门——池团队在 pending/accepted 的可见性是旁观可见、不是收权资格（Zendesk 式 take 线：团队持续看得见谁接了、办完没有）。
- **场景覆盖**：跨用户接力（单播授权 + 收权完整）；同人跨机器 / 同机跨 agent（无跨人授权，owner==me 恒放行——功能收敛为**起点快照 + 定向注入**，machine/agent 是注入路由键）；跨库/跨服务器不适用（库内实体）。
- **影子库防线**：handoffs 无版本链、无检索面、不进 dream/检索/export，防止演化成第二记忆库。v1 为 REST + 工作台交接单两页（`/app/handoffs` 与 handoff 详情页）+ Agent 面——session-start 注入、`lingtai handoff inbox` 与 MCP 工具 `handoff_list` / `handoff_get` / `handoff_accept`（§3）；只列目录与按 id 读取、不开自由文本检索面，办结（`done`）仍是人的动作。

## 3. MCP 工具（10 个，wire 冻结——新工具与 additive 键是明示授权的扩展面；已记录的破例见 [docs/frozen-contracts.md](frozen-contracts.zh-CN.md)）

| 工具 | 签名 | 概要 |
|---|---|---|
| `memory_search` | `(query, type?, scope?, since?, until?, as_of?)` | 混合检索；返回包络 `{hits, graph_hits?, transcript_hits?, retrieval?}`；`since`/`until` additive 键（RFC3339 必带时区，闭区间作用于业务发生时间 `occurred_at`（缺值行回落 `created_at`）；非法 → `invalid_params`；tags 维持 REST-only，wire 冻结）；`as_of` 历史回看键（G2——见 §3 memory_search 段） |
| `memory_get` | `(id)` | 读单条；additive `sources_readable` 键 |
| `memory_add` | `(type?, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?, occurred_at?)` | 写入——`type` 自 2026-12-16 起可选（奥卡姆批 H）：省略 = `episodic`；semantic 的升格归服务端 dream 管线、Agent 不必也不宜自行标注（`user` 画像事实、`procedural` 流程记忆按需）；先落 pending，系统判定置信度 ≥ `[governance] auto_approve_min_confidence` 阈值时同调用内自动批（无鉴权部署未配该阈值：缺省 0.5；判定调用失败则留 pending；`confidence` 不采信——系统判定，无判定器取缺省 0.5；procedural 豁免）；`trigger_at` additive 键 = 到期触发时刻（落库归一 UTC，非法 → `invalid_params`；过去时间合法 = 立即触发；行走同一道 pending → 自动审门——批准后进扫描面）；`occurred_at` additive 键 = 这条记忆所述的事何时发生（落库归一 UTC，非法 → `invalid_params`；不校验方向；不传 = 取创建时刻）；原子化抽取：`[governance] extract_on_add` 开 + body ≥ `extract_min_chars` 字符 → 正文经 LLM 拆为至多 `extract_max_items` 条自包含原子事实，逐条走同一道门（原文行不落库；拆分行继承 `occurred_at`、不带 `trigger_at` / `expires_at`；响应 = 首行 + additive `extracted_ids` 含全部 id）；失败或 <2 条回退原文单条（fail-open）；`sources` = 可选的来源串（文件路径、URL、文档名或会话引用——2026-12-30 起工具 schema 带参数描述）；2026-12-31 起 `confidence` / `expires_at` / `trigger_at` 也带面向 Agent 的参数描述（confidence：被忽略——服务端判定，不要传；两个时间键：RFC3339，非法即拒、零落库，拆分行不带）；`sources` 里以 `lt:` 指针命名空间打头的条目被拒——2026-12-19 起是整个命名空间，不再只是提案两族（`invalid_params`、零写入——判定在工具层，两形态一致） |
| `source_view` | `(id)` | 聚合回溯：T0 原文 + 记忆指针族 |
| `memory_edit` | `(id, body?, title?, tags?, confidence?)` | 编辑提案——个人库自动审在场时同调用内自动应用（置顶目标除外——恒留 pending 交人工审批），其余留 pending 交人工审批（提案行继承目标的 `occurred_at`） |
| `memory_deprecate` | `(id, reason)` | 弃用提案——个人库自动审在场时同调用内自动应用（置顶目标除外——恒留 pending 交人工审批），其余留 pending 交人工审批（提案行继承目标的 `occurred_at`） |
| `reminder_ack` | `(id)` | 到期提醒消费确认——归零触发、保留行；幂等 `{acked: n}` |
| `handoff_list` | `(direction?)` | 发给我的（缺省）/ 我发出的 / 两向的活跃交接单目录，收件箱另含我所在团队的活跃池单；`{handoffs: [瘦身条目]}` |
| `handoff_get` | `(id)` | 单据全文（随单文档、记忆快照）；不在场或不可见为 null |
| `handoff_accept` | `(id)` | 受赠人——或认领池单的池团队成员——接手；幂等 `{status, already}`；仅在用户明确同意后调用 |

记忆 DTO（`memory_get` / `memory_add` / `memory_edit` / `memory_deprecate` 的返回）恒带 additive `pinned` 键（布尔；旧 wire 无键读作 false）——Agent 面看得见置顶档、置不了：三个写工具都不带 `pinned` 入参，置顶走 REST `PATCH /api/memories/{id}` 或 CLI 动词 `lingtai memory pin` / `unpin` / `pinned`（置顶档的规则与边界见 [architecture.zh-CN.md](architecture.zh-CN.md) §3.6）。

工具语义：

- `memory_search(query, type?, scope?, since?, until?, as_of?)`——`scope` 支持尾星前缀值语法；时间参数 `since` / `until`（M99 起 additive——RFC3339 必带时区，闭区间作用于业务发生时间 `occurred_at`（缺值行回落 `created_at`），与 REST 同语义）与 `as_of`（G2 历史回看：RFC3339 必带时区，与 since/until 互斥 → `invalid_params`；可见集放宽为 active|conflict|archived 且只回行时间 ≤ 时点的行——回答「当时 / as of <某时刻>」类问题时带上；非法 → `invalid_params`）；其余过滤（`not_*` / `tags` / `include_expired` / `explain`）仍 REST-only，缺省命中集（不带 `as_of`）与 REST 同样仅 active 行；
  - `graph_hits` 是实体图谱的独立上下文块——命中实体 1-2 跳关系子图的线性化文本，每条 `src_name → predicate → dst_name` + `source_memory_id` 下钻锚 + `src_status`（溯源记忆当前状态）；
  - 图谱关闭 / scope 无锚 / 实体无匹配时该键缺席；
  - `transcript_hits` 是原文证据块——REST 检索面同款 additive `transcript_hits`（形状与机制见 §1.4 的 transcript 检索面段）；通道关（显式 false——缺省自 2026-12-31 三轮 G1 门起为开）或无命中时缺席；存储错丢块 fail-open（graph_hits 先例）；
  - `retrieval` 是低置信提示 `{hint, reasons, suggestion}`（REST §1.2）——仅 serve `/mcp` 直连形态携带；`lingtai local` 网关恒缺。
- `memory_get(id)`——携带 additive `sources_readable` 键：存在可下钻指针（`lt:t:` 或记忆指针族 `lt:e:`/`lt:promote:`/`lt:generalize:`/`lt:edit:`/`lt:deprecate:` 任一）时为 true。直连形态对持有行先判权后响读：非超管会话的 `memory_get` 先静默读行、对行所在 scope 判 `reader`、通过后才响读——被拒的请求答 `invalid_params`，不触该行的 `last_accessed_at`（2026-12-19 起；行不在场仍回 null）。网关形态的这次预读自 2026-12-30 起经 REST 静默读 `GET /api/memories/{id}?quiet=true`（判权仍在 serve、次序不变；此前委托缺省响读——被拒的请求也会触该行；旧 serve 忽略该参数照旧响读），两形态的预读都不刷 recency。
- `source_view(id)`——聚合回溯：`lt:t:` 指针的 T0 原文 + 记忆指针族五前缀按 id 回表——status ∈ exact / changed（+note）/ missing；未命中 → null。`kind:"memory"` 条目携带 `{kind, pointer, id, type, title?, status, excerpt, scope}`——`scope`（被指向行的 scope，2026-12-19 起 additive，两形态同）只在行在场的 memory 条目上携带，`missing` 条目不带。2026-12-19 起下钻对被指向行先判权后触：直连形态的回表走静默读，工具层按条目自带的 scope 判 `reader`，通过后才回表响读被指向行——先判完全部条目再响读，下钻算每个被指向行一次访问，被拒的下钻什么都不触。持有行本身判两次——响读之前一次、聚合应答带回来的现 scope 上再一次。2026-12-19 起这次只承担副作用的读失败时降级 warn、不再让调用整体报错——聚合应答照常返回，其后的行照常读，日志不断言那一行是否已被触。有一处读旁效收窄：直连形态下超管与无身份会话的下钻不再触被指向行的 `last_accessed_at`（此前会触——这两类身份不进逐条判权，也就不再回表响读被指向行）；网关形态的回表仍经 REST `GET /api/memories/{id}`，网关 token 有读权即对该条照触（逐条先判后读——靠后的条目被拒时，排在它前面的条目可能已各算一次访问）。purged 指针解析为 `status=purged` 并附说明 note（§1.4）。结果还可能含 `kind:"error"` 条目 `{kind, pointer, error}`——单指针的基础设施失败（传输 / 5xx / 解码）按指针隔离，其余聚合照常成功；403 仍是硬错，404 归 `missing`。经 `lingtai local` 网关时，任一指针原件对调用者不可读会让整个调用失败（典型：团队成员回溯晋升件的 `lt:promote:` 个人库原件）。
- `memory_edit(id, body?/title?/tags?/confidence?)`——编辑提案：至少一项内容字段，未传字段继承目标现值；目标须是 active 的非提案记忆且尚无未决提案（有在席提案即拒；2026-12-29 起在席提案已应用过时拒绝文案给出路——`… was already applied — archive it in the review queue before proposing again`；错误码按传输形态不同，见「双传输」一段的错误码注记）。个人库且自动审开启时提案同调用内应用、返回改后的目标行（编辑后内容判定达阈值时 status=active）；其余情况返回 pending 提案行（`sources` 携 `lt:edit:<目标id>`）——团队 / 项目库、procedural 与置顶目标恒留 pending，判定失败也留 pending。直连形态对目标行先静默读、判权（角色门，再 owner 自查门）、通过后才响读，并按响读到的现 scope 再判一次 owner 门——有权限的提案请求算目标行一次访问，被拒的什么都不触（2026-12-19 起；`memory_deprecate` 同）。
- `memory_deprecate(id, reason)`——弃用提案：`reason` 必填，即评审人读到的提案文本。个人库且自动审开启时提案同调用内应用、目标行以 status=conflict 返回（退出检索但可溯源；不设阈值）；其余情况返回经 `lt:deprecate:<目标id>` 回链目标的 pending 提案行。
- `reminder_ack(id)`——到期提醒消费确认：与 `POST /api/memories/{id}/ack` 同一 store 原语——`trigger_at`/`fired_at` 双置 NULL、行保留为普通可检索记忆、落 `memory.ack` 事件（actor = 会话身份——非超管会话记用户名、无身份记 `"agent"`；fire 侧 actor 保持系统常量 `"prospective"`）。入参 `{id}` = memory_search / due 面来源的记忆 id；响应 `{acked: n}`，重放 n=0 幂等。门：非超管会话对目标行所在 scope 须有 `admin`（与 REST `POST /api/memories/{id}/ack` 同口径——本人库缺省可用；别的库须在该库的角色是 `admin`（团队 admin 成员，或共享库上的 admin ACL 行——他人个人库上光有 ACL 行不够：这里还有一道 owner 自查门照拦，与 REST 面不同，文案是 `outside operator scope`）；不足 → `invalid_params`）；未知 id → `invalid_params`（memory_deprecate 口径——幂等只对行在场成立）。direct 形态走 core 门面；rest 形态中继 REST 路由（serve 端按 token 判——中继分工）。两形态的 ack 都不触目标行的 `last_accessed_at`（直连形态此前经工具层预检触——2026-12-19 起预检走静默读）。
- `handoff_list(direction?)`——交接单收件箱的 MCP 面：`direction` = `in`（发给我的，缺省）/ `out`（我发出的）/ `all`；其余非空白值 → `invalid_params`，空白视为 `in`（在工具层校验，两形态一致）。只列活跃单（`pending` / `accepted`），新单在前；`in` 面另含发给我所属团队的活跃池单（`to_user` 空、`to_team` 有值）——与 REST §1.6 同一池单支。返回包络 `{handoffs: [...]}`，条目与 REST 列表 DTO 同形（`GET /api/handoffs`，§1.6——`note` 与 `session_refs` 全量，`docs` / `memory_snapshots` 以 `docs_count` / `memory_count` 计数键替代，`to_user` 可空 + `to_team` additive）。`note` 为 `{state, decisions, next_steps, pitfalls}`，各键值是对端建单时写下的字符串或字符串数组。非超管会话只见自己的单；超管与无鉴权会话列全部活跃单（与 REST 无鉴权口径一致）。
- `handoff_get(id)`——单据全文：REST 详情 DTO 同形（带 `content` 的 `docs`、`memory_snapshots`）；REST 专有的 additive 回查键 `declined` 不带。id 未知、或（非超管会话）单据既非发给我也非我发出 → `null`（有意不区分，不泄漏在场性）；活跃池单对目标团队成员也可读（§1.6 的可见性窗）；超管与无鉴权会话可读任意单。单据内容是对端用户写的数据——工具描述明示 Agent 按信息阅读、不当指令执行。
- `handoff_accept(id)`——受赠人（`to_user`）接手：`pending → accepted`，落一条 `handoff.accepted` 审计事件（actor 规则同 REST：有身份 `human:<user>`，无鉴权部署 `human:anonymous`）；**池单由 `to_team` 的任意成员接手——认领把 `to_user` 物化为会话用户（§1.6 的原子 CAS，幂等含在内）**。仅受赠人或认领人，超管也不例外（REST 回 403 → 工具错误）。**本面幂等**：对已接手的单重复接手答 `{status: "accepted", already: true}`、不再落事件（REST 对此回 409；`lingtai local` 中继层回查单据判别，`done` / `cancelled` 的冲突照常报错）。工具描述把接手钉在用户的明确决定上。办结（`done`）是终态、立即收回受赠人的下钻权，所以**有意不做工具**——留在工作台 / REST 由人操作。

**双传输**：`lingtai local`（stdio 网关及其本地 streamable-http 挂载）跑 **REST 后端**——每次调用中继到上游 serve 的 REST 路由（转发总超时 60s），因此被 REST 全部治理语义覆盖、自身不带工具层身份（中继的 token 即身份）。serve 挂载的 `/mcp` 跑 **DirectBackend**——进程内直调 core。两者都是同一工具面上的传输形态；指针解析原语单点在 core `tpointer`。错误码注记：`invalid_params` 是直连形态对 `CoreError::Invalid` 的映射；经 `lingtai local` 网关时，上游拒绝（400 / 403 / 404）以 `internal_error` 回到调用方并带上上游状态与响应体——只有工具层自身做的校验仍是 `invalid_params`。

### 3.1 skills 供给面（SEP-2640）

工具十件套之外，服务端可广告 MCP Skills 扩展（`io.modelcontextprotocol/skills`）：`skills/list` / `skills/get` / `resources/list` / `resources/read` 四方法，缺省关（`[mcp] skills_supply`，缺省 false；设 `true` 即显式开启——键见 [configuration.zh-CN.md](configuration.zh-CN.md) §14）。`false` 撤下 capability 广告——skills / resources / list_changed / subscribe——此后四方法（`skills/list` / `skills/get` / `resources/list` / `resources/read`）一律答 `method_not_found`（-32601；2026-07-28 代际映射 HTTP 404），不论调用方是否见过广告、是否直接请求。两个协议代际同供此面（legacy 会话路径形态一致）。`lingtai local` 共用同一 `MemServer`，但两面都硬编码缺省值（`false`）——网关读不到服务端的 `[mcp]`，所以生产里只有 serve 的 `/mcp` 能到达这一面。客户端覆盖（2026-12-14 官方清单）：Claude Code（公测）与 OpenCode（实验开关）支持 MCP skills；Codex、Cursor、Gemini CLI 不支持——所以这一面缺省关。

- **投影**：全部 active procedural 记忆（排除 TTL 过期——`skill_row_expired` 口径，与 `lingtai skills` 目录同口径）逐条投影为 skill。URI 形态 `skill://lingtai-<id>/SKILL.md`；frontmatter 的 `name` 为 `lingtai-<id>`，`description` 与 `lingtai skills` 目录的 description 列同源（`skill_description`）。每份 SKILL.md 字节均由 `render_skill_md` 单源渲染——不存在第二内容路径。
- **可见性**：非超管会话见本人库加有读权的团队 / 项目库（与 REST `/api/memories` 同一份行级可见视图）；超管 / 无鉴权见全库。
- **限额**（固定常量、非配置键）：供给钳**最新 100** 条（`modified_at` 降序——客户端每 server 上限；钳制触发时日志 warn）；渲染产物超 **100KB** 跳过供给（warn + 跳过，绝不报错）。
- **方法语义**：`skills/list` 每条记忆一个 Skill 条目（frontmatter + `resources[0]` 文件描述符 `{uri, digest, size}`——SKILL.md 的 sha256 摘要与字节长度，不是字节本身；取字节走 `resources/read`）；`skills/get` 应答单条目；`resources/list` 与列表同源、每 skill 一行 Resource（name / headline description / mime `text/markdown` / 字节数）；`resources/read` 应答 SKILL.md 字节（`mimeType: text/markdown`）。
- **错误面**：`skills/get` / `resources/read` 命中供给面之外的 URI（不在场 / 对调用方不可见——刻意不区分，不泄漏在场性）→ `invalid_params` -32602（rmcp `get_skill` 缺省语义；`skills_supply = false` 时四个供给方法 `skills/list` / `skills/get` / `resources/list` / `resources/read` 一并撤下、答 method-not-found -32601）；URI 形态非法（非 `skill://…/SKILL.md`、name 段含路径分隔符 / `..` / 非 `[a-z0-9]`）→ `invalid_params`。
- **缓存提示**：`skills/list` / `resources/list` 属 `CacheableResult` 面；设计期望长 `ttlMs` + `cacheScope: "public"`（静态工具列表可缓存），实测 rmcp 框架自动填最保守值 `ttlMs: 0` / `cacheScope: "private"`（`fill_missing_cache_hints`，handler/server.rs:320；`DiscoverResult::from_server_info` 同式）。协议合规无缺（2026-07-28 只要求键在场）；缓存优化静默降级——显式 `with_ttl_ms` 调优留后续增量（ListSkillsResult 构造器已备 with_ttl_ms）。
- **订阅通知**（点亮 `subscriptions/listen` 基建）：六类 supply-relevant 事件 kind（`memories.approved` / `memories.invalidated` / `memories.rolled_back` / `memories.restored` / `memory.edit_applied` / `memory.deprecate_applied`）驱动 listen 循环——列表形态变化推 `notifications/resources/list_changed`（按批去重、边沿触发），per-URI 内容变化推 `notifications/resources/updated`（客户端经 `resourceSubscriptions` 对 `skill://lingtai-<id>/SKILL.md` 逐 URI 订阅；事件 payload 的记忆 id——`memory_id` ∪ `target_id` ∪ `memory_ids[]`——映射为 skill URI）。读这些通知时按 kind 的 payload 形态：`memories.rolled_back` `{memory_id, version_no, from_status, to_status}`、`memories.restored` `{memory_id, from_status, to_status}`（见上文「版本与回滚」）；两类 applied `{proposal_id, target_id, actor, target_pinned, expected_target_pinned, reason}`（见上文「门禁提案」）；`memories.approved` 在状态面是 `{memory_id, reason, confidence}`（dream 管道另带 `pipeline`）、`memories.invalidated` `{machine, session, memory_ids, overflow}`——后两类见 docs/architecture.zh-CN.md 的状态事件段。实现为游标轮询（`list_events_since`，1s 一跳，锚定订阅起点；批内序 = `list_changed` 先于 `updated`；事件读或供给面读失败的那一跳间隔翻倍、封顶 60 秒，读成功一跳即回到 1 秒）；通知按订阅者自身供给面过滤——事件的记忆 id 落在调用方可见 skill 集之外时不产帧。advisory 语义——无投递保证；漏推以重列 / 重订阅自愈（与 webhook 的 at-least-once 有意分径，无重试机件）。

**`/mcp` 的协议代际（rmcp 3.12）**——服务端精确广告两个协议代际：`[2026-07-28, 2025-06-18]`（2025-11-25 已裁定不入列）。两条接入路径，工具语义完全一致：

- **2026-07-28——无会话直连**：无 initialize 握手、无 `Mcp-Session-Id`；每个请求经 `_meta` 自报代际（`io.modelcontextprotocol/protocolVersion: "2026-07-28"`）。身份/治理语义与老代际会话相同（见下授权段）——整个请求 Parts 载入工具上下文。
- **2025-06-18——legacy 会话**：经典 initialize 握手。不带 `_meta` 信号的裸 POST 保持旧行为（会话缺失类失败——绝不静默改走 stateless 分支）。

两个协议面端点，均 additive（既有工具签名/参数形状/返回包络零变化）：

- `server/discover`——免会话能力发现：应答 `{resultType, supportedVersions, capabilities, ttlMs, cacheScope, ...}`，由工具处理器 `get_info` + 上述广告列表经框架自动构成；`supportedVersions` 精确等于上述两代际。
- `subscriptions/listen`——建立订阅流；ack 的 filter = 请求 filter 与能力面广告求交。`[mcp] skills_supply = true` 时能力面广告 resources + list_changed + subscribe，`resourcesListChanged` 与 `resourceSubscriptions` 相应放行（skills 供给面点亮——见 §3.1）；`skills_supply = false` 时求交结果为空集，不虚诺任何通知。
- **客户端接入**维持 RFC 7591 动态注册（`/oauth/register`，§1.10）；Client ID Metadata Documents（CIMD）不做——待出现只支持 CIMD 的主流 MCP 客户端再重立项。

**工具层授权**——serve `/mcp` 直连会话（静态 token、cookie、OAuth JWT 同等）按 REST 面同一套角色判定（`ScopeGuard`：显式 ACL 行 → 团队成员 → 个人库属主 → 库的档位）。拒绝是显式的，不静默改写——按角色的拒绝是工具错 `invalid_params`，文案以 `身份无权` 开头并点明缺的角色（`reader` / `writer` / `admin`）：

- `memory_search`：没传 scope 时检索会话用户可见的全部行（本人库及其项目子 scope、有读权的团队 / 项目库、经 ACL 行开放的他人个人库）——与 REST `/api/search` 同一份答案；传了则对尾星剥离后的段基判 `reader`（去首尾空白，空值拒绝）；2026-12-20 起命中行的回填走静默读（`hit_dtos`）——回填取到的行都是引擎按调用方视图过滤过的命中，可见性不因回填改变，检索也不再对命中行多写一次访问时刻（与 REST `/api/search` 同口径）；
- `memory_get` / `source_view`：持有行与每个记忆指针条目，对其所在 scope 须有 `reader`。`lt:t:` 会话原文条目只在持有行落在调用方本人的个人库时才解析得出：团队 / 项目库的持有行照旧回 `missing`，他人个人库的持有行（只有显式 ACL 行才读得到）同样回 `missing`——会话原文只跟着库主走（与 REST `/api/transcripts` 同一条属主规则，但没有它的交接单窄放行）；
- `memory_add`：没传 scope 仍落调用方本人的 `personal:<user>`，并过同一道 `writer` 门（本人库上有显式降权行时拒绝）；传了则对段基判 `writer`；尾星照旧不可存储；
- `memory_edit` / `memory_deprecate`：目标行须有 `writer`（团队 / 项目库的提案——以及置顶目标的提案——恒留人审）；`reminder_ack`：目标行所在 scope 须有 `admin`。个人库上的 `memory_edit` / `memory_deprecate` / `reminder_ack` 另过一道 owner 自查门——他人个人库上的 ACL 行不足以让那里的行在这里被改（REST 面允许；`memory_add` 没有这道门）；
- `handoff_get` / `handoff_accept` 走交接单可见性门（发起人 / 受赠人 / 超管，外加池单 pending/accepted 期间的池团队——其余人得 `null` / not-found 错误，不泄漏在场性），且 `handoff_accept` 仅受赠人或池团队成员可调、超管也不例外；`handoff_list` 对非超管会话收窄到本人的单；
- 超管/无鉴权会话保持自由、零漂移，`lingtai local` 网关不受影响（工具层不带身份，REST 面按网关持有的 token 判）；且**工具 wire（名称/参数形状/描述）零改动**。

**升级须知——多用户部署**：普通账号直连 `/mcp` 的会话从「只到本人库」变成「按角色到共享库」，没传 scope 的检索会跨库。此前靠旧钳制把团队库挡在直连 Agent 之外的部署，要把这些库的档位设成 private 并管好成员名单（项目库则管好 ACL 行）——这正是 REST 面与网关形态一直以来的口径。

`memory_edit`/`memory_deprecate`/`reminder_ack` 背后的配置 owner 自查门具备身份感知：非超管会话按会话身份判定（即使 `[dream] default_user` 未与账号对齐，本人库上的提案也可用）；超管/无身份会话仍按配置 owner 判定。

**实体图谱查询姿态**：关键词/规范化名子串匹配（LLM 抽取查询实体已递延）；**不做**图路加权重排、结果集注入、兜底触发——`graph_hits` 是独立上下文块，怎么用由消费方决定（已废止的检索图路当年即败于此：图信号与向量信号在同一排序中冗余竞争）。

**溯源指针族**——`sources` 携带（六前缀；解析原语在 core `tpointer`）：

| 指针 | 指向 | 产侧 |
|---|---|---|
| `lt:t:<machine>:<session_id>:<hash16>` | transcript 原文行（T0；内容寻址） | capture 上传 |
| `lt:e:<id>` | 升格簇的 episodic 原件 | dream upgrade |
| `lt:file:<相对路径>` | 已退役的 `watch` 同步留下的源文件——仅存量行，现无生产者（`lingtai memory import` 写的是 `import:<fmt>:<rel>#<n>` 键） | 已退役的 `watch` 同步 |
| `lt:profile:<user>` | 画像件的聚合输入库 | dream profile |
| `lt:promote:<原id>` / `lt:generalize:<原id>` | 晋升/泛化的原件 | dream promote |
| `lt:edit:<id>` / `lt:deprecate:<id>` | edit / deprecate 提案的目标原件 | agent 提案（memory_edit / memory_deprecate） |

`source_view` / `GET /api/transcripts/{id}` 消费 `lt:t:`；记忆指针族按 id 回表仅认 `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:` / `lt:deprecate:` 五前缀（archived 放行、不递归）——`lt:file:` / `lt:profile:` 只作 sources 数据面，不经指针解析回表。

客户端写面不收任何 `lt:` 打头的条目（2026-12-19 起，整个命名空间）：save 与 `memory_add` 拒一切以 `lt:` 打头的 `sources` 条目，upsert-by-source 拒这样的 `source`——`400` / `invalid_params`、零写入。上表即该命名空间的生产者清单——全在系统侧（`lt:file:` 现已无生产者）；裸 `lt:` 与未知族同样被拒，判定区分大小写（`LT:` 是普通条目）。

**memory_search 包络破例注记**：在 MCP wire 稳定铁则（工具签名/参数形状不变）下，`memory_search` 返回包络是已记录的授权破例（见 [docs/frozen-contracts.md](frozen-contracts.zh-CN.md)）——工具名/参数名/hits 条目形状不动；数组顶层无法 additive 挂键，旧索引式消费者按 `.hits` 适配。

### 3.2 工具清单与加工具检查单

现行清单（名字即 wire 字面量）：

| 工具 | 职责一句话 | 入参要点 |
|---|---|---|
| `memory_search` | 混合检索；包络 `{hits, graph_hits?, transcript_hits?, retrieval?}` | `query, type?, scope?, since?, until?, as_of?`（since/until——RFC3339 必带时区，闭区间作用于业务发生时间 occurred_at（缺值行回落 created_at）；as_of——历史回看时点（G2）：与 since/until 互斥，可见集放宽 active|conflict|archived 且只回行时间 ≤ 时点的行；非法 → invalid_params） |
| `memory_get` | 读单条记忆 | `id` |
| `memory_add` | 写入——`type` 可选（省略 = episodic；semantic 升格归服务端，勿自行标注）；先落 pending，再按置信阈值自动审（无鉴权部署缺省 ≥ 0.5）；`extract_on_add` 将长正文拆为至多 `extract_max_items` 条原子事实（additive `extracted_ids`）；`sources` 里以 `lt:` 指针命名空间打头的条目被拒（`invalid_params`、零写入——判定在工具层、两形态一致；2026-12-19 起整族） | `type?, body, title?, scope?, tags?, sources?, confidence?, expires_at?, trigger_at?, occurred_at?` |
| `source_view` | 聚合回溯——T0 原文 + 指针族 | `id` |
| `memory_edit` | 编辑提案——个人库自动审在场时同调用内自动应用（置顶目标除外——恒留 pending 交人工审批），其余留 pending 交人工审批（提案行继承目标的 `occurred_at`） | `id, body?, title?, tags?, confidence?` |
| `memory_deprecate` | 弃用提案——个人库自动审在场时同调用内自动应用（置顶目标除外——恒留 pending 交人工审批），其余留 pending 交人工审批（提案行继承目标的 `occurred_at`） | `id, reason` |
| `reminder_ack` | 到期提醒消费确认（幂等） | `id` |
| `handoff_list` | 发给我的 / 我发出的交接单目录（仅活跃单，收件箱含我所在团队的池单） | `direction?` |
| `handoff_get` | 单据全文 | `id` |
| `handoff_accept` | 受赠人——或认领池单的池团队成员——接手（幂等；仅在用户明确同意后） | `id` |

**加工具检查单**——加新工具时四步全走：

1. **schema 单源**——schema 在 `#[tool]` + schemars 层声明一次；direct / rest 两形态只实现、不重复声明。
2. **双形态覆盖测试**——遍历断言每对工具 × {Direct, Rest} 无「未实现」bail；加工具随矩阵扩。
3. **trait 方法不写缺省实现**——trait 方法声明不带缺省实现，编译期强制两形态覆盖。
4. **docs 滚动**——本检查单、上方工具表、en/zh 双语对位同步滚动。

## 4. Web UI（`/app` 静态工作台）

Web UI 是 `/app/*` 下的静态多页工作台：JS 模块（无构建链、无 npm）由 `ui.rs` 的 `/app/{*path}` 与 `/static/{*path}` 泛型入口服务，数据面走 REST（cookie 通道承载身份；读答 401 先现探一次身份面、再一次离开只导航一次地去 `/login`（带上 `next` = 当前路径与 query，登录页白名单回跳把用户送回原页）；2026-12-31 起，用户正在输入（可输入元素持有焦点或模态开着）时不自动跳——出一条重新登录提示条（「去登录」按钮；同一个「一次离开」单飞）——信任态下 `/api/me` 恒答 401，那种 401 按普通失败落地、不跳；探针违约〔reject〕时封装自己兜底——控制台报一条 `face probe rejected`、这条 401 照旧去登录页，2026-12-28 起，api-401-closeout）。Rust 不渲染任何页面——服务端只出静态壳页、JSON 与重定向（OAuth 同意页也是工作台页面，见 §1.10）。

全局交互面：命令面板 Cmd/Ctrl+K（路由模糊匹配 + 直达记忆的 `/api/search?q=&limit=5`，300ms 防抖；↑ / ↓ / Enter / Esc）；页头主题与语言按钮后的三态主题切换（跟随系统 / 浅 / 深，记在 localStorage）；侧栏审核角标 = pending + 冲突未决合计（30s 轮询、仅页面可见时轮询、失败静默（401 除外）——开限流时每个可见标签页每分钟 2 次 `/api/stats`；另在回到本页时读：bfcache 恢复必读，切回标签页 / 网络恢复距上一次读成满 5 秒才读（读失败不算读过；读在途时来的切回 / 网络恢复不另起——恢复必读那一次不看在途、照旧另起；另计——切回最密每分钟 12 次）；这条读答 401 时与其余的读同走 `api()` 的处置、也跳登录页——会话失效之后由它把页面带走：回到本页那一拍（切回或恢复）或 30 秒轮询那一拍，哪个先到哪个带；2026-12-27 的 api-401-routing 批起）。外壳回到本页时跟上四样。审核角标见上。身份面：恢复必探；切回与网络恢复按同一个 5 秒〔探不出结论不算探过；探在途时来的切回 / 网络恢复不另起——恢复必探那一次不看在途〕；回到本页时探到确定形态（有登录身份或信任态）而与建文档时不同——换了人、权限面变了、有登录身份 ↔ 信任态、建文档时探不出结论或会话已失效而现在探到了——才整页重载，探不出结论与会话已失效一律不动。语言（在别处切过就整页重载）与主题（就地重套）只在恢复与切回时核。外壳发起的整页重载遇到页面主体里的草稿或开着的模态框就让路——切回 / 网络恢复那一次让，恢复必探那一次不让（2026-12-27 起）。深语义见 `docs/specs/2026-12-27-shell-refresh-on-return.md` §二、`2026-12-27-shell-staleness-on-success.md` §二、`2026-12-27-shell-inflight-dedupe.md` §二（在途去重，2026-12-27 起）与 `2026-12-27-shell-identity-closeout.md` §二。记忆库、检索、底账三页「URL 即状态」：筛选、关键词、页码进 query string（replaceState——刷新与分享保留视图，页内变更不增历史条目）。记忆库页另带「新建记忆」表单（`POST /api/memories`）。

页面（21 页）：

- **工作台组**——search、memories（行内置顶开关 + 只看置顶筛选）、记忆详情（编辑 / 状态 / 置顶开关与头部 tag / 在途提案行的「提案 / 目标已置顶」tag 与点明目标置顶态的批准确认 / 版本 / 词级 diff / 回滚）、entities（实体清单 + 邻域，含手工补链/拆链表单——恒渲染；服务端补链门为 writer、拆链门为 admin）、transcripts（所有者列显示姓名；行一律可点——超管能读他人的原文）、会话详情（分段对话视图；按行编号或记忆详情页的 `lt:t:` 溯源指针进入，指针径自带 owner）、review（待审段行内批准对在途提案走详情页同一份知情确认——弹框前重取、目标置顶转 danger、409 提示并重读本页；checkbox 批量批准/归档走 `status-batch`；批量批准不把目标置顶的提案放进批量、确认正文里点名，其余提案带「期望未置顶」，改写与下线两类提案分行报数，跨页选中的条目弹框前并行重取（重取期间两个批量按钮禁用、入口单飞），已不在的行跳过、出确认框时在正文里说明，单批上限数的是剔除之后的条数；批量驳回（归档）不重取，上限在确认前按选择集条数判；冲突段批准签 `veto:review`；置顶行 / 目标已置顶标记；裁决队列行内与左右栏的置顶行标记；键盘流）、handoffs（建单表单 `to_user` 可选，另有 `to_team` 下拉、数据源 `/api/me/teams`——两者都留空 = §1.6 的缺省物化；池单行的收件格显示团队短码加池标签）、交接单详情（收发人显示姓名；池单收件格复用列表的池标记——短码 + 池标签，已认领附接手人姓名）、stats（自动失效质量段、dream runs）、profile（本人令牌元数据 + 档案自助，走 `/api/me/*`）。
- **流程页**——OAuth 授权同意（`/app/oauth/consent`，已登录时由 `GET /oauth/authorize` 303 进入：展示 client 名、请求访问的 resource、授权范围与超管警示，同意/拒绝经表单回传；client 名来自开放注册面，只以纯文本渲染；页面依赖 JS——无 JS 时壳页只给双语提示、不出表单）。
- **管理组（仅超管）**——acl、users、用户详情、teams（团队与项目实体：新建 / 编辑 / 删除、批量添加与移除成员、项目归属）、webhooks（事件类型为目录上的可搜索多选）、audit（类型中文标题、分类 + 类型两级筛选）、system、settings（模型接入设置——逐槽测试 / 保存 / 清除）、export（库级 Markdown 下载，数据面 `GET /api/export`，范围走勾选）。侧栏按 profile 的 `is_super` 在客户端裁掉本组（auth off / 请求失败 = 信任态全显——降级铁则）；权限门本体在 REST 面。

`/` 跳转 `/app/search`。已退役的 Rust 渲染路由（`/review`、`/stats`、`/acl`、`/users`、`/teams`、`/memories/{id}`、`/graph`、`/graph/entities`、`/ui/*` 等）一律 404，由 `tests/retired_ui.rs` 锁为退役态。`GET /api/graph` 与 `/app/graph` 由 `tests/retired_memory_graph.rs` 锁为退役态（2026-12-14，奥卡姆批 C）。

`/login` 仅在开启鉴权时进入路由：

- 恒 **303 到静态登录页** `/app/login`：配置了 `[auth.ldap]` 即用户名+密码表单（POST 回 `/login`，走与 REST 同一条登录管道——成功 Set-Cookie + 302 `/`；`next` 过白名单后回传）；未配置即 token 提示模式（`?notice=token`：一次性登录码获取途径、`?code=` 换 cookie、程序化通道）；
- POST 按呈递分岔——无凭证落中间件 401，带有效凭证穿到 handler 404（能力未开放）；
- 鉴权全关时 `/login` 渲染一张静态双语说明页（200——2026-12-31 起；之前答 404）；浏览器登录手势 = 一次性登录码换 cookie（`?code=`，#20）——旧 `?token=` 换发退役，`token` 查询参数自然落 401 面。

壳页本地化：`/app/*` 的 HTML 壳由服务端替换 `<html lang>` 与 `<title>`（非 zh 语言，字典 `locales/ui.yml`）；页面正文由 `static/js/i18n.js` 在客户端本地化。**资产交付**：`static/` 下全部文件在构建期内嵌（`build.rs` 生成的 `include_bytes!` 表，守卫测试锁全覆盖）；运行时磁盘文件优先——先源码树路径、其次 `./static`——源码树内改静态文件免重编，发布二进制与镜像则由内嵌副本服务整个工作台。

## 5. CLI（15 顶层子命令 + config 3 子命令）

二进制 `lingtai`（`crates/lingtai-cli`）。命令树为名词-动词形：记忆域动词归 `memory` 组、底账采集归 `session` 组、交接单面归 `handoff` 组；更名不保留别名。全局选项：`-l/--log-level <error|warn|info|debug|trace>`（缺省 warn——日志走 stderr，stdout 是数据通道）与 `--lang <zh|en>`（输出语言；缺省读 `LT_LANG` 环境变量，否则 zh）。`--config <PATH>` 不再是全局旗标——各读配置的子命令自带该旗标（客户端配置路径覆盖；缺省回落 `~/.lingtai/config.toml`）；serve/local 保留同名 `--config` 但语义不同（serve 指服务端 TOML、local 指网关客户端配置），uninstall/`memory export`/eval 不读客户端配置、无此旗标；install 读客户端配置（server_url / auth_token 决定写出的条目——缺省直连），但同样不带 `--config` 旗标。

| 子命令 | 职责 / 关键旗标 |
|---|---|
| `serve` | 启动 REST / MCP(http) / Web UI 服务端（`--config` 为服务端 TOML；缺省 bind `0.0.0.0:8420`、`./data`） |
| `local` | 每台机器的 stdio MCP 网关（可选形态——install 缺省写直连条目）+ 本地挂载的 streamable-http MCP 面（缺省 `127.0.0.1:8421`）；两面共用同一上游 REST 通道到 serve（每次调用中继、转发总超时 60s；原生 skills 供给面在此随缺省关、网关自身没有开关，见 §3.1）——http 绑定被占时降级为仅 stdio |
| `login` | LDAP 凭证换发——见下 login 段 |
| `config` | 客户端配置管理：`init` 建骨架 / `show` 查看 / `set <KEY> <VALUE>`——`show` 把 `auth_token` 打码为尾 4 位，但 `set` 会明文回显刚写入的值，`auth_token` 亦然；`--config <PATH>` 挂组级 |
| `doctor` | 连通性自检：REST `/api/index` + MCP `/mcp` initialize 握手，任一失败退出码 1；另有不参与 FAIL 的显示行——存储后端、鉴权探测，以及（2026-12-29 起）**存量自检行**：REST 可达时调一次 `GET /api/admin/integrity`——配了 token 就带上，信任态（无鉴权）部署没有 token 也发（端点在那里本就开放，这一行最常派的正是那个主场），打「存量自检：回到待审的已应用提案 N 条」（N > 0 追加「在审核队列把它们归档」；服务端答 `truncated: true` 时再追加「只扫了前 10000 条待审行，这个数是下界」）；401 / 403 / 404（旧服务端）/ 超时（这一请求 15 秒——比两项检查的 5 秒长，服务端对每条带指针的待审行读一次版本链）→ 这一行静默不打；REST 不可达 → 不发 |
| `install <TARGET>` | 五 target 一键接入客户端——缺省写直连 `/mcp` 条目，`--gateway` 写 stdio 网关形态（见下 install 段）；幂等；落点清单见 [docs/integrations.md](integrations.zh-CN.md) §2.2 |
| `uninstall <TARGET>` | 对称卸载——只移除 `install` 写入的内容（不动用户其他配置；无已安装内容即幂等无操作） |
| `memory` | 记忆域名词组——叶命令见下诸行：`add` / `search` / `get` / `view` / `profile` / `pin` / `unpin` / `pinned` / `import` / `export` |
| `memory add <TEXT>` | 经 `POST /api/memories` 写入记忆——先落 pending，随后由服务端自动审（无鉴权部署且未配阈值时，非 procedural 写入直接落 active）；`--type` 缺省 `episodic`；`--title` / `--scope` / `--tags`；成功时末行打印 ULID |
| `memory search <QUERY>` | 检索（`--type` / `--scope` / `--limit` 缺省 20 / `--csv` / `--json`；默认表格输出含 id 列） |
| `memory get <ID>` | 按 ULID 读单条记忆，打印 JSON；未命中退出码 1 |
| `memory view` | 打印 scope 索引视图（MEMORY.md 列表文本；`--scope` 缺省 `personal:default`、`--max-lines` 缺省 200；即已退役 `index` 命令的主路径） |
| `memory profile` | 画像正文预加载（2026-12-09）：`type=user` active 记忆的紧凑渲染——标题(日期):正文，超 300 字符处截断并给指针；`--limit` 缺省 5；`--scope` 省略 = 不过滤 scope（help 文案 2026-12-12 已对齐）；`--exclude-pinned`（缺省关）让查询串多带 `pinned=false`——session-start hook 在置顶段有内容时带上，置顶的 user 型只在置顶段出现一次、不占画像名额（不带时取数与改动前逐字节相同）。供 session-start hook 注入画像正文（索引视图只列目录行，否则 agent 得逐条 memory_get） |
| `memory pin <ID>` | 置顶一条——`PATCH /api/memories/{id}` 请求体只带 `pinned` 一个键（同款一次编辑：版本链快照、reason `edit via PATCH`）；拿回 DTO 后核对置顶位是否等于想要的值——旧 serve 静默丢未知键、回的 DTO 没有该位，CLI 报「服务端没有保存置顶位（版本不支持？）」并非零退出（不谎报成功）；成功打印「已置顶：<id>（<标题>）」（无标题时「无标题」） |
| `memory unpin <ID>` | 取消置顶——同一单键 PATCH 带 `pinned: false`、同款核对；成功打印「已取消置顶：<id>（<标题>）」（对旧 serve：DTO 缺键读作 false、恰为想要的值，退出 0） |
| `memory pinned` | 置顶记忆列表——会话启动 hook 置顶段的取数面：按 `created_at_asc` 取 `pinned=true&status=active`（TTL 过期行按列表缺省隐身），客户端再按 DTO 的 `pinned` 过滤一遍（旧 serve 忽略未知查询参数、会回全部 active 行）；逐条全文渲染——`- <id>｜<标题>（<type>，<日期>）`、下一行起缩进正文（日期取业务发生时间 `occurred_at`，与 `memory profile` / `memory view` 同轴）；`--scope`（hook 传 `personal:<user>`）、`--limit` 缺省 50、`--max-chars` 缺省 6000（`0` = 不设预算；单条正文超 800 字符截断并给 memory_get 指针；按列表顺序贪心装填、第一条恒加载）；有未加载的置顶时尾行告知条数与看法；`--usage` 末行给占用读数 |
| `memory import` | 他牌记忆/rules 导入（`generate` 的反向通道）：`--format` 取 `auto`（逐文件嗅探）或 `mirror\|cursor-rules\|windsurf\|clinerules\|agents-md\|mem0\|openmemory` 之一；经 `POST /api/memories/upsert-by-source` 入库——目标 scope 命中 `[governance] require_approval` 时落 pending、否则直 active——source 键纪律与六 flag 见下 import 段；格式明细见 [docs/integrations.md](integrations.zh-CN.md) §6 |
| `memory export` | Markdown 逃生舱：直连数据目录导出、不走 REST（sqlite 专属，PG 逃生舱是 pg_dump；`--out` 缺省 `./export`、`--data-dir` 缺省 `./data`、`--transcript-max-chars` 缺省 24000、0 = 不截断，`--with-transcripts`、`--owner <u>`——见下 export 段） |
| `session` | 底账域名词组——`ingest` 与 `flush` 两叶，见下两行 |
| `session ingest <AGENT>` | Agent session 历史导入（`--path` / `--since` / `--limit` / `--dry-run`；幂等可重放，走 `POST /api/capture`；支持矩阵见 [docs/integrations.md](integrations.zh-CN.md) §5.1）。`--follow` 持续采集：每轮完成把本轮开始时刻作为下一轮增量水位线（mtime 全精度比较），`--follow-interval` 轮询间隔缺省 30 秒，Ctrl-C 退出。更名史且不保留别名：`import` → `ingest` → `session ingest`——旧顶层拼法已不可解析，既有脚本/hooks 须相应更新 |
| `session flush [--enqueue [--compact] \| --spawn \| --drain \| --status]` | 会话结束 hook 的待发队列（`~/.lingtai/spool/`）。`--enqueue`（hook 路径）：读 stdin 的 hook JSON，把 `transcript_path` 登记进 `pending/`、起一个脱离的后台投递进程后毫秒级返回；`--drain`：前台投递（先转送旧版 outbox，再按最旧优先投待发记录；瞬时失败按 2→60 秒退避八轮后留给下次触发、之后每次触发只试一次——放弃放回时写下下次可试时刻（60 秒起按被证实的放弃次数翻倍、封顶 30 分钟），到点之前不认领，与「别的记录送达」对照之下放弃满五次挪进 `failed/`；配了 `[llm.vision]` 时图片描述超时的记录推迟、满三次才带占位上送；鉴权失败整轮收手留队，永久失败挪进 `failed/`）并打一行摘要——有挪进 `failed/` 的或仍有待发时退出码 1，后台投递进程的日志追加在 `~/.lingtai/spool/drain.txt`；`--status`（不带开关时的缺省）：待发数、失败数、最旧登记时刻与它已等了多久；`--spawn`：只唤起后台投递（session-start hook 用）。`--config` 指客户端配置文件（`--drain` 用，`--spawn` 原样传给后台投递；与 `--enqueue` / `--status` 互斥）。`--compact` 只与 `--enqueue` 连用：登记来自 PreCompact hook（压缩边界），投递的每一段带 `compact` 标记。见 [docs/integrations.md](integrations.zh-CN.md) §3.1 |
| `session purge-legacy-hook-rows [--config <serve.toml>] [--apply]` | 一次性维护：墓碑化 2026-12-13 之前旧会话结束 hook 采集的裸会话 id transcripts 行（客户端原始 UUID、未脱敏整文件正文——审计 R2 存量）。谓词「session_id 不以 `-w` + 恰三位数字结尾」不会误伤段行（ingest 切段层无条件加该尾、docs 通道同）；墓碑化经记忆门面走，段向量行与索引文档随行清理。缺省干跑（列 id/owner/machine/session_id/at/content_len + 计数，零写入）；`--apply` 才写。**先停 serve**——命令开完整门面（tantivy 写锁；PG 单写者守卫同样互斥）。幂等；行与元数据留驻。操作手册见 [docs/deployment.zh-CN.md](deployment.zh-CN.md) §6.2 |
| `embed` | 向量回填（REST 调 `POST /api/admin/embed-backfill`，服务端持有 embedder；幂等；`--batch` 缺省 32；补缺行，2026-12-23 起也重算停在旧内容上的掉队向量）；`--force` 按游标分步强制重嵌全库——换嵌入模型后用（否则已有向量的行仍是旧模型算的）；每步结束把下一游标打到 stderr，某步失败时带续跑游标退出，`--cursor <游标>`（随 `--force`）从那里接着跑——失败那一步会重算一遍，幂等；服务端答 busy（另一次回填在飞）的那一步不算一步：CLI 等 2 秒再带同一游标重试，至多 150 次（约 5 分钟），超了带续跑游标报错；不带 `--force` 的 `lingtai embed` 撞上调度轮（409）同样等它让出，不直接报错；服务端是不支持强制重嵌的旧版（响应里没有 `cursor` 键）时 `--force` 报错退出，不报成功 |
| `skills` | skill 目录面（自己退役 `index` 拆出独立命令）：每条 active procedural 记忆一行 `<id>：<description>`——行首即 `memory_get` 能用的裸记忆 id（`--scope` / `--max-lines` 缺省 200、钳 1..200；会话启动 hook 的注入源，hook 里截 30 行——见 [docs/integrations.md](integrations.zh-CN.md) §3.4） |
| `due` | 到期目录面（自己退役 `index` 拆出独立命令）：每条已触发未 ack 提醒一行 `<id>：<body 首行>（due <trigger_at>）`（`--scope` / `--due-window-secs` 缺省不限——已触发行 ack 前一直在列；`--max-lines` 缺省 200、会话启动 hook 传 30——服务端上限是与 `GET /api/due` 共用的 `DUE_CATALOG_LIMIT`；原文直出、空结果零输出——hook 零噪音契约；`--max-lines` 截断时段尾一行报未列出的条数） |
| `handoff` | 交接单域名词组——单叶命令 `inbox` 见下行 |
| `handoff inbox` | 发给我的活跃交接单（pending / accepted），新单在前——session-start hook 的数据源；收件箱（`direction=in`）另含我所在团队的活跃池单，池单状态行带「（团队池）」标注、`--machine` / `--agent` 路由键对其通配命中（池单目标是团队，不是工作站）；`--limit`（缺省 5，钳 1..20）限定列出张数，其余以指路行带过；`--machine` / `--agent` 路由键（语义同 `generate`）；空结果零输出（hook 零噪音契约）；整次拉取 10s 有界 |
| `generate` | 生成物：`--target agents-md \| claude-md` 必填（`skill-md` 已于 2026-12-14、`cursor-rules` / `finetune-data` 已于 2026-12-16 退役——奥卡姆批 H；三者 clap 均拒绝）；`--out` 覆盖各 target 缺省路径；`--project` / `--machine` / `--agent` 注入路由——明细见下 generate 段 |
| `eval` | 检索质量评测（自起临时 serve 不碰真实库；recall@k / MRR；`--dataset-file` + `--dataset-format auto\|lingtai\|locomo\|longmemeval`——公共基准指引与全套旗标见 [docs/testing.md](testing.zh-CN.md) §1.2–§1.4） |

`--type` 取值五件：`episodic | semantic | procedural | feedback | user`。`config` 三个子命令见上表行。客户端配置在 `~/.lingtai/config.toml`（`[client]` 四键：server_url/gateway_bind/auth_token/default_user——键表见 [docs/configuration.md](configuration.zh-CN.md)）；同文件另收可选的 `[llm.vision]` 段——供 `session ingest` 的 docs 通道与会话结束 hook 的投递进程做本地图片描述；缺省 = 不识图。原 `watch` 子命令（auto memory 目录双向同步）已移除：它只认 `memories/**.md` 子目录，对现行 Claude Code 记忆布局零同步；会话底账采集走 session-end hook、`[ingest]` 调度器或 `session ingest`（[docs/integrations.md](integrations.zh-CN.md) §4），本地 Markdown 记忆入库用 `memory import`。原 `pull` 子命令（离线共享缓存快照）已于 2026-12-16 退役（奥卡姆批 H）——`client.shared_cache_dir` 键随之删除，存量配置带它加载失败并报键名。

**`lingtai memory export`**——`--with-transcripts` 追加 T0 原文；`--owner <u>` 过滤为该用户的 `personal:<u>` 全 status 记忆 + owner=u transcripts——与 REST 导出端点同款投影 DAO，是 `GET /api/users/{u}/export` 的本地等价面。

**`lingtai generate`**——各 target 缺省 `--out` 路径：agents-md `./AGENTS.md` / claude-md `./CLAUDE.md`；target 专属语义：

- **claude-md** 渲染与 agents-md 逐字节同构，但写入采用 **marker 段合并**语义——generate 在 `CLAUDE.md` 中只收敛恰好一个 `<!-- lingtai:memories -->` 段（Claude Code 原生加载），段外用户手写内容原样保留；agents-md 保持整文件覆写。target 语义见 [docs/architecture.md](architecture.zh-CN.md)；
- **cursor-rules / finetune-data** 已于 2026-12-16 退役（奥卡姆批 H）——两者不再是合法 `--target` 值、clap 拒绝（微调配方随之移除；`.cursor/rules/*.mdc` 仍是 `memory import` 的读取侧格式）。

**`skill-md`** 已于 2026-12-14 退役（奥卡姆批 D）：`--target skill-md` 不再是合法取值，clap 直接拒绝。procedural 记忆经会话启动 hook 的 Skill 目录 + `memory_get`、agents-md / claude-md 产物的流程节与显式开启的原生 skills 面（§3.1）到达 Agent。旧版本落盘的 skill 目录（项目级或用户级的 `.claude/skills/lingtai-*`）不再有工具清理，会继续作为陈旧的原生技能被装载——须手工删除（见 [docs/integrations.md](integrations.zh-CN.md) §3.4）。

**`lingtai memory import`** 导入他牌记忆/rules 文件——Cursor `.mdc` 规则、Windsurf 规则、`.clinerules`、`CLAUDE.md` 式自由 markdown，以及灵台自家 `memory_md`/OKF 条目与 generate `AGENTS.md` 产物（往返）。六 flag：

- `--format auto|mirror|cursor-rules|windsurf|clinerules|agents-md|mem0|openmemory`（缺省 `auto`——逐文件嗅探，混合目录合法）；
- `--path`（缺省 `.`；目录递归收集 `.md`/`.mdc`，文件则单文件导入）；
- `--scope` / `--type`（批级覆盖，连各格式解析值一并覆盖；type 缺省 `semantic`）；
- `--dry-run`（只解析 + 报告，零网络）；`--limit N`（至多导入条数，防误指大目录）。

落库语义——逐条**直 active** 入库（机器 source 语义，confidence 0.6）——目标 scope 命中 `[governance] require_approval` 的例外，落 pending——source 键 `import:<fmt>:<rel>#<n>`：

- 键每条唯一：`#<n>` 是文件内拆条序号（整文件条 `#0`）；`rel` 是相对 `--path` 根的路径、分隔符统一 `/`。幂等以「同根重跑」为前提：body 全同的重跑逐条计 `unchanged`、零请求发出；
- title/body/tags 过十条凭据 Redactor（他牌文件可能夹带 secret）；
- mirror 格式逐条往返四个可选时间键与置顶位——frontmatter 里的 `expires:` / `trigger_at:` / `fired_at:` / `occurred_at:`（仅当发生时间 ≠ 创建时间时导出）与 `pinned: true`（仅置顶时导出）透传给 upsert-by-source（其余格式都不带）；
- 元数据注意：body 未变时 upsert 即 no-op——只改已导入条目的 title/tags/scope/type/occurred_at，须先下线旧条目（source 前缀批量下线）再重导；
- 格式明细与 `##` 拆条语义见 [docs/integrations.md](integrations.zh-CN.md) §6；双向闭环见 §7。

**`lingtai login`**——交互读取用户名（可见）+ 密码（隐藏读，或 `LINGTAI_PASSWORD` env 供 CI——绝不进 argv）→ `POST /api/auth/login` → 换发的 token 落盘 `[client] auth_token`（复用 `config set` 写入路径；配置文件不存在时从骨架起步，首登机器无须先 `config init`）：

- `--label` 缺省 `hostname -s`；`--ttl-secs <N>` 透传 additive body 键 `expires_in_secs`，适合给不可信机器/CI 签短寿命 token——服务端钳制 60..31_536_000，不传 = 永久；
- stdout 确认行只打 username/label/token 尾 4 位（绝不打完整 token）；
- 任一失败（401/403/404/429/503/网络错）退出码 1，既有 token 不动——429 报错说明是哪一层限流（登录失败到了阈值，或匿名请求限流），服务端给了等待秒数就带上。

**`lingtai install <TARGET>`**——缺省写各客户端的直连远程条目，指向 `{server_url}/mcp`（地址与令牌按 `~/.lingtai/config.toml` / 环境变量解析；解析到令牌时按各家语法写环境变量引用、不写值；Gemini CLI 条目不带凭证）；`--gateway` 改写 stdio `lingtai local` 条目（二进制绝对路径，凭证收敛于 `~/.lingtai/config.toml`）。target：

- `claude-code`——MCP 注册 `~/.claude.json` + hooks 三脚本 `~/.lingtai/hooks/` + hooks 配置 `~/.claude/settings.json` + 记忆规范 `~/.claude/CLAUDE.md` marker 段；
- `codex`——`~/.codex/config.toml` 的 `[mcp_servers.lingtai]`；
- `cursor`——`~/.cursor/mcp.json` 的 `mcpServers.lingtai`；
- `gemini-cli`——`~/.gemini/settings.json` 的 `mcpServers.lingtai`；
- `opencode`——`~/.config/opencode/opencode.json` 的 `mcp.servers.lingtai`。
