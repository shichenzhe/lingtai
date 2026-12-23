# 批 N 十九级 实施计划：向量带内容哈希

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 记忆向量行带上内容哈希——重嵌落库时比对该行当前内容（不符不写），回填按哈希找出掉队的行重算。

**Architecture:** `lingtai-store` 新增纯函数 `content_hash` 与两个契约方法（`upsert_vector_if_content`、`stale_vector_ids`），两个后端各自实现（PG 单句条件写 + 库内哈希扫描；SQLite 连接锁内事务 + Rust 侧逐行哈希）；哈希落在 SQLite 新表 `mem_vec_hash` / PG 新列 `memory_vectors.content_hash`（schema SQLite 31 / PG 32，带自愈探针）。`lingtai-search` 的 `embed_memory` 改走条件写，`backfill_embeddings` 多一段掉队重算；计数并入既有四键，wire / CLI 文案 / 调度器日志字段不变。

**Tech Stack:** Rust workspace（edition 2024）、rusqlite + sqlite-vec 0.1.9、sqlx + PostgreSQL 17（pgvector）、sha2 0.10（已是 `lingtai-store` 依赖）、wiremock（嵌入端点夹具）。

**Spec:** `docs/specs/2026-12-23-vector-content-hash.md`（规格 §二 是设计的权威，本计划是它的论证；冲突时以规格为准）

## Global Constraints

- 契约（`crates/lingtai-store/src/backend/trait_def.rs`）新增方法**不写缺省实现**——两个真体 + 三个测试包装（`crates/lingtai-graph/tests/graph_hits.rs`、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-memory/tests/hybrid.rs`）逐个覆盖，编译期强制。
- `SearchEngine::embed_text`（`crates/lingtai-search/src/engine.rs:631–636`）**一个字节都不动**——改它使全库存量向量失效；哈希的是库里那一行 title / body 原样。
- 既有 `upsert_vector` 的**签名不变**（测试里 117 处直调不动）；只补语义「顺手清哈希」。
- REST `POST /api/admin/embed-backfill` 的响应键、CLI `embed.*` 文案键（`cli/i18n.rs` 的 87 键守卫）、`BackfillReport` 四个字段**不变**——掉队重算的条数并入 `embedded` / `errors`。
- `WriteHooks::embed_memory` 的签名（`Result<()>`）与「失败只告警」语义不变。
- 代码注释：rustdoc ≤ 3 行、中文、不写批次编号考古（规格里的「批 N 十九级」不进代码）；用户可见文案两语。
- 双后端等价：同一套行为语义在 SQLite 与 PG 上逐测试等价（`dual_tests/` 参数化矩阵，断言带后端名）。
- 版本号：`SQLITE_SCHEMA_VERSION` 30 → **31**，`PG_SCHEMA_VERSION` 31 → **32**（同语义步骤 PG 高一号）；`dual_tests/migrations.rs::schema_versions_pinned` 与 `sqlite/tests/schema_status.rs` 的结构表名单（18 → **19**）随动。
- 验收分级（`docs/testing.md` §3.7）：store 契约 + 迁移改动 → 全量门在分支尖端跑一遍；存储后端变了 → accept-m3；条件更新 / 时序类断言 → 变异核验；整分支终审（opus）。浏览器级、真模型行为门不跑。
- git 一律 `rtk proxy git -C /private/tmp/lt-n17-wt …`（不设 `GIT_DIR`）；`CARGO_TARGET_DIR=/private/tmp/lt-n17-target`；PG 用例带两路测试库（`set -a; source /tmp/lt-n19-ctrl/pg.env; set +a`）；DSN 不打印、不进任何提交物。

---

### Task 1: 存储结构——SQLite v31 `mem_vec_hash`、PG v32 `content_hash` 列、自愈探针、版本号

**Files:**
- Modify: `crates/lingtai-store/src/sqlite/mod.rs:32–42`（版本常量与文档注）
- Modify: `crates/lingtai-store/src/sqlite/migrations.rs`（`migrate_v30` 之后加 `migrate_v31`；新库序列 `:903` 之后加调用；自愈分支 `:1141` 之后加探针）
- Modify: `crates/lingtai-store/src/pg/mod.rs:83–95`（版本常量与文档注）
- Modify: `crates/lingtai-store/src/pg/migrations.rs`（`MIGRATE_V31` 之后加 `MIGRATE_V32`；`migrate_v4_sql` 加列；baseline `:688` 之后 push；memory_vectors 表缺失自愈块 `:892–931` 之后加列探针）
- Test: `crates/lingtai-store/src/dual_tests/migrations.rs`（`schema_versions_pinned`；新增 PG 列自愈用例）
- Test: `crates/lingtai-store/src/sqlite/tests/schema_status.rs`（结构表名单）
- Test: `crates/lingtai-store/src/sqlite/tests/vectors_scope.rs`（新增 SQLite 缺表自愈用例）

- [ ] **Step 1: 写失败的测试**

`dual_tests/migrations.rs::schema_versions_pinned` 改成：

```rust
    assert_eq!(
        SQLITE_SCHEMA_VERSION, 31,
        "sqlite v31 = mem_vec_hash 建表（v30 = memories.pinned 加列）"
    );
    assert_eq!(
        PG_SCHEMA_VERSION, 32,
        "pg v32 = memory_vectors.content_hash 加列（v31 = memories.pinned 加列）"
    );
