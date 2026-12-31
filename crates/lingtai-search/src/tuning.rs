//! 检索调参聚合：原 Lingtai 门面 13 个调参槽位（13 个 set_* setter 的
//! 写入面）收敛为单一结构一次赋值——钳制语义在 [`SearchTuning::normalized`]
//! 单点收编（逐条对照原 setter 体）。

use crate::timeannot::TranscriptRender;
use crate::vector::{SearchWeights, TypeWeights};

/// hybrid 检索：BM25 与向量两路各自的召回条数（
/// `SearchTuning::hybrid_recall` 槽位的缺省值——`[search] hybrid_recall`
/// 经 serve 启动一次赋值注入覆盖，eval 借此扩窗扫参；缺省 30 = 引入前
/// 现状逐字节零漂移）。
const HYBRID_RECALL: usize = 30;
/// RRF 融合常数缺省值（业界常用 60；越大两路 rank 差异对分数影响越
/// 平缓）。经 `[search] rrf_k` 可配（serve 启动注入覆盖；eval
/// 借此扫参校准）。
const RRF_K: u32 = 60;
/// RRF 两路权重缺省值 (w_bm25, w_vec)：(1.0, 1.0) = 等权
/// RRF（与既有融合逐位一致——零漂移铁则）。A 组实验实证等权
/// RRF 有「双路弱共识挤出单路强命中」缺陷，经 `[search]
/// bm25_road_weight` / `vec_road_weight` 可配（serve 启动注入覆盖；
/// eval 借此扫参校准）。
const ROAD_WEIGHTS: (f32, f32) = (1.0, 1.0);
/// reranker 精排窗口（融合序前 N 条送精排）。
const RERANK_TOP: usize = 20;
/// transcript 通道两路召回窗缺省（spec §1.2：transcript_hits
/// **独立 top_k**，不与 memory 通道共享 limit——分层排序下原文证据层
/// 自带条数闸门；starwingMem 部署值起步）。
const TRANSCRIPT_TOP_K: usize = 20;
/// transcript_hits token 预算缺省（spec §1.2——chars/4 近似逐段
/// 累计，超预算从尾部裁段，对齐 AML textual-v1 尾裁语义）。
const TRANSCRIPT_BUDGET_TOKENS: usize = 16_000;

/// 检索调参快照（13 槽位的一次性赋值形态；字段语义与既有配置键一一
/// 对应，缺省 = 原门面 assemble 缺省逐项对照）。读取侧（检索管线）经
/// [`crate::SearchEngine::tuning`] 取单次快照。
#[derive(Debug, Clone, Copy)]
pub struct SearchTuning {
    /// 检索加权：缺省全 0 = 关闭（行为与未加权完全一致）；
    /// serve 启动按 `[search]` 注入（校准落定 serve 缺省 0.1/0/τ30）。
    pub search_weights: SearchWeights,
    /// type 路由权重（spec §A3，`[search.type_weights]`）：缺省
    /// [`TypeWeights::default`] = 全 1 identity（未注入时检索行为与引入前
    /// 前逐字节一致）。加权语义：type_w 在既有加权循环内、
    /// `1.0 + b + cw` 乘完后再乘。
    pub type_weights: TypeWeights,
    /// RRF 融合常数 k（`[search] rrf_k`）：缺省 60；0 钳 1。
    pub rrf_k: u32,
    /// RRF 两路权重 (w_bm25, w_vec)（`[search]
    /// bm25_road_weight` / `vec_road_weight`）：缺省 (1.0, 1.0) = 等权
    /// RRF；0 = 该路零贡献（条目仍入池分恒 0）；负值钳 0。
    pub road_weights: (f32, f32),
    /// reranker 精排窗口（`[search] rerank_top`，缺省 20 = 引入前现状
    /// 逐字节零漂移）：融合序前 N 条送精排——r@N 之外的命中不受精排
    /// 保护（LOCOMO 实证 r@20 与窗口同界即窗外天花板）；0 钳 1。
    pub rerank_top: usize,
    /// reranker 精排文本上下文开关（`[search] rerank_context`）：
    /// 缺省 false = 精排文本 = 嵌入文本产出（现状逐字节零漂移）；true
    /// 时精排文本追加 `\n[YYYY-MM-DD] tags: …`（日期源为**事件
    /// 时间**——回溯记忆 `lt:t:` 指针的 transcript `at`，非记忆行时间）。
    pub rerank_meta: bool,
    /// 查询改写双路开关（`[search] query_rewrite_roads`）：缺省
    /// false = 向量路嵌入输入保持原查询（现状逐字节零漂移）；true
    /// 时向量路同吃 BM25 改写产物。
    pub rewrite_both: bool,
    /// hybrid 两路召回条数（`[search] hybrid_recall`）：缺省
    /// 30 = 现状逐字节零漂移（A 组实证召回窗 100 双臂负收益，作为提升
    /// 杠杆证伪——收编为可配键）；0 钳 1。
    pub hybrid_recall: usize,
    /// transcripts 段检索通道总开关（spec §1.4 `[search]
    /// transcript_enabled`）：缺省 **true**（2026-12-31 三轮 G1 ③ 门
    /// §2.19 读数落定）；false = transcript_search 恒空返回
    /// （REST/MCP 面 transcript_hits 键缺席）。
    pub transcript_enabled: bool,
    /// transcript 通道两路召回窗（`[search] transcript_top_k`）：
    /// 缺省 20（spec §1.2——transcript_hits 独立 top_k，不与 memory
    /// 通道共享 limit）；0 钳 1。
    pub transcript_top_k: usize,
    /// transcript_hits token 预算（`[search]
    /// transcript_budget_tokens`）：snippet chars/4 近似逐段累计，超预算
    /// 从尾部裁段（AML textual-v1 尾裁语义，首段保底）。缺省 16_000。
    /// 不设下限钳制：0 = 极小预算（尾裁后首段保底）。
    pub transcript_budget_tokens: usize,
    /// 邻段扩展窗（`[search] adjacent_w`）：入选每段随附同会话
    /// `w ± adjacent_w` 相邻段（`TranscriptHit::adjacent`，不占 top_k
    /// 名额；超预算先裁邻段）。缺省 **0 = 不扩**（零漂移铁则——
    /// REST/MCP 面 adjacent 键恒缺席）。
    pub adjacent_w: usize,
    /// transcript snippet 渲染模式（`[search]
    /// transcript_render`）：缺省 [`TranscriptRender::Full`] = 现行三件套
    /// 渲染（框架标签 + 日期前缀 + 相对标注——零漂移）；plain = 裸
    /// snippet 三剥（消融跑数分离渲染增益）。
    pub transcript_render: TranscriptRender,
    /// 检索低置信元信号总开关（`[search] confidence_hint`，spec
    /// 2026-12-08-confidence-hint）：缺省 true——thin 判据开；false =
    /// hint 恒 None（wire 键缺席）。
    pub confidence_hint: bool,
    /// rerank 分数门阈值（`[search] rerank_score_min`）：精排跑过且
    /// top 分 < 此值 → hint reason `rerank_score`。**缺省 0.0 = 门关**
    /// （tei/cohere 分数域不同，未校准的阈值不装门——部署方按自配
    /// 格式校准后开）。
    pub rerank_score_min: f64,
}

