# 批 N 十五级：采集面保留服务端自有的事件域（capture-kind-namespace）

> 状态：规格定稿、实施中（分支 `capture-kind-namespace`，基线 main `e801e09f`）；未合并、未推送
> 主题：`POST /api/capture` 对非 transcript 事件拒绝服务端自有的事件域——按域保留、判在 serve 边界、单源取种类目录的域表；对外契约的一处预告性收紧（仓内客户端零影响）

## 一、事实（落笔前逐一核过；行号取自基线 main `e801e09f`）

1. **采集入口唯一**：REST `POST /api/capture`（路由 `crates/lingtai-server/src/api/mod.rs:158–161`；handler `api/memories.rs:1056–1117`）。MCP 面没有采集工具，`/api/events` 只有 GET（`mod.rs:188`）。
2. **handler 对 kind 没有任何校验**：鉴权（`guard_of` → `system_write_denied`，`memories.rs:1061–1067`）之后进 owner / compact 处理（`:1068–1091`）→ `capture_event(&st.lt, ev, &actor, &owner)`（`:1092`）。
3. **`capture_event` 定义在 lingtai-mcp**（`crates/lingtai-mcp/src/direct.rs:448–483`，`pub`）：`kind == "transcript"` 走 transcript upsert，其余 kind 原样 `append_event`（`:474–481`）。全仓 `capture_event(` 出现 15 处：定义 1（`direct.rs:448`）、生产调用 1（`api/memories.rs:1092`）、测试夹具 13（`crates/lingtai-mcp/tests/direct.rs`）。
4. **事件 kind 命名 = `<域>.<动作>`，域 = kind 线值首段**（`kind_catalog.rs:25–27`）。域表 `DOMAINS`（`kind_catalog.rs:43–125`，`pub(crate)`）16 个域：`memories` / `memory` / `conflicts` / `settings` / `monitor` / `events` / `user` / `dream` / `webhook` / `entities` / `team` / `project` / `scope_meta` / `handoff` / `transcripts` / `ingest`；种类目录 `KIND_CATALOG`（`:133–504`）70 项；审计白名单 `AUDIT_KINDS`（`api/audit.rs:26`）67 项 = 70 − 3 个 ingest 事件。`GET /api/events/kinds` 下发这两张表且不设门（`audit.rs:145–164`）。
5. **服务端自有的事件 kind 全部落在这 16 个域里**：常量 63 个 / 14 个域（`lingtai-memory/src/events.rs`、`lingtai-store/src/backend/kinds.rs`、`lingtai-dream/src/lib.rs`、`lingtai-identity/src/login.rs`，serve 的 users / team_project / admin / handoffs / entities / llm_settings 各模块）+ 字面量落库 8 个（`webhook.*` 六个：`webhooks.rs` 四处、`webhook_sched.rs:250` `:289`；`transcripts.purged`：`retention_sched.rs:141`；`ingest.scan`：`ingest_sched.rs:492`），全部在目录的 70 项里；目录另有两项目前没有落库点（`ingest.images` / `ingest.summary`）。既有守卫 `catalog_domains_cover_every_kind_prefix`（`kind_catalog.rs:546–559`）证「域表 = 目录 kind 首段集合」双向成立、`audit_kinds_are_all_in_the_catalog`（`:564–571`）证审计白名单 ⊆ 目录——「首段 ∈ `DOMAINS`」恰好覆盖服务端自有的事件域。
6. **仓内客户端经采集面只发 `transcript`**：CLI `session ingest` 的 body 构造 `crates/lingtai-cli/src/cli/commands/session/ingest.rs:263`（`session flush` 的投递走同一路径）；hooks 三脚本只调 CLI（`integrations/claude-code/hooks/session-end.sh:13` `session flush --enqueue`、`precompact.sh:27`、`session-start.sh:9`）；`scripts/devlog-bootstrap.sh:163` 经 `lingtai session ingest claude-code`。测试夹具另有四个自定义 kind：`hook`（`tests/serve.rs:249`、`crates/lingtai-mcp/tests/direct.rs:76`）、`note`（`tests/acl_matrix.rs:311`）、`t3-actor-note`（`:1158`）、`t3-noauth-note`（`:1306`）——都不带点。全仓提到该端点的 19 个非文档文件（`docs/` 与构建产物除外）逐一核过：其余文件（CLI 的 `session/flush.rs` 与 `tests/session_flush_e2e.rs`、serve 的 `tests/transcripts.rs` 与 `tests/user_export_purge.rs` 等）也只发 `transcript`。没有任何测试或脚本经采集面写服务端自有域的 kind；`scripts/accept-m3.sh` 与浏览器级套件都不打采集面。仓外客户端核不到。
7. **伪造行的到达面**：审计列表（白名单 `AUDIT_KINDS`；不带类型过滤的全量列表——类型列回落线值）；`GET /api/events`（`api/events.rs:22` 七类白名单）；Webhook 投递（`webhook_sched.rs:154` 游标拉取后按 `kind_matches`〔`:319–327`〕过滤——空订阅与 `prefix.*` 通配都吃；订阅 `kinds` 的校验 `webhooks.rs:117–131` 只查非空与长度）；MCP 订阅通知（`lingtai-mcp/src/lib.rs:593` `is_supply_relevant_kind` 五类）；stats（`api/mod.rs:536` `:563`）。
8. **读事件做判断的生产代码两处 + 仓内一个订阅方示例**（伪造行会改变行为，不只是污染展示）：交接单详情的拒收提示（`api/handoffs.rs:96–124`，按 `handoff.declined` 取最近 200 条里 `payload.id` 匹配的一条）；监控判提炼是否停滞（`monitor_sched.rs:89–101`，按 `dream.encode`）；到期唤醒示例 `integrations/reminders/due-wake.py:316`（只认信封里的 `memory.due`）。
9. **既有拒绝写法**：handler 返回 `error_response(anyhow::Error::new(CoreError::Invalid(msg)))` → 400 + `{"error": "<协议层英文文案>"}`（`api/mod.rs:367–397`，`Invalid` 臂在 `:379`）；文案先例 `reserved_pointer_msg`（`lingtai-types/src/model.rs:413`，调用点 `api/memories.rs:1214`）。
10. **源码扫描守卫先例**：`include_str!` 读自身源码（`lingtai-mcp/src/direct.rs:1183`、`api/search.rs:618`）；按 `env!("CARGO_MANIFEST_DIR")` 取仓根相对路径读文件的先例在 `crates/lingtai-server/src/config/tests.rs`。
11. **「命名空间对采集开放」的现状描述写在三处**（本批后随动）：`webhook_sched.rs:5–6` `:317`；架构文档已知边界句（`docs/architecture.md:1634`、`architecture.zh-CN.md:1550`）；`CLAUDE.md:71` 末句。
12. **订阅面容未知 kind 是独立设计**（`kind_matches`：订阅方写了目录里没有的 kind 不报错、只是匹配不上）——本批不动订阅面。

