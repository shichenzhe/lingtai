//! 登录失败限流与审计（语义见 docs/architecture.md §4.2）：`login_core`
//! 里的滑动窗限流——地址与账号两个维度各自计数，到阈值后 REST 答 429、
//! 表单面 303 带文案；每次真做了凭证校验的失败落一条 `user.login_failed`
//! （不带口令）。
//!
//! 装配：生产形态 AppState + `AuthFailThrottle::with_login_throttle`（策略
//! 与受信代理网段按用例给；缺省策略那条走公共夹具 `ldap_test_app`）；
//! MockVerifier 的脚本耗尽即放行——「被拒的尝试不外呼」靠调用记录数断言。
//! 被拒尝试的日志留痕在 `tests/login_refusal_log.rs`（单独成文件的原因写在那里）。

mod common;

use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header;
use lingtai_memory::Lingtai;
use lingtai_server::LdapCfg;
use lingtai_server::ldap::{LdapError, LdapVerifier, MockVerifier};
use lingtai_server::login_throttle::LoginThrottlePolicy;
use lingtai_server::rate_limit::{AuthFailThrottle, Cidr};
use tower::ServiceExt;

use common::DataDir;

const BOOTSTRAP: &str = "tok-login-throttle-test";
/// 两个不同的客户端地址。
const A: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
const B: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));

fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

fn policy(max_per_account: usize, max_per_ip: usize, window_secs: u64) -> LoginThrottlePolicy {
    LoginThrottlePolicy {
        max_per_account,
        max_per_ip,
        window: Duration::from_secs(window_secs),
    }
}

/// 配置态 app（验证器桩），限流策略与受信代理网段由用例给。
fn throttled_app(
    dir: &Path,
    policy: LoginThrottlePolicy,
    trusted: &[&str],
) -> (axum::Router, Arc<Lingtai>, Arc<MockVerifier>) {
    let mock = Arc::new(MockVerifier::new());
    let (app, lt) = app_with(
        dir,
        policy,
        trusted,
        Arc::clone(&mock) as Arc<dyn LdapVerifier>,
    );
    (app, lt, mock)
}

/// 配置态 app，验证器任意（闸门验证器走这里）；装配经公共夹具。
fn app_with(
    dir: &Path,
    policy: LoginThrottlePolicy,
    trusted: &[&str],
    verifier: Arc<dyn LdapVerifier>,
) -> (axum::Router, Arc<Lingtai>) {
    let auth_fail = AuthFailThrottle::new().with_login_throttle(
        policy,
        trusted.iter().map(|s| Cidr::parse(s).unwrap()).collect(),
    );
    common::ldap_test_app_with_throttle(
        dir,
        BOOTSTRAP,
        LdapCfg {
            url: "ldap://ldap.example.com:389".into(),
            dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
            ..LdapCfg::default()
        },
        verifier,
        false,
        auth_fail,
    )
}

/// 闸门验证器：每次调用计数后挂在闸门上，测试放行时统一答错凭据——
/// 用来把「同时在途」的请求钉在验证这一步。
#[derive(Clone)]
struct GateVerifier {
    arrivals: std::sync::Arc<AtomicUsize>,
    gate: tokio::sync::watch::Receiver<bool>,
}

impl GateVerifier {
    fn new() -> (Arc<Self>, tokio::sync::watch::Sender<bool>) {
        let (open, gate) = tokio::sync::watch::channel(false);
        (
            Arc::new(Self {
                arrivals: Arc::new(AtomicUsize::new(0)),
                gate,
            }),
            open,
        )
    }

