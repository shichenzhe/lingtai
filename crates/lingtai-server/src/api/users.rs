use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lingtai_store::backend::{PurgeCounts, PurgeScope};
use lingtai_types::model::{CoreError, Memory};
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::{
    audit_user_event, audit_user_event_payload, error_response, guard_of, user_mgmt_actor,
};

// ---- （spec §12.11-3）用户账号管理端点（仅超管） ----

/// 审计事件五类（spec §12.11-7；payload 含目标 username，不含 token）。
/// `user.created` 单点在 lingtai-identity（login 管道 JIT 建号审计同
/// kind 单源）；其余四类常量驻本模块。
pub(crate) use lingtai_identity::login::USER_EVENT_CREATED;
pub(crate) const USER_EVENT_TOKEN_RESET: &str = "user.token_reset";
pub(crate) const USER_EVENT_DISABLED: &str = "user.disabled";
pub(crate) const USER_EVENT_ENABLED: &str = "user.enabled";
pub(crate) const USER_EVENT_DELETED: &str = "user.deleted";
/// （spec §3）角色变更审计——payload 含 username + is_admin
/// （目标账号 + 变更后角色；仍无 token 面）。
pub(crate) const USER_EVENT_ROLE_CHANGED: &str = "user.role_changed";
/// v24（2026-12-01）：用户档案变更审计——payload 含 username +
/// display_name/email（请求镜像；None = 未改字段，Some = 终值语义同 PATCH）。
pub(crate) const USER_EVENT_PROFILE_UPDATED: &str = "user.profile_updated";
/// （spec §3）令牌吊销审计——payload 含 username + id
/// （定向吊销键；token 明文/hash 永不进事件）。
pub(crate) const USER_EVENT_TOKEN_REVOKED: &str = "user.token_revoked";

/// 用户 wire 形态（列表/状态变更响应；**无 token_hash**——hash 是凭证
/// 等价物，不出管理面）。
#[derive(serde::Serialize)]
pub(crate) struct UserDto {
    username: String,
    is_admin: bool,
    /// v24（2026-12-01）：姓名 / 邮箱（人读档案；None = 未设）。
    display_name: Option<String>,
    email: Option<String>,
    created_at: String,
    disabled_at: Option<String>,
}

impl UserDto {
    fn of(u: &lingtai_store::backend::UserRecord) -> Self {
        Self {
            username: u.username.clone(),
            is_admin: u.is_admin,
            display_name: u.display_name.clone(),
            email: u.email.clone(),
            created_at: u.created_at.clone(),
            disabled_at: u.disabled_at.clone(),
        }
    }
}

/// 建/重置响应（`{username, token}`——token **唯一一次可见**）。
#[derive(serde::Serialize)]
pub(crate) struct UserTokenDto {
    username: String,
    token: String,
}

/// 角色变更响应（spec §3：精确两键 `{username, is_admin}`）。
#[derive(serde::Serialize)]
pub(crate) struct UserRoleDto {
    username: String,
    is_admin: bool,
    /// v24：PATCH 响应回显档案终态（读回源行——多字段 PATCH 后各字段
    /// 现值由服务端权威，不回显请求镜像）。
    display_name: Option<String>,
    email: Option<String>,
}

/// 令牌 wire 形态（spec §3）：`{id, label, created_at}`——源
/// [`lingtai_store::backend::TokenRecord`] 无 hash 字段 = 编译期锁死泄漏面
/// （明文 token 库里本就没有）；id 是吊销的定向键。
#[derive(serde::Serialize)]
pub(crate) struct TokenDto {
    id: i64,
    label: String,
    created_at: String,
}

impl TokenDto {
    pub(crate) fn of(t: &lingtai_store::backend::TokenRecord) -> Self {
        Self {
            id: t.id,
            label: t.label.clone(),
            created_at: t.created_at.clone(),
        }
    }
}

/// 建号入参校验（REST POST；UI 建号表单同口径消费）——单点在
/// lingtai-identity（login 管道白名单同口径单源）：trim + username
/// 白名单 + "default" 保留名拒绝。
use lingtai_identity::login::user_create_validate;

/// 姓名长度上限（字符数）——范围标签「个人：<姓名>」与清单列的可读上限。
pub(crate) const DISPLAY_NAME_MAX: usize = 64;

/// 建号面的姓名校验：去首尾空白；显式空白 / 超长 400（姓名必填——
/// 范围显示靠它）。缺键不入本校验（兼容既有调用方，显示回落用户名）。
pub(crate) fn display_name_validate(raw: &str) -> Result<String, String> {
    let n = raw.trim();
    if n.is_empty() {
        return Err("姓名不能为空".to_string());
    }
    if n.chars().count() > DISPLAY_NAME_MAX {
        return Err(format!("姓名过长：最多 {DISPLAY_NAME_MAX} 个字符"));
    }
    Ok(n.to_string())
}

