//! encode 写入时校验（纵向）：每条候选记忆入库前，对照编码器刚看过的
//! 那一段原文裁决一次——原文按内容哈希寻址，一对（记忆 × 原文）从写入起
//! 不变，写入时判一次即终判，不设事后抽查。
//!
//! 判决器原样沿自抽查 pass（[`CHECK_SYSTEM_PROMPT`]），四值 verdict；
//! 裁决与处置都在本模块（[`check_and_apply`]，encode 的入库循环逐条
//! 调用）：consistent / coexist / unverifiable 照写；contradictory 且
//! 给得出更正 → 正文换成更正；contradictory 无更正 → 留 pending 人审
//! （unverifiable 不拦：这一判在测量里误拦多，不作拦阻依据）。更正与
//! 留审两种处置带回判词（更正的另带原稿，见 [`Note`]），由 encode 随
//! 事件落库——自动批准的每一行都查得到「改了什么、凭什么」。
//!
//! 增益件非正确性前置：调用失败（HTTP 4xx/5xx、连接不可达）与输出不可
//! 解析一律归 [`Outcome::Failed`]（原因随行带回），处置一律放行——
//! 判定器失效时 encode 退回没有校验时的行为。判定端点不可达时每次
//! 调用都要等满超时，[`StreakBreaker`] 按连续失败熔断（一轮一个、
//! 跨 owner 共用——端点不可达是轮级属性），刚打开时告警一次。
//!
//! 熔断只兜「调用失败」，不兜「慢而不坏」：判别端迟迟不回时，一轮
//! encode 最多被拖长「候选条数 × 单次调用超时」。
//!
//! 输入侧（title / body / 原文）由 encode 先行脱敏后传入；产出侧
//! （reason、correction）在本模块过滤，命中数经出参累计。

use crate::common::{complete_metered, strip_code_fence};
use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_types::model::{MemoryStatus, NewMemory};

/// 写入时校验的 system prompt：给一条从会话流水提炼出的记忆和该流水的
/// 原文，判断记忆陈述是否与流水事实矛盾。四值 verdict + 可选 correction。
pub const CHECK_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆审计员。给你一条从会话流水提炼出的记忆和该流水的原文，判断记忆陈述是否与流水事实矛盾。
verdict 取值：consistent（流水支持该记忆）/ contradictory（流水显示记忆陈述有误）/ coexist（两者皆真：视角或时间尺度不同，不构成矛盾）/ unverifiable（流水中找不到依据）。
contradictory 时可附 correction 字段：从流水原文提取的正确事实表述（一句话、自含、可直接作记忆正文）；给不出则省略该字段。
verdict 为 contradictory 时附 confidence 字段（0-1 小数，该矛盾判定的置信度）；其余 verdict 省略该字段。
输出：仅一个 JSON 对象 {\"verdict\": \"...\", \"reason\": \"一句话依据\", \"correction\": \"正确事实表述（仅 contradictory 且给得出时附）\", \"confidence\": 0.0}，无其他文字。";

/// 单次裁决的输出上限：判决正文是一个小 JSON，余量留给推理——思考模型
/// 会先把输出额度花在推理上，上限太小正文为空。
pub const CHECK_MAX_TOKENS: u32 = 4096;

/// 连续失败熔断阈值：达到后本轮余下条目不再校验（判定端点不可达时
/// 每次调用都等满超时，不设闸 encode 每轮为每条候选记忆白等一次）。
pub const CHECK_FAIL_STREAK: usize = 5;

/// 四值判决。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Consistent,
    Coexist,
    Contradictory,
    Unverifiable,
}

/// 单条校验的结局（无 `Err` 变体——失败一律放行，见模块文档）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 判决落定；`correction` 仅 contradictory 且模型给得出时非空串。
    Decided {
        verdict: Verdict,
        reason: String,
        correction: String,
    },
    /// 调用失败或输出不可解析；`error` 是错误链全文（调用方记日志用）。
    Failed { error: String },
}

