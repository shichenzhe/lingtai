//! 外部数据集装载面（dataset-file 加载器 / 公开基准 fixture /
//! --dataset-format 装载分支与旗标）。
use super::*;

// ---- 外部数据集加载器（M19 Task 1：--dataset-file → parse_dataset_file） ----

/// 写临时 fixture 文件（唯一名），返回路径。
pub(super) fn fixture(dir: &tempfile::TempDir, name: &str, content: &str) -> std::path::PathBuf {
    let p = dir.path().join(name);
    std::fs::write(&p, content).unwrap();
    p
}

/// 解析 fixture 应失败，返回完整错误链文本（context: cause）。
fn err_chain(dir: &tempfile::TempDir, name: &str, content: &str) -> String {
    let p = fixture(dir, name, content);
    let err = parse_dataset_file(&p).unwrap_err();
    format!("{err:#}")
}

/// 合法 fixture：title/tags/subset 可选字段缺省映射 + gold id → 语料
/// 下标；同文件两次解析恒等（确定性）。
#[test]
fn dataset_file_loader_maps_legal_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let legal = r#"{
          "memories": [
            {"id": "m1", "title": "Pool exhaustion", "body": "The backend connections often run out and requests queue up badly.", "tags": ["infra", "db"]},
            {"id": "m2", "body": "short diary"},
            {"id": "m3", "title": null, "body": "third body text"}
          ],
          "queries": [
            {"q": "connection pool exhausted", "gold": ["m1", "m3"], "subset": "hard"},
            {"q": "diary", "gold": ["m2"]}
          ]
        }"#;
    let p = fixture(&dir, "legal.json", legal);
    let expected = Dataset {
        // M91 T7：wire 装载恒产轮 origin 侧车——id 非 convert 契约
        //（"m1" 等无 -sN-tM 后缀）→ 会话键全兜底 "eval"、at 缺键 None
        turns: vec![
            TurnSeed {
                at: None,
                key: "eval".to_string(),
            },
            TurnSeed {
                at: None,
                key: "eval".to_string(),
            },
            TurnSeed {
                at: None,
                key: "eval".to_string(),
            },
        ],
        memories: vec![
            MemSeed {
                type_: "episodic",
                title: Some("Pool exhaustion".to_string()),
                body: "The backend connections often run out and requests queue up badly."
                    .to_string(),
                tags: vec!["infra".to_string(), "db".to_string()],
            },
            MemSeed {
                type_: "episodic",
                title: None,
                body: "short diary".to_string(),
                tags: vec![],
            },
            MemSeed {
                type_: "episodic",
                title: None,
                body: "third body text".to_string(),
                tags: vec![],
            },
        ],
        cases: vec![
            CaseSeed {
                query: "connection pool exhausted".to_string(),
                subset: "hard".to_string(),
                gold: vec![0, 2],
                answer: None,
            },
            CaseSeed {
                query: "diary".to_string(),
                subset: "all".to_string(),
                gold: vec![1],
                answer: None,
            },
        ],
    };
    assert_eq!(parse_dataset_file(&p).unwrap(), expected);
    assert_eq!(
        parse_dataset_file(&p).unwrap(),
        expected,
        "同文件两次解析恒等"
    );
}

/// M91 T7：lingtai wire 的 `memories[].at?` 键 → `turns` 旁路（convert
/// 产物经 convert_bench 落盘后回读管线化的入口；缺键 = None 零漂移）；
/// 会话键 = id 剥 `-sN-tM` 两段后缀（非契约 id → "eval" 兜底）。
#[test]
fn dataset_file_loader_passes_turn_at_into_turns() {
    let dir = tempfile::tempdir().unwrap();
    let p = fixture(
        &dir,
        "at.json",
        r#"{
          "memories": [
            {"id": "conv-a-s1-t1", "body": "b1", "at": "2024-04-20T00:12:00"},
            {"id": "m2", "body": "b2"}
          ],
          "queries": [{"q": "x", "gold": ["conv-a-s1-t1"]}]
        }"#,
    );
    let ds = parse_dataset_file(&p).unwrap();
    assert_eq!(ds.turns[0].at.as_deref(), Some("2024-04-20T00:12:00"));
    assert_eq!(ds.turns[0].key, "conv-a");
    assert_eq!(ds.turns[1].at, None, "缺 at 键 = None（零漂移）");
    assert_eq!(ds.turns[1].key, "eval", "非 convert 契约 id → 兜底键");
}