    fn arrivals(&self) -> usize {
        self.arrivals.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl LdapVerifier for GateVerifier {
    async fn verify(&self, _username: &str, _password: &str) -> Result<(), LdapError> {
        self.arrivals.fetch_add(1, Ordering::SeqCst);
        let mut gate = self.gate.clone();
        while !*gate.borrow_and_update() {
            if gate.changed().await.is_err() {
                break;
            }
        }
        Err(LdapError::InvalidCredentials)
    }
}

/// 带对端地址与转发头的 POST（`ip = None` = 不带 ConnectInfo；`xff`
/// 每项一条 `X-Forwarded-For` 头行）。
async fn post(
    app: &axum::Router,
    uri: &str,
    content_type: &str,
    body: String,
    ip: Option<IpAddr>,
    xff: &[&str],
    lang: Option<&str>,
) -> axum::http::Response<Body> {
    let mut b = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", content_type);
    if let Some(ip) = ip {
        b = b.extension(axum::extract::ConnectInfo(std::net::SocketAddr::new(
            ip, 40000,
        )));
    }
    for line in xff {
        b = b.header("x-forwarded-for", *line);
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
    ip: Option<IpAddr>,
    xff: &[&str],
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
    ip: Option<IpAddr>,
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
        &[],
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
            rest(&app, Some(A), &[], "alice", "wrong").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let resp = rest(&app, Some(A), &[], "alice", "wrong").await;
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
        let _ = rest(&app, Some(A), &[], "alice", "wrong").await;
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
        let _ = rest(&app, Some(A), &[], name, "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), &[], "dave", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        rest(&app, Some(B), &[], "alice", "wrong").await.status(),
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
        let _ = rest(&app, Some(v4(10, 0, 0, octet)), &[], "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(v4(10, 0, 0, 9)), &[], "alice", "wrong")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(mock.recorded().len(), 3);
}

/// 取不到对端地址（请求没带 ConnectInfo）：地址维度不参与——不能把
/// 「没有地址」当成同一个地址，否则全员共用一个窗；账号维度照常，审计
/// 里的 `ip` 记为空。
#[tokio::test]
async fn without_a_peer_address_only_the_account_dimension_counts() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(2, 1, 900), &[]);
    for name in ["alice", "bob"] {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, None, &[], name, "wrong").await.status(),
            StatusCode::UNAUTHORIZED,
            "地址阈值是 1：缺地址的第二个账号不该被拒"
        );
    }
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, None, &[], "carol", "wrong").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        rest(&app, None, &[], "carol", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let events = failed_login_events(&lt).await;
    assert_eq!(events.len(), 4);
    assert!(
        events.iter().all(|e| e.payload["ip"].is_null()),
        "取不到地址时审计里的 ip 是 null"
    );
    assert_eq!(mock.recorded().len(), 4);
}

/// 登录成功清掉该账号的失败；地址上的不清（一个有效账号登录一次不该
/// 替同一地址上的猜测赎罪）。
#[tokio::test]
async fn a_successful_login_clears_the_account_but_not_the_address() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(3, 4, 900), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), &[], "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "right").await.status(),
        StatusCode::OK
    );
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, Some(A), &[], "alice", "wrong").await.status(),
            StatusCode::UNAUTHORIZED,
            "账号的失败随成功清掉——否则累计第 3 次已是 429"
        );
    }
    assert_eq!(
        rest(&app, Some(A), &[], "bob", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "地址上已有 4 次失败，成功登录不清它"
    );
}

/// 上游不可达与用户名不合法都不是「猜口令失败」，不计数、不落审计——
/// 上游故障期间若计数，恢复时全员都进不来。
#[tokio::test]
async fn unreachable_and_malformed_usernames_do_not_count() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(2, 100, 900), &[]);
    for _ in 0..5 {
        mock.script(Err(LdapError::Unreachable("boom".into())));
        assert_eq!(
            rest(&app, Some(A), &[], "alice", "wrong").await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    for _ in 0..5 {
        assert_eq!(
            rest(&app, Some(A), &[], "Bad User", "wrong").await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        failed_login_events(&lt).await.len(),
        0,
        "上游不可达与用户名不合法都不落登录失败事件"
    );
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "wrong").await.status(),
        StatusCode::UNAUTHORIZED,
        "不该被前面的 503 / 400 拦住"
    );
    assert_eq!(mock.recorded().len(), 6, "用户名不合法的请求没有外呼");
}

