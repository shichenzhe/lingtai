//! rerank 域：`[llm.reranker]` 配置、请求/响应形态枚举与 [`Reranker`]
//! HTTP 客户端（`POST {base_url}/rerank`，按形态分派）。

use anyhow::{Context, Result};

use crate::{endpoint, err_detail, http_with_timeout, resolve_timeout_secs};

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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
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
#[derive(serde::Deserialize, serde::Serialize, Clone, Debug, Default, PartialEq)]
#[serde(deny_unknown_fields)]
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
    /// 单次请求的总超时秒数（可选键）：缺省走 60；须 ≥ 1。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// reranker 客户端（双形态，见 [`RerankFormat`]）：`POST
/// {base_url}/rerank`，按配置形态分派请求/响应 serde 结构。
#[derive(Clone)]
pub struct Reranker {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
    format: RerankFormat,
    /// Cohere 形态请求的 model 透传（未配 = None → 请求省略 model 字段；
    /// Tei 形态无 model 概念，不参与）。
    model: Option<String>,
}

impl Reranker {
    pub fn new(cfg: &RerankerCfg) -> Result<Self> {
        reqwest::Url::parse(&cfg.base_url)
            .with_context(|| format!("invalid llm.reranker base_url {}", cfg.base_url))?;
        Ok(Reranker {
            http: http_with_timeout(resolve_timeout_secs(cfg.timeout_secs)?)?,
            base_url: cfg.base_url.trim_end_matches('/').to_string(),
            api_key: cfg.api_key.clone(),
            format: cfg.format,
            model: cfg.model.clone(),
        })
    }

    /// 覆盖默认总超时（设置面连通性探测收紧预算用；缺省值不受影响）。
    pub fn with_timeout_secs(self, secs: u64) -> Result<Self> {
        Ok(Self {
            http: http_with_timeout(secs)?,
            ..self
        })
    }

