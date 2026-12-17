//! 团队 / 项目实体端点集成测试（oneshot 驱动真实 router；身份源 =
//! bootstrap 超管——common::authed_test_app 生产形态）。
//!
//! 团队与项目没有实体表：根 = `team:<code>` / `project:<code>` 两段 scope，
//! 显示名 / 备注 / 档位落 scope_meta，归属落 team_members / project_team。
//! 本文件锁定实体面的行为：
//! 1. 建团队：名称必填、`team:` 前缀由服务端补、清单带 name/note、审计
//!    `team.created`；旧形态根（仅成员行）name 为 null；
//! 2. 建团队入参校验 400（`code` = invalid）且零副作用；
//! 3. 建团队唯一性 409（档位行 / 仅成员行两种「在册」；仅被项目映射
//!    引用的悬空根可认领）；
//! 4. 编辑团队信息：名称必填、缺键保留旧值、显式空串清空、档位收紧过
//!    天花板 409 且行不动、缺根 404、body 携带的 code 被忽略（代码不可改）；
//! 5. 删团队：成员行与档位行同删、审计 `team.deleted`、仍被项目引用 409
//!    并列项目、缺根 204 幂等、非法路径形态 400；
//! 6. 项目：清单聚合（映射行 ∪ 档位行）、新建带所属团队、重复 409、
//!    所属团队不存在 400、天花板 409、编辑、删除守卫（范围下仍有记忆
//!    → 409 带计数）；
//! 7. 实体写路由非超管 403；
//! 8. 档位端点 `PUT /api/scope-meta/{scope}` 的 name 保留语义（缺键保留、
//!    显式空串清空）与清单 / 回显带 name。
//!
//! 聚合 / 幂等 DAO 语义的双后端等价在 lingtai-store 参数化用例锁定；
//! 本文件走 sqlite 生产全链。

mod common;

use common::{DataDir, authed_test_app, create_user};

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_store::backend::StoreBackend;
use tower::ServiceExt;

const BOOTSTRAP: &str = "tok-team-project-bootstrap";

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

async fn create_team(app: &axum::Router, code: &str, name: &str) -> StatusCode {
    bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/teams",
        &serde_json::json!({ "code": code, "name": name }).to_string(),
    )
    .await
    .status()
}

fn nm(scope: &str) -> lingtai_types::model::NewMemory {
    lingtai_types::model::NewMemory {
        type_: lingtai_types::model::MemoryType::Semantic,
        scope: scope.into(),
        title: Some("项目删除守卫锚点".into()),
        body: "项目删除守卫锚点：范围下仍有记忆时项目不可删除".into(),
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

// ---- 1：建团队回显 + 清单带 name/note + 审计 ----

#[tokio::test]
async fn team_create_returns_row_list_carries_name_and_audits() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/teams",
        r#"{"code":"eng","name":" 平台工程 ","note":"后端团队","visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建团队应 201");
    let v = json_body(resp).await;
    assert_eq!(v["team"], "team:eng", "服务端补 team: 前缀");
    assert!(
        v["modified_at"].as_str().is_some_and(|s| !s.is_empty()),
        "团队行带修改时间（档位行）：{v}"
    );
    assert_eq!(v["name"], "平台工程", "名称去首尾空白");
    assert_eq!(v["note"], "后端团队");
    assert_eq!(v["visibility"], "private");
    assert_eq!(v["members"], 0, "新建团队不必带首名成员");

    // 审计 team.created：payload {team, name, visibility}，actor = 超管
    let events = StoreBackend::list_events_by_kind(&*lt.store, "team.created", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "恰一条 team.created：{events:?}");
    assert_eq!(events[0].actor, "human:default");
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "team": "team:eng", "name": "平台工程", "visibility": "private" })
    );

    // 清单带 name/note；旧形态根（仅成员行、无档位行）name/note 为 null
    StoreBackend::upsert_team_member(
        &*lt.store,
        "team:legacy",
        "alice",
        lingtai_store::backend::Role::Reader,
    )
    .await
    .unwrap();
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await).await;
    let arr = v.as_array().expect("数组");
    assert_eq!(arr.len(), 2, "新团队 + 旧形态根：{v}");
    assert_eq!(arr[0]["team"], "team:eng");
    assert_eq!(arr[0]["name"], "平台工程");
    assert_eq!(arr[0]["note"], "后端团队");
    assert_eq!(arr[1]["team"], "team:legacy");
    assert_eq!(
        arr[1]["name"],
        serde_json::Value::Null,
        "无档位行 = 未设名称"
    );
    assert_eq!(arr[1]["note"], serde_json::Value::Null);
}

