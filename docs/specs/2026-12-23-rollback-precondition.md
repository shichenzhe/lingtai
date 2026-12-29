# 批 N 二十一级：回滚的前置条件与服务端守卫（rollback-precondition）

> 状态：已合入本地 main、未推送（2026-12-23 快进合并，合并点 `756d3236`——没有合并提交；全量门 **2575 / 0 / 105** 读自 `355c3ca9`，其后 Rust 生产代码只动 3 行注释、任务审查处置新增一例——合并后没有重跑任何测试，推送尖端上欠的那一次全量在推送前跑，预期 2576 / 105；分支 `rollback-precondition`，基线 main `7b48c9dd`）
> 主题：回滚端点有两处口径外的行为。其一，已应用的提案行是终局——详情页对它不出「恢复」、版本链上会离开归档态的版本不出「回滚到此版」，但 REST 端点自己不拦：经 REST 把它回滚到任一条非归档态快照，它就带着原指针重新成为在途提案，可以再被批准一次，同一次改写落到目标行上第二遍。其二，回滚请求没有任何前置条件：两个管理员各开一页，先到者恢复了一条归档行并在恢复后编辑，后到者按自己那页的旧视图点恢复，先到者的编辑被旧快照覆盖——确认框列的「将撤回的修改」也是按旧视图算的。本批把两件事都放进两个后端的回滚事务里判：前者是服务端守卫（422，与状态面拒绝 `archived → active` 同一个错误类），后者是一个可选的请求键 `expected_latest_version`（调用方声明确认时看到的链上最新快照号；不符 409、什么都不写——沿批准面 `expected_target_pinned` 的先例），详情页的两个回滚入口都带上它。
> 来源：批 N 十三级 §七-5（`docs/specs/2026-12-21-archive-restore-proposal-audit.md`）、批 N 十四级 §七、批 N 二十级 §七-1——三处同一条沿账，后两处点名为下一批。单批无姊妹。

## 一、事实（落笔前逐一核过；行号取自基线 main `7b48c9dd`）

1. **REST 端点**：`POST /api/memories/{id}/rollback/{version_no}`（路由 `crates/lingtai-server/src/api/mod.rs:155`，handler `crates/lingtai-server/src/api/memories.rs:716-743`）没有请求体提取器；按条目 scope 判 Admin（静默预取三分支，既有的 403 / 404 / 500 口径不动），随后 `lt.rollback(&id, version_no, &actor)`。它不声明任何前置条件，也不看这条行是不是提案行。
2. **服务层与门面**：`crates/lingtai-memory/src/service.rs:328-350` `MemoryService::rollback` = `store.memories().rollback_memory(id, version_no, actor)` → `sync_index` → 重嵌；门面 `crates/lingtai-memory/src/facade.rs:266-272` 一行转发。
3. **store 契约与两个实现**：`crates/lingtai-store/src/backend/trait_def.rs:243-252`。PG（`crates/lingtai-store/src/pg/memories.rs:445-538`）= 事件写序锁 → `begin` → 事务级 `lock_timeout` → 读目标快照（缺失 → `NotFound`）→ `snapshot_old_version`（`SELECT … FOR UPDATE` 取行锁并快照旧行，`:1186-1231`）→ `UPDATE memories`（目标快照的 `status` 原样写回）→ 事务内 `INSERT events` → `commit`；SQLite（`crates/lingtai-store/src/sqlite/memories.rs:471-542`）同序，行锁由单连接互斥顶替（`snapshot_old_version` `:1061-1087`）。归档行回到非归档态，走的就是这条路。
4. **`snapshot_old_version` 的返回值**：批 N 二十级起返回 `anyhow::Result<MemoryStatus>`；全仓 16 个调用点（PG 8 / SQLite 8：`update_memory`、`set_status`、`apply_memory_proposal` ×3、`resolve_conflict` ×2、回滚 ×1 各后端）里只有回滚取返回值。它内部先算 `version_no = COALESCE(MAX(version_no), 0) + 1`——「拿到行锁之后链上的最新快照号」在这个函数里已经读出来了。
5. **「已应用」的事实源**：提案行版本链里 apply 事务落的那条快照，`reason = "proposal applied"`（常量 `lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED`，`crates/lingtai-types/src/reasons.rs:41`）。写点只有 `apply_memory_proposal`（`pg/memories.rs:817-826`、`sqlite/memories.rs:787-794`）；通用状态路径拒绝调用方带这个 reason（`service.rs:293-295`）；其余写面的快照 reason 都是服务端常量或派生值（PATCH = `EDIT_VIA_PATCH`，`api/memories.rs:327`）。版本链只随 purge 删除（`crates/lingtai-store/src/purge_ir.rs:40`）。
6. **前端已经堵了一半**：详情页对「归档的提案行且链上有应用快照」不出「恢复」（`crates/lingtai-server/static/js/memory-detail.js:174-175`），版本链上会离开归档态的版本不出「回滚到此版」（`rollbackOffered`，`:359-362`）。REST 端点不拦是批 N 十三级 R-13-12 的沿账（当时记进 §七-5）。
7. **回到在途的后果**：回到 pending 的提案行带着原指针重新满足「在途提案」的判定（`proposal_approval_of` 只看 pending 与指针，`crates/lingtai-types/src/model.rs:363-369`），批准 = 再走一遍 `apply_memory_proposal`，目标的类型 / 标题 / 正文 / 置信度 / 标签被同一次提案内容再改写一遍（`pg/memories.rs:759-781`）。除此之外没有第二条路能让已应用的提案行离开归档态：状态面拒绝一切 `archived → X`。
8. **回滚的调用方只有两个**：REST handler，和经它发请求的详情页（两处 POST——`:276` 版本链「回滚到此版」、`:400`「恢复」——都不带请求体）。CLI、MCP、`integrations/` 里没有回滚入口（`git grep -i rollback -- crates/lingtai-cli crates/lingtai-mcp/src integrations` = 0 行）。
9. **错误映射**：`crates/lingtai-server/src/api/mod.rs:367-398` `error_response`——`CoreError::Invalid` → 400、`NotFound` → 404、`IllegalTransition` → 422、`Stale` → 409（枚举 `crates/lingtai-types/src/model.rs:706-724`）。`Stale` 是批 N 四级为批准面的 `expected_target_pinned` 设的；详情页对 409 的既有处理 = 轻提示 + 重读本行（`memory-detail.js:443-452`，文案键 `mem.st.stale`）。
10. **可选请求体没有现成惯例**：仓库里没有 `Option<Json<T>>` 的先例——axum 0.8.9（`Cargo.lock`）的这个提取器对任何拒收都给 `None`，畸形体会被当成「不带键」静默放过，这里不能用。带必填体的面用 `Result<Json<T>, JsonRejection>` 收拒收；取原始字节的面用 `axum::body::Bytes`（`api/handoffs.rs:783`、`:858`、`api/users.rs:936`）。
11. **版本链是完整的变更计数**：`GET /api/memories/{id}/versions` 升序返回整条链、不截断（`pg/memories.rs:410-431`、`sqlite/memories.rs:417-427`；handler `api/memories.rs:677-712`）。会改行且进版本链的写都经 `snapshot_old_version`：`update_memory`（PATCH / 置顶 / 按来源落库的更新分支）、`set_status`、`apply_memory_proposal`、`resolve_conflict`、回滚。fire / ack、重嵌、`last_accessed_at` 不进链——它们也不在回滚的覆盖集里。
12. **`rollback_memory(` 的调用点**：契约声明 1、两后端实现 2、两座 bridge（`pg/backend_bridge.rs:138-145`、`sqlite/backend_bridge.rs:260-270`）、`views.rs:155-162`、服务层 1、三个测试替身（`crates/lingtai-graph/tests/graph_hits.rs:994`、`crates/lingtai-mcp/tests/direct.rs:1389`、`crates/lingtai-memory/tests/hybrid.rs:5398`）、store 用例 19 处（`dual_tests/rollback_audit.rs` 11、`dual_tests/memories.rs` 3、`dual_tests/occurred_at.rs` 2、`dual_tests/pinned.rs` 2、`sqlite/tests/schema_status.rs` 1）。门面 / 服务层的 `rollback(` 共 27 行（`git grep -n "\.rollback(" -- crates`，不含 store 用例）：REST handler 那一行改调新方法，其余 26 行不动。
13. **要随动的文档句**：`docs/architecture.md:1638`（「a restore request carries no "still archived" precondition」「the REST rollback endpoint itself does not refuse」）、`docs/architecture.zh-CN.md:1554`（「REST 回滚端点本身不拦」）、`docs/api.md:112` 与 `docs/api.zh-CN.md:112` 的「版本与回滚」段、`CLAUDE.md` 的「回滚留痕」一条、`docs/frozen-contracts.md`（契约条目到第 23 条）。
14. **浏览器套件**：`scripts/ui-verify/suite-pages.cjs:633-900` 的 8e 段已经覆盖恢复与终局的页面行为，断言的是请求 URL 与应答状态码，不看请求体。

## 二、设计

零 schema、零新依赖、一个 additive 的 REST 请求键、一个 i18n 键。

1. **契约扩形**：`rollback_memory(&self, id, version_no, actor, expected_latest_version: Option<i64>) -> anyhow::Result<Memory>`。`None` = 不比对，行为逐位同既有。新增两种拒绝，都在行锁之后、写回之前判，事务随早退回滚——行、版本链、事件都不动：
   - `CoreError::Stale`：`Some(n)` 且 `n` ≠ 拿到行锁之后链上的最新快照号；
   - `CoreError::IllegalTransition`：已应用的提案行要离开归档态。
   沿批 N 四级给 `apply_memory_proposal` 加 `expected_target_pinned` 的做法——就地扩参，不另开第二个回滚入口（编译期强制两后端、两座 bridge、三个替身一起改）。
