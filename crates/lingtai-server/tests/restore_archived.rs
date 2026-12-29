//! 归档行恢复端点 `POST /api/memories/{id}/restore`：200 的形状（与回滚端点同一个 DTO、只翻
//! 状态位不撤回归档后的编辑）；判定次序 403 → 400（畸形 / 负数）→ 404 → 422（非归档 / 已应用
//! 的提案行）→ 409（期望过期）；`memories.restored` 在审计浏览、`/api/events`、种类目录三个读面可达。
mod common;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-restore-bootstrap";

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

async fn restore(app: &axum::Router, id: &str, body: &str) -> (StatusCode, String) {
    let resp = req(app, "POST", &format!("/api/memories/{id}/restore"), body).await;
    let status = resp.status();
    (status, text(resp).await)
}

/// 归档后在详情页改过一次标题的普通行：链上三条（v1 = 批准前的待审行、v2 = 归档前的
/// active 行、v3 = 编辑前的归档行）。
async fn archived_with_post_archive_edit(app: &axum::Router) -> String {
    let m = make_active(app, "恢复端点的夹具正文，长度足够通过校验").await;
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

fn sorted_keys(v: &serde_json::Value) -> Vec<String> {
    let mut keys: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    keys
}

/// 200 的形状：响应行与回滚端点同一个 DTO（键集相同）、只翻状态位——归档后改的标题还在、
/// 版本链多一条 `restore from archive`、恢复后 GET 读回同一行；空 body / `{}` / 相符的期望值
/// 都 200。
#[tokio::test]
async fn restore_answers_200_with_the_rollback_dtos_shape_and_keeps_post_archive_edits() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let m = archived_with_post_archive_edit(&app).await;
    let before = json(req(&app, "GET", &format!("/api/memories/{m}"), "").await).await;
    assert_eq!(before["status"], "archived", "夹具：归档态");

    // 对照：回滚端点的响应 DTO（另一条归档行、回到归档前的 active 快照）
    let other = make_active(&app, "回滚端点 DTO 对照的夹具正文，长度足够通过校验").await;
    archive(&app, &other).await;
    let rolled = json(
        req(
            &app,
            "POST",
            &format!("/api/memories/{other}/rollback/1"),
            "",
        )
        .await,
    )
    .await;

    let (status, body) = restore(&app, &m, "").await;
    assert_eq!(status, StatusCode::OK, "空 body 照常恢复：{body}");
    let out: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        sorted_keys(&out),
        sorted_keys(&rolled),
        "恢复端点与回滚端点同一个 DTO（键集相同）"
    );
    assert_eq!(out["id"], serde_json::json!(m));
    assert_eq!(out["status"], "active", "回到归档前的 active");
    assert_eq!(
        out["title"], "归档后改的标题",
        "恢复不撤回归档后的编辑：{out}"
    );
    assert_eq!(out["body"], before["body"], "正文不动");
    for key in [
        "type",
        "scope",
        "tags",
        "sources",
        "confidence",
        "pinned",
        "created_at",
    ] {
        assert_eq!(out[key], before[key], "{key} 不动");
    }
    let after = json(req(&app, "GET", &format!("/api/memories/{m}"), "").await).await;
    assert_eq!(after["status"], "active", "恢复后 GET 读回 active");
    assert_eq!(after["title"], out["title"], "GET 读回同一行");
    let chain = versions(&app, &m).await;
    assert_eq!(chain.len(), 4, "恢复自己进链");
    assert_eq!(
        (chain[3]["version_no"].as_i64(), chain[3]["reason"].as_str()),
        (Some(4), Some("restore from archive")),
        "链末是恢复写的那条：{}",
        chain[3]
    );
    assert_eq!(
        chain[3]["snapshot"]["status"], "archived",
        "恢复自己那条快照是归档态"
    );

    // `{}` = 不带键；相符的期望值 = 200（再归档一次，链上五条）
    archive(&app, &m).await;
    let (status, body) = restore(&app, &m, "{}").await;
    assert_eq!(status, StatusCode::OK, "{{}} 照常恢复：{body}");
    archive(&app, &m).await;
    assert_eq!(versions(&app, &m).await.len(), 7, "夹具：链上七条");
    let (status, body) = restore(&app, &m, r#"{"expected_latest_version":7}"#).await;
    assert_eq!(status, StatusCode::OK, "相符的期望值照常恢复：{body}");
}

