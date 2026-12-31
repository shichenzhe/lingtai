//! memories 域 DAO（sqlite 侧真体）。镜像：`pg/memories.rs`
use super::*;

impl SqliteStore {
    /// 新增记忆（先校验），生成 ULID id 与 created_at/modified_at；last_accessed_at 置 NULL。
    pub(crate) fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        m.validate()?;
        let conn = self.inner.conn.lock().unwrap();
        insert_memory_row(&conn, m)
    }

    /// 按 id 读取记忆；命中时顺带刷新 last_accessed_at（返回值含刷新后的时间）。
    pub(crate) fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE memories SET last_accessed_at = ?1 WHERE id = ?2",
            params![now_rfc3339(), id],
        )?;
        if n == 0 {
            return Ok(None);
        }
        conn.query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .map(Some)
        .map_err(Into::into)
    }

    /// 按 id 原样读取（不触 last_accessed_at——授权探查与检索回表的无副作用读）。
    pub(crate) fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .optional()
        .map_err(Into::into)
    }

    /// 批量回写 last_accessed_at = now（检索命中路径的异步回写）。
    /// 空切片空转（不构造 `IN ()`）；未命中 id 静默（幂等，不构成错误）。
    pub(crate) fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!("UPDATE memories SET last_accessed_at = ? WHERE id IN ({placeholders})");
        let mut vals: Vec<String> = Vec::with_capacity(ids.len() + 1);
        vals.push(now_rfc3339());
        vals.extend(ids.iter().cloned());
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(&sql, rusqlite::params_from_iter(vals))?;
        Ok(())
    }

    /// 整体更新：同一事务内先把旧行快照写入 memory_versions（version_no 递增），再改写全部内容字段。
    ///
    /// TOCTOU 收口：archived 守卫下沉进 UPDATE 的 WHERE 原子
    /// 判定——行已归档而本次写会把状态带离 archived（调用方在 get 后被并发
    /// 归档的过期合并值）时拒绝；被拒写连同其版本快照随事务回滚，归档行
    /// 不被复活（归档行离开归档态的正门是 [`SqliteStore::rollback_memory`] 与
    /// [`SqliteStore::restore_archived`]）。携带的
    /// status 与行一致（archived→archived）则照常放行，watch upsert 对已
    /// 归档文件条目的更新依赖此语义。
    /// occurred_at / pinned：None = 保留库内现值（COALESCE），Some = 设值。
    pub(crate) fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        // scope 原样带过（存量带逗号的行）不触逗号禁令：先取行现值再
        // 校验，校验与查行的先后次序不变（行不存在仍由下方快照报
        // NotFound）
        let mut conn = self.inner.conn.lock().unwrap();
        let current_scope = fetch_memory(&conn, id)?.map(|m| m.scope);
        m.validate_on_update(current_scope.as_deref())?;
        let now = now_rfc3339();
        let tx = conn.transaction()?;
        snapshot_old_version(&tx, id, actor, reason, &now)?;
        let n = tx.execute(
            "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, confidence = ?5, \
             status = ?6, tags = ?7, sources = ?8, modified_at = ?9, expires_at = ?10, \
             trigger_at = ?11, fired_at = ?12, occurred_at = COALESCE(?14, occurred_at), \
             pinned = COALESCE(?15, pinned) \
             WHERE id = ?13 AND NOT (status = 'archived' AND ?6 != 'archived')",
            params![
                m.type_.as_str(),
                m.scope,
                m.title,
                m.body,
                m.confidence,
                m.status.as_str(),
                serde_json::to_string(&m.tags)?,
                serde_json::to_string(&m.sources)?,
                now,
                m.expires_at,
                m.trigger_at,
                m.fired_at,
                id,
                m.occurred_at,
                m.pinned
            ],
        )?;
        if n == 0 {
            // 行存在性已由 snapshot_old_version 先行判定（缺失 → NotFound），
            // 到这里 0 行命中只可能是守卫拦下
            return Err(
                CoreError::IllegalTransition(illegal_archived_msg(id, m.status.as_str())).into(),
            );
        }
        let updated =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        tx.commit()?;
        Ok(updated)
    }

    /// 仅改状态：同样先落旧行快照，再改 status 与 modified_at。
    ///
    /// archived 守卫同 [`SqliteStore::update_memory`] 下沉 WHERE（T-C4）：简化状态机
    /// "仅 archived→其他一律拒绝"在写点原子判定（离开归档态走 rollback 或 restore_archived）。
    /// `expected_scope` 前置条件在快照（连接互斥临界域）之后判：不符 `Stale` 零写——
    /// 行在此期间被迁 scope 时调用方的判权已失效。
    pub(crate) fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> anyhow::Result<Memory> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let snapshotted = snapshot_old_version(&tx, id, actor, reason, &now)?;
        if let Some(expected) = expected_scope
            && snapshotted.memory.scope != expected
        {
            return Err(
                CoreError::Stale(stale_scope_msg(id, expected, &snapshotted.memory.scope)).into(),
            );
        }
        let n = tx.execute(
            "UPDATE memories SET status = ?1, modified_at = ?2 \
             WHERE id = ?3 AND NOT (status = 'archived' AND ?1 != 'archived')",
            params![status.as_str(), now, id],
        )?;
        if n == 0 {
            return Err(
                CoreError::IllegalTransition(illegal_archived_msg(id, status.as_str())).into(),
            );
        }
        let updated =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        tx.commit()?;
        Ok(updated)
    }

    /// 列表查询（裁定 R2）：`ORDER BY modified_at DESC, id ASC`（确定性
    /// ——id 作并列次序键），limit 用 SQL LIMIT、offset 用 SQL OFFSET
    /// （分页窗口，T-B1 为 gen/watch 拉全量铺路；offset 缺省语义 = 0）；
    /// 过滤参数为 None 时不参与过滤。not_type/not_scope NOT
    /// 排除下推（语义见 trait 面 [`StoreBackend::list_memories`]）。
    /// core 门面过渡面（批 5 门面退役后收敛）。
    #[allow(clippy::too_many_arguments)]
    pub fn list_memories(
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
    }

    /// 列表实现（全入口共用：`list_memories` / trait `list_memories_ranged`）。
    ///
    /// 可见性谓词（view = Some 时）拼进 WHERE（四通道，
    /// 与内存版 [`ScopeView::is_visible`] 同语义）——模板视图化：
    /// 子句 = `scope IN (SELECT scope FROM v_scope_visible v WHERE
    /// v.owner = ?u OR v.owner IS NULL)`（单参 u=username；旧双参的
    /// p=`personal:<username>` 由视图通道①截断导出；NULL 哨兵 = 档位
    /// 通道的 owner 无关行）。视图 DDL 单源 [`VIEW_SCOPE_VISIBLE`]
    /// （本人库判主：精确命中两段，或 `personal:<me>:` 冒号后继 =
    /// 三段项目子 scope 归首段 owner）。四通道：① 本人
    /// personal 精确/子树；② 显式 ACL 行精确命中（行 > 档位）；
    /// ③ 成员通道（team_members 子查询，scope 落在本人任一成员根子树）；
    /// ④ 档位收紧（scope_meta private 反连接——`substr(scope, 1, 9)
    /// <> 'personal:'` 收紧 personal 豁免，本人/显式行通道先判不受档位
    /// 影响）；⑤ 其余可见（internal 兜底 = 现状）。
    ///
    /// 子树匹配安全前提：③④ 的子树匹配用
    /// substr 字节序等值（根前缀等值 + 后随分隔符 `:` 单字符，与 personal
    /// 通道同口径）——根白名单 `_` 合法（valid_username 放行），若
    /// 走 LIKE 则 `_` 单字符通配会过匹配异团队根（fail-open 越权可见），
    /// substr 等值下通配符语义整体不适用；`%` 与冒号被白名单禁除
    /// （team_members.team / scope_meta.scope 写入面契约，serve 写入面收口；
    /// 行契约见 [`TeamMemberRow`] / [`ScopeMetaRow`]：均为两段根全形——档位
    /// 行的两段根形态同时保证 SQL 子树判定与内存版 `two_seg_root` 判定
    /// 同构）。personal 通道判主
    /// 仍用 substr 等值比较：SQLite 的 LIKE 对 ASCII
    /// 大小写不敏感，`NOT LIKE 'personal:%'` 会把 `Personal:alice` 等混合
    /// 大小写 scope 误判为私有过度收口；substr 等值在两后端同为逐字节
    /// 精确比较，双后端语料测试锁定（批 3 起同款匹配收进视图，本函数
    /// 零模板正文）。全程参数化（可见性子句单参 u，视图子查询零 Rust
    /// 拼接），无注入面（preflight A1）。
    ///
    /// scope 段可携带尾星前缀语法（`team:eng*`）——前缀
    /// 段走 `substr(scope, 1, ?n) = ?m`（?n = 前缀字符窗宽、?m = 前缀；
    /// substr 取字符窗、等值按 BINARY 逐字节，与 [`ScopeSel::matches`]
    /// 同口径）；纯星（空前缀）经 [`ScopeSel::parse`] 拒绝（Invalid）。
    ///
    /// `type_`/`scope` 列表化——`type IN (?,…)`（占位符
    /// 数随列表）与 `(scope = ? OR substr(…) = ? OR …)` 段列表 OR 组合，
    /// 全参数化占位符（无值拼接）；字段内列表 = OR、跨字段 = AND、
    /// `None` = 不过滤；空列表 = 诚实 IN 空集（恒假子句 `0`）。占位符
    /// 按子句出现
    /// 顺序逐个编号（绑定序 = 编号序；可见性/时间参数按编号多处复用）。
    ///
    /// 发生时间闭区间（缺值回落 `created_at`，[`TimeRange`]）
    /// 下推进 WHERE——TEXT 列按库内规范形态（定宽纳秒 + Z）字典序比较
    /// = 时间序，界值由 [`TimeRange`] 归一成同形态后传入（+08:00 与 Z
    /// 同时刻同谓词）；与既有过滤栈 AND 组合，分页窗口在全部谓词过滤后
    /// 的行集上取（分页精确，同裁定）。range = None 时该谓词不
    /// 参与（零漂移）。
    /// `not_type`/`not_scope` NOT 排除下推——`type NOT IN (?,…)`
    /// 与 scope 段列表 OR 的否定外裹 `NOT (scope = ? OR substr(…) = ? …)`
    /// （段语法与正面完全一致：精确段等值 / 前缀段 substr 字符窗等值，
    /// 任一段纯星 Invalid 上抛）；None/空列表 = 不排除（否定空集恒真，
    /// 子句省略——与正面空列表恒假 `0` 互为镜像）。与全部既有谓词 AND
    /// 组合。14 参（含 self）见 trait 面同名方法的 allow 注记。
    /// 批 3 起 WHERE 构造单源在 [`crate::query_ir::build_memories_where`]
    /// （方言差异面 = [`crate::query_ir::Dialect`]），本函数保留行映射/
    /// 执行/分页窗口。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list_memories_ranged(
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
        use rusqlite::types::Value as Sv;
        // scope 段逐段归一（尾星语法；列表化——任一段纯星 Invalid；
        // A7 not_scope 同归一）与 WHERE 构造单源 mem_where_clause
        let (where_clause, ir_binds) = mem_where_clause(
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
        let lim = crate::query_ir::SqliteDialect.placeholder(base + 1);
        let off = crate::query_ir::SqliteDialect.placeholder(base + 2);
        // vis/time 片段以 " AND" 起头：全空 = 无 WHERE；过滤栈空而谓词
        // 在场时以 `WHERE 1=1` 承接（语义不变，纯承接形态）
        let sql = format!(
            "SELECT {MEMORY_COLS} FROM memories{where_clause}
             ORDER BY {} LIMIT {lim} OFFSET {off}",
            order.sql_fragment()
        );
        // 绑定序 = 占位编号序 + 尾部分页两参（u32 与 i64 同 INTEGER 存储）
        let mut binds: Vec<Sv> = sv_binds(&ir_binds);
        binds.push(Sv::Integer(i64::from(limit)));
        binds.push(Sv::Integer(i64::from(offset)));
        let refs: Vec<&dyn rusqlite::ToSql> =
            binds.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), row_to_memory)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 同过滤栈行数计数（trait 面 [`StoreBackend::count_memories_ranged`]）：
    /// WHERE 构造单源 [`query_ir::build_memories_where`]（与列表完全同栈，
    /// 零 limit/offset/order——计数与窗口/排序正交）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn count_memories_ranged(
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
        use rusqlite::types::Value as Sv;
        let (where_clause, ir_binds) = mem_where_clause(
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
        let binds: Vec<Sv> = sv_binds(&ir_binds);
        let refs: Vec<&dyn rusqlite::ToSql> =
            binds.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn.query_row(&sql, refs.as_slice(), |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    /// 可见 scope 去重清单（trait 面 [`StoreBackend::distinct_scopes`]）：
    /// MemQuery 只装 view 谓词（行级可见性是 facet 的正确边界——不可见
    /// scope 不入候选），`SELECT DISTINCT scope` 字典序截 limit。
    pub(crate) fn distinct_scopes(
        &self,
        view: Option<&ScopeView>,
        limit: u32,
    ) -> anyhow::Result<Vec<String>> {
        use rusqlite::types::Value as Sv;
        let (where_clause, ir_binds) = mem_where_clause(
            None, None, None, None, None, None, None, view, None, false, None,
        )?;
        let base = ir_binds.len();
        let lim = crate::query_ir::SqliteDialect.placeholder(base + 1);
        let sql = format!(
            "SELECT DISTINCT scope FROM memories{where_clause} ORDER BY scope ASC LIMIT {lim}"
        );
        let mut binds: Vec<Sv> = sv_binds(&ir_binds);
        binds.push(Sv::Integer(i64::from(limit)));
        let refs: Vec<&dyn rusqlite::ToSql> =
            binds.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub(crate) fn list_memories_by_source(
        &self,
        source_prefix: &str,
        view: Option<&ScopeView>,
        status: Option<&MemoryStatus>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        use rusqlite::types::Value as Sv;
        let (where_clause, ir_binds) = mem_where_clause(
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
        let lim = crate::query_ir::SqliteDialect.placeholder(base + 1);
        let off = crate::query_ir::SqliteDialect.placeholder(base + 2);
        let sql = format!(
            "SELECT {MEMORY_COLS} FROM memories{where_clause}
             ORDER BY id ASC LIMIT {lim} OFFSET {off}"
        );
        let mut binds: Vec<Sv> = sv_binds(&ir_binds);
        binds.push(Sv::Integer(i64::from(limit)));
        binds.push(Sv::Integer(i64::from(offset)));
        let refs: Vec<&dyn rusqlite::ToSql> =
            binds.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(refs.as_slice(), row_to_memory)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 版本链（version_no, actor, reason, at），按 version_no 升序；
    /// 该记忆尚无快照时返回空（不报 NotFound）。
    pub(crate) fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT version_no, actor, reason, at, snapshot FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )?;
        let rows = stmt.query_map(params![id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// as-of 历史读（sync 内核）：`SELECT snapshot, at,
    /// version_no` 按 version_no 升序取链，第一条 `at > T` 的快照直取
    /// （严格大于：T == at(vK) → v_{K+1}；T < at(v1) → v1 初态）；全部
    /// `at <= T`（或空链）→ 当前行。RFC3339 纳秒定宽串：字典序 = 时间序
    /// （[`now_rfc3339`] 同口径），免解析。quiet 纪律：当前行路径内联
    /// [`SqliteStore::get_memory_quiet`] 的同款 SELECT（连接锁已持有，
    /// 不自调 async 包装口——`list_versions` 同款锁纪律）。
    pub(crate) fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        ensure_asof_input(id, at)?;
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT snapshot, at, version_no FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )?;
        let rows: Vec<(String, String, i64)> = {
            let mapped = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        };
        drop(stmt);
        // version_no 升序扫描，命中即最老合格快照（快照 N = 第 N 次变更前
        // 状态——at(vK) 时刻的第 K 次变更已发生，故取 v_{K+1}）
        for (snap, snap_at, version_no) in &rows {
            if snap_at.as_str() > at {
                return parse_snapshot_full(snap).map(|m| Some((m, Some(*version_no))));
            }
        }
        // 全部快照 at <= T（或空链）→ 当前行（quiet：内联同款 SELECT）
        conn.query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .optional()
        .map_err(Into::into)
        .map(|m| m.map(|mem| (mem, None)))
    }

    /// 回滚到指定版本：读目标快照（缺失 → NotFound）→ 快照当前行 → 整体覆盖（含 status）→
    /// 落 `memories.rolled_back`。期望值过期 → Stale、已应用的提案行要离开归档态 →
    /// IllegalTransition：都在写回之前判，事务随早退回滚；语义见 trait 文档。返回回滚后的
    /// 行、事务内被快照的旧行（同一份）与这一行有没有向量行。
    pub(crate) fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<RolledBack> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let snap: String = tx
            .query_row(
                "SELECT snapshot FROM memory_versions WHERE memory_id = ?1 AND version_no = ?2",
                params![id, version_no],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("memory {id} version {version_no}")))?;
        let snapshotted = snapshot_old_version(
            &tx,
            id,
            actor,
            &format!("rollback to version {version_no}"),
            &now,
        )?;
        // 前置条件在写回之前判：期望值 ≠ 链上最新快照号 → Stale。这次写入的快照号减一就是
        // 最新号——它由上面那句在同一把互斥锁内读出，不加查询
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
            && chain_has_applied_snapshot(&tx, id)?
        {
            return Err(CoreError::IllegalTransition(applied_proposal_final_msg(id)).into());
        }
        tx.execute(
            "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, confidence = ?5, \
             status = ?6, tags = ?7, sources = ?8, created_at = ?9, modified_at = ?10, \
             occurred_at = COALESCE(?12, occurred_at), pinned = COALESCE(?13, pinned) \
             WHERE id = ?11",
            params![
                MemoryType::from_str(&s.r#type)?.as_str(),
                s.scope,
                s.title,
                s.body,
                s.confidence,
                MemoryStatus::from_str(&s.status)?.as_str(),
                serde_json::to_string(&s.tags)?,
                serde_json::to_string(&s.sources)?,
                s.created_at,
                now,
                id,
                s.occurred_at,
                s.pinned
            ],
        )?;
        let updated =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        // 审计事件与回滚同一事务；id 在 conn 锁内生成（与 append_event 同临界域）
        tx.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                monotonic_event_ulid(),
                crate::backend::EVENT_MEMORIES_ROLLED_BACK,
                actor,
                serde_json::json!({
                    "memory_id": id,
                    "version_no": version_no,
                    "from_status": snapshotted.status.as_str(),
                    "to_status": updated.status.as_str(),
                })
                .to_string(),
                now_rfc3339()
            ],
        )
        .context("insert memories.rolled_back")?;
        // 向量不随回滚变，读在事务里哪一步都一样：vec0 虚表按 memory_id 等值取（与写形态
        // `UPDATE mem_vec … WHERE memory_id = ?1` 同一条访问路径）
        let has_vector = tx
            .query_row(
                "SELECT memory_id FROM mem_vec WHERE memory_id = ?1",
                params![id],
                |_r| Ok(()),
            )
            .optional()
            .context("check vector row for rollback")?
            .is_some();
        tx.commit()?;
        Ok(RolledBack {
            memory: updated,
            previous: snapshotted.memory,
            has_vector,
        })
    }

    /// 归档行的恢复转移：读行（缺失 → NotFound）→ 非 archived 拒（零写）→ 快照归档行 → 前置条件比对（Stale）
    /// → 已应用守卫（IllegalTransition）→ 目标状态取自版本链 → 只翻 status → 落 `memories.restored`；拒绝都在写之前判、
    /// 事务随早退回滚。返回恢复后的行、事务内被快照的归档行（同一份）与这一行有没有向量行；语义见 trait 文档。
    pub(crate) fn restore_archived(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> anyhow::Result<Restored> {
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // 锁行并读：整段在连接互斥内，这一读就是「行锁」——读到归档态之后没有并发写者能改它
        let row =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        if row.status != MemoryStatus::Archived {
            return Err(
                CoreError::IllegalTransition(not_archived_msg(id, row.status.as_str())).into(),
            );
        }
        // now 取在行锁之后：锁前取的话，等锁期间提交的归档态编辑会比恢复写下的 modified_at 还晚
        let now = now_rfc3339();
        let snapshotted = snapshot_old_version(
            &tx,
            id,
            actor,
            crate::backend::RESTORE_FROM_ARCHIVE_REASON,
            &now,
        )?;
        // 前置条件在行锁之后比对、不加查询：期望值 ≠ 链上最新快照号 → Stale（回滚同款）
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
        if snapshotted.is_proposal && chain_has_applied_snapshot(&tx, id)? {
            return Err(CoreError::IllegalTransition(applied_proposal_final_msg(id)).into());
        }
        let mut stmt = tx.prepare(
            "SELECT snapshot FROM memory_versions
             WHERE memory_id = ?1 AND version_no < ?2 ORDER BY version_no DESC",
        )?;
        let snapshots_desc = stmt
            .query_map(params![id, snapshotted.version_no], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        let target = restore_target_status(&snapshots_desc)
            .with_context(|| format!("restore target of memory {id}"))?;
        let n = tx.execute(
            "UPDATE memories SET status = ?1, modified_at = ?2 WHERE id = ?3 AND status = 'archived'",
            params![target.as_str(), now, id],
        )?;
        if n == 0 {
            // 守卫下沉 WHERE（与 set_status 同款）：到这里 0 行命中只可能是行已不在归档态——
            // 重读现值归因
            let cur = fetch_memory(&tx, id)?
                .ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
            return Err(
                CoreError::IllegalTransition(not_archived_msg(id, cur.status.as_str())).into(),
            );
        }
        let updated =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        // 审计事件与恢复同一事务；id 在 conn 锁内生成（与 append_event 同临界域）
        tx.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                monotonic_event_ulid(),
                crate::backend::EVENT_MEMORIES_RESTORED,
                actor,
                serde_json::json!({
                    "memory_id": id,
                    "from_status": snapshotted.status.as_str(),
                    "to_status": updated.status.as_str(),
                })
                .to_string(),
                now_rfc3339()
            ],
        )
        .context("insert memories.restored")?;
        // 向量不随恢复变，读在事务里哪一步都一样：vec0 虚表按 memory_id 等值取
        let has_vector = tx
            .query_row(
                "SELECT memory_id FROM mem_vec WHERE memory_id = ?1",
                params![id],
                |_r| Ok(()),
            )
            .optional()
            .context("check vector row for restore")?
            .is_some();
        tx.commit()?;
        Ok(Restored {
            memory: updated,
            previous: snapshotted.memory,
            has_vector,
        })
    }

    /// edit 提案：单事务——读目标 → 校验（active /
    /// 非提案行）→ 合并 patch 成提案 NewMemory（未传字段继承目标）→
    /// validate → 单开提案检查（json_each 精确等值双前缀、同 scope）→ 插提案行。
    pub(crate) fn propose_memory_edit(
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
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let target = fetch_memory(&tx, target_id)?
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
        let open: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' AND m.scope = ?3 \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je WHERE je.value IN (?1, ?2)))",
            params![edit_ptr, dep_ptr, target.scope],
            |r| r.get(0),
        )?;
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
        let row = insert_memory_row(&tx, &proposal)?;
        tx.commit()?;
        Ok(row)
    }

    /// deprecate 提案：同 propose_memory_edit 的校验/互斥
    /// 链，type=feedback、title 合成、body=reason、
    /// sources=[lt:deprecate:<target>]。
    pub(crate) fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let target = fetch_memory(&tx, target_id)?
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
        let open: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' AND m.scope = ?3 \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je WHERE je.value IN (?1, ?2)))",
            params![edit_ptr, dep_ptr, target.scope],
            |r| r.get(0),
        )?;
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
        let row = insert_memory_row(&tx, &proposal)?;
        tx.commit()?;
        Ok(row)
    }

    /// 批准 apply：单事务——pending 校验 → 指针解析 → 已应用守卫 → 提案内容版本前置条件 →
    /// 同 scope 守卫 → archived 守卫 → 置顶前置条件 → 改写目标 → 提案行归档；各道的语义
    /// 与双后端等价口径见 docs/architecture.md §8.2。
    pub(crate) fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
        expected_target_pinned: Option<bool>,
        expected_proposal_version: Option<i64>,
    ) -> anyhow::Result<Memory> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let proposal = fetch_memory(&tx, proposal_id)?
            .ok_or_else(|| CoreError::NotFound(format!("memory {proposal_id}")))?;
        if proposal.status != MemoryStatus::Pending {
            return Err(CoreError::IllegalTransition(format!(
                "proposal {proposal_id} is not pending (got {})",
                proposal.status.as_str()
            ))
            .into());
        }
        let (kind, target_id) = proposal_kind_of(&proposal.sources).ok_or_else(|| {
            anyhow::Error::new(CoreError::IllegalTransition(format!(
                "memory {proposal_id} carries no proposal pointer"
            )))
        })?;
        // 已应用守卫：提案行的版本链上已有 apply 事务归档它时落的保留 reason 快照，就不再
        // 批准——判在任何写入之前、不取锁（依据与并发双发的落点见 docs/architecture.md §8.2）
        if chain_has_applied_snapshot(&tx, proposal_id)? {
            return Err(
                CoreError::IllegalTransition(applied_proposal_reapply_msg(proposal_id)).into(),
            );
        }
        // 提案内容版本前置条件：连接互斥内读链上最新快照号比对（比对与后面的写在同一临界域）
        check_proposal_version(&tx, proposal_id, expected_proposal_version)?;
        let target = fetch_memory(&tx, &target_id)?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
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
        // rollback_memory 与 restore_archived 两个正门，通用状态路径照旧 422）；edit 的改写 UPDATE
        // 同款守卫下沉 WHERE（T-C4 形态）作纵深防御。
        if target.status == MemoryStatus::Archived {
            return Err(CoreError::IllegalTransition(format!(
                "proposals apply to active memories, got {} (memory {target_id})",
                target.status.as_str()
            ))
            .into());
        }
        // 置顶前置条件（知情确认）：期望态与目标现值不符即拒——本读之后、
        // UPDATE 之前目标被并发改了置顶位的窗口，由 UPDATE WHERE 的同款
        // 条件关掉（0 行臂重读归因）
        if let Some(expected) = expected_target_pinned
            && target.pinned != expected
        {
            return Err(CoreError::Stale(stale_pinned_msg(&target_id, expected)).into());
        }
        match kind {
            ProposalKind::Edit => {
                // 先快照旧行再整体改写（版本链账目完整）；sources 保目标
                // 自带（不带提案指针），status 保持目标现状。
                snapshot_old_version(&tx, &target_id, actor, reason, &now)?;
                let n = tx.execute(
                    "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, \
                     confidence = ?5, status = ?6, tags = ?7, sources = ?8, modified_at = ?9 \
                     WHERE id = ?10 AND NOT (status = 'archived' AND ?6 != 'archived') \
                     AND (?11 IS NULL OR pinned = ?11)",
                    params![
                        proposal.type_.as_str(),
                        target.scope,
                        proposal.title,
                        proposal.body,
                        proposal.confidence,
                        target.status.as_str(),
                        serde_json::to_string(&proposal.tags)?,
                        serde_json::to_string(&target.sources)?,
                        now,
                        target_id,
                        expected_target_pinned
                    ],
                )?;
                if n == 0 {
                    return Err(apply_update_rejected(
                        &tx,
                        &target_id,
                        target.status.as_str(),
                        expected_target_pinned,
                    )
                    .into());
                }
            }
            ProposalKind::Deprecate => {
                snapshot_old_version(&tx, &target_id, actor, reason, &now)?;
                let n = tx.execute(
                    "UPDATE memories SET status = 'conflict', modified_at = ?1 \
                     WHERE id = ?2 AND status != 'archived' AND (?3 IS NULL OR pinned = ?3)",
                    params![now, target_id, expected_target_pinned],
                )?;
                if n == 0 {
                    return Err(apply_update_rejected(
                        &tx,
                        &target_id,
                        "conflict",
                        expected_target_pinned,
                    )
                    .into());
                }
            }
        }
        // 提案行归档：先快照后改（版本链账目完整）。连接互斥下归档守卫
        // 不会判负（提案行已在同事务校验 pending）。保留 reason 的唯一写入点
        // ——走不受检内核（受检入口对它拒写）。
        snapshot_old_version_unchecked(
            &tx,
            proposal_id,
            actor,
            lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED,
            &now,
        )?;
        tx.execute(
            "UPDATE memories SET status = 'archived', modified_at = ?1 \
             WHERE id = ?2 AND status != 'archived'",
            params![now, proposal_id],
        )?;
        let final_target = fetch_memory(&tx, &target_id)?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        tx.commit()?;
        Ok(final_target)
    }

    /// 最近修改的 `limit` 条 active episodic 记忆（`ORDER BY modified_at
    /// DESC, id ASC`，与 list_memories 同确定性排序）。升级级
    /// （dream upgrade）的扫描窗口：无水位、每轮取最近窗口。
    pub(crate) fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type = ?1 AND status = ?2
             ORDER BY modified_at DESC, id ASC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![
                MemoryType::Episodic.as_str(),
                MemoryStatus::Active.as_str(),
                limit
            ],
            row_to_memory,
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---- prospective memory 四原语（与 PG 逐语义
    //      等价，dual_tests 参数化锁定）----

    /// sources 数组中存在以 `prefix` 开头元素的记忆 id 列表（按 id 升序）。
    /// 幂等判重：以完整 source
    /// `lt:t:<machine>:<date>:<transcript id>` 作 prefix 查是否已编码过。
    /// 用 `json_each` 展开数组 + `substr` 前缀比较（无 LIKE 通配语义，
    /// `_`/`%` 等机器名特殊字符不受影响）。
    pub(crate) fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT m.id FROM memories m, json_each(m.sources) je
             WHERE substr(je.value, 1, length(?1)) = ?1
             ORDER BY m.id ASC",
        )?;
        let rows = stmt.query_map(params![prefix], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// sources 前缀命中的完整记忆行（按 id 升序）：
    /// 软失效联动的目标查询口。前缀比较沿用 [`SqliteStore::memories_by_source`]
    /// 的 substr 等值形态（取字符窗 + BINARY 逐字节等值——不用 LIKE：SQLite
    /// LIKE 对 ASCII 大小写不敏感）；EXISTS 半连接免 DISTINCT。
    pub(crate) fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories m
             WHERE EXISTS (SELECT 1 FROM json_each(m.sources) je
                           WHERE substr(je.value, 1, length(?1)) = ?1)
             ORDER BY m.id ASC"
        ))?;
        let rows = stmt.query_map(params![prefix], row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// by ids 批量取记忆行（图谱查询面节点元数据装配）：动态 IN
    /// 占位，按 id 升序确定性返回；
    /// 不在场的 id 静默缺席（fail-closed 由调用方处理）；空集不触库。
    pub(crate) fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories WHERE id IN ({placeholders}) ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(ids), row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

/// memories 表查询列（顺序与 [`row_to_memory`] 的索引对应；`expires_at`（v21）、
/// `trigger_at`/`fired_at`（v25）、`occurred_at`（v28）、`pinned`（v30）列尾——
/// 所有 memories SELECT 统一经 [`MEMORY_COLS`] 单点附带（同 transcripts 的列尾惯例）。
pub(super) const MEMORY_COLS: &str = "id, type, scope, title, body, confidence, status, tags, sources, \
                           created_at, modified_at, last_accessed_at, expires_at, \
                           trigger_at, fired_at, occurred_at, pinned";

/// 列表/计数/facet 共用的 MemQuery 装配 + WHERE 构造（单源
/// [`query_ir::build_memories_where`]——谓词栈三消费面完全同栈）。
/// `source_prefix` 由窄查询调用方传入（宽栈恒 None）。
#[allow(clippy::too_many_arguments)]
pub(super) fn mem_where_clause<'a>(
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
        &crate::query_ir::SqliteDialect,
    ))
}