/// dataset_file_loader 拒绝面表驱动（批 14 T5 表驱动化：旧行为族五测
/// 并入，断言并集逐行迁移——每行 = 一次 err_chain + 必含子串集；行
/// 标签即旧行为注释锚）。覆盖：重复 id / 悬空 gold / 截断与非法 JSON
/// / 缺必填字段 / 退化取值（空数组、空白串）。
#[test]
fn dataset_file_loader_rejects_table_driven() {
    let dir = tempfile::tempdir().unwrap();
    let cases: &[(&str, &str, &str, &[&str])] = &[
        // 重复 id（旧行：带重复处/首见索引定位）
        (
            "重复 memory id",
            "dup.json",
            r#"{"memories":[{"id":"m1","body":"a"},{"id":"m2","body":"b"},{"id":"m1","body":"c"}],
                "queries":[{"q":"x","gold":["m1"]}]}"#,
            &["memories[2]", "memories[0]", "m1"],
        ),
        // 悬空 gold（旧行：带查询索引定位+悬空 id）
        (
            "悬空 gold id",
            "dangling.json",
            r#"{"memories":[{"id":"m1","body":"a"}],
                "queries":[{"q":"x","gold":["m1"]},{"q":"y","gold":["m9","m1"]}]}"#,
            &["queries[1]", "m9"],
        ),
        // gold 内重复引用同一 id 同样确定性报错（旧行 dangling 附带臂）
        (
            "gold 内重复引用",
            "dup-gold.json",
            r#"{"memories":[{"id":"m1","body":"a"}],
                "queries":[{"q":"x","gold":["m1","m1"]}]}"#,
            &["queries[0].gold"],
        ),
        // 截断 JSON → serde 带行列位置（旧行 bad_json 臂一）
        (
            "截断 JSON",
            "trunc.json",
            r#"{"memories": [{"id": "a", "body": "x"}"#,
            &["line", "column"],
        ),
        // 完全非法（旧行 bad_json 臂二：带行定位）
        (
            "完全非法 JSON",
            "garbage.json",
            "not json at all",
            &["line 1"],
        ),
        // 缺必填字段四态（旧行 missing_fields 全臂）
        (
            "缺 body",
            "no-body.json",
            r#"{"memories":[{"id":"m1"}],"queries":[{"q":"x","gold":["m1"]}]}"#,
            &["missing field `body`"],
        ),
        (
            "缺 id",
            "no-id.json",
            r#"{"memories":[{"body":"b"}],"queries":[{"q":"x","gold":[]}]}"#,
            &["missing field `id`"],
        ),
        // 顶层缺 queries 键 → serde 报缺字段（位置 = 对象收尾）
        (
            "缺 queries",
            "no-queries.json",
            r#"{"memories":[{"id":"m1","body":"b"}]}"#,
            &["missing field `queries`"],
        ),
        (
            "缺 gold",
            "no-gold.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"x"}]}"#,
            &["missing field `gold`"],
        ),
        // 退化取值（空数组 / 空白串）逐项确定性报错——空 gold 会使
        // recall 分母为 0（NaN 毒化均值），空 memories/queries 无评测意义
        (
            "空 memories",
            "empty-mem.json",
            r#"{"memories":[],"queries":[{"q":"x","gold":["m1"]}]}"#,
            &["memories"],
        ),
        (
            "空 queries",
            "empty-q.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[]}"#,
            &["queries"],
        ),
        (
            "空 gold",
            "empty-gold.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"x","gold":[]}]}"#,
            &["queries[0].gold"],
        ),
        (
            "空白 id",
            "blank-id.json",
            r#"{"memories":[{"id":"  ","body":"b"}],"queries":[{"q":"x","gold":[" "]}]}"#,
            &["memories[0].id"],
        ),
        (
            "空白 body",
            "blank-body.json",
            r#"{"memories":[{"id":"m1","body":"  "}],"queries":[{"q":"x","gold":["m1"]}]}"#,
            &["memories[0].body"],
        ),
        (
            "空白 q",
            "blank-q.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"","gold":["m1"]}]}"#,
            &["queries[0].q"],
        ),
        (
            "空串 subset",
            "blank-subset.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"x","gold":["m1"],"subset":""}]}"#,
            &["queries[0].subset"],
        ),
    ];
    for (label, name, content, needles) in cases {
        let msg = err_chain(&dir, name, content);
        for n in *needles {
            assert!(msg.contains(n), "{label}：错误链应含 {n:?}：{msg}");
        }
    }
    // 文件不存在 → 读取失败带路径（旧行 bad_json 尾臂，非 err_chain 形态独立保留）
    let err =
        parse_dataset_file(std::path::Path::new("/nonexistent/lingtai-eval-ds.json")).unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("/nonexistent/lingtai-eval-ds.json"),
        "带路径：{msg}"
    );
}

