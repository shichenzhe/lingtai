//! 逐题明细落盘口（`LINGTAI_EVAL_RETRIEVAL_DUMP`）：路径解析的纯函数，
//! 与进程内端到端——同一 wiremock 假 serve、同一数据集下，给了路径就写、
//! 不给不写且报告不变。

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
            assert_eq!(v["idx"], i, "idx 自 0 连续");
            assert!(v["gold"].is_array() && v["ranked"].is_array(), "{line}");
        }

        let mut a = serde_json::to_value(&plain).unwrap();
        let mut b = serde_json::to_value(&dumped).unwrap();
        a.as_object_mut().unwrap().remove("latency");
        b.as_object_mut().unwrap().remove("latency");
        assert_eq!(a, b, "落盘口不改变报告");
    });
}
