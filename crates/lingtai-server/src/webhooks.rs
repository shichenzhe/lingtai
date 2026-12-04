//! M64 webhook 订阅管理面（spec 2026-11-27 §3）：REST 动态管理（用户
//! 裁定 R-M64-2——订阅进表动态增删即刻生效，配置文件只承载调度参数）。
//! 四路由：POST/GET `/api/webhooks` + PATCH/DELETE `/api/webhooks/{id}`；
//! M72 增第五路由 POST `/api/webhooks/{id}/replay`（游标回拨补历史）；
//! 门沿 users 族（`user_management_denied`——多用户形态超管门，单
//! token/无鉴权自然放行）。secret 是**须送达接收方**的 HMAC 共享密钥
//! （R-M64-4：明文行存哈希即无法投递），创建响应唯一一次可见、列表
//! 脱敏尾 4 位（token_hash「hash 不出门」同精神，脱敏边界在管理面）；
//! audit 事件 payload 永不含 secret。

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use lingtai_store::backend::WebhookRecord;
use serde::Deserialize;

use crate::AppState;
use crate::api::{audit_user_event_payload, error_response};
use crate::auth::AuthContext;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/webhooks", get(list).post(create))
        .route("/api/webhooks/{id}", patch(update).delete(delete))
        .route("/api/webhooks/{id}/replay", post(replay))
}

/// 列表/更新响应（secret 脱敏——只回尾 4 位，与 token_hash 不出门同
/// 精神：管理面可见性以「辨认既有订阅」为限，不外泄可签名全量）。
#[derive(serde::Serialize)]
struct WebhookDto {
    id: String,
    url: String,
    kinds: Vec<String>,
    enabled: bool,
    last_delivered_id: String,
    created_at: String,
    secret_tail: String,
}

impl WebhookDto {
    fn of(w: &WebhookRecord) -> Self {
        let tail_len = w.secret.chars().count().min(4);
        let secret_tail: String = w
            .secret
            .chars()
            .skip(w.secret.chars().count() - tail_len)
            .collect();
        Self {
            id: w.id.clone(),
            url: w.url.clone(),
            kinds: w.kinds.clone(),
            enabled: w.enabled,
            last_delivered_id: w.last_delivered_id.clone(),
            created_at: w.created_at.clone(),
            secret_tail,
        }
    }
}

/// 创建响应（+secret 全量——**唯一一次可见**，R-M64-4 沿 UserTokenDto
/// 先例：管理面再次读取只剩尾 4 位）。
#[derive(serde::Serialize)]
struct WebhookCreatedDto {
    #[serde(flatten)]
    base: WebhookDto,
    secret: String,
}

#[derive(Deserialize, Default)]
struct CreateWebhookRequest {
    url: String,
    #[serde(default)]
    kinds: Vec<String>,
    /// 缺省 = 服务端生成 32 字节 CSPRNG hex；显式给则 ≥16 字符（弱密钥
    /// 拒收——HMAC 安全下限）。
    secret: Option<String>,
}

#[derive(Deserialize, Default)]
struct UpdateWebhookRequest {
    url: Option<String>,
    kinds: Option<Vec<String>>,
    enabled: Option<bool>,
}

/// 回放请求（M72，R-M72-1）：`after` = events 表既有 ULID——回拨到该
/// 事件**之后**重投；缺省/空 = 回拨到最早（全量回放）。
#[derive(Deserialize, Default)]
struct ReplayRequest {
    #[serde(default)]
    after: Option<String>,
}

/// url 校验：http/https scheme + 非空 host（拒绝 file:/ftp: 等——投递
/// 面只认 HTTP(S) 端点）。
fn validate_url(url: &str) -> Result<String, String> {
    let url = url.trim().to_string();
    if url.is_empty() {
        return Err("url 不能为空".to_string());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!("url {url:?} 非法：须以 http:// 或 https:// 开头"));
    }
    if url.chars().count() > 2048 {
        return Err("url 超长（>2048 字符）".to_string());
    }
    Ok(url)
}

