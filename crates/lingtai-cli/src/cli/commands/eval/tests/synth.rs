//! 合成套件与纯函数面（套件解析 / k 归一 / 均分 / 数据集形态与配比 /
//! 指标数学 / adopt 注入 / sanity 拆信号）。
use super::*;

/// 合成套件纯函数三面表驱动（批 14 T5 表驱动化：旧三测断言并集逐行
/// 迁移，域标签分面：parse_suite 界内/界外、normalize_ks 去重排序钳制、
/// split_sizes 均分）。
#[test]
fn synth_suite_pure_helpers_table_driven() {
    // parse_suite：合法两值 + 拒绝五态
    for (s, expect) in [("synth-zh-10", 10), ("synth-zh-100", 100)] {
        assert_eq!(parse_suite(s).unwrap(), expect, "{s}");
    }
    let suite_err = [
        ("synth-zh-9", "下界 10"),
        ("synth-zh-1001", "上界 1000"),
        ("synth-en-10", "仅 zh 语料"),
        ("bogus", "套件名形态"),
    ];
    for (s, why) in suite_err {
        assert!(parse_suite(s).is_err(), "{why}：{s}");
    }
    // normalize_ks：归一去重排序 + 空/越界拒
    for (input, expect) in [(vec![20, 5, 5], vec![5, 20]), (vec![5], vec![5])] {
        assert_eq!(normalize_ks(input.clone()).unwrap(), expect, "{input:?}");
    }
    assert!(normalize_ks(Vec::<usize>::new()).is_err(), "空集拒");
    assert!(normalize_ks(vec![0, 1001]).is_err(), "越界值全滤后为空");
    // split_sizes：均分与余数尾差
    for (n, size, expect) in [
        (6usize, 2usize, vec![2, 2, 2]),
        (7, 2, vec![2, 2, 2, 1]),
        (1, 2, vec![1]),
    ] {
        assert_eq!(split_sizes(n, size), expect, "{n}/{size}");
    }
    assert!(split_sizes(0, 2).is_empty(), "零语料空切分");
}

#[test]
fn dataset_deterministic_same_seed_and_differs_across_seeds() {
    let a = gen_dataset(10, 7);
    let b = gen_dataset(10, 7);
    let queries: Vec<_> = a.cases.iter().map(|c| c.query.clone()).collect();
    let bodies: Vec<_> = a.memories.iter().map(|m| m.body.clone()).collect();
    assert_eq!(
        b.cases.iter().map(|c| c.query.clone()).collect::<Vec<_>>(),
        queries,
        "同 seed 同查询"
    );
    assert_eq!(
        b.memories
            .iter()
            .map(|m| m.body.clone())
            .collect::<Vec<_>>(),
        bodies,
        "同 seed 同语料"
    );
    assert_eq!(
        b.cases.iter().map(|c| c.gold.clone()).collect::<Vec<_>>(),
        a.cases.iter().map(|c| c.gold.clone()).collect::<Vec<_>>(),
        "同 seed 同 gold"
    );
    let c = gen_dataset(10, 8);
    let bodies_c: Vec<_> = c.memories.iter().map(|m| m.body.clone()).collect();
    assert_ne!(bodies, bodies_c, "异 seed 填充句应不同（确定性 ≠ 常量）");
}

#[test]
fn dataset_shape_and_mix_for_suite_10() {
    let d = gen_dataset(10, 42);
    assert_eq!(d.cases.len(), 10);
    // 3:2 配比：词法 6（3 簇 × 2 查询）、改写 4（2 簇 × 2 查询）
    assert_eq!(
        d.cases
            .iter()
            .filter(|c| c.subset == SUBSET_LEXICAL)
            .count(),
        6
    );
    assert_eq!(
        d.cases
            .iter()
            .filter(|c| c.subset == SUBSET_PARAPHRASE)
            .count(),
        4
    );
    // 语料：词法 3 簇 × 3 + 改写 2 簇 × 2 = 13
    assert_eq!(d.memories.len(), 13);
    // gold：词法 3 成员、改写 2 成员；gold 下标在界内
    for c in &d.cases {
        let expect = match c.subset.as_str() {
            SUBSET_LEXICAL => 3,
            _ => 2,
        };
        assert_eq!(c.gold.len(), expect, "{:?}", c.query);
        assert!(c.gold.iter().all(|&i| i < d.memories.len()));
    }
    // 词法簇：查询词出现在全部 gold 正文（词法命中构造）
    for c in d.cases.iter().filter(|c| c.subset == SUBSET_LEXICAL) {
        let kw = lex_kw_of(&c.query);
        for &g in &c.gold {
            assert!(d.memories[g].body.contains(&kw), "gold 须含关键词");
        }
    }
    // 改写簇：查询与 gold 正文零字符级关键词重叠的抽样铁证（模板对）
    for c in d.cases.iter().filter(|c| c.subset == SUBSET_PARAPHRASE) {
        let q = strip_para_query(&c.query);
        for &g in &c.gold {
            let doc = &d.memories[g].body;
            let tpl = PARA_TEMPLATES
                .iter()
                .find(|(qt, _)| *qt == q)
                .expect("suite=10 走原模板");
            assert!(!doc.contains(tpl.0), "正文不得含查询表述原文");
        }
    }
}

