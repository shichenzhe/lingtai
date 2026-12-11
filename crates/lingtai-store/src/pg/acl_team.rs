//! acl_team 域 DAO（pg 侧真体）。镜像：`sqlite/acl_team.rs`
use super::*;

impl PgStore {
    /// 全部 ACL 行，按 `(scope, user)` 升序（与 SQLite 同形）。
    /// `COLLATE "C"`——PG 缺省排序随库 locale 走
    /// （中文 scope 在 ICU/libc 排序下与 SQLite BINARY 序不一致），
    /// 显式 C 序使两后端对同一行集给同一顺序（list wire 双后端等价）。
    pub(crate) async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        let rows = sqlx::query(
            "SELECT scope, \"user\", role FROM scope_acl \
             ORDER BY scope COLLATE \"C\" ASC, \"user\" COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list acl")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let scope: String = r.try_get(0).context("decode acl scope")?;
            let user: String = r.try_get(1).context("decode acl user")?;
            let role: String = r.try_get(2).context("decode acl role")?;
            // CHECK 约束保证取值合法；此处失败即库被绕过直写——明确报错
            let role = Role::from_str(&role)
                .map_err(|e| anyhow::anyhow!("scope_acl 行 ({scope},{user}) 角色非法：{e}"))?;
            out.push(AclRow { scope, user, role });
        }
        Ok(out)
    }

    /// ACL 行 UPSERT：同 `(scope, user)` 覆盖 role；入参校验
    /// （空 scope/user、`Role::None` → Invalid）与 SQLite 同口径。
    pub(crate) async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        ensure_acl_input(scope, user, role).map_err(anyhow::Error::new)?;
        sqlx::query(
            "INSERT INTO scope_acl (scope, \"user\", role) VALUES ($1, $2, $3)
             ON CONFLICT (scope, \"user\") DO UPDATE SET role = excluded.role",
        )
        .bind(scope)
        .bind(user)
        .bind(role.as_str())
        .execute(&self.pool)
        .await
        .context("set acl")?;
        Ok(())
    }

    /// 删 ACL 行；行不存在 → Ok 空转（幂等，与 SQLite 同口径）。
    pub(crate) async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM scope_acl WHERE scope = $1 AND \"user\" = $2")
            .bind(scope)
            .bind(user)
            .execute(&self.pool)
            .await
            .context("delete acl")?;
        Ok(())
    }

    /// 全部归属行，按 `project` 升序（与 SQLite 同形）。`COLLATE "C"`
    /// 显式字节序（`list_acl`/`list_users` 同先例——PG 缺省排序随库 locale
    /// 走，显式 C 序使两后端对同一行集给同一顺序）。
    pub(crate) async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        let rows = sqlx::query(
            "SELECT project, team, created_at, modified_at FROM project_team \
             ORDER BY project COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list project_team")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let project: String = r.try_get(0).context("decode project_team project")?;
            let team: String = r.try_get(1).context("decode project_team team")?;
            let created_at: String = r.try_get(2).context("decode project_team created_at")?;
            let modified_at: String = r.try_get(3).context("decode project_team modified_at")?;
            out.push(ProjectTeamRow {
                project,
                team,
                created_at,
                modified_at,
            });
        }
        Ok(out)
    }

    /// 归属行 UPSERT：同 `project` 覆盖 `team`；`created_at` 首插定、
    /// `modified_at` 每写刷新（时间串 Rust 侧生成纳秒定宽 RFC3339，与
    /// SQLite 同形——`set_gen_cache` 的 updated_at 同先例）。slug/scope
    /// 全形校验不在 DAO（serve 写入面收口，users 先例）。
    pub(crate) async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        sqlx::query(
            "INSERT INTO project_team (project, team, created_at, modified_at)
             VALUES ($1, $2, $3, $3)
             ON CONFLICT (project) DO UPDATE SET
               team = excluded.team,
               modified_at = excluded.modified_at",
        )
        .bind(project)
        .bind(team)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("set project_team")?;
        Ok(())
    }

    /// 删归属行；行不存在 → Ok 空转（幂等，与 SQLite 同口径）。
    pub(crate) async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM project_team WHERE project = $1")
            .bind(project)
            .execute(&self.pool)
            .await
            .context("delete project_team")?;
        Ok(())
    }

    /// 全部成员行，按 `(team, "user")` 升序（与 SQLite 同形）。
    /// `COLLATE "C"` 显式字节序（`list_acl`/`list_project_team` 同先例——
    /// PG 缺省排序随库 locale 走，显式 C 序使两后端对同一行集给同一顺序，
    /// 对齐 SQLite BINARY 序）。
    pub(crate) async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let rows = sqlx::query(
            "SELECT team, \"user\", role, created_at, modified_at FROM team_members \
             ORDER BY team COLLATE \"C\" ASC, \"user\" COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list team members")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let team: String = r.try_get(0).context("decode team_members team")?;
            let user: String = r.try_get(1).context("decode team_members user")?;
            let role: String = r.try_get(2).context("decode team_members role")?;
            let created_at: String = r.try_get(3).context("decode team_members created_at")?;
            let modified_at: String = r.try_get(4).context("decode team_members modified_at")?;
            // CHECK 约束保证取值合法；此处失败即库被绕过直写——明确报错
            let role = Role::from_str(&role)
                .map_err(|e| anyhow::anyhow!("team_members 行 ({team},{user}) 角色非法：{e}"))?;
            out.push(TeamMemberRow {
                team,
                user,
                role,
                created_at,
                modified_at,
            });
        }
        Ok(out)
    }

    /// 成员行 UPSERT：同 `(team, "user")` 覆盖 role；`created_at`
    /// 首插定、`modified_at` 每写刷新（时间串 Rust 侧生成纳秒定宽
    /// RFC3339，与 SQLite 同形——`set_project_team` 同先例）。名单是授权
    /// 数据，写侧白名单校验不在 DAO（serve 写入面收口，users/project_team
    /// 先例）。
    pub(crate) async fn upsert_team_member(
        &self,
        team: &str,
        user: &str,
        role: Role,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        sqlx::query(
            "INSERT INTO team_members (team, \"user\", role, created_at, modified_at)
             VALUES ($1, $2, $3, $4, $4)
             ON CONFLICT (team, \"user\") DO UPDATE SET
               role = excluded.role,
               modified_at = excluded.modified_at",
        )
        .bind(team)
        .bind(user)
        .bind(role.as_str())
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("upsert team member")?;
        Ok(())
    }

    /// 删成员行；行不存在 → Ok 空转（幂等，与 SQLite 同口径）。
    pub(crate) async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM team_members WHERE team = $1 AND \"user\" = $2")
            .bind(team)
            .bind(user)
            .execute(&self.pool)
            .await
            .context("delete team member")?;
        Ok(())
    }

    /// 全部档位行，按 `scope` 升序（与 SQLite 同形）。
    /// `COLLATE "C"` 显式字节序（`list_team_members` 同先例）。
    pub(crate) async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let rows = sqlx::query(
            "SELECT scope, visibility, name, note, created_at, modified_at FROM scope_meta \
             ORDER BY scope COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list scope meta")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let scope: String = r.try_get(0).context("decode scope_meta scope")?;
            let visibility: String = r.try_get(1).context("decode scope_meta visibility")?;
            let name: Option<String> = r.try_get(2).context("decode scope_meta name")?;
            let note: Option<String> = r.try_get(3).context("decode scope_meta note")?;
            let created_at: String = r.try_get(4).context("decode scope_meta created_at")?;
            let modified_at: String = r.try_get(5).context("decode scope_meta modified_at")?;
            // CHECK 约束保证取值合法；此处失败即库被绕过直写——明确报错
            let visibility = Visibility::parse(&visibility)
                .map_err(|e| anyhow::anyhow!("scope_meta 行 ({scope}) 档位非法：{e}"))?;
            out.push(ScopeMetaRow {
                scope,
                visibility,
                name,
                note,
                created_at,
                modified_at,
            });
        }
        Ok(out)
    }

    /// 档位行 UPSERT：同 `scope` 覆盖 visibility + name + note；`created_at`
    /// 首插定、`modified_at` 每写刷新（`upsert_team_member` 同先例）。
    /// 天花板校验不在 DAO（serve 写入面收口，spec §4 三收口点）。
    pub(crate) async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        sqlx::query(
            "INSERT INTO scope_meta (scope, visibility, name, note, created_at, modified_at)
             VALUES ($1, $2, $3, $4, $5, $5)
             ON CONFLICT (scope) DO UPDATE SET
               visibility = excluded.visibility,
               name = excluded.name,
               note = excluded.note,
               modified_at = excluded.modified_at",
        )
        .bind(scope)
        .bind(visibility.as_str())
        .bind(name)
        .bind(note)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("upsert scope meta")?;
        Ok(())
    }

    /// 删档位行 = 回缺省 internal；行不存在 → Ok 空转（幂等，与
    /// SQLite 同口径）。
    pub(crate) async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM scope_meta WHERE scope = $1")
            .bind(scope)
            .execute(&self.pool)
            .await
            .context("delete scope meta")?;
        Ok(())
    }
}
