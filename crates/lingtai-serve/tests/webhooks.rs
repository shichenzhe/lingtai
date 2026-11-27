//! M64 webhook 订阅管理面 REST（spec §3）：CRUD 全链 + 校验/门/脱敏/
//! audit。夹具沿 tests/feedback.rs（authed_test_app 生产形态 + oneshot；
//! bootstrap 超管经 POST /api/users 建普通用户验管理门）。audit 核对走
//! `lt.store.list_events_by_kind`（payload **永不含 secret**——事件会经
//! webhook 外发，泄漏面倍增）。

mod common;

use common::authed_test_app;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::Lingtai;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-m64-bootstrap";

/// 数据目录守卫（tests/feedback.rs 同款：tantivy 收尾线程异步，小步重试）。
struct DataDir {
    inner: Option<tempfile::TempDir>,
}

impl DataDir {
    fn new() -> DataDir {
        DataDir {
            inner: Some(tempfile::tempdir().unwrap()),
        }
    }
    fn path(&self) -> &std::path::Path {
        self.inner.as_ref().unwrap().path()
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let p = self.inner.take().unwrap().keep();
        for attempt in 0..40 {
            match std::fs::remove_dir_all(&p) {
                Ok(()) => return,
                Err(e) if attempt == 39 => {
                    eprintln!("DataDir 清理 40 次重试后仍失败（{e}）：{p:?}")
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(25)),
            }
        }
    }
}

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

async fn create_user_via_api(app: &axum::Router, username: &str, is_admin: bool) -> String {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        &format!(r#"{{"username":"{username}","is_admin":{is_admin}}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    json_body(resp).await["token"]
        .as_str()
        .expect("建号响应应含 token")
        .to_string()
}

/// CRUD 全链：创建（secret 一次性可见）→ 列表脱敏 → 部分更新 → 删除
/// 404 收口；audit created 事件 payload 无 secret。
#[tokio::test]
async fn webhook_crud_secret_masking_and_audit() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 创建：secret 服务端生成、响应全量可见（唯一一次）+ secret_tail
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/webhooks",
        r#"{"url":"http://hooks.example/lingtai","kinds":["handoff.*","memory.feedback"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "创建应 201");
    let created = json_body(resp).await;
    let id = created["id"].as_str().unwrap().to_string();
    let secret = created["secret"].as_str().unwrap().to_string();
    assert!(secret.len() >= 32, "服务端生成 32 字节 hex: {secret}");
    assert!(
        created["secret_tail"]
            .as_str()
            .is_some_and(|t| secret.ends_with(t) && t.len() == 4),
        "secret_tail = 尾 4 位"
    );
    assert_eq!(created["enabled"], true);
    assert_eq!(
        created["kinds"],
        serde_json::json!(["handoff.*", "memory.feedback"])
    );

    // 列表：无全量 secret 键、secret_tail 尾 4
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let list = json_body(resp).await;
    let arr = list.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], id.as_str());
    assert!(arr[0].get("secret").is_none(), "列表不回全量 secret");
    assert_eq!(arr[0]["secret_tail"], created["secret_tail"]);

    // 部分更新：kinds + enabled（url None 不动）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/webhooks/{id}"),
        r#"{"kinds":["memories.*"],"enabled":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let updated = json_body(resp).await;
    assert_eq!(updated["enabled"], false);
    assert_eq!(updated["kinds"], serde_json::json!(["memories.*"]));
    assert_eq!(
        updated["url"], "http://hooks.example/lingtai",
        "None 字段不动"
    );

    // PATCH 不存在行 → 404
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/webhooks/01NOPE",
        r#"{"enabled":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // audit：webhook.created 落库且 payload 无 secret
    let events = lt
        .store
        .list_events_by_kind("webhook.created", 10)
        .await
        .unwrap();
    assert!(!events.is_empty(), "audit 事件落库");
    let raw = events[0].payload.to_string();
    assert!(raw.contains("hooks.example"), "payload 含 url: {raw}");
    assert!(!raw.contains(&secret), "payload 永不含 secret: {raw}");
    let updated_events = lt
        .store
        .list_events_by_kind("webhook.updated", 10)
        .await
        .unwrap();
    assert!(!updated_events.is_empty(), "updated audit 落库");

    // 删除：204 → 再删 404 → 列表空
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        &format!("/api/webhooks/{id}"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        &format!("/api/webhooks/{id}"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    let list = json_body(resp).await;
    assert_eq!(list.as_array().unwrap().len(), 0);
    let deleted_events = lt
        .store
        .list_events_by_kind("webhook.deleted", 10)
        .await
        .unwrap();
    assert!(!deleted_events.is_empty(), "deleted audit 落库");
}

/// 校验面：url scheme / kinds 空条目 / 弱 secret 显式提供 → 400。
#[tokio::test]
async fn webhook_validation_rejects_bad_inputs() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    for (body, why) in [
        (r#"{"url":"ftp://x.example/h"}"#, "非 http(s) scheme"),
        (r#"{"url":""}"#, "空 url"),
        (
            r#"{"url":"http://a.example/h","kinds":[""]}"#,
            "kinds 空条目",
        ),
        (
            r#"{"url":"http://a.example/h","secret":"short"}"#,
            "弱 secret",
        ),
    ] {
        let resp = bearer(&app, BOOTSTRAP, "POST", "/api/webhooks", body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{why} 应 400");
    }
    // 显式给足长 secret → 201（尊重用户密钥）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/webhooks",
        r#"{"url":"http://a.example/h","secret":"user-provided-32-byte-secret!!"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let created = json_body(resp).await;
    assert_eq!(created["secret"], "user-provided-32-byte-secret!!");
}

/// 管理门：多用户形态普通用户 403（users 族同门）；bootstrap 超管放行。
#[tokio::test]
async fn webhook_management_gate_blocks_non_admin() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let pleb = create_user_via_api(&app, "m64pleb", false).await;

    for (method, uri, body) in [
        ("GET", "/api/webhooks", ""),
        ("POST", "/api/webhooks", r#"{"url":"http://x.example/h"}"#),
        ("PATCH", "/api/webhooks/01X", r#"{"enabled":false}"#),
        ("DELETE", "/api/webhooks/01X", ""),
    ] {
        let resp = bearer(&app, &pleb, method, uri, body).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "普通用户 {method} {uri} 应 403"
        );
    }
    // bootstrap 超管面照常
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
}

/// 零漂移面：无订阅时 `/api/webhooks` 空列表（新路由对既有部署 additive）。
#[tokio::test]
async fn webhook_empty_list_on_fresh_deploy() {
    let dir = DataDir::new();
    let (app, _lt): (axum::Router, Arc<Lingtai>) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/webhooks", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(json_body(resp).await, serde_json::json!([]));
}
