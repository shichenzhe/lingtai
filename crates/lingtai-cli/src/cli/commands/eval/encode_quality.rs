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
