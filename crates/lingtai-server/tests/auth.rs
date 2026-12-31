//! M8-T1 鉴权中间件 + UI login 流集成测试（oneshot 驱动真实 router，
//! 与 tests/serve.rs 同一断言口径；tempdir 作 data_dir）。
//!
//! 计划矩阵：鉴权关 = 现状全通（零旁路开销，/login = 说明页）；
//! 开 = ①无凭证 /api/* 与 /mcp 401、UI GET 302→/login、UI POST 401
//! ②Bearer / X-Lingtai-Token / cookie 三通道各自通过
//! ③?token= 换 cookie 流（Set-Cookie 属性断言 + 回跳）
//! ④错 token 401/302 不换 cookie ⑤恒时比较（等长错串/不等长错串均拒）。

mod common;

use common::DataDir;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{
    AppState, build_router, build_router_with_auth, build_router_with_identities,
};
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use tower::ServiceExt;

/// 测试期望 token（15 字符——⑤等长错串只改末位）。
const TOKEN: &str = "sekret-token-m8";
/// 与 TOKEN 等长的错串（恒时比较：等长不短路、不放过）。
const WRONG_SAME_LEN: &str = "sekret-token-m9";
/// 不等长错串（长度差折叠进比较累加器，同样拒绝）。
const WRONG_SHORT: &str = "sekret";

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

async fn body_string(body: Body) -> String {
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 鉴权开 + 预置一条 active 记忆（详情页/表单路径用），返回 (router, id)。
async fn authed_app_with_memory(dir: &Path) -> (axum::Router, String) {
    let state = test_state(dir);
    let m = state
        .lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("m8 鉴权测试".into()),
            body: "m8 auth middleware test body".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    (build_router_with_auth(state, Some(TOKEN.to_string())), m.id)
}

// ---- 鉴权关：现状逐行为零漂移（/login = 说明页，见 auth::login_disabled_page） ----

#[tokio::test]
async fn auth_off_state_current_behavior_untouched() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 全端点无凭证直通（现状=鉴权关，中间件未挂）；首页 2026-12-01 起
    // 302 到静态前端 /app/search（十入口铺开，ui.rs 首页重定向）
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
    // /login 关态 = 说明页（200）：该形态没有登录入口，页面说明「直接使用即可」——
    // 不让 404 让人以为部署坏了；文案双语随仓库惯例
    let resp = req(&app, "GET", "/login", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp.into_body()).await;
    assert!(
        body.contains("本部署未启用登录鉴权"),
        "说明页应有 zh 文案：{body}"
    );
    assert!(
        body.contains("Login is not enabled on this deployment"),
        "说明页应有 en 文案：{body}"
    );
    // POST 无凭证不再是 401（空 body 4xx 属既有提取器行为，但绝非鉴权拒绝）
    let resp = req(
        &app,
        "POST",
        "/api/memories",
        &[("content-type", "application/json")],
        "",
    )
    .await;
    assert!(
        resp.status().is_client_error() && resp.status() != StatusCode::UNAUTHORIZED,
        "关态 POST 不受鉴权影响，实际 {}",
        resp.status()
    );
}

// ---- ① 开态无凭证：401 / 302 矩阵 ----

