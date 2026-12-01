//! Rust 版旧 UI 页面退役锁（2026-12-01 静态前端全量铺开后收口）。
//!
//! 静态版（static/html + static/js，REST 数据面）已覆盖的旧 Rust 版
//! 页面路由与 /ui/* 表单面全数摘线。本文件带超管凭证逐一断言 404
//!（排除 401 干扰，锁死「路由不存在」本身）防复活；行为等价面由各
//! REST 测试（memories / transcripts / handoffs / webhooks / users /
//! teams / acl / acl_matrix）+ static_ui 冒烟（静态资产在位）承载。
//!
//! 保留面（静态版未覆盖）：/graph、/graph/entities、/ui/export、
//! /ui/export/download——由 graph.rs / serve.rs 对应测试锁。

mod common;

use axum::body::Body;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use tower::ServiceExt;

const BOOTSTRAP: &str = "0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn retired_ui_routes_are_404_with_credential() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for path in [
        "/memories",
        "/memories/01AAAAAAAAAAAAAAAAAAAAAAAA",
        "/review",
        "/stats",
        "/acl",
        "/users",
        "/users/alice/tokens",
        "/project-team",
        "/teams",
        "/transcripts",
        "/transcripts/01AAAAAAAAAAAAAAAAAAAAAAAA",
        "/handoffs",
        "/handoffs/01AAAAAAAAAAAAAAAAAAAAAAAA",
        "/webhooks",
        "/ui/memories/01AAAAAAAAAAAAAAAAAAAAAAAA/edit",
        "/ui/memories/01AAAAAAAAAAAAAAAAAAAAAAAA/status",
        "/ui/memories/01AAAAAAAAAAAAAAAAAAAAAAAA/rollback",
        "/ui/acl/set",
        "/ui/acl/delete",
        "/ui/users/create",
        "/ui/users/alice/reset-token",
        "/ui/users/alice/set-admin",
        "/ui/users/alice/tokens/1/revoke",
        "/ui/users/alice/disable",
        "/ui/users/alice/enable",
        "/ui/users/alice/delete",
        "/ui/teams/set",
        "/ui/teams/delete",
        "/ui/teams/meta",
        "/ui/handoffs/01AAAAAAAAAAAAAAAAAAAAAAAA/accept",
        "/ui/handoffs/01AAAAAAAAAAAAAAAAAAAAAAAA/done",
        "/ui/handoffs/01AAAAAAAAAAAAAAAAAAAAAAAA/cancel",
        "/ui/handoffs/01AAAAAAAAAAAAAAAAAAAAAAAA/redirect",
        "/ui/handoffs/01AAAAAAAAAAAAAAAAAAAAAAAA/decline",
        "/ui/webhooks",
        "/ui/webhooks/1/toggle",
        "/ui/webhooks/1/delete",
        "/ui/webhooks/1/replay",
        "/ui/conflicts/1/resolve",
    ] {
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri(path)
                    .header("authorization", format!("Bearer {BOOTSTRAP}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "退役路由：{path}");
    }
}

#[tokio::test]
async fn retained_export_page_still_alive() {
    // /ui/export 静态版未覆盖，Rust 版保留（超管凭证 → 200）
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = app
        .oneshot(
            axum::http::Request::builder()
                .method("GET")
                .uri("/ui/export")
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "导出页保留");
}