```

`sqlite/tests/schema_status.rs::open_v25_stamped_empty_db_heals_to_working_shape`：表名单的 `IN (…)` 里加 `'mem_vec_hash'`，`assert_eq!(tables, 19, "自愈应补齐全部结构表")`。

`sqlite/tests/vectors_scope.rs` 新增（沿 `open_self_heals_dropped_mem_vec` 的房式）：

```rust
/// 哈希表自愈：`mem_vec_hash` 被 DROP（版本账不动）→ 重开补建空表；此时既有向量
/// 一律按「无哈希」处理——掉队扫描不报它们，条件写照常可写并重新记哈希。
#[test]
fn open_self_heals_dropped_mem_vec_hash() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lingtai.db");
    let m_id = {
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        let mut m0 = nm("哈希自愈前已有记忆");
        m0.status = MemoryStatus::Active;
        let m = s.add_memory(&m0).unwrap();
        s.upsert_vector_if_content(&m.id, 2, &[0.6, 0.8], m.title.as_deref(), &m.body)
            .unwrap();
        drop(s);
        m.id
    };
    {
        let c = Connection::open(&db).unwrap();
        c.execute_batch("DROP TABLE mem_vec_hash").unwrap();
    }
    let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
    assert_eq!(s2.get_all_vectors().unwrap().len(), 1, "向量表不动");
    assert!(
        s2.stale_vector_ids(10).unwrap().is_empty(),
        "补建的是空哈希表：既有向量按无哈希处理"
    );
}
```

`dual_tests/migrations.rs` 新增（沿 `dual_tests/pinned.rs::pg_pinned_v31_self_heal` 的房式：先 truncate，`ALTER TABLE memory_vectors DROP COLUMN content_hash`，重连 `PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)`）：

```rust
/// v32 自愈：已记账但 `memory_vectors.content_hash` 缺列（DBA DROP COLUMN 残态）→ 重连补列
/// （全 NULL——存量向量按无哈希处理）、不动版本账、不重复记账。
#[tokio::test]
async fn pg_self_heals_dropped_content_hash() {
    // truncate → 种一行记忆 + 向量 → DROP COLUMN → 重连不断言错
    // 断言：`SELECT content_hash FROM memory_vectors LIMIT 0` 可执行；
    //       schema_migrations 的 max = PG_SCHEMA_VERSION 且 count = 1；
    //       重连后 `upsert_vector_if_content` 返回 true、`stale_vector_ids` 为空。
}
```

- [ ] **Step 2: 跑测试确认红**

```bash
set -a; source /tmp/lt-n19-ctrl/pg.env; set +a
bash /tmp/lt-n19-ctrl/t1.sh t1-red -p lingtai-store -- schema_versions_pinned open_v25_stamped_empty_db_heals_to_working_shape
```
Expected: `schema_versions_pinned` 断言 30 ≠ 31 红；表名单 18 ≠ 19 红。两条自愈用例要到 Task 2 的契约落地后才编译得过——它们的行为红在 Task 2 的 Step 2 一并取（那时 Task 1 的实现还没落：缺表 / 缺列不自愈）。

- [ ] **Step 3: 实现 SQLite v31**

`sqlite/mod.rs`：常量改 31，文档注末尾加一句「v31 = 向量内容哈希表 `mem_vec_hash`（PG 侧同语义落 32）。」

`sqlite/migrations.rs`：

```rust
/// v31：向量行内容哈希表 `mem_vec_hash`（与 vec0 虚表 `mem_vec` 的向量行一一对应、
/// 单独成表——vec0 加不了列）。`memory_id` 带 FK CASCADE：purge 删 memories 行时
/// 连带清，不进 purge 表序。幂等（`IF NOT EXISTS`），零回填。
fn migrate_v31(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS mem_vec_hash (
           memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
           content_hash TEXT NOT NULL
        )",
    )
    .context("create mem_vec_hash")
}
```

新库序列尾：`migrate_v31(&conn).context("migrate to v31 (mem_vec_hash)")?;`；自愈分支尾：

```rust
            if !table_exists(&conn, "mem_vec_hash")? {
                tracing::info!(
                    "mem_vec_hash 表缺失（user_version=31 已记账）：自愈补建空哈希表，\
                     既有向量按无哈希处理"
                );
                migrate_v31(&conn).context("self-heal v31 (mem_vec_hash)")?;
            }
