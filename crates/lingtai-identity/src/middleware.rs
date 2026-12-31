//! 鉴权中间件：九段判定拆 [`AuthStep`] 显式有序链——`auth_mw` 薄编排
//! 遍历链，判定序 = 装配序（[`default_chain`]）。三纪律保形：①`?token=`
//! 换发最先；②三通道「全算完才取首命中」恒时纪律；③段序不可乱。放行
//! 路径表 [`PUBLIC_PATHS`] 单一权威——放行判定与 serve 路由挂载两处
//! 同源消费（挂载面经 [`public_path`] 取径）。

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::context::{AuthContext, MemIdentity};
use crate::identities::AuthIdentities;
use crate::jwt::verify_jwt;

/// UI 登录 cookie 名（HttpOnly，浏览器侧不可读）。
pub const AUTH_COOKIE: &str = "lingtai_auth";

// ---- 放行路径表（段④⑤⑥⑦字面量单一权威；挂载与放行同源） ----

/// 单条放行规则：精确路径（method 位 `None` = 任意方法——当前全量条目
/// 均带方法位，形态保留）或路径前缀（静态资源段）。
#[derive(Debug, Clone)]
pub enum PublicPath {
    /// 精确匹配（method + path）。
    Exact {
        /// 放行方法（None = 任意方法）。
        method: Option<Method>,
        /// 精确路径。
        path: &'static str,
    },
    /// 前缀匹配（method + prefix）。
    Prefix {
        /// 放行方法。
        method: Method,
        /// 路径前缀（含尾随 `/`）。
        prefix: &'static str,
    },
}

impl PublicPath {
    /// 放行判定：请求 (method, path) 命中本条目即公开放行。
    pub fn allows(&self, req_method: &Method, req_path: &str) -> bool {
        match self {
            PublicPath::Exact { method, path } => {
                method.as_ref().is_none_or(|m| m == req_method) && req_path == *path
            }
            PublicPath::Prefix { method, prefix } => {
                method == req_method && req_path.starts_with(prefix)
            }
        }
    }

    /// 匹配字面量（Exact = path / Prefix = prefix；挂载面取径与判定面
    /// 共用）。
    pub fn literal(&self) -> &'static str {
        match self {
            PublicPath::Exact { path, .. } => path,
            PublicPath::Prefix { prefix, .. } => prefix,
        }
    }
}

/// POST 登录端点组内 REST 管道端点：ldap 未配置时中间件面 404 兜底
/// （能力不暴露），与 `/login` UI 表单（落回 401）分流。
pub const API_LOGIN_PATH: &str = "/api/auth/login";

/// 段④⑤⑥⑦放行路径全量（**单一权威**——放行判定（各 Step 分组消费）
/// 与 serve 路由挂载（oauth 端点组 / login）两处同源；改路径只改这里）。
/// 条目序 = 链序：④login POST ×2 → ⑤oauth ×6 → ⑥静态前缀 ×2 →
/// ⑦GET /login。
pub const PUBLIC_PATHS: &[PublicPath] = &[
    // ④：login 免鉴权端点（ldap 门在 Step 内收口）
    PublicPath::Exact {
        method: Some(Method::POST),
        path: API_LOGIN_PATH,
    },
    PublicPath::Exact {
        method: Some(Method::POST),
        path: "/login",
    },
    // ⑤：oauth 端点组（仅在 [auth.oauth] 在场时挂载——不在场时判定落空
    // 无害，404 由 router 自然出）
    PublicPath::Exact {
        method: Some(Method::GET),
        path: "/.well-known/oauth-authorization-server",
    },
    PublicPath::Exact {
        method: Some(Method::GET),
        path: "/.well-known/oauth-protected-resource",
    },
    PublicPath::Exact {
        method: Some(Method::POST),
        path: "/oauth/register",
    },
    PublicPath::Exact {
        method: Some(Method::POST),
        path: "/oauth/token",
    },
    PublicPath::Exact {
        method: Some(Method::GET),
        path: "/oauth/authorize",
    },
    PublicPath::Exact {
        method: Some(Method::POST),
        path: "/oauth/authorize",
    },
    // ⑥：静态资源与静态前端（GET /static/*、/app/*——防穿越由 handler 收口）
    PublicPath::Prefix {
        method: Method::GET,
        prefix: "/static/",
    },
    PublicPath::Prefix {
        method: Method::GET,
        prefix: "/app/",
    },
    // ⑦：GET /login 提示页公开（零数据）
    PublicPath::Exact {
        method: Some(Method::GET),
        path: "/login",
    },
];

