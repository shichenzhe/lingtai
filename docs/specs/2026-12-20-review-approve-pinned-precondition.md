# 批 N 十一级：审核页批准入口的知情确认——单条 / 批量批准接置顶前置条件

> 状态：规格（2026-12-20；基线 main `42bbf2ab`；分支 `review-approve-pinned-precondition`；实施计划 `docs/superpowers/plans/2026-12-20-review-approve-pinned-precondition.md`）。

承批 N 四级规格 §七 第 2 条（审核面两入口与 status-batch 接前置条件 + 置顶可见性，`docs/archive/specs/2026-12-18-pinned-apply-precondition.md`）、批 N 二级规格 §六 的 F-8 / F-10 / F-12（审核面其余批准入口的同等可见性、deprecate 提案的动词、`.side-h` 可选 `flex-wrap`，`docs/archive/specs/2026-12-17-webui-pinned-followups.md`）。批 N 八级规格 §七 第 2 条把这一组列为「不变」。

## 一、事实（落笔前逐一核过；行号取自基线 main `42bbf2ab`）

1. 单条面已有知情确认的前置条件：`POST /api/memories/{id}/status` 的 `SetStatusRequest.expected_target_pinned: Option<bool>`（`crates/lingtai-server/src/api/memories.rs:459–466`）→ `Lingtai::set_status_with_expectation`（`:570–572`、`crates/lingtai-memory/src/facade.rs:254–263`）。服务层语义（`crates/lingtai-memory/src/service.rs:230–294`）：`pending 提案行 × target=Active` 走单事务 apply 并把期望带进去，不符答 `Stale`（REST 409）；落到通用路径还带期望 → `Invalid`（400）——「拒而不静默忽略」。自动审的应用恒带 `Some(false)`（`facade.rs:386`）。
2. 批量面没有这个键：`StatusBatchRequest { ids, status, reason }`（`api/memories.rs:468–475`）；循环里放行的行一律 `lt.set_status(id, target, …)`（`:519`）——在途提案行经此进 apply 分支、不带期望，**置顶行上的提案随批量批准直接应用**。失败项是 `{id, ok:false, error}`（`:523–525`），没有结构化码。既有用例 `crates/lingtai-server/tests/batch_status.rs`（三条：逐条上报 / 上限与空体 / 行级门）。
3. 详情页已是知情确认：`crates/lingtai-server/static/js/memory-detail.js:321–347`（弹框前重取本行、让位守卫、确认键「批准」、目标置顶转 danger、带 `expected_target_pinned`）、409 时提示并重读本行（`:354–361`）。
4. 审核页两个批准入口都不是：`crates/lingtai-server/static/js/review.js` 的 `setStatus`（`:273–293`）用通用确认正文、不带键；`batchSetStatus`（`:298–327`）请求体 `{ ids, status, reason }`。`docs/api.md:96` / `docs/api.zh-CN.md:96` 如实记着「审核页的批准入口与 status-batch 不带该键」。
5. 审核页行数据自带置顶位：列表接口对提案行回填 `proposal_target_pinned`（`api/memories.rs:962–990`，目标行一次批取）；行上的「目标已置顶」tag 即取自它（`review.js:109`、`static/js/common.js:80`）。它是**加载时**的值。
6. 批准入口普查：Web UI 两页（详情页、审核页）+ REST 两面（单条、批量）；MCP 工具与 CLI 没有 status 翻转入口（`status-batch` / `set_status_with_expectation` / `.set_status(` 在 `crates/lingtai-mcp/src`、`crates/lingtai-cli/src` 的生产段零命中）。自动审一条路。
7. 裁决键盘流看不到置顶态：队列行（`review.js:198–222`）不显示左右栏的置顶态，只有展开后的侧卡带「置顶行」tag（`sideCard`，`:150–167`）；键盘流（`:380–433`）选中未展开的行按 1 / 2 即执行「留左 / 留右」——留右 = 弃置置顶旧条。
8. 提案动词不准：`rev.proposal.tip`「批准将改写目标 #{id}」（`static/js/i18n.js:411` / `:1425`）对 edit 与 deprecate 提案同用；DTO 的 `proposal_kind` ∈ {`edit`, `deprecate`}（`crates/lingtai-server/src/api/mod.rs:680`）。
9. 前端错误体约定可带 `code`：`ApiError` 挂 `status` / `code` / `field` / `body`（`static/js/api.js:8–17`）；i18n 三道守卫在 `crates/lingtai-server/tests/static_ui.rs:340` / `:353` / `:370`（两语键集一致、键唯一、键被引用且引用的键存在）；置顶面的浏览器级断言在 `scripts/ui-verify/suite-pages.cjs:296` 起的 C2 段。

