# 批 N 四级：批准提案的前置条件（知情确认做实 + 关掉自动审的窄窗口）

> 状态：已合入本地 main（2026-12-18，合并提交 `78c9d1f9`，未推送；同日开工，基线 main `b6d54bc5`；分支 `pinned-apply-precondition` 尖端 `ac69b831`，代码尖端 `226240e4`；执行轨迹、门读数、合入记档与后续账在 §六 / §七）。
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
16. **写面自带的提案指针行**（任务审查组 A 指出，开工前普查漏掉；事实 16 / 17 的行号对 `fc61e4b8`）：`sources` 在写面（REST save / MCP `memory_add`）是客户端可写的；带 `lt:edit:` 指针的行落 pending 后，`add_reviewed`（`service.rs:112`）过阈值自动批经**普通** `set_status(Active, "auto", ..)` 走进 apply 分支、不带前置条件——红阶段实证「返回提案行而非目标行」。本批修复轮关掉（设计 8）。
17. **跨 scope 的伪造提案行可被人工批准**（控制器自查，修复轮之后发现；终审 F-13 同题；基线既有）：
    - 写面入口不校验 `sources` 里的保留指针前缀（REST save 与 MCP `memory_add` 原样透传）；
    - 批准 `POST /api/memories/{id}/status` 查的是**提案行所在 scope** 的 Admin（`api/memories.rs:544`）；`personal:<user>` 本人缺省 admin（`lingtai-identity/src/guard.rs:33`）；
    - 两后端 `apply_memory_proposal` 按指针里的 id 取目标，不看两行的 scope 关系；
    - 实证（`fc61e4b8` 代码、服务层）：`personal:attacker` 的 `lt:deprecate:` 行被批准后 `personal:victim` 的记忆变 conflict；`lt:edit:` 行被批准后 `team:core` 的记忆正文被改写；
    - 合法提案行由 `propose_memory_edit` / `propose_memory_deprecation` 恒落在 `target.scope`（`sqlite/memories.rs:573` / `:635`、`pg/memories.rs:570` / `:641`）——「提案行与目标同 scope」是不变量。
    - 附带：伪造的挂起行会触发「该目标已有在途提案」互斥，堵住别人对那条记忆提合法提案。

## 二、设计

零 schema、零新依赖、一个 additive 的 REST 请求键、一个 i18n 键。

1. **`CoreError::Stale(String)`**（`#[error("stale state: {0}")]`）：状态前置条件判负。`error_response` 加一臂 → 409 CONFLICT，body 沿既有 `{ "error" }` 形态。
2. **契约加参**：`apply_memory_proposal(proposal_id, actor, reason, expected_target_pinned: Option<bool>)`。`None` = 不比对（与既有行为逐位相同）；`Some(x)` = 目标置顶位须等于 `x`，否则 `Stale`、提案与目标都不动。两后端各三道纵深：
   - **读后比对**：archived 守卫之后、任何快照之前——不符即返回 `Stale`（事务未写一字）；
   - **条件下沉**：两条目标 UPDATE 的 `WHERE` 恒带置顶条件——edit `AND (?11 IS NULL OR pinned = ?11)` / PG `AND ($11::boolean IS NULL OR pinned = $11)`，deprecate `AND (?3 IS NULL OR pinned = ?3)` / PG `$3::boolean`。`None` 恒真、行为零漂移（SQL 多一个恒真谓词、绑定多一个 NULL 参数）；`Some` 时关掉「本事务读后、UPDATE 前目标被并发改位置顶位」的窗口——READ COMMITTED 下 UPDATE 之前取的行锁（版本快照的 `SELECT … FOR UPDATE`）等并发写者提交后取回已提交的新版本，WHERE 在其上评估，置顶位已变即 0 行（真实路径不走 UPDATE 的重评估；证据与边界见 §六）；
   - **0 行臂归因**：重读目标行——`Some` 且现值仍不符 → `Stale`，否则沿 `illegal_archived_msg`（既有 archived 守卫语义不变；`None` 不重读）。
   消息单点 `stale_pinned_msg(id, expected)`（`sqlite/memories.rs`，`pub(crate)`，PG 侧同 `illegal_archived_msg` 的复用路径）：`memory {id} is pinned, expected unpinned` / `… is not pinned, expected pinned`。
