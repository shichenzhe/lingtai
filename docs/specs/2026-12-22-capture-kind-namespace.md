# 批 N 十五级：采集面保留服务端自有的事件域（capture-kind-namespace）

> 状态：已合入本地 main、未推送（2026-12-22 收口并快进合并，合并点 `a3c3951c`；代码尖端 `4a4147c0`，基线 main `e801e09f`，分支 `capture-kind-namespace`；门在分支尖端 `39fc2565` 上读——其后只多文档提交，合并后没有重跑任何门）：全量门 2531 / 0 / 102、accept-m3 ALL PASS、变异 18 条全部 killed 且 25 份判据读数逐条对上预期表；审查链 = 任务审查 sonnet（0 / 0 / 1 Minor）→ 整分支终审 opus（Approved with comments，0 / 0 / 12 Minor）→ 一次修复波次三笔 → 定向复审 opus（Addressed with residuals，0 / 0 / 7 Minor，尾项全部处置）；实施计划 `docs/superpowers/plans/2026-12-22-capture-kind-namespace.md`；账本 `.superpowers/sdd/2026-12-22-capture-kind-namespace/progress.md` 不入库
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

## 四、验收口径（读数在 §六）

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
代码尖端 `4a4147c0`（分支第 16 笔；基线 main `e801e09f`）；门在分支尖端 `39fc2565`（第 17 笔）上跑——其后只多文档提交，没有用例读取 `docs/`。文中的提交号都是本批分支上的号。
### 门
（门只在分支尖端跑一遍；合并之后不重跑——合并是快进、合并树与分支尖端同树即采纳，仓库主人 2026-12-22 的指示。）
- 全量门（`scripts/test-all.sh`，`CARGO_TARGET_DIR=/private/tmp/lt-n15-target`，日志经 `LINGTAI_TEST_ALL_LOG` 落 /tmp）：ALL PASS，2531 / 0 / 102（518 秒；四段 496 + 10 + 11 + 1）。起跑瞬间宿主 load1 读数 13.26；测试目标数不变（102），较上一校准（2525）净增 6 例——lingtai-server 单元用例 `reserved_capture_domain_covers_every_domain`、`reserved_capture_domain_leaves_writer_kinds_alone`、`reserved_capture_kind_msg_names_domain_and_truncates_kind` 与静态守卫 `capture_event_has_a_single_production_call_site`（都在 `kind_catalog.rs` 的既有测试目标里），集成用例 `capture_rejects_server_owned_event_domains`（`tests/serve.rs`）与 `capture_reserved_domain_rejected_for_writer_and_admin`（`tests/acl_matrix.rs`）。五条 skip-warn 与上一校准逐条相同（宿主无 pg_dump / pg_restore、rerank 真端点未配、pg_search 布局——都不是「PG 测试 DSN 未设置」，PG 臂都在跑）。起跑时脚本报的两条告警如实记：宿主 load1 高于 4（起跑前脚本等了 2.5 分钟也没落到 6 以下；采样到的负载来自系统进程——fseventsd、存储管理扫描与一个应用渲染进程，不是别的全量；并行的全量只有本会话这一轮，全程无假红、无 IO 饥饿型挂死）、`lingtai%` 库上有 5 条外部连接（起跑前与门后各只读核过一次：两路测试库占用 0、advisory 锁 0；实例上另有 6 条无库无状态的后台进程，别的库上的空闲连接〔UI 库 4 条、两个评测库各 1 条〕是别的会话或工具的，不动）。
- accept-m3 `scripts/accept-m3.sh` **照跑**：冻结契约档案「门槛（每批）」第 1 条把它列为每批门槛（无条件）；脚本不打采集面（§一第 6 条），按门槛跑。读数：ALL PASS（`accept-3.out`）；有一处按脚本设计的 SKIP——宿主无 pg_dump / pg_restore，段 B 的快照与灾备冒烟断言跳过（脚本启动时已核对 warn，不算失败）。
- 浏览器级全套 `scripts/ui-verify.sh` **不跑**：同一条写明只在改 `static/`、`/app` `/login` `/static` 路由或 OAuth 授权流时加跑，本批都不动。
- 裁定 R-15-3：规格初稿写「accept-m3 不跑」是事实错判——读档案原文订正；代价：多跑一次端到端验收（数分钟）。
- cargo 侧：`lingtai-server --lib` 177 passed（`kind_catalog::tests` 9）、`--test serve` 106 passed、`--test acl_matrix` 19 passed；`lingtai-mcp --lib` 70 passed（行为未改）；fmt、clippy 全绿。

