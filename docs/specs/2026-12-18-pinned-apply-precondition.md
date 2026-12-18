# 批 N 四级：批准提案的前置条件（知情确认做实 + 关掉自动审的窄窗口）

> 状态：在飞（2026-12-18 开工，基线 main `b6d54bc5`；分支 `pinned-apply-precondition`）。
> 来源：批 N 三级规格 §七 后续账首选「带前置条件的知情确认」与「自动审『判定到应用』窄窗口可拒并退回人审」（出处 `docs/archive/specs/2026-12-18-pinned-quiet-backfill.md`；窄窗口由该批终审 F-1 / F-8 首次记档）。单批无姊妹。

## 一、事实（开工前核实；行号对 `b6d54bc5`）

1. **应用提案的存储契约**：声明 `crates/lingtai-store/src/backend/trait_def.rs:281` `apply_memory_proposal(&self, proposal_id, actor, reason) -> anyhow::Result<Memory>`；实现 `sqlite/memories.rs:660`、`pg/memories.rs:668`；桥 `sqlite/backend_bridge.rs:294`（`on_blocking_pool`）、`pg/backend_bridge.rs:163`；窄视图 `views.rs:330`；测试桩三处各「签名 + 转发」两行——`crates/lingtai-graph/tests/graph_hits.rs:997`、`crates/lingtai-memory/tests/hybrid.rs:5317`、`crates/lingtai-mcp/tests/direct.rs:1211`。
2. **调用位普查**：非测试调用唯一 = `crates/lingtai-memory/src/service.rs:219`（`MemoryService::set_status` 的 apply 分支）；测试调用 16 处（`dual_tests/pinned.rs` 2、`dual_tests/memories.rs` 7、`sqlite/tests/handoffs_proposals.rs` 7）。`trait_def.rs:1307` 与 `sqlite/conflicts.rs:166` 只是注释里的名字。
3. **两后端 apply 事务同序**：提案 pending 校验 → 指针解析 kind / target → 目标读（`fetch_memory(&tx, ..)` / `fetch_memory_tx(&mut tx, ..)`，都不带 `FOR UPDATE`）→ archived 守卫 → edit：快照 + UPDATE（`WHERE id = ?10` / `$10` `AND NOT (status = 'archived' AND ?6 != 'archived'` / `$6::text != 'archived'` `)`）/ deprecate：快照 + UPDATE（`WHERE id = ?2` / `$2` `AND status != 'archived'`），0 行 → `illegal_archived_msg`（`sqlite/memories.rs:969`，`pub(crate)`，PG 侧经 `pg/mod.rs:54` 的再导出清单复用）→ 提案行快照 + 归档 → 重取目标行 → 提交。两条目标 UPDATE 的 SET 清单都不含 `pinned`。
4. **隔离级别与列类型**（实测）：PG 测试矩阵库 `default_transaction_isolation = read committed`；`memories.pinned` PG 侧 `BOOLEAN NOT NULL DEFAULT FALSE`（`pg/migrations.rs:574`，v31），SQLite 侧 `INTEGER NOT NULL DEFAULT 0`（`sqlite/migrations.rs:751`，v30）。仓内已有 `(?N IS NULL OR col = ?N)` 形态先例（`sqlite/events.rs:190`、`sqlite/transcripts.rs:225`）。
5. **`CoreError` 五变体**（`crates/lingtai-types/src/model.rs:653-668`：NotFound / Invalid / IllegalTransition / Db / Io）；`error_response`（`crates/lingtai-server/src/api/mod.rs:367`）映射 Invalid → 400、NotFound → 404、IllegalTransition → 422、其余 500，body 恒 `{ "error": msg }`（无 `code` 键）。非测试源码里没有 `CoreError` 的穷尽 `match`（加变体由编译兜底）。
6. **409 CONFLICT 是本仓既有的「状态冲突」码**：提案单开互斥（`api/memories.rs:378`）、矛盾裁决（`api/conflicts.rs:195`）、交接单 accept（`api/handoffs.rs:479`）等。
7. **批准提案的服务链**：`MemoryService::set_status`（签名 `service.rs:198`，apply 分支 `:207-246`）先 quiet 读提案行判「pending + 带指针」进 apply 分支，否则走通用 `set_status`；门面 `Lingtai::set_status`（`facade.rs:242`）一行转发。`set_status` 的非测试调用方 9 处——`ledger.rs:96`、`facade.rs:369`（自动审）、`service.rs:152`（`add_reviewed` 自动批）、`api/memories.rs:494`（status-batch）与 `:545`（status）、dream 四处（`upgrade.rs:412`、`merge.rs:306`、`cross_check.rs:430` / `:535`）。
8. **REST 请求体** `SetStatusRequest { status, reason }`（`api/memories.rs:437-441`）；handler（`:514`）经 `lt.set_status(&id, target, &actor, &reason)`。MCP 无状态工具、`RestBackend` 不调 `/status`、CLI 无 status 命令——批准面的 REST 以外消费方只有 Web UI。
9. **自动审的窄窗口**：`review_proposal`（`facade.rs:319-379`）quiet 读目标判 `in_auto_domain`（含 `!target.pinned`）→ 判定器（edit 提案配了判定器时是一次 LLM 调用）→ `set_status(&proposal.id, Active, "auto", &reason)`；apply 不看置顶位 → 判定与应用之间目标被人工置顶，提案照常自动应用（事件 `actor = "auto"` + `target_pinned: true`）。Err 臂 warn + 返回 `None`（留 pending）。
10. **详情页批准不带置顶态**（`static/js/memory-detail.js:312-352`）：弹框前重读本行落 `state.m.proposal_target_pinned`（键在场才落），danger 按 `=== true`；确认后请求体只有 `{ status }`。「重取 → 确认」之间目标被置顶的窗口无保护。`api()` 非 2xx 抛 `ApiError`（带 `status` / `body`，`static/js/api.js:8-17`）；`guard` 的 catch 把 `e.message` 送上错误横幅（`common.js:498-505`）；`message(msg, ok)`（`common.js:34`）是轻提示。
11. **审核面两处批准入口**（`static/js/review.js:287` 单条、`:310` 批量）没有置顶可见性，status-batch 请求体无键位。
12. **测试夹具**：store 双后端矩阵 `harness().cases: Vec<(&str, Arc<dyn StoreBackend>)>`（`crates/lingtai-store/src/test_support.rs:23-30`），`nm` / `patch_of` 同文件（`:122` / `:160`）；`crates/lingtai-memory/tests/proposals.rs` 有 `lt` / `active_of` / `patch` / `review_policy` / `events` / `assert_pending`（`:245`，断言「留 pending」四项）/ `pin`（`:695`）与 `FixedJudge` / `FailingJudge` 桩；`crates/lingtai-server/tests/proposals.rs` 有 `authed_test_app` / `make_target` / `propose_edit` / `bearer` / `json_body` / `deprecate_uri`。
13. **ui-verify 置顶面段**（`scripts/ui-verify/suite-pages.cjs`）：8b / 8b' 用 `pr2`（目标 `tTarget2` 未置顶）证弹框前重取两个方向（`:498-526`）；8c（`:528` 起）随后把 `pr2` 批准落地。新断言须排在 8b' 与 8c 之间，并把 `tTarget2` 恢复为未置顶。
14. **文档现行句**：api 两语 `:42`（路由表行）与 `:89-96`（状态裁决段，body `{status, reason?}`）；architecture 两语置顶面句（`architecture.md:817` / `architecture.zh-CN.md:743`）。`frozen-contracts.zh-CN.md` 第 13 条的「置顶目标上的提案不自动应用」是行为注记，本批收紧而非改变。
15. **accept-m3 不触及提案批准路径**（`grep -c 'edit-proposal\|deprecate-proposal' scripts/accept-m3.sh` = 0）；PG 路径由 store 双后端矩阵覆盖。

