// ---- （M100 / R4-A3）实体管理面（REST-only——MCP wire 冻结不变） ----
//
// dream entity pass 判同误合并的人工纠错面：清单/详情/人工补链/拆链
// 四端点。实体是 scope 数据非账号/授权数据——门沿 scope 级 Role 门
//（Reader 读 / Writer 补链 / Admin 拆链），不走超管门；写面不走
// require_approval 门（该门只收口记忆写入——与 dream entity pass 同级
// 直写 + 事件审计）。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lingtai_store::backend::{Entity, Role, normalize_entity_name};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{AuthContext, ScopeGuard};

use super::{error_response, guard_of, user_mgmt_actor};

/// 审计事件两 kind（沿 user.* 先例：`<域>.<动作>` 常量驻消费模块；
/// webhook `entities.*` 通配订阅零改动；不进 /api/events 路由白名单
/// ——该白名单只放记忆变更流）。手工拆链不落 dream.entity 计数
///（那是 dream pass 自报计数，两轨不混）。
pub(crate) const ENTITIES_EVENT_ALIAS_LINKED: &str = "entities.alias_linked";
pub(crate) const ENTITIES_EVENT_ALIAS_UNLINKED: &str = "entities.alias_unlinked";

/// 审计事件落库（失败仅 warn 不阻断——事件是审计旁路，主写已提交；
/// [`super::audit_user_event`] 同款形态）。
async fn audit_entity_event(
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
    if let Err(e) = st.lt.append_event(e).await {
        tracing::warn!(error = ?e, kind, "entity audit event append failed");
    }
}

/// scope 参数公共形态（单值；缺省 = 请求者 personal / 无鉴权缺省——
/// graph 面同款）。
#[derive(Deserialize)]
pub(crate) struct EntityScopeQuery {
    scope: Option<String>,
}

/// scope 归一 + 空串守卫（显式空 → 400——「omit = no filter」唯一
/// 无过滤形态，list 端点同款口径）+ Reader/Writer/Admin Role 门。
/// 返回 (ScopeGuard, scope)；守卫/门拒绝时已填 Response。
async fn scope_and_guard(
    st: &Arc<AppState>,
    auth: Option<Extension<AuthContext>>,
    scope: Option<String>,
    role: Role,
) -> Result<(ScopeGuard, String), Response> {
    if let Some(s) = scope.as_deref()
        && s.trim().is_empty()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "scope must not be empty" })),
        )
            .into_response());
    }
    let guard = guard_of(st, auth).await?;
    let scope = scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, role) {
        return Err(d.rest());
    }
    Ok((guard, scope))
}

/// 清单行 wire 形态：aliases 升序（DAO list 序）；degree = 关系两侧
/// 无向计数（entity_neighborhood 同口径）。
#[derive(serde::Serialize)]
struct EntityListItemDto {
    id: String,
    name: String,
    #[serde(rename = "type")]
    type_: Option<String>,
    created_at: String,
    aliases: Vec<String>,
    degree: u32,
}

#[derive(serde::Serialize)]
struct EntityListResponseDto {
    total: usize,
    items: Vec<EntityListItemDto>,
}

