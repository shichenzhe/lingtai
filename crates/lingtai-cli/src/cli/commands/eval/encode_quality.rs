//! encode 产出质量评测臂（spec `2026-12-06-lingtai-encode-quality-eval-design.md`）：
//! 金标对照 LLM-judge 四态判分 → 三读数（gold_recall / precision /
//! empty_case_pass）。真 LLM 判分链经 `lingtai eval --encode-quality` 显式
//! 跑（读数不进 CI，R-Q3）；本文件的装载/聚合/解析/渲染全为纯函数
//! （确定性子集随 test-all）。

/// 内嵌金标语料（与测试/评测同源单点；金标只经人工 PR 演进——建库 LLM
/// 不进读数链，R-Q2）。
pub(crate) const ENCODE_GOLD_JSON: &str = include_str!("encode_gold.json");

/// 金标条目（期望记忆）：judge 对照以 body 语义为主，title/tags 辅助。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct GoldItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    pub(crate) body: String,
    pub(crate) r#type: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) tags: Vec<String>,
}

/// 单条金标 case：transcript（`[user]/[assistant]` 多行文本，与 hooks
/// 上报形态一致）+ 期望记忆集（空数组 = 噪声 case 期望零产出）。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct GoldCase {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) transcript: String,
    #[serde(default)]
    pub(crate) gold: Vec<GoldItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
}

/// 金标语料整体。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct GoldCorpus {
    pub(crate) version: u32,
    pub(crate) cases: Vec<GoldCase>,
}

/// type 五值白名单（与 `MemoryType` 同集；金标装载层独立校验——评测
/// 面不引 store 类型，保持 cli 组合根自包含）。
const GOLD_TYPES: [&str; 5] = ["episodic", "semantic", "procedural", "feedback", "user"];

/// 装载 + 校验（spec §7-1）：schema 反序列化 + type 白名单 + case id
/// 全局唯一 + gold body 非纯空白。空 gold 合法（噪声 case）。
pub(crate) fn parse_gold(raw: &str) -> anyhow::Result<GoldCorpus> {
    let c: GoldCorpus =
        serde_json::from_str(raw).context("encode gold corpus is not valid JSON")?;
    let mut seen = std::collections::HashSet::new();
    for case in &c.cases {
        anyhow::ensure!(
            seen.insert(case.id.as_str()),
            "encode gold case id 重复：{}",
            case.id
        );
        anyhow::ensure!(
            !case.transcript.trim().is_empty(),
            "encode gold case {} transcript 为空",
            case.id
        );
        for (i, g) in case.gold.iter().enumerate() {
            anyhow::ensure!(
                GOLD_TYPES.contains(&g.r#type.as_str()),
                "encode gold case {} 条目 #{i} type 非法：{}（白名单 {:?}）",
                case.id,
                g.r#type,
                GOLD_TYPES
            );
            anyhow::ensure!(
                !g.body.trim().is_empty(),
                "encode gold case {} 条目 #{i} body 为纯空白",
                case.id
            );
        }
    }
    Ok(c)
}

use anyhow::Context as _;

// ---- 四态 → 三读数（spec §4.5） ----

/// 单 case 判分结果（judge 输出 + case 元数据的归一形态）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CaseVerdict {
    pub(crate) gold: usize,
    pub(crate) produced: usize,
    pub(crate) covered: usize,
    pub(crate) partial: usize,
    pub(crate) missed: usize,
    pub(crate) spurious: usize,
    /// 金标为空数组的噪声 case（empty_case_pass 的分母成员）。
    pub(crate) expect_empty: bool,
    /// judge 调用/解析失败（fail-open：剔出三指标、单列计数）。
    pub(crate) judge_error: bool,
}

/// 三读数汇总（宏平均口径）：None = 分母为零（读数缺席而非 0——
/// 「没有可评的」与「评出 0」语义不同）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct QualityMetrics {
    /// Σ(covered + 0.5·partial) / Σgold（judge_error case 剔除）。
    pub(crate) gold_recall: Option<f64>,
    /// Σ(covered + 0.5·partial) / Σproduced（produced=0 的 case 剔除）。
    pub(crate) precision: Option<f64>,
    /// 期望空 case 中实际零产出的 (通过数, 总数)。
    pub(crate) empty_case_pass: Option<(usize, usize)>,
    /// judge 失败 case 数（单列不进任何分母）。
    pub(crate) judge_errors: usize,
}