/// 判定次序：越权 403（鉴权门先于请求体解析）→ 畸形 / 负数 400（先于查行：缺 id 也答 400）→ 缺 id 404。
#[tokio::test]
async fn restore_checks_access_then_the_body_then_the_row() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let m = archived_with_post_archive_edit(&app).await;

    // bob 不是管理员：恢复是裁决级操作——能通过提取器的畸形请求体不改变他拿到的 403
    let bob = common::create_user(&app, BOOTSTRAP, "bob").await;
    let resp = req_as(
        &app,
        &bob,
        "POST",
        &format!("/api/memories/{m}/restore"),
        "not json",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "越权者拿到 403（鉴权门先于请求体解析）"
    );
    assert!(text(resp).await.contains("as admin"), "403 点名裁决级");
    assert_eq!(versions(&app, &m).await.len(), 3, "越权者的请求什么都不写");

    // 畸形 / 负数：400（不静默当成「不带键」）；文案用 restore 字样
    for (body, mark) in [
        (
            r#"{"expected_latest_version":"abc"}"#,
            "invalid restore body",
        ),
        ("not json", "invalid restore body"),
        (
            r#"{"expected_latest_version":-1}"#,
            "must be a version number",
        ),
    ] {
        let (status, text) = restore(&app, &m, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} 应 400：{text}");
        assert!(
            text.contains(mark),
            "{body} 的 400 文案应含 {mark:?}：{text}"
        );
    }
    assert_eq!(versions(&app, &m).await.len(), 3, "400 的请求什么都不写");
    let row = json(req(&app, "GET", &format!("/api/memories/{m}"), "").await).await;
    assert_eq!(row["status"], "archived", "行不动");

    // 缺 id 且带畸形 body：400——请求体解析排在查行之前。空 body 钉不住这一次序（解析挪到
    // 404 之后也照样绿），所以这一臂必须带畸形 body
    let (status, text) = restore(&app, "01NOSUCHMEMORY00000000000000", "not json").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "缺 id + 畸形 body 应 400（解析先于查行）：{text}"
    );
    assert!(text.contains("invalid restore body"), "400 文案：{text}");
    // 缺 id、body 合法：404 由服务层给，排在解析之后
    let (status, text) = restore(&app, "01NOSUCHMEMORY00000000000000", "{}").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "缺 id 应 404：{text}");
}

/// 422：非 archived 行（文案点名实得状态）；已应用的提案行（文案点名「要再改就新提一条」），
/// 期望值相符也 422；行与链都不动。
#[tokio::test]
async fn restore_refuses_a_non_archived_row_and_an_applied_proposal_with_422() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 非归档行（active；批准落了一条待审快照——被拒的恢复不追加）
    let live = make_active(&app, "非归档行的夹具正文，长度足够通过校验").await;
    let chain = versions(&app, &live).await.len();
    let (status, body) = restore(&app, &live, "").await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "非归档行应 422：{body}"
    );
    assert!(
        body.contains(&live) && body.contains("is active, not archived"),
        "422 文案点名行与实得状态：{body}"
    );
    assert_eq!(versions(&app, &live).await.len(), chain, "被拒的恢复不进链");

    // 已应用的提案行：链上恰一条应用快照、行归档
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
    assert_eq!(
        versions(&app, &pid).await[0]["reason"],
        "proposal applied",
        "夹具：提案行链上恰一条应用快照"
    );
    for body in ["", r#"{"expected_latest_version":1}"#] {
        let (status, text) = restore(&app, &pid, body).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "已应用的提案行应 422：{text}"
        );
        assert!(
            text.contains("was already applied")
                && text.contains(&pid)
                && text.contains("new proposal"),
            "422 文案点名提案行与「要再改就新提一条」：{text}"
        );
    }
    assert_eq!(versions(&app, &pid).await.len(), 1, "提案行的版本链不动");
    let row = json(req(&app, "GET", &format!("/api/memories/{pid}"), "").await).await;
    assert_eq!(
        (row["status"].as_str(), row["proposal_kind"].as_str()),
        (Some("archived"), Some("edit"))
    );
}

