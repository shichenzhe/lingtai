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
//!（配置态 POST /login 放行至表单 handler；未配置态 POST /login 无凭证
//! 落回既有 401、带有效凭证 404——Task 7 UI 面同口径）。
//!
//! M50 Task 7 加 UI /login 面：未配置态 GET /login **逐字节**零漂移
//!（golden 快照）/ 配置态表单 + POST 302+Set-Cookie + 密码卫生。

mod common;

use common::{DataDir, authed_test_app, create_user_token, ldap_test_app};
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

/// 响应体原样字节（HTML 断言面）。
async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// UI 表单 POST 头（form-urlencoded）。
fn form_headers() -> Vec<(String, String)> {
    vec![(
        "content-type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    )]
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

    let admin_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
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

    let made_tok = create_user_token(&app, BOOTSTRAP, "carol").await;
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

/// 中间件放行位（M50 Task 4；Task 7 起 handler 已落地）：配置态
/// POST /login 免鉴权放行至表单 handler（默认放行 Mock → 302 + Set-Cookie
/// ——管道细节在 `login_form_flow_*` 锁）；GET /api/auth/login 非公开面
/// 照旧 401（放行仅限 POST）。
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
        StatusCode::FOUND,
        "配置态 POST /login 放行至表单 handler（Task 7 落地 → 302 回首页）"
    );
    assert!(
        resp.headers().get(axum::http::header::SET_COOKIE).is_some(),
        "登录成功下发 Set-Cookie"
    );
    let resp = req(&app, "GET", "/api/auth/login", &[], "").await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "GET 非公开面：放行仅限 POST"
    );
}

// ---- M50 Task 7：UI /login 面（条件表单 + POST 管道 + 未配置零漂移） ----

/// 未配置态 GET /login：响应体与 M8 起的静态提示页**逐字节相等**（零漂移
/// 断言——golden 快照钉死整页字节；后续任何触碰 /login 渲染路径的改动
/// 若影响未配置态，本用例即红）。
#[tokio::test]
async fn unconfigured_login_page_bytes_unchanged() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let resp = req(&app, "GET", "/login", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    if body != GOLDEN_LOGIN_PAGE {
        // 排障面：实际字节落盘比对（golden 更新须走有意识的快照修订）
        std::fs::write("/tmp/lingtai-login-actual.html", &body).ok();
    }
    assert_eq!(
        body, GOLDEN_LOGIN_PAGE,
        "未配置态 /login 逐字节零漂移（实际体已落 /tmp/lingtai-login-actual.html）"
    );
}

/// golden 快照（捕获于 Task 7 落地前的未配置态响应）。
const GOLDEN_LOGIN_PAGE: &str = r##"<!doctype html>
<html lang="zh">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>登录 · 灵台</title><style>
:root { color-scheme: light dark; }
:root {
  --bg: #f6f7f9; --bg-raised: #ffffff; --bg-inset: #eceef2;
  --fg: #1c2126; --fg-muted: #5b6470; --fg-faint: #8a92a0;
  --border: #e2e5ea; --border-strong: #c8cdd6;
  --accent: #4f46e5; --accent-hover: #4338ca; --accent-fg: #ffffff;
  --accent-soft: rgba(79, 70, 229, .10);
  --danger: #b42318; --danger-soft: rgba(180, 35, 24, .08);
  --ok: #147a3d; --ok-soft: rgba(20, 122, 61, .08);
  --radius: 8px; --radius-s: 5px;
  --shadow: 0 1px 2px rgba(16, 20, 26, .05);
  --mono: ui-monospace, "SF Mono", Menlo, Consolas, "Liberation Mono", monospace;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #101318; --bg-raised: #181d24; --bg-inset: #0b0e12;
    --fg: #e5e9ef; --fg-muted: #9aa4b2; --fg-faint: #69727f;
    --border: #272d37; --border-strong: #3b4350;
    --accent: #8b95f8; --accent-hover: #a1aaf9; --accent-fg: #12141c;
    --accent-soft: rgba(139, 149, 248, .16);
    --danger: #f5736a; --danger-soft: rgba(245, 115, 106, .10);
    --ok: #4cc38a; --ok-soft: rgba(76, 195, 138, .10);
    --shadow: none;
  }
}
html { background: var(--bg); }
body { font: 15px/1.65 system-ui, -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif; margin: 0; background: var(--bg); color: var(--fg); }
a { color: var(--accent); }
a:hover { color: var(--accent-hover); }
h1 { font-size: 1.45rem; line-height: 1.3; margin: 0 0 1.1rem; letter-spacing: -.01em; }
h2 { font-size: 1.13rem; margin: 2.2rem 0 .7rem; }
h3 { font-size: 1rem; margin: 1.5rem 0 .5rem; }
/* 顶栏：sticky、raised 背景 + 底边框；品牌居左、管理链接靠右分组 */
.site-header { position: sticky; top: 0; z-index: 20; background: var(--bg-raised); border-block-end: 1px solid var(--border); }
nav.top { display: flex; align-items: center; flex-wrap: wrap; gap: .15rem; max-width: 76rem; margin: 0 auto; padding: .55rem 1rem; font-size: .875rem; }
nav.top a { color: var(--fg-muted); text-decoration: none; padding: .35rem .6rem; border-radius: var(--radius-s); white-space: nowrap; }
nav.top a:hover { color: var(--fg); background: var(--bg-inset); }
nav.top a.brand { color: var(--fg); font-weight: 700; font-size: 1rem; margin-inline-end: .5rem; }
nav.top a.brand::before { content: "◆"; color: var(--accent); font-size: .75em; margin-inline-end: .45rem; vertical-align: 1px; }
nav.top .admin { margin-inline-start: auto; display: inline-flex; gap: .15rem; padding-inline-start: .75rem; border-inline-start: 1px solid var(--border); }
/* 当前页高亮（body.page-X 纯 CSS 匹配，零 JS）。属性选择器统一单引号：
   双引号形态会与测试的导航泄漏 contains 断言撞子串（本注释亦避开该形态） */