/// 连续失败熔断器：一次 encode 轮内持有（各 owner 共用），连续
/// [`CHECK_FAIL_STREAK`] 次失败后开启；开启后不再自愈（一轮一换，下轮
/// 重新判定端点状态）。
#[derive(Debug, Default)]
pub struct StreakBreaker {
    consecutive_failures: usize,
    open: bool,
}

impl StreakBreaker {
    pub fn allows(&self) -> bool {
        !self.open
    }

    /// 记一步：成功清零、失败累加；返回熔断器是否**刚**打开（调用方据此
    /// 告警一次）。
    pub fn record(&mut self, ok: bool) -> bool {
        if ok {
            self.consecutive_failures = 0;
            return false;
        }
        self.consecutive_failures += 1;
        if self.consecutive_failures >= CHECK_FAIL_STREAK && !self.open {
            self.open = true;
            return true;
        }
        false
    }
}

/// 一条候选记忆对照它的源段原文裁决一次。`title` / `body` / `transcript`
/// 均为送模型前的最终形态（已脱敏、已截断）；`redact` 为 true 时过滤
/// 产出的 reason 与 correction，命中数累加进 `redacted`。
pub async fn write_check(
    chat: &ChatClient,
    title: Option<&str>,
    body: &str,
    transcript: &str,
    redact: bool,
    redacted: &mut usize,
) -> Outcome {
    // title 保持 Option 形态（None 序列化为 null）——与抽查 pass 的请求体同形
    let user = serde_json::json!({
        "memory": { "title": title, "body": body },
        "transcript_content": transcript,
    });
    let raw = match complete_metered(
        chat,
        "check",
        CHECK_SYSTEM_PROMPT,
        &user.to_string(),
        CHECK_MAX_TOKENS,
    )
    .await
    {
        Ok(raw) => raw,
        Err(e) => {
            return Outcome::Failed {
                error: format!("{e:#}"),
            };
        }
    };
    let (verdict, reason, correction) = match parse_verdict(&raw) {
        Ok(v) => v,
        Err(e) => {
            return Outcome::Failed {
                error: format!("{e:#}"),
            };
        }
    };
    let (reason, rn) = filter(reason, redact);
    let (correction, cn) = filter(correction, redact);
    *redacted += rn + cn;
    Outcome::Decided {
        verdict,
        reason,
        correction,
    }
}

fn filter(text: String, redact: bool) -> (String, usize) {
    if redact {
        redact_text(&text)
    } else {
        (text, 0)
    }
}

/// LLM 裁决输出的形状（reason / correction 缺失或显式 null 都容忍为空
/// 串——模型常用 null 表示「给不出更正」，不当解析失败；confidence 字段
/// 不读——置信门槛随抽查 pass 的自动作废动作一并退役）。
#[derive(serde::Deserialize)]
struct RawVerdict {
    verdict: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    correction: Option<String>,
}

