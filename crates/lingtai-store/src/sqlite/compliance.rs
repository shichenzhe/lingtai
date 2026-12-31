//! compliance（保留期/导出/抹除）域 DAO（sqlite 侧真体）。镜像：`pg/compliance.rs`
use super::memories::MEMORY_COLS;
use super::memories::row_to_memory;
use super::transcripts::row_to_transcript;
use super::*;

impl SqliteStore {
    /// 保留期候选谓词（两档豁免内嵌，
    /// [`SqliteStore::purge_expired_transcripts_ids`] 与
    /// [`SqliteStore::count_expired_transcripts`] 共用单点）：
    /// - `purged_at IS NULL`：tombstone 行不再入候选（幂等）；
    /// - `at < ?cutoff`：保留期外（cutoff 归一 Z 纳秒串字典序直比）；
    /// - **dream 水位豁免**：`id <= COALESCE((SELECT value
    ///   FROM dream_state WHERE key='enc:o:'||owner), '')`——行 id 超
    ///   该 owner 行水位（或无水位 → COALESCE 空串，非空 ULID 恒 `>`
    ///   空串 → 谓词 false）即未提炼不清理；
    /// - **被引用豁免**：NOT EXISTS active 记忆的 sources 元素是
    ///   `lt:t:` 指针，**双形态**：①旧行 id 指针（元素含行 id——26 位
    ///   ULID 与内容寻址 16 位 hex 域不同不误收）②内容寻址指针
    ///   `lt:t:<machine>:<session_id>:<hash>`（元素含
    ///   `:<session_id>:`——session 前有 machine 层不可前缀锚定；双冒号
    ///   天然防 session 前缀包含误配〔`:conv-w01` 不会命中
    ///   `:conv-w012:`〕。同 session 多段共享豁免 = 粒度变粗，保守
    ///   安全侧）。非 active 引用不豁免。元素级 + `instr` 精确子串——
    ///   不用整列 LIKE（会跨相邻元素边界匹配，且 SQLite LIKE 对 ASCII
    ///   大小写不敏感、把 session_id 里的 `_` 当通配，两条都是保留期
    ///   绕过面）；与 PG `retention_candidates_where` 逐断言等价。
    /// - **属主绑定**：引用行须落在转录属主自己的库——`m.scope` 是 `personal:<user>` 或其
    ///   三段子 scope（`substr` 等值判前缀、不走 LIKE），user = 信任态 owner 落 `personal:<default_user>`
    ///   （`?{owner_bind}` / `?{owner_bind+1}`；`owner_bind` = 信任态 owner 的参数序号，purge 4 / count 2）。
    fn retention_candidates(owner_bind: usize) -> String {
        format!(
            "
            SELECT t.id FROM transcripts t
            WHERE t.purged_at IS NULL AND t.at < ?1
              AND t.id <= COALESCE(
                (SELECT s.value FROM dream_state s WHERE s.key = 'enc:o:' || t.owner),
                '')
              AND NOT EXISTS (
                SELECT 1 FROM memories m
                WHERE m.status = 'active'
                  AND substr(m.scope, 1, 9) = 'personal:'
                  AND (substr(m.scope, 10) = CASE WHEN t.owner = ?{0} THEN ?{1} ELSE t.owner END
                       OR substr(m.scope, 10, length(CASE WHEN t.owner = ?{0} THEN ?{1} ELSE t.owner END) + 1)
                          = CASE WHEN t.owner = ?{0} THEN ?{1} ELSE t.owner END || ':')
                  AND EXISTS (
                    SELECT 1 FROM json_each(m.sources) je
                    WHERE substr(je.value, 1, 5) = 'lt:t:'
                      AND (instr(je.value, t.id) > 0
                           OR instr(je.value, ':' || t.session_id || ':') > 0)
                  )
              )",
            owner_bind,
            owner_bind + 1
        )
    }

