//! conflicts 域 DAO（sqlite 侧真体）。镜像：`pg/conflicts.rs`
use super::memories::{fetch_memory, snapshot_old_version};
use super::*;

impl SqliteStore {
    /// conflicts 表查询列（顺序与 [`SqliteStore::row_to_conflict`] 对应，
    /// PG `CONFLICT_COLS` 同形）。
    const CONFLICT_COLS: &str = "id, owner, kind, left_id, right_id, status, evidence, \
         resolution, resolved_by, resolved_at, created_at";

    /// 行 → [`ConflictRecord`]：kind/status 坏值（外部手工改库绕 CHECK 的
    /// 理论残态）→ 数据损坏 `CoreError::Invalid`（handoff status 先例，
    /// [`from_sql_conv`] 包装）。
    fn row_to_conflict(r: &rusqlite::Row<'_>) -> rusqlite::Result<ConflictRecord> {
        let kind_s: String = r.get(2)?;
        let kind = ConflictKind::parse(&kind_s).ok_or_else(|| {
            from_sql_conv(
                2,
                CoreError::Invalid(format!("bad conflict kind: {kind_s}")),
            )
        })?;
        let status_s: String = r.get(5)?;
        let status = ConflictStatus::parse(&status_s).ok_or_else(|| {
            from_sql_conv(
                5,
                CoreError::Invalid(format!("bad conflict status: {status_s}")),
            )
        })?;
        Ok(ConflictRecord {
            id: r.get(0)?,
            owner: r.get(1)?,
            kind,
            left_id: r.get(3)?,
            right_id: r.get(4)?,
            status,
            evidence: r.get(6)?,
            resolution: r.get(7)?,
            resolved_by: r.get(8)?,
            resolved_at: r.get(9)?,
            created_at: r.get(10)?,
        })
    }