body.page-home nav.top a[href='/']:not(.brand),
body.page-memories nav.top a[href='/memories'],
body.page-transcripts nav.top a[href='/transcripts'],
body.page-review nav.top a[href='/review'],
body.page-handoffs nav.top a[href='/handoffs'],
body.page-stats nav.top a[href='/stats'],
body.page-acl nav.top a[href='/acl'],
body.page-users nav.top a[href='/users'],
body.page-tokens nav.top a[href='/users'],
body.page-teams nav.top a[href='/teams'] { color: var(--fg); background: var(--accent-soft); font-weight: 600; }
/* 记忆浏览页：三层视图胶囊切换 + 筛选表单 + 分页条 */
.views { display: flex; flex-wrap: wrap; gap: .35rem; margin: 0 0 1rem; font-size: .875rem; }
.views a { color: var(--fg-muted); text-decoration: none; padding: .28rem .75rem; border-radius: 999px; border: 1px solid var(--border); background: var(--bg-raised); }
.views a:hover { color: var(--fg); background: var(--bg-inset); }
.views a.cur { color: var(--accent-fg); background: var(--accent); border-color: var(--accent); font-weight: 600; }
/* 团队·项目合并页：左栏团队清单（raised 卡片 + 纵列链接）+ 右面板 Tab 条 */
.team-layout { display: grid; grid-template-columns: 15rem minmax(0, 1fr); gap: 1.25rem; align-items: start; }
.team-side { background: var(--bg-raised); border: 1px solid var(--border); border-radius: var(--radius); padding: .45rem; box-shadow: var(--shadow); }
.team-side h2 { margin: .3rem .5rem .5rem; font-size: .8rem; color: var(--fg-muted); text-transform: none; letter-spacing: .05em; }
.team-side a { display: block; padding: .35rem .6rem; border-radius: var(--radius-s); color: var(--fg-muted); text-decoration: none; font-size: .9rem; overflow-wrap: anywhere; }
.team-side a:hover { color: var(--fg); background: var(--bg-inset); }
.team-side a.cur { color: var(--accent); background: var(--accent-soft); font-weight: 600; }
.tabbar { display: flex; gap: .25rem; border-block-end: 1px solid var(--border); margin: 0 0 1.1rem; }
.tabbar a { padding: .45rem 1rem; color: var(--fg-muted); text-decoration: none; border-block-end: 2px solid transparent; font-size: .925rem; }
.tabbar a:hover { color: var(--fg); }
.tabbar a.cur { color: var(--accent); border-block-end-color: var(--accent); font-weight: 600; }
form.browse-filter { display: flex; flex-wrap: wrap; align-items: center; gap: .75rem; margin: 0 0 1.25rem; }
form.browse-filter label { display: inline-flex; align-items: center; gap: .35rem; font-size: .875rem; color: var(--fg-muted); }
form.browse-filter button { padding: .35rem .75rem; }
.pager { display: flex; align-items: center; gap: .9rem; margin: 1.25rem 0 0; font-size: .875rem; }
/* 主区：阅读页适中行宽，数据密集页宽容器（main.wide） */
main { display: block; max-width: 52rem; margin: 0 auto; padding: 2rem 1rem 4rem; }
main.wide { max-width: 76rem; }
/* 表单与控件 */
form { display: flex; gap: .5rem; margin: 1rem 0 1.5rem; }
input, textarea, select { font: inherit; color: var(--fg); background: var(--bg-raised); border: 1px solid var(--border-strong); border-radius: var(--radius-s); padding: .45rem .65rem; }
input:focus-visible, textarea:focus-visible, select:focus-visible { outline: 2px solid var(--accent); outline-offset: -1px; border-color: var(--accent); }
input[name=q], input[name=seed] { flex: 1; padding: .55rem .75rem; }
form.edit { display: grid; gap: .7rem; align-items: start; max-width: 32rem; }
form.edit button { justify-self: start; }
form.edit label { display: grid; gap: .3rem; font-size: .875rem; color: var(--fg-muted); }
form.edit input, form.edit textarea { width: 100%; box-sizing: border-box; padding: .5rem .65rem; }
form.inline { display: inline-flex; margin: 0; }
/* 按钮三级：默认次级 / primary 主操作 / danger 破坏性 */
button { font: inherit; color: var(--fg); background: var(--bg-raised); border: 1px solid var(--border-strong); border-radius: var(--radius-s); padding: .45rem .9rem; cursor: pointer; }
button:hover { background: var(--bg-inset); }
button:focus-visible { outline: 2px solid var(--accent); outline-offset: -1px; }
button.primary { background: var(--accent); border-color: var(--accent); color: var(--accent-fg); font-weight: 600; }
button.primary:hover { background: var(--accent-hover); border-color: var(--accent-hover); }
button.danger { color: var(--danger); border-color: color-mix(in srgb, var(--danger) 45%, transparent); background: transparent; }
button.danger:hover { background: var(--danger-soft); }
/* 状态横幅：左粗边 + 淡底 */
p.error { margin: 1rem 0; padding: .6rem .8rem; border-radius: var(--radius-s); border-inline-start: 3px solid var(--danger); background: var(--danger-soft); }
p.ok-token { margin: 1rem 0; padding: .6rem .8rem; border-radius: var(--radius-s); border-inline-start: 3px solid var(--ok); background: var(--ok-soft); }
p.ok-token code { word-break: break-all; }
/* 检索结果：卡片化 */
.hits { list-style: none; padding: 0; margin: 1rem 0; display: grid; gap: .6rem; }
.hits li { background: var(--bg-raised); border: 1px solid var(--border); border-radius: var(--radius); padding: .8rem 1rem; box-shadow: var(--shadow); transition: border-color .15s ease; }
.hits li:hover { border-color: var(--border-strong); }
.hits a.title { font-weight: 600; text-decoration: none; color: var(--fg); }
.hits a.title:hover { color: var(--accent); }
.meta { color: var(--fg-muted); font-size: .85rem; display: block; }
.snippet { margin: .3rem 0 0; }
/* 表格：去全边框网格，表头底边框 + 行分隔线 + 行 hover；
   首行 th = 列头（底边框加重），非首行 th = 键值列（定宽弱化） */