// ---- 2：入参校验 400 + 零副作用 ----

#[tokio::test]
async fn team_create_rejects_invalid_input_without_side_effects() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let long_code = "x".repeat(33);
    let long_name = "名".repeat(65);
    let long_note = "备".repeat(1001);
    for (label, body) in [
        ("大写代码", r#"{"code":"Eng","name":"平台"}"#),
        ("代码为空", r#"{"code":"","name":"平台"}"#),
        ("代码缺键", r#"{"name":"平台"}"#),
        ("代码带前缀", r#"{"code":"team:eng","name":"平台"}"#),
        ("三段代码", r#"{"code":"a:b","name":"平台"}"#),
        (
            "代码超长",
            &format!(r#"{{"code":"{long_code}","name":"平台"}}"#),
        ),
        ("名称空白", r#"{"code":"eng","name":"   "}"#),
        ("名称缺键", r#"{"code":"eng"}"#),
        (
            "名称超长",
            &format!(r#"{{"code":"eng","name":"{long_name}"}}"#),
        ),
        (
            "档位非法",
            r#"{"code":"eng","name":"平台","visibility":"public"}"#,
        ),
        (
            "备注超长",
            &format!(r#"{{"code":"eng","name":"平台","note":"{long_note}"}}"#),
        ),
    ] {
        let resp = bearer(&app, BOOTSTRAP, "POST", "/api/teams", body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{label}");
        let v = json_body(resp).await;
        assert_eq!(v["code"], "invalid", "{label}：错误体带机器码");
        assert!(
            v["error"].as_str().is_some_and(|s| !s.is_empty()),
            "{label}：错误体带人读消息"
        );
    }

    // 零副作用：团队清单空、审计不落
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "400 不落行：{v}");
    let events = StoreBackend::list_events_by_kind(&*lt.store, "team.created", 10)
        .await
        .unwrap();
    assert!(events.is_empty(), "400 不落审计");
}

// ---- 3：唯一性 409（三种「已存在」） ----

#[tokio::test]
async fn team_create_conflicts_with_existing_root_409() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    assert_eq!(
        create_team(&app, "eng", "平台工程").await,
        StatusCode::CREATED
    );
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/teams",
        r#"{"code":"eng","name":"重名团队"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "档位行已存在 → 409");
    let v = json_body(resp).await;
    assert_eq!(v["code"], "conflict");
    assert_eq!(
        v["field"], "code",
        "判重 409 点名字段——表单把错误落到代码输入框下"
    );

    // 仅成员行的根（PUT 成员先于建团队）同样算已存在
    bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:ops/members/carol",
        r#"{"role":"reader"}"#,
    )
    .await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/teams",
        r#"{"code":"ops","name":"运维"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "仅成员行的根 → 409");

    // 仅被项目映射引用的根是悬空引用，不算在册：建同名团队即认领
    // （补档位行，映射不动）
    StoreBackend::set_project_team(&*lt.store, "demo", "team:ghost")
        .await
        .unwrap();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/teams",
        r#"{"code":"ghost","name":"幽灵"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "悬空引用可认领");
    assert!(
        StoreBackend::list_project_team(&*lt.store)
            .await
            .unwrap()
            .iter()
            .any(|r| r.team == "team:ghost"),
        "既有映射不动"
    );

    // 名称不唯一（同名不同代码合法——代码才是身份）
    assert_eq!(
        create_team(&app, "eng2", "平台工程").await,
        StatusCode::CREATED
    );

    let events = StoreBackend::list_events_by_kind(&*lt.store, "team.created", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 3, "三次成功各一条：{events:?}");
}

// ---- 4：编辑团队信息 ----

#[tokio::test]
async fn team_update_edits_info_keeps_absent_fields_and_guards_ceiling() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    assert_eq!(
        create_team(&app, "eng", "平台工程").await,
        StatusCode::CREATED
    );
    bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/team:eng",
        r#"{"visibility":"internal","note":"旧备注"}"#,
    )
    .await;

    // 只改名称：备注 / 档位保留
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng",
        r#"{"name":"平台部"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["team"], "team:eng");
    assert_eq!(v["name"], "平台部");
    assert_eq!(v["note"], "旧备注", "缺键保留旧备注");
    assert_eq!(v["visibility"], "internal", "缺键保留旧档位");
    let events = StoreBackend::list_events_by_kind(&*lt.store, "team.updated", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "恰一条 team.updated：{events:?}");
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "team": "team:eng", "name": "平台部", "visibility": "internal" })
    );

    // 显式空串清空备注；名称保留
    let v = json_body(
        bearer(
            &app,
            BOOTSTRAP,
            "PUT",
            "/api/teams/team:eng",
            r#"{"note":""}"#,
        )
        .await,
    )
    .await;
    assert_eq!(v["name"], "平台部");
    assert_eq!(v["note"], serde_json::Value::Null, "显式空串 = 清空备注");

    // body 携带 code 被忽略——代码不可编辑
    let v = json_body(
        bearer(
            &app,
            BOOTSTRAP,
            "PUT",
            "/api/teams/team:eng",
            r#"{"code":"renamed","name":"平台部"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(v["team"], "team:eng", "代码不改");
    assert!(
        StoreBackend::list_scope_meta(&*lt.store)
            .await
            .unwrap()
            .iter()
            .all(|r| r.scope == "team:eng")
    );

    // 名称空白 400，行不动
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng",
        r#"{"name":"  "}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let row = |v: &serde_json::Value| (v["name"].clone(), v["note"].clone());
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await).await;
    assert_eq!(
        row(&v[0]),
        ("平台部".into(), serde_json::Value::Null),
        "400 行不动"
    );

    // 档位收紧过天花板：项目 internal 映射到本团队 → 收紧为 private 409
    StoreBackend::set_project_team(&*lt.store, "demo", "team:eng")
        .await
        .unwrap();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng",
        r#"{"visibility":"private"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "天花板违例 409");
    let v = json_body(resp).await;
    assert_eq!(v["violations"][0]["project"], "demo", "409 体列违例明细");
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await).await;
    assert_eq!(v[0]["visibility"], "internal", "409 行不动");

    // 缺根 404（带机器码）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:ghost",
        r#"{"name":"x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(json_body(resp).await["code"], "not_found");

    // 非法路径形态 400
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:Bad",
        r#"{"name":"x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

// ---- 5：删团队 ----

#[tokio::test]
async fn team_delete_removes_members_meta_and_refuses_mapped_projects() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    assert_eq!(
        create_team(&app, "eng", "平台工程").await,
        StatusCode::CREATED
    );
    bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng/members/carol",
        r#"{"role":"writer"}"#,
    )
    .await;
    bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/teams/team:eng/members/bob",
        r#"{"role":"reader"}"#,
    )
    .await;

    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/teams/team:eng", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let v =
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams/team:eng/members", "").await).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "成员行同删");
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await).await;
    assert_eq!(v.as_array().unwrap().len(), 0, "团队根消失");
    assert!(
        StoreBackend::list_scope_meta(&*lt.store)
            .await
            .unwrap()
            .is_empty(),
        "档位行同删"
    );
    let events = StoreBackend::list_events_by_kind(&*lt.store, "team.deleted", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "恰一条 team.deleted：{events:?}");
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "team": "team:eng", "name": "平台工程" })
    );

    // 仍被项目引用 → 409 并列项目，团队不动
    assert_eq!(create_team(&app, "ops", "运维").await, StatusCode::CREATED);
    bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/projects",
        r#"{"code":"demo","name":"演示项目","teams":["ops"]}"#,
    )
    .await;
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/teams/team:ops", "").await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "被项目引用的团队不可删"
    );
    let v = json_body(resp).await;
    assert_eq!(v["code"], "conflict");
    assert_eq!(v["projects"], serde_json::json!(["demo"]));
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await).await;
    assert_eq!(v.as_array().unwrap().len(), 1, "409 团队不动");

    // 缺根 204 幂等（文件内 DELETE 同口径）
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/teams/team:ghost", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    // 非法路径形态 400
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/teams/personal:alice", "").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "personal 根不是团队"
    );
}