3. **`MemoryService::set_status_with_expectation(id, status, actor, reason, expected_target_pinned: Option<bool>)`**：apply 分支把期望传给 store；**期望只对「批准在途提案」有对象**——落到通用路径时带 `Some` → `CoreError::Invalid`（不静默忽略：忽略会让调用方以为前置条件生效了）。既有 `set_status` 转调 `None`（其余 7 处调用方零改动）；门面 `Lingtai::set_status_with_expectation` 一行转发。
4. **自动审带 `Some(false)`**：域门槛在判定前判过「未置顶」，应用时再核一次——判定器调用期间目标被置顶 → `Stale` → 既有 Err 臂（留 pending；`Stale` 单列 info、其余仍 warn）。窄窗口关掉后，`target_pinned: true` 的 applied 事件只出自非内置自动路径的批准（经状态面、带不带键都算）——两条内置自动路径都出不了它（自动审带前置条件，写面指针行不进自动批——设计 8）；知情确认是请求的属性（带键），不是 actor 的属性。
5. **REST**：`SetStatusRequest` 加 `#[serde(default)] expected_target_pinned: Option<bool>`；handler 改调 `set_status_with_expectation`（`None` 时行为逐位相同）。
6. **详情页**：批准在途提案的请求体带 `expected_target_pinned`，值 = 确认框据以渲染的那个（`state.m.proposal_target_pinned === true`——键缺席按 `false`，目标实为置顶则 409，重读后第二次确认必带 danger，fail-closed）；其余状态请求体仍只有 `{ status }`。409 → 轻提示「置顶状态已变、提案未应用」并重读本行（tag 与下一次确认文案跟上），由用户重新裁决。
7. **i18n 键** `mem.st.stale`（zh / en 两表）。
8. **写面指针行不进置信度自动批**（任务审查修复轮）：`add_reviewed` 对带提案指针（`proposal_kind_of(&sources).is_some()`，只认 `lt:edit:` / `lt:deprecate:`）的 pending 行恒留 pending（落 `memories.added`，与 procedural 豁免同形）。设计 4 的口径以「内置自动路径进不了 apply 分支」为前提，写面指针行是它的基线反例；关掉之后提案的自动应用只有自动审一条路（带判定器与前置条件）。代价：写面带指针前缀的行不再被置信度自动批（留人审），可见、可回退；dream 的 promote / generalize 指针行不在判定范围内。
9. **apply 事务内的同 scope 守卫**（终审修复波次，来源 = 事实 17）：两后端在目标读之后、archived 守卫之前比对 `proposal.scope` 与 `target.scope`，不同 → `CoreError::IllegalTransition`（REST 422，文案 `proposal {id} cannot target memory {target} outside its scope`，单点 `cross_scope_proposal_msg`），提案与目标都不动、无版本残留。守卫在唯一的 apply 咽口上——能进 apply 分支的四个调用方（REST `/status`、status-batch、Web UI 状态按钮、自动审）一并覆盖，dream 的状态翻转不进 apply 分支；批准权查的是提案行所在 scope，守卫让「那个 scope」恒等于目标所在 scope。

## 三、边界