table.fields { border-collapse: collapse; margin: 1rem 0; width: 100%; }
table.fields th, table.fields td { padding: .45rem .65rem; text-align: left; vertical-align: top; border-block-end: 1px solid var(--border); }
table.fields tr:first-child th { color: var(--fg-muted); font-weight: 600; border-block-end: 2px solid var(--border-strong); }
table.fields tr:not(:first-child) th { width: 8rem; color: var(--fg-muted); font-weight: 500; white-space: nowrap; }
table.fields tr:hover td { background: var(--bg-inset); }
/* 代码 */
code { font-family: var(--mono); font-size: .875em; background: var(--bg-inset); border-radius: 4px; padding: .1em .35em; }
pre.body { white-space: pre-wrap; margin: 1rem 0; background: var(--bg-inset); border: 1px solid var(--border); border-radius: var(--radius); padding: .8rem .9rem; font-family: var(--mono); font-size: .85rem; line-height: 1.55; }
pre.body code { background: none; padding: 0; }
/* SVG 图谱：种子节点 accent 描边 + 悬停高亮（着色本体走 currentColor；
   属性选择器单引号，避开测试对 data-hop 属性计数的 contains 断言） */
svg .nodes g[data-hop='0'] rect { stroke: var(--accent); }
svg .nodes g:hover rect { stroke: var(--accent); }
/* 小屏退化：容器全宽、管理分组换行去分隔线 */
@media (max-width: 50rem) {
  main, main.wide { max-width: none; }
  nav.top { padding: .5rem .75rem; }
  nav.top .admin { margin-inline-start: 0; border-inline-start: 0; padding-inline-start: 0; }
  .team-layout { grid-template-columns: minmax(0, 1fr); }
}
</style>
</head>
<body>
<header class="site-header"><nav class="top"><a class="brand" href="/">灵台</a><a href="/">搜索</a><a href="/memories">记忆</a><a href="/transcripts">会话</a><a href="/review">审核队列</a><a href="/handoffs">交接单</a><a href="/stats">统计</a></nav></header>
<main>
<h1>登录 · 灵台</h1>
<p>本服务已开启 Token 鉴权。token 由管理员分配（部署配置 <code>[server]</code> 段 <code>auth_token</code> 的 bootstrap 超管，或管理员经用户管理接口创建账号时一次性分发的个人 token），请向管理员获取。</p>
<h2>浏览器（Web UI）</h2>
<p>在任意页面地址后追加 <code>?token=&lt;token&gt;</code> 访问（如 <code>/?token=&lt;token&gt;</code>）：验证通过即换取登录 cookie（HttpOnly）并自动跳回原页面，本会话内无需再带。</p>
<h2>程序化访问（REST / MCP）</h2>
<p>请求头携带以下任一：</p>
<ul>
<li><code>Authorization: Bearer &lt;token&gt;</code></li>
<li><code>X-Lingtai-Token: &lt;token&gt;</code></li>
</ul>

