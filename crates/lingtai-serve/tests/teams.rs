//! M48（spec §5）团队成员管理端点集成测试（oneshot 驱动真实 router；tempdir
//! 作 data_dir；身份源 = bootstrap 超管 + users 表——common::authed_test_app
//! 生产形态；非超管 token 沿 users.rs `create_user_via_api` 先例——生产同
//! 一条建号链路）。
//!
//! 覆盖面（brief Step 3 断言矩阵 1-6）：
//! 1. 非超管四路由全 403（`{"error":"forbidden for scope teams as admin"}`
//!    形状——management_denied 底座 face="teams"）；
//! 2. 超管 PUT carol writer → 200 回显行 DTO；GET members 含 carol；再 PUT
//!    carol admin → 审计流含 `team.member_added` 与 `team.member_role_changed`
//!    各恰一条（added/changed 二分判定用写前 list_team_members 查一次）；
//! 3. 写侧白名单 400：`team:Eng!`（大写/非白名单字符）/ `team:x:y`（三段
//!    非两段根）/ `personal:alice`（前缀非 team:——写侧唯一防线，放行会让
//!    成员默认在 personal 判主前命中他人 personal 子树）/ user 白名单外 /
//!    role 非法；400 无副作用（行不落、审计不落）；
//! 4. DELETE 幂等：删行 204 → GET members 空；ghost 删 204 幂等（M44
//!    project_team_delete 同口径——Ok 即审计 member_removed，行不存在不
//!    特判）；
//! 5. GET /api/teams 聚合：成员行 ∪ scope_meta 的 team: 根汇 distinct
//!    升序；scope_meta 缺行 = internal 缺省档；`project:` 根不入团队列表；
//! 6. actor 断言：事件 actor = `human:<超管用户名>`（bootstrap token 恒
//!    映射 SUPER_USER "default"）。
//!
//! 聚合/幂等 DAO 语义的双后端（PG）等价在 lingtai-core 参数化用例锁定；
//! 本文件走 sqlite 生产全链。

mod common;

use common::authed_test_app;
use std::path::Path;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_core::backend::{Role, StoreBackend, Visibility};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参；映射超管
/// "default"——审计 actor 断言的期望值）。
const BOOTSTRAP: &str = "tok-m48-bootstrap";

/// 测试数据目录守卫（tests/users.rs 同款：tantivy 收尾线程异步，小步
/// 重试清理）。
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

/// 任意 method + 头（owned，免生命周期纠缠）+ body 的请求（users.rs 同款）。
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

/// Bearer token + JSON body 请求（body 非空补 content-type——axum Json
/// 提取器要求；users.rs 同款）。
async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut headers = vec![("authorization".to_string(), format!("Bearer {token}"))];
    if !body.is_empty() {
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }
    req(app, method, uri, &headers, body).await
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// bootstrap 建普通用户拿 token（users.rs `create_user_via_api` 同款链路：
/// 服务端生成、明文只在响应一次性可见）。
async fn create_user_via_api(app: &axum::Router, username: &str) -> String {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        &format!(r#"{{"username":"{username}","is_admin":false}}"#),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "bootstrap 建号 {username} 应 201"
    );
    let v = json_body(resp).await;
    v["token"].as_str().expect("建号响应应含 token").to_string()
}

// ---- 断言 1：非超管四路由全 403（face=teams 形状） ----

#[tokio::test]
async fn teams_non_super_forbidden_all_four_routes() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok = create_user_via_api(&app, "oliver").await;

    // 四路由全 403，同一形状（management_denied 底座 forbidden(face,"admin")）
    for (method, uri, body) in [
        ("GET", "/api/teams", ""),
        ("GET", "/api/teams/team:eng/members", ""),
        (
            "PUT",
            "/api/teams/team:eng/members/carol",
            r#"{"role":"reader"}"#,
        ),
        ("DELETE", "/api/teams/team:eng/members/carol", ""),
    ] {
        let resp = bearer(&app, &tok, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        let v = json_body(resp).await;
        assert_eq!(
            v["error"], "forbidden for scope teams as admin",
            "403 体 face=teams 形状"
        );
    }
}

// ---- 断言 2 + 6：超管 PUT 回显 / GET members / 审计两类 / actor ----

#[tokio::test]
async fn teams_put_echo_members_and_audit_added_then_changed() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // PUT carol writer → 200 回显行 DTO（created_at/modified_at 库内定）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng/members/carol",
        r#"{"role":"writer"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "超管 PUT 应 200");
    let v = json_body(resp).await;
    assert_eq!(v["team"], "team:eng");
    assert_eq!(v["user"], "carol");
    assert_eq!(v["role"], "writer");
    assert!(
        v["created_at"].as_str().is_some_and(|s| !s.is_empty()),
        "回显含 created_at"
    );
    assert!(
        v["modified_at"].as_str().is_some_and(|s| !s.is_empty()),
        "回显含 modified_at"
    );

    // GET members 含 carol（DAO (team, user) 升序直传）
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 1, "恰一行");
    assert_eq!(v[0]["user"], "carol");
    assert_eq!(v[0]["role"], "writer");

    // 再 PUT carol admin → 既有行 = member_role_changed（回读 role=admin）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng/members/carol",
        r#"{"role":"admin"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["role"], "admin", "UPSERT 覆盖后回读新角色");

    // 审计两类各恰一条（写前查判定 added/changed 二分）；payload 最小化
    // {team, user, role}；actor = human:<超管>（断言 6）
    let added = StoreBackend::list_events_by_kind(&*lt.store, "team.member_added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 1, "恰一条 member_added：{added:?}");
    assert_eq!(added[0].actor, "human:default", "actor = bootstrap 超管");
    assert_eq!(
        added[0].payload,
        serde_json::json!({ "team": "team:eng", "user": "carol", "role": "writer" })
    );

    let changed = StoreBackend::list_events_by_kind(&*lt.store, "team.member_role_changed", 10)
        .await
        .unwrap();
    assert_eq!(changed.len(), 1, "恰一条 member_role_changed：{changed:?}");
    assert_eq!(changed[0].actor, "human:default", "actor = bootstrap 超管");
    assert_eq!(
        changed[0].payload,
        serde_json::json!({ "team": "team:eng", "user": "carol", "role": "admin" })
    );
}

