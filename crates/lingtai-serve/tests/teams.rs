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
//! Task 7 追加（brief Step 3 断言矩阵 1-10，scope_meta 端点 + 天花板四收口）：
//! 矩阵 1+8 PUT/GET 回环与 `scope_meta.visibility_changed` 审计；2+3 收口点 1
//! （PUT project 调档查映射 team，409 点名 slug）+ 收紧恒合法；4+5 收口点 2
//! （PUT team 收紧反查映射 project，409 只列违例者）+ 收口点 3 放行；6+校验
//! 锁两段根全形/personal 拒设/白名单；7 非超管三路由 403（face=scope-meta）；
//! 9+10 收口点 4（DELETE project 行视同调档 internal 校验；team 侧免校验）；
//! 收口点 3 目标对（挂新映射目标 team private 且 project 更开放 → 409）。
//!
//! Task 8 追加（UI /teams 页零 JS + ui_project_team_set 天花板绕过面闭合）：
//! 非超管四路由 403 / 超管 200 含成员表+档位表+三 form / POST set 303 回跳
//! 成员落地（审计 added/changed 二分 + removed）/ POST meta 违例态 409 页含
//! 违例明细不落库 / ui_project_team_set 倒挂映射 409 且行未落（R-M48-4 UI
//! 绕过面闭合——此前直调 set_project_team 无校验）。
//!
//! 聚合/幂等 DAO 语义的双后端（PG）等价在 lingtai-core 参数化用例锁定；
//! 本文件走 sqlite 生产全链。

mod common;

use common::authed_test_app;
use std::path::Path;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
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

// ---- 断言矩阵 1 + 8：PUT 回显 / GET 清单 / 审计 scope_meta.visibility_changed ----

#[tokio::test]
async fn scope_meta_put_get_roundtrip_and_audit_changed() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 1. 无映射前提 PUT team:eng private → 200 回 {scope, visibility}
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "无映射自由设档应 200");
    let v = json_body(resp).await;
    assert_eq!(v["scope"], "team:eng");
    assert_eq!(v["visibility"], "private");

    // 无映射 project 自由设档（spec §4 边界）→ 200
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/project:demo",
        r#"{"visibility":"internal"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // GET 清单：scope 升序（DAO 同序直传，project_team_list 同款）
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let arr = v.as_array().expect("数组");
    assert_eq!(arr.len(), 2, "恰两行：{v}");
    assert_eq!(arr[0]["scope"], "project:demo");
    assert_eq!(arr[0]["visibility"], "internal");
    assert_eq!(arr[1]["scope"], "team:eng");
    assert_eq!(arr[1]["visibility"], "private");

    // 8. 审计流含 scope_meta.visibility_changed（每次 PUT 一条；at 降序 =
    //    最新在前）；payload 最小化 {scope, visibility}；actor = 超管
    let events = StoreBackend::list_events_by_kind(&*lt.store, "scope_meta.visibility_changed", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 2, "两次 PUT 各一条：{events:?}");
    assert!(
        events.iter().all(|e| e.actor == "human:default"),
        "actor = bootstrap 超管"
    );
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "scope": "project:demo", "visibility": "internal" })
    );
    assert_eq!(
        events[1].payload,
        serde_json::json!({ "scope": "team:eng", "visibility": "private" })
    );
}

// ---- 断言矩阵 2 + 3：PUT project 调档查映射 team（收口点 1）+ 收紧恒合法 ----

#[tokio::test]
async fn scope_meta_project_ceiling_409_and_tighten_ok() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：project_team 映射 x→team:eng（DAO 裸 slug）+ project:x = private
    // （一致态——PUT team private 的「无冲突前提」）
    StoreBackend::set_project_team(&*lt.store, "x", "team:eng")
        .await
        .unwrap();
    StoreBackend::upsert_scope_meta(&*lt.store, "project:x", Visibility::Private)
        .await
        .unwrap();

    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "一致态收 team 应 200");

    // 2. PUT project:x internal → 409（映射 team:eng 已 private，调更开放档）
    //    violations 恰点名 x/team:eng（DAO 裸 slug 身份口径）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/project:x",
        r#"{"visibility":"internal"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "调档超天花板应 409");
    let v = json_body(resp).await;
    assert!(
        v["error"]
            .as_str()
            .unwrap_or_default()
            .contains("ceiling violation"),
        "409 体 error 文案：{v}"
    );
    assert_eq!(
        v["violations"],
        serde_json::json!([{ "project": "x", "team": "team:eng" }]),
        "违例明细恰点名 x/team:eng：{v}"
    );

    // 3. PUT project:x private → 200（收紧恒合法）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/project:x",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "收紧恒合法");

    // 409 无副作用：project:x 档位行仍 private
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    let v = json_body(resp).await;
    let row = v
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["scope"] == "project:x")
        .expect("project:x 行在");
    assert_eq!(row["visibility"], "private", "409 不改档");
}

