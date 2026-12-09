//! `/api/me` 自助面（M101 C3）：本人 token 元数据只读 + 档案自编辑——
//! 身份取 [`AuthContext`]（auth_mw 注入），**路径零参数**（无越权面，
//! 「本人」语义由认证态单点解析）；超管也走同面（管理面
//! `PATCH /api/users/{u}` 保留不动，actor 字段天然区分操作方）。
//!
//! 鉴权关闭部署（auth_mw 不挂载）无身份可解析 → 恒 401（「me」无定义，
//! 与 stats 的「已认证全局门」不同——本面是身份绑定面，无身份即无语义）。

use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::error_response;
use super::users::TokenDto;

/// 无身份 401（鉴权关闭 / 中间件缺位形态；有 auth_mw 时中间件已先行
/// 拒绝，此处是防御位）。
fn me_unauthorized() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "unauthorized" })),
    )
        .into_response()
}

/// GET /api/me/tokens：本人 token 元数据 `[{id, label, created_at}]`
/// （无 token 值/hash——凭证等价物不出面，[`TokenDto`] 编译期锁死
/// 泄漏面；超管列表契约 [`super::users::users_tokens_list`] 同源复用）。
pub(super) async fn me_tokens(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let Some(Extension(ctx)) = auth else {
        return me_unauthorized();
    };
    match st.lt.store.list_tokens(&ctx.user).await {
        Ok(rows) => {
            let dtos: Vec<TokenDto> = rows.iter().map(TokenDto::of).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// PATCH /api/me/profile 入参：`{display_name?, email?}`——None 不改 /
/// Some 覆盖（PATCH 逐字段语义同超管面单点 [`lingtai_store::backend::
/// StoreBackend::update_user_profile`]；LDAP 用户允许编辑本地列——
/// 密码面维持上游教义）。
#[derive(Deserialize)]
pub(crate) struct MeProfilePatch {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

/// GET /api/me/profile：本人档案现值（表单初值数据源——PATCH 终态
/// 只在提交后可见，刷新即丢；读自己 = 自助面自然组成；is_super 取
/// 认证态而非档案行）。
pub(super) async fn me_profile_get(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let Some(Extension(ctx)) = auth else {
        return me_unauthorized();
    };
    match st.lt.store.get_user(&ctx.user).await {
        Ok(Some(row)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "username": row.username,
                "display_name": row.display_name,
                "email": row.email,
                "created_at": row.created_at,
                "disabled_at": row.disabled_at,
                "is_super": ctx.is_super,
            })),
        )
            .into_response(),
        Ok(None) => me_unauthorized(),
        Err(e) => error_response(e),
    }
}

/// PATCH /api/me/profile：本人档案编辑——200 + 档案终态回读（服务端
/// 权威）；审计 `user.profile_updated`（payload 镜像请求；actor =
/// `human:<本人>`——与超管面同 kind 事件经 actor 字段区分操作方）。
pub(super) async fn me_profile_patch(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<MeProfilePatch>,
) -> Response {
    let Some(Extension(ctx)) = auth else {
        return me_unauthorized();
    };
    let user = ctx.user.clone();
    if let Err(e) = st
        .lt
        .store
        .update_user_profile(&user, req.display_name.as_deref(), req.email.as_deref())
        .await
    {
        return error_response(e);
    }
    super::audit_user_event_payload(
        &st,
        super::users::USER_EVENT_PROFILE_UPDATED,
        &format!("human:{user}"),
        serde_json::json!({
            "username": user,
            "display_name": req.display_name,
            "email": req.email,
        }),
    )
    .await;
    // 读回终态（档案现值由服务端权威——超管面同口径）
    match st.lt.store.get_user(&user).await {
        Ok(Some(row)) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "username": row.username,
                "display_name": row.display_name,
                "email": row.email,
            })),
        )
            .into_response(),
        _ => me_unauthorized(),
    }
}
