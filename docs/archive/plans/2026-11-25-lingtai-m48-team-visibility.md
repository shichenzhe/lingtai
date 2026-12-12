# M48 团队成员实体与 scope 可见性档位 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 落地 M48——`team_members` + `scope_meta` 两张 v15 表、判定语义升级(role_for 五层序 + is_visible 四通道)、SQL 谓词下推、六管理端点、UI /teams 页、天花板 409、promote 资格门扩展、检索扩窗。

**Architecture:** 方案 A「判定时展开」:ScopeView 载荷扩展(成员根 + private 根快照),SQL/内存双谓词表达同语义升级;管理面全 additive 全超管;天花板在 serve 写入面三收口点校验。纯增量,空表态零漂移。

**Tech Stack:** Rust(edition 2024)/ rusqlite + sqlx(PG)/ axum / 零 JS UI。

**Spec:** `docs/archive/specs/2026-11-25-lingtai-m48-team-visibility-design.md`(裁定 R-M48-1..5 全在其中——执行者两份都读)。

## Global Constraints(每任务隐含)

- 零漂移:两新表空表态 = 现状;**既有测试的断言零改动**是每批门槛(唯一豁免:接口演进点的纯签名参数适配——如 Task 5 的 role_for 加参,断言本体一字不改;发现必须改既有断言语义才能过 = 实现错了)。
- 全中文注释与提交信息(conventional commit 前缀 + 中文描述);技术标识符保持原文。
- MCP wire / `config.example.toml`(零生效键)/ `/api/stats` 五键 / accept 脚本 / `scripts/lib.sh` 零触碰。
- 双后端等价:同一行为语义 sqlite/pg 逐测试等价;SQL 谓词与内存谓词同语义。
- LIKE 安全前提:team 根名与 scope_meta.scope 走 user 名白名单 `^[a-z0-9][a-z0-9_-]{0,31}$`(写入面校验)——**LIKE 片段的安全性依赖这条,校验缺失 = 安全缺陷**。
- 每任务收尾:`cargo clippy --workspace --all-targets -- -D warnings` + `cargo fmt --all -- --check` 干净。
- PG 真库测试依赖容器(`docker --context colima-dev ps` 确认 `lingtai-pg17-all` 活着);容器未起时 PG 用例静默降级只跑 sqlite——**全绿 ≠ 双后端真跑了**,Task 2/4 收尾前必须确认容器在跑。
- 分支:`git checkout -b m48-team-visibility`(Task 1 Step 0 建,全程在此分支)。

---

### Task 1: core v15 行类型 + StoreBackend 六方法 + SQLite 全链

**Files:**
- Modify: `crates/lingtai-core/src/backend.rs`(行类型 + trait 六方法 + `two_seg_root` 助手)
- Modify: `crates/lingtai-core/src/sqlite.rs`(SCHEMA_VERSION 15 + MIGRATE_V15 + 迁移分发/自愈 + 固有 DAO 六个 + trait 桥六个)
- Modify: `crates/lingtai-core/src/lib.rs`(测试替身 TouchFail 转发六方法)
- Test: `crates/lingtai-core/src/sqlite.rs`(in-file `#[cfg(test)]`,acl_roundtrip_and_migration_v6 同区追加)

**Interfaces:**
- Produces(Task 2-8/10 全依赖):
  - `TeamMemberRow { team: String, user: String, role: Role, created_at: String, modified_at: String }`
  - `ScopeMetaRow { scope: String, visibility: Visibility, created_at: String, modified_at: String }`
  - `Visibility` 枚举:`Private | Internal`,`as_str()/parse(&str)/more_open_than(&Self)`
  - `pub fn two_seg_root(scope: &str) -> String`(冒号前两段;不足两段整段返回)
  - `StoreBackend` 六方法:`list_team_members() -> Vec<TeamMemberRow>` / `upsert_team_member(&str team, &str user, Role) -> ()` / `delete_team_member(&str, &str) -> ()` / `list_scope_meta() -> Vec<ScopeMetaRow>` / `upsert_scope_meta(&str, Visibility) -> ()` / `delete_scope_meta(&str) -> ()`
  - `list_team_members()` 全量、team 升序;`list_scope_meta()` scope 升序(确定性,与 PG 同形)

- [ ] **Step 0: 建分支**

```bash
cd /Users/hjx/workspace/shu-yuanshen/lingtai && git checkout -b m48-team-visibility
```

- [ ] **Step 1: backend.rs 加行类型与助手(在 `AclRow` 定义之后、`ensure_acl_input` 之前插入)**

```rust
/// team_members 行(M48,spec §1):成员实体——`(team, user)` 主键 + 角色。
/// `team` 为全形两段根 `team:<name>`(与 `ProjectTeamRow::team` 同形);
/// 名单是授权数据,写侧白名单校验在 serve 写入面收口(users/project_team 先例)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMemberRow {
    pub team: String,
    pub user: String,
    pub role: Role,
    pub created_at: String,
    pub modified_at: String,
}

/// scope_meta 行(M48,spec §1):共享 scope 根档位——库开放度。
/// `scope` 为两段根 `team:<name>` / `project:<slug>`(personal:* 拒绝)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeMetaRow {
    pub scope: String,
    pub visibility: Visibility,
    pub created_at: String,
    pub modified_at: String,
}

/// 可见性档位(M48):internal = 已认证可读(现状缺省);private = 仅成员/
/// 显式行/根主。开放度偏序 internal > private(天花板比较,spec §4)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Internal,
}

impl Visibility {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Internal => "internal",
        }
    }

    pub fn parse(s: &str) -> Result<Self, CoreError> {
        match s {
            "private" => Ok(Self::Private),
            "internal" => Ok(Self::Internal),
            other => Err(CoreError::Invalid(format!(
                "unknown visibility: {other} (allowed: private | internal)"
            ))),
        }
    }

    /// 开放度比较:self 比 other 更开放(R-M48-4 天花板:project 档位
    /// more_open_than 所属 team 档位 → 违例)。
    pub fn more_open_than(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Internal, Self::Private))
    }
}

/// scope 的两段根(冒号前两段;不足两段整段返回):`team:eng:lingtai`
/// → `team:eng`,`project:x` → `project:x`。is_visible 内存谓词与 serve
/// role_for 兜底共用(两处同口径)。
pub fn two_seg_root(scope: &str) -> String {
    let mut segs = scope.split(':');
    let a = segs.next().unwrap_or_default();
    match segs.next() {
        Some(b) => format!("{a}:{b}"),
        None => a.to_string(),
    }
}
```

- [ ] **Step 2: StoreBackend trait 加六方法声明(紧随 `delete_acl` 声明之后)**

```rust
    /// 团队成员全量(M48):管理面清单与 serve 快照共用(GET /api/teams、
    /// ScopeGuard——serve 侧按 user 过滤,同 `list_acl()` 快照模式)。
    /// team 升序确定性返回。
    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>>;

    /// 成员行 UPSERT(M48):同 `(team, user)` 覆盖 role;created_at 首插
    /// 定、modified_at 每写刷新。白名单校验在 serve 写入面收口(ACL 同口径)。
    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()>;

    /// 删成员行;行不存在 → Ok 空转(幂等,与 delete_acl 同口径)。
    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()>;

    /// scope_meta 全量(M48):档位快照 + 管理面清单共用;scope 升序。
    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>>;

    /// 档位行 UPSERT(M48):同 scope 覆盖 visibility。天花板校验在 serve
    /// 写入面收口(spec §4 三收口点),DAO 不判。
    async fn upsert_scope_meta(&self, scope: &str, visibility: Visibility) -> anyhow::Result<()>;

    /// 删档位行 = 回缺省 internal;行不存在 → Ok 空转(幂等)。
    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()>;
```