// ---- 断言矩阵 4 + 5：PUT team 收紧反查映射 project（收口点 2）/
//      project_team_put 挂点放行（收口点 3） ----

#[tokio::test]
async fn scope_meta_team_ceiling_409_and_project_team_put_pass() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：映射 x→team:eng + project:x private；收 team:eng private 再还原
    // internal（matrix 4「还原 team:eng internal」前提）
    StoreBackend::set_project_team(&*lt.store, "x", "team:eng")
        .await
        .unwrap();
    StoreBackend::upsert_scope_meta(&*lt.store, "project:x", Visibility::Private)
        .await
        .unwrap();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "前置：一致态收 team");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"internal"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "还原 team:eng internal");

    // 4. team:eng internal 态挂新映射 y→team:eng → 200（收口点 3 放行）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/project-team/y",
        r#"{"team":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "internal 态挂映射放行");

    // 重收 team:eng private → 409（收口点 2：反查映射，project:y internal
    // 缺省 > private；project:x 已 private 不列——明细恰列 y）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "收紧撞更开放 project 应 409"
    );
    let v = json_body(resp).await;
    assert_eq!(
        v["violations"],
        serde_json::json!([{ "project": "y", "team": "team:eng" }]),
        "违例明细恰列 y：{v}"
    );

    // 5. 还原 team:eng internal；PUT project-team z→team:eng → 200（收口点 3 放行）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"internal"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/project-team/z",
        r#"{"team":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "internal 态挂映射放行");
}

// ---- 断言矩阵 6 + 校验锁：两段根全形 / personal 拒设 / 白名单 400 ----

