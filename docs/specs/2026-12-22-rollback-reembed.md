# 批 N 十六级：内容回退后向量随之重算（rollback-reembed）

> 状态：已合入本地 main、未推送（2026-12-22 开工、收口并快进合并，合并点 `3fd5fc31`；分支 `rollback-reembed`，基线 main `22d12098`；代码尖端 `e2efbd38`，门在分支尖端 `f8635079` 上读——其后只多文档提交（`docs/` 与 `CLAUDE.md`），合并后没有重跑任何门；推送另等指令）
> 主题：回滚是「内容回退的正门」，但回滚后只同步 BM25、不重嵌向量——title / body 回退之后向量仍是回退前内容的，语义检索对着已被撤回的内容。本批让回滚与 PATCH / 提案应用对齐：回滚成功后重嵌向量（一律，不比「内容变没变」），失败仅告警。

## 一、事实（落笔前逐一核过；行号取自基线 main `22d12098`）

1. **回滚的唯一落库点**是 `MemoryService::rollback`（`crates/lingtai-memory/src/service.rs:325–348`）：事务前的静读取 `before`（`:329`）→ `rollback_memory`（`:330–334`）→ `hooks.sync_index`（`:335`）→ 旁路落 `memories.rolled_back`（`:336–346`）。**没有重嵌调用。**
2. **store 的 `rollback_memory` 两后端同形**（SQLite `crates/lingtai-store/src/sqlite/memories.rs:470–524`、PG `crates/lingtai-store/src/pg/memories.rs:444–512`）：同一事务内先把当前行快照入版本链，再用目标快照整体覆盖 type / scope / title / body / confidence / status / tags / sources / created_at / modified_at（occurred_at / pinned 按快照里在不在场），提交——**不碰向量表**（SQLite `mem_vec` / PG `memory_vectors`）。
3. **向量是派生数据**：`SearchEngine::embed_memory`（`crates/lingtai-search/src/engine.rs:691–718`）取静默读的行、按 `embed_text`（title + 空行 + body；`:628–636`）嵌入后 `upsert_vector`；embedder 缺席空转 `Ok(())`，LLM 失败返回 `Err`（调用方 warn 降级）。
4. **其余每条会改 title / body 的写路径都重嵌**：REST save 与 MCP `memory_add`（同经 `DirectBackend::add`，`crates/lingtai-mcp/src/direct.rs:776`；拆分臂 `:282`；`embed_memory_quiet` 在 `:329–334`）、PATCH（`crates/lingtai-server/src/api/memories.rs:324–338`——`reembed = body 或 title 变了`）、upsert-by-source（`memories.rs:1392`）、edit 提案应用（`service.rs:264–269`）、dream 各 pass（`encode.rs:884`、`profile.rs:584`、`promote.rs:678` `:872`、`upgrade.rs:302`）。回滚是唯一改内容而不重嵌的路径。
5. **回滚的调用面**：`Lingtai::rollback` 的生产调用方只有 REST handler（`api/memories.rs:716–743`，调用在 `:738`；路由 `api/mod.rs:155`）；Web UI 详情页的「恢复」（`static/js/memory-detail.js:276`）与「回滚到此版」（`:400`）打的是同一端点；MCP 没有回滚工具，CLI 没有回滚命令。改在领域层，全部调用方同时受益。
6. **BM25 一侧回滚已经跟上**：`sync_index`（`engine.rs:523–535`）在 tantivy 形态 replace 文档，pg_search 形态的 BM25 行内联于表行、随 UPDATE 自动生效。只有向量掉队。
7. **缺口已记档未修**：批 N 十三级规格 §七-4「回滚不重嵌向量」（批 N 十四级规格 §七沿记）；架构文档的已知边界句也写着它——`docs/architecture.zh-CN.md:1550`「不重嵌向量（向量停在编辑后的内容直到下次回填）」、`docs/architecture.md:1634`「and does not re-embed (the vector stays at the edited content until the next backfill)」——本批随动。
8. **改前读数**（探针 `/tmp/lt-n16-ctrl/g1_probe.py`；改前二进制 = 基线代码的 debug 构建；真嵌入模型 `bge-m3-mlx-8bit`；三个种子各一份新库 24 行——1 条目标行 + 23 条干扰行，其中 3 条与「被撤回内容」相邻）：目标行正文 A（pnpm 依赖管理约定）→ PATCH 成 B（数据库变更窗口）→ 回滚到改动前那一刻的快照（无鉴权形态的自动批准让建行也留一条快照，所以目标是 v2 不是 v1）。改正文后问 A 的话题（qA）目标行的向量位次 8、问 B 的话题（qB）第 1；**回滚把正文还原成 A 之后仍是 8 与 1——向量位次、融合名次与 `rrf` 逐位相同**（`explain` 里只有 `recency_boost` / `final` 因 `modified_at` 刷新与查询时刻不同有末位差）——回滚后这条行在检索里的表现完全由已被撤回内容的向量决定。按端点直算的余弦位次（只嵌正文）：qA 下 A 第 1、B 第 9；qB 下 A 第 17、B 第 1。
9. **既有测试**：回滚的存储契约（`crates/lingtai-store/src/dual_tests/` 的 `memories.rs:1096` `:1257`、`occurred_at.rs:249` `:278`、`pinned.rs:168–170`）、门面（`facade_tests.rs:426`）、审计事件（`tests/rollback_audit.rs` 四条 + `tests/pg_facade.rs:1999` 两后端同形）、REST（`tests/serve.rs:1439` `rollback_endpoint_restores_and_snapshots_current`、`:7195`）。没有一条断言回滚后的向量。
10. **测试夹具先例**：双后端矩阵 `tests/backfill_matrix.rs`（`lingtai_store::test_support::harness()` + `Lingtai::open_with_backend` + wiremock 的 `Embedder`；`Respond` 按请求体算应答的先例 `CountingEmbeddings`，`:45–53`）；服务端 `tests/serve.rs` 的 `state_with_embedder`（`:2146`，dims=2）与 `get_all_vectors`。

## 二、设计

1. **回滚成功后一律重嵌**：`rollback_memory` 成功 → `hooks.embed_memory(&mem.id)`（排在索引同步与审计事件之后——见 §二-3）。与 `sync_index` 同口径——回滚是一次内容写，写后两个索引都同步。
   - **不比「内容变没变」**（R-16-8；初稿 `5c773b96` 是条件重嵌，控制者自查时撤回）：精确的 noop 检测要**事务内的前像**。服务层手里只有事务之前的静读取 `before`，拿它当前像有并发窗口——① 回滚的静读取读到 C0 → ② 并发写把行改成 C1、向量换成 V1 → ③ 回滚事务把行还原成快照内容 C0 → ④ 比 C0 与 C0「内容没变」、不重嵌——**向量停在 V1 上**（行原本有向量，回填不碰它——见 §二-2）。要做到精确，要么改 store 契约（`rollback_memory` 多返回一行前像：两后端 + views + 三处测试桥），要么回滚后去读版本链里本次落的那条快照（读在事务之外，窗口里再有写入就不是「本次」那条——仍不精确，还多一层对快照形态的耦合）。〔整分支终审复核：这条路比这里写的更精确——每次内容写都把前像追加进链，窗口之后再有写入时链尾是那次写入的前像、也就是回退后的内容，比较相同、不重嵌，而那次写入自己会重嵌；不采纳的是它的代价：多一次整链读、解析 14 键快照 JSON、多一个分支，换 admin 低频操作上的一次嵌入调用。〕
   - **代价如实记**：归档行恢复、pending ↔ active 这类纯状态回退多一次嵌入调用（向量逐位不变——嵌入确定时）；嵌入端点坏的时候这类回滚的日志里多一条 warn（与 PATCH 同口径）。回滚是 admin 级低频操作（路由表 `admin+`），这点开销换掉一个分支加一个漏洞。
   - **并发窗口**：重嵌在事务之后、取当时的当前行（静默读）；再往后落进来的内容写自己会在写后重嵌——向量**尽力**收敛到当前内容：两次内容写在同一次嵌入的时长内交错时，后写者的重嵌可能先落、先写者的后落，向量停在先写者的内容（PATCH / 提案应用 / upsert-by-source 共有的存量竞争，记 §七）。`from_status` 那条窗口（审计事件取的是事务前的状态）本身不在本批（批 N 十四级规格 §七）。
