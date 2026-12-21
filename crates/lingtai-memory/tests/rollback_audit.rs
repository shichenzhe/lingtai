//! 回滚落审计事件（规格 2026-12-22-rollback-audit-event §四-1）：门面
//! `rollback` 之后 `memories.rolled_back` 恰落一条——actor 取调用方原值、
//! payload 恰四键；回滚失败不落；回滚前的读不触访问时刻。
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK;
use lingtai_types::model::*;

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

async fn active(lt: &Lingtai) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:default".into(),
        title: None,
        body: "回滚审计事件的夹具正文，长度足够".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

async fn rolled_back_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10)
        .await
        .unwrap()
}

/// 归档行恢复（archived → active）与非归档态的回滚（conflict → active）
/// 各落一条：`from_status` 取回滚前的实时状态，`to_status` 取回滚后的。
#[tokio::test]
async fn rollback_emits_one_rolled_back_event_with_four_keys() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = active(&lt).await;
    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .unwrap();

    // 恢复：回滚到 v1（归档前的 active 快照）
    let out = lt.rollback(&m.id, 1, "human:bob").await.unwrap();
    assert_eq!(out.status, MemoryStatus::Active);
    let evs = rolled_back_events(&lt).await;
    assert_eq!(evs.len(), 1, "回滚恰落一条事件（实得 {}）", evs.len());
    assert_eq!(evs[0].actor, "human:bob", "actor 取调用方原值");
    assert_eq!(
        evs[0].payload,
        serde_json::json!({
            "memory_id": m.id,
            "version_no": 1,
            "from_status": "archived",
            "to_status": "active",
        }),
        "payload 恰四键"
    );
    assert_eq!(
        evs[0].payload.as_object().map(|o| o.len()),
        Some(4),
        "payload 不带 diff / actor 等别的键：{}",
        evs[0].payload
    );

    // → conflict 再回滚（v1 快照仍是归档前的 active 行）：from 取回滚前的
    // 实时状态，不是写死的「归档」
    lt.set_status(&m.id, MemoryStatus::Conflict, "human:alice", "发现矛盾")
        .await
        .unwrap();
    lt.rollback(&m.id, 1, "human:carol").await.unwrap();
    let evs = rolled_back_events(&lt).await;
    assert_eq!(evs.len(), 2, "两次回滚两条事件（实得 {}）", evs.len());
    let second = evs
        .iter()
        .find(|e| e.actor == "human:carol")
        .expect("第二次回滚的事件");
    assert_eq!(
        second.payload,
        serde_json::json!({
            "memory_id": m.id,
            "version_no": 1,
            "from_status": "conflict",
            "to_status": "active",
        }),
        "from_status 取回滚前的实时状态"
    );
    assert_eq!(
        evs.iter().filter(|e| e.actor == "human:bob").count(),
        1,
        "两次回滚各一条、actor 各记各的"
    );
}

/// 回滚失败（版本不存在）不落事件；回滚前的读不触访问时刻。
#[tokio::test]
async fn failed_rollback_leaves_no_event_and_the_prior_read_spares_recency() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = active(&lt).await;
    let err = lt.rollback(&m.id, 7, "human:bob").await.unwrap_err();
    assert!(
        format!("{err:#}").contains("version 7"),
        "版本不存在应 NotFound：{err:#}"
    );
    assert!(rolled_back_events(&lt).await.is_empty(), "回滚失败不落事件");

    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .unwrap();
    let before = lt.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    assert_eq!(before.last_accessed_at, None, "夹具前提：还没被访问过");
    lt.rollback(&m.id, 1, "human:bob").await.unwrap();
    let after = lt.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    assert_eq!(
        after.last_accessed_at, before.last_accessed_at,
        "回滚前的读不触访问时刻（维护性读）"
    );
    assert_eq!(rolled_back_events(&lt).await.len(), 1);
}
