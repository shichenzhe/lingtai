//! 在线反馈信号（spec 2026-11-26 §2）：采集端点 + summary 聚合下钻。
//! 信号 = events 行（kind=memory.feedback）——`/api/stats` 五键冻结不动，
//! 本模块独立端点。聚合走 list_events_by_kind 拉取 + 内存 per-memory
//! 计票（FETCH_CAP 量级护栏，超量级 SQL GROUP BY 二期）。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Extension;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use lingtai_memory::events::EVENT_MEMORY_FEEDBACK;
use lingtai_store::backend::{Role, TimeRange};
use lingtai_types::model::CoreError;
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::api::{actor_of, error_response, guard_of};
use crate::auth::AuthContext;

/// 聚合拉取护栏（spec §0 R-5 已知边界①）。
pub(crate) const FETCH_CAP: u32 = 10_000;
/// per-memory 截断缺省与上限。
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/feedback", post(post_feedback))
        .route("/api/feedback/summary", get(summary))
}

#[derive(Deserialize)]
struct FeedbackRequest {
    memory_id: String,
    signal: String,
    #[serde(default)]
    query: Option<String>,
    /// 去偏溯源加性键（spec 2026-12-08-exposure-signals）：该命中在
    /// 检索结果的 1 起序位（≥1；缺省 = 未给）。
    #[serde(default)]
    rank: Option<u32>,
    /// 信号来源 "manual"|"agent"|"hook"（缺省 manual；枚举校验在门面）。
    #[serde(default)]
    source: Option<String>,
}

/// 采集 body 解析（沿 api/handoffs.rs `handoff_body_json` 先例——不走 Json 提取器）：
/// 提取器缺字段是 422 裸面（与端点其余 400 JSON 形态不一致），此处收口为
/// 缺必填键/坏 JSON → [`CoreError::Invalid`] → 400 统一 `{"error"}` 体。
fn body_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> anyhow::Result<T> {
    serde_json::from_slice(body)
        .map_err(|e| CoreError::Invalid(format!("请求体 JSON 解析失败：{e}")).into())
}

/// POST /api/feedback：Reader-on-条目scope（能读即可评——反馈是信号非
/// 内容写；不校验可见性会让越权探测 memory_id 存在性）。门序：body 解析
/// 400 → 枚举 400 → get 404 → reader 403 → 门面落库。
async fn post_feedback(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let req: FeedbackRequest = match body_json(&body) {
        Ok(r) => r,
        Err(e) => return error_response(e),
    };
    if req.signal != "adopted" && req.signal != "rejected" {
        return error_response(anyhow::Error::new(CoreError::Invalid(
            "signal must be \"adopted\" or \"rejected\"".to_string(),
        )));
    }
    let lt = Arc::clone(&st.lt);
    let old = match lt.get(&req.memory_id).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_response(anyhow::Error::new(CoreError::NotFound(format!(
                "memory {}",
                req.memory_id
            ))));
        }
        Err(e) => return error_response(e),
    };
    if let Some(d) = guard.denied(&old.scope, Role::Reader) {
        return d.rest();
    }
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    match lt
        .feedback(
            &req.memory_id,
            &req.signal,
            req.query.as_deref(),
            req.rank,
            req.source.as_deref(),
            &actor,
        )
        .await
    {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({"recorded": true}))).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Deserialize)]
struct SummaryQuery {
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Serialize)]
struct MemoryFeedbackRow {
    memory_id: String,
    title: Option<String>,
    scope: String,
    adopted: u64,
    rejected: u64,
    last_signal_at: String,
}

#[derive(Serialize)]
struct SummaryResponse {
    total: u64,
    adopted: u64,
    rejected: u64,
    memories: Vec<MemoryFeedbackRow>,
}

