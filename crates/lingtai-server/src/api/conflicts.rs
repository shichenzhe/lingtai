use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lingtai_types::model::{
    ConflictAction, ConflictRecord, ConflictSide, ConflictStatus, CoreError,
};
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::{error_response, guard_of, user_mgmt_actor};

// ---- （spec 2026-11-28 A3）矛盾审阅队列 + 人工裁决终态 ----

/// `GET /api/conflicts` 查询参数：`status`（open 缺省 | resolved |
/// dismissed | all——brief 三值外补 dismissed：终态两支各自可筛，all
/// 全量兜底）+ `owner`（超管/无鉴权可用；普通用户硬门）+ `limit`（钳
/// [1,100] 缺省 20，列表惯例）+ `offset`（缺省 0，批 15b A4b 分页窗口
/// ——与 `/api/memories` 的 limit/offset 同形）。
#[derive(Deserialize)]
pub(super) struct ConflictListQuery {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    offset: Option<u32>,
}

/// 队列/裁决响应行投影（`HandoffDto` 同款 serve 侧 DTO——core 行不带
/// serde）：全字段透出（治理审计面；evidence 已是 redact 通道产物）。
fn conflict_dto(r: &ConflictRecord) -> serde_json::Value {
    serde_json::json!({
        "id": r.id,
        "owner": r.owner,
        "kind": r.kind.as_str(),
        "left_id": r.left_id,
        "right_id": r.right_id,
        "status": r.status.as_str(),
        "evidence": r.evidence,
        "resolution": r.resolution,
        "resolved_by": r.resolved_by,
        "resolved_at": r.resolved_at,
        "created_at": r.created_at,
    })
}

/// 侧记忆快照（M107/R7-A——裁决去盲盒：`left_memory`/`right_memory`
/// additive 可空键 = 两侧记忆体 [`super::to_dto`] 投影；静默读——列队列
/// 不触两侧行 recency）。缺行/purged → `null`（前端显式呈现「已不在」）。
async fn side_memory(st: &AppState, id: &str) -> serde_json::Value {
    match st.lt.store.get_memory_quiet(id).await {
        Ok(Some(m)) => serde_json::to_value(super::to_dto(&m)).unwrap_or(serde_json::Value::Null),
        _ => serde_json::Value::Null,
    }
}

/// 列表行投影（逐行附两侧快照——批量形态即逐 id `get_memory_quiet` 静默
/// 点查，limit ≤ 100 × 2 次本地点查量级可忽略；内联快照避免前端 N+1，
/// merge-UI 业界默认）。
async fn conflict_row_dto(st: &AppState, r: &ConflictRecord) -> serde_json::Value {
    let mut v = conflict_dto(r);
    v["left_memory"] = side_memory(st, &r.left_id).await;
    v["right_memory"] = match r.right_id.as_deref() {
        Some(id) => side_memory(st, id).await,
        None => serde_json::Value::Null,
    };
    v
}

