use super::*;

use std::time::Duration;

use lingtai_search::timeannot::TranscriptRender;

use super::dataset::{LEX_TOPICS, PARA_TEMPLATES, split_sizes};
use super::pipeline::{parse_eval_ts, pipeline_turn_ts};
use super::qa::{QA_GEN_MAX_TOKENS, QA_SYSTEM_PROMPT, qa_gen_retry_note};
use super::warmup::{graph_edge_total, warmup_encode_summary_line, warmup_summary_line};

use crate::cli::args::EvalDatasetFormat;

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

/// serve_toml 形态表驱动（批 14 T5 表驱动化：旧双测断言并集逐行迁移）。
/// 四形态：裸 sqlite / 带嵌入 / PG（--pg-dsn：storage 段切 postgres、
/// dsn 原样透传、max_pool=2=守卫 1+业务 1、bm25_backend 不写=缺省
/// pg_search 主路径）/ PG 后互斥参照的 sqlite 缺省位（互斥由 clap
/// conflicts_with 保证，此处校验 sqlite 缺省位未受染）。
#[test]
fn serve_toml_shapes_table_driven() {
    use std::path::Path;
    /// 行参数：present/absent = TOML 产物必含/不得含子串。
    struct ShapeCase {
        port: u16,
        embedding: Option<(&'static str, &'static str)>,
        pg_dsn: Option<&'static str>,
        present: &'static [&'static str],
        absent: &'static [&'static str],
        label: &'static str,
    }
    let cases = [
        ShapeCase {
            port: 18420,
            embedding: None,
            pg_dsn: None,
            present: &["bind = \"127.0.0.1:18420\"", "backend = \"sqlite\""],
            absent: &["[llm.embedding]"],
            label: "缺省纯 BM25 态",
        },
        ShapeCase {
            port: 1,
            embedding: Some(("http://127.0.0.1:9999/v1", "bge-m3")),
            pg_dsn: None,
            present: &[
                "[llm.embedding]",
                "base_url = \"http://127.0.0.1:9999/v1\"",
                "model = \"bge-m3\"",
            ],
            absent: &[],
            label: "带嵌入段",
        },
        ShapeCase {
            port: 2,
            embedding: None,
            pg_dsn: Some("postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval"),
            present: &[
                "backend = \"postgres\"",
                "dsn = \"postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval\"",
                "max_pool = 2",
            ],
            absent: &["bm25_backend"],
            label: "PG 后端（不写 = 缺省 pg_search 主路径）",
        },
        ShapeCase {
            port: 3,
            embedding: None,
            pg_dsn: None,
            present: &["backend = \"sqlite\""],
            absent: &["[storage.postgres]"],
            label: "sqlite 缺省位未受染",
        },
    ];
    for case in &cases {
        let s = serve_toml(Path::new("/tmp/d"), case.port, case.embedding, case.pg_dsn);
        for p in case.present {
            assert!(s.contains(p), "{}：应含 {p:?}：{s}", case.label);
        }
        for a in case.absent {
            assert!(!s.contains(a), "{}：不得含 {a:?}：{s}", case.label);
        }
    }
}

#[test]
fn serve_toml_extra_env_escape_hatch() {
    use std::path::Path;
    // env 卫生（M12 文档批）：守卫捕获进入时的值，Drop 兜底还原——
    // 断言失败（panic 展开）同样不污染进程 env。本用例独占
    // LINGTAI_EVAL_EXTRA_TOML（serve_toml 只读此键）——R2 教训：
    // libtest 默认并行下同键双写是竞态，守卫 panic 语义用例
    // （env_restore_guard_survives_panic）因此改用独立探针键，
    // 后续新增用例对本键写与敏感读（读值参与断言）均不得
    // ——要读先接管守卫或改用探针键
    let _guard = EnvRestore::new("LINGTAI_EVAL_EXTRA_TOML");
    unsafe { std::env::set_var("LINGTAI_EVAL_EXTRA_TOML", "[search]\nrecency_weight = 0\n") };
    let s = serve_toml(Path::new("/tmp/d"), 2, None, None);
    assert!(
        s.contains("[search]\nrecency_weight = 0"),
        "env 段原样追加：{s}"
    );
    // 未设 → 不追加
    unsafe { std::env::remove_var("LINGTAI_EVAL_EXTRA_TOML") };
    let bare = serve_toml(Path::new("/tmp/d"), 3, None, None);
    assert_eq!(bare.matches("[search]").count(), 0);
    // 纯空白 → 不追加
    unsafe { std::env::set_var("LINGTAI_EVAL_EXTRA_TOML", "   ") };
    let blank = serve_toml(Path::new("/tmp/d"), 4, None, None);
    assert_eq!(blank.matches("[search]").count(), 0, "纯空白不追加");
    // GAP-9 二轮（M74 段）：EXTRA 含 [llm.embedding] 时参数段让位——
    // 文本拼接下重复表头是 TOML 非法（duplicate key），EXTRA 面携带
    // dims/query_prefix 等参数面没有的键，须由 EXTRA 全量接管。
    unsafe {
        std::env::set_var(
            "LINGTAI_EVAL_EXTRA_TOML",
            "[llm.embedding]\nbase_url = \"http://127.0.0.1:8002/v1\"\nmodel = \"q8b\"\ndims = 4096\nquery_prefix = \"Instruct: x\\nQuery: \"\n",
        )
    };
    let extra_wins = serve_toml(
        Path::new("/tmp/d"),
        5,
        Some(("http://127.0.0.1:9999/v1", "bge-m3")),
        None,
    );
    assert_eq!(
        extra_wins.matches("[llm.embedding]").count(),
        1,
        "EXTRA 已给 embedding 段时参数段不重复生成"
    );
    assert!(
        !extra_wins.contains("base_url = \"http://127.0.0.1:9999/v1\""),
        "参数段（url 形态）让位"
    );
    assert!(extra_wins.contains("dims = 4096"), "EXTRA 段完整保留");
}

/// 守卫的 panic 语义（M12）：用例中途断言炸掉（catch_unwind 模拟），
/// Drop 仍把 env 还原到进入时的值——此前手工 restore 在 panic 路径
/// 会丢先前值，污染同进程后续用例。**键无关**（测的是 EnvRestore
/// 守卫本身，非 escape_hatch 语义）——R2 起：用独立探针键，不碰
/// LINGTAI_EVAL_EXTRA_TOML（libtest 默认并行下同键双写竞态，
/// 复审实测并行 20/20 败、串行 2/2 过）。
#[test]
fn env_restore_guard_survives_panic() {
    const KEY: &str = "LINGTAI_TEST_ENV_RESTORE_PROBE";
    let prev = std::env::var(KEY).ok();
    unsafe { std::env::set_var(KEY, "outside-value") };
    let boomed = std::panic::catch_unwind(|| {
        let _g = EnvRestore::new(KEY);
        unsafe { std::env::set_var(KEY, "in-test") };
        panic!("模拟断言失败");
    });
    assert!(boomed.is_err(), "内部应已 panic");
    assert_eq!(
        std::env::var(KEY).ok().as_deref(),
        Some("outside-value"),
        "panic 展开后 env 应还原到守卫捕获值"
    );
    // 还原进程进入本用例前的原值
    match prev {
        Some(s) => unsafe { std::env::set_var(KEY, s) },
        None => unsafe { std::env::remove_var(KEY) },
    }
}

/// env 键的 panic 安全还原守卫：`new` 捕获当前值，Drop 时恢复。
/// （edition 2024 的 set_var/remove_var 需 unsafe——测试进程内独占键
/// 上使用，见各用例注释。）
struct EnvRestore {
    key: &'static str,
    prev: Option<String>,
}

impl EnvRestore {
    fn new(key: &'static str) -> Self {
        Self {
            key,
            prev: std::env::var(key).ok(),
        }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match self.prev.clone() {
            Some(s) => unsafe { std::env::set_var(self.key, s) },
            None => unsafe { std::env::remove_var(self.key) },
        }
    }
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

// ---- 外部数据集加载器（M19 Task 1：--dataset-file → parse_dataset_file） ----

/// 写临时 fixture 文件（唯一名），返回路径。
fn fixture(dir: &tempfile::TempDir, name: &str, content: &str) -> std::path::PathBuf {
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
/// 精确断言（索引 jieba 分词无 LowerCaser——大小写敏感，查询词全取
/// 正文中小写形态）。
const BENCH_DATASET_FIXTURE: &str = r#"{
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

/// 单元测试内定位真 CLI 二进制：`current_exe` 是测试壳
/// （target/{debug,release}/deps/lingtai-<hash>），真二进制在其上级
/// 目录（cargo 布局；`CARGO_BIN_EXE_*` 仅集成测试可见）。不存在 =
/// 以完整 `cargo test -p lingtai-cli` 跑（集成测试目标连带构建真二进制）。
fn cli_exe() -> std::path::PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let bin = exe
        .parent()
        .and_then(std::path::Path::parent)
        .expect("测试壳位于 deps/ 下两级")
        .join("lingtai");
    assert!(
        bin.exists(),
        "未找到真 CLI 二进制 {}（用完整 cargo test -p lingtai-cli 跑，勿 --bin 缩围）",
        bin.display()
    );
    bin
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

/// 端到端（M19 Task 2）：fixture 文件 → parse_dataset_file → 临时
/// serve 种入 → recall 计算通路 → 英文 BM25 命中。查询词仅在 gold
/// 正文出现 ⇒ 纯 BM25 下结果集恰为 gold 集：all recall@3 = 1.0、
/// recall@1 = (0.5+1+1+0.5)/4 = 0.75、MRR = 1.0（top1 恒 gold）。
#[test]
fn bench_fixture_end_to_end_temp_serve_bm25_hits() {
    let dir = tempfile::tempdir().unwrap();
    let p = fixture(&dir, "bench-fixture.json", BENCH_DATASET_FIXTURE);
    let dataset = parse_dataset_file(&p).unwrap();
    let label = p.display().to_string();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let report = rt
        .block_on(run_eval_with_bin(
            &cli_exe(),
            &dataset,
            &ReportOrigin::External {
                path: label.clone(),
                format: None,
            },
            &[1, 3],
            None,
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false, // M91 T8：通道旗标（memory 臂不消费）
        ))
        .unwrap();
    // M19 正式化：外部路径 suite 置 "external"（回归 synth 语义——
    // suite 是 synth 套件名）、seed 置 0；文件路径收编进 dataset.source
    assert_eq!(report.suite, "external", "外部数据集 suite 占位");
    assert_eq!(report.seed, 0, "外部数据集不适用 seed");
    assert_eq!(report.dataset.source, label, "dataset.source = 文件路径");
    assert_eq!(report.dataset.memories, 6);
    assert_eq!(report.dataset.queries, 4);
    assert_eq!(
        report.dataset.subsets,
        vec![
            "multi-hop".to_string(),
            "cat2".to_string(),
            "cat3".to_string()
        ],
        "subsets = 实际出现的子集名（首见序去重）"
    );
    assert_eq!(report.mode, "bm25");
    assert_eq!(report.corpus, 6);
    assert_eq!(report.queries, 4);
    assert_eq!(report.vectors, 0);
    // 非法子集名（multi-hop/cat2/cat3）不计入 lexical/paraphrase，仅 all
    assert_eq!(report.subsets.lexical.n, 0);
    assert_eq!(report.subsets.paraphrase.n, 0);
    assert_eq!(report.subsets.all.n, 4);
    let r1 = report
        .subsets
        .all
        .recall_by_k
        .iter()
        .find(|r| r.k == 1)
        .unwrap();
    assert!(
        (r1.recall - 0.75).abs() < 1e-9,
        "recall@1（实际 {}）",
        r1.recall
    );
    let r3 = report
        .subsets
        .all
        .recall_by_k
        .iter()
        .find(|r| r.k == 3)
        .unwrap();
    assert!(
        (r3.recall - 1.0).abs() < 1e-9,
        "英文 BM25 应全命中（实际 {}）",
        r3.recall
    );
    assert!(
        (report.subsets.all.mrr - 1.0).abs() < 1e-9,
        "top1 恒 gold（实际 {}）",
        report.subsets.all.mrr
    );
    assert!(
        report.scope_prefix_ok,
        "team:* 前缀顺带断言（有命中无越界）"
    );
    assert_eq!(
        report.probe_hits, 2,
        "探针 = 首条查询，gold 恰落 team 槽 ×2"
    );
    // R-M19-6 零漂移面：无冒号语法类查询 → 零跳过
    assert_eq!(report.dataset.skipped_queries, 0);
}

// ---- M19 final review R-M19-6：单查询 400 skip+计数 ----

/// 汇总行格式：计数 + 首条示例按 char 截断（多字节问句不 panic）。
#[test]
fn skip_summary_line_format_and_truncation() {
    let line = skip_summary_line(3, "What is the standup time at 10:30?");
    assert_eq!(
        line,
        "skipped 3 queries (HTTP 400, syntax-class; e.g. \"What is the standup time at 10:30?\")"
    );
    // 超长示例截断到 60 chars + 省略号（char 边界——中文多字节安全）
    let line = skip_summary_line(1, &"问题".repeat(80));
    let shown = line
        .split("e.g. \"")
        .nth(1)
        .and_then(|s| s.strip_suffix("\")"))
        .expect("汇总行形状");
    assert_eq!(shown.chars().count(), 61, "60 chars + 省略号");
    assert!(shown.ends_with('…'));
    assert!(line.starts_with("skipped 1 queries (HTTP 400, syntax-class;"));
}

/// 单查询 400 降级（R-M19-6 终审裁定，终审实测复现的形态）：自然
/// 英语问句含 `10:30` 时 tantivy QueryParser 按 `字段:值` 解析 →
/// `GET /api/search` 400。裁定落 **skip+计数** 而非纯文档——单查询
/// 400 不再整体退出（修复前 eval_body 无部分报告硬中断），与转换器
/// 「不造假」哲学同构；仅 400 降级（连接错/5xx 仍硬失败——降级面
/// 最小）。冒号问句放**首位**，顺带覆盖探针选择：探针须退用首条
/// **未跳过**查询（400 重放必再 400，否则误报 FAIL）。
///
/// 英文 BM25 确定性沿用 bench fixture 口径：查询词仅在 gold 正文
/// 出现（小写逐字）→ 未跳过查询 top-k 恒为 gold，recall/MRR 可
/// 精确断言（1.0）。
const COLON_TIME_FIXTURE: &str = r#"{
      "memories": [
        {"id": "conv-9-s1-t1", "body": "[9:00 am on 5 May, 2024] Ada: the sourdough starter finally doubled overnight.", "tags": ["locomo", "session-1"]},
        {"id": "conv-9-s1-t2", "body": "[9:00 am on 5 May, 2024] Ben: the harbor ferry departed late because of fog.", "tags": ["locomo", "session-1"]},
        {"id": "conv-9-s1-t3", "body": "[9:00 am on 5 May, 2024] Ada: the balcony tomatoes need watering every morning.", "tags": ["locomo", "session-1"]}
      ],
      "queries": [
        {"q": "What time did the ferry leave at 10:30 in the morning", "gold": ["conv-9-s1-t2"]},
        {"q": "sourdough starter", "gold": ["conv-9-s1-t1"]},
        {"q": "balcony tomatoes", "gold": ["conv-9-s1-t3"]}
      ]
    }"#;

/// e2e：含冒号时间问句的 fixture → eval 完整跑完 + skipped_queries=1
/// + 其余查询指标正常（跳过项不进 recall/MRR 分母）。
#[test]
fn colon_time_query_skipped_with_counter_rest_scored() {
    let dir = tempfile::tempdir().unwrap();
    let p = fixture(&dir, "colon-time.json", COLON_TIME_FIXTURE);
    let dataset = parse_dataset_file(&p).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    // 修复前：首条查询 400 → run_eval 整体 Err（无部分报告）。
    // 修复后：完整跑完，报告可断言。
    let report = rt
        .block_on(run_eval_with_bin(
            &cli_exe(),
            &dataset,
            &ReportOrigin::External {
                path: p.display().to_string(),
                format: None,
            },
            &[1, 3],
            None,
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false, // M91 T8：通道旗标（memory 臂不消费）
        ))
        .unwrap();
    // skip+计数：恰 1 条（首条冒号问句），queries 口径仍为数据集总数
    assert_eq!(report.dataset.skipped_queries, 1);
    assert_eq!(report.queries, 3, "queries = 数据集总数（含跳过）");
    assert_eq!(report.dataset.queries, 3);
    // 跳过项不进分母：all.n = 2（q2/q3 照常打分），非 3
    assert_eq!(report.subsets.all.n, 2, "跳过项不进 recall/MRR 分母");
    // 其余查询指标正常：查询词仅在 gold 正文 → top1 恒 gold
    let r1 = report
        .subsets
        .all
        .recall_by_k
        .iter()
        .find(|r| r.k == 1)
        .unwrap();
    assert!((r1.recall - 1.0).abs() < 1e-9, "实际 {}", r1.recall);
    assert!(
        (report.subsets.all.mrr - 1.0).abs() < 1e-9,
        "实际 {}",
        report.subsets.all.mrr
    );
    // 探针退用首条未跳过查询（q2 "sourdough starter"，gold 落
    // team:eng 槽）——冒号问句不再把探针打成误报 FAIL
    assert!(report.scope_prefix_ok, "探针应跳过 400 查询仍取到正常读数");
    assert!(report.probe_hits >= 1, "探针在未跳过查询上应有命中");
}

// ---- M28 Task 2：预热库复用 / warmup 收敛 / 并发播种（wiremock 假 serve） ----

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, MockServer, Request as MockRequest, ResponseTemplate};

