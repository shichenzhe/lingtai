//! 登录失败限流与审计（审计账本 §十三）：`login_core` 里的滑动窗限流——
//! 地址与账号两个维度各自计数，到阈值后 REST 答 429、表单面 303 带文案；
//! 每次真做了凭证校验的失败落一条 `user.login_failed`（不带口令）。
//!
//! 装配：生产形态 AppState + `AuthFailThrottle::with_login_throttle`（策略
//! 与受信代理网段按用例给；缺省策略那条走公共夹具 `ldap_test_app`）；
//! MockVerifier 的脚本耗尽即放行——「被拒的尝试不外呼」靠调用记录数断言。

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::ldap::{LdapError, LdapVerifier, MockVerifier};
use lingtai_server::login_throttle::LoginThrottlePolicy;
use lingtai_server::rate_limit::{AuthFailThrottle, Cidr};
use lingtai_server::{AppState, LdapCfg, ServeConfig, build_router_with_identities};
use tower::ServiceExt;

use common::DataDir;

const BOOTSTRAP: &str = "tok-login-throttle-test";
/// 三个不同的客户端地址。
const A: [u8; 4] = [10, 0, 0, 1];
const B: [u8; 4] = [10, 0, 0, 2];

fn policy(max_per_account: usize, max_per_ip: usize, window_secs: u64) -> LoginThrottlePolicy {
    LoginThrottlePolicy {
        max_per_account,
        max_per_ip,
        window: Duration::from_secs(window_secs),
    }
}

/// 配置态 app，限流策略与受信代理网段由用例给。
fn throttled_app(
    dir: &Path,
    policy: LoginThrottlePolicy,
    trusted: &[&str],
) -> (axum::Router, Arc<Lingtai>, Arc<MockVerifier>) {
    let mock = Arc::new(MockVerifier::new());
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        lt: Arc::clone(&lt),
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
        ldap_verifier: Some(Arc::clone(&mock) as Arc<dyn LdapVerifier>),
        rate_limiter: None,
        auth_fail: Arc::new(AuthFailThrottle::new().with_login_throttle(
            policy,
            trusted.iter().map(|s| Cidr::parse(s).unwrap()).collect(),
        )),
        oauth: None,
        metrics: None,
        system_config: lingtai_server::api::system::SystemConfigView::from_cfg(
            &ServeConfig::default(),
            "token".into(),
        ),
    };
    let ids = AuthIdentities::db_backed(Some(BOOTSTRAP.into()), Arc::clone(&lt)).with_ldap_login();
    (build_router_with_identities(state, Some(ids)), lt, mock)
}

/// 带对端地址与可选转发头的 POST（`ip = None` = 不带 ConnectInfo）。
async fn post(
    app: &axum::Router,
    uri: &str,
    content_type: &str,
    body: String,
    ip: Option<[u8; 4]>,
    xff: Option<&str>,
    lang: Option<&str>,
) -> axum::http::Response<Body> {
    let mut b = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", content_type);
    if let Some(ip) = ip {
        b = b.extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            ip, 40000,
        ))));
    }
    if let Some(xff) = xff {
        b = b.header("x-forwarded-for", xff);
    }
    if let Some(lang) = lang {
        b = b.header("cookie", format!("lt-lang={lang}"));
    }
    app.clone()
        .oneshot(b.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}

/// `POST /api/auth/login`（JSON）。
async fn rest(
    app: &axum::Router,
    ip: Option<[u8; 4]>,
    xff: Option<&str>,
    username: &str,
    password: &str,
) -> axum::http::Response<Body> {
    post(
        app,
        "/api/auth/login",
        "application/json",
        serde_json::json!({ "username": username, "password": password }).to_string(),
        ip,
        xff,
        None,
    )
    .await
}

/// `POST /login`（表单）。
async fn form(
    app: &axum::Router,
    ip: Option<[u8; 4]>,
    username: &str,
    password: &str,
    lang: Option<&str>,
) -> axum::http::Response<Body> {
    post(
        app,
        "/login",
        "application/x-www-form-urlencoded",
        format!("username={username}&password={password}"),
        ip,
        None,
        lang,
    )
    .await
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// `Location: /app/login?err=<百分号编码文案>` 里的文案（测试侧自持的
/// 解码副本，与 ldap_login.rs 同形）。
async fn err_banner(resp: axum::http::Response<Body>) -> (StatusCode, String) {
    let status = resp.status();
    let loc = resp
        .headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        loc.starts_with("/app/login?err="),
        "应改道登录页带错误横幅：{loc}"
    );
    let encoded = loc.split("err=").nth(1).unwrap_or_default();
    let mut out = Vec::new();
    let bytes = encoded.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |c: u8| match c {
                b'0'..=b'9' => Some(c - b'0'),
                b'a'..=b'f' => Some(c - b'a' + 10),
                b'A'..=b'F' => Some(c - b'A' + 10),
                _ => None,
            };
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    (status, String::from_utf8(out).unwrap())
}

async fn failed_login_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind("user.login_failed", 50)
        .await
        .unwrap()
}

