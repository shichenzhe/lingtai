# 批 N 二十二级：apply 事务处的「已应用」守卫（apply-applied-guard）

> 状态：已合入本地 main、未推送（2026-12-24 快进合并，合并点 `6a3095c3`——没有合并提交；没有动 store 契约签名 / 迁移 / types / 工具链——按验收分级不跑全量门，受影响 crate 合计 1379 / 0 读自 `dab6a3ed`，合并后没有重跑任何测试，推送尖端上欠的那一次全量在推送前跑，预期 2589 / 107；分支 `apply-applied-guard`，基线 main `cfb60ec4`）
> 主题：提案被批准时，store 的 apply 事务只认一个条件——提案行此刻是 `pending`。「这条提案已经应用过」的事实源不在状态列上，在版本链里（apply 事务归档提案行时落的那条保留 reason 快照），而 apply 事务自己不读它。批 N 二十一级堵住回滚之后新的存量不再产生，但在那之前经 REST 回到在途的已应用提案行仍在底账里：它们带着原指针重新满足「在途提案」，再被批准一次就把同一次改写落到目标行上第二遍（edit 把提案内容再覆盖一次目标——其间目标上的后续修改被悄悄撤掉；deprecate 把目标再置一次 conflict）。本批在两个后端的 apply 事务里、任何写入之前加一句判定：提案行的版本链上有应用快照 → `IllegalTransition`（422），提案行、目标行与两条版本链都不动；详情页对这类行不出「批准启用」、头部标「已应用」终局。不改契约签名、不加锁。
> 来源：批 N 二十一级 §七-1（`docs/specs/2026-12-23-rollback-precondition.md`，Ruling R-21-12）——合并确认点上点名为下一批。单批无姊妹。

## 一、事实（落笔前逐一核过；行号取自基线 main `cfb60ec4`）

1. **批准入口三个，汇到同一点**：REST 单条 `POST /api/memories/{id}/status`（handler `crates/lingtai-server/src/api/memories.rs:569-607`）、REST 批量 `POST /api/memories/status-batch`（`:497-567`）、自动审 `Lingtai::review_proposal`（`crates/lingtai-memory/src/facade.rs:347-422`——对象恒为同调用内刚出生的提案行）。三者都走服务层 `MemoryService::set_status_with_expectation` 的 apply 分支（`crates/lingtai-memory/src/service.rs:242-282`：`status == Active` × 行 `pending` × `proposal_approval_of` → `apply_memory_proposal`，事务提交之后才落 applied 审计事件、同步索引、重嵌）。MCP 与 CLI 没有批准入口（`git grep -n "set_status\|status-batch" -- crates/lingtai-mcp/src crates/lingtai-cli/src` 只中一行注释，`crates/lingtai-mcp/src/lib.rs:428`）。
2. **apply 事务的现次序**（两后端同序；PG `crates/lingtai-store/src/pg/memories.rs:717-872`，SQLite `crates/lingtai-store/src/sqlite/memories.rs:699-824`）：读提案行（缺失 → `NotFound`；PG `:730` 是无锁的 `fetch_memory_tx`）→ 非 pending → `IllegalTransition("proposal {id} is not pending (got …)")`（`:735` / `:713`）→ 指针解析（无指针 → `IllegalTransition("memory {id} carries no proposal pointer")`）→ 读目标行 → 同 scope 守卫 → 目标 archived 守卫 → 置顶前置条件（`Stale`）→ 改写目标（`snapshot_old_version(目标)` `:781` / `:815`——PG 在这里才第一次取行锁）→ 提案行归档（`snapshot_old_version(提案行, PROPOSAL_ROW_ARCHIVED)` `:843` / `:808`，再 `UPDATE … WHERE id = … AND status != 'archived'` `:853` / `:817`，0 行 → `IllegalTransition("proposal {id} is not pending (got archived)")` `:863`）→ 读目标 → commit。
3. **「已应用」的事实源与它的读者**：`lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED`（`crates/lingtai-types/src/reasons.rs:41`，值 `"proposal applied"`）。写点 = 上一条的归档快照两处；读者只有回滚事务的终局守卫（`pg/memories.rs:505-509`、`sqlite/memories.rs:514-519`，经 `chain_has_applied_snapshot` `:1210-1222` / `:1099-1109`——`SELECT EXISTS(… FROM memory_versions WHERE memory_id = … AND reason = …)`）。apply 事务不读它。
4. **缺口**：apply 只认 `status = pending`。链上有应用快照而状态列是 `pending` 的行（批 N 二十一级落地前经 REST 回滚复活的存量）照常被批准。
5. **新的存量不再产生**：回滚终局守卫之后，已应用行离开归档态只剩直改库——状态转移矩阵拒一切 `Archived → X`（`crates/lingtai-types/src/model.rs:78-85`），通用状态路径拒绝调用方带保留 reason（`service.rs:293-295`），版本链只随 purge 删除（`crates/lingtai-store/src/purge_ir.rs:40`）。存量检测口径与两条 SQL 见批 N 二十一级 §七-1（2026-12-23 两个共享 PG 测试库各 0 行）。
6. **前端**：详情页 `crates/lingtai-server/static/js/memory-detail.js:178` 的 `applied` 只在 `status === "archived"` 时算（`:179` 据此定恢复入口、`:207` 出卡片说明、`:219` + `:365-368` 定哪些版本出「回滚到此版」）；`:198` 对一切 `pending` 行出「批准启用」；`:328-342` `proposalHeadTags` / `proposalApplied`（空链判不出 → `null`）。审核页 `crates/lingtai-server/static/js/review.js:118` 行内批准、`:292-323` 单条（422 走通用错误横幅）、`:453-472` 批量（`stale` 单独提示，其余失败进 `rev.batch.fail`，带首条 `error` 文案）。审核页与列表 DTO 都没有版本链数据。共用件 `common.js:73` `isLiveProposal`、`:78` `PROPOSAL_APPLIED_REASON`、`:92-101` `proposalEndTag`。
7. **错误映射与批量面的 code**：`crates/lingtai-server/src/api/mod.rs:382` `IllegalTransition` → 422；批量面 `batch_failure`（`api/memories.rs:483-492`）已把它映射成 `code: "illegal_transition"`。
8. **回滚守卫的文案**：`applied_proposal_final_msg`（`sqlite/memories.rs:1066-1072`，`pub(crate)` 供 PG 复用）——`proposal {id} was already applied: it is final and cannot be rolled back to a non-archived state (undo on the target row's version chain; a new change needs a new proposal)`。
9. **既有用例**：直接调 `apply_memory_proposal` 的 store 用例 = `dual_tests/memories.rs` 5 个、`dual_tests/pinned.rs` 2 个、`dual_tests/rollback_guard.rs` 2 个、`sqlite/tests/handoffs_proposals.rs` 4 个。并发双发批准没有用例——唯一的并发用例是双提案（`dual_tests/memories.rs:783`，PG 单臂 `pg_only()`）；夹具辅助在 `crates/lingtai-store/src/test_support.rs`（`harness()` `:35`、`pg_only()` `:73`、`patch_of()` `:160`）。
10. **浏览器套件**：`scripts/ui-verify/suite-pages.cjs:135` 的 `run(sql)` 可直插 SQLite 库；已应用的页面断言在 `:596-732`（8c / 8e 段）。
11. **文案键**：`crates/lingtai-server/static/js/i18n.js`——`mem.versions.final.note` `:344` / `:1395`，`rev.proposal.applied.*` `:439-441` / `:1490-1492`（zh / en）。
12. **要随动的文档句**：`docs/architecture.md:1470`（「Two guards run inside that transaction before anything is written」与其后的拒绝形态清单）与 `docs/architecture.zh-CN.md:1388`（「该事务在落任何写入之前有两道守卫」）；归档行条目里的「已应用」定义 `docs/architecture.md:1638` / `architecture.zh-CN.md:1554`；`docs/api.md:91` / `:112` / `:120` 与 `docs/api.zh-CN.md` 同三处；`docs/frozen-contracts.md:57` / `frozen-contracts.zh-CN.md:50`；`CLAUDE.md:67`。

## 二、设计

