//! Token 鉴权中间件 + `/login` 提示页（M8-T1，裁定 R-M8-1/2/3；M9-T1
//! 升级为多用户身份层，R-M9-1/2；M15 起身份源迁库——users 表 + bootstrap
//! 超管两源，R-M15-1/2）。
//!
//! - **覆盖面**：挂在 [`crate::build_router_with_auth`] /
//!   [`crate::build_router_with_identities`] 最外层——`/api/*`、
//!   UI 全路由与 `/mcp`（`route_service` 挂载，layer 在其后加即覆盖）全走
//!   本中间件；开启态公开端点：`/login` 页（零数据；ldap 已配置时为
//!   表单，Task 7）+ ldap 已配置时的 POST `/api/auth/login` / POST
//!   `/login`（M50 登录面，免鉴权——登录前无身份；未配置时恒 404/401，
//!   能力不暴露）。
//! - **UI login 流（M50 Task 7 起）**：GET 无凭证 → 302 `/login`；任意页
//!   GET 带有效 `?token=<t>` → Set-Cookie（HttpOnly/SameSite=Lax/Path=/）+ 302 回
//!   原路径（token 参数剥离，其余查询参数保留；cookie 值 = 呈递
//!   的那枚 token——多用户下身份随 cookie 走）；POST 无凭证 → 401
//!   （POST 不做换 cookie——表单/JSON body 不会被 302 重放）；`/login`
//!   页本身公开——未配置态为静态提示页（M8 起逐字节零漂移），ldap
//!   配置态为表单（POST 经 [`login_submit`] → [`crate::login::login_core`]
//!   → Set-Cookie + 302 `/`；失败重渲染带横幅不回填密码；未配置态
//!   handler 恒 404）。
//! - **三通道并列**（R-M8-2）：`Authorization: Bearer <t>` ==
//!   `X-Lingtai-Token: <t>` == cookie `lingtai_auth=<t>`，任一命中即过；
//!   三通道**都算完**才出结论（无优先级短路——时序不泄露命中的是哪个
//!   通道）。bootstrap 静态表比较恒时（手写 XOR fold，不引依赖；对全表
//!   逐枚比较，不提前退出）；users 表路径是 sha256 哈希等值查表（高熵
//!   token 的标准安全查表，R-M15-1）。
//! - **JWT 第五通道**（M73，R-M73-4）：三通道未命中后，`Authorization:
//!   Bearer <JWT>` 三段形态（heuristic：值含两个 `.`）且 `[auth.oauth]`
//!   在场（[`AuthIdentities::jwt_key`] 在场性同源）→ HS256 验签
//!   （[`crate::oauth::verify_jwt`]）注入身份（super claim 缺省 false
//!   fail-closed）；普通用户 JWT 直连 `/mcp` 由工具层钳制（M76 门退役，
//!   R-M76-4）。
//!   验签失败 401 带 `error="invalid_token"`；`/mcp` 无凭证且 oauth 在场
//!   的 401 带 `resource_metadata` 发现锚（R-M73-5）。oauth 未配 = 通道
//!   不激活（三段 Bearer 照旧 401，零漂移）。
//! - **身份源**（M15，R-M15-2）：`[server] auth_token` = bootstrap 超管
//!   （恒映射超管 "default"）+ users 表（`sha256(token)` 等值查，
//!   `disabled_at IS NULL` 过滤——禁用即凭证失效；`is_admin` = 超管旁路
//!   一切 scope ACL）。`[auth] tokens/admins` 配置段已移除（启动遇段即
//!   报错附迁移指引，R-M15-3）。校验通过即把
//!   [`AuthContext{user, is_super}`](AuthContext) 注入 request
//!   extensions（T2/T3 消费——scope ACL 判定与 actor 审计的输入）；
//!   M76 起同插 [`lingtai_mcp::MemIdentity`]（MCP 工具层钳制锚——两
//!   类型并存，依赖方向 serve→mcp 不变）；
//!   单 token 模式同样注入（user "default"，恒超管——现状行为零漂移）。
//!   username 白名单（[`valid_username`]）沿用；[`role_for`] 按 R-M9-3
//!   矩阵 + M48 五层序判 scope 角色（T3 执行面消费）；M9-T3 起
//!   [`ScopeGuard`] 以"每请求一次快照"（M48 起三份：ACL + 本人成员行 +
//!   private 根集合）逐 handler 判定（403 = [`Denial`]），actor
//!   审计走 [`ScopeGuard::actor`]（`human:<user>`）。
//! - **通道与协议面**（R-M8-3）：/mcp streamable-http 客户端走 header
//!   （Bearer/X-Lingtai-Token，cookie 不适用）；cookie 是 UI 专属。
//! - **403 语义**（M9-T1 定义，T3 落矩阵执行）：已认证但身份不具所需
//!   角色 → [`forbidden`]（仅多用户模式可达——单 token 恒超管无 403 面）。
//!   M9-T4 的「直挂 `/mcp` 非超管一律 403」门已随 M76 退役（R-M76-4）
//!   ——工具层身份钳制（lingtai-mcp resolve_scope/owner/行级门）护持下
//!   普通用户直连可用（scope 恒 `personal:<sub>`）。
//! - **关闭态**：中间件不挂（[`crate::build_router`] 直通），与 M1 起的
//!   现状逐字节一致。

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