// ---- M19 Task 2：公开基准 fixture（转换脚本输出的最小形态） ----

/// 内嵌 fixture：`examples/convert_bench.rs`（LOCOMO 形态）输出的最小
/// 样本——2 会话 × 3 轮 = 6 memory、4 query（multi-hop 跨会话 gold ×2 +
/// 单会话 gold ×2，subset = LOCOMO category 名）。**英文且查询词仅在
/// gold 正文出现**（小写逐字）：纯 BM25 下 top-k 恒为 gold（含 gold 的
/// 文档必被 OR 词项命中、其余文档零词项命中不进结果），recall/MRR 可
/// 精确断言（BM25 索引与查询两侧同一大小写折叠——大小写不敏感，
/// 查询词取小写只为与正文逐字对得上）。
pub(super) const BENCH_DATASET_FIXTURE: &str = r#"{
      "memories": [
        {"id": "conv-42-s1-t1", "body": "[2:00 pm on 3 March, 2024] Janet: I finally finished the stained glass lampshade for the community art fair.", "tags": ["locomo", "session-1"]},
        {"id": "conv-42-s1-t2", "body": "[2:00 pm on 3 March, 2024] Peter: Congratulations! The greenhouse tomatoes are ripening early this spring.", "tags": ["locomo", "session-1"]},
        {"id": "conv-42-s1-t3", "body": "[2:00 pm on 3 March, 2024] Janet: The pottery class at the kiln studio starts Thursday evening.", "tags": ["locomo", "session-1"]},
        {"id": "conv-42-s2-t1", "body": "[10:00 am on 20 April, 2024] Peter: We won the regatta! The sailing club trophy is ours.", "tags": ["locomo", "session-2"]},
        {"id": "conv-42-s2-t2", "body": "[10:00 am on 20 April, 2024] Janet: Remember the stained glass lampshade? It sold at the art fair for ninety dollars.", "tags": ["locomo", "session-2"]},
        {"id": "conv-42-s2-t3", "body": "[10:00 am on 20 April, 2024] Peter: The greenhouse tomatoes won first prize at the county show.", "tags": ["locomo", "session-2"]}
      ],
      "queries": [
        {"q": "stained glass lampshade", "gold": ["conv-42-s1-t1", "conv-42-s2-t2"], "subset": "multi-hop"},
        {"q": "pottery class kiln", "gold": ["conv-42-s1-t3"], "subset": "cat2"},
        {"q": "sailing regatta trophy", "gold": ["conv-42-s2-t1"], "subset": "cat3"},
        {"q": "greenhouse tomatoes", "gold": ["conv-42-s1-t2", "conv-42-s2-t3"], "subset": "multi-hop"}
      ]
    }"#;

/// fixture 文件 → loader：形态与映射（跨会话 gold 下标 / subset 透传 /
/// tags 透传），为 e2e 用例的前置断言。
#[test]
fn bench_fixture_maps_through_dataset_loader() {
    let dir = tempfile::tempdir().unwrap();
    let p = fixture(&dir, "bench-fixture.json", BENCH_DATASET_FIXTURE);
    let d = parse_dataset_file(&p).unwrap();
    assert_eq!(d.memories.len(), 6);
    assert_eq!(d.cases.len(), 4);
    // id 形态（转换脚本 <conv>-s<session>-t<turn>）+ tags 透传
    assert_eq!(d.memories[0].tags, vec!["locomo", "session-1"]);
    assert!(
        d.memories[0]
            .body
            .starts_with("[2:00 pm on 3 March, 2024] Janet:")
    );
    // 跨会话 gold：q1 = m0（session 1）+ m4（session 2）；q4 = m1 + m5
    assert_eq!(d.cases[0].gold, vec![0, 4], "跨会话 gold（multi-hop）");
    assert_eq!(d.cases[3].gold, vec![1, 5], "跨会话 gold（multi-hop）");
    // 单会话 gold
    assert_eq!(d.cases[1].gold, vec![2]);
    assert_eq!(d.cases[2].gold, vec![3]);
    // subset 透传（LOCOMO category 名；非 lexical/paraphrase 名仅计入 all）
    let subsets: Vec<&str> = d.cases.iter().map(|c| c.subset.as_str()).collect();
    assert_eq!(subsets, vec!["multi-hop", "cat2", "cat3", "multi-hop"]);
}

