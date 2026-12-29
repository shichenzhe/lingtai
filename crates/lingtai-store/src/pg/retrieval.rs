//! retrieval 域 DAO（pg 侧真体）。镜像：`sqlite/retrieval.rs`
use super::*;

/// 记忆 id 的游标枚举 SQL（[`PgStore::memory_ids_after`]）：游标谓词恒为
/// `id > $1`、`None` 绑空串——id 是服务端生成的 ULID 不会为空；`$1 IS NULL OR`
/// 形态让规划器只能从头扫（SQLite 侧同注记、其查询计划由守卫钉住）。
pub(crate) const MEMORY_IDS_AFTER_SQL: &str = "SELECT id FROM memories
     WHERE id > $1
     ORDER BY id ASC LIMIT $2";

/// 无向量行的活段枚举 SQL（[`PgStore::transcripts_without_vector`]）：游标形态同
/// [`MEMORY_IDS_AFTER_SQL`]；分块键守卫与 `transcript_bm25_native` 同一正则。
pub(crate) const TRANSCRIPTS_WITHOUT_VECTOR_SQL: &str =
    "SELECT t.id, t.machine, t.project, t.session_id, t.agent, t.content, t.at, t.owner, \
     t.purged_at, t.untrusted
     FROM transcripts t
     LEFT JOIN transcript_vectors tv ON tv.transcript_id = t.id
     WHERE t.id > $1
       AND tv.transcript_id IS NULL
       AND NOT t.untrusted
       AND t.purged_at IS NULL
       AND t.session_id !~ '-p[0-9]{3}(-|$)'
     ORDER BY t.id ASC LIMIT $2";

impl PgStore {
    /// 向量行 UPSERT（同 memory_id 整行覆盖；写出的向量来历不明，连带把内容哈希
    /// 清成 NULL）。dim 与 vec 长度不符拒绝（与 SQLite 同口径）；dim 与 connect
    /// 固定 dims 不符明确报错（建表 typmod 亦兜底）。vector 以 pgvector 文本形经
    /// `$3::text::vector` 绑定，免 pgvector-sqlx 特性依赖。
    pub(crate) async fn upsert_vector(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
    ) -> anyhow::Result<()> {
        self.ensure_vector_dim(memory_id, dim, vec)?;
        sqlx::query(
            "INSERT INTO memory_vectors (memory_id, dim, embedding)
             VALUES ($1, $2, $3::text::vector)
             ON CONFLICT (memory_id) DO UPDATE SET
                 dim = excluded.dim, embedding = excluded.embedding, content_hash = NULL",
        )
        .bind(memory_id)
        .bind(dim as i64)
        .bind(vec_to_pg_text(vec))
        .execute(&self.pool)
        .await
        .context("upsert vector")?;
        Ok(())
    }

    /// 向量落库前的两道维度守卫；两个写入口共用。与 connect 固定维度不符答类型化的
    /// [`VectorDimMismatch`]（调用方按「系统性失败」短路；是哪一行由调用点的日志字段带出）。
    fn ensure_vector_dim(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        anyhow::ensure!(
            dim == vec.len(),
            "vector dim {dim} != vec len {} for memory {memory_id}",
            vec.len()
        );
        if dim != self.dims {
            return Err(VectorDimMismatch {
                dim,
                store_dims: self.dims,
            }
            .into());
        }
        Ok(())
    }

    /// 带内容哈希（嵌入模型指纹 + 内容）的条件写（契约语义见
    /// `StoreBackend::upsert_vector_if_content`）：单句 `INSERT … SELECT … WHERE EXISTS
    /// (该行此刻的 title / body 逐字相同——比较走库缺省的确定性 collation，即字节相同)
    /// ON CONFLICT`，影响行数 > 0 即写入；否则零行、`false`。
    pub(crate) async fn upsert_vector_if_content(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
        title: Option<&str>,
        body: &str,
        model_fp: &str,
    ) -> anyhow::Result<bool> {
        self.ensure_vector_dim(memory_id, dim, vec)?;
        let res = sqlx::query(
            "INSERT INTO memory_vectors (memory_id, dim, embedding, content_hash)
             SELECT $1, $2, $3::text::vector, $4
             WHERE EXISTS (
                 SELECT 1 FROM memories m
                 WHERE m.id = $1 AND m.title IS NOT DISTINCT FROM $5::text AND m.body = $6
             )
             ON CONFLICT (memory_id) DO UPDATE SET
                 dim = excluded.dim, embedding = excluded.embedding,
                 content_hash = excluded.content_hash",
        )
        .bind(memory_id)
        .bind(dim as i64)
        .bind(vec_to_pg_text(vec))
        .bind(crate::backend::content_hash_for(model_fp, title, body))
        .bind(title)
        .bind(body)
        .execute(&self.pool)
        .await
        .context("upsert vector if content")?;
        Ok(res.rows_affected() > 0)
    }

