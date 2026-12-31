//! M9-T1 多用户 token 身份集成测试（oneshot 驱动真实 router，与 M8
//! tests/auth.rs 同一断言口径；tempdir 作 data_dir）。
//!
//! 分工：M8 用例（单 token 三通道/login 流/错 token 401/空 token 兜底/
//! 关态零漂移）零改动由 tests/auth.rs 锁定；本文件只锁多用户增量面：
//! 多 token 各自通过、坏 token 401 保持、?token= 换 cookie 按呈递的那枚
//! token 下发、无身份表 = 关态现状直通。
//! M15 夹具迁移：多用户身份不再走 `AuthIdentities::multi` 静态表
//! （已随 `[auth]` 配置段退役），一律 `db_backed` 生产形态 + bootstrap
//! 超管经 `POST /api/users` 建号取 token（tests/users.rs 同款 helper）。
//! AuthContext{user,is_super} 注入与 403 语义在 src/auth.rs 单测（探针
//! handler 直接断言 extensions——集成层不可见）。

mod common;

use common::{DataDir, create_user_via_api};

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{AppState, build_router_with_identities};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-m9-bootstrap";

fn test_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(
        lt.clone(),
        "personal:hjx",
        "default",
        None,
    ));
    AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

/// 三用户 token 组（服务端生成，一次性取回）。
struct Ids {
    alice: String,
    bob: String,
    root: String,
}

/// DB 建号起多用户 router（M15 夹具迁移）：bootstrap 超管 + alice/bob
/// （普通）/ root（is_admin）经 `POST /api/users` 建号——生产同链路。
async fn multi_app(dir: &Path) -> (axum::Router, Ids) {
    let state = test_state(dir);
    let lt = Arc::clone(&state.lt);
    let app = build_router_with_identities(
        state,
        Some(AuthIdentities::db_backed(Some(BOOTSTRAP.into()), lt)),
    );
    let ids = Ids {
        alice: create_user_via_api(&app, BOOTSTRAP, "alice", false).await,
        bob: create_user_via_api(&app, BOOTSTRAP, "bob", false).await,
        root: create_user_via_api(&app, BOOTSTRAP, "root", true).await,
    };
    (app, ids)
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
    let (app, ids) = multi_app(dir.path()).await;

    // 每枚 token 三通道各自通过（身份解析不挑通道）
    for tok in [&ids.alice, &ids.bob, &ids.root] {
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
            StatusCode::SEE_OTHER,
            "cookie {tok} 应通过（首页 303 = 过门落静态前端入口）"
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

    // /login 公开（多用户模式同样零数据公开）：303 分流到静态登录页
    assert_eq!(
        req(&app, "GET", "/login", &[], "").await.status(),
        StatusCode::SEE_OTHER
    );
}

// ---- ?token= 换 cookie：按命中的那枚 token 下发（身份随 cookie 走） ----

#[tokio::test]
async fn multi_token_query_exchange_sets_matched_token_cookie() {
    let dir = DataDir::new();
    let (app, ids) = multi_app(dir.path()).await;

    // bob 的 token 换 cookie → Set-Cookie 值 = bob 的那枚 token
    let resp = req(&app, "GET", &format!("/?token={}", ids.bob), &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok()),
        Some(format!("lingtai_auth={}; HttpOnly; SameSite=Lax; Path=/", ids.bob).as_str()),
        "Set-Cookie 应下发呈递的那枚 token + HttpOnly/SameSite=Lax/Path=/"
    );

    // 换得的 cookie 能过鉴权
    assert_eq!(
        req(
            &app,
            "GET",
            "/",
            &[("cookie", &format!("lingtai_auth={}", ids.bob))],
            ""
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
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

// ---- 关态：无任何 token 配置 = 现状直通（/login = 说明页） ----

#[tokio::test]
async fn no_identities_is_auth_off_current_behavior() {
    let dir = DataDir::new();
    let app = build_router_with_identities(test_state(dir.path()), None);

    assert_eq!(
        req(&app, "GET", "/", &[], "").await.status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        req(&app, "GET", "/api/index?max_lines=1", &[], "")
            .await
            .status(),
        StatusCode::OK
    );
    // /login 关态 = 说明页（200，与 build_router 同一形态）：该形态没有登录入口，
    // 页面说明「直接使用即可」，不是 404
    let resp = req(&app, "GET", "/login", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&bytes).into_owned();
    assert!(
        body.contains("本部署未启用登录鉴权"),
        "说明页应有 zh 文案：{body}"
    );
}

// ---- 身份表构造校验 ----
// 旧 `multi_constructor_rejects_invalid_entries`（空 token/坏字符集/空
// username 的静态表构造拒绝）随 `AuthIdentities::multi` 退役删除——该
// 构造的唯一生产消费方 `[auth]` 配置段已移除（R-M15-3）；等价校验面
// 存续于：bootstrap token 字符集/空串启动报错（src/lib.rs
// effective_auth_token_* 单测）与建号入参 username 白名单/保留名
// （tests/users.rs users_create_validation_and_missing_user_404）。
