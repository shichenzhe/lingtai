use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lingtai_dream::encode::DEFAULT_OWNER;
use lingtai_types::model::{CoreError, HandoffRecord, HandoffStatus, NewHandoff};
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::{error_response, user_mgmt_actor};

// ---- M46：交接单 REST 面（建单/列表/详情；状态机转移端点由 Task 4 接） ----

/// 交接单 wire 形态（M46）：`HandoffRecord` → JSON。note/docs/
/// memory_snapshots/session_refs 是透传 JSON 值（store 原样往返），
/// 静态 struct 反而失真——组装式 `serde_json::Value`（`TranscriptDto`
/// 的组合同先例）。两个变体：
/// - [`HandoffDto::of_record`] 详情全量（docs/memory_snapshots 原文整附）
///   ——Task 4 状态机转移响应同款消费；
/// - [`HandoffDto::of_record_list`] 列表瘦身——docs/memory_snapshots
///   全文不出现，以 `docs_count`/`memory_count` 计数键替代（列表面不拖
///   全文；断言面 `body`/`content` 键随数组整体缺席）。
pub(crate) struct HandoffDto;

/// 计数键（列表瘦身）：JSON 数组的元素数；非数组形态（脏行防御）计 0。
fn json_len(v: &serde_json::Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

impl HandoffDto {
    /// 两变体公共字段（身份四元组 + note/session_refs 透传 + 状态机
    /// 时间戳；docs/memory_snapshots 由变体各自决定全文或计数）。
    fn base(r: &HandoffRecord) -> serde_json::Value {
        serde_json::json!({
            "id": r.id,
            "from_user": r.from_user,
            "from_machine": r.from_machine,
            "from_agent": r.from_agent,
            "to_user": r.to_user,
            "to_machine": r.to_machine,
            "to_agent": r.to_agent,
            "note": r.note,
            "session_refs": r.session_refs,
            "parent_handoff_id": r.parent_handoff_id,
            "status": r.status.as_str(),
            "created_at": r.created_at,
            "accepted_at": r.accepted_at,
            "closed_at": r.closed_at,
        })
    }

    /// 详情全量（M46）：docs/memory_snapshots 原文整附。`declined`
    /// additive 键由 [`handoff_detail`] 自 events 回查后注入（建单/转移
    /// 响应不附——Task 4 的响应形态自理）。
    pub(crate) fn of_record(r: &HandoffRecord) -> serde_json::Value {
        let mut v = Self::base(r);
        v["docs"] = r.docs.clone();
        v["memory_snapshots"] = r.memory_snapshots.clone();
        v
    }

    /// 列表瘦身变体（M46）：docs/memory_snapshots 数组整体缺席，
    /// `docs_count`/`memory_count` 计数键替代。
    pub(crate) fn of_record_list(r: &HandoffRecord) -> serde_json::Value {
        let mut v = Self::base(r);
        v["docs_count"] = serde_json::json!(json_len(&r.docs));
        v["memory_count"] = serde_json::json!(json_len(&r.memory_snapshots));
        v
    }
}

/// 404（无行 / 越权同文案同码，M18 行级口径——越权 ≠ 不存在，存在性
/// 不泄露；transcript_not_found 先例）。
fn handoff_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("handoff {id} not found") })),
    )
        .into_response()
}

/// 详情 `declined` additive 键的事件 kind（M46）：Task 4 状态机端点
/// 拒收时落库（本 task 只读回查——事件未落 → 响应键 null）。
pub(crate) const HANDOFF_DECLINED_EVENT: &str = "handoff.declined";

/// `handoff.declined` 回查窗口（[`StoreBackend::list_events_by_kind`]
/// 限窗，新→旧扫描）：store 无按 payload.id 的窄查询，加一个需动两
/// 后端+等价套——复用按 kind 的既有读取面是简者（200 条窗口对拒收
/// 事件密度是宽裕上限，首条 payload.id 命中即该单最近一次拒收）。
const HANDOFF_DECLINED_SCAN: u32 = 200;

