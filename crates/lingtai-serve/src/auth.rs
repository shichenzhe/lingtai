//! Token 鉴权中间件 + `/login` 提示页（M8-T1，裁定 R-M8-1/2/3；M9-T1
//! 升级为多用户身份层，R-M9-1/2）。
//!
//! - **覆盖面**：挂在 [`crate::build_router_with_auth`] /
//!   [`crate::build_router_with_identities`] 最外层——`/api/*`、
//!   UI 全路由与 `/mcp`（`route_service` 挂载，layer 在其后加即覆盖）全走
//!   本中间件；开启态唯一公开端点是 `/login` 提示页（零数据）。
//! - **三通道并列**（R-M8-2）：`Authorization: Bearer <t>` ==
//!   `X-Lingtai-Token: <t>` == cookie `lingtai_auth=<t>`，任一命中即过；
//!   三通道**都算完**才出结论（无优先级短路——时序不泄露命中的是哪个
//!   通道）。比较恒时（手写 XOR fold，不引依赖；M9 起对全身份表逐枚
//!   比较，不提前退出）。
//! - **多用户身份**（M9-T1，R-M9-1）：token→user 在配置层（`[auth]
//!   tokens` + `[auth] admins`；`[server] auth_token` 为单用户超管
//!   "default" 快捷方式，两源合并）。校验通过即把
//!   [`AuthContext{user, is_super}`](AuthContext) 注入 request
//!   extensions（T2/T3 消费——scope ACL 判定与 actor 审计的输入）；
//!   单 token 模式同样注入（user "default"，恒超管——现状行为零漂移）。
//!   M9-T2 起：username/admins 走白名单（[`valid_username`]），
//!   [`role_for`] 按 R-M9-3 矩阵判 scope 角色（T3 执行面消费）；M9-T3 起
//!   [`ScopeGuard`] 以"每请求一次 ACL 快照"逐 handler 判定（403 =
//!   [`Denial`]），actor 审计走 [`ScopeGuard::actor`]（`human:<user>`）。
//! - **通道与协议面**（R-M8-3）：/mcp streamable-http 客户端走 header
//!   （Bearer/X-Lingtai-Token，cookie 不适用）；cookie 是 UI 专属。
//! - **UI login 流**：GET 无凭证 → 302 `/login`；任意页 GET 带有效
//!   `?token=<t>` → Set-Cookie（HttpOnly/SameSite=Lax/Path=/）+ 302 回
//!   原路径（token 参数剥离，其余查询参数保留；cookie 值 = 命中的那枚
//!   token——多用户下身份随 cookie 走）；POST 无凭证 → 401
//!   （POST 不做换 cookie——表单/JSON body 不会被 302 重放）。
//! - **403 语义**（M9-T1 定义，T3 落矩阵执行）：已认证但身份不具所需
//!   角色 → [`forbidden`]（仅多用户模式可达——单 token 恒超管无 403 面）。
//!   M9-T4 起直挂 `/mcp` 收敛为超管专用（T3 评审 Important 1 最小硬化）：
//!   多用户模式非超管对 `/mcp` 一律 403（rmcp 会话层不逐请求判角）；
//!   单 token 恒超管照旧全通（零漂移）。
//! - **关闭态**：中间件不挂（[`crate::build_router`] 直通），与 M1 起的
//!   现状逐字节一致。

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};

/// UI 登录 cookie 名（HttpOnly，浏览器侧不可读）。
pub(crate) const AUTH_COOKIE: &str = "lingtai_auth";

/// 单 token 快捷方式（`[server] auth_token`）映射的固定用户名
/// （R-M9-2）：持该 token 即超管 "default"。
pub const SUPER_USER: &str = "default";

