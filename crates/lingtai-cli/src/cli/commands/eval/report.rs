//! 报告结构与打印（EvalReport JSON 键集 + 表格输出）。

use std::collections::BTreeMap;

use super::{SubsetMetrics, scope_prefix_state};
use crate::cli::i18n::ctf;
use crate::output::formatter::format_table;

/// 评测报告（JSON 输出形状；`mode` = "bm25" | "embedding"，`vectors` =
/// 播种后库里向量行数——embedding 态下为 0 说明嵌入端点未生效，读数
/// 无混合增益意义）。additive：`dataset` 溯源块与 `probe_hits`
/// （既有键全保留；外部路径 `suite` 置 "external"、`seed` 置 0——
/// 文件路径 / 不适用语义收编进 `dataset.source`）。
#[derive(Debug, serde::Serialize)]
pub(super) struct EvalReport {
    pub(super) suite: String,
    pub(super) seed: u64,
    /// 采纳注入条数/查询（`--adopt N`；0 = 未开启）
    pub(super) adopt: u32,
    pub(super) mode: String,
    pub(super) queries: usize,
    pub(super) corpus: usize,
    pub(super) vectors: u64,
    pub(super) k: Vec<usize>,
    pub(super) subsets: Subsets,
    pub(super) scope_prefix_ok: bool,
    /// scope-prefix 探针命中数（0 = 空命中，展示层标 n/a——拆信号）
    pub(super) probe_hits: usize,
    pub(super) dataset: DatasetInfo,
    /// QA-judge 读数（`--qa-judge`）：旗标关 = None → 键不出现
    /// （缺省报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) qa_judge: Option<QaJudgeMetrics>,
    /// pipeline 臂溯源块：`--sow pipeline` 才出现
    /// （memory 臂 None → 键不出现，缺省报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) pipeline: Option<PipelineInfo>,
    /// 检索/全流程延迟摘要（M98；samples>0 恒出——wire 基准随本
    /// 里程碑滚动）：读数落 testing.md 延迟/成本同口径表（D1）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) latency: Option<LatencyMetrics>,
    /// 记忆 bisect 读数段（spec 2026-12-09-memory-bisect）：per as-of
    /// 点检索指标 + 相邻 delta + 噪声带标注；旗标关 = 键不出现。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) bisect: Option<Vec<BisectPoint>>,
}

/// bisect 单点读数（as-of 检索指标 + 归因警示面）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) struct BisectPoint {
    pub(super) until: String,
    pub(super) mrr: f64,
    /// 最大 k 档 recall（单值摘要——逐 k 全档走主指标面）。
    pub(super) recall_at_max_k: f64,
    pub(super) n: usize,
    /// 相邻点 MRR 差（首点 = 0）。
    pub(super) delta_prev_mrr: f64,
    /// 噪声带标注：|delta| < [`BISECT_NOISE_BAND`]——带内差异不构成
    /// 归因证据（B 桶约束 + 本仓 0.94σ 自有读数）。
    pub(super) noise: bool,
}

/// 噪声带：本仓自有读数 +3.2pp ≈ 0.94σ——单跑差异落带内视为噪声
/// （多 seed 复跑才能收窄；git bisect 同构警告：自信的假箭头比没箭头糟）。
/// 聚合消费点在 [`crate::cli::commands::eval::metrics::bisect_points`]
///（同值内联——BisectPoint 类型面在此，聚合纯函数在 metrics）。
#[allow(dead_code)]
pub(super) const BISECT_NOISE_BAND: f64 = 0.032;

/// 延迟摘要块（M98）：检索段（REST 往返）与全流程（检索 + QA 链）的
/// P50/P95/P99（ms；HTTP 400 skip 查询不计样本）。
#[derive(Debug, serde::Serialize)]
pub(super) struct LatencyMetrics {
    pub(super) search_p50_ms: f64,
    pub(super) search_p95_ms: f64,
    pub(super) search_p99_ms: f64,
    pub(super) total_p50_ms: f64,
    pub(super) samples: usize,
}

/// 最近邻秩分位（线性插值；输入须升序）。空切片 0.0（零样本臂
/// latency 键整体缺席，不经此路）。
pub(super) fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = (sorted.len() as f64 - 1.0) * p;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    sorted[lo] + (sorted[hi] - sorted[lo]) * (idx - lo as f64)
}