#[tokio::test]
async fn scope_meta_validate_rejects_400() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // personal:alice（personal 拒设——私有语义独立不可改档，spec §4）/
    // team:eng:sub 三段非两段根 / team: 空名段 / project: 空 slug 段 /
    // foo:bar 前缀白名单外 / team:En%g（大写 + % 通配符非法字符——wire 端
    // %25 编码，handler 收到解码后的 %）/ visibility 名目非法
    for (uri, body) in [
        (
            "/api/scope-meta/personal:alice",
            r#"{"visibility":"private"}"#,
        ),
        (
            "/api/scope-meta/team:eng:sub",
            r#"{"visibility":"private"}"#,
        ),
        ("/api/scope-meta/team:", r#"{"visibility":"private"}"#),
        ("/api/scope-meta/project:", r#"{"visibility":"private"}"#),
        ("/api/scope-meta/foo:bar", r#"{"visibility":"private"}"#),
        ("/api/scope-meta/team:En%25g", r#"{"visibility":"private"}"#),
        ("/api/scope-meta/team:eng", r#"{"visibility":"public"}"#),
    ] {
        let resp = bearer(&app, BOOTSTRAP, "PUT", uri, body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{uri}");
        let v = json_body(resp).await;
        assert!(
            v["error"].as_str().unwrap_or_default().contains("非法"),
            "错误体含非法说明：{v}"
        );
    }

    // 400 无副作用：行不落、审计不落
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "400 不落行");
    let events = StoreBackend::list_events_by_kind(&*lt.store, "scope_meta.visibility_changed", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 0, "400 不落审计");

    // name 白名单边界：32 字符拒（count > 31）/ 31 字符收（上限内放行）
    let too_long = format!("/api/scope-meta/team:{}", "a".repeat(32));
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        &too_long,
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "name 32 字符应 400");
    let ok31 = format!("/api/scope-meta/team:{}", "a".repeat(31));
    let resp = bearer(&app, BOOTSTRAP, "PUT", &ok31, r#"{"visibility":"private"}"#).await;
    assert_eq!(resp.status(), StatusCode::OK, "name 31 字符上限内应 200");

    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    let v = json_body(resp).await;
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "恰一行（31 字符档位行）：{v}");
    assert_eq!(arr[0]["scope"], format!("team:{}", "a".repeat(31)));
    let events = StoreBackend::list_events_by_kind(&*lt.store, "scope_meta.visibility_changed", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "合法 PUT 恰落一条审计");
}

// ---- 断言矩阵 7：非超管三路由全 403（face=scope-meta 形状） ----

#[tokio::test]
async fn scope_meta_non_super_forbidden_three_routes() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok = create_user_via_api(&app, "oliver").await;

    // 三路由全 403，同一形状（management_denied 底座 forbidden(face,"admin")）
    for (method, uri, body) in [
        ("GET", "/api/scope-meta", ""),
        (
            "PUT",
            "/api/scope-meta/team:eng",
            r#"{"visibility":"private"}"#,
        ),
        ("DELETE", "/api/scope-meta/team:eng", ""),
    ] {
        let resp = bearer(&app, &tok, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        let v = json_body(resp).await;
        assert_eq!(
            v["error"], "forbidden for scope scope-meta as admin",
            "403 体 face=scope-meta 形状"
        );
    }
}

// ---- 断言矩阵 9 + 10：DELETE project 行视同调档 internal 校验（收口点 4）/
//      team 侧删除免校验 ----

#[tokio::test]
async fn scope_meta_delete_ceiling_project_side_and_team_side_free() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：映射 x→team:eng + project:x private；收 team:eng private（一致态）
    StoreBackend::set_project_team(&*lt.store, "x", "team:eng")
        .await
        .unwrap();
    StoreBackend::upsert_scope_meta(&*lt.store, "project:x", Visibility::Private)
        .await
        .unwrap();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "前置：一致态收 team");

    // 9a. team:eng private 态 DELETE scope-meta/project:x → 409（收口点 4：
    //     删除使库面回落缺省 internal，视同调档 internal 校验；明细点名 x）
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/scope-meta/project:x", "").await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "删除回落撞天花板应 409"
    );
    let v = json_body(resp).await;
    assert_eq!(
        v["violations"],
        serde_json::json!([{ "project": "x", "team": "team:eng" }]),
        "违例明细恰点名 x/team:eng：{v}"
    );

    // 409 无副作用：project:x 行仍在（private）
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    let v = json_body(resp).await;
    let row = v
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["scope"] == "project:x")
        .expect("409 不删行");
    assert_eq!(row["visibility"], "private");

    // 10. team:eng private 态 DELETE scope-meta/team:eng → 204（team 侧回落
    //     internal 恒不违例，免校验）
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/scope-meta/team:eng", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "team 侧删除免校验");
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    let v = json_body(resp).await;
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "team:eng 行已删、project:x 行仍在：{v}");
    assert_eq!(arr[0]["scope"], "project:x");

    // 9b. 还原 team:eng internal 显式行；DELETE project:x → 204；再删 → 204
    //     幂等（行不存在同 204，delete_acl 同口径）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"internal"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "还原 team:eng internal");
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/scope-meta/project:x", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "internal 态删除放行");
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/scope-meta/project:x", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "再删同 204 幂等");
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 1, "仅剩 team:eng 显式行：{v}");
}

// ---- final-fix：DELETE 档位行落审计（删行使生效档位回落 internal = 语义
//      变化须留痕，R-M48 终审修复；复用既有 kind 不新增事件族） ----

#[tokio::test]
async fn scope_meta_delete_audits_visibility_changed_internal() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：team:eng 设 private（PUT 自落一条 private 事件）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "前置：设 private");

    // DELETE private 档位行 → 204：生效档位回落 internal，落审计
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/scope-meta/team:eng", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "删除成功");

    // 审计流（at 降序 = 最新在前）：DELETE 落 scope_meta.visibility_changed
    // 且 payload {scope, visibility:"internal"}（与 PUT 事件同族同型）
    let events = StoreBackend::list_events_by_kind(&*lt.store, "scope_meta.visibility_changed", 10)
        .await
        .unwrap();
    assert_eq!(
        events.len(),
        2,
        "PUT private + DELETE internal 各一条：{events:?}"
    );
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "scope": "team:eng", "visibility": "internal" }),
        "DELETE 落 internal 生效档位：{events:?}"
    );
    assert_eq!(
        events[1].payload,
        serde_json::json!({ "scope": "team:eng", "visibility": "private" }),
        "前置 PUT 落 private：{events:?}"
    );
    assert!(
        events.iter().all(|e| e.actor == "human:default"),
        "actor = bootstrap 超管"
    );
}

