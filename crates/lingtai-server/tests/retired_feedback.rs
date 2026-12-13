//! 反馈线退役锁：检索不再落曝光事件；REST 反馈采集面摘线后带凭证逐一
//! 断言 404（防复活，MCP 工具面的清单锁在 lingtai-mcp）；`/api/stats`
//! 不再有反馈观测段，失效摘要的 `by_feedback`（历史读数）仍在。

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

/// 反馈采集面摘线：带凭证断言路由层的 404（排除 401 干扰）。应用层的
/// 「目标不存在」404 带 JSON `error` 体，路由层的 404 响应体为空——由此
/// 区分，原样复活路由不会假绿。
#[tokio::test]
async fn feedback_routes_are_404_with_credential() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for (method, uri, body) in [
        (
            "POST",
            "/api/feedback",
            r#"{"memory_id":"01AAAAAAAAAAAAAAAAAAAAAAAA","signal":"adopted"}"#,
        ),
        ("GET", "/api/feedback/summary", ""),
    ] {
        let resp = req(&app, method, uri, body).await;
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri} 应已摘线");
        assert!(
            bytes.is_empty(),
            "{method} {uri} 应是路由层的 404（空响应体），实际：{}",
            String::from_utf8_lossy(&bytes)
        );
    }
}

/// `/api/stats` 的反馈观测段随反馈线退役；失效摘要的 `by_feedback` 是对
/// 历史事件的回溯读数，与其余四键一起保留。
#[tokio::test]
async fn stats_drops_feedback_segment_but_keeps_by_feedback() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = req(&app, "GET", "/api/stats", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("feedback").is_none(), "stats 不应有 feedback 段");
    assert!(
        v["auto_review"].get("feedback_rejected").is_none(),
        "auto_review 不应有 feedback_rejected"
    );
    let inval = v["invalidation"].as_object().expect("invalidation 段在场");
    for key in [
        "auto_invalidated",
        "by_decay",
        "by_feedback",
        "by_audit",
        "vetoed",
    ] {
        assert!(inval.contains_key(key), "invalidation 段应含 {key}");
    }
}
