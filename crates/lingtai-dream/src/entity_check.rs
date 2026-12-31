//! entity pass 的源段校验（写入时校验）：每条记忆的三元组候选入库前，
//! 对照抽取时刚看过的那份源段原文批量**单次**裁决——无支撑（臆造）与
//! 相反的实体/关系不入库（实体行无 pending 态，拦阻即终点；端点被拦的
//! 关系由调用方连带剔除不另计）。判据与处置沿 encode 写入时校验
//! （[`crate::write_check`]）的语义骨架按实体/关系面改写。
//!
//! 增益件非闸门：调用失败与输出不可解析一律 [`SourceCheckOutcome::Failed`]
//! → 候选照写（降级铁则——校验失效时退回没有校验时的行为）；判定端点的
//! 连续失败由 [`crate::write_check::StreakBreaker`] 熔断（调用方持有，
//! 一轮一个跨 owner 共用）。未被结论覆盖的候选不拦——拦阻依据必须是
//! 显式结论（判决器沉默不放大的失败也算不拦）。矛盾记录（cross_check）
//! 不接本道：那本身已是第二道裁决（对账）的产物，再套一层是过度设计。
//!
//! 输入侧（源段与候选名）沿用 pass 既有恒脱敏口径，产出侧 reason 在本
//! 模块过滤（判词可能回显候选名，候选名可能含凭据形态）。

use std::collections::HashSet;

use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_store::backend::normalize_entity_name;

use crate::common::{complete_metered, strip_code_fence, truncate_chars};
use crate::entity::MAX_ENTITY_NAME_CHARS;
use crate::entity::MAX_PREDICATE_CHARS;
use crate::entity::MAX_TYPE_CHARS;
use crate::entity::{CleanEntity, CleanRelation};
use crate::redact::redact_text;
use crate::write_check::CHECK_MAX_TOKENS;

/// 源段校验 system prompt（中文常量）：判据与输出格式沿 encode 写入时
/// 校验 [`crate::write_check::CHECK_SYSTEM_PROMPT`] 的骨架（是否被原文
/// 支撑 + 一句话依据 + 仅一个 JSON 对象），按实体/关系批量面改写为三值
/// verdict；无支撑与相反同处置（不入库）。
pub const ENTITY_CHECK_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的实体图谱审计员。给你一条记忆的原文（源段）和刚从它抽取的实体与关系候选，逐个判断候选是否被源段支撑。
verdict 取值：supported（源段提到或可直接推出）/ unsupported（源段找不到依据，属臆造）/ contradictory（源段表述与该候选明确相反）。
判据：实体只要源段明确提到（含同义或规范化写法）即 supported；关系要求源段能直接支撑这条主语-谓词-宾语陈述；只依据源段判断，不得用外部知识补证；拿不准判 unsupported（图谱宁缺勿滥）。
每个候选都必须给出结论，不得遗漏。
输出：仅一个 JSON 对象 {\"entities\": [{\"name\": \"候选名原样\", \"verdict\": \"supported\", \"reason\": \"一句话依据\"}], \"relations\": [{\"src\": \"候选原样\", \"predicate\": \"候选原样\", \"dst\": \"候选原样\", \"verdict\": \"supported\", \"reason\": \"一句话依据\"}]}，无其他文字。name/src/predicate/dst 逐字引用输入候选。";

/// 单次裁决调用的 max_tokens：与 encode 写入时校验同额（判决正文是
/// 候选清单级小 JSON，余量留给推理——上限太小正文为空）。数值取
/// [`CHECK_MAX_TOKENS`] 常量单源，不另立数字。
pub const ENTITY_CHECK_MAX_TOKENS: u32 = CHECK_MAX_TOKENS;

/// 单候选的三值判决（verdict 字符串未知时该条目整体剔除——该候选不拦）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CandidateVerdict {
    Supported,
    Unsupported,
    Contradictory,
}

impl CandidateVerdict {
    /// 日志与读数用标签。
    fn label(self) -> &'static str {
        match self {
            CandidateVerdict::Supported => "supported",
            CandidateVerdict::Unsupported => "unsupported",
            CandidateVerdict::Contradictory => "contradictory",
        }
    }
}