### TDD
- 红证据（用例先行）：
  - 单元（`kind_catalog.rs`）：两条判定用例在函数尚不存在时是编译红——`error[E0425]: cannot find function reserved_capture_domain in this scope` ×4（`t1-red.raw`）；文案构造函数的单元用例同样编译红 ×2（`t7-red-unit.raw`）。
  - REST（`t2-red.raw`——handler 未接线时跑的）：`capture_rejects_server_owned_event_domains` 红「kind "memories.added" 应被拒」left: 204（`serve.rs:299`）；`capture_reserved_domain_rejected_for_writer_and_admin` 红「保留域 kind 应被拒」left: 204（`acl_matrix.rs:1194`）——基线行为如实：保留域的 kind 被落库。既有 7 条 `capture_` 用例照绿（serve 6 + acl_matrix 1）。
  - 回显截断（裁定 R-15-4；`t7-red-rest.raw`）：断言先行、handler 还原样回显——「超长 kind 的错误正文应截断回显，得 367 个字符」（`serve.rs:317`）。
  - 接线之前的中间态 clippy 红（`t1-clippy.raw`：`function reserved_capture_domain is never used`、rc=101）——判定函数在接线之前是死代码，不为中间态加 `#[allow]`，两个任务合笔提交（R-15-2）。
  - 引用形态绊线（修复波次，终审 Minor 1；`f8-tripwire-red.raw`）：handler 里临时加一行 `use lingtai_mcp::capture_event as emit_probe;`，守卫在引用清单的断言上红——`left: ["lingtai-mcp/src/lib.rs×1", "lingtai-server/src/api/memories.rs×2"]`（`kind_catalog.rs:713`，此时 `DOMAINS` 的注释还没加那一行）；撤掉临时行后绿（9 passed；`f8-tripwire-green.raw`）。
- **没有落盘的红证据（如实记）**：
  - 静态守卫 `capture_event_has_a_single_production_call_site` 钉的是基线既有事实（`capture_event` 的生产调用点在基线上就只有 serve 那一处）——基线上就绿，没有「先红」的读数；判别力由变异 `S-M9` / `S-M10` / `S-M18` 给。它有过两轮**仪器红**（守卫自己写错，不是被守卫的事实不符）：首跑 `left: []`——针拼成了 `captureevent(`（漏下划线；`t3-green.raw`）；修针后 `left` 多出 `lingtai-mcp/tests/direct.rs×13`——扫描面递归进了全部子目录（`t3-green2.raw`）；收窄到各 crate 的 `src/` 之后绿（`t3-green3.raw`，8 passed）。
  - 截断的两个边界值（修复波次，终审 Minor 3）按构造没有红——断言钉的是既有实现在边界上的正确行为；判别力由变异给（`S-M16` / `S-M17` 修前尖端存活、补边界值之后被杀）。首跑红在夹具自检（`f8-fixture-red.raw`：`kind_catalog.rs:712`，控制者把 `memories.` 数成了 8 个字符——`x` 的个数 54 → 55），如实记。绊线的首版是编译错（闭包参数写成 `|b|` 去比 `u8` 字面量；`f8-tripwire-compile-error.raw`），不算红证据。绊线的红 / 编译错 / 绿三份读数是在比提交文本少一行的文件上读的（随提交的 `DOMAINS` 注释行是后加的）——提交文本里引用清单的断言在 `kind_catalog.rs:714`，整批读数里 `S-M18` 的杀点正是 `:714`、左值 `lingtai-server/src/api/memories.rs×2`。
