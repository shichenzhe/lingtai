//! serve 集成测试公共夹具（M22，spec §12.18 R-M22-5）：M18 的
//! `authed_test_app`（tests/serve.rs）与 tests/users.rs 的 `test_app`
//! 同形重复，抽公共 helper——生产形态 AppState + DB 双源身份表（bootstrap
//! 超管 + users 表，[`lingtai_server::auth::AuthIdentities::db_backed`]），
//! 返回与 AppState 共享同一 `Arc<Lingtai>` 的带鉴权 router。bootstrap
//! token 入参化（两消费点沿各自原值——纯重构零行为）。
//!
//! M50 Task 4 加 `ldap_test_app`：`authed_test_app` 同生产形态 + AppState
//! 注入 `MockVerifier` 与 `[auth.ldap]` 配置快照 + 身份表开 ldap login
//! 放行位（`run()` 装配的同构注入——tests/ldap_login.rs 消费）。
//!
//! M50 Task 9 加 `ldap_verifier_test_app`（`ldap_test_app` 的泛化底座，
//! 验证器入参为 `Arc<dyn LdapVerifier>`）：真库用例 tests/ldap_real.rs 经
//! 此注入生产 `Ldap3Verifier`（Mock 是其同位替身——夹具不关心实现）。
//!
//! M93 Task 11 加 `DataDir`（测试数据目录守卫）与 `create_user` 族建号
//! 夹具（`create_user_via_api` / `create_user` / `create_user_token`）：
//! 原各测试文件本地定义的同形副本归一上移（M89-F6 跟进，纯重构零
//! 行为——各文件 wire 字节逐调用点保持原样）。

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::http::header;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::{AppState, build_router_with_identities};
use tower::ServiceExt;

/// 带鉴权测试 router（tests/users.rs 同款生产形态）：`bootstrap_token`
/// 即 serve `[server] auth_token` 的等价入参（建号通道的超管凭证）。
///
/// `#[allow(dead_code)]`：共享夹具模块按测试二进制各编译一份，消费是
/// per-binary subset（ldap_real 只用 ldap 系夹具）——同
/// [`ldap_test_app`] 的既有豁免理由。
#[allow(dead_code)]
pub(crate) fn authed_test_app(dir: &Path, bootstrap_token: &str) -> (axum::Router, Arc<Lingtai>) {
    authed_test_app_with_system(
        dir,
        bootstrap_token,
        lingtai_server::api::system::SystemConfigView::from_cfg(
            &lingtai_server::ServeConfig::default(),
            "token".into(),
        ),
    )
}

/// [`authed_test_app`] 的 system_config 注入变体（R8-F/M118）：
/// AppState 的系统观测视图由调用方显式构造（tests/system.rs 造带
/// secrets 的配置断言脱敏面）。
#[allow(dead_code)]
pub(crate) fn authed_test_app_with_system(
    dir: &Path,
    bootstrap_token: &str,
    system_config: lingtai_server::api::system::SystemConfigView,
) -> (axum::Router, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
        system_config,
    };
    let ids = AuthIdentities::db_backed(Some(bootstrap_token.into()), Arc::clone(&lt));
    (build_router_with_identities(state, Some(ids)), lt)
}

/// LDAP login 测试 router（M50 Task 4）：[`authed_test_app`] 的生产形态，
/// 加 AppState 注入 `MockVerifier`（trait object 形态，`run()` 的
/// `Ldap3Verifier` 同位）与 `[auth.ldap]` 配置快照 + 身份表开 ldap
/// login 放行位（生产 `run()` 由 ldap 段在场同源开）。`verifier` 入参
/// 共享 `Arc`——测试侧先 script 后断言 recorded。
///
/// `#[allow(dead_code)]`：本模块按测试二进制各编译一份，消费方仅
/// users / ldap_login 两 binary——其余 binary 视作死码（共享夹具模块的
/// 固有形态；lingtai-cli `cfg_attr(not(test), allow(dead_code))` 同款豁免）。
#[allow(dead_code)]
#[allow(clippy::type_complexity)]
pub(crate) fn ldap_test_app(
    dir: &Path,
    bootstrap_token: &str,
    ldap: lingtai_server::LdapCfg,
    verifier: std::sync::Arc<lingtai_server::ldap::MockVerifier>,
) -> (axum::Router, Arc<Lingtai>) {
    ldap_verifier_test_app(dir, bootstrap_token, ldap, verifier)
}

