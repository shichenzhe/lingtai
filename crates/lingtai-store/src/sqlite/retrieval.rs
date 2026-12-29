//! 检索/向量域 DAO（sqlite 侧真体）。镜像：`pg/retrieval.rs`
use super::*;

/// `mem_vec` 行写入（无条件写与条件写共用）：vec0 不支持 INSERT OR REPLACE /
/// ON CONFLICT → UPDATE 命中 0 行再 INSERT。
fn write_mem_vec(conn: &Connection, memory_id: &str, blob: &[u8]) -> anyhow::Result<()> {
    let updated = conn
        .execute(
            "UPDATE mem_vec SET embedding = ?2 WHERE memory_id = ?1",
            params![memory_id, blob],
        )
        .context("update vector row")?;
    if updated == 0 {
        conn.execute(
            "INSERT INTO mem_vec (memory_id, embedding) VALUES (?1, ?2)",
            params![memory_id, blob],
        )
        .context("insert vector row")?;
    }
    Ok(())
}

/// 掉队扫描每块取的行数：只在取这一块时持连接锁，重算哈希在锁外
/// （整轮持锁的话，别的库操作要等完整轮扫描）。
pub(crate) const STALE_SCAN_CHUNK: usize = 512;

/// 记忆 id 的游标枚举 SQL（[`SqliteStore::memory_ids_after`]；查询计划守卫
/// 共用这一份）：游标谓词恒为 `id > ?1`、`None` 绑空串——id 是服务端生成的
/// ULID 不会为空；`(?) IS NULL OR …` 形态下规划器只能顺着索引从头扫，游标
/// 分步因此每页都从头（`tests/cursor_plans.rs` 钉住）。
pub(crate) const MEMORY_IDS_AFTER_SQL: &str = "SELECT id FROM memories
     WHERE id > ?1
     ORDER BY id ASC LIMIT ?2";

/// 无向量行的活段枚举 SQL（[`SqliteStore::transcripts_without_vector`]；查询
/// 计划守卫共用）：游标形态同 [`MEMORY_IDS_AFTER_SQL`]；分块键的 GLOB 形态与
/// [`crate::index::TranscriptIndexer::indexable`] 同义（PG 侧 `!~` 同一语义）。
pub(crate) const TRANSCRIPTS_WITHOUT_VECTOR_SQL: &str =
    "SELECT t.id, t.machine, t.project, t.session_id, t.agent, t.content, t.at, t.owner, \
     t.purged_at, t.untrusted
     FROM transcripts t
     LEFT JOIN transcript_vec tv ON tv.transcript_id = t.id
     WHERE t.id > ?1
       AND tv.transcript_id IS NULL
       AND t.untrusted = 0
       AND t.purged_at IS NULL
       AND t.session_id NOT GLOB '*-p[0-9][0-9][0-9]'
       AND t.session_id NOT GLOB '*-p[0-9][0-9][0-9]-*'
     ORDER BY t.id ASC LIMIT ?2";

impl SqliteStore {
    /// 向量行 UPSERT（同 memory_id 同维度整行覆盖；写出的向量来历不明，顺手清掉
    /// 该行的内容哈希）。dim 与 vec 长度不符拒绝（防写坏行）；dim 与库内固定维度
    /// 不符明确报错（与 PG 同口径）。vec0 不支持 INSERT OR REPLACE / ON CONFLICT
    /// → UPDATE 命中 0 行再 INSERT（单连接 Mutex 串行，无竞态窗口）。BLOB = f32
    /// 小端字节序列（vec0 原生编码）。
    pub(crate) fn upsert_vector(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
    ) -> anyhow::Result<()> {
        let blob = self.encode_vector(memory_id, dim, vec)?;
        let mut conn = self.inner.conn.lock().unwrap();
        // 写向量与清哈希同进同退：中间被杀会留下「新向量 + 旧哈希」
        let tx = conn.transaction().context("begin vector write")?;
        write_mem_vec(&tx, memory_id, &blob)?;
        // 覆盖写的向量来历不明：清掉内容哈希，掉队扫描自此不管这一行
        tx.execute(
            "DELETE FROM mem_vec_hash WHERE memory_id = ?1",
            params![memory_id],
        )
        .context("clear vector content hash")?;
        tx.commit().context("commit vector write")?;
        Ok(())
    }

