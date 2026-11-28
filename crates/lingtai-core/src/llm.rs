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
/// M82 T5 起补 `Serialize`：CLI `[llm.vision]`（Settings）内嵌本结构落盘
/// 需要；两 Option 键 `skip_serializing_if`（toml 不支持 None 值，缺键
/// 序列化省略——deserialize 侧 `default` 兜底，roundtrip 无损）。
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Default, PartialEq)]
pub struct ChatCfg {
    pub base_url: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// 思考模式开关透传（M28）：`Some(t)` 时请求体追加
    /// `"chat_template_kwargs": {"enable_thinking": t}`；缺省 None →
    /// 请求体逐字节不含该键（未配键的既有部署零漂移）。omlx 网关的
    /// Qwen3 系思考模型需 `enable_thinking = false` 关闭思考模式。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_thinking: Option<bool>,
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
    /// 查询面前缀（M67，R-M67-1）：instruction-aware 嵌入模型（如
    /// Qwen3-Embedding）的 query 侧指令前缀——只作用于检索/查询嵌入
    /// （[`EmbedClient::embed_queries`]），文档面 [`EmbedClient::embed`]
    /// 恒裸文本（官方口径：passage 侧不加）。缺省 None = 两面同裸文本
    /// （零漂移）。例：`"Instruct: 检索相关记忆\nQuery: "`。
    #[serde(default)]
    pub query_prefix: Option<String>,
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

/// （M58）complete 的 usage 携带形态——eval token 计量用。既有
/// [`ChatClient::complete`] 零改动；usage 字段缺失/缺键容错为 0
/// （非 OpenAI 兼容端不炸——数字缺失而非行为缺失）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChatCompletion {
    pub content: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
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
    /// temperature:0.2}`，取 `choices[0].message.content`。配置了
    /// `enable_thinking` 时追加 `chat_template_kwargs.enable_thinking`
    /// （M28；缺省不发送该键——请求体零漂移）。
    pub async fn complete(&self, system: &str, user: &str, max_tokens: u32) -> Result<String> {
        let url = endpoint(&self.cfg.base_url, "chat/completions");
        let mut body = serde_json::json!({
            "model": self.cfg.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "max_tokens": max_tokens,
            "temperature": 0.2,
        });
        if let Some(t) = self.cfg.enable_thinking {
            body.as_object_mut().expect("json! object literal").insert(
                "chat_template_kwargs".into(),
                serde_json::json!({"enable_thinking": t}),
            );
        }
        let mut req = self.http.post(&url).json(&body);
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
        // content 可缺失/为 null（M28）：thinking 模型把正文放进
        // reasoning_content 而 content 留空——decode 不再炸在 String 上，
        // 改为显式 bail 带配置指引
        #[derive(serde::Deserialize)]
        struct Msg {
            content: Option<String>,
        }
        let parsed: ChatResp = resp
            .json()
            .await
            .with_context(|| format!("decode {url} response"))?;
        // 空 choices 显式报错（T3-M2）：服务端 200 但零选择是畸形响应
        let Some(first) = parsed.choices.into_iter().next() else {
            bail!("{url} response has empty choices array");
        };
        match first.message.content {
            Some(c) if !c.is_empty() => Ok(c),
            _ => bail!(
                "{url} response has empty content — thinking 模型需配 \
                 enable_thinking = false（[llm.chat]），否则正文留在 \
                 reasoning_content 而非 content"
            ),
        }
    }