/// 解析裁决 JSON：先提取 JSON 载荷切片（容忍围栏与前后闲聊），再校验
/// verdict 取值；坏 JSON / 未知 verdict 均为解析失败。
fn parse_verdict(raw: &str) -> anyhow::Result<(Verdict, String, String)> {
    let v: RawVerdict = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a verdict JSON object")?;
    let verdict = match v.verdict.as_str() {
        "consistent" => Verdict::Consistent,
        "contradictory" => Verdict::Contradictory,
        "coexist" => Verdict::Coexist,
        "unverifiable" => Verdict::Unverifiable,
        other => anyhow::bail!("unknown verdict: {other:?}"),
    };
    Ok((
        verdict,
        v.reason.unwrap_or_default(),
        v.correction.unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// prompt 与抽查 pass 用过的是同一份字节（测量在这份 prompt 上做的）
    #[test]
    fn check_prompt_is_the_retired_audit_prompt() {
        assert_eq!(CHECK_SYSTEM_PROMPT, "你是 LingTai 灵台的记忆审计员。给你一条从会话流水提炼出的记忆和该流水的原文，判断记忆陈述是否与流水事实矛盾。
verdict 取值：consistent（流水支持该记忆）/ contradictory（流水显示记忆陈述有误）/ coexist（两者皆真：视角或时间尺度不同，不构成矛盾）/ unverifiable（流水中找不到依据）。
contradictory 时可附 correction 字段：从流水原文提取的正确事实表述（一句话、自含、可直接作记忆正文）；给不出则省略该字段。
verdict 为 contradictory 时附 confidence 字段（0-1 小数，该矛盾判定的置信度）；其余 verdict 省略该字段。
输出：仅一个 JSON 对象 {\"verdict\": \"...\", \"reason\": \"一句话依据\", \"correction\": \"正确事实表述（仅 contradictory 且给得出时附）\", \"confidence\": 0.0}，无其他文字。");
    }

    fn decided(raw: &str) -> (Verdict, String, String) {
        parse_verdict(raw).unwrap()
    }

    #[test]
    fn parse_verdict_accepts_bare_fenced_and_defaulted_reason() {
        // contradictory 无 correction：容忍缺省为空串（encode 据此留 pending）
        // 显式 null 同样容忍——不当解析失败，否则该留 pending 的条目会照写 active
        assert_eq!(
            decided(r#"{"verdict":"contradictory","reason":null,"correction":null}"#),
            (Verdict::Contradictory, String::new(), String::new())
        );
        assert_eq!(
            decided(r#"{"verdict":"contradictory","reason":"流水显示用 npm"}"#),
            (
                Verdict::Contradictory,
                "流水显示用 npm".to_string(),
                String::new()
            )
        );
        // contradictory + correction 完整形状；confidence 字段在也不读
        assert_eq!(
            decided(
                r#"{"verdict":"contradictory","reason":"流水显示用 npm","correction":"本仓库统一用 npm 管理依赖。","confidence":0.42}"#
            ),
            (
                Verdict::Contradictory,
                "流水显示用 npm".to_string(),
                "本仓库统一用 npm 管理依赖。".to_string()
            )
        );
        assert_eq!(
            decided(r#"{"verdict":"coexist","reason":"两者皆真"}"#).0,
            Verdict::Coexist
        );
        // ```json 围栏 + 尾随 ```
        assert_eq!(
            decided("```json\n{\"verdict\":\"consistent\",\"reason\":\"ok\"}\n```").0,
            Verdict::Consistent
        );
        // 无语言标注围栏 + 前后空白 + reason 缺省
        assert_eq!(
            decided("  ```\n{\"verdict\":\"unverifiable\"}\n```  "),
            (Verdict::Unverifiable, String::new(), String::new())
        );
    }

    #[test]
    fn parse_verdict_tolerates_chitchat_around_fenced_object() {
        // verdict JSON 前后夹闲聊文本 + 围栏 → 首 { 到末 } 切片提取
        let chatty = "分析完成，裁决如下：\n```json\n{\"verdict\":\"contradictory\",\"reason\":\"流水与记忆相反\"}\n```\n如需复核请查看原文。";
        assert_eq!(decided(chatty).1, "流水与记忆相反");
        assert_eq!(
            decided("结论：{\"verdict\":\"consistent\"} 完毕。").0,
            Verdict::Consistent
        );
    }

    #[test]
    fn parse_verdict_rejects_bad_json_and_unknown_verdict() {
        let e = parse_verdict("not json").unwrap_err();
        assert!(e.to_string().contains("not a verdict JSON object"), "{e:#}");
        let e = parse_verdict(r#"{"verdict":"bogus"}"#).unwrap_err();
        assert!(e.to_string().contains("unknown verdict"), "{e:#}");
        assert!(parse_verdict(r#"[{"body":"..."}]"#).is_err());
        assert!(parse_verdict(r#"{"verdict":1}"#).is_err());
        assert!(
            parse_verdict("").is_err(),
            "思考模型把输出额度用完时正文为空"
        );
    }

    #[test]
    fn streak_breaker_trips_only_on_consecutive_failures() {
        let mut b = StreakBreaker::default();
        for _ in 0..(CHECK_FAIL_STREAK * 3) {
            b.record(false);
            b.record(false);
            b.record(true);
            assert!(b.allows(), "孤立失败不累计");
        }
        for _ in 1..CHECK_FAIL_STREAK {
            assert!(!b.record(false), "未达阈值：不计打开");
            assert!(b.allows(), "未达阈值不熔断");
        }
        assert!(b.record(false), "连续达阈值：刚打开时返回 true");
        assert!(!b.allows(), "连续达阈值熔断");
        assert!(!b.record(true), "已打开不再报打开");
        assert!(!b.allows(), "熔断后本轮内不自愈");
    }
}

/// 需要留痕的处置：encode 入库后随事件落下判词（更正的另带原稿）——
/// 自动批准的每一行都查得到「改了什么、凭什么」。
#[derive(Debug)]
pub(crate) enum Note {
    /// 正文换成了更正：`reason` 是判词，`draft_body` 是被换掉的草稿正文
    /// （已脱敏）。
    Corrected { reason: String, draft_body: String },
    /// 留 pending 等人审：`reason` 是判词（已脱敏）。
    Held { reason: String },
}

/// 一条候选的裁决与处置（开关关闭或熔断已开则不裁决）。返回留痕与
/// 报告四格里的这一格：`[checked, corrected, pending, errors]`——入账
/// 由调用方在 add 成功后做。
#[allow(clippy::too_many_arguments)] // 出参是报告的两个累加位与一轮共用的熔断器；参数面沿 encode_owner 既有位置风格
pub(crate) async fn check_and_apply(
    chat: &ChatClient,
    item: &mut NewMemory,
    transcript_id: &str,
    transcript: &str,
    owner: &str,
    audit_on_write: bool,
    redact: bool,
    breaker: &mut StreakBreaker,
    redacted: &mut usize,
    trigger_dropped: &mut usize,
) -> (Option<Note>, [usize; 4]) {
    if !audit_on_write {
        return (None, [0; 4]);
    }
    if !breaker.allows() {
        return (None, [0, 0, 0, 1]);
    }
    match write_check(
        chat,
        item.title.as_deref(),
        &item.body,
        transcript,
        redact,
        redacted,
    )
    .await
    {
        Outcome::Decided {
            verdict,
            reason,
            correction,
        } => {
            warn_breaker_open(breaker.record(true), transcript_id, owner);
            match verdict {
                Verdict::Consistent | Verdict::Coexist => (None, [1, 0, 0, 0]),
                Verdict::Unverifiable => {
                    tracing::debug!(transcript_id, owner, reason = %reason,
                        "dream encode: write check unverifiable; written as drafted");
                    (None, [1, 0, 0, 0])
                }
                Verdict::Contradictory if !correction.trim().is_empty() => {
                    // 标题不带：原题可能同错，更正自含事实。提醒时刻一并
                    // 摘掉——更正是另一句陈述，草稿的提醒时刻对它未必成立
                    let note = Note::Corrected {
                        reason,
                        draft_body: item.body.clone(),
                    };
                    item.body = correction.trim().to_string();
                    item.title = None;
                    if item.trigger_at.take().is_some() {
                        *trigger_dropped += 1;
                    }
                    (Some(note), [1, 1, 0, 0])
                }
                Verdict::Contradictory => {
                    item.status = MemoryStatus::Pending;
                    (Some(Note::Held { reason }), [1, 0, 1, 0])
                }
            }
        }
        Outcome::Failed { error } => {
            tracing::warn!(transcript_id, owner, error = %error,
                "dream encode: write check failed; memory written as drafted");
            let opened = breaker.record(false);
            warn_breaker_open(opened, transcript_id, owner);
            (None, [0, 0, 0, 1])
        }
    }
}

/// 熔断器刚打开时告警一次（之后本轮余下条目静默跳过）。
fn warn_breaker_open(opened: bool, transcript_id: &str, owner: &str) {
    if opened {
        tracing::warn!(
            transcript_id,
            owner,
            "dream encode: write check breaker open; the rest of this round is written without checking"
        );
    }
}