/// 每次真做了校验的失败落一条 `user.login_failed`（不带口令，actor =
/// anonymous——身份没被证实）；`blocked_by` 列出被这次失败正好推到阈值
/// 的维度（两个维度同时到就都列）；被拒的尝试不落（刷请求刷不爆审计）。
#[tokio::test]
async fn every_checked_failure_is_audited_without_the_password() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(3, 4, 900), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = form(&app, Some(A), "alice", "s3cret-hush", None).await;
    }
    mock.script(Err(LdapError::InvalidCredentials));
    let _ = rest(&app, Some(A), &[], "bob", "s3cret-hush").await;
    // alice 第三次：账号第 3 次、地址第 4 次——两个维度同时被它推到阈值
    mock.script(Err(LdapError::InvalidCredentials));
    let _ = form(&app, Some(A), "alice", "s3cret-hush", None).await;
    let _ = form(&app, Some(A), "alice", "s3cret-hush", None).await; // 被拒
    mock.script(Err(LdapError::InvalidCredentials));
    let _ = rest(&app, Some(B), &[], "carol", "s3cret-hush").await;

    let dims = |v: &serde_json::Value| -> Vec<String> {
        v["blocked_by"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d.as_str().unwrap().to_string())
            .collect()
    };
    let mut seen: Vec<(String, String, String, Vec<String>)> = Vec::new();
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
            dims(&ev.payload),
        ));
        assert_eq!(ev.payload["reason"], "invalid_credentials");
        assert!(ev.payload.get("password").is_none(), "payload 没有口令键");
    }
    seen.sort();
    let row = |u: &str, ip: &str, face: &str, by: &[&str]| {
        (
            u.to_string(),
            ip.to_string(),
            face.to_string(),
            by.iter().map(|d| d.to_string()).collect(),
        )
    };
    assert_eq!(
        seen,
        vec![
            row("alice", "10.0.0.1", "form", &[]),
            row("alice", "10.0.0.1", "form", &[]),
            row("alice", "10.0.0.1", "form", &["account", "ip"]),
            row("bob", "10.0.0.1", "rest", &[]),
            row("carol", "10.0.0.2", "rest", &[]),
        ],
        "五次真校验的失败各一条；被拒的那次不落"
    );
    assert_eq!(mock.recorded().len(), 5, "被拒的那次不外呼");
}

/// 空口令是「不可能对的凭证」：不外呼 LDAP，但照样计失败、落审计。
#[tokio::test]
async fn an_empty_password_counts_as_a_failed_login() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(2, 100, 900), &[]);
    for _ in 0..2 {
        assert_eq!(
            rest(&app, Some(A), &[], "alice", "").await.status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert!(mock.recorded().is_empty(), "空口令不外呼 LDAP");
    assert_eq!(failed_login_events(&lt).await.len(), 2);
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "whatever").await.status(),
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
            rest(&app, Some(A), &[], "alice", "wrong").await.status(),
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
    let proxy = Some(v4(127, 0, 0, 1));
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, proxy, &["198.51.100.7"], "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, proxy, &["198.51.100.8"], "alice", "wrong")
            .await
            .status(),
        StatusCode::OK,
        "同一代理后的另一个客户端不受影响（脚本耗尽 = 放行）"
    );
    assert_eq!(
        rest(&app, proxy, &["198.51.100.7"], "alice", "wrong")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let direct = Some(v4(203, 0, 113, 9));
    for client in ["1.1.1.1", "2.2.2.2"] {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, direct, &[client], "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, direct, &["3.3.3.3"], "alice", "wrong")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS,
        "不受信的对端换转发头也还是同一个地址"
    );
}

/// 到期自动放行：窗 2 秒的短窗走真时间（细粒度的滑动语义由计数件的
/// 单测用可控时钟锁，这里只锁「会自己恢复」）。
#[tokio::test]
async fn the_block_lifts_once_the_window_has_passed() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(2, 100, 2), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), &[], "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    tokio::time::sleep(Duration::from_millis(2100)).await;
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "wrong").await.status(),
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
        let status = rest(&app, Some(A), &[], "alice", "wrong").await.status();
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "第 {} 次失败仍是 401",
            i + 1
        );
    }
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "第 11 次被拒"
    );
}