    /// 落矛盾记录（契约源 = backend.rs trait 文档）：id 生成在
    /// conn 锁内（序化域纪律——conflicts 队列无 id 游标消费面
    /// 〔读序走 created_at DESC〕，锁内生成仅保持「生成序 == 提交序」
    /// 的一致性纪律，沿 append_event 同款）；status 恒 open 初态、终态
    /// 三列 NULL（resolved/dismissed 归 T4 裁决面）。写入校验
    /// [`ensure_conflict_input`]；**重复落表不合并**（保留全量审计轨迹）。
    pub(crate) fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        ensure_conflict_input(c)?;
        let conn = self.inner.conn.lock().unwrap();
        let id = new_ulid();
        let now = now_rfc3339();
        conn.execute(
            "INSERT INTO conflicts (id, owner, kind, left_id, right_id, status, evidence, \
                 resolution, resolved_by, resolved_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, NULL, NULL, NULL, ?7)",
            params![
                id,
                c.owner,
                c.kind.as_str(),
                c.left_id,
                c.right_id,
                c.evidence,
                now
            ],
        )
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
            created_at: now,
        })
    }

    /// 矛盾记录列表（契约源 = backend.rs trait 文档）：owner
    /// 过滤（None = 全量——门在 serve 层，DAO 不判权限）+ 状态过滤
    /// （空切片 = 不过滤）+ limit；WHERE 片段动态拼装（占位从 ?1 起按
    /// 绑定序连续铺开，[`rusqlite::params_from_iter`] 同构——handoff
    /// 方向/状态双过滤的手法推广）；确定性排序 `created_at DESC, id ASC`。
    pub(crate) fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut sql = format!("SELECT {} FROM conflicts", Self::CONFLICT_COLS);
        // 异质参数（TEXT 过滤值 + INTEGER limit/offset）——Value 形态统一
        // 承载，数值以真整数绑定（不依赖 SQLite 对 TEXT 占位的数值语境转换）
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        let mut clauses: Vec<String> = Vec::new();
        if let Some(o) = owner {
            clauses.push(format!("owner = ?{}", args.len() + 1));
            args.push(rusqlite::types::Value::from(o.to_string()));
        }
        if !statuses.is_empty() {
            let placeholders = (0..statuses.len())
                .map(|i| format!("?{}", args.len() + i + 1))
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!("status IN ({placeholders})"));
            args.extend(
                statuses
                    .iter()
                    .map(|s| rusqlite::types::Value::from(s.as_str().to_string())),
            );
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT ? OFFSET ?");
        args.push(rusqlite::types::Value::from(limit as i64));
        args.push(rusqlite::types::Value::from(offset as i64));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), Self::row_to_conflict)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 目标记忆的在席提案行 id（pending + sources 含
    /// `lt:edit:`/`lt:deprecate:` 指针 + 与目标同 scope）——与 propose 单开
    /// 互斥检查同判据（json_each 双前缀 IN）。
    pub(crate) fn open_proposal_for(&self, target_id: &str) -> anyhow::Result<Option<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        conn.query_row(
            "SELECT m.id FROM memories m WHERE m.status = 'pending' \
             AND m.scope = (SELECT scope FROM memories WHERE id = ?3) \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je \
               WHERE je.value IN (?1, ?2)) LIMIT 1",
            params![edit_ptr, dep_ptr, target_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(anyhow::Error::from)
    }

    /// 按 id 原样读矛盾记录；未命中 → None。
    pub(crate) fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            &format!(
                "SELECT {} FROM conflicts WHERE id = ?1",
                Self::CONFLICT_COLS
            ),
            params![id],
            Self::row_to_conflict,
        )
        .optional()
        .map_err(anyhow::Error::from)
    }

    /// 裁决矛盾记录（契约源 = backend.rs trait 文档）：单事务
    /// ——行 open 守卫 + 记忆态迁移（[`snapshot_old_version`] 快照 + 守卫
    /// UPDATE）+ 行终态条件写入（`apply_memory_proposal` 写链形态）。
    /// 连接互斥下条件 UPDATE 的 0 行臂是防御纵深（进程内无并发写面）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_conflict(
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
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let row = tx
            .query_row(
                &format!(
                    "SELECT {} FROM conflicts WHERE id = ?1",
                    Self::CONFLICT_COLS
                ),
                params![id],
                Self::row_to_conflict,
            )
            .optional()
            .map_err(anyhow::Error::from)?
            .ok_or_else(|| CoreError::NotFound(format!("conflict {id}")))?;
        if row.status != ConflictStatus::Open {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已裁决终态（{}），不可再裁",
                row.status.as_str()
            ))));
        }
        let mut migrated: Vec<Memory> = Vec::new();
        // ② 被弃侧：Conflict/Active → 快照 + archived；其余态拒（409 形态二）
        for mid in abandon {
            let m = fetch_memory(&tx, mid)?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            if !matches!(m.status, MemoryStatus::Conflict | MemoryStatus::Active) {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "conflict {id} 目标记忆态不符：memory {mid} 为 {}（须 conflict/active）",
                    m.status.as_str()
                ))));
            }
            snapshot_old_version(&tx, mid, actor, reason, &now)?;
            let n = tx.execute(
                "UPDATE memories SET status = 'archived', modified_at = ?1 \
                 WHERE id = ?2 AND status IN ('conflict','active')",
                params![now, mid],
            )?;
            if n == 0 {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "memory {mid} 已被并发变更，弃置未生效"
                ))));
            }
            migrated.push(
                fetch_memory(&tx, mid)?
                    .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?,
            );
        }
        // ③ 恢复侧：Conflict → 快照 + active；Active 幂等跳过（不落无谓
        // 快照，当前行原样入返回集）；其余态拒
        for mid in restore {
            let m = fetch_memory(&tx, mid)?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            match m.status {
                MemoryStatus::Active => migrated.push(m),
                MemoryStatus::Conflict => {
                    snapshot_old_version(&tx, mid, actor, reason, &now)?;
                    let n = tx.execute(
                        "UPDATE memories SET status = 'active', modified_at = ?1 \
                         WHERE id = ?2 AND status = 'conflict'",
                        params![now, mid],
                    )?;
                    if n == 0 {
                        return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                            "memory {mid} 已被并发变更，恢复未生效"
                        ))));
                    }
                    migrated.push(
                        fetch_memory(&tx, mid)?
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
        let n = tx.execute(
            "UPDATE conflicts SET status = ?1, resolution = ?2, resolved_by = ?3, \
             resolved_at = ?4 WHERE id = ?5 AND status = 'open'",
            params![to.as_str(), resolution, actor, now, id],
        )?;
        if n == 0 {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已被并发裁决，本次未生效"
            ))));
        }
        let final_row = tx
            .query_row(
                &format!(
                    "SELECT {} FROM conflicts WHERE id = ?1",
                    Self::CONFLICT_COLS
                ),
                params![id],
                Self::row_to_conflict,
            )
            .map_err(anyhow::Error::from)?;
        tx.commit()?;
        Ok(ConflictResolution {
            conflict: final_row,
            migrated,
        })
    }
}