- **不接的面**：审核面两处批准入口（review.js 单条 / 批量）与 status-batch 不带键——不带键 = 现状（人工越过置顶保护的路径不变），留 UI 批。
- **不做通用化的期望版本号**（`expected_version` 一类）：置顶位是当前唯一有知情确认需求的派生位，按消费面扩位。
- **响应体不加 `code`**：409 在 `/status` 面上只有一个来源，前端按状态码判别。
- **并发严格性不做确定性用例**：方法内没有可注入的「读后暂停」点；机理靠 PG READ COMMITTED 下先取行锁、再在已提交的新版本上评估 WHERE（事实 4；证据与边界见 §六）与 T-C4 既有形态，已由整分支终审核过。单进程用例下三道里只有读后比对可达，另两道（WHERE 条件、0 行臂归因）只在 PG 并发下生效——只摘其中一道的变异不会红，如实记档（§四）。
- **提案行 × 驳回（→ archived）带键** → 400（期望只对批准有对象）；**提案已不在途带键批准** → 400（先于既有的 422 被判）。
- **MCP / CLI 零改动**；自动审的 deprecate 提案同样带 `Some(false)`（不判定、窗口更窄，统一口径）。
- **写面入口不拒绝保留指针前缀**（后续账置顶，需裁定）：伪造行仍可落库——留在本人 scope 的待审队列、会触发「该目标已有在途提案」互斥而堵住合法提案、可用 NotFound / 422 之差探测 id 是否存在；改不了别处的记忆（设计 9）。入口校验的涟漪面宽（mcp / server 测试多处用指针造数据、upsert-by-source 的 `source` 并入 `sources`），单独成批附涟漪清单。
- **目标改 scope 后旧提案不可应用**：`update_memory` 可改 scope；带在途提案的目标被改到别的 scope 后，批准答 422——驳回后在新 scope 重提。
- **0 行臂重读失败不改归因**（任务审查 A-2，终审 F-10 并入）：`Some` 期望下 UPDATE 0 行后的重读若自身出错、或重读时置顶位被第三者改回 / 目标行被抹除，归因回落 archived 文案（422）——行为 fail-closed（提案与目标都不动），只是文案不准；改归因要动两后端且无法确定性用例。
- **浏览器级只覆盖一臂**：8d 证「未置顶 → 重取到确认之间被置顶 → 409」；对偶臂（置顶 → 被取消置顶）与「键缺席按 false、目标实为置顶」留给 UI 批。
- **并发保证以库缺省 READ COMMITTED 为前提**（终审 F-11）：仓内没有钉死隔离级别（一律 `pool.begin()` 取库缺省）；缺省更严时并发置顶让 apply 的行锁等待以 40001 收场 → 500（fail-closed，非 409）。

## 四、验收与门

- **测试**（全量门 2443 + 4 + 修复轮 1 + 守卫 2 = **2450 / 0 / 99**）：store 双后端矩阵 2 个（置顶前置条件：两臂——不符 → `Stale` + 提案仍 pending + 目标不动 + 无快照残留、相符 → 应用、置顶目标 × `None` → 照常应用；同 scope 守卫：伪造行 edit / deprecate 两指针 × 带不带置顶前置条件 → `IllegalTransition`、目标与提案行都不动、无版本残留，正向对照同 scope 指针行照常应用）；记忆层 4 个（门面知情确认形态三态；自动审窗口——判定器桩在 `judge()` 里把目标置顶；写面指针行留 pending〔正向对照不带指针照常自动批；断言落一条 `memories.added`〕；越界面回归整链——写面落伪造行 → 本人批准 → 拒）；REST 1 个（409 + 文案 + 零副作用 / 相符 200 / 不带键在置顶目标上照常应用）。
- **浏览器级**（ui-verify 全套，pages 每形态 111 → 115，总 645 → 653）：8d「重取说未置顶、重取到确认之间目标被置顶」——请求体带 `expected_target_pinned: false`、响应 409、页面提示并重读（本行 GET 两次为正向对照（弹框前重取 + 409 后重读））、tag 跟上、服务端提案仍在途且目标未改写。
- **accept-m3 免跑**（事实 15）。
- **变异核验**（代码尖端的变异树实跑，读数表在 §六）：M1 两后端 apply 实现体回退成基线 → store 双后端 / 记忆层两条 / REST 四个用例红；M2 自动审改回 `None` → 窗口用例红；M3 摘 `error_response` 的 Stale 臂 → REST 用例红（回 500）；M4 摘服务层的 `Invalid` 臂 → 门面用例红；M5 前端不带键 → 8d 红；M6 前端 409 不提示不重读 → 8d 红；M7 / M8 / M9 守住修复轮与修复波次的三处新代码。**已知单摘不红**：只摘读后比对 / 只摘 WHERE 条件 / 只摘 0 行臂归因（R1–R3，单进程下不可达——PG 并发下 WHERE 条件是关窗口的唯一一道，机理与探针见 §六）。
- **行为门不适用**：无 LLM prompt、无解析语义、无检索可见性改动；REST 键 additive，唯一消费方是本批同改的详情页。
- **四门**：`scripts/test-all.sh`（带 `CARGO_TARGET_DIR=/private/tmp/lt-n4-target`）+ `scripts/ui-verify.sh` 全套；停在本分支的合并确认点，合并点收口沿「合并树与分支尖端树逐字节相同则读数按面等价采纳」口径。

## 五、业界对标（仓库主人用「对比业界成熟做法」检验设计；未在本会话取一手文档核实的标〔推断〕）

