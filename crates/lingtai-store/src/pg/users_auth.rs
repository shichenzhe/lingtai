//! users_auth 域 DAO（pg 侧真体）。镜像：`sqlite/users_auth.rs`
use super::*;

impl PgStore {
    /// token_hash 等值查（认证路径，v16 起改 JOIN）：`user_tokens` 等值命中
    /// 后 JOIN `users` 取身份，`disabled_at IS NULL` 过滤——禁用即该用户
    /// **全部** token 齐失效（多 token 下语义自然升级）；v17 起另加
    /// `(t.expires_at IS NULL OR t.expires_at > $2)` 过滤——过期即与未知
    /// token 同语义（None → REST 401，不新增变体）。「now」由 Rust 侧
    /// 现算 RFC3339 UTC 串**绑定传参**（不落 DB 时钟 `now()`——双后端
    /// 无时区/精度漂移面，TEXT 与 TEXT 同型比较）；与 created_at 同格式
    /// 同精度（固定 9 位纳秒定长），同格式 RFC3339 UTC 串的差异只落在
    /// 数字位，**字典序即时间序**——SQL 字符串比较即时间比较（`>` 严格：
    /// 到期瞬间不再放行；差异位均为数字，任何常规 collation 下数字序
    /// 一致）。未命中（含禁用/过期行）→ None。
    pub(crate) async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        let row = sqlx::query(
            "SELECT u.username, u.is_admin, u.display_name, u.email, u.created_at, u.disabled_at
               FROM user_tokens t JOIN users u ON u.username = t.username
              WHERE t.token_hash = $1 AND u.disabled_at IS NULL
                AND (t.expires_at IS NULL OR t.expires_at > $2)",
        )
        .bind(token_hash)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .fetch_optional(&self.pool)
        .await
        .context("find user by token hash")?;
        row.map(|r| Self::row_to_user(&r)).transpose()
    }

    /// 单个用户精确读（管理面前置查询）。
    pub(crate) async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        let row = sqlx::query(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users WHERE username = $1",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await
        .context("get user")?;
        row.map(|r| Self::row_to_user(&r)).transpose()
    }

    /// 全部用户，username 升序（`COLLATE "C"`——list_acl 同先例，与
    /// SQLite BINARY 序跨后端同形）。
    pub(crate) async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        let rows = sqlx::query(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users \
             ORDER BY username COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list users")?;
        rows.iter().map(Self::row_to_user).collect()
    }

    /// 建用户 + 首枚令牌（v16 起 token 面在 user_tokens；单事务原子——
    /// 令牌 INSERT 撞 UNIQUE 时 users 行一并回滚）；username 主键 /
    /// token_hash 唯一索引兜底——重复由调用方前置 get_user 判 409，库级
    /// 约束为并发兜底。首枚 label="created"（区分迁移 "migrated" 与
    /// reset 行）。`expires_at` Some = 首枚带 TTL
    /// （JIT 登录尊重 TTL——镜像 issue_token 形态），None = 永久（缺省
    /// 零漂移）。
    pub(crate) async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for create user")?;
        sqlx::query(
            "INSERT INTO users (username, is_admin, created_at, disabled_at)
             VALUES ($1, $2, $3, NULL)",
        )
        .bind(username)
        .bind(is_admin)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .context("insert user")?;
        sqlx::query(
            "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
             VALUES ($1, $2, 'created', $3, $4)",
        )
        .bind(username)
        .bind(token_hash)
        .bind(&now)
        .bind(expires_at)
        .execute(&mut *tx)
        .await
        .context("insert first user token")?;
        tx.commit().await.context("commit create user")?;
        Ok(())
    }

    /// 签发一枚令牌（可选 TTL）：hash 入 user_tokens（明文
    /// 永不落库）；`expires_at` = RFC3339 UTC 到期串（None = 永久——
    /// 缺省零漂移，按次登录可选；到期串由调用方用与 DAO 同源
    /// 的 RFC3339 工具现算，钳制与换算归 REST/CLI 层）；用户不存在 →
    /// NotFound（同事务先判）。返回新行 id（RETURNING）。
    ///
    /// 竞窗（终审 Task1-②，已知接受）：READ COMMITTED 下 COUNT→INSERT
    /// 之间可有并发删用户提交——失败以 username 外键 FK 违例响亮落面而
    /// 非 NotFound，重登即可自愈；与 sqlite 同锁无窗不等价是已知接受。
    pub(crate) async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for issue token")?;
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM users WHERE username = $1")
            .bind(username)
            .fetch_one(&mut *tx)
            .await
            .context("check user exists for issue token")?
            .try_get(0)
            .context("check user exists for issue token")?;
        ensure_user_exists(n as usize, username)?;
        let id: i64 = sqlx::query(
            "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(username)
        .bind(token_hash)
        .bind(label)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .bind(expires_at)
        .fetch_one(&mut *tx)
        .await
        .context("insert user token")?
        .try_get(0)
        .context("decode user token id")?;
        tx.commit().await.context("commit issue token")?;
        Ok(id)
    }

    /// 用户令牌列表：id 升序（= 签发序，两后端同形）；`expires_at` 如实
    /// （Some = RFC3339 到期串 / None = 永久）；用户不存在 → 空集
    /// （404 归调用方前置 get_user）。
    pub(crate) async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        let rows = sqlx::query(
            "SELECT id, label, created_at, expires_at FROM user_tokens
              WHERE username = $1 ORDER BY id ASC",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .context("list user tokens")?;
        rows.iter().map(Self::row_to_token).collect()
    }

    /// 吊销一枚令牌：username 定域（不可跨用户吊销）；返回删除行数
    /// （幂等：行不存在 → 0）。
    pub(crate) async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        let res = sqlx::query("DELETE FROM user_tokens WHERE username = $1 AND id = $2")
            .bind(username)
            .bind(id)
            .execute(&self.pool)
            .await
            .context("revoke user token")?;
        Ok(res.rows_affected())
    }

    /// 重置 token（替代 v15 单列 set_user_token_hash）：吊销
    /// 全部旧令牌 + 同事务签发一枚 label="reset" 新令牌（「重置 = 核弹」
    /// 心智在多 token 下保持）；用户不存在 → NotFound（404）。
    ///
    /// 竞窗（终审 Task1-②，已知接受）：READ COMMITTED 下 COUNT→INSERT
    /// 之间可有并发删用户提交——失败以 username 外键 FK 违例响亮落面而
    /// 非 NotFound，重登即可自愈；与 sqlite 同锁无窗不等价是已知接受。
    pub(crate) async fn reset_user_token(
        &self,
        username: &str,
        token_hash: &str,
    ) -> anyhow::Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for reset user token")?;
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM users WHERE username = $1")
            .bind(username)
            .fetch_one(&mut *tx)
            .await
            .context("check user exists for reset token")?
            .try_get(0)
            .context("check user exists for reset token")?;
        ensure_user_exists(n as usize, username)?;
        sqlx::query("DELETE FROM user_tokens WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("revoke all user tokens (reset)")?;
        sqlx::query(
            "INSERT INTO user_tokens (username, token_hash, label, created_at)
             VALUES ($1, $2, 'reset', $3)",
        )
        .bind(username)
        .bind(token_hash)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .execute(&mut *tx)
        .await
        .context("insert reset user token")?;
        tx.commit().await.context("commit reset user token")?;
        Ok(())
    }

    /// 升降超管位：单语句条件 UPDATE——降级需存在**其他**超管行
    /// （最后超管锁死；判定与写入同语句，rows_affected 判
    /// 定，[`PgStore::disable_user_guard_last_admin`] 同房式）；返回是否
    /// 生效（false = 锁死拒绝或行不存在——调用方以前置 get_user 区分
    /// 404 与 409）；升级恒放行。
    pub(crate) async fn set_user_admin(
        &self,
        username: &str,
        is_admin: bool,
    ) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE users SET is_admin = $2 WHERE username = $1
             AND ($2 OR (SELECT COUNT(*) FROM users WHERE is_admin AND username <> $1) > 0)",
        )
        .bind(username)
        .bind(is_admin)
        .execute(&self.pool)
        .await
        .context("set user admin guarded by last-admin lock")?;
        Ok(res.rows_affected() > 0)
    }

    /// 用户档案更新（v24）：逐字段独立（None = 不改；Some("") = 清空
    /// 落 NULL；Some(v) = 设值）；行不存在 → Ok(false)（set_user_admin
    /// 同款）。空串落 NULL 与 sqlite 同口径——不存空串。
    pub(crate) async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE users SET
               display_name = CASE WHEN $2::text = '' THEN NULL ELSE COALESCE($2::text, display_name) END,
               email = CASE WHEN $3::text = '' THEN NULL ELSE COALESCE($3::text, email) END
             WHERE username = $1",
        )
        .bind(username)
        .bind(display_name)
        .bind(email)
        .execute(&self.pool)
        .await
        .context("update user profile")?;
        Ok(res.rows_affected() > 0)
    }

    /// 软禁用（true 落当前时间戳）/ 启用（false 置 NULL——Option 绑定）；
    /// 用户不存在 → NotFound。禁用即该用户全部 token 齐失效（认证 JOIN
    /// 过滤，v16 语义自然升级）。最后超管锁死保护在 serve 层前置判定。
    pub(crate) async fn set_user_disabled(
        &self,
        username: &str,
        disabled: bool,
    ) -> anyhow::Result<()> {
        let ts = disabled.then(|| Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true));
        let res = sqlx::query("UPDATE users SET disabled_at = $2 WHERE username = $1")
            .bind(username)
            .bind(ts)
            .execute(&self.pool)
            .await
            .context("set user disabled")?;
        ensure_user_exists(res.rows_affected() as usize, username)
    }

    /// 锁死保护单语句化：条件 UPDATE（判定与写入同
    /// 语句，rows_affected 判定；并发语义见 trait 文档）。
    pub(crate) async fn disable_user_guard_last_admin(
        &self,
        username: &str,
    ) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE users SET disabled_at = $2 WHERE username = $1
             AND (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)",
        )
        .bind(username)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .execute(&self.pool)
        .await
        .context("disable user guarded by last-admin lock")?;
        Ok(res.rows_affected() > 0)
    }

    /// 锁死保护版级联删除（v16 起形态调整）：`FOR UPDATE` 行锁
    /// 前置判定 guard（行不存在 → false；锁死拒绝 → false）——v16 起
    /// user_tokens FK 要求**子行先行**（先删 users 行会被外键拒绝），
    /// 单语句条件删除不可行；行锁串行化同目标并发，跨行计数窗与
    /// disable 版同性质（trait 文档）。通过后同事务子行清理 + users 删。
    pub(crate) async fn delete_user_cascade_guard_last_admin(
        &self,
        username: &str,
    ) -> anyhow::Result<bool> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for guarded delete user cascade")?;
        let ok: Option<bool> = sqlx::query(
            "SELECT (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)
               FROM users WHERE username = $1 FOR UPDATE",
        )
        .bind(username)
        .fetch_optional(&mut *tx)
        .await
        .context("lock user row for guarded delete user cascade")?
        .map(|r| r.try_get(0))
        .transpose()
        .context("lock user row for guarded delete user cascade")?;
        if !matches!(ok, Some(true)) {
            tx.commit()
                .await
                .context("commit guarded delete user cascade (no-op)")?;
            return Ok(false);
        }
        sqlx::query("DELETE FROM user_tokens WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("cascade delete user_tokens rows for user")?;
        sqlx::query("DELETE FROM scope_acl WHERE \"user\" = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("cascade delete scope_acl rows for user")?;
        sqlx::query("DELETE FROM users WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("delete user guarded by last-admin lock")?;
        tx.commit()
            .await
            .context("commit guarded delete user cascade")?;
        Ok(true)
    }

    /// users 行 → [`UserRecord`]（列序与各查询一致，RFC3339 TEXT 直读）。
    fn row_to_user(r: &sqlx::postgres::PgRow) -> anyhow::Result<UserRecord> {
        Ok(UserRecord {
            username: r.try_get(0).context("decode user username")?,
            is_admin: r.try_get(1).context("decode user is_admin")?,
            display_name: r.try_get(2).context("decode user display_name")?,
            email: r.try_get(3).context("decode user email")?,
            created_at: r.try_get(4).context("decode user created_at")?,
            disabled_at: r.try_get(5).context("decode user disabled_at")?,
        })
    }

    /// user_tokens 行 → [`TokenRecord`]（列序与 [`PgStore`] 的
    /// list_tokens 一致，RFC3339 TEXT 直读；不含 token_hash——凭证机密
    /// 面不出 DAO）。v17 起含 expires_at（NULL = 永久）。
    fn row_to_token(r: &sqlx::postgres::PgRow) -> anyhow::Result<TokenRecord> {
        Ok(TokenRecord {
            id: r.try_get(0).context("decode token id")?,
            label: r.try_get(1).context("decode token label")?,
            created_at: r.try_get(2).context("decode token created_at")?,
            expires_at: r.try_get(3).context("decode token expires_at")?,
        })
    }
}
