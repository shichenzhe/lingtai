//! transcripts 域 DAO（pg 侧真体）。镜像：`sqlite/transcripts.rs`
use super::*;

impl PgStore {
    /// 三态形态的 upsert（时间保真——显式 at 优先于墙钟；trait 唯一
    /// 形态）：`at = Some(RFC3339)` → 事件时间落库（timestamptz 列，
    /// normalize 到 UTC）；`None` → 墙钟（既有行为零漂移）。at 非法 →
    /// 报错拒绝（fail-closed，不静默墙钟）。同事务内先取同
    /// (owner, machine, session_id) 旧行，再照旧 DELETE+INSERT，返回旧记录
    /// 与 [`ReplaceKind::classify`] 纯字节判定（无旧行 → `replaced = None`）。
    pub(crate) async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        let at_dt = match at {
            Some(s) => chrono::DateTime::parse_from_rfc3339(s)
                .map_err(|e| anyhow::anyhow!("invalid transcript at {s:?}: {e}"))?
                .with_timezone(&Utc),
            None => Utc::now(),
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for upsert_transcript_tristate")?;
        let old = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id = $3",
        )
        .bind(&t.owner)
        .bind(&t.machine)
        .bind(&t.session_id)
        .fetch_optional(&mut *tx)
        .await
        .context("fetch replaced transcript")?
        .map(|r| row_to_transcript(&r))
        .transpose()?;
        sqlx::query(
            "DELETE FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id = $3",
        )
        .bind(&t.owner)
        .bind(&t.machine)
        .bind(&t.session_id)
        .execute(&mut *tx)
        .await
        .context("dedup transcripts by session")?;
        let row = sqlx::query(
            "INSERT INTO transcripts \
             (id, machine, project, session_id, agent, content, at, owner, untrusted)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             RETURNING id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted",
        )
        .bind(new_ulid())
        .bind(&t.machine)
        .bind(&t.project)
        .bind(&t.session_id)
        .bind(&t.agent)
        .bind(&t.content)
        .bind(at_dt)
        .bind(&t.owner)
        .bind(t.untrusted)
        .fetch_one(&mut *tx)
        .await
        .context("insert transcript")?;
        let rec = row_to_transcript(&row)?;
        tx.commit().await.context("commit upsert_transcript")?;
        let replaced = old.map(|o| {
            let kind = ReplaceKind::classify(&o.content, &t.content);
            (o, kind)
        });
        Ok(TranscriptUpsert {
            record: rec,
            replaced,
        })
    }

    /// 按 id 读取转录记录。
    pub(crate) async fn get_transcript(
        &self,
        id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        let row = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("fetch transcript")?;
        row.map(|r| row_to_transcript(&r)).transpose()
    }

    /// by ids 批量取段行：`= ANY($1)` 集合成员判定（语义同
    /// 动态 IN，单占位无拼接面），按 id 升序确定性返回；不在场 id 静默
    /// 缺席；空集不触库。**单行 decode 容错**（控制器裁定）：行转换
    /// Err（含 T1 占位段行 machine/session_id NULL——`row_to_transcript`
    /// 的非 Option 读面）warn + 跳过该行不炸检索；查询级失败原样上抛
    /// （与 sqlite 侧逐语义等价）。
    pub(crate) async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id = ANY($1) ORDER BY id ASC",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await
        .context("get transcripts by ids")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            match row_to_transcript(r) {
                Ok(t) => out.push(t),
                Err(e) => tracing::warn!(
                    error = %e,
                    "transcript row decode failed; skipped (占位/坏行容错)"
                ),
            }
        }
        Ok(out)
    }

    /// 段邻查：trait
    /// [`StoreBackend::transcript_neighbors`] 的 PG 实现——owner+
    /// machine 等值下推（主段身份锚定）+ 前缀收窄
    /// （LIKE + [`escape_like`] 按字面；PG LIKE 大小写敏感较 sqlite
    /// 更紧，key 精确等值在 Rust 侧收口后两后端结果集等价）→ w 闭窗
    /// 判定与数值升序同在 Rust 侧（两后端共用同一过滤/排序事实源）。
    /// tombstone 行缺席；单行 decode 容错 warn 跳过
    /// （[`PgStore::get_transcripts_by_ids`] 裁定同款）。
    pub(crate) async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let Some((key, w)) = crate::backend::parse_segment_session_id(seg_session_id) else {
            return Ok(Vec::new());
        };
        if adjacent == 0 {
            return Ok(Vec::new());
        }
        let pattern = format!("{}-w%", escape_like(key));
        let rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id LIKE $3 ESCAPE '\\'
               AND purged_at IS NULL",
        )
        .bind(owner.to_string())
        .bind(machine.to_string())
        .bind(pattern)
        .fetch_all(&self.pool)
        .await
        .context("list transcript segment neighbors")?;
        // w 闭窗 [w-adj, w+adj]（饱和防极端配置溢出）≠ 自身，按 w 数值升序
        let lo = w.saturating_sub(adjacent as u64);
        let hi = w.saturating_add(adjacent as u64);
        let mut picked: Vec<(u64, TranscriptRecord)> = Vec::new();
        for r in &rows {
            match row_to_transcript(r) {
                Ok(rec) => {
                    if let Some((k2, w2)) =
                        crate::backend::parse_segment_session_id(&rec.session_id)
                        && k2 == key
                        && w2 != w
                        && w2 >= lo
                        && w2 <= hi
                    {
                        picked.push((w2, rec));
                    }
                }
                Err(e) => tracing::warn!(
                    error = %e,
                    "transcript row decode failed; skipped (邻查容错)"
                ),
            }
        }
        picked.sort_by_key(|(w2, _)| *w2);
        Ok(picked.into_iter().map(|(_, r)| r).collect())
    }

    /// 按 `(owner, machine, session_id)`
    /// 取该 owner 会话最新行（owner 范围唯一索引保证至多一行；见 trait
    /// 方法文档）。
    pub(crate) async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        let row = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id = $3",
        )
        .bind(owner)
        .bind(machine)
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .context("fetch latest transcript for session")?;
        row.map(|r| row_to_transcript(&r)).transpose()
    }

    /// 水位之后未处理的转录，按 id 升序、至多 `limit` 条。
    /// **全局扫描跨 owner**——owner 过滤在 dream 侧。
    pub(crate) async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        // untrusted 谓词按调用面分流（encode false / 导出 true）
        let untrusted_pred = if include_untrusted {
            ""
        } else {
            " AND NOT untrusted"
        };
        let rows = sqlx::query(&format!(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE ($1::text IS NULL OR id > $1::text) AND purged_at IS NULL{untrusted_pred}
             ORDER BY id ASC LIMIT $2",
        ))
        .bind(after_id.map(str::to_string))
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("list unprocessed transcripts")?;
        rows.iter().map(row_to_transcript).collect()
    }

    /// DISTINCT owner + 字典序升序（trait 文档：确定性
    /// 排序，dream 编码级逐 owner 扫描的驱动面）。
    pub(crate) async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query("SELECT DISTINCT owner FROM transcripts ORDER BY owner ASC")
            .fetch_all(&self.pool)
            .await
            .context("list transcript owners")?;
        rows.iter()
            .map(|r| r.try_get("owner").context("decode transcripts.owner"))
            .collect()
    }

    /// L0 会话摘要输入窗口（按 owner 过滤）：该
    /// owner 的会话 `DISTINCT ON (owner, machine, session_id)` 组内取 `at`
    /// （同分 id）最大行，外层 `at DESC, id DESC` 定序取前 `limit` 条
    /// ——与 SQLite 的 WHERE + GROUP BY + MAX 裸列实现同一语义（WHERE
    /// owner 先行过滤，他人行不占窗口名额）。
    pub(crate) async fn recent_session_transcripts(
        &self,
        owner: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted FROM (
               SELECT DISTINCT ON (owner, machine, session_id)
                 id, machine, project, session_id, agent, content, at, owner, purged_at, untrusted
               FROM transcripts
               WHERE owner = $1 AND purged_at IS NULL
               ORDER BY owner, machine, session_id, at DESC, id DESC
             ) recent
             ORDER BY at DESC, id DESC LIMIT $2",
        )
        .bind(owner)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("recent session transcripts")?;
        rows.iter().map(row_to_transcript).collect()
    }

    /// transcripts 列表/检索（trait 文档同语义）：
    /// PG 扩展协议要求占位稠密（引用 `$N` 即须供 ≥N 个绑定值，
    /// `list_memories_inner` 同注记）——SQL 恒引用 `$1..$9`，未用槽以
    /// `$n IS NULL` 中性子句占位（绑 NULL 恒真），绑定序恒按编号推。
    /// `query` 走 `ILIKE ... ESCAPE '\'`（ASCII 大小写不敏感，与 sqlite
    /// LIKE 口径对齐；`%`/`_`/`\` 经 [`escape_like`] 按字面——PG 的 `\`
    /// 缺省即转义符，显式 ESCAPE 使两后端同一语义）。时间界 TIMESTAMPTZ
    /// 原生时刻比较（[`TimeRange::since_dt`]/[`TimeRange::until_dt`]，
    /// `list_memories_inner` 同口径）；摘要投影 `substring(content from
    /// 1 for 200)` / `length(content)`（按字符）；`at` 读回经 [`ts_str`]
    /// 归一成与 SQLite 同形的 RFC3339 定长串。
    pub(crate) async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        // 空串 query 视同缺省（不参与过滤）
        let query_v: Option<String> = filter
            .query
            .as_deref()
            .filter(|q| !q.is_empty())
            .map(|q| format!("%{}%", escape_like(q)));
        let (since_v, until_v) = match &filter.range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        let rows = sqlx::query(
            "SELECT id, owner, machine, project, session_id, agent, at, \
             substring(content from 1 for 200), length(content), purged_at, untrusted
             FROM transcripts
             WHERE ($1::text IS NULL OR owner = $1::text)
               AND ($2::text IS NULL OR machine = $2::text)
               AND ($3::text IS NULL OR session_id = $3::text)
               AND ($4::text IS NULL OR project = $4::text)
               AND ($5::text IS NULL OR content ILIKE $5::text ESCAPE '\\')
               AND ($6::timestamptz IS NULL OR at >= $6::timestamptz)
               AND ($7::timestamptz IS NULL OR at <= $7::timestamptz)
               AND ($10::bool OR purged_at IS NULL)
             ORDER BY at DESC, id ASC LIMIT $8 OFFSET $9",
        )
        .bind(filter.owner.clone())
        .bind(filter.machine.clone())
        .bind(filter.session_id.clone())
        .bind(filter.project.clone())
        .bind(query_v)
        .bind(since_v)
        .bind(until_v)
        .bind(limit as i64)
        .bind(offset as i64)
        .bind(filter.include_purged)
        .fetch_all(&self.pool)
        .await
        .context("list transcripts")?;
        rows.iter()
            .map(|r| {
                Ok(TranscriptSummary {
                    id: r.try_get(0).context("decode transcripts.id")?,
                    owner: r.try_get(1).context("decode transcripts.owner")?,
                    machine: r.try_get(2).context("decode transcripts.machine")?,
                    project: r.try_get(3).context("decode transcripts.project")?,
                    session_id: r.try_get(4).context("decode transcripts.session_id")?,
                    agent: r.try_get(5).context("decode transcripts.agent")?,
                    at: ts_str(
                        &r.try_get::<DateTime<Utc>, _>(6)
                            .context("decode transcripts.at")?,
                    ),
                    excerpt: r.try_get(7).context("decode transcripts excerpt")?,
                    content_len: i64::from(
                        r.try_get::<i32, _>(8)
                            .context("decode transcripts content_len")?,
                    ),
                    purged_at: r
                        .try_get::<Option<DateTime<Utc>>, _>(9)
                        .context("decode transcripts.purged_at")?
                        .map(|dt| ts_str(&dt)),
                    untrusted: r
                        .try_get::<bool, _>(10)
                        .context("decode transcripts untrusted")?,
                })
            })
            .collect()
    }

    /// 同过滤栈行数计数（trait 面 [`StoreBackend::count_transcripts`]，
    /// M113/R7-I②）：WHERE 与列表完全同栈（NULL 哨兵形态一致），
    /// `SELECT COUNT(*)`——无窗口参数。
    pub(crate) async fn count_transcripts(&self, filter: &TranscriptFilter) -> anyhow::Result<u64> {
        // 空串 query 视同缺省（不参与过滤）
        let query_v: Option<String> = filter
            .query
            .as_deref()
            .filter(|q| !q.is_empty())
            .map(|q| format!("%{}%", escape_like(q)));
        let (since_v, until_v) = match &filter.range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM transcripts
             WHERE ($1::text IS NULL OR owner = $1::text)
               AND ($2::text IS NULL OR machine = $2::text)
               AND ($3::text IS NULL OR session_id = $3::text)
               AND ($4::text IS NULL OR project = $4::text)
               AND ($5::text IS NULL OR content ILIKE $5::text ESCAPE '\\')
               AND ($6::timestamptz IS NULL OR at >= $6::timestamptz)
               AND ($7::timestamptz IS NULL OR at <= $7::timestamptz)
               AND ($8::bool OR purged_at IS NULL)",
        )
        .bind(filter.owner.clone())
        .bind(filter.machine.clone())
        .bind(filter.session_id.clone())
        .bind(filter.project.clone())
        .bind(query_v)
        .bind(since_v)
        .bind(until_v)
        .bind(filter.include_purged)
        .fetch_one(&self.pool)
        .await
        .context("count transcripts")?;
        Ok(n.max(0) as u64)
    }
}

