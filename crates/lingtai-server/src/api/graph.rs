use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_store::backend::Role;
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::{error_response, guard_of, resolve_graph_hops};

// ---- GET /api/graph/entities 实体图谱邻域查询面 ----

/// 邻域查询参数（实体名 seed / hops / scope 三字段）。
#[derive(Deserialize)]
pub(super) struct GraphQuery {
    seed: String,
    hops: Option<u32>,
    scope: Option<String>,
}

/// 实体邻域节点 wire 形态：`{id,name,type,degree}`——键序即裁定文案原序；`type` 可空 null。
#[derive(serde::Serialize)]
struct EntityNodeDto {
    id: String,
    name: String,
    #[serde(rename = "type")]
    type_: Option<String>,
    degree: u32,
}

/// 实体邻域边 wire 形态：`{src,dst,predicate,source_memory_id}`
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

/// `GET /api/graph/entities?seed=<name>&hops=1|2&scope=`：实体图谱邻域
/// 查询（D3——REST-only，MCP wire 冻结不变）。
///
/// - seed 为**实体名**（core 门面归一后精确匹配 canonical，miss 过别名
///   表解析——双 miss → 404，判定源在 core `Option` 返回与查询面解耦）；
/// - hops 解析复用 [`resolve_graph_hops`]（缺省 1，`0`/越界 → 400）；
/// - ACL 走 scope 级 Reader 门：scope 缺省 `guard.personal_default()`
///   （无鉴权态回退 `personal:default`），denied → 403；实体数据的
///   scope 过滤由 `entities_for`/`relations_from_entities` 天然收口
///   （不做 graph_hits 的 personal 前缀门——显式查询面语义）；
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
    // scope 归一 + Reader 门
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return d.rest();
    }
    match st.lt.entity_neighborhood(&p.seed, &scope, hops).await {
        // 双 miss（canonical + 别名）→ 404（判定源在 core）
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
