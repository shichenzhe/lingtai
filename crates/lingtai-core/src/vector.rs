//! 向量召回部件（M2-9）：`Embedder`/`Reranker` 客户端薄包装 + 余弦与
//! RRF 融合纯函数。
//!
//! 降级铁则的判断在调用方（serve 配置解析）：`[llm.embedding]` /
//! `[llm.reranker]` 段缺失 = 能力关闭、不报错；本模块只负责"已配置后"
//! 的 HTTP 调用与纯计算。

use anyhow::{Context, Result};

use crate::llm::{
    EmbedCfg, EmbedClient, RerankerCfg, default_timeout_secs, endpoint, err_detail,
    http_with_timeout,
};

/// 嵌入器薄包装（供门面持有；`Clone` = 快照，reqwest::Client 内部 Arc）。
#[derive(Clone)]
pub struct Embedder(pub(crate) EmbedClient);

impl Embedder {
    pub fn new(cfg: &EmbedCfg) -> Result<Self> {
        Ok(Embedder(EmbedClient::new(cfg)?))
    }
}

/// rerank 请求/响应形态（M26，`[llm.reranker] format` 键，R-M26-1）：
/// - [`RerankFormat::Tei`]（**缺省**，M2-9 现状逐字节零漂移——未配
///   format 键的既有部署零影响）：body `{query, texts}` → 裸数组
///   `[{index, score}]`；
/// - [`RerankFormat::Cohere`]（主流 Cohere 形态端点，如 omlx `/v1/rerank`）：
///   body `{model?, query, documents}`（model 从配置透传，未配则省略字段）
///   → `{results: [{index, relevance_score}]}`（杂项字段忽略）。
///
/// 两形态响应都归位为按 score 降序的 `(输入序号, score)`（R-M26-2 同一
/// 归一面）；路径拼接同走 `{base_url}/rerank`。未知值由 serde 在配置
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

