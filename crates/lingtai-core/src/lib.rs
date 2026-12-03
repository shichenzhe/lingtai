//! lingtai-core 门面：组合存储后端（backend trait + sqlite 缺省实现 +
//! pg 团队部署实现，M3-2）与全文索引（index），提供 Markdown 导出、库快照
//! 与 scope 索引视图；llm 是 OpenAI 兼容 chat/embedding 客户端（M2 起供
//! 提炼与向量召回使用）；vector 是向量召回部件（Embedder/Reranker + 余弦/
//! RRF 纯函数，M2-9）。
//!
//! 事实源是 `<data_dir>/lingtai.db`（M3 起数据面经 [`backend::StoreBackend`]
//! async trait 收口，门面持 `Arc<dyn StoreBackend>`，SQLite 为内置缺省
//! 实现）；`<data_dir>/index/` 与库内的 mem_vec 向量行（sqlite-vec vec0）均为可整建的
//! 缓存（索引每次启动全量重建，向量经 `lingtai embed` /
//! `backfill_embeddings` 补齐）；索引目录损坏时清缓存重试，仍失败则降级为
//! 内存空索引（检索降级，底账与导出逃生舱不受影响）。
//! 索引锁被另一进程持有（`TantivyError::LockFailure`）不算损坏：那是同一
//! data-dir 上已有实例在运行，open 直接报错，绝不触碰目录（也不降级，否则
//! 会绕过文件锁造成双写）。

pub mod backend;
pub mod export;
pub mod graph;
pub mod http;
pub mod i18n;
pub mod index;
pub mod llm;
pub mod model;
pub mod pg;
// 事件常量单源在 lingtai-memory::events；shim 保 `lingtai_core::<常量>`
// 旧路径可达（值与历史逐字节不变，命名统一 EVENT_* 前缀）。
pub use lingtai_memory::events::*;
// AutoReviewPolicy（add_reviewed 策略面）已迁 lingtai-memory；shim 保
// `lingtai_core::AutoReviewPolicy` 路径。
pub use lingtai_memory::AutoReviewPolicy;
// 检索域（SearchEngine/SearchTuning 与检索产物类型）已迁 lingtai-search；
// shim 保 `lingtai_core::<名>` 旧路径可达（重构期过渡）。
pub use lingtai_search::engine::{
    BackfillReport, ExplainOutcome, RewriteProduct, SearchEngine, SearchTuning, TranscriptHit,
};
// 候选窗钳制常量（检索域不变量）：测试白盒引用 `crate::/
// super::BM25_WEIGHT_WINDOW_CAP` 路径保活（core 侧原为私有 const，此处
// 经 re-export 等值可达）。
pub use lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP;
pub use lingtai_types::reasons;
pub mod redact;
pub mod sqlite;
pub mod timeannot;
pub mod tpointer;
pub mod vector;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, anyhow};

use lingtai_memory::{LedgerHooks, LedgerService, MemoryService, WriteHooks};

use crate::backend::{Entity, NewEdge, ScopeView, StoreBackend, TranscriptUpsert, VersionRow};
use crate::index::{MemFilter, SearchHit, TranscriptIndexer};
use crate::model::{
    ConflictAction, ConflictRecord, ConflictSide, Memory, MemoryStatus, NewEvent, NewMemory,
    NewTranscript, ProposalPatch, TranscriptRecord,
};
use crate::sqlite::SqliteStore;
use crate::vector::{Embedder, Reranker};

// backfill 报告（[`Lingtai::backfill_embeddings`] 的产物，
// REST `POST /api/admin/embed-backfill` 原样透出）。本体已迁
// lingtai-search::engine，此处经 crate 根 re-export 保路径（上方
// `pub use`）；类型注记见彼处。

// ---- M47 T3（spec 2026-11-24 实体图谱）：graph_hits 消费面 ----

/// graph_hits 实体匹配的最小参与长度（M47 C-3 终审收窄）：token 与
/// 实体名（均归一化后）`chars().count()` 达本值才参与互相包含判定。
/// 论证：「BM25 与向量的融合结论」类查询的单字 token（「与」「的」）
/// 与单字实体名的互含是宽匹配噪声主源（终审 C-3 实测 60 条宽块的
/// 归因——单字 token 与实体名互含把无关节点全量锚定）；而 devlog
/// 语料中文单字实体（「钱」「债」级语义）无实例、英文单字母实体同
/// ——2 字符地板对真实命中面零损（中文实体起步即双字词，英文缩写
/// 起步即双字母）。字符数按 Unicode scalar 计（`chars().count()`），
/// 与中英文混排形态一致（`len()` 字节数会把单汉字当 3，口径漂移）。
const MIN_MATCH_CHARS: usize = 2;

/// 实体图谱消费面的单条线性化三元组（M47 T3，spec §2.3）：
/// `src_name → predicate → dst_name` + 溯源。`src_status` = 溯源记忆
/// **当前**逻辑状态（active/pending/conflict/archived；行已物理清理 →
/// `"missing"` 防御形态）——archived/conflict 如实标注给消费方自行裁量，
/// 实体面**不滤状态**（关系是抽取面底账事实，T1 口径）。
#[derive(Debug, Clone, PartialEq)]
pub struct GraphHit {
    /// 关系主语实体规范化名（大小写折叠形态，存储即归一）。
    pub src_name: String,
    /// 短动词/介词短语关系谓词。
    pub predicate: String,
    /// 关系宾语实体规范化名。
    pub dst_name: String,
    /// 溯源记忆 id（消费方下钻锚：mem_get/mem_source）。
    pub source_memory_id: String,
    /// 溯源记忆当前状态（见类型注）。
    pub src_status: String,
}

/// 实体图谱邻域子图节点（M89，R-M89-4）：实体行 + **子图内无向度数**
/// （该实体在返回关系集中的入边+出边计数——有向语义留给边本身的
/// 方向载荷；装配层计算，无 SQL 新面）。
#[derive(Debug, Clone, PartialEq)]
pub struct EntityNode {
    pub id: String,
    pub name: String,
    pub type_: Option<String>,
    pub degree: u32,
}

/// 实体图谱邻域子图（M89，`GET /api/graph/entities` 的核心面）：nodes +
/// edges（**有向三元组不折叠**——底账事实口径，方向语义载荷；溯源记忆
/// 的逻辑状态不过滤不标注，消费面按 source_memory_id 自行下钻——与
/// [`StoreBackend::relations_from_entities`] 同口径）。
#[derive(Debug, Clone, PartialEq)]
pub struct EntitySubGraph {
    pub nodes: Vec<EntityNode>,
    pub edges: Vec<crate::backend::Relation>,
}

/// graph_hits 的 scope 锚定判定（M47 T3，REST/MCP 两消费面共用单点）：
/// 入参 = 检索请求的原始 scope 参数（`Option`，可携带尾星前缀语法）。
/// **仅精确 scope 锚定**——尾星前缀（`personal:hjx*` 跨多 scope，实体
/// 图谱的 store 面是单 scope 精确查询，前缀扩面递延）/ 纯星（解析错，
/// 检索主面已先行 400，此处防御性无锚不重复报错）/ 无 scope（跨库检索
/// 无单一 scope 可锚）→ None → 恒空图。personal 之外的 team/project
/// 精确 scope 由此放行、由 [`Lingtai::search_graph_hits`] 的 personal
/// 门收口（R-M47-5 递延裁定——锚定性与政策性两道判定分层单点）。
pub fn graph_hits_anchor(scope: Option<&str>) -> Option<String> {
    match scope {
        None => None,
        Some(raw) => match crate::backend::ScopeSel::parse(raw) {
            Ok(crate::backend::ScopeSel::Exact(s)) => Some(s),
            Ok(crate::backend::ScopeSel::Prefix(_)) => None,
            Err(_) => None,
        },
    }
}

// transcript 通道命中（M91 T3）本体已迁 lingtai-search::engine（crate
// 根 re-export 保 `lingtai_core::TranscriptHit` 路径——serve/MCP 两
// 消费面零改）；`adjacent` 邻段语义见彼处字段注。

// M60 改写双产物（BM25 关键词 + 时间档）的跨通道共享形态本体已迁
// lingtai-search::engine（crate 根 re-export 保
// `lingtai_core::RewriteProduct` 路径）。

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
    /// （REST `/api/capture` 与 MCP `mem_capture` 直连）同经
    /// [`Lingtai::capture_transcript`] 消费——false = Rewrite 只判定不联动。
    invalidate_on_rewrite: std::sync::atomic::AtomicBool,
    /// 图谱查询面后端（M23，spec §12.19）：缺省 [`graph::RelationalGraph`]
    /// （挂本 store——SQLite/PG 通用，零新 SQL 零漂移）；serve 按
    /// `[storage.postgres] graph_backend = "age"` 经
    /// [`Lingtai::set_graph_backend`] 换 [`graph::AgeGraph`]（open 链
    /// 同时注入 store 的边写同步钩子 + 启动 rebuild 一次）。读取时克隆
    /// 快照，不跨 await 持锁（embedder 同款纪律）。
    graph: RwLock<Arc<dyn graph::GraphBackend>>,
    /// 跨服务边镜像槽（M24，spec §12.20，R-M24-1）：serve open 链
    /// `graph_backend = "neo4j"` 分支注入 [`graph::Neo4jGraph`]（与
    /// graph 槽同链成对）；缺省 None = 纯表写零镜像零漂移
    /// （[`Lingtai::replace_edges`] 直通 store）。读取克隆快照，不跨
    /// await 持锁。
    edge_mirror: RwLock<Option<Arc<dyn graph::EdgeMirrorHook>>>,
    /// 实体图谱查询面参数（M47 T3，spec 2026-11-24）：`(enabled, hops)`
    /// ——`[dream.entity_graph]` 的消费侧快照（产图侧 T2 已接线同键）。
    /// 缺省 `(false, 1)` = graph_hits 恒空（REST/MCP wire 键不出现，
    /// 零漂移）；serve 启动经 [`Self::set_entity_graph_query`] 注入，
    /// REST `/api/search` 与 MCP mem_search 两面同读本槽（配置单点，
    /// 不各自持配置副本）。hops 消费时钳 `1..=2`（0 → 1、>2 → 2——
    /// T1 `ensure_edge_hops` / serve `DreamCfg::entity_graph_hops` 同
    /// 口径）。读取时克隆快照，不跨 await 持锁。
    entity_graph: RwLock<(bool, u32)>,
    /// dream run 上下文（M86 A4，spec 2026-11-28）：scheduler 轮内在位
    /// 的 run_id（小写 ULID）——轮首 set / 轮尾 clear；缺省 None = 无
    /// run 语义（CLI 直跑路径与历史事件同态）。事件门面
    /// [`Self::append_event`] 读本槽向 payload 注 `run_id` additive 键。
    /// 读取克隆快照，不跨 await 持锁（embedder 同款纪律）。
    run_context: Arc<RwLock<Option<String>>>,
}

/// 记忆写路径的跨域检索副作用：转发检索引擎（MemoryService 经本
/// 端口回调；检索域独立——SearchEngine 接棒，impl 块留 core）。
#[async_trait::async_trait]
impl WriteHooks for Lingtai {
    fn index_add(&self, mem: &Memory) -> Result<()> {
        self.search.index.add(mem)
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
/// 端口回调；检索域独立——SearchEngine 接棒，impl 块留 core）。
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
        self.search.transcript_index.add(t)
    }

    fn transcript_index_delete(&self, ids: &[&str]) {
        self.search.transcript_index.delete(ids)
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
        Self::open_with_dims(data_dir, crate::sqlite::DEFAULT_DIMS)
    }

