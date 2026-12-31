use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lingtai_mcp::{MemoryAddRequest, MemoryDto, SessionCaptureEvent, capture_event};
use lingtai_memory::Lingtai;
use lingtai_store::backend::{MemoryOrder, Role, ScopeSel, TimeRange, normalize_bound};
use lingtai_types::model::{
    CoreError, Memory, MemoryStatus, MemoryType, NewMemory, ProposalPatch, is_reserved_pointer,
    negative_proposal_version_msg, proposal_approval_of, reserved_pointer_msg,
};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{AuthContext, ScopeGuard};

use super::{
    actor_of, error_response, guard_of, require_scope_reader, row_access, system_write_denied,
    to_dto,
};

/// 按条目 scope 授权的预取三分支（set_status/rollback/restore/versions 共用；
/// fail-open → **fail-closed**）：
/// - `Ok(Some)` → 按条目 scope 判所需角色（[`ScopeGuard::denied`]）；
/// - `Ok(None)` → 放行：缺 id 的 404 / versions 200 `[]` 语义在原路径
///   保持（越权 ≠ 不存在）；
/// - `Err` → **透传错误**（调用方 [`error_response`] 出 500）——权限执行
///   面不得因存储读失败跳过检查（对照 PATCH/get/UI 的既有 fail-closed
///   口径；利用窗口原为"同一 store 两次调用间瞬时故障恢复"，现收口）。
pub(super) fn prefetch_denied(
    quiet: anyhow::Result<Option<Memory>>,
    guard: &ScopeGuard,
    needed: Role,
) -> anyhow::Result<Option<crate::auth::Denial>> {
    match quiet {
        Ok(Some(m)) => Ok(guard.denied(&m.scope, needed)),
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 转移面越权留痕（#62/#85）：预读 scope 在手才落（缺 id 的分支不出 403
/// 那个面）；审计旁路（失败仅 warn），不改变既有应答。versions 是 Reader
/// 读面、不在转移族，不落。
pub(super) async fn audit_status_denied(
    lt: &Lingtai,
    action: &str,
    id: &str,
    actor: &str,
    scope: Option<&str>,
) {
    if let Some(scope) = scope {
        lt.record_status_denied(action, id, actor, scope, "admin")
            .await;
    }
}

/// GET /api/memories/{id} 查询参数（均为 additive）：`at` 在场 → as-of 历史读
/// （静默）；`quiet=true` → 看一眼的静默读（不刷 `last_accessed_at`，应答与缺省读
/// 同形）；都省略 = 现状响读（零漂移）。两者并带以 `at` 为准。未知查询参沿 serde
/// 缺省忽略——既有调用方不受新增提取器影响。
#[derive(Deserialize)]
pub(super) struct GetMemoryQuery {
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    quiet: Option<bool>,
}

/// 单条不在场的 404 应答（缺省分支两处共用）。
fn memory_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("memory {id} not found") })),
    )
        .into_response()
}

/// 三条写面（PATCH / edit-proposal / deprecate-proposal）的取行门：静默读（缺 id
/// 404）→ 判 Writer（403）→ 通过后才响读（有写权的编辑触本行 recency 一次，行为
/// 不变）→ 按响读到的现 scope 复判。被拒的请求不触任何行的 `last_accessed_at`。
async fn row_for_write(lt: &Lingtai, guard: &ScopeGuard, id: &str) -> Result<Memory, Response> {
    let quiet = match lt.store.get_memory_quiet(id).await {
        Ok(Some(m)) => m,
        Ok(None) => return Err(write_not_found(id)),
        Err(e) => return Err(error_response(e)),
    };
    if let Some(d) = guard.denied(&quiet.scope, Role::Writer) {
        return Err(d.rest());
    }
    match lt.get(id).await {
        Ok(Some(m)) => {
            // 静默读与响读之间行被迁 scope：按响读到的现 scope 复判
            match guard.denied(&m.scope, Role::Writer) {
                Some(d) => Err(d.rest()),
                None => Ok(m),
            }
        }
        // 静默读与响读之间被并发删除：与不在场同答
        Ok(None) => Err(write_not_found(id)),
        Err(e) => Err(error_response(e)),
    }
}

/// 写面缺 id 的 404 应答（三条写面既有形态，正文 `memory {id}`）。
fn write_not_found(id: &str) -> Response {
    error_response(anyhow::Error::new(CoreError::NotFound(format!(
        "memory {id}"
    ))))
}

/// GET /api/memories/{id}：按条目 scope 判 reader（不存在 404；403 只对在场条目出）；
/// 缺省分支静默读 → 判权 → 响读（`?quiet=true` 跳过响读、不刷 recency，判权次序不变），
/// 两个随行键与提案行的 `proposal_target_pinned` 回填见 `row_access`；`?at=` 是 additive 的 as-of 历史读（静默、不带回填），键义见 docs/api.md。
pub(super) async fn get_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(p): Query<GetMemoryQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // at 空串严格式（同口径）：过滤参数只有"省略 = 不过滤"一种
    // 免过滤形态，纯空白同空串
    if p.at.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "parameter `at` must not be empty; omit it to disable the filter"
            })),
        )
            .into_response();
    }
    match p.at.as_deref() {
        // 缺省分支：静默读 → 判读权 → 通过后才响读（lt.get 触本行 recency）——
        // 无读权的请求不触任何行的 last_accessed_at；提案行在 DTO 上回填目标置顶位
        None => match st.lt.store.get_memory_quiet(&id).await {
            Ok(None) => memory_not_found(&id),
            Ok(Some(quiet)) => {
                if let Some(d) = guard.denied(&quiet.scope, Role::Reader) {
                    return d.rest();
                }
                // quiet：看一眼、不刷 recency——直接用静默读到的行（判权已在上面，
                // 读不到的行照样 403 / 404）；缺省响读仍触本行 last_accessed_at
                let row: anyhow::Result<Option<Memory>> = if p.quiet.unwrap_or(false) {
                    Ok(Some(quiet))
                } else {
                    st.lt.get(&id).await
                };
                match row {
                    Ok(Some(m)) => {
                        // 静默读与响读之间行被迁 scope：按响读到的现 scope 复判
                        if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                            return d.rest();
                        }
                        let mut dto = to_dto(&m);
                        row_access::set_viewer_role(&mut dto, &m.scope, &guard);
                        if let Err(e) = row_access::set_proposal_applied(&mut dto, &m, &st.lt).await
                        {
                            return error_response(e);
                        }
                        // 目标 quiet 读（不触目标行 recency）；目标行不在、或不在提案
                        // 行的 scope（存量伪造行）都按无置顶位——不为他人的行泄露那 1
                        // bit；非提案行不带键
                        if let Some((_, target)) =
                            lingtai_types::model::proposal_kind_of(&m.sources)
                        {
                            let pinned = match st.lt.store.get_memory_quiet(&target).await {
                                Ok(t) => t.filter(|t| t.scope == m.scope).map(|t| t.pinned),
                                Err(e) => return error_response(e),
                            };
                            dto.proposal_target_pinned = Some(pinned.unwrap_or(false));
                        }
                        (StatusCode::OK, Json(dto)).into_response()
                    }
                    // 静默读与响读之间被并发删除：与不在场同答
                    Ok(None) => memory_not_found(&id),
                    Err(e) => error_response(e),
                }
            }
            Err(e) => error_response(e),
        },
        // as-of 分支：归一 → store 直调（quiet）→ 门按命中形态的
        // scope 判（快照 scope 可能与当前行相异——判所回数据）→ 双键组装
        Some(raw) => {
            let at = match normalize_bound("at", raw) {
                Ok(t) => t,
                Err(e) => return error_response(anyhow::Error::new(e)),
            };
            match st.lt.store.get_memory_as_of(&id, &at).await {
                Ok(Some((m, version_no))) => {
                    if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                        return d.rest();
                    }
                    let mut v = serde_json::to_value(to_dto(&m)).unwrap();
                    v["as_of"] = serde_json::json!(at);
                    // Option<i64> 序列化：Some(vn) → 数字；None → JSON null
                    v["as_of_version"] = serde_json::json!(version_no);
                    (StatusCode::OK, Json(v)).into_response()
                }
                Ok(None) => (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({ "error": format!("memory {id} not found") })),
                )
                    .into_response(),
                Err(e) => error_response(e),
            }
        }
    }
}

/// POST /api/memories：写 = writer——scope 取 body 或 default_scope
/// 回填（回填点与 MCP memory_add 同一），判过再进 backend。
pub(super) async fn add_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<MemoryAddRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // scope 缺省：有身份 → 本人 personal:<user>（"无 scope = 本人的库"，
    // 单 token "default"/无鉴权态沿用服务器缺省，零漂移）。
    // 判定与落库同源：回填进 req 再经 backend（与 MCP memory_add 的
    // default_scope 回填同属"缺省落点"，此处仅多用户分流）。
    let mut req = req;
    if req.scope.is_none()
        && let Some(mine) = guard.personal_default()
    {
        req.scope = Some(mine);
    }
    let effective = req
        .scope
        .clone()
        .unwrap_or_else(|| st.mcp.default_scope.clone());
    if let Some(d) = guard.denied(&effective, Role::Writer) {
        return d.rest();
    }
    match st.mcp.backend.add(req).await {
        Ok(dto) => (StatusCode::CREATED, Json(dto)).into_response(),
        Err(e) => error_response(e),
    }
}

