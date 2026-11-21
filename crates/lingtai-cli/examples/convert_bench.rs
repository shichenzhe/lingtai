//! 公开基准 → eval 外部数据集（M19 Task 2）离线转换脚本（cargo example
//! 形态，一次性使用，不进 CI）：
//!
//! ```bash
//! cargo run -p lingtai-cli --example convert_bench -- <locomo|longmemeval> <in.json> <out.json>
//! # 产物直接喂：lingtai eval --dataset-file <out.json> --k 3,5 --json
//! ```
//!
//! ## 数据源（下载好的原始 JSON 作为输入；本脚本零网络）
//!
//! - **LOCOMO**（ACL 2024，snap-research）：官方 JSON =
//!   <https://github.com/snap-research/locomo> 仓库 `data/locomo10.json`
//!   （10 段会话 + QA/事件标注；本脚本 schema 于 2026-11-20 对照该文件
//!   实测核对）。HF `sesame/locomo` 在本机网络（HF 直连不可达）未验证，
//!   以官方发布为准。
//! - **LongMemEval**（ICLR 2025，xiaowu0162）：官方 JSON =
//!   HF `xiaowu0162/longmemeval-cleaned`（`longmemeval_oracle.json` /
//!   `longmemeval_s_cleaned.json` / `longmemeval_m_cleaned.json`；旧未清洗
//!   版 `xiaowu0162/longmemeval` 的 `evidence_session_ids` 字段名一并
//!   兼容）。schema 对照官方仓库 <https://github.com/xiaowu0162/LongMemEval>
//!   README「Dataset Format」节。多语言版 MLongMemEval 仓库本次未验证到，
//!   以官方发布为准。
//! - **hf-mirror.com 提示**：HF 直连不可达时按官方镜像站用法设
//!   `HF_ENDPOINT=https://hf-mirror.com`（或把 `huggingface.co` 域名
//!   直接替换为 `hf-mirror.com`）后经 huggingface-cli / wget 下载。
//!
//! ## 映射口径（v1 = 检索对齐：gold 证据召回，不做答案生成评分）
//!
//! - LOCOMO：`conversation` 的 `session_<n>` 轮次 → memory（id =
//!   `<sample_id>-s<n>-t<m>`，`m` 取 `dia_id` 的 `D<n>:<m>` 后缀；正文 =
//!   `[<会话时间>] <speaker>: <text>`）；QA → query，gold = `evidence`
//!   dia_id 对应轮次；无 `evidence`（或空）跳过并计数，evidence 引用不
//!   存在的 dia_id 同样跳过（计数 dangling——不造假 gold）。M29：QA 的
//!   `answer`（参考答案）原样透传进 queries（--qa-judge 判分锚）。
//! - LongMemEval：`haystack_sessions` 轮次 → memory（id =
//!   `<question_id>-s<会话id>-t<轮序>`）；question → query，gold 优先取
//!   轮级证据（官方 `has_answer: true` 标注，README 明示用于 turn-level
//!   memory recall），退化为 `answer_session_ids` 会话全部轮次；两者皆无
//!   （如 abstention 题）跳过并计数。
//! - subset：LOCOMO = QA `category`（官方 `task_eval/evaluation.py` 消歧
//!   1=multi-hop、5=adversarial；2/3/4 = single-hop/temporal/open-domain
//!   三者官方代码未消歧，保守记 cat2/cat3/cat4——不引入假精确）；
//!   LongMemEval = `question_type` 原样（single-session-user /
//!   multi-session / temporal-reasoning / …）。
//! - tags：空白 tag 剔除（T1 递延的把关在此：loader 只透传不校验）。
//!
//! 未知字段一律忽略（serde 缺省），保守不炸；字段假设见各结构体注释。

use std::collections::HashMap;

use anyhow::{Context, Result, bail};

// ---- 输出 DTO（loader schema：eval.rs parse_dataset_file 的 wire 形态） ----

