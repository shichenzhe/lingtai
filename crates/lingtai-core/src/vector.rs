//! 向量召回部件（M2-9）：`Embedder`/`Reranker` 客户端薄包装 + 余弦与
//! RRF 融合纯函数。
//!
//! 降级铁则的判断在调用方（serve 配置解析）：`[llm.embedding]` /
//! `[llm.reranker]` 段缺失 = 能力关闭、不报错；本模块只负责"已配置后"
//! 的 HTTP 调用与纯计算。

use anyhow::{Context, Result};

use crate::llm::{
    EmbedCfg, EmbedClient, default_timeout_secs, endpoint, err_detail, http_with_timeout,
};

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
        let resp = req.send().await.with_context(|| format!("POST {url}"))?;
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
        let mut ranked: Vec<(usize, f32)> =
            parsed.into_iter().map(|r| (r.index, r.score)).collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        Ok(ranked)
    }
}

/// 余弦相似度：长度不等或零向量 → 0.0（不 panic、不 NaN）。
/// M3-3 起检索 KNN 由后端引擎下推（pgvector / sqlite-vec），本函数不再
/// 参与检索路径；现存两个用途：dream 升级级聚类的批内两两余弦
/// （M5-T2 生产路径，见 `lingtai-dream` upgrade），以及跨后端分值一致性
/// 断言的手算基准（见 pg.rs 测试），与 `StoreBackend::knn` 的零范数守卫
/// 同语义。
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

/// RRF 第三路叠加（M21，R-M21-3 检索图路，纯函数）：对既有融合 entries
/// 叠加一路有序 id 列表的贡献——accumulate 同式 `1/(k+rank)`（rank =
/// 列表序位，1 起）；既有 id 分数累加（多路命中 = 取最优的自然形态，
/// [`rrf_fuse`] 既有语义），新 id 追加。叠加完成后按分数降序重排，同分
/// 按 id 升序（确定性，与向量路排名快照的排序口径一致——不依赖调用方
/// 的预排细节）。`ids` 为空 = 恒等：原序原分原样返回（含 [`rrf_fuse`]
/// 留下的稳定平手次序）——边表空世界「等价关闭」的纯函数面保证。
pub fn rrf_add_road(out: &mut Vec<(String, f32)>, ids: &[String], k: u32) {
    if ids.is_empty() {
        return;
    }
    let mut idx: std::collections::HashMap<String, usize> = out
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (id.clone(), i))
        .collect();
    accumulate(ids, k, out, &mut idx);
    out.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });
}

// ---- M5-T1：检索 recency/confidence 加权 ----

/// 检索加权配置（M5-T1，`[search]` 三键的核心侧形态；serve 启动注入，
/// 门面缺省 = 全 0 关闭——未注入时检索行为与 M2-9 完全一致）。
///
/// 因子式 `score * (1 + recency_boost + w_c·confidence)` 只改相对序，
/// 不改变召回集；任一键 ≤0 = 对应因子关闭（"0=关"）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SearchWeights {
    /// recency 加权强度 w_r。
    pub recency_weight: f64,
    /// confidence 加权强度 w_c。
    pub confidence_weight: f64,
    /// recency 时间常数 τ（天）。
    pub recency_tau_days: f64,
}

impl Default for SearchWeights {
    fn default() -> Self {
        Self {
            recency_weight: 0.0,
            confidence_weight: 0.0,
            recency_tau_days: 0.0,
        }
    }
}

impl SearchWeights {
    /// recency 因子是否生效：w_r>0 且 τ>0（任一 ≤0 即该因子关闭）。
    pub fn recency_enabled(&self) -> bool {
        self.recency_weight > 0.0 && self.recency_tau_days > 0.0
    }

    /// confidence 因子是否生效（w_c>0）。
    pub fn confidence_enabled(&self) -> bool {
        self.confidence_weight > 0.0
    }

    /// 全部因子关闭：调用方按旧行为短路（零额外元数据加载）。
    pub fn all_disabled(&self) -> bool {
        !self.recency_enabled() && !self.confidence_enabled()
    }
}