- 绿（最终形态）：单元 9 / 9（`f8-tripwire-green.raw`——两条判定用例、文案用例〔含两个边界值〕、静态守卫〔两张清单〕与既有 5 条）；REST `capture_` 过滤 8 / 8（acl_matrix 1 + serve 7；`t7-green-rest.raw`——REST 用例在修复波次里没动）；注释随动之后静态守卫照绿 8 / 8（`t4-guard.raw`）；fmt、clippy 全绿（`f8-green-fmt.raw`、`f8-clippy.raw`）。定向复审尾项只动三处 rustdoc（纯注释笔、行数不变），没有红：fmt 无输出（`f9-fmt.raw`）、单元 9 / 9（`f9-unit.raw`）、clippy 无输出（`f9-clippy.raw`）；改了 `crates/`，变异整批与两道门在新尖端重跑（见上）。

### 变异核验（代码尖端 `4a4147c0`）
口径（跑批器 `mut-run.py` 文件头）：killed = 判据输出里有 FAILED 的用例名；survived = 判据跑完且全绿；ERROR = 编译失败 / 汇总失败数大于零而取不到失败项 / 缺汇总行（不许静默判存活）。判据两个：`catalog`（`lingtai-server --lib kind_catalog::tests`，一个测试目标）与 `rest`（`--test serve --test acl_matrix` 过滤 `capture_`，两个测试目标）。18 条**全部 killed**；`mut_expect.py` 把预期表（变异 × 判据 → 被杀用例名 + 杀点〔位置 + 断言消息 + 左值〕）对 25 份判据读数逐条交叉断言，一次全部对上；基线全绿（catalog 9 passed、rest 1 + 7 passed）。读数 `mut/verdicts-run3.json` → `mut/summary.json`。

**整批重跑三轮（如实记）**：① 首轮读数取在 `f291cd23` 上；其后控制者自查补强（R-15-4——应答回显截断）改了实现，按「修复波次改了实现就在新尖端从基线起整批重跑」的规矩——在跑的批停掉、变异检出还原、旧读数另存不计（`mut-old-f291cd23/`，6 份 `.out`）；在代码尖端 `50d291b2` 上从基线起整批重跑 14 条（读数另存 `mut-r2-50d291b2/`，不计）。② 整分支终审之后做了修复波次（测试代码与 rustdoc 改了，生产代码零改动）——代码尖端前移到 `6f92834e`，再从基线起整批重跑 18 条（新增 `S-M15` ～ `S-M18`；这一轮的读数另存 `mut-r3-6f92834e/`，不计）。③ 定向复审的尾项改了三处 rustdoc（纯注释笔、行数不变）——代码尖端前移，再从基线起整批重跑 18 条。

**修前取证**（修复之前的代码 `31aed5c3`；脚本 `prefix_probe.py`，读数 `mut/prefix-31aed5c3a/`）——终审意见里的推断先实跑：`S-M16` / `S-M17` / `S-M18` 在修前尖端**存活**（截断边界值与引用形态两个缺口的证据），补上之后被杀；`S-M15` 修前修后都被杀——REST 用例里的目录外同域 kind 与单元用例的 `<域>.probe` 本来就在，这条补的是证据落点（`S-M6` 的杀点落在裸域名上）；探针 P1（终审推断存活的 `<` → `<=`）修前就被杀（短 kind 的断言）。

**仪器红（只在最初那轮，都在出判决前或出判决时拦下）**：① 判决器把「恰两条汇总行」写死给所有判据——`catalog` 判据只有一个测试目标，基线即 ERROR；改成按判据给期望条数。② `S-M9` 首版变异体是空操作：用「路径字符串含 `lingtai-server`」收窄扫描面，而 `crates` 路径本身含这个目录名（manifest 在 `crates/lingtai-server`、拼 `../../crates`），判定恒假 → 存活；独立核实为空操作后改成按目录项的文件名收窄，同一尖端上只补跑这一条 → killed。另有一处预期表写错（杀点按输出顺序 zip——acl_matrix 在 serve 之前；改成无序一一配对）与一处锚点缩进写错（handler 体在函数顶层、是 4 格——干跑抓到）。其后三次整批重跑都没有仪器红；从读数核出、每次 25 份全验的规律：panic 位置 = `assert_eq!` 在**变异后**文件里的首行——预期表的行号要把变异替换改变的行数算进去。