// ---- 审核/版本端点（走门面：store 写成功后同步索引） ----

/// PATCH /api/memories/{id}：部分更新——body 中出现的字段更新
/// （title/body/tags/confidence/type/pinned），未出现的字段保留旧值（scope/status/
/// sources 不经 PATCH）；版本链 +1，actor 取 [`ScopeGuard::actor`]（有身份
/// `human:<user>`；无鉴权态回落 `x-lingtai-actor` 头）。
/// merged 携带 get 时刻的 status：get→act 之间被并发归档时，store 层
/// archived 守卫原子拒写 → 422（TOCTOU 收口）；稳态下编辑
/// 已归档条目（status 原样携带 archived）不受影响。
#[derive(Deserialize)]
pub(super) struct PatchMemoryRequest {
    #[serde(default, rename = "type")]
    type_: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    confidence: Option<f64>,
    /// 可选 `expires_at`——TTL 修正/
    /// 续期出口（typo 抢救；传合法 RFC3339 = 设值，**不传 = 保留旧值**；
    /// 显式清空先不做双态〔serde None 语义混叠〕——清 TTL 走设远未来
    /// 等效或治理面，记档跟进池）。非法形态 400（与 save 面同口径）。
    #[serde(default)]
    expires_at: Option<String>,
    /// （spec §三）可选 `trigger_at`——编辑面改挂到期触发
    ///（传合法 RFC3339 = 归一设值 + `fired_at` **强制重置 None**——新
    /// 触发周期，spec §三编辑面条款；不传 = 两键保旧——fired 状态跨
    /// 无关编辑存活）。非法形态 400（与 save 面同口径，归一
    /// 单点）；显式清空同 expires_at 不做双态（清触发走 ack——归零语义
    /// 的正门）。
    #[serde(default)]
    trigger_at: Option<String>,
    /// 业务发生时间——传合法 RFC3339 = 归一设值；不传 = 保留库内现值
    /// （显式清空不做双态，同 expires_at）。非法形态 400。
    #[serde(default)]
    occurred_at: Option<String>,
    /// 置顶位——传 `true` / `false` 即置值；不传 = 保留旧值。
    #[serde(default)]
    pinned: Option<bool>,
}

pub(super) async fn patch_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<PatchMemoryRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let type_ = match req.type_.as_deref().map(MemoryType::from_str).transpose() {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let lt = Arc::clone(&st.lt);
    // 取行门（row_for_write：静默读 → 缺 id 404 → 写门 403 → 响读）→ 合并更新；
    // merged 携带 get 时刻的 status（archived 守卫由 store 原子判）
    let old = match row_for_write(&lt, &guard, &id).await {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    let res: anyhow::Result<(MemoryDto, bool)> = async {
        // expires_at 传入即归一（fail-fast 400），不传保留
        // 旧值——TTL 写后可改（typo 抢救/续期正门）。
        let expires_at = match &req.expires_at {
            Some(raw) => Some(lingtai_store::backend::normalize_expires_at(raw)?),
            None => old.expires_at.clone(),
        };
        // （spec §三）trigger_at 传入即归一（fail-fast
        // 400）+ fired_at 强制重置 None（新触发周期）；不传两键保旧——
        // 归一单点收口（update 路径 store 不再归一，expires_at 同款）。
        let (trigger_at, fired_at) = match &req.trigger_at {
            Some(raw) => (
                Some(lingtai_store::backend::normalize_trigger_at(raw)?),
                None,
            ),
            None => (old.trigger_at.clone(), old.fired_at.clone()),
        };
        // occurred_at 传入即归一（fail-fast 400）；不传传 None——store 层
        // COALESCE 保留库内现值（缺值行保持 NULL，不钉回落值）
        let occurred_at = match &req.occurred_at {
            Some(raw) => Some(lingtai_store::backend::normalize_occurred_at(raw)?),
            None => None,
        };
        let merged = NewMemory {
            type_: type_.unwrap_or_else(|| old.type_.clone()),
            scope: old.scope.clone(),
            title: req.title.clone().or_else(|| old.title.clone()),
            body: req.body.clone().unwrap_or_else(|| old.body.clone()),
            confidence: req.confidence.unwrap_or(old.confidence),
            status: old.status.clone(),
            tags: req.tags.clone().unwrap_or_else(|| old.tags.clone()),
            sources: old.sources.clone(),
            expires_at,
            trigger_at,
            fired_at,
            occurred_at,
            pinned: req.pinned,
        };
        // 嵌入文本 = title+\n\n+body：两者任一变化都需要重嵌（覆盖向量行）
        let reembed = merged.body != old.body || merged.title != old.title;
        let updated = lt
            .update(&id, &merged, &actor, lingtai_types::reasons::EDIT_VIA_PATCH)
            .await?;
        Ok((to_dto(&updated), reembed))
    }
    .await;
    match res {
        Ok((dto, reembed)) => {
            // 改 body/title 后内联重新嵌入；失败仅 warn 不阻断响应
            if reembed && let Err(e) = st.lt.embed_memory(&dto.id).await {
                tracing::warn!(memory_id = %dto.id, error = %e,
                        "re-embed after PATCH failed; vector stale until next backfill");
            }
            (StatusCode::OK, Json(dto)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// POST /api/memories/{id}/edit-proposal：{body?, title?, tags?, confidence?} 至少一项 →
/// 门面 propose_edit_reviewed → 200 提案 Dto（个人域 + 自动审开启时同调用内应用并返回
/// 目标行）。门 = Writer-on-目标scope（沿 PATCH 顺序）；actor = guard.actor() 或 x-lingtai-actor 头。
#[derive(Deserialize)]
pub(super) struct EditProposalRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    confidence: Option<f64>,
}

pub(super) async fn edit_proposal(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<EditProposalRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let lt = Arc::clone(&st.lt);
    if let Err(resp) = row_for_write(&lt, &guard, &id).await {
        return resp;
    }
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let patch = ProposalPatch {
        title: req.title,
        body: req.body,
        tags: req.tags,
        confidence: req.confidence,
    };
    match lt
        .propose_edit_reviewed(&id, &patch, &actor, "edit proposal via REST")
        .await
    {
        Ok(p) => (StatusCode::OK, Json(to_dto(&p))).into_response(),
        Err(e) => proposal_conflict_response(&st, &id, e).await,
    }
}

/// 提案互斥冲突响应：store 单开检查判负的 Invalid 升 **409**（资源状态冲突——目标已有在席
/// 提案，非输入错误），body 加 `existing_proposal_id`；在席行已应用过（复活的行占位，文案已
/// 给出路）再加 additive 键 `existing_proposal_applied: true`，判定走 [`Lingtai::open_proposal_on`]；其余走 [`error_response`]。
async fn proposal_conflict_response(
    st: &Arc<AppState>,
    target_id: &str,
    e: anyhow::Error,
) -> Response {
    let is_mutex = e.to_string().contains("an open proposal already exists");
    if !is_mutex {
        return error_response(e);
    }
    let existing = st.lt.open_proposal_on(target_id).await.ok().flatten();
    let mut body = serde_json::json!({ "error": e.to_string() });
    if let Some(p) = existing {
        body["existing_proposal_id"] = serde_json::json!(p.id);
        if p.applied {
            body["existing_proposal_applied"] = serde_json::json!(true);
        }
    }
    (StatusCode::CONFLICT, Json(body)).into_response()
}

/// POST /api/memories/{id}/deprecate-proposal：{reason} 必填；个人域 +
/// 自动审开启时同调用内应用（目标置 conflict）并返回目标行。
#[derive(Deserialize)]
pub(super) struct DeprecateProposalRequest {
    #[serde(default)]
    reason: Option<String>,
}

pub(super) async fn deprecate_proposal(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<DeprecateProposalRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let reason = match req.reason.filter(|r| !r.trim().is_empty()) {
        Some(r) => r,
        None => {
            return error_response(anyhow::Error::new(CoreError::Invalid(
                "reason is required for deprecation proposals".to_string(),
            )));
        }
    };
    let lt = Arc::clone(&st.lt);
    if let Err(resp) = row_for_write(&lt, &guard, &id).await {
        return resp;
    }
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    match lt.propose_deprecate_reviewed(&id, &reason, &actor).await {
        Ok(p) => (StatusCode::OK, Json(to_dto(&p))).into_response(),
        Err(e) => proposal_conflict_response(&st, &id, e).await,
    }
}

/// `POST /api/memories/{id}/status` 的请求体：`status`、可选 `reason`（缺省或
/// 空串落实义默认）、可选的 `expected_target_pinned` 与可选的
/// `expected_proposal_version`（批准在途提案的两个知情确认前置条件：目标的置顶态、
/// 提案行链上最新快照号——审核时看到的提案内容版本）；状态机、状态码与前置条件
/// 语义见 docs/api.md §1.1。
#[derive(Deserialize)]
pub(super) struct SetStatusRequest {
    status: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    expected_target_pinned: Option<bool>,
    #[serde(default)]
    expected_proposal_version: Option<i64>,
}

/// 批量状态翻转请求体（status-batch）：ids 上限 100（批 15 A4a）。可选的
/// `expected_target_pinned` 与单条面同义，但只作用于「批准在途提案」的条目——
/// 批里的行异构（普通待审行与提案行混选），其余条目忽略该键。提案内容版本
/// 是逐行的，批量面按 id 给：`expected_proposal_versions` = {id: 版本号}，
/// 同样只对「批准在途提案」的条目生效，表外的条目不带前置条件。
#[derive(Deserialize)]
pub(super) struct StatusBatchRequest {
    ids: Vec<String>,
    status: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    expected_target_pinned: Option<bool>,
    #[serde(default)]
    expected_proposal_versions: Option<std::collections::HashMap<String, i64>>,
}

/// 批量结果的失败项：`error` 原文照旧，另挂结构化 `code`（按 `CoreError`
/// 变体；认不出的落 `error`）——前端按 code 计数，不解析文案。
fn batch_failure(id: &str, e: &anyhow::Error) -> serde_json::Value {
    let code = match e.downcast_ref::<CoreError>() {
        Some(CoreError::NotFound(_)) => "not_found",
        Some(CoreError::Invalid(_)) => "invalid",
        Some(CoreError::IllegalTransition(_)) => "illegal_transition",
        Some(CoreError::Stale(_)) => "stale",
        _ => "error",
    };
    serde_json::json!({ "id": id, "ok": false, "error": e.to_string(), "code": code })
}

/// POST /api/memories/status-batch 批量状态翻转：逐条复用单条面的门与单条路径（提案检测 /
/// 版本链 / 审计事件原样生效），部分失败逐条上报、整体恒 200；空 ids / 超 100 / 非法 status → 400。
/// 期望键只交给「批准在途提案」的条目（判定与服务层 apply 分支同一单源 `proposal_approval_of`）。
pub(super) async fn status_batch(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<StatusBatchRequest>,
) -> Response {
    const BATCH_LIMIT: usize = 100;
    if req.ids.is_empty() || req.ids.len() > BATCH_LIMIT {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!("ids 须 1..={BATCH_LIMIT} 条，收到 {}", req.ids.len())
            })),
        )
            .into_response();
    }
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let target = match MemoryStatus::from_str(&req.status) {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let reason = req
        .reason
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| "status change via REST (batch)".to_string());
    // 负数不是任何调用方「看到过」的版本号：整批在解析之后、任何条目之前答 400
    // （逐条答 invalid 会让前面的条目已经落地——请求写错了就不该有副作用）
    if let Some(expected) = req
        .expected_proposal_versions
        .iter()
        .flat_map(|m| m.values())
        .find(|v| **v < 0)
    {
        return error_response(anyhow::Error::new(CoreError::Invalid(
            negative_proposal_version_msg(*expected),
        )));
    }
    let lt = Arc::clone(&st.lt);
    let mut results = Vec::with_capacity(req.ids.len());
    for id in &req.ids {
        // 预取 + 行级门（set_status 同款三分支：越权逐条 forbidden、
        // 缺 id 透传单条路径的 NotFound、读失败 fail-closed 记 error）
        // 期望键只交给「批准在途提案」的条目——判定与服务层 apply 分支同一单源
        let quiet = lt.store.get_memory_quiet(id).await;
        // 预取读到的 scope 留作写时前置条件（#62/#85：apply 前再判的落点）；
        // 批准提案条目不带——apply 事务自有「提案行与目标同 scope」守卫，
        // expected_scope 对那条路径没有对象（服务层带它即拒）
        let quiet_scope = match &quiet {
            Ok(Some(m)) => Some(m.scope.clone()),
            _ => None,
        };
        let is_approval =
            matches!(&quiet, Ok(Some(p)) if proposal_approval_of(p, &target).is_some());
        match prefetch_denied(quiet, &guard, Role::Admin) {
            Ok(Some(_)) => {
                audit_status_denied(&lt, "status_batch", id, &actor, quiet_scope.as_deref()).await;
                results.push(serde_json::json!({
                    "id": id, "ok": false, "error": "forbidden", "code": "forbidden",
                }));
            }
            Ok(None) => {
                let res = if is_approval {
                    lt.set_status_with_expectation(
                        id,
                        target.clone(),
                        &actor,
                        &reason,
                        None,
                        req.expected_target_pinned,
                        // 提案内容版本逐行给：表里没有这一条 = 不带前置条件
                        req.expected_proposal_versions
                            .as_ref()
                            .and_then(|m| m.get(id).copied()),
                    )
                    .await
                } else {
                    lt.set_status(id, target.clone(), &actor, &reason, quiet_scope.as_deref())
                        .await
                };
                match res {
                    Ok(m) => results.push(serde_json::json!({
                        "id": id, "ok": true, "memory": to_dto(&m),
                    })),
                    Err(e) => results.push(batch_failure(id, &e)),
                }
            }
            Err(e) => results.push(batch_failure(id, &e)),
        }
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "results": results })),
    )
        .into_response()
}