/// 单 token 快捷方式（`[server] auth_token`）映射的固定用户名
/// （R-M9-2）：持该 token 即超管 "default"。
pub const SUPER_USER: &str = "default";

/// 请求身份（M9-T1）：中间件校验通过后注入 request extensions，
/// T2/T3 消费（scope ACL 判定 / actor 审计的输入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// token 解析出的用户名（users 表行；bootstrap 快捷方式为
    /// [`SUPER_USER`]）。
    pub user: String,
    /// 超管（users 表 `is_admin`；bootstrap 快捷方式恒 true）——
    /// T2/T3 起超管旁路一切 scope ACL。
    pub is_super: bool,
}

/// token 身份表（中间件状态）：**两源**——静态表（bootstrap token）与
/// users 表 DB 身份源（M15，R-M15-1/2）。静态表恒 ≤1 行（bootstrap
/// `[server] auth_token` → 超管 "default"；M9 的 `[auth] tokens` 多用户
/// 静态表已随配置段移除而退役——多用户身份一律走 users 表，R-M15-3）。
/// 空静态表且无 DB 源 = deny-all（空 token 兜底沿 M8）。
#[derive(Clone)]
pub struct AuthIdentities {
    /// (token, username)，按 token 字典序定型（比较序不随构造漂移）。
    entries: Vec<(String, String)>,
    /// DB 身份源（users 表，M15）：每请求 sha256 → 等值查（disabled 过滤）
    /// → `AuthContext{user, is_admin}`。None = 纯静态表形态（单 token 兼容
    /// 路径——零 DB 依赖，M8 起行为零漂移）。
    store: Option<Arc<Lingtai>>,
    /// LDAP login 免鉴权放行位（M50 Task 4）：`[auth.ldap]` 已配置 = true
    /// ——生产由 `run()` 装配传入（ldap 段在场同源开），测试经
    /// [`Self::with_ldap_login`] 注入。false = 未配置（现状零漂移：
    /// 中间件对 `POST /api/auth/login` 出 404，能力不暴露）。
    ldap_login_open: bool,
    /// 登录 cookie Secure 位（M54 Task 3，SEC-3）：`[server]
    /// cookie_secure = true` 时 `run()` 装配经 [`Self::with_cookie_secure`]
    /// 开——`?token=` 换发流（中间件直读）与 `/login` 表单流（挂载面
    /// 闭包经 [`Self::cookie_secure`] 捕获）同吃。缺省 false = cookie
    /// 串逐字节不变（零漂移）。
    cookie_secure: bool,
    /// JWT 验签密钥（M73 Task 3 第五通道）：`[auth.oauth]` 在场时由装配面
    /// （`build_router_with_identities`）填 `signing_key` 字节——**在场性
    /// = oauth 在场性**（auth_mw 的 Bearer JWT 判定与 `/mcp` 无凭证挑战
    /// 头两处同源消费该语义）。None = oauth 未配（JWT 通道不激活，三段
    /// Bearer 落回既有 401，零漂移）。密钥值不进 Debug 输出（凭证卫生，
    /// 同 entries 脱敏口径）。
    pub(crate) jwt_key: Option<Vec<u8>>,
}

/// 手写 Debug（R-M15-1 凭证卫生）：token 值**不进 Debug 输出**（旧 derive
/// 会把静态表 token 整串打进测试失败信息）——只打枚数与形态概要。
impl std::fmt::Debug for AuthIdentities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthIdentities")
            .field(
                "entries",
                &format_args!("<{} 枚（token 值已脱敏）>", self.entries.len()),
            )
            .field("store", &self.store.is_some())
            .finish()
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

impl AuthIdentities {
    /// 单 token 快捷形态（M8 兼容）：`[server] auth_token` → 超管
    /// [`SUPER_USER`]。空串入参 = 空表 deny-all（`run()` 侧启动已对空串
    /// 明确报错；此处防御位沿 M8 `usable` 语义，绝不因空串放行）。
    pub fn single_super(token: String) -> Self {
        if token.is_empty() {
            return Self {
                entries: Vec::new(),
                store: None,
                ldap_login_open: false,
                cookie_secure: false,
                jwt_key: None,
            };
        }
        Self {
            entries: vec![(token, SUPER_USER.to_string())],
            store: None,
            ldap_login_open: false,
            cookie_secure: false,
            jwt_key: None,
        }
    }

