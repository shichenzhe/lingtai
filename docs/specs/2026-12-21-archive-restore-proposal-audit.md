# 批 N 十三级：归档行的恢复入口 + 提案行终态标注 + 提案应用的审计位

> 状态：在飞（2026-12-21 开工；基线 main `467235e06`；分支 `archive-restore-proposal-audit`；实施计划 `docs/superpowers/plans/2026-12-21-archive-restore-proposal-audit.md`；验收口径见 §四，对标见 §五，执行轨迹与门见 §六，后续账见 §七）。

承批 N 二级规格 §六「存量」三条的前两条（归档行「启用」按钮是 422 死路、归档提案行缺「已应用」来源标注）、批 N 十一级规格 §七 第 1 条（同两条）、第 6 条（审计留痕缺「是否知情 / 经哪个入口」）、第 8 条（conflict / archived 段的提案行 tooltip）与批 N 三级规格 §七「审计位的可查性」。批 N 二级的第三条（预弹框 GET 无超时 / busy 态）不在本批。

## 一、事实（落笔前逐一核过；行号取自基线 main `467235e06`）

1. **归档行的「启用」是死路**：`crates/lingtai-server/static/js/memory-detail.js:197` 对 `status === "archived"` 的行渲染 `#btn-enable`「启用」，`:241` 绑到 `setStatus("active")`，确认后发 `POST /api/memories/{id}/status`。转移矩阵 `MemoryStatus::transition_allowed`（`crates/lingtai-types/src/model.rs:78–85`）拒绝 `Archived → Active / Pending / Conflict`，落库侧答 `IllegalTransition`，REST 面 422。
2. **归档行的复活正门是版本链回滚**：`rollback_memory`（`crates/lingtai-store/src/sqlite/memories.rs:470–525`，PG 在 `pg/memories.rs:447`）同一事务内先把当前行快照入链（reason `rollback to version N`），再用目标版本的快照整体覆盖内容字段——含 `status`。回滚端点 `POST /api/memories/{id}/rollback/{version_no}` 既有（`api/memories.rs:719–743`）。
3. **禁用确认的文案跟着不实**（两处）：详情页 `mem.st.archived.body`「禁用后该记忆不再参与检索，可在详情页再启用。」（`static/js/i18n.js:363`；英文 `:1388`「…it can be re-enabled on the detail page」）；审核页行内「归档」的确认正文 `rev.st.archive.body`「…禁用后不再参与检索，可在详情页再启用。」（`:455`；英文 `:1494`「…it can be re-enabled on the detail page」）——后一处是实现时由守卫全文扫出的（规格初稿只记了第一处）。
4. **既有浏览器级断言建立在死路上**：`scripts/ui-verify/suite-pages.cjs:620` 以 `#btn-enable` 出现等「批准后重读完成、提案行已归档」，`:636`「归档的提案行点「启用」走通用确认文案、不转 danger」。
5. **提案行的终态与它的版本链**：提案被批准应用后，提案行归档并保留提案指针——`apply_memory_proposal` 尾段先快照后改（SQLite `sqlite/memories.rs:767–774`，PG `pg/memories.rs:795–805`），提案行快照的 reason 是字面量 `"proposal applied"`（两处各自硬编码，`lingtai_types::reasons` 里没有对应常量）。目标行版本链的 reason 是 `reasons::EDIT_PROPOSAL_APPLY` / `DEPRECATE_PROPOSAL_APPLY`（`"edit proposal apply"` / `"deprecate proposal apply"`）。被驳回的提案行（审核页归档、批量驳回、REST）走通用 `set_status`，reason 是调用方给的串。
6. **版本链读面详情页已有**：`GET /api/memories/{id}/versions` 答 `[{version_no, actor, reason, at, snapshot}]` 升序（`api/memories.rs:661–714`），快照含 `status`；详情页 `reload()` 并行取本行、版本链与 scope 名（`memory-detail.js:148–163`），版本链取数失败降级 `[]`，渲染时按 `version_no` 降序（新在前，`:174`）。
7. **详情页对非在途提案行不显示任何提案标注**：`memory-detail.js:176` `propTags = isLiveProposal(m) ? (proposalTag(m) + targetPinnedTag(m)).trimEnd() : ""`——归档的提案行头部只有类型与状态 tag，来源行是指针链接（`sourceLink`）。已应用与被驳回看不出区别。
8. **审核页的提案 tag 不分状态**：`review.js:116` 对待审段与矛盾段的每一行渲染 `proposalTag(m)`；`proposalTag`（`common.js:80–82`）只看 `m.proposal_kind`，tooltip 恒为将来时「批准将改写 / 下线目标 #id」。矛盾段的行点「批准」走通用路径（`review.js:295` `row = fromConflict ? null : …`——不带前置条件键、只改本行）。带指针的行进得了矛盾段：`Pending → Conflict` 合法（矩阵只拒从 archived 出发）。
9. **提案应用的入口只有三个**，都汇到 `MemoryService::set_status_with_expectation` 的 apply 分支（`crates/lingtai-memory/src/service.rs:242–287`）：REST 单条 `POST /api/memories/{id}/status`（`api/memories.rs:601`，reason 缺省 `"status change via REST"`）、REST 批量 `POST /api/memories/status-batch`（`:541`，逐条复用单条路径，reason 缺省 `"status change via REST (batch)"`，Web UI 的批量恒发 `"review batch"`）、门面 `review_proposal` 的自动应用（`facade.rs:386`，actor `"auto"`、恒带「期望未置顶」、reason 是判定留痕 `auto:deprecate` 或 `auto:confidence>=N`）。`add_reviewed` 的置信度自动审（`service.rs:157`）进不到 apply 分支（写面拒绝带指针的行）；dream 与 ledger 调 `set_status` 的目标状态都不是 Active。
10. **应用事件现在带什么**：`memory.edit_applied` / `memory.deprecate_applied` 的 payload 是 `{proposal_id, target_id, actor, target_pinned}`（`service.rs:265–283`）——事后分不出「带键的知情批准」与「不带键的应用」，也没有调用方的 reason。订阅面里 `/api/events` 做 id 键投影，只留 `memory_id` / `target_id` / `memory_ids` / `trigger_at`（`api/events.rs:38`），MCP 订阅循环的 rest 网关经它取数、拿到的是投影后的 payload；**webhook 投原始 payload**（`webhook_sched.rs` 的 `deliver`，无投影），既有状态事件 `memories.approved` / `invalidated` 的 payload 本来就带调用方 `reason`；审计面 `GET /api/audit` 是超管门的全量 payload、无投影（`api/audit.rs:166`）。（规格初稿把 webhook 也写成「做 id 键投影」——任务审查对码纠正。）
11. **审计页摘要看不到治理位**：`static/js/audit.js:30–33` `brief()` 把 payload 的 JSON 截到 60 字符；应用事件的键序是 `proposal_id`、`target_id`、`actor`、`target_pinned`，两个 26 位 id 就把额度用完——`target_pinned` 要展开行才看得到。`/api/audit` 没有 payload 过滤参数（只有 kind / actor / 时间窗）。
12. **文案表与它的守卫**：`i18n.js` 2080 行（存量超 2000 行硬上限，拆表是独立重构）；键集守卫在 `crates/lingtai-server/tests/static_ui.rs`——两表键集相等（`:340`）、两表各自无重复键（`:353`）、`t()` 引用与字典键双向相等（`:370`）。`mem.btn.enable` 的唯一引用点是 `memory-detail.js:197`。