## 二、设计

零 schema、零新依赖、一个 additive 的 REST 请求键、一个 i18n 键。

1. **`CoreError::Stale(String)`**（`#[error("stale state: {0}")]`）：状态前置条件判负。`error_response` 加一臂 → 409 CONFLICT，body 沿既有 `{ "error" }` 形态。
2. **契约加参**：`apply_memory_proposal(proposal_id, actor, reason, expected_target_pinned: Option<bool>)`。`None` = 不比对（与既有行为逐位相同）；`Some(x)` = 目标置顶位须等于 `x`，否则 `Stale`、提案与目标都不动。两后端各三道纵深：
   - **读后比对**：archived 守卫之后、任何快照之前——不符即返回 `Stale`（事务未写一字）；
   - **条件下沉**：两条目标 UPDATE 的 `WHERE` 恒带置顶条件——edit `AND (?11 IS NULL OR pinned = ?11)` / PG `AND ($11::boolean IS NULL OR pinned = $11)`，deprecate `AND (?3 IS NULL OR pinned = ?3)` / PG `$3::boolean`。`None` 恒真、零漂移；`Some` 时关掉「本事务读后、UPDATE 前目标被并发改位置顶位」的窗口——READ COMMITTED 下 UPDATE 等并发写者提交后在其新版本上重评估 WHERE，置顶位已变即 0 行；
   - **0 行臂归因**：重读目标行——`Some` 且现值仍不符 → `Stale`，否则沿 `illegal_archived_msg`（既有 archived 守卫语义不变；`None` 不重读）。
   消息单点 `stale_pinned_msg(id, expected)`（`sqlite/memories.rs`，`pub(crate)`，PG 侧同 `illegal_archived_msg` 的复用路径）：`memory {id} is pinned, expected unpinned` / `… is not pinned, expected pinned`。
