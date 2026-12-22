# 批 N 十四级：回滚落审计事件（rollback-audit-event）

> 状态：已合入本地 main、未推送（2026-12-22 收口并快进合并，合并点 `35ebbcc96`；代码尖端 `0c885423`，基线 main `0789538d`，分支 `rollback-audit-event`；门在分支尖端 `71e5a3e2` 上读——其后只多文档提交，合并后没有重跑任何门；实施计划 `docs/superpowers/plans/2026-12-22-rollback-audit-event.md`；账本 `.superpowers/sdd/2026-12-22-rollback-audit-event/progress.md` 不入库）：全量门 2525 / 0 / 102、浏览器级全套 841 / 841、变异 29 条（前端 12、服务端 17）全部 killed 且杀点都对着目标断言；审查链 = 控制者自查 → `95ed51b4`；任务审查（sonnet，只读）Approved with comments（0 Critical / 0 Important / 3 Minor）→ `0a5b6e63`；整分支终审（opus，只读）Approved with comments（0 Critical / 1 Important〔存量缺口：采集面不校验事件 kind，记规格 §七 首位〕/ 15 Minor）→ `0c885423`；定向复审（opus，只读）Addressed with residuals——终审 16 条全部处置到位（ADDRESSED 13 / RECORDED 3），修复 diff 没有 Critical / Important、残留 8 条 Minor（六条纯文档笔 `71e5a3e2`、两条补取证变异 `S-M16` / `S-M17`）；门读数、审查链、裁定与合入记档见 §六

> 主题：记忆的回滚（含归档行的「恢复」）是状态翻转里唯一不落事件的一条——补一个事件 kind，让它在审计页、事件流、webhook、MCP 订阅通知里留痕。批 N 十三级把回滚从版本链上的隐蔽入口提升成归档行的主操作（规格 `2026-12-21-archive-restore-proposal-audit.md` §七 第 1 条），本批补上它的治理缺口。

## 一、事实（落笔前逐一核过；行号取自基线 main `0789538d`）

1. **回滚的唯一落库点**是 `MemoryService::rollback`（`crates/lingtai-memory/src/service.rs:327–335`）：store 的 `rollback_memory` + `hooks.sync_index`，**不落事件**。门面只做转发（`facade.rs:269–271`）；生产代码里唯一的调用入口是 REST `POST /api/memories/{id}/rollback/{version_no}`（`crates/lingtai-server/src/api/memories.rs:719–744`——admin 门，判权预取走静读取 `get_memory_quiet`，actor 取 `guard.actor()`、回落请求头）。MCP 工具、CLI、dream 的生产路径都没有回滚入口（dream 的 merge / upgrade 测试经门面调它模拟人工翻案）。
2. **状态翻转的事件单点在 `set_status`**（`service.rs:283–322`）：→ Active 落 `memories.approved`、→ Conflict / Archived 落 `memories.invalidated`、→ Pending 不落。回滚不经 `set_status`，所以归档行经回滚恢复时事件流里没有 `memories.approved`，经回滚回到归档态快照时没有 `memories.invalidated`。
3. **事件的消费面六处**：
   - 领域层 `audit_event`（`service.rs:526–535`）：`append_event`，失败仅 warn（文案写死 `proposal audit event write failed`）。
   - 审计浏览 `GET /api/audit`（`api/audit.rs:170–227`）：`kind` 过滤是闭集白名单 `AUDIT_KINDS`（`:26`，**66 项**，白名单外 400），行带全量 payload，`kinds` 回显白名单全集（前端下拉单源）。
   - 种类目录 `GET /api/events/kinds`（`audit.rs:148–163` + `api/kind_catalog.rs` 的 `KIND_CATALOG` / `DOMAINS`）：审计页类型标题与 Webhook 订阅选项的单源；守卫 `audit_kinds_are_all_in_the_catalog`（`kind_catalog.rs:559`）锁「审计白名单 ⊆ 目录」。
   - 事件游标 `GET /api/events`（`api/events.rs:22–30`）：kind 白名单 `EVENTS_ROUTE_KINDS` **六类**（`memories.approved` / `memories.invalidated` / 两类提案 applied / `memory.due` / `memory.ack`），payload 投影只留四个 id 键（`:38`——`memory_id` / `target_id` / `memory_ids` / `trigger_at`）。
   - Webhook（`webhook_sched.rs:319` `kind_matches`）：空订阅 = 全部、`prefix.*` 通配、精确匹配，容未知 kind；投**原始 payload**。
   - MCP 订阅通知（`crates/lingtai-mcp/src/lib.rs:587–614`）：`event_memory_ids` 从 `memory_id` ∪ `target_id` ∪ `memory_ids[]` 取 id，`is_supply_relevant_kind` 只认**四类**（`memories.approved` / `memories.invalidated` / 两类 applied）；`subscription.rs:132` 的 listen 循环据此通知。
