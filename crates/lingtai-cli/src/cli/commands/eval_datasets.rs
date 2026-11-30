//! （M58）公共评测数据集的格式探测与装载（R-M58-2/3：官方 JSON 直读——
//! eval.rs 5393 行不再增厚，新逻辑全进本模块；转换主体在 [`convert`]）。
//!
//! 三格式：
//! - **lingtai**：既有 wire schema（`{"memories":[…],"queries":[…]}`）——
//!   委托 [`super::eval::parse_dataset_file`] 全套校验，零漂移；
//! - **locomo**：snap-research locomo10.json（官方实测 = 顶层数组；HF
//!   包装形态 `{"samples":[…]}` 装载层解包）——session 轮次→memory、
//!   QA→query、gold=evidence dia_ids、category 子集归类保守命名；
//! - **longmemeval**：HF longmemeval-cleaned（顶层实例数组）——
//!   haystack_sessions→memory、gold 轮级 has_answer 优先退化为
//!   answer_session_ids、六类 question_type 子集、**answer 补格**（M58：
//!   converter 零假数据时期刻意不透传，QA 链需要参考答案）。
//!
//! 探测特征（缺省 auto 路径）：顶键 `memories`→lingtai / 顶键 `samples`→
//! locomo（HF 包装形态）/ 顶层数组首元素含 `question_type`（或必填的
//! `question_id`）→longmemeval / 数组首元素含 `conversation`（或
//! `sample_id`）→locomo——官方 locomo10.json 实测即顶层数组，brief 草案
//! 只列 `samples` 顶键，数组形态为代码实况必认（否则官方文件探测即
//! bail）。无特征命中 → 报错列三格式与获取指引一句（数据源与镜像见
//! [`convert`] 模块头）。
//!
//! 终映射 [`to_eval_dataset`]：转换产物（OutDataset 中间形态）→ eval
//! 内部 [`Dataset`]——实况：Dataset 的查询字段实名 `cases`（brief 草案
//! 写作 queries，实况优先）；gold 的 memory id 折算语料下标、subset
//! 缺省 [`super::eval::SUBSET_DEFAULT`]、type_ 沿外部装载既有口径硬编码
//! "episodic"、title 恒 None（原始轮次无自然标题）——与
//! parse_dataset_file 的外部装载同构。M91 T7 起 `OutMemory.at` 旁路
//! 透传进 `Dataset.turns`（`at` + id 结构会话键，`--sow pipeline`
//! 切段事实源；MemSeed 不动——memory 播种路径零感知）。

mod convert;

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::eval::{
    CaseSeed, Dataset, MemSeed, SUBSET_DEFAULT, TurnSeed, parse_dataset_file, turn_session_key,
};
use convert::OutDataset;

/// 数据集格式（M58 `--dataset-format` 的取值域；auto 是探测过程不是格式
/// 本态——探测产物即三选一，接线层见 eval.rs）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DatasetFormat {
    /// 既有 wire schema（parse_dataset_file 全套校验零漂移）
    Lingtai,
    /// snap-research locomo10.json（顶层数组或 `{"samples":[…]}` 包装）
    Locomo,
    /// HF xiaowu0162/longmemeval-cleaned（顶层实例数组）
    LongMemEval,
}

impl DatasetFormat {
    /// 报告溯源标签（`dataset.format` 键取值；M58 接线层消费，见
    /// eval.rs 的 [`load_external_dataset`]）。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            DatasetFormat::Lingtai => "lingtai",
            DatasetFormat::Locomo => "locomo",
            DatasetFormat::LongMemEval => "longmemeval",
        }
    }
}

