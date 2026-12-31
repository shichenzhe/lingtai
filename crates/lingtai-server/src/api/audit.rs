//! 审计浏览端点（R8-C/M115）：`GET /api/audit`——超管门全量 payload
//! 的治理呈现面（Langfuse audit log 同态）。深语义见 docs/api.md §1.8。

use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_store::query_ir::EventQuery;
use lingtai_types::model::CoreError;
use lingtai_types::query::TimeRange;
use serde::Deserialize;
use serde_json::json;

use super::error_response;
use super::kind_catalog::{DOMAINS, KIND_CATALOG};
use crate::auth::audit_management_denied;
use crate::{AppState, auth::AuthContext};

/// 审计浏览 kind 白名单单点（R8-C/M115）：serve 组合根聚合跨域事件
/// 常量（组合根唯一性合法）；新增事件 kind 落库面须同步此表（非法
/// kind 400 走白名单铁则）。能引常量则引；模块私有常量处字面量直书
/// （域注释标注来源），升级可见性时可替换。
pub(super) const AUDIT_KINDS: [&str; 71] = [
    // memories 域（lingtai-memory::events 常量单源）
    lingtai_memory::events::EVENT_MEMORIES_ADDED,
    lingtai_memory::events::EVENT_MEMORIES_APPROVED,
    lingtai_memory::events::EVENT_MEMORIES_INVALIDATED,
    lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
    lingtai_memory::events::EVENT_MEMORIES_RESTORED,
    // 转移面越权留痕（#62/#85）
    lingtai_memory::events::EVENT_MEMORIES_STATUS_DENIED,
    // memory 提案/曝光/到期域（due/ack 经 events 模块 pub use）
    lingtai_memory::events::EVENT_MEMORY_EDIT_PROPOSED,
    lingtai_memory::events::EVENT_MEMORY_EDIT_APPLIED,
    lingtai_memory::events::EVENT_MEMORY_DEPRECATE_PROPOSED,
    lingtai_memory::events::EVENT_MEMORY_DEPRECATE_APPLIED,
    // 种类已退役：白名单项保留，旧事件仍可按种类筛选
    lingtai_memory::events::EVENT_MEMORY_FEEDBACK,
    // 种类已退役：白名单项保留，旧事件仍可按种类筛选
    lingtai_memory::events::EVENT_MEMORY_EXPOSED,
    lingtai_memory::events::EVENT_MEMORY_DUE,
    lingtai_memory::events::EVENT_MEMORY_ACK,
    // conflicts 域（lingtai-memory::events）
    lingtai_memory::events::EVENT_CONFLICT_OPENED,
    lingtai_memory::events::EVENT_CONFLICT_RESOLVED,
    // monitor / events-retention 自审计域（lingtai-memory::events）
    lingtai_memory::events::EVENT_MONITOR_ALERT,
    lingtai_memory::events::EVENT_EVENTS_PRUNED,
    // user 账号域：users 面 pub(crate) 常量 + identity::login 的
    // `USER_EVENT_LOGIN_FAILED`（口令错与无效 token 两面共用一个 kind）
    // + identity::login 模块私有常量两项字面量直书（ldap_login /
    // token_issued）+ store 的 purged
    super::users::USER_EVENT_CREATED,
    super::users::USER_EVENT_TOKEN_RESET,
    super::users::USER_EVENT_DISABLED,
    super::users::USER_EVENT_ENABLED,
    super::users::USER_EVENT_DELETED,
    super::users::USER_EVENT_ROLE_CHANGED,
    super::users::USER_EVENT_PROFILE_UPDATED,
    super::users::USER_EVENT_TOKEN_REVOKED,
    // 团队 / 项目实体域（team_project 常量）
    super::team_project::TEAM_EVENT_CREATED,
    super::team_project::TEAM_EVENT_UPDATED,
    super::team_project::TEAM_EVENT_DELETED,
    super::team_project::PROJECT_EVENT_CREATED,
    super::team_project::PROJECT_EVENT_UPDATED,
    super::team_project::PROJECT_EVENT_DELETED,
    super::admin::PROJECT_TEAM_EVENT_SET,
    super::admin::PROJECT_TEAM_EVENT_DELETE,
    // 系统设置域（llm_settings 常量）
    crate::llm_settings::SETTINGS_EVENT_UPDATED,
    "user.ldap_login",
    "user.token_issued",
    // #20 签名 URL：一次性登录码的签发/兑换审计
    super::users::USER_EVENT_LOGIN_CODE_ISSUED,
    lingtai_identity::login::USER_EVENT_LOGIN_CODE_USED,
    lingtai_identity::login::USER_EVENT_LOGIN_FAILED,
    lingtai_store::backend::EVENT_USER_PURGED,
    // dream 域（lingtai-dream 常量：在役六 pass，外加已退役五类的存量事件）
    lingtai_dream::EVENT_DREAM_ENCODE,
    // pass 已退役：白名单项保留，旧事件仍可按种类筛选
    lingtai_dream::EVENT_DREAM_AUDIT,
    lingtai_dream::EVENT_DREAM_UPGRADE,
    lingtai_dream::EVENT_DREAM_MERGE,
    // pass 已退役：白名单项保留，旧事件仍可按种类筛选
    lingtai_dream::EVENT_DREAM_DECAY,
    // 在役（退役标记只管其下一条；数组顺序原样进 /api/audit 响应的 kinds）
    lingtai_dream::EVENT_DREAM_PROFILE,
    // pass 已退役：白名单项保留，旧事件仍可按种类筛选
    lingtai_dream::EVENT_DREAM_LINK,
    // 在役
    lingtai_dream::EVENT_DREAM_ENTITY,
    // pass 已退役：白名单项保留，旧事件仍可按种类筛选
    lingtai_dream::EVENT_DREAM_FEEDBACK,
    lingtai_dream::EVENT_DREAM_PROMOTE,
    // pass 已退役：白名单项保留，旧事件仍可按种类筛选
    lingtai_dream::EVENT_DREAM_QUALITY,
    // webhook 域（webhooks.rs / webhook_sched.rs 均无常量，字面量直书；
    // disabled = 死信阈值自动禁用审计）
    "webhook.created",
    "webhook.updated",
    "webhook.deleted",
    "webhook.replayed",
    "webhook.skipped",
    "webhook.disabled",
    // entities 域（api::entities 常量）
    super::entities::ENTITIES_EVENT_ALIAS_LINKED,
    super::entities::ENTITIES_EVENT_ALIAS_UNLINKED,
    // team / scope_meta 档位域（api::admin 常量）
    super::admin::TEAM_EVENT_MEMBER_ADDED,
    super::admin::TEAM_EVENT_MEMBER_REMOVED,
    super::admin::TEAM_EVENT_MEMBER_ROLE_CHANGED,
    super::admin::SCOPE_META_EVENT_VISIBILITY_CHANGED,
    // handoff 域：created 是 handoffs 模块私有常量（字面量直书），
    // 其余五态 pub(crate) 常量
    "handoff.created",
    super::handoffs::HANDOFF_EVENT_ACCEPTED,
    super::handoffs::HANDOFF_EVENT_DONE,
    super::handoffs::HANDOFF_EVENT_CANCELLED,
    super::handoffs::HANDOFF_EVENT_REDIRECTED,
    super::handoffs::HANDOFF_DECLINED_EVENT,
    // transcripts 保留自审计域（retention_sched.rs 无常量，字面量直书）
    "transcripts.purged",
];

