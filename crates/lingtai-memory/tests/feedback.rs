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
        occurred_at: None,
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
    let err = lt
        .feedback(&t.id, "meh", None, None, None, "agent")
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(m)) if m.contains("adopted"))
    );
    // 缺目标
    let err = lt
        .feedback("01NOPE", "adopted", None, None, None, "agent")
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::NotFound(s)) if s.contains("01NOPE"))
    );
    // 成功（带 query / 不带 query 各一）
    lt.feedback(&t.id, "adopted", Some("怎么部署"), None, None, "agent")
        .await
        .unwrap();
    lt.feedback(&t.id, "rejected", None, None, None, "human:rev")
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

/// 曝光落库（spec 2026-12-08-exposure-signals）：rank 序位 / 截 20 +
/// overflow / 开关关 no-op / actor 透传。
#[tokio::test]
async fn exposure_records_rank_truncates_and_respects_switch() {
    let dir = tempfile::tempdir().unwrap();
    let lt = lt(&dir);

    // 3 命中 → 一条事件，rank 1..=3、total、无 overflow 键
    lt.record_exposure("怎么部署", &["a".into(), "b".into(), "c".into()], "search")
        .await;
    let ev = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].kind, "memory.exposed");
    assert_eq!(ev[0].actor, "search");
    assert_eq!(ev[0].payload["query"], "怎么部署");
    assert_eq!(ev[0].payload["total"], 3);
    assert_eq!(ev[0].payload["hits"][1]["rank"], 2);
    assert_eq!(ev[0].payload["hits"][1]["memory_id"], "b");
    assert!(ev[0].payload.get("overflow").is_none());

    // 25 命中 → 截 20 + overflow=5（at DESC：最新事件在前）
    let ids: Vec<String> = (0..25).map(|i| format!("m{i}")).collect();
    lt.record_exposure("q2", &ids, "mcp").await;
    let ev = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[0].payload["hits"].as_array().unwrap().len(), 20);
    assert_eq!(ev[0].payload["overflow"], 5);
    assert_eq!(ev[0].payload["total"], 25);

    // 开关关 → no-op（曝光面静默零事件）
    lt.set_exposure_log(false);
    lt.record_exposure("q3", &ids, "mcp").await;
    let ev = lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert_eq!(ev.len(), 2);
}

/// feedback 溯源键（spec 2026-12-08-exposure-signals）：rank/source 入
/// payload（缺省 null/manual——键常驻沿 query 先例）；rank=0 与 source
/// 白名单外 → CoreError::Invalid。
#[tokio::test]
async fn feedback_rank_source_keys_and_validation() {
    let dir = tempfile::tempdir().unwrap();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;

    lt.feedback(
        &t.id,
        "adopted",
        Some("q"),
        Some(3),
        Some("agent"),
        "human:a",
    )
    .await
    .unwrap();
    let ev = lt
        .store
        .list_events_by_kind(EVENT_MEMORY_FEEDBACK, 5)
        .await
        .unwrap();
    assert_eq!(ev[0].payload["rank"], 3);
    assert_eq!(ev[0].payload["source"], "agent");

    // 缺省：rank null + source manual
    lt.feedback(&t.id, "rejected", None, None, None, "human:a")
        .await
        .unwrap();
    let ev = lt
        .store
        .list_events_by_kind(EVENT_MEMORY_FEEDBACK, 5)
        .await
        .unwrap();
    assert_eq!(ev[0].payload["rank"], serde_json::Value::Null);
    assert_eq!(ev[0].payload["source"], "manual");

    // 校验拒：rank=0（序位 1 起）与 source 白名单外
    let err = lt
        .feedback(&t.id, "adopted", None, Some(0), None, "a")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("rank"), "rank=0 须拒：{err}");
    let err = lt
        .feedback(&t.id, "adopted", None, None, Some("bot"), "a")
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("source"),
        "source 白名单外须拒：{err}"
    );
}