4. **不受新 kind 影响的面（核过）**：stats 与 dream 观测按精确 kind 扫描（`api/mod.rs:549–551`、`api/dream.rs:140–218`）——新 kind 不进任何计数；events 分级保留是白名单制（`config.rs:150–170`，未列入的 kind 默认永久）；订阅校验 `validate_kinds` 不对目录（`webhooks.rs:116`）；`integrations/`、`scripts/`、`lingtai-cli`、`lingtai-ingest` 不消费事件 kind（检索无命中）；`docs/frozen-contracts.md` 没有事件 kind 集合的冻结条目。
5. **前端**：审计页摘要 `briefOf`（`static/js/audit.js:38–51`）只特化两个提案应用类型，其余类型走通用的单行 JSON 截断；类型标题与分组全由 `/api/events/kinds` 驱动（`static/js/kinds.js`）。状态名→文案的映射 `STATUS_NAME` 在 `memory-detail.js:34–37` 与 `review.js:47–50` 各定义一份（纯文本，键 `mem.status.*` 四键）。
6. **store 层回滚**（`sqlite/memories.rs:473–518`，PG 同构）：同一事务内先把当前行快照入版本链（reason `rollback to version {n}`）再用目标快照覆盖——版本链是事务内的原子事实源；store 契约只返回回滚后的行，不带回滚前的那一份。
7. **文档现状**：`api.md:346` / `api.zh-CN.md:329`、`:347` 写审计白名单「66」；`api.md:306` / `api.zh-CN.md:307`–`308` 写事件路由「六类」；`api.md:557` / `api.zh-CN.md:558`、`architecture.md:1199` / `architecture.zh-CN.md:1120` 写订阅通知「四类」；回滚端点的路由行（`api.md:46` / `api.zh-CN.md:46`）与「版本与回滚」段（`:112`）没有提事件。

## 二、设计

1. **新事件 kind**：`lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK = "memories.rolled_back"`（常量单点，排在 memories 域三项之后）。域取 `memories`（目录里归「记忆」域，与待审核 / 已批准 / 已失效同为记忆行的治理事件）；动作沿 `<域>.<过去分词>` 的既有风格（`edit_applied` / `login_failed` / `alias_linked`）。目录标题 zh「记忆已回滚」、en `Memory rolled back`。
2. **落点不变**：仍在 `MemoryService::rollback`。回滚前用静读取（`store.memories().get_memory_quiet`，不触 `last_accessed_at`）取旧行的状态；回滚成功后落事件。静读取出错则错误透传、不执行回滚——读不出旧行就没有 `from_status`；行不存在时静读取答空、由 store 的版本快照查询答 NotFound（两后端同构）——同样不回滚、不落事件。
3. **payload 恰四键**：`memory_id`（行 id——与 `memories.approved` 同键，`/api/events` 的投影与 MCP 的提取面零改动可达）、`version_no`（回滚到的版本号）、`from_status` / `to_status`（回滚前 / 后的状态线值）。actor 走事件信封（调用方原值）。不带字段 diff——版本链是 diff 的事实源，事件只回答「谁、何时、把哪条记忆回滚到了第几版、状态怎么变」。
4. **「恢复」不另开 kind**：`from_status == "archived"` 即恢复。一个 kind 覆盖详情页的两个入口（归档行的「恢复」与版本链的「回滚到此版」），订阅方按 payload 过滤。
5. **不补落 `memories.approved` / `memories.invalidated`**：回滚恢复不是新批准，回到归档态快照也不是一次否决——不进 stats 的批准 / 失效计数，dream 观测的 `vetoed` 口径不被污染。
6. **消费面随动**：`AUDIT_KINDS` 66 → 67；`KIND_CATALOG` 加一项；`EVENTS_ROUTE_KINDS` 六类 → 七类（投影键白名单**不动**——路由面只出 `memory_id`，与两类 applied 事件同款：状态与版本号经审计页或 webhook 取）；`is_supply_relevant_kind` 四类 → 五类（提取面**不动**——`memory_id` 已在键域内）；Webhook 零改动（目录项自动进订阅选项，`memories.*` 通配与精确订阅都可达）。
7. **失败语义沿既有**：事件写失败仅 warn（「审计是安全网非门闩」——提案事件同款）；warn 文案从 `proposal audit event write failed` 泛化为 `audit event write failed`（`kind` 字段已带，提案之外的事件不再挂错名）。
8. **前端**：审计页摘要给回滚类型加一个特化分支——记忆的短 id（前 12 位，`<code>`，沿用应用摘要的形态）加「回滚到第 {version} 版：{from} → {to}」（状态名用详情页 / 审核页同一套文案：启用 / 待审 / 矛盾 / 禁用）。审计行的第一问是「谁动了哪个对象」——被它取代的通用截断里本来有 `memory_id`，特化之后不能比它还少。第三处要用状态名映射，把 `STATUS_NAME` 提成 `common.js` 的 `statusName(status)`，三处共用（存量两份重复一并收掉）；用 `switch` 而不是对象查表——四个枚举之外的状态值回落线值（包括 `constructor` 一类原型链上的键；对象查表会把这种键取成函数，存量两份是同一个毛病），缺值（快照没有 `status`——版本快照序列化自行、走不到的防御路径）回落空串（原版此处回落 `undefined`，文案里露出模板占位）。
9. **文案键两语各一键**：`audit.brief.rollback`（zh「回滚到第 {version} 版：{from} → {to}」——沿详情页恢复确认的「第 N 版」措辞，中文字典不得中英混排；en `Rolled back to v{version}: {from} → {to}`）；状态名用既有的 `mem.status.*` 四键，不新增。

## 三、边界

