//! Token 鉴权中间件 + `/login` 提示页（传输面驻留件）。身份域逻辑
//! 核心（AuthContext / AuthIdentities / 凭证原语 / role_for /
//! ScopeGuard / 管理面权限门）已迁 lingtai-identity，本模块驻留：
//!
//! - **auth_mw**：判定序中间件——GET `?token=` 换 cookie 优先；三通道
//!   并列恒时比较（Bearer == X-Lingtai-Token == cookie，任一命中即过，
//!   三通道都算完才出结论）；JWT 第五通道（`[auth.oauth]` 在场的
//!   Bearer 三段形态 HS256 验签）；login/oauth 端点组与静态资源放行；
//!   未通过按面分流（`/api`、`/mcp` 与非 GET → 401，UI GET → 302
//!   `/login`）。身份解析经适配壳 [`AuthIdentities`]（Deref 透传
//!   lingtai-identity）。
//! - **适配壳**：[`AuthIdentities`]（门面构造签名保持 `Arc<Lingtai>`
//!   ——组合根装配面与 tests/ 夹具零改）与 [`ScopeGuard`]
//!   （`for_identity` 保持 `&Lingtai`——api/ui 消费面零改）；store
//!   访问在壳内经 lingtai-store 窄视图派生。
//! - **login UI 面**：GET `/login` 提示页/表单分流、POST `/login`
//!   表单壳（管道在 [`crate::login::login_core`]）、`?token=` 换发流
//!   与登录 cookie 下发、302 组装。
//! - **凭证提取与响应组装**：三通道 header/cookie 提取（限流中间件
//!   共用）、查询串拆解、401/403/发现锚挑战响应。

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::FormRejection;
use axum::extract::{Form, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Redirect, Response};
use lingtai_core::Lingtai;
use serde::Deserialize;

/// UI 登录 cookie 名（HttpOnly，浏览器侧不可读）。
pub(crate) const AUTH_COOKIE: &str = "lingtai_auth";

// 身份域迁移面 re-export（lingtai-identity；api/ui/login/oauth/webhooks
// 与 lib 装配面的既有引用零改）。AuthIdentities/ScopeGuard 为本模块
// 适配壳（见下）。
pub use lingtai_identity::{
    AuthContext, Denial, SUPER_USER, acl_management_denied, constant_time_eq, forbidden,
    generate_user_token, role_for, scope_meta_management_denied, sha256_hex,
    team_management_denied, user_management_denied,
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
}

/// username 白名单（M9-T2 carried MUST）：`^[a-z0-9][a-z0-9_-]{0,31}$`
/// ——小写字母/数字开头，可含连字符与下划线，至多 32 字符。禁冒号
/// （scope 定界符 `personal:<user>` 的注入面）、空格/控制字符、大写、
/// 非 ASCII、点（token 白名单允许点，username 不允许——身份名与凭证
/// 字符集刻意分离）。T3 的 `personal:<user>` scope 解析与 `human:<user>`
/// 审计消费前在此收口。
pub(crate) fn valid_username(u: &str) -> bool {
    let mut chars = u.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    let mut len = 1usize;
    for c in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
            return false;
        }
        len += 1;
        if len > 32 {
            return false;
        }
    }
    true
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

/// `/login` 提示页正文（静态无数据：鉴权开启、?token= 用法、程序化通道；
/// token 正确来源 = bootstrap 超管的 `[server] auth_token` 或管理员经
/// `/api/users` 分发的用户 token，页面不回显任何配置）。M97 Task 5：
/// 正文保持 zh（提示内容键化范围外），title 经 `shell.title.login`
/// 键化（en 渲染见 [`login_page`]）。
const LOGIN_BODY: &str = "\
<h1>登录 · 灵台</h1>\n\
<p>本服务已开启 Token 鉴权。token 由管理员分配（部署配置 <code>[server]</code> 段 \
<code>auth_token</code> 的 bootstrap 超管，或管理员经用户管理接口创建账号时\
一次性分发的个人 token），请向管理员获取。</p>\n\
<h2>浏览器（Web UI）</h2>\n\
<p>在任意页面地址后追加 <code>?token=&lt;token&gt;</code> 访问（如 \
<code>/?token=&lt;token&gt;</code>）：验证通过即换取登录 cookie（HttpOnly）\
并自动跳回原页面，本会话内无需再带。</p>\n\
<h2>程序化访问（REST / MCP）</h2>\n\
<p>请求头携带以下任一：</p>\n\
<ul>\n\
<li><code>Authorization: Bearer &lt;token&gt;</code></li>\n\
<li><code>X-Lingtai-Token: &lt;token&gt;</code></li>\n\
</ul>\n";

