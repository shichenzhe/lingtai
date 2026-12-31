//! Lingtai 组合门面：组合存储
//! 后端（`Arc<dyn StoreBackend>`）+ 检索引擎 + 图谱服务三槽装配，写路径
//! 经 MemoryService/LedgerService（hooks 端口由本门面实现）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};

use crate::{AutoReviewPolicy, LedgerHooks, LedgerService, MemoryService, WriteHooks};
use lingtai_graph::{EntitySubGraph, GraphHit, GraphService};
use lingtai_llm::ChatClient;
use lingtai_search::engine::{
    BackfillReport, ExplainOutcome, ReembedStep, RewriteProduct, SearchEngine, SearchTuning,
    TranscriptHit,
};
use lingtai_search::index::{MemFilter, SearchHit, TranscriptIndexer};
use lingtai_search::timeannot;
use lingtai_search::vector::{Embedder, Reranker};
use lingtai_store::backend::{MemoryOrder, ScopeView, StoreBackend, TranscriptUpsert, VersionRow};
use lingtai_store::export;
use lingtai_store::sqlite::SqliteStore;
use lingtai_types::model::{
    ConflictAction, ConflictRecord, ConflictSide, CoreError, Memory, MemoryStatus, NewEvent,
    NewMemory, NewTranscript, ProposalKind, ProposalPatch, TranscriptRecord, proposal_kind_of,
};

/// 核心门面。
pub struct Lingtai {
    pub store: Arc<dyn StoreBackend>,
    /// 检索引擎（检索方法族 + 索引部件 + 三部件注入槽 + 调参快照——
    /// 领域实现在 lingtai-search；门面方法一行委托，注入器转发引擎
    /// RwLock 槽）。
    pub search: SearchEngine,
    data_dir: PathBuf,
    /// Rewrite 重捕获的软失效联动开关（spec §12.10-4），缺省 **true**
    /// （serve `[dream] invalidate_on_rewrite` 缺省一致；缺省行为变化经
    /// 用户显式批准，spec §12.10-4）。serve 启动按配置注入；capture 面
    /// （REST `/api/capture`）同经 [`Lingtai::capture_transcript`] 消费
    /// ——false = Rewrite 只判定不联动。
    invalidate_on_rewrite: std::sync::atomic::AtomicBool,
    /// 图谱域服务（实体图谱查询面参数 + 消费面方法族
    /// ——领域实现在 lingtai-graph；门面方法一行委托，setter 转发服务
    /// RwLock 槽）。
    pub graph: GraphService,
    /// dream run 上下文（spec 2026-11-28）：scheduler 轮内在位
    /// 的 run_id（小写 ULID）——轮首 set / 轮尾 clear；缺省 None = 无
    /// run 语义（CLI 直跑路径与历史事件同态）。事件门面
    /// [`Self::append_event`] 读本槽向 payload 注 `run_id` additive 键。
    /// 读取克隆快照，不跨 await 持锁（embedder 同款纪律）。
    run_context: Arc<RwLock<Option<String>>>,
    /// 提案自动审装配件（serve 的写入面装配经 DirectBackend 注入；
    /// None = 关——提案恒 pending）。
    proposal_gate: RwLock<Option<crate::ProposalGate>>,
}

/// 记忆写路径的跨域检索副作用：转发检索引擎（MemoryService 经本
/// 端口回调；检索域独立——SearchEngine 接棒，impl 块随门面落本 crate）。
#[async_trait::async_trait]
impl WriteHooks for Lingtai {
    fn index_add(&self, mem: &Memory) -> Result<()> {
        self.search.index_add(mem)
    }

    /// 引擎 sync_index（含 bm25_native 门控与失败告警）。
    fn sync_index(&self, mem: &Memory) {
        self.search.sync_index(mem)
    }

    async fn embed_memory(&self, id: &str) -> anyhow::Result<()> {
        self.search.embed_memory(id).await
    }

    async fn bm25_search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
        self.search.bm25_search(q, f, limit).await
    }
}

/// 底账写路径的跨域检索副作用：转发检索引擎（LedgerService 经本
/// 端口回调；检索域独立——SearchEngine 接棒，impl 块随门面落本 crate）。
#[async_trait::async_trait]
impl LedgerHooks for Lingtai {
    fn transcript_indexable(&self, t: &TranscriptRecord) -> bool {
        TranscriptIndexer::indexable(t)
    }

    /// 段的嵌入向量（文本形态单点在
    /// [`SearchEngine::embed_transcript_text`]——采集写入与向量回填共用）；
    /// embedder 缺席 None = 向量路空转。
    async fn embed_transcript(&self, t: &TranscriptRecord) -> anyhow::Result<Option<Vec<f32>>> {
        self.search.embed_transcript_text(t).await
    }

    fn transcript_index_add(&self, t: &TranscriptRecord) -> anyhow::Result<()> {
        self.search.transcript_index_add(t)
    }

    fn transcript_index_delete(&self, ids: &[&str]) {
        self.search.transcript_index_delete(ids)
    }
}

