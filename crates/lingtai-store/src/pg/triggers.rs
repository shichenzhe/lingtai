//! triggers 域 DAO（pg 侧真体）。镜像：`sqlite/triggers.rs`
use super::memories::{MEMORY_COLS, row_to_memory};
use super::*;

impl PgStore {
    /// 到期候选批：trait 契约见 sqlite 侧同名注记
    /// （TIMESTAMPTZ 原生时刻比较——now 经 [`crate::backend::parse_due_now`]
    /// 解析绑定；`status = 'active'` 字面量沿 stale_memories 形态；谓词
    /// 走 v25 部分索引 `idx_memories_due`）。
    pub(crate) async fn list_due_triggers(
        &self,
        now: &str,
        batch: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let now = crate::backend::parse_due_now(now)?;
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE trigger_at IS NOT NULL AND fired_at IS NULL AND status = 'active'
               AND trigger_at <= $1
             ORDER BY trigger_at ASC, id ASC LIMIT $2"
        ))
        .bind(now)
        .bind(i64::from(batch))
        .fetch_all(&self.pool)
        .await
        .context("list due triggers")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// fire 单事务：trait 契约见 sqlite 侧同名
    /// 注记（条件 UPDATE `RETURNING body, trigger_at, scope` 一步产出
    /// payload 字段——RETURNING 的 trigger_at 经 ts_str 归一，与 sqlite
    /// 侧 payload 归一化同形）。
    ///
    /// **事件写序锁域**：事务内 INSERT events 取
    /// [`Self::event_write_lock`] 罩「ULID 生成 → 事务提交」整窗
    /// （[`Self::append_event`] 同锁域）——池上并发 `append_event`
    /// 先提交可把拉取游标推过本事务未提交的 memory.due ULID → 永久
    /// 漏投（「ULID 生成须在序列化域内」机制语义：静态计数器
    /// 只保进程内**生成序**，不保跨连接的**提交序**——事务形态锁须
    /// 延伸到 commit 才闭合）。锁在 begin 前取、commit 后随作用域
    /// 释放；fire 持锁期间 append_event 只等本锁，无反向依赖，无死
    /// 序面。sqlite 侧单连接 Mutex 天然免疫（生成/INSERT/commit 同
    /// 串行域，见 sqlite 侧同名注记）。〔`purge_user_data` 的
    /// tombstone INSERT 仍是锁外同形窗口（管理面低频
    /// 操作本期未收口，跟进池记档。〕
    pub(crate) async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = crate::backend::parse_due_now(now)?;
        // 锁域须罩「生成 → 提交」整窗（事务中途生成 ULID，
        // 提交在循环后——锁取在 begin 前、commit 后随 guard 释放）
        let _wl = self.event_write_lock.lock().await;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for fire due triggers")?;
        let mut fired = 0u64;
        for id in ids {
            let row = sqlx::query(
                "UPDATE memories SET fired_at = $2
                 WHERE id = $1 AND trigger_at IS NOT NULL AND fired_at IS NULL
                 RETURNING body, trigger_at, scope",
            )
            .bind(id)
            .bind(now)
            .fetch_optional(&mut *tx)
            .await
            .context("fire due trigger")?;
            let Some(row) = row else {
                continue; // 未命中：未知 id / 已触发 / 无 trigger——静默跳过
            };
            let body: String = row.try_get("body").context("decode fired body")?;
            let trigger_at: Option<String> = row
                .try_get::<Option<DateTime<Utc>>, _>("trigger_at")
                .context("decode fired trigger_at")?
                .map(|dt| ts_str(&dt));
            let scope: String = row.try_get("scope").context("decode fired scope")?;
            sqlx::query(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(monotonic_event_ulid())
            .bind(crate::backend::MEMORY_DUE_EVENT_KIND)
            .bind(crate::backend::PROSPECTIVE_ACTOR)
            .bind(Json(serde_json::json!({
                "memory_id": id,
                "body": body,
                "trigger_at": trigger_at,
                "scope": scope,
            })))
            .bind(Utc::now())
            .execute(&mut *tx)
            .await
            .context("insert memory.due event")?;
            fired += 1;
        }
        tx.commit().await.context("commit fire due triggers")?;
        Ok(fired)
    }

    /// ack 消费确认：trait 契约见 sqlite 侧同名注记
    /// （条件 UPDATE 行计数判命中；modified_at 刷新；不进版本链；事件
    /// actor = 入参——消费确认记调用者身份）。事件写序锁同
    /// fire（「生成 → 提交」整窗入
    /// [`Self::event_write_lock`] 域——ack 也是事务内 INSERT events
    /// 的路径，漏投窗口同形）。
    pub(crate) async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        // 锁取在 begin 前、commit 后随 guard 释放（同 fire）
        let _wl = self.event_write_lock.lock().await;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for ack trigger")?;
        let n = sqlx::query(
            "UPDATE memories SET trigger_at = NULL, fired_at = NULL, modified_at = $2
             WHERE id = $1 AND trigger_at IS NOT NULL",
        )
        .bind(id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("ack trigger")?
        .rows_affected();
        if n > 0 {
            sqlx::query(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(monotonic_event_ulid())
            .bind(crate::backend::MEMORY_ACK_EVENT_KIND)
            .bind(actor)
            .bind(Json(serde_json::json!({ "memory_id": id })))
            .bind(Utc::now())
            .execute(&mut *tx)
            .await
            .context("insert memory.ack event")?;
        }
        tx.commit().await.context("commit ack trigger")?;
        Ok(n)
    }

    /// stats 两键：trait 契约见 sqlite 侧同名注记
    /// （单语句两标量子查询；cutoff = now − 24h 原生 TIMESTAMPTZ 比较）。
    pub(crate) async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        let now = crate::backend::parse_due_now(now)?;
        let cutoff = now - chrono::Duration::hours(24);
        let row = sqlx::query(
            "SELECT
               (SELECT COUNT(*) FROM memories WHERE trigger_at IS NOT NULL AND fired_at IS NULL),
               (SELECT COUNT(*) FROM memories WHERE fired_at IS NOT NULL AND fired_at > $1
                  AND trigger_at IS NOT NULL)",
        )
        .bind(cutoff)
        .fetch_one(&self.pool)
        .await
        .context("prospective stats")?;
        let pending: i64 = row.try_get(0).context("decode prospective pending")?;
        let fired: i64 = row.try_get(1).context("decode prospective fired_24h")?;
        Ok((
            u64::try_from(pending).context("pending 计数溢出")?,
            u64::try_from(fired).context("fired_24h 计数溢出")?,
        ))
    }

    /// 到期目录批（消费面）：trait 契约见 sqlite 侧
    /// 同名注记（TIMESTAMPTZ 原生时刻比较——cutoff 绑 `DateTime<Utc>`；
    /// scope 段精确等值 / 前缀段 `substr(scope, 1, $w::int) = $p::text`
    /// 字符窗等值，与 [`PgStore::list_memories_inner`] 的段语法同口径；
    /// 绑定序 = 占位编号序——cutoff → scope 段 → limit）。
    pub(crate) async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let now = crate::backend::parse_due_now(now)?;
        // 饱和钳（T7 fix1 F-2）：PG TIMESTAMPTZ 下界 4713 BC 是最紧域
        //（窗口 >~2.1e11 秒 cutoff 越 encode 域 → Err）；chrono
        // Duration::seconds >9.22e15 panic 居后——钳 1e11（共用常量单源）
        let window = i64::try_from(window_secs).unwrap_or(crate::backend::MAX_DUE_WINDOW_SECS);
        let window = window.min(crate::backend::MAX_DUE_WINDOW_SECS);
        let cutoff = now - chrono::Duration::seconds(window);
        let sel = match scope {
            Some(s) => Some(crate::backend::ScopeSel::parse(s)?),
            None => None,
        };
        let mut sql = format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE fired_at IS NOT NULL AND trigger_at IS NOT NULL AND fired_at > $1::timestamptz"
        );
        // scope 段子句（占位编号随段形态递增；绑定值按编号序收集）
        let mut n = 1usize;
        let mut scope_exact: Option<String> = None;
        let mut scope_prefix: Option<(i64, String)> = None;
        match &sel {
            Some(crate::backend::ScopeSel::Exact(e)) => {
                n += 1;
                sql.push_str(&format!(" AND scope = ${n}::text"));
                scope_exact = Some(e.clone());
            }
            Some(crate::backend::ScopeSel::Prefix(pfx)) => {
                let w = n + 1;
                n += 2;
                sql.push_str(&format!(" AND substr(scope, 1, ${w}::int) = ${n}::text"));
                scope_prefix = Some((
                    crate::backend::ScopeSel::prefix_window_chars(pfx),
                    pfx.clone(),
                ));
            }
            None => {}
        }
        n += 1;
        sql.push_str(&format!(" ORDER BY fired_at ASC, id ASC LIMIT ${n}"));
        let mut q = sqlx::query(&sql).bind(cutoff);
        if let Some(e) = scope_exact {
            q = q.bind(e);
        }
        if let Some((w, pfx)) = scope_prefix {
            q = q.bind(w).bind(pfx);
        }
        let rows = q
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await
            .context("list fired triggers")?;
        rows.iter().map(row_to_memory).collect()
    }
}