/// 入参：`kind` 逗号分段多值（`?kind=a,b`——search/tags 同款
/// [`super::search::split_multi_param`] 形态；白名单外 → 400）；`actor`
/// 精确等值；`since`/`until` RFC3339（**半开区间 [since, until)**——at
/// 列语义，与 memories 面的发生时间闭区间不同界）；`limit` 缺省 50
/// 钳 [1,200]、`offset` 窗口位移（u32 形参负数/溢出由 Query 提取器 400
/// 拒收）。`payload=`（可重复）不在此结构里：Query 提取器的 serde_urlencoded
/// 不把重复键收进 Vec，从 [`RawQuery`] 取（见 [`payload_params`]）。
#[derive(Deserialize)]
pub(super) struct AuditQuery {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    actor: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    offset: Option<u32>,
}

/// 原始查询串里的全部 `payload=` 值（保持出现序）：按 axum 自身解析查询串的同一
/// 口径（`form_urlencoded`——首个 `=` 分键值、`+` 与百分号解码），`payload=a=b`
/// 的值是 `a=b`；重复键 AND。
fn payload_params(raw: Option<&str>) -> Vec<String> {
    raw.map(|q| {
        form_urlencoded::parse(q.as_bytes())
            .filter(|(k, _)| k == "payload")
            .map(|(_, v)| v.into_owned())
            .collect()
    })
    .unwrap_or_default()
}