/// 一次源段裁决的结论（只含拦阻面——未拦即放行；判词随行供计数日志）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SourceVerdicts {
    /// 被拦实体：候选名（已归一口径）+ verdict 标签 + 判词（已脱敏）。
    pub blocked_entities: Vec<BlockedEntity>,
    /// 被拦关系：候选三元组键（端点已归一、谓词已 trim）+ 判词（已脱敏）。
    pub blocked_relations: Vec<BlockedRelation>,
}

/// 被拦实体的一条结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockedEntity {
    pub name: String,
    pub verdict_label: &'static str,
    pub reason: String,
}

/// 被拦关系的一条结论（键 = 候选集里的同款三元组）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BlockedRelation {
    pub src: String,
    pub predicate: String,
    pub dst: String,
    pub verdict_label: &'static str,
    pub reason: String,
}

/// 单次裁决的结局（错误面收口——无 Err 变体，失败一律由调用方放行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceCheckOutcome {
    /// 裁决落定（含空结论——无候选被拦）。
    Done(SourceVerdicts),
    /// 调用失败或输出不可解析；`error` 是错误链全文（调用方记日志用）。
    Failed { error: String },
}

/// 一条记忆的三元组候选对照其源段批量裁决一次。`source_payload` 是抽取
/// 时看过的同一份脱敏截断 payload（同形对照——判据公平）；候选为空时
/// 零调用直返（空批无可裁）。
pub(crate) async fn check_source(
    chat: &ChatClient,
    source_payload: &str,
    entities: &[CleanEntity],
    relations: &[CleanRelation],
) -> SourceCheckOutcome {
    if entities.is_empty() && relations.is_empty() {
        return SourceCheckOutcome::Done(SourceVerdicts::default());
    }
    let user = check_payload(source_payload, entities, relations);
    match complete_metered(
        chat,
        "entity",
        ENTITY_CHECK_SYSTEM_PROMPT,
        &user,
        ENTITY_CHECK_MAX_TOKENS,
    )
    .await
    {
        Ok(raw) => match parse_verdicts(&raw, entities, relations) {
            Ok(v) => SourceCheckOutcome::Done(v),
            Err(e) => SourceCheckOutcome::Failed {
                error: format!("{e:#}"),
            },
        },
        Err(e) => SourceCheckOutcome::Failed {
            error: format!("{e:#}"),
        },
    }
}

/// 裁决输入 payload：源段原样入位（已是脱敏截断形态）；候选名/type/端点
/// /谓词按清洗口径先脱敏再截断（产出侧脱敏的第二道网——抽取输出可能
/// 回显凭据形态的名）。
fn check_payload(
    source_payload: &str,
    entities: &[CleanEntity],
    relations: &[CleanRelation],
) -> String {
    let ents: Vec<serde_json::Value> = entities
        .iter()
        .map(|e| {
            let red_name = redact_text(&e.name);
            let name = truncate_chars(&red_name.0, MAX_ENTITY_NAME_CHARS);
            let type_ = e
                .type_
                .as_deref()
                .map(|t| truncate_chars(&redact_text(t).0, MAX_TYPE_CHARS).to_string());
            serde_json::json!({"name": name, "type": type_})
        })
        .collect();
    let rels: Vec<serde_json::Value> = relations
        .iter()
        .map(|r| {
            let red_src = redact_text(&r.src);
            let red_pred = redact_text(&r.predicate);
            let red_dst = redact_text(&r.dst);
            serde_json::json!({
                "src": truncate_chars(&red_src.0, MAX_ENTITY_NAME_CHARS),
                "predicate": truncate_chars(&red_pred.0, MAX_PREDICATE_CHARS),
                "dst": truncate_chars(&red_dst.0, MAX_ENTITY_NAME_CHARS),
            })
        })
        .collect();
    serde_json::json!({"source": source_payload, "entities": ents, "relations": rels}).to_string()
}