/// 段④分组（login 免鉴权端点，ldap 门在 Step 内）。
pub const LOGIN_POST_GROUP: std::ops::Range<usize> = 0..2;
/// 段⑤分组（oauth 端点组六路）。
pub const OAUTH_GROUP: std::ops::Range<usize> = 2..8;
/// 段⑥分组（静态前缀两路）。
pub const STATIC_GROUP: std::ops::Range<usize> = 8..10;
/// 段⑦分组（GET /login）。
pub const LOGIN_GET_GROUP: std::ops::Range<usize> = 10..11;

/// 挂载面同源取径：按字面量查 [`PUBLIC_PATHS`]（不在表 → panic——路由
/// 装配期即错，挂载与放行两处不会漂移）。
pub fn public_path(path: &str) -> &'static str {
    PUBLIC_PATHS
        .iter()
        .find(|p| p.literal() == path)
        .map(PublicPath::literal)
        .unwrap_or_else(|| panic!("路径 {path:?} 不在 PUBLIC_PATHS 放行表"))
}

// ---- 链原语 ----

/// 单段判定产出。
#[derive(Debug)]
pub enum StepOutcome {
    /// 本段未终结判定——链继续（下一 Step）。
    Continue,
    /// 放行——公开放行或已注入身份，请求穿到 handler。
    Allow,
    /// 直接回响应（换发 302 / 401 / 404 / 挑战头）——链终止。
    Early(Response),
}

/// 链上下文：身份表单点（resolve / jwt_key / ldap_login_open /
/// cookie_secure 皆其既有 pub 位——最小字段集不镜像）。
pub struct AuthChainCtx<'a> {
    /// token 身份表（两源解析 + 配置位）。
    pub ids: &'a AuthIdentities,
}

/// 鉴权链单段：判定只读 method/URI/headers（身份命中段经
/// [`inject_identity`] 写 extensions），产出 [`StepOutcome`]。
#[async_trait::async_trait]
pub trait AuthStep: Send + Sync {
    /// 单段判定（命中身份的段注入 extensions 后以 Allow 终结链）。
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome;
}

/// 双插身份（三通道/JWT 两命中通道共用的单点）：MemIdentity（MCP 工具层
/// 授权的身份——lingtai-mcp re-export 本类型，extensions 顺流进 rmcp 会话）
/// 与 AuthContext（serve 内部消费）。插入序：先 MemIdentity 后 AuthContext。
pub fn inject_identity(ext: &mut axum::http::Extensions, user: &str, is_super: bool) {
    ext.insert(MemIdentity {
        user: user.to_string(),
        is_super,
    });
    ext.insert(AuthContext {
        user: user.to_string(),
        is_super,
    });
}

// ---- 九段 Step（判定逻辑自 serve auth_mw 逐字节搬运；段序=装配序） ----

/// 段①：GET `?code=` 一次性登录码换 cookie（码表消费：未用未过期 →
/// 302 回原路径 + Set-Cookie，cookie 值与 Path 限定取码行；一次性/短时效
/// ——URL 泄露面从永续 token 本体收窄为即焚码，#20 签名 URL 裁定）——
/// 恒最先。旧 `?token=` 换发已退役：token 查询参数不再被本段认领，带值
/// 走普通鉴权面（自然 401 / 登录重定向）。
struct TokenExchange;

#[async_trait::async_trait]
impl AuthStep for TokenExchange {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        let path = parts.uri.path().to_string();
        if parts.method == Method::GET
            && let Some(query) = parts.uri.query()
        {
            let split = split_code_query(query);
            if let Some(c) = split.code.as_deref()
                && let Some(row) = ctx.ids.consume_login_code(c).await
            {
                return StepOutcome::Early(exchange_response(
                    &path,
                    split.rest.as_deref(),
                    &row.cookie_value,
                    &row.path_prefix,
                    ctx.ids.cookie_secure,
                ));
            }
        }
        StepOutcome::Continue
    }
}

/// 段②：三通道并列恒时比较 + 首命中注入身份。
struct ResolveChannels;

