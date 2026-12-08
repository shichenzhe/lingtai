//! 记忆写入服务：memory-write 面的领域实现（方法体自 Lingtai 门面迁入，
//! 调用方仍经 Lingtai 方法面）。跨域检索副作用经 [`crate::WriteHooks`]
//! 端口回调门面实现。

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, RwLock};

use anyhow::Result;
use lingtai_store::Store;
use lingtai_store::backend::VersionRow;
use lingtai_types::model::{
    ConflictAction, ConflictRecord, ConflictSide, ConflictStatus, CoreError, Memory, MemoryStatus,
    NewEvent, NewMemory, ProposalKind, ProposalPatch, proposal_kind_of,
};
use lingtai_types::reasons;

use crate::events::{
    EVENT_CONFLICT_RESOLVED, EVENT_MEMORIES_ADDED, EVENT_MEMORIES_APPROVED,
    EVENT_MEMORIES_INVALIDATED, EVENT_MEMORY_DEPRECATE_APPLIED, EVENT_MEMORY_DEPRECATE_PROPOSED,
    EVENT_MEMORY_EDIT_APPLIED, EVENT_MEMORY_EDIT_PROPOSED, EVENT_MEMORY_EXPOSED,
    EVENT_MEMORY_FEEDBACK,
};
use crate::hooks::WriteHooks;

/// 用户写入面自动审策略（governance auto_approve，缺省关 = opt-in）。
/// serve 从 `[governance]` 配置构建注入 [`MemoryService::add_reviewed`]；
/// dream/promote/capture 各有自身路由语义，不消费本策略。
#[derive(Debug, Clone, PartialEq)]
pub struct AutoReviewPolicy {
    /// 置信度阈值：confidence ≥ 该值才可能自动批（procedural 恒豁免）。
    pub min_confidence: f64,
    /// 矛盾预检 BM25 floor：Some(x) 时同 scope 对照（排除自命中）分数
    /// ≥ x → 留人审；None = 预检关（分数未归一，靠 stats 回流校准）。
    pub conflict_floor: Option<f64>,
}

/// 记忆写入服务（原 Lingtai 门面 memory-write 方法体迁入）：按调用从
/// 门面构造——store 为同一后端的窄视图族句柄，跨域检索副作用经
/// [`WriteHooks`] 借用门面实现，共享槽位（run_context / 软失效开关）
/// 由门面持有。无独立生命周期，零 Arc 回指。
pub struct MemoryService<'a> {
    store: Store,
    hooks: &'a dyn WriteHooks,
    run_context: &'a Arc<RwLock<Option<String>>>,
    invalidate_on_rewrite: &'a AtomicBool,
}

impl<'a> MemoryService<'a> {
    /// 按调用构造（hooks 通常即门面自身——见 facade.rs 的 `impl WriteHooks`）。
    pub fn new(
        store: Store,
        hooks: &'a dyn WriteHooks,
        run_context: &'a Arc<RwLock<Option<String>>>,
        invalidate_on_rewrite: &'a AtomicBool,
    ) -> Self {
        Self {
            store,
            hooks,
            run_context,
            invalidate_on_rewrite,
        }
    }