/// （M58）三格式 schema 特征探测：顶键 `memories`→Lingtai / 顶键
/// `samples`→Locomo（HF 包装形态）/ 顶层数组且首元素含 `question_type`
/// （或必填的 `question_id`）→LongMemEval / 数组首元素含 `conversation`
/// （或 `sample_id`）→Locomo——官方 locomo10.json 实测即顶层数组。
/// 无特征命中→Invalid（文案列三格式与获取指引一句，数据源见 [`convert`]
/// 模块头）。
pub(crate) fn detect_dataset_format(v: &serde_json::Value) -> Result<DatasetFormat> {
    if v.get("memories").is_some() {
        return Ok(DatasetFormat::Lingtai);
    }
    if v.get("samples").is_some() {
        return Ok(DatasetFormat::Locomo);
    }
    if let Some(arr) = v.as_array() {
        if let Some(first) = arr.first() {
            // question_id 是 LmeItem 必填字段、question_type 为可选项——
            // 两者任一在场即 LongMemEval 实例形态
            if first.get("question_type").is_some() || first.get("question_id").is_some() {
                return Ok(DatasetFormat::LongMemEval);
            }
            // conversation 是 LocomoSample 必填字段、sample_id 为可选项
            if first.get("conversation").is_some() || first.get("sample_id").is_some() {
                return Ok(DatasetFormat::Locomo);
            }
        }
    }
    bail!(
        "无法识别数据集格式（特征：lingtai=顶键 memories / locomo=顶键 samples 或样本数组 / longmemeval=数组含 question_type）；可用 --dataset-format 显式指定（数据源获取指引见 eval_datasets::convert 模块头）"
    );
}

/// （M58）按显式格式装载外部数据集文件：lingtai → 既有
/// [`parse_dataset_file`] 原路径（零漂移——校验与报错文案原样）；
/// locomo/longmemeval → [`convert`] 转换 + [`to_eval_dataset`] 终映射。
/// 转换统计（跳过计数）在本层返回值中不外露——计数语义在转换器内部
/// 不静默丢，报表面（stderr 汇总）归 eval 接线层裁量。
pub(crate) fn load_dataset_file(path: &Path, format: DatasetFormat) -> Result<Dataset> {
    match format {
        DatasetFormat::Lingtai => parse_dataset_file(path),
        DatasetFormat::Locomo => {
            let raw = unwrap_samples_wrapper(&read_dataset_raw(path)?, path)?;
            let (out, _stats) = convert::convert_locomo(&raw)?;
            to_eval_dataset(out)
        }
        DatasetFormat::LongMemEval => {
            let raw = read_dataset_raw(path)?;
            let (out, _stats) = convert::convert_longmemeval(&raw)?;
            to_eval_dataset(out)
        }
    }
}

/// 读原始文件（locomo/longmemeval 路径；lingtai 路径由 parse_dataset_file
/// 自读——报错文案零漂移）。
fn read_dataset_raw(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("读取数据集文件失败：{}", path.display()))
}

/// locomo 输入归一：`{"samples":[…]}`（HF 包装形态——探测特征之一）解包
/// 为顶层数组文本（转换器契约 = 顶层数组，逐字搬迁不动其解析面）；其余
/// （官方 locomo10.json 数组等）原样返回，解析错误留给 convert_locomo
/// 的语境化报错。
fn unwrap_samples_wrapper(raw: &str, path: &Path) -> Result<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Ok(raw.to_string());
    };
    match v.get("samples").filter(|s| s.is_array()) {
        Some(samples) => serde_json::to_string(samples)
            .with_context(|| format!("解包 samples 数组失败（{}）", path.display())),
        None => Ok(raw.to_string()),
    }
}