pub(super) async fn set_status(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SetStatusRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let target = match MemoryStatus::from_str(&req.status) {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    // 缺省/空串 reason → 实义默认
    let reason = req
        .reason
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| "status change via REST".to_string());
    // 裁决 = admin：按条目 scope 判；缺 id 不在此处 404——
    // 保持既有路径（store NotFound → 404）。预取走 `get_memory_quiet`
    //（无副作用读——set_status 不触 last_accessed_at 是检索加权的既有
    // 不变量，不得为授权探查破坏）；三分支 fail-closed（Minor 1）。
    let lt = Arc::clone(&st.lt);
    let quiet = lt.store.get_memory_quiet(&id).await;
    // scope 前置条件 = 预取读到的现 scope（#62/#85：apply 前再判的落点，
    // store 事务内行锁后比对、迁 scope 即 409 零写）；批准在途提案的条目
    // 不带——apply 事务自有同 scope 守卫（服务层对那条路径带它即拒）
    let quiet_scope = match &quiet {
        Ok(Some(m)) => Some(m.scope.clone()),
        _ => None,
    };
    let is_approval = matches!(&quiet, Ok(Some(p)) if proposal_approval_of(p, &target).is_some());
    match prefetch_denied(quiet, &guard, Role::Admin) {
        Ok(Some(d)) => {
            audit_status_denied(&lt, "set_status", &id, &actor, quiet_scope.as_deref()).await;
            return d.rest();
        }
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
    // scope 前置条件只在通用路径有对象（批准在途提案走 apply 事务，其自有
    // 同 scope 守卫）；两个期望键恒透传——非 approval 路径带键由服务层拒
    // （400「只对批准在途提案有对象」，既有语义：拒而不静默忽略）
    let res = lt
        .set_status_with_expectation(
            &id,
            target,
            &actor,
            &reason,
            if is_approval {
                None
            } else {
                quiet_scope.as_deref()
            },
            req.expected_target_pinned,
            req.expected_proposal_version,
        )
        .await;
    match res {
        Ok(m) => (StatusCode::OK, Json(to_dto(&m))).into_response(),
        Err(e) => error_response(e),
    }
}

/// POST /api/memories/{id}/ack（spec §六，T4）：到期提醒消费确认
/// ——store `ack_trigger` 单事务（`trigger_at`/`fired_at` 双置 NULL、行
/// 保留普通记忆化可检索、刷新 modified_at + `memory.ack` 事件，payload
/// `{memory_id}`——与 `memory.due` 成对可查）。响应 `200 {acked: n}`：
/// **幂等**——无 trigger 行（重复 ack / 迟到 ack）no-op 返回 0 也 200，
/// 不报错。门沿 set_status 形态（spec §六「与 status 面同门」）：裁决 =
/// admin 按条目 scope 判（personal 库即 owner/超管——默认策略同门），预
/// 取走 `get_memory_quiet`（无副作用读——不触 last_accessed_at 检索加权
/// 不变量）；**缺 id 在此显式 404**（与 set_status 透传 store NotFound
/// 的差异：ack_trigger 对未知 id 静默 0，404 须由路由预取收口——幂等
/// no-op 只对「行在场的重复 ack」成立，未知 id 是调用方错误）。无请求
/// 体（fire 的 `fired_at` 落账由存储层扫描循环独占，wire 无输入面）。
/// **事件 actor = 调用者身份**：set_status 同源
/// 取法——有身份 `human:<user>`（token 解析，头不可伪造）；无鉴权态回落
/// `x-lingtai-actor` 头/匿名显示名。fire 的 actor 恒 `"prospective"`
/// 系统常量（系统行为），ack 是人机消费确认——两口径分流。
pub(super) async fn ack_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let lt = Arc::clone(&st.lt);
    // 预取三分支（fail-closed 同 set_status，但不走 prefetch_denied——
    // 其 Ok(None) 对「缺 id」与「在场已授权」同形，ack 须区分：缺 id 显式
    // 404〔ack_trigger 对未知 id 静默 0，见函数文档〕，已授权放行进 ack）。
    match lt.store.get_memory_quiet(&id).await {
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("memory {id} not found") })),
            )
                .into_response();
        }
        Ok(Some(m)) => {
            if let Some(d) = guard.denied(&m.scope, Role::Admin) {
                audit_status_denied(&lt, "ack", &id, &actor, Some(&m.scope)).await;
                return d.rest();
            }
        }
        Err(e) => return error_response(e),
    }
    match lt.store.ack_trigger(&id, &actor).await {
        Ok(n) => (StatusCode::OK, Json(serde_json::json!({ "acked": n }))).into_response(),
        Err(e) => error_response(e),
    }
}