</main>
</body>
</html>
"##;

/// ldap 配置态：GET /login 渲染表单（零 JS 纯 form）；POST 正确凭证 →
/// 302 `/` + Set-Cookie（HttpOnly/SameSite=Lax/Path=/；label="web" 入
/// 令牌行与审计）；cookie 即刻过认证；错凭证 → 401 页含错误消息且
/// **不含所呈密码**（不回填）；未配置态带有效凭证 POST → 404（与
/// /api/auth/login 同口径）。
#[tokio::test]
async fn login_form_flow_success_wrong_creds_and_unconfigured_404() {
    let dir = DataDir::new();
    // 预建号（首枚 label="created"）——web 登录走「既有用户发 token」分支，
    // 令牌行 label 如实记 "web"
    let (app, lt, mock) = configured_app(dir.path());
    let _made = create_user_token(&app, BOOTSTRAP, "zoe").await;

    // GET：表单在位（method/action/两输入位/密码型输入；无脚本）
    let resp = req(&app, "GET", "/login", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(html.contains("<form"), "表单在位：{html:.200}");
    assert!(html.contains("action=\"/login\""), "POST 回 /login");
    assert!(
        html.contains("name=\"username\"") && html.contains("name=\"password\""),
        "username/password 输入位在位"
    );
    assert!(html.contains("type=\"password\""), "密码位遮蔽");
    assert!(!html.contains("<script"), "零 JS 铁则");

    // POST 正确凭证：302 / + Set-Cookie；cookie 通道即刻可用
    let resp = req(
        &app,
        "POST",
        "/login",
        &form_headers(),
        "username=zoe&password=pw-right-7",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "登录成功 302 回首页");
    assert_eq!(
        resp.headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/")
    );
    let cookie = resp
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("应下发 Set-Cookie")
        .to_string();
    let token = cookie
        .strip_prefix("lingtai_auth=")
        .and_then(|r| r.strip_suffix("; HttpOnly; SameSite=Lax; Path=/"))
        .expect("cookie 形态：值 + HttpOnly/SameSite=Lax/Path=/")
        .to_string();
    assert_eq!(token.len(), 64, "cookie 值 = 换发的 64 hex token");
    let resp = req(
        &app,
        "GET",
        "/",
        &[("cookie".to_string(), format!("lingtai_auth={token}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "cookie 通道即刻过认证");

    // label="web"：令牌行第二枚 + token_issued 审计 payload
    let toks = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "zoe")
        .await
        .unwrap();
    let labels: Vec<&str> = toks.iter().map(|t| t.label.as_str()).collect();
    assert_eq!(labels, vec!["created", "web"], "web 表单登录 label=web");
    let events = lingtai_core::backend::StoreBackend::list_events_by_kind(
        &*lt.store,
        "user.token_issued",
        5,
    )
    .await
    .unwrap();
    assert_eq!(events.last().unwrap().payload["label"], "web");

    // 错凭证：401 页含错误消息、不含所呈密码、表单重渲染在位
    mock.script(Err(LdapError::InvalidCredentials));
    let resp = req(
        &app,
        "POST",
        "/login",
        &form_headers(),
        "username=zoe&password=pw-wrong-9",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "凭据错 401");
    let html = body_string(resp).await;
    assert!(html.contains("登录失败"), "错误横幅在位：{html:.200}");
    assert!(!html.contains("pw-wrong-9"), "所呈密码不得出现在页面");
    assert!(
        html.contains("name=\"password\"") && html.contains("action=\"/login\""),
        "失败重渲染表单在位（不回填）"
    );
    assert!(!html.contains("value=\"pw-wrong-9\""), "不回填密码");

    // 未配置态：带有效凭证 POST /login → 404（中间件放行 bootstrap 凭证
    // → handler NotConfigured → 404，与 /api/auth/login 同口径）
    let dir2 = DataDir::new();
    let (app0, _lt0) = authed_test_app(dir2.path(), BOOTSTRAP);
    let resp = req(
        &app0,
        "POST",
        "/login",
        &[
            ("authorization".to_string(), format!("Bearer {BOOTSTRAP}")),
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "username=zoe&password=pw",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "未配置态带凭证 POST /login → 404（能力不暴露）"
    );
}

// ---- SEC-3（M54 Task 3）：cookie_secure 开 → 表单登录流 cookie 追加 Secure ----

/// `/login` 表单登录流在 cookie_secure 开启时 Set-Cookie 尾追 `; Secure`
/// （与 `?token=` 换发流同款——单一 choke point `set_auth_cookie`；缺省
/// 关闭面由上方 `login_form_flow_success_wrong_creds_and_unconfigured_404`
/// 的 strip_suffix 形态断言锁，零漂移）。Mock 默认放行 → JIT 建号即登录。
#[tokio::test]
async fn login_form_flow_cookie_secure_appends_secure_flag() {
    let dir = DataDir::new();
    let mock = Arc::new(MockVerifier::new());
    let ldap = LdapCfg {
        url: "ldap://ldap.example.com:389".into(),
        dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
        ..LdapCfg::default()
    };
    let (app, _lt) = common::ldap_verifier_test_app_with(
        dir.path(),
        BOOTSTRAP,
        ldap,
        Arc::clone(&mock) as Arc<dyn lingtai_serve::ldap::LdapVerifier>,
        true,
    );

    let resp = req(
        &app,
        "POST",
        "/login",
        &form_headers(),
        "username=zoe&password=pw-right-7",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FOUND,
        "Mock 默认放行 → 302 回首页"
    );
    let cookie = resp
        .headers()
        .get(axum::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("应下发 Set-Cookie")
        .to_string();
    let token = cookie
        .strip_prefix("lingtai_auth=")
        .and_then(|r| r.strip_suffix("; HttpOnly; SameSite=Lax; Path=/; Secure"))
        .expect("cookie 形态：值 + HttpOnly/SameSite=Lax/Path=/; Secure")
        .to_string();
    assert_eq!(token.len(), 64, "cookie 值 = 换发的 64 hex token");
    // 换得的 cookie 即刻过认证（带 Secure 不影响服务端解析）
    let resp = req(
        &app,
        "GET",
        "/",
        &[("cookie".to_string(), format!("lingtai_auth={token}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "cookie 通道即刻过认证");
}

// ---- M54 Task 2：TTL 接线（`expires_in_secs` additive，R-M54-2）----

/// TTL 主链：既有用户登录带 `expires_in_secs: 3600` → 令牌行带到期
/// （≈ now+3600）且**窗口内认证通过**；审计 `user.token_issued` payload
/// 增 `expires_in_secs`（additive 键），`user.ldap_login` 不带；缺省
/// （不带键）与显式 0 → 永久行（expires_at NULL）且审计不带键。
#[tokio::test]
async fn login_ttl_issues_expiring_token_and_default_stays_permanent() {
    let dir = DataDir::new();
    let (app, lt, _mock) = configured_app(dir.path());
    // 既有用户（管理员预建）——走 issue_token 签发面（TTL 接线点）
    let _first = create_user_token(&app, BOOTSTRAP, "tina").await;

    // 带键 3600：行带到期 ≈ now+3600；token 窗口内可用
    let resp = login(
        &app,
        r#"{"username":"tina","password":"pw-hush-2","expires_in_secs":3600}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "带 TTL 键应 200");
    let tok = json_body(resp).await["token"]
        .as_str()
        .expect("应含 token")
        .to_string();
    assert_eq!(
        bearer_probe(&app, &tok).await,
        StatusCode::OK,
        "窗口内 token 可用"
    );
    let rows = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "tina")
        .await
        .unwrap();
    let exp = rows
        .iter()
        .find(|t| t.label == "login")
        .expect("登录枚应在表")
        .expires_at
        .clone()
        .expect("带键签发应落 expires_at");
    let delta = chrono::DateTime::parse_from_rfc3339(&exp)
        .expect("expires_at 应为合法 RFC3339")
        .signed_duration_since(chrono::Utc::now());
    assert!(
        (3595..=3600).contains(&delta.num_seconds()),
        "到期 ≈ now+3600（实际 {exp}）"
    );
    // 审计：token_issued 带钳后有效值；ldap_login 不带（键只属签发事件）
    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &[
            "user.token_issued".to_string(),
            "user.ldap_login".to_string(),
        ],
    )
    .await
    .unwrap();
    for (kind, payload) in &payloads {
        let p = payload.as_ref().expect("{kind} 应有 payload");
        if kind == "user.token_issued" {
            assert_eq!(
                p["expires_in_secs"],
                serde_json::json!(3600),
                "token_issued 带生效 TTL 键"
            );
        } else {
            assert!(
                p.get("expires_in_secs").is_none(),
                "ldap_login 不带 TTL 键：{p}"
            );
        }
    }

    // 缺省（不带键）：永久行 + 审计不带键
    let resp = login(&app, r#"{"username":"tina","password":"pw-hush-2"}"#).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let rows = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "tina")
        .await
        .unwrap();
    let last = rows.last().unwrap();
    assert!(last.expires_at.is_none(), "缺省键 = 永久（R-M54-2 零漂移）");
    assert_ttl_key(&lt, "tina", false, "缺省不带 TTL 审计键").await;

    // 显式 0：同缺省 = 永久（0/缺省同语义）
    let resp = login(
        &app,
        r#"{"username":"tina","password":"pw-hush-2","expires_in_secs":0}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let rows = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "tina")
        .await
        .unwrap();
    assert!(
        rows.last().unwrap().expires_at.is_none(),
        "显式 0 = 永久（与缺省同语义）"
    );
    assert_ttl_key(&lt, "tina", false, "0 不带 TTL 审计键").await;
}

/// 钳制两边界（R-M54-2/计划裁定：钳制不 400，文档明示）：59 → 60；
/// 40_000_000（> 365 天）→ 31_536_000。行到期差与审计键都吃钳后值。
#[tokio::test]
async fn login_ttl_clamped_at_60_secs_min_and_365_days_max() {
    let dir = DataDir::new();
    let (app, lt, _mock) = configured_app(dir.path());
    let _first = create_user_token(&app, BOOTSTRAP, "ulla").await;

    // < 60 → 钳 60：200（不拒绝），行到期 ≈ now+60，审计记 60
    let resp = login(
        &app,
        r#"{"username":"ulla","password":"pw-hush-3","expires_in_secs":59}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "钳制而非 400");
    assert_expiry_delta(&lt, "ulla", 55..=60).await;
    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &["user.token_issued".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(
        payloads[0].1.as_ref().unwrap()["expires_in_secs"],
        serde_json::json!(60),
        "审计记钳后有效值"
    );

    // > 365 天 → 钳 31_536_000：行到期 ≈ now+365d，审计记 31536000
    let resp = login(
        &app,
        r#"{"username":"ulla","password":"pw-hush-3","expires_in_secs":40000000}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "上界同样钳制不拒绝");
    assert_expiry_delta(&lt, "ulla", 31_535_990..=31_536_000).await;
    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &["user.token_issued".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(
        payloads[0].1.as_ref().unwrap()["expires_in_secs"],
        serde_json::json!(31_536_000),
        "上界钳后审计应记 31536000"
    );
}

/// 边界修正（spec §1 勘误，协调器裁定 2026-11-26）：JIT + TTL 首枚
/// **同样尊重 TTL**——`create_user` 扩 `expires_at` 参数（镜像
/// `issue_token` 形态）。JIT + 3600：首枚（label="created"）带到期
/// ≈ now+3600、窗口内可用；审计 `user.token_issued` **带** TTL 键
/// （实际生效——疑虑 2 裁定沿袭）；时间伪造过期（直连 sqlite UPDATE
/// 过去时）→ 同 token 401。JIT 无 TTL：首枚恒永久 + 审计不带键
/// （老断言的另一半保留——无 TTL 登录零漂移）。
#[tokio::test]
async fn jit_login_with_ttl_first_token_respects_ttl() {
    let dir = DataDir::new();
    let (app, lt, _mock) = configured_app(dir.path());

    // JIT + TTL：首枚带到期（≈ now+3600）、窗口内可用、审计带键
    let resp = login(
        &app,
        r#"{"username":"vera","password":"pw-hush-4","expires_in_secs":3600}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let tok = json_body(resp).await["token"]
        .as_str()
        .expect("应含 token")
        .to_string();
    assert_eq!(
        bearer_probe(&app, &tok).await,
        StatusCode::OK,
        "JIT 首登 token 窗口内可用"
    );
    let rows = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "vera")
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "JIT 首登单枚（建号原子首枚）");
    assert_eq!(rows[0].label, "created", "首枚 label 固定 created");
    let exp = rows[0]
        .expires_at
        .clone()
        .expect("JIT + TTL 首枚应带到期（spec §1 勘误）");
    let delta = chrono::DateTime::parse_from_rfc3339(&exp)
        .expect("expires_at 应为合法 RFC3339")
        .signed_duration_since(chrono::Utc::now());
    assert!(
        (3595..=3600).contains(&delta.num_seconds()),
        "首枚到期 ≈ now+3600（实际 {exp}）"
    );
    assert_ttl_key(&lt, "vera", true, "JIT+TTL 首枚实际生效——审计应带键").await;
    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &["user.token_issued".to_string()],
    )
    .await
    .unwrap();
    assert_eq!(
        payloads[0].1.as_ref().unwrap()["expires_in_secs"],
        serde_json::json!(3600),
        "审计记钳后有效值"
    );

    // 时间伪造过期：直连 sqlite UPDATE 首枚行过去时 → 同 token 401
    {
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        let n = conn
            .execute(
                "UPDATE user_tokens SET expires_at = '2000-01-01T00:00:00.000000000Z' \
                 WHERE username = 'vera'",
                [],
            )
            .unwrap();
        assert_eq!(n, 1, "应恰更新首枚行");
    }
    assert_eq!(
        bearer_probe(&app, &tok).await,
        StatusCode::UNAUTHORIZED,
        "过期后同 token 401（v17 认证过滤）"
    );

    // JIT 无 TTL（另一用户）：首枚恒永久 + 审计不带键（零漂移）
    let resp = login(&app, r#"{"username":"walt","password":"pw-hush-5"}"#).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let rows = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, "walt")
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(
        rows[0].expires_at.is_none(),
        "JIT 无 TTL 首枚恒永久（缺省零漂移）"
    );
    assert_ttl_key(&lt, "walt", false, "无 TTL 登录审计不带键").await;
}

/// 最新 `user.token_issued` payload 是否含 `expires_in_secs` 键的断言面。
async fn assert_ttl_key(
    lt: &Arc<lingtai_core::Lingtai>,
    username: &str,
    expect_present: bool,
    ctx: &str,
) {
    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &["user.token_issued".to_string()],
    )
    .await
    .unwrap();
    let p = payloads[0]
        .1
        .as_ref()
        .unwrap_or_else(|| panic!("{username} 应有 token_issued 事件"));
    assert_eq!(
        p.get("expires_in_secs").is_some(),
        expect_present,
        "{ctx}：{p}"
    );
}

/// 最后一枚「login」标签行的 expires_at 与 now 的差（秒）落在预期区间。
async fn assert_expiry_delta(
    lt: &Arc<lingtai_core::Lingtai>,
    username: &str,
    expect_secs: std::ops::RangeInclusive<i64>,
) {
    let rows = lingtai_core::backend::StoreBackend::list_tokens(&*lt.store, username)
        .await
        .unwrap();
    let exp = rows
        .iter()
        .rev()
        .find(|t| t.label == "login")
        .expect("应有一枚登录令牌")
        .expires_at
        .clone()
        .expect("钳制签发仍应落 expires_at");
    let delta = chrono::DateTime::parse_from_rfc3339(&exp)
        .expect("expires_at 应为合法 RFC3339")
        .signed_duration_since(chrono::Utc::now());
    assert!(
        expect_secs.contains(&delta.num_seconds()),
        "到期差应落在 {expect_secs:?} 秒（实际 {exp}）"
    );
}

/// 终审 Minor-2 / T7-⑤：UI 表单失败三分支直测（REST 面已锁，此处补
/// UI 壳映射）——**BadRequest**（坏 username，白名单先于 LDAP 外呼）→
/// 400、**Unreachable**（Mock 编程上游不可达）→ 503、**Disabled**
/// （Mock 放行 + 预置禁用用户）→ 403。三臂各自带对应中文错误横幅，
/// 页面一律**不含所呈密码**（不回填）；失败重渲染表单在位。
#[tokio::test]
async fn login_form_flow_denied_arms_badrequest_unreachable_disabled() {
    let dir = DataDir::new();
    let (app, _lt, mock) = configured_app(dir.path());
    // 预置禁用用户（Disabled 臂素材：LDAP 验证通过仍拒登）
    let _made = create_user_token(&app, BOOTSTRAP, "guard").await;
    let resp = req(
        &app,
        "POST",
        "/api/users/guard/disable",
        &[("authorization".to_string(), format!("Bearer {BOOTSTRAP}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "预置禁用");

    // 臂一 BadRequest：坏 username（大写不过白名单）→ 400 + 白名单横幅；
    // 白名单先于 verify——不触 LDAP 外呼
    let resp = req(
        &app,
        "POST",
        "/login",
        &form_headers(),
        "username=Alice&password=pw-arm1-hush",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "坏 username 400");
    let html = body_string(resp).await;
    assert!(
        html.contains("登录失败：") && html.contains("非法"),
        "白名单错误横幅在位：{html:.200}"
    );
    assert!(!html.contains("pw-arm1-hush"), "所呈密码不得出现在页面");
    assert!(
        html.contains("action=\"/login\"") && html.contains("type=\"password\""),
        "失败重渲染表单在位（不回填）"
    );
    assert!(
        mock.recorded().is_empty(),
        "白名单先于 verify：不触 LDAP：{:?}",
        mock.recorded()
    );

    // 臂二 Unreachable：Mock 编程上游不可达 → 503 + 通用横幅（细节只进
    // 日志，不外泄内文）
    mock.script(Err(LdapError::Unreachable(
        "ldap://ldap.example.com:389 connection refused (secret-arm2)".into(),
    )));
    let resp = req(
        &app,
        "POST",
        "/login",
        &form_headers(),
        "username=guard&password=pw-arm2-hush",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE, "上游错 503");
    let html = body_string(resp).await;
    assert!(
        html.contains("登录暂不可用（上游不可达）"),
        "503 通用横幅在位：{html:.200}"
    );
    assert!(!html.contains("pw-arm2-hush"), "所呈密码不得出现在页面");
    assert!(
        !html.contains("secret-arm2") && !html.contains("connection refused"),
        "上游细节不外泄：{html:.200}"
    );

    // 臂三 Disabled：Mock 放行（脚本耗尽恒 Ok）+ 用户已禁用 → 403 +
    // 禁用横幅（LDAP 验证通过仍拒登不自动恢复）
    let resp = req(
        &app,
        "POST",
        "/login",
        &form_headers(),
        "username=guard&password=pw-arm3-hush",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN, "禁用拒登 403");
    let html = body_string(resp).await;
    assert!(
        html.contains("账号已被禁用，请联系管理员"),
        "禁用横幅在位：{html:.200}"
    );
    assert!(!html.contains("pw-arm3-hush"), "所呈密码不得出现在页面");
    assert!(
        html.contains("action=\"/login\"") && html.contains("type=\"password\""),
        "失败重渲染表单在位（不回填）"
    );
}
