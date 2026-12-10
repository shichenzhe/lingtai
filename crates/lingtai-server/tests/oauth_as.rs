//! M73 Task 2 集成测试：内置轻量 AS 端点组（well-known×2 + register kv
//! 持久 + authorize 校验/同意页/发码 + login next 跳回）。oneshot 驱动
//! 真实 router；sqlite 临时库；身份形态 = bootstrap 超管 "tok-admin" +
//! users 表 DB 源 + LDAP Mock（默认放行——表单登录链路可用，authorize
//! 登录态判定走同一身份表）。
//!
//! 零漂移锚（`well_known_absent_without_oauth`）：oauth None 态新路由
//! 404——`[auth.oauth]` 缺席 = 新面整体不挂载（R-M73-7）。

mod common;

use common::DataDir;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::ldap::MockVerifier;
use lingtai_server::oauth::{OAuthCfg, OAuthState};
use lingtai_server::{AppState, LdapCfg, build_router_with_identities};
use lingtai_store::backend::StoreBackend;
use tower::ServiceExt;

/// bootstrap 超管 token（cookie 呈递即超管 "default"——authorize 同意页
/// 的超管警示与 PendingCode.super 源）。
const ADMIN_TOKEN: &str = "tok-admin";
/// HS256 测试密钥（32 字节下限——validate_oauth 的最小合法形态）。
const SIGNING_KEY: &str = "0123456789abcdef0123456789abcdef";
/// RFC 7636 附录 B 的 S256 challenge 向量（恰 43 字符——合法下限形态）。
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
/// 注册用回调（MCP 本地回环形态：http + 127.0.0.1 + 任意端口）。
const REDIRECT_URI: &str = "http://127.0.0.1:8931/callback";

/// oauth 在场夹具：router + OAuthState 句柄（codes 断言面）+ 共享 Lingtai
/// （kv 跨实例断言面）+ 目录守卫。
struct Fixture {
    app: axum::Router,
    oauth: Arc<OAuthState>,
    lt: Arc<Lingtai>,
    _dir: DataDir,
}

/// 装配（生产形态 AppState + db_backed 身份表开 ldap login 放行位 +
/// Mock 验证器默认放行）：`with_oauth` false = 零漂移锚对照（新路由
/// 全不挂载）。`lt` 入参共享——第二实例（同库）沿用调用方的 Arc。
fn build_app(lt: &Arc<Lingtai>, with_oauth: bool) -> (axum::Router, Option<Arc<OAuthState>>) {
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(lt)));
    let ids = AuthIdentities::db_backed(Some(ADMIN_TOKEN.into()), Arc::clone(lt)).with_ldap_login();
    // OAuthState 持身份表 clone 的 Arc（AuthIdentities 浅 Clone——store 与
    // bootstrap 表随 clone 共享，resolve 行为与 auth_mw 挂载实例等价）
    let oauth = with_oauth.then(|| {
        Arc::new(OAuthState::new(
            OAuthCfg {
                signing_key: SIGNING_KEY.into(),
                token_ttl_secs: 3600,
            },
            Arc::new(ids.clone()),
        ))
    });
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: Some(LdapCfg {
            url: "ldap://ldap.example.com:389".into(),
            dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
            ..LdapCfg::default()
        }),
        ldap_verifier: Some(
            Arc::new(MockVerifier::new()) as Arc<dyn lingtai_server::ldap::LdapVerifier>
        ),
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: oauth.clone(),
        metrics: None,
    };
    (build_router_with_identities(state, Some(ids)), oauth)
}

/// oauth 在场夹具（新库）。
fn oauth_fixture() -> Fixture {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, oauth) = build_app(&lt, true);
    Fixture {
        app,
        oauth: oauth.expect("with_oauth=true 应有 OAuthState"),
        lt,
        _dir: dir,
    }
}

/// oauth 缺席夹具（零漂移锚对照；目录守卫随返回值同寿命）。
fn plain_fixture() -> (axum::Router, DataDir) {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, false);
    (app, dir)
}