2. **失败语义**：嵌入失败只 `warn`，回滚照常成功——回滚已持久（与 PATCH、提案应用、save 同口径：save 永不因嵌入失败而失败）。失败之后向量怎么回来分两支（R-16-11；整分支终审 I-2——初稿写「直到下次回填」，对主场景不成立）：行**原本有向量**的（本批要修的主场景），向量停在回退前内容上——定时回填与不带 `--force` 的 `lingtai embed` 只补没有向量行的行、不碰已有向量（`engine_backfill.rs:47–66`、`backfill_sched.rs:6–7`）——回填修不了它；再对这一行写一次内容（回滚 / PATCH / 提案应用都写后重嵌）或跑 `lingtai embed --force` 全库重算才会换（定向复审 N-5：初稿写「要 `--force` 才修得回来」，过排他）；行**原本没有向量**的，下次回填补上。日志句句式与 PATCH 同款、修正路径写准：`re-embed after rollback failed; vector stays at the pre-rollback content until re-embedded (lingtai embed --force)`。PATCH / 提案应用 / upsert-by-source 三处存量句的同款措辞「until next backfill」不在本批改（记 §七）。向量写入被维度守卫拒绝（换了 dims 不同的模型）在回滚这里与端点 500 是同一个 `Err`，走这一支（用例 `rollback_warns_when_the_vector_is_rejected_by_the_dims_guard`）。
3. **顺序**：`rollback_memory` 成功 → `sync_index` → 审计事件 → **重嵌**（R-16-9；`68dc684b` 那一版是重嵌前置，整分支终审 I-1）。重嵌排在最后：它是回滚里唯一的外部 I/O（嵌入客户端缺省总超时 60 秒——`crates/lingtai-llm/src/lib.rs` 的 `DEFAULT_TIMEOUT_SECS`；serve 的装配处没有收紧，也没有配置键），端点挂起时回滚请求最长等约 60 秒；排在最后则索引一致与审计留痕不受它拖累——重嵌前置时这 60 秒里 tantivy 形态的 BM25 仍指向回滚前内容、`memories.rolled_back` 的落库被推后（进程在窗口里退出即丢）。改前的两步（索引 → 事件）相对顺序与位置都不动；PATCH 恰好也是「落库 + 索引 → 重嵌」（`api/memories.rs:324–338`），本批之后回滚与 PATCH 在顺序上也同构；仍把重嵌排在事件与索引之前的是 edit 提案应用分支（`service.rs:264–277`，存量——记 §七）。
4. **不动的东西**：store 契约（`rollback_memory` 签名与两后端实现）、`WriteHooks` 端口、REST 端点的 wire（请求 / 应答 / 状态码）、审计事件 payload（恰四键不变）、Web UI、配置键、迁移。
5. **行为变化范围**：每次回滚多一次嵌入调用（内联等待，与 PATCH 同量级；纯状态回退也调）；回滚的应答不变——应答仍等嵌入完成，嵌入端点挂起时最长等约 60 秒（嵌入客户端缺省总超时，PATCH 同款窗口），索引同步与审计事件排在它之前、不受影响。两后端等价：调用在领域层，向量写入走各后端既有的 `upsert_vector`。

## 三、边界

- 回滚前没有向量行的（写入时没配 embedder、之后配上了）：回滚顺带补上（一律重嵌的副产品；用例 `rollback_backfills_the_vector_when_the_embedder_arrives_later`）；仍没配 embedder 的部署照旧空转。
- 嵌入失败：行原本有向量的，向量停在回退前内容——回填只补没有向量行的行、修不了它（再对这一行写一次内容，或 `lingtai embed --force` 全库重算）；行原本没有向量的，向量留空，下次回填补上（与其它写路径同口径）。没配 embedder：空转，回滚照常成功。
- 升级前回滚过的行：向量停在回退前内容的，升级不会自动修正；升级后回滚重嵌失败的行同理（日志 `re-embed after rollback failed`）——需要时跑一次 `lingtai embed --force`（升级须知两语随动）。
- 实体面（entity pass 从内容抽的实体）与矛盾记录不随回滚重算——它们在任何内容编辑后都靠 dream 轮次最终一致，不是本批引入的缺口；记 §七。
- 换了嵌入模型之后回滚：这一行按现行模型重算；dims 与库内不符时 `upsert_vector` 拒绝、只告警（用例 `rollback_warns_when_the_vector_is_rejected_by_the_dims_guard`）——全库的重算仍由 `lingtai embed --force` 处理。

## 四、验收口径（读数在 §六）

**领域层（`crates/lingtai-memory/tests/rollback_reembed.rs`，双后端矩阵——case 单份 × 两后端，逐行断言带后端名；修订后七条）：
- `rollback_reembeds_content_reverts`：正文回退 → 嵌入端点恰被调一次、入参是回退后的嵌入文本、库内向量 = 该文本的向量；标题回退同理。
- `rollback_reembeds_status_only_reverts_without_changing_the_vector`：归档 → 回滚到归档前的快照——也调恰一次（一律重嵌）、向量不变、不触 `last_accessed_at`。
- `rollback_reembed_failure_warns_and_keeps_the_rollback`：端点 500 → 回滚 Ok、行内容已还原、向量仍是回退前的、`memories.rolled_back` 照落一条。
- `rollback_without_embedder_is_a_no_op`：没配 embedder 的内容回退 → Ok、无向量行。
- `rollback_backfills_the_vector_when_the_embedder_arrives_later`：写入时没配 embedder（无向量行）→ 之后配上 embedder → 回滚：库内出现回退后文本的向量、嵌入端点恰被调一次（任务审查列的未闭合项——规格 §三 第一条此前没有显式用例，设计修订时补上）。
- `rollback_syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder`：嵌入端点扣住不回话期间，纯 BM25 查询读到的索引已是回滚后的内容、`memories.rolled_back` 已落库、库内向量仍是回退前内容的；端点回话后向量才换——重嵌排在索引同步与审计事件之后（整分支终审 I-1；修前红在第一条索引断言；扣住期内的向量断言是定向复审 N-6 补的，轮询加 `biased` 是 N-7）。矩阵的 PG 臂走 tantivy 逃生舱（`crates/lingtai-store/src/test_support.rs:44`）——PG 臂上证的是这条路径的索引同步；pg_search 主路径的 BM25 是表上的索引（`crates/lingtai-store/src/pg/migrations.rs:143`），随 `rollback_memory` 的事务提交生效、`sync_index` 在那个形态下空转（`crates/lingtai-search/src/engine.rs:528–530`），那边这条用例的判别力落在审计事件与向量两条断言上（定向复审的范围外观察）。
- `rollback_warns_when_the_vector_is_rejected_by_the_dims_guard`：端点回三维、库是二维 → 回滚 Ok、正文已回退、嵌入端点恰被调一次、向量仍是回退前的（整分支终审 C-3）。

**REST（`tests/serve.rs`）**：`rollback_reembeds_over_rest`——save → PATCH → rollback 之后库内向量换成回退后文本的向量，嵌入端点收到的末次入参是回退后的正文；纯状态回退也调恰一次、向量不变；端点 500 时 PATCH 与回滚仍 200。

**行为门 G1（真嵌入模型，预登记——通过线在看改后读数之前定死）**：探针与语料同 §一-8，改前 / 改后两个二进制各跑三个种子。每个种子须同时满足：① 回滚后 qA 的向量位次 ≤ 3（改前 8）；② 回滚后 qB 的向量位次 ≥ 10（改前 1）；③ 回滚后 qA 的融合名次 ≤ 3。噪声尺：改前三个种子读数逐位相同（8 / 1 / 8 / 1），改后三个种子也须逐位相同——不同先查仪器再读结论。

**变异**：清单见 §六，每条注明被哪条断言杀。

**门**：全量门 + accept-m3；浏览器级不跑（不动 `static/` 与 UI 路由）。

## 五、对标（产品事实取自一手文档，2026-12-22 取页核实原句）

