//! graph_hits 消费面原语：线性化三元组（GraphHit）、邻域子图两类型、
//! scope 锚定判定（graph_hits_anchor）与最小参与长度常量——REST
//! `/api/search` 与 MCP memory_search 两消费面共用单点。

/// graph_hits 实体匹配的最小参与长度（终审收窄）：token 与实体名
/// （均归一化后）`chars().count()` 达本值才参与互相包含判定。
/// 论证：「BM25 与向量的融合结论」类查询的单字 token（「与」「的」）
/// 与单字实体名的互含是宽匹配噪声主源（终审 C-3 实测 60 条宽块的
/// 归因——单字 token 与实体名互含把无关节点全量锚定）；而 devlog
/// 语料中文单字实体（「钱」「债」级语义）无实例、英文单字母实体同
/// ——2 字符地板对真实命中面零损（中文实体起步即双字词，英文缩写
/// 起步即双字母）。字符数按 Unicode scalar 计（`chars().count()`），
/// 与中英文混排形态一致（`len()` 字节数会把单汉字当 3，口径漂移）。
pub const MIN_MATCH_CHARS: usize = 2;

/// 实体图谱消费面的单条线性化三元组（spec §2.3）：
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
    /// 溯源记忆 id（消费方下钻锚：memory_get/source_view）。
    pub source_memory_id: String,
    /// 溯源记忆当前状态（见类型注）。
    pub src_status: String,
}

/// 实体图谱邻域子图节点：实体行 + **子图内无向度数**
/// （该实体在返回关系集中的入边+出边计数——有向语义留给边本身的
/// 方向载荷；装配层计算，无 SQL 新面）。
#[derive(Debug, Clone, PartialEq)]
pub struct EntityNode {
    pub id: String,
    pub name: String,
    pub type_: Option<String>,
    pub degree: u32,
}

/// 实体图谱邻域子图（`GET /api/graph/entities` 的核心面）：nodes +
/// edges（**有向三元组不折叠**——底账事实口径，方向语义载荷；溯源记忆
/// 的逻辑状态不过滤不标注，消费面按 source_memory_id 自行下钻——与
/// [`lingtai_store::backend::StoreBackend::relations_from_entities`]
/// 同口径）。
#[derive(Debug, Clone, PartialEq)]
pub struct EntitySubGraph {
    pub nodes: Vec<EntityNode>,
    pub edges: Vec<lingtai_store::backend::Relation>,
}

/// graph_hits 的 scope 锚定判定（REST/MCP 两消费面共用单点）：入参 =
/// 检索请求的原始 scope 参数（`Option`，可携带尾星前缀语法）。
/// **仅精确 scope 锚定**——尾星前缀（`personal:hjx*` 跨多 scope，实体
/// 图谱的 store 面是单 scope 精确查询，前缀扩面递延）/ 纯星（解析错，
/// 检索主面已先行 400，此处防御性无锚不重复报错）/ 无 scope（跨库检索
/// 无单一 scope 可锚）→ None → 恒空图。personal 之外的 team/project
/// 精确 scope 由此放行、由 [`crate::GraphService::search_graph_hits`] 的
/// personal 门收口（递延裁定——锚定性与政策性两道判定分层单点）。
pub fn graph_hits_anchor(scope: Option<&str>) -> Option<String> {
    match scope {
        None => None,
        Some(raw) => match lingtai_store::backend::ScopeSel::parse(raw) {
            Ok(lingtai_store::backend::ScopeSel::Exact(s)) => Some(s),
            Ok(lingtai_store::backend::ScopeSel::Prefix(_)) => None,
            Err(_) => None,
        },
    }
}