1. **Kubernetes 的 `resourceVersion` 前置条件**〔推断〕：写请求带上读到的版本号，不符时 API Server 答 409 Conflict，客户端重读后重试——「确认时看到的状态进写请求」的标准形态。本批是它的单字段最小版：置顶位代替版本号，409 同码。
2. **HTTP `If-Match` / ETag 乐观并发**〔推断〕：标准语义是 412 Precondition Failed。本批用 409 而非 412——前置条件是请求体里的声明而非表示标签，且 409 是本仓既有的「状态冲突」码（事实 6），客户端处置一致（重读 → 重新裁决）。
3. **审核类产品的「裁定依据已变则拒」**：代码评审的 stale approval（源分支有新提交则批准失效）与 CI 的「取消过期队列」是同一原则——依据变化后旧裁定不落地，须重新确认。对应本仓：自动审的判定依据（未置顶）在应用时复核，不再只信判定时刻。
4. **与基线的差距**：基线把知情确认的窗口从「加载 → 点击」缩到「重取 → 确认」（批 N 三级），自动审的窗口是判定器耗时的量级；本批把两处都收到「事务内条件更新」，不再依赖窗口够窄。
5. **授权判在受影响的资源上**（对象级授权失效 / 越界对象引用一类〔类目凭记忆，未在本会话取一手文档核实〕）：批准权查的是提案行所在 scope，而被改写的是指针指向的目标——两者可以不是同一个 scope 时，必须在写目标的那个事务里校验关系。修复波次的同 scope 守卫（设计 9）是这条原则的最小落地：让「有权批准的 scope」恒等于「被改写的目标所在 scope」。终审复核了以上各条并指出真实差距只剩两处，都在裁定范围内：审核面 / status-batch 无前置条件；写面 `sources` 可带保留指针前缀（§七-1 / §七-2）。

## 六、执行轨迹与门（收口记档）

**合入记档**（2026-12-18）

分支 `pinned-apply-precondition` 尖端 `ac69b831`（代码尖端 `226240e4`），以 `--no-ff` 合入本地 main：合并提交 `78c9d1f9`（父 = main `bafa1998` + 分支尖端）。合并树相对分支尖端只多抖动修复分支的 3 个文件——`bafa1998`：due-wake 自检两处「新文件首次 exec」的等待预算 5 → 30 秒，与 `docs/testing.md` 两语 §5.3 各一条环境陷阱；先合它，本批的合并点门紧跟冷构建时不再被那条抖动咬（试合并与合并后各核一次，树同为 `2174e001`）。**合并点门禁**：全量门在合并点上实跑（主工作区自带缓存，紧跟冷构建）——`ALL PASS`、**2450 / 0 / 99**（5589 秒，含主工作区缓存的冷构建）；ui-verify 按面等价采纳 653 / 653（`static/` 与 Web 路由文件相对实跑它的代码尖端逐字节相同）；accept-m3 免补跑（事实 15）。不推送（推送单独等令）。

**提交链**（分支 `pinned-apply-precondition`，基线 main `b6d54bc5`；落盘内容与「自计划提交 `9df4b172` 导出干净树、机械套用计划全部代码块」的产物逐字节相同——56 块锚点恰一次、`cargo fmt` 零重排、430 个文件逐一对照）：

| 提交 | 内容 |
|---|---|
| `9df4b172` | 规格 + 计划 |
| `96d3e394` | Task 1：store 契约 + `CoreError::Stale` + 两后端三道纵深 + 双后端用例 |
| `a671775d` | Task 2：`set_status_with_expectation` + 自动审带期望 + 记忆层用例两条 |
| `b0571e5b` | Task 3：REST 键 + 409 + 用例 |
| `3e20ded8` | Task 4：详情页 + i18n + 浏览器级 8d |
| `fc61e4b8` | 任务审查修复轮（Task 6）：写面指针行不进置信度自动批 + 用例；8d 取提示文本改单次页面内求值 |
| `03ef94aa` | 终审修复波次（Task 7）：apply 事务内的同 scope 守卫 + 双后端用例 + 门面回归用例 |
| `226240e4` | 终审修复波次（Task 8）：详情页置顶位快照与弹框文案同段、自动审对 `Stale` 单列 info、审计位注释口径、rustdoc 压回 ≤3 行、修复轮用例补 `memories.added` 断言 |
| `427c1050` | 收口记档（本节与 §七、docs 板块两语随动） |
| `590b37ae` | 定向复审的收口补记：五处文档面订正（N-1 至 N-5）、§六补定向复审结论与 M8pg、§七-1 现状与加固 |
| `ac69b831` | 门首跑红的记档（执行订正第 10 条）；只动规格 |

