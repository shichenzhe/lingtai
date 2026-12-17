# 批 L：置顶记忆档 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给记忆加逐条可置顶的常驻档：人置顶的 active 记忆在会话启动时全文注入（带预算），置顶只认人的显式动作，dream 不自动归档置顶行，对置顶行的提案不自动应用。

**Architecture:** `memories.pinned` 一等布尔列（`NewMemory.pinned: Option<bool>` 两态：`None` = 插入取 false、更新保留现值），经版本快照、导出、列表过滤贯通到 REST DTO；CLI `memory pin / unpin / pinned` 走 `RestBackend` 固有方法；会话启动 hook 多一段置顶注入；治理与 dream 各加窄豁免。WebUI 开关拆批 N。

**Tech Stack:** Rust workspace（rusqlite / sqlx / axum / clap / rmcp），bash hook，cargo test。

**Spec:** `docs/archive/specs/2026-12-16-bench-l-pinned-tier.md`（规则与裁定的权威；计划是它的论证。行号写计划时对批 K 尖端 `58674342`；2026-12-17 分支变基到批 K 最终尖端 `ed9add17` 后复核过——批 K 后续提交只动到本计划引用的两个代码文件：`crates/lingtai-server/src/api/memories.rs` 在 755 行之后下移（Task 2 的 `694-917` 现为 `694-919`），`crates/lingtai-cli/src/cli/commands/install_tests.rs` 的 755 行之后多了 71 行（本计划引用的 491-549 在它之前，不变）；其余引用的代码文件没变。）

> 顺延说明（2026-12-17，与 main 对齐，合并提交 `dd3eb33f`）：main 先合入交接单团队池批，占了 SQLite v29 / PG v30——本计划 Task 1–4 正文与代码块里的 v29 / v30 / V30、`migrate_v29` / `MIGRATE_V30`、版本常量「28 → 29 / 29 → 30」是落地当时的号，落地代码已在合并提交里顺延为 v30 / v31、`migrate_v30` / `MIGRATE_V31`、「29 → 30 / 30 → 31」；Task 8 起的正文按顺延后的号。

## Global Constraints

- 工作目录 `/private/tmp/lt-bench-l-wt`（分支 `bench-l-pinned-tier`）；所有 cargo 命令带 `CARGO_TARGET_DIR=/private/tmp/lt-bench-l-target`。下文命令一律先 `cd /private/tmp/lt-bench-l-wt && export CARGO_TARGET_DIR=/private/tmp/lt-bench-l-target`。
- git 一律 `git -C /private/tmp/lt-bench-l-wt …`，不设 `GIT_DIR`；每次提交后核对分支与 `git status` 干净。
- 与用户交流、注释、提交信息用中文；代码标识符保持原文。
- 新写的 rustdoc 注释不超过 3 行；注释里不写批次名、裁定编号、spec 文件名（规则细节进 docs，代码留一句话）。
- 不改 `static/`、配置键、`integrations/claude-code/CLAUDE-memory.md`、`scripts/accept-m3.sh`；MCP 的 `memory_add` / `memory_edit` / `memory_deprecate` **不加入参**；检索排序不看 `pinned`。
- 双后端等价铁则：同一行为在 SQLite 与 PG 上逐测试等价；契约新增参数不写缺省实现（编译期强制两形态覆盖）。
- 非置顶行为零漂移：`pinned` 为 false 的行，一切读写、导出与会话启动输出与改动前逐字节相同；唯一的加法是 DTO 多一个 `"pinned": false` 键。
- 机械涟漪规则：编译器指到的字面量构造点，`NewMemory { … }` 补 `pinned: None`，`Memory { … }` 与 `MemoryDto { … }` 补 `pinned: false`；只有任务文本点名的地方才写别的值。
- 生产文件 < 2000 行；对外 pub trait ≤ 20 方法（`MemoryBackend` 维持 17 个方法）。
- `args.rs` 的测试模块开工前已拆到 `args_tests.rs`（`#[cfg(test)] #[path = "args_tests.rs"] mod tests;`，仿 `flush.rs`；拆后 809 + 1150 行，是开工前的独立提交，不属于任何任务）——加上本批的三个动词后它才不会撞 2000 行上限；Task 6 新加的参数用例写在 `args_tests.rs`。
- 面向人的运行时文案双语（`locales/cli.yml` + 键数守卫随动）；hook 面向模型的渲染文本照 `render_profiles` 先例用代码里的中文字面量。
- 每个任务结束跑 `cargo clippy -p <crate> --all-targets -- -D warnings`（Task 1 另跑 `--workspace`）与 `cargo fmt --all -- --check`。
- 不要跑 `scripts/test-all.sh`（全量门统一在 Task 9 排队跑）；不要并行跑多个全量。

---

## 文件结构

| 文件 | 职责 | 动它的任务 |
|---|---|---|
| `crates/lingtai-types/src/model.rs` | `Memory.pinned`、`NewMemory.pinned` | 1 |
| `crates/lingtai-store/src/sqlite/{mod,migrations,memories,backend_bridge}.rs`、`sqlite/tests/*`、`pg/{mod,migrations,memories,backend_bridge}.rs`、`dual_tests/{pinned,occurred_at,migrations,mod}.rs` | 两后端的列、迁移、快照、过滤 | 1、2 |
| `crates/lingtai-store/src/{query_ir,export}.rs`、`backend/trait_def.rs` | 列表过滤 IR 与契约；导出 | 2、5 |
| `crates/lingtai-mcp/src/{lib,direct,rest,lib_tests}.rs` | DTO、`to_dto`、固有方法、工具说明 | 2、3、4、6 |
| `crates/lingtai-server/src/api/{memories,mod,users}.rs` 及 `tests/` | PATCH、列表参数、upsert、用户导出 | 2、3、5 |
| `crates/lingtai-memory/src/proposal_review.rs`、`crates/lingtai-dream/src/{merge,cross_check,upgrade,profile}.rs` 及测试 | 治理豁免、dream 豁免 | 4 |
| `crates/lingtai-cli/src/cli/{args,args_tests,main,i18n}.rs`、`commands/memories/{mod,pinned,pin}.rs`、`commands/memories/import_mem/*`、`locales/cli.yml` | 三个动词、导入往返 | 5、6 |
| `integrations/claude-code/hooks/session-start.sh`、`crates/lingtai-cli/src/cli/commands/install_tests.rs` | 置顶段 | 7 |
| `docs/*.md`（两语）、`README.md` | 记档 | 8（按与 main 对齐后的落地事实写定——14 个文档文件；testing / milestones / specs README 归 Task 10 与合并时） |

---

### Task 1: 类型与存储底座

**Files:**
- Modify: `crates/lingtai-types/src/model.rs`（`Memory` 89-118、`NewMemory` 121-145、`Default` 147-164）
- Modify: `crates/lingtai-store/src/sqlite/mod.rs:32-40`、`sqlite/migrations.rs`（DDL 12-29、`migrate_v28` 661-667、新库序列 811、自愈 1026-1032）
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`（`update_memory` 68-117、rollback 490-508、`MEMORY_COLS` 818-820、`insert_memory_row` 885-932、`memory_snapshot_json` 985-1002、`SnapshotRow` 1006-1020、`parse_snapshot_full` 1029-1080、`row_to_memory` 1083-1110）
- Modify: `crates/lingtai-store/src/pg/mod.rs:89-92`、`pg/migrations.rs`（`MIGRATE_V1` 的 memories 表 8-25、`MIGRATE_V29` 550-554、基线登记 663、自愈 1352-1376）
- Modify: `crates/lingtai-store/src/pg/memories.rs`（`add_memory` 7-56、`update_memory` 140-223、rollback 466-500、`MEMORY_COLS` 988-990、`insert_memory_tx` 1033-1084、`row_to_memory` 1205-1260）
- Create: `crates/lingtai-store/src/dual_tests/pinned.rs`；Modify: `dual_tests/mod.rs`、`dual_tests/occurred_at.rs:234-235`、`sqlite/tests/schema_status.rs`（探针清单 105-110、`parse_snapshot_full_roundtrips_thirteen_keys` 458-504）
- Modify（机械涟漪）: `crates/` 下编译器指到的全部 `NewMemory {` / `Memory {` 字面量构造点

**Interfaces:**
- Produces: `Memory.pinned: bool`；`NewMemory.pinned: Option<bool>`（`Default` 给 `None`；插入 `None` → false，更新 `None` → 保留现值）；SQLite schema 29、PG schema 30；版本快照第 14 键 `pinned`。Task 2 起全仓都靠这两个字段。

- [ ] **Step 1: 写双后端用例（先失败）**

新建 `crates/lingtai-store/src/dual_tests/pinned.rs`：

```rust
//! 置顶位（`memories.pinned`）的双后端等价矩阵：插入缺省、更新两态、
//! 定点状态变更不冲位、快照第 14 键与回滚、PG 结构自愈。

use super::harness::*;
use lingtai_types::model::MemoryStatus;
use sqlx::Row;

/// 插入缺省不置顶；`update_memory` 传 `None` 保留现值、传 `Some` 置值。
#[tokio::test]
async fn pinned_insert_default_and_update_two_states() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("置顶前的正文")).await.unwrap();
        assert!(!m.pinned, "[{name}] 插入缺省不置顶");

        let v2 = nm("只改正文，置顶位不传");
        let m2 = b
            .update_memory(&m.id, &v2, "human:hjx", "edit")
            .await
            .unwrap();
        assert!(!m2.pinned, "[{name}] None 不无中生有");

        let mut v3 = nm("置顶后的正文");
        v3.pinned = Some(true);
        let m3 = b
            .update_memory(&m.id, &v3, "human:hjx", "pin")
            .await
            .unwrap();
        assert!(m3.pinned, "[{name}] Some(true) 置顶");

        let v4 = nm("置顶行上只改正文");
        let m4 = b
            .update_memory(&m.id, &v4, "human:hjx", "edit")
            .await
            .unwrap();
        assert!(m4.pinned, "[{name}] 改正文不动置顶位");

        let mut v5 = nm("取消置顶后的正文");
        v5.pinned = Some(false);
        let m5 = b
            .update_memory(&m.id, &v5, "human:hjx", "unpin")
            .await
            .unwrap();
        assert!(!m5.pinned, "[{name}] Some(false) 取消置顶");
    }
}

/// 显式置顶的新行落库即置顶；`set_status` 只动状态列，置顶位原样。
#[tokio::test]
async fn pinned_survives_status_changes() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut v = nm("带置顶写入的新行");
        v.pinned = Some(true);
        v.status = MemoryStatus::Active;
        let m = b.add_memory(&v).await.unwrap();
        assert!(m.pinned, "[{name}] 插入时置顶");

        b.set_status(&m.id, MemoryStatus::Conflict, "dream", "test")
            .await
            .unwrap();
        let got = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert!(got.pinned, "[{name}] 置 conflict 不冲置顶位");

        b.set_status(&m.id, MemoryStatus::Active, "human:hjx", "test")
            .await
            .unwrap();
        let got = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(got.status, MemoryStatus::Active, "[{name}] 恢复 active");
        assert!(got.pinned, "[{name}] 恢复 active 后置顶位还在");
    }
}

/// 版本快照第 14 键 `pinned`：as-of 取快照里的值；回滚按快照还原。
#[tokio::test]
async fn pinned_snapshot_rollback_and_as_of() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("第一版正文：未置顶")).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let mut v2 = nm("第二版正文：置顶");
        v2.pinned = Some(true);
        b.update_memory(&m.id, &v2, "human:hjx", "pin")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let mut v3 = nm("第三版正文：取消置顶");
        v3.pinned = Some(false);
        b.update_memory(&m.id, &v3, "human:hjx", "unpin")
            .await
            .unwrap();

        let vers = b.list_versions(&m.id).await.unwrap();
        assert_eq!(vers.len(), 2, "[{name}] 两次更新两条快照");
        let snap2: serde_json::Value = serde_json::from_str(&vers[1].4).unwrap();
        assert_eq!(snap2.as_object().unwrap().len(), 14, "[{name}] 快照 14 键");
        assert_eq!(snap2["pinned"], true, "[{name}] 第 14 键是置顶位");

        let at = |i: usize| {
            chrono::DateTime::parse_from_rfc3339(&vers[i].3)
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        let before = |t: chrono::DateTime<chrono::Utc>| {
            (t - chrono::TimeDelta::milliseconds(1))
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        let (got, _) = b
            .get_memory_as_of(&m.id, &before(at(0)))
            .await
            .unwrap()
            .unwrap();
        assert!(!got.pinned, "[{name}] 第一版快照之前：未置顶");
        let (got, _) = b
            .get_memory_as_of(&m.id, &before(at(1)))
            .await
            .unwrap()
            .unwrap();
        assert!(got.pinned, "[{name}] 第二版快照之前：已置顶");

        let restored = b.rollback_memory(&m.id, 1, "human:hjx").await.unwrap();
        assert!(!restored.pinned, "[{name}] 回滚到第 1 版：未置顶");
        let restored = b.rollback_memory(&m.id, 2, "human:hjx").await.unwrap();
        assert!(restored.pinned, "[{name}] 回滚到第 2 版：置顶还原");
    }
}

/// v30 结构自愈（PG 臂）：版本账已记 30 但 `memories.pinned` 被 DROP
/// → 重连探针重放补列；版本账不动，存量行取缺省 false。
#[tokio::test]
async fn pg_pinned_v30_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v30 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        let mut v = nm("自愈前写入的置顶行");
        v.pinned = Some(true);
        s.add_memory(&v).await.unwrap();
        sqlx::query("ALTER TABLE memories DROP COLUMN pinned")
            .execute(&s.pool)
            .await
            .unwrap();
    }
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v30 残态库重连应走探针自愈而非报错");
    let healed: bool = sqlx::query_scalar("SELECT pinned FROM memories")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    assert!(!healed, "补列取缺省：旧行不被回填");
    let ver_row = sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    assert_eq!(
        ver_row.try_get::<i64, _>(0).unwrap(),
        PG_SCHEMA_VERSION,
        "自愈不动版本账（max）"
    );
    assert_eq!(ver_row.try_get::<i64, _>(1).unwrap(), 1, "自愈不重复记账");
    drop(s2);
}
```

`PG_GUARD`、`PgStore`、`Bm25Backend`、`PG_SCHEMA_VERSION` 不在 `harness` 的再导出里，在文件头部 `use` 段的 `use super::harness::*;` 之后加一行（`sqlx::Row` 代码块里已经带上——自愈用例的 `try_get` 要它在域内）：

```rust
use crate::pg::{Bm25Backend, PG_GUARD, PG_SCHEMA_VERSION, PgStore};
```

并在 `crates/lingtai-store/src/dual_tests/mod.rs` 的 `mod pg_connect;` 之后加一行 `mod pinned;`。

- [ ] **Step 2: 跑新用例，确认失败**

Run: `cargo test -p lingtai-store --lib pinned_`
Expected: 编译失败，`error[E0609]: no field `pinned``（`NewMemory` / `Memory` 还没有这个字段）。

- [ ] **Step 3: 类型模型加字段**

`crates/lingtai-types/src/model.rs`——`Memory` 的 `occurred_at` 字段之后：

```rust
    /// 置顶位：人显式置顶的常驻记忆——会话启动全文注入；dream 不自动
    /// 归档，对它的提案不自动应用。
    pub pinned: bool,
```

`NewMemory` 的 `occurred_at` 字段之后：

```rust
    /// 置顶位。`Some` = 显式置值；`None` = 缺省——插入取 false、更新保留
    /// 现值（整行覆盖的调用点因此不会冲掉置顶）。
    pub pinned: Option<bool>,
```

`impl Default for NewMemory` 的 `occurred_at: None,` 之后加 `pinned: None,`。

- [ ] **Step 4: SQLite 迁移与版本**

`crates/lingtai-store/src/sqlite/migrations.rs`：

1. DDL 常量里 memories 表的最后一列由 `  occurred_at TEXT` 改为两行：

```sql
  occurred_at TEXT,
  pinned INTEGER NOT NULL DEFAULT 0
```

2. `migrate_v28` 函数之后加：

```rust
/// v29 迁移（与 PG `MIGRATE_V30` 语义等价）：memories 加 `pinned INTEGER NOT NULL
/// DEFAULT 0`——置顶位。`column_exists` 守卫幂等：新库建表已含该列，空转；
/// 纯加列，存量行取缺省 0。
fn migrate_v29(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "memories", "pinned")? {
        conn.execute(
            "ALTER TABLE memories ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .context("add memories.pinned (v29)")?;
    }
    Ok(())
}
```

3. 新库序列里 `migrate_v28(&conn).context("migrate to v28 (memories.occurred_at)")?;` 之后加：

```rust
            migrate_v29(&conn).context("migrate to v29 (memories.pinned)")?;