| 维度 | 业界成熟做法 | 本仓现状（基线） | 本批 |
|---|---|---|---|
| 内容变了怎么办 | 向量库把嵌入当内容的派生物——Weaviate：「If you update the value of a previously vectorized property, Weaviate re-vectorizes the object automatically. This also reindexes the updated object.」〔一手：Weaviate 文档 Manage data › Update，`https://weaviate.io/developers/weaviate/manage-data/update`〕 | 会改 title / body 的写路径都写后重嵌，唯独回滚不重嵌 | 回滚成功后重嵌（一律——变没变不判，见下一行） |
| 内容没变怎么办 | 都不重算，判法两家不同——Elasticsearch update 是**请求内的精确比较**（分片内「Gets the document (collocated with the shard) from the index. Runs the specified script. Indexes the result.」），`detect_noop`（缺省 true）：「If true, the result in the response is set to noop (no operation) when there are no changes to the document.」〔一手：Elasticsearch API docs (v9) › Update a document，`https://www.elastic.co/docs/api/doc/elasticsearch/operation/operation-update`〕；Weaviate 按请求是否触及已向量化属性判定，同一页另有「Updates that include a `vector` property will recalculate the vector embedding (unless all updated `text` properties are skipped).」——是否比较旧值，一手页未涉及〔只更新非向量化属性不触发重算，据「更新了已向量化属性的值」一句推断〕 | PATCH 按 title / body 是否变化决定重嵌（handler 手里有合并前后的行——请求内的前像） | 回滚**不做 noop 检测**：服务层拿不到请求内的前像（初稿拿事务前的读当前像，有并发窗口——R-16-8），一律重嵌；多出的一次嵌入调用如实记在 deployment 升级须知 |
| 写派生索引失败怎么办 | 两份文档这两节未涉及（不引） | 索引是可重建缓存、库是事实源（`docs/architecture.zh-CN.md:645`）：嵌入失败只 warn，PATCH / 提案应用 / save 同口径 | 同口径——修正路径写准（§二-2：行原本有向量的要 `lingtai embed --force`） |

## 六、门与审查链

代码尖端 `e2efbd38`（分支第 12 笔；基线 main `22d12098`）；门在分支尖端 `f8635079`（第 13 笔）上跑——其后只多文档提交（`docs/` 与 `CLAUDE.md`），没有用例读取这些文件。文中的提交号都是本批分支上的号。

### 门
（门只在分支尖端跑一遍；合并之后不重跑——合并是快进、合并树与分支尖端同树即采纳，仓库主人 2026-12-22 的指示。）
- 本批的门在分支上跑过三轮：整分支终审之前一轮（分支尖端 `6a9c48a5`、代码尖端 `68dc684b`——全量门 2537 / 0 / 103〔`test-all-r1.raw`〕、accept-m3 ALL PASS〔`accept-r2.out`〕）与终审修复波次之后一轮（分支尖端 `38651163`、代码尖端 `f6d3ffd2`——全量门 2539 / 0 / 103〔`test-all-r3.raw`，566 秒〕、accept-m3 ALL PASS〔`accept-r3.out`〕）留档不计；定向复审尾项动了测试文件，在新尖端重跑，下面记的是这一轮。起跑时向仓库主人明说过：这是本批在分支尖端上的那一次门，不是为合并跑的。
- 全量门（`scripts/test-all.sh`，`CARGO_TARGET_DIR=/private/tmp/lt-n16-target`，日志经 `LINGTAI_TEST_ALL_LOG` 落 /tmp）：ALL PASS，**2539 / 0 / 103**（通过 / 失败 / 测试目标；643 秒；四段 607 + 15 + 19 + 1）。起跑瞬间宿主 load1 读数 190.91；测试目标数 102 → 103（新测试目标 `crates/lingtai-memory/tests/rollback_reembed.rs`），较上一校准（2531）净增 8 例——lingtai-memory 集成用例 `rollback_reembeds_content_reverts` / `rollback_reembeds_status_only_reverts_without_changing_the_vector` / `rollback_reembed_failure_warns_and_keeps_the_rollback` / `rollback_without_embedder_is_a_no_op` / `rollback_backfills_the_vector_when_the_embedder_arrives_later` / `rollback_syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder` / `rollback_warns_when_the_vector_is_rejected_by_the_dims_guard`（七条矩阵用例，每条内含 SQLite 与 PG 两臂）与 lingtai-server 集成用例 `rollback_reembeds_over_rest`。
- accept-m3 `scripts/accept-m3.sh` **照跑**（冻结契约档案「门槛（每批）」第 1 条）：ALL PASS（`accept-r4.out`）——SKIP(B PG 快照): pg_dump 不在 PATH——快照与灾备冒烟断言跳过（已核对启动 warn）。
- 浏览器级全套 `scripts/ui-verify.sh` **不跑**：只在改 `static/`、`/app` `/login` `/static` 路由或 OAuth 授权流时加跑，本批都不动（前端没有提到回滚与向量的文案——`git grep` 核过）。
- cargo 侧（代码尖端 `e2efbd38`）：`lingtai-memory --test rollback_reembed` 7 passed、`lingtai-server --test serve rollback_reembed` 1 passed（106 filtered out）、`cargo test -p lingtai-memory` 11 个测试目标 185 passed、0 failed（`t7-green-r4.raw`、`t7-rest-r4.raw`、`t7-memory-r4.raw`）；fmt、clippy 都 rc=0（`t7-clippy-r4.raw`）。
- test-all 起跑时打过 2 条 WARN（如实记；门全程 0 败，没有假红）：
  1. 「宿主 load1=190.91 > 4」——这一轮起跑瞬间读到的是第四轮变异批（20:04 跑完）的余载——每条变异都产出新的测试二进制；起跑前只核了在跑的 cargo / rustc 进程 0 个与两个测试库空闲、没有等负载落下就起了门（如实记），约 90 秒后回落到 70 出头（20:06:54 128.76 → 20:07:09 108.24 → 20:07:24 87.72 → 20:07:39 70.74——`gate-r4.txt`）。余载的来源是推断、没有单独取证：系统的 syspolicyd〔新二进制的首次执行评估〕与 fseventsd〔文件事件〕在收尾；此后是门自己的负载（编译段的 rustc 与 hook 用例起的 node）。门全程 0 败、没有假红，没有重跑。门跑完后的复查（`gate-after-r4.txt`）：load1 8.30；`ps` 按 CPU 占用排前列的是 fseventsd、StorageManagementService、WindowServer、IMDPersistenceAgent、企业微信、Qianwen Helper (Renderer)、企业微信 Helper (Renderer)、contactsd——宿主的系统服务与别的应用，不是本会话起的进程（18 核；本会话起过的 cargo / rustc / lingtai 进程：没有残留）。
  2. 「PG 测试实例 lingtai% 库残留 7 条外部连接」——是别的会话或工具在 `lingtai_ui` / `lingtai_m73pg` / `lingtai_m81_ps` / `lingtai_m82p` 上的空闲连接，不是在跑的另一轮全量。门跑完后只读复查：起跑时报 7 条外部连接，复查时 9 条、全是 idle（lingtai_m73pg 1 / lingtai_m81_ps 1 / lingtai_m82p 1 / lingtai_ui 6）——`pgext.py`；两个测试库 `lingtai_tantivy` busy=0 adv=0、`lingtai_test` busy=0 adv=0（`pgbusy.py`；起跑前的读数在 `gate-r4.txt`）；读数 `gate-after-r4.txt`。
- accept-m3 的第一次是**仪器红**（`accept-r1-instrument-red.bin-missing.out`：`FAIL(准备): serve-sqlite 3 次尝试均未就绪`，rc=1），不是回归：验收脚本把二进制写死成 `$PWD/target/debug/lingtai`，本批的缓存在检出之外（`CARGO_TARGET_DIR=/private/tmp/lt-n16-target`）、工作树里没有 `target`，serve 三次都没起来；并且起跑时没给 `LINGTAI_ACCEPT_PG_DSN`（段 B / C 被跳过）。补上两处后重跑（`accept-r2.out`）——经 `accept_run.sh`：把工作树的 `target` 做成指向缓存的符号链接、跑完拆掉（`/target` 在 `.gitignore` 里，不进 `git status`）；DSN 运行时取自本机不入库的 `pg.env`，与 `scripts/test-all.sh` 的 PGSEARCH 缺省值逐字相同，不进任何提交物；宿主无 psql，脚本自动落容器垫片。终审修复波次之后（`accept-r3.out`）与定向复审尾项之后（本节记档的门读数，`accept-r4.out`）在新尖端重跑的那两轮同样经它起。

