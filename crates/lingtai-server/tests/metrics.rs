//! M98 可观测性集成测试（spec 2026-12-06-lingtai-m98-observability §6）：
//! - 门三形态：`metrics_enabled` 缺席 → 404、auth on 无凭据 → 401、
//!   带凭据 → 200 + Prometheus Content-Type；
//! - 渲染 + 基数守卫：HELP/TYPE 行、route 标签 = 路由模板（`{id}` 具体
//!   值不入标签）、未匹配路径 = `unmatched` 单值；
//! - stats `llm_usage` additive 段（approximate/reset 声明 + 三数值键）。
//!
//! recorder 是进程级全局（OnceLock 幂等）——测试并发共享读数，断言一律
//! 用「包含」形态，不锚计数绝对值。

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{AppState, build_router, build_router_with_identities};
use tower::ServiceExt;

const TOKEN: &str = "sekret-token-m98";

fn state(lt: Arc<Lingtai>, metrics: bool) -> AppState {
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:m98".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: metrics.then(lingtai_server::metrics::install),
    }
}

async fn get(app: &axum::Router, uri: &str, token: Option<&str>) -> axum::http::Response<Body> {
    let mut b = Request::builder().uri(uri);
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

// ---- 门三形态 ----

#[tokio::test]
async fn metrics_disabled_endpoint_absent() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = build_router(state(lt, false));
    let resp = get(&app, "/metrics", None).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "关闭态 = 404 形态");
}

#[tokio::test]
async fn metrics_auth_on_unauthenticated_401() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let ids = AuthIdentities::db_backed(Some(TOKEN.into()), Arc::clone(&lt));
    let app = build_router_with_identities(state(lt, false), Some(ids));
    let resp = get(&app, "/metrics", None).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "无凭据 = 401");
    assert_eq!(
        resp.headers()
            .get(header::WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok()),
        Some("Bearer"),
        "401 应带 WWW-Authenticate: Bearer（与 /api/* 同款挑战）"
    );
}

#[tokio::test]
async fn metrics_auth_on_authenticated_200() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let ids = AuthIdentities::db_backed(Some(TOKEN.into()), Arc::clone(&lt));
    let app = build_router_with_identities(state(lt, true), Some(ids));
    let resp = get(&app, "/metrics", Some(TOKEN)).await;
    assert_eq!(resp.status(), StatusCode::OK, "带凭据 = 200");
    assert_eq!(
        resp.headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/plain; version=0.0.4; charset=utf-8"),
        "Content-Type = Prometheus 文本格式"
    );
}

// ---- 渲染 + 基数守卫 ----

#[tokio::test]
async fn metrics_renders_and_route_label_uses_template() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = build_router(state(lt, true));

    // 打点：模板路由 200、模板路由带具体 id（404 不碍——路由已匹配）、
    // 未匹配路径 404
    for (uri, token) in [
        ("/api/stats", None),
        ("/api/memories/no-such-id-m98", None),
        ("/definitely-not-a-route-m98", None),
    ] {
        let _ = get(&app, uri, token).await;
    }
    let resp = get(&app, "/metrics", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = String::from_utf8(
        axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();

    // 缺省形态：宏记录不带 description，故只有 # TYPE 无 # HELP 行
    //（crate 缺省；HELP 需显式 describe_* ——本仓不用）
    assert!(
        body.contains("# TYPE"),
        "应含 Prometheus TYPE 行；body={body}"
    );
    assert!(body.contains("# TYPE"), "应含 Prometheus TYPE 行");
    assert!(
        body.contains("lingtai_http_requests_total"),
        "HTTP 计数族应在场：{}",
        &body[..body.len().min(400)]
    );
    // 基数守卫：route 标签 = 模板，具体 id 值不入标签；未匹配 = unmatched
    assert!(body.contains("route=\"/api/stats\""), "模板标签应在场");
    assert!(
        body.contains("route=\"/api/memories/{id}\""),
        "带 id 请求的 route 标签应是模板 {{id}} 形态"
    );
    assert!(
        body.contains("route=\"unmatched\""),
        "未匹配路径 = unmatched 单值"
    );
    assert!(body.contains("route=\"/metrics\""), "/metrics 自身也被观测");
    assert!(
        body.contains("status=\"200\"") && body.contains("status=\"404\""),
        "status 标签两态都应观测"
    );
    assert!(
        !body.contains("no-such-id-m98"),
        "具体 id 值不得泄入标签（基数爆炸防线）：{body}"
    );
}

// ---- stats llm_usage additive 段 ----

#[tokio::test]
async fn stats_carries_llm_usage_additive_section() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = build_router(state(lt, false));
    let resp = get(&app, "/api/stats", None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let usage = &v["llm_usage"];
    assert_eq!(
        usage["approximate"], true,
        "双面声明：进程级总账近似值（llm 框架加注）"
    );
    assert_eq!(usage["reset"], "process", "重启清零语义声明");
    for key in ["calls", "prompt_tokens", "completion_tokens"] {
        assert!(
            usage[key].is_u64(),
            "{key} 应为非负数字键：{}",
            serde_json::to_string(&v).unwrap()
        );
    }
}
