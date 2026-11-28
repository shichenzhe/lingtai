//! M15 用户账号库集成测试（oneshot 驱动真实 router；tempdir 作 data_dir；
//! 身份源 = bootstrap 超管 + users 表——`AuthIdentities::db_backed` 生产
//! 形态）。
//!
//! 覆盖面（Task A 简报）：六端点全链（create 201 + token 一次性 / list 无
//! token_hash / reset 旧 token 401 / disable 即失效 / enable 恢复 / delete
//! 级联清理）；token 明文永不落库（直查 users 表断言只有 sha256 hex）；
//! 最后超管锁死三动作拒绝；权限门（非超管 403 / 未认证 401 全六端点）；
//! 五类审计事件（actor=操作超管，payload 含 username 不含 token）；
//! 三通道经 DB 解析不变（Bearer / X-Lingtai-Token / cookie）。
//! users DAO 的双后端（PG）等价在 lingtai-core 参数化用例锁定，此处
//! sqlite 走生产全链。

mod common;

use common::{authed_test_app, ldap_test_app};
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_serve::LdapCfg;
use lingtai_serve::ldap::MockVerifier;
use tower::ServiceExt;

/// bootstrap 超管 token（[server] auth_token 的等价入参）。
const BOOTSTRAP: &str = "tok-m15-bootstrap";
/// 既有用户身份探针用的固定端点路径。
const PROBE: &str = "/api/index";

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

// 生产形态 fixture 自 M22（spec §12.18 R-M22-5）公共化：
// tests/common/mod.rs `authed_test_app`（本文件 bootstrap token = BOOTSTRAP；
// tests/serve.rs 同源消费）。

/// 任意 method + 头（owned，免生命周期纠缠）+ body 的请求。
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

async fn bearer(
    app: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    // JSON body 请求补 content-type（axum Json 提取器要求；空 body 的
    // POST 不带即可）
    let mut headers = vec![("authorization".to_string(), format!("Bearer {token}"))];
    if !body.is_empty() {
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }
    req(app, method, uri, &headers, body).await
}

