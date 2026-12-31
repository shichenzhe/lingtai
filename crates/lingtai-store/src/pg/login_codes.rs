//! login_codes 域 DAO（pg 侧真体）。镜像：`sqlite/login_codes.rs`
use super::*;

impl PgStore {
    pub(crate) async fn create_login_code(
        &self,
        code: &NewLoginCode,
    ) -> anyhow::Result<LoginCodeRow> {
        let id = new_ulid();
        let now = Utc::now();
        // 入参 expires_at 是 serve 写入面生成的 RFC3339——解析失败防御位 Invalid
        let expires = DateTime::parse_from_rfc3339(&code.expires_at)
            .with_context(|| format!("parse login_code expires_at {}", code.expires_at))?
            .with_timezone(&Utc);
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for create_login_code")?;
        // 签发顺手清同 user 的过期/已用行（低频管理操作，零新调度——契约注记）
        sqlx::query(
            "DELETE FROM login_codes WHERE username = $1 AND (used_at IS NOT NULL OR expires_at <= $2)",
        )
        .bind(&code.user)
        .bind(now)
        .execute(&mut *tx)
        .await
        .context("purge stale login codes")?;
        sqlx::query(
            "INSERT INTO login_codes (id, code_hash, username, cookie_value, path_prefix, \
             expires_at, used_at, created_at) VALUES ($1, $2, $3, $4, $5, $6, NULL, $7)",
        )
        .bind(&id)
        .bind(login_code_hash(&code.code))
        .bind(&code.user)
        .bind(&code.cookie_value)
        .bind(&code.path_prefix)
        .bind(expires)
        .bind(now)
        .execute(&mut *tx)
        .await
        .context("insert login code")?;
        tx.commit().await.context("commit create_login_code")?;
        Ok(LoginCodeRow {
            id,
            user: code.user.clone(),
            cookie_value: code.cookie_value.clone(),
            path_prefix: code.path_prefix.clone(),
            expires_at: code.expires_at.clone(),
            used_at: None,
            created_at: now.to_rfc3339(),
        })
    }

    pub(crate) async fn consume_login_code(
        &self,
        code: &str,
    ) -> anyhow::Result<Option<LoginCodeRow>> {
        let now = Utc::now();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for consume_login_code")?;
        // 条件 UPDATE 单赢（一次性）：行锁在此取——并发双兑换后到者 0 行命中
        let n = sqlx::query(
            "UPDATE login_codes SET used_at = $1 \
             WHERE code_hash = $2 AND used_at IS NULL AND expires_at > $1",
        )
        .bind(now)
        .bind(login_code_hash(code))
        .execute(&mut *tx)
        .await
        .context("consume login code")?
        .rows_affected();
        if n == 0 {
            return Ok(None);
        }
        let row = sqlx::query_as::<
            _,
            (
                String,
                String,
                String,
                String,
                DateTime<Utc>,
                Option<DateTime<Utc>>,
                DateTime<Utc>,
            ),
        >(
            "SELECT id, username, cookie_value, path_prefix, expires_at, used_at, created_at \
               FROM login_codes WHERE code_hash = $2 AND used_at = $1",
        )
        .bind(now)
        .bind(login_code_hash(code))
        .fetch_optional(&mut *tx)
        .await
        .context("read consumed login code")?;
        tx.commit().await.context("commit consume_login_code")?;
        Ok(row.map(
            |(id, user, cookie_value, path_prefix, expires_at, used_at, created_at)| LoginCodeRow {
                id,
                user,
                cookie_value,
                path_prefix,
                expires_at: expires_at.to_rfc3339(),
                used_at: used_at.map(|t| t.to_rfc3339()),
                created_at: created_at.to_rfc3339(),
            },
        ))
    }
}
