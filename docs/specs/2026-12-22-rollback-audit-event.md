# 批 N 十四级：回滚落审计事件（rollback-audit-event）

> 状态：在飞（2026-12-22 开工；基线 main `0789538d`；分支 `rollback-audit-event`；实施计划 `docs/superpowers/plans/2026-12-22-rollback-audit-event.md`；账本 `.superpowers/sdd/2026-12-22-rollback-audit-event/progress.md` 不入库）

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
8. **前端**：审计页摘要给回滚类型加一个特化分支——「回滚到第 {version} 版：{from} → {to}」（状态名用详情页 / 审核页同一套文案：启用 / 待审 / 矛盾 / 禁用）。第三处要用状态名映射，把 `STATUS_NAME` 提成 `common.js` 的 `statusName(status)`，三处共用（存量两份重复一并收掉）；四个枚举之外的状态值回落线值，缺值（快照没有 `status`——版本快照序列化自行、走不到的防御路径）回落空串（原版此处回落 `undefined`，文案里露出模板占位）。
9. **文案键两语各一键**：`audit.brief.rollback`（zh「回滚到第 {version} 版：{from} → {to}」——沿详情页恢复确认的「第 N 版」措辞，中文字典不得中英混排；en `Rolled back to v{version}: {from} → {to}`）；状态名用既有的 `mem.status.*` 四键，不新增。

## 三、边界

- **回滚与事件不在同一事务**：事件在回滚事务提交之后写；两步之间进程崩溃 = 回滚已持久、事件缺。兜底是版本链——事务内落的 `rollback to version {n}` 快照（带 actor 与时间）是原子事实源。
- **`from_status` 取自回滚前的静读取**：静读取与回滚事务之间有并发写窗口（窗口内另一写改了状态时，事件记的是读到的值）。回滚是 admin 裁决级操作，不为它扩 store 契约的返回形态。
- **REST 回滚端点仍不拦「已应用的提案行回到在途」**（批 N 十三级 R-13-12 的沿账，前端已堵）。
- **回滚仍不重嵌向量**（沿账）。
- 不加「恢复」的独立 kind；payload 不带 diff；events 分级保留的缺省白名单不加这个 kind（同其余审计 kind，默认永久）。
- `memory` 域在目录里的标题「提案与反馈」存量不准（到期 / 确认两类也在该域）——不动。

## 四、验收口径（读数收口时填在 §六）

1. **领域层**（lingtai-memory 集成）：`lt.rollback` 后按 kind 取事件恰一条——actor = 调用方原值，payload 恰四键且值正确（归档行恢复：`from_status = "archived"`、`to_status = "active"`、`version_no` = 目标版本）；回滚失败（版本不存在）不落事件；回滚前后 `last_accessed_at` 不变。
2. **REST 面**（lingtai-server 集成，鉴权关闭形态）：`GET /api/audit?kind=memories.rolled_back` 返回该事件且 payload 四键全量；`GET /api/events` 返回该事件且 payload 只有 `memory_id`（`version_no` / `from_status` / `to_status` 不出路由面）；`GET /api/events/kinds` 含该 kind（`domain = "memories"`，两语标题非空）；`/api/audit` 的 `kinds` 回显含该 kind。
3. **Webhook**（lingtai-server 集成）：`memories.*` 通配订阅在下一轮投递收到该事件，信封 `kind` 与 payload 四键都是原始值。
4. **MCP**（单元）：`is_supply_relevant_kind("memories.rolled_back")` 为真；`event_memory_ids` 对该 payload 提出那一枚 `memory_id`。
5. **前端**（浏览器级，控制台套件，两语）：审计页按该类型筛选后，类型列是本地化标题、摘要显示版本号与「禁用 → 启用」/「Archived → Active」。
6. **变异**：每条 killed，且失败项里有它的目标断言或目标用例。
7. **门**：全量门、浏览器级全套、accept-m3。

## 五、对标（产品事实未取一手文档的标「推断」）

| 维度 | 业界成熟做法 | 本仓现状（基线） | 本批 |
|---|---|---|---|
| 管理动作留痕 | GitHub Audit Log / GitLab Audit Events 把恢复、撤销一类管理动作逐条记进审计流，事件名是「对象.过去分词」（推断） | 回滚只进版本链，审计页 / 事件流 / webhook 都没有 | `memories.rolled_back`，进全部六个消费面 |
| 恢复是否独立事件 | Confluence / Notion 的「恢复到某版本」是独立的审计动作，与普通编辑区分，payload 带版本号（推断） | 无事件 | 独立 kind；`version_no` + 状态前后值 |
| 与「批准」的关系 | 内容平台的恢复不计入「新发布」计数（推断） | 回滚恢复后 `memories.approved` 缺失，stats 看不到 | 只落新 kind，不补 approved / invalidated |
| 订阅面 | Stripe / Slack Events：按事件类型订阅，按 payload 字段过滤 | MCP 通知只认四类 | 五类；提取面与投影键不动 |
| 审计写的失败语义 | 两种都有：同事务强一致（pgaudit 类）或旁路尽力而为（SaaS 审计流） | 领域层旁路、失败仅 warn；版本链在事务内 | 不变；规格 §三 写明崩溃窗口 |

## 六、门与审查链

（在飞——收口时填。）

## 七、后续账（沿批 N 十三级 §七，未开工）

- 回滚的前置条件与服务端守卫：REST 回滚端点不拦已应用提案（第 5 条）。
- 回滚不重嵌向量（第 4 条）——本批不改内容字段的索引语义。
- `from_status` 的并发窗口：要让事件与回滚同一事务，得让 store 的 `rollback_memory` 带回旧版本号或旧状态（契约扩形，两后端 + mock 随动）。
- 审计页前端 `APPLIED_KINDS` 的两枚存量线值（`memory.edit_applied` / `memory.deprecate_applied`）没有与服务端常量同源的静态守卫——本批只给新 `ROLLBACK_KIND` 配了；补面候选（任务审查 M3）。
