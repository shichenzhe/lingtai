//! M9-T2 scope ACL 管理面集成测试（oneshot 驱动真实 router，与
//! tests/auth_identity.rs 同一断言口径；tempdir 作 data_dir）。
//!
//! 覆盖：REST `/api/acl` 三操作（GET/PUT/DELETE）+ 权限门（非超管 403、
//! 单 token 模式超管可管、无鉴权模式可管——信任态与既有端点口径一致）；
//! UI `/acl` 页（超管列表 + 增改删表单、303 PRG、XSS 转义负向断言、
//! 非超管 403、顶部导航超管可见 / 非超管不可见）。
//! M15 夹具迁移：多用户身份走 `db_backed` + `POST /api/users` 建号
//! （alice 普通 / root 超管），旧 `AuthIdentities::multi` 静态表退役。
//! M44 Task 6：UI `/project-team` 页（表格 + set/delete 表单、303 PRG、
//! XSS 转义、非超管 403、导航门、写路径审计事件）。

mod common;

use common::{DataDir, create_user_via_api};

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{AppState, build_router_with_identities};
use lingtai_store::backend::StoreBackend;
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
        session_summary: lingtai_server::session_summary::GenState::default(),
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

/// DB 建号起多用户 router（M15 夹具迁移）：alice（普通）/ root（is_admin）
/// 经 `POST /api/users` 建号——生产同链路；返回 (app, alice token, root token)。
async fn multi_app(dir: &Path) -> (axum::Router, String, String) {
    let state = test_state(dir);
    let lt = Arc::clone(&state.lt);
    let app = build_router_with_identities(
        state,
        Some(AuthIdentities::db_backed(Some(BOOTSTRAP.into()), lt)),
    );
    let alice = create_user_via_api(&app, BOOTSTRAP, "alice", false).await;
    let root = create_user_via_api(&app, BOOTSTRAP, "root", true).await;
    (app, alice, root)
}