- [ ] **Step 3: 验证编译失败(实现方缺六方法)**

Run: `cargo build -p lingtai-core`
Expected: FAIL——`SqliteStore`/`PgStore`(及 lib.rs 测试模块的 TouchFail)报 missing trait method。

- [ ] **Step 4: sqlite.rs 迁移(SCHEMA_VERSION 与 MIGRATE_V15)**

`SCHEMA_VERSION` 14 → 15(doc 注补一行 v15 语义);`MIGRATE_V14` 常量之后加:

```rust
/// v15 迁移(M48,spec §1,与 PG `MIGRATE_V15` 语义等价):成员实体 +
/// 档位两表。纯增量:空表态非 personal scope 恒 internal 可见 = 现状
/// (零漂移)。`IF NOT EXISTS` 幂等(迁移链步与自愈重放共用)。
const MIGRATE_V15: &str = "
CREATE TABLE IF NOT EXISTS team_members (
  team       TEXT NOT NULL,
  \"user\"   TEXT NOT NULL,
  role       TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  created_at TEXT NOT NULL,
  modified_at TEXT NOT NULL,
  PRIMARY KEY (team, \"user\")
);
CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(\"user\");
CREATE TABLE IF NOT EXISTS scope_meta (
  scope       TEXT PRIMARY KEY,
  visibility  TEXT NOT NULL CHECK (visibility IN ('private','internal')),
  created_at  TEXT NOT NULL,
  modified_at TEXT NOT NULL
);
";
```

迁移分发(v13 块之后同房式追加;自愈沿 M10-TA4 教义):

```rust
        if version < 15 {
            // M48(spec §1):team_members + scope_meta 两表
            conn.execute_batch(MIGRATE_V15)
                .context("migrate to v15 (team_members + scope_meta)")?;
        } else if !table_exists(&conn, "team_members")? || !table_exists(&conn, "scope_meta")? {
            // M48 自愈(M10-TA4 教义):表缺失 → info + 补建空表;成员行
            // 丢失重授、档位行丢失回缺省 internal(向开放方向回退,语义
            // 安全,与 v8 空表重建 bootstrap 账号同族)
            tracing::info!(
                "team_members/scope_meta 表缺失(user_version=15 已记账):\
                 自愈补建空表(M48)"
            );
            conn.execute_batch(MIGRATE_V15)
                .context("self-heal recreate v15 tables")?;
        }
```

- [ ] **Step 5: sqlite.rs 固有(同步)DAO 六个(照 `set_project_team`/`list_project_team` 形态,`now_rfc3339()` 同源)**

```rust
    // ---- M48(spec §1):team_members + scope_meta DAO(v15 表;与 PG 实现等价) ----

    /// 全部成员行,team 升序(确定性,与 PG 同形——BINARY 序)。
    pub(crate) fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT team, \"user\", role, created_at, modified_at FROM team_members \
             ORDER BY team ASC, \"user\" ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(TeamMemberRow {
                team: r.get(0)?,
                user: r.get(1)?,
                role: Role::parse(&r.get::<_, String>(2)?)?,
                created_at: r.get(3)?,
                modified_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 成员行 UPSERT:created_at 首插定、modified_at 每写刷新。
    pub(crate) fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO team_members (team, \"user\", role, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(team, \"user\") DO UPDATE SET
               role = excluded.role,
               modified_at = excluded.modified_at",
            params![team, user, role.as_str(), now_rfc3339()],
        )?;
        Ok(())
    }

    /// 删成员行;行不存在 → Ok 空转(幂等)。
    pub(crate) fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM team_members WHERE team = ?1 AND \"user\" = ?2",
            params![team, user],
        )?;
        Ok(())
    }

    /// 全部档位行,scope 升序。
    pub(crate) fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT scope, visibility, created_at, modified_at FROM scope_meta \
             ORDER BY scope ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ScopeMetaRow {
                scope: r.get(0)?,
                visibility: Visibility::parse(&r.get::<_, String>(1)?)?,
                created_at: r.get(2)?,
                modified_at: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 档位行 UPSERT。
    pub(crate) fn upsert_scope_meta(&self, scope: &str, visibility: Visibility) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO scope_meta (scope, visibility, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(scope) DO UPDATE SET
               visibility = excluded.visibility,
               modified_at = excluded.modified_at",
            params![scope, visibility.as_str(), now_rfc3339()],
        )?;
        Ok(())
    }

    /// 删档位行(= 回缺省 internal);行不存在 → Ok 空转(幂等)。
    pub(crate) fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute("DELETE FROM scope_meta WHERE scope = ?1", params![scope])?;
        Ok(())
    }
```

(若 `Role::parse` 不可见/为私有名,用与既有 acl 读路一致的角色解析方式——读 `list_acl` 固有体照抄其解析行。)

- [ ] **Step 6: sqlite.rs trait 桥六个(照 `list_project_team` 桥形态,`on_blocking_pool` + clone)**

```rust
    // ---- M48(spec §1):team_members + scope_meta DAO trait 桥(阻塞池转发,同 project_team 先例) ----

    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_team_members()).await
    }

    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()> {
        let store = self.clone();
        let team = team.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.upsert_team_member(&team, &user, role)).await
    }

    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let team = team.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.delete_team_member(&team, &user)).await
    }

    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_scope_meta()).await
    }

    async fn upsert_scope_meta(&self, scope: &str, visibility: Visibility) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        on_blocking_pool(move || store.upsert_scope_meta(&scope, visibility)).await
    }

    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        on_blocking_pool(move || store.delete_scope_meta(&scope)).await
    }
```

- [ ] **Step 7: lib.rs TouchFail 转发(grep `TouchFail` 定位其 `impl StoreBackend`,照其既有 `delete_acl` 转发形态加六方法——直接透传内层 store,无记录需求)**

- [ ] **Step 8: 写 sqlite 测试(acl_roundtrip_and_migration_v6 同区追加)**

```rust
    #[tokio::test]
    async fn v15_team_members_scope_meta_roundtrip_and_selfheal() {
        let dir = tempdir().unwrap();
        let lt = Lingtai::open(dir.path().join("t.sqlite")).await.unwrap();
        // 成员 UPSERT 覆盖 + 全量升序 + 删除幂等
        lt.store.upsert_team_member("team:eng", "bob", Role::Writer).await.unwrap();
        lt.store.upsert_team_member("team:eng", "bob", Role::Admin).await.unwrap();
        lt.store.upsert_team_member("team:eng", "alice", Role::Reader).await.unwrap();
        let rows = lt.store.list_team_members().await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].user, "alice");
        assert_eq!(rows[1].role, Role::Admin);
        assert_ne!(rows[1].created_at, rows[1].modified_at); // 首插定 vs 每写刷新
        lt.store.delete_team_member("team:eng", "ghost").await.unwrap(); // 幂等空转
        // 档位 UPSERT 覆盖 + 删除(回缺省)
        lt.store.upsert_scope_meta("team:eng", Visibility::Private).await.unwrap();
        lt.store.upsert_scope_meta("team:eng", Visibility::Internal).await.unwrap();
        assert_eq!(lt.store.list_scope_meta().await.unwrap()[0].visibility, Visibility::Internal);
        lt.store.delete_scope_meta("team:eng").await.unwrap();
        assert!(lt.store.list_scope_meta().await.unwrap().is_empty());
        // 自愈:DROP 后重开补建空表
        lt.store.upsert_scope_meta("project:x", Visibility::Private).await.unwrap();
        drop(lt);
        let path = dir.path().join("t.sqlite");
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute("DROP TABLE scope_meta", []).unwrap();
        drop(raw);
        let lt2 = Lingtai::open(path).await.unwrap();
        assert!(lt2.store.list_scope_meta().await.unwrap().is_empty());
        assert_eq!(lt2.store.list_team_members().await.unwrap().len(), 2);
    }

    #[test]
    fn two_seg_root_three_forms() {
        assert_eq!(two_seg_root("team:eng:lingtai"), "team:eng");
        assert_eq!(two_seg_root("project:x"), "project:x");
        assert_eq!(two_seg_root("team:eng"), "team:eng");
    }
```