    /// 新增记忆：先落底账（事实源）再进索引，索引失败仅 warn 不阻断
    /// （bm25_native 形态跳过 tantivy 写入）。expires_at/trigger_at 归一
    /// 单点在此：非法值 Invalid fail-fast，不静默落永续/普通记忆。
    pub async fn add(&self, m: NewMemory) -> Result<Memory> {
        let m = match m.expires_at {
            None => m,
            Some(raw) => {
                let normalized = lingtai_store::backend::normalize_expires_at(&raw)?;
                NewMemory {
                    expires_at: Some(normalized),
                    ..m
                }
            }
        };
        let m = match m.trigger_at {
            None => m,
            Some(raw) => {
                let normalized = lingtai_store::backend::normalize_trigger_at(&raw)?;
                NewMemory {
                    trigger_at: Some(normalized),
                    ..m
                }
            }
        };
        let mem = self.store.memories().add_memory(&m).await?;
        if self.store.vectors().bm25_native() {
            return Ok(mem);
        }
        if let Err(e) = self.hooks.index_add(&mem) {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "index add failed; index dir is a cache and will be rebuilt on next open");
        }
        Ok(mem)
    }

    /// 用户写入面自动审（仅判落 pending 的行）：无 policy / procedural /
    /// 低置信 / 矛盾预检命中（同 scope active BM25 top-5 排除自命中、分数
    /// ≥ floor）留 pending 落 `memories.added`；通过则翻 Active 落
    /// `memories.approved`（payload 可复演决策）。
    pub async fn add_reviewed(
        &self,
        m: NewMemory,
        policy: Option<&AutoReviewPolicy>,
    ) -> Result<Memory> {
        let mem = self.add(m).await?;
        if mem.status != MemoryStatus::Pending {
            return Ok(mem);
        }
        let Some(p) = policy else {
            self.audit_memory_added(&mem).await;
            return Ok(mem);
        };
        if mem.type_ == lingtai_types::model::MemoryType::Procedural {
            self.audit_memory_added(&mem).await;
            return Ok(mem);
        }
        if mem.confidence >= p.min_confidence {
            // 矛盾预检：同 scope active 库 BM25 top-5 对照——自命中排除 +
            // status=Active 双保险；分数 ≥ floor → 高重叠区留人审；检索
            // 失败 fail-open 放行（质量信号非门闩，索引故障不阻断写入）。
            if let Some(floor) = p.conflict_floor {
                let f = lingtai_store::backend::MemFilter {
                    scope: Some(vec![mem.scope.clone()]),
                    status: Some(MemoryStatus::Active),
                    ..Default::default()
                };
                if let Ok(hits) = self.hooks.bm25_search(&mem.body, &f, 5).await {
                    if hits
                        .iter()
                        .any(|h| h.id != mem.id && (h.score as f64) >= floor)
                    {
                        self.audit_memory_added(&mem).await;
                        return Ok(mem);
                    }
                }
            }
            let reason = format!("auto:confidence>={}", p.min_confidence);
            // set_status 单点已落 memories.approved（同 payload 三键，
            // M101 去双发——原显式 audit_event 移除）。
            let _active = self
                .set_status(&mem.id, MemoryStatus::Active, "auto", &reason)
                .await?;
            return Ok(_active);
        }
        self.audit_memory_added(&mem).await;
        Ok(mem)
    }

    /// `memories.added` 介入事件（审后仍 pending 的行）：actor 取 scope
    /// owner 段（非 personal 回落 "system" 机身份）；失败仅 warn。
    async fn audit_memory_added(&self, mem: &Memory) {
        let actor = lingtai_types::pointer::owner_of_scope(&mem.scope).unwrap_or("system");
        self.audit_event(
            EVENT_MEMORIES_ADDED,
            actor,
            serde_json::json!({
                "memory_id": mem.id,
                "scope": mem.scope,
            }),
        )
        .await;
    }

    /// 编辑记忆：store 整体更新（旧行快照入版本链）成功后同步索引；
    /// 索引失败仅 warn 不回滚（索引是可重建缓存）。
    pub async fn update(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        let mem = self
            .store
            .memories()
            .update_memory(id, m, actor, reason)
            .await?;
        self.hooks.sync_index(&mem);
        Ok(mem)
    }

    /// 翻转状态（永不删除只翻转）：store 落定后同步索引（conflict/archived
    /// 即时对检索不可见）；pending 提案行 × target=Active 走单事务 apply
    /// 分支（返回目标行）。转移矩阵文档化单点 = [`MemoryStatus::
    /// transition_allowed`]（archived 逃逸唯一拒绝面；本方法不加运行时
    /// 守卫——守卫在 store 落库侧条件更新）。
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        // 提案批准流单点：pending 提案行 × target=Active → 单事务 apply
        // （返回目标行）；其余转换走既有路径。
        if status == MemoryStatus::Active {
            if let Some(p) = self.store.memories().get_memory_quiet(id).await? {
                if p.status == MemoryStatus::Pending {
                    if let Some((kind, _)) = proposal_kind_of(&p.sources) {
                        let apply_reason = match kind {
                            ProposalKind::Edit => reasons::EDIT_PROPOSAL_APPLY,
                            ProposalKind::Deprecate => reasons::DEPRECATE_PROPOSAL_APPLY,
                        };
                        let mem = self
                            .store
                            .memories()
                            .apply_memory_proposal(id, actor, apply_reason)
                            .await?;
                        if kind == ProposalKind::Edit {
                            // 内容变更重嵌（对称落点），失败仅 warn
                            if let Err(e) = self.hooks.embed_memory(&mem.id).await {
                                tracing::warn!(memory_id = %mem.id, error = %e,
                                    "re-embed after proposal apply failed; vector stale until next backfill");
                            }
                            self.audit_event(
                                EVENT_MEMORY_EDIT_APPLIED,
                                actor,
                                serde_json::json!({
                                    "proposal_id": id, "target_id": mem.id, "actor": actor,
                                }),
                            )
                            .await;
                        } else {
                            self.audit_event(
                                EVENT_MEMORY_DEPRECATE_APPLIED,
                                actor,
                                serde_json::json!({
                                    "proposal_id": id, "target_id": mem.id, "actor": actor,
                                }),
                            )
                            .await;
                        }
                        self.hooks.sync_index(&mem);
                        return Ok(mem);
                    }
                }
            }
        }
        let mem = self
            .store
            .memories()
            .set_status(id, status, actor, reason)
            .await?;
        self.hooks.sync_index(&mem);
        // 状态变更事件单点（M101）：所有经门面的 status 翻转落白名单流
        // kind（→Active=approved / →Conflict|Archived=invalidated）——
        // 人工否决（veto:* reason）与 dream 自动失效（actor="dream" +
        // 落款前缀 reason）由此进 /api/events 与 webhook 订阅面，stats
        // invalidation 段的扫描底座。失败仅 warn（审计旁路，同提案惯例）。
        // Rewrite 聚合联动不走此处（ledger 直调 store + 自有聚合事件，
        // 天然无双发）；pending 提案 apply 分支上方提前 return，同不受影响。
        let kind = match mem.status {
            MemoryStatus::Active => Some(EVENT_MEMORIES_APPROVED),
            MemoryStatus::Conflict | MemoryStatus::Archived => Some(EVENT_MEMORIES_INVALIDATED),
            MemoryStatus::Pending => None,
        };
        if let Some(kind) = kind {
            self.audit_event(
                kind,
                actor,
                serde_json::json!({
                    "memory_id": mem.id,
                    "reason": reason,
                    "confidence": mem.confidence,
                }),
            )
            .await;
        }
        Ok(mem)
    }

    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1）
    /// 成功后同步索引，检索命中即时还原为快照内容。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        let mem = self
            .store
            .memories()
            .rollback_memory(id, version_no, actor)
            .await?;
        self.hooks.sync_index(&mem);
        Ok(mem)
    }

    /// edit 提案：store 落提案行 + 审计事件（审计失败仅 warn 不炸响应
    /// ——提案已持久，如实返回）。
    pub async fn propose_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        let proposal = self
            .store
            .memories()
            .propose_memory_edit(target_id, patch)
            .await?;
        self.audit_event(
            EVENT_MEMORY_EDIT_PROPOSED,
            actor,
            serde_json::json!({
                "proposal_id": proposal.id, "target_id": target_id, "actor": actor, "reason": reason,
            }),
        )
        .await;
        Ok(proposal)
    }

    /// deprecate 提案：reason 兼作提案 body 与审计 payload。
    pub async fn propose_deprecate(
        &self,
        target_id: &str,
        reason: &str,
        actor: &str,
    ) -> Result<Memory> {
        let proposal = self
            .store
            .memories()
            .propose_memory_deprecation(target_id, reason)
            .await?;
        self.audit_event(
            EVENT_MEMORY_DEPRECATE_PROPOSED,
            actor,
            serde_json::json!({
                "proposal_id": proposal.id, "target_id": target_id, "actor": actor, "reason": reason,
            }),
        )
        .await;
        Ok(proposal)
    }

    /// 检索反馈信号：signal 枚举校验 → 目标在场兜底 → events 落库
    /// （kind=memory.feedback）。失败如实 Err——反馈是本操作主目的
    /// （与审计 warn-not-fail 口径不同）。`rank`/`source`（spec
    /// 2026-12-08-exposure-signals）为去偏溯源加性键：缺省 None/"manual"
    /// ——payload 键沿 query 先例常驻（null = 未给）。
    pub async fn feedback(
        &self,
        memory_id: &str,
        signal: &str,
        query: Option<&str>,
        rank: Option<u32>,
        source: Option<&str>,
        actor: &str,
    ) -> Result<()> {
        if signal != "adopted" && signal != "rejected" {
            return Err(CoreError::Invalid(format!(
                "signal must be \"adopted\" or \"rejected\", got {signal:?}"
            ))
            .into());
        }
        let source = source.unwrap_or("manual");
        if !matches!(source, "manual" | "agent" | "hook") {
            return Err(CoreError::Invalid(format!(
                "source must be \"manual\" | \"agent\" | \"hook\", got {source:?}"
            ))
            .into());
        }
        if matches!(rank, Some(0)) {
            return Err(CoreError::Invalid(
                "rank must be >= 1 (1-based position in the search response)".to_string(),
            )
            .into());
        }
        if self
            .store
            .memories()
            .get_memory_quiet(memory_id)
            .await?
            .is_none()
        {
            return Err(CoreError::NotFound(format!("memory {memory_id}")).into());
        }
        let payload = serde_json::json!({
            "memory_id": memory_id,
            "signal": signal,
            "query": query,
            "rank": rank,
            "source": source,
        });
        self.store
            .events()
            .append_event(&NewEvent {
                kind: EVENT_MEMORY_FEEDBACK.to_string(),
                actor: actor.to_string(),
                payload,
            })
            .await?;
        Ok(())
    }

    /// 检索曝光落库（spec 2026-12-08-exposure-signals）：用户面检索每次
    /// 一条 `memory.exposed`（带 rank 的曝光分母——去偏/FSRS 燃料）。
    /// hit_ids 顺序即序位（1 起）；截 20 + overflow 计数（沿
    /// INVALIDATE_EVENT_IDS_MAX 形态）。曝光面不做权限复查——采集点在
    /// 可见性过滤后的终点（所见即曝光）。
    pub async fn record_exposure(
        &self,
        query: &str,
        hit_ids: &[String],
        actor: &str,
    ) -> Result<()> {
        const EXPOSED_HITS_MAX: usize = 20;
        let total = hit_ids.len();
        let hits: Vec<serde_json::Value> = hit_ids
            .iter()
            .take(EXPOSED_HITS_MAX)
            .enumerate()
            .map(|(i, id)| serde_json::json!({"memory_id": id, "rank": i + 1}))
            .collect();
        let overflow = total.saturating_sub(EXPOSED_HITS_MAX);
        let mut payload = serde_json::json!({
            "query": query,
            "hits": hits,
            "total": total,
        });
        if overflow > 0 {
            payload["overflow"] = serde_json::json!(overflow);
        }
        self.store
            .events()
            .append_event(&NewEvent {
                kind: EVENT_MEMORY_EXPOSED.to_string(),
                actor: actor.to_string(),
                payload,
            })
            .await?;
        Ok(())
    }

    /// 设置 dream run 上下文（scheduler 轮首）：此后经 [`Self::append_event`]
    /// 写入的事件 payload 自动附 `run_id` additive 键（已含显式键不覆盖）。
    pub fn set_dream_run_context(&self, run_id: &str) {
        *self.run_context.write().unwrap() = Some(run_id.to_string());
    }

    /// 清除 dream run 上下文（scheduler 轮尾）：事件回到无 `run_id` 键
    /// （调度器外事件不归属任何 run）。
    pub fn clear_dream_run_context(&self) {
        *self.run_context.write().unwrap() = None;
    }

    /// run 上下文读数快照（观测/测试面；克隆不持锁）。
    pub fn dream_run_context(&self) -> Option<String> {
        self.run_context.read().unwrap().clone()
    }

    /// 事件门面（`run_id` 注入单点）：run 上下文在位时向对象 payload 注
    /// `run_id` additive 键（已含显式键不覆盖）；非对象 payload 直通。
    /// 用户触发面（login/ingest/retention/webhook/memory_feedback）不经本方法。
    pub async fn append_event(&self, ev: NewEvent) -> Result<String> {
        let mut ev = ev;
        if let Some(run_id) = self.dream_run_context() {
            if let Some(obj) = ev.payload.as_object_mut() {
                obj.entry("run_id").or_insert(serde_json::json!(run_id));
            }
        }
        self.store.events().append_event(&ev).await
    }

    /// 矛盾裁决人工终态单点：双侧 confirm（必带 keep——弃置侧走 archived
    /// 链、kept 侧恢复 active）/ 单侧 confirm（裁决对象即 left）/ dismiss
    /// （两侧恢复）三分支；keep 形态对合不合 → Invalid（keep 在场 ⟺
    /// confirm ∧ 双侧），DAO 单事务落定（不符 → IllegalTransition）；落定
    /// 后逐行同步索引 + conflicts.resolved 审计（warn-not-fail）。
    pub async fn resolve_conflict(
        &self,
        id: &str,
        action: ConflictAction,
        keep: Option<ConflictSide>,
        actor: &str,
    ) -> Result<ConflictRecord> {
        let row = self
            .store
            .conflicts()
            .get_conflict(id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("conflict {id}")))?;
        // keep 形态对合（Invalid → 400）
        match action {
            ConflictAction::Confirm => match (row.right_id.is_some(), keep) {
                (true, None) => {
                    return Err(CoreError::Invalid(
                        "双侧矛盾对 confirm 必带 keep（left|right）".to_string(),
                    )
                    .into());
                }
                (false, Some(_)) => {
                    return Err(CoreError::Invalid(
                        "单侧矛盾对（right 缺席）confirm 不收 keep——裁决对象即 left，\
                         confirm = 恢复 active"
                            .to_string(),
                    )
                    .into());
                }
                _ => {}
            },
            ConflictAction::Dismiss => {
                if keep.is_some() {
                    return Err(CoreError::Invalid(
                        "dismiss 不收 keep（keep 仅 confirm 消费）".to_string(),
                    )
                    .into());
                }
            }
        }
        // 迁移决定（DAO 单事务执行；restore 的 active 侧由 DAO 幂等跳过）
        let to = match action {
            ConflictAction::Confirm => ConflictStatus::Resolved,
            ConflictAction::Dismiss => ConflictStatus::Dismissed,
        };
        let (abandon, restore): (Vec<String>, Vec<String>) = match (action, keep) {
            (ConflictAction::Confirm, Some(ConflictSide::Left)) => (
                vec![row.right_id.clone().expect("双侧形态已由前置对合担保")],
                vec![row.left_id.clone()],
            ),
            (ConflictAction::Confirm, Some(ConflictSide::Right)) => (
                vec![row.left_id.clone()],
                vec![row.right_id.clone().expect("双侧形态已由前置对合担保")],
            ),
            // 单侧 confirm：裁决对象即 left（right.unwrap_or(left) 统一式）
            (ConflictAction::Confirm, None) => (Vec::new(), vec![row.left_id.clone()]),
            // dismiss：双侧在场则两侧都送恢复（active 侧 DAO 幂等跳过）
            (ConflictAction::Dismiss, _) => {
                let mut restore = vec![row.left_id.clone()];
                if let Some(r) = row.right_id.clone() {
                    restore.push(r);
                }
                (Vec::new(), restore)
            }
        };
        let kept = match keep {
            Some(ConflictSide::Left) => row.left_id.clone(),
            Some(ConflictSide::Right) => row.right_id.clone().expect("双侧形态已由前置对合担保"),
            // 单侧 confirm 的 kept = 裁决对象（统一式）
            None => row.right_id.clone().unwrap_or_else(|| row.left_id.clone()),
        };
        let (resolution, reason) = match action {
            ConflictAction::Confirm => (
                format!("keep {kept}"),
                format!("conflict resolved by {actor}: keep {kept}"),
            ),
            ConflictAction::Dismiss => (
                "dismiss false positive".to_string(),
                format!("conflict dismissed by {actor}: false positive"),
            ),
        };
        let outcome = self
            .store
            .conflicts()
            .resolve_conflict(id, to, &resolution, actor, &abandon, &restore, &reason)
            .await?;
        for m in &outcome.migrated {
            self.hooks.sync_index(m);
        }
        self.audit_event(
            EVENT_CONFLICT_RESOLVED,
            actor,
            serde_json::json!({
                "conflict_id": id,
                "action": action.as_str(),
                "keep": keep.map(|s| s.as_str()),
                "actor": actor,
            }),
        )
        .await;
        Ok(outcome.conflict)
    }

    /// 审计事件写（失败仅 warn——审计是安全网非门闩）。async 形态：
    /// `block_on` 在 tokio 线程上有 panic 面，调用点直接 `.await`。
    async fn audit_event(&self, kind: &str, actor: &str, payload: serde_json::Value) {
        let ev = NewEvent {
            kind: kind.to_string(),
            actor: actor.to_string(),
            payload,
        };
        if let Err(e) = self.store.events().append_event(&ev).await {
            tracing::warn!(kind = %kind, error = %e, "proposal audit event write failed");
        }
    }

    /// 版本链（version_no, actor, reason, at），按 version_no 升序。
    pub async fn versions_of(&self, id: &str) -> Result<Vec<VersionRow>> {
        self.store.compliance().list_versions(id).await
    }

    /// 注入 Rewrite 软失效联动开关（缺省 true）；消费点在 capture 路径
    /// （transcripts 域，开关随门面实例走）。
    pub fn set_invalidate_on_rewrite(&self, on: bool) {
        self.invalidate_on_rewrite
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// 按 id 读取记忆（命中时顺带刷新 last_accessed_at）。
    pub async fn get(&self, id: &str) -> Result<Option<Memory>> {
        self.store.memories().get_memory(id).await
    }
}

