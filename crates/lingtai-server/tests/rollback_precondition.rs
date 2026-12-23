//! 回滚端点的前置条件与终局守卫（规格 2026-12-23-rollback-precondition §二-5）：已应用的
//! 提案行经 REST 回到非归档态 → 422、行与链不动、目标行不动；过期的链上最新快照号 → 409、
//! 什么都不写，相符 → 200；畸形 body 与负数 → 400，空 body 与 `{}` → 200。
mod common;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-n21-bootstrap";

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    req_as(app, BOOTSTRAP, method, uri, body).await
}

/// 以给定 token 发请求（非空 body 自动补 content-type；空 token 不带凭证）。
async fn req_as(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if !token.is_empty() {
        // 空 token = 不带凭证（未认证的请求）
        b = b.header("authorization", format!("Bearer {token}"));
    }
    if !body.is_empty() {
        b = b.header("content-type", "application/json");
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn text(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn json(resp: axum::http::Response<Body>) -> serde_json::Value {
    serde_json::from_str(&text(resp).await).unwrap()
}

/// 建 semantic 记忆并经状态面批准为 active（REST save 恒落 pending）。
async fn make_active(app: &axum::Router, body: &str) -> String {
    let resp = req(
        app,
        "POST",
        "/api/memories",
        &format!(r#"{{"type":"semantic","body":"{body}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建记忆应 201");
    let id = json(resp).await["id"].as_str().unwrap().to_string();
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "批准转 active 应 200");
    id
}

async fn archive(app: &axum::Router, id: &str) {
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"archived","reason":"人工归档"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "归档应 200");
}

async fn versions(app: &axum::Router, id: &str) -> Vec<serde_json::Value> {
    json(req(app, "GET", &format!("/api/memories/{id}/versions"), "").await)
        .await
        .as_array()
        .cloned()
        .unwrap()
}

async fn rollback(
    app: &axum::Router,
    id: &str,
    version_no: u32,
    body: &str,
) -> (StatusCode, String) {
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{id}/rollback/{version_no}"),
        body,
    )
    .await;
    let status = resp.status();
    (status, text(resp).await)
}

/// 归档后在详情页改过一次标题的普通行：链上三条（v1 = 批准前的待审行、v2 = 归档前的
/// active 行、v3 = 编辑前的归档行）。
async fn archived_with_post_archive_edit(app: &axum::Router) -> String {
    let m = make_active(app, "回滚前置条件的夹具正文，长度足够通过校验").await;
    archive(app, &m).await;
    let resp = req(
        app,
        "PATCH",
        &format!("/api/memories/{m}"),
        r#"{"title":"归档后改的标题"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "归档后编辑应 200");
    assert_eq!(versions(app, &m).await.len(), 3, "夹具：链上三条");
    m
}

#[tokio::test]
async fn rollback_endpoint_refuses_to_revive_an_applied_proposal_with_422() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let target = make_active(&app, "终局守卫的夹具：目标行的原始正文").await;
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{target}/edit-proposal"),
        r#"{"body":"终局守卫的夹具：提案要写进目标的正文"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "提案应 200");
    let pid = json(resp).await["id"].as_str().unwrap().to_string();
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "批准提案应 200（已应用）");
    let chain = versions(&app, &pid).await;
    assert_eq!(
        (chain.len(), chain[0]["reason"].as_str()),
        (1, Some("proposal applied")),
        "夹具：提案行链上恰一条应用快照"
    );
    let target_after_apply =
        json(req(&app, "GET", &format!("/api/memories/{target}"), "").await).await;

    // 不带前置条件：终局守卫不是可选的
    let (status, body) = rollback(&app, &pid, 1, "").await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "回到应用快照应 422：{body}"
    );
    assert!(
        body.contains("was already applied")
            && body.contains(&pid)
            && body.contains("new proposal"),
        "422 文案点名提案行与「要再改就新提一条」：{body}"
    );
    // 期望值相符：仍答终局守卫
    let (status, body) = rollback(&app, &pid, 1, r#"{"expected_latest_version":1}"#).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "期望值相符应 422：{body}"
    );
    // 视图过期：先答 409，让调用方重读
    let (status, body) = rollback(&app, &pid, 1, r#"{"expected_latest_version":9}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "视图过期应先答 409：{body}");
    assert!(body.contains("expected 9"), "409 文案带期望值：{body}");

    let row = json(req(&app, "GET", &format!("/api/memories/{pid}"), "").await).await;
    assert_eq!(row["status"], "archived", "提案行仍是归档态");
    assert_eq!(row["proposal_kind"], "edit", "指针还在");
    assert_eq!(versions(&app, &pid).await.len(), 1, "提案行的版本链不动");
    let target_now = json(req(&app, "GET", &format!("/api/memories/{target}"), "").await).await;
    assert_eq!(target_now["body"], target_after_apply["body"], "目标行不动");
}

#[tokio::test]
async fn rollback_endpoint_answers_409_on_a_stale_latest_version_and_writes_nothing() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let m = archived_with_post_archive_edit(&app).await;

    // 过期：声明的仍是编辑之前那条链的最新号
    let (status, body) = rollback(&app, &m, 1, r#"{"expected_latest_version":2}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "过期的期望值应 409：{body}");
    assert!(
        body.contains(&m) && body.contains("latest version is 3, expected 2"),
        "409 文案带实得值与期望值：{body}"
    );
    assert_eq!(versions(&app, &m).await.len(), 3, "被拒的回滚不进链");
    let row = json(req(&app, "GET", &format!("/api/memories/{m}"), "").await).await;
    assert_eq!(
        (row["status"].as_str(), row["title"].as_str()),
        (Some("archived"), Some("归档后改的标题")),
        "被拒的回滚不动行"
    );

    // 相符：回滚照常
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{m}/rollback/2"),
        r#"{"expected_latest_version":3}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "期望值相符应 200");
    let out = json(resp).await;
    assert_eq!(out["status"], "active", "回到归档前");
    assert_ne!(out["title"], "归档后改的标题", "归档后的编辑被撤回");
    assert_eq!(versions(&app, &m).await.len(), 4, "回滚自己进链");

    // 空请求体：不带前置条件，既有调用方的行为不变
    let (status, body) = rollback(&app, &m, 4, "").await;
    assert_eq!(status, StatusCode::OK, "空 body 照常回滚：{body}");
}

#[tokio::test]
async fn rollback_endpoint_rejects_a_malformed_or_negative_latest_version() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let m = archived_with_post_archive_edit(&app).await;
    // 畸形 body：不静默当成「不带键」放过。键值为 null 与键缺席同义、序列形态与对象同义——
    // 都是 serde 的缺省，与其余带结构体请求体的面一致（沿 expected_target_pinned 的先例）
    for (body, mark) in [
        (
            r#"{"expected_latest_version":"abc"}"#,
            "invalid rollback body",
        ),
        (
            r#"{"expected_latest_version":1.5}"#,
            "invalid rollback body",
        ),
        ("null", "invalid rollback body"),
        ("not json", "invalid rollback body"),
        // 负数：请求写错了，不是视图过期
        (
            r#"{"expected_latest_version":-1}"#,
            "must be a version number",
        ),
    ] {
        let (status, text) = rollback(&app, &m, 1, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} 应 400：{text}");
        assert!(
            text.contains(mark),
            "{body} 的 400 文案应含 {mark:?}：{text}"
        );
    }
    assert_eq!(versions(&app, &m).await.len(), 3, "400 的请求什么都不写");
    let row = json(req(&app, "GET", &format!("/api/memories/{m}"), "").await).await;
    assert_eq!(row["status"], "archived", "行不动");

    // `{}`：等于不带前置条件
    let m2 = make_active(&app, "空对象请求体的夹具正文，长度足够通过校验").await;
    archive(&app, &m2).await;
    let (status, text) = rollback(&app, &m2, 1, "{}").await;
    assert_eq!(status, StatusCode::OK, "{{}} 照常回滚：{text}");
    // 未知键沿 serde 缺省忽略；期望值相符（批准、归档各落一条，链上最新是 v2）则回滚
    let m3 = make_active(&app, "未知键请求体的夹具正文，长度足够通过校验").await;
    archive(&app, &m3).await;
    assert_eq!(versions(&app, &m3).await.len(), 2, "夹具：链上两条");
    let (status, text) =
        rollback(&app, &m3, 1, r#"{"expected_latest_version":2,"note":"x"}"#).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "未知键忽略、期望值相符则回滚：{text}"
    );
}