/// 唯一临时子目录（std::env::temp_dir() 下；Drop 清理——断言 panic
/// 同样不泄漏）。与 tempfile::tempdir 的差别：路径在 run 前不存在、
/// 由被测代码 create_dir_all（--data-dir「不存在先建」语义的测面）。
struct TempSubdir(std::path::PathBuf);

impl TempSubdir {
    fn new(tag: &str) -> Self {
        let uniq = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "lingtai-eval-m28-{tag}-{}-{uniq}",
            std::process::id()
        )))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempSubdir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// body → 可区分 id（echo hash 锁：mock 按请求体回 id，ids[i] ↔
/// memories[i] 的归位由请求体内容证明——测①/④共用）。
fn echo_id(body: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    body.hash(&mut h);
    format!("id-{:016x}", h.finish())
}

/// 请求体 → body 字段（POST /api/memories 的 JSON）。
fn body_of(req: &MockRequest) -> String {
    req.body_json::<serde_json::Value>()
        .ok()
        .and_then(|v| v["body"].as_str().map(str::to_string))
        .unwrap_or_default()
}

/// MemoryDto 全字段 mock 形状（RestBackend::add/get/search 反序列化所需；
/// scope 取 team 槽——scope-prefix 探针不误报 FAIL）。
fn dto_json(id: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "type": "episodic",
        "scope": "team:eng",
        "title": null,
        "body": "mock body",
        "confidence": 0.5,
        "status": "active",
        "tags": [],
        "sources": [],
        "modified_at": "2026-11-21T00:00:00Z"
    })
}

/// M35 --qa-context-date 的回溯通道 mock：GET /api/transcripts/{指针}
/// 回 exact + 给定 `at`（路径按 RestBackend 的段编码形态挂——`:` 等
/// 非保留字符必须百分号编码，编码即请求形状锁）。
async fn mount_transcript_at_for(server: &MockServer, pointer: &str, at: &str) {
    let mut enc = String::with_capacity(pointer.len());
    for b in pointer.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    Mock::given(method("GET"))
        .and(path(format!("/api/transcripts/{enc}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "exact",
            "id": "01JDR",
            "owner": "default",
            "at": at,
            "content": "会话原文",
            "truncated": false
        })))
        .mount(server)
        .await;
}

/// 生成调用的 user prompt（chat_calls 的第偶数项——串行链每查询
/// gen→judge 交替）。
async fn gen_users(server: &MockServer) -> Vec<String> {
    chat_calls(server)
        .await
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 2 == 0)
        .map(|(_, r)| {
            r.body_json::<serde_json::Value>().unwrap()["messages"][1]["content"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// eval 全端点假 serve：POST add（echo id）+ PATCH + GET + search
/// （固定命中集）+ stats。stats 的 `memories.total` 是**状态读数** =
/// 初始存量（`memory_total`——空库守卫/库实况校验的测面）+ 本 serve
/// 已受理的 POST add 数——首跑播种后读数随库增长，复用跑读到与
/// seed-map 指纹一致的实况（静态读数会同时满足不了守卫要 0 与复用
/// 校验要 N）。graph 端点按用例另挂（测③/⑤）。
async fn mount_eval_surface(server: &MockServer, hits: Vec<serde_json::Value>, memory_total: u64) {
    let store = Arc::new(AtomicUsize::new(memory_total as usize));
    Mock::given(method("POST"))
        .and(path("/api/memories"))
        .respond_with({
            let store = Arc::clone(&store);
            move |req: &MockRequest| {
                store.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_json(dto_json(&echo_id(&body_of(req))))
            }
        })
        .mount(server)
        .await;
    Mock::given(method("PATCH"))
        .and(path_regex(r"^/api/memories/[^/]+$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "ok": true })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/api/memories/[^/]+$"))
        .respond_with(|_: &MockRequest| {
            ResponseTemplate::new(200).set_body_json(dto_json("mock-get"))
        })
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({ "hits": hits })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/stats"))
        .respond_with({
            let store = Arc::clone(&store);
            move |_: &MockRequest| {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "vectors": 0,
                    "memories": { "total": store.load(Ordering::SeqCst) }
                }))
            }
        })
        .mount(server)
        .await;
}

/// /api/graph 有状态 mock：请求计数 / `samples_per_round` = 轮次，
/// 每轮各样本响应的 edges 数组长度 = `edges_of(round)`。
async fn mount_graph_rounds<F>(server: &MockServer, samples_per_round: usize, edges_of: F)
where
    F: Fn(usize) -> usize + Send + Sync + 'static,
{
    let counter = Arc::new(AtomicUsize::new(0));
    let edges_of = Arc::new(edges_of);
    Mock::given(method("GET"))
        .and(path("/api/graph"))
        .respond_with(move |_: &MockRequest| {
            let round = counter.fetch_add(1, Ordering::SeqCst) / samples_per_round;
            let n = edges_of(round);
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "nodes": [],
                "edges": (0..n).map(|_| serde_json::json!({})).collect::<Vec<_>>()
            }))
        })
        .mount(server)
        .await;
}

/// 计数（method + path 精确匹配）。
fn count_requests(reqs: &[MockRequest], method_: &str, path_: &str) -> usize {
    reqs.iter()
        .filter(|r| r.method.as_str() == method_ && r.url.path() == path_)
        .count()
}

fn mock_backend(server: &MockServer) -> RestBackend {
    RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
    }
}

/// n 条互异 body 的小数据集（gold 下标 [0,1] / [2]；hits 全量回时
/// recall@5 = 1.0 可精确断言）。
fn dataset_n(n: usize) -> Dataset {
    Dataset {
        turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
        memories: (0..n)
            .map(|i| MemSeed {
                type_: "episodic",
                title: None,
                body: format!(
                    "m28-body-{i:03}：唯一正文编号 {i:03}，echo id 与乱序归位锁的请求体证据。"
                ),
                tags: vec![],
            })
            .collect(),
        cases: vec![
            CaseSeed {
                query: "m28-body".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![0, 1],
                answer: None,
            },
            CaseSeed {
                query: "唯一正文编号".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![2],
                answer: None,
            },
        ],
    }
}

/// PG 空库守卫（--pg-dsn，2026-11-25）：pg_dsn 给出且库非空
/// （/api/stats memories.total > 0）→ 明确报错（多臂每库独立语义），
/// 不播种不异质化零 POST——与 sqlite --data-dir 的空库守卫同族。
#[test]
fn pg_dsn_nonempty_store_rejected() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 3).await; // stats 非零 = 非空库
        let err = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            Some("postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval"),
            None,
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("PG 评测库非空") && msg.contains("3 条记忆"),
            "空库守卫文案：{msg}"
        );
    });
}

/// 测①（M28 --data-dir）：临时目录首跑 = 全量播种（POST 数 = 语料数），
/// 并写 eval-seed-map.json；同目录二跑 = 零新增 POST/PATCH（复用跳过
/// 播种/adopt/异质化三段）、GET /api/search 照常到达（打分不受影响），
/// 且二跑使用的 ids 与 seed-map 逐位一致（hits=echo ids 下 recall@5
/// = 1.0——gold 用 map ids 打分，错位即 0）。
#[test]
fn data_dir_reuse_skips_seeding() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(6);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let backend = mock_backend(&server);
        let dir = TempSubdir::new("reuse");

        // 首跑：POST = 语料数；seed-map 落盘且内容 = 请求序 ids
        eval_body(
            &backend,
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            Some(dir.path()),
            0,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs = server.received_requests().await.unwrap();
        let posts1 = count_requests(&reqs, "POST", "/api/memories");
        let patch1 = reqs.iter().filter(|r| r.method.as_str() == "PATCH").count();
        assert_eq!(posts1, ds.memories.len(), "首跑全量播种");
        assert_eq!(patch1, ds.memories.len(), "异质化 PATCH 每条一次（复用前）");
        let map_path = dir.path().join("eval-seed-map.json");
        let map: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&map_path).unwrap()).unwrap();
        assert_eq!(map["memories"], ds.memories.len(), "指纹位 = 语料数");
        let ids = map["ids"].as_array().unwrap();
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                id,
                &serde_json::json!(echo_id(&ds.memories[i].body)),
                "map.ids[{i}] ↔ memories[{i}]"
            );
        }

        // 二跑：零新增 POST/PATCH（复用），search 照常（每跑 = 查询 2 + 探针 1）；
        // adopt=2 顺带覆盖 M-1 接线：复用路跳过注入只打提示（gold GET 不发）
        let report = eval_body(
            &backend,
            &ds,
            "synth",
            &[5],
            "bm25",
            2,
            Some(dir.path()),
            0,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs2 = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs2, "POST", "/api/memories"),
            posts1,
            "复用零播种"
        );
        assert_eq!(
            reqs2
                .iter()
                .filter(|r| r.method.as_str() == "PATCH")
                .count(),
            patch1,
            "复用跳过异质化"
        );
        assert_eq!(
            count_requests(&reqs2, "GET", "/api/search"),
            2 * (ds.cases.len() + 1),
            "两跑各 = 查询数 + scope 探针 1（打分照常）"
        );
        // ids 与 seed-map 逐位一致：hits = 数据集 echo ids，gold 走 map ids
        // ——错位则 top-k 命中为空、recall 0（此处锁 1.0）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        assert_eq!(report.dataset.skipped_queries, 0);
    });
}

/// 测②（M28）：--data-dir 新路径（目录不存在——先建）跑完 →
/// `<PATH>/eval-seed-map.json` 在，wire 形态 `{"memories": N, "ids":
/// [...]}`（指纹 + 请求序 ids，M28 T2 修复格式）。
#[test]
fn seed_map_written_after_fresh_run() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let dir = TempSubdir::new("seedmap");
        assert!(!dir.path().exists(), "新路径：目录由 eval 先建");

        eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            Some(dir.path()),
            0,
            None,
            None,
        )
        .await
        .unwrap();

        let map_path = dir.path().join("eval-seed-map.json");
        let map: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&map_path).unwrap()).unwrap();
        assert_eq!(map["memories"], ds.memories.len(), "指纹位 = 语料数");
        let ids = map["ids"].as_array().unwrap();
        assert_eq!(ids.len(), ds.memories.len());
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                id,
                &serde_json::json!(echo_id(&ds.memories[i].body)),
                "ids 保序落盘"
            );
        }
    });
}

/// 测③（M28 --warmup-secs）：graph 前两轮 10 边、第三轮起 12 → 首查询
/// 在 12 稳定两个间隔后开始（5 轮 × 8 样本 = 40 GET，10/10/12/12/12——
/// 若首两轮 10==10 即收敛则只有 16 GET，锁死「防首读伪稳定」语义）；
/// 边数每轮变化的 mock + 小 budget → timeout 后打分照常。时钟暂停
/// （start_paused）让 5s 间隔在测试墙钟内瞬时推进。
#[test]
fn warmup_converges_on_stable_edges() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let ds = dataset_n(16);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();

        // 收敛路径：10,10,12,12,12 → 第 5 轮（第二个持平间隔）收敛
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits.clone(), 0).await;
        mount_graph_rounds(&server, 8, |round| if round < 2 { 10 } else { 12 }).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            30,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "GET", "/api/graph"),
            5 * 8,
            "5 轮 × 8 样本（r3 首 12，r4/r5 持平两间隔才收敛）"
        );
        let first_search = reqs
            .iter()
            .position(|r| r.method.as_str() == "GET" && r.url.path() == "/api/search")
            .unwrap();
        let last_graph = reqs
            .iter()
            .rposition(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
            .unwrap();
        assert!(last_graph < first_search, "warmup 全部轮询在首查询前");
        // 打分不受 warmup 影响（hits = echo ids → 1.0）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        // stderr 摘要行格式（eprintln 走 libtest 捕获——构造函数锁文本）
        assert_eq!(
            warmup_summary_line(96, 20, true),
            "warmup: edges=96 waited=20 (converged)"
        );
        assert_eq!(
            warmup_summary_line(96, 10, false),
            "warmup: edges=96 waited=10 (timeout)"
        );

        // 超时路径：边数每轮 +1 永不稳定，budget 11 → r1/r2/r3（0/5/10s）
        // 后下一轮越界即 timeout，查询照常开跑
        let server2 = MockServer::start().await;
        mount_eval_surface(&server2, hits, 0).await;
        mount_graph_rounds(&server2, 8, |round| 10 + round).await;
        let report2 = eval_body(
            &mock_backend(&server2),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            11,
            None,
            None,
        )
        .await
        .unwrap();
        let reqs2 = server2.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs2, "GET", "/api/graph"),
            3 * 8,
            "budget 11：r1(0s)/r2(5s)/r3(10s) 后 10+5>11 → timeout"
        );
        let first_search2 = reqs2
            .iter()
            .position(|r| r.method.as_str() == "GET" && r.url.path() == "/api/search")
            .unwrap();
        let last_graph2 = reqs2
            .iter()
            .rposition(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
            .unwrap();
        assert!(last_graph2 < first_search2, "timeout 后查询才开跑");
        assert_eq!(report2.dataset.skipped_queries, 0, "timeout 不中断评测");
    });
}

/// 图路实验教训（2026-11-21）：0 边是「产边未开始」不是「稳定」——
/// LLM 确认大 payload 可达分钟级，若 0 被判 converged 会假收敛跳过
/// 等待（打分跑在无边库上）。恒 0 + budget 12 → 走满 timeout 路径。
#[test]
fn warmup_zero_edges_never_converges() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let ds = dataset_n(16);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_graph_rounds(&server, 8, |_round| 0).await; // 恒 0 边
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            12, // budget：r0/r1 各睡 5s 后 r2 判 10+5>12 → timeout
            None,
            None,
        )
        .await
        .unwrap();
        assert!(report.queries > 0, "timeout 路径照常评测");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "GET", "/api/graph"),
            3 * 8,
            "恒 0 不收敛：3 轮 × 8 样本后 budget 到顶走 timeout"
        );
    });
}

/// 测④（M28 并发播种）：add 端点按请求体回可区分 id（echo hash）且
/// 响应延迟随 body 编号交错（350/450/550/650ms——完成序 ≠ 请求序）→
/// 并发跑后 ids[i] = echo(memories[i].body) 逐位对应（乱序归位锁）。
/// 「并发真的发生」用**到达时间戳**证明（墙钟断言在并行测试负载下
/// 抖动，实测翻车）：所有响应延迟 ≥ 350ms ⇒ 串行客户端下一请求必在
/// 上一响应完成后才发出（相邻到达间隔 ≥ 350ms——硬下界），首请求
/// 350ms 窗口内的到达数恒为 1；8 窗口并发下前 8 个到达在 ms 级挤进
/// 该窗口。断言 ≥ 5：两侧各留数量级余量，负载不敏感。
#[test]
fn concurrent_seeding_preserves_order() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        let arrivals = Arc::new(std::sync::Mutex::new(Vec::<std::time::Instant>::new()));
        let seen = Arc::clone(&arrivals);
        Mock::given(method("POST"))
            .and(path("/api/memories"))
            .respond_with(move |req: &MockRequest| {
                let body = body_of(req);
                seen.lock().unwrap().push(std::time::Instant::now());
                // body 首段 "m28-body-<idx>：…" → idx → 交错大延迟
                let idx: u64 = body
                    .split('：')
                    .next()
                    .and_then(|seg| seg.rsplit('-').next().and_then(|s| s.parse().ok()))
                    .unwrap_or(0);
                ResponseTemplate::new(200)
                    .set_body_json(dto_json(&echo_id(&body)))
                    .set_delay(Duration::from_millis(350 + (idx % 4) * 100))
            })
            .mount(&server)
            .await;
        let ds = dataset_n(16);
        let backend = mock_backend(&server);

        let ids = seed_store(&backend, &ds).await.unwrap();

        assert_eq!(ids.len(), ds.memories.len());
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(
                id,
                &echo_id(&ds.memories[i].body),
                "ids[{i}] ↔ memories[{i}]（乱序归位锁）"
            );
        }
        // 并发实据：首请求到达后 350ms（最小响应延迟）内的到达数。
        // 串行恒 1（下一请求须等上一响应 ≥350ms）；8 窗口应接近 8。
        let arrivals = arrivals.lock().unwrap();
        let t0 = arrivals[0];
        let within: Vec<_> = arrivals
            .iter()
            .filter(|t| t.duration_since(t0) < Duration::from_millis(350))
            .collect();
        assert!(
            within.len() >= 5,
            "首响应完成前应有 ≥5 请求在飞（实际 {}：串行回归恒 1）",
            within.len()
        );
    });
}