// ---- M58 Task 3：--dataset-format 接线（装载分支 / 报告 additive 三键 / answerer 计量） ----

/// LOCOMO 官方数组形态最小样本（eval_datasets 测试同款口径缩样：
/// 1 会话 2 轮含 1 空白轮 → 1 memory；2 QA 分属 category 1/2 →
/// subset multi-hop / cat2；evidence 引用 D1:1；answer 透传）。
pub(super) const M58_LOCOMO_MINI: &str = r#"[
      {
        "sample_id": "conv-m58",
        "conversation": {
          "session_1": [
            {"speaker": "Janet", "dia_id": "D1:1", "text": "The stained glass lampshade sold."},
            {"speaker": "Peter", "dia_id": "D1:2", "text": "   "}
          ],
          "session_1_date_time": "2:00 pm on 3 March, 2024"
        },
        "qa": [
          {"question": "What sold?", "answer": "lampshade", "evidence": ["D1:1"], "category": 1},
          {"question": "Who spoke first?", "answer": "Janet", "evidence": ["D1:1"], "category": 2}
        ]
      }
    ]"#;

/// LongMemEval 最小样本（单实例：轮级 has_answer gold + M58 answer
/// 补格透传）。
const M58_LME_MINI: &str = r#"[
      {
        "question_id": "q_1",
        "question_type": "multi-session",
        "question": "What did I cook?",
        "answer": "risotto",
        "haystack_session_ids": [3],
        "haystack_dates": ["2024-01-02"],
        "haystack_sessions": [
          [{"role": "user", "content": "I made mushroom risotto tonight.", "has_answer": true}]
        ],
        "answer_session_ids": []
      }
    ]"#;