- **回滚与事件不在同一事务**：事件在回滚事务提交之后写；两步之间进程崩溃 = 回滚已持久、事件缺。版本链——事务内落的 `rollback to version {n}` 快照（带 actor 与时间）——是原子事实源，但它只在 `GET /api/memories/{id}/versions`（详情页）看得到：`/api/events`、webhook、MCP 订阅方完全看不到版本链，崩溃窗口里丢的事件对它们没有找回路径。它是逐条取证的事实时源，不是对账机制（对账候选记 §七）。
- **事件 kind 的命名空间对采集面开放（存量缺口，§七 首位）**：`POST /api/capture` 对非 transcript 的事件不校验 kind，writer 能以 `memories.rolled_back` 往 events 表写伪造行（署名是伪造者本人，冒不了别人）。本批之前这种行已经到达两处——不带类型过滤的审计全量列表（类型列回落线值）与 Webhook 订阅方（投递只过 `kind_matches`：空订阅与 `memories.*` 通配在这个 kind 出现之前就收得到）；本批新增的到达面是审计白名单与目录（有标题、有特化摘要、可按类型筛选——Webhook 订阅选项里也多了这一项精确 kind）、`/api/events` 与 MCP 订阅通知——「审计页说发生过回滚、版本链里没有对应快照」这种污染做得到。审计页上的回滚行以版本链逐条取证为准。
- **`from_status` 取自回滚前的静读取**：静读取与回滚事务之间有并发写窗口（窗口内另一写改了状态时，事件记的是读到的值）。回滚是 admin 裁决级操作，不为它扩 store 契约的返回形态。
- **REST 回滚端点仍不拦「已应用的提案行回到在途」**（批 N 十三级 R-13-12 的沿账，前端已堵）。
- **回滚仍不重嵌向量**（沿账）。
- 不加「恢复」的独立 kind；payload 不带 diff；events 分级保留的缺省白名单不加这个 kind（同其余审计 kind，默认永久）。
- `memory` 域在目录里的标题「提案与反馈」存量不准（到期 / 确认两类也在该域）——不动。

## 四、验收口径（读数收口时填在 §六）

1. **领域层**（lingtai-memory 集成）：`lt.rollback` 后按 kind 取事件恰一条——actor = 调用方原值，payload 恰四键且值正确（归档行恢复：`from_status = "archived"`、`to_status = "active"`、`version_no` = 目标版本）；回滚失败（版本不存在）不落事件；回滚前后 `last_accessed_at` 不变。回到待审 / 归档态快照的去激活方向同样落事件（`to_status` 为 `pending` / `archived`），三次回滚前后 `memories.approved` / `memories.invalidated` 的条数不变；两后端矩阵（SQLite + PG）同形。
2. **REST 面**（lingtai-server 集成，鉴权关闭形态）：`GET /api/audit?kind=memories.rolled_back` 返回该事件且 payload 四键全量；`GET /api/events` 返回该事件且 payload 只有 `memory_id`（`version_no` / `from_status` / `to_status` 不出路由面）；`GET /api/events/kinds` 含该 kind（`domain = "memories"`，两语标题非空）；`/api/audit` 的 `kinds` 回显含该 kind。
3. **Webhook**（lingtai-server 集成）：`memories.*` 通配订阅在下一轮投递收到该事件，信封 `kind` 与 payload 四键都是原始值。
4. **MCP**（单元）：`is_supply_relevant_kind("memories.rolled_back")` 为真；`event_memory_ids` 对该 payload 提出那一枚 `memory_id`。
5. **前端**（浏览器级，控制台套件，两语）：审计页按该类型筛选后，类型列是本地化标题、摘要以记忆的短 id 开头并显示版本号与「禁用 → 启用」/「Archived → Active」；状态名认不得的线值回落原样（把载荷里的 `from_status` 改写成 `constructor` 再查，摘要显示线值本身、不出函数源码）。
6. **变异**：每条 killed，且失败项里有它的目标断言或目标用例。
7. **门**：全量门、浏览器级全套、accept-m3。

## 五、对标（产品事实未取一手文档的标「推断」）

| 维度 | 业界成熟做法 | 本仓现状（基线） | 本批 |
|---|---|---|---|
| 管理动作留痕 | GitHub Audit Log / GitLab Audit Events 把恢复、撤销一类管理动作逐条记进审计流；动作名的时态各家不统一，没有可照搬的命名惯例（推断——未取一手文档核对具体事件名） | 回滚只进版本链，审计页 / 事件流 / webhook 都没有 | `memories.rolled_back`（沿仓内 `<域>.<过去分词>` 的既有风格），进全部六个消费面 |
| 恢复是否独立事件 | Confluence / Notion 的「恢复到某版本」是独立的审计动作，与普通编辑区分，payload 带版本号（推断） | 无事件 | 独立 kind；`version_no` + 状态前后值 |
| 与「批准」的关系 | 内容平台的恢复不计入「新发布」计数（推断） | 回滚恢复后 `memories.approved` 缺失，stats 看不到 | 只落新 kind，不补 approved / invalidated |
| 订阅面 | Stripe / Slack Events：平台只按事件类型投递，按 payload 字段过滤在接收方（推断） | MCP 通知只认四类 | 五类；提取面与投影键不动——订阅方按 `from_status` 自滤正是这一路 |
| 审计写的失败语义 | 两种都有：同事务强一致（同事务审计表 / transactional outbox）或旁路尽力而为（SaaS 审计流）；pgaudit 写的是服务端日志，不是同事务的例子 | 领域层旁路、失败仅 warn；版本链在事务内 | 不变；规格 §三 写明崩溃窗口 |
| 审计流谁能写 | GitHub / GitLab 的审计流普通用户写不进去，只由系统写（推断） | events 表对 writer 开放——`POST /api/capture` 不校验非 transcript 事件的 kind | 没补：存量缺口，本批把它引到了更宽的面，记 §七 首位 |