/// 输出 memory（title 不产——原始轮次无自然标题；tags 空则不写键）。
#[derive(Debug, serde::Serialize, PartialEq)]
struct OutMemory {
    id: String,
    body: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
}

/// 输出 query（subset 缺失 → loader 侧缺省 "all"；answer 缺失 → 键不
/// 出现——M29 QA-judge 判分锚，LOCOMO 的 qa.answer 原样透传）。
#[derive(Debug, serde::Serialize, PartialEq)]
struct OutQuery {
    q: String,
    gold: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    subset: Option<String>,
}

/// 输出数据集（`lingtai eval --dataset-file` 的输入文件）。
#[derive(Debug, serde::Serialize, PartialEq, Default)]
struct OutDataset {
    memories: Vec<OutMemory>,
    queries: Vec<OutQuery>,
}

/// 转换统计（stderr 摘要；跳过项逐因计数，不静默丢数据）。
#[derive(Debug, Default, PartialEq)]
struct Stats {
    memories: usize,
    queries: usize,
    skipped_no_evidence: usize,
    skipped_dangling_evidence: usize,
    skipped_blank_turn: usize,
    skipped_blank_question: usize,
}

impl std::fmt::Display for Stats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "memories {} | queries {} | skipped: no-evidence {} dangling-evidence {} \
             blank-turn {} blank-question {}",
            self.memories,
            self.queries,
            self.skipped_no_evidence,
            self.skipped_dangling_evidence,
            self.skipped_blank_turn,
            self.skipped_blank_question
        )
    }
}

/// tags 清洗：逐条 trim，空白条剔除（顺序保持；输出保证无非空非法项）。
fn clean_tags(tags: Vec<String>) -> Vec<String> {
    tags.into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// answer 字段归一反序列化（M29 T1 fix：LOCOMO 原始实测 6 条整数形态，
/// 如年份 2022——`Option<String>` 直解即崩）：String → 原样、Number →
/// `to_string`（产物 answer 恒字符串语义，eval 加载器/QA 链零改动）、
/// bool/null/其它 → None（无参考答案——eval QA 链侧按查询 skip）。
fn de_answer_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    match Option::<serde_json::Value>::deserialize(d)? {
        Some(serde_json::Value::String(s)) => Ok(Some(s)),
        Some(serde_json::Value::Number(n)) => Ok(Some(n.to_string())),
        _ => Ok(None),
    }
}

// ---- LOCOMO 原始 schema（对照 data/locomo10.json 实测，2026-11-20） ----

/// 顶层 = 样本数组（每样本一段会话 + 标注）；未知键（observation/
/// session_summary/event_summary）忽略。
#[derive(Debug, serde::Deserialize)]
struct LocomoSample {
    /// 实测恒在（如 "conv-26"）；缺失时保守回退 conv-<序号>
    #[serde(default)]
    sample_id: Option<String>,
    /// 混合键字典：`session_<n>`（轮次数组）+ `session_<n>_date_time`（时间
    /// 串）+ `speaker_a`/`speaker_b`（说话人名）——非数组值即非会话内容
    /// （实测存在只有 date_time 键而无轮次数组的会话序号）
    conversation: HashMap<String, serde_json::Value>,
    #[serde(default)]
    qa: Vec<LocomoQa>,
}

/// QA 标注（实测 4/1986 条无 evidence、444 条无 answer——adversarial 类
/// 数据本性；answer = 基准参考答案，M29 QA-judge 判分锚——经
/// [`de_answer_string`] 归一为字符串透传，不清洗）。
#[derive(Debug, serde::Deserialize)]
struct LocomoQa {
    question: String,
    #[serde(default, deserialize_with = "de_answer_string")]
    answer: Option<String>,
    /// dia_id 引用列表（如 ["D1:3", "D2:8"]）；缺键/空 = 无证据 → 跳过
    #[serde(default)]
    evidence: Option<Vec<String>>,
    /// 1..=5（官方 evaluation.py：1=multi-hop、5=adversarial）
    #[serde(default)]
    category: Option<i64>,
}