/// （M58）官方数据集 → eval 内部 Dataset 的终映射（中间形态 OutDataset
/// 与 eval 的 MemSeed/CaseSeed 字段对位——实况：Dataset 的查询字段实名
/// `cases`〔brief 草案写作 queries，实况优先〕；gold 的 memory id 折算
/// 语料下标、subset 缺省 [`SUBSET_DEFAULT`]、type_ 沿外部装载既有口径
/// 硬编码 "episodic"、title 恒 None——与 parse_dataset_file 的外部装载
/// 同构）。守卫与装载严格性同口径（转换器构造性不变量之外的结构意外
/// 不静默吞）：空 memories/queries、重复 memory id、悬空 gold、空 gold、
/// 显式空白 subset → 报错（前二在入口整批拒，后四逐查询带下标定位——
/// 与 parse_dataset_file 同构，防空 gold 的 recall 0 分母 NaN 病理路径）。
fn to_eval_dataset(out: OutDataset) -> Result<Dataset> {
    if out.memories.is_empty() {
        bail!("转换产物 memories 为空——检查输入是否为对应基准的原始 JSON");
    }
    if out.queries.is_empty() {
        bail!("转换产物 queries 为空——检查输入是否为对应基准的原始 JSON");
    }
    let OutDataset { memories, queries } = out;
    // M91 T7：轮级 origin 旁路提取（consumed 前快照——at 透传 + id 结构
    // 会话键，`--sow pipeline` 切段事实源；memory 播种路径不消费）
    let turns: Vec<TurnSeed> = memories
        .iter()
        .map(|m| TurnSeed {
            at: m.at.clone(),
            key: turn_session_key(&m.id),
        })
        .collect();
    // id → 语料下标（gold 折算锚；重复 id 会静默偏移映射，先行拒绝）
    let mut index_of: HashMap<&str, usize> = HashMap::with_capacity(memories.len());
    for (i, m) in memories.iter().enumerate() {
        if let Some(&first) = index_of.get(m.id.as_str()) {
            bail!(
                "转换产物 memories[{i}].id {:?} 与 memories[{first}] 重复",
                m.id
            );
        }
        index_of.insert(m.id.as_str(), i);
    }
    // 查询先行（借用 index_of 与 memories 的不可变引用），再消费 memories
    let mut cases = Vec::with_capacity(queries.len());
    for (i, q) in queries.iter().enumerate() {
        // 空 gold 拒绝（parse_dataset_file 同构守卫——recall 分母 0 会
        // NaN 毒化均值；转换器构造性保证非空，此处防病理直调路径）
        if q.gold.is_empty() {
            bail!("转换产物 queries[{i}].gold 为空（无 gold 的查询对 recall/MRR 无意义）");
        }
        // 显式空白 subset 拒绝（同构守卫；缺省 None → SUBSET_DEFAULT 哨兵）
        if q.subset.as_deref().is_some_and(|s| s.trim().is_empty()) {
            bail!("转换产物 queries[{i}].subset 显式给出时不得为空白");
        }
        let mut idxs = Vec::with_capacity(q.gold.len());
        for id in &q.gold {
            let Some(&idx) = index_of.get(id.as_str()) else {
                bail!(
                    "转换产物 gold 引用未知 memory id {id:?}（memories 共 {} 条）",
                    index_of.len()
                );
            };
            idxs.push(idx);
        }
        cases.push(CaseSeed {
            query: q.q.clone(),
            subset: q
                .subset
                .clone()
                .unwrap_or_else(|| SUBSET_DEFAULT.to_string()),
            gold: idxs,
            answer: q.answer.clone(),
        });
    }
    let memories = memories
        .into_iter()
        .map(|m| MemSeed {
            type_: "episodic",
            title: None,
            body: m.body,
            tags: m.tags,
        })
        .collect();
    Ok(Dataset {
        turns,
        memories,
        cases,
    })
}

