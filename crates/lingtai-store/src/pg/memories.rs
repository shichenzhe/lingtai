//! memories 域 DAO（pg 侧真体）。镜像：`sqlite/memories.rs`
use super::*;

impl PgStore {
    /// 新增记忆（先校验）：id/时间戳经 RETURNING 以库内归一值返回
    /// （timestamptz 微秒精度 → RFC3339 9 位定长，两后端字符串同形）。
    pub(crate) async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        m.validate()?;
        let now = Utc::now();
        let row = sqlx::query(&format!(
            "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
             sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, \
             fired_at, occurred_at, pinned)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULL, $12, $13, $14, $15, $16)
             RETURNING {MEMORY_COLS}"
        ))
        .bind(new_ulid())
        .bind(m.type_.as_str())
        .bind(&m.scope)
        .bind(&m.title)
        .bind(&m.body)
        .bind(m.confidence)
        .bind(m.status.as_str())
        .bind(Json(m.tags.clone()))
        .bind(Json(m.sources.clone()))
        .bind(now)
        .bind(now)
        .bind(
            // 入参经 Lingtai::add 单点归一（自产物解析
            // 必成）——防御性 ok() 仅在绕过门面的残态下落 NULL（永续），
            // 不静默换形态；与 sqlite 落库串同形（双后端铁则）。
            m.expires_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        // trigger_at/fired_at 同款防御性绑定（写入面 wire
        // 恒经门面归一/校验；绕过残态落 NULL = 普通记忆，不静默换形态）
        .bind(
            m.trigger_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(
            m.fired_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(occurred_dt(m, now)?)
        .bind(m.pinned.unwrap_or(false))
        .fetch_one(&self.pool)
        .await
        .context("insert memory")?;
        row_to_memory(&row)
    }

    /// 按 id 读取；命中时顺带刷新 last_accessed_at（UPDATE ... RETURNING
    /// 一步原子完成，返回值含刷新后的时间）。
    pub(crate) async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let row = sqlx::query(&format!(
            "UPDATE memories SET last_accessed_at = $1 WHERE id = $2 RETURNING {MEMORY_COLS}"
        ))
        .bind(Utc::now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("touch and fetch memory")?;
        row.map(|r| row_to_memory(&r)).transpose()
    }

    /// 按 id 原样读取（不触 last_accessed_at——授权探查与检索回表的无副作用读；
    /// 与 sqlite 侧 `get_memory_quiet` 等价）。
    pub(crate) async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let row = sqlx::query(&format!("SELECT {MEMORY_COLS} FROM memories WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .context("fetch memory (quiet)")?;
        row.map(|r| row_to_memory(&r)).transpose()
    }

    /// as-of 历史读（与 sqlite 侧逐语义等价）：快照 at 绑
    /// `DateTime<Utc>` 原生时刻比较——入参 at 已归一（REST 层
    /// normalize_bound 口径），sqlx µs 编码对**严格大于**下界是精确口径
    /// （PG 侧快照 at 恒 µs 对齐：µs 对齐行与 ns 精确比较同判，floor
    /// 绑定不放松界）。`at > $2 ORDER BY version_no LIMIT 1` 直取第一条
    /// 合格快照；无合格快照（或空链）→ 当前行（quiet 同款 SELECT）。
    /// 快照解析复用 [`parse_snapshot_full`]（跨后端逐字一致惯例）。
    pub(crate) async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        ensure_asof_input(id, at)?;
        let t = chrono::DateTime::parse_from_rfc3339(at)
            .with_context(|| format!("as-of at 参数解析失败：{at}"))?
            .with_timezone(&Utc);
        if let Some(r) = sqlx::query(
            "SELECT snapshot, version_no FROM memory_versions
             WHERE memory_id = $1 AND at > $2 ORDER BY version_no ASC LIMIT 1",
        )
        .bind(id)
        .bind(t)
        .fetch_optional(&self.pool)
        .await
        .context("fetch as-of version snapshot")?
        {
            let snap = r.try_get::<String, _>(0).context("decode as-of snapshot")?;
            let version_no = r.try_get::<i64, _>(1).context("decode as-of version_no")?;
            return parse_snapshot_full(&snap).map(|m| Some((m, Some(version_no))));
        }
        // 全部快照 at <= T（或空链）→ 当前行（quiet：get_memory_quiet 同款）
        let row = sqlx::query(&format!("SELECT {MEMORY_COLS} FROM memories WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .context("fetch memory (as-of current)")?;
        row.map(|r| row_to_memory(&r).map(|m| (m, None)))
            .transpose()
    }

    /// 批量回写 last_accessed_at = now（检索命中路径的异步回写；
    /// 与 sqlite 侧 `IN (...)` 语义等价）。空切片空转；未命中 id 静默。
    pub(crate) async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query("UPDATE memories SET last_accessed_at = now() WHERE id = ANY($1)")
            .bind(ids.to_vec())
            .execute(&self.pool)
            .await
            .context("touch accessed")?;
        Ok(())
    }

    /// 整体更新：同一事务内先 [`snapshot_old_version`]，再条件更新
    /// （archived 守卫下沉 WHERE 原子判定，零行受影响 → IllegalTransition，
    /// 事务随早退回滚——被拒写的版本快照一并撤销）。
    pub(crate) async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        // scope 原样带过（存量带逗号的行）不触逗号禁令：先取行现值再
        // 校验，校验与查行的先后次序不变（行不存在仍由下方快照报
        // NotFound）
        let current_scope = self.get_memory_quiet(id).await?.map(|m| m.scope);
        m.validate_on_update(current_scope.as_deref())?;
        let now = Utc::now();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for update_memory")?;
        snapshot_old_version(&mut tx, id, actor, reason, now).await?;
        let row = sqlx::query(&format!(
            "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
             confidence = $5, status = $6, tags = $7, sources = $8, modified_at = $9, \
             expires_at = $10, trigger_at = $11, fired_at = $12, \
             occurred_at = COALESCE($14::timestamptz, occurred_at), \
             pinned = COALESCE($15::boolean, pinned) \
             WHERE id = $13 AND NOT (status = 'archived' AND $6::text != 'archived') \
             RETURNING {MEMORY_COLS}"
        ))
        .bind(m.type_.as_str())
        .bind(&m.scope)
        .bind(&m.title)
        .bind(&m.body)
        .bind(m.confidence)
        .bind(m.status.as_str())
        .bind(Json(m.tags.clone()))
        .bind(Json(m.sources.clone()))
        .bind(now)
        // expires_at 随 edit 面可改（入参经 Lingtai 层
        // 归一——自产物解析必成，防御性 ok() 同 insert 口径）。
        .bind(
            m.expires_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        // trigger_at/fired_at 随 edit 面携带（编辑面改
        // trigger_at / ack 归零的存储层落点；防御性绑定同款口径）
        .bind(
            m.trigger_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(
            m.fired_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(id)
        // occurred_at：None（NULL）= 保留现值，Some = 设值（编辑面已归一）
        .bind(
            m.occurred_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        // pinned：None（NULL）= 保留现值，Some = 置值
        .bind(m.pinned)
        .fetch_optional(&mut *tx)
        .await
        .context("guarded update memory")?;
        let updated = match row {
            // 行存在性已由 snapshot_old_version 先行判定（缺失 → NotFound），
            // 到这里 0 行命中只可能是守卫拦下
            Some(row) => row_to_memory(&row)?,
            None => {
                return Err(CoreError::IllegalTransition(illegal_archived_msg(
                    id,
                    m.status.as_str(),
                ))
                .into());
            }
        };
        tx.commit().await.context("commit update_memory")?;
        Ok(updated)
    }

    /// 仅改状态：同 [`StoreBackend::update_memory`] 的快照 + archived 守卫
    /// 下沉 WHERE（T-C4）。`expected_scope` 前置条件在快照（`FOR UPDATE` 行锁内）
    /// 之后判：不符 `Stale` 零写——同 [`Self::rollback_memory`] 的先例语义。
    pub(crate) async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory> {
        let now = Utc::now();
        let mut tx = self.pool.begin().await.context("begin tx for set_status")?;
        let snapshotted = snapshot_old_version(&mut tx, id, actor, reason, now).await?;
        if let Some(expected) = expected_scope
            && snapshotted.memory.scope != expected
        {
            return Err(
                CoreError::Stale(stale_scope_msg(id, expected, &snapshotted.memory.scope)).into(),
            );
        }
        let row = sqlx::query(&format!(
            "UPDATE memories SET status = $1, modified_at = $2 \
             WHERE id = $3 AND NOT (status = 'archived' AND $1::text != 'archived') \
             RETURNING {MEMORY_COLS}"
        ))
        .bind(status.as_str())
        .bind(now)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .context("guarded set memory status")?;
        let updated = match row {
            Some(row) => row_to_memory(&row)?,
            None => {
                return Err(CoreError::IllegalTransition(illegal_archived_msg(
                    id,
                    status.as_str(),
                ))
                .into());
            }
        };
        tx.commit().await.context("commit set_status")?;
        Ok(updated)
    }

    /// 列表查询：`ORDER BY modified_at DESC, id ASC`（timestamptz 排序），
    /// limit/offset 走 SQL 分页窗口；过滤参数 None 时不参与过滤。
    /// `type_`/`scope` 列表形（IN/OR-of-段，字段内 OR）。
    /// not_type/not_scope NOT 排除下推（语义见 trait 面注记）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.list_memories_ranged(
            type_,
            status,
            scope,
            not_type,
            not_scope,
            None,
            None,
            None,
            false,
            None,
            MemoryOrder::ModifiedAtDesc,
            limit,
            offset,
        )
        .await
    }

    /// 时间区间列表（trait 面）：既有过滤栈与发生时间闭区间的
    /// AND 组合下推进 WHERE（TIMESTAMPTZ 绑 `DateTime<Utc>` 原生时刻
    /// 比较——+08:00 与 Z 同一时刻同谓词，归一见 [`TimeRange`]）。
    /// not_type/not_scope NOT 排除同栈下推。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn list_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        order: MemoryOrder,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.list_memories_inner(
            type_,
            status,
            scope,
            not_type,
            not_scope,
            tags,
            view,
            range,
            exclude_expired,
            pinned,
            order,
            limit,
            offset,
        )
        .await
    }

    /// 同过滤栈行数计数（trait 面 [`StoreBackend::count_memories_ranged`]，
    /// M113/R7-I②）：WHERE 构造单源 [`pg_where_clause`]（与列表完全同栈，
    /// 零 limit/offset/order——计数与窗口/排序正交）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn count_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        source: Option<&str>,
    ) -> anyhow::Result<u64> {
        let (where_clause, ir_binds) = pg_where_clause(
            type_,
            status,
            scope,
            not_type,
            not_scope,
            tags,
            source,
            view,
            range,
            exclude_expired,
            pinned,
        )?;
        let sql = format!("SELECT COUNT(*) FROM memories{where_clause}");
        let mut q = sqlx::query_scalar::<_, i64>(&sql);
        for a in &ir_binds {
            q = match a {
                crate::query_ir::BoundArg::Text(s) => q.bind(s.clone()),
                crate::query_ir::BoundArg::Int(i) => q.bind(*i),
                crate::query_ir::BoundArg::DateTime(dt) => q.bind(*dt),
            };
        }
        let n: i64 = q.fetch_one(&self.pool).await.context("count memories")?;
        Ok(n.max(0) as u64)
    }

    /// 可见 scope 去重清单（trait 面 [`StoreBackend::distinct_scopes`]，
    /// M113/R7-I①）：MemQuery 只装 view 谓词（行级可见性是 facet 的正确
    /// 边界——不可见 scope 不入候选），DISTINCT 字典序截 limit。
    pub(crate) async fn distinct_scopes(
        &self,
        view: Option<&ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        let (where_clause, ir_binds) = pg_where_clause(
            None, None, None, None, None, None, None, view, None, false, None,
        )?;
        let base = ir_binds.len();
        let lim = crate::query_ir::PgDialect.placeholder(base + 1);
        let sql = format!(
            "SELECT DISTINCT scope FROM memories{where_clause} ORDER BY scope ASC LIMIT {lim}"
        );
        let mut q = sqlx::query(&sql);
        q = pg_bind_args(q, &ir_binds);
        let rows = q
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await
            .context("distinct scopes")?;
        rows.iter()
            .map(|r| r.try_get::<String, _>(0).context("decode scope"))
            .collect()
    }

    /// 版本链（version_no, actor, reason, at, snapshot），按 version_no 升序。
    pub(crate) async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        let rows = sqlx::query(
            "SELECT version_no, actor, reason, at, snapshot FROM memory_versions
             WHERE memory_id = $1 ORDER BY version_no ASC",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .context("list versions")?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<i64, _>(0).context("decode version_no")?,
                    r.try_get::<String, _>(1).context("decode actor")?,
                    r.try_get::<Option<String>, _>(2).context("decode reason")?,
                    ts_str(&r.try_get::<DateTime<Utc>, _>(3).context("decode at")?),
                    r.try_get::<String, _>(4).context("decode snapshot")?,
                ))
            })
            .collect()
    }

    /// TTL 门：EXISTS 走 v21 部分索引（O(1)）。
    pub(crate) async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        let v: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM memories WHERE expires_at IS NOT NULL)",
        )
        .fetch_one(&self.pool)
        .await
        .context("check ttl memories presence")?;
        Ok(v)
    }

    /// 回滚到指定版本：读目标快照（缺失 → NotFound）→ 快照当前行 → 整体覆盖（含 status）→
    /// 落 `memories.rolled_back`。期望值过期 → Stale、已应用的提案行要离开归档态 →
    /// IllegalTransition：都在行锁之后判，事务随早退回滚；语义见 trait 文档。返回回滚后的
    /// 行、事务内被快照的旧行（同一份）与这一行有没有向量行。
    pub(crate) async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<RolledBack> {
        // 事件写序锁域的事务入口：锁罩「ULID 生成 → 事务提交」整窗（同 fire / ack / purge：
        // 事务内 INSERT events 的路径漏投窗口同形），等行锁有上限——行锁被别的会话扣住
        // 不放时到点答错、写序锁随事务释放，同实例的事件写入不跟着停
        let (_wl, mut tx) = self.event_write_tx("rollback").await?;
        let now = Utc::now();
        let snap = sqlx::query(
            "SELECT snapshot FROM memory_versions WHERE memory_id = $1 AND version_no = $2",
        )
        .bind(id)
        .bind(version_no)
        .fetch_optional(&mut *tx)
        .await
        .context("fetch version snapshot")?
        .map(|r| r.try_get::<String, _>(0))
        .transpose()
        .context("decode version snapshot")?;
        let snap =
            snap.ok_or_else(|| CoreError::NotFound(format!("memory {id} version {version_no}")))?;
        let snapshotted = snapshot_old_version(
            &mut tx,
            id,
            actor,
            &format!("rollback to version {version_no}"),
            now,
        )
        .await?;
        // 前置条件在行锁之后判（上一句取的锁）：期望值 ≠ 链上最新快照号 → Stale。这次写入的
        // 快照号减一就是最新号——READ COMMITTED 下那句 MAX 查询在取锁之后起算，看得到并发
        // 写者刚提交的快照；不加查询
        if let Some(expected) = expected_latest_version
            && expected != snapshotted.version_no - 1
        {
            return Err(CoreError::Stale(stale_rollback_msg(
                id,
                expected,
                snapshotted.version_no - 1,
            ))
            .into());
        }
        let s: SnapshotRow = serde_json::from_str(&snap)
            .with_context(|| format!("parse version snapshot of memory {id} v{version_no}"))?;
        // 终局守卫排在前置条件之后：视图先过期就先让调用方重读——重读之后页面自己就不出
        // 回到非归档态的入口
        if s.status != MemoryStatus::Archived.as_str()
            && snapshotted.is_proposal
            && chain_has_applied_snapshot(&mut tx, id).await?
        {
            return Err(CoreError::IllegalTransition(applied_proposal_final_msg(id)).into());
        }
        let created_at = DateTime::parse_from_rfc3339(&s.created_at)
            .with_context(|| format!("parse created_at of memory {id} v{version_no} snapshot"))?
            .with_timezone(&Utc);
        let row = sqlx::query(&format!(
            "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
             confidence = $5, status = $6, tags = $7, sources = $8, created_at = $9, \
             modified_at = $10, occurred_at = COALESCE($12::timestamptz, occurred_at), \
             pinned = COALESCE($13::boolean, pinned) \
             WHERE id = $11 RETURNING {MEMORY_COLS}"
        ))
        .bind(MemoryType::from_str(&s.r#type)?.as_str())
        .bind(&s.scope)
        .bind(&s.title)
        .bind(&s.body)
        .bind(s.confidence)
        .bind(MemoryStatus::from_str(&s.status)?.as_str())
        .bind(Json(s.tags))
        .bind(Json(s.sources))
        .bind(created_at)
        .bind(now)
        .bind(id)
        .bind(
            s.occurred_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(s.pinned)
        .fetch_one(&mut *tx)
        .await
        .context("rollback overwrite memory")?;
        let updated = row_to_memory(&row)?;
        sqlx::query(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(monotonic_event_ulid())
        .bind(crate::backend::EVENT_MEMORIES_ROLLED_BACK)
        .bind(actor)
        .bind(Json(serde_json::json!({
            "memory_id": id,
            "version_no": version_no,
            "from_status": snapshotted.status.as_str(),
            "to_status": updated.status.as_str(),
        })))
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("insert memories.rolled_back")?;
        // 向量不随回滚变，读在事务里哪一步都一样：一条存在性查询
        let has_vector = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM memory_vectors WHERE memory_id = $1)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("check vector row for rollback")?;
        tx.commit().await.context("commit rollback")?;
        Ok(RolledBack {
            memory: updated,
            previous: snapshotted.memory,
            has_vector,
        })
    }

    /// 归档行的恢复转移：锁行读（缺失 → NotFound）→ 非 archived 拒（零写）→ 快照归档行 → 前置条件比对（Stale）
    /// → 已应用守卫（IllegalTransition）→ 目标状态取自版本链 → 只翻 status → 落 `memories.restored`；拒绝都在行锁之后判、
    /// 事务随早退回滚。返回恢复后的行、事务内被快照的归档行（同一份）与这一行有没有向量行；语义见 trait 文档。
    pub(crate) async fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<Restored> {
        // 事件写序锁域的事务入口（回滚同款）：锁罩「ULID 生成 → 事务提交」整窗，等行锁有上限
        let (_wl, mut tx) = self.event_write_tx("restore").await?;
        // 锁行并读：FOR UPDATE 取行锁——非 archived 的拒绝在这一步零写
        let row = fetch_memory_tx_for_update(&mut tx, id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        if row.status != MemoryStatus::Archived {
            return Err(
                CoreError::IllegalTransition(not_archived_msg(id, row.status.as_str())).into(),
            );
        }
        // now 取在行锁之后：锁前取的话，等锁（至多 5 秒）期间提交的归档态编辑会比恢复写下的 modified_at 还晚
        let now = Utc::now();
        let snapshotted = snapshot_old_version(
            &mut tx,
            id,
            actor,
            crate::backend::RESTORE_FROM_ARCHIVE_REASON,
            now,
        )
        .await?;
        // 前置条件在行锁之后比对、不加查询（回滚同款）：这次写入的快照号减一就是链上最新号
        if let Some(expected) = expected_latest_version
            && expected != snapshotted.version_no - 1
        {
            return Err(CoreError::Stale(stale_restore_msg(
                id,
                expected,
                snapshotted.version_no - 1,
            ))
            .into());
        }
        // 终局守卫排在前置条件之后：视图先过期就先让调用方重读。恢复的目标恒为非归档态，
        // 所以已应用的提案行一律不放开（回滚那边还看目标快照是不是归档态）
        if snapshotted.is_proposal && chain_has_applied_snapshot(&mut tx, id).await? {
            return Err(CoreError::IllegalTransition(applied_proposal_final_msg(id)).into());
        }
        let snapshots_desc: Vec<String> = sqlx::query_scalar(
            "SELECT snapshot FROM memory_versions
             WHERE memory_id = $1 AND version_no < $2 ORDER BY version_no DESC",
        )
        .bind(id)
        .bind(snapshotted.version_no)
        .fetch_all(&mut *tx)
        .await
        .context("read version chain for restore")?;
        let target = restore_target_status(&snapshots_desc)
            .with_context(|| format!("restore target of memory {id}"))?;
        // 守卫下沉 WHERE（与 set_status 同款）；RETURNING 省掉一次回读
        let updated_row = sqlx::query(&format!(
            "UPDATE memories SET status = $1, modified_at = $2 \
             WHERE id = $3 AND status = 'archived' RETURNING {MEMORY_COLS}"
        ))
        .bind(target.as_str())
        .bind(now)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .context("guarded restore memory")?;
        let updated = match updated_row {
            Some(r) => row_to_memory(&r)?,
            None => {
                // 行存在性与归档态都已在行锁之内判定（锁内的读与 UPDATE 之间没有并发写者）——
                // 到这里 0 行命中只可能是守卫拦下：重读现值归因
                let cur = fetch_memory_tx(&mut tx, id)
                    .await?
                    .ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
                return Err(CoreError::IllegalTransition(not_archived_msg(
                    id,
                    cur.status.as_str(),
                ))
                .into());
            }
        };
        sqlx::query(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(monotonic_event_ulid())
        .bind(crate::backend::EVENT_MEMORIES_RESTORED)
        .bind(actor)
        .bind(Json(serde_json::json!({
            "memory_id": id,
            "from_status": snapshotted.status.as_str(),
            "to_status": updated.status.as_str(),
        })))
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("insert memories.restored")?;
        // 向量不随恢复变，读在事务里哪一步都一样：一条存在性查询
        let has_vector = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM memory_vectors WHERE memory_id = $1)",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("check vector row for restore")?;
        tx.commit().await.context("commit restore")?;
        Ok(Restored {
            memory: updated,
            previous: snapshotted.memory,
            has_vector,
        })
    }

    /// edit 提案——SQLite 版逐步等价：单事务校验链（读目标
    /// → active / 非提案行 → 合并 patch → validate → 单开提案 jsonb 精确
    /// 双前缀、同 scope 检查 → INSERT pending 提案行）。
    pub(crate) async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        if patch.is_empty() {
            return Err(CoreError::Invalid(
                "proposal must change at least one of title/body/tags/confidence".into(),
            )
            .into());
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for propose_memory_edit")?;
        // 目标行首读带 FOR UPDATE：并发双提案在目标行上串行化
        let target = fetch_memory_tx_for_update(&mut tx, target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        if target.status != MemoryStatus::Active {
            return Err(CoreError::IllegalTransition(format!(
                "proposals target active memories, got {} (memory {target_id})",
                target.status.as_str()
            ))
            .into());
        }
        if is_proposal_memory(&target.sources) {
            return Err(CoreError::Invalid(format!(
                "cannot propose on a proposal row (memory {target_id})"
            ))
            .into());
        }
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        // 单开互斥只认与目标同 scope 的在席提案（跨 scope 的伪造行不占位）
        let open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' AND m.scope = $3 \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
             WHERE je.val IN ($1, $2)))",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
        .bind(&target.scope)
        .fetch_one(&mut *tx)
        .await
        .context("check open proposal")?;
        if open {
            return Err(CoreError::Invalid(format!(
                "an open proposal already exists for memory {target_id}"
            ))
            .into());
        }
        let proposal = NewMemory {
            type_: target.type_.clone(),
            scope: target.scope.clone(),
            title: patch.title.clone().or_else(|| target.title.clone()),
            body: patch.body.clone().unwrap_or_else(|| target.body.clone()),
            confidence: patch.confidence.unwrap_or(target.confidence),
            status: MemoryStatus::Pending,
            tags: patch.tags.clone().unwrap_or_else(|| target.tags.clone()),
            sources: vec![edit_ptr],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            // 发生时间继承目标（提案讲的是同一件事——R-J-13）
            occurred_at: Some(target.occurred_at.clone()),
            pinned: None,
        };
        proposal.validate_on_update(Some(target.scope.as_str()))?;
        let row = insert_memory_tx(&mut tx, &proposal).await?;
        tx.commit().await.context("commit propose_memory_edit")?;
        Ok(row)
    }

    /// deprecate 提案——同 propose_memory_edit 的校验/互斥
    /// 链，type=feedback、title 合成、body=reason、
    /// sources=[lt:deprecate:<target>]。
    pub(crate) async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for propose_memory_deprecation")?;
        // 目标行首读带 FOR UPDATE：并发双提案在目标行上串行化
        let target = fetch_memory_tx_for_update(&mut tx, target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        if target.status != MemoryStatus::Active {
            return Err(CoreError::IllegalTransition(format!(
                "proposals target active memories, got {} (memory {target_id})",
                target.status.as_str()
            ))
            .into());
        }
        if is_proposal_memory(&target.sources) {
            return Err(CoreError::Invalid(format!(
                "cannot propose on a proposal row (memory {target_id})"
            ))
            .into());
        }
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        // 单开互斥只认与目标同 scope 的在席提案（跨 scope 的伪造行不占位）
        let open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' AND m.scope = $3 \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
             WHERE je.val IN ($1, $2)))",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
        .bind(&target.scope)
        .fetch_one(&mut *tx)
        .await
        .context("check open proposal")?;
        if open {
            return Err(CoreError::Invalid(format!(
                "an open proposal already exists for memory {target_id}"
            ))
            .into());
        }
        let label = target.title.as_deref().unwrap_or(target_id);
        let proposal = NewMemory {
            type_: MemoryType::Feedback,
            scope: target.scope.clone(),
            title: Some(format!("deprecation proposal: {label}")),
            body: reason.to_string(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![dep_ptr],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            // 发生时间继承目标（提案讲的是同一件事——R-J-13）
            occurred_at: Some(target.occurred_at.clone()),
            pinned: None,
        };
        proposal.validate_on_update(Some(target.scope.as_str()))?;
        let row = insert_memory_tx(&mut tx, &proposal).await?;
        tx.commit()
            .await
            .context("commit propose_memory_deprecation")?;
        Ok(row)
    }

    /// 批准 apply：与 SQLite 版同一事务序、逐语义等价（双后端等价铁则；
    /// 差异只在方言与锁形态——锁序目标行 → 提案行，与 per-user purge 的多行 DELETE 同序）。
    pub(crate) async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory> {
        let now = Utc::now();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for apply_memory_proposal")?;
        // 无锁读提案行一次，只为取它指向的目标 id；针对提案行的判定都在下面的带锁重读上做
        let pointer = fetch_memory_tx(&mut tx, proposal_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {proposal_id}")))?;
        let (_, target_id) = proposal_kind_of(&pointer.sources).ok_or_else(|| {
            anyhow::Error::new(CoreError::IllegalTransition(format!(
                "memory {proposal_id} carries no proposal pointer"
            )))
        })?;
        // 事务的第一个取锁点是目标行（与改动前相同：快照步先锁目标行、归档步后锁提案行）；
        // 目标行先于提案行入库，与 purge 按堆序逐行加锁同序。目标行缺失的 NotFound 延到
        // 提案行侧的判定之后（缺失的行不占锁；拒绝次序与 SQLite 版一致）
        let target = fetch_memory_tx_for_update(&mut tx, &target_id).await?;
        // 带锁重读提案行：pending 检查、指针复核、已应用守卫、版本前置条件都用这一份——
        // 并发批准在目标行上串行化，败者取到锁时读到的是胜者归档后的行，在 pending 检查处判负
        let proposal = fetch_memory_tx_for_update(&mut tx, proposal_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {proposal_id}")))?;
        if proposal.status != MemoryStatus::Pending {
            return Err(CoreError::IllegalTransition(format!(
                "proposal {proposal_id} is not pending (got {})",
                proposal.status.as_str()
            ))
            .into());
        }
        let (kind, locked_target_id) = proposal_kind_of(&proposal.sources).ok_or_else(|| {
            anyhow::Error::new(CoreError::IllegalTransition(format!(
                "memory {proposal_id} carries no proposal pointer"
            )))
        })?;
        if locked_target_id != target_id {
            return Err(CoreError::IllegalTransition(format!(
                "memory {proposal_id} no longer points at target {target_id}"
            ))
            .into());
        }
        // 已应用守卫：提案行的版本链上已有 apply 事务归档它时落的保留 reason 快照，就不再
        // 批准——判在任何写入之前（提案行的锁已取；依据见 docs/architecture.md §8.2）
        if chain_has_applied_snapshot(&mut tx, proposal_id).await? {
            return Err(
                CoreError::IllegalTransition(applied_proposal_reapply_msg(proposal_id)).into(),
            );
        }
        // 提案内容版本前置条件：提案行的行锁之内读链上最新快照号比对（READ COMMITTED 下这句
        // MAX 在取锁之后起算，看得到并发写者刚提交的快照）
        check_proposal_version(&mut tx, proposal_id, expected_proposal_version).await?;
        let target = target.ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        // 同 scope 守卫：提案行只能作用于本 scope 的目标（合法提案行由
        // propose_* 恒落在目标同 scope；跨 scope 的是写面拒绝保留指针之前
        // 的存量伪造行，或目标 / 提案行事后被迁了 scope——批准权查的是
        // 提案行所在 scope）
        if target.scope != proposal.scope {
            return Err(CoreError::IllegalTransition(cross_scope_proposal_msg(
                proposal_id,
                &target_id,
            ))
            .into());
        }
        // 目标 archived 守卫：提案批准只作用于未归档目标（归档行离开归档态只有
        // rollback_memory 与 restore_archived 两个正门，通用状态路径照旧 422）；两分支 UPDATE 的
        // WHERE 守卫（T-C4 形态）作纵深防御。
        if target.status == MemoryStatus::Archived {
            return Err(CoreError::IllegalTransition(format!(
                "proposals apply to active memories, got {} (memory {target_id})",
                target.status.as_str()
            ))
            .into());
        }
        // 置顶前置条件（知情确认）：期望态与目标现值不符即拒——目标行已在行锁里（SQLite 版
        // 在连接互斥内），本读到 UPDATE 之间不会被并发改置顶位；UPDATE WHERE 的同款
        // 条件留作纵深防御（0 行臂重读归因）
        if let Some(expected) = expected_target_pinned
            && target.pinned != expected
        {
            return Err(CoreError::Stale(stale_pinned_msg(&target_id, expected)).into());
        }
        match kind {
            ProposalKind::Edit => {
                // 先快照旧行再整体改写（版本链账目完整）；sources 保目标
                // 自带（不带提案指针），status 保持目标现状。
                snapshot_old_version(&mut tx, &target_id, actor, reason, now).await?;
                let n = sqlx::query(
                    "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
                     confidence = $5, status = $6, tags = $7, sources = $8, modified_at = $9 \
                     WHERE id = $10 AND NOT (status = 'archived' AND $6::text != 'archived') \
                     AND ($11::boolean IS NULL OR pinned = $11)",
                )
                .bind(proposal.type_.as_str())
                .bind(&target.scope)
                .bind(&proposal.title)
                .bind(&proposal.body)
                .bind(proposal.confidence)
                .bind(target.status.as_str())
                .bind(Json(proposal.tags.clone()))
                .bind(Json(target.sources.clone()))
                .bind(now)
                .bind(&target_id)
                .bind(expected_target_pinned)
                .execute(&mut *tx)
                .await
                .context("guarded apply edit")?
                .rows_affected();
                if n == 0 {
                    return Err(apply_update_rejected(
                        &mut tx,
                        &target_id,
                        target.status.as_str(),
                        expected_target_pinned,
                    )
                    .await
                    .into());
                }
            }
            ProposalKind::Deprecate => {
                snapshot_old_version(&mut tx, &target_id, actor, reason, now).await?;
                let n = sqlx::query(
                    "UPDATE memories SET status = 'conflict', modified_at = $1 \
                     WHERE id = $2 AND status != 'archived' \
                     AND ($3::boolean IS NULL OR pinned = $3)",
                )
                .bind(now)
                .bind(&target_id)
                .bind(expected_target_pinned)
                .execute(&mut *tx)
                .await
                .context("guarded apply deprecate")?
                .rows_affected();
                if n == 0 {
                    return Err(apply_update_rejected(
                        &mut tx,
                        &target_id,
                        "conflict",
                        expected_target_pinned,
                    )
                    .await
                    .into());
                }
            }
        }
        // 提案行归档：先快照后改（版本链账目完整）。提案行自带锁重读起就在本事务的
        // 行锁里，并发应用在 pending 检查处已判负——归档守卫是纵深防御（判负
        // 与重放同口径拒绝）。保留 reason 的唯一写入点——走不受检内核（受检
        // 入口对它拒写）。
        snapshot_old_version_unchecked(
            &mut tx,
            proposal_id,
            actor,
            lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED,
            now,
        )
        .await?;
        let n = sqlx::query(
            "UPDATE memories SET status = 'archived', modified_at = $1 \
             WHERE id = $2 AND status != 'archived'",
        )
        .bind(now)
        .bind(proposal_id)
        .execute(&mut *tx)
        .await
        .context("archive proposal row")?
        .rows_affected();
        if n == 0 {
            return Err(CoreError::IllegalTransition(format!(
                "proposal {proposal_id} is not pending (got archived)"
            ))
            .into());
        }
        let final_target = fetch_memory_tx(&mut tx, &target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        tx.commit().await.context("commit apply_memory_proposal")?;
        Ok(final_target)
    }

    /// 最近修改的 `limit` 条 active episodic 记忆（`ORDER BY modified_at
    /// DESC, id ASC`，与 SQLite 版同口径）。升级级扫描窗口。
    pub(crate) async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type = $1 AND status = $2
             ORDER BY modified_at DESC, id ASC LIMIT $3"
        ))
        .bind(MemoryType::Episodic.as_str())
        .bind(MemoryStatus::Active.as_str())
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("recent active episodic")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// by ids 批量取记忆行（图谱查询面节点元数据装配）：`= ANY($1)`
    /// 文本数组，按 id 升序确定性
    /// 返回；不在场的 id 静默缺席；空集不触库（零漂移口径）。
    pub(crate) async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories WHERE id = ANY($1) ORDER BY id ASC"
        ))
        .bind(ids.to_vec())
        .fetch_all(&self.pool)
        .await
        .context("memories_by_ids")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// sources 数组中存在以 `prefix` 开头元素的记忆 id（按 id 升序）。
    /// jsonb_array_elements_text 展开 + starts_with 前缀比较（无 LIKE
    /// 通配语义，与 SQLite 版 substr 比较同口径）。
    pub(crate) async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT DISTINCT m.id FROM memories m, jsonb_array_elements_text(m.sources) AS je(val)
             WHERE starts_with(je.val, $1::text)
             ORDER BY m.id ASC",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .context("memories by source")?;
        rows.iter()
            .map(|r| r.try_get::<String, _>(0).context("decode id"))
            .collect()
    }

    /// sources 前缀命中的完整记忆行（按 id 升序）：
    /// 软失效联动的目标查询口。前缀比较沿用 [`Self::memories_by_source`]
    /// 的 `starts_with`（PG 文本前缀比较逐字节精确，参数化无注入面）；
    /// EXISTS 半连接免 DISTINCT。
    pub(crate) async fn memories_by_source_prefix(
        &self,
        prefix: &str,
    ) -> anyhow::Result<Vec<Memory>> {
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories m
             WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val)
                           WHERE starts_with(je.val, $1::text))
             ORDER BY m.id ASC"
        ))
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .context("memories by source prefix")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// 列表实现（trait 两入口共用）：可见性谓词（Some 时）拼进 WHERE
    /// （四通道，与 SQLite 版同式同语义）——模板
    /// 视图化：子句 = `scope IN (SELECT scope FROM v_scope_visible v WHERE
    /// v.owner = $u::text OR v.owner IS NULL)`（单参 u=username；旧双参的
    /// p=`personal:<username>` 由视图通道①截断导出；NULL 哨兵 = 档位通道
    /// 的 owner 无关行；视图 DDL 单源 [`VIEW_SCOPE_VISIBLE`]）。本人库判主：
    /// 精确命中两段，或 `personal:<me>:` 冒号后继 = 三段项目子 scope
    /// 归首段 owner，spec §A1-2）。四通道：① 本人 personal 精确/子树；
    /// ② 显式 ACL 行精确命中（行 > 档位）；③ 成员通道
    /// （team_members 子查询，scope 落在本人任一成员根子树）；④ 档位收紧
    /// （scope_meta private 反连接——`substr(scope, 1, 9) <> 'personal:'`
    /// 收紧 personal 豁免，本人/显式行通道先判不受档位影响）；⑤ 其余可见
    /// （internal 兜底 = 现状）。personal 前缀匹配用 `substr(scope, 1, 9)
    /// <> 'personal:'` 等值比较（与 SQLite 版同式）：统一 substr
    /// 等值使两后端谓词口径逐字对齐（逐字节精确比较——与内存版
    /// `strip_prefix` 同口径，双后端语料测试锁定）；全程参数化（可见性
    /// 子句单参 u，视图子查询零 Rust 拼接），无注入面（preflight A1）；
    /// 分页窗口在过滤后的行集上取（分页精确）。
    ///
    /// 子树匹配安全前提：③④ 的子树匹配用
    /// substr 字节序等值（根前缀等值 + 后随分隔符 `:` 单字符，与 personal
    /// 通道同口径）——根白名单 `_` 合法（valid_username 放行），若
    /// 走 LIKE 则 `_` 单字符通配会过匹配异团队根（fail-open 越权可见），
    /// substr 等值下通配符语义整体不适用；`%` 与冒号被白名单禁除
    ///（team_members.team / scope_meta.scope 写入面契约，serve 写入面收口；
    /// 行契约见 [`TeamMemberRow`] / [`ScopeMetaRow`]：均为两段根全形——档位
    /// 行的两段根形态同时保证 SQL 子树判定与内存版 `two_seg_root` 判定
    /// 同构，sqlite 侧同式）。personal 通道判主
    ///
    /// scope 段可携带尾星前缀（`team:eng*`）——前缀段
    /// `substr(scope, 1, $n::int) = $m::text`（$n = 前缀字符窗宽、$m =
    /// 前缀；与 SQLite 版同式同口径）。
    /// `type_`/`scope` 列表化——`type = ANY` 换
    /// `type IN ($a,…)`、scope 段列表 OR 括号组合（每段独立精确/前缀），
    /// 全参数化占位符；字段内 OR、跨字段 AND、None 不过滤、空列表 =
    /// 恒假子句。占位符按子句出现顺序逐个编号，
    /// 改为按子句出现顺序逐个编号（绑定序 = 编号序；可见性/时间参数按
    /// 编号多处复用——PG 扩展协议占位稠密性由顺序分配天然满足）。
    /// `not_type`/`not_scope` NOT 排除下推——`type NOT IN ($a,…)`
    /// 与 scope 段列表 OR 的否定外裹 `NOT (…)`（段语法与正面完全一致）；
    /// None/空列表 = 不排除（否定空集恒真，子句省略）。14 参（含 self）
    /// 见 trait 面 `list_memories_ranged` 的 allow 注记。
    /// 批 3 起 WHERE 构造单源在 [`crate::query_ir::build_memories_where`]
    /// （方言差异面 = [`crate::query_ir::Dialect`]），本函数保留行映射/
    /// 执行/分页窗口。
    #[allow(clippy::too_many_arguments)]
    async fn list_memories_inner(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        tags: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        pinned: Option<bool>,
        order: MemoryOrder,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let (where_clause, ir_binds) = pg_where_clause(
            type_,
            status,
            scope,
            not_type,
            not_scope,
            tags,
            None,
            view,
            range,
            exclude_expired,
            pinned,
        )?;
        // 分页窗口（恒在场）：占位编号顺延绑定数（绑定序 = 编号序）
        let base = ir_binds.len();
        let lim = crate::query_ir::PgDialect.placeholder(base + 1);
        let off = crate::query_ir::PgDialect.placeholder(base + 2);
        let sql = format!(
            "SELECT {MEMORY_COLS} FROM memories{where_clause}
                     ORDER BY {} LIMIT {lim} OFFSET {off}",
            order.sql_fragment()
        );
        // 绑定序 = 占位编号序（type → not_type → status → scope 段 →
        // TTL → not_scope 段 → 可见性/时间）+ 尾部分页两参
        let mut q = sqlx::query(&sql);
        q = pg_bind_args(q, &ir_binds);
        let rows = q
            .bind(limit as i64)
            .bind(offset as i64)
            .fetch_all(&self.pool)
            .await
            .context("list memories")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// `?source=` 窄查询（trait 面 [`StoreBackend::list_memories_by_source`]）：
    /// MemQuery 只装 `source_prefix`/`view`/`status` 三谓词（其余 None——
    /// 窄面不组合既有过滤栈），WHERE 构造单源 query_ir；`ORDER BY id ASC`
    /// （[`PgStore::memories_by_source_prefix`] 同序——反查面 id 稳定序）
    /// + SQL 分页窗口（过滤后行集取窗）。
    pub(crate) async fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&ScopeView>,
        status: Option<&MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let (where_clause, ir_binds) = pg_where_clause(
            None,
            status,
            None,
            None,
            None,
            None,
            Some(source_prefix),
            view,
            None,
            false,
            None,
        )?;
        let base = ir_binds.len();
        let lim = crate::query_ir::PgDialect.placeholder(base + 1);
        let off = crate::query_ir::PgDialect.placeholder(base + 2);
        let sql = format!(
            "SELECT {MEMORY_COLS} FROM memories{where_clause}
                     ORDER BY id ASC LIMIT {lim} OFFSET {off}"
        );
        let mut q = sqlx::query(&sql);
        q = pg_bind_args(q, &ir_binds);
        let rows = q
            .bind(limit as i64)
            .bind(offset as i64)
            .fetch_all(&self.pool)
            .await
            .context("list memories by source")?;
        rows.iter().map(row_to_memory).collect()
    }
}

