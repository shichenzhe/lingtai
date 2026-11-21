//! OpenAI 兼容 LLM 客户端（chat + embedding）：手写 reqwest，不引 SDK。
//!
//! 降级铁则的判断在调用方（serve 配置解析）：`Option<ChatCfg>` 缺失 =
//! 能力关闭、不报错；本模块只负责"已配置后"的 HTTP 调用。
//! 两个客户端默认带 60s 总超时（LLM 长响应），错误消息携带状态码与
//! 响应体前 200 字符。`with_timeout_secs` 除测试外也供生产调用方收紧
//! 预算（M17 查询改写关键路径收紧为 10s），不改变缺省值。

use std::time::Duration;

use anyhow::{Context, Result, bail};

/// chat 配置（`[llm.chat]`）；`base_url` 是 OpenAI 兼容根（含 `/v1` 前缀，
/// 由部署方拼好），`api_key` 可缺省（无鉴权服务）。
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
pub struct ChatCfg {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: Option<String>,
}

/// embedding 配置（`[llm.embedding]`），形状同 [`ChatCfg`]。
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
pub struct EmbedCfg {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// 向量维度（M3-4 新可选键，R-M3-6）：传给两后端建/校验向量表；
    /// 缺省 None → 后端缺省 1024（bge-m3 口径）。须与嵌入模型实际输出
    /// 一致，否则嵌入写入被维度守卫拒绝。
    #[serde(default)]
    pub dims: Option<usize>,
}

/// reranker 配置（`[llm.reranker]`）。仅配置该段时启用精排（M2-9 条件
/// 语义）。M26 起双形态（R-M26-1）：`format` 键缺省 "tei"（现状逐字节
/// 零漂移——未配 format 的既有部署零影响），"cohere" 走 Cohere 形态
/// （请求/响应形状见 [`crate::vector::RerankFormat`]）；未知值由 serde
/// 在配置解析层直接拒绝（启动明确报错，不自动探测）。`model` 仅
/// Cohere 形态消费（请求透传；未配则省略字段）——TEI 形态无 model
/// 概念。
#[derive(serde::Deserialize, Clone, Debug, Default, PartialEq)]
pub struct RerankerCfg {
    pub base_url: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// 请求/响应形态（M26）：缺省 tei。
    #[serde(default)]
    pub format: crate::vector::RerankFormat,
    /// Cohere 形态的 model 透传（M26）：缺省 None → 请求省略 model 字段。
    #[serde(default)]
    pub model: Option<String>,
}

/// 生产默认总超时（LLM 长响应）。
const DEFAULT_TIMEOUT_SECS: u64 = 60;

pub(crate) fn http_with_timeout(secs: u64) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(secs))
        .build()
        .context("build reqwest client")
}

pub(crate) const fn default_timeout_secs() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

/// 响应体截断到前 200 字符（按字符边界，不切碎 UTF-8）。
fn truncate_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 失败响应 → `(状态码, 体前 200 字符)`。
pub(crate) async fn err_detail(r: reqwest::Response) -> (reqwest::StatusCode, String) {
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    (status, truncate_chars(&body, 200).to_string())
}

/// OpenAI 兼容 chat 客户端（非流式）。`Clone` 供门面快照（M17 查询改写器
/// 注入槽：RwLock 读锁内克隆后立即放锁，避免跨 await 持锁——同
/// [`EmbedClient`] 口径；reqwest::Client 内部是 Arc，克隆廉价）。
#[derive(Clone)]
pub struct ChatClient {
    http: reqwest::Client,
    cfg: ChatCfg,
}

impl ChatClient {
    pub fn new(cfg: &ChatCfg) -> Result<Self> {
        reqwest::Url::parse(&cfg.base_url)
            .with_context(|| format!("invalid llm.chat base_url {}", cfg.base_url))?;
        Ok(Self {
            http: http_with_timeout(DEFAULT_TIMEOUT_SECS)?,
            cfg: cfg.clone(),
        })
    }

    /// 覆盖默认 60s 总超时：测试钩子，也供生产调用方收紧预算（M17 查询
    /// 改写在交互检索关键路径，serve 接线收紧为 10s）；缺省值不受影响。
    pub fn with_timeout_secs(self, secs: u64) -> Result<Self> {
        Ok(Self {
            http: http_with_timeout(secs)?,
            cfg: self.cfg,
        })
    }

