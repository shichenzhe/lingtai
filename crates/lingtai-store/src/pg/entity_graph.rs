//! entity_graph 域 DAO（pg 侧真体）。镜像：`sqlite/entity_graph.rs`
use super::*;

impl PgStore {
    /// 实体 UPSERT：归一（[`normalize_entity_name`]）→ 校验 →
    /// 单语句 UPSERT + `RETURNING id`（conflict 分支返回**既有行 id**；
    /// type NULL 填充单调：既有 NULL 采纳新值、已有值不覆盖——
    /// `COALESCE(entities.type, EXCLUDED.type)`）。
    pub(crate) async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        let name = normalize_entity_name(name);
        ensure_entity_input(&name, scope).map_err(anyhow::Error::new)?;
        let id: String = sqlx::query(
            "INSERT INTO entities (id, name, scope, type, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (scope, name)
               DO UPDATE SET type = COALESCE(entities.type, EXCLUDED.type)
             RETURNING id",
        )
        .bind(new_ulid())
        .bind(&name)
        .bind(scope)
        .bind(type_)
        .bind(Utc::now())
        .fetch_one(&self.pool)
        .await
        .context("upsert entity")?
        .try_get(0)
        .context("decode upserted entity id")?;
        Ok(id)
    }

    /// scope 内实体查询：`names = None` → 全量；`Some` → 归一后
    /// `= ANY($2)` 文本数组匹配（入参名
    /// 与写入同归一）；空名集 → 空集（不触库）。`name COLLATE "C"` 升序
    /// （与 SQLite BINARY 序对齐——`list_acl` 先例：PG 缺省排序随库
    /// locale 走，非 ASCII 名两后端会分歧），id 作确定性次序。
    pub(crate) async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let rows = match names {
            None => sqlx::query(
                "SELECT id, name, scope, type, created_at FROM entities
                 WHERE scope = $1 ORDER BY name COLLATE \"C\" ASC, id ASC",
            )
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .context("entities_for (all)")?,
            Some([]) => return Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                sqlx::query(
                    "SELECT id, name, scope, type, created_at FROM entities
                     WHERE scope = $1 AND name = ANY($2)
                     ORDER BY name COLLATE \"C\" ASC, id ASC",
                )
                .bind(scope)
                .bind(normalized)
                .fetch_all(&self.pool)
                .await
                .context("entities_for (by names)")?
            }
        };
        rows.iter().map(PgStore::row_to_entity).collect()
    }

    /// by ids 批量取实体行：`id = ANY($2)` 文本数组
    /// （[`PgStore::memories_by_ids`] 同构），按 id 升序确定性返回；不在场
    /// 的 id 静默缺席（含他 scope 行——scope 过滤下推）；空集不触库。
    pub(crate) async fn entities_by_ids(
        &self,
        scope: &str,
        ids: &[&str],
    ) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id, name, scope, type, created_at FROM entities
             WHERE scope = $1 AND id = ANY($2)
             ORDER BY id ASC",
        )
        .bind(scope)
        .bind(ids.to_vec())
        .fetch_all(&self.pool)
        .await
        .context("entities_by_ids")?;
        rows.iter().map(PgStore::row_to_entity).collect()
    }

    /// 关系写入：单事务内三方 scope 校验（实体两端 + 溯源记忆——
    /// READ COMMITTED 逐语句快照的并发边界：全库无生产 DELETE 路径 + serve
    /// 单写者守卫）→ INSERT
    /// ON CONFLICT 四元主键 DO NOTHING（同源同谓同对幂等——重复抽取
    /// 不重复建边）。校验不过整批回滚零写入。
    pub(crate) async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        ensure_relation_input(src_id, dst_id, predicate).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for insert_relation")?;
        // 三方 scope 预取（实体单条 ANY 查询 + 记忆单点——与写入同事务，
        // 校验失败整批回滚）
        let e_rows = sqlx::query("SELECT id, scope FROM entities WHERE id = ANY($1)")
            .bind(vec![src_id.to_string(), dst_id.to_string()])
            .fetch_all(&mut *tx)
            .await
            .context("fetch relation endpoint entity scopes")?;
        let mut e_scopes = std::collections::HashMap::with_capacity(2);
        for r in &e_rows {
            let id: String = r.try_get(0).context("decode entity id")?;
            let s: String = r.try_get(1).context("decode entity scope")?;
            e_scopes.insert(id, s);
        }
        let m_scope: Option<String> = sqlx::query("SELECT scope FROM memories WHERE id = $1")
            .bind(source_memory_id)
            .fetch_optional(&mut *tx)
            .await
            .context("fetch source memory scope (insert_relation)")?
            .map(|r| r.try_get(0))
            .transpose()
            .context("decode source memory scope")?;
        ensure_relation_scopes(
            src_id,
            dst_id,
            source_memory_id,
            scope,
            |id| e_scopes.get(id).cloned(),
            |_| m_scope.clone(),
        )
        .map_err(anyhow::Error::new)?;
        sqlx::query(
            "INSERT INTO entity_relations
             (src_id, dst_id, predicate, source_memory_id, scope, created_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (src_id, dst_id, predicate, source_memory_id) DO NOTHING",
        )
        .bind(src_id)
        .bind(dst_id)
        .bind(predicate)
        .bind(source_memory_id)
        .bind(scope)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("insert relation")?;
        tx.commit().await.context("commit insert_relation")?;
        Ok(())
    }

    /// 实体邻接关系查询：递归 CTE 下推（seed `= ANY($1)` 双侧、walk 两侧端点扩展、`depth < hops` 钳制
    /// 终止、末端 JOIN 回表 DISTINCT 去重）。差异面：① scope 过滤**逐步
    /// 下推**（三处 `$2`——跨 scope 实体不可作中介）；② 行负载含
    /// predicate / source_memory_id / scope，四元主键全列排序（predicate
    /// `COLLATE "C"`——id 列恒 ASCII 无歧义，谓词文本列按字节序与
    /// SQLite BINARY 对齐）；③ 有向行不折叠（邻接发现无向、返回保持
    /// 方向）。hops 已归一 1..=2（u32 字面内插，无注入面）；空种子集
    /// 不触库（零漂移）。TIMESTAMPTZ 读回原生 `DateTime<Utc>`。
    pub(crate) async fn relations_from_entities(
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
        let sql = format!(
            "WITH RECURSIVE seed(a, b) AS (
               SELECT src_id, dst_id FROM entity_relations
               WHERE scope = $2 AND (src_id = ANY($1) OR dst_id = ANY($1))
             ), walk(a, b, depth) AS (
               SELECT a, b, 1 FROM seed
               UNION
               SELECT e.src_id, e.dst_id, w.depth + 1
               FROM entity_relations e JOIN walk w
                 ON e.src_id IN (w.a, w.b) OR e.dst_id IN (w.a, w.b)
               WHERE e.scope = $2 AND w.depth < {hops}
             )
             SELECT * FROM (
               SELECT DISTINCT er.src_id, er.dst_id, er.predicate,
                 er.source_memory_id, er.scope, er.created_at
               FROM walk JOIN entity_relations er
                 ON er.src_id = walk.a AND er.dst_id = walk.b AND er.scope = $2
             ) sub
             ORDER BY sub.src_id, sub.dst_id, sub.predicate COLLATE \"C\",
               sub.source_memory_id"
        );
        let rows = sqlx::query(&sql)
            .bind(ids.to_vec())
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .context("relations_from_entities (recursive walk)")?;
        rows.iter().map(PgStore::row_to_relation).collect()
    }

    /// 实体别名链接：归一（[`normalize_entity_name`]）→
    /// 校验 → **事务块**内四步（① canonical 存在性〔同 scope〕
    /// ② alias 归一后不撞该 scope 任何 canonical 名〔含自身目标名〕
    /// ③ 幂等：同 (scope, alias) 同目标 no-op / 异目标 Invalid ④ INSERT
    /// ——校验不过整批回滚零写入；READ COMMITTED 逐语句快照的并发边界
    /// 与 [`Self::insert_relation`] 同口径：全库无生产 DELETE 路径 +
    /// serve 单写者守卫）。UNIQUE(scope, alias) 为库级兜底。
    pub(crate) async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<bool> {
        let alias = normalize_entity_name(alias);
        ensure_alias_input(canonical_id, &alias, scope, source).map_err(anyhow::Error::new)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for link_entity_alias")?;
        // ① canonical 存在性（同 scope）：缺行 / 跨 scope 均拒绝
        let canon_scope: Option<String> = sqlx::query("SELECT scope FROM entities WHERE id = $1")
            .bind(canonical_id)
            .fetch_optional(&mut *tx)
            .await
            .context("fetch canonical entity scope (link_entity_alias)")?
            .map(|r| r.try_get(0))
            .transpose()
            .context("decode canonical entity scope (link_entity_alias)")?;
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
        let clash: Option<String> =
            sqlx::query("SELECT id FROM entities WHERE scope = $1 AND name = $2")
                .bind(scope)
                .bind(&alias)
                .fetch_optional(&mut *tx)
                .await
                .context("check alias/canonical name collision (link_entity_alias)")?
                .map(|r| r.try_get(0))
                .transpose()
                .context("decode clash entity id (link_entity_alias)")?;
        if clash.is_some() {
            return Err(CoreError::Invalid(format!(
                "alias \"{alias}\" 归一后与 scope {scope} 既有 canonical 实体名相撞\
                 （别名与 canonical 名不相交）"
            ))
            .into());
        }
        // ③ 幂等：同 (scope, alias) 已链同目标 → no-op；异目标 → Invalid
        let existing: Option<String> =
            sqlx::query("SELECT canonical_id FROM entity_aliases WHERE scope = $1 AND alias = $2")
                .bind(scope)
                .bind(&alias)
                .fetch_optional(&mut *tx)
                .await
                .context("check existing alias (link_entity_alias)")?
                .map(|r| r.try_get(0))
                .transpose()
                .context("decode existing alias target (link_entity_alias)")?;
        match existing.as_deref() {
            Some(c) if c == canonical_id => {
                tx.commit()
                    .await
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
        // ④ INSERT（小写 ULID id 沿 entities 口径 + TIMESTAMPTZ now）
        sqlx::query(
            "INSERT INTO entity_aliases (id, canonical_id, alias, source, scope, created_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(new_ulid())
        .bind(canonical_id)
        .bind(&alias)
        .bind(source)
        .bind(scope)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("insert entity alias")?;
        tx.commit().await.context("commit link_entity_alias")?;
        Ok(true)
    }

    /// 别名单点解析：入参归一后 `(scope, alias)` 单点查 →
    /// canonical_id；未命中 None。他 scope 别名不可见。
    pub(crate) async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        let alias = normalize_entity_name(alias);
        ensure_alias_name(&alias).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let row =
            sqlx::query("SELECT canonical_id FROM entity_aliases WHERE scope = $1 AND alias = $2")
                .bind(scope)
                .bind(&alias)
                .fetch_optional(&self.pool)
                .await
                .context("resolve entity alias")?;
        row.map(|r| r.try_get(0))
            .transpose()
            .context("decode alias canonical_id")
    }

    /// scope 内别名清单：`names = None` → 全量；`Some` →
    /// 归一后 `= ANY($2)` 文本数组匹配（[`Self::entities_for`] 同构；入参
    /// 与写入同归一）；空名集 → 空集（不触库）。`alias COLLATE "C"` 升序
    /// （与 SQLite BINARY 序对齐——非 ASCII 别名两后端会分歧，
    /// `entities_for` 同先例），canonical_id 作确定性次序。
    pub(crate) async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let rows = match names {
            None => sqlx::query(
                "SELECT alias, canonical_id FROM entity_aliases
                 WHERE scope = $1 ORDER BY alias COLLATE \"C\" ASC, canonical_id ASC",
            )
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .context("list entity aliases (all)")?,
            Some([]) => return Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                sqlx::query(
                    "SELECT alias, canonical_id FROM entity_aliases
                     WHERE scope = $1 AND alias = ANY($2)
                     ORDER BY alias COLLATE \"C\" ASC, canonical_id ASC",
                )
                .bind(scope)
                .bind(normalized)
                .fetch_all(&self.pool)
                .await
                .context("list entity aliases (by names)")?
            }
        };
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push((
                r.try_get::<String, _>(0).context("decode alias")?,
                r.try_get::<String, _>(1)
                    .context("decode alias canonical_id")?,
            ));
        }
        Ok(out)
    }

    /// 别名拆链（M100）：归一后删 `(scope, alias)` 行——只动旁表，
    /// entities 本体与 relations 不动。返回是否删除了行（false = 不存在）。
    pub(crate) async fn unlink_entity_alias(
        &self,
        alias: &str,
        scope: &str,
        canonical_id: &str,
    ) -> anyhow::Result<bool> {
        let alias = normalize_entity_name(alias);
        ensure_alias_name(&alias).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let result = sqlx::query(
            "DELETE FROM entity_aliases WHERE scope = $1 AND alias = $2 AND canonical_id = $3",
        )
        .bind(scope)
        .bind(&alias)
        .bind(canonical_id)
        .execute(&self.pool)
        .await
        .context("unlink entity alias")?;
        Ok(result.rows_affected() > 0)
    }

    /// 别名全列清单（M100）：`canonical_id = None` → scope 全量；
    /// `Some` → 单实体别名。`alias COLLATE "C"` 升序（与 SQLite BINARY
    /// 序对齐，[`Self::list_entity_aliases`] 同先例）；created_at
    /// TIMESTAMPTZ 原生 `DateTime<Utc>`。
    pub(crate) async fn list_alias_rows(
        &self,
        scope: &str,
        canonical_id: Option<&str>,
    ) -> anyhow::Result<Vec<AliasRow>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let rows = match canonical_id {
            Some(cid) => sqlx::query(
                "SELECT alias, canonical_id, source, created_at FROM entity_aliases
                     WHERE scope = $1 AND canonical_id = $2
                     ORDER BY alias COLLATE \"C\" ASC, canonical_id ASC",
            )
            .bind(scope)
            .bind(cid)
            .fetch_all(&self.pool)
            .await
            .context("list alias rows (by canonical)")?,
            None => sqlx::query(
                "SELECT alias, canonical_id, source, created_at FROM entity_aliases
                     WHERE scope = $1
                     ORDER BY alias COLLATE \"C\" ASC, canonical_id ASC",
            )
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .context("list alias rows (all)")?,
        };
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push(AliasRow {
                alias: r.try_get(0).context("decode alias")?,
                canonical_id: r.try_get(1).context("decode alias canonical_id")?,
                source: r.try_get(2).context("decode alias source")?,
                created_at: r.try_get(3).context("decode alias created_at")?,
            });
        }
        Ok(out)
    }

    /// entities 行 → [`Entity`]（列序与 [`PgStore::entities_for`] /
    /// UPSERT RETURNING 对应；created_at TIMESTAMPTZ 原生 `DateTime<Utc>`）。
    fn row_to_entity(r: &sqlx::postgres::PgRow) -> anyhow::Result<Entity> {
        Ok(Entity {
            id: r.try_get(0).context("decode entity id")?,
            name: r.try_get(1).context("decode entity name")?,
            scope: r.try_get(2).context("decode entity scope")?,
            type_: r.try_get(3).context("decode entity type")?,
            created_at: r.try_get(4).context("decode entity created_at")?,
        })
    }

    /// entity_relations 行 → [`Relation`]（列序与
    /// [`PgStore::relations_from_entities`] 对应；created_at TIMESTAMPTZ
    /// 原生 `DateTime<Utc>`）。
    fn row_to_relation(r: &sqlx::postgres::PgRow) -> anyhow::Result<Relation> {
        Ok(Relation {
            src_id: r.try_get(0).context("decode relation src_id")?,
            dst_id: r.try_get(1).context("decode relation dst_id")?,
            predicate: r.try_get(2).context("decode relation predicate")?,
            source_memory_id: r.try_get(3).context("decode relation source_memory_id")?,
            scope: r.try_get(4).context("decode relation scope")?,
            created_at: r.try_get(5).context("decode relation created_at")?,
        })
    }
}