/// 单轮（实测键：speaker/dia_id/text；含图轮次的 img_url 等键忽略）。
#[derive(Debug, serde::Deserialize)]
struct LocomoTurn {
    #[serde(default)]
    speaker: Option<String>,
    /// "D<会话>:<轮>"（evidence 的引用锚）；缺失时仍产出 memory，只是不可
    /// 被 evidence 引用
    #[serde(default)]
    dia_id: Option<String>,
    text: String,
}

// ---- LongMemEval 原始 schema（对照官方 README「Dataset Format」） ----

/// 顶层 = 评测实例数组（每实例一题 + 全量历史会话干草堆）。
#[derive(Debug, serde::Deserialize)]
struct LmeItem {
    question_id: String,
    /// README 列举 6 型（single-session-user / single-session-assistant /
    /// single-session-preference / temporal-reasoning / knowledge-update /
    /// multi-session）；abstention 题靠 question_id 后缀 `_abs` 识别——
    /// 该类无证据，走跳过路径
    #[serde(default)]
    question_type: Option<String>,
    question: String,
    /// 与 haystack_sessions 平行（第 i 项 = 第 i 会话时间戳）；官方
    /// 样本未实测，保守按可空处理 → Option
    #[serde(default)]
    haystack_dates: Vec<Option<String>>,
    /// 会话 id 列表（官方为整数；保守按 JSON 值归一为字符串）
    #[serde(default)]
    haystack_session_ids: Vec<serde_json::Value>,
    #[serde(default)]
    haystack_sessions: Vec<Vec<LmeTurn>>,
    /// 证据会话 id（清洗版字段名；旧未清洗版叫 evidence_session_ids——
    /// serde alias 兼容两者）
    #[serde(default, alias = "evidence_session_ids")]
    answer_session_ids: Vec<serde_json::Value>,
}

/// 单轮：{"role": user/assistant, "content": ...}；证据轮带
/// `has_answer: true`（官方明示用于 turn-level memory recall 评测）。
#[derive(Debug, serde::Deserialize)]
struct LmeTurn {
    #[serde(default)]
    role: Option<String>,
    content: String,
    #[serde(default)]
    has_answer: Option<bool>,
}

/// JSON 值 → 会话 id 字符串（数字/字符串直取，其余退化为下标——保守不炸）。
fn sid_str(v: Option<&serde_json::Value>, idx: usize) -> String {
    match v {
        Some(serde_json::Value::Number(n)) => n.to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        _ => idx.to_string(),
    }
}

/// LOCOMO QA category int → subset 名（官方代码消歧范围见文件头）。
fn locomo_subset(category: i64) -> String {
    match category {
        1 => "multi-hop".to_string(),
        5 => "adversarial".to_string(),
        n => format!("cat{n}"),
    }
}

