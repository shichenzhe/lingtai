//! M50 Task 9 LDAP 真库用例（openldap 容器矩阵，env-gated）：
//! `LINGTAI_TEST_LDAP_URL`（缺省 `ldap://127.0.0.1:1389`，
//! `scripts/test-all.sh` export 段）指向 environments/ldap/ 的
//! osixia/openldap 容器——**未设/空白 → eprintln skip-warn + return**
//! （静默降级沿 PG/Neo4J 先例，测试数不变；全绿 ≠ LDAP 真跑了）。
//! 账号契约见 environments/ldap/bootstrap.ldif：alice/bob（终端用户）+
//! lingtai-svc（服务账号）。
//!
//! 覆盖面（brief ①②③ + REST 两臂）：
//! - 直绑形态：alice 成功 / 错密码与不存在用户 → InvalidCredentials；
//! - 搜索形态：服务账号 bind + 唯一命中 bob 成功 / 错密码与零命中 →
//!   InvalidCredentials / 服务凭证错 → Unreachable（部署配置问题不
//!   映射凭证错）；
//! - 死端口 → Unreachable（verifier 层枚举映射）；
//! - REST `POST /api/auth/login`（生产 `Ldap3Verifier` 经
//!   `ldap_verifier_test_app` 注入，Mock 的同位替换）：错密码 401 /
//!   成功 200 + JIT 建号 + 换发 token 可用 / 死端口 503（密码三不进）。
//!
//! 与 tests/ldap_login.rs 的分工：那边是 MockVerifier 锁管道编排与
//! 零漂移面（未配置 404 / 审计形状 / UI），这边只补「真 LDAP 服务器
//! 行为」——两形态 bind/search 语义、结果码映射与错误分层。

mod common;

use common::ldap_verifier_test_app;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_serve::LdapCfg;
use lingtai_serve::ldap::{Ldap3Verifier, LdapError, LdapVerifier};
use tower::ServiceExt;

/// env 门（M50 Task 9）：`LINGTAI_TEST_LDAP_URL` 未设**或空白**视同未设
/// （`LINGTAI_TEST_LDAP_URL= cargo test` 的空串注入必须同样静默降级，
/// 测试数不变——比 PG 用例多一层空白过滤的原因：test-all.sh 的 `:=`
/// 缺省对空串也落缺省值，两侧口径须一致）。
fn gated_url() -> Option<String> {
    std::env::var("LINGTAI_TEST_LDAP_URL")
        .ok()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
}

/// 直绑形态配置（矩阵账号 alice/bob 的 DN 模板）。
fn direct_cfg(url: &str) -> LdapCfg {
    LdapCfg {
        url: url.into(),
        dn_template: Some("uid={login},ou=people,dc=lingtai,dc=test".into()),
        ..LdapCfg::default()
    }
}

/// 搜索形态配置（服务账号 + people 基 + uid 过滤）。
fn search_cfg(url: &str) -> LdapCfg {
    LdapCfg {
        url: url.into(),
        service_dn: Some("cn=lingtai-svc,ou=svc,dc=lingtai,dc=test".into()),
        service_password: Some("svcpass".into()),
        user_base: Some("ou=people,dc=lingtai,dc=test".into()),
        user_filter: Some("(uid={login})".into()),
        ..LdapCfg::default()
    }
}

/// 测试数据目录守卫（同 tests/ldap_login.rs：tantivy 收尾线程异步，
/// 小步重试清理）。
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

/// ① 直绑形态：alice 成功；错密码与不存在用户 → InvalidCredentials
/// （真 OpenLDAP 对不存在 DN 的 bind 同样回 49——不泄露账号存在性，
/// 映射面与存在用户错密码同罪）。
#[tokio::test]
async fn direct_bind_form_against_real_server() {
    let Some(url) = gated_url() else {
        eprintln!("skip-warn: LINGTAI_TEST_LDAP_URL 未设置，LDAP 真库用例跳过（直绑形态）");
        return;
    };
    let v = Ldap3Verifier::new(&direct_cfg(&url)).expect("直绑形态合法");
    assert!(
        v.verify("alice", "alicepass").await.is_ok(),
        "alice/alicepass 直绑应成功"
    );
    assert_eq!(
        v.verify("alice", "wrong-pass-here").await.unwrap_err(),
        LdapError::InvalidCredentials,
        "错密码 → InvalidCredentials"
    );
    assert_eq!(
        v.verify("no-such-user", "alicepass").await.unwrap_err(),
        LdapError::InvalidCredentials,
        "不存在用户 → 同罪 49（不泄露存在性）"
    );
}