/// 同名冲突 409 响应体：`{error, code:"conflict"}`——前端按机器码出
/// 本地化提示。
fn user_conflict(username: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": format!("user {username:?} already exists"),
            "code": "conflict"
        })),
    )
        .into_response()
}

/// 最后超管锁死 409 响应：判定已下沉到 core 的**单语句条件
/// disable/delete**（[`lingtai_store::backend::StoreBackend::disable_user_guard_last_admin`]
/// / [`lingtai_store::backend::StoreBackend::delete_user_cascade_guard_last_admin`]，
/// rows_affected 判定——三步 TOCTOU 窗口收窄到语句内；并发语义注记见
/// trait 文档）。bootstrap "default" 是配置身份不入 users 表 = 永远有
/// 兜底入口，但库内至少保留一个超管行是账号体系的完整性要求。
fn last_admin_locked_response(username: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": format!(
                "refusing to remove the last admin user {:?} (bootstrap \"default\" \
                 is a config identity outside the users table; keep at least one \
                 admin row — add another admin first)",
                username
            )
        })),
    )
        .into_response()
}

/// 目标用户前置读取：Some(404)（缺行）/ Some(500)（读失败）/ None(行)。
async fn get_target_user(
    st: &Arc<AppState>,
    username: &str,
) -> Result<lingtai_store::backend::UserRecord, Response> {
    match st.lt.store.get_user(username).await {
        Ok(Some(u)) => Ok(u),
        Ok(None) => Err(error_response(anyhow::Error::new(CoreError::NotFound(
            format!("user {username}"),
        )))),
        Err(e) => Err(error_response(e)),
    }
}

