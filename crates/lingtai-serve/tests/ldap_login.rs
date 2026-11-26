//! M50 Task 4 LDAP login 集成测试（MockVerifier 注入 AppState；生产
//! router 全链 oneshot；tempdir 作 data_dir；身份源 = bootstrap 超管 +
//! users 表——`AuthIdentities::db_backed` 生产形态）。
//!
//! 覆盖面（brief 十项语义）：JIT 建号 200+created=true（发出 token 走
//! `/api/index` 认证通过）/ 同名（管理员预建）created=false / disabled
//! 403 / 白名单与 `default` 400（先于 LDAP——不触外呼）/ 缺字段 422 /
//! 凭据错 401 / Unreachable 503（细节不外泄）/ **未配置恒 404**（畸形
//! body 与带凭证请求同 404——管道序）/ 审计三事件形状（payload 含
//! username+label，无密码无 token；actor=登录者本人）/ 中间件放行位
//!（配置态 POST /login 放行后 405——handler 归 Task 7；未配置态
//! POST /login 落回既有 401）。

mod common;

use common::{authed_test_app, ldap_test_app};
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_serve::LdapCfg;
use lingtai_serve::ldap::{LdapError, MockVerifier};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-m50-ldap-test";
/// 既有用户身份探针用的固定端点路径。
const PROBE: &str = "/api/index";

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

/// 任意 method + 头（owned，免生命周期纠缠）+ body 的请求。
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

/// JSON body 请求头（axum Json 提取器要求 content-type）。
fn json_headers() -> Vec<(String, String)> {
    vec![("content-type".to_string(), "application/json".to_string())]
}

/// Bearer 探针（既有 token 认证面回归）。
async fn bearer_probe(app: &axum::Router, token: &str) -> StatusCode {
    req(
        app,
        "GET",
        PROBE,
        &[("authorization".to_string(), format!("Bearer {token}"))],
        "",
    )
    .await
    .status()
}

/// POST /api/auth/login（JSON body）。
async fn login(app: &axum::Router, body: &str) -> axum::http::Response<Body> {
    req(app, "POST", "/api/auth/login", &json_headers(), body).await
}

/// 装配配置态 app（直绑形态配置 + 默认放行 Mock；测试侧共享 Arc 可
/// script/recorded）。
fn configured_app(dir: &Path) -> (axum::Router, Arc<lingtai_core::Lingtai>, Arc<MockVerifier>) {
    let mock = Arc::new(MockVerifier::new());
    let ldap = LdapCfg {
        url: "ldap://ldap.example.com:389".into(),
        dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
        ..LdapCfg::default()
    };
    let (app, lt) = ldap_test_app(dir, BOOTSTRAP, ldap, Arc::clone(&mock));
    (app, lt, mock)
}