## 二、设计

1. **归档行的主操作是「恢复」**（详情页）。`archived` 行不再渲染「启用」，渲染「恢复」（`#btn-restore`）。「恢复」= 回滚到归档前最后一版：版本链新在前找第一条快照 `status` 在场且不是 `archived` 的版本；确认框写明三件事：将恢复为哪种状态与版本号；将撤回的归档后修改（归档行还能被编辑 / 置顶——每次都落新快照；标题 / 正文 / 标签的变化量，类型 / 所属范围 / 置信度 / 置顶位回到归档前，没改过就不出这一行——回滚的覆盖集里这些字段都按快照值覆盖）；归档原因（归档操作落的快照就是归档前那一版，它的 reason / actor 即归档的留痕）。自动提炼归档的行（归档快照的 actor 是 `dream`）另带警示「恢复后下一轮提炼可能再次归档；要长期保留，请在恢复之后再置顶」——不能写「同时置顶」：回滚连置顶位一起按快照覆盖，先置顶会被恢复撤掉（定向复审查出；§三）。确认后发既有的 `POST /api/memories/{id}/rollback/{version_no}`，提示「已恢复」并重读本行。没有这样的版本（版本链为空——含取数失败降级——或每条快照都是 archived / 缺 `status` 键）就不渲染「恢复」。wire 不变。
2. **已应用的提案行不提供「恢复」**。提案行版本链里有一条应用归档快照（版本的 reason 是 `"proposal applied"`）即已应用——看的是链上有没有，不是最新一条：已应用的提案行是归档行，详情页的置顶与编辑按钮对归档行也在，每次 PATCH 都落一条新快照（reason `edit via PATCH`），按最新一条判会把它翻回「未应用」并重新给出恢复入口（规格初稿的规则，实现时自查坐实、订正）。已应用是终局——目标行已被改写或下线，把提案行恢复成在途等于让同一次改写可以再发生一次；要撤销，去目标行的版本链回滚。终局在同页的版本链上也成立：已应用的提案行上，回到非归档状态的那些版本不提供「回滚到此版」——否则同页多一个能把已应用提案变回在途的入口，而回滚确认只比内容、看上去像一次无变化的内容回退（整分支终审量出）；归档后的内容修改（归档态快照）照常可回退，版本链卡片带一句说明。头部出「已应用」tag，tooltip 按提案类型以历史陈述点明当次对目标行做了什么、撤销去处（目标行之后经版本链回滚或矛盾裁决恢复启用时，现在时的「已被改写」不实）；来源行的指针链接指向目标行。
3. **提案行终态标注**（详情页头部，带提案指针的归档行）：版本链里有一条应用归档快照（reason `"proposal applied"`，见第 2 条）→ 「已应用」；否则 → 「未应用」。版本链为空时不出终态标注——判不出就不说。「未应用」的归档提案行照常有「恢复」：恢复后它重新进入待审面，确认框点明这一点。
4. **提案 tag 的 tooltip 按状态取**（`common.js` 的 `proposalTag`，审核页与详情页共用）：在途（pending）照旧是将来时「批准将改写 / 下线目标 #id」；其它状态上是「提案行已不在待审面——不会被应用，目标行不受影响」。详情页对带指针的非归档行也渲染提案 tag（现状不渲染）——矛盾态或启用态上带指针的行，指针由此有解释。归档的提案行头部渲染的是终态标注（第 3 条），不再出「⚠ 提案」。
5. **审计位**（服务端 additive）：应用事件 payload 加两个键——`expected_target_pinned`（知情位：请求带了前置条件键就是那个布尔值，没带是 `null`）与 `reason`（调用方给的 reason 原文）。入口怎么读：`actor` 为 `"auto"` 是自动审；人工面里 `reason` 是 `"review batch"`（Web UI 批量）或 `"status change via REST (batch)"`（REST 批量缺省）即批量面，其余是单条面。`/api/events` 的 id 键投影把两个新键滤掉（经它取数的 MCP rest 网关同样看不到）；webhook 投原始 payload，两个新键以 additive 形式到达 webhook 订阅方——与既有状态事件带调用方 `reason` 同类，不构成新的暴露类；审计面看得到。事件 wire 对订阅方只 additive。
6. **审计页摘要前置治理位**：两个应用类型的摘要不再走通用 JSON 截断——先是位 tag：`target_pinned === true` → 「目标已置顶」；`expected_target_pinned` 为 `true` / `false` → 「知情确认」，为 `null` → 「无知情确认」，键缺席（本批之前写入的存量事件）→ 不出；其后是「提案 <id 前 12 位> → 目标 <id 前 12 位>」。其它类型照旧。展开行照旧看全量载荷。
7. **`"proposal applied"` 单源**：提为 `lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED`，两后端 apply 尾段改用常量，types 的单元用例钉 wire 字面量（存量版本链可读）。前端在 `common.js` 导出同值常量 `PROPOSAL_APPLIED_REASON`，`static_ui.rs` 加一条源码标记守卫钉住它与 types 常量逐字一致。
8. **文案**：`mem.btn.enable` 退役（两表同删），`mem.st.archived.body` 改为「可在详情页恢复到禁用前的状态」，审核页行内「归档」的确认正文 `rev.st.archive.body` 同口径（「可在详情页恢复到禁用前的状态」）；新增恢复流程四键（按钮——确认框的确认键复用它、确认标题、确认正文、完成提示）、恢复未应用提案的备注一键、提案终态五键（未应用 tag 与其 tooltip、已应用 tag 与按类型分的两条 tooltip）、非在途 tooltip 一键、审计摘要四键；整分支终审修复与定向复审尾项再加九键（版本链终局说明、回滚确认的状态变化行、将撤回的修改一行、其中置顶位 / 类型 / 所属范围 / 置信度回到归档前各一键、归档原因、自动提炼警示）。
9. **保留 reason 的写面守卫**（服务端）：`"proposal applied"` 成了「已应用」的事实源，而通用状态路径的 reason 是调用方给的——经 REST 归档一条在途提案时冒用它，就能把一条未应用的提案行标成「已应用」。与写面保留 `lt:` 指针命名空间同款：状态裁决的通用路径（apply 分支之外）带上保留 reason 即 `Invalid`（单条面 400 且文案点名 reason、批量面逐条 `invalid`），行与版本链都不动；apply 事务写的是自己的 reason，不受影响。

