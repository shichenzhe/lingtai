//! 检索引擎：Lingtai 门面检索方法族的领域实现（BM25/向量双路融合 +
//! rerank + transcripts 段通道 + 嵌入回填），组合索引部件与存储视图。
//! 调参经 [`SearchTuning`] 一次赋值（原 13 个 set_* 收敛）；门面
//! （lingtai-memory::facade）持本引擎并一行委托。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

use anyhow::{Result, anyhow};
use lingtai_llm::ChatClient;
use lingtai_store::backend::{ScopeView, StoreBackend, TimeRange, excerpt_plain};
use lingtai_store::tpointer_store::resolve_pointer;
use lingtai_types::model::{Memory, MemoryStatus, TranscriptRecord};
use lingtai_types::pointer::{PointerResolution, owner_of_scope, rfc3339_date_face};

use crate::index::{HitExplain, Indexer, MemFilter, SearchHit, TranscriptIndexer};
use crate::timeannot::TranscriptRender;
use crate::vector::{Embedder, Reranker, recency_boost, rrf_fuse};

// 检索域组装面单点：调参结构经 engine 模块对外
// （`lingtai_search::engine::SearchTuning` 单点可达）。
pub use crate::tuning::SearchTuning;

mod engine_stages;

/// 纯 BM25 加权路径的候选窗上限：窗口取
/// `min(max(limit, hybrid_recall 槽位缺省), 本上限)`——既拉足候选供加权可见
/// limit 页之外的条目，又防超大 limit 触发全表扫描与全量元数据加载。
/// 钳制独立于权重（门面缺省全 0 同样生效）。融合路（embedder
/// 在场）的两路 over-fetch recall 同以本上限钳——两路 recall 与纯 BM25
/// 降级路候选窗同口径。
pub const BM25_WEIGHT_WINDOW_CAP: usize = 200;

/// 关键词改写指令（首行语义，逐字冻结——只在其后追加
/// 时间协议段，本段不动）。
const REWRITE_SYS_PROMPT_BASE: &str = "你是中文全文检索的查询改写器。把用户的自然语言问题改写为最适合 BM25 检索的关键词查询：提炼实体、术语与同义关键词，用空格分隔；保留专有名词原文；不解释、不回答问题；至多 20 个词。";

/// 改写器双产物协议 system prompt——首行关键词（语义
/// 与首行基指令逐字同），次行时间协议：`TIME:下界|上界`（RFC3339 带时区
/// 偏移，闭区间；单界留空段）或 `TIME:-`（无时间意图）。now 为服务器
/// 本地时区锚，LLM 按自然语言惯用语义换算绝对区间。
fn rewriter_sys_prompt(now: &str) -> String {
    format!(
        "{REWRITE_SYS_PROMPT_BASE}\n若问题含时间限定（如「上周」「三天前」「上个月」），在第二行输出换算后的绝对时间区间，格式恰为 TIME:下界|上界——两段均为 RFC3339 带时区偏移、闭区间，单界留空段（如 TIME:2026-11-16T00:00:00+08:00|）；问题无时间限定则第二行恰为 TIME:-。时间表达模糊时宁可放宽区间。当前时刻：{now}。"
    )
}

/// 解析改写产物次行 `TIME:` 协议。严格形态：前缀
/// 大小写敏感、恰一竖线、各段 RFC3339 带时区；任何不合形态或倒挂 →
/// None（fail-open：弃时间档，关键词照用，检索不因时间解析失败而
/// 失败——与改写失败回落原查询同哲学）。`TIME:-` 与失败同形（None）。
/// R1 修复（I-1，spec §2「多于两行 → 只取前两行」）：次行之后的
/// 啰嗦内容忽略——行中换行 trim 剥不掉，整串解析会让第三行并进段值
/// 而静默弃档，故取首个子行（`lines()` 兼容 `\r\n`）。
fn parse_rewrite_time(line: &str) -> Option<TimeRange> {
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
    TimeRange::from_rewrite_pair(since, until)
}

/// backfill 报告（[`SearchEngine::backfill_embeddings`] 的产物，
/// REST `POST /api/admin/embed-backfill` 原样透出）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackfillReport {
    pub embedded: usize,
    pub errors: usize,
}

/// explain 检索结果：命中 + 带外信息（`rewritten_query` 仅在
/// 改写器在场时 Some——REST `/api/search?explain=1` 顶层字段后端）。
/// 带外 `rewritten_time` = 改写器产出的时间窗解析产物；None =
/// 改写器缺席/无时间意图（`TIME:-`）/解析失败（fail-open 弃时间档）；
/// **呈现态 ≠ 过滤生效态**——显式 since/until 在场时改写时间不覆盖
/// （显式优先），带外仍如实呈现解析产物而过滤未生效。
#[derive(Debug, Clone)]
pub struct ExplainOutcome {
    pub hits: Vec<SearchHit>,
    pub rewritten_query: Option<String>,
    pub rewritten_time: Option<TimeRange>,
    /// 低置信元信号（additive；confident → None，wire 键缺席）。
    pub hint: Option<LowConfidenceHint>,
}

/// transcript 通道命中（spec §1.2 返回面包络的核心侧形态）：
/// 检索单位 = ingest 段（`-wNNN`），`session_id` 为段行原生字段全形
/// （`{会话键}-wNNN`）；`at` = 事件时间（`TranscriptRecord.at`）；
/// `snippet` = content 前 200 字符（`TranscriptSummary.excerpt` 同口径）；
/// `score` = 通道内 RRF 融合分。
/// REST `/api/search` additive 键 `transcript_hits` 与 MCP memory_search 包络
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
    /// 邻段（`adjacent_w`）：同会话 ±w 相邻段按 w 升序随附——
    /// 不占 top_k 名额、score 恒 0（非检索命中）；超预算先裁（与
    /// 「截断先丢原文块」同向）。空（`adjacent_w = 0` / 无相邻段 /
    /// 预算耗尽）→ wire 投影 skip 空 Vec（键缺席，additive 语义）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub adjacent: Vec<TranscriptHit>,
}

/// 改写双产物（BM25 关键词 + 时间档）的跨通道共享形态（
/// 控制器裁定：**同请求双通道只做一次 LLM 改写、产物双消费**——
/// memories 通道 [`SearchEngine::hybrid_search_outcome`] /
/// [`SearchEngine::hybrid_search_explain`] 产出带外产物，transcript 通道
/// [`SearchEngine::transcript_search`] 的 `pre_rewrite` 形参消费）。`None`
/// 语义与 [`SearchEngine::rewrite_for_bm25`] 同源：改写器缺席 / 早退未调。
pub type RewriteProduct = (String, Option<TimeRange>);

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

/// 清洗 LLM 改写产物为可用 BM25 查询串（纯函数，表驱动单测锁定）：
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

/// hybrid 面改写产物消费点的 salvage 判定：LLM 改写产物是
/// 机器输出（无 UX 契约），DSL 炸字符（`error:` 字段前缀/孤立引号——
/// 实证形态）交给 lenient 挽救而非 Err 上抛。判定面精确到
/// 「真改写产物」：`Some` 且不等于原查询——`None`（改写器缺席）与回落
/// 串 == 原查询（[`clean_rewrite`] 清空 / chat 调用失败的降级路）消费的
/// 都是**用户键入**查询字面，严格 400 契约（REST 面语义源）不动。
fn llm_rewrite_salvage(rewritten: &Option<String>, original: &str) -> bool {
    rewritten.as_deref().is_some_and(|r| r != original)
}

/// [`SearchEngine::hybrid_search_inner`] 的 Ok 产物形态（命中 + 带外
/// 改写双产物）——三早退路在子函数内即组好同形值，经 `Some` 信号由
/// 编排层直接透传返回。
type SearchOutcome = (
    Vec<SearchHit>,
    Option<String>,
    Option<TimeRange>,
    Option<LowConfidenceHint>,
);

/// 检索低置信元信号（spec 2026-12-08-confidence-hint，backlog 第 4 项
/// QPP 降级保留半边）：confident 时 None（wire 键缺席零漂移）。
/// reasons：`thin`（返回命中 < 3，Google "no great matches" 先例）/
/// `rerank_score`（精排跑过且 top 分 < 阈值——RAG 生产成熟形态；精排分
/// 跨后端可比）。suggestion 固定引导换问法或走 /api/graph（关系类问题
/// graph_hits +3.2pp 已证）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, schemars::JsonSchema)]
pub struct LowConfidenceHint {
    pub hint: String,
    pub reasons: Vec<String>,
    pub suggestion: String,
}

/// thin 判据常量（返回命中数下限；非配置面——记档于 spec §二）。
const THIN_HITS: usize = 3;

/// 低置信判定（纯函数）：`confidence_hint = false` 全关；查询空白不判
/// thin（无判据）；分数门仅在 `rerank_score_min > 0`（缺省 0 = 门关——
/// tei/cohere 分数域不同，未校准的阈值不装门）。
fn low_confidence_hint(
    q: &str,
    hits_n: usize,
    rerank_applied: bool,
    rerank_top: Option<f32>,
    t: &SearchTuning,
) -> Option<LowConfidenceHint> {
    if !t.confidence_hint {
        return None;
    }
    let mut reasons: Vec<String> = Vec::new();
    if !q.trim().is_empty() && hits_n < THIN_HITS {
        reasons.push("thin".into());
    }
    if rerank_applied
        && t.rerank_score_min > 0.0
        && let Some(s) = rerank_top
        && f64::from(s) < t.rerank_score_min
    {
        reasons.push("rerank_score".into());
    }
    (!reasons.is_empty()).then(|| LowConfidenceHint {
        hint: "low".into(),
        reasons,
        suggestion: "rephrase-or-graph".into(),
    })
}

