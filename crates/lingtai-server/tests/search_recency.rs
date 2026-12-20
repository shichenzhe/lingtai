//! 检索面的 recency 旁效：命中行的访问时刻只由引擎的命中回写写（REST 回表
//! 自 2026-12-20 起是静默读）——回写是尽力而为的异步任务，这里锁「请求
//! 返回之后它终会落库」。夹具沿无鉴权 `build_router(state)` 装配形态
//! （tests/search_hint.rs 同款）。

mod common;

use common::DataDir;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use tower::ServiceExt;

/// 任意 method + JSON body 的请求（无鉴权形态不带 authorization）。
async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let b = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// 检索命中之后，命中行的 `last_accessed_at` 在时间预算内被写上（引擎的
/// 异步命中回写）——REST 路径上访问时刻只剩这一条来源。只锁正向：回写
/// 与请求返回之间没有先后保证，所以不断言「请求刚返回时还没写」。
#[tokio::test]
async fn search_hit_access_time_is_written_back_asynchronously() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let app = build_router(state);

    let resp = req(
        &app,
        "POST",
        "/api/memories",
        r#"{"type":"semantic","body":"命中回写用例的目标记忆正文：网关限流排查记录"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建目标记忆应 201");
    let id = json_body(resp).await["id"]
        .as_str()
        .expect("建记忆响应应含 id")
        .to_string();
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // 夹具自证：检索之前该行还没有访问时刻（建行与置 active 都走静默读）。
    // 日前任一路径回归成响读，下面的等待循环会一步不入、照样转绿。
    assert!(
        lt.store
            .get_memory_quiet(&id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
            .is_none(),
        "检索之前访问时刻应为空"
    );

    // q = 网关限流
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E7%BD%91%E5%85%B3%E9%99%90%E6%B5%81",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(
        v["hits"]
            .as_array()
            .is_some_and(|h| h.iter().any(|h| h["id"] == id)),
        "夹具自证：该行在命中里：{v}"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while lt
        .store
        .get_memory_quiet(&id)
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
