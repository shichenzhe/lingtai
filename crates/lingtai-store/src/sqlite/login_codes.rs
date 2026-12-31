//! login_codes 域 DAO（sqlite 侧真体）。镜像：`pg/login_codes.rs`
use super::*;

impl SqliteStore {
    /// 行 → [`LoginCodeRow`]（列序与 [`SqliteStore::consume_login_code`] 的查询一致；
    /// 哈希不出 DAO——兑换按明文入参现算等值查）。
    fn row_to_login_code(r: &rusqlite::Row) -> rusqlite::Result<LoginCodeRow> {
        Ok(LoginCodeRow {
            id: r.get(0)?,
            user: r.get(1)?,
            cookie_value: r.get(2)?,
            path_prefix: r.get(3)?,
            expires_at: r.get(4)?,
            used_at: r.get(5)?,
            created_at: r.get(6)?,
        })
    }

    pub(crate) fn create_login_code(&self, code: &NewLoginCode) -> anyhow::Result<LoginCodeRow> {
        let id = new_ulid();
        let now = now_rfc3339();
        let conn = self.inner.conn.lock().unwrap();
        // 签发顺手清同 user 的过期/已用行（低频管理操作，零新调度——契约注记）
        conn.execute(
            "DELETE FROM login_codes WHERE username = ?1 AND (used_at IS NOT NULL OR expires_at <= ?2)",
            params![code.user, now],
        )?;
        conn.execute(
            "INSERT INTO login_codes (id, code_hash, username, cookie_value, path_prefix, \
             expires_at, used_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7)",
            params![
                id,
                login_code_hash(&code.code),
                code.user,
                code.cookie_value,
                code.path_prefix,
                code.expires_at,
                now
            ],
        )?;
        Ok(LoginCodeRow {
            id,
            user: code.user.clone(),
            cookie_value: code.cookie_value.clone(),
            path_prefix: code.path_prefix.clone(),
            expires_at: code.expires_at.clone(),
            used_at: None,
            created_at: now,
        })
    }

    pub(crate) fn consume_login_code(&self, code: &str) -> anyhow::Result<Option<LoginCodeRow>> {
        let now = now_rfc3339();
        let conn = self.inner.conn.lock().unwrap();
        // 条件 UPDATE 单赢（一次性）：已兑的行 used_at 非 NULL，第二次不命中
        let n = conn.execute(
            "UPDATE login_codes SET used_at = ?1 \
             WHERE code_hash = ?2 AND used_at IS NULL AND expires_at > ?1",
            params![now, login_code_hash(code)],
        )?;
        if n == 0 {
            return Ok(None);
        }
        let mut stmt = conn.prepare(
            "SELECT id, username, cookie_value, path_prefix, expires_at, used_at, created_at \
               FROM login_codes WHERE code_hash = ?1 AND used_at = ?2",
        )?;
        let mut rows =
            stmt.query_map(params![login_code_hash(code), now], Self::row_to_login_code)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }
}
