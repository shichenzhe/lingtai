# 代码审计速修第四批 实施记录

> **给执行的 Agent：** 本文件是**实施后补记**——这一批没有先写计划再动手，是按「复现 → 改根因 → 读侧兜底 → 变异核验 → 提交」做下来的，事后把落点、用例与读数补在这里，供复核与接手。步骤用复选框（`- [x]`）语法跟踪。

**目标：** 落实账本 `docs/specs/2026-12-12-code-audit-fixes.md` §十观察项 1——docs 摄取的孤儿清理只把段行标记删除、不摘索引；并给段检索通道加一道读侧兜底，管住存量库里已经残留的向量行。

**架构：** 不新增 crate、不新增契约方法。store 契约 `tombstone_transcript_sessions` 的返回值从行数改成行 id（与保留期清理的 `purge_expired_transcripts_ids` 同形）；索引联动收进记忆域的门面，调用方漏不掉。读侧在两个后端的 `transcript_knn` 上加同一道过滤，检索通道回读到已清理的行直接丢弃。

**技术栈：** Rust 1.91 / edition 2024，rusqlite + sqlite-vec，sqlx PG17/pgvector，tantivy，wiremock。

**账本：** `docs/specs/2026-12-12-code-audit-fixes.md` §十一

## 全局约束

- 工作目录：工作树 `/private/tmp/lt-fix1-wt`，分支 `fix-audit-batch4`，基线 `397b84b3`（第三批的收口提交，自它叠起——第二批、第三批都还没合入 main）。不动主检出 `/Users/hjx/workspace/lingtai`。
- 命令前缀：`export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH" CARGO_TARGET_DIR=/private/tmp/lt-fix1-target`；shell 的工作目录与导出的环境变量每条命令后都会复位，`cd` 与 DSN 必须与 cargo 写在同一条命令里。
- 结构性 git 事实一律用原始 `/usr/bin/git`；日志落 `/tmp`。
- 提交信息中文，末行 `Refs: docs/specs/2026-12-12-code-audit-fixes.md`，不加署名尾注。**只提交到分支，不合并 main、不推送**。
- 双后端等价铁则；store 契约改签名须两后端 + 桥接 + 视图 + 三处测试替身随动。

---

### Task 1: 根因与复现

**Files:** `crates/lingtai-server/src/ingest_sched.rs`（单测）

- [x] 普查所有删除 / 清理段行的路径：采集轮换旧行、保留期清理、GDPR 清除都带索引联动，只有 docs 孤儿清理没有
- [x] 复现用例 `docs_orphan_cleanup_deindexes_tombstoned_segments`：真门面 + 假嵌入服务，清理后断言段行已 tombstone、水位键已抹、段索引文档与段向量行都已摘掉。实现前红在「段索引文档摘掉」

### Task 2: 写侧——索引联动收进门面

**Files:** `crates/lingtai-store/src/backend/trait_def.rs`、`sqlite|pg/compliance.rs`、两份 `backend_bridge.rs`、`views.rs`、三处测试替身、`crates/lingtai-store/src/dual_tests/{compliance,retrieval}.rs`、`crates/lingtai-memory/src/{ledger.rs,facade.rs}`、`crates/lingtai-server/src/ingest_sched.rs`

- [x] 契约 `tombstone_transcript_sessions` 返回被 tombstone 的行 id（两后端都是 `UPDATE … WHERE … AND purged_at IS NULL RETURNING id`）
- [x] 记忆域：`LedgerService::deindex_transcripts`（批量出索引，原 `deindex_transcript` 改为转发）与 `tombstone_sessions`（标记 + 摘索引，失败只告警）；门面转发 `Lingtai::tombstone_transcript_sessions`
- [x] 孤儿清理改走门面；复现用例转绿
- [x] 双后端用例改为断言返回的 id（空清单、精确命中、重跑不产出、缺行 = 空）

### Task 3: 读侧——存量兜底

**Files:** `crates/lingtai-store/src/sqlite/retrieval.rs`、`pg/retrieval.rs`、`crates/lingtai-search/src/engine.rs`、`crates/lingtai-store/src/dual_tests/retrieval.rs`、`crates/lingtai-memory/tests/hybrid.rs`

- [x] 双后端用例 `transcript_knn_skips_purged_segments_across_backends`：已清理的段不占近邻名额，占位行照常，带时间区间形态走同一道过滤。实现前红在 `[sqlite]` 臂
- [x] 门面用例 `transcript_search_never_returns_purged_segments`：段索引文档还在时，通道不出已清理的段，在场段照常命中。实现前红在「已清理段不出命中」
- [x] 两后端的 `transcript_knn` 过滤判定加 `purged_at IS NULL`；通道回读后丢弃已清理的行

### Task 4: 变异核验与文档

- [x] 变异核验七个全被杀（`/tmp/docaudit4/rev-mut5.log`）：清理绕过门面、门面不摘索引、两后端各去掉未清理门、两后端各去掉近邻过滤、通道不丢弃已清理段
- [x] 文档：architecture §6.6（已清理的段不出命中）与两处孤儿清理条目、integrations 的孤儿清理条目、testing 的段检索用例族，中英随动
- [x] 提交 `cce4bcf4`

### Task 5: 全量门与收口

- [x] `scripts/test-all.sh` 全量门（读数见账本 §十一）；本批没有改 `static/`，不涉及浏览器级验证
- [x] 账本 §十一（含 §十观察项 4 后半句的核实结论）；在飞账本索引
- [ ] 里程碑索引两语补行——合并进 main 时再补