/// `GET /login`（公开——中间件对 GET /login 放行）：未配置 LDAP →
/// 静态 [`LOGIN_BODY`] 提示页（zh **逐字节零漂移**——M8 起形态不动，
/// golden 快照在 tests/ldap_login.rs 钉死；M97 Task 5 起 title 经
/// `shell.title.login` 键化 + 壳导航组随 [`crate::ui::page_named`] 既有
/// 键换译——zh 取值与原常量逐字相等，golden 不动）；已配置 → 登录
/// 表单（303 静态页 `/app/login`，POST 回 `/login`，见 [`login_submit`]）。
///
/// M73 Task 2 起 GET 查询可选 `next`：过 [`sanitize_next`] 白名单 →
/// 表单加 hidden 域回传（登录成功后回跳——OAuth authorize 的 302 回跳
/// 链）；无 next / 白名单拒 / 静态提示页形态 → 表单零 next 域（现状
/// 逐字节不变）。查询串解析失败按无 next 处理（畸形 query 不改变
/// 既有 200 行为——零漂移）。
pub(crate) async fn login_page(
    State(st): State<Arc<crate::AppState>>,
    headers: HeaderMap,
    query: Result<axum::extract::Query<LoginPageQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let raw_next = match query {
        Ok(axum::extract::Query(q)) => q.next,
        Err(_) => None,
    };
    let next = raw_next.as_deref().and_then(sanitize_next);
    // 2026-12-01 静态前端转型：已配置 LDAP → 303 静态登录页
    // /app/login（表单 POST 回 /login 原管道；next 白名单值透传，静态页
    // hidden 域回传）。未配置 → LOGIN_BODY 提示页逐字节零漂移（M8
    // golden 契约不动——程序化访问指引形态与登录表单是两个世界）。
    if st.ldap_verifier.is_some() {
        let mut loc = "/app/login".to_string();
        if let Some(n) = next {
            loc.push_str("?next=");
            loc.push_str(&urlencode(n));
        }
        return Redirect::to(&loc).into_response();
    }
    // M97 Task 5：语言取请求头（cookie/Accept-Language），title 键化 +
    // 壳导航组换译；zh 路径与旧 `page(LOGIN_TITLE, LOGIN_BODY)` 输出
    // 逐字节等值（zh 字典值即原文）。
    let lang = crate::i18n::header_lang(&headers);
    Html(crate::ui::page_named(
        lang,
        &crate::i18n::ui_t(lang, "shell.title.login"),
        "",
        LOGIN_BODY,
        false,
    ))
    .into_response()
}

/// Location 查询值百分号编码（ui.rs `urlencode` 同形：非保留字符直通、
/// 其余 `%XX` 大写——auth.rs 自持副本避免跨模块 pub 化）。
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

/// `GET /login` 查询参数（M73 Task 2）：仅 `next`（可选）。
#[derive(Deserialize, Default)]
pub(crate) struct LoginPageQuery {
    #[serde(default)]
    next: Option<String>,
}

/// 登录后回跳地址白名单（M73 Task 2，防开放重定向）：非空 && 以 `/`
/// 开头 && 不以 `//` 开头 && 不含 `\` && 不含控制字符 → `Some(原值)`。
/// 协议相对 `//evil.com`、反斜杠 `\evil.com`（部分浏览器把 `\` 当 `/`
/// 解析成协议相对跳转）、绝对 URL `https://evil.com`、空串全拒——只放
/// 行站内相对路径。
fn sanitize_next(n: &str) -> Option<&str> {
    let ok = !n.is_empty()
        && n.starts_with('/')
        && !n.starts_with("//")
        && !n.contains('\\')
        && !n.chars().any(|c| c.is_control());
    ok.then_some(n)
}