## 六、门与审查链
代码尖端 `0c885423`（基线 main `0789538d`，7 笔提交）；三道门在分支尖端 `71e5a3e2` 上跑——其后只多文档提交，没有用例读取 `docs/`。文中的提交号都是本批分支上的号。
### 门
（门只在分支尖端跑一遍；合并之后不重跑——合并是快进、合并树与分支尖端同树即采纳，仓库主人 2026-12-22 的指示。）
- 全量门（`scripts/test-all.sh`）：ALL PASS，2525 / 0 / 102（533 秒；四段 513 + 19 + 0 + 1）。起跑瞬间宿主 load1 读数 6.09；测试目标数 101 → 102，较上一校准（2517）净增 8 例——lingtai-memory 新测试目标 `tests/rollback_audit.rs` 三例（四键与 actor、回滚失败不落且回滚前的读不触访问时刻、回到待审 / 归档态快照不补落状态事件）、`tests/pg_facade.rs` 的双后端矩阵用例 `rollback_event_shape_is_equivalent_across_backends`、lingtai-server 集成用例 `rollback_event_reaches_audit_events_route_and_kind_catalog` 与 `rollback_event_is_delivered_with_full_payload`、lingtai-mcp 单元用例 `rolled_back_is_supply_relevant_and_yields_its_memory_id`、`static_ui` 守卫 `audit_rollback_brief_follows_the_rolled_back_kind`。五条 skip-warn 与上一校准逐条相同（宿主无 pg_dump / pg_restore、rerank 真端点未配等——都不是「PG 测试 DSN 未设置」，PG 臂都在跑）。起跑时脚本报的两条告警如实记：宿主 load1 高于 4（采样到的负载来自 fseventsd 与系统的存储管理扫描，不是别的全量——两路测试库 busy=0、守卫锁 0）、`lingtai%` 库上有 5 条外部连接（别的工具在别的库上的空闲连接，不动）；全程无假红。
- 浏览器级全套（两形态三套件，`--build`）：841 / 841（253 秒；源码树形态·页面套件 197、源码树形态·OAuth 授权流套件 59、源码树形态·管理控制台套件 164、发布形态替身·沙箱自检 1、发布形态替身·页面套件 197、发布形态替身·OAuth 授权流套件 59、发布形态替身·管理控制台套件 164）（起跑瞬间宿主 load1 读数 6.72）。改过 `static/`，源码树形态与发布形态替身各跑一遍。
- accept-m3：ALL PASS；有一处按脚本设计的 SKIP——宿主无 pg_dump / pg_restore，PG 段的快照与灾备冒烟断言跳过（脚本启动时已核对 warn，不算失败；psql 由脚本自动落容器垫片）；其余全过——段 A（sqlite 核心链）、段 B（PG 核心链，独立库 `lingtai_accept_<pid>`、收尾已清）、段 C（两后端等价抽检：4 条逐字段一致、scope 集合与 transcript 通道 session_id 集合一致）。它打的是 REST + MCP 握手 + PG serve 端到端 + 灾备冒烟——不打前端；本批没有新端点、没有 DTO 扩形，回滚端点多落一条事件。
- cargo 侧：新用例八例落在五处——领域层 `lingtai-memory --test rollback_audit` 3 passed（新测试目标）、双后端矩阵 `--test pg_facade` 的 `rollback_event_shape_is_equivalent_across_backends` 1 passed（SQLite 与 PG 两臂）、`lingtai-server --test serve` 105 passed、`--test webhooks` 11 passed、`lingtai-mcp --lib` 70 passed；`static_ui` 守卫 44 passed；fmt、clippy 全绿。
### TDD
- 红证据（用例先行，在只加了常量声明、行为未改的实现上跑）：
  - 领域层 `rollback_audit` 两条：`rollback_emits_one_rolled_back_event_with_four_keys` 红「回滚恰落一条事件（实得 0）left: 0 / right: 1」（`rollback_audit.rs:54`，`red-2-memory.out`）；`failed_rollback_leaves_no_event_and_the_prior_read_spares_recency` 红在末尾的事件计数（同文件）。
  - REST 四面 `rollback_event_reaches_audit_events_route_and_kind_catalog` 红「回滚 kind 在审计白名单里（不是 400）left: 400 / right: 200」（`serve.rs:7165`，`red-2-serve.out`）。
  - Webhook `rollback_event_is_delivered_with_full_payload` 红「订阅之后的回滚事件恰一条 left: 0 / right: 1」（`webhooks.rs:798`，`red-1-webhooks.out`）。
  - MCP 单元 `rolled_back_is_supply_relevant_and_yields_its_memory_id` 红 `assertion failed: is_supply_relevant_kind(EVENT_MEMORIES_ROLLED_BACK)`（`lib_tests.rs:22`，`red-1-mcp.out`）。
  - 浏览器级断言先行（服务端已改、前端未改）：控制台套件 **161 / 163**（`ui-console-red-1.out`；当时新段 4 条）——两条摘要断言红在通用 JSON 截断上（摘要显示 `{"from_status":"archived","memory_id":"01ma…`）；两条类型列断言在旧前端上绿（类型标题由 `/api/events/kinds` 目录驱动、不依赖前端改动），判别力由服务端变异 `S-M9` / `S-M15` 给。终审修复给新段加了防御断言，套件 163 → 164。