/// 测⑤（M28 T2 修复：warmup scope 对齐）：graph_edge_total 的每个样本
/// 请求带 `scope` 参数且与该样本的播种槽位对齐（播种 scope =
/// `SCOPES[idx % 4]`——缺省无参查询回退 personal:default，四槽语料恒
/// 空读数）。16 ids → step 2 → 样本位 0,2,…,14 → 期望 scope 逐位核对，
/// 另锁 hops=1 在参。
#[test]
fn warmup_graph_queries_carry_seeded_scope() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/graph"))
            .respond_with(|_: &MockRequest| {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "nodes": [],
                    "edges": [serde_json::json!({}), serde_json::json!({})]
                }))
            })
            .mount(&server)
            .await;
        let ids: Vec<String> = (0..16).map(|i| format!("seed-id-{i:02}")).collect();
        let total = graph_edge_total(&mock_backend(&server), &ids)
            .await
            .unwrap();
        assert_eq!(total, 2 * 8, "8 样本 × 2 边");

        let reqs = server.received_requests().await.unwrap();
        let graph_reqs: Vec<_> = reqs
            .iter()
            .filter(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
            .collect();
        assert_eq!(graph_reqs.len(), 8, "16 ids 均匀 8 样本（step 2）");
        let seed_at = |s: &str| -> usize {
            s.strip_prefix("seed-id-")
                .and_then(|n| n.parse().ok())
                .expect("seed 形态 seed-id-<idx>")
        };
        for r in &graph_reqs {
            let pairs: Vec<(String, String)> = r
                .url
                .query_pairs()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let get = |k: &str| pairs.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
            let seed = get("seed").expect("seed 参数在");
            let scope = get("scope").expect("scope 参数在（槽位对齐）");
            assert_eq!(get("hops").as_deref(), Some("1"));
            let idx = seed_at(&seed);
            assert_eq!(
                scope,
                SCOPES[idx % SCOPES.len()],
                "样本（ids[{idx}]）的 scope 须与其播种槽位一致"
            );
        }
    });
}

/// 复用守卫错误路径表驱动（批 14 T5 表驱动化：旧三测断言并集逐行迁移
/// ——复用判定三面：seed-map 指纹 / 空库守卫 / 库实况校验）。共同
/// 形态：数据集 + mock 面（stats 计数可控）+ 可选预置 seed-map →
/// eval_body 必失败 → 错误链必含指引子串 + 对应计数器须零（不播种 /
/// 不开跑打分——防语料叠加与空库全零报告）。
#[test]
fn warmup_reuse_guards_table_driven() {
    /// 行参数：map 预置 = (id 前缀, 条数)——map 自身内部一致
    /// （memories == ids.len()）；alt_pair = 指引二选一（OR 语义）；
    /// zero_counter = 该 (method, path) 请求数必须为 0。
    struct GuardCase {
        label: &'static str,
        dir_tag: &'static str,
        n: usize,
        stats_total: u64,
        map: Option<(&'static str, usize)>,
        needles: &'static [&'static str],
        alt_pair: Option<(&'static str, &'static str)>,
        zero_counter: (&'static str, &'static str),
    }
    let cases = [
        // 测⑥（指纹）：map 的 memories 指纹与当前数据集语料数不符 →
        // 明确报错（文案含两数字与重建指引），不播种不覆盖
        GuardCase {
            label: "指纹不符",
            dir_tag: "fingerprint",
            n: 6,
            stats_total: 0,
            map: Some(("foreign", 16)),
            needles: &["16", "6", "同数据集", "删目录重建"],
            alt_pair: None,
            zero_counter: ("POST", "/api/memories"),
        },
        // 测⑦（空库守卫）：复用判定未命中而库非空（首跑崩溃残留 /
        // map 格式不符）→ 明确报错退出，零播种
        GuardCase {
            label: "非空目录守卫",
            dir_tag: "guard",
            n: 4,
            stats_total: 13,
            map: None,
            needles: &["13 条记忆"],
            alt_pair: Some(("删目录重建", "换空目录")),
            zero_counter: ("POST", "/api/memories"),
        },
        // 测⑧（库实况校验）：指纹通过而库实况不符（删库留 map / 库
        // 损坏——stats ≠ map.memories）→ 报错不进打分（防空库全零报告）
        GuardCase {
            label: "库实况不符",
            dir_tag: "count-mismatch",
            n: 6,
            stats_total: 2,
            map: Some(("residual", 6)),
            needles: &["2 条记忆", "6 条", "库文件缺失/损坏", "删目录重建"],
            alt_pair: None,
            zero_counter: ("GET", "/api/search"),
        },
    ];
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for case in &cases {
            let ds = dataset_n(case.n);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, case.stats_total).await;
            let dir = TempSubdir::new(case.dir_tag);
            if let Some((prefix, count)) = case.map {
                std::fs::create_dir_all(dir.path()).unwrap();
                std::fs::write(
                    dir.path().join("eval-seed-map.json"),
                    serde_json::to_string_pretty(&serde_json::json!({
                        "memories": count,
                        "ids": (0..count).map(|i| format!("{prefix}-{i}")).collect::<Vec<_>>(),
                    }))
                    .unwrap(),
                )
                .unwrap();
            }
            let err = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            for n in case.needles {
                assert!(msg.contains(n), "{}：错误链应含 {n:?}：{msg}", case.label);
            }
            if let Some((a, b)) = case.alt_pair {
                assert!(
                    msg.contains(a) || msg.contains(b),
                    "{}：指引二选一缺失：{msg}",
                    case.label
                );
            }
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, case.zero_counter.0, case.zero_counter.1),
                0,
                "{}：{} {} 计数须为零",
                case.label,
                case.zero_counter.0,
                case.zero_counter.1
            );
        }
    });
}

/// M-1（复用路 --adopt 跳过提示）：格式锁（eprintln 走 libtest 捕获，
/// 纯函数断言——warmup_summary_line 同款先例）。
#[test]
fn adopt_skip_note_format() {
    assert_eq!(
        adopt_skip_note(3),
        "note: --adopt 3 skipped on prebuilt store (adoption needs fresh run)"
    );
}

// ---- M29 Task 1：QA-judge 链（--qa-judge；检索 top-k → chat 生成 → judge 0/1） ----

/// QA 数据集：dataset_n + 全量 answer（QA 链判分锚）。
fn dataset_with_answers(n: usize) -> Dataset {
    let mut ds = dataset_n(n);
    for (i, c) in ds.cases.iter_mut().enumerate() {
        c.answer = Some(format!("gold-answer-{i}"));
    }
    ds
}

/// QA-judge 的 chat mock（POST /chat/completions）：按 system prompt 分派
/// ——生成调用（QA_SYSTEM_PROMPT）回 `gen_out`；judge 调用
/// （JUDGE_SYSTEM_PROMPT）按到达序回 `judge_outs`（串行打分循环保证
/// 每查询 gen→judge 交替；序列耗尽重复末项）；其它 system → 400
/// （形状锁：生成/judge 必须用既定 prompt 常量）。
async fn mount_chat_qa(server: &MockServer, gen_out: &str, judge_outs: Vec<String>) {
    let gen_out = gen_out.to_string();
    let judge_outs = Arc::new(judge_outs);
    let judge_idx = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |req: &MockRequest| {
            let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("");
            let out = if system == QA_SYSTEM_PROMPT {
                gen_out.clone()
            } else if system == JUDGE_SYSTEM_PROMPT {
                let i = judge_idx.fetch_add(1, Ordering::SeqCst);
                judge_outs
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| judge_outs.last().cloned().unwrap_or_default())
            } else {
                return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": out}}]
            }))
        })
        .mount(server)
        .await;
}

/// [`mount_chat_qa`] 的生成序列形态（M91 T8e）：生成调用（每次
/// 重试各计一次）按到达序回 `gen_outs`（序列耗尽重复末项）；judge
/// 恒回 `judge_out`。空串生成 = thinking 空正文（content 留空 →
/// complete_with_usage bail 空 content 错）。
async fn mount_chat_qa_gen_seq(server: &MockServer, gen_outs: Vec<String>, judge_out: &str) {
    let gen_outs = Arc::new(gen_outs);
    let judge_out = judge_out.to_string();
    let gen_idx = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |req: &MockRequest| {
            let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("");
            let out = if system == QA_SYSTEM_PROMPT {
                let i = gen_idx.fetch_add(1, Ordering::SeqCst);
                gen_outs
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| gen_outs.last().cloned().unwrap_or_default())
            } else if system == JUDGE_SYSTEM_PROMPT {
                judge_out.clone()
            } else {
                return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": out}}]
            }))
        })
        .mount(server)
        .await;
}

/// 测试用 QA chat 上下文（端点 = mock server；judge_model 进报告断言）。
fn qa_chat(server: &MockServer) -> QaChat {
    qa_chat_opts(server, false, false, false)
}

/// [`qa_chat`] 的 M33/M36/M38 旋钮形态：`context_date` =
/// `--qa-context-date` 旗标（开 = 上下文日期前缀；by_subset 分层不受
/// 它控——R-M33-5）、`bootstrap` = `--qa-bootstrap-context` 旗标
/// （开 = 两路 type 过滤前置命中拼装生成上下文——M36 A3-1 消费层
/// 分层模拟）、`per_query` = `--qa-per-query` 旗标（开 = 报告出
/// per_query 数组——M38 opt-in 构造门）。
fn qa_chat_opts(
    server: &MockServer,
    context_date: bool,
    bootstrap: bool,
    per_query: bool,
) -> QaChat {
    let cfg = lingtai_llm::ChatCfg {
        base_url: server.uri(),
        model: "mock-judge-model".to_string(),
        api_key: None,
        enable_thinking: None,
    };
    QaChat {
        client: lingtai_llm::ChatClient::new(&cfg).unwrap(),
        judge_model: cfg.model.clone(),
        context_date,
        bootstrap_context: bootstrap,
        per_query,
        context_top: QA_CONTEXT_TOP,
        // M91 T8d：测试缺省 full（plain 臂用例就地覆盖本字段）
        transcript_render: TranscriptRender::Full,
        // M91 AML 契约臂：测试缺省 16k（宽预算用例就地覆盖本字段）
        transcript_ctx_budget: QA_TRANSCRIPT_CTX_BUDGET_TOKENS,
    }
}

/// 已收请求里的 chat 调用（生成 + judge）。
async fn chat_calls(server: &MockServer) -> Vec<MockRequest> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/chat/completions")
        .collect()
}

/// 测②（M29 --qa-judge 正常态）：chat mock 生成 "ans"、judge 恒回 "1" →
/// score=1.0、n=查询数、judge_parse_fail=0、judge_model 正确、报告含
/// qa_judge 键；请求形状锁：每查询 gen(max_tokens 256) → judge(8) 串行
/// 交替，gen user 含查询与检索上下文，judge user 含 gold answer 与生成
/// 答案；检索指标不受 QA 链影响。
#[test]
fn qa_judge_scores_normal() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let qa = qa_chat(&server);
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa),
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert!((q.score - 1.0).abs() < 1e-9, "judge 恒 1 → 满分：{q:?}");
        assert_eq!(q.n, ds.cases.len(), "n = 查询数（无 skip）");
        assert_eq!(q.judge_parse_fail, 0);
        assert_eq!(q.judge_model, "mock-judge-model");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"qa_judge\""), "报告含 qa_judge 键");
        // 请求形状：串行循环 → 每查询 gen(256)/judge(8) 交替
        let chats = chat_calls(&server).await;
        assert_eq!(chats.len(), 2 * ds.cases.len(), "每查询生成 + 判分两次");
        for (i, r) in chats.iter().enumerate() {
            let v: serde_json::Value = r.body_json().expect("chat body JSON");
            let system = v["messages"][0]["content"].as_str().unwrap();
            let user = v["messages"][1]["content"].as_str().unwrap();
            if i % 2 == 0 {
                assert_eq!(system, QA_SYSTEM_PROMPT, "生成调用 prompt 锚");
                assert_eq!(
                    v["max_tokens"],
                    serde_json::json!(QA_GEN_MAX_TOKENS),
                    "生成 max_tokens 256"
                );
                assert!(
                    user.contains(&ds.cases[i / 2].query),
                    "生成 user 含查询：{user}"
                );
                assert!(user.contains("mock body"), "生成 user 含检索上下文正文");
            } else {
                assert_eq!(system, JUDGE_SYSTEM_PROMPT, "judge 调用 prompt 锚");
                assert_eq!(
                    v["max_tokens"],
                    serde_json::json!(JUDGE_MAX_TOKENS),
                    "judge max_tokens 8"
                );
                let gold = ds.cases[i / 2].answer.as_deref().unwrap();
                assert!(user.contains(gold), "judge user 含 gold answer：{user}");
                assert!(user.contains("ans"), "judge user 含生成答案：{user}");
            }
        }
        // 检索指标不受 QA 链影响（hits = echo ids → recall@5 = 1.0）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
    });
}

/// 测③（M29 judge 非法输出）：首查询 judge 回 "1"、次查询回 "垃圾" →
/// 非法项按 0 计 + judge_parse_fail=1，score = 0.5（n 仍 = 查询数，
/// 非法不剔分母）。
#[test]
fn qa_judge_parse_fail_counts_zero() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string(), "垃圾".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 2);
        assert_eq!(q.judge_parse_fail, 1, "非法输出计数不静默");
        assert!(
            (q.score - 0.5).abs() < 1e-9,
            "1 分 + 0 分（非法按 0）：{q:?}"
        );
    });
}

/// 测③b（M91 T8e QA 生成空 content 单问重试/跳过）：mock 生成到达序
/// 空→好（问 1 重试成功）、空→空（问 2 重试仍空），judge 恒 "1" →
/// 问 1 重试成功进分母（judge 收到重试后的正文）；问 2 两次全空 →
/// 跳过（无 Err 不炸整评测、n 减一、无该问 judge 调用、usage 不
/// 累计空重试）；每问至多一次重试；两汇总行格式锁；检索打分照常。
#[test]
fn qa_gen_empty_content_retry_and_skip() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        // 生成到达序：问 1 空 → 重试好；问 2 空 → 重试仍空（跳过）
        mount_chat_qa_gen_seq(
            &server,
            vec![
                String::new(),
                "ans".to_string(),
                String::new(),
                String::new(),
            ],
            "1",
        )
        .await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap(); // 两次全空不炸整评测（原 fail-fast 崩点）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 1, "跳过问不进 QA 分母（n 减一）：{q:?}");
        assert_eq!(q.judge_parse_fail, 0);
        assert!((q.score - 1.0).abs() < 1e-9, "进分母问照常判分：{q:?}");
        // 请求形状：gen(空)+gen(ans)+judge | gen(空)+gen(空)——每问
        // 至多一次重试，跳过问无 judge 调用（无第三次重试）
        let chats = chat_calls(&server).await;
        let systems: Vec<String> = chats
            .iter()
            .map(|r| {
                let v: serde_json::Value = r.body_json().expect("chat body JSON");
                v["messages"][0]["content"].as_str().unwrap().to_string()
            })
            .collect();
        assert_eq!(
            systems,
            vec![
                QA_SYSTEM_PROMPT.to_string(),
                QA_SYSTEM_PROMPT.to_string(),
                JUDGE_SYSTEM_PROMPT.to_string(),
                QA_SYSTEM_PROMPT.to_string(),
                QA_SYSTEM_PROMPT.to_string(),
            ],
            "重试一次封顶；跳过问无 judge 调用"
        );
        // judge 收到的是问 1 重试后的正文（空首答不进判分）
        let judge_body: serde_json::Value = chats[2].body_json().expect("judge body JSON");
        assert!(
            judge_body["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains("ans"),
            "judge user 含重试后的生成答案"
        );
        // 检索指标不受 QA 链影响（两问都照常打分；hits = echo ids）
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        // 两汇总行格式锁（重试提示 / 跳过计数）
        assert_eq!(
            qa_gen_retry_note("唯一正文编号"),
            "note: qa-judge gen empty content, retrying once (query \"唯一正文编号\")"
        );
        assert_eq!(
            qa_gen_empty_skip_line(2),
            "qa-judge: 2 queries skipped (empty content after retry)"
        );
    });
}