/// 判定次序：鉴权门先于请求体解析——越权者拿到 403 而不是 400（请求体形态差异不另开响应面）；
/// 缺 id 的 404 由服务层给，排在解析之后。超限体例外：提取器在进 handler 之前答 413——先于这道角色门（见 413 那条）。
#[tokio::test]
async fn rollback_endpoint_checks_access_before_parsing_the_body() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let m = archived_with_post_archive_edit(&app).await;

    // bob 不是管理员：回滚是裁决级操作——能通过提取器的畸形请求体不改变他拿到的应答
    let bob = common::create_user(&app, BOOTSTRAP, "bob").await;
    let resp = req_as(
        &app,
        &bob,
        "POST",
        &format!("/api/memories/{m}/rollback/1"),
        "not json",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "越权者拿到 403（鉴权门先于请求体解析）"
    );
    assert_eq!(versions(&app, &m).await.len(), 3, "越权者的请求什么都不写");

    // 缺 id：畸形请求体答 400（解析先于服务层的 NotFound）
    let (status, text) = rollback(&app, "01NOSUCHMEMORY00000000000000", 1, "not json").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "缺 id 的畸形请求体答 400：{text}"
    );
}

/// 超限请求体：回滚路由现在读 body，受框架缺省上限（axum `DefaultBodyLimit`，2 MiB）约束——超限答 413，
/// 不当成「不带键」放过、不回滚（批前该路由不读 body，超限体照常回滚）。413 由提取器在进 handler 之前
/// 给出、先于 handler 里的角色门——非管理员同答 413；未认证的仍被鉴权中间件答 401。
#[tokio::test]
async fn rollback_endpoint_answers_413_to_an_oversized_body_and_rolls_nothing_back() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let m = archived_with_post_archive_edit(&app).await;
    let big = format!(r#"{{"note":"{}"}}"#, "x".repeat(3 * 1024 * 1024));
    let (status, text) = rollback(&app, &m, 1, &big).await;
    assert_eq!(
        status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "超限请求体应 413：{text}"
    );
    assert_eq!(versions(&app, &m).await.len(), 3, "413 的请求什么都不写");
    let row = json(req(&app, "GET", &format!("/api/memories/{m}"), "").await).await;
    assert_eq!(row["status"], "archived", "行不动");

    // 超限体由 Bytes 提取器在进 handler 之前拒收——handler 里的角色门还没跑：非管理员拿到的也是 413，
    // 不在「403 → 400 → 404」这个次序里（与其余带请求体的端点同形）
    let bob = common::create_user(&app, BOOTSTRAP, "bob").await;
    let resp = req_as(
        &app,
        &bob,
        "POST",
        &format!("/api/memories/{m}/rollback/1"),
        &big,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::PAYLOAD_TOO_LARGE,
        "非管理员的超限请求体也是 413（提取器先于 handler）"
    );
    assert_eq!(
        versions(&app, &m).await.len(),
        3,
        "非管理员的请求什么都不写"
    );

    // 未认证的超限请求体：鉴权中间件挂在 handler 之外，先于提取器——「413 先于鉴权门」说的是
    // handler 里的角色门，认证层不在其内
    let resp = req_as(
        &app,
        "",
        "POST",
        &format!("/api/memories/{m}/rollback/1"),
        &big,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "未认证的超限请求体答 401（鉴权中间件先于提取器）"
    );
}
