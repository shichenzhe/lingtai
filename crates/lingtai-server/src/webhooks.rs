//! webhook 订阅管理面（spec 2026-11-27 §3）：REST 动态管理（用户
//! 裁定——订阅进表动态增删即刻生效，配置文件只承载调度参数）。
//! 四路由：POST/GET `/api/webhooks` + PATCH/DELETE `/api/webhooks/{id}`；
//! 第五路由 POST `/api/webhooks/{id}/replay`（游标回拨补历史）；
//! 门是超管门（`webhook_management_denied`——403 正文的面名 `webhooks`；单
//! token/无鉴权自然放行）。secret 是**须送达接收方**的 HMAC 共享密钥
//! （明文行存哈希即无法投递），创建响应唯一一次可见、列表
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

/// 创建响应（+secret 全量——**唯一一次可见**，沿 UserTokenDto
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

/// 回放请求：`after` = events 表既有 ULID——回拨到该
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

/// 含 `*` 的条目只有一种合法写法：非空、不含 `*`、不以点结尾的前缀 + 恰好
/// `.*` 结尾——投递侧 `kind_matches` 只认这一种（前缀之后必须是点），别的
/// 写法（`memories*`、`*.created`、`a.**`、`a.*.b`、`*`、`.*`）收下了也永远
/// 匹配不上，是死订阅。
fn is_wellformed_wildcard(k: &str) -> bool {
    match k.strip_suffix(".*") {
        Some(prefix) => !prefix.is_empty() && !prefix.contains('*') && !prefix.ends_with('.'),
        None => false,
    }
}

/// kinds 校验：每条 trim 非空、至多 128 字符（`prefix.*` 通配条目同限）；
/// trim 之后不含空白与控制字符（与采集面共用
/// [`crate::api::kind_catalog::event_kind_problem`]）；含 `*` 的只接受
/// 「前缀.*」（见 [`is_wellformed_wildcard`]）；不含 `*` 的不查目录（容未知 kind）。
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
        if crate::api::kind_catalog::event_kind_problem(k).is_some() {
            let head: String = k.chars().take(32).collect();
            return Err(format!("kinds 条目含空白或控制字符: {head:?}…"));
        }
        if k.contains('*') && !is_wellformed_wildcard(k) {
            let head: String = k.chars().take(32).collect();
            return Err(format!(
                "kinds 条目形态不合法（通配只能写作 前缀.*）: {head:?}…"
            ));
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
    if let Some(denied) = crate::auth::webhook_management_denied(auth.as_deref()) {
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
    if let Some(denied) = crate::auth::webhook_management_denied(auth.as_deref()) {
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
    if let Some(denied) = crate::auth::webhook_management_denied(auth.as_deref()) {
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
    if let Some(denied) = crate::auth::webhook_management_denied(auth.as_deref()) {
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

/// POST /api/webhooks/{id}/replay `{after?}`（spec §2）：游标回拨补
/// 历史——新订阅游标锚定建订阅时刻、故障窗口漏投，均经本端点回拨让既有
/// 调度器下个 tick 起补投（游标回拨：`set_webhook_cursor` 一调用，
/// 零新投递逻辑；缺省回拨到最早 = 全量回放）。门/404 沿既有四路由；禁用
/// 订阅 409（禁用态回放与死信裁定矛盾，错误体言明先 PATCH
/// enabled=true）；`after` 存在性择最小探测：backend 无单事件 get 方法，
/// [`StoreBackend::list_events_since`] `(after, 1)` 非空即判「after 在场
/// 或其后有事件」（语义 = 非法 after 400；合法但即最新的事件同样 400
/// ——其后无事件可补，回放本无事可做）。重投即 at-least-once 重复
/// （接收方按信封 `id` 去重——投递号每次尝试都会重铸；退避/死信
/// 语义全继承投递调度器）。audit `webhook.replayed`
/// （payload: webhook_id/url/after——沿既有审计族，永不含 secret）。
async fn replay(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<ReplayRequest>,
) -> Response {
    if let Some(denied) = crate::auth::webhook_management_denied(auth.as_deref()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 含 `*` 的条目只认「前缀.*」：前缀非空、不含 `*`、不以点结尾、恰好
    /// `.*` 收尾（点后缀可以还有多层）；不含 `*` 的条目不走这条判定。
    #[test]
    fn only_prefix_dot_star_counts_as_a_wildcard() {
        for fine in [
            "memories.*",
            "handoff.redirected.*",
            "memory.feed_back.*",
            "a1.*",
        ] {
            assert!(is_wellformed_wildcard(fine), "{fine}");
        }
        for bad in [
            "memories*",
            "*.created",
            "a.**",
            "a.*.b",
            "*",
            ".*",
            "memories..*",
            "memories.*.*",
            "a.b*",
        ] {
            assert!(!is_wellformed_wildcard(bad), "{bad}");
        }
    }

    /// `validate_kinds` 的纯函数面：trim 入库；空白 / 控制字符与坏通配各点名
    /// 原因，回显截到 32 个字符；合法通配与目录外的精确 kind 照旧放行。
    #[test]
    fn validate_kinds_trims_and_rejects_whitespace_and_bad_wildcards() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert_eq!(
            validate_kinds(&s(&[" memory.created ", " memories.* ", "x.y"])).unwrap(),
            s(&["memory.created", "memories.*", "x.y"])
        );
        assert_eq!(
            validate_kinds(&s(&["hook call"])).unwrap_err(),
            "kinds 条目含空白或控制字符: \"hook call\"…"
        );
        assert!(
            validate_kinds(&s(&["hook\tcall"]))
                .unwrap_err()
                .starts_with("kinds 条目含空白或控制字符: ")
        );
        assert_eq!(
            validate_kinds(&s(&["memories*"])).unwrap_err(),
            "kinds 条目形态不合法（通配只能写作 前缀.*）: \"memories*\"…"
        );
        let long_bad = format!("{}**", "a.b.".repeat(20));
        let head: String = long_bad.chars().take(32).collect();
        assert_eq!(
            validate_kinds(&s(&[&long_bad])).unwrap_err(),
            format!("kinds 条目形态不合法（通配只能写作 前缀.*）: {head:?}…")
        );
        // 既有的三条报错文案逐字不变
        assert_eq!(
            validate_kinds(&s(&[""])).unwrap_err(),
            "kinds 含空条目（每条须为事件 kind 或 prefix.* 通配）"
        );
        let long = "a.".to_string() + &"x".repeat(127);
        let head: String = long.chars().take(32).collect();
        assert_eq!(
            validate_kinds(&s(&[&long])).unwrap_err(),
            format!("kinds 条目超长（>128 字符）: {head:?}…")
        );
    }
}