/// reranker 客户端（M26 起双形态，见 [`RerankFormat`]）：`POST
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
            http: http_with_timeout(default_timeout_secs())?,
            base_url: cfg.base_url.trim_end_matches('/').to_string(),
            api_key: cfg.api_key.clone(),
            format: cfg.format,
            model: cfg.model.clone(),
        })
    }

    /// 精排：返回按 score 降序的 `(原文本序号, score)` 列表
    /// （服务端乱序返回也在此归位；NaN 防御排最后）。两形态同归一面
    /// （R-M26-2：Cohere relevance_score 与 Tei score 语义同——相关性分，
    /// 仅用于窗内重排相对序）。
    pub async fn rerank(&self, query: &str, texts: &[String]) -> anyhow::Result<Vec<(usize, f32)>> {
        let url = endpoint(&self.base_url, "rerank");
        // 请求体按形态分派；Tei 分支与 M2-9 既有表达式一致（零漂移）
        let body = match self.format {
            RerankFormat::Tei => serde_json::json!({
                "query": query,
                "texts": texts,
            }),
            RerankFormat::Cohere => {
                // model 未配则省略字段（R-M26-1）；serde_json Map 默认按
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

/// 单路有序 id 列表按 `w·1/(k+rank)`（rank 从 1 起；w = 该路权重）
/// 累加到输出。引入序 = 列表顺序；两路重叠项分数相加。
fn accumulate(
    list: &[String],
    k: u32,
    w: f32,
    out: &mut Vec<(String, f32)>,
    idx: &mut std::collections::HashMap<String, usize>,
) {
    for (rank, id) in list.iter().enumerate() {
        let r = w / (k as f32 + rank as f32 + 1.0);
        match idx.get(id) {
            Some(&i) => out[i].1 += r,
            None => {
                idx.insert(id.clone(), out.len());
                out.push((id.clone(), r));
            }
        }
    }
}

/// RRF 融合（纯函数）：两路 id 有序列表 → 各路 `w·1/(k+rank)` 求和，
/// 降序；同分按引入序稳定（a 路在前）。权重（M27 W2，`[search]
/// bm25/vec_road_weight`）：`(1.0, 1.0)` = 等权 RRF（与加权重构前
/// 逐位一致——w=1 时 `w/(k+rank)` 即既有 `1/(k+rank)`）；`0` = 该路
/// 零贡献（条目仍入池，分数恒 0——不剔除，融合面对两路召回并集
/// 保持完整）；负值由注入侧钳 0（core [`Lingtai::set_road_weights`]
/// / serve [`SearchCfg::road_weights`] 同口径）。
pub fn rrf_fuse(a: &[String], b: &[String], k: u32, w_a: f32, w_b: f32) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = Vec::with_capacity(a.len() + b.len());
    let mut idx: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    accumulate(a, k, w_a, &mut out, &mut idx);
    accumulate(b, k, w_b, &mut out, &mut idx);
    out.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
    out
}

// ---- M91 T3：会话级两级重排（spec 2026-11-29 §1.3-1） ----

/// 会话得分的每会话取段上限（M91 spec §1.3-1，starwingMem 部署值起步）：
/// 会话得分 = 会话内融合分最高的 `min(本值, 段数)` 段之和——长会话的
/// 深尾段不计分（多数共识封顶，防超长会话刷分）。
const SESSION_TOP_SEGMENTS: usize = 5;

/// 会话级两级重排（M91 T3，spec §1.3-1，纯函数）：`fused` 为 RRF 融合后
/// 的 `(段id, 融合分)` 列表，`session_of` 给出段 → 会话键归属（调用方
/// 闭包剥离 `session_id` 原生字段的 `-wNNN` 段后缀——**非指针回溯**，
/// spec §1.3-1）。两级语义：
/// 1. 会话得分 = 会话内融合分最高的 [`SESSION_TOP_SEGMENTS`] 段之和；
/// 2. 会话按得分降序排名（**分并列同名次**——竞争排名 1,1,3），每段
///    加成 `w/(k+会话排名)`（R-M91 参数起步 w=0.5 / k=60，消融定去留；
///    `w=0` = 关——加成恒 0）。
///
/// 就地加成后按加成分**稳定**降序重排（平手保持进入序——同会话/同排名
/// 段间相对序不因重排漂移）。空输入 / 单会话多段均退化为纯加成重排。
pub fn session_boost(
    fused: &mut [(String, f32)],
    session_of: &dyn Fn(&str) -> String,
    w: f32,
    k: u32,
) {
    // 分组：会话键按首次出现序登记（确定性——并列时的次序键）
    let mut sessions: Vec<String> = Vec::new();
    let mut groups: std::collections::HashMap<String, Vec<f32>> = std::collections::HashMap::new();
    for (id, score) in fused.iter() {
        let s = session_of(id);
        if !groups.contains_key(&s) {
            sessions.push(s.clone());
        }
        groups.entry(s).or_default().push(*score);
    }
    // 会话得分：组内降序取前 SESSION_TOP_SEGMENTS 段之和
    let mut scored: Vec<(String, f32)> = sessions
        .into_iter()
        .map(|s| {
            let mut segs = groups.remove(&s).unwrap_or_default();
            segs.sort_by(|a, b| b.partial_cmp(a).unwrap_or(std::cmp::Ordering::Equal));
            let sum: f32 = segs.iter().take(SESSION_TOP_SEGMENTS).sum();
            (s, sum)
        })
        .collect();
    // 会话排名：得分降序稳定排（同分相邻——精确相等即并列），竞争排名
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut rank_of: std::collections::HashMap<String, u32> =
        std::collections::HashMap::with_capacity(scored.len());
    let mut prev: Option<(f32, u32)> = None;
    for (i, (s, score)) in scored.iter().enumerate() {
        let rank = match prev {
            // 并列同名次：与前一会同分 → 沿用其名次（1,1,3 的 1,1）
            Some((p_score, p_rank)) if p_score == *score => p_rank,
            _ => (i + 1) as u32,
        };
        rank_of.insert(s.clone(), rank);
        prev = Some((*score, rank));
    }
    // 逐段加成（会话归属第二次求值——纯闭包无副作用）+ 稳定降序重排
    for (id, score) in fused.iter_mut() {
        let rank = rank_of.get(&session_of(id)).copied().unwrap_or(1);
        *score += w / (k as f32 + rank as f32);
    }
    fused.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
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

// ---- M36（spec §A3）：type 路由权重 ----

/// type 路由权重（M36，`[search.type_weights]` 的核心侧形态；serve 启动
/// 注入，缺省 [`TypeWeights::default`] = 全 1 identity——未注入时检索
/// 行为逐字节与 M36 前一致）。加权语义：type_w 在既有加权循环内、
/// `1.0 + b + cw` 乘完后再乘——`final = fused × (1.0 + recency_boost? +
/// confidence_w) × type_w`。值域 = 正浮点（≤0 / NaN / 非法 type 名由
/// serve 解析面拒——core setter 是信任注入，与 `set_road_weights` 的
/// 负值钳 0 分工同口径不重复判）。
///
/// explain 面（M40 收口）：开启 type_weights 时 [`crate::index::
/// HitExplain`] 的因子分解附 `type_w` 项（与分数乘值同源，行缺项按 1）
/// ——恒等式 `final = rrf × (1+b+cw) × type_w` 分解闭环；identity/
/// 未注入 → 键不出现（explain 逐位不变是硬门）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TypeWeights {
    /// episodic 行权重（1 = identity）。
    pub episodic: f64,
    /// semantic 行权重（1 = identity）。
    pub semantic: f64,
    /// procedural 行权重（1 = identity）。
    pub procedural: f64,
    /// feedback 行权重（1 = identity）。
    pub feedback: f64,
    /// user 行权重（1 = identity）。
    pub user: f64,
}

impl Default for TypeWeights {
    fn default() -> Self {
        Self {
            episodic: 1.0,
            semantic: 1.0,
            procedural: 1.0,
            feedback: 1.0,
            user: 1.0,
        }
    }
}

impl TypeWeights {
    /// identity 判定（全 1）：调用方按旧行为短路（加权块门条件之一）。
    pub fn is_identity(&self) -> bool {
        self.episodic == 1.0
            && self.semantic == 1.0
            && self.procedural == 1.0
            && self.feedback == 1.0
            && self.user == 1.0
    }

    /// 按 type 取权重（五 type 显式映射——枚举全覆盖，未知形态编译期
    /// 不可达；行缺项由调用方按 1 兜底）。
    pub fn of(&self, t: &crate::model::MemoryType) -> f64 {
        match t {
            crate::model::MemoryType::Episodic => self.episodic,
            crate::model::MemoryType::Semantic => self.semantic,
            crate::model::MemoryType::Procedural => self.procedural,
            crate::model::MemoryType::Feedback => self.feedback,
            crate::model::MemoryType::User => self.user,
        }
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
        let fused = rrf_fuse(
            &["x".into(), "y".into()],
            &["y".into(), "z".into()],
            60,
            1.0,
            1.0,
        );
        let ids: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["y", "x", "z"]);
        approx(fused[0].1, 1.0 / 61.0 + 1.0 / 62.0);
        approx(fused[1].1, 1.0 / 61.0);
        approx(fused[2].1, 1.0 / 62.0);
    }

    #[test]
    fn rrf_fuse_single_path_disjoint_and_double_rank1() {
        // 单路（另一路空）：顺序与 rank 分数保持
        let fused = rrf_fuse(&["p".into(), "q".into()], &[], 60, 1.0, 1.0);
        assert_eq!(
            fused.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            vec!["p", "q"]
        );
        approx(fused[0].1, 1.0 / 61.0);
        approx(fused[1].1, 1.0 / 62.0);

        // 不重叠两路：各取自身 rank 分数；同为 1/61 时按引入序（a 在前）稳定
        let fused = rrf_fuse(&["a1".into()], &["b1".into()], 60, 1.0, 1.0);
        assert_eq!(
            fused.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            vec!["a1", "b1"]
        );
        approx(fused[0].1, 1.0 / 61.0);
        approx(fused[1].1, 1.0 / 61.0);

        // 双路同列 rank1：分数相加
        let fused = rrf_fuse(&["m".into()], &["m".into()], 60, 1.0, 1.0);
        approx(fused[0].1, 2.0 / 61.0);

        // 两路皆空 → 空
        assert!(rrf_fuse(&[], &[], 60, 1.0, 1.0).is_empty());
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

        let k1 = rrf_fuse(&a, &b, 1, 1.0, 1.0);
        assert!(
            pos(&k1, "x") < pos(&k1, "y"),
            "k=1：单路顶级位次（1/2）压过两路深处重叠（2/6）：{:?}",
            k1
        );

        let k600 = rrf_fuse(&a, &b, 600, 1.0, 1.0);
        assert!(
            pos(&k600, "y") < pos(&k600, "x"),
            "k=600：秩差抹平，两路重叠深度（2/605）反超单路顶级位次（1/601）：{:?}",
            k600
        );
    }

    // ---- M27 W2：rrf_fuse 两路权重 ----

    #[test]
    fn rrf_fuse_weighted_downweights_road() {
        // a=[x] b=[y,z] k=60，w_a=0.5（a 路降权）w_b=1.0：
        //   x = 0.5/61（a 路 rank1 半权）
        //   y = 1/61（b 路 rank1）
        //   z = 1/62（b 路 rank2）
        // 降序：y > z > x（0.5/61 < 1/62——降权路整体沉底）。
        // 对照 w_a=1.0（等权现状）：x 与 y 同分 1/61 平手 a 路在前
        // [x, y, z]——加权改变此序。
        let fused = rrf_fuse(&["x".into()], &["y".into(), "z".into()], 60, 0.5, 1.0);
        let ids: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["y", "z", "x"],
            "0.5/61 < 1/62 < 1/61：{:?}",
            fused
        );
        approx(fused[0].1, 1.0 / 61.0);
        approx(fused[1].1, 1.0 / 62.0);
        approx(fused[2].1, 0.5 / 61.0);

        // 等权对照：x/y 同分 1/61，稳定平手 a 路在前
        let eq = rrf_fuse(&["x".into()], &["y".into(), "z".into()], 60, 1.0, 1.0);
        let eq_ids: Vec<&str> = eq.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(eq_ids, vec!["x", "y", "z"]);
    }

    #[test]
    fn rrf_fuse_weight_zero_silences_road() {
        // w_a=0：0 = a 路零贡献——x 仍入池（融合面不可见性缺失的兜底）
        // 但分数恒 0，排任何正分之后
        let fused = rrf_fuse(&["x".into()], &["y".into()], 60, 0.0, 1.0);
        let ids: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["y", "x"]);
        approx(fused[0].1, 1.0 / 61.0);
        approx(fused[1].1, 0.0);
        assert_eq!(fused[1].1, 0.0, "0 权 = 分数恒 0（非剔除）");
    }

    #[test]
    fn rrf_fuse_weighted_unity_bitwise_matches_legacy() {
        // 铁则零漂移锁：w=(1.0,1.0) 输出与既有 hand_computed_k60 断言
        // 逐位一致（assert_eq 精确比较，非 approx——任何融合实现漂移
        // （如权重乘入顺序改变舍入）在此暴露）
        let fused = rrf_fuse(
            &["x".into(), "y".into()],
            &["y".into(), "z".into()],
            60,
            1.0,
            1.0,
        );
        let ids: Vec<&str> = fused.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["y", "x", "z"]);
        assert_eq!(fused[0].1, 1.0f32 / 61.0f32 + 1.0f32 / 62.0f32);
        assert_eq!(fused[1].1, 1.0f32 / 61.0f32);
        assert_eq!(fused[2].1, 1.0f32 / 62.0f32);
    }

    // ---- M91 T3 纯函数：session_boost（会话级两级重排） ----

    #[test]
    fn session_boost_hand_computed() {
        // 两会话各两段：sA 融合分 {0.10, 0.02}，sB {0.09, 0.08}
        let mut fused = vec![
            ("a1".into(), 0.10f32),
            ("b1".into(), 0.09),
            ("b2".into(), 0.08),
            ("a2".into(), 0.02),
        ];
        let sess = |id: &str| id.chars().next().unwrap().to_string();
        session_boost(&mut fused, &sess, 0.5, 60);
        // sA 得分 0.12 > sB 0.17？否——sA=0.10+0.02=0.12, sB=0.09+0.08=0.17 → sB 排名 1
        // b1: 0.09 + 0.5/61, b2: 0.08 + 0.5/61, a1: 0.10 + 0.5/62, a2: 0.02 + 0.5/62
        let by = |id: &str| fused.iter().find(|(i, _)| i == id).unwrap().1;
        assert!(by("b1") > by("b2") && by("a1") > by("a2"));
        assert!((by("b1") - (0.09 + 0.5 / 61.0)).abs() < 1e-6);
        assert!((by("a1") - (0.10 + 0.5 / 62.0)).abs() < 1e-6);
    }

    #[test]
    fn session_boost_caps_at_five_and_ties_share_rank() {
        // 会话得分 = 组内降序前 5 段之和（第 6/7 段不计）：
        //   s7 七段各 0.02 → 0.10（封顶 5 段）
        //   s1 单段 0.09   → 0.09 → s7 排名 1、s1 排名 2
        let mut fused: Vec<(String, f32)> = (1..=7)
            .map(|i| (format!("x{i}"), 0.02f32))
            .chain(std::iter::once(("y1".to_string(), 0.09)))
            .collect();
        let sess = |id: &str| id.chars().next().unwrap().to_string();
        session_boost(&mut fused, &sess, 1.0, 60);
        let by = |id: &str| fused.iter().find(|(i, _)| i == id).unwrap().1;
        // s7 全段加 1/(60+1)；y1 加 1/(60+2)
        approx(by("x7"), 0.02 + 1.0 / 61.0);
        approx(by("y1"), 0.09 + 1.0 / 62.0);

        // 并列同名次（竞争排名 1,1,3）：p/q 会话得分并列第一，r 第三
        // ——p/q 同加 w/61，r 加 w/63（无第 2 名）
        let mut fused = vec![
            ("p1".to_string(), 0.10),
            ("q1".to_string(), 0.05),
            ("q2".to_string(), 0.05),
            ("r1".to_string(), 0.09),
        ];
        let sess = |id: &str| id.chars().next().unwrap().to_string();
        session_boost(&mut fused, &sess, 1.0, 60);
        let by = |id: &str| fused.iter().find(|(i, _)| i == id).unwrap().1;
        approx(by("p1"), 0.10 + 1.0 / 61.0); // p = 0.10 与 q = 0.05+0.05 并列
        approx(by("q1"), 0.05 + 1.0 / 61.0);
        approx(by("r1"), 0.09 + 1.0 / 63.0);

        // w=0 = 关：分数与序逐位不变（加成恒 0）
        let mut fused = vec![("p1".to_string(), 0.10), ("q1".to_string(), 0.05)];
        let before: Vec<(String, f32)> = fused.clone();
        session_boost(&mut fused, &sess, 0.0, 60);
        assert_eq!(fused, before, "w=0 零漂移");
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

    // ---- M36（spec §A3）：type 路由权重 ----

    /// `TypeWeights` 语义面：门面缺省 = 全 1 identity（未注入时检索行为
    /// 逐字节与 M36 前一致）；`of` 五 type 显式映射；任一槽位偏 1 → 非
    /// identity（加权块门条件之一）。值域门（≤0 / NaN / 非法 type 名拒）
    /// 在 serve 解析面（`[search.type_weights]`）——见 serve 测试。
    #[test]
    fn type_weights_default_identity_and_of_mapping() {
        let d = TypeWeights::default();
        assert_eq!(
            (d.episodic, d.semantic, d.procedural, d.feedback, d.user),
            (1.0, 1.0, 1.0, 1.0, 1.0),
            "门面缺省 = 全 1 identity（零漂移铁则）"
        );
        assert!(d.is_identity());
        assert_eq!(d.of(&crate::model::MemoryType::Episodic), 1.0);
        assert_eq!(d.of(&crate::model::MemoryType::Semantic), 1.0);
        assert_eq!(d.of(&crate::model::MemoryType::Procedural), 1.0);
        assert_eq!(d.of(&crate::model::MemoryType::Feedback), 1.0);
        assert_eq!(d.of(&crate::model::MemoryType::User), 1.0);
        // 单槽位偏 1 → 非 identity；未偏槽位保持 1
        let w = TypeWeights { semantic: 2.5, ..d };
        assert!(!w.is_identity());
        assert_eq!(w.of(&crate::model::MemoryType::Semantic), 2.5);
        assert_eq!(w.of(&crate::model::MemoryType::Episodic), 1.0);
        assert_eq!(w.of(&crate::model::MemoryType::Procedural), 1.0);
        assert_eq!(w.of(&crate::model::MemoryType::Feedback), 1.0);
        assert_eq!(w.of(&crate::model::MemoryType::User), 1.0);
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

    // ---- M26：RerankFormat 配置面 + Cohere 形态 ----

    #[test]
    fn rerank_format_defaults_to_tei_and_parses_both_values() {
        // 缺省 = Tei（未配 format 键的既有配置零影响——serde 缺省路径；
        // JSON 直解 RerankerCfg 与 TOML 同走 serde 派生，TOML 面由 serve
        // 配置测试锁定）
        fn cfg(json: &str) -> RerankerCfg {
            serde_json::from_str(json).unwrap()
        }
        assert_eq!(RerankerCfg::default().format, RerankFormat::Tei);
        assert_eq!(
            cfg(r#"{"base_url":"http://x:1"}"#).format,
            RerankFormat::Tei
        );
        assert_eq!(
            cfg(r#"{"base_url":"http://x:1","format":"tei"}"#).format,
            RerankFormat::Tei
        );
        assert_eq!(
            cfg(r#"{"base_url":"http://x:1","format":"cohere"}"#).format,
            RerankFormat::Cohere
        );
        // 未知值解析层直接拒绝（配置语义明确，不自动探测），报错列出合法值
        let err =
            serde_json::from_str::<RerankerCfg>(r#"{"base_url":"http://x:1","format":"voyager"}"#)
                .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("tei") && msg.contains("cohere"),
            "报错应列出合法值：{msg}"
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

    /// ④ 真端点 env 门控 round-trip（R-M26-4）：`LINGTAI_TEST_RERANK_URL`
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
}