## 二、设计

1. **按域保留**：非 transcript 事件的 kind 首段 ∈ `DOMAINS` 即拒（域整体保留——裸域名如 `memories` 也拒）。不按精确 kind 清单：服务端每加一个 kind 都要跟着改拒绝表，漏一处就是缺口，而且目录里还没有的 `memories.foo` 同样冒充服务端。不按「带点即保留」：writer 的自定义 kind 可以带点（如 `tool.done`），域表是现成的单源。
2. **判在 serve 边界**：handler 内、`system_write_denied` 之后、owner / transcript 处理之前（判权先于一切应答；拒绝发生在任何写入之前）。信任边界是 REST，`capture_event` 的唯一生产调用方就是这个 handler，`DOMAINS` 是 serve 的 `pub(crate)` 单源——不动 crate 依赖。`capture_event` 保持 `pub`、签名与行为不变（13 处测试调用点不动）。
3. **判定函数落 `kind_catalog.rs`**（域表所在处）：`pub(crate) fn reserved_capture_domain(kind: &str) -> Option<&'static str>`——返回命中的域 id。`kind.split('.').next()` 与域表 id 逐字节比对，区分大小写、不 trim——与全部消费面同口径（`kind_matches` 的精确 / 前缀匹配、常量比对都不折叠）。`transcript` 无点，首段是它自己，不在域表里——自然放行，handler 不特判。
4. **应答**：400 + `{"error": "kind uses a reserved event domain (<域>): <kind>"}`，零写入；回显的 kind 截到 64 个字符（截了补 `…`）——它来自请求体，采集路由的上限是 64 MiB，错误正文不跟着放大（控制者自查补的，R-15-4）。超管与无鉴权信任态同样被拒——判的是 kind 的属主，不是请求者的权限；服务端自有的域没有「有权冒写」的人。不落拒绝事件：写面的输入拒绝（`lt:` 指针、置顶前置条件）都不落事件，同口径。也不打日志：与同路径的 `lt:` 指针拒绝一致。仓内并非「拒绝一律不留痕」——登录面另有先例（跨站登录表单的拒绝逐请求 `warn`〔`auth.rs` 的 `cross_site_submit` 分支〕，登录失败落 `user.login_failed` 审计事件〔`rate_limit.rs`，带节流〕）；本批不比照，因为 kind 来自请求体、逐请求打日志可被刷。拒绝没有逐请求痕，缺省配置下只有路由 × 状态的指标计数（指标关掉时连计数也没有；终审 Minor 5，可观测性记 §七）。
5. **守卫四层**：
   - 单元（`kind_catalog.rs`）：域表每个 id 都命中（裸域名与 `<域>.probe`）；不在域表的首段不命中（`transcript` / `hook` / `note` / `tool.x` / `memories2.x` / 空串 / `.x`），形似值不命中（`Memories.rolled_back`、带前导空白的 ` memories.rolled_back`）；拒绝文案点名域与 kind、超长回显截断——含两个边界值：恰 64 个字符原样回显不补 `…`、65 个字符补 `…`。
   - REST（`tests/serve.rs`，无鉴权信任态）：经 `GET /api/events/kinds` 取目录与域表，逐项 POST、再加一个目录里还没有的同域 kind（`memories.probe_not_in_catalog`——钉住「按域派生」：只认目录 kind 清单的实现在这一条上红〔S-M15 专证；S-M6 的杀点落在它之前的裸域名上〕）→ 400、正文点名域与 kind、events 计数不变；一个 309 字符的超长 kind（`memories.` + 300 个 `x`）→ 400、正文不足 160 字符；writer 自有 kind（`tool.done` 与两个形似值）→ 204、各落一行。
   - REST（`tests/acl_matrix.rs`，有身份形态）：普通用户与超管各发一个保留域 kind → 400、不落行。
   - 静态（`kind_catalog.rs`）：`crates/*/src` 里 `capture_event(` 恰两处——定义与 serve 的调用（整份文件计数，注释行一并数）；引用形态只数代码行（`//` 起头的注释行不算；名字后面既不是左括号也不是标识符字符）恰两处——lingtai-mcp 的根再导出与 handler 的导入。新增第二个生产调用点、或以别名 / 函数值 / 再导出把它带进别的文件即红。**它是文本绊线，不是类型级保证**：绕开 `capture_event` 直接写 events 的路径、`crates/*/tests` 与 `examples/` 都不在扫描面里（终审 Minor 1 / 10，R-15-7）。

   裁定 R-15-1：原拟的单元用例「目录与审计白名单每个 kind 都判保留」不写——它与既有两条目录守卫加「域表全表命中」重复，写不出只有它能杀的变异；「按域派生」的性质改由 REST 用例里的目录外同域 kind 证明。