#[async_trait::async_trait]
impl AuthStep for ResolveChannels {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        // 三通道并列：三组解析全部执行（绑定量无短路），之后按
        // Bearer > X-Lingtai-Token > cookie 取首个命中身份注入 extensions
        let (bearer_hit, x_hit, cookie_hit) = {
            let headers = &parts.headers;
            (
                ctx.ids.resolve(bearer_token(headers)).await,
                ctx.ids.resolve(x_lingtai_token(headers)).await,
                ctx.ids.resolve(cookie_token(headers)).await,
            )
        };
        if let Some(ctx) = bearer_hit.or(x_hit).or(cookie_hit) {
            inject_identity(&mut parts.extensions, &ctx.user, ctx.is_super);
            return StepOutcome::Allow;
        }
        StepOutcome::Continue
    }
}

/// 段③：JWT 第五通道（`/oauth/token` 签发的 access token）——Bearer 值
/// 三段 heuristic 且 `jwt_key` 在场（= oauth 在场）才进 HS256 验签；
/// oauth 未配时三段 Bearer 不进本判定，落回既有 401（零漂移）。now 用
/// 系统时钟（无注入面）。
struct JwtChannel;

#[async_trait::async_trait]
impl AuthStep for JwtChannel {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        let bearer_raw = bearer_token(&parts.headers).to_string();
        let jwt_presented = bearer_raw.split('.').count() == 3;
        if jwt_presented && ctx.ids.jwt_key.is_some() {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("系统时钟早于 UNIX_EPOCH（不应发生）")
                .as_secs();
            match ctx
                .ids
                .jwt_key
                .as_deref()
                .and_then(|key| verify_jwt(&bearer_raw, key, now))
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
                    inject_identity(&mut parts.extensions, &ctx.user, ctx.is_super);
                    return StepOutcome::Allow;
                }
                // 三段在场 + jwt_key 在场但验签/形态失败 → 401 invalid_token
                //（RFC 6750 §3 错误挑战形态——区别于无凭证的发现锚挑战头）
                None => return StepOutcome::Early(invalid_token_response()),
            }
        }
        StepOutcome::Continue
    }
}

/// 段④：login 免鉴权端点——登录前无身份可言。ldap 已配置
/// （`ldap_login_open`）放行（语义由各自 handler 收口）；未配置时不出
/// 登录面：REST `/api/auth/login` 404 兜底（能力不暴露），`/login` 落回
/// 段⑧既有 401。
struct LoginAllow {
    /// 段④分组（PUBLIC_PATHS 切片）。
    paths: &'static [PublicPath],
}

#[async_trait::async_trait]
impl AuthStep for LoginAllow {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        let path = parts.uri.path();
        if self.paths.iter().any(|p| p.allows(&parts.method, path)) {
            if ctx.ids.ldap_login_open {
                return StepOutcome::Allow;
            }
            if path == API_LOGIN_PATH {
                return StepOutcome::Early(StatusCode::NOT_FOUND.into_response());
            }
        }
        StepOutcome::Continue
    }
}

/// 段⑤：oauth 端点组公开免鉴权——well-known×2 元数据发现、register 开放
/// 注册（public client 无认证）、token 换发（PKCE/client 绑定校验自带
/// 语义）与 GET/POST `/oauth/authorize` 亦公开——handler 自判登录态：
/// 匿名 302 `/login?next=` 回跳是设计行为，中间件不得先拦成 401/通用
/// 跳转。
struct OauthPublic {
    /// 段⑤分组（PUBLIC_PATHS 切片）。
    paths: &'static [PublicPath],
}

#[async_trait::async_trait]
impl AuthStep for OauthPublic {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        _ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        if self
            .paths
            .iter()
            .any(|p| p.allows(&parts.method, parts.uri.path()))
        {
            return StepOutcome::Allow;
        }
        StepOutcome::Continue
    }
}

/// 段⑥：静态资源与静态前端公开（GET `/static/*` css/js/html 与 `/app/*`
/// 静态页壳）——无数据面，数据全经 REST 走段⑧既有鉴权；公开的必要
/// 理由：静态登录页 `/app/login` 自身引用 `/static/css/app.css`（未登录
/// 渲染需要样式，302 会让 CSS 请求拿到登录页 HTML）。防穿越由 handler
/// 收口（路径段白名单）。
struct StaticPrefix {
    /// 段⑥分组（PUBLIC_PATHS 切片）。
    paths: &'static [PublicPath],
}

#[async_trait::async_trait]
impl AuthStep for StaticPrefix {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        _ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        if self
            .paths
            .iter()
            .any(|p| p.allows(&parts.method, parts.uri.path()))
        {
            return StepOutcome::Allow;
        }
        StepOutcome::Continue
    }
}