2. **事务内次序**（两后端同序）：
   1. 读目标快照——缺失 → `NotFound`（既有，先于一切新判定：既有调用方对未知版本号的应答不变）；
   2. `snapshot_old_version`——取行锁、快照旧行。返回值从 `MemoryStatus` 扩成 `{ status, version_no, is_proposal }`（`version_no` = 这次写入的快照号，`is_proposal` = 被快照的旧行带 `lt:edit:` / `lt:deprecate:` 指针）；其余 14 个调用点不取返回值，零改动；
   3. **前置条件**：`Some(n)` 且 `n != version_no - 1` → `Stale`。`version_no - 1` 就是 `COALESCE(MAX(version_no), 0)`——那句查询本来就在第 2 步里、在行锁之后，不加查询；
   4. **终局守卫**：目标快照的 `status` ≠ `archived`，且 `is_proposal`，且链上有 `reason = PROPOSAL_ROW_ARCHIVED` 的快照（一句 `EXISTS`，reason 绑常量）→ `IllegalTransition`。三个条件与详情页的判法同口径（`memory-detail.js:174` 的 `m.status === "archived" && !!m.proposal_kind` 加 `proposalApplied(vers)`，只是不要求行的现状态是归档）；
   5. `UPDATE`、事件、`commit`（既有）。

   3 在 4 之前：视图先过期就先让调用方重读（409）——重读之后页面自己就不出那些入口；视图不过期的调用方直接见到 422。不带键的调用方跳过第 3 步，第 4 步照判。
3. **消息单点**（放 `sqlite/memories.rs`，`pub(crate)`，PG 复用——同 `stale_pinned_msg` 的路径，两后端应答形状一致）：
   - `stale_rollback_msg(id, expected, actual)`：`memory {id} moved on: latest version is {actual}, expected {expected}`——两个号都给，调用方不必再读一次链就知道差在哪；
   - `applied_proposal_final_msg(id)`：`proposal {id} was already applied: it is final and cannot be rolled back to a non-archived state (undo on the target row's version chain; a new change needs a new proposal)`——点明撤销去处与「要再改就新提一条」。
4. **服务层 / 门面**：`MemoryService::rollback_with_expectation(id, version_no, actor, expected_latest_version)` 与门面同名方法；`rollback` 转调 `None`（既有 26 行调用零改动）。负数 → `CoreError::Invalid`（400）：它不可能是任何调用方「看到过」的版本号，是请求写错了而不是视图过期。
5. **REST**：handler 加 `body: axum::body::Bytes`。空 body → `None`（既有调用方零改动——详情页两处 POST 现在就不带体）；非空 body 必须能解成 `{ "expected_latest_version": <integer> }`，解不了 → 400 `invalid rollback body: …`——**不静默忽略**，忽略会让调用方以为前置条件生效了（批 N 四级对 `expected_target_pinned` 落到通用路径时的同一条理由）；未知键沿 serde 缺省忽略（仓库惯例）。判定次序：鉴权与按条目 scope 判 Admin（既有）→ 解析 body → 调服务层（超限请求体例外：`Bytes` 提取器在进 handler 之前答 413，先于 handler 里的这道角色门；认证中间件在 handler 之外、更靠前——未认证的超限请求仍答 401。终审核实、定向复审以一条用例核实）。
6. **详情页**：两个入口（「恢复」、版本链「回滚到此版」）共用一个 `rollbackTo(versionNo, expected)`——请求体带 `expected_latest_version`，值取页面已有的版本链上的最大 `version_no`（目标版本号也取自同一条链，两者恒一致）；令牌在算确认正文的地方取、交给 `rollbackTo`，加载时先取版本链、再取行——令牌不得晚于它所对照的那次行读（终审 Minor-1：两样并行取时，两次读之间落进的一次写会让页面成了「旧行 + 新令牌」，确认照常通过）；409 → 轻提示并重读本行，不出「已恢复 / 已回滚」提示；`rollbackTo` 对不是非负整数的令牌拒发（缺省进请求体是缺键、非数是 `null`——服务端都按不带前置条件放行；提示并回 false，定向复审 Minor-2）；其它错误照常上错误横幅（留在旧页面上的已应用行点回滚 → 422 的文案出现在横幅里）。新 i18n 键 `mem.rb.stale`（zh / en 两表）。
7. **文档随动**：`docs/api.md` 与 `docs/api.zh-CN.md` 的「版本与回滚」段（请求键、两种拒绝、次序）、`docs/architecture.md` 与 `docs/architecture.zh-CN.md` 归档行那一条的两句、`docs/frozen-contracts.md` 与 `docs/frozen-contracts.zh-CN.md` 记第 24 条（additive 键 + 两处 wire 收紧：422 的终局守卫，以及任务审查补记的 413 边角〔R-21-10〕）、`CLAUDE.md`「回滚留痕」补半句、`docs/testing.md` 两语（全量标准、预期计数、浏览器套件条数）。

## 三、边界

- **不带键的调用方行为不变**：前置条件是可选的——CLI / 脚本 / 升级当刻开着没刷新的详情页（§七-6）照旧无保护，直到带上键。终局守卫不是可选的：不带键也拦。
- **apply 事务不另加「已应用」守卫**：事实 7——回滚是已应用提案行离开归档态的唯一一条路，堵在这里之后新的存量不再产生；apply 处再加一道只对「本批落地前已经回到在途的行」有用，记进 §七-1，等出现第二条复活路径或真见到存量行再做。
- **显式的 `Archived → Active` 转移**（批 N 十三级 §七-2 的长期方向）不在本批。将来做的时候，恢复请求带的是同一个键。
- **保留 reason 仍是自由文本字段上的 magic value**（批 N 十三级 §七-6）：本批给它多了一个 SQL 读者（两个后端的 `EXISTS`，常量绑定）；改成结构化标记时这里一并跟。
- **409 / 422 的应答体不扩形**：仍是 `{ "error" }`（既有契约形态）；期望值与实得值都在文案里。
- **读面不扩形**：令牌取自版本链读（另一个请求），不随行读返回——详情页以取数次序保证「令牌不晚于它所对照的那次行读」（加载时先取版本链、再取行；终审 Minor-1）。随行读返回链上最新号（Kubernetes 式、校验器随对象走）要动单条读面，记 §七-7。
- **批量面没有回滚**，不涉及。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

1. **TDD 红绿**——每条新用例先红后绿，读数落控制目录 `/tmp/lt-n21-ctrl`：
   - store 双后端矩阵（新文件 `crates/lingtai-store/src/dual_tests/rollback_guard.rs`）六条（矩阵五条 + PG 独有一条；实现时比计划多出 deprecate 提案一条）：已应用的提案行回不到非归档态、归档态快照照常可回退（目标行全程不动）；守卫的三个条件缺一不拦（不带指针的行链上有保留 reason 快照 → 不拦；带指针的提案行被驳回未应用 → 回滚回待审照常）；前置条件相符 / 过期 / 不带三种应答与「过期什么都不写」；视图过期且行已应用时先答 `Stale`。PG 独有一条：期望值的判定在行锁之后——另一会话扣着行锁、在同一事务里改了行并落了快照，回滚先在行锁上等，放行后答 `Stale`，并发写者的改动不被覆盖（SQLite 单连接互斥，交错不成立，不设这条）。
   - lingtai-memory 一条（新文件 `crates/lingtai-memory/tests/rollback_precondition.rs`）：期望值透传给 store、负数 → `Invalid`、`rollback()` 不带期望值。
   - lingtai-server REST 五条（新文件 `crates/lingtai-server/tests/rollback_precondition.rs`；实现时比计划多出判定次序一条、任务审查处置时多出超限请求体一条——后者在终审处置里补了非管理员与未认证两支）：已应用的提案行 → 422、行与链不动；过期的最新版本号 → 409、什么都不写，相符 → 200；畸形 body 与负数 → 400，空 body 与 `{}` → 200。
   - `crates/lingtai-server/tests/static_ui.rs` 源码标记一条：两个入口都经 `rollbackTo`、请求体带键、409 有处理、两语文案键在场；终审处置与定向复审之后补——令牌在弹确认框之前取（取值到弹框之间没有 await）、恰两处调用且都把令牌传进去、`rollbackTo` 对不是非负整数的令牌拒发、`reload` 先取版本链再取行（去注释行之后查）、页面的行与版本链只在 `reload` 里成对更新。
   - 浏览器套件 8e 段：三个入口的请求体带键且等于链上最新快照号；有意制造的一次 409（确认之前行被别处改过）→ 页面提示、重读本行、行没被回滚；终审处置之后补两个流程——加载时两次读之间落进一次写（页面取回那次写之后的行，确认照它算、回滚 200）与弹框期间页面重读（点确认发的是弹框前看到的令牌 → 409、行没被回滚）。
2. **受影响 crate**：`cargo test -p <crate> --all-targets`——lingtai-store、lingtai-memory、lingtai-server；三个替身所在的测试目标（lingtai-graph `--test graph_hits`、lingtai-mcp `--test direct`、lingtai-memory `--test hybrid`）随契约扩形一起编译、一起跑。fmt、clippy 照常。
3. **全量门**：动了 store 契约 → 本批在分支尖端跑一次 `scripts/test-all.sh`；修复波次动了生产代码就在新尖端再跑一次，其后只有注释 / 文档 / 断言的失败消息则不重跑（沿 R-19-20、R-20-12）；审查处置动了前端、测试与验证脚本而 Rust 生产代码只动注释时同样不重跑——那一面由源码标记守卫、受影响 crate 的全部测试目标与浏览器级全套覆盖（本批即此，§六）。新增用例逐条对账后再写预期计数。
4. **浏览器级**：动了 `static/` → `scripts/ui-verify.sh --build` 全套在最终的前端形态上跑一次（两种交付形态）。
5. **变异核验**：每道守卫配条目——终局守卫去掉 / 条件写反 / 少判指针 / 少判保留快照、前置条件去掉 / 挪到行锁之前、服务层不拒负数、REST 对畸形 body 静默放过、前端不带键 / 不处理 409。预期表落笔前先推每条被谁杀；新变异先拿一份真实红读数自检判决器。
6. **不跑**：真模型行为门（不涉及 prompt / 解析 / 检索可见性）；accept-m3 只在它打到回滚端点时跑（开工时 grep 核实：`scripts/accept-m3.sh` 里 `rollback` 无命中——不跑，Ruling R-21-6）。