## 三、边界

- 「恢复」只出现在归档行上。矛盾态的行在详情页没有状态按钮（既有）；启用态的行是「禁用」。
- 恢复就是回滚：归档态的当前行先再快照入链（版本链 +1，可再回滚）；回滚不发审计事件（存量）——本批把它从隐蔽入口提升成归档行的主操作，这个治理缺口随之升级，记 §七 首位。
- 恢复会撤回归档后的编辑（含置顶位——归档行可编辑 / 可置顶是存量行为）：确认框先列将撤回的修改；回滚路径不重嵌向量（存量缺口，本批多了一个触发入口），记 §七。
- 版本链的「回滚到此版」确认点明状态变化：回滚连同状态一起覆盖，目标快照的状态与当前不同就写明「状态也将由 X 变为 Y」；带指针的行回到待审 = 重新是在途提案，追加备注。
- 恢复后的状态取自快照——归档前是待审就回到待审、是矛盾就回到矛盾；带指针且回到待审的行重新是在途提案。
- dream 自动归档的行（merge / supersede / upgrade 的同轮对账都经 `set_status`、actor `dream`，带归档前快照）同样可恢复，但**恢复不构成翻案**：upgrade 面的对账每轮无条件重归档「未置顶的 episodic 原件」、没有翻案记忆（merge 面有 `filter_rejected`——早入者版本链里有归并落款的对不再重判），置顶是唯一豁免——恢复后的下一轮提炼可能再次归档。确认框对这类行带警示并点出置顶这条路；「恢复时自动置顶」记 §七。
- 「已应用」看提案行版本链里有没有应用归档快照：之后的置顶 / 编辑快照不改终局；已应用的提案行经版本链手动回滚到在途、再被驳回的，仍标「已应用」（历史上应用过——保守一侧：不给恢复入口，版本链上回到非归档状态的回滚也不提供）。
- 审核页没有归档段，不出「已应用 / 未应用」；列表页没有版本链数据，不加终态标注。
- 审计页只改摘要；`/api/audit` 不加 payload 过滤参数。
- 矛盾段提案行的「批准」按钮照旧（只把它自己转为启用），本批只把 tooltip 改成如实——按钮该不该在那儿记 §七。
- `i18n.js` 净增四十行（2080 → 2120；存量超限）。

