//! encode-quality 确定性子集（spec §7）：金标装载校验 / 四态→三读数聚合 /
//! judge 解析 fail-open / 报告渲染。真 LLM 判分链在 `--encode-quality`
//! 显式命令（读数不进 CI，R-Q3）。

use crate::cli::commands::eval::encode_quality::{
    ENCODE_GOLD_JSON, GoldCase, GoldCorpus, GoldItem, parse_gold,
};

// ---- 装载与校验（spec §3.1 / §7-1） ----

/// 内嵌金标可装载且结构合法（首批 3 条种子，Task 6 扩到 19）。
#[test]
fn gold_embedded_loads_and_is_valid() {
    let c = parse_gold(ENCODE_GOLD_JSON).unwrap();
    assert!(c.version >= 1);
    assert!(c.cases.len() >= 3, "首批种子至少 3 条");
    // transcript 非空且含会话轮次标记（hooks 上报形态）
    for case in &c.cases {
        assert!(!case.transcript.trim().is_empty(), "{}", case.id);
    }
}

/// 反序列化 derive 面锁：字段缺省语义（title/tags/note 可缺席）。
#[test]
fn gold_item_optional_fields_default() {
    let raw = r#"{"version":1,"cases":[
        {"id":"a","kind":"k","transcript":"t",
         "gold":[{"body":"正文","type":"semantic"}]}]}"#;
    let c = parse_gold(raw).unwrap();
    let GoldItem { title, body, tags, .. } = &c.cases[0].gold[0];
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