/// **M15 多用户测试夹具 helper（控制器裁定：Task B 复用到全部既有夹具
/// 迁移）**：起 serve（真实 router）后，以 bootstrap 超管 token 调
/// `POST /api/users` 建号拿 token——生产同一条链路（服务端生成、明文只
/// 在响应一次性可见）。返回 `(app 同源的) token`。
async fn create_user_via_api(app: &axum::Router, username: &str, is_admin: bool) -> String {
    let resp = bearer(
        app,
        BOOTSTRAP,
        "POST",
        "/api/users",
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

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn body_string(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// 页面里挖首个 64 位 hex 串（建号/重置响应的 token 一次性横幅）。
fn extract_token_hex(html: &str) -> String {
    let mut run = String::new();
    for c in html.chars().chain([' ']) {
        if c.is_ascii_hexdigit() && c.is_ascii_lowercase() || c.is_ascii_digit() {
            run.push(c);
            if run.len() == 64 {
                return run;
            }
        } else {
            run.clear();
        }
    }
    panic!(
        "页面未找到 64 位 hex token：{}",
        &html[..html.len().min(400)]
    );
}

/// UI cookie 通道头（bootstrap 超管）。
fn ui_root() -> Vec<(String, String)> {
    vec![("cookie".to_string(), format!("lingtai_auth={BOOTSTRAP}"))]
}

/// UI 表单 POST 头（cookie + form content-type）。
fn ui_root_form() -> Vec<(String, String)> {
    vec![
        ("cookie".to_string(), format!("lingtai_auth={BOOTSTRAP}")),
        (
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
    ]
}

// ---- UI /users 管理页（Task B；零 JS、token 一次性显示、PRG） ----

/// 页面骨架（列表四列 + 建号表单 + 行内操作）；建号经表单 → token
/// **仅此一次**显示（再 GET 不出现）且可用；重置同理（旧 token 401）；
/// 禁用/启用/删除走 303 PRG，状态列如实反映。
#[tokio::test]
async fn users_ui_page_create_reset_and_token_shown_once() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // GET：列表 + 建号表单在位
    let resp = req(&app, "GET", "/users", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(html.contains("action=\"/ui/users/create\""), "建号表单在位");
    assert!(html.contains("name=\"username\"") && html.contains("name=\"is_admin\""));
    assert!(html.contains("暂无账号"), "空表提示");

    // 表单建号（普通用户，不勾 is_admin）→ 200 响应页一次性显示 token
    let resp = req(
        &app,
        "POST",
        "/ui/users/create",
        &ui_root_form(),
        "username=bob",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "建号成功以 200 页回显 token");
    let html = body_string(resp).await;
    assert!(html.contains("仅此一次"), "明示一次性：{html:.200}");
    let tok = extract_token_hex(&html);
    assert_eq!(tok.len(), 64, "服务端生成 64 hex");
    assert_eq!(
        bearer(&app, &tok, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "token 可用（普通用户过认证门）"
    );

    // 再 GET：token 不再出现；bob 行在列表（角色列呈现）
    let resp = req(&app, "GET", "/users", &ui_root(), "").await;
    let html = body_string(resp).await;
    assert!(!html.contains(&tok), "token 仅此一次可见");
    assert!(html.contains("bob"));
    assert!(html.contains("普通"), "is_admin=false → 角色列呈现");

    // 重置经表单 → 新 token 一次性显示；旧 token 即 401
    let resp = req(
        &app,
        "POST",
        "/ui/users/bob/reset-token",
        &ui_root_form(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(html.contains("仅此一次"));
    let tok2 = extract_token_hex(&html);
    assert_ne!(tok2, tok, "重置必须换新 token");
    assert_eq!(
        bearer(&app, &tok, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "旧 token 重置后即 401"
    );

    // 禁用 → 303 PRG 回 /users；状态列反映；凭证失效
    let resp = req(&app, "POST", "/ui/users/bob/disable", &ui_root_form(), "").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        resp.headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/users")
    );
    let html = body_string(req(&app, "GET", "/users", &ui_root(), "").await).await;
    assert!(html.contains("已禁用"), "状态列反映禁用：{html:.200}");
    assert_eq!(
        bearer(&app, &tok2, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "禁用即凭证失效"
    );
    // 已禁行给启用按钮（不给重复禁用）
    assert!(html.contains("/ui/users/bob/enable"), "启用入口在位");
    assert!(!html.contains("/ui/users/bob/disable"), "禁用入口退场");

    // 启用 → 303；凭证恢复
    let resp = req(&app, "POST", "/ui/users/bob/enable", &ui_root_form(), "").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        bearer(&app, &tok2, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "enable 恢复认证"
    );

    // 删除 → 303；列表不再含 bob
    let resp = req(&app, "POST", "/ui/users/bob/delete", &ui_root_form(), "").await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let html = body_string(req(&app, "GET", "/users", &ui_root(), "").await).await;
    assert!(!html.contains("/ui/users/bob/"), "行随删消失");
}

/// 权限门 + 导航可见性 + 未认证 302 + XSS 转义 + 锁死横幅（UI 面同判）。
#[tokio::test]
async fn users_ui_gate_nav_xss_and_lock_banner() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let user_tok = create_user_via_api(&app, "norman", false).await;
    let user_cookie = vec![("cookie".to_string(), format!("lingtai_auth={user_tok}"))];
    let user_form = vec![
        ("cookie".to_string(), format!("lingtai_auth={user_tok}")),
        (
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
    ];

    // 非超管：GET + 五 POST 全 403（HTML 面）
    let targets: [(&str, &str, &str); 6] = [
        ("GET", "/users", ""),
        ("POST", "/ui/users/create", "username=eve"),
        ("POST", "/ui/users/norman/reset-token", ""),
        ("POST", "/ui/users/norman/disable", ""),
        ("POST", "/ui/users/norman/enable", ""),
        ("POST", "/ui/users/norman/delete", ""),
    ];
    for (method, uri, body) in targets {
        let headers = if method == "GET" {
            &user_cookie
        } else {
            &user_form
        };
        let resp = req(&app, method, uri, headers, body).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "非超管 {method} {uri} 应 403"
        );
    }

    // 导航：非超管无 /users 入口；超管有（与 /acl 同屏）
    let html = body_string(req(&app, "GET", "/", &user_cookie, "").await).await;
    assert!(
        !html.contains("href=\"/users\""),
        "非超管导航不得出现 /users"
    );
    let html = body_string(req(&app, "GET", "/users", &ui_root(), "").await).await;
    assert!(html.contains("href=\"/users\""), "超管导航含 /users");
    assert!(html.contains("href=\"/acl\""), "超管导航仍含 /acl");

    // 未认证（鉴权开态中间件）：UI GET → 302 /login
    let resp = req(&app, "GET", "/users", &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);

    // XSS：crafted 建号 username 带标签 → 白名单 400 横幅，无活标签
    let resp = req(
        &app,
        "POST",
        "/ui/users/create",
        &ui_root_form(),
        "username=%3Cscript%3Ealert%281%29%3C%2Fscript%3E",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let html = body_string(resp).await;
    assert!(
        !html.contains("<script>alert(1)</script>"),
        "注入不得以活标签出现"
    );
    assert!(html.contains("操作失败"), "校验失败以横幅呈现");

    // 最后超管锁死（UI 面）：唯一 is_admin 行禁用 → 409 横幅（非 303）
    let _root = create_user_via_api(&app, "root", true).await;
    let resp = req(&app, "POST", "/ui/users/root/disable", &ui_root_form(), "").await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "唯一超管禁用 409 横幅");
    let html = body_string(resp).await;
    assert!(html.contains("操作失败"), "横幅形态");
    assert!(html.contains("root"), "行仍在列表（拒绝无副作用）");
    // 缺用户：404 横幅
    let resp = req(&app, "POST", "/ui/users/ghost/disable", &ui_root_form(), "").await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// ---- 六端点全链 + token 明文永不落库 ----

/// 建号 → 三通道可用；list 无 token_hash；reset 旧 token 401 新 token
/// 可用；disable 即 401；enable 恢复；delete 物理删。直查 users 表断言
/// 只存 sha256 hex（明文 token、甚至其片段都不在库）。
#[tokio::test]
async fn users_lifecycle_and_plaintext_never_stored() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    // 建号：201 + {username, token}（token 一次性）
    let tok_alice = create_user_via_api(&app, "alice", false).await;
    assert_eq!(tok_alice.len(), 64, "服务端生成 64 位 hex token");
    assert!(
        tok_alice.bytes().all(|b| b.is_ascii_hexdigit()),
        "hex 形态：{tok_alice}"
    );
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    assert_eq!(
        v,
        serde_json::json!([{
            "username": "alice",
            "is_admin": false,
            "created_at": v[0]["created_at"].as_str().unwrap(),
            "disabled_at": null,
        }]),
        "列表：username/is_admin/created_at/disabled_at，无 token_hash 字段"
    );

    // 用户 token 三通道解析（DB 身份源，R-M15 认证路径）
    for (k, val) in [
        ("authorization", format!("Bearer {tok_alice}")),
        ("x-lingtai-token", tok_alice.clone()),
        ("cookie", format!("lingtai_auth={tok_alice}")),
    ] {
        assert_eq!(
            req(&app, "GET", "/", &[(k.to_string(), val.clone())], "")
                .await
                .status(),
            StatusCode::OK,
            "用户 token 经 {k} 通道应通过（身份源=users 表）"
        );
    }
    // ?token= 换 cookie：换得的是呈递的那枚（用户自己的）
    let resp = req(&app, "GET", &format!("/?token={tok_alice}"), &[], "").await;
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(
        resp.headers()
            .get(header::SET_COOKIE)
            .and_then(|v| v.to_str().ok()),
        Some(format!("lingtai_auth={tok_alice}; HttpOnly; SameSite=Lax; Path=/").as_str()),
        "Set-Cookie 下发用户 token"
    );

    // token 明文永不落库：直查 user_tokens 表（M50 v16 起 hash 迁此）——
    // token_hash == sha256(token)，且任何列都不含明文（整串/片段）
    let expect_hash = {
        use sha2::Digest as _;
        let d = sha2::Sha256::digest(tok_alice.as_bytes());
        d.iter().fold(String::new(), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        })
    };
    {
        let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
        let (hash,): (String,) = conn
            .query_row(
                "SELECT token_hash FROM user_tokens WHERE username = 'alice'",
                [],
                |r| Ok((r.get(0)?,)),
            )
            .unwrap();
        assert_eq!(hash, expect_hash, "库里只存 sha256(token) hex");
        // 明文不出现：令牌表全表扫每行每列（v16 起 hash 在 user_tokens，
        // users 表已无 token_hash 列——列已删本身即更强保证）
        let mut stmt = conn
            .prepare("SELECT username, token_hash, label FROM user_tokens")
            .unwrap();
        let mut rows = stmt.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            for i in 0..3 {
                let v: String = r.get(i).unwrap();
                assert!(
                    !v.contains(&tok_alice),
                    "user_tokens 表任何列不得含 token 明文（列 {i} 命中）"
                );
            }
        }
        // users 表无 token_hash 列（v16 去列——PRAGMA 断言）
        let mut stmt = conn.prepare("PRAGMA table_info(users)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            !cols.contains(&"token_hash".to_string()),
            "users 表已无 token_hash 列（v16）"
        );
    }

    // reset：旧 token 401、新 token 可用；响应一次性返回新 token
    let old = tok_alice.clone();
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/users/alice/reset-token", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["username"], "alice");
    let new_tok = v["token"].as_str().unwrap().to_string();
    assert_ne!(new_tok, old, "重置必须换新 token");
    assert_eq!(
        bearer(&app, &old, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "旧 token 重置后即 401"
    );
    assert_eq!(
        bearer(&app, &new_tok, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "新 token 可用"
    );

    // disable：认证即时失效（disabled_at IS NULL 过滤）
    assert_eq!(
        bearer(&app, BOOTSTRAP, "POST", "/api/users/alice/disable", "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        bearer(&app, &new_tok, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "禁用即凭证失效"
    );
    // 列表可见禁用态（disabled_at 非 null）
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    assert!(
        v[0]["disabled_at"].as_str().is_some(),
        "list 反映禁用态：{v}"
    );

    // enable：恢复认证（锁死保护的例外路径）
    assert_eq!(
        bearer(&app, BOOTSTRAP, "POST", "/api/users/alice/enable", "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        bearer(&app, &new_tok, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "enable 恢复认证"
    );

    // delete：204 物理删；再查 404
    assert_eq!(
        bearer(&app, BOOTSTRAP, "DELETE", "/api/users/alice", "")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    assert_eq!(v, serde_json::json!([]), "物理删后列表为空");
    assert_eq!(
        bearer(&app, BOOTSTRAP, "POST", "/api/users/alice/disable", "")
            .await
            .status(),
        StatusCode::NOT_FOUND,
        "删后操作 404"
    );
    // 审计事件随链路落全（见独立用例断言 payload 形状）
    let kinds: Vec<String> =
        lingtai_core::backend::StoreBackend::list_recent_events(&*lt.store, 20)
            .await
            .unwrap()
            .into_iter()
            .map(|(_id, kind, _actor, _at)| kind)
            .collect();
    for k in [
        "user.created",
        "user.token_reset",
        "user.disabled",
        "user.enabled",
        "user.deleted",
    ] {
        assert!(kinds.contains(&k.to_string()), "缺审计事件 {k}：{kinds:?}");
    }
}

// ---- 审计事件：actor=操作超管；payload 含 username 不含 token ----

#[tokio::test]
async fn user_audit_events_actor_and_payload_shape() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok = create_user_via_api(&app, "bob", false).await;
    bearer(&app, BOOTSTRAP, "POST", "/api/users/bob/reset-token", "").await;
    bearer(&app, BOOTSTRAP, "DELETE", "/api/users/bob", "").await;

    let payloads = lingtai_core::backend::StoreBackend::latest_event_payloads(
        &*lt.store,
        &[
            "user.created".to_string(),
            "user.token_reset".to_string(),
            "user.deleted".to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(payloads.len(), 3);
    for (kind, payload) in &payloads {
        let p = payload.as_ref().expect("{kind} 应有 payload");
        assert_eq!(p["username"], "bob", "{kind} payload 含目标 username");
        assert!(
            p.get("token").is_none() && p.get("token_hash").is_none(),
            "{kind} payload 不得含 token/hash"
        );
        assert!(
            !p.to_string().contains(&tok),
            "{kind} payload 不得含 token 明文"
        );
    }
    // actor：bootstrap 操作者 = human:default
    let events = lingtai_core::backend::StoreBackend::list_recent_events(&*lt.store, 10)
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .all(|(_id, _kind, actor, _at)| actor == "human:default"),
        "审计 actor 应为操作超管 human:default：{events:?}"
    );
}

// ---- 最后超管锁死（R-M15-4）：disable/delete 拒绝、enable/reset 放行 ----

#[tokio::test]
async fn last_admin_lock_rejects_disable_and_delete() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _admin_tok = create_user_via_api(&app, "root", true).await;

    // 唯一超管行：disable / delete 均 409，且不产生副作用
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/users/root/disable", "").await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "最后超管 disable 拒绝");
    let resp = bearer(&app, BOOTSTRAP, "DELETE", "/api/users/root", "").await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "最后超管 delete 拒绝");
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    assert_eq!(v[0]["username"], "root");
    assert_eq!(
        v[0]["disabled_at"],
        serde_json::json!(null),
        "disable 被拒无副作用"
    );
    // reset 不是移除路径：恒允许
    assert_eq!(
        bearer(&app, BOOTSTRAP, "POST", "/api/users/root/reset-token", "")
            .await
            .status(),
        StatusCode::OK
    );

    // 普通用户不受锁死约束（超管 root 仍在账）
    let _ = create_user_via_api(&app, "alice", false).await;
    assert_eq!(
        bearer(&app, BOOTSTRAP, "POST", "/api/users/alice/disable", "")
            .await
            .status(),
        StatusCode::OK,
        "普通用户可禁用"
    );

    // 第二超管加入：禁 root 放行；删 root2 放行（锁死计数含禁用的超管行
    // ——root 的 is_admin 行仍在账，不因 disabled 出账）
    let _second = create_user_via_api(&app, "root2", true).await;
    assert_eq!(
        bearer(&app, BOOTSTRAP, "POST", "/api/users/root/disable", "")
            .await
            .status(),
        StatusCode::OK,
        "有第二超管在账时可禁 root"
    );
    assert_eq!(
        bearer(&app, BOOTSTRAP, "DELETE", "/api/users/root2", "")
            .await
            .status(),
        StatusCode::NO_CONTENT,
        "root 的 is_admin 行仍在账 → 删 root2 不触锁死"
    );

    // root 成唯一（已禁用）超管行：delete 409；enable 是恢复路径恒放行
    assert_eq!(
        bearer(&app, BOOTSTRAP, "DELETE", "/api/users/root", "")
            .await
            .status(),
        StatusCode::CONFLICT,
        "唯一超管行（虽已禁用）仍不可删"
    );
    assert_eq!(
        bearer(&app, BOOTSTRAP, "POST", "/api/users/root/enable", "")
            .await
            .status(),
        StatusCode::OK,
        "enable 是锁死例外（恢复路径）"
    );
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    let root_row = v
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "root")
        .unwrap();
    assert_eq!(
        root_row["disabled_at"],
        serde_json::json!(null),
        "已重新启用"
    );
}

// ---- 权限门：非超管 403 / 未认证 401（六端点全量） ----

#[tokio::test]
async fn users_endpoints_gates_non_super_403_and_unauthenticated_401() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    // 门判定用户 norman 与路径目标 alice 分离——超管在循环里的 reset 等
    // 操作会轮换目标 token，不得波及持证探针用户
    let user_tok = create_user_via_api(&app, "norman", false).await;

    let targets: [(&str, &str, &str); 6] = [
        ("GET", "/api/users", ""),
        ("POST", "/api/users", r#"{"username":"eve"}"#),
        ("POST", "/api/users/alice/reset-token", ""),
        ("POST", "/api/users/alice/disable", ""),
        ("POST", "/api/users/alice/enable", ""),
        ("DELETE", "/api/users/alice", ""),
    ];
    for (method, uri, body) in targets {
        // 未认证 → 401（bootstrap 模式中间件拒）
        assert_eq!(
            req(&app, method, uri, &[], body).await.status(),
            StatusCode::UNAUTHORIZED,
            "未认证 {method} {uri} 应 401"
        );
        // 非超管（users 表普通用户）→ 403
        assert_eq!(
            bearer(&app, &user_tok, method, uri, body).await.status(),
            StatusCode::FORBIDDEN,
            "非超管 {method} {uri} 应 403"
        );
        // 超管可达（不逐一断言 2xx 形状——成功路径已在上文用例锁定；
        // 此处只验门放行：不出现 401/403）
        let st = bearer(&app, BOOTSTRAP, method, uri, body).await.status();
        assert!(
            st != StatusCode::UNAUTHORIZED && st != StatusCode::FORBIDDEN,
            "超管 {method} {uri} 应过权限门（got {st}）"
        );
    }
}

// ---- 入参校验：同名 409 / 白名单 400 / 保留名 400 / 缺用户 404 ----

#[tokio::test]
async fn users_create_validation_and_missing_user_404() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _ = create_user_via_api(&app, "alice", false).await;

    // 同名 → 409
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        r#"{"username":"alice"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT);
    let v = json_body(resp).await;
    assert!(v["error"].as_str().unwrap().contains("alice"));

    // username 白名单外 → 400（大写/冒号/空格/超长）
    for bad in ["Alice", "a:b", "a b", &"x".repeat(33)] {
        let resp = bearer(
            &app,
            BOOTSTRAP,
            "POST",
            "/api/users",
            &format!(r#"{{"username":"{bad}"}}"#),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{bad} 应 400");
    }
    // 保留名 "default"（bootstrap 超管身份）→ 400
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/users",
        r#"{"username":"default"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "保留名应 400");
    let v = json_body(resp).await;
    assert!(
        v["error"].as_str().unwrap().contains("保留名"),
        "文案应指明保留名：{v}"
    );

    // 缺用户：reset/disable/enable/delete → 404
    for uri in [
        "/api/users/ghost/reset-token",
        "/api/users/ghost/disable",
        "/api/users/ghost/enable",
    ] {
        assert_eq!(
            bearer(&app, BOOTSTRAP, "POST", uri, "").await.status(),
            StatusCode::NOT_FOUND,
            "{uri} 缺用户应 404"
        );
    }
    assert_eq!(
        bearer(&app, BOOTSTRAP, "DELETE", "/api/users/ghost", "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

// ---- 级联清理（R-M15-5）：scope_acl 同名行随删、他人行与 memories 不动 ----

#[tokio::test]
async fn users_delete_cascades_scope_acl_only_same_user_rows() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _ = create_user_via_api(&app, "alice", false).await;

    // alice 两行 + bob 一行 ACL
    for (scope, user, role) in [
        ("team:eng", "alice", "writer"),
        ("team:ops", "alice", "reader"),
        ("team:eng", "bob", "admin"),
    ] {
        let resp = bearer(
            &app,
            BOOTSTRAP,
            "PUT",
            &format!("/api/acl/{scope}"),
            &format!(r#"{{"user":"{user}","role":"{role}"}}"#),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
    }
    // alice 的 personal 库落一条记忆（软数据）
    let m = lingtai_core::backend::StoreBackend::add_memory(
        &*lt.store,
        &lingtai_core::model::NewMemory {
            type_: lingtai_core::model::MemoryType::Semantic,
            scope: "personal:alice".into(),
            title: Some("级联锚点".into()),
            body: "delete 用户后本条仍在".into(),
            confidence: 0.5,
            status: lingtai_core::model::MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
        },
    )
    .await
    .unwrap();

    assert_eq!(
        bearer(&app, BOOTSTRAP, "DELETE", "/api/users/alice", "")
            .await
            .status(),
        StatusCode::NO_CONTENT
    );
    let acl = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/acl", "").await).await;
    assert_eq!(
        acl,
        serde_json::json!([{ "scope": "team:eng", "user": "bob", "role": "admin" }]),
        "alice 的 ACL 行级联清理，bob 行保留"
    );
    assert!(
        lingtai_core::backend::StoreBackend::get_memory(&*lt.store, &m.id)
            .await
            .unwrap()
            .is_some(),
        "memories 软数据不动（R-M15-5）"
    );
}

// ---- M50 Task 5：PATCH /api/users/{u} is_admin（仅超管；R-M50-I3 单语句锁死） ----

/// 提升/降级成功回显（精确两键形状）+ 列表反映 + 缺用户 404 + 最后超管
/// 自降 409 且 DB 未变 + 第二超管入账后锁死解除。
#[tokio::test]
async fn users_patch_is_admin_promote_demote_missing_and_last_admin_lock() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _root_tok = create_user_via_api(&app, "root", true).await;
    let _alice_tok = create_user_via_api(&app, "alice", false).await;

    // 提升：200 + {username, is_admin} 回显（两键之外无余字段）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/users/alice",
        r#"{"is_admin":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "提升应 200");
    assert_eq!(
        json_body(resp).await,
        serde_json::json!({ "username": "alice", "is_admin": true }),
        "响应回显 {{username, is_admin}}"
    );

    // 管理面读路径同源反映
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    let alice = v
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "alice")
        .unwrap();
    assert_eq!(alice["is_admin"], serde_json::json!(true), "列表反映提升");

    // 降级（root 仍在账——非最后超管）：200 + 回显
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/users/alice",
        r#"{"is_admin":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "降级应 200");
    assert_eq!(
        json_body(resp).await,
        serde_json::json!({ "username": "alice", "is_admin": false })
    );

    // 缺用户：404
    assert_eq!(
        bearer(
            &app,
            BOOTSTRAP,
            "PATCH",
            "/api/users/ghost",
            r#"{"is_admin":true}"#,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND,
        "缺用户 PATCH 应 404"
    );

    // 最后超管自降：409 且 DB 未变（alice 已降回——root 成唯一超管行；
    // bootstrap "default" 是配置身份不入 users 表，不参与锁死计数）
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/users/root",
        r#"{"is_admin":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "最后超管自降拒绝");
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    let root = v
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "root")
        .unwrap();
    assert_eq!(
        root["is_admin"],
        serde_json::json!(true),
        "拒绝无副作用（DB 未变）"
    );

    // 第二超管入账后降 root 放行（锁死解除——enable/disable 同族语义）
    let _second = create_user_via_api(&app, "root2", true).await;
    assert_eq!(
        bearer(
            &app,
            BOOTSTRAP,
            "PATCH",
            "/api/users/root",
            r#"{"is_admin":false}"#,
        )
        .await
        .status(),
        StatusCode::OK,
        "有第二超管在账时可降级"
    );
}

/// 权限门与审计形状：非超管 403 / 未认证 401；`user.role_changed`
/// payload = {username, is_admin}（无 token 面）；actor = 操作超管；
/// 409 拒绝不落审计事件。
#[tokio::test]
async fn users_patch_is_admin_gates_and_audit_shape() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _root_tok = create_user_via_api(&app, "root", true).await;
    let user_tok = create_user_via_api(&app, "norman", false).await;

    // 未认证 → 401（鉴权开态中间件拒）
    assert_eq!(
        req(
            &app,
            "PATCH",
            "/api/users/norman",
            &[],
            r#"{"is_admin":true}"#
        )
        .await
        .status(),
        StatusCode::UNAUTHORIZED
    );
    // 非超管 → 403
    assert_eq!(
        bearer(
            &app,
            &user_tok,
            "PATCH",
            "/api/users/norman",
            r#"{"is_admin":true}"#,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 超管两发生效（root 在账不触锁死）；再发一发 409（root 自降）
    bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/users/norman",
        r#"{"is_admin":true}"#,
    )
    .await;
    bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/users/norman",
        r#"{"is_admin":false}"#,
    )
    .await;
    bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        "/api/users/root",
        r#"{"is_admin":false}"#,
    )
    .await;

    let events = lingtai_core::backend::StoreBackend::list_events_by_kind(
        &*lt.store,
        "user.role_changed",
        10,
    )
    .await
    .unwrap();
    assert_eq!(
        events.len(),
        2,
        "两发生效事件（409 拒绝不落审计）：{events:?}"
    );
    // at 降序（id 升序次序）→ 首条是后发的降级
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "username": "norman", "is_admin": false }),
        "降级事件 payload = username + is_admin"
    );
    assert_eq!(
        events[1].payload,
        serde_json::json!({ "username": "norman", "is_admin": true }),
        "提升事件 payload = username + is_admin"
    );
    for e in &events {
        assert_eq!(e.actor, "human:default", "actor = 操作超管");
        assert!(
            e.payload.get("token").is_none() && e.payload.get("token_hash").is_none(),
            "payload 不得含 token/hash 面"
        );
    }
}

// ---- bootstrap 通道零漂移（R-M15-2）：恒超管 default、常量时间比较路径 ----

#[tokio::test]
async fn bootstrap_channel_still_super_and_multitenancy_via_db() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    // bootstrap：超管旁路（可管 ACL/users），user "default"
    assert_eq!(
        bearer(&app, BOOTSTRAP, "GET", "/api/users", "")
            .await
            .status(),
        StatusCode::OK
    );
    // /mcp 普通用户直连可用（M76 R-M76-4：M9-T4 门退役——工具层身份
    // 钳制护持，DB 身份源语义不变；accept 头为 streamable http 协议
    // 必需——原 403 门在协议层之前拦截故此前不需要）
    let tok = create_user_via_api(&app, "alice", false).await;
    let mcp_init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    let resp = req(
        &app,
        "POST",
        "/mcp",
        &[
            ("authorization".to_string(), format!("Bearer {tok}")),
            ("content-type".to_string(), "application/json".to_string()),
            (
                "accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
        ],
        mcp_init,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "普通用户直挂 /mcp 可用（M9-T4 门退役，被钳制）"
    );
    // bootstrap 直挂 /mcp 过身份门（超管）
    let resp = req(
        &app,
        "POST",
        "/mcp",
        &[
            ("authorization".to_string(), format!("Bearer {BOOTSTRAP}")),
            ("content-type".to_string(), "application/json".to_string()),
            (
                "accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
        ],
        mcp_init,
    )
    .await;
    assert_ne!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "超管直挂 /mcp 不被 403"
    );
}

// ---- M50 Task 6：tokens 列表/单枚吊销 + reset 全量换发 + label clamp ----

/// sha256 hex（DAO 直发第二枚 token 的入参形态——与库内存储口径一致）。
fn sha256_hex_of(s: &str) -> String {
    use sha2::Digest as _;
    let d = sha2::Sha256::digest(s.as_bytes());
    d.iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write as _;
        let _ = write!(acc, "{b:02x}");
        acc
    })
}

/// 双 token 全链：列表（id 升序、恰三键无 hash 面）/ 吊销单枚另一枚照常 /
/// 幂等 204 / username 定域（跨用户吊销 = 无操作）/ reset 旧枚全失效新枚
/// 可用且列表收口单条 "reset" / 缺用户两形态 404。
#[tokio::test]
async fn users_tokens_list_revoke_idempotent_and_reset_semantics() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_a = create_user_via_api(&app, "alice", false).await;
    let _bob_tok = create_user_via_api(&app, "bob", false).await;
    // 第二枚经 DAO 直发（REST 无签发面——login 管道的签发在 ldap_login.rs 锁）
    let tok_b = "b".repeat(64);
    let id_b = lingtai_core::backend::StoreBackend::issue_token(
        &*lt.store,
        "alice",
        &sha256_hex_of(&tok_b),
        "login",
        None,
    )
    .await
    .unwrap();

    // 列表：两枚 id 升序（签发序）；首枚 label="created"（建号原子首枚）、
    // 次枚 "login"；每行恰 {id, label, created_at} 三键——无 hash 面
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users/alice/tokens", "").await).await;
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 2, "双 token 并存：{v}");
    let id_a = arr[0]["id"].as_i64().unwrap();
    assert!(id_a < id_b, "id 升序（签发序）");
    assert_eq!(arr[0]["label"], serde_json::json!("created"));
    assert_eq!(arr[1]["label"], serde_json::json!("login"));
    assert_eq!(arr[1]["id"], serde_json::json!(id_b));
    for t in arr {
        let mut keys: Vec<&str> = t.as_object().unwrap().keys().map(|s| s.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["created_at", "id", "label"],
            "恰三键——无 token/hash 面"
        );
        assert!(
            t["created_at"].as_str().is_some_and(|s| !s.is_empty()),
            "created_at 非空"
        );
    }
    // 两枚都活着（认证面）
    assert_eq!(
        bearer(&app, &tok_a, "GET", PROBE, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        bearer(&app, &tok_b, "GET", PROBE, "").await.status(),
        StatusCode::OK
    );

    // 吊销首枚：204；tok_a 即 401、tok_b 照常（多 token 互不踢）
    assert_eq!(
        bearer(
            &app,
            BOOTSTRAP,
            "DELETE",
            &format!("/api/users/alice/tokens/{id_a}"),
            ""
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        bearer(&app, &tok_a, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "被吊销枚即 401"
    );
    assert_eq!(
        bearer(&app, &tok_b, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "另一枚照常"
    );

    // 幂等：再删同一 id → 204（行不存在再删 = 无操作）
    assert_eq!(
        bearer(
            &app,
            BOOTSTRAP,
            "DELETE",
            &format!("/api/users/alice/tokens/{id_a}"),
            ""
        )
        .await
        .status(),
        StatusCode::NO_CONTENT,
        "幂等再删 204"
    );

    // username 定域：拿 bob 名下不存在的 id 删 → 204 无操作（不可跨用户
    // 吊销他人令牌——DAO WHERE 双键）
    assert_eq!(
        bearer(
            &app,
            BOOTSTRAP,
            "DELETE",
            &format!("/api/users/bob/tokens/{id_b}"),
            ""
        )
        .await
        .status(),
        StatusCode::NO_CONTENT,
        "跨用户吊销 = 无操作"
    );
    assert_eq!(
        bearer(&app, &tok_b, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "alice 的枚不受 bob 名下吊销影响"
    );

    // reset（语义微调收口）：旧枚全失效（「重置 = 核弹」）、新枚可用；
    // 列表收口单条 label="reset"
    let resp = bearer(&app, BOOTSTRAP, "POST", "/api/users/alice/reset-token", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["username"], "alice");
    let tok_new = v["token"].as_str().unwrap().to_string();
    assert_eq!(
        bearer(&app, &tok_b, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "reset 后旧枚全失效"
    );
    assert_eq!(
        bearer(&app, &tok_new, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "新枚可用"
    );
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users/alice/tokens", "").await).await;
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 1, "reset 后列表收口单条：{v}");
    assert_eq!(arr[0]["label"], serde_json::json!("reset"));

    // 缺用户：GET / DELETE 两形态 404
    assert_eq!(
        bearer(&app, BOOTSTRAP, "GET", "/api/users/ghost/tokens", "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        bearer(&app, BOOTSTRAP, "DELETE", "/api/users/ghost/tokens/1", "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

/// 权限门与审计形状：两端点非超管 403 / 未认证 401；`user.token_revoked`
/// payload = {username, id}（actor = 操作超管；无 token 面）；幂等再删
/// 不重复记事件。
#[tokio::test]
async fn users_tokens_gates_and_revoked_audit_shape() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_a = create_user_via_api(&app, "alice", false).await;
    let user_tok = create_user_via_api(&app, "norman", false).await;

    // 未认证 401 / 非超管 403（两端点）
    for (method, uri) in [
        ("GET", "/api/users/alice/tokens"),
        ("DELETE", "/api/users/alice/tokens/1"),
    ] {
        assert_eq!(
            req(&app, method, uri, &[], "").await.status(),
            StatusCode::UNAUTHORIZED,
            "未认证 {method} {uri} 应 401"
        );
        assert_eq!(
            bearer(&app, &user_tok, method, uri, "").await.status(),
            StatusCode::FORBIDDEN,
            "非超管 {method} {uri} 应 403"
        );
    }

    // 审计：实际吊销一发落事件；幂等再删不重复记
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users/alice/tokens", "").await).await;
    let id = v[0]["id"].as_i64().unwrap();
    bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        &format!("/api/users/alice/tokens/{id}"),
        "",
    )
    .await;
    bearer(
        &app,
        BOOTSTRAP,
        "DELETE",
        &format!("/api/users/alice/tokens/{id}"),
        "",
    )
    .await;

    let events = lingtai_core::backend::StoreBackend::list_events_by_kind(
        &*lt.store,
        "user.token_revoked",
        10,
    )
    .await
    .unwrap();
    assert_eq!(
        events.len(),
        1,
        "实际吊销一发；幂等再删不重复记审计：{events:?}"
    );
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "username": "alice", "id": id }),
        "payload = username + id"
    );
    assert_eq!(events[0].actor, "human:default", "actor = 操作超管");
    assert!(
        !events[0].payload.to_string().contains(&tok_a),
        "payload 不得含 token 明文"
    );
}

/// label clamp（128 字符，审查带下小修）：超长截断——审计事件与
/// user_tokens 行都吃 clamp 后的值（既有用户分支：请求 label 进行与事件）。
#[tokio::test]
async fn login_label_clamped_to_128_chars() {
    let dir = DataDir::new();
    let mock = Arc::new(MockVerifier::new());
    let ldap = LdapCfg {
        url: "ldap://ldap.example.com:389".into(),
        dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
        ..LdapCfg::default()
    };
    let (app, lt) = ldap_test_app(dir.path(), BOOTSTRAP, ldap, Arc::clone(&mock));
    // 管理员预建号（首枚 label="created"）→ login 走「既有用户发 token」
    // 分支：请求 label 进 user_tokens 行与审计（JIT 分支首枚 label 固定
    // "created"，不吃请求 label）
    let _ = create_user_via_api(&app, "alice", false).await;
    let long_label = "L".repeat(200);
    let resp = req(
        &app,
        "POST",
        "/api/auth/login",
        &[("content-type".to_string(), "application/json".to_string())],
        &format!(r#"{{"username":"alice","password":"pw","label":"{long_label}"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let clamped = "L".repeat(128);

    // user_tokens 行：列表第二枚 label 恰为前 128 字符
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users/alice/tokens", "").await).await;
    let labels: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        vec!["created", clamped.as_str()],
        "行 label = clamp 后值（128 字符截断）"
    );

    // 审计：token_issued 事件 payload 的 label 同为 clamp 后值
    let events = lingtai_core::backend::StoreBackend::list_events_by_kind(
        &*lt.store,
        "user.token_issued",
        5,
    )
    .await
    .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["label"], serde_json::json!(&clamped));
    assert_eq!(events[0].payload["username"], serde_json::json!("alice"));
}

// ---- M50 Task 7：/users 设撤超管表单 + 令牌子页 + 审查补钉 ----

/// set-admin 表单：页面行级「设为超管/撤销超管」在位（is_admin 隐藏位随
/// 当前角色取反）；提升/撤销走 303 PRG，页面与 REST 双面反映；**最后
/// 超管自降 → 409 横幅**（角色不变）；审计 `user.role_changed` payload
/// = {username, is_admin}（actor=操作超管；409 不落）。
#[tokio::test]
async fn users_ui_set_admin_promote_demote_and_last_admin_lock() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _root_tok = create_user_via_api(&app, "root", true).await;
    let _alice_tok = create_user_via_api(&app, "alice", false).await;

    // 页面在位：普通行给「设为超管」（is_admin=true 隐藏位）；超管行给
    // 「撤销超管」（is_admin=false）
    let html = body_string(req(&app, "GET", "/users", &ui_root(), "").await).await;
    assert!(
        html.contains("action=\"/ui/users/alice/set-admin\""),
        "普通行 set-admin 表单在位"
    );
    assert!(
        html.contains("设为超管") && html.contains("name=\"is_admin\" value=\"true\""),
        "设为超管按钮 + true 隐藏位"
    );
    assert!(
        html.contains("action=\"/ui/users/root/set-admin\""),
        "超管行 set-admin 表单在位"
    );
    assert!(
        html.contains("撤销超管") && html.contains("name=\"is_admin\" value=\"false\""),
        "撤销超管按钮 + false 隐藏位"
    );

    // 提升：303 PRG 回 /users；页面角色列 + REST 管理面双反映
    let resp = req(
        &app,
        "POST",
        "/ui/users/alice/set-admin",
        &ui_root_form(),
        "is_admin=true",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "提升 303 PRG");
    assert_eq!(
        resp.headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/users")
    );
    let html = body_string(req(&app, "GET", "/users", &ui_root(), "").await).await;
    assert!(
        html.contains("<td>alice</td><td>超管</td>"),
        "页面角色列反映提升"
    );
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users", "").await).await;
    let alice = v
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "alice")
        .unwrap();
    assert_eq!(alice["is_admin"], serde_json::json!(true), "REST 同源反映");

    // 撤销：303；角色列回落普通（root 在账不触锁死）
    let resp = req(
        &app,
        "POST",
        "/ui/users/alice/set-admin",
        &ui_root_form(),
        "is_admin=false",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "撤销 303 PRG");
    let html = body_string(req(&app, "GET", "/users", &ui_root(), "").await).await;
    assert!(
        html.contains("<td>alice</td><td>普通</td>"),
        "页面角色列反映撤销"
    );

    // 最后超管自降：root 成唯一超管行 → 409 横幅（非 303）、角色不变
    let resp = req(
        &app,
        "POST",
        "/ui/users/root/set-admin",
        &ui_root_form(),
        "is_admin=false",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CONFLICT, "最后超管自降 409");
    let html = body_string(resp).await;
    assert!(html.contains("操作失败"), "横幅形态");
    assert!(
        html.contains("<td>root</td><td>超管</td>"),
        "拒绝无副作用（角色不变）"
    );

    // 缺用户：404 横幅；非法表单位：400 横幅
    assert_eq!(
        req(
            &app,
            "POST",
            "/ui/users/ghost/set-admin",
            &ui_root_form(),
            "is_admin=true",
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        req(
            &app,
            "POST",
            "/ui/users/alice/set-admin",
            &ui_root_form(),
            "is_admin=maybe",
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST,
        "非法表单位 400（不猜真意）"
    );

    // 审计：两发生效事件（提升/撤销）；409 与 400 不落
    let events = lingtai_core::backend::StoreBackend::list_events_by_kind(
        &*lt.store,
        "user.role_changed",
        10,
    )
    .await
    .unwrap();
    assert_eq!(events.len(), 2, "恰两发生效事件：{events:?}");
    assert_eq!(
        events[0].payload,
        serde_json::json!({ "username": "alice", "is_admin": false }),
        "撤销事件 payload（at 降序在首）"
    );
    assert_eq!(
        events[1].payload,
        serde_json::json!({ "username": "alice", "is_admin": true }),
        "提升事件 payload"
    );
    assert_eq!(events[0].actor, "human:default", "actor = 操作超管");
}

/// 令牌子页 `/users/{u}/tokens`：列表 (label, created_at) + 行级吊销
/// （303 回子页、被吊销枚即 401、另一枚照常）+「重置全部并换发」（复用
/// `/ui/users/{u}/reset-token`——新 token 一次性展示沿 /users 页先例；
/// 旧枚全失效、子页列表收口单行 label="reset"）。零 JS。
#[tokio::test]
async fn users_ui_tokens_subpage_list_revoke_and_reset() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let tok_a = create_user_via_api(&app, "alice", false).await;
    // 第二枚经 DAO 直发（REST 无签发面——login 管道在 ldap_login.rs 锁）
    let tok_b = "b".repeat(64);
    let id_b = lingtai_core::backend::StoreBackend::issue_token(
        &*lt.store,
        "alice",
        &sha256_hex_of(&tok_b),
        "login",
        None,
    )
    .await
    .unwrap();

    // 子页：两行 label 如实 + 行级吊销表单 + 重置表单（复用 reset-token）
    let resp = req(&app, "GET", "/users/alice/tokens", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(
        html.contains("<td>created</td>") && html.contains("<td>login</td>"),
        "label 列如实"
    );
    assert!(
        html.contains(&format!("action=\"/ui/users/alice/tokens/{id_b}/revoke\"")),
        "行级吊销表单（id 定向）"
    );
    assert!(
        html.contains("action=\"/ui/users/alice/reset-token\""),
        "重置全部并换发表单（复用既有动作）"
    );
    assert!(html.contains("重置全部并换发"));
    assert!(!html.contains("<script"), "零 JS 铁则");

    // 吊销首枚（id 从页面取——先经 REST 列表拿 id_a）
    let v = json_body(bearer(&app, BOOTSTRAP, "GET", "/api/users/alice/tokens", "").await).await;
    let id_a = v[0]["id"].as_i64().unwrap();
    let resp = req(
        &app,
        "POST",
        &format!("/ui/users/alice/tokens/{id_a}/revoke"),
        &ui_root_form(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "吊销 303 PRG");
    assert_eq!(
        resp.headers()
            .get(axum::http::header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/users/alice/tokens"),
        "回令牌子页"
    );
    assert_eq!(
        bearer(&app, &tok_a, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "被吊销枚即 401"
    );
    assert_eq!(
        bearer(&app, &tok_b, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "另一枚照常"
    );
    let html = body_string(req(&app, "GET", "/users/alice/tokens", &ui_root(), "").await).await;
    assert!(!html.contains("<td>created</td>"), "被吊销行退场");
    assert!(html.contains("<td>login</td>"), "幸存行仍在");

    // 重置换发（子页同款动作）：/users 页一次性显示新 token；旧枚全失效；
    // 子页列表收口单行 "reset"
    let resp = req(
        &app,
        "POST",
        "/ui/users/alice/reset-token",
        &ui_root_form(),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(html.contains("仅此一次"), "新 token 一次性展示沿先例");
    let tok_new = extract_token_hex(&html);
    assert_eq!(
        bearer(&app, &tok_b, "GET", PROBE, "").await.status(),
        StatusCode::UNAUTHORIZED,
        "reset 后旧枚全失效"
    );
    assert_eq!(
        bearer(&app, &tok_new, "GET", PROBE, "").await.status(),
        StatusCode::OK,
        "新枚可用"
    );
    let html = body_string(req(&app, "GET", "/users/alice/tokens", &ui_root(), "").await).await;
    assert!(html.contains("<td>reset</td>"), "列表收口单行 reset");
    assert!(!html.contains("<td>login</td>"), "旧行退场");

    // 缺用户：404（以 /users 页横幅形态）
    assert_eq!(
        req(&app, "GET", "/users/ghost/tokens", &ui_root(), "")
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

/// 令牌子页「到期」列（M54 Task 2）：表头加「到期」；永久行渲染 `—`、
/// TTL 行如实渲染 RFC3339 串（html_escape 照旧——RFC3339 无 HTML 特殊
/// 字符，转义是纵深防御）。无新操作面。
#[tokio::test]
async fn users_ui_tokens_subpage_shows_expiry_column() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    // 首枚（建号）永久 + 第二枚带到期（DAO 直发——REST 无签发面）
    let _tok_a = create_user_via_api(&app, "alice", false).await;
    let _id_b = lingtai_core::backend::StoreBackend::issue_token(
        &*lt.store,
        "alice",
        &sha256_hex_of(&"c".repeat(64)),
        "login",
        Some("2027-06-30T12:00:00.000000000Z"),
    )
    .await
    .unwrap();

    let resp = req(&app, "GET", "/users/alice/tokens", &ui_root(), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let html = body_string(resp).await;
    assert!(html.contains("<th>到期</th>"), "表头含到期列：{html:.300}");
    assert!(html.contains("<td>—</td>"), "永久行渲染 —：{html:.300}");
    assert!(
        html.contains("<td>2027-06-30T12:00:00.000000000Z</td>"),
        "TTL 行如实渲染到期串：{html:.300}"
    );
    assert!(!html.contains("<script"), "零 JS 铁则");
}

/// 非超管对 /users 新面全 403：令牌子页读 + set-admin / 吊销写点
///（读页 /users 门既有用例已锁，此处补 Task 7 三端点）。
#[tokio::test]
async fn users_ui_new_admin_faces_gate_non_super_403() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let user_tok = create_user_via_api(&app, "norman", false).await;
    let user_cookie = vec![("cookie".to_string(), format!("lingtai_auth={user_tok}"))];
    let user_form = vec![
        ("cookie".to_string(), format!("lingtai_auth={user_tok}")),
        (
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
    ];

    let targets: [(&str, &str, &str); 3] = [
        ("GET", "/users/alice/tokens", ""),
        ("POST", "/ui/users/alice/set-admin", "is_admin=true"),
        ("POST", "/ui/users/alice/tokens/1/revoke", ""),
    ];
    for (method, uri, body) in targets {
        let headers = if method == "GET" {
            &user_cookie
        } else {
            &user_form
        };
        let resp = req(&app, method, uri, headers, body).await;
        assert_eq!(
            resp.status(),
            StatusCode::FORBIDDEN,
            "非超管 {method} {uri} 应 403"
        );
    }
}

/// 审查补钉（M50 Task 7 带）：PATCH `/api/users/{u}` 缺 `is_admin` 字段
/// → 422（serde 拒收——字段必填，无缺省）。
#[tokio::test]
async fn users_patch_missing_is_admin_field_422() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _root_tok = create_user_via_api(&app, "root", true).await;
    let _alice_tok = create_user_via_api(&app, "alice", false).await;

    for body in [r#"{}"#, r#"{"username":"alice"}"#] {
        let resp = bearer(&app, BOOTSTRAP, "PATCH", "/api/users/alice", body).await;
        assert_eq!(
            resp.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "缺 is_admin 字段应 422：{body}"
        );
    }
}

/// 审查补钉（M50 Task 7 带）：DELETE `/api/users/{u}/tokens/abc`（非数字
/// id）→ 400（axum Path 拒收）。
#[tokio::test]
async fn users_token_revoke_non_numeric_id_400() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let _alice_tok = create_user_via_api(&app, "alice", false).await;

    assert_eq!(
        bearer(&app, BOOTSTRAP, "DELETE", "/api/users/alice/tokens/abc", "")
            .await
            .status(),
        StatusCode::BAD_REQUEST,
        "非数字 id 由 Path 拒收 400"
    );
}