// ---- 收口点 3 目标对：挂新映射目标 team private 且 project 更开放 → 409 ----

#[tokio::test]
async fn project_team_put_new_mapping_ceiling_409() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：仅 team:eng private（无映射——收口点 2 对空映射集放行）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "无映射收 team 应 200");

    // 挂新映射 x→team:eng：project:x 无行 = internal 缺省 > private → 409
    // （目标对直判——新映射不在库面，既有映射扫描扫不到，spec §4 收口点 3
    // 「目标 team private 且该 project 档位更开放 → 409」的唯一防线）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/project-team/x",
        r#"{"team":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "新映射倒挂应 409");
    let v = json_body(resp).await;
    assert_eq!(
        v["violations"],
        serde_json::json!([{ "project": "x", "team": "team:eng" }]),
        "违例明细恰点名 x/team:eng：{v}"
    );

    // 收紧 project:x private 后放行（private ≤ private）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/project:x",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "收紧恒合法");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/project-team/x",
        r#"{"team":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "一致态挂映射放行");
}

// ---- Task 8：UI /teams 页（零 JS）+ ui_project_team_set 天花板绕过面闭合 ----
//
// 断言面（brief Step 3 + 移交收口）：非超管四路由 403 / 超管 200 含成员表
// （team_members）+ 档位表 + 三 form / POST set 303 回跳且成员落地（含审计
// added/changed 二分）/ POST meta 违例态 409 页含违例明细（不落库）/
// ui_project_team_set 倒挂映射 409 且行未落（R-M48-4 UI 绕过面闭合）。

/// 响应体字符串（acl.rs `body_string` 同款——UI 断言面用）。
async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// cookie GET（UI 页面读取——cookie 是 UI 专属凭证，acl.rs UI 用例同款）。
async fn cookie_get(app: &axum::Router, token: &str, uri: &str) -> axum::http::Response<Body> {
    req(
        app,
        "GET",
        uri,
        &[("cookie".to_string(), format!("lingtai_auth={token}"))],
        "",
    )
    .await
}

/// cookie + form POST（UI 表单写路径，`application/x-www-form-urlencoded`
/// ——axum Form 提取器要求；acl.rs UI 用例同款）。
async fn form_post(
    app: &axum::Router,
    token: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    req(
        app,
        "POST",
        uri,
        &[
            ("cookie".to_string(), format!("lingtai_auth={token}")),
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        body,
    )
    .await
}

/// 断言面 1：非超管四路由全 403（GET /teams + 三 POST——UI 静态 403 页，
/// 与 REST JSON 403 同判不同皮）；副作用零。
#[tokio::test]
async fn teams_ui_non_super_forbidden_all_four_routes() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok = create_user_via_api(&app, "oliver").await;

    // GET /teams → 403 HTML 页（非超管直达同样拦下）
    let resp = cookie_get(&app, &tok, "/teams").await;
    assert_eq!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "非超管 GET /teams 应 403"
    );
    let html = body_string(resp).await;
    assert!(html.contains("403"), "403 页形态：{html}");
    assert!(html.contains("团队管理权限"), "403 页说明团队管理面");

    // 三 POST 全 403（门在 Form 提取之后、写之前——acl UI 同位）
    for (uri, body) in [
        ("/ui/teams/set", "team=team:eng&user=carol&role=reader"),
        ("/ui/teams/delete", "team=team:eng&user=carol"),
        ("/ui/teams/meta", "scope=team:eng&visibility=private"),
    ] {
        let resp = form_post(&app, &tok, uri, body).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "非超管 POST {uri} 应 403"
        );
    }

    // 副作用零：成员行不落
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "403 不落行");
}