## 四、验收口径（读数收口时填在 §六）

TDD：套件先行，在未改的实现上跑红（新断言红、既有断言绿），再改实现转绿。

**服务端**（`cargo test`，两后端等价矩阵随全量门）：

- `crates/lingtai-memory/tests/proposals.rs` 新用例 `applied_events_carry_informed_consent_and_reason`：知情位三态——带键 `true`、不带键（`null`）、自动审（`false`，actor `auto`，reason 是判定留痕）；`reason` 取调用方原文；两个应用类型同形（规格初稿写的是「扩展 `applied_events_carry_target_pinned`」——实现时另起一条用例，原用例不动）。
- `crates/lingtai-types/src/reasons.rs`：`PROPOSAL_ROW_ARCHIVED` 的 wire 字面量用例（存量版本链可读）与「非编辑类」判定。
- `crates/lingtai-server/tests/proposals.rs` 新用例 `applied_event_is_auditable_in_full_but_projected_for_subscribers`：同一个应用事件在审计面 `GET /api/audit?kind=memory.edit_applied` 是全量 payload（含知情位与 reason），在订阅面 `/api/events` 只剩 id 键投影（恰 `target_id` 一键）。规格初稿写的是「由既有投影用例守着」——既有用例不覆盖新键，补了这一条（写于实现之后，判别力由变异给，见 §六）。
- `crates/lingtai-memory/tests/proposals.rs` 新用例 `generic_status_path_rejects_reserved_applied_reason`（保留 reason 守卫）：在途提案行与普通行各带保留 reason 走通用路径 → `Invalid` 且文案点名 reason，行不动、版本链不增；正向对照——普通 reason 的归档照常，被驳回的提案行版本链里没有应用快照。
- `crates/lingtai-server/tests/proposals.rs` 新用例 `reserved_applied_reason_is_rejected_on_both_status_faces`：REST 单条面 400、批量面逐条 `invalid`；行仍是在途提案、版本链里没有应用快照。
- `crates/lingtai-server/tests/static_ui.rs` 加一条源码标记守卫 `archived_rows_restore_via_rollback_and_share_the_applied_reason`：`common.js` 导出的前端常量与 types 常量逐字一致；`memory-detail.js` 恰一个 `id="btn-restore"`、含 `/rollback/`、不再出现 `btn-enable`；`i18n.js` 两表不再有 `mem.btn.enable`、`mem.btn.restore` 两语都在；全文不再有「可在详情页再启用」/「can be re-enabled on the detail page」（两处禁用确认文案一起守）。

