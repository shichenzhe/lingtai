//! 逐题明细落盘口（`LINGTAI_EVAL_RETRIEVAL_DUMP`）：路径解析的纯函数、
//! 进程内端到端（同一 wiremock 假 serve、同一数据集下，给了路径就写、
//! 不给不写且报告不变；写不了带着路径报错），与命令行级接线
//! （环境变量 → 真二进制写文件）。

use super::*;

/// 路径解析：未设 / 空串 → None（零漂移）；非空 → 原样成路径。
#[test]
fn retrieval_dump_path_reads_non_empty_env_value() {
    use std::ffi::OsString;
    assert_eq!(retrieval_dump_path(None), None);
    assert_eq!(retrieval_dump_path(Some(OsString::new())), None);
    assert_eq!(
        retrieval_dump_path(Some("/tmp/lt-eval-retrieval.jsonl".into())),
        Some(std::path::PathBuf::from("/tmp/lt-eval-retrieval.jsonl"))
    );
}

/// 端到端：给了路径 → 文件写出、行数 = 打分的查询数、`idx` 自 0 连续、
/// 每行 `gold` / `ranked` 是数组；不给 → 同一路径上没有文件，报告（去掉
/// host 实时的 `latency` 块）与给了路径时相同。
#[test]
fn retrieval_dump_is_written_only_when_asked() {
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
        // 目录须先在场：TempSubdir 的路径由被测代码 create_dir_all，这里不给
        // --data-dir、没人建它——落盘口对写不了的路径是响亮报错
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retrieval.jsonl");

        let plain = eval_body_sow(
            &backend,
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false,
            &[],
            None,
        )
        .await
        .unwrap();
        assert!(!path.exists(), "不设落盘口 → 不建文件");

        let dumped = eval_body_sow(
            &backend,
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false,
            &[],
            Some(&path),
        )
        .await
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), ds.cases.len(), "每道打分的查询一行：{text}");
        for (i, line) in lines.iter().enumerate() {
            let v: serde_json::Value = serde_json::from_str(line).expect("每行独立 JSON");
            assert_eq!(
                v["idx"], i,
                "没有跳过的题：idx 就是源数据集的行下标、自 0 连续"
            );
            // 与源数据集的行对齐：这一行的子集名与 gold 条数就是第 i 道题的
            assert_eq!(v["subset"], ds.cases[i].subset, "{line}");
            assert_eq!(
                v["gold"].as_array().map(Vec::len),
                Some(ds.cases[i].gold.len()),
                "{line}"
            );
            let ranked = v["ranked"].as_array().unwrap_or_else(|| panic!("{line}"));
            assert!(
                !ranked.is_empty(),
                "ranked 非空——空结果行会让配对分析建立在缺数据上：{line}"
            );
        }

        let mut a = serde_json::to_value(&plain).unwrap();
        let mut b = serde_json::to_value(&dumped).unwrap();
        a.as_object_mut().unwrap().remove("latency");
        b.as_object_mut().unwrap().remove("latency");
        assert_eq!(a, b, "落盘口不改变报告");
    });
}

/// 中间一道题被跳过（检索 400）时明细的 `idx` 跟着源数据集的行走、不
/// 回填（与 QA 面 `per_query` 同口径）——打分循环给 `idx` 的必须是源
/// 下标；事后按 `idx` 对齐源数据集靠它。
#[test]
fn retrieval_dump_idx_follows_source_rows_when_a_query_is_skipped() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let ds = Dataset {
            turns: Vec::new(),
            memories: (0..4)
                .map(|i| MemSeed {
                    type_: "episodic",
                    title: None,
                    body: format!("lt-idx-body-{i:03}：落盘 idx 语料编号 {i:03}。"),
                    tags: vec![],
                })
                .collect(),
            cases: (0..4)
                .map(|i| CaseSeed {
                    query: format!("落盘 idx 查询 {i}"),
                    subset: format!("idx{i}"),
                    gold: vec![i],
                    answer: None,
                })
                .collect(),
        };
        let hits: Vec<_> = ds
            .memories
            .iter()
            .map(|m| dto_json(&echo_id(&m.body)))
            .collect();
        let server = MockServer::start().await;
        mount_eval_surface(&server, hits, 0).await;
        // 源数据集第 1 行的题检索 400（查询语法类跳过面）：
        // with_priority(1) 盖过 mount_eval_surface 的通用 search mock
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .and(query_param("q", &ds.cases[1].query))
            .respond_with(ResponseTemplate::new(400).set_body_string("query syntax"))
            .with_priority(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retrieval.jsonl");
        let report = eval_body_sow(
            &mock_backend(&server),
            &ds,
            "external",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false,
            &[],
            Some(&path),
        )
        .await
        .unwrap();
        assert_eq!(
            report.dataset.skipped_queries, 1,
            "夹具自证：第 1 行的题被跳过"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "跳过的题不占行：{text}");
        for (line, want) in lines.iter().zip([0usize, 2, 3]) {
            let v: serde_json::Value = serde_json::from_str(line).expect("每行独立 JSON");
            assert_eq!(
                v["idx"], want,
                "idx = 源数据集的行下标，跳过之后不回填：{line}"
            );
            assert_eq!(
                v["subset"],
                format!("idx{want}"),
                "与源数据集的行对齐：{line}"
            );
            assert_eq!(
                v["gold"],
                serde_json::json!([echo_id(&ds.memories[want].body)]),
                "gold 是源数据集该行的 gold 记忆 id：{line}"
            );
        }
    });
}

/// 写不了（目录不在场）→ 带着路径报错中止，不静默丢：错误链里带落盘
/// 文件名与那个不存在的目录，路径上没有文件。
#[test]
fn retrieval_dump_write_failure_is_loud() {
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
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no-such-dir").join("retrieval.jsonl");

        let err = eval_body_sow(
            &backend,
            &ds,
            "synth",
            &[5],
            "bm25",
            0,
            None,
            0,
            None,
            None,
            SowMode::Memory,
            false,
            &[],
            Some(&missing),
        )
        .await
        .expect_err("目录不在场 → 报错");
        let msg = format!("{err:#}");
        assert!(msg.contains("retrieval.jsonl"), "错误里带文件名：{msg}");
        assert!(msg.contains("no-such-dir"), "错误里带那个目录：{msg}");
        assert!(!missing.exists());
    });
}

/// 命令行级接线：环境变量 `LINGTAI_EVAL_RETRIEVAL_DUMP` 设了 → 真 CLI
/// 二进制跑完把逐题明细写到那个路径。进程内用例不经过 `execute()`，
/// 「环境变量 → 写文件」这根接线只有这里守。
#[test]
fn retrieval_dump_is_written_by_the_cli_when_env_is_set() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("retrieval.jsonl");
    let out = std::process::Command::new(cli_exe())
        .args(["eval", "--suite", "synth-zh-10", "--json", "--data-dir"])
        .arg(dir.path().join("data"))
        .env("LINGTAI_EVAL_RETRIEVAL_DUMP", &path)
        .output()
        .expect("起真 CLI 二进制");
    assert!(
        out.status.success(),
        "eval 应成功：{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&path).expect("环境变量设了 → 文件写出");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 10, "synth-zh-10 打分 10 道：{text}");
    for (i, line) in lines.iter().enumerate() {
        let v: serde_json::Value = serde_json::from_str(line).expect("每行独立 JSON");
        assert_eq!(v["idx"], i, "idx 自 0 连续");
    }
}