/// `POST /login` 表单入参（M50 Task 7）：缺键容缺省空串——空值由管道
/// 收口（username 白名单 400 / 空密码早拒 401），不依赖表单必填位。
/// M73 Task 2 增 `next`（缺省空串——回跳地址白名单由 [`sanitize_next`]
/// 收口，空串 = 无回跳落 `/` 现状）。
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
/// （不回填凭证）；**未配置 → 404**（先于表单解析判定——与
/// `/api/auth/login` 同口径，能力不暴露；中间件已兜无凭证请求的 401）。
/// M97 Task 5：拒绝文案双语——语言取本 POST 请求头（cookie lt-lang →
/// Accept-Language → 缺省 zh），经 `login.err.*` 键查译（zh 值 = 原文
/// 逐字，零漂移）；文案经 303 的 `err=` 查询参数送达静态页横幅。
///
/// M54 Task 3 起 `cookie_secure` 经 [`login_route`] 闭包捕获传入（配置
/// 单源在身份表——表单 handler 的状态面是 `AppState`，取不到身份表）。
pub(crate) async fn login_submit(
    st: Arc<crate::AppState>,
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
    // 表单无 TTL 输入位 → 恒 0 = 永久（M54 Task 2：TTL 只做 REST/CLI
    // 按次可选——R-M54-2）
    match crate::login::login_core(&st, &username, &f.password, "web", 0).await {
        Ok((token, _created)) => {
            // M73 Task 2：表单携带 next 且过白名单 → 登录后回跳该值
            //（OAuth authorize 回跳链）；无 next / 白名单拒 → 302 /
            //（现状零漂移）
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
    }
}

/// 登录失败引导（2026-12-01 静态化改道）：303 → `/app/login?err=<编码
/// 文案>`（静态页渲染横幅；不回填凭证、next 不回显——失败重试沿无
/// next 现状）。拒绝原因语义由文案承载（状态码不再外显——浏览器跟随
/// 303 后页面同形）。
fn login_denied_page(_code: StatusCode, msg: &str) -> Response {
    Redirect::to(&format!("/app/login?err={}", urlencode(msg))).into_response()
}

/// 登录成功：Set-Cookie + 302（M73 Task 2 起 `next` 过白名单回跳该值，
/// 否则 `/` 现状——cookie 参数与 `?token=` 换发流同款，单一格式权威
/// [`set_auth_cookie`]）。
fn login_success_response(token: &str, cookie_secure: bool, next: Option<&str>) -> Response {
    let mut resp = found_redirect(next.unwrap_or("/"));
    set_auth_cookie(&mut resp, token, cookie_secure);
    resp
}

/// `/login` 路由工厂（M50 Task 7 GET 条件渲染 + POST 表单壳；M54
/// Task 3 起 POST 经闭包捕获 `cookie_secure`——配置单源在身份表
/// [`AuthIdentities::cookie_secure`]，表单流与 `?token=` 换发流（中间件
/// 直读）同吃同一开关）。挂载面见 `build_router_with_identities`。
pub(crate) fn login_route(
    cookie_secure: bool,
) -> axum::routing::MethodRouter<Arc<crate::AppState>> {
    axum::routing::get(login_page).post(
        move |State(st): State<Arc<crate::AppState>>,
              headers: HeaderMap,
              form: Result<Form<LoginForm>, FormRejection>| {
            login_submit(st, headers, form, cookie_secure)
        },
    )
}

/// 鉴权中间件本体（`from_fn_with_state` 挂载，state = token 身份表）。
///
/// 判定顺序：GET `?token=` 换 cookie 优先（命中身份表即 302+Set-Cookie，
/// cookie 值 = 呈递的那枚 token）；随后三通道并列恒时比较（每通道对全表
/// 逐枚比较，三通道全部算完才取首个命中——Bearer > X-Lingtai-Token >
/// cookie，无优先级短路）；三通道未命中后 JWT 第五通道（M73 Task 3：
/// Bearer 三段 heuristic + oauth 在场 → HS256 验签注入）；通过即注入
/// [`AuthContext`] 进 request
/// extensions（M76 起同插 [`lingtai_mcp::MemIdentity`]——MCP 工具层
/// 钳制锚）再放行（`/mcp` 非超管 403 门已随 M76 退役——R-M76-4，工具
/// 层身份钳制护持）。未通过按面分流——`/api/*`、`/mcp`
/// 与一切非 GET → 401（三段 Bearer 验签失败带 `invalid_token`；`/mcp`
/// 无凭证且 oauth 在场带 `resource_metadata` 发现锚），UI GET → 302
/// `/login`（GET `/login` 本身放行）。
/// M50 Task 4 起 ldap 已配置时 POST `/api/auth/login` / POST `/login`
/// 免鉴权放行（登录前无身份；未配置时 `/api/auth/login` 恒 404、
/// `/login` 无凭证 401——带有效凭证穿到 handler 亦 404，能力不暴露）。
pub(crate) async fn auth_mw(
    State(ids): State<AuthIdentities>,
    req: Request,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();

    // ?token= 换 cookie（仅 GET）：命中身份表 → 302 回原路径 + Set-Cookie
    if method == Method::GET {
        if let Some(query) = req.uri().query() {
            let split = split_token_query(query);
            if let Some(t) = split.token.as_deref() {
                if ids.resolve(t).await.is_some() {
                    return exchange_response(&path, split.rest.as_deref(), t, ids.cookie_secure);
                }
            }
        }
    }

    // 三通道并列（R-M8-2）：三组解析全部执行（绑定量无短路），之后按
    // Bearer > X-Lingtai-Token > cookie 取首个命中身份注入 extensions
    let (bearer_hit, x_hit, cookie_hit) = {
        let headers = req.headers();
        (
            ids.resolve(bearer_token(headers)).await,
            ids.resolve(x_lingtai_token(headers)).await,
            ids.resolve(cookie_token(headers)).await,
        )
    };
    if let Some(ctx) = bearer_hit.or(x_hit).or(cookie_hit) {
        // M9-T4 门退役（M76 R-M76-4）：/mcp 非超管 403 门移除——工具层身份
        // 钳制（lingtai-mcp resolve_scope/owner/行级门）护持下普通用户可入
        // （scope 恒 personal:<sub>）；M73 OAuth 普通用户 JWT 与旧通道非超管
        // token 直连同权（被钳制）。门的存在理由（MemServer 无逐请求身份、
        // scope 客户端声明可越权）已被 M76 身份贯穿根除。
        let mut req = req;
        // M76（T3）双插身份：AuthContext（serve 内部消费）+ MemIdentity
        // （MCP 工具层钳制锚，lingtai-mcp 类型——extensions 顺流进 rmcp
        // 会话）。先插 MemIdentity 再 move AuthContext（单次 clone）。
        req.extensions_mut().insert(lingtai_mcp::MemIdentity {
            user: ctx.user.clone(),
            is_super: ctx.is_super,
        });
        req.extensions_mut().insert(ctx);
        return next.run(req).await;
    }

    // M73 Task 3：JWT 第五通道（R-M73-4——`/oauth/token` 签发的 access
    // token）。三通道未命中后判定：Bearer 值**三段 heuristic**（含两个
    // `.`）且 `jwt_key` 在场（= oauth 在场）才进 HS256 验签；oauth 未配
    // 时三段 Bearer 不进本判定，落回既有 401（无效 Bearer 现状零漂移）。
    // now 用系统时钟——auth_mw 无注入面（exp 边界的注入时钟测试在
    // oauth_flow 的 token 签发侧做）。
    let bearer_raw = bearer_token(req.headers()).to_string();
    let jwt_presented = bearer_raw.split('.').count() == 3;
    if jwt_presented && ids.jwt_key.is_some() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("系统时钟早于 UNIX_EPOCH（不应发生）")
            .as_secs();
        match ids
            .jwt_key
            .as_deref()
            .and_then(|key| crate::oauth::verify_jwt(&bearer_raw, key, now))
            .and_then(|claims| {
                // sub 是身份凭证的主体：缺失/非字符串/空串即无主体，
                // fail-closed 按验签失败收口（`?` 出 None）。super 缺省
                // false——无 claim 即不提权（fail-closed）
                Some(AuthContext {
                    user: claims
                        .get("sub")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())?
                        .to_string(),
                    is_super: claims
                        .get("super")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                })
            }) {
            Some(ctx) => {
                // M9-T4 门退役（M76 R-M76-4）：/mcp 非超管 403 门移除——工具层身份
                // 钳制（lingtai-mcp resolve_scope/owner/行级门）护持下普通用户可入
                // （scope 恒 personal:<sub>）；M73 OAuth 普通用户 JWT 与旧通道非超管
                // token 直连同权（被钳制）。门的存在理由（MemServer 无逐请求身份、
                // scope 客户端声明可越权）已被 M76 身份贯穿根除。
                let mut req = req;
                // M76（T3）双插身份：AuthContext（serve 内部消费）+
                // MemIdentity（MCP 工具层钳制锚，lingtai-mcp 类型——
                // extensions 顺流进 rmcp 会话）。先插 MemIdentity 再 move
                // AuthContext（单次 clone）。
                req.extensions_mut().insert(lingtai_mcp::MemIdentity {
                    user: ctx.user.clone(),
                    is_super: ctx.is_super,
                });
                req.extensions_mut().insert(ctx);
                return next.run(req).await;
            }
            // 三段在场 + jwt_key 在场但验签/形态失败 → 401 invalid_token
            //（RFC 6750 §3 错误挑战形态——区别于无凭证的发现锚挑战头）
            None => return invalid_token_response(),
        }
    }

    // M50 Task 4：login 免鉴权公开端点——登录前无身份可言（spec §3，
    // 同 GET /login 提示页公开先例）。ldap 已配置（`ldap_login_open`）时
    // POST `/api/auth/login`（REST，管道在 [`crate::login`]）与 POST
    // `/login`（UI 表单）放行——语义由各自 handler 收口；未配置时两者
    // 均不出登录面：`/api/auth/login` 恒 404（handler 的 NotConfigured
    // 同语义，此处兜住无凭证请求），`/login` 无凭证落回下方既有 401
    // （Task 7 起 handler 对带有效凭证穿到路由的请求回 404——与 REST
    // 面同口径，能力不暴露）。
    if method == Method::POST && (path == "/api/auth/login" || path == "/login") {
        if ids.ldap_login_open {
            return next.run(req).await;
        }
        if path == "/api/auth/login" {
            return StatusCode::NOT_FOUND.into_response();
        }
    }

    // M73 Task 2：oauth 端点组公开免鉴权放行（沿 M50 Task 4 login 放行
    // 先例的判定段）——well-known×2 元数据发现、register 开放注册
    //（R-M73-3：public client 无认证）、token 换发（Task 3 落地——
    // PKCE/client 绑定校验自带语义）与 GET/POST
    // `/oauth/authorize` 亦公开——handler 自判登录态：匿名 302
    // `/login?next=` 回跳是设计行为，中间件不得先拦成 401/通用跳转。
    // 这些路由仅在 `[auth.oauth]` 在场时挂载——不在场时判定落不到
    // handler 也无害（404 由 router 自然出）。
    if matches!(
        (method.as_str(), path.as_str()),
        ("GET", "/.well-known/oauth-authorization-server")
            | ("GET", "/.well-known/oauth-protected-resource")
            | ("POST", "/oauth/register")
            | ("POST", "/oauth/token")
            | ("GET", "/oauth/authorize")
            | ("POST", "/oauth/authorize")
    ) {
        return next.run(req).await;
    }

    // 静态资源与静态前端公开（2026-12-01 免编译迭代，十入口全量铺开）：
    // GET `/static/*`（css/js/html）与 `/app/*`（静态页壳）无数据面——数据
    // 全经 REST 走下方既有鉴权；公开的必要理由：静态登录页 `/app/login`
    // 自身引用 `/static/css/app.css`（未登录渲染需要样式，302 会让 CSS
    // 请求拿到登录页 HTML）；未配置 LDAP 形态的 Rust 登录提示页引用
    // `/static/app.css` 同理。防穿越由 handler 收口（路径段白名单）。
    if method == Method::GET && (path.starts_with("/static/") || path.starts_with("/app/")) {
        return next.run(req).await;
    }

    // 未通过：/login 提示页公开（GET 且零数据）；/api/*、/mcp 与非 GET → 401；
    // 其余（UI GET）→ 302 /login 引导
    if method == Method::GET && path == "/login" {
        return next.run(req).await;
    }
    if path.starts_with("/api") || path == "/mcp" || method != Method::GET {
        // M73 Task 3（R-M73-5）：/mcp 无凭证 + oauth 在场 → 401 带
        // resource_metadata 发现锚（MCP client 经此取 RS 元数据
        // `/.well-known/oauth-protected-resource` 找 AS）。三段 Bearer
        // 形态已在上方 JWT 判定收口（失败早退 invalid_token），落到这里
        // 的 /mcp 必是无任何凭证形态（Bearer 非三段按无凭证论）。oauth
        // 不在场（jwt_key None）= 既有 unauthorized_response 原样零漂移。
        if path == "/mcp" && ids.jwt_key.is_some() && !jwt_presented {
            return mcp_challenge_response();
        }
        return unauthorized_response();
    }
    found_redirect("/login")
}