impl Lingtai {
    /// 打开（或创建）实例：建数据目录 → 开底账（缺省 sqlite——后端注入
    /// 走 [`Lingtai::open_with_backend`]——serve 按 `[storage] backend`
    /// 选择）→ 开索引并以库为准重建（启动路径为一次性同步 IO，与既有行为
    /// 一致）。索引目录只是缓存：打开失败时告警、清空重试一次；仍失败则
    /// 降级为内存空索引（检索无命中但不报错），底账与逃生舱
    /// （get/export_md/snapshot）不受影响。例外：索引锁被占（另一实例在跑）
    /// 是运行冲突而非损坏，直接报错且不动目录。
    pub fn open(data_dir: &Path) -> Result<Lingtai> {
        Self::open_with_dims(data_dir, lingtai_store::sqlite::DEFAULT_DIMS)
    }

    /// 打开（或创建）实例，显式指定向量维度（sqlite-vec vec0 表
    /// 按 dims 建，缺省 [`lingtai_store::sqlite::DEFAULT_DIMS`] = 1024 = bge-m3
    /// 口径；由 serve 的 `[llm.embedding] dims` 接线）。其余语义同
    /// [`Lingtai::open`]。
    pub fn open_with_dims(data_dir: &Path, dims: usize) -> Result<Lingtai> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create data dir {}", data_dir.display()))?;
        let store = SqliteStore::open_with_dims(&data_dir.join("lingtai.db"), dims)?;
        let mems = store.list_memories(None, None, None, None, None, u32::MAX, 0)?;
        // 段索引重建的输入列（全量扫表 id ASC——unprocessed 的
        // 扫描原语带 after_id=None 即全量；purged 行天然排除〔content 已
        // 置空〕，守卫过滤在 TranscriptIndexer::rebuild 内单点收口）
        let segs = store.unprocessed_transcripts(None, u32::MAX, true)?;
        Self::assemble(data_dir, Arc::new(store), mems, segs)
    }

    /// 打开（或创建）实例，注入已建好的存储后端（serve 工厂按
    /// `[storage]` 配置造 `PgStore` / `SqliteStore` 后由此挂上门面）。
    /// PG 等后端数据面全走 async trait，故本构造是 async；`data_dir`
    /// 仍承载 tantivy 索引缓存与快照产物目录（backend=postgres 时不含
    /// 库文件本身）。索引语义同 [`Lingtai::open`]——例外：后端声明
    /// [`StoreBackend::bm25_native`]（pg_search 形态）时 tantivy
    /// 不重建不落盘（内存空索引占位，见 [`Self::assemble`]）。
    pub async fn open_with_backend(
        data_dir: &Path,
        store: Arc<dyn StoreBackend>,
    ) -> Result<Lingtai> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create data dir {}", data_dir.display()))?;
        // pg_search 形态不重建 tantivy，免全量拉取（内存元数据只为
        // 索引重建服务）；段列同款（pg_search 模式段检索走引擎
        // 内置通道，段 tantivy 为内存占位）
        let (mems, segs) = if store.bm25_native() {
            (Vec::new(), Vec::new())
        } else {
            (
                store
                    .list_memories(None, None, None, None, None, u32::MAX, 0)
                    .await?,
                store.unprocessed_transcripts(None, u32::MAX, true).await?,
            )
        };
        Self::assemble(data_dir, store, mems, segs)
    }

    /// 组装：清扫快照残留 → 检索引擎组装（以库为源重建索引：损坏清
    /// 缓存重试一次 / 仍败降内存空索引 / 锁被占直报错——pg_search
    /// 内存占位与段索引同款独立收口，见 [`SearchEngine::new`]）
    /// → 挂剩余门面槽。两个开门面路径（sqlite 同步 / 后端注入 async）
    /// 共用。
    fn assemble(
        data_dir: &Path,
        store: Arc<dyn StoreBackend>,
        mems: Vec<Memory>,
        segs: Vec<TranscriptRecord>,
    ) -> Result<Lingtai> {
        // 清扫上一进程强退可能留下的快照 .tmp 残留（rename 原子性
        // 保证正式名不受影响，残留只占空间；失败仅 warn 不阻断启动）
        sweep_snapshot_tmp(data_dir);
        let search = SearchEngine::new(data_dir, store.clone(), mems, segs)?;
        Ok(Lingtai {
            store: store.clone(),
            search,
            data_dir: data_dir.to_path_buf(),
            invalidate_on_rewrite: std::sync::atomic::AtomicBool::new(true),
            // 图谱域服务缺省装配（实体图谱查询面关——缺省态见 GraphService::new）
            graph: GraphService::new(store.clone()),
            // dream run 上下文缺省 None（无 run 语义——scheduler
            // 轮首 set / 轮尾 clear；CLI 直跑路径恒走缺省态）
            run_context: Arc::new(RwLock::new(None)),
            proposal_gate: RwLock::new(None),
        })
    }

    /// 记忆域服务句柄：按调用构造（借用本门面为 WriteHooks 实现，
    /// store/run_context/软失效开关共享门面槽位——零 Arc 回指环）。
    fn mem_svc(&self) -> MemoryService<'_> {
        MemoryService::new(
            lingtai_store::Store::from_arc(self.store.clone()),
            self,
            &self.run_context,
            &self.invalidate_on_rewrite,
        )
    }

    /// 底账域服务句柄：按调用构造（借用本门面为 LedgerHooks 实现，
    /// store/软失效开关共享门面槽位——零 Arc 回指环）。
    fn ledger_svc(&self) -> LedgerService<'_> {
        LedgerService::new(
            lingtai_store::Store::from_arc(self.store.clone()),
            self,
            &self.invalidate_on_rewrite,
        )
    }

    /// 新增记忆（领域实现：lingtai-memory `MemoryService::add`——归一
    /// 单点 + 底账先落 + 索引失败仅 warn）。
    pub async fn add(&self, m: NewMemory) -> Result<Memory> {
        self.mem_svc().add(m).await
    }

    /// 用户写入面自动审（领域实现：lingtai-memory `MemoryService::
    /// add_reviewed`——pending 判定序与矛盾预检）。
    pub async fn add_reviewed(
        &self,
        m: NewMemory,
        policy: Option<&AutoReviewPolicy>,
    ) -> Result<Memory> {
        self.mem_svc().add_reviewed(m, policy).await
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
        self.mem_svc().update(id, m, actor, reason).await
    }

    /// 翻转状态（永不删除只翻转）：store 落定后同步索引（conflict/archived
    /// 即时对检索不可见）；pending 提案行 × target=Active 走单事务 apply
    /// 分支。转移矩阵文档化单点 = `lingtai_types::model::MemoryStatus::
    /// transition_allowed`（无运行时守卫——守卫在 store 落库侧）。
    /// `expected_scope` = 调用方判权时读到的 scope 前置条件（store 事务内
    /// 比对，不符 `Stale`）；内部系统调用传 None。
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
        expected_scope: Option<&str>,
    ) -> Result<Memory> {
        self.mem_svc()
            .set_status(id, status, actor, reason, expected_scope)
            .await
    }

    /// [`Self::set_status`] 的知情确认形态：`expected_scope` 同父方法；
    /// 批准在途提案时带期望目标置顶态与期望提案内容版本（提案行链上最新
    /// 快照号）——apply 事务内任一不符 → `CoreError::Stale`（REST 409）；
    /// 版本负数 `Invalid`。8 参 allow 有意——同 [`crate::service::
    /// MemoryService::set_status_with_expectation`]。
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
        self.mem_svc()
            .set_status_with_expectation(
                id,
                status,
                actor,
                reason,
                expected_scope,
                expected_target_pinned,
                expected_proposal_version,
            )
            .await
    }

    /// 状态转移面越权被拒的留痕（审计旁路——失败仅 warn）；语义见
    /// [`lingtai_memory::events::EVENT_MEMORIES_STATUS_DENIED`]。
    pub async fn record_status_denied(
        &self,
        action: &str,
        memory_id: &str,
        actor: &str,
        scope: &str,
        needed: &str,
    ) {
        self.mem_svc()
            .record_status_denied(action, memory_id, actor, scope, needed)
            .await
    }

    /// 回滚到指定版本（不带前置条件；深语义见 docs/architecture.md 的归档行一条）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        self.mem_svc().rollback(id, version_no, actor).await
    }

    /// [`Self::rollback`] 的前置条件形态：带调用方声明的链上最新快照号——回滚事务内比对，
    /// 不符 `CoreError::Stale`（REST 409）；负数 `Invalid`。
    pub async fn rollback_with_expectation(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> Result<Memory> {
        self.mem_svc()
            .rollback_with_expectation(id, version_no, actor, expected_latest_version)
            .await
    }

    /// 归档行的恢复转移：只翻状态位、不撤回归档后的编辑（不带前置条件；深语义见 docs/architecture.md）。
    pub async fn restore_archived(&self, id: &str, actor: &str) -> Result<Memory> {
        self.mem_svc().restore_archived(id, actor).await
    }

    /// [`Self::restore_archived`] 的前置条件形态：带调用方声明的链上最新快照号——恢复事务内比对，
    /// 不符 `CoreError::Stale`（REST 409）；负数 `Invalid`。
    pub async fn restore_archived_with_expectation(
        &self,
        id: &str,
        actor: &str,
        expected_latest_version: Option<i64>,
    ) -> Result<Memory> {
        self.mem_svc()
            .restore_archived_with_expectation(id, actor, expected_latest_version)
            .await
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
        self.mem_svc()
            .propose_edit(target_id, patch, actor, reason)
            .await
    }

    /// deprecate 提案：reason 兼作提案 body 与审计 payload。
    pub async fn propose_deprecate(
        &self,
        target_id: &str,
        reason: &str,
        actor: &str,
    ) -> Result<Memory> {
        self.mem_svc()
            .propose_deprecate(target_id, reason, actor)
            .await
    }

    /// 提案自动审装配件：`None` = 关（提案恒 pending）。
    pub fn set_proposal_gate(&self, gate: Option<crate::ProposalGate>) {
        *self
            .proposal_gate
            .write()
            .unwrap_or_else(|e| e.into_inner()) = gate;
    }

    /// edit 提案 + 自动审：先落提案行与 proposed 审计，再按
    /// [`Self::review_proposal`] 判定；自动应用返回目标行，否则返回提案行。
    pub async fn propose_edit_reviewed(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        let proposal = self.propose_edit(target_id, patch, actor, reason).await?;
        Ok(self.review_proposal(&proposal).await.unwrap_or(proposal))
    }

    /// deprecate 提案 + 自动审（语义同 [`Self::propose_edit_reviewed`]）。
    pub async fn propose_deprecate_reviewed(
        &self,
        target_id: &str,
        reason: &str,
        actor: &str,
    ) -> Result<Memory> {
        let proposal = self.propose_deprecate(target_id, reason, actor).await?;
        Ok(self.review_proposal(&proposal).await.unwrap_or(proposal))
    }

    /// 提案自动审：按指针取目标行判域门槛 → edit 判编辑后内容、deprecate
    /// 不判 → 达标即带「期望目标未置顶」应用（actor "auto"）；任一步不
    /// 达标、前置条件判负或应用失败返回 None（提案留 pending）。
    async fn review_proposal(&self, proposal: &Memory) -> Option<Memory> {
        let gate = self
            .proposal_gate
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        let (kind, target_id) = proposal_kind_of(&proposal.sources)?;
        // 域门槛判目标行：deprecate 提案的 type 恒为 feedback，提案行
        // 自身不承载目标的 procedural 豁免。
        let target = match self.store.get_memory_quiet(&target_id).await {
            Ok(Some(target)) => target,
            Ok(None) => {
                tracing::debug!(proposal_id = %proposal.id, target_id = %target_id,
                    "proposal target gone; proposal stays pending");
                return None;
            }
            Err(e) => {
                tracing::warn!(proposal_id = %proposal.id, error = %e,
                    "proposal target read failed; proposal stays pending");
                return None;
            }
        };
        if !crate::proposal_review::in_auto_domain(&target) {
            return None;
        }
        let confidence = match (kind, &gate.judge) {
            (ProposalKind::Deprecate, _) => None,
            (ProposalKind::Edit, None) => Some(crate::DEFAULT_PROPOSAL_CONFIDENCE),
            (ProposalKind::Edit, Some(judge)) => match judge
                .judge(&crate::ProposalJudgeInput {
                    type_: proposal.type_.as_str(),
                    title: proposal.title.as_deref(),
                    body: &proposal.body,
                })
                .await
            {
                Ok(score) => Some(score),
                Err(e) => {
                    tracing::warn!(proposal_id = %proposal.id, error = %e,
                        "proposal judge failed; proposal stays pending (fail-closed)");
                    None
                }
            },
        };
        let crate::ProposalReviewVerdict::Apply(reason) =
            crate::proposal_review::verdict(kind, &gate.policy, confidence)
        else {
            return None;
        };
        // 应用带「期望目标未置顶」：域门槛在判定前判过，判定器调用期间
        // 目标被人工置顶 → Stale → 落下方 Err 臂留 pending
        // 自动审不带提案内容版本（`None` = 不比对，行为不变）：人工批准的令牌取自
        // 审核时看到的版本链，自动审没有这份「看到的链」——判定器读到提案行与应用
        // 之间的窗口不由这个键盖
        match self
            .set_status_with_expectation(
                &proposal.id,
                MemoryStatus::Active,
                "auto",
                &reason,
                None,
                Some(false),
                None,
            )
            .await
        {
            Ok(applied) => Some(applied),
            Err(e) => {
                // Stale 是预期的并发结果（判定器调用期间目标被置顶），不是
                // 故障——不升 warn，免得运维把一次人机竞态读成自动审故障
                if matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))) {
                    tracing::info!(proposal_id = %proposal.id, error = %e,
                        "auto-review apply skipped: target pinned while judging; stays pending");
                } else {
                    tracing::warn!(proposal_id = %proposal.id, error = %e,
                        "proposal auto-review apply failed; proposal stays pending");
                }
                None
            }
        }
    }

    /// 设置 dream run 上下文（scheduler 轮首）：此后经 [`Self::append_event`]
    /// 写入的事件 payload 自动附 `run_id` additive 键（已含显式键不覆盖）。
    pub fn set_dream_run_context(&self, run_id: &str) {
        self.mem_svc().set_dream_run_context(run_id)
    }

    /// 清除 dream run 上下文（scheduler 轮尾）：事件回到无 `run_id` 键
    /// （调度器外事件不归属任何 run）。
    pub fn clear_dream_run_context(&self) {
        self.mem_svc().clear_dream_run_context()
    }

    /// run 上下文读数快照（观测/测试面；克隆不持锁）。
    pub fn dream_run_context(&self) -> Option<String> {
        self.mem_svc().dream_run_context()
    }

    /// 事件门面（`run_id` 注入单点）：run 上下文在位时向对象 payload 注
    /// `run_id` additive 键（已含显式键不覆盖）；非对象 payload 直通。
    /// 用户触发面（login/ingest/retention/webhook）不经本方法。
    pub async fn append_event(&self, ev: NewEvent) -> Result<String> {
        self.mem_svc().append_event(ev).await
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
        self.mem_svc()
            .resolve_conflict(id, action, keep, actor)
            .await
    }

    /// 版本链（version_no, actor, reason, at），按 version_no 升序。
    pub async fn versions_of(&self, id: &str) -> Result<Vec<VersionRow>> {
        self.mem_svc().versions_of(id).await
    }

    /// 目标的在席提案行与它是否已应用过（单开互斥判负时的出路判定——REST 409 正文的
    /// `existing_proposal_id` / `existing_proposal_applied` 数据源；无在席行 → None）。
    pub async fn open_proposal_on(&self, target_id: &str) -> Result<Option<crate::OpenProposal>> {
        crate::proposal_state::open_proposal_on(
            &lingtai_store::Store::from_arc(self.store.clone()),
            target_id,
        )
        .await
    }

    /// 会话回退的软失效联动（spec §12.10-2）——
    /// Rewrite 重捕获后把旧 source 记忆批量置 conflict（Zep Fact
    /// Invalidation 式软失效：不删除，版本链留完整快照可回滚）。
    ///
    /// 目标查询：新格式前缀 `lt:t:<machine>:<session_id>:`（内容寻址
    /// 产物，任意 hash16）。原「精确旧格式双查询」分支已于 2026-12-02
    /// 迁移截断后移除——旧库被最低版本拒绝门拦截，旧格式存量产物不可
    /// 达（live 库实证 `lt:t:` 计数为零）。
    /// 并集中 status ∈ {pending, active} 者逐条 [`Self::set_status`] 置
    /// conflict（reason = `transcript rewritten: session re-captured
    /// (machine=<m>, session=<s>)`，actor = `capture`；索引同步——conflict
    /// 即时对检索不可见）；**已 conflict 跳过**（幂等——连续 Rewrite 重报
    /// 不堆 memory_versions）；**archived 不动**。命中 > 0 落审计事件
    /// [`crate::events::EVENT_MEMORIES_INVALIDATED`] 一条（payload：machine/session 标识 +
    /// memory_ids 截断 [`crate::events::INVALIDATE_EVENT_IDS_MAX`] + overflow 计数；
    /// 零命中不落事件）。返回本次实际失效条数。
    ///
    /// **不含 Rewrite 判定与开关**：三态由
    /// [`lingtai_store::backend::StoreBackend::upsert_transcript_tristate_timed`] 返回，
    /// `[dream] invalidate_on_rewrite = false` 时调用方（REST capture
    /// 接线面）持 Rewrite 判定不联动——本方法不被触达。
    ///
    /// **失效目标按 owner 归属过滤（spec §12.14）**——具名 owner
    /// （如 alice/bob）只失效本人 `personal:<owner>` 库**及其项目子树**
    /// （`personal:<owner>:<project>` 三段——encode
    /// 产侧打标起本人产物可落三段子 scope，精确等值会令其 Rewrite 后不被
    /// 软失效——软失效安全网对新产线失联，且失联条目仍可被 upgrade 聚类
    /// 升格传播已改写内容）的指针命中（记忆归属按 scope 反解取首段）；
    /// `"default"`（未鉴权/单 token 的共享租户）保持
    /// 全量前缀命中不变（零漂移锚点：存量部署 owner 恒 default，行为逐
    /// 字节一致）。
    pub async fn invalidate_transcript_memories(&self, old: &TranscriptRecord) -> Result<usize> {
        self.ledger_svc().invalidate_transcript_memories(old).await
    }

    /// 注入 Rewrite 软失效联动开关（缺省 true）；消费点
    /// [`Self::capture_transcript`]（开关随门面实例走，无 serve 配置同语义）。
    pub fn set_invalidate_on_rewrite(&self, on: bool) {
        self.mem_svc().set_invalidate_on_rewrite(on)
    }

    /// **capture 写入面的 transcript（spec §12.10-1/2）
    /// 落库单点**——三态 upsert（[`StoreBackend::upsert_transcript_tristate_timed`]）
    /// 加 Rewrite 软失效联动（开关开时
    /// [`Self::invalidate_transcript_memories`]）。REST `/api/capture`
    /// 等采集调用方同经此方法，行为一致。
    ///
    /// - Unchanged / Growth：如实判定但**无副作用**（增长语义交给 merge
    ///   兜底；同内容全链路 NOOP）；
    /// - Rewrite 且开关开：联动失效（联动内已落 `memories.invalidated`
    ///   事件与 conflict 版本快照）；开关关：只判定不联动；
    /// - 联动失败向上传播（transcript 已先落库：错误如实报给调用方，
    ///   重试同内容将判 Unchanged 不再触发——仅库故障场景的极端边角）。
    ///
    /// 返回三态结果供调用方观测（两面响应形状冻结——REST 204 无体 /
    /// MCP 工具回 "ok"，`replaced` 目前仅日志消费）。
    ///
    /// `t.owner` 是租户归属的唯一事实源，
    /// 门面单点校验非空（空串/纯空白 = 调用面漏填身份——明确报错而非
    /// 静默落库产生不可归属的共享行）；Rewrite 软失效联动同 owner 判定
    /// （[`Self::invalidate_transcript_memories`] 按 `t.owner` 归属过滤）。
    pub async fn capture_transcript(&self, t: &NewTranscript) -> Result<TranscriptUpsert> {
        self.capture_transcript_timed(t, None).await
    }

    /// [`Self::capture_transcript`] 的时间保真
    /// 形态：`at = Some(RFC3339)` 时以**事件时间**落库（自举回填路径——
    /// Claude Code 会话 jsonl 窗首消息 timestamp；transcripts.at
    /// 起是检索时间上下文与 `lt:t:` 指针日期面的事实源，回填取墙钟会污染
    /// 整条时间线，时间保真是本里程碑立项目标）；`None` 时与既有口逐字节
    /// 一致（服务端墙钟——既有调用面零漂移）。
    ///
    /// `at` 解析失败 → `CoreError::Invalid`（fail-closed：不静默回落墙钟
    /// ——静默回落比报错更危险，错位时间一旦落库不可事后区分）。owner
    /// 校验 / Rewrite 软失效联动与既有口同源（单实现两形态）。
    pub async fn capture_transcript_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> Result<TranscriptUpsert> {
        self.ledger_svc().capture_transcript_timed(t, at).await
    }

    /// 段出索引：删段向量行
    /// ([`StoreBackend::transcript_delete_vec`]) + 删 tantivy 段文档
    /// ([`TranscriptIndexer::delete`])。三个清理联动点的公共原语：capture
    /// 轮换旧行 / 保留清理（`purged_at` 置位）/ GDPR 抹除。双后端
    /// 语义一致（PG 段向量 FK CASCADE 下删除为空集 no-op，显式调用保持
    /// 两后端同序同义——[`PgStore::transcript_delete_vec`] 同注）。向量删除
    /// 失败上抛 `Err`（调用方 warn 降级）；tantivy 删除 best-effort
    /// （[`TranscriptIndexer::delete`] 签名无 Result，brief 裁定）。
    pub async fn deindex_transcript(&self, id: &str) -> anyhow::Result<()> {
        self.ledger_svc().deindex_transcript(id).await
    }

    /// 按会话键 tombstone 段行并同步出索引（段向量行 + 段索引文档），
    /// 返回被 tombstone 的行 id。docs 孤儿清理走这里——索引联动收在
    /// 记忆域（[`LedgerService::tombstone_sessions`]），调用方漏不掉。
    pub async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        self.ledger_svc()
            .tombstone_sessions(owner, machine, session_ids, now_rfc3339)
            .await
    }

    /// 按 id 读取记忆（命中时顺带刷新 last_accessed_at）。
    pub async fn get(&self, id: &str) -> Result<Option<Memory>> {
        self.mem_svc().get(id).await
    }

    /// BM25 检索（同步——行为见 [`SearchEngine::search`]）：
    /// 一行委托检索引擎。
    pub fn search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
        self.search.search(q, f, limit)
    }

    /// BM25 检索（async 通道形态——行为见 [`SearchEngine::bm25_search`]，
    /// dream 相似检索消费面）：一行委托检索引擎。
    pub async fn bm25_search(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.search.bm25_search(q, f, limit).await
    }

    // ---- 向量召回 + RRF 融合 + 条件 rerank（领域实现：
    // lingtai-search::SearchEngine——门面委托 + 调参一次赋值） ----

    /// 注入/移除嵌入器（`None` = 向量召回关闭）。serve 启动时按
    /// `[llm.embedding]` 注入；降级铁则：缺配置即不注入，不报错。
    pub fn set_embedder(&self, e: Option<Embedder>) {
        self.search.set_embedder(e)
    }

    /// 嵌入器是否在场（无 embedder 的消费面据此整级 skip）。presence-only 探查。
    pub fn has_embedder(&self) -> bool {
        self.search.has_embedder()
    }

    /// 注入/移除精排器（`None` = 不精排）。仅 `[llm.reranker]` 配置时注入。
    pub fn set_reranker(&self, r: Option<Reranker>) {
        self.search.set_reranker(r)
    }

    /// 注入/移除查询改写器（`None` = 改写关闭，缺省态）。仅 `[llm.chat]`
    /// 配置且 `[search] query_rewrite = true` 时由 serve 注入（降级
    /// 铁则：缺任一配置即不注入，不报错）。
    pub fn set_query_rewriter(&self, c: Option<ChatClient>) {
        self.search.set_query_rewriter(c)
    }

    /// 检索调参一次赋值（原 13 个 set_* 调参口的收敛形态）：整体写前经
    /// [`SearchTuning::normalized`] 归一（钳制语义单点收编——rrf_k /
    /// rerank_top / hybrid_recall / transcript_top_k 0→1、road_weights
    /// 负→0）。serve 启动单点构造注入；测试 read-modify-apply 消费
    /// [`Self::search_tuning`]。
    pub fn apply_search_tuning(&self, t: SearchTuning) {
        self.search.apply_tuning(t)
    }

    /// 检索调参快照读（read-modify-apply 消费面；克隆不持锁）。
    pub fn search_tuning(&self) -> SearchTuning {
        self.search.tuning()
    }

    /// 读 transcript 通道两路召回窗当前值（REST `/api/search` 与
    /// MCP direct 面拼包络时的 `top_k` 实参——通道独立窗不与 memory
    /// 通道 limit 共享，spec §1.2；[`Self::entity_graph_hops`] 同款只读
    /// getter）。
    pub fn transcript_top_k(&self) -> usize {
        self.search.transcript_top_k()
    }

    /// 读 transcript snippet 渲染模式当前值（REST `/api/search`
    /// 与 MCP direct 面拼 `transcript_hits` 包络时的渲染分派实参——
    /// [`Self::transcript_top_k`] 同款只读 getter）。
    pub fn transcript_render(&self) -> timeannot::TranscriptRender {
        self.search.transcript_render()
    }

    /// 实体图谱查询面参数注入（`[dream.entity_graph]`，serve 启动单点
    /// 注入；hops 钳 `1..=2`——领域实现：lingtai-graph
    /// `GraphService::set_entity_graph_query`）。
    pub fn set_entity_graph_query(&self, enabled: bool, hops: u32) {
        self.graph.set_entity_graph_query(enabled, hops)
    }

    /// 实体图谱查询面开关读数（false = graph_hits 键不出现——领域实现：
    /// lingtai-graph `GraphService::entity_graph_enabled`）。
    pub fn entity_graph_enabled(&self) -> bool {
        self.graph.entity_graph_enabled()
    }

    /// 实体图谱 hops 读数（钳后形态，消费面缺省跳数值——领域实现：
    /// lingtai-graph `GraphService::entity_graph_hops`）。
    pub fn entity_graph_hops(&self) -> u32 {
        self.graph.entity_graph_hops()
    }

    /// **graph_hits 消费面**（查询串 → 实体锚定 → 子图线性化，产出
    /// 独立上下文块；enabled + personal 双门、别名 fail-open 与 hops
    /// 钳制在服务内收口——领域实现：lingtai-graph
    /// `GraphService::search_graph_hits`）。
    pub async fn search_graph_hits(
        &self,
        q: &str,
        scope: &str,
        hops: u32,
    ) -> Result<Vec<GraphHit>> {
        self.graph.search_graph_hits(q, scope, hops).await
    }

    /// 实体图谱邻域查询（`GET /api/graph/entities` 的核心面：seed
    /// canonical/别名双解析 → 邻接子图 → 子图内无向度数装配；双 miss
    /// → `Ok(None)`——领域实现：lingtai-graph
    /// `GraphService::entity_neighborhood`）。
    pub async fn entity_neighborhood(
        &self,
        name: &str,
        scope: &str,
        hops: u32,
    ) -> Result<Option<EntitySubGraph>> {
        self.graph.entity_neighborhood(name, scope, hops).await
    }

    /// 记忆的嵌入文本：title + 空行 + body（无标题即 body）——领域实现
    /// 在 [`SearchEngine::embed_text`]（dream cross_check 的对账查询向量
    /// 同此形态现场重嵌入，查询与库内存量向量同域）。
    pub fn embed_text(m: &Memory) -> String {
        SearchEngine::embed_text(m)
    }

    /// 取 title+\n\n+body 嵌入并写向量行（行为见
    /// [`SearchEngine::embed_memory`]——embedder 缺席空转 Ok(())；LLM
    /// 失败 Err 由调用方 warn 降级）。
    pub async fn embed_memory(&self, id: &str) -> anyhow::Result<()> {
        self.search.embed_memory(id).await
    }

    /// 现场嵌入一段文本返回查询向量（行为见 [`SearchEngine::embed_query`]
    /// ——dream cross_check 对账近邻检索的查询路；embedder 缺席 None）。
    pub async fn embed_query(&self, text: &str) -> anyhow::Result<Option<Vec<f32>>> {
        self.search.embed_query(text).await
    }

    /// 混合检索（查询面——双路融合管线与降级语义见
    /// [`SearchEngine::hybrid_search`]）：一行委托检索引擎。
    pub async fn hybrid_search(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.search.hybrid_search(q, f, limit).await
    }

    /// 可解释混合检索（行为见 [`SearchEngine::hybrid_search_explain`]，
    /// REST `/api/search?explain=1` 的后端）：一行委托检索引擎。
    pub async fn hybrid_search_explain(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
    ) -> Result<ExplainOutcome> {
        self.search.hybrid_search_explain(q, f, view, limit).await
    }

    /// 带带外改写产物的混合检索（行为见
    /// [`SearchEngine::hybrid_search_outcome`]，同请求双通道单次改写）：
    /// 一行委托检索引擎。
    pub async fn hybrid_search_outcome(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
    ) -> Result<ExplainOutcome> {
        self.search.hybrid_search_outcome(q, f, view, limit).await
    }

    /// 行级可见混合检索（行为见
    /// [`SearchEngine::hybrid_search_visible`]）：一行委托检索引擎。
    pub async fn hybrid_search_visible(
        &self,
        q: &str,
        f: &MemFilter,
        view: &ScopeView,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.search.hybrid_search_visible(q, f, view, limit).await
    }

    /// transcripts 段混合检索（行为见
    /// [`SearchEngine::transcript_search`]，守卫缺省关恒空）：一行委托
    /// 检索引擎。
    pub async fn transcript_search(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
        pre_rewrite: Option<&RewriteProduct>,
    ) -> Result<Vec<TranscriptHit>> {
        self.search
            .transcript_search(q, owner, limit, pre_rewrite)
            .await
    }

    /// 补齐缺失向量、重算掉队的向量行（记忆与会话段；行为见
    /// [`SearchEngine::backfill_embeddings`]——embedder 缺席 0/0 空转，
    /// 能力关闭不报错）：一行委托检索引擎。
    pub async fn backfill_embeddings(&self, batch: usize) -> Result<BackfillReport> {
        self.search.backfill_embeddings(batch).await
    }

    /// 强制重嵌一步（换嵌入模型后重算已有向量；行为见
    /// [`SearchEngine::reembed_step`]）：一行委托检索引擎。
    pub async fn reembed_step(&self, batch: usize, cursor: Option<&str>) -> Result<ReembedStep> {
        self.search.reembed_step(batch, cursor).await
    }

    /// 导出 Markdown 文件树（逃生舱），返回导出根目录。
    pub async fn export_md(&self, out: &Path) -> Result<PathBuf> {
        export::export_all(self.store.as_ref(), out).await
    }

    /// 数据目录只读引用（快照/索引缓存根——serve 系统 observational
    /// 面消费，R8-F/M118）。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 库快照：`<data_dir>/backups/lingtai-<yyyyMMddTHHmmss><后端后缀>`
    /// （sqlite `.db` / pg 的 pg_dump 产物 `.dump`——后缀按后端取，T2
    /// Minor-2 收编；备份 prune 对两种后缀统一轮转）。
    pub async fn snapshot(&self) -> Result<PathBuf> {
        let dir = self.data_dir.join("backups");
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("create backups dir {}", dir.display()))?;
        let name = format!(
            "lingtai-{}{}",
            chrono::Utc::now().format("%Y%m%dT%H%M%S"),
            self.store.snapshot_suffix()
        );
        let dst = dir.join(name);
        self.store.snapshot_to(&dst).await?;
        Ok(dst)
    }

    /// scope 内记忆的 Memory.md 视图：按 modified 降序，至多 `max_lines` 行。
    /// 走 [`StoreBackend::list_memories_ranged`]
    /// 显式滤 TTL 过期行（与 REST 列表/检索缺省同口径——SQL 下推，分页
    /// 窗口在过滤后行集上取）。
    pub async fn index_view(&self, scope: &str, max_lines: usize) -> Result<String> {
        let limit = u32::try_from(max_lines).unwrap_or(u32::MAX);
        let mems = self
            .store
            .list_memories_ranged(
                None,
                None,
                Some(&[scope.to_string()][..]),
                None,
                None,
                None,
                None,
                None,
                true,
                None,
                MemoryOrder::ModifiedAtDesc,
                limit,
                0,
            )
            .await?;
        let mut out = String::new();
        for m in &mems {
            let date = m.occurred_at.split('T').next().unwrap_or("");
            out.push_str(&format!(
                "- [{}] memories/{} · {} · {}\n",
                export::label(m),
                m.id,
                m.type_.as_str(),
                date
            ));
        }
        Ok(out)
    }
}

/// 启动清扫 backups 目录的快照 `.tmp` 残留。目录缺失/清扫
/// 失败仅 warn，绝不阻断打开。
fn sweep_snapshot_tmp(data_dir: &Path) {
    let dir = data_dir.join("backups");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("lingtai-") && name.ends_with(".tmp") {
            match std::fs::remove_file(e.path()) {
                Ok(()) => tracing::warn!(tmp = %name,
                    "removed stale snapshot tmp leftover at startup"),
                Err(err) => tracing::warn!(tmp = %name, error = %err,
                    "could not remove stale snapshot tmp leftover at startup"),
            }
        }
    }
}

#[cfg(test)]
#[path = "facade_tests.rs"]
mod tests;