/// 行 → TranscriptRecord（owner 列 v10 起所有 transcripts SELECT
/// 统一附带；v20 起 purged_at、v22 起 untrusted 再列尾）。
pub(super) fn row_to_transcript(r: &sqlx::postgres::PgRow) -> anyhow::Result<TranscriptRecord> {
    Ok(TranscriptRecord {
        id: r.try_get("id").context("decode transcripts.id")?,
        at: ts_str(
            &r.try_get::<DateTime<Utc>, _>("at")
                .context("decode transcripts.at")?,
        ),
        owner: r.try_get("owner").context("decode transcripts.owner")?,
        machine: r.try_get("machine").context("decode transcripts.machine")?,
        project: r.try_get("project").context("decode transcripts.project")?,
        session_id: r
            .try_get("session_id")
            .context("decode transcripts.session_id")?,
        agent: r.try_get("agent").context("decode transcripts.agent")?,
        content: r.try_get("content").context("decode transcripts.content")?,
        purged_at: r
            .try_get::<Option<DateTime<Utc>>, _>("purged_at")
            .context("decode transcripts.purged_at")?
            .map(|dt| ts_str(&dt)),
        untrusted: r
            .try_get::<bool, _>("untrusted")
            .context("decode transcripts.untrusted")?,
    })
}
