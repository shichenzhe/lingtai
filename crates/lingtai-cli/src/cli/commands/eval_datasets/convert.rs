//! 公开基准原始 JSON → eval 外部数据集 wire 形态的转换器（M19 Task 2 于
//! convert_bench example 建立；M58 R-M58-3 提库至此——example 不可被库
//! 代码 import 而 eval 直读官方 JSON 需要本逻辑在库内；example 退化为
//! 薄壳经 `#[path]` 编入本文件——lingtai-cli 是 bin-only crate 无 lib
//! 目标，example 无法链接 crate 内模块，单源真相零复制）。转换主体自
//! example 逐字搬迁（中文注释保留），唯一语义改动 = LongMemEval 的
//! `answer` 补格（见下）；可见性按薄壳共用开 pub / pub(crate)。
//!
//! ## 数据源（下载好的原始 JSON 作为输入；本转换器零网络）
//!
//! - **LOCOMO**（ACL 2024，snap-research）：官方 JSON =
//!   <https://github.com/snap-research/locomo> 仓库 `data/locomo10.json`
//!   （10 段会话 + QA/事件标注；本脚本 schema 于 2026-11-20 对照该文件
//!   实测核对——顶层为样本数组）。HF `sesame/locomo` 包装形态
//!   （`{"samples":[…]}`）在探测层另行解包（见 eval_datasets.rs），
//!   本机网络（HF 直连不可达）未验证，以官方发布为准。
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
//!   （如 abstention 题）跳过并计数。M58 补格：实例级 `answer`（参考
//!   答案）透传进 queries（QA 链判分锚——converter 零假数据时期刻意
//!   不透传；缺失 = None 且**不是跳过因**，gold 缺失才是）。
//! - subset：LOCOMO = QA `category`（官方 `task_eval/evaluation.py` 消歧
//!   1=multi-hop、5=adversarial；2/3/4 = single-hop/temporal/open-domain
//!   三者官方代码未消歧，保守记 cat2/cat3/cat4——不引入假精确）；
//!   LongMemEval = `question_type` 原样（single-session-user /
//!   multi-session / temporal-reasoning / …）。
//! - tags：空白 tag 剔除（T1 递延的把关在此：loader 只透传不校验）。
//! - `at`（M91 T7，`--sow pipeline` 切段事实源）：LOCOMO = 原始轮
//!   `timestamp` 原串透传（官方形态可能无时区 offset，eval 侧归一解析）；
//!   LongMemEval 按可得性取会话级 `haystack_dates`（date-only 原串），
//!   null/缺失 → None **不造**（eval 侧确定性合成时序兜底）。
//!
//! 未知字段一律忽略（serde 缺省），保守不炸；字段假设见各结构体注释。

use std::collections::HashMap;

use anyhow::{Context, Result};

// ---- 输出 DTO（loader schema：eval.rs parse_dataset_file 的 wire 形态） ----

/// 输出 memory（title 不产——原始轮次无自然标题；tags 空则不写键）。
/// M91 T7 增 `at`（轮级事件时间原串透传：LOCOMO 原始轮 `timestamp` /
/// LongMemEval 会话级 `haystack_dates` 按可得性；缺失 → None **不造**
/// ——eval `--sow pipeline` 切段与段直写 `at` 的事实源，缺者由 eval 侧
/// 确定性合成时序兜底）。键缺省不出现（wire 向后兼容）。
#[derive(Debug, serde::Serialize, PartialEq)]
pub struct OutMemory {
    pub(crate) id: String,
    pub(crate) body: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) at: Option<String>,
}

/// 输出 query（subset 缺失 → loader 侧缺省 "all"；answer 缺失 → 键不
/// 出现——M29 QA-judge 判分锚，LOCOMO 的 qa.answer 原样透传；M58 起
/// LongMemEval 的实例级 answer 同样透传）。
#[derive(Debug, serde::Serialize, PartialEq)]
pub struct OutQuery {
    pub(crate) q: String,
    pub(crate) gold: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) subset: Option<String>,
}

/// 输出数据集（`lingtai eval --dataset-file` 的输入文件；M58 起亦由
/// eval_datasets::to_eval_dataset 直接映射进 eval 内部 Dataset）。
#[derive(Debug, serde::Serialize, PartialEq, Default)]
pub struct OutDataset {
    pub(crate) memories: Vec<OutMemory>,
    pub(crate) queries: Vec<OutQuery>,
}

/// 转换统计（stderr 摘要；跳过项逐因计数，不静默丢数据）。
#[derive(Debug, Default, PartialEq)]
pub struct Stats {
    pub(crate) memories: usize,
    pub(crate) queries: usize,
    pub(crate) skipped_no_evidence: usize,
    pub(crate) skipped_dangling_evidence: usize,
    pub(crate) skipped_blank_turn: usize,
    pub(crate) skipped_blank_question: usize,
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
pub(crate) fn clean_tags(tags: Vec<String>) -> Vec<String> {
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
/// M91 T7：`timestamp`（原始轮事件时间串——官方数据无时区 offset 的
/// 形态原样透传，eval 侧归一解析）缺省容错，缺失 → at None 不造。
#[derive(Debug, serde::Deserialize)]
struct LocomoTurn {
    #[serde(default)]
    speaker: Option<String>,
    /// "D<会话>:<轮>"（evidence 的引用锚）；缺失时仍产出 memory，只是不可
    /// 被 evidence 引用
    #[serde(default)]
    dia_id: Option<String>,
    text: String,
    #[serde(default)]
    timestamp: Option<String>,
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
    /// 参考答案（M58 补格：官方 cleaned 版该字段在场——QA 链判分锚；
    /// serde 缺省容错，缺失 = None 且**不是跳过因**——gold 缺失才是。
    /// **实数据修正（2026-11-28 业界集联调）**：原「官方形态恒字符串」
    /// 假设被 longmemeval_oracle 实测推翻（实例 60 answer=3 整数等）
    /// ——接 LOCOMO 同款
    /// `de_answer_string` 归一（数字答案转字符串透传，判分锚不丢）
    #[serde(default, deserialize_with = "de_answer_string")]
    answer: Option<String>,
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
pub fn convert_locomo(raw: &str) -> Result<(OutDataset, Stats)> {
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
                    at: t.timestamp.clone(),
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
pub fn convert_longmemeval(raw: &str) -> Result<(OutDataset, Stats)> {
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
                    // M91 T7：LME 无轮级 timestamp，按可得性取会话级
                    // haystack_dates（原串透传，实测 `2024-01-02` 与
                    // `2023/04/10 (Mon) 17:50` 两形态——eval 侧
                    // parse_eval_ts 归一）；null/缺失 → None 不造
                    at: if date.is_empty() {
                        None
                    } else {
                        Some(date.to_string())
                    },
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
            // M58 补格：官方实例级 answer 透传（QA 链判分锚——converter
            // 零假数据时期刻意不透传，M58 起补映射）；缺失 = None 且
            // 不是跳过因（gold 缺失才是）
            answer: item.answer.clone(),
            subset: item.question_type.clone(),
        });
        st.queries += 1;
    }
    Ok((ds, st))
}