#[cfg(test)]
mod tests {
    // 搬迁断言（example → 库，M58 Task 2）：转换器行为逐字锁定；新用例
    // 覆盖 brief Step 1 断言清单 1（探测三态）/3（answer 补格两态）/
    // 5（终映射对位）/6（load 等价）
    use super::convert::{OutMemory, OutQuery, clean_tags, convert_locomo, convert_longmemeval};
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
                at: Some("2024-01-02".to_string()),
            }
        );
        // q_1 gold = 轮级 has_answer:true 恰一轮（q_1-s5-t2），非整会话；
        // answer：M58 补格前刻意 None（零假数据时期口径），补格后透传官方值
        assert_eq!(
            ds.queries[0],
            OutQuery {
                q: "What did I cook?".to_string(),
                gold: vec!["q_1-s5-t2".to_string()],
                answer: Some("risotto".to_string()),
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

    /// 断言清单 1：探测三态 + 无特征 bail（文案含三格式名与指引句）。
    #[test]
    fn detect_dataset_format_matches_schema_features() {
        use DatasetFormat::*;
        assert_eq!(
            detect_dataset_format(&serde_json::json!({"memories": [], "queries": []})).unwrap(),
            Lingtai
        );
        // 顶键 samples = HF 包装形态（brief 草案特征）
        assert_eq!(
            detect_dataset_format(&serde_json::json!({"samples": []})).unwrap(),
            Locomo
        );
        // 官方 locomo10.json 实测 = 顶层数组（首元素含 conversation/
        // sample_id）——brief 未列，代码实况必认（否则官方文件探测即 bail）
        assert_eq!(
            detect_dataset_format(&serde_json::json!([
                {"sample_id": "conv-1", "conversation": {}, "qa": []}
            ]))
            .unwrap(),
            Locomo
        );
        assert_eq!(
            detect_dataset_format(&serde_json::json!([
                {"question_id": "q_1", "question_type": "multi-session", "question": "q"}
            ]))
            .unwrap(),
            LongMemEval
        );
        // question_type 缺席（LmeItem 可选项）但必填的 question_id 在 →
        // 仍 LongMemEval
        assert_eq!(
            detect_dataset_format(&serde_json::json!([{"question_id": "q_1", "question": "q"}]))
                .unwrap(),
            LongMemEval
        );
        // 无特征命中：空对象 / 空数组 / 无特征数组 / 非对象非数组 →
        // Invalid（文案列三格式名 + --dataset-format 指引句）
        for v in [
            serde_json::json!({}),
            serde_json::json!([]),
            serde_json::json!([{"foo": 1}]),
            serde_json::json!("字符串"),
        ] {
            let err = detect_dataset_format(&v).unwrap_err().to_string();
            assert!(err.contains("lingtai"), "{err}");
            assert!(err.contains("locomo"), "{err}");
            assert!(err.contains("longmemeval"), "{err}");
            assert!(err.contains("--dataset-format"), "指引句：{err}");
        }
    }

    /// 并存优先级锁（终审 minor-2）：顶键 `memories` 与 `samples` 双键并存
    /// → 依现行代码序 memories 先命中判 Lingtai——锁住探测优先级，防未来
    /// 重构重排特征序时静默改变并存样本的判定。
    #[test]
    fn detect_prefers_memories_when_coexisting_with_samples() {
        assert_eq!(
            detect_dataset_format(&serde_json::json!({"memories": [], "samples": []})).unwrap(),
            DatasetFormat::Lingtai,
            "双键并存依代码序 memories 优先于 samples"
        );
    }

    /// 并存优先级锁（终审 minor-2）：顶层数组首元素 `question_id` 与
    /// `conversation` 同现 → 依现行代码序 longmemeval 特征先命中（先查
    /// question_type/question_id 再查 conversation/sample_id）判 LongMemEval
    /// ——锁住探测优先级，防未来重构重排特征序时静默改变并存样本的判定。
    #[test]
    fn detect_array_prefers_question_id_over_conversation() {
        assert_eq!(
            detect_dataset_format(&serde_json::json!([
                {"question_id": "q_1", "conversation": {}}
            ]))
            .unwrap(),
            DatasetFormat::LongMemEval,
            "同现依代码序 question_id 先于 conversation"
        );
    }

    /// 断言清单 3：LongMemEval answer 补格两态——在场 → 终 Dataset 的
    /// CaseSeed.answer == 官方值；缺失 → None 且**不**触发跳过（跳过计数
    /// 不增——answer 缺失不是跳过因，gold 缺失才是）。
    #[test]
    fn longmemeval_answer_passthrough_present_and_missing_never_skips() {
        let raw = serde_json::to_string(&serde_json::json!([
          {
            "question_id": "q_a",
            "question_type": "multi-session",
            "question": "有答案的问题是？",
            "answer": "官方参考答案",
            "haystack_session_ids": [1],
            "haystack_dates": ["2024-01-01"],
            "haystack_sessions": [
              [{"role": "user", "content": "证据轮", "has_answer": true}]
            ],
            "answer_session_ids": []
          },
          {
            "question_id": "q_b",
            "question_type": "single-session-user",
            "question": "无答案的问题是？",
            "haystack_session_ids": [2],
            "haystack_dates": [null],
            "haystack_sessions": [
              [{"role": "user", "content": "另一证据轮", "has_answer": true}]
            ],
            "answer_session_ids": []
          }
        ]))
        .unwrap();
        let (out, stats) = convert_longmemeval(&raw).unwrap();
        // answer 缺失不进任何跳过计数：两条都成查询
        assert_eq!(stats.queries, 2, "answer 缺失不是跳过因：{stats:?}");
        assert_eq!(stats.skipped_no_evidence, 0);
        assert_eq!(out.queries[0].answer.as_deref(), Some("官方参考答案"));
        assert_eq!(out.queries[1].answer, None);
        // 终映射后同样两态
        let ds = to_eval_dataset(out).unwrap();
        assert_eq!(ds.cases[0].answer.as_deref(), Some("官方参考答案"));
        assert_eq!(ds.cases[1].answer, None);
    }

    /// 断言清单 5：convert 产物 → eval Dataset 的字段逐一对位（body→body、
    /// id 定位语料位次→gold 下标、subset→subset、answer→answer；type_ 沿
    /// 外部装载既有口径硬编码 "episodic"，title 恒 None——原始轮次无自然
    /// 标题）。
    #[test]
    fn to_eval_dataset_maps_fields_one_to_one() {
        let (out, _) = convert_locomo(LOCOMO_MINI).unwrap();
        let ds = to_eval_dataset(out).unwrap();
        assert_eq!(ds.memories.len(), 3);
        let m0 = &ds.memories[0];
        assert_eq!(m0.type_, "episodic");
        assert_eq!(m0.title, None);
        assert_eq!(
            m0.body,
            "[2:00 pm on 3 March, 2024] Janet: The greenhouse tomatoes are ripening."
        );
        assert_eq!(m0.tags, vec!["locomo", "session-1"]);
        // gold 的 memory id → 语料下标：D1:1→s1-t1（0）、D10:2→s10-t2（2）
        let c0 = &ds.cases[0];
        assert_eq!(c0.query, "What sold at the fair?");
        assert_eq!(c0.subset, "multi-hop");
        assert_eq!(c0.gold, vec![0, 2]);
        assert_eq!(c0.answer.as_deref(), Some("lampshade"));
        // queries[1]（D1:1 单证据）→ 下标 0；subset cat2 透传
        assert_eq!(ds.cases[1].gold, vec![0]);
        assert_eq!(ds.cases[1].subset, "cat2");
    }

    /// 终映射守卫（与 parse_dataset_file 装载严格性同构）：subset 缺省
    /// SUBSET_DEFAULT 哨兵；空 memories/queries、重复 memory id、悬空
    /// gold → 拒绝（转换器构造性不变量之外的结构意外不静默吞）。
    #[test]
    fn to_eval_dataset_defaults_subset_and_rejects_structural_anomalies() {
        fn mem() -> OutMemory {
            OutMemory {
                id: "m1".to_string(),
                body: "正文".to_string(),
                tags: vec![],
                at: None,
            }
        }
        fn query(gold: Vec<String>) -> OutQuery {
            OutQuery {
                q: "问题".to_string(),
                gold,
                answer: None,
                subset: None,
            }
        }
        fn ds(memories: Vec<OutMemory>, queries: Vec<OutQuery>) -> OutDataset {
            OutDataset { memories, queries }
        }
        let ok = to_eval_dataset(ds(vec![mem()], vec![query(vec!["m1".to_string()])])).unwrap();
        assert_eq!(ok.cases[0].subset, SUBSET_DEFAULT);
        assert_eq!(ok.cases[0].gold, vec![0]);
        // 空 memories / 空 queries（parse_dataset_file 同口径）
        assert!(
            to_eval_dataset(ds(vec![], vec![query(vec!["m1".to_string()])])).is_err(),
            "空 memories 应拒绝"
        );
        assert!(
            to_eval_dataset(ds(vec![mem()], vec![])).is_err(),
            "空 queries 应拒绝"
        );
        // 重复 memory id（gold 的下标映射会静默偏移）
        assert!(
            to_eval_dataset(ds(vec![mem(), mem()], vec![query(vec!["m1".to_string()])])).is_err(),
            "重复 memory id 应拒绝"
        );
        // 悬空 gold 引用
        assert!(
            to_eval_dataset(ds(vec![mem()], vec![query(vec!["nope".to_string()])])).is_err(),
            "悬空 gold 应拒绝"
        );
        // 空 gold（M58 T3 顺手项：parse_dataset_file 同构守卫——recall 分母
        // 0 的 NaN 病理路径）
        assert!(
            to_eval_dataset(ds(vec![mem()], vec![query(vec![])])).is_err(),
            "空 gold 应拒绝"
        );
        // 显式空白 subset（同构守卫；缺省 None → SUBSET_DEFAULT 哨兵）
        let blank_subset = OutQuery {
            subset: Some("  ".to_string()),
            ..query(vec!["m1".to_string()])
        };
        assert!(
            to_eval_dataset(ds(vec![mem()], vec![blank_subset])).is_err(),
            "显式空白 subset 应拒绝"
        );
    }

    /// 断言清单 6：load_dataset_file(Lingtai) 与既有 parse_dataset_file
    /// 行为等价（同输入同输出——委托零漂移；非法输入错误链也一致）。
    #[test]
    fn load_dataset_file_lingtai_equals_parse_dataset_file() {
        let dir = tempfile::tempdir().unwrap();
        let legal = r#"{
          "memories": [
            {"id": "m1", "body": "The backend connections often run out."},
            {"id": "m2", "body": "short diary"}
          ],
          "queries": [
            {"q": "pool", "gold": ["m1"], "subset": "hard"},
            {"q": "diary", "gold": ["m2"]}
          ]
        }"#;
        let p = dir.path().join("legal.json");
        std::fs::write(&p, legal).unwrap();
        let via_load = load_dataset_file(&p, DatasetFormat::Lingtai).unwrap();
        let direct = parse_dataset_file(&p).unwrap();
        assert_eq!(via_load, direct);
        // 非法（悬空 gold）→ 委托原路径报错（错误链逐字一致）
        let bad = dir.path().join("bad.json");
        std::fs::write(
            &bad,
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"x","gold":["nope"]}]}"#,
        )
        .unwrap();
        let e1 = load_dataset_file(&bad, DatasetFormat::Lingtai).unwrap_err();
        let e2 = parse_dataset_file(&bad).unwrap_err();
        assert_eq!(format!("{e1:#}"), format!("{e2:#}"));
    }

    /// load 端到端：locomo/longmemeval 文件 → load_dataset_file ==
    /// convert + to_eval_dataset 组合（读文件管道无漂移）；locomo 的
    /// `{"samples":[…]}` 包装形态解包后与官方数组形态同结果。
    #[test]
    fn load_dataset_file_converts_official_formats_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("lme.json");
        std::fs::write(&p, LME_MINI).unwrap();
        let via_load = load_dataset_file(&p, DatasetFormat::LongMemEval).unwrap();
        let (out, _) = convert_longmemeval(LME_MINI).unwrap();
        assert_eq!(via_load, to_eval_dataset(out).unwrap());

        let p2 = dir.path().join("locomo.json");
        std::fs::write(&p2, LOCOMO_MINI).unwrap();
        let via_load2 = load_dataset_file(&p2, DatasetFormat::Locomo).unwrap();
        let (out2, _) = convert_locomo(LOCOMO_MINI).unwrap();
        assert_eq!(via_load2, to_eval_dataset(out2).unwrap());

        // HF 包装形态 {"samples":[…]}：探测特征之一，装载解包后与数组
        // 直喂同结果
        let p3 = dir.path().join("wrapped.json");
        std::fs::write(&p3, format!("{{\"samples\":{}}}", LOCOMO_MINI)).unwrap();
        let via_load3 = load_dataset_file(&p3, DatasetFormat::Locomo).unwrap();
        assert_eq!(via_load3, via_load2);
    }

    /// M91 T7：`OutMemory.at` 透传三态——LOCOMO 轮 `timestamp` 原串
    ///（无时区形态原样，eval 侧归一）、LME 会话级 `haystack_dates` 按可
    /// 得性（null → None **不造**）、终映射 `Dataset.turns` 的 at + id
    /// 结构会话键（`<conv>-s<n>-t<m>` 剥两段后缀）。
    #[test]
    fn at_passthrough_locomo_timestamp_lme_dates_and_turn_keys() {
        // LOCOMO：轮 timestamp 原串透传；缺 timestamp → None
        let raw = serde_json::to_string(&serde_json::json!([{
          "sample_id": "conv-ts",
          "conversation": {
            "session_1": [
              {"dia_id": "D1:1", "speaker": "A", "text": "第一轮", "timestamp": "2024-04-20T00:12:00"},
              {"dia_id": "D1:2", "speaker": "B", "text": "第二轮"}
            ]
          },
          "qa": [{"question": "q", "answer": "a", "evidence": ["D1:1"]}]
        }]))
        .unwrap();
        let (out, _) = convert_locomo(&raw).unwrap();
        assert_eq!(out.memories[0].at.as_deref(), Some("2024-04-20T00:12:00"));
        assert_eq!(out.memories[1].at, None, "缺 timestamp → None 不造");
        // 终映射：turns.at 透传 + 会话键 = conv 前缀（id 剥 -s1-t1 两段）
        let ds = to_eval_dataset(out).unwrap();
        assert_eq!(ds.turns[0].at.as_deref(), Some("2024-04-20T00:12:00"));
        assert_eq!(ds.turns[0].key, "conv-ts");
        assert_eq!(ds.turns[1].key, "conv-ts");

        // LME：会话级 haystack_dates 按可得性（Some 态已在 LME_MINI 用例
        // 锁过）；null → None
        let raw2 = serde_json::to_string(&serde_json::json!([
          {"question_id": "q_x", "question_type": "multi-session",
           "question": "q", "answer": "a",
           "haystack_session_ids": [1, 2],
           "haystack_dates": ["2024-01-02", null],
           "haystack_sessions": [
             [{"role": "user", "content": "证据轮", "has_answer": true}],
             [{"role": "user", "content": "无日期轮"}]
           ],
           "answer_session_ids": []}
        ]))
        .unwrap();
        let (out2, _) = convert_longmemeval(&raw2).unwrap();
        assert_eq!(out2.memories[0].at.as_deref(), Some("2024-01-02"));
        assert_eq!(out2.memories[1].at, None, "null 日期 → None 不造");
        let ds2 = to_eval_dataset(out2).unwrap();
        assert_eq!(ds2.turns[0].key, "q_x", "LME 会话键 = 实例前缀");
        assert_eq!(ds2.turns[1].key, "q_x");
    }
}
