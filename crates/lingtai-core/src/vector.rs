//! 向量召回部件（M2-9）：`Embedder`/`Reranker` 客户端薄包装 + 余弦与
//! RRF 融合纯函数。
//!
//! 降级铁则的判断在调用方（serve 配置解析）：`[llm.embedding]` /
//! `[llm.reranker]` 段缺失 = 能力关闭、不报错；本模块只负责"已配置后"
//! 的 HTTP 调用与纯计算。

use anyhow::{Context, Result};

use crate::llm::{EmbedCfg, EmbedClient, default_timeout_secs, endpoint, err_detail, http_with_timeout};

/// 嵌入器薄包装（供门面持有；`Clone` = 快照，reqwest::Client 内部 Arc）。
#[derive(Clone)]
pub struct Embedder(pub(crate) EmbedClient);

impl Embedder {
    pub fn new(cfg: &EmbedCfg) -> Result<Self> {
        Ok(Embedder(EmbedClient::new(cfg)?))
    }
}

/// TEI 形状的 reranker 客户端：`POST {base_url}/rerank`
/// body `{query, texts}` → `[{index, score}]`。
#[derive(Clone)]
pub struct Reranker {
    http: reqwest::Client,
    base_url: String,
    api_key: Option<String>,
}

impl Reranker {
    pub fn new(base_url: &str, api_key: Option<String>) -> Result<Self> {
        reqwest::Url::parse(base_url)
            .with_context(|| format!("invalid llm.reranker base_url {base_url}"))?;
        Ok(Reranker {
            http: http_with_timeout(default_timeout_secs())?,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
        })
    }

    /// 精排：返回按 score 降序的 `(原文本序号, score)` 列表
    /// （服务端乱序返回也在此归位；NaN 防御排最后）。
    pub async fn rerank(&self, query: &str, texts: &[String]) -> anyhow::Result<Vec<(usize, f32)>> {
        let url = endpoint(&self.base_url, "rerank");
        let mut req = self.http.post(&url).json(&serde_json::json!({
            "query": query,
            "texts": texts,
        }));
        if let Some(key) = &self.api_key {
            req = req.bearer_auth(key);
        }
        let resp = req
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        if !resp.status().is_success() {
            let (status, body) = err_detail(resp).await;
            anyhow::bail!("rerank failed: {status}: body {body}");
        }
        #[derive(serde::Deserialize)]
        struct Rank {
            index: usize,
            score: f32,
        }
        let parsed: Vec<Rank> = resp
            .json()
            .await
            .with_context(|| format!("decode {url} response"))?;
        let mut ranked: Vec<(usize, f32)> = parsed.into_iter().map(|r| (r.index, r.score)).collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Ok(ranked)
    }
}

/// 余弦相似度：长度不等或零向量 → 0.0（不 panic、不 NaN）。
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f32, 0.0f32, 0.0f32);
    for (x, y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        return 0.0;
    }
    dot / (na.sqrt() * nb.sqrt())
}

/// 单路有序 id 列表按 `1/(k+rank)`（rank 从 1 起）累加到输出。
/// 引入序 = 列表顺序；两路重叠项分数相加。
fn accumulate(
    list: &[String],
    k: u32,
    out: &mut Vec<(String, f32)>,
    idx: &mut std::collections::HashMap<String, usize>,
) {
    for (rank, id) in list.iter().enumerate() {
        let r = 1.0 / (k as f32 + rank as f32 + 1.0);
        match idx.get(id) {
            Some(&i) => out[i].1 += r,
            None => {
                idx.insert(id.clone(), out.len());
                out.push((id.clone(), r));
            }
        }
    }
}

/// RRF 融合（纯函数）：两路 id 有序列表 → 各路 `1/(k+rank)` 求和，降序；
/// 同分按引入序稳定（a 路在前）。
pub fn rrf_fuse(a: &[String], b: &[String], k: u32) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = Vec::with_capacity(a.len() + b.len());
    let mut idx: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    accumulate(a, k, &mut out, &mut idx);
    accumulate(b, k, &mut out, &mut idx);
    out.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn approx(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-6, "{a} vs {b}");
    }

    // ---- 纯函数：cosine ----

    #[test]
    fn cosine_orthogonal_zero_vector_mismatch_and_parallel() {
        approx(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0); // 正交
        approx(cosine(&[0.0, 0.0], &[1.0, 2.0]), 0.0); // 零向量
        approx(cosine(&[1.0, 2.0], &[0.0, 0.0]), 0.0); // 零向量（任一侧）
        approx(cosine(&[1.0], &[1.0, 2.0]), 0.0); // 长度不等
        approx(cosine(&[], &[]), 0.0); // 空向量
        approx(cosine(&[2.0, 2.0], &[1.0, 1.0]), 1.0); // 同向
        approx(cosine(&[3.0, 4.0], &[4.0, 3.0]), 24.0 / 25.0); // 手算 24/(5*5)
        approx(cosine(&[1.0, 0.0], &[-1.0, 0.0]), -1.0); // 反向
    }

    // ---- 纯函数：rrf_fuse ----

    #[test]
    fn rrf_fuse_hand_computed_k60() {
        // a=[x,y] b=[y,z] k=60（rank 从 1 起，1/(k+rank)，两路求和）：
        //   x = 1/(60+1)（a 路 rank1）
        //   y = 1/(60+2) + 1/(60+1)（a 路 rank2 + b 路 rank1）
        //   z = 1/(60+2)（b 路 rank2）
        // 降序：y > x > z（1/61 > 1/62；x 先于 z 引入，同分亦稳定）
        let fused = rrf_fuse(&["x".into(), "y".into()], &["y".into(), "z".into()], 60);
        let ids: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["y", "x", "z"]);
        approx(fused[0].1, 1.0 / 61.0 + 1.0 / 62.0);
        approx(fused[1].1, 1.0 / 61.0);
        approx(fused[2].1, 1.0 / 62.0);
    }

    #[test]
    fn rrf_fuse_single_path_disjoint_and_double_rank1() {
        // 单路（另一路空）：顺序与 rank 分数保持
        let fused = rrf_fuse(&["p".into(), "q".into()], &[], 60);
        assert_eq!(
            fused.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            vec!["p", "q"]
        );
        approx(fused[0].1, 1.0 / 61.0);
        approx(fused[1].1, 1.0 / 62.0);

        // 不重叠两路：各取自身 rank 分数；同为 1/61 时按引入序（a 在前）稳定
        let fused = rrf_fuse(&["a1".into()], &["b1".into()], 60);
        assert_eq!(
            fused.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            vec!["a1", "b1"]
        );
        approx(fused[0].1, 1.0 / 61.0);
        approx(fused[1].1, 1.0 / 61.0);

        // 双路同列 rank1：分数相加
        let fused = rrf_fuse(&["m".into()], &["m".into()], 60);
        approx(fused[0].1, 2.0 / 61.0);

        // 两路皆空 → 空
        assert!(rrf_fuse(&[], &[], 60).is_empty());
    }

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

        let rr = Reranker::new(&server.uri(), Some("sk-test".into())).unwrap();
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
        let rr = Reranker::new(&server.uri(), None).unwrap();
        let err = rr.rerank("q", &["t".into()]).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("503"), "应含状态码：{msg}");
        assert!(msg.contains("tei down"), "应含错误体：{msg}");

        // 非法 base_url 直接拒绝
        assert!(Reranker::new("not a url", None).is_err());
    }
}