/// kinds 校验：每条 trim 非空、至多 128 字符（`prefix.*` 通配条目同限）。
fn validate_kinds(kinds: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(kinds.len());
    for k in kinds {
        let k = k.trim();
        if k.is_empty() {
            return Err("kinds 含空条目（每条须为事件 kind 或 prefix.* 通配）".to_string());
        }
        if k.chars().count() > 128 {
            let head: String = k.chars().take(32).collect();
            return Err(format!("kinds 条目超长（>128 字符）: {head:?}…"));
        }
        out.push(k.to_string());
    }
    Ok(out)
}

/// 审计旁路（payload 不含 secret——事件会经 webhook 外发，泄漏面倍增；
/// 失败仅 warn 不阻断，users 族同口径）。
async fn audit(st: &Arc<AppState>, kind: &str, actor: &str, payload: serde_json::Value) {
    audit_user_event_payload(st, kind, actor, payload).await;
}

/// GET /api/webhooks：全量订阅（id 升序，含 disabled——管理面全量可见，
/// 调度器自行过滤 enabled）。
async fn list(State(st): State<Arc<AppState>>, auth: Option<Extension<AuthContext>>) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_webhooks().await {
        Ok(rows) => {
            let dtos: Vec<WebhookDto> = rows.iter().map(WebhookDto::of).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// POST /api/webhooks `{url, kinds?, secret?}`：建订阅（游标初值 = 当时
/// 最大 event id——从创建时刻起不回放历史）；secret 缺省服务端生成；
/// 201 + 全字段（secret 唯一一次可见）；audit `webhook.created`。
async fn create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<CreateWebhookRequest>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let url = match validate_url(&req.url) {
        Ok(u) => u,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    let kinds = match validate_kinds(&req.kinds) {
        Ok(k) => k,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    let secret = match &req.secret {
        Some(s) if s.chars().count() < 16 => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "secret 显式提供时至少 16 字符（HMAC 安全下限）；省略则服务端生成"
                })),
            )
                .into_response();
        }
        Some(s) => s.clone(),
        None => crate::auth::generate_user_token(),
    };
    let w = match st.lt.store.create_webhook(&url, &secret, &kinds).await {
        Ok(w) => w,
        Err(e) => return error_response(e),
    };
    let actor = crate::api::user_mgmt_actor(&auth, &headers);
    audit(
        &st,
        "webhook.created",
        &actor,
        serde_json::json!({ "id": w.id, "url": w.url, "kinds": w.kinds }),
    )
    .await;
    (
        StatusCode::CREATED,
        Json(WebhookCreatedDto {
            base: WebhookDto::of(&w),
            secret: w.secret,
        }),
    )
        .into_response()
}

/// PATCH /api/webhooks/{id} `{url?, kinds?, enabled?}`：部分更新（None
/// 不动）；404 行不存在；audit `webhook.updated`（payload 只含变更面）。
async fn update(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<UpdateWebhookRequest>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let url = match req.url.as_deref().map(validate_url) {
        Some(Ok(u)) => Some(u),
        Some(Err(msg)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
        None => None,
    };
    let kinds = match req.kinds.as_deref().map(validate_kinds) {
        Some(Ok(k)) => Some(k),
        Some(Err(msg)) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
        None => None,
    };
    let updated = match st
        .lt
        .store
        .update_webhook(&id, url.as_deref(), kinds.as_deref(), req.enabled)
        .await
    {
        Ok(Some(w)) => w,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("webhook {id:?} 不存在") })),
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    };
    let actor = crate::api::user_mgmt_actor(&auth, &headers);
    audit(
        &st,
        "webhook.updated",
        &actor,
        serde_json::json!({
            "id": updated.id,
            "url": updated.url,
            "kinds": updated.kinds,
            "enabled": updated.enabled,
        }),
    )
    .await;
    (StatusCode::OK, Json(WebhookDto::of(&updated))).into_response()
}

