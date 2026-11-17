//! REST API（前缀 `/api`）：search / memories get+add+list+patch / 审核
//! （status 翻转 / versions / rollback）/ capture / index / embed-backfill /
//! upsert-by-source（M2-10 watch 同步；R-M2-15 服务端 mtime 终审仲裁）。
//!
//! 写路径（add/capture/get）复用 `AppState.mcp.backend`（DirectBackend，
//! 与 MCP 工具同一行为：默认 scope 回填、校验；add 成功后内联嵌入，
//! M2-9 R-M2-7）；
//! capture 的 kind="transcript" 分流按 (machine, session_id) upsert——
//! 同会话重传全量只留最新一行（M2-2 服务端去重），其余 kind 落 events 不变；
//! search 走 `Lingtai::hybrid_search`（M2-9：向量召回 + RRF + 条件 rerank；
//! 未配置 embedder 时等价 BM25，wire 不变），index 需要 limit/max_lines
//! 精确控制，直连 `Lingtai`；
//! 审核/版本端点（PATCH/status/rollback/versions/list）走 `Lingtai` 门面
//! （M2-6：状态变更同步索引，R-M2-4），actor 取 `x-lingtai-actor` 头
//! （缺省 "human:anonymous"）。
//! M3-1 起 store 数据面经 async trait（阻塞池桥接在 SQLite 实现内部），
//! 处理器直接 await。
//! M9-T2 起：`/api/acl` 管理端点（GET 列表 / PUT 落行 / DELETE 删行，
//! 仅超管——见 [`crate::auth::acl_management_denied`]；执行面矩阵在 T3）。
//!
//! 错误 → 状态码映射：`CoreError::Invalid`（调用方输入问题）与查询语法错误
//! → 400，`CoreError::NotFound` → 404，状态机非法转换（archived→其他）
//! → 422，其余 → 500（body 通用文案，细节只进日志）；
//! JSON 反序列化失败由 axum 提取器给 4xx。

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use lingtai_core::Lingtai;
use lingtai_core::backend::Role;
use lingtai_core::index::MemFilter;
use lingtai_core::model::{CoreError, Memory, MemoryStatus, MemoryType, NewMemory};
use lingtai_mcp::{AddMemoryRequest, CaptureEvent, MemoryDto};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{AuthContext, acl_management_denied};

/// `/api/*` 响应头名（M4-B3 / R-M4-2）：`x-lingtai-storage: sqlite|postgres`。
pub(crate) const STORAGE_HEADER: &str = "x-lingtai-storage";

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/search", get(search))
        .route("/api/memories", post(add_memory).get(list_memories))
        .route("/api/memories/upsert-by-source", post(upsert_by_source))
        .route("/api/memories/{id}", get(get_memory).patch(patch_memory))
        .route("/api/memories/{id}/status", post(set_status))
        .route("/api/memories/{id}/versions", get(versions))
        .route("/api/memories/{id}/rollback/{version_no}", post(rollback))
        .route("/api/capture", post(capture))
        .route("/api/index", get(index_view))
        .route("/api/admin/embed-backfill", post(embed_backfill))
        // M7-T2：只读统计端点（wire 唯一授权扩展，M1 契约不动）
        .route("/api/stats", get(stats))
        // M9-T2：scope ACL 管理端点（仅超管，v1 简化裁定）
        .route("/api/acl", get(acl_list))
        .route(
            "/api/acl/{scope}",
            axum::routing::put(acl_put).delete(acl_delete),
        )
}

/// M4-B3 中间件本体（挂在 [`crate::build_router`] 的 api 子路由上）：
/// `/api/*` 响应统一注入只读头 `x-lingtai-storage`（值取 store 的后端
/// 标识，doctor 后端探测同源）。只增不改、无状态、不挑状态码——错误
/// 响应同样携带；向后兼容 wire（R-M4-2 唯一例外）。
pub(crate) async fn storage_header_mw(
    State(st): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let mut resp = next.run(req).await;
    // from_static 不失败；值域 {"sqlite","postgres"} 均为合法 ASCII 静态串
    resp.headers_mut().insert(
        HeaderName::from_static(STORAGE_HEADER),
        HeaderValue::from_static(st.lt.store.backend_name()),
    );
    resp
}

