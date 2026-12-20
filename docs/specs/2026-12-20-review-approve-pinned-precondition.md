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
2. **失败项加结构化码**：批量结果里 `ok:false` 的项加 `code`（`forbidden` / `not_found` / `invalid` / `illegal_transition` / `stale` / `error`，按 `CoreError` 变体；`error` 原文不变）。前端按 `code` 计数「置顶态已变」的条目，不解析文案。
3. **知情确认抽成共享函数**（`common.js`）：`isLiveProposal(m)` 与 `proposalApproval({ id, m, stale })`——弹框前重取本行（置顶位随本行回填、不触目标行 recency；重取失败沿用调用方给的加载时值）、按提案类型取文案、目标置顶转 danger，返回 `{ expected, pinned, body, danger, okText }`（`body` 是整段确认正文）；让位由调用方的 `stale()` 判（本次点击已被更新的一次取代，或已有弹框开着）。详情页改用它，行为逐位不变（C2 段既有断言守）。
4. **审核页单条批准**：行是在途提案且 status=active → 走共享确认、请求带键；409 → 提示「置顶状态已变化」并重读本页。普通待审行与 conflict 段照旧。
5. **审核页批量批准**（status=active 时）：
   - 选中的在途提案里，目标置顶的（按加载时的置顶位）**不进批量**：确认正文点明「k 条的目标是置顶行，不随批量批准——请逐条打开详情页裁决」，确认转 danger；选中的只有这一类时不发请求，直接给这句提示。取消确认时选中态保留（选择集在页面状态里）；确认后与此前一样清空整个选中集——被排除的那 k 条靠重读留在待审面。
   - 其余在途提案随批量，请求带 `expected_target_pinned: false`（批里没有「目标未置顶的在途提案」时不带键——wire 逐位不变）；确认正文点明「其中 n 条是在途提案——批准会改写或下线目标行」（n 含被排除的那 k 条），不转 danger。
   - 结果里 `code === "stale"` 的条目单独提示「m 条的目标置顶状态已变化、未批准——列表已刷新，请逐条裁决」并重读，不计进通用的失败计数；其余失败照旧报「成功 a 条、失败 b 条」（a、b 都按实际发出的条数算）。
6. **裁决键盘流的可见性**：队列行的左右 id 单元格对置顶的一侧带「置顶行」tag（数据已在 `/api/conflicts` 的 `left_memory` / `right_memory` 里，零新请求）；`.side-h` 加 `flex-wrap`。
7. **提案动词**：`rev.proposal.tip` 拆成 `rev.proposal.edit.tip`「批准将改写目标 #{id}」与 `rev.proposal.deprecate.tip`「批准将下线目标 #{id}」，共享函数与 `proposalTag` 的 tooltip 按 `proposal_kind` 取键（缺 kind 时回落 edit 文案）。批量确认里的「改写 / 下线」用新键 `rev.batch.proposal.tip`。

## 三、边界

- 不带键的批量批准与此前逐位相同（含置顶行上的提案被应用）——curl 调用方与老前端不受影响；新前端对老服务端：键被忽略，置顶行提案仍被前端排除在批量外，单条带键但服务端不检查（降级为无前置条件，与冻结契约第 14 条同型）。
- 键在批量面只对在途提案条目生效（忽略而非拒绝），单条面不变（仍 400）。
- 并发：加载后目标被置顶 → 该条 `stale`，其余条目不受影响（批量恒 200、逐条上报）；预取与执行之间提案行被并发批准 → 该条按通用路径报错（带键时是 `invalid`「expected_target_pinned applies only to approving a pending proposal」），可接受——并发下该条本来就不该再批。
- 置顶行上的提案在批量面恒不进批量：知情批准走详情页或审核页单条入口（带重取与 danger）。
- 不做：`/status` 对目标行再判 Admin（批 N 五级 §七 第 2 条——入站已拒、读路径已随批 N 六 / 七级收口、apply 有同 scope 守卫，只剩存量伪造行的存在性探测，并入「存量伪造行巡检」一起裁）；批 N 二级 §六 的存量三条（归档行「启用」422 死路、归档提案行「已应用」标注、预弹框 GET 的 busy 态）另批。

## 四、验收口径（读数收口时填在 §六）