// ---- 三通道凭证提取（缺失/不可解析 → ""，与空串凭证同拒） ----

/// `Authorization: Bearer <t>` → t（scheme 大小写不敏感，RFC 7235）。
///（pub(crate)：M68 限流中间件同源消费——三通道提取不复制口径。）
pub(crate) fn bearer_token(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, rest)| rest.trim())
        .unwrap_or("")
}

/// `X-Lingtai-Token: <t>` → t。
pub(crate) fn x_lingtai_token(headers: &HeaderMap) -> &str {
    headers
        .get("x-lingtai-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("")
}

/// cookie `lingtai_auth=<t>` → t（多条 Cookie 头、多对 cookie 中找首个）。
pub(crate) fn cookie_token(headers: &HeaderMap) -> &str {
    for value in headers.get_all(header::COOKIE) {
        let Ok(v) = value.to_str() else { continue };
        for pair in v.split(';') {
            if let Some(t) = pair.trim().strip_prefix(&format!("{AUTH_COOKIE}=")) {
                return t;
            }
        }
    }
    ""
}

// ---- 查询串拆解（?token= 换 cookie 流） ----

/// 查询串拆解结果：`token` 参数值（解码后）与去 token 的其余查询串
/// （无剩余参数 → None，回跳不带尾随 `?`）。
struct SplitQuery {
    token: Option<String>,
    rest: Option<String>,
}

/// 拆出 `token` 参数（首个出现者生效，重复出现不覆盖也不回填进 rest），
/// 其余参数按原语义重编码保留（百分号转义往返等价）。
fn split_token_query(query: &str) -> SplitQuery {
    let mut token = None;
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        if k == "token" {
            if token.is_none() {
                token = Some(v.into_owned());
            }
        } else {
            ser.append_pair(&k, &v);
        }
    }
    let rest = ser.finish();
    SplitQuery {
        token,
        rest: (!rest.is_empty()).then_some(rest),
    }
}