## 五、对标（原句经 curl 取页核对，2026-12-23）

| 产品做法 | 本仓现状（批前） | 差距 | 修正 |
|---|---|---|---|
| HTTP 条件请求：`If-Match`「is most often used with state-changing methods (e.g., POST, PUT, DELETE) to prevent accidental overwrites when multiple user agents might be acting in parallel on the same resource (i.e., to prevent the "lost update" problem)」，前置条件不成立则「respond 412 (Precondition Failed)」（RFC 9110 §13.2.2 / §13.1.1） | 回滚请求不带任何校验器 | 并发下的丢失更新 | 可选键 `expected_latest_version`，不符 409 |
| Kubernetes：更新请求可带 `resourceVersion`——「In the event that the resource has changed (the resourceVersion the client provided is stale), the API server returns a 409 Conflict error response.」；「Clients that need effective detection of lost updates should consider making their request conditional on the existing resourceVersion」（API Concepts） | 同上；仓库里已有同形先例——批准面的 `expected_target_pinned` 不符 → `CoreError::Stale` → 409 | 状态码与令牌形态要选一个 | 取 Kubernetes 的 409：与批 N 四级同一类失败同一个码（RFC 的 412 是给 `If-Match` 头的；同一类失败两个码才是不一致）。令牌取链上最新快照号——本仓现成的变更计数，不加 schema |
| Stripe 发票：定稿即终态——「You can no longer change most details of a finalized invoice.」；要改就另起对象——「To make more substantive changes, create a new invoice and void the old one.」；冲正不替换原件——「A credit note reduces the amount of a finalized invoice without voiding and replacing the original invoice.」（How invoicing works） | 已应用的提案行只在详情页不出入口，REST 回滚端点不拦 | 终态只有前端在守 | 终局守卫进回滚事务：已应用的提案行不离开归档态；撤销在目标行的版本链上，要再改就新提一条（文案点明这两处） |

未采纳的做法：**ETag + `If-Match` 头**——要给每一种记忆读面都发 ETag，改动面铺到全部读面；仓库的前置条件惯例是请求体里的 `expected_*` 键，沿它。**`expected_status`（只声明「仍是归档态」）**——批 N 十三级 §七-5 的字面提法；只挡得住状态变化，同状态下的内容变更（恢复 → 编辑 → 被恢复、启用态下两次回滚）照样丢，而且「恢复」与「回滚到此版」要各写一套。版本号一个键两个入口都盖住。

## 六、门与审查链

**收口于分支尖端 `bb89e8cf`（全量门读自 `355c3ca9`——其后 Rust 生产代码只动 3 行注释，见第 5 条）**——基线 main `7b48c9dd` 之后 13 笔、单线、没有合并提交、merge-base 即基线。按验收分级（`docs/testing.md` §3.7）：动了 store 契约（`rollback_memory` 的签名、`snapshot_old_version` 的返回值）——全量门在分支尖端跑了一遍；其后三轮审查处置与尾项没有再动 Rust 生产代码的逻辑（只动注释、前端、测试与验证脚本），不为它们重跑。读数都在批次控制目录（不入库），关键数字抄在这里。

1. **提交链**：规格 `121fffc6`、store 与服务层 `b01d72a4`、REST `0289c3ec`、详情页与源码标记守卫 `d433793f`、文档随动 `b8fd28be`、用例里「应成功」处的裸 unwrap 换成带行为语句的 panic `2a990069`（只改失败消息——变异让被测答 Err 时，裸 unwrap 的红认不出是哪条行为）、源码标记守卫补 `return false;` 与浏览器套件修一处空锁 `355c3ca9`（只动测试与验证脚本；全量门的被测尖端）；任务审查处置 `0dd940ba`（测试与文档）；整分支终审处置 `13a485fc`（前端、源码标记守卫、浏览器套件、两条用例、handler 一行注释）与 `0db45d0c`（文档）；定向复审处置 `f882dc1e`（详情页令牌设防与新 i18n 键、源码标记守卫补四道、413 用例补未认证一支、浏览器套件新流程与一处软等待）与 `06562821`（文档）；尾项 `bb89e8cf`（源码标记守卫里 409 分支的检查钉到四行的连续字面——只动测试；起因是变异批抓出处置引入的一处空锁，见第 4 条）。

2. **TDD**（每条新用例修前红、修后绿）：
   - 存储层（`crates/lingtai-store/src/dual_tests/rollback_guard.rs`）：先只扩参不带行为（契约、两后端、两座 bridge、三个替身与 store 用例的调用点一起改），全工作区 `cargo check --all-targets` 过（`ck-t1a.raw`）；六条里红阶段 5 红 1 绿（`t1-guard-red.raw`，1 passed / 5 failed）——四条矩阵用例红在第一臂 `[sqlite]` 的「回到应用快照应被拒」两条与「过期的期望值应被拒」两条上，PG 交错用例红在「放行之后应答 Stale：并发写者已让链上最新号变成 2」上；绿的那条是对照「三个条件缺一不拦」（守卫没落时它们本来就不拦）。落判定后 6 绿（`t1-guard-green.raw`，6 / 0，两臂）。两处用例预期落笔时没推对、当场订正（`Memory.occurred_at` 是 `String`；「不带期望值照常回滚」那一步要回滚到 v3——快照是被改之前的状态）。
   - 服务层（`crates/lingtai-memory/tests/rollback_precondition.rs`，SQLite 一臂）：先加方法不拒负数 → 红（`t1-memory-red.raw`，0 / 1，「负数应是 Invalid：stale state: … expected -1」）；加拒绝后绿（`t1-memory-green.raw`，1 / 0）。
   - REST（`crates/lingtai-server/tests/rollback_precondition.rs`）：用例先写、handler 未改 → 3 红（`t1-rest-red.raw`，0 / 3）：终局守卫用例红在「视图过期应先答 409」（当时答了 422——handler 还不读请求体）、409 用例红在「过期的期望值应 409」（答了 200，行被照常回滚）、畸形 body 用例红在「{"expected_latest_version":"abc"} 应 400」（答了 200）；落 handler 后 3 绿（`t1-rest-green.raw`）；判定次序用例随 Ruling R-21-9 补上后 4 绿（`t1-rest-green2.raw`）。三处夹具预期当场订正：REST 建行恒 pending、批准那一步也进链（归档加编辑后的链是三条）；`[1]` 这种序列形态 serde 缺省接受为结构体（Ruling R-21-8，从用例里去掉）；未知键那一例的期望值是 2。
   - 源码标记守卫 `rollback_requests_carry_the_latest_version_and_handle_409`：没有单取红灯（守卫与前端同笔，保证每一笔自绿）——`t1-static-ui.raw` 46 passed（含新增 1 条）；判别力由变异 M25–M28 证。
   - 终审处置（Minor-1，读序）：守卫与浏览器断言先写、在旧实现上红（`t1-t8-guard-red.raw`，0 / 1，「rollbackTo 应接两个参数：目标版本号与确认时看到的链上最新快照号」）→ 落前端后绿（`t1-t8-guard-green.raw`，1 / 0）。
   - 413 用例（任务审查处置，Ruling R-21-10）：没有红灯——钉的是既有行为（批前该路由不读请求体、超限体照常回滚），`t1-t7-413.raw` 5 / 0；终审处置补非管理员一支后 `t1-t8-413.raw` 5 / 0；定向复审处置补未认证一支（答 401——鉴权中间件在 handler 之外、先于请求体提取器；复审者标「读码推断」，实测确认）后 `t1-recheck-413.raw` 1 / 0（只点了这一条）。
   - 定向复审处置（Minor-2 的后半——令牌设防）：守卫先写、在旧实现上红（`t1-recheck-red.raw`，0 / 1，「rollbackTo 须拒发令牌不是非负整数的请求」@ `lingtai-server/tests/static_ui.rs:2221:5`）→ 落前端后绿（`t1-recheck-green.raw`，1 / 0）。
   - 尾项（源码标记守卫里 409 分支的检查钉到四行的连续字面）：没有单取红灯——它的「红」是变异 M28 在处置后的尖端 `06562821` 上存活（第 4 条）；钉过后守卫 1 / 0（`t1-tail-guard-green.raw`，读数取自提交之前的工作树）。

