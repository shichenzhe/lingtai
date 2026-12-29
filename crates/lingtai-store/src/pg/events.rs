//! events 域 DAO（pg 侧真体）。镜像：`sqlite/events.rs`
use super::*;

impl PgStore {
    /// 追加事件（payload 以 JSONB 落库），返回生成的 ULID id。
    pub(crate) async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        // 单调 ULID 且生成与 INSERT 同临界域
        // （写序锁——池上并发的提交序 == 生成序，游标读面无越后窗口）
        let _wl = self.event_write_lock.lock().await;
        let id = monotonic_event_ulid();
        sqlx::query(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(&e.kind)
        .bind(&e.actor)
        .bind(Json(e.payload.clone()))
        .bind(Utc::now())
        .execute(&self.pool)
        .await
        .context("insert event")?;
        Ok(id)
    }

    /// 事件写序锁域里的事务入口：取 [`Self::event_write_lock`] → `begin` → 事务级
    /// `lock_timeout`（等行锁上限 [`EVENT_LOCK_ROW_WAIT_MS`]：到点答错、写序锁随事务释放）。
    /// 事务内插 events 的五条路径（rollback / restore / fire / ack / purge）统一走这里；guard 持到事务结束。
    pub(crate) async fn event_write_tx(
        &self,
        what: &str,
    ) -> anyhow::Result<(
        tokio::sync::OwnedMutexGuard<()>,
        sqlx::Transaction<'static, sqlx::Postgres>,
    )> {
        let lock = self.event_write_lock.clone().lock_owned().await;
        let mut tx = self
            .pool
            .begin()
            .await
            .with_context(|| format!("begin tx for {what}"))?;
        sqlx::query("SELECT set_config('lock_timeout', $1, true)")
            .bind(format!("{EVENT_LOCK_ROW_WAIT_MS}ms"))
            .execute(&mut *tx)
            .await
            .with_context(|| format!("set lock_timeout for {what}"))?;
        Ok((lock, tx))
    }