/// GET /api/memories/{id}/versions：[{version_no, actor, reason, at,
/// snapshot, proposal_applied}] 升序。snapshot（M111/R7-G additive）= 该版本旧态全文的
/// 结构化投影（title/body/type/scope/confidence/status/tags 解析自
/// 版本表 snapshot JSON；解析失败 → null 显式降级，不炸整个列表）；
/// `proposal_applied` = 这条快照是不是 apply 事务归档提案行时落的保留 reason
/// 快照（提案行「已应用」的事实源——前端据这个结构化键判，`reason` 留作展示）。
/// reader 按条目 scope 精确判；未知 id → 200 []（现状保持——
/// 角色检查只在条目在场时发生）。
#[derive(serde::Serialize)]
struct VersionDto {
    version_no: i64,
    actor: String,
    reason: Option<String>,
    at: String,
    snapshot: serde_json::Value,
    proposal_applied: bool,
}

pub(super) async fn versions(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let lt = Arc::clone(&st.lt);
    // 预取走无副作用读（同 set_status：versions 调用不得触 recency 刷新）；
    // 三分支 fail-closed（Minor 1）
    match prefetch_denied(lt.store.get_memory_quiet(&id).await, &guard, Role::Reader) {
        Ok(Some(d)) => return d.rest(),
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
    let res: anyhow::Result<Vec<VersionDto>> = async {
        Ok(lt
            .versions_of(&id)
            .await?
            .into_iter()
            .map(|(version_no, actor, reason, at, snapshot)| VersionDto {
                // 结构化键按 types 的保留 reason 常量算（服务层单点）——前端不再比对字面
                proposal_applied: lingtai_memory::is_applied_snapshot(reason.as_deref()),
                version_no,
                actor,
                reason,
                at,
                // 快照 JSON → 结构化对象（前端 diff 免二次 parse）；
                // 解析失败 null 显式降级（快照损坏不炸列表）
                snapshot: serde_json::from_str(&snapshot).unwrap_or(serde_json::Value::Null),
            })
            .collect())
    }
    .await;
    match res {
        Ok(vs) => (StatusCode::OK, Json(vs)).into_response(),
        Err(e) => error_response(e),
    }
}

/// `POST /api/memories/{id}/rollback/{version_no}` 的请求体（可选）：`expected_latest_version`
/// 是调用方声明的链上最新快照号——回滚事务内在行锁之后比对，不符 409、什么都不写。
/// 键缺席、键值为 `null`、空 body 与 `{}` 同义 = 不带前置条件；语义见 docs/api.md。
#[derive(Deserialize)]
struct RollbackRequest {
    #[serde(default)]
    expected_latest_version: Option<i64>,
}

/// 回滚请求体 → 期望值：空 body → `None`；非空 body 必须解得出 [`RollbackRequest`]，解不出
/// 答 `Invalid`（400）——不静默当成「不带键」，那会让调用方以为前置条件生效了。
fn rollback_expectation(body: &[u8]) -> anyhow::Result<Option<i64>> {
    if body.is_empty() {
        return Ok(None);
    }
    let req: RollbackRequest = serde_json::from_slice(body)
        .map_err(|e| CoreError::Invalid(format!("invalid rollback body: {e}")))?;
    Ok(req.expected_latest_version)
}

/// POST /api/memories/{id}/rollback/{version_no}：快照整体覆盖（含状态——
/// 归档行离开归档态的两个正门之一，另一个是只翻状态位的 restore），当前行先再快照
/// （版本链 +1）。裁决级操作 = admin。可选请求体见 [`RollbackRequest`]；已应用的提案行不离开
/// 归档态（422）。
pub(super) async fn rollback(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path((id, version_no)): Path<(String, i64)>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let lt = Arc::clone(&st.lt);
    // 缺 id 走原路径（store NotFound → 404 现状保持）；在场才判 403；
    // 预取走无副作用读（同 set_status）；三分支 fail-closed（Minor 1）
    let quiet = lt.store.get_memory_quiet(&id).await;
    let quiet_scope = match &quiet {
        Ok(Some(m)) => Some(m.scope.clone()),
        _ => None,
    };
    match prefetch_denied(quiet, &guard, Role::Admin) {
        Ok(Some(d)) => {
            audit_status_denied(&lt, "rollback", &id, &actor, quiet_scope.as_deref()).await;
            return d.rest();
        }
        Ok(None) => {}
        Err(e) => return error_response(e),
    };
    // 鉴权门之后才解析 body（越权者拿 403，请求体形态差异不另开响应面——handoff 动作端点同款门序；
    // 缺 id 的 404 由服务层给，排在解析之后。超限体不在其内：Bytes 提取器在进 handler 之前就答 413，
    // 先于这道角色门；认证中间件在更外层——未认证的请求仍答 401）
    let expected = match rollback_expectation(&body) {
        Ok(e) => e,
        Err(e) => return error_response(e),
    };
    let res = lt
        .rollback_with_expectation(&id, version_no, &actor, expected)
        .await;
    match res {
        Ok(m) => (StatusCode::OK, Json(to_dto(&m))).into_response(),
        Err(e) => error_response(e),
    }
}

/// GET /api/memories?type=&status=&scope=&source=&since=&until=&limit=&offset=：
/// 审核列表（generate 消费；不按检索可见性过滤——archived/
/// conflict 也要能列出），按 modified_at DESC, id ASC（确定性）；limit
/// 默认 100、钳制 ≥1；offset 可选（缺省 0，T-B1 分页窗口——与 limit 组合
/// 翻页）。（spec §12.9-1）可选 `since`/`until`
/// （RFC3339 **带时区**、发生时间闭区间（缺值回落 `created_at`））与既有过滤栈 AND——
/// SQL 下推、分页窗口在全部谓词过滤后的行集上取；`source=` 形态
/// 按 id ASC（窄路径契约序）。
///
/// 空串参数语义统一（严格式）：`type`/`status`/`scope`/
/// `source`/`since`/`until` 出现但为空串（或纯空白）一律 400——
/// 过滤参数只有"省略 = 不过滤"一种免过滤形态，与未知枚举值同列
/// 调用方输入错误。`source`（M108）在时走窄路径
/// [`StoreBackend::list_memories_by_source`]（前缀过滤，transcript
/// 详情页反查提炼产出的唯一消费方），与除 `status` 外的过滤参数
/// 不开放组合——组合出现一律 400（fail-closed，组合语义未定）。
#[derive(Deserialize)]
pub(super) struct ListQuery {
    r#type: Option<String>,
    status: Option<String>,
    scope: Option<String>,
    /// tags 多值过滤（逗号分段，列表内 OR）——M99。
    tags: Option<String>,
    /// sources 前缀过滤（M108 语义偏离：等值改前缀——`lt:t:` 指针
    /// 尾段 content-addressed hash16 不可枚举，等值不可用）。
    source: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    since: Option<String>,
    until: Option<String>,
    /// TTL 过期行可见开关——缺省 false（列表滤过期行），
    /// true 显式含过期（治理/巡检面）；与 transcripts `include_purged`
    /// 同款语义形态。
    include_expired: Option<bool>,
    /// 置顶等值过滤——缺省不过滤；`true` / `false` 各取一边。与 `source`
    /// 不同现（窄路径不开放组合）。
    pinned: Option<bool>,
    /// 排序键（M113/R7-I③，白名单闭集）：`modified_at`（缺省，
    /// ModifiedAtDesc 零漂移）/`created_at`（新→旧）/`created_at_asc`
    /// （旧→新）/`confidence`（高→低）/`confidence_asc`（低→高）。
    /// 恒附 `id ASC` tie-break（同刻确定性次序）。非法值 400。
    order: Option<String>,
}

/// `?order=` 白名单闭集解析（R7-I③）：裸列名 = 降序（时间降序
/// 「最新在前」/ 置信度降序「最可信在前」直觉缺省），`_asc` 后缀 =
/// 升序。未知值 `CoreError::Invalid` → 400（与 type/status 同款严格式）。
fn parse_order(s: Option<&str>) -> anyhow::Result<MemoryOrder> {
    Ok(match s {
        None | Some("modified_at") => MemoryOrder::ModifiedAtDesc,
        Some("created_at") => MemoryOrder::CreatedAtDesc,
        Some("created_at_asc") => MemoryOrder::CreatedAtAsc,
        Some("confidence") => MemoryOrder::ConfidenceDesc,
        Some("confidence_asc") => MemoryOrder::ConfidenceAsc,
        Some(other) => {
            return Err(anyhow::Error::new(CoreError::Invalid(format!(
                "invalid `order` value `{other}`; allowed: \
                 modified_at, created_at, created_at_asc, confidence, confidence_asc"
            ))));
        }
    })
}

pub(super) async fn list_memories(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<ListQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 空串守卫先于枚举解析（type/status 空串本就会被 from_str 拒绝，
    // 此处显式统一六参口径，错误消息直指空参数本身）
    for (name, v) in [
        ("type", &p.r#type),
        ("status", &p.status),
        ("scope", &p.scope),
        ("source", &p.source),
        ("since", &p.since),
        ("until", &p.until),
    ] {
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
    // source= 窄路径互斥守卫（M108）：与除 status 外的过滤参数
    // 不开放组合——组合语义未定，fail-closed 400
    if p.source.is_some() {
        for (name, present) in [
            ("type", p.r#type.is_some()),
            ("scope", p.scope.is_some()),
            ("tags", p.tags.is_some()),
            ("since", p.since.is_some()),
            ("until", p.until.is_some()),
            ("include_expired", p.include_expired.is_some()),
            ("pinned", p.pinned.is_some()),
        ] {
            if present {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": format!(
                            "parameter `source` cannot be combined with `{name}`"
                        )
                    })),
                )
                    .into_response();
            }
        }
    }
    // 带 scope= 按该 scope 精确判 reader；无 scope 跨库列表 =
    // 已认证门 + 行级可见谓词（见下方 list_memories_ranged 传 view 分流）。
    // scope 可带尾星前缀——纯星 400；reader 门按星剥离
    // 后的基 scope 判（前缀只扩候选，行级谓词照逐行判，两层正交）。
    let scope_sel = match p.scope.as_deref().map(ScopeSel::parse) {
        Some(Ok(sel)) => Some(sel),
        Some(Err(e)) => return error_response(anyhow::Error::new(e)),
        None => None,
    };
    let scope_base = scope_sel.as_ref().map(|sel| match sel {
        ScopeSel::Exact(s) => s.clone(),
        ScopeSel::Prefix(pfx) => pfx.clone(),
    });
    // `require_scope_reader` 列表化——list 面单值形态（wire 扩形只动
    // /api/search），单段列表与旧单值语义一致（零漂移）
    let scope_bases: Vec<String> = scope_base.into_iter().collect();
    if let Some(d) = require_scope_reader(&guard, &scope_bases) {
        return d.rest();
    }
    let type_ = match p.r#type.as_deref().map(MemoryType::from_str).transpose() {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let status = match p.status.as_deref().map(MemoryStatus::from_str).transpose() {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // since/until 时间区间（发生时间闭区间（缺值回落 `created_at`））——非法/无时区 →
    // Invalid → 400；None/None 折叠为 None（无谓词零漂移）
    let range = match TimeRange::parse_opt(p.since.as_deref(), p.until.as_deref()) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // 排序键（R7-I③ 白名单闭集；缺省 modified_at 降序零漂移）
    let order = match parse_order(p.order.as_deref()) {
        Ok(o) => o,
        Err(e) => return error_response(e),
    };
    let limit = u32::try_from(p.limit.unwrap_or(100).max(1)).unwrap_or(u32::MAX);
    let offset = u32::try_from(p.offset.unwrap_or(0)).unwrap_or(u32::MAX);
    let lt = Arc::clone(&st.lt);
    // （spec §12.9-1）跨库列表的行级可见谓词与
    // 发生时间区间同走 [`StoreBackend::list_memories_ranged`]（全部
    // 谓词 AND 下推进 SQL——LIMIT/OFFSET 分页窗口在过滤后的行集上取，
    // 分页精确）；超管/无鉴权 `scope_view()` → None 走全可见（谓词=全可见，
    // 行为零漂移）。显式 ACL 行覆盖 personal 默认私有（行>默认
    // ——谓词 IN 子句即覆盖路径）。
    let view = guard.scope_view();
    // tags 多值切分（逗号分段；空段/超 64 段 400——与
    // /api/search 的 type 同款严格式，M99）。切分先于 async 块
    // （块体类型是 Result，Response 早退须在外层）
    let tags_list = match crate::api::search::split_multi_param(p.tags.as_deref(), "tags") {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let res: anyhow::Result<(Vec<MemoryDto>, u64)> = async {
        // type/scope 列表形（单值 vec 同旧语义——REST 多值解析是
        // Task 2 的事，本处机械适配形态）。list 面 wire 不扩
        // （只动 /api/search），not_* 恒 None（零漂移）。
        // source= 走窄路径（M108）：前缀过滤 + view 行级谓词 + status
        // 下推进 SQL，分页窗口同在过滤后行集上取。
        // X-Total-Count（M113/R7-I②）：同过滤栈 COUNT（窗口/排序正交
        // ——source 窄路径也复用 count_memories_ranged 的 source 谓词）。
        let (mems, total) = if let Some(src) = p.source.as_deref() {
            let total = lt
                .store
                .count_memories_ranged(
                    None,
                    status.as_ref(),
                    None,
                    None,
                    None,
                    None,
                    view.as_ref(),
                    None,
                    false,
                    None,
                    Some(src),
                )
                .await?;
            let mems = lt
                .store
                .list_memories_by_source(src, view.as_ref(), status.as_ref(), limit, offset)
                .await?;
            (mems, total)
        } else {
            let type_list = type_.map(|t| vec![t]);
            let scope_list = p.scope.clone().map(|s| vec![s]);
            let total = lt
                .store
                .count_memories_ranged(
                    type_list.as_deref(),
                    status.as_ref(),
                    scope_list.as_deref(),
                    None,
                    None,
                    tags_list.as_deref(),
                    view.as_ref(),
                    range.as_ref(),
                    // 缺省滤 TTL 过期行；include_expired=true
                    // 显式含过期（SQL 下推——与列表同栈）
                    !p.include_expired.unwrap_or(false),
                    p.pinned,
                    None,
                )
                .await?;
            let mems = lt
                .store
                .list_memories_ranged(
                    type_list.as_deref(),
                    status.as_ref(),
                    scope_list.as_deref(),
                    None,
                    None,
                    tags_list.as_deref(),
                    view.as_ref(),
                    range.as_ref(),
                    // 缺省滤 TTL 过期行；include_expired=true
                    // 显式含过期（SQL 下推——分页窗口在过滤后行集上取）
                    !p.include_expired.unwrap_or(false),
                    p.pinned,
                    order,
                    limit,
                    offset,
                )
                .await?;
            (mems, total)
        };
        // 提案行的目标置顶标注：REST 审核面渲染「目标已置顶」的依据——
        // 目标行一次批取（无提案行零额外查询）；目标已删、或目标不在提案行
        // 的 scope（存量伪造行）都按 false；普通行不带键（skip None → wire
        // 零漂移）。
        let mut dtos: Vec<MemoryDto> = mems.iter().map(to_dto).collect();
        let target_ids: Vec<String> = mems
            .iter()
            .filter_map(|m| lingtai_types::model::proposal_kind_of(&m.sources).map(|(_, t)| t))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !target_ids.is_empty() {
            let targets: std::collections::HashMap<String, Memory> = lt
                .store
                .memories_by_ids(&target_ids)
                .await?
                .into_iter()
                .map(|m| (m.id.clone(), m))
                .collect();
            for (dto, m) in dtos.iter_mut().zip(mems.iter()) {
                if let Some((_, t)) = lingtai_types::model::proposal_kind_of(&m.sources) {
                    dto.proposal_target_pinned = Some(
                        targets
                            .get(&t)
                            .filter(|tgt| tgt.scope == m.scope)
                            .map(|tgt| tgt.pinned)
                            .unwrap_or(false),
                    );
                }
            }
        }
        // 两个随行键（同一份 guard 快照逐行算角色位；归档提案行逐行读一次版本链判
        // 已应用——这种行每页通常只有几条）：见 row_access
        for (dto, m) in dtos.iter_mut().zip(mems.iter()) {
            row_access::set_viewer_role(dto, &m.scope, &guard);
            row_access::set_proposal_applied(dto, m, &lt).await?;
        }
        Ok((dtos, total))
    }
    .await;
    match res {
        Ok((dtos, total)) => {
            let mut resp = (StatusCode::OK, Json(dtos)).into_response();
            resp.headers_mut()
                .insert("X-Total-Count", axum::http::HeaderValue::from(total));
            resp
        }
        Err(e) => error_response(e),
    }
}

