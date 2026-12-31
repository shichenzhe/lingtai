//! backend 检索契约类型与检索面共享助手。

use super::*;

// ---- 检索接口类型 ----

/// 检索命中条目。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchHit {
    pub id: String,
    pub score: f32,
    pub snippet: String,
    /// 分路贡献分解（`/api/search?explain=1` 时填充；
    /// 缺省 `None` = wire 不带该字段——现有消费者零破坏）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explain: Option<HitExplain>,
    /// 溯源指针列表（结论级引用）：命中记忆 `memories.sources`
    /// 的直投——消费方免二次 `source_view`/逐 id get。空 = 行无指针或
    /// 回填降级（键不出现，wire additive 零漂移）。REST/MCP 消费面仍回
    /// MemoryDto（sources 早在），本字段服务直接消费 SearchHit 的面。
    /// 两回填点（门面 [`crate::Lingtai`] 检索路收口）：融合路组装自候选
    /// 元数据（零额外查询）；纯 BM25 降级路截断后按命中 id 批取。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
}

/// 单条命中的检索可解释分解：BM25/向量两路各路排名、
/// RRF 融合分、加权因子与最终分。恒等式
/// `final = rrf × (1 + recency_boost? + confidence_w) × type_w`
/// （`recency_boost` 缺失即 0、`type_w` 缺失即 1——因子关闭/锚点缺失/
/// identity 时字段不出现，与加权公式一致；type 项同入分解）。
/// 降级路字段缺失形态：无 embedder（纯 BM25 路）→ `vec_rank`
/// 缺失；recency 锚点缺失 → `recency_boost` 缺失；被 over-fetch/行过滤滤掉的
/// 条目不出现（explain 只在最终返回集上组装）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct HitExplain {
    /// BM25 路排名（1 起；该条目不在 BM25 召回窗 → None）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bm25_rank: Option<u32>,
    /// 向量路排名（1 起；无 embedder/不在向量召回窗 → None）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vec_rank: Option<u32>,
    /// RRF 融合分（纯 BM25 降级路 = 原始 BM25 分）。
    pub rrf: f32,
    /// recency 加成 `w_r·exp(-days/τ)`（因子关 / 锚点缺失 → None；锚点 =
    /// 最近访问、创建、修改的最晚者）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recency_boost: Option<f32>,
    /// confidence 加权贡献 `w_c·conf`（权重关 → 0；恒在场）。
    pub confidence_w: f32,
    /// type 路由因子（`[search.type_weights]`）：与分数乘的
    /// `tw.of(&m.type_)` 同值（行缺项按 1）；type_weights 未注入/
    /// identity → None（键不出现——缺失即 1，零漂移）。两路（hybrid
    /// 融合段与纯 BM25 降级路）同口径；降级路元数据整体不可得时因子
    /// 随 recency 一并降级缺失（分数未乘，恒等式两侧一致）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type_w: Option<f32>,
    /// 最终分（= 命中的 score）。
    #[serde(rename = "final")]
    pub final_score: f32,
}