### TDD
- 红证据（用例先行；读数在 `/tmp/lt-n16-ctrl`）：
  - **改前真红**（`t5-red-baseline.raw`——设计修订之后、终审修复波次之前那一版的五条用例，实现临时换回基线 `5c773b96` 的 `service.rs`、跑完 `git checkout --` 还原）：领域层四条 FAILED、一条 ok——`rollback_reembed.rs:201:9`「[sqlite] 正文回退：库内向量换成回退后文本的向量」left `[0.6186274, 0.32843137]`（第二版文本的向量）right `[0.66176474, 0.31666666]`、`:249:9`「[sqlite] 纯状态回退也重嵌恰一次」left `[]`、`:293:9`「[sqlite] 失败臂确实打了嵌入端点（入参是回退后的文本）」left `[]`、`:366:9`「[sqlite] 回滚顺带补上向量」left `[]`；REST `serve.rs:3220:5`「回滚后重嵌的入参是回退后的正文」left `Some("第二版正文内容")` right `Some("第一版正文内容")`。
  - **设计修订的红**（`t5-red-conditional.raw`——一律重嵌口径的新用例对条件判定的实现〔`f1cc32d4`〕）：领域层 `rollback_reembed.rs:249:9`「[sqlite] 纯状态回退也重嵌恰一次」left `[]`（4 passed / 1 failed）；REST `serve.rs:3240:5`「纯状态回退也重嵌恰一次」left `[]`。
  - **整分支终审修复波次的红**（`t6-red-order-final.raw`——最终形态的七条用例对修前的 `service.rs`〔`6a9c48a5` 那一份：重嵌排在索引同步与审计事件之前〕，实现临时换回、跑完从修复后副本 `service.after-r9.rs` 还原后取的）：领域层 6 passed / 1 failed——`rollback_reembed.rs:447:9`「[sqlite] 嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步）」（`panic!`，没有左右值）。同一断言在用例文件定稿前的那次读数是 `t6-red-order.raw`（6 passed / 1 failed，行号 446:9——定稿时文件多了一行）。`rollback_warns_when_the_vector_is_rejected_by_the_dims_guard` 在修前实现上就是绿的：它钉的是规格 §二-2 已有的声称（嵌入失败只告警），修前就成立——判别力由变异 `M4`（杀点 `rollback_reembed.rs:503`「维度守卫拒绝不得让回滚失败」）与 `M10` / `M12`（`rollback_reembed.rs:510`「维度不符：向量仍是回退前的」）证。
  - **定向复审尾项的红**（`t7-red-r4.raw`——最终形态的七条用例〔顺序用例加了 `biased` 与一条扣住期内的向量断言〕对修前 `service.rs`〔`6a9c48a5` 那一份〕重取）：领域层 6 passed / 1 failed——`rollback_reembed.rs:447:9`，同一条断言消息。新加的那条向量断言没有「修前红」——它钉的是最终实现已有的行为；判别力由变异证（`M10` / `M12` 此前在顺序用例上存活，第四轮杀在它上面，见「变异核验」一节）。
  - 首轮（条件判定那一版）的改前真红 `t1-red.raw` / `t4-selfcheck-red-baseline.raw`、REST `t2-red.raw`——那一版的读数，随设计修订作废、留档不计。
- 绿（最终形态）：领域层 7 / 7、REST 1 / 1（`t7-green-r4.raw`、`t7-rest-r4.raw`）；`cargo test -p lingtai-memory` 11 个测试目标 185 passed、0 failed、无 skip-warn（`t7-memory-r4.raw`——PG 臂在跑）；fmt、clippy 全绿（`t7-clippy-r4.raw`）。此前的绿留档不计：终审修复波次那一版（同为 7 / 7、185 passed——`t6-*.raw`）、设计修订之后那一版（5 / 5、183 passed——`t5-*.raw`）。
- **仪器红（都在出判决前拦下，如实记）**：领域层首轮是编译红（`Memory` 无 `version_no` 字段、`f32: From<u32>` 不存在、`Request::body_json` 返回 `Result`——`t1-red-compile-error.raw`）；替身先判失败后记录，失败臂读数 `[]`（`t1-green-partial-fixture.raw`）；REST 夹具三处（`t2-fixture-red-a/b/c.raw`：替身按字符数算向量——「第一版正文内容」与「第二版正文内容」同为 7 个字；`state_with_embedder` 不自动审致 PATCH 后版本链只有 1 条）；clippy 挑出一处写法（`map(|b| u32::from(b))` → `map(u32::from)`，`t3-clippy-red.raw`）；修订那一轮有一条包名写错的命令（`cargo test -p lingtai-store --test rollback_audit`——该目标在 lingtai-memory 里，`t5-green-with-wrong-pkg-command.raw`），重取了干净的读数。
- **没有单点杀点的断言（如实记）**：`rollback_without_embedder_is_a_no_op` 的两条——embedder 缺席时 `embed_memory` 空转 `Ok(())` 是 `lingtai-search` 的既有代码，本批的调用点对任何嵌入错误都只告警；它守的是两点同时变（缺席变成 Err **且** 回滚把错上抛）。首轮的「embedder 缺席返回 Err」变异存活（`mut-r1-f1cc32d4/M14-domain.out`）就是这个结论的读数。保留为回归锁。

### 行为门 G1（真嵌入模型；通过线预登记——看改后读数之前定死）
探针 `g1_probe.py`：每次运行一份新库 24 行（1 条目标行 + 23 条干扰行，其中 3 条与「被撤回内容」相邻），目标行正文 A〔pnpm 依赖管理约定〕→ PATCH 成 B〔数据库变更窗口〕→ 回滚到改动前那一刻的快照 v2；`GET /api/search?q=…&limit=30&explain=1` 读目标行的向量位次（`explain.vec_rank`）与融合名次。改前二进制 = 基线 main `22d12098` 的 debug 构建；改后二进制 = 整分支终审修复波次之后的代码尖端 `f6d3ffd2` 的 debug 构建（内嵌路径经 `strings` 自检）。

| 二进制 / 阶段 | qA 向量位次 | qA 融合名次 | qB 向量位次 | qB 融合名次 |
|---|---|---|---|---|
| 改前二进制 · PATCH 之后（三个种子逐位相同） | 8 | 8 | 1 | 1 |
| 改前二进制 · 回滚之后（三个种子逐位相同） | 8 | 8 | 1 | 1 |
| 改后二进制 · PATCH 之后（三个种子逐位相同） | 8 | 8 | 1 | 1 |
| 改后二进制 · 回滚之后（三个种子逐位相同） | 1 | 1 | 14 | 14 |

通过线（每个种子须同时满足）：① 回滚后 qA 向量位次 ≤ 3；② 回滚后 qB 向量位次 ≥ 10；③ 回滚后 qA 融合名次 ≤ 3——三个种子读数 **1 / 14 / 1**，**判决 PASS**（判读脚本 `g1_judge.py` 按预登记定义机械判读，判决文件 `g1-verdict.json`）。改前回滚前后位次纹丝不动（8 / 1）：回滚后这条行在检索里的表现完全由已被撤回内容的向量决定。

改后二进制共重建三次（实现每改一次就重建重跑）：`88e75f97`（初版实现，`probe-r1-88e75f97/`）→ `68dc684b`（设计修订 R-16-8 之后，`probe-r2-68dc684b/`、`g1-verdict-r2-68dc684b.json`）→ `f6d3ffd2`（整分支终审修复波次之后——本节读数，`g1-after-r3.txt`）；三轮读数逐位相同。定向复审尾项（`e2efbd38`，只动测试文件）之后没有重建重跑：`git diff --stat f6d3ffd2 e2efbd38 -- ':(glob)crates/**/src/**'` 为空——行为门量的是生产代码（R-16-17，沿 R-16-7 的先例）。

### 变异核验（代码尖端 `e2efbd38`）
口径（跑批器 `mut_run.py` 文件头）：killed = 判据输出里有 FAILED 的用例名；survived = 判据跑完且全绿；ERROR = 编译失败 / 汇总失败数大于零而取不到失败项 / 缺汇总行（不许静默判存活）。判据三个：`domain`（`cargo test -q -p lingtai-memory --test rollback_reembed`，一个测试目标）、`rest`（`cargo test -q -p lingtai-server --test serve rollback_reembed`，一个测试目标）与 `rest_rollback`（`cargo test -q -p lingtai-server --test serve rollback`——既有的回滚端点用例一并跑，一个测试目标）；跑批前 source 本机不入库的 PG 测试 DSN（矩阵的 PG 臂）。**15 条全部 killed**；`mut_expect.py` 把预期表（变异 × 判据 → 被杀用例名 + 杀点〔文件:行 + 断言消息 + 后端臂 + 左值关键字〕）对 22 份判据读数逐条核过——预期表在变异批起跑之前写定，杀点行号不手抄、按断言消息在检出的测试源码里定位（同一文件里重名的断言消息把搜索范围限定到所属用例函数）。基线全绿（domain 7 passed、rest 1 passed、rest_rollback 3 passed）。第四轮的交叉断言一次过（没有仪器红）。第三轮的交叉断言在 `M13` 的 `domain` 判据上停过一次（仪器红，如实记）：核对脚本里「后端臂」的匹配写成「臂标签后紧跟关键字」，对 `panic!` 形态的消息（臂标签之后还有一句前缀）不成立；修的只是匹配器（与预登记版的差异落 `mut-r3-matcher-fix.diff`，只在这一处），预期表与清单未动，修后只重跑交叉断言（读数不重跑）。第四轮跑完之后按定向复审 N-3 给交叉断言脚本的汇总加每条杀点的用例名、把左值收窄到 `left:` 行——断言逻辑一字未动（差异 `mut-r4-summary-fields.diff`），只重跑交叉断言（读 `.out`，不跑 cargo），仍 15 / 15、22 份对上。