/// 旗标解析（M58）：四值 ValueEnum；缺省 auto（不传 = 旧行为零漂移）；
/// 非法值 clap 拒绝；--dataset-format 须与 --dataset-file 同给（格式
/// 属 dataset-file 面语义——无文件单给即配置性错误）；--suite 互斥经
/// requires 传导（--dataset-file 与 --suite 的既有互斥不动）。
#[test]
fn eval_dataset_format_flag_parses_and_requires_dataset_file() {
    use clap::Parser;

    use crate::cli::args::{Cli, Command, EvalArgs};
    // 缺省 auto：--dataset-file 单给不传格式 = 探测路径
    let cli = Cli::try_parse_from(["lingtai", "eval", "--dataset-file", "/tmp/ds.json"]).unwrap();
    match cli.command {
        Command::Eval(EvalArgs { dataset_format, .. }) => {
            assert_eq!(dataset_format, EvalDatasetFormat::Auto)
        }
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // 四值逐一解析
    for (s, expect) in [
        ("auto", EvalDatasetFormat::Auto),
        ("lingtai", EvalDatasetFormat::Lingtai),
        ("locomo", EvalDatasetFormat::Locomo),
        ("longmemeval", EvalDatasetFormat::LongMemEval),
    ] {
        let cli = Cli::try_parse_from([
            "lingtai",
            "eval",
            "--dataset-file",
            "/tmp/ds.json",
            "--dataset-format",
            s,
        ])
        .unwrap();
        match cli.command {
            Command::Eval(EvalArgs { dataset_format, .. }) => {
                assert_eq!(dataset_format, expect, "--dataset-format {s}")
            }
            other => panic!("应解析为 Eval，实际 {other:?}"),
        }
    }
    // 非法值 → clap 拒绝（ValueEnum 列举合法值）
    assert!(
        Cli::try_parse_from([
            "lingtai",
            "eval",
            "--dataset-file",
            "/tmp/ds.json",
            "--dataset-format",
            "mystery"
        ])
        .is_err()
    );
    // 无 --dataset-file 单给 --dataset-format → 报错
    assert!(Cli::try_parse_from(["lingtai", "eval", "--dataset-format", "locomo"]).is_err());
    // 与 --suite 同给（无文件）→ 同样报错（requires 未满足）
    assert!(
        Cli::try_parse_from([
            "lingtai",
            "eval",
            "--suite",
            "synth-zh-10",
            "--dataset-format",
            "locomo"
        ])
        .is_err()
    );
}

/// dataset_format 装载面表驱动（批 14 T5 表驱动化：旧两测断言并集逐行
/// 迁移）。Ok 行：--dataset-format lingtai 与缺省 auto 对同一 lingtai
/// 文件等价——显式 = load_dataset_file(Lingtai) 委托 parse_dataset_file
/// 原路径；auto = 探测顶键 memories 命中后同路（既有 dataset_file 测试
/// 不改照绿是另一半零漂移证据）。Err 行：显式格式与文件实况不符
/// （lingtai 文件传 locomo）→ 报错含指引（convert 解析失败路径的文案
/// 兜底——数据源指引在转换器文案里）。
#[test]
fn dataset_format_load_table_driven() {
    let dir = tempfile::tempdir().unwrap();
    let p = fixture(&dir, "lingtai.json", BENCH_DATASET_FIXTURE);
    let legacy = parse_dataset_file(&p).unwrap();
    // Ok 行：auto 探测命中 lingtai 与显式 lingtai 同结果、同格式键
    for fmt in [EvalDatasetFormat::Auto, EvalDatasetFormat::Lingtai] {
        let (via, fmt_key) = load_external_dataset(&p, fmt).unwrap();
        assert_eq!(via, legacy, "{fmt:?} → 同结果（零漂移）");
        assert_eq!(fmt_key, "lingtai", "{fmt:?} → 格式键 lingtai");
    }
    // Err 行：显式 locomo 对 lingtai 文件 → 转换器语境化报错带数据源指引
    let err = load_external_dataset(&p, EvalDatasetFormat::Locomo).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("LOCOMO"), "转换器语境化报错：{msg}");
    assert!(msg.contains("数据源"), "带数据源指引：{msg}");
}

/// 断言 3：auto 探测（不传 format）命中 locomo / longmemeval——官方
/// 数组特征识别 + 装载产物形态（查询数 / gold 折算 / subset / answer）。
#[test]
fn dataset_format_auto_detects_locomo_and_longmemeval() {
    let dir = tempfile::tempdir().unwrap();
    let p_loc = fixture(&dir, "locomo.json", M58_LOCOMO_MINI);
    let (ds_loc, fmt_loc) = load_external_dataset(&p_loc, EvalDatasetFormat::Auto).unwrap();
    assert_eq!(fmt_loc, "locomo");
    // 空白轮剔除：2 轮中 1 轮空白 → 1 memory
    assert_eq!(ds_loc.memories.len(), 1);
    assert_eq!(ds_loc.cases.len(), 2);
    assert_eq!(ds_loc.cases[0].gold, vec![0], "evidence D1:1 → 语料下标 0");
    assert_eq!(ds_loc.cases[0].subset, "multi-hop");
    assert_eq!(ds_loc.cases[1].subset, "cat2");
    assert_eq!(ds_loc.cases[0].answer.as_deref(), Some("lampshade"));

    let p_lme = fixture(&dir, "lme.json", M58_LME_MINI);
    let (ds_lme, fmt_lme) = load_external_dataset(&p_lme, EvalDatasetFormat::Auto).unwrap();
    assert_eq!(fmt_lme, "longmemeval");
    assert_eq!(ds_lme.memories.len(), 1);
    assert_eq!(ds_lme.cases.len(), 1);
    // 轮级 has_answer → gold 恰该轮；answer 补格透传
    assert_eq!(ds_lme.cases[0].gold, vec![0]);
    assert_eq!(ds_lme.cases[0].answer.as_deref(), Some("risotto"));
    assert_eq!(ds_lme.cases[0].subset, "multi-session");
}