/// 判定与占位必须是一步：20 个请求同时到，只有阈值那么多个真去验
/// 凭证，其余当场 429。判定在记账之前、中间隔着外呼的话，同时到的
/// 请求会全部通过判定——一次突发就能多猜很多次。
#[tokio::test]
async fn a_concurrent_burst_gets_no_more_credential_checks_than_the_threshold() {
    let dir = DataDir::new();
    let (gate, open) = GateVerifier::new();
    let (app, lt) = app_with(dir.path(), policy(3, 100, 900), &[], gate.clone());
    let mut in_flight = Vec::new();
    for _ in 0..20 {
        let app = app.clone();
        in_flight.push(tokio::spawn(async move {
            rest(&app, Some(A), &[], "alice", "wrong").await.status()
        }));
    }
    while gate.arrivals() < 3 {
        // 旧实现在这里会一路数到 20；给个上限免得卡死
        assert!(in_flight.iter().all(|h| !h.is_finished()));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    open.send(true).unwrap();
    let mut statuses = Vec::new();
    for h in in_flight {
        statuses.push(h.await.unwrap());
    }
    assert_eq!(gate.arrivals(), 3, "到达验证器的请求数 = 阈值");
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == StatusCode::UNAUTHORIZED)
            .count(),
        3
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        17
    );
    // 三次失败里恰好一次是「把账号推到阈值」的那次——占位在同一次加锁
    // 里，不会有两行都自认是跨过阈值的那一次
    let events = failed_login_events(&lt).await;
    assert_eq!(events.len(), 3);
    let crossing = events
        .iter()
        .filter(|e| e.payload["blocked_by"] == serde_json::json!(["account"]))
        .count();
    assert_eq!(
        crossing,
        1,
        "{:?}",
        events
            .iter()
            .map(|e| e.payload["blocked_by"].clone())
            .collect::<Vec<_>>()
    );
}

/// REST 登录请求自带 token（比如管理员带着 Bearer 调试登录）时，口令错
/// 的 401 只落管道那一条 invalid_credentials——外层的认证失败审计中间件
/// 不得再记一条「无效 token」（登录端点的 401 不是 token 被判无效）。
#[tokio::test]
async fn a_wrong_password_on_the_rest_face_is_not_also_audited_as_an_invalid_token() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(10, 100, 900), &[]);
    mock.script(Err(LdapError::InvalidCredentials));
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {BOOTSTRAP}"))
                .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                    A, 40000,
                ))))
                .body(Body::from(
                    serde_json::json!({ "username": "alice", "password": "wrong" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    let events = failed_login_events(&lt).await;
    assert_eq!(events.len(), 1, "一次失败一条：{:?}", events);
    assert_eq!(events[0].payload["reason"], "invalid_credentials");
}

/// `blocked_by` 在只有地址维度到阈值时只列地址（账号维度没到）。
#[tokio::test]
async fn blocked_by_names_the_address_dimension_alone() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(100, 2, 900), &[]);
    for name in ["alice", "bob"] {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), &[], name, "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), &[], "carol", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "地址上已到阈值"
    );
    let mut by: Vec<(String, Vec<String>)> = failed_login_events(&lt)
        .await
        .iter()
        .map(|e| {
            (
                e.payload["username"].as_str().unwrap().to_string(),
                e.payload["blocked_by"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| d.as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect();
    by.sort();
    assert_eq!(
        by,
        vec![
            ("alice".to_string(), vec![]),
            ("bob".to_string(), vec!["ip".to_string()]),
        ]
    );
}

/// 账号禁用的 403 不是猜口令失败：不计数、不落审计；凭证验证通过即清
/// 该账号的旧账（即使随后因禁用被拒）。阈值 2：错一次（未到阈值）→
/// 对一次（403）→ 再错一次仍是 401——旧账没清的话这次已是 429；再错
/// 一次才到阈值。
#[tokio::test]
async fn a_disabled_account_answer_is_not_a_failed_login() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(2, 100, 900), &[]);
    lt.store
        .create_user("dave", &"a".repeat(64), false, None)
        .await
        .unwrap();
    lt.store.set_user_disabled("dave", true).await.unwrap();
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(&app, Some(A), &[], "dave", "wrong").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        rest(&app, Some(A), &[], "dave", "davepass").await.status(),
        StatusCode::FORBIDDEN,
        "凭证对了，因禁用被拒"
    );
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(&app, Some(A), &[], "dave", "wrong").await.status(),
        StatusCode::UNAUTHORIZED,
        "403 那次不计数、且凭证验证通过已清旧账——这次不该是 429"
    );
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(&app, Some(A), &[], "dave", "wrong").await.status(),
        StatusCode::UNAUTHORIZED,
        "清账之后的第二次失败——仍放行"
    );
    assert_eq!(
        rest(&app, Some(A), &[], "dave", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "清账之后攒满两次，才到阈值"
    );
    let events = failed_login_events(&lt).await;
    assert_eq!(events.len(), 3, "只有三次错口令落事件；403 不落");
    assert!(events.iter().all(|e| e.payload["username"] == "dave"));
    assert_eq!(mock.recorded().len(), 4);
}

