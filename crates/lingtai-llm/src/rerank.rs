//! rerank 域配置面：`[llm.reranker]` 配置与请求/响应形态枚举。
//! HTTP 调用面（`Reranker` 客户端）暂留 `lingtai_core::vector`（分批
//! 迁移过渡），经 re-export 消费本模块的 [`RerankFormat`]。

/// rerank 请求/响应形态（`[llm.reranker] format` 键）：
/// - [`RerankFormat::Tei`]（**缺省**，现状逐字节零漂移——未配
///   format 键的既有部署零影响）：body `{query, texts}` → 裸数组
///   `[{index, score}]`；
/// - [`RerankFormat::Cohere`]（主流 Cohere 形态端点，如 omlx `/v1/rerank`）：
///   body `{model?, query, documents}`（model 从配置透传，未配则省略字段）
///   → `{results: [{index, relevance_score}]}`（杂项字段忽略）。
///
/// 两形态响应都归位为按 score 降序的 `(输入序号, score)`（同一归一
/// 面）；路径拼接同走 `{base_url}/rerank`。未知值由 serde 在配置
/// 解析层直接拒绝（配置语义明确，不自动探测）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RerankFormat {
    /// TEI `/rerank` 形状（缺省）。
    #[default]
    Tei,
    /// Cohere 形态（`model` 可选透传）。
    Cohere,
}

/// reranker 配置（`[llm.reranker]`）。仅配置该段时启用精排（条件
/// 语义）。双形态：`format` 键缺省 "tei"（现状逐字节零漂移——未配
/// format 的既有部署零影响），"cohere" 走 Cohere 形态（请求/响应形状
/// 见 [`RerankFormat`]）；未知值由 serde 在配置解析层直接拒绝（启动
/// 明确报错，不自动探测）。`model` 仅 Cohere 形态消费（请求透传；未配
/// 则省略字段）——TEI 形态无 model 概念。
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
pub struct RerankerCfg {
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// 请求/响应形态：缺省 tei。
    #[serde(default)]
    pub format: RerankFormat,
    /// Cohere 形态的 model 透传：缺省 None → 请求省略 model 字段。
    #[serde(default)]
    pub model: Option<String>,
}