(测试助手名 `tempdir`/`Lingtai::open` 若与既有用例不同,照 `acl_roundtrip_and_migration_v6` 首几行的建库方式抄。)

- [ ] **Step 9: 跑测试验证通过**

Run: `cargo test -p lingtai-core v15_team_members two_seg_root`
Expected: PASS(3 个用例)

- [ ] **Step 10: lint + 提交**

```bash
cargo clippy -p lingtai-core --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(core): M48 v15 行类型与 DAO——team_members/scope_meta 两表 + StoreBackend 六方法(sqlite 链)"
```

---

### Task 2: PG 实现 + 双后端等价

**Files:**
- Modify: `crates/lingtai-core/src/pg.rs`(MIGRATE_V15 数组 + steps 行 + trait 六 impl)
- Test: `crates/lingtai-core/src/pg.rs`(tests 模块,acl_roundtrip_equivalent_across_backends 同区追加)

**Interfaces:**
- Consumes: Task 1 的类型与 trait 方法(签名逐字)。
- Produces: PG 链等价 DAO;跨后端等价测试 `team_members_scope_meta_equivalent_across_backends`(Task 4/5 回归依赖容器矩阵口径)。

- [ ] **Step 1: pg.rs 迁移(MIGRATE_V14 数组之后)**

```rust
/// v15(M48,spec §1,与 SQLite `MIGRATE_V15` 语义等价):成员实体 + 档位。
const MIGRATE_V15: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS team_members (
      team        TEXT NOT NULL,
      \"user\"    TEXT NOT NULL,
      role        TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
      created_at  TIMESTAMPTZ NOT NULL,
      modified_at TIMESTAMPTZ NOT NULL,
      PRIMARY KEY (team, \"user\")
    )",
    "CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(\"user\")",
    "CREATE TABLE IF NOT EXISTS scope_meta (
      scope       TEXT PRIMARY KEY,
      visibility  TEXT NOT NULL CHECK (visibility IN ('private','internal')),
      created_at  TIMESTAMPTZ NOT NULL,
      modified_at TIMESTAMPTZ NOT NULL
    )",
];
```

迁移步列表加一行(照 `(14, collect(MIGRATE_V14))` 形态):`(15, collect(MIGRATE_V15)),`;PG 侧 SCHEMA 版本常量注释同步补 v15 行。**PG 侧自愈**:沿 v14 的自愈惯例——查 pg.rs 既有 `table_exists`/探针段,为两表加同房式缺失重建(与 sqlite Step 4 同文案)。

- [ ] **Step 2: pg.rs trait 六 impl(照 set_acl/delete_acl 形态,直接 sqlx + `self.pool`)**

```rust
    // ---- M48(spec §1):team_members + scope_meta DAO(与 SQLite 同形同口径) ----

    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let rows = sqlx::query_as::<_, (String, String, String, String, String)>(
            "SELECT team, \"user\", role, created_at::text, modified_at::text FROM team_members \
             ORDER BY team ASC, \"user\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list team members")?;
        Ok(rows
            .into_iter()
            .map(|(team, user, role, created_at, modified_at)| TeamMemberRow {
                team,
                user,
                role: Role::parse(&role).map_err(anyhow::Error::new)?,
                created_at,
                modified_at,
            })
            .collect())
    }

    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO team_members (team, \"user\", role, created_at, modified_at)
             VALUES ($1, $2, $3, now(), now())
             ON CONFLICT (team, \"user\") DO UPDATE SET
               role = excluded.role, modified_at = now()",
        )
        .bind(team)
        .bind(user)
        .bind(role.as_str())
        .execute(&self.pool)
        .await
        .context("upsert team member")?;
        Ok(())
    }

    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM team_members WHERE team = $1 AND \"user\" = $2")
            .bind(team)
            .bind(user)
            .execute(&self.pool)
            .await
            .context("delete team member")?;
        Ok(())
    }

    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let rows = sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT scope, visibility, created_at::text, modified_at::text FROM scope_meta \
             ORDER BY scope ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list scope meta")?;
        Ok(rows
            .into_iter()
            .map(|(scope, visibility, created_at, modified_at)| ScopeMetaRow {
                scope,
                visibility: Visibility::parse(&visibility).map_err(anyhow::Error::new)?,
                created_at,
                modified_at,
            })
            .collect())
    }

    async fn upsert_scope_meta(&self, scope: &str, visibility: Visibility) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO scope_meta (scope, visibility, created_at, modified_at)
             VALUES ($1, $2, now(), now())
             ON CONFLICT (scope) DO UPDATE SET
               visibility = excluded.visibility, modified_at = now()",
        )
        .bind(scope)
        .bind(visibility.as_str())
        .execute(&self.pool)
        .await
        .context("upsert scope meta")?;
        Ok(())
    }

    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM scope_meta WHERE scope = $1")
            .bind(scope)
            .execute(&self.pool)
            .await
            .context("delete scope meta")?;
        Ok(())
    }
```

(时间列文本化往返若与既有 project_team impl 的 `created_at` 处理不一致,照该 impl 的逐字形态改——`ProjectTeamRow` 两后端 TEXT RFC3339 同形是既有口径,backend.rs:73-74 注。)

- [ ] **Step 3: 写跨后端等价测试(参数化模式照 acl_roundtrip_equivalent_across_backends)**

```rust
    #[tokio::test]
    async fn team_members_scope_meta_equivalent_across_backends() {
        // 两后端同一操作序列 → 同形结果(team 升序/scope 升序/UPSERT 覆盖/
        // 删除幂等);DSN 缺省值内置,容器缺席静默降级(test-all 口径)
        // 序列:upsert 两成员(覆盖一次)+ 两档位 → list → delete ghost → list
        // 断言:两后端行集字段级相等(时间戳除外,按既有等价测试惯例忽略)
    }
```

(测试体照 acl_roundtrip_equivalent_across_backends 的建库/参数化骨架展开;时间戳列按该测试既有口径处理。)

- [ ] **Step 4: 跑测试**

Run: `docker --context colima-dev ps`(确认 `lingtai-pg17-all` 活着)然后 `cargo test -p lingtai-core team_members_scope_meta_equivalent`
Expected: PASS 且日志无 skip-warn(容器缺席 = 补起容器再跑,不得带降级绿收工)

