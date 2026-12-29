//! `[llm.chat]` / `[llm.embedding]` 配置面（reranker 配置与请求形态同域，
//! 见 [`crate::rerank`]）。

/// chat 配置（`[llm.chat]`）；`base_url` 是 OpenAI 兼容根（含 `/v1` 前缀，
/// 由部署方拼好），`api_key` 可缺省（无鉴权服务）。
/// 带 `Serialize`：CLI `[llm.vision]`（Settings）内嵌本结构落盘需要；
/// 两 Option 键 `skip_serializing_if`（toml 不支持 None 值，缺键
/// 序列化省略——deserialize 侧 `default` 兜底，roundtrip 无损）。
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ChatCfg {
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// 思考模式开关透传：`Some(t)` 时请求体追加
    /// `"chat_template_kwargs": {"enable_thinking": t}`；缺省 None →
    /// 请求体逐字节不含该键（未配键的既有部署零漂移）。omlx 网关的
    /// Qwen3 系思考模型需 `enable_thinking = false` 关闭思考模式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_thinking: Option<bool>,
    /// 单次请求的总超时秒数（可选键）：缺省走 60；须 ≥ 1。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// embedding 配置（`[llm.embedding]`），形状同 [`ChatCfg`]。
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EmbedCfg {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// 向量维度（可选键）：传给两后端建/校验向量表；缺省 None → 后端
    /// 缺省 1024（bge-m3 口径）。须与嵌入模型实际输出一致，否则嵌入
    /// 写入被维度守卫拒绝。
    #[serde(default)]
    pub dims: Option<usize>,
    /// 查询面前缀：instruction-aware 嵌入模型（如 Qwen3-Embedding）的
    /// query 侧指令前缀——只作用于检索/查询嵌入
    /// （[`crate::embed::EmbedClient::embed_queries`]），文档面
    /// [`crate::embed::EmbedClient::embed`]
    /// 恒裸文本（官方口径：passage 侧不加）。缺省 None = 两面同裸文本
    /// （零漂移）。例：`"Instruct: 检索相关记忆\nQuery: "`。
    #[serde(default)]
    pub query_prefix: Option<String>,
    /// 单次请求的总超时秒数（可选键）：缺省走 60；须 ≥ 1。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}
