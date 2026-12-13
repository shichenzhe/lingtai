//! users/auth/token 域 DAO（sqlite 侧真体）。镜像：`pg/users_auth.rs`
use super::*;

impl SqliteStore {
    /// users 行 → [`UserRecord`]（列序与各查询一致）。
    fn row_to_user(r: &rusqlite::Row) -> rusqlite::Result<UserRecord> {
        Ok(UserRecord {
            username: r.get(0)?,
            is_admin: r.get(1)?,
            display_name: r.get(2)?,
            email: r.get(3)?,
            created_at: r.get(4)?,
            disabled_at: r.get(5)?,
        })
    }

    /// user_tokens 行 → [`TokenRecord`]（列序与 [`SqliteStore::list_tokens`]
    /// 一致；不含 token_hash——凭证机密面不出 DAO）。
    fn row_to_token(r: &rusqlite::Row) -> rusqlite::Result<TokenRecord> {
        Ok(TokenRecord {
            id: r.get(0)?,
            label: r.get(1)?,
            created_at: r.get(2)?,
            expires_at: r.get(3)?,
        })
    }

    /// token_hash 等值查（认证路径，v16 起改 JOIN）：`user_tokens` 等值命中
    /// 后 JOIN `users` 取身份，`disabled_at IS NULL` 过滤——禁用即该用户
    /// **全部** token 齐失效（多 token 下语义自然升级）；v17 起另加
    /// `(t.expires_at IS NULL OR t.expires_at > ?2)` 过滤——过期即与未知
    /// token 同语义（None → REST 401，不新增变体）。「now」由 Rust 侧
    /// 现算 RFC3339 UTC 串**绑定传参**（不落 DB 时钟——双后端无时区/精度
    /// 漂移面）；与 created_at 同格式同精度（固定 9 位纳秒定长），同格式
    /// RFC3339 UTC 串的差异只落在数字位，**字典序即时间序**——SQL 字符串
    /// 比较即时间比较（`>` 严格：到期瞬间不再放行；SQLite BINARY 序 =
    /// 字节序）。未命中（含禁用/过期行）→ None。
    pub(crate) fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT u.username, u.is_admin, u.display_name, u.email, u.created_at, u.disabled_at
               FROM user_tokens t JOIN users u ON u.username = t.username
              WHERE t.token_hash = ?1 AND u.disabled_at IS NULL
                AND (t.expires_at IS NULL OR t.expires_at > ?2)",
        )?;
        let mut rows = stmt.query_map(params![token_hash, now_rfc3339()], Self::row_to_user)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    /// 单个用户精确读（管理面前置查询）。
    pub(crate) fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users WHERE username = ?1",
        )?;
        let mut rows = stmt.query_map(params![username], Self::row_to_user)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    /// 全部用户，username 升序（BINARY 序，与 PG COLLATE "C" 对齐）。
    pub(crate) fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users ORDER BY username ASC",
        )?;
        let rows = stmt.query_map([], Self::row_to_user)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 用户档案更新（v24）：逐字段独立（None = 不改；Some("") = 清空
    /// 落 NULL；Some(v) = 设值）；返回是否有行（行不存在 Ok(false)，
    /// set_user_admin 同款）。空串落 NULL 与 PG 同口径——不存空串，
    /// 读回即「未设置」。
    pub(crate) fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE users SET
               display_name = CASE WHEN ?2 = '' THEN NULL ELSE COALESCE(?2, display_name) END,
               email = CASE WHEN ?3 = '' THEN NULL ELSE COALESCE(?3, email) END
             WHERE username = ?1",
            params![username, display_name, email],
        )?;
        Ok(n > 0)
    }

    /// 建用户 + 首枚令牌（v16 起 token 面在 user_tokens；username 主键 /
    /// token_hash 唯一索引兜底——重复由调用方前置 get_user 判 409，库级
    /// 约束为并发兜底）。单事务两步（令牌 INSERT 撞 UNIQUE 时 users 行
    /// 一并回滚——与 PG 同语义）；首枚 label="created"（区分迁移
    /// "migrated" 与 reset 行）。`expires_at`
    /// Some = 首枚带 TTL（JIT 登录尊重 TTL——镜像 issue_token 形态），
    /// None = 永久（缺省零漂移）。
    pub(crate) fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute_batch("BEGIN")?;
        let inner = || -> anyhow::Result<()> {
            conn.execute(
                "INSERT INTO users (username, is_admin, created_at, disabled_at)
                 VALUES (?1, ?2, ?3, NULL)",
                params![username, is_admin, now_rfc3339()],
            )
            .context("insert user")?;
            conn.execute(
                "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
                 VALUES (?1, ?2, 'created', ?3, ?4)",
                params![username, token_hash, now_rfc3339(), expires_at],
            )
            .context("insert first user token")?;
            Ok(())
        };
        match inner() {
            Ok(()) => conn.execute_batch("COMMIT").context("commit create user"),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// 签发一枚令牌（可选 TTL）：hash 入 user_tokens（明文
    /// 永不落库）；`expires_at` = RFC3339 UTC 到期串（None = 永久——
    /// 缺省零漂移，按次登录可选；到期串由调用方用与本 DAO 同源
    /// 的 RFC3339 工具现算，钳制与换算归 REST/CLI 层）；用户不存在 →
    /// NotFound（同锁先判，无竞态窗）。返回新行 id。
    pub(crate) fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM users WHERE username = ?1",
            params![username],
            |r| r.get(0),
        )?;
        ensure_user_exists(n as usize, username)?;
        conn.execute(
            "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![username, token_hash, label, now_rfc3339(), expires_at],
        )
        .context("insert user token")?;
        Ok(conn.last_insert_rowid())
    }

    /// 用户令牌列表：id 升序（= 签发序，两后端同形）；`expires_at` 如实
    /// （Some = RFC3339 到期串 / None = 永久）；用户不存在 → 空集
    /// （404 归调用方前置 get_user）。
    pub(crate) fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, label, created_at, expires_at FROM user_tokens
              WHERE username = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![username], Self::row_to_token)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 吊销一枚令牌：username 定域（不可跨用户吊销）；返回删除行数
    /// （幂等：行不存在 → 0）。
    pub(crate) fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(
                "DELETE FROM user_tokens WHERE username = ?1 AND id = ?2",
                params![username, id],
            )
            .context("revoke user token")?;
        u64::try_from(n).context("token revoke count overflow")
    }

    /// 重置 token（替代 v15 单列 set_user_token_hash）：吊销
    /// 全部旧令牌 + 同锁签发一枚 label="reset" 新令牌（「重置 = 核弹」
    /// 心智在多 token 下保持）；单事务（新令牌 INSERT 撞 UNIQUE 时旧令牌
    /// 不丢——与 PG 同语义，防半态锁死）；用户不存在 → NotFound。
    pub(crate) fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM users WHERE username = ?1",
            params![username],
            |r| r.get(0),
        )?;
        ensure_user_exists(n as usize, username)?;
        conn.execute_batch("BEGIN")?;
        let inner = || -> anyhow::Result<()> {
            conn.execute(
                "DELETE FROM user_tokens WHERE username = ?1",
                params![username],
            )
            .context("revoke all user tokens (reset)")?;
            conn.execute(
                "INSERT INTO user_tokens (username, token_hash, label, created_at)
                 VALUES (?1, ?2, 'reset', ?3)",
                params![username, token_hash, now_rfc3339()],
            )
            .context("insert reset user token")?;
            Ok(())
        };
        match inner() {
            Ok(()) => conn
                .execute_batch("COMMIT")
                .context("commit reset user token"),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// 升降超管位：单语句条件 UPDATE——降级需存在**其他**超管行
    /// （最后超管锁死；判定与写入同语句，rows_affected 判
    /// 定）；返回是否生效（false = 锁死拒绝或行不存在——调用方以前置
    /// get_user 区分 404 与 409）；升级恒放行。
    pub(crate) fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE users SET is_admin = ?2 WHERE username = ?1
                 AND (?2 OR (SELECT COUNT(*) FROM users WHERE is_admin AND username <> ?1) > 0)",
                params![username, is_admin],
            )
            .context("set user admin guarded by last-admin lock")?;
        Ok(n > 0)
    }

    /// 软禁用（true 落当前时间戳）/ 启用（false 置 NULL——Option 绑定，
    /// None 即 SQL NULL）；用户不存在 → NotFound。禁用即该用户全部 token
    /// 齐失效（认证 JOIN 过滤，v16 语义自然升级）。最后超管锁死保护在
    /// serve 层前置判定。
    pub(crate) fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        let ts = disabled.then(now_rfc3339);
        let n = self.update_users_row(
            "UPDATE users SET disabled_at = ?2 WHERE username = ?1",
            username,
            ts,
        )?;
        ensure_user_exists(n, username)
    }

    /// 锁死保护单语句化：条件 UPDATE（判定与写入同
    /// 语句，rows_affected 判定；并发语义见 trait 文档）。
    pub(crate) fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE users SET disabled_at = ?2 WHERE username = ?1
                 AND (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)",
                params![username, now_rfc3339()],
            )
            .context("disable user guarded by last-admin lock")?;
        Ok(n > 0)
    }

    /// 锁死保护版级联删除（v16 起形态调整）：guard 谓词与
    /// disable 版同式**先判**（单连接互斥下无并发窗），通过后同锁子行
    /// 清理（user_tokens / scope_acl——FK 要求子行先行，先删 users 行
    /// 会被外键拒绝）+ users 删；行已消失 / 锁死拒绝 → false。
    pub(crate) fn delete_user_cascade_guard_last_admin(
        &self,
        username: &str,
    ) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let ok: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE username = ?1
               AND (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1))",
            params![username],
            |r| r.get(0),
        )?;
        if !ok {
            return Ok(false);
        }
        conn.execute(
            "DELETE FROM user_tokens WHERE username = ?1",
            params![username],
        )
        .context("cascade delete user_tokens rows for user")?;
        conn.execute(
            "DELETE FROM scope_acl WHERE \"user\" = ?1",
            params![username],
        )
        .context("cascade delete scope_acl rows for user")?;
        let n = conn
            .execute("DELETE FROM users WHERE username = ?1", params![username])
            .context("delete user guarded by last-admin lock")?;
        Ok(n > 0)
    }

    /// users 行 UPDATE 的公共底座（返回受影响行数）。
    fn update_users_row<P: rusqlite::ToSql>(
        &self,
        sql: &str,
        username: &str,
        extra: P,
    ) -> anyhow::Result<usize> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(sql, params![username, extra])
            .context("update users row")?;
        Ok(n)
    }

    // ---- handoffs DAO（v13 表；与 PG 实现等价，双后端同形） ----
}