- **没有落盘的红证据（如实记，R-14-11）**：静态守卫 `audit_rollback_brief_follows_the_rolled_back_kind` 写在实现之后（随控制者自查一笔）——判别力由变异 `S-M12` / `F-M8` 给；整分支终审之后补的三条同样写在实现已在之后——去激活方向的领域层用例 `rollback_toward_pending_and_archived_snapshots_emits_no_status_events`（`S-M13`）、双后端矩阵用例 `rollback_event_shape_is_equivalent_across_backends`（`S-M17`——只动 PG 侧的一条，杀在它的 PG 臂；`S-M13` 的 `pgmem` 判据红在同一用例的 SQLite 臂）、控制台套件的防御断言「状态名认不得的线值回落原样」（`F-M9` / `F-M10`——两条变异各自只被它杀）。
- 实现之后订正的夹具（实现不动）：版本链的 v1 是建行时那一行——REST 与浏览器级夹具里归档前的 active 行是 v2，回滚目标从 /1 改 /2（`green-1-serve.out` 的读数 `to_status: "pending"` 是夹具错、实现如实回滚到了 pending 快照）；领域层用例按调用方取第二条事件（`list_events_by_kind` 新在前，不按下标）。首轮的两处夹具笔误（`Event` 的类型路径、serve.rs 的 GET 辅助函数名）是编译红，如实记。
- 静态守卫抓到的一处：中文文案初版「回滚到 v{version}」中英混排（`dict_does_not_mix_languages` 红，`static-ui-1.out` 42 / 43）→ 改成详情页恢复确认同款的「回滚到第 {version} 版」。
- 绿（最终形态，含整分支终审修复）：领域层 3 / 3（`fix-final-memory.out`）、双后端矩阵 1 / 1（`fix-final-pgmatrix.out`——SQLite 与 PG 两臂，无 skip-warn）、`serve` 105 / 105、`webhooks` 11 / 11、MCP 单元 70 / 70；浏览器级控制台套件 **164 / 164**、页面套件 **197 / 197**（源码树形态，`ui-console-fix-2.out`、`ui-pages-fix-2.out`——页面套件全绿也是 `statusName()` 提取的回归证据）；`static_ui` 44 / 44。
### 变异核验（终轮：代码尖端 `0c885423`、控制台套件 164 条）
口径同批 N 十一至十三级：点名用例或套件里至少一条断言 FAILED = killed；只有异常红 = ERROR；汇总失败数大于零而取不到失败项 = ERROR（不许静默判存活）。29 条（前端 12、服务端 17）**全部 killed**，每条 killed 的失败项里都有它的目标断言或目标用例（`mut_expect.py` 交叉断言：29 / 29）。

**仪器故障一次（如实记）**：首轮跑到服务端 `S-M7` 之后崩——`S-M8` / `S-M10` 两条多处替换的变异在清单里少写一格，跑批器到那条才抛（干跑只核锚点、不核元组形状）。实现与检出都没动；修跑批器并加装载期形状断言后，基线与服务端 15 条从基线起整批重跑（`mut/base-final-2.out`、`mut/server-final-2.out`、`mut/expect-final-2.out`），前端 12 条沿用首轮读数（`mut/front-final.out`——同一代码尖端、同一检出、一次跑完）；首轮服务端七条的旧读数留在 `mut/run1-server-crash/`，不计。

**定向复审之后补两条取证变异**（清单加两条、实现不动；同一代码尖端上重读基线后补跑，判决累计到前 15 条之后——`mut/base-final-3.out`、`mut/server-final-3.out`、`mut/expect-final-3.out`）：
- `S-M14`（回滚失败也落事件——吞掉 store 的错误）的杀点是 `rollback_audit.rs:108` 的 `unwrap_err()`（失败没透传的那一半；读数「called `Result::unwrap_err()` on an `Ok` value」），终审 M-6(a) 点名的「回滚失败不落事件」那条断言在它下面没执行到。`S-M16`（回滚失败也落事件、仍返回错误）补上——杀点落在 `rollback_audit.rs:113`「回滚失败不落事件」。
- `S-M13`（领域层变异、两臂同动）的 `pgmem` 判据红在矩阵用例的 **SQLite 臂**（`pg_facade.rs:2049`「[sqlite] v1 的 payload 四键」——SQLite 臂在前、首败即停，PG 臂在变异下没跑）。`S-M17`（只动 PG 侧的回滚：写回的状态恒为 active）补上——杀点落在 **PG 臂**（`pg_facade.rs:2028`「[pg] 末态是归档态快照」，输出里没有 `[sqlite]` 失败）：矩阵用例的 PG 臂确实执行、且有判别力。