// ---- 6：项目实体面 ----

#[tokio::test]
async fn project_crud_lists_aggregates_and_guards_delete() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 空清单 = []
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/projects", "").await).await;
    assert_eq!(v.as_array().unwrap().len(), 0);

    // 新建项目带所属团队：团队须已存在
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/projects",
        r#"{"code":"demo","name":"演示项目","teams":["eng"]}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "所属团队不存在 → 400"
    );
    assert_eq!(json_body(resp).await["code"], "invalid");

    assert_eq!(
        create_team(&app, "eng", "平台工程").await,
        StatusCode::CREATED
    );
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/projects",
        r#"{"code":"demo","name":" 演示项目 ","note":"内测","visibility":"private","teams":["eng"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建项目应 201");
    let v = json_body(resp).await;
    assert_eq!(v["project"], "demo");
    assert_eq!(v["name"], "演示项目", "名称去首尾空白");
    assert_eq!(v["note"], "内测");
    assert_eq!(v["visibility"], "private");
    assert_eq!(
        v["teams"],
        serde_json::json!(["team:eng"]),
        "映射落 project_team"
    );
    let events = StoreBackend::list_events_by_kind(&*lt.store, "project.created", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "恰一条 project.created：{events:?}");
    assert_eq!(
        events[0].payload,
        serde_json::json!({
            "project": "demo", "name": "演示项目", "visibility": "private", "teams": ["team:eng"]
        })
    );

    // 清单聚合：映射行 ∪ 档位行；旧形态项目（仅映射行）name 为 null、
    // 档位回 internal 缺省；按 slug 升序
    StoreBackend::set_project_team(&*lt.store, "app", "team:eng")
        .await
        .unwrap();
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/projects", "").await).await;
    let arr = v.as_array().expect("数组");
    assert_eq!(arr.len(), 2, "demo + app：{v}");
    assert_eq!(arr[0]["project"], "app");
    assert_eq!(arr[0]["name"], serde_json::Value::Null);
    assert_eq!(arr[0]["visibility"], "internal", "缺档位行 = internal 缺省");
    assert_eq!(arr[1]["project"], "demo");
    assert_eq!(arr[1]["name"], "演示项目");
    assert!(
        arr[1]["modified_at"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "有档位行的项目带修改时间：{}",
        arr[1]
    );
    assert!(
        arr[0]["modified_at"].is_null(),
        "仅有归属映射的项目没有档位行，修改时间为空：{}",
        arr[0]
    );
    assert_eq!(arr[1]["teams"], serde_json::json!(["team:eng"]));

    // 重复 409（档位行 / 仅映射行两种已存在）；入参 400
    for code in ["demo", "app"] {
        let resp = bearer(
            &app,
            BOOTSTRAP,
            "POST",
            "/api/projects",
            &format!(r#"{{"code":"{code}","name":"重名项目"}}"#),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT, "{code} 已存在 → 409");
        assert_eq!(
            json_body(resp).await["field"],
            "code",
            "项目判重 409 同样点名代码字段"
        );
    }
    for (label, body) in [
        ("名称空白", r#"{"code":"web","name":" "}"#),
        ("代码大写", r#"{"code":"Web","name":"站点"}"#),
        (
            "档位非法",
            r#"{"code":"web","name":"站点","visibility":"open"}"#,
        ),
    ] {
        let resp = bearer(&app, BOOTSTRAP, "POST", "/api/projects", body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{label}");
        assert_eq!(json_body(resp).await["code"], "invalid");
    }
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/projects", "").await).await;
    assert_eq!(v.as_array().unwrap().len(), 2, "409/400 不落行");

    // 天花板：private 团队上的 internal 项目 → 409（不建行）
    bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/teams",
        r#"{"code":"sec","name":"安全组","visibility":"private"}"#,
    )
    .await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/projects",
        r#"{"code":"web","name":"站点","teams":["sec"]}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CONFLICT,
        "项目档位不得高于所属团队"
    );
    assert_eq!(json_body(resp).await["violations"][0]["project"], "web");

    // 编辑：改名称，备注缺键保留；审计 project.updated
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/projects/demo",
        r#"{"name":"演示项目 v2"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["name"], "演示项目 v2");
    assert_eq!(v["note"], "内测", "缺键保留旧备注");
    let events = StoreBackend::list_events_by_kind(&*lt.store, "project.updated", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "恰一条 project.updated：{events:?}");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/projects/ghost",
        r#"{"name":"x"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND, "缺项目 404");

    // 删除守卫：范围下仍有记忆 → 409 带计数，映射与档位不动
    StoreBackend::add_memory(&*lt.store, &nm("project:demo"))
        .await
        .unwrap();
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/projects/demo", "").await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "范围下仍有记忆不可删");
    let v = json_body(resp).await;
    assert_eq!(v["code"], "conflict");
    assert_eq!(v["memories"], 1);
    assert!(
        StoreBackend::list_project_team(&*lt.store)
            .await
            .unwrap()
            .iter()
            .any(|r| r.project == "demo"),
        "409 映射不动"
    );

    // 无记忆的项目可删：映射行与档位行同删，审计 project.deleted
    // （记忆无物理删除口——软数据不动，故换一个干净项目验证放行路径）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/projects",
        r#"{"code":"scratch","name":"临时项目","note":"草稿","teams":["eng"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/projects/scratch", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    assert!(
        !StoreBackend::list_project_team(&*lt.store)
            .await
            .unwrap()
            .iter()
            .any(|r| r.project == "scratch"),
        "映射行同删"
    );
    assert!(
        StoreBackend::list_scope_meta(&*lt.store)
            .await
            .unwrap()
            .iter()
            .all(|r| r.scope != "project:scratch"),
        "档位行同删"
    );
    let events = StoreBackend::list_events_by_kind(&*lt.store, "project.deleted", 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "恰一条 project.deleted：{events:?}");
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "project": "scratch", "name": "临时项目" })
    );
    // 既有记忆的 demo 仍在（守卫未误删）
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/projects", "").await).await;
    assert_eq!(v.as_array().unwrap().len(), 2, "demo + app 保留：{v}");
    assert_eq!(
        json_body(bearer(&app, BOOTSTRAP, "GET", "/api/teams", "").await)
            .await
            .as_array()
            .unwrap()
            .len(),
        2,
        "eng + sec"
    );

    // 缺项目 204 幂等
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/projects/ghost", "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
}