- [ ] **Step 5: lint + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(core): M48 v15 PG 链——迁移/DAO 六方法 + 双后端等价测试"
```

---

### Task 3: ScopeView 载荷扩展 + is_visible 四通道

**Files:**
- Modify: `crates/lingtai-core/src/backend.rs:104-138`(ScopeView 结构 + new + is_visible)
- Modify: `crates/lingtai-serve/src/auth.rs:489-498`(`ScopeGuard::scope_view()` 构造点——本任务暂传空快照保编译,Task 5 接真快照)
- Test: `crates/lingtai-core/src/lib.rs`(tests 模块 `bob_view` 助手区,5794 行附近)

**Interfaces:**
- Consumes: Task 1 的 `TeamMemberRow`/`two_seg_root`。
- Produces(Task 4 内存等价断言、Task 5 scope_view、Task 9 扩窗全部依赖):
  - `ScopeView { user: String, acl: Vec<AclRow>, memberships: Vec<TeamMemberRow>, private_roots: Vec<String> }`
  - `ScopeView::new(user, acl, memberships, private_roots)`(四参)
  - `is_visible(&self, scope: &str) -> bool`(四通道语义,spec §2.2 判定树)

- [ ] **Step 1: 改 ScopeView(backend.rs 104-138 区,doc 注同步改写为四通道语义)**

```rust
#[derive(Debug, Clone)]
pub struct ScopeView {
    /// 视角用户(`[auth] tokens` 解析出的 username;`personal:<me>` 判主)。
    pub user: String,
    /// ACL 快照(内存谓词的行授权输入;SQL 版不消费——走库内子查询)。
    acl: Vec<AclRow>,
    /// 本人成员行快照(M48):成员通道输入;role 在 is_visible 不消费
    /// (可见性不分角色),role_for/is_member 消费。
    memberships: Vec<TeamMemberRow>,
    /// private 根集合快照(M48):档位收紧输入(两段根全形)。
    private_roots: Vec<String>,
}

impl ScopeView {
    /// 构造(M48 四参):快照由调用方每请求取一次——serve 侧 ScopeGuard
    /// 的复用模式(超管/无鉴权不构造本视图,语义不变)。
    pub fn new(
        user: impl Into<String>,
        acl: Vec<AclRow>,
        memberships: Vec<TeamMemberRow>,
        private_roots: Vec<String>,
    ) -> Self {
        Self { user: user.into(), acl, memberships, private_roots }
    }

    /// 内存可见谓词(M48 四通道,spec §2.2;与 SQL 版同语义):
    /// ① personal 通道(不变):首段判主或显式行;
    /// ② 显式 ACL 行精确命中 → 可见(行 > 档位,R-M9-6 保留);
    /// ③ 成员通道(新):scope 落在本人任一成员根子树内;
    /// ④ 档位收紧(新):两段根 ∈ private 集合 → 不可见;
    /// ⑤ 否则可见(internal 兜底 = 现状)。
    pub fn is_visible(&self, scope: &str) -> bool {
        if let Some(rest) = scope.strip_prefix("personal:") {
            let owner = rest.split(':').next().unwrap_or_default();
            return owner == self.user
                || self.acl.iter().any(|r| r.scope == scope && r.user == self.user);
        }
        if self.acl.iter().any(|r| r.scope == scope && r.user == self.user) {
            return true;
        }
        if self.memberships.iter().any(|m| {
            scope == m.team || scope.starts_with(&format!("{}:", m.team))
        }) {
            return true;
        }
        let root = crate::backend::two_seg_root(scope);
        !self.private_roots.iter().any(|r| *r == root)
    }
}
```

- [ ] **Step 2: serve/auth.rs scope_view() 构造点同步(暂传空快照,编译绿;真快照在 Task 5)**

`auth.rs:494` 区 `ScopeView::new(ctx.user.clone(), self.acl.clone())` → `ScopeView::new(ctx.user.clone(), self.acl.clone(), Vec::new(), Vec::new())`(注:临时空快照 = 现状语义,M48 语义由 Task 5 接上)。

- [ ] **Step 3: 写 core 内存谓词用例(lib.rs tests,bob_view 助手旁)**

```rust
    fn bob_view_m48(
        acl: Vec<ViewAclRow>,
        memberships: Vec<TeamMemberRow>,
        private_roots: Vec<String>,
    ) -> ScopeView {
        ScopeView::new("bob", acl, memberships, private_roots)
    }

    #[tokio::test]
    async fn scope_view_m48_member_and_private_channels() {
        let member = |team: &str, role: Role| TeamMemberRow {
            team: team.into(), user: "bob".into(), role,
            created_at: String::new(), modified_at: String::new(),
        };
        // ③ 成员通道:成员根精确与三段子树均可见
        let v = bob_view_m48(vec![], vec![member("team:eng", Role::Reader)], vec![]);
        assert!(v.is_visible("team:eng"));
        assert!(v.is_visible("team:eng:lingtai"));
        assert!(!v.is_visible("team:engops")); // 前缀 != 子树(冒号分隔)
        // ④ 档位收紧:非成员 private 根及子树不可见
        let v = bob_view_m48(vec![], vec![], vec!["project:x".into()]);
        assert!(!v.is_visible("project:x"));
        assert!(v.is_visible("team:eng:lingtai")); // 非 private 根不受影响
        // ② 行 > 档位:private 根上的显式行仍开缝
        let v = bob_view_m48(
            vec![ViewAclRow { scope: "project:x".into(), user: "bob".into(), role: Role::Reader }],
            vec![],
            vec!["project:x".into()],
        );
        assert!(v.is_visible("project:x"));
        // ⑤ internal 兜底 + personal 通道不受档位影响
        let v = bob_view_m48(vec![], vec![], vec!["team:eng".into()]);
        assert!(v.is_visible("project:other"));
        assert!(!v.is_visible("personal:alice"));
        // personal 三段子树首段判主(M32 不变):bob 不可见 alice 子树
        assert!(!v.is_visible("personal:alice:lingtai"));
    }
```

(断言行 `assert!(!v.is_visible("team:eng:lingtai") == false || true)` 是笔误占位——**写 plan 时删掉该行**,只保留下一行组合断言。)

- [ ] **Step 4: 跑测试**

Run: `cargo test -p lingtai-core scope_view_m48`
Expected: PASS

- [ ] **Step 5: lint + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(core): M48 ScopeView 四通道——memberships/private_roots 载荷 + is_visible 升级"
```

---

### Task 4: SQL 谓词下推升级(两后端 list_memories_ranged)

**Files:**
- Modify: `crates/lingtai-core/src/sqlite.rs`(list_memories_ranged 的 vis_frag,~1026-1040 区)
- Modify: `crates/lingtai-core/src/pg.rs`(list_memories_ranged 的可见性片段——先 grep `scope IN (SELECT scope FROM scope_acl` 定位,同语义扩展)
- Test: `crates/lingtai-core/src/pg.rs`(双后端参数化用例)

**Interfaces:**
- Consumes: Task 1 DAO(测试造数用)、Task 3 四参 ScopeView。
- Produces: SQL 版谓词与内存版同语义(四路等价闭合:两表达 × 两后端)。

- [ ] **Step 1: sqlite vis_frag 扩展(零新绑定参数——两条 EXISTS 子查询全走 ?6)**

现有(M32 形态):

```rust
" AND (substr(scope, 1, 9) <> 'personal:' OR scope = ?7 \
   OR (substr(scope, 1, length(?7)) = ?7 \
       AND substr(scope, length(?7) + 1, 1) = ':') \
   OR scope IN (SELECT scope FROM scope_acl WHERE \"user\" = ?6))"
```