/// GET /api/users：全量用户（username 升序；无 token_hash）。
pub(super) async fn users_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_users().await {
        Ok(rows) => {
            let dtos: Vec<UserDto> = rows.iter().map(UserDto::of).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// POST /api/users `{username, is_admin?}`：服务端生成 token（32 字节 hex，
/// ）→ 201 + `{username, token}`（token 唯一一次可见）；同名 409；
/// 审计 `user.created`。
#[derive(Deserialize)]
pub(super) struct CreateUserRequest {
    username: String,
    #[serde(default)]
    is_admin: bool,
    /// 建号可携档案：`display_name` 显式传入须非空且不超长（去首尾
    /// 空白入库）；缺键 = 未设（显示回落用户名）。
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

pub(super) async fn users_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<CreateUserRequest>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let username = match user_create_validate(&req.username) {
        Ok(u) => u,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    let display_name = match req.display_name.as_deref() {
        Some(raw) => match display_name_validate(raw) {
            Ok(n) => Some(n),
            Err(msg) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": msg, "code": "invalid" })),
                )
                    .into_response();
            }
        },
        None => None,
    };
    // 用户名唯一（users.username 两后端均为主键）：同名先查出 409 指引；
    // 库级 PK 为并发兜底
    match st.lt.store.get_user(&username).await {
        Ok(Some(_)) => return user_conflict(&username),
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
    // 服务端生成 token：明文只进响应（一次性），库里只落 sha256 hex；
    // 管理员建号无 TTL 面 → None = 首枚永久（缺省零漂移；TTL 只在
    // login 管道按次可选）
    let token = crate::auth::generate_user_token();
    let hash = crate::auth::sha256_hex(&token);
    if let Err(e) = st
        .lt
        .store
        .create_user(&username, &hash, req.is_admin, None)
        .await
    {
        // 并发撞主键（先查后建之间的竞态）：库级 PK 拒绝时对手行已
        // 提交，回查命中即按同名 409 出；其余错误原样 500
        if let Ok(Some(_)) = st.lt.store.get_user(&username).await {
            return user_conflict(&username);
        }
        return error_response(e);
    }
    // 建号可携档案（可选步——失败仅响应该错，账号已建可编辑补档）
    if (display_name.is_some() || req.email.is_some())
        && let Err(e) = st
            .lt
            .store
            .update_user_profile(&username, display_name.as_deref(), req.email.as_deref())
            .await
    {
        return error_response(e);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_CREATED, &actor, &username).await;
    (StatusCode::CREATED, Json(UserTokenDto { username, token })).into_response()
}

/// POST /api/users/{u}/reset-token：新 token（旧即失效——hash 整行覆盖）；
/// 200 + `{username, token}`；审计 `user.token_reset`（不受最后超管锁死
/// 约束——reset 不是移除路径）。
pub(super) async fn users_reset_token(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let token = crate::auth::generate_user_token();
    let hash = crate::auth::sha256_hex(&token);
    if let Err(e) = st.lt.store.reset_user_token(&username, &hash).await {
        return error_response(e);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_TOKEN_RESET, &actor, &username).await;
    (StatusCode::OK, Json(UserTokenDto { username, token })).into_response()
}

/// 一次性登录码签发审计（#20 签名 URL）：payload 含目标 username +
/// path/ttl（码明文与 token 面**永不进事件**；兑换侧 kind
/// `user.login_code_used` 单点在 lingtai-identity）。
pub(crate) const USER_EVENT_LOGIN_CODE_ISSUED: &str = "user.login_code_issued";

/// `POST /api/users/{u}/login-code` 的请求体（可选键，空 body 与 `{}` 同义）：
/// `path` = 换发 cookie 的浏览器侧可见范围（缺省 `/app`——UI 面）；`ttl_secs`
/// = 码时效（缺省 900、钳 [60, 86400]——URL 里的码过窗即废）。
#[derive(Deserialize, Default)]
struct LoginCodeRequest {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    ttl_secs: Option<u64>,
}

/// 登录码响应：`code` 明文唯一一次可见（库存 sha256）；`path` 回显换发
/// cookie 的 Path 限定——调用方自拼 `https://<host><path>?code=<code>`
///（服务端不拼 origin——反代部署的公网地址服务端不可知）。
#[derive(serde::Serialize)]
struct LoginCodeDto {
    username: String,
    code: String,
    path: String,
    expires_at: String,
}

/// `path` 键校验（Set-Cookie Path 属性值 + 回跳 Location 前缀——两者都
/// 吃这个串）：`/` 开头、无空白/控制字符、无 `;`（cookie 参数分隔符）、
/// 无 `//`（防 `Path=//evil` 异站形态）；相对路径段——带 scheme/host 的
/// 串天然不 `/` 开头即拒。
fn login_code_path_validate(raw: &str) -> Result<String, String> {
    let p = raw.trim();
    if !p.starts_with('/') {
        return Err("path 必须以 / 开头（相对本站路径段）".into());
    }
    if p.chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == ';' || c == '\\')
    {
        return Err("path 含空白/控制字符/分号/反斜杠——非法".into());
    }
    if p.contains("//") {
        return Err("path 不得含 //".into());
    }
    Ok(p.to_string())
}

/// POST /api/users/{u}/login-code（#20 签名 URL）：给目标用户签一枚
/// 一次性登录码（128bit+ 随机，库存 sha256、过期/已用即废）+ 同值落一枚
/// user_tokens 令牌（label `login-code`）——兑换后 Set-Cookie 的值即码，
/// 自此走普通 token 通道（`?code=` 换发 URL 里的凭证形态从永续 token
/// 收窄为短时效一次性码）。门序照 reset-token：超管门 → 目标 404。
///LDAP/JWT-only 用户（无 token 通道）同可签——码本身就是那枚 token。
pub(super) async fn users_login_code(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let req: LoginCodeRequest = if body.is_empty() {
        LoginCodeRequest::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(r) => r,
            Err(e) => {
                return error_response(anyhow::Error::new(CoreError::Invalid(format!(
                    "invalid login-code body: {e}"
                ))));
            }
        }
    };
    let path = match req.path.as_deref() {
        None => "/app".to_string(),
        Some(p) => match login_code_path_validate(p) {
            Ok(v) => v,
            Err(msg) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": msg })),
                )
                    .into_response();
            }
        },
    };
    let ttl = req.ttl_secs.unwrap_or(900).clamp(60, 86_400);
    let code = crate::auth::generate_user_token();
    // 码即凭证：同值落 user_tokens（兑换后 cookie 值 = 码 = 普通 token——
    // 段② 起与既有 token 形态无异；label 名义归组，UI 令牌清单可辨）
    let hash = crate::auth::sha256_hex(&code);
    let token_id = match st
        .lt
        .store
        .issue_token(&username, &hash, "login-code", None)
        .await
    {
        Ok(id) => id,
        Err(e) => return error_response(e),
    };
    let expires_at = (chrono::Utc::now() + chrono::Duration::seconds(ttl as i64))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let row = match st
        .lt
        .store
        .create_login_code(&lingtai_store::backend::NewLoginCode {
            code: code.clone(),
            user: username.clone(),
            cookie_value: code.clone(),
            path_prefix: path.clone(),
            expires_at: expires_at.clone(),
        })
        .await
    {
        Ok(r) => r,
        Err(e) => {
            // 码行落库失败：已落的 token 行撤回（兑换不了码就该没有 token 面）
            let _ = st.lt.store.revoke_token(&username, token_id).await;
            return error_response(e);
        }
    };
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event_payload(
        &st,
        USER_EVENT_LOGIN_CODE_ISSUED,
        &actor,
        serde_json::json!({
            "username": username,
            "path": row.path_prefix,
            "expires_at": row.expires_at,
        }),
    )
    .await;
    (
        StatusCode::CREATED,
        Json(LoginCodeDto {
            username,
            code,
            path: row.path_prefix,
            expires_at: row.expires_at,
        }),
    )
        .into_response()
}

