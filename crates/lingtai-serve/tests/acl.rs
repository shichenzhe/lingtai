//! M9-T2 scope ACL 管理面集成测试（oneshot 驱动真实 router，与
//! tests/auth_identity.rs 同一断言口径；tempdir 作 data_dir）。
//!
//! 覆盖：REST `/api/acl` 三操作（GET/PUT/DELETE）+ 权限门（非超管 403、
//! 单 token 模式超管可管、无鉴权模式可管——信任态与既有端点口径一致）；
//! UI `/acl` 页（超管列表 + 增改删表单、303 PRG、XSS 转义负向断言、
//! 非超管 403、顶部导航超管可见 / 非超管不可见）。
//! M15 夹具迁移：多用户身份走 `db_backed` + `POST /api/users` 建号
//! （alice 普通 / root 超管），旧 `AuthIdentities::multi` 静态表退役。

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
    let backend = Arc::new(DirectBackend {
        lt: lt.clone(),
        default_scope: "personal:hjx".into(),
        owner: "default".into(),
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
