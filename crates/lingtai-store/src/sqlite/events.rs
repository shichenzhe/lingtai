//! events 域 DAO（sqlite 侧真体）。镜像：`pg/events.rs`
use super::*;

impl SqliteStore {
    /// 追加事件（payload 序列化为 JSON 字符串），返回生成的 ULID id。
    pub(crate) fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        // 单调 ULID——拉取游标语义要求 id 字典序 = 插入序。
        // id 生成在 conn 锁**内**（I-2 修复波：生成序 == 提交序——锁外生成
        // 时并发臂可在「大 id 已提交、小 id 在飞」窗口被读面越过后漏投）
        let conn = self.inner.conn.lock().unwrap();
        let id = monotonic_event_ulid();
        let at = now_rfc3339();
        conn.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, e.kind, e.actor, e.payload.to_string(), at],
        )?;
        Ok(id)
    }

    // ---- webhooks 订阅表（v19）----

    /// 游标增量读事件（投递面）：`id > after_id ORDER BY id ASC LIMIT n`
    /// ——ULID 时间有序走 PK 索引；空串 after_id = 从头。payload TEXT 解码
    /// 回 JSON 值（同 [`Self::list_events_by_kind`]；NULL → Null；解码
    /// 失败上抛——fail-closed，与 PG 侧同口径，脏行不静默混进投递面）。
    pub(crate) fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, actor, payload, at FROM events
             WHERE id > ?1 ORDER BY id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_id, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, actor, payload, at) = row?;
            let payload = match payload {
                Some(p) => serde_json::from_str(&p)
                    .with_context(|| format!("decode event payload for id {id}"))?,
                None => serde_json::Value::Null,
            };
            out.push(crate::backend::Event {
                id,
                kind,
                actor,
                payload,
                at,
            });
        }
        Ok(out)
    }

    /// 最近事件，返回 (id, kind, actor, at)，按 at 降序（id 升序作确定性次序）。
    pub(crate) fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, kind, actor, at FROM events ORDER BY at DESC, id ASC LIMIT ?1")?;
        let rows = stmt.query_map(params![limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 事件按日计数（trait 面 [`StoreBackend::event_daily_counts`]，
    /// M113/R7-J）：`at` TEXT 列字典序即时间序（库内归一形态），日期
    /// 取 `substr(at,1,10)`（RFC3339 前 10 字符 = UTC 日期）；窗口下界
    /// 绑定 RFC3339 TEXT 等值比较。
    pub(crate) fn event_daily_counts(
        &self,
        kinds: &[String],
        days: u32,
    ) -> anyhow::Result<Vec<(String, String, u64)>> {
        if kinds.is_empty() {
            return Ok(vec![]);
        }
        let since = (chrono::Utc::now() - chrono::Duration::days(i64::from(days)))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let in_ph = kinds
            .iter()
            .enumerate()
            .map(|(i, _)| format!("?{}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT kind, substr(at, 1, 10) AS d, COUNT(*) FROM events
             WHERE kind IN ({in_ph}) AND at >= ?{} GROUP BY kind, d ORDER BY kind ASC, d ASC",
            kinds.len() + 1
        );
        let mut params_vec: Vec<String> = kinds.to_vec();
        params_vec.push(since);
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params_vec.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        Ok(rows
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .map(|(k, d, c)| (k, d, c.max(0) as u64))
            .collect())
    }

    /// 按 kind 的最近事件：完整事件行（payload TEXT 解码回 JSON
    /// 值），`at DESC, id ASC` 确定性次序（同 [`Self::list_recent_events`]），
    /// 至多 `limit` 条；无该 kind 事件 → 空集。
    pub(crate) fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, actor, payload, at FROM events
             WHERE kind = ?1 ORDER BY at DESC, id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![kind, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, actor, payload, at) = row?;
            let payload = match payload {
                Some(s) => serde_json::from_str(&s)
                    .with_context(|| format!("decode event payload for id {id}"))?,
                None => serde_json::Value::Null,
            };
            out.push(crate::backend::Event {
                id,
                kind,
                actor,
                payload,
                at,
            });
        }
        Ok(out)
    }

    /// 分级保留删除口（trait 面 [`StoreBackend::prune_events`]，spec
    /// 2026-12-08-events-retention）：删该 kind 中 `at < before` 的行，
    /// 返回删除数；`before` 由调用方按 RFC3339 UTC 归一生成（at TEXT
    /// 字典序 = 时间序，同 [`Self::list_events_by_kind`] 排序语义）。
    pub(crate) fn prune_events(&self, kind: &str, before: &str) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM events WHERE kind = ?1 AND at < ?2",
            params![kind, before],
        )?;
        Ok(n as u64)
    }

    /// dream runs 读取口（契约源 = backend.rs trait 文档）：
    /// `dream.` 前缀 + 可选 payload `run_id` 过滤（`?1 IS NULL` 短路
    /// 全前缀；`json_extract` 对无键 / 非 JSON 对象 / NULL payload 恒
    /// NULL → 过滤态不命中），`at DESC, id ASC`，至多 `limit` 条；
    /// payload 解码 fail-closed。前缀等值 `substr`（无 LIKE
    /// 大小写宽容）。
    pub(crate) fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, actor, payload, at FROM events
             WHERE substr(kind, 1, 6) = 'dream.'
               AND (?1 IS NULL OR json_extract(payload, '$.run_id') = ?1)
             ORDER BY at DESC, id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![run_id, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, actor, payload, at) = row?;
            let payload = match payload {
                Some(s) => serde_json::from_str(&s)
                    .with_context(|| format!("decode event payload for id {id}"))?,
                None => serde_json::Value::Null,
            };
            out.push(crate::backend::Event {
                id,
                kind,
                actor,
                payload,
                at,
            });
        }
        Ok(out)
    }

    /// `/api/stats` 的 dream 段回放：逐 kind 取最新一条 payload
    /// （`at DESC, id ASC` 同 [`Self::list_recent_events`] 的确定性次序；
    /// kind 集由调用方给定且恒小，逐条 LIMIT 1 即原生且线性）。
    pub(crate) fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut out = Vec::with_capacity(kinds.len());
        for kind in kinds {
            let payload: Option<String> = conn
                .query_row(
                    "SELECT payload FROM events WHERE kind = ?1
                     ORDER BY at DESC, id ASC LIMIT 1",
                    params![kind],
                    |r| r.get(0),
                )
                .optional()?;
            let v = match payload {
                Some(s) => Some(
                    serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for kind {kind}"))?,
                ),
                None => None,
            };
            out.push((kind.clone(), v));
        }
        Ok(out)
    }

    /// 审计浏览窗口（trait 面 [`StoreBackend::list_events_filtered`]）：
    /// WHERE 单源 query_ir::build_events_where，行查询与 COUNT 两消费面
    /// 同栈；at TEXT 字典序即时间序（event_daily_counts 同口径）。payload
    /// 解码失败上抛（fail-closed，与 [`Self::list_events_since`] 及 PG 侧
    /// 同口径）。
    pub(crate) fn list_events_filtered(
        &self,
        q: &crate::query_ir::EventQuery<'_>,
        offset: u32,
        limit: u32,
    ) -> anyhow::Result<(Vec<crate::backend::Event>, u64)> {
        use super::memories::sv_binds;
        use rusqlite::types::Value as Sv;
        let (where_clause, ir_binds) =
            crate::query_ir::build_events_where(q, &crate::query_ir::SqliteDialect);
        let base = ir_binds.len();
        let lim = crate::query_ir::SqliteDialect.placeholder(base + 1);
        let off = crate::query_ir::SqliteDialect.placeholder(base + 2);
        let sql = format!(
            "SELECT id, kind, actor, payload, at FROM events{where_clause}
             ORDER BY at DESC, id ASC LIMIT {lim} OFFSET {off}"
        );
        let csql = format!("SELECT COUNT(*) FROM events{where_clause}");
        let mut binds: Vec<Sv> = sv_binds(&ir_binds);
        binds.push(Sv::Integer(i64::from(limit)));
        binds.push(Sv::Integer(i64::from(offset)));
        let refs: Vec<&dyn rusqlite::ToSql> =
            binds.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let rows = rows
            .into_iter()
            .map(|(id, kind, actor, payload, at)| {
                let payload = match payload {
                    Some(p) => serde_json::from_str(&p)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind,
                    actor,
                    payload,
                    at,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        // COUNT 不带分页两参（同 WHERE 栈，独立构造绑定）
        let cbinds: Vec<Sv> = sv_binds(&ir_binds);
        let crefs: Vec<&dyn rusqlite::ToSql> =
            cbinds.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let total: u64 = conn.query_row(&csql, crefs.as_slice(), |r| r.get::<_, i64>(0))? as u64;
        Ok((rows, total))
    }
}
