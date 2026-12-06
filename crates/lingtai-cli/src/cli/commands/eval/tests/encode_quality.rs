//! encode-quality 确定性子集（spec §7）：金标装载校验 / 四态→三读数聚合 /
//! judge 解析 fail-open / 报告渲染。真 LLM 判分链在 `--encode-quality`
//! 显式命令（读数不进 CI，R-Q3）。

use crate::cli::commands::eval::encode_quality::{
    ENCODE_GOLD_JSON, GoldCase, GoldCorpus, GoldItem, parse_gold,
};

// ---- 装载与校验（spec §3.1 / §7-1） ----

/// 内嵌金标可装载且结构合法（建库批 19 条，七类分布按 spec §3.2）。
#[test]
fn gold_embedded_loads_and_is_valid() {
    let c = parse_gold(ENCODE_GOLD_JSON).unwrap();
    assert!(c.version >= 1);
    assert_eq!(c.cases.len(), 19, "建库定稿 19 条（spec §3.2）");
    // transcript 非空且含会话轮次标记（hooks 上报形态）
    for case in &c.cases {
        assert!(!case.transcript.trim().is_empty(), "{}", case.id);
        assert!(
            case.transcript.contains("[user]") && case.transcript.contains("[assistant]"),
            "{} transcript 应为 [user]/[assistant] 会话形态",
            case.id
        );
    }
}

/// 七类分布锁（spec §3.2）：engineering 4 / preference 3 / schedule 2 /
/// multi-topic 3 / smalltalk 3 / revoked 2 / sensitive 2；空 gold 恰 3
/// （= 闲聊噪声抑制面）。
#[test]
fn gold_kind_distribution_matches_spec() {
    let c = parse_gold(ENCODE_GOLD_JSON).unwrap();
    let mut counts = std::collections::BTreeMap::new();
    let mut empty_gold = 0usize;
    for case in &c.cases {
        *counts.entry(case.kind.clone()).or_insert(0usize) += 1;
        if case.gold.is_empty() {
            empty_gold += 1;
        }
    }
    let expect = [
        ("engineering", 4),
        ("preference", 3),
        ("schedule", 2),
        ("multi-topic", 3),
        ("smalltalk", 3),
        ("revoked", 2),
        ("sensitive", 2),
    ];
    for (kind, n) in expect {
        assert_eq!(
            counts.get(kind),
            Some(&n),
            "kind {kind} 应 {n} 条，实际 {counts:?}"
        );
    }
    assert_eq!(counts.len(), 7, "不出现分布表外的 kind：{counts:?}");
    assert_eq!(empty_gold, 3, "空 gold case 恰 3（全在 smalltalk）");
    // 空 gold 只允许出现在 smalltalk（噪声期望是闲聊类的专属语义）
    for case in &c.cases {
        if case.gold.is_empty() {
            assert_eq!(case.kind, "smalltalk", "{} 空 gold 但非 smalltalk", case.id);
        }
    }
}

/// 反序列化 derive 面锁：字段缺省语义（title/tags/note 可缺席）。
#[test]
fn gold_item_optional_fields_default() {
    let raw = r#"{"version":1,"cases":[
        {"id":"a","kind":"k","transcript":"t",
         "gold":[{"body":"正文","type":"semantic"}]}]}"#;
    let c = parse_gold(raw).unwrap();
    let GoldItem {
        title, body, tags, ..
    } = &c.cases[0].gold[0];
    assert_eq!(title, &None);
    assert_eq!(body, "正文");
    assert!(tags.is_empty(), "tags 缺席 = 空数组");
}

#[test]
fn gold_parse_rejects_bad_type_dup_ids_and_blank_body() {
    // type 白名单外拒
    let bad_type = r#"{"version":1,"cases":[{"id":"a","kind":"k","transcript":"t",
        "gold":[{"body":"b","type":"bogus"}]}]}"#;
    assert!(parse_gold(bad_type).is_err(), "type 白名单外拒");
    // case id 重复拒
    let dup = r#"{"version":1,"cases":[
        {"id":"a","kind":"k","transcript":"t","gold":[]},
        {"id":"a","kind":"k","transcript":"t2","gold":[]}]}"#;
    assert!(parse_gold(dup).is_err(), "case id 重复拒");
    // gold body 纯空白拒
    let blank = r#"{"version":1,"cases":[{"id":"a","kind":"k","transcript":"t",
        "gold":[{"body":"   ","type":"semantic"}]}]}"#;
    assert!(parse_gold(blank).is_err(), "gold body 纯空白拒");
    // 空 gold（噪声 case 期望零产出）合法
    let empty_ok = r#"{"version":1,"cases":[
        {"id":"a","kind":"k","transcript":"t","gold":[]}]}"#;
    assert!(parse_gold(empty_ok).is_ok(), "空 gold 合法");
}

/// 五值 type 白名单逐值放行（episodic/semantic/procedural/feedback/user）。
#[test]
fn gold_type_whitelist_all_five_pass() {
    for t in ["episodic", "semantic", "procedural", "feedback", "user"] {
        let raw = format!(
            r#"{{"version":1,"cases":[{{"id":"a","kind":"k","transcript":"t",
                "gold":[{{"body":"b","type":"{t}"}}]}}]}}"#
        );
        assert!(parse_gold(&raw).is_ok(), "{t} 应放行");
    }
}