/// DELETE /api/webhooks/{id}：删订阅（游标与 attempts kv 残留无害——键含
/// sub id，订阅已删即永不触达）；404 行不存在；audit `webhook.deleted`。
async fn delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404 与 audit payload（删除以返回值为准）
    let existing = match st.lt.store.list_webhooks().await {
        Ok(rows) => rows.into_iter().find(|w| w.id == id),
        Err(e) => return error_response(e),
    };
    let Some(existing) = existing else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("webhook {id:?} 不存在") })),
        )
            .into_response();
    };
    match st.lt.store.delete_webhook(&id).await {
        Ok(true) => {}
        Ok(false) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("webhook {id:?} 不存在") })),
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    }
    let actor = crate::api::user_mgmt_actor(&auth, &headers);
    audit(
        &st,
        "webhook.deleted",
        &actor,
        serde_json::json!({ "id": existing.id, "url": existing.url }),
    )
    .await;
    StatusCode::NO_CONTENT.into_response()
}

/// POST /api/webhooks/{id}/replay `{after?}`（M72，spec §2）：游标回拨补
/// 历史——新订阅游标锚定建订阅时刻、故障窗口漏投，均经本端点回拨让既有
/// 调度器下个 tick 起补投（R-M72-1 游标回拨：`set_webhook_cursor` 一调用，
/// 零新投递逻辑；缺省回拨到最早 = 全量回放）。门/404 沿既有四路由；禁用
/// 订阅 409（R-M72-2——禁用态回放与死信裁定矛盾，错误体言明先 PATCH
/// enabled=true）；`after` 存在性择最小探测：backend 无单事件 get 方法，
/// [`StoreBackend::list_events_since`] `(after, 1)` 非空即判「after 在场
/// 或其后有事件」（语义 = 非法 after 400；合法但即最新的事件同样 400
/// ——其后无事件可补，回放本无事可做）。重投即 at-least-once 重复
/// （R-M72-3——接收方按 `X-Lingtai-Delivery`/`X-Lingtai-Event` 信封头
/// 去重，退避/死信语义全继承 M69）。audit `webhook.replayed`
/// （payload: webhook_id/url/after——沿 M64 审计族，永不含 secret）。
async fn replay(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ReplayRequest>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404/409 与 audit payload（回拨以 set_webhook_cursor
    // 为准；并发删除下 set 对缺失行静默 no-op——delete 前置读同形态）
    let existing = match st.lt.store.list_webhooks().await {
        Ok(rows) => rows.into_iter().find(|w| w.id == id),
        Err(e) => return error_response(e),
    };
    let Some(existing) = existing else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("webhook {id:?} 不存在") })),
        )
            .into_response();
    };
    if !existing.enabled {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!(
                    "webhook {id:?} 已禁用——回放前先 PATCH enabled=true 重启用"
                )
            })),
        )
            .into_response();
    }
    let after = req.after.unwrap_or_default().trim().to_string();
    if !after.is_empty() {
        let probe = match st.lt.store.list_events_since(&after, 1).await {
            Ok(v) => v,
            Err(e) => return error_response(e),
        };
        if probe.is_empty() {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "after {after:?} 不存在（events 查无该 ULID，或其后已无事件）"
                    )
                })),
            )
                .into_response();
        }
    }
    if let Err(e) = st.lt.store.set_webhook_cursor(&id, &after).await {
        return error_response(e);
    }
    let actor = crate::api::user_mgmt_actor(&auth, &headers);
    audit(
        &st,
        "webhook.replayed",
        &actor,
        serde_json::json!({
            "webhook_id": existing.id,
            "url": existing.url,
            "after": after,
        }),
    )
    .await;
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "replayed_from": after,
            "note": "调度器下个 tick 起补投",
        })),
    )
        .into_response()
}