/// ② 搜索形态：服务账号 bind + (uid=bob) 唯一命中后 bind 成功；错密码
/// 与零命中（账号不在 user_base 下）→ InvalidCredentials；**服务凭证错 →
/// Unreachable**（部署配置问题，用户不为其买单——映射裁定在此对真库锁定）。
#[tokio::test]
async fn search_form_against_real_server() {
    let Some(url) = gated_url() else {
        eprintln!("skip-warn: LINGTAI_TEST_LDAP_URL 未设置，LDAP 真库用例跳过（搜索形态）");
        return;
    };
    let v = Ldap3Verifier::new(&search_cfg(&url)).expect("搜索形态合法");
    assert!(
        v.verify("bob", "bobpass").await.is_ok(),
        "服务账号搜索定位 bob 后 bind 应成功"
    );
    assert_eq!(
        v.verify("bob", "wrong-pass-here").await.unwrap_err(),
        LdapError::InvalidCredentials,
        "定位成功但 bind 错密码 → InvalidCredentials"
    );
    assert_eq!(
        v.verify("lingtai-svc", "svcpass").await.unwrap_err(),
        LdapError::InvalidCredentials,
        "零命中（服务账号不在 ou=people 下）→ InvalidCredentials（不猜账号）"
    );
    // 服务凭证错：bind 阶段即拒（非用户凭证问题）
    let bad_svc = LdapCfg {
        service_password: Some("wrong-svc-pass".into()),
        ..search_cfg(&url)
    };
    let v_bad = Ldap3Verifier::new(&bad_svc).expect("搜索形态合法");
    assert!(
        matches!(
            v_bad.verify("bob", "bobpass").await.unwrap_err(),
            LdapError::Unreachable(_)
        ),
        "服务凭证错 → Unreachable（部署配置问题，不映射凭证错）"
    );
}

/// ③ 死端口 → Unreachable（连接层错误映射；本用例不需要容器，但与其他
/// 真库用例同门控——文件级口径一致，降级验证才有单一开关）。
#[tokio::test]
async fn dead_port_maps_to_unreachable() {
    let Some(_url) = gated_url() else {
        eprintln!("skip-warn: LINGTAI_TEST_LDAP_URL 未设置，LDAP 真库用例跳过（死端口映射）");
        return;
    };
    let v = Ldap3Verifier::new(&LdapCfg {
        // 127.0.0.1:1 保留端口，本机必连接拒绝（无监听）；timeout 收紧
        // 让失败路径更快（连接拒绝本就即刻失败，防环境异常时挂满 5s）
        timeout_secs: 3,
        ..direct_cfg("ldap://127.0.0.1:1")
    })
    .expect("直绑形态合法");
    let err = v.verify("alice", "pw-not-important").await.unwrap_err();
    assert!(
        matches!(err, LdapError::Unreachable(_)),
        "连接拒绝应映射 Unreachable：{err:?}"
    );
}

/// REST 两臂（brief Step 1 的 401/503）：生产 `Ldap3Verifier` 注入生产
/// router——错密码 401 / alice 成功 200 + JIT 建号 + 换发 token 认证可用 /
/// 死端口 503（通用文案，密码不外泄）。
#[tokio::test]
async fn rest_login_maps_real_outcomes_401_503_and_token_usable() {
    let Some(url) = gated_url() else {
        eprintln!("skip-warn: LINGTAI_TEST_LDAP_URL 未设置，LDAP 真库用例跳过（REST 401/503）");
        return;
    };
    // 直绑形态真验证器（Mock 的同位替换——装配面一字不差）
    let dir = DataDir::new();
    let (app, _lt) = ldap_verifier_test_app(
        dir.path(),
        "tok-ldap-real-bootstrap",
        direct_cfg(&url),
        Arc::new(Ldap3Verifier::new(&direct_cfg(&url)).expect("直绑形态合法")),
    );

    // 错密码 → 401
    let resp = login_post(&app, r#"{"username":"alice","password":"wrong-pass-here"}"#).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "错密码 401");

    // 成功 → 200 + created=true（JIT 建号）+ token 经 Bearer 认证可用
    let resp = login_post(&app, r#"{"username":"alice","password":"alicepass"}"#).await;
    assert_eq!(resp.status(), StatusCode::OK, "alice/alicepass 应 200");
    let body = json_of(resp).await;
    assert_eq!(body["username"], "alice");
    assert_eq!(body["created"], true, "首登 JIT 建号");
    let token = body["token"].as_str().expect("token").to_string();
    let resp = req(
        &app,
        "GET",
        "/api/index",
        &[("authorization".to_string(), format!("Bearer {token}"))],
        "",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "换发 token 应过既有 token 认证面"
    );

    // 死端口 → 503（通用文案；密码不进错误体）
    let dead = direct_cfg("ldap://127.0.0.1:1");
    let dead_dir = DataDir::new();
    let (dead_app, _lt2) = ldap_verifier_test_app(
        dead_dir.path(),
        "tok-ldap-real-bootstrap",
        dead.clone(),
        Arc::new(Ldap3Verifier::new(&dead).expect("直绑形态合法")),
    );
    let resp = login_post(&dead_app, r#"{"username":"alice","password":"alicepass"}"#).await;
    assert_eq!(
        resp.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "上游不可达 503"
    );
    let text = body_string(resp).await;
    assert!(
        !text.contains("alicepass"),
        "503 错误体不得含密码（密码三不进）：{text}"
    );
}

/// POST /api/auth/login（JSON body；headers 同 ldap_login.rs 局部助手）。
async fn login_post(app: &axum::Router, body: &str) -> axum::http::Response<Body> {
    req(
        app,
        "POST",
        "/api/auth/login",
        &[("content-type".to_string(), "application/json".to_string())],
        body,
    )
    .await
}

/// 任意 method + 头 + body 的 oneshot 请求（tests/ldap_login.rs 同款）。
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

/// 响应体解析为 JSON（成功路径断言面）。
async fn json_of(resp: axum::http::Response<Body>) -> serde_json::Value {
    serde_json::from_str(&body_string(resp).await).expect("login 响应应为 JSON")
}

/// 响应体原样字符串。
async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}