/// 检索过滤条件；`Default` 为全 None（type/status/scope/time 均不过滤）。
/// `scope` 可携带尾星前缀语法（`team:eng*`）——BM25 路
/// 经 [`ScopeSel`] 归一为前缀匹配（RegexQuery），与列表 SQL/knn 同语义；
/// 纯星（空前缀）→ [`Indexer::search`] 返回 `CoreError::Invalid`（→400）。
/// `time` 为记忆发生时间闭区间（[`TimeRange`] 归一
/// 形态）——tantivy schema 无时间字段，**本索引不消费**（消费在
/// 门面 hybrid 两路融合前的候选过滤与 knn 下推，[`crate::Lingtai`]）；
/// 同步 [`crate::Lingtai::search`] 同样不消费（时间过滤只在
/// hybrid 面，REST-only 参数语义）。None = 无时间谓词。
/// `type_`/`scope` 列表化（诚实 IN 语义）——字段内
/// 列表 = OR（任一命中）；跨字段 = AND；`None` = 不过滤。scope 每段
/// 独立星语法（段级 [`ScopeSel::parse`]，任一段纯星 → Invalid）；
/// 单值 `vec![x]` 与旧单值同语义（零漂移）。
/// `not_type`/`not_scope` 布尔 NOT 排除——`NOT (匹配任一排除
/// 值)`，与正面过滤跨字段 AND；`not_scope` 段语法与正面 scope 完全
/// 一致（含段级星前缀，任一段纯星 → Invalid）。消费面：列表 SQL 双
/// 后端下推（NOT IN / 否定外裹）+ 检索管线的候选面后滤（knn 前置
/// [`crate::backend::KnnFilter`] **不扩展**——向量候选融合管线内后滤，
/// REST-only 入参，MCP wire 不加）。本 tantivy 索引不消费 NOT 字段
/// （排除在门面候选面收口）；`None`/空列表 = 不排除（否定空集恒真）。
#[derive(Debug, Clone, Default)]
pub struct MemFilter {
    pub type_: Option<Vec<MemoryType>>,
    pub status: Option<MemoryStatus>,
    pub scope: Option<Vec<String>>,
    /// type 排除列表——`NOT (type 匹配任一)`，与正面过滤
    /// 跨字段 AND；None/空列表 = 不排除。
    pub not_type: Option<Vec<MemoryType>>,
    /// scope 排除段列表（段语法与正面 [`MemFilter::scope`]
    /// 完全一致，含段级星前缀）——`NOT (任一段命中)`；None/空列表 =
    /// 不排除。
    pub not_scope: Option<Vec<String>>,
    /// tags 多值过滤（M99 REST `tags=` 面）——列表内 OR（行 `tags`
    /// 数组含任一即命中，精确等值），跨字段 AND；None = 不过滤。
    /// 消费面 = 门面候选过滤（load_candidates retain 收口——BM25
    /// 路成员资格滤 + 向量路 by_id 成员滤随之生效）；KnnFilter /
    /// pg_search SQL / tantivy 查询树**不扩展**（与 NOT 同款后滤
    /// 口径——过滤项占召回槽位不补拉，3× over-fetch + CAP 钳制扩窗）。
    /// REST-only 入参，MCP wire 不加。
    pub tags: Option<Vec<String>>,
    /// 发生时间闭区间（缺值回落 created_at）：Some 自带至少一界（空区间由
    /// [`TimeRange::parse_opt`] 折叠为 None）。
    pub time: Option<crate::backend::TimeRange>,
    /// 过期行可见开关（记忆级 TTL）——缺省 false =
    /// 检索面滤 `expires_at` 过期行（融合后置过滤，见
    /// [`Lingtai::hybrid_search_inner`]）；true 显式含过期（治理/巡检）。
    /// 既有构造点缺省 false：存量库全 NULL 谓词恒过，行为零漂移。
    pub include_expired: bool,
    /// 历史回看标志（wire 层 `as_of` 参数折叠产物，见
    /// [`MemFilter::with_as_of`]）：true = 检索可见状态集放宽为
    /// active|conflict|archived（pending 不放——未审内容不因历史回看
    /// 泄漏），行时间上界走 `time.until`（wire 层折叠为 as_of 时点）。
    /// 缺省 false = 既有可见性逐字节零漂移。业界对标：Graphiti
    /// SearchFilters 的 valid_at/invalid_at 显式区间过滤、单条 GET
    /// `?at=` 的检索面同型（默认面不动，显式参数进历史）。
    pub historical: bool,
}

impl MemFilter {
    /// wire 层折叠单点（REST `/api/search` 与 MCP memory_search 共用）：
    /// `as_of`（RFC3339 带时区）给历史回看检索——时间效果折叠为
    /// `time.until`（行 occurred_at，缺值回落 created_at，≤ 时点才可见；
    /// 下推与后滤全链复用 [`TimeRange`] 既有消费面），状态效果 =
    /// `historical`（三通道 status 规则的放宽分支）。`as_of` 与
    /// `since`/`until` 并存 → `Invalid`（一个参数一个语义，不造组合
    /// 矩阵）。不带 `as_of` 时与 [`TimeRange::parse_opt`] 逐字节同语义。
    pub fn with_as_of(
        since: Option<&str>,
        until: Option<&str>,
        as_of: Option<&str>,
    ) -> Result<Self, CoreError> {
        let mut f = MemFilter::default();
        match as_of {
            Some(a) => {
                if since.is_some() || until.is_some() {
                    return Err(CoreError::Invalid(
                        "as_of is mutually exclusive with since/until".into(),
                    ));
                }
                f.time = Some(TimeRange {
                    since: None,
                    until: Some(normalize_bound("as_of", a)?),
                });
                f.historical = true;
            }
            None => {
                f.time = TimeRange::parse_opt(since, until)?;
            }
        }
        Ok(f)
    }

    /// MemFilter → KNN pre-filter：status 归一为可见状态集——
    /// 显式 active/pending → 单状态；未指定 → {active}（R-B15-1：
    /// pending 默认不可见——审批拦截内容生效，管理面走显式查询）；
    /// 未指定且 `historical`（as_of 历史回看）→ {active, conflict,
    /// archived}（历史行按行时间上界放回——G2 通道，pending 仍不放）；
    /// conflict/archived → 空集（对任何检索不可见，与 [`Indexer::search`]
    /// 的状态规则同口径，归一在门面 hybrid_search 的 early-return 之后
    /// 属双保险）。type/scope 原样透传（列表形态，OR 语义由
    /// 各后端下推消费）。`not_type`/`not_scope`/`tags` **不进本
    /// 面**（KnnFilter 维持现状）——向量候选的 NOT 排除与 tags
    /// 过滤由门面在融合管线候选面后滤承担（召回窗口固定，排除/
    /// 过滤项占槽不补拉——利用率降记档于递延池）。
    pub fn knn_filter(&self) -> crate::backend::KnnFilter {
        let statuses = match &self.status {
            Some(s @ (MemoryStatus::Active | MemoryStatus::Pending)) => vec![s.clone()],
            Some(_) => Vec::new(),
            None if self.historical => vec![
                MemoryStatus::Active,
                MemoryStatus::Conflict,
                MemoryStatus::Archived,
            ],
            None => vec![MemoryStatus::Active],
        };
        crate::backend::KnnFilter {
            type_: self.type_.clone(),
            scope: self.scope.clone(),
            statuses,
        }
    }
}