/// 断言面 2：超管 GET /teams → 200 含成员表（team_members）+ 档位表 +
/// 三 form（三 action 与字段名在位）。
#[tokio::test]
async fn teams_ui_super_page_tables_and_three_forms() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // DAO 直落造数：成员行 team:eng/carol + 档位行 team:eng private
    StoreBackend::upsert_team_member(&*lt.store, "team:eng", "carol", Role::Writer)
        .await
        .unwrap();
    StoreBackend::upsert_scope_meta(&*lt.store, "team:eng", Visibility::Private)
        .await
        .unwrap();

    let resp = cookie_get(&app, BOOTSTRAP, "/teams").await;
    assert_eq!(resp.status(), StatusCode::OK, "超管 GET /teams 应 200");
    let html = body_string(resp).await;
    // 成员表：段标题 + 表头 + 行回显（DAO 行已 trim 形态原样呈现）
    assert!(html.contains("team_members"), "成员表段在位：{html}");
    assert!(
        html.contains("<th>team</th>")
            && html.contains("<th>user</th>")
            && html.contains("<th>role</th>"),
        "成员表三列骨架：{html}"
    );
    assert!(
        html.contains("<td>team:eng</td>")
            && html.contains("<td>carol</td>")
            && html.contains("writer"),
        "成员行回显：{html}"
    );
    // 档位表：表头 + 行回显
    assert!(
        html.contains("<th>scope</th>") && html.contains("<th>visibility</th>"),
        "档位表骨架：{html}"
    );
    assert!(html.contains("private"), "档位行回显");
    // 三 form：action + 字段名
    assert!(
        html.contains("action=\"/ui/teams/set\""),
        "set 成员表单在位"
    );
    assert!(
        html.contains("action=\"/ui/teams/delete\""),
        "delete 成员表单在位"
    );
    assert!(html.contains("action=\"/ui/teams/meta\""), "设档位表单在位");
    assert!(
        html.contains("name=\"team\"")
            && html.contains("name=\"user\"")
            && html.contains("name=\"role\"")
            && html.contains("name=\"scope\"")
            && html.contains("name=\"visibility\""),
        "三 form 字段在位：{html}"
    );
}

/// 断言面 3：POST /ui/teams/set → 303 回跳 /teams 且成员落地；再 set 改角色
/// → 审计 added/changed 各恰一条（actor = human:default，REST team_member_put
/// 同款写前查二分判定）；校验负例 400 横幅不落行；delete → 303 行消 +
/// removed 审计。
#[tokio::test]
async fn teams_ui_set_member_prg_persist_audit_and_delete() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // set：303 PRG 回 /teams
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/ui/teams/set",
        "team=team:eng&user=carol&role=writer",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "PRG：303 回 /teams");
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/teams")
    );

    // 成员落地（REST 面回读）
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 1, "UI set 成员落地：{v}");
    assert_eq!(v[0]["user"], "carol");
    assert_eq!(v[0]["role"], "writer");

    // 再 set 同 (team, user) 改角色 → changed（UPSERT 覆盖）
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/ui/teams/set",
        "team=team:eng&user=carol&role=admin",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await;
    let v = json_body(resp).await;
    assert_eq!(v[0]["role"], "admin", "UPSERT 覆盖角色：{v}");

    // 校验负例：personal 前缀成员行（写侧唯一防线）→ 400 横幅，不落行
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/ui/teams/set",
        "team=personal:alice&user=carol&role=reader",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "team 形态非法应 400 横幅"
    );
    let html = body_string(resp).await;
    assert!(html.contains("操作失败"), "校验失败以横幅呈现");
    assert!(
        html.contains("action=\"/ui/teams/set\""),
        "400 重渲染 /teams 页（表单在位）"
    );

    // 审计：added 一条（首个 set）、changed 一条（第二个 set）、负例不落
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
    assert_eq!(changed[0].actor, "human:default");
    assert_eq!(
        changed[0].payload,
        serde_json::json!({ "team": "team:eng", "user": "carol", "role": "admin" })
    );

    // delete：303 回跳 + 行消 + removed 审计
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/ui/teams/delete",
        "team=team:eng&user=carol",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/teams")
    );
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await;
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "UI delete 后行消");
    let removed = StoreBackend::list_events_by_kind(&*lt.store, "team.member_removed", 10)
        .await
        .unwrap();
    assert_eq!(removed.len(), 1, "恰一条 member_removed：{removed:?}");
    assert_eq!(removed[0].actor, "human:default");
    assert_eq!(
        removed[0].payload,
        serde_json::json!({ "team": "team:eng", "user": "carol" })
    );
}