/// pipeline 臂溯源块：13 臂消融账本的读数防混锚——
/// 同一份报告落盘后须能自证来自哪条打分轨。`scoring` = "segments"
/// （transcript 通道开：T/H 臂——ranked = transcript_hits 段 id）|
/// "pointers"（通道关：D 臂——蒸馏 hits 经 `lt:t:` 指针回溯，
/// [`super::pipeline::pipeline_pointer_ranked`]）；`segments` = 管线播种段数；
/// `pointer_resolved` / `pointer_unresolved` = 指针回溯命中 / 占位计数
/// （segments 轨恒 0/0——回溯面未启用）；`transcript_ctx_budget`
/// （`--qa-transcript-ctx-budget` 宽预算对照臂的读数防混——非缺省
/// 预算才出键，缺省 =16_000 臂键缺席零漂移）。
#[derive(Debug, serde::Serialize)]
pub(super) struct PipelineInfo {
    pub(super) scoring: &'static str,
    pub(super) segments: usize,
    pub(super) pointer_resolved: usize,
    pub(super) pointer_unresolved: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) transcript_ctx_budget: Option<usize>,
}

/// 数据集溯源块（additive）：`source` = "synth"（`--suite` 生成）
/// 或外部文件路径（`--dataset-file`）；`subsets` = 实际出现的子集名
/// （首见序去重，见 [`super::dataset::subset_names`]）。`skipped_queries`：
/// 查询语法类（HTTP 400）跳过的查询数——跳过项不进
/// recall/MRR 分母；synth 查询恒安全，该字段恒 0。
#[derive(Debug, serde::Serialize)]
pub(super) struct DatasetInfo {
    pub(super) source: String,
    /// 装载格式（`--dataset-format` / auto 探测产物）："lingtai" /
    /// "locomo" / "longmemeval"——dataset-file 路径恒有值；suite 路径无
    /// 文件语义 → None 键不出现（skip 缺省；由 run 层按 ReportOrigin
    /// 回填，eval_body 本身无格式上下文恒置 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) format: Option<String>,
    pub(super) memories: usize,
    pub(super) queries: usize,
    pub(super) subsets: Vec<String>,
    pub(super) skipped_queries: u32,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct Subsets {
    pub(super) lexical: SubsetMetrics,
    pub(super) paraphrase: SubsetMetrics,
    pub(super) all: SubsetMetrics,
}

// ---- QA-judge 链（--qa-judge：检索 top-k → chat 生成 → judge 0/1） ----

/// k-sweep 单点读数（`--qa-context-sweep` 的曲线点）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) struct ContextSweepPoint {
    pub(super) k: usize,
    pub(super) accuracy: f64,
    pub(super) n: usize,
    /// 相对首值（最小 k 基线）的准确率差——干扰净效应曲线。
    pub(super) delta_vs_first: f64,
}

/// sweep 累计 map → 曲线点（k 升序，BTreeMap 天然有序；delta 基线 =
/// 首点 accuracy；零分母点 accuracy 0.0 如实呈现）。
pub(super) fn context_sweep_points(sums: &BTreeMap<usize, (f64, usize)>) -> Vec<ContextSweepPoint> {
    let raw: Vec<(usize, f64, usize)> = sums
        .iter()
        .map(|(&k, &(s, n))| (k, if n > 0 { s / n as f64 } else { 0.0 }, n))
        .collect();
    let base = raw.first().map(|(_, a, _)| *a).unwrap_or(0.0);
    raw.into_iter()
        .map(|(k, accuracy, n)| ContextSweepPoint {
            k,
            accuracy,
            n,
            delta_vs_first: accuracy - base,
        })
        .collect()
}