/// 词法查询取关键词（qi=0 即本体；qi=1 「关于 X 的记录」剥壳）。
fn lex_kw_of(q: &str) -> String {
    let parts: Vec<&str> = q.split_whitespace().collect();
    if parts.len() == 3 && parts[0] == "关于" && parts[2] == "的记录" {
        parts[1].to_string()
    } else {
        q.to_string()
    }
}

/// 改写查询剥「遇到」前缀 / 〔序号〕后缀（suite=10 无后缀）。
fn strip_para_query(q: &str) -> String {
    let base = q.strip_prefix("遇到").unwrap_or(q);
    match base.find('〔') {
        Some(i) => base[..i].to_string(),
        None => base.to_string(),
    }
}

#[test]
fn metrics_math_exact() {
    let mk = |subset: &str, gold: &[&str], ranked: &[&str]| ScoredCase {
        idx: 0,
        subset: subset.to_string(),
        gold: gold.iter().map(|s| s.to_string()).collect(),
        ranked: ranked.iter().map(|s| s.to_string()).collect(),
    };
    let cases = vec![
        // gold 3 中 2 于 top5（2/3）；首个 gold 名次 2 → 1/2
        mk("lexical", &["a", "b", "c"], &["x", "a", "y", "b", "z"]),
        // gold 全缺席 → recall 0 / MRR 0
        mk("lexical", &["a"], &["x", "y"]),
    ];
    let m = subset_metrics(&cases, &[5, 1]);
    assert_eq!(m.n, 2);
    let r5 = m.recall_by_k.iter().find(|r| r.k == 5).unwrap();
    assert!((r5.recall - (2.0 / 3.0 + 0.0) / 2.0).abs() < 1e-9);
    let r1 = m.recall_by_k.iter().find(|r| r.k == 1).unwrap();
    assert!((r1.recall - 0.0).abs() < 1e-9, "top1 无 gold");
    assert!((m.mrr - (0.5 + 0.0) / 2.0).abs() < 1e-9);
    // 空子集不 panic，读数 0
    let empty = subset_metrics(&[], &[5]);
    assert_eq!(empty.n, 0);
    assert_eq!(empty.mrr, 0.0);
}

#[test]
fn para_templates_are_unique() {
    let qs: std::collections::HashSet<&str> = PARA_TEMPLATES.iter().map(|(q, _)| *q).collect();
    assert_eq!(qs.len(), PARA_TEMPLATES.len(), "模板查询侧须唯一");
    let lex: std::collections::HashSet<&str> = LEX_TOPICS.iter().copied().collect();
    assert_eq!(lex.len(), LEX_TOPICS.len(), "词法关键词须唯一");
}