/// 最近一条该单的拒收事件 → `{reason, at}`（M46 详情 additive 键）：
/// events 表按 kind 取最近 [`HANDOFF_DECLINED_SCAN`] 条
/// （`at DESC, id ASC`），首个 `payload.id == 单 id` 的事件（各单只看
/// 自己的；kind 不同 / payload.id 不同的事件不入）。payload 缺 reason
/// 键的历史事件按缺键容忍（reason → null）。
pub(crate) async fn handoff_declined(
    st: &Arc<AppState>,
    id: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    let events = st
        .lt
        .store
        .list_events_by_kind(HANDOFF_DECLINED_EVENT, HANDOFF_DECLINED_SCAN)
        .await?;
    Ok(events
        .into_iter()
        .find(|ev| ev.payload.get("id").and_then(serde_json::Value::as_str) == Some(id))
        .map(|ev| {
            serde_json::json!({
                "reason": ev
                    .payload
                    .get("reason")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "at": ev.at,
            })
        }))
}

/// POST /api/handoffs 建单入参（M46）：`from_user` **不在形态里**——
/// 服务端强制 = 请求者（capture 的 owner 忽略先例：body 同名字段静默
/// 忽略，客户端不可声明租户）；`from_machine`/`from_agent` 由 body
/// 显式给（发起侧机器/代理标注是客户端自述，服务端不自动填）。四个
/// JSON 列缺位 → Null → store 写入校验拒绝（[`CoreError::Invalid`] →
/// 400，文案指路）；`to_user` 缺位 → 空串 → store 身份非空校验拒
/// （400，错误形态统一走 [`error_response`] JSON）。
#[derive(Deserialize)]
pub(super) struct HandoffCreateRequest {
    #[serde(default)]
    from_machine: Option<String>,
    #[serde(default)]
    from_agent: Option<String>,
    #[serde(default)]
    to_user: Option<String>,
    #[serde(default)]
    to_machine: Option<String>,
    #[serde(default)]
    to_agent: Option<String>,
    #[serde(default)]
    note: serde_json::Value,
    #[serde(default)]
    docs: serde_json::Value,
    #[serde(default)]
    memory_snapshots: serde_json::Value,
    #[serde(default)]
    session_refs: serde_json::Value,
    /// 续交链父单（悬空引用 store 建单面拒绝 → 400）。
    #[serde(default)]
    parent_handoff_id: Option<String>,
}

/// `POST /api/handoffs`（M46）：建交接单。身份沿 M18 身份链
/// （token 用户名；未鉴权/无鉴权模式恒 [`DEFAULT_OWNER`]，与
/// transcript_view 同源）；from_user 强制 = 请求者。store 写入校验
/// （同工作位 / note 四键齐 / docs 与 session_refs 形态 / parent 在场）
/// 未过 → [`CoreError::Invalid`] → 400。审计事件 `handoff.created`
/// 随建单成功落库（payload 标识三件套；失败仅 warn——主写已提交，
/// [`audit_handoff_event`]）。201 + 详情全量 DTO。
pub(super) async fn handoff_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<HandoffCreateRequest>,
) -> Response {
    let me = auth
        .as_ref()
        .map(|Extension(ctx)| ctx.user.clone())
        .unwrap_or_else(|| DEFAULT_OWNER.to_string());
    let nh = NewHandoff {
        from_user: me,
        from_machine: req.from_machine,
        from_agent: req.from_agent,
        to_user: req.to_user.unwrap_or_default(),
        to_machine: req.to_machine,
        to_agent: req.to_agent,
        note: req.note,
        docs: req.docs,
        memory_snapshots: req.memory_snapshots,
        session_refs: req.session_refs,
        parent_handoff_id: req.parent_handoff_id,
    };
    match st.lt.store.create_handoff(&nh).await {
        Ok(rec) => {
            let actor = user_mgmt_actor(&auth, &headers);
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_CREATED,
                &actor,
                handoff_event_payload(&rec),
            )
            .await;
            (StatusCode::CREATED, Json(HandoffDto::of_record(&rec))).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// GET /api/handoffs 查询参数（M46）。
#[derive(Deserialize)]
pub(super) struct HandoffListQuery {
    /// `in`（收件箱，to_user=me）/ `out`（发件箱，from_user=me）/
    /// `all`（两向并集，缺省）——非法值 400（serve 分支前统一校验，超管
    /// 分支同口径不再静默忽略）；超管全量形态下合法值不参与过滤
    /// （list_handoffs_all 无 user 维度）。
    #[serde(default)]
    direction: Option<String>,
    /// 逗号分隔多值状态过滤（缺省 `pending,accepted`——两态是"在手
    /// 工作集"的口径；done/cancelled 要显式要）。未知值 → 400。
    #[serde(default)]
    status: Option<String>,
}

/// `?status=` 逗号多值解析（M46）：缺省/空值 → `pending,accepted`；
/// 空白段跳过；未知值 → [`CoreError::Invalid`]（400，四态白名单指路）。
fn parse_handoff_statuses(spec: Option<&str>) -> Result<Vec<HandoffStatus>, CoreError> {
    let Some(spec) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(vec![HandoffStatus::Pending, HandoffStatus::Accepted]);
    };
    spec.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            HandoffStatus::parse(s).ok_or_else(|| {
                CoreError::Invalid(format!(
                    "status {s:?} 非法（pending | accepted | done | cancelled，逗号分隔多值）"
                ))
            })
        })
        .collect()
}