```

- [ ] **Step 4: 实现 PG v32**

`pg/mod.rs`：常量改 32，文档注末尾加「v32 = `memory_vectors.content_hash` 加列（与 SQLite `migrate_v31` 语义等价）。」

`pg/migrations.rs`：

```rust
/// v32（与 SQLite `migrate_v31` 语义等价）：`memory_vectors` 加可空列 `content_hash TEXT`
/// ——向量行据以计算的那一行内容的 sha256 hex；NULL = 无哈希（存量行 / 无条件覆盖写）。
/// 幂等（`ADD COLUMN IF NOT EXISTS`）、纯加列零回填；自愈列探针重放见 [`migrate`]。
const MIGRATE_V32: &[&str] =
    &["ALTER TABLE memory_vectors ADD COLUMN IF NOT EXISTS content_hash TEXT"];
```

`migrate_v4_sql` 的建表加一列 `content_hash TEXT`（新库与缺表自愈重建都走它）；baseline 的 `baseline.extend(collect(MIGRATE_V31));` 之后加 `baseline.extend(collect(MIGRATE_V32)); // memory_vectors.content_hash`；缺表自愈块之后加列探针：

```rust
    // v32 自愈：已记账但 memory_vectors.content_hash 缺列（DBA DROP COLUMN 残态）
    // → 重放 MIGRATE_V32 补列（语句幂等，探针只驱动日志）；补列全 NULL——存量
    // 向量按无哈希处理。纯结构自愈，行数据不动。
    if current >= 32 {
        let has_hash: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM pg_attribute
               WHERE attrelid = to_regclass('memory_vectors') AND attname = 'content_hash')",
        )
        .fetch_one(pool)
        .await
        .context("check memory_vectors.content_hash presence")?;
        if !has_hash {
            tracing::info!(
                "memory_vectors.content_hash 列缺失（schema_migrations 已记 v32）：\
                 自愈补列，行数据不动"
            );
            for stmt in MIGRATE_V32 {
                sqlx::query(stmt)
                    .execute(pool)
                    .await
                    .context("self-heal memory_vectors.content_hash (v32)")?;
            }
        }
    }
```

- [ ] **Step 5: 跑测试确认绿**（Task 2 的契约骨架落地之后）——Step 2 的命令加两条自愈用例，全部 passed。
- [ ] **Step 6: Commit**（`store: 向量内容哈希的存储结构——SQLite v31 mem_vec_hash、PG v32 content_hash 列、自愈探针`）

---

### Task 2: 契约与两后端——`content_hash`、`upsert_vector_if_content`、`stale_vector_ids`、无条件写清哈希

**Files:**
- Create: `crates/lingtai-store/src/backend/content_hash.rs`（`backend/mod.rs` 登记 `mod content_hash; pub use content_hash::*;`）
- Modify: `crates/lingtai-store/src/backend/trait_def.rs:555–556`（`upsert_vector` 文档注 + 两个新方法）
- Modify: `crates/lingtai-store/src/views.rs:1053–1061`（`VectorsRef` 两个转发方法）
- Modify: `crates/lingtai-store/src/sqlite/retrieval.rs:10–46`（无条件写清哈希；两个新方法）
- Modify: `crates/lingtai-store/src/pg/retrieval.rs:9–38`（同上）
- Modify: `crates/lingtai-store/src/sqlite/backend_bridge.rs:770–775`、`pg/backend_bridge.rs:527–529`（契约实现）
- Modify（测试包装各加两个转发）: `crates/lingtai-graph/tests/graph_hits.rs:1662`、`crates/lingtai-mcp/tests/direct.rs:1562`、`crates/lingtai-memory/tests/hybrid.rs:6066`
- Test: `crates/lingtai-store/src/dual_tests/vector_hash.rs`（新建；`dual_tests/mod.rs` 登记 `mod vector_hash;`）
- Test: `crates/lingtai-store/src/sqlite/tests/vectors_scope.rs`（purge 连带清哈希行）