**浏览器级**（`scripts/ui-verify/suite-pages.cjs` 详情页段尾新增一段；`suite-console.cjs` 审计段尾）：

1. **已应用的提案行**（详情页）：批准落地后头部带「已应用」tag、tooltip 以历史陈述点明当次改写了哪个目标行与撤销去处（不出现在时的「已被改写」）；不带「提案」tag；既无「恢复」也无「启用」按钮；版本链上回到非归档状态的那些版本没有「回滚到此版」、归档态快照照常有、卡片带说明；之后被置顶、改标题（版本链多出非应用快照）仍标「已应用」。既有两条随动——「批准后的提案行不再带提案标注」改为「带『已应用』」，「归档的提案行点「启用」走通用确认文案」退役（死路没了）。
2. **被驳回的提案行**：经 REST 归档一条在途提案 → 详情页头部「未应用」tag；有「恢复」无「启用」；点「恢复」→ 确认正文点明恢复后重新进入待审面、带版本号与状态名、不转 danger；确认 → 发的是回滚请求（不是 `/status`）且 200，行回到待审、头部重新带「提案」tag、不出终态标注，审核页待审面出现该行，提示「已恢复」。
3. **普通归档行**：经 REST 归档一条启用行，再经 REST 编辑一次（归档行可编辑，编辑落一条归档态快照、成为版本链最新一条）→ 详情页有「恢复」无「启用」；确认正文写明恢复为「启用」与**归档前那一版**的版本号（不是最新一条——恢复目标要跳过归档态快照）；确认正文另点明将撤回归档后的修改（标题、置信度与置顶位——夹具在归档后置顶并改标题与置信度；没变的类型与所属范围不点名）与归档原因（夹具的归档原因带尖括号 / & / 引号，按原字显示——证明确认框正文只转义一次），人工归档的行不出自动提炼的警示；确认 → 回滚 200（请求的版本号同）、行回到启用、无「恢复」按钮；全程没有 `/status` POST。（「归档后编辑」的夹具是变异分析时补的：在那之前「跳过归档态快照」只有 route 改写形态下的负向断言——快照都是归档态 → 不出「恢复」——守着；补的是混合形态——链上既有归档态快照又有非归档快照时选对版本、回滚请求与恢复结果对得上的端到端证据。变异「取新在前第一条不管状态」在补之前实跑已被那条负向断言杀——控制者起初判断它「预期存活」是错的。）
3b. **归档后类型与所属范围都变过的行**（定向复审尾项补的夹具）：按来源落库建一行 → 归档 → 经按来源落库的更新分支改所属范围（PATCH 不经 scope、详情页没有改范围的入口；该分支按请求值写类型，所以先改范围）→ 经 PATCH 改类型 → 确认正文点名「类型回到归档前」与「所属范围回到归档前」；确认恢复后两字段确实回到归档前（证确认框点名的撤回确实发生——这条钉的是服务端回滚事实，不是前端变异的杀点）。