零 schema、零契约签名改动、零新依赖；两个实现各加一处判定与一个文案函数；详情页四处判定与一个 i18n 键。

1. **守卫**（两后端 `apply_memory_proposal` 同序，插在指针解析之后、读目标行之前）：

   ```rust
   // 已应用守卫：链上有应用快照的提案行是终局，不再被批准——「已应用」的事实源在版本链
   //（apply 事务归档提案行时落的保留 reason 快照），状态列回到 pending 不改这个事实
   if chain_has_applied_snapshot(&mut tx, proposal_id).await? {
       return Err(CoreError::IllegalTransition(applied_proposal_reapply_msg(proposal_id)).into());
   }
   ```

   读者复用回滚守卫的 `chain_has_applied_snapshot`（它是 apply 事务自己写的那条快照的读者）。位置的四条理由：
   - 与「非 pending」「无指针」同属提案行自检，先于目标行的一切判定；
   - 在任何写入之前——判负时目标行、提案行与两条版本链都不动，事务随早退回滚；
   - 归档步的 `snapshot_old_version(提案行, PROPOSAL_ROW_ARCHIVED)` 会先落一条应用快照，判定必须在它之前；
   - 不新增锁、不改取锁次序——提案行的行锁仍在归档步取。无锁为什么够：`READ COMMITTED` 下判定只见已提交的数据；判过之后能让链上多出应用快照的只有另一个 apply 事务，它同时把提案行归档，本事务在归档步的条件 UPDATE 必是 0 行——既有的「is not pending (got archived)」；没过判定就撞上它提交的后到事务，则在 pending 检查或判定处被拦（pending 检查那一处答的是归档步的同一句，判定那一处是守卫文案）。SQLite 由单连接互斥天然串行。
2. **文案**：`proposal {id} was already applied: it is final and cannot be applied again (undo on the target row's version chain; a new change needs a new proposal)`——与回滚守卫的文案同族（同一标记 `was already applied`、同一去处），落在 `applied_proposal_final_msg` 旁，`pub(crate)` 供 PG 复用。协议层英文是稳定契约，不做本地化。
3. **拒绝优先级**：提案缺失 404 → 非 pending → 无指针 → **已应用（本批新增）** → 目标缺失 404 → 跨 scope → 目标 archived → 置顶前置条件 409。相对既有形态只多「链上有应用快照的 pending 行」这一种组合的应答。
4. **错误类与入口呈现**：`IllegalTransition`——单条 422、批量 `code: "illegal_transition"`，与回滚守卫、状态面拒绝 `archived → active` 同类（终态上的转移，重读后重试也不会成功，所以不是 409）。自动审的 Err 臂不动（对象是刚出生的行，链上没有快照，够不到守卫）。
5. **详情页**（`memory-detail.js`）：
   - `applied` 改成「带指针 × 链上有应用快照」，不再要求当前是归档态；空链仍判不出（`null`，按未应用走，服务端守卫兜底）。
   - 「批准启用」= `pending` 且 `!applied`。
   - 头部标注：`pending` 且已应用 → 「已应用」终态标注（过去时的 tooltip 与撤销去处），不出「⚠ 提案」与「目标已置顶」。
   - 版本链：已应用的行不出会离开归档态的「回滚到此版」（与服务端终局守卫同口径），归档态快照照常；卡片说明对已应用的行都出——`pending` 的那一种换新键 `mem.versions.revived.note`（点明不能再批准、可在审核队列里禁用、撤销去处）。
   - 「恢复」入口不变（只在归档态）。
6. **审核页不动**：行内「批准」与批量照旧可发，由服务端答 422——单条是错误横幅里的服务端文案，批量进 `rev.batch.fail`（沿批 N 二十一级 R-21-12：列表 DTO 没有版本链数据）。
7. **出路**：这类行在审核页驳回（通用路径 `pending → archived`）即回到归档态，此后读作「已应用」终局。

## 三、边界

- 不动：store 契约签名、两座 bridge、三个替身、迁移、DTO、CLI、MCP、批量面的 code 表。
- 不加锁、不改取锁次序。
- 不做：审核页对这类行不出按钮或从批量里剔除（要列表 DTO 带位——记 §七）；存量清理或迁移（检测 SQL 沿批 N 二十一级 §七-1）；批 N 二十一级 §七-8（批准面对提案行自身内容的版本前置条件）。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

- **store**（新文件 `dual_tests/apply_applied_guard.rs`，双后端矩阵）：
  1. 复活的 edit 提案再被批准 → `IllegalTransition`，带新文案；提案行、提案链、目标行、目标链都不动；
  2. deprecate 同理；带置顶期望键的调用同样被拒；
  3. 链上没有应用快照的 pending 提案照常应用——驳回后恢复的那一种（链上有归档快照、没有保留 reason）；
  4. 优先级：已归档的已应用行仍是「is not pending (got archived)」；不带指针的行仍是「carries no proposal pointer」；目标侧三道检查（目标 archived / 跨 scope / 目标缺失）之前的复活行答的都是守卫文案（终审处置，Minor-1）；
  5. 出路：复活的行可经通用路径归档，归档后读作已应用；
  6. PG 单臂：并发双发批准恰一胜一败，败者是「is not pending (got archived)」，目标链只多出一条快照（应用前的目标行）、提案链恰一条应用快照（批前保证，此前没有用例）。交错是结构性的：另一会话扣住目标行（两个事务过完判定后的第一个取锁点），等两个事务都排到行锁上再放锁，败者必在归档步判负；不扣的话败者的落点有三处（早退的 pending 检查 / 判定 / 归档步）、文案两种（终审 Important-1）。
- **memory**：服务层对复活的提案批准 → 同一错误，不落 `memory.edit_applied` / `deprecate_applied`。
- **server**：单条 422 + 文案；批量面该条 `code: "illegal_transition"`、其余照常、整体 200；驳回出路 200。`static_ui.rs` 的源码标记守卫与 locales 键集守卫随动。
- **浏览器级**：页面套件加一段——复活的提案行在详情页不出「批准启用」、头部是「已应用」、卡片带新说明、非归档快照不出回滚；同页在途提案与归档的已应用行不受影响；收尾——复活的行经通用状态翻转归档（卡片说明指的出路；终审处置，Minor-2）。直写库夹具照套件既有做法停服再起服。
- fmt、clippy、受影响 crate 的 `cargo test -p <crate> --all-targets`。**不跑全量门**（没动 store 契约签名 / 迁移 / types / 工具链）——推送尖端上欠的那一次全量覆盖它。
- 变异核验：两后端判定各子句、位置、文案；守卫相对目标侧三道检查的次序（终审处置，Minor-1）；并发用例的归档步条件；前端四处判定。

## 五、对标（原句经 curl 取页核对，2026-12-23；页存控制目录 `refs/`）

| 产品做法 | 一手出处 | 本仓现状 | 差距 | 修正 |
|---|---|---|---|---|
| 迁移是否跑过，看的是 `schema_migrations` 账本，不是表结构现状：「Rails keeps track of which migrations have been run through the schema_migrations table in the database. … This allows Rails to determine which migrations have already been applied to the database.」 | Rails Guides §4.8 Rails Migration Version Control（`guides.rubyonrails.org/active_record_migrations.html`） | 「已应用」的事实源在版本链（保留 reason 快照），apply 只看 `status` 列；读者只有回滚事务 | apply 不认账本——状态列回到 pending 就能再执行一次 | apply 事务读同一个账本：链上有应用快照即拒 |
| 幂等键保证同一操作不因重试执行第二遍：「The API supports idempotency for safely retrying requests without accidentally performing the same operation twice.」 | Stripe API Reference · Idempotent requests（`docs.stripe.com/api/idempotent_requests`） | 提案行 id 天然是「这一次改写」的幂等键；并发双发由归档步的条件 UPDATE 挡住 | 存量复活行可再执行；并发双发的保证没有用例 | 守卫 + 并发双发用例 |
| `READ COMMITTED` 下无锁读只见语句开始前已提交的数据；`FOR UPDATE` 阻塞结束后拿到的是更新后的行版本：「a SELECT query (without a FOR UPDATE/SHARE clause) sees only data committed before the query began」「it is the updated version of the row that is locked and returned to the client」 | PostgreSQL 文档 §13.2.1 Read Committed Isolation Level（`postgresql.org/docs/current/transaction-iso.html`） | apply 读提案行无锁，行锁到归档步才取 | 无锁位置上的判定会不会漏——不会：能让链上多出应用快照的写者同时归档提案行，本事务必在归档步判负 | 不加锁；两个事务都过了判定之后的竞争用并发双发用例钉成行为证据（败者在归档步判负），后到事务在判定处被拦由「复活行再批准应被拒」的用例证 |

