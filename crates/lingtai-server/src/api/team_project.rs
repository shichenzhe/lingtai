//! 团队 / 项目实体端点（仅超管）：建、编辑信息、删。
//!
//! 团队与项目没有实体表——根是 `team:<code>` / `project:<code>` 两段
//! scope：显示名 / 备注 / 档位落 scope_meta，成员落 team_members，项目归属
//! 落 project_team。本模块只做实体面的编排与校验：成员与归属映射的增删走
//! 既有单行端点，档位天花板判定复用 `admin::ceiling_violations`。深语义见
//! docs/api.md「团队与项目」。

use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lingtai_store::backend::{
    ProjectTeamRow, ScopeMetaRow, StoreBackend, TeamMemberRow, Visibility,
};
use serde::Deserialize;

use super::admin::{TeamSummaryDto, ceiling_too_open, ceiling_violations};
use super::{AppState, audit_domain_event, error_response, user_mgmt_actor};
use crate::auth::{AuthContext, project_management_denied, team_management_denied, valid_username};

pub(crate) const TEAM_EVENT_CREATED: &str = "team.created";
pub(crate) const TEAM_EVENT_UPDATED: &str = "team.updated";
pub(crate) const TEAM_EVENT_DELETED: &str = "team.deleted";
pub(crate) const PROJECT_EVENT_CREATED: &str = "project.created";
pub(crate) const PROJECT_EVENT_UPDATED: &str = "project.updated";
pub(crate) const PROJECT_EVENT_DELETED: &str = "project.deleted";

/// 显示名长度上限（字符数）——清单列宽与下拉项的可读上限。
const SCOPE_NAME_MAX: usize = 64;
/// 备注长度上限（字符数）。
const SCOPE_NOTE_MAX: usize = 1000;

// ---- 校验与错误体 ----

/// 400 错误体 `{error, code:"invalid"}`：`code` 供前端出本地化提示，
/// `error` 为人读兜底。
pub(super) fn invalid_request(msg: String) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg, "code": "invalid" })),
    )
        .into_response()
}

fn not_found(msg: String) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": msg, "code": "not_found" })),
    )
        .into_response()
}

/// 409 错误体 `{error, code:"conflict", ...extra}`——冲突明细（被引用的
/// 项目 / 记忆计数）随体回传，前端据此组提示。
fn conflict(msg: String, extra: serde_json::Value) -> Response {
    let mut body = serde_json::json!({ "error": msg, "code": "conflict" });
    if let (Some(dst), Some(src)) = (body.as_object_mut(), extra.as_object()) {
        dst.extend(src.clone());
    }
    (StatusCode::CONFLICT, Json(body)).into_response()
}

/// 代码段校验：用户只录代码（不带 `team:` / `project:` 前缀），白名单同
/// username——scope 只能是两段全形的写侧前置。
pub(super) fn scope_code_validate(code: &str) -> Result<String, String> {
    let c = code.trim();
    if valid_username(c) {
        Ok(c.to_string())
    } else {
        Err(format!(
            "代码 {code:?} 不合法：须以小写字母或数字开头，仅含小写字母、数字、-、_，\
             最长 32 位"
        ))
    }
}

/// 显示名归一：去首尾空白；空白 = 未设（None）；超长 400。
pub(super) fn scope_name_validate(raw: &str) -> Result<Option<String>, String> {
    let n = raw.trim();
    if n.is_empty() {
        return Ok(None);
    }
    if n.chars().count() > SCOPE_NAME_MAX {
        return Err(format!("名称过长：最多 {SCOPE_NAME_MAX} 个字符"));
    }
    Ok(Some(n.to_string()))
}

/// 备注归一：去首尾空白；空白 = 无（None）；超长 400。
pub(super) fn scope_note_validate(raw: &str) -> Result<Option<String>, String> {
    let n = raw.trim();
    if n.is_empty() {
        return Ok(None);
    }
    if n.chars().count() > SCOPE_NOTE_MAX {
        return Err(format!("备注过长：最多 {SCOPE_NOTE_MAX} 个字符"));
    }
    Ok(Some(n.to_string()))
}

