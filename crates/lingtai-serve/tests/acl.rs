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

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_core::Lingtai;
use lingtai_core::backend::StoreBackend;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::auth::AuthIdentities;
use lingtai_serve::{AppState, build_router_with_identities};
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-m9-bootstrap";

/// 测试数据目录守卫（同 tests/auth_identity.rs：tantivy 收尾线程异步，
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

fn test_state(dir: &Path) -> AppState {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::new(lt.clone(), "personal:hjx", "default"));
    AppState {
        lt,
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:hjx".into(),
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
    }
}

/// 以 bootstrap 超管经 `POST /api/users` 建号取 token（tests/users.rs
/// 同款 helper——生产链路，token 服务端生成一次性可见）。
async fn create_user_via_api(app: &axum::Router, username: &str, is_admin: bool) -> String {
    let resp = req(
        app,
        "POST",
        "/api/users",
        &[
            ("authorization", format!("Bearer {BOOTSTRAP}").as_str()),
            ("content-type", "application/json"),
        ],
        &format!(r#"{{"username":"{username}","is_admin":{is_admin}}}"#),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "bootstrap 建号 {username} 应 201"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    v["token"].as_str().expect("建号响应应含 token").to_string()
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
    let alice = create_user_via_api(&app, "alice", false).await;
    let root = create_user_via_api(&app, "root", true).await;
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

// ---- UI：/acl 页（超管可视 + 增删改 + 303 PRG + XSS 转义 + 导航门） ----

#[tokio::test]
async fn ui_acl_page_super_prg_and_xss_escape() {
    let dir = DataDir::new();
    let (app, _tok_alice, tok_root) = multi_app(dir.path()).await;
    let root_cookie = ("cookie", format!("lingtai_auth={tok_root}"));

    // 空表页：表单在位（set/delete 两个 action），无行
    let resp = req(&app, "GET", "/acl", std::slice::from_ref(&root_cookie), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(html.contains("action=\"/ui/acl/set\""), "增改表单在位");
    assert!(html.contains("name=\"scope\"") && html.contains("name=\"user\""));
    assert!(html.contains("name=\"role\""), "角色选择在位");

    // XSS 正例：scope 是自由文本（合法落行）→ 页面只见转义形，绝无活标签
    let resp = req(
        &app,
        "POST",
        "/ui/acl/set",
        &[
            root_cookie.clone(),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "scope=team%3A%3Cscript%3Ealert%281%29%3C%2Fscript%3E&user=alice&role=reader",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "PRG：303 回 /acl");
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/acl")
    );
    let resp = req(&app, "GET", "/acl", std::slice::from_ref(&root_cookie), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(
        !html.contains("<script>alert(1)</script>"),
        "scope 注入不得以活标签出现"
    );
    assert!(html.contains("&lt;script&gt;"), "scope 应以转义形呈现");

    // XSS 负例：user 字段注入标签 → 白名单直接拒（400 横幅，不落行）
    let resp = req(
        &app,
        "POST",
        "/ui/acl/set",
        &[
            root_cookie.clone(),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "scope=team%3Aeng&user=a%3Cb%3E&role=reader",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "user 白名单外的注入在门口拒下"
    );
    assert!(body_string(resp).await.contains("操作失败"));

    // 非法 role（crafted POST 绕过 select）→ 400 横幅，不落行
    let resp = req(
        &app,
        "POST",
        "/ui/acl/set",
        &[
            root_cookie.clone(),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "scope=team:eng&user=alice&role=owner",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(
        body_string(resp).await.contains("操作失败"),
        "校验失败以横幅呈现"
    );
    let rest = root_headers(&tok_root);
    let resp = req(&app, "GET", "/api/acl", &rest, "").await;
    assert_eq!(
        body_string(resp).await,
        r#"[{"scope":"team:<script>alert(1)</script>","user":"alice","role":"reader"}]"#,
        "非法 role/user 的 POST 不落行；已落行仅一条（XSS scope 行）"
    );

    // 删除（303 PRG）→ 行消失
    let resp = req(
        &app,
        "POST",
        "/ui/acl/delete",
        &[
            root_cookie.clone(),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "scope=team%3A%3Cscript%3Ealert%281%29%3C%2Fscript%3E&user=alice",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(&app, "GET", "/api/acl", &rest, "").await;
    assert_eq!(body_string(resp).await, "[]", "删除后表空");
}

/// UI 权限门：非超管 GET /acl → 403；顶部导航 /acl 链接仅超管可见
/// （无鉴权模式与既有导航同屏可见——信任态）。
#[tokio::test]
async fn ui_acl_gate_and_nav_visibility() {
    let dir = DataDir::new();
    let (app, tok_alice, tok_root) = multi_app(dir.path()).await;

    // 非超管：/acl 403，导航无 /acl 链接
    let resp = req(
        &app,
        "GET",
        "/acl",
        &[("cookie", format!("lingtai_auth={tok_alice}").as_str())],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "GET",
        "/",
        &[("cookie", format!("lingtai_auth={tok_alice}").as_str())],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        !body_string(resp).await.contains("href=\"/acl\""),
        "非超管导航不得出现 /acl 链接"
    );

    // 超管：导航带 /acl 链接（首页与 /acl 页同屏）
    for path in ["/", "/acl"] {
        let resp = req(
            &app,
            "GET",
            path,
            &[("cookie", format!("lingtai_auth={tok_root}").as_str())],
            "",
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            body_string(resp).await.contains("href=\"/acl\""),
            "超管 {path} 导航应含 /acl 链接"
        );
    }

    // 无鉴权模式：导航可见（信任态同既有口径）
    let dir = DataDir::new();
    let app = build_router_with_identities(test_state(dir.path()), None);
    let resp = req::<&str, &str>(&app, "GET", "/", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(body_string(resp).await.contains("href=\"/acl\""));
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
    let alice = create_user_via_api(&app, "alice", false).await;
    let root = create_user_via_api(&app, "root", true).await;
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

    // 校验 400 六负例（project 三 + team 三），均带 {error} 体且不落行
    let bad: [(String, &str); 6] = [
        // project：空白 slug（URL 编码空格 → trim 后空）
        ("/api/project-team/%20".into(), r#"{"team":"team:eng"}"#),
        // project：含冒号（URL 编码）
        ("/api/project-team/a%3Ab".into(), r#"{"team":"team:eng"}"#),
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

/// 超管全链：空表页表格骨架与双表单在位 → XSS 正例（project 自由文本
/// 落行，页面仅见转义形）→ 校验负例 400 横幅不落行 → 正常 set 行回显 →
/// delete 行消失（含 XSS slug 行）。
#[tokio::test]
async fn ui_project_team_page_super_prg_and_xss_escape() {
    let dir = DataDir::new();
    let (app, _tok_alice, tok_root) = multi_app(dir.path()).await;
    let root_cookie = ("cookie", format!("lingtai_auth={tok_root}"));
    let form_ct = (
        "content-type",
        "application/x-www-form-urlencoded".to_string(),
    );

    // 空表页：set 表单 + 空表 meta 在位（表头/删除表单逐行渲染——
    // 空表无行即无，出现断言移至首行落库后）
    let resp = req(
        &app,
        "GET",
        "/project-team",
        std::slice::from_ref(&root_cookie),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(
        html.contains("action=\"/project-team/set\""),
        "set 表单在位"
    );
    assert!(html.contains("name=\"project\"") && html.contains("name=\"team\""));
    assert!(html.contains("暂无归属行"), "空表 meta 在位");

    // XSS 正例：project 是自由文本（合法 slug 落行）→ 页面只见转义形
    let resp = req(
        &app,
        "POST",
        "/project-team/set",
        &[root_cookie.clone(), form_ct.clone()],
        "project=%3Cscript%3Ealert%281%29%3C%2Fscript%3E&team=team%3Aeng",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "PRG：303 回本页");
    assert_eq!(
        resp.headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/project-team")
    );
    let resp = req(
        &app,
        "GET",
        "/project-team",
        std::slice::from_ref(&root_cookie),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(
        !html.contains("<script>alert(1)</script>"),
        "project 注入不得以活标签出现"
    );
    assert!(html.contains("&lt;script&gt;"), "project 应以转义形呈现");
    assert!(html.contains("team:eng"), "行回显 team");
    assert!(
        html.contains("<th>project</th>")
            && html.contains("<th>team</th>")
            && html.contains("<th>modified_at</th>"),
        "表格三列骨架在位"
    );
    assert!(
        html.contains("action=\"/project-team/delete\""),
        "行内删除表单在位（hidden project 为转义形）"
    );

    // XSS 负例：team 非 team:<name> 形态 → 400 横幅，不落行
    let resp = req(
        &app,
        "POST",
        "/project-team/set",
        &[root_cookie.clone(), form_ct.clone()],
        "project=alpha&team=eng",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let html = body_string(resp).await;
    assert!(html.contains("操作失败"), "校验失败以横幅呈现");
    assert!(!html.contains("<td>alpha</td>"), "非法 team 不落行");

    // 正常 set：303 后行出现在页面
    let resp = req(
        &app,
        "POST",
        "/project-team/set",
        &[root_cookie.clone(), form_ct.clone()],
        "project=alpha&team=team%3Aplatform",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(
        &app,
        "GET",
        "/project-team",
        std::slice::from_ref(&root_cookie),
        "",
    )
    .await;
    let html = body_string(resp).await;
    assert!(
        html.contains("<td>alpha</td>") && html.contains("team:platform"),
        "set 后行回显"
    );

    // 删除（303 PRG）→ 行消失
    let resp = req(
        &app,
        "POST",
        "/project-team/delete",
        &[root_cookie.clone(), form_ct.clone()],
        "project=alpha",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(
        &app,
        "GET",
        "/project-team",
        std::slice::from_ref(&root_cookie),
        "",
    )
    .await;
    let html = body_string(resp).await;
    assert!(!html.contains("<td>alpha</td>"), "删除后行消失");

    // XSS 行删除：hidden value 转义呈现、提交按原 slug 命中 → 表空
    let resp = req(
        &app,
        "POST",
        "/project-team/delete",
        &[root_cookie.clone(), form_ct],
        "project=%3Cscript%3Ealert%281%29%3C%2Fscript%3E",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(
        &app,
        "GET",
        "/api/project-team",
        &root_headers(&tok_root),
        "",
    )
    .await;
    assert_eq!(body_string(resp).await, "[]", "XSS 行删除后表空");
}

/// UI 权限门：非超管 GET/POST /project-team → 403；导航 /project-team
/// 链接仅超管可见（无鉴权模式与既有导航同屏可见——信任态）。
#[tokio::test]
async fn ui_project_team_gate_and_nav_visibility() {
    let dir = DataDir::new();
    let (app, tok_alice, tok_root) = multi_app(dir.path()).await;

    // 非超管：GET 403、POST set 403（门在 Form 提取之后、写之前），导航无链接
    let resp = req(
        &app,
        "GET",
        "/project-team",
        &[("cookie", format!("lingtai_auth={tok_alice}").as_str())],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "POST",
        "/project-team/set",
        &[
            ("cookie", format!("lingtai_auth={tok_alice}")),
            (
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            ),
        ],
        "project=alpha&team=team%3Aeng",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    let resp = req(
        &app,
        "GET",
        "/",
        &[("cookie", format!("lingtai_auth={tok_alice}").as_str())],
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        !body_string(resp).await.contains("href=\"/project-team\""),
        "非超管导航不得出现 /project-team 链接"
    );

    // 超管：导航带 /project-team 链接（首页与本页同屏）
    for path in ["/", "/project-team"] {
        let resp = req(
            &app,
            "GET",
            path,
            &[("cookie", format!("lingtai_auth={tok_root}").as_str())],
            "",
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(
            body_string(resp).await.contains("href=\"/project-team\""),
            "超管 {path} 导航应含 /project-team 链接"
        );
    }

    // 无鉴权模式：导航可见（信任态同既有口径）
    let dir = DataDir::new();
    let app = build_router_with_identities(test_state(dir.path()), None);
    let resp = req::<&str, &str>(&app, "GET", "/", &[], "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(body_string(resp).await.contains("href=\"/project-team\""));
}

/// UI 写路径审计：POST set/delete 与 REST 同款事件（kind/payload/actor
/// —— actor=human:<user>，cookie 会话解析为准）。
#[tokio::test]
async fn ui_project_team_audit_events_kind_payload_actor() {
    let dir = DataDir::new();
    let (app, _tok_alice, tok_root, lt) = multi_app_with_store(dir.path()).await;
    let hdrs = [
        ("cookie", format!("lingtai_auth={tok_root}")),
        (
            "content-type",
            "application/x-www-form-urlencoded".to_string(),
        ),
    ];

    let resp = req(
        &app,
        "POST",
        "/project-team/set",
        &hdrs,
        "project=gamma&team=team%3Aeng",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let resp = req(&app, "POST", "/project-team/delete", &hdrs, "project=gamma").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);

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