/// memories 表查询列（与 [`row_to_memory`] 的列名对应；v25 起
/// `trigger_at`/`fired_at`、v29 起 `occurred_at`、v31 起 `pinned` 列尾——所有
/// memories SELECT 统一经 [`MEMORY_COLS`] 单点附带）。
pub(super) const MEMORY_COLS: &str = "id, type, scope, title, body, confidence, status, tags, sources, \
                           created_at, modified_at, last_accessed_at, expires_at, \
                           trigger_at, fired_at, occurred_at, pinned";

/// 目标 UPDATE 的 0 行臂归因：置顶前置条件判负（READ COMMITTED 下本
/// 事务读后、UPDATE 前目标被并发改了置顶位——UPDATE 等对方提交后在新
/// 版本上重评估 WHERE 落 0 行，重读拿到新值）→ `Stale`；其余按 archived 守卫。
pub(super) async fn apply_update_rejected(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    target_id: &str,
    target_status: &str,
    expected: Option<bool>,
) -> CoreError {
    if let Some(expected) = expected
        && let Ok(Some(cur)) = fetch_memory_tx(tx, target_id).await
        && cur.pinned != expected
    {
        return CoreError::Stale(stale_pinned_msg(target_id, expected));
    }
    CoreError::IllegalTransition(illegal_archived_msg(target_id, target_status))
}

