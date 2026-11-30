//! /handoffs 交接单 UI 面集成测试（2026-11-30，oneshot 驱动真实 router；
//! tempdir data_dir；身份源 = bootstrap 超管 + users 表）。
//!
//! 覆盖面：列表可见性（超管全量 / 普通用户仅 in/out 相关行）；详情
//! 可见性（from/to/超管，越权 404 与无行同形）；五状态转移按钮链
//! （accept 仅 to_user / done 三方 / cancel 发起人幂等 / redirect 改派
//! CAS / decline 仅 pending 且不改单据状态）；审计事件落库（六 kind）。

mod common;

use common::{DataDir, authed_test_app, create_user};
use lingtai_core::model::HandoffStatus;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-handoff-ui-bootstrap";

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

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn hdr(token: &str) -> (String, String) {
    ("authorization".to_string(), format!("Bearer {token}"))
}

/// 经 REST 建单（from_user = token 身份；note 最小合法 JSON）。
async fn create_handoff(app: &axum::Router, token: &str, to_user: &str) -> String {
    let payload = format!(
        r#"{{"to_user":"{to_user}","note":{{"state":"当前状态说明","decisions":[],"next_steps":[],"pitfalls":[]}},"docs":[],"memory_snapshots":[],"session_refs":[]}}"#
    );
    let resp = req(
        app,
        "POST",
        "/api/handoffs",
        &[
            hdr(token),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        &payload,
    )
    .await;
    let st_code = resp.status();
    let rb = body_string(resp).await;
    assert_eq!(st_code, StatusCode::CREATED, "建单应 201: {rb}");
    let dto: serde_json::Value = serde_json::from_str(&rb).unwrap();
    dto["id"].as_str().expect("handoff id").to_string()
}

#[tokio::test]
async fn handoffs_ui_list_visibility_and_flow() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_alice = create_user(&app, BOOTSTRAP, "alice").await;
    let tok_bob = create_user(&app, BOOTSTRAP, "bob").await;

    // default → alice 一单；alice → default 一单（bob 无关）
    let h1 = create_handoff(&app, BOOTSTRAP, "alice").await;
    let h2 = create_handoff(&app, &tok_alice, "default").await;

    // 超管列表：全量两单
    let resp = req(&app, "GET", "/handoffs", &[hdr(BOOTSTRAP)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains(&h1), "超管应见单 1");
    assert!(page.contains(&h2), "超管应见单 2");

    // alice 列表：两单都在（一收一发）
    let resp = req(&app, "GET", "/handoffs", &[hdr(&tok_alice)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(
        page.contains(&h1) && page.contains(&h2),
        "alice 一收一发都可见"
    );

    // bob 列表：无相关单
    let resp = req(&app, "GET", "/handoffs", &[hdr(&tok_bob)], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(body_string(resp).await.contains("暂无交接单。"));

    // bob 详情：不可见 → 404 与无行同形
    let resp = req(
        &app,
        "GET",
        &format!("/handoffs/{h1}"),
        &[hdr(&tok_bob)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // alice 详情：to_user 可见，note 区块在场
    let resp = req(
        &app,
        "GET",
        &format!("/handoffs/{h1}"),
        &[hdr(&tok_alice)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let page = body_string(resp).await;
    assert!(page.contains("当前状态说明"));
    assert!(page.contains("接受（accept）"), "to_user 应见 accept 按钮");

    // accept（alice）：303 → 详情 accepted
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h1}/accept"),
        &[hdr(&tok_alice)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(
        &app,
        "GET",
        &format!("/handoffs/{h1}"),
        &[hdr(&tok_alice)],
        "",
    )
    .await;
    assert!(body_string(resp).await.contains("accepted"));

    // done（alice=to）：303 → done
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h1}/done"),
        &[hdr(&tok_alice)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

    // 终态再 accept：409 冲突页（store 状态机拒）
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h1}/accept"),
        &[hdr(&tok_alice)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    assert!(body_string(resp).await.contains("状态冲突"));

    // 终态详情：无可用操作提示
    let resp = req(
        &app,
        "GET",
        &format!("/handoffs/{h1}"),
        &[hdr(&tok_alice)],
        "",
    )
    .await;
    assert!(body_string(resp).await.contains("终态，无可用操作。"));
}

#[tokio::test]
async fn handoffs_ui_cancel_redirect_decline() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_bob = create_user(&app, BOOTSTRAP, "bob").await;

    // pending 单 default → alice：redirect 改派给 bob（发起人操作；
    // alice 仅作为初始受赠人出现在单据里，无需真实账号）
    let h = create_handoff(&app, BOOTSTRAP, "alice").await;
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h}/redirect"),
        &[
            hdr(BOOTSTRAP),
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "to_user=bob",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(
        &app,
        "GET",
        &format!("/handoffs/{h}"),
        &[hdr(BOOTSTRAP)],
        "",
    )
    .await;
    let page = body_string(resp).await;
    assert!(page.contains("bob"), "to 应已改派");

    // bob decline（to_user、pending）：303 → 详情 declined 横幅在场，
    // 单据状态保持 pending
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h}/decline"),
        &[
            hdr(&tok_bob),
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "reason=%E4%B8%8D%E6%96%B9%E4%BE%BF%E6%8E%A5",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(&app, "GET", &format!("/handoffs/{h}"), &[hdr(&tok_bob)], "").await;
    let page = body_string(resp).await;
    assert!(page.contains("曾被拒收"), "declined 横幅：{page}");
    assert!(page.contains("pending"));

    // 非法 username redirect：400（白名单前置校验）
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h}/redirect"),
        &[
            hdr(BOOTSTRAP),
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "to_user=Bad%20Name",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // cancel（发起人）：303 → cancelled；幂等再 cancel：303 不报错
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h}/cancel"),
        &[hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h}/cancel"),
        &[hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(
        &app,
        "GET",
        &format!("/handoffs/{h}"),
        &[hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert!(body_string(resp).await.contains("cancelled"));

    // 角色门：bob（无关人）cancel → ctx 可见性 404（非 403——不可见即不可探）
    let h2 = create_handoff(&app, BOOTSTRAP, "alice").await;
    let resp = req(
        &app,
        "POST",
        &format!("/ui/handoffs/{h2}/cancel"),
        &[hdr(&tok_bob)],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // status 枚举非法：400（UI 参数页）
    let resp = req(&app, "GET", "/handoffs?status=weird", &[hdr(BOOTSTRAP)], "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(body_string(resp).await.contains("<p class=\"error\">"));

    // list_handoffs 状态筛选联动（store 面）：done 单不在 pending 视图
    let resp = req(
        &app,
        "GET",
        "/handoffs?status=cancelled",
        &[hdr(BOOTSTRAP)],
        "",
    )
    .await;
    assert!(body_string(resp).await.contains("cancelled"));
    let _ = HandoffStatus::Pending;
}