- TDD：先写用例再实现；新断言配的变异在修前尖端（基线 `42bbf2ab` 的服务端与前端）上实跑。改动前跑红：服务端 `tests/batch_status.rs` 1 过 3 红（既有两条红在 `code` 为 Null，新用例红在置顶行上的提案随批量被应用）；页面套件 118 / 132（14 条新断言红，其余全绿）。
- 服务端（`crates/lingtai-server/tests/batch_status.rs`）：
  1. 新用例 `batch_carries_pinned_precondition_for_proposal_rows_only`——批量带 `expected_target_pinned: false`：目标置顶的在途提案 → 该条 `ok:false, code:"stale"`、文案点明期望，提案留 pending、目标正文与置顶位不动；同批普通待审行照常 active（键被忽略、不报 `invalid`）；同批目标未置顶的在途提案照常应用。不带键：目标置顶的在途提案照常应用（与此前逐位相同）、置顶位保留。归档的提案行带键批量「启用」：走通用路径、答 `illegal_transition`（归档行不能直接启用——带键也不例外），提案行不动、归档过的提案不会被重新应用。
  2. 既有两条各加一行 `code` 断言：幽灵 id → `not_found`；越权 → `forbidden`。
  3. 判定单源是纯重构：`tests/proposals.rs` 21 / 0（含批 N 四级的 `status_expected_target_pinned_answers_409_on_mismatch`）、`lingtai-memory --test proposals` 19 / 0 照过。
- 前端（`scripts/ui-verify/suite-pages.cjs`，页面套件 118 → 132；新段顶层标识符带 `rv` 前缀避开既有声明）：
  4. 审核页单条批准在途提案（目标未置顶）：确认正文点明目标、确认键「批准」、不转 danger；弹框前重取本行恰一次、不回查目标行；请求体 `{"status":"active","expected_target_pinned":false}`。
  5. 审核页单条批准目标置顶的提案：确认正文带置顶提示、转 danger；请求体带 `expected_target_pinned: true`，提案应用。
  6. 审核页单条批准普通待审行：通用文案、不转 danger；请求体 `{"status":"active"}`（wire 逐位不变）。
  7. 409：弹框前重取说「未置顶」、重取到确认之间目标被置顶 → 请求带确认时看到的置顶态（`false`）、服务端答 409 → 页面提示并重读本页，行上带「目标已置顶」tag。
  8. 批量批准（选中 = 普通行 + 目标未置顶的提案 + 目标置顶的提案）：确认正文三行（「将把选中的 3 条记忆置为启用」「其中 2 条是在途提案」「1 条的目标是置顶行，不随批量批准」）、转 danger；请求体 `ids` 不含置顶行提案、带 `expected_target_pinned: false`；置顶行提案重读后仍在待审面、目标未被改写，未置顶目标的提案已应用。
  9. 批量（只有目标未置顶的提案）：确认正文报在途提案条数、不转 danger。
  10. 批量 stale：加载后目标才被置顶 → 该条 `stale`，页面单独提示并重读（行上带「目标已置顶」tag），提案仍在途。
  11. deprecate 提案的确认正文是「批准将下线目标 #id」、不含「改写」。
  12. 审核页连点让位：重取期间连点两次「批准」→ 第二次点得下去、只出一份弹框、取消后不复开、未发请求（改动前：第一份弹框立刻罩住页面，第二次点不下去）。
  13. 裁决队列行未展开时置顶的一侧带「置顶行」tag（恰一个）。
  14. 详情页 C2 段既有断言全部照过（共享函数抽取后行为不变）。
- 变异清单与判决收口时填 §六。
- 门：全量门 + ui-verify（`--build`，两形态三套件）+ `static_ui` 的 i18n 守卫。

## 五、对标（产品事实为「推断」的未取一手文档；标准语义凭记忆引述、未重取原文）

| 议题 | 业界做法 | 本仓改前 | 本批 |
|---|---|---|---|
| 批量入口对不满足条件的条目 | GitHub 批量合并：不满足要求的逐条报错、其余照合【推断】；Gmail 批量操作的确认写明影响数量【推断】 | 批量批准一视同仁，置顶行上的提案随批应用 | 置顶行上的提案不进批量并点明条数；其余提案带前置条件，状态变了的逐条上报 |
| 破坏性动作的确认 | GitHub 删库：要求输入仓库名、按钮是具体动词【取到——批 N 二级账本】 | 详情页点明对象与保护态；审核页不点 | 三个入口同一份确认逻辑 |
| 前置条件的表达 | HTTP 条件请求（`If-Match`）：不符答 412、由调用方重读重试【标准语义，凭记忆引述】 | 单条面已如此（409） | 批量面补齐；失败项带结构化码 |

## 六、门与审查链

（收口时填。）

## 七、后续账

1. 批 N 二级 §六 的存量三条：归档行「启用」按钮是 422 死路、归档提案行缺「已应用」标注、预弹框 GET 无 busy 态。
2. 批量面的逐条期望：现在置顶行上的提案在批量面恒不进批量（知情批准走单条）；将来若要在批量里也知情批准，请求体要能逐条声明。
3. `/status` 对目标行再判 Admin（批 N 五级 §七 第 2 条）：评估为不单做，并入「存量伪造行巡检」一起裁（§三）。
