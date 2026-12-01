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
pub mod index;
pub mod llm;
pub mod mmr;
pub mod model;
pub mod pg;
pub mod reasons;
pub mod redact;
pub mod sqlite;
pub mod timeannot;
pub mod tpointer;
pub mod vector;

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result, anyhow};

use crate::backend::{
    Entity, NewEdge, ReplaceKind, ScopeView, StoreBackend, TranscriptUpsert, VersionRow,
};
use crate::index::{HitExplain, Indexer, MemFilter, SearchHit, TranscriptIndexer};
use crate::model::{
    ConflictAction, ConflictRecord, ConflictSide, ConflictStatus, CoreError, Memory, MemoryStatus,
    NewEvent, NewMemory, NewTranscript, ProposalKind, ProposalPatch, TranscriptRecord,
    proposal_kind_of,
};
use crate::sqlite::SqliteStore;
use crate::vector::{
    Embedder, Reranker, SearchWeights, TypeWeights, recency_boost, rrf_fuse, session_boost,
};

/// hybrid 检索：BM25 与向量两路各自的召回条数（M27 W1 起为槽位
/// [`Lingtai::hybrid_recall`] 的缺省值——`[search] hybrid_recall` 经
/// serve 启动注入 [`Lingtai::set_hybrid_recall`] 覆盖，eval 借此扩窗
/// 扫参；缺省 30 = M2-9 现状逐字节零漂移）。
const HYBRID_RECALL: usize = 30;
/// RRF 融合常数缺省值（业界常用 60；越大两路 rank 差异对分数影响越
/// 平缓）。M12 起经 `[search] rrf_k` 可配（serve 启动注入
/// [`Lingtai::set_rrf_k`] 覆盖；eval 借此扫参校准）。
const RRF_K: u32 = 60;
/// RRF 两路权重缺省值 (w_bm25, w_vec)（M27 W2）：(1.0, 1.0) = 等权
/// RRF（与 M2-9 既有融合逐位一致——零漂移铁则）。A 组实验实证等权
/// RRF 有「双路弱共识挤出单路强命中」缺陷，经 `[search]
/// bm25_road_weight` / `vec_road_weight` 可配（serve 启动注入
/// [`Lingtai::set_road_weights`] 覆盖；eval 借此扫参校准）。
const ROAD_WEIGHTS: (f32, f32) = (1.0, 1.0);
/// reranker 精排窗口（融合序前 N 条送精排）。
const RERANK_TOP: usize = 20;
/// 纯 BM25 加权路径的候选窗上限（M6-B1 钳制）：窗口取
/// `min(max(limit, hybrid_recall 槽位缺省), 本上限)`——既拉足候选供加权可见
/// limit 页之外的条目，又防超大 limit 触发全表扫描与全量元数据加载。
/// 钳制独立于权重（门面缺省全 0 同样生效）。M10-B 起融合路（embedder
/// 在场）的两路 over-fetch recall 同以本上限钳——两路 recall 与纯 BM25
/// 降级路候选窗同口径。
const BM25_WEIGHT_WINDOW_CAP: usize = 200;
/// transcript 通道两路召回窗缺省（M91 T3，spec §1.2：transcript_hits
/// **独立 top_k**，不与 memory 通道共享 limit——分层排序下原文证据层
/// 自带条数闸门；starwingMem 部署值起步）。
const TRANSCRIPT_TOP_K: usize = 20;
/// transcript_hits token 预算缺省（M91 T3，spec §1.2——chars/4 近似逐段
/// 累计，超预算从尾部裁段，对齐 AML textual-v1 尾裁语义）。
const TRANSCRIPT_BUDGET_TOKENS: usize = 16_000;
/// 会话级两级重排权重缺省（M91 T3，spec §1.3-1：段加
/// `w/(60+会话排名)`，starwingMem 部署值 w=0.5 起步——消融定去留）。
const SESSION_WEIGHT: f64 = 0.5;
/// M17 关键词改写指令（首行语义，逐字冻结——R-M60-3：只在其后追加
/// 时间协议段，本段不动）。
const REWRITE_SYS_PROMPT_BASE: &str = "你是中文全文检索的查询改写器。把用户的自然语言问题改写为最适合 BM25 检索的关键词查询：提炼实体、术语与同义关键词，用空格分隔；保留专有名词原文；不解释、不回答问题；至多 20 个词。";

/// M60（R-M60-1）：改写器双产物协议 system prompt——首行关键词（语义
/// 与 M17 逐字同），次行时间协议：`TIME:下界|上界`（RFC3339 带时区
/// 偏移，闭区间；单界留空段）或 `TIME:-`（无时间意图）。now 为服务器
/// 本地时区锚（R-M60-5），LLM 按自然语言惯用语义换算绝对区间。
fn rewriter_sys_prompt(now: &str) -> String {
    format!(
        "{REWRITE_SYS_PROMPT_BASE}\n若问题含时间限定（如「上周」「三天前」「上个月」），在第二行输出换算后的绝对时间区间，格式恰为 TIME:下界|上界——两段均为 RFC3339 带时区偏移、闭区间，单界留空段（如 TIME:2026-11-16T00:00:00+08:00|）；问题无时间限定则第二行恰为 TIME:-。时间表达模糊时宁可放宽区间。当前时刻：{now}。"
    )
}

/// M60（R-M60-1/2）：解析改写产物次行 `TIME:` 协议。严格形态：前缀
/// 大小写敏感、恰一竖线、各段 RFC3339 带时区；任何不合形态或倒挂 →
/// None（fail-open：弃时间档，关键词照用，检索不因时间解析失败而
/// 失败——与 M17 改写失败回落同哲学）。`TIME:-` 与失败同形（None）。
/// R1 修复（I-1，spec §2「多于两行 → 只取前两行」）：次行之后的
/// 啰嗦内容忽略——行中换行 trim 剥不掉，整串解析会让第三行并进段值
/// 而静默弃档，故取首个子行（`lines()` 兼容 `\r\n`）。
fn parse_rewrite_time(line: &str) -> Option<crate::backend::TimeRange> {
    let rest = line.trim().strip_prefix("TIME:")?;
    let rest = rest.lines().next().unwrap_or("");
    if rest == "-" {
        return None;
    }
    let (since, until) = rest.split_once('|')?;
    let since = since.trim();
    let until = until.trim();
    let since = (!since.is_empty()).then_some(since);
    let until = (!until.is_empty()).then_some(until);
    crate::backend::TimeRange::from_rewrite_pair(since, until)
}

/// M14 软失效联动的审计事件 kind（spec §12.10-2）：沿 events 表既有
/// `<域>.<动作>` 命名风格（dream.encode / dream.audit / … / transcript）。
/// M95 终审修复波（R-M95-F-1）转 pub：serve 侧 events 路由 kind 白名单
/// 与 mcp 侧 listen 提取面须与 core 落库 kind 单源对齐（原私有形态迫使
/// 两消费方同串字面量手抄，违「勿手抄字符串」口径）。
pub const INVALIDATE_EVENT_KIND: &str = "memories.invalidated";
/// M30（spec §B1）自动批准生效的审计事件 kind：dream 四管道（encode /
/// merge / upgrade / profile）产出自动批准（status 直接 active 或软删
/// 归档）时照落，payload 带 pipeline / reason（`auto:` 前缀）/ memory_id
/// ——additive 区分人工批准（人工经 /review 的裁决不落本事件）。沿
/// events 表既有 `<域>.<动作>` 命名风格（dream.encode /
/// memories.invalidated / …）。
pub const APPROVED_EVENT_KIND: &str = "memories.approved";
/// 用户写入面自动审（governance auto_approve）的介入信号事件 kind：
/// 仅在**审后仍 pending**的行落（无策略/低于阈值/procedural 豁免/矛盾
/// 预检命中）——added 是「等人审」信号非入库流水，自动批不落（payload
/// 带 memory_id/scope；actor = personal scope owner 段，非 personal
/// 回落 "system" 机身份）。webhook 订阅方收到即确定需要人介入。
pub const ADDED_EVENT_KIND: &str = "memories.added";
// ---- M51 提案审计事件 kind（core 单点收口；serve/dream 不另行定义）----
pub const EVENT_MEMORY_EDIT_PROPOSED: &str = "memory.edit_proposed";
pub const EVENT_MEMORY_EDIT_APPLIED: &str = "memory.edit_applied";
pub const EVENT_MEMORY_DEPRECATE_PROPOSED: &str = "memory.deprecate_proposed";
pub const EVENT_MEMORY_DEPRECATE_APPLIED: &str = "memory.deprecate_applied";
/// （M52）检索反馈信号事件 kind（采集面唯一写入门面 `Lingtai::feedback`）。
pub const EVENT_MEMORY_FEEDBACK: &str = "memory.feedback";
/// （M86 A3，spec 2026-11-28）矛盾记录落表事件 kind：dream 两分支
/// （audit_write new_suspect / audit unverifiable）置 Conflict 后追加落
/// conflicts 行时照落，payload 带 `conflict_id`/`left`/`right`/`kind`
/// （additive 四键；right 单侧形态显式 null）。沿 events 表既有
/// `<域>.<动作>` 命名风格（dream.encode / memories.approved / …）。
pub const CONFLICT_OPENED_EVENT_KIND: &str = "conflicts.opened";
/// （M86 A3，T4）矛盾裁决终态事件 kind：门面 [`Lingtai::resolve_conflict`]
/// 单点落（REST `POST /api/conflicts/{id}/resolve` 的后端），payload 四键
/// additive：`conflict_id`/`action`（confirm|dismiss）/`keep`
/// （left|right；单侧 confirm 与 dismiss 显式 null）/`actor`（M80 口径
/// `human:<user>`，无鉴权回落既有 fallback）。失败仅 warn 不炸响应——
/// 行与记忆迁移已事务提交，事件是审计旁路（conflicts.opened 同款容错）。
pub const CONFLICT_RESOLVED_EVENT_KIND: &str = "conflicts.resolved";
/// 联动失效的系统身份（R-M14-2）：沿 human:/dream/sync: 惯例的 actor
/// 常量——重捕获是 capture 子系统的机器行为，非人工编辑。
const INVALIDATE_ACTOR: &str = "capture";
/// 审计事件 payload 中 memory_ids 的截断上限（防大失效面撑爆 payload；
/// 溢出条数以 `overflow` 计数字段补全信息量）。
const INVALIDATE_EVENT_IDS_MAX: usize = 100;

/// backfill 报告（[`Lingtai::backfill_embeddings`] 的产物，
/// REST `POST /api/admin/embed-backfill` 原样透出）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackfillReport {
    pub embedded: usize,
    pub errors: usize,
}

/// explain 检索结果（M17）：命中 + 带外信息（`rewritten_query` 仅在
/// 改写器在场时 Some——REST `/api/search?explain=1` 顶层字段后端）。
/// M60 带外：`rewritten_time` = 改写器产出的时间窗解析产物；None =
/// 改写器缺席/无时间意图（`TIME:-`）/解析失败（fail-open 弃时间档）；
/// **呈现态 ≠ 过滤生效态**——显式 since/until 在场时改写时间不覆盖
/// （R-M60-4 显式优先），带外仍如实呈现解析产物而过滤未生效。
#[derive(Debug, Clone)]
pub struct ExplainOutcome {
    pub hits: Vec<SearchHit>,
    pub rewritten_query: Option<String>,
    pub rewritten_time: Option<crate::backend::TimeRange>,
}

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

/// transcript 通道命中（M91 T3，spec §1.2 返回面包络的核心侧形态）：
/// 检索单位 = ingest 段（`-wNNN`），`session_id` 为段行原生字段全形
/// （`{会话键}-wNNN`）；`at` = 事件时间（`TranscriptRecord.at`，R-M91-6）；
/// `snippet` = content 前 200 字符（`TranscriptSummary.excerpt` 同口径）；
/// `score` = 通道内 RRF 融合分 + 会话级加成（[`vector::session_boost`]）。
/// REST `/api/search` additive 键 `transcript_hits` 与 MCP mem_search 包络
/// 的渲染源（T4 消费；serialize 供 wire 投影）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct TranscriptHit {
    pub id: String,
    pub session_id: String,
    pub score: f32,
    pub at: String,
    pub agent: String,
    pub project: String,
    pub snippet: String,
    /// 邻段（M91 T5 `adjacent_w`）：同会话 ±w 相邻段按 w 升序随附——
    /// 不占 top_k 名额、score 恒 0（非检索命中）；超预算先裁（与
    /// 「截断先丢原文块」同向）。空（`adjacent_w = 0` / 无相邻段 /
    /// 预算耗尽）→ wire 投影 skip 空 Vec（键缺席，additive 语义）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub adjacent: Vec<TranscriptHit>,
}

/// M60 改写双产物（BM25 关键词 + 时间档）的跨通道共享形态（M91 T4
/// 控制器裁定：**同请求双通道只做一次 LLM 改写、产物双消费**——
/// memories 通道 [`Lingtai::hybrid_search_outcome`] /
/// [`Lingtai::hybrid_search_explain`] 产出带外产物，transcript 通道
/// [`Lingtai::transcript_search`] 的 `pre_rewrite` 形参消费）。`None`
/// 语义与 [`Lingtai::rewrite_for_bm25`] 同源：改写器缺席 / 早退未调。
pub type RewriteProduct = (String, Option<crate::backend::TimeRange>);

/// 核心门面。
pub struct Lingtai {
    pub store: Arc<dyn StoreBackend>,
    pub index: Indexer,
    /// 段全文索引（M91 T2，transcripts 一等检索面的 BM25 通道）：
    /// sqlite 全链路 / PG tantivy 逃生舱的段检索本体（`data_dir/
    /// transcripts-index/`，与 memories 的 `index/` 平级独立目录——独立
    /// tantivy 文件锁）；pg_search 形态为内存空索引占位（段检索走
    /// [`StoreBackend::transcript_bm25_native`]，[`Indexer`] 同款降级形态）。
    /// 守卫 [`TranscriptIndexer::indexable`]（R-M91-3/7）在写入面收口。
    pub t_index: TranscriptIndexer,
    data_dir: PathBuf,
    /// 嵌入器（None = 向量召回关闭）。Lingtai 常被 Arc 共享，运行期由
    /// serve 启动注入 → interior mutability；读取时克隆快照，不跨 await 持锁。
    embedder: RwLock<Option<Embedder>>,
    /// 精排器（None = 不精排，条件启用：仅 [llm.reranker] 配置时注入）。
    reranker: RwLock<Option<Reranker>>,
    /// 查询改写器（M17，`[search] query_rewrite` + `[llm.chat]`）：注入后
    /// 混合检索 BM25 路先经 LLM 改写（向量路保持原查询）；None = 关。
    query_rewriter: RwLock<Option<crate::llm::ChatClient>>,
    /// 检索加权（M5-T1）：缺省全 0 = 关闭（行为与 M2-9 完全一致）；
    /// serve 启动按 `[search]` 注入（M12 校准落定 serve 缺省 0.1/0/τ30，
    /// spec §12.8-1——eval 矩阵见 README 调优指南）。
    search_weights: RwLock<SearchWeights>,
    /// type 路由权重（M36，spec §A3，`[search.type_weights]`）：缺省
    /// [`TypeWeights::default`] = 全 1 identity（未注入时检索行为与
    /// M36 前逐字节一致）；serve 启动注入。加权语义：type_w 在既有
    /// 加权循环内、`1.0 + b + cw` 乘完后再乘（见
    /// [`TypeWeights`]）。
    type_weights: RwLock<TypeWeights>,
    /// RRF 融合常数 k（M12，`[search] rrf_k`）：缺省 [`RRF_K`] = 60；
    /// serve 启动注入覆盖（eval 扫参通路）。0 钳 1。
    rrf_k: RwLock<u32>,
    /// RRF 两路权重 (w_bm25, w_vec)（M27 W2，`[search]
    /// bm25_road_weight` / `vec_road_weight`）：缺省
    /// [`ROAD_WEIGHTS`] = (1.0, 1.0) = 等权 RRF（融合输出与 M2-9
    /// 现状逐位一致——零漂移铁则）；0 = 该路零贡献（条目仍入池分
    /// 恒 0）；负值注入时钳 0。serve 启动注入，eval 借此扫参校准
    /// （A 组实验：等权 RRF 双路弱共识挤出单路强命中）。
    road_weights: RwLock<(f32, f32)>,
    /// reranker 精排窗口（`[search] rerank_top`，缺省 [`RERANK_TOP`]
    /// = 20 = M2-9 现状逐字节零漂移）：融合序前 N 条送精排——r@N 之外
    /// 的命中不受精排保护（LOCOMO 实证 r@20 与窗口同界即窗外天花板）；
    /// serve 启动注入，eval 借此扩窗扫参。0 钳 1。
    rerank_top: RwLock<usize>,
    /// rerank 精排文本上下文开关（M27 W6，`[search] rerank_context`）：
    /// 缺省 false = 精排文本 = [`Self::embed_text`] 产出（现状逐字节
    /// 零漂移）；true 时精排文本追加 `\n[YYYY-MM-DD] tags: …`（日期源
    /// M35 起为**事件时间**——[`Self::event_date_of`] 回溯记忆 `lt:t:`
    /// 指针的 transcript `at`，非记忆行时间；LOCOMO 实证 reranker 无
    /// 时间元数据即无从判时序新旧）。serve 启动注入。
    rerank_meta: RwLock<bool>,
    /// 查询改写双路开关（M27 W3，`[search] query_rewrite_roads`）：缺省
    /// false = 向量路嵌入输入保持原查询（M17 现状逐字节零漂移）；true
    /// 时向量路同吃 BM25 改写产物（A 组实验：改写 +7.6% 全来自单路，
    /// 改写产物对嵌入也贴近陈述句形态）。serve 启动注入。
    rewrite_both: RwLock<bool>,
    /// hybrid 两路召回条数（M27 W1，`[search] hybrid_recall`）：缺省
    /// [`HYBRID_RECALL`] = 30 = 现状逐字节零漂移（A 组实证召回窗 100
    /// 双臂负收益，作为提升杠杆证伪——收编为可配键）；serve 启动注入，
    /// eval 借此扩窗扫参。0 钳 1。
    hybrid_recall: RwLock<usize>,
    /// MMR 多样性选择 λ（M44 T1，spec §12.40，`[search] mmr_lambda`）：
    /// 缺省 0 = 整段短路（检索路径逐字节不变——零漂移铁门）；大于 0 时
    /// hybrid 管线尾段（rerank 后、截断前）对加权窗
    /// （min(BM25_WEIGHT_WINDOW_CAP, limit×4)）做 MMR 选择出 limit 条
    /// （[`mmr::select`]——相关度与多样性均取 cosine（spec 公式两项
    /// 同域，λ 与纸上标定同语义——T2 读数驱动返工）；cross-topic
    /// 第二主题不再被同簇挤出 top-N）。无 embedder 的纯 BM25 降级路
    /// 不走该段（短路零漂移）。serve 启动注入；core setter 钳 [0,1]
    /// 防御直连调用方。
    mmr_lambda: RwLock<f64>,
    /// transcripts 段检索通道总开关（M91 T3，spec §1.4 `[search]
    /// transcript_enabled`）：缺省 **false** = [`Lingtai::transcript_search`]
    /// 恒空返回（REST/MCP 面零新键——既有检索行为零漂移铁则）；serve
    /// 启动注入。读取时克隆快照，不跨 await 持锁。
    transcript_enabled: RwLock<bool>,
    /// 会话级两级重排权重 w（M91 T3，`[search] session_weight`）：段分加
    /// `w/(60+会话排名)`——会话得分 = 会话内融合分最高的前 5 段之和
    /// （spec §1.3-1，starwingMem 部署值起步）。缺省
    /// [`SESSION_WEIGHT`] = 0.5；0 = 关；负/NaN 钳 0（setter 单点）。
    session_weight: RwLock<f64>,
    /// transcript 通道两路召回窗（M91 T3，`[search] transcript_top_k`）：
    /// 缺省 [`TRANSCRIPT_TOP_K`] = 20（spec §1.2——transcript_hits 独立
    /// top_k，不与 memory 通道共享 limit）；0 钳 1。serve 启动注入。
    transcript_top_k: RwLock<usize>,
    /// transcript_hits token 预算（M91 T3，`[search]
    /// transcript_budget_tokens`）：snippet chars/4 近似逐段累计，超预算
    /// 从尾部裁段（AML textual-v1 尾裁语义，首段保底）。缺省
    /// [`TRANSCRIPT_BUDGET_TOKENS`] = 16_000。serve 启动注入。
    transcript_budget_tokens: RwLock<usize>,
    /// 邻段扩展窗（M91 T5，`[search] adjacent_w`）：`transcript_search`
    /// 入选每段随附同会话 `w ± adjacent_w` 相邻段（`TranscriptHit::
    /// adjacent`，不占 top_k 名额；超预算先裁邻段——与「截断先丢
    /// 原文块」同向）。缺省 **0 = 不扩**（零漂移铁则——REST/MCP 面
    /// adjacent 键恒缺席）；serve 启动注入。读取时克隆快照，不跨
    /// await 持锁。
    adjacent_w: RwLock<usize>,
    /// transcript snippet 渲染模式（M91 T8c，R-M91-15，`[search]
    /// transcript_render`）：缺省 [`timeannot::TranscriptRender::Full`]
    /// = 现行三件套渲染（框架标签 + 日期前缀 + 相对标注——零漂移）；
    /// plain = 裸 snippet 三剥（消融跑数分离渲染增益）。serve 启动
    /// 注入；REST `/api/search` 与 MCP direct 面拼 `transcript_hits`
    /// 包络时读本槽（配置单点）。读取时克隆快照，不跨 await 持锁。
    transcript_render: RwLock<timeannot::TranscriptRender>,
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

/// 用户写入面自动审策略（governance auto_approve，缺省缺省 = 关——
/// M12 `[governance] require_approval` 同款 opt-in 模式，缺省零漂移）。
/// 由 serve 从 `[governance]` 配置构建，经 [`DirectBackend`](crate 不知情
/// ——见 serve 接线) 注入 [`Lingtai::add_reviewed`]；dream/promote/capture
/// 各有自身路由语义，不消费本策略。
#[derive(Debug, Clone, PartialEq)]
pub struct AutoReviewPolicy {
    /// 置信度阈值：confidence ≥ 该值才可能自动批（procedural 恒豁免）。
    pub min_confidence: f64,
    /// 矛盾预检 BM25 floor：Some(x) 时同 scope top-1（排除自命中）分数
    /// ≥ x → 留人审；None = 预检关。BM25 分数未归一，经验校准靠 stats
    /// 自动批质量三键回流。
    pub conflict_floor: Option<f64>,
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