    /// trait [`StoreBackend::purge_expired_transcripts_ids`] 的
    /// SQLite 实现：单语句 `UPDATE ... RETURNING id`（SQLite 3.35+；谓词/
    /// 序/批次见 [`Self::retention_candidates`]），保留清理联动按返回
    /// id 集同步清段向量/段索引文档（[`crate::Lingtai::deindex_transcript`]）。
    /// 返回顺序不保证（IN 子查询序不外溢），消费方按集语义使用；幂等重跑
    /// 恒空集。
    pub(crate) fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "UPDATE transcripts SET content = '', purged_at = ?2
                 WHERE id IN ({} ORDER BY t.at ASC, t.id ASC LIMIT ?3)
                 RETURNING id",
            Self::retention_candidates(4)
        ))?;
        let ids = stmt
            .query_map(
                params![
                    cutoff,
                    now_rfc3339,
                    batch,
                    lingtai_types::DEFAULT_OWNER,
                    default_user
                ],
                |r| r.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("purge expired transcripts (ids 形态 RETURNING 行回读)")?;
        Ok(ids)
    }

    /// 首轮存量预警计数：同候选谓词 COUNT（无 LIMIT——
    /// 预警报全量而非首批）。
    pub(crate) fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn
            .query_row(
                &format!("SELECT count(*) FROM ({})", Self::retention_candidates(2)),
                params![cutoff, lingtai_types::DEFAULT_OWNER, default_user],
                |r| r.get(0),
            )
            .context("count expired transcripts")?;
        u64::try_from(n).context("count 溢出")
    }

    /// trait [`StoreBackend::tombstone_transcript_sessions`]
    /// 的 SQLite 实现：按 `(owner, machine, session_id)` 逐键 UPDATE
    /// （docs 孤儿清理是单文件数行的小批量面，非批量保留清理——
    /// 免 IN 占位符拼装）；`purged_at IS NULL` 门 = 幂等（已 tombstone 行
    /// 不重写、`purged_at` 值稳定）。行不存在（清理先于任何成功摄取的
    /// 竞态）= 不产出 id，非错误。
    pub(crate) fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.inner.conn.lock().unwrap();
        let mut ids = Vec::new();
        for sid in session_ids {
            let id: Option<String> = conn
                .query_row(
                    "UPDATE transcripts SET content = '', purged_at = ?4
                     WHERE owner = ?1 AND machine = ?2 AND session_id = ?3
                       AND purged_at IS NULL
                     RETURNING id",
                    params![owner, machine, sid, now_rfc3339],
                    |r| r.get(0),
                )
                .optional()
                .context("tombstone transcript sessions")?;
            ids.extend(id);
        }
        Ok(ids)
    }

    /// per-user 导出投影（trait 文档同语义）：memories =
    /// `personal:<username>` **全 status**（不加 status 过滤）；transcripts
    /// = owner 等值。判主谓词与可见性 personal 通道同式（substr 字节
    /// 序等值——根前缀等值 + 后随分隔符 `:` 单字符：三段子
    /// scope 归首段 owner，`personal:u1` 不误收 `personal:u11`）——**不走
    /// LIKE**：根白名单 `_` 合法（单字符通配过匹配）且 SQLite LIKE 对
    /// ASCII 大小写不敏感（`personal:U1` 会被前缀误收），substr 等值下
    /// 两坑整体不适用（同裁定面）。全程参数化无
    /// 注入面。排序取既有列表确定性序（`modified_at DESC, id ASC` /
    /// `at DESC, id ASC`），导出可复现。
    pub(crate) fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        let personal = format!("personal:{username}");
        let conn = self.inner.conn.lock().unwrap();
        // 判主谓词走 [`Self::PERSONAL_PRED`] 单点（purge 侧同常量复用
        // ——消除双份物理拷贝的漂移面）
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE {}
             ORDER BY modified_at DESC, id ASC",
            Self::PERSONAL_PRED
        ))?;
        let memories = stmt
            .query_map(params![personal], row_to_memory)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = conn.prepare(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = ?1
             ORDER BY at DESC, id ASC",
        )?;
        let transcripts = stmt
            .query_map(params![username], row_to_transcript)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ExportBundle {
            memories,
            transcripts,
        })
    }

    /// `personal:<u>` 判主谓词（
    /// [`SqliteStore::export_user_data`] 与 T2 [`SqliteStore::purge_user_data`]
    /// **共用本常量单点**（消除双份物理拷贝漂移面）：
    /// 两段精确 ∪ 冒号后继子树——substr 字节序等值不走 LIKE，
    /// `personal:u1` 不误收 `personal:u11`；三段子 scope 归首段
    /// owner）。`?1` 绑 `personal:<username>` 全形；多表复用（memories
    /// 子查询/直删、entities、entity_relations）。
    const PERSONAL_PRED: &str = "(scope = ?1
        OR (substr(scope, 1, length(?1)) = ?1
            AND substr(scope, length(?1) + 1, 1) = ':'))";

    /// per-user 分层抹除（trait 文档同语义）：
    /// 同锁单事务（[`SqliteStore::delete_user_cascade_guard_last_admin`]
    /// 先例）依共享表序 [`crate::purge_ir::PURGE_TABLES_ORDER`]（FK 依赖
    /// 序单源，循环生成 DELETE——语句文本单源
    /// [`crate::purge_ir::purge_delete_sql`]）物理删 personal 子树
    /// （memory_versions → mem_vec → memory_edges → memories → 图谱两
    /// 表）+ `Full` 档 transcripts/handoffs + events/幸存版本链匿名化
    /// + tombstone。要点：
    ///
    /// - 子表用 `IN (SELECT … WHERE 判主谓词)` 子查询形态——免物化 id 集
    ///   也免 SQLITE_MAX_VARIABLE_NUMBER（999）动态占位上限；mem_vec 是
    ///   vec0 虚拟表，IN 子查询不在其约束下推保证域内，逐 id 等值删
    ///   （upsert 的 UPDATE 同形态），id 集先物化。
    /// - events 匿名化 UPDATE 单语句 CASE 形态：WHERE 两析取支（actor
    ///   等值 / 白名单 kind + payload.username 等值）各自保证至少一列
    ///   实际改值（purged ≠ 原值），故受影响行数 = **实际改写行数**，
    ///   幂等重跑两支零命中、计数恒 0——WHERE 刻意不含「actor 已是
    ///   purged 形态」支（含之会把已改写行再计一遍，破坏幂等计数）。
    ///   `json_valid`/`json_type` 守卫：payload 非 JSON/非对象/无该键
    ///   跳过（events.payload 由 append_event 恒写合法 JSON，守卫为
    ///   防御面）；SQLite AND 链短路求值，json_extract 不会在非法
    ///   JSON 上被调起。
    /// - tombstone 在同事务末落（[`EVENT_USER_PURGED`]），payload 十一键
    ///   counts 与返回值同源。
    /// - 缓存/游标族随 owner 清（终审小修 I-1/M-1，**两档均清**、行数不
    ///   计入 counts——tombstone 十一键保持 spec 冻结形态）：gen_cache 的
    ///   `l0:o=<u>:` 前缀族（L0 摘要 = LLM 派生个人内容）+ dream_state
    ///   per-owner 键（`enc:o:<u>` 精确 ∪ `:t:` 会话子键前缀 / `pf:o:<u>`
    ///   / `lk:o:<u>`（存量）/ `ent:o:<u>` 精确）；非 per-owner 族与 owner 迁移前
    ///   遗留键不清（步内注释全列）。
    pub(crate) fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        let human_actor = format!("human:{username}");
        let purged = purged_actor(username);
        let personal = format!("personal:{username}");
        let cnt = |n: usize| -> anyhow::Result<u64> {
            u64::try_from(n).context("purge 行数计数溢出")
        };
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // 记忆子树段（两档恒删、行数计入 counts）——显式 DELETE 表序/语句
        // 文本单源 purge_ir，依 [`PURGE_TABLES_ORDER`] 循环生成
        let mut versions = 0usize;
        let mut vectors = 0usize;
        let mut edges = 0usize;
        let mut memories = 0usize;
        let mut entity_aliases = 0usize;
        let mut entity_relations = 0usize;
        let mut entities = 0usize;
        for table in &PURGE_TABLES_ORDER[..PURGE_FULL_START] {
            match *table {
                // ① memory_versions（FK 子行先行——NO ACTION 外键下先删
                //    memories 会被拒；version 行随记忆集整链清）
                "memory_versions" => {
                    versions = tx
                        .execute(
                            &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                            params![personal],
                        )
                        .context("purge: delete memory_versions")?;
                }
                // ② 向量：mem_vec（vec0 虚拟表）逐 id 等值删——IN 子查询
                //    不在其约束下推保证域内（upsert 的 UPDATE 同形态），
                //    id 集同判主先物化；引擎局部形态，不走向量表名规范槽
                "memory_vectors" => {
                    let ids: Vec<String> = {
                        let mut stmt = tx.prepare(&format!(
                            "SELECT id FROM memories WHERE {}",
                            Self::PERSONAL_PRED
                        ))?;
                        stmt.query_map(params![personal], |r| r.get::<_, String>(0))?
                            .collect::<rusqlite::Result<Vec<_>>>()
                            .context("purge: 定位 personal 记忆 id 集")?
                    };
                    for id in &ids {
                        vectors += tx
                            .execute("DELETE FROM mem_vec WHERE memory_id = ?1", params![id])
                            .context("purge: delete vectors (mem_vec)")?;
                    }
                }
                // ③ 边：触达个人记忆集即删（触达单点删除的集形式——
                //    src/dst 任一端命中；两集内互连边只删一次）
                "memory_edges" => {
                    edges = tx
                        .execute(
                            &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                            params![personal],
                        )
                        .context("purge: delete touching edges")?;
                }
                // ④ memories（判主直删——全 status 无过滤）
                "memories" => {
                    memories = tx
                        .execute(
                            &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                            params![personal],
                        )
                        .context("purge: delete memories")?;
                }
                // ⑤ 图谱：别名→关系→实体（引用方先行：entity_aliases 对
                //    entities(id) 有 FK 无 CASCADE——不清别名会卡死
                //    entities 的 DELETE 使整个抹除事务失败
                //    根因修复）；判主同谓词（子树同删），共享 scope 不动
                //    （共享 scope 不动）
                "entity_aliases" => {
                    entity_aliases = tx
                        .execute(
                            &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                            params![personal],
                        )
                        .context("purge: delete entity_aliases")?;
                }
                "entity_relations" => {
                    entity_relations = tx
                        .execute(
                            &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                            params![personal],
                        )
                        .context("purge: delete entity_relations")?;
                }
                "entities" => {
                    entities = tx
                        .execute(
                            &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                            params![personal],
                        )
                        .context("purge: delete entities")?;
                }
                _ => unreachable!("PURGE_TABLES_ORDER 记忆子树段含未实现表：{table}"),
            }
        }
        // ⑥ Full 档增量段：transcripts（owner 等值）+ handoffs（from/to
        //    双向归属全清）；Memories 档整段跳过。
        //    先置空幸存交接单对被抹除父单的引用（parent 是
        //    审计元数据，置空属悬空容忍家族——他人交接单不受 purge 牵连
        //    被 FK 卡死）；置空不计入 handoffs 计数（只计 DELETE 行数）。
        let (transcripts, handoffs) = match scope {
            PurgeScope::Memories => (0usize, 0usize),
            PurgeScope::Full => {
                let mut transcripts = 0usize;
                let mut handoffs = 0usize;
                for table in &PURGE_TABLES_ORDER[PURGE_FULL_START..PURGE_OWNER_START] {
                    match *table {
                        "transcripts" => {
                            transcripts = tx
                                .execute(
                                    &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                                    params![username],
                                )
                                .context("purge: delete transcripts (full)")?;
                        }
                        "handoffs" => {
                            tx.execute(
                                "UPDATE handoffs SET parent_handoff_id = NULL
                     WHERE parent_handoff_id IN (
                       SELECT id FROM handoffs WHERE from_user = ?1 OR to_user = ?1)",
                                params![username],
                            )
                            .context("purge: clear dangling parent handoff refs")?;
                            handoffs = tx
                                .execute(
                                    &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                                    params![username],
                                )
                                .context("purge: delete handoffs (full)")?;
                        }
                        _ => unreachable!("PURGE_TABLES_ORDER Full 档段含未实现表：{table}"),
                    }
                }
                (transcripts, handoffs)
            }
        };
        // ⑦ events 匿名化（两档恒做，幂等——单语句 CASE 形态见方法注）：
        //    白名单行 payload.username 改写、payload.ip 键删除（键不在时
        //    json_remove 原样返回）；操作者行（actor 列 = human:<u>）payload
        //    内嵌 $.actor（值谓词 = human:<u>）改哈希形态、$.reason（键存在
        //    且非 JSON null——json_extract 对两者同回 SQL NULL）改占位
        //    ?4（自由文本不可哈希，GitHub ghost 同型替换；两后端 ->>'/json_extract
        //    同「键存在且非 JSON null」口径）
        let kinds = PURGE_PAYLOAD_KINDS.join("', '");
        let events_anonymized = tx
            .execute(
                &format!(
                    "UPDATE events SET
                       actor = CASE WHEN actor = ?1 THEN ?2 ELSE actor END,
                       payload = CASE WHEN kind IN ('{kinds}')
                                          AND json_valid(payload)
                                          AND json_type(payload) = 'object'
                                          AND json_extract(payload, '$.username') = ?3
                                     THEN CASE WHEN json_extract(payload, '$.reason') IS NOT NULL
                                               THEN json_set(json_set(json_remove(payload, '$.ip'), '$.username', ?2), '$.reason', ?4)
                                               ELSE json_set(json_remove(payload, '$.ip'), '$.username', ?2) END
                                     WHEN actor = ?1
                                          AND json_valid(payload)
                                          AND json_type(payload) = 'object'
                                          AND (json_extract(payload, '$.actor') = ?1
                                               OR json_extract(payload, '$.reason') IS NOT NULL)
                                     THEN CASE
                                            WHEN json_extract(payload, '$.actor') = ?1
                                                 AND json_extract(payload, '$.reason') IS NOT NULL
                                              THEN json_set(json_set(payload, '$.actor', ?2), '$.reason', ?4)
                                            WHEN json_extract(payload, '$.actor') = ?1
                                              THEN json_set(payload, '$.actor', ?2)
                                            ELSE json_set(payload, '$.reason', ?4) END
                                     ELSE payload END
                     WHERE actor = ?1
                        OR (kind IN ('{kinds}')
                            AND json_valid(payload)
                            AND json_type(payload) = 'object'
                            AND json_extract(payload, '$.username') = ?3)"
                ),
                params![human_actor, purged, username, PURGE_REASON_PLACEHOLDER],
            )
            .context("purge: anonymize events")?;
        // ⑧ 幸存版本链匿名化：actor=human:<u> 且所属记忆在场（共享
        //    scope 未删）——同款 purged 形态；reason 列（操作者原文）非空
        //    才改占位（NULL 保 NULL）；已删版本①步清空、不重复计
        let surviving_versions_anonymized = tx
            .execute(
                "UPDATE memory_versions SET actor = ?2,
                        reason = CASE WHEN reason IS NOT NULL THEN ?3 ELSE reason END
                 WHERE actor = ?1
                   AND EXISTS (SELECT 1 FROM memories
                               WHERE memories.id = memory_versions.memory_id)",
                params![human_actor, purged, PURGE_REASON_PLACEHOLDER],
            )
            .context("purge: anonymize surviving versions")?;
        // ⑨⑩ owner 键缓存族段（终审小修 I-1/M-1，**两档均清**、行数不计
        //    入 counts——tombstone 十一键保持冻结形态）；substr 等值前缀
        //    谓词不走 LIKE——owner 含 %/_ 亦按字面
        for table in &PURGE_TABLES_ORDER[PURGE_OWNER_START..] {
            match *table {
                // gen_cache L0 摘要缓存：`l0:o=<u>:` 前缀族整清（载荷是
                // LLM 摘要派生个人内容，缓存未命中下次重算；`l0:o=u1:`
                // 不误收 `l0:o=u11:`）
                "gen_cache" => {
                    tx.execute(
                        &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                        params![format!("l0:o={username}")],
                    )
                    .context("purge: delete gen_cache l0 owner keys")?;
                }
                // dream_state per-owner 水位/游标键：enc:o:<u>（行水位
                // 精确 ∪ `:t:<m>:<s>` 会话哈希水位冒号边界前缀——encode
                // 只按 transcript owner 用户名运行，团队名无 enc 键，冒号
                // 臂只收本人会话子键）∪ pf:o:<u> / lk:o:<u> / ent:o:<u>
                // （profile / entity 两族现行、link 族存量（pass 已退役），
                // 均单键，精确等值——不加冒号臂：防名为 "team" 的用户
                // 前缀误收 pf:o:team:<name> 等团队命名空间键）。非 per-owner 族
                // 不清：历史遗留的 feedback_cursor / decay_cursor
                // 全局键、owner 迁移前遗留键
                // （encode_watermark / enc:t:<m>:<s> / pf:<u>——全局键
                // 迁移「留痕不动」）及 ug:/nm:/mj:/pv:/gv: 记忆 id 键族
                "dream_state" => {
                    tx.execute(
                        &purge_delete_sql(table, Self::PERSONAL_PRED, &SqliteDialect),
                        params![
                            format!("enc:o:{username}"),
                            format!("pf:o:{username}"),
                            format!("lk:o:{username}"),
                            format!("ent:o:{username}")
                        ],
                    )
                    .context("purge: delete dream_state owner keys")?;
                }
                _ => unreachable!("PURGE_TABLES_ORDER owner 键段含未实现表：{table}"),
            }
        }
        // ⑪ tombstone：同事务末落（提交即自证「抹除发生过」）
        let counts = PurgeCounts {
            memories: cnt(memories)?,
            versions: cnt(versions)?,
            vectors: cnt(vectors)?,
            edges: cnt(edges)?,
            entities: cnt(entities)?,
            entity_relations: cnt(entity_relations)?,
            entity_aliases: cnt(entity_aliases)?,
            transcripts: cnt(transcripts)?,
            handoffs: cnt(handoffs)?,
            events_anonymized: cnt(events_anonymized)?,
            surviving_versions_anonymized: cnt(surviving_versions_anonymized)?,
        };
        let tombstone = serde_json::json!({
            "scope": scope.as_str(),
            "counts": {
                "memories": counts.memories,
                "versions": counts.versions,
                "vectors": counts.vectors,
                "edges": counts.edges,
                "entities": counts.entities,
                "entity_relations": counts.entity_relations,
                "entity_aliases": counts.entity_aliases,
                "transcripts": counts.transcripts,
                "handoffs": counts.handoffs,
                "events_anonymized": counts.events_anonymized,
                "surviving_versions_anonymized": counts.surviving_versions_anonymized,
            },
            "username_purged": purged,
        });
        tx.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                monotonic_event_ulid(),
                EVENT_USER_PURGED,
                operator,
                tombstone.to_string(),
                now_rfc3339()
            ],
        )
        .context("purge: insert tombstone")?;
        tx.commit().context("commit purge user data")?;
        Ok(counts)
    }
}