## 六、门与审查链

**收口于分支尖端 `dab6a3ed`**——基线 main `cfb60ec4` 之后 11 笔、单线、没有合并提交、merge-base 即基线。按验收分级（`docs/testing.md` §3.7）：没有动 store 契约签名 / 迁移 / types / 工具链，**全量门不跑**（第 5 条）；任务审查处置、整分支终审处置与定向复审处置没有动 Rust 生产代码的逻辑与前端脚本——`crates/` 下动过的生产源码只有 store 两后端的四个文件（守卫 `ba36dd71`，其后只动过 4 行注释），前端脚本最后一笔 `ef3b0bdf`；处置只动用例、浏览器套件、源码标记守卫、注释与文档，改在受影响面上重跑（第 3、4、6 条）。读数都在批次控制目录（不入库），关键数字由脚本从读数文件取并当场断言后抄在这里。

1. **提交链**：规格 `a8c692cf`、store 两后端守卫与用例 `ba36dd71`、服务层与 REST 用例 `9a9de581`、详情页与源码标记守卫 `ef3b0bdf`、文档随动 `8df2c0a9`、复活夹具补成真实形态 `724f518f`（只动用例）；任务审查处置 `203cfbf5`（store 用例两条断言消息加固定片段，与文档）；整分支终审处置 `909ab857`（store 用例：并发交错结构化、判定次序用例补目标侧三条）与 `0f7c1233`（页面套件与源码标记守卫）与 `515ab88b`（文档与规格滚动）；定向复审处置 `dab6a3ed`（store 用例：宏收成两个参数、超时文案点明根因；两后端各一条守卫注释收成一行指针；源码标记守卫与套件的注释；规格一行——只动用例与注释；变异表补两条在跑批器里，不入库）

2. **TDD**（每条新用例修前红、修后绿）：
   - 存储层（`lingtai-store/src/dual_tests/apply_applied_guard.rs`）：先写六条、守卫未落 → 2 红 4 绿（`t1-red3.raw`，取自 HEAD `a8c692cf` + 未提交 2 的工作树）——红的是 edit 与 deprecate 两条「复活到在途的提案再批准应被拒」（首臂 `[sqlite] 复活到在途的提案再批准应被拒`）；绿的四条是既有行为的钉子（驳回后恢复的提案照常批准、判定次序、出路、PG 单臂的并发双发）。守卫落地后 6 绿（`t1-green1.raw`，未提交 6）；复活夹具补成真实形态后 6 绿（`t1-fixture2.raw`，HEAD `8df2c0a9` + 未提交 1）。
   - 任务审查处置只动用例与文档（实现一行未动）：判定次序用例的两条断言消息加了固定片段「归档的已应用行应答 not pending」「无指针行应答 no pointer」——变异判决器按片段定位失败行；改后 6 绿（`t1-fix2.raw`，HEAD `724f518f` + 未提交 3）。
   - REST（`lingtai-server/tests/apply_applied_guard.rs`）：守卫已在存储层落地之后才写，没有单取红灯；`t1-rest2.raw` 里 4 条有 2 条红在手写预期上（归档后的提案行再批准，手写的预期是 apply 事务的「not pending」，实际走通用状态路径答「is archived and cannot become active」；批量面那条把批准事件的预期数多算了夹具里目标行转 active 的一条），按码订正后 4 / 4（`t1-rest3.raw`）。
   - 服务层（`lingtai-memory/tests/apply_applied_guard.rs`）2 / 2（`t1-mem1.raw`）：同样没有单取红灯——这两组的「修前存活」由变异核验里「SQLite 守卫整体去掉、换这两个被跑面」的两条（M19 / M20）证。
   - 源码标记守卫 `a_revived_applied_proposal_offers_no_approval_on_the_detail_page`：与前端同笔（保证每一笔自绿）；第一版卡片说明按条件选键名，被键集守卫判成两个死键（`t1-static1.raw`：47 条里 1 红，红的是 `i18n_js_keys_bidirectional_guard`）——改成两个字面调用后 `static_ui` 全文件 47 / 47（`t1-static2.raw`）。
   - 终审处置（只动用例、套件与文档；实现与前端一行未动）。Important-1，并发交错结构化：第一版红在「两个 apply 应都排到目标行的行锁上再放锁（10 秒内只有 1 个在等）」@ `lingtai-store/src/dual_tests/apply_applied_guard.rs:564:13`（`t1-f1.raw`，5 / 1；读数取自提交之前的工作树，HEAD `203cfbf5` + 未提交 1）——只数等持锁事务 xid 的会话，恒为 1；改成都数、按 pid 去重后 1 / 0（`t1-f2.raw`），同一二进制连跑 40 次全过（`t1-stab-1..40.raw`，每次 0.17–0.20 秒）。Minor-1，判定次序：补目标侧三条后 6 / 0（`t1-f3.raw`）；新断言的行为语句原是用宏拼的、源码里没有连续字面（预期表核的是源码字面），改成完整字面传给宏之后再 6 / 0（`t1-f4.raw`）。Minor-4：源码标记守卫删掉否定字面绊线后 47 / 0（`t1-f5.raw`）。
   - 定向复审处置（只动用例、注释与套件注释）：宏 `refused_by_guard!` 收成两个参数（第二个断言恒真——一条路径只答一句文案）后 6 / 6（`t1-t8-guard.raw`；读数取自提交之前的工作树，HEAD `515ab88b` + 未提交 6）——没有红灯，删的是恒真断言、改的是超时文案与注释；并发用例的稳定性在最终尖端 `dab6a3ed`（工作树干净）上重跑 40 次全过（`t1-stab2-1..40.raw`，每次 0.17–0.20 秒）。上一组 40 次取自 HEAD `203cfbf5` + 未提交 1 的提交前二进制——处置笔没有动并发用例的交错结构（只改了超时文案），但读数的出处以这一组为准（定向复审 Minor-R3）。

3. **受影响 crate 的全部测试目标**（`cargo test -p <crate> --all-targets`，rc 都是 0）：lingtai-store 3 个目标 360 / 0（`t1-tip1-store.raw`）、lingtai-memory 12 个目标 193 / 0（`t1-tip1-memory.raw`）、lingtai-server 58 个目标 765 / 0（`t1-tip1-server.raw`），三个替身所在的另两个测试目标 lingtai-graph `--test graph_hits` 11 / 0（`t1-tip1-graph-hits.raw`）与 lingtai-mcp `--test direct` 50 / 0（`t1-tip1-mcp-direct.raw`）——五份读自分支尖端 `724f518f`（工作树干净），合计 **1379 / 0 / 0**。clippy（workspace all-targets、`-D warnings`）在 T1、T2、夹具补强、任务审查处置之后与终审处置之后五个时点各跑一次都 rc=0（`lint-t1-clippy.raw` / `lint-t2-clippy.raw` / `lint-t5-clippy.raw` / `lint-t6-clippy.raw` / `lint-t7-clippy.raw`；任务审查处置之后的那一次只重新检查了改过的 `lingtai-store`）；fmt `--check` 无差异（`fmt-t6.raw` / `fmt-t7.raw`）。终审处置之后（只动了 store 用例、`static_ui` 与页面套件）在尖端 `515ab88b`（工作树干净）上重跑 lingtai-store 3 个目标 360 / 0（`t1-tip2-store.raw`，01:58:27 → 01:59:29）与 lingtai-server 58 个目标 765 / 0（`t1-tip2-server.raw`，01:59:29 → 02:05:19）；不重跑 lingtai-memory / lingtai-graph / lingtai-mcp 的依据是它们依赖的生产代码自 `ba36dd71` 起零改动。`crates/` 与 `scripts/` 下相对 `724f518f` 到最终尖端增删 204 行（增 158、删 46）：其中 Rust 生产代码只有两后端各一条守卫注释（增 4、删 6 行），其余是测试与验证脚本（增删行数——store 用例 135 / 27、`static_ui` 2 / 7、页面套件 17 / 6）。定向复审处置之后（动了 store 用例、两后端各一条守卫注释、`static_ui` 的 rustdoc 与套件注释）在最终尖端 `dab6a3ed`（工作树干净）上五个 crate 全部重跑：lingtai-store 3 个目标 360 / 0（`t1-tip3-store.raw`）、lingtai-memory 12 个目标 193 / 0（`t1-tip3-memory.raw`）、lingtai-graph 11 / 0（`t1-tip3-graph-hits.raw`）、lingtai-mcp 50 / 0（`t1-tip3-mcp-direct.raw`）、lingtai-server 58 个目标 765 / 0（`t1-tip3-server.raw`）——合计 **1379 / 0 / 0**，与夹具补强尖端上的读数逐 crate 相同；fmt / clippy rc=0（`fmt-t9.raw`、`lint-t9-clippy.raw`——clippy 缓存全命中：同一内容在处置期的工作树上全量检查过，`lint-t8-clippy.raw`，8 个 crate）。