| 变异 | 改动 | 判决 | 杀点（目标断言） |
|---|---|---|---|
| `F-M1` | 审计页回滚摘要分支摘掉（落回通用 JSON 截断） | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」｜审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」；`static_ui` 守卫同时红 |
| `F-M2` | 回滚摘要不带版本号 | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」｜审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」 |
| `F-M3` | 回滚摘要的状态名不翻译（直接用线值） | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」｜审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」；`static_ui` 守卫同时红 |
| `F-M4` | 共享状态名的「禁用」文案错成「待审」 | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」｜审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」；页面套件同时红 |
| `F-M5` | 前端判回滚事件的 kind 线值写错 | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」｜审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」；`static_ui` 守卫同时红 |
| `F-M6` | 中文字典摘掉回滚摘要键 | **killed** | 审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」；`static_ui` 守卫同时红 |
| `F-M7` | 英文字典的回滚摘要不带版本号与箭头 | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」 |
| `F-M8` | 详情页留回一份局部状态名映射 | **killed** | audit_rollback_brief_follows_the_rolled_back_kind |
| `F-M9` | 状态名认不得的值回落空串（不回落线值） | **killed** | 审计摘要：状态名认不得的线值回落原样——改写成 constructor 的 from_status 显示线值本身，不出函数源码 |
| `F-M10` | 状态名改回对象字面量查表（原型链上的键不回落） | **killed** | 审计摘要：状态名认不得的线值回落原样——改写成 constructor 的 from_status 显示线值本身，不出函数源码 |
| `F-M11` | 回滚摘要不带记忆的短 id | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」｜审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」 |
| `F-M12` | 短 id 不截断（取全长） | **killed** | 审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」｜审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」 |
| `S-M1` | 回滚不落事件 | **killed** | failed_rollback_leaves_no_event_and_the_prior_read_spares_recency｜rollback_emits_one_rolled_back_event_with_four_keys｜rollback_event_is_delivered_with_full_payload｜rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M2` | 回滚事件 payload 摘 from_status | **killed** | rollback_emits_one_rolled_back_event_with_four_keys｜rollback_event_is_delivered_with_full_payload｜rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M3` | 回滚事件 payload 的 version_no 写死 0 | **killed** | rollback_emits_one_rolled_back_event_with_four_keys｜rollback_event_is_delivered_with_full_payload｜rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M4` | from_status 写死 archived（不取回滚前的实时状态） | **killed** | rollback_emits_one_rolled_back_event_with_four_keys |
| `S-M5` | to_status 取回滚前的状态 | **killed** | rollback_emits_one_rolled_back_event_with_four_keys｜rollback_event_is_delivered_with_full_payload｜rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M6` | 回滚事件的 actor 写死 | **killed** | rollback_emits_one_rolled_back_event_with_four_keys｜rollback_event_is_delivered_with_full_payload｜rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M7` | 回滚前的读换成会触访问时刻的读 | **killed** | failed_rollback_leaves_no_event_and_the_prior_read_spares_recency |
| `S-M8` | 审计白名单摘掉回滚 kind | **killed** | rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M9` | 种类目录摘掉回滚项 | **killed** | api::kind_catalog::tests::audit_kinds_are_all_in_the_catalog｜rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M10` | 事件路由白名单摘掉回滚 kind | **killed** | rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M11` | MCP 供给相关判定摘掉回滚 kind | **killed** | lib_tests::tests::rolled_back_is_supply_relevant_and_yields_its_memory_id |
| `S-M12` | 事件常量改值 | **killed** | audit_rollback_brief_follows_the_rolled_back_kind｜rollback_event_is_delivered_with_full_payload｜rollback_event_reaches_audit_events_route_and_kind_catalog |
| `S-M13` | to_status 写死 active（去激活方向的回滚也记成 active） | **killed** | rollback_event_shape_is_equivalent_across_backends｜rollback_toward_pending_and_archived_snapshots_emits_no_status_events（`pgmem` 判据红在 SQLite 臂） |
| `S-M14` | 回滚失败也落事件（吞掉 store 的错误） | **killed** | failed_rollback_leaves_no_event_and_the_prior_read_spares_recency（杀点是 `rollback_audit.rs:108` 的 `unwrap_err()`——失败没透传的那一半） |
| `S-M15` | 种类目录的中文标题改字 | **killed** | rollback_event_reaches_audit_events_route_and_kind_catalog｜审计摘要：回滚事件的类型列是「记忆已回滚」 |
| `S-M16` | 回滚失败也落事件、仍返回错误（杀点是「回滚失败不落事件」那条断言） | **killed** | failed_rollback_leaves_no_event_and_the_prior_read_spares_recency（杀点是 `rollback_audit.rs:113`「回滚失败不落事件」） |
| `S-M17` | 只动 PG 侧：回滚写回的状态恒为 active（不取快照的状态） | **killed** | rollback_event_shape_is_equivalent_across_backends（杀点在 PG 臂） |
### 审查链
控制者自查（任务审查之前）读码补审计页回滚摘要的前后端 kind 线值同源守卫（`static_ui` 43 → 44），事件路由注释与三处测试注释里残留的「四类 / 四 kind」计数措辞随动 → `95ed51b4`；任务审查（sonnet，只读）Approved with comments（0 Critical / 0 Important / 3 Minor；另记两处规格措辞与实现的出入，随修复波次订正）→ `0a5b6e63`；整分支终审（opus，只读）Approved with comments（0 Critical / 1 Important〔存量缺口：采集面不校验事件 kind——不在本批修，记 §七 首位〕/ 15 Minor）→ `0c885423`；定向复审（opus，只读）Addressed with residuals——终审 16 条全部处置到位（ADDRESSED 13 / RECORDED 3 / NOT ADDRESSED 0 / DISAGREE 0），修复 diff 没有 Critical / Important，残留 8 条 Minor：六条是记档措辞与指针精度，走纯文档笔 → `71e5a3e2`；两条是变异判别力的落点（`S-M14` 的杀点不在终审点名的那条断言上、`S-M13` 的 `pgmem` 判据证不到 PG 臂），补 `S-M16` / `S-M17` 两条取证变异（见上）。源码零改动——三道门在 `71e5a3e2` 上读（代码同 `0c885423`）。
### 裁定（账本终态滚动；全文在 `.superpowers/sdd/2026-12-22-rollback-audit-event/progress.md`）
- R-14-1：事件 kind 取 `memories.rolled_back`（不放 `memory.` 域）— `memories` 域在目录里归「记忆」，与待审核 / 已批准 / 已失效同为记忆行的治理事件；`memory` 域标题「提案与反馈」存量不准，不借本批改 — 错了的代价：订阅方按 `memories.*` 通配会多收一类（本就是预期面），改名是破坏性变更。
- R-14-2：「恢复」不另开 kind，`from_status == "archived"` 即恢复 — 详情页两个入口打同一端点，业界做法是一个动作 kind + payload 字段 — 错了的代价：要按「恢复」订阅的人得在接收端过滤 payload。
- R-14-3：`from_status` 取回滚前的静读取，不为原子性扩 store 契约 — 契约扩形要动两后端 + views + bridge + 三处 mock；回滚是 admin 裁决级操作，并发窗口极窄；版本链在事务内是原子事实源 — 错了的代价：窗口内的并发写让事件里的 `from_status` 记成读到的值（记 §三）。
- R-14-4：静读取出错则不回滚、错误透传 — 读不出旧行就没有 `from_status`，宁可回滚失败也不落一条残缺的审计事件 — 错了的代价：存储读故障时回滚端点多一个失败面（此时回滚事务本身也大概率失败）。
- R-14-5：状态名映射提成 `common.js` 的 `statusName()`，三处共用 — 存量两份 `STATUS_NAME` 重复，审计页是第三处 — 错了的代价：多动两个前端文件（页面套件 197 / 197 回归兜底）。
- R-14-6：不补落 `memories.approved` / `memories.invalidated` — 回滚恢复不是新批准，stats 的批准 / 失效计数与 dream 观测的 vetoed 口径不被污染 — 错了的代价：按 approved 事件对账「当前 active 行数」的订阅方会对不上（版本链与新 kind 可对账）。
- R-14-7：测试目标 +1（新文件 `crates/lingtai-memory/tests/rollback_audit.rs`）— 回滚事件不属于 proposals.rs 的「门面提案族」，sqlite_facade.rs 是交接单用例 — 错了的代价：全量门的测试目标数 101 → 102，文档校准句随动。
- R-14-8：`APPLIED_KINDS` 两枚存量线值的同源守卫不在本批补 — 那是存量代码、本批没动；本批的守卫只钉新加的 `ROLLBACK_KIND` — 错了的代价：两枚线值漂移要等下一批才被静态守卫抓到（在那之前由控制台套件的应用事件摘要断言兜底）；记 §七。
- R-14-9：门只在分支尖端跑一遍，合并点不重跑 — 仓库主人的明确指示（同一时间只有这一条批次分支在开工，合并之后树与分支尖端相同）— 错了的代价：无（树不同时先告诉仓库主人再跑）。
- R-14-10：采集面不校验事件 kind（整分支终审 I-1）不在本批修 — 存量缺口，对既有 66 个审计白名单 kind 同样成立，本批只多一个 kind；修法动的是对外契约（要先核存量客户端经采集面写的自定义 kind），单源落点要跨 crate 重排或改在 serve 边界判 — 错了的代价：伪造的回滚行能进审计白名单、`/api/events`、Webhook 投递与 MCP 通知面（审计页上的回滚行以版本链逐条取证为准）；记 §七 首位、§三 边界一条与架构文档已知边界一句。
- R-14-11：四处新断言没有落盘的红证据，如实记 — 第三条领域层用例、双后端矩阵用例、静态守卫与浏览器级防御断言都写在实现已在之后；判别力由变异给（`S-M13`、`S-M17`、`S-M12` / `F-M8`、`F-M9` / `F-M10`）— 错了的代价：这四处只有「被杀」的读数、没有「先红」的读数。
- R-14-12：定向复审的八条 Minor 全收——六条走纯文档笔，不动 `service.rs` / `lib.rs` 的 rustdoc — 按「复审尾项也算改实现」的先例，动源码就要在新尖端重跑变异批与三道门；给指针补文档落点同样闭掉「指针悬空」，且落点句本来就该在板块文档里 — 错了的代价：无（指针指向的句子已在）。
- R-14-13：变异清单补 `S-M16`（回滚失败也落事件、仍返回错误），`S-M14` 保留 — `S-M14` 的杀点是 `unwrap_err()`（失败没透传的那一半），终审 M-6(a) 点名的「回滚失败不落事件」那条断言的判别力由 `S-M16` 给；同一代码尖端上重读基线后补跑、判决累计，不整批重跑 — 错了的代价：无（实现与检出都没动，前 27 条的读数仍在最终形态上）。
- R-14-14：补 `S-M17`（只动 PG 侧的回滚）给矩阵用例的 PG 臂取证；`S-M13` 的 `pgmem` 判据如实记为「红在 SQLite 臂」— 领域层变异两臂同动、矩阵用例 SQLite 臂在前且首败即停，PG 臂在它下面没跑 — 错了的代价：无（多一条变异的跑批时间）。
- R-14-15：规格 §五 对标表去掉核不到的具体事件名示例，只留结论并标「推断」— 定向复审指出 `org.member_added` 与「一律过去式」两处存疑；产品事实没把握的写法是标推断而不是举例子 — 错了的代价：对标一行少了具体例子。