    /// **生产形态**（M15，R-M15-2）：bootstrap token（恒超管 "default"，
    /// 常量时间比较照旧）+ users 表 DB 身份源（sha256 等值查）。两源同
    /// token 撞值时认证以 bootstrap 优先（启动侧 `effective_auth_identities`
    /// 探测并 warn——2^256 理论不可达）。
    ///
    /// （M9 的 `[auth] tokens` 多用户静态表构造 `multi` 已随夹具迁移
    /// 退役——多用户身份唯一供给路径是 `POST /api/users` 建号。）
    pub fn db_backed(bootstrap: Option<String>, lt: Arc<Lingtai>) -> Self {
        let mut ids = bootstrap.map_or_else(
            || Self {
                entries: Vec::new(),
                store: None,
                ldap_login_open: false,
                cookie_secure: false,
                jwt_key: None,
            },
            Self::single_super,
        );
        ids.store = Some(lt);
        ids
    }

    /// 开 LDAP login 免鉴权放行位（M50 Task 4，链式）：`[auth.ldap]` 在场
    /// 时 `run()` 装配调用（测试同源注入）——中间件据此放行 POST
    /// `/api/auth/login` 与 POST `/login`。缺省关（未配置 = 现状零漂移）。
    pub fn with_ldap_login(mut self) -> Self {
        self.ldap_login_open = true;
        self
    }

    /// 开登录 cookie Secure 位（M54 Task 3，SEC-3，链式）：`[server]
    /// cookie_secure = true` 时 `run()` 装配调用（测试经
    /// `build_router_with_identities` 同源注入）。缺省关（cookie 串不含
    /// Secure，零漂移）。
    pub fn with_cookie_secure(mut self, secure: bool) -> Self {
        self.cookie_secure = secure;
        self
    }

    /// 登录 cookie Secure 位读数（M54 Task 3）：挂载面
    /// （`build_router_with_identities`）为 `/login` 表单流取值——表单
    /// handler 的状态面是 `AppState`，而 cookie 配置单源在本身份表
    /// （`?token=` 换发流由中间件直读同字段）。
    pub(crate) fn cookie_secure(&self) -> bool {
        self.cookie_secure
    }

    /// 静态表解析（bootstrap）：**全表比较完**才出结论（M8 恒时纪律——
    /// 不提前退出，比较次数只随表长变化，不泄露命中的是哪枚 token）。
    /// 空表恒 None；命中恒超管（静态表现仅 bootstrap 行——`[auth] admins
    /// 列表随配置段移除而消亡，多用户的超管语义在 users 表 `is_admin`）。
    fn resolve_static(&self, presented: &str) -> Option<AuthContext> {
        let mut matched: Option<&str> = None;
        for (token, user) in &self.entries {
            // 比较恒先算（命中后继续比完余表——`hit` 变量不短路）
            let hit = constant_time_eq(presented.as_bytes(), token.as_bytes());
            if hit && matched.is_none() {
                matched = Some(user.as_str());
            }
        }
        matched.map(|user| AuthContext {
            user: user.to_string(),
            is_super: true,
        })
    }

    /// 呈递 token → 身份（M15 两源）：① 静态表（bootstrap）恒时全表比较
    /// ——bootstrap 命中即超管 "default"（双源撞值时优先，见
    /// [`AuthIdentities::db_backed`]）；② 未命中且带 DB 身份源 →
    /// `sha256(token)` 对 users 表等值查（`disabled_at IS NULL` 过滤——
    /// 禁用即凭证失效；高熵 token 的哈希等值查表即安全查表，R-M15-1）。
    /// 读库失败 **fail-closed**（按未命中处理 → 401，error 日志留痕）。
    ///
    /// 空 token 早退（审查小修）：空/非空不是秘密（长度本就折叠进恒时比较
    /// 的累加器，M8 纪律同口径），且空串不可能命中任何源——早退省掉无凭证
    /// 请求三通道各一次的 `sha256("")` users 表等值探测；非空 token 的比较
    /// 路径不变，不损恒时纪律。
    pub(crate) async fn resolve(&self, presented: &str) -> Option<AuthContext> {
        if presented.is_empty() {
            return None;
        }
        if let Some(ctx) = self.resolve_static(presented) {
            return Some(ctx);
        }
        let lt = self.store.as_ref()?;
        let hash = sha256_hex(presented);
        match lingtai_core::backend::StoreBackend::find_user_by_token_hash(&*lt.store, &hash).await
        {
            Ok(Some(u)) => Some(AuthContext {
                user: u.username,
                is_super: u.is_admin,
            }),
            Ok(None) => None,
            Err(e) => {
                tracing::error!(error = %e, "users 表认证查询失败：fail-closed 按未命中处理");
                None
            }
        }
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

/// 403 越权响应（M9-T1 定义语义，T3 落矩阵执行）：已认证但身份对该
/// scope 不具所需角色。仅多用户模式可达——单 token 模式恒超管，无 403
/// 面。响应体与 401 同形（REST JSON 错误面）：
/// `{"error": "forbidden for scope <scope> as <role-needed>"}`。
pub fn forbidden(scope: &str, role_needed: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({
            "error": format!("forbidden for scope {scope} as {role_needed}")
        })),
    )
        .into_response()
}

