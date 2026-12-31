//! M51 REST 提案端点（spec §5）：Writer 门 / 校验错误映射 / 单开互斥 /
//! 批准-apply 端到端（REST 与 UI 两路）/ 驳回零副作用 / actor 回落。
//!
//! 错误映射断言以 api/mod.rs `error_response` **既有实现**为准（brief 草拟的
//! "422" 与既有映射不符处按任务裁定改落实际码）：`CoreError::Invalid` →
//! 400、`NotFound` → 404、`IllegalTransition` → 422——提案面全空体 /
//! semantic 短 body / 单开互斥 / deprecate 缺 reason 均走 `Invalid`，
//! 故一律 400。

mod common;

use common::{DataDir, authed_test_app, create_user};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::{AppState, build_router};
use lingtai_types::reasons::{PROPOSAL_ROW_ARCHIVED, reserved_reason_msg};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参；身份恒 "default"）。
const BOOTSTRAP: &str = "tok-m51-bootstrap";

/// 任意 method + 头（owned）+ body 的请求（tests/users.rs 同款）。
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

/// Bearer token + JSON body 请求（有 body 自动补 content-type）。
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

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 建 semantic **active** 目标记忆（bootstrap REST 链路；scope 缺省落
/// `personal:default`——bootstrap 身份 "default" 的本人库）。M30 政策下
/// REST save 恒落 pending 待审，提案只作用于 active 目标——建后立即经
/// 既有 /status 面批准转 active。
async fn make_target(app: &axum::Router, body: &str) -> String {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/memories",
        &format!(r#"{{"type":"semantic","body":"{body}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建目标记忆应 201");
    let id = json_body(resp).await["id"]
        .as_str()
        .expect("建号响应应含 id")
        .to_string();
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "目标批准转 active 应 200");
    id
}

/// 以超管身份提案 edit（返回提案行 Dto）。
async fn propose_edit(app: &axum::Router, target: &str, body: &str) -> axum::http::Response<Body> {
    bearer(
        app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{target}/edit-proposal"),
        &format!(r#"{{"body":"{body}"}}"#),
    )
    .await
}

// （ui_form_headers 随 /ui form 路由退役移除——见下方断言 8 移除注记）

/// 直改库把一条归档的提案行翻回 pending（夹具）：写面上现在没有这条路——回滚守卫拒、通用
/// 状态路径拒 `archived → X`；翻回的行带着指针、状态在途、链上留着应用快照。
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

/// 夹具：active 目标 → edit 提案 → 批准（提案行归档、链上恰一条保留 reason 快照）→ 直改库
/// 翻回 pending；返回（提案 id，目标 id）。复活行仍占着目标的单开互斥位。
async fn revived_edit_proposal(dir: &DataDir, app: &axum::Router) -> (String, String) {
    let t = make_target(app, "复活行夹具：目标行的原始正文，长度足够通过校验").await;
    let resp = propose_edit(
        app,
        &t,
        "复活行夹具：提案要写进目标的正文，长度足够通过校验",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具：提案应 200");
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具：批准应 200（已应用）");
    let chain = versions(app, &pid).await;
    assert_eq!(
        (chain.len(), chain[0]["reason"].as_str()),
        (1, Some(PROPOSAL_ROW_ARCHIVED)),
        "夹具：提案行链上恰一条应用快照"
    );
    revive(dir, &pid);
    let resp = bearer(app, BOOTSTRAP, "GET", &format!("/api/memories/{pid}"), "").await;
    assert_eq!(
        json_body(resp).await["status"],
        "pending",
        "夹具：提案行回到在途"
    );
    (pid, t)
}

async fn versions(app: &axum::Router, id: &str) -> Vec<serde_json::Value> {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{id}/versions"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "versions 应 200");
    json_body(resp).await.as_array().unwrap().clone()
}

// ---- 断言 1/2/3：edit 提案 happy path + 校验矩阵 + 单开互斥 ----

#[tokio::test]
async fn edit_proposal_happy_validation_and_mutex() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "目标记忆的原始内容，长度足够通过校验").await;

    // 断言 2a：缺目标 id → 404（NotFound）——先于 happy path（校验矩阵
    // 不受互斥前置影响：store 层校验序 = 全空体 → 状态 → 互斥 → validate）
    let resp = propose_edit(&app, "01NOSUCHTARGET00000000000000", "无所谓内容").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "缺目标 → 404");

    // 断言 2b：全空体 → 400（store 层 is_empty → Invalid；既有映射 Invalid→400）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{t}/edit-proposal"),
        "{}",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "全空体 → 400");
    assert!(
        body_string(resp)
            .await
            .contains("proposal must change at least one"),
        "400 体指明至少一项"
    );

    // 断言 2c：semantic 短 body → 400（NewMemory::validate → Invalid；
    // 无在场提案时才可达 validate——故先于断言 1 的提案落库）
    let resp = propose_edit(&app, &t, "短").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "semantic 短 body → 400"
    );
    assert!(
        body_string(resp).await.contains("at least 10 characters"),
        "400 体指明 semantic 10 字下限"
    );

    // 断言 1：提案 → 200 pending Dto，sources = ["lt:edit:<t>"]（联结指针）
    let resp = propose_edit(&app, &t, "提案修改后的全新内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案应 200");
    let p = json_body(resp).await;
    assert_eq!(p["status"], "pending", "提案行落 pending");
    assert_eq!(
        p["sources"],
        serde_json::json!([format!("lt:edit:{t}")]),
        "提案行 sources = lt:edit: 指针（联结目标）"
    );
    assert_eq!(
        p["body"], "提案修改后的全新内容，长度足够通过校验",
        "提案行 body = 提案内容"
    );
    let pid = p["id"].as_str().unwrap().to_string();
    assert_ne!(pid, t, "提案行是新行，非原地改写");
    // 批 15b A4b：提案行 DTO 派生标注（review 面渲染依据）
    assert_eq!(p["proposal_kind"], "edit", "提案行带 proposal_kind");
    assert_eq!(p["proposal_target"], t.as_str(), "提案行带目标 id");

    // 断言 3：单开互斥——同目标已有 pending 提案（edit 或 deprecate 任一
    // kind 的指针命中）→ 第二次提案 **409**（批 15b A4b：资源状态冲突升
    // 409，body 带 existing_proposal_id 供前端跳转在席提案）
    let resp = propose_edit(&app, &t, "另一份提案内容，长度足够通过校验").await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "二次提案应被互斥拒（409）"
    );
    let dup = json_body(resp).await;
    assert!(
        dup["error"]
            .as_str()
            .unwrap_or_default()
            .contains("an open proposal already exists"),
        "互斥文案逐字命中：{dup}"
    );
    assert_eq!(
        dup["existing_proposal_id"].as_str(),
        Some(pid.as_str()),
        "409 body 带在席提案 id"
    );
    // 跨 kind 同源互斥：edit 提案在场 → deprecate 提案同拒（409 同款）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{t}/deprecate-proposal"),
        r#"{"reason":"内容过时应废弃"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "跨 kind 互斥同拒（409）"
    );
    let dup2 = json_body(resp).await;
    assert_eq!(
        dup2["existing_proposal_id"].as_str(),
        Some(pid.as_str()),
        "跨 kind 409 同带在席提案 id"
    );

    // 收尾：批准该提案（断言 3 的互斥对象真实可走完生命周期，无悬挂 pending）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
}

// ---- 断言 4：deprecate 提案 reason 必填（trim 空拒）+ 提案行形状 ----

#[tokio::test]
async fn deprecate_proposal_requires_reason_and_creates_row() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "待废弃记忆的原始内容，长度足够通过校验").await;

    // 缺 reason → 400（handler 侧 Invalid："reason is required"）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{t}/deprecate-proposal"),
        "{}",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "缺 reason → 400");
    assert!(
        body_string(resp).await.contains("reason is required"),
        "400 体指明 reason 必填"
    );

    // 纯空白 reason 同拒（trim 校验——无信息量 reason 不落提案）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{t}/deprecate-proposal"),
        r#"{"reason":"   "}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "空白 reason → 400");

    // 带 reason → 200：type=feedback、title 合成、body=reason、
    // sources=["lt:deprecate:<t>"]
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{t}/deprecate-proposal"),
        r#"{"reason":"该记忆已过时，应由新事实取代"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "带 reason → 200");
    let p = json_body(resp).await;
    assert_eq!(p["status"], "pending");
    assert_eq!(p["type"], "feedback", "deprecate 提案行 type=feedback");
    assert_eq!(p["body"], "该记忆已过时，应由新事实取代", "body=reason");
    assert_eq!(
        p["sources"],
        serde_json::json!([format!("lt:deprecate:{t}")]),
        "提案行 sources = lt:deprecate: 指针"
    );
}