| 编号 | 变异 | 杀点 |
|---|---|---|
| S-M1 | handler 去掉保留域判定（回到基线行为） | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M2 | handler 的 CoreError::Invalid → CoreError::Stale（409） | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M3 | handler 把错误的域传给文案（正文点名别的域） | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1196`（得 "{\"error\":\"kind uses a reserved event domain (unkno）、`serve.rs:306`（kind "memories.added" 的正文应点名域与 kind，得 "{\"error\":\"kind） |
| S-M4 | 判定函数手抄两个域（memories / memory） | 单元「域表全表命中」：`kind_catalog.rs:620`（`conflicts` 裸域名）；REST 无鉴权用例：`serve.rs:299`（`conflicts.opened` 应被拒） |
| S-M5 | 判定函数拿整串 kind 比域 id | 单元「域表全表命中」：`kind_catalog.rs:626`（memories.probe）；REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M6 | 判定函数改按目录的精确 kind 清单 | 单元「域表全表命中」：`kind_catalog.rs:621`（`memories` 裸域名）；REST 无鉴权用例：`serve.rs:299`（`memories` 应被拒） |
| S-M7 | 判定函数大小写不敏感 | 单元「writer kind 放行」：`kind_catalog.rs:646`（`Memories.rolled_back`）；REST 无鉴权用例：`serve.rs:328`（`Memories.rolled_back` 应落库） |
| S-M8 | 判定函数先 trim | 单元「writer kind 放行」：`kind_catalog.rs:646`（` memories.rolled_back`）；REST 无鉴权用例：`serve.rs:328`（` memories.rolled_back` 应落库） |
| S-M9 | 静态守卫的扫描面缩到 lingtai-server | 静态守卫：`kind_catalog.rs:711`（得 ["lingtai-server/src/api/memories.rs×1"]） |
| S-M10 | 在 lingtai-dream 的 lib.rs 顶部加一行含针的注释 | 静态守卫：`kind_catalog.rs:707`（得 ["lingtai-dream/src/lib.rs×1", "lingtai-mcp/src/direct.rs×1", "lingtai-server/src/api/memories.rs×1"]） |
| S-M11 | handler 的判定只在 transcript 分支生效 | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M12 | handler 绕开文案构造函数（原样回显 kind，不截断） | REST 无鉴权用例：`serve.rs:317`（超长 kind 的错误正文应截断回显，得 367 个字符） |
| S-M13 | 文案构造函数不截断 | 单元「文案截断」：`kind_catalog.rs:736`（回显 "kind uses a reserved event domain (me… 尾部 xxxxxxxxxxxxxxxxxxxxxxxx）；REST 无鉴权用例：`serve.rs:317`（超长 kind 的错误正文应截断回显，得 367 个字符） |
| S-M14 | 文案构造函数截断位数错（63） | 单元「文案截断」：`kind_catalog.rs:736`（回显 "kind uses a reserved event domain (me… 尾部 xxxxxxxxxxxxxxxxxxxxxx…"） |
| S-M15 | 判定函数改成「目录的精确 kind 清单 ∪ 裸域名」（同域未入目录的 kind 放行） | 单元「域表全表命中」：`kind_catalog.rs:629`（memories.probe）；REST 无鉴权用例：`serve.rs:299`（`memories.probe_not_in_catalog` 应被拒） |
| S-M16 | 文案构造函数：恰 64 个字符也补省略号（>= 64） | 单元「文案截断」：`kind_catalog.rs:744`（回显 "kind uses a reserved event domain (me… 尾部 xxxxxxxxxxxxxxxxxxxxxx…"） |
| S-M17 | 文案构造函数：恰 65 个字符不补省略号（> 65） | 单元「文案截断」：`kind_catalog.rs:749`（回显 "kind uses a reserved event domain (me… 尾部 xxxxxxxxxxxxxxxxxxxxxxx"） |
| S-M18 | 在 handler 的导入行之后加一行别名导入（引用形态的第二处） | 静态守卫：`kind_catalog.rs:714`（得 ["lingtai-mcp/src/lib.rs×1", "lingtai-server/src/api/memories.rs×2"]） |

### 审查链
控制者自查 → 任务审查（sonnet，只读）：Approved with comments——0 Critical / 0 Important / 1 Minor（实施计划的期望条数与落盘读数脱节）→ 裁定 R-15-5（计划改由生成器装配）→ **整分支终审（opus，只读；范围 `main..31aed5c3`，12 笔）**：Approved with comments——0 Critical / 0 Important / 12 Minor（A 节七条观察：全部同意，两条有保留）→ 逐条对码 + 修前取证（`mut/prefix-31aed5c3a/`：`S-M16` / `S-M17` / `S-M18` 修前存活；探针 P1〔终审推断存活的 `<` → `<=`〕修前被杀）→ 一次修复波次（`f5e2c42b` / `6f92834e` / `594b37cb`；裁定 R-15-7 ～ R-15-11）→ **定向复审（opus，只读；范围 `31aed5c3..594b37cb`）**：Addressed with residuals——0 Critical / 0 Important / 7 Minor（六条措辞精度笔、一条读数行号说明；不需要补跑 `cargo doc`）→ 尾项全部处置（`4a4147c0` 三处 rustdoc、`39fc2565` 文档；裁定 R-15-12 / R-15-13）→ 变异整批与两道门在新尖端重跑。两轮审查之后没有未处置的意见；留给你裁的四条在规格 §七-4 ～ §七-7。

### 裁定（账本终态滚动；全文在 `.superpowers/sdd/2026-12-22-capture-kind-namespace/progress.md`）
- R-15-1：不写单元用例「目录与审计白名单每个 kind 都判保留」 — 与既有两条目录守卫加「域表全表命中」重复，写不出只有它能杀的变异（等价变异体）；「按域派生」改由 REST 用例里的目录外同域 kind（`memories.probe_not_in_catalog`）证明 — 错了的代价：少一条单元级冗余断言。
- R-15-2：Task 1 与 Task 2 合成一笔提交 — 判定函数在接线之前是死代码，`-D warnings` 下 `dead_code` 必红；不为中间态加 `#[allow]` — 错了的代价：一个提交跨两个审查单元（可随时拆回）。
- R-15-3：accept-m3 照跑、浏览器级不跑 — 冻结契约档案「门槛（每批）」第 1 条把 `scripts/accept-m3.sh` 绿列为每批门槛（无条件），浏览器级只在改 `static/`、UI 路由或 OAuth 授权流时加跑；规格初稿写「accept-m3 不跑」是事实错判，读档案原文订正 — 错了的代价：多跑一次端到端验收（数分钟）。
- R-15-4：拒绝应答回显的 kind 截到 64 个字符 — kind 来自请求体（采集路由上限 64 MiB），原样回显让错误正文跟着放大；文案构造提成 `reserved_capture_kind_msg`，控制者自查时补 — 错了的代价：多一个函数、单元与 REST 各一条断言、变异三条（`S-M12` ～ `S-M14`）；改了实现，变异批在代码尖端整批重跑。
- R-15-5：实施计划改由生成器装配，不再手补 — 任务审查指出手写的期望条数与落盘读数脱节（Task 1 的 8 条实为 7、Task 2 的 9 条实为 8），回显截断那一步在计划里没有自己的红绿记录；生成器按提交逐字抽代码块（接线前的形态 `c347724d`、最终形态代码尖端）、按落盘文件填读数，独立反查脚本逐块核过 — 错了的代价：生成器自身要核实，错在生成器里会整份重现。
- R-15-6：门只在分支尖端跑一遍，合并后不重跑 — 仓库主人 2026-12-22 的指示（沿用；同一时间只有这一条批次分支在开工，合并是快进、合并树与分支尖端同树即采纳）— 错了的代价：无（树不同时先告诉仓库主人再跑）。
- R-15-7：一次修复波次按终审十二条 Minor 的「采纳」各条执行（截断的两个边界值、静态守卫加引用形态清单、守卫与 `DOMAINS` 的 rustdoc、板块文档与规格的措辞与出处） — #1 / #3 是守卫判别力的真缺口（`S-M16` / `S-M17` / `S-M18` 修前存活），补上只动测试代码与 rustdoc — 错了的代价：代码尖端前移，变异（18 条）与两道门在新尖端整批重跑（约 15 分钟机器时间）。
- R-15-8：拒绝路径不加日志、拒绝文案不指向保留集、文案构造函数不多走一遍全串也不改——三项都不改 — 日志可被请求体刷屏（与 `lt:` 指针拒绝同口径）、文案是契约面、第三项的收益抵不过重排四条变异的锚点（`S-M13` / `S-M14` / `S-M16` / `S-M17`） — 错了的代价：三项以文档记档代替，仓库主人想要时各是一笔小改（规格 §七）。
- R-15-9：Webhook 通配不查点边界（存量）本批不修 — 邻接面，动的是订阅匹配语义，单开一批带行为证据 — 错了的代价：存量行为多留一批。
- R-15-10：审查意见里「推断存活」的变异先实跑，再决定补不补断言 — 探针 P1 实跑被杀；边界缺口改配只在边界上错的两条 — 错了的代价：多一次取证跑（约 6 分钟）。
- R-15-11：`/api/events/kinds` 英文行计数 66 → 67 顺带订正 — 批 N 十四级加 `memories.rolled_back` 时漏改的存量（`AUDIT_KINDS: [&str; 67]`），改动与终审随动的互指在同一行 — 错了的代价：无。
- R-15-12：定向复审尾项里两条 rustdoc 的精度笔（守卫「引用点恰两处」、域表第二重身份挪到 `DOMAINS` 上并补模块头）采纳，并在新尖端把变异整批与两道门重跑 — 注释是这一批刚写的，不准确的说法留着就是已知错误；改了 `crates/` 就重跑是既定规矩 — 错了的代价：多约 15 分钟机器时间。
- R-15-13：定向复审其余五条（调用清单的计数口径、拒绝留痕的前提、加域须同步的面、英文句的破折号、读数行号说明）与越界观察里的里程碑措辞全部采纳为文档笔 — 都是措辞精度，零行为影响 — 错了的代价：无。