/// 构造助手（后续聚合/解析测试复用）：直接构造 GoldCorpus 供字段面断言。
#[test]
fn gold_corpus_struct_shape() {
    let c = GoldCorpus {
        version: 1,
        cases: vec![GoldCase {
            id: "x".into(),
            kind: "engineering".into(),
            transcript: "[user] 内容".into(),
            gold: vec![GoldItem {
                title: Some("标题".into()),
                body: "正文".into(),
                r#type: "semantic".into(),
                tags: vec!["工程".into()],
            }],
            note: Some("考察点".into()),
        }],
    };
    assert_eq!(c.cases.len(), 1);
    assert_eq!(c.cases[0].gold[0].r#type, "semantic");
}

// ---- 四态 → 三读数聚合（spec §4.5 / §7-2） ----

use crate::cli::commands::eval::encode_quality::{CaseVerdict, QualityMetrics, aggregate};

#[test]
fn aggregate_computes_macro_metrics_with_denominator_rules() {
    let vs = vec![
        // 常规 case：recall 分子 2+0.5，分母 4；precision 分子 2.5，分母 3
        CaseVerdict {
            gold: 4,
            produced: 3,
            covered: 2,
            partial: 1,
            missed: 1,
            spurious: 0,
            expect_empty: false,
            judge_error: false,
        },
        // 期望空 case 零产出：不进两分母，empty 计 1
        CaseVerdict {
            gold: 0,
            produced: 0,
            covered: 0,
            partial: 0,
            missed: 0,
            spurious: 0,
            expect_empty: true,
            judge_error: false,
        },
        // 期望空 case 但产出 2 条（全 spurious）：empty 分母计、precision 吃 spurious
        CaseVerdict {
            gold: 0,
            produced: 2,
            covered: 0,
            partial: 0,
            missed: 0,
            spurious: 2,
            expect_empty: true,
            judge_error: false,
        },
        // judge 失败：全剔除单列（gold/produced/covered 都不进任何分母分子）
        CaseVerdict {
            gold: 5,
            produced: 5,
            covered: 5,
            partial: 0,
            missed: 0,
            spurious: 0,
            expect_empty: false,
            judge_error: true,
        },
    ];
    let m = aggregate(&vs);
    assert!(
        (m.gold_recall.unwrap() - 0.625).abs() < 1e-9,
        "recall = 2.5/4"
    );
    assert!(
        (m.precision.unwrap() - 0.5).abs() < 1e-9,
        "precision = 2.5/5"
    );
    assert_eq!(m.empty_case_pass, Some((1, 2)), "空 case 通过 1/2");
    assert_eq!(m.judge_errors, 1);
}

#[test]
fn aggregate_all_empty_or_all_judge_error_yields_none() {
    let m = aggregate(&[]);
    assert!(m.gold_recall.is_none() && m.precision.is_none());
    assert_eq!(m.empty_case_pass, None);
    let m = aggregate(&[CaseVerdict {
        gold: 3,
        produced: 2,
        covered: 2,
        partial: 0,
        missed: 1,
        spurious: 0,
        expect_empty: false,
        judge_error: true,
    }]);
    assert!(m.gold_recall.is_none() && m.precision.is_none());
    assert_eq!(m.judge_errors, 1);
}

/// produced=0 的非空 case 不进 precision 分母（零除防护——spec §4.5）。
#[test]
fn aggregate_zero_produced_nonempty_case_skips_precision_denominator() {
    let m = aggregate(&[CaseVerdict {
        gold: 2,
        produced: 0,
        covered: 0,
        partial: 0,
        missed: 2,
        spurious: 0,
        expect_empty: false,
        judge_error: false,
    }]);
    assert!(m.gold_recall.is_some(), "recall 分母照进（gold>0）");
    assert!(m.precision.is_none(), "produced=0 不进 precision 分母");
    assert_eq!(m.empty_case_pass, None, "非空 case 不进 empty 读数");
}

#[test]
fn quality_metrics_struct_shape() {
    let m = QualityMetrics {
        gold_recall: Some(0.5),
        precision: None,
        empty_case_pass: Some((2, 3)),
        judge_errors: 0,
    };
    assert_eq!(m.empty_case_pass, Some((2, 3)));
}

// ---- judge 输出解析（fail-open 路径，spec §4.4 / §7-3） ----

use crate::cli::commands::eval::encode_quality::{JudgeOutput, Verdict, parse_judge};

#[test]
fn parse_judge_accepts_valid_output() {
    let ok = r#"{"gold_verdicts":[{"idx":0,"status":"covered","by":1},
        {"idx":1,"status":"partial","by":0},
        {"idx":2,"status":"missed","by":null}],
       "produced_spurious":[{"idx":0,"reason":"闲聊复述，无记忆价值"}]}"#;
    let j: JudgeOutput = parse_judge(ok, 3, 2).unwrap();
    assert_eq!(j.gold_verdicts.len(), 3);
    assert!(matches!(j.gold_verdicts[0].status, Verdict::Covered));
    assert!(matches!(j.gold_verdicts[1].status, Verdict::Partial));
    assert!(matches!(j.gold_verdicts[2].status, Verdict::Missed));
    assert_eq!(j.spurious_idx, vec![0]);
}