// ---- 断言 5：批准-apply 端到端（REST 路）——提案批准返回目标行 ----

#[tokio::test]
async fn edit_proposal_approval_rest_applies_to_target() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "批准前目标记忆的原始内容，长度足够通过校验").await;
    let new_body = "批准后目标记忆应携带的提案内容";

    let resp = propose_edit(&app, &t, new_body).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let p = json_body(resp).await;
    let pid = p["id"].as_str().unwrap().to_string();

    // 批准：POST /api/memories/{p}/status {"status":"active"} → 200，
    // 门面 apply 分支返回**目标行**（body=提案内容、status=目标现状 active）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "批准应 200");
    let applied = json_body(resp).await;
    assert_eq!(applied["id"], t, "apply 返回目标行 id，非提案行");
    assert_eq!(applied["body"], new_body, "目标行 body = 提案内容");
    assert_eq!(applied["status"], "active", "目标保持 active");
    assert_eq!(
        applied["sources"],
        serde_json::json!([]),
        "目标行 sources 保自带（无提案指针残留）"
    );

    // 提案行归档
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{pid}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        json_body(resp).await["status"],
        "archived",
        "提案行 archived"
    );

    // 目标行新内容
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["status"], "active");
    assert_eq!(v["body"], new_body);

    // 版本链：夹具批准一次快照 + apply 快照，apply reason = 门面常量
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{t}/versions"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let versions = json_body(resp).await;
    let versions = versions.as_array().unwrap();
    assert_eq!(versions.len(), 2, "夹具批准快照 + apply 快照，恰两行");
    assert_eq!(
        versions[0]["reason"], "status change via REST",
        "夹具的 pending→active 批准快照"
    );
    assert_eq!(
        versions[1]["reason"], "edit proposal apply",
        "版本链 reason = 门面常量"
    );
    assert_eq!(
        versions[1]["actor"], "human:default",
        "bootstrap 身份 actor = human:default"
    );
    // snapshot 结构化键（M111/R7-G additive）：各版本带改前全文 JSON，
    // 解析失败才降级 null——正常链恒为对象
    assert!(
        versions[0]["snapshot"].is_object(),
        "快照行带旧态全文对象：{}",
        versions[0]
    );
    assert!(
        versions[1]["snapshot"].is_object(),
        "apply 快照同样带全文对象"
    );
}

/// 应用的审计位与订阅面的分流：审计面（`/api/audit`，超管
/// 门）看全量 payload——知情位与调用方 reason 在场；订阅面（`/api/events`）
/// 的 id 键投影把两个新键连同 reason 滤掉，应用事件只剩 `target_id`。
#[tokio::test]
async fn applied_event_is_auditable_in_full_but_projected_for_subscribers() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "审计位断言用的目标记忆，长度足够通过校验").await;
    let resp = propose_edit(&app, &t, "审计位断言用的提案内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"active","reason":"review batch","expected_target_pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "知情批准应 200");

    // 审计面：全量 payload
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        "/api/audit?kind=memory.edit_applied",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let events = v["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "恰一条应用事件：{events:?}");
    let payload = &events[0]["payload"];
    assert_eq!(payload["proposal_id"], pid);
    assert_eq!(payload["target_id"], t);
    assert_eq!(payload["target_pinned"], false);
    assert_eq!(
        payload["expected_target_pinned"], false,
        "审计面带知情位：{payload}"
    );
    assert_eq!(
        payload["reason"], "review batch",
        "审计面带调用方 reason：{payload}"
    );

    // 订阅面：id 键投影——应用事件只剩 target_id，reason 不外泄
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/events?limit=100", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let ev = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "memory.edit_applied")
        .expect("应用事件在订阅面可见");
    let payload = ev["payload"].as_object().unwrap();
    assert_eq!(payload.len(), 1, "应用事件投影恰一键：{payload:?}");
    assert_eq!(payload["target_id"], t);
    let body_str = serde_json::to_string(&v).unwrap();
    assert!(
        !body_str.contains("review batch"),
        "reason 不出 events 路由：{body_str}"
    );
}

/// 保留 reason 的写面：`"proposal applied"` 是提案行「已应用」的事实源，只许
/// apply 事务写——REST 单条面与批量面带上它即拒（单条 400 且文案点名 reason、
/// 批量逐条 `invalid`），行仍是在途提案、版本链里没有应用快照。
#[tokio::test]
async fn reserved_applied_reason_is_rejected_on_both_status_faces() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "保留 reason 守卫的目标记忆，长度足够通过校验").await;
    let resp = propose_edit(&app, &t, "保留 reason 守卫的提案内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 单条面：400，文案点名 reason
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"archived","reason":"proposal applied"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "冒用保留 reason 应 400"
    );
    let v = json_body(resp).await;
    assert_eq!(
        v["error"],
        reserved_reason_msg(PROPOSAL_ROW_ARCHIVED),
        "文案点名 reason：{v}"
    );

    // 批量面：逐条复用单条路径——这一条被拒，带结构化码
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/memories/status-batch",
        &format!(r#"{{"ids":["{pid}"],"status":"archived","reason":"proposal applied"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["results"][0]["ok"], false, "批量里这一条被拒：{v}");
    assert_eq!(v["results"][0]["code"], "invalid", "带结构化码：{v}");

    // 行仍是在途提案，版本链里没有应用快照
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{pid}"), "").await;
    let v = json_body(resp).await;
    assert_eq!(v["status"], "pending", "行不动：{v}");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{pid}/versions"),
        "",
    )
    .await;
    let vers = json_body(resp).await;
    let vers = vers.as_array().unwrap();
    assert!(
        !vers.iter().any(|x| x["reason"] == PROPOSAL_ROW_ARCHIVED),
        "版本链里没有应用快照：{vers:?}"
    );
}

/// 「已应用」事实源的结构化键：`versions` DTO 每条快照带 `proposal_applied`——只有 apply 事务归档
/// 提案行时落的那条保留 reason 快照是 true；目标行的链与别的行都是 false。前端据这个键判
///「已应用」（`reason` 留在 DTO 里只作展示）；状态列回到待审的已应用行（复活的存量）同样是 true。
#[tokio::test]
async fn versions_dto_marks_the_applied_snapshot_with_a_structured_key() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let (pid, t) = revived_edit_proposal(&dir, &app).await;
    let other = make_target(&app, "与提案无关的一行，长度足够通过校验").await;

    // 已应用的提案行：链上恰一条快照，结构化键为 true；reason 留作展示
    let chain = versions(&app, &pid).await;
    assert_eq!(chain.len(), 1, "夹具：提案行链上恰一条应用快照：{chain:?}");
    assert_eq!(
        chain[0]["proposal_applied"], true,
        "应用归档快照的结构化键为 true：{}",
        chain[0]
    );
    assert_eq!(
        chain[0]["reason"], PROPOSAL_ROW_ARCHIVED,
        "reason 留在 DTO 里只作展示"
    );

    // 目标行：夹具的批准快照 + apply 快照，两条都不是
    let chain = versions(&app, &t).await;
    assert_eq!(chain.len(), 2, "夹具：目标链两条快照：{chain:?}");
    for v in &chain {
        assert_eq!(
            v["proposal_applied"], false,
            "目标行的快照不是应用归档快照：{v}"
        );
    }

    // 别的行：夹具的批准快照，同样不是（键在场、值为 false）
    let chain = versions(&app, &other).await;
    assert_eq!(chain.len(), 1, "夹具：别的行一条快照：{chain:?}");
    assert_eq!(chain[0]["proposal_applied"], false, "{}", chain[0]);
}