6. **行为变化范围**：仅「非 transcript 且首段 ∈ 域表」的采集请求，由 204 落库变为 400 零写入。transcript 分支、其余自定义 kind、订阅面、审计面、`POST /api/transcripts` 不变。两后端等价：拒绝发生在入库之前、不触存储（存储层零改动；REST 用例跑 SQLite 夹具）。

## 三、边界

- 形似 kind 不防：`Memories.rolled_back`、前导空白的 ` memories.rolled_back` 照旧落库为 writer 自有 kind——全部读面同样逐字节匹配，这类行不会被当成服务端事件。kind 的空白 / 长度 / 字符集卫生不在本批（§七）。
- 存量伪造行不迁移（与服务端落的真行分不开）；「审计行当线索、版本链当事实」的读法继续有效。
- `capture_event` 仍是 `pub` 且自己不校验 kind——静态守卫（文本绊线）钉住「生产调用点唯一、引用点恰两处」；绕开它直接写 events 的路径不在守卫的面上（§七）。
- 拒绝不留逐请求痕：不落事件、不打日志，没有请求日志中间件，缺省配置下只有路由 × 状态的指标计数——与同路径的 `lt:` 指针拒绝同口径（登录面的拒绝另有留痕先例，见 §二-4；§七）。
- 目录里没有落库点的 `ingest.images` / `ingest.summary` 也在保留域里（按域判，不按「现在有没有落库点」）。
- 订阅面 `kind_matches` 容未知 kind 不动。