### 合入记档（2026-12-22）

- **裁定**：仓库主人 2026-12-22 在合并确认点回「继续」——按先例是放行合并、不推送。合并前复核（原始 git 命令）：`merge-base main rollback-audit-event` == `0789538d9`（基线——main 自本批收口以来没有前进）、主工作区在 main 且干净、本批 11 笔里没有合并提交。
- **合并**：`git merge --ff-only rollback-audit-event`（快进，没有合并提交）——main `0789538d` → `35ebbcc96`（合并点，就是快进带入 main 的最后一笔——收口提交），合并树 `90659cd6c3cd0e2c3a5298d99b347e43f9bcf764` 与分支尖端同树（`cat-file` 核过）。其后只多本记档这一笔纯文档提交。
- **合并后没有重跑任何门**（R-14-9——仓库主人的指示：门只在分支尖端跑一遍）：合并带入的树就是分支尖端的树；三道门在分支尖端 `71e5a3e2` 上读，其后两笔（`2d79d058` 文档二、`35ebbcc9` 收口）只动 `docs/` 下 7 个文件与 `CLAUDE.md`，没有任何用例读取——全量门 **2525 / 0 / 102**（533 秒）、浏览器级全套 **841 / 841**（253 秒）、accept-m3 **ALL PASS**（PG 段的快照与灾备冒烟按脚本设计 SKIP）、变异 **29 / 29 killed**（在代码尖端 `0c885423` 上）。
- **未推送**：合并后 main 领先 origin/main 212 笔；推送等仓库主人的指令。
- **过程与清理**：账本终态段已滚动进上面的裁定清单；本批的工作树、两份缓存与控制目录的清理清单在 `/tmp/lt-n14-cleanup.txt`（由仓库主人执行；过程文件已留底归档到主工作区 `.superpowers/archive/lt-tmp-n14-2026-12-22.tar.gz`，不入库）。

