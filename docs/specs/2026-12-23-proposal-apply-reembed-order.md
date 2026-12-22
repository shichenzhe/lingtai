# 批 N 十八级：edit 提案应用的重嵌排到索引同步与审计事件之后（proposal-apply-reembed-order）

> 状态：进行中（2026-12-23 开工；分支 `proposal-apply-reembed-order`，基线 main `a0f1d4a5`）
> 主题：edit 提案被批准应用时，`MemoryService::set_status_with_expectation` 的 apply 分支把重嵌排在审计事件与索引同步之前——嵌入端点挂起时，这两步被拖到嵌入调用超时（缺省 60 秒）之后。批 N 十六级在回滚那里改掉了同一个窗口，本批把重嵌同样排到最后（审计事件 → 索引同步 → 重嵌；回滚那边前两步相反）。

## 一、事实（落笔前逐一核过；行号取自基线 main `a0f1d4a5`）

1. **apply 分支的现行顺序**：`crates/lingtai-memory/src/service.rs:264–276`——edit：`embed_memory`（`:266`，失败仅 warn）→ `audit_event(EVENT_MEMORY_EDIT_APPLIED)`（`:270`）→ `sync_index`（`:276`）；deprecate：审计事件（`:273`）→ `sync_index`（`:276`）。apply 事务本身是 `apply_memory_proposal`（`:253`），在这三步之前已提交。
2. **回滚已是目标顺序**：`rollback`（`service.rs:328–357`）= `rollback_memory` → `sync_index`（`:335`）→ 审计事件 → 重嵌（`:352`）——批 N 十六级整分支终审 I-1 的修法，代码注释写明理由（重嵌是这条路径上唯一的外部 I/O）。
3. **窗口多大**：嵌入客户端缺省总超时 60 秒（`crates/lingtai-llm/src/lib.rs:26` 的 `DEFAULT_TIMEOUT_SECS`），serve 装配生产嵌入客户端时没有收紧（批 N 十六级规格 §七-9）。端点挂着时，批准请求最长等这么久，期间目标行的索引内容与 `memory.edit_applied` 事件都没落（索引内容一项只在 tantivy 形态下成立——SQLite 缺省与 PG tantivy 逃生舱；pg_search 形态下 `sync_index` 直接返回〔`crates/lingtai-search/src/engine.rs`〕，被拖后的只有审计事件；矩阵用例的 PG 臂是 tantivy 形态——`crates/lingtai-store/src/test_support.rs` 的 `harness`）。
4. **进这个分支的路**：人工批准（REST `POST /api/memories/{id}/status` 与批量面——`crates/lingtai-server/src/api/memories.rs:541` / `:550` / `:601`）与自动审的应用（`crates/lingtai-memory/src/facade.rs:387`）都经门面的 `set_status` / `set_status_with_expectation`（`facade.rs:242–263`）落到同一个 apply 分支——改一处两条路都生效。
5. **文档现状**：`docs/architecture.zh-CN.md:1384` / `docs/architecture.md:1466` 写「edit 先版本链快照再全量改写 + 重嵌」，没有写三步的先后。
6. **既有用例**：顺序用例的模板是批 N 十六级的 `crates/lingtai-memory/tests/rollback_reembed.rs:417`（扣住嵌入端点 + 扣住期内读索引、事件、向量）；提案应用的路由在 `crates/lingtai-memory/tests/proposals.rs:100`。没有任何用例断言过提案应用这三步的顺序。
7. **告警句**：`service.rs:268` 的「vector stale until next backfill」措辞不准确（回填只补没有向量的行）——批 N 十六级规格 §七-7 把三处存量句的修订留给仓库主人裁，本批只挪位置、不改措辞。

## 二、设计

1. apply 分支里 edit 那一支改成：审计事件 → 索引同步 → 重嵌（失败仅 warn）。只挪重嵌这一步；审计事件与索引同步的先后（事件先、同步后）保持本路径现状——回滚那边是同步先、事件后，两者都是本地 I/O，不影响本批要关的窗口。
2. deprecate 那一支不动。
3. 新增顺序用例（双后端矩阵）：扣住嵌入端点期间，目标行的索引内容已是提案内容、`memory.edit_applied` 恰一条、向量仍是应用前内容的；端点回话后 `set_status` 返回目标行、向量换成应用后文本的。放进 `rollback_reembed.rs`（复用扣住端点的夹具），文件头补一句。
4. 文档：architecture 两语那一句补上三步的先后。

## 三、边界

- 嵌入失败 / 没有配 embedder / 维度守卫拒绝：只告警，应用照常成功——不变，只是告警发生的时刻挪后。
- 自动审的应用与人工批准同序（同一个函数）。
- 没有迁移、没有配置键、没有 wire 变化；事件 kind 与 payload 不变。

## 四、验收口径（读数在 §六；分级见 `docs/testing.md` §3.7）

- TDD：新用例修前红（扣住期内索引仍是应用前内容）、修后绿。
- 受影响 crate：`cargo test -p lingtai-memory --all-targets`；连带依赖它的 lingtai-server（`--all-targets`，它的提案用例走这条路径）。
- fmt、clippy。审查一次（opus，任务审查与整分支终审合成一次——改动面小，但动的是写路径的顺序）。不跑全量门、accept-m3、浏览器级、变异批（新断言有修前红读数）、真模型行为门。

## 五、对标

本批没有另取一手出处：它是批 N 十六级整分支终审 I-1 的同款修法落在另一条写路径上，问题与结论都已在那一批定过（那一批规格 §五 的对标针对的是「内容变了要不要重嵌」，不是顺序）。「审计留痕与本地索引的更新不该排在不可靠的外部调用后面」是业界常见做法——这一句是推断，没有取页核实原句，不作事实引用。

## 六、门与审查链

（收口时填）

## 七、后续账

- **告警句措辞**：`service.rs` 这一句与另外两处存量句（批 N 十六级规格 §七-7）等仓库主人裁——改措辞属用户可见文案的契约修订。
- **嵌入调用超时不可配**（批 N 十六级规格 §七-9）：`[llm.embed]` 加超时键——本批关的是「顺序」，端点挂着时重嵌这一步本身仍最长等 60 秒，只是不再拖累前两步。
- **推送前的全量门**：下一次推送前在当时的尖端跑一次 `scripts/test-all.sh` 并重校 `docs/testing.md` §3.1 的计数（本批新增矩阵用例一条、没有新测试目标——批 N 十七级之后预期 2541 / 103，本批之后 2542 / 103）。