### 合入记档（2026-12-22）

- **裁定**：仓库主人 2026-12-22 在合并确认点回「合并」——放行合并；推送仍等仓库主人的指令。拒绝应答的文案按缺省不改（确认点上没有要求在合并前改——记 §七-7）。合并前复核（原始 git 命令）：`merge-base main capture-kind-namespace` == `e801e09f`（基线——main 自本批收口以来没有前进）、主工作区在 main 且干净、本批 18 笔里没有合并提交。
- **合并**：`git merge --ff-only capture-kind-namespace`（快进，没有合并提交）——main `e801e09f` → `a3c3951c`（合并点，就是快进带入 main 的最后一笔——收口提交），合并树 `2d39d14af8c5084c9bc56c2dfa39f97b9105e974` 与分支尖端同树（`cat-file` 核过）。其后只多本记档这一笔纯文档提交。
- **合并后没有重跑任何门**（R-15-6——仓库主人的指示：门只在分支尖端跑一遍）：合并带入的树就是分支尖端的树；两道门在分支尖端 `39fc2565` 上读，其后只多文档提交、没有任何用例读取——全量门 **2531 / 0 / 102**（518 秒）、accept-m3 **ALL PASS**（宿主无 pg_dump 的 SKIP）、变异 **18 / 18 killed**（在代码尖端 `4a4147c0` 上）。
- **未推送**：合并点上 main 领先 origin/main 231 笔（本记档提交之后 232 笔）；推送等仓库主人的指令。
- **过程与清理**：账本终态段已滚动进上面的裁定清单；本批的工作树、两份缓存与控制目录的清理清单在 `/tmp/lt-n15-cleanup.txt`（由仓库主人执行；过程文件已留底归档到主工作区 `.superpowers/archive/lt-tmp-n15-2026-12-22.tar.gz`，不入库）。

