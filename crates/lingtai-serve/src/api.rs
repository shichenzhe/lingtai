//! REST API（前缀 `/api`）：search / memories get+add / capture / index。
//!
//! 写路径（add/capture/get）复用 `AppState.mcp.backend`（DirectBackend，
//! 与 MCP 工具同一行为：默认 scope 回填、校验、spawn_blocking 包裹）；
//! capture 的 kind="transcript" 分流按 (machine, session_id) upsert——
//! 同会话重传全量只留最新一行（M2-2 服务端去重），其余 kind 落 events 不变；
//! search 与 index 需要 limit/max_lines 精确控制，直连 `Lingtai`。
//!
//! 错误 → 状态码映射：`CoreError::Invalid`（调用方输入问题）与查询语法错误
//! → 400，`CoreError::NotFound` → 404，其余 → 500（body 通用文案，细节只进
//! 日志）；JSON 反序列化失败由 axum 提取器给 4xx。

use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use lingtai_core::index::MemFilter;
use lingtai_core::model::{CoreError, Memory, MemoryType};
use lingtai_mcp::{AddMemoryRequest, CaptureEvent, MemoryDto};
use serde::Deserialize;

use crate::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/search", get(search))
        .route("/api/memories", post(add_memory))
        .route("/api/memories/{id}", get(get_memory))
        .route("/api/capture", post(capture))
        .route("/api/index", get(index_view))
}

/// anyhow 错误 → (状态码, JSON body)。UI 复用同一映射。
/// - `CoreError::Invalid`（调用方输入问题）→ 400，`NotFound` → 404；
/// - tantivy 查询语法错误（用户 q 非法，如 `"` 或裸 `AND`）→ 400；
/// - 其余 → 500：body 只给通用文案（细节记入服务端日志，不向客户端外泄）。
pub(crate) fn error_response(e: anyhow::Error) -> Response {
    let (status, msg) = match e.downcast_ref::<CoreError>() {
        Some(CoreError::Invalid(m)) => (StatusCode::BAD_REQUEST, m.clone()),
        Some(CoreError::NotFound(m)) => (StatusCode::NOT_FOUND, m.clone()),
        _ if lingtai_core::index::is_query_syntax_error(&e) => {
            (StatusCode::BAD_REQUEST, format!("invalid query: {e}"))
        }
        _ => {
            tracing::error!(error = ?e, "request handler failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error".to_string())
        }
    };
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

fn join_error(e: tokio::task::JoinError) -> anyhow::Error {
    anyhow::Error::new(e)
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    r#type: Option<String>,
    scope: Option<String>,
    limit: Option<usize>,
}

async fn search(State(st): State<Arc<AppState>>, Query(p): Query<SearchQuery>) -> Response {
    let type_ = match p.r#type.as_deref().map(MemoryType::from_str).transpose() {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let filter = MemFilter {
        type_,
        status: None,
        scope: p.scope.clone(),
    };
    let limit = p.limit.unwrap_or(20).max(1); // 缺省 20，钳 ≥1
    let lt = Arc::clone(&st.lt);
    let q = p.q.clone();
    let res = tokio::task::spawn_blocking(move || {
        let hits = lt.search(&q, &filter, limit)?;
        // 命中后逐 id 回填 Dto（同 DirectBackend 回填模式，顺带刷新 last_accessed_at）
        let mut dtos = Vec::with_capacity(hits.len());
        for h in &hits {
            if let Some(m) = lt.get(&h.id)? {
                dtos.push(to_dto(&m));
            }
        }
        anyhow::Ok(dtos)
    })
    .await;
    match res {
        Ok(Ok(hits)) => (StatusCode::OK, Json(serde_json::json!({ "hits": hits }))).into_response(),
        Ok(Err(e)) => error_response(e),
        Err(e) => error_response(join_error(e)),
    }
}

async fn get_memory(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match st.mcp.backend.get(&id).await {
        Ok(Some(dto)) => (StatusCode::OK, Json(dto)).into_response(),
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("memory {id} not found") })),
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

async fn add_memory(
    State(st): State<Arc<AppState>>,
    Json(req): Json<AddMemoryRequest>,
) -> Response {
    // scope 缺省由后端 default_scope 回填（run() 默认 "personal:default"，
    // 与 MCP mem_add 工具同一回填点，status=pending、confidence=0.5）。
    match st.mcp.backend.add(req).await {
        Ok(dto) => (StatusCode::CREATED, Json(dto)).into_response(),
        Err(e) => error_response(e),
    }
}

async fn capture(State(st): State<Arc<AppState>>, Json(ev): Json<CaptureEvent>) -> Response {
    match st.mcp.backend.capture(ev).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize)]
struct IndexQuery {
    scope: Option<String>,
    max_lines: Option<usize>,
}

async fn index_view(State(st): State<Arc<AppState>>, Query(p): Query<IndexQuery>) -> Response {
    let scope = p.scope.unwrap_or_else(|| "personal:default".into());
    let max_lines = p.max_lines.unwrap_or(200).max(1);
    let lt = Arc::clone(&st.lt);
    let res = tokio::task::spawn_blocking(move || lt.index_view(&scope, max_lines)).await;
    match res {
        Ok(Ok(md)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/markdown")],
            md,
        )
            .into_response(),
        Ok(Err(e)) => error_response(e),
        Err(e) => error_response(join_error(e)),
    }
}

/// `core::Memory` → 跨边界 DTO（与 lingtai-mcp DirectBackend 的投影一致）。
fn to_dto(m: &Memory) -> MemoryDto {
    MemoryDto {
        id: m.id.clone(),
        type_: m.type_.as_str().to_string(),
        scope: m.scope.clone(),
        title: m.title.clone(),
        body: m.body.clone(),
        confidence: m.confidence,
        status: m.status.as_str().to_string(),
        tags: m.tags.clone(),
        sources: m.sources.clone(),
        modified_at: m.modified_at.clone(),
    }
}