**门**（代码尖端 `226240e4`）：全量门 `ALL PASS`、**2450 / 0 / 99**（425 秒，日志尾行 `== test-all EXIT rc=0 ==`）；ui-verify 全套两形态 × 三套件 **653 / 653**；accept-m3 免补跑（事实 15）。此前的读数都是各自尖端的实跑：`3e20ded8` 2447 / 99 + 653/653，`fc61e4b8` 2448 / 99 + 653/653。分支尖端 `590b37ae`（代码尖端之后两笔只动 docs 与 `service.rs` 一处注释）上重跑全量门：首轮红（环境抖动，见执行订正第 10 条），第二轮 `ALL PASS`、**2450 / 0 / 99**（381 秒）；ui-verify 未重跑——`static/` 与 Web 路由文件相对代码尖端逐字节相同。

**审查链**：任务审查两组并行（组 A `9df4b172..a671775d`、组 B `a671775d..3e20ded8`，均 Approved——A-1 / A-2 / B-1 / B-2 / B-3 五条 Minor）→ 修复轮 `fc61e4b8` → 整分支终审（opus，`b6d54bc5..fc61e4b8`）：可停在合并确认点，Critical 0 / Important 0 / Minor 14 → 修复波次 `03ef94aa` + `226240e4` → 定向复审（opus，`fc61e4b8..427c1050`）：14 条全部已解决、无新的 Critical / Important；同 scope 守卫（Task 7）Critical 0 / Important 0 / Minor 0；新增 5 条 Minor 全在文档与计划文本，随收口补记订正。定向复审的证据边界：探针日志与变异日志因权限设置未能读取，读数按规格转写与汇总行采信。

**任务审查的处置**：A-1（审计注释「true 恒来自人工批准」有基线反例：写面 `sources` 客户端可带提案指针 → 置信度自动批经普通 `set_status(Active)` 进 apply 分支）——不只收窄措辞，本批关掉旁路（设计 8），红阶段实证旁路可达（「返回提案行而非目标行」）；A-2（0 行臂重读失败时归因吞错）不改、记后续账；B-1（8d 取提示文本与轻提示自动移除之间的偶发假红窗口）采纳；B-2（规格 §四 的「三次」与实现「两次」）订正；B-3（UI 只覆盖一臂）记后续账。

**终审 14 条 Minor 的处置**：

| 编号 | 内容 | 处置 |
|---|---|---|
| F-1 | PG 探针证的机制不是真实事务的主路径 | 采纳：补同构探针、证据边界写进本节（见下） |
| F-2 | 「`None` 逐位相同」只在行为层成立 | 采纳：§二-2 / §二-5 与 docs 改口径 |
| F-3 | 前端置顶位取值时点靠隐式前提 | 采纳（`226240e4`）：快照与弹框文案同一段同步代码 |
| F-4 | rustdoc ≤3 行在四个存量符号上被加深 | 采纳（`03ef94aa` / `226240e4`）：四处全部压回 ≤3 行、指针指向架构与接口文档 |
| F-5 | `static/js/i18n.js` 超 2000 行硬上限（存量 2056、本批 +2） | 记后续账 + architecture §10 已知边界；拆表是独立重构 |
| F-6 | 规格未随修复轮订正 | 采纳：本笔收口记档 |
| F-7 | 修复轮用例未断言 `memories.added` | 采纳（`226240e4`）+ 变异 M9 |
| F-8 | 自动审把预期的 `Stale` 记成 warn | 采纳（`226240e4`）：单列 info |
| F-9 | 「true 恒来自人工批准、以 actor 判别」口径过宽 | 采纳：注释与文档改成「两条内置自动路径出不了它；知情确认以请求是否带键为准」 |
| F-10 | 归因失准的其余两种形态 | 并入 A-2 账，记后续账 |
| F-11 | READ COMMITTED 前提未钉死、未文档化 | 部分采纳：architecture §8.2 记前提；显式钉隔离级别记后续账 |
| F-12 | 非布尔值键答 422 而非 400 | 采纳：docs/api 两语的状态码按 409 / 422 / 400 / 404 四段落笔 |
| F-13 | 写面保留指针前缀的根因 | 越界面由 Task 7 关掉（见下）；入口校验记后续账置顶 |
| F-14 | 门面新 rustdoc 前缺空行 | 采纳（`226240e4`） |

