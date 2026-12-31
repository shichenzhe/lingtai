//! `/login` 分流与表单壳（传输面驻留件）。身份域逻辑核心（AuthContext
//! / AuthIdentities / 凭证原语 / role_for / ScopeGuard / 管理面权限门）
//! 已迁 lingtai-identity，本模块驻留：
//!
//! - **适配壳**：[`AuthIdentities`]（门面构造签名保持 `Arc<Lingtai>`
//!   ——组合根装配面与 tests/ 夹具零改；中间件挂载面经
//!   [`AuthIdentities::identity_core`] 取 identity 内芯）与
//!   [`ScopeGuard`]（`for_identity` 保持 `&Lingtai`——api/ui 消费面
//!   零改）；store 访问在壳内经 lingtai-store 窄视图派生。
//! - **login UI 面**：GET `/login` 分流到静态登录页（表单态 / token 提示
//!   态）、POST `/login` 表单壳（管道在 [`crate::login::login_core`]）、
//!   `?token=` 换发流与登录 cookie 下发、302 组装。
//! - **re-export**：lingtai-identity 的鉴权中间件（`auth_mw`，lib 装配
//!   面挂载）与三通道提取/302 组装原语（限流中间件、oauth 跳转的既有
//!   `crate::auth::` 路径零改）。

use std::sync::Arc;

use axum::extract::rejection::FormRejection;
use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use lingtai_memory::Lingtai;
use serde::Deserialize;

// 身份域迁移面 re-export（lingtai-identity；api/ui/login/oauth/webhooks
// 与 lib 装配面的既有引用零改）。AuthIdentities/ScopeGuard 为本模块
// 适配壳（见下）。
pub use lingtai_identity::{
    AuthContext, Denial, SUPER_USER, acl_management_denied, audit_management_denied,
    constant_time_eq, export_management_denied, forbidden, generate_user_token, is_privileged,
    project_management_denied, role_for, scope_meta_management_denied, sha256_hex,
    system_management_denied, team_management_denied, user_management_denied,
    webhook_management_denied,
};
// 中间件面（lingtai-identity）：auth_mw 挂载（lib 装配经
// identity_core 适配）、放行表取径（oauth/login 路由挂载与放行判定
// 同源）与三通道提取/302 组装的既有 crate::auth:: 路径零改（限流
// 中间件、oauth 跳转同源消费）。
use lingtai_identity::set_auth_cookie;
pub(crate) use lingtai_identity::{
    auth_mw, bearer_token, cookie_token, found_redirect, public_path, valid_username,
    x_lingtai_token,
};

/// token 身份表适配壳：门面构造签名保持 `Arc<Lingtai>`（组合根装配面
/// 与 tests/ 夹具零改），解析逻辑内芯在 lingtai-identity（两源 resolve/
/// 恒时比较/fail-closed 语义单点）；Deref 透传中间件消费面
/// （resolve/jwt_key/cookie_secure/ldap_login_open）。
#[derive(Clone)]
pub struct AuthIdentities {
    inner: lingtai_identity::AuthIdentities,
}

impl std::ops::Deref for AuthIdentities {
    type Target = lingtai_identity::AuthIdentities;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl std::ops::DerefMut for AuthIdentities {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

/// Debug 透传内芯（identity 侧手写实现——token 值不进输出，凭证卫生）。
impl std::fmt::Debug for AuthIdentities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.fmt(f)
    }
}

impl AuthIdentities {
    /// 单 token 快捷形态（语义见 lingtai-identity 同名构造）。
    pub fn single_super(token: String) -> Self {
        Self {
            inner: lingtai_identity::AuthIdentities::single_super(token),
        }
    }

    /// 生产形态：bootstrap + users 表（store 窄视图自 `Lingtai` 门面
    /// 槽位派生——与批 5-8 服务句柄同款）。
    pub fn db_backed(bootstrap: Option<String>, lt: Arc<Lingtai>) -> Self {
        Self {
            inner: lingtai_identity::AuthIdentities::db_backed(
                bootstrap,
                lingtai_store::Store::from_arc(lt.store.clone()),
            ),
        }
    }

    /// 开 LDAP login 免鉴权放行位（链式，透传内芯）。
    pub fn with_ldap_login(mut self) -> Self {
        self.inner = self.inner.with_ldap_login();
        self
    }

    /// 开登录 cookie Secure 位（链式，透传内芯）。
    pub fn with_cookie_secure(mut self, secure: bool) -> Self {
        self.inner = self.inner.with_cookie_secure(secure);
        self
    }