## 二、设计

1. **批量面加可选键**：`StatusBatchRequest` 加 `expected_target_pinned: Option<bool>`（通告式 additive）。语义 = 单条面同义，但**只作用于「本次是批准在途提案」的条目**（预取到的行是 pending 提案行 × target=Active）；其余条目忽略该键——批里的行是异构的（普通待审行与提案行混选），调用方无法逐条声明，照单条面那样拒绝会让整批普通行失败。不带键 = 与此前逐位相同。判定单源：`lingtai_types::model::proposal_approval_of(row: &Memory, target: &MemoryStatus) -> Option<ProposalKind>`（pending 提案行 × target=Active 时给出提案类型，其余 `None`）——服务层 `set_status_with_expectation` 的 apply 分支改用它判（原来是同一条内联条件，重构等价由 `tests/proposals.rs` 既有 21 条守），批量 handler 用同一个函数决定期望键对哪一条生效（两处各写一遍会漂移）。
2. **失败项加结构化码**：批量结果里 `ok:false` 的项加 `code`（`forbidden` / `not_found` / `invalid` / `illegal_transition` / `stale` / `error`；`forbidden` 出自行级门的字面量，其余按 `CoreError` 变体映射、`Db` / `Io` 落兜底 `error`；`error` 原文不变）。前端按 `code` 计数「置顶态已变」的条目，不解析文案。
3. **知情确认抽成共享函数**（`common.js`）：`isLiveProposal(m)` 与 `proposalApproval({ id, m, stale })`——弹框前重取本行（置顶位随本行回填、不触目标行 recency；重取失败沿用调用方给的加载时值）、按提案类型取文案、目标置顶转 danger，返回 `{ expected, pinned, body, danger, okText }`（`body` 是整段确认正文）；让位由调用方的 `stale()` 判（本次点击已被更新的一次取代，或已有弹框开着）。详情页改用它，行为逐位不变（C2 段既有断言守）。
4. **审核页单条批准**：行是在途提案且 status=active → 走共享确认、请求带键；409 → 提示「置顶状态已变化」并重读本页。普通待审行与 conflict 段照旧。
5. **审核页批量批准**（status=active 时）：
   - 选中的在途提案里，目标置顶的（当前页的行按加载时的置顶位）**不进批量**：确认正文第一行报**实际发出**的条数（被排除的不计；整分支终审后订正——初版的第一行取点击时刻的快照、含被排除的条目，与第三行自相矛盾），再点明「k 条的目标是置顶行，不随批量批准——请逐条点行内「批准」或打开详情页裁决」（终审后指引补上行内入口），确认转 danger；选中的只有这一类时不发请求，直接给这句提示。取消确认时选中态保留（选择集在页面状态里）；确认后与此前一样清空整个选中集——被排除的那 k 条靠重读留在待审面。
   - 其余在途提案随批量，请求带 `expected_target_pinned: false`（批里没有「目标未置顶的在途提案」时不带键——wire 逐位不变）；确认正文点明「其中 n 条是在途提案——批准会改写或下线目标行」（n 含被排除的那 k 条），不转 danger。
   - 结果里 `code === "stale"` 的条目单独提示「m 条的目标置顶状态已变化、未批准——列表已刷新，请逐条裁决」并重读，不计进通用的失败计数；其余失败照旧报「成功 a 条、失败 b 条」（a、b 都按实际发出的条数算）；stale 与成功混合时成功的条目照样报数（终审后补——此前这个形态只出 stale 提示，另一条成功与否不可见）。
   - **跨页选中**（任务审查后补）：待审段的选择集跨页保留，原先的判法只扫当前页的行——跨页选中的提案行不被排除、不带期望键，当前页没有别的提案时批里不带键，别页选中的置顶行提案会随批量被直接应用。现在批量前对不在当前页行里的选中条目逐条重取（`GET /api/memories/{id}`）后再判提案与置顶位，当前页的行仍用加载时的置顶位；任一条重取失败则整批不发、提示刷新后重试（状态未知的行不进批量；提示不报条数——读到第一条失败就中止）；重取期间被更新的一次批量点击取代（`batchSeq`）、或已有弹框开着时让位——两道让位互为纵深，单独失效时另一道兜住、可观察的行为不变。