/// 必填显示名：空白即 400（清单 / 范围标签靠它显示）。
fn required_name(raw: &str) -> Result<String, String> {
    scope_name_validate(raw)?.ok_or_else(|| "名称不能为空".to_string())
}

fn parse_visibility(raw: &str) -> Result<Visibility, String> {
    Visibility::parse(raw.trim())
        .map_err(|_| format!("可见性 {raw:?} 不合法（private | internal）"))
}

fn default_visibility() -> String {
    "internal".into()
}

/// 所属团队归一：去前缀 → 代码校验 → 在册校验 → 去重。项目与团队一对一
/// （`project_team` 主键是项目）：多于一个 → 错，不静默只留最后一个。
/// 回 `Some(team:<code>)` 或 `None`（不归属团队）。
fn owning_team(raw: &[String], snap: &Snapshot) -> Result<Option<String>, String> {
    let mut teams: Vec<String> = Vec::new();
    for raw in raw {
        let bare = raw.trim().trim_start_matches("team:");
        let team = scope_code_validate(bare).map(|c| format!("team:{c}"))?;
        if !snap.team_registered(&team) {
            return Err(format!("所属团队 {bare:?} 不存在，请先建团队"));
        }
        teams.push(team);
    }
    teams.sort();
    teams.dedup();
    if teams.len() > 1 {
        return Err("一个项目只能归属一个团队".into());
    }
    Ok(teams.pop())
}

/// 路径根校验：`<kind>:<code>` 两段全形（kind = team | project）——
/// personal 等其它前缀与三段形态一律 400。
fn root_validate(kind: &str, root: &str) -> Result<String, String> {
    let r = root.trim();
    match r.split_once(':') {
        Some((k, code)) if k == kind && valid_username(code) => Ok(r.to_string()),
        _ => Err(format!("路径 {root:?} 不合法：须为 {kind}:<code> 两段形态")),
    }
}

// ---- 三份快照 ----

/// 实体面判定输入（档位行 / 成员行 / 归属映射；治理域规模，一次取全量，
/// 请求内所有存在性 / 聚合判定共用）。
struct Snapshot {
    metas: Vec<ScopeMetaRow>,
    members: Vec<TeamMemberRow>,
    maps: Vec<ProjectTeamRow>,
}

impl Snapshot {
    async fn load(st: &Arc<AppState>) -> anyhow::Result<Self> {
        let store = &*st.lt.store;
        Ok(Self {
            metas: StoreBackend::list_scope_meta(store).await?,
            members: StoreBackend::list_team_members(store).await?,
            maps: StoreBackend::list_project_team(store).await?,
        })
    }

    fn meta(&self, scope: &str) -> Option<&ScopeMetaRow> {
        self.metas.iter().find(|m| m.scope == scope)
    }

    fn member_count(&self, scope: &str) -> usize {
        self.members.iter().filter(|m| m.team == scope).count()
    }

    /// 档位：缺行 = internal 缺省。
    fn visibility(&self, scope: &str) -> Visibility {
        self.meta(scope)
            .map_or(Visibility::Internal, |m| m.visibility)
    }

    /// 团队「在册」= 有档位行或成员行。仅被项目映射引用的根是悬空引用，
    /// 不算在册——建同名团队即认领（补档位行，映射不动）。
    fn team_registered(&self, scope: &str) -> bool {
        self.meta(scope).is_some() || self.member_count(scope) > 0
    }

    /// 项目「在册」= 有档位行或归属映射行。
    fn project_registered(&self, scope: &str, slug: &str) -> bool {
        self.meta(scope).is_some() || self.maps.iter().any(|m| m.project == slug)
    }

