//! 实体图谱域 DAO（sqlite 侧真体）。镜像：`pg/entity_graph.rs`
use super::*;

impl SqliteStore {
    /// 邻居边查询：递归 CTE 下推（SQLite 3.8.3+ `WITH RECURSIVE`，与 PG
    /// 同语法交集——双后端等价）。seed = 触达种子集的边
    /// （depth 1，两侧 `IN` 动态占位）；walk 递归项从走行边的**两侧端点**
    /// （`IN (w.a, w.b)`）接续扩展——canonical 存储序不保证种子端落 a
    /// 列，只从单侧展开会在「种子=字典序大端」时漏掉真正 1 跳邻居的挂边
    /// （T1 评审 Important-1；大端种子用例锁定）；`depth < hops` 钳制
    /// 终止（UNION 行级去重消环的重入行，环不死循环由深度上界保证）；
    /// 末端 JOIN 回 memory_edges 取边负载、DISTINCT 去重边集，
    /// `(src_id, dst_id)` 升序确定性返回。hops 已归一 1..=2（u32 字面
    /// 内插，无注入面）；空种子集不触库（零漂移）。
    pub(crate) fn edges_for(&self, ids: &[String], hops: u32) -> anyhow::Result<Vec<Edge>> {
        ensure_edge_hops(hops)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "WITH RECURSIVE seed(a, b) AS (
               SELECT src_id, dst_id FROM memory_edges
               WHERE src_id IN ({placeholders}) OR dst_id IN ({placeholders})
             ), walk(a, b, depth) AS (
               SELECT a, b, 1 FROM seed
               UNION
               SELECT e.src_id, e.dst_id, w.depth + 1
               FROM memory_edges e JOIN walk w
                 ON e.src_id IN (w.a, w.b) OR e.dst_id IN (w.a, w.b)
               WHERE w.depth < {hops}
             )
             SELECT DISTINCT me.src_id, me.dst_id, me.weight, me.reason, me.created_at
             FROM walk JOIN memory_edges me ON me.src_id = walk.a AND me.dst_id = walk.b
             ORDER BY me.src_id, me.dst_id"
        );
        // 绑定序：src 侧 IN 全量 + dst 侧 IN 全量（占位出现序）
        let mut bind: Vec<&str> = Vec::with_capacity(ids.len() * 2);
        bind.extend(ids.iter().map(String::as_str));
        bind.extend(ids.iter().map(String::as_str));
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_edge)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 同 src 边集全换：单事务内 scope 校验（[`ensure_edge_scopes`]，
    /// 租户口径）→ 按端点删旧（canonical 序下 src 可能落在 dst 列）→
    /// canonical 归一插入新集（幂等：同参重跑同结果）。
    pub(crate) fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> anyhow::Result<()> {
        ensure_edge_input(src_id, edges)?;
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // 端点 scope 预取（单条 IN 查询防 N+1；与写入同事务提交，校验
        // 失败整批回滚。本连接 Mutex 串行化进程内并发；跨进程的写竞态
        // 由 SQLite 库级写锁兜底——与 PG 侧注记同口径的诚实边界）
        let mut endpoints: Vec<&str> = Vec::with_capacity(edges.len() + 1);
        endpoints.push(src_id);
        endpoints.extend(edges.iter().map(|e| e.dst_id.as_str()));
        let scopes = fetch_scope_map(&tx, &endpoints)?;
        ensure_edge_scopes(src_id, edges, |id| scopes.get(id).cloned())
            .map_err(anyhow::Error::new)?;
        tx.execute(
            "DELETE FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
            params![src_id],
        )
        .context("delete touching edges (replace_edges)")?;
        let now = now_rfc3339();
        for e in edges {
            let (s, d) = canonical_edge(src_id, &e.dst_id);
            tx.execute(
                "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![s, d, e.weight, e.reason, now],
            )
            .context("insert edge (replace_edges)")?;
        }
        tx.commit()?;
        Ok(())
    }

    // ---- 实体图谱 DAO（trait 面 docs 见
    // [`StoreBackend::upsert_entity`] 等四法；与 pg.rs 语义等价，dual_tests
    // 参数化锁定） ----

    /// 实体 UPSERT：归一（[`normalize_entity_name`]）→ 校验 → INSERT
    /// ON CONFLICT (scope, name) DO UPDATE（type NULL 填充单调：既有
    /// NULL 采纳新值、已有值不覆盖）→ 同锁内回读 id（conflict 分支的
    /// 落库 id 是既有行 id——SELECT 是唯一诚实源；不用 RETURNING：须
    /// SQLite 3.35+，回读避免抬高下限）。
    pub(crate) fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        let name = normalize_entity_name(name);
        ensure_entity_input(&name, scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO entities (id, name, scope, type, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (scope, name)
               DO UPDATE SET type = COALESCE(entities.type, excluded.type)",
            params![new_ulid(), name, scope, type_, now_rfc3339()],
        )
        .context("upsert entity")?;
        conn.query_row(
            "SELECT id FROM entities WHERE scope = ?1 AND name = ?2",
            params![scope, name],
            |r| r.get(0),
        )
        .context("read back entity id (upsert_entity)")
    }

    /// scope 内实体查询：`names = None` → 全量；`Some` → 归一后动态 IN
    /// 匹配（入参名与写入同归一——防两侧漂移）；`(name, id)` 升序（BINARY
    /// 字节序，与 PG `COLLATE "C"` 对齐）；空名集 → 空集（不触库）。
    pub(crate) fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        match names {
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, name, scope, type, created_at FROM entities
                     WHERE scope = ?1 ORDER BY name ASC, id ASC",
                )?;
                let rows = stmt.query_map(params![scope], row_to_entity)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            Some([]) => Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                let placeholders = vec!["?"; normalized.len()].join(",");
                let sql = format!(
                    "SELECT id, name, scope, type, created_at FROM entities
                     WHERE scope = ? AND name IN ({placeholders})
                     ORDER BY name ASC, id ASC"
                );
                // 绑定序：scope + 归一名集（占位出现序）
                let mut bind: Vec<&str> = Vec::with_capacity(1 + normalized.len());
                bind.push(scope);
                bind.extend(normalized.iter().map(String::as_str));
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_entity)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
        }
    }

    /// by ids 批量取实体行：动态 IN 占位
    /// （[`SqliteStore::memories_by_ids`] 同构），按 id 升序确定性返回；
    /// 不在场的 id 静默缺席（含他 scope 行——scope 过滤下推）；空集不触库。
    /// 入参取 `&[String]`（trait 面 `&[&str]` 经桥接转持有——blocking
    /// pool 闭包 `'static` 界，`memories_by_ids` 桥接同款一次性转换）。
    pub(crate) fn entities_by_ids(
        &self,
        scope: &str,
        ids: &[String],
    ) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, name, scope, type, created_at FROM entities
             WHERE scope = ? AND id IN ({placeholders})
             ORDER BY id ASC"
        ))?;
        // 绑定序：scope + id 集（占位出现序）
        let bind = std::iter::once(scope).chain(ids.iter().map(String::as_str));
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_entity)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 关系写入：单事务内三方 scope 校验（实体两端 + 溯源记忆——与写入
    /// 同事务，校验失败整体回滚；本连接 Mutex 串行进程内并发，跨进程由
    /// SQLite 库级写锁兜底，[`Self::replace_edges`] 同口径的诚实边界）→
    /// INSERT OR IGNORE（四元主键幂等——重复抽取不重复建边）。
    pub(crate) fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        ensure_relation_input(src_id, dst_id, predicate).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let e_scopes = fetch_entity_scope_map(&tx, &[src_id, dst_id])?;
        let m_scope: Option<String> = tx
            .query_row(
                "SELECT scope FROM memories WHERE id = ?1",
                params![source_memory_id],
                |r| r.get(0),
            )
            .optional()
            .context("fetch source memory scope (insert_relation)")?;
        ensure_relation_scopes(
            src_id,
            dst_id,
            source_memory_id,
            scope,
            |id| e_scopes.get(id).cloned(),
            |_| m_scope.clone(),
        )
        .map_err(anyhow::Error::new)?;
        tx.execute(
            "INSERT OR IGNORE INTO entity_relations
             (src_id, dst_id, predicate, source_memory_id, scope, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                src_id,
                dst_id,
                predicate,
                source_memory_id,
                scope,
                now_rfc3339()
            ],
        )
        .context("insert relation")?;
        tx.commit()?;
        Ok(())
    }

    /// 实体邻接关系查询：递归 CTE 下推（[`Self::edges_for`] 同构——seed
    /// 双侧 IN 动态占位、walk 从走行边两侧端点扩展、`depth < hops` 钳制
    /// 终止、末端 JOIN 回表 DISTINCT 去重）。差异面：① scope 过滤**逐步
    /// 下推**（seed / walk / 末端三处 `scope = ?`——跨 scope 实体不可作
    /// 中介）；② 行负载含 predicate / source_memory_id / scope
    /// （四元主键全列排序）；③ 有向行不折叠（邻接发现无向、返回保持
    /// 方向）。hops 已归一 1..=2（u32 字面内插，无注入面）；空种子集
    /// 不触库（零漂移）。
    pub(crate) fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>> {
        ensure_edge_hops(hops).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "WITH RECURSIVE seed(a, b) AS (
               SELECT src_id, dst_id FROM entity_relations
               WHERE scope = ? AND (src_id IN ({placeholders}) OR dst_id IN ({placeholders}))
             ), walk(a, b, depth) AS (
               SELECT a, b, 1 FROM seed
               UNION
               SELECT e.src_id, e.dst_id, w.depth + 1
               FROM entity_relations e JOIN walk w
                 ON e.src_id IN (w.a, w.b) OR e.dst_id IN (w.a, w.b)
               WHERE e.scope = ? AND w.depth < {hops}
             )
             SELECT DISTINCT er.src_id, er.dst_id, er.predicate,
               er.source_memory_id, er.scope, er.created_at
             FROM walk JOIN entity_relations er
               ON er.src_id = walk.a AND er.dst_id = walk.b AND er.scope = ?
             ORDER BY er.src_id, er.dst_id, er.predicate, er.source_memory_id"
        );
        // 绑定序（占位出现序）：seed scope + src 侧 IN 全量 + dst 侧 IN
        // 全量 + walk scope + 末端 scope
        let mut bind: Vec<&str> = Vec::with_capacity(3 + ids.len() * 2);
        bind.push(scope);
        bind.extend(ids.iter().map(String::as_str));
        bind.extend(ids.iter().map(String::as_str));
        bind.push(scope);
        bind.push(scope);
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_relation)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---- entity_aliases 三法；与
    // pg.rs 语义等价，dual_tests 参数化锁定 ----

    /// 实体别名链接：归一（[`normalize_entity_name`]）→ 校验 → 单事务四步
    ///（① canonical 存在性〔同 scope〕② alias 归一后不撞该 scope
    /// 任何 canonical 名〔含自身目标名〕③ 幂等：同 (scope, alias) 同目标
    /// no-op / 异目标 Invalid ④ INSERT——校验不过零写入；本连接 Mutex
    /// 串行进程内并发，跨进程由 SQLite 库级写锁兜底，[`Self::insert_relation`]
    /// 同口径的诚实边界）。UNIQUE(scope, alias) 为库级兜底。
    pub(crate) fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        let alias = normalize_entity_name(alias);
        ensure_alias_input(canonical_id, &alias, scope, source).map_err(anyhow::Error::new)?;
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // ① canonical 存在性（同 scope）：缺行 / 跨 scope 均拒绝
        let canon_scope: Option<String> = tx
            .query_row(
                "SELECT scope FROM entities WHERE id = ?1",
                params![canonical_id],
                |r| r.get(0),
            )
            .optional()
            .context("fetch canonical entity scope (link_entity_alias)")?;
        match canon_scope.as_deref() {
            None => {
                return Err(CoreError::Invalid(format!(
                    "canonical 实体 {canonical_id} 不存在（scope {scope}）"
                ))
                .into());
            }
            Some(s) if s != scope => {
                return Err(CoreError::Invalid(format!(
                    "canonical 实体 {canonical_id} 属 scope {s}，与声明的 scope {scope} \
                     不一致（跨 scope 拒绝，租户口径）"
                ))
                .into());
            }
            _ => {}
        }
        // ② alias 归一后不撞该 scope 任何 canonical 名（别名与 canonical 名
        // 不相交——别名指到两个实体的歧义消不掉；目标自身名在内，自指同拒）
        let clash: Option<String> = tx
            .query_row(
                "SELECT id FROM entities WHERE scope = ?1 AND name = ?2",
                params![scope, alias],
                |r| r.get(0),
            )
            .optional()
            .context("check alias/canonical name collision (link_entity_alias)")?;
        if clash.is_some() {
            return Err(CoreError::Invalid(format!(
                "alias \"{alias}\" 归一后与 scope {scope} 既有 canonical 实体名相撞\
                 （别名与 canonical 名不相交）"
            ))
            .into());
        }
        // ③ 幂等：同 (scope, alias) 已链同目标 → no-op；异目标 → Invalid
        let existing: Option<String> = tx
            .query_row(
                "SELECT canonical_id FROM entity_aliases WHERE scope = ?1 AND alias = ?2",
                params![scope, alias],
                |r| r.get(0),
            )
            .optional()
            .context("check existing alias (link_entity_alias)")?;
        match existing.as_deref() {
            Some(c) if c == canonical_id => {
                tx.commit()
                    .context("commit link_entity_alias (idempotent no-op)")?;
                return Ok(false);
            }
            Some(c) => {
                return Err(CoreError::Invalid(format!(
                    "alias \"{alias}\" 已链到 canonical 实体 {c}，异目标重链拒绝\
                     （幂等口径）"
                ))
                .into());
            }
            None => {}
        }
        // ④ INSERT（小写 ULID id + RFC3339 时间戳，entities 同口径）
        tx.execute(
            "INSERT INTO entity_aliases (id, canonical_id, alias, source, scope, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                new_ulid(),
                canonical_id,
                alias,
                source,
                scope,
                now_rfc3339()
            ],
        )
        .context("insert entity alias")?;
        tx.commit().context("commit link_entity_alias")?;
        Ok(true)
    }

    /// 别名单点解析：入参归一后 `(scope, alias)` 单点查 → canonical_id；
    /// 未命中 None。他 scope 别名不可见。
    pub(crate) fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        let alias = normalize_entity_name(alias);
        ensure_alias_name(&alias).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT canonical_id FROM entity_aliases WHERE scope = ?1 AND alias = ?2",
            params![scope, alias],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// scope 内别名清单：`names = None` → 全量；`Some` → 归一后动态 IN
    /// 匹配（入参与写入同归一）；`(alias, canonical_id)` 升序（BINARY
    /// 字节序，与 PG `COLLATE "C"` 对齐）；空名集 → 空集（不触库）。
    pub(crate) fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        match names {
            None => {
                let mut stmt = conn.prepare(
                    "SELECT alias, canonical_id FROM entity_aliases
                     WHERE scope = ?1 ORDER BY alias ASC, canonical_id ASC",
                )?;
                let rows = stmt.query_map(params![scope], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            Some([]) => Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                let placeholders = vec!["?"; normalized.len()].join(",");
                let sql = format!(
                    "SELECT alias, canonical_id FROM entity_aliases
                     WHERE scope = ? AND alias IN ({placeholders})
                     ORDER BY alias ASC, canonical_id ASC"
                );
                // 绑定序：scope + 归一名集（占位出现序）
                let mut bind: Vec<&str> = Vec::with_capacity(1 + normalized.len());
                bind.push(scope);
                bind.extend(normalized.iter().map(String::as_str));
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(bind), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
        }
    }

    /// 别名拆链（M100）：归一后删 `(scope, alias)` 行——只动旁表，
    /// entities 本体与 relations 不动。返回是否删除了行（false = 不存在）。
    pub(crate) fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        let alias = normalize_entity_name(alias);
        ensure_alias_name(&alias).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM entity_aliases WHERE scope = ?1 AND alias = ?2 AND canonical_id = ?3",
            params![scope, alias, canonical_id],
        )?;
        Ok(n > 0)
    }

    /// 别名全列清单（M100）：`canonical_id = None` → scope 全量；
    /// `Some` → 单实体别名。`(alias, canonical_id)` 升序（BINARY，
    /// 与 PG `COLLATE "C"` 对齐）；created_at TEXT RFC3339 →
    /// `DateTime<Utc>`（fail-closed，[`row_to_edge`] 同口径）。
    pub(crate) fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<AliasRow>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        let (sql, extra): (String, Option<&str>) = match canonical_id {
            Some(_) => (
                "SELECT alias, canonical_id, source, created_at FROM entity_aliases
                 WHERE scope = ?1 AND canonical_id = ?2
                 ORDER BY alias ASC, canonical_id ASC"
                    .into(),
                canonical_id,
            ),
            None => (
                "SELECT alias, canonical_id, source, created_at FROM entity_aliases
                 WHERE scope = ?1
                 ORDER BY alias ASC, canonical_id ASC"
                    .into(),
                None,
            ),
        };
        let mut stmt = conn.prepare(&sql)?;
        let bind: Vec<&str> = match extra {
            Some(cid) => vec![scope, cid],
            None => vec![scope],
        };
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), |r| {
            let created: String = r.get(3)?;
            let created_at = chrono::DateTime::parse_from_rfc3339(&created)
                .map_err(|e| {
                    rusqlite::Error::FromSqlConversionFailure(
                        3,
                        rusqlite::types::Type::Text,
                        Box::new(e),
                    )
                })?
                .with_timezone(&chrono::Utc);
            Ok(AliasRow {
                alias: r.get(0)?,
                canonical_id: r.get(1)?,
                source: r.get(2)?,
                created_at,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

/// memory_edges 行 → [`Edge`]（列序与 [`SqliteStore::edges_for`] 的
/// SELECT 对应）。created_at TEXT RFC3339 → `DateTime<Utc>`：自产物解析
/// 必成，坏行按转换错误上抛不静默（fail-closed——边表被外部工具写脏时
/// 炸在读取处，明确报错铁则）。
fn row_to_edge(r: &rusqlite::Row<'_>) -> rusqlite::Result<Edge> {
    let created: String = r.get(4)?;
    let created_at = chrono::DateTime::parse_from_rfc3339(&created)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&chrono::Utc);
    Ok(Edge {
        src_id: r.get(0)?,
        dst_id: r.get(1)?,
        weight: r.get(2)?,
        reason: r.get(3)?,
        created_at,
    })
}

/// entities 行 → [`Entity`]（列序与 [`SqliteStore::entities_for`] 的
/// SELECT 对应）。created_at TEXT RFC3339 → `DateTime<Utc>`：自产物解析
/// 必成，坏行按转换错误上抛不静默（fail-closed，[`row_to_edge`] 同口径）。
fn row_to_entity(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entity> {
    let created: String = r.get(4)?;
    let created_at = chrono::DateTime::parse_from_rfc3339(&created)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&chrono::Utc);
    Ok(Entity {
        id: r.get(0)?,
        name: r.get(1)?,
        scope: r.get(2)?,
        type_: r.get(3)?,
        created_at,
    })
}

/// entity_relations 行 → [`Relation`]（列序与
/// [`SqliteStore::relations_from_entities`] 的 SELECT 对应；created_at
/// 解析口径同 [`row_to_edge`]）。
fn row_to_relation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Relation> {
    let created: String = r.get(5)?;
    let created_at = chrono::DateTime::parse_from_rfc3339(&created)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&chrono::Utc);
    Ok(Relation {
        src_id: r.get(0)?,
        dst_id: r.get(1)?,
        predicate: r.get(2)?,
        source_memory_id: r.get(3)?,
        scope: r.get(4)?,
        created_at,
    })
}

/// 批量预取实体 id → scope 映射（[`SqliteStore::insert_relation`]
/// 的三方 scope 校验输入；[`fetch_scope_map`] 的 entities 版——单条 IN
/// 查询防 N+1）。空集空 map。
fn fetch_entity_scope_map(
    conn: &Connection,
    ids: &[&str],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let placeholders = vec!["?"; ids.len()].join(",");
    let sql = format!("SELECT id, scope FROM entities WHERE id IN ({placeholders})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    for row in rows {
        let (id, scope): (String, String) = row?;
        map.insert(id, scope);
    }
    Ok(map)
}

/// 批量预取 id → scope 映射（[`SqliteStore::replace_edges`] 的端点
/// scope 校验输入；单条 `IN` 查询防 N+1）。空集空 map。
fn fetch_scope_map(
    conn: &Connection,
    ids: &[&str],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let placeholders = vec!["?"; ids.len()].join(",");
    let sql = format!("SELECT id, scope FROM memories WHERE id IN ({placeholders})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    for row in rows {
        let (k, v) = row?;
        map.insert(k, v);
    }
    Ok(map)
}
