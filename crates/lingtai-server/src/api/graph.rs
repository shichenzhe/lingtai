use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_core::backend::Role;
use lingtai_core::graph::SubGraph;
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::{apply_graph_row_visibility, error_response, guard_of, resolve_graph_hops};

// ---- M23（spec §12.19，R-M23-3）：GET /api/graph 图谱邻域查询面 ----

/// 邻域节点 wire 形态（R-M23-3）：`{id,title,scope,type,status}`——键序
/// 即裁定文案原序；`type` 键沿 [`MemoryDto`] 的 rename 先例（Rust 字段名
/// 保留 `type_`）。`title` 可空（无标题记忆）照 `Option` 直出 null。
#[derive(serde::Serialize)]
struct GraphNodeDto {
    id: String,
    title: Option<String>,
    scope: String,
    #[serde(rename = "type")]
    type_: String,
    status: String,
}

/// 邻域边 wire 形态（R-M23-3）：`{src,dst,weight,reason}`——无向边的
/// canonical 存储序（字典序小者为 src，与 core `GraphEdge` 同源）。
#[derive(serde::Serialize)]
struct GraphEdgeDto {
    src: String,
    dst: String,
    weight: f64,
    reason: String,
}

// 查询形态复用面：/api/graph（M23，seed=记忆 id）与 /api/graph/entities
//（M89，seed=实体名——归一匹配）两 handler 共用本 struct（字段全同）。
#[derive(Deserialize)]
pub(super) struct GraphQuery {
    seed: String,
    hops: Option<u32>,
    scope: Option<String>,
}

/// `GET /api/graph?seed=<id>&hops=1|2&scope=`：图谱邻域查询（M23，
/// additive REST-only——MCP wire 冻结，explain/since 先例）。
///
/// - hops 缺省 1；`0`/越界 → 400（2 跳钳制，R-M21-6 域延续）；
/// - ACL 同 index_view guard 模式：scope 缺省
///   `guard.personal_default()`（无鉴权态回退 `personal:default`），
///   denied → 403（[`Denial::rest`] 同款）；
/// - seed 悬空 → 404（R-M23-9：handler 查 memories 表判存在性，与图
///   后端解耦——图后端对不可能存在的 seed 返回空集而非报错）；
/// - 数据面走 [`Lingtai::graph_neighborhood`] 门面（缺省 RelationalGraph，
///   `graph_backend = "age"` 时 AgeGraph——open 链分派，T2）；行级
///   fail-closed 第二道见 [`apply_graph_row_visibility`]。
pub(super) async fn graph_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<GraphQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let hops = match resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // scope 归一 + Reader 门（index_view 同款：显式参数 > 本人 personal
    // 缺省 > 无鉴权回退 personal:default）
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return d.rest();
    }
    // 种子存在性（R-M23-9）：查表判定，404 与图后端解耦
    match st.lt.get(&p.seed).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("memory {} not found", p.seed) })),
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    }
    // 邻域（only_scope 第一道在后端；行级 ScopeView 第二道在 handler）
    let fetched = st
        .lt
        .graph_neighborhood(std::slice::from_ref(&p.seed), hops, Some(&scope))
        .await;
    let mut sub = match fetched {
        Ok(sub) => sub,
        Err(e) => return error_response(e),
    };
    if let Some(view) = guard.scope_view() {
        apply_graph_row_visibility(&mut sub, &view);
    }
    let dto = |sub: &SubGraph| GraphResponseDto {
        nodes: sub
            .nodes
            .iter()
            .map(|n| GraphNodeDto {
                id: n.id.clone(),
                title: n.title.clone(),
                scope: n.scope.clone(),
                type_: n.type_.clone(),
                status: n.status.clone(),
            })
            .collect(),
        edges: sub
            .edges
            .iter()
            .map(|e| GraphEdgeDto {
                src: e.src_id.clone(),
                dst: e.dst_id.clone(),
                weight: e.weight,
                reason: e.reason.clone(),
            })
            .collect(),
    };
    (StatusCode::OK, Json(dto(&sub))).into_response()
}