// ---- 响应组装 ----

/// 401（JSON 错误体与 REST 错误面同形 + `WWW-Authenticate: Bearer`）。
fn unauthorized_response() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(serde_json::json!({ "error": "unauthorized" })),
    )
        .into_response()
}

/// 401 + `WWW-Authenticate: Bearer error="invalid_token"`（M73 Task 3：
/// 三段 Bearer 进了 JWT 判定但验签/claims 形态失败——RFC 6750 §3 的
/// 错误挑战形态；响应体与 [`unauthorized_response`] 同形）。
fn invalid_token_response() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer error=\"invalid_token\"")],
        Json(serde_json::json!({ "error": "unauthorized" })),
    )
        .into_response()
}

/// 401 + `WWW-Authenticate: Bearer resource_metadata=…, error="invalid_token"`
/// （M73 Task 3，R-M73-5：`/mcp` 无凭证且 oauth 在场的发现锚挑战头——
/// MCP client 由此取 `/.well-known/oauth-protected-resource` 元数据找
/// AS 走授权流；resource 相对路径 = 同源发现，RFC 9728 形态）。
fn mcp_challenge_response() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            "Bearer resource_metadata=\"/.well-known/oauth-protected-resource\", \
             error=\"invalid_token\"",
        )],
        Json(serde_json::json!({ "error": "unauthorized" })),
    )
        .into_response()
}