/// 测④（M29 前置校验）：数据集 queries 无 answer + --qa-judge 开 →
/// 明确报错（文案含 "answer"），评测不跑（零播种零检索）。
#[test]
fn qa_judge_without_answer_errors() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_n(4); // 无 answer（synth 形态同）
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let err = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("answer"), "文案含 answer 字样：{msg}");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "POST", "/api/memories"),
            0,
            "校验失败不得播种"
        );
        assert_eq!(
            count_requests(&reqs, "GET", "/api/search"),
            0,
            "校验失败不得进打分"
        );
    });
}

/// M29 T1 fix（缺 answer 的 QA 跳过语义）：LOCOMO 原始 444 条 qa 无
/// answer（adversarial 类数据本性）——部分缺失时缺 answer 查询跳过
/// QA 链（不进 QA 分母、chat 零调用），检索打分照常（两查询都进
/// recall 分母）；有 answer 查询照常生成/判分。
#[test]
fn qa_judge_partial_no_answer_skips_qa_not_retrieval() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let mut ds = dataset_n(4); // 2 查询
        ds.cases[0].answer = Some("gold-0".to_string());
        // cases[1] 无 answer → QA 链跳过
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap();
        // QA 只跑 cases[0]：n=1、满分、零 parse fail
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 1, "缺 answer 查询不进 QA 分母：{q:?}");
        assert!((q.score - 1.0).abs() < 1e-9);
        assert_eq!(q.judge_parse_fail, 0);
        // 检索打分两查询照常（echo ids → all.n=2、recall@5=1.0）
        assert_eq!(report.subsets.all.n, 2, "检索打分不受 QA skip 影响");
        let r5 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 5)
            .unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        // chat 只发生在有 answer 的查询：1 × (gen + judge)
        assert_eq!(
            chat_calls(&server).await.len(),
            2,
            "缺 answer 查询零 chat 调用"
        );
        // skip 计数行格式（stderr；libtest 捕获不可断，构造函数锁）
        assert_eq!(qa_skip_line(1), "qa-judge: 1 queries skipped (no answer)");
    });
}

/// 零漂移锁（M29）：旗标关（qa=None）→ 报告 JSON 逐字节不含 qa_judge
/// 键（serde skip_serializing_if）。
#[test]
fn qa_judge_flag_off_report_json_has_no_key() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(report.qa_judge.is_none());
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("qa_judge"), "缺省报告零漂移：{json}");
        // M37 per_query 同锁：键在 qa_judge 块内，块不在键不在
        assert!(
            !json.contains("per_query"),
            "per_query 随 qa_judge 缺席：{json}"
        );
    });
}

/// chat 配置解析（控制者裁定：LINGTAI_EVAL_EXTRA_TOML 同源 [llm.chat]）：
/// 缺 env 内容 / 无 chat 段 → 报错文案含 LINGTAI_EVAL_EXTRA_TOML 与
/// [llm.chat] 指引；合法段全键解析且未知节忽略；坏 TOML 报错。
/// 纯函数注入字符串（不写 LINGTAI_EVAL_EXTRA_TOML env——R2 竞态教训）。
#[test]
fn qa_chat_cfg_guidance_and_parse() {
    for bad in ["", "   ", "[search]\nrrf_k = 60\n"] {
        let err = qa_chat_cfg(bad).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("LINGTAI_EVAL_EXTRA_TOML"), "指 env：{msg}");
        assert!(msg.contains("[llm.chat]"), "指配置段：{msg}");
    }
    let cfg = qa_chat_cfg(
        "[llm.chat]\nbase_url = \"http://127.0.0.1:8000/v1\"\nmodel = \"qwen3-32b\"\n\
             api_key = \"sk-x\"\nenable_thinking = false\n\n[search]\nrrf_k = 60\n",
    )
    .unwrap();
    assert_eq!(cfg.base_url, "http://127.0.0.1:8000/v1");
    assert_eq!(cfg.model, "qwen3-32b");
    assert_eq!(cfg.api_key.as_deref(), Some("sk-x"));
    assert_eq!(cfg.enable_thinking, Some(false), "思考模式透传");
    assert!(qa_chat_cfg("[llm.chat\nbroken").is_err(), "坏 TOML 报错");
}

/// answer 前置守卫 + judge 解析三态 + 上下文拼接 + 进度行格式的纯函数锁。
#[test]
fn qa_pure_helpers_locks() {
    // ensure_qa_answers（M29 T1 fix 语义）：有效 answer 为 0 才拒
    //（全缺/全空白）；部分缺失放行（缺 answer 查询走按查询 skip，
    // 见 qa_judge_partial_no_answer_skips_qa_not_retrieval）
    let mut ds = dataset_n(4); // 恒 2 查询
    let err = ensure_qa_answers(&ds).unwrap_err();
    assert!(format!("{err:#}").contains("answer"));
    for c in &mut ds.cases {
        c.answer = Some("a".to_string());
    }
    assert!(ensure_qa_answers(&ds).is_ok());
    ds.cases[0].answer = Some("  ".to_string());
    assert!(
        ensure_qa_answers(&ds).is_ok(),
        "部分空白放行（skip 语义）——另一查询仍有效"
    );
    ds.cases[1].answer = None;
    assert!(
        ensure_qa_answers(&ds).is_err(),
        "空白 + 缺失 = 0 条有效仍拒"
    );
    for c in &mut ds.cases {
        c.answer = None;
    }
    assert!(ensure_qa_answers(&ds).is_err(), "全缺仍拒（synth 形态）");

    // skip 计数行格式（eprintln 走 libtest 捕获，构造函数锁）
    assert_eq!(qa_skip_line(3), "qa-judge: 3 queries skipped (no answer)");

    // 上下文收窄提示行格式（--k max < 5 时；spec §12.25 注记）
    assert_eq!(
        qa_context_narrowed_note(3),
        "note: --k max < 5 → QA context narrowed to 3 hits"
    );

    // parse_judge 三态：严格 "0"/"1"（trim 后），其余按 0 + fail
    assert_eq!(parse_judge("1"), (1.0, true));
    assert_eq!(parse_judge(" 0\n"), (0.0, true));
    assert_eq!(parse_judge("垃圾"), (0.0, false));
    assert_eq!(parse_judge("1."), (0.0, false));
    assert_eq!(parse_judge("maybe correct"), (0.0, false));

    // qa_context：前 QA_CONTEXT_TOP 条 title+body 拼接（title 缺省仅 body）
    let mk = |id: &str, title: Option<&str>, body: &str| MemoryDto {
        id: id.to_string(),
        type_: "episodic".to_string(),
        scope: "team:eng".to_string(),
        title: title.map(str::to_string),
        body: body.to_string(),
        confidence: 0.5,
        status: "active".to_string(),
        tags: vec![],
        sources: vec![],
        modified_at: "2026-11-21T00:00:00Z".to_string(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
    };
    let two = vec![mk("a", Some("T"), "B1"), mk("b", None, "B2")];
    assert_eq!(
        qa_context(&two, false, &[], QA_CONTEXT_TOP),
        "T\nB1\n---\nB2"
    );
    let seven: Vec<_> = (0..7)
        .map(|i| mk("x", None, &format!("body-{i}")))
        .collect();
    let ctx = qa_context(&seven, false, &[], QA_CONTEXT_TOP);
    for i in 0..QA_CONTEXT_TOP {
        assert!(ctx.contains(&format!("body-{i}")), "top-5 内：{ctx}");
    }
    assert!(!ctx.contains("body-5"), "第 6 条不进上下文：{ctx}");
    assert!(!ctx.contains("body-6"), "第 7 条不进上下文：{ctx}");

    // M33/M35 --qa-context-date：每条证据块前缀 [YYYY-MM-DD]（M35 起
    // 日期源 = 事件时间回溯结果，dates 与命中窗口平行——title 条前缀
    // 在整个 title+body 块之前；None = 该条无前缀不猜日期）
    let ds = |a: Option<&str>, b: Option<&str>| [a.map(str::to_string), b.map(str::to_string)];
    assert_eq!(
        qa_context(
            &two,
            true,
            &ds(Some("2026-03-15"), Some("2026-03-16")),
            QA_CONTEXT_TOP
        ),
        "[2026-03-15] T\nB1\n---\n[2026-03-16] B2",
        "逐命中独立日期前缀"
    );
    assert_eq!(
        qa_context(&two, true, &ds(None, Some("2026-03-16")), QA_CONTEXT_TOP),
        "T\nB1\n---\n[2026-03-16] B2",
        "无日期命中不加前缀（不猜日期）"
    );
    // 旗标关：dates 不参与（零漂移）
    assert_eq!(
        qa_context(&two, false, &ds(Some("2026-03-15"), None), QA_CONTEXT_TOP),
        "T\nB1\n---\nB2"
    );

    // M35 汇总行格式（eprintln 走 libtest 捕获，构造函数锁）
    assert_eq!(
        qa_context_date_skip_line(3),
        "qa-context-date: 3 hits without event date"
    );

    // 进度行格式（eprintln 走 libtest 捕获，构造函数锁）
    assert_eq!(qa_progress_line(100, 250), "qa-judge: 100/250 done");
}

// ---- M33 Task 1：--qa-context-date（QA 上下文日期前缀）+ by_subset 分层 ----

/// 测①（R-M33-5：分层随 --qa-judge 恒出、日期仍旗标控）：context_date
/// 关 + --qa-judge 开 → 生成调用捕获的 user prompt 无 `[YYYY-MM-DD]`
/// 日期前缀（hits 明明带 modified_at），而 by_subset **在**（分层是
/// qa_judge 报告面的 additive 键，不挂日期旗标——base/rerank 臂无
/// 日期前缀也拿得到 cat2 分层对照）。零漂移锁 = qa 关时 qa_judge 键
/// 整体不出的 M29 缺省报告断言（不受本测影响）。
#[test]
fn qa_context_date_off_no_prefix_but_by_subset_present() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let mut ds = dataset_with_answers(4);
        // 首查询挂 cat2 子集（分层桶有实料可断；次查询仍无 subset 哨兵）
        ds.cases[0].subset = "cat2".to_string();
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)), // context_date 关（缺省）
        )
        .await
        .unwrap();
        // 生成 user 无日期前缀：hits 的 modified_at（2026-11-21）不出现
        for (i, r) in chat_calls(&server).await.iter().enumerate() {
            if i % 2 == 0 {
                let v: serde_json::Value = r.body_json().expect("chat body JSON");
                let user = v["messages"][1]["content"].as_str().unwrap();
                assert!(!user.contains("2026-11-21"), "旗标关不得有日期：{user}");
                assert!(!user.contains('['), "旗标关上下文无前缀语法：{user}");
            }
        }
        // M35 零漂移锁：旗标关不得发回溯请求（--qa-context-date 独占
        // 回溯通道开关）
        let reqs = server.received_requests().await.unwrap();
        assert!(
            reqs.iter()
                .all(|r| !r.url.path().starts_with("/api/transcripts/")),
            "旗标关零回溯调用"
        );
        // 报告：qa_judge 在且 by_subset 在（R-M33-5：分层随 --qa-judge
        // 恒出）——cat2 桶 1.0/1，无 subset 查询不进桶
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
        let cat2 = by.get("cat2").expect("cat2 桶（旗标关也在）");
        assert!((cat2.score - 1.0).abs() < 1e-9, "cat2 score：{cat2:?}");
        assert_eq!(cat2.n, 1);
        assert!(
            !by.contains_key(SUBSET_DEFAULT),
            "无 subset 查询不进桶：{by:?}"
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"qa_judge\""), "qa_judge 键在：{json}");
        assert!(json.contains("\"by_subset\""), "by_subset 键在：{json}");
    });
}

/// 测②（M33 旗标开；M35 日期源事件时间化）：生成 user 每条命中前缀
/// `[YYYY-MM-DD] `——日期取各命中 `lt:t:` 指针回溯的 transcript `at`
/// 日期面（逐命中独立；modified_at 统一放在不同日期 2026-11-21——
/// 其不出现即证前缀不来自行回写时间）；by_subset 按 subset 分桶累计
/// （cat2 两查询判 1/0 → score 0.5、n 2；cat1 一查询 → 1.0/1）；无
/// subset 查询（外部缺省 = SUBSET_DEFAULT 哨兵）不进桶但进总分母。
#[test]
fn qa_context_date_on_prefixes_and_by_subset() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 4 语料 / 4 查询：cat2 ×2、cat1 ×1、无 subset ×1（全带 answer）
        let ds = Dataset {
            turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
            memories: (0..4)
                .map(|i| MemSeed {
                    type_: "episodic",
                    title: None,
                    body: format!("m33-body-{i:03}：temporal 语料编号 {i:03}。"),
                    tags: vec![],
                })
                .collect(),
            cases: vec![
                CaseSeed {
                    query: "m33 查询 cat2 甲".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![0],
                    answer: Some("g0".to_string()),
                },
                CaseSeed {
                    query: "m33 查询 cat2 乙".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![1],
                    answer: Some("g1".to_string()),
                },
                CaseSeed {
                    query: "m33 查询 cat1".to_string(),
                    subset: "cat1".to_string(),
                    gold: vec![2],
                    answer: Some("g2".to_string()),
                },
                CaseSeed {
                    query: "m33 查询 无subset".to_string(),
                    subset: SUBSET_DEFAULT.to_string(), // 外部缺省哨兵 = 无 subset
                    gold: vec![3],
                    answer: Some("g3".to_string()),
                },
            ],
        };
        // M35：命中带互异 lt:t: 指针 + personal scope（owner 反解可达）；
        // modified_at 统一放 2026-11-21（与事件时间不同——不出现即证
        // 日期源已切换）
        let hash_of = |i: usize| match i {
            0 | 2 => "aaaaaaaaaaaaaaaa",
            1 => "bbbbbbbbbbbbbbbb",
            _ => "cccccccccccccccc",
        };
        let hits: Vec<_> = ds
            .memories
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut v = dto_json(&echo_id(&m.body));
                v["scope"] = serde_json::json!("personal:default");
                v["sources"] = serde_json::json!([format!("lt:t:mac:s-1:{}", hash_of(i))]);
                v["modified_at"] = serde_json::json!("2026-11-21T00:00:00Z");
                v
            })
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        // 回溯 mock：三指针 → 互异 at（事件时间三日期）
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
            "2026-03-15T09:00:00Z",
        )
        .await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
            "2026-03-16T10:30:00Z",
        )
        .await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:cccccccccccccccc",
            "2026-03-17T23:59:59Z",
        )
        .await;
        // judge 按查询序（串行链）：cat2甲=1、cat2乙=0、cat1=1、无subset=1
        mount_chat_qa(
            &server,
            "ans",
            vec![
                "1".to_string(),
                "0".to_string(),
                "1".to_string(),
                "1".to_string(),
            ],
        )
        .await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "external",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat_opts(&server, true, false, false)), // M33 旗标开
        )
        .await
        .unwrap();
        // 总分母含无 subset 查询：(1+0+1+1)/4 = 0.75
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 4);
        assert!((q.score - 0.75).abs() < 1e-9, "总分母含 nosub：{q:?}");
        // by_subset：cat2 0.5/2、cat1 1.0/1；无 SUBSET_DEFAULT 桶
        let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
        assert_eq!(by.len(), 2, "只 cat2/cat1 两桶：{by:?}");
        let cat2 = by.get("cat2").expect("cat2 桶");
        assert!((cat2.score - 0.5).abs() < 1e-9, "cat2 score：{cat2:?}");
        assert_eq!(cat2.n, 2);
        let cat1 = by.get("cat1").expect("cat1 桶");
        assert!((cat1.score - 1.0).abs() < 1e-9, "cat1 score：{cat1:?}");
        assert_eq!(cat1.n, 1);
        assert!(
            !by.contains_key(SUBSET_DEFAULT),
            "无 subset 查询不进桶：{by:?}"
        );
        // 报告 JSON 含 by_subset 键与桶名
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"by_subset\""), "by_subset 键在：{json}");
        assert!(json.contains("\"cat2\""), "桶名进 JSON：{json}");
        // 生成 user：每条命中前缀 [YYYY-MM-DD] + 体文（三事件日期各自
        // 出现）；modified_at 日期（2026-11-21）不出现——日期源是事件时间
        for u in gen_users(&server).await {
            assert!(u.contains("[2026-03-15] mock body"), "前缀+体文：{u}");
            assert!(u.contains("[2026-03-16] mock body"), "逐命中日期：{u}");
            assert!(u.contains("[2026-03-17] mock body"), "逐命中日期：{u}");
            assert!(!u.contains("2026-11-21"), "行回写时间不得进前缀：{u}");
        }
    });
}

// ---- --qa-context-date 日期源事件时间化（回溯三态） ----