/// [`ldap_test_app`] 的泛化底座（M50 Task 9）：验证器入参直接是
/// `Arc<dyn LdapVerifier>`——真库用例（tests/ldap_real.rs）注入生产
/// `Ldap3Verifier`，Mock 用例注入 `MockVerifier`，装配面一字不差。
///
/// `#[allow(dead_code)]` 同上（消费方是测试二进制 subset 的固有形态）。
#[allow(dead_code)]
pub(crate) fn ldap_verifier_test_app(
    dir: &Path,
    bootstrap_token: &str,
    ldap: lingtai_server::LdapCfg,
    verifier: std::sync::Arc<dyn lingtai_server::ldap::LdapVerifier>,
) -> (axum::Router, Arc<Lingtai>) {
    ldap_verifier_test_app_with(dir, bootstrap_token, ldap, verifier, false)
}

/// [`ldap_verifier_test_app`] 的 cookie_secure 位变体（M54 Task 3
/// SEC-3）：身份表加开 cookie Secure 位（生产 `run()` 由
/// `[server] cookie_secure` 同源开）——表单登录流 Set-Cookie 追加
/// `; Secure` 断言用（tests/ldap_login.rs 消费）。
#[allow(dead_code)]
pub(crate) fn ldap_verifier_test_app_with(
    dir: &Path,
    bootstrap_token: &str,
    ldap: lingtai_server::LdapCfg,
    verifier: std::sync::Arc<dyn lingtai_server::ldap::LdapVerifier>,
    cookie_secure: bool,
) -> (axum::Router, Arc<Lingtai>) {
    ldap_test_app_with_throttle(
        dir,
        bootstrap_token,
        ldap,
        verifier,
        cookie_secure,
        lingtai_server::rate_limit::AuthFailThrottle::new(),
    )
}

/// [`ldap_verifier_test_app_with`] 的认证失败节流器变体：登录限流用例
/// 注入策略与受信代理网段（`with_login_throttle`），其余装配一字不差。
#[allow(dead_code)]
pub(crate) fn ldap_test_app_with_throttle(
    dir: &Path,
    bootstrap_token: &str,
    ldap: lingtai_server::LdapCfg,
    verifier: std::sync::Arc<dyn lingtai_server::ldap::LdapVerifier>,
    cookie_secure: bool,
    auth_fail: lingtai_server::rate_limit::AuthFailThrottle,
) -> (axum::Router, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        lt: Arc::clone(&lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: Some(ldap),
        ldap_verifier: Some(verifier),
        rate_limiter: None,
        auth_fail: Arc::new(auth_fail),
        oauth: None,
        metrics: None,
        system_config: lingtai_server::api::system::SystemConfigView::from_cfg(
            &lingtai_server::ServeConfig::default(),
            "token".into(),
        ),
    };
    let ids = AuthIdentities::db_backed(Some(bootstrap_token.into()), Arc::clone(&lt))
        .with_ldap_login()
        .with_cookie_secure(cookie_secure);
    (build_router_with_identities(state, Some(ids)), lt)
}

/// 测试数据目录守卫（M93-T11 上移）：tantivy 收尾线程异步，TempDir 一次
/// 性 remove_dir_all 会撞 ENOTEMPTY——小步重试清理（40 次 × 25ms；原
/// 26 处本地副本逐字同形，governance.rs 的 `-> Self` 与 conflicts.rs 系
/// 的 `Duration` 短名仅为路径限定差异，行为零差异）。
///
/// `#[allow(dead_code)]`：共享夹具模块按测试二进制各编译一份，消费是
/// per-binary subset——同 [`authed_test_app`] 的既有豁免理由。
#[allow(dead_code)]
pub(crate) struct DataDir {
    inner: Option<tempfile::TempDir>,
}