async fn req<A, B>(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(A, B)],
    body: &str,
) -> axum::http::Response<Body>
where
    A: AsRef<str>,
    B: AsRef<str>,
{
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(k.as_ref(), v.as_ref());
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn root_headers(tok: &str) -> Vec<(&'static str, String)> {
    vec![
        ("authorization", format!("Bearer {tok}")),
        ("cookie", format!("lingtai_auth={tok}")),
    ]
}

fn root_with_json_ct(tok: &str) -> Vec<(&'static str, String)> {
    vec![
        ("authorization", format!("Bearer {tok}")),
        ("content-type", "application/json".to_string()),
    ]
}

// ---- REST：三操作 + 权限门 ----

#[tokio::test]
async fn rest_acl_crud_super_and_rejects_non_super() {
    let dir = DataDir::new();
    let (app, tok_alice, tok_root) = multi_app(dir.path()).await;
    let root = root_headers(&tok_root);

    // 空表：GET → []
    let resp = req(&app, "GET", "/api/acl", &root, "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_string(resp).await, "[]");

    // 非超管三操作全 403（M9 裁定：ACL 管理 = is_super，v1 简化）
    let resp = req(
        &app,
        "GET",
        "/api/acl",
        &[("authorization", format!("Bearer {tok_alice}").as_str())],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(
        body_string(resp).await.contains("forbidden"),
        "403 体沿用 forbidden 形状"
    );
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team:eng",
        &[
            ("authorization", format!("Bearer {tok_alice}")),
            ("content-type", "application/json".to_string()),
        ],
        r#"{"user":"alice","role":"writer"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "DELETE",
        "/api/acl/team:eng?user=alice",
        &[("authorization", format!("Bearer {tok_alice}").as_str())],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 超管 PUT：落行 + 响应回显
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team:eng",
        &root_with_json_ct(&tok_root),
        r#"{"user":"alice","role":"writer"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        body_string(resp).await,
        r#"{"scope":"team:eng","user":"alice","role":"writer"}"#
    );

    // PUT upsert：同 (scope,user) 覆盖
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team:eng",
        &root_with_json_ct(&tok_root),
        r#"{"user":"alice","role":"admin"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(&app, "GET", "/api/acl", &root, "").await;
    assert_eq!(
        body_string(resp).await,
        r#"[{"scope":"team:eng","user":"alice","role":"admin"}]"#,
        "upsert 覆盖后恰一行"
    );

    // 非法 role → 400（CoreError::Invalid 映射）
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team:eng",
        &root_with_json_ct(&tok_root),
        r#"{"user":"alice","role":"owner"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    // 空 user → 400
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team:eng",
        &root_with_json_ct(&tok_root),
        r#"{"user":"","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    // 非法 username（白名单外，冒号注入）→ 400
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team:eng",
        &root_with_json_ct(&tok_root),
        r#"{"user":"a:b","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // DELETE：缺 user 参数 → 400（axum Query 拒收）
    let resp = req(&app, "DELETE", "/api/acl/team:eng", &root, "").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

    // DELETE 正常 → 204；幂等（缺行同 204）
    let resp = req(&app, "DELETE", "/api/acl/team:eng?user=alice", &root, "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = req(&app, "DELETE", "/api/acl/team:eng?user=alice", &root, "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = req(&app, "GET", "/api/acl", &root, "").await;
    assert_eq!(body_string(resp).await, "[]");
}

/// 兼容态两型：单 token 模式（default 恒超管）可管 ACL；无鉴权模式
/// （信任态，与既有端点同口径开放）可管 ACL。
/// ACL scope 含逗号 → 400 且不落行：`scope=` 过滤按逗号切分，带逗号的
/// scope 永远命中不了——写入面拒收，与记忆写入的 scope 校验同一条规则。
#[tokio::test]
async fn rest_acl_put_rejects_scope_with_comma() {
    let dir = DataDir::new();
    let (app, _tok_alice, tok_root) = multi_app(dir.path()).await;
    // 路径里 %2C = 逗号（%3A = 冒号）
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team%3Aa%2Cb",
        &root_with_json_ct(&tok_root),
        r#"{"user":"alice","role":"reader"}"#,
    )
    .await;
    let status = resp.status();
    let body = body_string(resp).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "带逗号的 scope 应 400：{body}"
    );
    assert!(body.contains("逗号"), "400 体应说明原因：{body}");
    let resp = req(&app, "GET", "/api/acl", &root_headers(&tok_root), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_string(resp).await;
    assert!(!body.contains("a,b"), "被拒的行不得落库：{body}");
}

#[tokio::test]
async fn rest_acl_open_for_single_token_and_no_auth_modes() {
    // 单 token（M8 快捷方式 → 超管 default）
    let dir = DataDir::new();
    let app = build_router_with_identities(
        test_state(dir.path()),
        Some(AuthIdentities::single_super("tok-m8".into())),
    );
    let hdrs = [("authorization", "Bearer tok-m8")];
    let resp = req(&app, "GET", "/api/acl", &hdrs, "").await;
    assert_eq!(resp.status(), StatusCode::OK, "单 token = 超管可管 ACL");
    let resp = req(
        &app,
        "PUT",
        "/api/acl/team:eng",
        &[
            ("authorization", "Bearer tok-m8"),
            ("content-type", "application/json"),
        ],
        r#"{"user":"alice","role":"reader"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);

    // 无鉴权（identities None：内网信任态，管理面同既有端点开放）
    let dir = DataDir::new();
    let app = build_router_with_identities(test_state(dir.path()), None);
    let resp = req::<&str, &str>(&app, "GET", "/api/acl", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
}
// ---- M44（spec Part C，R-M44-5）：REST /api/project-team 三端点 ----

/// [`multi_app`] 同款夹具 + 共享 `Arc<Lingtai>`（审计事件直查 events 表，
/// tests/users.rs `authed_test_app` 同源口径）。
async fn multi_app_with_store(dir: &Path) -> (axum::Router, String, String, Arc<Lingtai>) {
    let state = test_state(dir);
    let lt = Arc::clone(&state.lt);
    let app = build_router_with_identities(
        state,
        Some(AuthIdentities::db_backed(
            Some(BOOTSTRAP.into()),
            lt.clone(),
        )),
    );
    let alice = create_user_via_api(&app, BOOTSTRAP, "alice", false).await;
    let root = create_user_via_api(&app, BOOTSTRAP, "root", true).await;
    (app, alice, root, lt)
}

/// 超管请求头（JSON body 请求按需补 content-type——users.rs `bearer`
/// 同款口径）。
fn root_headers_maybe_json(tok: &str, body: &str) -> Vec<(String, String)> {
    let mut hdrs = vec![("authorization".to_string(), format!("Bearer {tok}"))];
    if !body.is_empty() {
        hdrs.push(("content-type".to_string(), "application/json".to_string()));
    }
    hdrs
}

/// 三端点权限矩阵：未认证 401（bootstrap 模式中间件拒）/ 普通用户 403
/// （`acl_management_denied` 同款门）/ 超管过门（成功形状在下文用例锁定，
/// 此处只验不出现 401/403）。
#[tokio::test]
async fn rest_project_team_gates_401_403_and_super_passes() {
    let dir = DataDir::new();
    let (app, tok_alice, tok_root) = multi_app(dir.path()).await;

    let targets: [(&str, &str, &str); 3] = [
        ("GET", "/api/project-team", ""),
        ("PUT", "/api/project-team/alpha", r#"{"team":"team:eng"}"#),
        ("DELETE", "/api/project-team/alpha", ""),
    ];
    for (method, uri, body) in targets {
        // 未认证 → 401
        assert_eq!(
            req::<&str, &str>(&app, method, uri, &[], body)
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
            "未认证 {method} {uri} 应 401"
        );
        // 普通用户 → 403（与 /api/acl 同款管理门；JSON body 请求补
        // content-type——Json 提取器先于 handler，否则 415 掩盖门判定）
        let mut alice_hdrs = vec![("authorization".to_string(), format!("Bearer {tok_alice}"))];
        if !body.is_empty() {
            alice_hdrs.push(("content-type".to_string(), "application/json".to_string()));
        }
        assert_eq!(
            req(&app, method, uri, &alice_hdrs, body).await.status(),
            StatusCode::FORBIDDEN,
            "非超管 {method} {uri} 应 403"
        );
        // 超管过门
        let st = req(
            &app,
            method,
            uri,
            &root_headers_maybe_json(&tok_root, body),
            body,
        )
        .await
        .status();
        assert!(
            st != StatusCode::UNAUTHORIZED && st != StatusCode::FORBIDDEN,
            "超管 {method} {uri} 应过权限门（got {st}）"
        );
    }
}

/// CRUD 全链：空表 [] → PUT 行回显四字段 → 多行回读 project ASC →
/// UPSERT 覆盖仍一行 → 校验 400 六负例（不落行）→ DELETE 204 幂等行消。
#[tokio::test]
async fn rest_project_team_crud_roundtrip_and_validation() {
    let dir = DataDir::new();
    let (app, _tok_alice, tok_root) = multi_app(dir.path()).await;
    let root = root_headers(&tok_root);
    let root_json = root_with_json_ct(&tok_root);

    // 空表：GET → []
    let resp = req(&app, "GET", "/api/project-team", &root, "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(body_string(resp).await, "[]");

    // PUT：200 行回显（project/team/created_at/modified_at 四字段全）
    let resp = req(
        &app,
        "PUT",
        "/api/project-team/alpha",
        &root_json,
        r#"{"team":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v["project"], "alpha");
    assert_eq!(v["team"], "team:eng");
    assert!(
        v["created_at"].as_str().is_some_and(|s| !s.is_empty()),
        "行回显应含 created_at：{v}"
    );
    assert!(
        v["modified_at"].as_str().is_some_and(|s| !s.is_empty()),
        "行回显应含 modified_at：{v}"
    );

    // 第二行 + 回读：project ASC 排序
    let resp = req(
        &app,
        "PUT",
        "/api/project-team/beta",
        &root_json,
        r#"{"team":"team:platform"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(&app, "GET", "/api/project-team", &root, "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let arr = v.as_array().expect("GET 应返回数组");
    assert_eq!(arr.len(), 2, "两行：{v}");
    assert_eq!(arr[0]["project"], "alpha", "project 升序首行 alpha");
    assert_eq!(arr[1]["project"], "beta", "project 升序次行 beta");
    assert_eq!(arr[0]["team"], "team:eng");
    assert_eq!(
        arr[0],
        serde_json::json!({
            "project": "alpha", "team": "team:eng",
            "created_at": arr[0]["created_at"], "modified_at": arr[0]["modified_at"],
        }),
        "行 DTO 字段恰四（project/team/created_at/modified_at）"
    );

    // UPSERT：同 project 覆盖 team，仍一行
    let resp = req(
        &app,
        "PUT",
        "/api/project-team/alpha",
        &root_json,
        r#"{"team":"team:core"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(&app, "GET", "/api/project-team", &root, "").await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2, "upsert 不增行");
    let alpha = v
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["project"] == "alpha")
        .unwrap();
    assert_eq!(alpha["team"], "team:core", "upsert 覆盖 team");

    // 校验 400 八负例（project 四 + team 四），均带 {error} 体且不落行
    let bad: [(String, &str); 8] = [
        // project：空白 slug（URL 编码空格 → trim 后空）
        ("/api/project-team/%20".into(), r#"{"team":"team:eng"}"#),
        // project：含冒号（URL 编码）
        ("/api/project-team/a%3Ab".into(), r#"{"team":"team:eng"}"#),
        // project：含逗号（URL 编码）——scope= 过滤按逗号切分
        ("/api/project-team/a%2Cb".into(), r#"{"team":"team:eng"}"#),
        // project：>64 chars
        (
            format!("/api/project-team/{}", "a".repeat(65)),
            r#"{"team":"team:eng"}"#,
        ),
        // team：无 team: 前缀
        ("/api/project-team/alpha".into(), r#"{"team":"eng"}"#),
        // team：三段
        ("/api/project-team/alpha".into(), r#"{"team":"team:eng:x"}"#),
        // team：空名
        ("/api/project-team/alpha".into(), r#"{"team":"team:"}"#),
        // team：name 含逗号——同上
        ("/api/project-team/alpha".into(), r#"{"team":"team:a,b"}"#),
    ];
    for (uri, body) in &bad {
        let resp = req(&app, "PUT", uri, &root_json, body).await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "PUT {uri} 应 400");
        let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
        assert!(
            v["error"].as_str().is_some_and(|m| !m.is_empty()),
            "400 体应为非空 error 消息：{v}"
        );
    }
    let resp = req(&app, "GET", "/api/project-team", &root, "").await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2, "400 均不落行");

    // DELETE：204 → 幂等再 204 → 行消
    let resp = req(&app, "DELETE", "/api/project-team/alpha", &root, "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);
    let resp = req(&app, "DELETE", "/api/project-team/alpha", &root, "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT, "缺行同 204（幂等）");
    let resp = req(&app, "GET", "/api/project-team", &root, "").await;
    let v: serde_json::Value = serde_json::from_str(&body_string(resp).await).unwrap();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "删后仅 beta");
    assert_eq!(arr[0]["project"], "beta");
}

/// 审计事件：`project.team.set` payload {project, team} /
/// `project.team.delete` payload {project}；actor=操作超管 human:<user>。
#[tokio::test]
async fn rest_project_team_audit_events_kind_payload_actor() {
    let dir = DataDir::new();
    let (app, _tok_alice, tok_root, lt) = multi_app_with_store(dir.path()).await;
    let root = root_headers(&tok_root);
    let root_json = root_with_json_ct(&tok_root);

    let resp = req(
        &app,
        "PUT",
        "/api/project-team/gamma",
        &root_json,
        r#"{"team":"team:eng"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = req(&app, "DELETE", "/api/project-team/gamma", &root, "").await;
    assert_eq!(resp.status(), StatusCode::NO_CONTENT);

    let set_events = StoreBackend::list_events_by_kind(&*lt.store, "project.team.set", 10)
        .await
        .unwrap();
    assert_eq!(set_events.len(), 1, "恰一条 set 事件：{set_events:?}");
    assert_eq!(set_events[0].actor, "human:root", "actor=操作超管");
    assert_eq!(
        set_events[0].payload,
        serde_json::json!({ "project": "gamma", "team": "team:eng" }),
        "set payload 含 project+team"
    );

    let del_events = StoreBackend::list_events_by_kind(&*lt.store, "project.team.delete", 10)
        .await
        .unwrap();
    assert_eq!(del_events.len(), 1, "恰一条 delete 事件：{del_events:?}");
    assert_eq!(del_events[0].actor, "human:root", "actor=操作超管");
    assert_eq!(
        del_events[0].payload,
        serde_json::json!({ "project": "gamma" }),
        "delete payload 仅 project"
    );
}

// ---- M44 Task 6：UI /project-team 页（超管可视 + set/delete + 303 PRG + XSS + 导航门 + 审计） ----