**Interfaces（本任务产出，Task 3 消费）:**
- `lingtai_store::content_hash(title: Option<&str>, body: &str) -> String`
- `StoreBackend::upsert_vector_if_content(&self, memory_id: &str, dim: usize, vec: &[f32], title: Option<&str>, body: &str) -> anyhow::Result<bool>`（视图转发 `store.vectors().upsert_vector_if_content(…)`）
- `StoreBackend::stale_vector_ids(&self, limit: usize) -> anyhow::Result<Vec<String>>`（视图转发 `store.vectors().stale_vector_ids(limit)`）

- [ ] **Step 1: 契约骨架（旧行为桩）+ 失败的测试**

先落契约、视图转发、两个真体与三个测试包装的**旧行为桩**（SQLite / PG 的 `upsert_vector_if_content` 直接转调既有无条件写并返回 `Ok(true)`；`stale_vector_ids` 返回 `Ok(vec![])`）——为了拿到**行为红**而不是编译红。

新建 `crates/lingtai-store/src/dual_tests/vector_hash.rs`：

```rust
//! 向量内容哈希的双后端等价用例：带哈希的条件写、掉队扫描、无条件写清哈希。
//! 设计见 docs/specs/2026-12-23-vector-content-hash.md §二-4 / §二-5。

use super::harness::*;
use crate::backend::StoreBackend;
use lingtai_types::model::NewMemory;

fn titled(title: Option<&str>, body: &str) -> NewMemory {
    let mut m = nm(body);
    m.title = title.map(str::to_string);
    m
}

/// 该行库内的向量；没有向量行时返回空向量。
async fn vec_of(b: &dyn StoreBackend, id: &str) -> Vec<f32> {
    b.get_all_vectors()
        .await
        .unwrap()
        .into_iter()
        .find(|(v_id, ..)| v_id == id)
        .map(|(_, _, v)| v)
        .unwrap_or_default()
}
```

三条用例（断言消息都带 `[{name}]`）：

1. `vector_if_content_write_guards_on_the_current_row_across_backends`——`add_memory(titled(Some("标题甲"), "正文甲"))` → `upsert_vector_if_content(…, m.title.as_deref(), &m.body)` 返回 `true`、向量落库、`stale_vector_ids(100)` 为空；`update_memory` 把标题改成「标题乙」后再用**旧的** title / body 条件写 → 返回 `false`、向量不变、`stale_vector_ids(100) == vec![m.id]`；把正文改成「正文乙」后用「标题乙 + 正文甲」条件写 → `false`；用**当前**内容条件写 → `true`、掉队为空；对不存在的 id 条件写 → `false` 且 `get_all_vectors` 里没有孤儿行；`dim != vec.len()` → `Err`。
2. `stale_scan_lists_only_hashed_rows_whose_content_moved_across_backends`——三行：`hashed`（条件写）、`plain`（无条件 `upsert_vector`）、`bare`（无向量）；起初掉队为空；三行都 `update_memory` 改正文后 `stale_vector_ids(100) == vec![hashed.id]`、`memories_without_vector(100) == vec![bare.id]`；对 `hashed` 再做一次无条件 `upsert_vector` → 掉队为空（哈希被清）；再种两行「条件写后改正文」→ `stale_vector_ids(100)` 是两行按 id 升序、`stale_vector_ids(1)` 只取 id 最小的、`stale_vector_ids(0)` 为空。
3. `content_hash_agrees_between_rust_and_the_pg_sql_mirror_across_backends`——八组 `(title, body)`：`(Some("带\t制表符的标题"), "正文")`、`(Some("  两侧空白  "), " 正文 ")`、`(Some("标题\n换行"), "正文\r\nCRLF")`、`(Some("中文\"引号\"与\\反斜杠"), "😀 emoji 正文 '% _")`、`(None, "只有正文")`、`(Some(""), "空标题")`、`(Some("a\n\nb"), "c")`、`(Some("a"), "b\n\nc")`；逐行 `add_memory` 后用**返回行的** title / body 条件写须返回 `true`，最后 `stale_vector_ids(100)` 为空——PG 臂在这里证「SQL 里的哈希算式与 Rust 逐字节一致」（入库校验若改写了标题 / 正文，以返回行为准；被校验拒绝的组合从清单里去掉并在此注明）。

`sqlite/tests/vectors_scope.rs` 新增 `purge_cascades_vector_hash_rows`（沿 `sqlite/tests/export_purge.rs::purge_user_data_memories_scope_fk_order_and_shared_intact` 的 purge 调用）：条件写种一行哈希 → purge 该属主 → 原连接上 `SELECT count(*) FROM mem_vec_hash` 为 0。

- [ ] **Step 2: 跑测试确认红**