3. **`MemoryService::set_status_with_expectation(id, status, actor, reason, expected_target_pinned: Option<bool>)`**：apply 分支把期望传给 store；**期望只对「批准在途提案」有对象**——落到通用路径时带 `Some` → `CoreError::Invalid`（不静默忽略：忽略会让调用方以为前置条件生效了）。既有 `set_status` 转调 `None`（其余 7 处调用方零改动）；门面 `Lingtai::set_status_with_expectation` 一行转发。
4. **自动审带 `Some(false)`**：域门槛在判定前判过「未置顶」，应用时再核一次——判定器调用期间目标被置顶 → `Stale` → 既有 Err 臂（warn + 留 pending）。窄窗口关掉后 `target_pinned: true` 的事件恒来自人工批准。
5. **REST**：`SetStatusRequest` 加 `#[serde(default)] expected_target_pinned: Option<bool>`；handler 改调 `set_status_with_expectation`（`None` 时与现状逐位相同）。
6. **详情页**：批准在途提案的请求体带 `expected_target_pinned`，值 = 确认框据以渲染的那个（`state.m.proposal_target_pinned === true`——键缺席按 `false`，目标实为置顶则 409，重读后第二次确认必带 danger，fail-closed）；其余状态请求体仍只有 `{ status }`。409 → 轻提示「置顶状态已变、提案未应用」并重读本行（tag 与下一次确认文案跟上），由用户重新裁决。
7. **i18n 键** `mem.st.stale`（zh / en 两表）。

## 三、边界