/// recency 加权（纯函数）：`w_r * exp(-days_ago / τ)`（指数时间衰减）。
/// - `days_ago ≤ 0`（刚访问，或时钟偏移出的未来值）按 0 天计
///   （防 exp 正向放大）；
/// - `w_r ≤ 0` 或 `τ ≤ 0` → 0.0（键 0=关；τ=0 兼作除零守卫）。
pub fn recency_boost(last_accessed_days_ago: f64, w_r: f64, tau: f64) -> f64 {
    if w_r <= 0.0 || tau <= 0.0 {
        return 0.0;
    }
    let days = last_accessed_days_ago.max(0.0);
    w_r * (-days / tau).exp()
}

/// 加权融合分（纯函数）：`rrf * (1.0 + boost + w_c * confidence)`。
/// 乘性因子对 RRF 分与纯 BM25 分同构（BM25 纯路径同样适用，保持一致）；
/// boost 由 [`recency_boost`] 算得，w_c 入参（0 = confidence 因子关）。
pub fn weighted_score(rrf: f32, confidence: f32, boost: f32, w_c: f32) -> f32 {
    rrf * (1.0 + boost + w_c * confidence)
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

    #[test]
    fn rrf_fuse_k_flips_order_between_deep_overlap_and_single_top_rank() {
        // M12 校准动因的纯函数面：k 控制秩差敏感度。x 仅 a 路 rank1
        // （1/(k+1)）；y 两路都 rank5（2/(k+5)）——k 小时顶级位次占优
        // （k=1：0.5 > 2/6），k 大时秩差抹平、重叠深度占优（k=600：
        // 1/601 < 2/605）→ 同输入两 k 下 x/y 相对序翻转。
        let a: Vec<String> = ["x", "d1", "d2", "d3", "y"].map(Into::into).to_vec();
        let b: Vec<String> = ["e1", "e2", "e3", "e4", "y"].map(Into::into).to_vec();
        let pos =
            |fused: &[(String, f32)], id: &str| fused.iter().position(|(i, _)| i == id).unwrap();

        let k1 = rrf_fuse(&a, &b, 1);
        assert!(
            pos(&k1, "x") < pos(&k1, "y"),
            "k=1：单路顶级位次（1/2）压过两路深处重叠（2/6）：{:?}",
            k1
        );

        let k600 = rrf_fuse(&a, &b, 600);
        assert!(
            pos(&k600, "y") < pos(&k600, "x"),
            "k=600：秩差抹平，两路重叠深度（2/605）反超单路顶级位次（1/601）：{:?}",
            k600
        );
    }

    // ---- M21：rrf_add_road 第三路叠加（检索图路） ----

    #[test]
    fn rrf_add_road_inserts_new_ids_and_accumulates_existing() {
        // 底座 rrf_fuse(a=[x,y], b=[y,z])：y=1/61+1/62、x=1/61、z=1/62；
        // 叠加第三路 [y, w]（列表序位即 rank：y=1、w=2）→ y 累加 1/61
        // （多路命中 = 取最优的自然形态）、w 新进 1/62
        let mut out = rrf_fuse(&["x".into(), "y".into()], &["y".into(), "z".into()], 60);
        rrf_add_road(&mut out, &["y".into(), "w".into()], 60);
        let ids: Vec<&str> = out.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["y", "x", "w", "z"],
            "分数降序；同分 1/62 的 w/z 按 id 升序"
        );
        approx(out[0].1, 1.0 / 61.0 + 1.0 / 62.0 + 1.0 / 61.0);
        approx(out[1].1, 1.0 / 61.0);
        approx(out[2].1, 1.0 / 62.0);
        approx(out[3].1, 1.0 / 62.0);
    }

    #[test]
    fn rrf_add_road_empty_is_identity_and_ties_break_by_id() {
        // 空 id 列表 = 恒等：原序原分原样（含 rrf_fuse 留下的稳定平手
        // 次序 p 在 q 前——边表空世界「等价关闭」的纯函数面保证）
        let mut out = rrf_fuse(&["p".into()], &["q".into()], 60);
        rrf_add_road(&mut out, &[], 60);
        assert_eq!(
            out.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            vec!["p", "q"],
            "空路不得扰动既有平手次序"
        );
        approx(out[0].1, 1.0 / 61.0);
        approx(out[1].1, 1.0 / 61.0);

        // 空底座 = 单路形态（rank = 列表序位，1 起）
        let mut out: Vec<(String, f32)> = Vec::new();
        rrf_add_road(&mut out, &["b".into(), "a".into()], 60);
        assert_eq!(
            out.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            vec!["b", "a"],
            "列表序即 rank 序（调用方按派生 rank 预排）"
        );
        approx(out[0].1, 1.0 / 61.0);
        approx(out[1].1, 1.0 / 62.0);

        // 跨路精确平手按 id 升序重排（确定性，不按引入序）：底座 q=1/61，
        // 第三路 m=1/61 → m < q 字典序 → m 在前
        let mut out = rrf_fuse(&["q".into()], &[], 60);
        rrf_add_road(&mut out, &["m".into()], 60);
        assert_eq!(
            out.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            vec!["m", "q"],
            "同分按 id 升序（与向量路快照的排序口径一致）"
        );
        approx(out[0].1, 1.0 / 61.0);
        approx(out[1].1, 1.0 / 61.0);
    }

    // ---- M5-T1 纯函数：recency_boost / weighted_score ----

    #[test]
    fn recency_boost_hand_computed_and_guards() {
        // 手算：w_r * exp(-days/τ)
        approx(recency_boost(0.0, 0.2, 30.0) as f32, 0.2); // 刚访问 → w_r
        approx(
            recency_boost(30.0, 0.2, 30.0) as f32,
            0.2 * (-1.0f64).exp() as f32,
        );
        approx(
            recency_boost(60.0, 0.2, 30.0) as f32,
            0.2 * (-2.0f64).exp() as f32,
        );
        // 单调衰减
        assert!(recency_boost(0.0, 0.2, 30.0) > recency_boost(30.0, 0.2, 30.0));
        assert!(recency_boost(30.0, 0.2, 30.0) > recency_boost(60.0, 0.2, 30.0));

        // 关闭语义（键 0=关）：w_r ≤ 0 → 恒 0；τ ≤ 0 → 恒 0（τ=0 除零守卫）
        assert_eq!(recency_boost(10.0, 0.0, 30.0), 0.0);
        assert_eq!(recency_boost(10.0, 0.2, 0.0), 0.0);
        assert_eq!(recency_boost(10.0, 0.2, -3.0), 0.0);
        // 未来时间戳（时钟偏移）按 0 天计，不得 exp 正放大
        approx(recency_boost(-5.0, 0.2, 30.0) as f32, 0.2);
    }

    #[test]
    fn weighted_score_formula_and_zero_rrf() {
        // rrf * (1 + boost + w_c * confidence)
        approx(weighted_score(1.0, 0.5, 0.2, 0.2), 1.3);
        approx(
            weighted_score(1.0 / 61.0, 0.9, 0.2, 0.2),
            (1.0 / 61.0) * (1.0 + 0.2 + 0.2 * 0.9),
        );
        // w_c = 0 → confidence 不参与
        approx(weighted_score(1.0, 1.0, 0.3, 0.0), 1.3);
        // boost = 0（未访问/关闭）→ 只剩 confidence 因子
        approx(weighted_score(1.0, 0.5, 0.0, 0.2), 1.1);
        // rrf = 0 → 0（乘性因子不无中生有）
        assert_eq!(weighted_score(0.0, 1.0, 0.5, 0.2), 0.0);
    }

    #[test]
    fn search_weights_default_off_and_per_key_gates() {
        // 门面缺省 = 全 0 关闭（未注入时检索行为与 M2-9 完全一致）
        let w = SearchWeights::default();
        assert_eq!(
            (w.recency_weight, w.confidence_weight, w.recency_tau_days),
            (0.0, 0.0, 0.0)
        );
        assert!(w.all_disabled());
        // 单键关闭：w_r>0 但 τ=0 → recency 关；w_r=0 → recency 关
        assert!(
            !SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.0,
                recency_tau_days: 0.0
            }
            .recency_enabled()
        );
        assert!(
            !SearchWeights {
                recency_weight: 0.0,
                confidence_weight: 0.0,
                recency_tau_days: 30.0
            }
            .recency_enabled()
        );
        // 全开
        let on = SearchWeights {
            recency_weight: 0.2,
            confidence_weight: 0.2,
            recency_tau_days: 30.0,
        };
        assert!(on.recency_enabled() && on.confidence_enabled() && !on.all_disabled());
        // w_c=0 但 recency 开 → 非全关（仍需加载元数据算 boost）
        assert!(
            !SearchWeights {
                recency_weight: 0.2,
                confidence_weight: 0.0,
                recency_tau_days: 30.0
            }
            .all_disabled()
        );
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