/// 七阶段检索管线的显式传递载体（spec §4.2）：字段 = 原
/// `hybrid_search_inner` 单函数内**跨阶段**传递的既有局部变量（命名
/// 逐一保持），阶段独享的局部留在各子函数内。借用型产物（合并后的
/// `f`、候选元数据 `by_id`）不能自引用 plan 字段（安全 Rust 无自引用
/// 结构），由编排层持有并随参传递；候选 Vec 因此不入 plan。
struct SearchPlan<'a> {
    /// 入参随行（q 至精排、view 至行过滤、explain 至组装、limit 钳制
    /// 后至截断）。
    q: &'a str,
    view: Option<&'a ScopeView>,
    explain: bool,
    limit: usize,
    /// 阶段 1（改写）产物：`None` = 改写器缺席（带外判据与执行同源）。
    rewritten_kw: Option<String>,
    rewritten_time: Option<TimeRange>,
    /// 阶段 4 起持有的改写串快照（原单函数内的 clone 点），早退路与
    /// 最终返回共用。
    rewritten: Option<String>,
    /// 阶段 3（通道分派）产物：prefilter 判定基元、召回窗与部件快照
    /// （tuning 读点位置与原序一致）。not_filter = 候选面过滤
    /// （NOT 排除 ∪ tags 过滤，M99）在场——BM25 命中须按 by_id
    /// 成员资格滤除（候选集已收口）。
    time: Option<&'a TimeRange>,
    not_filter: bool,
    recall: usize,
    tuning: SearchTuning,
    reranker: Option<Reranker>,
    embedder: Option<Embedder>,
    /// 阶段 4（双路召回）产物。
    bm25: Vec<SearchHit>,
    bm25_rank: HashMap<String, u32>,
    scored: Vec<(f32, String)>,
    vec_rank: HashMap<String, u32>,
    /// 阶段 5（RRF 融合 + 加权）产物。
    rrf_by_id: HashMap<String, f32>,
    explain_parts: HashMap<String, (Option<f32>, f32, Option<f32>)>,
    score_by_id: HashMap<String, f32>,
    order: Vec<String>,
    /// 阶段 6 产物（spec 2026-12-08-confidence-hint）：精排实际跑过 +
    /// 其 top 分（rerank 返回对的分数当前仅用于排序，此处随行捕获
    /// 供低置信分数门）。
    rerank_applied: bool,
    rerank_top_score: Option<f32>,
}

impl<'a> SearchPlan<'a> {
    /// 组装：产物槽位置缺省占位（阶段序保证先写后读——tuning/部件
    /// 快照由阶段 3 落位后，阶段 4 起才读）。
    fn new(q: &'a str, view: Option<&'a ScopeView>, limit: usize, explain: bool) -> Self {
        SearchPlan {
            q,
            view,
            explain,
            limit,
            rewritten_kw: None,
            rewritten_time: None,
            rewritten: None,
            time: None,
            not_filter: false,
            recall: 0,
            tuning: SearchTuning::default(),
            reranker: None,
            embedder: None,
            bm25: Vec::new(),
            bm25_rank: HashMap::new(),
            scored: Vec::new(),
            vec_rank: HashMap::new(),
            rrf_by_id: HashMap::new(),
            explain_parts: HashMap::new(),
            score_by_id: HashMap::new(),
            order: Vec::new(),
            rerank_applied: false,
            rerank_top_score: None,
        }
    }
}

/// 检索引擎：索引部件 + 三部件注入槽（embedder/reranker/query_rewriter，
/// serve 启动注入 → interior mutability）+ 调参快照（一次赋值）+ 存储
/// 视图。Lingtai 门面持有并委托；常被 Arc 共享，读取时克隆快照，不跨
/// await 持锁。
pub struct SearchEngine {
    /// 调参快照（13 槽位收敛形态；[`SearchEngine::apply_tuning`] 归一后
    /// 整体写，检索管线单次快照读）。
    tuning: RwLock<SearchTuning>,
    index: Indexer,
    /// 段全文索引（transcripts 一等检索面的 BM25 通道）：
    /// sqlite 全链路 / PG tantivy 逃生舱的段检索本体（`data_dir/
    /// transcripts-index/`，与 memories 的 `index/` 平级独立目录——独立
    /// tantivy 文件锁）；pg_search 形态为内存空索引占位（段检索走
    /// [`StoreBackend::transcript_bm25_native`]，[`Indexer`] 同款降级形态）。
    /// 守卫 [`TranscriptIndexer::indexable`] 在写入面收口。
    transcript_index: TranscriptIndexer,
    /// 嵌入器（None = 向量召回关闭）。
    embedder: RwLock<Option<Embedder>>,
    /// 精排器（None = 不精排，条件启用：仅 [llm.reranker] 配置时注入）。
    reranker: RwLock<Option<Reranker>>,
    /// 查询改写器（`[search] query_rewrite` + `[llm.chat]`）：注入后
    /// 混合检索 BM25 路先经 LLM 改写（向量路保持原查询）；None = 关。
    query_rewriter: RwLock<Option<ChatClient>>,
    /// 存储视图（from_arc 共享同一后端 Arc）。
    store: lingtai_store::Store,
}