/// QA-judge 指标块（报告顶层 `qa_judge` 键；旗标关 = [`Option::is_none`]
/// → 键不出现，缺省报告逐字节零漂移）。`n` = 进 QA 链的查询数（HTTP 400
/// skip、缺 answer 与生成空 content〔重试一次后仍空〕的查询
/// 不进分母）；`judge_parse_fail` = judge 输出非
/// 严格 "0"/"1" 的次数（该查询按 0 计，不剔分母）；`judge_model` =
/// 生成/judge 共用 chat 端点的模型名（读数溯源）。
#[derive(Debug, serde::Serialize)]
pub(super) struct QaJudgeMetrics {
    pub(super) score: f64,
    pub(super) n: usize,
    pub(super) judge_parse_fail: u32,
    pub(super) judge_model: String,
    /// 逐查询分数明细（opt-in）：仅
    /// `--qa-judge --qa-per-query` 双开时 Some（收集链恒收集不动——构造
    /// 门按旗标置 Some/None，体积面收窄；LOCOMO n≈1297 时 ~8k
    /// 行 pretty JSON）；长度 = `n`（进 QA 链查询数——HTTP 400 skip、
    /// 缺 answer 与生成空 content 跳过〔重试后仍空〕不进，parse fail 进且
    /// score=0.0）；仅 --qa-judge / qa
    /// 关 = None → 键不出现（qa 关时随 qa_judge 键整体缺席，缺省报告
    /// 逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) per_query: Option<Vec<PerQueryScore>>,
    /// per-subset 分层：键 = 查询 subset 名（LOCOMO
    /// 转换的 cat2 = temporal 类单列）；无 subset 查询（缺省
    /// [`super::dataset::SUBSET_DEFAULT`] 哨兵）不进桶；**随 --qa-judge 恒出**（qa 开
    /// 即填——报告面 additive 键，不挂 --qa-context-date；qa 关 =
    /// [`Option::is_none`]，随 qa_judge 键整体缺席，缺省报告逐字节
    /// 零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) by_subset: Option<BTreeMap<String, SubsetQa>>,
    /// `--qa-bootstrap-context` 溯源键：开 = QA 生成上下文由两路
    /// type 过滤前置命中（user/semantic top-3，去重前置于主路 top-5）
    /// 拼装（A3-1 消费层分层模拟，见 [`super::qa::bootstrap_context_hits`]）；
    /// 旗标关 = [`Option::is_none`] → 键不出现（报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) bootstrap_context: Option<bool>,
    /// `--qa-context-graph` 溯源键：开 = QA 生成上下文追加了 graph_hits
    /// 三元组文本（entity 读数批的 graph 臂）；旗标关 = 键不出现
    /// （报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) context_graph: Option<bool>,
    /// `--qa-context-sweep` 读数段（spec 2026-12-08-context-sweep）：per-k
    /// `{k, accuracy, n, delta_vs_first}`——干扰收益曲线（非单调 = 干扰
    /// 在场证据）；旗标关 = 键不出现（缺省报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) context_sweep: Option<Vec<ContextSweepPoint>>,
    /// 判分形态溯源：恒 "strict_0_1"（judge 严格 0/1 打分口径——qa
    /// 开即出；后续引入其他判分形态时在此区分）；qa 关 = 随 qa_judge 键
    /// 整体缺席。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) judge_form: Option<&'static str>,
    /// answerer token 计量：生成调用（complete_with_usage）逐题累计
    /// 的 usage——judge 的 8-token 判分调用沿 complete 不计量（口径对齐
    /// Mem0 memory-benchmarks 的 answerer 生成 token 面）；qa 关 = 随
    /// qa_judge 键整体缺席。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) token_usage: Option<TokenUsage>,
}

/// `qa_judge.token_usage` 块：answerer 生成调用的 usage 逐题累计
/// （prompt/completion 两计数，u64）。
#[derive(Debug, serde::Serialize, PartialEq)]
pub(super) struct TokenUsage {
    pub(super) prompt_tokens: u64,
    pub(super) completion_tokens: u64,
}

/// QA 子集读数（`by_subset` 桶）：`score` = 桶内 judge 均值、
/// `n` = 桶内查询数。
#[derive(Debug, serde::Serialize)]
pub(super) struct SubsetQa {
    pub(super) score: f64,
    pub(super) n: usize,
}

/// 逐查询 QA 分数（`per_query` 数组元素）：`idx` =
/// dataset.queries 下标（与源 dataset 行对齐——400-skip 的下标缺席，
/// 事后 join 按 idx 对齐文本做任意拆分）；`subset` = 查询 subset 名
/// （无 subset = [`super::dataset::SUBSET_DEFAULT`] 哨兵**原样记录**——by_subset 桶不
/// 收，本数组照记，分母与总分 `n` 同口径）；`score` = 该查询 judge 分
/// （parse fail 按 0.0 记——与总分「非法输出按 0 计不剔分母」同口径）。
#[derive(Debug, serde::Serialize)]
pub(super) struct PerQueryScore {
    pub(super) idx: usize,
    pub(super) subset: String,
    pub(super) score: f64,
}