/// 请求身份（M9-T1）：中间件校验通过后注入 request extensions，
/// T2/T3 消费（scope ACL 判定 / actor 审计的输入）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// token 解析出的用户名（`[auth] tokens` 的值；单 token 快捷方式为
    /// [`SUPER_USER`]）。
    pub user: String,
    /// 超管（`[auth] admins` 列表含该用户；单 token 快捷方式恒 true）——
    /// T2/T3 起超管旁路一切 scope ACL。
    pub is_super: bool,
}

/// token 身份表（中间件状态，M9-T1）：token → username 定序表 + 超管
/// 用户名列表。构造即校验（token 沿 M8 字符集白名单且非空、username 走
/// [`valid_username`] 白名单——配置错误不得静默）；空表 = deny-all
/// （空 token 兜底沿 M8）。
#[derive(Debug, Clone)]
pub struct AuthIdentities {
    /// (token, username)，按 token 字典序定型（比较序不随构造漂移）。
    entries: Vec<(String, String)>,
    /// 超管用户名列表（is_super 判定）。
    admins: Vec<String>,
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

/// username 白名单违反的错误文案（tokens 值与 admins 条目共用）。
fn invalid_username_msg(what: &str, u: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "[auth] {what} 的 username {u:?} 非法：须匹配白名单 ^[a-z0-9][a-z0-9_-]{{0,31}}$\
         （小写字母/数字开头，可含连字符与下划线，至多 32 字符；\
         禁冒号/空格/大写/非 ASCII——冒号是 scope 定界符，混入会破坏\
         personal:<user> 解析）。请改为合规用户名（如 first-last）"
    )
}

impl AuthIdentities {
    /// 单 token 快捷形态（M8 兼容）：`[server] auth_token` → 超管
    /// [`SUPER_USER`]。空串入参 = 空表 deny-all（`run()` 侧启动已对空串
    /// 明确报错；此处防御位沿 M8 `usable` 语义，绝不因空串放行）。
    pub fn single_super(token: String) -> Self {
        if token.is_empty() {
            return Self {
                entries: Vec::new(),
                admins: Vec::new(),
            };
        }
        Self {
            entries: vec![(token, SUPER_USER.to_string())],
            admins: vec![SUPER_USER.to_string()],
        }
    }

    /// 多用户形态（`[auth] tokens` + `admins`，R-M9-1/2）：逐枚校验
    /// token（非空 + M8 白名单字符集）、username（[`valid_username`]
    /// 白名单）与 admins 条目（同 username 白名单）。
    pub fn multi(tokens: HashMap<String, String>, admins: Vec<String>) -> anyhow::Result<Self> {
        for (t, u) in &tokens {
            anyhow::ensure!(
                !t.is_empty(),
                "[auth] tokens 存在空串 token：请改用 openssl rand -hex 32 生成的非空 token"
            );
            anyhow::ensure!(
                crate::valid_auth_token_charset(t),
                "[auth] tokens 的 token 含非法字符（允许：ASCII 字母数字与 -._~+/=）：\
                 分号会截断 cookie 值致登录静默失败，空格/控制字符/非 ASCII\
                 无法构造 Set-Cookie 头。请改用 openssl rand -hex 32 生成的 token"
            );
            anyhow::ensure!(valid_username(u), "{}", invalid_username_msg("tokens", u));
        }
        for a in &admins {
            anyhow::ensure!(valid_username(a), "{}", invalid_username_msg("admins", a));
        }
        let mut entries: Vec<(String, String)> = tokens.into_iter().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Self { entries, admins })
    }

    /// 呈递 token → 身份：**全表比较完**才出结论（M8 恒时纪律的多 token
    /// 推广——不提前退出，比较次数只随表长变化，不泄露命中的是哪枚
    /// token）。空表恒 None（deny-all）。
    pub(crate) fn resolve(&self, presented: &str) -> Option<AuthContext> {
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
            is_super: self.admins.iter().any(|a| a == user),
        })
    }
}

/// 登录提示页标题。
const LOGIN_TITLE: &str = "登录 · 灵台";

