//! 记忆边图谱退役锁：`GET /api/graph` 与 `/app/graph` 带凭证断言 404、
//! `/api/system/config` 无 `neo4j_password` 键（防复活）；实体图谱的
//! `GET /api/graph/entities` 不改名，行为由 tests/entities_graph.rs 承载。

mod common;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use tower::ServiceExt;

const BOOTSTRAP: &str = "0123456789abcdef0123456789abcdef";

/// 带 Bearer 凭证的请求（任意 method；tests/retired_feedback.rs 同款）。
async fn req(app: &axum::Router, method: &str, uri: &str) -> axum::http::Response<Body> {
    app.clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
}

/// 记忆图谱邻域面摘线：带凭证断言路由层的 404 且响应体为空（应用层的
/// 「目标不存在」404 带 JSON `error` 体——原样复活路由不会假绿）。
#[tokio::test]
async fn api_graph_route_is_404_with_credential() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for uri in [
        "/api/graph",
        "/api/graph?seed=01AAAAAAAAAAAAAAAAAAAAAAAA&hops=1",
    ] {
        let resp = req(&app, "GET", uri).await;
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {uri} 应已摘线");
        assert!(
            bytes.is_empty(),
            "GET {uri} 应是路由层的 404（空响应体），实际：{}",
            String::from_utf8_lossy(&bytes)
        );
    }
}

/// `/app/graph` 页退役：壳页删除后由 `/app/{*path}` 的缺文件分支答 404
/// （服务端 not_found，不是前端的未知路径处理）。
#[tokio::test]
async fn app_graph_page_is_404() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = req(&app, "GET", "/app/graph").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "/app/graph 应已摘线");
}

/// `/api/system/config` 的密钥位随 Neo4j 连接参数退役：`auth.secrets`
/// 不再有 `neo4j_password` 键（删键而非恒 false——读图能区分「未配」与
/// 「已退役」）。
#[tokio::test]
async fn system_config_drops_neo4j_password_flag() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = req(&app, "GET", "/api/system/config").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        v["auth"]["secrets"].get("neo4j_password").is_none(),
        "secrets 不应有 neo4j_password：{}",
        v["auth"]["secrets"]
    );
}