    /// 掉队的向量行（契约语义见 `StoreBackend::stale_vector_ids`）：哈希在库内算
    /// ——SQL 镜像两个候选：`content_hash_for`（指纹 + 换行 + 标题 + 两个换行 + 正文）与存量
    /// 形态 `content_hash`（标题 + 两个换行 + 正文），各取 sha256 hex，正文不出库；存的哈希
    /// 两个都不是才掉队。两侧逐字节一致由矩阵用例锁（`dual_tests/vector_hash.rs`）。
    pub(crate) async fn stale_vector_ids(
        &self,
        limit: usize,
        model_fp: &str,
    ) -> anyhow::Result<Vec<String>> {
        // `usize::MAX` 是「不设上限」的惯用写法：钳到 i64 才能当 LIMIT 绑定
        let limit = limit.min(i64::MAX as usize);
        sqlx::query_scalar(
            "SELECT mv.memory_id FROM memory_vectors mv
             JOIN memories m ON m.id = mv.memory_id
             WHERE mv.content_hash IS NOT NULL
               AND mv.content_hash <> encode(
                   sha256(convert_to(
                       coalesce(m.title, '') || chr(10) || chr(10) || m.body, 'UTF8')),
                   'hex')
               AND mv.content_hash <> encode(
                   sha256(convert_to(
                       $2 || chr(10) || coalesce(m.title, '') || chr(10) || chr(10) || m.body,
                       'UTF8')),
                   'hex')
             ORDER BY mv.memory_id ASC
             LIMIT $1",
        )
        .bind(limit as i64)
        .bind(model_fp)
        .fetch_all(&self.pool)
        .await
        .context("scan stale vectors")
    }

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序；坏行（文本
    /// 解析失败或长度与 dim 不符）跳过——向量是可重建缓存，不阻断检索。
    pub(crate) async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        let rows = sqlx::query(
            "SELECT memory_id, dim, embedding::text FROM memory_vectors
             ORDER BY memory_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("get all vectors")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.try_get(0).context("decode memory_id")?;
            let dim: i64 = r.try_get(1).context("decode dim")?;
            let text: String = r.try_get(2).context("decode embedding text")?;
            let Some(vec) = parse_vec_text(&text) else {
                continue; // 坏行：跳过，不阻断
            };
            if vec.len() != dim as usize {
                continue;
            }
            out.push((id, dim as usize, vec));
        }
        Ok(out)
    }

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）。
    pub(crate) async fn memories_without_vector(
        &self,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT m.id FROM memories m
             LEFT JOIN memory_vectors mv ON mv.memory_id = m.id
             WHERE mv.memory_id IS NULL
             ORDER BY m.id ASC LIMIT $1",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("memories without vector")?;
        rows.iter()
            .map(|r| r.try_get::<String, _>(0).context("decode id"))
            .collect()
    }

    /// 记忆 id 的游标枚举（强制重嵌的扫描入口）：`after_id` 之后按 id
    /// 升序至多 `limit` 条；`None` 从头。
    pub(crate) async fn memory_ids_after(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query(MEMORY_IDS_AFTER_SQL)
            .bind(after_id.map(str::to_string).unwrap_or_default())
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .context("memory ids after cursor")?;
        rows.iter()
            .map(|r| r.try_get::<String, _>(0).context("decode id"))
            .collect()
    }

    /// 无向量行的会话段完整行（段向量回填的扫描入口）：只取可入索引的
    /// 活行——不可信段、PDF 分块键段（守卫与 `transcript_bm25_native`
    /// 同一正则）、墓碑段不在结果里（SQL 单点 [`TRANSCRIPTS_WITHOUT_VECTOR_SQL`]）。
    pub(crate) async fn transcripts_without_vector(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let rows = sqlx::query(TRANSCRIPTS_WITHOUT_VECTOR_SQL)
            .bind(after_id.unwrap_or(""))
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .context("transcripts without vector")?;
        rows.iter()
            .map(super::transcripts::row_to_transcript)
            .collect()
    }

    /// KNN 余弦近邻（扩 filter）：`ORDER BY embedding <=> $1
    /// LIMIT k` 下推（HNSW 索引吃序；`<=>` = 余弦距离，score =
    /// 1 - distance）。零向量距离为 NaN（pgvector 口径）→ score 记 0.0
    /// （与内存版 cosine 零范数守卫同语义）；实测 pgvector 0.8.7 的 HNSW
    /// 索引扫描会丢弃 NaN 距离行（顺序扫描则返回、排末位）——良定义向量
    /// 的序与值不受影响，零向量行的取舍差异记入任务报告。随后按
    /// (score desc, id asc) 重排，保证与 SQLite 后端在良定义结果上逐条一致。
    ///
    /// pre-filter（PG 轨）：type/scope/status 过滤下推进 KNN SQL
    /// （JOIN memories WHERE …）+ 事务内 `SET LOCAL hnsw.iterative_scan =
    /// strict_order`（pgvector 0.8 迭代扫描语义）——带过滤的 LIMIT 查询
    /// 由索引持续补给候选直至取满 k 条合格行，被过滤项不占用 k 个槽位
    /// （否则 HNSW 单轮候选集按 ef_search 截断，过滤后可能不足 k 甚至
    /// 清零）。返回**过滤后**的 top-k。
    pub(crate) async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn_ranged(query_vec, k, filter, None).await
    }

    /// 带时间区间的 KNN（trait 面）：区间下推进 KNN SQL（timestamptz
    /// 原生比较，迭代扫描语义不变）；range = None 时与 [`Self::knn`] 同
    /// 语义。
    pub(crate) async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            query_vec.len() == self.dims,
            "query vector dim {} != configured dims {} (dims fixed at connect)",
            query_vec.len(),
            self.dims
        );
        if k == 0 || filter.statuses.is_empty() {
            return Ok(Vec::new()); // 空状态集 = 无可见行（conflict/archived 归一）
        }
        // scope 段可带尾星前缀——前缀段换
        // `substr(m.scope, 1, $n::int) = $m::text`（字符窗 + 等值，与列表
        // SQL/SQLite 版同口径）；纯星经 ScopeSel::parse 拒绝（Invalid 上抛）。
        // type IN（占位符数随列表）/ scope 段列表 OR 括号
        // 组合——字段内 OR、跨字段 AND、空列表 = 恒假子句（诚实 IN 空集）。
        let sels: Option<Vec<ScopeSel>> = match &filter.scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        // 动态 WHERE：$1 = 查询向量（text→vector），$2 = 状态集（text[]，
        // statuses 已保证非空），type/scope 按出现占位，LIMIT 收尾占位
        let mut sql = String::from(
            "SELECT v.memory_id, 1 - (v.embedding <=> $1::text::vector) AS score
             FROM memory_vectors v
             JOIN memories m ON m.id = v.memory_id
             WHERE m.status = ANY($2::text[])",
        );
        let mut idx = 3;
        let type_strs: Vec<String> = filter
            .type_
            .as_ref()
            .map(|ts| ts.iter().map(|t| t.as_str().to_string()).collect())
            .unwrap_or_default();
        match filter.type_.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(_) => {
                let phs: Vec<String> = type_strs
                    .iter()
                    .map(|_| {
                        let p = format!("${idx}::text");
                        idx += 1;
                        p
                    })
                    .collect();
                sql.push_str(&format!(" AND m.type IN ({})", phs.join(", ")));
            }
            None => {}
        }
        let mut scope_exact: Vec<String> = Vec::new();
        let mut scope_prefix: Vec<String> = Vec::new();
        let mut scope_win: Vec<i64> = Vec::new();
        match sels.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            frags.push(format!("m.scope = ${idx}"));
                            scope_exact.push(e.clone());
                            idx += 1;
                        }
                        ScopeSel::Prefix(pfx) => {
                            frags.push(format!("substr(m.scope, 1, ${idx}::int) = ${}", idx + 1));
                            scope_win.push(ScopeSel::prefix_window_chars(pfx));
                            scope_prefix.push(pfx.clone());
                            idx += 2;
                        }
                    }
                }
                sql.push_str(&format!(" AND ({})", frags.join(" OR ")));
            }
            None => {}
        }
        // 发生时间闭区间（缺值回落 `created_at`）下推（timestamptz 原生时刻
        // 比较；双界在场收成单句 BETWEEN——闭区间语义 = >= 下界 AND <= 上界，
        // 迭代扫描补给语义不变：被时间谓词滤掉的行不占 k 槽位）
        let (since_v, until_v) = match range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        match (&since_v, &until_v) {
            (Some(_), Some(_)) => {
                sql.push_str(&format!(
                    " AND {} BETWEEN ${} AND ${}",
                    crate::query_ir::OCCURRED_TIME_EXPR_M,
                    idx,
                    idx + 1
                ));
                idx += 2;
            }
            (Some(_), None) => {
                sql.push_str(&format!(
                    " AND {} >= ${idx}",
                    crate::query_ir::OCCURRED_TIME_EXPR_M
                ));
                idx += 1;
            }
            (None, Some(_)) => {
                sql.push_str(&format!(
                    " AND {} <= ${idx}",
                    crate::query_ir::OCCURRED_TIME_EXPR_M
                ));
                idx += 1;
            }
            (None, None) => {}
        }
        sql.push_str(&format!(
            " ORDER BY v.embedding <=> $1::text::vector LIMIT ${idx}"
        ));
        let mut q = sqlx::query(&sql).bind(vec_to_pg_text(query_vec)).bind(
            filter
                .statuses
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
        );
        for s in &type_strs {
            q = q.bind(s.clone());
        }
        // scope 段绑定值按占位分配序展开（Exact → 串；Prefix → 窗宽+前缀）
        {
            let mut exact_i = 0usize;
            let mut pref_i = 0usize;
            if let Some(segs) = &sels {
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(_) => {
                            q = q.bind(scope_exact[exact_i].clone());
                            exact_i += 1;
                        }
                        ScopeSel::Prefix(_) => {
                            q = q.bind(scope_win[pref_i]).bind(scope_prefix[pref_i].clone());
                            pref_i += 1;
                        }
                    }
                }
            }
        }
        if since_v.is_some() {
            q = q.bind(since_v);
        }
        if until_v.is_some() {
            q = q.bind(until_v);
        }
        q = q.bind(k as i64);
        // 同一事务内 SET LOCAL：迭代扫描只作用于本查询，提交即还原
        // （池化连接不残留会话级 GUC；占位符形态在扩展 .so 尚未加载的
        // 连接上同样合法——custom GUC 占位值在真参数注册时生效）
        let mut tx = self.pool.begin().await.context("knn tx begin")?;
        sqlx::query("SET LOCAL hnsw.iterative_scan = strict_order")
            .execute(&mut *tx)
            .await
            .context("set hnsw.iterative_scan")?;
        let rows = q.fetch_all(&mut *tx).await.context("knn query")?;
        tx.commit().await.context("knn tx commit")?;
        let mut out: Vec<(String, f32)> = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.try_get(0).context("knn decode memory_id")?;
            let score: f64 = r.try_get(1).context("knn decode score")?;
            let score = if score.is_nan() { 0.0 } else { score };
            out.push((id, score as f32));
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        Ok(out)
    }

    /// 段向量行 UPSERT：embedding 长度与 connect 固定 dims 不符明确
    /// 报错（建表 typmod 亦兜底）；vector 以 pgvector 文本形经
    /// `$2::text::vector` 绑定（免 pgvector-sqlx 特性依赖）。
    ///
    /// **占位段行**：transcripts 行缺席时先补最小占位行（machine/
    /// session_id NULL、content 空、at=now()、owner 走列缺省 'default'）
    /// ——本表 FK `REFERENCES transcripts(id)` 强制行在场（真实行在场
    /// 则 `ON CONFLICT DO NOTHING` 空转不覆写）；SQLite 侧同构补齐，
    /// 双后端等价。占位行随 [`PgStore::transcript_delete_vec`] 清理。
    pub(crate) async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            embedding.len() == self.dims,
            "embedding dim {} != configured dims {} (dims fixed at connect) \
             for transcript {transcript_id}",
            embedding.len(),
            self.dims
        );
        sqlx::query(
            "INSERT INTO transcripts (id, machine, session_id, content, at)
             VALUES ($1, NULL, NULL, '', now())
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(transcript_id)
        .execute(&self.pool)
        .await
        .context("insert placeholder transcript row")?;
        sqlx::query(
            "INSERT INTO transcript_vectors (transcript_id, embedding)
             VALUES ($1, $2::text::vector)
             ON CONFLICT (transcript_id) DO UPDATE
             SET embedding = excluded.embedding",
        )
        .bind(transcript_id)
        .bind(vec_to_pg_text(embedding))
        .execute(&self.pool)
        .await
        .context("upsert transcript vector")?;
        Ok(())
    }

    /// 段向量写入的生产形态（[`PgStore::transcript_upsert_vec`] 的活行
    /// 条件版）：单语句「段行在场且未清理才写」，不落占位行；不满足时
    /// 零行受影响 → `false`。
    pub(crate) async fn transcript_upsert_vec_live(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(
            embedding.len() == self.dims,
            "embedding dim {} != configured dims {} (dims fixed at connect) \
             for transcript {transcript_id}",
            embedding.len(),
            self.dims
        );
        let n = sqlx::query(
            "INSERT INTO transcript_vectors (transcript_id, embedding)
             SELECT $1, $2::text::vector
             WHERE EXISTS (
                 SELECT 1 FROM transcripts t WHERE t.id = $1 AND t.purged_at IS NULL
             )
             ON CONFLICT (transcript_id) DO UPDATE
             SET embedding = excluded.embedding",
        )
        .bind(transcript_id)
        .bind(vec_to_pg_text(embedding))
        .execute(&self.pool)
        .await
        .context("upsert transcript vector (live rows only)")?;
        Ok(n.rows_affected() > 0)
    }

    /// 批量删段向量行（`ids` 空集不触库，`= ANY($1)` 文本数组）；顺带
    /// 清理仍为占位形态的段行（machine/session_id NULL——真实段行不动，
    /// 占位行的生命周期封闭在 upsert/delete 对内；FK CASCADE 只在段行
    /// 物理删时连带，此处主动双删保持与 SQLite 侧同序同义）。
    pub(crate) async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let ids = ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        sqlx::query("DELETE FROM transcript_vectors WHERE transcript_id = ANY($1)")
            .bind(&ids)
            .execute(&self.pool)
            .await
            .context("delete transcript vectors")?;
        sqlx::query(
            "DELETE FROM transcripts \
             WHERE id = ANY($1) AND machine IS NULL AND session_id IS NULL",
        )
        .bind(&ids)
        .execute(&self.pool)
        .await
        .context("delete placeholder transcript rows")?;
        Ok(())
    }

    /// transcripts 段 KNN 余弦近邻：`ORDER BY embedding <=> $1
    /// LIMIT k` 下推 + `owner`/`at` 闭区间经 join transcripts 过滤（join
    /// 键 `t.id = v.transcript_id`，timestamptz 原生比较——事件
    /// 时间取 `TranscriptRecord.at`）+ 事务内 `SET LOCAL
    /// hnsw.iterative_scan = strict_order`（被过滤段不占 k 槽位，
    /// [`PgStore::knn_ranged`] 同教义）。占位段行（machine/session_id
    /// NULL）无 owner/at 元数据 → 跳过两谓词；FK 保证段行恒在场（无
    /// sqlite 侧孤儿形态）。零向量距离 NaN → score 记 0.0；返回按
    /// (score desc, id asc) 重排（与 SQLite 侧逐条一致）。
    pub(crate) async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            qvec.len() == self.dims,
            "query vector dim {} != configured dims {} (dims fixed at connect)",
            qvec.len(),
            self.dims
        );
        if k == 0 {
            return Ok(Vec::new());
        }
        // 动态 WHERE：$1 = 查询向量（text→vector），$2 = owner；at 区间
        // 按出现占位（双界在场收成单句 BETWEEN——闭区间语义 = >= 下界
        // AND <= 上界，迭代扫描补给语义不变），LIMIT 收尾占位。
        let mut sql = String::from(
            "SELECT v.transcript_id, 1 - (v.embedding <=> $1::text::vector) AS score
             FROM transcript_vectors v
             JOIN transcripts t ON t.id = v.transcript_id
             WHERE (t.machine IS NULL AND t.session_id IS NULL)
                OR (t.owner = $2 AND t.purged_at IS NULL",
        );
        let (since_v, until_v) = match range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        let mut idx = 3;
        match (&since_v, &until_v) {
            (Some(_), Some(_)) => {
                sql.push_str(&format!(" AND t.at BETWEEN ${idx} AND ${}", idx + 1));
                idx += 2;
            }
            (Some(_), None) => {
                sql.push_str(&format!(" AND t.at >= ${idx}"));
                idx += 1;
            }
            (None, Some(_)) => {
                sql.push_str(&format!(" AND t.at <= ${idx}"));
                idx += 1;
            }
            (None, None) => {}
        }
        sql.push_str(&format!(
            ") ORDER BY v.embedding <=> $1::text::vector LIMIT ${idx}"
        ));
        let mut q = sqlx::query(&sql)
            .bind(vec_to_pg_text(qvec))
            .bind(owner.to_string());
        if since_v.is_some() {
            q = q.bind(since_v);
        }
        if until_v.is_some() {
            q = q.bind(until_v);
        }
        q = q.bind(k as i64);
        // 同一事务内 SET LOCAL：迭代扫描只作用于本查询，提交即还原
        // （knn_ranged 同款）
        let mut tx = self.pool.begin().await.context("transcript knn tx begin")?;
        sqlx::query("SET LOCAL hnsw.iterative_scan = strict_order")
            .execute(&mut *tx)
            .await
            .context("set hnsw.iterative_scan (transcript knn)")?;
        let rows = q
            .fetch_all(&mut *tx)
            .await
            .context("transcript knn query")?;
        tx.commit().await.context("transcript knn tx commit")?;
        let mut out: Vec<(String, f32)> = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.try_get(0).context("transcript knn decode id")?;
            let score: f64 = r.try_get(1).context("transcript knn decode score")?;
            let score = if score.is_nan() { 0.0 } else { score };
            out.push((id, score as f32));
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        Ok(out)
    }

    /// 段引擎内置 BM25（pg_search 模式；tantivy 逃生舱 `None`
    /// 回落门面 [`crate::index::TranscriptIndexer`]）：`content ||| $1`
    /// **预分词数组**（OR 语义，[`crate::backend::tokenize_transcript_query`]
    /// 产物——trait 口收原始查询串，token 化在后端侧经共享 jieba 单源
    /// 完成，规避 pg_search jieba 空格 token 污染）+
    /// `pdb.score(id)` 排序下推（`(score DESC, id ASC)` tiebreak 由 Rust
    /// 侧稳定排序承担，[`PgStore::bm25_search`] 同款）。
    ///
    /// **守卫**（与 [`crate::index::TranscriptIndexer::indexable`]
    /// 同一语义的 SQL 形态）：`untrusted = FALSE`（不可信段不进召回）+
    /// `session_id !~ '-p[0-9]{3}(-|$)'`（docs 键域排除——PDF 分块键
    /// `-p` + 恰三位数字，与 Rust 侧同义；占位段行 session_id
    /// NULL → 谓词 NULL 即排除，且 content 为空本就无命中；tombstone 行
    /// content 已置空同构不命中）。空 token / 零窗 → `Some(空)`（0 命中
    /// 短路，与 memories 通道同口径）。写路径零改动（v24 索引随
    /// INSERT 即时可见）。
    pub(crate) async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        if self.bm25 != Bm25Backend::PgSearch {
            return None; // tantivy 逃生舱：回落门面本地段索引
        }
        let tokens = crate::backend::tokenize_transcript_query(q);
        if tokens.is_empty() || limit == 0 {
            return Some(Ok(Vec::new()));
        }
        let rows = sqlx::query(
            "SELECT id, pdb.score(id) AS score FROM transcripts
             WHERE content ||| $1::text[]
               AND owner = $2
               AND untrusted = FALSE
               AND session_id !~ '-p[0-9]{3}(-|$)'
             ORDER BY pdb.score(id) DESC
             LIMIT $3",
        )
        .bind(tokens)
        .bind(owner.to_string())
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("transcript bm25 search (pg_search)");
        let rows = match rows {
            Ok(r) => r,
            Err(e) => return Some(Err(e)),
        };
        let hits = rows
            .iter()
            .map(|r| {
                Ok::<_, anyhow::Error>((
                    r.try_get::<String, _>(0)
                        .context("transcript bm25 decode id")?,
                    r.try_get::<f32, _>(1)
                        .context("transcript bm25 decode score")?,
                ))
            })
            .collect::<anyhow::Result<Vec<_>>>();
        let mut hits = match hits {
            Ok(h) => h,
            Err(e) => return Some(Err(e)),
        };
        // 确定性 tiebreak（score DESC, id ASC）：score-only ORDER BY 走
        // TopKScanExecState，同分行的库内序不定——稳定排序补齐次序键
        hits.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        Some(Ok(hits))
    }

    /// pg_search 模式承担 BM25；tantivy 逃生舱
    /// 回落门面本地索引（false）。
    pub(crate) fn bm25_native(&self) -> bool {
        self.bm25 == Bm25Backend::PgSearch
    }

    /// 引擎内置 BM25（实证定型的查询形状）：
    /// `title/body ||| $1::text[]`（**预分词数组**，OR 语义——底层
    /// match_array conjunction_mode:false；查询串直传会因 pg_search
    /// jieba 把空格本身作为 token 污染命中集）+ `pdb.score(id)` 排序
    /// 下推（TopKScanExecState；两列下推 0.27.0 不支持——确定性
    /// tiebreak `(score DESC, id ASC)` 由 Rust 侧稳定排序承担）。
    ///
    /// MemFilter 谓词与既有列表/knn 下推同款：status `= ANY`（复用
    /// [`MemFilter::knn_filter`] 可见状态集归一——conflict/archived 空
    /// 集 → 0 命中）、scope 精确等值 / 尾星前缀 `substr(scope,1,n)=p`
    /// （不用 LIKE）、type 等值、发生时间闭区间（缺值回落 `created_at`）
    /// （timestamptz 原生时刻比较，since_dt 的 µs ceil 口径照旧）。
    /// 行级 ACL 与 knn 路径同款拼法——**不下推进本 SQL**（knn 亦无）：
    /// 融合后由门面内存可见谓词收口。tantivy 逃生舱返回
    /// `Ok(None)`（门面回落）。写路径零改动：INSERT/UPDATE/DELETE 后
    /// 索引即时可见（容器实证）。
    pub(crate) async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<SearchHit>>> {
        if self.bm25 != Bm25Backend::PgSearch {
            return Ok(None); // tantivy 逃生舱：回落门面本地索引
        }
        // 空 token 数组 / 空窗 = 0 命中（与 tantivy 空查询语义对齐——既有
        // 行为短路；cap 由调用侧 over-fetch 窗传入，恒 ≥1，防御性同判）
        if query_tokens.is_empty() || cap == 0 {
            return Ok(Some(Vec::new()));
        }
        // MemFilter → 可见状态集（复用 KnnFilter 转换）：conflict/archived
        // 归一为空集 = 无可见行
        let knn_filter = filter.knn_filter();
        if knn_filter.statuses.is_empty() {
            return Ok(Some(Vec::new()));
        }
        // scope 段逐段归一（尾星语法——任一段纯星 → Invalid 上抛，与
        // tantivy/knn 同 400 语义；列表化）
        let sels: Option<Vec<ScopeSel>> = match &filter.scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        // 动态 WHERE（knn_ranged 同款拼法）：$1 = token 数组（text[]），
        // $2 = 可见状态集（text[]，已保证非空），type/scope/时间按出现占位；
        // body 列随取（snippet 兜底——pg_search 无 tantivy 式高亮，正文前
        // 100 字纯文本与向量路命中 snippet 兜底同源）。
        // type IN（占位符数随列表）/ scope 段列表 OR 括号
        // 组合——字段内 OR、跨字段 AND、空列表 = 恒假子句（诚实 IN 空集）
        let mut sql = String::from(
            "SELECT id, body, pdb.score(id) AS score FROM memories
             WHERE (title ||| $1::text[] OR body ||| $1::text[])
               AND status = ANY($2::text[])",
        );
        let mut idx = 3;
        let type_strs: Vec<String> = filter
            .type_
            .as_ref()
            .map(|ts| ts.iter().map(|t| t.as_str().to_string()).collect())
            .unwrap_or_default();
        match filter.type_.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(_) => {
                let phs: Vec<String> = type_strs
                    .iter()
                    .map(|_| {
                        let p = format!("${idx}::text");
                        idx += 1;
                        p
                    })
                    .collect();
                sql.push_str(&format!(" AND type IN ({})", phs.join(", ")));
            }
            None => {}
        }
        let mut scope_exact: Vec<String> = Vec::new();
        let mut scope_prefix: Vec<String> = Vec::new();
        let mut scope_win: Vec<i64> = Vec::new();
        match sels.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            frags.push(format!("scope = ${idx}"));
                            scope_exact.push(e.clone());
                            idx += 1;
                        }
                        ScopeSel::Prefix(pfx) => {
                            frags.push(format!("substr(scope, 1, ${idx}::int) = ${}", idx + 1));
                            scope_win.push(ScopeSel::prefix_window_chars(pfx));
                            scope_prefix.push(pfx.clone());
                            idx += 2;
                        }
                    }
                }
                sql.push_str(&format!(" AND ({})", frags.join(" OR ")));
            }
            None => {}
        }
        // 发生时间闭区间（缺值回落 `created_at`；TimeRange 归一形态 → timestamptz 原生时刻
        // 比较；双界在场收成单句 BETWEEN——语义 = >= 下界 AND <= 上界）
        let (since_v, until_v) = match filter.time.as_ref().filter(|t| !t.is_empty()) {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        match (&since_v, &until_v) {
            (Some(_), Some(_)) => {
                sql.push_str(&format!(
                    " AND {} BETWEEN ${} AND ${}",
                    crate::query_ir::OCCURRED_TIME_EXPR,
                    idx,
                    idx + 1
                ));
                idx += 2;
            }
            (Some(_), None) => {
                sql.push_str(&format!(
                    " AND {} >= ${idx}",
                    crate::query_ir::OCCURRED_TIME_EXPR
                ));
                idx += 1;
            }
            (None, Some(_)) => {
                sql.push_str(&format!(
                    " AND {} <= ${idx}",
                    crate::query_ir::OCCURRED_TIME_EXPR
                ));
                idx += 1;
            }
            (None, None) => {}
        }
        // ORDER BY 只排 score（TopK 下推；两列 0.27.0 不支持——tiebreak
        // Rust 侧），LIMIT 收尾占位
        sql.push_str(" ORDER BY pdb.score(id) DESC");
        sql.push_str(&format!(" LIMIT ${idx}"));
        let mut q = sqlx::query(&sql).bind(query_tokens.to_vec()).bind(
            knn_filter
                .statuses
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
        );
        for s in &type_strs {
            q = q.bind(s.clone());
        }
        // scope 段绑定值按占位分配序展开（Exact → 串；Prefix → 窗宽+前缀）
        {
            let mut exact_i = 0usize;
            let mut pref_i = 0usize;
            if let Some(segs) = &sels {
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(_) => {
                            q = q.bind(scope_exact[exact_i].clone());
                            exact_i += 1;
                        }
                        ScopeSel::Prefix(_) => {
                            q = q.bind(scope_win[pref_i]).bind(scope_prefix[pref_i].clone());
                            pref_i += 1;
                        }
                    }
                }
            }
        }
        if since_v.is_some() {
            q = q.bind(since_v);
        }
        if until_v.is_some() {
            q = q.bind(until_v);
        }
        q = q.bind(cap as i64);
        let rows = q
            .fetch_all(&self.pool)
            .await
            .context("bm25 search (pg_search)")?;
        let mut hits: Vec<SearchHit> = rows
            .iter()
            .map(|r| {
                Ok(SearchHit {
                    id: r.try_get::<String, _>(0).context("bm25 decode id")?,
                    snippet: crate::backend::excerpt_plain(
                        &r.try_get::<String, _>(1).context("bm25 decode body")?,
                    ),
                    score: r.try_get::<f32, _>(2).context("bm25 decode score")?,
                    explain: None,
                    // 引擎内置轨 SELECT 不带 sources——门面检索路
                    // 回填收口（与 tantivy 轨同口径，两轨行为等价）
                    sources: Vec::new(),
                })
            })
            .collect::<anyhow::Result<_>>()?;
        // 确定性 tiebreak（score DESC, id ASC）：score-only ORDER BY 走
        // TopKScanExecState，同分行的库内序不定——稳定排序补齐次序键
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(Some(hits))
    }
}

/// f32 切片 → pgvector 文本形 `'[0.1,0.2]'`。
fn vec_to_pg_text(vec: &[f32]) -> String {
    let mut s = String::with_capacity(vec.len() * 8 + 2);
    s.push('[');
    for (i, f) in vec.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&f.to_string());
    }
    s.push(']');
    s
}

/// pgvector 文本形 → f32 切片（坏文本返回 None，调用方跳行）。
fn parse_vec_text(s: &str) -> Option<Vec<f32>> {
    let t = s.trim().strip_prefix('[')?.strip_suffix(']')?;
    t.split(',').map(|p| p.trim().parse::<f32>().ok()).collect()
}