## 四、验收口径（读数收口时填在 §六）

**单元（serve lib，`kind_catalog::tests`）**：`reserved_capture_domain_covers_every_domain`、`reserved_capture_domain_leaves_writer_kinds_alone`、`reserved_capture_kind_msg_names_domain_and_truncates_kind`、`capture_event_has_a_single_production_call_site`。

**REST**：`tests/serve.rs` `capture_rejects_server_owned_event_domains`（全目录 + 全域表 + 一个目录外的同域 kind → 400 零写入；一个超长 kind → 400 正文截断；三个 writer kind → 204 各落一行）；`tests/acl_matrix.rs` `capture_reserved_domain_rejected_for_writer_and_admin`（普通用户与超管 → 400 零写入）；既有 `capture_transcript_lands_in_table`（transcript 204、`hook` 204）不动照绿。

**变异**：清单见 §六，每条注明被哪条断言杀。

**门**：全量门 + accept-m3；浏览器级不跑（裁定见 §六）。

## 五、对标（产品事实取自一手文档）

| 维度 | 业界成熟做法 | 本仓现状（基线） | 本批 |
|---|---|---|---|
| 保留什么 | 平台保留**自己占用的命名空间**，枚举出前缀：Google Analytics 事件名的 `firebase_` / `google_` / `ga_` 前缀「reserved and should not be used」〔一手：Firebase Android 参考 `FirebaseAnalytics.Event` 类摘要，`https://firebase.google.com/docs/reference/android/com/google/firebase/analytics/FirebaseAnalytics.Event`〕；Kubernetes 标签的 `kubernetes.io/` 与 `k8s.io/` 前缀「are reserved for Kubernetes core components」〔一手：Labels and Selectors §Syntax and character set，`https://kubernetes.io/docs/concepts/overview/working-with-objects/labels/`，§名「Syntax and character set」；2026-12-22 取页核实原句〕 | 无保留——采集面对全部 kind 开放 | 保留服务端自有的 16 个事件域（域表单源） |
| 保留的范围 | Kubernetes 按前缀整段保留，不逐个标签名列举——新增系统标签不需要扩保留表 | — | 按域不按 kind 清单，新增服务端 kind 自动落在保留域里 |
| 写入方的处置 | Google Analytics 对保留名单内的事件名是「dropped, and instead an error event will be logged」〔一手：同一页类摘要第二段，2026-12-22 取页核实原句〕。它其实两套并用——前缀保留之外，自动采集事件（`first_open` / `session_start` / `user_engagement` …没有公共前缀）只能按精确名单逐个列；本仓服务端 kind 全部带域前缀，只需要前缀这一套 | 落库为 writer 自有事件 | 拒绝：400、零写入、不落拒绝事件、不打日志（与写面的其它输入拒绝同口径；缺省配置下只有路由 × 状态的指标计数） |
| 命名语法规则 | 同一页另立语法规则：≤ 40 字符、只含字母数字与下划线、字母开头 | kind 无空白 / 长度 / 字符集约束 | 不做（§七） |
| 存量数据 | 两份文档这两节未涉及（不引） | 存量伪造行留在底账 | 不迁移；读法不变 |

## 六、门与审查链

### 门