4. **变异核验**（在批次工作树里做，每条变异之间断言工作树干净；预期表起跑前落盘 `mut/plan-<尖端>.md`）：**31 条：全部 killed、没有预期存活的**。下表是从原始输出重新解析的（收口取数脚本用的 `parse` / `judge` 与跑批器同源），与判决表逐条相符；只动一侧的 23 条（SQLite 11；PG 12）各自红在那一臂。终判读数全部读自整批 `verdict-dab6a3ed.md`——定向复审处置之后的尖端 `dab6a3ed`，即最终尖端（03:02:12 → 03:06:45，逐条用时合计 272 秒）：处置动了 store 用例（宏、超时文案）与注释，29 条整批重跑，另加两条（M30 / M31，钉「目标跨 scope」那条断言——定向复审 Minor-R2）。此前的读数：终审处置之后的尖端 `515ab88b` 上 29 / 29（`verdict-515ab88b.md`，02:05:19 → 02:09:29）——那一轮在 25 条之外加了四条（M26–M29，钉守卫相对目标侧三道检查的次序——终审 Minor-1）；任务审查处置之后的尖端 `203cfbf5` 上的几轮见下。

   | 编号 | 变异 | 臂 | 杀点（用例 @ 位置「断言消息」） |
   |---|---|---|---|
   | M1 | PG 守卫整体去掉 | [pg] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:208:36`「[pg] 复活到在途的提案再批准应被拒」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M2 | SQLite 守卫整体去掉 | [sqlite] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:208:36`「[sqlite] 复活到在途的提案再批准应被拒」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M3 | PG 条件取反（链上没有应用快照才拒） | [pg] | `a_restored_rejected_proposal_still_applies` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:327:33`「[pg] 没应用过的提案照常批准…」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`a_revived_applied_proposal_is_not_applied_again`、`a_revived_proposal_can_still_be_archived`、`concurrent_approvals_of_one_proposal_apply_it_once`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M4 | SQLite 条件取反 | [sqlite] | `a_restored_rejected_proposal_still_applies` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:327:33`「[sqlite] 没应用过的提案照常批准…」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`a_revived_applied_proposal_is_not_applied_again`、`a_revived_proposal_can_still_be_archived`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M5 | PG 守卫挪到归档步之后（归档快照已落——恒拒） | [pg] | `a_restored_rejected_proposal_still_applies` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:327:33`「[pg] 没应用过的提案照常批准…」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`a_revived_applied_proposal_is_not_applied_again`、`a_revived_proposal_can_still_be_archived`、`concurrent_approvals_of_one_proposal_apply_it_once`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M6 | SQLite 守卫挪到归档步之后 | [sqlite] | `a_restored_rejected_proposal_still_applies` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:327:33`「[sqlite] 没应用过的提案照常批准…」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`a_revived_applied_proposal_is_not_applied_again`、`a_revived_proposal_can_still_be_archived`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M7 | PG 账本读只看链上最新一条（链空按未应用算） | [pg] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:208:36`「[pg] 复活到在途的提案再批准应被拒」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M8 | SQLite 账本读只看链上最新一条（链空按未应用算） | [sqlite] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:208:36`「[sqlite] 复活到在途的提案再批准应被拒」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M9 | PG 守卫挪到 pending 检查之前 | [pg] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:359:9`「[pg] 归档的已应用行应答 not pending…」；同一轮里另红在 `a_revived_proposal_can_still_be_archived` |
   | M10 | SQLite 守卫挪到 pending 检查之前 | [sqlite] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:359:9`「[sqlite] 归档的已应用行应答 not pending…」；同一轮里另红在 `a_revived_proposal_can_still_be_archived` |
   | M11 | PG 守卫挪到指针解析之前 | [pg] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:397:9`「[pg] 无指针行应答 no pointer…」 |
   | M12 | SQLite 守卫挪到指针解析之前 | [sqlite] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:397:9`「[sqlite] 无指针行应答 no pointer…」 |
   | M13 | PG 文案换成回滚守卫那条 | [pg] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:176:5`「[pg] 应是已应用守卫的文案…」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M14 | SQLite 文案换成回滚守卫那条 | [sqlite] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:176:5`「[sqlite] 应是已应用守卫的文案…」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M15 | PG 账本读的 reason 绑定换成 edit 应用的 reason | [pg] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:208:36`「[pg] 复活到在途的提案再批准应被拒」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M16 | SQLite 账本读的 reason 绑定换成 edit 应用的 reason | [sqlite] | `a_revived_applied_proposal_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:208:36`「[sqlite] 复活到在途的提案再批准应被拒」；同一轮里另红在 `a_revived_applied_deprecation_is_not_applied_again`、`the_guard_answers_after_the_pending_and_pointer_checks` |
   | M17 | PG 归档步的条件 UPDATE 去掉状态条件（并发双发两次都能提交） | PG 独有 | `concurrent_approvals_of_one_proposal_apply_it_once` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:580:27`「并发双发批准不应两次都成功」 |
   | M18 | PG 守卫只对 edit 提案生效 | [pg] | `a_revived_applied_deprecation_is_not_applied_again` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:262:32`「[pg] 复活到在途的下线提案再批准应被拒」 |
   | M19 | SQLite 守卫整体去掉（被跑面 = REST 四条） | 不分臂 | `approving_a_revived_applied_proposal_answers_422_and_writes_nothing` @ `lingtai-server/tests/apply_applied_guard.rs:202:9`「复活到在途的提案再批准应 422（请求体 ""）…」；`the_batch_face_reports_the_revived_proposal_as_illegal_transition` @ `lingtai-server/tests/apply_applied_guard.rs:260:5`「复活的那一条失败…」；`a_revived_applied_deprecation_is_refused_too` @ `lingtai-server/tests/apply_applied_guard.rs:358:5`「复活到在途的下线提案再批准应 422…」 |
   | M20 | SQLite 守卫整体去掉（被跑面 = 服务层两条） | 不分臂 | `a_revived_applied_proposal_is_not_approved_through_the_facade` @ `lingtai-memory/tests/apply_applied_guard.rs:95:10`「复活到在途的提案再批准应被拒…」；`a_revived_applied_deprecation_is_not_approved_through_the_facade` @ `lingtai-memory/tests/apply_applied_guard.rs:161:10`「复活到在途的下线提案再批准应被拒…」 |
   | M21 | 详情页「已应用」回到只认归档行 | 不分臂 | `a_revived_applied_proposal_offers_no_approval_on_the_detail_page` @ `lingtai-server/tests/static_ui.rs:2165:5`「「已应用」应按指针与版本链判、不看状态列（字面标记：定义改写时同步这里）」 |
   | M22 | 详情页「批准启用」入口去掉「未应用」条件 | 不分臂 | `a_revived_applied_proposal_offers_no_approval_on_the_detail_page` @ `lingtai-server/tests/static_ui.rs:2169:5`「「批准启用」只对待审且未应用的行出，且只有这一处入口（字面标记：入口改写时同步这里）」 |
   | M23 | 详情页终态判定挪到在途判定之后 | 不分臂 | `a_revived_applied_proposal_offers_no_approval_on_the_detail_page` @ `lingtai-server/tests/static_ui.rs:2189:5`「终态判定须排在在途判定之前——否则状态列回到待审的已应用行会出在途标注…」 |
   | M24 | 详情页卡片说明恒用终局那条（回到待审的行读不出出路） | 不分臂 | `a_revived_applied_proposal_offers_no_approval_on_the_detail_page` @ `lingtai-server/tests/static_ui.rs:2193:5`「版本链卡片的说明应按行是否待审选文案——两个键都须是静态 t("…") 引用（键集守卫只认这一种；字面标记：入口改写时同步这里）」；`i18n_js_keys_bidirectional_guard` @ `lingtai-server/tests/static_ui.rs:445:5`「字典死键（零消费面）应清理…」 |
   | M25 | 新文案去掉出路（与界面用词对齐的那半句） | 不分臂 | `a_revived_applied_proposal_offers_no_approval_on_the_detail_page` @ `lingtai-server/tests/static_ui.rs:2214:9`「mem.versions.revived.note 缺「zh：出路与界面用词一致（导航「审核队列」、行内按钮「禁用」）」："审核队列里禁用"」 |
   | M26 | PG 守卫挪到读目标行之后（同 scope 守卫之前） | [pg] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:460:9`「[pg] 目标缺失的复活行应答已应用守卫…」 |
   | M27 | SQLite 守卫挪到读目标行之后（同 scope 守卫之前） | [sqlite] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:460:9`「[sqlite] 目标缺失的复活行应答已应用守卫…」 |
   | M28 | PG 守卫挪到目标 archived 检查之后（置顶前置条件之前） | [pg] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:434:9`「[pg] 目标已归档的复活行应答已应用守卫…」 |
   | M29 | SQLite 守卫挪到目标 archived 检查之后（置顶前置条件之前） | [sqlite] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:434:9`「[sqlite] 目标已归档的复活行应答已应用守卫…」 |
   | M30 | PG 守卫挪到同 scope 守卫之后（目标 archived 检查之前） | [pg] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:447:9`「[pg] 目标跨 scope 的复活行应答已应用守卫…」 |
   | M31 | SQLite 守卫挪到同 scope 守卫之后（目标 archived 检查之前） | [sqlite] | `the_guard_answers_after_the_pending_and_pointer_checks` @ `lingtai-store/src/dual_tests/apply_applied_guard.rs:447:9`「[sqlite] 目标跨 scope 的复活行应答已应用守卫…」 |

   - 五份判决都留档（`mut/` 下）：预跑 `verdict-203cfbf5-pre-M17-M19.md`——2 条 killed（M17 / M19 先各跑一遍，确认判决器认得并发用例与 REST 的真实红）；第一轮 `verdict-203cfbf5.round1.md`——25 条里 killed 21、「存活」2（M7 / M8）、仪器红 2（M9 / M10）；订正跑批器之后同一尖端重跑 `verdict-203cfbf5.md`——25 / 25；终审处置之后 `verdict-515ab88b.md`——29 / 29；定向复审处置之后 `verdict-dab6a3ed.md`——31 / 31。
   - 第一轮那四处不是用例或实现的问题：M7 / M8（账本读只看链上最新一条）的 SQL 写成裸比较——版本链为空（任何首次批准）时对 NULL 解码报错，红落在夹具的 `.unwrap()` 上而不在点名的断言上；变异体引入了被测行为之外的改变，改成 `COALESCE(…, false / 0)`（链空与 reason 为空都按未应用算，与原实现的 `EXISTS` 一致）。M9 / M10（守卫挪到 pending 检查之前）的锚点从 `let proposal` 语句的后半行起，守卫被插进语句中间、编译不过——锚点改成只取 `if proposal.status != MemoryStatus::Pending {` 一行。起批前的核清单另抓出 M23 的锚点缩进写成 4 个空格（函数体是 2 个）。
   - M3 / M5 的轮次里并发用例跟着红（表里的「同一轮里另红」），来处不同：M3（守卫取反）之下两个事务都在守卫处被拒、没有会话排到行锁上，放锁协程等满 10 秒 panic（这一轮用时 18 秒，PG 侧其余各轮多在 8 秒上下）；M5（守卫挪到归档步之后）之下两个事务照常排队、放锁后各自在归档步之后恒拒，红在「并发双发批准不应两次都失败」。都是连带红，不计入杀点。
   - 并发用例的杀点：M17（PG 归档步的条件 UPDATE 去掉状态条件）在五份判决里都只红在「并发双发批准不应两次都成功」——交错结构化之前，败者可能在早退的 pending 检查处被拦、走不到归档步（终审 Important-1 的另一面）；结构化之后两个事务都过了守卫才排队，这一杀点证的才是归档步的条件 UPDATE（定向复审逐句推演确认）。