杀点写法：`用例短名`：`文件:行`（断言消息；`[pg]` = 只在 PG 臂上读到——矩阵用例首失败即停，两侧同动的变异只在 SQLite 臂上读到杀点，`M11` / `M12` 只动 PG 侧）。PG 臂确实在跑、而且回滚里的那次重嵌经 `upsert_vector` 落到了 PG 库里的直接证据，是 `M11`（`upsert_vector` 空转）的 `[pg]` 杀点 `rollback_reembed.rs:404`「回滚顺带补上向量」——这条用例的夹具没配 embedder（前提断言「夹具前提：没配 embedder 时写入不留向量」先成立），向量只能来自回滚里的那次调用。`M11` 其余 5 处 `[pg]` 杀点（`rollback_reembed.rs:495`「夹具前提」、`rollback_reembed.rs:327`「夹具前提」、`rollback_reembed.rs:232`「夹具前提：向量是改动后内容的」、`rollback_reembed.rs:460`「嵌入端点还扣着：向量仍是回退前内容的」、`rollback_reembed.rs:297`「纯状态回退：向量不变」）的来源都是夹具的 `write_embedded`〔经 `embed_memory` → `upsert_vector` 落向量〕被改空：3 处落在夹具前提断言上，2 处落在回滚后的向量断言上、失败来源相同——只证明 PG 臂跑到了向量读回。`M12`（`rollback_memory` 顺手清掉该行的向量）的 3 处 `[pg]` 杀点全落在回滚后的向量断言上（`rollback_reembed.rs:510`「维度不符：向量仍是回退前的」、`rollback_reembed.rs:342`「嵌入失败：向量仍是回退前的」、`rollback_reembed.rs:460`「嵌入端点还扣着：向量仍是回退前内容的」）：PG 臂上「重嵌失败〔端点报错 / 维度不符〕或端点还没回话时，向量保持回退前内容」有判别力。造不出只动 PG 的开关的是「回滚里的那次调用」本身（调用在领域层）。（整分支终审 C-4 说 `M11` 的 `[pg]` 杀点「全在夹具前提」是按第二轮的清单说的——那一轮还没有补向量与顺序两条用例；订正句沿用了它，定向复审 N-1 指出。）矩阵的 PG 臂走 tantivy 逃生舱——pg_search 主路径的 BM25 是表上的索引、随事务提交生效，那边顺序用例的判别力落在审计事件与向量两条断言上（规格 §四 顺序用例一条）。