    /// 组装：以库为源重建索引（损坏清缓存重试一次 / 仍败降内存空索引 /
    /// 锁被占直报错），挂 embedder/reranker 空槽。两个开门面路径
    /// （sqlite 同步 / 后端注入 async）共用。M91 T2 起段索引
    /// （[`TranscriptIndexer`]）同款独立收口（`transcripts-index/` 自有
    /// 目录与文件锁——段索引损坏的清缓存重试不牵连 memories 索引，
    /// 两索引的降级互不影响）。
    fn assemble(
        data_dir: &Path,
        store: Arc<dyn StoreBackend>,
        mems: Vec<Memory>,
        segs: Vec<TranscriptRecord>,
    ) -> Result<Lingtai> {
        let index_dir = data_dir.join("index");
        // M6-B2：清扫上一进程强退可能留下的快照 .tmp 残留（rename 原子性
        // 保证正式名不受影响，残留只占空间；失败仅 warn 不阻断启动）
        sweep_snapshot_tmp(data_dir);

        // M16（spec §12.12-4）：引擎内置 BM25（pg_search）模式下 tantivy
        // Indexer 不再被写入也不被查询（仅存在）——内存空索引占位（不建
        // 目录、不抢文件锁、不全量重建）；检索走
        // [`StoreBackend::bm25_search`]，写入由 PG 侧索引即时维护。
        let index = if store.bm25_native() {
            Indexer::create_in_ram()?
        } else {
            match Self::open_index_dir(&index_dir, &mems) {
                Ok(index) => index,
                Err(first) => {
                    if is_index_lock_held(&first) {
                        return Err(anyhow!(
                            "another lingtai instance appears to be running on data dir {} \
                             (tantivy index lock at {} is held); stop it before opening \
                             this data dir again",
                            data_dir.display(),
                            index_dir.display(),
                        ));
                    }
                    tracing::warn!(error = %first, index_dir = %index_dir.display(),
                        "index open/rebuild failed; index dir is only a cache — wiping it and retrying once");
                    let _ = std::fs::remove_dir_all(&index_dir);
                    match Self::open_index_dir(&index_dir, &mems) {
                        Ok(index) => index,
                        Err(second) => {
                            if is_index_lock_held(&second) {
                                return Err(anyhow!(
                                    "another lingtai instance appears to be running on data dir {} \
                                     (tantivy index lock at {} is held); stop it before opening \
                                     this data dir again",
                                    data_dir.display(),
                                    index_dir.display(),
                                ));
                            }
                            tracing::warn!(error = %second, index_dir = %index_dir.display(),
                                "index still unusable after retry; continuing with in-RAM empty index                              (search returns no hits; get/export/snapshot unaffected)");
                            Indexer::create_in_ram()?
                        }
                    }
                }
            }
        };
        // M91 T2：段索引同款收口（memories index 块的段面同构——降级
        // 语义逐条对齐：pg_search 形态内存占位 / 损坏清缓存重试一次 /
        // 锁被占直报错 / 仍败降内存空索引）
        let t_index_dir = data_dir.join("transcripts-index");
        let t_index = if store.bm25_native() {
            TranscriptIndexer::create_in_ram()?
        } else {
            match Self::open_transcript_index_dir(&t_index_dir, &segs) {
                Ok(t) => t,
                Err(first) => {
                    if is_index_lock_held(&first) {
                        return Err(anyhow!(
                            "another lingtai instance appears to be running on data dir {} \
                             (tantivy transcript index lock at {} is held); stop it before opening \
                             this data dir again",
                            data_dir.display(),
                            t_index_dir.display(),
                        ));
                    }
                    tracing::warn!(error = %first, index_dir = %t_index_dir.display(),
                        "transcript index open/rebuild failed; index dir is only a cache — wiping it and retrying once");
                    let _ = std::fs::remove_dir_all(&t_index_dir);
                    match Self::open_transcript_index_dir(&t_index_dir, &segs) {
                        Ok(t) => t,
                        Err(second) => {
                            if is_index_lock_held(&second) {
                                return Err(anyhow!(
                                    "another lingtai instance appears to be running on data dir {} \
                                     (tantivy transcript index lock at {} is held); stop it before opening \
                                     this data dir again",
                                    data_dir.display(),
                                    t_index_dir.display(),
                                ));
                            }
                            tracing::warn!(error = %second, index_dir = %t_index_dir.display(),
                                "transcript index still unusable after retry; continuing with in-RAM empty index                              (segment search returns no hits)");
                            TranscriptIndexer::create_in_ram()?
                        }
                    }
                }
            }
        };
        Ok(Lingtai {
            store: store.clone(),
            index,
            t_index,
            data_dir: data_dir.to_path_buf(),
            embedder: RwLock::new(None),
            reranker: RwLock::new(None),
            query_rewriter: RwLock::new(None),
            search_weights: RwLock::new(SearchWeights::default()),
            type_weights: RwLock::new(TypeWeights::default()),
            rrf_k: RwLock::new(RRF_K),
            road_weights: RwLock::new(ROAD_WEIGHTS),
            rerank_top: RwLock::new(RERANK_TOP),
            rerank_meta: RwLock::new(false),
            rewrite_both: RwLock::new(false),
            hybrid_recall: RwLock::new(HYBRID_RECALL),
            mmr_lambda: RwLock::new(0.0),
            // M91 T3：transcripts 段检索通道缺省关（enabled=false——
            // [search] transcript_enabled 缺省一致的零漂移态；其余三键
            // 缺省 = spec §1.2/§1.3-1 起步值）
            transcript_enabled: RwLock::new(false),
            session_weight: RwLock::new(SESSION_WEIGHT),
            transcript_top_k: RwLock::new(TRANSCRIPT_TOP_K),
            transcript_budget_tokens: RwLock::new(TRANSCRIPT_BUDGET_TOKENS),
            // M91 T5：邻段扩展缺省 0 = 不扩（[search] adjacent_w 缺省一致
            // 的零漂移态——opt-in 键）
            adjacent_w: RwLock::new(0),
            // M91 T8c：渲染模式缺省 full = 现行三件套渲染（[search]
            // transcript_render 缺省一致的零漂移态）
            transcript_render: RwLock::new(timeannot::TranscriptRender::default()),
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

    /// 新增记忆：先落底账（事实源），再进索引；索引失败仅记 warn，不阻断写入。
    /// M16（spec §12.12-4）：引擎内置 BM25（pg_search）模式下 tantivy 写入
    /// 跳过（`bm25_native` 门控——PG 侧索引随 INSERT 即时可见，写路径零改动）。
    /// M85（R-M85-3，快审 F4 修复）：expires_at 归一**下沉本单点**——任何
    /// 调用方（direct/rest 面、dream、未来 import 路径）进 store 前恒经
    /// [`normalize_expires_at`]（RFC3339 → UTC Z 纳秒定长串，非法 Invalid
    /// fail-fast 不静默落永续），双后端落库串同形（字典序比较与
    /// `e > now` retain 的口径前提；PG 侧绑定为自产物解析必成）。
    /// M96（T4，R-M96-T1a）：trigger_at 归一同单点（[`normalize_trigger_at`]
    /// ——expires_at F4 同款）——REST/MCP 写入口（direct/rest/dream/import）
    /// 进 store 前恒归一，sqlite due 谓词 `trigger_at <= now` 的 TEXT 字典序
    /// 同秒偏斜消除 + 双后端入参形态统一；非法 Invalid fail-fast 不静默落
    /// 普通记忆。fired_at 纯透传（存储层 fire 独占落账 / 导入还原本家导出
    /// 值已归一往返保形）。
    pub async fn add(&self, m: NewMemory) -> Result<Memory> {
        let m = match m.expires_at {
            None => m,
            Some(raw) => {
                let normalized = crate::backend::normalize_expires_at(&raw)?;
                NewMemory {
                    expires_at: Some(normalized),
                    ..m
                }
            }
        };
        let m = match m.trigger_at {
            None => m,
            Some(raw) => {
                let normalized = crate::backend::normalize_trigger_at(&raw)?;
                NewMemory {
                    trigger_at: Some(normalized),
                    ..m
                }
            }
        };
        let mem = self.store.add_memory(&m).await?;
        if self.store.bm25_native() {
            return Ok(mem);
        }
        if let Err(e) = self.index.add(&mem) {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "index add failed; index dir is a cache and will be rebuilt on next open");
        }
        Ok(mem)
    }

    /// 用户写入面自动审（governance auto_approve，M30 审核队列的置信阈值
    /// 通道）：落库走 [`Self::add`] 单点（expires_at 归一 + 索引同步复用），
    /// 仅对**落 pending 的行**判定——dream 四管道出生即 active 的行零涉入
    ///（零漂移）。判定序：
    /// 1. 无 policy → 留 pending 落 `memories.added` 介入事件（等人审信号）；
    /// 2. **procedural 豁免**：经 M92 SKILL.md 投影直达 agent 执行面，事故
    ///    半径最大——恒留人审不自动批；
    /// 3. confidence < min_confidence → 留 pending 落 added；
    /// 4. 矛盾预检（conflict_floor Some 时）：同 scope BM25 top-1（排除
    ///    自命中——[`Self::add`] 已索引本行）分数 ≥ floor → 留 pending 落
    ///    added（与库高重叠区域交人工裁决，防高置信投毒绕过矛盾面）；
    ///    BM25 分数未归一，floor 由运营者配置校准（stats 自动批质量三键
    ///    供回流调参）；嵌入未配置不影响本预检（BM25 恒在场）。
    /// 5. 通过 → [`Self::set_status`] 翻 Active（actor=auto，reason=
    ///    `auto:confidence≥X` 沿 dream auto: 前缀惯例；版本链快照留痕
    ///    可回滚——安全网不破）+ `memories.approved` 审计（payload 带阈值
    ///    与 confidence，决策可复演；不落 added）。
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
        if mem.type_ == crate::model::MemoryType::Procedural {
            self.audit_memory_added(&mem).await;
            return Ok(mem);
        }
        if mem.confidence >= p.min_confidence {
            // 矛盾预检（M12 同款 opt-in 旋钮的判据二）：同 scope active 库
            // BM25 top-5 对照——自命中排除（body 原文查询必中自身）+
            // status=Active 双保险；分数 ≥ floor → 高重叠区留人审。检索
            // 失败 fail-open 放行（质量信号非权限面，索引故障不阻断写入；
            // 与「索引是可重建缓存」哲学同源）。
            if let Some(floor) = p.conflict_floor {
                let f = crate::index::MemFilter {
                    scope: Some(vec![mem.scope.clone()]),
                    status: Some(MemoryStatus::Active),
                    ..Default::default()
                };
                if let Ok(hits) = self.bm25_search(&mem.body, &f, 5).await {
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
            let active = self
                .set_status(&mem.id, MemoryStatus::Active, "auto", &reason)
                .await?;
            self.audit_event(
                APPROVED_EVENT_KIND,
                "auto",
                serde_json::json!({
                    "memory_id": mem.id,
                    "reason": reason,
                    "confidence": mem.confidence,
                }),
            )
            .await;
            return Ok(active);
        }
        self.audit_memory_added(&mem).await;
        Ok(mem)
    }

    /// `memories.added` 介入事件（审后仍 pending 的行）：actor = personal
    /// scope 的 owner 段（[`tpointer::owner_of_scope`]），非 personal
    /// （team/project）回落 "system" 机身份——沿
    /// [`INVALIDATE_ACTOR`] 的机身份惯例；失败仅 warn（审计非门闩）。
    async fn audit_memory_added(&self, mem: &Memory) {
        let actor = crate::tpointer::owner_of_scope(&mem.scope).unwrap_or("system");
        self.audit_event(
            ADDED_EVENT_KIND,
            actor,
            serde_json::json!({
                "memory_id": mem.id,
                "scope": mem.scope,
            }),
        )
        .await;
    }

    /// 编辑记忆：store 整体更新（旧行快照入版本链）成功后同步索引。
    /// 索引失败仅记 warn 不回滚（R-M2-4：索引是可重建缓存，下次 open 全量重建）。
    pub async fn update(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        let mem = self.store.update_memory(id, m, actor, reason).await?;
        self.sync_index(&mem);
        Ok(mem)
    }

    /// 翻转状态（错误记忆永不删除，只翻转）：store 落定后同步索引，
    /// conflict/archived 即时对检索不可见（R-M2-4）。
    /// M51 R-M51-3：提案批准流单点——pending 提案行 × target=Active
    /// 三条件齐才走 apply 分支（返回目标行）；其余转换走既有路径零漂移。
    pub async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        // （M51 R-M51-3）提案批准流单点：pending 提案行 × target=Active →
        // 单事务 apply（返回目标行）；其余转换走既有路径零漂移。
        if status == MemoryStatus::Active {
            if let Some(p) = self.store.get_memory_quiet(id).await? {
                if p.status == MemoryStatus::Pending {
                    if let Some((kind, _)) = proposal_kind_of(&p.sources) {
                        let apply_reason = match kind {
                            ProposalKind::Edit => reasons::EDIT_PROPOSAL_APPLY,
                            ProposalKind::Deprecate => reasons::DEPRECATE_PROPOSAL_APPLY,
                        };
                        let mem = self
                            .store
                            .apply_memory_proposal(id, actor, apply_reason)
                            .await?;
                        if kind == ProposalKind::Edit {
                            // R-M2-7 对称落点：内容变更重嵌，失败仅 warn
                            if let Err(e) = self.embed_memory(&mem.id).await {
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
                        self.sync_index(&mem);
                        return Ok(mem);
                    }
                }
            }
        }
        let mem = self.store.set_status(id, status, actor, reason).await?;
        self.sync_index(&mem);
        Ok(mem)
    }

    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1）
    /// 成功后同步索引，检索命中即时还原为快照内容。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        let mem = self.store.rollback_memory(id, version_no, actor).await?;
        self.sync_index(&mem);
        Ok(mem)
    }

    /// （M51）edit 提案：store 落提案行 + 审计事件（失败仅 warn 不炸响应
    /// ——提案已持久，如实返回；spec §3）。
    pub async fn propose_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
        actor: &str,
        reason: &str,
    ) -> Result<Memory> {
        let proposal = self.store.propose_memory_edit(target_id, patch).await?;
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

    /// （M51）deprecate 提案：reason 兼作提案 body 与审计 payload。
    pub async fn propose_deprecate(
        &self,
        target_id: &str,
        reason: &str,
        actor: &str,
    ) -> Result<Memory> {
        let proposal = self
            .store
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

    /// （M52 spec §4）检索反馈信号：枚举校验 → 目标在场兜底 → events
    /// 落库（additive，kind=memory.feedback）。采集失败如实 Err——反馈是
    /// 本操作主目的（与 M51 审计 warn-not-fail 口径不同）。
    pub async fn feedback(
        &self,
        memory_id: &str,
        signal: &str,
        query: Option<&str>,
        actor: &str,
    ) -> Result<()> {
        if signal != "adopted" && signal != "rejected" {
            return Err(CoreError::Invalid(format!(
                "signal must be \"adopted\" or \"rejected\", got {signal:?}"
            ))
            .into());
        }
        if self.store.get_memory_quiet(memory_id).await?.is_none() {
            return Err(CoreError::NotFound(format!("memory {memory_id}")).into());
        }
        let payload = serde_json::json!({
            "memory_id": memory_id,
            "signal": signal,
            "query": query,
        });
        self.store
            .append_event(&NewEvent {
                kind: EVENT_MEMORY_FEEDBACK.to_string(),
                actor: actor.to_string(),
                payload,
            })
            .await?;
        Ok(())
    }

    /// （M86 A4）设置 dream run 上下文（scheduler 轮首调用）：此后经
    /// [`Self::append_event`] 门面写入的事件 payload 自动附 `run_id`
    /// additive 键（payload 已含显式 `run_id` 时不覆盖——or_insert 语义）。
    pub fn set_dream_run_context(&self, run_id: &str) {
        *self.run_context.write().unwrap() = Some(run_id.to_string());
    }

    /// （M86 A4）清除 dream run 上下文（scheduler 轮尾调用）：清除后
    /// 门面事件回到无 `run_id` 键（与 CLI 直跑路径 / 历史事件同态——
    /// tick 间隙的调度器外事件不归属任何 run）。
    pub fn clear_dream_run_context(&self) {
        *self.run_context.write().unwrap() = None;
    }

    /// （M86 A4）run 上下文读数快照（观测/测试面；克隆不持锁）。
    pub fn dream_run_context(&self) -> Option<String> {
        self.run_context.read().unwrap().clone()
    }

    /// （M86 A4，spec 2026-11-28）事件门面：
    /// [`StoreBackend::append_event`] 的 `run_id` 注入单点。dream 十
    /// pass 事件（含 pass 内的 conflicts.opened / memories.approved 等
    /// 追加事件）经本方法写入——[`Self::dream_run_context`] 在位时自动
    /// 向 payload 注 `run_id` additive 键；None（缺省 / 已 clear）或
    /// payload 已含显式键 → 原样透传（零漂移）。**门面外直写 store 的
    /// 既有路径**（login / ingest / retention / webhook / mem_feedback
    /// 等用户触发面）不经本方法——不带 run 键，与历史行为逐字节一致。
    /// 非对象 payload 直通不注入（dream 事件 payload 恒为对象，现无
    /// 此形态调用方——防御口径记 T5 报告）。
    pub async fn append_event(&self, ev: NewEvent) -> Result<String> {
        let mut ev = ev;
        if let Some(run_id) = self.dream_run_context() {
            if let Some(obj) = ev.payload.as_object_mut() {
                obj.entry("run_id").or_insert(serde_json::json!(run_id));
            }
        }
        self.store.append_event(&ev).await
    }

    /// （M86 A3，T4）矛盾裁决门面：人工裁决终态**单点**（REST
    /// `POST /api/conflicts/{id}/resolve` 的后端；未来 CLI/UI 同走此口）。
    /// 四分支状态机（`action` × 矛盾对形态）：
    /// - **双侧 confirm**（`right_id` 在场，必带 `keep`）：keep=left 弃
    ///   right / keep=right 弃 left——被弃侧走既有 archived 链（旧行快照
    ///   入版本链，reason = `conflict resolved by <actor>: keep <kept_id>`
    ///   ——可回滚），kept 侧 Conflict 态恢复 active（本就 active 幂等
    ///   跳过，DAO 判定）；
    /// - **单侧 confirm**（right NULL）：裁决对象即 left（T3 审查背书的
    ///   `right.unwrap_or(left)` 统一式）——恢复 active，无弃置；
    /// - **dismiss**：误报——在场两侧 Conflict 态恢复 active，行 →
    ///   dismissed。
    ///
    /// keep 形态对合（`Invalid` → 400）：双侧 confirm 缺 keep / 单侧
    /// confirm 带 keep / dismiss 带 keep 均拒——**keep 在场 ⟺ confirm ∧
    /// 双侧**（静默忽略会掩盖调用方把单侧当双侧的建模错误，T4 设计
    /// 裁定）。行与记忆态由 DAO 单事务落定（已裁决再裁 / 目标记忆态
    /// 不符 → `IllegalTransition`，serve 409 两形态）；成功后逐行同步
    /// 检索索引（archived/conflict 即时对检索不可见，R-M2-4）+ 落
    /// [`CONFLICT_RESOLVED_EVENT_KIND`] 审计事件（warn-not-fail）。
    /// 返回终态行（serve 原样透出）。
    pub async fn resolve_conflict(
        &self,
        id: &str,
        action: ConflictAction,
        keep: Option<ConflictSide>,
        actor: &str,
    ) -> Result<ConflictRecord> {
        let row = self
            .store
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
            .resolve_conflict(id, to, &resolution, actor, &abandon, &restore, &reason)
            .await?;
        for m in &outcome.migrated {
            self.sync_index(m);
        }
        self.audit_event(
            CONFLICT_RESOLVED_EVENT_KIND,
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

    /// 审计事件写（失败仅 warn——提案/apply 已持久，审计是安全网非门闩；
    /// 失败可 grep 计数）。async 形态（M51 裁定）：门面方法本就 async，
    /// `futures::executor::block_on` 在 tokio 线程上有 panic 面——两调用点
    /// 直接 `.await`。
    async fn audit_event(&self, kind: &str, actor: &str, payload: serde_json::Value) {
        let ev = NewEvent {
            kind: kind.to_string(),
            actor: actor.to_string(),
            payload,
        };
        if let Err(e) = self.store.append_event(&ev).await {
            tracing::warn!(kind = %kind, error = %e, "proposal audit event write failed");
        }
    }

    /// 版本链（version_no, actor, reason, at），按 version_no 升序。
    pub async fn versions_of(&self, id: &str) -> Result<Vec<VersionRow>> {
        self.store.list_versions(id).await
    }

    /// M14（spec §12.10-2，R-M14-2/R-M14-3）：会话回退的软失效联动——
    /// Rewrite 重捕获后把旧 source 记忆批量置 conflict（Zep Fact
    /// Invalidation 式软失效：不删除，版本链留完整快照可回滚）。
    ///
    /// 目标**双查询**（R-M14-3，并集去重）：
    /// a) 精确旧格式 [`crate::model::legacy_transcript_source`]（由被替换
    ///    旧记录构造，覆盖 M14 前存量产物，不迁移不受扰）；
    /// b) 新格式前缀 `lt:t:<machine>:<session_id>:`（覆盖 M14 内容寻址
    ///    产物，任意 hash16）。
    /// 并集中 status ∈ {pending, active} 者逐条 [`Self::set_status`] 置
    /// conflict（reason = `transcript rewritten: session re-captured
    /// (machine=<m>, session=<s>)`，actor = `capture`；索引同步——conflict
    /// 即时对检索不可见）；**已 conflict 跳过**（幂等——连续 Rewrite 重报
    /// 不堆 memory_versions）；**archived 不动**。命中 > 0 落审计事件
    /// [`INVALIDATE_EVENT_KIND`] 一条（payload：machine/session 标识 +
    /// memory_ids 截断 [`INVALIDATE_EVENT_IDS_MAX`] + overflow 计数；
    /// 零命中不落事件）。返回本次实际失效条数。
    ///
    /// **不含 Rewrite 判定与开关**：三态由
    /// [`crate::backend::StoreBackend::upsert_transcript_tristate`] 返回，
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
        // 双查询（BTreeMap 按 id 去重并保 id 升序确定序）
        let exact = crate::model::legacy_transcript_source(old);
        let prefix = format!("lt:t:{}:{}:", old.machine, old.session_id);
        // owner 归属过滤（M18）：default = 共享租户不滤（M14 全量命中）；
        // 具名 owner 仅本人 personal 库及其项目子树（跨租户指针命中跳过）
        let owner_scope = if old.owner == "default" {
            None
        } else {
            // personal:<owner> 与 dream 侧 encode::scope_of_owner 的具名分支
            // 同一映射（core 不 import dream，注释交叉引用防映射漂移）
            Some(format!("personal:{}", old.owner))
        };
        // M32 终审 Important-1：具名 owner 命中面 = base 精确 ∪ `base:`
        // 前缀子树（三段 `personal:<owner>:<project>` 产物同属本人库树，
        // 与 dream encode 判重扩段同款口径）——精确等值会漏软失效；
        // default（None）不滤，M14 全量命中零漂移
        let owner_subtree = owner_scope.as_deref().map(|s| format!("{s}:"));
        let in_owner_tree = |m: &Memory| {
            match (owner_scope.as_deref(), owner_subtree.as_deref()) {
                (None, _) => true,
                (Some(s), Some(sub)) => m.scope == s || m.scope.starts_with(sub),
                (Some(_), None) => false, // 不可达：subtree 随 owner_scope 派生
            }
        };
        let mut targets: BTreeMap<String, Memory> = BTreeMap::new();
        for key in [&exact, &prefix] {
            for m in self.store.memories_by_source_prefix(key).await? {
                if !in_owner_tree(&m) {
                    continue;
                }
                targets.insert(m.id.clone(), m);
            }
        }

        let reason = format!(
            "transcript rewritten: session re-captured (machine={}, session={})",
            old.machine, old.session_id
        );
        let mut invalidated: Vec<String> = Vec::new();
        for (id, m) in targets {
            match m.status {
                // 仅 pending/active 失效；conflict 跳过（幂等）、archived 不动
                MemoryStatus::Pending | MemoryStatus::Active => {
                    let mem = self
                        .store
                        .set_status(&id, MemoryStatus::Conflict, INVALIDATE_ACTOR, &reason)
                        .await?;
                    self.sync_index(&mem);
                    invalidated.push(id);
                }
                MemoryStatus::Conflict | MemoryStatus::Archived => {}
            }
        }
        if invalidated.is_empty() {
            return Ok(0);
        }
        // 事件审计一条（payload 截断 100 + 溢出计数 + machine/session 标识）
        let listed = invalidated.len().min(INVALIDATE_EVENT_IDS_MAX);
        let payload = serde_json::json!({
            "machine": old.machine,
            "session": old.session_id,
            "memory_ids": invalidated[..listed],
            "overflow": invalidated.len() - listed,
        });
        self.store
            .append_event(&NewEvent {
                kind: INVALIDATE_EVENT_KIND.to_string(),
                actor: INVALIDATE_ACTOR.to_string(),
                payload,
            })
            .await?;
        Ok(invalidated.len())
    }

    /// M14（spec §12.10-4）：注入 Rewrite 软失效联动开关。serve 启动按
    /// `[dream] invalidate_on_rewrite` 配置调用（缺省 true 与本字段缺省
    /// 一致——零注入时行为即缺省开）；消费点 [`Self::capture_transcript`]
    /// （开关随门面实例走，MCP DirectBackend 无 serve 配置也同语义）。
    pub fn set_invalidate_on_rewrite(&self, on: bool) {
        self.invalidate_on_rewrite
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// M14（spec §12.10-1/2，Task B 接线）：**capture 写入面的 transcript
    /// 落库单点**——三态 upsert（[`StoreBackend::upsert_transcript_tristate`]）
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
        if t.owner.trim().is_empty() {
            return Err(crate::model::CoreError::Invalid(
                "transcript owner must not be empty; fill it from identity resolution (R-M18-1)"
                    .into(),
            )
            .into());
        }
        if let Some(a) = at {
            if chrono::DateTime::parse_from_rfc3339(a).is_err() {
                return Err(crate::model::CoreError::Invalid(format!(
                    "transcript at must be RFC3339, got {a:?} \
                     (event-time fidelity: reject instead of wall-clock fallback)"
                ))
                .into());
            }
        }
        let up = self.store.upsert_transcript_tristate_timed(t, at).await?;
        if let Some((old, ReplaceKind::Rewrite)) = &up.replaced {
            if self
                .invalidate_on_rewrite
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                let n = self.invalidate_transcript_memories(old).await?;
                tracing::info!(
                    machine = %old.machine,
                    session = %old.session_id,
                    invalidated = n,
                    "capture: transcript rewritten; session memories soft-invalidated (M14)"
                );
            }
        }
        // M91 T6（R-M91-4）：写路径索引联动——单点收口在 capture（REST
        // /api/capture、MCP mem_capture、ingest 调度、POST /api/transcripts
        // 全部经此，等价单点）。upsert 是 DELETE+INSERT 每次生成新 ULID：
        // 旧行（Unchanged/Growth/Rewrite 三态皆然）物理删除后，其段向量行
        // （sqlite 无 FK 不自愈）与 tantivy 段文档（进程内漂移，重启 rebuild
        // 才收敛）都会以孤儿形态持续命中检索——先出索引再入新行。失败仅
        // warn 不阻断（向量/索引是可重建缓存，底账已提交是事实源——
        // [`Self::sync_index`] 同哲学）。
        if let Some((old, _)) = &up.replaced {
            if let Err(e) = self.deindex_transcript(&old.id).await {
                tracing::warn!(
                    transcript_id = %old.id,
                    error = %e,
                    "capture: rotated-out segment deindex failed (rebuildable cache)"
                );
            }
        }
        if let Err(e) = self.index_transcript(&up.record).await {
            tracing::warn!(
                transcript_id = %up.record.id,
                error = %e,
                "capture: segment index failed (rebuildable cache)"
            );
        }
        Ok(up)
    }

    /// （M91 T6，R-M91-4）段入索引：embed content →
    /// [`StoreBackend::transcript_upsert_vec`] + [`TranscriptIndexer::add`]。
    /// [`TranscriptIndexer::indexable`] 守卫（R-M91-3/7）内置——非可索引段
    /// （untrusted / docs 键域 `-p` 分量）向量与文档**双跳过**（隔离的是
    /// 检索召回：段向量行同样会被 `transcript_knn` 召回，不能只挡文档）。
    /// embedder 缺席 = 向量路空转（`Ok(())`——纯 BM25 降级，降级铁则）；
    /// 嵌入/向量写失败上抛 `Err`（调用方 capture 路径 warn 降级）；tantivy
    /// 段文档写入失败仅 warn（[`Self::sync_index`] 同款——索引是可重建
    /// 缓存），pg_search 形态（`bm25_native`）整段跳过（内存占位索引，
    /// 段检索走引擎内置通道）。
    pub async fn index_transcript(&self, t: &TranscriptRecord) -> anyhow::Result<()> {
        if !TranscriptIndexer::indexable(t) {
            return Ok(());
        }
        let embedder = self.embedder.read().unwrap().clone();
        if let Some(embedder) = embedder {
            let vec = embedder
                .0
                .embed(&[t.content.as_str()])
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("embeddings response empty for transcript {}", t.id))?;
            self.store.transcript_upsert_vec(&t.id, &vec).await?;
        }
        if !self.store.bm25_native() {
            if let Err(e) = self.t_index.add(t) {
                tracing::warn!(
                    transcript_id = %t.id,
                    error = %e,
                    "segment index doc add failed; index is a cache and will be rebuilt on next open"
                );
            }
        }
        Ok(())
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
        self.store.transcript_delete_vec(&[id]).await?;
        self.t_index.delete(&[id]);
        Ok(())
    }

    /// 索引单条同步：replace 失败仅告警（缓存可重建），不影响底账事实。
    /// M16（spec §12.12-4）：引擎内置 BM25（pg_search）模式下 tantivy 写入
    /// 跳过（`bm25_native` 门控——`add` 同款；本口覆盖 update/set_status/
    /// rollback/invalidate 全部变更路径）。
    fn sync_index(&self, mem: &Memory) {
        if self.store.bm25_native() {
            return;
        }
        if let Err(e) = self.index.replace(mem) {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "index replace failed; index dir is a cache and will be rebuilt on next open");
        }
    }

    /// 按 id 读取记忆（命中时顺带刷新 last_accessed_at）。
    pub async fn get(&self, id: &str) -> Result<Option<Memory>> {
        self.store.get_memory(id).await
    }

    /// BM25 检索。入口把 limit 钳制为 ≥1（Indexer::search 在 limit=0 时会 panic）。
    /// M1 契约面：恒本地 tantivy [`Indexer::search`]——M16 起 hybrid 面
    /// （[`Self::hybrid_search`] 系）才分路引擎内置 BM25（见
    /// [`Self::bm25_channel`]）；pg_search 形态下本同步口不再是有服务的
    /// 检索路径（tantivy 为空索引），行为上返回空命中。M86 A2：本口
    /// 不经门面回填，`sources` 恒空——溯源指针消费走 hybrid 检索面。
    pub fn search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
        self.index.search(q, f, limit.max(1))
    }

    /// BM25 检索（async 通道形态，M16，spec §12.12-2）：走 [`Self::bm25_channel`]
    /// 单一接线点——引擎内置通道（pg_search 形态）优先，None 回落本地
    /// tantivy（sqlite 全链路 / PG tantivy 逃生舱，行为 = 同步 [`Self::search`]
    /// 逐字节一致）。消费方是 dream upgrade/merge 的相似检索（pg_search
    /// 形态下 tantivy 不被查询——同步 M1 契约口在该形态为空索引，dream
    /// 的检索语义须走本口）；hybrid 面两分路内部同源。
    ///
    /// M45（R-M45-1）：本口是 **body 原文查询的安全入口**——tantivy
    /// 回落轨改走 [`crate::index::Indexer::search_lenient`]（DSL 炸样本
    /// 严格解析 Err 时 lenient 挽救：坏子句摘除、合法子句保留），M43
    /// 实证 209 次 `neighbor retrieval failed` 的同类根因（merge 退化路 /
    /// upgrade 主路）单点关死。REST 检索面（hybrid/pure）与同步契约口
    /// [`Self::search`] 不受波及（用户键入查询的严格 400 语义不动）。
    /// M86 A2：dream 相似检索消费本口，`sources` 恒空不回填（无溯源
    /// 消费面，回填只上 hybrid 检索路）。
    pub async fn bm25_search(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.bm25_channel(q, f, limit, true).await
    }

    /// BM25 分路（M16，spec §12.12-2，单一接线点）：`bm25_native` 后端先走
    /// 引擎内置通道（[`StoreBackend::bm25_search`]，pg_search 形态）——查询
    /// 经 [`Indexer::tokenize_query`] 预分词成 token 数组（同源同版本分词器，
    /// 规避 pg_search jieba 空格 token 污染）；`None`（sqlite 全链路 / PG
    /// tantivy 逃生舱 / 未覆写）回落本地 tantivy [`Indexer::search`]——既有
    /// 语义逐字节保持（含查询语法错误 → 400 的错误路径）。两消费面（hybrid
    /// 融合路的 BM25 分路 / 纯 BM25 降级路）同源本口。
    ///
    /// `salvage`（M45，R-M45-1）：tantivy 回落轨的 DSL 炸开关——`true`
    /// 严格解析 Err 时回落 [`Indexer::search_lenient`]；`false` 保持严格
    /// [`Indexer::search`]。`true` 的两消费面：[`Self::bm25_search`]
    /// （dream 的 body 原文相似检索——不可信机器输入）与 hybrid 面的
    /// **LLM 改写产物**消费点（M45 ticket，判据 [`llm_rewrite_salvage`]
    /// ——机器产物无 UX 契约）；`false`：用户键入查询字面（改写器缺席/
    /// 改写失败回落）——REST 400 契约源。引擎内置轨不受开关影响：
    /// `|||` 数组元素按字面 term 匹配（M45 容器实证，无 DSL 解析面），
    /// 本就无炸可言。
    async fn bm25_channel(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
        salvage: bool,
    ) -> Result<Vec<SearchHit>> {
        if self.store.bm25_native() {
            let tokens = self.index.tokenize_query(q);
            if let Some(hits) = self.store.bm25_search(&tokens, f, limit.max(1)).await? {
                return Ok(hits);
            }
        }
        if salvage {
            self.index.search_lenient(q, f, limit.max(1))
        } else {
            self.index.search(q, f, limit.max(1))
        }
    }

    // ---- M2-9：向量召回 + RRF 融合 + 条件 rerank ----

    /// 注入/移除嵌入器（`None` = 向量召回关闭）。serve 启动时按
    /// `[llm.embedding]` 注入；降级铁则：缺配置即不注入，不报错。
    pub fn set_embedder(&self, e: Option<Embedder>) {
        *self.embedder.write().unwrap() = e;
    }

    /// 嵌入器是否在场（M21 link pass 的候选源门控：无 embedder → 链接级
    /// 整体 skip——R-M21-2 降级铁则）。presence-only 探查（读快照不克隆），
    /// 与检索路的 embedder 判定同槽同源。
    pub fn has_embedder(&self) -> bool {
        self.embedder.read().unwrap().is_some()
    }

    /// 注入/移除精排器（`None` = 不精排）。仅 `[llm.reranker]` 配置时注入。
    pub fn set_reranker(&self, r: Option<Reranker>) {
        *self.reranker.write().unwrap() = r;
    }

    /// 注入/移除查询改写器（`None` = 改写关闭，缺省态）。仅 `[llm.chat]`
    /// 配置且 `[search] query_rewrite = true` 时由 serve 注入（M17，降级
    /// 铁则：缺任一配置即不注入，不报错）。
    pub fn set_query_rewriter(&self, c: Option<crate::llm::ChatClient>) {
        *self.query_rewriter.write().unwrap() = c;
    }

    /// 注入检索加权（M5-T1；缺省 [`SearchWeights::default`] = 全 0 关闭）。
    /// serve 启动按 `[search]` 注入；任一因子 ≤0 即该因子关（"0=关"）。
    pub fn set_search_weights(&self, w: SearchWeights) {
        *self.search_weights.write().unwrap() = w;
    }

    /// 注入 type 路由权重（M36，spec §A3，`[search.type_weights]`；缺省
    /// [`TypeWeights::default`] = 全 1 identity，检索行为逐字节零漂移）。
    /// 作用面 = 混合排序段 + 纯 BM25 降级路（M37 贯通——两降级态
    /// embedder 缺席/嵌入失败同经 [`Self::reweight_hits`]）。值域校验
    /// （正浮点 / 非法 type 名拒）在 serve 解析面——core setter
    /// 是信任注入，与 [`Self::set_road_weights`] 的「serve 校验 NaN /
    /// core 面不重复判」分工同口径。
    pub fn set_type_weights(&self, w: TypeWeights) {
        *self.type_weights.write().unwrap() = w;
    }

    /// 注入 RRF 融合常数 k（M12，`[search] rrf_k`；缺省 [`RRF_K`] = 60）。
    /// 0 钳 1（rank 从 1 起，k=0 属退化配置——除零虽不可达，位次差
    /// 敏感度也已失真到不可读，按最小有效值处理）。
    pub fn set_rrf_k(&self, k: u32) {
        *self.rrf_k.write().unwrap() = k.max(1);
    }

    /// 注入 RRF 两路权重（M27 W2，`[search] bm25_road_weight` /
    /// `vec_road_weight`；缺省 [`ROAD_WEIGHTS`] = (1.0, 1.0) = 等权
    /// RRF 现状零漂移）。负值钳 0（配置错误按该路零贡献处理——与
    /// serve [`SearchCfg::road_weights`] 同口径；NaN 由 serve 启动
    /// 校验拦截，core 面不重复判）。0 = 该路零贡献（条目仍入池，
    /// 融合分恒 0——不剔除，召回并集完整）。
    pub fn set_road_weights(&self, w_bm25: f64, w_vec: f64) {
        *self.road_weights.write().unwrap() = (w_bm25.max(0.0) as f32, w_vec.max(0.0) as f32);
    }

    /// 注入 reranker 精排窗口（`[search] rerank_top`；缺省
    /// [`RERANK_TOP`] = 20 = 现状零漂移）。0 钳 1（0 条精排 = 退化配置
    /// 按关闭处理口径）。
    pub fn set_rerank_top(&self, n: usize) {
        *self.rerank_top.write().unwrap() = n.max(1);
    }

    /// 注入 rerank 精排文本上下文开关（M27 W6，`[search]
    /// rerank_context`；缺省 false = 精排文本为嵌入文本形态，现状
    /// 逐字节零漂移）。true 时精排文本追加 `\n[YYYY-MM-DD] tags: …`
    ///（M35 起日期 = [`Self::event_date_of`] 回溯 transcript `at` 的事件
    /// 时间；无指针/回溯 missing → 无日期段，不回落行时间——
    /// [`Self::rerank_text`] 消费点分派；嵌入写入格式不动——改它使
    /// 全库存量向量失效）。
    pub fn set_rerank_meta(&self, on: bool) {
        *self.rerank_meta.write().unwrap() = on;
    }

    /// 注入查询改写双路开关（M27 W3，`[search] query_rewrite_roads`；
    /// 缺省 false = 改写只喂 BM25 路，向量路吃原查询——M17 现状逐字节
    /// 零漂移）。true 时向量路嵌入输入同吃改写产物（嵌入调用点分派）。
    pub fn set_rewrite_both(&self, on: bool) {
        *self.rewrite_both.write().unwrap() = on;
    }

    /// 注入 hybrid 两路召回条数（M27 W1，`[search] hybrid_recall`；缺省
    /// [`HYBRID_RECALL`] = 30 = 现状零漂移）。0 钳 1（0 条召回属退化
    /// 配置，按最小有效值处理——与 [`Lingtai::set_rerank_top`] 同口径）；
    /// 过滤在场的 over-fetch 窗仍受 [`BM25_WEIGHT_WINDOW_CAP`] 钳制
    /// （M6-B1 防全表教义保留）。
    pub fn set_hybrid_recall(&self, n: usize) {
        *self.hybrid_recall.write().unwrap() = n.max(1);
    }

    /// 注入 MMR 多样性选择 λ（M44 T1，`[search] mmr_lambda`；缺省 0 =
    /// 整段短路，检索路径逐字节零漂移）。钳 [0,1]：λ 语义 = 相关度 vs
    /// 多样性权衡（两项均 cosine 同域——1 = 纯语义相关序 cos 降序，
    /// T2 返工口径），界外属配置错误按关闭/饱和处理；
    /// NaN → 0（`f64::clamp` 对 NaN 传播 NaN，防御直连调用方——serve
    /// 配置校验面对 <0 / >1 / NaN 先行明确报错，与
    /// [`Lingtai::set_hybrid_recall`] 同款分工）。
    pub fn set_mmr_lambda(&self, lambda: f64) {
        let l = if lambda.is_finite() {
            lambda.clamp(0.0, 1.0)
        } else {
            0.0
        };
        *self.mmr_lambda.write().unwrap() = l;
    }

    /// 注入 transcripts 段检索通道总开关（M91 T3，`[search]
    /// transcript_enabled`；缺省 false = 通道恒空——零漂移铁则）。
    /// serve 启动注入；REST `/api/search` 与 MCP mem_search 两面（T4
    /// 包络）同读本槽（配置单点）。
    pub fn set_transcript_enabled(&self, on: bool) {
        *self.transcript_enabled.write().unwrap() = on;
    }

    /// 注入会话级两级重排权重（M91 T3，`[search] session_weight`；缺省
    /// [`SESSION_WEIGHT`] = 0.5）。负/NaN 钳 0（该因子关——配置错误按
    /// 关闭处理，`f64::max` 对 NaN 返回另一操作数，与
    /// [`Lingtai::set_mmr_lambda`] 的 NaN 防御同款分工：core 面信任
    /// 注入不重复判，serve 面不设专项校验）。
    pub fn set_session_weight(&self, w: f64) {
        *self.session_weight.write().unwrap() = w.max(0.0);
    }

    /// 注入 transcript 通道两路召回窗（M91 T3，`[search]
    /// transcript_top_k`；缺省 [`TRANSCRIPT_TOP_K`] = 20）。0 钳 1
    /// （退化配置按最小有效值处理——[`Lingtai::set_hybrid_recall`]
    /// 同口径）；窗仍受 [`BM25_WEIGHT_WINDOW_CAP`] 钳制（M6-B1 教义）。
    pub fn set_transcript_top_k(&self, n: usize) {
        *self.transcript_top_k.write().unwrap() = n.max(1);
    }

    /// 读 transcript 通道两路召回窗当前值（M91 T4：REST `/api/search` 与
    /// MCP direct 面拼包络时的 `top_k` 实参——通道独立窗不与 memory
    /// 通道 limit 共享，spec §1.2；[`Self::entity_graph_hops`] 同款只读
    /// getter）。
    pub fn transcript_top_k(&self) -> usize {
        *self.transcript_top_k.read().unwrap()
    }

    /// 注入 transcript_hits token 预算（M91 T3，`[search]
    /// transcript_budget_tokens`；缺省 [`TRANSCRIPT_BUDGET_TOKENS`]
    /// = 16_000）。不设下限钳制：0 = 极小预算（尾裁后首段保底——
    /// 与「截断先丢原文块不丢命中」的可用性取向一致）。
    pub fn set_transcript_budget_tokens(&self, n: usize) {
        *self.transcript_budget_tokens.write().unwrap() = n;
    }

    /// 注入邻段扩展窗（M91 T5，`[search] adjacent_w`；缺省 0 = 不扩——
    /// 零漂移铁则）。不设上限钳制：窗宽 = 会话内 ±w 段数，天然受会话
    /// 长度约束（LIKE 收窄在同 owner+machine+key 行集上，超大配置的
    /// 实际开销 = 该会话段数）；0 = 关（与 [`Lingtai::set_mmr_lambda`]
    /// 同款 opt-in 键口径）。
    pub fn set_adjacent_w(&self, w: usize) {
        *self.adjacent_w.write().unwrap() = w;
    }

    /// 注入 transcript snippet 渲染模式（M91 T8c，`[search]
    /// transcript_render`；缺省 full = 现行三件套渲染零漂移，plain =
    /// 裸 snippet 三剥——R-M91-15 消融分离渲染增益）。枚举无非法值域
    /// （未知值在 serve 配置解析层已拒——serde lowercase），直通不设
    /// 钳制。
    pub fn set_transcript_render(&self, r: timeannot::TranscriptRender) {
        *self.transcript_render.write().unwrap() = r;
    }

    /// 读 transcript snippet 渲染模式当前值（M91 T8c：REST `/api/search`
    /// 与 MCP direct 面拼 `transcript_hits` 包络时的渲染分派实参——
    /// [`Self::transcript_top_k`] 同款只读 getter）。
    pub fn transcript_render(&self) -> timeannot::TranscriptRender {
        *self.transcript_render.read().unwrap()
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

    /// 记忆的嵌入文本：title + 空行 + body（无标题即 body）。
    /// （M43 T1 fix1 起 pub：dream audit_write 的对账查询向量同此形态
    /// 现场重嵌入——查询与库内存量向量同域，knn 才有效。）
    pub fn embed_text(m: &Memory) -> String {
        match m.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => format!("{t}\n\n{}", m.body),
            None => m.body.clone(),
        }
    }

    /// 精排文本（M27 W6；M35 Task 1 日期源事件时间化）：`meta=false` 恒等
    /// [`Self::embed_text`]（缺省现状逐字节零漂移）；`meta=true` 且事件日期
    /// 在场时在其后追加 `\n[YYYY-MM-DD] tags: a,b`（**日期只来自
    /// [`Self::event_date_of`] 回溯的 transcript `at`**——记忆行时间字段
    /// 不参与；tags 空则止于 `]`）。事件日期 `None`（无指针 / 回溯
    /// missing / 回溯失败降级）→ **无日期段**：整行不追加、tags 也不挂，
    /// 不回落行时间（M35 裁定：语义诚实——M33 temporal 实验判负根因即
    /// 事件时间与行回写时间的两层错位）。只供 rerank 消费点分派——嵌入
    /// 写入格式（[`Self::embed_text`]）绝不动，改它使全库存量向量失效。
    fn rerank_text(m: &Memory, meta: bool, event_date: Option<&str>) -> String {
        let base = Self::embed_text(m);
        if !meta {
            return base;
        }
        let Some(date) = event_date else {
            return base;
        };
        if m.tags.is_empty() {
            format!("{base}\n[{date}]")
        } else {
            format!("{base}\n[{date}] tags: {}", m.tags.join(","))
        }
    }

    /// （M35 Task 1）记忆的**事件时间**日期面：sources 首个 `lt:t:` 指针
    /// 经 [`tpointer::resolve_pointer`] 回溯 transcript 行的 `at` 前 10 字符
    ///（[`tpointer::rfc3339_date_face`] 形状门——畸形不猜日期）。
    /// - 无 `lt:t:` 指针 → `Ok(None)`；
    /// - scope 反解不出 owner（team 等非个人 scope，[`tpointer::
    ///   owner_of_scope`]）→ `Ok(None)` 不回表（R-M31-5 回溯递延口径在
    ///   检索面的等价物——与 eval qa-context-date / mem_source 同款）；
    /// - Exact / Changed 都取**在场行的 `at`**（changed = 重捕获后的最新
    ///   行，事件时间随在场行走；pointer_hash 只对照原文不对照时间）；
    /// - Missing（含残形指针）→ `Ok(None)`；
    /// - 底账读失败 → `Err`（调用方降级：warn + 无日期段，不回落行时间）。
    async fn event_date_of(&self, m: &Memory) -> Result<Option<String>> {
        let Some(pointer) = m.sources.iter().find(|s| s.starts_with("lt:t:")) else {
            return Ok(None);
        };
        let Some(owner) = crate::tpointer::owner_of_scope(&m.scope) else {
            return Ok(None);
        };
        Ok(
            match crate::tpointer::resolve_pointer(&*self.store, pointer, owner).await? {
                crate::tpointer::PointerResolution::Exact(row)
                | crate::tpointer::PointerResolution::Changed { current: row, .. } => {
                    crate::tpointer::rfc3339_date_face(&row.at).map(str::to_string)
                }
                crate::tpointer::PointerResolution::Missing => None,
            },
        )
    }

    /// 取 title+\n\n+body 嵌入并 [`StoreBackend::upsert_vector`]。embedder 为
    /// `None` 时 `Ok(())` 空转；LLM 失败返回 `Err`（调用方 warn 降级，
    /// 不阻断主路径——save 永不因嵌入失败而失败）。
    pub async fn embed_memory(&self, id: &str) -> anyhow::Result<()> {
        let embedder = self.embedder.read().unwrap().clone();
        let Some(embedder) = embedder else {
            return Ok(());
        };
        let m = self
            .store
            .get_memory(id)
            .await?
            .ok_or_else(|| anyhow!("memory {id} not found for embedding"))?;
        let text = Self::embed_text(&m);
        let vec = embedder
            .0
            .embed(&[text.as_str()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("embeddings response empty for memory {id}"))?;
        self.store.upsert_vector(id, vec.len(), &vec).await?;
        Ok(())
    }

    /// （M43 T1 fix1）现场嵌入一段文本返回查询向量：dream audit_write
    /// 对账近邻检索的查询路——`text` 须为 [`Self::embed_text`] 形态
    /// （与库内存量向量同域，knn 余弦才有意义）。embedder 为 `None`
    /// 时 `Ok(None)`（调用方门控跳过——与 link 级「无 embedder 整级
    /// skip」同语义）；嵌入调用失败返回 `Err`（检索前提失败）。
    pub async fn embed_query(&self, text: &str) -> anyhow::Result<Option<Vec<f32>>> {
        let embedder = self.embedder.read().unwrap().clone();
        let Some(embedder) = embedder else {
            return Ok(None);
        };
        // M67：查询面走 embed_queries（query_prefix 只在查询侧拼接）
        embedder
            .0
            .embed_queries(&[text])
            .await?
            .into_iter()
            .next()
            .map(Some)
            .ok_or_else(|| anyhow!("embeddings response empty for query embedding"))
    }

    /// 混合检索（M2-9 新查询面；同步 [`Self::search`] 为 M1 契约原样保留）：
    /// BM25 与向量余弦各 top-召回槽位（M27 W1 起经 `[search]
    /// hybrid_recall` 可配，缺省 30；候选记忆先按 MemFilter 过滤，向量得分
    /// M3-3 起经 [`StoreBackend::knn`] 由后端引擎下推）→
    /// [`vector::rrf_fuse`]（k 缺省 [`RRF_K`]=60，`[search] rrf_k` 可注入，
    /// M12）→ M5-T1 recency/confidence 加权重排 →
    /// reranker 有则对加权后的前 20 条精排 → limit 截断 → 命中 id 异步回写
    /// last_accessed_at（失败仅 warn 不阻断）。
    /// - embedder 为 `None` → 纯 BM25（与同步 search 等价，但**同样加权**——
    ///   一致性，M5-T1）；
    /// - 查询嵌入失败 → warn，降级为纯 BM25（同样加权）；
    /// - 查询向量维度与库内固定维度不符 → 明确报错（R-M3-6，不静默降级）；
    /// - rerank 失败 → warn，保持加权序；
    /// - conflict/archived 对任何查询不可见（与 Indexer 语义一致）；
    /// - 加权全 0（门面缺省）→ 序与分值与 M2-9 完全一致（零额外开销；
    ///   纯 BM25 降级路的候选窗自 M6-B1 起钳 BM25_WEIGHT_WINDOW_CAP，
    ///   limit 超上限时返回条数随窗——正常查询面 limit ≤ 上限不受影响）；
    /// - M17：注入改写器（[`Self::set_query_rewriter`]）后 BM25 路先经 LLM
    ///   改写；改写失败仅 warn 回落原查询。M27 W3（`[search]
    ///   query_rewrite_roads`）缺省 bm25 = 向量路保持原查询（现状零漂移），
    ///   both 时向量路嵌入输入同吃改写产物。
    /// - M27 W6（M35 日期源事件时间化）：`[search] rerank_context =
    ///   "meta"` 时精排文本在嵌入文本后追加 `\n[YYYY-MM-DD] tags: …`
    ///   （日期 = [`Self::event_date_of`] 回溯记忆 `lt:t:` 指针的
    ///   transcript `at`；无指针 / 回溯 missing / 回溯失败 → 无日期段；
    ///   [`Self::rerank_text`]；缺省 plain = 嵌入文本形态零漂移）。
    /// - M21 检索图路已废弃（R-GRAPH-AB，2026-11-25：A/B 判负 MRR -19.4%
    ///   且与权重无关——弱共识邻居挤强命中；spec §12.17/12.18 废止）。
    ///
    /// 其中的同步 index 调用为短调用，直接内联（brief M2-9 约定；store 调用
    /// 经 async trait 走阻塞池）。
    pub async fn hybrid_search(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        Ok(self.hybrid_search_inner(q, f, None, limit, false).await?.0)
    }

    /// 可解释混合检索（M11，R-M11-3）：语义同 [`Self::hybrid_search`]，
    /// 每条命中附 [`HitExplain`] 分路贡献分解（REST `/api/search?explain=1`
    /// 的后端；MCP wire 零变化——DirectBackend 不走本口）。`view` 语义同
    /// [`Self::hybrid_search_visible`]（`None` = 全可见原路径）。M17 起带外
    /// 返回 [`ExplainOutcome`]：`rewritten_query` 在改写器在场时 Some
    /// （BM25 路实际吃到的查询；改写失败回落时等于原查询）；M60 起附
    /// `rewritten_time`（改写器时间档解析产物）。
    pub async fn hybrid_search_explain(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
    ) -> Result<ExplainOutcome> {
        let (hits, rewritten_query, rewritten_time) =
            self.hybrid_search_inner(q, f, view, limit, true).await?;
        Ok(ExplainOutcome {
            hits,
            rewritten_query,
            rewritten_time,
        })
    }

    /// 带**带外改写产物**的混合检索（M91 T4，控制器裁定「双改写调用
    /// 收口」的取数口）：语义同 [`Self::hybrid_search`] /
    /// [`Self::hybrid_search_visible`]（`view` None/Some 两形态，explain
    /// 恒 false——命中不带分解），外加返回改写产物（`rewritten_query` /
    /// `rewritten_time`，Some/None 判据与 [`Self::rewrite_for_bm25`] 同源
    /// ——单次快照，见 [`ExplainOutcome`] 注）——供同请求的 transcript
    /// 通道（[`Self::transcript_search`] 的 `pre_rewrite`）双消费：两通道
    /// 只做一次 LLM 改写调用。行为与既有两口逐字节一致（仅多返回带外
    /// 字段）；explain 形态沿用 [`Self::hybrid_search_explain`]（本口不
    /// 重复 explain 面）。
    pub async fn hybrid_search_outcome(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
    ) -> Result<ExplainOutcome> {
        let (hits, rewritten_query, rewritten_time) =
            self.hybrid_search_inner(q, f, view, limit, false).await?;
        Ok(ExplainOutcome {
            hits,
            rewritten_query,
            rewritten_time,
        })
    }

    /// 行级可见混合检索（M10-TA2，R-M10-1）：跨库检索的行过滤面——语义同
    /// [`Self::hybrid_search`]，外加融合后的内存可见谓词（[`ScopeView`]
    /// ——与列表端点的 SQL 谓词同语义）。管线：两路 over-fetch
    /// `min(BM25_WEIGHT_WINDOW_CAP, max(召回槽位, 3×limit))`（BM25 与
    /// knn 同倍率，CAP 钳制沿 M6-B1 教义——M10-B 两路 recall 与纯 BM25
    /// 降级路同口径）→ RRF 融合 → M5-T1 加权 → **行过滤** → rerank →
    /// 截断 `limit`（过滤后不足即真不足——与 KNN 扩窗同教义；limit 超
    /// CAP 时返回条数随窗，正常查询面 limit ≤ CAP 不受影响）。候选元数据
    /// 加载失败 → `Err`（fail-closed：无法判定可见性时不得放行未过滤
    /// 结果）。超管/无鉴权调用方走 [`Self::hybrid_search`]（不构造视图，
    /// 行为零漂移）。M48 §3 扩窗缓解：private 根在飞
    /// （[`ScopeView::private_roots_in_flight`]）时可见性谓词视同"过滤
    /// 在飞"，两路窗口按既有倍数/上限加宽补偿（R-M48-5 tantivy 组合
    /// 下推 deferred 的过渡方案——view 在场即触发，恒等承载）。
    pub async fn hybrid_search_visible(
        &self,
        q: &str,
        f: &MemFilter,
        view: &ScopeView,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        Ok(self
            .hybrid_search_inner(q, f, Some(view), limit, false)
            .await?
            .0)
    }

    /// BM25 路查询改写（M17；M60 起双产物）：改写器缺席 → `None`（带外
    /// rewritten_query/rewritten_time 的 Some/None 判据与实际执行**同源**
    /// ——单次快照，消 explain 标记与执行分两次读槽位的 TOCTOU）；在场
    /// 则调 LLM——产物按首个换行拆两行：首行关键词（[`clean_rewrite`]
    /// 清洗，None 回落原查询）、次行时间协议（[`parse_rewrite_time`]，
    /// 缺席/形态不符/`TIME:-` → None）。R1 修复（I-2，spec §2「首行
    /// 缺失（LLM 只回了时间行）→ 关键词回落原查询」）：首行即 `TIME:`
    /// 行时，`TIME:` 原串 clean_rewrite 清不掉，直进会污染 BM25 查询且
    /// 时间档丢失——关键词回落原查询、首行自身作时间行解析（其后的
    /// 啰嗦行忽略）。调用失败整体回落 `(q.to_string(), None)`（检索
    /// 永不因改写失败而失败，仍返回 `Some`：改写已发生，带外如实呈现
    /// 回落串）。max_tokens 64→96（M60：时间行占额）；now 锚取服务器
    /// 本地时区（R-M60-5）。
    async fn rewrite_for_bm25(
        &self,
        q: &str,
    ) -> Option<(String, Option<crate::backend::TimeRange>)> {
        let rewriter = self.query_rewriter.read().unwrap().clone()?;
        let now = chrono::Local::now().to_rfc3339();
        match rewriter.complete(&rewriter_sys_prompt(&now), q, 96).await {
            Ok(raw) => {
                // M60：先按首个换行拆两行再清洗首行——clean_rewrite 的空白
                // 折叠会把换行并进关键词串，拆序不可颠倒；无次行 → 时间档
                // None（行为同 M17 单产物）
                let (first, second) = match raw.split_once('\n') {
                    Some((f, rest)) => (f, Some(rest)),
                    None => (raw.as_str(), None),
                };
                // R1（I-2）：首行即时间行（无关键词行）——判定口径与
                // [`parse_rewrite_time`] 的 trim+前缀一致
                let time_first = first.trim().starts_with("TIME:");
                let kw = if time_first {
                    q.to_string()
                } else {
                    clean_rewrite(first).unwrap_or_else(|| q.to_string())
                };
                let time = if time_first {
                    parse_rewrite_time(first)
                } else {
                    second.and_then(parse_rewrite_time)
                };
                Some((kw, time))
            }
            Err(e) => {
                tracing::warn!(error = %e, "query rewrite failed; using original query");
                Some((q.to_string(), None))
            }
        }
    }

    async fn hybrid_search_inner(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
        explain: bool,
    ) -> Result<(
        Vec<SearchHit>,
        Option<String>,
        Option<crate::backend::TimeRange>,
    )> {
        let limit = limit.max(1);
        // conflict/archived 显式过滤 → 同步语义即空结果，无需嵌入查询。
        // R-M17-7：本早退上提到 embedder 判定与查询改写之前（原顺序为
        // embedder-None 先退）——空结果不得烧 LLM 调用；pure 路径对
        // conflict/archived 过滤同样返回空，行为等价。改写未发生 → 带外
        // rewritten_query 恒 None。M60（R-M60-9）：改写调用前移到本早退
        // 之后、prefilter 判定之前，本块相应上提到 prefilter 计算之前
        // （该计算无副作用，纯次序换位）——R-M17-7 不破。
        if matches!(
            f.status,
            Some(MemoryStatus::Conflict) | Some(MemoryStatus::Archived)
        ) {
            return Ok((Vec::new(), None, None));
        }
        // M17 带外 rewritten_query 的 Some/None 判据与实际执行同源
        //（[`Self::rewrite_for_bm25`] 返回 None = 改写器缺席；Some = 改写
        // 已发生——失败/清洗为空回落时等于原查询），无二次读槽位。
        // M60（R-M60-9）：改写调用前移——conflict/archived 早退之后、
        // `let time` prefilter 判定之前，一次调用双路共用（原 embedder-None
        // 早退路 / BM25 主路两处调用点删并），时间档并入 f 后才判
        // over-fetch（享受 M13 过滤预留窗口）。改写器缺席（外层 None）摊平
        // 为 `(None, None)`——下游 `rewritten` 的 None 语义与 M17 逐字同。
        let (rewritten_kw, rewritten_time) = match self.rewrite_for_bm25(q).await {
            Some((kw, t)) => (Some(kw), t),
            None => (None, None),
        };
        // M60（R-M60-4 显式优先）：改写时间档仅在 f.time 缺席时回填——REST
        // 显式 since/until 在场（handler 已填 f.time）即自动优先。merge 后再
        // 判 prefilter（R-M60-9）：时间档享受 M13 over-fetch 窗口。
        // rewritten_time 本体保留 merge 前 LLM 产物供带外返回（呈现解析
        // 产物，与过滤生效态可区分——显式在场时带外仍呈现解析产物而
        // 过滤未生效）。
        let f_owned;
        let f: &MemFilter = match &rewritten_time {
            Some(t) if f.time.is_none() => {
                f_owned = MemFilter {
                    time: Some(t.clone()),
                    ..f.clone()
                };
                &f_owned
            }
            _ => f,
        };
        // 融合前过滤在场标记（M13）：行级 ACL（M10-TA2）或时间区间
        // （spec §12.9-1）任一在场即 over-fetch——两路召回条数取
        // `min(BM25_WEIGHT_WINDOW_CAP, max(召回槽位, 3×limit))`——为
        // 过滤预留候选（倍率与纯 BM25 降级路的候选窗对称），CAP 钳制沿
        // M6-B1 教义（超大 limit 不触发无界召回/全量元数据加载，两路
        // recall 与纯 BM25 路同口径）；无过滤维持召回槽位原值。召回
        // 槽位（M27 W1，`[search] hybrid_recall`）缺省 [`HYBRID_RECALL`]
        // = 30 = 现状逐字节零漂移。
        // M48 §3 扩窗缓解（R-M48-5 tantivy 组合下推 deferred 的过渡
        // 方案）：private 根在飞 = 档位收紧对候选池的过滤在飞，视同本
        // 触发面（与 scope/时间过滤同款倍数/上限，不发明新参数）。锚点
        // 读证：view 在场（M10-TA2 行级 ACL）本就覆盖本条件——子句为
        // 触发面自明的恒等并入（行为零变化），并使触发面对 M48 语义
        // grep 可见。
        // M86 A7：NOT 排除在场同触发面（候选超采记档倍率 = 同款 3×/CAP
        // ——排除项占召回槽位不补拉，倍率为 limit 窗预留存活候选）。
        let time = f.time.as_ref().filter(|t| !t.is_empty());
        let private_in_flight = view.is_some_and(|v| v.private_roots_in_flight());
        let not_filter = f.not_type.as_ref().is_some_and(|v| !v.is_empty())
            || f.not_scope.as_ref().is_some_and(|v| !v.is_empty());
        let prefilter = view.is_some() || private_in_flight || time.is_some() || not_filter;
        let hybrid_recall = *self.hybrid_recall.read().unwrap();
        let recall = if prefilter {
            BM25_WEIGHT_WINDOW_CAP.min(hybrid_recall.max(limit.saturating_mul(3)))
        } else {
            hybrid_recall
        };
        let reranker = self.reranker.read().unwrap().clone();
        let Some(embedder) = self.embedder.read().unwrap().clone() else {
            // 向量召回关闭：等价纯 BM25 + 同样加权（M5-T1 一致性；候选窗
            // 对称 + 钳制 M6-B1，两降级态共用同一实现）——M17 起 BM25 路
            // 先经改写器（None = 改写器缺席，原查询直通零 LLM 调用；
            // M60 起复用前移的单次改写调用）；
            // M45 ticket：真改写产物对 BM25 通道开 lenient（判据
            // [`llm_rewrite_salvage`]），用户原始查询字面仍严格
            let rewritten = rewritten_kw.clone();
            let qb = rewritten.clone().unwrap_or_else(|| q.to_string());
            let hits = self
                .pure_bm25_weighted(
                    &qb,
                    f,
                    view,
                    limit,
                    explain,
                    llm_rewrite_salvage(&rewritten, q),
                )
                .await?;
            return Ok((hits, rewritten, rewritten_time));
        };

        // BM25 路（M16 起先问 backend 引擎内置通道（pg_search），None 回落
        // 本地 tantivy——[`Self::bm25_channel`]：sqlite 全链路 / PG tantivy
        // 逃生舱零漂移；M17 起本路吃 LLM 改写产物
        // （[`Self::rewrite_for_bm25`]；M60 起复用前移的单次改写调用））：
        // M45 ticket——产物是机器输出（无 UX 契约），DSL 炸字符走 lenient
        // 挽救不 Err；用户原始查询字面（改写器缺席/改写失败回落）仍严格
        // → API 层 400 语义不变（判据 [`llm_rewrite_salvage`]）
        let rewritten = rewritten_kw.clone();
        let q_bm25 = rewritten.clone().unwrap_or_else(|| q.to_string());
        let bm25_salvage = llm_rewrite_salvage(&rewritten, q);
        let mut bm25 = self.bm25_channel(&q_bm25, f, recall, bm25_salvage).await?;
        // 分路排名快照（1 起；explain 分解用，无请求时零成本）。键持
        // String（M13：随后的融合前时间过滤需 &mut bm25，借用不得跨越）
        let bm25_rank: HashMap<String, u32> = if explain {
            bm25.iter()
                .enumerate()
                .map(|(i, h)| (h.id.clone(), (i + 1) as u32))
                .collect()
        } else {
            HashMap::new()
        };
        // 查询嵌入输入分派（M27 W3，`[search] query_rewrite_roads`）：缺省
        // both=false 保持原查询（M17「向量路不吃改写产物」现状逐字节
        // 零漂移）；both=true 时改吃 `q_bm25`（改写产物对嵌入也贴近陈述
        // 句形态）。失败 warn 降级为纯 BM25——两降级态共用同一加权实现
        // （T9-M2：embedder-None 与嵌入失败行为一致；全量 limit 由候选窗
        // 钳 BM25_WEIGHT_WINDOW_CAP 承载，M6-B1）。降级路的 BM25 复用已
        // 改写的 `q_bm25`（一次改写，两处 BM25 执行同查询——与
        // embedder-None 路口径一致）
        let rewrite_both = *self.rewrite_both.read().unwrap();
        // M67：查询面走 embed_queries（query_prefix 只在查询侧拼接——
        // 改写态查询与裸查询同走前缀面）
        let qvec = match embedder
            .0
            .embed_queries(&[if rewrite_both { q_bm25.as_str() } else { q }])
            .await
        {
            Ok(v) => v.into_iter().next().unwrap_or_default(),
            Err(e) => {
                tracing::warn!(error = %e, "query embedding failed; hybrid search degrades to BM25");
                let hits = self
                    .pure_bm25_weighted(&q_bm25, f, view, limit, explain, bm25_salvage)
                    .await?;
                return Ok((hits, rewritten, rewritten_time));
            }
        };

        // 向量路（M3-3 切换，R-M4-1 起 pre-filter 下推）：MemFilter 归一为
        // KnnFilter（type/scope + active|pending 可见集）随 knn 下推到后端
        // 引擎——PG 侧 SQL JOIN memories 过滤（pgvector 0.8 迭代扫描），
        // sqlite-vec 侧 over-fetch 扩窗后窗内过滤；knn 返回的已是**过滤后**
        // 的 top-k，被过滤项不再占用槽位（修复"过滤项占满 top-30 窗口时
        // 窗口外合格项丢失"）。M13（spec §12.9-1）：created_at 闭区间随
        // [`StoreBackend::knn_ranged`] 同下推（PG BETWEEN 下推 / sqlite
        // 逐候选判定）。by_id 交集保留作防御网（向量行悬空/索引与底账瞬时
        // 不一致时不浮现）；查询向量维度与库内不符 → 明确报错（R-M3-6，
        // 不静默降级）
        let candidates = self.load_candidates(f).await?;
        let by_id: HashMap<&str, &Memory> = candidates.iter().map(|m| (m.id.as_str(), m)).collect();
        // M13：BM25 路时间过滤（**融合前**）——tantivy schema 无 created_at
        // 字段，按候选元数据逐条判（M10 候选过滤模式：over-fetch 窗口内
        // 过滤，窗口外合格项由 3× 扩窗承载）；候选缺项按不合格处理
        // （fail-closed，与行级 ACL 同口径——created_at 无法判定的行不得
        // 外泄）。bm25_rank 快照在过滤前取（explain 的 BM25 路真排名语义
        // 不变，被滤条目不出现）。
        if let Some(range) = time {
            bm25.retain(|h| {
                by_id
                    .get(h.id.as_str())
                    .copied()
                    .is_some_and(|m| range.contains_created(&m.created_at))
            });
        }
        // M86 A7：NOT 排除（BM25 路，融合前——M13 时间过滤同点位同
        // 口径）：候选元数据集（load_candidates 经 SQL NOT 下推）已不含
        // 排除行，BM25 命中按成员资格滤除（tantivy/pg_search 两轨的 BM25
        // 面不感知 NOT——排除在此收口；候选缺项按 fail-closed 同判）。
        // 向量路候选在下方 knn 结果的 by_id 成员滤除点同源后滤（KnnFilter
        // 不扩展——排除项占召回槽位不补拉，极端全排场景结果为空属
        // 预期语义，spec 记档）。
        if not_filter {
            bm25.retain(|h| by_id.contains_key(h.id.as_str()));
        }
        // by_id 交集保留作防御网（向量行悬空/索引与底账瞬时不一致时不
        // 浮现）；M86 A7 起本点兼为向量路的 NOT 后滤点——by_id 经
        // load_candidates 的 SQL NOT 下推已不含排除行，knn 返回的排除项
        // 在此滤除（KnnFilter 不扩展，融合后后滤口径——见上方 A7 注记）
        let mut scored: Vec<(f32, String)> = self
            .store
            .knn_ranged(&qvec, recall, &f.knn_filter(), time)
            .await?
            .into_iter()
            .filter_map(|(id, score)| by_id.get(id.as_str()).map(|_| (score, id)))
            .collect();
        // 分数降序；同分按 id 升序（确定性）
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        scored.truncate(recall);
        // 向量路排名快照（1 起；explain 分解用）
        let vec_rank: HashMap<String, u32> = if explain {
            scored
                .iter()
                .enumerate()
                .map(|(i, (_, id))| (id.clone(), (i + 1) as u32))
                .collect()
        } else {
            HashMap::new()
        };

        // RRF 融合 → M5-T1 recency/confidence 加权重排（rerank 之前——
        // 精排窗取**加权后**的前 RERANK_TOP 条）。乘性因子
        // `rrf * (1 + w_r·exp(-days/τ) + w_c·conf)`：从未访问（无
        // last_accessed_at）→ recency 无信号不加成；全 0 → 原序原分。
        let bm25_ids: Vec<String> = bm25.iter().map(|h| h.id.clone()).collect();
        let vec_ids: Vec<String> = scored.iter().map(|(_, id)| id.clone()).collect();
        let rrf_k = *self.rrf_k.read().unwrap();
        let road_w = *self.road_weights.read().unwrap();
        let mut entries = rrf_fuse(&bm25_ids, &vec_ids, rrf_k, road_w.0, road_w.1);

        // M21 检索图路已废弃（R-GRAPH-AB，2026-11-25）：A/B 判负——
        // graph_weight 0.1/0.3 同伤 MRR -19.4%（弱共识邻居挤强命中，
        // 与召回窗扩大判负同模式），spec §12.17/12.18 条款废止。RRF
        // 回归两路（BM25+向量）融合；edges_for 本体保留（M23 /api/graph
        // 与图投影三实现消费）。

        // RRF 快照（加权前；explain 分解用——M21 起图路开时含图路贡献，
        // 恒等式 final = rrf × (1 + recency_boost? + confidence_w) ×
        // type_w（M40 起 type 项入分解——此前缺项是 M36/M37 两轮的已知
        // 限制，本批收口）；缺省图路关时与两路快照逐位一致）
        let rrf_by_id: HashMap<String, f32> = if explain {
            entries.iter().map(|(id, s)| (id.clone(), *s)).collect()
        } else {
            HashMap::new()
        };
        let weights = *self.search_weights.read().unwrap();
        let type_weights = *self.type_weights.read().unwrap();
        // 加权因子分解快照（id → (recency_boost?, confidence_w, type_w?)）
        // ——M40 起 type_w 入快照：identity 时记 None（键不出现零漂移），
        // 非 identity 时与分数乘的 `tw.of(&m.type_)` 同值（行缺项按 1）
        let mut explain_parts: HashMap<String, (Option<f32>, f32, Option<f32>)> = HashMap::new();
        if !weights.all_disabled() || !type_weights.is_identity() {
            let now = chrono::Utc::now();
            for (id, score) in &mut entries {
                let (b, cw) = Self::weight_parts(by_id.get(id.as_str()).copied(), &weights, now);
                // type 路由第三因子（M36，spec §A3）：`1.0 + b + cw` 乘完后
                // 再乘 w_type——final = fused × (1+b+cw) × w_type；候选缺项
                //（索引与底账瞬时漂移）按 1 兜底（identity，不惩罚不放大）；
                // identity 全 1 时 ×1.0 IEEE 精确（逐字节零漂移）。作用面 =
                // 混合排序段（rerank 前——精排窗按加权序取，精排语义相关性
                // 不被 type 扭曲）。M40：该值同步进 explain_parts（attach
                // 填充与分数乘同源——恒等式扩式闭环）；identity 时记 None、
                // 键不出现，缺省/全 1 时 explain 逐位不变仍是硬门
                //（hybrid_type_weights_identity_is_byte_identical 锁）。
                let tw = by_id
                    .get(id.as_str())
                    .map_or(1.0, |m| type_weights.of(&m.type_) as f32);
                if explain {
                    let tw_field = if type_weights.is_identity() {
                        None
                    } else {
                        Some(tw)
                    };
                    explain_parts.insert(id.clone(), (b, cw, tw_field));
                }
                *score *= 1.0 + b.unwrap_or(0.0) + cw;
                *score *= tw;
            }
            // 降序稳定重排：平手保持融合序（a 路 BM25 在前）
            entries.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        }
        let score_by_id: HashMap<String, f32> =
            entries.iter().map(|(id, s)| (id.clone(), *s)).collect();
        let mut order: Vec<String> = entries.into_iter().map(|(id, _)| id).collect();

        // 行过滤（M10-TA2，R-M10-1：融合 → 行过滤 → 截断）：内存可见谓词
        // （与列表端点 SQL 版同语义）在 rerank 窗口之前生效——精排与截断
        // 都只作用于可见条目。候选缺项（索引与底账瞬时漂移的防御路径）
        // 按不可见处理（fail-closed——scope 无法判定的行不得外泄）。
        if let Some(view) = view {
            order.retain(|id| {
                by_id
                    .get(id.as_str())
                    .is_some_and(|m| view.is_visible(&m.scope))
            });
        }

        // M85（R-M85-4，A1 记忆级 TTL）：过期行后置隐身——与 view 行过滤
        // 同点位（融合 → TTL/行过滤 → rerank → 截断），候选元数据已全量
        // 在场（load_candidates）零额外查询。include_expired=true 显式
        // 放行（治理/巡检面）。比较串同归一 Z 纳秒定长形态（字典序 =
        // 时间序）。**缺项（元数据未知的瞬时漂移防御路径）保活不滤**
        // ——TTL 是可用性面非权限面（fail-open 无外泄后果），且保「无
        // TTL 数据时行为逐字节零漂移」铁则。
        if !f.include_expired {
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
            order.retain(|id| match by_id.get(id.as_str()) {
                None => true,
                Some(m) => m.expires_at.as_deref().is_none_or(|e| e > now.as_str()),
            });
        }

        // 条件精排：仅注入 reranker 时对前 RERANK_TOP 条改写顺序。精排
        // 文本分派（M27 W6，`[search] rerank_context`）：缺省 false =
        // [`Self::embed_text`] 形态（现状逐字节零漂移）；true 追加
        // `\n[YYYY-MM-DD] tags: …`——日期取 M35 事件时间口径（
        // [`Self::event_date_of`] 回溯，嵌入写入格式不动，存量向量不受影响）
        if let Some(rr) = reranker {
            let top: Vec<String> = order
                .iter()
                .take(*self.rerank_top.read().unwrap())
                .cloned()
                .collect();
            if !top.is_empty() {
                let rerank_meta = *self.rerank_meta.read().unwrap();
                // M35 Task 1：meta 开时对精排窗（rerank_top ~20）逐记忆回溯
                // 首个 lt:t: 指针的 transcript at——进程内直调 store 单查
                // （resolve_pointer：旧格式 PK 回表 / 新格式 owner 唯一索引
                // 定位，µs-ms 级），相对精排 LLM 调用（百 ms 级）可忽略，
                // 不建批量口（避免 backend 面膨胀）。回溯失败（底账读错）
                // warn + 无日期段降级——不回落行时间、不阻断检索（精排是
                // 序增益件非正确性路径，与 rerank 失败保持加权序同款铁则）
                let dates: HashMap<String, Option<String>> = if rerank_meta {
                    let mut d = HashMap::with_capacity(top.len());
                    for id in &top {
                        let date = match by_id.get(id.as_str()) {
                            Some(m) => match self.event_date_of(m).await {
                                Ok(date) => date,
                                Err(e) => {
                                    tracing::warn!(
                                        error = %e,
                                        memory_id = %id,
                                        "rerank date backtrace failed; no date segment"
                                    );
                                    None
                                }
                            },
                            None => None,
                        };
                        d.insert(id.clone(), date);
                    }
                    d
                } else {
                    HashMap::new()
                };
                let texts: Vec<String> = top
                    .iter()
                    .map(|id| {
                        by_id
                            .get(id.as_str())
                            .map(|m| {
                                Self::rerank_text(
                                    m,
                                    rerank_meta,
                                    dates.get(id).and_then(Option::as_deref),
                                )
                            })
                            .unwrap_or_default()
                    })
                    .collect();
                match rr.rerank(q, &texts).await {
                    Ok(pairs) => {
                        // 重复 index 去重（T9-M1）：服务端畸形返回同一 index
                        // 多次时只收首个，防 reordered 出现重复 id 挤掉尾部候选
                        let mut seen = std::collections::HashSet::new();
                        let mut reordered: Vec<String> = pairs
                            .iter()
                            .filter(|(i, _)| seen.insert(*i))
                            .filter_map(|(i, _)| top.get(*i).cloned())
                            .collect();
                        // 服务端漏项/越界 index 防御：漏掉的 top 项按融合序补尾
                        for id in &top {
                            if !reordered.contains(id) {
                                reordered.push(id.clone());
                            }
                        }
                        reordered.extend(order.iter().skip(top.len()).cloned());
                        order = reordered;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "rerank failed; keeping fused order")
                    }
                }
            }
        }
        // ---- M44 T1（spec §12.40）：MMR 多样性选择段（rerank 后、截断前）----
        // 门：mmr_lambda > 0（缺省 0 整段短路——零向量读取零重排，检索
        // 路径逐字节不变，零漂移铁门）且加权序长于 limit（否则无选择面，
        // select 对池 ≤ k 保输入序）。本段位于 embedder 在场分支的管线
        // 尾段——embedder 缺席/嵌入失败的纯 BM25 降级路根本不走这里
        //（无 embedder 形态 MMR 短路零漂移）。**分工（T2 读数驱动返工）：
        // 候选窗截取用融合序**（窗 = 加权 top min(BM25_WEIGHT_WINDOW_CAP,
        // limit×4) 条——4× 余量：limit 内全同簇时窗外异簇仍可入选；上限
        // 沿 M6-B1 钳制教义），**窗内 MMR 打分两项均 cosine**（rel =
        // cos(qvec, cand)，div = 候选两两 cos——spec 公式同域，λ 与纸上
        // 标定同语义；融合分不进 MMR 打分，cands 元组携带仅为窗截取后
        // 的接口保真）。候选向量：knn 路只回 (id, score) 不回向量，走
        // vectors_for(窗内候选 ids) 批取（M45 T1 治 O(库向量量) 全表读
        // 为 O(窗内候选数)——批口与全量读同 id 向量逐位一致，等价换读
        // 零漂移）；缺向量 id 静默缺席（R-M45-2，与「无向量候选压尾」
        // 防御同口径）。
        // 读取失败仅 warn 保持加权序（rerank 失败同款铁则——多样性是序
        // 增益件非正确性路径）。无向量行/维度漂移的候选不参与选择，落选
        // 者一律按原加权序补尾：MMR 只重排呈现序不丢候选，截断语义仍由
        // limit 承担
        let mmr_lambda = *self.mmr_lambda.read().unwrap();
        // M45 T3：MMR 前加权序排名快照（explain 用，无请求零成本）——
        // 选择段实际执行（cands.len() > limit 且向量批读成功）时填充；
        // 呈现序被 MMR 重排后，HitExplain::pre_mmr_rank 与最终呈现位
        // 对照即位移观测
        let mut mmr_pre_rank: HashMap<String, u32> = HashMap::new();
        if mmr_lambda > 0.0 && order.len() > limit {
            let window = BM25_WEIGHT_WINDOW_CAP.min(limit.saturating_mul(4));
            let window_ids: Vec<String> = order.iter().take(window).cloned().collect();
            match self.store.vectors_for(&window_ids).await {
                Ok(pairs) => {
                    let vec_by_id: HashMap<String, Vec<f32>> = pairs
                        .into_iter()
                        .filter(|(_, v)| v.len() == qvec.len())
                        .collect();
                    let cands: Vec<(String, f32, Vec<f32>)> = order
                        .iter()
                        .take(window)
                        .filter_map(|id| {
                            vec_by_id.get(id).map(|v| {
                                (
                                    id.clone(),
                                    score_by_id.get(id).copied().unwrap_or(0.0),
                                    v.clone(),
                                )
                            })
                        })
                        .collect();
                    if cands.len() > limit {
                        // 快照取选择段执行前（= MMR 重排前）的加权序排名
                        if explain {
                            mmr_pre_rank = order
                                .iter()
                                .enumerate()
                                .map(|(i, id)| (id.clone(), (i + 1) as u32))
                                .collect();
                        }
                        let sel = mmr::select(&cands, &qvec, limit, mmr_lambda as f32);
                        let mut seen = std::collections::HashSet::with_capacity(sel.len());
                        let mut reordered: Vec<String> = sel
                            .into_iter()
                            .map(|i| {
                                seen.insert(cands[i].0.as_str());
                                cands[i].0.clone()
                            })
                            .collect();
                        // 落选/无向量/窗外候选按原加权序补尾
                        reordered.extend(
                            order
                                .iter()
                                .filter(|id| !seen.contains(id.as_str()))
                                .cloned(),
                        );
                        order = reordered;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "MMR vector fetch failed; keeping weighted order");
                }
            }
        }
        order.truncate(limit);

        // 组装 SearchHit：score 取（加权后的）融合分；snippet 优先 BM25 高亮，
        // 纯向量命中的条目取正文前 100 字作纯文本摘要；explain 请求时附
        // 分路贡献分解（M11，R-M11-3——恒等式 final = rrf×(1+boost?+cw)×
        // type_w?，权重关/候选缺项时因子按缺失/0/1 形态如实呈现——M40
        // 起 type 项入分解，未开/identity 时键不出现零漂移；M45 起
        // pre_mmr_rank 述 MMR 序位移，选择段执行时在场，不进恒等式）；
        // M86 A2 起 sources 自候选元数据回带（by_id 已在场零额外查询，
        // 候选缺项的瞬时漂移防御路径回空）
        let bm25_by_id: HashMap<&str, &SearchHit> =
            bm25.iter().map(|h| (h.id.as_str(), h)).collect();
        let mut hits = Vec::with_capacity(order.len());
        for id in &order {
            let score = score_by_id.get(id.as_str()).copied().unwrap_or(0.0);
            let snippet = match bm25_by_id.get(id.as_str()) {
                Some(h) => h.snippet.clone(),
                None => by_id
                    .get(id.as_str())
                    .map(|m| excerpt_plain(&m.body))
                    .unwrap_or_default(),
            };
            let explanation = explain.then(|| HitExplain {
                bm25_rank: bm25_rank.get(id.as_str()).copied(),
                vec_rank: vec_rank.get(id).copied(),
                rrf: rrf_by_id.get(id).copied().unwrap_or(0.0),
                recency_boost: explain_parts.get(id).and_then(|(b, _, _)| *b),
                confidence_w: explain_parts.get(id).map(|(_, cw, _)| *cw).unwrap_or(0.0),
                type_w: explain_parts.get(id).and_then(|(_, _, tw)| *tw),
                pre_mmr_rank: mmr_pre_rank.get(id.as_str()).copied(),
                final_score: score,
            });
            hits.push(SearchHit {
                id: id.clone(),
                score,
                snippet,
                explain: explanation,
                sources: by_id
                    .get(id.as_str())
                    .map(|m| m.sources.clone())
                    .unwrap_or_default(),
            });
        }
        // M5-T1：命中 id 异步回写 last_accessed_at（收口点——REST search /
        // MCP mem_search / UI 均经 hybrid_search，回写只此一处；失败仅
        // warn，见 [`Self::touch_hits_async`]）
        self.touch_hits_async(&hits);
        Ok((hits, rewritten, rewritten_time))
    }

    /// 纯 BM25 加权路径（M6-B1 候选窗对称）：embedder 缺失与查询嵌入
    /// 失败两态共用（T9-M2 两态行为一致）——拉足候选窗
    /// `min(BM25_WEIGHT_WINDOW_CAP, max(limit, hybrid_recall 槽位) × mult)`
    /// （mult：行级 ACL 或时间区间任一在场时 3×——M10-TA2 over-fetch
    /// 与融合路同倍率，M13 沿用；M48 §3 扩窗缓解：private 根在飞视同
    /// "过滤在飞"触发同款倍率/上限，R-M48-5 deferred 的过渡方案——view
    /// 在场即覆盖，恒等承载；召回槽位 M27 W1 起可配，缺省
    /// [`HYBRID_RECALL`] = 30；CAP 钳制防全表）→ **融合前过滤**
    /// （行级可见谓词的内存版 + created_at 时间区间（M13，tantivy 无该
    /// 字段——候选元数据逐条判）；两者都需候选元数据，加载失败 → `Err`
    /// fail-closed）→ [`Self::reweight_hits`] 加权、截断回 `limit`。此前
    /// 直接对"已按 limit 截断的页"加权：加权后本应上位的窗外候选永不可见
    /// （页内自嗨重排）；窗不窄于融合路两路召回（召回槽位缺省）即与
    /// hybrid 加权口径对称，上限钳制防全表。全 0 权重 reweight 恒等 → 窗内
    /// 序即 BM25 序、截断后与旧行为一致（limit ≤ 上限时逐位不变）。
    /// explain 分解（M11）：rrf = 原始 BM25 分、bm25_rank 取行过滤前
    /// 的窗口序（被滤条目不出现，A3）。
    ///
    /// `salvage`（M45 ticket）：BM25 通道 DSL 炸开关的传导——两调用点
    /// （embedder 缺席 / 嵌入失败降级）消费的查询可能是 LLM 改写产物
    /// （机器输出，lenient 挽救）或用户原始查询字面（严格 400 契约），
    /// 判据 [`llm_rewrite_salvage`] 由调用方算好传入。
    async fn pure_bm25_weighted(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
        explain: bool,
        salvage: bool,
    ) -> Result<Vec<SearchHit>> {
        // 融合前过滤在场（M13）：行级 ACL 或时间区间任一在场即 3× 倍率
        // （M10-TA2 over-fetch 与融合路同倍率，CAP 钳制防全表）；召回
        // 槽位（M27 W1）缺省 30 = 改前逐字节零漂移。M48 §3 扩窗缓解
        // （R-M48-5 deferred 的过渡方案）：private 根在飞视同过滤在飞，
        // 同款倍率/上限——view 在场本就覆盖（恒等子句，触发面自明）。
        // M86 A7：NOT 排除在场同触发面（候选超采记档倍率 = 同款 3×/CAP，
        // 与融合路 prefilter 对称——排除项占召回槽位不补拉）。
        let time = f.time.as_ref().filter(|t| !t.is_empty());
        let private_in_flight = view.is_some_and(|v| v.private_roots_in_flight());
        let not_filter = f.not_type.as_ref().is_some_and(|v| !v.is_empty())
            || f.not_scope.as_ref().is_some_and(|v| !v.is_empty());
        let mult = if view.is_some() || private_in_flight || time.is_some() || not_filter {
            3
        } else {
            1
        };
        let hybrid_recall = *self.hybrid_recall.read().unwrap();
        let window = BM25_WEIGHT_WINDOW_CAP.min(limit.max(hybrid_recall).saturating_mul(mult));
        // M16：纯 BM25 降级路同经 [`Self::bm25_channel`] 分路（pg_search
        // 形态下 tantivy 为空索引，不走引擎通道会零命中）；salvage 开关
        // 由调用方按查询来源（改写产物/用户字面）判定传入（M45 ticket）
        let mut hits = self.bm25_channel(q, f, window, salvage).await?;
        // 行过滤前快照（explain 用）：BM25 路真排名（1 起）与原始分
        let pure_ctx: HashMap<String, (u32, f32)> = if explain {
            hits.iter()
                .enumerate()
                .map(|(i, h)| (h.id.clone(), ((i + 1) as u32, h.score)))
                .collect()
        } else {
            HashMap::new()
        };
        // 融合前过滤先于加权与截断（M10-TA2 行级 / M13 时间——两者都需
        // 候选元数据：加载失败即检索失败（fail-closed，不得放行未过滤
        // 结果）；候选缺项按不合格处理）。M85（R-M85-4，快审 F5 收口）：
        // TTL 过期隐身同需元数据——**has_ttl 门**（v21 部分索引 EXISTS，
        // O(1)）先行：库内无 TTL 行时纯 BM25 降级路不付全量候选加载
        // 成本（无 TTL 世界回到零额外加载，行为零漂移）。**加载失败
        // 分流**：view/time 在场 → 上抛（fail-closed 原语义，权限/时间
        // 面不得放行未过滤结果）；NOT 在场 → 同上抛（M86 A7 rebase 裁定：
        // 排除语义要求候选集完整才能判「非排除」，放行未过滤结果=可能
        // 泄漏被排除行——与 view/time 同为正确性面 fail-closed）；仅
        // TTL 面在场 → 降级不滤（元数据不可得 = 无法判过期，与缺项保活
        // 同款 fail-open——可用性面不阻断检索，TouchFail 注入面回归锁定）。
        let ttl_gate = !f.include_expired && self.store.has_ttl_memories().await.unwrap_or(true);
        if view.is_some() || time.is_some() || ttl_gate || not_filter {
            let candidates = match self.load_candidates(f).await {
                Ok(c) => c,
                Err(e) => {
                    if view.is_some() || time.is_some() || not_filter {
                        return Err(e);
                    }
                    tracing::warn!(
                        error = %e,
                        "TTL filter metadata load failed; expired rows may surface this round"
                    );
                    Vec::new()
                }
            };
            let by_id: HashMap<&str, &Memory> =
                candidates.iter().map(|m| (m.id.as_str(), m)).collect();
            if let Some(view) = view {
                hits.retain(|h| {
                    by_id
                        .get(h.id.as_str())
                        .copied()
                        .is_some_and(|m| view.is_visible(&m.scope))
                });
            }
            if let Some(range) = time {
                hits.retain(|h| {
                    by_id
                        .get(h.id.as_str())
                        .copied()
                        .is_some_and(|m| range.contains_created(&m.created_at))
                });
            }
            // M85：TTL 过期行隐身（缺项保活——by_id 空 = 全保活，等效不滤）
            if !f.include_expired {
                let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
                hits.retain(|h| match by_id.get(h.id.as_str()) {
                    None => true,
                    Some(m) => m.expires_at.as_deref().is_none_or(|e| e > now.as_str()),
                });
            }
            // M86 A7：NOT 排除——候选集（SQL NOT 下推）已不含排除行，
            // 按成员资格滤除（BM25 面不感知 NOT，排除在此收口；缺项
            // fail-closed 同判——与融合路同口径）
            if not_filter {
                hits.retain(|h| by_id.contains_key(h.id.as_str()));
            }
        }
        let mut hits = self.reweight_hits(hits, f, &pure_ctx, explain).await;
        hits.truncate(limit);
        // M86 A2：溯源指针回填（纯 BM25 降级路）——BM25 通道产物不带底账
        // sources 列（tantivy schema / pg_search SELECT 均无），截断后按命中
        // id 批取（≤limit 行主键查，单次小查询）；失败仅 warn 留空
        //（可用性面，检索结果不受损——降级铁则）
        self.backfill_hit_sources(&mut hits).await;
        self.touch_hits_async(&hits);
        Ok(hits)
    }

    /// 纯 BM25 降级路的 `SearchHit.sources` 回填单点（M86 A2）：按命中 id
    /// 批取底账行回带溯源指针（消费方免二次 `mem_source`）。融合路不走
    /// 本口——组装点候选元数据已在场（by_id，零额外查询）。批取失败仅
    /// warn 留空：sources 是可用性增益件非正确性路径（命中集本身不受
    /// 影响，与 rerank/MMR 失败保序同款铁则）。
    async fn backfill_hit_sources(&self, hits: &mut [SearchHit]) {
        if hits.is_empty() {
            return;
        }
        let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
        match self.store.memories_by_ids(&ids).await {
            Ok(rows) => {
                let by_id: HashMap<&str, &Memory> =
                    rows.iter().map(|m| (m.id.as_str(), m)).collect();
                for h in hits.iter_mut() {
                    if let Some(m) = by_id.get(h.id.as_str()) {
                        h.sources = m.sources.clone();
                    }
                }
            }
            Err(e) => tracing::warn!(
                error = %e,
                "hit sources backfill failed; hits stay without sources (search unaffected)"
            ),
        }
    }

    // ---- M91 T3：transcripts 段混合检索通道（spec 2026-11-29 §1.1/§1.2/§1.3-1） ----

    /// transcripts 段混合检索（M91 T3；T4 起 `pre_rewrite` 双通道共享）：
    /// [`Self::hybrid_search_inner`] 的
    /// 段面同构裁剪——**通道内独立融合**（BM25 + 向量两路 RRF，不与
    /// memory 通道跨层融合，R-M91-1）。管线：守卫
    /// [`Self::transcript_enabled`]（缺省 false → 恒空 Vec——既有行为
    /// 零漂移铁门）→ `limit` 钳 ≥1（控制器裁定：门面统一收口 tantivy/
    /// PG 的 limit=0 分歧，T2 审查 Minor-1）→ [`Self::rewrite_for_bm25`]
    /// 复用（**`pre_rewrite` 在场时直用共享产物不再调 LLM**——M91 T4
    /// 控制器裁定「双改写调用收口」：同请求 memories + transcripts 双
    /// 通道单次改写、产物双消费，[`RewriteProduct`]；改写器在场时
    /// BM25 路吃关键词产物、时间档 tuple 下推向量路
    /// knn；向量路嵌入输入保持原查询——M17 缺省口径；M45 salvage 判据
    /// 同款：真改写产物对本地 tantivy 严格解析炸时 warn 降级空路不 Err
    /// ——检索不因改写产物失败而失败，用户原始字面仍严格上抛）→ BM25 路
    /// （[`StoreBackend::transcript_bm25_native`] 引擎内置优先，`None`
    /// 回落 [`TranscriptIndexer::search`]）→ 向量路（embedder 缺席 /
    /// 嵌入失败 warn 短路——通道内纯 BM25 降级，`[llm]` 缺省不配即关的
    /// 降级铁则；[`StoreBackend::transcript_knn`] 时间档下推）→
    /// [`rrf_fuse`]（同 `rrf_k`/`road_weights` 槽位——与 memory 通道
    /// 共用配置单点）→ 段行回填
    /// （[`StoreBackend::get_transcripts_by_ids`] 单发薄查询；**单行
    /// decode 容错在后端单点**——占位/坏行 warn 跳过，回填缺席的段
    /// 不外浮：会话归属与命中载荷都无从谈起）→ [`session_boost`]
    /// 会话级两级重排（归属 = `session_id` 原生字段剥 `-wNNN` 后缀
    /// 〔[`session_key_of`]〕，**非指针回溯**；k 固定 [`RRF_K`]=60——
    /// R-M91 起步值，不与 `[search] rrf_k` 联动，调参递延 spec §6）→
    /// 组装 [`TranscriptHit`]（snippet = content 前 200 字符，
    /// `TranscriptSummary.excerpt` 同口径）→ truncate(limit) → token
    /// 预算尾裁（`transcript_budget_tokens`：snippet chars/4 近似逐段
    /// 累计，超预算从尾部裁段——AML textual-v1 尾裁语义，首段保底）→
    /// **邻段填充**（M91 T5：`adjacent_w > 0` 时对入选每段查
    /// [`StoreBackend::transcript_neighbors`] 填 `adjacent`——同会话
    /// ±w 相邻段按 w 升序随附，**不占 top_k 名额**；超预算**先裁邻段**
    /// （主段占用后的余量供邻段按命中序入场，超支即停——与「截断先
    /// 丢原文块」同向：邻段是随附证据，主段命中优先保）。
    ///
    /// 两路召回窗 = `min(BM25_WEIGHT_WINDOW_CAP, max(transcript_top_k,
    /// limit))`——`transcript_top_k`（缺省 [`TRANSCRIPT_TOP_K`] = 20）
    /// 是通道独立召回窗（spec §1.2：transcript_hits 独立 top_k），CAP
    /// 钳制沿 M6-B1 教义。owner 等值隔离在两路引擎侧收口（索引 owner
    /// term / knn join 谓词）。时间档只下推向量路（段 tantivy schema 与
    /// 内置 BM25 面无 `at` 字段可滤——与 memories 面 M13 的候选元数据
    /// 过滤不同构，段通道召回窗即过滤窗）。
    pub async fn transcript_search(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
        pre_rewrite: Option<&RewriteProduct>,
    ) -> Result<Vec<TranscriptHit>> {
        if !*self.transcript_enabled.read().unwrap() {
            return Ok(Vec::new());
        }
        let limit = limit.max(1);
        let recall = BM25_WEIGHT_WINDOW_CAP.min(self.transcript_top_k.read().unwrap().max(limit));
        // M60 改写复用（一次调用双产物：关键词喂 BM25 路，时间档下推 knn；
        // 改写器缺席摊平 (None, None)——下游语义与 M17 同）。M91 T4 起
        // `pre_rewrite` 在场时**直用共享产物不再调 LLM**（控制器裁定：
        // 同请求双通道单次改写——memories 通道
        // [`Self::hybrid_search_outcome`] 产出喂入）；缺席时自调（独立
        // 调用面：T6+ eval / 未来调用方——单通道自身仍单次）。
        let (rewritten_kw, time) = match pre_rewrite {
            Some((kw, t)) => (Some(kw.clone()), t.clone()),
            None => match self.rewrite_for_bm25(q).await {
                Some((kw, t)) => (Some(kw), t),
                None => (None, None),
            },
        };
        let q_bm25 = rewritten_kw.clone().unwrap_or_else(|| q.to_string());
        // BM25 路：引擎内置（pg_search 段全文索引）优先，None 回落本地
        // 段 tantivy（sqlite 全链路 / PG 逃生舱）
        let bm25 = match self
            .store
            .transcript_bm25_native(&q_bm25, owner, recall)
            .await
        {
            Some(r) => r?,
            None => match self.t_index.search(&q_bm25, owner, recall) {
                Ok(hits) => hits,
                Err(e) => {
                    if llm_rewrite_salvage(&rewritten_kw, q) {
                        tracing::warn!(error = %e,
                            "transcript bm25 (rewritten query) parse failed; road skipped");
                        Vec::new()
                    } else {
                        return Err(e);
                    }
                }
            },
        };
        // 向量路：embedder 缺席 / 嵌入失败 warn 短路（纯 BM25 降级两态
        // 一致）；knn 维度不符等真错误原样上抛（R-M3-6 fail-closed）。
        // 快照先取（let 语句末释放读锁——不跨 await 持锁，embedder 同款
        // 纪律；if let 形态的临时守卫会活到分支体尾）
        let embedder = self.embedder.read().unwrap().clone();
        let mut vec_hits: Vec<(String, f32)> = Vec::new();
        if let Some(embedder) = embedder {
            match embedder.0.embed_queries(&[q]).await {
                Ok(v) => {
                    let qvec = v.into_iter().next().unwrap_or_default();
                    vec_hits = self
                        .store
                        .transcript_knn(&qvec, recall, owner, time.as_ref())
                        .await?;
                }
                Err(e) => {
                    tracing::warn!(error = %e,
                        "transcript query embedding failed; vector road skipped");
                }
            }
        }
        // RRF 融合（同 rrf_k / road_weights 槽位——与 memory 通道共用）
        let bm25_ids: Vec<String> = bm25.into_iter().map(|(id, _)| id).collect();
        let vec_ids: Vec<String> = vec_hits.into_iter().map(|(id, _)| id).collect();
        let rrf_k = *self.rrf_k.read().unwrap();
        let road_w = *self.road_weights.read().unwrap();
        let mut fused = rrf_fuse(&bm25_ids, &vec_ids, rrf_k, road_w.0, road_w.1);
        if fused.is_empty() {
            return Ok(Vec::new());
        }
        // 段行回填（单发薄查询；容错 decode 在后端单点——控制器裁定，
        // 含 T1 占位 NULL 段行的跳过）。回填缺席段不外浮。
        let ids: Vec<String> = fused.iter().map(|(id, _)| id.clone()).collect();
        let rows = self.store.get_transcripts_by_ids(&ids).await?;
        let by_id: HashMap<String, TranscriptRecord> =
            rows.into_iter().map(|r| (r.id.clone(), r)).collect();
        fused.retain(|(id, _)| by_id.contains_key(id));
        if fused.is_empty() {
            return Ok(Vec::new());
        }
        // 会话级两级重排（会话得分/排名语义见 vector::session_boost）
        let session_weight = *self.session_weight.read().unwrap();
        let sess_of = |id: &str| -> String {
            by_id
                .get(id)
                .map(|r| session_key_of(&r.session_id))
                .unwrap_or_default()
        };
        session_boost(&mut fused, &sess_of, session_weight as f32, RRF_K);
        // 组装（融合序）→ 截断 limit → token 预算尾裁（chars/4 近似；
        // 首段保底：预算过小不至于空手而归——与「截断先丢原文块」的
        // 可用性取向一致）
        let mut hits: Vec<TranscriptHit> = fused
            .into_iter()
            .filter_map(|(id, score)| {
                by_id.get(&id).map(|r| TranscriptHit {
                    session_id: r.session_id.clone(),
                    at: r.at.clone(),
                    agent: r.agent.clone(),
                    project: r.project.clone(),
                    snippet: r.content.chars().take(200).collect(),
                    // T5 填充（下方邻段块）
                    adjacent: Vec::new(),
                    id,
                    score,
                })
            })
            .collect();
        hits.truncate(limit);
        let budget = *self.transcript_budget_tokens.read().unwrap();
        let mut used = 0usize;
        let mut keep = hits.len();
        for (i, h) in hits.iter().enumerate() {
            used += h.snippet.chars().count().div_ceil(4);
            if used > budget && i > 0 {
                keep = i;
                break;
            }
        }
        hits.truncate(keep);
        // T5 邻段填充：对入选每段查 ±adjacent_w 相邻段随附（不占 top_k
        // 名额）；预算余量 = budget - 主段占用（主段已超预算 → 余量 0 →
        // 邻段全裁——「先裁邻段保主段」），余量内邻段按命中序/w 序入场、
        // 超支即停（尾部邻段先出局）。邻段 score 恒 0（非检索命中，随附
        // 上下文不参与排序）；adjacent 不再嵌套（一层随附）。锚定身份取
        // 主段行的 (owner, machine)（fix-1 R-M91-10：跨 owner 同
        // session_id 碰撞下他用户段不随附——M76 身份钳制底线）。
        let adjacent_w = *self.adjacent_w.read().unwrap();
        if adjacent_w > 0 {
            let budget_left = budget.saturating_sub(used);
            let mut used_adj = 0usize;
            'fill: for h in &mut hits {
                // 组装源 by_id 恒含入选段（hits 由 by_id 组装——防御性
                // continue，理论不可达）
                let Some(anchor) = by_id.get(&h.id) else {
                    continue;
                };
                let neighbors = self
                    .store
                    .transcript_neighbors(&h.session_id, &anchor.owner, &anchor.machine, adjacent_w)
                    .await?;
                let mut adj = Vec::with_capacity(neighbors.len());
                let mut exhausted = false;
                for r in neighbors {
                    let snippet: String = r.content.chars().take(200).collect();
                    let t = snippet.chars().count().div_ceil(4);
                    if used_adj + t > budget_left {
                        // 预算耗尽：当前段已入场的部分邻段保留（先裁尾邻段），
                        // 后续命中段不再扩
                        exhausted = true;
                        break;
                    }
                    used_adj += t;
                    adj.push(TranscriptHit {
                        session_id: r.session_id.clone(),
                        at: r.at.clone(),
                        agent: r.agent.clone(),
                        project: r.project.clone(),
                        snippet,
                        score: 0.0,
                        adjacent: Vec::new(),
                        id: r.id,
                    });
                }
                h.adjacent = adj;
                if exhausted {
                    break 'fill;
                }
            }
        }
        Ok(hits)
    }

