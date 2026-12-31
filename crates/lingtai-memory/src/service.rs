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
    NewEvent, NewMemory, ProposalKind, ProposalPatch, is_reserved_proposal_pointer,
    negative_proposal_version_msg, proposal_approval_of, reserved_proposal_pointer,
    reserved_proposal_pointer_msg,
};
use lingtai_types::reasons;

use crate::events::{
    EVENT_CONFLICT_RESOLVED, EVENT_MEMORIES_ADDED, EVENT_MEMORIES_APPROVED,
    EVENT_MEMORIES_INVALIDATED, EVENT_MEMORIES_STATUS_DENIED, EVENT_MEMORY_DEPRECATE_APPLIED,
    EVENT_MEMORY_DEPRECATE_PROPOSED, EVENT_MEMORY_EDIT_APPLIED, EVENT_MEMORY_EDIT_PROPOSED,
};
use crate::hooks::WriteHooks;

/// store 单开互斥判负的文案标记：两后端 `propose_memory_*` 答 `an open proposal
/// already exists for memory <id>`，REST 的 409 判定认同一句。
const OPEN_PROPOSAL_CONFLICT_MARK: &str = "an open proposal already exists";

/// 在席提案行已应用时的互斥文案：前半句与 store 的互斥文案逐字相同，冒号后点名
/// 提案行、说明它已应用、给出路（去审核队列归档后再提）。
fn applied_open_proposal_msg(target_id: &str, proposal_id: &str) -> String {
    format!(
        "{OPEN_PROPOSAL_CONFLICT_MARK} for memory {target_id}: proposal {proposal_id} was already \
         applied — archive it in the review queue before proposing again"
    )
}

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

    /// 新增记忆：先落底账再进索引，索引失败仅 warn 不阻断（bm25_native 跳过
    /// tantivy 写入）。expires_at/trigger_at/occurred_at 归一单点在此：非法值
    /// Invalid fail-fast；`sources` 带保留提案指针同拒（提案行只经 propose_* 出生）。
    pub async fn add(&self, m: NewMemory) -> Result<Memory> {
        // 所有写面汇于此（REST save / MCP memory_add 两形态 / upsert 新建臂 /
        // CLI / hooks）：保留的提案指针在落库前拒
        if let Some(entry) = reserved_proposal_pointer(&m.sources) {
            return Err(CoreError::Invalid(reserved_proposal_pointer_msg(entry)).into());
        }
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
        let m = match m.occurred_at {
            None => m,
            Some(raw) => {
                let normalized = lingtai_store::backend::normalize_occurred_at(&raw)?;
                NewMemory {
                    occurred_at: Some(normalized),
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

    /// 用户写入面自动审（仅判落 pending 的行）：无 policy / procedural / 低置信 /
    /// 矛盾预检命中留 pending 落 `memories.added`；通过则翻 Active 落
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
                if let Ok(hits) = self.hooks.bm25_search(&mem.body, &f, 5).await
                    && hits
                        .iter()
                        .any(|h| h.id != mem.id && (h.score as f64) >= floor)
                {
                    self.audit_memory_added(&mem).await;
                    return Ok(mem);
                }
            }
            let reason = format!("auto:confidence>={}", p.min_confidence);
            // set_status 单点已落 memories.approved（同 payload 三键，
            // M101 去双发——原显式 audit_event 移除）。
            let _active = self
                .set_status(&mem.id, MemoryStatus::Active, "auto", &reason, None)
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
    /// 索引失败仅 warn 不回滚（索引是可重建缓存）。不得给既有行新增
    /// 保留提案指针（旧值里已有的照常保留）——违者 `Invalid`。
    pub async fn update(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        // 调用方并入的提案指针若不在旧值里即拒——现状的调用方都不带新的提案
        // 指针（PATCH、upsert 更新臂沿用旧 sources，dream 画像轮自带 lt:profile:），
        // 这里是纵深；静默读旧值只为比对，不触行 recency
        if m.sources.iter().any(|s| is_reserved_proposal_pointer(s))
            && let Some(old) = self.store.memories().get_memory_quiet(id).await?
            && let Some(entry) = m
                .sources
                .iter()
                .find(|s| is_reserved_proposal_pointer(s) && !old.sources.contains(s))
        {
            return Err(CoreError::Invalid(reserved_proposal_pointer_msg(entry)).into());
        }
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
    /// 守卫——守卫在 store 落库侧条件更新）。`expected_scope` 是调用方
    /// （REST 转移面）判权时读到的 scope 前置条件，store 事务内行锁后比
    /// 对——内部系统调用传 None。
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> Result<Memory> {
        self.set_status_with_expectation(id, status, actor, reason, expected_scope, None, None)
            .await
    }

    /// [`Self::set_status`] 的知情确认形态：`expected_scope` 同父方法
    /// （REST 转移面判权时读到的 scope，store 事务内比对）；批准在途提案
    /// 时带「期望目标置顶态」与「期望提案内容版本」（调用方声明的提案行
    /// 链上最新快照号）——apply 事务内不符答 `Stale`（REST 409），提案与
    /// 目标都不动；版本负数 → `Invalid`。两个期望只对批准在途提案有对象：
    /// 其余路径带任一 → `Invalid`。
    /// 8 参（含 self）= 既有两期望 + expected_scope：前置条件族同落一
    /// 签名比聚参 struct 直白（store 契约 `list_memories_ranged` 同款 allow 有意）。
    #[allow(clippy::too_many_arguments)]
    pub async fn set_status_with_expectation(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
        expected_target_pinned: Option<bool>,
        expected_proposal_version: Option<i64>,
    ) -> Result<Memory> {
        // 负数不是任何调用方「看到过」的版本号：请求写错了，不是视图过期——答 Invalid，
        // 不让它落进比对里变成 Stale
        if let Some(expected) = expected_proposal_version
            && expected < 0
        {
            return Err(CoreError::Invalid(negative_proposal_version_msg(expected)).into());
        }
        // 提案批准流单点：pending 提案行 × target=Active → 单事务 apply
        // （返回目标行）；其余转换走既有路径。判定单源 proposal_approval_of
        // （REST 批量面据同一函数决定期望键对哪一条生效）；目标非 Active 时
        // 不读行——短路只决定要不要读，判定仍在单源里。
        if status == MemoryStatus::Active
            && let Some(p) = self.store.memories().get_memory_quiet(id).await?
            && let Some(kind) = proposal_approval_of(&p, &status)
        {
            // expected_scope 只对通用路径有对象：apply 事务自有「提案行与目标
            // 同 scope」守卫（存量伪造行批准 422），带上即拒——不静默忽略
            if expected_scope.is_some() {
                return Err(CoreError::Invalid(
                    "expected_scope applies only to the generic status path; approving a \
                     pending proposal is scope-guarded by the apply transaction itself"
                        .into(),
                )
                .into());
            }
            let apply_reason = match kind {
                ProposalKind::Edit => reasons::EDIT_PROPOSAL_APPLY,
                ProposalKind::Deprecate => reasons::DEPRECATE_PROPOSAL_APPLY,
            };
            let mem = self
                .store
                .memories()
                .apply_memory_proposal(
                    id,
                    actor,
                    apply_reason,
                    expected_target_pinned,
                    expected_proposal_version,
                )
                .await?;
            // `target_pinned`：应用时目标已置顶——true 只出自带键的知情批准
            // （自动审恒带「期望未置顶」，进不到置顶目标上的应用），不以 actor 为准。
            // `expected_target_pinned`：知情位——请求带键才是那个布尔值、不带是
            // null；`reason`：调用方原文（入口痕迹，深语义见 docs/architecture.md §8.2）。
            let applied = serde_json::json!({
                "proposal_id": id, "target_id": mem.id, "actor": actor,
                "target_pinned": mem.pinned,
                "expected_target_pinned": expected_target_pinned, "reason": reason,
            });
            if kind == ProposalKind::Edit {
                self.audit_event(EVENT_MEMORY_EDIT_APPLIED, actor, applied)
                    .await;
            } else {
                self.audit_event(EVENT_MEMORY_DEPRECATE_APPLIED, actor, applied)
                    .await;
            }
            self.hooks.sync_index(&mem);
            // edit 是内容变更：写后重嵌（对称落点：PATCH / 回滚），失败仅 warn。排在审计
            // 事件与索引同步之后——重嵌是这里唯一的外部 I/O（嵌入客户端缺省总超时 60 秒），
            // 端点挂着时审计留痕与索引一致不受它拖累（回滚同序）
            if kind == ProposalKind::Edit
                && let Err(e) = self.hooks.embed_memory(&mem.id).await
            {
                tracing::warn!(memory_id = %mem.id, error = %e,
                                "re-embed after proposal apply failed; vector stale until next backfill");
            }
            return Ok(mem);
        }
        // 期望只对批准在途提案有对象：落到通用路径还带期望 = 调用方误用
        // ——拒而不静默忽略（忽略会让调用方以为前置条件生效了）
        if expected_target_pinned.is_some() {
            return Err(CoreError::Invalid(
                "expected_target_pinned applies only to approving a pending proposal".into(),
            )
            .into());
        }
        if expected_proposal_version.is_some() {
            return Err(CoreError::Invalid(
                "expected_proposal_version applies only to approving a pending proposal".into(),
            )
            .into());
        }
        // 保留 reason 同理：它是提案行「已应用」的事实源（版本链里应用归档
        // 快照的 reason），只许 apply 事务写——通用路径带上它会伪造出「已应用」
        if reason == reasons::PROPOSAL_ROW_ARCHIVED {
            return Err(CoreError::Invalid(reasons::reserved_reason_msg(reason)).into());
        }
        let mem = self
            .store
            .memories()
            .set_status(id, status, actor, reason, expected_scope)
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

    /// 回滚到指定版本（不带前置条件；带期望值的形态是 [`Self::rollback_with_expectation`]）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        self.rollback_with_expectation(id, version_no, actor, None)
            .await
    }

    /// 回滚到指定版本：store 在同一事务里快照旧行、整体覆盖并落 `memories.rolled_back`，
    /// 成功后同步索引；title / body 变了的回退再重嵌向量（失败仅 warn），没变且这一行有
    /// 向量行的（纯状态回退）向量仍对得上内容、不打嵌入端点；没有向量行的回退照旧重嵌
    /// （补上向量）。期望值 = 调用方声明的链上最新快照号，回滚事务内在行锁之后比对——
    /// 不符 `Stale`（REST 409）；负数 `Invalid`。
    pub async fn rollback_with_expectation(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> Result<Memory> {
        // 负数不是任何调用方「看到过」的版本号：请求写错了，不是视图过期——答 Invalid，
        // 不让它落进比对里变成 Stale
        if let Some(expected) = expected_latest_version
            && expected < 0
        {
            return Err(CoreError::Invalid(format!(
                "expected_latest_version must be a version number (>= 0), got {expected}"
            ))
            .into());
        }
        let rolled = self
            .store
            .memories()
            .rollback_memory(id, version_no, actor, expected_latest_version)
            .await?;
        let mem = rolled.memory;
        // 索引同步不变：状态位可能变了（检索按 status 过滤）
        self.hooks.sync_index(&mem);
        // 回滚是一次内容写，写后重嵌向量（对称落点：PATCH / edit 提案应用）。前像是 store
        // 在事务里读到并快照的那一行：这一行有向量行、title / body 又与回滚后逐字相同 =
        // 向量仍对得上内容，这一次嵌入调用省掉（纯状态回退）；没有向量行的回退（写入时没配
        // embedder / 当时嵌入失败）照旧重嵌——否则这一行在向量检索里不可见、`backfill_secs = 0`
        // 的部署永远不会补。排在索引同步之后：
        // 重嵌是这里唯一的外部 I/O（审计事件已在回滚事务里落定；嵌入客户端缺省总超时
        // 60 秒），端点挂着时索引一致不受它拖累（见 docs/architecture.md）
        if rolled.has_vector
            && rolled.previous.title == mem.title
            && rolled.previous.body == mem.body
        {
            tracing::debug!(memory_id = %mem.id,
                "rollback left title/body unchanged and the row has its vector; embedder not called");
        } else if let Err(e) = self.hooks.embed_memory(&mem.id).await {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "re-embed after rollback failed; vector stays at the pre-rollback content \
                 until re-embedded (lingtai embed)");
        }
        Ok(mem)
    }

    /// 归档行的恢复转移（不带前置条件；带期望值的形态是 [`Self::restore_archived_with_expectation`]）。
    pub async fn restore_archived(&self, id: &str, actor: &str) -> Result<Memory> {
        self.restore_archived_with_expectation(id, actor, None)
            .await
    }

    /// 归档行的恢复转移：store 在同一事务里快照归档行、只翻状态位（目标 = 归档前那一版的状态）并落
    /// `memories.restored`，成功后同步索引、只对没有向量行的行重嵌（失败仅 warn）。期望值 = 调用方声明的
    /// 链上最新快照号，恢复事务内在行锁之后比对——不符 `Stale`（REST 409）；负数 `Invalid`。
    pub async fn restore_archived_with_expectation(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> Result<Memory> {
        // 负数不是任何调用方「看到过」的版本号：请求写错了，不是视图过期——答 Invalid（回滚同款）
        if let Some(expected) = expected_latest_version
            && expected < 0
        {
            return Err(CoreError::Invalid(format!(
                "expected_latest_version must be a version number (>= 0), got {expected}"
            ))
            .into());
        }
        let restored = self
            .store
            .memories()
            .restore_archived(id, actor, expected_latest_version)
            .await?;
        let mem = restored.memory;
        // 索引同步不变：状态位变了（检索按 status 过滤）
        self.hooks.sync_index(&mem);
        // 恢复不动内容——title / body 与前像逐字相同，回滚那段「有向量行且内容没变就不重嵌」的判定
        // 在这里只剩「有向量行」一个条件；没有向量行的（写入时没配 embedder / 当时嵌入失败）重嵌
        // 一次补上——否则这一行在向量检索里不可见、`backfill_secs = 0` 的部署永远不会补。排在
        // 索引同步之后（回滚同款理由：重嵌是这里唯一的外部 I/O）
        if restored.has_vector {
            tracing::debug!(memory_id = %mem.id,
                "restore kept title/body and the row has its vector; embedder not called");
        } else if let Err(e) = self.hooks.embed_memory(&mem.id).await {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "re-embed after restore failed; the row stays without a vector until backfilled \
                 (lingtai embed)");
        }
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
        let proposal = match self
            .store
            .memories()
            .propose_memory_edit(target_id, patch)
            .await
        {
            Ok(p) => p,
            Err(e) => return Err(self.open_conflict(target_id, e).await),
        };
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
        let proposal = match self
            .store
            .memories()
            .propose_memory_deprecation(target_id, reason)
            .await
        {
            Ok(p) => p,
            Err(e) => return Err(self.open_conflict(target_id, e).await),
        };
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

    /// 单开互斥判负时的出路文案：在席提案行已应用过（复活的行仍占着互斥位）就把 store 的
    /// 互斥文案换成带出路的句子——前半句逐字不变（REST 据它认互斥），后半句点名提案行、给出路
    /// （MCP 没有驳回工具，agent 只能从这句读到出路）；不在席或没应用过上抛原错误，查在席行失败只 warn。
    async fn open_conflict(&self, target_id: &str, e: anyhow::Error) -> anyhow::Error {
        let is_mutex = matches!(
            e.downcast_ref::<CoreError>(),
            Some(CoreError::Invalid(m)) if m.contains(OPEN_PROPOSAL_CONFLICT_MARK)
        );
        if !is_mutex {
            return e;
        }
        match crate::proposal_state::open_proposal_on(&self.store, target_id).await {
            Ok(Some(crate::OpenProposal { id, applied: true })) => {
                CoreError::Invalid(applied_open_proposal_msg(target_id, &id)).into()
            }
            Ok(_) => e,
            Err(lookup) => {
                tracing::warn!(target_id, error = %lookup,
                    "open proposal lookup failed; answering the plain mutex conflict");
                e
            }
        }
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
    /// 用户触发面（login/ingest/retention/webhook）不经本方法。
    pub async fn append_event(&self, ev: NewEvent) -> Result<String> {
        let mut ev = ev;
        if let Some(run_id) = self.dream_run_context()
            && let Some(obj) = ev.payload.as_object_mut()
        {
            obj.entry("run_id").or_insert(serde_json::json!(run_id));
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
            tracing::warn!(kind = %kind, error = %e, "audit event write failed");
        }
    }

    /// 状态转移面越权被拒的留痕（#62/#85，审计旁路——同 [`Self::
    /// audit_event`] 失败仅 warn）：kind 见 [`crate::events::
    /// EVENT_MEMORIES_STATUS_DENIED`]，payload 点名动作、行、判权时的
    /// scope 与所需角色，供存量伪造行巡检与越权探测排查。
    pub async fn record_status_denied(
        &self,
        action: &str,
        memory_id: &str,
        actor: &str,
        scope: &str,
        needed: &str,
    ) {
        self.audit_event(
            EVENT_MEMORIES_STATUS_DENIED,
            actor,
            serde_json::json!({
                "memory_id": memory_id, "action": action,
                "scope": scope, "needed": needed,
            }),
        )
        .await;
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
    /// 逃逸三组（离开归档态走 rollback / restore_archived 两个正门）；自环一律合法（幂等写是既有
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
