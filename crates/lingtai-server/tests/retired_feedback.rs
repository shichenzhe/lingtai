//! 反馈线退役锁：检索不再落曝光事件。

mod common;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use lingtai_memory::events::EVENT_MEMORY_EXPOSED;
use tower::ServiceExt;

const BOOTSTRAP: &str = "0123456789abcdef0123456789abcdef";

/// 任意 method + Bearer + 可选 JSON body 的请求（tests/retired_ui.rs 同款）。
async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {BOOTSTRAP}"));
    if !body.is_empty() {
        b = b.header("content-type", "application/json");
    }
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

/// 建一条语义记忆并翻 active（REST save 恒落 pending；检索缺省面只见
/// active）。返回记忆 id。
async fn active_memory(app: &axum::Router) -> String {
    let resp = req(
        app,
        "POST",
        "/api/memories",
        r#"{"type":"semantic","body":"退役锁用的目标记忆正文"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建记忆应 201");
    let id = json_body(resp).await["id"]
        .as_str()
        .expect("建记忆响应应含 id")
        .to_string();
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "翻 active 应 200");
    id
}

/// 检索不落曝光事件（曝光日志已退役；检索结果面由检索用例承载）。
#[tokio::test]
async fn search_appends_no_exposure_event() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    active_memory(&app).await;
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E7%9B%AE%E6%A0%87%E8%AE%B0%E5%BF%86",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "检索应 200");
    let exposed = lt
        .store
        .list_events_by_kind(EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert!(
        exposed.is_empty(),
        "检索后不应有 memory.exposed 事件：{exposed:?}"
    );
}
