# 批 N 十八级：edit 提案应用的重嵌排到索引同步与审计事件之后（proposal-apply-reembed-order）

> 状态：已合入本地 main、未推送（2026-12-23 快进合并，合并点 `18c317c0`——没有合并提交；代码尖端 `fae37937`；分支 `proposal-apply-reembed-order`，基线 main `a0f1d4a5`；本批按验收分级只跑了受影响 crate 的全部测试目标，合并后没有重跑任何测试）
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

**收口于分支尖端 `3196094f`（代码尖端 `fae37937`，生产代码自 `37261215` 起不变；2026-12-23）。按验收分级（`docs/testing.md` §3.7）只跑了受影响面；全量门、accept-m3、浏览器级、真模型行为门都没有跑。**

1. **TDD**（读数 `/tmp/lt-n18-ctrl/review/t1/`；红与绿都取自提交前的工作树——起跑头 HEAD 都是 `3af78d6f`〔只有规格的那一笔〕，红时未提交 1 个文件〔新用例，`service.rs` 还是修前实现〕、绿时 2 个〔加上修法〕，随后提交为 `37261215`）：`cargo test -q -p lingtai-memory --test rollback_reembed proposal_apply` 红「0 passed / 1 failed（1.32 秒）」（`crates/lingtai-memory/tests/rollback_reembed.rs:537:9`「[sqlite] 嵌入端点还扣着：索引里已经没有应用前的内容（BM25 已同步）」）→ 绿「1 passed / 0 failed（11.92 秒）」；整个测试目标「8 passed / 0 failed（31.52 秒）」；`cargo fmt --all -- --check` rc=0；`cargo clippy --workspace --all-targets -- -D warnings` rc=0。
2. **审查后补的两条用例**（`fae37937`）：`cargo test -p lingtai-memory --test rollback_reembed` `10 passed / 0 failed（34.69 秒）`（读数 `review/t2/t2-green-all.raw`；取自提交前的工作树——起跑头 HEAD `f9e3f63f`、未提交 1 个文件，随后提交为 `fae37937`）——deprecate 应用不调 embedder；重嵌失败时应用照常成功。
3. **小范围变异核验**（就在批次工作树里做；被测树 `3196094f`，被变异的只有 `service.rs` 的 apply 分支；预期表起跑前落盘 `mut/plan-3196094f.md`，判决 `mut/verdict-3196094f.md`，原始输出 `mut/3196094f-M*.raw`）：六条全部 killed，杀点逐条与预期表相符——

   | 编号 | 变异 | 杀点（臂 · 用例 @ 行号「断言消息」） |
   |---|---|---|
   | M1 | 审计事件挪到重嵌之后 | `[sqlite]` 顺序用例 @ `rollback_reembed.rs:553`「嵌入端点还扣着：审计事件已经落库（实得 0）」 |
   | M2 | 索引同步挪到重嵌之后 | `[sqlite]` 顺序用例 @ `rollback_reembed.rs:544`「嵌入端点还扣着：索引里已经没有应用前的内容（BM25 已同步）」 |
   | M3 | 删掉重嵌 | `[sqlite]` 顺序用例 @ `rollback_reembed.rs:540`「提案应用在嵌入端点回话之前就返回了」；`[sqlite]` 失败臂用例 @ `rollback_reembed.rs:687`「失败臂确实打了嵌入端点（入参是应用后的文本）」 |
   | M4 | 重嵌拿提案行 id 去嵌 | `[sqlite]` 顺序用例 @ `rollback_reembed.rs:572`「端点回话后：向量换成提案内容的」 |
   | M5 | 去掉 `kind == Edit` 条件 | `[sqlite]` deprecate 用例 @ `rollback_reembed.rs:640`「弃置应用不重嵌：嵌入端点一次都没被打到」 |
   | M6 | 重嵌失败向上抛 | `[sqlite]` 失败臂用例 @ `rollback_reembed.rs:677`「重嵌失败不该让应用失败」 |

   杀点读数都落在矩阵用例的 `[sqlite]` 臂——变异不分后端，首臂失败即止。断言与杀点的对应：扣住期第一条 ← M2、第三条 ← M1、轮询里的 panic ← M3、回话后那条 ← M4、deprecate 用例 ← M5、失败臂用例 ← M6（M3 另杀在失败臂用例的「确实打了嵌入端点」）；扣住期第二、四条没有专属变异——前者是第一条的反面补全，后者是回话后那条的前像。首轮判决器没认出这版 rustc 失败行里的线程号一段，六条全被判成「与预期不符」——仪器红，读数留档在 `mut/round1-instrument/`，订正并自检后整批重跑，表里是第二轮的读数。