/// 复活到在途的已应用提案行仍占着目标的单开互斥位：对同一目标再提 edit / deprecate 提案 →
/// 409，正文带在席行 id、additive 键 `existing_proposal_applied: true`，文案点明它已应用、出路是
/// 去审核队列归档（前半句仍是互斥文案）；对照：普通在途提案撞车的 409 照旧，不带这个键。
#[tokio::test]
async fn proposing_against_a_revived_applied_proposal_answers_409_with_the_way_out() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let (pid, t) = revived_edit_proposal(&dir, &app).await;
    let way_out = format!(
        "an open proposal already exists for memory {t}: proposal {pid} was already applied — \
         archive it in the review queue before proposing again"
    );
    let mut asserted = 0;
    for resp in [
        propose_edit(&app, &t, "对已应用提案的目标再提一份修改，长度足够通过校验").await,
        bearer(
            &app,
            BOOTSTRAP,
            "POST",
            &format!("/api/memories/{t}/deprecate-proposal"),
            r#"{"reason":"对已应用提案的目标再提一份下线"}"#,
        )
        .await,
    ] {
        assert_eq!(resp.status(), StatusCode::CONFLICT, "复活行占位：409");
        let v = json_body(resp).await;
        assert_eq!(v["existing_proposal_id"], pid.as_str(), "{v}");
        assert_eq!(v["existing_proposal_applied"], true, "{v}");
        // 409 正文的 error 取错误的 Display（带 CoreError 的 `invalid: ` 前缀）——只钉句子本体
        let err = v["error"].as_str().unwrap_or_default();
        assert!(err.ends_with(way_out.as_str()), "{v}");
        assert!(
            err.contains("already applied") && err.contains("archive it in the review queue"),
            "文案点明已应用与出路：{err}"
        );
        asserted += 1;
    }
    assert_eq!(asserted, 2, "edit 与 deprecate 两个入口都答出路");

    // 对照：普通在途提案撞车——409 照旧、带在席行 id、不带 `existing_proposal_applied`
    let t2 = make_target(&app, "普通互斥对照的目标行，长度足够通过校验").await;
    let resp = propose_edit(&app, &t2, "普通互斥对照的在途提案，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid2 = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = propose_edit(&app, &t2, "撞上在途提案的第二份修改，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "普通互斥：409 照旧");
    let v = json_body(resp).await;
    assert_eq!(v["existing_proposal_id"], pid2.as_str(), "{v}");
    assert!(
        v.get("existing_proposal_applied").is_none(),
        "普通在途提案不带 applied 键：{v}"
    );
    let err = v["error"].as_str().unwrap_or_default();
    assert!(
        err.contains(&format!("an open proposal already exists for memory {t2}"))
            && !err.contains("already applied"),
        "文案照旧只有互斥那一句、不带出路：{v}"
    );
}

// ---- 断言 6：驳回零副作用——提案归档、目标不动 ----

#[tokio::test]
async fn edit_proposal_rejection_leaves_target_untouched() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let original = "驳回后目标记忆应保持的原始内容，长度足够通过校验";
    let t = make_target(&app, original).await;

    let resp = propose_edit(&app, &t, "被驳回的提案内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 驳回：pending → archived 走既有 set_status 路径（非 apply 分支）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], pid, "驳回路径返回提案行自身");
    assert_eq!(v["status"], "archived");

    // 目标不动：active + 原内容
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["status"], "active");
    assert_eq!(v["body"], original, "目标 body 不受驳回影响");

    // 零副作用：目标版本链无 apply 快照（仅夹具的批准快照在场）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{t}/versions"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let versions = json_body(resp).await;
    let versions = versions.as_array().unwrap();
    assert_eq!(versions.len(), 1, "仅夹具批准快照在场");
    assert_eq!(
        versions[0]["reason"], "status change via REST",
        "驳回不触目标版本链"
    );
}

// ---- 断言 7：403——reader 档普通用户对提案两端点全拒，零行落库 ----

#[tokio::test]
async fn proposal_endpoints_require_writer_on_target_scope() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "越权提案被拒的目标记忆，长度足够通过校验").await;

    // tests/users.rs:101 建号链路拿普通用户 token
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    // tests/acl.rs 既有 ACL 夹具形态：超管 PUT /api/acl/{scope} 把目标
    // scope 对 bob 限 reader（显式行 > 默认——Writer 判负）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/acl/personal:default",
        r#"{"user":"bob","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "ACL 限 reader 应落行");

    // reader 档读得见（夹具自证），写门 403
    let resp = bearer(&app, &bob, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "reader 可读目标");
    let resp = propose_edit_with_token(&app, &bob, &t, "越权提案内容，长度足够通过校验").await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "reader 提案 edit → 403"
    );
    assert!(
        body_string(resp).await.contains("forbidden"),
        "403 体沿用 forbidden 形状"
    );
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/memories/{t}/deprecate-proposal"),
        r#"{"reason":"越权废弃"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "reader 提案 deprecate → 403"
    );

    // 零副作用：无提案行落库
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        "/api/memories?status=pending&scope=personal:default",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        json_body(resp).await.as_array().unwrap().is_empty(),
        "403 路径不落任何提案行"
    );
}