## 七、后续账

1. **kind 卫生**：采集面对 kind 无空白 / 长度 / 字符集约束（空串、前导空白、超长值都照落）；订阅面的 `validate_kinds` 另有一套校验（`webhooks.rs:117–131`）。两者共用一个校验器时一并做。
〔2026-12-29 清账回标：已做——清账 ① 组 `b35d2430`：采集面与订阅面共用形态校验（清账台账 #129）。〕
2. **落库点 → 目录没有机械绑定**：服务端新增事件 kind 而忘了进目录时没有守卫会红（目录 → 域表有）。`ingest.scan` 以字面量落库（不用常量 `INGEST_EVENT_SCAN`）；`INGEST_EVENT_IMAGES` / `INGEST_EVENT_SUMMARY` 在目录里但没有落库点。
〔2026-12-29 清账回标：已做——清账 ① 组 `b35d2430`：常量下沉 + 两枚守卫（清账台账 #130）。〕
3. 沿批 N 十四级规格 §七 其余各条：`from_status` 并发窗口的两条路、回滚与事件同一事务、事件流对账、`APPLIED_KINDS` 两枚存量线值的同源守卫、回滚不重嵌向量、REST 回滚端点不拦已应用提案。
4. **绕开 `capture_event` 的写路径不在绊线的面上**（终审 Minor 1 / A 节）：静态守卫是文本绊线（调用、引用两张清单），直接 `append_event` / `NewEvent` 写 events 的新路径不会让它红——新开这类路径须自带同一判定。彻底的做法是把校验放进 `capture_event`，或把函数搬进 serve 让它拿一个只有 handler 能构造的参数（类型系统代替文本绊线）；代价是 13 处测试调用点与 `lingtai-mcp` 的职责面要动，由仓库主人裁。
5. **拒绝的可观测性**（终审 Minor 5）：保留域拒绝不留逐请求痕（不落事件、不打日志；没有请求日志中间件，缺省配置下只有 `metrics.rs` 的路由 × 状态计数）——想知道「谁在冒写」时只有指标。裁定的前提：仓内并非「拒绝一律不留痕」——写面的输入拒绝（`lt:` 指针、置顶前置条件）不落事件不打日志，登录面的拒绝则逐请求 `warn` 并落审计事件（`user.login_failed`）。可选：拒绝路径加限流的 `tracing::warn!`，或加请求日志中间件；由仓库主人裁。
6. **Webhook 通配不查点边界**（存量，`webhook_sched.rs` 的 `kind_matches`；终审 Minor 7）：订阅 `memories.*` 用 `starts_with(prefix)` 匹配，writer kind `memories2.x` 也会被投递。修法：前缀后要求下一个字符是 `.`；动的是订阅匹配语义，单开一批带行为证据。
7. **拒绝应答文案指向保留集**（终审 Minor 9）：文案 `kind uses a reserved event domain (<域>): <kind>` 不说保留集在哪看（`GET /api/events/kinds` 的 `domains`）。文案是契约面（冻结契约第 21 条，本批新立）——合并前改是零成本、合并后改是契约修订；合并确认点（2026-12-22）上仓库主人只令「合并」、没有要求改——按缺省不改合入；此后要改属契约修订（冻结契约第 21 条），仍由仓库主人裁。
8. **新增事件域须同步的面**（终审 Minor 6）：`DOMAINS` 有两重身份——UI 分组与采集面保留集；加域即收紧 `POST /api/capture`，属契约变化，须同步冻结契约条目与写死「16 个域」的现行文档（`docs/api.md` 两语、`docs/deployment.md` 两语的升级须知、`docs/specs/README.md`——终扫 `16 domains` / `16 个域`）。

  〔2026-12-31 二轮清账回标：见台账 #133〕