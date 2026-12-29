//! OpenAI 兼容 LLM 客户端 crate（chat + embedding + rerank）：
//! 手写 reqwest，不引 SDK。
//!
//! 降级铁则的判断在调用方（serve 配置解析）：`[llm.*]` 配置段缺失 =
//! 能力关闭、不报错；本 crate 只负责"已配置后"的 HTTP 调用。
//! 两个客户端默认带 60s 总超时（LLM 长响应），错误消息携带状态码与
//! 响应体前 200 字符。`with_timeout_secs` 除测试外也供生产调用方收紧
//! 预算（查询改写关键路径收紧为 10s），不改变缺省值。

pub mod chat;
pub mod config;
pub mod embed;
pub mod http;
pub mod rerank;

pub use chat::{ChatClient, ChatCompletion, LlmMeter};
pub use config::{ChatCfg, EmbedCfg};
pub use embed::EmbedClient;
pub use rerank::{RerankFormat, Reranker, RerankerCfg};

use std::time::Duration;

use anyhow::{Context, Result, bail};

/// 生产默认总超时（LLM 长响应）。
const DEFAULT_TIMEOUT_SECS: u64 = 60;

pub fn http_with_timeout(secs: u64) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(secs))
        .build()
        .context("build reqwest client")
}

/// 配置键 `timeout_secs` 的落定：缺键 = 缺省值；0 不合法（调用必须会结束）。
pub fn resolve_timeout_secs(configured: Option<u64>) -> Result<u64> {
    let secs = configured.unwrap_or(DEFAULT_TIMEOUT_SECS);
    if secs == 0 {
        bail!("timeout_secs must be >= 1");
    }
    Ok(secs)
}

pub const fn default_timeout_secs() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

/// 响应体截断到前 200 字符（按字符边界，不切碎 UTF-8）——与
/// `lingtai_types::text::truncate_chars` 同语义镜像（本 crate 零
/// workspace 依赖红线，不引 types；单源指针）。嵌入模型指纹的截断同用。
pub(crate) fn truncate_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 端点答了非 2xx：调用面名 + 状态码 + 截断后的响应体。做成类型是为了让调用方
/// 能在 anyhow 链上 `downcast_ref` 取回状态码（区分「这份输入被拒」与端点 / 链路失败）；
/// `Display` 与它取代的那句 `bail!` 逐字相同。
#[derive(Debug)]
pub struct HttpStatusError {
    pub what: &'static str,
    pub status: reqwest::StatusCode,
    pub body: String,
}

impl std::fmt::Display for HttpStatusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}: body {}", self.what, self.status, self.body)
    }
}

impl std::error::Error for HttpStatusError {}

/// 失败响应 → `(状态码, 体前 200 字符)`。
pub async fn err_detail(r: reqwest::Response) -> (reqwest::StatusCode, String) {
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    (status, truncate_chars(&body, 200).to_string())
}

/// `{base}/<path>` 拼接：容忍 base_url 末尾多余 `/`；path 段由调用方拼写。
pub fn endpoint(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 缺键 → 60 缺省；0 → Err（0 不合法）；正数透传。
    #[test]
    fn resolve_timeout_secs_defaults_rejects_zero_and_passes_through() {
        assert_eq!(
            resolve_timeout_secs(None).unwrap(),
            DEFAULT_TIMEOUT_SECS,
            "键不在应落缺省 60"
        );
        let err = resolve_timeout_secs(Some(0)).unwrap_err();
        assert!(
            format!("{err:#}").contains("timeout_secs must be >= 1"),
            "0 应拒绝：{err:#}"
        );
        assert_eq!(resolve_timeout_secs(Some(300)).unwrap(), 300, "正数应透传");
    }
}