/// 表单键值序列化（percent-编码——查询串与 form body 两用）。
fn qs(pairs: &[(&str, &str)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

/// 任意 method + 头 + body 的请求（owned 头，免生命周期纠缠）。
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

async fn get(
    app: &axum::Router,
    uri: &str,
    headers: &[(String, String)],
) -> axum::http::Response<Body> {
    req(app, "GET", uri, headers, "").await
}

/// 超管登录 cookie 头。
fn admin_cookie() -> (String, String) {
    ("cookie".to_string(), format!("lingtai_auth={ADMIN_TOKEN}"))
}

/// 注册一个 client（201 断言 + 返回 client_id）。
async fn register_client(app: &axum::Router, name: Option<&str>, uris: &[&str]) -> String {
    let body = serde_json::json!({
        "client_name": name,
        "redirect_uris": uris,
    });
    let resp = req(
        app,
        "POST",
        "/oauth/register",
        &[("content-type".to_string(), "application/json".to_string())],
        &body.to_string(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "注册应 201");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v["client_id"].as_str().expect("应含 client_id").to_string()
}

/// 完整合法 authorize 查询串（challenge=S256 向量 + state）。
fn authorize_query(client_id: &str, redirect_uri: &str) -> String {
    qs(&[
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "st-123"),
    ])
}

/// 响应体字符串。
async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 响应体 JSON。
async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// Location 头原值。
fn location(resp: &axum::http::Response<Body>) -> String {
    resp.headers()
        .get(header::LOCATION)
        .expect("应有 Location 头")
        .to_str()
        .expect("Location 应为 ASCII")
        .to_string()
}

/// client_id ULID 形态断言（26 字符小写 base32——Crockford 小写化）。
fn assert_ulid(s: &str) {
    assert_eq!(s.len(), 26, "ULID 26 字符：{s}");
    assert!(
        s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
        "小写字母数字：{s}"
    );
}

// ---- 1. well-known 元数据 ----

/// 两元数据端点在场：AS 元数据七键 + issuer 从 Host 头推导（端口保留）；
/// RS 元数据 authorization_servers 单元素自指。
#[tokio::test]
async fn well_known_endpoints_present() {
    let fxt = oauth_fixture();
    let host = ("host".to_string(), "lingtai.test:8420".to_string());

    let resp = get(
        &fxt.app,
        "/.well-known/oauth-authorization-server",
        std::slice::from_ref(&host),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "AS 元数据应 200");
    let v = json_body(resp).await;
    let issuer = "http://lingtai.test:8420";
    assert_eq!(
        v["issuer"],
        serde_json::json!(issuer),
        "issuer 从 Host 推导"
    );
    assert_eq!(
        v["authorization_endpoint"],
        serde_json::json!(format!("{issuer}/oauth/authorize"))
    );
    assert_eq!(
        v["token_endpoint"],
        serde_json::json!(format!("{issuer}/oauth/token"))
    );
    assert_eq!(
        v["registration_endpoint"],
        serde_json::json!(format!("{issuer}/oauth/register"))
    );
    assert_eq!(
        v["grant_types"],
        serde_json::json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(v["response_types"], serde_json::json!(["code"]));
    assert_eq!(v["code_challenge_methods"], serde_json::json!(["S256"]));

    let resp = get(&fxt.app, "/.well-known/oauth-protected-resource", &[host]).await;
    assert_eq!(resp.status(), StatusCode::OK, "RS 元数据应 200");
    let v = json_body(resp).await;
    assert_eq!(
        v["authorization_servers"],
        serde_json::json!(["http://lingtai.test:8420"]),
        "RS 元数据单元素自指"
    );
}

// ---- 2. 零漂移锚 ----

/// oauth None 态：两元数据路由（及 register/authorize）全 404——
/// `[auth.oauth]` 缺席 = 新面整体不挂载（R-M73-7）。
#[tokio::test]
async fn well_known_absent_without_oauth() {
    let (app, _dir) = plain_fixture();
    for (method, uri) in [
        ("GET", "/.well-known/oauth-authorization-server"),
        ("GET", "/.well-known/oauth-protected-resource"),
        ("POST", "/oauth/register"),
        ("GET", "/oauth/authorize"),
    ] {
        let resp = req(&app, method, uri, &[], "").await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{uri} 应 404");
    }
}

// ---- 3. register kv 持久 ----

/// 注册 201 + client_id ULID 形态 + kv 落盘；第二 OAuthState 实例（同
/// Lingtai/库）装配的 router 上 authorize 用该 client_id 过 client 校验
/// （client 注册持久在 dream_state kv，不走内存缓存）。
#[tokio::test]
async fn register_persists_to_kv() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, Some("测试客户端"), &[REDIRECT_URI]).await;
    assert_ulid(&client_id);

    // kv 直读：`oauth:client:{id}` → JSON 记录
    let raw = StoreBackend::get_dream_state(&*fxt.lt.store, &format!("oauth:client:{client_id}"))
        .await
        .unwrap()
        .expect("kv 应有 client 记录");
    let rec: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(rec["client_name"], serde_json::json!("测试客户端"));
    assert_eq!(rec["redirect_uris"], serde_json::json!([REDIRECT_URI]));

    // 第二实例（同库）：authorize 未知 client 才 400——此处应过 client
    // 校验并落到未登录 302 /login?next=
    let (app2, _) = build_app(&fxt.lt, true);
    let resp = get(
        &app2,
        &format!(
            "/oauth/authorize?{}",
            authorize_query(&client_id, REDIRECT_URI)
        ),
        &[],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::FOUND,
        "第二实例应从 kv 认得 client（非 400 unknown client）"
    );
    assert!(
        location(&resp).starts_with("/login?next="),
        "应跳登录：{}",
        location(&resp)
    );
}

// ---- 4. register 校验 ----

/// redirect_uris 空 → 400；body 畸形 → 400。
#[tokio::test]
async fn register_rejects_empty_uris() {
    let fxt = oauth_fixture();
    let resp = req(
        &fxt.app,
        "POST",
        "/oauth/register",
        &[("content-type".to_string(), "application/json".to_string())],
        r#"{"redirect_uris":[]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "空 uris 应 400");
    let v = json_body(resp).await;
    assert!(v["error"].as_str().is_some(), "错误体 JSON 带 error 键");

    let resp = req(
        &fxt.app,
        "POST",
        "/oauth/register",
        &[("content-type".to_string(), "application/json".to_string())],
        "not-json",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "畸形 body 应 400");
}

// ---- 5. authorize 校验矩阵 ----

/// 校验序五臂（各 400）：未知 client / redirect_uri 不匹配 / response_type
/// =token / method=plain / 缺 challenge / challenge 42 字符。
#[tokio::test]
async fn authorize_param_matrix() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let base = |pairs: &[(&str, &str)]| format!("/oauth/authorize?{}", qs(pairs));

    let cases: Vec<(String, &str)> = vec![
        // 未知 client（kv 查无）
        (
            base(&[
                ("client_id", "nonexistent0000000000000000"),
                ("redirect_uri", REDIRECT_URI),
                ("response_type", "code"),
                ("code_challenge", CHALLENGE),
                ("code_challenge_method", "S256"),
            ]),
            "未知 client",
        ),
        // redirect_uri 不在白名单（精确字符串匹配）
        (
            base(&[
                ("client_id", &client_id),
                ("redirect_uri", "http://127.0.0.1:9999/other"),
                ("response_type", "code"),
                ("code_challenge", CHALLENGE),
                ("code_challenge_method", "S256"),
            ]),
            "redirect_uri 不匹配",
        ),
        // response_type ≠ code
        (
            base(&[
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT_URI),
                ("response_type", "token"),
                ("code_challenge", CHALLENGE),
                ("code_challenge_method", "S256"),
            ]),
            "response_type=token",
        ),
        // code_challenge_method ≠ S256
        (
            base(&[
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT_URI),
                ("response_type", "code"),
                ("code_challenge", CHALLENGE),
                ("code_challenge_method", "plain"),
            ]),
            "method=plain",
        ),
        // 缺 challenge
        (
            base(&[
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT_URI),
                ("response_type", "code"),
                ("code_challenge_method", "S256"),
            ]),
            "缺 challenge",
        ),
        // challenge 42 字符（下界外）
        (
            base(&[
                ("client_id", &client_id),
                ("redirect_uri", REDIRECT_URI),
                ("response_type", "code"),
                ("code_challenge", &CHALLENGE[..42]),
                ("code_challenge_method", "S256"),
            ]),
            "challenge 42 字符",
        ),
    ];
    for (uri, label) in cases {
        let resp = get(&fxt.app, &uri, &[admin_cookie()]).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{label} 应 400");
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().is_some_and(|e| !e.is_empty()),
            "{label} 错误体应带中文 error 文案"
        );
    }
}