#[test]
fn adopt_args_parse_and_default_zero() {
    use clap::Parser;

    use crate::cli::args::{Cli, Command, EvalArgs};
    // 缺省 0（零漂移：不注入 = 现行为）
    let cli = Cli::try_parse_from(["lingtai", "eval"]).unwrap();
    match cli.command {
        Command::Eval(EvalArgs { adopt, .. }) => assert_eq!(adopt, 0),
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // 显式 --adopt 3 → 3
    let cli = Cli::try_parse_from(["lingtai", "eval", "--adopt", "3"]).unwrap();
    match cli.command {
        Command::Eval(EvalArgs { adopt, .. }) => assert_eq!(adopt, 3),
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // 负值 / 非数值 / 缺值 → clap u32 拒绝
    assert!(Cli::try_parse_from(["lingtai", "eval", "--adopt", "-1"]).is_err());
    assert!(Cli::try_parse_from(["lingtai", "eval", "--adopt", "abc"]).is_err());
    assert!(Cli::try_parse_from(["lingtai", "eval", "--adopt"]).is_err());
}

#[test]
fn adopt_injection_touches_gold_prefix_deterministically() {
    // suite=10：6 词法查询（gold 3 条）+ 4 改写查询（gold 2 条）
    let d = gen_dataset(10, 42);
    // n=0 → 零集（--adopt 缺省零漂移）
    assert!(adopt_targets(&d, 0).is_empty());
    // n=1 → 每查询 gold 首 1 条：恰 10 项 = 各查询 gold[0]（数据集固定顺序）
    let t1 = adopt_targets(&d, 1);
    assert_eq!(t1.len(), 10);
    assert_eq!(
        t1,
        d.cases.iter().map(|c| c.gold[0]).collect::<Vec<_>>(),
        "n=1 应取各查询 gold 首条"
    );
    // n=2 → 每查询贡献其 gold 前 2 条（全部查询 gold ≥ 2）：20 项，
    // 段落序 = 查询序（flat 展开保持数据集固定顺序）
    let t2 = adopt_targets(&d, 2);
    assert_eq!(t2.len(), 20);
    for (i, c) in d.cases.iter().enumerate() {
        assert_eq!(&t2[2 * i..2 * i + 2], &c.gold[..2], "查询 {i} 的 gold 前缀");
    }
    // gold 不足 n 条 → 取全部：n=5 时 6×3 + 4×2 = 26，下标在界内
    let t5 = adopt_targets(&d, 5);
    assert_eq!(t5.len(), 26);
    assert!(t5.iter().all(|&i| i < d.memories.len()));
    // 确定性：同输入两次调用恒等
    assert_eq!(adopt_targets(&d, 2), t2);
    assert_eq!(adopt_targets(&d, 5), t5);
}

// ---- M19 Task 3：sanity 拆信号 + dataset 溯源块 ----

/// scope-prefix 探针判定拆信号（M19）：断言语义收敛为「有命中时无
/// 越界」；synth 路径（require_nonempty）保持非空断言（四槽轮转
/// 保证 team 槽有成员）；外部路径空命中不再误报 FAIL（n/a 信息位
/// 由 probe_hits=0 表达）。
#[test]
fn scope_probe_verdict_split_signal() {
    // synth 语义（require_nonempty）：空命中 = FAIL（回归面）
    assert_eq!(scope_probe_verdict(true, &[]), (false, 0));
    // synth：有命中且全落 team 子树 → OK
    assert_eq!(
        scope_probe_verdict(true, &["team:eng", "team:qa"]),
        (true, 2)
    );
    // 越界命中两路径同判 FAIL（有命中时无越界是共同下限）
    assert_eq!(
        scope_probe_verdict(true, &["team:eng", "personal:x"]),
        (false, 2)
    );
    // 外部语义：空命中 ≠ 越界泄漏 → 不 FAIL，probe_hits=0 记信息
    assert_eq!(scope_probe_verdict(false, &[]), (true, 0));
    // 外部：有命中无越界 → OK
    assert_eq!(scope_probe_verdict(false, &["team:eng"]), (true, 1));
    // 外部：越界 → FAIL
    assert_eq!(scope_probe_verdict(false, &["personal:x"]), (false, 1));
}

/// 展示态三值：FAIL（判定败）> n/a（空命中，无可断言的越界）
/// > OK（有命中且全落 team 子树）。
#[test]
fn scope_prefix_state_three_way_display() {
    assert_eq!(scope_prefix_state(false, 0), "FAIL");
    assert_eq!(scope_prefix_state(false, 3), "FAIL");
    assert_eq!(scope_prefix_state(true, 0), "n/a");
    assert_eq!(scope_prefix_state(true, 2), "OK");
}

/// dataset.subsets = 实际出现的子集名（首见序去重，确定性）。
#[test]
fn dataset_subsets_first_occurrence_dedup() {
    // synth：词法簇在前改写簇在后 → 恒 [lexical, paraphrase]
    let d = gen_dataset(10, 42);
    assert_eq!(subset_names(&d), vec!["lexical", "paraphrase"]);
    // 外部形态：自定义子集首见序，重复名不再现，缺省 all 兜底
    let ext = Dataset {
        turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
        memories: vec![MemSeed {
            type_: "episodic",
            title: None,
            body: "b".to_string(),
            tags: vec![],
        }],
        cases: vec![
            CaseSeed {
                query: "q1".to_string(),
                subset: "multi-hop".to_string(),
                gold: vec![0],
                answer: None,
            },
            CaseSeed {
                query: "q2".to_string(),
                subset: "cat2".to_string(),
                gold: vec![0],
                answer: None,
            },
            CaseSeed {
                query: "q3".to_string(),
                subset: "multi-hop".to_string(),
                gold: vec![0],
                answer: None,
            },
            CaseSeed {
                query: "q4".to_string(),
                subset: "all".to_string(),
                gold: vec![0],
                answer: None,
            },
        ],
    };
    assert_eq!(subset_names(&ext), vec!["multi-hop", "cat2", "all"]);
}
