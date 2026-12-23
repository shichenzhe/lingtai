# 批 N 二十二级：apply 事务处的「已应用」守卫（apply-applied-guard）

> 状态：已开工、整分支终审已出、处置已落、定向复审与收口进行中（2026-12-24；分支 `apply-applied-guard`，基线 main `cfb60ec4`——实现、用例、文档、任务审查处置与终审处置在分支上、未合并、未推送；门与审查的读数见 §六）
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

**过程记录（2026-12-24 滚动；收口时整段换成终态成文）**——按验收分级（`docs/testing.md` §3.7）：没有动 store 契约签名 / 迁移 / types / 工具链，**不跑全量门**；受影响 crate 的全部测试目标、fmt、clippy、浏览器级与变异核验照做。读数都在批次控制目录（不入库），关键数字由脚本从读数文件取并当场断言后抄在这里。

1. **提交链**（基线之后 10 笔，单线）：规格 `a8c692cf`、store 两后端守卫与用例 `ba36dd71`、服务层与 REST 用例 `9a9de581`、详情页与源码标记守卫 `ef3b0bdf`、文档随动 `8df2c0a9`、复活夹具补成真实形态 `724f518f`、任务审查处置 `203cfbf5`、终审处置三笔——store 用例 `909ab857`、套件与源码标记守卫 `0f7c1233`、文档（本提交，哈希见收口成文）。
2. **TDD**：
   - 存储层（`crates/lingtai-store/src/dual_tests/apply_applied_guard.rs`）：先写六条、守卫未落 → 2 红 4 绿（`t1-red3.raw`，6 条里 2 红，取自 HEAD `a8c692cf` + 未提交 2 的工作树）——红的是 edit 与 deprecate 两条「复活到在途的提案再批准应被拒」（首臂 `[sqlite]`），绿的四条是既有行为的钉子（驳回后恢复的提案照常批准、判定次序、出路、PG 单臂的并发双发）。守卫落地后 6 绿（`t1-green1.raw`）；夹具补成真实形态后 6 绿（`t1-fixture2.raw`，HEAD `8df2c0a9` + 未提交 1）。
   - 任务审查处置只动用例与文档（实现一行未动）：判定次序用例的两条断言消息加了固定片段「归档的已应用行应答 not pending」「无指针行应答 no pointer」——变异判决器按片段定位失败行；改后 6 绿（`t1-fix2.raw`，HEAD `724f518f` + 未提交 3）。
   - REST（`crates/lingtai-server/tests/apply_applied_guard.rs`）：守卫已在存储层落地之后才写，没有单取红灯；`t1-rest2.raw` 里 4 条有 2 条红在手写预期上（归档后的提案行再批准，手写的预期是 apply 事务的「not pending」，实际走通用状态路径答「is archived and cannot become active」；批量面那条把批准事件的预期数多算了夹具里目标行转 active 的一条），按码订正后 4 / 4（`t1-rest3.raw`）。
   - 服务层（`crates/lingtai-memory/tests/apply_applied_guard.rs`）2 / 2（`t1-mem1.raw`）：同样没有单取红灯——这两组的「修前存活」由变异核验里「SQLite 守卫整体去掉、换这两个被跑面」的两条证。
   - 源码标记守卫 `a_revived_applied_proposal_offers_no_approval_on_the_detail_page`：与前端同笔（保证每一笔自绿）；第一版卡片说明按条件选键名，被键集守卫判成两个死键（`t1-static1.raw`：47 条里 1 红，红的是 `i18n_js_keys_bidirectional_guard`）——改成两个字面调用后 `static_ui` 全文件 47 / 47（`t1-static2.raw`）。