    /// 向量落库前的两道维度守卫 + vec0 原生编码（f32 小端 BLOB）；两个写入口共用。与库内
    /// 固定维度不符答类型化的 [`VectorDimMismatch`]（调用方按「系统性失败」短路；是哪一行由
    /// 调用点的日志字段带出）。
    fn encode_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<Vec<u8>> {
        anyhow::ensure!(
            dim == vec.len(),
            "vector dim {dim} != vec len {} for memory {memory_id}",
            vec.len()
        );
        if dim != self.inner.dims {
            return Err(VectorDimMismatch {
                dim,
                store_dims: self.inner.dims,
            }
            .into());
        }
        let mut blob = Vec::with_capacity(dim * 4);
        for f in vec {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        Ok(blob)
    }

    /// 带内容哈希（嵌入模型指纹 + 内容）的条件写（契约语义见
    /// `StoreBackend::upsert_vector_if_content`）：连接锁内一个事务「读该行 → 逐字比对 →
    /// 写 `mem_vec` → 写 `mem_vec_hash`」；行已不在或内容已变 → `false`，事务回滚、一个字节不写。
    pub(crate) fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool> {
        let blob = self.encode_vector(memory_id, dim, vec)?;
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn
            .transaction()
            .context("begin vector conditional write")?;
        let row = tx
            .query_row(
                "SELECT title, body FROM memories WHERE id = ?1",
                params![memory_id],
                |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .context("read memory row for vector write")?;
        let Some((row_title, row_body)) = row else {
            return Ok(false);
        };
        if row_title.as_deref() != title || row_body != body {
            return Ok(false);
        }
        write_mem_vec(&tx, memory_id, &blob)?;
        tx.execute(
            "INSERT INTO mem_vec_hash (memory_id, content_hash) VALUES (?1, ?2)
             ON CONFLICT (memory_id) DO UPDATE SET content_hash = excluded.content_hash",
            params![
                memory_id,
                crate::backend::content_hash_for(model_fp, title, body)
            ],
        )
        .context("record vector content hash")?;
        tx.commit().context("commit vector conditional write")?;
        Ok(true)
    }

    /// 掉队的向量行（契约语义见 `StoreBackend::stale_vector_ids`）：按 id 游标分块取哈希表，
    /// 在 Rust 里逐行重算两个候选哈希比对（正文不出库）——存的哈希两个都不是才掉队，取满
    /// `limit` 即停。游标从空串起、谓词恒为 `>` 以保住索引 seek（`?1 IS NULL OR …` 每一块都
    /// 从头扫索引）；id 是服务端生成的 ULID，不会为空。
    pub(crate) fn stale_vector_ids(
        &self,
        limit: usize,
        model_fp: &str,
    ) -> anyhow::Result<Vec<String>> {
        let mut out = Vec::new();
        let mut after = String::new();
        while out.len() < limit {
            let batch = {
                let conn = self.inner.conn.lock().unwrap();
                let mut stmt = conn.prepare_cached(
                    "SELECT h.memory_id, m.title, m.body, h.content_hash
                     FROM mem_vec_hash h JOIN memories m ON m.id = h.memory_id
                     WHERE h.memory_id > ?1
                     ORDER BY h.memory_id ASC LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![after, STALE_SCAN_CHUNK], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            };
            let full = batch.len() == STALE_SCAN_CHUNK;
            for (id, title, body, hash) in batch {
                if out.len() >= limit {
                    break;
                }
                let title = title.as_deref();
                let stale = hash != crate::backend::content_hash_for(model_fp, title, &body)
                    && hash != crate::backend::content_hash(title, &body);
                if stale {
                    out.push(id.clone());
                }
                after = id;
            }
            if !full {
                break;
            }
        }
        Ok(out)
    }

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序（确定性）。
    /// vec0 的 embedding 列读出为 f32 小端 BLOB；长度非 4 倍数的坏行跳过
    /// （向量是可重建缓存，不阻断检索）。
    pub(crate) fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT memory_id, embedding FROM mem_vec ORDER BY memory_id ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, blob) = row?;
            if blob.is_empty() || blob.len() % 4 != 0 {
                continue; // 坏行：跳过，不阻断
            }
            let vec: Vec<f32> = blob
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            out.push((id, vec.len(), vec));
        }
        Ok(out)
    }

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）——backfill 的扫描入口。
    pub(crate) fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT m.id FROM memories m
             LEFT JOIN mem_vec mv ON mv.memory_id = m.id
             WHERE mv.memory_id IS NULL
             ORDER BY m.id ASC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 记忆 id 的游标枚举（强制重嵌的扫描入口）：`after_id` 之后按 id
    /// 升序至多 `limit` 条；`None` 从头。
    pub(crate) fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(MEMORY_IDS_AFTER_SQL)?;
        let rows = stmt.query_map(params![after_id.unwrap_or(""), limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 无向量行的会话段完整行（段向量回填的扫描入口）：只取可入索引的
    /// 活行——不可信段、PDF 分块键段、墓碑段不在结果里（SQL 单点
    /// [`TRANSCRIPTS_WITHOUT_VECTOR_SQL`]）。
    pub(crate) fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(TRANSCRIPTS_WITHOUT_VECTOR_SQL)?;
        let rows = stmt.query_map(
            params![after_id.unwrap_or(""), limit],
            super::transcripts::row_to_transcript,
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// KNN 余弦近邻（扩 filter）：vec0 `WHERE embedding
    /// MATCH ? AND k = ?` 下推（KNN 查询原生按距离升序返回）。查询向量以
    /// f32 小端 BLOB 绑定（与存储同编码，无文本精度环节）；
    /// distance_metric=cosine → distance = 余弦距离，score = 1 - distance。
    /// 零向量距离为 NULL（sqlite-vec 口径）→ score 记 0.0（与内存版
    /// cosine 零范数守卫同语义）；随后按 (score desc, id asc) 重排——引擎
    /// 原生序对 NULL 行的落点与 PG 的 NaN 排序不同，重排后双后端逐条一致。
    ///
    /// pre-filter（sqlite 轨）：over-fetch 迭代扩窗 k→3k→9k——
    /// 每轮取窗口内原始近邻（按距离序），逐 id 经 memories 行判定
    /// [`KnnFilter`]；窗内合格数不足 k 且窗口未到 9k 上限即 3 倍扩窗
    /// 重取（窗口返回行数 < 窗口大小说明库内向量已取尽，也停）。
    /// 9k 窗内仍不足即真不足。返回**过滤后**的 top-k。
    pub(crate) fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn_ranged(query_vec, k, filter, None)
    }

    /// 带时间区间的 KNN：发生时间闭区间（缺值回落 `created_at`）并入
    /// 逐候选行判定（与 type/scope/status 同一 `stmt_check`，AND 语义）——
    /// 界外近邻不占 top-k 槽位，扩窗形状（k→3k→9k）同
    /// 教义。range = None 时与 [`SqliteStore::knn`] 逐字节同语义（零漂移）。
    pub(crate) fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            query_vec.len() == self.inner.dims,
            "query vector dim {} != store dims {} (dims fixed at open)",
            query_vec.len(),
            self.inner.dims
        );
        if k == 0 || filter.statuses.is_empty() {
            return Ok(Vec::new()); // 空状态集 = 无可见行（conflict/archived 归一）
        }
        let mut blob = Vec::with_capacity(query_vec.len() * 4);
        for f in query_vec {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        // 过滤项判定：memories 行按 id 命中 type/scope/status/时间区间
        // （type IN / scope 段
        // 列表 OR 的占位符数随列表伸缩——按子句出现顺序编号，绑定序 =
        // 编号序）；status IN 恒两槽——单状态集重复绑同一值（statuses
        // 已保证非空）。
        // scope 段可带尾星前缀——前缀段换
        // `substr(scope, 1, ?n) = ?m`（字符窗 + BINARY 等值，与列表 SQL
        // 同口径）。纯星经 ScopeSel::parse 拒绝。
        // 时间区间界在场才有子句（None = 无谓词；
        // prepare_cached 按最终 SQL 串缓存：单值形态与列表
        // 语义同构（仅编号伸缩），多值形态按列表伸缩。
        let status1 = filter.statuses[0].as_str();
        let status2 = filter
            .statuses
            .get(1)
            .unwrap_or(&filter.statuses[0])
            .as_str();
        let sels: Option<Vec<ScopeSel>> = match &filter.scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        use rusqlite::types::Value as Sv;
        let mut n = 0usize;
        macro_rules! ph {
            () => {{
                n += 1;
                format!("?{n}")
            }};
        }
        let mut parts: Vec<String> = vec![format!("id = {}", ph!())];
        let type_vals: Vec<Sv> = filter
            .type_
            .as_ref()
            .map(|ts| {
                ts.iter()
                    .map(|t| Sv::Text(t.as_str().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        match filter.type_.as_deref() {
            None => {}
            Some([]) => parts.push("0".to_string()), // 空列表 = 空集（诚实 IN）
            Some(_) => {
                let mut phs = Vec::with_capacity(type_vals.len());
                for _ in &type_vals {
                    phs.push(ph!());
                }
                parts.push(format!("type IN ({})", phs.join(", ")));
            }
        }
        let mut scope_vals: Vec<Sv> = Vec::new();
        match sels.as_deref() {
            None => {}
            Some([]) => parts.push("0".to_string()),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            let p = ph!();
                            frags.push(format!("scope = {p}"));
                            scope_vals.push(Sv::Text(e.clone()));
                        }
                        ScopeSel::Prefix(pfx) => {
                            let w = ph!();
                            let p = ph!();
                            frags.push(format!("substr(scope, 1, {w}) = {p}"));
                            scope_vals.push(Sv::Integer(ScopeSel::prefix_window_chars(pfx)));
                            scope_vals.push(Sv::Text(pfx.clone()));
                        }
                    }
                }
                parts.push(format!("({})", frags.join(" OR ")));
            }
        }
        let s1 = ph!();
        let s2 = ph!();
        parts.push(format!("status IN ({s1}, {s2})"));
        let (since_v, until_v) = match range {
            Some(r) => (r.since.clone(), r.until.clone()),
            None => (None, None),
        };
        if since_v.is_some() {
            parts.push(format!(
                "{} >= {}",
                crate::query_ir::OCCURRED_TIME_EXPR,
                ph!()
            ));
        }
        if until_v.is_some() {
            parts.push(format!(
                "{} <= {}",
                crate::query_ir::OCCURRED_TIME_EXPR,
                ph!()
            ));
        }
        let check_sql = format!("SELECT 1 FROM memories WHERE {}", parts.join(" AND "));
        let mut stmt_check = conn
            .prepare_cached(&check_sql)
            .context("prepare knn filter check")?;
        let mut out: Vec<(String, f32)> = Vec::new();
        let mut window = k;
        let cap = 9usize.saturating_mul(k); // k→3k→9k 上限
        loop {
            let mut stmt = conn
                .prepare(
                    "SELECT memory_id, distance FROM mem_vec WHERE embedding MATCH ?1 AND k = ?2",
                )
                .context("prepare knn")?;
            let rows = stmt
                .query_map(params![blob, window as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?))
                })
                .context("run knn")?;
            let mut raw = 0usize; // 窗口内原始行数（过滤前）
            out.clear();
            for row in rows {
                let (id, dist) = row?;
                raw += 1;
                // 逐行绑定：id 槽逐行换值，其余槽复用构造期 owned 池
                let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(n);
                binds.push(&id);
                binds.extend(type_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
                binds.extend(scope_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
                binds.push(&status1);
                binds.push(&status2);
                if let Some(sv) = &since_v {
                    binds.push(sv);
                }
                if let Some(uv) = &until_v {
                    binds.push(uv);
                }
                let pass = stmt_check.exists(binds.as_slice())?;
                if pass {
                    let score = match dist {
                        Some(d) => 1.0 - d,
                        None => 0.0, // 零向量：余弦无定义 → 0.0 分
                    };
                    let score = if score.is_nan() { 0.0 } else { score } as f32;
                    out.push((id, score));
                }
            }
            drop(stmt);
            // 合格数已够 / 库内向量取尽 / 到 9k 上限 → 停；否则 3 倍扩窗
            if out.len() >= k || raw < window || window >= cap {
                break;
            }
            window = window.saturating_mul(3);
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        out.truncate(k);
        Ok(out)
    }

    // ---- transcripts 段向量 DAO（vec0 虚表 transcript_vec） ----

    /// 段向量行 UPSERT（同段 id 整行覆盖，[`SqliteStore::upsert_vector`]
    /// 同口径）：embedding 长度与库内固定维度不符明确报错；
    /// vec0 不支持 INSERT OR REPLACE → UPDATE 命中 0 行再 INSERT（单连接
    /// Mutex 串行，无竞态窗口）。
    ///
    /// **占位段行**：transcripts 行缺席时先补最小占位行（machine/
    /// session_id NULL、content 空、at=now、owner 走列缺省 'default'——
    /// 真实行在场则 `INSERT OR IGNORE` 空转不覆写）。占位是「向量先于
    /// 段行落库」的直连 DAO 形态兜底（PG 侧 FK 强制同构，双后端等价）；
    /// 生产索引联动恒先落真实段行，占位分支不触发。占位行随
    /// [`SqliteStore::transcript_delete_vec`] 清理。
    pub(crate) fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            embedding.len() == self.inner.dims,
            "embedding dim {} != store dims {} (dims fixed at open) \
             for transcript {transcript_id}",
            embedding.len(),
            self.inner.dims
        );
        let mut blob = Vec::with_capacity(embedding.len() * 4);
        for f in embedding {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO transcripts (id, machine, session_id, content, at)
             VALUES (?1, NULL, NULL, '', ?2)",
            params![transcript_id, now_rfc3339()],
        )
        .context("insert placeholder transcript row")?;
        let updated = conn
            .execute(
                "UPDATE transcript_vec SET embedding = ?2 WHERE transcript_id = ?1",
                params![transcript_id, blob],
            )
            .context("update transcript vector row")?;
        if updated == 0 {
            conn.execute(
                "INSERT INTO transcript_vec (transcript_id, embedding) VALUES (?1, ?2)",
                params![transcript_id, blob],
            )
            .context("insert transcript vector row")?;
        }
        Ok(())
    }