/// scope 角色判定（M9-T2 核心件，R-M9-3 全矩阵；T3 执行面全 handler 消费；
/// M48 五层序升级，spec §2.1）：
///
/// 1. **超管旁路**：`is_super` 恒 [`lingtai_core::backend::Role::Admin`]（任何 scope、任何 ACL
///    数据——显式行也不降权）；
/// 2. **显式行覆盖默认**：`(scope, auth.user)` 精确命中的 ACL 行直接生效
///    （提权/降权/跨 personal 分享皆可；行 > 成员 > 档位，R-M9-6 保留）；
/// 3. **成员默认子树继承**（M48 新，spec R-M48-3）：scope 落在本人任一成员
///    根 `team:<name>` 子树内（精确或冒号后继）→ 成员行角色——继承语义
///    从成员关系来；
/// 4. **personal 判主**（M32，spec §A1-2）：三段子 scope
///    `personal:<owner>:<project>` 归首段 owner——本人 admin、他人 None
///    （私有，口径不变）；
/// 5. **private 兜底 / internal reader**（M48 新）：两段根 ∈ private 根
///    集合 → None；其余共享 scope 已认证 Reader（internal 兜底 = 现状
///    零漂移）。private 兜底只作用非 personal——personal 私有由第 4 层
///    判主，不叠档位。
///
/// 纯函数（无 IO）：调用方先取三份快照（ACL / 本人成员行 / private 根
/// 集合——[`lingtai_core::backend::StoreBackend::list_acl`] /
/// [`lingtai_core::backend::StoreBackend::list_team_members`] /
/// [`lingtai_core::backend::StoreBackend::list_scope_meta`]）再判定；
/// 单 token 兼容态恒走 1（表空 + 超管全权 = 现状零漂移）。
///
/// 放置裁定：本 crate 而非 lingtai-core——判定输入 [`AuthContext`] 是
/// serve 的身份层产物（core 无身份概念），消费方（T3 的 api.rs/ui.rs
/// handler）全部在 serve；core 侧只持 [`lingtai_core::backend::Role`]/[`lingtai_core::backend::AclRow`] 数据形态。
pub fn role_for(
    auth: &AuthContext,
    scope: &str,
    acl: &[lingtai_core::backend::AclRow],
    memberships: &[lingtai_core::backend::TeamMemberRow],
    private_roots: &[String],
) -> lingtai_core::backend::Role {
    use lingtai_core::backend::{Role, two_seg_root};
    if auth.is_super {
        return Role::Admin;
    }
    if let Some(row) = acl.iter().find(|r| r.scope == scope && r.user == auth.user) {
        return row.role;
    }
    // M48(spec §2.1 第 3 层):成员默认——scope 落在本人任一成员根子树内
    // → 成员角色(子树继承;继承语义从成员关系来,spec R-M48-3)
    if let Some(m) = memberships.iter().find(|m| {
        m.user == auth.user && (scope == m.team || scope.starts_with(&format!("{}:", m.team)))
    }) {
        return m.role;
    }
    // M32(spec §A1-2):三段子 scope personal:<owner>:<project> 归首段 owner
    // ——本人 admin、他人 None(口径不变)
    match scope
        .strip_prefix("personal:")
        .and_then(|rest| rest.split(':').next())
    {
        Some(user) if user == auth.user => Role::Admin,
        Some(_) => Role::None,
        // M48(spec §2.1 第 5 层):private 根兜底 None;其余共享 scope
        // 已认证 reader(internal 兜底 = 现状零漂移)
        None => {
            if private_roots.iter().any(|r| *r == two_seg_root(scope)) {
                Role::None
            } else {
                Role::Reader
            }
        }
    }
}

/// ACL 管理权限门（M9-T2 裁定：v1 简化——**仅超管**可管 ACL；scope-admin
/// 管 ACL 留 L4 完整版，README 注明）。无鉴权模式（无身份注入）= 信任态
/// 放行（与既有端点同口径）；鉴权模式非超管 → 403（[`forbidden`] 形状）。
pub fn acl_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "acl")
}

/// 用户账号管理权限门（M15，spec §12.11-3：**仅超管**可管 users——同
/// [`acl_management_denied`] 的 v1 简化口径）。无鉴权模式 = 信任态放行；
/// 鉴权模式非超管 → 403。
pub fn user_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "users")
}