/// 聚合（纯函数，测试锁 spec §4.5 全部分母规则）。
pub(crate) fn aggregate(vs: &[CaseVerdict]) -> QualityMetrics {
    let mut num = 0.0f64;
    let mut gold_n = 0usize;
    let mut prec_num = 0.0f64;
    let mut produced_n = 0usize;
    let mut empty_pass = 0usize;
    let mut empty_total = 0usize;
    for v in vs.iter().filter(|v| !v.judge_error) {
        num += v.covered as f64 + 0.5 * v.partial as f64;
        gold_n += v.gold;
        // produced=0（无论是否期望空）不进 precision 分母——零除防护
        if v.produced > 0 {
            prec_num += v.covered as f64 + 0.5 * v.partial as f64;
            produced_n += v.produced;
        }
        if v.expect_empty {
            empty_total += 1;
            if v.produced == 0 {
                empty_pass += 1;
            }
        }
    }
    let judge_errors = vs.iter().filter(|v| v.judge_error).count();
    QualityMetrics {
        gold_recall: (gold_n > 0).then(|| num / gold_n as f64),
        precision: (produced_n > 0).then(|| prec_num / produced_n as f64),
        empty_case_pass: (empty_total > 0).then_some((empty_pass, empty_total)),
        judge_errors,
    }
}

// ---- judge 输出解析（spec §4.4） ----

/// 金标条四态（covered/partial/missed；spurious 属产出侧）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Covered,
    Partial,
    Missed,
}

/// 单金标条判定：`idx` = 金标数组下标，`by` = 覆盖它的产出条下标
///（missed 时 None）。
#[derive(Debug, Clone)]
pub(crate) struct GoldVerdict {
    pub(crate) idx: usize,
    pub(crate) status: Verdict,
    pub(crate) by: Option<usize>,
}

/// judge 整 case 输出的归一形态：金标判定 + spurious 产出条下标集。
#[derive(Debug, Clone)]
pub(crate) struct JudgeOutput {
    pub(crate) gold_verdicts: Vec<GoldVerdict>,
    pub(crate) spurious_idx: Vec<usize>,
}

/// judge 输出 wire 形态（serde 面；wire 的 status/by 原样，范围校验
/// 在解析后做——越界即 Err，调用方计 judge_error fail-open）。
#[derive(serde::Deserialize)]
struct RawJudge {
    #[serde(default)]
    gold_verdicts: Vec<RawGoldVerdict>,
    #[serde(default)]
    produced_spurious: Vec<RawSpurious>,
}

