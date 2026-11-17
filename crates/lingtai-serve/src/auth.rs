//! Token 鉴权中间件 + `/login` 提示页（M8-T1，裁定 R-M8-1/2/3）。
//!
//! - **覆盖面**：挂在 [`crate::build_router_with_auth`] 最外层——`/api/*`、
//!   UI 全路由与 `/mcp`（`route_service` 挂载，layer 在其后加即覆盖）全走
//!   本中间件；开启态唯一公开端点是 `/login` 提示页（零数据）。
//! - **三通道并列**（R-M8-2）：`Authorization: Bearer <t>` ==
//!   `X-Lingtai-Token: <t>` == cookie `lingtai_auth=<t>`，任一命中即过；
//!   三通道**都算完**才出结论（`|` 非 `||`，不短路——时序不泄露命中的
//!   是哪个通道）。比较恒时（手写 XOR fold，不引依赖）。
//! - **通道与协议面**（R-M8-3）：/mcp streamable-http 客户端走 header
//!   （Bearer/X-Lingtai-Token，cookie 不适用）；cookie 是 UI 专属。
//! - **UI login 流**：GET 无凭证 → 302 `/login`；任意页 GET 带有效
//!   `?token=<t>` → Set-Cookie（HttpOnly/SameSite=Lax/Path=/）+ 302 回
//!   原路径（token 参数剥离，其余查询参数保留）；POST 无凭证 → 401
//!   （POST 不做换 cookie——表单/JSON body 不会被 302 重放）。
//! - **关闭态**：中间件不挂（[`crate::build_router`] 直通），与 M1 起的
//!   现状逐字节一致。

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};

/// UI 登录 cookie 名（HttpOnly，浏览器侧不可读）。
pub(crate) const AUTH_COOKIE: &str = "lingtai_auth";

/// 登录提示页标题。
const LOGIN_TITLE: &str = "登录 · 灵台";

/// `/login` 提示页正文（静态无数据：鉴权开启、?token= 用法、程序化通道；
/// token 正确来源 = serve 配置 `[server] auth_token`，页面不回显任何配置）。
const LOGIN_BODY: &str = "\
<h1>登录 · 灵台</h1>\n\
<p>本服务已开启 Token 鉴权。token 由部署管理员配置（serve 配置文件 \
<code>[server]</code> 段的 <code>auth_token</code> 值），请向管理员获取。</p>\n\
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

/// 鉴权中间件本体（`from_fn_with_state` 挂载，state = 配置的 token）。
///
/// 判定顺序：GET `?token=` 换 cookie 优先（命中即 302+Set-Cookie 返回）；
/// 随后三通道并列恒时比较；未通过按面分流——`/api/*`、`/mcp` 与一切
/// 非 GET → 401，UI GET → 302 `/login`（GET `/login` 本身放行）。
pub(crate) async fn auth_mw(State(expected): State<String>, req: Request, next: Next) -> Response {
    // 空配置 token 的防御纵深：任何凭证（含空缺省 ""）都不得匹配空期望
    // （run() 侧启动已对空串明确报错；此处兜底，绝不因空串放行）
    let usable = !expected.is_empty();
    let method = req.method().clone();
    let path = req.uri().path().to_string();

    // ?token= 换 cookie（仅 GET）：有效 → 302 回原路径 + Set-Cookie
    if method == Method::GET {
        if let Some(query) = req.uri().query() {
            let split = split_token_query(query);
            if let Some(t) = split.token.as_deref() {
                if usable & constant_time_eq(t.as_bytes(), expected.as_bytes()) {
                    return exchange_response(&path, split.rest.as_deref(), &expected);
                }
            }
        }
    }

    // 三通道并列（R-M8-2）：`|` 非 `||`——三个比较全部执行，无优先级短路
    let headers = req.headers();
    let hit = constant_time_eq(bearer_token(headers).as_bytes(), expected.as_bytes())
        | constant_time_eq(x_lingtai_token(headers).as_bytes(), expected.as_bytes())
        | constant_time_eq(cookie_token(headers).as_bytes(), expected.as_bytes());
    if usable & hit {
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
}