3. **受影响 crate 的全部测试目标**（`cargo test -p <crate> --all-targets`，rc 都是 0；实现提交之前〔HEAD 还是规格提交 `121fffc6`〕的工作树上的读数——代码已在工作树里）：lingtai-store 3 个目标 354 / 0（`t1-t4-store.raw`；格式化之前的那一次 `t1-store-t1.raw` 是 330 + 22 + 2 = 354，三个目标里最慢的一个 91.37 秒）、lingtai-memory 11 个目标 191 / 0（`t1-t4-memory.raw`；含替身所在的 `--test hybrid`）、lingtai-server 57 个目标 758 / 0（`t1-t4-server.raw`）、三个替身所在的另两个测试目标 lingtai-graph `--test graph_hits` 11 / 0（`t1-t4-graph-hits.raw`）与 lingtai-mcp `--test direct` 50 / 0（`t1-t4-mcp-direct.raw`）；fmt `--check` 无差异，clippy（workspace all-targets `-D warnings`）rc=0（`lint-t4.raw`，18:28:02 完成）。审查处置之后：任务审查处置 `0dd940ba` 之后 lingtai-server 57 个目标 760 / 0（`t1-t7-server.raw`；读数取自提交之前的工作树，起跑头 HEAD `355c3ca9`、未提交 8——758 加上其后写的判定次序用例与 413 用例）；终审处置之后 lingtai-server 57 个目标 760 / 0（`t1-t8-server.raw`，21:03:07 → 21:08:36；读数取自提交之前的工作树，HEAD `0dd940ba`、未提交 11）、lingtai-memory 11 个目标 191 / 0（`t1-t8-memory.raw`），fmt / clippy 过（`fmt-t8.raw`、`lint-t8.raw`）。
   - 定向复审处置之后 lingtai-server 57 个目标 760 / 0（`t1-recheck-server.raw`，22:05:44 → 22:10:48；读数取自两笔处置提交落地之前的工作树，HEAD `0db45d0c`、未提交 11——与这两笔提交动的 6 + 5 个文件相符），fmt / clippy 过（`fmt-recheck-fmt0.raw`、`lint-recheck.raw`）；这一轮只动了 lingtai-server，lingtai-store 与 lingtai-memory 不重跑。尾项 `bb89e8cf` 只动了 `lingtai-server/tests/static_ui.rs`：其后在最终尖端 `bb89e8cf`（工作树干净）上重跑 `static_ui` 46 / 0（`t1-final2-static-ui.raw`），fmt `--check` 与 clippy 都 rc=0（`fmt-final3.raw`、`lint-final2.raw`）。全量以第 5 条的全量门为准。

