//! 范围显示名与用户姓名（oneshot 驱动真实 router；身份源 = bootstrap
//! 超管——common::authed_test_app 生产形态）。
//!
//! 范围在界面上的友好显示（「个人：<姓名>」「<团队名>」）靠两处服务端
//! 数据：`GET /api/scope-facets` 随清单带回可见范围的显示名（`meta`），
//! 以及用户姓名在建号时的校验。本文件锁定：
//! 1. facets 的 `meta` 只覆盖**调用者可见**的范围——`personal:<user>` 取
//!    用户姓名（未设姓名不入 meta，界面回落用户名）、`team:` / `project:`
//!    取档位行显示名；非超管只见自己可见范围的名字；
//! 2. 建号的 display_name：缺键兼容（未设，显示回落用户名）、显式空白
//!    400、超长 400、去首尾空白入库；
//! 3. 用户名唯一性：同名 409 且错误体带机器码 `conflict`（库级主键 +
//!    先查后建双保险）。

mod common;

use common::{DataDir, authed_test_app, create_user};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_store::backend::{StoreBackend, Visibility};
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-scope-display-bootstrap";

async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if !token.is_empty() {
        b = b.header("authorization", format!("Bearer {token}"));
    }
    if !body.is_empty() {
        b = b.header("content-type", "application/json");
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn nm(scope: &str) -> lingtai_types::model::NewMemory {
    lingtai_types::model::NewMemory {
        type_: lingtai_types::model::MemoryType::Semantic,
        scope: scope.into(),
        title: Some("范围显示名锚点".into()),
        body: "范围显示名锚点：每个范围一条可见记忆".into(),
        confidence: 0.9,
        status: lingtai_types::model::MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

// ---- 1：facets 的 meta 只覆盖可见范围 ----

#[tokio::test]
async fn scope_facets_carry_display_names_for_visible_scopes_only() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let store = &*lt.store;

    // 用户：alice 设姓名、bob 未设
    StoreBackend::create_user(store, "alice", "hash-alice", false, None)
        .await
        .unwrap();
    StoreBackend::update_user_profile(store, "alice", Some("张三"), None)
        .await
        .unwrap();
    StoreBackend::create_user(store, "bob", "hash-bob", false, None)
        .await
        .unwrap();
    // 档位行：team:eng / project:demo 有名称，team:ops 无名称
    StoreBackend::upsert_scope_meta(
        store,
        "team:eng",
        Visibility::Internal,
        Some("平台工程"),
        Some("后端团队"),
    )
    .await
    .unwrap();
    StoreBackend::upsert_scope_meta(
        store,
        "project:demo",
        Visibility::Internal,
        Some("演示项目"),
        None,
    )
    .await
    .unwrap();
    StoreBackend::upsert_scope_meta(store, "team:ops", Visibility::Internal, None, None)
        .await
        .unwrap();
    // 记忆：每个范围一条
    for scope in [
        "personal:alice",
        "personal:bob",
        "personal:default",
        "team:eng",
        "team:ops",
        "project:demo",
    ] {
        StoreBackend::add_memory(store, &nm(scope)).await.unwrap();
    }

    // 超管：全可见面——meta 只含有显示名的范围
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/scope-facets", "").await).await;
    assert_eq!(
        v["scopes"],
        serde_json::json!([
            "personal:alice",
            "personal:bob",
            "personal:default",
            "project:demo",
            "team:eng",
            "team:ops"
        ]),
        "scopes 清单形态不变（字典序）"
    );
    assert_eq!(
        v["meta"],
        serde_json::json!({
            "personal:alice": { "name": "张三" },
            "project:demo": { "name": "演示项目" },
            "team:eng": { "name": "平台工程" },
        }),
        "meta 稀疏：未设姓名 / 未设名称的范围不入（界面回落代码段）"
    );

    // 非超管：只见自己可见的范围——personal 他人范围与其姓名不可见，
    // internal 共享范围的名称照带
    let tok = create_user(&app, BOOTSTRAP, "oliver").await;
    let v = json_body(bearer(&app, &tok, "GET", "/api/scope-facets", "").await).await;
    let scopes: Vec<String> = v["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect();
    assert!(
        !scopes
            .iter()
            .any(|s| s.starts_with("personal:alice") || s.starts_with("personal:bob")),
        "他人 personal 范围不可见：{scopes:?}"
    );
    let meta = v["meta"].as_object().expect("meta 对象");
    assert!(
        meta.keys().all(|k| scopes.contains(k)),
        "meta 键 ⊆ 可见范围：{meta:?}"
    );
    assert!(
        !meta.contains_key("personal:alice"),
        "不可见范围的姓名不泄漏：{meta:?}"
    );
    assert_eq!(meta["team:eng"]["name"], "平台工程", "可见共享范围带名称");
}

// ---- 2：建号 display_name 校验 ----

#[tokio::test]
async fn user_create_display_name_rules() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let store = &*lt.store;

    // 缺键兼容：既有调用方（CLI / 脚本）不传姓名照常建号，显示回落用户名
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        r#"{"username":"carol"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "缺键兼容");
    assert!(
        StoreBackend::get_user(store, "carol")
            .await
            .unwrap()
            .unwrap()
            .display_name
            .is_none(),
        "缺键 = 未设姓名"
    );

    // 去首尾空白入库
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        r#"{"username":"dave","display_name":"  王五  "}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(
        StoreBackend::get_user(store, "dave")
            .await
            .unwrap()
            .unwrap()
            .display_name
            .as_deref(),
        Some("王五")
    );

    // 显式空白 400（姓名必填——范围显示靠它）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        r#"{"username":"erin","display_name":"   "}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "显式空白姓名 → 400");
    assert_eq!(json_body(resp).await["code"], "invalid");
    assert!(
        StoreBackend::get_user(store, "erin")
            .await
            .unwrap()
            .is_none(),
        "400 不建号"
    );

    // 超长 400
    let long = "名".repeat(65);
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        &format!(r#"{{"username":"frank","display_name":"{long}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "姓名超长 → 400");
    assert!(
        StoreBackend::get_user(store, "frank")
            .await
            .unwrap()
            .is_none()
    );

    // 建号后审计照落恰三条（两次成功各一条）
    let events = StoreBackend::list_events_by_kind(store, "user.created", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
}

// ---- 3：用户名唯一性 409 带机器码 ----

#[tokio::test]
async fn user_create_duplicate_username_409_with_code() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        r#"{"username":"grace"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        r#"{"username":"grace"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "用户名库级主键唯一");
    let v = json_body(resp).await;
    assert_eq!(v["code"], "conflict", "错误体带机器码供前端本地化");
    assert!(
        v["error"].as_str().is_some_and(|s| s.contains("grace")),
        "人读消息点名冲突用户名：{v}"
    );
}

// ---- /api/me/peers：普通用户的同事姓名表 ----

/// 建号（可选姓名）并取回 token（唯一一次可见）。
async fn create_named(app: &axum::Router, boot: &str, u: &str, name: Option<&str>) -> String {
    let payload = match name {
        Some(n) => format!(r#"{{"username":"{u}","display_name":"{n}"}}"#),
        None => format!(r#"{{"username":"{u}"}}"#),
    };
    let resp = bearer(app, boot, "POST", "/api/users", &payload).await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建号 {u} 应 201");
    json_body(resp).await["token"]
        .as_str()
        .expect("建号响应应含 token")
        .to_string()
}

/// 非超管的可见姓名 = 本人 + 所在团队成员（成员关系对成员本就可见——团队页
/// 就是成员清单，不开全量用户目录）；姓名未登记回 null（界面回落用户名）；
/// 他队成员与陌生用户不在列。无身份 401。
#[tokio::test]
async fn me_peers_lists_teammates_and_self_only() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let dana = create_named(&app, BOOTSTRAP, "dana", Some("达娜")).await;
    let erin = create_named(&app, BOOTSTRAP, "erin", None).await;
    let _frank = create_named(&app, BOOTSTRAP, "frank", Some("弗兰克")).await;

    use lingtai_store::backend::Role;
    for (team, user) in [
        ("team:alpha", "dana"),
        ("team:alpha", "erin"),
        ("team:beta", "frank"),
    ] {
        lt.store
            .upsert_team_member(team, user, Role::Writer)
            .await
            .unwrap();
    }

    async fn peers(app: &axum::Router, token: &str) -> Vec<serde_json::Value> {
        let resp = bearer(app, token, "GET", "/api/me/peers", "").await;
        assert_eq!(resp.status(), StatusCode::OK, "有身份应 200");
        json_body(resp).await["peers"].as_array().unwrap().clone()
    }

    // dana 视角：本人 + 同队 erin；他队 frank 不在列
    let mut got: Vec<(String, Option<String>)> = peers(&app, &dana)
        .await
        .into_iter()
        .map(|v| {
            (
                v["username"].as_str().unwrap().to_string(),
                v["display_name"].as_str().map(str::to_string),
            )
        })
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![("dana".into(), Some("达娜".into())), ("erin".into(), None),],
        "同事姓名表 = 本人 + 同团队成员（未登记者回 null）：{got:?}"
    );

    // erin 视角同队（对称可见）
    let names: Vec<String> = peers(&app, &erin)
        .await
        .into_iter()
        .map(|v| v["username"].as_str().unwrap().to_string())
        .collect();
    let mut names = names;
    names.sort();
    assert_eq!(names, vec!["dana".to_string(), "erin".to_string()]);

    // 无身份 401
    let resp = bearer(&app, "", "GET", "/api/me/peers", "").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}

// ---- /api/me/teams：本人所属团队（团队池批次 Task 4） ----

/// 本人所属团队 `{teams: [{team, role}]}`：team 升序（花名册契约序）、
/// role 随花名册行；零团队空数组；无身份 401。
#[tokio::test]
async fn me_teams_lists_my_teams_sorted() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let dana = create_named(&app, BOOTSTRAP, "dana", None).await;
    let erin = create_named(&app, BOOTSTRAP, "erin", None).await;
    use lingtai_store::backend::Role;
    for (team, user, role) in [
        ("team:gamma", "dana", Role::Writer),
        ("team:alpha", "dana", Role::Reader),
    ] {
        lt.store.upsert_team_member(team, user, role).await.unwrap();
    }

    // dana：两团队按 team 升序、role 随行
    let resp = bearer(&app, &dana, "GET", "/api/me/teams", "").await;
    assert_eq!(resp.status(), StatusCode::OK, "有身份应 200");
    let v = json_body(resp).await;
    let teams: Vec<(String, String)> = v["teams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            (
                t["team"].as_str().unwrap().to_string(),
                t["role"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        teams,
        vec![
            ("team:alpha".to_string(), "reader".to_string()),
            ("team:gamma".to_string(), "writer".to_string()),
        ],
        "team 升序且 role 随花名册行：{v}"
    );

    // erin 零团队 → 空数组（形态与有团队一致，前端免分流）
    let resp = bearer(&app, &erin, "GET", "/api/me/teams", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["teams"], serde_json::json!([]), "零团队空数组：{v}");

    // 无身份 401（me 面口径）
    let resp = bearer(&app, "", "GET", "/api/me/teams", "").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}