    /// complete 同请求形态，响应连 usage 一起返回（M58：公共基准 token
    /// 计量——对齐 Mem0 memory-benchmarks 的 answerer 生成 token 口径）。
    pub async fn complete_with_usage(
        &self,
        system: &str,
        user: &str,
        max_tokens: u32,
    ) -> Result<ChatCompletion> {
        // 请求体与 complete 逐字同款（复制其构造——抽公共函数会动既有
        // complete 的形状，v1 不动）；响应 JSON 解析处改为同时抽
        // usage.prompt_tokens / usage.completion_tokens（get 链路缺省 0）。
        let url = endpoint(&self.cfg.base_url, "chat/completions");
        let mut body = serde_json::json!({
            "model": self.cfg.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "max_tokens": max_tokens,
            "temperature": 0.2,
        });
        if let Some(t) = self.cfg.enable_thinking {
            body.as_object_mut().expect("json! object literal").insert(
                "chat_template_kwargs".into(),
                serde_json::json!({"enable_thinking": t}),
            );
        }
        let mut req = self.http.post(&url).json(&body);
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
            // usage 可缺失（M58）：非 OpenAI 兼容端可能不回该字段
            usage: Option<Usage>,
        }
        // 单侧键可缺失/为 null → None → 0（数字缺失而非行为缺失）
        #[derive(serde::Deserialize)]
        struct Usage {
            prompt_tokens: Option<u64>,
            completion_tokens: Option<u64>,
        }
        #[derive(serde::Deserialize)]
        struct Choice {
            message: Msg,
        }
        // content 可缺失/为 null（M28）：thinking 模型把正文放进
        // reasoning_content 而 content 留空——decode 不再炸在 String 上，
        // 改为显式 bail 带配置指引
        #[derive(serde::Deserialize)]
        struct Msg {
            content: Option<String>,
        }
        let parsed: ChatResp = resp
            .json()
            .await
            .with_context(|| format!("decode {url} response"))?;
        let (prompt_tokens, completion_tokens) = parsed
            .usage
            .map(|u| {
                (
                    u.prompt_tokens.unwrap_or(0),
                    u.completion_tokens.unwrap_or(0),
                )
            })
            .unwrap_or((0, 0));
        // 空 choices 显式报错（T3-M2）：服务端 200 但零选择是畸形响应
        let Some(first) = parsed.choices.into_iter().next() else {
            bail!("{url} response has empty choices array");
        };
        let content = match first.message.content {
            Some(c) if !c.is_empty() => c,
            _ => bail!(
                "{url} response has empty content — thinking 模型需配 \
                 enable_thinking = false（[llm.chat]），否则正文留在 \
                 reasoning_content 而非 content"
            ),
        };
        Ok(ChatCompletion {
            content,
            prompt_tokens,
            completion_tokens,
        })
    }

    /// （M82）多模态变体：user 消息 content 为 OpenAI 多模态数组——
    /// `[{type:"text",text},{type:"image_url",image_url:{url:"data:<mime>;base64,<b64>"}}]`；
    /// system 仍为字符串。请求体其余（model/max_tokens/temperature/
    /// enable_thinking/api_key）与 [`Self::complete`] 逐字同款。空 content
    /// 判定同 complete（thinking 模型指引文案）。
    pub async fn complete_image(
        &self,
        system: &str,
        user: &str,
        image_b64: &str,
        mime: &str,
        max_tokens: u32,
    ) -> Result<String> {
        let url = endpoint(&self.cfg.base_url, "chat/completions");
        let mut body = serde_json::json!({
            "model": self.cfg.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": [
                    {"type": "text", "text": user},
                    {"type": "image_url", "image_url": {
                        "url": format!("data:{mime};base64,{image_b64}")
                    }},
                ]},
            ],
            "max_tokens": max_tokens,
            "temperature": 0.2,
        });
        if let Some(t) = self.cfg.enable_thinking {
            body.as_object_mut().expect("json! object literal").insert(
                "chat_template_kwargs".into(),
                serde_json::json!({"enable_thinking": t}),
            );
        }
        let mut req = self.http.post(&url).json(&body);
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
            content: Option<String>,
        }
        let parsed: ChatResp = resp
            .json()
            .await
            .with_context(|| format!("decode {url} response"))?;
        let Some(first) = parsed.choices.into_iter().next() else {
            bail!("{url} response has empty choices array");
        };
        match first.message.content {
            Some(c) if !c.is_empty() => Ok(c),
            _ => bail!(
                "{url} response has empty content — thinking 模型需配 \
                 enable_thinking = false（[llm.vision]），否则正文留在 \
                 reasoning_content 而非 content"
            ),
        }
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

    /// 查询面嵌入（M67，R-M67-1）：配置了 `query_prefix` 时每条独立拼
    /// 前缀后走 [`Self::embed`]（instruction-aware 模型的 query 侧指令
    /// 口径）；缺省 None 直通（与文档面同请求，零漂移——wire 断言锁）。
    /// 文档面（播种/backfill）不走本方法——前缀只在查询侧。
    pub async fn embed_queries(&self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        match &self.cfg.query_prefix {
            None => self.embed(texts).await,
            Some(prefix) => {
                let prefixed: Vec<String> = texts.iter().map(|t| format!("{prefix}{t}")).collect();
                let refs: Vec<&str> = prefixed.iter().map(|s| s.as_str()).collect();
                self.embed(&refs).await
            }
        }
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
            enable_thinking: None,
        }
    }

    fn embed_cfg(base: &str) -> EmbedCfg {
        EmbedCfg {
            base_url: base.to_string(),
            model: "test-embed-model".to_string(),
            api_key: None,
            dims: None,
            query_prefix: None,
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

    /// M67 R-M67-1：query_prefix 只作用于查询面——embed_queries 拼前缀
    /// （每条独立拼），文档面 embed 裸文本不受配置影响（Qwen3-Embedding
    /// 官方口径：Instruct/Query 前缀在 query 侧，passage 侧不加）。
    #[tokio::test]
    async fn embed_queries_prepends_prefix_per_text() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .and(body_json(json!({
                "model": "test-embed-model",
                "input": ["Instruct: 检索相关记忆\nQuery: 甲查询", "Instruct: 检索相关记忆\nQuery: 乙查询"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {"index": 0, "embedding": [0.1, 0.2]},
                    {"index": 1, "embedding": [0.9, 0.8]},
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let mut cfg = embed_cfg(&server.uri());
        cfg.query_prefix = Some("Instruct: 检索相关记忆\nQuery: ".into());
        let out = EmbedClient::new(&cfg)
            .unwrap()
            .embed_queries(&["甲查询", "乙查询"])
            .await
            .unwrap();
        assert_eq!(out, vec![vec![0.1, 0.2], vec![0.9, 0.8]]);
    }

    /// M67 R-M67-2：prefix 缺省 None 时 embed_queries 与 embed 逐字节同
    /// 请求（零漂移）——旧行为 wire 断言锁。
    #[tokio::test]
    async fn embed_queries_without_prefix_is_passthrough() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .and(body_json(json!({
                "model": "test-embed-model",
                "input": ["裸查询"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [0.5]}],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let out = EmbedClient::new(&embed_cfg(&server.uri()))
            .unwrap()
            .embed_queries(&["裸查询"])
            .await
            .unwrap();
        assert_eq!(out, vec![vec![0.5]]);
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
    async fn chat_enable_thinking_none_omits_field() {
        // M28 零漂移锁：cfg 无 enable_thinking（缺省 None）→ 请求体逐字节
        // 不含 chat_template_kwargs——未配键的既有部署请求形状不变
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "ok"}}]
            })))
            .expect(1)
            .mount(&server)
            .await;

        ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete("s", "u", 8)
            .await
            .unwrap();
        let reqs = server.received_requests().await.expect("captured requests");
        let raw = String::from_utf8(reqs[0].body.clone()).unwrap();
        assert!(
            !raw.contains("chat_template_kwargs"),
            "缺省 None 不应发送 chat_template_kwargs：{raw}"
        );
    }

    #[tokio::test]
    async fn chat_enable_thinking_false_injects() {
        // M28：enable_thinking = Some(false) → 请求体追加
        // chat_template_kwargs.enable_thinking = false（omlx Qwen3 关思考）
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "ok"}}]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let mut cfg = chat_cfg(&server.uri());
        cfg.enable_thinking = Some(false);
        ChatClient::new(&cfg)
            .unwrap()
            .complete("s", "u", 8)
            .await
            .unwrap();

        let reqs = server.received_requests().await.expect("captured requests");
        let body: serde_json::Value = reqs[0].body_json().expect("json body");
        assert_eq!(
            body["chat_template_kwargs"]["enable_thinking"],
            json!(false),
            "应透传 enable_thinking=false：{body}"
        );
    }

    #[tokio::test]
    async fn chat_empty_content_bails_with_hint() {
        // M28：content 为 null/空（thinking 模型把正文放进 reasoning_content）
        // → 显式 bail 且文案带 enable_thinking = false 配置指引，不是 decode 报错
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": null}}]
            })))
            .mount(&server)
            .await;

        let err = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete("s", "u", 8)
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("enable_thinking"),
            "文案应含 enable_thinking 指引：{msg}"
        );

        // 空串同判（None/空 bail 同一文案）
        let server2 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": ""}}]
            })))
            .mount(&server2)
            .await;
        let err = ChatClient::new(&chat_cfg(&server2.uri()))
            .unwrap()
            .complete("s", "u", 8)
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("enable_thinking"),
            "空串同判：{err:#}"
        );
    }

    #[tokio::test]
    async fn chat_complete_with_usage_extracts_tokens_and_content() {
        // M58 断言 1：响应含 usage{prompt_tokens, completion_tokens} →
        // 两值正确抽取 + content 一致（total_tokens 等多余键不碍事）；
        // 请求体形状与 complete 逐字同款（body_json 锁定）
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(body_json(json!({
                "model": "test-chat-model",
                "messages": [
                    {"role": "system", "content": "你是基准答题器"},
                    {"role": "user", "content": "回答问题"},
                ],
                "max_tokens": 64,
                "temperature": 0.2,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [
                    {"message": {"role": "assistant", "content": "基准答案"}}
                ],
                "usage": {
                    "prompt_tokens": 42,
                    "completion_tokens": 17,
                    "total_tokens": 59,
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let out = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete_with_usage("你是基准答题器", "回答问题", 64)
            .await
            .unwrap();
        assert_eq!(
            out,
            ChatCompletion {
                content: "基准答案".to_string(),
                prompt_tokens: 42,
                completion_tokens: 17,
            }
        );
    }

    #[tokio::test]
    async fn chat_complete_with_usage_missing_usage_field_defaults_zero() {
        // M58 断言 2：响应无 usage 字段 → 两值缺省 0（容错不炸——非
        // OpenAI 兼容端是数字缺失而非行为缺失）
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "答案"}}]
            })))
            .mount(&server)
            .await;

        let out = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete_with_usage("s", "u", 8)
            .await
            .unwrap();
        assert_eq!(out.content, "答案");
        assert_eq!((out.prompt_tokens, out.completion_tokens), (0, 0));
    }

    #[tokio::test]
    async fn chat_complete_with_usage_partial_usage_keys_default_zero() {
        // M58 断言 3：usage 缺单侧键（只有 prompt_tokens）→ 缺侧 0
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "答案"}}],
                "usage": {"prompt_tokens": 9}
            })))
            .mount(&server)
            .await;

        let out = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete_with_usage("s", "u", 8)
            .await
            .unwrap();
        assert_eq!(out.prompt_tokens, 9);
        assert_eq!(out.completion_tokens, 0);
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

    /// M82：complete_image 请求形状锁——user 消息 content 为多模态数组
    /// （text + image_url data URL），system 仍字符串；enable_thinking 透传
    /// 与 complete 同款（此处锁不配态逐字节不含 chat_template_kwargs）。
    #[tokio::test]
    async fn complete_image_locks_multimodal_request_shape() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(body_json(json!({
                "model": "test-chat-model",
                "messages": [
                    {"role": "system", "content": "你是图片描述器"},
                    {"role": "user", "content": [
                        {"type": "text", "text": "描述这张图"},
                        {"type": "image_url", "image_url": {
                            "url": "data:image/png;base64,QUJD"
                        }},
                    ]},
                ],
                "max_tokens": 512,
                "temperature": 0.2,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "一张示意图"}}]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let out = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete_image("你是图片描述器", "描述这张图", "QUJD", "image/png", 512)
            .await
            .unwrap();
        assert_eq!(out, "一张示意图");
    }

    /// M82：complete_image 的 content 数组 text 元素键名用 "text" 而非
    /// "content"（OpenAI 多模态口径），4xx 错误同 complete 带状态码。
    #[tokio::test]
    async fn complete_image_4xx_carries_status() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(500).set_body_string(r#"{"error":"boom"}"#))
            .mount(&server)
            .await;
        let err = ChatClient::new(&chat_cfg(&server.uri()))
            .unwrap()
            .complete_image("s", "u", "QUJD", "image/png", 8)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("500"), "应含状态码：{err:#}");
    }
}