```bash
set -a; source /tmp/lt-n19-ctrl/pg.env; set +a
bash /tmp/lt-n19-ctrl/t1.sh t2-red -p lingtai-store -- vector_hash open_self_heals_dropped_mem_vec_hash pg_self_heals_dropped_content_hash purge_cascades_vector_hash_rows
```
Expected: 用例 1 的「读后标题变了：不写」红（桩无条件写）；用例 2 的掉队扫描红（桩恒空）；两条自愈用例红（Task 1 的实现尚未落——**本步先于 Task 1 的 Step 3 / 4 执行时**；若 Task 1 已实现则这两条绿、如实记）。

- [ ] **Step 3: 实现**

`backend/content_hash.rs`：

```rust
//! 向量行的内容哈希：记忆 `title` + 空行 + `body` 原样的 sha256 hex。单源给写入侧与
//! 掉队扫描的 SQLite 臂；PG 臂在 SQL 里用核心函数镜像同一算式（`pg/retrieval.rs`
//! 的 `stale_vector_ids`），逐字节一致由矩阵用例锁。

use sha2::Digest as _;

/// 向量行据以计算的那一行内容的哈希：`title`（`None` 当空串）+ `\n\n` + `body`，
/// 取 UTF-8 字节的 sha256、hex 小写。哈希的是库里那一行的原样内容，不是嵌入文本
/// （嵌入文本形态归检索域，改它使全库存量向量失效）。
pub fn content_hash(title: Option<&str>, body: &str) -> String {
    let mut h = sha2::Sha256::new();
    h.update(title.unwrap_or("").as_bytes());
    h.update(b"\n\n");
    h.update(body.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}
```

`trait_def.rs`（`upsert_vector` 的文档注改成「来历不明的覆盖写……顺手清掉该行的内容哈希」，其后加）：

```rust
    /// 带内容哈希的条件写（重嵌落库口）：`title` / `body` 是这份向量据以计算的那一行
    /// 内容。该行**此刻**的 title / body 与之逐字相同才写向量、记下内容哈希、返回
    /// `true`；行已不在或内容已变 → 不写、返回 `false`。dim 与 vec 长度不符照旧拒绝。
    async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
    ) -> anyhow::Result<bool>;

    /// 掉队的向量行：带哈希的向量行里，哈希与该行当前内容不符的 memory_id（id 升序，
    /// 至多 `limit` 条）。没有哈希的向量行（存量行、[`Self::upsert_vector`] 写出的行）
    /// 不在结果里——回填不动它们。
    async fn stale_vector_ids(&self, limit: usize) -> anyhow::Result<Vec<String>>;
```

`sqlite/retrieval.rs`：`upsert_vector` 的 UPDATE / INSERT 之后加 `DELETE FROM mem_vec_hash WHERE memory_id = ?1`；新增

```rust
    /// 带内容哈希的条件写：连接锁内一个事务里「读该行 → 逐字比对 → 写向量 → 写哈希」。
    /// 行已不在或读后内容变了 → 不写、返回 `false`（后写者自己的重嵌会覆盖；它也
    /// 失败的话，回填按哈希找回）。
    pub(crate) fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
    ) -> anyhow::Result<bool> {
        // 维度双守卫同 upsert_vector；blob 编码同款（抽成私有助手，两处共用）
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let current = tx
            .query_row(
                "SELECT title, body FROM memories WHERE id = ?1",
                params![memory_id],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>>(1)?)),
            )
            .optional()?;
        let Some((cur_title, cur_body)) = current else {
            return Ok(false);
        };
        if cur_title.as_deref() != title || cur_body != body {
            return Ok(false);
        }
        // UPDATE mem_vec … 命中 0 行再 INSERT（同 upsert_vector）
        tx.execute(
            "INSERT INTO mem_vec_hash (memory_id, content_hash) VALUES (?1, ?2)
             ON CONFLICT(memory_id) DO UPDATE SET content_hash = excluded.content_hash",
            params![memory_id, content_hash(title, body)],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// 掉队的向量行：沿哈希表逐行在 Rust 里算当前内容的哈希比对，取满 `limit` 即停。
    pub(crate) fn stale_vector_ids(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT h.memory_id, h.content_hash, m.title, m.body
             FROM mem_vec_hash h JOIN memories m ON m.id = h.memory_id
             ORDER BY h.memory_id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, hash, title, body) = row?;
            if hash != content_hash(title.as_deref(), &body) {
                out.push(id);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }
```

`pg/retrieval.rs`：`upsert_vector` 的 `ON CONFLICT … DO UPDATE SET` 加 `content_hash = NULL`；新增