// ---- 6. 未登录跳 login ----

/// 无 cookie GET authorize → 302 `/login?next=`，next 解码后含原 query。
#[tokio::test]
async fn authorize_redirects_to_login_when_anonymous() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let resp = get(
        &fxt.app,
        &format!(
            "/oauth/authorize?{}",
            authorize_query(&client_id, REDIRECT_URI)
        ),
        &[],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "匿名应 302 登录");
    let loc = location(&resp);
    assert!(loc.starts_with("/login?next="), "Location 形态：{loc}");
    // 解码 next：解析整个跳转查询串取 next 对，值含原 authorize query
    let query = loc.strip_prefix("/login?").unwrap();
    let pairs: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let next = pairs
        .iter()
        .find(|(k, _)| k == "next")
        .expect("应有 next 参数")
        .1
        .clone();
    assert!(
        next.starts_with("/oauth/authorize?"),
        "next 指回 authorize：{next}"
    );
    assert!(
        next.contains(&format!("client_id={client_id}")),
        "含 client_id：{next}"
    );
    assert!(
        next.contains("code_challenge_method=S256"),
        "含 method：{next}"
    );
    assert!(next.contains("state=st-123"), "含 state：{next}");
}

// ---- 7. login next 往返 ----

/// GET /login?next=… → 303 `/app/login?next=…`（透传白名单值）；静态页
/// 含 hidden next 域；POST /login 合法凭证 + next → 302 该 next 值（非
/// `/`）。
#[tokio::test]
async fn login_next_roundtrip() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, Some("往返客户端"), &[REDIRECT_URI]).await;
    let next = format!(
        "/oauth/authorize?{}",
        qs(&[
            ("client_id", client_id.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("response_type", "code"),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("state", "st-123"),
        ])
    );

    // GET /login：303 分流落静态页，next 白名单值编码透传
    let resp = get(
        &fxt.app,
        &format!("/login?{}", qs(&[("next", next.as_str())])),
        &[],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::SEE_OTHER,
        "GET /login 303 静态页"
    );
    let loc = location(&resp);
    assert!(loc.starts_with("/app/login?next="), "next 透传：{loc}");
    // 静态页 hidden next 域在场（值由页面 JS 从查询串回填）
    let resp = get(&fxt.app, "/app/login", &[]).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(body.contains("name=\"next\""), "表单应含 hidden next 域");

    // POST 合法凭证（Mock 默认放行 → JIT 建号 alice）+ next → 302 next
    let resp = req(
        &fxt.app,
        "POST",
        "/login",
        &[(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )],
        &qs(&[
            ("username", "alice"),
            ("password", "pw-hush-1"),
            ("next", next.as_str()),
        ]),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "登录成功应 302");
    assert_eq!(location(&resp), next, "应回跳 next 原值（非 /）");
}