/// IR 绑定参数 → rusqlite 值（列表/计数/facet 三面共用映射）。
pub(super) fn sv_binds(ir_binds: &[crate::query_ir::BoundArg]) -> Vec<rusqlite::types::Value> {
    use rusqlite::types::Value as Sv;
    ir_binds
        .iter()
        .map(|a| match a {
            crate::query_ir::BoundArg::Text(s) => Sv::Text(s.clone()),
            crate::query_ir::BoundArg::Int(i) => Sv::Integer(*i),
            // SqliteDialect 时间绑定恒 TEXT；本臂为穷尽性而在——映射回
            // 库内规范纳秒形态（诚实不可达路径）
            crate::query_ir::BoundArg::DateTime(dt) => {
                Sv::Text(dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
            }
        })
        .collect()
}

/// INSERT 一行记忆并返回带 id/时间戳的 Memory（自 add_memory 抽出
/// 供提案行复用；调用方持锁形态自由——`&Connection` 对 `&Transaction`
/// 皆可，Transaction Deref 到 Connection）。写入列与返回值同 add_memory
/// 一致（含 occurred_at 缺省 = 创建时刻）。
pub(crate) fn insert_memory_row(conn: &Connection, m: &NewMemory) -> anyhow::Result<Memory> {
    let id = new_ulid();
    let now = now_rfc3339();
    // 缺省（None）= 创建时刻：与 created_at 同一个 now，导出面据此
    // 判「发生时间 ≠ 创建时间才写键」不误判。Some 串经门面同款归一
    // （微秒钉 + 9 位定长，坏串 Invalid——与 PG 侧 fail-closed 等价，
    // 绕过门面的直调两后端同行为）
    let occurred_at = match m.occurred_at.as_deref() {
        None => now.clone(),
        Some(raw) => crate::backend::normalize_occurred_at(raw)?,
    };
    let pinned = m.pinned.unwrap_or(false);
    conn.execute(
        "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
         sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, \
         fired_at, occurred_at, pinned)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12, ?13, ?14, ?15, ?16)",
        params![
            id,
            m.type_.as_str(),
            m.scope,
            m.title,
            m.body,
            m.confidence,
            m.status.as_str(),
            serde_json::to_string(&m.tags)?,
            serde_json::to_string(&m.sources)?,
            now,
            now,
            m.expires_at,
            m.trigger_at,
            m.fired_at,
            occurred_at,
            pinned
        ],
    )?;
    Ok(Memory {
        id,
        type_: m.type_.clone(),
        scope: m.scope.clone(),
        title: m.title.clone(),
        body: m.body.clone(),
        confidence: m.confidence,
        status: m.status.clone(),
        tags: m.tags.clone(),
        sources: m.sources.clone(),
        created_at: now.clone(),
        modified_at: now,
        last_accessed_at: None,
        expires_at: m.expires_at.clone(),
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
        occurred_at,
        pinned,
    })
}

