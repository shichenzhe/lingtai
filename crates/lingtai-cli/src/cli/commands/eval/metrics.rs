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

/// 打完分的单条查询（ranked 为检索返回序的 id 列表）；`idx` 是它在源
/// 数据集里的查询行下标——被跳过的查询不进来，下标因此可以不连续。
pub(super) struct ScoredCase {
    pub(super) idx: usize,
    pub(super) subset: String,
    pub(super) gold: Vec<String>,
    pub(super) ranked: Vec<String>,
}

/// 逐题明细的一行：`idx` = 源数据集里的查询行下标（跳过的题下标缺席；
/// 与 QA 面 `per_query` 同口径）。
#[derive(serde::Serialize)]
pub(super) struct DumpedCase<'a> {
    pub(super) idx: usize,
    pub(super) subset: &'a str,
    pub(super) gold: &'a [String],
    pub(super) ranked: &'a [String],
}

/// 逐题明细落盘的正文（JSON Lines）：每条用例一行独立 JSON 对象、行间
/// 换行分隔、末尾带换行——检索 A/B 逐题配对的数据源；空输入 → 空串。
pub(super) fn dump_lines(cases: &[ScoredCase]) -> String {
    let mut out = String::new();
    for c in cases {
        let line = serde_json::to_string(&DumpedCase {
            idx: c.idx,
            subset: &c.subset,
            gold: &c.gold,
            ranked: &c.ranked,
        })
        .expect("ScoredCase 只有字符串与下标，序列化不会失败");
        out.push_str(&line);
        out.push('\n');
    }
    out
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

/// bisect 聚合（spec 2026-12-09-memory-bisect，纯函数测试锁）：per-ts
/// subset_metrics → 点序列；delta 基线 = 前一点 MRR；噪声带
/// |delta| < 0.032（本仓 0.94σ 读数——带内差异不构成归因证据）。
pub(super) fn bisect_points(
    cases: &[(String, Vec<ScoredCase>)],
    ks: &[usize],
) -> Vec<crate::cli::commands::eval::report::BisectPoint> {
    const NOISE_BAND: f64 = 0.032;
    let max_k = ks.last().copied().unwrap_or(1);
    let mut prev_mrr: Option<f64> = None;
    cases
        .iter()
        .map(|(until, cs)| {
            let m = subset_metrics(cs, ks);
            let recall = m
                .recall_by_k
                .iter()
                .find(|r| r.k == max_k)
                .map(|r| r.recall)
                .unwrap_or(0.0);
            let delta = prev_mrr.map_or(0.0, |p| m.mrr - p);
            // 首点无前值 = 无归因基线，恒标 noise（防把绝对值当 delta 读）
            let noise = prev_mrr.is_none_or(|p| (m.mrr - p).abs() < NOISE_BAND);
            prev_mrr = Some(m.mrr);
            crate::cli::commands::eval::report::BisectPoint {
                until: until.clone(),
                mrr: m.mrr,
                recall_at_max_k: recall,
                n: m.n,
                delta_prev_mrr: delta,
                noise,
            }
        })
        .collect()
}

#[cfg(test)]
mod bisect_tests {
    use super::*;

    fn case(gold: &[&str], ranked: &[&str]) -> ScoredCase {
        ScoredCase {
            idx: 0,
            subset: "s".into(),
            gold: gold.iter().map(|s| s.to_string()).collect(),
            ranked: ranked.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// 聚合锁：per-ts 指标、相邻 delta、噪声带边界（3.2pp 内 = noise）。
    #[test]
    fn bisect_points_delta_and_noise_band() {
        let ks = &[5usize];
        let cases = vec![
            (
                "2026-11-01T00:00:00Z".to_string(),
                vec![case(&["a"], &["a"])],
            ),
            (
                "2026-11-15T00:00:00Z".to_string(),
                vec![case(&["a"], &["b", "a"])],
            ),
            (
                "2026-12-01T00:00:00Z".to_string(),
                vec![case(&["a"], &["a"])],
            ),
        ];
        let pts = bisect_points(&cases, ks);
        assert_eq!(pts.len(), 3);
        assert!((pts[0].mrr - 1.0).abs() < 1e-12, "首点全命中");
        assert!((pts[1].mrr - 0.5).abs() < 1e-12, "次点 rank2");
        assert!((pts[1].delta_prev_mrr + 0.5).abs() < 1e-12);
        assert!(!pts[1].noise, "50pp 落带外");
        assert!(pts[0].noise, "首点恒 noise（无前值不构成归因）");
        assert_eq!(pts[0].delta_prev_mrr, 0.0);
        // 带外大差异（50pp）后再验带内边界：完全同分点 delta=0 < 3.2pp
        let tiny = vec![
            ("t1".to_string(), vec![case(&["a"], &["a"])]),
            (
                "t2".to_string(),
                vec![case(&["a"], &["a"]), case(&["x"], &["x"])],
            ),
        ];
        let pts = bisect_points(&tiny, ks);
        assert_eq!(pts[1].delta_prev_mrr, 0.0);
        assert!(pts[1].noise, "带内差异标 noise（|delta| < 3.2pp）");
    }
}

#[cfg(test)]
mod dump_tests {
    use super::*;

    /// 逐题明细：每条用例一行独立 JSON（`idx` = 源数据集的查询行下标——
    /// 中间被跳过的题不占号，所以可以是 0 与 2；`subset` / `gold` /
    /// `ranked` 逐项等于输入），行间换行分隔、末尾带换行；空输入 → 空串。
    #[test]
    fn dump_lines_one_json_object_per_case_with_idx() {
        let cases = vec![
            ScoredCase {
                idx: 0,
                subset: "lexical".into(),
                gold: vec!["g0".into()],
                ranked: vec!["g0".into(), "x".into()],
            },
            ScoredCase {
                // 源数据集第 2 行——第 1 行是被跳过的题，不在这份明细里
                idx: 2,
                subset: "paraphrase".into(),
                gold: vec!["g1".into(), "g2".into()],
                ranked: vec![],
            },
        ];
        let out = dump_lines(&cases);
        assert_eq!(out.matches('\n').count(), 2, "每条用例一行：{out:?}");
        assert!(out.ends_with('\n'));
        for (i, line) in out.lines().enumerate() {
            let v: serde_json::Value = serde_json::from_str(line).expect("每行是独立 JSON 对象");
            assert_eq!(
                v["idx"], cases[i].idx,
                "idx = 源数据集的行下标，不是明细里的位置 {i}"
            );
            assert_eq!(v["subset"], cases[i].subset);
            assert_eq!(v["gold"], serde_json::json!(cases[i].gold));
            assert_eq!(v["ranked"], serde_json::json!(cases[i].ranked));
        }
        assert_eq!(dump_lines(&[]), "");
    }
}