4. **禁用确认文案**（两处）：启用行详情页点「禁用」→ 确认正文含「恢复」、不含「再启用」；审核页待审段行内点「归档」→ 同（只读文案后取消，不发请求）。
5. **没有可恢复的版本**：把该行版本链应答改写成两种形态——空链（取数失败的降级同形）与每条快照都是归档态 / 解析失败——详情页都不出「恢复」（也不出「启用」）；同一行放行真实版本链后「恢复」回来（对照，证明红是改写造成的）。规格初稿写的是「直插一条无版本记录的归档行」——直插要停服起服、会打乱后面的审核页段，改用 route 改写（R-13-5）。
5b. **自动提炼归档的行**：版本链应答改写成归档快照 actor `dream`、reason `upgraded to …`（浏览器级造不出 dream 的归档留痕——REST 的 actor 是账号）→ 恢复确认带归档原因与「可能再次归档、要长期保留请在恢复之后再置顶」的警示（不说「同时置顶」——先置顶会被恢复撤掉，R-13-16）、不转 danger；放行真实应答后警示消失（对照）。
5c. **版本链的回滚确认**：带指针的归档行点新在前第一条「回滚到此版」（最近一次归档落的待审态快照）→ 确认正文含「状态也将由「禁用」变为「待审」」与「重新进入待审面」的备注；取消不发请求。
6. **矛盾态的提案行**：在途提案经 REST 置矛盾 → 审核页矛盾段该行的提案 tag tooltip 不含「批准将改写目标」、含「不会被应用」；详情页头部带提案 tag、tooltip 同。
7. **审计页摘要**：种两类应用事件——知情批准置顶目标上的提案（`target_pinned: true`、知情位 `true`）与不带键批准（知情位 `null`）；筛「编辑提案已应用」→ 对应行的摘要带位 tag 与提案 / 目标短 id，位 tag 的有无与正反逐条对上；展开行载荷含 `expected_target_pinned` 与 `reason`（Web UI 审核页的批准恒发 `reason` `review batch`）；把应答改写成存量形态（键缺席）的一行不出知情 tag。规格初稿写的是三类（含「Web UI 批量批准」一类）——批量面的 reason 只是调用方给的串，已由 REST 层分流用例覆盖，浏览器级不另种（R-13-6）。
8. **英文文案**：切到英文后「恢复」按钮与「已应用」tag 是英文（防漏译上屏裸键）。

