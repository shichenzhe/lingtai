//! `/api/me` 自助面：本人 token 元数据只读 + 档案自编辑——身份取
//! [`AuthContext`]（auth_mw 注入），**路径零参数**（无越权面，「本人」
//! 语义由认证态单点解析）；超管也走同面（管理面 `PATCH /api/users/{u}`
//! 保留不动，actor 字段天然区分操作方）。
//!
//! 401 只表示「无身份」（鉴权关闭 / 中间件缺位形态——「me」无定义，与
//! stats 的「已认证全局门」不同，本面无身份即无语义）。有身份但无 users
//! 行（bootstrap 超管是 users 表外的配置身份）读答 200 + `has_profile:
//! false`、写答 404——自省面对有效凭据恒成功（docs/api.md §1 自助面）。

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

/// 有身份但无档案行（配置身份不入 users 表）→ 404：凭据有效，只是没有
/// 可编辑的档案——不答 401，免得有效凭据被记成认证失败。
fn me_no_profile() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({
            "error": "当前身份没有个人档案（来自配置而非用户表），无法编辑",
        })),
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

/// GET /api/me/teams：本人所属团队 `{teams: [{team, role}]}`——花名册
/// 全量过滤本人（team 升序，花名册契约序；`(team, user)` 主键无重复）；
/// 零团队空数组（前端做团队下拉的数据源，`me_peers` 不含团队 code 的
/// 补位端点）。角色面：成员关系对成员本就可见（团队页即成员清单）。
pub(super) async fn me_teams(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let Some(Extension(ctx)) = auth else {
        return me_unauthorized();
    };
    match st.lt.store.list_team_members().await {
        Ok(rows) => {
            let teams: Vec<serde_json::Value> = rows
                .into_iter()
                .filter(|r| r.user == ctx.user)
                .map(|r| serde_json::json!({ "team": r.team, "role": r.role.as_str() }))
                .collect();
            (StatusCode::OK, Json(serde_json::json!({ "teams": teams }))).into_response()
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

/// GET /api/me/peers：本人的同事姓名表——本人 + 所在团队的全部成员
/// （`{peers: [{username, display_name}]}`，display_name 未登记为 null，
/// 界面回落用户名）。团队成员关系对成员本就可见（团队页即成员清单），
/// 不开全量用户目录：他队成员与陌生用户不出面。
pub(super) async fn me_peers(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let Some(Extension(ctx)) = auth else {
        return me_unauthorized();
    };
    let me = ctx.user.as_str();
    let members = match st.lt.store.list_team_members().await {
        Ok(m) => m,
        Err(e) => return error_response(e),
    };
    let my_teams: std::collections::HashSet<&str> = members
        .iter()
        .filter(|m| m.user == me)
        .map(|m| m.team.as_str())
        .collect();
    // BTreeSet：按用户名排序（响应确定性）
    let mut usernames: std::collections::BTreeSet<&str> = members
        .iter()
        .filter(|m| my_teams.contains(m.team.as_str()))
        .map(|m| m.user.as_str())
        .collect();
    usernames.insert(me);
    let users = match st.lt.store.list_users().await {
        Ok(u) => u,
        Err(e) => return error_response(e),
    };
    let peers: Vec<_> = usernames
        .into_iter()
        .map(|u| {
            let display_name = users
                .iter()
                .find(|r| r.username == u)
                .and_then(|r| r.display_name.clone());
            serde_json::json!({ "username": u, "display_name": display_name })
        })
        .collect();
    (StatusCode::OK, Json(serde_json::json!({ "peers": peers }))).into_response()
}

/// GET /api/me/profile：本人档案现值（表单初值数据源；is_super 取认证态
/// 而非档案行）。有效凭据恒 200——无 users 行的身份答 `has_profile: false`
/// 且档案列全 null（键集与有行形态一致，消费方按这一个键分流）。
pub(super) async fn me_profile_get(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let Some(Extension(ctx)) = auth else {
        return me_unauthorized();
    };
    let row = match st.lt.store.get_user(&ctx.user).await {
        Ok(row) => row,
        Err(e) => return error_response(e),
    };
    let (display_name, email, created_at, disabled_at) =
        row.as_ref().map_or((None, None, None, None), |r| {
            (
                r.display_name.clone(),
                r.email.clone(),
                Some(r.created_at.clone()),
                r.disabled_at.clone(),
            )
        });
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "username": row.as_ref().map_or(ctx.user.as_str(), |r| r.username.as_str()),
            "display_name": display_name,
            "email": email,
            "created_at": created_at,
            "disabled_at": disabled_at,
            "is_super": ctx.is_super,
            "has_profile": row.is_some(),
        })),
    )
        .into_response()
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
    match st
        .lt
        .store
        .update_user_profile(&user, req.display_name.as_deref(), req.email.as_deref())
        .await
    {
        Ok(true) => {}
        // 无档案行：零写入，也不落审计（记一条没发生的修改是假账）
        Ok(false) => return me_no_profile(),
        Err(e) => return error_response(e),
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