/// 回溯三态参数化（批 14 T5 表驱动化：旧三测断言并集逐行迁移）：
/// 回溯成功 → 事件时间前缀 / 无指针 → 不回表不猜日期 / 回溯 missing
/// → 不猜日期不回落。共同铁则：modified_at 日期（2026-11-21 统一放
/// hits）恒不出现——证日期源是事件时间而非行回写时间。
#[test]
fn qa_context_date_backtrack_three_states_table_driven() {
    /// sources 形态：Lt = `lt:t:` 指针（可回溯）；File = 非 transcript
    /// 指针（不可回溯）。
    /// 回溯端点形态：Exact = 200 + exact + at；Missing = 200 +
    /// status=missing；端点形态为 None 且 sources=File → 零回溯请求。
    #[derive(Clone, Copy)]
    enum Sources {
        Lt,
        File,
    }
    #[derive(Clone, Copy)]
    enum Endpoint {
        Exact,
        Missing,
    }
    struct Row {
        label: &'static str,
        sources: Sources,
        endpoint: Option<Endpoint>,
        /// 生成 user 应含的事件时间前缀+体文（回溯成功行）
        expect_event_prefix: Option<&'static str>,
        /// 无前缀语法断言（`[` 不出现——不猜日期）
        expect_no_prefix_syntax: bool,
        /// 回溯端点零请求断言（无指针行：不回表）
        expect_zero_backtrack_requests: bool,
    }
    let cases = [
        // 测①（回溯成功 → 事件时间）：两层时间错位的修正面
        Row {
            label: "回溯成功→事件时间",
            sources: Sources::Lt,
            endpoint: Some(Endpoint::Exact),
            expect_event_prefix: Some("[2026-03-15] mock body"),
            expect_no_prefix_syntax: false,
            expect_zero_backtrack_requests: false,
        },
        // 测②（无指针 → 无前缀）：不回表（零请求）、不猜日期、不回落
        Row {
            label: "无指针→无前缀",
            sources: Sources::File,
            endpoint: None,
            expect_event_prefix: None,
            expect_no_prefix_syntax: true,
            expect_zero_backtrack_requests: true,
        },
        // 测③（回溯 missing → 无前缀）：会话无行（200 + missing）
        Row {
            label: "回溯missing→无前缀",
            sources: Sources::Lt,
            endpoint: Some(Endpoint::Missing),
            expect_event_prefix: None,
            expect_no_prefix_syntax: true,
            expect_zero_backtrack_requests: false,
        },
    ];
    const PTR: &str = "lt:t:mac:s-1:aaaaaaaaaaaaaaaa";
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for case in &cases {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| {
                    let mut v = dto_json(&echo_id(&m.body));
                    // 无指针行不加 scope（旧行为原样：owner 反解面仅
                    // 指针行需要）；指针行 personal scope（owner 反解可达）
                    if matches!(case.sources, Sources::Lt) {
                        v["scope"] = serde_json::json!("personal:default");
                    }
                    v["sources"] = serde_json::json!([match case.sources {
                        Sources::Lt => PTR,
                        Sources::File => "lt:file:x.md",
                    }]);
                    v
                })
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            match case.endpoint {
                Some(Endpoint::Exact) => {
                    mount_transcript_at_for(&server, PTR, "2026-03-15T09:00:00Z").await;
                }
                Some(Endpoint::Missing) => {
                    // 回溯端点恒回 200 + status=missing（内容键缺席）
                    Mock::given(method("GET"))
                        .and(path_regex(r"^/api/transcripts/"))
                        .respond_with(
                            ResponseTemplate::new(200)
                                .set_body_json(serde_json::json!({"status": "missing"})),
                        )
                        .mount(&server)
                        .await;
                }
                None => {}
            }
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            eval_body(
                &mock_backend(&server),
                &ds,
                "external",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, true, false, false)),
            )
            .await
            .unwrap();
            let users = gen_users(&server).await;
            if case.expect_event_prefix.is_some() {
                assert!(!users.is_empty(), "{}：QA 链应有生成调用", case.label);
            }
            for u in &users {
                if let Some(prefix) = case.expect_event_prefix {
                    assert!(u.contains(prefix), "{}：事件时间前缀：{u}", case.label);
                }
                if case.expect_no_prefix_syntax {
                    assert!(!u.contains('['), "{}：不加前缀：{u}", case.label);
                }
                assert!(
                    !u.contains("2026-11-21"),
                    "{}：modified_at 日期不得出现：{u}",
                    case.label
                );
            }
            if case.expect_zero_backtrack_requests {
                let reqs = server.received_requests().await.unwrap();
                assert!(
                    reqs.iter()
                        .all(|r| !r.url.path().starts_with("/api/transcripts/")),
                    "{}：不得发回溯请求（owner 反解失败同款零请求）",
                    case.label
                );
            }
        }
    });
}

// ---- M36 Task 2：--qa-bootstrap-context（A3-1 消费层分层模拟） ----

/// M36 测试 dto：id + type + body 可指定（上下文顺序 / type 过滤面的
/// 断言锚——[`dto_json`] 的 body 恒 "mock body" 不可区分）。
fn dto_typed(id: &str, type_: &str, body: &str) -> serde_json::Value {
    let mut v = dto_json(id);
    v["type"] = serde_json::json!(type_);
    v["body"] = serde_json::json!(body);
    v
}

/// [`dto_typed`] 的 Rust 形态（合并语义纯函数测试直接喂 MemoryDto）。
fn dto_of(id: &str, body: &str) -> MemoryDto {
    serde_json::from_value(dto_typed(id, "episodic", body)).unwrap()
}

/// M36 组合路径测试 dto：[`dto_typed`] + personal scope + `lt:t:` 指针
///（--qa-context-date 回溯可达——事件日期前缀的断言锚）。
fn dto_with_pointer(id: &str, type_: &str, body: &str, ptr: &str) -> serde_json::Value {
    let mut v = dto_typed(id, type_, body);
    v["scope"] = serde_json::json!("personal:default");
    v["sources"] = serde_json::json!([ptr]);
    v
}

/// M36 /api/search 的 type 分派 mock（`with_priority(1)` 盖过
/// [`mount_eval_surface`] 的通用 search mock——wiremock 同优先级先挂
/// 者胜）：`type=user` → user 命中集、`type=semantic` → semantic 命中
/// 集、无 type 参数 → main 命中集（主路）。
async fn mount_search_by_type(
    server: &MockServer,
    main: Vec<serde_json::Value>,
    user: Vec<serde_json::Value>,
    semantic: Vec<serde_json::Value>,
) {
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .respond_with(move |req: &MockRequest| {
            let q = req.url.query().unwrap_or_default();
            let hits = if q.contains("type=user") {
                &user
            } else if q.contains("type=semantic") {
                &semantic
            } else {
                &main
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({ "hits": hits }))
        })
        // priority 1 盖过 mount_eval_surface 的通用 search mock
        //（wiremock 同优先级先挂者胜，with_priority 挂在 Mock 上）
        .with_priority(1)
        .mount(server)
        .await;
}

/// /api/search 请求里指定 type 参数的计数（type 过滤调用面的形状锁）。
fn count_search_with_type(reqs: &[MockRequest], type_: &str) -> usize {
    reqs.iter()
        .filter(|r| {
            r.method.as_str() == "GET"
                && r.url.path() == "/api/search"
                && r.url
                    .query()
                    .unwrap_or_default()
                    .contains(&format!("type={type_}"))
        })
        .count()
}

/// 测①（M36 旗标开）：每 QA 查询主检索后追加两路 type 过滤检索
/// （type=user / type=semantic 各一次、limit=3——wire 形状锁）；前置
/// 命中按 id 去重（user 路位次保留，semantic 路与主路的重叠 id 删）
/// 后**前置于**主路命中进 QA 上下文（顺序锁：user 路 → semantic 路 →
/// 主路）；检索打分不受前置路影响（ranked = 主路序——merged 序若
/// 泄漏进打分，MRR 从 2/3 掉到 0.35，可判别）；报告
/// qa_judge.bootstrap_context = true。
#[test]
fn qa_bootstrap_context_on_prepends_and_dedups() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 4 语料（echo ids E0..E3）/ 2 查询（gold [0,1] / [2]，全带
        // answer → 都进 QA 链）
        let ds = dataset_with_answers(4);
        let (e0, e1, e2) = (
            echo_id(&ds.memories[0].body),
            echo_id(&ds.memories[1].body),
            echo_id(&ds.memories[2].body),
        );
        // 主路：E0/E1/E2（body 可区分——只有 ids 进打分，进上下文的
        // 是 dto body）；user 路：boot-user-A + E0（与主路重叠）；
        // semantic 路：boot-sem-C + E0（再重叠——路间去重面）。
        // 合并窗 = [boot-user-A, E0(user 路 body), boot-sem-C, E1, E2]
        let main = vec![
            dto_typed(&e0, "episodic", "main-body-0"),
            dto_typed(&e1, "episodic", "main-body-1"),
            dto_typed(&e2, "episodic", "main-body-2"),
        ];
        let user = vec![
            dto_typed("boot-user-A", "user", "user 高层画像 A"),
            dto_typed(&e0, "user", "E0 用户层复述"),
        ];
        let semantic = vec![
            dto_typed("boot-sem-C", "semantic", "semantic 机制结论 C"),
            dto_typed(&e0, "semantic", "E0 语义层复述"),
        ];
        let server = MockServer::start().await;
        mount_eval_surface(&server, main.clone(), 0).await;
        mount_search_by_type(&server, main, user, semantic).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat_opts(&server, false, true, false)), // M36 旗标开
        )
        .await
        .unwrap();
        // 请求形状：两查询各发 user / semantic 路一次（limit=3）；
        // 无 type 的主路检索 = 查询 2 + scope 探针 1
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(count_search_with_type(&reqs, "user"), 2, "user 路/查询一次");
        assert_eq!(
            count_search_with_type(&reqs, "semantic"),
            2,
            "semantic 路/查询一次"
        );
        for r in reqs.iter().filter(|r| {
            r.method.as_str() == "GET"
                && r.url.path() == "/api/search"
                && r.url.query().unwrap_or_default().contains("type=")
        }) {
            assert!(
                r.url.query().unwrap_or_default().contains("limit=3"),
                "前置路 top-3：{:?}",
                r.url.query()
            );
        }
        assert_eq!(
            reqs.iter()
                .filter(|r| {
                    r.method.as_str() == "GET"
                        && r.url.path() == "/api/search"
                        && !r.url.query().unwrap_or_default().contains("type=")
                })
                .count(),
            ds.cases.len() + 1,
            "主路检索照常 = 查询数 + scope 探针"
        );
        // 上下文顺序 + 去重：user 路 → E0（user 路 body——重叠 id 保
        // 前置位）→ semantic 路 → 主路剩余（E0 主路位删除 →
        // main-body-0 不出现；路间重复 → 语义层复述不出现）
        let users = gen_users(&server).await;
        assert_eq!(users.len(), ds.cases.len(), "每 QA 查询一次生成调用");
        for u in &users {
            let pos = |needle: &str| {
                u.find(needle)
                    .unwrap_or_else(|| panic!("{needle} 不在：{u}"))
            };
            assert!(
                pos("user 高层画像 A") < pos("E0 用户层复述"),
                "user 路在前：{u}"
            );
            assert!(
                pos("E0 用户层复述") < pos("semantic 机制结论 C"),
                "semantic 路次之：{u}"
            );
            assert!(
                pos("semantic 机制结论 C") < pos("main-body-1"),
                "主路剩余垫后：{u}"
            );
            assert_eq!(
                u.matches("E0 用户层复述").count(),
                1,
                "重叠 id 只保前置位一份：{u}"
            );
            assert!(!u.contains("main-body-0"), "主路重叠位删除：{u}");
            assert!(!u.contains("E0 语义层复述"), "路间重复去重：{u}");
        }
        // 检索打分不受影响：ranked = 主路 [E0,E1,E2]——q1 首位 gold
        // （MRR 1.0）、q2 gold 第 3 位（1/3）→ all MRR = 2/3；若合并窗
        // 泄漏进 ranked，首 gold 位移（0.5 / 0.2 → 均值 0.35）即露馅
        let all = &report.subsets.all;
        assert!(
            (all.mrr - 2.0 / 3.0).abs() < 1e-9,
            "主路序打分：{}",
            all.mrr
        );
        let r5 = all.recall_by_k.iter().find(|r| r.k == 5).unwrap();
        assert!((r5.recall - 1.0).abs() < 1e-9, "recall 照常：{}", r5.recall);
        // 报告键：qa_judge.bootstrap_context = true（additive，旗标开才出）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.bootstrap_context, Some(true));
        assert_eq!(q.n, ds.cases.len(), "QA 分母照常");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"bootstrap_context\""), "键进 JSON：{json}");
    });
}

/// 测②（M36 旗标关 = 零漂移）：--qa-judge 开而 bootstrap 关 → 零
/// type 过滤检索调用（/api/search 无一带 type 参数）、报告无
/// bootstrap_context 键（additive 键只在旗标开出现）。
#[test]
fn qa_bootstrap_context_off_zero_new_calls_or_keys() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)), // bootstrap 关（缺省）
        )
        .await
        .unwrap();
        let reqs = server.received_requests().await.unwrap();
        assert!(
            count_search_with_type(&reqs, "user") == 0
                && count_search_with_type(&reqs, "semantic") == 0,
            "旗标关零 type 过滤调用"
        );
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert!(q.bootstrap_context.is_none(), "旗标关无 additive 键");
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("bootstrap_context"), "报告零新键：{json}");
    });
}

/// 测①′（M36 T2 fix Low-1：组合路径）：--qa-bootstrap-context 与
/// --qa-context-date 同开——日期回溯窗吃**合并后**窗口：前置路命中
///（带 `lt:t:` 指针）也拿事件日期前缀（回溯窗若退回主路窗口，前置
/// 路命中不在主路 → 前缀整体消失——本测即红，防接线回退）；主路
/// 命中（无指针）无前缀；两路 type 过滤调用在组合下照发。
#[test]
fn qa_bootstrap_context_combined_with_context_date() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询全带 answer
        // 主路：echo-id 命中、无指针 → 无日期前缀（前缀只可能来自前置路）
        let main: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        // 前置路：互异指针（personal scope 可回溯）+ 互异事件日期
        let user = vec![dto_with_pointer(
            "boot-user-A",
            "user",
            "user 高层画像 A",
            "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
        )];
        let semantic = vec![dto_with_pointer(
            "boot-sem-C",
            "semantic",
            "semantic 机制结论 C",
            "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
        )];
        let server = MockServer::start().await;
        mount_eval_surface(&server, main.clone(), 0).await;
        mount_search_by_type(&server, main, user, semantic).await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
            "2026-03-15T09:00:00Z",
        )
        .await;
        mount_transcript_at_for(
            &server,
            "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
            "2026-03-16T10:30:00Z",
        )
        .await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat_opts(&server, true, true, false)), // 两旗标同开
        )
        .await
        .unwrap();
        // 组合不挤掉 bootstrap 面：两路 type 过滤调用照发（每查询一次）
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_search_with_type(&reqs, "user"),
            ds.cases.len(),
            "user 路在组合下照发"
        );
        assert_eq!(
            count_search_with_type(&reqs, "semantic"),
            ds.cases.len(),
            "semantic 路在组合下照发"
        );
        // 合并窗口上的日期前缀：前置路命中带 [事件日期] 前缀（日期窗
        // 吃合并窗口的直接证据）；主路命中（无指针）无前缀、不回落
        // modified_at
        let users = gen_users(&server).await;
        assert_eq!(users.len(), ds.cases.len(), "每 QA 查询一次生成调用");
        for u in &users {
            assert!(
                u.contains("[2026-03-15] user 高层画像 A"),
                "user 路命中的日期前缀：{u}"
            );
            assert!(
                u.contains("[2026-03-16] semantic 机制结论 C"),
                "semantic 路命中的日期前缀：{u}"
            );
            assert!(
                u.find("user 高层画像 A") < u.find("mock body"),
                "前置路命中在主路命中前：{u}"
            );
            assert!(!u.contains("] mock body"), "无指针主路不加前缀：{u}");
            assert!(!u.contains("2026-11-21"), "不回落 modified_at：{u}");
        }
        // 报告两读数面共存：bootstrap_context 键在场（context_date 无
        // 独立报告键——by_subset 恒出不受两旗标控）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.bootstrap_context, Some(true));
    });
}