/// 事务内读取指定记忆行；不存在返回 None。
pub(super) fn fetch_memory(conn: &Connection, id: &str) -> anyhow::Result<Option<Memory>> {
    conn.query_row(
        &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
        params![id],
        row_to_memory,
    )
    .optional()
    .map_err(Into::into)
}

/// archived 守卫拒写消息（api 422 body 与既有 handler 文案同形，T-C4）。
/// pub(crate)：pg.rs 复用同一文案，保证跨后端 422 形状一致。
pub(crate) fn illegal_archived_msg(id: &str, target: &str) -> String {
    format!(
        "memory {id} is archived and cannot become {target}; \
         use rollback to a prior version instead"
    )
}
/// 置顶前置条件拒写消息（api 409 body 文案）：`expected` 是调用方声明的
/// 期望态。pub(crate)：pg 复用同一文案，保证跨后端 409 形状一致。
pub(crate) fn stale_pinned_msg(id: &str, expected: bool) -> String {
    let (actual, want) = if expected {
        ("not pinned", "pinned")
    } else {
        ("pinned", "unpinned")
    };
    format!("memory {id} is {actual}, expected {want}")
}

/// 回滚的前置条件判负文案（REST 409 body）：调用方声明的链上最新快照号与实得值不符——
/// 两个号都给，调用方不必再读一次链。pub(crate)：pg 复用同一文案。
pub(crate) fn stale_rollback_msg(id: &str, expected: i64, actual: i64) -> String {
    format!("memory {id} moved on: latest version is {actual}, expected {expected}")
}