**控制器自查补上的一条**（终审 F-13 同题，独立发现）：写面 `sources` 可自带提案指针 + 批准权查的是提案行所在 scope + apply 不看两行 scope 关系 = 跨 scope 越界面（事实 17）。服务层实证：`personal:attacker` 的 `lt:deprecate:` 行被批准后 `personal:victim` 的记忆变 conflict，`lt:edit:` 行被批准后 `team:core` 的记忆正文被改写。修复轮关掉的是它的全自动变体；人工批准这一支由设计 9 在唯一的 apply 咽口关掉。

**PG 并发机理的证据与边界**（探针脚本与日志：`ctrl/pg-rc-probe.sql` / `.log`，不入库；PostgreSQL 17.12、read committed、scratch schema，跑完即 DROP）：

- 语句级语义三组：① B 在 A 的 UPDATE 之前已提交——带置顶条件的 UPDATE 0 行、不带条件（基线形态）照常 1 行、B 只改别的列则条件仍成立、本批同款写法 `$1::boolean IS NULL OR pinned = $1` 在 `Some(false)` 下 0 行 / `None` 下 1 行；② B 持锁未提交期间 A 的 UPDATE 到达——等锁约 1.4 秒（持锁会话自己数到「等锁会话数=1」），B 提交置顶后重评估 0 行，不带条件照常应用，B 回滚照常应用；③ **与真实事务同构**——A 先 `SELECT … FOR UPDATE` 取锁（`snapshot_old_version` 的形态）、落快照、再带条件 UPDATE：取锁等约 1.4 秒后取回 B 已提交的新版本 `pinned = t`，UPDATE 0 行；B 回滚则取回 `pinned = f`、照常应用。
- **边界**：真实 apply 事务的阻塞点在取锁而不在 UPDATE，等对方提交后取回已提交的新版本、UPDATE 在已锁的新版本上评估 WHERE——它不走第 ② 组证的「UPDATE 被阻塞后重评估」，那一组只是语句级语义的旁证；第 ③ 组才是真实路径。探针是 scratch 表，不等于真实事务（无触发器、按主键单行这两点同构）。推论：三道纵深里**只有读后比对在单进程可达**，读后比对用的是取锁之前的旧快照，**WHERE 条件是 PG 并发下关窗口的唯一一道**，0 行臂归因把 0 行翻译成 409——R2 / R3 不可删。
- **未覆盖的交错**（终审逐一推演，无漏洞、无死锁；锁序恒为目标行 → 提案行）：两个批准者同时 apply 同一提案（后者在提案行归档守卫处 422、恰一成一败）、批准 × 驳回并发、目标被并发归档、自动审 × 人工置顶、对偶臂 `Some(true)`。
- **SQLite 侧**：apply 全程持连接锁（同进程串行，第一道即生效）；跨进程 WAL + DEFERRED 下读后写升级遇对方已提交得 `SQLITE_BUSY_SNAPSHOT`（报错而非基于陈旧快照写）——serve 是唯一写入点，非部署形态。

**变异核验读数**（代码尖端 `226240e4` 的变异树；日志 `/tmp/lt-n4-ctrl/mut-*.log`，不入库）：