    /// 精排：返回按 score 降序的 `(原文本序号, score)` 列表
    /// （服务端乱序返回也在此归位；NaN 防御排最后）。两形态同归一面
    /// （Cohere relevance_score 与 Tei score 语义同——相关性分，
    /// 仅用于窗内重排相对序）。
    pub async fn rerank(&self, query: &str, texts: &[String]) -> anyhow::Result<Vec<(usize, f32)>> {
        let url = endpoint(&self.base_url, "rerank");
        let body = match self.format {
            RerankFormat::Tei => serde_json::json!({
                "query": query,
                "texts": texts,
            }),
            RerankFormat::Cohere => {
                // model 未配则省略字段；serde_json Map 默认按
                // 键排序，与插入序无关（端点不依赖键序）
                let mut m = serde_json::Map::new();
                if let Some(model) = &self.model {
                    m.insert("model".into(), serde_json::json!(model));
                }
                m.insert("query".into(), serde_json::json!(query));
                m.insert("documents".into(), serde_json::json!(texts));
                serde_json::Value::Object(m)
            }
        };
        let mut req = self.http.post(&url).json(&body);
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
        if !resp.status().is_success() {
            let (status, body) = err_detail(resp).await;
            anyhow::bail!("rerank failed: {status}: body {body}");
        }
        // 响应按形态分派解码，统一到 (usize, f32)
        let ranked: Vec<(usize, f32)> = match self.format {
            RerankFormat::Tei => {
                #[derive(serde::Deserialize)]
                struct Rank {
                    index: usize,
                    score: f32,
                }
                let parsed: Vec<Rank> = resp
                    .json()
                    .await
                    .with_context(|| format!("decode {url} response"))?;
                parsed.into_iter().map(|r| (r.index, r.score)).collect()
            }
            RerankFormat::Cohere => {
                #[derive(serde::Deserialize)]
                struct CohereRank {
                    index: usize,
                    relevance_score: f32,
                }
                #[derive(serde::Deserialize)]
                struct CohereResp {
                    results: Vec<CohereRank>,
                }
                let parsed: CohereResp = resp
                    .json()
                    .await
                    .with_context(|| format!("decode {url} response"))?;
                parsed
                    .results
                    .into_iter()
                    .map(|r| (r.index, r.relevance_score))
                    .collect()
            }
        };
        let mut ranked = ranked;
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Ok(ranked)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // ---- Reranker（TEI /rerank 形状） ----

    #[tokio::test]
    async fn reranker_locks_tei_shape_and_sorts_by_score_desc() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .and(body_json(json!({
                "query": "连接耗尽",
                "texts": ["文本甲", "文本乙", "文本丙"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"index": 0, "score": 0.5},
                {"index": 2, "score": 0.9},
                {"index": 1, "score": 0.7},
            ])))
            .expect(1)
            .mount(&server)
            .await;

        let rr = Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            api_key: Some("sk-test".into()),
            ..Default::default()
        })
        .unwrap();
        let out = rr
            .rerank(
                "连接耗尽",
                &["文本甲".into(), "文本乙".into(), "文本丙".into()],
            )
            .await
            .unwrap();
        // 服务端乱序返回也要按 score 降序归位：丙(0.9)、乙(0.7)、甲(0.5)
        assert_eq!(out, vec![(2, 0.9), (1, 0.7), (0, 0.5)]);

        // 请求带 bearer 鉴权
        let reqs = server.received_requests().await.expect("captured requests");
        assert_eq!(
            reqs[0]
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer sk-test")
        );
    }

    #[tokio::test]
    async fn reranker_error_carries_status_and_bad_url_rejected() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(503).set_body_string("tei down"))
            .mount(&server)
            .await;
        let rr = Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            ..Default::default()
        })
        .unwrap();
        let err = rr.rerank("q", &["t".into()]).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("503"), "应含状态码：{msg}");
        assert!(msg.contains("tei down"), "应含错误体：{msg}");

        // 非法 base_url 直接拒绝
        assert!(
            Reranker::new(&RerankerCfg {
                base_url: "not a url".into(),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[tokio::test]
    async fn reranker_cohere_shape_model_passthrough_and_normalizes_results() {
        let server = MockServer::start().await;
        // 请求断言（body_json 精确匹配）：documents 字段（非 texts）+
        // model 从配置透传；响应带 Cohere v2 杂项字段（id/document/usage）
        // 须被忽略，results 乱序返回由客户端归位
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .and(body_json(json!({
                "model": "bge-reranker-v2-m3",
                "query": "连接耗尽",
                "documents": ["文本甲", "文本乙", "文本丙"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "rerank-0077",
                "results": [
                    {"index": 1, "relevance_score": 0.42, "document": {"text": "文本乙"}},
                    {"index": 2, "relevance_score": 0.95, "document": {"text": "文本丙"}},
                    {"index": 0, "relevance_score": 0.11, "document": {"text": "文本甲"}},
                ],
                "model": "bge-reranker-v2-m3",
                "usage": {"total_tokens": 71},
            })))
            .expect(1)
            .mount(&server)
            .await;

        let rr = Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            api_key: Some("sk-test".into()),
            format: RerankFormat::Cohere,
            model: Some("bge-reranker-v2-m3".into()),
            timeout_secs: None,
        })
        .unwrap();
        let out = rr
            .rerank(
                "连接耗尽",
                &["文本甲".into(), "文本乙".into(), "文本丙".into()],
            )
            .await
            .unwrap();
        // relevance_score 降序归位，与 Tei 同归一形态 (usize, f32)
        assert_eq!(out, vec![(2, 0.95), (1, 0.42), (0, 0.11)]);

        // bearer 鉴权同 Tei 路径
        let reqs = server.received_requests().await.expect("captured requests");
        assert_eq!(
            reqs[0]
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("Bearer sk-test")
        );
    }

    #[tokio::test]
    async fn reranker_cohere_omits_model_field_when_unconfigured() {
        let server = MockServer::start().await;
        // body_json 精确匹配 = 无 model 键的请求才命中（配了 model 透传会失配）
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .and(body_json(json!({
                "query": "连接耗尽",
                "documents": ["文本甲", "文本乙"],
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "results": [
                    {"index": 1, "relevance_score": 0.9},
                    {"index": 0, "relevance_score": 0.1},
                ],
            })))
            .expect(1)
            .mount(&server)
            .await;

        let rr = Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            format: RerankFormat::Cohere,
            ..Default::default()
        })
        .unwrap();
        let out = rr
            .rerank("连接耗尽", &["文本甲".into(), "文本乙".into()])
            .await
            .unwrap();
        assert_eq!(out, vec![(1, 0.9), (0, 0.1)]);
    }

    /// 真端点 env 门控 round-trip：`LINGTAI_TEST_RERANK_URL`
    /// 设置时直连真实 rerank 端点跑一轮语义精排（配套可选
    /// `LINGTAI_TEST_RERANK_API_KEY` / `LINGTAI_TEST_RERANK_FORMAT`
    /// （缺省 tei）/ `LINGTAI_TEST_RERANK_MODEL`——key/model 用 env 传，
    /// 测试内不硬编码）；未设置则 skip-warn。真 Cohere 形态示例：
    /// `LINGTAI_TEST_RERANK_URL=http://127.0.0.1:8002/v1
    ///  LINGTAI_TEST_RERANK_FORMAT=cohere ...`。
    #[tokio::test]
    async fn reranker_live_roundtrip_env_gated() {
        let Ok(base_url) = std::env::var("LINGTAI_TEST_RERANK_URL") else {
            eprintln!("skip-warn: LINGTAI_TEST_RERANK_URL 未设置，真端点 round-trip 用例跳过");
            return;
        };
        let format = match std::env::var("LINGTAI_TEST_RERANK_FORMAT").as_deref() {
            Ok("cohere") => RerankFormat::Cohere,
            Ok("tei") | Err(_) => RerankFormat::Tei,
            Ok(other) => panic!("LINGTAI_TEST_RERANK_FORMAT 未知值 {other}（合法：tei|cohere）"),
        };
        let rr = Reranker::new(&RerankerCfg {
            base_url,
            api_key: std::env::var("LINGTAI_TEST_RERANK_API_KEY").ok(),
            format,
            model: std::env::var("LINGTAI_TEST_RERANK_MODEL").ok(),
            timeout_secs: None,
        })
        .expect("构造 reranker");
        let texts: Vec<String> = [
            "数据库连接池耗尽，新请求被拒绝",
            "今天的午饭是拉面",
            "PG 报 too many clients already 错误的排查记录",
        ]
        .map(Into::into)
        .to_vec();
        let out = rr
            .rerank("数据库连接耗尽怎么排查", &texts)
            .await
            .expect("真端点 rerank round-trip");
        // 全量返回、index 原位覆盖输入域、score 降序（归位语义）
        assert_eq!(out.len(), texts.len(), "应全量返回：{out:?}");
        let mut idx: Vec<usize> = out.iter().map(|(i, _)| *i).collect();
        idx.sort_unstable();
        assert_eq!(idx, vec![0, 1, 2], "index 应覆盖输入域且不重复：{out:?}");
        assert!(
            out.windows(2).all(|w| w[0].1 >= w[1].1),
            "应按 score 降序归位：{out:?}"
        );
        // 真语义：强相关（连接池耗尽）必须精排到无关（午饭）之上
        let score = |i: usize| out.iter().find(|(j, _)| *j == i).map(|(_, s)| *s).unwrap();
        assert!(score(0) > score(1), "相关文本应高于无关文本：{out:?}");
    }

    /// 配置键 timeout_secs 直达客户端：Some(1) + 3 秒延时的端点 →
    /// 请求以超时错返回（不走 with_timeout_secs）。
    #[tokio::test]
    async fn rerank_timeout_secs_config_reaches_the_client() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/rerank"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
            .mount(&server)
            .await;

        let rr = Reranker::new(&RerankerCfg {
            base_url: server.uri(),
            timeout_secs: Some(1),
            ..Default::default()
        })
        .unwrap();
        let res =
            tokio::time::timeout(Duration::from_secs(20), rr.rerank("查询", &["文本".into()]))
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
    fn reranker_rejects_zero_timeout_secs() {
        let Err(err) = Reranker::new(&RerankerCfg {
            base_url: "http://127.0.0.1:9".into(),
            timeout_secs: Some(0),
            ..Default::default()
        }) else {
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
    fn reranker_cfg_timeout_secs_is_optional_and_omitted_when_unset() {
        let cfg: RerankerCfg = serde_json::from_value(json!({"base_url": "http://x"})).unwrap();
        assert_eq!(cfg.timeout_secs, None, "键不在应解出 None");
        let ser = serde_json::to_value(&cfg).unwrap();
        assert!(
            ser.get("timeout_secs").is_none(),
            "None 序列化应省略该键：{ser}"
        );
        let cfg: RerankerCfg =
            serde_json::from_value(json!({"base_url": "http://x", "timeout_secs": null})).unwrap();
        assert_eq!(cfg.timeout_secs, None, "null 应解出 None");
        let cfg: RerankerCfg =
            serde_json::from_value(json!({"base_url": "http://x", "timeout_secs": 300})).unwrap();
        assert_eq!(cfg.timeout_secs, Some(300), "数字应解出 Some");
    }
}