/// 恢复转移的前置条件判负文案（REST 409 body）：与 [`stale_rollback_msg`] 同形另写一句——点名
/// 行、两个号都给、说明什么都没发生。pub(crate)：pg 复用同一文案。
pub(crate) fn stale_restore_msg(id: &str, expected: i64, actual: i64) -> String {
    format!(
        "memory {id} moved on since it was read: latest version is {actual}, expected {expected}; \
         nothing was restored"
    )
}

/// 非 archived 行的恢复拒绝文案（REST 422 body）：恢复只作用于归档行——点名行与实得状态。
/// pub(crate)：pg 复用同一文案。
pub(crate) fn not_archived_msg(id: &str, status: &str) -> String {
    format!("memory {id} is {status}, not archived; only archived rows can be restored")
}

/// 批准面的提案内容版本前置条件判负文案（REST 409 body）：调用方声明的提案行链上最新
/// 快照号（审核时看到的内容版本）与实得值不符——两个号都给。pub(crate)：pg 复用同一文案。
pub(crate) fn stale_proposal_msg(proposal_id: &str, expected: i64, actual: i64) -> String {
    format!(
        "proposal {proposal_id} changed since review: latest version is {actual}, expected {expected}"
    )
}

/// 状态翻转的 scope 前置条件判负文案（REST 409 body）：调用方判权时读到的 scope 与
/// 行锁下的现 scope 不符——两个值都给、说明什么都没发生，调用方重读重判。pub(crate)：
/// pg 复用同一文案。
pub(crate) fn stale_scope_msg(id: &str, expected: &str, actual: &str) -> String {
    format!(
        "memory {id} moved on since it was read: scope is now {actual}, expected {expected}; \
         nothing was changed"
    )
}