/// 事务内按 id 读取记忆行；不存在返回 None（提案族复用）。
pub(super) async fn fetch_memory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
) -> anyhow::Result<Option<Memory>> {
    let row = sqlx::query(&format!("SELECT {MEMORY_COLS} FROM memories WHERE id = $1"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("fetch memory in tx")?;
    row.map(|r| row_to_memory(&r)).transpose()
}

/// [`fetch_memory_tx`] 的带锁变体（`FOR UPDATE`，镜像
/// [`snapshot_old_version`] 的锁形态）：propose 族对目标行的首读、apply 对
/// 目标行与提案行的读走此形态——PG READ COMMITTED 下若无锁，两并发 propose 可
/// 同过 EXISTS 单开检查后各自 INSERT → 同目标双提案；行锁在 memory 行上
/// 串行化两写方，败者阻塞至胜者提交后 EXISTS 必判中，恰一胜一败且与交错
/// 顺序无关（store 单事务校验原子拒后者；SQLite 版由单连接互斥天然保证）。
/// apply 先锁目标行再锁提案行：并发批准在目标行上串行化，后到的带锁重读提案
/// 行读到归档态、在 pending 检查处判负；随后的版本前置条件在提案行的行锁内比对。
async fn fetch_memory_tx_for_update(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
) -> anyhow::Result<Option<Memory>> {
    let row = sqlx::query(&format!(
        "SELECT {MEMORY_COLS} FROM memories WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("lock and fetch memory in tx")?;
    row.map(|r| row_to_memory(&r)).transpose()
}

/// 事务内 INSERT 一行记忆并返回带 id/时间戳的 Memory（自 add_memory
/// 抽出供提案行复用；id 经 new_ulid 生成，时间戳经 RETURNING 以库内归一
/// 值返回——列与绑定同 add_memory 既有形态）。
/// 列清单含 trigger_at/fired_at/occurred_at——与
/// `add_memory` / sqlite `insert_memory_row` 对齐（expires_at 一直在列，
/// 独缺新列是不对称面）。当前提案调用方恒传 None（行为零漂移），
/// 补列消除未来调用方静默丢弃陷阱。
async fn insert_memory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    m: &NewMemory,
) -> anyhow::Result<Memory> {
    let now = Utc::now();
    let row = sqlx::query(&format!(
        "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
         sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, \
         fired_at, occurred_at, pinned)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULL, $12, $13, $14, $15, $16)
         RETURNING {MEMORY_COLS}"
    ))
    .bind(new_ulid())
    .bind(m.type_.as_str())
    .bind(&m.scope)
    .bind(&m.title)
    .bind(&m.body)
    .bind(m.confidence)
    .bind(m.status.as_str())
    .bind(Json(m.tags.clone()))
    .bind(Json(m.sources.clone()))
    .bind(now)
    .bind(now)
    // 入参经 Lingtai::add 单点归一（自产物解析必成）
    // ——防御性 ok() 仅在绕过门面的残态下落 NULL（永续），与 sqlite
    // 落库串同形（双后端铁则）。
    .bind(
        m.expires_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
    )
    // trigger_at/fired_at 同款防御性绑定（写入面 wire
    // 恒经门面归一/校验；绕过残态落 NULL = 普通记忆，不静默换形态）
    .bind(
        m.trigger_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
    )
    .bind(
        m.fired_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
    )
    .bind(occurred_dt(m, now)?)
    .bind(m.pinned.unwrap_or(false))
    .fetch_one(&mut **tx)
    .await
    .context("insert memory in tx")?;
    row_to_memory(&row)
}

/// 版本链上是否有提案行的应用归档快照（reason = 保留 reason，只有 apply 事务写它）。
async fn chain_has_applied_snapshot(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
) -> anyhow::Result<bool> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM memory_versions WHERE memory_id = $1 AND reason = $2)",
    )
    .bind(id)
    .bind(lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED)
    .fetch_one(&mut **tx)
    .await
    .context("check applied snapshot in version chain")
}