改为(M48 四通道;重排把 personal 精确/子树分支与显式行、成员通道前置,非 personal 分支吃 private 收紧):

```rust
" AND (scope = ?7 \
   OR (substr(scope, 1, length(?7)) = ?7 \
       AND substr(scope, length(?7) + 1, 1) = ':') \
   OR scope IN (SELECT scope FROM scope_acl WHERE \"user\" = ?6) \
   OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = ?6 \
              AND (scope = t.team OR scope LIKE t.team || ':%')) \
   OR (substr(scope, 1, 9) <> 'personal:' \
       AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private' \
                       AND (scope = m.scope OR scope LIKE m.scope || ':%'))))"
```

doc 注同步:四通道语义 + LIKE 安全前提(team 根白名单无 % _)。

- [ ] **Step 2: pg.rs 同语义扩展**

grep `scope IN (SELECT scope FROM scope_acl` 定位 pg 的 list_memories_ranged 可见性片段;按 Step 1 同一布尔结构改写(PG 占位符形态照该函数既有 $N 绑定;`team_members`/`scope_meta` 的 `"user"` 引号与 sqlite 一致)。**改完 SQL 布尔结构与 sqlite 逐子句对齐**。

- [ ] **Step 3: 写双后端参数化等价用例(pg.rs tests,acl_roundtrip_equivalent 同区)**

```rust
    #[tokio::test]
    async fn visible_predicate_m48_equivalent_across_backends_and_expressions() {
        // 造数(两库同序):alice 三条记忆(personal:alice / team:eng:lingtai /
        // project:x),bob 一条;成员 bob∈team:eng(reader);scope_meta
        // project:x=private;ACL 行 (project:x, carol, reader)
        // 断言(每库跑两遍:SQL 版 list_memories_ranged(Some(view)) ∪ 内存版
        // hybrid_search_visible 同 filter)——四路命中 id 集合逐路相等:
        //   alice 视图:{personal:alice, team:eng:lingtai}(非成员,project:x 收紧)
        //   bob 视图:{personal:bob, team:eng:lingtai}(成员子树)
        //   carol 视图:{project:x}(显式行开缝 private 库)
        //   空快照视图(无成员无档位) = 全可见(零漂移对照)
    }
```

(测试体照 acl_roundtrip_equivalent_across_backends 的两库骨架展开;内存路取 `Lingtai::hybrid_search_visible` 命中 id 集,SQL 路取 `list_memories_ranged` id 集。)

- [ ] **Step 4: 跑测试(容器必须活着)**

Run: `cargo test -p lingtai-core visible_predicate_m48`
Expected: PASS 且无降级

- [ ] **Step 5: lint + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(core): M48 行级谓词四通道 SQL 下推(sqlite/pg list_memories_ranged) + 四路等价"
```

---

### Task 5: role_for 五层序 + ScopeGuard 三快照

**Files:**
- Modify: `crates/lingtai-serve/src/auth.rs`(role_for 336-361、ScopeGuard 404-498、Denial 不变)
- Test: `crates/lingtai-serve/tests/acl_matrix.rs`(role_for_full_matrix / matrix_* 系列同区扩)

**Interfaces:**
- Consumes: Task 3 四参 ScopeView、Task 1 DAO。
- Produces: `role_for(auth, scope, acl, memberships, private_roots) -> Role`(五层序);`ScopeGuard` 字段 `memberships: Vec<TeamMemberRow>` / `private_roots: Vec<String>`;`denied()/role_for()/scope_view()/personal_default()/actor()` 签名不变、语义升级。

- [ ] **Step 1: role_for 改造(auth.rs 336-361 整函数替换)**

```rust
pub fn role_for(
    auth: &AuthContext,
    scope: &str,
    acl: &[lingtai_core::backend::AclRow],
    memberships: &[lingtai_core::backend::TeamMemberRow],
    private_roots: &[String],
) -> lingtai_core::backend::Role {
    use lingtai_core::backend::{two_seg_root, Role};
    if auth.is_super {
        return Role::Admin;
    }
    if let Some(row) = acl.iter().find(|r| r.scope == scope && r.user == auth.user) {
        return row.role;
    }
    // M48(spec §2.1 第 3 层):成员默认——scope 落在本人任一成员根子树内
    // → 成员角色(子树继承;继承语义从成员关系来,spec R-M48-3)
    if let Some(m) = memberships.iter().find(|m| {
        m.user == auth.user && (scope == m.team || scope.starts_with(&format!("{}:", m.team)))
    }) {
        return m.role;
    }
    // M32(spec §A1-2):三段子 scope personal:<owner>:<project> 归首段 owner
    // ——本人 admin、他人 None(口径不变)
    match scope
        .strip_prefix("personal:")
        .and_then(|rest| rest.split(':').next())
    {
        Some(user) if user == auth.user => Role::Admin,
        Some(_) => Role::None,
        // M48(spec §2.1 第 5 层):private 根兜底 None;其余共享 scope
        // 已认证 reader(internal 兜底 = 现状零漂移)
        None => {
            if private_roots.iter().any(|r| *r == two_seg_root(scope)) {
                Role::None
            } else {
                Role::Reader
            }
        }
    }
}
```

- [ ] **Step 2: ScopeGuard 三快照(for_identity 三取 + denied 传参 + scope_view 真快照)**

```rust
pub struct ScopeGuard {
    auth: Option<AuthContext>,
    acl: Vec<lingtai_core::backend::AclRow>,
    memberships: Vec<lingtai_core::backend::TeamMemberRow>,
    private_roots: Vec<String>,
}
```

`for_identity` 普通用户分支追加两次快照(list_team_members + list_scope_meta 过滤 private,与 list_acl 并列一次取值);`denied` 改为 `role_for(ctx, scope, &self.acl, &self.memberships, &self.private_roots)`;`scope_view` 构造传真快照(`self.memberships.clone(), self.private_roots.clone()`);`trusted()` 三空。

- [ ] **Step 3: acl_matrix.rs 扩矩阵(同区追加,复用既有 authed_test_app 造数助手)**

```rust
    // M48 成员继承矩阵:reader/writer/admin × (根, 三段子树) × private/internal
    #[tokio::test]
    async fn matrix_m48_member_subtree_inheritance() {
        // 造数:team:eng 成员 carol=writer;personal:alice:proj 记忆一条;
        // team:eng:lingtai 记忆一条;team:eng 设 private
        // 断言:carol 对 team:eng 与 team:eng:lingtai role=Writer(denied 无)
        //       carol 对 team:eng:lingtai 可见(scope_view 命中成员通道)
        //       非成员 dave 对 private 后的 team:eng 子树 role=None + 不可见
    }

    #[tokio::test]
    async fn matrix_m48_private_tightening_and_row_override() {
        // 造数:project:x 记忆;scope_meta project:x=private;显式行
        // (project:x, carol, reader)
        // 断言:非成员 dave 列表/检索均不见(空集非 403)
        //       carol 显式行开缝可见;carol 对 project:x role=Reader
        //       超管恒可见恒 Admin(旁路不变)
        //       无鉴权态全可见(零漂移)
        //       graph 面:apply_graph_row_visibility 吃同视图——private 后
        //       /api/graph 邻域不含 project:x 节点(既有
        //       graph_api_acl_denied_and_row_level_fail_closed 同款口径加档位断言)
    }