/// 非 bootstrap token 的 edit 提案（403 用例专用）。
async fn propose_edit_with_token(
    app: &axum::Router,
    token: &str,
    target: &str,
    body: &str,
) -> axum::http::Response<Body> {
    bearer(
        app,
        token,
        "POST",
        &format!("/api/memories/{target}/edit-proposal"),
        &format!(r#"{{"body":"{body}"}}"#),
    )
    .await
}

// （断言 8「UI 批准同径」与 helper ui_form_headers 随 /ui/memories
//   form 路由退役移除——2026-12-01 Rust 版 UI 摘线；REST 批准同门面
//   语义由 edit_proposal_approval_rest_applies_to_target 覆盖）

// ---- actor 回落：无鉴权态 x-lingtai-actor 头（R-M51-7 rest 面=传输身份） ----

#[tokio::test]
async fn no_auth_actor_falls_back_to_header() {
    let dir = DataDir::new();
    // 无鉴权 router（identities=None）：guard.actor() 恒 None → actor
    // 回落 x-lingtai-actor 头（缺省 "human:anonymous"）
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
        // M50 AppState 新增字段（[auth.ldap] 未配 = None，现状零漂移）
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    let app = build_router(state);

    let t = make_target(&app, "无鉴权态 actor 回落的目标记忆，长度足够通过校验").await;
    let actor_headers = || {
        vec![
            ("content-type".to_string(), "application/json".to_string()),
            ("x-lingtai-actor".to_string(), "agent-m51".to_string()),
        ]
    };
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{t}/edit-proposal"),
        &actor_headers(),
        r#"{"body":"无鉴权态提案的内容，长度足够通过校验"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 批准（同 actor 头）→ 版本链 actor = 头值
    let resp = req(
        &app,
        "POST",
        &format!("/api/memories/{pid}/status"),
        &actor_headers(),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(&app, "GET", &format!("/api/memories/{t}/versions"), &[], "").await;
    let versions = json_body(resp).await;
    assert_eq!(versions.as_array().unwrap().len(), 2, "夹具批准 + apply");
    assert_eq!(
        versions[1]["actor"], "agent-m51",
        "无鉴权态 actor 回落 x-lingtai-actor 头"
    );
    assert_eq!(versions[1]["reason"], "edit proposal apply");
}

// ---- 提案自动审（个人域 × 自动审策略）：REST 面接线 + 与直连面一致 ----

use lingtai_mcp::{ConfidenceJudge, JudgeInput, MemoryBackend};
use lingtai_memory::AutoReviewPolicy;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

struct FixedJudge(f64);

#[async_trait::async_trait]
impl ConfidenceJudge for FixedJudge {
    async fn judge(&self, _input: &JudgeInput<'_>) -> anyhow::Result<f64> {
        Ok(self.0)
    }
}

struct FailingJudge;

#[async_trait::async_trait]
impl ConfidenceJudge for FailingJudge {
    async fn judge(&self, _input: &JudgeInput<'_>) -> anyhow::Result<f64> {
        anyhow::bail!("judge unavailable")
    }
}

/// 带自动审策略 + 判定器的无鉴权 router（提案自动审接线面）。返回
/// 门面、router 与后端句柄（直连面对照用）。
fn reviewed_app(
    dir: &std::path::Path,
    min: f64,
    judge: Option<Arc<dyn ConfidenceJudge>>,
) -> (Arc<Lingtai>, axum::Router, Arc<dyn MemoryBackend>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend: Arc<dyn MemoryBackend> = Arc::new(
        DirectBackend::new(
            Arc::clone(&lt),
            "personal:default",
            "default",
            Some(AutoReviewPolicy {
                min_confidence: min,
                conflict_floor: None,
            }),
        )
        .with_judge(judge),
    );
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend: Arc::clone(&backend),
            default_scope: "personal:default".into(),
            skills_supply: false,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    };
    (lt, build_router(state), backend)
}

async fn seed_active(lt: &Lingtai, scope: &str) -> lingtai_types::model::Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: scope.into(),
        title: None,
        body: "REST 面提案自动审的目标行正文，长度足够通过校验".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

async fn post_json(app: &axum::Router, uri: &str, body: &str) -> (StatusCode, serde_json::Value) {
    let resp = req(
        app,
        "POST",
        uri,
        &[("content-type".to_string(), "application/json".to_string())],
        body,
    )
    .await;
    let status = resp.status();
    (status, json_body(resp).await)
}

fn edit_uri(id: &str) -> String {
    format!("/api/memories/{id}/edit-proposal")
}

fn deprecate_uri(id: &str) -> String {
    format!("/api/memories/{id}/deprecate-proposal")
}

const NEW_BODY: &str = "REST 面修正后的记忆正文，长度足够通过校验";

#[tokio::test]
async fn rest_edit_auto_applies_above_threshold_and_pending_below() {
    let dir = DataDir::new();
    let (lt, app, _backend) = reviewed_app(dir.path(), 0.8, Some(Arc::new(FixedJudge(0.9))));
    let t = seed_active(&lt, "personal:hjx").await;
    let (s, v) = post_json(
        &app,
        &edit_uri(&t.id),
        &format!(r#"{{"body":"{NEW_BODY}"}}"#),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["id"], t.id, "自动应用返回目标行");
    assert_eq!(v["status"], "active");
    assert_eq!(v["body"], NEW_BODY);

    let (lt, app, _backend) = reviewed_app(
        &dir.path().join("low"),
        0.8,
        Some(Arc::new(FixedJudge(0.3))),
    );
    let t = seed_active(&lt, "personal:hjx").await;
    let (s, v) = post_json(
        &app,
        &edit_uri(&t.id),
        &format!(r#"{{"body":"{NEW_BODY}"}}"#),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_ne!(v["id"], t.id, "低置信返回提案行");
    assert_eq!(v["status"], "pending");
    assert_eq!(
        v["sources"],
        serde_json::json!([format!("lt:edit:{}", t.id)])
    );
}

#[tokio::test]
async fn rest_judge_failure_and_team_scope_stay_pending() {
    let dir = DataDir::new();
    let (lt, app, _backend) = reviewed_app(dir.path(), 0.5, Some(Arc::new(FailingJudge)));
    let t = seed_active(&lt, "personal:hjx").await;
    let (s, v) = post_json(
        &app,
        &edit_uri(&t.id),
        &format!(r#"{{"body":"{NEW_BODY}"}}"#),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "pending", "判定失败留 pending");

    let team = seed_active(&lt, "team:eng").await;
    let (s, v) = post_json(
        &app,
        &edit_uri(&team.id),
        &format!(r#"{{"body":"{NEW_BODY}"}}"#),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "pending", "team 域留人审");
    assert_eq!(
        v["sources"],
        serde_json::json!([format!("lt:edit:{}", team.id)])
    );
}

#[tokio::test]
async fn rest_deprecate_auto_applies_in_personal_scope_only() {
    let dir = DataDir::new();
    let (lt, app, _backend) = reviewed_app(dir.path(), 0.8, None);
    let mine = seed_active(&lt, "personal:hjx").await;
    let (s, v) = post_json(
        &app,
        &deprecate_uri(&mine.id),
        r#"{"reason":"REST 面弃用理由，长度足够通过校验"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["id"], mine.id, "自动应用返回目标行");
    assert_eq!(v["status"], "conflict");

    let team = seed_active(&lt, "team:eng").await;
    let (s, v) = post_json(
        &app,
        &deprecate_uri(&team.id),
        r#"{"reason":"团队库弃用理由，长度足够通过校验"}"#,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "pending", "team 域留人审");

    let applied = lt
        .store
        .list_events_by_kind("memory.deprecate_applied", 10)
        .await
        .unwrap();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].actor, "auto");
}

/// 同一门面上 REST 与直连两面的结论一致：同样的策略、判定分与输入，
/// 两面返回的行逐字段相同。
#[tokio::test]
async fn rest_and_direct_faces_agree() {
    let dir = DataDir::new();
    let (lt, app, backend) = reviewed_app(dir.path(), 0.8, Some(Arc::new(FixedJudge(0.9))));
    let via_rest = seed_active(&lt, "personal:hjx").await;
    let via_direct = seed_active(&lt, "personal:hjx").await;

    let (s, rest) = post_json(
        &app,
        &edit_uri(&via_rest.id),
        &format!(r#"{{"body":"{NEW_BODY}"}}"#),
    )
    .await;
    let direct = backend
        .propose_edit_as(
            &via_direct.id,
            lingtai_types::model::ProposalPatch {
                title: None,
                body: Some(NEW_BODY.into()),
                tags: None,
                confidence: None,
            },
            // 直连面的 owner 自查门按会话身份判：目标是 personal:hjx
            Some("hjx"),
            None,
        )
        .await
        .unwrap();

    assert_eq!(s, StatusCode::OK, "{rest}");
    assert_eq!(rest["status"], "active");
    assert_eq!(direct.status, "active");
    assert_eq!(rest["id"], via_rest.id.as_str(), "REST 返回目标行");
    assert_eq!(direct.id, via_direct.id, "直连返回目标行");
    assert_eq!(rest["body"], NEW_BODY);
    assert_eq!(direct.body, NEW_BODY);
}

/// 批 N：REST 列表面在提案行上标注目标置顶位（审核面「目标已置顶」
/// 的依据）——置顶目标 true、非置顶目标 false（提案行上 bool 恒在）、
/// 普通行不带键（skip None → wire 零漂移）。
#[tokio::test]
async fn list_annotates_proposal_target_pinned() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "置顶提案目标标注验证的原始正文内容").await;

    // 前提：无提案行时，列表任意行都不带该键
    let rows =
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/memories?status=active", "").await).await;
    let arr = rows.as_array().unwrap();
    assert!(!arr.is_empty(), "active 列表非空（make_target 已落行）");
    assert!(
        arr.iter()
            .all(|m| m.get("proposal_target_pinned").is_none()),
        "普通行不带 proposal_target_pinned 键"
    );

    // 目标置顶 + 提案落库 → 提案行 proposal_target_pinned = true
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    let resp = propose_edit(&app, &t, "提案修改后的全新内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let rows =
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/memories?status=pending", "").await).await;
    let prop = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["proposal_target"] == t.as_str())
        .expect("提案行在 pending 列表");
    assert_eq!(prop["proposal_kind"], "edit");
    assert_eq!(prop["proposal_target_pinned"], true, "置顶目标 → true");

    // 目标取消置顶 → false（提案行上 bool 恒在）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "取消置顶 PATCH → 200");
    let rows =
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/memories?status=pending", "").await).await;
    let prop = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["proposal_target"] == t.as_str())
        .expect("提案行在 pending 列表");
    assert_eq!(prop["proposal_target_pinned"], false, "非置顶目标 → false");
}

/// 单条 GET 缺省路径在提案行上回填目标置顶位（详情页的依据）：目标走
/// quiet 读（目标行 recency 不动）、目标行不在按 `false`；普通行与
/// `?at=` 历史读不带键。
#[tokio::test]
async fn get_annotates_proposal_target_pinned() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "单条回填验证的原始正文内容，长度足够通过校验").await;

    // 普通行不带键
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("proposal_target_pinned").is_none(), "普通行不带该键");

    // 目标置顶 + 提案落库 → 单条 GET 提案行带 true
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    let resp = propose_edit(&app, &t, "单条回填的提案修改内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let p = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 基线取在所有会改目标行的操作之后：再缺省 GET 目标一次触 recency
    bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    let before = lt
        .store
        .get_memory_quiet(&t)
        .await
        .unwrap()
        .expect("目标行在场")
        .last_accessed_at;
    assert!(before.is_some(), "基线：目标行 last_accessed_at 已置");

    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{p}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["proposal_kind"], "edit");
    assert_eq!(v["proposal_target_pinned"], true, "置顶目标 → true");

    // 目标行 recency 不动（quiet 读）；时间戳纳秒精度，被触则必变
    let after = lt
        .store
        .get_memory_quiet(&t)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at;
    assert_eq!(after, before, "读提案行不触目标行的 last_accessed_at");

    // 目标取消置顶 → false
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "取消置顶 PATCH → 200");
    let v =
        json_body(bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{p}"), "").await).await;
    assert_eq!(v["proposal_target_pinned"], false, "非置顶目标 → false");

    // `?at=` 历史读不带键（现值标注不进历史读）；未来时刻命中当前行
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{p}?at=2999-01-01T00:00:00Z"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("proposal_target_pinned").is_none(), "as-of 不带键");
    assert!(v.get("as_of").is_some(), "as-of 读带 as_of 键");

    // 目标行不在（抹除后的存储态——测试直连库，照抹除的顺序先删版本链
    // 再删行：NO ACTION 外键下先删行会被拒）→ false
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    conn.execute(
        "DELETE FROM memory_versions WHERE memory_id = ?1",
        rusqlite::params![t],
    )
    .unwrap();
    conn.execute("DELETE FROM memories WHERE id = ?1", rusqlite::params![t])
        .unwrap();
    drop(conn);
    let v =
        json_body(bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{p}"), "").await).await;
    assert_eq!(v["proposal_target_pinned"], false, "目标行不在 → false");
}

/// 夹具：建 active 目标 → edit 提案，返回提案行 id。
async fn make_edit_proposal(app: &axum::Router, body: &str) -> String {
    let t = make_target(app, &format!("{body}的目标正文，长度足够通过校验")).await;
    let resp = propose_edit(app, &t, &format!("{body}的提案正文，长度足够通过校验")).await;
    assert_eq!(resp.status(), StatusCode::OK, "夹具：提案应 200");
    json_body(resp).await["id"].as_str().unwrap().to_string()
}

/// 列表 DTO 在「归档 × 带提案指针」的行上带 `proposal_applied`（列表页终态标注的
/// 依据）：已应用的提案行 true、被驳回（未应用）的提案行 false；普通归档行与
/// 在途（非归档）的提案行不带键。
#[tokio::test]
async fn list_annotates_proposal_applied_on_archived_proposal_rows() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 已应用：批准 → 提案行归档、链上恰一条保留 reason 快照
    let applied = make_edit_proposal(&app, "列表已应用标注验证").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{applied}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "批准 → 200（已应用）");
    // 未应用：驳回 → 提案行归档、链上没有应用快照
    let rejected = make_edit_proposal(&app, "列表未应用标注验证").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{rejected}/status"),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "驳回 → 200（归档、未应用）");
    // 普通归档行（不带指针）：不带键
    let plain = make_target(&app, "列表普通归档行的原始正文，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{plain}/status"),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "普通行归档 → 200");
    // 在途提案行（非归档）：不带键
    let live = make_edit_proposal(&app, "列表在途提案标注验证").await;

    let rows = json_body(
        bearer(
            &app,
            BOOTSTRAP,
            "GET",
            "/api/memories?status=archived&limit=200",
            "",
        )
        .await,
    )
    .await;
    let arr = rows.as_array().unwrap();
    let row = |id: &str| {
        arr.iter()
            .find(|m| m["id"] == id)
            .unwrap_or_else(|| panic!("行 {id} 应在归档列表"))
    };
    assert_eq!(
        row(&applied)["proposal_applied"],
        true,
        "已应用的提案行 → true"
    );
    assert_eq!(
        row(&rejected)["proposal_applied"],
        false,
        "未应用的提案行 → false"
    );
    assert!(
        row(&plain).get("proposal_applied").is_none(),
        "普通归档行不带 proposal_applied 键"
    );
    assert!(
        arr.iter()
            .filter(|m| m.get("proposal_kind").is_none())
            .all(|m| m.get("proposal_applied").is_none()),
        "不带指针的归档行都不带该键"
    );

    let rows = json_body(
        bearer(
            &app,
            BOOTSTRAP,
            "GET",
            "/api/memories?status=pending&limit=200",
            "",
        )
        .await,
    )
    .await;
    let live_row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == live.as_str())
        .expect("在途提案行在 pending 列表");
    assert_eq!(live_row["proposal_kind"], "edit", "夹具自证：这确是提案行");
    assert!(
        live_row.get("proposal_applied").is_none(),
        "在途（非归档）的提案行不带该键"
    );
}

/// 单条 GET 缺省分支同样在归档提案行上带 `proposal_applied`（已应用 true / 未应用
/// false），普通行、在途提案行与 `?at=` 历史读不带键。
#[tokio::test]
async fn get_annotates_proposal_applied_on_archived_proposal_rows() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let applied = make_edit_proposal(&app, "单条已应用标注验证").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{applied}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let rejected = make_edit_proposal(&app, "单条未应用标注验证").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{rejected}/status"),
        r#"{"status":"archived"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let live = make_edit_proposal(&app, "单条在途标注验证").await;

    async fn get(app: &axum::Router, id: &str, q: &str) -> serde_json::Value {
        let resp = bearer(app, BOOTSTRAP, "GET", &format!("/api/memories/{id}{q}"), "").await;
        assert_eq!(resp.status(), StatusCode::OK);
        json_body(resp).await
    }
    let v = get(&app, &applied, "").await;
    assert_eq!(v["proposal_applied"], true, "已应用的提案行 → true");
    let v = get(&app, &rejected, "").await;
    assert_eq!(v["proposal_applied"], false, "未应用的提案行 → false");
    let v = get(&app, &live, "").await;
    assert_eq!(v["status"], "pending", "夹具自证：在途");
    assert!(v.get("proposal_applied").is_none(), "在途提案行不带键");
    // `?at=` 历史读不带键（终局标注是现状读的投影）
    let v = get(&app, &applied, "?at=2999-01-01T00:00:00Z").await;
    assert!(v.get("as_of").is_some(), "as-of 读带 as_of 键");
    assert!(v.get("proposal_applied").is_none(), "as-of 不带键");
    assert!(
        v.get("viewer_role").is_none(),
        "as-of 也不带角色位（文档明说）"
    );
}