5. **没有跑的与理由**：
   - 全量门（`scripts/test-all.sh`）——按验收分级不跑（Ruling R-22-8）：本批没有动 store 契约签名、迁移、types 与工具链——`crates/` 下动过的生产源码只有 store 两后端的四个文件，`backend.rs` 契约、迁移目录、`lingtai-types`、`Cargo.toml` / `Cargo.lock` 都不在改动面里。新增用例逐条对账：比上一校准（2576 / 105）净增 13 例、2 个测试目标——lingtai-store 6 条（`lingtai-store/src/dual_tests/apply_applied_guard.rs` 里：五条双后端矩阵 + 一条 PG 独有，各按 1 例计）、lingtai-memory 2 条（新目标 `lingtai-memory/tests/apply_applied_guard.rs`）、lingtai-server 5 条（新目标 `lingtai-server/tests/apply_applied_guard.rs` 里 4 条 + `static_ui` 里 1 条），在最终尖端上重数仍是这个数——三道审查的处置没有增删 Rust 用例（加的是既有用例里的断言与浏览器断言）。尖端上的预期是 **2589 / 107**；那一次全量在推送尖端上跑。
   - accept-m3——`scripts/accept-m3.sh` 不打提案批准端点（`git grep -ic` 对 `proposal` / `approve` 无命中；脚本自基线零改动），本批没有存储结构变化。真模型行为门——没有动 prompt、检索可见性与接线。合并之后不重跑任何测试——合并是仓库主人的决定，届时只核合并树与分支尖端同树。

6. **浏览器级**（动了 `static/`；`scripts/ui-verify.sh`，真浏览器对真 serve）：
   - 处置之前的形态（HEAD `9a9de581` + 详情页那一笔的 4 个未提交文件，`--build`）：875 / 875〔页面套件 214 × 2、OAuth 授权流套件 59 × 2、管理控制台套件 164 × 2、沙箱自检 1〕（`ui-t3.out`，00:17:43 → 00:22:12）——上一批的 863 加页面套件新段「已应用守卫」6 条 × 两种形态。
   - 任务审查处置形态上的前端变异（尖端 `203cfbf5` 的工作树，源码树形态的页面套件 214 条；各自落变异 → 跑 → 复原 → 核工作树干净；读数留档副本 `ui-fm-FM*.out.bak-203cfbf5`）：FM1 210 PASS / 4 FAIL；FM2 212 PASS / 2 FAIL；FM3 212 PASS / 2 FAIL；FM4 212 PASS / 2 FAIL——FM1 = 详情页「已应用」回到只认归档行；FM2 = 「批准启用」入口去掉「未应用」条件；FM3 = 终态判定挪到在途判定之后；FM4 = 卡片说明恒用终局那条；四条都红在点名的断言上（`fm-verdict-203cfbf5.md`，01:03:57 → 01:10:32）。
   - 终审处置形态：源码树形态的页面套件 215 / 215（`ui-f5-pages.out`；读数取自提交之前的工作树，HEAD `203cfbf5` + 未提交 3）——比处置前多的一条是收尾「复活的行可以经通用状态翻转归档」，另有一条断言改名（恒真的那半句去掉）。
   - 终审处置形态上的前端变异（尖端 `515ab88b` 的工作树，页面套件 215 条；做法同上，读数留档副本 `ui-fm-FM*.out.bak-515ab88b`）：FM1 211 PASS / 4 FAIL；FM2 213 PASS / 2 FAIL；FM3 213 PASS / 2 FAIL；FM4 213 PASS / 2 FAIL——四条都红在点名的断言上（`fm-verdict-515ab88b.md`，02:09:29 → 02:16:04）。
   - 终审处置之后的尖端 `515ab88b`（工作树干净）上的全套（两种交付形态 × 三套件，`--build`）：**877 / 877**〔页面套件 215 × 2、OAuth 授权流套件 59 × 2、管理控制台套件 164 × 2、沙箱自检 1〕（`ui-full2.out`，02:16:04 → 02:20:31）。
   - 定向复审处置形态上的前端变异（尖端 `dab6a3ed` 的工作树，页面套件 215 条；做法同上）：FM1 211 PASS / 4 FAIL；FM2 213 PASS / 2 FAIL；FM3 213 PASS / 2 FAIL；FM4 213 PASS / 2 FAIL——四条都红在点名的断言上，红在哪几条与上一轮逐条相同（`fm-verdict-dab6a3ed.md`，03:06:45 → 03:13:24）。
   - 最终尖端 `dab6a3ed`（工作树干净）上的全套（两种交付形态 × 三套件，`--build`）：**877 / 877**〔页面套件 215 × 2、OAuth 授权流套件 59 × 2、管理控制台套件 164 × 2、沙箱自检 1〕（`ui-full3.out`，03:13:24 → 03:18:02）——处置在套件里只动了两处注释，条数与上一轮相同。