// ---- 7：非超管 403 ----

#[tokio::test]
async fn entity_routes_forbidden_for_non_admin() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok = create_user(&app, BOOTSTRAP, "oliver").await;

    for (method, uri, body, face) in [
        (
            "POST",
            "/api/teams",
            r#"{"code":"eng","name":"平台"}"#,
            "teams",
        ),
        ("PUT", "/api/teams/team:eng", r#"{"name":"平台"}"#, "teams"),
        ("DELETE", "/api/teams/team:eng", "", "teams"),
        ("GET", "/api/projects", "", "projects"),
        (
            "POST",
            "/api/projects",
            r#"{"code":"demo","name":"演示"}"#,
            "projects",
        ),
        (
            "PUT",
            "/api/projects/demo",
            r#"{"name":"演示"}"#,
            "projects",
        ),
        ("DELETE", "/api/projects/demo", "", "projects"),
    ] {
        let resp = bearer(&app, &tok, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        let v = json_body(resp).await;
        assert_eq!(
            v["error"],
            format!("forbidden for scope {face} as admin"),
            "{method} {uri} 403 体 face={face} 形状"
        );
    }
}

// ---- 8：档位端点的 name 保留语义 ----

#[tokio::test]
async fn scope_meta_put_keeps_name_when_key_absent_and_clears_on_empty() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 首写带 name + note
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/scope-meta/project:demo",
        r#"{"visibility":"private","name":"演示项目","note":"内测"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["name"], "演示项目", "回显带 name");

    // 只调档（name 键不在）→ 旧名称保留
    let v = json_body(
        bearer(
            &app,
            BOOTSTRAP,
            "PUT",
            "/api/scope-meta/project:demo",
            r#"{"visibility":"internal"}"#,
        )
        .await,
    )
    .await;
    assert_eq!(v["name"], "演示项目", "缺键保留旧名称");
    assert_eq!(v["note"], "内测", "缺键保留旧备注");

    // 清单行带 name
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/scope-meta", "").await).await;
    assert_eq!(v[0]["name"], "演示项目");

    // 显式空串 = 清空名称（界面回落代码段）
    let v = json_body(
        bearer(
            &app,
            BOOTSTRAP,
            "PUT",
            "/api/scope-meta/project:demo",
            r#"{"visibility":"internal","name":""}"#,
        )
        .await,
    )
    .await;
    assert_eq!(v["name"], serde_json::Value::Null, "显式空串 = 清空名称");
    assert_eq!(v["note"], "内测", "备注不受牵连");
}