/// `GET /api/memories/{id}?quiet=true` 是看一眼、不刷 recency 的读：应答与缺省读同形
/// （提案行照常回填 `proposal_target_pinned`）、本行 `last_accessed_at` 不动；判权不变（无读权 403、
/// 不在场 404）；`quiet=false` 与缺省读照旧触；`at` 与 `quiet` 并带以 `at` 为准。
#[tokio::test]
async fn get_quiet_reads_the_row_without_touching_recency() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "静读验证的原始正文，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    let resp = propose_edit(&app, &t, "静读验证的提案修改内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let p = json_body(resp).await["id"].as_str().unwrap().to_string();
    assert_eq!(
        last_accessed(&lt, &p).await,
        None,
        "夹具自证：提案行起初未触 recency"
    );

    // quiet 读：200、回填键照常在场、不触 recency
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{p}?quiet=true"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], p.as_str());
    assert_eq!(v["proposal_target_pinned"], true, "quiet 读照常回填置顶位");
    assert_eq!(
        v["viewer_role"], "admin",
        "quiet 读与缺省读同形：照常带角色位"
    );
    assert_eq!(
        last_accessed(&lt, &p).await,
        None,
        "quiet 读不触本行 last_accessed_at"
    );

    // quiet=false 显式 = 缺省读：触
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{p}?quiet=false"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let first = last_accessed(&lt, &p).await;
    assert!(first.is_some(), "quiet=false 走响读：已触");

    // 缺省读再触一次：前进
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{p}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let second = last_accessed(&lt, &p).await;
    assert_ne!(second, first, "缺省读之后 last_accessed_at 前进");

    // 判权不变：quiet 不是绕过判权的通道——无读权 403（且不触）、不在场 404
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let resp = bearer(
        &app,
        &bob,
        "GET",
        &format!("/api/memories/{p}?quiet=true"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "无读权 → 403");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        "/api/memories/01NOSUCHMEMORY00000000?quiet=true",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "不在场 → 404");

    // at 与 quiet 并带：以 at 为准（as-of 应答、不带回填键）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{p}?at=2999-01-01T00:00:00Z&quiet=true"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("as_of").is_some(), "as-of 读带 as_of 键");
    assert!(
        v.get("proposal_target_pinned").is_none(),
        "as-of 不带回填键"
    );
}