```

- [ ] **Step 4: 跑测试**

Run: `cargo test -p lingtai-serve matrix_m48 role_for`
Expected: PASS(既有 role_for_full_matrix 等不改——若其调用 role_for 旧签名则同文件补空参,属测试文件新增参数适配而非断言改动,允许)

- [ ] **Step 5: lint + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(serve): M48 role_for 五层序 + ScopeGuard 三快照——成员默认子树继承与 private 兜底"
```

---

### Task 6: REST teams 管理端点(4 路由 + 审计)

**Files:**
- Modify: `crates/lingtai-serve/src/api.rs`(routes + DTO + validate + handlers ×4 + 审计常量/函数)
- Test: `crates/lingtai-serve/tests/teams.rs`(新文件,`tests/common/mod.rs` 的 `authed_test_app` 复用)

**Interfaces:**
- Consumes: Task 1 DAO;`management_denied`/`error_response`/`audit_project_team_event` 形态。
- Produces: 路由 `GET /api/teams`、`GET /api/teams/{team}/members`、`PUT /api/teams/{team}/members/{user}`、`DELETE /api/teams/{team}/members/{user}`;校验函数 `team_member_validate(&str, &str, &str) -> Result<(String, String, Role), String>`;审计 `team.member_added|member_removed|member_role_changed`。

- [ ] **Step 1: 校验 + DTO + 审计(api.rs,project_team 区之后)**

```rust
// ---- M48(spec §5):团队成员管理端点(仅超管,/api/acl 同款门) ----

pub(crate) const TEAM_EVENT_MEMBER_ADDED: &str = "team.member_added";
pub(crate) const TEAM_EVENT_MEMBER_REMOVED: &str = "team.member_removed";
pub(crate) const TEAM_EVENT_MEMBER_ROLE_CHANGED: &str = "team.member_role_changed";

#[derive(serde::Serialize)]
struct TeamSummaryDto {
    team: String,
    members: usize,
    visibility: &'static str, // scope_meta 缺行 = internal(缺省档)
}

#[derive(serde::Serialize)]
struct TeamMemberDto {
    team: String,
    user: String,
    role: &'static str,
    created_at: String,
    modified_at: String,
}

/// team 根名白名单(与 user 名同口径——无冒号保两段根、无 % _ 保 LIKE
/// 前缀安全);PUT body {role} ∈ reader|writer|admin。
pub(crate) fn team_member_validate(team: &str, user: &str, role: &str) -> Result<(String, String, Role), String> {
    let re_name = |s: &str| {
        let mut cs = s.chars();
        matches!(cs.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
            && s.chars().count() <= 31
    };
    let t = team.trim().to_string();
    if !t.starts_with("team:") || !re_name(t.strip_prefix("team:").unwrap_or("")) {
        return Err(format!("team {team:?} 非法:team:<name> 两段根,name 走 ^[a-z0-9][a-z0-9_-]{{0,31}}$ 白名单"));
    }
    let u = user.trim().to_string();
    if !re_name(&u) {
        return Err(format!("user {user:?} 非法:走 ^[a-z0-9][a-z0-9_-]{{0,31}}$ 白名单"));
    }
    let r = Role::parse(role).map_err(|_| format!("role {role:?} 非法 (allowed: reader | writer | admin)"))?;
    Ok((t, u, r))
}

/// team.* 审计事件落库(payload {team, user[, role]};失败仅 warn——
/// audit_project_team_event 同款旁路口径)。
pub(crate) async fn audit_team_event(
    st: &Arc<AppState>, kind: &str, actor: &str, team: &str, user: &str, role: Option<&str>,
) {
    let mut payload = serde_json::json!({ "team": team, "user": user });
    if let Some(r) = role { payload["role"] = serde_json::json!(r); }
    let e = lingtai_core::model::NewEvent { kind: kind.to_string(), actor: actor.to_string(), payload };
    if let Err(err) = lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "team 审计事件落库失败(主操作已提交)");
    }
}
```

- [ ] **Step 2: 四个 handler(routes 注册进 build_router 的 acl/project-team 路由区)**

- `GET /api/teams`:`list_team_members()` + `list_scope_meta()` 聚合 distinct 根 → `Vec<TeamSummaryDto>`(team 升序);
- `GET /api/teams/{team}/members`:`list_team_members()` 过滤 team(升序)→ `Vec<TeamMemberDto>`;
- `PUT /api/teams/{team}/members/{user}` body `{role}`:`management_denied(auth, "teams")` 门 → `team_member_validate` → `upsert_team_member` → 200 回 `TeamMemberDto` → 审计(同 user 既有行 = `member_role_changed`,否则 `member_added`;判定用写前 `list_team_members()` 查一次);
- `DELETE /api/teams/{team}/members/{user}`:同门 → `delete_team_member` → 204 → 审计 `member_removed`。

(handler 代码形态逐字照 acl_put/acl_delete:State/Path/Extension/Json 解构 + management_denied 门 + validate 400 + store 调用 + error_response。)

- [ ] **Step 3: 写 serve 测试(tests/teams.rs 新文件)**

```rust
// 断言面(用 authed_test_app + 超管 token):
// 1. 非超管 PUT → 403{"error":"forbidden for scope teams as admin"} 形状
// 2. 超管 PUT carol writer → 200 回显;GET members 含 carol;
//    再 PUT carol admin → 审计流含 member_added 与 member_role_changed 各一条
// 3. PUT 非白名单 team 名(team:Eng!/team:x:y)→ 400
// 4. DELETE carol → 204;GET members 空;DELETE ghost → 204 幂等
// 5. GET /api/teams 聚合:成员行 + scope_meta 档位行汇 distinct,缺行 = internal
// 6. actor 断言:事件 actor = human:<超管用户名>
```

- [ ] **Step 4: 跑测试**

Run: `cargo test -p lingtai-serve --test teams`
Expected: PASS

- [ ] **Step 5: lint + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(serve): M48 团队成员管理端点四路由 + team.* 审计事件(仅超管)"
```

---

### Task 7: REST scope-meta 端点 + 天花板四收口

**Files:**
- Modify: `crates/lingtai-serve/src/api.rs`(校验 + handlers ×3 + `ceiling_violations` + `project_team_put` 挂点)
- Test: `crates/lingtai-serve/tests/teams.rs`(追加 409 矩阵)

**Interfaces:**
- Consumes: Task 1 DAO;Task 6 的门/审计形态;既有 `project_team_validate`/`project_team_put`(api.rs:2630 区)。
- Produces: 路由 `GET /api/scope-meta`、`PUT /api/scope-meta/{scope}`、`DELETE /api/scope-meta/{scope}`;`scope_meta_validate(&str, &str) -> Result<(String, Visibility), String>`;`ceiling_violations(st, project_override, team_override) -> Vec<(String, String)>`;403 face `"scope-meta"`。

- [ ] **Step 1: 校验 + 天花板函数**

```rust
pub(crate) const SCOPE_META_EVENT_VISIBILITY_CHANGED: &str = "scope_meta.visibility_changed";