| 编号 | 变异 | 杀点 |
|---|---|---|
| M1 | 去掉重嵌块（回到基线行为） | 内容回退：`rollback_reembed.rs:244`（sqlite 臂｜正文回退：库内向量换成回退后文本的向量）<br>纯状态回退：`rollback_reembed.rs:292`（sqlite 臂｜纯状态回退也重嵌恰一次）<br>失败只告警：`rollback_reembed.rs:337`（sqlite 臂｜失败臂确实打了嵌入端点（入参是回退后的文本））<br>补向量：`rollback_reembed.rs:404`（sqlite 臂｜回滚顺带补上向量）<br>顺序：`rollback_reembed.rs:443`（sqlite 臂｜回滚在嵌入端点回话之前就返回了：Ok(Memory { id: "01maess31che5cb14jdszpsvfv", ty）<br>维度守卫：`rollback_reembed.rs:505`（sqlite 臂｜失败臂确实打了嵌入端点（入参是回退后的文本））<br>REST：`serve.rs:3219`（回滚后重嵌的入参是回退后的正文） |
| M2 | 加回条件：拿事务前的行比 title / body，没变就不重嵌（有并发窗口的那一版） | 纯状态回退：`rollback_reembed.rs:292`（sqlite 臂｜纯状态回退也重嵌恰一次）<br>REST：`serve.rs:3239`（纯状态回退也重嵌恰一次） |
| M3 | 加上条件：status 没变就不重嵌（比错字段） | 内容回退：`rollback_reembed.rs:244`（sqlite 臂｜正文回退：库内向量换成回退后文本的向量）<br>失败只告警：`rollback_reembed.rs:337`（sqlite 臂｜失败臂确实打了嵌入端点（入参是回退后的文本））<br>补向量：`rollback_reembed.rs:404`（sqlite 臂｜回滚顺带补上向量）<br>顺序：`rollback_reembed.rs:443`（sqlite 臂｜回滚在嵌入端点回话之前就返回了：Ok(Memory { id: "01maesvkbcjx7a30y8w3th1rpp", ty）<br>维度守卫：`rollback_reembed.rs:505`（sqlite 臂｜失败臂确实打了嵌入端点（入参是回退后的文本））<br>REST：`serve.rs:3219`（回滚后重嵌的入参是回退后的正文） |
| M4 | 嵌入失败上抛（?），回滚跟着失败 | 失败只告警：`rollback_reembed.rs:335`（sqlite 臂｜嵌入失败不得让回滚失败：embeddings failed: 500 Internal Server Error: body）<br>维度守卫：`rollback_reembed.rs:503`（sqlite 臂｜维度守卫拒绝不得让回滚失败：vector dim 3 != store dims 2 (dims fixed at open) ）<br>REST：`serve.rs:3255`（回滚不因嵌入失败而失败） |
| M5 | 顺序：重嵌块挪回索引同步之前（修前的顺序） | 顺序：`rollback_reembed.rs:447`（sqlite 臂｜嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步）） |
| M6 | 事务前的读改成会触访问时刻的读 | 纯状态回退：`rollback_reembed.rs:302`（sqlite 臂｜回滚与重嵌不触 last_accessed_at） |
| M7 | 重嵌调两次（第二次排在第一次成功之后——「恰一次」的取证） | 内容回退：`rollback_reembed.rs:249`（sqlite 臂｜正文回退：嵌入端点恰被调一次，入参是回退后的嵌入文本）<br>纯状态回退：`rollback_reembed.rs:292`（sqlite 臂｜纯状态回退也重嵌恰一次）<br>补向量：`rollback_reembed.rs:409`（sqlite 臂｜补向量恰调一次） |
| M8 | embed_memory 的取行改成会触访问时刻的读 | 纯状态回退：`rollback_reembed.rs:302`（sqlite 臂｜回滚与重嵌不触 last_accessed_at） |
| M9 | SQLite 的 upsert_vector 空转 | 内容回退：`rollback_reembed.rs:232`（sqlite 臂｜夹具前提：向量是改动后内容的）<br>纯状态回退：`rollback_reembed.rs:297`（sqlite 臂｜纯状态回退：向量不变）<br>失败只告警：`rollback_reembed.rs:327`（sqlite 臂｜夹具前提）<br>补向量：`rollback_reembed.rs:404`（sqlite 臂｜回滚顺带补上向量）<br>顺序：`rollback_reembed.rs:460`（sqlite 臂｜嵌入端点还扣着：向量仍是回退前内容的）<br>维度守卫：`rollback_reembed.rs:495`（sqlite 臂｜夹具前提）<br>REST：`serve.rs:3208`（夹具前提：两版正文的向量不同） |
| M10 | SQLite 的 rollback_memory 顺手清掉该行的向量 | 失败只告警：`rollback_reembed.rs:342`（sqlite 臂｜嵌入失败：向量仍是回退前的）<br>维度守卫：`rollback_reembed.rs:510`（sqlite 臂｜维度不符：向量仍是回退前的）<br>顺序：`rollback_reembed.rs:460`（sqlite 臂｜嵌入端点还扣着：向量仍是回退前内容的）<br>REST：`serve.rs:3262`（嵌入失败：向量不动） |
| M11 | PG 的 upsert_vector 空转 | 内容回退：`rollback_reembed.rs:232`（pg 臂｜夹具前提：向量是改动后内容的）<br>纯状态回退：`rollback_reembed.rs:297`（pg 臂｜纯状态回退：向量不变）<br>失败只告警：`rollback_reembed.rs:327`（pg 臂｜夹具前提）<br>补向量：`rollback_reembed.rs:404`（pg 臂｜回滚顺带补上向量）<br>顺序：`rollback_reembed.rs:460`（pg 臂｜嵌入端点还扣着：向量仍是回退前内容的）<br>维度守卫：`rollback_reembed.rs:495`（pg 臂｜夹具前提） |
| M12 | PG 的 rollback_memory 顺手清掉该行的向量 | 失败只告警：`rollback_reembed.rs:342`（pg 臂｜嵌入失败：向量仍是回退前的）<br>维度守卫：`rollback_reembed.rs:510`（pg 臂｜维度不符：向量仍是回退前的）<br>顺序：`rollback_reembed.rs:460`（pg 臂｜嵌入端点还扣着：向量仍是回退前内容的） |
| M13 | 删掉回滚后的 sync_index（BM25 不再同步） | 顺序：`rollback_reembed.rs:447`（sqlite 臂｜嵌入端点还扣着：索引里已经没有被撤回的内容（BM25 已同步））<br>既有 REST 回滚：`serve.rs:1503`（assertion `left == right` failed） |
| M14 | 顺序：重嵌块挪到审计事件之前（索引同步之后） | 顺序：`rollback_reembed.rs:456`（sqlite 臂｜嵌入端点还扣着：审计事件已经落库（实得 0）） |
| M15 | 两次无条件调用（失败臂也调两次） | 内容回退：`rollback_reembed.rs:249`（sqlite 臂｜正文回退：嵌入端点恰被调一次，入参是回退后的嵌入文本）<br>纯状态回退：`rollback_reembed.rs:292`（sqlite 臂｜纯状态回退也重嵌恰一次）<br>失败只告警：`rollback_reembed.rs:337`（sqlite 臂｜失败臂确实打了嵌入端点（入参是回退后的文本））<br>补向量：`rollback_reembed.rs:409`（sqlite 臂｜补向量恰调一次）<br>维度守卫：`rollback_reembed.rs:505`（sqlite 臂｜失败臂确实打了嵌入端点（入参是回退后的文本）） |

**`M13` 的两处杀点各证一边**：领域层顺序用例的索引断言（本批新写）；既有的 REST 回滚端点用例 `rollback_endpoint_restores_and_snapshots_current` 在 `serve.rs:1503` 红（left 0 / right 1）——它回滚前改过内容（第一版 → PATCH 成第二版 → 归档 → `rollback/2`），tantivy 的查询树又带 `status` 子句（`crates/lingtai-search/src/index.rs:336`），删掉回滚后的 `sync_index` 则索引文档仍是 archived、`/api/search?q=第一版` 0 命中。这条存量用例自此是「回滚后 BM25 同步」的回归锁（终审 C-5）。（账本 R-16-13 的理由栏起初写它「没有判别力」——没核事实，按读数订正。）

**前三轮留档不计**。首轮（条件判定那一版、检出 `f1cc32d4`，18 条；`mut-r1-f1cc32d4/`）：设计修订（R-16-8）改了实现，按「修复波次改了实现就在新尖端从基线起整批重跑」的规矩重排清单——随条件判定作废的七条（条件取反 / 只比 body / 只比 title / `||` → `&&` / 按 status 判 / 事务后读当比较对象 / 去掉条件）换成两条「往回加条件」的回归守卫（`M2` / `M3`）。首轮带进第二轮的三条仪器教训：① `M2` 的替换体误写成语法错——去掉条件时把调用行一起删了，判决 ERROR 而不是 killed；② 「调两次」在失败臂不杀——第一次失败后不再调第二次、也不上抛（async 块里的 `?` 把第一次的 `Err` 直接作为整块的返回值，落进 `if let Err` 的告警支），端点只记到一次（预期表写错，读数核出后改）；③ 「embedder 缺席返回 Err」对本批代码是等价变异体（存活）——任何嵌入错误在回滚这里都只告警，`rollback_without_embedder_is_a_no_op` 没有单点杀点。

第二轮（一律重嵌但重嵌前置、检出 `68dc684b`，12 条；`mut-r2-68dc684b/`）同样留档不计：整分支终审 I-1 把重嵌挪到索引同步与审计事件之后，按同一条规矩在新尖端从基线起整批重跑——随顺序改动新增 `M13`（删索引同步；判据加上既有的回滚端点用例）、`M14`（重嵌挪到审计事件之前）与 `M15`（两次无条件调用——终审 C-1 后半要的「失败臂也记到两次」的取证；`M7` 的第二次排在第一次成功之后——失败臂上第一次失败后就没有第二次、也不上抛，只记到一次；第二轮 `M7` 的读数是 3 条被杀）。

第三轮（整分支终审修复波次之后、检出 `f6d3ffd2`，15 条、22 份判据；`mut-r3-f6d3ffd2/`）：15 条全部 killed、22 份逐条对上预登记的预期表——本节记的第四轮是定向复审尾项之后的重跑：尾项只动了测试文件（顺序用例的轮询加 `biased`、扣住期内补一条向量断言、三处 rustdoc 压行），清单不变、预期表改三处并在起跑前落盘（`mut-prereg-r4.txt`）。**新断言的判别力**：「回滚顺手清掉该行的向量」（`M10` / `M12`）在第三轮的读数里不杀顺序用例——那条用例当时不读向量；第四轮里两条各多杀它一次，杀在「嵌入端点还扣着：向量仍是回退前内容的」上（SQLite 臂 / PG 臂各一处）——定向复审 N-6 补的这条断言由此有了证据。

**没有独自可达杀点的断言（如实记）**：标题回退那一步的调用记录断言（内容回退用例里被同一步的向量断言掩蔽——同一条调用的两个可观测面）；失败用例里的「回滚已持久：正文已回退」「端点恢复后：重嵌照常」与 REST 的「库内向量换回第一版的」「纯状态回退：向量不变」（被各自前面的断言掩蔽——入参对则替身返回的向量必对，写库路径坏掉时夹具前提先红）；顺序用例里的「夹具前提：索引里是被撤回的内容」（它是用例的第一条断言——没有变异改得动回滚前的索引，所以没有杀点）、「索引里已是回滚后的内容」与「端点回话后：向量换成回退后文本的」（被同一步里排在前面的断言掩蔽——矩阵用例首失败即停）；没配 embedder 那两条（见 TDD 一节）。

### 审查链
控制者自查（一）——取证结构（`f1cc32d4`：「嵌入端点恰被调一次」排在向量断言之前，核心断言在哪个后端上都独自到不了）→ 任务审查（sonnet，只读；范围 `5c773b96..7112e946`，5 笔）：规格符合性 ✅、代码质量 ✅——0 Critical / 0 Important / 3 Minor（F-1 规格 §二-1「窗口不会留下旧向量」的推演有洞——与控制者自查（二）独立撞上同一条交错；F-2「explain 逐位相同」与探针 JSON 不符；F-3「与 edit 提案应用分支同序」不精确）→ 设计修订 R-16-8：回滚成功后**一律重嵌**、撤回条件判定（代码 `68dc684b`、文档 `3f65b76e`；补一条「写入时没配 embedder、之后配上——回滚顺带补向量」的用例）→ **整分支终审（opus，只读；范围 `22d12098..6a9c48a5`，9 笔）**：Approved with comments——0 Critical / 2 Important / 14 Minor（I-1 重嵌前置；I-2「向量留到下次回填」不成立）→ 逐条对码 → 一次修复波次（代码 `f6d3ffd2`、文档 `38651163`；裁定 R-16-9 ～ R-16-15；控制者自查（三）的两处计数笔并进）：重嵌挪到索引同步与审计事件之后，新增顺序与维度守卫两条矩阵用例，日志句与文档写准修正路径→ **定向复审（opus，只读；范围 `6a9c48a5..38651163`）**：修复波次 16 条全部处置、没有新的 Critical / Important——12 条在尖端上关闭、4 条按流程留到收口提交（C-4 / D-1 索引行 / D-2 实施计划 / D-4 testing 与 milestones；H-2 不采纳·成立），新提 8 条 Minor（裁定 R-16-18）→ 尾项全部处置：动测试文件的五条一笔（`e2efbd38`——顺序用例的轮询加 `biased` 并先落 sleep〔N-7〕、扣住期内补一条向量断言〔N-6〕、修正路径的措辞不过排他〔N-5〕、三处 rustdoc 压到三行〔N-8 / F-2〕），动文档的三条一笔（`f8635079`——N-5 的文档句、N-6 的规格描述、矩阵 PG 臂走 tantivy 的口径〔范围外观察〕），落在收口生成器与审查材料上的四条（N-1 / N-2 / N-3 / N-4）随收口提交与审查材料重出→ 变异第四轮与两道门在新尖端重跑（行为门 G1 不重跑——R-16-17）。三轮审查之后没有未处置的意见；留给你裁的在规格 §七。

### 裁定（账本终态滚动；全文在 `.superpowers/sdd/2026-12-22-rollback-reembed/progress.md`）
- R-16-1：条件重嵌（title / body 变了才重嵌），不是无条件 — 纯状态回退（归档行恢复、pending ↔ active）重算出的向量逐位相同，白打一次嵌入端点、白等一次网络往返；Elasticsearch update 的 detect_noop 是同一取舍 — 错了的代价：多一个比较分支与一条「纯状态回退不调」的断言。（**已被 R-16-8 撤回**）
- R-16-2：判定与调用放领域层 `MemoryService::rollback`，REST handler 不动 — 回滚的生产调用方只有 REST handler（Web UI 的「恢复」与「回滚到此版」打同一端点），与 edit 提案应用分支的重嵌同处；handler 层加一遍会让门面直调的调用方（测试、日后的工具）漏掉 — 错了的代价：无。
- R-16-3：按 title / body 原值比较，不给 `WriteHooks` 端口加 `embed_text` — 服务层只经端口回调门面、不引用检索域符号；嵌入文本是 title / body 的函数，原值相同则文本必相同（不会漏，title 仅空白差异的病态情形多嵌一次） — 错了的代价：病态情形多一次嵌入调用。（**已被 R-16-8 撤回**）
- R-16-4：嵌入失败只告警、回滚照常成功 — 回滚已持久；与 PATCH / 提案应用 / save 同口径（索引是可重建缓存、库是事实源） — 错了的代价：失败时向量留旧，直到 `lingtai embed` 回填（与其它写路径一致）。〔订正：末句「直到 `lingtai embed` 回填」不准——回填只补没有向量行的行，行原本有向量的要 `lingtai embed --force`，见规格 §二-2（R-16-11）〕
- R-16-5：行为门 G1 的通过线在看改后读数之前定死（三条 + 噪声尺） — 检索可见性类改动须附行为证据（防返工规约「行为门」）；同二进制三个种子当噪声尺 — 错了的代价：通过线若定错，按「仪器出问题修仪器不修线」处置并如实记。
- R-16-6：门只在分支尖端跑一遍、合并后不重跑；accept-m3 照跑、浏览器级不跑 — 沿用仓库主人 2026-12-22 的指示与批 N 十五级 R-15-3 / R-15-6（本批不动 `static/` 与 UI 路由） — 错了的代价：无。
- R-16-7：行为门 G1 的改后读数不因自查笔重跑 — 自查笔只动两个测试文件（`git diff 88e75f97 f1cc32d4 -- crates` 里没有 `src/`），改后二进制构建于 `88e75f97`，生产代码与代码尖端 `f1cc32d4` 逐字相同 — 错了的代价：无（若审查波次改了生产代码，在新尖端重建二进制重跑 G1）。
- R-16-8：回滚成功后**一律重嵌**（与 `sync_index` 同口径——回滚是一次内容写，写后两个索引都同步），撤回 R-16-1 的条件判定与 R-16-3（比较口径） — 条件判定在并发窗口下留旧向量；拿不到请求内的前像时 noop 检测做不到精确，而精确化要么动 store 契约、要么仍不精确；回滚是 admin 级低频操作，纯状态回退多一次嵌入调用（本地模型几十毫秒、远端模型一二百毫秒）抵不过一个分支加一个漏洞；主流做法的 noop 检测都是请求内的精确比较（Weaviate 手里有旧对象、Elasticsearch update 先取回当前文档再比），本仓照搬不了那半个前提 — 错了的代价：归档行「恢复」等多等一次嵌入调用；嵌入端点坏的时候纯状态回退的日志里多一条 warn（与 PATCH 同口径）。
- R-16-9：整分支终审 I-1 采纳——重嵌挪到索引同步与审计事件之后（rollback_memory → `sync_index` → 审计事件 → 重嵌） — 重嵌是回滚里唯一的外部 I/O（嵌入客户端缺省总超时 60 秒，serve 装配处没有收紧、没有配置键），前置时端点挂起会让索引一致与审计留痕被拖后；改前的两步相对顺序与位置都不动，应答仍等嵌入完成（改成后台任务是另一种设计——进程退出丢重嵌、测试要等待，不取）— 错了的代价：多等一次索引同步与一次事件写入（微秒级）才打嵌入端点；回滚与 edit 提案应用分支的顺序不再同构（存量那一支记规格 §七）。
- R-16-10：顺序用一条矩阵用例钉住，不只靠「结构保证」 — 终审 C-2 指出没有任何断言守顺序；新用例 `rollback_syncs_the_index_and_lands_the_audit_event_before_waiting_on_the_embedder` 让端点扣住不回话、期间用纯 BM25 查询读索引、读审计事件；修前红在「索引里已经没有被撤回的内容」、修后绿，配三条变异（挪回最前 / 挪到事件之前 / 删 `sync_index`）— 错了的代价：用例两臂各扣住 5 秒（读不完有窗口守卫响亮红）。
- R-16-11：整分支终审 I-2 采纳——本批新增的文档句与日志句写准修正路径（行原本有向量的要 `lingtai embed --force`，原本没有向量的等回填）；PATCH / 提案应用 / upsert-by-source 三处存量日志句的同款措辞不在本批改 — 日志句是本批新写的，写错就是已知错误；存量句跨三条别的写路径，改不改由仓库主人裁（规格 §七）— 错了的代价：回滚的日志句与三处存量句不再逐字同款。
- R-16-12：终审 C-1 后半（M7 应多杀失败用例）不采纳，另配一条「两次无条件调用」的变异取证 — 对码见上；审查者按约束没读 `mut/`，是从清单的描述推的 — 错了的代价：多一条变异。
- R-16-13：终审 C-5 先实跑再定，杀点用新用例里的索引断言 — 既有 REST 用例对「删 `sync_index`」没有判别力（回滚前没改过内容）；新用例回滚前改过内容、端点扣着时查索引 — 错了的代价：多一条变异（判据要连同既有的回滚端点用例一起跑）。〔订正：理由栏「既有 REST 用例没有判别力」是错的——它回滚前改过内容，tantivy 的查询树又带 `status` 子句；预登记的预期与读数一致，见本节「变异核验」里 `M13` 一段〕
- R-16-14：终审 H-1 采纳——对标表第二行的行标题不再说 Weaviate「请求内精确比较」；R-16-8 正文里的同一句过概括，规格里按勘误替换（账本原文不动）；H-2 不引 — Weaviate 一手页只说更新触及已向量化属性就重算，是否比较旧值文档未涉及；`semantic_text` 的失败语义没核到原句，宁缺 — 错了的代价：对标表第三行少一格。
- R-16-15：其余各条采纳——C-3 补一条维度不符的矩阵用例（规格明文声称的边界要有端到端证据）、C-4 在变异说明段写准 PG 臂证据、B-1「尽力收敛」、D-3「向量不变〔嵌入确定时〕」、F-1 / F-2 测试文件格式笔、镜头 A 的版本链复核意见进规格 §二-1 一句注 — 都是文档笔与一条特征用例，零行为影响 — 错了的代价：无。
- R-16-16：变异第三轮读数采纳——15 / 15 killed、22 份判据对上预期表；交叉断言的匹配器修一处后重跑断言（读数不重跑）；R-16-13 理由栏的错误按上面的订正写进规格 §六 — 预期表与清单未动、差异落盘 — 错了的代价：匹配器若放宽到认错臂（不会——要求消息里恰一个臂标签且等于预期）。
- R-16-17：定向复审尾项只动测试文件（`e2efbd38`：`git diff 38651163 e2efbd38 -- crates` 里只有 `tests/rollback_reembed.rs`、没有 `src/`）——行为门 G1 不重跑，沿用 R-16-7 的先例 — 改后二进制里的生产代码与第三轮读数所用的逐字相同，行为门量的是生产代码 — 错了的代价：无（若尾项动了 `src/`，在新尖端重建二进制重跑）。
- R-16-18：定向复审的 8 条 Minor 全部处置——N-5 / N-6 / N-7 / N-8 一笔测试文件（顺序用例的轮询加 `biased` 并先落 sleep；扣住期内补一条向量断言——它钉的是「回话后才换」，判别力由「回滚顺手清掉该行的向量」的变异证〔`M10` / `M12` 此前在顺序用例上存活〕；修正路径的措辞不过排他；三处 rustdoc 压到三行），N-5 / N-6 / PG 臂口径一笔文档（`f8635079`），N-1 / N-2 / N-4 与范围外的两条落在收口生成器与审查材料上（PG 臂证据句改成按读数生成、杀点行号按读数取、`?` 短路的措辞、夹具前提那条的理由），N-3 落在交叉断言脚本的汇总字段与两张表上 — 测试文件里的措辞不准确就改（批 N 十五级的教训：自己刚写的注释被指出不准确就改并重跑）；改了 `crates/` 就在新尖端重跑变异批与两道门 — 错了的代价：多一轮约 25 分钟的机器时间（变异批 + 全量门 + accept）。
- R-16-19：第四轮变异读数采纳（15 / 15、22 份对上、52 个杀点）；新断言的判别力以 `M10` / `M12`「加断言前在顺序用例上存活〔第三轮读数〕、加断言后被杀〔第四轮读数〕」为证 — 同一份清单的两轮读数都在盘上可复核 — 错了的代价：无（若把「修前存活」读错，新断言就只是一条没有判别力证据的断言——两轮的判决文件都在）。

### 合入记档（2026-12-22）

- **裁定**：仓库主人 2026-12-22 在合并确认点选「合并」——放行合并；推送仍等仓库主人的指令。合并前复核（原始 git 命令）：主工作区在 main 且干净、`merge-base --is-ancestor main rollback-reembed` 成立（main 自本批收口以来没有前进，停在基线 `22d12098`）、本批 14 笔里没有合并提交、分支工作树干净、宿主上没有在跑的 cargo / rustc。
- **合并**：`git merge --ff-only rollback-reembed`（快进，没有合并提交）——main `22d12098` → `3fd5fc31`（合并点，就是快进带入 main 的最后一笔——收口提交），合并树 `25035e1c54348949c199dd559a49d8eb7fabe124` 与分支尖端同树（`cat-file` 核过）。其后只多本记档这一笔纯文档提交。
- **合并后没有重跑任何门**（仓库主人的指示：门只在分支尖端跑一遍）：合并带入的树就是分支尖端的树；两道门在分支尖端 `f8635079` 上读，其后只多文档提交、没有任何用例读取——全量门 **2539 / 0 / 103**（643 秒）、accept-m3 **ALL PASS**（宿主无 pg_dump 的 SKIP）、变异 **15 / 15 killed**（在代码尖端 `e2efbd38` 上）、行为门 G1 PASS。
- **未推送**：合并点上 main 领先 origin/main 246 笔（本记档提交之后 247 笔）；推送等仓库主人的指令。
- **过程与清理**：账本的收口段在 `.superpowers/sdd/2026-12-22-rollback-reembed/progress.md`（不入库；裁定清单已滚动进上面一节）；本批的工作树、两份缓存与控制目录的清理清单在 `/tmp/lt-n16-cleanup.txt`（由仓库主人执行；过程文件已留底归档到主工作区 `.superpowers/archive/lt-tmp-n16-2026-12-22.tar.gz`，不入库）。

## 七、后续账

- **实体面与矛盾记录不随内容回退重算**（规格 §三）：entity pass 从内容抽的实体与横向矛盾对账，在任何内容编辑后都靠 dream 轮次最终一致——不是本批引入的缺口。本批之后，回滚这条路径上「内容写后即时同步的派生数据」是 BM25 与向量两个索引；实体面要不要也接一条写入时路径（与 dream 的写入时校验同处），由仓库主人裁。
  〔2026-12-31 二轮清账回标：见台账 #137〕
- **纯状态回退多一次嵌入调用**（R-16-8 的代价，如实记）：批 N 十四级规格 §七 里「`from_status` 并发窗口」若走契约扩形那条路（`rollback_memory` 带回事务内的旧行），服务层就拿到了事务内的前像——届时可以把 title / body 都没变的回退的那次嵌入调用省掉，而且不带并发窗口；在那之前不回头做条件判定。
- **陈旧向量没有清单**（存量，本批没有引入也没有关）：嵌入失败只告警（回滚 / PATCH / 提案应用 / save 同口径）之后，那一行的向量停在旧内容上，库里没有任何标记；升级前回滚过的行同理。`lingtai embed`（不带 `--force`）是幂等回填——只补没有向量的行，修不了这些行——再对这一行写一次内容会重算，批量修正只有 `lingtai embed --force` 全库重算。候选：向量表带内容指纹、或嵌入失败落一条可查的事件，让回填 / `lingtai doctor` 只处理掉队的行——动 store 契约与迁移，单开一批。
- **沿批 N 十五级规格 §七 各条**（逐条见那份规格，本批不重复展开；其中「回滚不重嵌向量」一条由本批闭合）：kind 卫生、落库点与目录没有机械绑定、`from_status` 并发窗口的两条路、回滚与事件同一事务、事件流对账、`APPLIED_KINDS` 两枚存量线值的同源守卫、REST 回滚端点不拦已应用提案、绕开 `capture_event` 的写路径、拒绝的可观测性、Webhook 通配不查点边界、拒绝应答文案指向保留集、新增事件域须同步的面。
- **里程碑 §3 的窗口标注停在 2026-12-14**（文档巡检项）：`docs/milestones.md` / `docs/milestones.zh-CN.md` §3 的标题与引导句写「2026-12-07 → 2026-12-14」，表已排到 2026-12-22——本批只重排了「未编号批次」表的行序（批 L / M 两行归位、批 N 十三～十五级自旧到新）；标题与引导句等下一次文档巡检改（两语；先扫有没有链接锚到这个标题）。
- **edit 提案应用分支的顺序窗口**（存量，本批没有动）：`crates/lingtai-memory/src/service.rs:264–277` 把重嵌排在事件与索引同步之前——整分支终审 I-1 在回滚这里改掉了同一个窗口（嵌入端点挂起时索引一致与审计留痕被拖累，最长 60 秒），提案应用这条路径还是旧顺序。改法与回滚同款（把重嵌块挪到 `sync_index` 之后），动的是另一条写路径，单开一小批。
- **三处存量日志句的措辞**：PATCH（`crates/lingtai-server/src/api/memories.rs:337`）、提案应用（`service.rs:268`）、upsert-by-source（`api/memories.rs:1394`）的告警句都写「vector stale until next backfill」——回填只补没有向量行的行，修不了这些行——再对这一行写一次内容会重算，批量修正走 `lingtai embed --force` 全库重算（规格 §二-2）。本批只把自己新写的那一句写准；三处存量句与对应文档句要不要同步改（用户可见文案，属契约修订），由仓库主人裁。
- **内容写之间的向量竞争**（存量）：两次内容写在同一次嵌入的时长内交错时，后写者的重嵌可能先落、先写者的后落，向量停在先写者的内容——PATCH / 提案应用 / upsert-by-source / 回滚共有，向量只是尽力收敛（architecture 已知边界两语已写）。候选：内容写后的重嵌带内容指纹、落库时比对——动 store 契约，单开一批。
- **嵌入调用的超时不可配**：嵌入客户端缺省总超时 60 秒（`crates/lingtai-llm/src/lib.rs` 的 `DEFAULT_TIMEOUT_SECS`），serve 装配生产用的嵌入客户端时没有收紧（`with_timeout_secs` 的生产调用点只有评测的 chat 客户端与设置页的探活）、也没有配置键——回滚 / PATCH 的应答在端点挂起时最长等约 60 秒。候选：`[llm.embed]` 加超时键；动配置面与文档两语，单开一小批。
〔2026-12-29 清账回标：已做——批 N 四十二级给 `[llm.*]` 五槽位加了可选键 `timeout_secs`（缺省 60、须 ≥ 1；serve 启动校验、设置面三态），嵌入客户端的超时自此可配（清账台账 #145）。〕
