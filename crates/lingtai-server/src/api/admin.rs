use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lingtai_store::backend::{Role, Visibility};
use lingtai_types::model::CoreError;
use serde::Deserialize;

use crate::AppState;
use crate::auth::{
    AuthContext, acl_management_denied, audit_management_denied, scope_meta_management_denied,
    team_management_denied,
};
use lingtai_memory::chain_has_applied_snapshot;

use super::team_project::{invalid_request, scope_name_validate, scope_note_validate};
use super::{error_response, guard_of, system_write_denied, user_mgmt_actor};

// ---- 向量回填端点（服务端持有 embedder；CLI `lingtai embed` 消费） ----

/// backfill 缺省批量（与 CLI `lingtai embed --batch` 缺省一致）。
const BACKFILL_DEFAULT_BATCH: usize = 32;

/// 另一次回填在本进程内在飞时的 409 文案（协议层英文，`error` 键）。
const BACKFILL_BUSY: &str = "embed backfill already running";

/// POST /api/admin/embed-backfill[?batch=N]：补齐缺失向量并重算掉队的向量行
/// （记忆与会话段，幂等），响应 `{"embedded": n, "errors": m, "stale": s,
/// "skipped": k, "segments_embedded": a, "segment_errors": b, "backoff": c,
/// "aborted": bool}`（`aborted`：本轮没跑完——系统性失败短路或连续失败刹车，余下的行
/// 没试）。未配置 `[llm.embedding]` 时全 0。
/// `force=true` 为强制重嵌一步（换嵌入模型后重算已有向量）：每步至多
/// `batch` 条，响应另带 `cursor`——原样回传即从本步之后续跑，`null` = 全库
/// 完成；`cursor` 只与 `force` 搭配（单独出现 400）。
/// 同一进程同一时刻只跑一次回填：另一次在飞时非 `force` 答 409
/// `embed backfill already running`；`force` 答 200 且带 `"busy": true`
/// 与原样回传的 `cursor`（客户端等一拍再续跑同一游标）。非 `force` 是手动
/// 触发：先清引擎的毒行退避账（`SearchEngine::reset_backoff`），毒行这一回就重试。
/// （embed=writer 裁定）：无 scope 的全库回填以本人
/// `personal:<user>` 判 writer（[`system_write_denied`]）。
#[derive(Deserialize)]
pub(super) struct BackfillQuery {
    batch: Option<usize>,
    force: Option<bool>,
    cursor: Option<String>,
}

pub(super) async fn embed_backfill(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<BackfillQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    if let Some(d) = system_write_denied(&guard) {
        return d.rest();
    }
    let batch = p.batch.unwrap_or(BACKFILL_DEFAULT_BATCH).max(1);
    let cursor = p.cursor.filter(|c| !c.trim().is_empty());
    let body = if p.force.unwrap_or(false) {
        match st.lt.reembed_step(batch, cursor.as_deref()).await {
            Ok(step) => {
                let mut body = serde_json::json!({
                    "embedded": step.report.embedded,
                    "errors": step.report.errors,
                    "stale": step.report.stale,
                    "skipped": step.report.skipped,
                    "segments_embedded": step.report.segments_embedded,
                    "segment_errors": step.report.segment_errors,
                    "backoff": step.report.backoff,
                    "aborted": step.report.aborted,
                    "cursor": step.cursor,
                });
                // 另一次回填在飞：200 + `busy`（游标已原样回传），客户端等一拍续跑
                if step.report.busy {
                    body["busy"] = serde_json::Value::Bool(true);
                }
                body
            }
            Err(e) => return error_response(e),
        }
    } else {
        if cursor.is_some() {
            return invalid_request("cursor requires force=true".into());
        }
        // 人的显式动作：先清毒行退避账（与 `--force` 不退避同源）；调度器那条路照旧退避
        st.lt.search.reset_backoff();
        match st.lt.backfill_embeddings(batch).await {
            Ok(rep) if rep.busy => {
                return error_response(CoreError::Stale(BACKFILL_BUSY.into()).into());
            }
            Ok(rep) => serde_json::json!({
                "embedded": rep.embedded,
                "errors": rep.errors,
                "stale": rep.stale,
                "skipped": rep.skipped,
                "segments_embedded": rep.segments_embedded,
                "segment_errors": rep.segment_errors,
                "backoff": rep.backoff,
                "aborted": rep.aborted,
            }),
            Err(e) => return error_response(e),
        }
    };
    (StatusCode::OK, Json(body)).into_response()
}

// ---- 存量自检端点（超管只读；CLI `lingtai doctor` 的显示行消费） ----

