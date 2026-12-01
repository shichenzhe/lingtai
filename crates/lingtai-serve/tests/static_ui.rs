//! 静态前端基建冒烟（2026-12-01 试点）：/static/{*path} 泛型静态服务 +
//! /app/teams 试点入口。防穿越（`..`/空段/白名单外字符）→ 404；content-type
//! 按扩展名；磁盘直读（本测试只锁路由与安全面，不锁内容——内容免编译
//! 迭代是设计目标，逐字节断言反而钉死迭代）。

mod common;

use common::{DataDir, authed_test_app};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-static-ui-bootstrap";

#[tokio::test]
async fn static_assets_routes_content_type_and_traversal_guard() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // app.css：200 + text/css（内嵌兜底恒在场——include_str!）
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/static/app.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("text/css; charset=utf-8")
    );

    // js / html：磁盘直读形态（源码树在场即 200 + 对应 content-type）
    for (path, ct) in [
        ("/static/js/api.js", "text/javascript; charset=utf-8"),
        ("/static/js/common.js", "text/javascript; charset=utf-8"),
        ("/static/js/teams.js", "text/javascript; charset=utf-8"),
        ("/static/js/memories.js", "text/javascript; charset=utf-8"),
        (
            "/static/js/transcripts.js",
            "text/javascript; charset=utf-8",
        ),
        ("/static/js/handoffs.js", "text/javascript; charset=utf-8"),
        ("/static/js/review.js", "text/javascript; charset=utf-8"),
        ("/static/js/users.js", "text/javascript; charset=utf-8"),
        ("/static/js/acl.js", "text/javascript; charset=utf-8"),
        ("/static/js/webhooks.js", "text/javascript; charset=utf-8"),
        ("/static/js/stats.js", "text/javascript; charset=utf-8"),
        ("/static/js/search.js", "text/javascript; charset=utf-8"),
        (
            "/static/js/memory-detail.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "/static/js/transcript-detail.js",
            "text/javascript; charset=utf-8",
        ),
        (
            "/static/js/handoff-detail.js",
            "text/javascript; charset=utf-8",
        ),
        ("/static/html/teams.html", "text/html; charset=utf-8"),
        ("/app/teams", "text/html; charset=utf-8"),
        ("/app/memories", "text/html; charset=utf-8"),
        ("/app/transcripts", "text/html; charset=utf-8"),
        ("/app/handoffs", "text/html; charset=utf-8"),
        ("/app/review", "text/html; charset=utf-8"),
        ("/app/users", "text/html; charset=utf-8"),
        ("/app/acl", "text/html; charset=utf-8"),
        ("/app/webhooks", "text/html; charset=utf-8"),
        ("/app/stats", "text/html; charset=utf-8"),
        ("/app/search", "text/html; charset=utf-8"),
        ("/app/memories/detail", "text/html; charset=utf-8"),
        ("/app/transcripts/detail", "text/html; charset=utf-8"),
        ("/app/handoffs/detail", "text/html; charset=utf-8"),
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some(ct),
            "{path}"
        );
    }

    // 防穿越：`..` 分量 / 白名单外字符（空格、反斜杠）→ 404（不出内容）
    for path in [
        "/static/../Cargo.toml",
        "/static/js/../../src/lib.rs",
        "/static/app%20.css",
        "/static/js/%5capi.js",
    ] {
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
    }
}