#[tokio::test]
async fn auth_on_unauthenticated_rejected() {
    let dir = DataDir::new();
    let app = build_router_with_auth(test_state(dir.path()), Some(TOKEN.to_string()));

    // /api/*：GET 与 POST 一律 401，带 WWW-Authenticate: Bearer
    for method in ["GET", "POST"] {
        let resp = req(&app, method, "/api/index", &[], "").await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{method} /api/*");
        assert_eq!(
            resp.headers()
                .get(header::WWW_AUTHENTICATE)
                .and_then(|v| v.to_str().ok()),
            Some("Bearer"),
            "{method} /api/* 401 应带 WWW-Authenticate"
        );
    }

    // /mcp 401（协议形状的 initialize POST 在中间件层即被拒）
    let resp = req(
        &app,
        "POST",
        "/mcp",
        &[
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
        ],
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // UI GET 无凭证 → 302 /login，且引导响应不下发 cookie（Rust 版页面
    // 已全数退役，样本取入口重定向；/app/* 静态面公开放行不参与本断言）
    for uri in ["/", "/no-such-page"] {
        let resp = req(&app, "GET", uri, &[], "").await;
        assert_eq!(resp.status(), StatusCode::FOUND, "{uri}");
        assert_eq!(
            resp.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/login"),
            "{uri} 应 302 到 /login"
        );
        assert!(
            resp.headers().get(header::SET_COOKIE).is_none(),
            "{uri} 引导 302 不得下发 cookie"
        );
    }

    // POST 无凭证 → 401（REST 面——/ui/* 表单面已随旧页面退役）
    assert_eq!(
        req(
            &app,
            "POST",
            "/api/memories",
            &[("content-type", "application/json")],
            r#"{"body":"x","type":"episodic"}"#
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );

    // /login 公开（零数据）：303 分流到静态登录页的 token 提示模式，
    // 落点静态壳公开可达（提示内容由静态页经 i18n 承载）
    let resp = req(&app, "GET", "/login", &[], "").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/app/login?notice=token")
    );
    let resp = req(&app, "GET", "/app/login?notice=token", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp.into_body()).await;
    assert!(
        body.contains("id=\"notice\""),
        "登录壳页应带提示容器：{body}"
    );
}

// ---- ② 三通道各自通过（R-M8-2：并列无短路） ----

#[tokio::test]
async fn auth_on_three_channels_pass() {
    let dir = DataDir::new();
    let (app, id) = authed_app_with_memory(dir.path()).await;

    // Bearer（scheme 大小写不敏感）；通过后既有 /api 响应头不丢（层序：auth 外层）
    let resp = req(
        &app,
        "GET",
        "/api/index",
        &[("authorization", &format!("Bearer {TOKEN}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-lingtai-storage")
            .and_then(|v| v.to_str().ok()),
        Some("sqlite"),
        "鉴权通过后 x-lingtai-storage 头应照常在位"
    );
    assert_eq!(
        req(
            &app,
            "GET",
            "/api/index",
            &[("authorization", &format!("bearer {TOKEN}"))],
            ""
        )
        .await
        .status(),
        StatusCode::OK,
        "Bearer scheme 大小写不敏感"
    );

    // X-Lingtai-Token
    assert_eq!(
        req(&app, "GET", "/api/index", &[("x-lingtai-token", TOKEN)], "")
            .await
            .status(),
        StatusCode::OK
    );

    // cookie（UI 通道）：独立/混在其他 cookie 中都命中（首页 302 =
    // 已过鉴权门、落静态前端入口重定向）
    assert_eq!(
        req(
            &app,
            "GET",
            "/",
            &[("cookie", &format!("lingtai_auth={TOKEN}"))],
            ""
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );
    assert_eq!(
        req(
            &app,
            "GET",
            "/",
            &[("cookie", &format!("a=1; lingtai_auth={TOKEN}; b=2"))],
            ""
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    // /mcp 经 Bearer 过中间件：initialize 200 + 会话 id（协议面不因鉴权受损）
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    let resp = req(
        &app,
        "POST",
        "/mcp",
        &[
            ("authorization", &format!("Bearer {TOKEN}")),
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
        ],
        init,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers().get("mcp-session-id").is_some(),
        "带 Bearer 的 MCP initialize 应正常建会话"
    );

    // POST 带 cookie → 不再 401（REST 面等价锁——/ui/* 表单面已退役）
    let resp = req(
        &app,
        "PATCH",
        &format!("/api/memories/{id}"),
        &[
            ("cookie", &format!("lingtai_auth={TOKEN}")),
            ("content-type", "application/json"),
        ],
        r#"{"status":"conflict"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "cookie 通道 POST 应通过");
}

// ---- ③ `?code=` 一次性登录码换 cookie 流（Set-Cookie 属性 + 回跳；#20——
// 旧 `?token=` 本体换发退役，负向断言同锁） ----

#[tokio::test]
async fn auth_on_login_code_exchange() {
    let dir = DataDir::new();
    let state = test_state(dir.path());
    let m = state
        .lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("m8 鉴权测试".into()),
            body: "m8 auth middleware test body".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    let id = m.id;
    // db_backed 形态（码表在 store——single_super 纯静态形态无 DB 源不换发）
    let lt = state.lt.clone();
    let app = build_router_with_identities(
        state,
        Some(AuthIdentities::db_backed(
            Some(TOKEN.to_string()),
            lt.clone(),
        )),
    );
    // 签发一枚码（store 直落、模拟 serve 签发端点的两步——码行 + 同值
    // token 行〔用户行先行〕；HTTP 签发面在 tests/users.rs 全链盖）
    let code = "test-login-code-0123456789abcdef";
    let expires = (chrono::Utc::now() + chrono::Duration::hours(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    use sha2::Digest as _;
    let code_hash = {
        let d = sha2::Sha256::digest(code.as_bytes());
        d.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    lt.store
        .create_user("default", "bootstrap-hash-not-a-token", true, None)
        .await
        .unwrap();
    lt.store
        .issue_token("default", &code_hash, "login-code", None)
        .await
        .unwrap();
    lt.store
        .create_login_code(&lingtai_store::backend::NewLoginCode {
            code: code.to_string(),
            user: "default".to_string(),
            cookie_value: code.to_string(),
            path_prefix: "/app".to_string(),
            expires_at: expires,
        })
        .await
        .unwrap();

    // 详情页带有效 ?code= → 302 回原路径（code 剥离）+ Set-Cookie 全属性
    //（Path = 码行限定 /app）
    let detail = format!("/app/memories/detail?id={id}");
    let resp = req(&app, "GET", &format!("{detail}&code={code}"), &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some(detail.as_str()),
        "回跳应剥离 code 参数"
    );
    assert_eq!(
        resp.headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok()),
        Some(format!("lingtai_auth={code}; HttpOnly; SameSite=Lax; Path=/app").as_str()),
        "Set-Cookie 值 = 码、Path = 码行限定"
    );

    // 换得的 cookie 能过鉴权（首页 303 = 过门后落静态前端入口）
    assert_eq!(
        req(
            &app,
            "GET",
            "/",
            &[("cookie", &format!("lingtai_auth={code}"))],
            ""
        )
        .await
        .status(),
        StatusCode::SEE_OTHER
    );

    // 一次性：重放不再换发
    let resp = req(&app, "GET", &format!("/?code={code}&x=1"), &[], "").await;
    assert!(
        resp.headers().get(header::SET_COOKIE).is_none(),
        "已用码重放不再 Set-Cookie"
    );

    // 旧 `?token=` 换发退役：带 token 本体的 URL 不再换发（无 Set-Cookie）
    let resp = req(&app, "GET", &format!("/?token={TOKEN}"), &[], "").await;
    assert!(
        resp.headers().get(header::SET_COOKIE).is_none(),
        "?token= 退役（#20）——URL 里永续凭证的换发流即收紧对象"
    );

    // POST 不走 `?code=` 换 cookie（JSON body 不会被 302 重放）→ 401
    assert_eq!(
        req(
            &app,
            "POST",
            &format!("/api/memories/{id}/rollback/1?code={code}"),
            &[("content-type", "application/x-www-form-urlencoded")],
            ""
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}

// ---- SEC-3（M54 Task 3）：cookie_secure 开 → 换发流 cookie 追加 Secure ----

/// `?code=` 换 cookie 流在 cookie_secure 开启时 Set-Cookie 尾追
/// `; Secure`（缺省关闭面由上方 `auth_on_login_code_exchange` 的逐字节
/// 断言锁——无 Secure 即零漂移）。
#[tokio::test]
async fn auth_on_login_code_exchange_secure_cookie_when_configured() {
    let dir = DataDir::new();
    let state = test_state(dir.path());
    let lt = state.lt.clone();
    let app = build_router_with_identities(
        state,
        Some(
            AuthIdentities::db_backed(Some(TOKEN.to_string()), lt.clone()).with_cookie_secure(true),
        ),
    );
    let code = "test-login-code-secure-0123456789";
    let expires = (chrono::Utc::now() + chrono::Duration::hours(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    use sha2::Digest as _;
    let code_hash = {
        let d = sha2::Sha256::digest(code.as_bytes());
        d.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    lt.store
        .create_user("default", "bootstrap-hash-not-a-token", true, None)
        .await
        .unwrap();
    lt.store
        .issue_token("default", &code_hash, "login-code", None)
        .await
        .unwrap();
    lt.store
        .create_login_code(&lingtai_store::backend::NewLoginCode {
            code: code.to_string(),
            user: "default".to_string(),
            cookie_value: code.to_string(),
            path_prefix: "/".to_string(),
            expires_at: expires,
        })
        .await
        .unwrap();

    let resp = req(&app, "GET", &format!("/?code={code}"), &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND, "有效码换 cookie 302");
    assert_eq!(
        resp.headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok()),
        Some(format!("lingtai_auth={code}; HttpOnly; SameSite=Lax; Path=/; Secure").as_str()),
        "cookie_secure 开 → Set-Cookie 尾追 ; Secure"
    );
}

// ---- ④⑤ 错 token：等长/不等长都拒，不换 cookie ----

#[tokio::test]
async fn auth_on_wrong_token_rejected() {
    let dir = DataDir::new();
    let (app, _id) = authed_app_with_memory(dir.path()).await;

    // ⑤ 等长错串（恒时比较不放过）与不等长错串：三通道各自 401
    for wrong in [WRONG_SAME_LEN, WRONG_SHORT, &format!("{TOKEN}x")] {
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
            "Bearer 错串 {wrong:?} 应 401"
        );
        assert_eq!(
            req(&app, "GET", "/api/index", &[("x-lingtai-token", wrong)], "")
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
            "X-Lingtai-Token 错串 {wrong:?} 应 401"
        );
    }

    // cookie 错：UI GET → 302 /login 且不下发 cookie（不换 cookie）
    let resp = req(
        &app,
        "GET",
        "/",
        &[("cookie", &format!("lingtai_auth={WRONG_SAME_LEN}"))],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/login")
    );
    assert!(
        resp.headers().get(header::SET_COOKIE).is_none(),
        "错 cookie 不得下发新 cookie"
    );

    // ?token= 错 → 同未认证（UI GET 302 /login，不换 cookie）
    let resp = req(&app, "GET", &format!("/?token={WRONG_SAME_LEN}"), &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/login")
    );
    assert!(resp.headers().get(header::SET_COOKIE).is_none());

    // POST Bearer 错 → 401
    assert_eq!(
        req(
            &app,
            "POST",
            "/api/memories",
            &[
                ("authorization", &format!("Bearer {WRONG_SHORT}")),
                ("content-type", "application/json"),
            ],
            r#"{"type":"feedback","body":"x"}"#
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}

// ---- 空配置 token：中间件兜底永不匹配（run() 侧启动已对空串报错） ----

#[tokio::test]
async fn auth_on_empty_configured_token_denies_all() {
    let dir = DataDir::new();
    let app = build_router_with_auth(test_state(dir.path()), Some(String::new()));

    assert_eq!(
        req(&app, "GET", "/api/index", &[], "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    // 空 Bearer（"Bearer "）也不得匹配空期望（否则"配了空串"变成全放行）
    assert_eq!(
        req(
            &app,
            "GET",
            "/api/index",
            &[("authorization", "Bearer ")],
            ""
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
}
