//! OpenAI 兼容 chat 客户端（非流式）与 usage 携带形态。

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::config::ChatCfg;
use crate::{endpoint, err_detail, http_with_timeout, resolve_timeout_secs};

/// OpenAI 兼容 chat 客户端（非流式）。`Clone` 供门面快照（查询改写器
/// 注入槽：RwLock 读锁内克隆后立即放锁，避免跨 await 持锁——同
/// [`crate::embed::EmbedClient`] 口径；reqwest::Client 内部是 Arc，克隆廉价）。
#[derive(Clone)]
pub struct ChatClient {
    http: reqwest::Client,
    /// 现行总超时秒数（构造时由配置键落定，`with_timeout_secs` 覆盖）：
    /// `with_no_proxy` 重建客户端时沿用，不重置回缺省。
    timeout_secs: u64,
    cfg: ChatCfg,
}

/// complete 的 usage 携带形态——eval token 计量用。既有
/// [`ChatClient::complete`] 零改动；usage 字段缺失/缺键容错为 0
/// （非 OpenAI 兼容端不炸——数字缺失而非行为缺失）。
#[derive(Debug, Clone, PartialEq)]
pub struct ChatCompletion {
    pub content: String,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

/// 进程内 LLM 用量总账：进程生命周期累计、重启清零——与 metrics 全局
/// recorder 同哲学（不落 events/DB；消费面 = `/api/stats` 的 `llm_usage`
/// additive 段）。[`ChatClient::complete_with_usage`] 是唯一写点：Ok 即计
/// （usage 缺失端按 0 值 tokens 计——调用事实本身计量）。
pub struct LlmMeter {
    calls: AtomicU64,
    prompt_tokens: AtomicU64,
    completion_tokens: AtomicU64,
}

impl LlmMeter {
    fn global() -> &'static Self {
        static GLOBAL: OnceLock<LlmMeter> = OnceLock::new();
        GLOBAL.get_or_init(|| Self {
            calls: AtomicU64::new(0),
            prompt_tokens: AtomicU64::new(0),
            completion_tokens: AtomicU64::new(0),
        })
    }

    fn record(&self, prompt_tokens: u64, completion_tokens: u64) {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.prompt_tokens
            .fetch_add(prompt_tokens, Ordering::Relaxed);
        self.completion_tokens
            .fetch_add(completion_tokens, Ordering::Relaxed);
    }

    /// 读侧快照：`(calls, prompt_tokens, completion_tokens)`。
    pub fn snapshot() -> (u64, u64, u64) {
        let m = Self::global();
        (
            m.calls.load(Ordering::Relaxed),
            m.prompt_tokens.load(Ordering::Relaxed),
            m.completion_tokens.load(Ordering::Relaxed),
        )
    }
}

impl ChatClient {
    pub fn new(cfg: &ChatCfg) -> Result<Self> {
        reqwest::Url::parse(&cfg.base_url)
            .with_context(|| format!("invalid llm.chat base_url {}", cfg.base_url))?;
        let timeout_secs = resolve_timeout_secs(cfg.timeout_secs)?;
        Ok(Self {
            http: http_with_timeout(timeout_secs)?,
            timeout_secs,
            cfg: cfg.clone(),
        })
    }

    /// 覆盖默认 60s 总超时：测试钩子，也供生产调用方收紧预算（查询
    /// 改写在交互检索关键路径，serve 接线收紧为 10s）；缺省值不受影响。
    pub fn with_timeout_secs(self, secs: u64) -> Result<Self> {
        Ok(Self {
            http: http_with_timeout(secs)?,
            timeout_secs: secs,
            cfg: self.cfg,
        })
    }

