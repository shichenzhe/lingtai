//! M52 反馈信号门面（spec §4）：枚举校验 / NotFound 兜底 / 事件落库形态。
//! 夹具沿 tests/proposals.rs（Lingtai::open 临时目录 + active 记忆 helper）。
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORY_FEEDBACK;
use lingtai_types::model::*;

// ---- 夹具（tests/proposals.rs 的 Lingtai::open 临时目录形态） ----

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn lt(dir: &tempfile::TempDir) -> Lingtai {
    Lingtai::open(dir.path()).unwrap()
}

async fn active(lt: &Lingtai, scope: &str) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: None,
        body: "原始正文至少十个字符以上".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
    })
    .await
    .unwrap()
}

/// 枚举校验：非法 signal → CoreError::Invalid；缺目标 → NotFound；
/// 成功 → list_events_by_kind 尾行 kind/payload 三键/actor 全对。
#[tokio::test]
async fn feedback_validates_and_records_event() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    // 非法枚举
    let err = lt.feedback(&t.id, "meh", None, "agent").await.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(m)) if m.contains("adopted"))
    );
    // 缺目标
    let err = lt
        .feedback("01NOPE", "adopted", None, "agent")
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::NotFound(s)) if s.contains("01NOPE"))
    );
    // 成功（带 query / 不带 query 各一）
    lt.feedback(&t.id, "adopted", Some("怎么部署"), "agent")
        .await
        .unwrap();
    lt.feedback(&t.id, "rejected", None, "human:rev")
        .await
        .unwrap();
    let ev = lt
        .store
        .list_events_by_kind(EVENT_MEMORY_FEEDBACK, 10)
        .await
        .unwrap();
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[1].kind, EVENT_MEMORY_FEEDBACK);
    assert_eq!(ev[1].actor, "agent");
    assert_eq!(ev[1].payload["memory_id"], t.id);
    assert_eq!(ev[1].payload["signal"], "adopted");
    assert_eq!(ev[1].payload["query"], "怎么部署");
    assert_eq!(ev[0].actor, "human:rev");
    assert_eq!(
        ev[0].payload["query"],
        serde_json::Value::Null,
        "缺省 query → null 键在场"
    );
}