    /// 段向量写入的生产形态（[`SqliteStore::transcript_upsert_vec`] 的
    /// 活行条件版）：段行缺席或已清理（`purged_at` 非空）返回 `false`
    /// 且不落任何行——不补占位行。判定与写入同在连接锁内，对其它使用方
    /// 原子（回填手里可能是重采前的旧记录）。
    pub(crate) fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(
            embedding.len() == self.inner.dims,
            "embedding dim {} != store dims {} (dims fixed at open) \
             for transcript {transcript_id}",
            embedding.len(),
            self.inner.dims
        );
        let mut blob = Vec::with_capacity(embedding.len() * 4);
        for f in embedding {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        let live = conn
            .query_row(
                "SELECT purged_at IS NULL FROM transcripts WHERE id = ?1",
                params![transcript_id],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .context("check transcript row liveness")?
            .unwrap_or(false);
        if !live {
            return Ok(false);
        }
        let updated = conn
            .execute(
                "UPDATE transcript_vec SET embedding = ?2 WHERE transcript_id = ?1",
                params![transcript_id, blob],
            )
            .context("update transcript vector row")?;
        if updated == 0 {
            conn.execute(
                "INSERT INTO transcript_vec (transcript_id, embedding) VALUES (?1, ?2)",
                params![transcript_id, blob],
            )
            .context("insert transcript vector row")?;
        }
        Ok(true)
    }

    /// 批量删段向量行（`ids` 空集不触库）；顺带清理仍为占位形态的段行
    /// （machine/session_id NULL——真实段行不动：purge/untrusted 联动只
    /// 出向量不出底账，占位行的生命周期封闭在 upsert/delete 对内）。
    /// vec0 逐 id 等值删（mem_vec purge 同款）。
    pub(crate) fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.inner.conn.lock().unwrap();
        {
            let mut stmt = conn.prepare("DELETE FROM transcript_vec WHERE transcript_id = ?1")?;
            for id in ids {
                stmt.execute(params![id])
                    .context("delete transcript vector row")?;
            }
        }
        let mut stmt = conn.prepare(
            "DELETE FROM transcripts WHERE id = ?1 AND machine IS NULL AND session_id IS NULL",
        )?;
        for id in ids {
            stmt.execute(params![id])
                .context("delete placeholder transcript row")?;
        }
        Ok(())
    }

