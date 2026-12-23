# 批 N 二十一级：回滚的前置条件与服务端守卫（rollback-precondition）

> 状态：规格落档、未开工（分支 `rollback-precondition`，基线 main `7b48c9dd`；2026-12-23）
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
3. **全量门**：动了 store 契约 → 本批在分支尖端跑一次 `scripts/test-all.sh`；修复波次动了生产代码就在新尖端再跑一次，其后只有注释 / 文档 / 断言的失败消息则不重跑（沿 R-19-20、R-20-12）。新增用例逐条对账后再写预期计数。
4. **浏览器级**：动了 `static/` → `scripts/ui-verify.sh --build` 全套在最终的前端形态上跑一次（两种交付形态）。
5. **变异核验**：每道守卫配条目——终局守卫去掉 / 条件写反 / 少判指针 / 少判保留快照、前置条件去掉 / 挪到行锁之前、服务层不拒负数、REST 对畸形 body 静默放过、前端不带键 / 不处理 409。预期表落笔前先推每条被谁杀；新变异先拿一份真实红读数自检判决器。
6. **不跑**：真模型行为门（不涉及 prompt / 解析 / 检索可见性）；accept-m3 只在它打到回滚端点时跑（开工时 grep 核实后记进账本）。

## 五、对标（原句经 curl 取页核对，2026-12-23）

| 产品做法 | 本仓现状（批前） | 差距 | 修正 |
|---|---|---|---|
| HTTP 条件请求：`If-Match`「is most often used with state-changing methods (e.g., POST, PUT, DELETE) to prevent accidental overwrites when multiple user agents might be acting in parallel on the same resource (i.e., to prevent the "lost update" problem)」，前置条件不成立则「respond 412 (Precondition Failed)」（RFC 9110 §13.2.2 / §13.1.1） | 回滚请求不带任何校验器 | 并发下的丢失更新 | 可选键 `expected_latest_version`，不符 409 |
| Kubernetes：更新请求可带 `resourceVersion`——「In the event that the resource has changed (the resourceVersion the client provided is stale), the API server returns a 409 Conflict error response.」；「Clients that need effective detection of lost updates should consider making their request conditional on the existing resourceVersion」（API Concepts） | 同上；仓库里已有同形先例——批准面的 `expected_target_pinned` 不符 → `CoreError::Stale` → 409 | 状态码与令牌形态要选一个 | 取 Kubernetes 的 409：与批 N 四级同一类失败同一个码（RFC 的 412 是给 `If-Match` 头的；同一类失败两个码才是不一致）。令牌取链上最新快照号——本仓现成的变更计数，不加 schema |
| Stripe 发票：定稿即终态——「You can no longer change most details of a finalized invoice.」；要改就另起对象——「To make more substantive changes, create a new invoice and void the old one.」；冲正不替换原件——「A credit note reduces the amount of a finalized invoice without voiding and replacing the original invoice.」（How invoicing works） | 已应用的提案行只在详情页不出入口，REST 回滚端点不拦 | 终态只有前端在守 | 终局守卫进回滚事务：已应用的提案行不离开归档态；撤销在目标行的版本链上，要再改就新提一条（文案点明这两处） |

未采纳的做法：**ETag + `If-Match` 头**——要给每一种记忆读面都发 ETag，改动面铺到全部读面；仓库的前置条件惯例是请求体里的 `expected_*` 键，沿它。**`expected_status`（只声明「仍是归档态」）**——批 N 十三级 §七-5 的字面提法；只挡得住状态变化，同状态下的内容变更（恢复 → 编辑 → 被恢复、启用态下两次回滚）照样丢，而且「恢复」与「回滚到此版」要各写一套。版本号一个键两个入口都盖住。

## 六、门与审查链（开工后填）

（本节在实现、审查、变异核验与各道门跑过之后，由收口取数脚本按落盘读数成文——提交链、TDD 红绿、受影响 crate、全量门、浏览器级、变异判决、审查链与裁定。）

