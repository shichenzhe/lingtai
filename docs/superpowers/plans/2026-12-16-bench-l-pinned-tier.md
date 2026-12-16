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

---

### Task 2: 列表过滤与读出面

**Files:**
- Modify: `crates/lingtai-store/src/query_ir.rs`（`MemQuery` 153-171、`build_memories_where` 的 status 块 211-216、文件内 tests 模块）、`backend/trait_def.rs:104-139`
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`（`mem_where_clause` 824-863、`list_memories_ranged` 243 起、`count_memories_ranged` 302 起、`mem_where_clause` 的另两个调用点 347 与 374）、`sqlite/backend_bridge.rs:110-146,903-940`
- Modify: `crates/lingtai-store/src/pg/memories.rs`（`pg_where_clause` 1136 起、list 299 起、count 335 起、另两个调用点 382 与 907、954）、`pg/backend_bridge.rs:66-85,648-670`
- Modify: `crates/lingtai-store/src/views.rs:189-245`；`crates/` 下 `list_memories_ranged(` 与 `count_memories_ranged(` 的全部调用点（现有 65 + 13 处，多数在测试里）
- Modify: `crates/lingtai-server/src/api/memories.rs:694-917`、`api/mod.rs`（`to_dto` 656-679）
- Modify: `crates/lingtai-mcp/src/lib.rs:61-110`、`direct.rs:317-340`、`rest.rs:566-597`、`lib_tests.rs:213-219`；`crates/lingtai-mcp/tests/rest.rs`
- Modify: `crates/lingtai-store/src/dual_tests/pinned.rs`
- Create: `crates/lingtai-server/tests/pinned.rs`
- Modify（机械涟漪）: `crates/` 下编译器指到的全部 `MemoryDto {` 字面量构造点

**Interfaces:**
- Consumes: Task 1 的 `Memory.pinned`
- Produces: `MemQuery.pinned: Option<bool>`；`StoreBackend::list_memories_ranged` 与 `count_memories_ranged` 各在 `exclude_expired` 之后多一个 `pinned: Option<bool>`（全部调用点在该位补 `None`）；`GET /api/memories?pinned=true|false`；`MemoryDto.pinned: bool`（恒序列化）；`profile_fetch` 的查询串带 `pinned=false`。Task 3 的 PATCH、Task 6 的 `pinned_fetch` 都靠这三样。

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
        assert_eq!(bodies, ["置顶乙", "置顶甲"], "[{name}] 置顶且 active 的两条");
        assert_eq!(
            b.count_memories_ranged(
                None, Some(&active), None, None, None, None, None, None, false, Some(true), None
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

`crates/lingtai-mcp/tests/rest.rs` 的 `rest_backend_index_view` 之后加：

```rust
#[tokio::test]
async fn rest_profile_fetch_excludes_pinned() {
    let server = MockServer::start().await;
    // 已置顶的 user 型记忆只走会话启动的置顶段，画像取数带上 pinned=false
    Mock::given(method("GET"))
        .and(path("/api/memories"))
        .and(query_param("type", "user"))
        .and(query_param("status", "active"))
        .and(query_param("pinned", "false"))
        .and(query_param("scope", "personal:default"))
        .and(query_param("limit", "5"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .expect(1)
        .mount(&server)
        .await;

    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    let got = b.profile_fetch(Some("personal:default"), 5).await.unwrap();
    assert!(got.is_empty());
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
async fn seed(lt: &Lingtai, body: &str, pinned: bool) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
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
    assert_eq!(v[0]["pinned"], false, "DTO 恒带 pinned 键：{v}");

    let (status, _) = req(&app, "GET", "/api/memories?pinned=maybe", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "非布尔值 400");

    let (status, _) = req(
        &app,
        "GET",
        "/api/memories?source=lt:t:x&pinned=true",
        None,
    )
    .await;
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
3. `crates/lingtai-store/src/pg/memories.rs`：`pg_where_clause`（1136 起）与固有的 list（299 起）/ count（335 起）做完全对称的改动；`pg_where_clause` 的另三个调用点（382、907、954）在 `false` 之后补 `None`。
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

- [ ] **Step 7: 画像取数排除已置顶**

`crates/lingtai-mcp/src/rest.rs` 的 `profile_fetch`：文档里 `/// 过滤 + TTL 隐身缺省口径），serve 侧零改动。` 改为 `/// 过滤 + 排除置顶 + TTL 隐身缺省口径）。`；`            q.append_pair("status", "active");` 之后加：

```rust
            // 已置顶的 user 型记忆只走会话启动的置顶段（全文注入），这里排除
            q.append_pair("pinned", "false");
```

- [ ] **Step 8: 跑用例**

Run: `cargo test -p lingtai-store --lib pinned_ && cargo test -p lingtai-store --lib where_ && cargo test -p lingtai-mcp && cargo test -p lingtai-server --test pinned`
Expected: Step 1 的五个用例全绿（`where_snapshot_full_stack` 等既有快照用例不变仍绿；PG 臂未设 DSN 时 skip-warn）。

- [ ] **Step 9: lint、格式与提交**

Run: `cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`
Expected: 无输出。

```bash
git -C /private/tmp/lt-bench-l-wt status --short
git -C /private/tmp/lt-bench-l-wt add -A
git -C /private/tmp/lt-bench-l-wt commit -m "feat(read): 置顶位进读出面——列表过滤 IR 与契约加 pinned 谓词、GET /api/memories?pinned=、DTO 恒带 pinned 键、画像取数排除已置顶"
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

    let (status, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"pinned":true}"#.to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["pinned"], true, "响应带置顶后的 DTO");
    let got = lt.get_memory_quiet(&m.id).await.unwrap().unwrap();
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

    let (status, v) = req(
        &app,
        "PATCH",
        &uri,
        Some(r#"{"pinned":false}"#.to_string()),
    )
    .await;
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
    // (请求体, 这次之后库里置顶行应有几条)
    let calls = [
        (
            r#"{"source":"lt:import:a","body":"第一版","scope":"personal:hjx","mtime":1.0,"pinned":true}"#,
            1usize,
        ),
        (
            r#"{"source":"lt:import:a","body":"第二版","scope":"personal:hjx","mtime":2.0,"pinned":true}"#,
            1,
        ),
        (
            r#"{"source":"lt:import:a","body":"第三版","scope":"personal:hjx","mtime":3.0}"#,
            1,
        ),
        (
            r#"{"source":"lt:import:a","body":"第四版","scope":"personal:hjx","mtime":4.0,"pinned":false}"#,
            0,
        ),
    ];
    for (body, want) in calls {
        let (status, v) = req(
            &app,
            "POST",
            "/api/memories/upsert-by-source",
            Some(body.to_string()),
        )
        .await;
        assert!(status.is_success(), "{v}");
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