/// 团队成员管理权限门（M48，spec §5：**仅超管**可管 team_members 名单——
/// 名单是授权数据，决定 team:<name> 子树的可见主体；同
/// [`acl_management_denied`] 的 v1 简化口径）。无鉴权模式 = 信任态放行；
/// 鉴权模式非超管 → 403（face="teams"）。
pub fn team_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "teams")
}

/// scope_meta 档位管理权限门（M48，spec §4/§5：**仅超管**可设共享 scope 根
/// 档位——档位决定共享子树的可见面，天花板四收口的写入面；同
/// [`acl_management_denied`] 的 v1 简化口径）。无鉴权模式 = 信任态放行；
/// 鉴权模式非超管 → 403（face="scope-meta"）。
pub fn scope_meta_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "scope-meta")
}

/// 管理面权限门公共底座：无身份（无鉴权信任态）放行；超管放行；其余 403
/// （`{"error":"forbidden for scope <面> as admin"}`——与 scope ACL 的
/// 403 形状同源）。
fn management_denied(auth: Option<&AuthContext>, face: &str) -> Option<Response> {
    match auth {
        None => None,
        Some(ctx) if ctx.is_super => None,
        Some(_) => Some(forbidden(face, "admin")),
    }
}

/// 越权事实（M9-T3）：scope + 所需角色——REST 面 [`Denial::rest`] JSON 403，
/// UI 面由 ui.rs 以同源数据组 HTML 403 页（同判不同皮）。
pub struct Denial {
    /// 被拒的目标 scope（403 体/页回显）。
    pub scope: String,
    /// 该操作所需的最低角色。
    pub needed: lingtai_core::backend::Role,
}

impl Denial {
    /// REST 403 响应（`{"error": "forbidden for scope <s> as <role>"}`）。
    pub fn rest(&self) -> Response {
        forbidden(&self.scope, self.needed.as_str())
    }
}

/// 单请求授权门（M9-T3 执行面核心件；M48 三快照升级）：构造时取**一次**
/// 三份快照（ACL 全量 + 本人成员行 + private 根集合），请求内逐 scope 判定
/// 复用同一快照（T2 concern 5——upsert 等多 scope 检查不重复拉表）；超管
/// 跳过快照（[`role_for`] 恒 admin，省 IO——单 token 兼容态零额外开销）。
///
/// 快照口径（T4 审查移交硬要求）：成员行**按请求者本人过滤**——
/// [`lingtai_core::backend::ScopeView::is_visible`] 的成员通道不查 user，
/// 快照必须已是本人行，否则普通用户会经他人成员根越权可见；private 根
/// 集合取 `visibility == Private` 行的 scope（两段根全形，写侧契约收口）。
///
/// 判定语义全部委托 [`role_for`]（R-M9-3 矩阵 + M48 五层序）；无鉴权模式
/// （无身份注入，`identities = None`）恒放行——M1 起现状零漂移。actor 审计
/// （R-M9-5）：[`ScopeGuard::actor`] 有身份返回 `human:<user>`，无鉴权态
/// 返回 None 由调用方回退既有来源（`x-lingtai-actor` 头 / UI 表单字段 /
/// 固定 actor）。
pub struct ScopeGuard {
    auth: Option<AuthContext>,
    acl: Vec<lingtai_core::backend::AclRow>,
    /// 本人成员行快照（M48）：成员默认子树继承输入——按请求者过滤后的行。
    memberships: Vec<lingtai_core::backend::TeamMemberRow>,
    /// private 根集合快照（M48）：档位收紧输入（两段根全形）。
    private_roots: Vec<String>,
}

impl ScopeGuard {
    /// 无鉴权信任态（无身份注入）：一切 [`ScopeGuard::denied`] 判定放行。
    pub fn trusted() -> Self {
        Self {
            auth: None,
            acl: Vec::new(),
            memberships: Vec::new(),
            private_roots: Vec::new(),
        }
    }

    /// 从请求身份构造：`auth = None`（无鉴权）→ 信任态；超管 → 空快照
    /// （恒旁路）；普通用户 → 取三份快照一次（list_acl + list_team_members
    /// 按本人过滤 + list_scope_meta 过滤 private——与既有 list_acl 快照
    /// 复用模式同构）。
    pub async fn for_identity(
        lt: &lingtai_core::Lingtai,
        auth: Option<AuthContext>,
    ) -> anyhow::Result<Self> {
        use lingtai_core::backend::{StoreBackend, Visibility};
        match auth {
            None => Ok(Self::trusted()),
            Some(ctx) if ctx.is_super => Ok(Self {
                auth: Some(ctx),
                acl: Vec::new(),
                memberships: Vec::new(),
                private_roots: Vec::new(),
            }),
            Some(ctx) => {
                // 三快照一次取值(M48);成员行按本人过滤(T4 硬要求——
                // is_visible 成员通道不查 user,过滤必须在快照构造收口)
                let acl = StoreBackend::list_acl(&*lt.store).await?;
                let memberships = StoreBackend::list_team_members(&*lt.store)
                    .await?
                    .into_iter()
                    .filter(|m| m.user == ctx.user)
                    .collect();
                let private_roots = StoreBackend::list_scope_meta(&*lt.store)
                    .await?
                    .into_iter()
                    .filter(|r| r.visibility == Visibility::Private)
                    .map(|r| r.scope)
                    .collect();
                Ok(Self {
                    auth: Some(ctx),
                    acl,
                    memberships,
                    private_roots,
                })
            }
        }
    }

