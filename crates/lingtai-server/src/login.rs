//! LDAP login REST 壳（传输面驻留件）：管道核心 [`login_core`] 六步
//! （label clamp → 未配置 404 → 白名单 → LDAP 验证 → users 三分支 →
//! 发 token + 审计）已迁 lingtai-identity（`login` 模块），三面
//! （REST 本壳 / Web UI 表单壳 [`crate::auth::login_submit`] / CLI 经
//! REST）共用单点。本模块驻留 REST 传输壳：serde body 提取（拒收收
//! 成值——「未配置 → 404」优先于「缺字段 → 422」）、状态码映射与
//! [`LoginDenied`]/[`LoginCtx`]/[`login_core`] 转发（UI 表单壳与挂载
//! 面消费同路径）。
//!
//! 管道序与安全铁则（密码三不进——不进日志/审计 payload/错误消息）
//! 见 lingtai-identity `login` 模块。

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::http::{HeaderMap, request::Parts};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::AppState;

pub use lingtai_identity::login::{LoginCtx, LoginDenied, LoginGuard, login_core};

/// `POST /api/auth/login` 入参（`label` 可缺省——空白/缺省 → "login"；
/// CLI 传 hostname 标签；`expires_in_secs`（u64 可选——0/缺省 = 永久；
/// 非 u64 形态（负数/字符串）serde 拒收 422，additive 键不影响既有三键
/// body）。非 0 时钳 60..31_536_000（不 400——文档明示钳制，响应不
/// 回显钳后值）。
#[derive(Deserialize)]
pub(crate) struct LoginRequest {
    username: String,
    password: String,
    label: Option<String>,
    expires_in_secs: Option<u64>,
}

/// 200 响应（`{username, token, created}`——token 唯一一次可见，
/// 同口径；`created` 标识本次是否 JIT 建号）。
#[derive(serde::Serialize)]
struct LoginGranted {
    username: String,
    token: String,
    created: bool,
}

/// 连接对端地址（`ConnectInfo` extension）；请求没带这个 extension
/// （oneshot 等测试形态）就是 `None`。
pub(crate) fn peer_ip(parts: &Parts) -> Option<IpAddr> {
    parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip())
}

/// 这次登录请求的限流上下文：对端地址 + 受信代理带来的 `X-Forwarded-For`
/// + 入口面标签（审计 payload 的 `face`）——两个传输面共用。
pub(crate) fn login_guard(
    st: &AppState,
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    face: &'static str,
) -> LoginGuard {
    let forwarded_for = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok());
    st.auth_fail.login.context(peer, forwarded_for, face)
}

/// REST 壳（薄）：`Result<Json, JsonRejection>` 把 serde 拒收收成值而非
/// 提取器先行短路——「未配置 → 404」得以优先于「缺字段 → 422」
///（管道序：未配置态对畸形 body 也恒 404）；管道本体在
/// [`login_core`]（状态面 [`LoginCtx`]：验证器 + Store 窄视图，自
/// `AppState` 装配）。
pub(crate) async fn login_rest(
    State(st): State<Arc<AppState>>,
    parts: Parts,
    payload: Result<Json<LoginRequest>, JsonRejection>,
) -> Response {
    // 1. 未配置 → 404（中间件已兜无凭证请求；此处覆盖带凭证穿透
    //    中间件与无鉴权态两种形态——与 login_core 的 NotConfigured 同源）
    if st.ldap_verifier.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // 2. 缺字段/坏 body → 422（serde 拒收文案透传——调用方自己的 body）
    let req = match payload {
        Ok(Json(req)) => req,
        Err(rej) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "error": format!("invalid login body: {rej}") })),
            )
                .into_response();
        }
    };
    let LoginRequest {
        username,
        password,
        label: label_opt,
        expires_in_secs,
    } = req;
    // label 缺省/空白 → "login"（CLI 传 hostname 标签）
    let label = label_opt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("login")
        .to_string();
    // TTL：缺省/0 → 0（= 永久，管道内 effective_ttl 收口）——REST-only
    // additive 键（MCP wire 不动）
    let ttl_secs = expires_in_secs.unwrap_or(0);
    // 与管道同口径 trim（core 内建号/审计用的是 trim 后值——响应回显
    // 不带边界空白）
    let username = username.trim().to_string();
    let guard = login_guard(&st, peer_ip(&parts), &parts.headers, "rest");
    let ctx = LoginCtx::new(st.ldap_verifier.clone(), Arc::clone(&st.lt.store), guard);
    match login_core(&ctx, &username, &password, &label, ttl_secs).await {
        Ok((token, created)) => (
            StatusCode::OK,
            Json(LoginGranted {
                username,
                token,
                created,
            }),
        )
            .into_response(),
        Err(LoginDenied::NotConfigured) => StatusCode::NOT_FOUND.into_response(),
        Err(LoginDenied::BadRequest(msg)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
        Err(LoginDenied::InvalidCredentials) => (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "invalid credentials" })),
        )
            .into_response(),
        Err(LoginDenied::Unreachable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            // 通用文案（L0 先例：细节只进服务端日志，不向客户端外泄——
            // 上游内文可能含内网拓扑）
            Json(serde_json::json!({ "error": "login unavailable: ldap upstream unreachable" })),
        )
            .into_response(),
        Err(LoginDenied::Disabled) => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": "account is disabled" })),
        )
            .into_response(),
        Err(LoginDenied::Throttled { retry_after_secs }) => (
            StatusCode::TOO_MANY_REQUESTS,
            [(
                axum::http::header::RETRY_AFTER,
                retry_after_secs.to_string(),
            )],
            Json(serde_json::json!({
                "error": "too many failed login attempts",
                "retry_after_secs": retry_after_secs,
            })),
        )
            .into_response(),
    }
}
