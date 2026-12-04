//! prospective triggers 域 DAO（sqlite 侧真体）。镜像：`pg/triggers.rs`
use super::memories::{MEMORY_COLS, row_to_memory};
use super::*;

impl SqliteStore {
    /// 到期候选批：挂账未触发（trigger_at 非空且
    /// fired_at 空）× active（治理门：pending 行待审不触发）× 到点
    /// （`trigger_at <= now`——now 经 [`crate::backend::parse_due_now`]
    /// 归一 Z 纳秒定长串，TEXT 字典序即时间序；写入面归一已由 T4 收口
    /// ——[`crate::Lingtai::add`] 单点 + serve PATCH/upsert
    /// 编辑面两口，库内串恒为归一定长形态，同秒边界偏斜面仅余绕过门面
    /// 的残态）。`ORDER BY
    /// trigger_at, id`（最老先触发）取前 `batch` 条；谓词走 v25 部分索引
    /// `idx_memories_due`。
    pub(crate) fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        let now =
            crate::backend::parse_due_now(now)?.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE trigger_at IS NOT NULL AND fired_at IS NULL AND status = 'active'
               AND trigger_at <= ?1
             ORDER BY trigger_at ASC, id ASC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![now, batch], row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// fire 单事务：逐 id 条件置 `fired_at = now`
    /// （挂账未触发才命中——一次性去重键；未知 id/已触发/无 trigger 静默
    /// 跳过不计）+ 同事务 INSERT events（`memory.due`，actor =
    /// `"prospective"`，payload `{memory_id, body, trigger_at, scope}`——
    /// webhook/listen 消费面要 body 呈现）。返回 fire 的行数。
    /// **不进版本链**（裁定与 [`SqliteStore::set_status`] 关键差异：
    /// fire 不改内容字段不改 status——trigger 生命周期不是内容状态机，
    /// 版本链只锁内容/状态变更；快照面触发位不随 rollback 还原，与 TTL
    /// 位随回滚归永续同口径）；不刷 modified_at（fire 不是编辑）。事件
    /// `at` 取真实落档时刻（append_event 同口径，非调用方业务 now——
    /// 回补扫描场景业务 now 在过去，落档时刻保事件流时序真实）。
    ///
    /// **同毫秒窗口天然免疫**：ULID 生成、
    /// events INSERT、事务 commit 全在 `inner.conn` 单连接 Mutex 的
    /// 同一临界域内（[`SqliteStore::append_event`] 同锁）——单连接即
    /// 单事务流，无「大 id 已提交、小 id 在飞」的并发提交窗口，无需
    /// PG 侧 [`crate::pg::PgStore`] 那样的显式事件写序锁。
    pub(crate) fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now =
            crate::backend::parse_due_now(now)?.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut fired = 0usize;
        for id in ids {
            // 条件 UPDATE + RETURNING 一步产出 payload 字段（行不存在 /
            // 已触发 / 无 trigger → 零行 → 静默跳过）
            let row = tx
                .prepare(
                    "UPDATE memories SET fired_at = ?2
                     WHERE id = ?1 AND trigger_at IS NOT NULL AND fired_at IS NULL
                     RETURNING body, trigger_at, scope",
                )?
                .query_row(params![id, now], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .optional()?;
            let Some((body, trigger_at, scope)) = row else {
                continue;
            };
            // payload 的 trigger_at 归一（与 PG 读面 ts_str 归一同形——
            // 双后端 payload 字符串等价；未归一存量解析失败保原样，
            // payload 是呈现面不炸）
            let trigger_at = trigger_at.map(|t| {
                crate::backend::parse_due_now(&t)
                    .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
                    .unwrap_or(t)
            });
            tx.execute(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    monotonic_event_ulid(),
                    crate::backend::MEMORY_DUE_EVENT_KIND,
                    crate::backend::PROSPECTIVE_ACTOR,
                    serde_json::json!({
                        "memory_id": id,
                        "body": body,
                        "trigger_at": trigger_at,
                        "scope": scope,
                    })
                    .to_string(),
                    now_rfc3339()
                ],
            )?;
            fired += 1;
        }
        tx.commit()?;
        u64::try_from(fired).context("fire 行数计数溢出")
    }

    /// ack 消费确认：`trigger_at`/`fired_at` 双置
    /// NULL（行保留——普通记忆化，可检索，不再提醒）、刷新 modified_at，
    /// 同事务 INSERT events（`memory.ack`，payload `{memory_id}`——
    /// due→ack 成对可查；**actor = 入参**——消费确认记调用者
    /// 身份，fire 的 actor 恒 `PROSPECTIVE_ACTOR` 系统常量分流）。幂等：
    /// 无 trigger 行 no-op 返回 0（重复 ack/迟到 ack 都安全）。同 fire
    /// 不进版本链（见 [`SqliteStore::fire_due_triggers`] 裁定注记）。
    pub(crate) fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE memories SET trigger_at = NULL, fired_at = NULL, modified_at = ?2
             WHERE id = ?1 AND trigger_at IS NOT NULL",
            params![id, now_rfc3339()],
        )?;
        if n > 0 {
            tx.execute(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    monotonic_event_ulid(),
                    crate::backend::MEMORY_ACK_EVENT_KIND,
                    actor,
                    serde_json::json!({ "memory_id": id }).to_string(),
                    now_rfc3339()
                ],
            )?;
        }
        tx.commit()?;
        u64::try_from(n).context("ack 行数计数溢出")
    }

    /// stats 两键单语句：pending（挂账未触发，无
    /// 状态门——pending 行也计数，「配了没反应」排障面）+ fired_24h
    /// （24h 窗口内已触发未 ack——`trigger_at IS NOT NULL` 天然排除
    /// acked 行）。cutoff 由 now 归一减 24h（Z 纳秒定长，字典序直比）。
    pub(crate) fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        let now = crate::backend::parse_due_now(now)?;
        let cutoff =
            (now - chrono::Duration::hours(24)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = self.inner.conn.lock().unwrap();
        let (pending, fired): (i64, i64) = conn.query_row(
            "SELECT
               (SELECT COUNT(*) FROM memories WHERE trigger_at IS NOT NULL AND fired_at IS NULL),
               (SELECT COUNT(*) FROM memories WHERE fired_at IS NOT NULL AND fired_at > ?1
                  AND trigger_at IS NOT NULL)",
            params![cutoff],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((
            u64::try_from(pending).context("pending 计数溢出")?,
            u64::try_from(fired).context("fired_24h 计数溢出")?,
        ))
    }

    /// 到期目录批（消费面——trait 契约见
    /// [`StoreBackend::list_fired_triggers`]）：已触发未 ack × 窗口内，
    /// `ORDER BY fired_at ASC, id ASC`（最老先呈现）。scope 段语法
    /// （尾星前缀——精确段 `scope = ?` / 前缀段 `substr(scope, 1, ?n)
    /// = ?p` 字符窗等值，与 [`SqliteStore::list_memories_ranged`] 同口径；
    /// 纯星经 [`crate::backend::ScopeSel::parse`] 拒绝）。窗口下界由
    /// [`crate::backend::parse_due_now`] 归一 now 减 window_secs（饱和钳
    /// [`crate::backend::MAX_DUE_WINDOW_SECS`]——退化输入不 panic）；TEXT
    /// 字典序 = 时间序（写入面归一单点收口）。
    pub(crate) fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let now = crate::backend::parse_due_now(now)?;
        // 饱和钳（T7 fix1 F-2）：chrono Duration::seconds 在 >9.22e15
        // panic、PG TIMESTAMPTZ 下界 4713 BC 更紧（>~2.1e11 encode Err）
        // ——钳 1e11（共用常量单源）
        let window = i64::try_from(window_secs).unwrap_or(crate::backend::MAX_DUE_WINDOW_SECS);
        let window = window.min(crate::backend::MAX_DUE_WINDOW_SECS);
        let cutoff = (now - chrono::Duration::seconds(window))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let sel = match scope {
            Some(s) => Some(crate::backend::ScopeSel::parse(s)?),
            None => None,
        };
        let conn = self.inner.conn.lock().unwrap();
        let mut sql = format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE fired_at IS NOT NULL AND trigger_at IS NOT NULL AND fired_at > ?1"
        );
        // 绑定引用须活在 query 之前——前缀窗宽提前声明（延迟初始化：
        // 仅前缀臂赋值并借用，不随 match 臂结束）
        let mut binds: Vec<&dyn rusqlite::ToSql> = vec![&cutoff];
        let prefix_window: i64;
        match &sel {
            Some(crate::backend::ScopeSel::Exact(e)) => {
                sql.push_str(" AND scope = ?2");
                binds.push(e);
            }
            Some(crate::backend::ScopeSel::Prefix(pfx)) => {
                sql.push_str(" AND substr(scope, 1, ?2) = ?3");
                prefix_window = crate::backend::ScopeSel::prefix_window_chars(pfx);
                binds.push(&prefix_window);
                binds.push(pfx);
            }
            None => {}
        }
        let limit = i64::from(limit);
        sql.push_str(&format!(
            " ORDER BY fired_at ASC, id ASC LIMIT ?{}",
            binds.len() + 1
        ));
        binds.push(&limit);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(binds.as_slice(), row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
