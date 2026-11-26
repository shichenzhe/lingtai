//! LDAP login 核心管道（M50 Task 4，spec §1）：一处实现三面共用——
//! REST `POST /api/auth/login`（本 task 的 [`login_rest`] 薄壳）、Web UI
//! 登录表单（Task 7 消费 [`login_core`]）、CLI `lingtai login`（Task 8，
//! 经 REST）。放置裁定：独立小模块而非 api.rs（已 3600+ 行）——管道是
//! 内聚单元（验证 → JIT 建号 → 换发 token → 审计），api.rs 只挂一行
//! 路由（wire 清单单点）。
//!
//! 管道序（spec §1，错序即漏洞）：
//! 1. `[auth.ldap]` 未配置 → 404（能力不暴露——零漂移铁则：未配置时
//!    `/api/auth/login` 恒 404，中间件面（无凭证请求）与 handler 面
//!    （带凭证/无中间件形态）双兜）；
//! 2. body 缺 username/password → 422（serde 拒收；REST 壳以
//!    `Result<Json, JsonRejection>` 把拒绝收成值，保 404 优先于 422）；
//! 3. username 白名单（[`crate::auth::valid_username`] + `default` 保留名
//!    ——与建号面 `user_create_validate` 同口径，先于 LDAP 外呼）→ 400；
//! 4. LDAP 验证（[`crate::ldap::LdapVerifier`]，AppState 注入）：凭据错
//!    → 401；上游不可达/超时 → 503（对称 L0「上游错如实 503」——通用
//!    文案，细节只进服务端日志）；
//! 5. users 表：disabled → 403（拒登不自动恢复）；不存在 → JIT 建号
//!    （恒非超管，首枚令牌即登录令牌——create_user 单事务原子）+ 审计
//!    `user.created`；存在 → 继续（同名语义：身份权威归 LDAP 密码，
//!    管理员预建号的主人同样可 LDAP 登录换发新 token，不区分来源）；
//! 6. 发 token：`generate_user_token`（32 字节 hex）sha256 入
//!    `user_tokens`（明文 token 永不落库，R-M15-1 沿袭），label 记请求
//!    值（缺省 "login"；Task 8 CLI 传 hostname 标签；入口 clamp 128
//!    字符——审计与行同吃截断值）；审计 `user.ldap_login` +
//!    `user.token_issued`。
//!
//! 安全铁则（M50 spec §6）：密码三不进——不进日志、不进审计事件
//! payload（payload 只含 username + label）、不进错误消息（503 通用
//! 文案）；失败登录不记审计事件（暴力破解审计归 LDAP 服务器日志，
//! 边界如实记录，不做虚假承诺）。

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::AppState;
use crate::api::user_create_validate;
use crate::auth::generate_user_token;
use crate::ldap::LdapError;

/// LDAP 登录成功审计（spec §12.11-7 族扩展；payload 含 username +
/// label，不含密码与 token）。JIT 建号复用
/// [`crate::api::USER_EVENT_CREATED`]（与建号管理面同 kind）。
pub(crate) const USER_EVENT_LDAP_LOGIN: &str = "user.ldap_login";
pub(crate) const USER_EVENT_TOKEN_ISSUED: &str = "user.token_issued";

/// label 字符上限（M50 Task 6 审查带下小修）：超长截断（128 字符，
/// char 边界安全）——审计事件与 user_tokens 行都吃 clamp 后的值；
/// CLI hostname / 表单自由文本远短于此，防御恶意超长输入撑爆行宽
/// 与事件体。
const LABEL_MAX_CHARS: usize = 128;

/// login 管道拒绝原因（REST 映射：NotConfigured→404 / BadRequest→400 /
/// InvalidCredentials→401 / Unreachable→503 / Disabled→403）。
pub(crate) enum LoginDenied {
    /// `[auth.ldap]` 未配置（能力不暴露——零漂移铁则）。
    NotConfigured,
    /// username 未过白名单/保留名（文案来自 `user_create_validate`）。
    BadRequest(String),
    /// LDAP 凭据无效（含空密码早拒——不依赖服务器端 unauthenticated
    /// bind 配置）。
    InvalidCredentials,
    /// LDAP 上游不可达/超时，或服务端存储层暂不可用（503 重试语义；
    /// 细节只进日志——不新增 500 臂，保本枚举对 [`LdapError`] 的镜像性）。
    Unreachable,
    /// 用户被禁用（`disabled_at` 非空——拒登不自动恢复）。
    Disabled,
}

/// login 审计事件落库（payload 只含 username + label——密码三不进之
/// 审计面；actor = 登录者本人 `human:<username>`——免鉴权端点无操作者
/// 身份，身份即登录主体；失败仅 warn 不阻断——审计是旁路，主写已提交）。
async fn login_audit(st: &AppState, kind: &str, username: &str, label: &str) {
    let e = lingtai_core::model::NewEvent {
        kind: kind.to_string(),
        actor: format!("human:{username}"),
        payload: serde_json::json!({ "username": username, "label": label }),
    };
    if let Err(err) = lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "login 审计事件落库失败（主操作已提交）");
    }
}