// ---- 8. next 白名单防开放重定向 ----

/// `//evil.com` / `https://evil.com` / `\evil.com` / 含反斜杠站内路径——
/// 登录成功后 302 全是 `/`（白名单拒）。
#[tokio::test]
async fn login_next_rejects_open_redirect() {
    let fxt = oauth_fixture();
    for bad in ["//evil.com", "https://evil.com", "\\evil.com", "/ok\\path"] {
        let resp = req(
            &fxt.app,
            "POST",
            "/login",
            &[(
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            )],
            &qs(&[
                ("username", "alice"),
                ("password", "pw-hush-1"),
                ("next", bad),
            ]),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FOUND, "{bad}：登录本身应成功");
        assert_eq!(location(&resp), "/", "{bad}：白名单应拒，回首页");
    }
}

// ---- 9. 同意页（静态工作台：登录态 authorize 303 → /app/oauth/consent） ----

/// 普通用户登录 cookie（表单登录 alice → Set-Cookie 换发；Mock 默认放行）。
async fn alice_cookie(app: &axum::Router) -> (String, String) {
    let resp = req(
        app,
        "POST",
        "/login",
        &[(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )],
        &qs(&[("username", "alice"), ("password", "pw-hush-1")]),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "登录应成功");
    let value = resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("登录应下发 cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    ("cookie".to_string(), value)
}

/// 登录 cookie GET authorize → 303 静态同意页 `/app/oauth/consent`，查询串
/// 原样透传（页面据此取展示信息并以隐藏域回传）；服务端不再渲染 HTML。
#[tokio::test]
async fn authorize_get_redirects_logged_in_to_static_consent_page() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, Some("测试客户端"), &[REDIRECT_URI]).await;
    let query = authorize_query(&client_id, REDIRECT_URI);

    for cookie in [admin_cookie(), alice_cookie(&fxt.app).await] {
        let resp = get(&fxt.app, &format!("/oauth/authorize?{query}"), &[cookie]).await;
        assert_eq!(resp.status(), StatusCode::SEE_OTHER, "已登录应转静态同意页");
        assert_eq!(
            location(&resp),
            format!("/app/oauth/consent?{query}"),
            "authorize 参数原样带给同意页"
        );
        let body = body_string(resp).await;
        assert!(!body.contains('<'), "不再有服务端渲染的 HTML：{body}");
    }
}