/// 断言面 4：POST /ui/teams/meta 违例态 → 409 页含违例明细表（行 =
/// project/team），档位不落库；合法设档 → 303 落行 + 审计。
#[tokio::test]
async fn teams_ui_meta_ceiling_409_render_no_write_then_legal_303() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：映射 x→team:eng（REST PUT 生产链路，internal 态放行）；
    // project:x 无行 = internal 缺省
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/project-team/x",
        r#"{"team":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "前置：挂映射放行");

    // 违例态：team:eng 收 private → 反查映射 project:x（internal > private）→ 409
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/ui/teams/meta",
        "scope=team:eng&visibility=private",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "UI 设档撞天花板应 409");
    let html = body_string(resp).await;
    assert!(html.contains("天花板违例"), "409 页含违例明细段：{html}");
    assert!(
        html.contains("<td>x</td>") && html.contains("<td>team:eng</td>"),
        "违例明细行 = project/team：{html}"
    );
    assert!(
        html.contains("action=\"/ui/teams/meta\""),
        "409 重渲染 /teams 页（表单在位）"
    );

    // 不落库：scope_meta 清单空
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "409 不落档位行：{v}");

    // 合法态：project:x 收 private（收紧恒合法）→ 303；行落 + 审计
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/ui/teams/meta",
        "scope=project:x&visibility=private",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::SEE_OTHER,
        "合法设档 PRG：303 回 /teams"
    );
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/teams")
    );
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await;
    let v = json_body(resp).await;
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "合法设档落一行：{v}");
    assert_eq!(arr[0]["scope"], "project:x");
    assert_eq!(arr[0]["visibility"], "private");
    let events = StoreBackend::list_events_by_kind(&*lt.store, "scope_meta.visibility_changed", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "合法设档恰一条审计：{events:?}");
    assert_eq!(events[0].actor, "human:default", "actor = bootstrap 超管");
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "scope": "project:x", "visibility": "private" })
    );
}

/// 绕过面闭合（R-M48-4 移交收口）：UI POST /project-team/set 倒挂映射
/// → 409 且映射行未落库；合法映射 → 303 正常落地（此前 UI 表单直调
/// set_project_team 无天花板校验 = 超管经 UI 绕过 REST 收口点 3）。
#[tokio::test]
async fn ui_project_team_set_ceiling_bypass_closed() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 造数：team:eng private（无映射——收口点 2 对空映射集放行）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "前置：收 team private");

    // 倒挂：project:x 无行 = internal 缺省 > team:eng private → 409
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/project-team/set",
        "project=x&team=team:eng",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "UI 挂倒挂映射应 409（绕过面闭合）"
    );
    let html = body_string(resp).await;
    assert!(html.contains("天花板违例"), "409 页含违例明细段：{html}");
    assert!(
        html.contains("<td>x</td>") && html.contains("<td>team:eng</td>"),
        "违例明细行：{html}"
    );
    assert!(
        html.contains("action=\"/project-team/set\""),
        "409 重渲染本页（表单在位）"
    );

    // 行未落库
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/project-team", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_string(resp).await, "[]", "409 不落映射行");

    // 合法映射：先收 project:x private（UI meta 表单），再挂 → 303 落地
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/ui/teams/meta",
        "scope=project:x&visibility=private",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "收紧恒合法");
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/project-team/set",
        "project=x&team=team:eng",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::SEE_OTHER,
        "一致态挂映射 PRG 正常"
    );
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/project-team")
    );
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/project-team", "").await;
    let v = json_body(resp).await;
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "合法映射落地：{v}");
    assert_eq!(arr[0]["project"], "x");
    assert_eq!(arr[0]["team"], "team:eng");

    // 既有行同值重挂（一致态）仍 303：既有映射扫描不误伤
    let resp = form_post(
        &app,
        BOOTSTRAP,
        "/project-team/set",
        "project=x&team=team:eng",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "同值重挂放行");
}