```rust
    pub(crate) async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
    ) -> anyhow::Result<bool> {
        // 维度双守卫同 upsert_vector
        let n = sqlx::query(
            "INSERT INTO memory_vectors (memory_id, dim, embedding, content_hash)
             SELECT $1, $2, $3::text::vector, $4
             WHERE EXISTS (
                 SELECT 1 FROM memories m
                 WHERE m.id = $1 AND m.title IS NOT DISTINCT FROM $5::text AND m.body = $6
             )
             ON CONFLICT (memory_id) DO UPDATE
             SET dim = excluded.dim, embedding = excluded.embedding,
                 content_hash = excluded.content_hash",
        )
        .bind(memory_id)
        .bind(dim as i64)
        .bind(vec_to_pg_text(vec))
        .bind(content_hash(title, body))
        .bind(title.map(str::to_string))
        .bind(body)
        .execute(&self.pool)
        .await
        .context("upsert vector if content unchanged")?;
        Ok(n.rows_affected() > 0)
    }

    /// 掉队的向量行：哈希在库内算（PG 核心函数 `sha256(bytea)`，不需要扩展）——
    /// 算式是 `content_hash` 的镜像，正文不出库。
    pub(crate) async fn stale_vector_ids(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT v.memory_id FROM memory_vectors v
             JOIN memories m ON m.id = v.memory_id
             WHERE v.content_hash IS NOT NULL AND v.content_hash <> encode(
                 sha256(convert_to(
                     coalesce(m.title, '') || chr(10) || chr(10) || m.body, 'UTF8')), 'hex')
             ORDER BY v.memory_id ASC LIMIT $1",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("stale vector scan")?;
        rows.iter()
            .map(|r| r.try_get(0).context("decode stale memory_id"))
            .collect()
    }
```

桥接与视图：`sqlite/backend_bridge.rs` 两个方法各 `clone store → on_blocking_pool`（字符串先 `to_string`、`vec.to_vec()`、`title.map(str::to_string)`）；`pg/backend_bridge.rs` 直转；`views.rs` 的 `VectorsRef` 加 `upsert_vector_if_content` / `stale_vector_ids` 两个转发；三个测试包装各加两段 `StoreBackend::…(self.inner.as_ref(), …)` 转发。

- [ ] **Step 4: 跑测试确认绿**——Step 2 的命令全部 passed；再跑 `cargo test -p lingtai-store --all-targets`、fmt、clippy。
- [ ] **Step 5: Commit**（`store: 向量内容哈希的契约与两后端实现——带前置条件的向量写入、掉队扫描`）

---

### Task 3: 检索域接线与回填掉队段

**Files:**
- Modify: `crates/lingtai-search/src/engine.rs:691–718`（`embed_memory`）
- Modify: `crates/lingtai-search/src/engine/engine_backfill.rs:47–109`（`backfill_embeddings` 与小注）
- Modify: `crates/lingtai-server/src/backfill_sched.rs:48、:74`（两处日志文案）
- Modify: `crates/lingtai-memory/src/service.rs:357–359`（回滚告警句里的 `lingtai embed --force` → `lingtai embed`）
- Test: `crates/lingtai-memory/tests/rollback_reembed.rs`（内容写交错的用例；掉队回填的用例——两语夹具都在这个文件里）

- [ ] **Step 1: 写失败的测试**

`rollback_reembed.rs` 文件末尾追加两条（矩阵，复用扣住端点的夹具）：