/// 302 Found（计划指定语义；axum `Redirect` 无 302 变体，手工组装）。
///（pub(crate)：M73 Task 2 起 oauth.rs 的 authorize 跳转同源消费，不
/// 复制组装口径。）
pub(crate) fn found_redirect(location: &str) -> Response {
    let mut resp = StatusCode::FOUND.into_response();
    // Location 值来自请求 URI 的百分号转义 ASCII——from_str 仅剩防御位
    if let Ok(v) = axum::http::HeaderValue::from_str(location) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    resp
}

/// `?token=` 有效命中：Set-Cookie（HttpOnly/SameSite=Lax/Path=/，
/// cookie_secure 开时尾追 Secure）+ 302 回原路径（token 剥离；
/// `/login` 命中则回首页——已登录不再停提示页）。
fn exchange_response(path: &str, rest: Option<&str>, token: &str, cookie_secure: bool) -> Response {
    let location = if path == "/login" {
        "/".to_string()
    } else {
        match rest {
            Some(r) => format!("{path}?{r}"),
            None => path.to_string(),
        }
    };
    let mut resp = found_redirect(&location);
    set_auth_cookie(&mut resp, token, cookie_secure);
    resp
}

/// 登录 cookie 下发（HttpOnly/SameSite=Lax/Path=/；M54 Task 3 起
/// `cookie_secure` 开时尾追 `; Secure`——仅 HTTPS 发送，缺省关时串
/// 逐字节不变零漂移）：`?token=` 换发流与表单登录流（M50 Task 7）
/// 共用——cookie 参数单一格式权威。token 由服务端生成（64 hex，
/// URL/Cookie 安全字符）或来自请求 URI 的百分号转义 ASCII——from_str
/// 失败仅剩防御位（warn 不阻断）。
fn set_auth_cookie(resp: &mut Response, token: &str, secure: bool) {
    let mut cookie = format!("{AUTH_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/");
    if secure {
        cookie.push_str("; Secure");
    }
    match axum::http::HeaderValue::from_str(&cookie) {
        Ok(v) => {
            resp.headers_mut().insert(header::SET_COOKIE, v);
        }
        Err(_) => tracing::warn!(
            "auth_token 含 Cookie 头非法字符，登录 cookie 无法下发——请改用 URL/Cookie 安全字符（如 hex）"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 凭证提取 ----

    fn headers(pairs: &[(axum::http::HeaderName, &str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(k.clone(), axum::http::HeaderValue::from_str(v).unwrap());
        }
        m
    }

    #[test]
    fn bearer_token_parses_scheme_case_insensitive() {
        let auth = axum::http::HeaderName::from_static("authorization");
        assert_eq!(
            bearer_token(&headers(&[(auth.clone(), "Bearer tok-1")])),
            "tok-1"
        );
        assert_eq!(
            bearer_token(&headers(&[(auth.clone(), "bearer tok-1")])),
            "tok-1"
        );
        assert_eq!(
            bearer_token(&headers(&[(auth.clone(), "BEARER tok-1")])),
            "tok-1"
        );
        // 非 Bearer scheme / 缺 scheme / 缺头 → ""
        assert_eq!(bearer_token(&headers(&[(auth, "Basic dXNlcg==")])), "");
        assert_eq!(
            bearer_token(&headers(&[(
                axum::http::HeaderName::from_static("authorization"),
                "tok-1"
            )])),
            ""
        );
        assert_eq!(bearer_token(&HeaderMap::new()), "");
    }

    #[test]
    fn cookie_token_finds_lingtai_auth_pair() {
        let cookie = axum::http::HeaderName::from_static("cookie");
        assert_eq!(
            cookie_token(&headers(&[(cookie.clone(), "lingtai_auth=tok-1")])),
            "tok-1"
        );
        assert_eq!(
            cookie_token(&headers(&[(
                cookie.clone(),
                "a=1; lingtai_auth=tok-1; b=2"
            )])),
            "tok-1"
        );
        // 多条 Cookie 头：任一命中
        let mut m = HeaderMap::new();
        m.append(
            header::COOKIE,
            axum::http::HeaderValue::from_str("a=1").unwrap(),
        );
        m.append(
            header::COOKIE,
            axum::http::HeaderValue::from_str("lingtai_auth=tok-2").unwrap(),
        );
        assert_eq!(cookie_token(&m), "tok-2");
        // 同名前缀不误中（lingtai_authx=）
        assert_eq!(
            cookie_token(&headers(&[(cookie, "lingtai_authx=tok-3")])),
            ""
        );
        assert_eq!(
            cookie_token(&headers(&[(
                axum::http::HeaderName::from_static("cookie"),
                "other=1"
            )])),
            ""
        );
        assert_eq!(cookie_token(&HeaderMap::new()), "");
    }

    // ---- 查询串拆解 ----

    /// 登录回跳白名单（M73 Task 2）：站内相对路径放行；协议相对 /
    /// 反斜杠 / 绝对 URL / 空串 / 控制字符全拒（防开放重定向）。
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

    #[test]
    fn split_token_query_variants() {
        // 仅 token → rest None（回跳不带尾随 ?）
        let s = split_token_query(&format!("token={TOKEN}"));
        assert_eq!(s.token.as_deref(), Some(TOKEN));
        assert_eq!(s.rest, None);
        // 其余参数保留（token 在首）
        let s = split_token_query(&format!("token={TOKEN}&q=%E7%81%B5&n=1"));
        assert_eq!(s.token.as_deref(), Some(TOKEN));
        assert_eq!(s.rest.as_deref(), Some("q=%E7%81%B5&n=1"));
        // token 在中/尾、百分号解码（重编码取 form 规范形：空格 → '+'）
        let s = split_token_query("q=a%20b&token=tok%2Fx&z=1");
        assert_eq!(s.token.as_deref(), Some("tok/x"));
        assert_eq!(s.rest.as_deref(), Some("q=a+b&z=1"));
        // 无 token 参数
        let s = split_token_query("q=1");
        assert_eq!(s.token, None);
        assert_eq!(s.rest.as_deref(), Some("q=1"));
        // 重复 token：首个生效
        let s = split_token_query("token=a&token=b");
        assert_eq!(s.token.as_deref(), Some("a"));
        assert_eq!(s.rest, None);
    }

    const TOKEN: &str = "sekret-token-m8";

    // ---- M9-T1：token→user 解析矩阵 ----

    /// 三用户 DB 身份源夹具（M15 夹具迁移，替代旧 `multi` 静态表）：
    /// alice/bob 普通行 + root（is_admin）行直落 users 表——单元测试没有
    /// router 面，DAO 即生产写入面（集成面的 `create_user_via_api` 走
    /// HTTP 同链路，见 tests/users.rs）。
    async fn m9_ids() -> AuthIdentities {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        std::mem::forget(dir); // Lingtai（tantivy 收尾线程）存活期覆盖目录
        for (name, token, is_admin) in [
            ("alice", "tok-alice", false),
            ("bob", "tok-bob", false),
            ("root", "tok-root", true),
        ] {
            lingtai_core::backend::StoreBackend::create_user(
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

    // ---- M9-T1：中间件注入探针（AuthContext 进 request extensions） ----

    use axum::extract::Extension;
    use tower::ServiceExt as _;

    /// 探针 handler：回显 extensions 里的 AuthContext（T3 起真实 handler
    /// 以同一提取方式消费身份）。
    async fn identity_probe(Extension(ctx): Extension<AuthContext>) -> Response {
        Json(serde_json::json!({ "user": ctx.user, "is_super": ctx.is_super })).into_response()
    }

    /// 挂鉴权中间件的探针 router（UI GET 语义面：无凭证 302 /login）。
    fn probe_router(ids: AuthIdentities) -> axum::Router {
        axum::Router::new()
            .route("/probe", axum::routing::get(identity_probe))
            .layer(axum::middleware::from_fn_with_state(ids, auth_mw))
    }

    /// GET /probe + 单头 → (status, 回显 JSON)。
    async fn probe(ids: &AuthIdentities, k: &str, v: String) -> (StatusCode, serde_json::Value) {
        let resp = probe_router(ids.clone())
            .oneshot(
                Request::builder()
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
        let resp = probe_router(m9_ids().await)
            .oneshot(
                Request::builder()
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

    // ---- M9-T2：username 白名单 + role_for 全矩阵（R-M9-3） ----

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