/// 批准面的提案内容版本前置条件（apply 事务内、已应用守卫之后、目标读之前）：期望值 ≠
/// 提案行链上最新快照号 → `Stale`；负数 → `Invalid`；`None` 不比对。调用方已在提案行的
/// 锁内（SQLite 连接互斥 / PG 行锁），比对与写入同一临界域。
pub(super) fn check_proposal_version(
    tx: &rusqlite::Transaction<'_>,
    proposal_id: &str,
    expected: Option<i64>,
) -> anyhow::Result<()> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if expected < 0 {
        return Err(CoreError::Invalid(negative_proposal_version_msg(expected)).into());
    }
    let latest: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version_no), 0) FROM memory_versions WHERE memory_id = ?1",
        params![proposal_id],
        |r| r.get(0),
    )?;
    if expected != latest {
        return Err(CoreError::Stale(stale_proposal_msg(proposal_id, expected, latest)).into());
    }
    Ok(())
}

/// 已应用的提案行要回到非归档态的拒绝文案（REST 422 body）：点明撤销去处与「要再改就
/// 新提一条」。pub(crate)：pg 复用同一文案。
pub(crate) fn applied_proposal_final_msg(id: &str) -> String {
    format!(
        "proposal {id} was already applied: it is final and cannot be rolled back to a \
         non-archived state (undo on the target row's version chain; a new change needs a \
         new proposal)"
    )
}