    /// 本客户端禁用一切代理（测试钩子；生产默认不受影响）。模拟"连接被拒"
    /// 的整轮不可达测试需要直连：带系统代理的环境（如 clash）会把目标
    /// 端口不可达改写成 HTTP 502，混淆失败分类。不与 [`Self::with_timeout_secs`]
    /// 组合使用（将重置回默认超时）。
    pub fn with_no_proxy(self) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(DEFAULT_TIMEOUT_SECS))
            .no_proxy()
            .build()
            .context("build reqwest client (no_proxy)")?;
        Ok(Self {
            http,
            cfg: self.cfg,
        })
    }

    /// POST `{base_url}/chat/completions`：
    /// body `{model, messages:[{role:"system"},{role:"user"}], max_tokens,
    /// temperature:0.2}`，取 `choices[0].message.content`。
    pub async fn complete(&self, system: &str, user: &str, max_tokens: u32) -> Result<String> {
        let url = endpoint(&self.cfg.base_url, "chat/completions");
        let mut req = self.http.post(&url).json(&serde_json::json!({
            "model": self.cfg.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "max_tokens": max_tokens,
            "temperature": 0.2,
        }));
        if let Some(key) = &self.cfg.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
        if !resp.status().is_success() {
            let (status, body) = err_detail(resp).await;
            bail!("chat completions failed: {status}: body {body}");
        }
        #[derive(serde::Deserialize)]
        struct ChatResp {
            choices: Vec<Choice>,
        }
        #[derive(serde::Deserialize)]
        struct Choice {
            message: Msg,
        }
        #[derive(serde::Deserialize)]
        struct Msg {
            content: String,
        }
        let parsed: ChatResp = resp
            .json()
            .await
            .with_context(|| format!("decode {url} response"))?;
        // 空 choices 显式报错（T3-M2）：服务端 200 但零选择是畸形响应
        let Some(first) = parsed.choices.into_iter().next() else {
            bail!("{url} response has empty choices array");
        };
        Ok(first.message.content)
    }
}

/// OpenAI 兼容 embedding 客户端（`Clone` 供门面快照：RwLock 读锁内克隆后
/// 立即放锁，避免跨 await 持锁；reqwest::Client 内部是 Arc，克隆廉价）。
#[derive(Clone)]
pub struct EmbedClient {
    http: reqwest::Client,
    cfg: EmbedCfg,
}

impl EmbedClient {
    pub fn new(cfg: &EmbedCfg) -> Result<Self> {
        reqwest::Url::parse(&cfg.base_url)
            .with_context(|| format!("invalid llm.embedding base_url {}", cfg.base_url))?;
        Ok(Self {
            http: http_with_timeout(DEFAULT_TIMEOUT_SECS)?,
            cfg: cfg.clone(),
        })
    }

    /// 覆盖默认 60s 总超时（测试钩子；生产默认不受影响）。
    pub fn with_timeout_secs(self, secs: u64) -> Result<Self> {
        Ok(Self {
            http: http_with_timeout(secs)?,
            cfg: self.cfg,
        })
    }

    /// POST `{base_url}/embeddings`：body `{model, input: texts[]}`，
    /// 返回 `Vec<Vec<f32>>`（按输入顺序，服务端 data 数组乱序时按 index 归位）。
    pub async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        let url = endpoint(&self.cfg.base_url, "embeddings");
        let mut req = self.http.post(&url).json(&serde_json::json!({
            "model": self.cfg.model,
            "input": texts,
        }));
        if let Some(key) = &self.cfg.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
        if !resp.status().is_success() {
            let (status, body) = err_detail(resp).await;
            bail!("embeddings failed: {status}: body {body}");
        }
        #[derive(serde::Deserialize)]
        struct EmbedResp {
            data: Vec<Datum>,
        }
        #[derive(serde::Deserialize)]
        struct Datum {
            index: usize,
            embedding: Vec<f32>,
        }
        let parsed: EmbedResp = resp
            .json()
            .await
            .with_context(|| format!("decode {url} response"))?;
        let mut data = parsed.data;
        data.sort_by_key(|d| d.index);
        // index 唯一性/范围校验（T3-M1）：按 index 归位的前提是 index 与
        // 输入位置一一对应——重复 index 会顶掉真位错位归位，越界同理，均拒
        let n = texts.len();
        if data.iter().any(|d| d.index >= n) || data.windows(2).any(|w| w[0].index == w[1].index) {
            bail!("{url} returned duplicate or out-of-range embedding indices");
        }
        if data.len() != texts.len() {
            bail!(
                "{url} returned {} embeddings for {} inputs",
                data.len(),
                texts.len()
            );
        }
        Ok(data.into_iter().map(|d| d.embedding).collect())
    }
}