/// 测③（M36 合并语义纯函数锁）：前置路内部去重保先到（user 位次在
/// semantic 前——同 id 异 body 时保 user 路的那份）；主路重叠 id 删除
/// （前置位优先）；无重叠时前置于主路原样衔接。
#[test]
fn merge_bootstrap_hits_dedup_and_prepend() {
    let a = dto_of("a", "A");
    let b_user = dto_of("b", "B-user");
    let b_sem = dto_of("b", "B-sem");
    let c = dto_of("c", "C");
    let b_main = dto_of("b", "B-main");
    let d = dto_of("d", "D");
    let merged = merge_bootstrap_hits(
        &[a.clone(), b_user.clone(), b_sem, c.clone()],
        &[b_main, d.clone()],
    );
    let ids: Vec<&str> = merged.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "b", "c", "d"], "去重 + 前置 + 主路衔接");
    assert_eq!(merged[1].body, "B-user", "重叠 id 保留先到（user 路位次）");
    // 空前置路 = 主路原样（旗标开的空命中退化面）
    let only_main = merge_bootstrap_hits(&[], &[a, c]);
    assert_eq!(only_main.len(), 2);
}

// ---- M37 Task 2：qa_judge.per_query 逐查询分数（R-M37-3；M38 改 opt-in） ----

/// 测①（M37 R-M37-3；M38 起改双开形态）：--qa-judge --qa-per-query
/// 双开 → 报告含 per_query 数组——长度 = n（进 QA 链查询数）；HTTP
/// 400 skip 的 idx 缺席（idx = dataset.queries 下标，事后 join 按它
/// 对齐源 dataset 行）；parse fail 条目 score=0.0（与总分「非法输出
/// 按 0 计不剔分母」同口径）；subset 值与 by_subset 键一致（无
/// subset = SUBSET_DEFAULT 哨兵原样记录——by_subset 桶不收，本数组
/// 照记，分母与总分 n 同口径）；JSON 字段形状 idx/subset/score。
/// 旗标关 = 无键由 qa_judge_flag_off_report_json_has_no_key 锁；
/// 仅 --qa-judge（per_query 缺省关）无键由
/// qa_per_query_opt_in_off_report_json_has_no_key 锁（M38）。
#[test]
fn qa_per_query_scores_in_report() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        // 4 查询：idx0 cat2 判 1；idx1 cat2 检索 400 → skip（下标缺席）；
        // idx2 cat1 judge 回 "垃圾" → parse fail 按 0 计；idx3 无 subset
        // （哨兵）判 0
        let ds = Dataset {
            turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
            memories: (0..4)
                .map(|i| MemSeed {
                    type_: "episodic",
                    title: None,
                    body: format!("m37-body-{i:03}：per-query 分数语料编号 {i:03}。"),
                    tags: vec![],
                })
                .collect(),
            cases: vec![
                CaseSeed {
                    query: "m37 查询 cat2 甲".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![0],
                    answer: Some("g0".to_string()),
                },
                CaseSeed {
                    query: "m37 查询 cat2 乙 10:30".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![1],
                    answer: Some("g1".to_string()),
                },
                CaseSeed {
                    query: "m37 查询 cat1".to_string(),
                    subset: "cat1".to_string(),
                    gold: vec![2],
                    answer: Some("g2".to_string()),
                },
                CaseSeed {
                    query: "m37 查询 无subset".to_string(),
                    subset: SUBSET_DEFAULT.to_string(), // 无 subset 哨兵
                    gold: vec![3],
                    answer: Some("g3".to_string()),
                },
            ],
        };
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        // idx1 检索 400（查询语法类 skip 面）：query_param 精确匹配 +
        // with_priority(1) 盖过 mount_eval_surface 的通用 search mock
        //（mount_search_by_type 同款手法）
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .and(query_param("q", &ds.cases[1].query))
            .respond_with(ResponseTemplate::new(400).set_body_string("query syntax"))
            .with_priority(1)
            .mount(&server)
            .await;
        // judge 按进链序（串行链）：idx0=1、idx2=垃圾（parse fail）、
        // idx3=0
        mount_chat_qa(
            &server,
            "ans",
            vec!["1".to_string(), "垃圾".to_string(), "0".to_string()],
        )
        .await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "external",
            &[5],
            "bm25",
            0,
            None,
            0,
            // M38 双开形态：--qa-judge --qa-per-query（per_query 旋钮开）
            None,
            Some(&qa_chat_opts(&server, false, false, true)),
        )
        .await
        .unwrap();
        // 进链 3 查询（400-skip 不进分母）
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 3);
        // 长度 = n；idx 序 = 进链序（dataset 行序），400-skip 的 1 缺席
        let pq = q.per_query.as_ref().expect("双开 → per_query 在场");
        assert_eq!(pq.len(), q.n, "per_query 长度 = 进链查询数：{pq:?}");
        let idxs: Vec<usize> = pq.iter().map(|e| e.idx).collect();
        assert_eq!(idxs, vec![0, 2, 3], "400-skip 的 idx 缺席：{pq:?}");
        assert_eq!(report.dataset.skipped_queries, 1);
        // 数值与 subset：idx0 判 1 / idx2 parse fail 按 0 / idx3 判 0
        assert_eq!(pq[0].subset, "cat2");
        assert!((pq[0].score - 1.0).abs() < 1e-9, "idx0 满分：{pq:?}");
        assert_eq!(pq[1].subset, "cat1");
        assert_eq!(pq[1].score, 0.0, "parse fail 条目 score=0.0：{pq:?}");
        assert_eq!(q.judge_parse_fail, 1);
        assert_eq!(
            pq[2].subset, SUBSET_DEFAULT,
            "无 subset 哨兵原样记录：{pq:?}"
        );
        assert_eq!(pq[2].score, 0.0);
        // subset 值与 by_subset 键一致（哨兵不进桶但有实键必有桶）
        let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
        for e in pq {
            if e.subset != SUBSET_DEFAULT {
                assert!(by.contains_key(&e.subset), "{} 应有桶：{by:?}", e.subset);
            }
        }
        assert!(!by.contains_key(SUBSET_DEFAULT), "哨兵不进桶：{by:?}");
        // JSON 形状：per_query 数组，元素恰 idx/subset/score 三字段
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"per_query\""), "per_query 键在：{json}");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let arr = v["qa_judge"]["per_query"].as_array().expect("数组形态");
        assert_eq!(arr.len(), 3);
        for e in arr {
            let mut keys: Vec<&str> = e
                .as_object()
                .expect("对象元素")
                .keys()
                .map(|k| k.as_str())
                .collect();
            keys.sort_unstable();
            assert_eq!(keys, vec!["idx", "score", "subset"], "字段形状：{e}");
            assert!(e["idx"].is_u64(), "idx 数值型：{e}");
            assert!(e["subset"].is_string(), "subset 字符串：{e}");
            assert!(e["score"].is_number(), "score 数值型：{e}");
        }
    });
}

/// 测②（M38 opt-in 锁）：仅 --qa-judge（--qa-per-query 缺省关）→
/// 报告含 qa_judge 块但 **无 per_query 键**（收集链恒收集，构造门置
/// None + skip_serializing_if——体积面收窄的目的态，报告回到 M37 前
/// 形态）；其余 qa_judge 读数（score/n/by_subset）不受影响。
#[test]
fn qa_per_query_opt_in_off_report_json_has_no_key() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)), // 仅 --qa-judge（per_query 旋钮缺省关）
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert!(
            q.per_query.is_none(),
            "仅 --qa-judge → per_query None：{q:?}"
        );
        assert_eq!(q.n, ds.cases.len(), "其余 QA 读数不受影响");
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"qa_judge\""), "qa_judge 块在：{json}");
        assert!(
            !json.contains("\"per_query\""),
            "仅 --qa-judge 无 per_query 键：{json}"
        );
    });
}

/// 测③（M38 R-M38-2 旗标依赖锁）：仅 --qa-per-query（无 --qa-judge）
/// → execute 明确报错（per_query 语义依赖 QA 链——错误文案带旗标与
/// 原因指引，与 --embedding-* 成对校验同族）；execute 顶层校验早
/// 失败——不解析数据集、不起 serve、不读 env。
#[test]
fn qa_per_query_without_qa_judge_errors() {
    let err = execute(EvalArgs {
        suite: "synth-zh-100".to_string(),
        dataset_file: None,
        dataset_format: EvalDatasetFormat::Auto,
        k: vec![5, 20],
        embedding_url: None,
        embedding_model: None,
        json: false,
        seed: 42,
        adopt: 0,
        data_dir: None,
        warmup_secs: 0,
        pg_dsn: None,    // --pg-dsn 未给（sqlite 形态）
        qa_judge: false, // --qa-judge 关
        qa_context_date: false,
        qa_bootstrap_context: false,
        qa_per_query: true,             // 仅 --qa-per-query
        qa_context_top: None,           // --qa-context-top 未给
        qa_transcript_ctx_budget: None, // --qa-transcript-ctx-budget 未给
        sow: SowMode::Memory,
    })
    .unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("--qa-per-query 需要 --qa-judge"),
        "旗标依赖文案：{msg}"
    );
    assert!(
        msg.contains("per_query 是 QA 链逐查询分数"),
        "带原因指引：{msg}"
    );
}

// ---- M58 Task 3：--dataset-format 接线（装载分支 / 报告 additive 三键 / answerer 计量） ----

/// LOCOMO 官方数组形态最小样本（eval_datasets 测试同款口径缩样：
/// 1 会话 2 轮含 1 空白轮 → 1 memory；2 QA 分属 category 1/2 →
/// subset multi-hop / cat2；evidence 引用 D1:1；answer 透传）。
const M58_LOCOMO_MINI: &str = r#"[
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

/// 断言 2：--dataset-format locomo 小样本 → 报告 dataset.format ==
/// "locomo" + 查询数 / gold 断言（沿 Task 2 测试同款小样本口径）。
/// e2e：装载 → 临时 serve 播种打分全流程 → 溯源键落地。
#[test]
fn locomo_dataset_reports_format_key_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let p = fixture(&dir, "locomo.json", M58_LOCOMO_MINI);
    let (dataset, fmt) = load_external_dataset(&p, EvalDatasetFormat::Locomo).unwrap();
    assert_eq!(fmt, "locomo");
    assert_eq!(
        dataset
            .cases
            .iter()
            .map(|c| c.gold.clone())
            .collect::<Vec<_>>(),
        vec![vec![0], vec![0]]
    );
    let rt = tokio::runtime::Runtime::new().unwrap();
    let report = rt
        .block_on(run_eval_with_bin(
            &cli_exe(),
            &dataset,
            &ReportOrigin::External {
                path: p.display().to_string(),
                format: Some(fmt.clone()),
            },
            &[5],
            None,
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false, // M91 T8：通道旗标（memory 臂不消费）
        ))
        .unwrap();
    assert_eq!(report.dataset.format.as_deref(), Some("locomo"));
    assert_eq!(report.dataset.memories, 1, "空白轮剔除后 1 条语料");
    assert_eq!(report.dataset.queries, 2);
    assert_eq!(
        report.dataset.subsets,
        vec!["multi-hop".to_string(), "cat2".to_string()],
        "category 1/2 → subset 名（首见序）"
    );
    let json = serde_json::to_string(&report).unwrap();
    assert!(
        json.contains("\"format\":\"locomo\""),
        "dataset.format 键在场：{json}"
    );
}

/// 断言 4（dataset-file 半）：lingtai 文件 → format == "lingtai"。
/// suite 半（键不出现）由 m58_report_additive_keys_absent_without_flags 锁。
#[test]
fn lingtai_dataset_reports_format_key_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let p = fixture(&dir, "bench-fixture.json", BENCH_DATASET_FIXTURE);
    let dataset = parse_dataset_file(&p).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let report = rt
        .block_on(run_eval_with_bin(
            &cli_exe(),
            &dataset,
            &ReportOrigin::External {
                path: p.display().to_string(),
                format: Some("lingtai".to_string()),
            },
            &[3],
            None,
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false, // M91 T8：通道旗标（memory 臂不消费）
        ))
        .unwrap();
    assert_eq!(report.dataset.format.as_deref(), Some("lingtai"));
    let json = serde_json::to_string(&report).unwrap();
    assert!(
        json.contains("\"format\":\"lingtai\""),
        "dataset.format 键在场：{json}"
    );
}

/// 断言 4（suite 半）+ 断言 5（无 QA 半）：无 --dataset-file（synth
/// 路径）且无 QA 旗标 → 报告 JSON 无 format / qa_judge / token_usage /
/// judge_form 键——缺省报告逐字节不变（skip_serializing_if 铁则，
/// qa_judge_flag_off_report_json_has_no_key 锁的 M58 延续面）。
#[test]
fn m58_report_additive_keys_absent_without_flags() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4);
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(report.dataset.format.is_none(), "suite 路径无格式语义");
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("\"format\""), "format 键不出现：{json}");
        assert!(!json.contains("qa_judge"), "qa_judge 键不出现：{json}");
        assert!(
            !json.contains("token_usage"),
            "token_usage 键不出现：{json}"
        );
        assert!(!json.contains("judge_form"), "judge_form 键不出现：{json}");
    });
}

/// QA 计量 mock（M58）：mount_chat_qa 的 usage 携带形态——生成与 judge
/// 响应各带固定 usage；judge 响应带 usage 但判分调用沿 complete 不读
/// （反证「judge 不计量」：若误计会污染累计值）。
async fn mount_chat_qa_with_usage(
    server: &MockServer,
    gen_out: &str,
    judge_out: &str,
    gen_usage: (u64, u64),
    judge_usage: (u64, u64),
) {
    let gen_out = gen_out.to_string();
    let judge_out = judge_out.to_string();
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(move |req: &MockRequest| {
            let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("");
            let (out, usage) = if system == QA_SYSTEM_PROMPT {
                (gen_out.clone(), gen_usage)
            } else if system == JUDGE_SYSTEM_PROMPT {
                (judge_out.clone(), judge_usage)
            } else {
                return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
            };
            let (pt, ct) = usage;
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"role": "assistant", "content": out}}],
                "usage": {"prompt_tokens": pt, "completion_tokens": ct}
            }))
        })
        .mount(server)
        .await;
}

/// 断言 5（--qa-judge 半）+ 断言 6：--qa-judge → token_usage 在场且与
/// mock 记的 usage 累计一致（2 查询 × 生成 usage (11,4) = (22,8)；judge
/// 响应虽带 (2,1) 但判分不计量——若误计会得 (26,10)）；judge_form 恒
/// "strict_0_1"。
#[test]
fn qa_judge_token_usage_accumulates_and_judge_form_constant() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        mount_chat_qa_with_usage(&server, "ans", "1", (11, 4), (2, 1)).await;
        let report = eval_body(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 2, "两查询都进 QA 链");
        assert_eq!(
            q.token_usage.as_ref(),
            Some(&TokenUsage {
                prompt_tokens: 22,
                completion_tokens: 8
            }),
            "生成 usage 逐题累计（2 × (11,4)）；judge 的 (2,1) 不计：{q:?}"
        );
        assert_eq!(q.judge_form, Some("strict_0_1"));
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"token_usage\""), "token_usage 键在：{json}");
        // M91 T8：memory 臂报告零新键（pipeline 溯源块缺席——零漂移）
        assert!(
            !json.contains("\"pipeline\""),
            "memory 臂无 pipeline 键：{json}"
        );
        assert!(
            json.contains("\"judge_form\":\"strict_0_1\""),
            "judge_form 键恒 strict_0_1：{json}"
        );
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let tu = &v["qa_judge"]["token_usage"];
        assert_eq!(tu["prompt_tokens"], serde_json::json!(22));
        assert_eq!(tu["completion_tokens"], serde_json::json!(8));
    });
}

// ---- M91 T7：管线化播种（--sow pipeline；段↔轮 gold + 三臂 EXTRA_TOML） ----

/// brief Step 1（段↔轮覆盖与 gold 判定纯逻辑）：covers 映射段 → 覆盖的
/// 语料轮下标集；gold 判定 = covers[seg] ∩ case.gold 非空（生产消费面
/// 同逻辑见 [`pipeline_gold_segments`]）。
#[test]
fn pipeline_covers_map_and_segment_gold() {
    // 三轮语料切段为两段（窗口参数在测试里用小值——segment_session 常量不可注入时
    // 由 PipelineSeed 构造方暴露 covers 计算辅助：flush 段时记录窗口内下标）
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    let hit = |seg: &str, gold: &[usize]| {
        ps.covers
            .get(seg)
            .map(|c| c.iter().any(|g| gold.contains(g)))
            .unwrap_or(false)
    };
    assert!(hit("k-w001", &[1])); // gold 轮 1 被段 1 覆盖
    assert!(!hit("k-w002", &[1]));
}