/// 批 N 四级：status 请求体带 `expected_target_pinned`（知情确认的前置
/// 条件）——apply 事务内与目标置顶态不符 → 409（提案留 pending、目标不
/// 动、无 applied 事件）；相符 → 200 应用；不带键在置顶目标上照常应用
/// （人工越过置顶保护的既有路径不变）。
#[tokio::test]
async fn status_expected_target_pinned_answers_409_on_mismatch() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "前置条件验证的原始正文内容，长度足够通过校验").await;
    let resp = propose_edit(&app, &t, "前置条件验证的提案修改内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let p = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 目标已置顶，请求声明「确认时看到的是未置顶」→ 409
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p}/status"),
        r#"{"status":"active","expected_target_pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "期望不符 → 409");
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("expected unpinned"),
        "409 文案点明期望：{v}"
    );

    // 零副作用：提案仍 pending、目标正文未改写、无 applied 事件
    let row = lt
        .store
        .get_memory_quiet(&p)
        .await
        .unwrap()
        .expect("提案行在场");
    assert_eq!(
        row.status,
        lingtai_types::model::MemoryStatus::Pending,
        "提案留 pending"
    );
    let row = lt
        .store
        .get_memory_quiet(&t)
        .await
        .unwrap()
        .expect("目标行在场");
    assert_eq!(
        row.body, "前置条件验证的原始正文内容，长度足够通过校验",
        "目标未被改写"
    );
    assert!(row.pinned, "置顶位不动");
    let applied = lt
        .store
        .list_events_by_kind("memory.edit_applied", 10)
        .await
        .unwrap();
    assert!(applied.is_empty(), "无 applied 事件");

    // 相符（重读后确认框转 danger → 带期望已置顶）→ 200 应用、置顶位保留
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p}/status"),
        r#"{"status":"active","expected_target_pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "期望相符 → 200");
    let v = json_body(resp).await;
    assert_eq!(v["id"], t.as_str(), "返回目标行");
    assert_eq!(
        v["body"], "前置条件验证的提案修改内容，长度足够通过校验",
        "已改写"
    );
    assert_eq!(v["pinned"], true, "置顶位保留");

    // 不带键在置顶目标上照常应用（人工越过置顶保护的既有路径）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &deprecate_uri(&t),
        r#"{"reason":"内容过时应废弃"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "弃用提案落库 → 200");
    let d = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{d}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "不带键照常应用 → 200");
    let v = json_body(resp).await;
    assert_eq!(v["status"], "conflict", "弃用已应用");
    assert_eq!(v["pinned"], true, "置顶位保留");
}

/// status 请求体带 `expected_proposal_version`（批准在途提案的内容版本前置条件）：调用方声明
/// 确认时看到的提案行链上最新快照号，apply 事务内比对。确认期间提案正文被 PATCH 过 → 409、
/// `error` 点名 "changed since review" 与两个号、提案 / 目标 / 事件零副作用；带新值 → 200 应用、
/// 目标拿到的是改过的正文；不带键照旧 200；负数 → 400；非整数 → 提取器 422（与
/// `expected_target_pinned` 同码、零副作用）；普通待审行带键 → 400（期望只对批准在途提案有对象）。
#[tokio::test]
async fn status_expected_proposal_version_answers_409_on_mismatch() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "提案版本前置条件的原始正文内容，长度足够通过校验").await;
    let resp = propose_edit(&app, &t, "提案版本前置条件的初始提案内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let p = json_body(resp).await["id"].as_str().unwrap().to_string();
    // 审核之后提案正文被 PATCH：旧行快照入链，链上最新快照号 1
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{p}"),
        r#"{"body":"提案版本前置条件的确认期间被改过的提案内容，长度足够通过校验"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "改提案正文 → 200");
    assert_eq!(
        versions(&app, &p).await.len(),
        1,
        "夹具：改过一次的提案行链上一条快照"
    );

    // 带审核时看到的旧值 0 → 409，文案点名提案与两个号
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p}/status"),
        r#"{"status":"active","expected_proposal_version":0}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "版本不符 → 409");
    let v = json_body(resp).await;
    assert_eq!(
        v["error"],
        format!("proposal {p} changed since review: latest version is 1, expected 0"),
        "409 文案点名提案与两个号：{v}"
    );

    // 零副作用：提案仍 pending 且是改过的正文、目标正文未改写、无 applied 事件
    let row = lt
        .store
        .get_memory_quiet(&p)
        .await
        .unwrap()
        .expect("提案行在场");
    assert_eq!(
        row.status,
        lingtai_types::model::MemoryStatus::Pending,
        "提案留 pending"
    );
    assert_eq!(
        row.body, "提案版本前置条件的确认期间被改过的提案内容，长度足够通过校验",
        "提案行不动"
    );
    let row = lt
        .store
        .get_memory_quiet(&t)
        .await
        .unwrap()
        .expect("目标行在场");
    assert_eq!(
        row.body, "提案版本前置条件的原始正文内容，长度足够通过校验",
        "目标未被改写"
    );
    assert!(
        lt.store
            .list_events_by_kind("memory.edit_applied", 10)
            .await
            .unwrap()
            .is_empty(),
        "无 applied 事件"
    );

    // 带重读之后看到的 1 → 200 应用，目标拿到的是改过的正文
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p}/status"),
        r#"{"status":"active","expected_proposal_version":1}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "版本相符 → 200");
    let v = json_body(resp).await;
    assert_eq!(v["id"], t.as_str(), "返回目标行");
    assert_eq!(
        v["body"], "提案版本前置条件的确认期间被改过的提案内容，长度足够通过校验",
        "已改写"
    );

    // 不带键照旧 200（没改过的提案；改过的也一样——不带键不比对）
    let t2 = make_target(&app, "不带键批准的原始正文内容，长度足够通过校验").await;
    let resp = propose_edit(&app, &t2, "不带键批准的提案修改内容，长度足够通过校验").await;
    let p2 = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{p2}"),
        r#"{"body":"不带键批准时改过的提案内容，长度足够通过校验"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{p2}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "不带键照常应用 → 200");
    assert_eq!(
        json_body(resp).await["body"],
        "不带键批准时改过的提案内容，长度足够通过校验",
        "不带键不比对：目标拿到改过的正文"
    );

    // 负数 → 400（请求写错了，不是视图过期）；JSON 语法错 → 400；非整数 → 提取器 422
    //（与 expected_target_pinned 同码）——三者都零副作用
    let t3 = make_target(&app, "畸形令牌验证的原始正文内容，长度足够通过校验").await;
    let resp = propose_edit(&app, &t3, "畸形令牌验证的提案修改内容，长度足够通过校验").await;
    let p3 = json_body(resp).await["id"].as_str().unwrap().to_string();
    for (body, status, mark) in [
        (
            r#"{"status":"active","expected_proposal_version":-1}"#,
            StatusCode::BAD_REQUEST,
            "must be a version number (>= 0), got -1",
        ),
        (
            r#"{"status":"active","expected_proposal_version":"abc"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
            "",
        ),
        (
            r#"{"status":"active","expected_proposal_version":"#,
            StatusCode::BAD_REQUEST,
            "",
        ),
    ] {
        let resp = bearer(
            &app,
            BOOTSTRAP,
            "POST",
            &format!("/api/memories/{p3}/status"),
            body,
        )
        .await;
        assert_eq!(resp.status(), status, "{body}：{}", body_string(resp).await);
        if !mark.is_empty() {
            let v = json_body(resp).await;
            assert!(
                v["error"].as_str().unwrap().contains(mark),
                "{body} 的 400 文案应含 {mark:?}：{v}"
            );
        }
    }
    let row = lt
        .store
        .get_memory_quiet(&p3)
        .await
        .unwrap()
        .expect("提案行在场");
    assert_eq!(
        row.status,
        lingtai_types::model::MemoryStatus::Pending,
        "被拒的请求零副作用：提案留 pending"
    );

    // 普通待审行带键 → 400（期望只对批准在途提案有对象）、行不动
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/memories",
        r#"{"type":"semantic","body":"普通待审行带版本期望的原始正文内容，长度足够通过校验"}"#,
    )
    .await;
    let plain = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{plain}/status"),
        r#"{"status":"active","expected_proposal_version":0}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "普通行带键 → 400");
    assert!(
        json_body(resp).await["error"]
            .as_str()
            .unwrap()
            .contains("expected_proposal_version applies only to approving a pending proposal"),
    );
    assert_eq!(
        lt.store
            .get_memory_quiet(&plain)
            .await
            .unwrap()
            .unwrap()
            .status,
        lingtai_types::model::MemoryStatus::Pending,
        "普通行不动"
    );
}

// ---- 写面拒绝保留的提案指针 ----

/// 某 scope 内的全部行（不分 status）。
async fn rows_in(lt: &Lingtai, scope: &str) -> Vec<lingtai_types::model::Memory> {
    lt.store
        .list_memories(None, None, Some(&[scope.to_string()]), None, None, 100, 0)
        .await
        .unwrap()
}