/// `GET /api/conflicts`：审阅队列。**owner 门**（沿
/// transcripts 列表形态 + 一处有意收严）：超管/无鉴权（`scope_view()`
/// None）owner 入参可用、缺省全量；普通用户硬门本人库——与其
/// 「入参无视」不同，**显式 `owner=他人` → 403 指认**（治理裁决面：
/// 显式索取他人队列是越权意图，不是拼错过滤参数——裁定记 T4 报告）。
/// 裸数组响应，`created_at DESC`（DAO 确定性序）。
pub(super) async fn conflicts_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<ConflictListQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 空串守卫（七参 transcripts 同款文案口径：显式拒绝而非静默忽略）
    for (name, v) in [("status", &p.status), ("owner", &p.owner)] {
        if v.as_deref().is_some_and(|s| s.trim().is_empty()) {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `{name}` must not be empty; omit it to disable the filter"
                    )
                })),
            )
                .into_response();
        }
    }
    let statuses = match p.status.as_deref() {
        None | Some("open") => vec![ConflictStatus::Open],
        Some("resolved") => vec![ConflictStatus::Resolved],
        Some("dismissed") => vec![ConflictStatus::Dismissed],
        Some("all") => Vec::new(),
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `status` must be one of open|resolved|dismissed|all, \
                         got {other:?}"
                    )
                })),
            )
                .into_response();
        }
    };
    // owner 门三态（见函数文档）
    let owner = match guard.scope_view() {
        Some(view) => match p.owner.as_deref() {
            None => Some(view.user),
            Some(o) if o == view.user => Some(view.user),
            Some(_) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "error": "conflicts queue: 普通用户仅可访问本人库（owner=本人）\
                                  ；显式指定他人 owner 被拒"
                    })),
                )
                    .into_response();
            }
        },
        None => p.owner,
    };
    let limit = p.limit.unwrap_or(20).clamp(1, 100);
    let offset = p.offset.unwrap_or(0);
    match st
        .lt
        .store
        .list_conflicts(owner.as_deref(), &statuses, limit, offset)
        .await
    {
        Ok(rows) => {
            let mut out = Vec::with_capacity(rows.len());
            for r in &rows {
                out.push(conflict_row_dto(&st, r).await);
            }
            (StatusCode::OK, Json(out)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `POST /api/conflicts/{id}/resolve` body：`action`（confirm|dismiss，
/// 必填）+ `keep`（left|right，可选——仅双侧 confirm 消费，形态对合在
/// 门面 [`lingtai_memory::Lingtai::resolve_conflict`]）。
#[derive(Deserialize)]
pub(super) struct ConflictResolveRequest {
    action: String,
    #[serde(default)]
    keep: Option<String>,
}

/// 403（conflicts 面构造，`handoff_forbidden` 同款：可见性门已过、仅缺
/// 归属——存在性已暴露无需遮蔽）。
fn conflict_forbidden(msg: String) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

/// 裁决端点 store/门面错误映射：`NotFound` → 404（无行）；`
/// IllegalTransition` → **409**（两形态：已裁决再裁 / 目标记忆态不符
/// ——状态机冲突语义，`handoff_conflict` 同款手动构造，不走
/// `Invalid`→400 通用表）；`Invalid`（keep 形态对合——资源形态耦合的
/// 入参）→ 400；其余 [`error_response`] 通用表。
fn conflict_action_err(e: anyhow::Error) -> Response {
    match e.downcast_ref::<CoreError>() {
        Some(CoreError::NotFound(m)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": m })),
        )
            .into_response(),
        Some(CoreError::IllegalTransition(m)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": m })),
        )
            .into_response(),
        _ => error_response(e),
    }
}

/// `POST /api/conflicts/{id}/resolve`：人工裁决终态。owner 门
/// （读行 → 普通用户 × 他人行 → 403；无行 → 404）→ body 值域（action/
/// keep 非 Enum 值 → 400）→ 门面 [`lingtai_memory::Lingtai::resolve_conflict`]
/// （形态对合 400 + 状态机 409 + 事务迁移 + 索引同步 + 审计事件）。
/// actor 口径：有身份 `human:<user>`，无鉴权回落
/// `x-lingtai-actor` 头 / `human:anonymous`（[`user_mgmt_actor`]）。
pub(super) async fn conflict_resolve(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ConflictResolveRequest>,
) -> Response {
    let guard = match guard_of(&st, auth.clone()).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // owner 门先于 body 值域（handoff 动作端点同序：越权者拿 403/404，
    // body 形态差异无泄露面；Json 提取器的 422 形态面在 handler 之前，
    // 属 axum 固有顺序）
    let row = match st.lt.store.get_conflict(&id).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("conflict {id} not found") })),
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    };
    if let Some(view) = guard.scope_view()
        && row.owner != view.user
    {
        return conflict_forbidden(format!("conflict {id}: 普通用户仅可裁决本人库的矛盾记录"));
    }
    let action = match ConflictAction::parse(&body.action) {
        Some(a) => a,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "action must be \"confirm\" or \"dismiss\", got {:?}",
                        body.action
                    )
                })),
            )
                .into_response();
        }
    };
    let keep = match body.keep.as_deref() {
        None => None,
        Some("left") => Some(ConflictSide::Left),
        Some("right") => Some(ConflictSide::Right),
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("keep must be \"left\" or \"right\", got {other:?}")
                })),
            )
                .into_response();
        }
    };
    let actor = user_mgmt_actor(&auth, &headers);
    match st.lt.resolve_conflict(&id, action, keep, &actor).await {
        Ok(rec) => (StatusCode::OK, Json(conflict_dto(&rec))).into_response(),
        Err(e) => conflict_action_err(e),
    }
}
