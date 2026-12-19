//! conflicts 域 DAO（pg 侧真体）。镜像：`sqlite/conflicts.rs`
use super::memories::{fetch_memory_tx, snapshot_old_version};
use super::*;

impl PgStore {
    /// PG 落矛盾记录（sqlite 同形）：id（小写 ULID）与 `created_at`
    /// 服务端生成、status 恒 `open` 初态、终态三列 NULL（T4 裁决面）。
    /// 写入校验 [`ensure_conflict_input`]（两后端共用）；重复落表不合并。
    /// kind CHECK 兜库级（DAO 之外的直写拒收——v22 迁移批已锁）。
    pub(crate) async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        ensure_conflict_input(c)?;
        let id = new_ulid();
        // TIMESTAMPTZ 库内截断至微秒——bind 前先对齐，返回串与库内读回
        // 逐字节一致（纳秒形态在非对齐时钟的 Linux 上会致全字段等价
        // 断言必红；审查 N1）
        let now = Utc::now().round_subsecs(6);
        sqlx::query(
            "INSERT INTO conflicts (id, owner, kind, left_id, right_id, status, evidence, \
                 resolution, resolved_by, resolved_at, created_at)
             VALUES ($1, $2, $3, $4, $5, 'open', $6, NULL, NULL, NULL, $7)",
        )
        .bind(&id)
        .bind(&c.owner)
        .bind(c.kind.as_str())
        .bind(&c.left_id)
        .bind(&c.right_id)
        .bind(&c.evidence)
        .bind(now)
        .execute(&self.pool)
        .await
        .context("insert conflict")?;
        Ok(ConflictRecord {
            id,
            owner: c.owner.clone(),
            kind: c.kind,
            left_id: c.left_id.clone(),
            right_id: c.right_id.clone(),
            status: ConflictStatus::Open,
            evidence: c.evidence.clone(),
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            created_at: ts_str(&now),
        })
    }

    /// PG 矛盾记录列表（sqlite 同形）：owner 过滤（None = 全量——门在
    /// serve 层）+ 状态过滤（空切片 = 不过滤）+ limit；确定性排序
    /// `created_at DESC, id ASC`——created_at 为 TIMESTAMPTZ（v22 DDL），
    /// 类型自带时序无 locale 面（与 sqlite TEXT 定长 RFC3339 的字典序
    /// 同为时间序）；id 为 TEXT，显式 `COLLATE "C"` 字节序（list_handoffs
    /// 同先例：PG 缺省排序随库 locale 走，显式 C 序使两后端对同一行集
    /// 给同一顺序，与 SQLite BINARY 同口径）。
    pub(crate) async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        let (where_sql, limit_k) = conflict_list_sql(owner, statuses);
        let sql = format!(
            "SELECT {CONFLICT_COLS} FROM conflicts{where_sql} \
             ORDER BY created_at DESC, id COLLATE \"C\" ASC LIMIT ${limit_k} OFFSET ${}",
            limit_k + 1
        );
        let mut q = sqlx::query(&sql);
        if let Some(o) = owner {
            q = q.bind(o);
        }
        for s in statuses {
            q = q.bind(s.as_str());
        }
        q = q.bind(limit as i64);
        q = q.bind(offset as i64);
        let rows = q.fetch_all(&self.pool).await.context("list conflicts")?;
        rows.iter().map(row_to_conflict).collect()
    }

    /// 目标记忆的在席提案行 id（sqlite 同形——jsonb 存在性双前缀 + 与目标
    /// 同 scope 判据，与 propose 单开互斥检查同源）。
    pub(crate) async fn open_proposal_for(
        &self,
        target_id: &str,
    ) -> anyhow::Result<Option<String>> {
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        let id: Option<String> = sqlx::query_scalar(
            "SELECT m.id FROM memories m WHERE m.status = 'pending' \
             AND m.scope = (SELECT scope FROM memories WHERE id = $3) \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
               WHERE je.val IN ($1, $2)) LIMIT 1",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
        .bind(target_id)
        .fetch_optional(&self.pool)
        .await
        .context("open proposal for")?;
        Ok(id)
    }

    /// PG 按 id 原样读矛盾记录（sqlite 同形）：kind/status 坏值 → 数据
    /// 损坏 `CoreError::Invalid`；未命中 → None。
    pub(crate) async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        let row = sqlx::query(&format!(
            "SELECT {CONFLICT_COLS} FROM conflicts WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("get conflict")?;
        row.map(|r| row_to_conflict(&r)).transpose()
    }

    /// PG 裁决矛盾记录（sqlite 同形，契约源 = backend.rs trait 文档）：
    /// 单事务——行 open 守卫 + 记忆态迁移（[`snapshot_old_version`] 的
    /// `FOR UPDATE` 快照 + 守卫 UPDATE）+ 行终态条件写入（`WHERE status
    /// = 'open'` 并发再裁原子拒；READ COMMITTED 下守卫判负 = 池化连接间
    /// 的 TOCTOU 被原子拦下）。resolved_at 为 TIMESTAMPTZ（v22 DDL），
    /// 终态行经库内读回归一（`ts_str`——与 created_at 同口径，无 bind/读
    /// 回往返漂移面）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_conflict(
        &self,
        id: &str,
        to: ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<ConflictResolution> {
        if to == ConflictStatus::Open {
            return Err(anyhow::Error::new(CoreError::Invalid(
                "resolve_conflict 目标态不可为 open（调用方 bug）".to_string(),
            )));
        }
        let now = Utc::now();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for resolve_conflict")?;
        let row = sqlx::query(&format!(
            "SELECT {CONFLICT_COLS} FROM conflicts WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .context("read conflict for resolve")?
        .ok_or_else(|| CoreError::NotFound(format!("conflict {id}")))?;
        let row = row_to_conflict(&row)?;
        if row.status != ConflictStatus::Open {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已裁决终态（{}），不可再裁",
                row.status.as_str()
            ))));
        }
        let mut migrated: Vec<Memory> = Vec::new();
        // ② 被弃侧：Conflict/Active → 快照 + archived；其余态拒（409 形态二）
        for mid in abandon {
            let m = fetch_memory_tx(&mut tx, mid)
                .await?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            if !matches!(m.status, MemoryStatus::Conflict | MemoryStatus::Active) {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "conflict {id} 目标记忆态不符：memory {mid} 为 {}（须 conflict/active）",
                    m.status.as_str()
                ))));
            }
            snapshot_old_version(&mut tx, mid, actor, reason, now).await?;
            let n = sqlx::query(
                "UPDATE memories SET status = 'archived', modified_at = $1 \
                 WHERE id = $2 AND status IN ('conflict','active')",
            )
            .bind(now)
            .bind(mid)
            .execute(&mut *tx)
            .await
            .context("guarded abandon in resolve_conflict")?
            .rows_affected();
            if n == 0 {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "memory {mid} 已被并发变更，弃置未生效"
                ))));
            }
            migrated.push(
                fetch_memory_tx(&mut tx, mid)
                    .await?
                    .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?,
            );
        }
        // ③ 恢复侧：Conflict → 快照 + active；Active 幂等跳过；其余态拒
        for mid in restore {
            let m = fetch_memory_tx(&mut tx, mid)
                .await?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            match m.status {
                MemoryStatus::Active => migrated.push(m),
                MemoryStatus::Conflict => {
                    snapshot_old_version(&mut tx, mid, actor, reason, now).await?;
                    let n = sqlx::query(
                        "UPDATE memories SET status = 'active', modified_at = $1 \
                         WHERE id = $2 AND status = 'conflict'",
                    )
                    .bind(now)
                    .bind(mid)
                    .execute(&mut *tx)
                    .await
                    .context("guarded restore in resolve_conflict")?
                    .rows_affected();
                    if n == 0 {
                        return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                            "memory {mid} 已被并发变更，恢复未生效"
                        ))));
                    }
                    migrated.push(
                        fetch_memory_tx(&mut tx, mid)
                            .await?
                            .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?,
                    );
                }
                s => {
                    return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                        "conflict {id} 目标记忆态不符：memory {mid} 为 {}（须 conflict/active）",
                        s.as_str()
                    ))));
                }
            }
        }
        // ④ 行终态：open 条件写入（并发再裁原子拒）
        let n = sqlx::query(
            "UPDATE conflicts SET status = $1, resolution = $2, resolved_by = $3, \
             resolved_at = $4 WHERE id = $5 AND status = 'open'",
        )
        .bind(to.as_str())
        .bind(resolution)
        .bind(actor)
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await
        .context("guarded conflict resolve update")?
        .rows_affected();
        if n == 0 {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已被并发裁决，本次未生效"
            ))));
        }
        let final_row = sqlx::query(&format!(
            "SELECT {CONFLICT_COLS} FROM conflicts WHERE id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("read resolved conflict")?;
        let final_row = row_to_conflict(&final_row)?;
        tx.commit().await.context("commit resolve_conflict")?;
        Ok(ConflictResolution {
            conflict: final_row,
            migrated,
        })
    }
}

