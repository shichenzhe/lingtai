//! OpenAI 兼容 embedding 客户端（文档面 + 查询面前缀面）。

use anyhow::{Context, Result, bail};
use sha2::Digest as _;

use crate::HttpStatusError;
use crate::config::EmbedCfg;
use crate::{endpoint, err_detail, http_with_timeout, resolve_timeout_secs};

/// 嵌入模型指纹的可读部分至多这么多个字符：存进向量内容哈希里的东西要有界，
/// 超出的截掉、以整串 sha256 的前 8 位保住可区分。
const FINGERPRINT_MAX_CHARS: usize = 200;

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
            http: http_with_timeout(resolve_timeout_secs(cfg.timeout_secs)?)?,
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

    /// 嵌入模型指纹 = `{base_url 去尾 /}|{model}`，确定、可读、长度有界（超过
    /// [`FINGERPRINT_MAX_CHARS`] 个字符时截到该长度并接 `#` + 整串 sha256 的前 8 位 hex）。
    /// `dims` 不进指纹：库内向量维度在开库时定死，同一地址同一模型的输出只可能是一种维度
    /// （不一样就被维度守卫拒），而配置文件没配 `dims` 与设置页保存后强制成的 `Some(库维度)`
    /// 不该被当成换了模型；`query_prefix` 只在查询侧、`api_key` / `timeout_secs` 不改变向量。
    pub fn fingerprint(&self) -> String {
        let raw = format!(
            "{}|{}",
            self.cfg.base_url.trim_end_matches('/'),
            self.cfg.model
        );
        let head = crate::truncate_chars(&raw, FINGERPRINT_MAX_CHARS);
        if head.len() == raw.len() {
            return raw;
        }
        let digest = sha2::Sha256::digest(raw.as_bytes());
        let suffix: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
        format!("{head}#{suffix}")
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
            return Err(HttpStatusError {
                what: "embeddings failed",
                status,
                body,
            }
            .into());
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
        // index 唯一性/范围校验：按 index 归位的前提是 index 与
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

    /// 查询面嵌入：配置了 `query_prefix` 时每条独立拼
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn embed_cfg(base: &str) -> EmbedCfg {
        EmbedCfg {
            base_url: base.to_string(),
            model: "test-embed-model".to_string(),
            api_key: None,
            dims: None,
            query_prefix: None,
            timeout_secs: None,
        }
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

    /// query_prefix 只作用于查询面——embed_queries 拼前缀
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

    /// prefix 缺省 None 时 embed_queries 与 embed 逐字节同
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

    /// 非 2xx 的错误是类型化的 [`HttpStatusError`]：`{}` 文案与取代前那句
    /// `bail!("embeddings failed: {status}: body {body}")` 逐字相同，调用方能在 anyhow
    /// 链上 `downcast_ref` 取回状态码（回填据此区分「这份输入被拒」与端点失败）。
    /// 桩答 400 与 500 各一条。
    #[tokio::test]
    async fn embed_non_2xx_is_a_typed_status_error_with_the_same_text() {
        use crate::HttpStatusError;
        for (code, body) in [(400u16, r#"{"error":"empty input"}"#), (500, "boom")] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/embeddings"))
                .respond_with(ResponseTemplate::new(code).set_body_string(body))
                .mount(&server)
                .await;
            let err = EmbedClient::new(&embed_cfg(&server.uri()))
                .unwrap()
                .embed(&["文本"])
                .await
                .unwrap_err();
            let status = reqwest::StatusCode::from_u16(code).unwrap();
            assert_eq!(
                err.to_string(),
                format!("embeddings failed: {status}: body {body}"),
                "{code}：文案逐字不变"
            );
            let typed = err
                .downcast_ref::<HttpStatusError>()
                .unwrap_or_else(|| panic!("{code}：应能 downcast 回 HttpStatusError：{err:#}"));
            assert_eq!(typed.status.as_u16(), code, "{code}");
            assert_eq!(
                (typed.what, typed.body.as_str()),
                ("embeddings failed", body),
                "{code}"
            );
        }
    }

    #[tokio::test]
    async fn embed_rejects_duplicate_and_out_of_range_indices() {
        // index 唯一性/范围校验——重复 index 数量恰好对上也会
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

        // count mismatch 分支：2 输入只回 1 条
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

    /// 配置键 timeout_secs 直达客户端：Some(1) + 3 秒延时的端点 →
    /// 请求以超时错返回（不走 with_timeout_secs）。
    #[tokio::test]
    async fn embed_timeout_secs_config_reaches_the_client() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
            .mount(&server)
            .await;

        let mut cfg = embed_cfg(&server.uri());
        cfg.timeout_secs = Some(1);
        let res = tokio::time::timeout(
            Duration::from_secs(20),
            EmbedClient::new(&cfg).unwrap().embed(&["文本"]),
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

    /// Some(0) 在构造点拒绝：错误链含 timeout_secs must be >= 1。
    #[test]
    fn embed_client_rejects_zero_timeout_secs() {
        let mut cfg = embed_cfg("http://127.0.0.1:9");
        cfg.timeout_secs = Some(0);
        let Err(err) = EmbedClient::new(&cfg) else {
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
    fn embed_cfg_timeout_secs_is_optional_and_omitted_when_unset() {
        let cfg: EmbedCfg =
            serde_json::from_value(json!({"base_url": "http://x", "model": "m"})).unwrap();
        assert_eq!(cfg.timeout_secs, None, "键不在应解出 None");
        let ser = serde_json::to_value(&cfg).unwrap();
        assert!(
            ser.get("timeout_secs").is_none(),
            "None 序列化应省略该键：{ser}"
        );
        let cfg: EmbedCfg = serde_json::from_value(
            json!({"base_url": "http://x", "model": "m", "timeout_secs": null}),
        )
        .unwrap();
        assert_eq!(cfg.timeout_secs, None, "null 应解出 None");
        let cfg: EmbedCfg = serde_json::from_value(
            json!({"base_url": "http://x", "model": "m", "timeout_secs": 300}),
        )
        .unwrap();
        assert_eq!(cfg.timeout_secs, Some(300), "数字应解出 Some");
    }

    /// 指纹由 base_url（去尾 `/`）与 model 决定：同配置同指纹；改模型 / 地址即不同；尾斜杠
    /// 不影响；`dims`（未配 / 1024 / 768）、`query_prefix`（只作用于查询侧）、`api_key`、
    /// `timeout_secs` 都不进指纹——设置页保存前后 `dims` 的形态翻转不该被当成换了模型。
    /// 形态 `{base_url}|{model}`。
    #[test]
    fn fingerprint_follows_url_and_model_only() {
        let base = embed_cfg("http://127.0.0.1:11434/v1");
        let fp = EmbedClient::new(&base).unwrap().fingerprint();
        assert_eq!(fp, "http://127.0.0.1:11434/v1|test-embed-model");
        assert_eq!(
            EmbedClient::new(&base).unwrap().fingerprint(),
            fp,
            "同配置同指纹"
        );
        fn with(f: impl FnOnce(&mut EmbedCfg)) -> String {
            let mut cfg = embed_cfg("http://127.0.0.1:11434/v1");
            f(&mut cfg);
            EmbedClient::new(&cfg).unwrap().fingerprint()
        }
        assert_eq!(with(|c| c.base_url.push('/')), fp, "尾斜杠不影响");
        assert_eq!(
            with(|c| c.base_url.push_str("//")),
            fp,
            "多个尾斜杠也不影响"
        );
        for dims in [None, Some(1024), Some(768)] {
            assert_eq!(with(|c| c.dims = dims), fp, "dims = {dims:?} 不进指纹");
        }
        assert_eq!(
            with(|c| c.query_prefix = Some("Instruct: x\nQuery: ".into())),
            fp,
            "query_prefix 只在查询侧"
        );
        assert_eq!(
            with(|c| c.api_key = Some("sk-xxx".into())),
            fp,
            "api_key 不进指纹"
        );
        assert_eq!(with(|c| c.timeout_secs = Some(5)), fp, "timeout 不进指纹");
        assert_ne!(with(|c| c.model.push_str("-v2")), fp, "改模型即不同");
        assert_ne!(
            with(|c| c.base_url = "http://127.0.0.1:11435/v1".into()),
            fp,
            "改地址即不同"
        );
    }

    /// 指纹长度有界：超过 200 个字符时截到 200 个字符（按字符边界）并接 `#` + 整串 sha256
    /// 的前 8 位 hex（定值由 python hashlib 独立算出）；前 200 个字符相同、之后不同的两串
    /// 仍可区分；多字节字符按字符边界截（按字节切会在边界上 panic）；不超长时就是原文、没有 `#`。
    #[test]
    fn fingerprint_is_bounded_and_keeps_long_ones_apart() {
        let long_base = format!("http://127.0.0.1:11434/{}", "a".repeat(300));
        let fp = EmbedClient::new(&embed_cfg(&long_base))
            .unwrap()
            .fingerprint();
        let (head, tail) = fp.split_once('#').expect("超长指纹带 # 后缀");
        assert_eq!(head.chars().count(), FINGERPRINT_MAX_CHARS);
        assert!(head.starts_with("http://127.0.0.1:11434/aaaa"));
        assert_eq!(tail, "edc43bdb", "整串 sha256 的前 8 位 hex");
        assert!(fp.chars().count() <= FINGERPRINT_MAX_CHARS + 9, "{fp}");

        // 前 200 个字符相同、之后不同 → 后缀不同
        let mut other = long_base.clone();
        other.push('b');
        let fp2 = EmbedClient::new(&embed_cfg(&other)).unwrap().fingerprint();
        let (head2, tail2) = fp2.split_once('#').unwrap();
        assert_eq!(head2, head, "前 200 个字符相同");
        assert_ne!(tail2, tail, "整串的 sha256 保住可区分");

        // 多字节：截在字符边界上
        let wide = format!("http://x/{}", "é".repeat(200));
        let fp3 = EmbedClient::new(&embed_cfg(&wide)).unwrap().fingerprint();
        let (head3, _) = fp3.split_once('#').unwrap();
        assert_eq!(head3.chars().count(), FINGERPRINT_MAX_CHARS);

        // 不超长：原文、没有 #
        let plain = embed_cfg("http://127.0.0.1:11434/v1");
        let fp4 = EmbedClient::new(&plain).unwrap().fingerprint();
        assert!(!fp4.contains('#'), "{fp4}");
        assert!(fp4.chars().count() <= FINGERPRINT_MAX_CHARS);
    }
}