/// `/login` 提示页正文（静态无数据：鉴权开启、?token= 用法、程序化通道；
/// token 正确来源 = serve 配置 `[server] auth_token` 或 `[auth] tokens`
/// 表的键，页面不回显任何配置）。
const LOGIN_BODY: &str = "\
<h1>登录 · 灵台</h1>\n\
<p>本服务已开启 Token 鉴权。token 由部署管理员配置（serve 配置文件 \
<code>[server]</code> 段的 <code>auth_token</code>，或 <code>[auth]</code> 段 \
<code>tokens</code> 表中属于你的那枚），请向管理员获取。</p>\n\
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

/// `GET /login`：公开提示页（中间件对 GET /login 放行）。
pub(crate) async fn login_page() -> Response {
    Html(crate::ui::page(LOGIN_TITLE, LOGIN_BODY)).into_response()
}

/// 鉴权中间件本体（`from_fn_with_state` 挂载，state = token 身份表）。
///
/// 判定顺序：GET `?token=` 换 cookie 优先（命中身份表即 302+Set-Cookie，
/// cookie 值 = 命中的那枚 token）；随后三通道并列恒时比较（每通道对全表
/// 逐枚比较，三通道全部算完才取首个命中——Bearer > X-Lingtai-Token >
/// cookie，无优先级短路）；通过即注入 [`AuthContext`] 进 request
/// extensions 再放行——唯一例外：`/mcp` 且身份非超管直接 403（M9-T4
/// 直挂面=超管专用，见模块文档）。未通过按面分流——`/api/*`、`/mcp`
/// 与一切非 GET → 401，UI GET → 302 `/login`（GET `/login` 本身放行）。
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
                if ids.resolve(t).is_some() {
                    return exchange_response(&path, split.rest.as_deref(), t);
                }
            }
        }
    }

    // 三通道并列（R-M8-2）：三组解析全部执行（绑定量无短路），之后按
    // Bearer > X-Lingtai-Token > cookie 取首个命中身份注入 extensions
    let (bearer_hit, x_hit, cookie_hit) = {
        let headers = req.headers();
        (
            ids.resolve(bearer_token(headers)),
            ids.resolve(x_lingtai_token(headers)),
            ids.resolve(cookie_token(headers)),
        )
    };
    if let Some(ctx) = bearer_hit.or(x_hit).or(cookie_hit) {
        // 直挂 /mcp 收敛为超管专用（M9-T4，T3 评审 Important 1 最小硬化）：
        // rmcp 会话层不逐请求携带身份、工具层不判 scope 角色（实测普通
        // token 可跨 scope 越权）——多用户模式非超管在此 403。单 token
        // 恒超管、无鉴关态中间件不挂，两模式均不受影响（零漂移）；合法
        // MCP 消费走 `lingtai local` 网关 / CLI 直连 REST（全矩阵路径）。
        if path == "/mcp" && !ctx.is_super {
            return forbidden("mcp", "admin");
        }
        let mut req = req;
        req.extensions_mut().insert(ctx);
        return next.run(req).await;
    }

    // 未通过：/login 提示页公开（GET 且零数据）；/api/*、/mcp 与非 GET → 401；
    // 其余（UI GET）→ 302 /login 引导
    if method == Method::GET && path == "/login" {
        return next.run(req).await;
    }
    if path.starts_with("/api") || path == "/mcp" || method != Method::GET {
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

/// scope 角色判定（M9-T2 核心件，R-M9-3 全矩阵；T3 执行面全 handler 消费）：
///
/// 1. **超管旁路**：`is_super` 恒 [`lingtai_core::backend::Role::Admin`]（任何 scope、任何 ACL
///    数据——显式行也不降权）；
/// 2. **显式行覆盖默认**：`(scope, auth.user)` 精确命中的 ACL 行直接生效
///    （提权/降权/跨 personal 分享皆可）；
/// 3. **无行默认**：`personal:<user>` → 仅本人 [`lingtai_core::backend::Role::Admin`]，其余用户
///    [`lingtai_core::backend::Role::None`]（私有）；`team:*` 及其余非 personal 前缀的共享 scope →
///    已认证 [`lingtai_core::backend::Role::Reader`]。
///
/// 纯函数（无 IO）：调用方先取 ACL 快照
/// （[`lingtai_core::backend::StoreBackend::list_acl`]）再判定；
/// 单 token 兼容态恒走 1（表空 + 超管全权 = 现状零漂移）。
///
/// 放置裁定：本 crate 而非 lingtai-core——判定输入 [`AuthContext`] 是
/// serve 的身份层产物（core 无身份概念），消费方（T3 的 api.rs/ui.rs
/// handler）全部在 serve；core 侧只持 [`lingtai_core::backend::Role`]/[`lingtai_core::backend::AclRow`] 数据形态。
pub fn role_for(
    auth: &AuthContext,
    scope: &str,
    acl: &[lingtai_core::backend::AclRow],
) -> lingtai_core::backend::Role {
    use lingtai_core::backend::Role;
    if auth.is_super {
        return Role::Admin;
    }
    if let Some(row) = acl.iter().find(|r| r.scope == scope && r.user == auth.user) {
        return row.role;
    }
    match scope.strip_prefix("personal:") {
        // personal scope 无行默认私有：仅本人 admin，其余无任何权限
        Some(user) if user == auth.user => Role::Admin,
        Some(_) => Role::None,
        // team:* 及其余共享 scope：已认证 reader（显式行可提权/降权）
        None => Role::Reader,
    }
}

/// ACL 管理权限门（M9-T2 裁定：v1 简化——**仅超管**可管 ACL；scope-admin
/// 管 ACL 留 L4 完整版，README 注明）。无鉴权模式（无身份注入）= 信任态
/// 放行（与既有端点同口径）；鉴权模式非超管 → 403（[`forbidden`] 形状）。
pub fn acl_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    match auth {
        None => None,
        Some(ctx) if ctx.is_super => None,
        Some(_) => Some(forbidden("acl", "admin")),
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

/// 单请求授权门（M9-T3 执行面核心件）：构造时取**一次** ACL 快照，请求内
/// 逐 scope 判定复用同一快照（T2 concern 5——upsert 等多 scope 检查不重复
/// 拉表）；超管跳过快照（[`role_for`] 恒 admin，省一次 IO——单 token 兼容
/// 态零额外开销）。
///
/// 判定语义全部委托 [`role_for`]（R-M9-3 矩阵）；无鉴权模式（无身份注入，
/// `identities = None`）恒放行——M1 起现状零漂移。actor 审计（R-M9-5）：
/// [`ScopeGuard::actor`] 有身份返回 `human:<user>`，无鉴权态返回 None 由
/// 调用方回退既有来源（`x-lingtai-actor` 头 / UI 表单字段 / 固定 actor）。
pub struct ScopeGuard {
    auth: Option<AuthContext>,
    acl: Vec<lingtai_core::backend::AclRow>,
}

impl ScopeGuard {
    /// 无鉴权信任态（无身份注入）：一切 [`ScopeGuard::denied`] 判定放行。
    pub fn trusted() -> Self {
        Self {
            auth: None,
            acl: Vec::new(),
        }
    }

    /// 从请求身份构造：`auth = None`（无鉴权）→ 信任态；超管 → 空快照
    /// （恒旁路）；普通用户 → 取 ACL 快照一次。
    pub async fn for_identity(
        lt: &lingtai_core::Lingtai,
        auth: Option<AuthContext>,
    ) -> anyhow::Result<Self> {
        match auth {
            None => Ok(Self::trusted()),
            Some(ctx) if ctx.is_super => Ok(Self {
                auth: Some(ctx),
                acl: Vec::new(),
            }),
            Some(ctx) => Ok(Self {
                acl: lingtai_core::backend::StoreBackend::list_acl(&*lt.store).await?,
                auth: Some(ctx),
            }),
        }
    }

    /// 判定：角色不足 → [`Denial`]（Some）；足够或无鉴权态 → None。
    /// 所需角色按 [`lingtai_core::backend::Role`] 偏序（None < Reader <
    /// Writer < Admin）以 `>=` 比较。
    pub fn denied(&self, scope: &str, needed: lingtai_core::backend::Role) -> Option<Denial> {
        let ctx = self.auth.as_ref()?;
        if role_for(ctx, scope, &self.acl) >= needed {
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

    /// 行级可见性视图（M10-TA，R-M10-1）：**普通用户** → 其 user + 本请求
    /// 已取的 ACL 快照（复用同一份——不重复拉表）；**超管 → None**
    /// （谓词=全可见，与 [`role_for`] 的超管旁路同口径）；**无鉴权态 →
    /// None**（现状零漂移）。消费方：跨库列表的 SQL 谓词版
    /// （`list_memories_visible`）与跨库检索的融合后内存谓词版
    /// （`hybrid_search_visible`）——两版语义一致（core 双后端参数化测试）。
    pub fn scope_view(&self) -> Option<lingtai_core::backend::ScopeView> {
        let ctx = self.auth.as_ref()?;
        if ctx.is_super {
            return None;
        }
        Some(lingtai_core::backend::ScopeView::new(
            ctx.user.clone(),
            self.acl.clone(),
        ))
    }
}

// ---- 恒时比较（R-M8-2：手写 XOR fold，不引 subtle 等依赖） ----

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
fn bearer_token(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, rest)| rest.trim())
        .unwrap_or("")
}

/// `X-Lingtai-Token: <t>` → t。
fn x_lingtai_token(headers: &HeaderMap) -> &str {
    headers
        .get("x-lingtai-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("")
}

/// cookie `lingtai_auth=<t>` → t（多条 Cookie 头、多对 cookie 中找首个）。
fn cookie_token(headers: &HeaderMap) -> &str {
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

/// 302 Found（计划指定语义；axum `Redirect` 无 302 变体，手工组装）。
fn found_redirect(location: &str) -> Response {
    let mut resp = StatusCode::FOUND.into_response();
    // Location 值来自请求 URI 的百分号转义 ASCII——from_str 仅剩防御位
    if let Ok(v) = axum::http::HeaderValue::from_str(location) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    resp
}

/// `?token=` 有效命中：Set-Cookie（HttpOnly/SameSite=Lax/Path=/）+ 302 回
/// 原路径（token 剥离；`/login` 命中则回首页——已登录不再停提示页）。
fn exchange_response(path: &str, rest: Option<&str>, token: &str) -> Response {
    let location = if path == "/login" {
        "/".to_string()
    } else {
        match rest {
            Some(r) => format!("{path}?{r}"),
            None => path.to_string(),
        }
    };
    let mut resp = found_redirect(&location);
    let cookie = format!("{AUTH_COOKIE}={token}; HttpOnly; SameSite=Lax; Path=/");
    match axum::http::HeaderValue::from_str(&cookie) {
        Ok(v) => {
            resp.headers_mut().insert(header::SET_COOKIE, v);
        }
        Err(_) => tracing::warn!(
            "auth_token 含 Cookie 头非法字符，登录 cookie 无法下发——请改用 URL/Cookie 安全字符（如 hex）"
        ),
    }
    resp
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

    fn m9_ids() -> AuthIdentities {
        AuthIdentities::multi(
            [
                ("tok-alice", "alice"),
                ("tok-bob", "bob"),
                ("tok-root", "root"),
            ]
            .into_iter()
            .map(|(t, u)| (t.to_string(), u.to_string()))
            .collect(),
            vec!["root".to_string()],
        )
        .unwrap()
    }

    /// 多 token 各自解析出用户；admins 列表标记超管；未知/空/前缀 → None。
    #[test]
    fn identities_resolve_user_and_super_flag() {
        let ids = m9_ids();
        // 普通 token → 对应用户，非超管
        assert_eq!(
            ids.resolve("tok-alice"),
            Some(AuthContext {
                user: "alice".into(),
                is_super: false
            })
        );
        assert_eq!(
            ids.resolve("tok-bob"),
            Some(AuthContext {
                user: "bob".into(),
                is_super: false
            })
        );
        // admins 列表用户 → 超管
        assert_eq!(
            ids.resolve("tok-root"),
            Some(AuthContext {
                user: "root".into(),
                is_super: true
            })
        );
        // 未配置 token / 空串 / 前缀截断 / 末位追加 → None
        assert_eq!(ids.resolve("tok-carol"), None);
        assert_eq!(ids.resolve(""), None);
        assert_eq!(ids.resolve("tok-alic"), None);
        assert_eq!(ids.resolve("tok-aliceX"), None);
    }

    /// 单 token 快捷方式（[server] auth_token，R-M9-2）：映射超管
    /// "default"；空串入参 = 空表 deny-all（run() 侧启动已报错，防御位）。
    #[test]
    fn single_super_maps_default_and_empty_denies_all() {
        let ids = AuthIdentities::single_super("tok-m8".into());
        assert_eq!(
            ids.resolve("tok-m8"),
            Some(AuthContext {
                user: "default".into(),
                is_super: true
            })
        );
        assert_eq!(ids.resolve("tok-m9"), None);
        // 空串兜底（M8 `usable` 语义延续：绝不因空串放行）
        let ids = AuthIdentities::single_super(String::new());
        assert_eq!(ids.resolve(""), None);
        assert_eq!(ids.resolve("x"), None);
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
        let ids = m9_ids();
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
        let resp = probe_router(m9_ids())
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
                role_for(&ctx("root", true), scope, &empty),
                Role::Admin,
                "超管对 {scope} 恒 admin（无行）"
            );
        }
        assert_eq!(
            role_for(
                &ctx("root", true),
                "personal:root",
                &[row("personal:root", "root", Role::Reader)]
            ),
            Role::Admin,
            "超管旁路显式行（不被降权）"
        );

        // personal 无行：仅本人 admin，其余 None（私有）
        assert_eq!(
            role_for(&ctx("alice", false), "personal:alice", &empty),
            Role::Admin
        );
        assert_eq!(
            role_for(&ctx("bob", false), "personal:alice", &empty),
            Role::None,
            "他人 personal scope 无行 → 无任何权限"
        );

        // team 无行：已认证 reader
        assert_eq!(
            role_for(&ctx("bob", false), "team:eng", &empty),
            Role::Reader
        );
        // 非 personal 前缀的其余共享 scope 同 team 口径（已认证 reader）
        assert_eq!(
            role_for(&ctx("bob", false), "global:x", &empty),
            Role::Reader
        );

        // 显式行覆盖默认（三向）：提权 / 降权 / 跨 personal 授权
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[row("team:eng", "bob", Role::Writer)]
            ),
            Role::Writer,
            "team 提权 writer"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[row("team:eng", "bob", Role::Admin)]
            ),
            Role::Admin,
            "team 提权 admin"
        );
        assert_eq!(
            role_for(
                &ctx("alice", false),
                "personal:alice",
                &[row("personal:alice", "alice", Role::Reader)]
            ),
            Role::Reader,
            "显式行可降权本人（覆盖 personal 默认 admin）"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "personal:alice",
                &[row("personal:alice", "bob", Role::Reader)]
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
                ]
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
    #[test]
    fn role_for_single_token_default_user() {
        let ids = AuthIdentities::single_super(TOKEN.into());
        let ctx = ids.resolve(TOKEN).unwrap();
        assert!(ctx.is_super);
        assert_eq!(role_for(&ctx, "personal:default", &[]), Role::Admin);
    }
}