/// POST /api/capture：采集事件/transcript。无 scope 的系统级写，
/// 门 = 本人 `personal:<user>` 的 writer（[`system_write_denied`]——owner
/// 默认 admin 即通，hooks/ingest 等 agent 链路零配置可用，显式降权行可
/// 封禁）；actor：有身份 `human:<user>`（events 审计），无鉴权 "agent"
/// （现状）。（spec §12.14）transcript 的 owner = 呈递
/// token 解析出的用户名（单 token 超管恒 "default"），未鉴权 `"default"`
/// （现状零漂移）；超管 / 无鉴权信任态可在 transcript payload 带 `owner`
/// 代他人写入（裁定见 [`super::transcripts::transcript_write_owner`]），
/// 其余请求的 owner 声明被忽略（客户端不可声明租户）。transcript
/// payload 可选 `at`（RFC3339）= 事件时间透传（自举回填时间保真——
/// 缺键仍服务端墙钟，既有调用面零漂移）。信任边界（T2 评审 F3）：at 与
/// content 同级信任锚（事件时刻只有客户端知道，墙钟只知捕获时刻）；当前
/// 单用户 localhost 自举形态 client == owner 无伪造面，多租户开放前应
/// 钳制远未来值（递延记档，见 direct.rs TranscriptPayload 注释）。
/// （spec 2026-11-28）transcript payload 可选 `untrusted`
/// （bool，缺省 false 零漂移）= 外部上下文标记——行照常落库（读面/
/// `lt:t:` 溯源照常），encode 门下推排除（不可信会话不进提炼）。
/// transcript payload 可选 `compact`（bool，缺省 false）= 压缩边界的采集：
/// 落库后留 dream 唤醒标记，提炼不等下一个定时轮。
/// 非 transcript 事件的 kind 不得落在服务端自有的事件域里（种类目录的
/// 域表，见 [`super::kind_catalog::reserved_capture_domain`]）——400 零
/// 写入，超管与无鉴权信任态同拒。kind 另受形态约束（非空、至多 128 个字符、
/// 不含空白与控制字符，见 [`super::kind_catalog::event_kind_problem`]；与
/// 订阅面的条目共用一个校验器），不合的同样 400 零写入。
pub(super) async fn capture(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Json(ev): Json<SessionCaptureEvent>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    if let Some(d) = system_write_denied(&guard) {
        return d.rest();
    }
    // kind 的形态约束（与订阅面的条目共用一个校验器）：带空白 / 控制字符、
    // 空串、超长的 kind 订阅面写不出来，采集了也没人能订——原样判、不 trim
    if let Some(problem) = super::kind_catalog::event_kind_problem(&ev.kind) {
        let msg = super::kind_catalog::invalid_capture_kind_msg(&ev.kind, problem);
        return error_response(anyhow::Error::new(CoreError::Invalid(msg)));
    }
    // 服务端自有的事件域不对采集面开放（writer 冒写的行会进审计、订阅
    // 与投递面）；`transcript` 无点，不在域表里
    if let Some(domain) = super::kind_catalog::reserved_capture_domain(&ev.kind) {
        let msg = super::kind_catalog::reserved_capture_kind_msg(&ev.kind, domain);
        tracing::warn!(kind_head = domain, reason = %msg,
            "reserved capture domain rejected");
        return error_response(anyhow::Error::new(CoreError::Invalid(msg)));
    }
    let actor = guard.actor().unwrap_or_else(|| "agent".into());
    // owner 声明只对 transcript 载荷有意义（events 的 payload 键不参与）
    let declared = (ev.kind == "transcript")
        .then(|| ev.payload.get("owner"))
        .flatten()
        .and_then(|v| v.as_str());
    let owner = match super::transcripts::transcript_write_owner(&guard, declared) {
        Ok(o) => o,
        Err(resp) => return *resp,
    };
    // 压缩边界的采集（payload.compact 严格布尔 true）：落库后留唤醒标记，
    // dream 调度循环取走即开一轮——不等下一个定时轮。采集与提炼可以不在
    // 同一进程，标记走库；旧 serve 忽略这个键，混用安全。
    let compact = ev.kind == "transcript"
        && ev
            .payload
            .get("compact")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
    let session_id = ev
        .payload
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    match capture_event(&st.lt, ev, &actor, &owner).await {
        Ok(()) => {
            if compact {
                let wake = ulid::Ulid::new().to_string();
                match st
                    .lt
                    .store
                    .set_dream_state(lingtai_dream::WAKE_KEY, &wake)
                    .await
                {
                    Ok(()) => tracing::debug!(
                        wake = %wake,
                        session_id = session_id.as_deref().unwrap_or(""),
                        "capture：压缩边界采集已落库，留 dream 唤醒标记"
                    ),
                    Err(e) => tracing::warn!(
                        error = %e,
                        "capture：写 dream 唤醒标记失败（下次定时轮兜底）"
                    ),
                }
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- 按 source 幂等落记忆的 upsert 端点（服务端 mtime 终审仲裁） ----

/// POST /api/memories/upsert-by-source：按 source 幂等落一条记忆
/// （`lingtai memory import` 的服务端落点）。
/// - sources 含该 source → 门面 `update`（保旧 status/confidence；title
///   缺省或空串同样保旧——T-B2，不得抹空；sources 并入；**tags 整体替换**
///   （请求给什么就是什么，缺省 = []）；旧行快照入版本链）——但先过两道
///   守卫（服务端 mtime 终审仲裁，
///   终审 Important-2：客户端列表窗口（LIST_LIMIT 截断）之外的条目会被盲推，
///   时间仲裁收归服务端权威，旧内容绝不覆盖较新条目）：
///   - body 与条目相同 → **no-op**（不 update、不 bump modified_at、不留版本）；
///   - 条目 modified_at > 请求 mtime 且内容不同 → **拒更新**
///     （`skipped_stale: true`，客户端据此 warn 并等服务端内容 pull 落盘）；
/// - 否则 → 门面 `add`（status=Active、confidence=0.6、sources=[该 source]）。
///
/// add/update 两条路径成功后内联 `embed_memory`（失败仅 warn 不阻断响应，
/// PATCH 同款；守卫跳过的两分支不重嵌）；actor：有身份 `human:<user>`
///，无鉴权态固定 "watch"（沿用历史线值——端点原由已移除的 watch 同步
/// 使用，线值不随命令移除而改，审计与版本链里同一来源只有一个名字）。
/// `mtime` 除参与仲裁外透传进版本链 reason 供溯源。
#[derive(Deserialize)]
pub(super) struct UpsertBySourceRequest {
    source: String,
    #[serde(default)]
    title: Option<String>,
    body: String,
    /// 缺省 episodic
    #[serde(default, rename = "type")]
    type_: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    mtime: f64,
    /// 可选 TTL——import（本家 mirror 格式）逃生舱读回
    /// 透传（additive 键：watch 客户端不传 = 既有行为零漂移）。语义同
    /// PATCH：传入即设（归一在 Lingtai 层单点）、不传保旧值。
    #[serde(default)]
    expires_at: Option<String>,
    /// （spec §三）可选到期触发——import（本家 mirror 格式）
    /// 逃生舱读回透传（additive 键：watch 客户端不传 = 既有行为零漂移，
    /// 语义同 expires_at——传入即设、不传保旧值）。归一已由 T4 收口
    /// （update 分支归本 handler、create 分支归 Lingtai::add
    /// 单点）；本家导出值已归一往返保形。
    #[serde(default)]
    trigger_at: Option<String>,
    /// 可选触发记账——仅本家导出还原面使用（fired 状态一并
    /// 还原，导入后不重复触发；fire 常规写入由存储层扫描独占，wire 不
    /// 暴露）。空串视同缺席（防裸 "" 落库后字典序恒 due 的伪触发）。
    #[serde(default)]
    fired_at: Option<String>,
    /// 业务发生时间（可选）——import（本家 mirror 格式）读回透传，语义同
    /// PATCH：传入即归一设值（空串 → 400）、不传保旧；只随 body 有变的请求
    /// 生效（同 body 的 no-op 早退在归一之前）。
    #[serde(default)]
    occurred_at: Option<String>,
    /// 置顶位（可选）——import（本家 mirror 格式）读回透传，语义同 PATCH：
    /// 传入即设、不传保旧。
    #[serde(default)]
    pinned: Option<bool>,
}

/// upsert 的分支结果（created/skipped 两个响应字段 + 是否需要重嵌的单点真源）。
enum UpsertAction {
    /// 新 source → add
    Created(lingtai_types::model::Memory),
    /// 既有条目 → update
    Updated(lingtai_types::model::Memory),
    /// 条目较新且内容不同 → 拒更新
    SkippedStale(lingtai_types::model::Memory),
    /// 内容相同 → no-op（防回环内容比对守门的服务端镜像）
    Unchanged(lingtai_types::model::Memory),
}

/// 条目 modified_at（RFC3339 UTC）→ epoch 秒；解析失败按 0（视为最旧——
/// 坏时间戳宁可放行更新也不误拒，与 watch 客户端 entry_epoch 同约定）。
fn rfc3339_epoch(s: &str) -> f64 {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.timestamp() as f64 + t.timestamp_subsec_nanos() as f64 / 1e9)
        .unwrap_or(0.0)
}

pub(super) async fn upsert_by_source(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<UpsertBySourceRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // source 是保留指针（lt: 命名空间）即拒，先于判存探测：探测按 source 前缀
    // 扫全库，不先拒会多出「某 source 上有没有别人的行」的探测旁路
    if is_reserved_pointer(&req.source) {
        return error_response(anyhow::Error::new(CoreError::Invalid(
            reserved_pointer_msg(&req.source),
        )));
    }
    // source 空白即拒：前缀扫描对空串命中全库
    if req.source.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "parameter `source` must not be empty" })),
        )
            .into_response();
    }
    let type_ = match MemoryType::from_str(req.type_.as_deref().unwrap_or("episodic")) {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let scope = req
        .scope
        .clone()
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| st.mcp.default_scope.clone());
    // 导入写入 = writer——目标 scope（body scope 或 default 回填）
    // 精确判（mtime 仲裁之外先过权限门：reader 探测 no-op/内容相同性
    // 也算越权——fail-closed）
    if let Some(d) = guard.denied(&scope, Role::Writer) {
        return d.rest();
    }
    let actor = guard.actor().unwrap_or_else(|| "watch".to_string());
    let lt = Arc::clone(&st.lt);
    // 判存：前缀扫描取完整候选行，按 sources **精确含**该 source 取首个命中
    // （前缀匹配，`file:a.md` 会误中 `file:a.md2`）。候选行走静默读——探测不触
    // 它们的 recency（stale 跳过与内容相同 no-op 同样不触）
    let existing = match lt.store.memories_by_source_prefix(&req.source).await {
        Ok(rows) => rows
            .into_iter()
            .find(|m| m.sources.iter().any(|s| s == &req.source)),
        Err(e) => return error_response(e),
    };
    // 目标 scope 与条目所在 scope 不同时，旧 scope 也
    // 须 writer——防 writer@目标库 以同 source 把他人 personal 库条目"接走"
    //（改写 + 迁库一步完成）；同 scope 时目标门已覆盖
    if let Some(old) = &existing
        && old.scope != scope
        && let Some(d) = guard.denied(&old.scope, Role::Writer)
    {
        return d.rest();
    }
    let res: anyhow::Result<UpsertAction> = async {
        match existing {
            Some(old) => {
                // 两道守卫（顺序：内容比对优先于时间仲裁）
                if old.body == req.body {
                    return Ok(UpsertAction::Unchanged(old));
                }
                if rfc3339_epoch(&old.modified_at) > req.mtime {
                    tracing::warn!(id = %old.id, push_mtime = req.mtime,
                        "upsert-by-source: entry newer than pushed mtime; \
                         keeping server version (skipped_stale)");
                    return Ok(UpsertAction::SkippedStale(old));
                }
                // 判存按 source 精确命中才算既有行，sources 原样沿用
                let sources = old.sources.clone();
                let merged = NewMemory {
                    type_,
                    scope,
                    // title 缺省（或空串）保旧值（T-B2 终审 Minor）：update
                    // 不得抹空既有标题——与 PATCH 的 or_else 保旧同款；
                    // tags 是**整体替换**语义（请求给什么就是什么，缺省 = []）
                    title: req
                        .title
                        .clone()
                        .filter(|t| !t.trim().is_empty())
                        .or_else(|| old.title.clone()),
                    body: req.body.clone(),
                    confidence: old.confidence,
                    status: old.status.clone(),
                    tags: req.tags.clone(),
                    sources,
                    // 传入即归一设值、不传保旧（PATCH 同款）
                    expires_at: match &req.expires_at {
                        Some(raw) => Some(lingtai_store::backend::normalize_expires_at(raw)?),
                        None => old.expires_at.clone(),
                    },
                    // import 逃生舱读回
                    //——传入即归一设值、不传保旧（expires_at 同款；watch
                    // push 不携两键 → 恒保旧值零漂移。空串视同缺席——防
                    // 裸 "" 落库后字典序恒 due 的伪触发）。fired_at 不联动
                    // 重置：本家导出成对携带（fire 仅在 trigger_at 非空时置
                    // fired_at），重置会破坏 fired 状态还原——「改 trigger_at
                    // 重置 fired_at」是 PATCH/memory_edit 内容编辑面口径
                    //（spec §三），非导入还原面（T2 审查顾虑②裁定）。
                    trigger_at: match req.trigger_at.as_deref().filter(|s| !s.trim().is_empty()) {
                        Some(raw) => Some(lingtai_store::backend::normalize_trigger_at(raw)?),
                        None => old.trigger_at.clone(),
                    },
                    fired_at: req
                        .fired_at
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| old.fired_at.clone()),
                    // 发生时间：传入即归一设值；不传传 None——store 层
                    // COALESCE 保旧（PATCH 同款，缺值行保持 NULL）
                    occurred_at: match &req.occurred_at {
                        Some(raw) => Some(lingtai_store::backend::normalize_occurred_at(raw)?),
                        None => None,
                    },
                    pinned: req.pinned,
                };
                let updated = lt
                    .update(
                        &old.id,
                        &merged,
                        &actor,
                        &lingtai_types::reasons::watch_upsert(req.mtime),
                    )
                    .await?;
                Ok(UpsertAction::Updated(updated))
            }
            None => {
                // 写入门禁（spec §12.8-3）：命中
                // `[governance] require_approval` 的新写入落 pending 进人工
                // 审核（watch push 是唯一现状直落 active 的写入面——本分支
                // 即门禁的功能落点）；未命中保持现状 active。update 分支与
                // PATCH 同属"编辑既有"（版本链可回滚），不设门。REST save /
                // MCP memory_add 经 DirectBackend 恒落 pending（既有审核队列
                // 语义），门禁对那两面天然满足。
                let status = if st.governance.requires_approval(&scope) {
                    MemoryStatus::Pending
                } else {
                    MemoryStatus::Active
                };
                let m = lt
                    .add(NewMemory {
                        type_,
                        scope,
                        title: req.title.clone(),
                        body: req.body.clone(),
                        confidence: 0.6,
                        status,
                        tags: req.tags.clone(),
                        sources: vec![req.source.clone()],
                        expires_at: req.expires_at.clone(),
                        // import 逃生舱读回透传
                        //（空串视同缺席——防裸 "" 落库后字典序恒 due 的
                        // 伪触发；fired 状态一并还原，导出侧成对导出）。
                        // 归一在 Lingtai::add 单点——update
                        // 分支归本 handler，create 分支归门面，两口同形）
                        trigger_at: req.trigger_at.clone().filter(|s| !s.trim().is_empty()),
                        fired_at: req.fired_at.clone().filter(|s| !s.trim().is_empty()),
                        occurred_at: req.occurred_at.clone(),
                        pinned: req.pinned,
                    })
                    .await?;
                Ok(UpsertAction::Created(m))
            }
        }
    }
    .await;
    match res {
        Ok(action) => {
            let (m, created, skipped_stale, embed) = match action {
                UpsertAction::Created(m) => (m, true, false, true),
                UpsertAction::Updated(m) => (m, false, false, true),
                // 守卫跳过的两分支内容未变，不重嵌
                UpsertAction::SkippedStale(m) => (m, false, true, false),
                UpsertAction::Unchanged(m) => (m, false, false, false),
            };
            if embed {
                // 落点与 PATCH/direct add 同款：内联 await 重嵌；
                // 失败仅 warn——upsert 永不因嵌入失败而失败
                if let Err(e) = st.lt.embed_memory(&m.id).await {
                    tracing::warn!(memory_id = %m.id, error = %e,
                        "embed after upsert-by-source failed; vector stale until next backfill");
                }
            }
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "id": m.id,
                    "created": created,
                    "skipped_stale": skipped_stale,
                    // 落点状态如实透出（门禁命中的新写入 = pending）——
                    // 只增键，watch 客户端按既有三键消费不受影响
                    "status": m.status.as_str(),
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize)]
pub(super) struct IndexQuery {
    scope: Option<String>,
    max_lines: Option<usize>,
}

