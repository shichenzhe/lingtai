//! 检索低置信元信号（thin → 响应 `retrieval` additive 键）。
//! 夹具沿无鉴权 `build_router(state)` 装配形态（tests/proposals.rs 同款）。

mod common;

use common::DataDir;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use tower::ServiceExt;

/// 任意 method + 头（owned）+ body 的请求（tests/users.rs 同款）。
async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(k.as_str(), v.as_str());
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

/// Bearer token + JSON body 请求（有 body 自动补 content-type）。
async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut headers = vec![("authorization".to_string(), format!("Bearer {token}"))];
    if !body.is_empty() {
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }
    req(app, method, uri, &headers, body).await
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// 建语义记忆（scope None = 调用者本人 personal 缺省）。
async fn make_memory(app: &axum::Router, token: &str, scope: Option<&str>) -> String {
    let body = match scope {
        Some(s) => {
            format!(r#"{{"type":"semantic","body":"低置信提示用例的目标记忆正文","scope":"{s}"}}"#)
        }
        None => r#"{"type":"semantic","body":"低置信提示用例的目标记忆正文"}"#.to_string(),
    };
    let resp = bearer(app, token, "POST", "/api/memories", &body).await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建目标记忆应 201");
    json_body(resp).await["id"]
        .as_str()
        .expect("建记忆响应应含 id")
        .to_string()
}

/// 低置信元信号：thin 判据（返回 < 3）→ 响应 retrieval additive 键在场。
#[tokio::test]
async fn search_thin_hits_carry_retrieval_hint() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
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
    let t = make_memory(&app, "", None).await;
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{t}/status"),
        &[("content-type".to_string(), "application/json".to_string())],
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // 冷僻查询：零/极少命中 → thin
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E9%9D%9E%E5%B8%B8%E8%A7%81zzzqq",
        &[],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let r = v["retrieval"].as_object().expect("thin → retrieval 键在场");
    assert_eq!(r["hint"], "low");
    assert_eq!(r["reasons"][0], "thin");
    assert_eq!(r["suggestion"], "rephrase-or-graph");
}