#[cfg(test)]
mod tests {
    use lingtai_types::model::MemoryStatus;

    /// 状态机现实矩阵锁定：16 组合恰 13 合法——唯一拒绝面 = archived
    /// 逃逸三组（复活唯一正门是 rollback）；自环一律合法（幂等写是既有
    /// 语义）。set_status 不接运行时守卫（守卫在 store 落库侧），本测试
    /// 锁文档化单点 [`MemoryStatus::transition_allowed`] 的现实。
    #[test]
    fn transition_matrix_allows_13_of_16() {
        let all = [
            MemoryStatus::Active,
            MemoryStatus::Pending,
            MemoryStatus::Conflict,
            MemoryStatus::Archived,
        ];
        let mut allowed = 0;
        let mut total = 0;
        for from in &all {
            for to in &all {
                total += 1;
                allowed += u32::from(MemoryStatus::transition_allowed(from.clone(), to.clone()));
            }
        }
        assert_eq!(total, 16);
        assert_eq!(allowed, 13);
        for to in [
            MemoryStatus::Active.clone(),
            MemoryStatus::Pending.clone(),
            MemoryStatus::Conflict.clone(),
        ] {
            assert!(!MemoryStatus::transition_allowed(
                MemoryStatus::Archived.clone(),
                to
            ));
        }
    }
}