    /// 最近事件 (id, kind, actor, at)，按 at 降序（id 升序作确定性次序）。
    pub(crate) async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        let rows =
            sqlx::query("SELECT id, kind, actor, at FROM events ORDER BY at DESC, id ASC LIMIT $1")
                .bind(limit as i64)
                .fetch_all(&self.pool)
                .await
                .context("list recent events")?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>(0).context("decode id")?,
                    r.try_get::<String, _>(1).context("decode kind")?,
                    r.try_get::<String, _>(2).context("decode actor")?,
                    ts_str(&r.try_get::<DateTime<Utc>, _>(3).context("decode at")?),
                ))
            })
            .collect()
    }

    /// 事件按日计数（trait 面 [`StoreBackend::event_daily_counts`]，
    /// M113/R7-J）：`at` TIMESTAMPTZ 原生格式化 `to_char(at,'YYYY-MM-DD')`
    /// （UTC 日期，与 sqlite `substr(at,1,10)` 同形——sqlite TEXT 列字典序
    /// 即时间序，PG 原生时刻取日）；窗口下界绑 chrono DateTime（原生
    /// 时刻比较，list_transcripts 时间界同口径）。`ANY($1)` kind 列表。
    pub(crate) async fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        if kinds.is_empty() {
            return Ok(vec![]);
        }
        let since = Utc::now() - chrono::Duration::days(i64::from(days));
        let rows = sqlx::query_as::<_, (String, String, i64)>(
            "SELECT kind, to_char(at, 'YYYY-MM-DD') AS d, COUNT(*) FROM events
             WHERE kind = ANY($1) AND at >= $2 GROUP BY kind, d ORDER BY kind ASC, d ASC",
        )
        .bind(kinds)
        .bind(since)
        .fetch_all(&self.pool)
        .await
        .context("event daily counts")?;
        Ok(rows
            .into_iter()
            .map(|(k, d, c)| (k, d, c.max(0) as u64))
            .collect())
    }

    /// `/api/stats` 的 dream 段回放：`DISTINCT ON (kind)` 一条
    /// 语句取每个请求 kind 的最新 payload（次序 `kind, at DESC, id ASC`
    /// 同 `list_recent_events` 的确定性口径），按输入序组装。
    pub(crate) async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        let rows = sqlx::query(
            "SELECT DISTINCT ON (kind) kind, payload::text FROM events
             WHERE kind = ANY($1)
             ORDER BY kind, at DESC, id ASC",
        )
        .bind(kinds)
        .fetch_all(&self.pool)
        .await
        .context("latest event payloads")?;
        let by_kind: std::collections::HashMap<String, Option<String>> = rows
            .iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>(0).context("decode kind")?,
                    r.try_get::<Option<String>, _>(1)
                        .context("decode payload")?,
                ))
            })
            .collect::<anyhow::Result<_>>()?;
        kinds
            .iter()
            .map(|kind| {
                let payload = match by_kind.get(kind) {
                    Some(Some(text)) => Some(
                        serde_json::from_str(text)
                            .with_context(|| format!("decode event payload for kind {kind}"))?,
                    ),
                    _ => None,
                };
                Ok((kind.clone(), payload))
            })
            .collect()
    }

    /// 按 kind 的最近事件：完整事件行（payload JSONB → text →
    /// JSON 值，NULL 容忍为 `Value::Null`），`at DESC, id ASC` 确定性次序
    /// （同 `list_recent_events`），至多 `limit` 条；无该 kind 事件 → 空集。
    pub(crate) async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let rows = sqlx::query(
            "SELECT id, kind, actor, payload::text, at FROM events
             WHERE kind = $1 ORDER BY at DESC, id ASC LIMIT $2",
        )
        .bind(kind)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("list events by kind")?;
        rows.iter()
            .map(|r| {
                let id: String = r.try_get(0).context("decode id")?;
                let payload_text: Option<String> = r.try_get(3).context("decode payload")?;
                let payload = match payload_text {
                    Some(s) => serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind: r.try_get(1).context("decode kind")?,
                    actor: r.try_get(2).context("decode actor")?,
                    payload,
                    at: ts_str(&r.try_get::<DateTime<Utc>, _>(4).context("decode at")?),
                })
            })
            .collect()
    }

    /// 分级保留删除口（trait 面 [`StoreBackend::prune_events`]，spec
    /// 2026-12-08-events-retention；sqlite 同形）：删该 kind 中
    /// `at < before` 的行，返回删除数；`before` 为 RFC3339 串（本侧
    /// at 是 TIMESTAMPTZ，解析后 bind——sqlite 侧 TEXT 字典序同语义）。
    pub(crate) async fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        let ts = chrono::DateTime::parse_from_rfc3339(before)
            .with_context(|| format!("parse before cutoff {before}"))?
            .with_timezone(&chrono::Utc);
        let n = sqlx::query("DELETE FROM events WHERE kind = $1 AND at < $2")
            .bind(kind)
            .bind(ts)
            .execute(&self.pool)
            .await
            .context("prune events")?
            .rows_affected();
        Ok(n as u64)
    }

    /// dream runs 读取口（契约源 = backend.rs trait 文档；sqlite
    /// 同形）：前缀 `starts_with` + 可选 `payload->>'run_id'`
    /// 过滤（条件 bind 免 `$1::text` 空值定型，`list_conflicts` 同款）；
    /// `payload->>` 对无键 / 非对象 JSONB 恒 NULL → 过滤态不命中。
    pub(crate) async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let (filter, limit_k) = if run_id.is_some() {
            (" AND payload->>'run_id' = $1", 2)
        } else {
            ("", 1)
        };
        let sql = format!(
            "SELECT id, kind, actor, payload::text, at FROM events
             WHERE starts_with(kind, 'dream.'){filter}
             ORDER BY at DESC, id ASC LIMIT ${limit_k}"
        );
        let mut q = sqlx::query(&sql);
        if let Some(r) = run_id {
            q = q.bind(r);
        }
        q = q.bind(limit as i64);
        let rows = q
            .fetch_all(&self.pool)
            .await
            .context("list dream run events")?;
        rows.iter()
            .map(|r| {
                let id: String = r.try_get(0).context("decode id")?;
                let payload_text: Option<String> = r.try_get(3).context("decode payload")?;
                let payload = match payload_text {
                    Some(s) => serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind: r.try_get(1).context("decode kind")?,
                    actor: r.try_get(2).context("decode actor")?,
                    payload,
                    at: ts_str(&r.try_get::<DateTime<Utc>, _>(4).context("decode at")?),
                })
            })
            .collect()
    }

    pub(crate) async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let rows = sqlx::query(
            "SELECT id, kind, actor, payload::text, at FROM events
             WHERE id > $1 ORDER BY id ASC LIMIT $2",
        )
        .bind(after_id)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("list events since")?;
        rows.iter()
            .map(|r| {
                let id: String = r.try_get(0).context("decode id")?;
                let payload_text: Option<String> = r.try_get(3).context("decode payload")?;
                let payload = match payload_text {
                    Some(s) => serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind: r.try_get(1).context("decode kind")?,
                    actor: r.try_get(2).context("decode actor")?,
                    payload,
                    at: ts_str(&r.try_get::<DateTime<Utc>, _>(4).context("decode at")?),
                })
            })
            .collect()
    }

    /// 审计浏览窗口（trait 面 [`StoreBackend::list_events_filtered`]，
    /// R8-C/M115）：WHERE 单源 query_ir::build_events_where（PgDialect），
    /// 行查询与 COUNT 同 WHERE 栈一次返回；`at DESC, id ASC` 确定性次序
    /// （同 [`Self::list_recent_events`]）；payload 读出同
    /// [`Self::list_events_since`]（`payload::text` → JSON 值，NULL → Null）。
    pub(crate) async fn list_events_filtered(
        &self,
        q: &crate::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<crate::backend::Event>, u64)> {
        let (where_clause, ir_binds) =
            crate::query_ir::build_events_where(q, &crate::query_ir::PgDialect);
        // 分页窗口（恒在场）：占位编号顺延绑定数（绑定序 = 编号序）
        let base = ir_binds.len();
        let lim = crate::query_ir::PgDialect.placeholder(base + 1);
        let off = crate::query_ir::PgDialect.placeholder(base + 2);
        let sql = format!(
            "SELECT id, kind, actor, payload::text, at FROM events{where_clause}
             ORDER BY at DESC, id ASC LIMIT {lim} OFFSET {off}"
        );
        let mut qr = sqlx::query(&sql);
        qr = super::memories::pg_bind_args(qr, &ir_binds);
        let rows = qr
            .bind(limit as i64)
            .bind(offset as i64)
            .fetch_all(&self.pool)
            .await
            .context("list events filtered")?;
        let events = rows
            .iter()
            .map(|r| {
                let id: String = r.try_get(0).context("decode id")?;
                let payload_text: Option<String> = r.try_get(3).context("decode payload")?;
                let payload = match payload_text {
                    Some(s) => serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind: r.try_get(1).context("decode kind")?,
                    actor: r.try_get(2).context("decode actor")?,
                    payload,
                    at: ts_str(&r.try_get::<DateTime<Utc>, _>(4).context("decode at")?),
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        // COUNT 同 WHERE 栈（不带分页两参；绑定映射照 count_memories_ranged）
        let csql = format!("SELECT COUNT(*) FROM events{where_clause}");
        let mut qc = sqlx::query_scalar::<_, i64>(&csql);
        for a in &ir_binds {
            qc = match a {
                crate::query_ir::BoundArg::Text(s) => qc.bind(s.clone()),
                crate::query_ir::BoundArg::Int(i) => qc.bind(*i),
                crate::query_ir::BoundArg::DateTime(dt) => qc.bind(*dt),
            };
        }
        let total: i64 = qc
            .fetch_one(&self.pool)
            .await
            .context("count events filtered")?;
        Ok((events, total.max(0) as u64))
    }
}