impl SearchEngine {
    /// 组装：以库为源重建索引（损坏清缓存重试一次 / 仍败降内存空索引 /
    /// 锁被占直报错）。两个开门面路径（sqlite 同步 / 后端注入 async）
    /// 经 Lingtai 门面 assemble 共用。段索引（[`TranscriptIndexer`]）
    /// 同款独立收口（`transcripts-index/` 自有目录与文件锁——段索引损坏
    /// 的清缓存重试不牵连 memories 索引，两索引的降级互不影响）。
    pub fn new(
        data_dir: &Path,
        store: Arc<dyn StoreBackend>,
        mems: Vec<Memory>,
        segs: Vec<TranscriptRecord>,
    ) -> Result<SearchEngine> {
        let index_dir = data_dir.join("index");
        // 引擎内置 BM25（pg_search，spec §12.12-4）模式下 tantivy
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
        // 段索引同款收口（memories index 块的段面同构——降级
        // 语义逐条对齐：pg_search 形态内存占位 / 损坏清缓存重试一次 /
        // 锁被占直报错 / 仍败降内存空索引）
        let t_index_dir = data_dir.join("transcripts-index");
        let transcript_index = if store.bm25_native() {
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
        Ok(SearchEngine {
            tuning: RwLock::new(SearchTuning::default()),
            index,
            transcript_index,
            embedder: RwLock::new(None),
            reranker: RwLock::new(None),
            query_rewriter: RwLock::new(None),
            store: lingtai_store::Store::from_arc(store),
        })
    }

    /// 调参一次赋值（原 13 个 set_* 的收敛口）：normalized 归一（钳制
    /// 语义单点见 [`SearchTuning::normalized`]）后整体写。
    pub fn apply_tuning(&self, t: SearchTuning) {
        *self.tuning.write().unwrap() = t.normalized();
    }

    /// 调参快照读（read-modify-apply 消费面；克隆不持锁）。
    pub fn tuning(&self) -> SearchTuning {
        *self.tuning.read().unwrap()
    }

    /// 注入/移除嵌入器（`None` = 向量召回关闭）。serve 启动时按
    /// `[llm.embedding]` 注入；降级铁则：缺配置即不注入，不报错。
    pub fn set_embedder(&self, e: Option<Embedder>) {
        *self.embedder.write().unwrap() = e;
    }

    /// 嵌入器是否在场（link pass 的候选源门控：无 embedder → 链接级
    /// 整体 skip——降级铁则）。presence-only 探查（读快照不克隆），
    /// 与检索路的 embedder 判定同槽同源。
    pub fn has_embedder(&self) -> bool {
        self.embedder.read().unwrap().is_some()
    }

    /// 注入/移除精排器（`None` = 不精排）。仅 `[llm.reranker]` 配置时注入。
    pub fn set_reranker(&self, r: Option<Reranker>) {
        *self.reranker.write().unwrap() = r;
    }

    /// 注入/移除查询改写器（`None` = 改写关闭，缺省态）。仅 `[llm.chat]`
    /// 配置且 `[search] query_rewrite = true` 时由 serve 注入（降级
    /// 铁则：缺任一配置即不注入，不报错）。
    pub fn set_query_rewriter(&self, c: Option<ChatClient>) {
        *self.query_rewriter.write().unwrap() = c;
    }

    /// 嵌入器快照读（不跨 await 持锁）；缺席 None = 向量路空转。
    pub fn embedder(&self) -> Option<Embedder> {
        self.embedder.read().unwrap().clone()
    }

    /// 单条记忆写入 tantivy 索引（WriteHooks index_add 副作用转发面）。
    pub fn index_add(&self, m: &Memory) -> Result<()> {
        self.index.add(m)
    }

    /// 按存储层 id 集删 tantivy 记忆文档（purge 段清理面；空集 no-op）。
    pub fn index_delete_memory_documents(&self, ids: &[String]) -> Result<()> {
        self.index.delete_memory_documents(ids)
    }

    /// 单段写入段索引（indexable 守卫在 [`TranscriptIndexer::add`] 入口收口）。
    pub fn transcript_index_add(&self, t: &TranscriptRecord) -> Result<()> {
        self.transcript_index.add(t)
    }

    /// 按段 id 集批量删段索引文档（best-effort：失败仅 warn 不上抛）。
    pub fn transcript_index_delete(&self, ids: &[&str]) {
        self.transcript_index.delete(ids)
    }

    /// 段 BM25 检索：owner 精确项相交，返回前 `limit` 条 `(段id, 分)`。
    pub fn transcript_index_search(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Result<Vec<(String, f32)>> {
        self.transcript_index.search(q, owner, limit)
    }

    /// 索引单条同步：replace 失败仅告警（缓存可重建），不影响底账事实。
    /// 引擎内置 BM25（pg_search，spec §12.12-4）模式下 tantivy 写入
    /// 跳过（`bm25_native` 门控——`add` 同款；本口覆盖 update/set_status/
    /// rollback/invalidate 全部变更路径）。
    pub fn sync_index(&self, mem: &Memory) {
        if self.store.vectors().bm25_native() {
            return;
        }
        if let Err(e) = self.index.replace(mem) {
            tracing::warn!(memory_id = %mem.id, error = %e,
                "index replace failed; index dir is a cache and will be rebuilt on next open");
        }
    }

    /// BM25 检索。入口把 limit 钳制为 ≥1（Indexer::search 在 limit=0 时会 panic）。
    /// 同步契约面：恒本地 tantivy [`Indexer::search`]——hybrid 面
    /// （[`SearchEngine::hybrid_search`] 系）才分路引擎内置 BM25（见
    /// [`Self::bm25_channel`]）；pg_search 形态下本同步口不再是有服务的
    /// 检索路径（tantivy 为空索引），行为上返回空命中。本口
    /// 不经门面回填，`sources` 恒空——溯源指针消费走 hybrid 检索面。
    pub fn search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>> {
        self.index.search(q, f, limit.max(1))
    }

    /// BM25 检索（async 通道形态，spec §12.12-2）：走 [`Self::bm25_channel`]
    /// 单一接线点——引擎内置通道（pg_search 形态）优先，None 回落本地
    /// tantivy（sqlite 全链路 / PG tantivy 逃生舱，行为 = 同步 [`Self::search`]
    /// 逐字节一致）。消费方是 dream upgrade/merge 的相似检索（pg_search
    /// 形态下 tantivy 不被查询——同步契约口在该形态为空索引，dream
    /// 的检索语义须走本口）；hybrid 面两分路内部同源。
    ///
    /// 本口是 **body 原文查询的安全入口**——tantivy
    /// 回落轨改走 [`crate::index::Indexer::search_lenient`]（DSL 炸样本
    /// 严格解析 Err 时 lenient 挽救：坏子句摘除、合法子句保留），
    /// 实证 209 次 `neighbor retrieval failed` 的同类根因（merge 退化路 /
    /// upgrade 主路）单点关死。REST 检索面（hybrid/pure）与同步契约口
    /// [`Self::search`] 不受波及（用户键入查询的严格 400 语义不动）。
    /// dream 相似检索消费本口，`sources` 恒空不回填（无溯源
    /// 消费面，回填只上 hybrid 检索路）。
    pub async fn bm25_search(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        self.bm25_channel(q, f, limit, true).await
    }

    /// BM25 分路（spec §12.12-2，单一接线点）：`bm25_native` 后端先走
    /// 引擎内置通道（[`StoreBackend::bm25_search`]，pg_search 形态）——查询
    /// 经 [`Indexer::tokenize_query`] 预分词成 token 数组（同源同版本分词器，
    /// 规避 pg_search jieba 空格 token 污染）；`None`（sqlite 全链路 / PG
    /// tantivy 逃生舱 / 未覆写）回落本地 tantivy [`Indexer::search`]——既有
    /// 语义逐字节保持（含查询语法错误 → 400 的错误路径）。两消费面（hybrid
    /// 融合路的 BM25 分路 / 纯 BM25 降级路）同源本口。
    ///
    /// `salvage`：tantivy 回落轨的 DSL 炸开关——`true`
    /// 严格解析 Err 时回落 [`Indexer::search_lenient`]；`false` 保持严格
    /// [`Indexer::search`]。`true` 的两消费面：[`Self::bm25_search`]
    /// （dream 的 body 原文相似检索——不可信机器输入）与 hybrid 面的
    /// **LLM 改写产物**消费点（判据 [`llm_rewrite_salvage`]
    /// ——机器产物无 UX 契约）；`false`：用户键入查询字面（改写器缺席/
    /// 改写失败回落）——REST 400 契约源。引擎内置轨不受开关影响：
    /// `|||` 数组元素按字面 term 匹配（容器实证，无 DSL 解析面），
    /// 本就无炸可言。
    async fn bm25_channel(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
        salvage: bool,
    ) -> Result<Vec<SearchHit>> {
        if self.store.vectors().bm25_native() {
            let tokens = self.index.tokenize_query(q);
            if let Some(hits) = self
                .store
                .vectors()
                .bm25_search(&tokens, f, limit.max(1))
                .await?
            {
                return Ok(hits);
            }
        }
        if salvage {
            self.index.search_lenient(q, f, limit.max(1))
        } else {
            self.index.search(q, f, limit.max(1))
        }
    }

    /// 读 transcript 通道两路召回窗当前值（REST `/api/search` 与
    /// MCP direct 面拼包络时的 `top_k` 实参——通道独立窗不与 memory
    /// 通道 limit 共享，spec §1.2；Lingtai::entity_graph_hops 同款只读
    /// getter）。
    pub fn transcript_top_k(&self) -> usize {
        self.tuning().transcript_top_k
    }

    /// 读 transcript snippet 渲染模式当前值（REST `/api/search`
    /// 与 MCP direct 面拼 `transcript_hits` 包络时的渲染分派实参——
    /// [`Self::transcript_top_k`] 同款只读 getter）。
    pub fn transcript_render(&self) -> TranscriptRender {
        self.tuning().transcript_render
    }

    /// 记忆的嵌入文本：title + 空行 + body（无标题即 body）。
    /// （pub：dream cross_check 的对账查询向量同此形态
    /// 现场重嵌入——查询与库内存量向量同域，knn 才有效。）
    pub fn embed_text(m: &Memory) -> String {
        match m.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            Some(t) => format!("{t}\n\n{}", m.body),
            None => m.body.clone(),
        }
    }

    /// 精排文本（rerank_context 配置面；日期源事件时间化）：`meta=false` 恒等
    /// [`Self::embed_text`]（缺省现状逐字节零漂移）；`meta=true` 且事件日期
    /// 在场时在其后追加 `\n[YYYY-MM-DD] tags: a,b`（**日期只来自
    /// [`Self::event_date_of`] 回溯的 transcript `at`**——记忆行时间字段
    /// 不参与；tags 空则止于 `]`）。事件日期 `None`（无指针 / 回溯
    /// missing / 回溯失败降级）→ **无日期段**：整行不追加、tags 也不挂，
    /// 不回落行时间（语义诚实——temporal 实验判负根因即
    /// 事件时间与行回写时间的两层错位）。只供 rerank 消费点分派——嵌入
    /// 写入格式（[`Self::embed_text`]）绝不动，改它使全库存量向量失效。
    /// pub：lingtai-memory 门面测试与精排文本组装消费面对照用。
    pub fn rerank_text(m: &Memory, meta: bool, event_date: Option<&str>) -> String {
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

    /// 记忆的**事件时间**日期面：sources 首个 `lt:t:` 指针
    /// 经 [`resolve_pointer`] 回溯 transcript 行的 `at` 前 10 字符
    ///（[`rfc3339_date_face`] 形状门——畸形不猜日期）。
    /// - 无 `lt:t:` 指针 → `Ok(None)`；
    /// - scope 反解不出 owner（team 等非个人 scope，[`owner_of_scope`]）
    ///   → `Ok(None)` 不回表（回溯递延口径在检索面的等价物
    ///   ——与 eval qa-context-date / source_view 同款）；
    /// - Exact / Changed 都取**在场行的 `at`**（changed = 重捕获后的最新
    ///   行，事件时间随在场行走；pointer_hash 只对照原文不对照时间）；
    /// - Missing（含残形指针）→ `Ok(None)`；
    /// - 底账读失败 → `Err`（调用方降级：warn + 无日期段，不回落行时间）。
    async fn event_date_of(&self, m: &Memory) -> Result<Option<String>> {
        let Some(pointer) = m.sources.iter().find(|s| s.starts_with("lt:t:")) else {
            return Ok(None);
        };
        let Some(owner) = owner_of_scope(&m.scope) else {
            return Ok(None);
        };
        Ok(
            match resolve_pointer(self.store.as_backend(), pointer, owner).await? {
                PointerResolution::Exact(row) | PointerResolution::Changed { current: row, .. } => {
                    rfc3339_date_face(&row.at).map(str::to_string)
                }
                PointerResolution::Missing => None,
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
            .memories()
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
        self.store
            .vectors()
            .upsert_vector(id, vec.len(), &vec)
            .await?;
        Ok(())
    }

    /// 现场嵌入一段文本返回查询向量：dream cross_check
    /// 对账近邻检索的查询路——`text` 须为 [`Self::embed_text`] 形态
    /// （与库内存量向量同域，knn 余弦才有意义）。embedder 为 `None`
    /// 时 `Ok(None)`（调用方门控跳过——与 link 级「无 embedder 整级
    /// skip」同语义）；嵌入调用失败返回 `Err`（检索前提失败）。
    pub async fn embed_query(&self, text: &str) -> anyhow::Result<Option<Vec<f32>>> {
        let embedder = self.embedder.read().unwrap().clone();
        let Some(embedder) = embedder else {
            return Ok(None);
        };
        // 查询面走 embed_queries（query_prefix 只在查询侧拼接）
        embedder
            .0
            .embed_queries(&[text])
            .await?
            .into_iter()
            .next()
            .map(Some)
            .ok_or_else(|| anyhow!("embeddings response empty for query embedding"))
    }

    /// 混合检索（查询面；同步 [`Self::search`] 为同步契约原样保留）：
    /// BM25 与向量余弦各 top-召回槽位（经 `[search]`
    /// hybrid_recall` 可配，缺省 30；候选记忆先按 MemFilter 过滤，向量得分
    /// 经 [`StoreBackend::knn`] 由后端引擎下推）→
    /// [`crate::vector::rrf_fuse`]（k 缺省 [`crate::tuning`]=60，`[search] rrf_k`
    /// 可注入）→ recency/confidence 加权重排 →
    /// reranker 有则对加权后的前 20 条精排 → limit 截断 → 命中 id 异步回写
    /// last_accessed_at（失败仅 warn 不阻断）。
    /// - embedder 为 `None` → 纯 BM25（与同步 search 等价，但**同样加权**——
    ///   一致性）；
    /// - 查询嵌入失败 → warn，降级为纯 BM25（同样加权）；
    /// - 查询向量维度与库内固定维度不符 → 明确报错（不静默降级）；
    /// - rerank 失败 → warn，保持加权序；
    /// - conflict/archived 对任何查询不可见（与 Indexer 语义一致）；
    /// - 加权全 0（缺省）→ 序与分值与未加权完全一致（零额外开销；
    ///   纯 BM25 降级路的候选窗钳 BM25_WEIGHT_WINDOW_CAP，
    ///   limit 超上限时返回条数随窗——正常查询面 limit ≤ 上限不受影响）；
    /// - 注入改写器（[`Self::set_query_rewriter`]）后 BM25 路先经 LLM
    ///   改写；改写失败仅 warn 回落原查询。`[search]
    ///   query_rewrite_roads`）缺省 bm25 = 向量路保持原查询（现状零漂移），
    ///   both 时向量路嵌入输入同吃改写产物。
    /// - 日期源事件时间化：`[search] rerank_context =
    ///   "meta"` 时精排文本在嵌入文本后追加 `\n[YYYY-MM-DD] tags: …`
    ///   （日期 = [`Self::event_date_of`] 回溯记忆 `lt:t:` 指针的
    ///   transcript `at`；无指针 / 回溯 missing / 回溯失败 → 无日期段；
    ///   [`Self::rerank_text`]；缺省 plain = 嵌入文本形态零漂移）。
    /// - 检索图路已废弃（2026-11-25 A/B 判负 MRR -19.4%
    ///   且与权重无关——弱共识邻居挤强命中；spec §12.17/12.18 废止）。
    ///
    /// 其中的同步 index 调用为短调用，直接内联（store 调用
    /// 经 async trait 走阻塞池）。
    pub async fn hybrid_search(
        &self,
        q: &str,
        f: &MemFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        Ok(self.hybrid_search_inner(q, f, None, limit, false).await?.0)
    }

    /// 可解释混合检索：语义同 [`Self::hybrid_search`]，
    /// 每条命中附 [`HitExplain`] 分路贡献分解（REST `/api/search?explain=1`
    /// 的后端；MCP wire 零变化——DirectBackend 不走本口）。`view` 语义同
    /// [`Self::hybrid_search_visible`]（`None` = 全可见原路径）。带外
    /// 返回 [`ExplainOutcome`]：`rewritten_query` 在改写器在场时 Some
    /// （BM25 路实际吃到的查询；改写失败回落时等于原查询）；另附
    /// `rewritten_time`（改写器时间档解析产物）。
    pub async fn hybrid_search_explain(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
    ) -> Result<ExplainOutcome> {
        let (hits, rewritten_query, rewritten_time, hint) =
            self.hybrid_search_inner(q, f, view, limit, true).await?;
        Ok(ExplainOutcome {
            hits,
            rewritten_query,
            rewritten_time,
            hint,
        })
    }

    /// 带**带外改写产物**的混合检索（控制器裁定「双改写调用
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
        let (hits, rewritten_query, rewritten_time, hint) =
            self.hybrid_search_inner(q, f, view, limit, false).await?;
        Ok(ExplainOutcome {
            hits,
            rewritten_query,
            rewritten_time,
            hint,
        })
    }

    /// 行级可见混合检索：跨库检索的行过滤面——语义同
    /// [`Self::hybrid_search`]，外加融合后的内存可见谓词（[`ScopeView`]
    /// ——与列表端点的 SQL 谓词同语义）。管线：两路 over-fetch
    /// `min(BM25_WEIGHT_WINDOW_CAP, max(召回槽位, 3×limit))`（BM25 与
    /// knn 同倍率，CAP 钳制防全表——两路 recall 与纯 BM25
    /// 降级路同口径）→ RRF 融合 → 加权 → **行过滤** → rerank →
    /// 截断 `limit`（过滤后不足即真不足——与 KNN 扩窗同教义；limit 超
    /// CAP 时返回条数随窗，正常查询面 limit ≤ CAP 不受影响）。候选元数据
    /// 加载失败 → `Err`（fail-closed：无法判定可见性时不得放行未过滤
    /// 结果）。超管/无鉴权调用方走 [`Self::hybrid_search`]（不构造视图，
    /// 行为零漂移）。扩窗缓解：private 根在飞
    /// （[`ScopeView::private_roots_in_flight`]）时可见性谓词视同"过滤
    /// 在飞"，两路窗口按既有倍数/上限加宽补偿（tantivy 组合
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

    /// BM25 路查询改写（双产物形态）：改写器缺席 → `None`（带外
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
    /// 回落串）。max_tokens 64→96（时间行占额）；now 锚取服务器
    /// 本地时区。
    async fn rewrite_for_bm25(&self, q: &str) -> Option<(String, Option<TimeRange>)> {
        let rewriter = self.query_rewriter.read().unwrap().clone()?;
        let now = chrono::Local::now().to_rfc3339();
        let out = rewriter
            .complete_with_usage(&rewriter_sys_prompt(&now), q, 96)
            .await;
        if let Ok(c) = &out {
            metrics::counter!(
                "lingtai_dream_llm_tokens_total",
                "pass" => "query_rewrite",
                "direction" => "prompt"
            )
            .increment(c.prompt_tokens);
            metrics::counter!(
                "lingtai_dream_llm_tokens_total",
                "pass" => "query_rewrite",
                "direction" => "completion"
            )
            .increment(c.completion_tokens);
        }
        match out.map(|c| c.content) {
            Ok(raw) => {
                // 先按首个换行拆两行再清洗首行——clean_rewrite 的空白
                // 折叠会把换行并进关键词串，拆序不可颠倒；无次行 → 时间档
                // None（沿用单产物时代行为）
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

    /// 七阶段编排（spec §4.2 拆分重构）：各阶段逻辑逐字节自原单函数
    /// 搬运、求值顺序零变化；阶段 1-4 可早退，早退值即最终返回值
    /// （逐字段同构，等价对照见 SDD task-4 报告）。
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
        Option<TimeRange>,
        Option<LowConfidenceHint>,
    )> {
        let start = std::time::Instant::now();
        let out = self
            .hybrid_search_inner_measured(q, f, view, limit, explain)
            .await;
        metrics::histogram!("lingtai_search_duration_seconds")
            .record(start.elapsed().as_secs_f64());
        out
    }

    async fn hybrid_search_inner_measured(
        &self,
        q: &str,
        f: &MemFilter,
        view: Option<&ScopeView>,
        limit: usize,
        explain: bool,
    ) -> Result<(
        Vec<SearchHit>,
        Option<String>,
        Option<TimeRange>,
        Option<LowConfidenceHint>,
    )> {
        let mut plan = SearchPlan::new(q, view, limit, explain);
        // 阶段 1：改写（limit 钳制 + conflict/archived 早退 + 单次 LLM 改写）
        if let Some(early) = self.stage_rewrite(&mut plan, f).await? {
            return Ok(early);
        }
        // 阶段 2：时间档合并（merge 产物在编排层重绑 f——借用不入 plan）
        let f_owned = Self::stage_time_bounds(&plan.rewritten_time, f);
        let f: &MemFilter = match &f_owned {
            Some(owned) => owned,
            None => f,
        };
        // 阶段 3：通道分派（prefilter 判定 + recall 窗 + embedder 在场判定）
        if let Some(early) = self.stage_channel_dispatch(&mut plan, f).await? {
            return Ok(early);
        }
        // 阶段 4：双路召回（BM25 + 向量，嵌入失败降级早退）；候选元数据
        // 随返编排层——by_id 共享借用供阶段 5-7（入 plan 会与 &mut 别名
        // 冲突）
        let (early, candidates) = self.stage_dual_recall(&mut plan, f).await?;
        if let Some(early) = early {
            return Ok(early);
        }
        let by_id: HashMap<&str, &Memory> = candidates.iter().map(|m| (m.id.as_str(), m)).collect();
        // 阶段 5：RRF 融合 + 加权（recency/confidence/type_w + explain 快照）
        Self::stage_fuse(&mut plan, &by_id);
        // 阶段 6：行过滤 + TTL 隐身 + 精排 + 截断（过滤在精排窗之前——
        // 原序保持）
        self.stage_rerank(&mut plan, f, &by_id).await;
        // 阶段 7：命中组装 + touch 回写
        let hits = self.stage_assemble_and_touch(&plan, &by_id);
        let hint = low_confidence_hint(
            plan.q,
            hits.len(),
            plan.rerank_applied,
            plan.rerank_top_score,
            &plan.tuning,
        );
        Ok((hits, plan.rewritten, plan.rewritten_time, hint))
    }

    /// 阶段 1（改写）：limit 钳制 + conflict/archived 显式过滤早退 +
    /// 单次双路共用的 LLM 改写（产物入 plan 带外随行）。
    async fn stage_rewrite(
        &self,
        plan: &mut SearchPlan<'_>,
        f: &MemFilter,
    ) -> Result<Option<SearchOutcome>> {
        plan.limit = plan.limit.max(1);
        // conflict/archived 显式过滤 → 同步语义即空结果，无需嵌入查询。
        // 本早退上提到 embedder 判定与查询改写之前（原顺序为
        // embedder-None 先退）——空结果不得烧 LLM 调用；pure 路径对
        // conflict/archived 过滤同样返回空，行为等价。改写未发生 → 带外
        // rewritten_query 恒 None。改写调用前移到本早退
        // 之后、prefilter 判定之前，本块相应上提到 prefilter 计算之前
        // （该计算无副作用，纯次序换位）——早退语义不破。
        if matches!(
            f.status,
            Some(MemoryStatus::Conflict) | Some(MemoryStatus::Archived)
        ) {
            return Ok(Some((Vec::new(), None, None, None)));
        }
        // 带外 rewritten_query 的 Some/None 判据与实际执行同源
        //（[`Self::rewrite_for_bm25`] 返回 None = 改写器缺席；Some = 改写
        // 已发生——失败/清洗为空回落时等于原查询），无二次读槽位。
        // 改写调用前移——conflict/archived 早退之后、
        // `let time` prefilter 判定之前，一次调用双路共用（原 embedder-None
        // 早退路 / BM25 主路两处调用点删并），时间档并入 f 后才判
        // over-fetch（享受过滤预留窗口）。改写器缺席（外层 None）摊平
        // 为 `(None, None)`——下游 `rewritten` 的 None 语义与单产物时代逐字同。
        let (rewritten_kw, rewritten_time) = match self.rewrite_for_bm25(plan.q).await {
            Some((kw, t)) => (Some(kw), t),
            None => (None, None),
        };
        plan.rewritten_kw = rewritten_kw;
        plan.rewritten_time = rewritten_time;
        Ok(None)
    }

    /// 阶段 2（时间档合并）：显式优先——改写时间档仅在 f.time
    /// 缺席时回填；`None` = 未合并（沿用入参 f 原引用）。
    fn stage_time_bounds(rewritten_time: &Option<TimeRange>, f: &MemFilter) -> Option<MemFilter> {
        // 显式优先：改写时间档仅在 f.time 缺席时回填——REST
        // 显式 since/until 在场（handler 已填 f.time）即自动优先。merge 后再
        // 判 prefilter：时间档享受 over-fetch 窗口。
        // rewritten_time 本体保留 merge 前 LLM 产物供带外返回（呈现解析
        // 产物，与过滤生效态可区分——显式在场时带外仍呈现解析产物而
        // 过滤未生效）。
        match rewritten_time {
            Some(t) if f.time.is_none() => Some(MemFilter {
                time: Some(t.clone()),
                ..f.clone()
            }),
            _ => None,
        }
    }

    /// 阶段 3（通道分派）：prefilter 判定 + recall 窗 + 部件快照
    /// （tuning/reranker/embedder）+ embedder 缺席早退（纯 BM25 加权降级）。
    async fn stage_channel_dispatch<'a>(
        &self,
        plan: &mut SearchPlan<'a>,
        f: &'a MemFilter,
    ) -> Result<Option<SearchOutcome>> {
        // 融合前过滤在场标记：行级 ACL 或时间区间
        // （spec §12.9-1）任一在场即 over-fetch——两路召回条数取
        // `min(BM25_WEIGHT_WINDOW_CAP, max(召回槽位, 3×limit))`——为
        // 过滤预留候选（倍率与纯 BM25 降级路的候选窗对称），CAP 钳制沿
        // CAP 教义（超大 limit 不触发无界召回/全量元数据加载，两路
        // recall 与纯 BM25 路同口径）；无过滤维持召回槽位原值。召回
        // 槽位（`[search] hybrid_recall`）缺省 30
        // = 现状逐字节零漂移。
        // 扩窗缓解（tantivy 组合下推 deferred 的过渡
        // 方案）：private 根在飞 = 档位收紧对候选池的过滤在飞，视同本
        // 触发面（与 scope/时间过滤同款倍数/上限，不发明新参数）。锚点
        // 读证：view 在场（行级 ACL）本就覆盖本条件——子句为
        // 触发面自明的恒等并入（行为零变化），并使触发面对扩窗缓解语义
        // grep 可见。
        // NOT 排除在场同触发面（候选超采记档倍率 = 同款 3×/CAP
        // ——排除项占召回槽位不补拉，倍率为 limit 窗预留存活候选）。
        let time = f.time.as_ref().filter(|t| !t.is_empty());
        let private_in_flight = plan.view.is_some_and(|v| v.private_roots_in_flight());
        let not_filter = f.not_type.as_ref().is_some_and(|v| !v.is_empty())
            || f.not_scope.as_ref().is_some_and(|v| !v.is_empty());
        // tags 过滤在场同触发面（M99——候选超采同款 3×/CAP：
        // 过滤项占召回槽位不补拉，倍率为 limit 窗预留存活候选）
        let tags_filter = f.tags.as_ref().is_some_and(|v| !v.is_empty());
        let prefilter =
            plan.view.is_some() || private_in_flight || time.is_some() || not_filter || tags_filter;
        let tuning = self.tuning();
        let hybrid_recall = tuning.hybrid_recall;
        let recall = if prefilter {
            BM25_WEIGHT_WINDOW_CAP.min(hybrid_recall.max(plan.limit.saturating_mul(3)))
        } else {
            hybrid_recall
        };
        let reranker = self.reranker.read().unwrap().clone();
        let Some(embedder) = self.embedder.read().unwrap().clone() else {
            // 向量召回关闭：等价纯 BM25 + 同样加权（一致性；候选窗
            // 对称 + CAP 钳制，两降级态共用同一实现）——BM25 路
            // 先经改写器（None = 改写器缺席，原查询直通零 LLM 调用；
            // 复用前移的单次改写调用）；
            // 真改写产物对 BM25 通道开 lenient（判据
            // [`llm_rewrite_salvage`]），用户原始查询字面仍严格
            let rewritten = plan.rewritten_kw.clone();
            let qb = rewritten.clone().unwrap_or_else(|| plan.q.to_string());
            let hits = self
                .pure_bm25_weighted(
                    &qb,
                    f,
                    plan.view,
                    plan.limit,
                    plan.explain,
                    llm_rewrite_salvage(&rewritten, plan.q),
                )
                .await?;
            let hint = low_confidence_hint(plan.q, hits.len(), false, None, &plan.tuning);
            return Ok(Some((hits, rewritten, plan.rewritten_time.clone(), hint)));
        };
        plan.time = time;
        // NOT 排除与 tags 过滤（M99）同归候选面滤除触发——BM25 命中
        // 按成员资格滤（load_candidates 已收口两族）
        plan.not_filter = not_filter || tags_filter;
        plan.recall = recall;
        plan.tuning = tuning;
        plan.reranker = reranker;
        plan.embedder = Some(embedder);
        Ok(None)
    }

    /// 阶段 4（双路召回）：BM25 路（含改写产物消费与 rank 快照）→ 查询
    /// 嵌入（失败降级早退）→ 候选加载 → 融合前时间/NOT 后滤 → 向量路 +
    /// rank 快照；候选元数据（by_id 源）随返回值交编排层。
    async fn stage_dual_recall(
        &self,
        plan: &mut SearchPlan<'_>,
        f: &MemFilter,
    ) -> Result<(Option<SearchOutcome>, Vec<Memory>)> {
        // BM25 路（先问 backend 引擎内置通道（pg_search），None 回落
        // 本地 tantivy——[`Self::bm25_channel`]：sqlite 全链路 / PG tantivy
        // 逃生舱零漂移；本路吃 LLM 改写产物
        // （[`Self::rewrite_for_bm25`]；复用前移的单次改写调用））：
        // 产物是机器输出（无 UX 契约），DSL 炸字符走 lenient
        // 挽救不 Err；用户原始查询字面（改写器缺席/改写失败回落）仍严格
        // → API 层 400 语义不变（判据 [`llm_rewrite_salvage`]）
        plan.rewritten = plan.rewritten_kw.clone();
        let q_bm25 = plan.rewritten.clone().unwrap_or_else(|| plan.q.to_string());
        let bm25_salvage = llm_rewrite_salvage(&plan.rewritten, plan.q);
        let mut bm25 = self
            .bm25_channel(&q_bm25, f, plan.recall, bm25_salvage)
            .await?;
        // 分路排名快照（1 起；explain 分解用，无请求时零成本）。键持
        // String（随后的融合前时间过滤需 &mut bm25，借用不得跨越）
        let bm25_rank: HashMap<String, u32> = if plan.explain {
            bm25.iter()
                .enumerate()
                .map(|(i, h)| (h.id.clone(), (i + 1) as u32))
                .collect()
        } else {
            HashMap::new()
        };
        // 查询嵌入输入分派（`[search] query_rewrite_roads`）：缺省
        // both=false 保持原查询（「向量路不吃改写产物」现状逐字节
        // 零漂移）；both=true 时改吃 `q_bm25`（改写产物对嵌入也贴近陈述
        // 句形态）。失败 warn 降级为纯 BM25——两降级态共用同一加权实现
        // （embedder-None 与嵌入失败行为一致；全量 limit 由候选窗
        // 钳 BM25_WEIGHT_WINDOW_CAP 承载）。降级路的 BM25 复用已
        // 改写的 `q_bm25`（一次改写，两处 BM25 执行同查询——与
        // embedder-None 路口径一致）
        let rewrite_both = plan.tuning.rewrite_both;
        // 查询面走 embed_queries（query_prefix 只在查询侧拼接——
        // 改写态查询与裸查询同走前缀面）；embedder 在场由阶段 3 判定
        //（缺席早退在彼处），此处取快照用
        let Some(embedder) = plan.embedder.as_ref() else {
            unreachable!("通道分派已判定 embedder 在场");
        };
        let qvec = match embedder
            .0
            .embed_queries(&[if rewrite_both {
                q_bm25.as_str()
            } else {
                plan.q
            }])
            .await
        {
            Ok(v) => v.into_iter().next().unwrap_or_default(),
            Err(e) => {
                tracing::warn!(error = %e, "query embedding failed; hybrid search degrades to BM25");
                let hits = self
                    .pure_bm25_weighted(
                        &q_bm25,
                        f,
                        plan.view,
                        plan.limit,
                        plan.explain,
                        bm25_salvage,
                    )
                    .await?;
                let hint = low_confidence_hint(plan.q, hits.len(), false, None, &plan.tuning);
                return Ok((
                    Some((
                        hits,
                        plan.rewritten.clone(),
                        plan.rewritten_time.clone(),
                        hint,
                    )),
                    Vec::new(),
                ));
            }
        };

        // 向量路（pre-filter 下推形态）：MemFilter 归一为
        // KnnFilter（type/scope + 可见状态集：显式 active/pending 取单状态、
        // 缺省仅 active——pending 默认不可见）随 knn 下推到后端
        // 引擎——PG 侧 SQL JOIN memories 过滤（pgvector 0.8 迭代扫描），
        // sqlite-vec 侧 over-fetch 扩窗后窗内过滤；knn 返回的已是**过滤后**
        // 的 top-k，被过滤项不再占用槽位（修复"过滤项占满 top-30 窗口时
        // 窗口外合格项丢失"）。created_at 闭区间（spec §12.9-1）随
        // [`StoreBackend::knn_ranged`] 同下推（PG BETWEEN 下推 / sqlite
        // 逐候选判定）。by_id 交集保留作防御网（向量行悬空/索引与底账瞬时
        // 不一致时不浮现）；查询向量维度与库内不符 → 明确报错（
        // 不静默降级）
        let candidates = self.load_candidates(f).await?;
        let by_id: HashMap<&str, &Memory> = candidates.iter().map(|m| (m.id.as_str(), m)).collect();
        // BM25 路时间过滤（**融合前**）——tantivy schema 无 created_at
        // 字段，按候选元数据逐条判（候选过滤模式：over-fetch 窗口内
        // 过滤，窗口外合格项由 3× 扩窗承载）；候选缺项按不合格处理
        // （fail-closed，与行级 ACL 同口径——created_at 无法判定的行不得
        // 外泄）。bm25_rank 快照在过滤前取（explain 的 BM25 路真排名语义
        // 不变，被滤条目不出现）。
        if let Some(range) = plan.time {
            bm25.retain(|h| {
                by_id
                    .get(h.id.as_str())
                    .copied()
                    .is_some_and(|m| range.contains_created(&m.created_at))
            });
        }
        // NOT 排除（BM25 路，融合前——时间过滤同点位同
        // 口径）：候选元数据集（load_candidates 经 SQL NOT 下推）已不含
        // 排除行，BM25 命中按成员资格滤除（tantivy/pg_search 两轨的 BM25
        // 面不感知 NOT——排除在此收口；候选缺项按 fail-closed 同判）。
        // 向量路候选在下方 knn 结果的 by_id 成员滤除点同源后滤（KnnFilter
        // 不扩展——排除项占召回槽位不补拉，极端全排场景结果为空属
        // 预期语义，spec 记档）。
        if plan.not_filter {
            bm25.retain(|h| by_id.contains_key(h.id.as_str()));
        }
        // by_id 交集保留作防御网（向量行悬空/索引与底账瞬时不一致时不
        // 浮现）；本点兼为向量路的 NOT 后滤点——by_id 经
        // load_candidates 的 SQL NOT 下推已不含排除行，knn 返回的排除项
        // 在此滤除（KnnFilter 不扩展，融合后后滤口径——见上方 A7 注记）
        let mut scored: Vec<(f32, String)> = self
            .store
            .vectors()
            .knn_ranged(&qvec, plan.recall, &f.knn_filter(), plan.time)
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
        scored.truncate(plan.recall);
        // 向量路排名快照（1 起；explain 分解用）
        let vec_rank: HashMap<String, u32> = if plan.explain {
            scored
                .iter()
                .enumerate()
                .map(|(i, (_, id))| (id.clone(), (i + 1) as u32))
                .collect()
        } else {
            HashMap::new()
        };
        plan.bm25 = bm25;
        plan.bm25_rank = bm25_rank;
        plan.scored = scored;
        plan.vec_rank = vec_rank;
        Ok((None, candidates))
    }

    /// 阶段 5（RRF 融合 + 加权）：两路融合 → recency/confidence/type_w
    /// 加权（explain 快照随行）→ 稳定重排；产物入 plan。
    fn stage_fuse(plan: &mut SearchPlan<'_>, by_id: &HashMap<&str, &Memory>) {
        // RRF 融合 → recency/confidence 加权重排（rerank 之前——
        // 精排窗取**加权后**的前 RERANK_TOP 条）。乘性因子
        // `rrf * (1 + w_r·exp(-days/τ) + w_c·conf)`：从未访问（无
        // last_accessed_at）→ recency 无信号不加成；全 0 → 原序原分。
        let bm25_ids: Vec<String> = plan.bm25.iter().map(|h| h.id.clone()).collect();
        let vec_ids: Vec<String> = plan.scored.iter().map(|(_, id)| id.clone()).collect();
        let rrf_k = plan.tuning.rrf_k;
        let road_w = plan.tuning.road_weights;
        let mut entries = rrf_fuse(&bm25_ids, &vec_ids, rrf_k, road_w.0, road_w.1);

        // 检索图路已废弃（2026-11-25 A/B 判负）：
        // graph_weight 0.1/0.3 同伤 MRR -19.4%（弱共识邻居挤强命中，
        // 与召回窗扩大判负同模式），spec §12.17/12.18 条款废止。RRF
        // 回归两路（BM25+向量）融合；edges_for 本体保留（/api/graph
        // 与图投影三实现消费）。

        // RRF 快照（加权前；explain 分解用——图路开时含图路贡献，
        // 恒等式 final = rrf × (1 + recency_boost? + confidence_w) ×
        // type_w（type 项入分解——此前缺项是两轮改造的已知
        // 限制，本批收口）；缺省图路关时与两路快照逐位一致）
        let rrf_by_id: HashMap<String, f32> = if plan.explain {
            entries.iter().map(|(id, s)| (id.clone(), *s)).collect()
        } else {
            HashMap::new()
        };
        let weights = plan.tuning.search_weights;
        let type_weights = plan.tuning.type_weights;
        // 加权因子分解快照（id → (recency_boost?, confidence_w, type_w?)）
        // ——type_w 入快照：identity 时记 None（键不出现零漂移），
        // 非 identity 时与分数乘的 `tw.of(&m.type_)` 同值（行缺项按 1）
        let mut explain_parts: HashMap<String, (Option<f32>, f32, Option<f32>)> = HashMap::new();
        if !weights.all_disabled() || !type_weights.is_identity() {
            let now = chrono::Utc::now();
            for (id, score) in &mut entries {
                let (b, cw) = Self::weight_parts(by_id.get(id.as_str()).copied(), &weights, now);
                // type 路由第三因子（spec §A3）：`1.0 + b + cw` 乘完后
                // 再乘 w_type——final = fused × (1+b+cw) × w_type；候选缺项
                //（索引与底账瞬时漂移）按 1 兜底（identity，不惩罚不放大）；
                // identity 全 1 时 ×1.0 IEEE 精确（逐字节零漂移）。作用面 =
                // 混合排序段（rerank 前——精排窗按加权序取，精排语义相关性
                // 不被 type 扭曲）。该值同步进 explain_parts（attach
                // 填充与分数乘同源——恒等式扩式闭环）；identity 时记 None、
                // 键不出现，缺省/全 1 时 explain 逐位不变仍是硬门
                //（hybrid_type_weights_identity_is_byte_identical 锁）。
                let tw = by_id
                    .get(id.as_str())
                    .map_or(1.0, |m| type_weights.of(&m.type_) as f32);
                if plan.explain {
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
        plan.score_by_id = entries.iter().map(|(id, s)| (id.clone(), *s)).collect();
        plan.order = entries.into_iter().map(|(id, _)| id).collect();
        plan.rrf_by_id = rrf_by_id;
        plan.explain_parts = explain_parts;
    }

    /// 阶段 6（过滤 + 精排）：行过滤（ScopeView fail-closed）→ TTL 隐身
    /// （fail-open）→ 条件精排 → limit 截断。行过滤/TTL 在精排窗之前
    /// 为原序铁则（精排窗只作用可见条目）。
    async fn stage_rerank(
        &self,
        plan: &mut SearchPlan<'_>,
        f: &MemFilter,
        by_id: &HashMap<&str, &Memory>,
    ) {
        // 行过滤（融合 → 行过滤 → 截断）：内存可见谓词
        // （与列表端点 SQL 版同语义）在 rerank 窗口之前生效——精排与截断
        // 都只作用于可见条目。候选缺项（索引与底账瞬时漂移的防御路径）
        // 按不可见处理（fail-closed——scope 无法判定的行不得外泄）。
        if let Some(view) = plan.view {
            plan.order.retain(|id| {
                by_id
                    .get(id.as_str())
                    .is_some_and(|m| view.is_visible(&m.scope))
            });
        }

        // 记忆级 TTL：过期行后置隐身——与 view 行过滤
        // 同点位（融合 → TTL/行过滤 → rerank → 截断），候选元数据已全量
        // 在场（load_candidates）零额外查询。include_expired=true 显式
        // 放行（治理/巡检面）。比较串同归一 Z 纳秒定长形态（字典序 =
        // 时间序）。**缺项（元数据未知的瞬时漂移防御路径）保活不滤**
        // ——TTL 是可用性面非权限面（fail-open 无外泄后果），且保「无
        // TTL 数据时行为逐字节零漂移」铁则。
        if !f.include_expired {
            let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
            plan.order.retain(|id| match by_id.get(id.as_str()) {
                None => true,
                Some(m) => m.expires_at.as_deref().is_none_or(|e| e > now.as_str()),
            });
        }

        // 条件精排：仅注入 reranker 时对前 RERANK_TOP 条改写顺序。精排
        // 文本分派（`[search] rerank_context`）：缺省 false =
        // [`Self::embed_text`] 形态（现状逐字节零漂移）；true 追加
        // `\n[YYYY-MM-DD] tags: …`——日期取事件时间口径（
        // [`Self::event_date_of`] 回溯，嵌入写入格式不动，存量向量不受影响）
        if let Some(rr) = &plan.reranker {
            let top: Vec<String> = plan
                .order
                .iter()
                .take(plan.tuning.rerank_top)
                .cloned()
                .collect();
            if !top.is_empty() {
                let rerank_meta = plan.tuning.rerank_meta;
                // meta 开时对精排窗（rerank_top ~20）逐记忆回溯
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
                match rr.rerank(plan.q, &texts).await {
                    Ok(pairs) => {
                        // 分数随行捕获（spec 2026-12-08-confidence-hint）：
                        // rerank 返回对当前仅用于排序，top 分在此捕获供
                        // 低置信分数门（零额外调用）。
                        plan.rerank_applied = true;
                        plan.rerank_top_score = Some(
                            pairs
                                .iter()
                                .map(|(_, s)| *s)
                                .fold(f32::NEG_INFINITY, f32::max),
                        );
                        // 重复 index 去重：服务端畸形返回同一 index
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
                        reordered.extend(plan.order.iter().skip(top.len()).cloned());
                        plan.order = reordered;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "rerank failed; keeping fused order")
                    }
                }
            }
        }
        plan.order.truncate(plan.limit);
    }

    /// 纯 BM25 加权路径（候选窗对称）：embedder 缺失与查询嵌入
    /// 失败两态共用（两态行为一致）——拉足候选窗
    /// `min(BM25_WEIGHT_WINDOW_CAP, max(limit, hybrid_recall 槽位) × mult)`
    /// （mult：行级 ACL 或时间区间任一在场时 3×——over-fetch
    /// 与融合路同倍率沿用；扩窗缓解：private 根在飞视同
    /// "过滤在飞"触发同款倍率/上限，tantivy 组合下推 deferred 的过渡方案——view
    /// 在场即覆盖，恒等承载；召回槽位可配，缺省 30；CAP
    /// 钳制防全表）→ **融合前过滤**
    /// （行级可见谓词的内存版 + created_at 时间区间（tantivy 无该
    /// 字段——候选元数据逐条判）；两者都需候选元数据，加载失败 → `Err`
    /// fail-closed）→ [`Self::reweight_hits`] 加权、截断回 `limit`。此前
    /// 直接对"已按 limit 截断的页"加权：加权后本应上位的窗外候选永不可见
    /// （页内自嗨重排）；窗不窄于融合路两路召回（召回槽位缺省）即与
    /// hybrid 加权口径对称，上限钳制防全表。全 0 权重 reweight 恒等 → 窗内
    /// 序即 BM25 序、截断后与旧行为一致（limit ≤ 上限时逐位不变）。
    /// explain 分解：rrf = 原始 BM25 分、bm25_rank 取行过滤前
    /// 的窗口序（被滤条目不出现，A3）。
    ///
    /// `salvage`：BM25 通道 DSL 炸开关的传导——两调用点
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
        // 融合前过滤在场：行级 ACL 或时间区间任一在场即 3× 倍率
        // （over-fetch 与融合路同倍率，CAP 钳制防全表）；召回
        // 槽位缺省 30 = 改前逐字节零漂移。扩窗缓解
        // （tantivy 组合下推 deferred 的过渡方案）：private 根在飞视同过滤在飞，
        // 同款倍率/上限——view 在场本就覆盖（恒等子句，触发面自明）。
        // NOT 排除在场同触发面（候选超采记档倍率 = 同款 3×/CAP，
        // 与融合路 prefilter 对称——排除项占召回槽位不补拉）。
        // tags 过滤（M99）同款（候选过滤收口，不进 BM25 通道 SQL）。
        let time = f.time.as_ref().filter(|t| !t.is_empty());
        let private_in_flight = view.is_some_and(|v| v.private_roots_in_flight());
        let not_filter = f.not_type.as_ref().is_some_and(|v| !v.is_empty())
            || f.not_scope.as_ref().is_some_and(|v| !v.is_empty());
        let tags_filter = f.tags.as_ref().is_some_and(|v| !v.is_empty());
        let mult =
            if view.is_some() || private_in_flight || time.is_some() || not_filter || tags_filter {
                3
            } else {
                1
            };
        let hybrid_recall = self.tuning().hybrid_recall;
        let window = BM25_WEIGHT_WINDOW_CAP.min(limit.max(hybrid_recall).saturating_mul(mult));
        // 纯 BM25 降级路同经 [`Self::bm25_channel`] 分路（pg_search
        // 形态下 tantivy 为空索引，不走引擎通道会零命中）；salvage 开关
        // 由调用方按查询来源（改写产物/用户字面）判定传入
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
        // 融合前过滤先于加权与截断（行级 / 时间——两者都需
        // 候选元数据：加载失败即检索失败（fail-closed，不得放行未过滤
        // 结果）；候选缺项按不合格处理）。记忆级 TTL（快审收口）：
        // TTL 过期隐身同需元数据——**has_ttl 门**（v21 部分索引 EXISTS，
        // O(1)）先行：库内无 TTL 行时纯 BM25 降级路不付全量候选加载
        // 成本（无 TTL 世界回到零额外加载，行为零漂移）。**加载失败
        // 分流**：view/time 在场 → 上抛（fail-closed 原语义，权限/时间
        // 面不得放行未过滤结果）；NOT 在场 → 同上抛（rebase 裁定：
        // 排除语义要求候选集完整才能判「非排除」，放行未过滤结果=可能
        // 泄漏被排除行——与 view/time 同为正确性面 fail-closed）；
        // tags 过滤在场 → 同上抛（M99——过滤语义要求候选集完整才能
        // 判「不含目标 tag」，与 NOT 同臂）；仅
        // TTL 面在场 → 降级不滤（元数据不可得 = 无法判过期，与缺项保活
        // 同款 fail-open——可用性面不阻断检索，TouchFail 注入面回归锁定）。
        let ttl_gate = !f.include_expired
            && self
                .store
                .memories()
                .has_ttl_memories()
                .await
                .unwrap_or(true);
        if view.is_some() || time.is_some() || ttl_gate || not_filter || tags_filter {
            let candidates = match self.load_candidates(f).await {
                Ok(c) => c,
                Err(e) => {
                    if view.is_some() || time.is_some() || not_filter || tags_filter {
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
            // TTL 过期行隐身（缺项保活——by_id 空 = 全保活，等效不滤）
            if !f.include_expired {
                let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
                hits.retain(|h| match by_id.get(h.id.as_str()) {
                    None => true,
                    Some(m) => m.expires_at.as_deref().is_none_or(|e| e > now.as_str()),
                });
            }
            // NOT 排除与 tags 过滤（M99）——候选集已收口两族
            // （SQL NOT 下推 + Rust tags retain），按成员资格滤除
            // （BM25 面不感知两族，排除在此收口；缺项
            // fail-closed 同判——与融合路同口径）
            if not_filter || tags_filter {
                hits.retain(|h| by_id.contains_key(h.id.as_str()));
            }
        }
        let mut hits = self.reweight_hits(hits, f, &pure_ctx, explain).await;
        hits.truncate(limit);
        // 溯源指针回填（纯 BM25 降级路）——BM25 通道产物不带底账
        // sources 列（tantivy schema / pg_search SELECT 均无），截断后按命中
        // id 批取（≤limit 行主键查，单次小查询）；失败仅 warn 留空
        //（可用性面，检索结果不受损——降级铁则）
        self.backfill_hit_sources(&mut hits).await;
        self.touch_hits_async(&hits);
        Ok(hits)
    }

    /// 纯 BM25 降级路的 `SearchHit.sources` 回填单点：按命中 id
    /// 批取底账行回带溯源指针（消费方免二次 `source_view`）。融合路不走
    /// 本口——组装点候选元数据已在场（by_id，零额外查询）。批取失败仅
    /// warn 留空：sources 是可用性增益件非正确性路径（命中集本身不受
    /// 影响，与 rerank 失败保序同款铁则）。
    async fn backfill_hit_sources(&self, hits: &mut [SearchHit]) {
        if hits.is_empty() {
            return;
        }
        let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
        match self.store.memories().memories_by_ids(&ids).await {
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

    // ---- transcripts 段混合检索通道（spec 2026-11-29 §1.1/§1.2/§1.3-1） ----

    /// transcripts 段混合检索（`pre_rewrite` 双通道共享）：
    /// [`Self::hybrid_search_inner`] 的
    /// 段面同构裁剪——**通道内独立融合**（BM25 + 向量两路 RRF，不与
    /// memory 通道跨层融合）。管线：守卫
    /// `transcript_enabled`（缺省 false → 恒空 Vec——既有行为
    /// 零漂移铁门）→ `limit` 钳 ≥1（控制器裁定：门面统一收口 tantivy/
    /// PG 的 limit=0 分歧，T2 审查 Minor-1）→ [`Self::rewrite_for_bm25`]
    /// 复用（**`pre_rewrite` 在场时直用共享产物不再调 LLM**——
    /// 控制器裁定「双改写调用收口」：同请求 memories + transcripts 双
    /// 通道单次改写、产物双消费，[`RewriteProduct`]；改写器在场时
    /// BM25 路吃关键词产物、时间档 tuple 下推向量路
    /// knn；向量路嵌入输入保持原查询——缺省口径；salvage 判据
    /// 同款：真改写产物对本地 tantivy 严格解析炸时 warn 降级空路不 Err
    /// ——检索不因改写产物失败而失败，用户原始字面仍严格上抛）→ BM25 路
    /// （[`StoreBackend::transcript_bm25_native`] 引擎内置优先，`None`
    /// 回落 [`TranscriptIndexer::search`]）→ 向量路（embedder 缺席 /
    /// 嵌入失败 warn 短路——通道内纯 BM25 降级，`[llm]` 缺省不配即关的
    /// 降级铁则；[`StoreBackend::transcript_knn`] 时间档下推）→
    /// [`crate::vector::rrf_fuse`]（同 `rrf_k`/`road_weights` 槽位——与 memory 通道
    /// 共用配置单点）→ 段行回填
    /// （[`StoreBackend::get_transcripts_by_ids`] 单发薄查询；**单行
    /// decode 容错在后端单点**——占位/坏行 warn 跳过，回填缺席的段
    /// 不外浮：会话归属与命中载荷都无从谈起）→
    /// 组装 [`TranscriptHit`]（snippet = content 前 200 字符，
    /// `TranscriptSummary.excerpt` 同口径）→ truncate(limit) → token
    /// 预算尾裁（`transcript_budget_tokens`：snippet chars/4 近似逐段
    /// 累计，超预算从尾部裁段——AML textual-v1 尾裁语义，首段保底）→
    /// **邻段填充**（`adjacent_w > 0` 时对入选每段查
    /// [`StoreBackend::transcript_neighbors`] 填 `adjacent`——同会话
    /// ±w 相邻段按 w 升序随附，**不占 top_k 名额**；超预算**先裁邻段**
    /// （主段占用后的余量供邻段按命中序入场，超支即停——与「截断先
    /// 丢原文块」同向：邻段是随附证据，主段命中优先保）。
    ///
    /// 两路召回窗 = `min(BM25_WEIGHT_WINDOW_CAP, max(transcript_top_k,
    /// limit))`——`transcript_top_k`（缺省 20）
    /// 是通道独立召回窗（spec §1.2：transcript_hits 独立 top_k），CAP
    /// 钳制同 CAP 教义。owner 等值隔离在两路引擎侧收口（索引 owner
    /// term / knn join 谓词）。时间档只下推向量路（段 tantivy schema 与
    /// 内置 BM25 面无 `at` 字段可滤——与 memories 面的候选元数据
    /// 过滤不同构，段通道召回窗即过滤窗）。
    pub async fn transcript_search(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
        pre_rewrite: Option<&RewriteProduct>,
    ) -> Result<Vec<TranscriptHit>> {
        if !self.tuning().transcript_enabled {
            return Ok(Vec::new());
        }
        let limit = limit.max(1);
        let recall = BM25_WEIGHT_WINDOW_CAP.min(self.tuning().transcript_top_k.max(limit));
        // 改写复用（一次调用双产物：关键词喂 BM25 路，时间档下推 knn；
        // 改写器缺席摊平 (None, None)——下游语义同单产物时代）。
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
            .transcripts()
            .transcript_bm25_native(&q_bm25, owner, recall)
            .await
        {
            Some(r) => r?,
            None => match self.transcript_index.search(&q_bm25, owner, recall) {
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
        // 一致）；knn 维度不符等真错误原样上抛（fail-closed）。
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
                        .transcripts()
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
        let rrf_k = self.tuning().rrf_k;
        let road_w = self.tuning().road_weights;
        let mut fused = rrf_fuse(&bm25_ids, &vec_ids, rrf_k, road_w.0, road_w.1);
        if fused.is_empty() {
            return Ok(Vec::new());
        }
        // 段行回填（单发薄查询；容错 decode 在后端单点——控制器裁定，
        // 含 T1 占位 NULL 段行的跳过）。回填缺席段不外浮。
        let ids: Vec<String> = fused.iter().map(|(id, _)| id.clone()).collect();
        let rows = self
            .store
            .transcripts()
            .get_transcripts_by_ids(&ids)
            .await?;
        let by_id: HashMap<String, TranscriptRecord> =
            rows.into_iter().map(|r| (r.id.clone(), r)).collect();
        fused.retain(|(id, _)| by_id.contains_key(id));
        if fused.is_empty() {
            return Ok(Vec::new());
        }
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
        let budget = self.tuning().transcript_budget_tokens;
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
        // 主段行的 (owner, machine)（跨 owner 同
        // session_id 碰撞下他用户段不随附——身份钳制底线）。
        let adjacent_w = self.tuning().adjacent_w;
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
                    .transcripts()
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

    /// 单条加权因子分解（公式 `base * (1 + recency_boost + w_c·conf)`
    /// 的部件形态，供 explain 与两路加权共用）：
    /// - 记忆不在候选集（索引与底账瞬时不一致的防御路径）→ `(None, 0)`
    ///   （final = base，因子按缺失/0 呈现）；
    /// - 从未访问（`last_accessed_at` NULL/不可解析）或 recency 因子关
    ///   （w_r≤0 或 τ≤0）→ `None`（无信号不加成，与 [`crate::vector::recency_boost`]
    ///   对 INFINITY 天的 0.0 结果数值等价——恒等式两侧一致）；
    /// - confidence 贡献 `w_c·conf`（w_c=0 → 0，恒在场）。
    fn weight_parts(
        m: Option<&Memory>,
        w: &crate::vector::SearchWeights,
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

    /// 纯 BM25 路径的加权重排（与融合路口径一致）：按 MemFilter 拉候选元数据
    /// （confidence / last_accessed_at）乘因子后稳定降序。全 0 或空命中 →
    /// 原样返回（零额外开销；explain 请求时仍附分解——rrf=原分、因子
    /// 缺失/0）；元数据加载失败 → warn 降级为不加权（检索绝不因加权
    /// 元数据缺失而失败——降级铁则）。`pure_ctx` 为行过滤前的
    /// (bm25_rank, 原始分) 快照（explain：排名反映 BM25 路真实序，
    /// 被滤条目不出现）。type_weights 非 identity
    /// 时同样生效——`final = bm25 × (1+b+cw) × w_type`（与 hybrid 加权
    /// 段恒等式同构），早退门相应扩展（须 search_weights 与 type_weights
    /// 双 identity 才短路）；identity 时逐字节零漂移。attach 的
    /// explain 分解补 type_w 项（与 hybrid 路同口径收口——identity 时
    /// None 键不出现；Err 分支元数据不可得时随 recency 一并降级缺失）。
    async fn reweight_hits(
        &self,
        mut hits: Vec<SearchHit>,
        f: &MemFilter,
        pure_ctx: &HashMap<String, (u32, f32)>,
        explain: bool,
    ) -> Vec<SearchHit> {
        let tuning = self.tuning();
        let weights = tuning.search_weights;
        // type 读快照与 search_weights 同款拿法（hybrid 加权段同构）
        let tw = tuning.type_weights;
        if hits.is_empty() {
            return hits;
        }
        // attach 闭包签名带 type_w：与分数乘的 `tw.of(&m.type_)`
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
                final_score: h.score,
            });
        };
        // 早退门补 `tw.is_identity()`（与 hybrid 段门条件同构）：type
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
                    // type 路由第三因子（贯通降级路，hybrid 加权段
                    // 同构）：`1.0 + b + cw` 乘完后再乘 w_type——final =
                    // bm25 × (1+b+cw) × w_type；行缺项（by_id 无该 id——
                    // 索引与底账瞬时漂移）按 1 兜底（identity，不惩罚不
                    // 放大）；identity 全 1 时 ×1.0 IEEE 精确（逐字节
                    // 零漂移）。该值同步进 attach 的 explain 分解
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

    /// 命中 id 异步回写 last_accessed_at（fire-and-forget）：克隆
    /// store 句柄丢给后台任务，[`StoreBackend::touch_accessed`] 失败仅 warn
    /// ——回写永不上抛、永不阻塞检索响应。空命中空转。
    fn touch_hits_async(&self, hits: &[SearchHit]) {
        if hits.is_empty() {
            return;
        }
        let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
        let store = self.store.clone();
        tokio::spawn(async move {
            if let Err(e) = store.memories().touch_accessed(&ids).await {
                tracing::warn!(error = %e,
                    "touch_accessed failed; last_accessed_at stays stale (search unaffected)");
            }
        });
    }

    /// MemFilter → 向量路候选记忆（type/scope 过滤 + 状态可见性：显式状态
    /// 取该状态、缺省 active|pending 超集——比 knn 下推面〔缺省仅 active〕
    /// 宽，候选是元数据面，最终可见集由下游过滤收口）。type/scope 列表原样
    /// 下推（SQL IN / 段列表 OR——字段内 OR 语义与 tantivy/knn 同口径）。
    /// not_type/not_scope 同随 SQL 下推——候选集（= 两路融合管线
    /// 的 by_id 元数据面）**不含排除行**：向量路候选在下方 knn 结果的
    /// by_id 成员滤除点后滤（KnnFilter 不扩展，融合后后滤口径），BM25 路
    /// 命中按 by_id 成员资格滤除（时间过滤同点位）。召回窗口固定、
    /// 排除项占槽不补拉（候选超采由 prefilter 触发面 3× 倍率承载——
    /// 记档倍率同行级/时间过滤）。
    async fn load_candidates(&self, f: &MemFilter) -> Result<Vec<Memory>> {
        let mems = self
            .store
            .memories()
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
            // tags 多值过滤收口点（M99）：候选集即过滤集——BM25 路
            // 成员资格滤与向量路 by_id 成员滤随本 retain 双双生效
            // （KnnFilter/BM25 通道 SQL 不扩展，与 NOT 同款后滤口径）
            .filter(|m| match &f.tags {
                Some(want) => want.iter().any(|t| m.tags.iter().any(|h| h == t)),
                None => true,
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
            .memories()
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

    /// 建目录索引并按底账全量重建；供 `new` 的两次尝试复用。
    fn open_index_dir(dir: &Path, mems: &[Memory]) -> Result<Indexer> {
        let index = Indexer::create(dir)?;
        index.rebuild(mems)?;
        Ok(index)
    }

    /// 建段索引目录并按底账全量重建（[`Self::open_index_dir`]
    /// 的段面同构）；供 `new` 段索引两次尝试复用。守卫过滤
    /// 在 [`TranscriptIndexer::rebuild`] 内单点收口。
    fn open_transcript_index_dir(
        dir: &Path,
        segs: &[TranscriptRecord],
    ) -> Result<TranscriptIndexer> {
        let index = TranscriptIndexer::create(dir)?;
        index.rebuild(segs)?;
        Ok(index)
    }
}

#[cfg(test)]
mod tests {
    // 自 core lib.rs 随居迁移的自由函数单测（clean_rewrite / parse_rewrite_time /
    // rewriter_sys_prompt——函数迁入本模块，测试随居，字节不变）。
    use super::clean_rewrite;

    // ---- M17/M60：改写产物清洗与时间协议纯函数 ----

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
}

#[cfg(test)]
mod confidence_hint_tests {
    use super::*;
    use crate::tuning::SearchTuning;

    /// 纯函数矩阵：thin（< 3 且查询非空）/ 查询空白不判 / 分数门
    /// （阈值 0 = 关；精排未跑不判）/ 总开关关 = None / confident = None。
    #[test]
    fn low_confidence_hint_matrix() {
        let t = SearchTuning::default(); // confidence_hint=true, rerank_score_min=0.0
        let thin = low_confidence_hint("怎么部署", 2, false, None, &t).unwrap();
        assert_eq!(thin.reasons, vec!["thin".to_string()]);
        // 充足命中 → confident（None）
        assert!(low_confidence_hint("怎么部署", 3, false, None, &t).is_none());
        // 查询空白 → 无判据
        assert!(low_confidence_hint("   ", 1, false, None, &t).is_none());
        // 分数门：缺省 0 = 关（未校准不装门）
        assert!(
            low_confidence_hint("q", 2, true, Some(0.01), &t)
                .unwrap()
                .reasons
                .len()
                == 1
        );
        // 校准后开门：top 分低于阈值 → rerank_score
        let mut t2 = t;
        t2.rerank_score_min = 0.5;
        let both = low_confidence_hint("q", 2, true, Some(0.3), &t2).unwrap();
        assert!(
            both.reasons.contains(&"thin".to_string())
                && both.reasons.contains(&"rerank_score".to_string())
        );
        // 精排高分 → 仅 thin
        assert_eq!(
            low_confidence_hint("q", 2, true, Some(0.9), &t2)
                .unwrap()
                .reasons,
            vec!["thin".to_string()]
        );
        // 精排未跑 → 分数门不判（无裁判不裁）
        assert_eq!(
            low_confidence_hint("q", 2, false, Some(0.3), &t2)
                .unwrap()
                .reasons,
            vec!["thin".to_string()]
        );
        // 总开关关 = None
        let mut t3 = t;
        t3.confidence_hint = false;
        assert!(low_confidence_hint("q", 0, true, Some(0.1), &t3).is_none());
    }
}