/// 纯文本摘要（无 BM25 高亮时的 snippet 兜底）：正文前 100 字，超长加省略号。
/// 两处消费：门面融合组装的向量路命中兜底与 pg_search 通道命中兜底
/// （无 tantivy 式高亮，正文前 100 字纯文本同源）。
pub fn excerpt_plain(body: &str) -> String {
    let trimmed = body.trim();
    let mut s: String = trimmed.chars().take(100).collect();
    if trimmed.chars().count() > 100 {
        s.push('…');
    }
    s
}

/// 快照临时名：正式名 + `.tmp`。两步落盘（写临时名 → rename 到正式名）
/// 的中间产物；正式名要么完整要么不存在，恢复侧与备份 prune 只认
/// 正式名（`lingtai-*.{db,dump}`）。
pub(crate) fn snapshot_tmp_path(dst: &std::path::Path) -> std::path::PathBuf {
    let mut s = dst.as_os_str().to_os_string();
    s.push(".tmp");
    std::path::PathBuf::from(s)
}

/// 进程级共享 jieba 分词实例：pg_search 段内置 BM25 通道
/// （[`crate::pg::PgStore::transcript_bm25_native`]）的查询预分词源。
/// memories 通道在**门面**预分词（`bm25_channel` 持 [`Indexer`]
/// 实例，token 数组跨 trait 传递）；段通道的 trait 口收**原始查询串**
/// （后端自治，门面零 token 化），PG 侧无索引句柄，经本全局单例取分词器
/// ——jieba-rs 词典静态内嵌且实例初始化后不可变，任一实例的分词结果
/// 恒同，与 [`Indexer::tokenize_query`] 的「同源同版本分词器」前提等价。
/// `OnceLock` 惰性初始化，每进程只加载一次词典。
pub fn shared_jieba() -> &'static Jieba {
    static J: std::sync::OnceLock<Jieba> = std::sync::OnceLock::new();
    J.get_or_init(Jieba::new)
}

/// jieba 切分出的单个 token：`offset_from..offset_to` 是**原文**字节区间
/// （snippet 高亮按它截原文），`text` 是 [`fold_case`] 折成小写后的词项。
#[derive(Debug)]
pub struct JiebaToken {
    pub offset_from: usize,
    pub offset_to: usize,
    pub text: String,
}

/// 大小写折叠，与 pg_search `pdb.jieba` 过滤器链里的 tantivy `LowerCaser`
/// 同一算法：ASCII 折 ASCII，其余逐字符取 Unicode 小写——不施词尾 sigma
/// 的语境规则，两侧逐 token 恒等价而不依赖切分粒度。
pub fn fold_case(text: &str) -> String {
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        text.chars().flat_map(char::to_lowercase).collect()
    }
}

/// jieba 切分 + 空白 token 剔除 + 大小写折叠的单一函数体，四个消费位
/// 共用：tantivy 记忆/段索引侧分词、记忆/段两通道的查询预分词；折叠与
/// pg_search 索引侧同口径，两侧须同折，任一侧缺席即对大小写不同的词零命中。
pub fn jieba_folded_tokens(jieba: &Jieba, text: &str) -> Vec<JiebaToken> {
    let mut out = Vec::new();
    let mut off = 0usize;
    for seg in jieba.cut(text, true) {
        let end = off + seg.len();
        if !seg.trim().is_empty() {
            out.push(JiebaToken {
                offset_from: off,
                offset_to: end,
                text: fold_case(seg),
            });
        }
        off = end;
    }
    out
}

/// jieba 查询预分词（[`jieba_folded_tokens`] 取词项）：记忆通道
/// （lingtai-search `Indexer::tokenize_query`）与段通道共用；空串/纯空白
/// → 空数组（调用方 0 命中短路）。
pub fn jieba_query_tokens(jieba: &Jieba, q: &str) -> Vec<String> {
    jieba_folded_tokens(jieba, q)
        .into_iter()
        .map(|t| t.text)
        .collect()
}

/// 段通道查询预分词：pg_search `|||` 数组由此构造（预分词
/// 数组形式规避 pg_search jieba 把空格本身作为 token 的污染陷阱）；
/// 空串/纯空白 → 空 token 数组（调用方 0 命中短路——与 tantivy 空查询
/// 语义对齐）。
pub fn tokenize_transcript_query(q: &str) -> Vec<String> {
    jieba_query_tokens(shared_jieba(), q)
}