/// GET /api/index：索引视图 = reader，scope 取参数或无参落点
/// （有身份 → 本人 `personal:<user>`；单 token/无鉴权 →
/// `personal:default` 既有口径）——按生效 scope 精确判。
pub(super) async fn index_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<IndexQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return d.rest();
    }
    let max_lines = p.max_lines.unwrap_or(200).max(1);
    let lt = Arc::clone(&st.lt);
    match lt.index_view(&scope, max_lines).await {
        Ok(md) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/markdown")],
            md,
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

// ---- （spec §六）GET /api/due 到期目录（消费闭环的注入数据面）----

/// GET /api/due 入参：`scope`（可选——尾星语法与 `/api/memories` 同
/// 口径）；`window_secs`（可选，缺省不限——未 ack 不出局；传值则按秒
/// 窗口，如 86400 = 24h。CLI `--due-window-secs` 缺省同义）。
#[derive(Deserialize)]
pub(super) struct DueQuery {
    scope: Option<String>,
    window_secs: Option<u64>,
}

/// GET /api/due（spec §六）：到期目录——已触发未 ack 行（缺省不限时间窗）
/// （[`StoreBackend::list_fired_triggers`]：`fired_at IS NOT NULL AND
/// fired_at > now-window AND trigger_at IS NOT NULL`——ack 双置 NULL 天然
/// 出局）的 `MemoryDto` 列表，fired_at 升序（最老先呈现）。消费面 =
/// CLI `lingtai due`（hooks session-start 第三段注入）经
/// RestBackend 中继本路由——目录行渲染在 mcp `render_due_catalog`
/// 客户端单源（skill 目录同范式：本路由出 JSON 行）。
///
/// 门沿 [`list_memories`]（同源）：scope 在场按段基判
/// reader（前缀只扩候选集，门口径不放松）；**行级可见谓词 view
/// 在场即无条件叠加**（内存后滤——与 `/api/memories` 的 SQL 视图谓词、
/// `/api/search` 的检索管线两层正交的既有形态对齐：scope 过滤与行级
/// 视图独立执行，ACL 精确行授根不放宽子树可见性；due 行稀疏，逐行
/// [`ScopeView::is_visible`] 成本可忽略）。`LIMIT` 截断在行过滤前
/// （不可见行填满上限时可见行可能被截——病态堆积边缘，记档于
/// [`DUE_CATALOG_LIMIT`] 注）。now 服务端墙钟（stats handler /
/// due_sched tick 同形态）。
pub(super) async fn due_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<DueQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 空串守卫（严格式——scope 单参口径同 list_memories：过滤参数
    // 只有省略一种免过滤形态）
    if p.scope.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "parameter `scope` must not be empty; omit it to disable the filter"
            })),
        )
            .into_response();
    }
    let scope_sel = match p.scope.as_deref().map(ScopeSel::parse) {
        Some(Ok(sel)) => Some(sel),
        Some(Err(e)) => return error_response(anyhow::Error::new(e)),
        None => None,
    };
    let scope_bases: Vec<String> = scope_sel
        .as_ref()
        .map(|sel| match sel {
            ScopeSel::Exact(s) => s.clone(),
            ScopeSel::Prefix(pfx) => pfx.clone(),
        })
        .into_iter()
        .collect();
    if let Some(d) = require_scope_reader(&guard, &scope_bases) {
        return d.rest();
    }
    let window = p
        .window_secs
        .unwrap_or(lingtai_store::backend::DUE_WINDOW_UNBOUNDED);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let view = guard.scope_view();
    let lt = Arc::clone(&st.lt);
    let res = lt
        .store
        .list_fired_triggers(
            &now,
            window,
            p.scope.as_deref(),
            lingtai_store::backend::DUE_CATALOG_LIMIT,
        )
        .await;
    match res {
        Ok(rows) => {
            // 行级可见谓词（内存后滤）：view 在场即**无条件**叠加——与
            // /api/memories、/api/search 两先例同语义（T7 fix1 F-1：scope
            // 过滤与行级视图两层正交，前缀段只扩候选集，ACL 精确行授根
            // 不放宽子树可见性；超管/无鉴权 view None 全可见零漂移）
            let rows = match &view {
                Some(v) => rows
                    .into_iter()
                    .filter(|m| v.is_visible(&m.scope))
                    .collect::<Vec<_>>(),
                None => rows,
            };
            (
                StatusCode::OK,
                Json(rows.iter().map(to_dto).collect::<Vec<_>>()),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

/// scope facet 窗宽上限（M113/R7-I①）：防病态多 scope 面撑爆
/// 下拉（facet 源从可见数据取，超管全库面即上限兜底）。
const SCOPE_FACET_LIMIT: u32 = 200;

/// GET /api/scope-facets：用户可见 scope 去重清单（M113/R7-I① 列表
/// scope 筛选 facet——业界 filter dropdown 从**可见数据**取 facet，而非
/// 超管门的全库 scope_meta）。门 = 已认证（同 GET /api/memories 无
/// scope 面）：超管/无鉴权 `scope_view()` None = 全可见；普通用户 =
/// 行级可见谓词下推（不可见 scope 不入候选）。字典序升序截
/// [`SCOPE_FACET_LIMIT`] 行。
///
/// `meta` 随清单带回**可见范围的显示名**（稀疏对象：scope → `{name}`）
/// ——`personal:<user>` 取用户姓名、`team:` / `project:` 取档位行显示名；
/// 未设名称的范围不入（界面回落代码段）。只覆盖调用者可见的 scope，
/// 不可见范围的用户姓名不外泄。
pub(super) async fn scope_facets(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let view = guard.scope_view();
    let scopes = match st
        .lt
        .store
        .distinct_scopes(view.as_ref(), SCOPE_FACET_LIMIT)
        .await
    {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    match scope_display_names(&st, &scopes).await {
        Ok(meta) => (
            StatusCode::OK,
            Json(serde_json::json!({ "scopes": scopes, "meta": meta })),
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

/// 可见 scope 的显示名解析（[`scope_facets`] 的 `meta` 面）：只对入参
/// scopes 解析——用户表 / 档位表各读一次全量（治理域规模），姓名 /
/// 名称为空白的不入。范围名解析失败不该拖垮清单（名称是装饰），
/// 故由调用方选择降级：此处回 Err，端点整体 500（与清单同源失败同
/// 命运，避免「有清单没名字」的半残帧）。
async fn scope_display_names(
    st: &Arc<AppState>,
    scopes: &[String],
) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    use lingtai_store::backend::StoreBackend;
    let needs_users = scopes.iter().any(|s| s.starts_with("personal:"));
    let needs_meta = scopes
        .iter()
        .any(|s| s.starts_with("team:") || s.starts_with("project:"));
    let mut out = serde_json::Map::new();
    if needs_users {
        for u in StoreBackend::list_users(&*st.lt.store).await? {
            if let Some(name) = u
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                && scopes.contains(&format!("personal:{}", u.username))
            {
                out.insert(
                    format!("personal:{}", u.username),
                    serde_json::json!({ "name": name }),
                );
            }
        }
    }
    if needs_meta {
        for m in StoreBackend::list_scope_meta(&*st.lt.store).await? {
            if let Some(name) = m.name.as_deref().map(str::trim).filter(|n| !n.is_empty())
                && scopes.contains(&m.scope)
            {
                out.insert(m.scope.clone(), serde_json::json!({ "name": name }));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造仅 scope 不同的最小 Memory（预取判定只消费 scope）。
    fn mem_in(scope: &str) -> Memory {
        Memory {
            id: "01TEST".into(),
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: None,
            body: "x".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: "2026-01-01T00:00:00Z".into(),
            modified_at: "2026-01-01T00:00:00Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: "2026-01-01T00:00:00Z".into(),
            pinned: false,
        }
    }

    /// 预取三分支（T3 评审 Minor 1：fail-open → fail-closed）：
    /// Ok(Some) 按条目 scope 判定；Ok(None) 放行（缺 id 走原 404/200 []
    /// 语义）；**Err → Err（500）**——权限执行面不得因存储读失败跳过检查。
    #[tokio::test]
    async fn prefetch_denied_three_branches_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // bob（非超管，无 ACL 行）：personal:alice 默认 None、team:x 默认 reader
        let guard = ScopeGuard::for_identity(
            &lt,
            Some(AuthContext {
                user: "bob".into(),
                is_super: false,
            }),
        )
        .await
        .unwrap();

        // Ok(Some) + 权限不足 → Some(Denial)（越权面照判）
        let d = prefetch_denied(Ok(Some(mem_in("personal:alice"))), &guard, Role::Reader)
            .unwrap()
            .expect("bob 对 personal:alice 无行应拒");
        assert_eq!(d.scope, "personal:alice");

        // Ok(Some) + 权限足够（team:x 默认 reader）→ None（放行）
        assert!(
            prefetch_denied(Ok(Some(mem_in("team:x"))), &guard, Role::Reader)
                .unwrap()
                .is_none()
        );

        // Ok(None)（缺 id）→ None 放行（404/200 [] 语义在原路径保持）
        assert!(
            prefetch_denied(Ok(None), &guard, Role::Admin)
                .unwrap()
                .is_none()
        );

        // Err → Err：fail-closed（fail-open 时此处会 Ok(None) 跳过检查）
        let res = prefetch_denied(
            Err(anyhow::anyhow!("store read failed")),
            &guard,
            Role::Admin,
        );
        assert!(res.is_err(), "预取读失败必须 fail-closed（Err → 500）");
    }
    /// 批量失败项的结构化 `code` 按 `CoreError` 变体映射，`error` 原文照旧带出；
    /// 认不出的（非 `CoreError`）与存储故障两变体都落 `error`（兜底）。
    #[test]
    fn batch_failure_code_by_variant() {
        fn code(e: anyhow::Error) -> String {
            batch_failure("01TEST", &e)["code"]
                .as_str()
                .unwrap()
                .to_string()
        }
        let cases = [
            (CoreError::NotFound("memory x".into()), "not_found"),
            (CoreError::Invalid("bad".into()), "invalid"),
            (
                CoreError::IllegalTransition("no".into()),
                "illegal_transition",
            ),
            (CoreError::Stale("changed".into()), "stale"),
            (CoreError::Db("disk".into()), "error"),
            (CoreError::Io(std::io::Error::other("disk io")), "error"),
        ];
        for (e, want) in cases {
            assert_eq!(code(e.into()), want);
        }
        let other = batch_failure("01TEST", &anyhow::anyhow!("disk io error"));
        assert_eq!(other["code"].as_str(), Some("error"));
        assert_eq!(
            (
                other["ok"].as_bool(),
                other["id"].as_str(),
                other["error"].as_str()
            ),
            (Some(false), Some("01TEST"), Some("disk io error"))
        );
    }
}