/// 存量自检每页枚举的待审行数（offset 窗口逐页走）。
const INTEGRITY_PAGE: u32 = 500;
/// 存量自检最多枚举的待审行数：扫满之后待审行还没完 → 响应带 `truncated: true`。
const INTEGRITY_SCAN_CAP: u32 = 10_000;

/// `GET /api/admin/integrity`：回到待审的已应用提案行（pending、带提案指针、链上有应用
/// 归档快照——批准必被拒的存量）的 id 列表（升序），门同 `/api/audit`；经窄视图逐页读
/// 待审行、带指针的逐行读链（不扩 store 契约）。响应 `{revived_applied_proposals, checked_at[, truncated]}`。
pub(super) async fn integrity(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = audit_management_denied(auth.as_deref()) {
        return denied;
    }
    match revived_applied_proposals(&st.lt.store).await {
        Ok((ids, truncated)) => {
            let mut body = serde_json::json!({
                "revived_applied_proposals": ids,
                "checked_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            });
            if truncated {
                body["truncated"] = serde_json::Value::Bool(true);
            }
            (StatusCode::OK, Json(body)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// 存量扫描：逐页枚举全库待审行，带提案指针的（[`proposal_kind_of`] 有值）读版本链判
/// 应用归档快照（判定单点 [`chain_has_applied_snapshot`]）；返回（id 升序，是否没扫完——
/// 扫满 [`INTEGRITY_SCAN_CAP`] 后再探一行定 truncated，恰在上限的待审行集算扫完）。
async fn revived_applied_proposals(
    backend: &Arc<dyn lingtai_store::backend::StoreBackend>,
) -> anyhow::Result<(Vec<String>, bool)> {
    use lingtai_types::model::{MemoryStatus, proposal_kind_of};
    let store = lingtai_store::Store::from_arc(Arc::clone(backend));
    let pending = MemoryStatus::Pending;
    // 非快照读：offset 分页走的是 `modified_at DESC, id ASC` 的活序，扫描期间待审集合一变
    // （新行落到前面、已扫过的行被改而回到顶部）后面各页的起点会落回上一页——id 收进
    // BTreeSet 去重；反过来，有待审行在扫到它之前离开集合时可能漏报，存量以重跑为准
    // （不扩 store 契约就没有快照读，如实记）。
    let mut offset = 0u32;
    let mut revived = std::collections::BTreeSet::new();
    loop {
        let page = store
            .memories()
            .list_memories(
                None,
                Some(&pending),
                None,
                None,
                None,
                INTEGRITY_PAGE,
                offset,
            )
            .await?;
        let full = page.len() == INTEGRITY_PAGE as usize;
        for m in &page {
            if proposal_kind_of(&m.sources).is_some()
                && chain_has_applied_snapshot(&store.compliance().list_versions(&m.id).await?)
            {
                revived.insert(m.id.clone());
            }
        }
        if !full {
            return Ok((revived.into_iter().collect(), false));
        }
        offset += INTEGRITY_PAGE;
        if offset >= INTEGRITY_SCAN_CAP {
            let more = !store
                .memories()
                .list_memories(None, Some(&pending), None, None, None, 1, offset)
                .await?
                .is_empty();
            return Ok((revived.into_iter().collect(), more));
        }
    }
}

// ---- scope ACL 管理端点（仅超管） ----

/// ACL 行 wire 形态（字段序 scope/user/role，与 UI 表格同源）。
#[derive(serde::Serialize)]
struct AclDto {
    scope: String,
    user: String,
    role: &'static str,
}

/// GET /api/acl：全量 ACL 行（`(scope, user)` 升序）。
pub(super) async fn acl_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_acl().await {
        Ok(rows) => {
            let dtos: Vec<AclDto> = rows
                .iter()
                .map(|r| AclDto {
                    scope: r.scope.clone(),
                    user: r.user.clone(),
                    role: r.role.as_str(),
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// ACL 写入入参归一校验（REST PUT 与 UI set 表单共用）：trim + 非空 +
/// scope 不含逗号 + username 白名单 + role 解析；用户可读错误消息
/// （REST 400 体 / UI 横幅同源）。
pub(crate) fn acl_set_validate(
    scope: &str,
    user: &str,
    role: &str,
) -> Result<(String, String, Role), String> {
    let scope = scope.trim().to_string();
    let user = user.trim().to_string();
    if scope.is_empty() {
        return Err("acl scope 不能为空".to_string());
    }
    if scope.contains(',') {
        return Err(format!(
            "acl scope {scope:?} 非法：不得含逗号（scope= 过滤按逗号切分，\
             带逗号的 scope 永远命中不了）"
        ));
    }
    if user.is_empty() {
        return Err("acl user 不能为空".to_string());
    }
    if !crate::auth::valid_username(&user) {
        return Err(format!(
            "acl user {user:?} 非法：须匹配白名单 ^[a-z0-9][a-z0-9_-]{{0,31}}$\
             （与 users 表 username 同口径）"
        ));
    }
    let role = Role::from_str(role.trim()).map_err(|e| e.to_string())?;
    Ok((scope, user, role))
}

/// PUT /api/acl/{scope}：body `{user, role}`——同 `(scope, user)` UPSERT
/// 覆盖（校验见 [`acl_set_validate`]）。
#[derive(Deserialize)]
pub(super) struct PutAclRequest {
    user: String,
    role: String,
}

pub(super) async fn acl_put(
    State(st): State<Arc<AppState>>,
    Path(scope): Path<String>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<PutAclRequest>,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    let (scope, user, role) = match acl_set_validate(&scope, &req.user, &req.role) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    match st.lt.store.set_acl(&scope, &user, role).await {
        Ok(()) => (
            StatusCode::OK,
            Json(AclDto {
                scope,
                user,
                role: role.as_str(),
            }),
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

/// DELETE /api/acl/{scope}?user=：删行；行不存在同 204（幂等）。
#[derive(Deserialize)]
pub(super) struct AclDeleteQuery {
    user: String,
}

pub(super) async fn acl_delete(
    State(st): State<Arc<AppState>>,
    Path(scope): Path<String>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<AclDeleteQuery>,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    let user = q.user.trim().to_string();
    if user.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "acl user must not be empty" })),
        )
            .into_response();
    }
    match st.lt.store.delete_acl(&scope, &user).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

// ---- （spec Part C）project_team 归属管理端点（仅超管，/api/acl 同款门） ----

/// project_team 审计事件两类（actor=请求者身份；payload 含 project/team，
/// 不含凭证）。
pub(crate) const PROJECT_TEAM_EVENT_SET: &str = "project.team.set";
pub(crate) const PROJECT_TEAM_EVENT_DELETE: &str = "project.team.delete";

/// project_team 行 wire 形态（字段序 project/team/created_at/modified_at，
/// 与 DAO 行同源）。
#[derive(serde::Serialize)]
struct ProjectTeamDto {
    project: String,
    team: String,
    created_at: String,
    modified_at: String,
}

/// 归属写入入参归一校验（沿 [`acl_set_validate`] 形态）：project slug
/// （非空/无冒号/无逗号/≤64 chars）+ team 两段 `team:<name>`（name 非空
/// ≤64、无逗号）；用户可读错误消息（REST 400 体同源）。
pub(crate) fn project_team_validate(project: &str, team: &str) -> Result<(String, String), String> {
    let p = project.trim().to_string();
    if p.is_empty() || p.contains(':') || p.contains(',') || p.chars().count() > 64 {
        return Err(format!(
            "project {project:?} 非法：非空/无冒号/无逗号/≤64 chars（slug）"
        ));
    }
    let t = team.trim().to_string();
    let segs: Vec<&str> = t.split(':').collect();
    if segs.len() != 2 || segs[0] != "team" || segs[1].is_empty() || segs[1].chars().count() > 64 {
        return Err(format!("team {team:?} 非法：须为两段 team:<name> 形态"));
    }
    if t.contains(',') {
        return Err(format!(
            "team {team:?} 非法：name 不得含逗号（scope= 过滤按逗号切分，\
             带逗号的 scope 永远命中不了）"
        ));
    }
    Ok((p, t))
}

/// GET /api/project-team：全量归属行（`project` 升序，DAO 同序直传）。
pub(super) async fn project_team_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_project_team().await {
        Ok(rows) => {
            let dtos: Vec<ProjectTeamDto> = rows
                .iter()
                .map(|r| ProjectTeamDto {
                    project: r.project.clone(),
                    team: r.team.clone(),
                    created_at: r.created_at.clone(),
                    modified_at: r.modified_at.clone(),
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// PUT /api/project-team/{project} body `{team}`：UPSERT 后回读行 DTO
/// （DAO 写入返回 `()`，`created_at`/`modified_at` 库内定——回读取实，
/// users 管理面 200 行回显同语义）；审计 `project.team.set`。
#[derive(Deserialize)]
pub(super) struct PutProjectTeamRequest {
    team: String,
}

pub(super) async fn project_team_put(
    State(st): State<Arc<AppState>>,
    Path(project): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<PutProjectTeamRequest>,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    let (project, team) = match project_team_validate(&project, &req.team) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // 天花板收口点 3（spec §4）：挂/改映射前双侧校验，两侧均取库内
    // 现值（project 无行 = internal 缺省），违例 409 列明细，不静默改写：
    // ①既有映射全量扫（库面倒挂存量防御——brief 收口口径）；
    // ②目标对直判——新映射不在库面，①扫不到，是 spec「目标 team private 且
    //   该 project 档位更开放 → 409」的唯一防线（PF-1 教义：不变式在每个
    //   可能破坏它的写入点收口）。
    // DAO 的 project 是裸 slug，override/查表统一 project:{slug} 全形与
    // scope_meta 行对齐（[`ceiling_violations`] 同口径）。
    let proj_scope = format!("project:{project}");
    let metas = match st.lt.store.list_scope_meta().await {
        Ok(m) => m,
        Err(e) => return error_response(e),
    };
    let vis_of = |scope: &str| {
        metas
            .iter()
            .find(|m| m.scope == scope)
            .map(|m| m.visibility)
            .unwrap_or(Visibility::Internal)
    };
    let (pv, tv) = (vis_of(&proj_scope), vis_of(&team));
    let mut violations =
        match ceiling_violations(&st, Some((&proj_scope, pv)), Some((&team, tv))).await {
            Ok(vs) => vs,
            Err(e) => return error_response(e),
        };
    // 目标对违例且未被①点名（既有映射重挂场景①已列）时补入
    if pv.more_open_than(&tv) && !violations.iter().any(|(p, t)| p == &project && t == &team) {
        violations.push((project.clone(), team.clone()));
    }
    if !violations.is_empty() {
        return ceiling_too_open(&violations);
    }
    match st.lt.store.set_project_team(&project, &team).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 audit_user_event）
            let actor = user_mgmt_actor(&auth, &headers);
            audit_project_team_event(&st, PROJECT_TEAM_EVENT_SET, &actor, &project, Some(&team))
                .await;
            // 回读组装响应（UPSERT 刚落行，list 必含该 project）
            let row = st
                .lt
                .store
                .list_project_team()
                .await
                .ok()
                .and_then(|rows| rows.into_iter().find(|r| r.project == project));
            match row {
                Some(r) => (
                    StatusCode::OK,
                    Json(ProjectTeamDto {
                        project: r.project,
                        team: r.team,
                        created_at: r.created_at,
                        modified_at: r.modified_at,
                    }),
                )
                    .into_response(),
                None => error_response(anyhow::anyhow!(
                    "project_team 行回读缺失（写入刚成功）：{project}"
                )),
            }
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/project-team/{project}：删行；行不存在同 204（幂等，与
/// acl_delete 同口径）；审计 `project.team.delete`。
pub(super) async fn project_team_delete(
    State(st): State<Arc<AppState>>,
    Path(project): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    let project = project.trim().to_string();
    match st.lt.store.delete_project_team(&project).await {
        Ok(()) => {
            let actor = user_mgmt_actor(&auth, &headers);
            audit_project_team_event(&st, PROJECT_TEAM_EVENT_DELETE, &actor, &project, None).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

/// project_team 审计事件落库（payload：set `{project, team}` / delete
/// `{project}`；失败仅 warn 不阻断管理操作——[`audit_user_event`] 同款
/// 审计旁路口径）。REST 三端点与 UI /project-team 页共用。
pub(crate) async fn audit_project_team_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    project: &str,
    team: Option<&str>,
) {
    let payload = match team {
        Some(t) => serde_json::json!({ "project": project, "team": t }),
        None => serde_json::json!({ "project": project }),
    };
    let e = lingtai_types::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_store::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "project_team 审计事件落库失败（主操作已提交）");
    }
}

// ---- （spec §5）团队成员管理端点（仅超管，/api/acl 同款门） ----

/// team_members 审计事件三类（actor=请求者身份；payload 最小化含 team/user
/// ——added/changed 另带 role，removed 不带——行已删，无角色可记）。
pub(crate) const TEAM_EVENT_MEMBER_ADDED: &str = "team.member_added";
pub(crate) const TEAM_EVENT_MEMBER_REMOVED: &str = "team.member_removed";
pub(crate) const TEAM_EVENT_MEMBER_ROLE_CHANGED: &str = "team.member_role_changed";

/// 团队根 wire 形态（GET /api/teams 聚合行）。
#[derive(serde::Serialize)]
pub(super) struct TeamSummaryDto {
    pub(super) team: String,
    /// 显示名（scope_meta.name；NULL = 未设，界面回落代码段）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) note: Option<String>,
    pub(super) members: usize,
    pub(super) visibility: &'static str, // scope_meta 缺行 = internal（缺省档）
    /// 档位行的修改时间；只有成员行、没有档位行的团队为空。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) modified_at: Option<String>,
}

impl TeamSummaryDto {
    /// 由三份快照行组装（根 + 档位行 + 本人根成员行）；缺档位行的
    /// name/note 为 None、档位回 internal 缺省。
    pub(super) fn new(
        root: &str,
        meta: Option<&lingtai_store::backend::ScopeMetaRow>,
        member_count: usize,
    ) -> Self {
        Self {
            team: root.to_string(),
            name: meta.and_then(|m| m.name.clone()),
            note: meta.and_then(|m| m.note.clone()),
            members: member_count,
            visibility: meta.map_or("internal", |m| m.visibility.as_str()),
            modified_at: meta.map(|m| m.modified_at.clone()),
        }
    }
}

/// team_members 行 wire 形态（字段序 team/user/role/created_at/modified_at，
/// 与 DAO 行同源）。
#[derive(serde::Serialize)]
struct TeamMemberDto {
    team: String,
    user: String,
    role: &'static str,
    created_at: String,
    modified_at: String,
}

/// team_members 写入入参归一校验（沿 [`acl_set_validate`] 形态）：team 全形
/// 两段 `team:<name>` + name/user 走 username 白名单同口径 + role 解析；
/// 用户可读错误消息（REST 400 体同源）。
///
/// **写侧白名单是 `personal:alice` 形态成员行的唯一防线**（硬性要求）：
/// role_for 第三层成员通道不做前缀校验——若放过非 `team:` 前缀的成员行，
/// 成员默认会在 personal 判主前命中他人 personal 子树（越权）。team 根名
/// 白名单与 user 名同口径（[`crate::auth::valid_username`]）——白名单禁
/// `%`（通配符）与冒号；`_` 合法——子树匹配走 substr 字节序等值（非
/// LIKE），通配符语义不适用（与 personal 通道同口径）。
pub(crate) fn team_member_validate(
    team: &str,
    user: &str,
    role: &str,
) -> Result<(String, String, Role), String> {
    let t = team.trim().to_string();
    if !t.starts_with("team:")
        || !crate::auth::valid_username(t.strip_prefix("team:").unwrap_or(""))
    {
        return Err(format!(
            "team {team:?} 非法：team:<name> 两段根，name 走 \
             ^[a-z0-9][a-z0-9_-]{{0,31}}$ 白名单"
        ));
    }
    let u = user.trim().to_string();
    if !crate::auth::valid_username(&u) {
        return Err(format!(
            "user {user:?} 非法：走 ^[a-z0-9][a-z0-9_-]{{0,31}}$ 白名单"
        ));
    }
    let r = Role::from_str(role.trim()).map_err(|e| e.to_string())?;
    Ok((t, u, r))
}

/// team_members 审计事件落库（payload `{team, user[, role]}`；失败仅 warn
/// 不阻断管理操作——[`audit_project_team_event`] 同款审计旁路口径）。REST
/// PUT/DELETE 端点共用。
pub(crate) async fn audit_team_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    team: &str,
    user: &str,
    role: Option<&str>,
) {
    let mut payload = serde_json::json!({ "team": team, "user": user });
    if let Some(r) = role {
        payload["role"] = serde_json::json!(r);
    }
    let e = lingtai_types::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_store::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "team 审计事件落库失败（主操作已提交）");
    }
}

/// GET /api/teams：团队根聚合（team_members 成员行 ∪ scope_meta 的 `team:`
/// 根，distinct 升序）；name/note/visibility 取 scope_meta 档位行（缺行 =
/// 未设名称 / internal 缺省档），members = 该根成员行数。`project:` 根不
/// 属于团队面，不进本列表。
pub(super) async fn teams_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    match (
        st.lt.store.list_team_members().await,
        st.lt.store.list_scope_meta().await,
    ) {
        (Ok(members), Ok(metas)) => {
            // 根集合：成员行根 ∪ scope_meta 的 team: 根（member DAO 行
            // 已是两段全形，白名单收口见 team_member_validate）
            let mut roots: Vec<String> = members.iter().map(|r| r.team.clone()).collect();
            roots.extend(
                metas
                    .iter()
                    .map(|m| m.scope.clone())
                    .filter(|s| s.starts_with("team:")),
            );
            roots.sort();
            roots.dedup();
            let dtos: Vec<TeamSummaryDto> = roots
                .iter()
                .map(|root| {
                    TeamSummaryDto::new(
                        root,
                        metas.iter().find(|m| &m.scope == root),
                        members.iter().filter(|r| &r.team == root).count(),
                    )
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        (Err(e), _) | (_, Err(e)) => error_response(e),
    }
}

/// GET /api/teams/{team}/members：单团队成员行（DAO `(team, user)` 升序，
/// 同序直传——project_team_list 先例）；team 不做白名单校验（纯读面，任意
/// 形态查不到行 = 空列表）。
pub(super) async fn team_members_list(
    State(st): State<Arc<AppState>>,
    Path(team): Path<String>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_team_members().await {
        Ok(rows) => {
            let dtos: Vec<TeamMemberDto> = rows
                .iter()
                .filter(|r| r.team == team)
                .map(|r| TeamMemberDto {
                    team: r.team.clone(),
                    user: r.user.clone(),
                    role: r.role.as_str(),
                    created_at: r.created_at.clone(),
                    modified_at: r.modified_at.clone(),
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// PUT /api/teams/{team}/members/{user} body `{role}`：UPSERT 成员行后 200
/// 回读行 DTO（`created_at`/`modified_at` 库内定——回读取实，
/// project_team_put 同语义）；审计 added/changed 二分判定用**写前**
/// `list_team_members()` 查一次——同 `(team, user)` 既有行 =
/// `member_role_changed`，否则 `member_added`。
#[derive(Deserialize)]
pub(super) struct PutTeamMemberRequest {
    role: String,
}

pub(super) async fn team_member_put(
    State(st): State<Arc<AppState>>,
    Path((team, user)): Path<(String, String)>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<PutTeamMemberRequest>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    let (team, user, role) = match team_member_validate(&team, &user, &req.role) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // 写前查一次：既有行 → 角色变更，否则新增（审计事件二分判定）
    let existed = matches!(
        st.lt.store.list_team_members().await,
        Ok(rows) if rows.iter().any(|r| r.team == team && r.user == user)
    );
    let role_str = role.as_str(); // upsert 按值消费 Role，审计串先取
    match st.lt.store.upsert_team_member(&team, &user, role).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 audit_user_event）
            let actor = user_mgmt_actor(&auth, &headers);
            let kind = if existed {
                TEAM_EVENT_MEMBER_ROLE_CHANGED
            } else {
                TEAM_EVENT_MEMBER_ADDED
            };
            audit_team_event(&st, kind, &actor, &team, &user, Some(role_str)).await;
            // 回读组装响应（UPSERT 刚落行，list 必含该 (team, user)）
            let row = st
                .lt
                .store
                .list_team_members()
                .await
                .ok()
                .and_then(|rows| rows.into_iter().find(|r| r.team == team && r.user == user));
            match row {
                Some(r) => (
                    StatusCode::OK,
                    Json(TeamMemberDto {
                        team: r.team,
                        user: r.user,
                        role: r.role.as_str(),
                        created_at: r.created_at,
                        modified_at: r.modified_at,
                    }),
                )
                    .into_response(),
                None => error_response(anyhow::anyhow!(
                    "team_members 行回读缺失（写入刚成功）：{team}/{user}"
                )),
            }
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/teams/{team}/members/{user}：删行；行不存在同 204（幂等，
/// acl_delete/project_team_delete 同口径——Ok 即审计 `team.member_removed`）。
pub(super) async fn team_member_delete(
    State(st): State<Arc<AppState>>,
    Path((team, user)): Path<(String, String)>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    let (team, user) = (team.trim().to_string(), user.trim().to_string());
    match st.lt.store.delete_team_member(&team, &user).await {
        Ok(()) => {
            let actor = user_mgmt_actor(&auth, &headers);
            audit_team_event(&st, TEAM_EVENT_MEMBER_REMOVED, &actor, &team, &user, None).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- （spec §4/§5）scope_meta 档位端点 + 天花板四收口（仅超管） ----

/// scope_meta 审计事件（actor=请求者身份；payload 最小化 {scope, visibility}——
/// spec §5 口径，team.* 事件同型）。
pub(crate) const SCOPE_META_EVENT_VISIBILITY_CHANGED: &str = "scope_meta.visibility_changed";

/// scope_meta 写入校验：两段根形态 + team/project 前缀 + name 白名单；
/// personal:* 拒绝（400）——personal 私有语义独立不可改档（spec §4）。
/// name 白名单即通配符禁令：`%` 非法（通配符）——子树匹配走 substr 字节序
/// 等值（T6 修复轮，spec §2.2），通配符语义不适用（与成员通道同口径）；
/// `_` 合法。硬性要求：Private 行若存三段 scope，
/// `two_seg_root` 比对会静默失效——故此处 enforce 两段根全形。
pub(crate) fn scope_meta_validate(
    scope: &str,
    visibility: &str,
) -> Result<(String, Visibility), String> {
    let s = scope.trim().to_string();
    if s.starts_with("personal:") {
        return Err(format!(
            "scope {scope:?} 非法：personal scope 不参与档位(spec §4)"
        ));
    }
    let segs: Vec<&str> = s.split(':').collect();
    if segs.len() != 2
        || segs.iter().any(|x| x.is_empty())
        || (segs[0] != "team" && segs[0] != "project")
        || !segs[1]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        || segs[1].is_empty()
        || segs[1].chars().count() > 31
    {
        return Err(format!(
            "scope {scope:?} 非法：须为两段根 team:<name> / project:<slug>"
        ));
    }
    let v = Visibility::parse(visibility)
        .map_err(|_| format!("visibility {visibility:?} 非法 (allowed: private | internal)"))?;
    Ok((s, v))
}

/// 天花板违例判定（spec §4）：对每个相关映射，project 侧
/// 生效档位 > team 侧生效档位 → 违例。override 传 Some((scope, 目标档))
/// 表示该侧以目标档替换现值（None = 库内现值；缺行 = internal 缺省）。
///
/// 违例元组沿 DAO 行原样回传（project 为裸 slug，team 为两段全形）——409
/// 明细与 /api/project-team 管理面同一身份口径。比对注意：DAO 的
/// [`lingtai_store::backend::ProjectTeamRow`] project 是裸 slug，而
/// scope_meta 行与 override scope 是两段全形——查表与 override 匹配前统一
/// `project:{slug}` 全形（brief 原稿直接以 m.project 查 metas，裸 slug 永不
/// 命中 = 四收口静默失效 + 私有 team 恒误报，计划缺陷；行契约为准）。
/// `pub(crate)`：REST 四收口端点之外，UI 面同判复用（Task 8 `/teams` meta
/// 表单 + `/project-team/set` 绕过面收口——UI 写点与 REST 同套判定）。
pub(crate) async fn ceiling_violations(
    st: &Arc<AppState>,
    project_override: Option<(&str, Visibility)>,
    team_override: Option<(&str, Visibility)>,
) -> anyhow::Result<Vec<(String, String)>> {
    use lingtai_store::backend::StoreBackend;
    let maps = StoreBackend::list_project_team(&*st.lt.store).await?;
    let metas = StoreBackend::list_scope_meta(&*st.lt.store).await?;
    let vis = |scope: &str| {
        metas
            .iter()
            .find(|m| m.scope == scope)
            .map(|m| m.visibility)
            .unwrap_or(Visibility::Internal)
    };
    let mut out = Vec::new();
    for m in maps {
        let proj_scope = format!("project:{}", m.project);
        let pv = match &project_override {
            Some((s, v)) if *s == proj_scope => *v,
            _ => vis(&proj_scope),
        };
        let tv = match &team_override {
            Some((s, v)) if *s == m.team => *v,
            _ => vis(&m.team),
        };
        if pv.more_open_than(&tv) {
            out.push((m.project, m.team));
        }
    }
    Ok(out)
}

/// 天花板 409 响应体（spec §4：违规 409 + 响应体列违例明细，不级联、
/// 不静默改写——violations 逐项 {project, team}）。
pub(super) fn ceiling_too_open(violations: &[(String, String)]) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
            "code": "conflict",
            "violations": violations.iter().map(|(p, t)| serde_json::json!({"project": p, "team": t})).collect::<Vec<_>>(),
        })),
    )
        .into_response()
}

/// scope_meta 行 wire 形态（GET /api/scope-meta 清单行；字段序
/// scope/visibility）。
#[derive(serde::Serialize)]
struct ScopeMetaDto {
    scope: String,
    visibility: &'static str,
    /// scope 显示名（项目/团队人读名称；NULL = 未设，界面回落代码段）。
    name: Option<String>,
    /// scope 备注（项目/团队人读说明；NULL = 无）。
    note: Option<String>,
}

/// GET /api/scope-meta：全量档位行（scope 升序，DAO 同序直传——
/// project_team_list 同款）。
pub(super) async fn scope_meta_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = scope_meta_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_scope_meta().await {
        Ok(rows) => {
            let dtos: Vec<ScopeMetaDto> = rows
                .iter()
                .map(|r| ScopeMetaDto {
                    scope: r.scope.clone(),
                    visibility: r.visibility.as_str(),
                    name: r.name.clone(),
                    note: r.note.clone(),
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// PUT /api/scope-meta/{scope} body `{visibility[, name][, note]}`：设档
/// ——spec §4 收口点 1（`project:*` 调档查映射 team）/ 收口点 2
/// （`team:*` 收紧反查映射 project），违例 409 列明细；通过 → UPSERT →
/// 200 回 `{scope, visibility, name, note}`
/// → 审计 `scope_meta.visibility_changed`。
#[derive(Deserialize)]
pub(super) struct PutScopeMetaRequest {
    visibility: String,
    /// 备注——缺省（键不在）= 保留旧值；显式传串（空白 = 清空）= 覆盖。
    #[serde(default)]
    note: Option<String>,
    /// 显示名——保留语义同 note（缺键保留旧值；显式空串 = 清空）。
    #[serde(default)]
    name: Option<String>,
}

pub(super) async fn scope_meta_put(
    State(st): State<Arc<AppState>>,
    Path(scope): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<PutScopeMetaRequest>,
) -> Response {
    if let Some(denied) = scope_meta_management_denied(auth.as_deref()) {
        return denied;
    }
    let (s, v) = match scope_meta_validate(&scope, &req.visibility) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // 天花板（spec §4 收口点 1/2）：本侧以目标档、映射对侧以库内
    // 现值（缺行 = internal 缺省）参与判定——project 调档查所属 team，
    // team 收紧反查映射 project
    let violations = if s.starts_with("project:") {
        ceiling_violations(&st, Some((&s, v)), None).await
    } else {
        ceiling_violations(&st, None, Some((&s, v))).await
    };
    match violations {
        Ok(vs) if !vs.is_empty() => return ceiling_too_open(&vs),
        Ok(_) => {}
        Err(e) => return error_response(e),
    }
    // 保留语义（name / note 同款）：键不在（None）→ 沿用旧行值（旧 UI /
    // 旧脚本只调档不丢名称与备注）；显式 Some（含空串）→ 覆盖，空白即
    // 清空。旧值读 list 全量过滤（档位表行数 = 治理域规模，量级可忽略）。
    let old = match st.lt.store.list_scope_meta().await {
        Ok(rows) => rows.into_iter().find(|r| r.scope == s),
        Err(e) => return error_response(e),
    };
    let old_name = old.as_ref().and_then(|r| r.name.clone());
    let old_note = old.and_then(|r| r.note);
    let name_owned = match &req.name {
        Some(x) => scope_name_validate(x),
        None => Ok(old_name),
    };
    let note_owned = match &req.note {
        Some(x) => scope_note_validate(x),
        None => Ok(old_note),
    };
    let (name_owned, note_owned) = match (name_owned, note_owned) {
        (Ok(n), Ok(t)) => (n, t),
        (Err(msg), _) | (_, Err(msg)) => return invalid_request(msg),
    };
    match st
        .lt
        .store
        .upsert_scope_meta(&s, v, name_owned.as_deref(), note_owned.as_deref())
        .await
    {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 audit_user_event）
            let actor = user_mgmt_actor(&auth, &headers);
            audit_scope_meta_event(
                &st,
                SCOPE_META_EVENT_VISIBILITY_CHANGED,
                &actor,
                &s,
                v.as_str(),
            )
            .await;
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "scope": s,
                    "visibility": v.as_str(),
                    "name": name_owned,
                    "note": note_owned,
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/scope-meta/{scope}：删行 = 回缺省 internal；行不存在同 204
/// （幂等，delete_acl/project_team_delete 同口径）。spec §4 收口点 4
/// （PF-1 控制器裁定）：`project:*` 删除使库面回落缺省，视同调档 internal
/// 校验——非空 → 409；team 侧删除回落 internal 恒不违例，免校验。删除
/// 成功落审计 `scope_meta.visibility_changed`（删后生效档位即 internal，
/// payload 语义准确——行有无同 204 幂等，二者均成立；复用既有 kind 不
/// 新增事件族，final-fix 裁定）。
pub(super) async fn scope_meta_delete(
    State(st): State<Arc<AppState>>,
    Path(scope): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = scope_meta_management_denied(auth.as_deref()) {
        return denied;
    }
    let s = scope.trim().to_string();
    if s.starts_with("project:") {
        match ceiling_violations(&st, Some((&s, Visibility::Internal)), None).await {
            Ok(vs) if !vs.is_empty() => return ceiling_too_open(&vs),
            Ok(_) => {}
            Err(e) => return error_response(e),
        }
    }
    match st.lt.store.delete_scope_meta(&s).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，与 PUT 同款）；
            // 删除即生效档位回落 internal（幂等路径行不存在亦然）
            let actor = user_mgmt_actor(&auth, &headers);
            audit_scope_meta_event(
                &st,
                SCOPE_META_EVENT_VISIBILITY_CHANGED,
                &actor,
                &s,
                Visibility::Internal.as_str(),
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

/// scope_meta 审计事件落库（payload `{scope, visibility}` 最小化——spec §5
/// 口径；失败仅 warn 不阻断管理操作——[`audit_project_team_event`] 同款
/// 审计旁路口径）。REST PUT/DELETE 端点消费（DELETE 落生效档位 internal）。
pub(crate) async fn audit_scope_meta_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    scope: &str,
    visibility: &str,
) {
    let e = lingtai_types::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload: serde_json::json!({ "scope": scope, "visibility": visibility }),
    };
    if let Err(err) = lingtai_store::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "scope_meta 审计事件落库失败（主操作已提交）");
    }
}