    /// 团队下的项目 slug（去重升序——DAO 行 project 为裸 slug）。
    fn projects_of_team(&self, scope: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .maps
            .iter()
            .filter(|m| m.team == scope)
            .map(|m| m.project.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// 项目的所属团队根（`team:<code>` 全形，去重升序）。
    fn teams_of_project(&self, slug: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .maps
            .iter()
            .filter(|m| m.project == slug)
            .map(|m| m.team.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }
}

// ---- 项目 wire 行 ----

/// 项目 wire 形态（GET /api/projects 清单行 / 写端点回显）：name/note/
/// visibility 取档位行（缺行 = 未设 / internal 缺省档），teams = 所属
/// 团队根（升序）。
#[derive(serde::Serialize)]
struct ProjectSummaryDto {
    project: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    visibility: &'static str,
    teams: Vec<String>,
    /// 档位行的修改时间；仅有归属映射（无档位行）的项目为空。
    #[serde(skip_serializing_if = "Option::is_none")]
    modified_at: Option<String>,
}

impl ProjectSummaryDto {
    fn new(slug: &str, snap: &Snapshot) -> Self {
        let scope = format!("project:{slug}");
        let meta = snap.meta(&scope);
        Self {
            project: slug.to_string(),
            name: meta.and_then(|m| m.name.clone()),
            note: meta.and_then(|m| m.note.clone()),
            visibility: snap.visibility(&scope).as_str(),
            teams: snap.teams_of_project(slug),
            modified_at: meta.map(|m| m.modified_at.clone()),
        }
    }
}

// ---- 审计 ----

/// 实体审计事件落库（失败仅 warn 不阻断管理操作——审计旁路口径，
/// `audit_user_event` 同款）。
async fn audit(st: &Arc<AppState>, kind: &str, actor: &str, payload: serde_json::Value) {
    audit_domain_event(st, kind, actor, payload).await;
}

// ---- 团队：建 / 编辑信息 / 删 ----

#[derive(Deserialize)]
pub(super) struct CreateTeamRequest {
    /// 团队代码（不带前缀，服务端补 `team:`；建后不可改）。缺键按空串
    /// 入校验（400 而非提取器 422——校验错误体带机器码）。
    #[serde(default)]
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default = "default_visibility")]
    visibility: String,
}

/// POST /api/teams body `{code, name[, note][, visibility]}`：建团队——
/// 不必带首名成员；代码在册（档位行 / 成员行）即 409；201 回团队行；
/// 审计 `team.created`。
pub(super) async fn team_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<CreateTeamRequest>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    let (code, name) = match (scope_code_validate(&req.code), required_name(&req.name)) {
        (Ok(c), Ok(n)) => (c, n),
        (Err(msg), _) | (_, Err(msg)) => return invalid_request(msg),
    };
    let (note, v) = match (
        scope_note_validate(req.note.as_deref().unwrap_or("")),
        parse_visibility(&req.visibility),
    ) {
        (Ok(n), Ok(x)) => (n, x),
        (Err(msg), _) | (_, Err(msg)) => return invalid_request(msg),
    };
    let scope = format!("team:{code}");
    let snap = match Snapshot::load(&st).await {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    if snap.team_registered(&scope) {
        return conflict(
            format!("代码 \"{code}\" 已被占用"),
            serde_json::json!({ "field": "code" }),
        );
    }
    match StoreBackend::upsert_scope_meta(&*st.lt.store, &scope, v, Some(&name), note.as_deref())
        .await
    {
        Ok(()) => {
            audit(
                &st,
                TEAM_EVENT_CREATED,
                &user_mgmt_actor(&auth, &headers),
                serde_json::json!({ "team": scope, "name": name, "visibility": v.as_str() }),
            )
            .await;
            // 回显读回档位行：修改时间以库内为准（与清单行同源）
            let fresh = match Snapshot::load(&st).await {
                Ok(s) => s,
                Err(e) => return error_response(e),
            };
            (
                StatusCode::CREATED,
                Json(TeamSummaryDto::new(&scope, fresh.meta(&scope), 0)),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize)]
pub(super) struct UpdateEntityRequest {
    /// 缺键 = 保留旧值。名称显式传入须非空（清单 / 范围标签靠它显示）；
    /// 备注显式空白 = 清空。
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
}

/// PUT /api/teams/{team} body `{[name][, note][, visibility]}`：编辑团队
/// 信息（代码在路径，不可改）；缺键保留旧值；档位收紧过天花板 409 且行
/// 不动；缺根 404；审计 `team.updated`。
pub(super) async fn team_update(
    State(st): State<Arc<AppState>>,
    Path(team): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<UpdateEntityRequest>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    let scope = match root_validate("team", &team) {
        Ok(s) => s,
        Err(msg) => return invalid_request(msg),
    };
    let snap = match Snapshot::load(&st).await {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    if !snap.team_registered(&scope) {
        return not_found(format!("团队 {team:?} 不存在"));
    }
    let old = snap.meta(&scope);
    let name = match &req.name {
        Some(raw) => required_name(raw).map(Some),
        None => Ok(old.and_then(|m| m.name.clone())),
    };
    let note = match &req.note {
        Some(raw) => scope_note_validate(raw),
        None => Ok(old.and_then(|m| m.note.clone())),
    };
    let current = snap.visibility(&scope);
    let v = match &req.visibility {
        Some(raw) => parse_visibility(raw),
        None => Ok(current),
    };
    let (name, note, v) = match (name, note, v) {
        (Ok(n), Ok(t), Ok(x)) => (n, t, x),
        (Err(msg), _, _) | (_, Err(msg), _) | (_, _, Err(msg)) => return invalid_request(msg),
    };
    if v != current {
        match ceiling_violations(&st, None, Some((&scope, v))).await {
            Ok(vs) if !vs.is_empty() => return ceiling_too_open(&vs),
            Ok(_) => {}
            Err(e) => return error_response(e),
        }
    }
    match StoreBackend::upsert_scope_meta(
        &*st.lt.store,
        &scope,
        v,
        name.as_deref(),
        note.as_deref(),
    )
    .await
    {
        Ok(()) => {
            audit(
                &st,
                TEAM_EVENT_UPDATED,
                &user_mgmt_actor(&auth, &headers),
                serde_json::json!({ "team": scope, "name": name, "visibility": v.as_str() }),
            )
            .await;
            // 回显读回档位行（名称 / 备注 / 修改时间以库内为准）
            match Snapshot::load(&st).await {
                Ok(fresh) => (
                    StatusCode::OK,
                    Json(TeamSummaryDto::new(
                        &scope,
                        fresh.meta(&scope),
                        fresh.member_count(&scope),
                    )),
                )
                    .into_response(),
                Err(e) => error_response(e),
            }
            .into_response()
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/teams/{team}：删团队——成员行与档位行同删（记忆不动）；
/// 仍被项目引用 409 并列项目 slug；缺根 204 幂等；审计 `team.deleted`。
pub(super) async fn team_delete(
    State(st): State<Arc<AppState>>,
    Path(team): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    let scope = match root_validate("team", &team) {
        Ok(s) => s,
        Err(msg) => return invalid_request(msg),
    };
    let snap = match Snapshot::load(&st).await {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    if !snap.team_registered(&scope) {
        return StatusCode::NO_CONTENT.into_response();
    }
    let projects = snap.projects_of_team(&scope);
    if !projects.is_empty() {
        return conflict(
            format!("团队 {team:?} 仍被项目引用，先解除归属再删"),
            serde_json::json!({ "projects": projects }),
        );
    }
    let store = &*st.lt.store;
    for m in snap.members.iter().filter(|m| m.team == scope) {
        if let Err(e) = StoreBackend::delete_team_member(store, &scope, &m.user).await {
            return error_response(e);
        }
    }
    match StoreBackend::delete_scope_meta(store, &scope).await {
        Ok(()) => {
            audit(
                &st,
                TEAM_EVENT_DELETED,
                &user_mgmt_actor(&auth, &headers),
                serde_json::json!({
                    "team": scope,
                    "name": snap.meta(&scope).and_then(|m| m.name.clone()),
                }),
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- 项目：清单 / 建 / 编辑信息 / 删 ----

/// GET /api/projects：项目聚合（归属映射行 ∪ scope_meta 的 `project:`
/// 根，slug 升序）。
pub(super) async fn project_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = project_management_denied(auth.as_deref()) {
        return denied;
    }
    match Snapshot::load(&st).await {
        Ok(snap) => {
            let mut slugs: Vec<String> = snap.maps.iter().map(|m| m.project.clone()).collect();
            slugs.extend(
                snap.metas
                    .iter()
                    .filter_map(|m| m.scope.strip_prefix("project:").map(str::to_string)),
            );
            slugs.sort();
            slugs.dedup();
            let rows: Vec<ProjectSummaryDto> = slugs
                .iter()
                .map(|s| ProjectSummaryDto::new(s, &snap))
                .collect();
            (StatusCode::OK, Json(rows)).into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize)]
pub(super) struct CreateProjectRequest {
    /// 项目代码（不带前缀，服务端补 `project:`；建后不可改）。缺键按
    /// 空串入校验（400 而非提取器 422——校验错误体带机器码）。
    #[serde(default)]
    code: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default = "default_visibility")]
    visibility: String,
    /// 所属团队代码（不带 `team:` 前缀，容忍带前缀写法）；可空。
    #[serde(default)]
    teams: Vec<String>,
}

/// POST /api/projects body `{code, name[, note][, visibility][, teams]}`：
/// 建项目——所属团队须在册（否则 400）；项目档位不得高于任一所属团队
/// （天花板，409 列明细）；代码在册 409；201 回项目行；审计
/// `project.created`。
pub(super) async fn project_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<CreateProjectRequest>,
) -> Response {
    if let Some(denied) = project_management_denied(auth.as_deref()) {
        return denied;
    }
    let (code, name) = match (scope_code_validate(&req.code), required_name(&req.name)) {
        (Ok(c), Ok(n)) => (c, n),
        (Err(msg), _) | (_, Err(msg)) => return invalid_request(msg),
    };
    let (note, v) = match (
        scope_note_validate(req.note.as_deref().unwrap_or("")),
        parse_visibility(&req.visibility),
    ) {
        (Ok(n), Ok(x)) => (n, x),
        (Err(msg), _) | (_, Err(msg)) => return invalid_request(msg),
    };
    let snap = match Snapshot::load(&st).await {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    // 所属团队：空 = 不归属；一对一
    let team = match owning_team(&req.teams, &snap) {
        Ok(t) => t,
        Err(msg) => return invalid_request(msg),
    };
    let scope = format!("project:{code}");
    if snap.project_registered(&scope, &code) {
        return conflict(
            format!("代码 \"{code}\" 已被占用"),
            serde_json::json!({ "field": "code" }),
        );
    }
    if let Some(t) = &team
        && v.more_open_than(&snap.visibility(t))
    {
        return ceiling_too_open(&[(code.clone(), t.clone())]);
    }
    let store = &*st.lt.store;
    match StoreBackend::upsert_scope_meta(store, &scope, v, Some(&name), note.as_deref()).await {
        Ok(()) => {}
        Err(e) => return error_response(e),
    }
    if let Some(t) = &team
        && let Err(e) = StoreBackend::set_project_team(store, &code, t).await
    {
        return error_response(e);
    }
    let teams: Vec<&str> = team.iter().map(String::as_str).collect();
    audit(
        &st,
        PROJECT_EVENT_CREATED,
        &user_mgmt_actor(&auth, &headers),
        serde_json::json!({ "project": code, "name": name, "visibility": v.as_str(), "teams": teams }),
    )
    .await;
    // 回显读回档位行：修改时间以库内为准（与清单行同源）
    let fresh = match Snapshot::load(&st).await {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    (
        StatusCode::CREATED,
        Json(ProjectSummaryDto::new(&code, &fresh)),
    )
        .into_response()
}

#[derive(Deserialize)]
pub(super) struct UpdateProjectRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    /// 缺键 = 归属不动；`[]` = 解除归属；`["team:x"]` = 换归属（一对一）。
    #[serde(default)]
    teams: Option<Vec<String>>,
}

/// PUT /api/projects/{project} body `{[name][, note][, visibility][, teams]}`：
/// 编辑项目信息（代码在路径，不可改）；缺键保留旧值；档位不得高于所属
/// 团队（换归属时相对新团队判，409 且行不动）；缺根 404；审计
/// `project.updated`（payload 带归属）。
pub(super) async fn project_update(
    State(st): State<Arc<AppState>>,
    Path(project): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<UpdateProjectRequest>,
) -> Response {
    if let Some(denied) = project_management_denied(auth.as_deref()) {
        return denied;
    }
    let slug = match scope_code_validate(&project) {
        Ok(s) => s,
        Err(msg) => return invalid_request(msg),
    };
    let scope = format!("project:{slug}");
    let snap = match Snapshot::load(&st).await {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    if !snap.project_registered(&scope, &slug) {
        return not_found(format!("项目 {project:?} 不存在"));
    }
    let old = snap.meta(&scope);
    let name = match &req.name {
        Some(raw) => required_name(raw).map(Some),
        None => Ok(old.and_then(|m| m.name.clone())),
    };
    let note = match &req.note {
        Some(raw) => scope_note_validate(raw),
        None => Ok(old.and_then(|m| m.note.clone())),
    };
    let current = snap.visibility(&scope);
    let v = match &req.visibility {
        Some(raw) => parse_visibility(raw),
        None => Ok(current),
    };
    let (name, note, v) = match (name, note, v) {
        (Ok(n), Ok(t), Ok(x)) => (n, t, x),
        (Err(msg), _, _) | (_, Err(msg), _) | (_, _, Err(msg)) => return invalid_request(msg),
    };
    // 改归属：相对新团队判天花板（旧归属即将解除，不该再拦）；不改归属
    // 则沿通用判定（覆盖档位变更）
    let team = match req
        .teams
        .as_deref()
        .map(|raw| owning_team(raw, &snap))
        .transpose()
    {
        Ok(t) => t.flatten(),
        Err(msg) => return invalid_request(msg),
    };
    if let Some(t) = &team {
        if v.more_open_than(&snap.visibility(t)) {
            return ceiling_too_open(&[(slug.clone(), t.clone())]);
        }
    } else if req.teams.is_none() && v != current {
        match ceiling_violations(&st, Some((&scope, v)), None).await {
            Ok(vs) if !vs.is_empty() => return ceiling_too_open(&vs),
            Ok(_) => {}
            Err(e) => return error_response(e),
        }
    }
    let store = &*st.lt.store;
    match StoreBackend::upsert_scope_meta(store, &scope, v, name.as_deref(), note.as_deref()).await
    {
        Ok(()) => {
            // 归属写入：映射行一对一——set 覆盖；解除 = 删行（无行同成功）
            let wrote = match (&team, req.teams.is_some()) {
                (Some(t), true) => StoreBackend::set_project_team(store, &slug, t).await,
                (None, true) => StoreBackend::delete_project_team(store, &slug).await,
                _ => Ok(()),
            };
            if let Err(e) = wrote {
                return error_response(e);
            }
            let teams: Vec<String> = match (&team, req.teams.is_some()) {
                (Some(t), true) => vec![t.clone()],
                (None, true) => Vec::new(),
                _ => snap.teams_of_project(&slug),
            };
            audit(
                &st,
                PROJECT_EVENT_UPDATED,
                &user_mgmt_actor(&auth, &headers),
                serde_json::json!({ "project": slug, "name": name, "visibility": v.as_str(), "teams": teams }),
            )
            .await;
            // 回显读回档位行（名称 / 备注 / 修改时间以库内为准）
            match Snapshot::load(&st).await {
                Ok(fresh) => {
                    (StatusCode::OK, Json(ProjectSummaryDto::new(&slug, &fresh))).into_response()
                }
                Err(e) => error_response(e),
            }
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/projects/{project}：删项目——归属映射行与档位行同删。
/// 守卫：范围下仍有记忆 → 409 带计数（删档位会让私有范围回落
/// internal 缺省档，可见面放大——先转移或清理记忆）；缺根 204 幂等；
/// 审计 `project.deleted`。
pub(super) async fn project_delete(
    State(st): State<Arc<AppState>>,
    Path(project): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = project_management_denied(auth.as_deref()) {
        return denied;
    }
    let slug = match scope_code_validate(&project) {
        Ok(s) => s,
        Err(msg) => return invalid_request(msg),
    };
    let scope = format!("project:{slug}");
    let snap = match Snapshot::load(&st).await {
        Ok(s) => s,
        Err(e) => return error_response(e),
    };
    if !snap.project_registered(&scope, &slug) {
        return StatusCode::NO_CONTENT.into_response();
    }
    let store = &*st.lt.store;
    let memories = match StoreBackend::count_memories_ranged(
        store,
        None,
        None,
        Some(std::slice::from_ref(&scope)),
        None,
        None,
        None,
        None,
        None,
        false,
        None,
        None,
    )
    .await
    {
        Ok(n) => n,
        Err(e) => return error_response(e),
    };
    if memories > 0 {
        return conflict(
            format!("范围 {scope} 下仍有 {memories} 条记忆，先转移或清理再删项目"),
            serde_json::json!({ "memories": memories }),
        );
    }
    if snap.maps.iter().any(|m| m.project == slug)
        && let Err(e) = StoreBackend::delete_project_team(store, &slug).await
    {
        return error_response(e);
    }
    match StoreBackend::delete_scope_meta(store, &scope).await {
        Ok(()) => {
            audit(
                &st,
                PROJECT_EVENT_DELETED,
                &user_mgmt_actor(&auth, &headers),
                serde_json::json!({
                    "project": slug,
                    "name": snap.meta(&scope).and_then(|m| m.name.clone()),
                }),
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code_ok(c: &str) -> bool {
        scope_code_validate(c).is_ok()
    }

    #[test]
    fn scope_code_follows_username_whitelist() {
        for ok in ["a", "eng", "platform-ops", "team_2", "0ops"] {
            assert!(code_ok(ok), "{ok} 应通过");
        }
        for bad in [
            "",
            "Eng",
            "a:b",
            "-lead",
            "team:eng",
            "有中文",
            &"x".repeat(33),
        ] {
            assert!(!code_ok(bad), "{bad:?} 应拒绝");
        }
        assert_eq!(scope_code_validate(" eng ").unwrap(), "eng", "去首尾空白");
    }

    #[test]
    fn name_and_note_normalize_blank_and_limit() {
        assert_eq!(scope_name_validate("  ").unwrap(), None, "空白 = 未设");
        assert_eq!(
            scope_name_validate(" 平台 ").unwrap().as_deref(),
            Some("平台")
        );
        assert!(scope_name_validate(&"名".repeat(64)).is_ok());
        assert!(scope_name_validate(&"名".repeat(65)).is_err(), "名称超长");
        assert_eq!(scope_note_validate("").unwrap(), None);
        assert!(scope_note_validate(&"备".repeat(1001)).is_err(), "备注超长");
        assert!(required_name("  ").is_err(), "必填名称空白即拒");
    }

    #[test]
    fn root_validate_requires_two_segment_form() {
        assert_eq!(root_validate("team", "team:eng").unwrap(), "team:eng");
        assert!(root_validate("team", "personal:alice").is_err());
        assert!(root_validate("team", "team:Eng").is_err());
        assert!(
            root_validate("team", "project:demo").is_err(),
            "前缀须匹配实体类"
        );
        assert!(root_validate("project", "project:demo").is_ok());
    }
}
