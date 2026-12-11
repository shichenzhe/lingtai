//! ACL/团队/档位域 DAO（sqlite 侧真体）。镜像：`pg/acl_team.rs`
use super::*;

impl SqliteStore {
    /// 全部 ACL 行，按 `(scope, user)` 升序（确定性，与 PG 同形）。
    pub(crate) fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT scope, \"user\", role FROM scope_acl ORDER BY scope ASC, \"user\" ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let role: String = r.get(2)?;
            Ok(AclRow {
                scope: r.get(0)?,
                user: r.get(1)?,
                role: Role::from_str(&role).map_err(|e| from_sql_conv(2, e))?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// ACL 行 UPSERT：同 `(scope, user)` 覆盖 role；入参校验
    /// （空 scope/user、`Role::None` → Invalid）先行。
    pub(crate) fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        ensure_acl_input(scope, user, role).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO scope_acl (scope, \"user\", role) VALUES (?1, ?2, ?3)
             ON CONFLICT(scope, \"user\") DO UPDATE SET role = excluded.role",
            params![scope, user, role.as_str()],
        )?;
        Ok(())
    }

    /// 删 ACL 行；行不存在 → Ok 空转（幂等）。
    pub(crate) fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM scope_acl WHERE scope = ?1 AND \"user\" = ?2",
            params![scope, user],
        )?;
        Ok(())
    }

    // ---- project_team DAO（v12 表；与 PG 实现等价，双后端参数化测试） ----

    /// 全部归属行，按 `project` 升序（确定性，与 PG 同形——BINARY 序）。
    pub(crate) fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project, team, created_at, modified_at FROM project_team \
             ORDER BY project ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ProjectTeamRow {
                project: r.get(0)?,
                team: r.get(1)?,
                created_at: r.get(2)?,
                modified_at: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 归属行 UPSERT：同 `project` 覆盖 `team`；`created_at` 首插定、
    /// `modified_at` 每写刷新（纳秒定宽 RFC3339 串，与 PG 同形——
    /// `set_gen_cache` 的 updated_at 同语义）。slug/scope 全形校验不在
    /// DAO（serve 写入面收口，users 先例）。
    pub(crate) fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO project_team (project, team, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(project) DO UPDATE SET
               team = excluded.team,
               modified_at = excluded.modified_at",
            params![project, team, now_rfc3339()],
        )?;
        Ok(())
    }

    /// 删归属行；行不存在 → Ok 空转（幂等）。
    pub(crate) fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM project_team WHERE project = ?1",
            params![project],
        )?;
        Ok(())
    }

    // ---- team_members + scope_meta DAO(v15 表;与 PG 实现等价) ----

    /// 全部成员行,team 升序(确定性,与 PG 同形——BINARY 序)。
    pub(crate) fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT team, \"user\", role, created_at, modified_at FROM team_members \
             ORDER BY team ASC, \"user\" ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let role: String = r.get(2)?;
            Ok(TeamMemberRow {
                team: r.get(0)?,
                user: r.get(1)?,
                role: Role::from_str(&role).map_err(|e| from_sql_conv(2, e))?,
                created_at: r.get(3)?,
                modified_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 成员行 UPSERT:created_at 首插定、modified_at 每写刷新。
    pub(crate) fn upsert_team_member(
        &self,
        team: &str,
        user: &str,
        role: Role,
    ) -> anyhow::Result<()> {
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
            "SELECT scope, visibility, name, note, created_at, modified_at FROM scope_meta \
             ORDER BY scope ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let visibility: String = r.get(1)?;
            Ok(ScopeMetaRow {
                scope: r.get(0)?,
                visibility: Visibility::parse(&visibility).map_err(|e| from_sql_conv(1, e))?,
                name: r.get(2)?,
                note: r.get(3)?,
                created_at: r.get(4)?,
                modified_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 档位行 UPSERT（visibility + name + note 全行覆盖）。
    pub(crate) fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        name: Option<&str>,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO scope_meta (scope, visibility, name, note, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT(scope) DO UPDATE SET
               visibility = excluded.visibility,
               name = excluded.name,
               note = excluded.note,
               modified_at = excluded.modified_at",
            params![scope, visibility.as_str(), name, note, now_rfc3339()],
        )?;
        Ok(())
    }

    /// 删档位行(= 回缺省 internal);行不存在 → Ok 空转(幂等)。
    pub(crate) fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute("DELETE FROM scope_meta WHERE scope = ?1", params![scope])?;
        Ok(())
    }

    // ---- users DAO（v8 表；与 PG 实现等价，双后端参数化测试） ----
    // ---- token 面：user_tokens 多 token DAO ----
}
