//! transcripts 域 DAO（sqlite 侧真体）。镜像：`pg/transcripts.rs`
use super::*;

impl SqliteStore {
    /// 三态形态的 upsert：同事务内先取同
    /// (owner, machine, session_id) 旧行，再照旧 DELETE+INSERT，返回旧记录
    /// 与 [`ReplaceKind::classify`] 纯字节判定（无旧行——首次上传——
    /// `replaced = None`）。写路径为传统先删后插（保持新 id 语义，T4 按
    /// sources 中 transcript id 幂等判重；先删后插、每次新
    /// ULID）。
    pub(crate) fn upsert_transcript_tristate(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        let id = new_ulid();
        // 显式 at（RFC3339）→ normalize 成墙钟行同款
        // UTC Z 形（Nanos）；None = 服务端墙钟（既有行为零漂移）
        let at = match at {
            Some(s) => chrono::DateTime::parse_from_rfc3339(s)
                .map_err(|e| anyhow::anyhow!("invalid transcript at {s:?}: {e}"))?
                .with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            None => now_rfc3339(),
        };
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let old = tx
            .prepare(
                "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
                 untrusted
                 FROM transcripts
                 WHERE owner = ?1 AND machine = ?2 AND session_id = ?3",
            )?
            .query_row(params![t.owner, t.machine, t.session_id], row_to_transcript)
            .optional()?;
        tx.execute(
            "DELETE FROM transcripts
             WHERE owner = ?1 AND machine = ?2 AND session_id = ?3",
            params![t.owner, t.machine, t.session_id],
        )?;
        tx.execute(
            "INSERT INTO transcripts \
             (id, machine, project, session_id, agent, content, at, owner, untrusted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                t.machine,
                t.project,
                t.session_id,
                t.agent,
                t.content,
                at,
                t.owner,
                t.untrusted
            ],
        )?;
        tx.commit()?;
        let record = TranscriptRecord {
            id,
            at,
            owner: t.owner.clone(),
            machine: t.machine.clone(),
            project: t.project.clone(),
            session_id: t.session_id.clone(),
            agent: t.agent.clone(),
            content: t.content.clone(),
            purged_at: None,
            untrusted: t.untrusted,
        };
        let replaced = old.map(|o| {
            let kind = ReplaceKind::classify(&o.content, &t.content);
            (o, kind)
        });
        Ok(TranscriptUpsert { record, replaced })
    }

    /// 按 id 读取转录记录。
    pub(crate) fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id = ?1",
            params![id],
            row_to_transcript,
        )
        .optional()
        .map_err(Into::into)
    }

    /// by ids 批量取段行：动态 IN 占位
    /// （[`SqliteStore::memories_by_ids`] 同构），按 id 升序确定性返回；
    /// 不在场 id 静默缺席；空集不触库。**单行 decode 容错**（控制器
    /// 裁定）：行转换 Err（含 T1 占位段行 machine/session_id NULL——
    /// `row_to_transcript` 的非 Option 读面）warn + 跳过该行不炸检索；
    /// prepare 失败（查询级）原样上抛。
    pub(crate) fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id IN ({placeholders}) ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(ids), row_to_transcript)?;
        let mut out = Vec::with_capacity(ids.len());
        for row in rows {
            match row {
                Ok(r) => out.push(r),
                Err(e) => tracing::warn!(
                    error = %e,
                    "transcript row decode failed; skipped (占位/坏行容错)"
                ),
            }
        }
        Ok(out)
    }

    /// 段邻查：trait
    /// [`StoreBackend::transcript_neighbors`] 的 SQLite 实现——owner+
    /// machine 等值下推（主段身份锚定）+ 前缀收窄
    /// （LIKE + [`escape_like`] 按字面）→ key 精确等值 + w 闭窗在
    /// Rust 侧收口（解析后数值域排序）。tombstone 行缺席；单行 decode
    /// 容错 warn 跳过（[`SqliteStore::get_transcripts_by_ids`] 裁定
    /// 同款）。
    pub(crate) fn transcript_neighbors(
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
        let conn = self.inner.conn.lock().unwrap();
        let pattern = format!("{}-w%", escape_like(key));
        let mut stmt = conn.prepare(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = ?1 AND machine = ?2 AND session_id LIKE ?3 ESCAPE '\\'
               AND purged_at IS NULL",
        )?;
        let rows = stmt.query_map(params![owner, machine, pattern], row_to_transcript)?;
        // w 闭窗 [w-adj, w+adj]（饱和防极端配置溢出）≠ 自身，按 w 数值升序
        let lo = w.saturating_sub(adjacent as u64);
        let hi = w.saturating_add(adjacent as u64);
        let mut picked: Vec<(u64, TranscriptRecord)> = Vec::new();
        for row in rows {
            match row {
                Ok(r) => {
                    if let Some((k2, w2)) = crate::backend::parse_segment_session_id(&r.session_id)
                        && k2 == key
                        && w2 != w
                        && w2 >= lo
                        && w2 <= hi
                    {
                        picked.push((w2, r));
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
    pub(crate) fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = ?1 AND machine = ?2 AND session_id = ?3",
            params![owner, machine, session_id],
            row_to_transcript,
        )
        .optional()
        .map_err(Into::into)
    }

    /// 水位之后未处理的转录，按 id（ULID 字典序 = 时间序）升序、至多 `limit` 条。
    /// `after_id` 为 None 时从头扫。编码级（dream）的扫描入口。
    /// **全局扫描跨 owner**——owner 过滤在 dream 侧。
    /// core 门面过渡面（批 5 门面退役后收敛）。
    pub fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        // untrusted 谓词按调用面分流（encode false / 导出 true）
        let untrusted_pred = if include_untrusted {
            ""
        } else {
            " AND untrusted = 0"
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE (?1 IS NULL OR id > ?1) AND purged_at IS NULL{untrusted_pred}
             ORDER BY id ASC LIMIT ?2",
        ))?;
        let rows = stmt.query_map(params![after_id, limit], row_to_transcript)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// DISTINCT owner + 字典序升序（trait 文档：确定性
    /// 排序，dream 编码级逐 owner 扫描的驱动面）。
    pub(crate) fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT DISTINCT owner FROM transcripts ORDER BY owner ASC")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// L0 会话摘要输入窗口（按 owner 过滤）：该
    /// owner 的会话按 `(machine, session_id)` 去重（组内取 `at` 最大行
    /// ——SQLite 聚合查询裸列保证：MAX() 在场时裸列取自命中 MAX 的那一行；
    /// WHERE owner 先行过滤，他人行不占窗口名额）、`at` 降序（同分 id
    /// 降序）取前 `limit` 条。
    pub(crate) fn recent_session_transcripts(
        &self,
        owner: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, machine, project, session_id, agent, content, MAX(at) AS at, owner, \
             purged_at, untrusted
             FROM transcripts
             WHERE owner = ?1 AND purged_at IS NULL
             GROUP BY owner, machine, session_id
             ORDER BY at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![owner, limit], row_to_transcript)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// transcripts 列表/检索（trait 文档同语义）：
    /// 动态 WHERE 拼接（在场谓词才进场，`list_handoffs` 同形态——占位
    /// 与绑定序严格同构）；摘要投影 SQL 侧完成（`substr(content, 1, 200)`
    /// / `length(content)` 按字符）。时间界 TEXT 列字典序（`at` 恒库内
    /// 归一形态，字典序 = 时间序，`list_memories_ranged` 同口径）。
    /// LIKE 对 ASCII 大小写不敏感（缺省 `case_sensitive_like` 关）。
    pub(crate) fn list_transcripts(
        &self,
        f: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT id, owner, machine, project, session_id, agent, at, \
             substr(content, 1, 200), length(content), purged_at, untrusted \
             FROM transcripts WHERE 1=1",
        );
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        transcripts_where(&mut sql, &mut args, f);
        sql.push_str(" ORDER BY at DESC, id ASC LIMIT ? OFFSET ?");
        args.push(Box::new(limit));
        args.push(Box::new(offset));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            |r| {
                Ok(TranscriptSummary {
                    id: r.get(0)?,
                    owner: r.get(1)?,
                    machine: r.get(2)?,
                    project: r.get(3)?,
                    session_id: r.get(4)?,
                    agent: r.get(5)?,
                    at: r.get(6)?,
                    excerpt: r.get(7)?,
                    content_len: r.get(8)?,
                    purged_at: r.get(9)?,
                    // INTEGER 0/1 → bool（列 NOT NULL DEFAULT 0）
                    untrusted: r.get::<_, i64>(10)? != 0,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 同过滤栈行数计数（trait 面 [`StoreBackend::count_transcripts`]，
    /// M113/R7-I②）：WHERE 构造单源 [`transcripts_where`]（与列表完全
    /// 同栈），`SELECT COUNT(*)`。
    pub(crate) fn count_transcripts(&self, f: &TranscriptFilter) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        let mut sql = String::from("SELECT COUNT(*) FROM transcripts WHERE 1=1");
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        transcripts_where(&mut sql, &mut args, f);
        let n: i64 = conn.query_row(
            &sql,
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            |r| r.get(0),
        )?;
        Ok(n.max(0) as u64)
    }
}

/// transcripts 过滤栈 WHERE 构造（列表/计数两消费面单源）：在场谓词
/// 才进场（占位与绑定序严格同构）；tombstone 缺席 + 空串 query 视同
/// 缺省 + 时间界 TEXT 字典序（语义记档见 trait 文档）。
fn transcripts_where(
    sql: &mut String,
    args: &mut Vec<Box<dyn rusqlite::ToSql>>,
    f: &TranscriptFilter,
) {
    fn eq(
        sql: &mut String,
        args: &mut Vec<Box<dyn rusqlite::ToSql>>,
        col: &str,
        v: &Option<String>,
    ) {
        if let Some(v) = v {
            sql.push_str(" AND ");
            sql.push_str(col);
            sql.push_str(" = ?");
            args.push(Box::new(v.clone()));
        }
    }
    eq(sql, args, "owner", &f.owner);
    eq(sql, args, "machine", &f.machine);
    eq(sql, args, "session_id", &f.session_id);
    eq(sql, args, "project", &f.project);
    // tombstone 行默认缺席（列表是会话浏览面，purged
    // 行无信息量）；`include_purged` 显式开启才可见（治理巡检面）。
    if !f.include_purged {
        sql.push_str(" AND purged_at IS NULL");
    }
    // 空串 query 视同缺省（不参与过滤）
    if let Some(q) = f.query.as_deref().filter(|q| !q.is_empty()) {
        sql.push_str(" AND content LIKE ? ESCAPE '\\'");
        args.push(Box::new(format!("%{}%", escape_like(q))));
    }
    if let Some(r) = &f.range {
        if let Some(s) = &r.since {
            sql.push_str(" AND at >= ?");
            args.push(Box::new(s.clone()));
        }
        if let Some(u) = &r.until {
            sql.push_str(" AND at <= ?");
            args.push(Box::new(u.clone()));
        }
    }
}

/// 行 → TranscriptRecord（owner 位列尾，v10 起所有 transcripts
/// SELECT 统一附带；v20 起 purged_at、v22 起 untrusted 再列尾）。
pub(super) fn row_to_transcript(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptRecord> {
    Ok(TranscriptRecord {
        id: r.get(0)?,
        machine: r.get(1)?,
        project: r.get(2)?,
        session_id: r.get(3)?,
        agent: r.get(4)?,
        content: r.get(5)?,
        at: r.get(6)?,
        owner: r.get(7)?,
        purged_at: r.get(8)?,
        // INTEGER 0/1 → bool（列 NOT NULL DEFAULT 0，无 NULL 面）
        untrusted: r.get::<_, i64>(9)? != 0,
    })
}