/// POST /api/users/{u}/disable：软禁用（`disabled_at` 落当前时间——认证
/// 即时失效）；最后超管锁死（单语句条件 UPDATE——判定与写入
/// 原子）；审计 `user.disabled`；响应刷新后的用户行。
pub(super) async fn users_disable(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404（锁死与否由单语句的 rows_affected 判定；前置读到
    // 语句之间行被并发删除的窄窗按 409 收口——拒错侧不损安全）
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let applied = match st.lt.store.disable_user_guard_last_admin(&username).await {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };
    if !applied {
        return last_admin_locked_response(&username);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_DISABLED, &actor, &username).await;
    match get_target_user(&st, &username).await {
        Ok(u) => (StatusCode::OK, Json(UserDto::of(&u))).into_response(),
        Err(resp) => resp,
    }
}

/// POST /api/users/{u}/enable：解除软禁用（`disabled_at` 置 NULL）——锁死
/// 保护的例外（enable 是恢复路径，恒放行）；审计 `user.enabled`。
pub(super) async fn users_enable(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    if let Err(e) = st.lt.store.set_user_disabled(&username, false).await {
        return error_response(e);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_ENABLED, &actor, &username).await;
    match get_target_user(&st, &username).await {
        Ok(u) => (StatusCode::OK, Json(UserDto::of(&u))).into_response(),
        Err(resp) => resp,
    }
}

/// DELETE /api/users/{u}：物理删 + scope_acl 同名行级联清理（
/// memories/events 软数据不动）；最后超管锁死（单语句条件
/// DELETE——判定与删除 + 级联同事务/同锁原子）；审计 `user.deleted`；204。
pub(super) async fn users_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404（同 disable：锁死与否由单语句判定）
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let deleted = match st
        .lt
        .store
        .delete_user_cascade_guard_last_admin(&username)
        .await
    {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };
    if !deleted {
        return last_admin_locked_response(&username);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_DELETED, &actor, &username).await;
    StatusCode::NO_CONTENT.into_response()
}

/// PATCH /api/users/{u} `{is_admin}`（spec §3）：
/// 升降超管位——仅超管；缺 is_admin 字段 → 422（serde 拒收）；404 不
/// 存在（前置 [`get_user`]）；**最后超管锁死**（单语句条件 UPDATE，
/// 降级需存在其他超管行，判定与写入同语句原子，
/// [`lingtai_store::backend::StoreBackend::set_user_admin`] 返 false → 409，
/// disable/delete 同族）；审计 `user.role_changed`（payload = username +
/// is_admin）；200 回 `{username, is_admin}`。UI 表单
/// `/ui/users/{username}/set-admin` 同口径消费（Task 7）。
#[derive(Deserialize)]
/// PATCH /api/users/{u} 请求（v24 扩展，**is_admin 必填语义零漂移**——
/// 缺键 422 既有契约不动）；`display_name` / `email` 为 additive 可选：
/// `None` = 不改、`Some("")` = 清空、`Some(v)` = 设值（v23 note 同款
/// 语义）。UI 编辑面恒带 is_admin 现值。
pub(super) struct PatchUserRequest {
    is_admin: bool,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

pub(super) async fn users_set_admin(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Json(req): Json<PatchUserRequest>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404（锁死与否由单语句的生效判定；前置读到语句之间行被
    // 并发删除的窄窗按 409 收口——拒错侧不损安全，disable/delete 同款）
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    // 角色步（必填语义零漂移；末超管锁死判定不变）
    {
        let applied = match st.lt.store.set_user_admin(&username, req.is_admin).await {
            Ok(b) => b,
            Err(e) => return error_response(e),
        };
        if !applied {
            return last_admin_locked_response(&username);
        }
        let actor = user_mgmt_actor(&auth, &headers);
        audit_user_event_payload(
            &st,
            USER_EVENT_ROLE_CHANGED,
            &actor,
            serde_json::json!({ "username": username, "is_admin": req.is_admin }),
        )
        .await;
    }
    // 档案步（v24：display_name/email 逐字段独立——None 不改 / Some 覆盖）
    if req.display_name.is_some() || req.email.is_some() {
        if let Err(e) = st
            .lt
            .store
            .update_user_profile(&username, req.display_name.as_deref(), req.email.as_deref())
            .await
        {
            return error_response(e);
        }
        let actor = user_mgmt_actor(&auth, &headers);
        audit_user_event_payload(
            &st,
            USER_EVENT_PROFILE_UPDATED,
            &actor,
            serde_json::json!({
                "username": username,
                "display_name": req.display_name,
                "email": req.email,
            }),
        )
        .await;
    }
    // 读回终态（多字段 PATCH 后档案现值由服务端权威）
    let row = match st.lt.store.get_user(&username).await {
        Ok(Some(r)) => r,
        _ => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "error": format!("user {username:?} 并发删除") })),
            )
                .into_response();
        }
    };
    (
        StatusCode::OK,
        Json(UserRoleDto {
            username,
            is_admin: row.is_admin,
            display_name: row.display_name,
            email: row.email,
        }),
    )
        .into_response()
}