6. **裁决键盘流的可见性**：队列行的左右 id 单元格对置顶的一侧带「置顶行」tag（数据已在 `/api/conflicts` 的 `left_memory` / `right_memory` 里，零新请求）；`.side-h` 加 `flex-wrap`。
7. **提案动词**：`rev.proposal.tip` 拆成 `rev.proposal.edit.tip`「批准将改写目标 #{id}」与 `rev.proposal.deprecate.tip`「批准将下线目标 #{id}」，共享函数与 `proposalTag` 的 tooltip 按 `proposal_kind` 取键（缺 kind 时回落 edit 文案）。批量确认里的「改写 / 下线」用新键 `rev.batch.proposal.tip`。

## 三、边界

- **判定单源里的 `row.status == Pending` 是纵深防御**：存储层 `apply_memory_proposal` 自带 pending 校验，归档臂上两条路径的拒绝同变体 `IllegalTransition`、只有文案不同；真实的行为差异在单条面非在途提案行带键（400 对 422）与 conflict 提案行批量启用（成功对 `illegal_transition`），由 `non_pending_proposal_rows_take_the_generic_path` 三臂守。
- **重构的一处异常路径窄缝（已关闭）**：初版把读行提到目标状态判定之前——「目标非 Active × 带键 × 存储读失败」时基线答 400、初版答 500（裁定 R-11-5 接受过：读成功时逐位等价、两种应答都是拒绝）；整分支终审 Minor 6 之后恢复了「目标非 Active 不读行」的短路（判定仍在单源里，短路只决定要不要读），应答与读次数都回到基线。

- 不带键的批量批准与此前逐位相同（含置顶行上的提案被应用）——curl 调用方与老前端不受影响；新前端对老服务端：键被忽略，置顶行提案仍被前端排除在批量外，单条带键但服务端不检查（降级为无前置条件，与冻结契约第 14 条同型）。
- 键在批量面只对在途提案条目生效（忽略而非拒绝），单条面不变（仍 400）。
- 并发：加载后目标被置顶 → 该条 `stale`，其余条目不受影响（批量恒 200、逐条上报）；预取与执行之间提案行被并发批准 → 该条按通用路径报错（带键时是 `invalid`「expected_target_pinned applies only to approving a pending proposal」；不带键时是 `illegal_transition`——提案行经 apply 已归档，归档行不能直接启用），可接受——并发下该条本来就不该再批。反方向有一个毫秒级的窄窗记在 §七（非在途提案行在两次判定之间被并发转回 pending）。
- 置顶行上的提案在批量面恒不进批量：知情批准走详情页或审核页单条入口（带重取与 danger）。
- 不做：`/status` 对目标行再判 Admin（批 N 五级 §七 第 2 条——入站已拒、读路径已随批 N 六 / 七级收口、apply 有同 scope 守卫，只剩存量伪造行的存在性探测，并入「存量伪造行巡检」一起裁）；批 N 二级 §六 的存量三条（归档行「启用」422 死路、归档提案行「已应用」标注、预弹框 GET 的 busy 态）另批。

## 四、验收口径（读数收口时填在 §六）

- TDD：先写用例再实现；新断言配的变异在修前尖端上实跑。改动前跑红（基线 `42bbf2ab` 的前端 + 最终套件；二进制是本批工作树构建的，起跑前 `strings` 核过内嵌的静态根）：页面套件 118 / 142——26 条新断言里 24 条红（另两条是普通待审行的不变性断言）、其余全绿、无截断。此前的两轮红：跨页修复前（`973794dd` 的前端）134 / 139、5 条跨页断言红；终审修复波次套件先行（实现未改）138 / 142、4 条红都是确认正文第一行的条数。
- 服务端（`crates/lingtai-server/tests/batch_status.rs`，共 6 条）：
  1. 新用例 `batch_carries_pinned_precondition_for_proposal_rows_only`——批量带 `expected_target_pinned: false`：目标置顶的在途提案 → 该条 `ok:false, code:"stale"`、文案点明期望，提案留 pending、目标正文与置顶位不动；同批普通待审行照常 active（键被忽略、不报 `invalid`）；同批目标未置顶的在途提案照常应用。不带键：目标置顶的在途提案照常应用（与此前逐位相同）、置顶位保留。
  2. 新用例 `non_pending_proposal_rows_take_the_generic_path`（服务端任务审查后补）——非在途的提案行（指针还在）不算批准、带键也走通用路径：归档的提案行带键批量启用 → `illegal_transition` 且拒绝文案出自通用路径；单条面带键 → 400；conflict 的提案行（经 `POST /status {"status":"conflict"}` 造出）带键批量启用 → 成功、提案行转 active、目标不动。
  3. 新用例 `batch_informed_approval_applies_a_proposal_on_a_pinned_target`（整分支终审后补）——批量带 `expected_target_pinned: true` = 知情批准置顶行上的提案：提案应用、目标改写、置顶位不动、提案行归档（apply 的既有语义）；键的值不是布尔 → 422 且零副作用。
  4. 既有两条各加一行 `code` 断言：幽灵 id → `not_found`；越权 → `forbidden`。
  5. 判定单源是纯重构：`tests/proposals.rs` 21 / 0（含批 N 四级的 `status_expected_target_pinned_answers_409_on_mismatch`）、`lingtai-memory --test proposals` 19 / 0 照过。