/// REST：同一账号连错到阈值 → 429 + Retry-After；被拒的这一次没有外呼
/// LDAP（脚本已耗尽——真外呼会放行成 200）。
#[tokio::test]
async fn rest_login_is_refused_once_the_account_threshold_is_reached() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(3, 100, 900), &[]);
    for _ in 0..3 {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, Some(A), None, "alice", "wrong").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let resp = rest(&app, Some(A), None, "alice", "wrong").await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = resp
        .headers()
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .expect("Retry-After 头");
    assert!((1..=900).contains(&retry), "等待秒数落在窗长之内：{retry}");
    let v = json_body(resp).await;
    assert_eq!(v["error"], "too many failed login attempts");
    assert_eq!(
        v["retry_after_secs"].as_u64(),
        Some(retry),
        "响应体与头同一个数"
    );
    assert_eq!(mock.recorded().len(), 3, "被拒的尝试不该外呼 LDAP");
}

/// 表单面与 REST 共用同一份计数；拒绝文案按访问者语言给、带等待秒数。
#[tokio::test]
async fn the_form_face_shares_the_counter_and_speaks_the_visitor_language() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(3, 100, 900), &[]);
    for _ in 0..3 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), None, "alice", "wrong").await;
    }
    for (lang, needle) in [
        (None, "秒"),
        (Some("en"), "Too many failed sign-in attempts"),
    ] {
        let resp = form(&app, Some(A), "alice", "wrong", lang).await;
        let (status, banner) = err_banner(resp).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert!(banner.contains(needle), "{lang:?}：{banner}");
        assert!(
            banner.chars().any(|c| c.is_ascii_digit()),
            "文案应带等待秒数：{banner}"
        );
    }
    assert_eq!(mock.recorded().len(), 3, "表单面被拒的尝试同样不外呼");
}

/// 地址维度：同一地址换账号也进不来；别的地址不受牵连。
#[tokio::test]
async fn the_address_dimension_refuses_other_accounts_from_the_same_address() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(100, 3, 900), &[]);
    for name in ["alice", "bob", "carol"] {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), None, name, "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), None, "dave", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        rest(&app, Some(B), None, "alice", "wrong").await.status(),
        StatusCode::OK,
        "别的地址照常（脚本耗尽 = 放行）"
    );
    assert_eq!(mock.recorded().len(), 4);
}

/// 账号维度：换地址也进不来。
#[tokio::test]
async fn the_account_dimension_refuses_a_new_address() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(3, 100, 900), &[]);
    for octet in 1..=3u8 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some([10, 0, 0, octet]), None, "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, Some([10, 0, 0, 9]), None, "alice", "wrong")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(mock.recorded().len(), 3);
}

/// 取不到对端地址（请求没带 ConnectInfo）：地址维度不参与——不能把
/// 「没有地址」当成同一个地址，否则全员共用一个窗；账号维度照常。
#[tokio::test]
async fn without_a_peer_address_only_the_account_dimension_counts() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(2, 1, 900), &[]);
    for name in ["alice", "bob"] {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, None, None, name, "wrong").await.status(),
            StatusCode::UNAUTHORIZED,
            "地址阈值是 1：缺地址的第二个账号不该被拒"
        );
    }
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, None, None, "carol", "wrong").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        rest(&app, None, None, "carol", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// 登录成功清掉该账号的失败；地址上的不清（一个有效账号登录一次不该
/// 替同一地址上的猜测赎罪）。
#[tokio::test]
async fn a_successful_login_clears_the_account_but_not_the_address() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(3, 4, 900), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), None, "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), None, "alice", "right").await.status(),
        StatusCode::OK
    );
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, Some(A), None, "alice", "wrong").await.status(),
            StatusCode::UNAUTHORIZED,
            "账号的失败随成功清掉——否则累计第 3 次已是 429"
        );
    }
    assert_eq!(
        rest(&app, Some(A), None, "bob", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "地址上已有 4 次失败，成功登录不清它"
    );
}