/// 已应用的提案行再次被批准的拒绝文案（REST 422 body）：与
/// [`applied_proposal_final_msg`] 同族——同一个事实、同一个去处，被拒的动作不同。
pub(crate) fn applied_proposal_reapply_msg(id: &str) -> String {
    format!(
        "proposal {id} was already applied: it is final and cannot be applied again \
         (undo on the target row's version chain; a new change needs a new proposal)"
    )
}

/// 提案行与目标不同 scope 的拒绝文案（合法提案行恒落在目标同 scope）。
/// pub(crate)：pg 复用同一文案。
pub(crate) fn cross_scope_proposal_msg(proposal_id: &str, target_id: &str) -> String {
    format!("proposal {proposal_id} cannot target memory {target_id} outside its scope")
}

/// 目标 UPDATE 的 0 行臂归因：置顶前置条件判负（本事务读后目标被并发
/// 改了置顶位——重读现值）→ `Stale`；其余按 archived 守卫（与读后守卫
/// 同文案）。无期望时不重读。
pub(super) fn apply_update_rejected(
    tx: &rusqlite::Transaction<'_>,
    target_id: &str,
    target_status: &str,
    expected: Option<bool>,
) -> CoreError {
    if let Some(expected) = expected
        && let Ok(Some(cur)) = fetch_memory(tx, target_id)
        && cur.pinned != expected
    {
        return CoreError::Stale(stale_pinned_msg(target_id, expected));
    }
    CoreError::IllegalTransition(illegal_archived_msg(target_id, target_status))
}