// ---- 7：项目改归属（PUT teams；项目与团队一对一） ----

#[tokio::test]
async fn project_update_reassigns_owning_team() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    assert_eq!(
        create_team(&app, "eng", "平台工程").await,
        StatusCode::CREATED
    );
    assert_eq!(create_team(&app, "ops", "运维").await, StatusCode::CREATED);

    // 不归属团队的项目（teams 可空）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/projects",
        r#"{"code":"solo","name":"独立项目"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED);
    assert_eq!(
        json_body(resp).await["teams"],
        serde_json::json!([]),
        "不归属团队"
    );

    // 新建时归属多于一个团队 → 400（一对一，不能静默只留最后一个）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/projects",
        r#"{"code":"multi","name":"多归属","teams":["team:eng","team:ops"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "多团队归属 → 400");
    assert_eq!(json_body(resp).await["code"], "invalid");

    // 挂到 eng：缺键（名称等）保留旧值
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/projects/solo",
        r#"{"teams":["eng"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(
        v["teams"],
        serde_json::json!(["team:eng"]),
        "容忍不带前缀的写法"
    );
    assert_eq!(v["name"], "独立项目", "缺键保留旧值");

    // 改到 ops = 换归属（覆盖，而非追加）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/projects/solo",
        r#"{"teams":["team:ops"]}"#,
    )
    .await;
    assert_eq!(
        json_body(resp).await["teams"],
        serde_json::json!(["team:ops"])
    );
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/projects", "").await).await;
    let solo = v
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "solo")
        .expect("solo");
    assert_eq!(
        solo["teams"],
        serde_json::json!(["team:ops"]),
        "清单反映换归属"
    );

    // 不带 teams 的编辑不动归属
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/projects/solo",
        r#"{"note":"补充说明"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        json_body(resp).await["teams"],
        serde_json::json!(["team:ops"])
    );

    // 审计 payload 带归属
    let events = StoreBackend::list_events_by_kind(&*lt.store, "project.updated", 10)
        .await
        .unwrap();
    let last = events
        .iter()
        .find(|e| e.payload["project"] == "solo")
        .expect("project.updated");
    assert_eq!(
        last.payload["teams"],
        serde_json::json!(["team:ops"]),
        "{last:?}"
    );

    // 解除归属
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/projects/solo",
        r#"{"teams":[]}"#,
    )
    .await;
    assert_eq!(json_body(resp).await["teams"], serde_json::json!([]));

    // 非法归属：多于一个 / 未在册 → 400 且归属不动
    for (label, body) in [
        ("多团队", r#"{"teams":["team:eng","team:ops"]}"#),
        ("未在册", r#"{"teams":["team:nope"]}"#),
    ] {
        let resp = bearer(&app, BOOTSTRAP, "PUT", "/api/projects/solo", body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{label}");
        assert_eq!(json_body(resp).await["code"], "invalid", "{label}");
    }
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/projects", "").await).await;
    let solo = v
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "solo")
        .expect("solo");
    assert_eq!(solo["teams"], serde_json::json!([]), "400 不动归属");

    // 天花板：internal 项目挂到 private 团队 → 409 列违例，归属不动
    bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/teams",
        r#"{"code":"sec","name":"安全组","visibility":"private"}"#,
    )
    .await;
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PUT",
        "/api/projects/solo",
        r#"{"teams":["team:sec"]}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "天花板违例 409");
    let v = json_body(resp).await;
    assert_eq!(v["code"], "conflict");
    assert_eq!(v["violations"][0]["project"], "solo");
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/projects", "").await).await;
    let solo = v
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["project"] == "solo")
        .expect("solo");
    assert_eq!(solo["teams"], serde_json::json!([]), "409 归属不动");
}