/// 上游不可达与用户名不合法都不是「猜口令失败」，不计数——上游故障
/// 期间若计数，恢复时全员都进不来。
#[tokio::test]
async fn unreachable_and_malformed_usernames_do_not_count() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(2, 100, 900), &[]);
    for _ in 0..5 {
        mock.script(Err(LdapError::Unreachable("boom".into())));
        assert_eq!(
            rest(&app, Some(A), None, "alice", "wrong").await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    for _ in 0..5 {
        assert_eq!(
            rest(&app, Some(A), None, "Bad User", "wrong")
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(&app, Some(A), None, "alice", "wrong").await.status(),
        StatusCode::UNAUTHORIZED,
        "不该被前面的 503 / 400 拦住"
    );
    assert_eq!(mock.recorded().len(), 6, "用户名不合法的请求没有外呼");
}

/// 每次真做了校验的失败落一条 `user.login_failed`（不带口令，actor =
/// anonymous——身份没被证实）；到阈值的那条标 `blocked`；被拒的尝试
/// 不落（刷请求刷不爆审计）。
#[tokio::test]
async fn every_checked_failure_is_audited_without_the_password() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(2, 100, 900), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = form(&app, Some(A), "alice", "s3cret-hush", None).await;
    }
    let _ = form(&app, Some(A), "alice", "s3cret-hush", None).await; // 被拒
    mock.script(Err(LdapError::InvalidCredentials));
    let _ = rest(&app, Some(B), None, "bob", "s3cret-hush").await;

    let mut seen: Vec<(String, String, String, bool)> = Vec::new();
    for ev in failed_login_events(&lt).await {
        assert_eq!(ev.actor, "anonymous");
        assert!(
            !ev.payload.to_string().contains("s3cret-hush"),
            "审计事件不带口令"
        );
        seen.push((
            ev.payload["username"].as_str().unwrap().to_string(),
            ev.payload["ip"].as_str().unwrap().to_string(),
            ev.payload["face"].as_str().unwrap().to_string(),
            ev.payload["blocked"].as_bool().unwrap(),
        ));
        assert_eq!(ev.payload["reason"], "invalid_credentials");
        assert!(ev.payload.get("password").is_none(), "payload 没有口令键");
    }
    seen.sort();
    assert_eq!(
        seen,
        vec![
            (
                "alice".to_string(),
                "10.0.0.1".to_string(),
                "form".to_string(),
                false
            ),
            (
                "alice".to_string(),
                "10.0.0.1".to_string(),
                "form".to_string(),
                true
            ),
            (
                "bob".to_string(),
                "10.0.0.2".to_string(),
                "rest".to_string(),
                false
            ),
        ],
        "两次表单失败（第二次到阈值）+ 一次 REST 失败；被拒的那次不落"
    );
}

/// 空口令是「不可能对的凭证」：不外呼 LDAP，但照样计失败、落审计。
#[tokio::test]
async fn an_empty_password_counts_as_a_failed_login() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(2, 100, 900), &[]);
    for _ in 0..2 {
        assert_eq!(
            rest(&app, Some(A), None, "alice", "").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert!(mock.recorded().is_empty(), "空口令不外呼 LDAP");
    assert_eq!(failed_login_events(&lt).await.len(), 2);
    assert_eq!(
        rest(&app, Some(A), None, "alice", "whatever")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS,
        "两次空口令之后，带口令的第三次也被拒"
    );
}

/// 两个阈值都配 0 = 限流关：失败照常 401，审计照落。
#[tokio::test]
async fn the_throttle_can_be_switched_off_while_failures_are_still_audited() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(0, 0, 900), &[]);
    for _ in 0..12 {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, Some(A), None, "alice", "wrong").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(mock.recorded().len(), 12);
    assert_eq!(failed_login_events(&lt).await.len(), 12);
}

/// 反代之后：只有受信代理带来的 `X-Forwarded-For` 才当客户端地址；
/// 不受信的对端自填的转发头不采信（按对端地址计）。
#[tokio::test]
async fn forwarded_for_counts_only_when_it_comes_from_a_trusted_proxy() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(100, 2, 900), &["127.0.0.1"]);
    let proxy = Some([127, 0, 0, 1]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, proxy, Some("198.51.100.7"), "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, proxy, Some("198.51.100.8"), "alice", "wrong")
            .await
            .status(),
        StatusCode::OK,
        "同一代理后的另一个客户端不受影响（脚本耗尽 = 放行）"
    );
    assert_eq!(
        rest(&app, proxy, Some("198.51.100.7"), "alice", "wrong")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let direct = Some([203, 0, 113, 9]);
    for client in ["1.1.1.1", "2.2.2.2"] {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, direct, Some(client), "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, direct, Some("3.3.3.3"), "alice", "wrong")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS,
        "不受信的对端换转发头也还是同一个地址"
    );
}

/// 到期自动放行：窗 1 秒的短窗走真时间（细粒度的滑动语义由计数件的
/// 单测用可控时钟锁，这里只锁「会自己恢复」）。
#[tokio::test]
async fn the_block_lifts_once_the_window_has_passed() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(2, 100, 1), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), None, "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), None, "alice", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        rest(&app, Some(A), None, "alice", "wrong").await.status(),
        StatusCode::OK,
        "出窗后放行（脚本耗尽 = 放行）"
    );
}

/// 什么都没配的装配（公共夹具，`AuthFailThrottle::new()`）吃缺省策略：
/// 账号 10 次到阈值。
#[tokio::test]
async fn the_default_policy_applies_without_any_configuration() {
    let dir = DataDir::new();
    let mock = Arc::new(MockVerifier::new());
    let ldap = LdapCfg {
        url: "ldap://ldap.example.com:389".into(),
        dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
        ..LdapCfg::default()
    };
    let (app, _lt) = common::ldap_test_app(dir.path(), BOOTSTRAP, ldap, Arc::clone(&mock));
    for i in 0..10 {
        mock.script(Err(LdapError::InvalidCredentials));
        let status = rest(&app, Some(A), None, "alice", "wrong").await.status();
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "第 {} 次失败仍是 401",
            i + 1
        );
    }
    assert_eq!(
        rest(&app, Some(A), None, "alice", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "第 11 次被拒"
    );
}