4. **受影响 crate 的全部测试目标**：第一波 `cargo test -p lingtai-memory -p lingtai-server --all-targets`（带上两路 PG 测试库与 LDAP 地址）在 `f9e3f63f` 上 rc=0——66 个测试目标、939 passed / 0 failed（`crates.raw`）；审查后只动了 lingtai-memory 的一个集成测试文件与 docs/，该 crate 在 `3196094f` 上重跑 `cargo test -p lingtai-memory --all-targets` rc=0——10 个测试目标、188 passed / 0 failed，`cargo fmt --all -- --check` rc=0、`cargo clippy --workspace --all-targets -- -D warnings` rc=0（读数 `t2/`）。lingtai-server 没有重跑：它的用例不读那个测试文件，生产代码自 `37261215` 起没有变。
5. **审查**：一次 opus 审查（任务审查与整分支终审合成，Ruling R-18-2；区间 `a0f1d4a5..f9e3f63f`）0 Critical / 0 Important / 5 Minor。五条全部处置：Minor 1「与回滚同序」写过了头——回滚是先同步索引、后落审计事件，本路径相反，相同的只有「重嵌排在最后」；architecture 两语、里程碑两语、规格状态头与规格索引行改准。Minor 2「目标行的索引内容被拖后」缺形态限定——pg_search 形态下 `sync_index` 直接返回；规格 §一-3、里程碑两语与规格索引行补上 tantivy 限定。Minor 3 收口随动——本节、testing 两语的预期计数。Minor 4 文件头折行、扣住端点的两处注释改准（`biased` + sleep 分支在前防的是「饿死到端点回话之后才恢复时，先轮询到已就绪的 future、报出『回话之前就返回了』的误导性红」；窗口守卫从循环退出后才起算——批 N 十六级写的模板注释「饿死时报仪器红」不成立，一并改准，范围外观察 2）。Minor 5 补两条用例（`fae37937`）：deprecate 应用不调 embedder——apply 分支的重嵌改写成 let-chain 之后，「不调 embedder」从结构保证变成条件保证；重嵌失败时应用照常成功。`service.rs` 的注释「回滚同序」在上下文里读得通，没有动。范围外观察 1（时序类断言按 `docs/testing.md` §3.7 该配变异核验，而修前红只覆盖第一条断言）没有走豁免——补做第 3 条的变异核验；观察 3、5 记进 §七，观察 4（检出与缓存目录名仍是 n17）属清理注意事项、不进规格。
6. **没有跑的四项与理由**：全量门——主干最近一次全量门是批 N 十六级尖端 `f8635079` 上的 2539 / 0 / 103（`docs/testing.md` §3.1），其后两个批次都按分级只跑了受影响 crate，推送前在当时的尖端补跑一次（§七）；accept-m3——不动 serve 启动、REST 核心链、存储后端、快照 / 恢复与检索；浏览器级——不动 `static/` 与 UI 路由；真模型行为门——不动 prompt、解析规则与检索可见性。§四 原先还写了不跑变异批（理由是「新断言有修前红读数」）——审查的范围外观察 1 指出修前红只覆盖扣住期的第一条断言，而时序类断言按 §3.7 本身就是变异核验的触发条件，改成上面第 3 条。

**合入记档（2026-12-23）**：仓库主人回「合并然后继续」＝放行合并、不推送。main 自本批开工以来没有前进（`a0f1d4a5`），`git merge --ff-only` 把分支 6 笔快进带入 main——没有合并提交，main `a0f1d4a5` → `18c317c0`，合并树 `b553a722e4c9637cecab7ec736f4612aaa677355` 与分支尖端同树；合并后没有重跑任何测试（§六 的读数都在分支尖端上取）。合并点上 main 领先 origin 261 笔（不含这笔合并点收口提交），推送等仓库主人的指令。

## 七、后续账

- **告警句措辞**：`service.rs` 这一句与另外两处存量句（批 N 十六级规格 §七-7）等仓库主人裁——改措辞属用户可见文案的契约修订。
- **嵌入调用超时不可配**（批 N 十六级规格 §七-9）：`[llm.embed]` 加超时键——本批关的是「顺序」，端点挂着时重嵌这一步本身仍最长等 60 秒，只是不再拖累前两步。
〔2026-12-29 清账回标：已做——批 N 四十二级给 `[llm.*]` 五槽位加了可选键 `timeout_secs`（缺省 60、须 ≥ 1；serve 启动校验、设置面三态），嵌入客户端的超时自此可配（清账台账 #152）。〕
- **推送前的全量门**：下一次推送前在当时的尖端跑一次 `scripts/test-all.sh` 并重校 `docs/testing.md` §3.1 的计数（本批新增矩阵用例一条、审查后补两条，没有新测试目标——批 N 十七级之后预期 2541 / 103，本批之后 2544 / 103）。
- **pg_search 主路径形态不在矩阵里**（任务审查范围外观察 3）：顺序用例的 PG 臂是 tantivy 形态（`crates/lingtai-store/src/test_support.rs` 的 `harness`）；pg_search 形态下 `sync_index` 不做事，扣住期第一、二条断言（索引内容）在这个形态下不适用——不要求补臂，记档。
- **取消安全的观察**（范围外观察 5，推断、未实证）：apply 事务提交后，若批准请求的 future 在重嵌等待期被丢弃（客户端断连），审计事件与索引同步会一并被跳过——本批改序后这种情况下只剩重嵌可能丢（回填兜底）。事务提交后的旁路步骤不在事务里是各写路径共有的形态，不在本批范围；没有实证，不写进 architecture。