/// GET /api/users/{u}/tokens（spec §3）：用户令牌列表——仅超管；
/// 404 用户不存在（前置 [`get_user`]，404 存在性口径沿 users 面先例）；
/// `[{id, label, created_at}]`（id 升序 = 签发序；无 token 明文——库里
/// 本就没有，[`TokenDto`] 无 hash 面）。
pub(super) async fn users_tokens_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    match st.lt.store.list_tokens(&username).await {
        Ok(rows) => {
            let dtos: Vec<TokenDto> = rows.iter().map(TokenDto::of).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/users/{u}/tokens/{id}（spec §3）：吊销一枚——仅超管；
/// **幂等 204**（对称 teams DELETE 先例：行不存在再删 = 无操作）；
/// username 定域（DAO `WHERE username AND id` 双键——不可跨用户吊销他人
/// 令牌）；审计 `user.token_revoked`（payload = username + id；**仅实际
/// 删行时落**——幂等再删不重复记事件，审计如实）。缺用户 404（存在性
/// 先于 id 语义——404 口径沿 users 面先例）。
pub(super) async fn users_token_revoke(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path((username, id)): Path<(String, i64)>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let revoked = match st.lt.store.revoke_token(&username, id).await {
        Ok(n) => n,
        Err(e) => return error_response(e),
    };
    if revoked > 0 {
        let actor = user_mgmt_actor(&auth, &headers);
        audit_user_event_payload(
            &st,
            USER_EVENT_TOKEN_REVOKED,
            &actor,
            serde_json::json!({ "username": username, "id": id }),
        )
        .await;
    }
    StatusCode::NO_CONTENT.into_response()
}

// ---- （spec §1/§2）per-user 导出/抹除端点 ----

/// `GET /api/users/{u}/export` 查询参数。
#[derive(Deserialize)]
pub(super) struct UserExportQuery {
    /// `jsonl`（缺省，机器可读全字段——Art.20 可携带权）/ `md`（人类可读，
    /// core `memory_md`/`transcript_md` 渲染）/ `zip`（OKF 树形压缩包——
    /// 树渲染单点在 `lingtai_store::export`）；非法值 → 400（serve Query
    /// 面惯例——explain/direction/status 同款；R-① 修复回合：原 422 裁定
    /// 改 400，query 面 400 与 purge body 面 422 各随其面）。
    #[serde(default)]
    format: Option<String>,
}

/// format 归一：缺省（键缺席）→ jsonl；白名单值 → 纯旗；**显式空串/纯
/// 空白/未知值 → None**（调用方出 400——Query 惯例「拼错立即可见」，
/// 不得静默折回缺省）。
fn export_format(raw: Option<&str>) -> Option<&'static str> {
    match raw {
        None => Some("jsonl"),
        Some(s) => match s.trim() {
            "jsonl" => Some("jsonl"),
            "md" => Some("md"),
            "zip" => Some("zip"),
            // 显式空串/纯空白/未知值一律 None（400）——trim 后空串与其余
            // 非白名单值同归（不静默折回缺省）
            _ => None,
        },
    }
}

/// 导出 404（用户不存在 / 普通用户探他人——两因同文案同码，防探测
/// 同款）：与 [`get_target_user`] 缺行 NotFound 的 `{"error": "user <u>"}` 逐字
/// 一致，不区分不泄漏。
fn user_export_not_found(username: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("user {username}") })),
    )
        .into_response()
}