/// 静态同意页壳页公开可达（`/app/` 前缀放行——未登录也 200），引页面
/// 模块并带无脚本提示（同意页依赖 JS）。
#[tokio::test]
async fn consent_static_page_is_public_shell() {
    let fxt = oauth_fixture();
    let resp = get(&fxt.app, "/app/oauth/consent", &[]).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(
        body.contains("/static/js/oauth-consent.js"),
        "壳页应引页面模块"
    );
    assert!(body.contains("<noscript>"), "同意页依赖 JS，须带无脚本提示");
}

/// `GET /api/oauth/consent`：重跑 authorize 校验序后回同意页展示信息——
/// client 展示名（未命名回退 client_id 前 8 字符）、resource indicator
/// （缺省 null，缺省文案归页面本地化）、授权者超管位。
#[tokio::test]
async fn consent_info_reports_client_and_grantor_role() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, Some("测试客户端"), &[REDIRECT_URI]).await;
    let query = authorize_query(&client_id, REDIRECT_URI);

    // 超管 cookie：client 名在场、resource 未带、is_super=true
    let resp = get(
        &fxt.app,
        &format!("/api/oauth/consent?{query}"),
        &[admin_cookie()],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "超管应取到同意信息");
    let v = json_body(resp).await;
    assert_eq!(v["client_name"], "测试客户端");
    assert!(v["resource"].is_null(), "未带 resource indicator 应为 null");
    assert_eq!(v["is_super"], true, "授权者是超管");

    // resource indicator（RFC 8707）在场 → 原样回显
    let with_res = format!(
        "{query}&{}",
        qs(&[("resource", "https://lingtai.test/mcp")])
    );
    let resp = get(
        &fxt.app,
        &format!("/api/oauth/consent?{with_res}"),
        &[admin_cookie()],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        json_body(resp).await["resource"],
        "https://lingtai.test/mcp"
    );

    // 普通用户 cookie：is_super=false（同意页不出管理员警示）
    let resp = get(
        &fxt.app,
        &format!("/api/oauth/consent?{query}"),
        &[alice_cookie(&fxt.app).await],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "普通用户应取到同意信息");
    let v = json_body(resp).await;
    assert_eq!(v["client_name"], "测试客户端");
    assert_eq!(v["is_super"], false, "普通用户不是超管");

    // 未命名 client：展示名回退 client_id 前 8 字符
    let unnamed = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let resp = get(
        &fxt.app,
        &format!(
            "/api/oauth/consent?{}",
            authorize_query(&unnamed, REDIRECT_URI)
        ),
        &[admin_cookie()],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        json_body(resp).await["client_name"],
        unnamed.chars().take(8).collect::<String>()
    );
}

