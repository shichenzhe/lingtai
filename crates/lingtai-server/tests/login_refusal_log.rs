//! 登录失败限流的日志留痕（语义见 docs/architecture.md §10）：被拒的尝试
//! 不落审计行、不外呼，只进日志——拦着的键累计被拒第 1 次与之后每个数量级
//! 各告警一行（WARN，带账号、地址、在拦的维度与累计数），其余每次一行 debug。
//!
//! 单独成一个测试文件、不并入 `tests/login_throttle.rs`：断言靠捕获 tracing
//! 输出（`common::log_capture`），而 tracing 的 callsite 兴趣缓存是进程级且
//! 粘住的——同一个日志点若先在没有 subscriber 的线程上第一次求值（同一
//! 二进制里并行跑的别的用例也会走到被拒这一步），就被钉成 never，之后装上
//! subscriber 也捕不到。本文件只有这一条用例，那两个日志点只在这里求值。
//! 缺省策略（账号 10 次 / 15 分钟）：空口令连错 10 次把账号维度打满——空口令
//! 计失败且不外呼——再连打 100 次看日志。

mod common;

use axum::body::Body;
use axum::extract::Request;
use lingtai_server::LdapCfg;
use lingtai_server::ldap::MockVerifier;
use std::sync::Arc;
use tower::ServiceExt;

use common::DataDir;

/// `POST /api/auth/login`，alice 的空口令；返回状态码。
async fn empty_password(app: &axum::Router) -> u16 {
    app.clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header("content-type", "application/json")
                .extension(axum::extract::ConnectInfo(std::net::SocketAddr::new(
                    std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1)),
                    40000,
                )))
                .body(Body::from(
                    serde_json::json!({ "username": "alice", "password": "" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
        .as_u16()
}

#[tokio::test]
async fn refused_attempts_leave_a_trace_in_the_log() {
    let dir = DataDir::new();
    let mock = Arc::new(MockVerifier::new());
    let (app, lt) = common::ldap_test_app(
        dir.path(),
        "tok-login-refusal-log",
        LdapCfg {
            url: "ldap://ldap.example.com:389".into(),
            dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
            ..LdapCfg::default()
        },
        Arc::clone(&mock),
    );
    for _ in 0..10 {
        assert_eq!(empty_password(&app).await, 401);
    }

    let (_guard, log) = common::log_capture();
    let mut statuses = Vec::new();
    for _ in 0..100 {
        statuses.push(empty_password(&app).await);
    }
    assert_eq!(statuses, [429; 100]);
    assert_eq!(mock.recorded().len(), 0, "空口令与被拒的尝试都不外呼");
    assert_eq!(
        lt.store
            .list_events_by_kind("user.login_failed", 200)
            .await
            .unwrap()
            .len(),
        10,
        "被拒的尝试不落审计行"
    );

    let out = log.take();
    let refused_of = |line: &str| {
        line.split_whitespace()
            .find_map(|field| field.strip_prefix("refused="))
            .and_then(|n| n.parse().ok())
    };
    let warned: Vec<u64> = out
        .lines()
        .filter(|line| line.contains("拒绝了一次登录"))
        .filter_map(refused_of)
        .collect();
    assert_eq!(warned, [1, 10, 100], "第 1、10、100 次各告警一行：{out}");
    assert_eq!(
        out.lines().filter(|line| line.contains(" WARN ")).count(),
        3,
        "其余被拒不告警：{out}"
    );
    let debugged: Vec<u64> = out
        .lines()
        .filter(|line| line.contains("这次不验凭证"))
        .filter_map(refused_of)
        .collect();
    let quiet: Vec<u64> = (2..=100).filter(|n| *n != 10 && *n != 100).collect();
    assert_eq!(
        debugged, quiet,
        "其余 97 次各一行 debug、各带自己的累计数：{out}"
    );
    let first = out
        .lines()
        .find(|line| line.contains("拒绝了一次登录"))
        .unwrap();
    assert!(
        first.contains("account=alice ip=Some(10.0.0.1)")
            && first.contains("account_threshold=true")
            && first.contains("ip_threshold=false")
            && first.contains("retry_after_secs=")
            && first.ends_with("refused=1"),
        "告警行带账号、地址、在拦的维度、等待秒数与累计数：{first}"
    );
}