#[derive(Deserialize)]
pub(crate) struct EntityListQuery {
    scope: Option<String>,
    q: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

/// `GET /api/entities?scope=&q=&limit=&offset=`：实体清单（Reader 门）。
///
/// - 全量拉取（`entities_for` + `list_entity_aliases` + 全量实体
///   relations 一次邻接）后 Rust 侧装配——实体量级 = dream 会话级产物
///   （单 scope 数十~数百行），SQL 分页下推 deferred（触发条件记档
///   spec §2）；
/// - `q` = canonical name ∪ alias 的 lowercase 子串包含（与检索面
///   search_graph_hits 识别语义一致）；显式空 → 400；
/// - `limit` 钳 ≥1 缺省 100、`offset` 缺省 0（list 端点同款）——切窗
///   在过滤后行集上取，`total` = 过滤后总数。
pub(crate) async fn entity_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<EntityListQuery>,
) -> Response {
    let (_guard, scope) = match scope_and_guard(&st, auth, p.scope, Role::Reader).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    // q 归一（显式空 → 400）
    let q = match p.q.as_deref() {
        Some(s) if s.trim().is_empty() => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "q must not be empty" })),
            )
                .into_response();
        }
        Some(s) => Some(s.trim().to_lowercase()),
        None => None,
    };
    let ents = match st.lt.store.entities_for(&scope, None).await {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    let aliases = match st.lt.store.list_entity_aliases(&scope, None).await {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    // degree：全量实体一次邻接（无向两侧计数）
    let ids: Vec<String> = ents.iter().map(|e| e.id.clone()).collect();
    let rels = if ids.is_empty() {
        Vec::new()
    } else {
        match st.lt.store.relations_from_entities(&scope, &ids, 1).await {
            Ok(v) => v,
            Err(e) => return error_response(e),
        }
    };
    let mut degree: HashMap<String, u32> = HashMap::new();
    for r in &rels {
        *degree.entry(r.src_id.clone()).or_insert(0) += 1;
        *degree.entry(r.dst_id.clone()).or_insert(0) += 1;
    }
    // 别名按 canonical 聚合（升序保持 DAO list 序）
    let mut by_canon: HashMap<String, Vec<String>> = HashMap::new();
    for (a, cid) in &aliases {
        by_canon.entry(cid.clone()).or_default().push(a.clone());
    }
    // q 过滤 → 切窗
    let mut items: Vec<EntityListItemDto> = ents
        .iter()
        .filter(|e| match &q {
            None => true,
            Some(q) => {
                e.name.contains(q.as_str())
                    || by_canon
                        .get(&e.id)
                        .is_some_and(|al| al.iter().any(|a| a.contains(q.as_str())))
            }
        })
        .map(|e| EntityListItemDto {
            id: e.id.clone(),
            name: e.name.clone(),
            type_: e.type_.clone(),
            created_at: e.created_at.to_rfc3339(),
            aliases: by_canon.get(&e.id).cloned().unwrap_or_default(),
            degree: degree.get(&e.id).copied().unwrap_or(0),
        })
        .collect();
    let total = items.len();
    let offset = p.offset.unwrap_or(0).max(0) as usize;
    let limit = p.limit.unwrap_or(100).max(1) as usize;
    let items: Vec<EntityListItemDto> = items.drain(..).skip(offset).take(limit).collect();
    (StatusCode::OK, Json(EntityListResponseDto { total, items })).into_response()
}

/// 别名行 wire 形态（含 provenance——source 区分 `dream.entity` 自动链
/// 与 `human:*` 人工链）。
#[derive(serde::Serialize)]
struct EntityAliasDto {
    alias: String,
    source: String,
    created_at: String,
}

/// 溯源记忆摘要（缺席 = 溯源断——记忆已过期隐身/清账，显式 null）。
#[derive(serde::Serialize)]
struct EntitySourceMemoryDto {
    id: String,
    title: Option<String>,
    status: String,
}

/// 关系 wire 形态（有向三元组不折叠 + 溯源摘要）。
#[derive(serde::Serialize)]
struct EntityRelationDto {
    src: String,
    dst: String,
    predicate: String,
    source_memory_id: String,
    source_memory: Option<EntitySourceMemoryDto>,
}

#[derive(serde::Serialize)]
struct EntityDetailDto {
    id: String,
    name: String,
    #[serde(rename = "type")]
    type_: Option<String>,
    created_at: String,
    aliases: Vec<EntityAliasDto>,
    relations: Vec<EntityRelationDto>,
    degree: u32,
}

/// `GET /api/entities/{id}?scope=`：实体详情（Reader 门 + 行级
/// ScopeView 第二道；id 与 scope 不属同 scope → 404——行级不可见即
/// 不存在，防探测）。
pub(crate) async fn entity_detail(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(p): Query<EntityScopeQuery>,
) -> Response {
    let (_guard, scope) = match scope_and_guard(&st, auth, p.scope, Role::Reader).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let rows = match st
        .lt
        .store
        .entities_by_ids(&scope, std::slice::from_ref(&id.as_str()))
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    let ent: Entity = match rows.into_iter().next() {
        Some(e) => e,
        None => return (
            StatusCode::NOT_FOUND,
            Json(
                serde_json::json!({ "error": format!("entity {id:?} not found in scope {scope}") }),
            ),
        )
            .into_response(),
    };
    // 别名全列（provenance 面——source 区分 dream 自动链与人工链；
    // canonical_id 参数 DAO 侧单实体过滤）
    let alias_rows = match st
        .lt
        .store
        .list_alias_rows(&scope, Some(ent.id.as_str()))
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    let aliases: Vec<EntityAliasDto> = alias_rows
        .iter()
        .map(|r| EntityAliasDto {
            alias: r.alias.clone(),
            source: r.source.clone(),
            created_at: r.created_at.to_rfc3339(),
        })
        .collect();
    // 关系两侧 + 溯源记忆批取（缺席静默——过滤后返回空集的契约口径）
    let rels = match st
        .lt
        .store
        .relations_from_entities(&scope, std::slice::from_ref(&id), 1)
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    let mem_ids: Vec<String> = rels
        .iter()
        .map(|r| r.source_memory_id.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mems = if mem_ids.is_empty() {
        Vec::new()
    } else {
        match st.lt.store.memories_by_ids(&mem_ids).await {
            Ok(v) => v,
            Err(e) => return error_response(e),
        }
    };
    let mem_by_id: HashMap<&str, &lingtai_types::model::Memory> =
        mems.iter().map(|m| (m.id.as_str(), m)).collect();
    let degree = rels.len() as u32;
    let relations: Vec<EntityRelationDto> = rels
        .iter()
        .map(|r| EntityRelationDto {
            src: r.src_id.clone(),
            dst: r.dst_id.clone(),
            predicate: r.predicate.clone(),
            source_memory_id: r.source_memory_id.clone(),
            source_memory: mem_by_id.get(r.source_memory_id.as_str()).map(|m| {
                EntitySourceMemoryDto {
                    id: m.id.clone(),
                    title: m.title.clone(),
                    status: m.status.as_str().to_string(),
                }
            }),
        })
        .collect();
    (
        StatusCode::OK,
        Json(EntityDetailDto {
            id: ent.id,
            name: ent.name,
            type_: ent.type_,
            created_at: ent.created_at.to_rfc3339(),
            aliases,
            relations,
            degree,
        }),
    )
        .into_response()
}

#[derive(Deserialize)]
pub(crate) struct AliasAddBody {
    alias: String,
}

/// `POST /api/entities/{id}/aliases` body `{alias}`：人工补链
///（Writer 门）。source = 调用者身份（`human:<user>`——actor 形态照
/// status 变更）；事件 `entities.alias_linked`。错误语义沿 DAO：
/// canonical 不存在 → 404；alias 撞 canonical 名 / 异目标已链 →
/// 400（DAO Invalid 单通道，文案区分——409 会引入双后端错误形态
/// 分歧面，不引入）；同目标幂等 → 200 no-op。响应给归一终值
///（客户端展示与库行一致）。
pub(crate) async fn entity_alias_add(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(p): Query<EntityScopeQuery>,
    Json(body): Json<AliasAddBody>,
) -> Response {
    let actor = user_mgmt_actor(&auth, &headers);
    let (_guard, scope) = match scope_and_guard(&st, auth, p.scope, Role::Writer).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if body.alias.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "alias must not be empty" })),
        )
            .into_response();
    }
    // canonical 存在性（同 scope）→ 404
    let found = match st
        .lt
        .store
        .entities_by_ids(&scope, std::slice::from_ref(&id.as_str()))
        .await
    {
        Ok(v) => !v.is_empty(),
        Err(e) => return error_response(e),
    };
    if !found {
        return (
            StatusCode::NOT_FOUND,
            Json(
                serde_json::json!({ "error": format!("entity {id:?} not found in scope {scope}") }),
            ),
        )
            .into_response();
    }
    let normalized = normalize_entity_name(&body.alias);
    let inserted = match st
        .lt
        .store
        .link_entity_alias(&id, &body.alias, &scope, &actor)
        .await
    {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    // 幂等 no-op（已链同目标）→ 200 不落事件（DAO bool 返回单点判幂等，
    // 审计只记真实变更轮）
    if inserted {
        audit_entity_event(
            &st,
            ENTITIES_EVENT_ALIAS_LINKED,
            &actor,
            serde_json::json!({
                "entity_id": id,
                "canonical_id": id,
                "alias": normalized,
                "scope": scope,
                "source": actor,
            }),
        )
        .await;
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "alias": normalized })),
    )
        .into_response()
}