## 七、后续账（未开工）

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

   SQLite 侧同一条，把 `jsonb_array_elements_text` 换成 `json_each`（`sources` 是 JSON 文本）。整分支终审倾向现在做、不阻塞；裁留账（Ruling R-21-12：它再动一次 store 契约的语义，全量门与审查要再走一轮，存量推断为零），列为下一批首位。
2. **保留 reason 的结构化标记**（沿批 N 十三级 §七-6）：本批多了一个读者——两个后端回滚事务里的 `EXISTS`（常量绑定）。改成结构化键时它一并跟，并在那次把前端 `PROPOSAL_APPLIED_REASON` 的精确匹配换掉。
3. **显式的 `Archived → Active` 转移**（沿批 N 十三级 §七-2）：长期方向没变。本批的前置条件键落在回滚端点上；那次做恢复转移时带同一个键（`expected_latest_version` 的语义与端点无关）。
4. **已应用行上的 422 在页面上只有错误横幅**：留在旧页面（行还是 pending 时打开的）上点「回滚到此版」，带键的请求先答 409（视图过期，页面重读后入口自己消失）；不带键的旧脚本直接见到 422 文案。两种都有明确去处，不为它加页面分支。
5. **409 应答体不带实得版本号的结构化键**：现在期望值与实得值都在文案里。前端用不上（直接重读）；出现需要不重读就知道差多少的调用方时再加 additive 键。
6. **升级当刻开着没刷新的详情页不带键**：静态资源带 `cache-control: no-cache`（`crates/lingtai-server/src/ui.rs:44`、`:69`），升级后的下一次加载就是新脚本；不带键的只剩升级当刻开着、没刷新的那一页——那一页的回滚没有前置条件（终局守卫不受影响，它在服务端）。
7. **单条读面的 DTO 带 `latest_version`**（终审对标的正解——Kubernetes 的校验器随对象走）：本批的令牌取自另一次读（版本链），详情页靠取数次序（先版本链、后行）保证「令牌不晚于它所对照的那次行读」；随行读返回链上最新号（与行同一条语句或同一快照里取出）才能不依赖次序。代价是单条读面扩形（两个后端的读语句与 DTO），出现第二个带前置条件的页面入口、或给详情页加轮询时做。（任务审查的那条范围外观察——浏览器套件一处断言复用的 `lastVersion` 取链长——已在终审处置里顺手改成取链上最大快照号。）
8. **批准面对提案行自身内容的版本前置条件**（终审的范围外观察）：在途提案行的正文可经 PATCH 改（`MemoryService::update` 只拒新增的保留指针），批准用的是批准那一刻的提案内容、不是审阅时看到的那份——与 `expected_target_pinned` 同一类（审阅 → 批准之间的旧视图），回滚面的 `expected_latest_version` 是同一把钥匙。另批。
9. **详情页首次加载时行读答 404 停在骨架 + 横幅**（定向复审的范围外观察，批前既有）：`render()` 的 `mem.notfound` 分支在失败路径上走不到——`reload()` 的行读抛出后没有重渲染。本批没有改它。
10. **浏览器套件可选的第三条流程**（定向复审的范围外观察）：扣住行读（而不是链读）、经接口置顶再放行 → 确认框列上置顶位、请求带旧令牌 → 409 → 重读——钉住新实现下「两次读之间落写 = 假过期重读」这条设计降级路（现有流程里那次写落在链读被放行之前，走不到这条路）。
11. **413 的边界没有钉**（定向复审的范围外观察）：413 用例只打了 3 MiB 一点，文档里的「2 MiB」靠 axum 的缺省值（`DefaultBodyLimit`）；要钉数字可加边界两支（2 MiB 恰好不 413、2 MiB + 1 字节 413）——会让用例依赖框架缺省值，暂不做。