impl Default for SearchTuning {
    fn default() -> Self {
        Self {
            search_weights: SearchWeights::default(),
            type_weights: TypeWeights::default(),
            rrf_k: RRF_K,
            road_weights: ROAD_WEIGHTS,
            rerank_top: RERANK_TOP,
            rerank_meta: false,
            rewrite_both: false,
            hybrid_recall: HYBRID_RECALL,
            // transcripts 段检索通道缺省开（enabled=true——
            // 2026-12-31 三轮 G1 ③ 门 §2.19 读数落定，与
            // [search] transcript_enabled 服务端缺省一致；其余三键
            // 缺省 = spec §1.2/§1.3-1 起步值）
            transcript_enabled: true,
            transcript_top_k: TRANSCRIPT_TOP_K,
            transcript_budget_tokens: TRANSCRIPT_BUDGET_TOKENS,
            // 邻段扩展缺省 0 = 不扩（[search] adjacent_w 缺省一致
            // 的零漂移态——opt-in 键）
            adjacent_w: 0,
            // 渲染模式缺省 full = 现行三件套渲染（[search]
            // transcript_render 缺省一致的零漂移态）
            transcript_render: TranscriptRender::default(),
            // 低置信元信号缺省开（thin 判据）+ 分数门缺省关（阈值 0 =
            // 未校准不装门，spec 2026-12-08-confidence-hint R-3）
            confidence_hint: true,
            rerank_score_min: 0.0,
        }
    }
}

impl SearchTuning {
    /// 钳制归一（原 13 个 set_* setter 体的钳制逻辑单点收编，逐条对照）：
    /// `rrf_k` 0→1（rank 从 1 起，k=0 属退化配置）、`road_weights` 负值
    /// →0（配置错误按该路零贡献处理；NaN 由 serve 启动校验拦截）、
    /// `rerank_top` 0→1（0 条精排 = 退化配置按关闭处理口径）、
    /// `hybrid_recall` 0→1（与 rerank_top 同口径）、`transcript_top_k`
    /// 0→1（同口径）。其余槽位原 setter 即直通，此处不动。
    pub fn normalized(self) -> Self {
        Self {
            rrf_k: self.rrf_k.max(1),
            road_weights: (self.road_weights.0.max(0.0), self.road_weights.1.max(0.0)),
            rerank_top: self.rerank_top.max(1),
            hybrid_recall: self.hybrid_recall.max(1),
            transcript_top_k: self.transcript_top_k.max(1),
            ..self
        }
    }
}
