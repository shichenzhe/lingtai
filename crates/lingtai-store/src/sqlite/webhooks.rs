//! webhooks 域 DAO（sqlite 侧真体）。镜像：`pg/webhooks.rs`
use super::*;

impl SqliteStore {
    /// 行解码（kinds JSON 串解析回 Vec；损坏串 = 空集 fail-open——行由
    /// 本 DAO 写入，损坏即外部手工改库，投递面退化为「订阅全部」可观测
    /// 不炸调度器）。
    fn webhook_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::backend::WebhookRecord> {
        let kinds_raw: String = r.get(3)?;
        let kinds = serde_json::from_str::<Vec<String>>(&kinds_raw).unwrap_or_default();
        Ok(crate::backend::WebhookRecord {
            id: r.get(0)?,
            url: r.get(1)?,
            secret: r.get(2)?,
            kinds,
            enabled: r.get::<_, i64>(4)? != 0,
            last_delivered_id: r.get(5)?,
            created_at: r.get(6)?,
        })
    }

    /// 建订阅：游标初值 = 当时最大 event id（ULID 时间序，
    /// `ORDER BY id DESC LIMIT 1`；无历史 = 空串）——新订阅从创建时刻起
    /// 不回放历史。
    pub(crate) fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<crate::backend::WebhookRecord> {
        let id = new_ulid();
        let created_at = now_rfc3339();
        let kinds_json = serde_json::to_string(kinds).context("serialize webhook kinds")?;
        let conn = self.inner.conn.lock().unwrap();
        let cursor: Option<String> = conn
            .query_row("SELECT id FROM events ORDER BY id DESC LIMIT 1", [], |r| {
                r.get(0)
            })
            .ok();
        let last_delivered_id = cursor.clone().unwrap_or_default();
        conn.execute(
            "INSERT INTO webhooks (id, url, secret, kinds, enabled, last_delivered_id, created_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6)",
            params![id, url, secret, kinds_json, last_delivered_id, created_at],
        )
        .context("insert webhook")?;
        Ok(crate::backend::WebhookRecord {
            id,
            url: url.to_string(),
            secret: secret.to_string(),
            kinds: kinds.to_vec(),
            enabled: true,
            last_delivered_id,
            created_at,
        })
    }

    /// 全部订阅按 id 升序（含 disabled——管理面全量，调度器过滤 enabled）。
    pub(crate) fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, url, secret, kinds, enabled, last_delivered_id, created_at
                          FROM webhooks ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], Self::webhook_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 部分更新（None 字段不动；单连接锁内逐条 UPDATE，见空段即无操作）；
    /// 返回更新后完整行；行不存在 → None。
    pub(crate) fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        // M-10 修复波：三段 UPDATE 单事务（崩溃不留部分更新）
        conn.execute_batch("BEGIN")?;
        let result = (|| -> anyhow::Result<()> {
            if let Some(u) = url {
                conn.execute("UPDATE webhooks SET url = ?2 WHERE id = ?1", params![id, u])
                    .context("update webhook url")?;
            }
            if let Some(k) = kinds {
                let kj = serde_json::to_string(k).context("serialize webhook kinds")?;
                conn.execute(
                    "UPDATE webhooks SET kinds = ?2 WHERE id = ?1",
                    params![id, kj],
                )
                .context("update webhook kinds")?;
            }
            if let Some(e) = enabled {
                conn.execute(
                    "UPDATE webhooks SET enabled = ?2 WHERE id = ?1",
                    params![id, e as i64],
                )
                .context("update webhook enabled")?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => conn
                .execute_batch("COMMIT")
                .context("commit update webhook")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        let updated = conn
            .query_row(
                "SELECT id, url, secret, kinds, enabled, last_delivered_id, created_at
                 FROM webhooks WHERE id = ?1",
                params![id],
                Self::webhook_row,
            )
            .ok();
        Ok(updated)
    }

    /// 删订阅：返回是否删除（false = 行不存在）。
    pub(crate) fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM webhooks WHERE id = ?1", params![id])
            .context("delete webhook")?;
        Ok(n > 0)
    }

    /// 推进投递游标（行不存在 = 并发删除，静默 Ok——投递面随下轮
    /// list_webhooks 收敛）。
    pub(crate) fn set_webhook_cursor(
        &self,
        id: &str,
        last_delivered_id: &str,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "UPDATE webhooks SET last_delivered_id = ?2 WHERE id = ?1",
            params![id, last_delivered_id],
        )
        .context("update webhook cursor")?;
        Ok(())
    }

    // ---- conflicts 矛盾裁决表 DAO（v22 表；与 PG 实现等价，双后端
    // 同形——dual_tests 参数化锁定） ----
}