/// Content-Disposition 的 filename 段防御：鉴权形态 `u` 经 users 白名单
/// 恒原样；无鉴权信任态的任意 `u` 只保留用户名字符集（其余折叠 `_`）——
/// 引号串不受注入/截断（头部构造不再有失败面）。
fn export_filename_safe(username: &str) -> String {
    username
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// memory 行 → jsonl JSON 对象（`kind` + [`Memory`] 全字段；`type_`/`title`
/// 等 wire 名沿模型 snake_case，`last_accessed_at` null 直出）。
fn memory_jsonl(m: &Memory) -> serde_json::Value {
    serde_json::json!({
        "kind": "memory",
        "id": m.id,
        "type": m.type_.as_str(),
        "scope": m.scope,
        "title": m.title,
        "body": m.body,
        "confidence": m.confidence,
        "status": m.status.as_str(),
        "tags": m.tags,
        "sources": m.sources,
        "expires_at": m.expires_at,
        "trigger_at": m.trigger_at,
        "fired_at": m.fired_at,
        "created_at": m.created_at,
        "occurred_at": m.occurred_at,
        "pinned": m.pinned,
        "modified_at": m.modified_at,
        "last_accessed_at": m.last_accessed_at,
    })
}

/// 多用户形态判定：export/purge 的 users 前置读（用户不存在
/// 404）仅在本判定为真时生效。判据两条（形态面，非权限面——权限门各自
/// 在前）：
///
/// - **LDAP 配置在场**：`st.ldap_verifier` 非空——与 login 管道同一判据口
///   （`crate::login` 的「未配置恒 404」读同槽；JIT 建号可随时产生身份行，
///   在场即多用户部署）；
/// - **DB users 表有行**：`list_users()` 非空——users 表是唯一多用户身份
///   供给路径（`[auth] tokens` 静态表已随夹具迁移退役，
///   [`crate::auth::AuthIdentities::db_backed`] 注释在案）。
///
/// 两者皆无 = 无鉴权 / 单 token 信任态（无身份库）：u 不过前置读，按
/// 谓词直取——export default 部署 = 全库、ghost u = 空 bundle 200；purge
/// 对称可达（空集幂等全 0）。读库失败 → Err(500)（判定面 fail-closed，
/// 不把存储故障静默折成信任态）。
async fn multi_user_form(st: &Arc<AppState>) -> Result<bool, Response> {
    if st.ldap_verifier.is_some() {
        return Ok(true);
    }
    match st.lt.store.list_users().await {
        Ok(rows) => Ok(!rows.is_empty()),
        Err(e) => Err(error_response(e)),
    }
}

/// users 前置读：多用户形态 + 非保留身份 → [`get_target_user`]
/// （缺行 404）；bootstrap 超管 "default" 是 users 表外的配置身份（
/// 注释在案）——在场性由配置自证，恒过前置读（多用户形态下超管导出/
/// 抹除自己名下数据不受「config 身份不入表」牵连）；信任态（无鉴权/
/// 单 token）整段跳过。
async fn user_row_precheck(
    st: &Arc<AppState>,
    username: &str,
    multi_user: bool,
) -> Result<(), Response> {
    if !multi_user || username == crate::auth::SUPER_USER {
        return Ok(());
    }
    match get_target_user(st, username).await {
        Ok(_) => Ok(()),
        Err(resp) => Err(resp),
    }
}

/// `GET /api/users/{u}/export?format=jsonl|md|zip`（spec §1）：
/// per-user 数据导出（GDPR Art.20）。内容 = [`StoreBackend::export_user_data`]
/// 投影（`personal:<u>` 全 status + `owner=u` transcripts，他人/共享零混入）。
///
/// - **jsonl**（缺省）：首行 meta（`kind=export.meta` + username/
///   generated_at/counts），随后每 memory/transcript 一行（全字段）；
///   `Content-Type: application/x-ndjson`；
/// - **md**：头部（用户名/时间/计数）+ 逐记忆 [`memory_md`] + 逐转录
///   [`transcript_md`]（`max_chars = 0` 不截断——导出是全量快照，与 UI
///   导出的 24k 截断口径不同，单点在案）；`text/markdown; charset=utf-8`
///   （UI 导出同款 charset 后缀）；
/// - **zip**：同 md 面投影与截断口径（`max_chars = 0`），按 OKF 树打包
///   （树渲染单点在 `lingtai_store::export`；顶层目录 = 文件名 stem
///   `lingtai-export-<safe>`，无时间戳）；`application/zip`；
/// - 三形态均 `Content-Disposition: attachment;
///   filename="lingtai-export-<u>.<ext>"`（`u` 经 [`export_filename_safe`]）。
///
/// **响应是原文**（不接 redact——本人导本人/超管有权限，脱敏破坏
/// 用途）。权限门：超管放行；普通用户（`scope_view` Some）强制 `u == 请求者`
/// ，否则 404 与无行同文案（防探测）；未认证 401（中间件面）；用户不
/// 存在 404（users 前置读**仅多用户形态**——users 表有行或 LDAP
/// 在场；无鉴权/单 token 信任态无身份库，u 按谓词直取：default 部署 =
/// 全库、ghost u = 空 bundle 200，spec §1）。
pub(super) async fn users_export(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
    Query(q): Query<UserExportQuery>,
) -> Response {
    // format 校验先于 guard 构造：非法参数对任何身份都是调用方错误（省
    // 一次 ACL 快照）；未认证 401 由鉴权中间件先行——先于本 handler 全部
    // 逻辑，故本序只对已认证请求有意义。400 指路（Query 面惯例）
    let fmt = match export_format(q.format.as_deref()) {
        Some(f) => f,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `format` accepts `jsonl`, `md`, or `zip`; got {:?}",
                        q.format.as_deref().unwrap_or_default()
                    )
                })),
            )
                .into_response();
        }
    };
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 普通用户（scope_view Some）：强制 u == 请求者——他人 404 与无行同
    // 文案（owner 硬门同款语义）；超管 scope_view None 旁路
    if let Some(view) = guard.scope_view()
        && username != view.user
    {
        return user_export_not_found(&username);
    }
    // users 前置读：仅多用户形态 + 非 SUPER_USER——信任态
    // （无鉴权/单 token）无身份库，u 按谓词直取（default = 全库、
    // ghost = 空 bundle 200）
    let multi = match multi_user_form(&st).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if let Err(resp) = user_row_precheck(&st, &username, multi).await {
        return resp;
    }
    let bundle = match st.lt.store.export_user_data(&username).await {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };
    let generated_at = chrono::Utc::now().to_rfc3339();
    let safe = export_filename_safe(&username);
    let (content_type, filename_ext, body) = match fmt {
        "md" => {
            let mut md = format!(
                "# lingtai user export\n\n\
                 - user: {username}\n\
                 - generated: {generated_at}\n\
                 - memories: {} rows（全 status）\n\
                 - transcripts: {} rows\n\n\
                 ## memories\n\n",
                bundle.memories.len(),
                bundle.transcripts.len()
            );
            for m in &bundle.memories {
                // 标题行防换行破坏结构（text/markdown 无 XSS 面——UI 导出
                // 同款处理）
                let title = lingtai_store::export::label(m).replace(['\n', '\r'], " ");
                md.push_str(&format!(
                    "### {} · {}\n\n{}\n\n---\n\n",
                    m.id,
                    title,
                    lingtai_store::export::memory_md(m)
                ));
            }
            md.push_str("## transcripts\n\n");
            for t in &bundle.transcripts {
                md.push_str(&format!(
                    "### {} · owner={}\n\n{}\n\n---\n\n",
                    t.id,
                    t.owner,
                    lingtai_store::export::transcript_md(t, 0)
                ));
            }
            (
                "text/markdown; charset=utf-8",
                "md",
                axum::body::Body::from(md),
            )
        }
        "zip" => {
            let mut entries = lingtai_store::export::memory_tree_entries(&bundle.memories);
            entries.extend(lingtai_store::export::transcript_entries(
                &bundle.transcripts,
                0,
            ));
            let root = format!("lingtai-export-{safe}");
            let bytes = match lingtai_store::export::zip_tree(&entries, &root) {
                Ok(b) => b,
                Err(e) => {
                    tracing::error!(error = %e, "zip user export assembly failed");
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": "zip assembly failed" })),
                    )
                        .into_response();
                }
            };
            ("application/zip", "zip", axum::body::Body::from(bytes))
        }
        _ => {
            let mut jsonl = String::new();
            let meta = serde_json::json!({
                "kind": "export.meta",
                "username": username,
                "generated_at": generated_at,
                "counts": {
                    "memories": bundle.memories.len(),
                    "transcripts": bundle.transcripts.len(),
                },
            });
            jsonl.push_str(&meta.to_string());
            jsonl.push('\n');
            for m in &bundle.memories {
                jsonl.push_str(&memory_jsonl(m).to_string());
                jsonl.push('\n');
            }
            for t in &bundle.transcripts {
                jsonl.push_str(
                    &serde_json::json!({
                        "kind": "transcript",
                        "id": t.id,
                        "at": t.at,
                        "owner": t.owner,
                        "machine": t.machine,
                        "project": t.project,
                        "session_id": t.session_id,
                        "agent": t.agent,
                        "content": t.content,
                    })
                    .to_string(),
                );
                jsonl.push('\n');
            }
            (
                "application/x-ndjson",
                "jsonl",
                axum::body::Body::from(jsonl),
            )
        }
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"lingtai-export-{safe}.{filename_ext}\""),
        )
        .body(body)
        .unwrap()
}