/// M91 T7 纯函数面锁：`parse_eval_ts` 四态 + 垃圾串；`turn_session_key`
/// 的 convert id 契约/非契约两态；encode 收敛与通道命中两汇总行；
/// `qa_context_transcripts` 窗口截取；`pipeline_gold_segments` 相交。
#[test]
fn pipeline_pure_helpers_locks() {
    // parse_eval_ts 四态：RFC3339 带 offset / 无时区日期时间 / date-only
    let with_tz = parse_eval_ts("2026-06-01T08:00:00+08:00").unwrap();
    assert_eq!(with_tz.to_rfc3339(), "2026-06-01T00:00:00+00:00");
    let naive = parse_eval_ts("2024-04-20T00:12:00").unwrap();
    assert_eq!(naive.to_rfc3339(), "2024-04-20T00:12:00+00:00");
    let with_frac = parse_eval_ts("2023-09-21T00:00:00.000123").unwrap();
    assert_eq!(with_frac.to_rfc3339(), "2023-09-21T00:00:00.000123+00:00");
    let date_only = parse_eval_ts("2024-01-02").unwrap();
    assert_eq!(date_only.to_rfc3339(), "2024-01-02T00:00:00+00:00");
    assert!(parse_eval_ts("not-a-timestamp").is_none());
    assert!(parse_eval_ts("").is_none());
    // LME 斜杠形态（T8e 第四态，d-prod 跑数实测形态）：括号星期
    //（缩写/全称/小写——内容不校验）、无星期段、单数字月日、裸星期
    // 词、无时刻 date-only 同口径、括号未闭合 fail-closed
    let lme = parse_eval_ts("2023/04/10 (Mon) 17:50").unwrap();
    assert_eq!(lme.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_full_wd = parse_eval_ts("2023/04/10 (monday) 17:50").unwrap();
    assert_eq!(lme_full_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_no_wd = parse_eval_ts("2023/04/10 17:50").unwrap();
    assert_eq!(lme_no_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_1dig = parse_eval_ts("2023/4/2 (Tue) 9:05").unwrap();
    assert_eq!(lme_1dig.to_rfc3339(), "2023-04-02T09:05:00+00:00");
    let lme_bare_wd = parse_eval_ts("2023/04/10 monday 17:50").unwrap();
    assert_eq!(lme_bare_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
    let lme_date = parse_eval_ts("2023/04/10").unwrap();
    assert_eq!(lme_date.to_rfc3339(), "2023-04-10T00:00:00+00:00");
    assert!(
        parse_eval_ts("2023/04/10 (Mon 17:50").is_none(),
        "括号未闭合不匹配"
    );
    assert!(
        parse_eval_ts("2023/04/10 foo 17:50").is_none(),
        "裸星期词位是非星期词不匹配（fail-closed）"
    );
    // 播种轮 at 直通：实测形态切段归一 RFC3339（d-prod 崩点的
    // 端到端最小面——pipeline_turn_ts 不再报「不可解析」）
    let (_, raw_lme) = pipeline_turn_ts(0, Some("2023/04/10 (Mon) 17:50")).unwrap();
    assert_eq!(raw_lme, "2023-04-10T17:50:00+00:00");
    // turn_session_key：convert id 契约剥两段后缀；非契约兜底 "eval"
    assert_eq!(turn_session_key("conv-42-s1-t1"), "conv-42");
    assert_eq!(turn_session_key("conv-42-s10-t12"), "conv-42");
    assert_eq!(turn_session_key("q_1-s3-t1"), "q_1");
    assert_eq!(turn_session_key("m1"), "eval");
    assert_eq!(turn_session_key("m28-body-003"), "eval");
    assert_eq!(
        turn_session_key("got-t2"),
        "eval",
        "只有 -t 无 -s 两段不齐 → 兜底"
    );
    // 合成基点 + 递增分钟（缺 at 的确定性时序——20 条窗切段的输入面）
    let (ts0, raw0) = pipeline_turn_ts(0, None).unwrap();
    assert_eq!(raw0, "2026-01-01T00:00:00+00:00");
    let (ts20, raw20) = pipeline_turn_ts(20, None).unwrap();
    assert_eq!(raw20, "2026-01-01T00:20:00+00:00");
    assert_eq!((ts20 - ts0).num_minutes(), 20);
    // 缺 at 时 20 轮内不开时间窗（<30min）——条数窗切段的语义前提
    assert!((ts20 - ts0).num_minutes() < 30);
    // 在场 at：归一 RFC3339（瞬间保真，串形态归一）
    let (_, raw_naive) = pipeline_turn_ts(7, Some("2024-04-20T00:12:00")).unwrap();
    assert_eq!(raw_naive, "2024-04-20T00:12:00+00:00");
    // 垃圾 at → 确定性报错（fail-closed，带轮下标）
    let err = pipeline_turn_ts(3, Some("garbage"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("轮[3]"), "{err}");
    // 两汇总行格式
    assert_eq!(
        warmup_encode_summary_line(21, 21, 30, true),
        "warmup: encode-scanned=21/21 waited=30 (converged)"
    );
    assert_eq!(
        warmup_encode_summary_line(13, 21, 25, false),
        "warmup: encode-scanned=13/21 waited=25 (timeout)"
    );
    assert_eq!(
        pipeline_hits_line(12, 30),
        "pipeline: transcript channel 12 hits over 30 queries"
    );
    // fix-1 Minor-2：pipeline 语境的 adopt 跳过文案（fresh run 无效——
    // 播种形态不兼容，非复用库路的数据时序问题）
    assert_eq!(
        adopt_pipeline_note(2),
        "note: --adopt 2 skipped on --sow pipeline (adoption is memory-sow only)"
    );
    // qa_context_transcripts：top 截取 + --- 拼接（seed 缺席 = 回退
    // serve snippet 原样中继——memory 臂路径形态，R-M91-17 零漂移面）
    let mk_thit = |s: &str| TranscriptHitDto {
        id: format!("01J{s}"),
        session_id: format!("k-w00{s}"),
        score: 1.0,
        at: "2026-06-01T08:00:00Z".to_string(),
        agent: "eval".to_string(),
        project: "synth".to_string(),
        snippet: format!(
            "<past_conversation index=\"{s}\">[1 June 2026] 段{s}</past_conversation>"
        ),
        adjacent: Vec::new(),
    };
    let anchor = chrono::DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let thits = vec![mk_thit("1"), mk_thit("2"), mk_thit("3")];
    let ctx = qa_context_transcripts(&thits, 2, None, TranscriptRender::Full, anchor, 16_000);
    assert!(
        ctx.contains("段1") && ctx.contains("段2") && !ctx.contains("段3"),
        "{ctx}"
    );
    assert_eq!(ctx.matches("\n---\n").count(), 1);
    assert!(
        qa_context_transcripts(&[], 5, None, TranscriptRender::Full, anchor, 16_000).is_empty()
    );
    // M91 AML 契约臂（--qa-transcript-ctx-budget）：预算行为锁——
    // 三段各 ~17 token（chars/4 div_ceil，mk_thit 字面量），预算 20 →
    // 首段后尾裁（matches=0）、预算 40 → 两段（matches=1）、1 段保底
    // （预算再小首段不丢）；宽预算值本身走 CLI 透传（qa_chat_opts
    // 构造面缺省 16k 零漂移 + args 断言 None）
    let one = qa_context_transcripts(&thits, 3, None, TranscriptRender::Full, anchor, 20);
    assert_eq!(one.matches("\n---\n").count(), 0, "{one}");
    assert!(!one.is_empty(), "首段保底——超预算也保首段");
    let two = qa_context_transcripts(&thits, 3, None, TranscriptRender::Full, anchor, 40);
    assert_eq!(two.matches("\n---\n").count(), 1, "{two}");
    assert!(!two.contains("段3"), "预算 40 恰两段：{two}");
    // pipeline_gold_segments：相交判定 + 不相交段不进 gold
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    // gold 段集 = 相交段全体（HashMap 迭代序不定——集合语义断言；
    // 顺序对 subset_metrics 无意义：命中判定是成员测试）
    let mut both = pipeline_gold_segments(&ps, &[1, 2]);
    both.sort();
    assert_eq!(both, vec!["k-w001", "k-w002"]);
    let only2: Vec<String> = pipeline_gold_segments(&ps, &[2]);
    assert_eq!(only2, vec!["k-w002"]);
    assert!(
        pipeline_gold_segments(&ps, &[9]).is_empty(),
        "无覆盖轮 → 空 gold（数据集守卫保证不出现）"
    );
}

/// M91 T7：n 轮管线数据集（turns 空表 = synth 形态——合成时序 +
/// "eval" 单会话兜底键；两查询 gold 首尾轮）。
fn pipeline_dataset(n: usize) -> Dataset {
    Dataset {
        memories: (0..n)
            .map(|i| MemSeed {
                type_: "episodic",
                title: None,
                body: format!("pipeline-body-{i:03} 唯一正文编号 {i:03}。"),
                tags: vec![],
            })
            .collect(),
        cases: vec![
            CaseSeed {
                query: "pipeline-body".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![0],
                answer: None,
            },
            CaseSeed {
                query: "唯一正文编号".to_string(),
                subset: SUBSET_DEFAULT.to_string(),
                gold: vec![n - 1],
                answer: None,
            },
        ],
        turns: Vec::new(),
    }
}

/// transcript_hits 的 wire 形状（`TranscriptHitDto` 反序列化所需——
/// snippet 即 serve 渲染产物原样中继）。
fn thit_json(session_id: &str, snippet: &str) -> serde_json::Value {
    serde_json::json!({
        "id": format!("01J{session_id}"),
        "session_id": session_id,
        "score": 1.0,
        "at": "2026-06-01T08:00:00Z",
        "agent": "eval",
        "project": "synth",
        "snippet": snippet,
    })
}

/// M91 T7：pipeline 臂假 serve——POST /api/transcripts（200 回执）+
/// /api/search（hits 空 + transcript_hits 固定序）+ /api/stats。
async fn mount_pipeline_surface(server: &MockServer, transcript_hits: Vec<serde_json::Value>) {
    Mock::given(method("POST"))
        .and(path("/api/transcripts"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "exact", "id": "01JX", "owner": "default",
            "machine": "eval", "project": "synth", "session_id": "x",
            "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
            "content": "c", "truncated": false
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/search"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "hits": [],
            "transcript_hits": transcript_hits
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/stats"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "vectors": 0, "memories": { "total": 0 } })),
        )
        .mount(server)
        .await;
}

/// M91 T7：PG 空库守卫的 pipeline 面——memories.total 恒 0（段直写
/// 不打 memory 行）但 transcripts 段残留 > 0 → 拒（换数据集重播的
/// 旧段污染面；memory 面守卫对 pipeline 静默空转的补门）。
#[test]
fn pg_dsn_pipeline_rejects_nonempty_transcripts() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = pipeline_dataset(4);
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "vectors": 0,
                "memories": { "total": 0 },
                "transcripts": 3
            })))
            .mount(&server)
            .await;
        let err = eval_body_sow(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            Some("postgres://x/y"),
            None,
            SowMode::Pipeline,
            false, // D 形态（守卫先于打分，值无关——通道未配）
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("3 条 transcripts 段"), "{err}");
        assert!(err.contains("--sow pipeline"), "{err}");
        // 零 POST（守卫先于播种拦截）
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(count_requests(&reqs, "POST", "/api/transcripts"), 0);
    });
}

/// M91 T8（R-M91-5 小样本实测发现）：warmup encode 收敛判据换
/// **累计目标制**——T7 的「/api/stats 读数两间隔持平」在真 LLM 轮下
/// 伪收敛：stats 的 `dream.encode.transcripts_scanned` 是**最近一轮**
/// 的扫描数（latest_event_payloads 语义，轮结束才落事件），LLM 轮
/// 耗时秒~分钟级时在飞轮期间读数恒为上一轮值 → 持平即伪收敛（实测
/// 21 段语料在 13/5 两处伪收敛，打分面对空蒸馏库）。新判据：GET
/// /api/dream/runs 全量累计 `transcripts_scanned` ≥ 播种段数——每段
/// 恰扫一次（dup 跳过也计入），事件轮末落盘 ⇒ 轮在飞时累计 < 目标，
/// 确定性不伪收敛。状态 mock：累计 0,0,13,21 → 第 4 轮询收敛。
#[test]
fn warmup_encode_converge_reaches_target() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        let counter = Arc::new(AtomicUsize::new(0));
        Mock::given(method("GET"))
            .and(path("/api/dream/runs"))
            .respond_with(move |_: &MockRequest| {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let cumulative = [0u64, 0, 13, 21][n.min(3)];
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "run_id": "r1",
                    "started_at": "2026-01-01T00:00:00Z",
                    "ended_at": "2026-01-01T00:00:05Z",
                    "pass_count": 1,
                    "passes": [
                        {"kind": "dream.encode", "at": "2026-01-01T00:00:05Z",
                         "payload": {"transcripts_scanned": cumulative}}
                    ]
                }]))
            })
            .mount(&server)
            .await;
        warmup_encode_converge(&mock_backend(&server), 30, 21)
            .await
            .expect("累计 0,0,13,21 → 第 4 轮询达目标收敛");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(
            count_requests(&reqs, "GET", "/api/dream/runs"),
            4,
            "累计 0,0,13（在飞轮，旧判据此处伪收敛）、21 达标"
        );
    });
}

/// M91 T8：累计读数面容错——空 runs（encode 从未落事件，T 臂形态）
/// → 累计 0 不炸；多 run 多 pass（含非 encode kind 与缺键 payload）
/// 只累计 dream.encode 的 transcripts_scanned；budget 0 → 首轮询即
/// timeout 继续评测（等待是收敛性优化不是正确性前提）。
#[test]
fn warmup_encode_converge_empty_runs_and_timeout_continue() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/dream/runs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        warmup_encode_converge(&mock_backend(&server), 0, 21)
            .await
            .expect("空 runs → 累计 0 < 21，timeout 是继续语义（非错误）");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(count_requests(&reqs, "GET", "/api/dream/runs"), 1);
    });
}

/// M91 T8：读数面真失败（非 2xx）仍硬中断（健康检查口径沿 T7 fix-1
/// 不放宽）——累计制只换判据不换失败语义。
#[test]
fn warmup_encode_converge_http_failure_still_hard_fails() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/dream/runs"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let err = warmup_encode_converge(&mock_backend(&server), 30, 21)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("dream/runs"), "{err}");
    });
}

/// M91 T7 主闭环：管线化播种（25 轮 → 20 条窗切两段：w001=轮 0-19 /
/// w002=轮 20-24）→ 逐段 POST /api/transcripts（machine/agent="eval"、
/// project=source、显式 at=归一窗锚）→ 打分走 transcript_hits（ranked
/// 段 session_id，gold=covers 相交段集）→ recall/MRR 精确断言；
/// memory 通道（POST /api/memories / PATCH）零调用（seed_store 跳过）。
#[test]
fn pipeline_sow_posts_segments_and_scores_via_transcript_hits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = pipeline_dataset(25);
        // ranked = [w001, w002]：q1（gold 轮 0 → w001）首位命中；
        // q2（gold 轮 24 → w002）第二位命中 → MRR = (1.0 + 0.5) / 2
        let server = MockServer::start().await;
        mount_pipeline_surface(
            &server,
            vec![
                thit_json(
                    "eval-w001",
                    "<past_conversation index=\"1\">[1 June 2026] 段一</past_conversation>",
                ),
                thit_json(
                    "eval-w002",
                    "<past_conversation index=\"2\">[1 June 2026] 段二</past_conversation>",
                ),
            ],
        )
        .await;
        let report = eval_body_sow(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
            SowMode::Pipeline,
            true, // T 形态：mock 回 transcript_hits = 通道开（段打分轨）
        )
        .await
        .unwrap();
        // 播种面：恰两段直写，键域/归一 at 逐项锁（合成时序基点 +
        // 窗锚：w001 锚 = 轮 0、w002 锚 = 轮 20）
        let reqs = server.received_requests().await.unwrap();
        let posts: Vec<&MockRequest> = reqs
            .iter()
            .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/api/transcripts")
            .collect();
        assert_eq!(posts.len(), 2, "25 轮 → 20 条窗切两段");
        let body_of_post = |i: usize| posts[i].body_json::<serde_json::Value>().unwrap();
        let b0 = body_of_post(0);
        assert_eq!(b0["session_id"], "eval-w001");
        assert_eq!(b0["machine"], "eval");
        assert_eq!(b0["agent"], "eval");
        assert_eq!(b0["project"], "synth");
        assert_eq!(b0["at"], "2026-01-01T00:00:00+00:00");
        assert!(
            b0["content"]
                .as_str()
                .unwrap()
                .starts_with("[A] pipeline-body-000"),
            "段 content = 轮正文逐条 [A] 前缀拼接：{}",
            b0["content"]
        );
        let b1 = body_of_post(1);
        assert_eq!(b1["session_id"], "eval-w002");
        assert_eq!(
            b1["at"], "2026-01-01T00:20:00+00:00",
            "w002 窗锚 = 轮 20 ts"
        );
        // memory 播种面零调用（--adopt / seed_store / 异质化全跳过）
        assert_eq!(count_requests(&reqs, "POST", "/api/memories"), 0);
        assert!(
            reqs.iter()
                .all(|r| r.method.as_str() != "PATCH"
                    || !r.url.path().starts_with("/api/memories")),
            "异质化 PATCH 零调用"
        );
        // 打分面：ranked = transcript_hits 段 session_id；gold = covers 相交
        assert_eq!(report.queries, 2);
        assert_eq!(report.corpus, 25);
        let all = &report.subsets.all;
        assert_eq!(all.n, 2);
        assert!((all.recall_by_k[0].recall - 1.0).abs() < 1e-9, "{all:?}");
        assert!(
            (all.mrr - 0.75).abs() < 1e-9,
            "MRR = (1.0 + 0.5)/2：{all:?}"
        );
        // M91 T8：通道开 → 段打分轨溯源块（segments + 回溯计数恒 0/0）
        let p = report.pipeline.as_ref().expect("pipeline 溯源块应在");
        assert_eq!(p.scoring, "segments");
        assert_eq!(p.segments, 2);
        assert_eq!(p.pointer_resolved, 0);
        assert_eq!(p.pointer_unresolved, 0);
        // M91 AML 契约臂：缺省预算（16k）→ 键缺席（报告形态零漂移）
        assert_eq!(p.transcript_ctx_budget, None);
        // 探针 n/a（pipeline 无 memory 语料——空命中 ≠ 越界）
        assert!(report.scope_prefix_ok);
        assert_eq!(report.probe_hits, 0);
    });
}