/// `DELETE /api/entities/{id}/aliases/{alias}?scope=`：拆链（Admin
/// 门——拆误合并是破坏性纠错）。先校验归属：别名须在 scope 内链到
/// 路径 `{id}`——实体不在 scope / 别名不在 scope / 别名归属别的实体
/// 三种情形同答 404，零删除零事件。拆链只动旁表行，entities 本体与
/// relations 不动；事件 `entities.alias_unlinked`。响应 204（users
/// DELETE 同款先例）。
pub(crate) async fn entity_alias_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path((id, alias)): Path<(String, String)>,
    Query(p): Query<EntityScopeQuery>,
) -> Response {
    let actor = user_mgmt_actor(&auth, &headers);
    let (_guard, scope) = match scope_and_guard(&st, auth, p.scope, Role::Admin).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let found = match st
        .lt
        .store
        .entities_by_ids(&scope, std::slice::from_ref(&id.as_str()))
        .await
    {
        Ok(v) => !v.is_empty(),
        Err(e) => return error_response(e),
    };
    if !found {
        return (
            StatusCode::NOT_FOUND,
            Json(
                serde_json::json!({ "error": format!("entity {id:?} not found in scope {scope}") }),
            ),
        )
            .into_response();
    }
    // 归属校验：别名须链到路径 id——同 scope 内挂在别的 canonical id
    // 上的别名不得被顺手拆掉
    let owner = match st.lt.store.resolve_entity_alias(&alias, &scope).await {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    if owner.as_deref() != Some(id.as_str()) {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!(
                    "alias {alias:?} not linked to entity {id:?} in scope {scope}"
                )
            })),
        )
            .into_response();
    }
    let removed = match st.lt.store.unlink_entity_alias(&alias, &scope).await {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    if !removed {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("alias {alias:?} not found in scope {scope}") })),
        )
            .into_response();
    }
    audit_entity_event(
        &st,
        ENTITIES_EVENT_ALIAS_UNLINKED,
        &actor,
        serde_json::json!({
            "entity_id": id,
            "canonical_id": id,
            "alias": normalize_entity_name(&alias),
            "scope": scope,
            "source": actor,
        }),
    )
    .await;
    StatusCode::NO_CONTENT.into_response()
}