/// 409：过期的链上最新快照号——什么都不写；文案带实得值与期望值；视图过期先于终局守卫。
#[tokio::test]
async fn restore_answers_409_on_a_stale_latest_version_and_writes_nothing() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let m = archived_with_post_archive_edit(&app).await;
    let (status, body) = restore(&app, &m, r#"{"expected_latest_version":2}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "过期的期望值应 409：{body}");
    assert!(
        body.contains(&m) && body.contains("latest version is 3, expected 2"),
        "409 文案带实得值与期望值：{body}"
    );
    assert_eq!(versions(&app, &m).await.len(), 3, "被拒的恢复不进链");
    let row = json(req(&app, "GET", &format!("/api/memories/{m}"), "").await).await;
    assert_eq!(row["status"], "archived", "被拒的恢复不动行");

    // 已应用的提案行 + 过期视图：先答 409（让调用方重读）
    let target = make_active(&app, "终局守卫的夹具：目标行的原始正文").await;
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{target}/edit-proposal"),
        r#"{"body":"终局守卫的夹具：提案要写进目标的正文"}"#,
    )
    .await;
    let pid = json(resp).await["id"].as_str().unwrap().to_string();
    req(
        &app,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    let (status, body) = restore(&app, &pid, r#"{"expected_latest_version":9}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "视图过期应先答 409：{body}");
    assert!(body.contains("expected 9"), "409 文案带期望值：{body}");
}

/// 归档时仍在途的提案行恢复 → 回到 pending（指针还在）：端点层面的目标状态取自版本链。
#[tokio::test]
async fn restore_takes_an_archived_pending_proposal_back_to_pending() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let target = make_active(&app, "待审提案行的夹具：目标行的原始正文").await;
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{target}/edit-proposal"),
        r#"{"body":"待审提案行的夹具：被驳回的提案正文"}"#,
    )
    .await;
    let pid = json(resp).await["id"].as_str().unwrap().to_string();
    // 这一夹具里没有自动审：提案行落 pending（与回滚前置条件那条用例同前提），人工归档 = 驳回
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"archived","reason":"驳回"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "归档提案行应 200：{}",
        text(resp).await
    );

    let (status, body) = restore(&app, &pid, "").await;
    assert_eq!(status, StatusCode::OK, "归档的提案行应可恢复：{body}");
    let out: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(out["status"], "pending", "回到待审");
    assert_eq!(out["proposal_kind"], "edit", "指针还在");
    assert_eq!(out["proposal_target"], serde_json::json!(target));
}

/// `memories.restored` 在三个读面可达——审计浏览给全量 payload（恰三键）与 actor、事件路由只出
/// id 键、种类目录有 memories 域与两语标题、审计白名单回显；不落 `memories.rolled_back`。
#[tokio::test]
async fn restored_event_reaches_audit_events_route_and_kind_catalog() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let m = archived_with_post_archive_edit(&app).await;

    let (status, body) = restore(&app, &m, "").await;
    assert_eq!(status, StatusCode::OK, "恢复成功：{body}");
    let full = serde_json::json!({
        "memory_id": m,
        "from_status": "archived",
        "to_status": "active",
    });

    // 审计浏览：全量 payload 三键 + actor；kinds 回显含恢复 kind
    let resp = req(&app, "GET", "/api/audit?kind=memories.restored", "").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "恢复 kind 在审计白名单里（不是 400）"
    );
    let v = json(resp).await;
    let evs = v["events"].as_array().expect("events 数组");
    assert_eq!(evs.len(), 1, "恰一条恢复事件：{v}");
    assert_eq!(evs[0]["kind"], serde_json::json!("memories.restored"));
    assert_eq!(
        evs[0]["actor"],
        serde_json::json!("human:default"),
        "bootstrap token 的身份是 default 超管——actor 以 token 解析为准"
    );
    assert_eq!(evs[0]["payload"], full, "审计页给全量 payload");
    assert!(
        v["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k == "memories.restored"),
        "审计白名单回显含恢复 kind：{}",
        v["kinds"]
    );
    // 回滚 kind 不落：恢复不是回滚
    let v = json(req(&app, "GET", "/api/audit?kind=memories.rolled_back", "").await).await;
    assert_eq!(
        v["events"],
        serde_json::json!([]),
        "不落 memories.rolled_back：{v}"
    );

    // 事件路由：出恢复 kind；payload 只剩 memory_id
    let v = json(req(&app, "GET", "/api/events", "").await).await;
    let ev = v["events"]
        .as_array()
        .expect("events 数组")
        .iter()
        .find(|e| e["kind"] == "memories.restored")
        .expect("事件路由出恢复事件");
    assert_eq!(
        ev["payload"],
        serde_json::json!({ "memory_id": m }),
        "路由面只出 id 键——状态不出"
    );

    // 种类目录：memories 域 + 两语标题
    let v = json(req(&app, "GET", "/api/events/kinds", "").await).await;
    let k = v["kinds"]
        .as_array()
        .expect("kinds 数组")
        .iter()
        .find(|k| k["kind"] == "memories.restored")
        .expect("目录含恢复 kind");
    assert_eq!(k["domain"], serde_json::json!("memories"));
    assert_eq!(k["zh"], serde_json::json!("归档记忆已恢复"));
    assert_eq!(k["en"], serde_json::json!("Archived memory restored"));
}