    /// 打开（或创建）实例，显式指定向量维度（R-M3-6：sqlite-vec vec0 表
    /// 按 dims 建，缺省 [`crate::sqlite::DEFAULT_DIMS`] = 1024 = bge-m3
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
            // M23：图谱查询面缺省 RelationalGraph（挂本 store——表即图，
            // 零新 SQL 零漂移；age 配置时由 open 链替换）
            graph: RwLock::new(Arc::new(graph::RelationalGraph::new(store))),
            // M24：边镜像缺省 None（neo4j 配置时由 open 链注入——纯表写
            // 路径零额外动作零漂移）
            edge_mirror: RwLock::new(None),
            // M47 T3：实体图谱查询面缺省关（enabled=false——[dream.entity_graph]
            // 缺省一致的零漂移态；serve 启动按配置注入）
            entity_graph: RwLock::new((false, 1)),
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
    /// 用户触发面（login/ingest/retention/webhook/mem_feedback）不经本方法。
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
    /// [`EVENT_MEMORIES_INVALIDATED`] 一条（payload：machine/session 标识 +
    /// memory_ids 截断 [`INVALIDATE_EVENT_IDS_MAX`] + overflow 计数；
    /// 零命中不落事件）。返回本次实际失效条数。
    ///
    /// **不含 Rewrite 判定与开关**：三态由
    /// [`crate::backend::StoreBackend::upsert_transcript_tristate_timed`] 返回，
    /// `[dream] invalidate_on_rewrite = false` 时调用方（REST capture /
    /// MCP mem_capture 接线面）持 Rewrite 判定不联动——本方法不被触达。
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
    /// MCP `mem_capture`（DirectBackend 直连）同经此方法，两面行为一致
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
    pub fn set_query_rewriter(&self, c: Option<crate::llm::ChatClient>) {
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

    /// 替换图谱查询面后端（M23，spec §12.19）：serve open 链
    /// `graph_backend = "age"` 分支注入 [`graph::AgeGraph`]（同时由该
    /// 分支注入 store 边写同步钩子 + 启动 rebuild 一次）；缺省不调用
    /// （RelationalGraph 恒挂，SQLite/PG 通用）。
    pub fn set_graph_backend(&self, backend: Arc<dyn graph::GraphBackend>) {
        *self.graph.write().unwrap() = backend;
    }

    /// 注入跨服务边镜像钩子（M24，spec §12.20）：serve open 链
    /// `graph_backend = "neo4j"` 分支注入 [`graph::Neo4jGraph`]（与
    /// [`Self::set_graph_backend`] 同链成对）。缺省不调用（None = 纯表
    /// 写零镜像——M24 前行为逐字节不变）。
    pub fn set_edge_mirror(&self, mirror: Arc<dyn graph::EdgeMirrorHook>) {
        *self.edge_mirror.write().unwrap() = Some(mirror);
    }

    /// 同 src 边集全换（M24 门面口，dream link pass 等写边的生产路径收
    /// 口于此）：表写（[`StoreBackend::replace_edges`]，**恒为源**
    /// R-M23-2）成功提交后分派跨服务图镜像（[`graph::EdgeMirrorHook`]，
    /// R-M24-1——Neo4jGraph 实现）。
    /// - AGE 模式不走本口的镜像段：其图同步是 store 事务内嵌钩子
    ///   （[`crate::pg::EdgeSyncHook`]，同生共死强一致），本口镜像槽为
    ///   None——两钩子互斥由 open 链的 graph_backend 分派保证；
    /// - 镜像失败 **warn 不回滚不报错**（表已提交恒为源；镜像允许暂时
    ///   落后，serve 启动 rebuild 全量收敛——最终一致，spec §12.20）；
    /// - 镜像槽 None = 纯表写直通（与 M24 前直调 store.replace_edges
    ///   等价，缺省路径零漂移）。
    pub async fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> Result<()> {
        self.store.replace_edges(src_id, edges).await?;
        let mirror = self.edge_mirror.read().unwrap().clone();
        if let Some(mirror) = mirror {
            if let Err(e) = mirror.after_edges_committed(src_id, edges).await {
                // 防御面：Neo4jGraph 实现自消化（warn + 计数后返回 Ok，
                // 见其 after_edges_committed）；外来实现漏消化时兜底 warn
                //（表已提交，任何失败都不可也不需回滚）
                tracing::warn!(
                    error = %e,
                    memory_id = %src_id,
                    "边镜像钩子失败（表写已提交恒为源，不回滚——R-M24-1）"
                );
            }
        }
        Ok(())
    }

    /// 图谱邻域查询（M23，spec §12.19，`GET /api/graph` 的核心面）：
    /// 委托挂载的 [`graph::GraphBackend`]（缺省 RelationalGraph；age 配置
    /// 时 AgeGraph——openCypher 变长路径）。`hops ∈ 1..=2` 越界明确报错；
    /// `only_scope` fail-closed 过滤（scope 不符节点剔除、其边不外泄）。
    /// 检索融合路径不经此口（M21 图路 edges_for 直调不变，R-M23-6）。
    ///
    /// M93 T5（R-M93-2，M85-a 跟进）：TTL 过期记忆从本面隐身——
    /// [`graph::GraphEdge`] 无 `source_memory_id` 字段，**两端即记忆**
    /// （DAO 返回面适配：边源集 = 端点集），任一端过期整条边隐身；
    /// nodes 随保留边重算（本面既有语义 nodes = 可见边端点——TTL 滤后
    /// 仍守，不留无边孤点）。**滤边不滤 seed 孤点**（查询正确性优先）
    /// 在本面映射为：过期记忆为查询种子时其全部触达边被剔、响应回到
    /// 「无边种子」空态 200 而非 404（handler 存在性判定走 get 直取，
    /// M85「TTL = 检索不可见而非不存在」口径）。判定口径同 graph_hits
    /// 的 M85 快审 F2（解析失败 fail-open 不滤）。**在门面单点收口**而
    /// 非 graph.rs 各装配件内插：三个图后端（relational/AGE/Neo4j）+
    /// UI `/graph` 页行为一致（AgeGraph 不持 StoreBackend，装配件内插
    /// 会开后端间口径分叉）。
    pub async fn graph_neighborhood(
        &self,
        seed: &[String],
        hops: u32,
        only_scope: Option<&str>,
    ) -> Result<graph::SubGraph> {
        let backend = self.graph.read().unwrap().clone();
        let mut sub = backend.graph_neighborhood(seed, hops, only_scope).await?;
        let mut endpoint_ids: Vec<String> = Vec::with_capacity(sub.edges.len() * 2);
        for e in &sub.edges {
            endpoint_ids.push(e.src_id.clone());
            endpoint_ids.push(e.dst_id.clone());
        }
        // M93 T6：TTL 过期集批取样板收口进 [`Self::expired_ids`]——无边
        // 早退并入空集判定（memories_by_ids 空集不触库），行为零漂移
        let expired = self.expired_ids(endpoint_ids).await?;
        if expired.is_empty() {
            return Ok(sub);
        }
        sub.edges
            .retain(|e| !expired.contains(&e.src_id) && !expired.contains(&e.dst_id));
        let visible: std::collections::HashSet<&str> = sub
            .edges
            .iter()
            .flat_map(|e| [e.src_id.as_str(), e.dst_id.as_str()])
            .collect();
        sub.nodes.retain(|n| visible.contains(n.id.as_str()));
        Ok(sub)
    }

    /// 实体图谱查询面参数注入（M47 T3，`[dream.entity_graph]`）：serve
    /// 启动单点注入（enabled + hops 两键；hops 钳 `1..=2` 收边——与
    /// [`crate::backend::StoreBackend::relations_from_entities`] 的
    /// `ensure_edge_hops` 同口径，防直连调用方越界）。缺省 `(false, 1)`
    /// = 查询面关（graph_hits 恒空，wire 零漂移）。
    pub fn set_entity_graph_query(&self, enabled: bool, hops: u32) {
        *self.entity_graph.write().unwrap() = (enabled, hops.clamp(1, 2));
    }

    /// 实体图谱查询面开关读数（M47 T3）：serve/MCP 两消费面的「恒尝试
    /// 匹配」门（false = 不出 [`Self::search_graph_hits`] 调用，键不出现）。
    pub fn entity_graph_enabled(&self) -> bool {
        self.entity_graph.read().unwrap().0
    }

    /// 实体图谱 hops 读数（M47 T3，钳后形态）：消费面缺省跳数值——
    /// REST `/api/search` 与 MCP mem_search 传本值进
    /// [`Self::search_graph_hits`]（显式 hops 入参留给 eval/测试臂扫参）。
    pub fn entity_graph_hops(&self) -> u32 {
        self.entity_graph.read().unwrap().1.clamp(1, 2)
    }

    /// **graph_hits 消费面**（M47 T3，spec §2.3——Mem0 方式的 lingtai
    /// 适配）：查询串 → 实体锚定 → 子图线性化，产出独立上下文块
    /// （**不做**服务端融合/重排/注入/兜底触发——R-M47-2 核心裁定：
    /// graph_hits 是给消费方的独立证据块，「弱结果兜底」是消费方策略）。
    ///
    /// 管线：
    /// 1. **门**：`[dream.entity_graph] enabled`（[`Self::entity_graph`]
    ///    槽，缺省关 → 恒空）+ scope 须为 **personal 前缀**（team/project
    ///    恒空图——R-M47-5 递延裁定：抽取面 T2 仅 personal 持有者，消费
    ///    面同口径不扩面）；
    /// 2. **查询实体匹配**（起步形态，R-M47-2：查询侧 LLM 抽取递延）：
    ///    查询按空白切 token、逐 token
    ///    [`crate::backend::normalize_entity_name`] 归一（与存储侧同
    ///    归一源防漂移），与 scope 内**候选名集**（M57 Part A：canonical
    ///    名 ∪ 别名——wire 零变化，别名只在匹配过程内消化）**互相包含**
    ///    判定——token 含名条目（无空格中文整 token 如「怎么部署lingtai」
    ///    内含实体名）或名条目含 token（「pg」命中「pgbouncer」）。互含
    ///    双向召回优先，但有**长度门**（M47 C-3）：token 与名条目
    ///    （canonical 名与别名同口径）均须 ≥ [`MIN_MATCH_CHARS`] 字符
    ///    ——单字 token（「与」「的」）与单字名的互含是宽匹配噪声主源
    ///    （终审 60 条宽块归因），门后由消费方按 `src_status`/溯源自行
    ///    裁量，精度读数后再收口径。**别名命中解析到 canonical_id 进
    ///    种子**（别名无实体行）；种子去重（同一 canonical 可经名 + 多
    ///    别名重复命中）。别名拉取 fail-open（沿 M47 A-1：失败只丢扩展
    ///    候选不丢搜索）；空别名表 = 纯 canonical 现状零漂移；
    /// 3. **子图**：命中实体 id 集为种子，
    ///    [`StoreBackend::relations_from_entities`]（邻接发现无向、返回
    ///    保持有向三元组；hops 钳 `1..=2`）；
    /// 4. **线性化**：实体 id → 规范化名（scope 全实体单查建表），
    ///    逐关系产 [`GraphHit`]；`src_status` 经溯源记忆 id 回查当前
    ///    状态（**不滤** archived/conflict——关系是底账事实，状态标注
    ///    给消费方判；行已物理清理 → 防御形态 `"missing"`）。输出序
    ///    = store 主键确定性序。
    ///
    /// 空 token / 无命中实体 / 无关系 → 空集（合法空态，不出键）。
    /// 存储/查询失败原样上抛（fail-closed，不静默吞错降级）；唯一例外是
    /// 第 2 步的别名拉取——M57 A-1 裁定 fail-open（失败只丢扩展候选、
    /// 不丢搜索主路，纯 canonical 形态照常返回）。
    pub async fn search_graph_hits(
        &self,
        q: &str,
        scope: &str,
        hops: u32,
    ) -> Result<Vec<GraphHit>> {
        // 门一：配置开关（缺省关——不触库零成本）
        if !self.entity_graph_enabled() {
            return Ok(Vec::new());
        }
        // 门二：personal 前缀（R-M47-5——team/project 恒空图；前缀星/
        // 无 scope 由消费面 [`graph_hits_anchor`] 先行收口，此处对直连
        // 调用方防御性同判）
        if !scope.starts_with("personal:") {
            return Ok(Vec::new());
        }
        // 查询 token 化 + 归一（与存储侧同归一源）
        let tokens: Vec<String> = q
            .split_whitespace()
            .map(crate::backend::normalize_entity_name)
            .filter(|t| !t.is_empty())
            .collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        // scope 全实体单查（id→名建表与匹配共用——实体表是 scope 内
        // 有界集，起步形态不做名侧预筛）
        let entities = self.store.entities_for(scope, None).await?;
        if entities.is_empty() {
            return Ok(Vec::new());
        }
        // M57 Part A：候选名集扩展 = canonical 名 ∪ 别名（wire 零变化——
        // 别名只在匹配过程内消化，输出三元组仍报 canonical 名）。别名
        // 拉取 fail-open（沿 M47 A-1 降级铁则：存储抖动只丢扩展候选不丢
        // 搜索——warn 后按空别名集继续，canonical 路径原样可用）
        let aliases = match self.store.list_entity_aliases(scope, None).await {
            Ok(a) => a,
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    scope,
                    "alias pull failed; continuing with canonical names only (fail-open)"
                );
                Vec::new()
            }
        };
        // 互含匹配 + 双长度门（M47 C-3）：token 与名条目（存储即归一
        // 形态）均须 ≥ [`MIN_MATCH_CHARS`] 字符——单字 token 与单字
        // 实体名的互含是宽匹配噪声主源（终审 60 条宽块归因），两侧
        // 同门（只拦一侧拦不住「与」==实体「与」的精确相等形态）；
        // M57 起长度门同口径覆盖别名条目（单字符别名不参与互含）。
        // 命中对象从「实体」扩为「名条目」：canonical 条目命中入自身
        // id，别名条目命中解析到 canonical_id 进种子（别名无实体行，
        // 种子永远是 canonical 实体 id）；种子 HashSet 去重——同一
        // canonical 可经名 + 多别名重复命中（种子序无关紧要：
        // relations_from_entities 输出按主键确定性序）
        let mut seeds: std::collections::HashSet<String> = std::collections::HashSet::new();
        let name_entries = entities
            .iter()
            .map(|e| (e.name.as_str(), e.id.as_str()))
            .chain(
                aliases
                    .iter()
                    .map(|(alias, canonical_id)| (alias.as_str(), canonical_id.as_str())),
            );
        for (name, id) in name_entries {
            if name.chars().count() >= MIN_MATCH_CHARS
                && tokens.iter().any(|t| {
                    t.chars().count() >= MIN_MATCH_CHARS
                        && (name.contains(t.as_str()) || t.contains(name))
                })
            {
                seeds.insert(id.to_string());
            }
        }
        if seeds.is_empty() {
            return Ok(Vec::new());
        }
        let matched: Vec<String> = seeds.into_iter().collect();
        let relations = self
            .store
            .relations_from_entities(scope, &matched, hops.clamp(1, 2))
            .await?;
        if relations.is_empty() {
            return Ok(Vec::new());
        }
        let names: HashMap<&str, &str> = entities
            .iter()
            .map(|e| (e.id.as_str(), e.name.as_str()))
            .collect();
        // 溯源状态缓存（同源多关系去重回查；M85 快审 F2：附 expired 位）
        let mut status_cache: HashMap<String, (String, bool)> = HashMap::new();
        let mut hits = Vec::with_capacity(relations.len());
        for rel in relations {
            // 两端必在 scope 实体集内（邻接逐步下推，T1 口径）——查不
            // 到名是防御面，跳过该行不炸整块
            let (Some(src_name), Some(dst_name)) = (
                names.get(rel.src_id.as_str()),
                names.get(rel.dst_id.as_str()),
            ) else {
                continue;
            };
            let (src_status, expired) =
                if let Some(cached) = status_cache.get(&rel.source_memory_id) {
                    cached.clone()
                } else {
                    let (s, exp) = self
                        .store
                        .get_memory(&rel.source_memory_id)
                        .await?
                        .map(|m| {
                            // M85 快审 F2（R-M85-2 口径延伸）：TTL 过期记忆的
                            // 三元组从 graph_hits 隐身——TTL = 信息整体隐身
                            //（hits 主面滤、独立上下文块同滤，不半遮半露）；
                            // 底账关系保留（dream 面治理全量，expiry 可逆）。
                            let exp = m.expires_at.as_deref().is_some_and(|e| {
                                e <= chrono::Utc::now()
                                    .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
                                    .as_str()
                            });
                            (m.status.as_str().to_string(), exp)
                        })
                        .unwrap_or_else(|| ("missing".to_string(), false));
                    status_cache.insert(rel.source_memory_id.clone(), (s.clone(), exp));
                    (s, exp)
                };
            if expired {
                continue;
            }
            hits.push(GraphHit {
                src_name: src_name.to_string(),
                predicate: rel.predicate.clone(),
                dst_name: dst_name.to_string(),
                source_memory_id: rel.source_memory_id.clone(),
                src_status,
            });
        }
        Ok(hits)
    }

    /// TTL 过期判定（M93 T5，R-M93-2——判定口径复用 graph_hits 的 M85
    /// 快审 F2）：`expires_at` 非空且时刻 ≤ now 即过期；解析失败
    /// **fail-open 判活不滤**（库内值经 [`Self::add`] 写入单点恒为
    /// `normalize_expires_at` 归一的 UTC 定长串，解析失败只可能是绕过
    /// 写入面的脏数据——查询正确性优先，不因脏值误隐身/炸图查询面）。
    /// 边界取 ≤（与 graph_hits 及检索面 TTL 门同口径）。
    fn ttl_expired(expires_at: Option<&str>) -> bool {
        expires_at.is_some_and(|raw| {
            chrono::DateTime::parse_from_rfc3339(raw)
                .is_ok_and(|t| t.with_timezone(&chrono::Utc) <= chrono::Utc::now())
        })
    }

    /// TTL 过期记忆 id 集（M93 T6——T5 双处样板收口：门面
    /// [`Self::graph_neighborhood`] 与 [`Self::entity_neighborhood`] 共用
    /// 同口径）：id 集 sort/dedup 去重 → [`StoreBackend::memories_by_ids`]
    /// 单查（防 N+1；缺席 id 静默跳过 = 不滤，fail-open）→
    /// [`Self::ttl_expired`] 滤 → 过期 id 集。空集不触库
    /// （memories_by_ids 空集口径）→ 空集（调用方的空集早退语义由此
    /// 天然保形）。
    async fn expired_ids(&self, mut ids: Vec<String>) -> Result<std::collections::HashSet<String>> {
        ids.sort_unstable();
        ids.dedup();
        Ok(self
            .store
            .memories_by_ids(&ids)
            .await?
            .into_iter()
            .filter(|m| Self::ttl_expired(m.expires_at.as_deref()))
            .map(|m| m.id)
            .collect())
    }

    /// 实体图谱邻域查询（M89，D3——`GET /api/graph/entities` 的核心面，
    /// spec 2026-11-28-lingtai-m89-entity-graph）：
    ///
    /// 1. **seed 匹配**：`name` 经 [`crate::backend::normalize_entity_name`]
    ///    归一后在 scope 内**精确**匹配 canonical 名（REST seed 是精确
    ///    名——与 graph_hits 的互含宽匹配有意相左）；canonical miss 再过
    ///    别名表（`resolve_entity_alias`——graph_hits 同口径；别名命中
    ///    解析到 canonical_id）。**双 miss → `Ok(None)`**（消费面出 404，
    ///    M23 seed 悬空同款与图后端解耦的判定源）；
    /// 2. **邻接子图**：canonical id 为种子，
    ///    [`StoreBackend::relations_from_entities`]（邻接发现无向、返回
    ///    保持有向三元组；`hops ∈ 1..=2` 越界明确报错——直连调用方与
    ///    REST handler 双侧同 `ensure_edge_hops` 域）；
    /// 3. **装配**：子图内出现的全部实体（seed + 边两端——seed 无边时
    ///    nodes 含 seed 自身，degree=0）经 [`StoreBackend::entities_by_ids`]
    ///    按 id 精取建表取名/type（M93 T6 消全表实体加载，M89-F4），
    ///    degree 按无向计数（每条边两端各 +1）；nodes 按 `(name, id)`
    ///    升序确定性返回（对齐 `entities_for` 先例），edges 按存储主键
    ///    确定性序。
    ///
    /// 命中但无关系 → `Some(空 edges + seed 单节点)`（合法空态）。scope
    /// 入参与 graph_hits 不同**不做 personal 前缀门**（REST 面由 handler
    /// 的 guard 先行收口；core 门面信任调用方 scope——`entities_for`/
    /// `entities_by_ids`/`relations_from_entities` 的 scope 过滤天然收口
    /// M18 租户口径）。
    pub async fn entity_neighborhood(
        &self,
        name: &str,
        scope: &str,
        hops: u32,
    ) -> Result<Option<EntitySubGraph>> {
        let norm = crate::backend::normalize_entity_name(name);
        // seed 解析（M93 T6 起按名精查——消 `entities_for(scope, None)` 全表
        // 实体加载，M89-F4）：canonical 精确命中走 `entities_for` 按名形态
        //（(scope, name) 唯一 → 至多一行；**行整体保留**——见下 seed 兜底
        // 合并）；canonical miss 再过别名表（`resolve_entity_alias`——
        // graph_hits 同口径；别名拉取 fail-closed——REST seed 是用户显式
        // 输入，失败上抛而非静默 404，与 graph_hits 的搜索降级语义有意
        // 相左）。**孤儿别名防御**（快审 F1）：M56 抹除清 entities/
        // entity_relations 但不清 entity_aliases——解析出的 canonical_id
        // 须经 `entities_by_ids` 单点探针确认仍在实体表内（旧全量快照
        // `any` 判定的等价精取形态），不在 → 视同双 miss `None`（404，
        // 守住「nodes 恒含 seed」不变量）
        let (seed_id, seed_row) = match self
            .store
            .entities_for(scope, Some(std::slice::from_ref(&norm)))
            .await?
            .into_iter()
            .next()
        {
            Some(e) => (e.id.clone(), e),
            None => {
                let canonical_id = match self.store.resolve_entity_alias(&norm, scope).await? {
                    Some(cid) => cid,
                    None => return Ok(None),
                };
                let probe = [canonical_id.as_str()];
                let mut hit = self.store.entities_by_ids(scope, &probe).await?;
                if hit.is_empty() {
                    return Ok(None);
                }
                (canonical_id, hit.remove(0))
            }
        };
        let relations = self
            .store
            .relations_from_entities(scope, std::slice::from_ref(&seed_id), hops)
            .await?;
        // 边两端 id 集收集（借引用零 clone；seed 一并入集——seed 无边时
        // nodes 含 seed 自身，degree=0）→ `entities_by_ids` 精取（M93 T6，
        // M89-F4——消全表实体加载；k 跳扩展所需的 relations 仍全取——
        // 邻接发现面无可下推，见 `relations_from_entities`）
        let mut ids: Vec<&str> = Vec::with_capacity(relations.len() * 2 + 1);
        ids.push(seed_id.as_str());
        for r in &relations {
            ids.push(r.src_id.as_str());
            ids.push(r.dst_id.as_str());
        }
        let mut entities = self.store.entities_by_ids(scope, &ids).await?;
        // seed 行兜底合并（按 id 去重）：关系查询与实体精取非同事务——
        // 窗口内 seed 实体被并发抹除时精取缺席，用 seed 解析时保留的行
        // 回填（旧「全量快照先取后用」的等价面——「nodes 恒含 seed」
        // 不变量不被竞态窗破坏）
        if !entities.iter().any(|e| e.id == seed_id) {
            entities.push(seed_row);
        }
        // **边端点在场过滤**（快审 F2，口径保持）：关系查询与实体精取非
        // 同事务——端点实体行可能已不在（M56 抹除竞态窗 / 悬空关系），
        // wire 契约「每条边两端都出现在 nodes」会被破坏。两端不全在
        // 精取集的边整条丢弃（graph_hits 的 names.get miss → continue
        // 同款防御）。HashSet 判在场（M93 T6——消 `iter().any` 逐边对
        // 全量实体的线性扫）
        let in_snapshot: std::collections::HashSet<&str> =
            entities.iter().map(|e| e.id.as_str()).collect();
        let relations: Vec<_> = relations
            .into_iter()
            .filter(|r| {
                in_snapshot.contains(r.src_id.as_str()) && in_snapshot.contains(r.dst_id.as_str())
            })
            .collect();
        // **TTL 源隐身**（M93 T5，R-M93-2——M85-a 跟进；M93 T6 起批取
        // 样板收口进 [`Self::expired_ids`]——门面与本面共用同口径）：溯源
        // 记忆 TTL 过期（graph_hits 的 M85 快审 F2 同口径，解析失败
        // fail-open 不滤）的三元组从实体邻域隐身；底账关系保留（dream
        // 面治理全量，expiry 可逆）。**滤边不滤 seed 孤点**（查询正确性
        // 优先）：实体无 TTL，seed 节点恒在场——全部邻边被剔时 degree
        // 归 0，而非 404/整块消失。缺席 id 静默跳过 = 不滤（graph_hits
        // 的 missing 防御形态一致）。
        let expired = self
            .expired_ids(
                relations
                    .iter()
                    .map(|r| r.source_memory_id.clone())
                    .collect(),
            )
            .await?;
        let relations: Vec<_> = relations
            .into_iter()
            .filter(|r| !expired.contains(&r.source_memory_id))
            .collect();
        // degree 无向计数（每条边两端各 +1）
        let mut degree: HashMap<&str, u32> = HashMap::new();
        let mut node_ids: std::collections::HashSet<&str> =
            std::collections::HashSet::from([seed_id.as_str()]);
        for rel in &relations {
            node_ids.insert(rel.src_id.as_str());
            node_ids.insert(rel.dst_id.as_str());
            *degree.entry(rel.src_id.as_str()).or_insert(0) += 1;
            *degree.entry(rel.dst_id.as_str()).or_insert(0) += 1;
        }
        // nodes：(name, id) 升序确定性（entities_for 先例）——从精取集
        // 按引用筛/序后统一 to_owned 进 DTO（M93 T6——消全量实体集的
        // 逐行 String clone）
        let mut picked: Vec<&Entity> = entities
            .iter()
            .filter(|e| node_ids.contains(e.id.as_str()))
            .collect();
        picked.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        let nodes: Vec<EntityNode> = picked
            .into_iter()
            .map(|e| EntityNode {
                id: e.id.clone(),
                name: e.name.clone(),
                type_: e.type_.clone(),
                degree: degree.get(e.id.as_str()).copied().unwrap_or(0),
            })
            .collect();
        Ok(Some(EntitySubGraph {
            nodes,
            edges: relations,
        }))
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::index::MemFilter;
    use crate::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript, TranscriptRecord};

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

    /// M45（R-M45-1）：bm25_search（dream merge/upgrade 的相似检索口）
    /// 对 DSL 炸查询不再 Err——M43 实证 209 次 `neighbor retrieval failed`
    /// 的同类根因（body 原文当查询串触发查询引擎 DSL 炸）在本入口单点关死；
    /// 同步契约口 [`Lingtai::search`] 保持严格（REST 400 语义源不动）。
    #[tokio::test]
    async fn bm25_search_salvages_dsl_broken_queries() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();

        // M43 实证样本 + search_text 形态（title+\n\n+body）的 body 原文查询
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
                .unwrap_or_else(|e| panic!("bm25_search 不得 Err（M45 单点关死）：{q:?} -> {e:#}"));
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
        let s2 = crate::sqlite::SqliteStore::open(&p).unwrap();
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
            crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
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
        let holder = crate::index::Indexer::create(&dir.path().join("index")).unwrap();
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
        assert!(vs.iter().all(|(_, _, _, at)| !at.is_empty()));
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

    fn rewriter_for(base: &str) -> crate::llm::ChatClient {
        crate::llm::ChatClient::new(&crate::llm::ChatCfg {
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

    /// M45 ticket：hybrid 面改写产物 DSL 400 暴露——LLM 改写产物是机器
    /// 输出（无 UX 契约），`error:` 字段前缀/孤立引号等 DSL 炸字符不得让
    /// hybrid 检索 Err（接入 M45 T2 的 lenient 挽救：坏子句摘除、合法
    /// 子句保留）。embedder 缺席早退路（[`Lingtai::pure_bm25_weighted`]
    /// 传导）先行——主路见下测。
    #[tokio::test]
    async fn query_rewrite_dsl_product_salvaged_pure_path() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m1 = lt.add(nm("统一使用 pnpm 安装依赖")).await.unwrap();
        // M43/M45 实证同款 DSL 炸形态，经 clean_rewrite 后仍炸（首尾无
        // 引号壳、孤立引号在正文中间——清洗不波及）
        for product in ["error: pnpm 安装", "部署 \"未闭合引号"] {
            let server = wiremock::MockServer::start().await;
            rewrite_mock(&server, product).await;
            lt.set_query_rewriter(Some(rewriter_for(&server.uri())));
            lt.hybrid_search("生产环境怎么配依赖", &MemFilter::default(), 5)
                .await
                .unwrap_or_else(|e| {
                    panic!(
                        "改写产物 DSL 炸不得让 hybrid 检索 Err（M45 ticket）：{product:?} -> {e:#}"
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

    /// M45 ticket 主路（embedder 在场，两路融合）：改写产物 DSL 炸时
    /// BM25 通道走 lenient（不 Err），向量路照常融合。
    #[tokio::test]
    async fn query_rewrite_dsl_product_salvaged_hybrid_path() {
        use crate::llm::EmbedCfg;
        use crate::vector::Embedder;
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
                panic!("主路改写产物 DSL 炸不得让 hybrid 检索 Err（M45 ticket）：{e:#}")
            });
        assert!(
            hits.iter().any(|h| h.id == m1.id),
            "lenient 挽救后合法词面应仍命中（向量路零向量库，命中来自 BM25 路）：{:?}",
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
    }

    /// 语义边界（M45 ticket）：改写失败回落原查询时消费的是**用户键入**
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

    /// 语义边界（M45 ticket）：改写器缺席（rewritten = None）时 BM25 路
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
            time: crate::backend::TimeRange::parse_opt(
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

// ---- M2-9：向量召回 + RRF 融合 + 条件 rerank（门面行为测试） ----

#[cfg(test)]
mod hybrid_tests {
    use super::{AutoReviewPolicy, BackfillReport, Lingtai};
    use crate::backend::VersionRow;
    use crate::index::{HitExplain, MemFilter};
    use crate::llm::{ChatCfg, ChatClient, EmbedCfg, RerankerCfg};
    use crate::model::{
        Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript, ProposalPatch,
        TranscriptRecord,
    };
    use crate::vector::{Embedder, Reranker};
    use crate::{SearchEngine, SearchTuning};
    use serde_json::json;
    use std::collections::HashMap;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sem(title: Option<&str>, body: &str, scope: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: title.map(str::to_string),
            body: body.into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    fn embedder_for(base: &str) -> Embedder {
        Embedder::new(&EmbedCfg {
            base_url: base.to_string(),
            model: "test-embed-model".to_string(),
            api_key: None,
            dims: None,
            query_prefix: None,
        })
        .unwrap()
    }

    /// 中文语义近邻验收语料（brief M2-9 指定）：A「数据库连接池要用
    /// pgbouncer」vec≈[0.99,0.1]，B「前端构建用 vite」vec≈[0.1,0.99]；
    /// 查询「连接经常耗尽」的假嵌入 [0.95,0.15]（近 A）。
    const QUERY: &str = "连接经常耗尽";
    const A_BODY: &str = "数据库连接池要用 pgbouncer";
    const B_BODY: &str = "前端构建用 vite 构建";

    async fn seed_semantic_neighbors(lt: &Lingtai) -> (String, String) {
        let a = lt.add(sem(None, A_BODY, "personal:hjx")).await.unwrap();
        let b = lt.add(sem(None, B_BODY, "personal:hjx")).await.unwrap();
        lt.store
            .upsert_vector(&a.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
        lt.store
            .upsert_vector(&b.id, 2, &[0.1, 0.99])
            .await
            .unwrap();
        (a.id, b.id)
    }

    /// 假 embeddings：只应答查询「连接经常耗尽」的单条嵌入（返回近 A 的 [0.95,0.15]）。
    async fn query_embedding_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .and(body_json(json!({
                "model": "test-embed-model",
                "input": [QUERY],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [0.95, 0.15]}]
            })))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn hybrid_finds_semantic_neighbor_without_bm25_overlap() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let (a_id, _b_id) = seed_semantic_neighbors(&lt).await;

        // 前置（铁证的反面）：查询词与 A 零 BM25 词重叠 → 无 embedder 时 A 不在结果
        assert!(
            lt.search(QUERY, &MemFilter::default(), 10)
                .unwrap()
                .is_empty(),
            "前置失败：查询与 A 存在 BM25 词重叠，语料需换词"
        );

        // 挂 embedder + 假查询嵌入 → 向量路把 A 带进结果
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.id == a_id),
            "向量路贡献的铁证：A 应在 hybrid 结果中：{hits:?}"
        );
        // 查询嵌入恰好一次（BM25 零命中时不得重复嵌入）
        let reqs = server.received_requests().await.expect("captured requests");
        assert_eq!(reqs.len(), 1);
    }

    /// A2（M86 T6）：检索命中带回 sources 溯源指针——纯 BM25 降级路
    /// （embedder 缺席 = 缺省零注入形态，最常见部署面）：播种带双指针行，
    /// hybrid_search 命中后 `hit.sources` 逐指针回带（消费方免二次
    /// `mem_source`）。
    #[tokio::test]
    async fn search_hit_sources_pure_bm25_path() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut nm = sem(None, "A2溯源锚 带指针的正文", "personal:hjx");
        nm.sources = vec!["lt:t:m1/sess/0001".into(), "lt:e:8f2c".into()];
        let added = lt.add(nm).await.unwrap();

        let hits = lt
            .hybrid_search("A2溯源锚", &MemFilter::default(), 10)
            .await
            .unwrap();
        let h = hits.iter().find(|h| h.id == added.id).expect("应命中");
        assert_eq!(
            h.sources,
            vec!["lt:t:m1/sess/0001".to_string(), "lt:e:8f2c".to_string()],
            "纯 BM25 路 hit.sources 回指针列表"
        );
    }

    /// A2（M86 T6）：融合路（embedder 在场）同口径——组装点自候选元数据
    /// （by_id，load_candidates 已在场零额外查询）回填；向量路带进的
    /// 命中（与 BM25 零词重叠）同样回指针，锁回填不挑路。
    #[tokio::test]
    async fn search_hit_sources_hybrid_fusion_path() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut nm = sem(None, A_BODY, "personal:hjx");
        nm.sources = vec!["lt:t:m1/sess/0002".into()];
        let a = lt.add(nm).await.unwrap();
        lt.store
            .upsert_vector(&a.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        let h = hits
            .iter()
            .find(|h| h.id == a.id)
            .expect("向量路应带进命中（前置同 hybrid 铁证测试）");
        assert_eq!(
            h.sources,
            vec!["lt:t:m1/sess/0002".to_string()],
            "融合路 hit.sources 回指针列表"
        );
    }

    // ---- M91 T3：transcript_search 通道（开关门 / owner 隔离 / 预算尾裁） ----

    /// M91 T3 测试 helper：落一段 transcripts 行并进段索引（生产写入联动
    /// 在 lingtai-memory `LedgerService::index_transcript` 收口，此处手动
    /// 等价——行落账 + t_index.add）。
    async fn ingest_one_segment(
        lt: &Lingtai,
        owner: &str,
        session_id: &str,
        content: &str,
    ) -> TranscriptRecord {
        let rec = lt
            .store
            .upsert_transcript_tristate_timed(
                &NewTranscript {
                    owner: owner.into(),
                    machine: "mac1".into(),
                    project: "p".into(),
                    session_id: session_id.into(),
                    agent: "claude-code".into(),
                    content: content.into(),
                    untrusted: false,
                },
                None,
            )
            .await
            .unwrap()
            .record;
        lt.search.transcript_index.add(&rec).unwrap();
        rec
    }

    /// M91 T3 行为门：缺省关 = 恒空（零行为零漂移）；开启后 BM25 路
    /// （无 embedder 形态——通道内纯 BM25 降级）命中 + owner 隔离 +
    /// limit=0 入口钳制（控制器裁定：统一收口 tantivy/PG 的 limit=0
    /// 分歧）。
    #[tokio::test]
    async fn transcript_search_off_by_default_and_on_when_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        ingest_one_segment(&lt, "o1", "s-w001", "部署采用了蓝绿发布策略").await;
        let off = lt
            .transcript_search("蓝绿发布", "o1", 5, None)
            .await
            .unwrap();
        assert!(off.is_empty(), "未启用时应零行为");
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        let on = lt
            .transcript_search("蓝绿发布", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(on.len(), 1);
        assert_eq!(on[0].session_id, "s-w001");
        assert!(
            on[0].snippet.contains("蓝绿发布"),
            "snippet 取正文前 200 字"
        );
        // owner 隔离
        assert!(
            lt.transcript_search("蓝绿发布", "o2", 5, None)
                .await
                .unwrap()
                .is_empty()
        );
        // limit=0 入口钳 ≥1：不 panic（命中 0 或 1 均可）
        let clamped = lt
            .transcript_search("蓝绿发布", "o1", 0, None)
            .await
            .unwrap();
        assert!(clamped.len() <= 1);
    }

    /// M91 T3：token 预算尾裁——snippet chars/4 近似逐段累计，超预算从
    /// 尾部裁段（AML textual-v1 尾裁语义）；首段保底（预算过小不至于
    /// 空手而归）；缺省 16k 对短段不裁。
    #[tokio::test]
    async fn transcript_search_budget_cuts_tail_keeps_first() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        ingest_one_segment(&lt, "o1", "a-w001", "蓝绿发布的第一段正文内容甲").await;
        ingest_one_segment(&lt, "o1", "b-w001", "蓝绿发布的第二段正文内容乙").await;
        // 缺省预算 16_000：两段都在
        let both = lt
            .transcript_search("蓝绿发布", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(both.len(), 2, "缺省预算不裁：{both:?}");
        // 预算 1 token：每段估算 >1 → 尾裁至首段（保底）
        lt.apply_search_tuning(SearchTuning {
            transcript_budget_tokens: 1,
            ..lt.search_tuning()
        });
        let cut = lt
            .transcript_search("蓝绿发布", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(cut.len(), 1, "超预算从尾部裁段（首段保底）：{cut:?}");
    }

    /// M91 T5：邻段扩展——±w 相邻段随附（按 w 升序、不含自身）、跨会话
    /// 不扩（另一会话键域无相邻段 → adjacent 恒空）；`adjacent_w` 缺省
    /// 0 = 不扩（零漂移）；邻段不占 top_k 名额（limit=1 仍随附）。
    #[tokio::test]
    async fn adjacent_segments_expand_within_same_session_only() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        ingest_one_segment(&lt, "o1", "s-w001", "讨论了蓝绿发布的前置检查清单").await;
        ingest_one_segment(&lt, "o1", "s-w002", "执行切换动作并观察流量").await;
        ingest_one_segment(&lt, "o1", "s-w003", "发布完成后回顾指标").await;
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        // 缺省 adjacent_w = 0：不扩（adjacent 恒空——零漂移）
        let off = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(off.len(), 1, "唯一命中 s-w002：{off:?}");
        assert!(
            off[0].adjacent.is_empty(),
            "adjacent_w 缺省 0 = 不扩：{off:?}"
        );
        lt.apply_search_tuning(SearchTuning {
            adjacent_w: 1,
            ..lt.search_tuning()
        });
        let hits = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        let h = hits
            .iter()
            .find(|h| h.session_id == "s-w002")
            .expect("s-w002 应命中");
        let adj: Vec<&str> = h.adjacent.iter().map(|a| a.session_id.as_str()).collect();
        assert_eq!(adj, &["s-w001", "s-w003"], "±1 邻段按 w 升序：{hits:?}");
        // 邻段形态：snippet 同口径 + score 恒 0（随附上下文不参与排序）
        let a1 = h
            .adjacent
            .iter()
            .find(|a| a.session_id == "s-w001")
            .unwrap();
        assert!(
            a1.snippet.contains("前置检查清单"),
            "邻段 snippet 取正文：{a1:?}"
        );
        assert_eq!(a1.score, 0.0, "邻段非检索命中：score 恒 0");
        // 邻段不占 top_k 名额：limit=1 时主段在场且邻段照常随附
        let solo = lt
            .transcript_search("执行切换", "o1", 1, None)
            .await
            .unwrap();
        assert_eq!(solo.len(), 1);
        assert_eq!(solo[0].session_id, "s-w002");
        let adj: Vec<&str> = solo[0]
            .adjacent
            .iter()
            .map(|a| a.session_id.as_str())
            .collect();
        assert_eq!(adj, &["s-w001", "s-w003"], "邻段随附不占 top_k 名额");
        // 跨会话不扩（入库后复核）：另一会话 t-w001 命中、adjacent 恒空
        ingest_one_segment(&lt, "o1", "t-w001", "另一会话也聊了执行切换的细节").await;
        let hits = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        let t = hits
            .iter()
            .find(|h| h.session_id == "t-w001")
            .expect("t-w001 应命中");
        assert!(t.adjacent.is_empty(), "跨会话不扩（键域隔离）：{hits:?}");
    }

    /// M91 T5：预算优先裁邻段——超预算先丢随附邻段保主段命中（与
    /// 「截断先丢原文块」同向）；预算余量内邻段按命中序/w 序入场，
    /// 尾部邻段先出局。
    #[tokio::test]
    async fn adjacent_segments_trimmed_before_hits_on_budget() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        ingest_one_segment(&lt, "o1", "s-w001", "讨论了蓝绿发布的前置检查清单").await; // 14 chars → 4 tok
        ingest_one_segment(&lt, "o1", "s-w002", "执行切换动作并观察流量").await; // 11 chars → 3 tok
        ingest_one_segment(&lt, "o1", "s-w003", "发布完成后回顾指标").await; // 9 chars → 3 tok
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        lt.apply_search_tuning(SearchTuning {
            adjacent_w: 1,
            ..lt.search_tuning()
        });
        // 预算 3 = 恰够主段 s-w002（3 tok）：主段在场、邻段全裁
        lt.apply_search_tuning(SearchTuning {
            transcript_budget_tokens: 3,
            ..lt.search_tuning()
        });
        let hits = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "主段命中保住：{hits:?}");
        assert_eq!(hits[0].session_id, "s-w002");
        assert!(hits[0].adjacent.is_empty(), "超预算先裁邻段：{hits:?}");
        // 预算 7 = 主段 3 + 余量 4：s-w001（4 tok）入场、s-w003（3 tok）
        // 超余量出局（尾部邻段先出局）
        lt.apply_search_tuning(SearchTuning {
            transcript_budget_tokens: 7,
            ..lt.search_tuning()
        });
        let hits = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        let adj: Vec<&str> = hits[0]
            .adjacent
            .iter()
            .map(|a| a.session_id.as_str())
            .collect();
        assert_eq!(adj, &["s-w001"], "余量内邻段按 w 序入场：{hits:?}");
        // 预算 10：两邻段齐
        lt.apply_search_tuning(SearchTuning {
            transcript_budget_tokens: 10,
            ..lt.search_tuning()
        });
        let hits = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        let adj: Vec<&str> = hits[0]
            .adjacent
            .iter()
            .map(|a| a.session_id.as_str())
            .collect();
        assert_eq!(adj, &["s-w001", "s-w003"], "预算内邻段齐全：{hits:?}");
    }

    /// M91 T5 fix-1（控制器裁定 R-M91-10）：跨 owner 同 session_id 碰撞下
    /// 邻段**只含本 owner 段**——两 owner 各落同名 key 段（同 machine，
    /// 碰撞形态；o2 无 w003 制造组形态不对称），各自主场检索断言
    /// adjacent 的正文归属（snippet 携 owner 标记——错误组即红）。
    /// 泄漏路径：碰撞时锚定若不限定主段 (owner, machine)，字典序首组的
    /// 他用户段会随附进 agent 上下文（M76 身份钳制底线）。
    #[tokio::test]
    async fn adjacent_segments_owner_scoped_under_session_id_collision() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for (owner, sid, content) in [
            ("o1", "dup-w001", "o1 讨论了前置检查清单"),
            ("o1", "dup-w002", "o1 执行切换动作并观察流量"),
            ("o1", "dup-w003", "o1 发布完成后回顾指标"),
            ("o2", "dup-w001", "o2 讨论了前置检查清单"),
            ("o2", "dup-w002", "o2 执行切换动作并观察流量"),
        ] {
            ingest_one_segment(&lt, owner, sid, content).await;
        }
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        lt.apply_search_tuning(SearchTuning {
            adjacent_w: 1,
            ..lt.search_tuning()
        });
        // o1 主场：命中 o1 的 dup-w002，邻段 = o1 组 w001/w003（o2 的
        // w001 同名在场——混入即泄漏）
        let hits = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "owner 隔离下唯一命中：{hits:?}");
        assert_eq!(hits[0].session_id, "dup-w002");
        assert!(hits[0].snippet.contains("o1 执行"), "主段归属 o1：{hits:?}");
        let adj: Vec<&str> = hits[0]
            .adjacent
            .iter()
            .map(|a| a.session_id.as_str())
            .collect();
        assert_eq!(adj, &["dup-w001", "dup-w003"], "o1 邻段窗口齐全：{hits:?}");
        for a in &hits[0].adjacent {
            assert!(a.snippet.starts_with("o1 "), "邻段只含本 owner 段：{a:?}");
        }
        // o2 主场：命中 o2 的 dup-w002，邻段只 o2 组 w001（o2 无 w003——
        // 若锚定漂到 o1 组则出现三条/o1 正文，双断言皆红）
        let hits = lt
            .transcript_search("执行切换", "o2", 5, None)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "owner 隔离下唯一命中：{hits:?}");
        let adj: Vec<&str> = hits[0]
            .adjacent
            .iter()
            .map(|a| a.session_id.as_str())
            .collect();
        assert_eq!(adj, &["dup-w001"], "o2 邻段窗口（无 w003）：{hits:?}");
        for a in &hits[0].adjacent {
            assert!(a.snippet.starts_with("o2 "), "邻段只含本 owner 段：{a:?}");
        }
    }

    /// M91 T4（控制器裁定：双改写调用收口）：双通道单次 LLM 改写——
    /// [`Lingtai::hybrid_search_outcome`] 产出的改写双产物喂
    /// `transcript_search` 的 `pre_rewrite` 时**不再二次调改写器**
    /// （wiremock `expect(1)` 锁死：两次 POST 即败），且共享产物驱动
    /// 段命中（段语料只含改写关键词、与原查询零词重叠——命中即证明
    /// transcript BM25 路吃到的是共享产物）。
    #[tokio::test]
    async fn transcript_search_consumes_shared_rewrite_single_llm_call() {
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};

        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        ingest_one_segment(&lt, "o1", "s-w001", "会话里详细聊了 keyword甲 的部署").await;
        // 改写 mock：恰允许一次调用（双通道共享；第二次即败）
        let server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"content": "keyword甲 keyword乙"}}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        // rewriter_for 在 mod tests（本模块不可达）——同款内联构造
        lt.set_query_rewriter(Some(
            ChatClient::new(&ChatCfg {
                base_url: server.uri(),
                model: "test-model".into(),
                api_key: None,
                enable_thinking: None,
            })
            .unwrap(),
        ));

        // memories 通道取数（无记忆语料——改写仍先行发生，产物照带外）
        let outcome = lt
            .hybrid_search_outcome("生产环境怎么配参数", &MemFilter::default(), None, 5)
            .await
            .unwrap();
        let pre: Option<crate::RewriteProduct> = outcome
            .rewritten_query
            .clone()
            .map(|kw| (kw, outcome.rewritten_time.clone()));
        assert!(pre.is_some(), "改写器在场：产物应在场（含回落形态）");

        // transcript 通道消费共享产物（不再调 LLM）且被产物驱动命中
        let hits = lt
            .transcript_search("生产环境怎么配参数", "o1", 5, pre.as_ref())
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "共享产物应驱动段命中：{hits:?}");
        assert_eq!(hits[0].session_id, "s-w001");
        // wiremock drop 时校验 expect(1)：任何第二次改写调用都会在此败
    }

    // ---- M91 T6（R-M91-4）：写路径索引联动——轮换旧行清理（控制器
    // 裁定 T1 审查 Important-1 收口） ----

    /// 直查底账段向量行数（M91 T6 残留探针——serve 测试 `count()` 同款
    /// 只读连接形态）。
    fn transcript_vec_rows(dir: &std::path::Path, id: &str) -> i64 {
        let conn = rusqlite::Connection::open_with_flags(
            dir.join("lingtai.db"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM transcript_vec WHERE transcript_id = ?1",
            rusqlite::params![id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// 任意输入恒应答同一条 2 维嵌入的假 embeddings 服务（段内容嵌入用——
    /// [`query_embedding_server`] 只应答特定查询，本测试家族需要任意
    /// content 可嵌才能让 capture 联动落向量行）。
    async fn any_embedding_server() -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, ResponseTemplate};
        let server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"index": 0, "embedding": [0.9, 0.1]}]
            })))
            .mount(&server)
            .await;
        server
    }

    /// 轮换旧行清理（控制器裁定扩展 1）：capture 路径索引联动——首写
    /// 入段索引 + 段向量行；同 (owner, machine, session_id) 再写（Rewrite）
    /// = DELETE+INSERT 新 ULID，旧行的 tantivy 段文档与 transcript_vec
    /// 向量行**零残留**（sqlite 向量无 FK 不自愈、文档进程内漂移重启才
    /// 收敛——孤儿残留会让旧行持续命中检索）；新行双在场；检索面命中集
    /// 不含旧 id、新词命中新行。
    #[tokio::test]
    async fn capture_rotation_deindexes_old_segment_vector_and_doc() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        let server = any_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let nt = |content: &str| NewTranscript {
            owner: "o1".into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: "s-w001".into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        };
        let up1 = lt
            .capture_transcript(&nt("蓝绿发布的第一版正文"))
            .await
            .unwrap();
        assert!(up1.replaced.is_none(), "首写无旧行");
        // 前置：capture 联动已把首写段送进索引与向量（生产路径本体）
        let hits = lt.search.transcript_index.search("蓝绿", "o1", 5).unwrap();
        assert_eq!(hits.len(), 1, "首写段应入段索引");
        assert_eq!(hits[0].0, up1.record.id);
        assert_eq!(
            transcript_vec_rows(dir.path(), &up1.record.id),
            1,
            "首写段应有向量行"
        );

        // 轮换（Rewrite）：旧行物理删除（DELETE+INSERT 新 ULID）
        let up2 = lt
            .capture_transcript(&nt("完全分叉的另一条回退分支"))
            .await
            .unwrap();
        let (old, kind) = up2.replaced.expect("轮换应携带旧行三态");
        assert_eq!(kind, crate::backend::ReplaceKind::Rewrite);

        // 旧 id 零残留（双面：段文档 + 段向量行）
        assert!(
            lt.search
                .transcript_index
                .search("蓝绿", "o1", 5)
                .unwrap()
                .is_empty(),
            "轮换后旧段文档须出索引"
        );
        assert_eq!(
            transcript_vec_rows(dir.path(), &old.id),
            0,
            "轮换后旧段向量行须删除"
        );
        // 新行双在场
        let hits = lt
            .search
            .transcript_index
            .search("回退分支", "o1", 5)
            .unwrap();
        assert_eq!(hits.len(), 1, "新段应入段索引");
        assert_eq!(hits[0].0, up2.record.id);
        assert_eq!(
            transcript_vec_rows(dir.path(), &up2.record.id),
            1,
            "新段应有向量行"
        );
        // 检索面：命中集不含旧 id（两路残留已由直查探针各自锁死——段索引
        // 空 + 向量行 0；此处整通道复核。常量嵌入 mock 下新段可经向量路
        // 命中任意查询，故断言锚「旧 id 不在命中集」而非空集）
        let hits = lt
            .transcript_search("蓝绿发布", "o1", 5, None)
            .await
            .unwrap();
        assert!(
            hits.iter().all(|h| h.id != old.id),
            "旧段不得再命中检索：{hits:?}"
        );
        let hits = lt
            .transcript_search("回退分支", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, up2.record.id);
    }

    /// 索引守卫的向量面（R-M91-3/7 写入收口在
    /// [`lingtai_memory::LedgerService::index_transcript`]）：
    /// untrusted 段与 docs 键域段（`-p` 分量）经 capture 落库但**向量行与
    /// 段文档双跳过**（隔离的是检索召回——段向量行同样会被
    /// `transcript_knn` 召回，不能只挡文档）。
    #[tokio::test]
    async fn capture_guarded_segments_skip_vector_and_doc() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        lt.apply_search_tuning(SearchTuning {
            transcript_enabled: true,
            ..lt.search_tuning()
        });
        let server = any_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        for (sid, untrusted) in [("s-untr", true), ("doc-p001", false)] {
            let up = lt
                .capture_transcript(&NewTranscript {
                    owner: "o1".into(),
                    machine: "mac1".into(),
                    project: "p".into(),
                    session_id: sid.into(),
                    agent: "claude-code".into(),
                    content: "守卫段的正文内容".into(),
                    untrusted,
                })
                .await
                .unwrap();
            assert_eq!(
                transcript_vec_rows(dir.path(), &up.record.id),
                0,
                "{sid}：守卫段不应落向量行"
            );
        }
        assert!(
            lt.search
                .transcript_index
                .search("守卫段", "o1", 5)
                .unwrap()
                .is_empty(),
            "守卫段不应入段索引"
        );
        // 行照常落库（隔离的是召回不是删除——读面照常）
        let rows = lt
            .store
            .unprocessed_transcripts(None, 10, true)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "行照常落底账");
    }

    /// RRF 融合常数 k 注入（M12，`[search] rrf_k` 贯通）：缺省 [`RRF_K`]=60，
    /// `set_rrf_k` 改写融合分值（语料 BM25 零命中 → a 路空，纯向量路
    /// rank1/rank2 → 1/(k+1) / 1/(k+2)，手算锚定）；0 钳 1（退化配置守卫）。
    #[tokio::test]
    async fn rrf_k_injection_changes_fused_scores() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let (a_id, b_id) = seed_semantic_neighbors(&lt).await;
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        let find = |hits: &Vec<crate::index::SearchHit>, id: &str| {
            hits.iter().find(|h| h.id == id).unwrap().score
        };
        approx_f32(find(&hits, &a_id), 1.0 / 61.0); // 缺省 k=60
        approx_f32(find(&hits, &b_id), 1.0 / 62.0);

        lt.apply_search_tuning(SearchTuning {
            rrf_k: 600,
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        approx_f32(find(&hits, &a_id), 1.0 / 601.0);
        approx_f32(find(&hits, &b_id), 1.0 / 602.0);

        lt.apply_search_tuning(SearchTuning {
            rrf_k: 1,
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        approx_f32(find(&hits, &a_id), 1.0 / 2.0);
        approx_f32(find(&hits, &b_id), 1.0 / 3.0);

        // 0 钳 1：与 k=1 等价（rank 从 1 起，k=0 虽无除零但属退化配置）
        lt.apply_search_tuning(SearchTuning {
            rrf_k: 0,
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        approx_f32(find(&hits, &a_id), 1.0 / 2.0);
        approx_f32(find(&hits, &b_id), 1.0 / 3.0);
    }

    /// RRF 两路权重槽位缺省一致性（M27 W2，`[search] bm25/vec_road_weight`
    /// 贯通）：缺省槽位 (1.0, 1.0) 下 hybrid 两路融合输出与显式
    /// `set_road_weights(1.0, 1.0)` 后逐位一致（id 序 + 分数，铁则：
    /// 缺省 = 等权 RRF 现状零漂移）。双路均在场：BM25 路 C（查询词
    /// 命中，与 A/B 零词重叠——见 hybrid_finds_semantic_neighbor_-
    /// without_bm25_overlap 前置）+ 向量路 A/B（wiremock 假查询嵌入），
    /// 融合含同分平手（C/A 各 1/61）——序与分对权重实现漂移均敏感。
    #[tokio::test]
    async fn road_weights_default_fuse_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let (a_id, b_id) = seed_semantic_neighbors(&lt).await;
        let c = lt
            .add(sem(None, "连接经常耗尽要查监控", "personal:hjx"))
            .await
            .unwrap();
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let snapshot = |hits: &Vec<crate::index::SearchHit>| {
            hits.iter()
                .map(|h| (h.id.clone(), h.score))
                .collect::<Vec<_>>()
        };
        let before = snapshot(
            &lt.hybrid_search(QUERY, &MemFilter::default(), 10)
                .await
                .unwrap(),
        );
        // 前置：双路均在场（BM25 路 C、向量路 A/B——缺任一路则本测退化为
        // 单路序，失去对两路权重实现的区分力）
        assert!(
            before.iter().any(|(id, _)| *id == c.id),
            "BM25 路 C 应在场：{before:?}"
        );
        assert!(
            before.iter().any(|(id, _)| *id == a_id),
            "向量路 A 应在场：{before:?}"
        );
        assert!(
            before.iter().any(|(id, _)| *id == b_id),
            "向量路 B 应在场（rank2 = 1/62）：{before:?}"
        );

        // 显式注入缺省值 → 融合输出逐位一致（id 序 + 分数）
        lt.apply_search_tuning(SearchTuning {
            road_weights: (1.0, 1.0),
            ..lt.search_tuning()
        });
        let after = snapshot(
            &lt.hybrid_search(QUERY, &MemFilter::default(), 10)
                .await
                .unwrap(),
        );
        assert_eq!(
            before, after,
            "缺省槽位与显式 (1.0, 1.0) 必须逐位一致（零漂移铁则）"
        );
    }

    // ---- M27：W6/W3/W1 检索校准三键 ----

    /// rerank 文本 `meta=false` 恒等 [`Lingtai::embed_text`]（有/无 title
    /// 两形态逐字节——W6 缺省零漂移锁；M35 起第三参事件日期在 meta=false
    /// 下不参与）。
    #[test]
    fn rerank_text_plain_is_embed_text() {
        let mem = |title: Option<&str>| Memory {
            id: "m-plain".into(),
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: title.map(str::to_string),
            body: "统一使用 pnpm 安装依赖".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec!["fe".into()],
            sources: vec![],
            created_at: "2026-11-21T08:00:00Z".into(),
            modified_at: "2026-11-21T08:00:00Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        for m in [mem(Some("构建约定")), mem(None)] {
            assert_eq!(
                SearchEngine::rerank_text(&m, false, Some("2026-03-15")),
                Lingtai::embed_text(&m),
                "meta=false 必须逐字节恒等 embed_text（{:.12}… 形态）",
                m.title.as_deref().unwrap_or("<无标题>")
            );
        }
    }

    /// rerank 文本 `meta=true`（M35 事件时间口径）：事件日期 Some → 追加
    /// `\n[YYYY-MM-DD] tags: a,b`（日期**只**来自 transcript `at` 回溯——
    /// created_at 行时间不参与）；事件日期 None → **无日期段**（整行不
    /// 追加，tags 也不挂——回溯失败不回落行时间字段，语义诚实：M33
    /// temporal 实验判负根因即两层时间错位）。
    #[test]
    fn rerank_text_meta_appends_event_date_and_tags() {
        let mem = |tags: Vec<&str>, created_at: &str| Memory {
            id: "m-meta".into(),
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("T".into()),
            body: "B".into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: tags.into_iter().map(str::to_string).collect(),
            sources: vec![],
            created_at: created_at.into(),
            modified_at: created_at.into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        assert_eq!(
            SearchEngine::rerank_text(
                &mem(vec!["a", "b"], "2026-11-21T08:00:00Z"),
                true,
                Some("2026-03-15")
            ),
            "T\n\nB\n[2026-03-15] tags: a,b",
            "日期段 = 事件日期（transcript at），非 created_at"
        );
        // tags 空：止于 `]`，无 " tags:" 尾巴
        assert_eq!(
            SearchEngine::rerank_text(
                &mem(vec![], "2026-11-21T08:00:00Z"),
                true,
                Some("2026-03-15")
            ),
            "T\n\nB\n[2026-03-15]"
        );
        // 事件日期 None：无日期段——created_at（2026-11-21）不得回落顶替
        //（M35 行为变化锁：现状 M27 是 created_at 恒在前缀）
        assert_eq!(
            SearchEngine::rerank_text(&mem(vec!["a"], "2026-11-21T08:00:00Z"), true, None),
            "T\n\nB",
            "无事件日期 = 无日期段，不回落行时间"
        );
    }

    /// rerank 精排文本上下文开关贯通（M27 W6，[`Lingtai::set_rerank_meta`]；
    /// M35 Task 1 事件时间口径更新）：缺省 false = 精排请求 texts 为嵌入
    /// 文本形态（无 `\n[` 上下文行——缺省零漂移锁）；true 后每条 text 追加
    /// `\n[YYYY-MM-DD] tags: …`——日期取记忆 `lt:t:` 指针回溯的 transcript
    /// `at`（mock 数据补 transcript 行使回溯可达），与
    /// [`Lingtai::rerank_text`] 产出逐字节一致。
    #[tokio::test]
    async fn rerank_meta_sends_context() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // (记忆, 回溯可得的事件日期面) 成对收集——精确断言用
        let mut mems: Vec<Memory> = Vec::with_capacity(3);
        let mut event_dates: Vec<String> = Vec::with_capacity(3);
        for i in 0..3 {
            // M35：语料带 lt:t: 指针 + transcript 行在库（回溯可达）
            let row = lt
                .store
                .upsert_transcript_tristate_timed(
                    &NewTranscript {
                        owner: "hjx".into(),
                        machine: "mac-1".into(),
                        project: "p".into(),
                        session_id: format!("s-{i}"),
                        agent: "claude-code".into(),
                        content: format!("会话原文 {i}"),
                        untrusted: false,
                    },
                    None,
                )
                .await
                .unwrap()
                .record;
            let pointer = format!(
                "lt:t:mac-1:s-{i}:{}",
                crate::tpointer::content_hash16(&row.content)
            );
            event_dates.push(
                crate::tpointer::rfc3339_date_face(&row.at)
                    .unwrap()
                    .to_string(),
            );
            let mut m = sem(
                Some(&format!("精排上下文语料{i}")),
                &format!("rerank 上下文正文编号 {i}，内容互异"),
                "personal:hjx",
            );
            m.sources = vec![pointer];
            mems.push(lt.add(m).await.unwrap());
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 0, "score": 0.0}
            ])))
            .expect(2)
            .mount(&server)
            .await;
        lt.set_reranker(Some(
            Reranker::new(&RerankerCfg {
                base_url: server.uri(),
                ..Default::default()
            })
            .unwrap(),
        ));

        // 第一次：缺省 false（嵌入文本形态）；第二次：true（追加上下文）
        let _ = lt
            .hybrid_search("rerank", &MemFilter::default(), 10)
            .await
            .unwrap();
        lt.apply_search_tuning(SearchTuning {
            rerank_meta: true,
            ..lt.search_tuning()
        });
        let _ = lt
            .hybrid_search("rerank", &MemFilter::default(), 10)
            .await
            .unwrap();

        let reqs = server.received_requests().await.unwrap();
        let rr: Vec<&wiremock::Request> = reqs
            .iter()
            .filter(|r| r.url.path().ends_with("/rerank"))
            .collect();
        assert_eq!(rr.len(), 2, "两次检索各恰一次精排调用");
        let texts_of = |i: usize| -> Vec<String> {
            rr[i].body_json::<serde_json::Value>().unwrap()["texts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        // 缺省 false：无 "\n[" 上下文行，逐条等于 embed_text 产出
        let plain = texts_of(0);
        assert!(
            !plain.iter().any(|t| t.contains("\n[")),
            "缺省精排文本不得带上下文行：{plain:?}"
        );
        for t in &plain {
            assert!(
                mems.iter().any(|m| &Lingtai::embed_text(m) == t),
                "缺省精排文本应逐字节等于 embed_text：{t}"
            );
        }
        // true：每条含 "[2026-" 日期前缀（transcript at 的日期面），逐条等于
        // rerank_text(m, true, Some(事件日期面)) 产出
        let meta = texts_of(1);
        assert_eq!(meta.len(), mems.len(), "精排窗含全部语料：{meta:?}");
        assert!(
            meta.iter().all(|t| t.contains("[2026-")),
            "meta 精排文本应含事件日期前缀：{meta:?}"
        );
        for t in &meta {
            assert!(
                mems.iter()
                    .zip(&event_dates)
                    .any(|(m, d)| &SearchEngine::rerank_text(m, true, Some(d)) == t),
                "meta 精排文本应逐字节等于 rerank_text(m, true, Some(at 日期面))：{t}"
            );
        }
    }

    // ---- M35 Task 1：rerank 精排日期源事件时间化（回溯三态） ----

    /// M35 Task 1 测试基建：嵌入/精排全套 mock 的 Lingtai（rerank_meta
    /// 已开）+ 单条语料（sources/scope 由调用方给）。返回 (lt, 语料行,
    /// mock server)——各测从 server 回读 /rerank 请求 texts 断言。
    async fn rerank_scaffold(
        sources: Vec<String>,
        scope: &str,
    ) -> (Lingtai, Memory, MockServer, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut m = sem(Some("m35 语料"), "m35 rerank 事件时间正文", scope);
        m.sources = sources;
        let mem = lt.add(m).await.unwrap();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 0, "score": 0.0}
            ])))
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        lt.set_reranker(Some(
            Reranker::new(&RerankerCfg {
                base_url: server.uri(),
                ..Default::default()
            })
            .unwrap(),
        ));
        lt.apply_search_tuning(SearchTuning {
            rerank_meta: true,
            ..lt.search_tuning()
        });
        (lt, mem, server, dir)
    }

    /// scaffold 检索后的 /rerank 请求 texts。
    async fn rerank_texts_of(server: &MockServer) -> Vec<String> {
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.url.path().ends_with("/rerank"))
            .flat_map(|r| {
                r.body_json::<serde_json::Value>().unwrap()["texts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// 测①（M35 回溯成功 → 事件时间）：语料带新格式 `lt:t:` 指针、库内有
    /// 对应 transcript 行 → 精排文本日期段 = 该行 `at` 的日期面（逐字节
    /// 等于 rerank_text(m, true, Some(at 面))——非记忆行时间字段）。
    #[tokio::test]
    async fn rerank_meta_traces_event_date_from_transcript() {
        let content = "m35 会话原文：统一用 pnpm。";
        let pointer = format!(
            "lt:t:mac-1:s-1:{}",
            crate::tpointer::content_hash16(content)
        );
        let (lt, mem, server, _dir) = rerank_scaffold(vec![pointer], "personal:hjx").await;
        let row = lt
            .store
            .upsert_transcript_tristate_timed(
                &NewTranscript {
                    owner: "hjx".into(),
                    machine: "mac-1".into(),
                    project: "p".into(),
                    session_id: "s-1".into(),
                    agent: "claude-code".into(),
                    content: content.into(),
                    untrusted: false,
                },
                None,
            )
            .await
            .unwrap()
            .record;
        let at_face = crate::tpointer::rfc3339_date_face(&row.at)
            .unwrap()
            .to_string();
        let _ = lt
            .hybrid_search("m35 rerank", &MemFilter::default(), 10)
            .await
            .unwrap();
        let texts = rerank_texts_of(&server).await;
        assert_eq!(texts.len(), 1, "精排恰一次调用一条文本：{texts:?}");
        assert_eq!(
            texts[0],
            SearchEngine::rerank_text(&mem, true, Some(&at_face)),
            "日期段 = transcript at 的日期面（事件时间）"
        );
        assert!(texts[0].contains(&format!("\n[{at_face}]")), "{}", texts[0]);
    }

    /// 测②（M35 无指针 → 无日期段）：sources 无 `lt:t:` 指针（另有
    /// `lt:file:`）→ 精排文本 = 嵌入文本形态（无 `\n[` 日期段，tags 也不
    /// 挂——不回落行时间字段；M27 现状是 created_at 恒在前缀，行为变化锁）。
    #[tokio::test]
    async fn rerank_meta_without_pointer_omits_date_segment() {
        let (lt, mem, server, _dir) =
            rerank_scaffold(vec!["lt:file:x.md".into()], "personal:hjx").await;
        let _ = lt
            .hybrid_search("m35 rerank", &MemFilter::default(), 10)
            .await
            .unwrap();
        let texts = rerank_texts_of(&server).await;
        assert_eq!(texts.len(), 1);
        assert_eq!(
            texts[0],
            Lingtai::embed_text(&mem),
            "无指针 = 无日期段 = 纯嵌入文本形态"
        );
    }

    /// 测③（M35 回溯 missing → 无日期段）：指针指向不存在的会话（库内
    /// 无行）→ 无日期段（不猜日期、不回落行时间）。team scope（owner
    /// 反解失败）同形——scope 无 personal 前缀即无 owner 可定位会话行，
    /// R-M31-5 递延口径在检索面的等价物。
    #[tokio::test]
    async fn rerank_meta_missing_pointer_omits_date_segment() {
        // missing：会话无行
        let pointer = format!(
            "lt:t:mac-1:s-none:{}",
            crate::tpointer::content_hash16("任意")
        );
        let (lt, mem, server, _dir) = rerank_scaffold(vec![pointer], "personal:hjx").await;
        let _ = lt
            .hybrid_search("m35 rerank", &MemFilter::default(), 10)
            .await
            .unwrap();
        let texts = rerank_texts_of(&server).await;
        assert_eq!(texts.len(), 1);
        assert_eq!(
            texts[0],
            Lingtai::embed_text(&mem),
            "missing 指针 = 无日期段"
        );
    }

    /// 改写双路分派贯通（M27 W3，[`Lingtai::set_rewrite_both`]）：chat
    /// 改写 mock 恒回固定产物 R；缺省 both=false 时查询嵌入入参 = 原查询
    /// （M17「向量路不吃改写产物」现状零漂移锁）；both=true 后入参 = R。
    #[tokio::test]
    async fn rewrite_both_feeds_rewriter_output_to_embed() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        lt.add(sem(
            Some("部署笔记"),
            "部署需要 keyword甲 与 keyword乙 两项前置工作",
            "personal:hjx",
        ))
        .await
        .unwrap();
        let server = MockServer::start().await;
        // chat 改写：恒回固定产物 R
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"content": "keyword甲 keyword乙"}}]
            })))
            .mount(&server)
            .await;
        // 查询嵌入：任意入参应答（入参形态由 received_requests 断言）
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
            )
            .mount(&server)
            .await;
        lt.set_query_rewriter(Some(
            ChatClient::new(&ChatCfg {
                base_url: server.uri(),
                model: "test-model".into(),
                api_key: None,
                enable_thinking: None,
            })
            .unwrap(),
        ));
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let q = "生产环境怎么配参数";
        let _ = lt.hybrid_search(q, &MemFilter::default(), 5).await.unwrap();
        lt.apply_search_tuning(SearchTuning {
            rewrite_both: true,
            ..lt.search_tuning()
        });
        let _ = lt.hybrid_search(q, &MemFilter::default(), 5).await.unwrap();

        let reqs = server.received_requests().await.unwrap();
        let embeds: Vec<&wiremock::Request> = reqs
            .iter()
            .filter(|r| r.url.path().ends_with("/embeddings"))
            .collect();
        assert_eq!(embeds.len(), 2, "两次检索各恰一次查询嵌入");
        let input_of = |i: usize| -> String {
            embeds[i].body_json::<serde_json::Value>().unwrap()["input"][0]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(
            input_of(0),
            q,
            "缺省 both=false：向量路吃原查询（M17 现状零漂移锁）"
        );
        assert_eq!(
            input_of(1),
            "keyword甲 keyword乙",
            "both=true：向量路嵌入输入改吃改写产物 R"
        );
        // 改写恰两次（一次改写两处 BM25 执行共用——与 M17 口径一致）
        let chats = reqs
            .iter()
            .filter(|r| r.url.path().ends_with("/chat/completions"))
            .count();
        assert_eq!(chats, 2);
    }

    /// 召回窗槽位贯通（M27 W1，[`Lingtai::set_hybrid_recall`]）：
    /// - 融合路无过滤：两路 over-fetch 条数直读槽位——45 条 BM25 命中
    ///   语料 + 向量路空（库内无向量）、超大 limit 下返回条数即窗（沿
    ///   BM25_WEIGHT_WINDOW_CAP 既有测试形态）：缺省 30 与改前逐位一致
    ///   （零漂移锁）；set 40 → 40；0 钳 1。
    /// - 融合路过滤在场：窗 = `min(CAP, max(槽位, 3×limit))`——knn 下推
    ///   的 k 即窗宽（TouchFail 记录面；空库零命中不碍断言）：缺省
    ///   `min(200, max(30, 3×10)) = 30`；set 40 → `min(200, max(40, 30))
    ///   = 40`；set 250 → CAP=200 钳制保留。
    /// - 纯 BM25 降级路：候选窗 `min(CAP, max(limit, 槽位))` 同读槽位
    ///   ——窗只放大候选面，加权（reweight）才能把窗外条目推入截断内：
    ///   两词条语料（40 条双命中 + 1 条单命中高置信），单命中条 BM25
    ///   严格居尾（少一词条的正贡献）；limit=40 时缺省窗 max(40,30)=40
    ///   恰把它关在窗外（与改前逐位一致），set 41 后入窗经 confidence
    ///   加权上位浮现。
    #[tokio::test]
    async fn hybrid_recall_slot_widens_window() {
        // 融合路（embedder 在场，无过滤）：recall = 槽位
        {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
            for i in 0..45u32 {
                lt.add(sem(
                    None,
                    &format!("窗位语料编号{i:03}，内容互异"),
                    "personal:hjx",
                ))
                .await
                .unwrap();
            }
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
                )
                .mount(&server)
                .await;
            lt.set_embedder(Some(embedder_for(&server.uri())));

            let hits = lt
                .hybrid_search("窗位", &MemFilter::default(), 100)
                .await
                .unwrap();
            assert_eq!(hits.len(), 30, "缺省槽位 30：与改前逐位一致（零漂移锁）");
            lt.apply_search_tuning(SearchTuning {
                hybrid_recall: 40,
                ..lt.search_tuning()
            });
            let hits = lt
                .hybrid_search("窗位", &MemFilter::default(), 100)
                .await
                .unwrap();
            assert_eq!(hits.len(), 40, "槽位 40：BM25 路 over-fetch 随槽位扩窗");
            lt.apply_search_tuning(SearchTuning {
                hybrid_recall: 0,
                ..lt.search_tuning()
            });
            let hits = lt
                .hybrid_search("窗位", &MemFilter::default(), 100)
                .await
                .unwrap();
            assert_eq!(hits.len(), 1, "0 钳 1（退化配置守卫）");
        }
        // 融合路（过滤在场）：窗 = min(CAP, max(槽位, 3×limit))，knn 的
        // k 即窗宽（TouchFail 的 knn_ranged 记录面）
        {
            let dir = tempfile::tempdir().unwrap();
            let inner =
                crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2)
                    .unwrap();
            let inject = std::sync::Arc::new(TouchFail {
                inner: std::sync::Arc::new(inner),
                fail_list: std::sync::atomic::AtomicBool::new(false),
                knn_ks: Default::default(),
                fail_aliases: std::sync::atomic::AtomicBool::new(false),
            });
            let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
                .await
                .unwrap();
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.15]}]})),
                )
                .mount(&server)
                .await;
            lt.set_embedder(Some(embedder_for(&server.uri())));
            let view = crate::backend::ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());

            let _ = lt
                .hybrid_search_visible("窗位", &MemFilter::default(), &view, 10)
                .await
                .unwrap();
            assert_eq!(
                inject.knn_ks.lock().unwrap().last(),
                Some(&30),
                "缺省窗 min(200, max(30, 3×10)) = 30：与改前逐位一致"
            );
            lt.apply_search_tuning(SearchTuning {
                hybrid_recall: 40,
                ..lt.search_tuning()
            });
            let _ = lt
                .hybrid_search_visible("窗位", &MemFilter::default(), &view, 10)
                .await
                .unwrap();
            assert_eq!(
                inject.knn_ks.lock().unwrap().last(),
                Some(&40),
                "槽位 40：窗 min(200, max(40, 3×10)) = 40"
            );
            lt.apply_search_tuning(SearchTuning {
                hybrid_recall: 250,
                ..lt.search_tuning()
            });
            let _ = lt
                .hybrid_search_visible("窗位", &MemFilter::default(), &view, 10)
                .await
                .unwrap();
            assert_eq!(
                inject.knn_ks.lock().unwrap().last(),
                Some(&crate::BM25_WEIGHT_WINDOW_CAP),
                "CAP = 200 钳制保留（防无界召回）"
            );
        }
        // 纯 BM25 降级路（embedder None）：窗 = min(CAP, max(limit, 槽位))，
        // 窗外条目经加权上位 = 窗宽的可观察面
        {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open(dir.path()).unwrap();
            // 40 条双词条命中（连接 + 耗尽，confidence 0）+ 1 条单词条命中
            // （只含连接，confidence 1.0）——单词条条 BM25 分严格居尾
            // （少「耗尽」一词的正贡献）
            for i in 0..40u32 {
                let mut m = sem(
                    None,
                    &format!("连接 耗尽 编号{i:02}语料互异"),
                    "personal:hjx",
                );
                m.confidence = 0.0;
                lt.add(m).await.unwrap();
            }
            let mut target = sem(None, "连接 备注长尾文字若干占位", "personal:hjx");
            target.confidence = 1.0;
            let target = lt.add(target).await.unwrap();
            lt.apply_search_tuning(SearchTuning {
                search_weights: crate::vector::SearchWeights {
                    recency_weight: 0.0,
                    confidence_weight: 10.0,
                    recency_tau_days: 30.0,
                },
                ..lt.search_tuning()
            });

            let hits = lt
                .hybrid_search("连接 耗尽", &MemFilter::default(), 40)
                .await
                .unwrap();
            assert_eq!(hits.len(), 40, "缺省窗 max(40, 30) = 40：与改前逐位一致");
            assert!(
                !hits.iter().any(|h| h.id == target.id),
                "缺省窗 40 恰把 BM25 第 41 名（单词条高置信）关在窗外（零漂移锁）"
            );
            lt.apply_search_tuning(SearchTuning {
                hybrid_recall: 41,
                ..lt.search_tuning()
            });
            let hits = lt
                .hybrid_search("连接 耗尽", &MemFilter::default(), 40)
                .await
                .unwrap();
            assert_eq!(hits.len(), 40);
            assert!(
                hits.iter().any(|h| h.id == target.id),
                "槽位 41：窗 max(40, 41) = 41 入窗，confidence 加权上位浮现"
            );
        }
    }

    #[tokio::test]
    async fn embedder_none_hybrid_equals_bm25() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let a = lt
            .add(sem(
                Some("包管理"),
                "统一使用 pnpm 安装依赖，禁止混用 npm",
                "personal:hjx",
            ))
            .await
            .unwrap();
        let b = lt
            .add(sem(
                Some("包管理乙"),
                "统一使用 pnpm 执行脚本，禁止混用 yarn",
                "team:eng",
            ))
            .await
            .unwrap();
        let _ = b;

        let sync = lt.search("pnpm 依赖", &MemFilter::default(), 10).unwrap();
        assert!(sync.iter().any(|h| h.id == a.id));
        let hybrid = lt
            .hybrid_search("pnpm 依赖", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            sync.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            hybrid.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            "embedder None → hybrid 等价纯 BM25"
        );
    }

    #[tokio::test]
    async fn query_embed_failure_degrades_to_pure_bm25() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let a = lt
            .add(sem(
                None,
                "统一使用 pgbouncer 缓解连接耗尽的问题",
                "personal:hjx",
            ))
            .await
            .unwrap();
        lt.store.upsert_vector(&a.id, 2, &[0.9, 0.1]).await.unwrap();

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.id == a.id),
            "查询嵌入失败 → warn 降级为纯 BM25，命中不丢：{hits:?}"
        );
    }

    #[tokio::test]
    async fn vector_path_respects_mem_filter() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let (a_id, _b_id) = seed_semantic_neighbors(&lt).await;
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // scope 过滤：A 在 personal:hjx，filter scope=team:eng → 向量路不得浮现 A
        let f = MemFilter {
            scope: Some(vec!["team:eng".into()]),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
        assert!(
            !hits.iter().any(|h| h.id == a_id),
            "向量路须遵守 scope 过滤"
        );

        // type 过滤：A 是 semantic，filter type=episodic → 不浮现
        let f = MemFilter {
            type_: Some(vec![MemoryType::Episodic]),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
        assert!(!hits.iter().any(|h| h.id == a_id), "向量路须遵守 type 过滤");

        // conflict 状态：A 置 conflict 后对任何查询不可见（向量路同样遵守）
        lt.set_status(&a_id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
            .await
            .unwrap();
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(
            !hits.iter().any(|h| h.id == a_id),
            "conflict 不得经向量路浮现"
        );
    }

    /// R-M4-1（hybrid 层验收，sqlite 后端）：被过滤项占满向量路 top-30
    /// 窗口时，窗口外的合格项仍须经向量路召回。35 条 scope=team:eng 的
    /// 近邻填充项 + 1 条 scope=personal:hjx 的远邻合格项（查询向量贴近
    /// 填充、远离合格）；MemFilter scope=personal:hjx 下 BM25 路零命中
    /// （填充项被 scope 过滤、合格项与查询零词重叠）→ 命中只能来自
    /// 向量路的 pre-filter 召回（knn 过滤后取 top-30，而非过滤前）。
    #[tokio::test]
    async fn hybrid_vector_path_recalls_beyond_filtered_top30() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        for i in 0..35 {
            let m = lt
                .add(sem(
                    None,
                    &format!("前端构建填充正文编号 {i:02}，内容互不相同"),
                    "team:eng",
                ))
                .await
                .unwrap();
            lt.store
                .upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
                .await
                .unwrap();
        }
        let qualified = lt.add(sem(None, A_BODY, "personal:hjx")).await.unwrap();
        lt.store
            .upsert_vector(&qualified.id, 2, &[0.1, 0.99])
            .await
            .unwrap();

        let f = MemFilter {
            scope: Some(vec!["personal:hjx".into()]),
            ..MemFilter::default()
        };
        // 前置：BM25 路（scope 过滤后）对查询零命中——命中只能来自向量路
        assert!(
            lt.search(QUERY, &f, 10).unwrap().is_empty(),
            "前置失败：BM25 路应零命中（语料需换词）"
        );
        let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
        assert!(
            hits.iter().any(|h| h.id == qualified.id),
            "过滤项占满 top-30 窗口时窗口外合格项必须召回（R-M4-1）：{hits:?}"
        );
    }

    #[tokio::test]
    async fn rerank_top_window_configurable() {
        // [search] rerank_top（M26+）：缺省 20 = 现状；扩窗后送精排的
        // 条数随窗口走（mock 请求 texts 长度断言），窗外条目仍融合序
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        for i in 0..22 {
            let m = lt
                .add(sem(None, &format!("窗口语料条目 {i} 各异"), "personal:hjx"))
                .await
                .unwrap();
            lt.store
                .upsert_vector(&m.id, 2, &[0.9 - (i % 5) as f32 * 0.1, 0.1])
                .await
                .unwrap();
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        // 缺省窗 20：mock 按实际到达条数回序（score 全 0 = 融合序保持，
        // 请求体长度即断言面——wiremock body_partial_json 不便数组长，
        // 改用回调式响应按请求回填 + 长度断言走期望计数）
        let hit20 = Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 0, "score": 0.0}
            ])))
            .expect(1)
            .mount_as_scoped(&server)
            .await;
        lt.set_reranker(Some(
            Reranker::new(&RerankerCfg {
                base_url: server.uri(),
                ..Default::default()
            })
            .unwrap(),
        ));
        let _ = lt
            .hybrid_search("窗口", &MemFilter::default(), 22)
            .await
            .unwrap();
        drop(hit20);
        // mock 请求体里 texts 数量：经 server 收到的请求核对
        let reqs: Vec<_> = server.received_requests().await.unwrap();
        let rr: Vec<&wiremock::Request> = reqs
            .iter()
            .filter(|r| r.url.path().ends_with("/rerank"))
            .collect();
        assert_eq!(rr.len(), 1);
        let texts = rr[0].body_json::<serde_json::Value>().unwrap()["texts"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(texts, 20, "缺省精排窗 = 20");
        // 扩窗 22：再跑一次，请求 texts = 22
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 0, "score": 0.0}
            ])))
            .expect(1)
            .mount(&server)
            .await;
        lt.apply_search_tuning(SearchTuning {
            rerank_top: 22,
            ..lt.search_tuning()
        });
        let _ = lt
            .hybrid_search("窗口", &MemFilter::default(), 22)
            .await
            .unwrap();
        let reqs2: Vec<_> = server.received_requests().await.unwrap();
        let rr2: Vec<&wiremock::Request> = reqs2
            .iter()
            .filter(|r| r.url.path().ends_with("/rerank"))
            .collect();
        assert_eq!(rr2.len(), 2);
        let texts2 = rr2[1].body_json::<serde_json::Value>().unwrap()["texts"]
            .as_array()
            .unwrap()
            .len();
        assert_eq!(texts2, 22, "扩窗后精排窗随 rerank_top");
    }

    #[tokio::test]
    async fn rerank_rewrites_fused_order_and_failure_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // 3 条 BM25 均命中「rerank」的记忆 + 各自向量（两路均有候选）
        let mut mems: Vec<Memory> = Vec::with_capacity(3);
        for i in 0..3 {
            mems.push(
                lt.add(sem(
                    Some(&format!("排序标题{i}")),
                    &format!("rerank 关键词正文编号 {i}，内容各不相同"),
                    "personal:hjx",
                ))
                .await
                .unwrap(),
            );
        }
        for (i, m) in mems.iter().enumerate() {
            lt.store
                .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.1, 0.1])
                .await
                .unwrap();
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 先取无 reranker 的融合序（顺序的期望基准）
        let order0: Vec<String> = lt
            .hybrid_search("rerank", &MemFilter::default(), 10)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(order0.len(), 3);

        // rerank mock：请求体 = {query, texts=[order0 的 title\n\nbody 顺序]}，反序返回
        let mut texts0: Vec<String> = Vec::with_capacity(order0.len());
        for id in &order0 {
            let m = lt.get(id).await.unwrap().unwrap();
            texts0.push(match &m.title {
                Some(t) => format!("{t}\n\n{}", m.body),
                None => m.body,
            });
        }
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .and(body_json(json!({"query": "rerank", "texts": texts0})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 2, "score": 0.9},
                {"index": 1, "score": 0.5},
                {"index": 0, "score": 0.1},
            ])))
            .expect(1)
            .mount(&server)
            .await;
        lt.set_reranker(Some(
            Reranker::new(&RerankerCfg {
                base_url: server.uri(),
                ..Default::default()
            })
            .unwrap(),
        ));

        let hits = lt
            .hybrid_search("rerank", &MemFilter::default(), 10)
            .await
            .unwrap();
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![order0[2].as_str(), order0[1].as_str(), order0[0].as_str()],
            "reranker 应把融合序改写为精排序"
        );

        // rerank 500 → warn，融合序保持
        let server2 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(500).set_body_string("rerank boom"))
            .mount(&server2)
            .await;
        lt.set_reranker(Some(
            Reranker::new(&RerankerCfg {
                base_url: server2.uri(),
                ..Default::default()
            })
            .unwrap(),
        ));
        let hits = lt
            .hybrid_search("rerank", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            order0,
            "rerank 失败 → 融合序保持"
        );
    }

    #[tokio::test]
    async fn embed_memory_upserts_text_shape_and_degrades() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 3).unwrap();
        let m = lt
            .add(sem(
                Some("嵌入标题"),
                "嵌入正文内容至少十个字符",
                "personal:hjx",
            ))
            .await
            .unwrap();

        // embedder None → Ok 空转，无向量行
        lt.embed_memory(&m.id).await.unwrap();
        assert!(lt.store.get_all_vectors().await.unwrap().is_empty());

        // 正常：请求体 = title + "\n\n" + body；向量行按返回维度落库
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .and(body_json(json!({
                "model": "test-embed-model",
                "input": ["嵌入标题\n\n嵌入正文内容至少十个字符"],
            })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.1, 0.2, 0.3]}]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        lt.embed_memory(&m.id).await.unwrap();
        let all = lt.store.get_all_vectors().await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].0, m.id);
        assert_eq!(all[0].1, 3);
        assert_eq!(all[0].2, vec![0.1, 0.2, 0.3]);
        server.verify().await;

        // LLM 失败 → Err（调用方 warn，不阻断主路径）
        let server500 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server500)
            .await;
        lt.set_embedder(Some(embedder_for(&server500.uri())));
        assert!(lt.embed_memory(&m.id).await.is_err());

        // 不存在的 id → Err
        assert!(lt.embed_memory("01NOPE").await.is_err());
    }

    #[tokio::test]
    async fn backfill_embeds_missing_in_batches_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        for i in 0..3 {
            lt.add(sem(
                Some(&format!("回填标题{i}")),
                &format!("回填正文内容编号 {i}，各不相同"),
                "personal:hjx",
            ))
            .await
            .unwrap();
        }

        // 无 embedder → 0/0 空转（能力关闭不报错）
        let rep = lt.backfill_embeddings(32).await.unwrap();
        assert_eq!(
            rep,
            BackfillReport {
                embedded: 0,
                errors: 0
            }
        );

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.1, 0.2]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let rep = lt.backfill_embeddings(2).await.unwrap(); // batch=2 → 分两批
        assert_eq!(rep.embedded, 3);
        assert_eq!(rep.errors, 0);
        assert_eq!(lt.store.get_all_vectors().await.unwrap().len(), 3);

        // 幂等：再跑 → embedded=0
        let rep2 = lt.backfill_embeddings(32).await.unwrap();
        assert_eq!(rep2.embedded, 0);
        assert_eq!(rep2.errors, 0);
    }

    #[tokio::test]
    async fn rerank_duplicate_indices_deduped_no_repeated_hits() {
        // T9-M1：rerank 服务端畸形返回重复 index（如 [(0,0.9),(0,0.5),(1,0.3)]）
        // → reordered 收同一 id 两次，补尾循环只补缺失不去重 → 结果重复 +
        // truncate 后净丢尾部候选。修复后：同一 index 只收一次，候选全保留。
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut mems: Vec<Memory> = Vec::with_capacity(3);
        for i in 0..3 {
            mems.push(
                lt.add(sem(
                    Some(&format!("去重标题{i}")),
                    &format!("rerank 关键词去重正文编号 {i}，内容互不相同"),
                    "personal:hjx",
                ))
                .await
                .unwrap(),
            );
        }
        for (i, m) in mems.iter().enumerate() {
            lt.store
                .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.1, 0.1])
                .await
                .unwrap();
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.95, 0.1]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let order0: Vec<String> = lt
            .hybrid_search("rerank", &MemFilter::default(), 10)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(order0.len(), 3);

        // rerank mock：畸形返回重复 index 0 两次
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 0, "score": 0.9},
                {"index": 0, "score": 0.5},
                {"index": 1, "score": 0.3},
            ])))
            .expect(1)
            .mount(&server)
            .await;
        lt.set_reranker(Some(
            Reranker::new(&RerankerCfg {
                base_url: server.uri(),
                ..Default::default()
            })
            .unwrap(),
        ));

        let hits = lt
            .hybrid_search("rerank", &MemFilter::default(), 10)
            .await
            .unwrap();
        let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        let mut uniq = ids.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), ids.len(), "结果不得出现重复 id：{ids:?}");
        assert_eq!(ids.len(), 3, "3 条候选全部保留（不净丢尾部）：{ids:?}");
        server.verify().await;
    }

    #[tokio::test]
    async fn query_embed_failure_degrade_keeps_full_limit_beyond_recall() {
        // T9-M2：查询嵌入失败降级为纯 BM25 时须与 embedder-None 路径一致，
        // 尊重全量 limit——不得复用按 HYBRID_RECALL=30 截断的 bm25 结果。
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        // 40 条均命中「降级」的记忆：BM25 命中数 > 30（HYBRID_RECALL）
        for i in 0..40 {
            lt.add(sem(
                Some(&format!("降级标题{i:02}")),
                &format!("降级正文包含回填关键词，编号 {i:02} 各不相同"),
                "personal:hjx",
            ))
            .await
            .unwrap();
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        let hits = lt
            .hybrid_search("降级", &MemFilter::default(), 50)
            .await
            .unwrap();
        assert_eq!(
            hits.len(),
            40,
            "嵌入失败降级路径须尊重全量 limit（不得封顶 30）"
        );
    }

    #[tokio::test]
    async fn backfill_counts_errors_without_looping() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for i in 0..3 {
            lt.add(sem(
                Some(&format!("失败回填标题{i}")),
                &format!("失败回填正文编号 {i}，各不相同"),
                "personal:hjx",
            ))
            .await
            .unwrap();
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 失败行保持缺失：本调用内不重复拾取（否则死循环），计数后终止
        let rep = lt.backfill_embeddings(2).await.unwrap();
        assert_eq!(rep.embedded, 0);
        assert_eq!(rep.errors, 3);
        assert!(lt.store.get_all_vectors().await.unwrap().is_empty());
    }

    // ---- M5-T1：检索 recency/confidence 加权 + 命中回写 ----

    fn approx_f32(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-4, "{a} vs {b}");
    }

    /// 同 RRF 分平手语料（hybrid 融合路）：A 仅 BM25 路 rank1（正文含查询
    /// 短语、无向量行 → 向量路不可见），B 仅向量路 rank1（零 BM25 词重叠、
    /// 向量近查询）→ 各 1/61 精确平手，融合序 a 路（BM25）在前。conf 双参。
    ///
    /// 查询嵌入走进程内假 embeddings 端点（非 wiremock）：wiremock 在本机
    /// 高并发测试负载下存在同请求重复投递的计数竞态（环境态系统代理 +
    /// 连接churn，实测 reqs 翻倍，M5-T1 排查记录），本用例只需"有一个
    /// 可用的 /embeddings 应答"，确定性端点足够且零竞态面。
    async fn tie_seed_fused(
        conf_a: f64,
        conf_b: f64,
    ) -> (Lingtai, tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut ma = sem(None, "连接经常耗尽的问题排查汇总", "personal:hjx");
        ma.confidence = conf_a;
        let mut mb = sem(None, B_BODY, "personal:hjx");
        mb.confidence = conf_b;
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();
        lt.store
            .upsert_vector(&b.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
        let base = spawn_fake_embeddings([0.95, 0.15]);
        lt.set_embedder(Some(embedder_for(&base)));
        (lt, dir, a.id, b.id)
    }

    /// 进程内假 embeddings 端点：任意 POST 恒答固定二维向量
    /// （`Connection: close`，逐连接应答；监听线程随测试进程结束）。
    fn spawn_fake_embeddings(vec2: [f32; 2]) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let body = format!(
                "{{\"data\":[{{\"index\":0,\"embedding\":[{},{}]}}]}}",
                vec2[0], vec2[1]
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\
                 content-length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            // 至多应答 8 个连接即收工（单测试内嵌入调用 ≤2 次，冗余上限）
            for conn in listener.incoming().take(8) {
                let Ok(mut conn) = conn else { return };
                let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                // 最简读取：读到 headers 末尾且正文长度齐备即认为请求完整
                let mut buf = [0u8; 8192];
                let mut got = Vec::new();
                loop {
                    match conn.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                        Err(_) => break,
                    }
                    if let Some(hdr_end) = find_header_end(&got) {
                        let cl = content_length_of(&got[..hdr_end]).unwrap_or(0);
                        if got.len() >= hdr_end + cl {
                            break;
                        }
                    }
                    if got.len() > 65_536 {
                        break;
                    }
                }
                let _ = conn.write_all(resp.as_bytes());
            }
        });
        format!("http://{addr}/v1")
    }

    fn find_header_end(raw: &[u8]) -> Option<usize> {
        raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
    }

    fn content_length_of(headers: &[u8]) -> Option<usize> {
        let s = String::from_utf8_lossy(headers).to_lowercase();
        s.lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse().ok())
    }

    /// 同分 BM25 平手语料（无 embedder 的纯 BM25 路）：两正文等长同构、
    /// 对查询「连接 耗尽」词频一致 → BM25 分精确相等。平手次序随索引段
    /// 合并时序而定、**非写入序**（M6-B6 清理过期口径：断言只锚定两态
    /// 一致/被加权翻序，不锚定平手的具体次序）。conf 双参（confidence
    /// 因子可造差）。
    async fn bm25_tie_seed(conf: f64) -> (Lingtai, tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let mut ma = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
        ma.confidence = conf;
        let mut mb = sem(None, "连接耗尽排查记录乙篇", "personal:hjx");
        mb.confidence = conf;
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();
        (lt, dir, a.id, b.id)
    }

    /// 读 last_accessed_at 不经 get（get 自带单条刷新，会污染观察）。
    async fn accessed_map(lt: &Lingtai, ids: &[String]) -> Vec<bool> {
        let mems = lt
            .store
            .list_memories(None, None, None, None, None, u32::MAX, 0)
            .await
            .unwrap();
        ids.iter()
            .map(|id| {
                mems.iter()
                    .find(|m| &m.id == id)
                    .unwrap()
                    .last_accessed_at
                    .is_some()
            })
            .collect()
    }

    /// 权重全 0（门面缺省与显式注入两态）→ hybrid 与同步 search 的 id 序
    /// **逐位一致**、分值原样（等价旧行为，M2-9 语义零漂移）。在无
    /// embedder 的纯 BM25 路断言（两态同源同序，断言不依赖平手次序内部）。
    #[tokio::test]
    async fn weights_off_keeps_raw_order_and_scores() {
        let (lt, _dir, _a_id, _b_id) = bm25_tie_seed(0.9).await;
        let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
        assert_eq!(sync.len(), 2);
        let sync_scores: Vec<f32> = sync.iter().map(|h| h.score).collect();
        let hybrid = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        // 门面缺省（未注入）→ 逐位一致
        assert_eq!(
            hybrid.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            "缺省（全 0）：hybrid 序 = 纯 BM25 序（旧行为）"
        );
        for (h, s) in hybrid.iter().zip(sync_scores.iter()) {
            approx_f32(h.score, *s);
        }

        // 显式全 0（τ=30 但 w_r=0、w_c=0）→ 同样逐位一致
        let (lt, _dir, _a, _b) = bm25_tie_seed(0.9).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.0,
                confidence_weight: 0.0,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
        let hybrid = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hybrid.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            "显式全 0：hybrid 序 = 纯 BM25 序（旧行为）"
        );
        for (h, s) in hybrid.iter().zip(sync.iter().map(|h| h.score)) {
            approx_f32(h.score, s);
        }

        // 融合路（同 RRF 分精确平手）缺省权重下：序 = 融合序（BM25 路
        // 在前）、分值 = 原始 RRF 分（1/61，不加因子）
        let (lt, _dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![a_id.as_str(), b_id.as_str()],
            "缺省（全 0）：同分平手按融合序（BM25 路在前）"
        );
        approx_f32(hits[0].score, 1.0 / 61.0);
        approx_f32(hits[1].score, 1.0 / 61.0);
    }

    #[tokio::test]
    async fn hybrid_recency_boost_ranks_recently_accessed_first_on_equal_rrf() {
        // 同 RRF 分（各路各一条 rank1，精确平手）：B 被 get 刷新
        // last_accessed_at、A 从未访问 → 显式注入权重（0.2/0.2/30）下 B
        // 反超；分值 = rrf * (1 + w_r·exp(0/τ) + w_c·conf)。注入与缺省
        // 无关：core 门面缺省保持全 0（自 M5 未变）；serve 侧缺省见
        // SearchCfg::default（M12 校准 0.1/0/τ30 + rrf_k 60）。
        let (lt, _dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        // 只触 B：get 单条刷新 last_accessed_at（A 保持 NULL → 无 recency 信号）
        let _ = lt.get(&b_id).await.unwrap();
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![b_id.as_str(), a_id.as_str()],
            "同 RRF 分下，最近访问过的 B 应排到从未访问的 A 前"
        );
        approx_f32(hits[0].score, (1.0 / 61.0) * (1.0 + 0.2 + 0.2 * 0.9));
        approx_f32(hits[1].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.9));
    }

    #[tokio::test]
    async fn hybrid_tau_zero_disables_recency_factor_only() {
        // 单键关闭（τ=0 → recency 因子关；w_r>0 仍关）：conf 同 0.9 →
        // 因子全同乘（1+0.18），精确平手不被打破，融合序保持。
        let (lt, _dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2, // w_r>0 但 τ=0：recency 仍关（键 0=关）
                confidence_weight: 0.2,
                recency_tau_days: 0.0,
            },
            ..lt.search_tuning()
        });
        let _ = lt.get(&b_id).await.unwrap();
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![a_id.as_str(), b_id.as_str()],
            "τ=0 → recency 因子关闭，精确平手保持融合序"
        );
        approx_f32(hits[0].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.9));
        approx_f32(hits[1].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.9));
    }

    #[tokio::test]
    async fn hybrid_confidence_weight_ranks_high_confidence_first_on_equal_rrf() {
        // confidence 加权：A（BM25 路）conf 0.1、B（向量路）conf 1.0，
        // 均未访问 → 同 RRF 分精确平手被 w_c 因子打破，B 前
        // （全 0 时不参与的对照见 weights_off 用例的融合路段）。
        let (lt, _dir, a_id, b_id) = tie_seed_fused(0.1, 1.0).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![b_id.as_str(), a_id.as_str()],
            "同 RRF 分下，高 confidence 应排前"
        );
        approx_f32(hits[0].score, (1.0 / 61.0) * (1.0 + 0.2 * 1.0));
        approx_f32(hits[1].score, (1.0 / 61.0) * (1.0 + 0.2 * 0.1));
    }

    // ---- M36（spec §A3）：[search.type_weights] type 路由第三因子 ----

    /// type 路由语料：A = episodic **双路强命中**（正文含查询短语 →
    /// BM25 路 rank1 + 向量近查询 → 向量路 rank1 → rrf 2/61），B =
    /// semantic 单路弱命中（零 BM25 词重叠、向量路 rank2 → rrf 1/62）→
    /// 缺省（identity）A 严格在前。conf 双参（confidence 因子可造差）；
    /// 均未访问（recency 信号由用例按需 get 刷新）。core 门面缺省
    /// search_weights 全 0。
    async fn type_seed(conf_a: f64, conf_b: f64) -> (Lingtai, tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // 正文含完整查询短语（同 tie_seed_fused 的 A 语料——BM25 路
        // rank1 的确定性来源）
        let mut ma = sem(None, "连接经常耗尽的问题排查汇总", "personal:hjx");
        ma.type_ = MemoryType::Episodic;
        ma.confidence = conf_a;
        let mut mb = sem(None, B_BODY, "personal:hjx");
        mb.confidence = conf_b;
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();
        // A 近查询嵌入 [0.95, 0.15]（向量路 rank1），B 次近（rank2）
        lt.store
            .upsert_vector(&a.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
        lt.store.upsert_vector(&b.id, 2, &[0.9, 0.3]).await.unwrap();
        let base = spawn_fake_embeddings([0.95, 0.15]);
        lt.set_embedder(Some(embedder_for(&base)));
        (lt, dir, a.id, b.id)
    }

    /// ① type_weights 提权：semantic ×2.5 后单路弱命中 B（1/62）反超
    /// 双路强命中 A（2/61）——type 因子独立于 search_weights 生效
    ///（本用例 search_weights 全 0：b/cw 均 0，final = rrf × w_type）；
    /// 分值 = rrf × 2.5。缺省（未注入）：A 前，分值 = 原始 RRF 分。
    #[tokio::test]
    async fn hybrid_type_weights_promote_target_type_rows() {
        // 缺省（未注入 = identity）：episodic 强命中在前，原始 RRF 分
        let (lt, _dir, a_id, b_id) = type_seed(0.9, 0.9).await;
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![a_id.as_str(), b_id.as_str()],
            "缺省 identity：双路强命中 A 严格在前（现状序）"
        );
        approx_f32(hits[0].score, 2.0 / 61.0);
        approx_f32(hits[1].score, 1.0 / 62.0);

        // semantic ×2.5：弱命中 B 反超（1/62 × 2.5 > 2/61），A 分值不动
        let (lt, _dir, a_id, b_id) = type_seed(0.9, 0.9).await;
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights {
                semantic: 2.5,
                ..Default::default()
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![b_id.as_str(), a_id.as_str()],
            "semantic ×2.5：单路弱命中 B 反超双路强命中 A"
        );
        approx_f32(hits[0].score, (1.0 / 62.0) * 2.5);
        approx_f32(hits[1].score, 2.0 / 61.0);
    }

    /// ①' 组合分支直测（F-1，评审轮）：search_weights 开（0.2/0.2/τ30）
    /// **且** type_weights 非 identity（semantic ×2.5）同开——recency /
    /// confidence / type 三因子同时生效，断言完整恒等式
    /// `final = fused × (1 + recency_boost? + w_c·conf) × w_type`：
    /// A（episodic 双路强命中，conf 0.1，从未访问 → b=0）=
    /// (2/61) × (1 + 0.2×0.1) × 1；B（semantic 单路弱命中，conf 0.9，
    /// get 刷新 → b≈w_r·exp(0/τ)=0.2）= (1/62) × (1 + 0.2 + 0.2×0.9)
    /// × 2.5。①②只分因子锁（weights 全 0 / type identity），本用例锁
    /// 组合分支（同乘链完整不串扰）。
    #[tokio::test]
    async fn hybrid_type_weights_combined_with_search_weights_full_identity() {
        let (lt, _dir, a_id, b_id) = type_seed(0.1, 0.9).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights {
                semantic: 2.5,
                ..Default::default()
            },
            ..lt.search_tuning()
        });
        // 只触 B：get 单条刷新 last_accessed_at（A 保持 NULL → 无 recency 信号）
        let _ = lt.get(&b_id).await.unwrap();
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![b_id.as_str(), a_id.as_str()],
            "组合分支：三因子同开下 semantic ×2.5 的弱命中 B 反超"
        );
        // A：b=0（未访问）、cw=0.2×0.1、w_type=1
        approx_f32(hits[1].score, (2.0 / 61.0) * (1.0 + 0.2 * 0.1));
        // B：b=0.2（刚访问 exp(0/τ)=1）、cw=0.2×0.9、w_type=2.5
        approx_f32(hits[0].score, (1.0 / 62.0) * (1.0 + 0.2 + 0.2 * 0.9) * 2.5);
    }

    /// ② identity 零漂移（硬门）：显式全 1 = 缺省逐字节一致（含 explain
    /// 诊断面）——分数用位级相等（×1.0 IEEE 精确）；explain 各字段
    /// （rrf 快照 / 因子分解 / final_score）全同。search_weights 关
    ///（core 缺省）与开（serve 缺省 0.1/0/τ30）两态都验：循环内乘 1
    /// 不漂移；「循环内乘 1」进块路径（weights 关 + type identity 时
    /// 整块短路，与 M36 前路径相同）。
    #[tokio::test]
    async fn hybrid_type_weights_identity_is_byte_identical() {
        // 同实例两跑（search_weights 全 0：recency 因子关，touch 回写
        // 不影响第二跑读数）：缺省 vs 显式全 1
        let (lt, _dir, _, _) = type_seed(0.9, 0.9).await;
        let before = lt
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap();
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights::default(),
            ..lt.search_tuning()
        });
        let after = lt
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap();
        assert_eq!(before.hits.len(), after.hits.len());
        for (b, a) in before.hits.iter().zip(after.hits.iter()) {
            assert_eq!(b.id, a.id);
            assert_eq!(
                b.score.to_bits(),
                a.score.to_bits(),
                "identity ×1.0 位级零漂移（weights 全 0 态）"
            );
            assert_eq!(format!("{:?}", b.explain), format!("{:?}", a.explain));
        }

        // search_weights 开 + type identity：与只开 search_weights 的
        // 对照实例逐位一致（两实例语料同构——同位次同行，位级比分）
        let w = crate::vector::SearchWeights {
            recency_weight: 0.1,
            confidence_weight: 0.0,
            recency_tau_days: 30.0,
        };
        let (lt_plain, _d1, _, _) = type_seed(0.9, 0.9).await;
        lt_plain.apply_search_tuning(SearchTuning {
            search_weights: w,
            ..lt_plain.search_tuning()
        });
        let plain = lt_plain
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap();
        let (lt_id, _d2, _, _) = type_seed(0.9, 0.9).await;
        lt_id.apply_search_tuning(SearchTuning {
            search_weights: w,
            ..lt_id.search_tuning()
        });
        lt_id.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights::default(),
            ..lt_id.search_tuning()
        });
        let ident = lt_id
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap();
        assert_eq!(plain.hits.len(), ident.hits.len());
        for (p, i) in plain.hits.iter().zip(ident.hits.iter()) {
            assert_eq!(
                p.score.to_bits(),
                i.score.to_bits(),
                "identity 进块 ×1 精确"
            );
            assert_eq!(format!("{:?}", p.explain), format!("{:?}", i.explain));
        }
    }

    // ---- M37（M36 终审 L-1）：纯 BM25 降级路 type 因子贯通 ----

    /// 纯 BM25 type 语料正文（同 pure_bm25_window_lifts_out_of_page_
    /// candidate 的严格序语料）：A「连接耗尽」×3 = BM25 强命中、B ×1 =
    /// 弱命中——词频/长度差出严格 A > B（分比 ~1.6），semantic ×2.5 足以
    /// 反超。
    const TYPE_TF3_BODY: &str =
        "连接耗尽连接耗尽连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位";
    const TYPE_TF1_BODY: &str = "连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位";

    /// 纯 BM25 type 语料（embedder 缺席——降级态之一）：A = episodic
    /// BM25 强命中、B = semantic 弱命中 → 缺省（identity）A 严格在前；
    /// semantic 提权后 B 反超。conf 同 0.9、均未访问；core 门面缺省
    /// search_weights 全 0——本组用例的 type 因子独立于 search_weights。
    async fn pure_bm25_type_seed() -> (Lingtai, tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut ma = sem(None, TYPE_TF3_BODY, "personal:hjx");
        ma.type_ = MemoryType::Episodic;
        let mb = sem(None, TYPE_TF1_BODY, "personal:hjx");
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();
        (lt, dir, a.id, b.id)
    }

    /// ① 纯 BM25 路 type 提权（embedder 缺席态）：semantic ×2.5 后弱命中
    /// B 反超强命中 A——type 因子贯通降级路（search_weights 全 0 下
    /// final = bm25 × w_type）；A（episodic，w=1）分值位级不动。
    /// 缺省（未注入）：A 前，分值 = 原始 BM25 分（现状序）。
    #[tokio::test]
    async fn pure_bm25_type_weights_promote_target_type_rows() {
        // 语料前提：BM25 严格 A > B（非平手——type 因子的观察窗）
        let (lt, _dir, a_id, b_id) = pure_bm25_type_seed().await;
        assert_eq!(
            lt.search("连接", &MemFilter::default(), 10)
                .unwrap()
                .iter()
                .map(|h| h.id.as_str())
                .collect::<Vec<_>>(),
            vec![a_id.as_str(), b_id.as_str()],
            "前置：BM25 严格 A > B"
        );
        // 缺省（未注入 = identity）：强命中 A 在前，原始 BM25 分
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![a_id.as_str(), b_id.as_str()],
            "缺省 identity：强命中 A 严格在前（现状序）"
        );
        let (raw_a, raw_b) = (hits[0].score, hits[1].score);

        // 同实例第二跑（search_weights 全 0 → touch 回写不影响读数；索引
        // 不变 → BM25 分逐位同）：semantic ×2.5 → B 反超，A 位级不动
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights {
                semantic: 2.5,
                ..Default::default()
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![b_id.as_str(), a_id.as_str()],
            "semantic ×2.5：弱命中 B 反超强命中 A（降级路 type routing 生效）"
        );
        approx_f32(hits[0].score, raw_b * 2.5);
        assert_eq!(
            hits[1].score.to_bits(),
            raw_a.to_bits(),
            "episodic w=1：×1.0 位级不动（零漂移）"
        );
    }

    /// ② identity 零漂移（硬门，纯 BM25 路）：显式全 1 = 缺省逐字节一致
    /// （含 explain 诊断面与 all_disabled 早退路径——早退门补
    /// `tw.is_identity()` 后 identity 态原样短路）；search_weights 开
    /// （0.1/0/τ30）+ type identity 时「循环内乘 1」位级精确，与只开
    /// search_weights 的对照实例逐位一致。
    #[tokio::test]
    async fn pure_bm25_type_weights_identity_is_byte_identical() {
        // 同实例两跑（search_weights 全 0：recency 因子关，touch 回写
        // 不影响第二跑读数）：缺省 vs 显式全 1——两态都走 all_disabled
        // 早退门
        let (lt, _dir, _, _) = pure_bm25_type_seed().await;
        let before = lt
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights::default(),
            ..lt.search_tuning()
        });
        let after = lt
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        assert_eq!(before.hits.len(), after.hits.len());
        for (b, a) in before.hits.iter().zip(after.hits.iter()) {
            assert_eq!(b.id, a.id);
            assert_eq!(
                b.score.to_bits(),
                a.score.to_bits(),
                "identity 早退门原样短路（weights 全 0 态，零漂移硬门）"
            );
            assert_eq!(format!("{:?}", b.explain), format!("{:?}", a.explain));
        }

        // search_weights 开 + type identity：与只开 search_weights 的
        // 对照实例逐位一致（两实例语料同构——同位次同行，位级比分）
        let w = crate::vector::SearchWeights {
            recency_weight: 0.1,
            confidence_weight: 0.0,
            recency_tau_days: 30.0,
        };
        let (lt_plain, _d1, _, _) = pure_bm25_type_seed().await;
        lt_plain.apply_search_tuning(SearchTuning {
            search_weights: w,
            ..lt_plain.search_tuning()
        });
        let plain = lt_plain
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        let (lt_id, _d2, _, _) = pure_bm25_type_seed().await;
        lt_id.apply_search_tuning(SearchTuning {
            search_weights: w,
            ..lt_id.search_tuning()
        });
        lt_id.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights::default(),
            ..lt_id.search_tuning()
        });
        let ident = lt_id
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        assert_eq!(plain.hits.len(), ident.hits.len());
        for (p, i) in plain.hits.iter().zip(ident.hits.iter()) {
            assert_eq!(
                p.score.to_bits(),
                i.score.to_bits(),
                "identity 进加权分支 ×1 精确"
            );
            assert_eq!(format!("{:?}", p.explain), format!("{:?}", i.explain));
        }
    }

    /// ③ 早退门扩展（嵌入失败降级态）：search_weights 全 disabled +
    /// type_weights 非 identity → 不早退、仍走加权分支——semantic 提权
    /// 生效（修复前门只看 search_weights：配置了 type_weights 的部署在
    /// 降级态静默失去 type routing）。
    #[tokio::test]
    async fn pure_bm25_embed_failure_type_weights_no_early_exit() {
        let (lt, _dir, a_id, b_id) = pure_bm25_type_seed().await;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(500).set_body_string("embed boom"))
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        // search_weights 保持门面缺省全 0——只有 type 因子在场
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights {
                semantic: 2.5,
                ..Default::default()
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![b_id.as_str(), a_id.as_str()],
            "嵌入失败降级 + search_weights 全 0 + type 非 identity：不早退，semantic 提权生效"
        );
    }

    /// ④ Err 分支（load_candidates 失败）：by_id 整体不可得 → type 因子
    /// 一并降级（recency 同口径）——序回原始 BM25 序、检索 Ok 不 panic。
    /// 对照组（fail_list 关）：同配置下 semantic 提权翻序，证明降级确因
    /// 元数据不可用而非配置未生效。
    #[tokio::test]
    async fn reweight_metadata_failure_degrades_type_factor_with_recency() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let inner =
            crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let inject = std::sync::Arc::new(TouchFail {
            inner: std::sync::Arc::new(inner),
            fail_list: AtomicBool::new(false),
            knn_ks: Default::default(),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
        });
        let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
            .await
            .unwrap();
        let mut ma = sem(None, TYPE_TF3_BODY, "personal:hjx");
        ma.type_ = MemoryType::Episodic;
        let mb = sem(None, TYPE_TF1_BODY, "personal:hjx");
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();
        // 只有 type 因子在场（search_weights 门面缺省全 0）
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights {
                semantic: 2.5,
                ..Default::default()
            },
            ..lt.search_tuning()
        });

        // 对照：元数据可用 → type 提权翻序，B 排前
        let weighted = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(weighted[0].id, b.id, "对照组：type 提权应把 B 排前");

        // 注入：list_memories 恒 Err → type 因子随元数据一并降级，
        // 序 = 原始 BM25 序（与同步 search 两态一致），检索 Ok 不 panic
        inject.fail_list.store(true, Ordering::Relaxed);
        let degraded = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .expect("元数据加载失败不得让检索失败");
        let sync = lt.search("连接", &MemFilter::default(), 10).unwrap();
        assert_eq!(
            degraded.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            "降级序 = 原始 BM25 序（type 因子不生效——recency 同口径降级）"
        );
        assert_eq!(degraded[0].id, a.id, "A（BM25 第 1 名）回到首位");
    }

    #[tokio::test]
    async fn bm25_pure_path_weighted_consistently() {
        // 无 embedder 的纯 BM25 路（embedder None / 嵌入失败降级）同样加权
        // （一致性）：BM25 精确平手（等长同构正文、同词频）下——
        // ① recency：B 被 get 刷新、A 未访问 → B 反超；
        // ② confidence：conf 甲 0.1 / 乙 1.0 → 乙反超；
        // ③ 全 0 → 平手保持写入序（A 先，等价旧行为）。
        let (lt, _dir, _a_id, b_id) = bm25_tie_seed(0.9).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let _ = lt.get(&b_id).await.unwrap();
        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, b_id, "BM25 纯路径：最近访问的 B 反超");

        let (lt, _dir, _a_id, b_id) = bm25_tie_seed_diff_conf().await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(hits[0].id, b_id, "BM25 纯路径：高 confidence 反超");

        let (lt, _dir, _a_id, _b_id) = bm25_tie_seed(0.9).await;
        let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
        let hybrid = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hybrid.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            "权重全 0：hybrid 序 = 纯 BM25 序（旧行为；平手次序随索引段合并\
             时序而定，断言只锚定两态一致，不锚定具体次序）"
        );
    }

    /// M6-B1 候选窗对称：A 的 BM25 分严格高于 B（词频 3:1、等长正文），
    /// 但 conf 0.1 vs 1.0——w_c=5 时 B 的因子足以反超。limit=1 下旧实现
    /// 只对"页内第 1 名"（A）加权（窗外 B 永不可见）；新实现先拉足窗
    /// （≥ HYBRID_RECALL）再加权截断 → B 上位。全 0 对照：行为与旧一致。
    #[tokio::test]
    async fn pure_bm25_window_lifts_out_of_page_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let mut ma = sem(
            None,
            "连接耗尽连接耗尽连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位",
            "personal:hjx",
        );
        ma.confidence = 0.1;
        let mut mb = sem(
            None,
            "连接耗尽占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位占位",
            "personal:hjx",
        );
        mb.confidence = 1.0;
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();

        // 语料前提：原始 BM25 严格 A > B（非平手——旧实现的缺陷窗口可复现）
        let sync: Vec<String> = lt
            .search("连接", &MemFilter::default(), 10)
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        assert_eq!(sync, vec![a.id.clone(), b.id.clone()], "BM25 严格 A > B");

        // 全 0（门面缺省）：limit=1 → A（与旧行为一致，窗内恒等）
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 1)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, a.id, "全 0：limit=1 给 BM25 第 1 名 A");

        // w_c=5：加权比 B/A = 6.0/1.5 = 4 > BM25 分比（~1.6）→ 窗外候选
        // B 经加权上位，limit=1 给 B（旧实现此处给 A）
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.0,
                confidence_weight: 5.0,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 1)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, b.id, "加权后窗外候选 B 应反超入选");
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 2)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![b.id.as_str(), a.id.as_str()],
            "limit=2：加权序 [B, A]"
        );
    }

    /// M6-B1 钳制：命中数超候选窗上限时按窗返回（超大 limit 不全表拉取
    /// 元数据重排）；钳制独立于权重（本用例即门面缺省全 0）。对照：同步
    /// search 是 M1 契约，不钳、全量返回。
    #[tokio::test]
    async fn bm25_weight_window_clamped_cap() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for i in 0..(super::BM25_WEIGHT_WINDOW_CAP + 50) {
            lt.add(sem(
                Some(&format!("钳制语料{i:04}")),
                &format!("钳制命中正文编号 {i:04}，内容互异"),
                "personal:hjx",
            ))
            .await
            .unwrap();
        }
        let sync = lt
            .search("钳制", &MemFilter::default(), u32::MAX as usize)
            .unwrap();
        assert_eq!(
            sync.len(),
            super::BM25_WEIGHT_WINDOW_CAP + 50,
            "同步 search（M1 契约）不钳制"
        );
        let hybrid = lt
            .hybrid_search("钳制", &MemFilter::default(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            hybrid.len(),
            super::BM25_WEIGHT_WINDOW_CAP,
            "纯 BM25 降级路候选窗钳上限（防全表）"
        );
    }

    /// M6-B1 失败注入：reweight 的元数据加载（list_memories）Err → warn
    /// 降级为不加权（序 = 原始 BM25 序，不 panic 不报错）；touch_accessed
    /// 恒 Err（TouchFail 包装）下回写亦仅 warn。对照组先证明同权重元数据
    /// 可用时会翻序，失败注入后序回到 BM25 原序。
    #[tokio::test]
    async fn reweight_metadata_failure_keeps_bm25_order_no_panic() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let inner =
            crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let inject = std::sync::Arc::new(TouchFail {
            inner: std::sync::Arc::new(inner),
            fail_list: AtomicBool::new(false),
            knn_ks: Default::default(),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
        });
        let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
            .await
            .unwrap();
        // 同分平手语料（等长同构正文）+ 温和权重 + 只触 B：B 有 recency 信号
        let mut ma = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
        ma.confidence = 0.9;
        let mut mb = sem(None, "连接耗尽排查记录乙篇", "personal:hjx");
        mb.confidence = 0.9;
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let _ = lt.get(&b.id).await.unwrap();

        // 对照：元数据可用 → 加权翻序，刚访问的 B 排前
        let weighted = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(weighted[0].id, b.id, "对照组：加权应把 B 排前");

        // 注入：list_memories 恒 Err → reweight 降级为不加权，序 = 原始
        // BM25 序（与同步 search 两态一致），检索 Ok 不 panic
        inject.fail_list.store(true, Ordering::Relaxed);
        let degraded = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .expect("元数据加载失败不得让检索失败");
        let sync = lt.search("连接 耗尽", &MemFilter::default(), 10).unwrap();
        assert_eq!(
            degraded.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            sync.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            "降级序 = 原始 BM25 序（不加权）"
        );
        assert!(degraded.iter().any(|h| h.id == a.id));

        // 回写失败（touch 恒 Err）跑到的机会：再查一次仍 Ok、不 panic
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let again = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(again.len(), 2);
    }

    /// BM25 平手语料（conf 甲 0.1 / 乙 1.0）。
    async fn bm25_tie_seed_diff_conf() -> (Lingtai, tempfile::TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let mut ma = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
        ma.confidence = 0.1;
        let mut mb = sem(None, "连接耗尽排查记录乙篇", "personal:hjx");
        mb.confidence = 1.0;
        let a = lt.add(ma).await.unwrap();
        let b = lt.add(mb).await.unwrap();
        (lt, dir, a.id, b.id)
    }

    #[tokio::test]
    async fn hybrid_search_touches_hit_last_accessed_asynchronously() {
        // 命中 id 异步回写 last_accessed_at（fire-and-forget）；未命中 id
        // 不回写。轮询等待 spawned UPDATE 落库（经 list_memories 读，
        // 不经 get 以免其自带刷新干扰观察）。
        let (lt, _dir, a_id, b_id) = bm25_tie_seed(0.9).await;
        let outsider = lt
            .add(sem(None, "完全无关的正文内容一条", "personal:hjx"))
            .await
            .unwrap();
        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);

        let ids = vec![a_id.clone(), b_id.clone(), outsider.id.clone()];
        let mut seen = None;
        for _ in 0..100 {
            let m = accessed_map(&lt, &ids).await;
            if m[..2] == [true, true] {
                seen = Some(m);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let seen = seen.expect("2s 内回写应落库（异步不阻塞但最终生效）");
        assert!(!seen[2], "未命中 id 不得回写");
    }

    #[tokio::test]
    async fn touch_accessed_failure_warns_but_search_succeeds() {
        // 回写失败仅 warn：TouchFailBackend（touch_accessed 恒 Err，其余
        // 委托 sqlite）下 hybrid 照常返回命中——检索永不因回写失败而失败。
        let dir = tempfile::tempdir().unwrap();
        let inner =
            crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let lt = Lingtai::open_with_backend(
            dir.path(),
            std::sync::Arc::new(TouchFail {
                inner: std::sync::Arc::new(inner),
                fail_list: std::sync::atomic::AtomicBool::new(false),
                knn_ks: Default::default(),
                fail_aliases: std::sync::atomic::AtomicBool::new(false),
            }),
        )
        .await
        .unwrap();
        let mut m = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
        m.confidence = 0.9;
        lt.add(m).await.unwrap();
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });

        // 加权路径照常（元数据加载成功）；回写失败不影响结果
        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .expect("回写失败不得阻断检索");
        assert_eq!(hits.len(), 1);
        // 给 spawned 失败回写一个跑到的机会（仅验证不 panic / 不影响结果）
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let hits2 = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(hits2.len(), 1);
    }

    // ---- M10-TA2：行级可见检索（融合后内存谓词，R-M10-1 与 SQL 版同语义） ----

    use crate::backend::{AclRow as ViewAclRow, Role, Role as ViewRole, ScopeView, TeamMemberRow};

    /// 播种跨库可见性语料：alice 私有×2（其一显式分享给 bob）、bob 本人×1、
    /// carol 私有×1、team×1、global×1——全部含查询锚点「甲锚」。
    async fn seed_visibility_corpus(lt: &Lingtai) {
        for (i, scope) in [
            "personal:alice",
            "personal:alice",
            "personal:bob",
            "personal:carol",
            "team:eng",
            "team:ops",
        ]
        .into_iter()
        .enumerate()
        {
            lt.add(sem(
                None,
                &format!("甲锚跨库过滤正文编号{i:02}，内容互异"),
                scope,
            ))
            .await
            .unwrap();
        }
        lt.store
            .set_acl("personal:alice", "bob", ViewRole::Reader)
            .await
            .unwrap();
    }

    fn bob_view(acl: Vec<ViewAclRow>) -> ScopeView {
        ScopeView::new("bob", acl, Vec::new(), Vec::new())
    }

    /// 纯 BM25 路（embedder None）：bob 视角检索只见 (非 personal) ∪
    /// (personal:bob) ∪ (显式行)——alice 分享的两条可见、carol 不可见；
    /// 截断 limit 在过滤后的行集上取（limit=2 恰 2 条且全可见）。
    #[tokio::test]
    async fn hybrid_visible_pure_bm25_filters_by_scope_view() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        seed_visibility_corpus(&lt).await;
        let view = bob_view(lt.store.list_acl().await.unwrap());

        let hits = lt
            .hybrid_search_visible("甲锚", &MemFilter::default(), &view, 20)
            .await
            .unwrap();
        assert_eq!(hits.len(), 5, "可见 = alice×2(行) + bob + team + global");
        let mut scopes: Vec<String> = Vec::new();
        for h in &hits {
            let m = lt.get(&h.id).await.unwrap().unwrap();
            assert!(view.is_visible(&m.scope), "不得外泄不可见行");
            scopes.push(m.scope);
        }
        assert!(
            !scopes.iter().any(|s| s == "personal:carol"),
            "carol 私有不可见"
        );

        // 截断在过滤后生效
        let hits2 = lt
            .hybrid_search_visible("甲锚", &MemFilter::default(), &view, 2)
            .await
            .unwrap();
        assert_eq!(hits2.len(), 2, "limit 在过滤后的行集上截断");

        // 对照：无视图原路径（超管/无鉴权面）不过滤
        let raw = lt
            .hybrid_search("甲锚", &MemFilter::default(), 20)
            .await
            .unwrap();
        assert_eq!(raw.len(), 6, "hybrid_search 原路径行为零漂移");
    }

    /// over-fetch（M10-TA2）：25 条不可见（carol）+ 5 条可见（bob）全命中
    /// ——limit=10 时候选窗 = min(200, max(30, 3×10)) = 30 ≥ 30 条全部入窗
    /// → 过滤后 5 条全数返回（若窗口只按 limit 截断再过滤，可见条目会被
    /// 不可见条目挤出窗口）。
    #[tokio::test]
    async fn hybrid_visible_overfetches_then_filters_before_truncate() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for i in 0..25 {
            lt.add(sem(
                None,
                &format!("乙锚不可见填充编号{i:02}，内容互异"),
                "personal:carol",
            ))
            .await
            .unwrap();
        }
        let mut visible_ids = Vec::new();
        for i in 0..5 {
            let m = lt
                .add(sem(
                    None,
                    &format!("乙锚可见正文编号{i:02}，内容互异"),
                    "personal:bob",
                ))
                .await
                .unwrap();
            visible_ids.push(m.id);
        }
        let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());

        let hits = lt
            .hybrid_search_visible("乙锚", &MemFilter::default(), &view, 10)
            .await
            .unwrap();
        let got: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(hits.len(), 5, "过滤后 5 条可见全数返回（over-fetch 承载）");
        for id in &visible_ids {
            assert!(got.contains(&id.as_str()), "可见条目 {id} 不得被挤出窗口");
        }
    }

    /// 扩窗缓解（M48 spec §3，R-M48-5 tantivy 组合下推 deferred 的过渡
    /// 方案）：private 根在飞时可见性谓词视同"过滤在飞"——两路窗口按
    /// 既有倍数/上限加宽（融合路 `min(CAP, max(召回槽位, 3×limit))` /
    /// 纯 BM25 路 `min(CAP, max(limit, 召回槽位)×3)`）。40 条
    /// team:eng（private 根子树）行在先插入 + 5 条 personal:bob 行命中
    /// 同一锚：未加宽的召回槽位窗（30）会被 private 行占满截断（同分
    /// 并列按文档序 = 插入序），加宽后纯 BM25 窗 90 ≥ 45 条全入窗 →
    /// 过滤后 5 条可见行全数返回（不被 private 行挤占）。空 private 根
    /// 快照对照：team 行回 internal 兜底全可见，行为零漂移。
    #[tokio::test]
    async fn hybrid_widens_windows_when_private_roots_in_flight() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        for i in 0..40 {
            lt.add(sem(
                None,
                &format!("丙锚私有填充编号{i:02}，内容互异"),
                "team:eng",
            ))
            .await
            .unwrap();
        }
        let mut visible_ids = Vec::new();
        for i in 0..5 {
            let m = lt
                .add(sem(
                    None,
                    &format!("丙锚可见正文编号{i:02}，内容互异"),
                    "personal:bob",
                ))
                .await
                .unwrap();
            visible_ids.push(m.id);
        }
        let private_view =
            ScopeView::new("bob", Vec::new(), Vec::new(), vec!["team:eng".to_string()]);

        let hits = lt
            .hybrid_search_visible("丙锚", &MemFilter::default(), &private_view, 10)
            .await
            .unwrap();
        let got: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(
            hits.len(),
            5,
            "可见行全集全数返回（不被 private 行挤占截断）"
        );
        for id in &visible_ids {
            assert!(got.contains(&id.as_str()), "可见条目 {id} 不得被挤出窗口");
        }
        for h in &hits {
            let m = lt.get(&h.id).await.unwrap().unwrap();
            assert!(!m.scope.starts_with("team:eng"), "private 根子树行不得外泄");
        }

        // 空快照对照（零漂移）：private 根集合为空 = 档位收紧不在飞
        // ——team 行回 internal 兜底全可见，触发面与 M48 前一致。
        let empty_view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        assert!(
            empty_view.is_visible("team:eng"),
            "空档位快照 = internal 兜底全可见"
        );
        let all = lt
            .hybrid_search_visible("丙锚", &MemFilter::default(), &empty_view, 50)
            .await
            .unwrap();
        assert_eq!(
            all.len(),
            45,
            "空 private 根快照：45 条语料全可见（零漂移）"
        );
    }

    /// 融合路 recall CAP（M10-B，沿 M6-B1 纯 BM25 路教义）：行过滤在场时
    /// 两路 over-fetch 取 `min(CAP=200, max(30, 3×limit))`——超大 limit
    /// 不触发无界召回。250 条全可见（bob 本人）命中同一锚：limit=1000 时
    /// 候选窗钳 200、返回条数随窗；正常查询面 limit ≤ CAP 不受影响
    /// （上一测试 limit=10 时窗 max(30, 3×10)=30 ≥ 30 条语料全承载）。
    #[tokio::test]
    async fn hybrid_visible_fused_recall_capped_at_window_cap() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        for i in 0..250 {
            lt.add(sem(
                None,
                &format!("连接经常耗尽的CAP钳制正文编号{i:03}，内容互异"),
                "personal:bob",
            ))
            .await
            .unwrap();
        }
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let hits = lt
            .hybrid_search_visible(QUERY, &MemFilter::default(), &view, 1000)
            .await
            .unwrap();
        assert_eq!(
            hits.len(),
            crate::BM25_WEIGHT_WINDOW_CAP,
            "超大 limit 的融合路召回窗须钳 CAP（得 {}）",
            hits.len()
        );
    }

    /// 融合路（embedder 在场）：行过滤在融合/加权之后、rerank 与截断之前
    /// 生效——向量路与 BM25 路的贡献都按可见谓词收口（alice 条目经向量路
    /// 召回亦不得对 bob 浮现）。
    #[tokio::test]
    async fn hybrid_visible_fused_path_filters_vector_hits() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // alice 条目：零 BM25 词重叠 + 向量近查询（只能经向量路浮现）
        let alice_only = lt.add(sem(None, A_BODY, "personal:alice")).await.unwrap();
        lt.store
            .upsert_vector(&alice_only.id, 2, &[0.99, 0.1])
            .await
            .unwrap();
        // bob 条目：BM25 命中（无向量行）
        let bob_bm25 = lt
            .add(sem(
                None,
                "连接经常耗尽的排查记录（bob 本人）",
                "personal:bob",
            ))
            .await
            .unwrap();
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 前置：无视图时 alice 条目经向量路进入结果（融合路工作正常）
        let raw = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(
            raw.iter().any(|h| h.id == alice_only.id),
            "前置失败：向量路未把 alice 条目带入（语料需复查）"
        );

        // bob 视角：向量路召回的 alice 条目被行过滤收口；bob 的 BM25 命中保留
        let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let hits = lt
            .hybrid_search_visible(QUERY, &MemFilter::default(), &view, 10)
            .await
            .unwrap();
        assert!(
            !hits.iter().any(|h| h.id == alice_only.id),
            "向量路召回的他人 personal 条目不得浮现"
        );
        assert!(
            hits.iter().any(|h| h.id == bob_bm25.id),
            "本人的 BM25 命中不受过滤影响"
        );

        // 显式行授权后：同一 alice 条目对 bob 可见（行覆盖默认——内存版
        // 与 SQL 版同语义的检索面镜像）
        lt.store
            .set_acl("personal:alice", "bob", ViewRole::Reader)
            .await
            .unwrap();
        let view = ScopeView::new(
            "bob",
            lt.store.list_acl().await.unwrap(),
            Vec::new(),
            Vec::new(),
        );
        let hits = lt
            .hybrid_search_visible(QUERY, &MemFilter::default(), &view, 10)
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.id == alice_only.id),
            "显式 ACL 行授权的条目应可见"
        );
    }

    // ---- M48：成员/档位四通道内存谓词（spec §2.2 判定树，与 SQL 版同语义） ----

    fn bob_view_m48(
        acl: Vec<ViewAclRow>,
        memberships: Vec<TeamMemberRow>,
        private_roots: Vec<String>,
    ) -> ScopeView {
        ScopeView::new("bob", acl, memberships, private_roots)
    }

    #[tokio::test]
    async fn scope_view_m48_member_and_private_channels() {
        let member = |team: &str, role: Role| TeamMemberRow {
            team: team.into(),
            user: "bob".into(),
            role,
            created_at: String::new(),
            modified_at: String::new(),
        };
        // ③ 成员通道：成员根精确与三段子树均可见
        // （brief 笔误修正：原稿第三参为 vec![] 却断言 engops 不可见——与
        // spec §2.2 判定树矛盾〔internal 兜底 = 空档位下可见〕；补 private
        // 根 "team:engops" 后断言才有判别力：成员根不裸前缀误开 + 档位收紧）
        let v = bob_view_m48(
            vec![],
            vec![member("team:eng", Role::Reader)],
            vec!["team:engops".into()],
        );
        assert!(v.is_visible("team:eng"));
        assert!(v.is_visible("team:eng:lingtai"));
        assert!(!v.is_visible("team:engops")); // 前缀 != 子树（冒号分隔）
        // ④ 档位收紧：非成员 private 根及子树不可见
        let v = bob_view_m48(vec![], vec![], vec!["project:x".into()]);
        assert!(!v.is_visible("project:x"));
        assert!(v.is_visible("team:eng:lingtai")); // 非 private 根不受影响
        // ② 行 > 档位：private 根上的显式行仍开缝
        let v = bob_view_m48(
            vec![ViewAclRow {
                scope: "project:x".into(),
                user: "bob".into(),
                role: Role::Reader,
            }],
            vec![],
            vec!["project:x".into()],
        );
        assert!(v.is_visible("project:x"));
        // ⑤ internal 兜底 + personal 通道不受档位影响
        let v = bob_view_m48(vec![], vec![], vec!["team:eng".into()]);
        assert!(v.is_visible("project:other"));
        assert!(!v.is_visible("personal:alice"));
        // personal 三段子树首段判主（M32 不变）：bob 不可见 alice 子树
        assert!(!v.is_visible("personal:alice:lingtai"));
    }

    // ---- M11（R-M11-2）：scope 尾星前缀——hybrid 检索面（含行级 ACL 组合） ----

    /// hybrid 前缀：BM25 与向量两路同语义收口子树；纯星 Invalid；
    /// 行级可见版（view）与前缀正交组合——前缀扩候选、逐行照判。
    #[tokio::test]
    async fn hybrid_scope_prefix_subtree_and_acl_combination() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // 语料：team:eng 父 + 子 + 兄弟 + personal:alice（向量近查询、
        // 零 BM25 词重叠——只能经向量路浮现）
        let mut ids = Vec::new();
        for (i, sc) in ["team:eng", "team:eng:be", "team:ops", "personal:alice"]
            .into_iter()
            .enumerate()
        {
            let m = lt
                .add(sem(
                    None,
                    &format!("连接经常耗尽的前缀正文编号{i:02}，内容互异"),
                    sc,
                ))
                .await
                .unwrap();
            lt.store
                .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.05, 0.1])
                .await
                .unwrap();
            ids.push((m.id, sc));
        }
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 前缀 team:eng*：BM25 命中 + 向量路都只收口子树（兄弟/他人不含）
        let f = MemFilter {
            scope: Some(vec!["team:eng*".into()]),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search("连接 耗尽", &f, 10).await.unwrap();
        let got: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        for (id, sc) in &ids {
            let in_subtree = sc.starts_with("team:eng");
            assert_eq!(
                got.contains(&id.as_str()),
                in_subtree,
                "{sc} 命中={}\n{got:?}",
                got.contains(&id.as_str())
            );
        }

        // 纯星 → Invalid（400 语义）
        let f = MemFilter {
            scope: Some(vec!["*".into()]),
            ..MemFilter::default()
        };
        let err = lt.hybrid_search("连接", &f, 10).await.unwrap_err();
        assert!(
            err.downcast_ref::<crate::model::CoreError>().is_some(),
            "纯星应 CoreError：{err:#}"
        );

        // 行级 ACL 组合（preflight A2）：bob 视角 `team:*`——team 子树可见
        // 全数返回（前缀扩候选 + 非 personal 逐行放行）
        let view = crate::backend::ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let f = MemFilter {
            scope: Some(vec!["team:*".into()]),
            ..MemFilter::default()
        };
        let hits = lt
            .hybrid_search_visible("连接 耗尽", &f, &view, 10)
            .await
            .unwrap();
        for (id, sc) in &ids {
            assert_eq!(
                hits.iter().any(|h| &h.id == id),
                sc.starts_with("team:"),
                "view+前缀组合：{sc}"
            );
        }
    }

    // ---- M11（R-M11-3）：检索可解释（explain 分解 + 恒等式） ----

    /// 融合路恒等式：`final = rrf × (1 + recency_boost? + confidence_w)`，
    /// 与 M5-T1 加权公式 `rrf×(1 + w_r·exp(-days/τ) + w_c·conf)` 一致核对。
    /// 语料复用 tie_seed（A 仅 BM25 路 rank1、B 仅向量路 rank1 → 各
    /// rrf = 1/61）；B 被 get 刷新（recency 在场）、A 从未访问（缺失形态）。
    #[tokio::test]
    async fn explain_identity_fused_path() {
        let (lt, _dir, a_id, b_id) = tie_seed_fused(0.9, 0.9).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let _ = lt.get(&b_id).await.unwrap(); // 只触 B

        let hits = lt
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.explain.is_some()), "全部附分解");
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            // 恒等式（1e-5 容差）
            let lhs = e.final_score;
            let rhs = e.rrf * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w);
            assert!(
                (lhs - rhs).abs() < 1e-5,
                "恒等式破坏：{e:?}（final {lhs} vs {rhs}）"
            );
            // final 与命中分一致
            assert!((e.final_score - h.score).abs() < 1e-6);
            // rrf = 两路各 1/61（rank1 + rank1）
            assert!((e.rrf - 1.0 / 61.0).abs() < 1e-6, "rrf 应为 1/61：{e:?}");
        }
        let by = |id: &str| {
            hits.iter()
                .find(|h| h.id == id)
                .unwrap()
                .explain
                .clone()
                .unwrap()
        };
        let (ea, eb) = (by(&a_id), by(&b_id));
        // A：BM25 路 rank1、向量路缺席；从未访问 → recency_boost 缺失
        assert_eq!(ea.bm25_rank, Some(1));
        assert_eq!(ea.vec_rank, None, "A 不在向量路 → 字段缺失");
        assert_eq!(ea.recency_boost, None, "从未访问 → 字段缺失");
        assert!((ea.confidence_w - 0.2 * 0.9).abs() < 1e-6);
        // B：向量路 rank1、BM25 路缺席；刚访问 → boost = w_r·exp(0) = 0.2
        assert_eq!(eb.vec_rank, Some(1));
        assert_eq!(eb.bm25_rank, None, "B 零 BM25 词重叠 → 字段缺失");
        assert!((eb.recency_boost.unwrap() - 0.2).abs() < 1e-6);
        assert!((eb.confidence_w - 0.2 * 0.9).abs() < 1e-6);
        // 手算复核 final（B：1/61×(1+0.2+0.18)；A：1/61×(1+0.18)）
        assert!((eb.final_score - (1.0 / 61.0) * 1.38).abs() < 1e-5);
        assert!((ea.final_score - (1.0 / 61.0) * 1.18).abs() < 1e-5);
    }

    /// 降级路（无 embedder，纯 BM25）：vec_rank 恒缺失；bm25_rank 在场
    /// （BM25 路真序）；从未访问 → recency_boost 缺失；恒等式保持。
    #[tokio::test]
    async fn explain_degraded_pure_bm25_shape() {
        let (lt, _dir, a_id, b_id) = bm25_tie_seed(0.9).await;
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        let _ = lt.get(&b_id).await.unwrap(); // 只触 B

        let hits = lt
            .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 2);
        let mut ranks: Vec<u32> = Vec::new();
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            assert_eq!(e.vec_rank, None, "无 embedder → 向量路字段恒缺失");
            ranks.push(e.bm25_rank.expect("纯 BM25 路 rank 在场"));
            let rhs = e.rrf * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w);
            assert!((e.final_score - rhs).abs() < 1e-5, "恒等式：{e:?}");
            // rrf = 原始 BM25 分（加权前）
            assert!(e.rrf > 0.0);
            assert!((e.confidence_w - 0.2 * 0.9).abs() < 1e-6);
        }
        ranks.sort_unstable();
        assert_eq!(ranks, vec![1, 2], "bm25_rank 覆盖 1..=2（真序）");
        // B（刚访问）反超在前、A（从未访问）recency 缺失
        assert_eq!(hits[0].id, b_id);
        assert_eq!(
            hits.iter()
                .find(|h| h.id == a_id)
                .unwrap()
                .explain
                .as_ref()
                .unwrap()
                .recency_boost,
            None
        );
        assert!((hits[0].explain.as_ref().unwrap().recency_boost.unwrap() - 0.2).abs() < 1e-6);
    }

    /// 权重全 0（门面缺省）：final = rrf = score、recency_boost 缺失、
    /// confidence_w = 0——恒等式平凡成立；无请求（hybrid_search）时
    /// explain 恒 None（wire 零变化）。
    #[tokio::test]
    async fn explain_weights_off_and_default_none() {
        let (lt, _dir, _a, _b) = bm25_tie_seed(0.9).await;
        let hits = lt
            .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 2);
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            assert_eq!(e.recency_boost, None, "因子关 → 缺失");
            assert_eq!(e.confidence_w, 0.0, "w_c=0 → 0（恒在场）");
            assert_eq!(e.vec_rank, None);
            assert!((e.final_score - e.rrf).abs() < 1e-6, "final = rrf");
            assert!((e.final_score - h.score).abs() < 1e-6);
        }
        // 同权重同查询：无 explain 请求 → None（响应形状零变化的数据源）
        let plain = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(plain.iter().all(|h| h.explain.is_none()));
        // id 序与 explain 版一致（分解不改变检索行为）
        assert_eq!(
            plain.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>()
        );
    }

    // ---- M40（三处递延合集）：explain 补 type_w 因子（两路） ----

    /// M40 ①：type_weights 开 + explain=1 → hybrid 路每条命中附 `type_w`
    /// = 与分数乘的 `tw.of(&m.type_)` 同值（B semantic ×2.5、A episodic
    /// ×1）；恒等式扩式 `final = rrf × (1+boost?+cw) × type_w` 逐条锁定。
    #[tokio::test]
    async fn explain_hybrid_road_carries_type_w() {
        let (lt, _dir, a_id, b_id) = type_seed(0.9, 0.9).await;
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights {
                semantic: 2.5,
                ..Default::default()
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 2);
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            assert!(e.type_w.is_some(), "type 非 identity → type_w 在场：{e:?}");
            // 扩式恒等式（1e-5 容差）
            let rhs = e.rrf
                * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w)
                * e.type_w.unwrap_or(1.0);
            assert!(
                (e.final_score - rhs).abs() < 1e-5,
                "扩式恒等式破坏：{e:?}（final {} vs {rhs}）",
                e.final_score
            );
        }
        let by = |id: &str| {
            hits.iter()
                .find(|h| h.id == id)
                .unwrap()
                .explain
                .as_ref()
                .unwrap()
        };
        let (ea, eb) = (by(&a_id), by(&b_id));
        assert!(
            (eb.type_w.unwrap() - 2.5).abs() < 1e-6,
            "B（semantic）type_w = 权重值：{eb:?}"
        );
        assert!(
            (ea.type_w.unwrap() - 1.0).abs() < 1e-6,
            "A（episodic）type_w = 1（未提权）：{ea:?}"
        );
    }

    /// M40 ②：降级路（embedder 缺席）同——纯 BM25 加权段的 explain 分解
    /// 附 `type_w`（与分数乘值同源）；扩式恒等式保持。
    #[tokio::test]
    async fn explain_degraded_road_carries_type_w() {
        let (lt, _dir, a_id, b_id) = pure_bm25_type_seed().await;
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights {
                semantic: 2.5,
                ..Default::default()
            },
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 2);
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            assert_eq!(e.vec_rank, None, "前置：embedder 缺席 → 降级路");
            assert!(
                e.type_w.is_some(),
                "降级路 type 非 identity → type_w 在场：{e:?}"
            );
            let rhs = e.rrf
                * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w)
                * e.type_w.unwrap_or(1.0);
            assert!((e.final_score - rhs).abs() < 1e-5, "扩式恒等式：{e:?}");
        }
        let by = |id: &str| {
            hits.iter()
                .find(|h| h.id == id)
                .unwrap()
                .explain
                .as_ref()
                .unwrap()
        };
        let (ea, eb) = (by(&a_id), by(&b_id));
        assert!(
            (eb.type_w.unwrap() - 2.5).abs() < 1e-6,
            "B（semantic）type_w = 2.5：{eb:?}"
        );
        assert!(
            (ea.type_w.unwrap() - 1.0).abs() < 1e-6,
            "A（episodic）type_w = 1：{ea:?}"
        );
    }

    /// M40 ③：identity + explain → JSON 无 `type_w` 键（零漂移硬门）。
    /// 覆盖两态：未注入（缺省）与显式全 1（进加权分支的 identity 态）；
    /// hybrid 与降级两路各验（早退门与块内短路两形态）。
    #[tokio::test]
    async fn explain_identity_type_w_key_absent() {
        // hybrid 路：缺省（未注入）→ 加权块整体短路
        let (lt, _dir, _, _) = type_seed(0.9, 0.9).await;
        let hits = lt
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            assert_eq!(e.type_w, None, "identity → None：{e:?}");
            let v = serde_json::to_value(e).unwrap();
            assert!(
                v.get("type_w").is_none(),
                "identity：JSON 无 type_w 键（零漂移）：{v}"
            );
        }
        // hybrid 路：显式全 1 + search_weights 开（M40 终审 L-1：进加权
        // 分支的块内 identity 直测——serve 生产缺省 wire 形态〔恒注入权重
        // → 块内 type identity〕的回归锁，identity-vs-identity 对称比对
        // 检不出两侧同变，此相位单独断言键不出现）
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights::default(),
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            assert_eq!(e.type_w, None);
            assert!(serde_json::to_value(e).unwrap().get("type_w").is_none());
        }

        // 降级路：缺省（all_disabled 早退门）与显式全 1（块内 ×1）两态
        let (lt, _dir, _, _) = pure_bm25_type_seed().await;
        let hits = lt
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        for h in &hits {
            assert_eq!(h.explain.as_ref().unwrap().type_w, None);
        }
        lt.apply_search_tuning(SearchTuning {
            type_weights: crate::vector::TypeWeights::default(),
            ..lt.search_tuning()
        });
        let hits = lt
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            assert_eq!(e.type_w, None);
            assert!(serde_json::to_value(e).unwrap().get("type_w").is_none());
        }
    }

    /// B 批⑥：rerank + explain 组合——**rerank 只改序不改分**。精排在场的
    /// explain 分解反映精排前的融合层（bm25_rank/vec_rank/rrf/因子），
    /// reranker 反序改写命中顺序后：恒等式 `final = rrf×(1+boost?+cw)`
    /// 仍锁定、final == score（分值不吃精排）、各路 rank 与无精排版
    /// 逐条一致（M11 Task A 裁定 3 的测试锚定）。
    #[tokio::test]
    async fn explain_identity_survives_rerank_reordering() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // 3 条 BM25 均命中「连接 耗尽」的记忆 + 各自向量（两路均有候选）
        let mut mems: Vec<Memory> = Vec::with_capacity(3);
        for i in 0..3 {
            mems.push(
                lt.add(sem(
                    Some(&format!("排重标题{i}")),
                    &format!("连接耗尽场景记录编号 {i}，内容各不相同"),
                    "personal:hjx",
                ))
                .await
                .unwrap(),
            );
        }
        for (i, m) in mems.iter().enumerate() {
            lt.store
                .upsert_vector(&m.id, 2, &[0.9 - i as f32 * 0.1, 0.15])
                .await
                .unwrap();
            // 预触 recency（两轮检索的 last_accessed_at 信号一致——排除
            // touch 回写对第二轮的因子扰动，锚定"只改序"本身）
            let _ = lt.get(&m.id).await.unwrap();
        }
        let base = spawn_fake_embeddings([0.95, 0.15]);
        lt.set_embedder(Some(embedder_for(&base)));
        lt.apply_search_tuning(SearchTuning {
            search_weights: crate::vector::SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.2,
                recency_tau_days: 30.0,
            },
            ..lt.search_tuning()
        });

        // 第一轮（无 reranker）：融合序 + 每条 explain 快照
        let hits0 = lt
            .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        assert_eq!(hits0.len(), 3);
        let order0: Vec<String> = hits0.iter().map(|h| h.id.clone()).collect();
        let exp0: HashMap<String, HitExplain> = hits0
            .iter()
            .map(|h| (h.id.clone(), h.explain.clone().unwrap()))
            .collect();

        // rerank mock：按请求 texts（融合序）反序返回
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 2, "score": 0.9},
                {"index": 1, "score": 0.5},
                {"index": 0, "score": 0.1},
            ])))
            .expect(1)
            .mount(&server)
            .await;
        lt.set_reranker(Some(
            Reranker::new(&RerankerCfg {
                base_url: server.uri(),
                ..Default::default()
            })
            .unwrap(),
        ));

        let hits = lt
            .hybrid_search_explain("连接 耗尽", &MemFilter::default(), None, 10)
            .await
            .unwrap()
            .hits;
        assert_eq!(hits.len(), 3);

        // 序被精排反序改写
        let order: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(
            order,
            vec![order0[2].as_str(), order0[1].as_str(), order0[0].as_str(),],
            "reranker 应把融合序改写为精排序"
        );

        // 分不改：每条的 score 与无精排版一致（1e-5 容差——两轮间隔的
        // recency 时间衰减在 f32 精度下远小于该容差）
        for h in &hits {
            let e = h.explain.as_ref().unwrap();
            let e0 = exp0.get(&h.id).expect("两轮命中集一致");
            assert!(
                (h.score - e0.final_score).abs() < 1e-5,
                "rerank 不得改分：{} vs {}",
                h.score,
                e0.final_score
            );
            // 恒等式在精排在场时仍锁定（final == score 同锚）
            let rhs = e.rrf * (1.0 + e.recency_boost.unwrap_or(0.0) + e.confidence_w);
            assert!(
                (e.final_score - rhs).abs() < 1e-5,
                "恒等式破坏（rerank 在场）：{e:?}"
            );
            assert!((e.final_score - h.score).abs() < 1e-6);
            // 分解各字段与无精排版逐条一致（rank/rrf/因子都是精排前量）
            assert_eq!(e.bm25_rank, e0.bm25_rank, "bm25_rank 不吃精排");
            assert_eq!(e.vec_rank, e0.vec_rank, "vec_rank 不吃精排");
            assert!(
                (e.rrf - e0.rrf).abs() < 1e-6,
                "rrf 不吃精排：{e:?} vs {e0:?}"
            );
            assert_eq!(e.recency_boost.is_some(), e0.recency_boost.is_some());
            assert!(
                (e.confidence_w - e0.confidence_w).abs() < 1e-6,
                "confidence_w 不吃精排"
            );
        }
        server.verify().await;
    }

    // ---- M13（spec §12.9-1）：hybrid 两路融合前的时间过滤 ----

    /// 纯 BM25 降级路（无 embedder）：界外条目不浮现、闭区间两端恰好
    /// 命中、+08:00 与 Z 同时刻同结果、与行级 ACL 组合 AND、无 time 零漂移。
    #[tokio::test]
    async fn hybrid_time_filter_pure_bm25_path() {
        use crate::backend::{ScopeView, TimeRange};
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // 三条同锚词（「时间锚」）记忆，created_at 严格递增（插入序）
        let early = lt
            .add(sem(None, "时间锚 晚间复盘早于此的正文甲", "team:eng"))
            .await
            .unwrap();
        let mid = lt
            .add(sem(None, "时间锚 午间标记界中正文乙乙", "personal:alice"))
            .await
            .unwrap();
        let late = lt
            .add(sem(None, "时间锚 清晨记录界内正文丙丙", "team:eng"))
            .await
            .unwrap();
        assert!(early.created_at < mid.created_at && mid.created_at < late.created_at);

        let ids_of = |hits: &[crate::index::SearchHit]| -> Vec<String> {
            hits.iter().map(|h| h.id.clone()).collect()
        };

        // since = mid.created_at：闭下界恰好命中乙（甲界外）
        let r = TimeRange::parse_opt(Some(mid.created_at.as_str()), None)
            .unwrap()
            .unwrap();
        let f = MemFilter {
            time: Some(r),
            ..MemFilter::default()
        };
        let got = ids_of(&lt.hybrid_search("时间锚", &f, 10).await.unwrap());
        assert!(!got.contains(&early.id), "界外不浮现：{got:?}");
        assert!(got.contains(&mid.id), "闭下界恰好命中");
        assert!(got.contains(&late.id));

        // until = mid.created_at：闭上界恰好命中乙（丙界外）
        let r = TimeRange::parse_opt(None, Some(mid.created_at.as_str()))
            .unwrap()
            .unwrap();
        let f = MemFilter {
            time: Some(r),
            ..MemFilter::default()
        };
        let got = ids_of(&lt.hybrid_search("时间锚", &f, 10).await.unwrap());
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got.contains(&early.id) && got.contains(&mid.id));

        // 跨时区等价：mid 时刻的 +08:00 表达 → 同结果集
        let cst = chrono::DateTime::parse_from_rfc3339(&mid.created_at)
            .unwrap()
            .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        assert!(cst.ends_with("+08:00"), "前置：+08:00 形态");
        let r_cst = TimeRange::parse_opt(Some(cst.as_str()), None)
            .unwrap()
            .unwrap();
        let f_cst = MemFilter {
            time: Some(r_cst),
            ..MemFilter::default()
        };
        let got_cst = ids_of(&lt.hybrid_search("时间锚", &f_cst, 10).await.unwrap());
        let f_z = MemFilter {
            time: TimeRange::parse_opt(Some(mid.created_at.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let got_z = ids_of(&lt.hybrid_search("时间锚", &f_z, 10).await.unwrap());
        assert_eq!(got_cst, got_z, "+08:00 与 Z 同时刻同结果集");

        // 行级 ACL（bob 视角）+ since：乙(personal:alice) 不可见
        let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let f = MemFilter {
            time: TimeRange::parse_opt(Some(mid.created_at.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let got = ids_of(
            &lt.hybrid_search_visible("时间锚", &f, &view, 10)
                .await
                .unwrap(),
        );
        assert_eq!(got, vec![late.id.clone()], "行级 ACL + 时间 AND：{got:?}");

        // 无 time 零漂移：三条全回
        let got = ids_of(
            &lt.hybrid_search("时间锚", &MemFilter::default(), 10)
                .await
                .unwrap(),
        );
        assert_eq!(got.len(), 3, "{got:?}");
    }

    /// 向量路：BM25 零命中语料下命中只能来自向量召回——时间谓词经
    /// knn 下推（sqlite over-fetch / PG SQL 同语义），界外近邻不浮现、
    /// 界内远邻召回；until 早于一切 → 空；无 time 零漂移（近邻照常浮现）。
    #[tokio::test]
    async fn hybrid_time_filter_vector_path() {
        use crate::backend::TimeRange;
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        // 语料与 QUERY 零词重叠（BM25 路零命中），向量贴近/远离查询
        let early = lt
            .add(sem(None, "白昼巡检填充手册补遗两页", "personal:hjx"))
            .await
            .unwrap();
        lt.store
            .upsert_vector(&early.id, 2, &[0.9, 0.2])
            .await
            .unwrap();
        let qualified = lt
            .add(sem(None, "深夜运维值班手册附录三章", "personal:hjx"))
            .await
            .unwrap();
        lt.store
            .upsert_vector(&qualified.id, 2, &[0.1, 0.99])
            .await
            .unwrap();
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 前置：BM25 路对查询零命中
        assert!(
            lt.search(QUERY, &MemFilter::default(), 10)
                .unwrap()
                .is_empty(),
            "前置失败：语料需与查询零词重叠"
        );

        // since = 合格项 created_at：界外近邻（更早）被剔，命中只剩合格项
        let f = MemFilter {
            time: TimeRange::parse_opt(Some(qualified.created_at.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![qualified.id.as_str()],
            "向量路时间过滤后只剩界内合格项"
        );

        // until 早于一切行 → 空
        let before_all = (chrono::DateTime::parse_from_rfc3339(&early.created_at).unwrap()
            - chrono::TimeDelta::seconds(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let f = MemFilter {
            time: TimeRange::parse_opt(None, Some(before_all.as_str())).unwrap(),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search(QUERY, &f, 10).await.unwrap();
        assert!(hits.is_empty(), "全行界外应空：{hits:?}");

        // 无 time 零漂移：近邻（更贴查询向量）照常经向量路浮现
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2, "{hits:?}");
        assert_eq!(hits[0].id, early.id, "无区间时近邻在前（原语义）");
    }

    /// BM25 路 over-fetch（M13 沿 M10 形状）：60 条同分界外填充 + 1 条
    /// 界内合格（BM25 序第 61 位）——limit=30 时窗口须从 30 扩到
    /// min(200, 3×30)=90 才能召回界内项（同分并列按文档序 = 插入序，
    /// 合格项稳定垫底）。
    #[tokio::test]
    async fn hybrid_time_filter_overfetches_bm25_window() {
        use crate::backend::TimeRange;
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        for i in 0..60 {
            lt.add(sem(
                None,
                &format!("时间扩窗同构正文锚点{i:02}"),
                "team:eng",
            ))
            .await
            .unwrap();
        }
        let qualified = lt
            .add(sem(None, "时间扩窗同构正文锚点合格", "team:eng"))
            .await
            .unwrap();

        let f = MemFilter {
            time: TimeRange::parse_opt(Some(qualified.created_at.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search("时间 扩窗", &f, 30).await.unwrap();
        assert!(
            hits.iter().any(|h| h.id == qualified.id),
            "3× 扩窗后第 61 位界内项可见：{} 条命中",
            hits.len()
        );
        assert_eq!(hits.len(), 1, "界外填充全被剔：{hits:?}");
    }

    /// R1（亚 µs 下界两路同判，fix 回合）：since = 行 created_at + 789ns
    /// 时 BM25 融合前 retain 与向量路 knn 下推一致排除（µs 对齐对照界
    /// 含入）——sqlite 单后端下面内两路同串同判；PG 侧由
    /// `time_range_sub_microsecond_since_consistent_across_backends`
    /// 锁定。
    #[tokio::test]
    async fn hybrid_sub_microsecond_since_same_judgment_both_paths() {
        use crate::backend::TimeRange;
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let fmt_ns = |t: chrono::DateTime<chrono::FixedOffset>| {
            t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };

        // BM25 路（无 embedder）：行 created_at 为 C（任意 ns），界取
        // C+789ns（排除——归一串 ns 精确 > C）与 C 的 µs 下取整（含入——
        // µs 对齐界不受 ceil 影响，闭下界判 C ≥ floorµs(C)）
        let m = lt
            .add(sem(None, "亚微秒双路正文甲锚，内容互异", "personal:hjx"))
            .await
            .unwrap();
        let c = chrono::DateTime::parse_from_rfc3339(&m.created_at).unwrap();
        let above = fmt_ns(c + chrono::TimeDelta::nanoseconds(789));
        let floor_us = fmt_ns(
            c - chrono::TimeDelta::nanoseconds(i64::from(c.timestamp_subsec_nanos() % 1_000)),
        );
        let f_above = MemFilter {
            time: TimeRange::parse_opt(Some(above.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search("甲锚", &f_above, 10).await.unwrap();
        assert!(
            !hits.iter().any(|h| h.id == m.id),
            "BM25 路：since=C+789ns 排除：{hits:?}"
        );
        let f_floor = MemFilter {
            time: TimeRange::parse_opt(Some(floor_us.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search("甲锚", &f_floor, 10).await.unwrap();
        assert_eq!(hits.len(), 1, "µs 对齐界（C 下取整）含入：{hits:?}");
        assert_eq!(hits[0].id, m.id);

        // 向量路（BM25 零命中语料 + embedder）：knn 下推同判
        let qualified = lt
            .add(sem(None, "白昼巡检亚微秒手册补遗两页", "personal:hjx"))
            .await
            .unwrap();
        lt.store
            .upsert_vector(&qualified.id, 2, &[0.1, 0.99])
            .await
            .unwrap();
        let server = query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        // 前置：两行与 QUERY 零词重叠（命中只能来自向量路）
        assert!(
            lt.search(QUERY, &MemFilter::default(), 10)
                .unwrap()
                .is_empty(),
            "前置失败：语料需与查询零词重叠"
        );
        let q = chrono::DateTime::parse_from_rfc3339(&qualified.created_at).unwrap();
        let above_q = fmt_ns(q + chrono::TimeDelta::nanoseconds(789));
        let floor_q = fmt_ns(
            q - chrono::TimeDelta::nanoseconds(i64::from(q.timestamp_subsec_nanos() % 1_000)),
        );
        let f_above = MemFilter {
            time: TimeRange::parse_opt(Some(above_q.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search(QUERY, &f_above, 10).await.unwrap();
        assert!(hits.is_empty(), "向量路：since=行+789ns 同判排除：{hits:?}");
        let f_floor = MemFilter {
            time: TimeRange::parse_opt(Some(floor_q.as_str()), None).unwrap(),
            ..MemFilter::default()
        };
        let hits = lt.hybrid_search(QUERY, &f_floor, 10).await.unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![qualified.id.as_str()],
            "µs 对齐界（行 µs 下取整）向量路含入"
        );
    }

    // ---- M17：BM25 路查询改写（向量路保持原查询） ----

    /// 改写只喂 BM25 路：chat（改写入口）与 embeddings（向量路）的请求体
    /// 都必须是**原查询**，而 BM25 命中只能来自改写产物（文档与原查询零
    /// 词重叠，且无向量行——向量路空手而归不干扰锚定）。请求体逐条检查
    /// （wiremock 重复投递竞态下对"每一条"断言，不数总次数）。
    #[tokio::test]
    async fn rewrite_feeds_bm25_only_vector_leg_keeps_original_query() {
        const Q: &str = "生产环境怎么调优参数";
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let a = lt
            .add(sem(
                None,
                "部署需要 词汇甲 与 词汇乙 两项前置工作",
                "personal:hjx",
            ))
            .await
            .unwrap();
        // 前置：原查询与文档零 BM25 词重叠——命中只能来自改写产物
        assert!(
            lt.search(Q, &MemFilter::default(), 10).unwrap().is_empty(),
            "前置失败：查询与文档存在 BM25 词重叠，语料需换词"
        );
        // 双端点 mock（同 server 分路径应答）：chat 回改写产物，embeddings
        // 回固定二维向量
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"content": "词汇甲 词汇乙"}}]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [0.95, 0.15]}]
            })))
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        lt.set_query_rewriter(Some(
            crate::llm::ChatClient::new(&crate::llm::ChatCfg {
                base_url: server.uri(),
                model: "test-chat-model".into(),
                api_key: None,
                enable_thinking: None,
            })
            .unwrap(),
        ));
        let hits = lt
            .hybrid_search(Q, &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(
            hits.iter().any(|h| h.id == a.id),
            "BM25 路应吃到改写产物（词汇甲/乙）：{hits:?}"
        );
        // 请求体铁证：chat 的 user 消息与 embeddings 的 input 都是原查询
        let reqs = server.received_requests().await.expect("captured requests");
        let (mut chat_bodies, mut embed_bodies) = (0usize, 0usize);
        for r in &reqs {
            let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
            match r.url.path() {
                "/chat/completions" => {
                    chat_bodies += 1;
                    assert_eq!(
                        v["messages"][1]["content"],
                        json!(Q),
                        "改写入口必须吃原查询：{v}"
                    );
                }
                "/embeddings" => {
                    embed_bodies += 1;
                    assert_eq!(v["input"], json!([Q]), "向量路必须吃原查询：{v}");
                }
                other => panic!("意外请求路径：{other}"),
            }
        }
        assert!(chat_bodies >= 1, "改写应实际发生");
        assert!(embed_bodies >= 1, "查询嵌入应实际发生");
    }

    // ---- M21（spec §12.17）：检索图路——RRF 第三路 + fail-closed 邻居浮现 ----

    // ---- M22（spec §12.18，R-M22-2）：edge_weight_floor 图路边门槛 ----

    /// 委托包装（失败注入专用）：touch_accessed 恒 Err（M5-T1 回写降级
    /// 铁则测试）；list_memories 受 `fail_list` 开关控制（M6-B1 reweight
    /// 元数据降级测试——开关闭合后恒 Err，闭合前正常以供 open 装配与
    /// 对照组）；list_entity_aliases 受 `fail_aliases` 开关控制（M57 Part A
    /// search_graph_hits 别名拉取 fail-open 测试，闭合语义同 fail_list）。
    /// knn_ranged 逐调用记录 k（M27 W1 召回窗测试的观察面——
    /// 融合路 knn 下推的 k 即两路 over-fetch 窗宽）。其余全量转发
    /// sqlite 后端。
    /// M57 起 `pub(super)`（结构体与字段）：graph_hits_tests 借用本夹具
    /// 做别名拉取失败注入（跨测试模块共享的失败注入专用件）。
    pub(super) struct TouchFail {
        pub(super) inner: std::sync::Arc<crate::sqlite::SqliteStore>,
        pub(super) fail_list: std::sync::atomic::AtomicBool,
        pub(super) fail_aliases: std::sync::atomic::AtomicBool,
        pub(super) knn_ks: std::sync::Mutex<Vec<usize>>,
    }

    #[async_trait::async_trait]
    impl crate::backend::StoreBackend for TouchFail {
        async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::add_memory(self.inner.as_ref(), m).await
        }
        async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
            crate::backend::StoreBackend::get_memory(self.inner.as_ref(), id).await
        }
        async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
            crate::backend::StoreBackend::get_memory_quiet(self.inner.as_ref(), id).await
        }
        // M57 as-of 历史读（trait 义务——纯转发，毒针面只覆盖 touch/list）
        async fn get_memory_as_of(
            &self,
            id: &str,
            at: &str,
        ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
            crate::backend::StoreBackend::get_memory_as_of(self.inner.as_ref(), id, at).await
        }
        // M64 webhooks 六法（trait 义务——纯转发，毒针面只覆盖 touch/list）
        async fn create_webhook(
            &self,
            url: &str,
            secret: &str,
            kinds: &[String],
        ) -> anyhow::Result<crate::backend::WebhookRecord> {
            crate::backend::StoreBackend::create_webhook(self.inner.as_ref(), url, secret, kinds)
                .await
        }
        async fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
            crate::backend::StoreBackend::list_webhooks(self.inner.as_ref()).await
        }
        async fn update_webhook(
            &self,
            id: &str,
            url: Option<&str>,
            kinds: Option<&[String]>,
            enabled: Option<bool>,
        ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
            crate::backend::StoreBackend::update_webhook(
                self.inner.as_ref(),
                id,
                url,
                kinds,
                enabled,
            )
            .await
        }
        async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
            crate::backend::StoreBackend::delete_webhook(self.inner.as_ref(), id).await
        }
        async fn set_webhook_cursor(
            &self,
            id: &str,
            last_delivered_id: &str,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::set_webhook_cursor(
                self.inner.as_ref(),
                id,
                last_delivered_id,
            )
            .await
        }
        async fn list_events_since(
            &self,
            after_id: &str,
            limit: u32,
        ) -> anyhow::Result<Vec<crate::backend::Event>> {
            crate::backend::StoreBackend::list_events_since(self.inner.as_ref(), after_id, limit)
                .await
        }
        async fn update_memory(
            &self,
            id: &str,
            m: &NewMemory,
            actor: &str,
            reason: &str,
        ) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::update_memory(self.inner.as_ref(), id, m, actor, reason)
                .await
        }
        async fn set_status(
            &self,
            id: &str,
            status: MemoryStatus,
            actor: &str,
            reason: &str,
        ) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::set_status(self.inner.as_ref(), id, status, actor, reason)
                .await
        }
        async fn list_memories(
            &self,
            type_: Option<&[MemoryType]>,
            status: Option<&MemoryStatus>,
            scope: Option<&[String]>,
            not_type: Option<&[MemoryType]>,
            not_scope: Option<&[String]>,
            limit: u32,
            offset: u32,
        ) -> anyhow::Result<Vec<Memory>> {
            if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
                anyhow::bail!("list_memories injected failure (reweight metadata path)");
            }
            crate::backend::StoreBackend::list_memories(
                self.inner.as_ref(),
                type_,
                status,
                scope,
                not_type,
                not_scope,
                limit,
                offset,
            )
            .await
        }
        // M13：trait 扩口（编译期强制补齐）——转发即可，时间语义由内层
        // sqlite 后端承担（本 mock 只注入 touch/list 两类失败）
        async fn list_memories_ranged(
            &self,
            type_: Option<&[MemoryType]>,
            status: Option<&MemoryStatus>,
            scope: Option<&[String]>,
            not_type: Option<&[MemoryType]>,
            not_scope: Option<&[String]>,
            view: Option<&crate::backend::ScopeView>,
            range: Option<&crate::backend::TimeRange>,
            exclude_expired: bool,
            limit: u32,
            offset: u32,
        ) -> anyhow::Result<Vec<Memory>> {
            if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
                anyhow::bail!("list_memories injected failure (reweight metadata path)");
            }
            crate::backend::StoreBackend::list_memories_ranged(
                self.inner.as_ref(),
                type_,
                status,
                scope,
                not_type,
                not_scope,
                view,
                range,
                exclude_expired,
                limit,
                offset,
            )
            .await
        }
        async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
            crate::backend::StoreBackend::list_versions(self.inner.as_ref(), id).await
        }
        async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
            crate::backend::StoreBackend::has_ttl_memories(self.inner.as_ref()).await
        }
        // M96 prospective 四原语（trait 义务——纯转发，毒针面只覆盖
        // touch/list）
        async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
            crate::backend::StoreBackend::list_due_triggers(self.inner.as_ref(), now, batch).await
        }
        async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::fire_due_triggers(self.inner.as_ref(), ids, now).await
        }
        async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::ack_trigger(self.inner.as_ref(), id, actor).await
        }
        async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
            crate::backend::StoreBackend::prospective_stats(self.inner.as_ref(), now).await
        }
        // M96 T7 到期目录原语（trait 义务——纯转发，毒针面只覆盖
        // touch/list）
        async fn list_fired_triggers(
            &self,
            now: &str,
            window_secs: u64,
            scope: Option<&str>,
            limit: u32,
        ) -> anyhow::Result<Vec<Memory>> {
            crate::backend::StoreBackend::list_fired_triggers(
                self.inner.as_ref(),
                now,
                window_secs,
                scope,
                limit,
            )
            .await
        }
        async fn rollback_memory(
            &self,
            id: &str,
            version_no: i64,
            actor: &str,
        ) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::rollback_memory(
                self.inner.as_ref(),
                id,
                version_no,
                actor,
            )
            .await
        }
        // M51：trait 扩口（编译期强制补齐）——转发即可，提案校验链由内层
        // 后端承担（本 mock 只注入 touch/list 两类失败）
        async fn propose_memory_edit(
            &self,
            target_id: &str,
            patch: &ProposalPatch,
        ) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::propose_memory_edit(self.inner.as_ref(), target_id, patch)
                .await
        }
        async fn propose_memory_deprecation(
            &self,
            target_id: &str,
            reason: &str,
        ) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::propose_memory_deprecation(
                self.inner.as_ref(),
                target_id,
                reason,
            )
            .await
        }
        async fn apply_memory_proposal(
            &self,
            proposal_id: &str,
            actor: &str,
            reason: &str,
        ) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::apply_memory_proposal(
                self.inner.as_ref(),
                proposal_id,
                actor,
                reason,
            )
            .await
        }
        // M14：trait 扩口（编译期强制补齐）——转发即可，三态判定与目标
        // 查询由内层后端承担（本 mock 只注入 touch/list 两类失败）
        async fn upsert_transcript_tristate_timed(
            &self,
            t: &NewTranscript,
            at: Option<&str>,
        ) -> anyhow::Result<crate::backend::TranscriptUpsert> {
            crate::backend::StoreBackend::upsert_transcript_tristate_timed(
                self.inner.as_ref(),
                t,
                at,
            )
            .await
        }
        async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
            crate::backend::StoreBackend::memories_by_source_prefix(self.inner.as_ref(), prefix)
                .await
        }
        async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
            crate::backend::StoreBackend::get_transcript(self.inner.as_ref(), id).await
        }
        // M91 T3 段行批量回填（trait 义务——纯转发，毒针面只覆盖 touch/list）
        async fn get_transcripts_by_ids(
            &self,
            ids: &[String],
        ) -> anyhow::Result<Vec<TranscriptRecord>> {
            crate::backend::StoreBackend::get_transcripts_by_ids(self.inner.as_ref(), ids).await
        }
        // M91 T5 段邻查（trait 义务——纯转发）
        async fn transcript_neighbors(
            &self,
            seg_session_id: &str,
            owner: &str,
            machine: &str,
            adjacent: usize,
        ) -> anyhow::Result<Vec<TranscriptRecord>> {
            crate::backend::StoreBackend::transcript_neighbors(
                self.inner.as_ref(),
                seg_session_id,
                owner,
                machine,
                adjacent,
            )
            .await
        }
        async fn latest_transcript_for(
            &self,
            owner: &str,
            machine: &str,
            session_id: &str,
        ) -> anyhow::Result<Option<TranscriptRecord>> {
            crate::backend::StoreBackend::latest_transcript_for(
                self.inner.as_ref(),
                owner,
                machine,
                session_id,
            )
            .await
        }
        async fn unprocessed_transcripts(
            &self,
            after_id: Option<&str>,
            limit: u32,
            include_untrusted: bool,
        ) -> anyhow::Result<Vec<TranscriptRecord>> {
            crate::backend::StoreBackend::unprocessed_transcripts(
                self.inner.as_ref(),
                after_id,
                limit,
                include_untrusted,
            )
            .await
        }
        async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
            crate::backend::StoreBackend::transcript_owners(self.inner.as_ref()).await
        }
        // M91 T6：trait 扩口（编译期强制补齐）——转发即可（毒针面只覆盖
        // touch/list）
        async fn purge_expired_transcripts_ids(
            &self,
            retention_days: u32,
            batch: u32,
            now_rfc3339: &str,
        ) -> anyhow::Result<Vec<String>> {
            crate::backend::StoreBackend::purge_expired_transcripts_ids(
                self.inner.as_ref(),
                retention_days,
                batch,
                now_rfc3339,
            )
            .await
        }
        async fn count_expired_transcripts(
            &self,
            retention_days: u32,
            now_rfc3339: &str,
        ) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::count_expired_transcripts(
                self.inner.as_ref(),
                retention_days,
                now_rfc3339,
            )
            .await
        }
        async fn export_user_data(
            &self,
            username: &str,
        ) -> anyhow::Result<crate::backend::ExportBundle> {
            crate::backend::StoreBackend::export_user_data(self.inner.as_ref(), username).await
        }
        async fn purge_user_data(
            &self,
            username: &str,
            scope: crate::backend::PurgeScope,
            operator: &str,
        ) -> anyhow::Result<crate::backend::PurgeCounts> {
            crate::backend::StoreBackend::purge_user_data(
                self.inner.as_ref(),
                username,
                scope,
                operator,
            )
            .await
        }
        async fn random_active_episodic(&self, n: u32) -> anyhow::Result<Vec<Memory>> {
            crate::backend::StoreBackend::random_active_episodic(self.inner.as_ref(), n).await
        }
        async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
            crate::backend::StoreBackend::recent_active_episodic(self.inner.as_ref(), limit).await
        }
        async fn stale_memories(
            &self,
            older_than_days: u64,
            after: Option<&str>,
            limit: u32,
        ) -> anyhow::Result<Vec<Memory>> {
            crate::backend::StoreBackend::stale_memories(
                self.inner.as_ref(),
                older_than_days,
                after,
                limit,
            )
            .await
        }
        async fn adjust_confidence(&self, id: &str, new_v: f64) -> anyhow::Result<Memory> {
            crate::backend::StoreBackend::adjust_confidence(self.inner.as_ref(), id, new_v).await
        }
        async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
            crate::backend::StoreBackend::get_dream_state(self.inner.as_ref(), key).await
        }
        async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::set_dream_state(self.inner.as_ref(), key, value).await
        }
        // M64 I-3 修复波：attempts kv 清退口（纯转发）
        async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::delete_dream_state(self.inner.as_ref(), key).await
        }
        // M93 T10（trait 义务——纯转发，毒针面只覆盖 touch/list）
        async fn list_dream_state_prefix(
            &self,
            prefix: &str,
        ) -> anyhow::Result<Vec<(String, String)>> {
            crate::backend::StoreBackend::list_dream_state_prefix(self.inner.as_ref(), prefix).await
        }
        // M93 T10（trait 义务——纯转发）
        async fn tombstone_transcript_sessions(
            &self,
            owner: &str,
            machine: &str,
            session_ids: &[String],
            now_rfc3339: &str,
        ) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::tombstone_transcript_sessions(
                self.inner.as_ref(),
                owner,
                machine,
                session_ids,
                now_rfc3339,
            )
            .await
        }
        async fn recent_session_transcripts(
            &self,
            owner: &str,
            limit: u32,
        ) -> anyhow::Result<Vec<TranscriptRecord>> {
            crate::backend::StoreBackend::recent_session_transcripts(
                self.inner.as_ref(),
                owner,
                limit,
            )
            .await
        }
        // M53：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
        // touch/list 两类失败）
        async fn list_transcripts(
            &self,
            filter: &crate::backend::TranscriptFilter,
            limit: u32,
            offset: u32,
        ) -> anyhow::Result<Vec<crate::backend::TranscriptSummary>> {
            crate::backend::StoreBackend::list_transcripts(
                self.inner.as_ref(),
                filter,
                limit,
                offset,
            )
            .await
        }
        async fn get_gen_cache(
            &self,
            cache_key: &str,
        ) -> anyhow::Result<Option<crate::backend::GenCacheRow>> {
            crate::backend::StoreBackend::get_gen_cache(self.inner.as_ref(), cache_key).await
        }
        async fn set_gen_cache(
            &self,
            cache_key: &str,
            payload: &str,
            fingerprint: &str,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::set_gen_cache(
                self.inner.as_ref(),
                cache_key,
                payload,
                fingerprint,
            )
            .await
        }
        async fn list_acl(&self) -> anyhow::Result<Vec<crate::backend::AclRow>> {
            crate::backend::StoreBackend::list_acl(self.inner.as_ref()).await
        }
        async fn set_acl(
            &self,
            scope: &str,
            user: &str,
            role: crate::backend::Role,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::set_acl(self.inner.as_ref(), scope, user, role).await
        }
        async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::delete_acl(self.inner.as_ref(), scope, user).await
        }
        // M44：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
        // touch/list 两类失败）
        async fn list_project_team(&self) -> anyhow::Result<Vec<crate::backend::ProjectTeamRow>> {
            crate::backend::StoreBackend::list_project_team(self.inner.as_ref()).await
        }
        async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::set_project_team(self.inner.as_ref(), project, team).await
        }
        async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::delete_project_team(self.inner.as_ref(), project).await
        }
        // M48：trait 扩口（编译期强制补齐）——转发即可（本 mock 只注入
        // touch/list 两类失败）
        async fn list_team_members(&self) -> anyhow::Result<Vec<crate::backend::TeamMemberRow>> {
            crate::backend::StoreBackend::list_team_members(self.inner.as_ref()).await
        }
        async fn upsert_team_member(
            &self,
            team: &str,
            user: &str,
            role: crate::backend::Role,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::upsert_team_member(self.inner.as_ref(), team, user, role)
                .await
        }
        async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::delete_team_member(self.inner.as_ref(), team, user).await
        }
        async fn list_scope_meta(&self) -> anyhow::Result<Vec<crate::backend::ScopeMetaRow>> {
            crate::backend::StoreBackend::list_scope_meta(self.inner.as_ref()).await
        }
        async fn upsert_scope_meta(
            &self,
            scope: &str,
            visibility: crate::backend::Visibility,
            note: Option<&str>,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::upsert_scope_meta(
                self.inner.as_ref(),
                scope,
                visibility,
                note,
            )
            .await
        }
        async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::delete_scope_meta(self.inner.as_ref(), scope).await
        }
        // M15：users DAO trait 扩口（编译期强制补齐）——纯转发，本 mock 只
        // 注入 touch/list 两类失败
        async fn find_user_by_token_hash(
            &self,
            token_hash: &str,
        ) -> anyhow::Result<Option<crate::backend::UserRecord>> {
            crate::backend::StoreBackend::find_user_by_token_hash(self.inner.as_ref(), token_hash)
                .await
        }
        async fn get_user(
            &self,
            username: &str,
        ) -> anyhow::Result<Option<crate::backend::UserRecord>> {
            crate::backend::StoreBackend::get_user(self.inner.as_ref(), username).await
        }
        async fn list_users(&self) -> anyhow::Result<Vec<crate::backend::UserRecord>> {
            crate::backend::StoreBackend::list_users(self.inner.as_ref()).await
        }
        async fn create_user(
            &self,
            username: &str,
            token_hash: &str,
            is_admin: bool,
            expires_at: Option<&str>,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::create_user(
                self.inner.as_ref(),
                username,
                token_hash,
                is_admin,
                expires_at,
            )
            .await
        }
        async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
            crate::backend::StoreBackend::reset_user_token(
                self.inner.as_ref(),
                username,
                token_hash,
            )
            .await
        }
        // M50：trait 扩口（编译期强制补齐）——转发即可，本 mock 只注入
        // touch/list 两类失败
        async fn issue_token(
            &self,
            username: &str,
            token_hash: &str,
            label: &str,
            expires_at: Option<&str>,
        ) -> anyhow::Result<i64> {
            crate::backend::StoreBackend::issue_token(
                self.inner.as_ref(),
                username,
                token_hash,
                label,
                expires_at,
            )
            .await
        }
        async fn list_tokens(
            &self,
            username: &str,
        ) -> anyhow::Result<Vec<crate::backend::TokenRecord>> {
            crate::backend::StoreBackend::list_tokens(self.inner.as_ref(), username).await
        }
        async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::revoke_token(self.inner.as_ref(), username, id).await
        }
        async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
            crate::backend::StoreBackend::set_user_admin(self.inner.as_ref(), username, is_admin)
                .await
        }
        async fn update_user_profile(
            &self,
            username: &str,
            display_name: Option<&str>,
            email: Option<&str>,
        ) -> anyhow::Result<bool> {
            crate::backend::StoreBackend::update_user_profile(
                self.inner.as_ref(),
                username,
                display_name,
                email,
            )
            .await
        }
        async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
            crate::backend::StoreBackend::set_user_disabled(self.inner.as_ref(), username, disabled)
                .await
        }
        async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
            crate::backend::StoreBackend::disable_user_guard_last_admin(
                self.inner.as_ref(),
                username,
            )
            .await
        }
        async fn delete_user_cascade_guard_last_admin(
            &self,
            username: &str,
        ) -> anyhow::Result<bool> {
            crate::backend::StoreBackend::delete_user_cascade_guard_last_admin(
                self.inner.as_ref(),
                username,
            )
            .await
        }
        // M46：trait 扩口（编译期强制补齐）——转发即可，交接单语义由
        // 内层 sqlite 后端承担（本 mock 只注入 touch/list 两类失败）
        async fn create_handoff(
            &self,
            h: &crate::model::NewHandoff,
        ) -> anyhow::Result<crate::model::HandoffRecord> {
            crate::backend::StoreBackend::create_handoff(self.inner.as_ref(), h).await
        }
        async fn get_handoff(
            &self,
            id: &str,
        ) -> anyhow::Result<Option<crate::model::HandoffRecord>> {
            crate::backend::StoreBackend::get_handoff(self.inner.as_ref(), id).await
        }
        async fn list_handoffs(
            &self,
            user: &str,
            direction: &str,
            statuses: &[crate::model::HandoffStatus],
        ) -> anyhow::Result<Vec<crate::model::HandoffRecord>> {
            crate::backend::StoreBackend::list_handoffs(
                self.inner.as_ref(),
                user,
                direction,
                statuses,
            )
            .await
        }
        async fn list_handoffs_all(
            &self,
            statuses: &[crate::model::HandoffStatus],
        ) -> anyhow::Result<Vec<crate::model::HandoffRecord>> {
            crate::backend::StoreBackend::list_handoffs_all(self.inner.as_ref(), statuses).await
        }
        async fn set_handoff_status(
            &self,
            id: &str,
            to: crate::model::HandoffStatus,
            actor: &str,
        ) -> anyhow::Result<crate::model::HandoffRecord> {
            crate::backend::StoreBackend::set_handoff_status(self.inner.as_ref(), id, to, actor)
                .await
        }
        async fn redirect_handoff(
            &self,
            id: &str,
            new_to_user: &str,
            expect_status: crate::model::HandoffStatus,
            actor: &str,
        ) -> anyhow::Result<crate::model::HandoffRecord> {
            crate::backend::StoreBackend::redirect_handoff(
                self.inner.as_ref(),
                id,
                new_to_user,
                expect_status,
                actor,
            )
            .await
        }
        async fn handoff_reachable(
            &self,
            to_user: &str,
            row_owner: &str,
            machine: &str,
            session_id: &str,
        ) -> anyhow::Result<bool> {
            crate::backend::StoreBackend::handoff_reachable(
                self.inner.as_ref(),
                to_user,
                row_owner,
                machine,
                session_id,
            )
            .await
        }
        // M21：trait 扩口（编译期强制补齐）——转发即可，边语义由内层
        // sqlite 后端承担（本 mock 只注入 touch/list 两类失败）
        async fn edges_for(
            &self,
            ids: &[String],
            hops: u32,
        ) -> anyhow::Result<Vec<crate::backend::Edge>> {
            crate::backend::StoreBackend::edges_for(self.inner.as_ref(), ids, hops).await
        }
        // M23：trait 扩口（图谱面节点元数据批查）——转发即可
        async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
            crate::backend::StoreBackend::memories_by_ids(self.inner.as_ref(), ids).await
        }
        async fn replace_edges(
            &self,
            src_id: &str,
            edges: &[crate::backend::NewEdge],
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::replace_edges(self.inner.as_ref(), src_id, edges).await
        }
        // M46：trait 扩口（编译期强制补齐）——转发即可，实体图谱语义由
        // 内层 sqlite 后端承担
        async fn upsert_entity(
            &self,
            name: &str,
            scope: &str,
            type_: Option<&str>,
        ) -> anyhow::Result<String> {
            crate::backend::StoreBackend::upsert_entity(self.inner.as_ref(), name, scope, type_)
                .await
        }
        async fn entities_for(
            &self,
            scope: &str,
            names: Option<&[String]>,
        ) -> anyhow::Result<Vec<crate::backend::Entity>> {
            crate::backend::StoreBackend::entities_for(self.inner.as_ref(), scope, names).await
        }
        // M93 T6：trait 扩口（编译期强制补齐）——转发即可
        async fn entities_by_ids(
            &self,
            scope: &str,
            ids: &[&str],
        ) -> anyhow::Result<Vec<crate::backend::Entity>> {
            crate::backend::StoreBackend::entities_by_ids(self.inner.as_ref(), scope, ids).await
        }
        async fn insert_relation(
            &self,
            src_id: &str,
            dst_id: &str,
            predicate: &str,
            source_memory_id: &str,
            scope: &str,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::insert_relation(
                self.inner.as_ref(),
                src_id,
                dst_id,
                predicate,
                source_memory_id,
                scope,
            )
            .await
        }
        async fn relations_from_entities(
            &self,
            scope: &str,
            ids: &[String],
            hops: u32,
        ) -> anyhow::Result<Vec<crate::backend::Relation>> {
            crate::backend::StoreBackend::relations_from_entities(
                self.inner.as_ref(),
                scope,
                ids,
                hops,
            )
            .await
        }
        // M57 Part A：trait 扩口（编译期强制补齐）——转发即可，别名三法
        // 语义由内层 sqlite 后端承担
        async fn link_entity_alias(
            &self,
            canonical_id: &str,
            alias: &str,
            scope: &str,
            source: &str,
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::link_entity_alias(
                self.inner.as_ref(),
                canonical_id,
                alias,
                scope,
                source,
            )
            .await
        }
        async fn resolve_entity_alias(
            &self,
            alias: &str,
            scope: &str,
        ) -> anyhow::Result<Option<String>> {
            crate::backend::StoreBackend::resolve_entity_alias(self.inner.as_ref(), alias, scope)
                .await
        }
        async fn list_entity_aliases(
            &self,
            scope: &str,
            names: Option<&[String]>,
        ) -> anyhow::Result<Vec<(String, String)>> {
            // M57 Part A：别名拉取失败注入（search_graph_hits fail-open
            // 测试——闭合语义沿 fail_list 先例）
            if self.fail_aliases.load(std::sync::atomic::Ordering::Relaxed) {
                anyhow::bail!("list_entity_aliases injected failure (alias pull path)");
            }
            crate::backend::StoreBackend::list_entity_aliases(self.inner.as_ref(), scope, names)
                .await
        }
        async fn upsert_vector(
            &self,
            memory_id: &str,
            dim: usize,
            vec: &[f32],
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::upsert_vector(self.inner.as_ref(), memory_id, dim, vec)
                .await
        }
        async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
            crate::backend::StoreBackend::get_all_vectors(self.inner.as_ref()).await
        }
        async fn knn(
            &self,
            query_vec: &[f32],
            k: usize,
            filter: &crate::backend::KnnFilter,
        ) -> anyhow::Result<Vec<(String, f32)>> {
            crate::backend::StoreBackend::knn(self.inner.as_ref(), query_vec, k, filter).await
        }
        // M13：trait 扩口（编译期强制补齐）——转发即可；M27 W1 起先记录
        // k（召回窗观察面）再转发
        async fn knn_ranged(
            &self,
            query_vec: &[f32],
            k: usize,
            filter: &crate::backend::KnnFilter,
            range: Option<&crate::backend::TimeRange>,
        ) -> anyhow::Result<Vec<(String, f32)>> {
            self.knn_ks.lock().unwrap().push(k);
            crate::backend::StoreBackend::knn_ranged(
                self.inner.as_ref(),
                query_vec,
                k,
                filter,
                range,
            )
            .await
        }
        // M91 T1 段向量三法（trait 义务——纯转发，毒针面只覆盖 touch/list）
        async fn transcript_upsert_vec(
            &self,
            transcript_id: &str,
            embedding: &[f32],
        ) -> anyhow::Result<()> {
            crate::backend::StoreBackend::transcript_upsert_vec(
                self.inner.as_ref(),
                transcript_id,
                embedding,
            )
            .await
        }
        async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
            crate::backend::StoreBackend::transcript_delete_vec(self.inner.as_ref(), ids).await
        }
        async fn transcript_knn(
            &self,
            qvec: &[f32],
            k: usize,
            owner: &str,
            range: Option<&crate::backend::TimeRange>,
        ) -> anyhow::Result<Vec<(String, f32)>> {
            crate::backend::StoreBackend::transcript_knn(self.inner.as_ref(), qvec, k, owner, range)
                .await
        }
        async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
            crate::backend::StoreBackend::memories_without_vector(self.inner.as_ref(), limit).await
        }
        async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
            crate::backend::StoreBackend::memories_by_source(self.inner.as_ref(), prefix).await
        }
        async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
            crate::backend::StoreBackend::append_event(self.inner.as_ref(), e).await
        }
        async fn list_recent_events(
            &self,
            limit: u32,
        ) -> anyhow::Result<Vec<(String, String, String, String)>> {
            crate::backend::StoreBackend::list_recent_events(self.inner.as_ref(), limit).await
        }
        async fn stats_counts(&self) -> anyhow::Result<crate::backend::StatsCounts> {
            crate::backend::StoreBackend::stats_counts(self.inner.as_ref()).await
        }
        async fn latest_event_payloads(
            &self,
            kinds: &[String],
        ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
            crate::backend::StoreBackend::latest_event_payloads(self.inner.as_ref(), kinds).await
        }
        // M30-T6：trait 扩口（编译期强制补齐）——转发即可
        async fn list_events_by_kind(
            &self,
            kind: &str,
            limit: u32,
        ) -> anyhow::Result<Vec<crate::backend::Event>> {
            crate::backend::StoreBackend::list_events_by_kind(self.inner.as_ref(), kind, limit)
                .await
        }
        // M86 A4：trait 扩口（编译期强制补齐）——转发即可（毒针面无
        // dream runs 注入）
        async fn list_dream_run_events(
            &self,
            run_id: Option<&str>,
            limit: u32,
        ) -> anyhow::Result<Vec<crate::backend::Event>> {
            crate::backend::StoreBackend::list_dream_run_events(self.inner.as_ref(), run_id, limit)
                .await
        }
        // M86 A3：trait 扩口（编译期强制补齐）——转发即可（毒针面只覆盖
        // touch/list/aliases/knn/vectors，矛盾裁决表无注入面）
        async fn insert_conflict(
            &self,
            c: &crate::model::NewConflict,
        ) -> anyhow::Result<crate::model::ConflictRecord> {
            crate::backend::StoreBackend::insert_conflict(self.inner.as_ref(), c).await
        }
        async fn list_conflicts(
            &self,
            owner: Option<&str>,
            statuses: &[crate::model::ConflictStatus],
            limit: u32,
        ) -> anyhow::Result<Vec<crate::model::ConflictRecord>> {
            crate::backend::StoreBackend::list_conflicts(
                self.inner.as_ref(),
                owner,
                statuses,
                limit,
            )
            .await
        }
        async fn get_conflict(
            &self,
            id: &str,
        ) -> anyhow::Result<Option<crate::model::ConflictRecord>> {
            crate::backend::StoreBackend::get_conflict(self.inner.as_ref(), id).await
        }
        // M86 T4：trait 扩口（编译期强制补齐）——纯转发（毒针面无矛盾
        // 裁决注入面）
        async fn resolve_conflict(
            &self,
            id: &str,
            to: crate::model::ConflictStatus,
            resolution: &str,
            actor: &str,
            abandon: &[String],
            restore: &[String],
            reason: &str,
        ) -> anyhow::Result<crate::model::ConflictResolution> {
            crate::backend::StoreBackend::resolve_conflict(
                self.inner.as_ref(),
                id,
                to,
                resolution,
                actor,
                abandon,
                restore,
                reason,
            )
            .await
        }
        async fn snapshot_to(&self, dst: &std::path::Path) -> anyhow::Result<()> {
            crate::backend::StoreBackend::snapshot_to(self.inner.as_ref(), dst).await
        }
        fn snapshot_suffix(&self) -> &'static str {
            crate::backend::StoreBackend::snapshot_suffix(self.inner.as_ref())
        }
        fn backend_name(&self) -> &'static str {
            crate::backend::StoreBackend::backend_name(self.inner.as_ref())
        }
        // M16：trait 扩口（编译期强制补齐）——转发即可（inner 为 sqlite，
        // 恒 false；bm25_search 用默认 Ok(None)，本 mock 无 BM25 注入面）
        fn bm25_native(&self) -> bool {
            crate::backend::StoreBackend::bm25_native(self.inner.as_ref())
        }
        async fn touch_accessed(&self, _ids: &[String]) -> anyhow::Result<()> {
            anyhow::bail!("touch boom (injected failure)")
        }
    }

    // ---- 用户写入面自动审（governance auto_approve）：add_reviewed 门面 ----

    /// 过阈值臂：pending 落库后 confidence ≥ min_confidence → 自动翻转
    /// Active（actor=auto，reason=auto:confidence≥X，版本链留痕可回滚）
    /// + memories.approved 审计事件（auto: 前缀沿 dream 惯例）；不落
    /// memories.added（已无需人审，added 是介入信号非入库流水）。
    #[tokio::test]
    async fn add_reviewed_auto_approves_above_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let policy = AutoReviewPolicy {
            min_confidence: 0.8,
            conflict_floor: None,
        };
        let mut nm = sem(None, "自动审过阈值的高置信记忆正文样本", "personal:hjx");
        nm.confidence = 0.9;
        nm.status = MemoryStatus::Pending;
        let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
        assert_eq!(m.status, MemoryStatus::Active, "过阈值自动批");
        let vs = lt.versions_of(&m.id).await.unwrap();
        assert_eq!(vs.len(), 1, "自动批落一条版本快照（可回滚安全网）");
        assert_eq!(vs[0].1, "auto", "版本 actor=auto");
        let evs = lt
            .store
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert_eq!(evs.len(), 1, "approved 审计恰一条");
        assert_eq!(evs[0].actor, "auto");
        assert_eq!(evs[0].payload["reason"], "auto:confidence>=0.8");
        assert_eq!(evs[0].payload["memory_id"], m.id);
        let added = lt
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert!(added.is_empty(), "自动批不落 added（介入信号非流水）");
    }

    /// 不过阈值臂：confidence < min_confidence → 留 pending（等人审）+
    /// memories.added 事件——actor 从 personal scope 提取 owner 段
    /// （[`tpointer::owner_of_scope`]），payload 带 memory_id/scope。
    #[tokio::test]
    async fn add_reviewed_below_threshold_stays_pending_with_added_event() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let policy = AutoReviewPolicy {
            min_confidence: 0.8,
            conflict_floor: None,
        };
        let mut nm = sem(None, "不过阈值留人审的记忆正文样本", "personal:hjx");
        nm.confidence = 0.5;
        nm.status = MemoryStatus::Pending;
        let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
        assert_eq!(m.status, MemoryStatus::Pending, "不过阈值留 pending");
        let added = lt
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert_eq!(added.len(), 1, "added 介入事件恰一条");
        assert_eq!(added[0].actor, "hjx", "actor=scope owner 段");
        assert_eq!(added[0].payload["memory_id"], m.id);
        assert_eq!(added[0].payload["scope"], "personal:hjx");
        let approved = lt
            .store
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert!(approved.is_empty(), "未过阈值不落 approved");
    }

    /// 无策略臂：policy None（配置关/CLI 直连形态）→ 恒 pending（M30
    /// 现状零漂移）+ added 介入事件（等人审信号不缺位）。
    #[tokio::test]
    async fn add_reviewed_without_policy_emits_added_event() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut nm = sem(None, "无策略恒留待审的记忆正文样本", "personal:hjx");
        nm.confidence = 0.99;
        nm.status = MemoryStatus::Pending;
        let m = lt.add_reviewed(nm, None).await.unwrap();
        assert_eq!(m.status, MemoryStatus::Pending, "无策略零漂移留 pending");
        let added = lt
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].actor, "hjx");
    }

    /// team scope 臂：非 personal scope 无 owner 段 → added actor 回落
    /// "system"（机身份，沿 INVALIDATE_ACTOR 惯例）。
    #[tokio::test]
    async fn add_reviewed_added_event_team_scope_falls_back_to_system() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let mut nm = sem(None, "team scope 无 owner 段的记忆正文样本", "team:eng");
        nm.confidence = 0.5;
        nm.status = MemoryStatus::Pending;
        lt.add_reviewed(nm, None).await.unwrap();
        let added = lt
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].actor, "system", "非 personal 回落机身份");
        assert_eq!(added[0].payload["scope"], "team:eng");
    }

    /// procedural 豁免臂：procedural 类经 M92 SKILL.md 投影直达 agent
    /// 执行面（事故半径最大）——置信再高也恒留人审，不参与自动批。
    #[tokio::test]
    async fn add_reviewed_procedural_type_exempt_from_auto_approve() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let policy = AutoReviewPolicy {
            min_confidence: 0.8,
            conflict_floor: None,
        };
        let mut nm = sem(None, "技能类记忆豁免自动审的正文样本", "personal:hjx");
        nm.type_ = MemoryType::Procedural;
        nm.confidence = 0.99;
        nm.status = MemoryStatus::Pending;
        let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
        assert_eq!(m.status, MemoryStatus::Pending, "procedural 恒留人审");
        let approved = lt
            .store
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert!(approved.is_empty(), "procedural 不自动批");
        let added = lt
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert_eq!(added.len(), 1, "豁免仍落 added 介入信号");
    }

    /// 矛盾预检 blocked 臂：同 scope 已有高相似 active 行（双胞胎正文）
    /// → BM25 top-1 分数 ≥ conflict_floor → 留人审（高重叠区交人工裁决，
    /// 防高置信投毒绕过矛盾面）。
    #[tokio::test]
    async fn add_reviewed_conflict_precheck_blocks_on_similar_active() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let twin = sem(
            None,
            "分布式锁必须使用红锁算法才能保证强一致性语义",
            "personal:hjx",
        );
        lt.add(twin).await.unwrap();
        let policy = AutoReviewPolicy {
            min_confidence: 0.8,
            conflict_floor: Some(1.0),
        };
        let mut nm = sem(
            None,
            "分布式锁必须使用红锁算法才能保证强一致性语义",
            "personal:hjx",
        );
        nm.confidence = 0.9;
        nm.status = MemoryStatus::Pending;
        lt.add_reviewed(nm, Some(&policy)).await.unwrap();
        let approved = lt
            .store
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert!(approved.is_empty(), "预检命中不自动批");
        let added = lt
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert_eq!(added.len(), 1, "预检命中落 added 留人审");
    }

    /// 矛盾预检 pass 臂：无相似 active 语料 → 预检不拦，照常自动批。
    /// 同时锁自命中排除——新行经 add 已入索引，若不自排/不滤 active，
    /// 自身 top-1 分数必超 floor，自动批永不触发。
    #[tokio::test]
    async fn add_reviewed_conflict_precheck_passes_when_no_similar_active() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let old = sem(None, "每周三下午固定参加团队站会同步进度", "personal:hjx");
        lt.add(old).await.unwrap();
        let policy = AutoReviewPolicy {
            min_confidence: 0.8,
            conflict_floor: Some(1.0),
        };
        let mut nm = sem(None, "量子退火处理器在低温环境运行纠错电路", "personal:hjx");
        nm.confidence = 0.9;
        nm.status = MemoryStatus::Pending;
        let m = lt.add_reviewed(nm, Some(&policy)).await.unwrap();
        assert_eq!(m.status, MemoryStatus::Active, "无相似语料预检放行自动批");
        let added = lt
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert!(added.is_empty());
    }
}