/// LOCOMO 原始 JSON → loader schema（确定性：输入序 = 输出序；会话按
/// 数值序——`session_10` 不得排到 `session_2` 前）。
fn convert_locomo(raw: &str) -> Result<(OutDataset, Stats)> {
    let samples: Vec<LocomoSample> = serde_json::from_str(raw)
        .context("解析 LOCOMO 失败（顶层应为样本数组；数据源见文件头注释）")?;
    let mut ds = OutDataset::default();
    let mut st = Stats::default();
    for (si, sample) in samples.iter().enumerate() {
        let conv = sample
            .sample_id
            .clone()
            .unwrap_or_else(|| format!("conv-{}", si + 1));
        // 会话键 = session_<n> 且值为数组（date_time/speaker 键的值非数组，
        // 自然落选；只有时间戳无轮次的会话序号同样自然跳过）
        let mut sessions: Vec<(u64, &serde_json::Value)> = sample
            .conversation
            .iter()
            .filter_map(|(k, v)| {
                let n = k.strip_prefix("session_")?.parse::<u64>().ok()?;
                if v.is_array() { Some((n, v)) } else { None }
            })
            .collect();
        sessions.sort_unstable_by_key(|&(n, _)| n);

        // dia_id（"D<会话>:<轮>"）→ memory id：QA evidence 的引用锚
        let mut dia_to_id: HashMap<String, String> = HashMap::new();
        for (n, turns_v) in sessions {
            let turns: Vec<LocomoTurn> = serde_json::from_value(turns_v.clone())
                .with_context(|| format!("解析 {conv} session_{n} 轮次失败"))?;
            let date = sample
                .conversation
                .get(&format!("session_{n}_date_time"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            for (ti, t) in turns.iter().enumerate() {
                if t.text.trim().is_empty() {
                    st.skipped_blank_turn += 1;
                    continue;
                }
                // 轮号优先取 dia_id 后缀（与 evidence 同一坐标系）；缺失回退
                // 数组下标（该轮不可被 evidence 引用，但仍是语料）
                let turn_no = t
                    .dia_id
                    .as_deref()
                    .and_then(|d| d.rsplit_once(':'))
                    .and_then(|(_, m)| m.parse::<u64>().ok())
                    .unwrap_or(ti as u64 + 1);
                let speaker = t.speaker.as_deref().unwrap_or("?");
                let body = if date.is_empty() {
                    format!("{speaker}: {}", t.text)
                } else {
                    format!("[{date}] {speaker}: {}", t.text)
                };
                let id = format!("{conv}-s{n}-t{turn_no}");
                if let Some(d) = t.dia_id.as_deref() {
                    dia_to_id.insert(d.to_string(), id.clone());
                }
                ds.memories.push(OutMemory {
                    tags: clean_tags(vec!["locomo".to_string(), format!("session-{n}")]),
                    id,
                    body,
                });
                st.memories += 1;
            }
        }

        for qa in &sample.qa {
            if qa.question.trim().is_empty() {
                st.skipped_blank_question += 1;
                continue;
            }
            // 无 evidence（缺键或空数组）→ 跳过计数（官方 4/1986 条如此）
            let Some(evidence) = qa.evidence.as_ref().filter(|e| !e.is_empty()) else {
                st.skipped_no_evidence += 1;
                continue;
            };
            let mut gold = Vec::with_capacity(evidence.len());
            let mut all_found = true;
            for d in evidence {
                match dia_to_id.get(d.as_str()) {
                    // 保序去重：官方 evidence 可含同轮重复引用（实测
                    // conv-50-s4-t5 在 queries[1777] 双现）——重复 gold 无
                    // 信息量，去重保序忠实转换；eval 加载器组内重复校验
                    // （R-M19-1 严格）拒绝未去重产物——转换器与加载器闭环
                    Some(id) => {
                        if !gold.contains(id) {
                            gold.push(id.clone());
                        }
                    }
                    None => {
                        all_found = false;
                        break;
                    }
                }
            }
            if !all_found {
                // 引用不存在的轮次：不造假 gold（截断/顶替都会毒化 recall）
                st.skipped_dangling_evidence += 1;
                continue;
            }
            ds.queries.push(OutQuery {
                q: qa.question.clone(),
                gold,
                answer: qa.answer.clone(),
                subset: qa.category.map(locomo_subset),
            });
            st.queries += 1;
        }
    }
    Ok((ds, st))
}

/// LongMemEval 原始 JSON → loader schema（确定性：输入序 = 输出序）。
fn convert_longmemeval(raw: &str) -> Result<(OutDataset, Stats)> {
    let items: Vec<LmeItem> = serde_json::from_str(raw)
        .context("解析 LongMemEval 失败（顶层应为实例数组；数据源见文件头注释）")?;
    let mut ds = OutDataset::default();
    let mut st = Stats::default();
    for item in &items {
        if item.question.trim().is_empty() {
            st.skipped_blank_question += 1;
            continue;
        }
        // 每实例独立语料（同 question_id 前缀保证跨实例 id 唯一）；
        // 会话 id 依官方平行数组 haystack_session_ids，轮次 1 起编号
        let mut session_turn_ids: Vec<(String, Vec<String>)> = Vec::new();
        let mut has_answer_ids: Vec<String> = Vec::new();
        for (i, session) in item.haystack_sessions.iter().enumerate() {
            let sid = sid_str(item.haystack_session_ids.get(i), i);
            let date = item
                .haystack_dates
                .get(i)
                .and_then(Option::as_deref)
                .unwrap_or("");
            let mut ids = Vec::with_capacity(session.len());
            for (ti, turn) in session.iter().enumerate() {
                if turn.content.trim().is_empty() {
                    st.skipped_blank_turn += 1;
                    continue;
                }
                let role = turn.role.as_deref().unwrap_or("?");
                let body = if date.is_empty() {
                    format!("{role}: {}", turn.content)
                } else {
                    format!("[{date}] {role}: {}", turn.content)
                };
                let id = format!("{}-s{sid}-t{}", item.question_id, ti + 1);
                // 轮级证据标注（官方 turn-level recall 锚点）
                if turn.has_answer == Some(true) {
                    has_answer_ids.push(id.clone());
                }
                ds.memories.push(OutMemory {
                    tags: clean_tags(vec!["longmemeval".to_string(), format!("session-{sid}")]),
                    id: id.clone(),
                    body,
                });
                st.memories += 1;
                ids.push(id);
            }
            session_turn_ids.push((sid, ids));
        }

        // gold 优先级：轮级 has_answer → 会话级证据会话全部轮（语料序）→
        // 两者皆无（如 abstention）跳过计数；证据会话 id 悬空同样跳过
        let mut gold: Vec<String> = Vec::new();
        let mut skipped_no_gold = true;
        if !has_answer_ids.is_empty() {
            gold = has_answer_ids;
            skipped_no_gold = false;
        } else if !item.answer_session_ids.is_empty() {
            let wanted: Vec<String> = item
                .answer_session_ids
                .iter()
                .enumerate()
                .map(|(i, v)| sid_str(Some(v), i))
                .collect();
            let mut found = 0;
            for (sid, ids) in &session_turn_ids {
                if wanted.contains(sid) {
                    gold.extend(ids.iter().cloned());
                    found += 1;
                }
            }
            if found == wanted.len() {
                skipped_no_gold = false;
            } else {
                st.skipped_dangling_evidence += 1;
            }
        }
        if skipped_no_gold {
            st.skipped_no_evidence += 1;
            continue;
        }
        ds.queries.push(OutQuery {
            q: item.question.clone(),
            gold,
            // M29 answer 透传按 brief 范围只接 LOCOMO；LongMemEval 官方
            // answer 暂不透传（需要时再加——零假数据原则）
            answer: None,
            subset: item.question_type.clone(),
        });
        st.queries += 1;
    }
    Ok((ds, st))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 || !matches!(args[1].as_str(), "locomo" | "longmemeval") {
        bail!(
            "用法：cargo run -p lingtai-cli --example convert_bench -- \
             <locomo|longmemeval> <in.json> <out.json>（数据源与镜像见文件头注释）"
        );
    }
    let raw = std::fs::read_to_string(&args[2]).with_context(|| format!("读取 {}", args[2]))?;
    let (ds, stats) = if args[1] == "locomo" {
        convert_locomo(&raw)?
    } else {
        convert_longmemeval(&raw)?
    };
    if ds.memories.is_empty() || ds.queries.is_empty() {
        bail!(
            "转换结果为空（memories {} / queries {}）——检查输入是否为对应基准的原始 JSON",
            ds.memories.len(),
            ds.queries.len()
        );
    }
    let out = serde_json::to_string_pretty(&ds)? + "\n";
    std::fs::write(&args[3], out).with_context(|| format!("写入 {}", args[3]))?;
    eprintln!("{stats}");
    eprintln!("written {} -> {}", args[2], args[3]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LOCOMO 最小样本：2 会话（JSON 里乱序放 session_10 在前，核对数值
    /// 排序）、跨会话 evidence、空白轮次剔除、subset 映射。
    const LOCOMO_MINI: &str = r#"[
      {
        "sample_id": "conv-42",
        "conversation": {
          "session_10_date_time": "10:00 am on 20 April, 2024",
          "session_10": [
            {"speaker": "Peter", "dia_id": "D10:1", "text": "We won the regatta!"},
            {"speaker": "Janet", "dia_id": "D10:2", "text": "The stained glass lampshade sold."}
          ],
          "session_1_date_time": "2:00 pm on 3 March, 2024",
          "session_1": [
            {"speaker": "Janet", "dia_id": "D1:1", "text": "The greenhouse tomatoes are ripening."},
            {"speaker": "Peter", "dia_id": "D1:2", "text": "   "}
          ],
          "speaker_a": "Janet",
          "speaker_b": "Peter"
        },
        "qa": [
          {"question": "What sold at the fair?", "answer": "lampshade", "evidence": ["D1:1", "D10:2"], "category": 1},
          {"question": "Where do tomatoes grow?", "answer": "greenhouse", "evidence": ["D1:1"], "category": 2}
        ],
        "observation": {}, "session_summary": {}, "event_summary": []
      }
    ]"#;

    #[test]
    fn locomo_maps_turns_to_stable_ids_and_gold_from_evidence() {
        let (ds, stats) = convert_locomo(LOCOMO_MINI).unwrap();
        // 空白轮剔除：4 轮文本中 1 轮空白 → 3 memory
        assert_eq!(stats.memories, 3);
        assert_eq!(stats.skipped_blank_turn, 1);
        // 数值会话排序：session_1 的轮次先于 session_10（字典序会反）
        assert_eq!(
            ds.memories
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            vec!["conv-42-s1-t1", "conv-42-s10-t1", "conv-42-s10-t2"],
            "id = <conv>-s<session>-t<turn>（dia_id 后缀）且按会话数值序"
        );
        // 正文 = [会话时间] speaker: text；tags = 来源 + 会话号
        assert_eq!(
            ds.memories[0].body,
            "[2:00 pm on 3 March, 2024] Janet: The greenhouse tomatoes are ripening."
        );
        assert_eq!(ds.memories[0].tags, vec!["locomo", "session-1"]);
        // QA → query：跨会话 gold（D1:1 + D10:2）按证据序映射；answer 原样透传
        assert_eq!(
            ds.queries[0],
            OutQuery {
                q: "What sold at the fair?".to_string(),
                gold: vec!["conv-42-s1-t1".to_string(), "conv-42-s10-t2".to_string()],
                answer: Some("lampshade".to_string()),
                subset: Some("multi-hop".to_string()),
            }
        );
        // category 2 → cat2（官方未消歧的保守名）
        assert_eq!(ds.queries[1].subset.as_deref(), Some("cat2"));
        assert_eq!(stats.queries, 2);
    }

    #[test]
    fn locomo_skips_unannotated_and_dangling_evidence_with_counts() {
        let raw = r#"[{
          "sample_id": "conv-1",
          "conversation": {"session_1": [
            {"speaker": "A", "dia_id": "D1:1", "text": "hello world"}
          ]},
          "qa": [
            {"question": "no evidence here", "answer": "x"},
            {"question": "empty evidence", "answer": "x", "evidence": []},
            {"question": "dangling", "answer": "x", "evidence": ["D9:9"]},
            {"question": "fine", "answer": "x", "evidence": ["D1:1"]},
            {"question": "   ", "answer": "x", "evidence": ["D1:1"]}
          ]
        }]"#;
        let (ds, stats) = convert_locomo(raw).unwrap();
        // 无 evidence（缺键 + 空数组）各计 1；悬空引用计 dangling；
        // 空白问题计 blank-question——四类跳过只剩 "fine"
        assert_eq!(stats.skipped_no_evidence, 2);
        assert_eq!(stats.skipped_dangling_evidence, 1);
        assert_eq!(stats.skipped_blank_question, 1);
        assert_eq!(stats.queries, 1);
        assert_eq!(ds.queries[0].q, "fine");
        assert_eq!(ds.queries[0].gold, vec!["conv-1-s1-t1"]);
    }

    /// LongMemEval 最小样本：轮级 has_answer 优先；旧字段名
    /// evidence_session_ids 兼容并退化为整会话 gold；无证据题跳过。
    const LME_MINI: &str = r#"[
      {
        "question_id": "q_1",
        "question_type": "multi-session",
        "question": "What did I cook?",
        "answer": "risotto",
        "haystack_session_ids": [3, 5],
        "haystack_dates": ["2024-01-02", "2024-02-05"],
        "haystack_sessions": [
          [
            {"role": "user", "content": "I made mushroom risotto tonight."},
            {"role": "assistant", "content": "Sounds delicious!", "has_answer": false}
          ],
          [
            {"role": "user", "content": "I joined a pottery class."},
            {"role": "assistant", "content": "The pottery class is fun!", "has_answer": true}
          ]
        ],
        "answer_session_ids": [3, 5]
      },
      {
        "question_id": "q_2",
        "question_type": "single-session-user",
        "question": "What is my favorite snack?",
        "answer": "almonds",
        "haystack_session_ids": [7],
        "haystack_dates": ["2024-03-01"],
        "haystack_sessions": [
          [
            {"role": "user", "content": "I keep almonds at my desk."},
            {"role": "assistant", "content": "Great choice!"}
          ]
        ],
        "evidence_session_ids": [7]
      },
      {
        "question_id": "q_3_abs",
        "question_type": "abstention",
        "question": "What is my shoe size?",
        "answer": "no information available",
        "haystack_session_ids": [9],
        "haystack_dates": [null],
        "haystack_sessions": [
          [{"role": "user", "content": "I went hiking yesterday."}]
        ],
        "answer_session_ids": []
      }
    ]"#;

    #[test]
    fn longmemeval_gold_prefers_turn_level_evidence() {
        let (ds, stats) = convert_longmemeval(LME_MINI).unwrap();
        // 4 + 2 + 1 = 7 memory（q_1 两会话 4 轮 + q_2 一会话 2 轮 + q_3 1 轮）
        assert_eq!(stats.memories, 7);
        assert_eq!(
            ds.memories[0],
            OutMemory {
                id: "q_1-s3-t1".to_string(),
                body: "[2024-01-02] user: I made mushroom risotto tonight.".to_string(),
                tags: vec!["longmemeval".to_string(), "session-3".to_string()],
            }
        );
        // q_1 gold = 轮级 has_answer:true 恰一轮（q_1-s5-t2），非整会话
        assert_eq!(
            ds.queries[0],
            OutQuery {
                q: "What did I cook?".to_string(),
                gold: vec!["q_1-s5-t2".to_string()],
                answer: None,
                subset: Some("multi-session".to_string()),
            }
        );
        // q_2：无 has_answer → 旧字段名 evidence_session_ids 整会话退化
        assert_eq!(ds.queries[1].gold, vec!["q_2-s7-t1", "q_2-s7-t2"]);
        // q_3（abstention，无证据）跳过计数
        assert_eq!(stats.skipped_no_evidence, 1);
        assert_eq!(stats.queries, 2);
        // q_3 的时间戳 null → 无日期前缀（不 panic、不造假日期）
        let q3_mem = ds
            .memories
            .iter()
            .find(|m| m.id == "q_3_abs-s9-t1")
            .unwrap();
        assert_eq!(q3_mem.body, "user: I went hiking yesterday.");
    }

    #[test]
    fn clean_tags_strips_blank_entries_in_order() {
        assert_eq!(
            clean_tags(vec![
                " locomo ".into(),
                "".into(),
                " \t ".into(),
                "session-2".into()
            ]),
            vec!["locomo".to_string(), "session-2".to_string()]
        );
        assert!(clean_tags(vec!["  ".into(), "".into()]).is_empty());
    }

    #[test]
    fn locomo_duplicate_evidence_dedups_in_order() {
        // 官方 evidence 组内重复（实测 conv-50-s4-t5 双现）——gold 保序
        // 去重，产物过 eval 加载器组内重复校验
        let raw = serde_json::to_string(&serde_json::json!([{
            "sample_id": "conv-dup",
            "conversation": {
                "session_1": [{"dia_id": "D1:1", "speaker": "X", "text": "第一轮"}],
                "session_2": [{"dia_id": "D2:1", "speaker": "Y", "text": "第二轮"}]
            },
            "qa": [{
                "question": "问了什么？", "answer": "两轮",
                "evidence": ["D1:1", "D1:1"], "category": 1
            }]
        }]))
        .unwrap();
        let (out, st) = convert_locomo(&raw).unwrap();
        assert_eq!(st.queries, 1, "查询不应被跳过：{st:?}");
        let q = &out.queries[0];
        assert_eq!(q.gold.len(), 1, "重复 evidence 应保序去重为单 gold");
    }

    /// M29 Task 1：LOCOMO qa 项的 answer 键透传（QA-judge 判分锚）——
    /// fixture 有 answer → 转换产物 queries[i].answer 在；无 answer 的
    /// qa 项 → 键不出现（Option 序列化缺省）。
    #[test]
    fn locomo_passes_answer_through() {
        let raw = serde_json::to_string(&serde_json::json!([{
            "sample_id": "conv-ans",
            "conversation": {
                "session_1": [{"dia_id": "D1:1", "speaker": "A", "text": "轮次正文"}]
            },
            "qa": [
                {"question": "q1", "answer": "gold-one", "evidence": ["D1:1"]},
                {"question": "q2", "evidence": ["D1:1"]}
            ]
        }]))
        .unwrap();
        let (out, _) = convert_locomo(&raw).unwrap();
        assert_eq!(out.queries.len(), 2);
        assert_eq!(
            out.queries[0].answer.as_deref(),
            Some("gold-one"),
            "LOCOMO answer 原样透传"
        );
        assert_eq!(out.queries[1].answer, None, "无 answer 的 qa 项 → None");
        // wire 形态：有则出键、无则不出键
        let json = serde_json::to_value(&out).unwrap();
        assert_eq!(json["queries"][0]["answer"], serde_json::json!("gold-one"));
        assert!(
            json["queries"][1].get("answer").is_none(),
            "answer 键缺省不出现：{}",
            json["queries"][1]
        );
    }

    /// M29 T1 fix：LOCOMO 原始 answer 有整数形态（实测 6 条，如年份
    /// 2022）——Number → 字符串透传（产物 answer 恒 String 语义，加载器
    /// /QA 链零改动）；bool/null/其它 → None（无参考答案，eval QA 链侧
    /// 走按查询 skip 语义）。
    #[test]
    fn locomo_answer_accepts_integer_form() {
        let raw = serde_json::to_string(&serde_json::json!([{
            "sample_id": "conv-int",
            "conversation": {
                "session_1": [{"dia_id": "D1:1", "speaker": "A", "text": "轮次正文"}]
            },
            "qa": [
                {"question": "which year", "answer": 2022, "evidence": ["D1:1"]},
                {"question": "bool q", "answer": true, "evidence": ["D1:1"]},
                {"question": "null q", "answer": null, "evidence": ["D1:1"]},
                {"question": "float q", "answer": 3.5, "evidence": ["D1:1"]}
            ]
        }]))
        .unwrap();
        let (out, st) = convert_locomo(&raw).unwrap();
        assert_eq!(st.queries, 4, "整数/bool/null answer 解析不得崩：{st:?}");
        assert_eq!(
            out.queries[0].answer.as_deref(),
            Some("2022"),
            "整数 answer → 字符串形态（Option<String> 语义不变）"
        );
        assert_eq!(out.queries[3].answer.as_deref(), Some("3.5"), "浮点同归一");
        assert_eq!(out.queries[1].answer, None, "bool → 无参考答案");
        assert_eq!(out.queries[2].answer, None, "null → 无参考答案");
    }
}