/// 批准面的提案内容版本前置条件（apply 事务内、已应用守卫之后、目标读之前）：期望值 ≠
/// 提案行链上最新快照号 → `Stale`；负数 → `Invalid`；`None` 不比对。调用方已持提案行的
/// 行锁——比对与写入同一临界域（SQLite 版在连接互斥内读同一个数）。
async fn check_proposal_version(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    proposal_id: &str,
    expected: Option<i64>,
) -> anyhow::Result<()> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected < 0 {
        return Err(CoreError::Invalid(negative_proposal_version_msg(expected)).into());
    }
    let latest: i64 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version_no), 0) FROM memory_versions WHERE memory_id = $1",
    )
    .bind(proposal_id)
    .fetch_one(&mut **tx)
    .await
    .context("latest proposal version")?;
    if expected != latest {
        return Err(CoreError::Stale(stale_proposal_msg(proposal_id, expected, latest)).into());
    }
    Ok(())
}

/// 受检的快照入口：保留 reason 是提案行「已应用」的事实源，只有 apply 事务写得到
/// ——通用写面（更新 / 状态翻转 / 回滚 / 矛盾裁决）带上它即拒（`Invalid`，与服务层
/// 守卫同文案），行与版本链不动；apply 尾段走不受检内核 [`snapshot_old_version_unchecked`]。
pub(super) async fn snapshot_old_version(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<Snapshoted> {
    if reason == lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED {
        return Err(CoreError::Invalid(lingtai_types::reasons::reserved_reason_msg(reason)).into());
    }
    snapshot_old_version_unchecked(tx, id, actor, reason, now).await
}

/// 不受检的快照内核：调用方只有本文件的受检入口与 apply 事务尾段。
/// 行读取带 `FOR UPDATE`：写方在 memory 行上串行化，杜绝池化连接下 version_no 的
/// 并发双发（SQLite 版由单连接互斥天然保证）；返回值见 [`Snapshoted`]。
async fn snapshot_old_version_unchecked(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<Snapshoted> {
    let row = sqlx::query(&format!(
        "SELECT {MEMORY_COLS} FROM memories WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("lock and fetch memory for snapshot")?;
    let old = row
        .map(|r| row_to_memory(&r))
        .transpose()?
        .ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
    let version_no: i64 = sqlx::query(
        "SELECT COALESCE(MAX(version_no), 0) + 1 FROM memory_versions WHERE memory_id = $1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .context("next version_no")?
    .try_get(0)
    .context("next version_no")?;
    sqlx::query(
        "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(version_no)
    .bind(memory_snapshot_json(&old)?)
    .bind(actor)
    .bind(reason)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("insert version snapshot")?;
    // 状态与提案位先从旧行取出来（MemoryStatus 不是 Copy），旧行本体整份带出
    let status = old.status.clone();
    let is_proposal = lingtai_types::model::proposal_kind_of(&old.sources).is_some();
    Ok(Snapshoted {
        status,
        version_no,
        is_proposal,
        memory: old,
    })
}

/// 列表/计数/facet 共用的 MemQuery 装配 + WHERE 构造（单源
/// [`query_ir::build_memories_where`] PgDialect——谓词栈三消费面完全
/// 同栈）。`source_prefix` 由窄查询调用方传入（宽栈恒 None）。
#[allow(clippy::too_many_arguments)]
pub(super) fn pg_where_clause<'a>(
    type_: Option<&'a [MemoryType]>,
    status: Option<&'a MemoryStatus>,
    scope: Option<&'a [String]>,
    not_type: Option<&'a [MemoryType]>,
    not_scope: Option<&'a [String]>,
    tags: Option<&'a [String]>,
    source_prefix: Option<&'a str>,
    view: Option<&'a ScopeView>,
    range: Option<&'a TimeRange>,
    exclude_expired: bool,
    pinned: Option<bool>,
) -> anyhow::Result<(String, Vec<crate::query_ir::BoundArg>)> {
    // scope 段逐段归一（尾星语法；列表化——任一段纯星 Invalid；
    // A7 not_scope 同归一）
    let sels: Option<Vec<ScopeSel>> = match scope {
        Some(segs) => Some(crate::query_ir::parse_scope_sels(segs)?),
        None => None,
    };
    let not_sels: Option<Vec<ScopeSel>> = match not_scope {
        Some(segs) => Some(crate::query_ir::parse_scope_sels(segs)?),
        None => None,
    };
    let mq = crate::query_ir::MemQuery {
        types: type_,
        not_types: not_type,
        status,
        scopes: sels.as_deref(),
        not_scopes: not_sels.as_deref(),
        tags,
        source_prefix,
        view,
        range,
        exclude_expired,
        pinned,
    };
    Ok(crate::query_ir::build_memories_where(
        &mq,
        &crate::query_ir::PgDialect,
    ))
}

/// IR 绑定参数 → sqlx 查询（列表/计数/facet 三面共用映射——绑定序 =
/// 占位编号序）。
pub(super) fn pg_bind_args<'q>(
    mut q: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    ir_binds: &'q [crate::query_ir::BoundArg],
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    for a in ir_binds {
        q = match a {
            crate::query_ir::BoundArg::Text(s) => q.bind(s.clone()),
            crate::query_ir::BoundArg::Int(i) => q.bind(*i),
            crate::query_ir::BoundArg::DateTime(dt) => q.bind(*dt),
        };
    }
    q
}

/// `NewMemory.occurred_at` → TIMESTAMPTZ 绑定值（INSERT 两口共用）：`Some`
/// 入参经 `Lingtai::add` 归一（解析必成、微秒已钉）；`None` = 创建时刻
/// （与 created_at 同值）。绕过门面直调的坏串 fail-closed（`Invalid`，
/// 不再静默回落 now——R-J-23）；成功解析也截到微秒（与 sqlite 落库串
/// 同形，双后端铁则）。
fn occurred_dt(m: &NewMemory, now: DateTime<Utc>) -> anyhow::Result<DateTime<Utc>> {
    match m.occurred_at.as_deref() {
        None => Ok(now),
        Some(raw) => {
            let t = chrono::DateTime::parse_from_rfc3339(raw)
                .map_err(|e| CoreError::Invalid(format!("occurred_at must be RFC3339: {e}")))?;
            let micros = t.timestamp_subsec_nanos() / 1_000 * 1_000;
            Ok(
                chrono::DateTime::<Utc>::from_timestamp(t.timestamp(), micros)
                    .ok_or_else(|| CoreError::Invalid("occurred_at out of range".to_string()))?
                    .with_timezone(&Utc),
            )
        }
    }
}

/// 行 → Memory（tags/sources 为 JSONB；type/status 坏值 → CoreError::Invalid，
/// 时间列 timestamptz → RFC3339 9 位定长字符串）。
pub(super) fn row_to_memory(r: &sqlx::postgres::PgRow) -> anyhow::Result<Memory> {
    let type_s: String = r.try_get("type").context("decode memories.type")?;
    let status_s: String = r.try_get("status").context("decode memories.status")?;
    let tags: Vec<String> = r
        .try_get::<Json<Vec<String>>, _>("tags")
        .map_err(|e| CoreError::Invalid(format!("bad tags json: {e}")))?
        .0;
    let sources: Vec<String> = r
        .try_get::<Json<Vec<String>>, _>("sources")
        .map_err(|e| CoreError::Invalid(format!("bad sources json: {e}")))?
        .0;
    let created_at = ts_str(
        &r.try_get::<DateTime<Utc>, _>("created_at")
            .context("decode memories.created_at")?,
    );
    Ok(Memory {
        id: r.try_get("id").context("decode memories.id")?,
        type_: MemoryType::from_str(&type_s)?,
        scope: r.try_get("scope").context("decode memories.scope")?,
        title: r
            .try_get::<Option<String>, _>("title")
            .context("decode memories.title")?,
        body: r.try_get("body").context("decode memories.body")?,
        confidence: r
            .try_get("confidence")
            .context("decode memories.confidence")?,
        status: MemoryStatus::from_str(&status_s)?,
        tags,
        sources,
        created_at: created_at.clone(),
        modified_at: ts_str(
            &r.try_get::<DateTime<Utc>, _>("modified_at")
                .context("decode memories.modified_at")?,
        ),
        last_accessed_at: r
            .try_get::<Option<DateTime<Utc>>, _>("last_accessed_at")
            .context("decode memories.last_accessed_at")?
            .map(|dt| ts_str(&dt)),
        expires_at: r
            .try_get::<Option<DateTime<Utc>>, _>("expires_at")
            .context("decode memories.expires_at")?
            .map(|dt| ts_str(&dt)),
        trigger_at: r
            .try_get::<Option<DateTime<Utc>>, _>("trigger_at")
            .context("decode memories.trigger_at")?
            .map(|dt| ts_str(&dt)),
        fired_at: r
            .try_get::<Option<DateTime<Utc>>, _>("fired_at")
            .context("decode memories.fired_at")?
            .map(|dt| ts_str(&dt)),
        occurred_at: r
            .try_get::<Option<DateTime<Utc>>, _>("occurred_at")
            .context("decode memories.occurred_at")?
            .map(|dt| ts_str(&dt))
            .unwrap_or(created_at),
        pinned: r
            .try_get::<bool, _>("pinned")
            .context("decode memories.pinned")?,
    })
}
