//! 批准面的「已应用」守卫（规格 2026-12-23-apply-applied-guard §二）：链上有应用快照、状态列却
//! 回到 pending 的提案行（批 N 二十一级落地前经 REST 回到在途的存量）再被批准 → 422，行与链
//! 不动、目标不动、不落 applied 事件；批量面逐条 `illegal_transition`；驳回是出路。
mod common;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED;
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-n22-bootstrap";
/// 守卫的文案标记；回滚守卫那条文案的标记——两条不得混用。
const REAPPLY_MARK: &str = "cannot be applied again";
const ROLLBACK_MARK: &str = "cannot be rolled back";

async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {BOOTSTRAP}"));
    if !body.is_empty() {
        b = b.header("content-type", "application/json");
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn json(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn text(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 建 semantic 行（REST save 落 pending）。
async fn make_row(app: &axum::Router, body: &str) -> String {
    let resp = req(
        app,
        "POST",
        "/api/memories",
        &format!(r#"{{"type":"semantic","body":"{body}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建记忆应 201");
    json(resp).await["id"].as_str().unwrap().to_string()
}

/// 建 active 目标（提案只作用于 active 目标）。
async fn make_active(app: &axum::Router, body: &str) -> String {
    let id = make_row(app, body).await;
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "目标批准转 active 应 200");
    id
}

async fn propose_edit(app: &axum::Router, target: &str, body: &str) -> String {
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{target}/edit-proposal"),
        &format!(r#"{{"body":"{body}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "提案应 200");
    json(resp).await["id"].as_str().unwrap().to_string()
}

async fn propose_deprecate(app: &axum::Router, target: &str, reason: &str) -> String {
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{target}/deprecate-proposal"),
        &format!(r#"{{"reason":"{reason}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "下线提案应 200");
    json(resp).await["id"].as_str().unwrap().to_string()
}

async fn approve(app: &axum::Router, id: &str, body: &str) -> axum::http::Response<Body> {
    req(
        app,
        "POST",
        &format!("/api/memories/{id}/status"),
        &format!(r#"{{"status":"active"{body}}}"#),
    )
    .await
}

/// 批准并取回（状态码，正文）——断言两样都要时用。
async fn approve_status(app: &axum::Router, id: &str, extra: &str) -> (StatusCode, String) {
    let resp = approve(app, id, extra).await;
    let status = resp.status();
    (status, text(resp).await)
}

async fn row(app: &axum::Router, id: &str) -> serde_json::Value {
    json(req(app, "GET", &format!("/api/memories/{id}"), "").await).await
}

async fn versions(app: &axum::Router, id: &str) -> Vec<serde_json::Value> {
    json(req(app, "GET", &format!("/api/memories/{id}/versions"), "").await)
        .await
        .as_array()
        .unwrap()
        .clone()
}

/// 直改库把一条归档的提案行翻回 pending——批 N 二十一级落地前经 REST 回到在途的行就是这个
/// 形态（写面上现在没有这条路：回滚守卫拒、通用状态路径拒 `archived → X`）。
fn revive(dir: &DataDir, id: &str) {
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    let n = conn
        .execute(
            "UPDATE memories SET status = 'pending' WHERE id = ?1",
            rusqlite::params![id],
        )
        .unwrap();
    assert_eq!(n, 1, "夹具：恰翻回一行");
}

/// 夹具：active 目标 → edit 提案 → 批准（提案行归档、链上恰一条应用快照）→ 翻回 pending；
/// 返回（提案 id，目标 id，应用后的目标行）。
async fn revived_edit_proposal(
    dir: &DataDir,
    app: &axum::Router,
) -> (String, String, serde_json::Value) {
    let t = make_active(app, "已应用守卫的夹具：目标行的原始正文，长度足够通过校验").await;
    let pid = propose_edit(app, &t, "已应用守卫的夹具：提案要写进目标的正文，长度足够").await;
    let resp = approve(app, &pid, "").await;
    assert_eq!(resp.status(), StatusCode::OK, "批准提案应 200（已应用）");
    let chain = versions(app, &pid).await;
    assert_eq!(
        (chain.len(), chain[0]["reason"].as_str()),
        (1, Some(PROPOSAL_ROW_ARCHIVED)),
        "夹具：提案行链上恰一条应用快照"
    );
    let target_after_apply = row(app, &t).await;
    revive(dir, &pid);
    let v = row(app, &pid).await;
    assert_eq!(v["status"], "pending", "夹具：提案行回到在途");
    (pid, t, target_after_apply)
}

fn assert_reapply_body(body: &str, pid: &str) {
    assert!(
        body.contains(REAPPLY_MARK) && body.contains(pid) && body.contains("new proposal"),
        "422 文案点名提案行、不能再批准与「要再改就新提一条」：{body}"
    );
    assert!(
        !body.contains(ROLLBACK_MARK),
        "不得答回滚守卫那条文案：{body}"
    );
}

/// 单条面：再批准 422（带不带置顶期望键都一样），提案行 / 链 / 目标行不动，不落 applied 事件。
#[tokio::test]
async fn approving_a_revived_applied_proposal_answers_422_and_writes_nothing() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let (pid, t, target_after_apply) = revived_edit_proposal(&dir, &app).await;
    let row_before = row(&app, &pid).await;
    let chain_before = versions(&app, &pid).await.len();
    let target_chain_before = versions(&app, &t).await.len();
    let applied_before = lt
        .store
        .list_events_by_kind("memory.edit_applied", 10)
        .await
        .unwrap()
        .len();
    assert_eq!(applied_before, 1, "夹具：头一次批准落了一条 applied 事件");

    for extra in [
        "",
        r#","expected_target_pinned":false"#,
        r#","expected_target_pinned":true"#,
    ] {
        let (status, body) = approve_status(&app, &pid, extra).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "复活到在途的提案再批准应 422（请求体 {extra:?}）：{body}"
        );
        assert_reapply_body(&body, &pid);
    }
    assert_eq!(row(&app, &pid).await, row_before, "提案行不动");
    assert_eq!(versions(&app, &pid).await.len(), chain_before, "提案链不动");
    let target_now = row(&app, &t).await;
    for key in ["body", "status", "title", "confidence", "modified_at"] {
        assert_eq!(
            target_now[key], target_after_apply[key],
            "目标行的 {key} 不动"
        );
    }
    assert_eq!(
        versions(&app, &t).await.len(),
        target_chain_before,
        "目标链不动"
    );
    assert_eq!(
        lt.store
            .list_events_by_kind("memory.edit_applied", 10)
            .await
            .unwrap()
            .len(),
        applied_before,
        "被拒的批准不落 applied 事件"
    );
}

/// 批量面：这一条逐条上报 `illegal_transition`、文案同单条面；同批的普通待审行照常批准。
#[tokio::test]
async fn the_batch_face_reports_the_revived_proposal_as_illegal_transition() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let (pid, t, _) = revived_edit_proposal(&dir, &app).await;
    let plain = make_row(&app, "已应用守卫的夹具：同批的普通待审行，长度足够通过校验").await;
    let target_before = row(&app, &t).await;

    // 夹具里目标行转 active 已落过一条 approved——这里只数这一批的增量
    let approved_before = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap()
        .len();
    let resp = req(
        &app,
        "POST",
        "/api/memories/status-batch",
        &format!(r#"{{"ids":["{pid}","{plain}"],"status":"active","reason":"review batch"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "批量面整体恒 200");
    let v = json(resp).await;
    let results = v["results"].as_array().unwrap();
    assert_eq!(
        (results[0]["id"].as_str(), results[0]["ok"].as_bool()),
        (Some(pid.as_str()), Some(false)),
        "复活的那一条失败：{v}"
    );
    assert_eq!(results[0]["code"], "illegal_transition", "带结构化码：{v}");
    assert_reapply_body(results[0]["error"].as_str().unwrap(), &pid);
    assert_eq!(
        (results[1]["id"].as_str(), results[1]["ok"].as_bool()),
        (Some(plain.as_str()), Some(true)),
        "同批的普通待审行照常批准：{v}"
    );
    assert_eq!(row(&app, &pid).await["status"], "pending", "提案行不动");
    assert_eq!(row(&app, &plain).await["status"], "active", "普通行已批准");
    assert_eq!(
        row(&app, &t).await["body"],
        target_before["body"],
        "目标行不动"
    );
    let approved = lt
        .store
        .list_events_by_kind("memories.approved", 10)
        .await
        .unwrap();
    assert_eq!(
        approved.len(),
        approved_before + 1,
        "这一批只有普通那一条落了 approved 事件"
    );
    assert_eq!(
        lt.store
            .list_events_by_kind("memory.edit_applied", 10)
            .await
            .unwrap()
            .len(),
        1,
        "applied 事件仍只有头一次那一条"
    );
}

/// 出路：驳回（通用路径 pending → archived）200；此后读作已应用的归档行，再批准仍 422（状态面拒绝
/// `archived → active`——归档行不进 apply 分支）。
#[tokio::test]
async fn a_revived_applied_proposal_can_be_rejected() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let (pid, _, _) = revived_edit_proposal(&dir, &app).await;

    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"archived","reason":"rejected by reviewer"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "驳回应 200");
    assert_eq!(row(&app, &pid).await["status"], "archived", "提案行归档");
    let chain = versions(&app, &pid).await;
    assert_eq!(
        (
            chain.len(),
            chain[0]["reason"].as_str(),
            chain[1]["reason"].as_str()
        ),
        (2, Some(PROPOSAL_ROW_ARCHIVED), Some("rejected by reviewer")),
        "应用快照留在链上、驳回另落一条"
    );
    let (status, body) = approve_status(&app, &pid, "").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body.contains("is archived and cannot become active") && !body.contains(REAPPLY_MARK),
        "归档后再批准答状态面既有的拒绝、不再是守卫那条：{body}"
    );
}

/// 下线提案同理：目标已被下线（conflict），复活的提案行再批准同样 422，目标不再被写。
#[tokio::test]
async fn a_revived_applied_deprecation_is_refused_too() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_active(&app, "已应用守卫的夹具：下线提案的目标行，长度足够通过校验").await;
    let pid = propose_deprecate(&app, &t, "已应用守卫的夹具：下线提案的理由").await;
    let resp = approve(&app, &pid, "").await;
    assert_eq!(resp.status(), StatusCode::OK, "批准下线提案应 200");
    let target_after_apply = row(&app, &t).await;
    assert_eq!(
        target_after_apply["status"], "conflict",
        "夹具：目标已置 conflict"
    );
    let applied_before = lt
        .store
        .list_events_by_kind("memory.deprecate_applied", 10)
        .await
        .unwrap()
        .len();
    revive(&dir, &pid);

    let (status, body) = approve_status(&app, &pid, "").await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "复活到在途的下线提案再批准应 422：{body}"
    );
    assert_reapply_body(&body, &pid);
    assert_eq!(row(&app, &pid).await["status"], "pending", "提案行不动");
    assert_eq!(row(&app, &t).await, target_after_apply, "目标行不动");
    assert_eq!(
        lt.store
            .list_events_by_kind("memory.deprecate_applied", 10)
            .await
            .unwrap()
            .len(),
        applied_before,
        "被拒的批准不落 applied 事件"
    );
}