    /// 单条加权因子分解（M5-T1 公式 `base * (1 + recency_boost + w_c·conf)`
    /// 的部件形态，M11 起供 explain 与两路加权共用）：
    /// - 记忆不在候选集（索引与底账瞬时不一致的防御路径）→ `(None, 0)`
    ///   （final = base，因子按缺失/0 呈现）；
    /// - 从未访问（`last_accessed_at` NULL/不可解析）或 recency 因子关
    ///   （w_r≤0 或 τ≤0）→ `None`（无信号不加成，与 [`vector::recency_boost`]
    ///   对 INFINITY 天的 0.0 结果数值等价——恒等式两侧一致）；
    /// - confidence 贡献 `w_c·conf`（w_c=0 → 0，恒在场）。
    fn weight_parts(
        m: Option<&Memory>,
        w: &SearchWeights,
        now: chrono::DateTime<chrono::Utc>,
    ) -> (Option<f32>, f32) {
        let Some(m) = m else {
            return (None, 0.0);
        };
        let boost = if w.recency_enabled() {
            m.last_accessed_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|t| {
                    let days_ago = (now - t.with_timezone(&chrono::Utc)).num_milliseconds() as f64
                        / 86_400_000.0;
                    recency_boost(days_ago, w.recency_weight, w.recency_tau_days) as f32
                })
        } else {
            None
        };
        let cw = w.confidence_weight as f32 * m.confidence as f32;
        (boost, cw)
    }