/// 版本链上是否有提案行的应用归档快照（reason = 保留 reason，只有 apply 事务写它）。
pub(crate) fn chain_has_applied_snapshot(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
) -> anyhow::Result<bool> {
    let hit: i64 = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM memory_versions WHERE memory_id = ?1 AND reason = ?2)",
        params![id, lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED],
        |r| r.get(0),
    )?;
    Ok(hit != 0)
}

/// 版本链快照里的 status（恢复转移取目标状态用）：只认这一个键，其余键的形态不管。快照解不出 JSON、
/// 缺 status、状态串未知都是库里的数据坏了——答裸 anyhow（REST 500，不是任何 CoreError）、不猜。
/// pub(crate)：pg 复用同一判定。
pub(crate) fn snapshot_status(snapshot: &str) -> anyhow::Result<MemoryStatus> {
    let v: serde_json::Value = serde_json::from_str(snapshot).context("parse version snapshot")?;
    let status = v
        .get("status")
        .and_then(|s| s.as_str())
        .with_context(|| "version snapshot has no status".to_string())?;
    match MemoryStatus::from_str(status) {
        Ok(status) => Ok(status),
        Err(_) => Err(anyhow::anyhow!(
            "version snapshot carries an unknown memory status: {status}"
        )),
    }
}

/// 恢复转移的目标状态：`snapshots_desc` 是版本链上恢复自己的快照之前的全部快照、按 version_no 降序——取第一条
/// 状态非 archived 的快照的 status（归档动作自己落的那条就是它：归档时仍在途的提案行回到 pending、conflict 行回到
/// conflict）；没有更早的非 archived 快照（链在它之前为空、或全是归档态）→ active。pub(crate)：pg 复用同一判定。
pub(crate) fn restore_target_status(snapshots_desc: &[String]) -> anyhow::Result<MemoryStatus> {
    for (i, snap) in snapshots_desc.iter().enumerate() {
        let status = snapshot_status(snap)
            .with_context(|| format!("snapshot {} below the restore's own (descending)", i + 1))?;
        if status != MemoryStatus::Archived {
            return Ok(status);
        }
    }
    Ok(MemoryStatus::Active)
}

/// [`snapshot_old_version`] 的返回：被快照旧行的状态、这次写入的快照号、旧行是否带提案指针
/// ——回滚事务的前置条件与终局守卫据以判定，其余调用点不取值；`memory` 是被快照的旧行本体
/// （回滚把它带出事务当 `previous`）。
pub(crate) struct Snapshoted {
    pub(crate) status: MemoryStatus,
    pub(crate) version_no: i64,
    pub(crate) is_proposal: bool,
    pub(crate) memory: Memory,
}

/// 受检的快照入口：保留 reason 是提案行「已应用」的事实源，只有 apply 事务写得到
/// ——通用写面（更新 / 状态翻转 / 回滚 / 矛盾裁决）带上它即拒（`Invalid`，与服务层
/// 守卫同文案），行与版本链不动；apply 尾段走不受检内核 [`snapshot_old_version_unchecked`]。
pub(super) fn snapshot_old_version(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    actor: &str,
    reason: &str,
    now: &str,
) -> anyhow::Result<Snapshoted> {
    if reason == lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED {
        return Err(CoreError::Invalid(lingtai_types::reasons::reserved_reason_msg(reason)).into());
    }
    snapshot_old_version_unchecked(tx, id, actor, reason, now)
}