- **不接的面**：审核面两处批准入口（review.js 单条 / 批量）与 status-batch 不带键——不带键 = 现状（人工越过置顶保护的路径不变），留 UI 批。
- **不做通用化的期望版本号**（`expected_version` 一类）：置顶位是当前唯一有知情确认需求的派生位，按消费面扩位。
- **响应体不加 `code`**：409 在 `/status` 面上只有一个来源，前端按状态码判别。
- **并发严格性不做确定性用例**：方法内没有可注入的「读后暂停」点；机理靠 PG READ COMMITTED 的 UPDATE 重评估（事实 4）与 T-C4 既有形态，列为整分支终审的重点核项。单进程用例下三道纵深互为冗余——只摘其中一道的变异不会红，如实记档（§四）。
- **提案行 × 驳回（→ archived）带键** → 400（期望只对批准有对象）；**提案已不在途带键批准** → 400（先于既有的 422 被判）。
- **MCP / CLI 零改动**；自动审的 deprecate 提案同样带 `Some(false)`（不判定、窗口更窄，统一口径）。

## 四、验收与门

- **测试**（全量门预期 2443 + 4 = **2447 / 0 / 99**）：store 双后端矩阵 1 个（两臂：不符 → `Stale` + 提案仍 pending + 目标不动 + 无快照残留；相符 → 应用；置顶目标 × `None` → 照常应用）；记忆层 2 个（门面知情确认形态三态；自动审窗口——判定器桩在 `judge()` 里把目标置顶）；REST 1 个（409 + 文案 + 零副作用 / 相符 200 / 不带键在置顶目标上照常应用）。
- **浏览器级**（ui-verify 全套，pages 每形态 111 → 115，总 645 → 653）：8d「重取说未置顶、重取到确认之间目标被置顶」——请求体带 `expected_target_pinned: false`、响应 409、页面提示并重读（本行 GET 三次为正向对照）、tag 跟上、服务端提案仍在途且目标未改写。
- **accept-m3 免跑**（事实 15）。
- **变异核验**（落盘日志）：M1 store 实现完全不理会期望（三道全摘）→ store / 记忆层 / REST 四个用例红；M2 自动审改回 `None` → 窗口用例红；M3 摘 `error_response` 的 Stale 臂 → REST 用例红（回 500）；M4 摘服务层的 `Invalid` 臂 → 门面用例红；M5 前端不带键 → 8d 红；M6 前端 409 不提示不重读 → 8d 红。**已知单摘不红**：只摘读后比对 / 只摘 WHERE 条件 / 只摘 0 行臂归因（纵深冗余，由终审人工核 SQL 与语义）。
- **行为门不适用**：无 LLM prompt、无解析语义、无检索可见性改动；REST 键 additive，唯一消费方是本批同改的详情页。
- **四门**：`scripts/test-all.sh`（带 `CARGO_TARGET_DIR=/private/tmp/lt-n4-target`）+ `scripts/ui-verify.sh` 全套；停在本分支的合并确认点，合并点收口沿「合并树与分支尖端树逐字节相同则读数按面等价采纳」口径。

## 五、业界对标（仓库主人用「对比业界成熟做法」检验设计；未在本会话取一手文档核实的标〔推断〕）

1. **Kubernetes 的 `resourceVersion` 前置条件**〔推断〕：写请求带上读到的版本号，不符时 API Server 答 409 Conflict，客户端重读后重试——「确认时看到的状态进写请求」的标准形态。本批是它的单字段最小版：置顶位代替版本号，409 同码。
2. **HTTP `If-Match` / ETag 乐观并发**〔推断〕：标准语义是 412 Precondition Failed。本批用 409 而非 412——前置条件是请求体里的声明而非表示标签，且 409 是本仓既有的「状态冲突」码（事实 6），客户端处置一致（重读 → 重新裁决）。
3. **审核类产品的「裁定依据已变则拒」**：代码评审的 stale approval（源分支有新提交则批准失效）与 CI 的「取消过期队列」是同一原则——依据变化后旧裁定不落地，须重新确认。对应本仓：自动审的判定依据（未置顶）在应用时复核，不再只信判定时刻。
4. **与基线的差距**：基线把知情确认的窗口从「加载 → 点击」缩到「重取 → 确认」（批 N 三级），自动审的窗口是判定器耗时的量级；本批把两处都收到「事务内条件更新」，不再依赖窗口够窄。
