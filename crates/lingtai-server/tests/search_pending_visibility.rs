//! 检索面的 Pending 可见性钉（R-B15-1 缺省面 + 第二轮清账 ② 的端到端锁）：
//! Agent 检索面（REST `/api/search`、MCP `memory_search` / 直连）缺省只回
//! Active——待审行在人审通过前对写入它的 Agent 自己也不可见；管理面（列
//! 表端点）显式查 Pending 不受影响。夹具沿无鉴权 `build_router(state)`
//! 装配形态（tests/search_recency.rs 同款）。

mod common;

use common::DataDir;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use lingtai_mcp::{DirectBackend, MemServer, MemoryBackend};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

async fn req(app: &axum::Router, uri: &str) -> axum::http::Response<Body> {
    let b = Request::builder().method("GET").uri(uri);
    app.clone()
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn nm(body: &str, status: MemoryStatus) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:default".into(),
        title: None,
        body: body.into(),
        confidence: 0.6,
        status,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

async fn fixture() -> (common::DataDir, Arc<Lingtai>, axum::Router) {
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
    (dir, lt, app)
}

/// 同查询词的 Active 与 Pending 两行：REST `/api/search` 只回 Active 行；
/// `/api/search` 的 wire 上没有 status 参数（Agent 检索面不存在显式
/// pending 口）；管理面 `GET /api/memories?status=pending` 照常列出该行
/// （审核页走列表端点，不受检索面缺省影响）。
#[tokio::test]
async fn rest_search_does_not_return_pending_and_review_list_still_does() {
    let (_dir, lt, app) = fixture().await;
    let a = lt
        .add(nm("quartzflux 活跃行正文中独有词", MemoryStatus::Active))
        .await
        .unwrap();
    let p = lt
        .add(nm("quartzflux 待审行正文中独有词", MemoryStatus::Pending))
        .await
        .unwrap();

    let resp = req(&app, "/api/search?q=quartzflux").await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let d = json_body(resp).await;
    let ids: Vec<&str> = d["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].as_str().unwrap())
        .collect();
    assert!(
        ids.contains(&a.id.as_str()),
        "Active 行照常可见（实际 {ids:?}）"
    );
    assert!(
        !ids.contains(&p.id.as_str()),
        "Pending 行对 Agent 检索面不可见（实际 {ids:?}）"
    );

    let resp = req(&app, "/api/memories?status=pending").await;
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let d = json_body(resp).await;
    let listed = d.to_string();
    assert!(
        listed.contains(&p.id),
        "管理面列表面照常可见 Pending 行（审核页数据面）"
    );
}

/// 直连形态同规则：`DirectBackend::search`（MCP `memory_search` 的进程内
/// 直调形态）对 Pending 行不命中——wire 上没有 status 键，归一恒
/// {Active}。
#[tokio::test]
async fn direct_search_does_not_return_pending() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    lt.add(nm("cobaltrun 直连活跃行", MemoryStatus::Active))
        .await
        .unwrap();
    lt.add(nm("cobaltrun 直连待审行", MemoryStatus::Pending))
        .await
        .unwrap();
    let backend = DirectBackend::with_defaults(Arc::clone(&lt));
    let resp = backend.search("cobaltrun", None, None).await.unwrap();
    let ids: Vec<String> = resp.hits.iter().map(|h| h.id.clone()).collect();
    assert_eq!(ids.len(), 1, "只回 Active 行（实际 {ids:?}）");
}