4. **变异核验**（在批次工作树里做，每条变异之间断言工作树干净；预期表起跑前落盘 `mut/plan-<尖端>.md`）：**36 条：全部 killed、没有预期存活的**。下表是从原始输出重新解析的（收口取数脚本用的 `parse` / `judge` 与跑批器同源），与判决表逐条相符；只动一侧的十六条（SQLite M1 / M3 / M5 / M7 / M9 / M12 / M14 / M16；PG M2 / M4 / M6 / M8 / M10 / M13 / M15 / M17）各自红在那一臂。终判读数的来源：23 条（M1–M22、M24）读自整批 `2a990069`（18:51:51 → 18:55:57，逐条用时合计 246 秒）；其后任务审查处置订正了 M23 的预期、终审处置动了前端与源码标记守卫——M23 / M29 读自 `355c3ca9`，终审处置之后重跑的七条（M25–M28、M30–M32）读自 `0db45d0c`；定向复审处置之后又加了四条（M33–M36），这 11 条的终判读自 `bb89e8cf`（即最终尖端）。读自 `2a990069` 的那 23 条仍然有效的依据有两条：被测实现（store 两后端与服务层）与存储层被跑的用例文件自那以后零改动，REST handler 只动注释；它们的预期断言所在的行没有被增删。

   | 编号 | 变异 | 杀点（用例 @ 位置「断言消息」） |
   |---|---|---|
   | M1 | SQLite 终局守卫整体去掉 | `an_applied_proposal_cannot_leave_the_archived_state_by_rollback` @ `lingtai-store/src/dual_tests/rollback_guard.rs:137:32`「[sqlite] 回到应用快照应被拒」；同一轮里另红在 `a_stale_view_is_answered_before_the_final_guard`、`an_applied_deprecation_proposal_is_final_too` |
   | M2 | PG 终局守卫整体去掉 | `an_applied_proposal_cannot_leave_the_archived_state_by_rollback` @ `lingtai-store/src/dual_tests/rollback_guard.rs:137:32`「[pg] 回到应用快照应被拒」；同一轮里另红在 `a_stale_view_is_answered_before_the_final_guard`、`an_applied_deprecation_proposal_is_final_too` |
   | M3 | SQLite 终局守卫少判「行带提案指针」 | `the_final_guard_needs_the_pointer_and_the_applied_snapshot` @ `lingtai-store/src/dual_tests/rollback_guard.rs:256:33`「[sqlite] 没有指针的行不因保留 reason 快照被拦…」 |
   | M4 | PG 终局守卫少判「行带提案指针」 | `the_final_guard_needs_the_pointer_and_the_applied_snapshot` @ `lingtai-store/src/dual_tests/rollback_guard.rs:256:33`「[pg] 没有指针的行不因保留 reason 快照被拦…」 |
   | M5 | SQLite 终局守卫少判「链上有应用快照」 | `the_final_guard_needs_the_pointer_and_the_applied_snapshot` @ `lingtai-store/src/dual_tests/rollback_guard.rs:275:33`「[sqlite] 未应用的提案行回到待审…」 |
   | M6 | PG 终局守卫少判「链上有应用快照」 | `the_final_guard_needs_the_pointer_and_the_applied_snapshot` @ `lingtai-store/src/dual_tests/rollback_guard.rs:275:33`「[pg] 未应用的提案行回到待审…」 |
   | M7 | SQLite 终局守卫不看目标快照的状态（归档态的回退也拦） | `an_applied_proposal_cannot_leave_the_archived_state_by_rollback` @ `lingtai-store/src/dual_tests/rollback_guard.rs:170:33`「[sqlite] 归档态的回退照常…」 |
   | M8 | PG 终局守卫不看目标快照的状态（归档态的回退也拦） | `an_applied_proposal_cannot_leave_the_archived_state_by_rollback` @ `lingtai-store/src/dual_tests/rollback_guard.rs:170:33`「[pg] 归档态的回退照常…」 |
   | M9 | SQLite 前置条件比对去掉 | `a_stale_latest_version_takes_the_rollback_down` @ `lingtai-store/src/dual_tests/rollback_guard.rs:305:32`「[sqlite] 过期的期望值应被拒」；同一轮里另红在 `a_stale_view_is_answered_before_the_final_guard` |
   | M10 | PG 前置条件比对去掉 | `a_stale_latest_version_takes_the_rollback_down` @ `lingtai-store/src/dual_tests/rollback_guard.rs:305:32`「[pg] 过期的期望值应被拒」；同一轮里另红在 `a_latest_version_expectation_is_judged_after_the_row_lock_on_pg`、`a_stale_view_is_answered_before_the_final_guard` |
   | M11 | PG 前置条件挪到行锁之前（另读一次链上最新号） | `a_latest_version_expectation_is_judged_after_the_row_lock_on_pg` @ `lingtai-store/src/dual_tests/rollback_guard.rs:466:28`「放行之后应答 Stale：并发写者已让链上最新号变成 2」 |
   | M12 | SQLite 判定次序写反（终局守卫挪到前置条件之前） | `a_stale_view_is_answered_before_the_final_guard` @ `lingtai-store/src/dual_tests/rollback_guard.rs:392:9`「[sqlite] 视图过期先答 Stale…」 |
   | M13 | PG 判定次序写反（终局守卫挪到前置条件之前） | `a_stale_view_is_answered_before_the_final_guard` @ `lingtai-store/src/dual_tests/rollback_guard.rs:392:9`「[pg] 视图过期先答 Stale…」 |
   | M14 | SQLite 前置条件比对差一（拿这次写入的快照号比） | `a_stale_latest_version_takes_the_rollback_down` @ `lingtai-store/src/dual_tests/rollback_guard.rs:334:33`「[sqlite] 期望值相符则回滚…」；同一轮里另红在 `a_stale_view_is_answered_before_the_final_guard` |
   | M15 | PG 前置条件比对差一（拿这次写入的快照号比） | `a_stale_latest_version_takes_the_rollback_down` @ `lingtai-store/src/dual_tests/rollback_guard.rs:334:33`「[pg] 期望值相符则回滚…」；同一轮里另红在 `a_stale_view_is_answered_before_the_final_guard` |
   | M16 | SQLite 前置条件判负的文案不带实得值 | `a_stale_latest_version_takes_the_rollback_down` @ `lingtai-store/src/dual_tests/rollback_guard.rs:311:9`「[sqlite] 文案带实得值与期望值…」 |
   | M17 | PG 前置条件判负的文案不带实得值 | `a_stale_latest_version_takes_the_rollback_down` @ `lingtai-store/src/dual_tests/rollback_guard.rs:311:9`「[pg] 文案带实得值与期望值…」；同一轮里另红在 `a_latest_version_expectation_is_judged_after_the_row_lock_on_pg` |
   | M18 | 服务层不拒负数（落进比对、答 Stale） | `rollback_with_expectation_passes_the_expectation_down_and_refuses_negative_values` @ `lingtai-memory/tests/rollback_precondition.rs:114:5`「负数应是 Invalid…」 |
   | M19 | 服务层负数拒绝的条件写反（正数被拒——用例先在过期的一例上红） | `rollback_with_expectation_passes_the_expectation_down_and_refuses_negative_values` @ `lingtai-memory/tests/rollback_precondition.rs:89:5`「过期的期望值应是 Stale…」 |
   | M20 | REST 空 body 不再等于「不带前置条件」（空 body 解析报错 400） | `rollback_endpoint_answers_409_on_a_stale_latest_version_and_writes_nothing` @ `lingtai-server/tests/rollback_precondition.rs:234:5`「空 body 照常回滚…」；同一轮里另红在 `rollback_endpoint_refuses_to_revive_an_applied_proposal_with_422` |
   | M21 | REST 畸形 body 静默当成「不带键」放过（第一条畸形例照常回滚、答 200） | `rollback_endpoint_rejects_a_malformed_or_negative_latest_version` @ `lingtai-server/tests/rollback_precondition.rs:263:9`「{"expected_latest_version":"abc"} 应 400…」；同一轮里另红在 `rollback_endpoint_checks_access_before_parsing_the_body` |
   | M22 | REST handler 不把期望值交给服务层（恒传 None） | `rollback_endpoint_answers_409_on_a_stale_latest_version_and_writes_nothing` @ `lingtai-server/tests/rollback_precondition.rs:205:5`「过期的期望值应 409…」；同一轮里另红在 `rollback_endpoint_refuses_to_revive_an_applied_proposal_with_422`、`rollback_endpoint_rejects_a_malformed_or_negative_latest_version` |
   | M23 | REST handler 把期望值减一再交给服务层（409 文案回显的期望值跟着变——先红在文案断言上） | `rollback_endpoint_answers_409_on_a_stale_latest_version_and_writes_nothing` @ `lingtai-server/tests/rollback_precondition.rs:206:5`「409 文案带实得值与期望值…」；同一轮里另红在 `rollback_endpoint_refuses_to_revive_an_applied_proposal_with_422`、`rollback_endpoint_rejects_a_malformed_or_negative_latest_version` |
   | M24 | REST 请求体解析挪到鉴权门之前（越权者见到 400） | `rollback_endpoint_checks_access_before_parsing_the_body` @ `lingtai-server/tests/rollback_precondition.rs:309:5`「越权者拿到 403（鉴权门先于请求体解析）」 |
   | M25 | 前端回滚请求不带前置条件键 | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2174:5`「rollbackTo 的请求体须带调用方传入的期望值…」 |
   | M26 | 前端对 409 不作处理（照常上抛） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2180:5`「rollbackTo 对 409 须提示并重读本行并回 false（入口据此不出成功提示）、其它错误照常上抛…」 |
   | M27 | 前端版本链「回滚到此版」入口绕开 rollbackTo 另发一处回滚请求 | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2164:5`「回滚请求只应在一处发出（rollbackTo）——另起一处就漏带前置条件」 |
   | M28 | 前端 409 之后回 true（入口照常出成功提示） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2180:5`「rollbackTo 对 409 须提示并重读本行并回 false（入口据此不出成功提示）、其它错误照常上抛…」 |
   | M29 | store 的前置条件比对在边界上过拒（相符也算过期）——拿 REST 用例证「相符应 200」 | `rollback_endpoint_answers_409_on_a_stale_latest_version_and_writes_nothing` @ `lingtai-server/tests/rollback_precondition.rs:226:5`「期望值相符应 200」；同一轮里另红在 `rollback_endpoint_refuses_to_revive_an_applied_proposal_with_422`、`rollback_endpoint_rejects_a_malformed_or_negative_latest_version` |
   | M30 | 加载时并行取行与版本链（终审前的实现）——令牌可能晚于它所对照的那次行读 | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2240:5`「reload 须先取版本链、再取行（不并行）——令牌晚于行读时「旧行 + 新令牌」的确认照常通过（字面标记：取数的两行改写时同步这里）：async function reload() {」 |
   | M31 | 令牌在发请求时才取、调用方不传（终审前的实现） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2171:10`「rollbackTo 应接两个参数：目标版本号与确认时看到的链上最新快照号」 |
   | M32 | 先取行、再取版本链（次序写反——令牌晚于行读） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2240:5`「reload 须先取版本链、再取行（不并行）——令牌晚于行读时「旧行 + 新令牌」的确认照常通过（字面标记：取数的两行改写时同步这里）：async function reload() {」 |
   | M33 | 版本链入口的令牌挪到确认框关闭之后才取（终审前的形态——「旧确认正文 + 新令牌」） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2195:9`「期望值须在弹确认框之前、与确认正文在同一段同步代码里取（取值到弹框之间不得有 await）：const expected = latestVersion(sortedVersions());」 |
   | M34 | rollbackTo 不再对令牌设防（缺省 / 非数的令牌照发——请求体成了缺键或 null） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2222:5`「rollbackTo 须拒发令牌不是非负整数的请求（缺省是缺键、非数是 null——服务端都按不带前置条件放行）…」 |
   | M35 | 版本链入口漏传令牌（另一处入口照传） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2209:5`「rollbackTo 只有定义与两处调用，两处调用都把期望值传进去（字面标记：入口改写时同步这里）」 |
   | M36 | 别处单独改写版本链（编辑保存后在 reload 之外另取一次链） | `rollback_requests_carry_the_latest_version_and_handle_409` @ `lingtai-server/tests/static_ui.rs:2244:5`「页面的行与版本链只在 reload 里成对更新（各恰一处赋值）——别处单独改写其一会重新凑出「旧行 + 新令牌」」 |

   - 五份判决都留档：整批 `mut/verdict-2a990069.md`——27 条里 killed 26、「存活」1（M23，预期表错）；预跑 `mut/verdict-355c3ca9-pre-M23-M25-M26-M27-M28-M29.md`——6 条 killed；预跑 `mut/verdict-0db45d0c-pre-M25-M26-M27-M28-M30-M31-M32.md`——7 条 killed；定向复审处置之后 `mut/verdict-06562821-pre-M25-M26-M27-M28-M30-M31-M32-M33-M34-M35-M36.md`——11 条里 killed 10、存活 1（M28，处置自己引入的空锁，见下）；尾项之后 `mut/verdict-bb89e8cf-pre-M25-M26-M27-M28-M30-M31-M32-M33-M34-M35-M36.md`——11 条 killed。
   - 起批前推演抓出五处预期杀点错（读数落盘前逐条变异对着用例推）：M3–M8 与 M14 / M15 让被测答 Err，而用例在「应成功」那几处当时是裸 `.unwrap()`——红认不出是哪条行为，改成带行为语句的 panic（`2a990069`，只改失败消息）；M19 的杀点是过期那一例（条件写反后正数也被拒，用例先在它上面红）；M21 的预期片段在用例源码里是格式串（改认「 应 400：」）；M12 / M13 的锚点跨不过中间的注释行（把注释纳入锚点）。
   - **M23 的预期杀点写错**（整批里判「存活」）：「handler 把期望值减一再交给服务层」我预期它红在「过期的期望值应 409」上——实跑它被三条断言杀住，先红在「409 文案带实得值与期望值」上（文案回显期望值，减一之后期望值跟着变）。预期表错、用例没错；订正预期后在同一实现上重跑 killed（另加 M29 证 REST「相符应 200」那条断言）。
   - 终审之前补的三条：M28 = 409 之后回 true——源码标记守卫原先没有 `return false;` 的绊线（浏览器套件同一处空锁的 Rust 侧，`355c3ca9`）；M29 = store 的比对在边界上过拒（`!=` → `<=`）、拿 REST 用例跑，直接杀在「期望值相符应 200」上——那条断言此前没有直接杀它的变异；M30–M32 是终审处置后前端新增的三道绊线（加载并行取、令牌在发请求时才取、先取行再取版本链——前两条就是终审前的实现形态）。
   - 定向复审处置之后补的四条（钉复审 Minor-1 / Minor-2 / Minor-3 带来的四道新守卫）：M33 = 版本链入口的令牌挪到确认框关闭之后才取（终审前的形态——「旧确认正文 + 新令牌」）；M34 = `rollbackTo` 不再对令牌设防（缺省 / 非数的令牌照发）；M35 = 版本链入口漏传令牌；M36 = 别处单独改写版本链（行与链不再成对更新）。
   - **M28 在处置后的尖端 `06562821` 上存活**——处置自己引入的空锁：令牌设防块里也有一句 `return false;`，而源码标记守卫对 409 分支的检查按子串查这句话——设防块里的那句遮住了它，「409 之后回 true」的变异不再让守卫红（那一轮判决表的注释：守卫「没有红在『rollbackTo 对 409 须提示并重读本行』上（实得 ok）」）。变异批抓出；守卫改成钉到四行的连续字面（尾项 `bb89e8cf`），在新尖端上那 11 条全部 killed（上列）。
   - M29 那一轮的墙钟 2934 秒不是耗时：18:59:46 起跑、19:48:41 结束，其中编译 20.9 秒、用例 1.97 秒，其余是笔记本合盖睡眠（`pmset-log-m29.raw`：18:59:39 进入 `Clamshell Sleep`、19:48:35 才唤醒）——不是卡住、不是 cargo 等锁（原始输出里没有 Blocking 行）。墙钟读数不作耗时依据。

