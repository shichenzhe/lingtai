//! DirectBackend 集成测试：真实 lingtai-core 往返（TDD Step 1，先于实现）。

use std::path::Path;
use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_mcp::{AddMemoryRequest, CaptureEvent, DirectBackend, MemoryBackend, MemoryDto};

#[tokio::test]
async fn direct_backend_crud() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend {
        lt,
        default_scope: "personal:hjx".into(),
    };
    let m = b
        .add(AddMemoryRequest {
            type_: "procedural".into(),
            body: "发布前跑 lingtai export 校验".into(),
            title: None,
            scope: Some("personal:hjx".into()),
            tags: vec![],
            sources: vec![],
        })
        .await
        .unwrap();
    assert_eq!(m.status, "pending");
    let found = b.search("export 校验", None, None).await.unwrap();
    assert!(found.iter().any(|x| x.id == m.id));
    let got = b.get(&m.id).await.unwrap().unwrap();
    assert_eq!(got.body, "发布前跑 lingtai export 校验");
}

#[tokio::test]
async fn capture_transcript_vs_event() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    };

    // kind="transcript" + 合法 payload → transcripts 表 +1（直查底账库验证），events 表不变
    let (t0, e0) = (
        count(dir.path(), "transcripts"),
        count(dir.path(), "events"),
    );
    b.capture(CaptureEvent {
        kind: "transcript".into(),
        payload: serde_json::json!({
            "machine": "mac-1", "project": "lingtai", "session_id": "s-1",
            "agent": "claude", "content": "用户要求先写测试再实现"
        }),
    })
    .await
    .unwrap();
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);
    assert_eq!(count(dir.path(), "events"), e0);
    // 经 lt.store 验证：最近事件里没有 transcript 混入
    assert!(lt.store.list_recent_events(10).unwrap().is_empty());

    // kind="hook" → events 表 +1（actor=agent），transcripts 不变
    b.capture(CaptureEvent {
        kind: "hook".into(),
        payload: serde_json::json!({"tool": "mem_add"}),
    })
    .await
    .unwrap();
    let events = lt.store.list_recent_events(10).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].1, "hook");
    assert_eq!(events[0].2, "agent");
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);

    // transcript payload 缺字段 → Err 且不落库
    let bad = b
        .capture(CaptureEvent {
            kind: "transcript".into(),
            payload: serde_json::json!({"machine": "mac-1"}),
        })
        .await;
    assert!(bad.is_err());
    assert_eq!(count(dir.path(), "transcripts"), t0 + 1);
}

#[test]
fn dto_serde_roundtrip() {
    // MemoryDto ↔ JSON 字段名：Rust 字段 type_ 的 wire 键统一为 `type`（serde rename）
    let dto = MemoryDto {
        id: "01jdz0m8ry4mq2xq5v2y8a9b1c".into(),
        type_: "semantic".into(),
        scope: "personal:hjx".into(),
        title: Some("构建约定".into()),
        body: "统一使用 pnpm 安装依赖".into(),
        confidence: 0.9,
        status: "pending".into(),
        tags: vec!["fe".into()],
        sources: vec!["chat:42".into()],
        modified_at: "2026-11-15T08:00:00Z".into(),
    };
    let v = serde_json::to_value(&dto).unwrap();
    assert_eq!(v["type"], "semantic");
    assert!(v.get("type_").is_none(), "wire 键不得残留 type_: {v}");
    assert_eq!(v["modified_at"], "2026-11-15T08:00:00Z");
    let back: MemoryDto = serde_json::from_value(v).unwrap();
    assert_eq!(back, dto);

    // AddMemoryRequest：wire 键 `type`；可选字段缺省（title/scope/tags/sources 均有 default）
    let req: AddMemoryRequest = serde_json::from_value(serde_json::json!({
        "type": "episodic", "body": "正文内容"
    }))
    .unwrap();
    assert_eq!(req.type_, "episodic");
    assert_eq!(req.title, None);
    assert_eq!(req.scope, None);
    assert_eq!(req.tags, Vec::<String>::new());
    assert_eq!(req.sources, Vec::<String>::new());

    // CaptureEvent：payload 缺省为 Null
    let ev: CaptureEvent = serde_json::from_value(serde_json::json!({"kind": "hook"})).unwrap();
    assert_eq!(ev.kind, "hook");
    assert!(ev.payload.is_null());
}

/// 只读直查底账库行数（transcripts/events），补 store 缺少的列表 API 供断言“表 +1”。
fn count(data_dir: &Path, table: &str) -> i64 {
    let conn = rusqlite::Connection::open_with_flags(
        data_dir.join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}