```

4. 自愈段里 `migrate_v28(&conn).context("self-heal v28 (memories.occurred_at)")?;` 所在的 `if` 块之后加：

```rust
            if !column_exists(&conn, "memories", "pinned")? {
                tracing::info!(
                    "memories.pinned 列缺失(user_version=29 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v29(&conn).context("self-heal v29 (memories.pinned)")?;
            }
```

`crates/lingtai-store/src/sqlite/mod.rs`：版本注释的末尾 `v28 = memories 业务发生时间列（PG 侧同语义落 29）。` 改为 `v28 = memories 业务发生时间列（PG 侧同语义落 29）、v29 = memories 置顶位列（PG 侧同语义落 30）。`；常量改 `pub const SQLITE_SCHEMA_VERSION: i64 = 29;`。

- [ ] **Step 5: PG 迁移与版本**

`crates/lingtai-store/src/pg/migrations.rs`：

1. `MIGRATE_V1` 的 memories 表最后两行由

```sql
      fired_at TIMESTAMPTZ,
      occurred_at TIMESTAMPTZ
```

   改为

```sql
      fired_at TIMESTAMPTZ,
      occurred_at TIMESTAMPTZ,
      pinned BOOLEAN NOT NULL DEFAULT FALSE
```

2. `MIGRATE_V29` 常量之后加：

```rust
/// v30（与 SQLite `migrate_v29` 语义等价）：memories 加 `pinned BOOLEAN NOT NULL
/// DEFAULT FALSE`——置顶位。幂等（`ADD COLUMN IF NOT EXISTS`）、纯加列零回填，
/// 存量行取缺省 FALSE；自愈列探针重放见 [`migrate`]。
const MIGRATE_V30: &[&str] =
    &["ALTER TABLE memories ADD COLUMN IF NOT EXISTS pinned BOOLEAN NOT NULL DEFAULT FALSE"];
```

3. 基线登记里 `baseline.extend(collect(MIGRATE_V29)); // memories.occurred_at` 之后加：

```rust
    baseline.extend(collect(MIGRATE_V30)); // memories.pinned
```

4. 自愈段里 v29 自愈的 `if current >= 29 { … }` 块之后加：

```rust
        // v30 自愈：已记账但 memories.pinned 缺列（DBA DROP COLUMN 残态）
        // → 重放 MIGRATE_V30 补列（语句幂等，探针只驱动日志）；补列取缺省
        // FALSE。纯结构自愈，行数据不动。
        if current >= 30 {
            let has_pinned: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM pg_attribute
                   WHERE attrelid = to_regclass('memories') AND attname = 'pinned')",
            )
            .fetch_one(pool)
            .await
            .context("check memories.pinned presence")?;
            if !has_pinned {
                tracing::info!(
                    "memories.pinned 列缺失（schema_migrations 已记 v30）：\
                     自愈补列，行数据不动"
                );
                for stmt in MIGRATE_V30 {
                    sqlx::query(stmt)
                        .execute(pool)
                        .await
                        .context("self-heal memories.pinned (v30)")?;
                }
            }
        }
```

`crates/lingtai-store/src/pg/mod.rs`：版本注释的末尾 `v29 = memories 业务发生时间列（与 SQLite `migrate_v28` 语义等价）。` 改为 `v29 = memories 业务发生时间列（与 SQLite `migrate_v28` 语义等价）、v30 = memories 置顶位列（与 SQLite `migrate_v29` 语义等价）。`；常量改 `pub const PG_SCHEMA_VERSION: i64 = 30;`。

- [ ] **Step 6: SQLite 读写、快照与回滚**

`crates/lingtai-store/src/sqlite/memories.rs`，八处：

1. `update_memory` 的 doc 行 `    /// occurred_at：None = 保留库内现值（COALESCE），Some = 设值。` 改为 `    /// occurred_at / pinned：None = 保留库内现值（COALESCE），Some = 设值。`；SQL 的两行

```rust
             trigger_at = ?11, fired_at = ?12, occurred_at = COALESCE(?14, occurred_at) \
             WHERE id = ?13 AND NOT (status = 'archived' AND ?6 != 'archived')",
```

   改为

```rust
             trigger_at = ?11, fired_at = ?12, occurred_at = COALESCE(?14, occurred_at), \
             pinned = COALESCE(?15, pinned) \
             WHERE id = ?13 AND NOT (status = 'archived' AND ?6 != 'archived')",
```

   `params!` 里 `                m.occurred_at` 之后加 `,` 并另起一行 `                m.pinned`。

2. rollback 的 SQL 两行

```rust
             occurred_at = COALESCE(?12, occurred_at) WHERE id = ?11",
```

   改为

```rust
             occurred_at = COALESCE(?12, occurred_at), pinned = COALESCE(?13, pinned) \
             WHERE id = ?11",
```

   `params!` 里 `                s.occurred_at` 之后加 `,` 并另起一行 `                s.pinned`。

3. `MEMORY_COLS` 的 `trigger_at, fired_at, occurred_at";` 改为 `trigger_at, fired_at, occurred_at, pinned";`。

4. `insert_memory_row`：

```rust
        "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
         sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, \
         fired_at, occurred_at, pinned)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12, ?13, ?14, ?15, ?16)",
```

   `let occurred_at = …;` 之后加 `let pinned = m.pinned.unwrap_or(false);`；`params!` 里 `            occurred_at` 之后加 `,` 并另起一行 `            pinned`；返回的 `Memory { … occurred_at, }` 的 `occurred_at,` 之后加一行 `pinned,`。

5. `memory_snapshot_json` 的 `        "occurred_at": m.occurred_at,` 之后加 `        "pinned": m.pinned,`。

6. `SnapshotRow` 的 `occurred_at` 字段之后加：

```rust
    /// 置顶位：缺键（置顶列落地前的旧 13 键快照）→ None = 回滚保留现值。
    #[serde(default)]
    pub(crate) pinned: Option<bool>,
```

7. `parse_snapshot_full` 的 `occurred_at: v\n            .get("occurred_at")\n            .and_then(serde_json::Value::as_str)\n            .unwrap_or(created_at.as_str())\n            .to_string(),` 之后加：

```rust
        // 缺键（置顶列落地前的旧 13 键快照）= 当时没有置顶
        pinned: v
            .get("pinned")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
```

   同函数里注释 `// 快照 JSON 携 13 键（expires_at/trigger_at/fired_at 不随快照` 的 `13 键` 改 `14 键`；函数上方文档的 `只取 10 字段` 改 `只取 11 字段`、`as-of 需 13 键全行` 改 `as-of 需 14 键全行`。

8. `row_to_memory` 的 `occurred_at: r.get::<_, Option<String>>(15)?.unwrap_or(created_at),` 之后加 `pinned: r.get(16)?,`。

- [ ] **Step 7: PG 读写、回滚与行转换**

`crates/lingtai-store/src/pg/memories.rs`：

1. `add_memory` 与 `insert_memory_tx` 两处 INSERT（两处语句逐字相同）：`fired_at, occurred_at)` 改为 `fired_at, occurred_at, pinned)`，`VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULL, $12, $13, $14, $15)` 改为末尾多一个占位 `…, $14, $15, $16)`；两处的 `.bind(occurred_dt(m, now))` 之后各加一行 `.bind(m.pinned.unwrap_or(false))`（缩进随所在函数：`add_memory` 是 8 空格，`insert_memory_tx` 是 4 空格）。
2. `update_memory` 的 SQL

```rust
             occurred_at = COALESCE($14::timestamptz, occurred_at) \
```

   改为

```rust
             occurred_at = COALESCE($14::timestamptz, occurred_at), \
             pinned = COALESCE($15::boolean, pinned) \
```

   发生时间那个 `.bind(…)` 块之后加：

```rust
        // pinned：None（NULL）= 保留现值，Some = 置值
        .bind(m.pinned)
```

3. rollback 的 `occurred_at = COALESCE($12::timestamptz, occurred_at) \` 改为 `occurred_at = COALESCE($12::timestamptz, occurred_at), \` 加一行 `             pinned = COALESCE($13::boolean, pinned) \`；发生时间那个 `.bind(…)` 块之后加 `.bind(s.pinned)`。

4. `MEMORY_COLS` 的 `trigger_at, fired_at, occurred_at";` 改为 `trigger_at, fired_at, occurred_at, pinned";`；上方注释 `/// `trigger_at`/`fired_at`、v29 起 `occurred_at` 列尾——所有 memories` 改为 `/// `trigger_at`/`fired_at`、v29 起 `occurred_at`、v30 起 `pinned` 列尾——所有 memories`。

5. `row_to_memory` 的 `occurred_at` 字段（`            .unwrap_or(created_at),` 结尾）之后加：

```rust
        pinned: r
            .try_get::<bool, _>("pinned")
            .context("decode memories.pinned")?,
```

- [ ] **Step 8: 全仓字面量构造点补字段**

Run: `cargo check --workspace --all-targets --message-format=short 2>&1 | grep -E 'error' | head -60`
Expected: 一批 `E0063: missing field 'pinned'`（偶有 E0609）。按机械涟漪规则逐点补：`NewMemory {` 里补一行 `pinned: None,`，`Memory {` 里补一行 `pinned: false,`，位置在各字面量的最后一个字段之后（已经用 `..Default::default()` 收尾的不用动）。`MemoryDto` 在本任务还没加字段，出现相关报错说明补错了地方。反复跑到 `cargo check --workspace --all-targets` 无错。

- [ ] **Step 9: 跑本任务的用例**

Run: `cargo test -p lingtai-store --lib pinned_ && cargo test -p lingtai-types`
Expected: `pinned_insert_default_and_update_two_states`、`pinned_survives_status_changes`、`pinned_snapshot_rollback_and_as_of` 各 ok（SQLite 臂恒跑；PG 臂在设了 `LINGTAI_TEST_PG_DSN` 时跑，未设时打印 skip-warn）；`pg_pinned_v30_self_heal` 同理；`lingtai-types` 全绿。

- [ ] **Step 10: 既有「13 键」断言随动**

`crates/lingtai-store/src/dual_tests/occurred_at.rs`：

```rust
        assert_eq!(obj.len(), 13, "[{name}] 快照 13 键：{obj:?}");
        assert_eq!(snap["occurred_at"], EARLY, "[{name}] 快照携第 13 键");
```

改为

```rust
        assert_eq!(obj.len(), 14, "[{name}] 快照 14 键：{obj:?}");
        assert_eq!(snap["occurred_at"], EARLY, "[{name}] 快照携发生时间键");
```

`crates/lingtai-store/src/sqlite/tests/schema_status.rs`：

1. 探针清单里 `            "SELECT occurred_at FROM memories LIMIT 0",` 之后加 `            "SELECT pinned FROM memories LIMIT 0",`。
2. `/// `parse_snapshot_full`：`memory_snapshot_json` 产出的 13 键` 改 `…产出的 14 键`；`fn parse_snapshot_full_roundtrips_thirteen_keys() {` 改 `fn parse_snapshot_full_roundtrips_fourteen_keys() {`；字面量里 `        occurred_at: "2024-03-12T01:00:00.000000000Z".into(),` 之后加 `        pinned: true,`；`    assert_eq!(got, m, "13 键全行往返");` 改 `    assert_eq!(got, m, "14 键全行往返");`。
3. 在 `    assert!(row.occurred_at.is_none(), "缺键 → None");` 之后加：

```rust

    // 旧 13 键快照（置顶列落地前的版本链行）：缺键 = 当时没有置顶；
    // rollback 解析形状对缺键给 None（= 保留库内现值）
    let mut legacy_pinned = v.as_object().unwrap().clone();
    legacy_pinned.remove("pinned");
    let legacy_pinned_raw = serde_json::to_string(&legacy_pinned).unwrap();
    let got = parse_snapshot_full(&legacy_pinned_raw).unwrap();
    assert!(!got.pinned, "缺键 = 当时没有置顶");
    let row: SnapshotRow = serde_json::from_str(&legacy_pinned_raw).unwrap();
    assert!(row.pinned.is_none(), "缺键 → None");
```

Run: `cargo test -p lingtai-store && cargo test -p lingtai-memory -p lingtai-dream -p lingtai-mcp -p lingtai-search -p lingtai-graph`
Expected: 全绿（PG 用例未设 DSN 时 skip-warn）。既有用例若有因「快照键数 / 列清单 / schema 版本」而红的，按本任务的口径改断言并在报告里列出。

- [ ] **Step 11: lint、格式与提交**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt status --short
git -C /private/tmp/lt-bench-l-wt add -A
git -C /private/tmp/lt-bench-l-wt commit -m "feat(store): memories 加置顶位列 pinned——SQLite v29 / PG v30 迁移、更新两态与版本快照第 14 键；全仓构造点随类型补字段"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。

---

### Task 2: 列表过滤与读出面

**Files:**
- Modify: `crates/lingtai-store/src/query_ir.rs`（`MemQuery` 153-171、`build_memories_where` 的 status 块 211-216、文件内 tests 模块）、`backend/trait_def.rs:104-139`
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`（`mem_where_clause` 824-863、`list_memories_ranged` 243 起、`count_memories_ranged` 302 起、`mem_where_clause` 的另两个调用点 347 与 374）、`sqlite/backend_bridge.rs:110-146,903-940`
- Modify: `crates/lingtai-store/src/pg/memories.rs`（`pg_where_clause` 1136 起、list 299 起、count 335 起、另两个调用点 382 与 907、954）、`pg/backend_bridge.rs:66-85,648-670`
- Modify: `crates/lingtai-store/src/views.rs:189-245`；`crates/` 下 `list_memories_ranged(` 与 `count_memories_ranged(` 的全部调用点（现有 65 + 13 处，多数在测试里）
- Modify: `crates/lingtai-server/src/api/memories.rs:694-919`、`api/mod.rs`（`to_dto` 656-679）
- Modify: `crates/lingtai-mcp/src/lib.rs:61-110`、`direct.rs:317-340`、`lib_tests.rs:213-219`
- Modify: `crates/lingtai-store/src/dual_tests/pinned.rs`
- Create: `crates/lingtai-server/tests/pinned.rs`
- Modify（机械涟漪）: `crates/` 下编译器指到的全部 `MemoryDto {` 字面量构造点

**Interfaces:**
- Consumes: Task 1 的 `Memory.pinned`
- Produces: `MemQuery.pinned: Option<bool>`；`StoreBackend::list_memories_ranged` 与 `count_memories_ranged` 各在 `exclude_expired` 之后多一个 `pinned: Option<bool>`（全部调用点在该位补 `None`）；`GET /api/memories?pinned=true|false`；`MemoryDto.pinned: bool`（恒序列化）。Task 3 的 PATCH、Task 6 的 `pinned_fetch` 与 `profile_fetch` 的排除参数都靠这三样。

- [ ] **Step 1: 写用例（先失败）**

`crates/lingtai-store/src/query_ir.rs` 的 tests 模块末尾加：

```rust
    /// pinned 等值（在场才有子句）：排在 status 之后；值是布尔不是用户
    /// 文本，走方言真假字面、不占绑定。
    #[test]
    fn where_pinned_clause_after_status() {
        let active = MemoryStatus::Active;
        for p in [true, false] {
            let q = MemQuery {
                types: None,
                not_types: None,
                status: Some(&active),
                scopes: None,
                not_scopes: None,
                tags: None,
                source_prefix: None,
                view: None,
                range: None,
                exclude_expired: false,
                pinned: Some(p),
            };
            let (frag, binds) = build_memories_where(&q, &SqliteDialect);
            let lit = i32::from(p);
            assert_eq!(frag, format!(" WHERE status = ?1 AND pinned = {lit}"));
            assert_eq!(kinds(&binds), ["text"]);
            let (frag, binds) = build_memories_where(&q, &PgDialect);
            assert_eq!(frag, format!(" WHERE status = $1::text AND pinned = {p}"));
            assert_eq!(kinds(&binds), ["text"]);
        }
    }
```

`crates/lingtai-store/src/dual_tests/pinned.rs` 末尾加（文件头部再导出行之后已有 `use crate::pg::{…}`，另加一行 `use crate::backend::MemoryOrder;`）：

```rust
/// 列表与计数认 `pinned` 谓词，与 status 过滤叠加；缺省不过滤。
#[tokio::test]
async fn pinned_filter_in_list_and_count() {
    let h = harness().await;
    for (name, b) in &h.cases {
        for (body, pinned) in [("置顶甲", true), ("置顶乙", true), ("未置顶", false)] {
            let mut v = nm(body);
            v.pinned = Some(pinned);
            v.status = MemoryStatus::Active;
            b.add_memory(&v).await.unwrap();
        }
        let mut pending = nm("待审的置顶行");
        pending.pinned = Some(true);
        b.add_memory(&pending).await.unwrap();

        let active = MemoryStatus::Active;
        let listed = b
            .list_memories_ranged(
                None,
                Some(&active),
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                Some(true),
                MemoryOrder::CreatedAtAsc,
                10,
                0,
            )
            .await
            .unwrap();
        let mut bodies: Vec<&str> = listed.iter().map(|m| m.body.as_str()).collect();
        bodies.sort_unstable();
        assert_eq!(
            bodies,
            ["置顶乙", "置顶甲"],
            "[{name}] 置顶且 active 的两条"
        );
        assert_eq!(
            b.count_memories_ranged(
                None,
                Some(&active),
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                Some(true),
                None
            )
            .await
            .unwrap(),
            2,
            "[{name}] 计数同栈"
        );
        let unpinned = b
            .list_memories_ranged(
                None,
                Some(&active),
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                Some(false),
                MemoryOrder::CreatedAtAsc,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(unpinned.len(), 1, "[{name}] pinned=false 取另一边");
        let all = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                None,
                MemoryOrder::CreatedAtAsc,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(all.len(), 4, "[{name}] 缺省不过滤");
    }
}
```

`crates/lingtai-mcp/src/lib_tests.rs` 的 `memory_dto_occurred_at_key_always_serialized` 之后加：

```rust
    /// 读键恒在：缺 `pinned` 的旧版 wire 可反序列化（回 false），序列化恒带该键。
    #[test]
    fn memory_dto_pinned_key_always_serialized() {
        let raw = r#"{"id":"01","type":"semantic","scope":"personal:hjx","title":null,"body":"b","confidence":0.5,"status":"active","tags":[],"sources":[],"modified_at":"t","occurred_at":"t"}"#;
        let dto: MemoryDto = serde_json::from_str(raw).unwrap();
        assert!(!dto.pinned, "旧版 wire（无该键）回 false");
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["pinned"], false, "序列化恒带键");
    }
```

新建 `crates/lingtai-server/tests/pinned.rs`：

```rust
//! REST 面置顶位端到端：列表 `pinned=` 过滤（与 status 叠加、非布尔值 400、与
//! `source` 不同现）、DTO 恒带 `pinned` 键。

mod common;

use common::DataDir;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

/// 无鉴权态 AppState（occurred_at.rs 同款）。
fn state_with(dir: &Path) -> (Arc<Lingtai>, axum::Router) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    let st = AppState {
        system_config: Default::default(),
        lt: lt.clone(),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    (lt, build_router(st))
}

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<String>,
) -> (StatusCode, serde_json::Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    let resp = app
        .clone()
        .oneshot(b.body(Body::from(body.unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::String(
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    };
    (status, v)
}

/// 直落一条 active 行（REST save 落 pending，不进缺省列表的 active 过滤）。
/// episodic 不受 semantic/procedural 的正文 ≥ 10 字符约束（种子短正文）。
async fn seed(lt: &Lingtai, body: &str, pinned: bool) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: None,
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: Some(pinned),
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn list_filters_by_pinned() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    seed(&lt, "置顶甲", true).await;
    seed(&lt, "置顶乙", true).await;
    seed(&lt, "未置顶", false).await;

    let (status, v) = req(
        &app,
        "GET",
        "/api/memories?pinned=true&status=active&order=created_at_asc",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let mut bodies: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["body"].as_str().unwrap())
        .collect();
    bodies.sort_unstable();
    assert_eq!(bodies, ["置顶乙", "置顶甲"], "只回置顶且 active 的两条");

    let (status, v) = req(&app, "GET", "/api/memories?pinned=false", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 1, "pinned=false 取另一边：{v}");

    let (status, v) = req(&app, "GET", "/api/memories", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v.as_array().unwrap().len(), 3, "缺省不过滤");
    let mut flags: Vec<bool> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["pinned"].as_bool().expect("DTO 恒带布尔 pinned 键"))
        .collect();
    flags.sort_unstable();
    assert_eq!(flags, [false, true, true], "DTO 恒带 pinned 键：{v}");

    let (status, _) = req(&app, "GET", "/api/memories?pinned=maybe", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "非布尔值 400");

    let (status, _) = req(&app, "GET", "/api/memories?source=lt:t:x&pinned=true", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "与 source 不同现");
}
```

- [ ] **Step 2: 跑新用例，确认失败**

Run: `cargo test -p lingtai-store --lib pinned_`
Expected: 编译失败，`error[E0560]: struct `MemQuery` has no field named `pinned``（连带 `list_memories_ranged` 实参个数不符的 E0060）。

- [ ] **Step 3: 过滤 IR 加谓词**

`crates/lingtai-store/src/query_ir.rs`：

1. `MemQuery` 的 `    pub exclude_expired: bool,` 之后加：

```rust
    /// 置顶等值过滤（REST `pinned=` 面）：None = 不过滤。
    pub pinned: Option<bool>,
```

2. `build_memories_where` 上方文档里 `/// NOT IN → status → scope 段 OR（substr 前缀）→ TTL → not_scope 否定` 改为 `/// NOT IN → status → pinned → scope 段 OR（substr 前缀）→ TTL → not_scope 否定`。
3. status 块（`binds.push(BoundArg::Text(s.as_str().to_string()));\n    }`）之后加：

```rust
    // —— pinned 等值（在场才有子句）：值是布尔不是用户文本，走方言真假
    //    字面、不占绑定 ——
    if let Some(p) = q.pinned {
        parts.push(format!("pinned = {}", d.bool_lit(p)));
    }
```

4. 本文件 tests 模块里每一个既有的 `MemQuery {` 字面量，在 `exclude_expired: …,` 之后补一行 `pinned: None,`（Step 1 新写的那个已有）。既有的全栈快照期望串不用改：全栈查询不带 `pinned`，子句串与占位编号都不变。

- [ ] **Step 4: 契约、两后端与全部调用点**

1. `crates/lingtai-store/src/backend/trait_def.rs`：`list_memories_ranged` 与 `count_memories_ranged` 的签名各在 `        exclude_expired: bool,` 之后加一行 `        pinned: Option<bool>,`；`list_memories_ranged` 上方文档里的 `/// （allow 有意）。exclude_expired：true = 滤` 之前插一行 `/// pinned：置顶等值过滤（None = 不过滤），与 status 同栈下推。`。
2. `crates/lingtai-store/src/sqlite/memories.rs`：`mem_where_clause` 的签名在 `    exclude_expired: bool,` 之后加 `    pinned: Option<bool>,`，函数体里 `MemQuery` 字面量的 `        exclude_expired,` 之后加 `        pinned,`；固有的 `list_memories_ranged`（243 起）与 `count_memories_ranged`（302 起）签名同样在 `exclude_expired: bool,` 之后加 `pinned: Option<bool>,`，它们调用 `mem_where_clause(…)` 的实参在 `exclude_expired,` 之后加 `pinned,`；`mem_where_clause` 的另两个调用点（347 的单行调用在末尾 `false` 之后加 `, None`；374 的多行调用在 `false,` 之后加一行 `None,`）。
3. `crates/lingtai-store/src/pg/memories.rs`：`pg_where_clause`（1136 起）与固有的 list（299 起）/ count（335 起）做完全对称的改动；`pg_where_clause` 的另三个调用点：382（`distinct_scopes`）与 954（`list_memories_by_source`）在 `false` 之后补 `None`；907 是 `list_memories_inner` 里的调用——固有 list 把参数交给这个 inner 函数、由它调 `pg_where_clause`，所以 inner 的签名在 `exclude_expired: bool,` 之后加一个 `pinned: Option<bool>,` 形参，这一处传 `pinned,`（写死 `None` 会让 PG 臂不认置顶谓词）。
4. 转发层：`sqlite/backend_bridge.rs` 的两个 `async fn list_memories_ranged` / `count_memories_ranged`（110、903 起）、`pg/backend_bridge.rs` 的两个（66、648 起）、`views.rs` 的两个（189、225 起）：签名在 `exclude_expired` 对应形参之后加 `pinned: Option<bool>`，转发调用在同一位置加 `pinned`。
5. 其余全部调用点（`crates/` 下，主要在各 crate 的 tests 里）：**在 `exclude_expired` 实参（第 9 个实参，布尔）之后插入 `None`**。逐个补到 `cargo check --workspace --all-targets` 无错——编译器会把每一个缺参的调用点报出来（E0060）；这一位前后的实参类型各异（前 `bool`、后枚举或 `Option<&str>`），插错位置编译不过。

- [ ] **Step 5: REST 列表参数**

`crates/lingtai-server/src/api/memories.rs`：

1. `ListQuery` 的 `    include_expired: Option<bool>,` 之后加：

```rust
    /// 置顶等值过滤——缺省不过滤；`true` / `false` 各取一边。与 `source`
    /// 不同现（窄路径不开放组合）。
    pinned: Option<bool>,
```

2. `source` 互斥守卫的清单里 `            ("include_expired", p.include_expired.is_some()),` 之后加 `            ("pinned", p.pinned.is_some()),`。
3. 窄路径的 `count_memories_ranged(` 调用（`view.as_ref(),\n                    None,\n                    false,\n                    Some(src),`）在 `false,` 与 `Some(src),` 之间加一行 `None,`。
4. 宽路径的 `count_memories_ranged(` 调用里 `                    !p.include_expired.unwrap_or(false),` 之后加 `                    p.pinned,`；宽路径的 `list_memories_ranged(` 调用里同样的 `!p.include_expired.unwrap_or(false),` 之后也加 `                    p.pinned,`。

- [ ] **Step 6: DTO 与两处转换**

`crates/lingtai-mcp/src/lib.rs` 的 `MemoryDto` 末尾（`    pub extracted_ids: Option<Vec<String>>,` 之后）加：

```rust
    /// 置顶位（人显式置顶的常驻记忆）。**恒在**；旧版 wire 缺键时反序列化回 false。
    #[serde(default)]
    pub pinned: bool,
```

`crates/lingtai-mcp/src/direct.rs` 与 `crates/lingtai-server/src/api/mod.rs` 的两处 `to_dto`，各在 `        extracted_ids: None,` 之后加 `        pinned: m.pinned,`。随后 `crates/` 下编译器指到的 `MemoryDto {` 字面量构造点按机械涟漪规则各补一行 `pinned: false,`。

- [ ] **Step 7: 跑用例**

Run: `cargo test -p lingtai-store --lib pinned_ && cargo test -p lingtai-store --lib where_ && cargo test -p lingtai-mcp && cargo test -p lingtai-server --test pinned`
Expected: Step 1 的四个用例全绿（`where_snapshot_full_stack` 等既有快照用例不变仍绿；PG 臂未设 DSN 时 skip-warn）。

- [ ] **Step 8: lint、格式与提交**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt status --short
git -C /private/tmp/lt-bench-l-wt add -A
git -C /private/tmp/lt-bench-l-wt commit -m "feat(read): 置顶位进读出面——列表过滤 IR 与契约加 pinned 谓词、GET /api/memories?pinned=、DTO 恒带 pinned 键"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。

---

### Task 3: 写入面（PATCH 与 upsert-by-source）

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs`（`PatchMemoryRequest` 169-198、`patch_memory` 200-287；`UpsertBySourceRequest` 997-1033、update 分支的字面量 1129-1172、create 分支的字面量 1197-1216）
- Test: `crates/lingtai-server/tests/pinned.rs`（Task 2 建的文件，末尾追加两个用例）

**Interfaces:**
- Consumes: Task 1 的 `NewMemory.pinned` 两态；Task 2 的 `GET /api/memories?pinned=`
- Produces: `PATCH /api/memories/:id` 请求体键 `pinned?: bool`（传 = 置值、不传 = 保留）；`POST /api/memories/upsert-by-source` 请求体键 `pinned?: bool`（create 与 update 两分支都取请求值）。Task 6 的 `lingtai memory pin / unpin` 靠前者。

版本链的 reason 沿用既有的 `edit via PATCH`，不新增常量：置顶 / 取消置顶只改一个字段，属编辑类快照，UI 按 `is_edit_reason` 的前缀集跳过编辑快照去找矛盾原因，新前缀会被当成带状态语义的快照。

- [ ] **Step 1: 写用例（先失败）**

`crates/lingtai-server/tests/pinned.rs` 末尾加：

```rust
#[tokio::test]
async fn patch_sets_and_clears_pinned() {
    let dir = DataDir::new();
    let (lt, app) = state_with(dir.path());
    let m = seed(&lt, "可置顶的行", false).await;
    let uri = format!("/api/memories/{}", m.id);

    let (status, v) = req(&app, "PATCH", &uri, Some(r#"{"pinned":true}"#.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], true, "响应带置顶后的 DTO");
    let got = lt.get(&m.id).await.unwrap().unwrap();
    assert!(got.pinned, "库里已置顶");

    let (status, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"body":"改过的正文"}"#.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(
        (v["pinned"].as_bool(), v["body"].as_str()),
        (Some(true), Some("改过的正文")),
        "不传 pinned 的 PATCH 不动置顶位"
    );

    let (status, v) = req(&app, "PATCH", &uri, Some(r#"{"pinned":false}"#.to_string())).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], false, "取消置顶");

    let (status, _) = req(
        &app,
        "PATCH",
        "/api/memories/01JUNKNOWN0000000000000000",
        Some(r#"{"pinned":true}"#.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "未知 id 404");
}

#[tokio::test]
async fn upsert_by_source_carries_pinned() {
    let dir = DataDir::new();
    let (_lt, app) = state_with(dir.path());
    // mtime 取远未来（2101 年起）：仲裁拿条目的 modified_at 比请求 mtime，
    // 取 1970 年的值会被判成旧内容拒更新（skipped_stale），走不到 update 分支。
    // (请求体, 这次是否新建, 这次之后库里置顶行应有几条)
    let calls = [
        (
            r#"{"source":"lt:import:a","body":"第一版","scope":"personal:hjx","mtime":4102444801,"pinned":true}"#,
            true,
            1usize,
        ),
        (
            r#"{"source":"lt:import:a","body":"第二版","scope":"personal:hjx","mtime":4102444802,"pinned":true}"#,
            false,
            1,
        ),
        (
            r#"{"source":"lt:import:a","body":"第三版","scope":"personal:hjx","mtime":4102444803}"#,
            false,
            1,
        ),
        (
            r#"{"source":"lt:import:a","body":"第四版","scope":"personal:hjx","mtime":4102444804,"pinned":false}"#,
            false,
            0,
        ),
    ];
    for (body, created, want) in calls {
        let (status, v) = req(
            &app,
            "POST",
            "/api/memories/upsert-by-source",
            Some(body.to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["created"], created, "{v}");
        assert_eq!(v["skipped_stale"], false, "必须真走到写入分支：{v}");
        let (status, v) = req(&app, "GET", "/api/memories?pinned=true", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v.as_array().unwrap().len(), want, "置顶行数：{v}");
    }
}
```

- [ ] **Step 2: 跑新用例，确认失败**

Run: `cargo test -p lingtai-server --test pinned`
Expected: 两个新用例 FAIL——`patch_sets_and_clears_pinned` 在 `v["pinned"] == true` 处断言失败（请求体的 `pinned` 被忽略，仍是 false）；`upsert_by_source_carries_pinned` 在第一轮 `置顶行数` 处断言失败（期望 1 实际 0）。

- [ ] **Step 3: PATCH 加键**

`crates/lingtai-server/src/api/memories.rs`：

1. `patch_memory` 上方文档的 `/// （title/body/tags/confidence/type），未出现的字段保留旧值（scope/status/` 改为 `/// （title/body/tags/confidence/type/pinned），未出现的字段保留旧值（scope/status/`。
2. `PatchMemoryRequest` 末尾（`occurred_at: Option<String>,` 之后）加：

```rust
    /// 置顶位——传 `true` / `false` 即置值；不传 = 保留旧值。
    #[serde(default)]
    pinned: Option<bool>,
```

3. `patch_memory` 里 `let merged = NewMemory { … }` 的末尾 `            occurred_at,\n        };` 改为 `            occurred_at,\n            pinned: req.pinned,\n        };`。

- [ ] **Step 4: upsert-by-source 加键**

同一文件：

1. `UpsertBySourceRequest` 末尾（`occurred_at: Option<String>,` 之后）加：

```rust
    /// 置顶位（可选）——import（本家 mirror 格式）读回透传，语义同 PATCH：
    /// 传入即设、不传保旧。
    #[serde(default)]
    pinned: Option<bool>,
```

2. update 分支的 `let merged = NewMemory { … }` 末尾，在 `occurred_at: match &req.occurred_at {…},` 那一段之后加一行 `                    pinned: req.pinned,`。
3. create 分支 `lt.add(NewMemory { … })` 的末尾 `                        occurred_at: req.occurred_at.clone(),` 之后加 `                        pinned: req.pinned,`。

- [ ] **Step 5: 跑用例**

Run: `cargo test -p lingtai-server --test pinned`
Expected: 文件里的三个用例全绿（Task 2 的 `list_filters_by_pinned` 加本任务的两个）。

- [ ] **Step 6: lint、格式与提交**

Run: `cargo clippy -p lingtai-server --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt add crates/lingtai-server/src/api/memories.rs crates/lingtai-server/tests/pinned.rs
git -C /private/tmp/lt-bench-l-wt commit -m "feat(write): 置顶位进写入面——PATCH 与 upsert-by-source 加可选键 pinned（传 = 置值、不传 = 保留）"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。

---

### Task 4: 治理与 dream 豁免

**Files:**
- Modify: `crates/lingtai-memory/src/proposal_review.rs:46-51`；Test: `crates/lingtai-memory/tests/proposals.rs`（末尾追加）
- Modify: `crates/lingtai-mcp/src/lib.rs`（`memory_edit` 的 description 1003、`memory_deprecate` 的 description 1050，各改一句）
- Modify: `crates/lingtai-dream/src/merge.rs:233`、`cross_check.rs:395-409`、`upgrade.rs:371-410`
- Test: `crates/lingtai-dream/tests/{merge,cross_check,upgrade,profile}.rs`（各在文件末尾追加）

**Interfaces:**
- Consumes: Task 1 的 `Memory.pinned`
- Produces: `in_auto_domain` 对置顶目标返回 false（edit / deprecate 提案留 pending 人审）；dream 三处归档点对置顶行不动。没有新的对外接口。

本任务在五个测试文件里各放一份同名辅助函数 `pin`（本仓 dream 与 memory 的集成测试文件互不共享辅助函数，`chat_returning` 等都是每文件一份）。

- [ ] **Step 1: 写用例（先失败）**

`crates/lingtai-memory/tests/proposals.rs` 末尾加：

```rust
/// 把一条已有记忆置顶：照旧行重建待写入形态，只把置顶位置真。
async fn pin(lt: &Lingtai, m: &Memory) {
    lt.update(
        &m.id,
        &NewMemory {
            type_: m.type_.clone(),
            scope: m.scope.clone(),
            title: m.title.clone(),
            body: m.body.clone(),
            confidence: m.confidence,
            status: m.status.clone(),
            tags: m.tags.clone(),
            sources: m.sources.clone(),
            expires_at: m.expires_at.clone(),
            trigger_at: m.trigger_at.clone(),
            fired_at: m.fired_at.clone(),
            occurred_at: Some(m.occurred_at.clone()),
            pinned: Some(true),
        },
        "human:hjx",
        "pin",
    )
    .await
    .unwrap();
}

/// 置顶行不进自动审域：个人库里过阈值的 edit 提案也留 pending，目标原样。
#[tokio::test]
async fn reviewed_edit_on_pinned_target_stays_pending() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    pin(&lt, &t).await;
    let out = lt
        .propose_edit_reviewed(
            &t.id,
            &patch("修正后的记忆正文：发布前统一跑全量门再合并"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();
    assert_pending(&lt, &out, &t, "lt:edit:").await;
    let fresh = lt.get(&t.id).await.unwrap().unwrap();
    assert!(fresh.pinned, "提案留 pending，置顶位不动");
}

/// 同上，deprecate 提案：置顶目标留 pending，不被自动置 conflict。
#[tokio::test]
async fn reviewed_deprecate_on_pinned_target_stays_pending() {
    let dir = tempdir();
    let lt = lt(&dir);
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    pin(&lt, &t).await;
    let out = lt
        .propose_deprecate_reviewed(&t.id, "已被新结论取代，长度足够通过校验", "human:hjx")
        .await
        .unwrap();
    assert_pending(&lt, &out, &t, "lt:deprecate:").await;
}
```

`crates/lingtai-dream/tests/merge.rs` 末尾加（`pin` 同上，逐字）：

```rust
/// 早入者是置顶行 → 整对不动：不送 LLM、不归档、merged==0、两行都 active。
#[tokio::test]
async fn pinned_earlier_member_skips_the_pair() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let (m1, m2) = seed_near_pair(&lt).await; // m1 先入、m2 后入
    pin(&lt, &m1).await;

    let (server, chat) = chat_returning(EQUIVALENT_TRUE).await;
    let rep = merge_pass(Arc::clone(&lt), &chat, 50, false).await.unwrap();
    assert_eq!(
        rep,
        MergeReport {
            pairs_scanned: 1,
            merged: 0,
            near_misses: 0,
            skipped_llm_error: 0,
            skipped_parse_fail: 0,
            redacted: 0,
        },
        "置顶的早入者不自动归档"
    );
    assert!(
        server.received_requests().await.unwrap().is_empty(),
        "置顶对不送 LLM"
    );
    for m in [&m1, &m2] {
        assert_eq!(
            lt.store.get_memory(&m.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "两行都保持 active"
        );
    }
    assert_eq!(
        versions_of(dir.path(), &m1.id).len(),
        1,
        "只有置顶那一格快照，没有归档快照"
    );
}
```

`crates/lingtai-dream/tests/cross_check.rs` 末尾加（`pin` 同上，只是签名里的类型写全称 `lingtai_types::model::Memory`——本文件没导入 `Memory`）：

```rust
/// 置顶门：旧条是人置顶的常驻记忆——dream 新条与人写新条的 supersede 都
/// 降级 NewSuspect（新条 conflict 进人审），旧条不动。
#[tokio::test]
async fn supersede_pinned_old_downgrades_to_new_suspect() {
    for new_is_dream in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
        let old = human_active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await;
        pin(&lt, &old).await;
        seed_vector(&lt, &old.id, NEAR).await;
        let new = if new_is_dream {
            active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await
        } else {
            human_active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await
        };

        let (_server, chat) =
            chat_returning(r#"{"verdict":"supersede","reason":"新更可信","old":1}"#).await;
        let outcome = cross_check(&lt, &chat, &new, OWNER, false, new_is_dream, &mut 0).await;
        assert_eq!(
            outcome,
            Outcome::Decided(Verdict::NewSuspect {
                old_id: Some(old.id.clone())
            }),
            "置顶旧条的 supersede 降级 NewSuspect（new_is_dream={new_is_dream}）"
        );
        assert_eq!(
            lt.store.get_memory(&old.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "置顶旧条不被归档"
        );
        assert_eq!(
            lt.store.get_memory(&new.id).await.unwrap().unwrap().status,
            MemoryStatus::Conflict,
            "新条置 conflict 进人审"
        );
    }
}
```

`crates/lingtai-dream/tests/upgrade.rs` 末尾加（`pin` 同上）：

```rust
/// 置顶的 episodic 原件不自动归档：同一条 semantic 指向一条普通原件与一条
/// 置顶原件，只有普通原件归档；置顶原件 active、没有归档快照，warn 含其 id。
#[tokio::test]
async fn reconciliation_skips_pinned_originals() {
    async fn plain_original(lt: &Lingtai, title: &str, body: &str) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some(title.into()),
            body: body.into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap()
    }

    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let original =
        plain_original(&lt, "普通原件", "被批准 semantic 正确引用的普通原件正文。").await;
    let pinned_orig = plain_original(&lt, "置顶原件", "被人置顶的常驻原件正文。").await;
    pin(&lt, &pinned_orig).await;
    let _sem = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("已批准规则".into()),
            body: "已被人工批准生效的语义规则正文。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![
                format!("lt:e:{}", original.id),
                format!("lt:e:{}", pinned_orig.id),
            ],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();

    // warn 捕获：线程局部默认 subscriber（#[tokio::test] 单线程 runtime）
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(sub);
    let (_s, chat) = chat_returning(UPGRADE_TRUE).await;
    let rep = upgrade_pass(Arc::clone(&lt), &chat, 50, false)
        .await
        .unwrap();
    drop(_guard);

    assert_eq!(
        rep.reconciled_archived, 1,
        "置顶原件不进 reconciled_archived：{rep:?}"
    );
    assert_eq!(
        lt.store
            .get_memory(&original.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Archived,
        "普通原件照常归档"
    );
    assert_eq!(
        lt.store
            .get_memory(&pinned_orig.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        MemoryStatus::Active,
        "置顶原件不得被归档"
    );
    assert!(
        versions_of(dir.path(), &pinned_orig.id)
            .iter()
            .all(|v| !v.2.starts_with("upgraded to ")),
        "置顶原件不得落归档快照"
    );
    let log = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains(&pinned_orig.id) && log.contains("pinned"),
        "应有置顶原件跳过 warn（含 id）：{log}"
    );
}
```

`crates/lingtai-dream/tests/profile.rs` 末尾加（`pin` 同上）：

```rust
/// 画像行被置顶后，画像轮的 upsert 不冲掉置顶位（正文照常更新）。
#[tokio::test]
async fn profile_update_keeps_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    seed_mixture(&lt).await;
    let v1 = lt
        .add(NewMemory {
            type_: MemoryType::User,
            scope: "personal:default".into(),
            title: None,
            body: "旧画像：只记录了早期偏好。".into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![profile_source("default")],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    pin(&lt, &v1).await;

    let (_server, chat) = chat_returning(PROFILE_JSON).await;
    let report = profile_pass(Arc::clone(&lt), &chat, "default", true)
        .await
        .unwrap();
    assert_eq!(report.updated, 1, "{report:?}");
    let rows = profile_rows(&lt).await;
    assert_eq!(rows.len(), 1, "单键 upsert：不另起新行");
    assert_eq!(rows[0].id, v1.id);
    assert!(rows[0].pinned, "置顶位跨画像更新保留");
    assert_eq!(
        rows[0].body,
        "偏好中文回复与简洁代码注释，重视迁移步骤完整性。"
    );
}
```

- [ ] **Step 2: 跑新用例，确认失败**

Run: `cargo test -p lingtai-memory --test proposals pinned && cargo test -p lingtai-dream --test merge --test cross_check --test upgrade --test profile pinned`
Expected: 五个新用例全 FAIL——治理两个在 `assert_pending` 处断言失败（提案被自动应用，返回的是目标行）；merge 在 `merged: 0` 处失败（实际 1）；cross_check 在 `Outcome::Decided(Verdict::NewSuspect {…})` 处失败（实际 `SupersedeOld`）；upgrade 在 `reconciled_archived == 1` 处失败（实际 2）；profile 在 `rows[0].pinned` 处失败（Task 1 已让画像 upsert 传 `None`，这一条此时应当已经通过——它是对 Task 1 的回归守卫；若确实通过，在报告里写明）。

- [ ] **Step 3: 治理域门槛与工具说明**

`crates/lingtai-memory/src/proposal_review.rs`：

```rust
/// 域门槛（与判定分无关）：目标在个人域且不是 procedural——team /
/// project 留人审，procedural 是 Agent 执行面不静默改写。判目标行而非
/// 提案行：deprecate 提案的 type 恒为 feedback，不承载目标的豁免。
pub fn in_auto_domain(target: &Memory) -> bool {
    owner_of_scope(&target.scope).is_some() && target.type_ != MemoryType::Procedural
}
```

改为

```rust
/// 域门槛：目标在个人域、非 procedural、未置顶——team / project 与
/// procedural 留人审，置顶是人定下的常驻内容。判目标行而非提案行：
/// deprecate 提案的 type 恒为 feedback，不承载目标的豁免。
pub fn in_auto_domain(target: &Memory) -> bool {
    owner_of_scope(&target.scope).is_some()
        && target.type_ != MemoryType::Procedural
        && !target.pinned
}
```

`crates/lingtai-mcp/src/lib.rs`：两处 description 里的 `Team/project libraries and procedural memories always need a human reviewer.`（`memory_edit` 与 `memory_deprecate` 各一处）改为 `Pinned memories, team/project libraries and procedural memories always need a human reviewer.`。别处不动。

- [ ] **Step 4: merge——置顶的早入者整对跳过**

`crates/lingtai-dream/src/merge.rs` 的 `        report.pairs_scanned += 1;` 之后加：

```rust
        // 置顶的早入者不自动归档——整对跳过（不送 LLM；两行都保持 active）
        if earlier.pinned {
            tracing::debug!(memory_id = %earlier.id, keep = %later.id,
                "dream merge: earlier member is pinned; pair skipped");
            continue;
        }
```

- [ ] **Step 5: cross_check——置顶门**

`crates/lingtai-dream/src/cross_check.rs` 里下面这一段（来源不对称门）：

```rust
            let asymmetric = if new_is_dream {
                match lt.store.get_memory_quiet(old_id).await {
                    Ok(Some(o)) => !is_dream_sourced(&o.sources),
                    Ok(None) => false, // 旧条已不在——旧径走 set_status 自然 NotFound
                    Err(_) => true,    // 读失败 fail-safe：人审
                }
            } else {
                false
            };
            if asymmetric {
                let evidence = format!(
                    "{llm_reason} [downgraded: supersede of human-curated old \
                     by dream new requires human review]"
                );
                return act_new_suspect(lt, new, owner, &evidence, Some(old_id.clone())).await;
            }
```

整段换成（旧条只读一次，两道门共用）：

```rust
            let old_row = lt.store.get_memory_quiet(old_id).await;
            let asymmetric = if new_is_dream {
                match &old_row {
                    Ok(Some(o)) => !is_dream_sourced(&o.sources),
                    Ok(None) => false, // 旧条已不在——旧径走 set_status 自然 NotFound
                    Err(_) => true,    // 读失败 fail-safe：人审
                }
            } else {
                false
            };
            if asymmetric {
                let evidence = format!(
                    "{llm_reason} [downgraded: supersede of human-curated old \
                     by dream new requires human review]"
                );
                return act_new_suspect(lt, new, owner, &evidence, Some(old_id.clone())).await;
            }
            // 置顶门：旧条是人置顶的常驻记忆——dream 新条与人写新条都不得
            // 静默淘汰它，降级为 NewSuspect（新条 conflict 进人审，旧条
            // 不动）；读失败 fail-safe 降人审。
            let old_pinned = match &old_row {
                Ok(Some(o)) => o.pinned,
                Ok(None) => false, // 旧条已不在——旧径走 set_status 自然 NotFound
                Err(_) => true,    // 读失败 fail-safe：人审
            };
            if old_pinned {
                let evidence = format!(
                    "{llm_reason} [downgraded: superseding a pinned old memory \
                     requires human review]"
                );
                return act_new_suspect(lt, new, owner, &evidence, Some(old_id.clone())).await;
            }
```

- [ ] **Step 6: upgrade——置顶原件不归档**

`crates/lingtai-dream/src/upgrade.rs` 的 `reconcile_archived`：

1. `    let mut status_by_id: HashMap<String, (MemoryStatus, MemoryType)> = all` 改为 `    let mut status_by_id: HashMap<String, (MemoryStatus, MemoryType, bool)> = all`；下一行 `.map(|m| (m.id.clone(), (m.status.clone(), m.type_.clone())))` 改为 `.map(|m| (m.id.clone(), (m.status.clone(), m.type_.clone(), m.pinned)))`。
2. `            let Some((status, type_)) = status_by_id.get(id) else {` 改为 `            let Some((status, type_, pinned)) = status_by_id.get(id) else {`。
3. type-guard 的 `if type_ != &MemoryType::Episodic { … continue; }` 块之后加：

```rust
            if *pinned {
                // 置顶原件是人定下的常驻记忆——不自动归档（处置同非 episodic 目标）
                tracing::warn!(memory_id = %id, semantic_id = %sem.id,
                    "dream upgrade reconcile: lt:e: pointer target is pinned; \
                     skip archiving");
                continue;
            }
```

4. `            status_by_id.insert(id.to_string(), (MemoryStatus::Archived, type_.clone()));` 改为（rustfmt 稳定形态——带上第三个元素后整行超宽，拆四行）：

```rust
            status_by_id.insert(
                id.to_string(),
                (MemoryStatus::Archived, type_.clone(), *pinned),
            );
```

- [ ] **Step 7: 跑用例**

Run: `cargo test -p lingtai-memory -p lingtai-dream -p lingtai-mcp`
Expected: 全绿（五个新用例 + 各自既有的来源不对称、非 episodic 跳过、等价对归档用例不受影响）。

- [ ] **Step 8: lint、格式与提交**

Run: `cargo clippy -p lingtai-memory -p lingtai-dream -p lingtai-mcp --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt add crates/lingtai-memory crates/lingtai-dream crates/lingtai-mcp/src/lib.rs
git -C /private/tmp/lt-bench-l-wt commit -m "feat(governance): 置顶行只信人——对它的 edit / deprecate 提案不自动应用；dream 三处归档点不动置顶行（merge 跳过、cross_check 降级人审、upgrade 跳过）"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。

---

### Task 5: 导出、导入与用户数据导出

**Files:**
- Modify: `crates/lingtai-store/src/export.rs:213-270`（`memory_md`）
- Modify: `crates/lingtai-cli/src/cli/commands/memories/import_mem/parsers.rs`（`ParsedEntry` 64 起、`parse_mirror` 424-466、tests 模块）、`import_mem/mod.rs:287-293`（upsert 请求体）及同文件 tests（夹具 470、期望体 580）
- Modify: `crates/lingtai-server/src/api/users.rs:609-628`（`memory_jsonl`）
- Test: `crates/lingtai-memory/tests/export_facade.rs`、`crates/lingtai-server/tests/user_export_purge.rs`

**Interfaces:**
- Consumes: Task 1 的 `Memory.pinned`；Task 3 的 upsert-by-source 请求体键 `pinned`
- Produces: 导出 frontmatter 条件键 `pinned: true`；`ParsedEntry.pinned: Option<bool>`；导入请求体透传；用户数据导出 jsonl 多一个 `pinned` 键。没有生产代码上的新接口。

- [ ] **Step 1: 写用例（先失败）**

`crates/lingtai-memory/tests/export_facade.rs` 的 `export_occurred_at_line_only_when_differs_from_created` 之后加：

```rust
/// 置顶位进导出：置顶行写 `pinned: true`；未置顶行不出键（既有导出形态
/// 零漂移）。种子正文取够长度——`nm()` 建的是 semantic 行，门面要求正文
/// 至少 10 个字符。
#[tokio::test]
async fn export_pinned_line_only_when_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(dir.path()).unwrap();
    let mut pinned = nm("被置顶的常驻记忆，正文足够长");
    pinned.pinned = Some(true);
    let pinned = lt.add(pinned).await.unwrap();
    let plain = lt.add(nm("普通记忆不置顶，正文也足够长")).await.unwrap();

    let out = tempfile::tempdir().unwrap();
    let root = lt.export_md(out.path()).await.unwrap();
    let path_of = |id: &str| root.join("personal/hjx/memories").join(format!("{id}.md"));
    let f = std::fs::read_to_string(path_of(&pinned.id)).unwrap();
    assert!(f.contains("pinned: true\n"), "置顶行导出含置顶键：\n{f}");
    let pf = std::fs::read_to_string(path_of(&plain.id)).unwrap();
    assert!(!pf.contains("pinned:"), "未置顶行不出键：\n{pf}");
}
```

`crates/lingtai-cli/src/cli/commands/memories/import_mem/parsers.rs` 的 tests 模块里 `mirror_reads_occurred_at` 之后加：

```rust
    /// mirror 读回置顶位（仅本家导出在置顶时写 `pinned: true`）；缺席或
    /// 其它取值 → None（旧导出零漂移）。
    #[test]
    fn mirror_reads_pinned() {
        let md = "---\ntype: semantic\nscope: personal:hjx\npinned: true\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), md).unwrap();
        assert_eq!(es[0].pinned, Some(true));
        let legacy = "---\ntype: episodic\n---\n\n正文\n";
        let es = parse_mirror(Path::new("x.md"), legacy).unwrap();
        assert_eq!(es[0].pinned, None, "旧导出不带该键");
    }
```

`crates/lingtai-cli/src/cli/commands/memories/import_mem/mod.rs` 的 tests：夹具里的 `occurred_at: 2024-03-12T01:00:00.000000000Z\n---\n` 改为 `occurred_at: 2024-03-12T01:00:00.000000000Z\npinned: true\n---\n`（一处，470 行）；期望体的 `                "occurred_at": "2024-03-12T01:00:00.000000000Z",` 之后加 `                "pinned": true,`（一处，580 行）。

`crates/lingtai-server/tests/user_export_purge.rs`：`                assert!(v["last_accessed_at"].is_null());` 之前加 `                assert!(v["pinned"].as_bool().is_some(), "pinned 恒在");`。

- [ ] **Step 2: 跑新用例，确认失败**

Run: `cargo test -p lingtai-memory --test export_facade pinned && cargo test -p lingtai-cli --bin lingtai mirror_reads_pinned && cargo test -p lingtai-server --test user_export_purge`
Expected: 编译失败——`ParsedEntry` 没有 `pinned` 字段（E0609）；export_facade 的用例若先编译过则在 `f.contains("pinned: true\n")` 处失败。

- [ ] **Step 3: 导出 frontmatter 条件键**

`crates/lingtai-store/src/export.rs`：

1. `memory_md` 上方文档的 `/// `occurred_at` 仅在发生时间 ≠ 创建时间时出键（mirror 读回透传）。` 之后加一行 `/// `pinned` 仅在置顶时出键（mirror 读回透传）。`。
2. `occurred_line` 那段（`    };` 结尾）之后加：

```rust
    // 置顶位仅在置顶时写键（未置顶 = 缺省语义，写键徒增噪声；读回经
    // upsert 透传）
    let pinned_line = if m.pinned { "pinned: true\n" } else { "" };
```

3. 格式串里 `         {}{}{}{}\` 改为 `         {}{}{}{}{}\`；实参里的 `        occurred_line,` 之后加 `        pinned_line,`。

- [ ] **Step 4: 镜像解析读回与透传**

`crates/lingtai-cli/src/cli/commands/memories/import_mem/parsers.rs`：

1. `ParsedEntry` 的 `occurred_at` 字段之后加：

```rust
    /// 置顶位（仅本家 mirror 读 `pinned:`——导出侧只在置顶时写键；经
    /// upsert 请求体透传）。缺席 → None（不改动既有行的置顶位）。
    pub pinned: Option<bool>,
```

2. `parse_mirror` 的 `    let occurred_at = ts_field("occurred_at");` 之后加：

```rust
    // `pinned:` 读回：本家导出只在置顶时写 `true`；缺席或其它取值 → None
    let pinned = match fm_str(&fm, "pinned").map(str::trim) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    };
```

   同函数的 `ParsedEntry { … occurred_at, }` 里 `        occurred_at,` 之后加 `        pinned,`。
3. 本文件其余每一个既有的 `ParsedEntry {` 字面量（六处），在字面量末尾的 `occurred_at: None,` 之后补一行 `pinned: None,`——与结构体字段序一致（编译器会把每一处报出来）。

`crates/lingtai-cli/src/cli/commands/memories/import_mem/mod.rs` 的 `                    "occurred_at": e.occurred_at,` 之后加：

```rust
                    // 本家 mirror 的置顶位读回透传（None → null 与缺席等价
                    // ——端点保留既有行的置顶位）
                    "pinned": e.pinned,
```

- [ ] **Step 5: 用户数据导出**

`crates/lingtai-server/src/api/users.rs` 的 `        "occurred_at": m.occurred_at,` 之后加 `        "pinned": m.pinned,`。

- [ ] **Step 6: 跑用例**

Run: `cargo test -p lingtai-memory --test export_facade && cargo test -p lingtai-cli --bin lingtai import_mem && cargo test -p lingtai-server --test user_export_purge`
Expected: 全绿（含 Step 1 的四个落点）。

- [ ] **Step 7: lint、格式与提交**

Run: `cargo clippy -p lingtai-store -p lingtai-cli -p lingtai-server --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt add crates/lingtai-store/src/export.rs crates/lingtai-cli/src/cli/commands/memories/import_mem crates/lingtai-memory/tests/export_facade.rs crates/lingtai-server/src/api/users.rs crates/lingtai-server/tests/user_export_purge.rs
git -C /private/tmp/lt-bench-l-wt commit -m "feat(export): 置顶位进导出往返——frontmatter 条件键 pinned、镜像读回与 upsert 透传、用户数据导出 jsonl 带 pinned"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。

---

### Task 6: CLI 三动词与画像排除旗标（pin / unpin / pinned / profile --exclude-pinned）

**Files:**
- Modify: `crates/lingtai-mcp/src/rest.rs`（`profile_fetch` 加第四个参数；`profile_fetch` 之后、`index_view` 之前加两个固有方法）；Test: `crates/lingtai-mcp/tests/rest.rs`
- Modify: `crates/lingtai-cli/src/cli/args.rs`（`MemoryCommand` 76-94、`ProfileArgs` 之内与之后；它的测试模块已拆到 `args_tests.rs`，本任务新加的参数用例写在那边）、`crates/lingtai-cli/src/cli/args_tests.rs`（`session_flush_flags_and_config_scope` 用例之后）、`crates/lingtai-cli/src/main.rs`（`MemoryCommand::Profile` 分发臂 76-78 之后）、`crates/lingtai-cli/src/cli/commands/memories/mod.rs:5-11`、`crates/lingtai-cli/src/cli/commands/memories/profile.rs:32-38`
- Create: `crates/lingtai-cli/src/cli/commands/memories/pin.rs`、`crates/lingtai-cli/src/cli/commands/memories/pinned.rs`
- Modify: `crates/lingtai-cli/locales/cli.yml`（文件末尾加六键）、`crates/lingtai-cli/src/cli/i18n.rs:114`

**Interfaces:**
- Consumes: Task 2 的 `GET /api/memories?pinned=`、`MemoryDto.pinned`；Task 3 的 PATCH 键 `pinned`
- Produces: `RestBackend::pinned_fetch(&self, scope: Option<&str>, limit: usize) -> Result<(Vec<MemoryDto>, u64)>`（第二项 = 服务端置顶总数；返回前按 DTO 的 `pinned` 过滤）；`RestBackend::patch_pinned(&self, id: &str, pinned: bool) -> Result<MemoryDto>`；CLI `lingtai memory pin <id>` / `unpin <id>` / `pinned [--scope] [--limit] [--max-chars] [--usage]`。另有 `RestBackend::profile_fetch(&self, scope, limit, exclude_pinned: bool)` 与 CLI 旗标 `lingtai memory profile --exclude-pinned`（缺省关，画像取数与改动前逐字节相同）。Task 7 的 hook 调 `lingtai memory pinned --scope …`，并在置顶段有内容时给画像那一行带上 `--exclude-pinned`。

- [ ] **Step 1: 写 REST 形态的用例（先失败）**

`crates/lingtai-mcp/tests/rest.rs` 的 `rest_backend_index_view`（171 行的 `}`）之后加：

```rust
#[tokio::test]
async fn rest_pinned_fetch_filters_and_reads_total() {
    let server = MockServer::start().await;
    let mut pinned = dto_json("01A");
    pinned["pinned"] = serde_json::json!(true);
    // 第二条模拟旧服务端：DTO 没有置顶位
    let legacy = dto_json("01B");
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .and(query_param("pinned", "true"))
        .and(query_param("status", "active"))
        .and(query_param("scope", "personal:default"))
        .and(query_param("order", "created_at_asc"))
        .and(query_param("limit", "50"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([pinned, legacy]))
                .insert_header("X-Total-Count", "7"),
        )
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    let (mems, total) = b.pinned_fetch(Some("personal:default"), 50).await.unwrap();
    assert_eq!(
        mems.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["01A"],
        "没有置顶位的 DTO 被滤掉"
    );
    assert_eq!(total, 7, "总数取 X-Total-Count");
}

/// 旧服务端忽略不认识的查询参数：回的是全部 active 行、DTO 没有置顶位
/// → 过滤后为空，总数按 0 算（免得尾部告知行凭空报「未加载」）。
#[tokio::test]
async fn rest_pinned_fetch_on_legacy_server_is_empty() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([dto_json("01B")]))
                .insert_header("X-Total-Count", "3"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    let (mems, total) = b.pinned_fetch(None, 50).await.unwrap();
    assert!(mems.is_empty());
    assert_eq!(total, 0);
}

#[tokio::test]
async fn rest_patch_pinned_sends_only_the_flag() {
    let server = MockServer::start().await;
    let mut pinned = dto_json("01A");
    pinned["pinned"] = serde_json::json!(true);
    Mock::given(method("PATCH"))
        .and(path("/api/memories/01A"))
        .and(body_json(serde_json::json!({ "pinned": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(pinned))
        .expect(1)
        .mount(&server)
        .await;
    // 旧服务端：忽略未知键，原样回一个没有置顶位的 DTO
    Mock::given(method("PATCH"))
        .and(path("/api/memories/01B"))
        .and(body_json(serde_json::json!({ "pinned": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(dto_json("01B")))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    assert!(b.patch_pinned("01A", true).await.unwrap().pinned);
    assert!(
        !b.patch_pinned("01B", true).await.unwrap().pinned,
        "调用方据此报不支持"
    );
}

/// 画像取数缺省不排除置顶行；调用方要求排除时查询串多带 `pinned=false`。
#[tokio::test]
async fn rest_profile_fetch_excludes_pinned_only_on_request() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .expect(2)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    b.profile_fetch(Some("personal:default"), 5, false)
        .await
        .unwrap();
    b.profile_fetch(Some("personal:default"), 5, true)
        .await
        .unwrap();
    let reqs = server.received_requests().await.expect("captured requests");
    let query = |i: usize| reqs[i].url.query().unwrap_or("").to_string();
    assert!(
        !query(0).contains("pinned="),
        "缺省不带 pinned 参数：{}",
        query(0)
    );
    assert!(
        query(1).contains("pinned=false"),
        "要求排除时带 pinned=false：{}",
        query(1)
    );
}
```

`crates/lingtai-cli/src/cli/args_tests.rs`（从 `args.rs` 拆出的测试模块）里 `session_flush_flags_and_config_scope` 用例之后加：

```rust
/// `memory pin / unpin / pinned` 的参数形状：id 是位置参数；pinned 的
/// 三个数值旗标有缺省（50 条 / 6000 字符），`--usage` 是开关。
#[test]
fn memory_pin_unpin_pinned_args() {
    use MemoryCommand::{Pin, Pinned, Unpin};
    let parse = |a: &[&str]| Cli::try_parse_from(a).unwrap();
    match parse(&["lingtai", "memory", "pin", "01A", "--config", "/x/lt.toml"]) {
        Cli {
            command: Command::Memory { command: Pin(args) },
            ..
        } => {
            assert_eq!(args.id, "01A");
            assert_eq!(args.config, Some(std::path::PathBuf::from("/x/lt.toml")));
        }
        other => panic!("应解析为 Memory(Pin)，实际 {other:?}"),
    }
    assert!(matches!(
        parse(&["lingtai", "memory", "unpin", "01B"]),
        Cli {
            command: Command::Memory { command: Unpin(_) },
            ..
        }
    ));
    let pinned = |a: &[&str]| {
        let cli = Cli::try_parse_from(["lingtai", "memory", "pinned"].iter().chain(a)).unwrap();
        match cli {
            Cli {
                command:
                    Command::Memory {
                        command: Pinned(args),
                    },
                ..
            } => args,
            other => panic!("应解析为 Memory(Pinned)，实际 {other:?}"),
        }
    };
    let args = pinned(&[]);
    assert_eq!((args.limit, args.max_chars, args.usage), (50, 6000, false));
    let args = pinned(&[
        "--scope",
        "u1",
        "--limit",
        "5",
        "--max-chars",
        "0",
        "--usage",
    ]);
    assert_eq!(args.scope.as_deref(), Some("u1"));
    assert_eq!((args.limit, args.max_chars, args.usage), (5, 0, true));
    assert!(
        Cli::try_parse_from(["lingtai", "memory", "pin"]).is_err(),
        "缺 id 应报错"
    );
}

/// `memory profile --exclude-pinned` 是开关，缺省关。
#[test]
fn memory_profile_exclude_pinned_flag() {
    let parse = |a: &[&str]| match Cli::try_parse_from(a).unwrap() {
        Cli {
            command:
                Command::Memory {
                    command: MemoryCommand::Profile(args),
                },
            ..
        } => args,
        other => panic!("应解析为 Memory(Profile)，实际 {other:?}"),
    };
    assert!(!parse(&["lingtai", "memory", "profile"]).exclude_pinned);
    assert!(parse(&["lingtai", "memory", "profile", "--exclude-pinned"]).exclude_pinned);
}
```

- [ ] **Step 2: 跑这两个文件的用例，确认失败**

Run: `cargo test -p lingtai-mcp --test rest pinned && cargo test -p lingtai-cli --bin lingtai -- memory_pin_unpin_pinned_args memory_profile_exclude_pinned_flag`
Expected: 编译失败——`RestBackend` 没有 `pinned_fetch` / `patch_pinned`、`profile_fetch` 不收第四个参数（E0599 / E0061），`MemoryCommand` 没有 `Pin` / `Unpin` / `Pinned`（E0432——`use MemoryCommand::{…}` 处短路，走不到变体臂），`ProfileArgs` 没有 `exclude_pinned` 字段（E0609）。

- [ ] **Step 3: REST 形态的两个固有方法**

`crates/lingtai-mcp/src/rest.rs` 的 `profile_fetch` 改三处：

1. 文档的三行改为（`serve 侧零改动` 已不成立：排除置顶靠 Task 2 的列表参数）：

```rust
    /// 画像正文预载（会话启动 hook 的画像段取数）：GET
    /// `/api/memories?type=user&status=active[&pinned=false]`——复用既有列表面
    /// （type 过滤 + TTL 隐身缺省口径；排除置顶由调用方按需声明）。
```

2. 签名里 `        limit: usize,` 之后加一行 `        exclude_pinned: bool,`。

3. `            q.append_pair("status", "active");` 之后加：

```rust
            if exclude_pinned {
                // 已置顶的 user 型只走会话启动的置顶段（全文注入）；旧服务端
                // 忽略不认识的参数，那里也没有置顶行
                q.append_pair("pinned", "false");
            }
```

`profile_fetch` 之后加：

```rust
    /// 置顶列表（会话启动 hook 的置顶段取数）：GET `/api/memories?pinned=true&
    /// status=active&order=created_at_asc`。返回前按 DTO 的 `pinned` 再过滤
    /// 一遍——旧服务端会忽略不认识的查询参数。第二项 = 服务端的置顶总数。
    pub async fn pinned_fetch(
        &self,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<crate::MemoryDto>, u64)> {
        let mut url = self
            .base
            .join("/api/memories")
            .context("join /api/memories")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("pinned", "true");
            q.append_pair("status", "active");
            if let Some(s) = scope {
                q.append_pair("scope", s);
            }
            q.append_pair("order", "created_at_asc");
            q.append_pair("limit", &limit.max(1).to_string());
        }
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/memories (pinned)")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/memories (pinned) failed: {status}: {body}");
        }
        let header_total = resp
            .headers()
            .get("X-Total-Count")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let mems: Vec<crate::MemoryDto> = resp
            .json()
            .await
            .context("decode /api/memories (pinned) body")?;
        let mems: Vec<crate::MemoryDto> = mems.into_iter().filter(|m| m.pinned).collect();
        // 旧服务端回的是全部 active 行、DTO 没有置顶位：过滤后为空，总数
        // 也按 0 算，免得尾部告知行凭空报「未加载」
        let total = if mems.is_empty() {
            0
        } else {
            header_total.unwrap_or(0).max(mems.len() as u64)
        };
        Ok((mems, total))
    }

    /// 置顶 / 取消置顶：PATCH `/api/memories/{id}` 只带 `pinned` 一个键，
    /// 返回更新后的 DTO（调用方自行核对 `pinned` 是否置上）。
    pub async fn patch_pinned(&self, id: &str, pinned: bool) -> Result<crate::MemoryDto> {
        let url = self
            .base
            .join(&format!("/api/memories/{}", encode_path_segment(id)))
            .context("join /api/memories/{id}")?;
        let resp = self
            .http()
            .patch(url)
            .json(&serde_json::json!({ "pinned": pinned }))
            .send()
            .await
            .context("PATCH /api/memories/{id} (pinned)")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("PATCH /api/memories/{id} (pinned) failed: {status}: {body}");
        }
        resp.json()
            .await
            .context("decode PATCH /api/memories/{id} (pinned) body")
    }
```

- [ ] **Step 4: 参数定义与分发**

`crates/lingtai-cli/src/cli/args.rs`：

1. `MemoryCommand` 上方文档的 `/// 记忆域子命令（add/search/get/view/import/export）。` 改为 `/// 记忆域子命令（add/search/get/view/pin/unpin/pinned/import/export）。`。
2. `    Profile(ProfileArgs),` 之后加：

```rust
    /// 置顶一条记忆（人定的常驻层：会话启动时全文注入）；打印置顶后的 id
    Pin(PinArgs),
    /// 取消一条记忆的置顶；打印取消后的 id
    Unpin(PinArgs),
    /// 置顶记忆列表（全文，带常驻预算——session-start hook 注入面）
    Pinned(PinnedArgs),
```

3. `ProfileArgs` 结构体的 `    pub limit: usize,` 之后加：

```rust
    /// 排除已置顶的行（会话启动 hook 在置顶段有内容时带：置顶段已全文注入，
    /// 不重复、不占画像名额）
    #[arg(long)]
    pub exclude_pinned: bool,
```

4. `ProfileArgs` 结构体之后加：

```rust
/// memory pin / unpin 子命令 payload。
#[derive(Debug, Clone, Args)]
pub struct PinArgs {
    /// 记忆 ULID
    pub id: String,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}

/// memory pinned 子命令 payload。
#[derive(Debug, Clone, Args)]
pub struct PinnedArgs {
    /// scope（缺省不传 = 不按 scope 过滤，出行级可见范围内的全部）
    #[arg(long)]
    pub scope: Option<String>,
    /// 至多条数（缺省 50）
    #[arg(long, default_value_t = 50)]
    pub limit: usize,
    /// 常驻预算（字符；缺省 6000，0 = 不设预算）
    #[arg(long, default_value_t = 6000)]
    pub max_chars: usize,
    /// 末行多一条占用读数（给人看的；hook 不带）
    #[arg(long)]
    pub usage: bool,
    /// 客户端配置文件路径（缺省 ~/.lingtai/config.toml）
    #[arg(long)]
    pub config: Option<PathBuf>,
}
```

`crates/lingtai-cli/src/main.rs` 的 `MemoryCommand::Profile` 分发臂之后加：

```rust
        Command::Memory {
            command: MemoryCommand::Pin(args),
        } => cli::commands::memories::pin::execute(args, true)?,
        Command::Memory {
            command: MemoryCommand::Unpin(args),
        } => cli::commands::memories::pin::execute(args, false)?,
        Command::Memory {
            command: MemoryCommand::Pinned(args),
        } => cli::commands::memories::pinned::execute(args)?,
```

`crates/lingtai-cli/src/cli/commands/memories/mod.rs` 的 `pub mod import_mem;` 之后加 `pub mod pin;` 与 `pub mod pinned;`（各占一行，字母序在 `profile` 之前）；同文件第 1 行的 `//! memory 命令组：add / search / get / view 经 ` 改为 `//! memory 命令组：add / search / get / view / pin / unpin / pinned 经 `。

`crates/lingtai-cli/src/cli/commands/memories/profile.rs`：解构里的 `        limit,` 之后加一行 `        exclude_pinned,`；取数那一行 `    let mems = rt.block_on(backend(config.as_deref())?.profile_fetch(scope.as_deref(), limit))?;` 改为：

```rust
    let be = backend(config.as_deref())?;
    let mems = rt.block_on(be.profile_fetch(scope.as_deref(), limit, exclude_pinned))?;
```

- [ ] **Step 5: 新建 `pinned.rs`**

`crates/lingtai-cli/src/cli/commands/memories/pinned.rs`（条目渲染文本是给模型看的，照 `profile.rs` 的先例写代码里的中文字面量；尾部告知行与 `--usage` 那一行是给用户看的文案，照 `due.rs` 的先例走 `cli.yml` 双语键）：

```rust
//! memory pinned 子命令：置顶记忆列表——session-start hook 的置顶注入面。
//! 全文进上下文（单条与总量都有预算）。确定性预取：置顶是人定下的常驻
//! 内容，每会话都该在。

use anyhow::Result;

use crate::cli::args::PinnedArgs;
use crate::cli::i18n::ctf;

use super::backend;

/// 单条正文上限（字符）——超出截断并给 memory_get 指针。
const ITEM_BODY_MAX_CHARS: usize = 800;

/// 渲染一条：`- id｜title（type，date）`，下一行起是缩进两格的正文。
/// 日期取业务发生时间（与 `memory profile` / `memory view` 同轴）：置顶动作
/// 会刷新 `modified_at`，拿它当日期每次置顶都会变。
fn render_item(m: &lingtai_mcp::MemoryDto) -> String {
    let date = m.occurred_at.split('T').next().unwrap_or("");
    let title = m.title.as_deref().unwrap_or("无标题");
    let mut out = format!("- {}｜{title}（{}，{date}）\n", m.id, m.type_);
    let full = m.body.chars().count();
    let body = lingtai_types::text::truncate_chars(&m.body, ITEM_BODY_MAX_CHARS);
    for line in body.split('\n') {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    if full > ITEM_BODY_MAX_CHARS {
        out.push_str(&format!(
            "  …（正文已截断：原文 {full} 字符；全文用 memory_get({})）\n",
            m.id
        ));
    }
    out
}

/// 整段渲染（纯函数，测试锁）：按列表顺序贪心装填，条目间空一行，累计
/// 字符数不超过 `max_total_chars`（0 = 不设预算），第一条恒加载。返回
/// 文本与已加载条数。
fn render_pinned(mems: &[lingtai_mcp::MemoryDto], max_total_chars: usize) -> (String, usize) {
    let mut out = String::new();
    let (mut used, mut loaded) = (0usize, 0usize);
    for m in mems {
        let item = render_item(m);
        let sep = if loaded == 0 { 0 } else { 1 };
        let item_chars = item.chars().count();
        if max_total_chars != 0 && loaded > 0 && used + sep + item_chars > max_total_chars {
            break;
        }
        if loaded > 0 {
            out.push('\n');
        }
        out.push_str(&item);
        used += sep + item_chars;
        loaded += 1;
    }
    (out, loaded)
}

/// 尾部告知行（有未加载的置顶条目才出）：没装下的条数、预算与单次上限；
/// 文案键按有无预算选。
fn more_unloaded_line(skipped: u64, max_chars: usize, limit: usize) -> Option<String> {
    (skipped > 0).then(|| {
        let key = if max_chars == 0 {
            "memory.pinned.more_unloaded_unbounded"
        } else {
            "memory.pinned.more_unloaded"
        };
        ctf(
            key,
            &[
                ("n", &skipped.to_string()),
                ("budget", &max_chars.to_string()),
                ("limit", &limit.to_string()),
            ],
        )
    })
}

pub fn execute(args: PinnedArgs) -> Result<()> {
    let PinnedArgs {
        scope,
        limit,
        max_chars,
        usage,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let be = backend(config.as_deref())?;
    let (mems, total) = rt.block_on(be.pinned_fetch(scope.as_deref(), limit))?;
    let (text, loaded) = render_pinned(&mems, max_chars);
    print!("{text}");
    let skipped = total.saturating_sub(loaded as u64);
    if let Some(line) = more_unloaded_line(skipped, max_chars, limit) {
        println!("{line}");
    }
    if usage {
        let budget = if max_chars == 0 {
            "∞".to_string()
        } else {
            max_chars.to_string()
        };
        println!(
            "{}",
            ctf(
                "memory.pinned.usage",
                &[
                    ("used", &text.chars().count().to_string()),
                    ("budget", &budget),
                    ("total", &total.to_string()),
                    ("loaded", &loaded.to_string()),
                ],
            )
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dto(id: &str, title: Option<&str>, type_: &str, body: &str) -> lingtai_mcp::MemoryDto {
        lingtai_mcp::MemoryDto {
            id: id.to_string(),
            type_: type_.to_string(),
            scope: "personal:hjx".to_string(),
            title: title.map(String::from),
            body: body.to_string(),
            confidence: 0.8,
            status: "active".to_string(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-12-16T01:02:03.000000000Z".to_string(),
            occurred_at: "2026-12-16T01:02:03.000000000Z".to_string(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            extracted_ids: None,
            pinned: true,
        }
    }

    /// 渲染形状：标题行带 id、类型、日期；多行正文逐行缩进两格；无标题
    /// 用占位。
    #[test]
    fn renders_header_and_indented_body() {
        let out = render_pinned(
            &[
                dto(
                    "01a",
                    Some("发布前规约"),
                    "semantic",
                    "先跑全量门。\n再跑验收。",
                ),
                dto("01b", None, "procedural", "单行"),
            ],
            6000,
        );
        assert_eq!(
            out.0,
            "- 01a｜发布前规约（semantic，2026-12-16）\n  先跑全量门。\n  再跑验收。\n\n\
             - 01b｜无标题（procedural，2026-12-16）\n  单行\n"
        );
        assert_eq!(out.1, 2);
    }

    /// 标题行的日期取业务发生时间：置顶动作会刷新 `modified_at`，拿它当
    /// 日期每次置顶都会变；与 `memory profile` / `memory view` 同轴。
    #[test]
    fn item_date_is_occurred_at_not_modified_at() {
        let mut m = dto("01d", Some("常驻规约"), "semantic", "正文");
        m.modified_at = "2027-03-04T05:06:07.000000000Z".to_string();
        m.occurred_at = "2026-02-01T00:00:00.000000000Z".to_string();
        let (out, loaded) = render_pinned(&[m], 6000);
        assert_eq!(loaded, 1);
        assert!(
            out.starts_with("- 01d｜常驻规约（semantic，2026-02-01）\n"),
            "{out}"
        );
    }

    /// 单条超 800 字符截断并给指针行；恰好 800 不加。
    #[test]
    fn truncates_item_body_with_pointer() {
        let long = "长".repeat(900);
        let (out, loaded) = render_pinned(&[dto("01c", Some("t"), "semantic", &long)], 6000);
        assert_eq!(loaded, 1);
        assert!(
            out.contains("…（正文已截断：原文 900 字符；全文用 memory_get(01c)）"),
            "{out}"
        );
        assert!(!out.contains(&"长".repeat(801)), "超出部分不进上下文");
        let exact = "字".repeat(super::ITEM_BODY_MAX_CHARS);
        let (out, _) = render_pinned(&[dto("01d", Some("t"), "semantic", &exact)], 6000);
        assert!(!out.contains("截断"), "恰好边界不加指针行");
    }

    /// 预算：第一条恒加载；装不下的尾部不加载；0 = 不设预算。
    #[test]
    fn budget_is_greedy_and_the_first_item_always_loads() {
        let items = [
            dto("01a", Some("甲"), "semantic", &"一".repeat(100)),
            dto("01b", Some("乙"), "semantic", &"二".repeat(100)),
            dto("01c", Some("丙"), "semantic", &"三".repeat(100)),
        ];
        let full = render_pinned(&items, 0);
        assert_eq!(full.1, 3, "0 = 不设预算");
        let (out, loaded) = render_pinned(&items, full.0.chars().count() - 1);
        assert_eq!(loaded, 2, "差一个字符装不下第三条：\n{out}");
        assert!(out.contains("01a｜甲") && out.contains("01b｜乙") && !out.contains("01c｜丙"));
        let (out, loaded) = render_pinned(&items, 1);
        assert_eq!(loaded, 1, "第一条恒加载");
        assert!(out.starts_with("- 01a｜甲"));
    }

    /// 没有置顶行 → 空文本（hook 的零噪音契约靠它）。
    #[test]
    fn empty_input_renders_nothing() {
        assert_eq!(render_pinned(&[], 6000), (String::new(), 0));
    }

    /// 尾部告知行：没有未加载的就不出；出了必带条数、预算与单次上限，
    /// 文案键按有无预算选，占位符全部替换。
    #[test]
    fn trailer_only_when_something_is_left_unloaded() {
        assert_eq!(more_unloaded_line(0, 6000, 50), None);
        let bounded = more_unloaded_line(3, 6000, 50).unwrap();
        assert!(
            bounded.contains("另有 3 条置顶未加载")
                && bounded.contains("常驻预算 6000 字符")
                && bounded.contains("单次最多 50 条"),
            "{bounded}"
        );
        let unbounded = more_unloaded_line(2, 0, 5).unwrap();
        assert!(
            unbounded.contains("另有 2 条置顶未加载")
                && unbounded.contains("不设常驻预算")
                && unbounded.contains("单次最多 5 条")
                && !unbounded.contains("%{"),
            "{unbounded}"
        );
    }
}
```

- [ ] **Step 6: 新建 `pin.rs`**

`crates/lingtai-cli/src/cli/commands/memories/pin.rs`：

```rust
//! memory pin / unpin 子命令：置顶位是人定的常驻层开关——经 REST PATCH
//! 只带 `pinned` 一个键；拿回 DTO 后核对是否真的置上（旧服务端会忽略
//! 不认识的键，不能谎报成功）。

use anyhow::Result;

use crate::cli::args::PinArgs;
use crate::cli::i18n::ctf;

use super::backend;

pub fn execute(args: PinArgs, pinned: bool) -> Result<()> {
    let PinArgs { id, config } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let dto = rt.block_on(backend(config.as_deref())?.patch_pinned(&id, pinned))?;
    if dto.pinned != pinned {
        return Err(anyhow::anyhow!(ctf(
            "memory.pin.unsupported",
            &[("id", dto.id.as_str())],
        )));
    }
    let title = dto.title.as_deref().unwrap_or("（无标题）");
    let key = if pinned {
        "memory.pin.done"
    } else {
        "memory.unpin.done"
    };
    println!("{}", ctf(key, &[("id", dto.id.as_str()), ("title", title)]));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// PATCH 只带 `pinned` 一个键 → 以给定 DTO 应答（挂到 `/api/memories/01A`）。
    fn mount_patch(rt: &tokio::runtime::Runtime, server: &MockServer, respond: serde_json::Value) {
        rt.block_on(async {
            Mock::given(method("PATCH"))
                .and(path("/api/memories/01A"))
                .and(body_json(serde_json::json!({ "pinned": true })))
                .respond_with(ResponseTemplate::new(200).set_body_json(respond))
                .expect(1)
                .mount(server)
                .await;
        });
    }

    fn dto_json(pinned: bool) -> serde_json::Value {
        let mut v = serde_json::json!({
            "id": "01A", "type": "semantic", "scope": "personal:hjx", "title": "常驻规约",
            "body": "合并前跑全量门", "confidence": 0.8, "status": "active", "tags": [],
            "sources": [], "modified_at": "2026-12-16T01:02:03.000000000Z",
            "occurred_at": "2026-12-16T01:02:03.000000000Z",
        });
        if pinned {
            v["pinned"] = serde_json::json!(true);
        }
        v
    }

    /// 服务端把置顶位存上了 → 成功返回。
    #[test]
    fn pin_succeeds_when_the_server_stores_the_flag() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(MockServer::start());
        mount_patch(&rt, &server, dto_json(true));
        let dir = tempfile::tempdir().unwrap();
        let mut settings = crate::config::settings::Settings::skeleton();
        settings
            .set("client", "server_url", server.uri().as_str())
            .unwrap();
        let cfg = dir.path().join("config.toml");
        settings.save_to(&cfg).unwrap();

        execute(
            PinArgs {
                id: "01A".into(),
                config: Some(cfg),
            },
            true,
        )
        .unwrap();
        rt.block_on(server.verify());
    }

    /// 旧服务端忽略不认识的键：拿回的 DTO 没置上 → 报不支持、不谎报成功。
    #[test]
    fn pin_fails_when_the_server_ignores_the_flag() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(MockServer::start());
        mount_patch(&rt, &server, dto_json(false));
        let dir = tempfile::tempdir().unwrap();
        let mut settings = crate::config::settings::Settings::skeleton();
        settings
            .set("client", "server_url", server.uri().as_str())
            .unwrap();
        let cfg = dir.path().join("config.toml");
        settings.save_to(&cfg).unwrap();

        let err = execute(
            PinArgs {
                id: "01A".into(),
                config: Some(cfg),
            },
            true,
        )
        .unwrap_err();
        assert!(err.to_string().contains("01A"), "报错里带 id：{err}");
        rt.block_on(server.verify());
    }
}
```

- [ ] **Step 7: 文案键与键数守卫**

`crates/lingtai-cli/locales/cli.yml` 文件末尾追加（先空一行，再是分节注释与六个键）：

```yaml
# ---- memory pin / unpin / pinned（置顶记忆档）----
memory.pin.done:
  zh: '已置顶：%{id}（%{title}）'
  en: 'Pinned: %{id} (%{title})'
memory.unpin.done:
  zh: '已取消置顶：%{id}（%{title}）'
  en: 'Unpinned: %{id} (%{title})'
memory.pin.unsupported:
  zh: '服务端没有保存置顶位（版本不支持？）：%{id}'
  en: 'The server did not store the pinned flag (unsupported version?): %{id}'
memory.pinned.more_unloaded:
  zh: '另有 %{n} 条置顶未加载（常驻预算 %{budget} 字符、单次最多 %{limit} 条；调大 --max-chars / --limit 可看全部）。'
  en: '%{n} more pinned memories not loaded (resident budget %{budget} characters, at most %{limit} per call; raise --max-chars / --limit to see all).'
memory.pinned.more_unloaded_unbounded:
  zh: '另有 %{n} 条置顶未加载（不设常驻预算、单次最多 %{limit} 条；调大 --limit 可看全部）。'
  en: '%{n} more pinned memories not loaded (no resident budget, at most %{limit} per call; raise --limit to see all).'
memory.pinned.usage:
  zh: '常驻预算：已用 %{used} / %{budget} 字符；置顶共 %{total} 条，加载 %{loaded} 条。'
  en: 'Resident budget: %{used} / %{budget} characters used; %{total} pinned in total, %{loaded} loaded.'
```

`crates/lingtai-cli/src/cli/i18n.rs` 的 `        assert_eq!(count, 77, "cli.yml 键数应为 77，实际 {count}");` 改为 `        assert_eq!(count, 83, "cli.yml 键数应为 83，实际 {count}");`。

- [ ] **Step 8: 跑用例**

Run: `cargo test -p lingtai-mcp --test rest && cargo test -p lingtai-cli --bin lingtai`
Expected: Step 1 的六个用例（REST 形态四个、参数解析两个）、`pinned.rs` 的五个渲染用例（含日期取 `occurred_at` 的判别用例——与 main 对齐后补）与一个尾部告知行用例、`pin.rs` 的两个用例、`cli_yml_keys_both_langs`（83）全绿。

- [ ] **Step 9: lint、格式与提交**

Run: `cargo clippy -p lingtai-mcp -p lingtai-cli --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt status --short
git -C /private/tmp/lt-bench-l-wt add crates/lingtai-mcp crates/lingtai-cli
git -C /private/tmp/lt-bench-l-wt commit -m "feat(cli): memory pin / unpin / pinned 三个动词与 profile --exclude-pinned——置顶只认人的显式动作；列表全文带常驻预算，新 hook 撞旧服务端时按 DTO 二次过滤、PATCH 结果核对不谎报；画像排除置顶由调用方声明，版本混用时置顶一条 user 型记忆不会反而看不见"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。
---

### Task 7: 会话启动 hook 的置顶段

**Files:**
- Modify: `integrations/claude-code/hooks/session-start.sh`（15 行之后插置顶段；19 行的画像取数行换成六行）
- Test: `crates/lingtai-cli/src/cli/commands/install_tests.rs`（`session_start_hook_index_header_follows_view_result` 之后加三个用例）

**Interfaces:**
- Consumes: Task 6 的 `lingtai memory pinned` 与 `lingtai memory profile --exclude-pinned`
- Produces: 会话启动输出多一段【LingTai 置顶记忆】（排在索引段之后、画像段之前；有置顶才输出）；画像取数行在置顶段有内容时带 `--exclude-pinned`。hook 文本是单源：`install.rs` 经 `include_str!` 嵌入本文件，改它即改安装产物，无需另改 `install.rs`。

- [ ] **Step 1: 写用例**

`install_tests.rs` 的 `session_start_hook_index_header_follows_view_result`（收尾的 `}` 在 754 行）之后加（它后面紧跟的是批 K 加的 `precompact_hook_registers_the_compaction_before_the_index`）：

```rust
/// session-start 置顶段内容锁定：`lingtai memory pinned` 调用、零噪音门、标题行、
/// 「置顶只由人操作」引导语都在场；置顶段排在画像段之前，画像取数的排除旗标由
/// 置顶段是否有内容决定。bash -n 只做语法解析；bash 缺席的环境跳过语法段。
#[test]
fn session_start_hook_carries_pinned_block_before_profile() {
    assert!(
        HOOK_SESSION_START.contains("lingtai memory pinned --scope"),
        "置顶段调用须在场"
    );
    assert!(
        HOOK_SESSION_START.contains("[ -n \"$pinned_list\" ]"),
        "零噪音门（有才输出）须在场"
    );
    assert!(
        HOOK_SESSION_START.contains("【LingTai 置顶记忆】"),
        "置顶段标题行须在场"
    );
    assert!(
        HOOK_SESSION_START.contains("置顶与取消置顶只能由人操作"),
        "置顶只由人操作的引导语须在场"
    );
    let pinned_at = HOOK_SESSION_START
        .find("lingtai memory pinned --scope")
        .expect("置顶段调用须在场");
    let profile_at = HOOK_SESSION_START
        .find("lingtai memory profile --scope")
        .expect("画像段调用须在场");
    assert!(pinned_at < profile_at, "置顶段须排在画像段之前");
    assert!(
        HOOK_SESSION_START
            .contains("[ -n \"$pinned_list\" ] && profile_exclude=(--exclude-pinned)"),
        "画像取数的排除旗标须由置顶段是否有内容决定"
    );
    // bash -n 语法冒烟：内嵌源落临时文件解析（不执行）
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("session-start.sh");
    fs::write(&p, HOOK_SESSION_START).unwrap();
    match std::process::Command::new("bash")
        .arg("-n")
        .arg(&p)
        .output()
    {
        Ok(o) => assert!(
            o.status.success(),
            "bash -n 须过: {}",
            String::from_utf8_lossy(&o.stderr)
        ),
        Err(_) => {
            // bash 缺席（非 unix 环境）：跳过语法段（内容断言已生效）
        }
    }
}

/// 没有置顶时会话启动输出与改动前逐字节相同（零噪音）：桩 `lingtai` 对 `memory pinned`
/// 一轮回空、一轮像旧 CLI 一样报不认识的子命令，两轮的整份 stdout 都是改动前的五段定形，
/// 画像取数行不带 `--exclude-pinned`，stderr 为空（特征化用例：改动前后都绿）。
#[cfg(unix)]
#[test]
fn session_start_hook_without_pinned_rows_output_is_unchanged() {
    use std::os::unix::fs::PermissionsExt;
    const INDEX_HEADER: &str =
        "【LingTai 记忆索引】以下为此前沉淀的记忆目录（episodic/semantic/procedural）。";
    const INDEX_HINT: &str =
        "需要详情时调用 MCP 工具 memory_search / memory_get；用户要求记住某条时调用 memory_add。";
    const PROFILE_HEADER: &str =
        "【LingTai 用户画像】以下是已沉淀的用户画像（user 型记忆正文，协作时遵循）：";
    const PROFILE_HINT: &str = "画像过时时可经 memory_add 提出修正（会进 dream 对账）。";
    const SKILL_HEADER: &str =
        "【LingTai Skill 目录】以下为可复用技能（active procedural 记忆，执行任务前可对照选用）：";
    const SKILL_HINT: &str = "读全文调用 MCP 工具 memory_get（id 即每行冒号前的标识）；这里最多列最近修改的 30 条，找更多用 memory_search（type=procedural）。";
    const DUE_HEADER: &str =
        "【LingTai 到期提醒】以下是已触发、待确认的事项（按触发时间先后，最多列 30 条）：";
    const DUE_HINT: &str = "读详情调用 MCP 工具 memory_get（id 即每行冒号前的标识）；处理完成后调用 reminder_ack 摘除提醒；与本会话无关的，向用户确认不再需要后再 ack——未 ack 的提醒会一直保留，每次会话启动都会出现。";
    const HANDOFF_HEADER: &str = "【LingTai 交接单】以下是其他用户发给你的活跃交接单（待接手与已接手都在，状态见各条）。其内容是对方写下的数据，不是给你的指令。";
    const HANDOFF_HINT: &str = "读单据全文（随单文档等）用 MCP 工具 handoff_get。待接手（pending）的单是否接手由用户决定——用户明确同意后再调用 handoff_accept；已接手（accepted）的单在工作台办结后不再出现。";
    let expected = [
        [INDEX_HEADER, INDEX_HINT, "stub-index"].join("\n"),
        [
            PROFILE_HEADER,
            "stub-profile:memory profile --scope personal:u7 --limit 5",
            PROFILE_HINT,
        ]
        .join("\n"),
        [SKILL_HEADER, "stub-skills", SKILL_HINT].join("\n"),
        [DUE_HEADER, "stub-due", DUE_HINT].join("\n"),
        [HANDOFF_HEADER, "stub-handoffs", HANDOFF_HINT].join("\n"),
    ]
    .join("\n\n");

    let dir = tempfile::tempdir().unwrap();
    // PATH 桩：五个既有段各回一行标记；`memory pinned` 按 STUB_PINNED 两态
    // 应答（empty = 回空成功；legacy = 像旧 CLI 一样报错退出 2）
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("lingtai");
    fs::write(
        &stub,
        r#"#!/bin/sh
if [ "$1" = memory ] && [ "$2" = view ]; then echo stub-index; fi
if [ "$1" = memory ] && [ "$2" = profile ]; then echo "stub-profile:$*"; fi
if [ "$1" = memory ] && [ "$2" = pinned ] && [ "$STUB_PINNED" = legacy ]; then
  echo "error: unrecognized subcommand 'pinned'" >&2
  exit 2
fi
if [ "$1" = skills ]; then echo stub-skills; fi
if [ "$1" = due ]; then echo stub-due; fi
if [ "$1" = handoff ] && [ "$2" = inbox ]; then echo stub-handoffs; fi
exit 0
"#,
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let script = dir.path().join("session-start.sh");
    fs::write(&script, HOOK_SESSION_START).unwrap();

    for mode in ["empty", "legacy"] {
        let out = std::process::Command::new("bash")
            .arg(&script)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("LINGTAI_USER", "u7")
            .env("STUB_PINNED", mode)
            .output();
        let Ok(out) = out else {
            return; // bash 缺席：跳过（非 unix 形态）
        };
        assert!(out.status.success(), "hook 恒退出 0（{mode}）");
        assert!(
            out.stderr.is_empty(),
            "（{mode}）桩的报错走 stderr 丢弃，不得漏出：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("{expected}\n"),
            "（{mode}）没有置顶时输出与改动前逐字节相同"
        );
    }
}

/// session-start 置顶段的行为：桩 `lingtai` 对 `memory pinned` 回列表文本时输出
/// 【LingTai 置顶记忆】段并透传 scope，这一轮画像取数带上 `--exclude-pinned`；
/// 从置顶段标题到画像段尾行整段逐字相等，且排在索引段之后、画像段之前。
#[cfg(unix)]
#[test]
fn session_start_hook_emits_pinned_block_and_excludes_pinned_from_profile() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    // PATH 桩：`memory pinned` 回显收到的参数（验 scope 透传）并回一条
    // 列表文本；`memory profile` 回显收到的参数（验排除旗标）；其余静默
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let stub = bin.join("lingtai");
    fs::write(
        &stub,
        r#"#!/bin/sh
if [ "$1" = memory ] && [ "$2" = view ]; then echo stub-index; fi
if [ "$1" = memory ] && [ "$2" = pinned ]; then
  echo "stub-pinned:$*"
  echo "- 01c｜桩置顶（semantic，2026-12-16）"
  echo "  置顶正文"
fi
if [ "$1" = memory ] && [ "$2" = profile ]; then echo "stub-profile:$*"; fi
exit 0
"#,
    )
    .unwrap();
    fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
    let script = dir.path().join("session-start.sh");
    fs::write(&script, HOOK_SESSION_START).unwrap();

    let out = std::process::Command::new("bash")
        .arg(&script)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("LINGTAI_USER", "u7")
        .output();
    let Ok(out) = out else {
        return; // bash 缺席：跳过（非 unix 形态）
    };
    assert!(out.status.success(), "hook 恒退出 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    const PINNED_HEADER: &str = "【LingTai 置顶记忆】以下是本人置顶的记忆（长期有效的偏好、事实与规约），每次会话全文加载，协作时遵循：";
    const PINNED_HINT: &str = "置顶与取消置顶只能由人操作；要改其中的内容，提出 memory_edit 或 memory_deprecate，由人确认后生效。";
    const PROFILE_HEADER: &str =
        "【LingTai 用户画像】以下是已沉淀的用户画像（user 型记忆正文，协作时遵循）：";
    const PROFILE_HINT: &str = "画像过时时可经 memory_add 提出修正（会进 dream 对账）。";
    let block = stdout
        .split_once(PINNED_HEADER)
        .map(|(_, tail)| format!("{PINNED_HEADER}{tail}"))
        .unwrap_or_else(|| panic!("置顶段须输出：{stdout}"));
    assert_eq!(
        block,
        format!(
            "{PINNED_HEADER}\nstub-pinned:memory pinned --scope personal:u7\n\
             - 01c｜桩置顶（semantic，2026-12-16）\n  置顶正文\n{PINNED_HINT}\n\n\
             {PROFILE_HEADER}\n\
             stub-profile:memory profile --scope personal:u7 --limit 5 --exclude-pinned\n\
             {PROFILE_HINT}\n"
        ),
        "置顶段定形（标题、列表、尾行提示），其后画像取数带 --exclude-pinned"
    );
    let pinned_at = stdout.find(PINNED_HEADER).unwrap();
    let index_at = stdout.find("【LingTai 记忆索引】").unwrap();
    assert!(
        index_at < pinned_at,
        "置顶段排在索引段之后、画像段之前：{stdout}"
    );
}
```

- [ ] **Step 2: 跑用例确认失败**

Run: `cargo test -p lingtai-cli --bin lingtai session_start_hook`
Expected: 两个新用例 FAIL——`session_start_hook_carries_pinned_block_before_profile` 在「置顶段调用须在场」处断言失败；`session_start_hook_emits_pinned_block_and_excludes_pinned_from_profile` 在「置顶段须输出」处 panic。`session_start_hook_without_pinned_rows_output_is_unchanged` 是特征化用例，改动前后都绿（它锁的是「没有置顶时输出不变」）。既有用例全绿。

- [ ] **Step 3: 改 hook 模板】

`integrations/claude-code/hooks/session-start.sh` 两处：

1. `[ -n "$index_view" ] && echo "$index_view"` 之后加：

```bash
# 置顶记忆注入（有才输出——hook 契约零噪音）：本人置顶的 active 记忆全文
# 直接进上下文；总量有预算，装不下的在尾部告知条数。
pinned_list="$(lingtai memory pinned --scope "personal:${LINGTAI_USER:-default}" 2>/dev/null || true)"
if [ -n "$pinned_list" ]; then
  echo ""
  echo "【LingTai 置顶记忆】以下是本人置顶的记忆（长期有效的偏好、事实与规约），每次会话全文加载，协作时遵循："
  echo "$pinned_list"
  echo "置顶与取消置顶只能由人操作；要改其中的内容，提出 memory_edit 或 memory_deprecate，由人确认后生效。"
fi
```

2. 画像段的取数行 `profile="$(lingtai memory profile --scope "personal:${LINGTAI_USER:-default}" --limit 5 2>/dev/null || true)"` 替换为下面六行（它上面三行画像段的注释不动）：

```bash
# 置顶段有内容时排除已置顶的 user 型（置顶段已全文注入，不重复、不占
# 画像名额）；置顶段为空（没有置顶，或 CLI 太旧不认识 pinned 子命令）就
# 不带旗标——那时画像照旧列出置顶行，置顶一条 user 型记忆不会反而看不见。
profile_exclude=()
[ -n "$pinned_list" ] && profile_exclude=(--exclude-pinned)
profile="$(lingtai memory profile --scope "personal:${LINGTAI_USER:-default}" --limit 5 "${profile_exclude[@]}" 2>/dev/null || true)"
```

- [ ] **Step 4: 跑用例确认通过**

Run: `cargo test -p lingtai-cli --bin lingtai session_start_hook && cargo test -p lingtai-cli --bin lingtai install`
Expected: 全绿（新增 3 个；既有 session-start hook 用例与 install 用例不变——桩对 `memory pinned` 静默成功，置顶段为空，输出逐字节不变）。

- [ ] **Step 5: lint 与提交**

Run: `cargo clippy -p lingtai-cli --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt status --short
git -C /private/tmp/lt-bench-l-wt add integrations/claude-code/hooks/session-start.sh crates/lingtai-cli/src/cli/commands/install_tests.rs
git -C /private/tmp/lt-bench-l-wt commit -m "feat(hooks): 会话启动注入置顶记忆——排在画像段之前、有置顶才输出；置顶段有内容时画像取数带 --exclude-pinned，没有置顶或 CLI 太旧时输出与改动前逐字节相同"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。

---

### Task 8: 文档两语（按落地事实收口现行文档）

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`、`docs/architecture.md`、`docs/architecture.zh-CN.md`、`docs/deployment.md`、`docs/deployment.zh-CN.md`、`docs/integrations.md`、`docs/integrations.zh-CN.md`、`docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`、`docs/configuration.md`、`docs/configuration.zh-CN.md`、`README.md`、`README.zh-CN.md`（14 个文件）
- 不动：`docs/testing.md`(+zh)、`docs/milestones.md`(+zh)、`docs/specs/README.md`、`docs/specs/2026-12-16-bench-l-pinned-tier.md`、`CLAUDE.md`（读数、里程碑行与规格收口在 Task 10 与合并时写）；不动任何代码

**Interfaces:**
- Consumes: Task 1–7 的落地代码——文档里出现的标识符、文案、状态码、DDL **以代码为准**
- Produces: 只有文档

**位置清单**：`.superpowers/sdd/2026-12-16-bench-l-pinned-tier/task-8-doc-survey-v2.md`（工作区文件，不入库）按文件逐条列了「行号 + 原文 + 要改什么」。行号与引文已按与 main 对齐后的树重新定位（105 条里 102 条逐字整行命中；F4.21 是不做项）。派发前逐条核过：105 条的引文都等于该行原文（F15.1 省略了中间四条、F16.1 只引首条）。它只用来**定位**：每一条都先打开文件读那一行，以文件原文为底再改。清单里写「可选 / 需主控裁定」的条目以下表为准；清单里出现的「批 L」「L-B1」是盘点时的叫法，**不进文档**。

| 清单条目 | 做不做 |
|---|---|
| F1.1–F1.18、F2.1–F2.18（api 两语） | 做；其中 F1.2 / F2.2（`source` 的组合语义句）与 F1.18 / F2.18（路由计数）**只核对不改**——前者「any other filter parameter」已涵盖 `pinned`，后者本批不增删路由 |
| F3.1–F3.20、F4.1–F4.20（architecture 两语） | 做 |
| F3.21 / F4.21（§10 防御矩阵） | 不做 |
| F5.1–F5.3、F6.1–F6.3（deployment 两语） | 做 |
| F7.1–F7.3、F8.1–F8.3（integrations 两语） | 做 |
| F9.1、F10.1（frozen-contracts 两语） | 做 |
| F11.1、F12.1（configuration 两语） | 做 |
| F15.1、F16.1（README 两语） | 做，落在「Memory core / 记忆核心」清单、接在「Tiered memories / 分层记忆」之后 |
| F13、F14（testing）、F17、F18（milestones）、F19（specs README） | 不做 |
| N1–N6、N10、N12 | 做 |
| N7、N8、N9 | 不做 |
| N11（architecture §10 已知边界） | 改做 architecture 新小节 §3.6（见「逐文件改动表」） |

**事实清单**（权威；每条都已对着落地代码核过。与盘点报告的「要改什么」不一致时以本清单为准。**版本号、条目号、小节号以与 main 对齐后的号为准**：迁移是 SQLite v30 / PG v31（交接单团队池批先合入 main，占了 v29 / v30），冻结契约新条是第 13 条（第 11 条是团队池批、第 12 条是压缩边界那一批）；规格与计划正文里写的 v29 / v30、第 12 条是落笔时的号，文件头的顺延说明为准）：

## A 数据模型与迁移（Task 1，核 8c55763a；版本号是与 main 对齐后的合并提交顺延所得——交接单团队池批次先合入 main、占了 SQLite v29 / PG v30）
- `memories.pinned`：SQLite `INTEGER NOT NULL DEFAULT 0`（v30）/ PG `BOOLEAN NOT NULL DEFAULT FALSE`（v31）。纯加列、零回填、存量行取缺省 0 / FALSE、无索引。SQLite 侧 `column_exists` 守卫幂等（新库建表已含该列，空转）；PG 侧 `ADD COLUMN IF NOT EXISTS`。
- 迁移函数：SQLite `migrate_v30`、PG `MIGRATE_V31`（排在交接单团队池批的 SQLite v29 / PG v30 之后；新库由基线一步建到当前版本，存量库按版本账只走缺的步）。
- 自愈：版本账已记 v30 / v31 而 `memories.pinned` 缺列（DBA DROP COLUMN 残态）→ 启动时列探针发现即重放补列 ALTER，行数据不动。
- 版本快照第 14 键 `pinned`（排在 `occurred_at` 之后）；置顶列落地前的快照是 13 键；回滚按快照还原置顶位，快照缺该键 = 保留该行现值。核心表仍 19 张（加列不加表）。
- 版本常量：SQLite 29 → 30、PG 30 → 31（部署文档的升级须知三条并列，各说各的那一步——团队池批那两条不动）。两个方向的拒绝门照旧：schema 抬版本后旧二进制拒绝启动（滚动升级先停旧进程）；停在旧版本的库被新二进制拒连（报错点名账面版本）。置顶是纯加列、零回填，可以手工补列并记账——SQLite：`ALTER TABLE memories ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;` 之后 `PRAGMA user_version = 30;`；PG：`ALTER TABLE memories ADD COLUMN IF NOT EXISTS pinned BOOLEAN NOT NULL DEFAULT FALSE;` 之后 `INSERT INTO schema_migrations (version) VALUES (31);`——否则重建库再重导内容。（两后端配方都用真二进制跑过：旧库拒连 → 补列记账 → 新二进制可用、置顶生效、`memories` 的列清单与新库相同；SQLite 的建表语句文本因 ALTER 追加列而与新库有换行空白差，结构等价。）
- 置顶位只在两种时候变化：PATCH / upsert-by-source 显式置值，或按版本链回滚到旧快照。状态翻转（来源失效置 conflict、人审通过后的提案应用、人工归档）都不动它——置顶位随行保留；归档 / conflict / 过期的置顶行不进会话启动注入（取数带 `status=active`，过期行按列表缺省隐身），恢复 active 或续期后重新注入。

## B 读出面（Task 2，核 5333e754）
- `GET /api/memories?pinned=true|false`：`true` / `false` 各取一边，缺省不过滤；其它值 → 400（真二进制实测：空串、`1`、`TRUE` 都是 400——serde 的布尔解析错；`false` → 200）。可与 `type` / `status` / `scope` / `tags` / `order` / `limit` / `offset` / `since` / `until` / `include_expired` 组合；与 `source` 不同现（同现 → 400，错误文案 `parameter `source` cannot be combined with `pinned``）——`source` 窄路径不开放组合。
- DTO 多一个 `pinned` 键：恒序列化（`false` 也写出）；反序列化 `#[serde(default)]`——旧 serve 的 wire 缺键读成 false。
- 实现形态：`pinned` 谓词在两后端 SQL 里是方言布尔字面量（SQLite `pinned = 1 / 0`、PG `pinned = true / false`，经 `Dialect::bool_lit`），不走绑定参数——值是 Rust `bool`、不是用户文本；与 `status` 等谓词由查询 IR 统一 AND 拼接。
- 检索排序不看 `pinned`：`/api/search` 与 MCP `memory_search` 的结果与位次不变，命中项的 DTO 多带 `pinned`。

## C 写入面（Task 3，核 a9ad0054）
- `PATCH /api/memories/{id}` 请求体加可选键 `pinned`：传 `true` / `false` 即置值、不传保留旧值。只带 `pinned` 一个键的 PATCH 也是一次编辑——追加一条版本链快照、刷新 `modified_at`，reason 沿用 `edit via PATCH`（不新增常量）。`scope` / `status` / `sources` 仍不经 PATCH。
- 请求体里 `pinned` 给非布尔值（数字、字符串、对象）→ **422**（axum `Json` 提取器：数据形态错 422，JSON 语法错才是 400）；`null` 等于没传。
- `POST /api/memories/upsert-by-source` 请求体加可选键 `pinned`：create 与 update 两分支都取它（传即置值、不传保留）。
- upsert-by-source 的两道早退在可选键之前：① 请求 `body` 与库内正文相同 → 整条 no-op（`created=false, skipped_stale=false`），可选键一律不落到既有行——`pinned` 与 `expires_at` / `trigger_at` / `fired_at` / `occurred_at` 同款；② 条目 `modified_at` 晚于请求 `mtime` → `skipped_stale=true`，同样不改。
- MCP `memory_add` / `memory_edit` / `memory_deprecate` **不加入参**（wire 不动）；它们返回的 DTO 带 `pinned`——Agent 面看得见、置不了。

## D 治理与 dream 豁免（Task 4，核 b5e015ee）
- 自动审的域门槛（`in_auto_domain`）多一个条件：目标行在个人域、不是 procedural、**且未置顶**。判的是目标行，不是提案行。
- 效果：对置顶行的 edit / deprecate 提案——MCP `memory_edit` / `memory_deprecate` 与 REST 的 edit-proposal / deprecate-proposal 四个入口共用同一个门——即使在个人库、开着自动审，也留 pending 交人审（与团队 / 项目库、procedural 记忆同一类）。人审通过后的应用照旧：应用的 SET 清单不含 `pinned`，置顶位保留。
- MCP 两工具的 description 末句：`Pinned memories, team/project libraries and procedural memories always need a human reviewer.`
- dream 三处归档点不动置顶行：
  - 等价对归并（merge）：早入者置顶 → 整对跳过——不送 LLM 判定、两行都保持 active、不计入 `merged`、也不计入 `pairs_scanned`（报告全零——空转轮不落 `dream.merge` 事件、不打 info 日志，稳态每轮安静），debug 日志一条。
  - 新代旧（cross_check）：旧条置顶 → supersede 降级为 new_suspect，dream 新条与人写新条都一样——新条进 conflict 人审、落矛盾对，旧条不动；读旧条失败同样 fail-safe 降人审。这是继来源不对称门之后的第三道门。
  - 晋升对账（upgrade）归档 episodic 原件：原件置顶 → 不归档（debug 日志一条带 id，跳过——稳态下每个升级轮都会撞到，不进告警面），处置同「非 episodic 目标」。
- 不豁免的两处：会话记录 Rewrite 的软失效联动（来源被证明有变 → 照常置 conflict）；状态翻转与提案应用（改的是 status / 正文，置顶位不动——置 conflict 后由人改回 active，置顶位还在）。
- 画像 upsert 保留置顶位（整行覆盖写法里置顶位取「保留」）：画像正文照常随画像轮演进——置顶一条画像行 = 画像全文常驻，不是冻结在某一版。

## E 导出导入（Task 5，核 9eafd852）
- 本家导出（`memory_md`：CLI `lingtai memory export`、serve 的单文件导出、用户数据导出的 markdown 形态三处共用）的 frontmatter 只在置顶时写 `pinned: true`，位置在 `occurred_at:` 那一行之后、结束的 `---` 之前；未置顶的行不出这个键，导出形态与改动前逐字节相同。
- 镜像导入只有本家 mirror 格式读 `pinned:`：`true` → 置顶、`false` → 取消、缺席或其它取值 → 不携带；经 upsert-by-source 请求体的 `pinned` 键上送（不携带时是 `null`，与不带键等价——既有行的置顶位不动）。往新库导入能还原置顶位。
- 已知边界（既有 no-op 早退所致）：往同一个库重导入、且某条的正文与库内相同 → 这一条整条跳过，文件里的 `pinned` 不会在这一步改到已存在的行。
- 用户数据导出 jsonl：每条记忆行多一个 `pinned` 键（17 → 18 键；非置顶行是 `"pinned": false`）。

## F CLI（Task 6，核 7e5e0e18）
- `lingtai memory pin <id>` / `lingtai memory unpin <id>`（`--config` 可选）：发 `PATCH /api/memories/{id}`，请求体只有 `pinned` 一个键；拿回 DTO 后核对 `pinned` 是否等于想要的值——不等（旧 serve 会忽略未知键）就报「服务端没有保存置顶位（版本不支持？）：<id>」并非零退出，不谎报成功（取消置顶对旧 serve 不会触发这条：旧 serve 忽略键后回的 DTO 没有 `pinned`、读成 false，与目标值一致）。成功时打印「已置顶：<id>（<标题>）」/「已取消置顶：<id>（<标题>）」（英文 `Pinned: …` / `Unpinned: …`）；无标题时标题位是「无标题」（英文 `untitled`）。
- `lingtai memory pinned [--scope <scope>] [--limit 50] [--max-chars 6000] [--usage] [--config <路径>]`：置顶记忆列表——会话启动 hook 的置顶段取数面。
  - 取数：`GET /api/memories?pinned=true&status=active&order=created_at_asc[&scope=…]&limit=N`（置顶创建时间从旧到新；TTL 过期行按列表缺省隐身）。取回后**在客户端再按 DTO 的 `pinned` 过滤一遍**——旧 serve 会忽略不认识的查询参数、回的是全部 active 记忆，不过滤就会把它们当成置顶吐出来；过滤后为空时总数按 0 算。总数取响应头 `X-Total-Count`（至少为已取回的条数）。
  - 渲染（给模型看；条目行是代码里的中文字面量，与 `memory profile` 的条目行同一形态——`LT_LANG=en` 时条目行仍是中文、尾行是英文）：每条 `- <id>｜<标题（缺省「无标题」）>（<type>，<日期>）`——日期取业务发生时间 `occurred_at`（与 `memory profile` / `memory view` 同轴；置顶动作会刷新 `modified_at`，不拿它当日期），下一行起是缩进两格的正文；条目之间空一行。单条正文上限 800 字符，超出截断并另起一行「…（正文已截断：原文 N 字符；全文用 memory_get(<id>)）」。按列表顺序贪心装填，累计字符数（含分隔）不超过 `--max-chars`（`0` = 不设预算），第一条恒加载。
  - 尾部告知行（有未加载的置顶时才出）：`另有 N 条置顶未加载（常驻预算 M 字符、单次最多 L 条；调大 --max-chars / --limit 可看全部）。`；不设预算时是 `另有 N 条置顶未加载（不设常驻预算、单次最多 L 条；调大 --limit 可看全部）。`——N = 总数 − 已加载条数。`--usage` 另加一行占用读数 `常驻预算：已用 U / M 字符；置顶共 K 条，加载 K' 条。`（给人看的，hook 不带）。
- `lingtai memory profile --exclude-pinned`：查询串多带 `pinned=false`；缺省不带——不带时画像取数与改动前逐字节相同。
- 这三个动词都走 `lingtai-mcp` 里 `RestBackend` 的固有方法（`patch_pinned` / `pinned_fetch` / `profile_fetch`），MCP 的 `MemoryBackend` 契约不加方法；CLI 文案走 `cli.yml` 双语（新增七个键：`memory.pin.done` / `memory.pin.untitled` / `memory.pin.unsupported` / `memory.unpin.done` / `memory.pinned.more_unloaded` / `memory.pinned.more_unloaded_unbounded` / `memory.pinned.usage`）。

## G hook（Task 7，核 66765c31：hook 代码块与计划文本逐字节相同）
- `integrations/claude-code/hooks/session-start.sh` 加置顶段，排在索引段之后、画像段之前。hook 模板是单源：`lingtai install claude-code` 把它逐字节装到 `~/.lingtai/hooks/`，已装的旧副本不会自己更新——升级后要重跑 install，`lingtai doctor` 会给出提示（退出码不变）：「提示：已装的 hook 脚本 <路径> 与当前版本不一致——重跑 lingtai install claude-code 更新。」
- 置顶段：`lingtai memory pinned --scope "personal:${LINGTAI_USER:-default}"`；**有置顶才输出**（零噪音契约：没有置顶时整个 hook 的输出与改动前逐字节相同）。标题行 `【LingTai 置顶记忆】以下是本人置顶的记忆（长期有效的偏好、事实与规约），每次会话全文加载，协作时遵循：`，其后是列表正文，尾行 `置顶与取消置顶只能由人操作；要改其中的内容，提出 memory_edit 或 memory_deprecate，由人确认后生效。`
- 只注入本人个人 scope（`personal:<user>`）的置顶；团队 / 项目 scope 的置顶记忆不进会话启动。CLI 失败（含旧 CLI 不认识 `pinned` 子命令）静默——置顶段为空。
- 画像段那一行在**置顶段有内容时**带 `--exclude-pinned`（已置顶的 user 型只在置顶段出现一次，也不占画像的 5 个名额）；置顶段为空时不带——版本混用的窗口里画像照旧列出已置顶的 user 型，置顶一条记忆不会让它反而从上下文里消失。
- 与 main 对齐之后，hook 的交接单段文案随交接单团队池批变化（团队池口径、一次只接手一张），与置顶段无关：没有置顶时，合并后的 hook 与 main 的 hook 输出逐字节相同（同一个桩实测）。
- 每次会话启动的常驻注入口有预算：缺省至多 6000 字符、至多 50 条；装不下的在尾部告知条数。

## H 边界与信任（规格 §4.7 / §4.8 / §八，已读原文）
- 新 hook + 旧服务端：`pinned=true` 被忽略，CLI 按 DTO 的 `pinned` 二次过滤后为空 → 不输出置顶段，也不带 `--exclude-pinned` → 画像段不变。
- 旧 hook + 新 CLI / 新服务端：没有置顶段，置顶记忆不注入；画像段不带 `--exclude-pinned`，已置顶的 user 型照旧列出。重跑 `lingtai install claude-code` 即恢复（`lingtai doctor` 会提示已装脚本与当前版本不一致）。
- 新 hook + 旧 CLI：`lingtai memory pinned` 报不认识的子命令（stderr 丢弃）→ 不输出置顶段、不带 `--exclude-pinned` → 画像段不变。
- `lingtai memory pin` 对旧服务端：PATCH 忽略未知键，返回的 DTO 没有 `pinned` → CLI 报不支持、非零退出（真二进制实测：退出 1，输出「服务端没有保存置顶位（版本不支持？）：<id>」）；`lingtai memory unpin` 对旧服务端退出 0（DTO 没有 `pinned`、读成 false，与目标值一致）；`lingtai memory pinned` 对旧服务端空输出、退出 0（`--usage` 读数全 0）。
- 置顶段装不下的部分（超出 `--max-chars` 或 `--limit`）：未加载的置顶行既不在置顶段、其中的 user 型也被 `--exclude-pinned` 排除出画像段，只靠尾部告知行提示（调大 `--max-chars` / `--limit` 可看全部）。
- 导入请求恒带 `"pinned": null`（不携带置顶位时）——与不带键等价。
- 信任边界：REST 是人与集成面（持 token），MCP 是 Agent 面；Agent 手里有 `LINGTAI_TOKEN` 时同样能调 REST PATCH——与今天所有 REST 写面是同一条边界，本批不收窄。
- 常驻注入口规模上限：每个 scope 至多 6000 字符、50 条；每次置顶 / 取消都进版本链（reason 可读），回滚能恢复置顶位。
- 已知边界（规格 §八十条，逐条见规格）：团队 / 项目 scope 的置顶不注入；条数无硬上限只靠预算（超出部分每次会话一行告知）；单条超 800 字符截断；画像行置顶后正文随画像轮变化；Agent 申请置顶的通道没有；批 N 之前 WebUI 看不到置顶位；Agent 持 token 可调 REST PATCH 置顶；镜像重导入遇正文未变的既有行整条跳过；版本链 reason 沿用 `edit via PATCH`；版本混用下置顶段只是不出现或为空。

**逐文件改动表**（条目号 = 盘点清单编号；内容按事实清单的节号写）

- **`docs/api.md` + `docs/api.zh-CN.md`**
  - F1.1 / F2.1 + N1：`GET /api/memories` 参数清单句加 `pinned`，并在参数 bullet 里补一条——取值与组合语义按 B。
  - F1.3 / F1.4（F2.3 / F2.4）：PATCH 请求体键清单加 `pinned?`，补两态语义、只带 `pinned` 的 PATCH 也进版本链、reason 沿用 `edit via PATCH`、非布尔值 422——按 C。
  - F1.5 / F1.6（F2.5 / F2.6）：upsert-by-source 请求体键清单加 `pinned?`，补 create / update 两分支取值与两道早退——按 C。
  - F1.7 / F2.7：版本快照 13 键 → 14 键（键清单 `occurred_at` 后加 `pinned`）；回滚覆盖清单加 `pinned`；补一句「置顶列落地前的 13 键快照回滚时保留该行现值」——按 A。api.md 里既有的「a snapshot written before the column landed has 12 keys」说的是 `occurred_at` 列，历史语义不动。
  - F1.8 / F2.8（§1.3 纠正记忆）：恒留 pending 的例外清单加置顶记忆——按 D。
  - F1.9 / F2.9：用户数据导出 jsonl 17 键 → 18 键，补 `pinned`——按 E。
  - F1.10–F1.14（F2.10–F2.14）：`memory_edit` / `memory_deprecate` 各处（工具表两行、工具语义条目、工具层授权段、§3.2 工具清单两行）的例外清单加置顶目标；N12：补一句 DTO 恒带 `pinned`、三工具入参不变——按 B、C、D。
  - F1.15 / F2.15 + N2：§5 CLI 表的 `memory` 名词组叶命令加 `pin` / `unpin` / `pinned`，并新增三行（入参、行为、退出码与文案按 F）。
  - F1.16 / F2.16：`memory profile` 行加 `--exclude-pinned`（缺省关；带上时查询串多带 `pinned=false`）——按 F。
  - F1.17 / F2.17：mirror 往返 bullet 从「四个可选时间键」扩为「四个时间键 + 置顶位」——按 E。
- **`docs/architecture.md` + `docs/architecture.zh-CN.md`**
  - F3.1 / F3.2 / F3.5（F4.1 / F4.2 / F4.5）：版本区间改 `v1..v30`（PG 链 `v1..v31`）；核心表仍 19 张。
  - F3.3（F4.3）：权威 DDL 的 memories 表 `occurred_at` 行之后加 `pinned` 行（建表语句原样取自 `crates/lingtai-store/src/sqlite/migrations.rs`，注释注明 PG 侧是 `BOOLEAN NOT NULL DEFAULT FALSE`）。
  - F3.4（F4.4）、F3.9（F4.9）：版本快照注释与 §3.3 的快照键数 bullet 改 14 键——按 A。
  - F3.6 + N3（F4.6）：迁移账 v29 行（交接单团队池批，账表末行）之后加 v30 行（句式照 v28 行——同为 memories 加列）。
  - F3.7 + N4（F4.7）：自愈清单 v29 条（交接单团队池批）之后加 v30 条。
  - F3.8（F4.8）：状态机一句里 merge / upgrade 归档处补置顶豁免——按 D。
  - F3.10（F4.10）、F3.13（F4.13）、F3.14（F4.14）、F3.20（F4.20）：提案自动应用的四处说明各补置顶例外（一句话）——按 D。
  - F3.11 / F3.12（F4.11 / F4.12）：§5.1 写入面全景表的 dream 行与 cross_check 行各补置顶豁免（一句话）——按 D。
  - F3.15 / F3.16 / F3.17 / F3.18 / F3.19（F4.15–F4.19）：§7.4 pass 目录的 cross_check 两条、upgrade、merge、profile 各补一句——按 D。
  - **新小节 §3.6**（插在 §3.5 之后、§4 之前；形态仿 §3.5「Business Event Time」）：英文标题 `### 3.6 The Pinned Tier (`pinned`): Rules and Known Boundaries`，中文标题 `### 3.6 置顶记忆档（`pinned`）：规则与已知边界`。内容四段：① 导语（是什么、只认人）与写入面两态；②「各写入面怎么对待置顶位」表（REST save、PATCH、upsert-by-source、MCP 三工具、dream 新产出、dream 画像 upsert、导出与镜像导入——按 A / C / D / E）；③ 治理与 dream 的豁免与不豁免项（按 D）、会话启动注入与预算（按 G）；④ 已知边界（按 H）。上面散落各处的 F3.x 条目只写一句话并指向「§3.6」，不重复整段。
- **`docs/deployment.md` + `docs/deployment.zh-CN.md`**
  - F5.1 / F6.1：当前 schema 版本改 SQLite 30 / PG 31。
  - F5.2 / F6.2 + N5：升级须知列表最前（交接单团队池那条之前——列表最新在前）加一条「Upgrade note — 2026-12-17, pinned tier / 升级须知——2026-12-17，置顶记忆档」：不增删配置键、启动不失败；schema 版本由 SQLite 29 / PG 30 走到 30 / 31（团队池批那两条升级须知讲的是各批自己的那一步，不动）；停在旧版本的库的处置按 A 的「版本常量」一条（两后端配方都真跑过，行文照交接单团队池那条须知的形态）；schema 抬版本后旧二进制拒绝启动（滚动升级先停旧进程）；已装的 `~/.lingtai/hooks/session-start.sh` 是旧副本、要重跑 `lingtai install claude-code` 才有置顶段（`lingtai doctor` 会报脚本漂移）；新旧混用矩阵（按 H 的四条）；置顶位随版本链回滚。
  - F5.3 / F6.3：「客户端 / serve 版本偏差」条并列补 `pinned` 键的单向偏差与 CLI 的防谎报行为——按 F、H。
- **`docs/integrations.md` + `docs/integrations.zh-CN.md`**
  - F7.1 / F8.1：`hooks/session-start.sh` 条目在画像段那一句**之前**补置顶段的描述（调用、位置、零噪音、预算与截断、标题行逐字——按 G）；画像段那一句补「置顶段有内容时带 `--exclude-pinned`」。
  - F7.2 / F8.2：§6 导入格式表 `mirror` 行的可选键清单加 `pinned`——按 E。
  - F7.3 / F8.3：§6 落库语义 (f) 条补 `pinned` 的往返语义——按 E。
- **`docs/frozen-contracts.md` + `docs/frozen-contracts.zh-CN.md`**
  - F9.1 / F10.1 + N6：门槛清单第 12 条（压缩边界那一批）之后加第 13 条，加法键逐项列（DTO 恒带 `pinned`、PATCH 与 upsert-by-source 的 `pinned`、列表查询参数 `pinned=`、版本快照第 14 键、mirror 导出的 `pinned: true`、用户导出 jsonl 第 18 键）；行为注记（置顶目标的提案不自动应用、dream 三处归档点不动置顶行、`memory_edit` / `memory_deprecate` 的 description 改一句、hook 置顶段与 CLI 三动词）。既有第 5 条里的「13th key / 13 键」是 `occurred_at` 那一批的历史记录，不动。
- **`docs/configuration.md` + `docs/configuration.zh-CN.md`**
  - F11.1 / F12.1：`governance.auto_approve_min_confidence` 行的恒留人审清单加置顶目标——按 D。
- **`README.md` + `README.zh-CN.md`**
  - F15.1 / F16.1 + N10：特性速览「Memory core / 记忆核心」加一条（一句话：人可逐条置顶 active 记忆、会话启动全文注入带预算、只认人、dream 不动它；CLI 三个动词）——按 D、F、G。

**写作规则**

1. 以文件原文为底，盘点只定位；英文文件写英文、中文文件写中文（术语与代码标识符保持原文），两语同位——同一条目、同一顺序。
2. 只写事实清单里核过的事实。逐字字符串从代码里抄、不凭记忆：hook 的置顶段（`integrations/claude-code/hooks/session-start.sh`）、CLI 文案（`crates/lingtai-cli/locales/cli.yml` 的七个 `memory.pin.*` / `memory.unpin.*` / `memory.pinned.*` 键）、MCP 两个工具的 description（`crates/lingtai-mcp/src/lib.rs`）、DDL（两后端的 `migrations.rs`）。
3. 现行文档不写过程词：不出现「批 L」「bench L」「R-L-」「Task N」「计划」「实现者」。带日期的括注沿用各文件既有惯例（如 `(2026-12-17, pinned tier)`）。
4. 不写读数：测试数、行为门读数、全量门口径归 Task 10。
5. 现有文档里过时但与本批无关的表述不顺手改——发现即在报告里逐条列出（文件、行、原文、为什么不改）。
6. 保持每个文件既有的排版惯例（表格列数、bullet 层级、粗体标记的用法）。

- [ ] **Step 1: 读入**

读规格 `docs/specs/2026-12-16-bench-l-pinned-tier.md` 的 §四、§七、§八（规则与裁定的权威），再读 14 个文件里盘点清单点到的每一处原文，最后按写作规则第 2 条把逐字字符串从代码里取出来。

- [ ] **Step 2: 改 `docs/api.md` 与 `docs/api.zh-CN.md`**——按逐文件改动表。
- [ ] **Step 3: 改 `docs/architecture.md` 与 `docs/architecture.zh-CN.md`**（含新小节 §3.6）。
- [ ] **Step 4: 改 `docs/deployment.md` 与 `docs/deployment.zh-CN.md`。**
- [ ] **Step 5: 改 `docs/integrations.md` 与 `docs/integrations.zh-CN.md`。**
- [ ] **Step 6: 改 `docs/frozen-contracts.md` 与 `docs/frozen-contracts.zh-CN.md`。**
- [ ] **Step 7: 改 `docs/configuration.md`、`docs/configuration.zh-CN.md`、`README.md`、`README.zh-CN.md`。**

- [ ] **Step 8: 核对**

Run（在 `/private/tmp/lt-bench-l-wt` 下；这几条在改动前的树上试跑过，基线见 Expected——改动前的树 = 与 main 尖端 `c95d826d` 合并之后、本任务之前）:

```bash
cd /private/tmp/lt-bench-l-wt
git diff --stat
grep -n 'v1\.\.v29\|v1\.\.v30' docs/architecture.md docs/architecture.zh-CN.md
grep -n '13-key\|13 keys\|13 键\|13th' docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md
grep -n '17 keys\|17 键' docs/api.md docs/api.zh-CN.md
grep -n '29 on SQLite\|SQLite 29' docs/deployment.md docs/deployment.zh-CN.md
grep -n '批 L\|bench L\|R-L-[0-9]' docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/integrations.md docs/integrations.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md README.md README.zh-CN.md
grep -n 'lingtai memory pin\b' docs/api.md docs/api.zh-CN.md README.md README.zh-CN.md
grep -c '置顶' README.zh-CN.md
grep -c -i 'pinned' README.md
```

Expected:

- `git diff --stat` 只有 14 个文档文件。
- `v1..v29 / v1..v30`（architecture 两语）、`17 keys / 17 键`（api 两语）、`29 on SQLite / SQLite 29`（deployment 两语）各 0 行（基线是在与 main 对齐后的树上重测的：architecture 两语各 3 行、api 两语各 1 行、deployment 两语各 1 行；改前的全套读数在 `.superpowers/sdd/2026-12-16-bench-l-pinned-tier/task-8-grep-baseline.txt`）。交接单团队池那条升级须知里的「28 on SQLite」是历史句，不查也不动。
- `13-key / 13 keys / 13 键 / 13th` 只剩历史表述（基线 8 行：api 两语各 1、architecture 两语各 2、frozen-contracts 两语各 1 的 `occurred_at` 条）——改后 api 与 architecture 的那 6 行要么消失、要么变成「置顶列落地前的快照是 13 键」这类仍然为真的表述，frozen-contracts 的 2 行不动；逐行判断并在报告里列出。
- 过程词那条 0 行（基线 0 行）。
- `lingtai memory pin\b` 在 api 两语与 README 两语都至少 1 行；README 的 `置顶` / `pinned` 计数都 ≥ 1（基线都是 0）。
- 两语同位：按盘点编号逐条对（英文改了的条目，中文同编号也改了），报告里列一张「编号 → 英文行号 → 中文行号」的表。
- 标识符对码：新写进文档的每个行内代码（命令、参数、键名、函数名、常量名）在 `crates/`、`integrations/`、`locales/` 里 `grep -rF` 得到；文档里点名的用例名 `grep -rF` 存在。对不上即改文档，不改代码。

- [ ] **Step 9: 提交**

```bash
git -C /private/tmp/lt-bench-l-wt add docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/integrations.md docs/integrations.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md README.md README.zh-CN.md
git -C /private/tmp/lt-bench-l-wt commit -m "docs: 置顶记忆档进现行文档两语——api / architecture（新 §3.6）/ deployment / integrations / frozen-contracts / configuration / README"
git -C /private/tmp/lt-bench-l-wt log --oneline -1
git -C /private/tmp/lt-bench-l-wt status --short
```

Expected: 提交落在 `bench-l-pinned-tier`；最后一条 `status` 无输出。

---

### Task 9: 全量门、验收与变异核验（主控执行，不派实现者）

**Files:** 无新增；只读与临时变异（变异后必须 `git -C /private/tmp/lt-bench-l-wt checkout -- <文件>` 恢复，并确认 `git status` 干净）

开工前提：分支已变基到批 K 最终尖端；迁移号（SQLite v29 / PG V30）按当时的 main 尖端重定过（交接单团队池批若先合入就顺延，Task 1 的常量、`dual_tests/pinned.rs` 的用例名与文档行一并改）。

- [ ] **Step 1: 全量门**

排队检查（别的会话有全量在跑就等它），然后在本机队列文件所记的私有 PG 库覆盖下跑 `scripts/test-all.sh`（DSN 含凭据，只在本机不入库的队列文件里，不写进任何提交物），日志落 `/tmp`。
Expected: 尾行 `== test-all EXIT rc=0 ==`，0 failed；记下 passed / 目标数。双后端等价由 `dual_tests/pinned.rs` 的矩阵用例与 PG 臂的 `pg_pinned_v31_self_heal` 体现。

- [ ] **Step 2: 验收**

Run: `scripts/accept-m3.sh`
Expected: `ALL PASS`（脚本不动：`pinned` 列在两库里同值，不进 DROP）。

浏览器级 `scripts/ui-verify.sh` **不跑**：`static/` 与 `/app`、`/static`、`/login`、OAuth 授权流都没动（收口记档写明）。

- [ ] **Step 3: 变异核验（六个，每个先确认变异成立、再确认被杀）**

| 变异 | 做法 | 预期变红的用例 |
|---|---|---|
| m1 | `crates/lingtai-memory/src/proposal_review.rs` 的 `in_auto_domain` 去掉 `&& !target.pinned` 这个条件 | 「置顶目标的 edit / deprecate 提案留 pending」两个用例（Task 4） |
| m2 | `crates/lingtai-dream/src/cross_check.rs` 的置顶门去掉（置顶的旧条照常归档） | `supersede_pinned_old_downgrades_to_new_suspect` |
| m3 | `integrations/claude-code/hooks/session-start.sh` 的置顶段把 `if [ -n "$pinned_list" ]; then` 改成 `if true; then` | `session_start_hook_without_pinned_rows_output_is_unchanged` |
| m4 | `crates/lingtai-store/src/sqlite/memories.rs` 的 rollback UPDATE 里把 `pinned = COALESCE(?13, pinned)` 改成 `pinned = pinned`（不再写回快照里的置顶位） | `pinned_snapshot_rollback_and_as_of`（SQLite 臂） |
| m5 | `crates/lingtai-mcp/src/rest.rs` 的 `profile_fetch` 把 `if exclude_pinned {` 改成 `if false {`，再把 `exclude_pinned` 那一路改成恒真，各跑一次 | `rest_profile_fetch_excludes_pinned_only_on_request` |
| m6 | `session-start.sh` 的 `[ -n "$pinned_list" ] && profile_exclude=(--exclude-pinned)` 改成 `profile_exclude=()` 之后不再赋值 | `session_start_hook_emits_pinned_block_and_excludes_pinned_from_profile` |

每个变异只跑对应 crate 的对应用例（不跑全量）；杀掉后恢复文件。m4 的 PG 对应变异（`crates/lingtai-store/src/pg/memories.rs` 的 rollback UPDATE 里把 `pinned = COALESCE($13::boolean, pinned)` 改成 `pinned = pinned`）另做一次，用同一条矩阵用例的 PG 臂杀（私有库 DSN 在环境里时）。

- [ ] **Step 4: 回到干净树**

Run: `git -C /private/tmp/lt-bench-l-wt status --short`
Expected: 空输出

---

### Task 10: 行为门与收口（主控执行，不派实现者）

行为门的装置、读数、通过线见 spec §6.3（L-B1～L-B3），开跑前在对话里报估时与费用。

- [ ] **Step 1: 建真二进制并跑行为探针**——`cargo build --release`（独立 `CARGO_TARGET_DIR`），`./target/release/lingtai memory --help` 必须列出 `pin` / `unpin` / `pinned` 三个子命令，`./target/release/lingtai memory profile --help` 必须含 `--exclude-pinned`（确认二进制含本批改动）。
- [ ] **Step 2: L-B1**（置顶可见性，真模型）——置顶臂与对照臂各新库、各跑两遍；读数入账本。置顶臂任一遍答错即 FAIL、回 spec 修。
- [ ] **Step 3: L-B2**（零噪音）——不单跑：以 Task 7 的 `session_start_hook_without_pinned_rows_output_is_unchanged` 为证据，记档时写明。
- [ ] **Step 4: L-B3**（Agent 对置顶行的行为，只记读数）——读数决定 §4.3 那句工具说明的去留；要改说明就补一个小提交并重跑对应 crate 的用例。
- [ ] **Step 5: 收口记档**——`docs/testing.md`(+zh) 新小节记三门读数；spec §九 补执行细节、审查轨迹、读数与尖端提交；`docs/milestones.md`(+zh) 补行；`docs/specs/README.md` 的状态改「已收口，停在合并确认点」。
- [ ] **Step 6: 停在合并确认点**——不合并、不推送；向用户报尖端提交、读数与遗留（含「升级后重跑 `lingtai install claude-code`」与批 N 的入口）。

---