/// 裁决输出条目的宽松形状（逐条目解析——单条非法剔除不整体失败）。
#[derive(serde::Deserialize)]
struct RawEntityVerdict {
    name: String,
    verdict: String,
    #[serde(default)]
    reason: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawRelationVerdict {
    src: String,
    predicate: String,
    dst: String,
    verdict: String,
    #[serde(default)]
    reason: Option<String>,
}

/// 解析裁决输出（清洗纪律——逐条目剔除不整体失败）：先
/// [`strip_code_fence`] 提取载荷（容忍围栏与前后闲聊），整体须为 JSON
/// **对象**（否则 Err——调用方计数放行）；`entities`/`relations` 键缺省
/// /null/型错容忍为空（无结论 = 全批放行，fail-open）。逐条目清洗：
/// 名/端点按归一口径比对候选集、谓词 trim 比对——不在候选集或 verdict
/// 未知的条目剔除（该候选不拦）；同候选重复结论 keep-first。判词经
/// 恒脱敏（判词可能回显候选名）。
fn parse_verdicts(
    raw: &str,
    entities: &[CleanEntity],
    relations: &[CleanRelation],
) -> anyhow::Result<SourceVerdicts> {
    let v: serde_json::Value = serde_json::from_str(strip_code_fence(raw))
        .context("entity check output is not a JSON object")?;
    let obj = v
        .as_object()
        .context("entity check output is not a JSON object")?;
    let mut out = SourceVerdicts::default();
    let mut claimed: HashSet<String> = HashSet::new();

    if let Some(serde_json::Value::Array(arr)) = obj.get("entities") {
        for item in arr {
            let Ok(ev) = serde_json::from_value::<RawEntityVerdict>(item.clone()) else {
                continue; // 单条目解析失败：剔除不整体失败
            };
            let name = normalize_entity_name(ev.name.trim());
            let Some(cand) = entities.iter().find(|e| e.name == name) else {
                continue; // 防臆造：不在候选集的名忽略（该候选不拦）
            };
            let Some(verdict) = parse_verdict_word(&ev.verdict) else {
                continue; // verdict 未知：该候选不拦（fail-open）
            };
            if !claimed.insert(cand.name.clone()) {
                continue; // 重复结论 keep-first
            }
            if verdict != CandidateVerdict::Supported {
                out.blocked_entities.push(BlockedEntity {
                    name: cand.name.clone(),
                    verdict_label: verdict.label(),
                    reason: redact_text(ev.reason.as_deref().unwrap_or_default()).0,
                });
            }
        }
    }

    if let Some(serde_json::Value::Array(arr)) = obj.get("relations") {
        for item in arr {
            let Ok(rv) = serde_json::from_value::<RawRelationVerdict>(item.clone()) else {
                continue;
            };
            let key = (
                normalize_entity_name(rv.src.trim()),
                rv.predicate.trim().to_string(),
                normalize_entity_name(rv.dst.trim()),
            );
            let Some(cand) = relations.iter().find(|r| {
                (r.src.as_str(), r.predicate.as_str(), r.dst.as_str())
                    == (key.0.as_str(), key.1.as_str(), key.2.as_str())
            }) else {
                continue; // 端点/谓词不在候选集的三元组忽略
            };
            let Some(verdict) = parse_verdict_word(&rv.verdict) else {
                continue;
            };
            let dedup_key = format!("{}\u{1}{}\u{1}{}", cand.src, cand.predicate, cand.dst);
            if !claimed.insert(dedup_key) {
                continue;
            }
            if verdict != CandidateVerdict::Supported {
                out.blocked_relations.push(BlockedRelation {
                    src: cand.src.clone(),
                    predicate: cand.predicate.clone(),
                    dst: cand.dst.clone(),
                    verdict_label: verdict.label(),
                    reason: redact_text(rv.reason.as_deref().unwrap_or_default()).0,
                });
            }
        }
    }
    Ok(out)
}

fn parse_verdict_word(word: &str) -> Option<CandidateVerdict> {
    match word.trim() {
        "supported" => Some(CandidateVerdict::Supported),
        "unsupported" => Some(CandidateVerdict::Unsupported),
        "contradictory" => Some(CandidateVerdict::Contradictory),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ce(name: &str, type_: Option<&str>) -> CleanEntity {
        CleanEntity {
            name: name.into(),
            type_: type_.map(|t| t.into()),
        }
    }

    fn cr(src: &str, predicate: &str, dst: &str) -> CleanRelation {
        CleanRelation {
            src: src.into(),
            predicate: predicate.into(),
            dst: dst.into(),
        }
    }

    /// prompt 关键措辞抽样锁定（判据骨架 + 三值 verdict + 输出形状 +
    /// 逐字引用约束——判据清洗面依赖逐字回引）。
    #[test]
    fn check_prompt_constant_locked() {
        assert!(ENTITY_CHECK_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的实体图谱审计员"));
        assert!(
            ENTITY_CHECK_SYSTEM_PROMPT.contains("是否被源段支撑"),
            "判据问句"
        );
        assert!(ENTITY_CHECK_SYSTEM_PROMPT.contains("supported"), "三值之一");
        assert!(
            ENTITY_CHECK_SYSTEM_PROMPT.contains("unsupported"),
            "无支撑值"
        );
        assert!(
            ENTITY_CHECK_SYSTEM_PROMPT.contains("contradictory"),
            "相反值"
        );
        assert!(
            ENTITY_CHECK_SYSTEM_PROMPT.contains("不得用外部知识补证"),
            "只依据源段"
        );
        assert!(
            ENTITY_CHECK_SYSTEM_PROMPT.contains("宁缺勿滥"),
            "拿不准判 unsupported 的保守口径"
        );
        assert!(ENTITY_CHECK_SYSTEM_PROMPT.contains("不得遗漏"), "全批覆盖");
        assert!(ENTITY_CHECK_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(
            ENTITY_CHECK_SYSTEM_PROMPT.contains("逐字引用输入候选"),
            "清洗按逐字回引比对"
        );
    }

    /// 解析：正常 + 围栏闲聊容忍 + unsupported/contradictory 各归各位 +
    /// supported 不进拦阻面。
    #[test]
    fn parse_verdicts_blocks_unsupported_and_contradictory() {
        let ents = [
            ce("lingtai", None),
            ce("postgresql", None),
            ce("docker", None),
        ];
        let rels = [cr("lingtai", "使用", "postgresql")];
        let chatty = "裁决如下：\n```json\n{\"entities\":[\
            {\"name\":\"lingtai\",\"verdict\":\"supported\",\"reason\":\"源段主语\"},\
            {\"name\":\"PostgreSQL\",\"verdict\":\"supported\",\"reason\":\"源段提到\"},\
            {\"name\":\"docker\",\"verdict\":\"unsupported\",\"reason\":\"源段没有依据\"}],\
            \"relations\":[\
            {\"src\":\"lingtai\",\"predicate\":\"使用\",\"dst\":\"postgresql\",\"verdict\":\"contradictory\",\"reason\":\"源段说的是迁移\"}]}\n```";
        let v = parse_verdicts(chatty, &ents, &rels).unwrap();
        assert_eq!(v.blocked_entities.len(), 1);
        assert_eq!(v.blocked_entities[0].name, "docker");
        assert_eq!(v.blocked_entities[0].verdict_label, "unsupported");
        assert_eq!(v.blocked_relations.len(), 1);
        assert_eq!(v.blocked_relations[0].predicate, "使用");
        assert_eq!(v.blocked_relations[0].verdict_label, "contradictory");
        // 端点名大小写回引：归一后比对命中（PostgreSQL → postgresql）
        assert_eq!(v.blocked_relations[0].src, "lingtai");
        assert_eq!(v.blocked_relations[0].dst, "postgresql");
    }

    /// fail-open 清洗：键缺省/null/型错 = 全批放行；不在候选集的名与
    /// 三元组、未知 verdict、重复结论（keep-first）一律不拦。
    #[test]
    fn parse_verdicts_fail_open_on_silence_and_fabrication() {
        let ents = [ce("lingtai", None), ce("postgresql", None)];
        let rels = [cr("lingtai", "使用", "postgresql")];
        // 键缺省 / null / 型错 / 纯闲聊夹层：全部放行
        for raw in [
            r#"{}"#,
            r#"{"entities":null,"relations":null}"#,
            r#"{"entities":"x"}"#,
        ] {
            let v = parse_verdicts(raw, &ents, &rels).unwrap();
            assert!(
                v.blocked_entities.is_empty() && v.blocked_relations.is_empty(),
                "{raw}"
            );
        }
        // 防臆造：幽灵名/幽灵三元组/未知 verdict/重复名（keep-first 一条）
        let v = parse_verdicts(
            r#"{"entities":[
                {"name":"ghost","verdict":"unsupported","reason":"r"},
                {"name":"lingtai","verdict":"bogus","reason":"r"},
                {"name":"lingtai","verdict":"unsupported","reason":"r1"},
                {"name":"lingtai","verdict":"unsupported","reason":"r2"}],
               "relations":[
                {"src":"lingtai","predicate":"使用","dst":"ghost","verdict":"contradictory","reason":"r"},
                {"src":"lingtai","predicate":"使用","dst":"postgresql","verdict":"unsupported","reason":"r"}]}"#,
            &ents,
            &rels,
        )
        .unwrap();
        assert_eq!(v.blocked_entities.len(), 1, "幽灵名/未知 verdict/重复剔除");
        assert_eq!(v.blocked_entities[0].reason, "r1", "keep-first");
        assert_eq!(v.blocked_relations.len(), 1, "幽灵端点剔除、合法三元组拦下");
        // 整体非对象 → Err（调用方计数放行）
        assert!(parse_verdicts("not json", &ents, &rels).is_err());
        assert!(parse_verdicts(r#"[{"name":"x"}]"#, &ents, &rels).is_err());
    }

    /// 判词恒脱敏：候选名带凭据形态时，reason 里的回显被过滤。
    #[test]
    fn parse_verdicts_redacts_reason() {
        let ents = [ce("密钥 sk-live-abcdef1234567890 轮换", None)];
        let v = parse_verdicts(
            r#"{"entities":[{"name":"密钥 sk-live-abcdef1234567890 轮换","verdict":"unsupported","reason":"凭据 sk-live-abcdef1234567890 不在源段"}],"relations":[]}"#,
            &ents,
            &[],
        )
        .unwrap();
        assert_eq!(v.blocked_entities.len(), 1);
        assert!(
            !v.blocked_entities[0]
                .reason
                .contains("sk-live-abcdef1234567890"),
            "判词脱敏：{}",
            v.blocked_entities[0].reason
        );
    }

    /// 裁决输入 payload：源段原样入位 + 候选名脱敏（凭据形态的名不外泄）
    /// + 三元组逐字段在位。
    #[test]
    fn check_payload_carries_source_and_redacted_candidates() {
        let source = r#"{"title":null,"body":"lingtai 使用 postgresql。"}"#;
        let ents = [
            ce("lingtai", Some("项目")),
            ce("密钥 sk-live-abcdef1234567890 轮换", None),
        ];
        let rels = [cr("lingtai", "使用", "postgresql")];
        let s = check_payload(source, &ents, &rels);
        assert!(s.contains(r#""source""#), "源段入位");
        assert!(s.contains("lingtai 使用 postgresql"), "源段原文可裁");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["entities"][0]["name"], serde_json::json!("lingtai"));
        assert_eq!(v["entities"][0]["type"], serde_json::json!("项目"));
        assert!(
            !v["entities"][1]["name"]
                .as_str()
                .unwrap()
                .contains("sk-live-abcdef1234567890"),
            "候选名脱敏"
        );
        assert_eq!(v["relations"][0]["predicate"], serde_json::json!("使用"));
    }

    /// 空批短路：零候选零调用直返空结论（不可达假端点足以证明零 HTTP）。
    #[tokio::test]
    async fn check_source_empty_batch_short_circuits_without_http() {
        let cfg = lingtai_llm::ChatCfg {
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "gate-model".into(),
            api_key: None,
            enable_thinking: None,
            timeout_secs: None,
        };
        let chat = lingtai_llm::ChatClient::new(&cfg).unwrap();
        let out = check_source(&chat, "{}", &[], &[]).await;
        match out {
            SourceCheckOutcome::Done(v) => {
                assert!(v.blocked_entities.is_empty() && v.blocked_relations.is_empty());
            }
            SourceCheckOutcome::Failed { error } => {
                panic!("空批不应发起调用：{error}");
            }
        }
    }
}
