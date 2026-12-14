//! Lingtai 组合门面：组合存储
//! 后端（`Arc<dyn StoreBackend>`）+ 检索引擎 + 图谱服务三槽装配，写路径
//! 经 MemoryService/LedgerService（hooks 端口由本门面实现）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};

use crate::{AutoReviewPolicy, LedgerHooks, LedgerService, MemoryService, WriteHooks};
use lingtai_graph as graph;
use lingtai_graph::{EntitySubGraph, GraphHit, GraphService};
use lingtai_llm::ChatClient;
use lingtai_search::engine::{
    BackfillReport, ExplainOutcome, ReembedStep, RewriteProduct, SearchEngine, SearchTuning,
    TranscriptHit,
};
use lingtai_search::index::{MemFilter, SearchHit, TranscriptIndexer};
use lingtai_search::timeannot;
use lingtai_search::vector::{Embedder, Reranker};
use lingtai_store::backend::{
    MemoryOrder, NewEdge, ScopeView, StoreBackend, TranscriptUpsert, VersionRow,
};
use lingtai_store::export;
use lingtai_store::sqlite::SqliteStore;
use lingtai_types::model::{
    ConflictAction, ConflictRecord, ConflictSide, Memory, MemoryStatus, NewEvent, NewMemory,
    NewTranscript, ProposalPatch, TranscriptRecord,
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
    /// 用户显式批准，spec §12.10-4）。serve 启动按配置注入；capture 两面
    /// （REST `/api/capture` 与 MCP `session_capture` 直连）同经
    /// [`Lingtai::capture_transcript`] 消费——false = Rewrite 只判定不联动。
    invalidate_on_rewrite: std::sync::atomic::AtomicBool,
    /// 检索曝光记档开关（spec 2026-12-08-exposure-signals），缺省
    /// **true**（serve `[search] exposure_log` 注入；false = 用户面检索
    /// 不落 `memory.exposed`——events 增速的运维逃生舱）。REST `/api/search`
    /// 与 MCP `memory_search` 两采集点经 [`Self::record_exposure`] 单点消费。
    exposure_log: std::sync::atomic::AtomicBool,
    /// 图谱域服务（查询后端/边镜像/实体图谱参数三槽 + 消费面方法族
    /// ——领域实现在 lingtai-graph；门面方法一行委托，setter 转发服务
    /// RwLock 槽）。
    pub graph: GraphService,
    /// dream run 上下文（spec 2026-11-28）：scheduler 轮内在位
    /// 的 run_id（小写 ULID）——轮首 set / 轮尾 clear；缺省 None = 无
    /// run 语义（CLI 直跑路径与历史事件同态）。事件门面
    /// [`Self::append_event`] 读本槽向 payload 注 `run_id` additive 键。
    /// 读取克隆快照，不跨 await 持锁（embedder 同款纪律）。
    run_context: Arc<RwLock<Option<String>>>,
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
            exposure_log: std::sync::atomic::AtomicBool::new(true),
            // 图谱域服务缺省装配（RelationalGraph 挂本 store / 边镜像
            // None / 实体图谱查询面关——三槽缺省态见 GraphService::new）
            graph: GraphService::new(store.clone()),
            // dream run 上下文缺省 None（无 run 语义——scheduler
            // 轮首 set / 轮尾 clear；CLI 直跑路径恒走缺省态）
            run_context: Arc::new(RwLock::new(None)),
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
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        self.mem_svc().set_status(id, status, actor, reason).await
    }

    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1）
    /// 成功后同步索引，检索命中即时还原为快照内容。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        self.mem_svc().rollback(id, version_no, actor).await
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

    /// 检索反馈信号：signal 枚举校验 → 目标在场兜底 → events 落库
    /// （kind=memory.feedback）；失败如实 Err（反馈是本操作主目的）。
    pub async fn feedback(
        &self,
        memory_id: &str,
        signal: &str,
        query: Option<&str>,
        rank: Option<u32>,
        source: Option<&str>,
        actor: &str,
    ) -> Result<()> {
        self.mem_svc()
            .feedback(memory_id, signal, query, rank, source, actor)
            .await
    }

    /// 用户面检索曝光落库（spec 2026-12-08-exposure-signals）：每次
    /// 检索一条 `memory.exposed`（带 rank 分母）。开关自查——
    /// `exposure_log = false` 即 no-op（采集点无须条件包裹）。
    pub async fn record_exposure(&self, query: &str, hit_ids: &[String], actor: &str) {
        if !self.exposure_log.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if let Err(e) = self.mem_svc().record_exposure(query, hit_ids, actor).await {
            // 曝光是统计信号非底账：失败 warn 不炸检索主路（与
            // encode 容错口径同族——分母可容忍单点缺失，检索不可因
            // 记档失败而失败）
            tracing::warn!(
                error = format!("{e:#}"),
                "exposure record failed; search continues"
            );
        }
    }

    /// 曝光记档开关注入（serve 启动按 `[search] exposure_log` 注入；
    /// 缺省 true——set_invalidate_on_rewrite 同款先例）。
    pub fn set_exposure_log(&self, on: bool) {
        self.exposure_log
            .store(on, std::sync::atomic::Ordering::Relaxed);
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
    /// 用户触发面（login/ingest/retention/webhook/memory_feedback）不经本方法。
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
    /// `[dream] invalidate_on_rewrite = false` 时调用方（REST capture /
    /// MCP session_capture 接线面）持 Rewrite 判定不联动——本方法不被触达。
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
    /// [`Self::invalidate_transcript_memories`]）。REST `/api/capture` 与
    /// MCP `session_capture`（DirectBackend 直连）同经此方法，两面行为一致
    /// （RestBackend 走 REST 自然继承）。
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

    /// 嵌入器是否在场（link pass 的候选源门控）。presence-only 探查。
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

    /// 替换图谱查询面后端（serve open 链 age 配置分支注入 AgeGraph
    /// ——领域实现：lingtai-graph `GraphService::set_graph_backend`）。
    pub fn set_graph_backend(&self, backend: Arc<dyn graph::GraphBackend>) {
        self.graph.set_graph_backend(backend)
    }

    /// 注入跨服务边镜像钩子（serve open 链 neo4j 配置分支注入
    /// Neo4jGraph，与 set_graph_backend 同链成对——领域实现：
    /// lingtai-graph `GraphService::set_edge_mirror`）。
    pub fn set_edge_mirror(&self, mirror: Arc<dyn graph::EdgeMirrorHook>) {
        self.graph.set_edge_mirror(mirror)
    }

    /// 同 src 边集全换（dream link pass 等写边的生产路径收口：表写
    /// 恒为源，提交后分派边镜像，失败 warn 不回滚——领域实现：
    /// lingtai-graph `GraphService::replace_edges`）。
    pub async fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> Result<()> {
        self.graph.replace_edges(src_id, edges).await
    }

    /// 图谱邻域查询（`GET /api/graph` 的核心面：委托挂载的图后端，
    /// 缺省 RelationalGraph；TTL 过期记忆隐身与 only_scope fail-closed
    /// 口径在服务单点收口——领域实现：lingtai-graph
    /// `GraphService::graph_neighborhood`）。
    pub async fn graph_neighborhood(
        &self,
        seed: &[String],
        hops: u32,
        only_scope: Option<&str>,
    ) -> Result<graph::SubGraph> {
        self.graph.graph_neighborhood(seed, hops, only_scope).await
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

    /// 补齐缺失向量（记忆与会话段；行为见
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
                MemoryOrder::ModifiedAtDesc,
                limit,
                0,
            )
            .await?;
        let mut out = String::new();
        for m in &mems {
            let date = m.modified_at.split('T').next().unwrap_or("");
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
mod tests {
    use std::sync::Arc;

    use lingtai_search::index::MemFilter;
    use lingtai_types::model::{
        MemoryStatus, MemoryType, NewMemory, NewTranscript, TranscriptRecord,
    };

    use super::Lingtai;

    fn nm(body: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("构建约定".into()),
            body: body.into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec!["fe".into()],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        }
    }

    #[tokio::test]
    async fn facade_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
        assert_eq!(
            lt.get(&m.id).await.unwrap().map(|g| g.id),
            Some(m.id.clone())
        );

        let hits = lt.search("pnpm 依赖", &MemFilter::default(), 10).unwrap();
        assert!(hits.iter().any(|h| h.id == m.id));

        // 无空格中文多词查询（jieba 切出多个 token → 短语查询，依赖位置索引）
        let phrase = lt.search("安装依赖", &MemFilter::default(), 10).unwrap();
        assert!(phrase.iter().any(|h| h.id == m.id));

        // limit=0 在入口被钳为 1：断言不 panic（命中 0 或 1 均可）
        let clamped = lt.search("pnpm", &MemFilter::default(), 0).unwrap();
        assert!(clamped.len() <= 1);
    }

    /// 写入门面的 occurred_at 归一单点：带偏移入参落库为 UTC Z 纳秒定长
    /// 串；缺省取创建时刻；非法形态 Invalid 上抛（不静默落缺省）。
    #[tokio::test]
    async fn add_normalizes_occurred_at_and_defaults_to_now() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let dated = lt
            .add(NewMemory {
                occurred_at: Some("2024-03-12T09:00:00+08:00".into()),
                ..nm("去年三月上线了网关限流")
            })
            .await
            .unwrap();
        assert_eq!(
            dated.occurred_at, "2024-03-12T01:00:00.000000000Z",
            "归一落库"
        );
        let plain = lt.add(nm("不带发生时间的普通记忆正文")).await.unwrap();
        assert_eq!(plain.occurred_at, plain.created_at, "缺省 = 创建时刻");
        let err = lt
            .add(NewMemory {
                occurred_at: Some("not-a-date".into()),
                ..nm("发生时间格式错误的记忆正文")
            })
            .await
            .unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<lingtai_types::model::CoreError>(),
                Some(lingtai_types::model::CoreError::Invalid(_))
            ),
            "非法形态应 Invalid：{err:#}"
        );
        let rows = lt
            .store
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "非法写入不留行");
    }

    /// 更新路径不经门面归一（编辑面 handler 归一的既有口径）：`None` =
    /// 保留旧值，`Some` = 按给定串**原样**设值（入参是已归一的定宽串）。
    #[tokio::test]
    async fn update_keeps_occurred_at_unless_given() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt
            .add(NewMemory {
                occurred_at: Some("2024-03-12T01:00:00Z".into()),
                ..nm("带发生时间的原始正文内容")
            })
            .await
            .unwrap();
        let kept = lt
            .update(&m.id, &nm("只改正文的更新内容足够长"), "human:hjx", "edit")
            .await
            .unwrap();
        assert_eq!(
            kept.occurred_at, "2024-03-12T01:00:00.000000000Z",
            "None 保留"
        );
        let set = lt
            .update(
                &m.id,
                &NewMemory {
                    occurred_at: Some("2025-01-02T03:04:05.000000000Z".into()),
                    ..nm("同时改发生时间的更新正文")
                },
                "human:hjx",
                "edit",
            )
            .await
            .unwrap();
        assert_eq!(
            set.occurred_at, "2025-01-02T03:04:05.000000000Z",
            "Some 设值"
        );
    }

    /// bm25_search（dream merge/upgrade 的相似检索口）
    /// 对 DSL 炸查询不再 Err——历史实证 209 次 `neighbor retrieval failed`
    /// 的同类根因（body 原文当查询串触发查询引擎 DSL 炸）在本入口单点关死；
    /// 同步契约口 [`Lingtai::search`] 保持严格（REST 400 语义源不动）。
    #[tokio::test]
    async fn bm25_search_salvages_dsl_broken_queries() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();

        // 实证样本 + search_text 形态（title+\n\n+body）的 body 原文查询
        for q in [
            "error: 连接失败重试手册",
            "personal:hjx 的偏好 [v2]",
            "他说 \"你好",
            "构建约定\n\n统一使用 pnpm 安装依赖",
            "\"",
            "AND",
        ] {
            let hits = lt
                .bm25_search(q, &MemFilter::default(), 10)
                .await
                .unwrap_or_else(|e| {
                    panic!("bm25_search 不得 Err（DSL 挽救单点关死）：{q:?} -> {e:#}")
                });
            assert!(hits.len() <= 1, "命中数不得超过库规模：{q:?}");
        }
        // 部分召回锚：search_text 形态（合法词 + 无 DSL 炸字符）命中本体
        let hits = lt
            .bm25_search(
                "构建约定\n\n统一使用 pnpm 安装依赖",
                &MemFilter::default(),
                10,
            )
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.id == m1.id),
            "合法词面查询仍须命中：{:?}",
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
        // 同步契约口保持严格（孤立引号仍 Err → API 层 400 语义源不动）
        assert!(
            lt.search("\"", &MemFilter::default(), 10).is_err(),
            "同步 search 契约口不得被本改动波及"
        );
    }

    #[tokio::test]
    async fn reopen_rebuilds_index_from_store() {
        let dir = tempfile::tempdir().unwrap();
        {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("重建索引后仍能检索到这条记忆")).await.unwrap();
        }
        // 索引目录只是缓存：清空后重开，启动时以库为准重建
        std::fs::remove_dir_all(dir.path().join("index")).unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let hits = lt.search("重建索引", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn index_view_capped() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for i in 0..250 {
            lt.add(nm(&format!("索引视图压测条目 {:04}：内容各异", i)))
                .await
                .unwrap();
        }
        let v = lt.index_view("personal:hjx", 200).await.unwrap();
        let lines: Vec<&str> = v.lines().collect();
        assert!(!lines.is_empty());
        assert_eq!(lines.len(), 200); // 截断至 max_lines
        assert!(
            lines
                .iter()
                .all(|l| l.starts_with("- [") && l.contains("memories/"))
        );
        assert!(lines[0].contains("· semantic ·"));

        // 不低于条目数时不截断
        assert_eq!(
            lt.index_view("personal:hjx", 1000)
                .await
                .unwrap()
                .lines()
                .count(),
            250
        );
        // 无命中 scope → 空视图
        assert!(lt.index_view("team:none", 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn snapshot_file_created() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("快照文件应包含这条记忆")).await.unwrap();
        let p = lt.snapshot().await.unwrap();
        assert!(p.starts_with(dir.path().join("backups")));
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("lingtai-") && name.ends_with(".db"));
        let meta = std::fs::metadata(&p).unwrap();
        assert!(meta.is_file() && meta.len() > 0);
        // 快照自包含：可直接作为新库打开并读出记忆
        let s2 = lingtai_store::sqlite::SqliteStore::open(&p).unwrap();
        assert_eq!(
            s2.list_memories(None, None, None, None, None, 10, 0)
                .unwrap()
                .len(),
            1
        );
    }

    /// M6-B2：启动清扫 backups 目录的快照 `.tmp` 残留（上一进程强退的
    /// 半成品）——正式名快照与无关文件不动。
    #[test]
    fn startup_sweeps_stale_snapshot_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let backups = dir.path().join("backups");
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::write(backups.join("lingtai-20260101T000000.db.tmp"), b"half").unwrap();
        std::fs::write(backups.join("lingtai-20260102T000000.db"), b"full").unwrap();
        std::fs::write(backups.join("notes.txt.tmp"), b"unrelated").unwrap();
        let _lt = Lingtai::open(dir.path()).unwrap();
        assert!(
            !backups.join("lingtai-20260101T000000.db.tmp").exists(),
            "启动应清扫 lingtai-*.tmp 残留"
        );
        assert!(
            backups.join("lingtai-20260102T000000.db").exists(),
            "正式名快照不动"
        );
        assert!(
            backups.join("notes.txt.tmp").exists(),
            "非 lingtai- 前缀的 .tmp 不属快照残留，不动"
        );
    }

    /// M3-4 后端注入构造：sqlite 经 `Arc<dyn StoreBackend>` 注入与
    /// `open_with_dims` 等价；快照后缀取后端默认（`.db`，T2 Minor-2）。
    #[tokio::test]
    async fn open_with_backend_accepts_dynamic_store() {
        let dir = tempfile::tempdir().unwrap();
        let store =
            lingtai_store::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
                .unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::new(store))
            .await
            .unwrap();
        let m = lt.add(nm("注入后端同样可写可读")).await.unwrap();
        assert!(lt.get(&m.id).await.unwrap().is_some());
        let p = lt.snapshot().await.unwrap();
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("lingtai-") && name.ends_with(".db"),
            "sqlite 后端快照应保持 .db：{name}"
        );
    }

    #[tokio::test]
    async fn open_errs_without_wiping_when_index_lock_held() {
        let dir = tempfile::tempdir().unwrap();
        let m = {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("锁被其他实例持有时 open 必须报错且不得清索引"))
                .await
                .unwrap()
        };
        // 持住 tantivy writer 锁，模拟另一实例（如 serve）正运行于同一 data-dir
        let holder = lingtai_search::index::Indexer::create(&dir.path().join("index")).unwrap();
        let meta_before = std::fs::read(dir.path().join("index/meta.json")).unwrap();

        let err = match Lingtai::open(dir.path()) {
            Ok(_) => panic!("索引锁被占时应报错，而不是清缓存重试后静默成功"),
            Err(e) => e,
        };
        assert!(
            err.to_string().to_lowercase().contains("another"),
            "错误应说明另一实例占用数据目录: {err:#}"
        );

        // 未发生清缓存：index 目录与 meta.json 原样保留（不得拆运行中实例的索引）
        let meta_after = std::fs::read(dir.path().join("index/meta.json"))
            .expect("failed open 不得删除 index 目录");
        assert_eq!(meta_before, meta_after);

        // 锁释放后可正常打开，既有数据完好
        drop(holder);
        let lt = Lingtai::open(dir.path()).unwrap();
        assert!(lt.get(&m.id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn open_recovers_after_wiping_broken_index() {
        let dir = tempfile::tempdir().unwrap();
        let m = {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("坏索引时导出逃生舱必须仍然可用")).await.unwrap()
        };
        // 往 index/ 写垃圾：lingtai.db 完好，open 应清缓存重试恢复而非硬失败
        let index_dir = dir.path().join("index");
        std::fs::write(index_dir.join("meta.json"), b"{ broken json").unwrap();
        std::fs::write(index_dir.join("junk.bin"), b"\x00\x01garbage").unwrap();

        let lt = Lingtai::open(dir.path()).unwrap();
        assert!(lt.get(&m.id).await.unwrap().is_some());
        let out = tempfile::tempdir().unwrap();
        let root = lt.export_md(out.path()).await.unwrap(); // 逃生舱不受影响
        assert!(root.join("INDEX.md").exists());
        let hits = lt.search("逃生舱", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1); // 清空重建后检索恢复
    }

    #[tokio::test]
    async fn open_degrades_to_in_ram_index_when_unrecoverable() {
        let dir = tempfile::tempdir().unwrap();
        let m = {
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(nm("索引不可恢复时也要能导出这条记忆"))
                .await
                .unwrap()
        };
        // 把 index 路径做成普通文件：清空重试也无法建目录 → 降级为内存空索引
        let index_dir = dir.path().join("index");
        std::fs::remove_dir_all(&index_dir).unwrap();
        std::fs::write(&index_dir, b"not a directory").unwrap();

        let lt = Lingtai::open(dir.path()).unwrap(); // 库完好时不硬失败
        assert!(lt.get(&m.id).await.unwrap().is_some());
        let out = tempfile::tempdir().unwrap();
        let root = lt.export_md(out.path()).await.unwrap(); // 逃生舱不受影响
        assert!(root.join("INDEX.md").exists());
        // 检索降级：Ok 且空结果（不 panic、不 Err）
        let hits = lt.search("导出", &MemFilter::default(), 10).unwrap();
        assert!(hits.is_empty());
    }

    /// 把索引目录里的段文件截成零长，并留下一个改名前的临时文件——模拟
    /// 断电后「改名已落盘、数据没落盘」的残缺形态；返回被截断的文件数。
    fn damage_segment_files(index_dir: &std::path::Path) -> usize {
        let mut truncated = 0;
        for entry in std::fs::read_dir(index_dir).unwrap() {
            let path = entry.unwrap().path();
            let keep = path.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n == "meta.json" || n == ".managed_files" || n.starts_with(".tantivy-")
            });
            if !keep {
                std::fs::write(&path, b"").unwrap();
                truncated += 1;
            }
        }
        std::fs::write(index_dir.join(".meta.json.7.tmp"), b"half-written").unwrap();
        truncated
    }

    /// 索引目录不做磁盘同步、只是底账的缓存（architecture §2.4），断电后
    /// 可能残缺：meta.json 是空文件，或段文件被截断。启动须按底账重建并恢复
    /// 检索，而不是把坏段读进来或硬失败。
    #[tokio::test]
    async fn open_rebuilds_index_left_incomplete_by_a_crash() {
        for damage in ["empty meta.json", "truncated segment files"] {
            let dir = tempfile::tempdir().unwrap();
            let m = {
                let lt = Lingtai::open(dir.path()).unwrap();
                lt.add(nm("断电后索引目录残缺时启动仍须恢复这条记忆"))
                    .await
                    .unwrap()
            };
            let index_dir = dir.path().join("index");
            if damage == "empty meta.json" {
                std::fs::write(index_dir.join("meta.json"), b"").unwrap();
            } else {
                assert!(
                    damage_segment_files(&index_dir) > 0,
                    "用例前提：索引目录里有段文件"
                );
            }

            let lt = Lingtai::open(dir.path()).unwrap();
            assert!(lt.get(&m.id).await.unwrap().is_some(), "{damage}");
            let hits = lt.search("残缺", &MemFilter::default(), 10).unwrap();
            assert_eq!(hits.len(), 1, "{damage}");
        }
    }

    // ---- M2-6：门面状态变更同步索引（Ruling R-M2-4）+ 版本链 ----

    #[tokio::test]
    async fn set_status_updates_search_immediately() {
        // R-M2-4 必须测试：add → set_status(Conflict) → 不重启直接 search →
        // 0 命中（旧语义下陈旧索引文档会继续命中）；再翻回 Active → 命中恢复。
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();

        let hits = |lt: &Lingtai| lt.search("pnpm", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits(&lt).len(), 1);

        lt.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 测试矛盾")
            .await
            .unwrap();
        assert!(
            hits(&lt).is_empty(),
            "置 conflict 后不重启，旧索引文档不得继续命中（R-M2-4）"
        );

        let back = lt
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复核恢复")
            .await
            .unwrap();
        assert_eq!(back.status, MemoryStatus::Active);
        assert_eq!(hits(&lt).len(), 1, "翻回 active 后命中恢复");
    }

    #[tokio::test]
    async fn update_replaces_index_doc_without_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("旧关键词 pnpm 的正文内容")).await.unwrap();

        let mut next = nm("新关键词 bun 的正文内容");
        next.tags = vec!["fe".into(), "pkg".into()];
        lt.update(&m.id, &next, "human:hjx", "改写措辞")
            .await
            .unwrap();

        assert!(
            lt.search("pnpm", &MemFilter::default(), 10)
                .unwrap()
                .is_empty(),
            "update 后旧文档应被 replace 删除"
        );
        let hits = lt.search("bun", &MemFilter::default(), 10).unwrap();
        assert_eq!(hits.len(), 1, "新文档恰好一条（不得重复）");
        assert_eq!(hits[0].id, m.id);

        // 底账侧同样落定
        let got = lt.get(&m.id).await.unwrap().unwrap();
        assert_eq!(got.body, "新关键词 bun 的正文内容");
        assert_eq!(got.tags, vec!["fe".to_string(), "pkg".to_string()]);
    }

    #[tokio::test]
    async fn versions_of_ascending_and_rollback_restores() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(nm("第一版正文：使用 pnpm")).await.unwrap();

        let v2 = nm("第二版正文：改用 bun");
        lt.update(&m.id, &v2, "human:hjx", "改写").await.unwrap();
        lt.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
            .await
            .unwrap();

        // versions_of：version_no 升序，actor/reason 原样；未知 id → 空
        let vs = lt.versions_of(&m.id).await.unwrap();
        let nos: Vec<i64> = vs.iter().map(|(n, ..)| *n).collect();
        assert_eq!(nos, vec![1, 2]);
        assert_eq!(vs[0].1, "human:hjx");
        assert_eq!(vs[0].2.as_deref(), Some("改写"));
        assert_eq!(vs[1].1, "dream");
        assert!(vs.iter().all(|(_, _, _, at, _)| !at.is_empty()));
        assert!(lt.versions_of("nope").await.unwrap().is_empty());

        // rollback 到 v1：内容与状态整体还原（active）、版本链 +1、搜索命中还原内容
        let restored = lt.rollback(&m.id, 1, "human:hjx").await.unwrap();
        assert_eq!(restored.body, "第一版正文：使用 pnpm");
        assert_eq!(restored.status, MemoryStatus::Active);
        assert_eq!(
            lt.versions_of(&m.id).await.unwrap().len(),
            3,
            "rollback 前的当前行再快照一条（版本链 +1）"
        );

        assert!(
            lt.search("bun", &MemFilter::default(), 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            lt.search("pnpm", &MemFilter::default(), 10).unwrap().len(),
            1
        );

        // 回滚到不存在的版本 → NotFound
        let err = lt.rollback(&m.id, 99, "human:hjx").await.unwrap_err();
        assert!(err.to_string().contains("99"), "{err:#}");
    }

    // ---- M14（spec §12.10-2）：软失效联动的事件载荷截断 ----

    /// 大失效面：memory_ids 截断 100 + overflow 计数（R-M14-2）——105 条
    /// pending 命中时 payload 只列前 100，溢出 5 条以计数补全；返回值仍是
    /// 全量失效条数。双后端的状态翻转矩阵与幂等在 pg.rs 双后端参数化测试。
    #[tokio::test]
    async fn invalidate_transcript_memories_event_payload_truncates() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let old = TranscriptRecord {
            id: "01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            at: "2026-11-19T08:00:00.000000000Z".into(),
            owner: "default".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: "s-1".into(),
            agent: "claude-code".into(),
            content: "旧分支内容（已不存在于 transcripts 表——联动只按 old 记录构造查询键）".into(),
            purged_at: None,
            untrusted: false,
        };
        for i in 0..105 {
            let mut m = nm(&format!("失效面条目 {i:03}：内容各异"));
            m.status = MemoryStatus::Pending;
            m.sources = vec![format!("lt:t:mac1:s-1:{i:016x}")];
            lt.add(m).await.unwrap();
        }

        let n = lt.invalidate_transcript_memories(&old).await.unwrap();
        assert_eq!(n, 105, "返回全量失效条数");

        let payloads = lt
            .store
            .latest_event_payloads(&["memories.invalidated".to_string()])
            .await
            .unwrap();
        let payload = payloads[0].1.as_ref().expect("payload 在场");
        assert_eq!(
            payload["memory_ids"].as_array().unwrap().len(),
            100,
            "截断 100"
        );
        assert_eq!(payload["overflow"], 5, "溢出计数");
        assert_eq!(payload["machine"], "mac1");
        assert_eq!(payload["session"], "s-1");
        // 库内终态不受截断影响：105 条全数 conflict
        let conflicts = lt
            .store
            .list_memories(
                None,
                Some(&MemoryStatus::Conflict),
                None,
                None,
                None,
                u32::MAX,
                0,
            )
            .await
            .unwrap()
            .len();
        assert_eq!(conflicts, 105, "截断只影响事件载荷，不影响失效本身");
    }

    // ---- M18（spec §12.14，Task 2）：capture 门面 owner 校验 + 软失效 owner 隔离 ----

    /// owner 是 upsert 键与租户归属的唯一事实源——门面单点拒绝空 owner
    /// （空串/纯空白 = 调用面漏填身份；明确报错而非静默落库产生不可归属
    /// 的共享行），且拒绝时底账零写入。
    #[tokio::test]
    async fn capture_transcript_rejects_empty_owner() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for owner in ["", "   "] {
            let err = lt
                .capture_transcript(&NewTranscript {
                    owner: owner.into(),
                    machine: "mac-1".into(),
                    project: "p".into(),
                    session_id: "s-e".into(),
                    agent: "claude".into(),
                    content: "内容".into(),
                    untrusted: false,
                })
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("owner"),
                "错误消息应点名 owner：{err:#}"
            );
        }
        assert!(
            lt.store
                .unprocessed_transcripts(None, 10, false)
                .await
                .unwrap()
                .is_empty(),
            "空 owner 拒绝时底账零写入"
        );
    }

    /// 双 owner 同 (machine, session)：Rewrite 软失效只联动本人库的记忆
    /// （记忆归属按 scope `personal:<owner>` 反解，R-M18-5 口径）；
    /// "default"（未鉴权/单 token 的共享租户）保持 M14 全量前缀命中不变
    /// （零漂移锚点：存量部署 owner 恒 default）。
    #[tokio::test]
    async fn capture_transcript_invalidation_scoped_by_owner() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let mut ma = nm("alice 会话派生的记忆");
        ma.scope = "personal:alice".into();
        ma.sources = vec!["lt:t:mac-iso:s-iso:aaaaaaaaaaaaaaaa".into()];
        let ma = lt.add(ma).await.unwrap();
        let mut mb = nm("bob 会话派生的记忆");
        mb.scope = "personal:bob".into();
        mb.sources = vec!["lt:t:mac-iso:s-iso:bbbbbbbbbbbbbbbb".into()];
        let mb = lt.add(mb).await.unwrap();

        let cap = |owner: &str, content: &str| NewTranscript {
            owner: owner.into(),
            machine: "mac-iso".into(),
            project: "p".into(),
            session_id: "s-iso".into(),
            agent: "claude".into(),
            content: content.into(),
            untrusted: false,
        };
        // alice 首归档（无旧行不联动）+ 回退分叉（Rewrite）：只软失效本人库
        lt.capture_transcript(&cap("alice", "分支甲的会话流水"))
            .await
            .unwrap();
        lt.capture_transcript(&cap("alice", "回退后的另一分支流水"))
            .await
            .unwrap();
        assert_eq!(
            lt.store.get_memory(&ma.id).await.unwrap().unwrap().status,
            MemoryStatus::Conflict,
            "alice 的 Rewrite 软失效本人库记忆"
        );
        assert_eq!(
            lt.store.get_memory(&mb.id).await.unwrap().unwrap().status,
            MemoryStatus::Active,
            "alice 的 Rewrite 不得软失效 bob 库的记忆（M18 租户隔离）"
        );

        // default 共享租户：同会话 Rewrite 保持全量前缀命中（含他人
        // personal 库）——存量行为零漂移
        lt.capture_transcript(&cap("default", "共享租户的首归档"))
            .await
            .unwrap();
        lt.capture_transcript(&cap("default", "共享租户的回退分叉"))
            .await
            .unwrap();
        assert_eq!(
            lt.store.get_memory(&mb.id).await.unwrap().unwrap().status,
            MemoryStatus::Conflict,
            "default 租户 Rewrite 保持 M14 全量前缀命中（零漂移锚点）"
        );
    }

    // ---- M35（devpipeline Task 2）：capture 时间保真（显式 at 透传） ----

    /// 自举回填路径核心契约：显式 at（RFC3339，含非 UTC 偏移形态）以
    /// 事件时间落库（normalize 成既有墙钟行同款 UTC Z 形——`lt:t:` 指针
    /// 日期面与 T1 检索时间上下文消费零分叉），不取墙钟；同
    /// (owner, machine, session) 重捕获换 at → upsert 替换行 at 跟新值；
    /// 非法 at → Invalid 拒绝（fail-closed——时间保真不得静默回落墙钟）。
    #[tokio::test]
    async fn capture_transcript_timed_passes_event_time_through() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let t = || NewTranscript {
            owner: "default".into(),
            machine: "mac-m35".into(),
            project: "lingtai".into(),
            session_id: "s-m35".into(),
            agent: "claude-code".into(),
            content: "窗内消息拼接".into(),
            untrusted: false,
        };
        // 非 UTC 偏移输入 → 既有行同款 UTC Z 形（Nanos）
        let up = lt
            .capture_transcript_timed(&t(), Some("2026-11-15T10:10:05.016+08:00"))
            .await
            .unwrap();
        assert_eq!(up.record.at, "2026-11-15T02:10:05.016000000Z");
        assert!(up.replaced.is_none(), "首次写入无旧行");
        // 重捕获同会话换 at：替换行 at 为新值（墙钟路径的 upsert 语义对
        // at 同样成立——最新存活行即最新事件时间）
        let up2 = lt
            .capture_transcript_timed(&t(), Some("2026-11-16T00:00:00Z"))
            .await
            .unwrap();
        assert_eq!(up2.record.at, "2026-11-16T00:00:00.000000000Z");
        let rows = lt
            .store
            .unprocessed_transcripts(None, 10, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "同 (owner,machine,session) upsert 只留一行");
        assert_eq!(rows[0].at, up2.record.at);

        // 非法 at：拒绝且底账零扰动（行数/行 at 保持拒绝前状态）
        let err = lt
            .capture_transcript_timed(&t(), Some("not-a-timestamp"))
            .await
            .unwrap_err();
        assert!(
            err.to_string().to_lowercase().contains("at"),
            "错误消息应点名 at：{err:#}"
        );
        let rows = lt
            .store
            .unprocessed_transcripts(None, 10, false)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].at, up2.record.at, "拒绝路径不写库");
    }

    /// `None` = 服务端墙钟（既有口行为零漂移——缺省调用面不受 M35 扩展
    /// 影响）；既有 [`Lingtai::capture_transcript`] 委托同一路径。
    #[tokio::test]
    async fn capture_transcript_timed_none_keeps_wall_clock_path() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let t = NewTranscript {
            owner: "default".into(),
            machine: "mac-m35b".into(),
            project: "lingtai".into(),
            session_id: "s-m35b".into(),
            agent: "claude-code".into(),
            content: "内容".into(),
            untrusted: false,
        };
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let up = lt.capture_transcript_timed(&t, None).await.unwrap();
        let parsed = chrono::DateTime::parse_from_rfc3339(&up.record.at).unwrap();
        assert!(
            (parsed.timestamp() - before).abs() < 60,
            "缺省 None 落服务端墙钟（得 {}，基准 {}）",
            up.record.at,
            before
        );
        // 既有口（无 at 形态）委托同一路径——行为等价由同一 normalize 形状锁定
        let up2 = lt.capture_transcript(&t).await.unwrap();
        assert!(chrono::DateTime::parse_from_rfc3339(&up2.record.at).is_ok());
    }

    // ---- M17：BM25 路查询改写 ----

    /// 起 chat 改写 mock：POST */chat/completions 恒回 choices[0].message.content = reply。
    async fn rewrite_mock(server: &wiremock::MockServer, reply: &'static str) {
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"content": reply}}]
            })))
            .mount(server)
            .await;
    }

    /// M60：动态回包改写 mock——reply 含运行期构造的 `TIME:` 时间行
    /// （非 `'static`），形状与 [`rewrite_mock`] 同。
    async fn rewrite_mock_dynamic(server: &wiremock::MockServer, reply: String) {
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"content": reply}}]
            })))
            .mount(server)
            .await;
    }

    fn rewriter_for(base: &str) -> lingtai_llm::ChatClient {
        lingtai_llm::ChatClient::new(&lingtai_llm::ChatCfg {
            base_url: base.to_string(),
            model: "test-model".into(),
            api_key: None,
            enable_thinking: None,
        })
        .unwrap()
    }

    /// BM25 路吃到改写产物：文档只含改写后的关键词、与原查询零词重叠
    /// ——命中即证明改写产物驱动了 BM25（embedder 缺席的纯 BM25 路径）。
    #[tokio::test]
    async fn query_rewrite_feeds_bm25_leg_only() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("部署笔记".into()),
            body: "部署需要 keyword甲 与 keyword乙 两项前置工作".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();
        // 前置：原查询与文档零 BM25 词重叠（未改写时不可见）
        assert!(
            lt.search("生产环境怎么配参数", &MemFilter::default(), 10)
                .unwrap()
                .is_empty(),
            "前置失败：查询与文档存在 BM25 词重叠，语料需换词"
        );
        let server = wiremock::MockServer::start().await;
        rewrite_mock(&server, "keyword甲 keyword乙").await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let hits = lt
            .hybrid_search("生产环境怎么配参数", &MemFilter::default(), 5)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "改写产物应驱动 BM25 命中");
    }

    /// 改写失败回落原查询：chat 500 → warn 降级，检索不得因改写失败而失败。
    #[tokio::test]
    async fn query_rewrite_failure_falls_back_to_original() {
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("部署手册".into()),
            body: "部署参数检查清单与环境核对项".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();
        let server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let hits = lt
            .hybrid_search("部署参数", &MemFilter::default(), 5)
            .await
            .unwrap();
        assert!(!hits.is_empty(), "改写失败须回落原查询，检索不得失败");
    }

    /// hybrid 面改写产物 DSL 400 暴露——LLM 改写产物是机器
    /// 输出（无 UX 契约），`error:` 字段前缀/孤立引号等 DSL 炸字符不得让
    /// hybrid 检索 Err（lenient DSL 挽救：坏子句摘除、合法
    /// 子句保留）。embedder 缺席早退路（[`Lingtai::pure_bm25_weighted`]
    /// 传导）先行——主路见下测。
    #[tokio::test]
    async fn query_rewrite_dsl_product_salvaged_pure_path() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
        // 实证同款 DSL 炸形态，经 clean_rewrite 后仍炸（首尾无
        // 引号壳、孤立引号在正文中间——清洗不波及）
        for product in ["error: pnpm 安装", "部署 \"未闭合引号"] {
            let server = wiremock::MockServer::start().await;
            rewrite_mock(&server, product).await;
            lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
            lt.hybrid_search("生产环境怎么配依赖", &MemFilter::default(), 5)
                .await
                .unwrap_or_else(|e| {
                    panic!(
                        "改写产物 DSL 炸不得让 hybrid 检索 Err（DSL 挽救单点关死）：{product:?} -> {e:#}"
                    )
                });
        }
        // 部分召回锚：`error:` 坏子句 lenient 摘除后合法词面仍命中本体
        let server = wiremock::MockServer::start().await;
        rewrite_mock(&server, "error: pnpm 安装").await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let hits = lt
            .hybrid_search("生产环境怎么配依赖", &MemFilter::default(), 5)
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.id == m1.id),
            "lenient 挽救后合法词面应仍命中：{:?}",
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
    }

    /// 主路（embedder 在场，两路融合）：改写产物 DSL 炸时
    /// BM25 通道走 lenient（不 Err），向量路照常融合。
    #[tokio::test]
    async fn query_rewrite_dsl_product_salvaged_hybrid_path() {
        use lingtai_llm::EmbedCfg;
        use lingtai_search::vector::Embedder;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};

        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
        // 任意查询嵌入 mock（POST /embeddings 恒回 2 维向量；rewrite_both
        // 缺省 false——嵌入输入是原查询，与改写产物无关）
        let embed_server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"index": 0, "embedding": [0.5, 0.5]}]
            })))
            .mount(&embed_server)
            .await;
        lt.set_embedder(Some(
            Embedder::new(&EmbedCfg {
                base_url: embed_server.uri(),
                model: "test-embed-model".into(),
                api_key: None,
                dims: None,
                query_prefix: None,
            })
            .unwrap(),
        ));
        let server = wiremock::MockServer::start().await;
        rewrite_mock(&server, "error: pnpm 安装").await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let hits = lt
            .hybrid_search("生产环境怎么配依赖", &MemFilter::default(), 5)
            .await
            .unwrap_or_else(|e| {
                panic!("主路改写产物 DSL 炸不得让 hybrid 检索 Err（DSL 挽救单点关死）：{e:#}")
            });
        assert!(
            hits.iter().any(|h| h.id == m1.id),
            "lenient 挽救后合法词面应仍命中（向量路零向量库，命中来自 BM25 路）：{:?}",
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
    }

    /// 语义边界：改写失败回落原查询时消费的是**用户键入**
    /// 查询字面——严格 400 契约不动（不得因改写器在场而放宽）。
    #[tokio::test]
    async fn query_rewrite_fallback_keeps_strict_400_contract() {
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
        let server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        assert!(
            lt.hybrid_search("\"", &MemFilter::default(), 5)
                .await
                .is_err(),
            "回落串 = 用户原始查询，严格面不得放宽（REST 400 语义源）"
        );
    }

    /// 语义边界：改写器缺席（rewritten = None）时 BM25 路
    /// 消费用户原始查询——严格 400 契约不动。
    #[tokio::test]
    async fn user_query_dsl_keeps_strict_400_contract() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
        assert!(
            lt.hybrid_search("\"", &MemFilter::default(), 5)
                .await
                .is_err(),
            "用户原始查询 DSL 炸 → Err（API 层 400 语义源），本改动不得波及"
        );
    }

    /// explain 带外返回：`rewritten_query` 仅在改写器在场时 Some，未注入
    /// 恒 None（REST `/api/search?explain=1` 顶层字段后端）。
    #[tokio::test]
    async fn explain_returns_rewritten_query_only_when_fired() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let out = lt
            .hybrid_search_explain("q", &MemFilter::default(), None, 5)
            .await
            .unwrap();
        assert!(out.rewritten_query.is_none(), "未注入改写器 → None");
        let server = wiremock::MockServer::start().await;
        rewrite_mock(&server, "改写词").await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let out = lt
            .hybrid_search_explain("q", &MemFilter::default(), None, 5)
            .await
            .unwrap();
        assert_eq!(out.rewritten_query.as_deref(), Some("改写词"));
    }

    /// R-M17-7：status 冲突/归档的空结果早退先于改写器——空结果不得烧
    /// LLM 调用（wiremock 计数 0）。
    #[tokio::test]
    async fn status_conflict_early_return_skips_query_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.add(nm("冲突状态过滤语料：正常正文若干")).await.unwrap();
        let server = wiremock::MockServer::start().await;
        rewrite_mock(&server, "不该被调用的改写").await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let f = MemFilter {
            status: Some(MemoryStatus::Conflict),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search("任意查询", &f, 5).await.unwrap();
        assert!(hits.is_empty(), "conflict 对任何查询不可见");
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "空结果早退不得烧 LLM 调用"
        );
    }

    // ---- M60：改写时间档 e2e（mock 改写器双产物）----

    /// 改写次行 `TIME:` 窗过滤旧记忆：两条同关键词记忆一旧一新，改写器
    /// 返回的关键词两都能命中，时间窗只含新 → 命中只含新 + 带外
    /// rewritten_time Some 且归一形态正确（embedder 缺席纯 BM25 路）。
    #[tokio::test]
    async fn rewrite_time_filters_old_memories() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let old = lt.add(nm("部署 记录 甲档旧稿")).await.unwrap();
        let new = lt.add(nm("部署 记录 乙档新稿")).await.unwrap();
        assert!(
            old.created_at < new.created_at,
            "前置失败：插入序未给出严格递增 created_at"
        );
        // 时间窗：since = 新记忆 created_at（闭下界恰好含新）、until = +1h
        // ——只含新记忆（旧记忆 strictly 界外）
        let until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
            + chrono::TimeDelta::hours(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let server = wiremock::MockServer::start().await;
        rewrite_mock_dynamic(
            &server,
            format!("部署 记录\nTIME:{}|{}", new.created_at, until),
        )
        .await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let out = lt
            .hybrid_search_explain("部署 记录", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec![new.id.as_str()], "时间窗外的旧记忆不得浮现");
        assert_eq!(out.rewritten_query.as_deref(), Some("部署 记录"));
        let t = out
            .rewritten_time
            .as_ref()
            .expect("改写器产时间行 → 带外 rewritten_time Some");
        assert_eq!(t.since.as_deref(), Some(new.created_at.as_str()));
        assert_eq!(t.until.as_deref(), Some(until.as_str()));
    }

    /// 显式过滤优先（R-M60-4）：调用方 MemFilter.time 预填宽窗（含旧
    /// 记忆）→ 命中含旧记忆（改写时间未覆盖）+ 带外仍呈现解析产物
    /// （呈现态 ≠ 过滤生效态）。
    #[tokio::test]
    async fn rewrite_time_explicit_filter_wins() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let old = lt.add(nm("部署 记录 甲档旧稿")).await.unwrap();
        let new = lt.add(nm("部署 记录 乙档新稿")).await.unwrap();
        assert!(old.created_at < new.created_at);
        // 改写器时间窗同前（只含新）——不得覆盖下方显式宽窗
        let narrow_until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
            + chrono::TimeDelta::hours(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let server = wiremock::MockServer::start().await;
        rewrite_mock_dynamic(
            &server,
            format!("部署 记录\nTIME:{}|{}", new.created_at, narrow_until),
        )
        .await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        // 显式宽窗：since = 旧记忆 created_at、until = 新 +2h——新旧皆含
        let wide_until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
            + chrono::TimeDelta::hours(2))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let f = MemFilter {
            time: lingtai_store::backend::TimeRange::parse_opt(
                Some(old.created_at.as_str()),
                Some(wide_until.as_str()),
            )
            .unwrap(),
            ..MemFilter::default()
        };
        let out = lt
            .hybrid_search_explain("部署 记录", &f, None, 10)
            .await
            .unwrap();
        let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
        assert!(
            ids.contains(&old.id.as_str()) && ids.contains(&new.id.as_str()),
            "显式宽窗优先，改写窄窗不得覆盖：{ids:?}"
        );
        // 带外仍呈现改写解析产物（= 窄窗），与过滤生效态（宽窗）可区分
        let t = out
            .rewritten_time
            .as_ref()
            .expect("显式在场时带外仍如实呈现解析产物");
        assert_eq!(t.since.as_deref(), Some(new.created_at.as_str()));
        assert_eq!(t.until.as_deref(), Some(narrow_until.as_str()));
    }

    /// 无次行 → 行为同 M17 旧单产物：全时段命中 + 带外 rewritten_time
    /// None（无时间意图/形态不符同形）。
    #[tokio::test]
    async fn rewrite_time_none_when_no_time_line() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let a = lt.add(nm("关键词 甲档长文正文")).await.unwrap();
        let b = lt.add(nm("关键词 乙档长文正文")).await.unwrap();
        let server = wiremock::MockServer::start().await;
        rewrite_mock(&server, "关键词").await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let out = lt
            .hybrid_search_explain("关键词", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
        assert!(
            ids.contains(&a.id.as_str()) && ids.contains(&b.id.as_str()),
            "无时间行 = 全时段命中：{ids:?}"
        );
        assert_eq!(out.rewritten_query.as_deref(), Some("关键词"));
        assert!(out.rewritten_time.is_none(), "无次行 → 带外 None");
    }

    /// R1 修复（I-2，spec §2「首行缺失（LLM 只回了时间行）→ 关键词
    /// 回落原查询」）：产物只有单行 `TIME:`（无关键词行）→ 关键词回落
    /// 原查询（`TIME:` 原串不得污染 BM25 查询）+ 时间档照常生效过滤。
    #[tokio::test]
    async fn rewrite_time_single_time_line_falls_back_to_original_query() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let old = lt.add(nm("部署 记录 甲档旧稿")).await.unwrap();
        let new = lt.add(nm("部署 记录 乙档新稿")).await.unwrap();
        assert!(old.created_at < new.created_at);
        let until = (chrono::DateTime::parse_from_rfc3339(&new.created_at).unwrap()
            + chrono::TimeDelta::hours(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let server = wiremock::MockServer::start().await;
        // 单行产物：只有时间行，无关键词行
        rewrite_mock_dynamic(&server, format!("TIME:{}|{}", new.created_at, until)).await;
        lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
        let out = lt
            .hybrid_search_explain("部署 记录", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        let ids: Vec<&str> = out.hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![new.id.as_str()],
            "关键词回落原查询（两篇均可命中）+ 时间窗滤旧：{ids:?}"
        );
        // 回落串 = 原查询逐字（修复前会是 "TIME:…" 原串污染）
        assert_eq!(
            out.rewritten_query.as_deref(),
            Some("部署 记录"),
            "首行缺失 → 关键词回落原查询，不得是 TIME: 原串"
        );
        let t = out
            .rewritten_time
            .as_ref()
            .expect("单行 TIME: 产物 → 时间档仍解析生效");
        assert_eq!(t.since.as_deref(), Some(new.created_at.as_str()));
        assert_eq!(t.until.as_deref(), Some(until.as_str()));
    }
}