/// anyhow 错误 → (状态码, JSON body)。UI 复用同一映射。
/// - `CoreError::Invalid`（调用方输入问题）→ 400，`NotFound` → 404；
/// - tantivy 查询语法错误（用户 q 非法，如 `"` 或裸 `AND`）→ 400；
/// - 其余 → 500：body 只给通用文案（细节记入服务端日志，不向客户端外泄）。
pub(crate) fn error_response(e: anyhow::Error) -> Response {
    let (status, msg) = match e.downcast_ref::<CoreError>() {
        Some(CoreError::Invalid(m)) => (StatusCode::BAD_REQUEST, m.clone()),
        Some(CoreError::NotFound(m)) => (StatusCode::NOT_FOUND, m.clone()),
        // 状态机拒绝（archived 守卫，T-C4）：store 层原子判负的过期/非法写
        Some(CoreError::IllegalTransition(m)) => (StatusCode::UNPROCESSABLE_ENTITY, m.clone()),
        _ if lingtai_core::index::is_query_syntax_error(&e) => {
            (StatusCode::BAD_REQUEST, format!("invalid query: {e}"))
        }
        _ => {
            tracing::error!(error = ?e, "request handler failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error".to_string(),
            )
        }
    };
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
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
    // 混合检索（M2-9）：向量召回 + RRF 融合 + 条件 rerank；未配置 embedder
    // 时门面内部等价纯 BM25——wire 不变，仅排序变优。查询语法错误仍映射 400。
    let hits = match lt.hybrid_search(&q, &filter, limit).await {
        Ok(h) => h,
        Err(e) => return error_response(e),
    };
    // 命中后逐 id 回填 Dto（同 DirectBackend 回填模式，顺带刷新 last_accessed_at）
    let res: anyhow::Result<Vec<MemoryDto>> = async {
        let mut dtos = Vec::with_capacity(hits.len());
        for h in &hits {
            if let Some(m) = lt.get(&h.id).await? {
                dtos.push(to_dto(&m));
            }
        }
        Ok(dtos)
    }
    .await;
    match res {
        Ok(hits) => (StatusCode::OK, Json(serde_json::json!({ "hits": hits }))).into_response(),
        Err(e) => error_response(e),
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

// ---- M2-6：审核/版本端点（走门面：store 写成功后同步索引，R-M2-4） ----

/// `x-lingtai-actor` 头 → actor；缺省 "human:anonymous"。
fn actor_of(headers: &HeaderMap) -> String {
    headers
        .get("x-lingtai-actor")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| "human:anonymous".into())
}

/// PATCH /api/memories/{id}：部分更新——body 中出现的字段更新
/// （title/body/tags/confidence/type），未出现的字段保留旧值（scope/status/
/// sources 不经 PATCH）；版本链 +1，actor 取 x-lingtai-actor。
/// merged 携带 get 时刻的 status：get→act 之间被并发归档时，store 层
/// archived 守卫原子拒写 → 422（T-C4，T6-M1 TOCTOU 收口）；稳态下编辑
/// 已归档条目（status 原样携带 archived）不受影响。
#[derive(Deserialize)]
struct PatchMemoryRequest {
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
}

async fn patch_memory(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<PatchMemoryRequest>,
) -> Response {
    let type_ = match req.type_.as_deref().map(MemoryType::from_str).transpose() {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let actor = actor_of(&headers);
    let lt = Arc::clone(&st.lt);
    let res: anyhow::Result<(MemoryDto, bool)> = async {
        let old = lt
            .get(&id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        let merged = NewMemory {
            type_: type_.unwrap_or_else(|| old.type_.clone()),
            scope: old.scope.clone(),
            title: req.title.clone().or_else(|| old.title.clone()),
            body: req.body.clone().unwrap_or_else(|| old.body.clone()),
            confidence: req.confidence.unwrap_or(old.confidence),
            status: old.status.clone(),
            tags: req.tags.clone().unwrap_or_else(|| old.tags.clone()),
            sources: old.sources.clone(),
        };
        // 嵌入文本 = title+\n\n+body：两者任一变化都需要重嵌（覆盖向量行）
        let reembed = merged.body != old.body || merged.title != old.title;
        let updated = lt
            .update(&id, &merged, &actor, lingtai_core::reasons::EDIT_VIA_PATCH)
            .await?;
        Ok((to_dto(&updated), reembed))
    }
    .await;
    match res {
        Ok((dto, reembed)) => {
            // R-M2-7 落点：改 body/title 后内联重新嵌入；失败仅 warn 不阻断响应
            if reembed {
                if let Err(e) = st.lt.embed_memory(&dto.id).await {
                    tracing::warn!(memory_id = %dto.id, error = %e,
                        "re-embed after PATCH failed; vector stale until next backfill");
                }
            }
            (StatusCode::OK, Json(dto)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// POST /api/memories/{id}/status：{status, reason?}。reason 缺省（或
/// 空串）时落实义默认 "status change via REST"（T6-M3：版本链不落无
/// 信息量的空串）。非法转换 422——
/// 简化状态机：仅 archived→其他一律拒绝（复活走 rollback），其余转换均合法
/// （pending→active=批准、→archived=驳回、active→conflict=标记矛盾、
/// conflict→active=裁决通过 等）。archived 守卫由 store 层单事务条件更新
/// 原子判定（T-C4，T6-M1：get→act 竞态不再复活归档行），拒绝经
/// CoreError::IllegalTransition → 422；缺 id → NotFound → 404。
#[derive(Deserialize)]
struct SetStatusRequest {
    status: String,
    #[serde(default)]
    reason: Option<String>,
}

async fn set_status(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SetStatusRequest>,
) -> Response {
    let target = match MemoryStatus::from_str(&req.status) {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let actor = actor_of(&headers);
    // 缺省/空串 reason → 实义默认（T6-M3）
    let reason = req
        .reason
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| "status change via REST".to_string());
    let lt = Arc::clone(&st.lt);
    let res = lt.set_status(&id, target, &actor, &reason).await;
    match res {
        Ok(m) => (StatusCode::OK, Json(to_dto(&m))).into_response(),
        Err(e) => error_response(e),
    }
}

/// GET /api/memories/{id}/versions：[{version_no, actor, reason, at}] 升序。
#[derive(serde::Serialize)]
struct VersionDto {
    version_no: i64,
    actor: String,
    reason: Option<String>,
    at: String,
}

async fn versions(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let lt = Arc::clone(&st.lt);
    let res: anyhow::Result<Vec<VersionDto>> = async {
        Ok(lt
            .versions_of(&id)
            .await?
            .into_iter()
            .map(|(version_no, actor, reason, at)| VersionDto {
                version_no,
                actor,
                reason,
                at,
            })
            .collect())
    }
    .await;
    match res {
        Ok(vs) => (StatusCode::OK, Json(vs)).into_response(),
        Err(e) => error_response(e),
    }
}

/// POST /api/memories/{id}/rollback/{version_no}：快照整体覆盖（含状态——
/// archived 的复活正门），当前行先再快照（版本链 +1）。
async fn rollback(
    State(st): State<Arc<AppState>>,
    Path((id, version_no)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Response {
    let actor = actor_of(&headers);
    let lt = Arc::clone(&st.lt);
    let res = lt.rollback(&id, version_no, &actor).await;
    match res {
        Ok(m) => (StatusCode::OK, Json(to_dto(&m))).into_response(),
        Err(e) => error_response(e),
    }
}

/// GET /api/memories?type=&status=&scope=&limit=&offset=：审核列表
/// （Ruling R-M2-1，T8 gen 消费；不按检索可见性过滤——archived/conflict
/// 也要能列出），按 modified_at DESC, id ASC（确定性）；limit 默认 100、
/// 钳制 ≥1；offset 可选（缺省 0，T-B1 分页窗口——与 limit 组合翻页）。
///
/// 空串参数语义统一（R-FU-2 严格式，T-B1）：`type`/`status`/`scope`
/// 出现但为空串（或纯空白）一律 400——过滤参数只有"省略 = 不过滤"一种
/// 免过滤形态，与未知枚举值同列调用方输入错误。
#[derive(Deserialize)]
struct ListQuery {
    r#type: Option<String>,
    status: Option<String>,
    scope: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

async fn list_memories(State(st): State<Arc<AppState>>, Query(p): Query<ListQuery>) -> Response {
    // 空串守卫先于枚举解析（type/status 空串本就会被 from_str 拒绝，
    // 此处显式统一三参口径，错误消息直指空参数本身）
    for (name, v) in [
        ("type", &p.r#type),
        ("status", &p.status),
        ("scope", &p.scope),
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
    let type_ = match p.r#type.as_deref().map(MemoryType::from_str).transpose() {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let status = match p.status.as_deref().map(MemoryStatus::from_str).transpose() {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let limit = u32::try_from(p.limit.unwrap_or(100).max(1)).unwrap_or(u32::MAX);
    let offset = u32::try_from(p.offset.unwrap_or(0)).unwrap_or(u32::MAX);
    let lt = Arc::clone(&st.lt);
    let res: anyhow::Result<Vec<MemoryDto>> = async {
        let mems = lt
            .store
            .list_memories(
                type_.as_ref(),
                status.as_ref(),
                p.scope.as_deref(),
                limit,
                offset,
            )
            .await?;
        Ok(mems.iter().map(to_dto).collect())
    }
    .await;
    match res {
        Ok(dtos) => (StatusCode::OK, Json(dtos)).into_response(),
        Err(e) => error_response(e),
    }
}

async fn capture(State(st): State<Arc<AppState>>, Json(ev): Json<CaptureEvent>) -> Response {
    match st.mcp.backend.capture(ev).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

// ---- M2-10：watch 跨机同步的 upsert 端点（R-M2-15 服务端 mtime 终审仲裁） ----

/// POST /api/memories/upsert-by-source：按 source 幂等落一条记忆
/// （`lingtai watch` push 的服务端落点）。
/// - sources 含该 source → 门面 `update`（保旧 status/confidence；title
///   缺省或空串同样保旧——T-B2，不得抹空；sources 并入；**tags 整体替换**
///   （请求给什么就是什么，缺省 = []）；旧行快照入版本链）——但先过两道
///   守卫（R-M2-15 服务端 mtime 终审仲裁，
///   终审 Important-2：客户端列表窗口（LIST_LIMIT 截断）之外的条目会被盲推，
///   时间仲裁收归服务端权威，旧内容绝不覆盖较新条目）：
///   - body 与条目相同 → **no-op**（不 update、不 bump modified_at、不留版本）；
///   - 条目 modified_at > 请求 mtime 且内容不同 → **拒更新**
///     （`skipped_stale: true`，客户端据此 warn 并等服务端内容 pull 落盘）；
/// - 否则 → 门面 `add`（status=Active、confidence=0.6、sources=[该 source]）。
///
/// add/update 两条路径成功后内联 `embed_memory`（失败仅 warn 不阻断响应，
/// R-M2-7 同款；守卫跳过的两分支不重嵌）；actor 固定 "watch"。
/// `mtime` 除参与仲裁外透传进版本链 reason 供溯源。
#[derive(Deserialize)]
struct UpsertBySourceRequest {
    source: String,
    #[serde(default)]
    title: Option<String>,
    body: String,
    /// 缺省 episodic（watch 映射规则 R-M2-11 下客户端恒发 episodic）
    #[serde(default, rename = "type")]
    type_: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    mtime: f64,
}

/// upsert 的分支结果（created/skipped 两个响应字段 + 是否需要重嵌的单点真源）。
enum UpsertAction {
    /// 新 source → add
    Created(lingtai_core::model::Memory),
    /// 既有条目 → update
    Updated(lingtai_core::model::Memory),
    /// 条目较新且内容不同 → 拒更新（R-M2-15）
    SkippedStale(lingtai_core::model::Memory),
    /// 内容相同 → no-op（防回环内容比对守门的服务端镜像）
    Unchanged(lingtai_core::model::Memory),
}

/// 条目 modified_at（RFC3339 UTC）→ epoch 秒；解析失败按 0（视为最旧——
/// 坏时间戳宁可放行更新也不误拒，与 watch 客户端 entry_epoch 同约定）。
fn rfc3339_epoch(s: &str) -> f64 {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.timestamp() as f64 + t.timestamp_subsec_nanos() as f64 / 1e9)
        .unwrap_or(0.0)
}

async fn upsert_by_source(
    State(st): State<Arc<AppState>>,
    Json(req): Json<UpsertBySourceRequest>,
) -> Response {
    let type_ = match MemoryType::from_str(req.type_.as_deref().unwrap_or("episodic")) {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let scope = req
        .scope
        .clone()
        .unwrap_or_else(|| st.mcp.default_scope.clone());
    let lt = Arc::clone(&st.lt);
    let res: anyhow::Result<UpsertAction> = async {
        // 判存：前缀扫描后逐条核对 sources **精确含**该 source
        // （memories_by_source 是前缀匹配，`lt:file:a.md` 会误中 `lt:file:a.md2`）
        let existing = {
            let ids = lt.store.memories_by_source(&req.source).await?;
            let mut found = None;
            for id in ids {
                if let Some(m) = lt.get(&id).await.ok().flatten() {
                    if m.sources.iter().any(|s| s == &req.source) {
                        found = Some(m);
                        break;
                    }
                }
            }
            found
        };
        match existing {
            Some(old) => {
                // R-M2-15 两道守卫（顺序：内容比对优先于时间仲裁）
                if old.body == req.body {
                    return Ok(UpsertAction::Unchanged(old));
                }
                if rfc3339_epoch(&old.modified_at) > req.mtime {
                    tracing::warn!(id = %old.id, push_mtime = req.mtime,
                        "upsert-by-source: entry newer than pushed mtime; \
                         keeping server version (skipped_stale)");
                    return Ok(UpsertAction::SkippedStale(old));
                }
                let mut sources = old.sources.clone();
                if !sources.contains(&req.source) {
                    sources.push(req.source.clone());
                }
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
                };
                let updated = lt
                    .update(
                        &old.id,
                        &merged,
                        "watch",
                        &lingtai_core::reasons::watch_upsert(req.mtime),
                    )
                    .await?;
                Ok(UpsertAction::Updated(updated))
            }
            None => {
                let m = lt
                    .add(NewMemory {
                        type_,
                        scope,
                        title: req.title.clone(),
                        body: req.body.clone(),
                        confidence: 0.6,
                        status: MemoryStatus::Active,
                        tags: req.tags.clone(),
                        sources: vec![req.source.clone()],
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
                // R-M2-7 落点（与 PATCH/direct add 同款）：内联 await 重嵌；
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
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- M2-9：向量回填端点（服务端持有 embedder；CLI `lingtai embed` 消费） ----

/// backfill 缺省批量（与 CLI `lingtai embed --batch` 缺省一致）。
const BACKFILL_DEFAULT_BATCH: usize = 32;

/// POST /api/admin/embed-backfill[?batch=N]：补齐缺失向量（幂等），
/// 响应 `{"embedded": n, "errors": m}`。未配置 `[llm.embedding]` 时 0/0。
#[derive(Deserialize)]
struct BackfillQuery {
    batch: Option<usize>,
}

async fn embed_backfill(
    State(st): State<Arc<AppState>>,
    Query(p): Query<BackfillQuery>,
) -> Response {
    let batch = p.batch.unwrap_or(BACKFILL_DEFAULT_BATCH).max(1);
    match st.lt.backfill_embeddings(batch).await {
        Ok(rep) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "embedded": rep.embedded,
                "errors": rep.errors,
            })),
        )
            .into_response(),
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

// ---- M7-T2：只读统计端点 GET /api/stats（wire 唯一授权扩展，M1 契约不动） ----

/// `events_tail` 条数（计划 JSON 定 20）。
const EVENTS_TAIL: u32 = 20;

/// dream 五级的 events kind（R-M7-3：dream 段从 events 表回放——单一
/// 事实源，不另存状态）。响应键取 kind 去 `dream.` 前缀
/// （encode / audit / upgrade / merge / decay）。
const DREAM_EVENT_KINDS: [&str; 5] = [
    "dream.encode",
    "dream.audit",
    "dream.upgrade",
    "dream.merge",
    "dream.decay",
];

/// 统计视图（`GET /api/stats` 与 UI `/stats` 共用一次读侧组装，只读不写）。
/// `dream` 固定五级序（级名 = kind 前缀剥离）；`tail` 为
/// `(id, kind, actor, at)` 最新在前（UI 侧不渲染 id）。
pub(crate) struct StatsView {
    pub counts: lingtai_core::backend::StatsCounts,
    pub dream: Vec<(&'static str, Option<serde_json::Value>)>,
    pub tail: Vec<(String, String, String, String)>,
}

/// 一次组装统计视图：`stats_counts` 单查询聚合 + dream 五级最新 payload
/// 回放 + 最近 20 条事件。
pub(crate) async fn stats_view(lt: &Lingtai) -> anyhow::Result<StatsView> {
    let counts = lt.store.stats_counts().await?;
    let kinds: Vec<String> = DREAM_EVENT_KINDS.iter().map(|s| s.to_string()).collect();
    let payloads = lt.store.latest_event_payloads(&kinds).await?;
    let dream = DREAM_EVENT_KINDS
        .iter()
        .zip(payloads)
        .map(|(kind, (_, payload))| (&kind["dream.".len()..], payload))
        .collect();
    let tail = lt.store.list_recent_events(EVENTS_TAIL).await?;
    Ok(StatsView {
        counts,
        dream,
        tail,
    })
}

/// GET /api/stats：只读统计——memories 总数与 by_type/by_status 分布、
/// transcripts / vectors 计数、dream 五级最新报告（events 回放，该级从未
/// 落事件 → null）、events_tail 最近 20 条 `{kind, actor, at}`（最新在前）。
async fn stats(State(st): State<Arc<AppState>>) -> Response {
    match stats_view(&st.lt).await {
        Ok(v) => {
            let dist = |pairs: &[(String, u64)]| -> serde_json::Value {
                serde_json::Value::Object(serde_json::Map::from_iter(
                    pairs.iter().map(|(k, n)| (k.clone(), serde_json::json!(n))),
                ))
            };
            let dream = serde_json::Value::Object(serde_json::Map::from_iter(v.dream.iter().map(
                |(level, payload)| {
                    (
                        (*level).to_string(),
                        payload.clone().unwrap_or(serde_json::Value::Null),
                    )
                },
            )));
            let tail: Vec<serde_json::Value> = v
                .tail
                .iter()
                .map(|(_id, kind, actor, at)| {
                    serde_json::json!({"kind": kind, "actor": actor, "at": at})
                })
                .collect();
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "memories": {
                        "total": v.counts.memories_total,
                        "by_type": dist(&v.counts.memories_by_type),
                        "by_status": dist(&v.counts.memories_by_status),
                    },
                    "transcripts": v.counts.transcripts,
                    "vectors": v.counts.vectors,
                    "dream": dream,
                    "events_tail": tail,
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- M9-T2：scope ACL 管理端点（仅超管，v1 简化裁定；T3 起矩阵执行） ----

/// ACL 行 wire 形态（字段序 scope/user/role，与 UI 表格同源）。
#[derive(serde::Serialize)]
struct AclDto {
    scope: String,
    user: String,
    role: &'static str,
}

/// GET /api/acl：全量 ACL 行（`(scope, user)` 升序）。
async fn acl_list(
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
/// username 白名单 + role 解析；用户可读错误消息（REST 400 体 / UI 横幅
/// 同源）。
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
    if user.is_empty() {
        return Err("acl user 不能为空".to_string());
    }
    if !crate::auth::valid_username(&user) {
        return Err(format!(
            "acl user {user:?} 非法：须匹配白名单 ^[a-z0-9][a-z0-9_-]{{0,31}}$\
             （与 [auth] tokens 的 username 同口径）"
        ));
    }
    let role = Role::from_str(role.trim()).map_err(|e| e.to_string())?;
    Ok((scope, user, role))
}

/// PUT /api/acl/{scope}：body `{user, role}`——同 `(scope, user)` UPSERT
/// 覆盖（校验见 [`acl_set_validate`]）。
#[derive(Deserialize)]
struct PutAclRequest {
    user: String,
    role: String,
}

async fn acl_put(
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
struct AclDeleteQuery {
    user: String,
}

async fn acl_delete(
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