- 前端（`scripts/ui-verify/suite-pages.cjs`，页面套件 116 → 142；C2 段末新增一段 25 条 + 段 9 一条 = 26 条新断言；新段顶层标识符带 `rv` / `x` 前缀避开既有声明）：
  5. 审核页单条批准在途提案（目标未置顶）：确认正文点明目标、确认键「批准」、不转 danger；弹框前重取本行恰一次、不回查目标行；请求体 `{"status":"active","expected_target_pinned":false}`。
  6. 审核页单条批准目标置顶的提案：确认正文带置顶提示、转 danger；请求体带 `expected_target_pinned: true`，提案应用。
  7. 审核页单条批准普通待审行：通用文案、不转 danger；请求体 `{"status":"active"}`（wire 逐位不变）。
  8. 409：弹框前重取说「未置顶」、重取到确认之间目标被置顶 → 请求带确认时看到的置顶态（`false`）、服务端答 409 → 页面提示并重读本页，行上带「目标已置顶」tag。
  9. 加载后目标才被置顶 → 弹框前重取拿到置顶态：确认带置顶提示、转 danger、请求带 `true`、提案应用。
  10. 批量批准（选中 = 普通行 + 目标未置顶的提案 + 目标置顶的提案）：确认正文三行（第一行报实际发出的条数）、转 danger；请求体 `ids` 不含置顶行提案、带 `expected_target_pinned: false`；置顶行提案重读后仍在待审面、目标未被改写，未置顶目标的提案已应用。
  11. 批量（只有目标未置顶的提案）：确认正文报在途提案条数、不转 danger。
  12. 批量 stale：加载后目标才被置顶 → 该条 `stale`，页面只出一条提示（不分成败样式一并数）并重读，提案仍在途。
  13. 选中的只有目标置顶的提案：不出确认框、直接提示「不随批量批准」、未发批量请求。
  14. deprecate 提案的确认正文是「批准将下线目标 #id」、不含「改写」。
  15. 审核页连点让位（确认路径——确认框按 id 复用同一个实例，取消路径对让位守卫失效不敏感）：重取期间连点两次「批准」→ 第二次点得下去、一次确认只发一次状态请求、之后不复开。
  16. 跨页选中 ×5（前端任务审查后补）：第 1 页选未置顶目标的提案 + 普通行、第 2 页选置顶目标的提案 → 确认正文点明两类条数、转 danger；只重取不在当前页的选中条目（当前页的行不回查）；请求体不含别页的置顶行提案、其余提案带「期望未置顶」、别页那条仍在途；当前页只选普通行（不带键的形态）时别页选中的置顶行提案不进批量、仍在途、目标未被改写；不在当前页的选中条目重取失败 → 整批不发（提示、不出确认框、未发请求）。
  17. 裁决队列行未展开时置顶的一侧带「置顶行」tag（恰一个）。
  18. 详情页 C2 段既有断言全部照过（共享函数抽取后行为不变）。
  19. 批量里一条 stale、一条成功 → stale 单独提示，成功的条数照样报数（整分支终审后补）。
  20. 提案 tag 的 tooltip 按类型取动词——下线类「批准将下线目标」、编辑类「批准将改写目标」（整分支终审后补）。
  21. 重取不在当前页的选中条目期间连点批量 → 一次确认只发一次批量请求、不出「读取失败」提示、之后不复开（整分支终审后补；守住 `batchSeq` 让位守卫）。跨页夹具的翻页等待在同一次修复里加固：先等页码文本变成期望页、再等目标行在场（原先只等行——翻回用的锚点与别页那条同在第 2 页，等待在旧 DOM 上空转）。