#[derive(serde::Deserialize)]
struct RawGoldVerdict {
    idx: serde_json::Value,
    status: String,
    by: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct RawSpurious {
    idx: serde_json::Value,
}

/// 解析 judge 输出：`gold_n`/`produced_n` 为该 case 的金标与产出条数
///（范围校验基准）。围栏容错 = 首 `{` 到末 `}` 切片（qa/promote 同款
/// 手法）。任何形态不符 → Err（宽解析会把模型发挥当读数——沿 qa.rs
/// parse_judge「宁计 fail 不猜分」纪律）。
pub(crate) fn parse_judge(
    raw: &str,
    gold_n: usize,
    produced_n: usize,
) -> anyhow::Result<JudgeOutput> {
    let s = raw.trim();
    let start = s.find('{').context("judge output has no JSON object")?;
    let end = s.rfind('}').context("judge output has no JSON object")?;
    anyhow::ensure!(start < end, "judge output JSON object is empty range");
    let r: RawJudge = serde_json::from_str(&s[start..=end])
        .context("judge output is not valid JSON")?;
    let mut out = JudgeOutput { gold_verdicts: Vec::new(), spurious_idx: Vec::new() };
    for v in r.gold_verdicts {
        let idx = v
            .idx
            .as_u64()
            .context("judge gold_verdicts[].idx is not a non-negative integer")?
            as usize;
        anyhow::ensure!(idx < gold_n, "judge gold idx {idx} out of range (gold_n={gold_n})");
        let status = match v.status.as_str() {
            "covered" => Verdict::Covered,
            "partial" => Verdict::Partial,
            "missed" => Verdict::Missed,
            other => anyhow::bail!("judge gold status 非法：{other}"),
        };
        let by = v
            .by
            .as_u64()
            .map(|b| b as usize)
            .map(|b| {
                anyhow::ensure!(b < produced_n, "judge `by` {b} out of range (produced_n={produced_n})");
                Ok(b)
            })
            .transpose()?;
        out.gold_verdicts.push(GoldVerdict { idx, status, by });
    }
    for sp in r.produced_spurious {
        let idx = sp
            .idx
            .as_u64()
            .context("judge produced_spurious[].idx is not a non-negative integer")?
            as usize;
        anyhow::ensure!(
            idx < produced_n,
            "judge spurious idx {idx} out of range (produced_n={produced_n})"
        );
        out.spurious_idx.push(idx);
    }
    Ok(out)
}

/// encode 质量判分 system prompt（沿 qa.rs judge 常量先例；中文指引 +
/// 只依据给定材料 + 输出 JSON 契约 + partial 判据）。
pub(crate) const JUDGE_SYSTEM_PROMPT: &str = "你是记忆提炼质量的评审器。输入是两部分材料：\
【金标】该会话人工标注的期望记忆列表；【产出】记忆系统实际提炼出的条目列表。\
你只依据给定材料判定，不引入外部知识，不臆测材料外的事实。\n\
判定规则：\n\
1. 对【金标】的每一条（按 idx），判断其语义是否被【产出】某条覆盖：\
关键信息完整保留 = covered；关键信息缺过半（或仅覆盖次要细节）= partial；\
无任何产出条覆盖 = missed。by 字段填覆盖它的产出条 idx（missed 填 null）。\n\
2. 对【产出】中不被任何金标条语义覆盖的条目（闲聊复述、无记忆价值、\
与金标无关的幻觉），在 produced_spurious 列出其 idx 与一句话理由。\n\
只输出一个 JSON 对象，不要输出任何其他文字：\n\
{\"gold_verdicts\":[{\"idx\":0,\"status\":\"covered\",\"by\":0}],\
\"produced_spurious\":[{\"idx\":1,\"reason\":\"一句话理由\"}]}";

// ---- 报告渲染（spec §4.6 双形态：stdout 表格 + JSON） ----

/// 报告行（逐 case 明细）。
#[derive(Debug, Clone)]
pub(crate) struct CaseRow {
    pub(crate) id: String,
    pub(crate) gold: usize,
    pub(crate) produced: usize,
    pub(crate) covered: usize,
    pub(crate) partial: usize,
    pub(crate) missed: usize,
    pub(crate) spurious: usize,
    pub(crate) judge_error: bool,
}

fn opt_metric(v: Option<f64>) -> String {
    v.map(|x| format!("{:.3}", x)).unwrap_or_else(|| "-".into())
}

fn opt_pair(v: Option<(usize, usize)>) -> String {
    v.map(|(p, t)| format!("{p}/{t}")).unwrap_or_else(|| "-".into())
}

/// 表格形态（eval report.rs 同款 `format_table` 惯例；judge_error 行
/// 计数列渲染 ERR）。
pub(crate) fn render_table(rows: &[CaseRow], m: &QualityMetrics) -> String {
    let headers = [
        "CASE", "GOLD", "PROD", "COV", "PART", "MISS", "SPUR", "JUDGE",
    ];
    let body: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            if r.judge_error {
                vec![
                    r.id.clone(),
                    r.gold.to_string(),
                    r.produced.to_string(),
                    "ERR".into(),
                    "ERR".into(),
                    "ERR".into(),
                    "ERR".into(),
                    "ERR".into(),
                ]
            } else {
                vec![
                    r.id.clone(),
                    r.gold.to_string(),
                    r.produced.to_string(),
                    r.covered.to_string(),
                    r.partial.to_string(),
                    r.missed.to_string(),
                    r.spurious.to_string(),
                    "ok".into(),
                ]
            }
        })
        .collect();
    let mut out = crate::output::formatter::format_table(&headers, &body);
    out.push_str(&format!(
        "\ngold_recall={} precision={} empty_case_pass={} judge_errors={}\n",
        opt_metric(m.gold_recall),
        opt_metric(m.precision),
        opt_pair(m.empty_case_pass),
        m.judge_errors
    ));
    out
}

/// JSON 形态（`{"metrics": {...}, "cases": [...]}`；缺席读数 = null）。
pub(crate) fn render_json_value(rows: &[CaseRow], m: &QualityMetrics) -> serde_json::Value {
    serde_json::json!({
        "metrics": {
            "gold_recall": m.gold_recall,
            "precision": m.precision,
            "empty_case_pass": m.empty_case_pass.map(|(p, t)| serde_json::json!({"pass": p, "total": t})),
            "judge_errors": m.judge_errors,
        },
        "cases": rows.iter().map(|r| serde_json::json!({
            "id": r.id, "gold": r.gold, "produced": r.produced,
            "covered": r.covered, "partial": r.partial, "missed": r.missed,
            "spurious": r.spurious, "judge_error": r.judge_error,
        })).collect::<Vec<_>>(),
    })
}