pub(super) fn print_table(report: &EvalReport) {
    println!(
        "suite {} | seed {} | mode {} | queries {} | corpus {} | vectors {} | dataset {}",
        report.suite,
        report.seed,
        report.mode,
        report.queries,
        report.corpus,
        report.vectors,
        report.dataset.source
    );
    if report.vectors == 0 && report.mode != "bm25" {
        println!("{}", ctf("eval.note_no_vectors", &[]));
    }
    // 跳过计数对表格读者可见（明细示例行在 stderr；JSON 走
    // dataset.skipped_queries）
    if report.dataset.skipped_queries > 0 {
        println!(
            "{}",
            ctf(
                "eval.note_skipped",
                &[("n", &report.dataset.skipped_queries.to_string())]
            )
        );
    }
    let kcols: Vec<String> = report.k.iter().map(|k| format!("R@{k}")).collect();
    let mut headers: Vec<&str> = vec!["SUBSET", "N"];
    headers.extend(kcols.iter().map(String::as_str));
    headers.push("MRR");
    let row_of = |name: &str, m: &SubsetMetrics| -> Vec<String> {
        let mut r = vec![name.to_string(), m.n.to_string()];
        for kr in &m.recall_by_k {
            r.push(format!("{:.3}", kr.recall));
        }
        r.push(format!("{:.3}", m.mrr));
        r
    };
    let rows = vec![
        row_of("lexical", &report.subsets.lexical),
        row_of("paraphrase", &report.subsets.paraphrase),
        row_of("all", &report.subsets.all),
    ];
    println!("{}", format_table(&headers, &rows));
    // n/a = 探针零命中（空命中 ≠ 越界泄漏，无从断言）；
    // synth 路径四槽轮转保证有命中，正常读数不会出现 n/a
    println!(
        "scope-prefix sanity: {} (probe hits: {})",
        scope_prefix_state(report.scope_prefix_ok, report.probe_hits),
        report.probe_hits
    );
    // QA-judge 读数行（旗标关不打印——表格输出零漂移）
    if let Some(q) = &report.qa_judge {
        println!(
            "qa-judge: score {:.3} | n {} | judge_parse_fail {} | judge {}",
            q.score, q.n, q.judge_parse_fail, q.judge_model
        );
    }
}

#[cfg(test)]
mod context_sweep_tests {
    use super::*;

    fn m(pairs: &[(usize, f64, usize)]) -> BTreeMap<usize, (f64, usize)> {
        pairs.iter().map(|&(k, s, n)| (k, (s, n))).collect()
    }

    /// 曲线序（k 升序）、accuracy 归一、delta 基线 = 首点、非单调如实呈现。
    #[test]
    fn sweep_points_order_accuracy_and_delta() {
        // k=1 全对、k=3 一半、k=10 全错——干扰单调劣化曲线
        let pts = context_sweep_points(&m(&[(10, 0.0, 4), (1, 4.0, 4), (3, 2.0, 4)]));
        assert_eq!(pts.iter().map(|p| p.k).collect::<Vec<_>>(), vec![1, 3, 10]);
        let acc: Vec<f64> = pts.iter().map(|p| p.accuracy).collect();
        assert!((acc[0] - 1.0).abs() < 1e-12 && (acc[1] - 0.5).abs() < 1e-12 && acc[2] == 0.0);
        assert_eq!(pts[0].delta_vs_first, 0.0, "基线点 delta 恒 0");
        assert!((pts[1].delta_vs_first + 0.5).abs() < 1e-12);
        assert_eq!(pts[1].n, 4);
    }

    /// 峰值在中段（宽召回益后损）与零分母点如实呈现。
    #[test]
    fn sweep_points_peak_and_zero_denominator() {
        let pts = context_sweep_points(&m(&[(1, 1.0, 2), (3, 2.0, 2), (5, 1.0, 2)]));
        assert!(pts[1].delta_vs_first > 0.0, "中段峰 = 宽召回增益");
        assert!(pts[2].delta_vs_first < pts[1].delta_vs_first, "增益回落");
        let pts = context_sweep_points(&m(&[(1, 1.0, 0), (3, 1.0, 2)]));
        assert_eq!(pts[0].accuracy, 0.0, "零分母点 accuracy 0.0 如实呈现");
        assert_eq!(pts[0].n, 0);
    }
}