/// `{base}/<path>` 拼接：容忍 base_url 末尾多余 `/`；path 段由调用方拼写。
pub(crate) fn endpoint(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn chat_cfg(base: &str) -> ChatCfg {
        ChatCfg {
            base_url: base.to_string(),
            model: "test-chat-model".to_string(),
            api_key: Some("test-key".to_string()),
        }
    }

    fn embed_cfg(base: &str) -> EmbedCfg {
        EmbedCfg {
            base_url: base.to_string(),
            model: "test-embed-model".to_string(),
            api_key: None,
            dims: None,
        }
    }

    #[tokio::test]
    async fn chat_locks_request_shape_and_returns_content() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("authorization", "Bearer test-key"))
            .and(body_json(json!({
                "model": "test-chat-model",
                "messages": [
                    {"role": "system", "content": "你是记忆提炼器"},
                    {"role": "user", "content": "请提炼这条会话"},
                ],
                "max_tokens": 128,
                "temperature": 0.2,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [
                    {"message": {"role": "assistant", "content": "提炼结果：用户偏好 TOML"}}
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let out = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete("你是记忆提炼器", "请提炼这条会话", 128)
            .await
            .unwrap();
        assert_eq!(out, "提炼结果：用户偏好 TOML");
    }

    #[tokio::test]
    async fn embed_locks_input_order_and_preserves_output_order() {
        let server = MockServer::start().await;
        // 线上故意把 data 数组反序返回：保序应按 index 归位，不信任数组顺序
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .and(body_json(json!({
                "model": "test-embed-model",
                "input": ["甲文本", "乙文本"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {"index": 1, "embedding": [0.9, 0.8]},
                    {"index": 0, "embedding": [0.1, 0.2]},
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let out = EmbedClient::new(&embed_cfg(&server.uri()))
            .unwrap()
            .embed(&["甲文本", "乙文本"])
            .await
            .unwrap();
        assert_eq!(out, vec![vec![0.1, 0.2], vec![0.9, 0.8]]);
    }

    #[tokio::test]
    async fn chat_4xx_error_carries_status_and_truncated_body() {
        let server = MockServer::start().await;
        let long_body = "x".repeat(300);
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(429).set_body_string(long_body))
            .mount(&server)
            .await;

        let err = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete("s", "u", 8)
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("429"), "应含状态码：{msg}");
        assert!(msg.contains(&"x".repeat(200)), "应含体前 200 字符：{msg}");
        assert!(
            !msg.contains(&"x".repeat(201)),
            "体应截断到 200 字符：{msg}"
        );
    }

    #[tokio::test]
    async fn embed_4xx_error_carries_status_and_body() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(400).set_body_string(r#"{"error":"empty input"}"#))
            .mount(&server)
            .await;

        let err = EmbedClient::new(&embed_cfg(&server.uri()))
            .unwrap()
            .embed(&["文本"])
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("400"), "应含状态码：{msg}");
        assert!(msg.contains("empty input"), "应含错误体：{msg}");
    }

    #[tokio::test]
    async fn embed_rejects_duplicate_and_out_of_range_indices() {
        // T3-M1 递延：index 唯一性/范围校验——重复 index 数量恰好对上也会
        // 错位归位（两个 index=0 顶掉真正的 index=1），越界同理，均须拒绝
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {"index": 0, "embedding": [0.1, 0.2]},
                    {"index": 0, "embedding": [0.9, 0.8]},
                ]
            })))
            .mount(&server)
            .await;
        let err = EmbedClient::new(&embed_cfg(&server.uri()))
            .unwrap()
            .embed(&["甲文本", "乙文本"])
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("duplicate or out-of-range embedding indices"),
            "重复 index 应显式拒绝：{err:#}"
        );

        // 越界 index：2 输入却回 index=5
        let server2 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {"index": 0, "embedding": [0.1]},
                    {"index": 5, "embedding": [0.9]},
                ]
            })))
            .mount(&server2)
            .await;
        assert!(
            EmbedClient::new(&embed_cfg(&server2.uri()))
                .unwrap()
                .embed(&["甲文本", "乙文本"])
                .await
                .is_err(),
            "越界 index 必须拒绝"
        );

        // count mismatch 分支（T3-M2 递延补测）：2 输入只回 1 条
        let server3 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.1]}]})),
            )
            .mount(&server3)
            .await;
        let err = EmbedClient::new(&embed_cfg(&server3.uri()))
            .unwrap()
            .embed(&["甲文本", "乙文本"])
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("returned 1 embeddings for 2 inputs"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn chat_empty_choices_is_explicit_error() {
        // T3-M2 递延：服务端 200 但 choices 为空数组 → 显式报错
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"choices": []})))
            .mount(&server)
            .await;
        let err = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete("s", "u", 8)
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("empty choices"), "应显式说明空 choices：{msg}");
    }

    #[tokio::test]
    async fn chat_times_out_via_test_hook() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
            .mount(&server)
            .await;

        let err = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .with_timeout_secs(1)
            .unwrap()
            .complete("s", "u", 8)
            .await
            .unwrap_err();
        assert!(
            err.chain().any(|c| c
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)),
            "应为超时错误：{err:#}"
        );
    }

    #[tokio::test]
    async fn embed_times_out_via_test_hook() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
            .mount(&server)
            .await;

        let err = EmbedClient::new(&embed_cfg(&server.uri()))
            .unwrap()
            .with_timeout_secs(1)
            .unwrap()
            .embed(&["文本"])
            .await
            .unwrap_err();
        assert!(
            err.chain().any(|c| c
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)),
            "应为超时错误：{err:#}"
        );
    }
}
