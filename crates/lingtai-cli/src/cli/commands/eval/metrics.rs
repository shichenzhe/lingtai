//! 指标聚合（KRecall@k / MRR——按子集分列的打分面）。

/// 单 k 的 recall 值（JSON 形状 {"k": 5, "recall": 1.0}）。
#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct KRecall {
    pub(super) k: usize,
    pub(super) recall: f64,
}

/// 一个子集的指标。
#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct SubsetMetrics {
    pub(super) n: usize,
    pub(super) recall_by_k: Vec<KRecall>,
    pub(super) mrr: f64,
}

/// 打完分的单条查询（ranked 为检索返回序的 id 列表）。
pub(super) struct ScoredCase {
    pub(super) subset: String,
    pub(super) gold: Vec<String>,
    pub(super) ranked: Vec<String>,
}

/// 子集指标：recall@k = |gold ∩ top-k| / |gold| 的均值；MRR = 首个 gold
/// 命中名次倒数的均值（缺席计 0）。
pub(super) fn subset_metrics(cases: &[ScoredCase], ks: &[usize]) -> SubsetMetrics {
    let n = cases.len();
    let recall_by_k = ks
        .iter()
        .map(|&k| {
            let sum: f64 = cases
                .iter()
                .map(|c| {
                    let hit = c
                        .ranked
                        .iter()
                        .take(k)
                        .filter(|id| c.gold.contains(id))
                        .count();
                    hit as f64 / c.gold.len() as f64
                })
                .sum();
            KRecall {
                k,
                recall: if n > 0 { sum / n as f64 } else { 0.0 },
            }
        })
        .collect();
    let mrr_sum: f64 = cases
        .iter()
        .map(|c| {
            c.ranked
                .iter()
                .position(|id| c.gold.contains(id))
                .map(|p| 1.0 / (p + 1) as f64)
                .unwrap_or(0.0)
        })
        .sum();
    SubsetMetrics {
        n,
        recall_by_k,
        mrr: if n > 0 { mrr_sum / n as f64 } else { 0.0 },
    }
}