#[test]
fn parse_judge_rejects_malformed_shapes() {
    // 坏 JSON
    assert!(parse_judge("not json", 1, 1).is_err());
    // gold idx 越界
    assert!(
        parse_judge(
            r#"{"gold_verdicts":[{"idx":5,"status":"covered","by":null}],"produced_spurious":[]}"#,
            2,
            2
        )
        .is_err()
    );
    // 未知 status
    assert!(
        parse_judge(
            r#"{"gold_verdicts":[{"idx":0,"status":"bogus"}],"produced_spurious":[]}"#,
            1,
            1
        )
        .is_err()
    );
    // spurious idx 越界
    assert!(
        parse_judge(
            r#"{"gold_verdicts":[],"produced_spurious":[{"idx":9}]}"#,
            0,
            1
        )
        .is_err()
    );
    // by 越界（指向不存在的产出条）同样拒——judge 输出的引用完整性
    assert!(
        parse_judge(
            r#"{"gold_verdicts":[{"idx":0,"status":"covered","by":7}],"produced_spurious":[]}"#,
            1,
            2
        )
        .is_err()
    );
}

/// 围栏容错：```json 围栏包裹的合法输出照常解析（沿 dream encode
/// strip_code_fence 先例——LLM 常把 JSON 包进围栏）。
#[test]
fn parse_judge_strips_code_fence() {
    let fenced = "```json\n{\"gold_verdicts\":[{\"idx\":0,\"status\":\"covered\",\"by\":null}],\"produced_spurious\":[]}\n```";
    assert!(parse_judge(fenced, 1, 1).is_ok());
}

// ---- 报告渲染（spec §7-4） ----

use crate::cli::commands::eval::encode_quality::{CaseRow, render_json_value, render_table};

fn sample_rows() -> Vec<CaseRow> {
    vec![
        CaseRow {
            id: "eng-decision-pnpm".into(),
            gold: 1,
            produced: 1,
            covered: 1,
            partial: 0,
            missed: 0,
            spurious: 0,
            judge_error: false,
        },
        CaseRow {
            id: "chat-weekend-plan".into(),
            gold: 0,
            produced: 2,
            covered: 0,
            partial: 0,
            missed: 0,
            spurious: 2,
            judge_error: false,
        },
        CaseRow {
            id: "bad-judge".into(),
            gold: 3,
            produced: 2,
            covered: 0,
            partial: 0,
            missed: 0,
            spurious: 0,
            judge_error: true,
        },
    ]
}

fn sample_metrics() -> crate::cli::commands::eval::encode_quality::QualityMetrics {
    crate::cli::commands::eval::encode_quality::QualityMetrics {
        gold_recall: Some(1.0),
        precision: Some(0.333),
        empty_case_pass: Some((0, 1)),
        judge_errors: 1,
    }
}

#[test]
fn render_table_has_metric_columns_and_err_rows() {
    let t = render_table(&sample_rows(), &sample_metrics());
    for col in [
        "CASE",
        "GOLD",
        "PROD",
        "COV",
        "PART",
        "MISS",
        "SPUR",
        "gold_recall",
        "precision",
        "empty_case_pass",
    ] {
        assert!(t.contains(col), "表缺列 {col}：\n{t}");
    }
    assert!(t.contains("eng-decision-pnpm"), "行 id 在场");
    assert!(t.contains("ERR"), "judge_error 行渲染 ERR");
}

/// Option 读数缺席渲染 `-`（分母零 ≠ 0 分）。
#[test]
fn render_table_absent_metrics_render_dash() {
    let m = crate::cli::commands::eval::encode_quality::QualityMetrics {
        gold_recall: None,
        precision: None,
        empty_case_pass: None,
        judge_errors: 2,
    };
    let t = render_table(&[], &m);
    assert!(t.contains('-'), "缺席读数渲染 -：\n{t}");
    assert!(t.contains('2'), "judge_errors 计数在场");
}

#[test]
fn render_json_structure() {
    let v = render_json_value(&sample_rows(), &sample_metrics());
    assert_eq!(v["metrics"]["gold_recall"], 1.0);
    assert_eq!(v["metrics"]["judge_errors"], 1);
    assert_eq!(v["metrics"]["empty_case_pass"]["pass"], 0);
    assert_eq!(v["metrics"]["empty_case_pass"]["total"], 1);
    let cases = v["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 3);
    assert_eq!(cases[2]["id"], "bad-judge");
    assert_eq!(cases[2]["judge_error"], true);
    // 缺席读数 → null（非 0）
    let v2 = render_json_value(
        &[],
        &crate::cli::commands::eval::encode_quality::QualityMetrics {
            gold_recall: None,
            precision: None,
            empty_case_pass: None,
            judge_errors: 0,
        },
    );
    assert!(v2["metrics"]["gold_recall"].is_null());
}