红证据（套件先行，在未改的实现上跑）与变异清单见 §六。变异判决口径同批 N 十一 / 十二级（点名用例或页面套件里至少一条断言 FAILED = killed；只有异常红 = ERROR；汇总行的失败数大于零而取不到失败项 = ERROR，不许静默判存活）。

## 五、对标（产品事实未取一手文档的标「推断」）

| 面 | 业界做法 | 本仓现状（批 N 十二级之后） | 修正 |
|---|---|---|---|
| 归档后的恢复入口 | 主流产品把归档做成可逆动作，入口叫「恢复」（Notion 归档页面的 Restore、Confluence 归档页面的 Restore、Jira 归档 issue 的 Restore——推断）；Gmail 的「移出归档」是同一语义。恢复的是归档前的整体状态，不是只翻一个状态位 | 详情页给归档行一个「启用」按钮，点了必答 422；真正的恢复路径（版本链逐行「回滚到此版」）要用户自己找对版本 | 归档行的主操作改成「恢复」= 回滚到归档前最后一版，确认框写明恢复成什么、将撤回归档后的哪些修改、归档原因，自动归档的行警示会被重判；「启用」退役，禁用确认文案不再说「可再启用」。业界是「归档即冻结 + 只翻状态位的恢复」，本仓归档对象仍可编辑、dream 会重判——多出来的这两面记 §七（显式恢复状态转移） |
| 已执行的动作 | 已合并的变更不提供「重开」——要撤销走 revert（GitHub 已合并的 PR 不能 reopen、GitLab 同——推断）；MediaWiki 的恢复是回到某一历史版本，同样以「目标态」为准 | 提案行应用后归档，与被驳回的提案行长得一样；若给归档行恢复入口而不区分，已应用的提案会被恢复成在途、同一次改写可再发生一次 | 「已应用」是终局：头部标注、不提供恢复，tooltip 指去目标行的版本链；终局在同页的版本链上也成立——回到非归档状态的回滚不提供（成熟系统不会在同一页面留一个能把它变回 open 的回滚——推断）；「未应用」的可恢复，确认框点明恢复后重新待审；回滚确认一律点明状态变化 |
| 历史对象上的说明文字 | 对象不在可操作状态时，界面用「现在时 / 过去时」如实说明它现在能做什么（推断——各产品的灰态说明） | 提案 tag 的 tooltip 不分状态，恒为「批准将改写 / 下线目标」；矛盾态的提案行点「批准」其实只改自己 | tooltip 按状态取：在途将来时照旧；其它状态说明不会被应用、目标行不受影响 |
| 越权 / 越过保护的留痕 | 管理动作的审计条目把「谁、经哪个入口、是否知情」作为可直接读到的字段，越权类信号是一等信号、可筛选（GitHub 组织审计日志、企业 SIEM 的 admin-bypass 事件——推断） | 应用事件只有 `target_pinned`；知情与否、调用入口事后分不出；审计页摘要 60 字符截断把这一位截掉，要展开才看得到 | 事件 additive 带知情位与调用方 reason；审计页对两个应用类型把治理位前置到摘要；按位筛选留 §七 |

## 六、执行轨迹与门（收口记档；账本 `.superpowers/sdd/2026-12-21-archive-restore-proposal-audit/progress.md` 不入库）

（在飞——收口时填。）

## 七、后续账（未开工）