/// GET /api/feedback/summary（两遍法）：①kind 拉取 → at 窗过滤 →
/// per-memory 计票；②`memories_by_ids` 回查 → scope 前缀过滤 +
/// [`ScopeGuard::scope_view`] 行级可见性过滤（防侧信道——普通用户不见
/// 他人 personal 行；超管/无鉴权 None = 全可见，沿 /api/search 口径）→
/// ③三总量在可见 id 集上**求和重算**（被过滤/物理缺席记忆的信号从总量
/// 剔除）；④净负优先排序（rejected−adopted 降序，同差 last_signal_at
/// 降序）→ limit 截断（总量不随截断收敛）。脏 payload（缺键/非枚举）
/// 跳过不炸聚合——正常路径门面是唯一写入者，三键恒在。
async fn summary(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<SummaryQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // since/until 空串守卫与 TimeRange 解析沿 /api/search 既有口径
    for (name, v) in [("since", &p.since), ("until", &p.until)] {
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
    let range = match TimeRange::parse_opt(p.since.as_deref(), p.until.as_deref()) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let lt = Arc::clone(&st.lt);
    let events = match lt
        .store
        .list_events_by_kind(EVENT_MEMORY_FEEDBACK, FETCH_CAP)
        .await
    {
        Ok(ev) => ev,
        Err(e) => return error_response(e),
    };
    // 第一遍：窗过滤 + per-memory (adopted, rejected, last_at) 计票。
    // 区间判定 = TimeRange::contains_created（core 唯一闭区间口，名带
    // created 但实现是规范 RFC3339 定宽串的通用字典序比较——events.at
    // 与 created_at 同为 now_rfc3339/ts_str 归一形态，直接适用）
    let mut agg: HashMap<String, (u64, u64, String)> = HashMap::new();
    for ev in &events {
        if let Some(r) = &range {
            if !r.contains_created(&ev.at) {
                continue;
            }
        }
        let Some(mid) = ev.payload.get("memory_id").and_then(|v| v.as_str()) else {
            continue;
        };
        let is_adopted = match ev.payload.get("signal").and_then(|v| v.as_str()) {
            Some("adopted") => true,
            Some("rejected") => false,
            _ => continue,
        };
        let e = agg.entry(mid.to_string()).or_insert((0, 0, ev.at.clone()));
        if is_adopted {
            e.0 += 1;
        } else {
            e.1 += 1;
        }
        if ev.at > e.2 {
            e.2 = ev.at.clone();
        }
    }
    // 第二遍：回查记忆行 → scope 前缀 + 可见性过滤 → 可见行与三总量
    // （可见口径求和；物理缺席 id 不在回查结果里，静默剔除不计总量）
    let ids: Vec<String> = agg.keys().cloned().collect();
    let rows = match lt.store.memories_by_ids(&ids).await {
        Ok(r) => r,
        Err(e) => return error_response(e),
    };
    let view = guard.scope_view();
    let mut total = 0u64;
    let mut adopted = 0u64;
    let mut rejected = 0u64;
    let mut out: Vec<MemoryFeedbackRow> = Vec::new();
    for m in rows {
        if let Some(s) = p.scope.as_deref() {
            if !m.scope.starts_with(s) {
                continue;
            }
        }
        if let Some(v) = view.as_ref() {
            if !v.is_visible(&m.scope) {
                continue;
            }
        }
        let Some((a, r, last)) = agg.get(&m.id).map(|e| (e.0, e.1, &e.2)) else {
            continue;
        };
        total += a + r;
        adopted += a;
        rejected += r;
        out.push(MemoryFeedbackRow {
            memory_id: m.id,
            title: m.title,
            scope: m.scope,
            adopted: a,
            rejected: r,
            last_signal_at: last.clone(),
        });
    }
    // 净负优先（rejected−adopted 降序）：差值转 i64 再比——u64 直减在
    // 净正记忆（adopted > rejected）上 debug 断言下溢
    let net = |r: &MemoryFeedbackRow| r.rejected as i64 - r.adopted as i64;
    out.sort_by(|x, y| {
        net(y)
            .cmp(&net(x))
            .then_with(|| y.last_signal_at.cmp(&x.last_signal_at))
    });
    let limit = p.limit.unwrap_or(DEFAULT_LIMIT).min(MAX_LIMIT);
    out.truncate(limit);
    (
        StatusCode::OK,
        Json(SummaryResponse {
            total,
            adopted,
            rejected,
            memories: out,
        }),
    )
        .into_response()
}
