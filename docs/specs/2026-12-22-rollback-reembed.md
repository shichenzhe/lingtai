# 批 N 十六级：内容回退后向量随之重算（rollback-reembed）

> 状态：进行中（2026-12-22 开工；分支 `rollback-reembed`，基线 main `22d12098`）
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

（收口时填：门读数、TDD 红绿、变异表、审查链、裁定。）

## 七、后续账

（收口时填；已知候选：实体面与矛盾记录不随内容回退重算；`from_status` 并发窗口与 REST 回滚端点不拦已应用提案——沿批 N 十四级规格 §七。）