7. **审查**：
   - 任务审查（sonnet，只读；审查包 `cfb60ec4..724f518f`、2143 行、21 个文件）：Critical 0 / Important 0 / Minor 2。规格符合性通过。两条 Minor 都已处置：① 规格状态头、§六 与索引行停在「未开工」（Ruling R-22-4：自此每段门 / 审查结束后滚动状态行；第一次落盘把 §七 写丢，从 HEAD 恢复后加结构断言重做）；② `docs/api.md` 与 `docs/api.zh-CN.md` 批量面 bullet 末的 422 枚举句没列「已应用」（已补）。六个重点方向（守卫位置与无锁论证、两后端等价、前端 `applied` 三态、测试判别力、文档随动、范围与消费面）审查者各自推演过，无发现。处置之后判定次序用例的两条断言消息加了固定片段（第 2 条）。
   - 整分支终审（opus，只读；审查包 `cfb60ec4..203cfbf5`、2077 行、21 个文件）：Critical 0 / Important 1 / Minor 5。实现面可以收口；建议先处理 Important-1（只动用例）。**Important-1** 并发双发用例的交错不受结构保证：败者的落点有三处（早退的 pending 检查 / 判定 / 归档步）、文案两种，取决于胜者提交落在它哪两句之间，断言只认一种（小概率假红面），另一种落点用例照过却没走到归档步——处置：另一会话扣住目标行、等两个事务都排到行锁上再放锁（Ruling R-22-5）。Minor-1 守卫相对目标侧三道检查（目标缺失 404 / 跨 scope / 目标 archived）的次序没有用例或变异钉——补三条断言与 M26–M29（Ruling R-22-6）；Minor-2 页面套件新段在 serve 运行中直写 SQLite、复活行没收尾——停服再起服、收尾归档（Ruling R-22-7）；Minor-3 architecture 两语「三道守卫」的句式——按执行序重排；Minor-4 两处恒真 / 冗余断言——改准与删除；Minor-5 收口要滚动的文档面——随收口。八个重点方向（守卫位置与无锁论证、事实源的写者、两后端等价、拒绝优先级与批准入口、前端三态与各类行、测试判别力、文档与范围、代码质量）审查者逐条对码无发现；范围外观察 5 条：三条进 §七（复活行仍占着单开互斥位、保留 reason 只在服务层拦、「已应用」的事实源不随导出走），一条上一批 §七-8 已记（apply 读提案行无锁），一条既有文档已记（隔离级别更严时的形态）。
   - 定向复审（opus，只读；审查包 `203cfbf5..515ab88b`、625 行、8 个文件；审终审处置的三笔）：Critical 0 / Important 0 / Minor 7。处置通过——终审六条发现全部处置到位（Minor-5 按约定只做规格面，testing 两语与 milestones 留给收口），实现与前端脚本确实没动；八个重点方向（放锁前后两个事务的逐步推演、计数 SQL 的两个分支、脆弱面与假绿面、M17 的证据、Minor-1 的夹具与变异、套件的停服 / 起服与收尾、文档、§六 读数抽核）复审者逐条核过无问题。新发现七条 Minor，对码核实全部成立：R1 宏的第二个断言恒真（一条路径只答一句文案）；R2「目标跨 scope」那条断言没有配到红在它上面的变异；R3 并发用例 40 次稳定性的读数取自提交之前的工作树、不是尖端；R4 超时路径只带在等的会话数，某一臂在取锁前出错时根因丢失；R5 两后端实现注释仍是终审前的窄表述；R6 规格 §二-1「（文案不同）」有歧义；R7 套件两处注释。范围外观察五条：三条记档（§七 要有审核队列那条——定稿第 1 条就是；新写代码三处 rustdoc 超 3 行或带批次编号——按代码规范处置；`dual_tests` 模块头指向在飞规格——进 §七）、一条当时已有时效（处置之后的门读数）、一条不成立（它说规格 §六-1 把 T2 / T3 的次序写反——`git log` 原始输出是 T2 先于 T3）。
   - 定向复审之后的处置（提交 `dab6a3ed`）：七条 Minor 全部处置（Ruling R-22-9）。R1 宏 `refused_by_guard!` 收成两个参数、删掉恒真的第二个断言；R2 变异表补 M30 / M31（两后端各一：守卫挪到同 scope 守卫之后），在最终尖端上实跑、各自红在「目标跨 scope 的复活行应答已应用守卫」上（第 4 条）；R3 稳定性在最终尖端上重跑一组（第 2 条）；R4 取最小修法——超时文案点明「少于 2 说明有一臂在取锁之前就返回了」，不把两臂改成 spawn（会动刚经逐句推演的并发结构；这条路径只在被测行为被破坏或仪器故障时走到，响亮红 + 文案足够定位）；R5 两后端的守卫注释收成一行指针（`docs/architecture.md` §8.2）；R6 规格 §二-1 改准（同批的「新形态的全套」在过程记录里，随收口整段换掉）；R7 套件两处注释改准。连同范围外观察里成立的两条一并处置：新写代码里三处 rustdoc 收到 3 行内、去掉批次编号（用例模块头、`revive` 夹具、源码标记守卫）；`dual_tests` 模块头指向在飞规格的存量记进 §七。处置之后在最终尖端上把五个 crate 的全部测试目标、稳定性、变异整批、浏览器级前端变异与全套重跑一遍（第 2–4、6 条）。

8. **共享测试库**：本批没有迁移，两个共享 PG 测试库的版本账没有动，也没有建独立新库。PG 独有的并发双发用例（`concurrent_approvals_of_one_proposal_apply_it_once`）在共享测试库上跑、只锁自己夹具的那一行：另一会话经一条独立连接在事务里 `SELECT … FOR UPDATE` 扣住目标行，轮询 `pg_locks` 直到两个 apply 都排到这一行的行锁上（队首等持锁事务的 xid、其余排在同一 tuple 的锁上，按 pid 去重）才提交放锁，等满 10 秒没等到就 panic——不落 DDL；进程在等待里被杀，那个事务随连接断开回滚。同一二进制连跑两组——处置期间（提交之前的工作树）40 次与最终尖端上 40 次——全部通过（第 2 条）。开工读数：存量检测（上一批规格 §七-1 的 SQL）在两个共享测试库上都是 0——pg_search 主路径库 pending 提案行 0、应用快照 0，tantivy 库 pending 提案行 0、应用快照 0（`detect-start-*.count.raw`，文件名带 DSN 变量名）——只说明测试库干净，生产库的检测留给部署方。

