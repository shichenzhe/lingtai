# 批 L：置顶记忆档 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给记忆加逐条可置顶的常驻档：人置顶的 active 记忆在会话启动时全文注入（带预算），置顶只认人的显式动作，dream 不自动归档置顶行，对置顶行的提案不自动应用。

**Architecture:** `memories.pinned` 一等布尔列（`NewMemory.pinned: Option<bool>` 两态：`None` = 插入取 false、更新保留现值），经版本快照、导出、列表过滤贯通到 REST DTO；CLI `memory pin / unpin / pinned` 走 `RestBackend` 固有方法；会话启动 hook 多一段置顶注入；治理与 dream 各加窄豁免。WebUI 开关拆批 N。

**Tech Stack:** Rust workspace（rusqlite / sqlx / axum / clap / rmcp），bash hook，cargo test。

**Spec:** `docs/specs/2026-12-16-bench-l-pinned-tier.md`（规则与裁定的权威；计划是它的论证。行号对批 K 尖端 `58674342`，批 L 的分支就叠在它上面。）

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
| `crates/lingtai-cli/src/cli/{args,main,i18n}.rs`、`commands/memories/{mod,pinned,pin}.rs`、`commands/memories/import_mem/*`、`locales/cli.yml` | 三个动词、导入往返 | 5、6 |
| `integrations/claude-code/hooks/session-start.sh`、`crates/lingtai-cli/src/cli/commands/install_tests.rs` | 置顶段 | 7 |
| `docs/*.md`（两语）、`README.md` | 记档 | 8 |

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
        let (got, _) = b.get_memory_as_of(&m.id, &before(at(0))).await.unwrap().unwrap();
        assert!(!got.pinned, "[{name}] 第一版快照之前：未置顶");
        let (got, _) = b.get_memory_as_of(&m.id, &before(at(1))).await.unwrap().unwrap();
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

`PG_GUARD`、`PgStore`、`Bm25Backend`、`PG_SCHEMA_VERSION` 不在 `harness` 的再导出里，在文件头部 `use` 段的 `use super::harness::*;` 之后加一行：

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
const MIGRATE_V30: &[&str] = &[
    "ALTER TABLE memories ADD COLUMN IF NOT EXISTS pinned BOOLEAN NOT NULL DEFAULT FALSE",
];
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

6. `SnapshotRow` 的 `pinned` 之前（`occurred_at` 字段之后）加：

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

   同函数里注释 `// 快照 JSON 携 13 键（expires_at/trigger_at/fired_at 不随快照` 的 `13 键` 改 `14 键`。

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
