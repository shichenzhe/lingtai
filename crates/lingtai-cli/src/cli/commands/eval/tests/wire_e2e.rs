//! e2e 面（真二进制临时 serve 播种打分 / skip 计数 / 格式键落地）。
use super::loader::{BENCH_DATASET_FIXTURE, M58_LOCOMO_MINI, fixture};
use super::qa::dataset_with_answers;
use super::*;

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
            &[],
            None,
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
            &[],
            None,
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
            &[],
            None,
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
            &[],
            None,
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