1. **回滚不发审计事件**（整分支终审提首位）：恢复（回滚）在 `/api/events`、webhook、审计页都没有痕迹，只有版本链——本批把它从隐蔽入口提升成归档行的主操作，而「恢复未应用的提案」会让一条提案重新进入待审面、可再次被批准并改写目标；与「每个动作进事件流」的原则有缺口。加事件 kind 涉及审计白名单、种类目录两语与订阅面投影，独立小批。
2. **显式的「恢复」状态转移**（长期方向）：业界把取消归档做成只翻状态位的可逆动作、归档对象期间不可编辑，所以不存在「恢复会丢归档后编辑」；本仓状态机拒绝 `archived → active`、把回滚当复活正门，派生出「恢复撤回归档后编辑」「dream 重判」「回滚不重嵌向量」「回滚不发事件」四条。一条留痕的 `Archived → Active` 转移（落快照 + 发事件 + 同步索引与向量）能一次收掉；回滚留给内容回退。
3. **dream upgrade 面的翻案记忆**：对账每轮无条件重归档未置顶的 episodic 原件（merge 面有 `filter_rejected`）；「恢复时自动置顶」要不要做——置顶是人定的常驻语义，自动置顶会把人工位用作机器豁免，待裁。确认框的警示只看最近一次归档的留痕：dream 归档 → 恢复 → 人工再归档 → 再恢复的行不出警示，而 upgrade 面照样重判（窄路径）。
4. **回滚不重嵌向量**（存量缺口，本批多了一个触发入口）：恢复「归档后被编辑过」的行后，向量仍是编辑后内容的嵌入，直到下次回填。
5. **恢复 / 回滚的前置条件与服务端守卫**：恢复请求没有「期望仍为归档态」的前置条件（对比批准面的 `expected_target_pinned` → 409），并发下后到者会把先到者恢复后的编辑覆盖回旧快照；已应用的提案行只在详情页不提供回到在途的回滚，REST 回滚端点不拦。
6. **「已应用」事实源的结构化**：现在靠版本链 reason 的精确匹配（自由文本字段上的 magic value），本批为此加了两道守卫（通用路径拒绝保留 reason、守卫钉判法）才站住；更稳妥的是在 apply 事务写的归档快照上加结构化标记（快照 JSON 已有 additive 先例），前端按结构化键判、reason 只作展示。
7. **应用事件的一等入口枚举**：本批的入口靠 `actor` 与 `reason` 读（§二-5）；服务端打标的入口枚举要给 `set_status_with_expectation` 扩形（门面两个方法、REST 两处、自动审一处与测试调用点随动），出现第二个需要入口的调用方时一并做。
8. **审计位按值筛选**：`/api/audit` 加 payload 过滤（如「只看目标已置顶的应用」「只看无知情确认的应用」）——两后端 JSON 取值方言不同（SQLite `json_extract` / PG `->>`），独立批次。
9. **purge 的 payload 匿名化口径**：只对 `user.*` 族；应用事件 payload 内嵌的 `actor` 与本批新增的 `reason`（调用方自由文本）在抹除后原样保留——不是新的暴露类（`memories.approved` / `invalidated` 早已带调用方 reason），同一个 payload 上多了一个同类键，与内嵌 `actor` 一起裁。
10. **矛盾段提案行的「批准」按钮**：只把提案行自己转为启用、不应用提案，产出一个带提案指针的启用态行；按钮该不该在那儿，随「带指针的启用态行怎么处置」一起裁。
11. **列表页的提案行终态标注**：列表面没有版本链数据；要标注得在列表 DTO 上回填或列表页逐行取版本链。
12. **角色呈现**：详情页「恢复」「禁用」「批准」都要求 Admin，非 admin 看得到按钮但点了 403——与被退役的 422 死路同类，只是换了错误码（跨面存量；`init()` 已返回 `profile.is_super`）。
13. **预弹框 GET 无超时 / busy 态**（批 N 二级存量第三条）：点「批准」到确认框出现之间按钮无进行态、重取无超时——`api.js` 没有 AbortController，跨面。
14. `i18n.js` 拆表（存量超限，本批净增四十行）。