/// 段⑦：GET `/login` 提示页公开（零数据）。
struct LoginGet {
    /// 段⑦分组（PUBLIC_PATHS 切片）。
    paths: &'static [PublicPath],
}

#[async_trait::async_trait]
impl AuthStep for LoginGet {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        _ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        if self
            .paths
            .iter()
            .any(|p| p.allows(&parts.method, parts.uri.path()))
        {
            return StepOutcome::Allow;
        }
        StepOutcome::Continue
    }
}

/// 段⑧：未通过收口——`/api/*`、`/mcp`、`/metrics` 与一切非 GET → 401
///（`/mcp` 无凭证且 oauth 在场 → 401 带 resource_metadata 发现锚挑战头）。
struct RequireAuth;

#[async_trait::async_trait]
impl AuthStep for RequireAuth {
    async fn apply(
        &self,
        parts: &mut axum::http::request::Parts,
        ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        let path = parts.uri.path();
        // /metrics 是机器消费端点（Prometheus scrape）——无凭据 401 与
        // /api/* 同形，302 到登录页会让抓取端拿到 HTML（M98）
        if path.starts_with("/api")
            || path == "/mcp"
            || path == "/metrics"
            || parts.method != Method::GET
        {
            // /mcp 无凭证 + oauth 在场 → 401 带 resource_metadata 发现锚
            //（MCP client 经此取 RS 元数据 `/.well-known/oauth-protected-
            // resource` 找 AS）。三段 Bearer 形态已在段③收口（失败早退
            // invalid_token），落到这里的 /mcp 必是无任何凭证形态（Bearer
            // 非三段按无凭证论）；oauth 不在场 = unauthorized_response
            // 原样。jwt_presented 重推与段③同式（链上 headers 不被改写，
            // 两处恒等值）。
            let jwt_presented = bearer_token(&parts.headers).split('.').count() == 3;
            if path == "/mcp" && ctx.ids.jwt_key.is_some() && !jwt_presented {
                return StepOutcome::Early(mcp_challenge_response());
            }
            return StepOutcome::Early(unauthorized_response());
        }
        StepOutcome::Continue
    }
}

/// 段⑨：其余 UI GET → 302 `/login` 引导。
struct UiRedirect;

#[async_trait::async_trait]
impl AuthStep for UiRedirect {
    async fn apply(
        &self,
        _parts: &mut axum::http::request::Parts,
        _ctx: &AuthChainCtx<'_>,
    ) -> StepOutcome {
        StepOutcome::Early(found_redirect("/login"))
    }
}

/// 装配序 = 现九段隐序（pub 供组合根/测试自建链）：
/// TokenExchange→ResolveChannels→JwtChannel→LoginAllow→OauthPublic→
/// StaticPrefix→LoginGet→RequireAuth→UiRedirect。
pub fn default_chain() -> Vec<Box<dyn AuthStep>> {
    vec![
        Box::new(TokenExchange),
        Box::new(ResolveChannels),
        Box::new(JwtChannel),
        Box::new(LoginAllow {
            paths: &PUBLIC_PATHS[LOGIN_POST_GROUP],
        }),
        Box::new(OauthPublic {
            paths: &PUBLIC_PATHS[OAUTH_GROUP],
        }),
        Box::new(StaticPrefix {
            paths: &PUBLIC_PATHS[STATIC_GROUP],
        }),
        Box::new(LoginGet {
            paths: &PUBLIC_PATHS[LOGIN_GET_GROUP],
        }),
        Box::new(RequireAuth),
        Box::new(UiRedirect),
    ]
}

/// 鉴权中间件本体（`from_fn_with_state` 挂载，state = token 身份表）——
/// 薄编排：遍历 [`default_chain`] match [`StepOutcome`]（Allow → 放行穿
/// handler〔身份命中段已注入 extensions〕/ Early → 直接回响应 / Continue
/// → 下一段）。链尽未终结是尾段恒终结下的防御位，按未通过 401 兜底。
pub async fn auth_mw(State(ids): State<AuthIdentities>, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    let ctx = AuthChainCtx { ids: &ids };
    for step in default_chain() {
        match step.apply(&mut parts, &ctx).await {
            StepOutcome::Continue => {}
            StepOutcome::Allow => {
                return next.run(Request::from_parts(parts, body)).await;
            }
            StepOutcome::Early(resp) => return resp,
        }
    }
    unauthorized_response()
}

// ---- 三通道凭证提取（缺失/不可解析 → ""，与空串凭证同拒） ----