    /// 判定：角色不足 → [`Denial`]（Some）；足够或无鉴权态 → None。
    /// 所需角色按 [`lingtai_core::backend::Role`] 偏序（None < Reader <
    /// Writer < Admin）以 `>=` 比较。
    pub fn denied(&self, scope: &str, needed: lingtai_core::backend::Role) -> Option<Denial> {
        let ctx = self.auth.as_ref()?;
        if role_for(
            ctx,
            scope,
            &self.acl,
            &self.memberships,
            &self.private_roots,
        ) >= needed
        {
            None
        } else {
            Some(Denial {
                scope: scope.to_string(),
                needed,
            })
        }
    }

    /// 审计 actor（R-M9-5）：有身份 → `human:<user>`（真实身份以 token
    /// 解析为准——`x-lingtai-actor` 头/UI 表单字段在身份模式下不可用，
    /// 防伪造）；无鉴权态 → None（调用方回退既有显示名来源）。
    pub fn actor(&self) -> Option<String> {
        self.auth.as_ref().map(|c| format!("human:{}", c.user))
    }

    /// 身份用户名（无鉴权态 None）——capture/embed-backfill 等无 scope 参数
    /// 的系统级写以 `personal:<user>` 为门（裁定见 README 治理节）。
    pub fn user(&self) -> Option<&str> {
        self.auth.as_ref().map(|c| c.user.as_str())
    }

    /// 无 scope 参数请求的生效落点（M9-T3 裁定）：有身份 → 本人
    /// `personal:<user>`（"无 scope = 本人的库"——save/upsert/index 免配
    /// `--scope` 即落本人库；单 token 身份恰为 "default" → personal:default，
    /// 行为不变）；无鉴权态 → None（调用方沿用服务器缺省
    /// `personal:default`/配置值——现状零漂移）。
    pub fn personal_default(&self) -> Option<String> {
        self.auth.as_ref().map(|c| format!("personal:{}", c.user))
    }

    /// 行级可见性视图（M10-TA，R-M10-1；M48 三快照直传）：**普通用户** →
    /// 其 user + 本请求已取的三快照（ACL / 本人成员行 / private 根集合
    /// ——复用同一份，与 [`ScopeGuard::denied`] 判定同源同快照，不重复拉
    /// 表）；**超管 → None**（谓词=全可见，与 [`role_for`] 的超管旁路同
    /// 口径）；**无鉴权态 → None**（现状零漂移）。消费方：跨库列表的
    /// SQL 谓词版（`list_memories_ranged` 传 view）与跨库检索的融合后内存谓词版
    /// （`hybrid_search_visible`）与图/UI 面的内存谓词
    /// （`apply_graph_row_visibility`）——语义一致。
    pub fn scope_view(&self) -> Option<lingtai_core::backend::ScopeView> {
        let ctx = self.auth.as_ref()?;
        if ctx.is_super {
            return None;
        }
        // M48 接真:成员/档位通道输入 = 构造时按本人过滤的成员行快照与
        // private 根集合(Task 3 临时空快照态就此收口)
        Some(lingtai_core::backend::ScopeView::new(
            ctx.user.clone(),
            self.acl.clone(),
            self.memberships.clone(),
            self.private_roots.clone(),
        ))
    }
}

// ---- 恒时比较（R-M8-2：手写 XOR fold，不引 subtle 等依赖） ----

// ---- M15 凭证原语（R-M15-1/7：明文永不落库；服务端生成） ----

