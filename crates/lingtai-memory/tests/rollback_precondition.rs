//! 回滚的前置条件经服务层与门面（规格 2026-12-23-rollback-precondition §二-4）：期望值透传给
//! store（相符回滚、过期 `Stale` 且什么都不落）、负数 → `Invalid`（它不可能是任何调用方
//! 「看到过」的版本号）、不带期望值的 `rollback` 不比对。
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
        body: "回滚前置条件的夹具正文，长度足够".into(),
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

/// active → 人工归档 → 归档后编辑一次：链上两条（v1 = 归档前的 active 行、v2 = 编辑前的
/// 归档行）。
async fn archived_with_post_archive_edit(lt: &Lingtai) -> Memory {
    let m = active(lt).await;
    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .unwrap();
    let archived = lt.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    lt.update(
        &m.id,
        &NewMemory {
            type_: archived.type_.clone(),
            scope: archived.scope.clone(),
            title: Some("归档后改的标题".into()),
            body: archived.body.clone(),
            confidence: archived.confidence,
            status: MemoryStatus::Archived,
            tags: archived.tags.clone(),
            sources: archived.sources.clone(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: Some(archived.occurred_at.clone()),
            pinned: Some(archived.pinned),
        },
        "human:alice",
        "edit via PATCH",
    )
    .await
    .unwrap();
    m
}

async fn rolled_back_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10)
        .await
        .unwrap()
}

async fn chain_len(lt: &Lingtai, id: &str) -> usize {
    lt.store.list_versions(id).await.unwrap().len()
}

#[tokio::test]
async fn rollback_with_expectation_passes_the_expectation_down_and_refuses_negative_values() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = archived_with_post_archive_edit(&lt).await;
    assert_eq!(chain_len(&lt, &m.id).await, 2, "夹具：链上两条");
    let before = lt.store.get_memory_quiet(&m.id).await.unwrap();

    // 过期：声明的仍是编辑之前那条链的最新号
    let err = lt
        .rollback_with_expectation(&m.id, 1, "human:bob", Some(1))
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))),
        "过期的期望值应是 Stale：{err:#}"
    );
    assert_eq!(
        lt.store.get_memory_quiet(&m.id).await.unwrap(),
        before,
        "行不动"
    );
    assert_eq!(chain_len(&lt, &m.id).await, 2, "版本链不动");
    assert!(rolled_back_events(&lt).await.is_empty(), "不落事件");

    // 相符：回滚照常
    let out = lt
        .rollback_with_expectation(&m.id, 1, "human:bob", Some(2))
        .await
        .unwrap_or_else(|e| panic!("期望值相符则回滚：{e:#}"));
    assert_eq!(out.status, MemoryStatus::Active, "期望值相符则回滚");
    assert_eq!(rolled_back_events(&lt).await.len(), 1, "恰落一条");

    // 负数：请求写错了，不是视图过期
    let err = lt
        .rollback_with_expectation(&m.id, 1, "human:bob", Some(-1))
        .await
        .unwrap_err();
    assert!(
        matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
        "负数应是 Invalid：{err:#}"
    );
    assert_eq!(chain_len(&lt, &m.id).await, 3, "负数不落到 store");

    // 不带期望值：不比对
    let out = lt
        .rollback(&m.id, 3, "human:bob")
        .await
        .unwrap_or_else(|e| panic!("不带期望值照常回滚：{e:#}"));
    assert_eq!(out.status, MemoryStatus::Archived, "不带期望值照常回滚");
}