9. **过程事故**（都没有进提交）：
   - 规格滚动脚本把规格的 §七 整节写丢：落盘段写成 `s[j]`（只取一个字符）而不是 `s[j:]`，读回断言只证「写进去的 == 产出」照样通过——是落盘后另跑的结构核对发现的；坏文件留副本 `spec-broken-2026-12-24.md`，从 HEAD 恢复这一个文件，脚本重写并在落盘前断言产出文本的结构（除被替换段外逐行相同、保留段整段带到文件尾、标题各恰一次、表格列数不变且只差一行）。
   - 同一个滚动脚本的几处自写断言与实读不符，都拦在落盘之前：读数函数的返回值个数、尾部元素的推演、列断言的预期形态、补丁锚点与脚本实际文本不同、`git log`（新→旧）的下标写反；通读另抓出索引状态列的新文本开头多带一个 `| `（三列成了四列——「只差一行」的断言拦不住列数错，加列数断言），以及成文里两句与读数不符（「首版有两条红」——REST 第一版没编译过；「fmt 与 clippy 四个时点各一次」——落盘的 fmt 读数只有一份），按读数改准。
   - `lint.sh t6 clippy` 的读数落成 `lint-t6.raw`（文件名不含 clippy；只重新检查了改过的 `lingtai-store`，2 秒完成曾被疑为假信号）——复制成 `lint-t6-clippy.raw`，之后的标签写成 `t6-clippy`。
   - 变异第一轮 25 条里 killed 21、「存活」2、仪器红 2（第 4 条）；起批前的核清单另抓出 M23 的锚点缩进写成 4 个空格（函数体是 2 个）。
   - 浏览器级前端变异的判决脚本第一次跑有三处写错（读数文件名、汇总行的元组拼接、失败行按全角冒号切名），预期名又截在分号前——FM3 / FM4 被误判「存活」；补成完整名并加自检（断言名在套件源码里 `check("…")` 恰一次）之后四条都是 killed。落变异的脚本另有一处参数个数校验与 `--dry` 矛盾。
   - 并发用例结构化的第一版红在「两个 apply 应都排到目标行的行锁上再放锁（10 秒内只有 1 个在等）」（第 2 条）——行锁排队是两级的，只数等持锁事务 xid 的会话恒为 1；稳定性连跑脚本的输出行在变量后紧跟全角字符、终端显示乱码，计数改从读数文件数。
   - M26 / M27 的落点先写成「读目标行之前」（只是更靠近了一点）——预期表的片段断言拦下，锚点改取同 scope 守卫那一行；新断言的行为语句原是用宏拼的、源码里没有连续字面（预期表核的是源码字面）——改成完整字面传给宏。
   - 变异预期表被同名覆盖：25 条那一轮的 `mut/plan-203cfbf5.md` 被其后 29 条版的 `plan` 覆盖；原件以起跑前打印的留档 `plan-stdout2.txt` 为准——25 行与其后 29 条版（`mut/plan-515ab88b.md`）的前 25 行逐行相同。收口取数脚本适配时实读发现的。
   - 收口取数脚本适配最终形态时被实读拦下四处手写错的预期（套件小节是 7 个不是 6 个、预跑判决表只含 M17 / M19 两条、动了 `crates/` 与 `scripts/` 的提交是三笔不是两笔、本批没动服务层源码），另有两处我自己写糊的断言（一处自比较、一处 `or True`）在拼接前清掉。
   - 定向复审处置过程里的笔误（都在落盘前被断言拦下）：给跑批器打补丁时一处锚点抄成了全角引号、一处缩进多写一个空格、行下标按「一条变异占一行」推（实占两行）——改成按行定位插入；给收口脚本打补丁时又一处换行转义写坏（语法检查拦下），两处写糊的断言与三处凭印象写的锚点（「当时」「的连跑」、一条变异占几行）在执行前自查清掉。
   - 审查意见也有不成立的一条：定向复审的范围外观察说规格 §六-1 把 T2 / T3 的次序写反——`git log` 原始输出是 T2 `9a9de581`（00:11:24）先于 T3 `ef3b0bdf`（00:23:13），对码后未处置、记在账本。
   - 收口成文的预览通读订正了一批手写句与成文脚本的笔误（都在落盘之前）。与实读不符的：补落上一批的里程碑行时把详情页的回滚入口写成三个（`rollbackTo` 恰两处调用）、把回到在途的路写成「经状态面」（状态面拒绝一切 `archived → X`，那条路是 REST 回滚端点）；共享测试库存量检测的读数是元组，成文里印成了 Python 字面；提交链一条把用例写成「六条双后端用例」（其中一条 PG 独有）；受影响 crate 一条里守卫之后的 Rust 生产代码改动只报了新增的行数；testing 页面套件条目的英文句漏了半条。成文笔误：文件清单多套一层反引号、导语里「定向复审处置」重复、一处括注里臂标签重复、变异表里服务层的断言消息没截到行为语句。补落的里程碑行与页面套件条目逐句对了两批规格、详情页脚本与套件源码，并各加了断言。
   - 上一批（批 N 二十一级）收口时漏了 `docs/milestones.md` 与 `docs/milestones.zh-CN.md` 的里程碑行（收口提交只动了 4 个文件，两语停在批 N 二十级）——本批收口一并补上。

**合入记档（2026-12-24）**：仓库主人回「合并然后继续 (Recommended)」＝放行合并、不推送、接着做下一批。main 自本批开工以来没有前进（`cfb60ec4`），`git merge --ff-only` 把分支 12 笔快进带入 main——没有合并提交，main `cfb60ec4` → `6a3095c3`，合并树 `3eecc94aa86543bd5e5760ac668ac59e81aebe72` 与分支尖端同树；合并后没有重跑任何测试（本批按验收分级不跑全量门——没有动 store 契约签名 / 迁移 / types / 工具链；受影响 crate 合计 1379 / 0、变异 31 条全部 killed、浏览器级全套 877 / 877 的读数都取自最终代码尖端 `dab6a3ed`，见上面第 3、4、6 条；其后只有收口的纯文档提交——推送尖端上欠的那一次全量按 §3.7 在推送时跑，预期 2589 / 107）。合并点上 main 领先 origin 321 笔（不含这笔合并点收口提交），推送等仓库主人的指令。

### 裁定（账本终态滚动；全文在 `.superpowers/sdd/2026-12-23-apply-applied-guard/progress.md`，不入库）