5. **全量门**（`scripts/test-all.sh` 四段；`== test-all ALL PASS ==`、rc=0）：本批在分支尖端上的那一次门——动了 store 契约，`docs/testing.md` §3.7 的触发行；不是为合并跑的。它同时是批 N 二十级欠的那一次（main 自那批合并后只有文档提交，这一门的被测树覆盖它）。被测尖端 `355c3ca9`，2026-12-23 19:56:54 起跑（宿主 load1 5.03）、2026-12-23 20:11:04 完成，用时 850 秒（workspace 755 秒、examples 45 秒、clippy 50 秒、fmt 0 秒），**2575 / 0 / 105**；`test result:` 行 105 条、其中 101 条至少跑了一条用例。
   - 新增用例对账：比上一校准（2563 / 103）净增 12 例、2 个测试目标——lingtai-store 6 条（`an_applied_proposal_cannot_leave_the_archived_state_by_rollback` / `an_applied_deprecation_proposal_is_final_too` / `the_final_guard_needs_the_pointer_and_the_applied_snapshot` / `a_stale_latest_version_takes_the_rollback_down` / `a_stale_view_is_answered_before_the_final_guard` / `a_latest_version_expectation_is_judged_after_the_row_lock_on_pg`；五条双后端矩阵 + 一条 PG 独有，各按 1 例计）、lingtai-memory 1 条（新目标 `lingtai-memory/tests/rollback_precondition.rs`）、lingtai-server 门时 5 条（`static_ui` 里 1 条 + 新目标 `lingtai-server/tests/rollback_precondition.rs` 里 4 条），逐条对上。
   - 门之后任务审查处置加了 413 用例一例（第 2 条）——尖端上的预期计数自此是 **2576 / 105**；其后两轮审查处置没有增删 Rust 用例（加的是用例里的断言与浏览器断言）。门之后的 6 笔（其中 4 笔动了 `crates/` 与 `scripts/`，另两笔纯文档）不为它们重跑全量门（Ruling R-21-7，沿 R-19-20 / R-20-12 的先例）：相对 `355c3ca9`，`crates/` 与 `scripts/` 下增删 326 行（增 289、删 37）= Rust 生产代码 3 行、全是注释 + 前端 39 行 + 测试 166 行 + 验证脚本 118 行；改在受影响面上重跑（第 3、4、6 条）。推送之前的那一次全量按 §3.7 在推送尖端跑，预期 **2576 / 105**。
   - 起跑时脚本打了两条 WARN（load1 > 4；lingtai% 库上有别的会话的空闲连接——8 条，不在两个共享测试库上），门没有受影响。

6. **浏览器级**（动了 `static/`；`scripts/ui-verify.sh`，真浏览器对真 serve）：
   - 处置之前的形态（`355c3ca9`，源码树形态的页面套件，`--build`）：203 / 203。
   - 任务审查处置之后的全套（`0dd940ba`，两种交付形态 × 三套件，`--build`）：853 / 853〔页面套件 203 × 2、OAuth 授权流套件 59 × 2、管理控制台套件 164 × 2、沙箱自检 1〕。
   - 终审处置（读序，Minor-1）：源码守卫先红后绿（第 2 条）；页面套件 205 / 205（`ui-fix2-dev-pages2.out`；读数取自提交之前的工作树，HEAD `0dd940ba`、未提交 3）——比处置前多的两条是新流程「加载时两次读之间落进一次写」（下称加载交错流程）：版本链请求到达时扣 150 毫秒、经接口置顶再放行，页面取回了置顶之后的行，确认框列上置顶位的撤回、请求带相符的期望值、回滚 200。
   - 终审处置形态上的前端变异（尖端 `0db45d0c`，源码树形态的页面套件 205 条；各自落变异 → 跑 → 复原 → 核工作树干净；读数留档副本 `.bak-0db45d0c`）：FM1（回滚请求不带键）198 PASS / 7 FAIL——三条「请求体带键」全红，409 流程跟着红四条（服务端答 200、行被照常恢复）；FM2（409 之后回 true）204 / 1——只红在「这条流程里不出『已恢复』」；FM3（加载时并行取行与版本链 = 终审前的实现）203 / 2——恰好红在加载交错流程两条（页面没取回置顶之后的行；确认框没列置顶位的撤回、请求带了没看到过的新令牌、回滚 200）。三条都被杀；该形态上的全套（`0db45d0c`，`--build`）857 / 857〔页面套件 205 × 2、OAuth 授权流套件 59 × 2、管理控制台套件 164 × 2、沙箱自检 1〕。
   - 定向复审处置（Minor-1 / Minor-2 / Minor-5；复审观察 O-3(a)）：源码守卫先红后绿（第 2 条）；页面套件 208 / 208（`ui-recheck-dev-pages.out`；读数取自提交之前的工作树，HEAD `0db45d0c`、未提交 10）——比上一形态多的三条是另一条新流程「弹框期间页面重读」（下称弹框重读流程）：置顶请求在途时〔PATCH 的应答被扣到确认框打开之后才放行〕仍能点开恢复的确认框，页面在弹框期间重读——确认框按弹框时的行算（不列之后的置顶）、重读完成时确认框还开着；点确认发的是弹框前看到的令牌、服务端答 409、页面提示并重读、这条流程里不出「已恢复」；行仍是归档态、置顶留在行上、版本链没有多出回滚那一条。「令牌在算确认正文处取」这一半此前只有源码标记守卫，这三条是它的行为证据；同一轮把加载交错流程里的一次硬点击改成软等待（恢复入口缺席落在断言上，不让套件等满点击超时后异常中止）。
   - 最终尖端 `bb89e8cf` 上的前端变异（源码树形态的页面套件 208 条；做法同上）：FM1（回滚请求不带键）199 PASS / 9 FAIL——三条「请求体带键」全红，409 流程跟着红四条（服务端答 200、行被照常恢复），弹框重读流程红两条；FM2（409 之后回 true）206 / 2——上一形态的那一条与弹框重读流程的「不出『已恢复』」一条；FM3（加载时并行取行与版本链）206 / 2——恰好红加载交错流程两条、不碰弹框重读流程；**FM4（令牌在发请求时才取——终审前的实现）206 / 2——恰好红弹框重读流程两条**：请求带了重读之后的新令牌、服务端答 200、置顶被悄悄撤掉（终审之前页面就是这个形态，此前没有行为覆盖）。四条都被杀；各条红里的弹框重读流程断言数依次是 2 / 1 / 0 / 2。
   - 最终前端形态上的全套（`bb89e8cf`——即最终尖端，两种交付形态 × 三套件，`--build`）：**863 / 863**〔页面套件 208 × 2、OAuth 授权流套件 59 × 2、管理控制台套件 164 × 2、沙箱自检 1〕。
   - 套件本身的三处修补：提示条逐条叠放、各自 2.8 秒即散（`common.js`），409 流程原先只读首条——409 之后 `rollbackTo` 若回 true，「恢复」入口照常出「已恢复」（叠上去的第二条），只读首条的断言照样成立（空锁）；改成首条出现后轮询 20 次 × 100 毫秒取文本并集、断言并集里没有「已恢复」。新流程确认之后回滚在确认框关掉才发出，读数原先读早了——加等待应答的循环。加载交错流程里的恢复入口原先是一次硬点击（本段唯一没有软等待护着的）——改成入口在场才点（定向复审 Minor-5）。

7. **审查**：
   - 任务审查（sonnet）：规格符合性通过（设计 1–7、边界六条逐条对上；两处用例数超出规格所列——store 六条对四条、REST 四条对三条——都是良性的覆盖超出）；**0 / 0 / 3 Minor**，都是文档与 wire 边角的记档缺口，全部处置（`0dd940ba`，只动测试与文档）。Minor 1（超限请求体答 413——审查者标「推断」）：实测确认，接受并记档——冻结契约第 24 条补一句、api 两语补句、新用例一条钉住「不当成不带键放过、不回滚」（Ruling R-21-10）；Minor 2（序列形态请求体 `[5]` 与对象同义）：Ruling R-21-8 已裁，文档补半句；Minor 3（「写入任何东西之前」与事务内次序差半步）：六处改成「写回之前」。范围外观察（浏览器套件一处断言复用的 `lastVersion` 取链长而不是最大 `version_no`）当时记进规格 §七-7，终审处置里顺手改掉。
   - 整分支终审（opus）：结论「可以合并」；**Critical 0 / Important 0 / Minor 3**，上一轮三条 Minor 的处置复核为正确且充分；三条对标（Kubernetes 的校验器随对象走、RFC 的头形态、Stripe 的不可变落在对象状态上）。Minor-1（读序缺口）对码核实成立——`reload()` 并行取行与版本链、令牌取自版本链，两次读之间落进一次写时页面成了「旧行 + 新令牌」：裁在本分支内修（Ruling R-21-11：加载先取版本链、再取行；令牌由调用方在算确认正文的地方取、传给 `rollbackTo(versionNo, expected)`）；Minor-2（超限请求体的 413 先于鉴权门，审查者标「推断」）：实测成立，文档与用例补半句、补非管理员一支；Minor-3（一条空锁断言）：删。§七-1（apply 事务处的守卫）终审倾向现在做、不阻塞——留账、列为下一批首位（Ruling R-21-12）；范围外观察（批准面对提案行自身内容的版本前置条件）→ 规格 §七-8。处置提交 `13a485fc`（代码）与 `0db45d0c`（文档）。
   - 定向复审（opus）：复审终审处置的两笔（`13a485fc`、`0db45d0c`）：**「三条处置全部到位、没有引入回归」；Critical 0 / Important 0 / Minor 8**——残留都是守卫精度与文字层面，逐条对码核实后全部处置（`f882dc1e` 代码、`06562821` 文档）。M-1（「弹确认框之前取期望值」的守卫没有位置约束）→ 对两处取值各断言「到其后第一个 `await confirmAction(` 之间没有 await」；M-2（`, expected)))` 不点名 `rollbackTo`；`rollbackTo` 对缺省 / NaN 的令牌不设防）→ 守卫补回两处调用的点名，`rollbackTo` 对不是非负整数的令牌拒发、提示并回 false（Ruling R-21-13）；M-3（别处单独改写行或链时守卫照过）→ 行与链的两处赋值各恰一次的计数；M-4（reload 守卫查到注释、字面钉死）→ 去注释行之后查，断言消息写明字面标记；M-5（加载交错流程里的一次硬点击）→ 软等待；M-6（413「先于鉴权」只对 handler 里的角色门成立——审查者标「读码推断」）→ 实测未认证 + 3 MiB 答 401，四份文档与注释改准、413 用例补匿名一支；M-7（规格 §四-1 两行没随动）→ 随动；M-8（§七-1 的检测口径不可跑）→ 补成两个后端各一条 SQL，实跑过（四行夹具里恰命中该命中的那一行；两个共享 PG 测试库的真表各 0 行）。三条观察：O-3(a) 做成浏览器新流程「弹框期间页面重读」的三条断言（第 6 条）；O-3(b)、O-1（413 的边界没有钉）、O-2（详情页首次加载 404 的呈现——批前既有）记进规格 §七-10 / §七-11 / §七-9（Ruling R-21-14）。
   - 复审之后的尾项：定向复审处置之后在 `06562821` 上重跑受前端与守卫影响的 11 条变异：10 条 killed、**M28（409 之后回 true）存活**——处置给 `rollbackTo` 加令牌设防时多了一句 `return false;`，守卫对 409 分支按子串查的绊线被它遮住。守卫改成钉到四行的连续字面（`bb89e8cf`，只动 `tests/static_ui.rs`）：守卫 1 / 0，在新尖端上那 11 条全部 killed（第 4 条）；前端另加 FM4（令牌在发请求时才取）——恰好红弹框重读流程两条（第 6 条）。这一笔之后在最终尖端上的读数：浏览器级全套 863 / 863、`static_ui` 46 / 0、fmt / clippy 过（第 3、6 条）。