/// 行的最近访问时刻（静默读，自身不触 recency）。
async fn last_accessed(lt: &Lingtai, id: &str) -> Option<String> {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at
}

/// 以 bootstrap 身份 REST save，`sources` 是现成的 JSON 数组字面量。
async fn save_sources(app: &axum::Router, sources: &str) -> axum::http::Response<Body> {
    bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/memories",
        &format!(
            r#"{{"type":"episodic","body":"带指针的写面行正文，长度足够通过校验","sources":{sources}}}"#,
        ),
    )
    .await
}

/// 以 bootstrap 身份 upsert-by-source（`mtime` 取远期，不走 stale 拒更）。
async fn upsert_source(app: &axum::Router, source: &str, body: &str) -> axum::http::Response<Body> {
    bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/memories/upsert-by-source",
        &format!(r#"{{"source":"{source}","body":"{body}","mtime":9999999999.0}}"#),
    )
    .await
}

/// REST save：`sources` 带保留指针（`lt:` 打头——提案两族与其余族、裸前缀）
/// → 400、文案点名条目、零写入；条目中部、大写与缺冒号的相邻串照常 201。
#[tokio::test]
async fn save_rejects_reserved_pointers() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "写面拒绝用例的目标记忆，长度足够通过校验").await;
    for entry in [
        format!("lt:edit:{t}"),
        format!("lt:deprecate:{t}"),
        "lt:edit:".to_string(),
        format!("lt:edit:lt:deprecate:{t}"),
        "lt:t:mac-1:s-1:0123456789abcdef".to_string(),
        format!("lt:e:{t}"),
        "lt:".to_string(),
        "lt:x:1".to_string(),
    ] {
        let resp = save_sources(&app, &format!(r#"["{entry}"]"#)).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{entry} → 400");
        assert!(
            json_body(resp).await["error"]
                .as_str()
                .unwrap()
                .contains(&entry),
            "文案点名条目"
        );
    }
    let resp = save_sources(&app, r#"["file:a.md","lt:deprecate:x"]"#).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "混在普通条目里也拒");
    assert_eq!(
        rows_in(&lt, "personal:default").await.len(),
        1,
        "拒绝零写入，库内只有目标行"
    );

    // 正向对照：条目中部、大写与缺冒号的相邻串照常入库
    let resp = save_sources(
        &app,
        &format!(r#"["file:lt:edit:{t}","LT:t:x","ltedits:{t}"]"#),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "非 lt: 打头的条目不是保留指针"
    );
}

/// upsert-by-source：`source` 是保留指针（`lt:` 打头）→ 入口 400，先于判存
/// 探测——新建臂到不了（零写入）；库里有同 source 的存量伪造行时更新臂也
/// 到不了，且有无存量行同答（探不出存量行）。
#[tokio::test]
async fn upsert_by_source_rejects_reserved_pointer_at_entry() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "upsert 入口用例的目标记忆，长度足够通过校验").await;
    let pointer = format!("lt:edit:{t}");
    let body = "想并入既有条目的正文，长度足够通过校验";

    // 新建臂到不了：零写入
    for source in [
        pointer.clone(),
        "lt:edit:".to_string(),
        format!("lt:deprecate:{t}"),
        "lt:t:mac-1:s-1:0123456789abcdef".to_string(),
        "lt:file:a.md".to_string(),
        "lt:".to_string(),
    ] {
        let resp = upsert_source(&app, &source, body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{source} → 400");
    }
    assert_eq!(rows_in(&lt, "personal:default").await.len(), 1, "零写入");

    // 存量伪造行（写面拒绝保留指针之前经写面造出）：不先拒就会走更新臂改写它
    let legacy_body = "写面拒绝保留指针之前的伪造行正文，长度足够通过校验";
    let legacy = lt
        .store
        .add_memory(&NewMemory {
            body: legacy_body.into(),
            sources: vec![pointer.clone()],
            ..Default::default()
        })
        .await
        .unwrap();
    let before = last_accessed(&lt, &legacy.id).await;
    assert_eq!(before, None, "夹具自证：存量行的 last_accessed_at 起初为空");
    let resp = upsert_source(&app, &pointer, body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "有存量行也 400");
    assert_eq!(
        last_accessed(&lt, &legacy.id).await,
        before,
        "入口先于判存探测：被拒的请求不触行 recency"
    );
    let fresh = lt.get(&legacy.id).await.unwrap().unwrap();
    assert_eq!(fresh.body, legacy_body, "存量伪造行不被改写");

    // 正向对照：非 `lt:` 打头的 source 照常新建
    let resp = upsert_source(&app, "file:a.md", "普通条目的正文，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "普通 source 照常 upsert");
    assert_eq!(json_body(resp).await["created"], true, "新建");
}

/// 双用户链路（回归）：普通用户经写面造不出指向他人 scope 的提案行——
/// save 400、本人库零行；库里留着写面拒绝保留指针之前的伪造行（经存储层
/// 直种）时，批准仍 422、他人目标不动。
#[tokio::test]
async fn user_cannot_forge_cross_scope_proposal_via_write_face() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let victim_body = "他人个人库里的目标记忆，长度足够通过校验";
    let victim = make_target(&app, victim_body).await;

    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories",
        &format!(
            r#"{{"type":"episodic","body":"伪造提案行的正文，长度足够通过校验","sources":["lt:edit:{victim}"]}}"#
        ),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "写面带保留指针 → 400"
    );
    assert!(rows_in(&lt, "personal:bob").await.is_empty(), "本人库零行");

    // 存量伪造行：批准仍被 apply 事务的同 scope 守卫拒
    let legacy = lt
        .store
        .add_memory(&NewMemory {
            body: "写面拒绝保留指针之前的伪造行正文，长度足够通过校验".into(),
            scope: "personal:bob".into(),
            sources: vec![format!("lt:edit:{victim}")],
            ..Default::default()
        })
        .await
        .unwrap();
    let resp = bearer(
        &app,
        &bob,
        "POST",
        &format!("/api/memories/{}/status", legacy.id),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNPROCESSABLE_ENTITY,
        "存量伪造行批准 → 422：{}",
        body_string(resp).await
    );
    let fresh = lt.get(&victim).await.unwrap().unwrap();
    assert_eq!(fresh.body, victim_body, "他人目标不动");
    assert_eq!(fresh.status, MemoryStatus::Active, "他人目标状态不动");
}

/// 次序：入口守卫在 writer 门之前——对目标 scope 只有读权的用户带保留指针
/// 来 upsert 答 400（不是 403）；同一身份换普通 source 仍被 writer 门 403。
#[tokio::test]
async fn upsert_reserved_pointer_is_rejected_before_the_writer_gate() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    let t = make_target(&app, "只读次序用例的目标记忆，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/acl/personal:default",
        r#"{"user":"bob","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "ACL 限 reader 应落行");
    // 夹具自证：bob 对 personal:default 确有读权（读得到夹具的目标行）
    let resp = bearer(&app, &bob, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK, "reader 读得到目标 scope");
    let call = |source: &str| {
        format!(
            r#"{{"source":"{source}","scope":"personal:default","body":"只读用户的写入正文，长度足够通过校验","mtime":9999999999.0}}"#
        )
    };
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("lt:edit:"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "入口 400 先于 writer 门 403：{}",
        body_string(resp).await
    );
    // 同一身份、普通 source：writer 门照旧 403（门还在）
    let resp = bearer(
        &app,
        &bob,
        "POST",
        "/api/memories/upsert-by-source",
        &call("file:a.md"),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "普通 source 仍被 writer 门拒：{}",
        body_string(resp).await
    );
    // 两都被拒：请求写的 scope 里只有夹具的目标行，bob 的本人库零行
    assert_eq!(
        rows_in(&lt, "personal:default").await.len(),
        1,
        "personal:default 零新行"
    );
    assert!(rows_in(&lt, "personal:bob").await.is_empty(), "本人库零行");
}

// ---- 取行路径：判权先于副作用；存量伪造提案行的读路径 ----

/// 单条 GET 缺省分支：静默读 → 判读权 → 通过后才响读。无读权的请求 403 且
/// 不触该行 `last_accessed_at`；有读权照常 200 并触；不在场 404。
#[tokio::test]
async fn get_memory_authorizes_before_touching_recency() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    // 经存储层直种：last_accessed_at 起初为空
    let t = lt
        .store
        .add_memory(&NewMemory {
            body: "判权先于副作用的用例目标记忆，长度足够通过校验".into(),
            status: MemoryStatus::Active,
            ..Default::default()
        })
        .await
        .unwrap()
        .id;
    assert_eq!(
        last_accessed(&lt, &t).await,
        None,
        "夹具自证：起初未触 recency"
    );

    // bob 对 personal:default 无读权：403，且不触 recency
    let resp = bearer(&app, &bob, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "无读权 → 403");
    assert_eq!(
        last_accessed(&lt, &t).await,
        None,
        "被拒的读取不触该行 last_accessed_at"
    );

    // 有读权：200、应答体照常、触 recency
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["id"], t.as_str());
    assert_eq!(v["status"], "active");
    assert!(
        last_accessed(&lt, &t).await.is_some(),
        "有读权的读取触 recency"
    );

    // 不在场：404
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        "/api/memories/01NOSUCHMEMORY00000000",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "不在场 → 404");
}

