# 批 N 十六级：内容回退后向量随之重算（rollback-reembed）

> 状态：进行中（2026-12-22 开工；分支 `rollback-reembed`，基线 main `22d12098`）
> 主题：回滚是「内容回退的正门」，但回滚后只同步 BM25、不重嵌向量——title / body 回退之后向量仍是回退前内容的，语义检索对着已被撤回的内容。本批让回滚与 PATCH / 提案应用同口径：嵌入文本变了就重嵌，失败仅告警。

## 一、事实（落笔前逐一核过；行号取自基线 main `22d12098`）

1. **回滚的唯一落库点**是 `MemoryService::rollback`（`crates/lingtai-memory/src/service.rs:325–348`）：事务前的静读取 `before`（`:329`）→ `rollback_memory`（`:330–334`）→ `hooks.sync_index`（`:335`）→ 旁路落 `memories.rolled_back`（`:336–346`）。**没有重嵌调用。**
2. **store 的 `rollback_memory` 两后端同形**（SQLite `crates/lingtai-store/src/sqlite/memories.rs:470–524`、PG `crates/lingtai-store/src/pg/memories.rs:444–512`）：同一事务内先把当前行快照入版本链，再用目标快照整体覆盖 type / scope / title / body / confidence / status / tags / sources / created_at / modified_at（occurred_at / pinned 按快照里在不在场），提交——**不碰向量表**（SQLite `mem_vec` / PG `memory_vectors`）。
3. **向量是派生数据**：`SearchEngine::embed_memory`（`crates/lingtai-search/src/engine.rs:691–718`）取静默读的行、按 `embed_text`（title + 空行 + body；`:628–636`）嵌入后 `upsert_vector`；embedder 缺席空转 `Ok(())`，LLM 失败返回 `Err`（调用方 warn 降级）。
4. **其余每条会改 title / body 的写路径都重嵌**：REST save 与 MCP `memory_add`（同经 `DirectBackend::add`，`crates/lingtai-mcp/src/direct.rs:776`；拆分臂 `:282`；`embed_memory_quiet` 在 `:329–334`）、PATCH（`crates/lingtai-server/src/api/memories.rs:324–338`——`reembed = body 或 title 变了`）、upsert-by-source（`memories.rs:1392`）、edit 提案应用（`service.rs:264–269`）、dream 各 pass（`encode.rs:884`、`profile.rs:584`、`promote.rs:678` `:872`、`upgrade.rs:302`）。回滚是唯一改内容而不重嵌的路径。
5. **回滚的调用面**：`Lingtai::rollback` 的生产调用方只有 REST handler（`api/memories.rs:716–743`，调用在 `:738`；路由 `api/mod.rs:155`）；Web UI 详情页的「恢复」（`static/js/memory-detail.js:276`）与「回滚到此版」（`:400`）打的是同一端点；MCP 没有回滚工具，CLI 没有回滚命令。改在领域层，全部调用方同时受益。
6. **BM25 一侧回滚已经跟上**：`sync_index`（`engine.rs:523–535`）在 tantivy 形态 replace 文档，pg_search 形态的 BM25 行内联于表行、随 UPDATE 自动生效。只有向量掉队。
7. **缺口已记档未修**：批 N 十三级规格 §七-4「回滚不重嵌向量」（批 N 十四级规格 §七沿记）；架构文档的已知边界句也写着它——`docs/architecture.zh-CN.md:1550`「不重嵌向量（向量停在编辑后的内容直到下次回填）」、`docs/architecture.md:1634`「and does not re-embed (the vector stays at the edited content until the next backfill)」——本批随动。
8. **改前读数**（探针 `/tmp/lt-n16-ctrl/g1_probe.py`；改前二进制 = 基线代码的 debug 构建；真嵌入模型 `bge-m3-mlx-8bit`；三个种子各一份新库 24 行——1 条目标行 + 23 条干扰行，其中 3 条与「被撤回内容」相邻）：目标行正文 A（pnpm 依赖管理约定）→ PATCH 成 B（数据库变更窗口）→ 回滚到改动前那一刻的快照（无鉴权形态的自动批准让建行也留一条快照，所以目标是 v2 不是 v1）。改正文后问 A 的话题（qA）目标行的向量位次 8、问 B 的话题（qB）第 1；**回滚把正文还原成 A 之后仍是 8 与 1，`explain` 逐位相同**——回滚后这条行在检索里的表现完全由已被撤回内容的向量决定。按端点直算的余弦位次（只嵌正文）：qA 下 A 第 1、B 第 9；qB 下 A 第 17、B 第 1。
9. **既有测试**：回滚的存储契约（`crates/lingtai-store/src/dual_tests/` 的 `memories.rs:1096` `:1257`、`occurred_at.rs:249` `:278`、`pinned.rs:168–170`）、门面（`facade_tests.rs:426`）、审计事件（`tests/rollback_audit.rs` 四条 + `tests/pg_facade.rs:1999` 两后端同形）、REST（`tests/serve.rs:1439` `rollback_endpoint_restores_and_snapshots_current`、`:7195`）。没有一条断言回滚后的向量。
10. **测试夹具先例**：双后端矩阵 `tests/backfill_matrix.rs`（`lingtai_store::test_support::harness()` + `Lingtai::open_with_backend` + wiremock 的 `Embedder`；`Respond` 按请求体算应答的先例 `CountingEmbeddings`，`:45–53`）；服务端 `tests/serve.rs` 的 `state_with_embedder`（`:2146`，dims=2）与 `get_all_vectors`。