/// 不受检的快照内核：调用方只有本文件的受检入口与 apply 事务尾段。
fn snapshot_old_version_unchecked(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    actor: &str,
    reason: &str,
    now: &str,
) -> anyhow::Result<Snapshoted> {
    let old = fetch_memory(tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
    let version_no: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version_no), 0) + 1 FROM memory_versions WHERE memory_id = ?1",
        params![id],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            version_no,
            memory_snapshot_json(&old)?,
            actor,
            reason,
            now
        ],
    )?;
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

/// 旧行整体 JSON 快照（Memory 无 serde derive，手工构造）。
/// pub(crate)：pg.rs 复用——版本快照 JSON 形状跨后端逐字一致。
pub(crate) fn memory_snapshot_json(m: &Memory) -> anyhow::Result<String> {
    Ok(serde_json::json!({
        "id": m.id,
        "type": m.type_.as_str(),
        "scope": m.scope,
        "title": m.title,
        "body": m.body,
        "confidence": m.confidence,
        "status": m.status.as_str(),
        "tags": m.tags,
        "sources": m.sources,
        "created_at": m.created_at,
        "modified_at": m.modified_at,
        "last_accessed_at": m.last_accessed_at,
        "occurred_at": m.occurred_at,
        "pinned": m.pinned,
    })
    .to_string())
}

/// [`memory_snapshot_json`] 产物的读取形状（rollback 解析用；id/modified_at/
/// last_accessed_at 不参与覆盖，不在此列）。pub(crate)：pg.rs 复用同形解析。
#[derive(serde::Deserialize)]
pub(crate) struct SnapshotRow {
    pub(crate) r#type: String,
    pub(crate) scope: String,
    pub(crate) title: Option<String>,
    pub(crate) body: String,
    pub(crate) confidence: f64,
    pub(crate) status: String,
    pub(crate) tags: Vec<String>,
    pub(crate) sources: Vec<String>,
    pub(crate) created_at: String,
    /// 业务发生时间：缺键（列落地前的旧 12 键快照）→ None = 回滚保留现值。
    #[serde(default)]
    pub(crate) occurred_at: Option<String>,
    /// 置顶位：缺键（置顶列落地前的旧 13 键快照）→ None = 回滚保留现值。
    #[serde(default)]
    pub(crate) pinned: Option<bool>,
}

/// [`memory_snapshot_json`] 产物的全量读取（as-of 读用）：rollback 的
/// [`SnapshotRow`] 只取 11 字段（id/modified_at/last_accessed_at 不参与
/// 覆盖），as-of 需 14 键全行——独立全解析。必填键缺失或类型不符 →
/// `Invalid`（防脏数据静默成空行）；title / last_accessed_at 为可空键
/// （null 容忍 → None）；tags / sources 缺席容忍为空 Vec。type/status 走
/// `from_str`（坏枚举串 → Invalid）。pub(crate)：pg.rs 复用——跨后端
/// 逐字一致惯例。
pub(crate) fn parse_snapshot_full(s: &str) -> anyhow::Result<Memory> {
    let v: serde_json::Value = serde_json::from_str(s).with_context(|| "快照 JSON 解析失败")?;
    let req = |k: &str| -> anyhow::Result<&str> {
        v.get(k).and_then(serde_json::Value::as_str).ok_or_else(|| {
            anyhow::Error::new(CoreError::Invalid(format!("快照缺必填键或非字符串：`{k}`")))
        })
    };
    let created_at = req("created_at")?.to_string();
    Ok(Memory {
        id: req("id")?.to_string(),
        type_: MemoryType::from_str(req("type")?)?,
        scope: req("scope")?.to_string(),
        title: v
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        body: req("body")?.to_string(),
        confidence: v
            .get("confidence")
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| {
                anyhow::Error::new(CoreError::Invalid(
                    "快照缺必填键或非数值：`confidence`".to_string(),
                ))
            })?,
        status: MemoryStatus::from_str(req("status")?)?,
        tags: serde_json::from_value(v.get("tags").cloned().unwrap_or(serde_json::Value::Null))
            .unwrap_or_default(),
        sources: serde_json::from_value(
            v.get("sources").cloned().unwrap_or(serde_json::Value::Null),
        )
        .unwrap_or_default(),
        created_at: created_at.clone(),
        // 缺键（列落地前的旧 12 键快照）回落快照 created_at——与行读出面同口径
        occurred_at: v
            .get("occurred_at")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(created_at.as_str())
            .to_string(),
        // 缺键（置顶列落地前的旧 13 键快照）= 当时没有置顶
        pinned: v
            .get("pinned")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        modified_at: req("modified_at")?.to_string(),
        last_accessed_at: v
            .get("last_accessed_at")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        expires_at: None,
        // 快照 JSON 携 14 键（expires_at/trigger_at/fired_at 不随快照
        // 走）——trigger/fired 是「活」状态非版本化内容，rollback 不还原
        // （触发周期随回滚归零，与 TTL 位随回滚归永续同口径）。
        trigger_at: None,
        fired_at: None,
    })
}

/// 行 → Memory（tags/sources 列为 JSON 字符串；type/status 坏值映射为 CoreError::Invalid）。
pub(super) fn row_to_memory(r: &rusqlite::Row<'_>) -> rusqlite::Result<Memory> {
    let type_s: String = r.get(1)?;
    let status_s: String = r.get(6)?;
    let tags_s: String = r.get(7)?;
    let sources_s: String = r.get(8)?;
    let created_at: String = r.get(9)?;
    Ok(Memory {
        id: r.get(0)?,
        type_: MemoryType::from_str(&type_s).map_err(|e| from_sql_conv(1, e))?,
        scope: r.get(2)?,
        title: r.get(3)?,
        body: r.get(4)?,
        confidence: r.get(5)?,
        status: MemoryStatus::from_str(&status_s).map_err(|e| from_sql_conv(6, e))?,
        tags: serde_json::from_str(&tags_s)
            .map_err(|e| from_sql_conv(7, CoreError::Invalid(format!("bad tags json: {e}"))))?,
        sources: serde_json::from_str(&sources_s)
            .map_err(|e| from_sql_conv(8, CoreError::Invalid(format!("bad sources json: {e}"))))?,
        created_at: created_at.clone(),
        modified_at: r.get(10)?,
        last_accessed_at: r.get(11)?,
        expires_at: r.get(12)?,
        trigger_at: r.get(13)?,
        fired_at: r.get(14)?,
        // NULL（缺值行）回落 created_at——读出面恒有值
        occurred_at: r.get::<_, Option<String>>(15)?.unwrap_or(created_at),
        pinned: r.get(16)?,
    })
}