#[cfg(test)]
mod graph_hits_tests {
    use super::{GraphHit, Lingtai, graph_hits_anchor};
    use crate::model::{MemoryStatus, MemoryType, NewMemory};

    const SCOPE: &str = "personal:hjx";

    fn sem(body: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Semantic,
            scope: SCOPE.into(),
            title: None,
            body: body.into(),
            confidence: 0.9,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    /// 两节点一关系的最小图：lingtai →依赖→ postgresql（溯源 = active 记忆）。
    async fn seed_two_node(lt: &Lingtai) -> String {
        let m = lt
            .add(sem("lingtai 的存储依赖 postgresql。"))
            .await
            .unwrap();
        let a = lt
            .store
            .upsert_entity("lingtai", SCOPE, Some("project"))
            .await
            .unwrap();
        let b = lt
            .store
            .upsert_entity("PostgreSQL", SCOPE, None)
            .await
            .unwrap();
        lt.store
            .insert_relation(&a, &b, "依赖", &m.id, SCOPE)
            .await
            .unwrap();
        m.id
    }

    /// 匹配 + 线性化 + 状态标注（含 archived 不滤）：
    /// - 查询 token 命中实体名（双向包含的 name⊃token 侧：查询 "pg"
    ///   命中实体 "pgbouncer" 由 hops 用例覆盖，本例锁 token 原文命中与
    ///   token⊃name（中文无空格整 token 含实体名）两侧）；
    /// - GraphHit 五字段全形 + 归一（查询大写 PostgreSQL 仍命中折叠名）；
    /// - 溯源记忆 archived 后命中仍在、src_status 如实标注。
    #[tokio::test]
    async fn graph_hits_matching_linearization_and_status() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let mem_id = seed_two_node(&lt).await;
        lt.set_entity_graph_query(true, 1);

        // token 原文命中（查询词 == 实体名）+ 大小写折叠
        let hits = lt.search_graph_hits("PostgreSQL", SCOPE, 1).await.unwrap();
        assert_eq!(
            hits,
            vec![GraphHit {
                src_name: "lingtai".into(),
                predicate: "依赖".into(),
                dst_name: "postgresql".into(),
                source_memory_id: mem_id.clone(),
                src_status: "active".into(),
            }],
            "线性化五字段全形（实体名折叠、谓词、溯源 id、active 状态）"
        );

        // token ⊃ name：无空格中文混合 token 内含实体名
        let hits = lt
            .search_graph_hits("怎么部署lingtai服务", SCOPE, 1)
            .await
            .unwrap();
        assert_eq!(
            hits.len(),
            1,
            "整 token 含实体名（互相包含的 token⊃name 侧）"
        );

        // 状态流转不滤：溯源记忆 archived 后命中仍在、src_status 标注
        //（pending 先测——archived 是终态，回 pending 走 rollback 面不重测）
        lt.set_status(&mem_id, MemoryStatus::Pending, "t", "重审")
            .await
            .unwrap();
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(hits[0].src_status, "pending");
        lt.set_status(&mem_id, MemoryStatus::Archived, "t", "审")
            .await
            .unwrap();
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(hits.len(), 1, "实体面不滤状态（archived 如实呈现）");
        assert_eq!(hits[0].src_status, "archived");
    }