/// `GET /api/events/kinds`：事件 kind 目录——审计页「类型」标题与
/// Webhook 订阅选项的单源（`{kinds: [{kind, domain, zh, en}], domains:
/// [{id, zh, en}]}`，字段见 [`super::kind_catalog`]）。静态目录无敏感
/// 数据，不设超管门（审计 / 订阅本身的门在各自端点）。
pub(super) async fn event_kinds_list() -> Response {
    // 所属域按约定下发：域 = kind 线值首段
    let kinds: Vec<serde_json::Value> = KIND_CATALOG
        .iter()
        .map(|k| json!({ "kind": k.kind, "domain": k.kind.split('.').next(), "zh": k.zh, "en": k.en }))
        .collect();
    let domains: Vec<serde_json::Value> = DOMAINS
        .iter()
        .map(|d| json!({ "id": d.id, "zh": d.zh, "en": d.en }))
        .collect();
    (
        StatusCode::OK,
        Json(json!({ "kinds": kinds, "domains": domains })),
    )
        .into_response()
}

/// `GET /api/audit`：超管门的审计事件浏览（`{events, total, kinds}`）。
/// 行 = 全量 payload（无投影——治理呈现面语义锚，与 `/api/events`
/// 的白名单投影分流）；`total` 与分页窗口解耦；`kinds` 回显白名单
/// 全集（前端下拉单源）；排序 `at DESC, id ASC`（最新在前）；`payload=`
/// 审计位按值筛选（`<key>=<value>`，真 / 假 / `null`（JSON null 或键缺席）/
/// `!null` / 文本精确等值，多条 AND，谓词与 COUNT 同栈）。
/// `Event` 无 serde derive → `json!` 手拼（stats handler 同款先例）。
pub(super) async fn audit_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<AuditQuery>,
    RawQuery(raw): RawQuery,
) -> Response {
    if let Some(denied) = audit_management_denied(auth.as_deref()) {
        return denied;
    }
    // kind 逗号分段多值（空段/超 64 段 400——split_multi_param 铁则）
    let kinds_owned = match super::search::split_multi_param(p.kind.as_deref(), "kind") {
        Ok(list) => list.unwrap_or_default(),
        Err(resp) => return *resp,
    };
    // kind 白名单闭集（parse_order 铁则：非法 CoreError::Invalid → 400；
    // 目录单源——白名单 ⊆ 目录由 kind_catalog 单测锁定）

    for k in &kinds_owned {
        if !AUDIT_KINDS.contains(&k.as_str()) {
            return error_response(anyhow::Error::new(CoreError::Invalid(format!(
                "unknown event kind: {k}"
            ))));
        }
    }
    // since/until 归一（双 None → None 无谓词；非法 RFC3339 → 400）
    let range = match TimeRange::parse_opt(p.since.as_deref(), p.until.as_deref()) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // payload 线值解析（键白名单 / 值形态 / 重复键 → Invalid → 400；只认结构不触库）
    let payload_owned =
        match lingtai_store::query_ir::parse_payload_filters(&payload_params(raw.as_deref())) {
            Ok(list) => list,
            Err(e) => return error_response(anyhow::Error::new(e)),
        };
    let limit = p.limit.unwrap_or(50).clamp(1, 200);
    let offset = p.offset.unwrap_or(0);
    let q = EventQuery {
        kinds: &kinds_owned,
        actor: p.actor.as_deref(),
        range: range.as_ref(),
        payload: &payload_owned,
    };
    match st.lt.store.list_events_filtered(&q, offset, limit).await {
        Ok((rows, total)) => {
            let events: Vec<_> = rows
                .iter()
                .map(|e| {
                    json!({
                        "id": e.id, "kind": e.kind, "actor": e.actor,
                        "payload": e.payload, "at": e.at,
                    })
                })
                .collect();
            let kinds_facet: Vec<&str> = AUDIT_KINDS.to_vec();
            (
                StatusCode::OK,
                Json(json!({
                    "events": events, "total": total, "kinds": kinds_facet,
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}