8. **没有跑的与理由**：accept-m3——`scripts/accept-m3.sh` 不打回滚端点（`git grep -ic rollback` 无命中，`accept-grep.raw` 读自 `0db45d0c`；脚本自那以后零改动、最终尖端上重新数仍无命中），本批没有存储结构变化（Ruling R-21-6）；真模型行为门——没有动 prompt、检索可见性与接线；合并之后不重跑任何测试——合并是仓库主人的决定，届时只核合并树与分支尖端同树。

9. **共享测试库**：本批没有迁移，两个共享 PG 测试库的版本账没有动，也没有建独立新库。PG 独有的行锁交错用例（`a_latest_version_expectation_is_judged_after_the_row_lock_on_pg`）在共享测试库上跑：另一会话在事务里 `SELECT … FOR UPDATE` 扣住自己夹具那一行，等回滚在行锁上等满 0.8 秒的观察窗之后提交——不落 DDL；进程在窗口里被杀，那个事务随连接断开回滚。

10. **过程事故**（都没有进提交）：
   - 变异预期杀点推错六处：五处由起批前的推演抓出（第 4 条），M23 由整批的实跑抓出（预期表错，订正后重跑）。
   - 浏览器套件的一处空锁与一处读早（第 6 条末条）——前者由推 FM2 时的推演发现，后者由加载交错流程第二条断言的红发现。
   - 定向复审处置引入的一处空锁：源码标记守卫对 409 分支按子串查 `return false;`，被同函数里新加的令牌设防块遮住（第 4 条的 M28）——处置之后源码标记守卫与浏览器套件都是绿的，这处空锁只有变异批抓得出。
   - 变异跑批器与补丁脚本的几处笔误：M29 的 killer 一度写成 `MSG_REST_TEXT`（改回 `MSG_REST_MATCH`）；M27 的说明文字把版本链入口写成「恢复」入口；给跑批器打补丁时嵌套反斜杠的锚点两次不中（改用不含反斜杠的子串）、预期表的文案锚点用了真换行（源码里是字面 `\n`）；一处断言过宽（`not any(l.startswith("7. **"))` 命中了 §二 设计条第 7 条）——都由恰一次断言或干跑拦下。
   - 浏览器级前端变异 FM4 落变异时两处缩进记错（版本链入口的锚点多写两个空格、「恢复」入口的多写两个），补丁的恰一次断言拦下；在临时副本上干跑四条全过之后才落到工作树上。
   - 同名读数文件差一点被下一轮覆盖：最终尖端上的 FM3 / FM1 / FM2 起跑之前，先把上一轮的读数文件改名留档（`.bak-0db45d0c`），取数脚本改读留档副本。
   - 上一轮成文时给取数脚本追加段改了六处才过：只动一侧的变异条数我记成各 10 条（实读各 8 条）；新增测试目标没有去重；存储层红灯的红在哪我记成「裸 unwrap」（实读是带臂标签的行为语句——「应成功」处的裸 unwrap 是后来换掉的，红阶段红在「应被拒」上）；REST 红灯的消息按冒号切错；heredoc 里多层转义写坏一行（语法检查拦下）；追加段留了一行残留代码（补丁脚本自己的自检拦下）。
   - 把取数脚本适配到最终形态时，我手写的预期与实读不符、被断言拦下的七处：全量门之后 Rust 生产代码的增删行按上一轮读数外推成 5（实读 3）；`crates/` 下的文件数写成 3（实读 6）；提交数写成 4（实读 6，其中动了 `crates/` 与 `scripts/` 的是 4 笔）；复审处置那一轮的 413 读数并进了「5 / 0」那组断言（实读 1 / 0——只点了带匿名一支的那一条）；那轮红灯的消息凭记忆写成等值断言（实读首行 = 断言文案 + 被查源码正文的第一行——「红灯红在哪」要读原始输出再落笔，这是第二次）；提示条轮询的源码常量「恰一次」被弹框重读流程里的同形代码破掉（两处、取值一致，改成「指定次数且取值一致」）；补丁脚本里混进一行占位代码、另有两处锚点不中（自检与恰一次断言拦下）。
   - 成文脚本与套用器的自检断言同样错了六处才过：新增用例清单里 `static_ui` 那条排在最后（差异里新目标在前，我写成在首位）；store / memory 读数的未提交数是 27（我写成与 server 同一个 35）；读数经 JSON 往返后 tuple 成了 list；裁定 R-21-11 写在条目里、不是独立的行（滚动函数单独特判）；成文自检里门的读数在状态头与第 5 条各一次（我写成恰一次）、用例名在全量标准句里也出现（多两次不是一次）。每处都是拿真实读数才对上——手写的结论句靠不住，成文一律按读数生成。
   - 规格 §七-1 检测口径的实跑读数差一个库：规格里写的「两个共享测试库的真表上各 0 行」落笔时只有 `lingtai_tantivy` 那一个库的读数（`detect-sql-pg2.raw`）——收口通读对着读数文件核出来的；补跑另一个库（只读事务），两个库各 0 行（`detect-sql-pg3.raw`）。手写的事实句又超前了读数一处。
   - M29 那一轮的墙钟读数（第 4 条）：先查了 `pmset -g log` 才排除了卡住。
   - 成文预览通读的订正见收口提交的说明。

**合入记档（2026-12-23）**：仓库主人回「合并然后继续 (Recommended)」＝放行合并、不推送、接着做下一批。main 自本批开工以来没有前进（`7b48c9dd`），`git merge --ff-only` 把分支 14 笔快进带入 main——没有合并提交，main `7b48c9dd` → `756d3236`，合并树 `86310602ed686be1e0fd781ba887e2cc238df1be` 与分支尖端同树；合并后没有重跑任何测试（全量门 2575 / 0 / 105 的读数在 `355c3ca9` 上取，见上面第 5 条；其后在 Rust 生产代码上只有 3 行注释，其余是前端、测试、验证脚本与文档——推送尖端上欠的那一次全量按 §3.7 在推送时跑，预期 2576 / 105）。合并点上 main 领先 origin 308 笔（不含这笔合并点收口提交），推送等仓库主人的指令。

### 裁定（账本终态滚动；全文在 `.superpowers/sdd/2026-12-23-rollback-precondition/progress.md`，不入库）