- 全量门 `scripts/test-all.sh`（`CARGO_TARGET_DIR=/private/tmp/lt-n15-target`，日志经 `LINGTAI_TEST_ALL_LOG` 落 /tmp）——读数收口时填。
- accept-m3 `scripts/accept-m3.sh` **照跑**：冻结契约档案「门槛（每批）」第 1 条把它列为每批门槛（无条件）；脚本不打采集面（§一第 6 条），按门槛跑。
- 浏览器级全套 `scripts/ui-verify.sh` **不跑**：同一条写明只在改 `static/`、`/app` `/login` `/static` 路由或 OAuth 授权流时加跑，本批都不动。
- 裁定 R-15-3：规格初稿写「accept-m3 不跑」是事实错判——读档案原文订正；代价：多跑一次端到端验收（数分钟）。

### TDD

（收口时填）

### 变异核验

（收口时填）

### 审查链

（收口时填）

### 裁定

（收口时填）

### 合入记档

（收口时填）

## 七、后续账

1. **kind 卫生**：采集面对 kind 无空白 / 长度 / 字符集约束（空串、前导空白、超长值都照落）；订阅面的 `validate_kinds` 另有一套校验（`webhooks.rs:117–131`）。两者共用一个校验器时一并做。
2. **落库点 → 目录没有机械绑定**：服务端新增事件 kind 而忘了进目录时没有守卫会红（目录 → 域表有）。`ingest.scan` 以字面量落库（不用常量 `INGEST_EVENT_SCAN`）；`INGEST_EVENT_IMAGES` / `INGEST_EVENT_SUMMARY` 在目录里但没有落库点。
3. 沿批 N 十四级规格 §七 其余各条：`from_status` 并发窗口的两条路、回滚与事件同一事务、事件流对账、`APPLIED_KINDS` 两枚存量线值的同源守卫、回滚不重嵌向量、REST 回滚端点不拦已应用提案。
4. **绕开 `capture_event` 的写路径不在绊线的面上**（终审 Minor 1 / A 节）：静态守卫是文本绊线（调用、引用两张清单），直接 `append_event` / `NewEvent` 写 events 的新路径不会让它红——新开这类路径须自带同一判定。彻底的做法是把校验放进 `capture_event`，或把函数搬进 serve 让它拿一个只有 handler 能构造的参数（类型系统代替文本绊线）；代价是 13 处测试调用点与 `lingtai-mcp` 的职责面要动，由仓库主人裁。
5. **拒绝的可观测性**（终审 Minor 5）：保留域拒绝不留逐请求痕（不落事件、不打日志；没有请求日志中间件，缺省配置下只有 `metrics.rs` 的路由 × 状态计数）——想知道「谁在冒写」时只有指标。裁定的前提：仓内并非「拒绝一律不留痕」——写面的输入拒绝（`lt:` 指针、置顶前置条件）不落事件不打日志，登录面的拒绝则逐请求 `warn` 并落审计事件（`user.login_failed`）。可选：拒绝路径加限流的 `tracing::warn!`，或加请求日志中间件；由仓库主人裁。
6. **Webhook 通配不查点边界**（存量，`webhook_sched.rs` 的 `kind_matches`；终审 Minor 7）：订阅 `memories.*` 用 `starts_with(prefix)` 匹配，writer kind `memories2.x` 也会被投递。修法：前缀后要求下一个字符是 `.`；动的是订阅匹配语义，单开一批带行为证据。
7. **拒绝应答文案指向保留集**（终审 Minor 9）：文案 `kind uses a reserved event domain (<域>): <kind>` 不说保留集在哪看（`GET /api/events/kinds` 的 `domains`）。文案是契约面（冻结契约第 21 条，本批新立）——合并前改是零成本、合并后改是契约修订；改不改由仓库主人裁（合并确认点上一并请示）。
8. **新增事件域须同步的面**（终审 Minor 6）：`DOMAINS` 有两重身份——UI 分组与采集面保留集；加域即收紧 `POST /api/capture`，属契约变化，须同步冻结契约条目与写死「16 个域」的现行文档（`docs/api.md` 两语、`docs/deployment.md` 两语的升级须知、`docs/specs/README.md`——终扫 `16 domains` / `16 个域`）。