/// `GET /api/handoffs`（M46）：交接单列表。**己方单** = `from_user==me
/// OR to_user==me`（direction 过滤方向；缺省 all）；**超管**
/// （[`AuthContext`] 的 `is_super`——users 面先例，DB `is_admin` 进身份
/// 时已归一）走 `list_handoffs_all` 全量（合法 direction 值不参与过滤，
/// 但非法值不再被静默忽略）；无鉴权信任态同超管全量（`management_denied`
/// 的 None 放行同源）。响应 = 瘦身 DTO 数组（[`HandoffDto::of_record_list`]
/// ——全文以计数键替代），确定性排序 `created_at DESC, id ASC`（store 面）。
pub(super) async fn handoff_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<HandoffListQuery>,
) -> Response {
    let statuses = match parse_handoff_statuses(q.status.as_deref()) {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let direction = q
        .direction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    // direction 校验统一（一处 match，分支前）：超管/信任态分支此前经
    // list_handoffs_all 静默忽略非法值——收口为非法一律 400（store
    // list_handoffs 的同款校验仍在，双后端直连防御不变；文案同源）。
    let direction = match direction {
        "in" | "out" | "all" => direction,
        other => {
            return error_response(anyhow::Error::new(CoreError::Invalid(format!(
                "list_handoffs direction {other:?} 非法（in | out | all）"
            ))));
        }
    };
    let result = match auth.as_deref() {
        // 无鉴权信任态 / 超管 → 全量（DAO 无 user 维度，合法 direction
        // 值不参与过滤）
        None | Some(AuthContext { is_super: true, .. }) => {
            st.lt.store.list_handoffs_all(&statuses).await
        }
        Some(ctx) => {
            st.lt
                .store
                .list_handoffs(&ctx.user, direction, &statuses)
                .await
        }
    };
    match result {
        Ok(rows) => {
            let dtos: Vec<serde_json::Value> =
                rows.iter().map(HandoffDto::of_record_list).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `GET /api/handoffs/{id}`（M46）：交接单详情。**from/to/超管可读**
/// （`from_user==me OR to_user==me OR is_super`；无鉴权信任态同超管）；
/// 越权 404 与无行同文案同码（存在性不泄露，transcript_not_found 先例
/// ——M18 行级口径）。响应 = 全量 DTO（[`HandoffDto::of_record`]，docs/
/// memory_snapshots 原文整附）+ additive 键 `declined`：自 events 回查
/// 最近一条 `handoff.declined` 且 payload.id==该单的事件（`{reason, at}`
/// 或 null——见 [`handoff_declined`]）。读面损坏 JSON（历史脏行）→
/// [`CoreError::Invalid`] → 400（R-M46-3-1 二次探）。
pub(super) async fn handoff_detail(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let (me, is_super) = match auth {
        Some(Extension(ctx)) => (ctx.user, ctx.is_super),
        None => (DEFAULT_OWNER.to_string(), true),
    };
    match st.lt.store.get_handoff(&id).await {
        Ok(Some(rec)) if is_super || rec.from_user == me || rec.to_user == me => {
            let mut dto = HandoffDto::of_record(&rec);
            match handoff_declined(&st, &id).await {
                Ok(d) => dto["declined"] = d.unwrap_or(serde_json::Value::Null),
                Err(e) => return error_response(e),
            }
            (StatusCode::OK, Json(dto)).into_response()
        }
        // 无行 / 越权（from/to/超管门槛不过）→ 同 404，不区分不泄漏
        Ok(_) => handoff_not_found(&id),
        Err(e) => error_response(e),
    }
}

// ---- M46 Task 4：交接单动作端点（accept/done/cancel/redirect/decline）+ 审计 ----

/// handoff.* 审计事件 kind（六类）：沿 user.* 事件先例——payload 只含
/// 标识不含快照内容（note/docs/memory_snapshots 不进事件）；declined 的
/// kind 常量沿用详情回查处的 [`HANDOFF_DECLINED_EVENT`]（同一字面量）。
const HANDOFF_EVENT_CREATED: &str = "handoff.created";
pub(crate) const HANDOFF_EVENT_ACCEPTED: &str = "handoff.accepted";
pub(crate) const HANDOFF_EVENT_DONE: &str = "handoff.done";
pub(crate) const HANDOFF_EVENT_CANCELLED: &str = "handoff.cancelled";
pub(crate) const HANDOFF_EVENT_REDIRECTED: &str = "handoff.redirected";

/// 409（动作面状态机冲突）：**手动构造**，不走 [`error_response`] 的
/// `CoreError::Invalid`→400 通用表——动作端点的 Invalid 语义是"与当前
/// 资源状态冲突"（重复 accept / 终态再动 / redirect 目标形态非法），按
/// 状态机冲突统一判 409。
fn handoff_conflict(msg: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

/// 403（已认证且可见，但不持该动作角色）：与 404 分明——可见性门已过
/// （from/to/超管可读），存在性已暴露，无需同文案遮蔽；仅缺角色。
fn handoff_forbidden(msg: String) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

/// 动作端点 store 调用失败映射：`NotFound` → 404（越权/无行同文案——
/// 存在性不泄露）；`Invalid` → 409（[`handoff_conflict`]——状态机冲突
/// 语义覆盖 400 通用表）；其余走 [`error_response`] 通用表。
fn handoff_action_store_err(id: &str, e: anyhow::Error) -> Response {
    match e.downcast_ref::<CoreError>() {
        Some(CoreError::NotFound(_)) => handoff_not_found(id),
        Some(CoreError::Invalid(msg)) => handoff_conflict(msg),
        _ => error_response(e),
    }
}

/// 动作端点公共前置：身份解析（无鉴权信任态同超管——[`handoff_detail`]
/// 同源）+ 读行 + **可见性门**（非 from/to/超管 → 404 与无行同文案，
/// 存在性不泄露）+ actor（R-M9-5 口径：有身份 `human:<user>`，信任态
/// `x-lingtai-actor` 头 / `human:anonymous`——[`user_mgmt_actor`]）。
/// 返回（行, me, is_super, actor）或已成形错误响应。
pub(crate) async fn handoff_action_ctx(
    st: &Arc<AppState>,
    auth: &Option<Extension<AuthContext>>,
    headers: &HeaderMap,
    id: &str,
) -> Result<(HandoffRecord, String, bool, String), Response> {
    let (me, is_super) = match auth {
        Some(Extension(ctx)) => (ctx.user.clone(), ctx.is_super),
        None => (DEFAULT_OWNER.to_string(), true),
    };
    let rec = match st.lt.store.get_handoff(id).await {
        Ok(Some(r)) => r,
        Ok(None) => return Err(handoff_not_found(id)),
        Err(e) => return Err(error_response(e)),
    };
    if !(is_super || rec.from_user == me || rec.to_user == me) {
        return Err(handoff_not_found(id));
    }
    let actor = user_mgmt_actor(auth, headers);
    Ok((rec, me, is_super, actor))
}

/// handoff.* 审计事件落库（失败仅 warn 不阻断——[`audit_user_event`] 同
/// 款审计旁路：store 主写已提交，事件可回补；唯一例外 decline——事件是
/// 其全部写面，见 [`handoff_decline`] 内注）。
pub(crate) async fn audit_handoff_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    payload: serde_json::Value,
) {
    let e = lingtai_types::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_store::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "handoff 审计事件落库失败（主操作已提交）");
    }
}

/// handoff 动作公共 payload 键：标识三件套（id/from_user/to_user）——
/// redirected 另附 old_to/new_to、declined 另附 reason，均不含快照内容。
pub(crate) fn handoff_event_payload(rec: &HandoffRecord) -> serde_json::Value {
    serde_json::json!({
        "id": rec.id,
        "from_user": rec.from_user,
        "to_user": rec.to_user,
    })
}

/// `POST /api/handoffs/{id}/accept`：受赠人接手。**仅 to**（from/超管
/// 非 to → 403）；仅 pending（重复 accept / 终态再动 → store 状态机拒
/// → 409）。审计 `handoff.accepted`。200 + 全量 DTO。
pub(super) async fn handoff_accept(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (rec, me, _is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if rec.to_user != me {
        return handoff_forbidden(format!("handoff {id}: accept 仅受赠人（to_user）可操作"));
    }
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Accepted, &actor)
        .await
    {
        Ok(updated) => {
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_ACCEPTED,
                &actor,
                handoff_event_payload(&updated),
            )
            .await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// `POST /api/handoffs/{id}/done`：完成收权。**to|from|超管 三方均可**
/// （可见性门即角色门——能看见这单的三方就是收权的相关方，越权者已在
/// [`handoff_action_ctx`] 落 404）；仅当前 accepted（pending/终态 →
/// store 状态机拒 → 409）。审计 `handoff.done`。200 + 全量 DTO。
pub(super) async fn handoff_done(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (_rec, _me, _is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Done, &actor)
        .await
    {
        Ok(updated) => {
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_DONE,
                &actor,
                handoff_event_payload(&updated),
            )
            .await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// `POST /api/handoffs/{id}/cancel`：撤单。**from|超管**（to 无撤单权
/// → 403）；pending/accepted 任意在手游态可撤；**幂等**：已 cancelled
/// → 204 空体（不重复落事件）；done 是终态（状态机无 done→cancelled
/// 转移）→ store 拒 → 409。审计 `handoff.cancelled`。
pub(super) async fn handoff_cancel(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (rec, me, is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !(is_super || rec.from_user == me) {
        return handoff_forbidden(format!(
            "handoff {id}: cancel 仅发起人（from_user）或超管可操作"
        ));
    }
    // 幂等：已 cancelled → 204 空体（重复撤单不重复落审计事件）
    if rec.status == HandoffStatus::Cancelled {
        return StatusCode::NO_CONTENT.into_response();
    }
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Cancelled, &actor)
        .await
    {
        Ok(updated) => {
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_CANCELLED,
                &actor,
                handoff_event_payload(&updated),
            )
            .await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// POST /api/handoffs/{id}/redirect 请求体：`to_user` 必填。username
/// 形态白名单**serve 侧前置校验**（R-M46-4-1：[`auth::valid_username`]
/// 形态错 → 400 [`error_response`] 通用表，在调 store 之前——修正"缺
/// to_user 键 400 / 键在形态坏 409"的内部不一致，body 输入问题统一
/// 400；store 侧 [`StoreBackend::redirect_handoff`] 白名单保留为防御
/// 纵深）。
#[derive(Deserialize)]
struct HandoffRedirectRequest {
    to_user: String,
}

/// POST /api/handoffs/{id}/decline 请求体：`reason` 可缺省（缺键 →
/// payload reason=null）可空串——均落事件。
#[derive(Deserialize)]
struct HandoffDeclineRequest {
    #[serde(default)]
    reason: Option<String>,
}

/// 动作端点 body 解析（**授权门之后**的显式解析，不用 Json 提取器）：
/// 提取器在授权判定前拒绝（缺字段/坏 JSON → 422），越权者会凭 body
/// 形态差异拿到独立响应面——行级口径（越权 404 与无行同义）要求授权
/// 先行，故走 `Bytes` + 手工解析：越权一律先落 404，body 只对过门的
/// 人生效。坏 JSON / 缺必填键 → [`CoreError::Invalid`]（调用方输入
/// 问题，调用方经 [`error_response`] 转 400 统一 JSON 形态）。
fn handoff_body_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, CoreError> {
    serde_json::from_slice(body)
        .map_err(|e| CoreError::Invalid(format!("请求体 JSON 解析失败：{e}")))
}

/// `POST /api/handoffs/{id}/redirect`：改派受赠人。**pending 态
/// from|超管、accepted 态仅超管**（受赠人已开工，改派是管理动作，from
/// 不再单方可改 → 403）；终态（done/cancelled）对任何可见方都不可行 →
/// 409（状态冲突优先于角色判定——store 同文案拒）。改写 to_user 并清空
/// to_machine/to_agent（原受赠人的机器/代理提示对新受赠人不再成立，
/// store 侧已实现）。审计 `handoff.redirected`（old_to/new_to）。
///
/// R-M46-4-2：期望态 CAS——store `redirect_handoff` 按**授权判定所读
/// 状态**（`rec.status`）条件 UPDATE（`AND status = expect`）：授权读值
/// 与写时状态不符（并发 accept 翻态后 from 绕过"accepted 仅超管"授权
/// 窗 / 并发改派翻态）→ 0 行命中 → `Invalid` → 409，客户端重读重判。
/// `old_to` 沿授权读值（CAS 保证读时状态 = 写时状态；同态并发改派的
/// old_to 漂移面由"改派不改状态、事件记录授权所见值"口径兜底——事件
/// 轨迹不失真的实现简者）。
/// 目标 username 形态**serve 侧前置校验**（R-M46-4-1）→ 形态错 400。
pub(super) async fn handoff_redirect(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let (rec, me, is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let authorized = match rec.status {
        HandoffStatus::Pending => is_super || rec.from_user == me,
        HandoffStatus::Accepted => is_super,
        HandoffStatus::Done | HandoffStatus::Cancelled => false,
    };
    if !authorized {
        return match rec.status {
            // 终态：动作对谁都不可行——状态冲突 409 优先于角色 403
            HandoffStatus::Done | HandoffStatus::Cancelled => handoff_conflict(&format!(
                "handoff {id} 已终态（{}），不可 redirect（仅 pending/accepted）",
                rec.status.as_str()
            )),
            _ => handoff_forbidden(format!(
                "handoff {id}: redirect pending 态 = 发起人或超管、accepted 态仅超管"
            )),
        };
    }
    // 授权门全过才解析 body（越权者拿 404，body 形态差异无响应面）
    let req: HandoffRedirectRequest = match handoff_body_json(&body) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // R-M46-4-1：目标 username 形态 serve 侧前置校验（调 store 之前）——
    // body 输入问题 → 400 通用表（与缺 to_user 键 400 同形态，消除
    // "键在形态坏走 409"的动作面内部不一致）
    if !crate::auth::valid_username(&req.to_user) {
        return error_response(anyhow::Error::new(CoreError::Invalid(format!(
            "redirect 目标 username {:?} 非法：须匹配白名单 \
             ^[a-z0-9][a-z0-9_-]{{0,31}}$（小写字母/数字开头，可含连字符与下划线，至多 32 字符）",
            req.to_user
        ))));
    }
    let old_to = rec.to_user.clone();
    // 期望态 = 授权判定所读状态（pending-redirect / accepted-redirect 各
    // 传对应期望态）——store 条件 UPDATE CAS 收口并发翻态竞窗
    match st
        .lt
        .store
        .redirect_handoff(&id, &req.to_user, rec.status, &actor)
        .await
    {
        Ok(updated) => {
            let mut payload = handoff_event_payload(&updated);
            payload["old_to"] = serde_json::json!(old_to);
            payload["new_to"] = serde_json::json!(updated.to_user);
            audit_handoff_event(&st, HANDOFF_EVENT_REDIRECTED, &actor, payload).await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// `POST /api/handoffs/{id}/decline`：受赠人拒收。**仅 to 且 pending**
/// （from/超管非 to → 403；非 pending → 409——decline 只配待接手态）；
/// 单**保持 pending**（拒收是表态不改状态：受赠人不接手，发起人可改派
/// 或撤单）。审计 `handoff.declined`（含 reason）——详情 `declined`
/// additive 键即回查本事件（[`handoff_declined`]）。
///
/// 与其余四动作的审计旁路口径不同：decline 无 store 状态转移，**事件即
/// 本动作的全部写面**——落库失败 → 500（动作未生效，客户端可见可重试），
/// 不做 warn 放行（静默丢拒收等于动作假成功）。body 可整体缺席（空体 =
/// reason 缺省 null；[`handoff_body_json`] 授权门后解析）。
pub(super) async fn handoff_decline(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let (rec, me, _is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if rec.to_user != me {
        return handoff_forbidden(format!("handoff {id}: decline 仅受赠人（to_user）可操作"));
    }
    if rec.status != HandoffStatus::Pending {
        return handoff_conflict(&format!(
            "handoff {id} 非 pending（当前 {}），decline 仅配 pending",
            rec.status.as_str()
        ));
    }
    // 授权门全过才解析 body；空体（全空白）容忍 = reason 缺省 null
    let req = if body.iter().all(|b| b.is_ascii_whitespace()) {
        HandoffDeclineRequest { reason: None }
    } else {
        match handoff_body_json::<HandoffDeclineRequest>(&body) {
            Ok(r) => r,
            Err(e) => return error_response(anyhow::Error::new(e)),
        }
    };
    let mut payload = handoff_event_payload(&rec);
    payload["reason"] = serde_json::json!(req.reason);
    let e = lingtai_types::model::NewEvent {
        kind: HANDOFF_DECLINED_EVENT.to_string(),
        actor: actor.to_string(),
        payload,
    };
    match lingtai_store::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        Ok(_) => (StatusCode::OK, Json(HandoffDto::of_record(&rec))).into_response(),
        Err(err) => error_response(err),
    }
}