| 变异 | 内容 | 结果 |
|---|---|---|
| M1a / M1b / M1c | 两后端 apply 实现体回退成基线（三道纵深 + 同 scope 守卫全摘） | killed（store 双后端 / 记忆层两条 / REST：期望 409 实得 200） |
| M2 | 自动审的应用改回 `None` | killed（窗口用例：「返回提案行而非目标行」） |
| M3 | 摘 `error_response` 的 Stale 臂 | killed（REST 用例，回 500） |
| M4 | 摘服务层 `Invalid` 臂 | killed（门面三态用例） |
| M5 | 前端请求体不带键 | killed（8d 三条红 + 一条连带超时） |
| M6 | 前端 409 不提示不重读 | killed（8d 两条红） |
| M7 | `add_reviewed` 的指针守卫条件恒假 | killed（修复轮用例） |
| M8a / M8b | 两后端同 scope 守卫条件恒假 | killed（store 双后端用例 / 门面回归用例） |
| M8pg | 只关 PG 的同 scope 守卫（定向复审建议：M8 两后端同关时红停在第一臂） | killed——红只能出在 PG 臂（sqlite 守卫原样、第一臂通过；PG 臂真跑） |
| M9 | 指针守卫不落 `memories.added` | killed（修复轮用例的新断言：0 ≠ 1） |
| R1 / R2 / R3 | 只摘读后比对 / 只摘 WHERE 条件 / 只摘 0 行臂归因 | survives（单进程下不可达，预期——见上） |

**执行订正**（共十处；1–8 由落盘前的干跑 / 编译检查抓到，9–10 来自审查与门）：

1. 加参脚本的参数计数：签名位含 `&self` 共 4 个顶层参数、竖排签名有尾逗号、测试桩转发带 self 实参（4 个）、已带期望的调用（末参 `Some(..)` / `None`）须跳过并计数——三连修。
2. 三处「锚点后插入」的新文本带了锚点原文（落盘即重复定义）→ 干跑脚本加「插入后锚点在全文恰一次」断言。
3. PG 归因函数原插在 apply 方法之后会落进 `impl PgStore` 内，改放 `fetch_memory_tx` 之前（impl 块外）。
4. 六处代码块非 rustfmt 稳定形态，按 `cargo fmt` 实际输出定形。
5. REST 用例里 `deprecate_uri(&t)` 返回 `String`，补取地址符。
6. 任务边界：`service.rs` 的生产调用须随 Task 1 机械补 `None`、Task 2 换成期望，否则提交点编译不过。
7. 夹具事实：`set_status(Active)` 激活目标行时本身就落一条版本快照——「判负零副作用」从「版本链为空」改为「版本数不变」。
8. Task 7 计划块的首版「锚点后插入」少一个前导空行（干跑产物与定形产物差一个空行，逐字节对照抓到）；任务 8 的用例计数笔误（19 → 18）落提交前订正。
9. 定向复审指出的五处文档面残留随收口补记订正（N-1 至 N-5）：architecture 已知边界条目被拼在上一条的同一物理行；规格 §二-4 / §三 的前半句漏改（Err 臂仍写「warn」、机理仍写「UPDATE 重评估」）；§二-9 把 dream 写成 apply 的调用方；计划 Task 7 的用例计数（37 → 36）；「以用户身份」的措辞仍偏宽（无鉴权态下 REST 调用方可声明 actor——改成「非内置自动路径的批准」，注释与三对文档一并改）。
10. 分支尖端（`590b37ae`）的全量门首跑红——`lingtai-cli` 二进制单元测试 464 / 1，`due_wake_receiver_selftest_passes` 的自检断言「到期事件拉起一次」超时（预算 5 秒）。根因与本批无关（`integrations/` 与 `crates/lingtai-cli/` 相对 main 零差异）：macOS `syspolicyd` 对每个新建可执行文件的首次 exec 做一次全局串行的 Gatekeeper 评估（本机统一日志实测 25 条评估的间隔中位 358 毫秒，按文件缓存），那一跑紧跟一次重链接，桩脚本的首次 exec 排在其他新脚本与新链接二进制后面，过了预算。其后单独跑 10 次、随二进制并行跑 6 次与第二轮全量门（2450 / 0 / 99）全绿；同卷重写入与 CPU 打满两倍都不拉长这条延迟。处置：另起分支 `fix/due-wake-selftest-first-exec-budget`（提交 `26ec289f`，基于 main）把自检里两处「新文件首次 exec」的正向等待放宽到 30 秒，Python 层对照验证通过（未修在 24 个首次 exec 的风暴下 2 / 2 红、已修 2 / 2 过），待合并；识别形态与读数随该分支记进 `docs/testing.md` §5.3 两语。

**仪器**：计划代码块一律先在导出树上机械干跑再原样落提交；变异树与工作树各用独立缓存；前端变异必须用变异树自建二进制（源码树形态读的是「二进制构建时那个检出」的 `static/`）；变异脚本 M1 的基线锚点随 Task 7 的 rustdoc 改写而失效一次（「找不到函数体」→ 三条没跑成），修正后补跑。

