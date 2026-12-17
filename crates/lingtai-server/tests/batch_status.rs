//! 批量审批端点 `POST /api/memories/status-batch`（批 15 A4a）：逐条
//! 复用单条 status 面的门与语义——M51 提案检测/版本链/审计事件随
//! `lt.set_status` 单条路径原样生效（单条语义由 proposals.rs 既有用例
//! 锁定），本文件锁批量面：循环逐条上报互不阻断 / 上限 100 / 空体
//! 校验 / 行级 admin 门。

mod common;

use common::{DataDir, authed_test_app, create_user};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-batch-bootstrap";

async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 落 n 条 pending 记忆（scope 参数化），返回 id 列表。
async fn add_pending(lt: &Arc<Lingtai>, n: usize, scope: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for i in 0..n {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: Some(format!("批量条目 {i}")),
                body: format!("批量审批测试正文 {i}"),
                confidence: 0.5,
                status: MemoryStatus::Pending,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
            })
            .await
            .unwrap();
        ids.push(m.id);
    }
    ids
}

/// 批量成功 + 部分失败逐条上报：不存在的 id 记 error，其余照常生效。
#[tokio::test]
async fn batch_approves_and_reports_per_item() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let ids = add_pending(&lt, 2, "personal:default").await;
    let ghost = "01GHOST0000000000000000000".to_string();

    let body = serde_json::json!({
        "ids": [ids[0], ghost, ids[1]],
        "status": "active",
    })
    .to_string();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "批量应 200（部分失败不上 4xx）"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let results = v["results"].as_array().expect("results 数组");
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["id"], ids[0].clone());
    assert_eq!(results[0]["ok"], true, "第一条批准成功");
    assert_eq!(results[1]["id"], ghost);
    assert_eq!(results[1]["ok"], false, "幽灵 id 逐条 error");
    assert_eq!(results[2]["ok"], true);

    // 生效验证：两条 active、幽灵不影响其余
    for id in &ids {
        let m = lt.store.get_memory_quiet(id).await.unwrap().unwrap();
        assert_eq!(m.status, MemoryStatus::Active);
    }
}

/// 上限与空体校验：>100 → 400；空 ids → 400。
#[tokio::test]
async fn batch_rejects_over_limit_and_empty() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let ids: Vec<String> = (0..101).map(|i| format!("01B{i:022}")).collect();
    let body = serde_json::json!({ "ids": ids, "status": "active" }).to_string();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "超 100 条应 400");

    let body = serde_json::json!({ "ids": [], "status": "active" }).to_string();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "空 ids 应 400");
}

/// 行级门：普通用户对他人的 personal scope 批量裁决 → 逐条 403 语义
/// （ok=false error=forbidden），不得静默通过。
#[tokio::test]
async fn batch_denies_non_admin_on_foreign_scope() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let alice = create_user(&app, BOOTSTRAP, "alice").await;
    let ids = add_pending(&lt, 1, "personal:bob").await;

    let body = serde_json::json!({ "ids": ids, "status": "active" }).to_string();
    let resp = bearer(&app, &alice, "POST", "/api/memories/status-batch", &body).await;
    assert_eq!(resp.status(), StatusCode::OK, "整体 200（逐条上报形态）");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["results"][0]["ok"], false, "越权条目逐条拒绝");
    // 越权不生效
    let m = lt.store.get_memory_quiet(&ids[0]).await.unwrap().unwrap();
    assert_eq!(m.status, MemoryStatus::Pending);
}