/// `GET /api/oauth/consent` 拒绝面：匿名 401 JSON（不跳登录页）；凭据非
/// cookie 登录态（Bearer）同样 401——同意页展示的授权者与发码端点的登录
/// 判定同源；参数非法 400 中文错误 JSON（与 authorize 同一校验序、同
/// 文案）；oauth 缺席 404。
#[tokio::test]
async fn consent_info_guards() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, Some("测试客户端"), &[REDIRECT_URI]).await;
    let query = authorize_query(&client_id, REDIRECT_URI);
    let uri = format!("/api/oauth/consent?{query}");

    // 匿名：401 JSON，无 Location（不是 302 /login）
    let resp = get(&fxt.app, &uri, &[]).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "匿名应 401");
    assert!(resp.headers().get(header::LOCATION).is_none());
    assert_eq!(json_body(resp).await["error"], "unauthorized");

    // Bearer 凭据过了中间件，但没有 cookie 登录态：与发码端点同判 401
    let resp = get(
        &fxt.app,
        &uri,
        &[("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}"))],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "非 cookie 登录态应 401"
    );
    assert_eq!(json_body(resp).await["error"], "未登录或登录态已失效");

    // 未注册 client_id：400，与 GET /oauth/authorize 同文案
    let bad = format!(
        "/api/oauth/consent?{}",
        authorize_query("01AAAAAAAAAAAAAAAAAAAAAAAA", REDIRECT_URI)
    );
    let resp = get(&fxt.app, &bad, &[admin_cookie()]).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(json_body(resp).await["error"], "client_id 未知或未注册");

    // 白名单外 redirect_uri：400
    let bad = format!(
        "/api/oauth/consent?{}",
        authorize_query(&client_id, "http://127.0.0.1:9999/evil")
    );
    let resp = get(&fxt.app, &bad, &[admin_cookie()]).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json_body(resp).await["error"],
        "redirect_uri 未在客户端注册白名单内"
    );

    // oauth 缺席：端点不挂载 → 404
    let (app, _dir) = plain_fixture();
    let resp = get(
        &app,
        &uri,
        &[("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}"))],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "oauth 缺席不应挂载");
}

// ---- 10. approve 发码 ----

/// POST approve → 302 `{redirect_uri}?code&state`；code 26 字符 ULID；
/// OAuthState.codes 已入表（sub/is_super 跟随授权者——R-M73-4 的
/// super claim 源）。
#[tokio::test]
async fn consent_approve_issues_code() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;

    let form = qs(&[
        ("client_id", client_id.as_str()),
        ("redirect_uri", REDIRECT_URI),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "st-123"),
        ("decision", "approve"),
    ]);
    let resp = req(
        &fxt.app,
        "POST",
        "/oauth/authorize",
        &[
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            admin_cookie(),
        ],
        &form,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "approve 应 302");
    let loc = location(&resp);
    let query = loc
        .strip_prefix(&format!("{REDIRECT_URI}?"))
        .unwrap_or_else(|| panic!("Location 应以 redirect_uri? 开头：{loc}"));
    let pairs: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let code = pairs
        .iter()
        .find(|(k, _)| k == "code")
        .expect("应带 code")
        .1
        .clone();
    assert_ulid(&code);
    assert!(
        pairs.iter().any(|(k, v)| k == "state" && v == "st-123"),
        "state 透传"
    );

    // 入表断言（拿即删归 T3 token 端点——此处只发码）
    let codes = fxt.oauth.codes.lock().unwrap();
    let pc = codes
        .get(&code)
        .unwrap_or_else(|| panic!("code 应在 OAuthState.codes：{code}"));
    assert_eq!(pc.client_id, client_id);
    assert_eq!(pc.redirect_uri, REDIRECT_URI);
    assert_eq!(pc.challenge, CHALLENGE);
    assert_eq!(pc.sub, "default", "授权者 = bootstrap 超管 default");
    assert!(pc.is_super, "超管授权 → super claim 源为 true");
    assert!(pc.exp > 0, "exp = now + 60");
}