## 七、后续账（按优先级；第 1 条需仓库主人裁定）

1. **写面入口拒绝保留指针前缀**（置顶；改客户端可见行为，需裁定）：REST save 与 MCP `memory_add` / `add_extracted` 对 `sources` 里以 `lt:edit:` / `lt:deprecate:` 开头的条目答 400 / 工具报错（主流做法：系统维护的保留命名空间，客户端带入即拒、不静默剥离）；upsert-by-source 的 `source` 并入 `sources`，同属入口。**现状**：伪造行仍可落库——留在本人 scope 的待审队列、触发「该目标已有在途提案」互斥而堵住别人对那条记忆提合法提案、可用 NotFound / 422 之差探测 id 是否存在；单条 GET 的 `proposal_target_pinned` 回填读目标不看 scope（读自己的伪造行即得任一已知 id 的置顶位，1 bit）；改不了别处的记忆（设计 9）。**涟漪清单要点**：`lingtai-mcp/src/lib_tests.rs`（19 处指针）、`tests/direct.rs`（9）、`tests/smoke_stdio.rs`、`lingtai-server/tests/mcp_identity.rs`（6）、`tests/mcp_team_access.rs` 等用指针造数据，须逐处判「经提案入口造」还是「经写面造」。**宜一并裁定的加固**（定向复审建议，都改客户端可见行为）：REST 面的双用户跨 scope 回归用例（攻击链的鉴权段——攻击者自己的 token、本 scope 的 Admin 门放行——目前只有门面级用例）；`/status` 在 apply 前对目标行 scope 再判 Admin（403，顺带收掉存在性探测）；越权尝试留痕。**更正与去向（2026-12-18，批 N 五级开工普查）**：上文「`lingtai-mcp/src/lib_tests.rs`（19 处指针）、`tests/direct.rs`（9）、`tests/smoke_stdio.rs`、`lingtai-server/tests/mcp_identity.rs`（6）、`tests/mcp_team_access.rs` 等用指针造数据」是按字面量计数得出的，不实——经写面造指针行的只有 `lingtai-memory/tests/proposals.rs` 的两条本批用例，其余是 `propose_*` 合法流程的断言或纯函数用例。第 1 条与「REST 面的双用户跨 scope 回归用例」已由批 N 五级落地（`2026-12-18-write-face-pointer-guard.md`）；`/status` 对目标行再判 Admin、越权尝试留痕、存量伪造行的巡检记在该规格 §七。
2. **审核面两入口与 status-batch 接前置条件 + 置顶可见性**（UI 批）：`review.js` 单条 / 批量批准与 status-batch 现在不带键 = 不知情的批准。
3. **浏览器级对偶臂用例**：置顶 → 被取消置顶（期望 `true` 不符 → 409）；键缺席按 false 而目标实为置顶。
4. **PG 并发确定性用例**（终审建议）：外部事务先对目标行 `SELECT … FOR UPDATE` 持锁 → 并发调 `apply_memory_proposal(…, Some(false))` → 外部置顶并提交 → 断言 `Stale`；用 `pg_stat_activity` 确认 apply 已过读后比对，可把 R2 / R3 从 survives 转 killed。
5. **显式钉隔离级别**（终审 F-11）：开池时钉 `default_transaction_isolation`，或启动自检断言库缺省为 read committed；现状只在 architecture §8.2 记前提——部署若改成 repeatable read 及以上，并发下答 500 而非 409（fail-closed）。
6. **0 行臂重读失败的归因**（任务审查 A-2 + 终审 F-10）：重读时置顶位被第三者改回、或目标行被抹除 → 落 archived 文案（fail-closed、文案不准）。
7. **`static/js/i18n.js` 拆表**（终审 F-5）：2058 行，存量超 2000 行硬上限；按域拆。
8. **目标改 scope 时在途提案的联动**：`update_memory` 可改 scope；带在途提案的目标改到别的 scope 后，批准答 422（设计 9），须驳回重提——可考虑改 scope 时自动驳回或提案行随迁。
9. **审计位可查性**（承批 N 三级）：applied 事件 `target_pinned` 的筛选面。
10. **通用化期望版本号**：按消费面扩位（确认窗口内目标正文 / 标题的并发改动仍是 last-writer-wins）。