/// `Authorization: Bearer <t>` → t（scheme 大小写不敏感，RFC 7235）。
///（serve 限流中间件同源消费——三通道提取不复制口径。）
pub fn bearer_token(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, rest)| rest.trim())
        .unwrap_or("")
}

/// `X-Lingtai-Token: <t>` → t。
pub fn x_lingtai_token(headers: &HeaderMap) -> &str {
    headers
        .get("x-lingtai-token")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .unwrap_or("")
}

/// cookie `lingtai_auth=<t>` → t（多条 Cookie 头、多对 cookie 中找首个）。
pub fn cookie_token(headers: &HeaderMap) -> &str {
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
    code: Option<String>,
    rest: Option<String>,
}

/// 拆出 `code` 参数（首个出现者生效，重复出现不覆盖也不回填进 rest），
/// 其余参数按原语义重编码保留（百分号转义往返等价）。
fn split_code_query(query: &str) -> SplitQuery {
    let mut code = None;
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        if k == "code" {
            if code.is_none() {
                code = Some(v.into_owned());
            }
        } else {
            ser.append_pair(&k, &v);
        }
    }
    let rest = ser.finish();
    SplitQuery {
        code,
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

/// 401 + `WWW-Authenticate: Bearer error="invalid_token"`（三段 Bearer 进
/// 了 JWT 判定但验签/claims 形态失败——RFC 6750 §3 的错误挑战形态；响应
/// 体与 [`unauthorized_response`] 同形）。
fn invalid_token_response() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer error=\"invalid_token\"")],
        Json(serde_json::json!({ "error": "unauthorized" })),
    )
        .into_response()
}

/// 401 + `WWW-Authenticate: Bearer resource_metadata=…, error="invalid_token"`
///（`/mcp` 无凭证且 oauth 在场的发现锚挑战头——MCP client 由此取
/// `/.well-known/oauth-protected-resource` 元数据找 AS 走授权流；
/// resource 相对路径 = 同源发现，RFC 9728 形态）。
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
///（serve oauth.rs 的 authorize 跳转同源消费，不复制组装口径。）
pub fn found_redirect(location: &str) -> Response {
    let mut resp = StatusCode::FOUND.into_response();
    // Location 值来自请求 URI 的百分号转义 ASCII——from_str 仅剩防御位
    if let Ok(v) = axum::http::HeaderValue::from_str(location) {
        resp.headers_mut().insert(header::LOCATION, v);
    }
    resp
}

/// 303 重定向（[`found_redirect`] 同形，仅状态码不同——「换一张页面」
/// 语义：请求方法与体不带到目标）。
pub fn see_other(location: &str) -> Response {
    let mut resp = found_redirect(location);
    *resp.status_mut() = StatusCode::SEE_OTHER;
    resp
}

/// `?code=` 有效兑换：Set-Cookie（HttpOnly/SameSite=Lax/Path=码行
/// path_prefix，cookie_secure 开时尾追 Secure）+ 302 回原路径（code 剥离；
/// `/login` 命中则回首页——已登录不再停提示页）。
fn exchange_response(
    path: &str,
    rest: Option<&str>,
    cookie_value: &str,
    cookie_path: &str,
    cookie_secure: bool,
) -> Response {
    let location = if path == "/login" {
        "/".to_string()
    } else {
        match rest {
            Some(r) => format!("{path}?{r}"),
            None => path.to_string(),
        }
    };
    let mut resp = found_redirect(&location);
    set_auth_cookie_at(&mut resp, cookie_value, cookie_path, cookie_secure);
    resp
}

/// 登录 cookie 下发（HttpOnly/SameSite=Lax/Path=/；`cookie_secure` 开时
/// 尾追 `; Secure`——仅 HTTPS 发送，缺省关时串逐字节不变）：`/login`
/// 表单登录流（serve 表单壳）用——cookie 参数单一格式权威。token 由服务端
/// 生成（64 hex，URL/Cookie 安全字符）——from_str 失败仅剩防御位
///（warn 不阻断）。一次性码换发流（[`exchange_response`]）用
/// [`set_auth_cookie_at`]（Path 按码行限定）。
pub fn set_auth_cookie(resp: &mut Response, token: &str, secure: bool) {
    set_auth_cookie_at(resp, token, "/", secure);
}