/// 用户名白名单先于限流：已被拦下的地址配一个不合法的用户名，答的仍是
/// 400 而不是 429——限流判定排在白名单之后（账号维度那一半同理，只是
/// 不合法的用户名本来就不在账号维度的键空间里，看不出先后）。
#[tokio::test]
async fn the_username_whitelist_is_judged_before_the_throttle() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(100, 1, 900), &[]);
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "wrong").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        rest(&app, Some(A), &[], "bob", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "这个地址已到阈值"
    );
    assert_eq!(
        rest(&app, Some(A), &[], "Bad User", "wrong").await.status(),
        StatusCode::BAD_REQUEST,
        "不合法的用户名先答 400，不轮到地址维度的 429"
    );
    assert_eq!(mock.recorded().len(), 1);
}

/// 只关一个维度时另一个照常生效（管道层）。
#[tokio::test]
async fn each_dimension_can_be_switched_off_on_its_own() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(0, 2, 900), &[]);
    for name in ["alice", "bob"] {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, Some(A), &[], name, "wrong").await.status(),
            StatusCode::UNAUTHORIZED,
            "账号维度关着：同一账号连错也不拦"
        );
    }
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "地址维度照常：地址上已两次"
    );

    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(2, 0, 900), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), &[], "alice", "wrong").await;
    }
    assert_eq!(
        rest(&app, Some(A), &[], "alice", "wrong").await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "账号维度照常"
    );
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(&app, Some(A), &[], "bob", "wrong").await.status(),
        StatusCode::UNAUTHORIZED,
        "地址维度关着：同一地址的别的账号不受牵连"
    );
}

/// 代理把追加的地址写成另一条 `X-Forwarded-For` 头行（不并入同一行）：
/// 多条头行当一行读——客户端自填的第一行不采信，限流计的与审计行落的
/// 都是代理追加的那个地址。
#[tokio::test]
async fn forwarded_for_spread_over_two_header_lines_reads_as_one() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(100, 2, 900), &["127.0.0.1"]);
    let proxy = Some(v4(127, 0, 0, 1));
    // 客户端 198.51.100.7 每次自填一个不同的地址，代理另起一行追加真实地址
    for forged in ["9.9.9.1", "9.9.9.2"] {
        mock.script(Err(LdapError::InvalidCredentials));
        let resp = rest(&app, proxy, &[forged, "198.51.100.7"], "alice", "wrong").await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }
    let ips: Vec<String> = failed_login_events(&lt)
        .await
        .into_iter()
        .map(|ev| ev.payload["ip"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ips, ["198.51.100.7"; 2], "审计行记代理追加的真实客户端");
    // 真实客户端的地址维度已满：再自填一个新地址换不出新配额
    assert_eq!(
        rest(&app, proxy, &["9.9.9.3", "198.51.100.7"], "bob", "wrong")
            .await
            .status(),
        StatusCode::TOO_MANY_REQUESTS,
        "被拒的这次不验凭证"
    );
    assert_eq!(mock.recorded().len(), 2);
}