- 变异清单与判决收口时填 §六。
- 门：全量门 + ui-verify（`--build`，两形态三套件）+ `static_ui` 的 i18n 守卫。

## 五、对标（产品事实为「推断」的未取一手文档；标准语义凭记忆引述、未重取原文）

| 议题 | 业界做法 | 本仓改前 | 本批 |
|---|---|---|---|
| 批量入口对不满足条件的条目 | GitHub 批量合并：不满足要求的逐条报错、其余照合【推断】；Gmail 的批量操作不弹确认框、靠「已选中 N」计数与操作后的撤销【推断——整分支终审的意见，与初稿「确认写明影响数量」的印象相反，两边都没取一手文档】 | 批量批准一视同仁，置顶行上的提案随批应用 | 置顶行上的提案不进批量并点明条数；其余提案带前置条件，状态变了的逐条上报 |
| 破坏性动作的确认 | GitHub 删库：要求输入仓库名、按钮是具体动词【取到——批 N 二级账本】 | 详情页点明对象与保护态；审核页不点 | 三个入口同一份确认逻辑 |
| 前置条件的表达 | HTTP 条件请求（`If-Match`）：不符答 412、由调用方重读重试【标准语义，凭记忆引述】 | 单条面已如此（409） | 批量面补齐；失败项带结构化码。答 409 而不是 412：冻结契约第 14 条定的是 409（同属「与目标资源当前状态冲突」），批量面随单条面 |
| 被跳过项的去向 | 成熟产品点名被跳过的条目、提供撤销、审计面记下操作依据【推断，终审补充】 | 无 | 被排除的置顶行提案只报条数、留行内「目标已置顶」tag 供用户自己找；撤销靠版本链逐条 rollback；审计事件只记 `target_pinned`——三点都记后续账（§七） |

## 六、门与审查链

（收口时填。）

## 七、后续账

1. 批 N 二级 §六 的存量三条：归档行「启用」按钮是 422 死路、归档提案行缺「已应用」标注、预弹框 GET 无 busy 态。
2. 批量面的逐条期望：现在置顶行上的提案在批量面恒不进批量（知情批准走单条）；将来若要在批量里也知情批准，请求体要能逐条声明。
3. `/status` 对目标行再判 Admin（批 N 五级 §七 第 2 条）：评估为不单做，并入「存量伪造行巡检」一起裁（§三）。
4. 跨页重取的三个边角（整分支终审 Minor 2）：重取期间 `ids` 是点击时刻的快照（期间取消勾选的行仍会被批准、期间新勾选的别页行不会被重取）；串行 n 次单条读且无 busy 态（远程部署可达数秒）——并行 + 按钮 busy，或重取后按当前选择集重算；404 与其它失败不区分——别页的幽灵选中（行已被删 / 归档）会让每次批量都「读取失败」直到整页刷新（基线是进批量报 `not_found` 后清空自愈，一个小的回归面），404 是「确定不在」、可安全剔除并提示。
5. 批量预判与执行重判之间的反向窄窗（整分支终审 Minor 7）：非在途提案行在两次判定之间被并发转回 pending 时走不带键的通用路径，apply 无前置条件——毫秒级、需要 REST 直接操作，记档。
6. 审计留痕缺「是否知情 / 经哪个入口」（整分支终审 Minor 8）：applied 事件只有 `target_pinned`，事后分不出「带键的知情批准」与「不带键的应用」、批量与单条——事件 additive 加 `expected_target_pinned`（null = 无知情确认）与入口标记。
7. 批量确认的产品面（整分支终审建议 1）：被排除的置顶行提案点名（列标题）；在途提案分报「改写 x 条 / 下线 y 条」（下线更重，不宜合报）。
8. conflict / archived 段的提案行 tooltip 仍说「批准将改写目标」，而那里的「启用」走通用路径、只改它自己（整分支终审 Minor 9）——与批 N 二级 §六 的「归档提案行缺『已应用』标注」一并处理。
9. 没有断言守着的点：`.side-h` 的 `flex-wrap`（纯视觉一行）；让位条件的 `dialog[open]` 半边（纵深——另一道守卫兜住）；服务端 `code` 的 `invalid` / `error` 两值无用例（前者仅并发可达、后者是存储故障的兜底）。
10. 管理控制台套件「新建团队：清单与右侧信息条显示名称 + 代码」的时序依赖（`suite-console.cjs` 在 `waitClosed()` 之后立即读清单、不等刷新；本批浏览器级全套的第一轮 708 / 709 就是它偶红，重跑全绿）——加一个等待。非本批改动面。
