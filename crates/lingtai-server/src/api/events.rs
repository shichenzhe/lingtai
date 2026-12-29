use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::AppState;

use super::error_response;

// ---- （O-4 裁定）GET /api/events 事件游标增量读 ----

/// （终审 F-1）events 路由 kind 白名单：记忆变更六类
/// （dream 自动批准 / rewrite 联动失效 / 两提案 apply / 回滚 / 归档行恢复转移）+ due/ack
/// 两类（到期触发与消费确认——spec §五：hooks/listen/webhook 三消费面
/// 共用的事件流；常量单源 `lingtai_memory::events`——due/ack 一对经其
/// `pub use` 再导出同 face，勿手抄字符串）。其余 kind（feedback /
/// 提案 proposed / webhook 审计 / conflicts.opened 等）不出路由——
/// authed 恒可读的路由面只放记忆变更行。
const EVENTS_ROUTE_KINDS: [&str; 8] = [
    lingtai_memory::events::EVENT_MEMORIES_APPROVED,
    lingtai_memory::events::EVENT_MEMORIES_INVALIDATED,
    lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
    lingtai_memory::events::EVENT_MEMORIES_RESTORED,
    lingtai_memory::events::EVENT_MEMORY_EDIT_APPLIED,
    lingtai_memory::events::EVENT_MEMORY_DEPRECATE_APPLIED,
    // （spec §五）：due→ack 成对入白名单（消费确认闭环的事件面）
    lingtai_memory::events::EVENT_MEMORY_DUE,
    lingtai_memory::events::EVENT_MEMORY_ACK,
];

/// （终审 F-1）payload 投影白名单键：id 三键 + `trigger_at`
/// （due 事件的呈现键——到期时刻对订阅方有信息量；**body 永不出**——
/// events 路由是 skills 订阅面，正文经 MCP `memory_get` 按需取，沿既往
/// 跨租户泄露教训）。query/signal/reason/pipeline/proposal_id/scope 等
/// 一律不回显（检索原文等用户输入与管理面配置字段不出 authed 恒可读
/// 的路由面——跨租户泄露面收敛）。
const EVENTS_PAYLOAD_ALLOW_KEYS: [&str; 4] = ["memory_id", "target_id", "memory_ids", "trigger_at"];

/// payload 白名单投影：在 serde_json Value 上重建 object，仅保留白名单键
/// （缺键跳过；非 object payload → 空 object；envelope {id, kind, actor,
/// at} 不在投影域内）。
fn project_event_payload(payload: &serde_json::Value) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    if let Some(obj) = payload.as_object() {
        for key in EVENTS_PAYLOAD_ALLOW_KEYS {
            if let Some(v) = obj.get(key) {
                out.insert(key.to_string(), v.clone());
            }
        }
    }
    serde_json::Value::Object(out)
}

/// 入参：`after` = 事件 ULID 游标（缺省/空 = 从头——core 原语同口径，
/// 不透明游标不校验字形）；`limit` 缺省 100，钳 [1,500]（u32 形参负数/
/// 溢出由 Query 提取器 400 拒收）。
#[derive(Deserialize)]
pub(super) struct EventsQuery {
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

/// GET /api/events：事件游标增量读 `{events, next}`——webhook 投递面
/// `list_events_since` 的 REST 形态（同一游标原语，O-4 裁定），MCP 订阅
/// listen 循环 rest 网关形态的数据源。（终审 F-1）行限记忆变更类
/// kind（[`EVENTS_ROUTE_KINDS`]——六类 + due/ack 两类），payload
/// 投影为白名单键（[`EVENTS_PAYLOAD_ALLOW_KEYS`]——id 三键 +
/// trigger_at），无正文/无用户输入回显/无管理面配置字段；`Event` 无
/// serde derive → `json!` 手拼，stats handler 同款先例。`next` = **原始
/// 批**批末 id（kind 过滤不回退游标——webhook 投递面同款语义：被滤
/// kind 照推游标，下批不重读、不漏行）。空原始批 next = null。已认证
/// 全局门（stats 同款——本树 auth_mw 统一 401 早退，不做逐 scope 判定）。
pub(super) async fn events_list(
    State(st): State<Arc<AppState>>,
    Query(p): Query<EventsQuery>,
) -> Response {
    let after = p.after.unwrap_or_default();
    let after = after.trim();
    let limit = p.limit.unwrap_or(100).clamp(1, 500);
    match st.lt.store.list_events_since(after, limit).await {
        Ok(evs) => {
            let events: Vec<serde_json::Value> = evs
                .iter()
                .filter(|e| EVENTS_ROUTE_KINDS.contains(&e.kind.as_str()))
                .map(|e| {
                    serde_json::json!({
                        "id": e.id,
                        "kind": e.kind,
                        "actor": e.actor,
                        "payload": project_event_payload(&e.payload),
                        "at": e.at,
                    })
                })
                .collect();
            let next = evs
                .last()
                .map(|e| serde_json::json!(e.id))
                .unwrap_or(serde_json::Value::Null);
            (
                StatusCode::OK,
                Json(serde_json::json!({ "events": events, "next": next })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}