impl DataDir {
    #[allow(dead_code)]
    pub(crate) fn new() -> DataDir {
        DataDir {
            inner: Some(tempfile::tempdir().unwrap()),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn path(&self) -> &Path {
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

/// 经 `POST /api/users` 建号并取回 token（唯一一次可见，R-M15-1），
/// payload 携带 `is_admin` 位（M93-T11 上移）。bootstrap 超管凭证
/// 入参化——各测试文件的 `BOOTSTRAP` 常量值互不相同，沿 session_summary.rs /
/// transcripts.rs 既有三参形态（原 3 参 `create_user_via_api` 七副本、
/// serve.rs 的 `create_user_token` 内置常量形态与 2 参 is_admin:false
/// 两副本同归此口）。
///
/// `#[allow(dead_code)]`：同 [`DataDir`] 的 per-binary subset 豁免。
#[allow(dead_code)]
pub(crate) async fn create_user_via_api(
    app: &axum::Router,
    bootstrap: &str,
    username: &str,
    is_admin: bool,
) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/users")
                .header("authorization", format!("Bearer {bootstrap}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"username":"{username}","is_admin":{is_admin}}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "bootstrap 建号 {username} 应 201"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["token"]
        .as_str()
        .expect("建号响应应含 token")
        .to_string()
}

/// [`create_user_via_api`] 的普通用户形态（is_admin=false；原
/// `create_user` 三副本 wire：`{"username","is_admin":false}`）。
#[allow(dead_code)]
pub(crate) async fn create_user(app: &axum::Router, bootstrap: &str, username: &str) -> String {
    create_user_via_api(app, bootstrap, username, false).await
}

/// [`create_user_via_api`] 的无 `is_admin` 字段形态（wire 恒
/// `{"username"}`——字段缺席走 `#[serde(default)]` 即 false，服务端
/// 语义等价；沿 conflicts.rs 系副本的原字节形态，M93-T11 上移）。
#[allow(dead_code)]
pub(crate) async fn create_user_token(
    app: &axum::Router,
    bootstrap: &str,
    username: &str,
) -> String {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/users")
                .header("authorization", format!("Bearer {bootstrap}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"username":"{username}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::CREATED,
        "bootstrap 建号 {username} 应 201"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["token"]
        .as_str()
        .expect("建号响应应含 token")
        .to_string()
}

/// 捕获 tracing 输出的共享缓冲（MakeWriter）；[`log_capture`] 装成线程
/// 局部默认 subscriber。原 serve.rs 两处用例的本地定义上移到这（那两处
/// 仍各自装 subscriber、只收 INFO 及以上）；`tests/dream_sched.rs` 另有
/// 一份同形定义，装的是进程级默认 subscriber。
///
/// `#[allow(dead_code)]`：同 [`DataDir`] 的 per-binary subset 豁免。
#[allow(dead_code)]
#[derive(Clone)]
pub(crate) struct SharedBuf(pub(crate) Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for SharedBuf {
    type Writer = SharedBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

impl SharedBuf {
    /// 到目前为止捕获到的输出（缓冲不清空）。
    #[allow(dead_code)]
    pub(crate) fn output(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// 装一个只写缓冲的线程局部默认 subscriber（debug 及以上），返回守卫与
/// 缓冲：本线程上 poll 的请求（oneshot）打的日志都进缓冲。不装全局，免
/// 全套件并行串扰；守卫析构即还原。
///
/// 适用边界：只捕本线程 poll 的请求（oneshot）打的日志——`tokio::spawn`
/// 出去的任务捕不到，那种场景装进程级默认 subscriber（`tests/dream_sched.rs`
/// 先例）。tracing 的 callsite 兴趣缓存是进程级的：本函数开头的
/// `Dispatch::new` 会全量重算一遍，把此前被钉成 never 的修回；`set_default`
/// 不重算。此后、本线程求值某日志点之前，它若先在没有 subscriber 的线程
/// 上求值，就被钉成 never 直到下一次重算，这里装了也捕不到（实测约 1/20）。
/// 会并行触达同一日志点的用例，单独成文件。
///
/// `#[allow(dead_code)]`：同 [`DataDir`] 的 per-binary subset 豁免。
#[allow(dead_code)]
pub(crate) fn log_capture() -> (tracing::dispatcher::DefaultGuard, SharedBuf) {
    let buf = SharedBuf(Default::default());
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .finish();
    let dispatch = tracing::Dispatch::new(sub);
    (tracing::dispatcher::set_default(&dispatch), buf)
}

/// 读响应体为 UTF-8 文本。
///
/// `#[allow(dead_code)]`：同 [`DataDir`] 的 per-binary subset 豁免。
#[allow(dead_code)]
pub(crate) async fn text_body(resp: axum::http::Response<axum::body::Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).expect("响应体应为 UTF-8")
}

/// 响应体文本（SSE 的 `data:` 行或直接 JSON）→ 首个含 result 或 error 的
/// JSON-RPC 消息；非响应行（如前置通知）逐行跳过。
#[allow(dead_code)]
pub(crate) fn rpc_message_body(body: &str) -> serde_json::Value {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        return v;
    }
    body.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("data 行应为合法 JSON"))
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .unwrap_or_else(|| panic!("响应应含 JSON-RPC 消息：{body}"))
}

/// `/mcp` 响应 → JSON-RPC 消息。
#[allow(dead_code)]
pub(crate) async fn rpc_message(resp: axum::http::Response<axum::body::Body>) -> serde_json::Value {
    rpc_message_body(&text_body(resp).await)
}

/// tools/call 成功结果 → 工具产物 JSON（`structuredContent` 在场取之，否则
/// `content[0].text` 再解析——rmcp `Json<T>` 包装两落点同源）。
#[allow(dead_code)]
pub(crate) fn tool_payload(msg: &serde_json::Value) -> serde_json::Value {
    let result = msg
        .get("result")
        .unwrap_or_else(|| panic!("成功响应应有 result：{msg}"));
    if let Some(sc) = result.get("structuredContent") {
        return sc.clone();
    }
    let text = result["content"][0]["text"]
        .as_str()
        .expect("应有 text content");
    serde_json::from_str(text).expect("text content 应为工具产物 JSON")
}

/// 无会话直连请求（2026-07-28 代际）：`_meta` 自报代际，带 rmcp 的成对闸头
/// （`mcp-protocol-version` / `mcp-method` / `mcp-name`——取 `params.name`，
/// 没有则取 `params.uri`）与可选的 Authorization。
#[allow(dead_code)]
pub(crate) async fn stateless_rpc(
    app: &axum::Router,
    auth: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> axum::http::Response<axum::body::Body> {
    let mut params = params;
    let mut meta = params
        .get("_meta")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    meta["io.modelcontextprotocol/protocolVersion"] = serde_json::json!("2026-07-28");
    meta["io.modelcontextprotocol/clientCapabilities"] = serde_json::json!({ "tools": {} });
    params["_meta"] = meta;
    let mut b = axum::extract::Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header(
            axum::http::header::ACCEPT,
            "application/json, text/event-stream",
        )
        .header("mcp-protocol-version", "2026-07-28")
        .header("mcp-method", method);
    if let Some(name) = params.get("name").and_then(|n| n.as_str()) {
        b = b.header("mcp-name", name);
    } else if let Some(uri) = params.get("uri").and_then(|n| n.as_str()) {
        b = b.header("mcp-name", uri);
    }
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": params
    })
    .to_string();
    if let Some(a) = auth {
        b = b.header(axum::http::header::AUTHORIZATION, a);
    }
    tower::ServiceExt::oneshot(app.clone(), b.body(axum::body::Body::from(body)).unwrap())
        .await
        .unwrap()
}