/// login 核心管道（spec §1；REST 壳 [`login_rest`] / UI 表单（Task 7）
/// 共用——三面单一实现）：成功返回 `(token 明文, 是否 JIT 建号)`。
///
/// 明文 token 只进返回值（REST 一次性响应 / UI 一次性 Set-Cookie），库里
/// 只落 sha256 hex；密码只进 [`crate::ldap::LdapVerifier::verify`] 的协议
/// 报文——不进日志、审计事件与错误消息。
pub(crate) async fn login_core(
    st: &AppState,
    username: &str,
    password: &str,
    label: &str,
) -> Result<(String, bool), LoginDenied> {
    // label clamp（管道开头——三面单一入口）：审计事件与 user_tokens 行
    // 都吃 clamp 后的值（char 边界安全，不劈多字节）
    let label = lingtai_dream::encode::truncate_chars(label, LABEL_MAX_CHARS);
    // 1. 未配置 → 404（验证器是管道的操作性依赖；配置快照与验证器在
    //    run() 同源装配、测试同源注入，二者不同时缺席）
    let Some(verifier) = st.ldap_verifier.as_ref() else {
        return Err(LoginDenied::NotConfigured);
    };
    // 3. 白名单先于 LDAP 外呼（组织外输入不触上游；与建号面同口径——
    //    trim、valid_username、default 保留名）
    let username = user_create_validate(username).map_err(LoginDenied::BadRequest)?;
    // 空密码早拒（InvalidCredentials 语义：空密码永不可能是有效凭证；
    // 也不给服务器端误配的 unauthenticated bind 留面）
    if password.is_empty() {
        return Err(LoginDenied::InvalidCredentials);
    }
    // 4. LDAP 验证（失败登录不记审计——spec §6）
    match verifier.verify(&username, password).await {
        Ok(()) => {}
        Err(LdapError::InvalidCredentials) => return Err(LoginDenied::InvalidCredentials),
        Err(LdapError::Unreachable(detail)) => {
            tracing::warn!(error = %detail, "login: LDAP 上游不可达（将 503）");
            return Err(LoginDenied::Unreachable);
        }
    }
    // 5. users 表三分支：disabled / JIT 建号 / 继续发 token
    let token = generate_user_token();
    let hash = crate::auth::sha256_hex(&token);
    let mut created = false;
    // 首枚令牌是否已随建号原子落（create_user 单事务 users 行 + 首枚
    // token，label="created"——DAO 建号语义；JIT 非竞态路径不再单独
    // issue，避免同 hash 撞 UNIQUE 或遗留无主凭证）
    let mut token_in_db = false;
    match st.lt.store.get_user(&username).await {
        Ok(Some(u)) if u.disabled_at.is_some() => return Err(LoginDenied::Disabled),
        Ok(Some(_)) => {}
        Ok(None) => match st.lt.store.create_user(&username, &hash, false).await {
            Ok(()) => {
                created = true;
                token_in_db = true;
                login_audit(st, crate::api::USER_EVENT_CREATED, &username, label).await;
            }
            Err(e) => {
                // JIT 竞态（并发同 username 首登，极窄窗）：对手已建号 →
                // 转查继续发 token（响亮收口不 panic）；用户仍不存在 =
                // 真存储层错误
                match st.lt.store.get_user(&username).await {
                    Ok(Some(u)) if u.disabled_at.is_some() => {
                        return Err(LoginDenied::Disabled);
                    }
                    Ok(Some(_)) => {}
                    _ => {
                        tracing::error!(error = %e, "login: JIT 建号失败（存储层，将 503）");
                        return Err(LoginDenied::Unreachable);
                    }
                }
            }
        },
        Err(e) => {
            tracing::error!(error = %e, "login: users 表读取失败（存储层，将 503）");
            return Err(LoginDenied::Unreachable);
        }
    }
    // 6. 发 token（既有用户与竞态败者；JIT 成功路径首枚已随建号落）
    // M54 Task 1：TTL 参数机械传 None（登录管道 expires_in_secs 接线归
    // Task 2 REST/CLI 面，本 task 零漂移）
    if !token_in_db {
        if let Err(e) = st.lt.store.issue_token(&username, &hash, label, None).await {
            tracing::error!(error = %e, "login: token 签发失败（存储层，将 503）");
            return Err(LoginDenied::Unreachable);
        }
    }
    login_audit(st, USER_EVENT_LDAP_LOGIN, &username, label).await;
    login_audit(st, USER_EVENT_TOKEN_ISSUED, &username, label).await;
    Ok((token, created))
}

/// `POST /api/auth/login` 入参（`label` 可缺省——空白/缺省 → "login"；
/// Task 8 CLI 传 hostname 标签）。
#[derive(Deserialize)]
pub(crate) struct LoginRequest {
    username: String,
    password: String,
    label: Option<String>,
}

/// 200 响应（`{username, token, created}`——token 唯一一次可见，
/// R-M15-1 同口径；`created` 标识本次是否 JIT 建号）。
#[derive(serde::Serialize)]
struct LoginGranted {
    username: String,
    token: String,
    created: bool,
}

/// REST 壳（薄）：`Result<Json, JsonRejection>` 把 serde 拒收收成值而非
/// 提取器先行短路——「未配置 → 404」得以优先于「缺字段 → 422」
///（spec §1 管道序：未配置态对畸形 body 也恒 404）；管道本体在
/// [`login_core`]。
pub(crate) async fn login_rest(
    State(st): State<Arc<AppState>>,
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
    } = req;
    // label 缺省/空白 → "login"（CLI Task 8 传 hostname 标签）
    let label = label_opt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("login")
        .to_string();
    // 与管道同口径 trim（core 内建号/审计用的是 trim 后值——响应回显
    // 不带边界空白）
    let username = username.trim().to_string();
    match login_core(&st, &username, &password, &label).await {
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
    }
}
