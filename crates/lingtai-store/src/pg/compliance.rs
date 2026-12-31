//! compliance 域 DAO（pg 侧真体）。镜像：`sqlite/compliance.rs`
use super::memories::{MEMORY_COLS, row_to_memory};
use super::transcripts::row_to_transcript;
use super::*;

/// purge 持事件写序锁超过这个时长（毫秒）升 warn——期间同实例的事件写入都在排队、没有超时。
const PURGE_LOCK_HOLD_WARN_MS: u64 = 5_000;

impl PgStore {
    /// trait
    /// [`StoreBackend::purge_expired_transcripts_ids`] 的 PG 实现：单语句
    /// `UPDATE ... RETURNING t.id`（候选谓词与 SQLite
    /// `retention_candidates` 同语义——两档豁免内嵌：dream 水位
    /// `enc:o:<owner>` COALESCE 空串即全豁免；active 记忆 sources 的
    /// `lt:t:` 指针双形态，sources 是 JSONB 须经
    /// `jsonb_array_elements_text` 元素级匹配——LIKE 直打列上无
    /// `jsonb ~~ text` 操作符）。cutoff/now 绑 TIMESTAMPTZ（列型）。
    /// 保留清理联动按返回 id 集同步清段向量/段索引文档（PG 段向量 FK
    /// CASCADE 在物理删时自愈，本形态服务 tombstone 化路径）。返回顺序
    /// 不保证，消费方按集语义使用；幂等重跑恒空集。
    pub(crate) async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<Vec<String>> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let cutoff_dt = chrono::DateTime::parse_from_rfc3339(&cutoff)
            .context("parse cutoff")?
            .with_timezone(&Utc);
        let now_dt = chrono::DateTime::parse_from_rfc3339(now_rfc3339)
            .context("parse now")?
            .with_timezone(&Utc);
        let rows = sqlx::query(&format!(
            "UPDATE transcripts SET content = '', purged_at = $2
             WHERE id IN (
               SELECT t.id FROM transcripts t
               WHERE {}
               ORDER BY t.at ASC, t.id ASC LIMIT $3
             )
             RETURNING id",
            retention_candidates_where(4),
        ))
        .bind(cutoff_dt)
        .bind(now_dt)
        .bind(i64::from(batch))
        .bind(lingtai_types::DEFAULT_OWNER)
        .bind(default_user)
        .fetch_all(&self.pool)
        .await
        .context("purge expired transcripts returning ids")?;
        rows.iter()
            .map(|r| r.try_get("id").context("decode purged transcript id"))
            .collect()
    }

    /// 首轮存量预警计数：同候选谓词 COUNT（无 LIMIT）。
    pub(crate) async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
        default_user: &str,
    ) -> anyhow::Result<u64> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let cutoff_dt = chrono::DateTime::parse_from_rfc3339(&cutoff)
            .context("parse cutoff")?
            .with_timezone(&Utc);
        let n: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM (
               SELECT t.id FROM transcripts t
               WHERE {}
             ) sub",
            retention_candidates_where(2),
        ))
        .bind(cutoff_dt)
        .bind(lingtai_types::DEFAULT_OWNER)
        .bind(default_user)
        .fetch_one(&self.pool)
        .await
        .context("count expired transcripts")?;
        u64::try_from(n).context("count 溢出")
    }

    /// trait
    /// [`StoreBackend::tombstone_transcript_sessions`] 的 PG 实现：与
    /// SQLite 版逐键 UPDATE 同语义（`purged_at IS NULL` 幂等门）；`now`
    /// /`purged_at` 绑 TIMESTAMPTZ（列型，同 purge 面）。
    pub(crate) async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        if session_ids.is_empty() {
            return Ok(Vec::new());
        }
        let now_dt = chrono::DateTime::parse_from_rfc3339(now_rfc3339)
            .context("parse now")?
            .with_timezone(&Utc);
        let mut ids = Vec::new();
        for sid in session_ids {
            let rows = sqlx::query(
                "UPDATE transcripts SET content = '', purged_at = $4
                 WHERE owner = $1 AND machine = $2 AND session_id = $3
                   AND purged_at IS NULL
                 RETURNING id",
            )
            .bind(owner)
            .bind(machine)
            .bind(sid)
            .bind(now_dt)
            .fetch_all(&self.pool)
            .await
            .context("tombstone transcript sessions")?;
            ids.extend(
                rows.iter()
                    .map(|r| r.try_get::<String, _>("id").context("decode tombstoned id")),
            );
        }
        ids.into_iter().collect()
    }

    /// per-user 导出投影（trait 文档同语义）：memories =
    /// `personal:<username>` **全 status**；transcripts = owner 等值。判主
    /// 谓词与 SQLite 版**逐字对齐**（personal 通道同式 substr 等值
    /// ——根前缀等值 + 后随分隔符 `:` 单字符，`personal:u1` 不误收
    /// `personal:u11`；不走 ILIKE——substr 等值逐字节精确，两后端谓词
    /// 文本同构，`length`/`substr` 均按字符与 SQLite 同口径）。排序同
    /// 既有列表确定性序；`at` 读回经 [`ts_str`] 归一成与 SQLite 同形的
    /// RFC3339 定长串（[`row_to_transcript`] 既有口径）。
    pub(crate) async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        let personal = format!("personal:{username}");
        // 判主谓词走 [`Self::PERSONAL_PRED`] 单点（purge 侧同常量复用
        // ——消除双份物理拷贝的漂移面）
        let memory_rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE {}
             ORDER BY modified_at DESC, id ASC",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .fetch_all(&self.pool)
        .await
        .context("export user memories")?;
        let memories = memory_rows
            .iter()
            .map(row_to_memory)
            .collect::<anyhow::Result<Vec<_>>>()?;
        let transcript_rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1::text
             ORDER BY at DESC, id ASC",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .context("export user transcripts")?;
        let transcripts = transcript_rows
            .iter()
            .map(row_to_transcript)
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(ExportBundle {
            memories,
            transcripts,
        })
    }

    /// per-user 分层抹除（trait 文档同语义）：
    /// 单事务（[`PgStore::delete_user_cascade_guard_last_admin`] 先例）依
    /// 共享表序 [`crate::purge_ir::PURGE_TABLES_ORDER`]（FK 依赖序单源，
    /// 循环生成 DELETE——语句文本单源
    /// [`crate::purge_ir::purge_delete_sql`]）物理删 personal 子树
    /// （memory_versions → memory_vectors → memory_edges →
    /// memories → 图谱两表）+ `Full` 档 transcripts/handoffs + events/
    /// 幸存版本链匿名化 + tombstone。要点：
    ///
    /// - 子表 `IN (SELECT …)` 子查询形态（PG 无占位数上限）；
    ///   memory_vectors 是普通表（FK REFERENCES memories——NO ACTION，
    ///   向量行先删否则 memories 删除被拒）。
    /// - events 匿名化 UPDATE 单语句 CASE 形态：WHERE 两析取支（actor
    ///   等值 / 白名单 kind + payload.username 等值）各自保证至少一列
    ///   实际改值，rows_affected = **实际改写行数**——幂等重跑两支零
    ///   命中、计数恒 0（WHERE 刻意不含「actor 已是 purged 形态」支，
    ///   含之会把已改写行再计一遍）。payload 是 JSONB（恒合法 JSON），
    ///   `jsonb_typeof = 'object'` 守卫非对象行（数组/标量 `->>` 得
    ///   NULL 不命中，实测无错路径）；改写用 `jsonb_set`（username 键
    ///   改写、ip 键删除，其余键原样）。
    /// - tombstone 同事务末落（[`EVENT_USER_PURGED`]），payload 十一键
    ///   counts 与返回值同源；事务经 [`Self::event_write_tx`] 取事件写序锁
    ///   （罩「ULID 生成 → 提交」整窗，等行锁有上限）。
    /// - 缓存/游标族随 owner 清（终审小修 I-1/M-1，**两档均清**、行数不
    ///   计入 counts——tombstone 十一键保持 spec 冻结形态）：gen_cache 的
    ///   `l0:o=<u>:` 前缀族（L0 摘要 = LLM 派生个人内容）+ dream_state
    ///   per-owner 键（`enc:o:<u>` 精确 ∪ `:t:` 会话子键前缀 / `pf:o:<u>`
    ///   / `lk:o:<u>`（存量）/ `ent:o:<u>` 精确）；非 per-owner 族与 owner 迁移前
    ///   遗留键不清（步内注释全列）。
    pub(crate) async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        // 事件写序锁域的事务入口：tombstone 在事务末尾生成 ULID，锁罩「生成 → 提交」整窗
        // （期间同实例的事件写入排队，读面不受影响）；被行锁挡过上限答错——管理员重试，
        // tombstone 与删除同成同败
        let (_wl, tx) = self.event_write_tx("purge user data").await?;
        // 持锁时长从入口返回起算（不含取锁等待与 begin / set_config 的毫秒级）：purge 攥着
        // 写序锁期间同实例的事件写入都在排队、没有超时——结束（成功或失败）留一行观测点
        let held_for = std::time::Instant::now();
        let out = self.purge_user_data_tx(tx, username, scope, operator).await;
        let held_ms = u64::try_from(held_for.elapsed().as_millis()).unwrap_or(u64::MAX);
        if held_ms > PURGE_LOCK_HOLD_WARN_MS {
            tracing::warn!(
                held_ms,
                scope = scope.as_str(),
                "purge 持事件写序锁超过 {PURGE_LOCK_HOLD_WARN_MS} 毫秒——期间同实例的事件写入都在排队"
            );
        } else {
            tracing::debug!(held_ms, scope = scope.as_str(), "purge 持事件写序锁结束");
        }
        out
    }

    /// [`Self::purge_user_data`] 的事务体：事务由调用方经写序锁域入口开好、guard 在调用方，
    /// 提交在本函数末尾；出错时事务随返回 drop 回滚（与 tombstone 同成同败）。
    async fn purge_user_data_tx(
        &self,
        mut tx: sqlx::Transaction<'static, sqlx::Postgres>,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        let human_actor = format!("human:{username}");
        let purged = purged_actor(username);
        let personal = format!("personal:{username}");
        let kinds: Vec<String> = PURGE_PAYLOAD_KINDS.iter().map(|s| s.to_string()).collect();
        // 记忆子树段（两档恒删、行数计入 counts）——显式 DELETE 表序/语句
        // 文本单源 purge_ir，依 [`PURGE_TABLES_ORDER`] 循环生成
        let mut versions = 0u64;
        let mut vectors = 0u64;
        let mut edges = 0u64;
        let mut memories = 0u64;
        let mut entity_aliases = 0u64;
        let mut entity_relations = 0u64;
        let mut entities = 0u64;
        for table in &PURGE_TABLES_ORDER[..PURGE_FULL_START] {
            match *table {
                // ① memory_versions（FK 子行先行——NO ACTION 外键下先删
                //    memories 会被拒；version 行随记忆集整链清）
                "memory_versions" => {
                    versions = sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(&personal)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete memory_versions")?
                    .rows_affected();
                }
                // ② 向量（普通表——IN 子查询即可；FK NO ACTION 要求先于
                //    memories；PG 无 SQLITE_MAX_VARIABLE_NUMBER 上限）
                "memory_vectors" => {
                    vectors = sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(&personal)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete memory_vectors")?
                    .rows_affected();
                }
                // ③ 边：触达个人记忆集即删（delete_edges_touching 的集形式）
                "memory_edges" => {
                    edges = sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(&personal)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete touching edges")?
                    .rows_affected();
                }
                // ④ memories（判主直删——全 status 无过滤）
                "memories" => {
                    memories = sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(&personal)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete memories")?
                    .rows_affected();
                }
                // ⑤ 图谱：别名→关系→实体（引用方先行：entity_aliases 对
                //    entities(id) 有 FK 无 CASCADE——不清别名会卡死
                //    entities 的 DELETE 使整个抹除事务失败
                //    根因修复）；判主同谓词（子树同删），共享 scope 不动
                //    （共享 scope 不动）
                "entity_aliases" => {
                    entity_aliases = sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(&personal)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete entity_aliases")?
                    .rows_affected();
                }
                "entity_relations" => {
                    entity_relations = sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(&personal)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete entity_relations")?
                    .rows_affected();
                }
                "entities" => {
                    entities = sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(&personal)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete entities")?
                    .rows_affected();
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
            PurgeScope::Memories => (0u64, 0u64),
            PurgeScope::Full => {
                let mut transcripts = 0u64;
                let mut handoffs = 0u64;
                for table in &PURGE_TABLES_ORDER[PURGE_FULL_START..PURGE_OWNER_START] {
                    match *table {
                        "transcripts" => {
                            transcripts = sqlx::query(&purge_delete_sql(
                                table,
                                Self::PERSONAL_PRED,
                                &crate::query_ir::PgDialect,
                            ))
                            .bind(username)
                            .execute(&mut *tx)
                            .await
                            .context("purge: delete transcripts (full)")?
                            .rows_affected();
                        }
                        "handoffs" => {
                            sqlx::query(
                                "UPDATE handoffs SET parent_handoff_id = NULL
                     WHERE parent_handoff_id IN (
                       SELECT id FROM handoffs WHERE from_user = $1::text OR to_user = $1::text)",
                            )
                            .bind(username)
                            .execute(&mut *tx)
                            .await
                            .context("purge: clear dangling parent handoff refs")?;
                            handoffs = sqlx::query(&purge_delete_sql(
                                table,
                                Self::PERSONAL_PRED,
                                &crate::query_ir::PgDialect,
                            ))
                            .bind(username)
                            .execute(&mut *tx)
                            .await
                            .context("purge: delete handoffs (full)")?
                            .rows_affected();
                        }
                        _ => unreachable!("PURGE_TABLES_ORDER Full 档段含未实现表：{table}"),
                    }
                }
                (transcripts, handoffs)
            }
        };
        // ⑦ events 匿名化（两档恒做，幂等——单语句 CASE 形态见方法注；
        //    白名单 kind 集 = ANY($4) 参数绑定，与 SQLite 版字面 IN 同集；
        //    payload.username 改写、payload.ip 键删除——`-` 对不存在的键原样返回）
        let events_anonymized = sqlx::query(
            "UPDATE events SET
               actor = CASE WHEN actor = $1::text THEN $2::text ELSE actor END,
               payload = CASE WHEN kind = ANY($4)
                                  AND jsonb_typeof(payload) = 'object'
                                  AND payload->>'username' = $3::text
                             THEN CASE WHEN payload->>'reason' IS NOT NULL
                                       THEN jsonb_set(jsonb_set(payload - 'ip', '{username}', to_jsonb($2::text)), '{reason}', to_jsonb($5::text))
                                       ELSE jsonb_set(payload - 'ip', '{username}', to_jsonb($2::text)) END
                             WHEN actor = $1::text
                                  AND jsonb_typeof(payload) = 'object'
                                  AND (payload->>'actor' = $1::text OR payload->>'reason' IS NOT NULL)
                             THEN CASE
                                    WHEN payload->>'actor' = $1::text AND payload->>'reason' IS NOT NULL
                                      THEN jsonb_set(jsonb_set(payload, '{actor}', to_jsonb($2::text)), '{reason}', to_jsonb($5::text))
                                    WHEN payload->>'actor' = $1::text
                                      THEN jsonb_set(payload, '{actor}', to_jsonb($2::text))
                                    ELSE jsonb_set(payload, '{reason}', to_jsonb($5::text)) END
                             ELSE payload END
             WHERE actor = $1::text
                OR (kind = ANY($4)
                    AND jsonb_typeof(payload) = 'object'
                    AND payload->>'username' = $3::text)",
        )
        .bind(&human_actor)
        .bind(&purged)
        .bind(username)
        .bind(&kinds)
        .bind(PURGE_REASON_PLACEHOLDER)
        .execute(&mut *tx)
        .await
        .context("purge: anonymize events")?
        .rows_affected();
        // ⑧ 幸存版本链匿名化：actor=human:<u> 且所属记忆在场（共享
        //    scope 未删）——同款 purged 形态；reason 列（操作者原文）非空
        //    才改占位（NULL 保 NULL）；已删版本①步清空、不重复计
        let surviving_versions_anonymized = sqlx::query(
            "UPDATE memory_versions SET actor = $2::text,
                    reason = CASE WHEN reason IS NOT NULL THEN $3::text ELSE reason END
             WHERE actor = $1::text
               AND EXISTS (SELECT 1 FROM memories
                           WHERE memories.id = memory_versions.memory_id)",
        )
        .bind(&human_actor)
        .bind(&purged)
        .bind(PURGE_REASON_PLACEHOLDER)
        .execute(&mut *tx)
        .await
        .context("purge: anonymize surviving versions")?
        .rows_affected();
        // ⑨⑩ owner 键缓存族段（终审小修 I-1/M-1，两档均清、行数不计入
        //    counts——tombstone 十一键保持冻结形态）；substr 等值前缀
        //    谓词不走 ILIKE——owner 含 %/_ 亦按字面
        for table in &PURGE_TABLES_ORDER[PURGE_OWNER_START..] {
            match *table {
                // gen_cache L0 摘要缓存：`l0:o=<u>:` 前缀族整清（载荷是
                // LLM 摘要派生个人内容，缓存未命中下次重算；`l0:o=u1:`
                // 不误收 `l0:o=u11:`）
                "gen_cache" => {
                    sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(format!("l0:o={username}"))
                    .execute(&mut *tx)
                    .await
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
                    sqlx::query(&purge_delete_sql(
                        table,
                        Self::PERSONAL_PRED,
                        &crate::query_ir::PgDialect,
                    ))
                    .bind(format!("enc:o:{username}"))
                    .bind(format!("pf:o:{username}"))
                    .bind(format!("lk:o:{username}"))
                    .bind(format!("ent:o:{username}"))
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete dream_state owner keys")?;
                }
                _ => unreachable!("PURGE_TABLES_ORDER owner 键段含未实现表：{table}"),
            }
        }
        // ⑪ tombstone：同事务末落（提交即自证「抹除发生过」）
        let counts = PurgeCounts {
            memories,
            versions,
            vectors,
            edges,
            entities,
            entity_relations,
            entity_aliases,
            transcripts,
            handoffs,
            events_anonymized,
            surviving_versions_anonymized,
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
        sqlx::query(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(monotonic_event_ulid())
        .bind(EVENT_USER_PURGED)
        .bind(operator)
        .bind(Json(tombstone))
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("purge: insert tombstone")?;
        tx.commit().await.context("commit purge user data")?;
        Ok(counts)
    }

    /// `personal:<u>` 判主谓词（
    /// [`PgStore::export_user_data`] 与 purge **共用本常量单点**
    /// （消除双份物理拷贝漂移面）；与 SQLite 版**逐字对齐**——
    /// `$1::text` 绑 `personal:<username>` 全形，substr 字节序等值不走
    /// ILIKE）。多表复用（memories 子查询/直删、entities、
    /// entity_relations）；[`Self::purge_user_data`] 消费。
    const PERSONAL_PRED: &str = "(scope = $1::text
        OR (substr(scope, 1, length($1::text)) = $1::text
            AND substr(scope, length($1::text) + 1, 1) = ':'))";
}

/// transcripts 保留候选谓词的
/// 共享 WHERE 段——purge 与 count 两语句**单点共用**（防「首轮预警计数
/// 与实际清理」语义漂移，对齐 SQLite `retention_candidates` 的同款
/// 收口；$1 = cutoff）。两档豁免内嵌：dream 水位 `enc:o:<owner>`
/// （COALESCE 空串 = 无水位全豁免）；active 记忆 sources 的 `lt:t:`
/// 指针**双形态**：旧行 id 指针（元素含行 id）+ 内容寻址指针
/// `lt:t:<machine>:<session_id>:<hash>`（元素含 `:<session_id>:`，
/// 同 session 多段共享豁免——保守安全侧）。sources 是 JSONB，须经
/// `jsonb_array_elements_text` 元素级匹配；子串用 `strpos` 精确判——
/// 不把 `t.id` / `t.session_id` 拼进 LIKE 模式（`_` / `%` 会成通配，
/// 宽一档误配成豁免）。**被引用豁免按属主绑定**：引用行须落在转录属主自己的库——`personal:<user>`
/// 或其三段子 scope（`substr` 等值判前缀、不走 LIKE），user = 信任态 owner（`$trust`；`trust` = 其参数
/// 序号，purge 4 / count 2）落 `personal:<default_user>`（`$trust + 1`）、其余自映射。与 SQLite 侧逐断言等价。
fn retention_candidates_where(trust: usize) -> String {
    format!(
        "t.purged_at IS NULL AND t.at < $1
   AND t.id <= COALESCE(
     (SELECT s.value FROM dream_state s
      WHERE s.key = 'enc:o:' || t.owner),
     '')
   AND NOT EXISTS (
     SELECT 1 FROM memories m
     WHERE m.status = 'active'
       AND substr(m.scope, 1, 9) = 'personal:'
       AND (substr(m.scope, 10) = CASE WHEN t.owner = ${trust} THEN ${} ELSE t.owner END
            OR substr(m.scope, 10, length(CASE WHEN t.owner = ${trust} THEN ${} ELSE t.owner END) + 1)
               = CASE WHEN t.owner = ${trust} THEN ${} ELSE t.owner END || ':')
       AND EXISTS (
         SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val)
         WHERE starts_with(je.val, 'lt:t:')
           AND (strpos(je.val, t.id) > 0
                OR strpos(je.val, ':' || t.session_id || ':') > 0)
       )
   )",
        trust + 1,
        trust + 1,
        trust + 1
    )
}