- **R-22-1**（单任务批次）：不另出实施计划，规格 §二 / §四 就是计划；控制器内联 TDD，逐项红绿后提交——沿批 N 十九 ～ 二十一级的做法。错了的代价：缺一份逐步骤的计划文档，审查者直接读规格与 diff。
- **R-22-2**（守卫位置不取锁）：判定放在读提案行之后、不新增 `FOR UPDATE`——能让链上多出应用快照的只有另一个 apply，它在归档步的条件 UPDATE 上必判负；并发双发用例把这个推理钉成行为证据。错了的代价：若将来出现第二个写 `memory_versions` 应用快照的写者，守卫要与它之间另取锁——那时并发用例与注释都要改。
- **R-22-3**（文案用词对齐界面）：规格 §二-5 写的是「可在审核页驳回」，界面上那一页叫「审核队列」、行内按钮叫「禁用」（`nav.review` / `rev.btn.archive`）——新文案按界面用词写（「要了结它，可在审核队列里禁用」）。错了的代价：一句文案与界面叫法不一致。
- **R-22-4**（规格状态行随每段门 / 审查滚动，不等收口）：审查者读到的规格头与索引行落后于分支上的实现——落笔时的「未开工」在任务审查时已失实。自此每段门 / 审查结束后把状态行、§六 过程记录与索引行滚到当下（脚本 `spec_progress.py`，读数由脚本从落盘文件取并断言，收口时 §六 整段换成终态成文）。错了的代价：状态行在两次滚动之间仍可能滞后一轮（新读数总在提交之后才有）。
- **R-22-5**（并发用例的交错做成结构性的）：另一会话经独立连接扣住目标行（两个 apply 过完判定后的第一个取锁点），等两个事务都排到行锁上再放锁——败者必在归档步判负、断言钉回那一句。第一版只数 `pg_locks` 里等持锁事务 xid 的会话，恒为 1：行锁排队是两级的，队首拿住该行的 tuple 锁、等 xid，其余排在 tuple 锁上——改成都数、按 pid 去重。同一二进制连跑 40 次全过（每次 0.17–0.20 秒）。错了的代价：多一个持锁会话与一段轮询（10 秒超时兜底）。
- **R-22-6**（Minor-1：补用例而不是留存活变异）：守卫相对目标侧三道检查的次序由判定次序用例新增的三条断言钉（目标 archived / 跨 scope / 目标缺失的复活行答的都是守卫文案），变异表补 M26–M29 证判别力。断言次序 archived、跨 scope、缺失——一条用例一次只红在第一个失败的断言上，两条挪法的变异各自红在点名的那一条。错了的代价：几十行用例。
- **R-22-7**（Minor-2 / Minor-4：套件收尾、停服直写与两处恒真断言）：直写库的两步照套件既有做法停服再起服；英文段之后 `setRow(rv, "archived")` 收尾并加一条断言（文案指的出路）；「不出恢复」对 pending 行恒真的那半句从断言里去掉、断言名改准；源码标记守卫里只钉旧字面一种写法的否定绊线删掉。页面套件 214 → 215 条。
- **R-22-8**（全量门与 accept-m3 不跑）：全量门——按验收分级（`docs/testing.md` §3.7），本批没有动 store 契约签名、迁移、types 与工具链（`crates/` 下动过的生产源码只有 store 两后端的四个文件），触发行都不满足；新增用例逐条对账（lingtai-store 6、lingtai-memory 2、lingtai-server 5，新目标 2）后尖端上的预期是 2589 / 107——那一次全量在推送尖端上跑。accept-m3——`scripts/accept-m3.sh` 对 `proposal` / `approve` 无命中（不打提案批准端点；脚本自基线零改动），本批没有存储结构变化。真模型行为门——没有动 prompt、检索可见性与接线。错了的代价：推送前那一次全量才暴露跨 crate 的连带（届时在推送尖端上修）。
- **R-22-9**（定向复审七条 Minor 全部处置；R4 取最小修法）：宏收成两个参数、删掉恒真的第二个断言；变异表补 M30 / M31（守卫挪到同 scope 守卫之后，预期杀点「目标跨 scope 的复活行应答已应用守卫」）；并发用例的超时文案点明「少于 2 说明有一臂在取锁之前就返回了」——不改成 spawn 两臂（那会动刚经逐句推演的并发结构；这条路径只在被测行为被破坏或仪器故障时走到，响亮红 + 文案足够定位）；稳定性在尖端上重跑 40 次；两后端实现注释改成一行指针（docs/architecture.md §8.2）；套件两处注释改准；规格 §二-1 改准；三处 rustdoc 收到 3 行内、去批次编号。错了的代价：几十行用例与注释。

## 七、后续账

1. **审核队列对回到待审的已应用提案行**（沿批 N 二十一级 Ruling R-21-12；本批 §二-6 裁不动）：列表 DTO 不带版本链数据，审核页在客户端认不出这类行——行内「批准」照出、点了得 422 的错误横幅（单条进通用横幅、批量进 `rev.batch.fail`），批量面里它逐条 `illegal_transition`。要做成「不出批准 / 批量剔除」得让列表 DTO 带位（两个后端的列表语句或按行补查）。触发条件：库里真见到这类行（批 N 二十一级 §七-1 的检测 SQL），或审核页出现第二个依赖「已应用」的入口。
2. **复活行仍占着单开互斥位**（整分支终审的范围外观察）：`propose_memory_edit` 的互斥查询只认「pending 且指向本目标」的行。守卫文案说「a new change needs a new proposal」，但在复活行被禁用之前，对同一目标新提提案会答 409 `an open proposal already exists`（带 `existing_proposal_id`）。人能顺着 id 找到详情页看到出路；MCP 侧没有驳回工具，agent 自己解不开。做法候选：详情页说明或 409 文案点一句「先把这条行在审核队列里禁用」，或随存量清理一起处理。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `2ca63454`）——409 文案给出路（点名提案行、「去审核队列归档后再提」），正文多 additive 键 `existing_proposal_applied: true`；MCP 直连与 `lingtai local` 网关两种形态都带得出路句（清账台账 #196）。〕
3. **保留 reason 的结构化标记**（沿批 N 二十一级 §七-2、批 N 十三级 §七-6）：本批又多了一个读者——两个后端 apply 事务里的 `chain_has_applied_snapshot`，与回滚守卫共用。在此之前保留 reason 只在服务层拦（`MemoryService::set_status_with_expectation` 精确相等即拒）：store 的 `set_status` / `update_memory` 不校验，编辑路径的调用方 reason 都是内部常量或带前缀的模板（`EDIT_VIA_PATCH`、`PROFILE_UPDATE_REASON`、`watch_upsert(mtime)`）——是约定不是守卫。一条被伪造了应用快照的 pending 提案行自此永远批不了（422）、详情页也读作「已应用」，后果比上一批时大。纵深防御的候选：`snapshot_old_version` 对保留 reason 加断言，或把归档快照的写入收成专用入口；改成结构化键时两个读者与前端 `PROPOSAL_APPLIED_REASON` 的精确匹配一并跟。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `2ca63454`）——两个候选都做了：`snapshot_old_version` 对保留 reason 加拒写，归档快照的写入收成模块私有的专用内核；库内仍是 reason（没有另加结构化键）（清账台账 #197）。〕
4. **回到待审的已应用行在详情页没有「禁用」入口**：卡片说明指向审核队列（行内「禁用」= 通用状态翻转 `pending → archived`）。详情页要不要给同一个入口——出现用户反馈再做。
5. **存量检测进 `lingtai doctor`**：批 N 二十一级 §七-1 的两条 SQL（两个后端各一条）可并进 doctor 的只读检查（升级前后各查一次）。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `d0cdbc47`）——新路由 `GET /api/admin/integrity` + `lingtai doctor` 的存量自检显示行（REST 可达即发，信任态部署无 token 也显示）；不是两条 SQL 并进 doctor，而是服务端算、doctor 只读（清账台账 #199）。〕
6. **「已应用」的事实源不随导出走**（整分支终审的范围外观察；审查者标「推断」）：`memory_versions` 在生产代码里没有导出侧的读者。经 export / import 迁库的复活行会变成「无链的 pending 提案」，守卫与详情页都读不出；import 若走 REST 写面，`lt:` 指针会被拒、提案行本来就进不来——import 的解析路径没有核。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `2ca63454`）——关账：导入不读 `status`、指针不上送，造不出「无链的待审提案行」，原推断不成立；导入边界写进文档（清账台账 #200）。〕
7. **并发双发用例的持锁等待上限是 10 秒**：等两个事务排到目标行行锁上的轮询以 10 秒为上限。宿主很慢或 colima 端口转发抖动时会以「只有 N 个在等」红出来——那是仪器的红，不是被测行为；见到先看宿主负载。少于 2 的另一种来处（某一臂在取锁之前就返回了）已写进超时文案（定向复审 Minor-R4）；把两臂改成 spawn、超时后把各自的错误带出来——出现这类红再考虑。
8. 上一批规格 §七 的其余各条继续挂、不在本批重抄：§七-3 显式的 `Archived → Active` 转移、§七-7 单条读面的 DTO 带 `latest_version`、§七-8 批准面对提案行自身内容的版本前置条件（含「apply 读提案行无锁、末段用开头读到的内容写目标」）、§七-9 / §七-10 / §七-11。
9. **测试代码注释规约的存量**（定向复审的范围外观察；本批只收了自己新写的三处）：`crates/lingtai-store/src/dual_tests/` 下的 rustdoc 块里超过 3 行的有 76 处（242 块里，分布在 15 个文件）；`crates/` 下注释里直接写 `docs/specs/<在飞账本>.md` 路径的有 5 个文件（`dual_tests` 四个模块头与 lingtai-cli 的 `session/flush.rs`），`lingtai-server` 的源码标记守卫另以规格文件名引用；批次巡检把规格挪进 `docs/archive/` 之后这些引用会失鲜——归档时一并改，超长的 rustdoc 随各自的批次收。