/// scope_meta 写入校验:两段根形态 + team/project 前缀 + 白名单;
/// personal:* 拒绝(400)——personal 私有语义独立不可改档(spec §4)。
pub(crate) fn scope_meta_validate(scope: &str, visibility: &str) -> Result<(String, Visibility), String> {
    let s = scope.trim().to_string();
    if s.starts_with("personal:") {
        return Err(format!("scope {scope:?} 非法:personal scope 不参与档位(spec §4)"));
    }
    let segs: Vec<&str> = s.split(':').collect();
    if segs.len() != 2 || segs.iter().any(|x| x.is_empty())
        || (segs[0] != "team" && segs[0] != "project")
        || !segs[1].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        || segs[1].is_empty() || segs[1].chars().count() > 31
    {
        return Err(format!("scope {scope:?} 非法:须为两段根 team:<name> / project:<slug>"));
    }
    let v = Visibility::parse(visibility).map_err(|_| format!("visibility {visibility:?} 非法 (allowed: private | internal)"))?;
    Ok((s, v))
}

/// 天花板违例判定(M48 R-M48-4,spec §4):对每个相关映射,project 侧
/// 生效档位 > team 侧生效档位 → 违例。override 传 Some((scope, 目标档))
/// 表示该侧以目标档替换现值(None = 库内现值;缺行 = internal 缺省)。
async fn ceiling_violations(
    st: &Arc<AppState>,
    project_override: Option<(&str, Visibility)>,
    team_override: Option<(&str, Visibility)>,
) -> anyhow::Result<Vec<(String, String)>> {
    use lingtai_core::backend::StoreBackend;
    let maps = StoreBackend::list_project_team(&*st.lt.store).await?;
    let metas = StoreBackend::list_scope_meta(&*st.lt.store).await?;
    let vis = |scope: &str| {
        metas.iter().find(|m| m.scope == scope)
            .map(|m| m.visibility)
            .unwrap_or(Visibility::Internal)
    };
    let mut out = Vec::new();
    for m in maps {
        let pv = match &project_override {
            Some((s, v)) if *s == m.project => *v,
            _ => vis(&m.project),
        };
        let tv = match &team_override {
            Some((s, v)) if *s == m.team => *v,
            _ => vis(&m.team),
        };
        if pv.more_open_than(&tv) {
            out.push((m.project, m.team));
        }
    }
    Ok(out)
}

fn ceiling_too_open(violations: &[(String, String)]) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
            "violations": violations.iter().map(|(p, t)| serde_json::json!({"project": p, "team": t})).collect::<Vec<_>>(),
        })),
    ).into_response()
}
```

- [ ] **Step 2: 三 handler + project_team_put 挂点**

- `PUT /api/scope-meta/{scope}` body `{visibility}`:门(`management_denied(auth, "scope-meta")`)→ `scope_meta_validate` → 天花板:scope 为 `project:*` 时 `ceiling_violations(st, Some((&s, v)), None)`;为 `team:*` 时 `ceiling_violations(st, None, Some((&s, v)))`——非空 → 409;通过 → `upsert_scope_meta` → 200 回 `{scope, visibility}` → 审计 `scope_meta.visibility_changed`;
- `GET /api/scope-meta`:门 → `list_scope_meta()` → `[{scope, visibility}]`;
- `PUT /api/project-team/{project}`(既有 handler):UPSERT 之前追加 `ceiling_violations(st, Some((&project, vis_of(project))), Some((&team, vis_of(team))))`(两侧均取现值,project 无行 = internal 缺省)——非空 → 409(spec §4 收口点 3);
- `DELETE /api/scope-meta/{scope}`:门 → **scope 为 `project:*` 时先 `ceiling_violations(st, Some((&s, Visibility::Internal)), None)`——非空 → 409**(spec §4 收口点 4:删除使库面回落缺省 internal,视同调档校验;team 侧删除回落 internal 恒不违例,免校验)→ 通过 → `delete_scope_meta` → 204。

- [ ] **Step 3: 追加 409 矩阵测试(tests/teams.rs)**

```rust
    // 造数:project_team 映射 x→team:eng;记忆 project:x 一条
    // 1. PUT scope-meta/team:eng private(无冲突前提)→ 200;GET 含行
    // 2. PUT scope-meta/project:x internal → 409(violations 点名 x/team:eng)
    // 3. PUT scope-meta/project:x private → 200(收紧恒合法)
    // 4. 还原 team:eng internal;PUT project-team y→team:eng(private 已还原)
    //    重收 team:eng private → 409(收口点 2,列 y)
    // 5. team:eng internal 态 PUT project-team z→team:eng → 200(收口点 3 放行)
    // 6. PUT scope-meta/personal:alice private → 400(personal 拒设)
    // 7. 非超管 PUT scope-meta → 403(face = scope-meta)
    // 8. 审计流含 scope_meta.visibility_changed
    // 9. team:eng private 态 DELETE scope-meta/project:x → 409(收口点 4:
    //    删除回缺省亦受天花板);team:eng internal 态 DELETE → 204 幂等
    // 10. team:eng private 态 DELETE scope-meta/team:eng → 204(team 回落
    //     internal 恒不违例,免校验)
