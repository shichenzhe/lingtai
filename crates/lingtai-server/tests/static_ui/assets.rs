//! 静态资产路由：泛型静态服务的内容类型与防穿越守卫。

use super::support::{BOOTSTRAP, body_string};
use crate::common::{DataDir, authed_test_app};
use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

#[tokio::test]
async fn static_assets_routes_content_type_and_traversal_guard() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 根路径旧样式表只服务过服务端渲染的 OAuth 同意页——同意页迁入静态
    // 工作台后一并摘线：404，防复活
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
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "旧 app.css 应已摘线");

    // vendored 资产（体积最大的一件）：同样原样服务
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/static/js/vendor/cytoscape.min.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        body_string(resp).await,
        std::fs::read_to_string("static/js/vendor/cytoscape.min.js").unwrap(),
        "cytoscape 应原样服务"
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
        ("/static/js/audit.js", "text/javascript; charset=utf-8"),
        ("/static/js/system.js", "text/javascript; charset=utf-8"),
        ("/static/js/settings.js", "text/javascript; charset=utf-8"),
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
        ("/app/export", "text/html; charset=utf-8"),
        ("/app/oauth/consent", "text/html; charset=utf-8"),
        (
            "/static/js/oauth-consent.js",
            "text/javascript; charset=utf-8",
        ),
        ("/app/teams", "text/html; charset=utf-8"),
        ("/app/memories", "text/html; charset=utf-8"),
        ("/app/transcripts", "text/html; charset=utf-8"),
        ("/app/handoffs", "text/html; charset=utf-8"),
        ("/app/review", "text/html; charset=utf-8"),
        ("/app/users", "text/html; charset=utf-8"),
        ("/app/acl", "text/html; charset=utf-8"),
        ("/app/webhooks", "text/html; charset=utf-8"),
        ("/app/stats", "text/html; charset=utf-8"),
        ("/app/settings", "text/html; charset=utf-8"),
        ("/app/search", "text/html; charset=utf-8"),
        ("/app/audit", "text/html; charset=utf-8"),
        ("/app/system", "text/html; charset=utf-8"),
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

// ---- M97 Task 4：壳页服务端 lang/title 替换（cookie lt-lang 精确优先 →
// Accept-Language q 协商 → 缺省 zh；zh 路径字节级零漂移） ----