/// 服务端生成用户 token：32 字节 CSPRNG → 64 位 hex（R-M15-7；随机源与
/// 项目既有 ULID 同栈——rand 0.9）。与 bootstrap token 撞值理论不可达
/// （2^256），不特殊处理。
pub(crate) fn generate_user_token() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// `sha256(token)` hex（小写 64 位）——users 表 `token_hash` 的存/查统一
/// 形态（创建/重置存 hash，认证对呈递 token 现算查表）。
pub(crate) fn sha256_hex(token: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(token.as_bytes());
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// 恒时字节串相等比较：长度差折叠进累加器（密码学惯例——长度不视作秘密，
/// 内容比较恒时），随后按 `max(len)` 逐字节 XOR 累加，短侧零填充，
/// **无提前退出**；累加器为 0 即相等。
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut acc = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = u16::from(a.get(i).copied().unwrap_or(0));
        let y = u16::from(b.get(i).copied().unwrap_or(0));
        acc |= (x ^ y) as usize;
    }
    acc == 0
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

    // ---- 恒时比较：功能面（等值/等长错串/不等长/前缀/空串） ----

    #[test]
    fn constant_time_eq_matrix() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        // 等长错串：单字节差异也被累加器捕获
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"sekret-token-m8", b"sekret-token-m9"));
        // 不等长：长度差折叠进累加器（前缀串不算相等）
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"abcd", b"abc"));
        assert!(!constant_time_eq(b"", b"a"));
        // 差异在超出短串长度之外（零填充侧）
        assert!(!constant_time_eq(b"ab", b"ab\x00"));
    }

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

    /// 多 token 各自解析出用户；is_admin 行 → 超管；未知/空/前缀 → None。
    /// （M15：身份源 = users 表；空串断言同时锁定 resolve 的空 token 早退。）
    #[tokio::test]
    async fn identities_resolve_user_and_super_flag() {
        let ids = m9_ids().await;
        // 普通 token → 对应用户，非超管
        assert_eq!(
            ids.resolve("tok-alice").await,
            Some(AuthContext {
                user: "alice".into(),
                is_super: false
            })
        );
        assert_eq!(
            ids.resolve("tok-bob").await,
            Some(AuthContext {
                user: "bob".into(),
                is_super: false
            })
        );
        // is_admin 行 → 超管
        assert_eq!(
            ids.resolve("tok-root").await,
            Some(AuthContext {
                user: "root".into(),
                is_super: true
            })
        );
        // 未配置 token / 空串 / 前缀截断 / 末位追加 → None
        assert_eq!(ids.resolve("tok-carol").await, None);
        assert_eq!(ids.resolve("").await, None);
        assert_eq!(ids.resolve("tok-alic").await, None);
        assert_eq!(ids.resolve("tok-aliceX").await, None);
    }

    /// 单 token 快捷方式（[server] auth_token，R-M9-2）：映射超管
    /// "default"；空串入参 = 空表 deny-all（run() 侧启动已报错，防御位）。
    #[tokio::test]
    async fn single_super_maps_default_and_empty_denies_all() {
        let ids = AuthIdentities::single_super("tok-m8".into());
        assert_eq!(
            ids.resolve("tok-m8").await,
            Some(AuthContext {
                user: "default".into(),
                is_super: true
            })
        );
        assert_eq!(ids.resolve("tok-m9").await, None);
        // 空串兜底（M8 `usable` 语义延续：绝不因空串放行）
        let ids = AuthIdentities::single_super(String::new());
        assert_eq!(ids.resolve("").await, None);
        assert_eq!(ids.resolve("x").await, None);
    }

    /// 空 token 早退（审查小修）：即便 users 表存在 token_hash 恰为
    /// `sha256("")` 的行（生产不可达——token 服务端生成恒 64 hex；此处
    /// DAO 直造最坏态），空呈递也必须 None——早退把"空 token 永不认证"
    /// 收成与库内容无关的不变量，顺带省掉无凭证请求的 DB 探测。
    #[tokio::test]
    async fn empty_presented_token_never_authenticates_even_against_crafted_hash_row() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        std::mem::forget(dir); // Lingtai（tantivy 收尾线程）存活期覆盖目录
        lt.store
            .create_user("empty-hash", &sha256_hex(""), false, None)
            .await
            .unwrap();
        let ids = AuthIdentities::db_backed(None, lt);
        assert_eq!(ids.resolve("").await, None, "空呈递恒拒（早退，不触库）");
        // 非空呈递照常走 DB 路（早退只收空串分支，比较路径不变）
        assert_eq!(ids.resolve("x").await, None);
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

    // ---- M9-T1：403 语义（响应体形状；矩阵执行在 T3） ----

    #[tokio::test]
    async fn forbidden_response_shape() {
        let resp = forbidden("personal:bob", "writer");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"error": "forbidden for scope personal:bob as writer"})
        );
    }

    // ---- M9-T2：username 白名单 + role_for 全矩阵（R-M9-3） ----

    use lingtai_core::backend::{AclRow, Role};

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

    fn ctx(user: &str, is_super: bool) -> AuthContext {
        AuthContext {
            user: user.into(),
            is_super,
        }
    }

    fn row(scope: &str, user: &str, role: Role) -> AclRow {
        AclRow {
            scope: scope.into(),
            user: user.into(),
            role,
        }
    }

    /// role_for 全矩阵（R-M9-3）：超管恒 admin（显式行也不降权）；
    /// 显式行覆盖默认；无行默认——personal:<user> 仅本人 admin 其余
    /// None；team:*（及其余非 personal 前缀共享 scope）已认证 reader。
    #[test]
    fn role_for_full_matrix() {
        let empty: Vec<AclRow> = vec![];

        // 超管旁路：任何 scope、任何 ACL 数据恒 admin
        for scope in ["personal:alice", "personal:bob", "team:eng", "global:x"] {
            assert_eq!(
                role_for(&ctx("root", true), scope, &empty, &[], &[]),
                Role::Admin,
                "超管对 {scope} 恒 admin（无行）"
            );
        }
        assert_eq!(
            role_for(
                &ctx("root", true),
                "personal:root",
                &[row("personal:root", "root", Role::Reader)],
                &[],
                &[]
            ),
            Role::Admin,
            "超管旁路显式行（不被降权）"
        );

        // personal 无行：仅本人 admin，其余 None（私有）
        assert_eq!(
            role_for(&ctx("alice", false), "personal:alice", &empty, &[], &[]),
            Role::Admin
        );
        assert_eq!(
            role_for(&ctx("bob", false), "personal:alice", &empty, &[], &[]),
            Role::None,
            "他人 personal scope 无行 → 无任何权限"
        );

        // M32: 项目打标（spec §A1-2）——三段子 scope personal:<owner>:<project>
        // 归首段 owner：本人 admin、他人 None（两段语义沿首段自然保持）
        assert_eq!(
            role_for(
                &ctx("alice", false),
                "personal:alice:lingtai",
                &empty,
                &[],
                &[]
            ),
            Role::Admin,
            "本人项目子 scope → admin（首段 == 本人）"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "personal:alice:lingtai",
                &empty,
                &[],
                &[]
            ),
            Role::None,
            "他人项目子 scope 无行 → None"
        );

        // team 无行：已认证 reader
        assert_eq!(
            role_for(&ctx("bob", false), "team:eng", &empty, &[], &[]),
            Role::Reader
        );
        // 非 personal 前缀的其余共享 scope 同 team 口径（已认证 reader）
        assert_eq!(
            role_for(&ctx("bob", false), "global:x", &empty, &[], &[]),
            Role::Reader
        );

        // 显式行覆盖默认（三向）：提权 / 降权 / 跨 personal 授权
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[row("team:eng", "bob", Role::Writer)],
                &[],
                &[]
            ),
            Role::Writer,
            "team 提权 writer"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[row("team:eng", "bob", Role::Admin)],
                &[],
                &[]
            ),
            Role::Admin,
            "team 提权 admin"
        );
        assert_eq!(
            role_for(
                &ctx("alice", false),
                "personal:alice",
                &[row("personal:alice", "alice", Role::Reader)],
                &[],
                &[]
            ),
            Role::Reader,
            "显式行可降权本人（覆盖 personal 默认 admin）"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "personal:alice",
                &[row("personal:alice", "bob", Role::Reader)],
                &[],
                &[]
            ),
            Role::Reader,
            "personal scope 可显式分享（默认 None 被行覆盖）"
        );

        // 行只对 (scope, user) 精确命中生效：他人行/他 scope 行不影响
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[
                    row("team:ops", "bob", Role::Admin),
                    row("team:eng", "alice", Role::Admin),
                ],
                &[],
                &[]
            ),
            Role::Reader,
            "非本 (scope,user) 的行不参与判定"
        );

        // 角色序（T3 执行面以 >= 判定）：None < Reader < Writer < Admin
        assert!(Role::None < Role::Reader);
        assert!(Role::Reader < Role::Writer);
        assert!(Role::Writer < Role::Admin);
    }

    /// 单 token 快捷方式的 "default" 用户（R-M9-2）：personal:default 本人
    /// admin、其余 personal 无权——但该模式恒超管，实际走旁路。
    #[tokio::test]
    async fn role_for_single_token_default_user() {
        let ids = AuthIdentities::single_super(TOKEN.into());
        let ctx = ids.resolve(TOKEN).await.unwrap();
        assert!(ctx.is_super);
        assert_eq!(
            role_for(&ctx, "personal:default", &[], &[], &[]),
            Role::Admin
        );
    }

    // ---- M15：凭证原语 ----

    /// token 生成：64 位 hex、逐次不同（32 字节 CSPRNG）；sha256_hex：
    /// 64 位小写 hex（与 openssl 对拍固定向量）。
    #[test]
    fn token_generation_and_hash_shapes() {
        let t1 = generate_user_token();
        let t2 = generate_user_token();
        assert_eq!(t1.len(), 64, "32 字节 hex = 64 字符：{t1}");
        assert!(
            t1.bytes()
                .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
            "hex 小写字母数字：{t1}"
        );
        assert_ne!(t1, t2, "逐次生成必须不同（CSPRNG）");
        // sha256 固定向量（与 `echo -n abc | sha256sum` 对拍）
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(sha256_hex("").len(), 64);
        assert_eq!(
            sha256_hex("abc"),
            sha256_hex("abc"),
            "同输入同 hash（等值查表的前提）"
        );
    }
}