/// [`Self::set_auth_cookie`] 的 Path 变体：`path` 是码行的 cookie 限定前缀
/// （`?code=` 换发流——码签发时定死的浏览器侧可见范围）。
pub fn set_auth_cookie_at(resp: &mut Response, token: &str, path: &str, secure: bool) {
    let mut cookie = format!("{AUTH_COOKIE}={token}; HttpOnly; SameSite=Lax; Path={path}");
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

    const CODE: &str = "sekret-login-code-m8";

    #[test]
    fn split_code_query_variants() {
        // 仅 code → rest None（回跳不带尾随 ?）
        let s = split_code_query(&format!("code={CODE}"));
        assert_eq!(s.code.as_deref(), Some(CODE));
        assert_eq!(s.rest, None);
        // 其余参数保留（code 在首）
        let s = split_code_query(&format!("code={CODE}&q=%E7%81%B5&n=1"));
        assert_eq!(s.code.as_deref(), Some(CODE));
        assert_eq!(s.rest.as_deref(), Some("q=%E7%81%B5&n=1"));
        // code 在中/尾、百分号解码（重编码取 form 规范形：空格 → '+'）
        let s = split_code_query("q=a%20b&code=cod%2Fx&z=1");
        assert_eq!(s.code.as_deref(), Some("cod/x"));
        assert_eq!(s.rest.as_deref(), Some("q=a+b&z=1"));
        // 无 code 参数
        let s = split_code_query("q=1");
        assert_eq!(s.code, None);
        assert_eq!(s.rest.as_deref(), Some("q=1"));
        // 重复 code：首个生效
        let s = split_code_query("code=a&code=b");
        assert_eq!(s.code.as_deref(), Some("a"));
        assert_eq!(s.rest, None);
        // 旧 token 参数不再是认领位（#20 退役——变普通参数进 rest）
        let s = split_code_query("token=sekret-token-m8");
        assert_eq!(s.code, None);
        assert_eq!(s.rest.as_deref(), Some("token=sekret-token-m8"));
    }

    /// 放行表分组形态与判定语义：各组条目数/方法位/前缀界全锁定（挂载
    /// 面 public_path 取径与放行判定同源）。
    #[test]
    fn public_paths_groups_and_allows() {
        // 段④：POST 登录两端点（方法位精确——GET /login 不中本组）
        let login = &PUBLIC_PATHS[LOGIN_POST_GROUP];
        assert_eq!(login.len(), 2);
        assert!(
            login
                .iter()
                .any(|p| p.allows(&Method::POST, "/api/auth/login"))
        );
        assert!(login.iter().any(|p| p.allows(&Method::POST, "/login")));
        assert!(!login.iter().any(|p| p.allows(&Method::GET, "/login")));
        // 段⑤：oauth 六路
        let oauth = &PUBLIC_PATHS[OAUTH_GROUP];
        assert_eq!(oauth.len(), 6);
        for (m, path) in [
            (&Method::GET, "/.well-known/oauth-authorization-server"),
            (&Method::GET, "/.well-known/oauth-protected-resource"),
            (&Method::POST, "/oauth/register"),
            (&Method::POST, "/oauth/token"),
            (&Method::GET, "/oauth/authorize"),
            (&Method::POST, "/oauth/authorize"),
        ] {
            assert!(oauth.iter().any(|p| p.allows(m, path)), "{path}");
        }
        assert!(!oauth.iter().any(|p| p.allows(&Method::GET, "/oauth/token")));
        // 段⑥：GET 静态前缀（前缀界：/statics 不中 /static/）
        let st = &PUBLIC_PATHS[STATIC_GROUP];
        assert_eq!(st.len(), 2);
        assert!(
            st.iter()
                .any(|p| p.allows(&Method::GET, "/static/css/app.css"))
        );
        assert!(st.iter().any(|p| p.allows(&Method::GET, "/app/login")));
        assert!(!st.iter().any(|p| p.allows(&Method::POST, "/static/x.js")));
        assert!(!st.iter().any(|p| p.allows(&Method::GET, "/statics")));
        // 段⑦：GET /login（POST /login 属段④）
        let lg = &PUBLIC_PATHS[LOGIN_GET_GROUP];
        assert_eq!(lg.len(), 1);
        assert!(lg.iter().any(|p| p.allows(&Method::GET, "/login")));
        assert!(!lg.iter().any(|p| p.allows(&Method::POST, "/login")));
        // 挂载面取径同源（表内可查；/login 双条目取首）
        assert_eq!(public_path("/login"), "/login");
        assert_eq!(public_path("/oauth/token"), "/oauth/token");
    }
}