```rust
/// 两次内容写挤在同一次嵌入的时长里：先发起的重嵌被扣住期间，后写者完成了自己的
/// 重嵌；先写者的结果迟到时该行已是后写者的内容——它不落库，向量仍是后写者内容的。
#[tokio::test]
async fn a_late_reembed_does_not_overwrite_the_newer_contents_vector() {
    let h = harness().await;
    let (server, emb) = mount().await;
    let first = ("标题甲", "正文甲 walrus：先写者的内容");
    let second = ("标题甲", "正文乙 zebra：后写者的内容");
    assert_ne!(text_vector(&embed_text(first)), text_vector(&embed_text(second)));
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let id = write_embedded(&lt, None, T1).await;
        lt.update(&id, &mem(first), "human:hjx", "edit").await.unwrap();
        emb.clear();
        emb.hold_for(Duration::from_secs(5));
        let late = lt.embed_memory(&id);
        tokio::pin!(late);
        while !emb.hit() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                out = &mut late => panic!("[{name}] 先写者的重嵌在端点回话之前就返回了：{out:?}"),
            }
        }
        emb.hold_for(Duration::ZERO);
        lt.update(&id, &mem(second), "human:hjx", "edit").await.unwrap();
        lt.embed_memory(&id).await.unwrap();
        assert_eq!(vector_of(&lt, &id).await, text_vector(&embed_text(second)), "[{name}] 后写者的向量已落");
        late.await.unwrap();
        assert_eq!(vector_of(&lt, &id).await, text_vector(&embed_text(second)), "[{name}] 先写者迟到的结果不覆盖后写者的向量");
        assert_eq!(emb.texts(), [embed_text(first), embed_text(second)], "[{name}] 两次重嵌的入参各是当时的内容");
        assert!(lt.store.stale_vector_ids(100).await.unwrap().is_empty(), "[{name}] 向量与当前内容对得上：不掉队");
    }
}

/// 重嵌失败留下的掉队向量由回填找回：端点恢复后一轮回填重算它、再一轮零嵌入调用；
/// 没有哈希的向量（直接种出来的）同样情形下回填不碰。
#[tokio::test]
async fn backfill_refreshes_stale_vectors_and_leaves_unhashed_ones() {
    let h = harness().await;
    let (server, emb) = mount().await;
    for (name, b) in &h.cases {
        let (_dir, lt) = open(b, Some(embedder_for(&server.uri()))).await;
        let hashed = write_embedded(&lt, None, T1).await;
        let plain = write_embedded(&lt, None, T3).await;
        lt.store.upsert_vector(&plain, 2, &[0.5, 0.5]).await.unwrap(); // 无条件覆盖：无哈希
        emb.set_fail(true);
        // 两行的内容都变了、重嵌都失败（只告警）——向量停在旧内容上
        lt.update(&hashed, &mem(T2), "human:hjx", "edit").await.unwrap();
        assert!(lt.embed_memory(&hashed).await.is_err(), "[{name}] 夹具前提：端点失败期间的重嵌失败");
        let edited = ("标题丙", "正文丙：改过的内容");
        lt.update(&plain, &mem(edited), "human:hjx", "edit").await.unwrap();
        assert!(lt.embed_memory(&plain).await.is_err(), "[{name}] 夹具前提：端点失败期间的重嵌失败");
        emb.set_fail(false);
        emb.clear();
        let report = lt.backfill_embeddings(32).await.unwrap();
        assert_eq!(report.embedded, 1, "[{name}] 只重算带哈希的掉队行");
        assert_eq!(emb.texts(), [embed_text(T2)], "[{name}]");
        assert_eq!(vector_of(&lt, &hashed).await, text_vector(&embed_text(T2)), "[{name}] 掉队行已按当前内容重算");
        assert_eq!(vector_of(&lt, &plain).await, vec![0.5, 0.5], "[{name}] 无哈希的向量回填不碰");
        emb.clear();
        let again = lt.backfill_embeddings(32).await.unwrap();
        assert_eq!(again.embedded, 0, "[{name}] 第二轮零嵌入调用");
        assert!(emb.texts().is_empty(), "[{name}]");
    }
}
```

- [ ] **Step 2: 跑测试确认红**

```bash
bash /tmp/lt-n19-ctrl/t1.sh t3-red -p lingtai-memory --test rollback_reembed a_late_reembed backfill_refreshes
```
Expected: 第一条「先写者迟到的结果不覆盖后写者的向量」红（现行为是无条件覆盖）；第二条「只重算带哈希的掉队行」红（回填现在只补缺行，`embedded == 0`）。

- [ ] **Step 3: 实现**

`engine.rs::embed_memory` 的落库段：

```rust
        // 带哈希的条件写：读行与落库之间隔着一次嵌入调用——期间该行被改写或删掉时，
        // 这份迟到的结果不落库（后写者自己的重嵌会覆盖它）。
        let written = self
            .store
            .vectors()
            .upsert_vector_if_content(id, vec.len(), &vec, m.title.as_deref(), &m.body)
            .await?;
        if !written {
            tracing::debug!(memory_id = %id,
                "re-embed skipped: row gone or content changed since read");
        }
        Ok(())
```

`engine_backfill.rs::backfill_embeddings`：记忆缺行的 `for chunk in missing.chunks(batch) {…}` 之后、段扫描之前插入

```rust
        // 掉队行：带哈希的向量里，哈希与该行当前内容不符的（内容写之后的重嵌失败，
        // 或写后内容又变而重嵌没落）——逐条重算，没有掉队行零嵌入调用。没有哈希的
        // 存量向量行不在扫描里（来历不明，回填不动——要清用 `--force`）。
        for id in self
            .store
            .vectors()
            .stale_vector_ids(i64::MAX as usize)
            .await?
        {
            match self.embed_memory(&id).await {
                Ok(()) => report.embedded += 1,
                Err(e) => {
                    report.errors += 1;
                    tracing::warn!(memory_id = %id, error = %e,
                        "embed backfill: stale vector refresh failed; stays stale until next backfill");
                }
            }
        }
```