/// purge body 的 scope 值域解析结果（REST 值 → core 枚举）。
///
/// 解析规则（spec §2）：**空 body / `{}` / 缺 `scope` 键 → 缺省 memories**；
/// `"memories"` / `"full"` → 对应档；**键在场但值非串（null/数字/数组）→
/// Err**（Important-1 修复：`as_str()` 不得折叠 None 静默落缺省——破坏性
/// 端点的 body 语义不可静默重释）；**整 body 非对象（数组/数字/字符串/
/// `null`）→ Err**（T4 复审 Minor：同一裁定面——scope 键只在对象 body 上
/// 有语义，非对象 body 折叠缺省同样是无声重释）；其余串 → Err(值域指路)。
/// 调用方组 422 `{"error"}`。走 `Bytes` + 授权门后显式解析（handoff 动作
/// 端点先例——Json 提取器会在权限门前拒收，越权者凭 body 形态差异拿到
/// 独立响应面）。
fn parse_purge_scope(body: &[u8]) -> Result<PurgeScope, String> {
    if body.is_empty() {
        return Ok(PurgeScope::Memories);
    }
    let v: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return Err(format!("请求体 JSON 解析失败：{e}")),
    };
    // 非对象 body 显式拒收（v.is_object() 否则 Err）——与「键在场值非串
    // 拒收」同一语义面：破坏性端点的 body 不可静默重释为缺省档
    if !v.is_object() {
        return Err(format!("请求体须为 JSON 对象（{{\"scope\": …}}），got {v}"));
    }
    let raw = match v.get("scope") {
        // 缺键 = 缺省 memories（调用方省略，非错误）
        None => return Ok(PurgeScope::Memories),
        // 键在场必须是串——非串形态显式拒收
        Some(s) => match s.as_str() {
            Some(s) => s,
            None => return Err(format!("scope 须为字符串（memories | full），got {s}")),
        },
    };
    match raw {
        "memories" => Ok(PurgeScope::Memories),
        "full" => Ok(PurgeScope::Full),
        other => Err(format!("scope {other:?} 非法（memories | full）")),
    }
}