/// 以 bootstrap 超管建号拿 token（tests/users.rs 同链路）。
async fn create_user_via_api(app: &axum::Router, username: &str) -> String {
    let resp = req(
        app,
        "POST",
        "/api/users",
        &[
            ("authorization".to_string(), format!("Bearer {BOOTSTRAP}")),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        &format!(r#"{{"username":"{username}"}}"#),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "bootstrap 建号 {username} 应 201"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v["token"].as_str().expect("建号响应应含 token").to_string()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

// ---- 管道主干：JIT 建号 + token 换发 + 认证通过 ----

/// JIT：LDAP 验证通过 → 建号（恒非超管）+ 换发 token；200
/// `{username, token, created:true}`；发出的 token 走 `/api/index`
/// 认证通过（多 token 表 → 中间件 DB 源全链）；label 缺省 "login"
///（审计事件 payload 侧断言）。
#[tokio::test]
async fn jit_login_creates_user_and_token_authenticates() {
    let dir = DataDir::new();
    let (app, lt, mock) = configured_app(dir.path());

    let resp = login(&app, r#"{"username":"alice","password":"pw-hush-1"}"#).await;
    assert_eq!(resp.status(), StatusCode::OK, "JIT 首登应 200");
    let v = json_body(resp).await;
    assert_eq!(v["username"], "alice");
    assert_eq!(
        v["created"],
        serde_json::json!(true),
        "JIT 建号 created=true"
    );
    let token = v["token"].as_str().expect("应含 token").to_string();
    assert_eq!(token.len(), 64, "服务端生成 64 hex（generate_user_token）");

    // 建号形态：非超管、未禁用
    let u = lingtai_core::backend::StoreBackend::get_user(&*lt.store, "alice")
        .await
        .unwrap()
        .expect("JIT 应建号");
    assert!(!u.is_admin, "JIT 建号恒非超管（R-M50-3：登录路径不提权）");
    assert!(u.disabled_at.is_none());

    // 发出的 token 走认证面：通过；无凭证仍 401
    assert_eq!(
        bearer_probe(&app, &token).await,
        StatusCode::OK,
        "login 换发 token 应通过认证"
    );
    assert_eq!(
        req(&app, "GET", PROBE, &[], "").await.status(),
        StatusCode::UNAUTHORIZED,
        "无凭证照旧 401"
    );

    // Mock 收到的是验证面输入（username 原样；密码只进协议报文/不进日志）
    assert_eq!(
        mock.recorded(),
        vec![("alice".to_string(), "pw-hush-1".to_string())],
        "verify 收到 (username, password)"
    );

    // label 缺省 "login"：token_issued 事件 payload 侧
    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &["user.token_issued".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(
        payloads[0].1.as_ref().unwrap()["label"],
        "login",
        "label 缺省 login"
    );
}

/// 同名（管理员预建）登录：created=false；新 token 与建号 token 并存
/// （多 token 语义——互不踢）；label 入 user_tokens 行。
#[tokio::test]
async fn existing_user_login_created_false_and_label_recorded() {
    let dir = DataDir::new();
    let (app, lt, _mock) = configured_app(dir.path());

    let admin_tok = create_user_via_api(&app, "bob").await;
    let resp = login(
        &app,
        r#"{"username":"bob","password":"pw2","label":"cli@macbook"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        v["created"],
        serde_json::json!(false),
        "预建号 created=false"
    );
    let login_tok = v["token"].as_str().unwrap().to_string();
    assert_ne!(login_tok, admin_tok, "换发新 token");

    // 双 token 并存：各自认证通过；行 label 如实（建号 "created" / 登录
    // label 入 issue_token）
    assert_eq!(bearer_probe(&app, &admin_tok).await, StatusCode::OK);
    assert_eq!(bearer_probe(&app, &login_tok).await, StatusCode::OK);
    let toks = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "bob")
        .await
        .unwrap();
    let labels: Vec<&str> = toks.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, vec!["created", "cli@macbook"], "label 逐行如实");
}

/// disabled 用户：LDAP 验证通过仍 403（拒登不自动恢复）；不发新 token；
/// 禁用即既有 token 全失效（认证面 JOIN 过滤）。
#[tokio::test]
async fn disabled_user_login_denied_403() {
    let dir = DataDir::new();
    let (app, lt, _mock) = configured_app(dir.path());

    let made_tok = create_user_via_api(&app, "carol").await;
    let resp = req(
        &app,
        "POST",
        "/api/users/carol/disable",
        &[("authorization".to_string(), format!("Bearer {BOOTSTRAP}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "预置禁用");

    let resp = login(&app, r#"{"username":"carol","password":"pw3"}"#).await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "disabled 拒登 403");
    let toks = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "carol")
        .await
        .unwrap();
    assert_eq!(toks.len(), 1, "拒登不发新 token（仅建号首枚在表）");
    assert_eq!(
        bearer_probe(&app, &made_tok).await,
        StatusCode::UNAUTHORIZED,
        "禁用即全部 token 认证失效"
    );
}

/// 白名单与保留名：非法 username / "default" → 400，且**先于 LDAP**
///（verify 未被调用——组织外输入不触外呼）。
#[tokio::test]
async fn invalid_username_and_default_rejected_400_before_ldap() {
    let dir = DataDir::new();
    let (app, _lt, mock) = configured_app(dir.path());

    for bad in ["Alice", "a:b", "-lead", "也有中文", "default"] {
        let body = format!(r#"{{"username":"{bad}","password":"pw"}}"#);
        let resp = login(&app, &body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{bad:?} 应 400");
    }
    assert!(
        mock.recorded().is_empty(),
        "白名单先于 verify：非法输入不触 LDAP：{:?}",
        mock.recorded()
    );
}

/// 缺字段：serde 拒收 → 422（username/password 任一缺失）。
#[tokio::test]
async fn missing_fields_422() {
    let dir = DataDir::new();
    let (app, _lt, _mock) = configured_app(dir.path());

    for body in [
        r#"{}"#,
        r#"{"username":"alice"}"#,
        r#"{"password":"pw"}"#,
        "not-json",
    ] {
        let resp = login(&app, body).await;
        assert_eq!(
            resp.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body} 应 422"
        );
    }
}

/// 凭据错：401；不建号、不发 token、不记审计。
#[tokio::test]
async fn invalid_credentials_401_no_side_effects() {
    let dir = DataDir::new();
    let (app, lt, mock) = configured_app(dir.path());
    mock.script(Err(LdapError::InvalidCredentials));

    let resp = login(&app, r#"{"username":"mallory","password":"wrong"}"#).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "凭据错 401");
    assert!(
        lingtai_core::backend::StoreBackend::get_user(&*lt.store, "mallory")
            .await
            .unwrap()
            .is_none(),
        "验证未过不建号"
    );
    let events = lingtai_core::backend::StoreBackend::list_recent_events(&*lt.store, 10)
        .await
        .unwrap();
    assert!(
        events.is_empty(),
        "失败登录不记审计事件（spec §6）：{events:?}"
    );
}

/// 上游不可达：503；响应体通用文案（细节只进日志，不外泄内文）。
#[tokio::test]
async fn unreachable_503_generic_body() {
    let dir = DataDir::new();
    let (app, lt, mock) = configured_app(dir.path());
    mock.script(Err(LdapError::Unreachable(
        "ldap://ldap.example.com:389 connection refused (secret-detail)".into(),
    )));

    let resp = login(&app, r#"{"username":"dave","password":"pw5"}"#).await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE, "上游错 503");
    let v = json_body(resp).await;
    let body = v.to_string();
    assert!(
        !body.contains("secret-detail") && !body.contains("connection refused"),
        "503 通用文案，细节不外泄：{body}"
    );
    assert!(
        lingtai_core::backend::StoreBackend::get_user(&*lt.store, "dave")
            .await
            .unwrap()
            .is_none(),
        "验证未过不建号"
    );
}

/// 未配置（零漂移铁则）：`/api/auth/login` 恒 404——无凭证/畸形 body/
/// 带有效凭证三形态皆 404（中间件面与 handler 面双兜；管道序：未配置
/// 优先于缺字段 422）。`POST /login` 落回既有 401（Task 7 前无表单
/// handler，现状行为不动）。
#[tokio::test]
async fn unconfigured_login_always_404() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let resp = login(&app, r#"{"username":"alice","password":"pw"}"#).await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "未配置：合法 body 404"
    );
    let resp = login(&app, "garbage-not-json").await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "未配置：畸形 body 也 404（未配置优先于 422）"
    );
    let resp = req(
        &app,
        "POST",
        "/api/auth/login",
        &[
            ("authorization".to_string(), format!("Bearer {BOOTSTRAP}")),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        r#"{"username":"alice","password":"pw"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "未配置：带凭证也 404");
    let resp = req(
        &app,
        "POST",
        "/login",
        &[(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )],
        "username=alice&password=pw",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "POST /login 未配置落回既有 401"
    );
}

/// 审计三事件形状：JIT 登录 → user.created + user.ldap_login +
/// user.token_issued；payload 含 username + label，不含密码与 token；
/// actor = 登录者本人 `human:<username>`。
#[tokio::test]
async fn login_audit_events_shape() {
    let dir = DataDir::new();
    let (app, lt, _mock) = configured_app(dir.path());

    let resp = login(
        &app,
        r#"{"username":"erin","password":"pw-hush-9","label":"login@web"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let token = json_body(resp).await["token"].as_str().unwrap().to_string();

    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &[
            "user.created".to_string(),
            "user.ldap_login".to_string(),
            "user.token_issued".to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(payloads.len(), 3, "三事件齐落：{payloads:?}");
    for (kind, payload) in &payloads {
        let p = payload.as_ref().expect("{kind} 应有 payload");
        assert_eq!(p["username"], "erin", "{kind} payload 含 username");
        assert_eq!(p["label"], "login@web", "{kind} payload 含 label");
        assert!(
            !p.to_string().contains("pw-hush-9"),
            "{kind} payload 不含密码"
        );
        assert!(!p.to_string().contains(&token), "{kind} payload 不含 token");
        assert!(
            p.get("password").is_none() && p.get("token").is_none(),
            "{kind} payload 只含 username/label"
        );
    }
    // actor：登录者本人（免鉴权端点无操作者身份——身份即登录主体）
    let events = lingtai_core::backend::StoreBackend::list_recent_events(&*lt.store, 10)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .all(|(_id, _kind, actor, _at)| actor == "human:erin"),
        "审计 actor 应为登录者 human:erin：{events:?}"
    );
}

/// 中间件放行位（M50 Task 4）：配置态 POST /login 放行（handler 归
/// Task 7——当前路由面 405）；GET /api/auth/login 非公开面照旧 401
///（放行仅限 POST）。
#[tokio::test]
async fn login_middleware_gates_post_login_route() {
    let dir = DataDir::new();
    let (app, _lt, _mock) = configured_app(dir.path());

    let resp = req(
        &app,
        "POST",
        "/login",
        &[(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )],
        "username=alice&password=pw",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::METHOD_NOT_ALLOWED,
        "配置态 POST /login 放行至路由面（无 handler → 405，Task 7 落地）"
    );
    let resp = req(&app, "GET", "/api/auth/login", &[], "").await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "GET 非公开面：放行仅限 POST"
    );
}