/// IPv6 按 /64 归并计地址维度：一个终端通常至少握有整个 /64，逐地址计数
/// 等于没限。同 /64 内换地址、换账号都还是同一份配额；同一个 /48 里别的
/// /64 不受牵连（归并没有粗到 /48）；审计行的 `ip` 仍记精确地址。
#[tokio::test]
async fn ipv6_addresses_in_one_prefix_share_the_address_window() {
    let dir = DataDir::new();
    let (app, lt, mock) = throttled_app(dir.path(), policy(100, 2, 900), &[]);
    let first = "2001:db8:1::10";
    let rotated = "2001:db8:1::ffff:ffff:ffff:1";
    for (peer, account) in [(first, "alice"), (rotated, "bob")] {
        mock.script(Err(LdapError::InvalidCredentials));
        assert_eq!(
            rest(&app, Some(peer.parse().unwrap()), &[], account, "wrong")
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }
    // 第三个地址（第三个账号）：同一个 /64，地址维度已满
    assert_eq!(
        rest(
            &app,
            Some("2001:db8:1::12".parse().unwrap()),
            &[],
            "carol",
            "wrong"
        )
        .await
        .status(),
        StatusCode::TOO_MANY_REQUESTS,
        "同 /64 内轮换地址绕不过地址维度"
    );
    assert_eq!(mock.recorded().len(), 2, "被拒的这次不验凭证");
    // 另一个 /64：新配额
    mock.script(Err(LdapError::InvalidCredentials));
    assert_eq!(
        rest(
            &app,
            Some("2001:db8:1:1::10".parse().unwrap()),
            &[],
            "dave",
            "wrong"
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED,
        "同一个 /48 里别的 /64 不受牵连"
    );
    // 事件按落的先后排（`list_events_by_kind` 新的在前）
    let mut ips: Vec<String> = failed_login_events(&lt)
        .await
        .into_iter()
        .map(|ev| ev.payload["ip"].as_str().unwrap().to_string())
        .collect();
    ips.sort();
    let mut expected: Vec<String> = [first, rotated, "2001:db8:1:1::10"]
        .iter()
        .map(|raw| raw.parse::<std::net::Ipv6Addr>().unwrap().to_string())
        .collect();
    expected.sort();
    assert_eq!(ips, expected, "审计行记精确地址（地址的规范写法）");
}

/// 凭证验证通过后、因存储层读失败答 503 的那一次同样清掉该账号的失败
/// （凭证已证实就是证实了）：手滑到阈值的人输对口令时撞上存储抖动，
/// 存储恢复后不必再等一个窗。
#[tokio::test]
async fn a_verified_login_that_hits_a_broken_store_still_clears_the_account() {
    let dir = DataDir::new();
    let (app, _lt, mock) = throttled_app(dir.path(), policy(3, 100, 900), &[]);
    for _ in 0..2 {
        mock.script(Err(LdapError::InvalidCredentials));
        let _ = rest(&app, Some(A), &[], "alice", "wrong").await;
    }
    // users 表读不出来：凭证验证通过后的那一步失败
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    conn.execute_batch("ALTER TABLE users RENAME TO users_parked")
        .unwrap();
    mock.script(Ok(()));
    let resp = rest(&app, Some(A), &[], "alice", "right").await;
    assert_eq!(resp.status().as_u16(), 503, "存储层读失败如实 503");
    conn.execute_batch("ALTER TABLE users_parked RENAME TO users")
        .unwrap();
    drop(conn);
    // 账号的失败已清（清账在读取 users 表之前）：存储恢复后又猜错三次才
    // 再到阈值；没清的话旧的两次还背着，第二次错口令之后就是 429
    let mut statuses = Vec::new();
    for _ in 0..4 {
        mock.script(Err(LdapError::InvalidCredentials));
        statuses.push(
            rest(&app, Some(A), &[], "alice", "wrong")
                .await
                .status()
                .as_u16(),
        );
    }
    assert_eq!(statuses, [401, 401, 401, 429], "验证通过的那次已经清账");
}