    /// hops 语义（1 跳 vs 2 跳子图差）：alpha→beta→gamma 链上以 alpha
    /// 锚定——hops=1 只取直接边；hops=2 追加 beta 的出边；0/越界钳
    /// 制到 [1,2]（与 T1 `ensure_edge_hops`/serve `entity_graph_hops`
    /// 同口径，消费面预钳防各自为政）。顺带锁 name⊃token 方向（查询
    /// "pg" 命中实体 "pgbouncer"——实体名含查询词）。
    #[tokio::test]
    async fn graph_hits_hops_semantics_and_reverse_containment() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m1 = lt.add(sem("alpha 迁移到 beta。")).await.unwrap();
        let m2 = lt.add(sem("beta 又被 gamma 替代。")).await.unwrap();
        let mut ids = Vec::new();
        for name in ["alpha", "beta", "gamma", "pgbouncer"] {
            ids.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        lt.store
            .insert_relation(&ids[0], &ids[1], "迁移到", &m1.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .insert_relation(&ids[1], &ids[2], "被替代", &m2.id, SCOPE)
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 2);

        let one = lt.search_graph_hits("alpha", SCOPE, 1).await.unwrap();
        assert_eq!(one.len(), 1, "1 跳只有直接边 alpha→beta");
        assert_eq!(one[0].dst_name, "beta");

        let two = lt.search_graph_hits("alpha", SCOPE, 2).await.unwrap();
        assert_eq!(two.len(), 2, "2 跳追加 beta→gamma");
        assert!(two.iter().any(|h| h.dst_name == "gamma"));

        // 钳制：0 → 1、99 → 2（不报错，收边语义）
        assert_eq!(
            lt.search_graph_hits("alpha", SCOPE, 0).await.unwrap().len(),
            1,
            "hops=0 钳 1"
        );
        assert_eq!(
            lt.search_graph_hits("alpha", SCOPE, 99)
                .await
                .unwrap()
                .len(),
            2,
            "hops=99 钳 2"
        );

        // name ⊃ token：查询 "pg" 命中实体 "pgbouncer"（无关系 → 空图，
        // 但不报错——锚定实体无邻接是合法空态）
        assert!(
            lt.search_graph_hits("pg", SCOPE, 2)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// 长度门（M47 C-3）：参与互含的 token 与实体名（均归一化后）
    /// `chars().count() >= 2`。三侧锁定：
    /// - ① 单字 token 不命中任何实体名——「与」（「参与度」含之）与
    ///   「a」（「apple」含之）旧口径 name⊃token 命中，门后不锚定；
    /// - ② 单字实体名不参与互含——长 token 内含单字名（「钱包设计」⊃
    ///   「钱」、「rust语言」⊃「r」）旧口径 token⊃name 命中，门后不锚定；
    /// - ③ ≥2 字符两侧匹配不变——「向量的融合结论」整 token 仍内含
    ///   「向量」命中（token⊃name 合法侧，块非空）。
    ///
    /// 每个实体都挂边（环拓扑）保证断言区分度：空图结论只能来自门，
    /// 不可能来自「锚定实体无邻接」的合法空态。
    #[tokio::test]
    async fn graph_hits_length_gate_single_char_sides() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("参与度与apple的钱包正文。")).await.unwrap();
        let mut ids = Vec::new();
        for name in ["参与度", "apple", "钱", "r", "向量"] {
            ids.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        for i in 0..ids.len() {
            let dst = ids[(i + 1) % ids.len()].clone();
            lt.store
                .insert_relation(&ids[i], &dst, "关联", &m.id, SCOPE)
                .await
                .unwrap();
        }
        lt.set_entity_graph_query(true, 1);

        // ① 单字 token：含该字的实体名不再命中
        assert!(
            lt.search_graph_hits("与", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字 token「与」不命中含它的实体名「参与度」"
        );
        assert!(
            lt.search_graph_hits("a", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字母 token「a」不命中含它的实体名「apple」"
        );
        assert!(
            lt.search_graph_hits("与 a", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "纯单字 token 查询整体空"
        );

        // ② 单字实体名：长 token 内含单字名不再命中
        assert!(
            lt.search_graph_hits("钱包设计", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字实体名「钱」不参与互含（token⊃name 侧拦）"
        );
        assert!(
            lt.search_graph_hits("rust语言", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字母实体名「r」不参与互含（token⊃name 侧拦）"
        );

        // ③ ≥2 字符匹配不变：整 token 内含「向量」仍命中（环拓扑下
        //    无向邻接入边 r→向量 + 出边 向量→参与度 恰 2 条——单字
        //    实体 r 作为邻接端点在场是子图遍历语义，门只拦锚定不拦
        //    邻居端点）
        let hits = lt
            .search_graph_hits("向量的融合结论", SCOPE, 1)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2, "≥2 字符互含不受门影响（token⊃name 合法侧）");
        assert!(
            hits.iter()
                .all(|h| h.src_name == "向量" || h.dst_name == "向量")
        );
    }

    /// 宽块回归（M47 C-3 终审 60 条宽块归因——「BM25 与向量的融合结论」
    /// 类查询形态）：单字 token（「与」）与单字实体名（「的」「论」嵌长
    /// token）是宽匹配噪声主源，门后块尺寸收敛——同图同查询，锚定集从
    /// 全部 6 实体（6 边全出）收敛到 3 个 ≥2 字符实体（2 条边），且块内
    /// 无单字实体端点；纯单字 token 查询（「与 的 论」= 与/的/论 实体名
    /// 精确相等形态）恒空。
    #[tokio::test]
    async fn graph_hits_length_gate_wide_block_convergence() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("bm25 与 向量 的 融合 结论。")).await.unwrap();
        let mut legit = Vec::new();
        for name in ["bm25", "向量", "融合结论"] {
            legit.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        lt.store
            .insert_relation(&legit[0], &legit[1], "融合", &m.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .insert_relation(&legit[1], &legit[2], "得出", &m.id, SCOPE)
            .await
            .unwrap();
        // 噪声分量：单字实体自有边（与门判断无关的独立连通分量——
        // 无门口径下被单字 token/嵌名锚定连带出块）
        let mut noise = Vec::new();
        for name in ["与", "的", "论"] {
            noise.push(lt.store.upsert_entity(name, SCOPE, None).await.unwrap());
        }
        lt.store
            .insert_relation(&noise[0], &noise[1], "关联", &m.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .insert_relation(&noise[1], &noise[2], "关联", &m.id, SCOPE)
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // 「X 与 Y 的结论」形态：token = [bm25, 与, 向量的融合结论]
        //（「与」单字被拦；「的」「论」单字实体名嵌长 token 被拦；
        //  bm25/向量/融合结论 三个 ≥2 字符锚定照常）
        let hits = lt
            .search_graph_hits("bm25 与 向量的融合结论", SCOPE, 1)
            .await
            .unwrap();
        assert_eq!(
            hits.len(),
            2,
            "块尺寸收敛：仅 ≥2 字符实体锚定（无门口径 6 实体 6 边全出）"
        );
        for h in &hits {
            assert!(
                h.src_name.chars().count() >= 2 && h.dst_name.chars().count() >= 2,
                "宽块内无单字实体端点：{h:?}"
            );
        }

        // 纯单字 token 查询：与/的/论 实体名精确相等也拦（门判两侧，
        // 不是只判 token 侧）
        assert!(
            lt.search_graph_hits("与 的 论", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字实体名即便 token 精确相等也不出块"
        );
    }

    /// M57 Part A：别名解析进 search_graph_hits（候选名集 = canonical 名
    /// ∪ 别名，wire 零变化）。锁四件事：
    /// - ① 别名命中 → 解析到 canonical_id 进种子（别名无实体行），输出
    ///   三元组仍报 canonical 名——别名只在匹配过程内消化。专设非子串
    ///   别名 "pgsql"（brief 例 "postgres" 是 "postgresql" 的子串，纯
    ///   canonical 互含路径即可命中——单独用它断言会假绿，故作双通道
    ///   旁证不断言主路径）；
    /// - ② wire 形态：GraphHit 穷举五字段构造（加字段编译期即红）+
    ///   三元组两端名 = canonical 名（别名不透出）；
    /// - ③ 种子去重：同一 canonical 经名 + 多别名同时命中 → 单种子 →
    ///   单三元组（不因命中通道数翻倍）；
    /// - ④ canonical 直查不因别名数据在场而漂移（无别名数据 = 现状由
    ///   既有用例全绿锁定，此处锁「有别名数据时 canonical 路径同形」）。
    #[tokio::test]
    async fn graph_hits_alias_resolution_dedup_and_wire() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let mem_id = seed_two_node(&lt).await;
        // postgresql 挂双别名：pgsql（与 canonical 名零互含——别名路径
        // 的唯一命中通道）+ postgres（brief 例形态，与 canonical 名互含）
        let mut pg = lt
            .store
            .entities_for(SCOPE, Some(&["postgresql".to_string()]))
            .await
            .unwrap();
        let pg_id = pg.remove(0).id;
        lt.store
            .link_entity_alias(&pg_id, "pgsql", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.store
            .link_entity_alias(&pg_id, "postgres", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // ① 别名唯一命中通道：token "pgsql" 与 canonical 名零互含
        //    （postgresql ⊅ pgsql 且 pgsql ⊉ postgresql）——命中只能来自
        //    别名条目，且产出 canonical 三元组
        let hits = lt.search_graph_hits("pgsql", SCOPE, 1).await.unwrap();
        assert_eq!(
            hits,
            vec![GraphHit {
                src_name: "lingtai".into(),
                predicate: "依赖".into(),
                dst_name: "postgresql".into(),
                source_memory_id: mem_id.clone(),
                src_status: "active".into(),
            }],
            "别名命中解析到 canonical：五字段全报 canonical 名（穷举构造锁字段数）"
        );

        // ② brief 例形态：token "postgres" 同时命中 canonical 名（名⊃token
        //    侧）与别名条目——双通道同一 canonical，种子去重后仍单三元组
        let hits = lt.search_graph_hits("postgres", SCOPE, 1).await.unwrap();
        assert_eq!(hits.len(), 1, "名 + 别名双通道命中同一 canonical：种子去重");
        assert_eq!(hits[0].dst_name, "postgresql");

        // ③ 三通道（canonical 名 + 双别名）同查询：仍单三元组
        let hits = lt
            .search_graph_hits("postgresql postgres pgsql", SCOPE, 1)
            .await
            .unwrap();
        assert_eq!(
            hits.len(),
            1,
            "canonical 经名 + 多别名重复命中：种子集单 id"
        );

        // ④ canonical 直查与无别名现状同形（别名数据不漂移 canonical 路径）
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(
            hits,
            vec![GraphHit {
                src_name: "lingtai".into(),
                predicate: "依赖".into(),
                dst_name: "postgresql".into(),
                source_memory_id: mem_id,
                src_status: "active".into(),
            }],
            "canonical 直查与既有用例（无别名数据）产出同形"
        );
    }

    /// M57 Part A：长度门沿既有 [`MIN_MATCH_CHARS`] = 2 扩到别名条目——
    /// 单字符别名不参与互含（与既有单字实体名同口径：宽匹配噪声主源）。
    /// canonical 实体挂边保证断言区分度：空图结论只能来自门，不可能来自
    /// 「锚定实体无邻接」的合法空态。
    #[tokio::test]
    async fn graph_hits_alias_length_gate() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("alpha 连接 beta。")).await.unwrap();
        let a = lt.store.upsert_entity("alpha", SCOPE, None).await.unwrap();
        let b = lt.store.upsert_entity("beta", SCOPE, None).await.unwrap();
        lt.store
            .insert_relation(&a, &b, "连接", &m.id, SCOPE)
            .await
            .unwrap();
        // 单字符别名挂 alpha（"z"）：无长度门时 token "zzz" ⊇ "z" 旧口径
        // 会锚定 alpha 出块
        lt.store
            .link_entity_alias(&a, "z", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // 长 token 内含单字别名：token 侧过门、别名条目侧被拦 → 空图
        assert!(
            lt.search_graph_hits("zzz", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字符别名不参与互含（token⊃alias 侧拦）"
        );
        // 单字 token 精确命中单字别名：两侧同门（既有口径——门判两侧）
        assert!(
            lt.search_graph_hits("z", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "单字 token 即便与别名精确相等也不锚定"
        );
        // 对照：canonical 路径不受在场单字别名波及
        let hits = lt.search_graph_hits("alpha", SCOPE, 1).await.unwrap();
        assert_eq!(hits.len(), 1, "canonical 匹配不受别名长度门波及");
        assert_eq!(hits[0].dst_name, "beta");
    }

    /// M89（D3）：`entity_neighborhood` 门面三断言——双 miss `None` /
    /// 别名 seed 解析 canonical（wire 报 canonical 名）/ degree 子图内
    /// 无向计数 + `(name,id)` 确定性序。REST e2e 已细测 handler 面
    /// （404/400/403），此处锁 core 直连面（eval/测试臂的调用路径）。
    #[tokio::test]
    async fn entity_neighborhood_core_facade() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        let m = lt.add(sem("alpha 连接 beta。")).await.unwrap();
        let a = lt.store.upsert_entity("alpha", SCOPE, None).await.unwrap();
        let b = lt.store.upsert_entity("beta", SCOPE, None).await.unwrap();
        lt.store
            .insert_relation(&a, &b, "连接", &m.id, SCOPE)
            .await
            .unwrap();
        lt.store
            .link_entity_alias(&b, "pgbeta", SCOPE, "dream.entity")
            .await
            .unwrap();

        // 双 miss → None（canonical 与别名都不在）
        assert!(
            lt.entity_neighborhood("nosuch", SCOPE, 1)
                .await
                .unwrap()
                .is_none(),
            "双 miss → None"
        );
        // 别名 seed → 解析 canonical beta；节点报 canonical 名、degree=1
        let sub = lt
            .entity_neighborhood("pgbeta", SCOPE, 1)
            .await
            .unwrap()
            .expect("别名解析命中");
        assert_eq!(sub.nodes.len(), 2, "alpha+beta 都在 1 跳域");
        assert_eq!(sub.nodes[0].name, "alpha", "(name,id) 升序首节点");
        assert_eq!(sub.nodes.iter().map(|n| n.degree).sum::<u32>(), 2);
        assert_eq!(sub.edges.len(), 1);
        assert_eq!(sub.edges[0].predicate, "连接");
        assert_eq!(sub.edges[0].source_memory_id, m.id);
        // hops 越界上抛（ensure_edge_hops 域，与 relations_from_entities 同）
        assert!(
            lt.entity_neighborhood("alpha", SCOPE, 3).await.is_err(),
            "hops 越界明确报错"
        );
    }

    /// M57 Part A：别名拉取 fail-open（沿 M47 A-1 降级铁则）——存储抖动
    /// 只丢扩展候选不丢搜索：`list_entity_aliases` 注入失败后别名通道退化
    /// 为空集（Ok 不 Err），canonical 通道照常出块。注入夹具借
    /// hybrid_tests 的 TouchFail（失败注入专用件，M57 起跨测试模块共享）。
    #[tokio::test]
    async fn graph_hits_alias_pull_failure_fail_open() {
        let dir = tempfile::tempdir().unwrap();
        let inner =
            crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let inject = std::sync::Arc::new(crate::hybrid_tests::TouchFail {
            inner: std::sync::Arc::new(inner),
            fail_list: std::sync::atomic::AtomicBool::new(false),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
            knn_ks: Default::default(),
        });
        let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
            .await
            .unwrap();
        // 建图 + 挂别名（fail_aliases 闭合前正常转发——沿 fail_list 先例）
        let mem_id = seed_two_node(&lt).await;
        let mut pg = lt
            .store
            .entities_for(SCOPE, Some(&["postgresql".to_string()]))
            .await
            .unwrap();
        let pg_id = pg.remove(0).id;
        lt.store
            .link_entity_alias(&pg_id, "pgsql", SCOPE, "dream.entity")
            .await
            .unwrap();
        lt.set_entity_graph_query(true, 1);

        // 前置：别名通道正常时 "pgsql" 命中（区别于下方降级空集）
        assert_eq!(
            lt.search_graph_hits("pgsql", SCOPE, 1).await.unwrap().len(),
            1,
            "前置：别名拉取正常时别名通道命中"
        );

        // 注入失败：别名拉取 Err → warn 后按空别名集继续（fail-open）
        inject
            .fail_aliases
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let hits = lt.search_graph_hits("pgsql", SCOPE, 1).await.unwrap();
        assert!(
            hits.is_empty(),
            "fail-open：丢扩展候选（别名通道退化空集）不 Err"
        );

        // canonical 通道不受波及：搜索不丢
        let hits = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(
            hits,
            vec![GraphHit {
                src_name: "lingtai".into(),
                predicate: "依赖".into(),
                dst_name: "postgresql".into(),
                source_memory_id: mem_id,
                src_status: "active".into(),
            }],
            "fail-open 只丢别名扩展候选：canonical 路径照常出块"
        );
    }

    /// 三态门 + scope 语义：disabled 恒空（不触图）；team/project scope
    /// 恒空（R-M47-5 递延裁定——抽取面仅 personal 持有者，消费面同口径
    /// 不扩面）；无匹配/空查询恒空。
    #[tokio::test]
    async fn graph_hits_disabled_team_scope_and_empty_cases() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(dir.path()).unwrap();
        seed_two_node(&lt).await;

        // disabled（缺省）：有数据也恒空
        assert!(
            lt.search_graph_hits("postgresql", SCOPE, 1)
                .await
                .unwrap()
                .is_empty(),
            "缺省关（[dream.entity_graph] enabled=false）恒空图"
        );

        lt.set_entity_graph_query(true, 1);

        // team scope：直接落图的 team 行（绕过 dream 抽取面）也不出图
        let tm = lt
            .add(NewMemory {
                scope: "team:eng".into(),
                body: "团队库正文足够长咯。".into(),
                ..sem("占位")
            })
            .await
            .unwrap();
        let ta = lt
            .store
            .upsert_entity("teamapi", "team:eng", None)
            .await
            .unwrap();
        let tb = lt
            .store
            .upsert_entity("teamdb", "team:eng", None)
            .await
            .unwrap();
        lt.store
            .insert_relation(&ta, &tb, "调用", &tm.id, "team:eng")
            .await
            .unwrap();
        assert!(
            lt.search_graph_hits("teamapi", "team:eng", 1)
                .await
                .unwrap()
                .is_empty(),
            "team scope 恒空图（R-M47-5）"
        );

        // 无匹配 / 空白查询 / 他 personal scope（无数据）
        assert!(
            lt.search_graph_hits("zzz不匹配词", SCOPE, 1)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            lt.search_graph_hits("   ", SCOPE, 1)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(lt.search_graph_hits("", SCOPE, 1).await.unwrap().is_empty());
        assert!(
            lt.search_graph_hits("postgresql", "personal:alice", 1)
                .await
                .unwrap()
                .is_empty(),
            "scope 隔离：他 personal 库不可见（M18）"
        );

        // scope 隔离再证：alice 库有同名实体也不串
        let am = lt
            .add(NewMemory {
                scope: "personal:alice".into(),
                body: "alice 库的同名实体正文呀。".into(),
                ..sem("占位")
            })
            .await
            .unwrap();
        let aa = lt
            .store
            .upsert_entity("postgresql", "personal:alice", None)
            .await
            .unwrap();
        let ab = lt
            .store
            .upsert_entity("sqlite", "personal:alice", None)
            .await
            .unwrap();
        lt.store
            .insert_relation(&aa, &ab, "迁移到", &am.id, "personal:alice")
            .await
            .unwrap();
        let mine = lt.search_graph_hits("postgresql", SCOPE, 1).await.unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].source_memory_id, mem_id_of(&lt, SCOPE).await);
    }

    async fn mem_id_of(lt: &Lingtai, scope: &str) -> String {
        lt.store
            .list_memories(
                None,
                None,
                Some(&[scope.to_string()][..]),
                None,
                None,
                10,
                0,
            )
            .await
            .unwrap()
            .first()
            .unwrap()
            .id
            .clone()
    }

    /// scope 锚定判定（纯函数）：精确 → Some；尾星前缀/无 scope/纯星 → None。
    #[test]
    fn graph_hits_anchor_exact_only() {
        assert_eq!(graph_hits_anchor(None), None);
        assert_eq!(
            graph_hits_anchor(Some("personal:hjx")),
            Some("personal:hjx".to_string())
        );
        assert_eq!(
            graph_hits_anchor(Some("team:eng")),
            Some("team:eng".to_string()),
            "锚定层只判精确性；personal 门在 search_graph_hits 内（分层单点）"
        );
        assert_eq!(
            graph_hits_anchor(Some("personal:hjx*")),
            None,
            "尾星前缀无锚"
        );
        assert_eq!(graph_hits_anchor(Some("*")), None, "纯星防御性无锚");
    }
}