    /// 本客户端禁用一切代理（测试钩子；生产默认不受影响）。模拟"连接被拒"
    /// 的整轮不可达测试需要直连：带系统代理的环境（如 clash）会把目标
    /// 端口不可达改写成 HTTP 502，混淆失败分类。沿用现行超时（配置键或
    /// [`Self::with_timeout_secs`] 给的）。
    pub fn with_no_proxy(self) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(self.timeout_secs))
            .no_proxy()
            .build()
            .context("build reqwest client (no_proxy)")?;
        Ok(Self {
            http,
            timeout_secs: self.timeout_secs,
            cfg: self.cfg,
        })
    }

    /// POST `{base_url}/chat/completions`：
    /// body `{model, messages:[{role:"system"},{role:"user"}], max_tokens,
    /// temperature:0.2}`，取 `choices[0].message.content`。配置了
    /// `enable_thinking` 时追加 `chat_template_kwargs.enable_thinking`
    /// （缺省不发送该键——请求体零漂移）。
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
        // content 可缺失/为 null：thinking 模型把正文放进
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
        // 空 choices 显式报错：服务端 200 但零选择是畸形响应
        let Some(first) = parsed.choices.into_iter().next() else {
            bail!("{url} response has empty choices array");
        };
        match first.message.content {
            Some(c) if !c.is_empty() => Ok(c),
            _ => bail!(
                "{url} response has empty content — thinking 模型需配 \
                 enable_thinking = false（该客户端所在的配置段）或调大输出上限，否则正文留在 \
                 reasoning_content 而非 content"
            ),
        }
    }

    /// complete 同请求形态，响应连 usage 一起返回（公共基准 token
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
            // usage 可缺失：非 OpenAI 兼容端可能不回该字段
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
        // content 可缺失/为 null：thinking 模型把正文放进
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
        // 空 choices 显式报错：服务端 200 但零选择是畸形响应
        let Some(first) = parsed.choices.into_iter().next() else {
            bail!("{url} response has empty choices array");
        };
        let content = match first.message.content {
            Some(c) if !c.is_empty() => c,
            _ => bail!(
                "{url} response has empty content — thinking 模型需配 \
                 enable_thinking = false（该客户端所在的配置段）或调大输出上限，否则正文留在 \
                 reasoning_content 而非 content"
            ),
        };
        LlmMeter::global().record(prompt_tokens, completion_tokens);
        Ok(ChatCompletion {
            content,
            prompt_tokens,
            completion_tokens,
        })
    }

    /// 多模态变体：user 消息 content 为 OpenAI 多模态数组——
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
            timeout_secs: None,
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
    async fn chat_empty_choices_is_explicit_error() {
        // 服务端 200 但 choices 为空数组 → 显式报错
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
        // 零漂移锁：cfg 无 enable_thinking（缺省 None）→ 请求体逐字节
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
        // enable_thinking = Some(false) → 请求体追加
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
        // content 为 null/空（thinking 模型把正文放进 reasoning_content）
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
        // 断言 1：响应含 usage{prompt_tokens, completion_tokens} →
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
        // 断言 2：响应无 usage 字段 → 两值缺省 0（容错不炸——非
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
        // 断言 3：usage 缺单侧键（只有 prompt_tokens）→ 缺侧 0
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
    async fn llm_meter_accumulates_usage_across_calls() {
        // LlmMeter 进程级总账：非降断言（全局单例，并发的
        // complete_with_usage 测试同写一本账——delta 精确值不稳定，但
        // 各测试只增不减，本测试的两轮至少贡献 calls+1、prompt+42、
        // completion+17）。
        let (c0, p0, k0) = LlmMeter::snapshot();

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "带用量"}}],
                "usage": {"prompt_tokens": 42, "completion_tokens": 17}
            })))
            .mount(&server)
            .await;
        let server_no_usage = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{"message": {"role": "assistant", "content": "无用量"}}]
            })))
            .mount(&server_no_usage)
            .await;
        let client = ChatClient::new(&chat_cfg(&server.uri())).unwrap();
        client.complete_with_usage("s", "u", 8).await.unwrap();
        let client2 = ChatClient::new(&chat_cfg(&server_no_usage.uri())).unwrap();
        client2.complete_with_usage("s", "u", 8).await.unwrap();

        let (c1, p1, k1) = LlmMeter::snapshot();
        assert!(c1 > c0, "calls 至少 +2（本测试两轮）：{c0} → {c1}");
        assert!(p1 >= p0 + 42, "prompt_tokens 至少 +42：{p0} → {p1}");
        assert!(k1 >= k0 + 17, "completion_tokens 至少 +17：{k0} → {k1}");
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

    /// complete_image 请求形状锁——user 消息 content 为多模态数组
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

    /// complete_image 的 content 数组 text 元素键名用 "text" 而非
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

    /// 配置键 timeout_secs 直达客户端：Some(1) + 3 秒延时的端点 →
    /// 请求以超时错返回（不走 with_timeout_secs）。
    #[tokio::test]
    async fn chat_timeout_secs_config_reaches_the_client() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
            .mount(&server)
            .await;

        let mut cfg = chat_cfg(&server.uri());
        cfg.timeout_secs = Some(1);
        let res = tokio::time::timeout(
            Duration::from_secs(20),
            ChatClient::new(&cfg).unwrap().complete("s", "u", 8),
        )
        .await
        .expect("20 秒内必须返回，不能挂死");
        let err = match res {
            Err(e) => e,
            Ok(out) => panic!("配置 1 秒超时应失败，却成功了：{out:?}"),
        };
        assert!(
            err.chain().any(|c| c
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)),
            "应为超时错误：{err:#}"
        );
    }

    /// with_no_proxy 沿用现行超时：配置 Some(1) + 3 秒延时端点，重建
    /// 客户端后仍是超时错（不重置回默认 60）。
    #[tokio::test]
    async fn chat_no_proxy_keeps_the_configured_timeout() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
            .mount(&server)
            .await;

        let mut cfg = chat_cfg(&server.uri());
        cfg.timeout_secs = Some(1);
        let res = tokio::time::timeout(
            Duration::from_secs(20),
            ChatClient::new(&cfg)
                .unwrap()
                .with_no_proxy()
                .unwrap()
                .complete("s", "u", 8),
        )
        .await
        .expect("20 秒内必须返回，不能挂死");
        let err = match res {
            Err(e) => e,
            Ok(out) => panic!("重建后仍应超时，却成功了：{out:?}"),
        };
        assert!(
            err.chain().any(|c| c
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)),
            "应为超时错误：{err:#}"
        );
    }

    /// Some(0) 在构造点拒绝：错误链含 timeout_secs must be >= 1。
    #[test]
    fn chat_client_rejects_zero_timeout_secs() {
        let mut cfg = chat_cfg("http://127.0.0.1:9");
        cfg.timeout_secs = Some(0);
        let Err(err) = ChatClient::new(&cfg) else {
            panic!("Some(0) 的构造应 Err");
        };
        assert!(
            format!("{err:#}").contains("timeout_secs must be >= 1"),
            "错误链应含 timeout_secs must be >= 1：{err:#}"
        );
    }

    /// timeout_secs 是可选键：缺键 / null → None，数字 → Some；
    /// None 序列化省略该键（toml 不支持 null，roundtrip 无损）。
    #[test]
    fn chat_cfg_timeout_secs_is_optional_and_omitted_when_unset() {
        let cfg: ChatCfg =
            serde_json::from_value(json!({"base_url": "http://x", "model": "m"})).unwrap();
        assert_eq!(cfg.timeout_secs, None, "键不在应解出 None");
        let ser = serde_json::to_value(&cfg).unwrap();
        assert!(
            ser.get("timeout_secs").is_none(),
            "None 序列化应省略该键：{ser}"
        );
        let cfg: ChatCfg = serde_json::from_value(
            json!({"base_url": "http://x", "model": "m", "timeout_secs": null}),
        )
        .unwrap();
        assert_eq!(cfg.timeout_secs, None, "null 应解出 None");
        let cfg: ChatCfg = serde_json::from_value(
            json!({"base_url": "http://x", "model": "m", "timeout_secs": 300}),
        )
        .unwrap();
        assert_eq!(cfg.timeout_secs, Some(300), "数字应解出 Some");
    }
}