3. **受影响 crate 的全部测试目标**（`cargo test -p <crate> --all-targets`，rc 都是 0；读自分支尖端 `724f518f`、工作树干净）：lingtai-store 3 个目标 360 / 0 / 0（`t1-tip1-store.raw`）、lingtai-memory 12 个目标 193 / 0 / 0（`t1-tip1-memory.raw`）、lingtai-graph `--test graph_hits` 1 个目标 11 / 0 / 0（`t1-tip1-graph-hits.raw`）、lingtai-mcp `--test direct` 1 个目标 50 / 0 / 0（`t1-tip1-mcp-direct.raw`）、lingtai-server 58 个目标 765 / 0 / 0（`t1-tip1-server.raw`）——合计 **1379 / 0 / 0**；clippy（workspace、`-D warnings`）在 T1、T2、夹具补强与任务审查处置四个时点各跑一次都 rc=0（`lint-t1-clippy.raw` / `lint-t2-clippy.raw` / `lint-t5-clippy.raw` / `lint-t6-clippy.raw`；处置之后的那一次取自 HEAD `724f518f` + 未提交 3，只重新检查了改过的 `lingtai-store`）；fmt（`cargo fmt --all -- --check`）在处置之后 rc=0（`fmt-t6.raw`）。
4. **浏览器级全套**（`scripts/ui-verify.sh --build`，两种交付形态 × 三套件 + 沙箱自检；`ui-t3.out`，2026-12-24 00:17:43 → 2026-12-24 00:22:12，被测 = HEAD `9a9de581` + 详情页那一笔的 4 个未提交文件）：**875 / 875**、rc=0——上一批的 863 加页面套件新段「已应用守卫」6 条 × 两种形态。终审处置改了套件（直写库夹具停服再起服、一条断言改准、收尾加一条），新形态的全套在处置之后的尖端重跑——进行中（第 9 条）。
5. **任务审查**（sonnet，只读；审查包 `cfb60ec4..724f518f`、2143 行、21 个文件）：规格符合性通过；Critical 0 / Important 0 / Minor 2——① 规格状态头、§六 与索引行停在「未开工」（裁在本提交里滚动：Ruling R-22-4；第一次落盘把 §七 写丢，从 HEAD 恢复后加了结构断言重做）；② `docs/api.md` 与 `docs/api.zh-CN.md` 批量面 bullet 末的 422 枚举句没列「已应用」（已补）。六个重点方向（守卫位置与无锁论证、两后端等价、前端 `applied` 三态、测试判别力、文档随动、范围与消费面）审查者各自推演过，无发现。
6. **变异核验（任务审查处置之后的尖端 `203cfbf5`）**：整批 25 条第一轮 killed 21、存活 2、仪器红 2——「存活」的 M7 / M8 是变异体的 SQL 写成裸比较（版本链为空时对 NULL 解码报错，红落在夹具上而不在点名的断言上），仪器红的 M9 / M10 是锚点从 `let proposal` 语句的后半行起（守卫被插进语句中间）；两处都是变异体或锚点写错，订正跑批器后同一尖端重跑 **25 / 25 killed**（`mut/verdict-203cfbf5.md`，收跑 2026-12-24 01:03:57）。只动一侧的 17 条（SQLite 8 条、PG 9 条）各自红在那一臂。浏览器级前端变异 **4 / 4 killed**（dev 形态的 pages 套件 214 条；`fm-verdict-203cfbf5.md`）：FM1 / FM2 / FM3 / FM4 各红在点名的断言上（210 / 212 / 212 / 212 条通过）。终审处置动了 store 用例、套件与源码标记守卫——变异在新尖端整批重跑，读数见第 9 条。
7. **整分支终审**（opus，只读；审查包 `cfb60ec4..203cfbf5`、2077 行、21 个文件；`review-final-1.md`）：实现面可以收口；Critical 0 / Important 1 / Minor 5——**Important-1** 并发双发用例的交错不受结构保证：败者的落点有三处（早退的 pending 检查 / 判定 / 归档步）、文案两种，取决于胜者提交落在它哪两句之间，断言只认一种（小概率假红面），另一种落点用例照过却没走到归档步。Minor-1 守卫相对目标侧三道检查（目标缺失 404 / 跨 scope / 目标 archived）的次序没有用例或变异钉；Minor-2 页面套件新段在 serve 运行中直写 SQLite（既有用法都停服再直插）、复活行没收尾（后面的批量段靠分页才没混进去）；Minor-3 architecture 两语「三道守卫」冒号后只列两道、第三道另起一句且排在执行序最后；Minor-4 两处恒真 / 冗余断言；Minor-5 收口要滚动的文档面。八个重点方向（守卫位置与无锁论证、事实源的写者、两后端等价、拒绝优先级与批准入口、前端三态与各类行、测试判别力、文档与范围、代码质量）审查者逐条对码无发现；范围外观察 5 条进 §七。
8. **终审处置（只动用例、套件与文档；实现与前端一行未动）**：Important-1——并发用例改成结构性的：另一会话经独立连接扣住目标行，等两个事务都排到行锁上再放锁，此后败者必在归档步判负、断言钉回那一句（第一版只数等持锁事务 xid 的会话，恒为 1——行锁排队是两级的，队首等 xid、其余排在 tuple 锁上；改成都数、按 pid 去重。`t1-f2.raw` 1 / 0；同一二进制连跑 40 次全过，`t1-stab-1..40.raw`，每次 0.17–0.20 秒）。Minor-1——判定次序用例补目标侧三条：目标 archived / 跨 scope / 目标缺失的复活行答的都是守卫文案（`t1-f4.raw` 6 / 0）；变异表补四条（守卫挪到读目标行之后、挪到目标 archived 检查之后，两后端各一条），杀点读数见第 9 条。Minor-2 / Minor-4——套件直写库的两步停服再起服、断言改准、英文段之后收尾归档复活行（源码树形态的页面套件 215 / 215，`ui-f5-pages.out`）；源码标记守卫删掉否定字面绊线（`t1-f5.raw` 47 / 0）。Minor-3 / 文档——architecture 两语按执行序排三道守卫、并发双发的落点写准；规格 §二-1 末条 / §二-5 / §四 / §五 随动；上一批规格 §七-1 销账。
9. **终审处置之后的门与定向复审**：在新尖端上整批重跑变异、浏览器级前端变异与全套、受影响 crate 的测试与 fmt / clippy，其后定向复审——进行中，读数出来后补在这里，收口时整段换成终态成文。

## 七、后续账

（收口时填。）
