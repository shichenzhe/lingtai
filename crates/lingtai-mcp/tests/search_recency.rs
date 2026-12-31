//! 直连形态检索命中的访问时刻：`search_as` 回填之后，命中行的 `last_accessed_at`
//! 在时间预算内被写上（引擎的异步命中回写）——直连检索面上访问时刻只剩这一条来源。

use std::sync::Arc;
use std::time::{Duration, Instant};

use lingtai_mcp::{DirectBackend, MemoryAddRequest, MemoryBackend};
use lingtai_memory::Lingtai;
use lingtai_types::model::MemoryStatus;

/// 只锁正向：回写与请求返回之间没有先后保证，所以不断言「请求刚返回时还没写」；本用例对
/// 「回填静默 / 响读」没有判别力（两条写路径在 store 上的痕迹相同），判别由 `direct.rs` 的单元
/// 用例与源码标记承担。检索之前先断言访问时刻为空——没有它，回写失效时等待循环照样转绿。
#[tokio::test]
async fn direct_search_hit_access_time_is_written_back_asynchronously() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = DirectBackend::with_defaults(Arc::clone(&lt));
    let added = backend
        .add(MemoryAddRequest {
            type_: "semantic".into(),
            body: "直连命中回写用例的目标记忆正文：网关限流排查记录".into(),
            title: None,
            scope: Some("personal:default".into()),
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            confidence: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    // pending 行默认不可见——置 active 才进检索面
    lt.set_status(
        &added.id,
        MemoryStatus::Active,
        "tester",
        "search_recency fixture",
        None,
    )
    .await
    .unwrap();
    assert!(
        lt.store
            .get_memory_quiet(&added.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
            .is_none(),
        "检索之前访问时刻应为空"
    );

    // q = 网关限流
    let resp = backend.search("网关限流", None, None).await.unwrap();
    assert!(
        resp.hits.iter().any(|h| h.id == added.id),
        "夹具自证：该行在命中里"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while lt
        .store
        .get_memory_quiet(&added.id)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at
        .is_none()
    {
        assert!(
            Instant::now() < deadline,
            "命中回写应在时间预算内落库（10 秒）"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