/// `PurgeCounts` → 响应 JSON（十一键 snake_case，与 tombstone payload 的
/// counts 同源数值——操作者即时可见；entity_aliases 后增）。
fn purge_counts_json(c: &PurgeCounts) -> serde_json::Value {
    serde_json::json!({
        "memories": c.memories,
        "versions": c.versions,
        "vectors": c.vectors,
        "edges": c.edges,
        "entities": c.entities,
        "entity_relations": c.entity_relations,
        "entity_aliases": c.entity_aliases,
        "transcripts": c.transcripts,
        "handoffs": c.handoffs,
        "events_anonymized": c.events_anonymized,
        "surviving_versions_anonymized": c.surviving_versions_anonymized,
    })
}

/// `POST /api/users/{u}/purge` body `{"scope":"memories"|"full"}`（
/// spec §2）：per-user 分层抹除（GDPR 删除权）。**仅超管**
/// （[`crate::auth::user_management_denied`] 族——不可逆高危 + 离职场景
/// 本人常失联，无自毁路径；无鉴权放行=trusted）；404 用户不存在（users
/// 前置读**仅多用户形态**——判定同 export：users 表有行或 LDAP
/// 在场；信任态对任意 u 对称可达，空集幂等全 0）；body 解析见
/// [`parse_purge_scope`]（缺省 memories、非串/非法 422）；编排见
/// [`crate::purge`]（core purge 单事务 → tantivy 索引清理）；响应 200 +
/// counts 十一键。tombstone（`user.purged`）由 core 事务末承担（actor =
/// operator = `human:<请求者名>`，身份解析同审计惯例），serve 层不重复落。
/// **幂等**：重跑对空集操作 = 全计数 0、tombstone 再落。
pub(super) async fn users_purge(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // users 前置读：仅多用户形态 + 非 SUPER_USER（同 export）
    let multi = match multi_user_form(&st).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if let Err(resp) = user_row_precheck(&st, &username, multi).await {
        return resp;
    }
    // 授权门 + 存在性全过才解析 body（越权者拿 403/404，body 形态差异无
    // 独立响应面——handoff 动作端点同款门序）
    let scope = match parse_purge_scope(&body) {
        Ok(s) => s,
        Err(msg) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    let operator = user_mgmt_actor(&auth, &headers);
    match crate::purge::purge_and_reindex(&st, &username, scope, &operator).await {
        Ok(counts) => (StatusCode::OK, Json(purge_counts_json(&counts))).into_response(),
        Err(e) => error_response(e),
    }
}