/// 过期清扫（终审 I-1）：发码① → 时钟注入推到①逻辑过期后 → 发码②
/// 触发入表前 retain —— ①被清扫（未消费码不滞留，内存 DoS 面封），
/// ②在场。每测试独立 fixture，注入不复位无跨用例泄漏。
#[tokio::test]
async fn expired_codes_swept_on_next_issue() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;

    let approve_form = |cid: String| {
        qs(&[
            ("client_id", cid.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("response_type", "code"),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("decision", "approve"),
        ])
    };
    let send = |cid: String| async {
        let resp = req(
            &fxt.app,
            "POST",
            "/oauth/authorize",
            &[
                (
                    "content-type".to_string(),
                    "application/x-www-form-urlencoded".to_string(),
                ),
                admin_cookie(),
            ],
            &approve_form(cid),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::FOUND, "approve 应 302");
        let loc = location(&resp);
        let query = loc
            .strip_prefix(&format!("{REDIRECT_URI}?"))
            .unwrap_or_else(|| panic!("Location 应以 redirect_uri? 开头：{loc}"));
        form_urlencoded::parse(query.as_bytes())
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .expect("应带 code")
    };

    let code1 = send(client_id.clone()).await;
    assert!(
        fxt.oauth.codes.lock().unwrap().contains_key(&code1),
        "码①入表"
    );

    // 时钟推到码① exp 之后（exp = 注入前真实 now + 60；推 10^10 秒
    // 必然越过），再发码②触发清扫
    fxt.oauth
        .now
        .store(10_000_000_000u64, std::sync::atomic::Ordering::Relaxed);
    let code2 = send(client_id).await;

    let codes = fxt.oauth.codes.lock().unwrap();
    assert!(
        !codes.contains_key(&code1),
        "过期未消费码①应被清扫（无界增长面封）"
    );
    assert!(codes.contains_key(&code2), "新码②在场");
    assert_ne!(code1, code2);
}

// ---- 11. deny 拒绝 ----

/// POST deny → 302 `error=access_denied`（state 透传；state 缺省省略）。
#[tokio::test]
async fn consent_deny_redirects_error() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;

    let form = qs(&[
        ("client_id", client_id.as_str()),
        ("redirect_uri", REDIRECT_URI),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "st-123"),
        ("decision", "deny"),
    ]);
    let resp = req(
        &fxt.app,
        "POST",
        "/oauth/authorize",
        &[
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            admin_cookie(),
        ],
        &form,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "deny 应 302");
    let loc = location(&resp);
    assert!(
        loc.starts_with(&format!("{REDIRECT_URI}?")),
        "Location：{loc}"
    );
    assert!(loc.contains("error=access_denied"), "应带 error：{loc}");
    assert!(loc.contains("state=st-123"), "state 透传：{loc}");

    // state 缺省 → 省略该参数（不出现 `state=`）
    let no_state = qs(&[
        ("client_id", client_id.as_str()),
        ("redirect_uri", REDIRECT_URI),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("decision", "deny"),
    ]);
    let resp = req(
        &fxt.app,
        "POST",
        "/oauth/authorize",
        &[
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            admin_cookie(),
        ],
        &no_state,
    )
    .await;
    let loc = location(&resp);
    assert!(!loc.contains("state="), "state 缺省应省略参数：{loc}");
}

// ---- 12. POST 重跑校验（防篡改） ----

/// POST /oauth/authorize 对表单域重跑全部校验：白名单外 redirect_uri →
/// 400（而非发码 302）——防 GET 校验后被篡改表单绕过。
#[tokio::test]
async fn authorize_post_revalidates_tampered_params() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let form = qs(&[
        ("client_id", client_id.as_str()),
        ("redirect_uri", "http://127.0.0.1:9999/evil"),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "st-123"),
        ("decision", "approve"),
    ]);
    let resp = req(
        &fxt.app,
        "POST",
        "/oauth/authorize",
        &[
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            admin_cookie(),
        ],
        &form,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "篡改 redirect_uri 应重跑校验拒 400"
    );
    let codes = fxt.oauth.codes.lock().unwrap();
    assert!(codes.is_empty(), "不应发码");
}