/// M91 T7/T8d：QA 上下文在 hits 后并入 transcript 段全文（R-M91-17：
/// 按 hit 的 session_id 从 PipelineSeed::content_of join——serve
/// snippet 的 200 字符截断面退役）——生成 prompt 里 memory 块在前、
/// 段全文块在后（eval 侧 Full 渲染：框架标签 + hit `at` 的自然日期
/// 前缀）；判分链照常（judge 1 → score 1.0）。
#[test]
fn pipeline_qa_context_appends_transcript_fulltext_after_hits() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询（answer 齐）
        let server = MockServer::start().await;
        // search：hits + transcript_hits 并出（自挂面——mount_eval_surface
        // 的 search 无 transcript_hits 键，本用例需要双通道并出形态）。
        // snippet 是 serve 200 截断面的替身——R-M91-17 后不再进上下文
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "hits": [dto_json("mem-hit-1"), dto_json("mem-hit-2")],
                "transcript_hits": [
                    thit_json("eval-w001", "<past_conversation index=\"1\">[1 June 2026] 原文证据段</past_conversation>")
                ]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/transcripts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "exact", "id": "01JX", "owner": "default",
                "machine": "eval", "project": "synth", "session_id": "x",
                "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
                "content": "c", "truncated": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({ "vectors": 0, "memories": { "total": 0 } }),
            ))
            .mount(&server)
            .await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body_sow(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
            SowMode::Pipeline,
            true,  // H 形态：hits + transcript_hits 并出（通道开）
        )
        .await
        .unwrap();
        let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
        assert_eq!(q.n, 2);
        assert!((q.score - 1.0).abs() < 1e-9);
        // 生成 prompt：memory 块在前、transcript 段全文块在后
        //（4 轮语料单窗一段 → eval-w001 全文 = 轮正文拼接）
        let users = gen_users(&server).await;
        assert_eq!(users.len(), 2);
        for u in &users {
            let mem_pos = u.find("mock body").expect("memory 命中块在前");
            let tr_pos = u
                .find("m28-body-000")
                .expect("transcript 段全文块并入（播种段首轮正文）");
            assert!(mem_pos < tr_pos, "hits 后接段全文：{u}");
            assert!(
                u.contains("m28-body-003"),
                "段全文完整（末轮正文在场——非 serve 200 截断面）：{u}"
            );
            assert!(
                u.contains("<past_conversation index=\"1\">[1 June 2026 (Monday)]"),
                "eval 侧 Full 渲染（框架标签 + hit at 自然日期前缀）：{u}"
            );
            assert!(
                !u.contains("原文证据段"),
                "serve snippet 不再中继（R-M91-17 退役）：{u}"
            );
        }
    });
}

// ---- M91 T8d（R-M91-17）：QA 上下文段全文 join + eval 侧渲染 + 预算尾裁 ----

/// T8d 纯函数面锁：①content_of 命中 → 段全文进上下文（>200 字符
/// 不截断——serve snippet 退役）②render full/plain 两态（full =
/// 框架标签 + 自然日期前缀 + 相对标注——core 同一函数；plain = 裸
/// 全文三剥）③预算尾裁（chars/4 累计超限从尾裁段、首段保底）
/// ④段不在 content_of / seed 缺席 → serve snippet 回退原样中继
/// （memory 臂零漂移面）⑤`eval_extra_transcript_render` 解析态。
#[test]
fn pipeline_qa_context_fulltext_join_locks() {
    let anchor = chrono::DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    // 段全文 > 200 字符（段是 20 轮拼接长文——R-M91-17 的病理面）
    let long_tail = "z".repeat(260);
    let full_seg = format!("we discussed this yesterday. {long_tail}");
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::from([
            ("k-w001".into(), full_seg.clone()),
            ("k-w002".into(), "second turn body".to_string()),
        ]),
    };
    let mk = |seg: &str| TranscriptHitDto {
        id: format!("01J{seg}"),
        session_id: seg.to_string(),
        score: 1.0,
        at: "2026-06-01T08:00:00Z".to_string(),
        agent: "eval".to_string(),
        project: "synth".to_string(),
        snippet: format!(
            "<past_conversation index=\"1\">[1 June 2026] {seg} serve 截断面</past_conversation>"
        ),
        adjacent: Vec::new(),
    };
    let hits = vec![mk("k-w001"), mk("k-w002")];
    // ①②full 态：全文（260 字符尾巴在场）+ 框架标签 + hit at 的
    // 自然日期前缀 + 相对标注（yesterday → [i.e. 28 November 2026]，
    // anchor 同款语义）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Full, anchor, 16_000);
    assert!(ctx.contains(&long_tail), "段全文不截断：{ctx}");
    assert!(!ctx.contains("serve 截断面"), "serve snippet 退役：{ctx}");
    assert!(
        ctx.starts_with(
            "<past_conversation index=\"1\">[1 June 2026 (Monday)] we discussed this \
                 yesterday [i.e. 28 November 2026]."
        ),
        "full 渲染 = core 三件套同串：{ctx}"
    );
    assert!(
        ctx.contains("<past_conversation index=\"2\">"),
        "序号 1 起递增：{ctx}"
    );
    // ②plain 态：裸全文三剥（无标签/无日期前缀/无相对标注）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 16_000);
    assert!(ctx.starts_with(&full_seg), "plain = 裸段全文：{ctx}");
    assert!(!ctx.contains("<past_conversation"), "无框架标签：{ctx}");
    assert!(!ctx.contains("[i.e."), "无相对标注：{ctx}");
    assert!(ctx.contains("\n---\n") && ctx.contains("second turn body"));
    // ③预算尾裁：首段 288 chars = 72 token、次段 16 chars = 4 token
    //——预算 20 下首段已超 → 首段保底，尾段出局（serve 同口径）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 20);
    assert!(
        ctx.contains(&long_tail) && !ctx.contains("second turn body"),
        "{ctx}"
    );
    // 预算 90：首段 68 + 次段 17/4=5 → 两段全容（不误裁）
    let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 90);
    assert!(ctx.contains("second turn body"), "预算内不裁：{ctx}");
    // ④回退面：段不在 content_of（他库/预热库残留）→ serve snippet
    // 原样中继（证据不静默丢）；seed 缺席（memory 臂）→ 全回退
    let stray = vec![mk("other-w001"), mk("k-w001")];
    let ctx = qa_context_transcripts(&stray, 5, Some(&ps), TranscriptRender::Full, anchor, 16_000);
    assert!(
        ctx.contains("other-w001 serve 截断面"),
        "未知段回退 snippet：{ctx}"
    );
    assert!(ctx.contains(&long_tail), "已知段仍走全文：{ctx}");
    let ctx = qa_context_transcripts(&hits, 5, None, TranscriptRender::Full, anchor, 16_000);
    assert!(
        ctx.contains("k-w001 serve 截断面") && ctx.contains("k-w002 serve 截断面"),
        "seed 缺席 = snippet 原样中继（memory 臂零漂移）：{ctx}"
    );
    // ⑤render 解析：缺席 → full 缺省；plain 键；坏 TOML → full
    //（容忍口径同通道视图）；他节共存
    assert_eq!(
        eval_extra_transcript_render("[search]\ntranscript_enabled = true\n"),
        TranscriptRender::Full
    );
    assert_eq!(
        eval_extra_transcript_render("[search]\ntranscript_render = \"plain\"\n"),
        TranscriptRender::Plain
    );
    assert_eq!(
        eval_extra_transcript_render("[search]\ntranscript_render = \"bogus\"\n"),
        TranscriptRender::Full,
        "未知值容忍回缺省（serve 侧同串会硬拒绝）"
    );
    assert_eq!(
        eval_extra_transcript_render("not toml {{{"),
        TranscriptRender::Full
    );
    assert_eq!(
        eval_extra_transcript_render(
            "[search]\ntranscript_render = \"plain\"\n\n[llm.chat]\nmodel = \"q\"\n"
        ),
        TranscriptRender::Plain,
        "他节共存容忍"
    );
}

// ---- M91 T8（R-M91-11）：D 臂 hits 指针回溯 gold + 打分轨自动选择 ----

/// 测试用蒸馏 hit（sources 可空/带指针——指针回溯面的断言锚）。
fn distilled_hit(id: &str, sources: &[&str]) -> MemoryDto {
    MemoryDto {
        id: id.to_string(),
        type_: "episodic".to_string(),
        scope: "personal:default".to_string(),
        title: None,
        body: "蒸馏正文".to_string(),
        confidence: 0.5,
        status: "active".to_string(),
        tags: vec![],
        sources: sources.iter().map(|s| s.to_string()).collect(),
        modified_at: "2026-01-01T00:00:00Z".to_string(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
    }
}

/// M91 T8（R-M91-11）纯函数面：指针回溯四态（covers 命中 / 指针缺席 /
/// 多指针首指针胜 / 旧格式与他库段按未命中占位）+ 通道开关 EXTRA_TOML
/// 解析三态 + 回溯汇总行格式。
#[test]
fn pipeline_pointer_backtrack_locks() {
    let ps = PipelineSeed {
        segments: vec!["k-w001".into(), "k-w002".into()],
        covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    // covers 命中：新格式三段直取 session_id，名次保序
    let ranked = pipeline_pointer_ranked(
        &ps,
        &[
            distilled_hit("01JA", &["lt:t:eval:k-w002:0123456789abcdef"]),
            distilled_hit("01JB", &["lt:t:eval:k-w001:ffffffffffffffff"]),
        ],
    );
    assert_eq!(ranked, vec!["k-w002".to_string(), "k-w001".to_string()]);
    // 指针缺席：无 lt:t: → memory id 占位（占名次不进 gold）
    let ranked = pipeline_pointer_ranked(
        &ps,
        &[
            distilled_hit("01JC", &[]),
            distilled_hit("01JD", &["lt:t:eval:k-w001:0123456789abcdef"]),
        ],
    );
    assert_eq!(ranked, vec!["01JC".to_string(), "k-w001".to_string()]);
    // 多指针：首个 lt:t: 胜（单指针语义——tpointer first_lt_t 同源，
    // encode 恒单指针；后位指针不参与判定）
    let ranked = pipeline_pointer_ranked(
        &ps,
        &[distilled_hit(
            "01JE",
            &[
                "lt:t:eval:k-w002:0123456789abcdef",
                "lt:t:eval:k-w001:ffffffffffffffff",
            ],
        )],
    );
    assert_eq!(ranked, vec!["k-w002".to_string()]);
    // 旧格式（末段 26 位 ULID 非 hash16）→ 指针串原样占位
    let old = "lt:t:eval:2026-11-01:01ARZ3NDEKTSV4RRFFQ69G5FAV";
    let ranked = pipeline_pointer_ranked(&ps, &[distilled_hit("01JF", &[old])]);
    assert_eq!(ranked, vec![old.to_string()]);
    // 段不在 covers（他库/轮换段指针）→ 指针串占位
    let unknown = "lt:t:eval:k-w999:0123456789abcdef";
    let ranked = pipeline_pointer_ranked(&ps, &[distilled_hit("01JG", &[unknown])]);
    assert_eq!(ranked, vec![unknown.to_string()]);
    // 通道开关解析：EXTRA 缺席 / 无 [search] / 键 false / 键 true /
    // 他键共存容忍（与 [llm.chat] 同串）
    assert!(!eval_extra_transcript_channel(""));
    assert!(!eval_extra_transcript_channel(
        "[llm.chat]\nbase_url = \"http://x/v1\"\nmodel = \"q\"\n"
    ));
    assert!(!eval_extra_transcript_channel(
        "[search]\ntranscript_enabled = false\n"
    ));
    assert!(eval_extra_transcript_channel(
        "[search]\ntranscript_enabled = true\n"
    ));
    assert!(!eval_extra_transcript_channel(
        "[search]\nrecency_weight = 0\n"
    ));
    assert!(eval_extra_transcript_channel(
        "[search]\ntranscript_enabled = true\ntranscript_top_k = 30\n\n[llm.chat]\nmodel = \"q\"\n"
    ));
    // 回溯汇总行格式
    assert_eq!(
        pipeline_pointer_line(4, 2, 2),
        "pipeline: pointer backtrack 4 resolved, 2 unresolved over 2 queries"
    );
}

/// M91 T8（R-M91-11）主链：D 形态（pipeline + 通道关——EXTRA 无
/// `[search]` 段）打分换指针回溯——蒸馏 hits 的 `lt:t:` 指针 → 段
/// session_id，gold 仍 covers 相交段集；无指针 hit 占名次（MRR 如实
/// 压低：q2 gold 段第 3 位 → MRR = (1.0 + 1/3)/2）；报告 pipeline
/// 溯源块 scoring="pointers" + 回溯计数；QA 上下文纯 hits 块（D 臂
/// 形态——无 transcript snippet）。
#[test]
fn pipeline_channel_off_scores_via_pointer_backtrack() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = dataset_with_answers(4); // 2 查询（answer 齐——QA 链同步锁 D 形态）
        let server = MockServer::start().await;
        // search：hits（两指针命中 + 一无指针占位）+ 无 transcript_hits 键
        //（通道关 = serve 不返回该键——D 臂真形态）
        let ptr_hit = |id: &str, seg: &str| {
            let mut v = dto_json(id);
            v["sources"] = serde_json::json!([format!("lt:t:eval:{seg}:0123456789abcdef")]);
            v
        };
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "hits": [
                    ptr_hit("m1", "eval-w001"),
                    dto_json("m2"),
                    ptr_hit("m3", "eval-w002")
                ]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/transcripts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "exact", "id": "01JX", "owner": "default",
                "machine": "eval", "project": "synth", "session_id": "x",
                "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
                "content": "c", "truncated": false
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "vectors": 0, "memories": { "total": 0 } })),
            )
            .mount(&server)
            .await;
        mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
        let report = eval_body_sow(
            &mock_backend(&server),
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            Some(&qa_chat(&server)),
            SowMode::Pipeline,
            false,
        )
        .await
        .unwrap();
        // 打分面：ranked = [w001, m2 占位, w002]；4 轮单段全覆盖 →
        // 两查询 gold 段均为 w001，首位命中 MRR 1.0、占位不影响 top-5
        // 召回（recall 1.0）
        let all = &report.subsets.all;
        assert_eq!(all.n, 2);
        assert!((all.recall_by_k[0].recall - 1.0).abs() < 1e-9, "{all:?}");
        assert!((all.mrr - 1.0).abs() < 1e-9, "{all:?}");
        // 报告溯源块：pointers 轨 + 段数 + 逐查询回溯计数（4 轮单段
        // w001 → m1 指针命中；m2 无指针、m3 指向不在 covers 的 w002
        // 均占位——2 查询 × 1 命中 / 2 占位）
        let p = report.pipeline.as_ref().expect("pipeline 溯源块应在");
        assert_eq!(p.scoring, "pointers");
        assert_eq!(p.segments, 1, "4 轮语料（< 20 条窗）→ 单段");
        assert_eq!(p.pointer_resolved, 2);
        assert_eq!(p.pointer_unresolved, 4);
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("\"scoring\":\"pointers\""), "{json}");
        // QA 上下文 D 形态：纯 hits 块（无 transcript snippet 块）
        let users = gen_users(&server).await;
        assert_eq!(users.len(), 2);
        for u in &users {
            assert!(u.contains("mock body"), "蒸馏 hits 进上下文：{u}");
            assert!(
                !u.contains("<past_conversation"),
                "通道关 → 无 transcript 渲染块：{u}"
            );
        }
    });
}