## 二、设计

1. **回滚成功后，title / body 变了就重嵌**：`before`（事务前静读取）与回滚后的行比 title / body，任一不同 → `hooks.embed_memory(&mem.id)`。判定口径与 PATCH 的 `reembed`（`memories.rs:325`）逐字相同。
   - **不是无条件重嵌**：纯状态回退（归档行恢复、pending ↔ active）内容没变，重算出的向量逐位相同——白打一次嵌入端点、白等一次网络往返。
   - **按 title / body 原值比，不比 `embed_text`**：嵌入文本是 title / body 的函数，两者原值相同则文本必相同——原值比较不会漏，只会多（title 仅空白差异的病态情形多嵌一次，无害）。服务层只经 `WriteHooks` 端口回调门面、不引用检索域符号（`service.rs` 头注与导入清单），为一个纯比较给端口加方法不值当。
   - **并发窗口**：`before` 取在事务之前。窗口里插进来的内容写（PATCH / 提案应用 / dream）自己会在写后重嵌、读的是当时的当前行，向量最终收敛到当前内容——窗口不会留下旧向量。`from_status` 那条窗口本身不在本批（批 N 十四级规格 §七）。
2. **失败语义**：嵌入失败只 `warn`，回滚照常成功——回滚已持久（与 PATCH、提案应用、save 同口径：save 永不因嵌入失败而失败）；日志与 PATCH 同一句式（`re-embed after rollback failed; vector stale until next backfill`）。维度守卫拒绝（换了 dims 不同的模型）也走这一支。
3. **顺序**：`rollback_memory` 成功 →（内容变了）重嵌 → `sync_index` → 审计事件。重嵌排在最前，与 edit 提案应用分支同序（`service.rs:264–277`：重嵌 → 事件 → 索引）。
4. **不动的东西**：store 契约（`rollback_memory` 签名与两后端实现）、`WriteHooks` 端口、REST 端点的 wire（请求 / 应答 / 状态码）、审计事件 payload（恰四键不变）、Web UI、配置键、迁移。
5. **行为变化范围**：只有「回滚且 title / body 变了」的请求多一次嵌入调用（内联等待，与 PATCH 同量级）；回滚的应答不变。两后端等价：判定与调用在领域层，向量写入走各后端既有的 `upsert_vector`。

## 三、边界