/// conflicts 表查询列（顺序与 [`row_to_conflict`] 取列对应，sqlite
/// `CONFLICT_COLS` 同形）。
const CONFLICT_COLS: &str = "id, owner, kind, left_id, right_id, status, evidence, \
     resolution, resolved_by, resolved_at, created_at";

/// 行 → [`ConflictRecord`]（sqlite 同名 fn 同形）：kind/status 坏值（外部
/// 手工改库绕 CHECK 的理论残态）→ 数据损坏 `CoreError::Invalid`
/// （handoff status 先例）；created_at/resolved_at TIMESTAMPTZ 经
/// [`ts_str`] 归一为 RFC3339 UTC 定长串（与 SQLite TEXT 同形铁则）。
fn row_to_conflict(r: &sqlx::postgres::PgRow) -> anyhow::Result<ConflictRecord> {
    let kind_s: String = r.try_get(2).context("decode conflicts.kind")?;
    let kind = ConflictKind::parse(&kind_s)
        .ok_or_else(|| CoreError::Invalid(format!("bad conflict kind: {kind_s}")))?;
    let status_s: String = r.try_get(5).context("decode conflicts.status")?;
    let status = ConflictStatus::parse(&status_s)
        .ok_or_else(|| CoreError::Invalid(format!("bad conflict status: {status_s}")))?;
    let created: chrono::DateTime<chrono::Utc> =
        r.try_get(10).context("decode conflicts.created_at")?;
    let resolved_at: Option<chrono::DateTime<chrono::Utc>> =
        r.try_get(9).context("decode conflicts.resolved_at")?;
    Ok(ConflictRecord {
        id: r.try_get(0).context("decode conflicts.id")?,
        owner: r.try_get(1).context("decode conflicts.owner")?,
        kind,
        left_id: r.try_get(3).context("decode conflicts.left_id")?,
        right_id: r.try_get(4).context("decode conflicts.right_id")?,
        status,
        evidence: r.try_get(6).context("decode conflicts.evidence")?,
        resolution: r.try_get(7).context("decode conflicts.resolution")?,
        resolved_by: r.try_get(8).context("decode conflicts.resolved_by")?,
        resolved_at: resolved_at.map(|dt| ts_str(&dt)),
        created_at: ts_str(&created),
    })
}

/// conflicts 列表 WHERE 片段动态拼装（sqlite `list_conflicts` 同形，占位
/// 换 PG `$k`）：owner（恒占 $1，None = 通配）+ 状态集（空切片 = 不过滤
/// ）连续铺开；占位与绑定序严格同构（PG 扩展协议占位稠密要求，
/// [`handoff_status_pg_sql`] 同注记——值的绑定在调用方，本函数只产
/// 片段与下一个可用占位号）。LIMIT 恒占末位。
fn conflict_list_sql(owner: Option<&str>, statuses: &[ConflictStatus]) -> (String, usize) {
    let mut clauses: Vec<String> = Vec::new();
    let mut next = 1usize;
    if owner.is_some() {
        clauses.push(format!("owner = ${next}"));
        next += 1;
    }
    if !statuses.is_empty() {
        let placeholders = (0..statuses.len())
            .map(|i| format!("${}", next + i))
            .collect::<Vec<_>>()
            .join(", ");
        clauses.push(format!("status IN ({placeholders})"));
        next += statuses.len();
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (where_sql, next)
}