/// 置顶位回填只认同 scope 的目标：存量伪造提案行（跨 scope、指针指向他人置顶
/// 目标）单条 GET 与列表都答 `proposal_target_pinned = false`——不为他人的行
/// 泄露那 1 bit；伪造行不占互斥、不被点名，同 scope 的合法提案照常 true。
#[tokio::test]
async fn pinned_backfill_ignores_cross_scope_target() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    // 他人（bootstrap）的置顶目标
    let t = make_target(&app, "置顶位回填的他人目标记忆，长度足够通过校验").await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    // 存量伪造提案行：bob 的库里、指针指向他人的目标
    let forged = lt
        .store
        .add_memory(&NewMemory {
            body: "存量伪造提案行的正文，长度足够通过校验".into(),
            scope: "personal:bob".into(),
            sources: vec![format!("lt:edit:{t}")],
            ..Default::default()
        })
        .await
        .unwrap();
    // bob 读自己的行：指针照常解析，置顶位不外露
    let resp = bearer(
        &app,
        &bob,
        "GET",
        &format!("/api/memories/{}", forged.id),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "属主读自己的行");
    let v = json_body(resp).await;
    assert_eq!(v["proposal_target"], t.as_str(), "指针照常解析");
    assert_eq!(v["proposal_target_pinned"], false, "他人目标的置顶位不外露");
    let rows = json_body(bearer(&app, &bob, "GET", "/api/memories?status=pending", "").await).await;
    let row = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == forged.id.as_str())
        .expect("伪造行在 bob 的 pending 列表");
    assert_eq!(row["proposal_target_pinned"], false, "列表同一口径");
    // 同 scope 的合法提案：照常落库（伪造行不占互斥）、照常答 true
    let resp = propose_edit(&app, &t, "同 scope 合法提案的修改内容，长度足够通过校验").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "伪造行不占互斥 → 合法提案落库"
    );
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();
    let v =
        json_body(bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{pid}"), "").await).await;
    assert_eq!(v["proposal_target_pinned"], true, "同 scope → true");
    // 再提一条 → 409 点名同 scope 的在席提案（不是伪造行）
    let resp = propose_edit(&app, &t, "第二条合法提案的修改内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "同 scope 在席 → 409");
    assert_eq!(
        json_body(resp).await["existing_proposal_id"],
        pid.as_str(),
        "点名同 scope 的在席提案"
    );
}

/// upsert 判存探测走静默读：前缀扫到的候选行（sources 仅前缀相同的邻居）不被触
/// recency；`source` 空白即 400（空串的前缀扫描命中全库），零写入、零触碰。
#[tokio::test]
async fn upsert_probe_is_quiet_and_blank_source_is_rejected() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    // 前缀邻居：sources = ["file:a.md2"]，不是精确命中
    let neighbor = lt
        .store
        .add_memory(&NewMemory {
            body: "前缀邻居行的正文，长度足够通过校验".into(),
            sources: vec!["file:a.md2".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        last_accessed(&lt, &neighbor.id).await,
        None,
        "夹具自证：邻居行起初未触 recency"
    );

    // source 空白 → 400、文案点名参数、零写入、不触任何行
    for source in ["", "   "] {
        let resp = upsert_source(&app, source, "空 source 的请求正文，长度足够通过校验").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{source:?} → 400");
        let body = body_string(resp).await;
        assert!(
            body.contains("parameter `source` must not be empty"),
            "文案点名参数：{body}"
        );
    }
    assert_eq!(rows_in(&lt, "personal:default").await.len(), 1, "零写入");
    assert_eq!(
        last_accessed(&lt, &neighbor.id).await,
        None,
        "被拒的请求不触任何行"
    );

    // 精确 source 是新键 → 新建；邻居行（只是前缀相同）不被触 recency
    let resp = upsert_source(&app, "file:a.md", "精确命中的新条目正文，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "新建 → 200");
    assert_eq!(json_body(resp).await["created"], true, "新建");
    assert_eq!(
        last_accessed(&lt, &neighbor.id).await,
        None,
        "探测不触候选行 recency"
    );
}

/// 三条写面（PATCH / edit-proposal / deprecate-proposal）的取行序：静默读 → 缺 id
/// 404 → 判 Writer 403 → 通过后才响读。无写权的请求 403 且不触该行
/// `last_accessed_at`；有写权照常 200 并触；不在场 404。
#[tokio::test]
async fn write_faces_authorize_before_touching_recency() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    // 三条路由各用一行（单开互斥：同一目标不能同时挂两条提案）；经存储层
    // 直种：last_accessed_at 起初为空
    let seed = |body: &str| NewMemory {
        body: body.into(),
        status: MemoryStatus::Active,
        ..Default::default()
    };
    let t_patch = lt
        .store
        .add_memory(&seed("PATCH 的目标记忆，长度足够通过校验"))
        .await
        .unwrap()
        .id;
    let t_edit = lt
        .store
        .add_memory(&seed("编辑提案的目标记忆，长度足够通过校验"))
        .await
        .unwrap()
        .id;
    let t_deprecate = lt
        .store
        .add_memory(&seed("废弃提案的目标记忆，长度足够通过校验"))
        .await
        .unwrap()
        .id;
    let faces: [(&str, &str, String, &str); 3] = [
        (
            "PATCH",
            "PATCH",
            format!("/api/memories/{t_patch}"),
            r#"{"pinned":true}"#,
        ),
        (
            "edit-proposal",
            "POST",
            format!("/api/memories/{t_edit}/edit-proposal"),
            r#"{"body":"改写后的记忆正文"}"#,
        ),
        (
            "deprecate-proposal",
            "POST",
            format!("/api/memories/{t_deprecate}/deprecate-proposal"),
            r#"{"reason":"内容已过时"}"#,
        ),
    ];
    let targets = [
        ("PATCH", &t_patch),
        ("edit-proposal", &t_edit),
        ("deprecate-proposal", &t_deprecate),
    ];
    for (ctx, id) in &targets {
        assert_eq!(
            last_accessed(&lt, id).await,
            None,
            "夹具自证：{ctx} 的目标行起初未触 recency"
        );
    }

    // bob 对 personal:default 无写权：三条都是 403，且不触 recency
    for (ctx, method, uri, body) in &faces {
        let resp = bearer(&app, &bob, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{ctx}：无写权 → 403");
    }
    for (ctx, id) in &targets {
        assert_eq!(
            last_accessed(&lt, id).await,
            None,
            "{ctx}：被拒的请求不触该行 last_accessed_at"
        );
    }

    // 有写权（bootstrap）：三条都 200，各触一次
    for (ctx, method, uri, body) in &faces {
        let resp = bearer(&app, BOOTSTRAP, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::OK, "{ctx}：有写权 → 200");
    }
    for (ctx, id) in &targets {
        assert!(
            last_accessed(&lt, id).await.is_some(),
            "{ctx}：有写权的编辑触该行 recency"
        );
    }

    // 不在场：三条都 404
    for (ctx, method, uri, body) in [
        (
            "PATCH",
            "PATCH",
            "/api/memories/01NOSUCHMEMORY00000000",
            r#"{"pinned":true}"#,
        ),
        (
            "edit-proposal",
            "POST",
            "/api/memories/01NOSUCHMEMORY00000000/edit-proposal",
            r#"{"body":"改写后的记忆正文"}"#,
        ),
        (
            "deprecate-proposal",
            "POST",
            "/api/memories/01NOSUCHMEMORY00000000/deprecate-proposal",
            r#"{"reason":"内容已过时"}"#,
        ),
    ] {
        let resp = bearer(&app, BOOTSTRAP, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{ctx}：不在场 → 404");
    }
}
