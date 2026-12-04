//! Lingtai 组合门面（批 13b 自 lingtai-core 迁入，D-1 甲）：组合存储
//! 后端（`Arc<dyn StoreBackend>`）+ 检索引擎 + 图谱服务三槽装配，写路径
//! 经 MemoryService/LedgerService（hooks 端口由本门面实现）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, anyhow};

use crate::{AutoReviewPolicy, LedgerHooks, LedgerService, MemoryService, WriteHooks};
use lingtai_graph as graph;
use lingtai_graph::{EntitySubGraph, GraphHit, GraphService};
use lingtai_llm::ChatClient;
use lingtai_search::engine::{
    BackfillReport, ExplainOutcome, RewriteProduct, SearchEngine, SearchTuning, TranscriptHit,
};
use lingtai_search::index::{MemFilter, SearchHit, TranscriptIndexer};
use lingtai_search::timeannot;
use lingtai_search::vector::{Embedder, Reranker};
use lingtai_store::backend::{NewEdge, ScopeView, StoreBackend, TranscriptUpsert, VersionRow};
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
    /// M14（spec §12.10-4）：Rewrite 重捕获的软失效联动开关，缺省 **true**
    /// （serve `[dream] invalidate_on_rewrite` 缺省一致；缺省行为变化经
    /// 用户显式批准，spec §12.10-4）。serve 启动按配置注入；capture 两面
    /// （REST `/api/capture` 与 MCP `session_capture` 直连）同经
    /// [`Lingtai::capture_transcript`] 消费——false = Rewrite 只判定不联动。
    invalidate_on_rewrite: std::sync::atomic::AtomicBool,
    /// 图谱域服务（查询后端/边镜像/实体图谱参数三槽 + 消费面方法族
    /// ——领域实现在 lingtai-graph；门面方法一行委托，setter 转发服务
    /// RwLock 槽）。
    pub graph: GraphService,
    /// dream run 上下文（M86 A4，spec 2026-11-28）：scheduler 轮内在位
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

    /// embedder 快照读（不跨 await 持锁）；缺席 None = 向量路空转。
    async fn embed_transcript(&self, t: &TranscriptRecord) -> anyhow::Result<Option<Vec<f32>>> {
        let embedder = self.search.embedder();
        if let Some(embedder) = embedder {
            let vec = embedder
                .0
                .embed(&[t.content.as_str()])
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("embeddings response empty for transcript {}", t.id))?;
            Ok(Some(vec))
        } else {
            Ok(None)
        }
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
    /// 走 [`Lingtai::open_with_backend`]，M3-4：serve 按 `[storage] backend`
    /// 选择）→ 开索引并以库为准重建（启动路径为一次性同步 IO，与既有行为
    /// 一致）。索引目录只是缓存：打开失败时告警、清空重试一次；仍失败则
    /// 降级为内存空索引（检索无命中但不报错），底账与逃生舱
    /// （get/export_md/snapshot）不受影响。例外：索引锁被占（另一实例在跑）
    /// 是运行冲突而非损坏，直接报错且不动目录。
    pub fn open(data_dir: &Path) -> Result<Lingtai> {
        Self::open_with_dims(data_dir, lingtai_store::sqlite::DEFAULT_DIMS)
    }

    /// 打开（或创建）实例，显式指定向量维度（R-M3-6：sqlite-vec vec0 表
    /// 按 dims 建，缺省 [`lingtai_store::sqlite::DEFAULT_DIMS`] = 1024 = bge-m3
    /// 口径；M3-4 起由 serve 的 `[llm.embedding] dims` 接线）。其余语义同
    /// [`Lingtai::open`]。
    pub fn open_with_dims(data_dir: &Path, dims: usize) -> Result<Lingtai> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create data dir {}", data_dir.display()))?;
        let store = SqliteStore::open_with_dims(&data_dir.join("lingtai.db"), dims)?;
        let mems = store.list_memories(None, None, None, None, None, u32::MAX, 0)?;
        // M91 T2：段索引重建的输入列（全量扫表 id ASC——unprocessed 的
        // 扫描原语带 after_id=None 即全量；purged 行天然排除〔content 已
        // 置空〕，守卫过滤在 TranscriptIndexer::rebuild 内单点收口）
        let segs = store.unprocessed_transcripts(None, u32::MAX, true)?;
        Self::assemble(data_dir, Arc::new(store), mems, segs)
    }

    /// 打开（或创建）实例，注入已建好的存储后端（M3-4：serve 工厂按
    /// `[storage]` 配置造 `PgStore` / `SqliteStore` 后由此挂上门面）。
    /// PG 等后端数据面全走 async trait，故本构造是 async；`data_dir`
    /// 仍承载 tantivy 索引缓存与快照产物目录（backend=postgres 时不含
    /// 库文件本身）。索引语义同 [`Lingtai::open`]——例外：后端声明
    /// [`StoreBackend::bm25_native`]（M16 pg_search 形态）时 tantivy
    /// 不重建不落盘（内存空索引占位，见 [`Self::assemble`]）。
    pub async fn open_with_backend(
        data_dir: &Path,
        store: Arc<dyn StoreBackend>,
    ) -> Result<Lingtai> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("create data dir {}", data_dir.display()))?;
        // M16：pg_search 形态不重建 tantivy，免全量拉取（内存元数据只为
        // 索引重建服务）；M91 T2：段列同款（pg_search 模式段检索走引擎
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
    /// 缓存重试一次 / 仍败降内存空索引 / 锁被占直报错——M16 pg_search
    /// 内存占位与 M91 T2 段索引同款独立收口，见 [`SearchEngine::new`]）
    /// → 挂剩余门面槽。两个开门面路径（sqlite 同步 / 后端注入 async）
    /// 共用。
    fn assemble(
        data_dir: &Path,
        store: Arc<dyn StoreBackend>,
        mems: Vec<Memory>,
        segs: Vec<TranscriptRecord>,
    ) -> Result<Lingtai> {
        // M6-B2：清扫上一进程强退可能留下的快照 .tmp 残留（rename 原子性
        // 保证正式名不受影响，残留只占空间；失败仅 warn 不阻断启动）
        sweep_snapshot_tmp(data_dir);
        let search = SearchEngine::new(data_dir, store.clone(), mems, segs)?;
        Ok(Lingtai {
            store: store.clone(),
            search,
            data_dir: data_dir.to_path_buf(),
            invalidate_on_rewrite: std::sync::atomic::AtomicBool::new(true),
            // 图谱域服务缺省装配（RelationalGraph 挂本 store / 边镜像
            // None / 实体图谱查询面关——三槽缺省态见 GraphService::new）
            graph: GraphService::new(store.clone()),
            // M86 A4：dream run 上下文缺省 None（无 run 语义——scheduler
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
        actor: &str,
    ) -> Result<()> {
        self.mem_svc()
            .feedback(memory_id, signal, query, actor)
            .await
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

    /// M14（spec §12.10-2，R-M14-2/R-M14-3）：会话回退的软失效联动——
    /// Rewrite 重捕获后把旧 source 记忆批量置 conflict（Zep Fact
    /// Invalidation 式软失效：不删除，版本链留完整快照可回滚）。
    ///
    /// 目标查询：新格式前缀 `lt:t:<machine>:<session_id>:`（内容寻址
    /// 产物，任意 hash16）。原「精确旧格式双查询」分支已于 2026-12-02
    /// 迁移截断后移除——旧库被最低版本拒绝门拦截，M14 前存量产物不可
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
    /// **M18（spec §12.14）：失效目标按 owner 归属过滤**——具名 owner
    /// （如 alice/bob）只失效本人 `personal:<owner>` 库**及其项目子树**
    /// （`personal:<owner>:<project>` 三段，M32 终审 Important-1：encode
    /// 产侧打标起本人产物可落三段子 scope，精确等值会令其 Rewrite 后不被
    /// 软失效——M14 安全网对新产线失联，且失联条目仍可被 upgrade 聚类
    /// 升格传播已改写内容）的指针命中（记忆归属按 scope 反解取首段，
    /// R-M18-5 口径）；`"default"`（未鉴权/单 token 的共享租户）保持 M14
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

    /// M14（spec §12.10-1/2，Task B 接线）：**capture 写入面的 transcript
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
    /// M18（spec §12.14，Task 2）：`t.owner` 是租户归属的唯一事实源，
    /// 门面单点校验非空（空串/纯空白 = 调用面漏填身份——明确报错而非
    /// 静默落库产生不可归属的共享行）；Rewrite 软失效联动同 owner 判定
    /// （[`Self::invalidate_transcript_memories`] 按 `t.owner` 归属过滤）。
    pub async fn capture_transcript(&self, t: &NewTranscript) -> Result<TranscriptUpsert> {
        self.capture_transcript_timed(t, None).await
    }

    /// （M35，devpipeline Task 2）[`Self::capture_transcript`] 的时间保真
    /// 形态：`at = Some(RFC3339)` 时以**事件时间**落库（自举回填路径——
    /// Claude Code 会话 jsonl 窗首消息 timestamp；transcripts.at 自 M35-T1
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

    /// （M91 T6，R-M91-4）段出索引：删段向量行
    /// ([`StoreBackend::transcript_delete_vec`]) + 删 tantivy 段文档
    /// ([`TranscriptIndexer::delete`])。三个清理联动点的公共原语：capture
    /// 轮换旧行 / M83 保留清理（`purged_at` 置位）/ M56 GDPR 抹除。双后端
    /// 语义一致（PG 段向量 FK CASCADE 下删除为空集 no-op，显式调用保持
    /// 两后端同序同义——[`PgStore::transcript_delete_vec`] 同注）。向量删除
    /// 失败上抛 `Err`（调用方 warn 降级）；tantivy 删除 best-effort
    /// （[`TranscriptIndexer::delete`] 签名无 Result，brief 裁定）。
    pub async fn deindex_transcript(&self, id: &str) -> anyhow::Result<()> {
        self.ledger_svc().deindex_transcript(id).await
    }

    /// 按 id 读取记忆（命中时顺带刷新 last_accessed_at）。
    pub async fn get(&self, id: &str) -> Result<Option<Memory>> {
        self.mem_svc().get(id).await
    }

    /// BM25 检索（M1 契约面，同步——行为见 [`SearchEngine::search`]）：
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

    // ---- M2-9：向量召回 + RRF 融合 + 条件 rerank（领域实现：
    // lingtai-search::SearchEngine——门面委托 + 调参一次赋值） ----

    /// 注入/移除嵌入器（`None` = 向量召回关闭）。serve 启动时按
    /// `[llm.embedding]` 注入；降级铁则：缺配置即不注入，不报错。
    pub fn set_embedder(&self, e: Option<Embedder>) {
        self.search.set_embedder(e)
    }

    /// 嵌入器是否在场（M21 link pass 的候选源门控）。presence-only 探查。
    pub fn has_embedder(&self) -> bool {
        self.search.has_embedder()
    }

    /// 注入/移除精排器（`None` = 不精排）。仅 `[llm.reranker]` 配置时注入。
    pub fn set_reranker(&self, r: Option<Reranker>) {
        self.search.set_reranker(r)
    }

    /// 注入/移除查询改写器（`None` = 改写关闭，缺省态）。仅 `[llm.chat]`
    /// 配置且 `[search] query_rewrite = true` 时由 serve 注入（M17，降级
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

    /// 读 transcript 通道两路召回窗当前值（M91 T4：REST `/api/search` 与
    /// MCP direct 面拼包络时的 `top_k` 实参——通道独立窗不与 memory
    /// 通道 limit 共享，spec §1.2；[`Self::entity_graph_hops`] 同款只读
    /// getter）。
    pub fn transcript_top_k(&self) -> usize {
        self.search.transcript_top_k()
    }

    /// 读 transcript snippet 渲染模式当前值（M91 T8c：REST `/api/search`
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

    /// 混合检索（M2-9 查询面——双路融合管线与降级语义见
    /// [`SearchEngine::hybrid_search`]）：一行委托检索引擎。
    pub async fn hybrid_search(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.search.hybrid_search(q, f, limit).await
    }

    /// 可解释混合检索（M11——行为见 [`SearchEngine::hybrid_search_explain`]，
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

    /// 带带外改写产物的混合检索（M91 T4——行为见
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

    /// 行级可见混合检索（M10-TA2——行为见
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

    /// transcripts 段混合检索（M91 T3——行为见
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

    /// 补齐缺失向量（行为见 [`SearchEngine::backfill_embeddings`]——
    /// embedder 缺席 0/0 空转，能力关闭不报错）：一行委托检索引擎。
    pub async fn backfill_embeddings(&self, batch: usize) -> Result<BackfillReport> {
        self.search.backfill_embeddings(batch).await
    }

    /// 导出 Markdown 文件树（逃生舱），返回导出根目录。
    pub async fn export_md(&self, out: &Path) -> Result<PathBuf> {
        export::export_all(self.store.as_ref(), out).await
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
    /// 终审 I-2（M85，R-M85-2）：走 [`StoreBackend::list_memories_ranged`]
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
                true,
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

/// 启动清扫 backups 目录的快照 `.tmp` 残留（M6-B2）。目录缺失/清扫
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