## 七、后续账（沿批 N 十三级 §七，未开工）

- **采集面保留服务端自有的事件域**（整分支终审 I-1，本批引宽的存量缺口）：`POST /api/capture` 对非 transcript 的事件不校验 kind，writer 能以 `memories.rolled_back` 等服务端自有 kind 写伪造行——进审计白名单、`/api/events` 与 MCP 通知面。修法候选：`capture_event` 对非 transcript 的 kind 拒绝服务端自有域前缀（单源取种类目录的域表，不手抄清单——域表现在 serve 的 `kind_catalog.rs`，而采集入口在 lingtai-mcp，单源要挪位或另立）+ 一条红绿用例 + 架构文档「已知边界」一句；要先核存量客户端经采集面写的自定义事件用什么 kind（契约收紧）。建议下一批首位。
- 回滚的前置条件与服务端守卫：REST 回滚端点不拦已应用提案（批 N 十三级第 5 条）。
- 回滚不重嵌向量（同上第 4 条）——本批不改内容字段的索引语义。
- `from_status` 的并发窗口与事务前的静读取——两条路并列（整分支终审 A-1；定向复审指出此前只列了一条）：
  - 契约扩形：让 store 的 `rollback_memory` 带回旧行（两后端 + views + bridge + mock 随动）——只关并发窗口，事件仍在提交之后写；顺带把 REST 回滚路径对同一行的三次读（判权预取 / 事务前静读取 / 事务内取行）压回两次。
  - 零契约改法：回滚成功后用既有窄视图 `store.compliance().list_versions(id)` 取链尾那一行——事务内 `snapshot_old_version` 落的快照（reason `rollback to version {n}`）记的就是事务里的真实前态（PG 侧在 `SELECT … FOR UPDATE` 之后取、SQLite 侧在单写者互斥里），不受「静读取与事务之间的并发写」影响，也不给回滚端点加事务前的失败面。代价：读整条链（快照含正文，长链时是整链的 I/O——admin 频次下可接受，但不是更便宜）；残余窗口是「回滚提交后到读链之间插进同一记忆的并发回滚」（链尾是对方的前态）；读链失败时事件只能带 `from_status: null` 或跳过，而不是拒绝操作。两条路都不原子。
- 回滚与事件同一事务（关崩溃窗口）：让 store 在事务内 INSERT events——仓里有先例（`memory.due` / `memory.ack` 的 `sqlite/triggers.rs` 与 `pg/triggers.rs`、`user.purged` 的 `compliance.rs`）；它改的是「审计旁路、失败仅告警」的既有姿态，要一并裁。
- 事件流对账：`/api/events` 与订阅方看不到版本链，崩溃窗口里丢的事件没有找回路径；候选是 events 表的自审计（定时比对版本链里的回滚快照与 `memories.rolled_back` 的条数）或上一条。
- 审计页前端 `APPLIED_KINDS` 的两枚存量线值（`memory.edit_applied` / `memory.deprecate_applied`）没有与服务端常量同源的静态守卫——本批只给新 `ROLLBACK_KIND` 配了；补面候选（任务审查 M3）。