// ---- 断言 3：写侧白名单 400（两段全形 + name 白名单 = 唯一防线） ----

#[tokio::test]
async fn teams_put_whitelist_rejects_400() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // team 形态非法：大写/非白名单字符 / 三段 / personal 前缀（放行会让
    // 成员默认命中他人 personal 子树——越权面）/ 空名
    for team in ["team:Eng!", "team:x:y", "personal:alice", "team:"] {
        let uri = format!("/api/teams/{team}/members/carol");
        let resp = bearer(&app, BOOTSTRAP, "PUT", &uri, r#"{"role":"reader"}"#).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "team {team:?} 应 400"
        );
        let v = json_body(resp).await;
        let msg = v["error"].as_str().unwrap_or_default();
        assert!(msg.contains("非法"), "错误体含非法说明：{msg}");
    }

    // user 白名单外（大写）→ 400
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng/members/Alice",
        r#"{"role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "user 大写应 400");

    // role 非法（none 不可存储面之外的名目）→ 400
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng/members/carol",
        r#"{"role":"owner"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "role owner 应 400");

    // 400 无副作用：行不落、审计不落
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "400 不落行");
    let added = StoreBackend::list_events_by_kind(&*lt.store, "team.member_added", 10)
        .await
        .unwrap();
    assert_eq!(added.len(), 0, "400 不落审计");
}

// ---- 断言 4：DELETE 幂等（行删 204 / ghost 204 同码） ----

#[tokio::test]
async fn teams_delete_idempotent_and_audit_removed() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng/members/carol",
        r#"{"role":"writer"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "前置：先落一行");

    // DELETE carol → 204；GET members 空
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        "/api/teams/team:eng/members/carol",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await;
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "删后成员空");

    // DELETE ghost → 204 幂等（行不存在不特判）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        "/api/teams/team:eng/members/ghost",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "ghost 删同 204");

    // 审计 member_removed 两条（carol + ghost——Ok 即审计，project_team_delete
    // 先例）；payload 仅 {team, user}（role 不入 removed）；actor = 超管
    let removed = StoreBackend::list_events_by_kind(&*lt.store, "team.member_removed", 10)
        .await
        .unwrap();
    assert_eq!(removed.len(), 2, "carol + ghost 各一条：{removed:?}");
    assert!(removed.iter().all(|e| e.actor == "human:default"));
    assert_eq!(
        removed[0].payload,
        serde_json::json!({ "team": "team:eng", "user": "ghost" })
    );
    assert_eq!(
        removed[1].payload,
        serde_json::json!({ "team": "team:eng", "user": "carol" })
    );
}

// ---- 断言 5：GET /api/teams 聚合（成员行 ∪ scope_meta team: 根；缺行 = internal） ----

#[tokio::test]
async fn teams_list_aggregate_union_distinct_and_internal_default() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // DAO 直落造数（matrix_* 用例先例）：team:alpha 两行 / team:beta 一行；
    // scope_meta：team:beta → private（档位行）；project:demo → internal
    // （project 根不属于团队面）
    StoreBackend::upsert_team_member(&*lt.store, "team:alpha", "alice", Role::Reader)
        .await
        .unwrap();
    StoreBackend::upsert_team_member(&*lt.store, "team:alpha", "bob", Role::Writer)
        .await
        .unwrap();
    StoreBackend::upsert_team_member(&*lt.store, "team:beta", "carol", Role::Admin)
        .await
        .unwrap();
    StoreBackend::upsert_scope_meta(&*lt.store, "team:beta", Visibility::Private)
        .await
        .unwrap();
    StoreBackend::upsert_scope_meta(&*lt.store, "project:demo", Visibility::Internal)
        .await
        .unwrap();

    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let arr = v.as_array().expect("数组");

    // 汇 distinct 升序：alpha（成员行）+ beta（成员行 ∪ 档位行）；project:
    // 根不入团队列表
    assert_eq!(arr.len(), 2, "恰两团队根：{v}");
    assert_eq!(arr[0]["team"], "team:alpha");
    assert_eq!(arr[0]["members"], 2, "alpha 两成员行");
    assert_eq!(
        arr[0]["visibility"], "internal",
        "scope_meta 缺行 = internal 缺省档"
    );
    assert_eq!(arr[1]["team"], "team:beta");
    assert_eq!(arr[1]["members"], 1, "beta 一成员行");
    assert_eq!(arr[1]["visibility"], "private", "档位行生效");
    assert!(
        !arr.iter()
            .any(|t| t["team"].as_str().unwrap_or("").starts_with("project:")),
        "project: 根不入团队列表：{v}"
    );
}
