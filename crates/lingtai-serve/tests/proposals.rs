//! M51 REST 提案端点（spec §5）：Writer 门 / 校验错误映射 / 单开互斥 /
//! 批准-apply 端到端（REST 与 UI 两路）/ 驳回零副作用 / actor 回落。
//!
//! 错误映射断言以 api.rs `error_response` **既有实现**为准（brief 草拟的
//! "422" 与既有映射不符处按任务裁定改落实际码）：`CoreError::Invalid` →
//! 400、`NotFound` → 404、`IllegalTransition` → 422——提案面全空体 /
//! semantic 短 body / 单开互斥 / deprecate 缺 reason 均走 `Invalid`，
//! 故一律 400。

mod common;

use common::authed_test_app;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::Lingtai;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::{AppState, build_router};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参；身份恒 "default"）。
const BOOTSTRAP: &str = "tok-m51-bootstrap";

/// 测试数据目录守卫（同 tests/users.rs：tantivy 收尾线程异步，小步重试清理）。
struct DataDir {
    inner: Option<tempfile::TempDir>,
}

impl DataDir {
    fn new() -> DataDir {
        DataDir {
            inner: Some(tempfile::tempdir().unwrap()),
        }
    }

    fn path(&self) -> &Path {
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

/// bootstrap 超管经 `POST /api/users` 建号拿 token（tests/users.rs:101 同款
/// 生产链路，token 服务端生成一次性可见）。
async fn create_user_via_api(app: &axum::Router, username: &str) -> String {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        &format!(r#"{{"username":"{username}","is_admin":false}}"#),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "bootstrap 建号 {username} 应 201"
    );
    let v = json_body(resp).await;
    v["token"].as_str().expect("建号响应应含 token").to_string()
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

/// UI 表单 POST 头（bootstrap cookie + form content-type；tests/users.rs
/// `ui_root_form` 同款）。
fn ui_form_headers() -> Vec<(String, String)> {
    vec![
        ("cookie".to_string(), format!("lingtai_auth={BOOTSTRAP}")),
        (
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
    ]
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

    // 断言 3：单开互斥——同目标已有 pending 提案（edit 或 deprecate 任一
    // kind 的指针命中）→ 第二次提案 400 "an open proposal already exists"
    let resp = propose_edit(&app, &t, "另一份提案内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "二次提案应被互斥拒");
    assert!(
        body_string(resp)
            .await
            .contains("an open proposal already exists"),
        "互斥文案逐字命中"
    );
    // 跨 kind 同源互斥：edit 提案在场 → deprecate 提案同拒
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{t}/deprecate-proposal"),
        r#"{"reason":"内容过时应废弃"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "跨 kind 互斥同拒");
    assert!(
        body_string(resp)
            .await
            .contains("an open proposal already exists")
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
    let bob = create_user_via_api(&app, "bob").await;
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

// ---- 断言 8：UI 批准同径——同一门面 apply 分支（303 PRG → 目标行生效） ----

#[tokio::test]
async fn ui_approval_same_facade_branch() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "UI 批准前目标记忆的原始内容，长度足够通过校验").await;
    let new_body = "UI 批准后目标记忆应携带的提案内容";

    let resp = propose_edit(&app, &t, new_body).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();

    // POST /ui/memories/{p}/status 表单 status=active（PRG → 303）
    let resp = req(
        &app,
        "POST",
        &format!("/ui/memories/{pid}/status"),
        &ui_form_headers(),
        "status=active",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "UI 批准 PRG 303");

    // 目标行生效（同门面 apply 分支——UI 传入 reason "ui: 批准" 被
    // apply 分支覆盖为常量）
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["status"], "active");
    assert_eq!(v["body"], new_body, "UI 批准后目标 body = 提案内容");

    // 提案行归档 + 版本链 reason = 门面常量（非 "ui: 批准"）
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{pid}"), "").await;
    assert_eq!(json_body(resp).await["status"], "archived");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{t}/versions"),
        "",
    )
    .await;
    let versions = json_body(resp).await;
    assert_eq!(versions.as_array().unwrap().len(), 2, "夹具批准 + apply");
    assert_eq!(
        versions[1]["reason"], "edit proposal apply",
        "apply 分支透传常量 reason（UI 的 'ui: 批准' 不落目标版本链）"
    );
}

// ---- actor 回落：无鉴权态 x-lingtai-actor 头（R-M51-7 rest 面=传输身份） ----

#[tokio::test]
async fn no_auth_actor_falls_back_to_header() {
    let dir = DataDir::new();
    // 无鉴权 router（identities=None）：guard.actor() 恒 None → actor
    // 回落 x-lingtai-actor 头（缺省 "human:anonymous"）
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        lt: Arc::clone(&lt),
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
        },
        // M50 AppState 新增字段（[auth.ldap] 未配 = None，现状零漂移）
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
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
