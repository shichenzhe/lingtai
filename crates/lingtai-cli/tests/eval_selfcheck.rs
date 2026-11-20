//! M11 Task B（R-M11-4）：`lingtai eval` 框架自检——真二进制 spawn 临时
//! serve，小型 suite=10 纯 BM25 态：
//! - 词法子集 recall 高位（关键词共享簇，BM25 本职路径）；
//! - 改写子集 recall ≈ 0（中文同义模板词法零重叠——**设计性自检**，
//!   度量混合增益的零点：embedding 态两轮对比的差值即增益）；
//! - JSON 报告形状（suite/seed/mode/两子集分列）+ `team:*` 前缀顺带
//!   断言位 + 退出码 0。
//!
//! 子进程全清由 eval 内部收口（SIGTERM 优雅退出 + kill_on_drop 兜底 +
//! tempdir 随 Drop 移除）；本测试只消费 stdout JSON。

#[test]
fn eval_small_suite_bm25_baseline() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
        .args([
            "eval",
            "--suite",
            "synth-zh-10",
            "--k",
            "5",
            "--json",
            "--seed",
            "7",
        ])
        .output()
        .expect("spawn lingtai eval");
    assert!(
        out.status.success(),
        "eval 应退出码 0；stderr：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("stdout 是合法 JSON");
    assert_eq!(v["suite"], "synth-zh-10");
    assert_eq!(v["seed"], 7);
    assert_eq!(v["mode"], "bm25", "无 --embedding-* = 纯 BM25 态");
    assert_eq!(v["queries"], 10);
    assert_eq!(v["vectors"], 0, "纯 BM25 态无向量行");

    // 词法子集：recall 高位 + MRR 高位
    let lex = &v["subsets"]["lexical"];
    assert_eq!(lex["n"], 6, "suite=10 词法查询配比 3:2");
    let r5 = lex["recall_by_k"][0]["recall"].as_f64().unwrap();
    assert!(r5 >= 0.9, "词法子集 recall@5 应高位（实际 {r5}）");
    assert!(lex["mrr"].as_f64().unwrap() >= 0.9, "词法子集 MRR 应高位");

    // 改写子集：≈ 0（R-M11-4 零点自检）
    let par = &v["subsets"]["paraphrase"];
    assert_eq!(par["n"], 4);
    let p5 = par["recall_by_k"][0]["recall"].as_f64().unwrap();
    assert!(p5 <= 0.1, "改写子集纯 BM25 态 recall 应 ≈ 0（实际 {p5}）");
    assert!(par["mrr"].as_f64().unwrap() <= 0.1);

    // k 形状 + 前缀顺带断言位
    assert_eq!(v["k"][0], 5);
    assert_eq!(
        v["scope_prefix_ok"], true,
        "team:* 前缀检索命中应全部落 team 子树"
    );
    // M19 dataset 溯源块（synth 路径零漂移 + additive 字段）：
    // source=synth、subsets 首见序、probe_hits ≥ 1（synth 断言含非空）
    assert_eq!(v["dataset"]["source"], "synth");
    assert_eq!(
        v["dataset"]["memories"], 13,
        "suite=10 语料：3 簇×3 + 2 簇×2"
    );
    assert_eq!(v["dataset"]["queries"], 10);
    assert_eq!(v["dataset"]["subsets"][0], "lexical");
    assert_eq!(v["dataset"]["subsets"][1], "paraphrase");
    assert!(
        v["probe_hits"].as_u64().unwrap() >= 1,
        "synth 路径 team:* 探针应有命中（非空断言面）"
    );
}

/// 确定性冒烟：同 seed 两轮指标逐字节一致（R-M11-5——数据集 seeded，
/// gold 由生成器构造；两轮各自起独立 serve）。
#[test]
fn eval_same_seed_reproduces_metrics() {
    let run = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args([
                "eval",
                "--suite",
                "synth-zh-10",
                "--k",
                "5",
                "--json",
                "--seed",
                "3",
            ])
            .output()
            .expect("spawn lingtai eval")
    };
    let a = run();
    let b = run();
    assert!(a.status.success() && b.status.success());
    // 指标段（剥离 suite 无关的计数后仍应全等；此处直接全串对比——
    // 同 seed 同查询/同语料，指标确定）
    assert_eq!(a.stdout, b.stdout, "同 seed 两轮 JSON 应逐字节一致");
}