- 回滚前没有向量行的（写入时没配 embedder）且内容没变：不补（现状同，留给回填）；内容变了：会重嵌，顺带补上。
- 嵌入失败 / 没配 embedder：向量留旧（或留空），直到下次 `lingtai embed` 回填——与其它写路径同口径。
- 升级前回滚过的行：向量停在回退前内容的，升级不会自动修正——需要时跑一次 `lingtai embed --force`（升级须知两语随动）。
- 实体面（entity pass 从内容抽的实体）与矛盾记录不随回滚重算——它们在任何内容编辑后都靠 dream 轮次最终一致，不是本批引入的缺口；记 §七。
- 换了嵌入模型后回滚内容没变的行：向量仍是旧模型算的（与全库一致），由 `lingtai embed --force` 处理。

## 四、验收口径（读数在 §六）

**领域层（`crates/lingtai-memory/tests/rollback_reembed.rs`，双后端矩阵——case 单份 × 两后端，逐行断言带后端名）**：
- `rollback_reembeds_when_title_or_body_changes`：body 回退 → 嵌入端点恰被调一次、入参是回退后的嵌入文本、库内向量 = 该文本的向量；title 回退同理；纯状态回退 → 不调、向量不变；回滚前后 `last_accessed_at` 不变。
- `rollback_reembed_failure_warns_and_keeps_the_rollback`：端点 500 → 回滚 Ok、行内容已还原、向量仍是回退前的、`memories.rolled_back` 照落一条。
- `rollback_without_embedder_is_a_no_op`：没配 embedder 的内容回退 → Ok、无向量行。

**REST（`tests/serve.rs`）**：`rollback_reembeds_changed_content_over_rest`——save → PATCH → rollback 之后库内向量换成回退后文本的向量，嵌入端点收到的末次入参是回退后的正文；纯状态回退向量不动；端点 500 时回滚仍 200。

**行为门 G1（真嵌入模型，预登记——通过线在看改后读数之前定死）**：探针与语料同 §一-8，改前 / 改后两个二进制各跑三个种子。每个种子须同时满足：① 回滚后 qA 的向量位次 ≤ 3（改前 8）；② 回滚后 qB 的向量位次 ≥ 10（改前 1）；③ 回滚后 qA 的融合名次 ≤ 3。噪声尺：改前三个种子读数逐位相同（8 / 1 / 8 / 1），改后三个种子也须逐位相同——不同先查仪器再读结论。

**变异**：清单见 §六，每条注明被哪条断言杀。

**门**：全量门 + accept-m3；浏览器级不跑（不动 `static/` 与 UI 路由）。

## 五、对标（产品事实取自一手文档，2026-12-22 取页核实原句）

| 维度 | 业界成熟做法 | 本仓现状（基线） | 本批 |
|---|---|---|---|
| 内容变了怎么办 | 向量库把嵌入当内容的派生物——Weaviate：「If you update the value of a previously vectorized property, Weaviate re-vectorizes the object automatically. This also reindexes the updated object.」〔一手：Weaviate 文档 Manage data › Update，`https://weaviate.io/developers/weaviate/manage-data/update`〕 | 会改 title / body 的写路径都写后重嵌，唯独回滚不重嵌 | 回滚后 title / body 变了就重嵌 |
| 内容没变怎么办 | 不重算——Elasticsearch update 的 `detect_noop`（缺省 true）：「If true, the result in the response is set to noop (no operation) when there are no changes to the document.」〔一手：Elasticsearch API docs (v9) › Update a document，`https://www.elastic.co/docs/api/doc/elasticsearch/operation/operation-update`〕 | PATCH 按 title / body 是否变化决定重嵌 | 同一口径：比回滚前后行的 title / body |
| 写派生索引失败怎么办 | 两份文档这两节未涉及（不引） | 索引是可重建缓存、库是事实源（`docs/architecture.zh-CN.md:645`）：嵌入失败只 warn，PATCH / 提案应用 / save 同口径 | 同口径 |

## 六、门与审查链

（收口时填：门读数、TDD 红绿、变异表、审查链、裁定。）

## 七、后续账

（收口时填；已知候选：实体面与矛盾记录不随内容回退重算；`from_status` 并发窗口与 REST 回滚端点不拦已应用提案——沿批 N 十四级规格 §七。）