- **R-21-1**（前置条件的令牌形态）：取「链上最新快照号」`expected_latest_version`，不取批 N 十三级 §七-5 字面的 `expected_status`，也不上 ETag / `If-Match` 头——版本号一个键盖住「恢复」与「回滚到此版」两个入口的同状态 / 跨状态两类丢失更新，与 Kubernetes `resourceVersion` 同形；令牌是现成的（`snapshot_old_version` 里那句 `MAX(version_no)`），不加 schema。错的代价：API 调用方多读一次版本链才知道该带什么值（详情页本来就读）。
- **R-21-2**（状态码）：前置条件不符沿 `CoreError::Stale` → 409（批 N 四级的先例，也是 Kubernetes 的答案），不另起 412——同一类失败在同一个 API 里两个码才是不一致。错的代价：按 RFC 9110 条件请求惯例写的客户端把 409 读成别的冲突（文案里有期望值与实得值）。
- **R-21-3**（终局守卫的判法）：三个条件——目标快照非归档 × 行带提案指针 × 链上有保留 reason 快照；不要求行的现状态是归档。指针这一条让「自由文本字段上的 magic value」只对提案行生效（与详情页判法同口径）。错的代价：一条带指针、链上有应用快照、却已不在归档态的行回不到非归档态（那正是要拦的形态）。
- **R-21-4**（apply 事务不另加守卫）：回滚是已应用提案行离开归档态的唯一一条路（规格 §一-7），本批堵在这里；apply 处的纵深只对批前存量有用，记规格 §七-1，等触发条件。错的代价：批前已经回到在途的行仍可被再批准一次（main 未推送、特性 2026-12-21 才落地——推断存量为零，没有查库）。
- **R-21-5**（畸形 body → 400）：`CoreError::Invalid`，不沿登录 / 抹除面的 422——在这个端点上 422 是状态机拒绝（终局守卫）的码，同一个端点两种含义不共码。错的代价：按 422 写的调用方把 400 当成别的错（文案点明 `invalid rollback body`）。
- **R-21-6**（accept-m3 不跑）：`scripts/accept-m3.sh` 不打回滚端点（`grep -i rollback` = 0 行），本批动的面它补不上。
- **R-21-7**（全量门的位置）：动了 store 契约 → 本批在分支尖端跑一次；修复波次动了生产代码就在新尖端再跑，其后只有注释 / 文档 / 断言的失败消息则不重跑（沿 R-19-20、R-20-12）。
- **R-21-8**（请求体形态沿 serde 缺省）：`{"expected_latest_version": null}` 与键缺席同义、序列形态（`[1]`）与对象同义——都是 serde 派生反序列化的缺省，仓库里其余带结构体请求体的面一样；不为这一个端点另立严格形态。错的代价：调用方发了形态古怪但恰好解得出的体，会被当成带了前置条件（值就是它写的那个数）。
- **R-21-9**（判定次序 403 → 400 → 404）：鉴权门（按条目 scope 判 Admin）之后才解析请求体，越权者拿 403；缺 id 的 404 由服务层给、排在解析之后（缺 id + 畸形 body 答 400）——与「scope-ACL 门面：在场但越权 403、缺 id 404」的既有口径比不新增区分面。次序由 REST 用例钉住、由变异 M24 证判别力。
- **R-21-10**（Minor 1，超限请求体）：审查者标「推断」——实测确认：回滚路由加 `Bytes` 提取器后受 axum `DefaultBodyLimit`（2 MiB）约束，3 MiB 请求体答 413、什么都不写；批前该路由不读 body、超限体照常回滚。裁定：接受并记档（与其余 JSON 端点同一个框架缺省上限，没有调用方会带超限回滚体）——冻结契约第 24 条补 (c)、api 两语补句、新用例一条钉住「不当成不带键放过、不回滚」。若错的代价：将来有调用方确实要带大请求体，届时单独放宽这一个路由。
- **R-21-11**（终审 Minor-1，读序缺口）：在本分支内修——加载先取版本链、再取行（落进两次读之间的写只会让令牌过期 → 409）；令牌改由调用方在算确认正文的地方取、传给 `rollbackTo(versionNo, expected)`。Kubernetes 式的正解（随行读返回链上最新号）要动单条读面，记规格 §七-7。若错的代价：页面加载多一个串行请求的时延（本地几十毫秒）。
- **R-21-12**（§七-1 apply 事务处的「已应用」守卫——终审倾向现在做）：留账、列为下一批首位。理由：它再动一次 store 契约的语义（全量门与审查再走一轮，超出「一次修复派单」的范围）；存量推断为零（`"proposal applied"` 快照 2026-12-21 才落地、未推送）；按终审建议把检测口径写进 §七-1（行 = pending 且带指针、链上有应用快照——升级前后各查一次，见到再做）。若错的代价：批前已经回到在途的存量行仍可被再批准一次（检测口径在手，一次查询就能知道有没有）。
- **R-21-13**（令牌设防的呈现）：`rollbackTo` 对不是非负整数的令牌拒发——提示（新 i18n 键 `mem.rb.token.missing`，两表）并回 false，入口据此不出成功提示；不采纳复审者修法里的 `throw new Error(…)`（英文原文进横幅）。理由：这是页面上用户看得到的结果（请求没发出），仓库规范是用户可见文案双语；回 false 与 409 分支同一形态，入口不必再分一类。错的代价：令牌缺失时用户看到的是一句可读的提示而不是一段英文异常——排查时少一行栈。
- **R-21-14**（复审观察的取舍）：O-3(a) 本批做（成本一条流程，补上「令牌在算确认正文处取」这一半的行为证据）；O-3(b)（扣住行读的第三条流程）、O-1（413 的边界两支——会让用例依赖框架缺省值）、O-2（首次加载 404 的呈现——批前既有、与本批无关）留账，记规格 §七-10 / §七-11 / §七-9。错的代价：三条留账里若有人先踩到，多一轮排查。

## 七、后续账

1. **apply 事务处的「已应用」守卫**：回滚是已应用提案行离开归档态的唯一一条路（§一-7），本批堵在这里之后新的存量不再产生；`apply_memory_proposal` 里再加一句 `EXISTS` 只对「本批落地前已经经 REST 回到在途的行」有用。触发条件：出现第二条复活路径（含将来任何新增的行状态写入口），或真在库里见到链上有应用快照的 pending 提案行。做的时候要一并处理页面上「pending 且链上有应用快照」的行不出「批准」——审核页没有版本链数据，那一面只能靠 422 文案。**检测口径**（终审建议写明；定向复审 Minor-8 补成可跑的查询）：行 = `pending` 且带 `lt:edit:` / `lt:deprecate:` 指针、版本链里有 `reason = "proposal applied"` 的快照——升级前后各查一次，见到再做。两个后端各一条（2026-12-23 实跑过：四行夹具里恰命中该命中的那一行，两个共享测试库的真表上语法过、各 0 行）：

   ```sql
   SELECT m.id
   FROM memories m
   WHERE m.status = 'pending'
     AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) s
                 WHERE s.value LIKE 'lt:edit:%' OR s.value LIKE 'lt:deprecate:%')
     AND EXISTS (SELECT 1 FROM memory_versions v
                 WHERE v.memory_id = m.id AND v.reason = 'proposal applied');
   ```

   SQLite 侧同一条，把 `jsonb_array_elements_text` 换成 `json_each`（`sources` 是 JSON 文本）。整分支终审倾向现在做、不阻塞；裁留账（Ruling R-21-12：它再动一次 store 契约的语义，全量门与审查要再走一轮，存量推断为零），列为下一批首位——**2026-12-24 由批 N 二十二级做掉**（`2026-12-23-apply-applied-guard.md`：apply 事务处的守卫、详情页对回到待审的已应用行不出批准入口；审核页仍靠 422 文案，见该规格 §七）。
2. **保留 reason 的结构化标记**（沿批 N 十三级 §七-6）：本批多了一个读者——两个后端回滚事务里的 `EXISTS`（常量绑定）。改成结构化键时它一并跟，并在那次把前端 `PROPOSAL_APPLIED_REASON` 的精确匹配换掉。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `2ca63454`）——前端那一半随 #113 换掉；回滚事务里的 EXISTS 读者保持常量绑定（没有改成结构化键——库内不加列、写入口已收成专用入口）（清账台账 #185）。〕
3. **显式的 `Archived → Active` 转移**（沿批 N 十三级 §七-2）：长期方向没变。本批的前置条件键落在回滚端点上；那次做恢复转移时带同一个键（`expected_latest_version` 的语义与端点无关）。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `e5dbfda0`）——恢复转移带 `expected_latest_version`：行锁之后比对，不符 409、零写（随 #109 落地）（清账台账 #186）。〕
4. **已应用行上的 422 在页面上只有错误横幅**：留在旧页面（行还是 pending 时打开的）上点「回滚到此版」，带键的请求先答 409（视图过期，页面重读后入口自己消失）；不带键的旧脚本直接见到 422 文案。两种都有明确去处，不为它加页面分支。
5. **409 应答体不带实得版本号的结构化键**：现在期望值与实得值都在文案里。前端用不上（直接重读）；出现需要不重读就知道差多少的调用方时再加 additive 键。
6. **升级当刻开着没刷新的详情页不带键**：静态资源带 `cache-control: no-cache`（`crates/lingtai-server/src/ui.rs:44`、`:69`），升级后的下一次加载就是新脚本；不带键的只剩升级当刻开着、没刷新的那一页——那一页的回滚没有前置条件（终局守卫不受影响，它在服务端）。
7. **单条读面的 DTO 带 `latest_version`**（终审对标的正解——Kubernetes 的校验器随对象走）：本批的令牌取自另一次读（版本链），详情页靠取数次序（先版本链、后行）保证「令牌不晚于它所对照的那次行读」；随行读返回链上最新号（与行同一条语句或同一快照里取出）才能不依赖次序。代价是单条读面扩形（两个后端的读语句与 DTO），出现第二个带前置条件的页面入口、或给详情页加轮询时做。（任务审查的那条范围外观察——浏览器套件一处断言复用的 `lastVersion` 取链长——已在终审处置里顺手改成取链上最大快照号。）
8. **批准面对提案行自身内容的版本前置条件**（终审的范围外观察）：在途提案行的正文可经 PATCH 改（`MemoryService::update` 只拒新增的保留指针），批准用的是批准那一刻的提案内容、不是审阅时看到的那份——与 `expected_target_pinned` 同一类（审阅 → 批准之间的旧视图），回滚面的 `expected_latest_version` 是同一把钥匙。另批。
〔2026-12-29 清账回标：已做（清账 ③ 组，提交 `bac1274f`）——批准在途提案带内容前置条件：契约 `apply_memory_proposal` 加可选的 `expected_proposal_version`，PG 在提案行的行锁之内比对（锁序仍是目标行 → 提案行）；REST 单条键 + 批量面逐行表；Web UI 三个批准入口带令牌（审核页另重取本行比对内容）。MCP / CLI 的批准不带（范围只圈 REST）（清账台账 #191）。〕
9. **详情页首次加载时行读答 404 停在骨架 + 横幅**（定向复审的范围外观察，批前既有）：`render()` 的 `mem.notfound` 分支在失败路径上走不到——`reload()` 的行读抛出后没有重渲染。本批没有改它。
10. **浏览器套件可选的第三条流程**（定向复审的范围外观察）：扣住行读（而不是链读）、经接口置顶再放行 → 确认框列上置顶位、请求带旧令牌 → 409 → 重读——钉住新实现下「两次读之间落写 = 假过期重读」这条设计降级路（现有流程里那次写落在链读被放行之前，走不到这条路）。
〔2026-12-29 清账回标：已做——批 N 二十三级 `245666f7`：假过期（令牌旧、行新）答 409、页面提示并重读本行，两条断言在场景 `pins-archive-review`（清账台账 #193）。〕
11. **413 的边界没有钉**（定向复审的范围外观察）：413 用例只打了 3 MiB 一点，文档里的「2 MiB」靠 axum 的缺省值（`DefaultBodyLimit`）；要钉数字可加边界两支（2 MiB 恰好不 413、2 MiB + 1 字节 413）——会让用例依赖框架缺省值，暂不做。