    /// transcripts 段 KNN 余弦近邻：vec0 `WHERE embedding
    /// MATCH ? AND k = ?` 下推 + `owner`/`at` 闭区间经 join transcripts
    /// 逐行 `stmt_check` 判定（join 键 `transcripts.id = 段id`，与
    /// [`SqliteStore::knn_ranged`] 的 over-fetch 扩窗 k→3k→9k 同教义——
    /// 界外/异主段不占 top-k 槽位）。占位段行（machine/session_id NULL）
    /// 无 owner/at 元数据 → 跳过两谓词；段行缺席的孤儿向量不命中
    /// （fail-closed；DAO 面不产生孤儿，仅外力残态可达）。零向量距离
    /// NULL → score 0.0；返回按 (score desc, id asc) 重排后 truncate(k)。
    pub(crate) fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            qvec.len() == self.inner.dims,
            "query vector dim {} != store dims {} (dims fixed at open)",
            qvec.len(),
            self.inner.dims
        );
        if k == 0 {
            return Ok(Vec::new());
        }
        let mut blob = Vec::with_capacity(qvec.len() * 4);
        for f in qvec {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        // 过滤判定：段行按 id 命中后——占位（machine/session NULL）直过，
        // 真实行按 owner 等值 + 未清理 + at 闭区间（界在场才有子句，None =
        // 无谓词；at 为 TEXT RFC3339 串比较，与时间区间谓词同口径）。已清理
        // 的段行向量行可能还在（摘索引失败 / 升级前存量），不得占名额。
        // prepare_cached 按最终 SQL 串缓存（四形态：无界/仅下/仅上/双界）。
        let (since_v, until_v) = match range {
            Some(r) => (r.since.clone(), r.until.clone()),
            None => (None, None),
        };
        let mut check_sql = String::from(
            "SELECT 1 FROM transcripts WHERE id = ?1 \
             AND ((machine IS NULL AND session_id IS NULL) \
                 OR (owner = ?2 AND purged_at IS NULL",
        );
        let mut n = 2usize;
        if since_v.is_some() {
            n += 1;
            check_sql.push_str(&format!(" AND at >= ?{n}"));
        }
        if until_v.is_some() {
            n += 1;
            check_sql.push_str(&format!(" AND at <= ?{n}"));
        }
        check_sql.push_str("))");
        let mut stmt_check = conn
            .prepare_cached(&check_sql)
            .context("prepare transcript knn filter check")?;
        let mut out: Vec<(String, f32)> = Vec::new();
        let mut window = k;
        let cap = 9usize.saturating_mul(k); // k→3k→9k 上限
        loop {
            let mut stmt = conn
                .prepare(
                    "SELECT transcript_id, distance FROM transcript_vec \
                     WHERE embedding MATCH ?1 AND k = ?2",
                )
                .context("prepare transcript knn")?;
            let rows = stmt
                .query_map(params![blob, window as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?))
                })
                .context("run transcript knn")?;
            let mut raw = 0usize; // 窗口内原始行数（过滤前）
            out.clear();
            for row in rows {
                let (id, dist) = row?;
                raw += 1;
                let pass = match (&since_v, &until_v) {
                    (Some(s), Some(u)) => stmt_check.exists(params![id, owner, s, u]),
                    (Some(s), None) => stmt_check.exists(params![id, owner, s]),
                    (None, Some(u)) => stmt_check.exists(params![id, owner, u]),
                    (None, None) => stmt_check.exists(params![id, owner]),
                }?;
                if pass {
                    let score = match dist {
                        Some(d) => 1.0 - d,
                        None => 0.0, // 零向量：余弦无定义 → 0.0 分
                    };
                    let score = if score.is_nan() { 0.0 } else { score } as f32;
                    out.push((id, score));
                }
            }
            drop(stmt);
            // 合格数已够 / 库内向量取尽 / 到 9k 上限 → 停；否则 3 倍扩窗
            if out.len() >= k || raw < window || window >= cap {
                break;
            }
            window = window.saturating_mul(3);
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        out.truncate(k);
        Ok(out)
    }
}

/// 计数分布 JSON 对象（`{k: n}`，[`SqliteStore::stats_counts`] 的 pivot
/// 产物）→ `(k, n)` 序列，key 升序（BTreeMap 归一——与 PG 侧
/// `jsonb_object_agg` 产物同路解析，双后端等价）。
pub(super) fn count_pairs(json: &str) -> anyhow::Result<Vec<(String, u64)>> {
    let map: std::collections::BTreeMap<String, u64> =
        serde_json::from_str(json).context("decode stats distribution json")?;
    Ok(map.into_iter().collect())
}
