//! webhooks 域 DAO（pg 侧真体）。镜像：`sqlite/webhooks.rs`
use super::*;

impl PgStore {
    pub(crate) async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<crate::backend::WebhookRecord> {
        let id = new_ulid();
        let created_at = Utc::now();
        // 游标初值 = 当时最大 event id（ULID 时间序 DESC LIMIT 1；无历史 NULL）
        let cursor: Option<String> = sqlx::query("SELECT id FROM events ORDER BY id DESC LIMIT 1")
            .fetch_optional(&self.pool)
            .await
            .context("read max event id for webhook cursor")?
            .map(|r| r.try_get(0))
            .transpose()
            .context("decode max event id")?;
        sqlx::query(
            "INSERT INTO webhooks (id, url, secret, kinds, enabled, last_delivered_id, created_at)
             VALUES ($1, $2, $3, $4::jsonb, TRUE, $5, $6)",
        )
        .bind(&id)
        .bind(url)
        .bind(secret)
        .bind(serde_json::to_string(kinds).context("serialize webhook kinds")?)
        .bind(cursor.clone().unwrap_or_default())
        .bind(created_at)
        .execute(&self.pool)
        .await
        .context("insert webhook")?;
        Ok(crate::backend::WebhookRecord {
            id,
            url: url.to_string(),
            secret: secret.to_string(),
            kinds: kinds.to_vec(),
            enabled: true,
            last_delivered_id: cursor.unwrap_or_default(),
            created_at: ts_str(&created_at),
        })
    }

    pub(crate) async fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
        let rows = sqlx::query(
            "SELECT id, url, secret, kinds::text, enabled, last_delivered_id, created_at
             FROM webhooks ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list webhooks")?;
        rows.iter().map(pg_webhook_row).collect()
    }

    pub(crate) async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
        // 三段独立 UPDATE（None 跳过；参数化无拼接面）
        if let Some(u) = url {
            sqlx::query("UPDATE webhooks SET url = $2 WHERE id = $1")
                .bind(id)
                .bind(u)
                .execute(&self.pool)
                .await
                .context("update webhook url")?;
        }
        if let Some(k) = kinds {
            sqlx::query("UPDATE webhooks SET kinds = $2::jsonb WHERE id = $1")
                .bind(id)
                .bind(serde_json::to_string(k).context("serialize webhook kinds")?)
                .execute(&self.pool)
                .await
                .context("update webhook kinds")?;
        }
        if let Some(e) = enabled {
            sqlx::query("UPDATE webhooks SET enabled = $2 WHERE id = $1")
                .bind(id)
                .bind(e)
                .execute(&self.pool)
                .await
                .context("update webhook enabled")?;
        }
        let row = sqlx::query(
            "SELECT id, url, secret, kinds::text, enabled, last_delivered_id, created_at
             FROM webhooks WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("read updated webhook")?;
        row.map(|r| pg_webhook_row(&r)).transpose()
    }

    pub(crate) async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query("DELETE FROM webhooks WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("delete webhook")?;
        Ok(res.rows_affected() > 0)
    }

    pub(crate) async fn set_webhook_cursor(
        &self,
        id: &str,
        last_delivered_id: &str,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE webhooks SET last_delivered_id = $2 WHERE id = $1")
            .bind(id)
            .bind(last_delivered_id)
            .execute(&self.pool)
            .await
            .context("update webhook cursor")?;
        Ok(())
    }
}

/// webhooks 行解码（模块级公共：list/update 共用；kinds JSONB
/// `::text` 读出后解析回 Vec，损坏 = 空集 fail-open——行由本 DAO 写入，
/// 损坏即外部手工改库，投递面退化为「订阅全部」可观测不炸调度器）。
fn pg_webhook_row(r: &sqlx::postgres::PgRow) -> anyhow::Result<crate::backend::WebhookRecord> {
    let kinds_text: Option<String> = r.try_get(3).context("decode webhook kinds")?;
    let kinds = kinds_text
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default();
    Ok(crate::backend::WebhookRecord {
        id: r.try_get(0).context("decode webhook id")?,
        url: r.try_get(1).context("decode webhook url")?,
        secret: r.try_get(2).context("decode webhook secret")?,
        kinds,
        enabled: r.try_get(4).context("decode webhook enabled")?,
        last_delivered_id: r.try_get(5).context("decode webhook cursor")?,
        created_at: ts_str(
            &r.try_get::<DateTime<Utc>, _>(6)
                .context("decode created_at")?,
        ),
    })
}