    /// 纯 BM25 路径的加权重排（M5-T1 一致性）：按 MemFilter 拉候选元数据
    /// （confidence / last_accessed_at）乘因子后稳定降序。全 0 或空命中 →
    /// 原样返回（零额外开销；explain 请求时仍附分解——rrf=原分、因子
    /// 缺失/0）；元数据加载失败 → warn 降级为不加权（检索绝不因加权
    /// 元数据缺失而失败——降级铁则）。`pure_ctx` 为行过滤前的
    /// (bm25_rank, 原始分) 快照（M11 explain：排名反映 BM25 路真实序，
    /// 被滤条目不出现）。M37（M36 终审 L-1）起 type_weights 非 identity
    /// 时同样生效——`final = bm25 × (1+b+cw) × w_type`（与 hybrid 加权
    /// 段恒等式同构），早退门相应扩展（须 search_weights 与 type_weights
    /// 双 identity 才短路）；identity 时逐字节零漂移。M40：attach 的
    /// explain 分解补 type_w 项（与 hybrid 路同口径收口——identity 时
    /// None 键不出现；Err 分支元数据不可得时随 recency 一并降级缺失）。
    async fn reweight_hits(
        &self,
        mut hits: Vec<SearchHit>,
        f: &MemFilter,
        pure_ctx: &HashMap<String, (u32, f32)>,
        explain: bool,
    ) -> Vec<SearchHit> {
        let weights = *self.search_weights.read().unwrap();
        // type 读快照与 search_weights 同款拿法（hybrid 加权段同构）
        let tw = *self.type_weights.read().unwrap();
        if hits.is_empty() {
            return hits;
        }
        // attach 闭包签名带 type_w（M40）：与分数乘的 `tw.of(&m.type_)`
        // 同值；identity → None（键不出现零漂移）；Err 分支因子整体降级
        // 时同样 None（分数未乘，恒等式两侧一致）
        let attach = |h: &mut SearchHit,
                      rank: u32,
                      rrf: f32,
                      b: Option<f32>,
                      cw: f32,
                      type_w: Option<f32>| {
            if !explain {
                return;
            }
            h.explain = Some(HitExplain {
                bm25_rank: Some(rank),
                vec_rank: None,
                rrf,
                recency_boost: b,
                confidence_w: cw,
                type_w,
                // M45 T3：降级路 MMR 结构性缺席（无 embedder 即无 MMR 段）
                // ——恒 None 键不出现（与 hybrid 路字段同构收口）
                pre_mmr_rank: None,
                final_score: h.score,
            });
        };
        // 早退门补 `tw.is_identity()`（M37，与 hybrid 段门条件同构）：type
        // 非 identity 时不得早退——否则配置了 type_weights 的部署在降级
        // 态（embedder 缺席/嵌入失败）静默失去 type routing；双 identity
        // 时早退路径原样（零漂移硬门）
        if weights.all_disabled() && tw.is_identity() {
            for (i, h) in hits.iter_mut().enumerate() {
                let (rank, rrf) = pure_ctx
                    .get(&h.id)
                    .copied()
                    .unwrap_or(((i + 1) as u32, h.score));
                attach(h, rank, rrf, None, 0.0, None);
            }
            return hits;
        }
        match self.load_candidates(f).await {
            Ok(candidates) => {
                let by_id: HashMap<&str, &Memory> =
                    candidates.iter().map(|m| (m.id.as_str(), m)).collect();
                let now = chrono::Utc::now();
                for (i, h) in hits.iter_mut().enumerate() {
                    let (b, cw) =
                        Self::weight_parts(by_id.get(h.id.as_str()).copied(), &weights, now);
                    let (rank, rrf) = pure_ctx
                        .get(&h.id)
                        .copied()
                        .unwrap_or(((i + 1) as u32, h.score));
                    h.score = rrf * (1.0 + b.unwrap_or(0.0) + cw);
                    // type 路由第三因子（M37 贯通降级路，hybrid 加权段
                    // 同构）：`1.0 + b + cw` 乘完后再乘 w_type——final =
                    // bm25 × (1+b+cw) × w_type；行缺项（by_id 无该 id——
                    // 索引与底账瞬时漂移）按 1 兜底（identity，不惩罚不
                    // 放大）；identity 全 1 时 ×1.0 IEEE 精确（逐字节
                    // 零漂移）。M40：该值同步进 attach 的 explain 分解
                    //（identity 时记 None，键不出现）
                    let type_factor = by_id
                        .get(h.id.as_str())
                        .map_or(1.0, |m| tw.of(&m.type_) as f32);
                    h.score *= type_factor;
                    let type_w = if tw.is_identity() {
                        None
                    } else {
                        Some(type_factor)
                    };
                    attach(h, rank, rrf, b, cw, type_w);
                }
                // 降序稳定重排：平手保持 BM25 序
                hits.sort_by(|a, b| {
                    b.score
                        .partial_cmp(&a.score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                hits
            }
            Err(e) => {
                tracing::warn!(error = %e,
                    "weighted ranking metadata unavailable; keeping BM25 order");
                // by_id 整体不可得 → type 因子一并降级（recency 同口径：
                // type_ 只能来自候选元数据，检索绝不因加权元数据缺失而
                // 失败——降级铁则）
                for (i, h) in hits.iter_mut().enumerate() {
                    let (rank, rrf) = pure_ctx
                        .get(&h.id)
                        .copied()
                        .unwrap_or(((i + 1) as u32, h.score));
                    attach(h, rank, rrf, None, 0.0, None);
                }
                hits
            }
        }
    }

    /// 命中 id 异步回写 last_accessed_at（M5-T1，fire-and-forget）：克隆
    /// store Arc 丢给后台任务，[`StoreBackend::touch_accessed`] 失败仅 warn
    /// ——回写永不上抛、永不阻塞检索响应。空命中空转。
    fn touch_hits_async(&self, hits: &[SearchHit]) {
        if hits.is_empty() {
            return;
        }
        let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
        let store = Arc::clone(&self.store);
        tokio::spawn(async move {
            if let Err(e) = store.touch_accessed(&ids).await {
                tracing::warn!(error = %e,
                    "touch_accessed failed; last_accessed_at stays stale (search unaffected)");
            }
        });
    }

    /// MemFilter → 向量路候选记忆（type/scope 过滤 + active|pending 可见性，
    /// 与 [`Indexer::search`] 的状态语义一致）。M62 起 type/scope 列表原样
    /// 下推（SQL IN / 段列表 OR——字段内 OR 语义与 tantivy/knn 同口径）。
    /// M86 A7：not_type/not_scope 同随 SQL 下推——候选集（= 两路融合管线
    /// 的 by_id 元数据面）**不含排除行**：向量路候选在下方 knn 结果的
    /// by_id 成员滤除点后滤（KnnFilter 不扩展，融合后后滤口径），BM25 路
    /// 命中按 by_id 成员资格滤除（M13 时间过滤同点位）。召回窗口固定、
    /// 排除项占槽不补拉（候选超采由 prefilter 触发面 3× 倍率承载——
    /// 记档倍率同 M10/M13）。
    async fn load_candidates(&self, f: &MemFilter) -> Result<Vec<Memory>> {
        let mems = self
            .store
            .list_memories(
                f.type_.as_deref(),
                None,
                f.scope.as_deref(),
                f.not_type.as_deref(),
                f.not_scope.as_deref(),
                u32::MAX,
                0,
            )
            .await?;
        Ok(mems
            .into_iter()
            .filter(|m| match &f.status {
                Some(s) => m.status == *s,
                None => matches!(m.status, MemoryStatus::Active | MemoryStatus::Pending),
            })
            .collect())
    }

    /// 补齐缺失向量：一次扫描全部无向量行（id 升序），按 `batch` 条一批
    /// （缺省建议 32）逐条 [`Self::embed_memory`]。幂等（已有向量行不动）；
    /// 单条失败计数后继续——失败行保持缺失，下次调用重扫重试
    /// （一次性扫描 + 游标推进，失败行不会占住批窗口卡死循环）。
    /// embedder 为 `None` 时 0/0 空转（能力关闭不报错）。
    pub async fn backfill_embeddings(&self, batch: usize) -> Result<BackfillReport> {
        let mut report = BackfillReport::default();
        if self.embedder.read().unwrap().is_none() {
            tracing::warn!("embed backfill: embedder not configured; nothing to do");
            return Ok(report);
        }
        let batch = batch.max(1);
        // 全量 id 扫描（与 get_all_vectors 同规模量级，README 注明上限）；
        // 逐批嵌入，避免失败行反复占住 SQL LIMIT 窗口
        let missing = self
            .store
            .memories_without_vector(i64::MAX as usize)
            .await?;
        for chunk in missing.chunks(batch) {
            for id in chunk {
                match self.embed_memory(id).await {
                    Ok(()) => report.embedded += 1,
                    Err(e) => {
                        report.errors += 1;
                        tracing::warn!(memory_id = %id, error = %e,
                            "embed backfill: memory failed; stays missing until next backfill");
                    }
                }
            }
        }
        Ok(report)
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

    /// 建目录索引并按底账全量重建；供 `open` 的两次尝试复用。
    fn open_index_dir(dir: &Path, mems: &[Memory]) -> Result<Indexer> {
        let index = Indexer::create(dir)?;
        index.rebuild(mems)?;
        Ok(index)
    }

    /// 建段索引目录并按底账全量重建（M91 T2，[`Self::open_index_dir`]
    /// 的段面同构）；供 `assemble` 段索引两次尝试复用。守卫过滤
    /// （R-M91-3/7）在 [`TranscriptIndexer::rebuild`] 内单点收口。
    fn open_transcript_index_dir(
        dir: &Path,
        segs: &[TranscriptRecord],
    ) -> Result<TranscriptIndexer> {
        let index = TranscriptIndexer::create(dir)?;
        index.rebuild(segs)?;
        Ok(index)
    }
}

/// 纯文本摘要（无 BM25 高亮时的 snippet 兜底）：正文前 100 字，超长加省略号。
/// M16 起两处消费：向量路命中兜底（融合组装）与 pg_search 通道命中兜底
///（`pg.rs` 的 [`crate::backend::StoreBackend::bm25_search`]——pg_search 无
/// tantivy 式高亮，正文前 100 字纯文本同源）。
pub(crate) fn excerpt_plain(body: &str) -> String {
    let trimmed = body.trim();
    let mut s: String = trimmed.chars().take(100).collect();
    if trimmed.chars().count() > 100 {
        s.push('…');
    }
    s
}

/// 快照临时名（M6-B2 原子写，R-M6-2）：正式名 + `.tmp`。两步落盘（写
/// 临时名 → rename 到正式名）的中间产物——强退/断电至多留下 .tmp 残留
/// （下一轮快照覆盖 + 启动清扫 [`sweep_snapshot_tmp`] 回收），正式名
/// 要么完整要么不存在，恢复侧与备份 prune 只认正式名
/// （`lingtai-*.{db,dump}`）。两后端（sqlite `VACUUM INTO` / pg
/// `pg_dump -Fc`）同法。
pub(crate) fn snapshot_tmp_path(dst: &Path) -> PathBuf {
    let mut s = dst.as_os_str().to_os_string();
    s.push(".tmp");
    PathBuf::from(s)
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

/// 错误链中是否为 tantivy 索引锁被占（`TantivyError::LockFailure`，
/// 0.24 的 writer 以 fs4 文件锁实现，锁忙时即此变体）。
/// 该错误意味着另一进程正持有本 data-dir 的索引，不是缓存损坏。
fn is_index_lock_held(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<tantivy::TantivyError>(),
            Some(tantivy::TantivyError::LockFailure(..))
        )
    })
}

/// 清洗 LLM 改写产物为可用 BM25 查询串（M17 纯函数，表驱动单测锁定）：
/// trim → 剥首尾引号/反引号（双/单/反引号混剥）→ 空白折叠为单空格 →
/// 256 字符截断（按字符边界，不切碎 UTF-8）。清洗后为空（纯空白/纯
/// 引号）→ `None`（调用方回落原查询）。
fn clean_rewrite(raw: &str) -> Option<String> {
    let folded: String = raw
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if folded.chars().count() > 256 {
        // >256 必非空，截断结果恒 Some
        Some(folded.chars().take(256).collect())
    } else {
        (!folded.is_empty()).then_some(folded)
    }
}

/// hybrid 面改写产物消费点的 salvage 判定（M45 ticket）：LLM 改写产物是
/// 机器输出（无 UX 契约），DSL 炸字符（`error:` 字段前缀/孤立引号——
/// M43/M45 实证形态）交给 lenient 挽救而非 Err 上抛。判定面精确到
/// 「真改写产物」：`Some` 且不等于原查询——`None`（改写器缺席）与回落
/// 串 == 原查询（[`clean_rewrite`] 清空 / chat 调用失败的降级路）消费的
/// 都是**用户键入**查询字面，严格 400 契约（REST 面语义源）不动。
fn llm_rewrite_salvage(rewritten: &Option<String>, original: &str) -> bool {
    rewritten.as_deref().is_some_and(|r| r != original)
}

/// 段 session_id（`{会话键}-wNNN`，ingest 切段公共层的窗编号后缀）→
/// 会话键（M91 T3，会话级两级重排的分组键）：`rsplit_once("-w")` 只剥
/// **末位**窗编号分量（会话键自身含 `-w` 前缀成分不误剥——取最后一次
/// 出现）；末位分量非纯数字（如 `x-wiki`）或无 `-w` 分量的原生形态
/// 原样返回（防御性兜底——非 ingest 段落不参与本通道，形态不符不
/// 强拆）。与 T5 `transcript_neighbors` 的 `{key}-w{nnn}` 解析同键域。
fn session_key_of(session_id: &str) -> String {
    match session_id.rsplit_once("-w") {
        Some((key, suffix)) if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) => {
            key.to_string()
        }
        _ => session_id.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::index::MemFilter;
    use crate::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript, TranscriptRecord};

    use super::{Lingtai, clean_rewrite};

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

    /// 清洗规则表驱动锁定（M17 纯函数 [`clean_rewrite`]）：trim/剥引号/
    /// 空白折叠/256 字符截断逐规则验证；纯空白与纯引号 → `None`（调用方
    /// 回落原查询）；正常关键词串恒等。
    #[test]
    fn clean_rewrite_rules_table() {
        // (输入, 期望) —— 恒等/剥壳/折叠/截断/清空五类
        let cases: &[(&str, Option<&str>)] = &[
            // 恒等：正常关键词串原样通过
            ("keyword甲 keyword乙", Some("keyword甲 keyword乙")),
            ("连接池 pgbouncer 重试", Some("连接池 pgbouncer 重试")),
            // 首尾空白（trim 在剥引号之前——引号外的空白先掉）
            ("  keyword甲 keyword乙  ", Some("keyword甲 keyword乙")),
            // 剥首尾引号/反引号：双引号
            ("\"keyword甲 keyword乙\"", Some("keyword甲 keyword乙")),
            // 单引号
            ("'keyword甲 keyword乙'", Some("keyword甲 keyword乙")),
            // 反引号
            ("`keyword甲 keyword乙`", Some("keyword甲 keyword乙")),
            // 混合引号壳（trim_matches 对整个引号字符集混剥）
            ("`\"'keyword甲'\"`", Some("keyword甲")),
            // 引号只剥首尾壳：正文中间的引号保留（本例首尾非引号、原样）
            (
                "keyword甲 \"中间引号\" keyword乙",
                Some("keyword甲 \"中间引号\" keyword乙"),
            ),
            // 空白折叠：制表/换行/多空格折为单空格
            (
                "keyword甲\tkeyword乙\n\n  keyword丙",
                Some("keyword甲 keyword乙 keyword丙"),
            ),
            // 纯空白 → None
            ("   \n\t  ", None),
            // 纯引号（剥壳后空）→ None
            ("\"\"''``", None),
            ("'", None),
        ];
        for (raw, want) in cases {
            assert_eq!(
                clean_rewrite(raw).as_deref(),
                *want,
                "clean_rewrite({raw:?}) 应为 {want:?}"
            );
        }
    }

    /// 256 字符截断（按字符边界，不切碎 UTF-8）：257 字 ASCII 串与
    /// 257 字多字节中文串各取前 256；256 恰好边界不截。
    #[test]
    fn clean_rewrite_truncates_at_256_chars() {
        let ascii_257 = "a".repeat(257);
        assert_eq!(
            clean_rewrite(&ascii_257).as_deref(),
            Some("a".repeat(256).as_str()),
            "257 字 ASCII 截前 256"
        );
        // 多字节字符按字符（非字节）计数：257 个中文「词」截前 256
        let zh_257 = "词".repeat(257);
        let got = clean_rewrite(&zh_257).unwrap();
        assert_eq!(got.chars().count(), 256, "按字符边界截断");
        assert_eq!(got, "词".repeat(256), "不切碎 UTF-8");
        // 恰 256：不截
        let zh_256 = "词".repeat(256);
        assert_eq!(clean_rewrite(&zh_256).as_deref(), Some(zh_256.as_str()));
        // 截断前先剥壳折叠：带引号壳的 257 字串剥壳后再计 256
        let quoted = format!("\"{}\"", "b".repeat(300));
        assert_eq!(
            clean_rewrite(&quoted).as_deref(),
            Some("b".repeat(256).as_str())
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

    // ---- M60：改写次行协议解析（R-M60-1/2）----

    /// `TIME:` 协议矩阵：合法双界/显式无时间意图/单界空段×2/前缀不符
    /// （大小写敏感）/缺竖线/段非法透传拒/倒挂拒/两段皆空弃档/
    /// R1 补——次行后拖第三行（多行容错，段值不被污染）。
    #[test]
    fn parse_rewrite_time_protocol_matrix() {
        use super::parse_rewrite_time;
        // 合法双界
        assert!(
            parse_rewrite_time("TIME:2026-11-16T00:00:00+08:00|2026-11-23T00:00:00+08:00")
                .is_some()
        );
        // 显式无时间意图
        assert!(parse_rewrite_time("TIME:-").is_none());
        // 单界空段×2
        assert!(parse_rewrite_time("TIME:|2026-11-23T00:00:00Z").is_some());
        assert!(parse_rewrite_time("TIME:2026-11-16T00:00:00Z|").is_some());
        // 前缀不符（大小写敏感）
        assert!(parse_rewrite_time("time:2026-11-16T00:00:00Z|2026-11-23T00:00:00Z").is_none());
        assert!(parse_rewrite_time("2026-11-16|2026-11-23").is_none());
        // 缺竖线
        assert!(parse_rewrite_time("TIME:2026-11-16T00:00:00Z").is_none());
        // 段非法 → 透传 from_rewrite_pair 拒
        assert!(parse_rewrite_time("TIME:bogus|2026-11-23T00:00:00Z").is_none());
        // 倒挂 → 拒
        assert!(parse_rewrite_time("TIME:2026-11-23T00:00:00Z|2026-11-16T00:00:00Z").is_none());
        // 两段皆空 → None（等价弃档）
        assert!(parse_rewrite_time("TIME:|").is_none());
        // R1（I-1，spec §2「多于两行 → 只取前两行」）：次行后拖第三行 →
        // 仍解析成功且段值不被第三行污染（啰嗦容错）
        let r = parse_rewrite_time(
            "TIME:2026-11-16T00:00:00Z|2026-11-23T00:00:00Z\n（附言：以上为换算结果，供参考）",
        )
        .expect("次行后的啰嗦行应被忽略");
        assert_eq!(r.since.as_deref(), Some("2026-11-16T00:00:00.000000000Z"));
        assert_eq!(r.until.as_deref(), Some("2026-11-23T00:00:00.000000000Z"));
        // `TIME:-` 后拖行同口径：取首子行 → 无时间意图
        assert!(parse_rewrite_time("TIME:-\n（附言）").is_none());
    }

    /// 双产物 system prompt：首行语义指令与 M17 常量逐字保留（只追加
    /// 时间协议段）；now 锚与 `TIME:` 协议段在场（R-M60-3/§5）。
    #[test]
    fn rewriter_sys_prompt_keeps_first_line_semantics_and_anchors_now() {
        // R-M60-3/§5：首行语义指令与 M17 常量逐字保留（只追加时间协议段）
        let p = super::rewriter_sys_prompt("2026-11-27T12:00:00+08:00");
        assert!(p.contains("你是中文全文检索的查询改写器。把用户的自然语言问题改写为最适合 BM25 检索的关键词查询：提炼实体、术语与同义关键词，用空格分隔；保留专有名词原文；不解释、不回答问题；至多 20 个词。"));
        assert!(p.contains("当前时刻：2026-11-27T12:00:00+08:00"));
        assert!(p.contains("TIME:"));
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
    use super::{AutoReviewPolicy, BackfillReport, Lingtai, session_key_of};
    use crate::backend::VersionRow;
    use crate::index::{HitExplain, MemFilter};
    use crate::llm::{ChatCfg, ChatClient, EmbedCfg, RerankerCfg};
    use crate::model::{
        Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript, ProposalPatch,
        TranscriptRecord,
    };
    use crate::vector::{Embedder, Reranker};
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
    /// 在 T6 `index_transcript` 收口，此处手动等价——行落账 + t_index.add）。
    async fn ingest_one_segment(
        lt: &Lingtai,
        owner: &str,
        session_id: &str,
        content: &str,
    ) -> TranscriptRecord {
        let rec = lt
            .store
            .upsert_transcript(&NewTranscript {
                owner: owner.into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: session_id.into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            })
            .await
            .unwrap();
        lt.t_index.add(&rec).unwrap();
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
        *lt.transcript_enabled.write().unwrap() = true;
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
        *lt.transcript_enabled.write().unwrap() = true;
        ingest_one_segment(&lt, "o1", "a-w001", "蓝绿发布的第一段正文内容甲").await;
        ingest_one_segment(&lt, "o1", "b-w001", "蓝绿发布的第二段正文内容乙").await;
        // 缺省预算 16_000：两段都在
        let both = lt
            .transcript_search("蓝绿发布", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(both.len(), 2, "缺省预算不裁：{both:?}");
        // 预算 1 token：每段估算 >1 → 尾裁至首段（保底）
        *lt.transcript_budget_tokens.write().unwrap() = 1;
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
        *lt.transcript_enabled.write().unwrap() = true;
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
        *lt.adjacent_w.write().unwrap() = 1;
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
        *lt.transcript_enabled.write().unwrap() = true;
        *lt.adjacent_w.write().unwrap() = 1;
        // 预算 3 = 恰够主段 s-w002（3 tok）：主段在场、邻段全裁
        *lt.transcript_budget_tokens.write().unwrap() = 3;
        let hits = lt
            .transcript_search("执行切换", "o1", 5, None)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "主段命中保住：{hits:?}");
        assert_eq!(hits[0].session_id, "s-w002");
        assert!(hits[0].adjacent.is_empty(), "超预算先裁邻段：{hits:?}");
        // 预算 7 = 主段 3 + 余量 4：s-w001（4 tok）入场、s-w003（3 tok）
        // 超余量出局（尾部邻段先出局）
        *lt.transcript_budget_tokens.write().unwrap() = 7;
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
        *lt.transcript_budget_tokens.write().unwrap() = 10;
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
        *lt.transcript_enabled.write().unwrap() = true;
        *lt.adjacent_w.write().unwrap() = 1;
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
        *lt.transcript_enabled.write().unwrap() = true;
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

    /// M91 T3：会话键剥离——只剥末位 `-wNNN` 窗编号（rsplit_once 语义，
    /// 会话键自身含 `-w` 成分不误剥）；末位非数字 / 无后缀形态原样返回
    /// （防御性兜底）。
    #[test]
    fn session_key_strips_trailing_window_suffix_only() {
        let k = session_key_of;
        assert_eq!(k("s-w001"), "s");
        assert_eq!(k("sess-t-w012"), "sess-t");
        assert_eq!(k("weave-w02-w007"), "weave-w02");
        assert_eq!(k("x-wiki"), "x-wiki");
        assert_eq!(k("plain"), "plain");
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
        lt.set_transcript_enabled(true);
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
        let hits = lt.t_index.search("蓝绿", "o1", 5).unwrap();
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
        assert_eq!(kind, crate::ReplaceKind::Rewrite);

        // 旧 id 零残留（双面：段文档 + 段向量行）
        assert!(
            lt.t_index.search("蓝绿", "o1", 5).unwrap().is_empty(),
            "轮换后旧段文档须出索引"
        );
        assert_eq!(
            transcript_vec_rows(dir.path(), &old.id),
            0,
            "轮换后旧段向量行须删除"
        );
        // 新行双在场
        let hits = lt.t_index.search("回退分支", "o1", 5).unwrap();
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

    /// 索引守卫的向量面（R-M91-3/7 写入收口在 [`Lingtai::index_transcript`]）：
    /// untrusted 段与 docs 键域段（`-p` 分量）经 capture 落库但**向量行与
    /// 段文档双跳过**（隔离的是检索召回——段向量行同样会被
    /// `transcript_knn` 召回，不能只挡文档）。
    #[tokio::test]
    async fn capture_guarded_segments_skip_vector_and_doc() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        lt.set_transcript_enabled(true);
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
            lt.t_index.search("守卫段", "o1", 5).unwrap().is_empty(),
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

        lt.set_rrf_k(600);
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        approx_f32(find(&hits, &a_id), 1.0 / 601.0);
        approx_f32(find(&hits, &b_id), 1.0 / 602.0);

        lt.set_rrf_k(1);
        let hits = lt
            .hybrid_search(QUERY, &MemFilter::default(), 10)
            .await
            .unwrap();
        approx_f32(find(&hits, &a_id), 1.0 / 2.0);
        approx_f32(find(&hits, &b_id), 1.0 / 3.0);

        // 0 钳 1：与 k=1 等价（rank 从 1 起，k=0 虽无除零但属退化配置）
        lt.set_rrf_k(0);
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
        lt.set_road_weights(1.0, 1.0);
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
                Lingtai::rerank_text(&m, false, Some("2026-03-15")),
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
            Lingtai::rerank_text(
                &mem(vec!["a", "b"], "2026-11-21T08:00:00Z"),
                true,
                Some("2026-03-15")
            ),
            "T\n\nB\n[2026-03-15] tags: a,b",
            "日期段 = 事件日期（transcript at），非 created_at"
        );
        // tags 空：止于 `]`，无 " tags:" 尾巴
        assert_eq!(
            Lingtai::rerank_text(
                &mem(vec![], "2026-11-21T08:00:00Z"),
                true,
                Some("2026-03-15")
            ),
            "T\n\nB\n[2026-03-15]"
        );
        // 事件日期 None：无日期段——created_at（2026-11-21）不得回落顶替
        //（M35 行为变化锁：现状 M27 是 created_at 恒在前缀）
        assert_eq!(
            Lingtai::rerank_text(&mem(vec!["a"], "2026-11-21T08:00:00Z"), true, None),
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
                .upsert_transcript(&NewTranscript {
                    owner: "hjx".into(),
                    machine: "mac-1".into(),
                    project: "p".into(),
                    session_id: format!("s-{i}"),
                    agent: "claude-code".into(),
                    content: format!("会话原文 {i}"),
                    untrusted: false,
                })
                .await
                .unwrap();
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
        lt.set_rerank_meta(true);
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
                    .any(|(m, d)| &Lingtai::rerank_text(m, true, Some(d)) == t),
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
        lt.set_rerank_meta(true);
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
            .upsert_transcript(&NewTranscript {
                owner: "hjx".into(),
                machine: "mac-1".into(),
                project: "p".into(),
                session_id: "s-1".into(),
                agent: "claude-code".into(),
                content: content.into(),
                untrusted: false,
            })
            .await
            .unwrap();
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
            Lingtai::rerank_text(&mem, true, Some(&at_face)),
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
        lt.set_rewrite_both(true);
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
            lt.set_hybrid_recall(40);
            let hits = lt
                .hybrid_search("窗位", &MemFilter::default(), 100)
                .await
                .unwrap();
            assert_eq!(hits.len(), 40, "槽位 40：BM25 路 over-fetch 随槽位扩窗");
            lt.set_hybrid_recall(0);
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
                vectors_for_ids: Default::default(),
                fail_aliases: std::sync::atomic::AtomicBool::new(false),
                get_all_vectors_calls: Default::default(),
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
            lt.set_hybrid_recall(40);
            let _ = lt
                .hybrid_search_visible("窗位", &MemFilter::default(), &view, 10)
                .await
                .unwrap();
            assert_eq!(
                inject.knn_ks.lock().unwrap().last(),
                Some(&40),
                "槽位 40：窗 min(200, max(40, 3×10)) = 40"
            );
            lt.set_hybrid_recall(250);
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
            lt.set_search_weights(crate::vector::SearchWeights {
                recency_weight: 0.0,
                confidence_weight: 10.0,
                recency_tau_days: 30.0,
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
            lt.set_hybrid_recall(41);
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

    // ---- M44 T1：MMR 多样性选择段（管线三态：开/关/降级）----

    /// 双主题语料（M44 读数实证的 cross-topic 形态，T2 返工后按 spec
    /// 公式（两项均 cosine）重设几何）：查询 q=[1,0]；A 簇五条在 q 一侧
    /// 张角 20°–22°（互相 cosine≥0.999，对 q cosine 0.940→0.927 依
    /// 插入序递减）；B 簇两条互相重合、在 q **另一侧**张角 35°（对 q
    /// cosine 0.819，与 A 簇夹角 55°–57° → cosine 0.55–0.57）。纯相关
    /// 序（cos 或融合序同序——查询与全部正文零字符重叠，BM25 路空，
    /// 融合序 = 纯向量路 rank 序）A1..A5 全部高于 B → 无 MMR 时 B 簇
    /// 整体被同簇挤出 top-5；λ=0.7 下 0.7·Δrel(0.083) < 0.3·Δsim(0.43)
    /// → B1 第二条入窗（spec 公式的均衡点，T1 语料在旧 rel 形态下
    /// 构造、新公式下 B 的 rel 差不可越——故重设）。
    const MMR_QUERY: &str = "正交双题探测问句";
    const MMR_A_BODY: &str = "甲簇同向近邻载荷样例";
    const MMR_B_BODY: &str = "乙簇同向近邻载荷样例";

    async fn seed_two_topic_corpus(lt: &Lingtai) -> (Vec<String>, Vec<String>) {
        // 依插入序对查询 [1, 0] 的 cosine 递减（张角 20°→22°，单位向量
        // 近似——向量路 rank = 插入序，融合序 = a_ids 原序，断言可读）
        let a_vecs: [[f32; 2]; 5] = [
            [0.93969, 0.34202], // 20.0°
            [0.93667, 0.35021], // 20.5°
            [0.93358, 0.35837], // 21.0°
            [0.93042, 0.36650], // 21.5°
            [0.92718, 0.37461], // 22.0°
        ];
        let mut a_ids = Vec::with_capacity(a_vecs.len());
        for v in a_vecs {
            let m = lt.add(sem(None, MMR_A_BODY, "personal:hjx")).await.unwrap();
            lt.store.upsert_vector(&m.id, 2, &v).await.unwrap();
            a_ids.push(m.id);
        }
        let mut b_ids = Vec::with_capacity(2);
        for _ in 0..2 {
            let m = lt.add(sem(None, MMR_B_BODY, "personal:hjx")).await.unwrap();
            // 张角 −35°（q 另一侧）：与 A 簇夹角 55°–57°，远簇
            lt.store
                .upsert_vector(&m.id, 2, &[0.81915, -0.57358])
                .await
                .unwrap();
            b_ids.push(m.id);
        }
        (a_ids, b_ids)
    }

    /// 假 embeddings：只应答 MMR 双主题查询（[1, 0]——A/B 簇张角平分线）。
    async fn mmr_query_embedding_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .and(body_json(json!({
                "model": "test-embed-model",
                "input": [MMR_QUERY],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [1.0, 0.0]}]
            })))
            .mount(&server)
            .await;
        server
    }

    /// ② 零漂移锁：`mmr_lambda = 0`（缺省/显式）输出与关态逐字节同序；
    /// 开过 λ>0 再退回 0，输出仍逐字节回到关态（λ 可完全退场，不留痕）。
    #[tokio::test]
    async fn mmr_lambda_zero_off_state_is_byte_identical() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let (a_ids, _b_ids) = seed_two_topic_corpus(&lt).await;
        let server = mmr_query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 显式 λ=0（= 缺省关态）：纯相关度序，A 簇霸占 top-5
        lt.set_mmr_lambda(0.0);
        let off = lt
            .hybrid_search(MMR_QUERY, &MemFilter::default(), 5)
            .await
            .unwrap();
        assert_eq!(
            off.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            a_ids,
            "λ=0 关态 = 纯相关度序（同簇霸占 top-5）"
        );
        // 开一轮 λ>0 再退回 0：逐字节回到关态（零漂移锁）
        lt.set_mmr_lambda(0.7);
        let _on = lt
            .hybrid_search(MMR_QUERY, &MemFilter::default(), 5)
            .await
            .unwrap();
        lt.set_mmr_lambda(0.0);
        let off2 = lt
            .hybrid_search(MMR_QUERY, &MemFilter::default(), 5)
            .await
            .unwrap();
        assert_eq!(
            format!("{off:?}"),
            format!("{off2:?}"),
            "λ 退场后逐字节同序"
        );
    }

    /// ③ λ>0 双主题场景：MMR 选择段使第二主题代表入 top-5——首条仍纯
    /// 相关度 argmax（A1），第二条换异簇 B1（近重复 A2 被多样性惩罚
    /// 压后），随后同簇按相关度补位；全序确定性锁定。
    #[tokio::test]
    async fn mmr_lambda_positive_admits_second_topic() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let (a_ids, b_ids) = seed_two_topic_corpus(&lt).await;
        let server = mmr_query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        // 前置（读数实证回放）：λ=0 第二主题被同簇挤出 top-5
        let off = lt
            .hybrid_search(MMR_QUERY, &MemFilter::default(), 5)
            .await
            .unwrap();
        assert!(
            !off.iter().any(|h| b_ids.contains(&h.id)),
            "λ=0：B 簇整体在 top-5 外"
        );

        // λ=0.7：B1 入 top-5（位 2），序确定性锁定
        lt.set_mmr_lambda(0.7);
        let on = lt
            .hybrid_search(MMR_QUERY, &MemFilter::default(), 5)
            .await
            .unwrap();
        assert_eq!(
            on.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![
                a_ids[0].clone(),
                b_ids[0].clone(),
                a_ids[1].clone(),
                a_ids[2].clone(),
                a_ids[3].clone(),
            ],
            "A1（argmax 相关度）→ B1（异簇入窗）→ A2 → A3 → A4"
        );
    }

    /// ④ 无 embedder 纯 BM25 形态：λ>0 与 λ=0 输出逐字节同序（MMR 段
    /// 只在 embedder 在场的管线尾段，降级路根本不走）；向量行在场与否
    /// 无关（短路门是 embedder 在场性，不是「无向量」）。
    #[tokio::test]
    async fn mmr_no_embedder_form_short_circuits_zero_drift() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let m1 = lt
            .add(sem(None, "连接池上限调优语句甲", "personal:hjx"))
            .await
            .unwrap();
        let m2 = lt
            .add(sem(None, "连接池上限调优语句乙", "personal:hjx"))
            .await
            .unwrap();
        lt.store
            .upsert_vector(&m1.id, 2, &[0.99, 0.05])
            .await
            .unwrap();
        lt.store
            .upsert_vector(&m2.id, 2, &[0.7, 0.7])
            .await
            .unwrap();

        lt.set_mmr_lambda(0.7);
        let on = lt
            .hybrid_search("连接池 调优", &MemFilter::default(), 5)
            .await
            .unwrap();
        lt.set_mmr_lambda(0.0);
        let off = lt
            .hybrid_search("连接池 调优", &MemFilter::default(), 5)
            .await
            .unwrap();
        assert!(!on.is_empty(), "语料可检索（防空集空比较）");
        assert_eq!(
            format!("{on:?}"),
            format!("{off:?}"),
            "纯 BM25 降级路 MMR 短路零漂移"
        );
    }

    /// ⑤ M45 T1 效率锚：MMR 段向量读面 = **窗内候选数**（vectors_for
    /// 批口），get_all_vectors 全表读退役（TouchFail 双记录面实证——
    /// 每查询 O(库向量量) 治成 O(窗内候选数)）。窗 = min(CAP, limit×4)，
    /// 12 条候选 + limit=2 → 窗 8；截断语义仍由 limit 承担。
    #[tokio::test]
    async fn mmr_vector_read_surface_is_window_not_full_table() {
        let dir = tempfile::tempdir().unwrap();
        let inner =
            crate::sqlite::SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        let inject = std::sync::Arc::new(TouchFail {
            inner: std::sync::Arc::new(inner),
            fail_list: std::sync::atomic::AtomicBool::new(false),
            knn_ks: Default::default(),
            vectors_for_ids: Default::default(),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
            get_all_vectors_calls: Default::default(),
        });
        let lt = Lingtai::open_with_backend(dir.path(), inject.clone())
            .await
            .unwrap();
        // 12 条同题语料（BM25 与向量双路召回 → 融合序 12 条 > limit=2，
        // MMR 门开）；向量对查询 [1,0] 逐条微张角（窗内打分面非退化）
        for i in 0..12 {
            let m = lt
                .add(sem(
                    None,
                    &format!("连接池调优载荷样例第{i:02}号"),
                    "personal:hjx",
                ))
                .await
                .unwrap();
            let a = (20.0f32 + i as f32 * 0.5).to_radians();
            lt.store
                .upsert_vector(&m.id, 2, &[a.cos(), a.sin()])
                .await
                .unwrap();
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [1.0, 0.0]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        lt.set_mmr_lambda(0.7);
        let hits = lt
            .hybrid_search("连接池 调优", &MemFilter::default(), 2)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2, "limit 截断语义不变");
        // 全表读退役：MMR 段不再触 get_all_vectors
        assert_eq!(
            inject
                .get_all_vectors_calls
                .load(std::sync::atomic::Ordering::Relaxed),
            0,
            "get_all_vectors 全表读退役（M45）"
        );
        // 读面 = 窗内候选数：单次批取，ids 恰为 min(CAP, limit×4) = 8 条
        let calls = inject.vectors_for_ids.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "单次批取");
        let window = crate::BM25_WEIGHT_WINDOW_CAP.min(2_usize.saturating_mul(4));
        assert_eq!(
            calls[0].len(),
            window,
            "读面 = 窗内候选数 min(CAP, limit×4) = 8，而非 12 条全量"
        );
        let mut uniq = std::collections::HashSet::new();
        assert!(
            calls[0].iter().all(|id| uniq.insert(id.as_str())),
            "窗 ids 无重复"
        );
    }

    /// ⑥ M45 T3：MMR 观测进 explain——选择段实际执行时每命中附
    /// `pre_mmr_rank`（MMR 前加权序排名，1 起；rerank 后、选择段前快照），
    /// 与最终呈现位（hits 数组序）对照即 MMR 位移。③ 同语料同几何
    /// （λ=0.7）：全序 [A1,B1,A2,A3,A4] × pre [1,6,2,3,4]——B1 呈现位
    /// 2 / pre 6 = 异簇上位的位移证据；A1 首条纯相关 argmax 原位。
    #[tokio::test]
    async fn mmr_explain_pre_mmr_rank_observes_displacement() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        let (a_ids, b_ids) = seed_two_topic_corpus(&lt).await;
        let server = mmr_query_embedding_server().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));

        lt.set_mmr_lambda(0.7);
        let out = lt
            .hybrid_search_explain(MMR_QUERY, &MemFilter::default(), None, 5)
            .await
            .unwrap();
        assert_eq!(
            out.hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![
                a_ids[0].clone(),
                b_ids[0].clone(),
                a_ids[1].clone(),
                a_ids[2].clone(),
                a_ids[3].clone(),
            ],
            "③ 同款全序（A1→B1→A2→A3→A4）"
        );
        let pre: Vec<Option<u32>> = out
            .hits
            .iter()
            .map(|h| h.explain.as_ref().and_then(|e| e.pre_mmr_rank))
            .collect();
        assert_eq!(
            pre,
            vec![Some(1), Some(6), Some(2), Some(3), Some(4)],
            "pre_mmr_rank = MMR 前加权序排名（B1 pre 6 → 呈现位 2 的位移）"
        );
    }

    /// ⑦ M45 T3 零漂移锁：`pre_mmr_rank` 仅在选择段实际执行时在场——
    /// λ=0（缺省关）、λ>0 但无选择面（加权序 ≤ limit，选择段短路）、无
    /// embedder 纯 BM25 降级路（MMR 结构性缺席，attach 同构 None）三态
    /// 全 None（wire 键不出现——type_w 同款 additive 形态）。
    #[tokio::test]
    async fn mmr_explain_pre_mmr_rank_absent_off_noop_and_degraded() {
        // λ=0：字段缺席（选择段门不开）
        {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
            let _ = seed_two_topic_corpus(&lt).await;
            let server = mmr_query_embedding_server().await;
            lt.set_embedder(Some(embedder_for(&server.uri())));
            lt.set_mmr_lambda(0.0);
            let out = lt
                .hybrid_search_explain(MMR_QUERY, &MemFilter::default(), None, 5)
                .await
                .unwrap();
            assert!(!out.hits.is_empty(), "语料可检索（防空集空比较）");
            assert!(
                out.hits
                    .iter()
                    .all(|h| h.explain.as_ref().unwrap().pre_mmr_rank.is_none()),
                "λ=0 → pre_mmr_rank 缺席（键不出现）"
            );
        }
        // λ>0 无选择面（limit ≥ 加权序长）：选择段短路，字段缺席
        {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_dims(dir.path(), 2).unwrap();
            let _ = seed_two_topic_corpus(&lt).await;
            let server = mmr_query_embedding_server().await;
            lt.set_embedder(Some(embedder_for(&server.uri())));
            lt.set_mmr_lambda(0.7);
            let out = lt
                .hybrid_search_explain(MMR_QUERY, &MemFilter::default(), None, 10)
                .await
                .unwrap();
            assert_eq!(out.hits.len(), 7, "7 条全回（limit 10 截断前）");
            assert!(
                out.hits
                    .iter()
                    .all(|h| h.explain.as_ref().unwrap().pre_mmr_rank.is_none()),
                "无选择面（加权序 ≤ limit）→ pre_mmr_rank 缺席"
            );
        }
        // 无 embedder 降级路：MMR 段不在该管线上，attach 恒 None（同构）
        {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open(dir.path()).unwrap();
            lt.add(sem(
                Some("包管理"),
                "统一使用 pnpm 安装依赖，禁止混用 npm",
                "personal:hjx",
            ))
            .await
            .unwrap();
            lt.set_mmr_lambda(0.7);
            let out = lt
                .hybrid_search_explain("pnpm 依赖", &MemFilter::default(), None, 5)
                .await
                .unwrap();
            assert!(!out.hits.is_empty(), "语料可检索（防空集空比较）");
            assert!(
                out.hits
                    .iter()
                    .all(|h| h.explain.as_ref().unwrap().pre_mmr_rank.is_none()),
                "纯 BM25 降级路 → pre_mmr_rank 缺席（MMR 结构性缺席）"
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
        lt.set_rerank_top(22);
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.0,
            confidence_weight: 0.0,
            recency_tau_days: 30.0,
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2, // w_r>0 但 τ=0：recency 仍关（键 0=关）
            confidence_weight: 0.2,
            recency_tau_days: 0.0,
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
        lt.set_type_weights(crate::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        });
        lt.set_type_weights(crate::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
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
        lt.set_type_weights(crate::vector::TypeWeights::default());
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
        lt_plain.set_search_weights(w);
        let plain = lt_plain
            .hybrid_search_explain(QUERY, &MemFilter::default(), None, 10)
            .await
            .unwrap();
        let (lt_id, _d2, _, _) = type_seed(0.9, 0.9).await;
        lt_id.set_search_weights(w);
        lt_id.set_type_weights(crate::vector::TypeWeights::default());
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
        lt.set_type_weights(crate::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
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
        lt.set_type_weights(crate::vector::TypeWeights::default());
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
        lt_plain.set_search_weights(w);
        let plain = lt_plain
            .hybrid_search_explain("连接", &MemFilter::default(), None, 10)
            .await
            .unwrap();
        let (lt_id, _d2, _, _) = pure_bm25_type_seed().await;
        lt_id.set_search_weights(w);
        lt_id.set_type_weights(crate::vector::TypeWeights::default());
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
        lt.set_type_weights(crate::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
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
            vectors_for_ids: Default::default(),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
            get_all_vectors_calls: Default::default(),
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
        lt.set_type_weights(crate::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        });
        let _ = lt.get(&b_id).await.unwrap();
        let hits = lt
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, b_id, "BM25 纯路径：最近访问的 B 反超");

        let (lt, _dir, _a_id, b_id) = bm25_tie_seed_diff_conf().await;
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.0,
            confidence_weight: 5.0,
            recency_tau_days: 30.0,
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
            vectors_for_ids: Default::default(),
            fail_aliases: std::sync::atomic::AtomicBool::new(false),
            get_all_vectors_calls: Default::default(),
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
                vectors_for_ids: Default::default(),
                fail_aliases: std::sync::atomic::AtomicBool::new(false),
                get_all_vectors_calls: Default::default(),
            }),
        )
        .await
        .unwrap();
        let mut m = sem(None, "连接耗尽排查记录甲篇", "personal:hjx");
        m.confidence = 0.9;
        lt.add(m).await.unwrap();
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
        lt.set_type_weights(crate::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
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
        lt.set_type_weights(crate::vector::TypeWeights {
            semantic: 2.5,
            ..Default::default()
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        });
        lt.set_type_weights(crate::vector::TypeWeights::default());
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
        lt.set_type_weights(crate::vector::TypeWeights::default());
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
        lt.set_search_weights(crate::vector::SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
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
    /// 融合路 knn 下推的 k 即两路 over-fetch 窗宽）；vectors_for 逐调用
    /// 记录批取 id 集、get_all_vectors 逐调用计数（M45 T1 MMR 段读面
    /// 实证——批口窗读 vs 全表读退役）。其余全量转发 sqlite 后端。
    /// M57 起 `pub(super)`（结构体与字段）：graph_hits_tests 借用本夹具
    /// 做别名拉取失败注入（跨测试模块共享的失败注入专用件）。
    pub(super) struct TouchFail {
        pub(super) inner: std::sync::Arc<crate::sqlite::SqliteStore>,
        pub(super) fail_list: std::sync::atomic::AtomicBool,
        pub(super) fail_aliases: std::sync::atomic::AtomicBool,
        pub(super) knn_ks: std::sync::Mutex<Vec<usize>>,
        pub(super) vectors_for_ids: std::sync::Mutex<Vec<Vec<String>>>,
        pub(super) get_all_vectors_calls: std::sync::atomic::AtomicUsize,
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
        async fn list_memories_visible(
            &self,
            type_: Option<&[MemoryType]>,
            status: Option<&MemoryStatus>,
            scope: Option<&[String]>,
            not_type: Option<&[MemoryType]>,
            not_scope: Option<&[String]>,
            view: &crate::backend::ScopeView,
            limit: u32,
            offset: u32,
        ) -> anyhow::Result<Vec<Memory>> {
            if self.fail_list.load(std::sync::atomic::Ordering::Relaxed) {
                anyhow::bail!("list_memories injected failure (reweight metadata path)");
            }
            crate::backend::StoreBackend::list_memories_visible(
                self.inner.as_ref(),
                type_,
                status,
                scope,
                not_type,
                not_scope,
                view,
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
        async fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
            crate::backend::StoreBackend::upsert_transcript(self.inner.as_ref(), t).await
        }
        // M14：trait 扩口（编译期强制补齐）——转发即可，三态判定与目标
        // 查询由内层后端承担（本 mock 只注入 touch/list 两类失败）
        async fn upsert_transcript_tristate(
            &self,
            t: &NewTranscript,
        ) -> anyhow::Result<crate::backend::TranscriptUpsert> {
            crate::backend::StoreBackend::upsert_transcript_tristate(self.inner.as_ref(), t).await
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
        async fn purge_expired_transcripts(
            &self,
            retention_days: u32,
            batch: u32,
            now_rfc3339: &str,
        ) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::purge_expired_transcripts(
                self.inner.as_ref(),
                retention_days,
                batch,
                now_rfc3339,
            )
            .await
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
        async fn revoke_all_tokens(&self, username: &str) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::revoke_all_tokens(self.inner.as_ref(), username).await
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
        async fn delete_user_cascade(&self, username: &str) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::delete_user_cascade(self.inner.as_ref(), username).await
        }
        async fn count_admin_users(&self) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::count_admin_users(self.inner.as_ref()).await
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
        async fn delete_edges_touching(&self, id: &str) -> anyhow::Result<u64> {
            crate::backend::StoreBackend::delete_edges_touching(self.inner.as_ref(), id).await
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
            self.get_all_vectors_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            crate::backend::StoreBackend::get_all_vectors(self.inner.as_ref()).await
        }
        // M45 T1：trait 扩口（编译期强制补齐）——转发 + 批取 id 集记录
        //（MMR 段读面观察面）
        async fn vectors_for(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Vec<f32>)>> {
            self.vectors_for_ids.lock().unwrap().push(ids.to_vec());
            crate::backend::StoreBackend::vectors_for(self.inner.as_ref(), ids).await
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
            vectors_for_ids: Default::default(),
            get_all_vectors_calls: Default::default(),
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
