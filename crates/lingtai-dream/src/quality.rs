//! 质量分层审计 pass（第十一位，spec 2026-12-08-quality-audit）：
//! type 五层（semantic/procedural/episodic/feedback/user）× active 的
//! 随机配额抽样 → LLM 单条三布尔质量评估 → **纯读数零动作**。
//!
//! 与纠错级（[`crate::audit_pass`]）分工：纠错审「episodic 对照底账的
//! 一致性」且有动作；本级审「各层记忆的质量分布」（stale 过时 /
//! misleading 误导 / trivial 琐碎）只产统计——审计估计面未校准前不产
//! 动作（跨域 A 桶精神：不装没校准的门）。`quality_sample = 0` = 整级
//! 关闭（成本闸门，entity_graph 同款）；无水位每轮独立抽样（audit 同
//! 款）。失败分类与编码级一致：单条 LLM 失败（HTTP 4xx/5xx、JSON 解析
//! 失败）→ 计数跳过；ChatClient 不可达 → 整轮 `Err`（无状态，下轮
//! 重新独立抽样）。稳态安静：无样本的轮次不落事件。

use std::sync::Arc;

use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryType, NewEvent};

use crate::common::{is_unreachable, strip_code_fence};

/// 质量审计 system prompt：单条三布尔评估（无对照集——跨条维度如冗余
/// 不在此面）；仅一个 JSON 对象输出。
pub const QUALITY_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆质量审计员，对单条记忆做抽样质量评估（无任何底账或上下文可对照，只凭记忆自身判断）。评估三个维度，各给布尔值：\
stale（过时：陈述的事实/状态大概率已被时间推翻或失效）、\
misleading（误导：表述有歧义、以偏概全或断章取义，照做会出错）、\
trivial（琐碎：无信息量或过于泛化，不值得占用检索位）。\
拿不准的维度一律 false（保守方向，宁可漏报不可误报）。\
仅输出一个 JSON 对象，形如：{\"stale\": false, \"misleading\": false, \"trivial\": false, \"reason\": \"一句话依据\"}，不要输出其他文字。";

/// 单轮每层配额的 LLM 出token上限（三布尔 + 一句话理由，收紧防话痨）。
pub const QUALITY_MAX_TOKENS: u32 = 256;

/// 送 LLM 的记忆正文字符上限（与编码级同量级防线）。
pub const QUALITY_MAX_CHARS: usize = 4000;

/// 分层轴：五型全层覆盖（画像源料 feedback/user 同在审计面）。
pub const QUALITY_STRATA: [MemoryType; 5] = [
    MemoryType::Semantic,
    MemoryType::Procedural,
    MemoryType::Episodic,
    MemoryType::Feedback,
    MemoryType::User,
];

/// 单层读数（事件 payload 的逐层形状）。
#[derive(Debug, Default, Clone, Copy, PartialEq, serde::Serialize)]
pub struct StratumCounters {
    pub sampled: usize,
    pub stale: usize,
    pub misleading: usize,
    pub trivial: usize,
    pub skipped_parse_fail: usize,
    pub errors: usize,
}

/// 一轮质量审计报告（层序 = [`QUALITY_STRATA`] 定义序）。
#[derive(Debug, Default, Clone, PartialEq)]
pub struct QualityReport {
    pub strata: Vec<(&'static str, StratumCounters)>,
    pub redacted: usize,
}

impl QualityReport {
    /// 本轮实际抽到过的样本总数（0 = 空转轮，不落事件）。
    pub fn total_sampled(&self) -> usize {
        self.strata.iter().map(|(_, c)| c.sampled).sum()
    }
}

/// 质量分层审计一轮：五层逐层抽样评估，有样本才落 `dream.quality`
/// 聚合事件（payload：逐层读数 + `sample_per` 配额 + `redacted` 计数）。
pub async fn quality_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    sample: usize,
    redact: bool,
) -> anyhow::Result<QualityReport> {
    let mut report = QualityReport::default();
    if sample == 0 {
        return Ok(report);
    }
    let limit = u32::try_from(sample).unwrap_or(u32::MAX);

    for stratum in QUALITY_STRATA {
        let t = stratum.as_str();
        let mut c = StratumCounters::default();
        let memories = lt.store.random_active_by_type(t, limit).await?;
        c.sampled = memories.len();
        for m in &memories {
            // 输入侧脱敏（audit 同款：title/body 送 LLM 前过滤）
            let mut red_n = 0usize;
            let title = if redact {
                m.title.as_deref().map(|x| {
                    let (out, n) = crate::redact::redact_text(x);
                    red_n += n;
                    out
                })
            } else {
                m.title.clone()
            };
            let body = if redact {
                let (b, n) = crate::redact::redact_text(&m.body);
                red_n += n;
                crate::common::truncate_chars(&b, QUALITY_MAX_CHARS).to_string()
            } else {
                crate::common::truncate_chars(&m.body, QUALITY_MAX_CHARS).to_string()
            };
            report.redacted += red_n;
            let user = serde_json::json!({
                "memory": { "type": t, "title": title, "body": body },
            });
            let raw = match crate::common::complete_metered(
                chat,
                "quality",
                QUALITY_SYSTEM_PROMPT,
                &user.to_string(),
                QUALITY_MAX_TOKENS,
            )
            .await
            {
                Ok(raw) => raw,
                Err(e) => {
                    if is_unreachable(&e) {
                        anyhow::bail!(
                            "dream quality round aborted at memory {}: chat unreachable: {e:#}",
                            m.id
                        );
                    }
                    tracing::warn!(memory_id = %m.id, error = %e,
                        "dream quality: chat call failed; skip memory");
                    c.errors += 1;
                    continue;
                }
            };
            match parse_quality(&raw) {
                Ok(q) => {
                    if q.stale || q.misleading || q.trivial {
                        tracing::debug!(memory_id = %m.id, reason = %q.reason,
                            "dream quality: flag hit");
                    }
                    c.stale += q.stale as usize;
                    c.misleading += q.misleading as usize;
                    c.trivial += q.trivial as usize;
                }
                Err(e) => {
                    tracing::warn!(memory_id = %m.id, error = %e,
                        "dream quality: output not parseable; skip memory");
                    c.skipped_parse_fail += 1;
                }
            }
        }
        report.strata.push((t, c));
    }

    // 稳态安静：有实际抽样的轮次才落事件（audit/encode 同款）
    if report.total_sampled() > 0 {
        let strata: serde_json::Map<String, serde_json::Value> = report
            .strata
            .iter()
            .map(|(t, c)| (t.to_string(), serde_json::to_value(c).unwrap_or_default()))
            .collect();
        let payload = serde_json::json!({
            "strata": strata,
            "sample_per": sample,
            "redacted": report.redacted,
        });
        lt.append_event(NewEvent {
            kind: crate::EVENT_DREAM_QUALITY.into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    }
    Ok(report)
}

/// LLM 三布尔输出的形状（stale/misleading/trivial 缺省容忍 false，
/// reason 缺省空串——保守方向）。
#[derive(Debug, Default, serde::Deserialize)]
struct RawQuality {
    #[serde(default)]
    stale: bool,
    #[serde(default)]
    misleading: bool,
    #[serde(default)]
    trivial: bool,
    #[serde(default)]
    reason: String,
}

/// 解析三布尔 JSON：复用 [`strip_code_fence`] 容忍围栏与前后闲聊；
/// 坏 JSON → 解析失败（skipped_parse_fail，读数不掺假）。
fn parse_quality(raw: &str) -> anyhow::Result<RawQuality> {
    serde_json::from_str(strip_code_fence(raw)).context("LLM output is not a quality JSON object")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 常量逐字在位：关键措辞抽样锁定（三维度 + 保守方向 + JSON 契约）。
    #[test]
    fn system_prompt_constant_locked() {
        assert!(QUALITY_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆质量审计员"));
        assert!(QUALITY_SYSTEM_PROMPT.contains("stale（过时"));
        assert!(QUALITY_SYSTEM_PROMPT.contains("misleading（误导"));
        assert!(QUALITY_SYSTEM_PROMPT.contains("trivial（琐碎"));
        assert!(QUALITY_SYSTEM_PROMPT.contains("拿不准的维度一律 false"));
        assert!(QUALITY_SYSTEM_PROMPT.contains("仅输出一个 JSON 对象"));
        assert!(QUALITY_SYSTEM_PROMPT.contains(
            r#"{"stale": false, "misleading": false, "trivial": false, "reason": "一句话依据"}"#
        ));
    }

    /// 解析：裸 JSON / 围栏 + 闲聊容忍 / 缺键缺省 false / 坏 JSON 拒。
    #[test]
    fn parse_quality_tolerance_and_defaults() {
        let q = parse_quality(r#"{"stale": true, "reason": "版本已过时"}"#).unwrap();
        assert!(q.stale);
        assert!(!q.misleading, "缺键缺省 false");
        assert!(!q.trivial);
        assert_eq!(q.reason, "版本已过时");
        let chatty = "评估完成：\n```json\n{\"stale\":false,\"misleading\":true,\"trivial\":false,\"reason\":\"以偏概全\"}\n```\n以上。";
        let q = parse_quality(chatty).unwrap();
        assert!(q.misleading, "围栏 + 闲聊容忍");
        assert!(
            parse_quality("这不是 JSON").is_err(),
            "坏 JSON → 解析失败（读数不掺假）"
        );
        assert!(parse_quality("[1,2,3]").is_err(), "非对象 JSON 同样拒");
    }

    /// 分层轴与 MemoryType 对齐（五型 wire 值锁——事件 payload 键单源）。
    #[test]
    fn strata_cover_all_five_types() {
        let names: Vec<&str> = QUALITY_STRATA.iter().map(|t| t.as_str()).collect();
        assert_eq!(
            names,
            vec!["semantic", "procedural", "episodic", "feedback", "user"]
        );
    }

    /// 报告聚合：total_sampled = 各层之和（0 = 空转轮）。
    #[test]
    fn report_total_sampled_sums_strata() {
        let r = QualityReport::default();
        assert_eq!(r.total_sampled(), 0);
        let r = QualityReport {
            strata: vec![
                (
                    "semantic",
                    StratumCounters {
                        sampled: 3,
                        stale: 1,
                        ..Default::default()
                    },
                ),
                (
                    "user",
                    StratumCounters {
                        sampled: 2,
                        ..Default::default()
                    },
                ),
            ],
            redacted: 0,
        };
        assert_eq!(r.total_sampled(), 5);
    }
}
