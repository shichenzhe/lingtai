//! hybrid 检索七阶段管线的外提 stage 段（阶段 7：命中组装 + touch
//! 回写）；体自 engine.rs 机械平移，共享引擎模块私有面。

use super::*;

impl SearchEngine {
    /// 阶段 7（组装 + 回写）：SearchHit 组装（score 取加权融合分、
    /// snippet 优先 BM25 高亮、explain 分解、sources 回带）→
    /// touch_hits_async 异步回写。
    pub(super) fn stage_assemble_and_touch(
        &self,
        plan: &SearchPlan<'_>,
        by_id: &HashMap<&str, &Memory>,
    ) -> Vec<SearchHit> {
        // 组装 SearchHit：score 取（加权后的）融合分；snippet 优先 BM25 高亮，
        // 纯向量命中的条目取正文前 100 字作纯文本摘要；explain 请求时附
        // 分路贡献分解（恒等式 final = rrf×(1+boost?+cw)×
        // type_w?，权重关/候选缺项时因子按缺失/0/1 形态如实呈现——
        // 起 type 项入分解，未开/identity 时键不出现零漂移）；
        // sources 自候选元数据回带（by_id 已在场零额外查询，
        // 候选缺项的瞬时漂移防御路径回空）
        let bm25_by_id: HashMap<&str, &SearchHit> =
            plan.bm25.iter().map(|h| (h.id.as_str(), h)).collect();
        let mut hits = Vec::with_capacity(plan.order.len());
        for id in &plan.order {
            let score = plan.score_by_id.get(id.as_str()).copied().unwrap_or(0.0);
            let snippet = match bm25_by_id.get(id.as_str()) {
                Some(h) => h.snippet.clone(),
                None => by_id
                    .get(id.as_str())
                    .map(|m| excerpt_plain(&m.body))
                    .unwrap_or_default(),
            };
            let explanation = plan.explain.then(|| HitExplain {
                bm25_rank: plan.bm25_rank.get(id.as_str()).copied(),
                vec_rank: plan.vec_rank.get(id).copied(),
                rrf: plan.rrf_by_id.get(id).copied().unwrap_or(0.0),
                recency_boost: plan.explain_parts.get(id).and_then(|(b, _, _)| *b),
                confidence_w: plan
                    .explain_parts
                    .get(id)
                    .map(|(_, cw, _)| *cw)
                    .unwrap_or(0.0),
                type_w: plan.explain_parts.get(id).and_then(|(_, _, tw)| *tw),
                final_score: score,
            });
            hits.push(SearchHit {
                id: id.clone(),
                score,
                snippet,
                explain: explanation,
                sources: by_id
                    .get(id.as_str())
                    .map(|m| m.sources.clone())
                    .unwrap_or_default(),
            });
        }
        // 命中 id 异步回写 last_accessed_at（收口点——REST search /
        // MCP memory_search / UI 均经 hybrid_search，回写只此一处；失败仅
        // warn，见 [`Self::touch_hits_async`]）
        self.touch_hits_async(&hits);
        hits
    }
}
