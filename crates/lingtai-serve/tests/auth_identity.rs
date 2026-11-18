//! M9-T1 多用户 token 身份集成测试（oneshot 驱动真实 router，与 M8
//! tests/auth.rs 同一断言口径；tempdir 作 data_dir）。
//!
//! 分工：M8 用例（单 token 三通道/login 流/错 token 401/空 token 兜底/
//! 关态零漂移）零改动由 tests/auth.rs 锁定；本文件只锁多用户增量面：
//! 多 token 各自通过、坏 token 401 保持、?token= 换 cookie 按命中的那枚
//! token 下发、身份表构造校验、无身份表 = 关态现状直通。
//! AuthContext{user,is_super} 注入与 403 语义在 src/auth.rs 单测（探针
//! handler 直接断言 extensions——集成层不可见）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_core::Lingtai;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::auth::AuthIdentities;
use lingtai_serve::{AppState, build_router_with_identities};
use tower::ServiceExt;

/// 三用户：alice/bob 普通用户，root 在 admins（超管标记）。
const TOK_ALICE: &str = "tok-m9-alice";
const TOK_BOB: &str = "tok-m9-bob";
const TOK_ROOT: &str = "tok-m9-root";

/// 测试数据目录守卫（同 tests/auth.rs：tantivy 收尾线程异步，小步重试清理）。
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

fn test_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
    });
    AppState {
        lt,
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
        },
    }
}

/// 三用户身份表：alice/bob 普通，root 超管（admins 列表）。
fn multi_ids() -> AuthIdentities {
    AuthIdentities::multi(
        HashMap::from([
            (TOK_ALICE.to_string(), "alice".to_string()),
            (TOK_BOB.to_string(), "bob".to_string()),
            (TOK_ROOT.to_string(), "root".to_string()),
        ]),
        vec!["root".to_string()],
    )
    .unwrap()
}

/// 任意 method + 头 + body 的请求。
async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

// ---- 多 token 各自解析：三通道逐 token 通过；坏 token 401 保持 ----

#[tokio::test]
async fn multi_token_each_identity_passes_three_channels() {
    let dir = DataDir::new();
    let app = build_router_with_identities(test_state(dir.path()), Some(multi_ids()));

    // 每枚 token 三通道各自通过（身份解析不挑通道）
    for tok in [TOK_ALICE, TOK_BOB, TOK_ROOT] {
        assert_eq!(
            req(
                &app,
                "GET",
                "/api/index",
                &[("authorization", &format!("Bearer {tok}"))],
                ""
            )
            .await
            .status(),
            StatusCode::OK,
            "Bearer {tok} 应通过"
        );
        assert_eq!(
            req(&app, "GET", "/api/index", &[("x-lingtai-token", tok)], "")
                .await
                .status(),
            StatusCode::OK,
            "X-Lingtai-Token {tok} 应通过"
        );
        assert_eq!(
            req(
                &app,
                "GET",
                "/",
                &[("cookie", &format!("lingtai_auth={tok}"))],
                ""
            )
            .await
            .status(),
            StatusCode::OK,
            "cookie {tok} 应通过"
        );
    }

    // 坏 token：等长改末位 / 前缀截断 / 未知第四枚 → 401（M8 语义保持）
    for wrong in ["tok-m9-alif", "tok-m9", "tok-m9-carol"] {
        assert_eq!(
            req(
                &app,
                "GET",
                "/api/index",
                &[("authorization", &format!("Bearer {wrong}"))],
                ""
            )
            .await
            .status(),
            StatusCode::UNAUTHORIZED,
            "错串 {wrong:?} 不在身份表，应 401"
        );
    }

    // 无凭证面与 M8 相同：/api 401、UI GET 302 /login、无凭证 POST 401
    assert_eq!(
        req(&app, "GET", "/api/index", &[], "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    let resp = req(&app, "GET", "/", &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/login")
    );
    assert_eq!(
        req(
            &app,
            "POST",
            "/api/memories",
            &[("content-type", "application/json")],
            r#"{"type":"feedback","body":"x"}"#
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    // /login 提示页公开（多用户模式同样零数据公开）
    assert_eq!(
        req(&app, "GET", "/login", &[], "").await.status(),
        StatusCode::OK
    );
}

// ---- ?token= 换 cookie：按命中的那枚 token 下发（身份随 cookie 走） ----

#[tokio::test]
async fn multi_token_query_exchange_sets_matched_token_cookie() {
    let dir = DataDir::new();
    let app = build_router_with_identities(test_state(dir.path()), Some(multi_ids()));

    // bob 的 token 换 cookie → Set-Cookie 值 = bob 的那枚 token
    let resp = req(&app, "GET", &format!("/?token={TOK_BOB}"), &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok()),
        Some(format!("lingtai_auth={TOK_BOB}; HttpOnly; SameSite=Lax; Path=/").as_str()),
        "Set-Cookie 应下发命中的那枚 token + HttpOnly/SameSite=Lax/Path=/"
    );

    // 换得的 cookie 能过鉴权
    assert_eq!(
        req(
            &app,
            "GET",
            "/",
            &[("cookie", &format!("lingtai_auth={TOK_BOB}"))],
            ""
        )
        .await
        .status(),
        StatusCode::OK
    );

    // 错 token 换 cookie：302 /login 且不下发（与 M8 同）
    let resp = req(&app, "GET", "/?token=tok-m9-alif", &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/login")
    );
    assert!(
        resp.headers().get(header::SET_COOKIE).is_none(),
        "错 token 不得下发 cookie"
    );
}

// ---- 关态：无任何 token 配置 = 现状直通（/login 不存在） ----

#[tokio::test]
async fn no_identities_is_auth_off_current_behavior() {
    let dir = DataDir::new();
    let app = build_router_with_identities(test_state(dir.path()), None);

    assert_eq!(
        req(&app, "GET", "/", &[], "").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        req(&app, "GET", "/api/index?max_lines=1", &[], "")
            .await
            .status(),
        StatusCode::OK
    );
    // /login 路由关态不存在（与 build_router 同一现状）
    assert_eq!(
        req(&app, "GET", "/login", &[], "").await.status(),
        StatusCode::NOT_FOUND
    );
}

// ---- 身份表构造校验（配置错误不得静默——[auth] tokens 键即凭证） ----

#[test]
fn multi_constructor_rejects_invalid_entries() {
    // 空 token 键（永不匹配任何呈递——静默死凭证属配置错误）
    let err = AuthIdentities::multi(HashMap::from([(String::new(), "alice".into())]), vec![])
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("[auth]"), "{msg}");
    assert!(msg.contains("空串"), "{msg}");

    // 坏字符集（分号——cookie 值截断致登录静默失败，沿 M8 白名单）
    let err = AuthIdentities::multi(
        HashMap::from([("tok;bad".to_string(), "alice".into())]),
        vec![],
    )
    .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("非法字符"), "{msg}");
    assert!(
        msg.contains("openssl rand -hex 32"),
        "文案指引自助修复：{msg}"
    );

    // 空 username（token 映射到无名用户，无意义）
    let err = AuthIdentities::multi(
        HashMap::from([("tok-ok".to_string(), String::new())]),
        vec![],
    )
    .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("username"), "{msg}");
}