小注同步：`backfill_embeddings` 的 rustdoc「幂等（已有向量行不动）」→「幂等（已有向量行不动——带哈希且与当前内容不符的掉队行除外）」；`backfill_sched.rs` 两处日志里的「缺行收敛 / 缺向量行周期收敛」改成「缺行与掉队行收敛 / 缺向量行与掉队向量行周期收敛」；`service.rs` 回滚告警句 `(lingtai embed --force)` → `(lingtai embed)`。

- [ ] **Step 4: 跑测试确认绿**——Step 2 的命令 passed；`cargo test -p lingtai-search -p lingtai-memory --all-targets`、fmt、clippy。
- [ ] **Step 5: Commit**（`search(memory): 重嵌落库走带内容哈希的条件写、回填重算掉队的向量`）

---

### Task 4: 文档两语

**Files:**
- Modify: `docs/architecture.zh-CN.md`（`:599` 向量与索引存储段；`:639` 之后的版本表加 v31 行；`:659` 之后的自愈清单加一条；`:1550` 已知边界两条）
- Modify: `docs/architecture.md`（`:673–677` 向量存储段；`:713` 之后加 v31 / PG v32 行；`:735` 之后的自愈清单加一条；`:1634` 已知边界两条）
- Modify: `docs/deployment.zh-CN.md` / `docs/deployment.md`（「当前 schema 版本」行 → SQLite 31 / PG 32；新增一条升级须知）
- Modify: `docs/api.zh-CN.md` / `docs/api.md`（`:53` 回填端点、`:69` save 行的「回填只补缺行」说法）
- Modify: `docs/configuration.zh-CN.md` / `docs/configuration.md`（`:355` `search.backfill_secs` 的「只补缺行」说法）
- Modify: `docs/milestones.zh-CN.md` / `docs/milestones.md`（批 N 十九级行）
- Modify: `docs/specs/README.md`、规格状态头（收口提交里做）

- [ ] **Step 1: 改文档**——要点：向量行带内容哈希（存储形态、`NULL` / 无哈希行 = 来历不明）；重嵌落库是带前置条件的写；回填与调度器每轮多一段掉队重算、计数并入 `embedded` / `errors`；存量向量不带哈希、不动；升级须知的两句配方——SQLite `CREATE TABLE IF NOT EXISTS mem_vec_hash (memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE, content_hash TEXT NOT NULL);` 之后 `PRAGMA user_version = 31;`，PG `ALTER TABLE memory_vectors ADD COLUMN IF NOT EXISTS content_hash TEXT;` 之后 `INSERT INTO schema_migrations (version) VALUES (32);`。
- [ ] **Step 2: 对读**——`rtk proxy git grep -n "只补缺行\|只补没有向量\|Missing rows only\|never recomputed\|only fills rows without" -- docs` 逐处核说法是否要随动；`cargo test -p lingtai-cli` 里有读文档的守卫时一并跑。
- [ ] **Step 3: Commit**（`docs: 向量带内容哈希——存储形态、条件落库、回填掉队重算与升级须知（两语）`）

---

### Task 5: 门、变异核验、审查与收口

- [ ] 受影响 crate 的全部测试目标：`cargo test -p lingtai-store -p lingtai-search -p lingtai-memory -p lingtai-graph -p lingtai-mcp --all-targets`；fmt；clippy（`--workspace --all-targets -- -D warnings`）。
- [ ] 整分支终审（opus；range `51b8e08f..HEAD`）→ 修复波次 → 必要时定向复审。
- [ ] 变异核验（在批次工作树里做；预期表起跑前落盘 `/tmp/lt-n19-ctrl/mut/plan-<尖端>.md`）：MA SQLite 去掉落库比对；MB PG 去掉落库比对（只动 PG 侧，证矩阵的 PG 臂）；MC 掉队扫描不比对（恒空）；MD 把无哈希行当成掉队；ME 无条件写不清哈希；MF PG 哈希算式走样（去掉 `chr(10) || chr(10)` 或 `coalesce`）；MG 行不在时照写。
- [ ] 全量门 `scripts/test-all.sh`（分支尖端一遍；起跑前核容器与负载）并重校 `docs/testing.md` §3.1 的计数。
- [ ] accept-m3（存储后端变了）。
- [ ] 收口：规格 §六 / §七、状态头、规格索引行、milestones；账本；记忆；停在合并确认点。