    /// identity 内芯（auth_mw 挂载面状态——中间件在 identity 侧消费，
    /// 本壳仅为门面构造签名兼容）。
    pub fn identity_core(&self) -> lingtai_identity::AuthIdentities {
        self.inner.clone()
    }
}

/// 单请求授权门适配壳：`for_identity` 门面签名保持 `&Lingtai`（api/ui
/// 消费面零改），三快照与判定逻辑在 lingtai-identity；Deref 透传
/// denied/actor/user/personal_default/scope_view。
pub struct ScopeGuard {
    inner: lingtai_identity::ScopeGuard,
}

impl std::ops::Deref for ScopeGuard {
    type Target = lingtai_identity::ScopeGuard;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl ScopeGuard {
    /// 从请求身份构造（三快照一次取值，语义见 lingtai-identity 同名
    /// 构造；store 窄视图自门面槽位派生）。
    pub async fn for_identity(lt: &Lingtai, auth: Option<AuthContext>) -> anyhow::Result<Self> {
        Ok(Self {
            inner: lingtai_identity::ScopeGuard::for_identity(
                lingtai_store::Store::from_arc(lt.store.clone()),
                auth,
            )
            .await?,
        })
    }
}

/// `GET /login`（公开——中间件对 GET /login 放行）：303 分流到静态登录页
/// `/app/login`——已配 LDAP 走表单态（`next` 过 [`sanitize_next`] 白名单
/// 透传，管道见 [`login_submit`]），未配走 token 提示态（无表单，不带 next）。
pub(crate) async fn login_page(
    State(st): State<Arc<crate::AppState>>,
    query: Result<axum::extract::Query<LoginPageQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let next = match query {
        Ok(axum::extract::Query(q)) => q.next,
        Err(_) => None,
    };
    if st.ldap_verifier.is_some() {
        let mut loc = "/app/login".to_string();
        if let Some(n) = next.as_deref().and_then(sanitize_next) {
            loc.push_str("?next=");
            loc.push_str(&urlencode(n));
        }
        return Redirect::to(&loc).into_response();
    }
    Redirect::to("/app/login?notice=token").into_response()
}

/// Location 查询值百分号编码（非保留字符直通、其余 `%XX` 大写——auth.rs
/// 自持小函数，不跨模块 pub 化）。
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `GET /login` 查询参数：仅 `next`（可选）。
#[derive(Deserialize, Default)]
pub(crate) struct LoginPageQuery {
    #[serde(default)]
    next: Option<String>,
}

/// 鉴权关闭部署的 `GET /login` 说明页（200、极简内联 HTML、零数据）：该形态没有登录身份，
/// /login 不是登录入口——说明「直接使用即可」，别让 404 让人以为部署坏了。文案双语随仓库
/// 惯例（两段都在页面上，不按请求头挑一种——极简实现不做语言探测）。
pub(crate) fn login_disabled_page() -> Response {
    let html = concat!(
        "<!doctype html><html lang=\"zh\"><head><meta charset=\"utf-8\">",
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">",
        "<title>灵台</title></head><body>",
        "<h1>本部署未启用登录鉴权</h1>",
        "<p>无需登录，直接使用即可。</p>",
        "<hr>",
        "<p lang=\"en\">Login is not enabled on this deployment — no sign-in required, just use it.</p>",
        "</body></html>",
    );
    (
        [("cache-control", "no-cache")],
        [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response()
}

/// 登录后回跳地址白名单（防开放重定向）：非空 && 以 `/` 开头 && 不以
/// `//` 开头 && 不含 `\` && 不含控制字符 → `Some(原值)`。协议相对
/// `//evil.com`、反斜杠 `\evil.com`（部分浏览器把 `\` 当 `/` 解析成
/// 协议相对跳转）、绝对 URL `https://evil.com`、空串全拒——只放行站内
/// 相对路径。
fn sanitize_next(n: &str) -> Option<&str> {
    let ok = !n.is_empty()
        && n.starts_with('/')
        && !n.starts_with("//")
        && !n.contains('\\')
        && !n.chars().any(|c| c.is_control());
    ok.then_some(n)
}

/// `POST /login` 表单入参：缺键容缺省空串——空值由管道收口（username
/// 白名单 400 / 空密码早拒 401），不依赖表单必填位。`next` 缺省空串
///（回跳地址白名单由 [`sanitize_next`] 收口，空串 = 无回跳落 `/`
/// 现状）。
///（pub(crate)：handler [`login_submit`] 经 lib.rs 挂路由，签名可见性
/// 同步——[`crate::login::LoginRequest`] 先例。）
#[derive(Deserialize, Default)]
pub(crate) struct LoginForm {
    #[serde(default)]
    username: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    next: String,
}

/// `POST /login`（form-urlencoded；中间件 ldap 配置态放行）：表单壳——
/// 管道在 [`crate::login::login_core`]（label = "web"，与 REST/CLI 三面
/// 单一实现）。成功 Set-Cookie（HttpOnly/SameSite=Lax/Path=/，与
/// `?token=` 换发流同参）+ 302 `/`；失败按态重渲染表单带错误横幅
/// （不回填凭证）；**跨站提交 → 303 登录页错误横幅**（浏览器带的
/// `Sec-Fetch-Site: cross-site`，见 [`cross_site_submit`]——登录
/// CSRF 防线）；**未配置 → 404**（先于表单解析判定——与
/// `/api/auth/login` 同口径，能力不暴露；中间件已兜无凭证请求的 401）。
/// 拒绝文案双语——语言取本 POST 请求头（cookie lt-lang →
/// Accept-Language → 缺省 zh），经 `login.err.*` 键查译（zh 值 = 原文
/// 逐字，零漂移）；文案经 303 的 `err=` 查询参数送达静态页横幅。
///
/// `cookie_secure` 经 [`login_route`] 闭包捕获传入（配置单源在身份表
/// ——表单 handler 的状态面是 `AppState`，取不到身份表）。
pub(crate) async fn login_submit(
    st: Arc<crate::AppState>,
    peer: Option<std::net::IpAddr>,
    headers: HeaderMap,
    form: Result<Form<LoginForm>, FormRejection>,
    cookie_secure: bool,
) -> Response {
    // 1. 未配置 → 404（serde/表单拒收不参与——畸形 body 同 404，REST 壳
    //    同序：未配置优先于一切 body 语义）
    if st.ldap_verifier.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let lang = crate::i18n::header_lang(&headers);
    // 2. 跨站提交拒绝（登录 CSRF 防线）：攻击页自动提交的表单会让
    //    受害者登进攻击者账号。浏览器在跨站发起的请求上带
    //    `Sec-Fetch-Site: cross-site`（本站登录页的表单提交恒为
    //    same-origin）——带该头一律拒绝：不解析表单、不验证凭证、
    //    不下发 cookie。该头由浏览器按发起方计算，不依赖 Host/协议
    //    （反代终结 TLS 也准）；不带该头的客户端（curl / 旧浏览器）
    //    不受影响。
    if cross_site_submit(&headers) {
        tracing::warn!("登录表单来自跨站提交：已拒绝");
        return login_denied_page(
            StatusCode::FORBIDDEN,
            &crate::i18n::ui_t(lang, "login.err.cross_site"),
        );
    }
    let f = match form {
        Ok(Form(f)) => f,
        Err(rej) => {
            return login_denied_page(
                StatusCode::BAD_REQUEST,
                &crate::i18n::ui_tf(lang, "login.err.form_parse", &[("rej", &rej.to_string())]),
            );
        }
    };
    // 与 REST 壳同口径 trim（管道内建号/审计用 trim 后值）
    let username = f.username.trim().to_string();
    // 表单无 TTL 输入位 → 恒 0 = 永久（TTL 只做 REST/CLI 按次可选）
    let guard = crate::login::login_guard(&st, peer, &headers, "form");
    let ctx =
        crate::login::LoginCtx::new(st.ldap_verifier.clone(), Arc::clone(&st.lt.store), guard);
    match crate::login::login_core(&ctx, &username, &f.password, "web", 0).await {
        Ok((token, _created)) => {
            // 表单携带 next 且过白名单 → 登录后回跳该值（OAuth authorize
            // 回跳链）；无 next / 白名单拒 → 302 /（现状零漂移）
            let next = sanitize_next(&f.next);
            login_success_response(&token, cookie_secure, next)
        }
        Err(crate::login::LoginDenied::NotConfigured) => StatusCode::NOT_FOUND.into_response(),
        Err(crate::login::LoginDenied::BadRequest(msg)) => {
            login_denied_page(StatusCode::BAD_REQUEST, &msg)
        }
        Err(crate::login::LoginDenied::InvalidCredentials) => login_denied_page(
            StatusCode::UNAUTHORIZED,
            &crate::i18n::ui_t(lang, "login.err.credentials"),
        ),
        Err(crate::login::LoginDenied::Unreachable) => login_denied_page(
            StatusCode::SERVICE_UNAVAILABLE,
            &crate::i18n::ui_t(lang, "login.err.unreachable"),
        ),
        Err(crate::login::LoginDenied::Disabled) => login_denied_page(
            StatusCode::FORBIDDEN,
            &crate::i18n::ui_t(lang, "login.err.disabled"),
        ),
        Err(crate::login::LoginDenied::Throttled { retry_after_secs }) => login_denied_page(
            StatusCode::TOO_MANY_REQUESTS,
            &crate::i18n::ui_tf(
                lang,
                "login.err.throttled",
                &[("secs", &retry_after_secs.to_string())],
            ),
        ),
    }
}

/// 登录失败引导（静态化改道）：303 → `/app/login?err=<编码文案>`（静态
/// 页渲染横幅；不回填凭证、next 不回显——失败重试沿无 next 现状）。
/// 拒绝原因语义由文案承载（状态码不再外显——浏览器跟随 303 后页面
/// 同形）。
fn login_denied_page(_code: StatusCode, msg: &str) -> Response {
    Redirect::to(&format!("/app/login?err={}", urlencode(msg))).into_response()
}

/// 登录表单是否跨站提交：`Sec-Fetch-Site: cross-site`（值大小写不
/// 敏感；头缺席 = 非浏览器或旧浏览器，不算跨站）。
fn cross_site_submit(headers: &HeaderMap) -> bool {
    headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("cross-site"))
}

/// 登录成功：Set-Cookie + 302（`next` 过白名单回跳该值，否则 `/` 现状
/// ——cookie 参数与 `?token=` 换发流同款，单一格式权威
/// [`set_auth_cookie`]）。
fn login_success_response(token: &str, cookie_secure: bool, next: Option<&str>) -> Response {
    let mut resp = found_redirect(next.unwrap_or("/"));
    set_auth_cookie(&mut resp, token, cookie_secure);
    resp
}

/// `/login` 路由工厂（GET 条件渲染 + POST 表单壳；POST 经闭包捕获
/// `cookie_secure`——配置单源在身份表 [`AuthIdentities::cookie_secure`]，
/// 表单流与 `?token=` 换发流（中间件直读）同吃同一开关）。挂载面见
/// `build_router_with_identities`。
pub(crate) fn login_route(
    cookie_secure: bool,
) -> axum::routing::MethodRouter<Arc<crate::AppState>> {
    axum::routing::get(login_page).post(
        move |State(st): State<Arc<crate::AppState>>,
              parts: axum::http::request::Parts,
              form: Result<Form<LoginForm>, FormRejection>| {
            login_submit(
                st,
                crate::rate_limit::peer_ip(&parts.extensions),
                parts.headers,
                form,
                cookie_secure,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 查询串拆解 ----

    /// 登录回跳白名单：站内相对路径放行；协议相对 / 反斜杠 / 绝对 URL /
    /// 空串 / 控制字符全拒（防开放重定向）。
    #[test]
    fn sanitize_next_whitelist() {
        // 放行：站内相对路径（含查询串与多段路径）
        assert_eq!(sanitize_next("/"), Some("/"));
        assert_eq!(
            sanitize_next("/oauth/authorize?client_id=abc"),
            Some("/oauth/authorize?client_id=abc")
        );
        assert_eq!(sanitize_next("/review?a=1&b=2"), Some("/review?a=1&b=2"));
        // 拒：空串 / 协议相对 / 绝对 URL / 反斜杠开头与含反斜杠 /
        // 控制字符
        assert_eq!(sanitize_next(""), None);
        assert_eq!(sanitize_next("//evil.com"), None);
        assert_eq!(sanitize_next("https://evil.com"), None);
        assert_eq!(sanitize_next("\\evil.com"), None);
        assert_eq!(sanitize_next("/ok\\path"), None);
        assert_eq!(sanitize_next("/a\u{0}b"), None);
    }

    const TOKEN: &str = "sekret-token-m8";

    // ---- token→user 解析矩阵 ----

    /// 三用户 DB 身份源夹具：alice/bob 普通行 + root（is_admin）行直落
    /// users 表——单元测试没有 router 面，DAO 即生产写入面（集成面的
    /// `create_user_via_api` 走 HTTP 同链路，见 tests/users.rs）。
    async fn m9_ids() -> AuthIdentities {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        std::mem::forget(dir); // Lingtai（tantivy 收尾线程）存活期覆盖目录
        for (name, token, is_admin) in [
            ("alice", "tok-alice", false),
            ("bob", "tok-bob", false),
            ("root", "tok-root", true),
        ] {
            lingtai_store::backend::StoreBackend::create_user(
                &*lt.store,
                name,
                &sha256_hex(token),
                is_admin,
                None,
            )
            .await
            .unwrap();
        }
        AuthIdentities::db_backed(None, lt)
    }

    // ---- 中间件注入探针（AuthContext 进 request extensions） ----

    use axum::Json;
    use axum::extract::Extension;
    use tower::ServiceExt as _;

    /// 探针 handler：回显 extensions 里的 AuthContext（真实 handler 以
    /// 同一提取方式消费身份）。
    async fn identity_probe(Extension(ctx): Extension<AuthContext>) -> Response {
        Json(serde_json::json!({ "user": ctx.user, "is_super": ctx.is_super })).into_response()
    }

    /// 挂鉴权中间件的探针 router（UI GET 语义面：无凭证 302 /login）。
    /// 中间件 = lingtai-identity auth_mw（本壳经 identity_core 转交，
    /// 与 lib 装配面同款接线）。
    fn probe_router(ids: lingtai_identity::AuthIdentities) -> axum::Router {
        axum::Router::new()
            .route("/probe", axum::routing::get(identity_probe))
            .layer(axum::middleware::from_fn_with_state(ids, auth_mw))
    }

    /// GET /probe + 单头 → (status, 回显 JSON)。
    async fn probe(ids: &AuthIdentities, k: &str, v: String) -> (StatusCode, serde_json::Value) {
        let resp = probe_router(ids.identity_core())
            .oneshot(
                axum::extract::Request::builder()
                    .method("GET")
                    .uri("/probe")
                    .header(k, v)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    /// 三通道逐 token 注入对应身份（user/is_super 断言）。
    #[tokio::test]
    async fn middleware_injects_auth_context_per_identity() {
        let ids = m9_ids().await;
        // Bearer：alice 非超管 / root 超管
        let (st, v) = probe(&ids, "authorization", "Bearer tok-alice".into()).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, serde_json::json!({"user": "alice", "is_super": false}));
        let (st, v) = probe(&ids, "authorization", "Bearer tok-root".into()).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, serde_json::json!({"user": "root", "is_super": true}));
        // X-Lingtai-Token 通道
        let (st, v) = probe(&ids, "x-lingtai-token", "tok-bob".into()).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, serde_json::json!({"user": "bob", "is_super": false}));
        // cookie 通道（UI 身份随 cookie 里的 token 走）
        let (st, v) = probe(&ids, "cookie", "lingtai_auth=tok-root".into()).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, serde_json::json!({"user": "root", "is_super": true}));

        // 错 token：探针不可达（UI GET 语义 → 302 /login，未注入身份）
        let resp = probe_router(m9_ids().await.identity_core())
            .oneshot(
                axum::extract::Request::builder()
                    .method("GET")
                    .uri("/probe")
                    .header("authorization", "Bearer tok-alif")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FOUND);
    }

    /// 单 token 模式注入 user "default" + is_super true（超管快捷方式）。
    #[tokio::test]
    async fn middleware_single_token_mode_injects_default_super() {
        let ids = AuthIdentities::single_super(TOKEN.into());
        let (st, v) = probe(&ids, "authorization", format!("Bearer {TOKEN}")).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, serde_json::json!({"user": "default", "is_super": true}));
    }

    // ---- username 白名单 + role_for 全矩阵 ----

    /// 白名单 ^[a-z0-9][a-z0-9_-]{0,31}$：小写字母数字开头，可含连字符/
    /// 下划线，至多 32 字符——冒号/空格/大写/非 ASCII/前置连字符一律拒绝。
    #[test]
    fn valid_username_whitelist_matrix() {
        for ok in [
            "a",
            "alice",
            "0ops",
            "ab-c",
            "a_b",
            "a0-_",
            "user1",
            "d",
            &"x".repeat(32),
        ] {
            assert!(valid_username(ok), "{ok:?} 应通过白名单");
        }
        for bad in [
            "",              // 空
            "Alice",         // 大写
            "A1",            // 大写开头
            "-abc",          // 连字符开头
            "_abc",          // 下划线开头
            "a:b",           // 冒号（scope 定界符——注入面）
            "a b",           // 空格
            "a\tb",          // 控制字符
            "a.b",           // 点（token 白名单允许，username 不允许）
            "中文",          // 非 ASCII
            "a-中",          // 混入非 ASCII
            &"x".repeat(33), // 超长
        ] {
            assert!(!valid_username(bad), "{bad:?} 应被白名单拒绝");
        }
    }
}