```

- [ ] **Step 4: 跑测试**

Run: `cargo test -p lingtai-serve --test teams`
Expected: PASS

- [ ] **Step 5: lint + 提交**

```bash
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(serve): M48 scope-meta 档位端点 + 天花板四收口 409(R-M48-4 两侧校验 + DELETE 收口)"
```

---

### Task 8: UI /teams 页(零 JS)

**Files:**
- Modify: `crates/lingtai-serve/src/ui.rs`(teams_page/teams_page_response + 三 form + POST 路由 `/ui/teams/set|delete|meta`)
- Modify: `crates/lingtai-serve/src/lib.rs`(router 挂 `/teams` GET + 三个 POST——与 `/acl` 挂法同位)

**Interfaces:**
- Consumes: Task 6/7 的 validate/审计函数(pub(crate));`acl_forbidden_response`(ui.rs:1359)复用。
- Produces: `/teams` 页(成员表 + 档位表 + 三表单);非超管 403 HTML(同 acl_page 模式)。

- [ ] **Step 1: 读模板**

Read `ui.rs:1348-1500`(`acl_page`/`acl_page_response`/`AclSetForm`/`AclDeleteForm`):页面骨架、form 解析、`acl_forbidden_response` 接线方式逐字沿用。

- [ ] **Step 2: 三 form + handler(照 AclSetForm/AclDeleteForm 逐字段形态)**

```rust
#[derive(Deserialize)]
struct TeamMemberForm { team: String, user: String, role: String }
#[derive(Deserialize)]
struct TeamMemberDeleteForm { team: String, user: String }
#[derive(Deserialize)]
struct ScopeMetaForm { scope: String, visibility: String }
```

- `teams_page`:GET `/teams`,`guard.scope_view()` 不消费;非超管 → `acl_forbidden_response` 等价(403 HTML);超管 → 表格(成员:team/user/role;档位:scope/visibility)+ 三表单(set 成员/delete 成员/设档位),POST 到 `/ui/teams/set`、`/ui/teams/delete`、`/ui/teams/meta`;
- 三个 POST handler:超管门 → 复用 Task 6/7 的 validate + store 调用 + 审计(actor 走 `ScopeGuard::actor()`,无鉴权态回退表单 actor 既有口径)→ 302 回 `/teams`(Post/Redirect/Get,照 acl set/delete 的回跳方式);
- 天花板 409 在 UI 呈现:meta 表单 handler 捕获 409 明细,渲染违例表(行 = project/team)。

- [ ] **Step 3: serve UI 测试(tests/serve.rs 追加)**

```rust
// 断言面:非超管 GET /teams → 403 页;超管 GET → 200 含"team_members"
// 表格与三 form;POST /ui/teams/set → 302 回跳且成员落地;
// POST /ui/teams/meta 设 private(违例态)→ 200 页含违例明细行
```

- [ ] **Step 4: 跑测试 + lint + 提交**

```bash
cargo test -p lingtai-serve --lib teams_ui 2>/dev/null; cargo test -p lingtai-serve teams
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(serve): M48 UI /teams 页(零 JS)——成员/档位表单 + 天花板 409 明细"
```

---

### Task 9: 检索扩窗缓解

**Files:**
- Modify: `crates/lingtai-core/src/lib.rs`(hybrid 检索的 over-fetch CAP 计算——grep `min(200` 定位窗宽分支)
- Test: `crates/lingtai-core/src/lib.rs`(tests 模块)

**Interfaces:**
- Consumes: Task 3 的 `ScopeView.private_roots`。
- Produces: private 根非空时两路窗口按既有"过滤在飞"倍数加宽(与 scope/时间过滤同款处理)。

- [ ] **Step 1: 读锚点**

Read `lib.rs` 中 over-fetch CAP 计算(grep `min(200` 与 `hybrid_recall`):既有 scope/时间过滤在飞时的加宽分支形态、倍数、截断口径逐字确认。

- [ ] **Step 2: 实现**

加宽条件并入:`view 存在 && !view.private_roots.is_empty()` 视同"过滤在飞"——触发同一加宽倍数(具体倍数/上限沿 Step 1 读到的既有分支,不发明新参数)。doc 注:spec §3 扩窗缓解,R-M48-5 deferred(tantivy 组合下推)的过渡方案。

- [ ] **Step 3: 测试**

```rust
    #[tokio::test]
    async fn hybrid_widens_windows_when_private_roots_in_flight() {
        // 造数:大量 team:eng 行 + 少量 personal:bob 行;private 根 team:eng
        // 断言:bob 视图检索命中 = 可见行全集(不被 private 行挤占截断);
        //       空快照对照不变(零漂移)
    }
```

- [ ] **Step 4: 跑测试 + lint + 提交**

```bash
cargo test -p lingtai-core hybrid_widens_windows
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(core): M48 检索扩窗——private 根在飞视同过滤加宽两路窗口"
```

---

### Task 10: promote 资格门扩展

**Files:**
- Modify: `crates/lingtai-dream/src/promote.rs`(is_member 260-263 签名 + promote_pass 快照 + L1/L2 调用点)
- Test: `crates/lingtai-dream/src/promote.rs`(943 区 is_member 用例扩)

**Interfaces:**
- Consumes: Task 1 的 `TeamMemberRow` + DAO。
- Produces: `is_member(acl, memberships, scope, user) -> bool`(显式行 ≥Writer **或** 成员默认 ≥Writer)。

- [ ] **Step 1: is_member 改造(整函数替换,doc 注同步)**

```rust
/// 资格门纯函数(R-M44-2 + M48 扩,spec §6):显式 ACL 行 ≥Writer,
/// 或成员默认 ≥Writer(目标落在本人在 team_members 的某根子树内——
/// M44「共享是成员的授权行为」在成员实体上的真载体;L2 目标 team:<name>
/// 恰为成员根,L1 目标 project:<slug> 不在 team 子树故不受影响)。
/// 超管旁路不进本判定(调用方只喂原始行,与 serve 视图两层正交,口径不变)。
fn is_member(
    acl: &[AclRow],
    memberships: &[TeamMemberRow],
    scope: &str,
    user: &str,
) -> bool {
    if acl.iter().any(|r| r.scope == scope && r.user == user && r.role >= Role::Writer) {
        return true;
    }
    memberships.iter().any(|m| {
        m.user == user
            && m.role >= Role::Writer
            && (scope == m.team || scope.starts_with(&format!("{}:", m.team)))
    })
}
```

- [ ] **Step 2: promote_pass 接线(grep `is_member(&acl` 定位 L1 调用点 535 区与 L2 调用点)**

- 每轮取一次快照:`let memberships = lt.store.list_team_members().await?;`(紧挨既有 acl 快照取值处);
- L1/L2 两处调用改 `is_member(&acl, &memberships, &target, &owner)`。

- [ ] **Step 3: 测试扩(943 区)**

```rust
    // 新增断言(在既有 is_member 用例后):
    // 1. 成员默认:memberships=[(team:eng, alice, writer)],scope=team:eng → true
    // 2. 成员子树:scope=team:eng:sub → true;scope=project:x → false(L1 不受影响)
    // 3. reader 成员不晋:role=reader → false
    // 4. 显式行仍独立生效:无成员份,ACL 行 (project:x, alice, writer) → true
    // 5. 他人成员行不越:user=bob 的行,判 alice → false
```

- [ ] **Step 4: 跑测试 + lint + 提交**

```bash
cargo test -p lingtai-dream is_member promote
cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all
git add -A && git commit -m "feat(dream): M48 promote 资格门扩成员默认——L2 团队成员获泛化资格,L1 零漂移"
```

---

### Task 11: docs 滚动 + 全量终验

**Files:**
- Modify: `docs/architecture.md` + `docs/architecture.zh-CN.md`(§3.2 v15 行 / §4.1 档位小节 / §4.2 谓词形状 / §4.4 管理面 / §6.1 检索扩窗一句)
- Modify: `docs/api.md` + `docs/api.zh-CN.md`(六端点 + 409 形状 + face 名)
- Test: `scripts/test-all.sh` 全量

- [ ] **Step 1: architecture.md 双语更新(中文段先写,英文主档按既有术语表同步——handoff/scope/visibility 术语照 integrations 惯例)**

§3.2 迁移账加:`| v15 | team_members 成员实体 + scope_meta 档位(M48;成员子树继承 + GitLab 式天花板) |`;
§4.1 末尾加档位小节(private/internal 缺省 internal、三段子跟随根、personal 拒设、显式行 > 档位);
§4.2 谓词改四通道(SQL 全文照 Task 4 Step 1);
§4.4 加六端点与两个 403 face、409 天花板形状;
§6.1 加一句扩窗缓解(private 根在飞视同过滤在飞)+ deferred 注记(R-M48-5,tantivy 组合下推为后续优化路径)。

- [ ] **Step 2: api.md 双语更新(六端点表 + 请求/响应形状 + 403/409 JSON 例)**

- [ ] **Step 3: 全量终验**

```bash
scripts/test-all.sh && tail -5 target/test-all.log
# 期望:== test-all EXIT rc=0 ==;期间既有测试零改动(diff 既有测试文件应全为空)
```

- [ ] **Step 4: 零漂移硬验证**

```bash
git diff m48-team-visibility~10 --stat -- 'crates/*/tests/' 'crates/*/src/**/tests' 2>/dev/null || true
# 人工核对:既有测试文件在该分支的改动仅为 Task 5 允许的 role_for 签名参数适配
bash scripts/accept-m3.sh   # 期望绿(冻结验收零改动照过)
```

- [ ] **Step 5: 提交**

```bash
git add -A && git commit -m "docs: M48 文档滚动——architecture §3.2/§4/§6.1 与 api.md 六端点(双语)"
```

---

## 任务依赖图

```
Task 1 ──→ Task 2 ──→ Task 4
   │           └──────→ Task 10
   ├──→ Task 3 ──→ Task 5 ──→ Task 6 ──→ Task 7 ──→ Task 8
   └───────────→ Task 9
全部 ──→ Task 11
```

串行执行按编号即可(1→11);Task 9 可与 Task 5-8 并行(不同 crate 面)。