/// 邻域响应 wire 形态：`{nodes:[…],edges:[…]}`（键序即裁定文案原序）。
#[derive(serde::Serialize)]
struct GraphResponseDto {
    nodes: Vec<GraphNodeDto>,
    edges: Vec<GraphEdgeDto>,
}

// ---- M89（D3，spec 2026-11-28-lingtai-m89-entity-graph）：
// GET /api/graph/entities 实体图谱邻域查询面 ----

/// 实体邻域节点 wire 形态（R-M89-6）：`{id,name,type,degree}`——键序即
/// 裁定文案原序；`type` 可空 null（`Entity.type_` Option，GraphNodeDto 的
/// rename 先例）。
#[derive(serde::Serialize)]
struct EntityNodeDto {
    id: String,
    name: String,
    #[serde(rename = "type")]
    type_: Option<String>,
    degree: u32,
}

/// 实体邻域边 wire 形态（R-M89-6）：`{src,dst,predicate,source_memory_id}`
/// ——有向三元组不折叠（底账事实，方向语义载荷）；溯源 id 供消费方
/// 下钻（memory_get/source_view），逻辑状态不标注（实体面不滤状态，T1 口径）。
#[derive(serde::Serialize)]
struct EntityEdgeDto {
    src: String,
    dst: String,
    predicate: String,
    source_memory_id: String,
}

#[derive(serde::Serialize)]
struct EntityGraphResponseDto {
    nodes: Vec<EntityNodeDto>,
    edges: Vec<EntityEdgeDto>,
}

// 查询形态复用 [`GraphQuery`]（快审 F5：字段全同 {seed,hops,scope} 的
// 重复声明会随参数演进而静默漂移）——注意 seed 的**语义**两路不同：
// /api/graph 是记忆 id、/api/graph/entities 是实体名（归一匹配）。

/// `GET /api/graph/entities?seed=<name>&hops=1|2&scope=`：实体图谱邻域
/// 查询（M89，D3——REST-only，MCP wire 冻结不变）。
///
/// - seed 为**实体名**（core 门面归一后精确匹配 canonical，miss 过别名
///   表解析——双 miss → 404，判定源在 core `Option` 返回与查询面解耦）；
/// - hops 解析复用 [`resolve_graph_hops`]（缺省 1，`0`/越界 → 400）；
/// - ACL 同 graph_view guard 模式：scope 缺省 `guard.personal_default()`
///   （无鉴权态回退 `personal:default`），denied → 403；实体数据的
///   scope 过滤由 `entities_for`/`relations_from_entities` 天然收口
///   （M18——不做 graph_hits 的 personal 前缀门：显式查询面语义）；
/// - degree = 子图内无向度数（core 装配）；命中但无关系 → 200 空态
///   （nodes 含 seed 单节点 degree=0）。
pub(super) async fn entity_graph_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<GraphQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let hops = match resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // scope 归一 + Reader 门（graph_view 同款）
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return d.rest();
    }
    match st.lt.entity_neighborhood(&p.seed, &scope, hops).await {
        // 双 miss（canonical + 别名）→ 404（R-M89-3；判定源在 core）
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("entity {:?} not found in scope {}", p.seed, scope)
            })),
        )
            .into_response(),
        Ok(Some(sub)) => {
            let dto = EntityGraphResponseDto {
                nodes: sub
                    .nodes
                    .iter()
                    .map(|n| EntityNodeDto {
                        id: n.id.clone(),
                        name: n.name.clone(),
                        type_: n.type_.clone(),
                        degree: n.degree,
                    })
                    .collect(),
                edges: sub
                    .edges
                    .iter()
                    .map(|e| EntityEdgeDto {
                        src: e.src_id.clone(),
                        dst: e.dst_id.clone(),
                        predicate: e.predicate.clone(),
                        source_memory_id: e.source_memory_id.clone(),
                    })
                    .collect(),
            };
            (StatusCode::OK, Json(dto)).into_response()
        }
        Err(e) => error_response(e),
    }
}
