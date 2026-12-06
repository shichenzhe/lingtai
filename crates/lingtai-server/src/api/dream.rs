use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_memory::Lingtai;
use lingtai_store::backend::Event;
use serde::Deserialize;

use crate::AppState;

use super::{error_response, stats_view};

// ---- dream runs 只读观测端点（spec 2026-11-28）----

/// 每 run 聚合的事件预算（列表路由取回窗口 = limit × 本值）：一轮 ≤
/// 九个 dream.* kind 各一（多 owner 轮 encode 逐 owner 分事件），16
/// 覆盖常规轮；超预算的深 run 在窗口内截尾（按 run_id 聚合不分裂，
/// 尾段 pass 缺席——低频形态，记 T5 报告）。
const DREAM_RUN_EVENT_BUDGET: u32 = 16;

/// 明细路由的单 run 取回上限（run 事件数为个位数量级，防御性上限）。
const DREAM_RUN_DETAIL_LIMIT: u32 = 512;

/// `GET /api/dream/runs` 查询参数。
#[derive(Deserialize)]
pub(super) struct DreamRunsQuery {
    #[serde(default)]
    limit: Option<u32>,
}

/// 按 run_id 聚合（保持首见序 = 最新 run 在前——输入为 `at DESC` 流，
/// [`StoreBackend::list_dream_run_events`] 确定性序）；**无 run_id 的行
/// 省略**（A4 前历史事件——legacy 桶裁定：不造伪 run，明细路由同不
/// 可达，记 T5 报告）。
fn group_dream_runs(evs: Vec<Event>) -> Vec<(String, Vec<Event>)> {
    let mut runs: Vec<(String, Vec<Event>)> = Vec::new();
    for e in evs {
        let Some(rid) = e.payload.get("run_id").and_then(|v| v.as_str()) else {
            continue;
        };
        match runs.iter_mut().find(|(r, _)| r == rid) {
            Some((_, group)) => group.push(e),
            None => runs.push((rid.to_string(), vec![e])),
        }
    }
    runs
}

/// run 行组装（列表与明细同构）：passes 时间升序（`at ASC, id ASC`——
/// 取回流为 `at DESC`，组内重排）、全 payload 透出、started_at /
/// ended_at 取首尾、pass_count 计数。
fn dream_run_row(run_id: &str, mut evs: Vec<Event>) -> serde_json::Value {
    evs.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.id.cmp(&b.id)));
    let passes: Vec<serde_json::Value> = evs
        .iter()
        .map(|e| serde_json::json!({"kind": e.kind, "at": e.at, "payload": e.payload}))
        .collect();
    serde_json::json!({
        "run_id": run_id,
        "started_at": evs.first().map(|e| e.at.clone()),
        "ended_at": evs.last().map(|e| e.at.clone()),
        "pass_count": passes.len(),
        "passes": passes,
    })
}

/// `GET /api/dream/runs?limit=`：dream run 聚合列表——events
/// 按 dream.* 倒序按 payload `run_id` 聚合，`limit` = 返回 run 行数上限
/// （缺省 20，钳 1..=100——conflicts 面同款）。裸数组响应
/// （`conflicts_list` 先例），最新 run 在前。**门形态沿 `/api/stats`**
/// （已认证全局门：跨 owner 只读观测聚合，reader 可见——内网
/// 口径；中间件 401 已拒未认证，handler 无逐 scope 判定）。
pub(super) async fn dream_runs_list(
    State(st): State<Arc<AppState>>,
    Query(p): Query<DreamRunsQuery>,
) -> Response {
    let limit = p.limit.unwrap_or(20).clamp(1, 100);
    let fetch = limit.saturating_mul(DREAM_RUN_EVENT_BUDGET);
    match st.lt.store.list_dream_run_events(None, fetch).await {
        Ok(evs) => {
            let rows: Vec<serde_json::Value> = group_dream_runs(evs)
                .into_iter()
                .take(limit as usize)
                .map(|(rid, group)| dream_run_row(&rid, group))
                .collect();
            (StatusCode::OK, Json(rows)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `GET /api/dream/runs/{id}`：单 run 全明细——run_id 精确
/// 过滤直取（SQL 侧 payload 键过滤，不受列表取回窗口深度限制）；
/// 未知 id / A4 前历史事件（无 run_id）→ 404。
pub(super) async fn dream_run_detail(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    match st
        .lt
        .store
        .list_dream_run_events(Some(&id), DREAM_RUN_DETAIL_LIMIT)
        .await
    {
        Ok(evs) if evs.is_empty() => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("dream run {id} 不存在（未知 id，或 A4 前历史事件无 run_id）")
            })),
        )
            .into_response(),
        Ok(evs) => (StatusCode::OK, Json(dream_run_row(&id, evs))).into_response(),
        Err(e) => error_response(e),
    }
}

// ---- 只读统计端点 GET /api/stats（wire 唯一授权扩展，既有契约不动） ----

/// 自动批质量三键扫描窗（每 kind 最近 N 条事件——聚合口径，非全表）。
const AUTO_REVIEW_SCAN: u32 = 2000;

/// 自动批质量三键（governance auto_approve 观测面，`/api/stats` additive
/// 段 `auto_review`）：扫描窗内——
/// - `auto_approved`：`memories.approved` 且 payload.reason 以
///   **`auto:confidence`** 前缀（用户面自动审签名；dream 管道的
///   `auto: encode` 等同前缀族不混入）的 memory_id 去重数；
/// - `conflict_opened_after`：其中被 `conflicts.opened` 指涉（payload
///   left/right 命中）的 opened 事件数；
/// - `feedback_rejected`：其中被 `memory.feedback` signal=rejected 指涉
///   的事件数。
///
/// 后两者即精度回流信号（阈值/floor 校准依据；口径是「已被证据推翻」
/// 而非「一定正确」——无后续信号 ≠ 无问题）。事件读失败照 stats 既有
/// 口径透传 500（聚合面不做静默降级）。
async fn auto_review_segment(lt: &Lingtai) -> anyhow::Result<serde_json::Value> {
    use std::collections::HashSet;
    let mut ids = HashSet::new();
    for ev in lt
        .store
        .list_events_by_kind(
            lingtai_memory::events::EVENT_MEMORIES_APPROVED,
            AUTO_REVIEW_SCAN,
        )
        .await?
    {
        let pid = ev.payload.get("memory_id").and_then(|v| v.as_str());
        let reason = ev.payload.get("reason").and_then(|v| v.as_str());
        if let (Some(id), Some(r)) = (pid, reason) {
            if r.starts_with("auto:confidence") {
                ids.insert(id.to_string());
            }
        }
    }
    let mut conflict = 0u64;
    for ev in lt
        .store
        .list_events_by_kind(
            lingtai_memory::events::EVENT_CONFLICT_OPENED,
            AUTO_REVIEW_SCAN,
        )
        .await?
    {
        let hit = ["left", "right"].iter().any(|k| {
            ev.payload
                .get(k)
                .and_then(|v| v.as_str())
                .map(|s| ids.contains(s))
                .unwrap_or(false)
        });
        conflict += hit as u64;
    }
    let mut rejected = 0u64;
    for ev in lt
        .store
        .list_events_by_kind(
            lingtai_memory::events::EVENT_MEMORY_FEEDBACK,
            AUTO_REVIEW_SCAN,
        )
        .await?
    {
        let hit = ev
            .payload
            .get("memory_id")
            .and_then(|v| v.as_str())
            .map(|s| ids.contains(s))
            .unwrap_or(false)
            && ev.payload.get("signal").and_then(|v| v.as_str()) == Some("rejected");
        rejected += hit as u64;
    }
    Ok(serde_json::json!({
        "auto_approved": ids.len(),
        "conflict_opened_after": conflict,
        "feedback_rejected": rejected,
    }))
}

/// GET /api/stats：只读统计——memories 总数与 by_type/by_status 分布、
/// transcripts / vectors 计数、dream 五级最新报告（events 回放，该级从未
/// 落事件 → null）、events_tail 最近 20 条 `{kind, actor, at}`（最新在前）。
/// 跨库只读聚合走**已认证全局门**（无逐 scope 判定——内网口径，
/// reader 可见，README 治理节注明；中间件 401 已拒未认证）。
/// 反馈隔离回流段扫描窗（与 [`AUTO_REVIEW_SCAN`] 同口径独立常量）。
const FEEDBACK_SCAN: u32 = 2000;

/// 失效摘要段扫描窗（同口径独立常量）。
const INVALIDATION_SCAN: u32 = 2000;

/// 失效摘要段（`/api/stats` additive `invalidation` 段，M101 A5-4/C4
/// 「审 100 条没人干，看一条异常率摘要有人干」）：扫 dream 自动失效的
/// 质量观测面——分列计数 = `memories.invalidated` 且 actor=="dream" 按
/// reason 落款前缀归类（前缀与版本链抑制判定同源单点）；`vetoed` =
/// `memories.approved` reason `veto:` 前缀（人工否决恢复可观测——
/// 异常率的分母校正项）。
async fn invalidation_segment(lt: &Lingtai) -> anyhow::Result<serde_json::Value> {
    let (mut by_decay, mut by_feedback, mut by_audit) = (0u64, 0u64, 0u64);
    for ev in lt
        .store
        .list_events_by_kind(
            lingtai_memory::events::EVENT_MEMORIES_INVALIDATED,
            INVALIDATION_SCAN,
        )
        .await?
    {
        if ev.actor != "dream" {
            continue;
        }
        let Some(r) = ev.payload.get("reason").and_then(|v| v.as_str()) else {
            continue;
        };
        if r.starts_with("decay candidate: ") {
            by_decay += 1;
        } else if r.starts_with("feedback quarantine: ") {
            by_feedback += 1;
        } else if r.starts_with("audit: unverifiable") {
            by_audit += 1;
        }
    }
    let mut vetoed = 0u64;
    for ev in lt
        .store
        .list_events_by_kind(
            lingtai_memory::events::EVENT_MEMORIES_APPROVED,
            INVALIDATION_SCAN,
        )
        .await?
    {
        let hit = ev
            .payload
            .get("reason")
            .and_then(|v| v.as_str())
            .is_some_and(|r| r.starts_with("veto:"));
        vetoed += hit as u64;
    }
    Ok(serde_json::json!({
        "auto_invalidated": by_decay + by_feedback + by_audit,
        "by_decay": by_decay,
        "by_feedback": by_feedback,
        "by_audit": by_audit,
        "vetoed": vetoed,
    }))
}

/// 反馈隔离回流段（`/api/stats` additive `feedback` 段，反馈隔离级的
/// 精度回流面）：扫描窗内——
/// - `quarantined`：`conflicts.opened` 带 `trigger:"feedback"` additive
///   键的 left memory_id **去重数**（audit 面同名 kind 不带键，不混入）；
/// - `resolved_confirm` / `resolved_dismiss`：上述行的
///   `conflicts.resolved` 按 `conflict_id` 关联的裁决去向（confirm =
///   维持移除 / dismiss = 恢复）——dismiss 占比即隔离误伤率的代理
///   观测（校准 rejected_floor/actors_floor 的依据）；
/// - `rejected_queries`：`memory.feedback` rejected 信号的 distinct
///   query 数（query 级问题的零 wire 观测面——query 维度问题在此
///   聚合可见）。
async fn feedback_segment(lt: &Lingtai) -> anyhow::Result<serde_json::Value> {
    use std::collections::{HashMap, HashSet};
    let mut fb_conflicts: HashMap<String, ()> = HashMap::new();
    let mut quarantined_ids: HashSet<String> = HashSet::new();
    for ev in lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_CONFLICT_OPENED, FEEDBACK_SCAN)
        .await?
    {
        if ev.payload.get("trigger").and_then(|v| v.as_str()) != Some("feedback") {
            continue;
        }
        if let Some(cid) = ev.payload.get("conflict_id").and_then(|v| v.as_str()) {
            fb_conflicts.insert(cid.to_string(), ());
        }
        if let Some(l) = ev.payload.get("left").and_then(|v| v.as_str()) {
            quarantined_ids.insert(l.to_string());
        }
    }
    // 全自动轮（M101 A5-1）不发 opened 事件——经 memories.invalidated
    // 单点事件按 reason 落款并入（两源合计，memory_id 去重防双计）。
    for ev in lt
        .store
        .list_events_by_kind(
            lingtai_memory::events::EVENT_MEMORIES_INVALIDATED,
            FEEDBACK_SCAN,
        )
        .await?
    {
        if ev.actor != "dream" {
            continue;
        }
        let is_fb = ev
            .payload
            .get("reason")
            .and_then(|v| v.as_str())
            .is_some_and(|r| r.starts_with("feedback quarantine: "));
        if is_fb {
            if let Some(id) = ev.payload.get("memory_id").and_then(|v| v.as_str()) {
                quarantined_ids.insert(id.to_string());
            }
        }
    }
    let (mut confirm, mut dismiss) = (0u64, 0u64);
    for ev in lt
        .store
        .list_events_by_kind(
            lingtai_memory::events::EVENT_CONFLICT_RESOLVED,
            FEEDBACK_SCAN,
        )
        .await?
    {
        let Some(cid) = ev.payload.get("conflict_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if !fb_conflicts.contains_key(cid) {
            continue;
        }
        match ev.payload.get("action").and_then(|v| v.as_str()) {
            Some("confirm") => confirm += 1,
            Some("dismiss") => dismiss += 1,
            _ => {}
        }
    }
    let mut queries: HashSet<String> = HashSet::new();
    for ev in lt
        .store
        .list_events_by_kind(lingtai_memory::events::EVENT_MEMORY_FEEDBACK, FEEDBACK_SCAN)
        .await?
    {
        if ev.payload.get("signal").and_then(|v| v.as_str()) != Some("rejected") {
            continue;
        }
        if let Some(q) = ev
            .payload
            .get("query")
            .and_then(|v| v.as_str())
            .filter(|q| !q.is_empty())
        {
            queries.insert(q.to_string());
        }
    }
    Ok(serde_json::json!({
        "quarantined": quarantined_ids.len(),
        "resolved_confirm": confirm,
        "resolved_dismiss": dismiss,
        "rejected_queries": queries.len(),
    }))
}

pub(super) async fn stats(State(st): State<Arc<AppState>>) -> Response {
    let combined = async {
        let v = stats_view(&st.lt).await?;
        let auto_review = auto_review_segment(&st.lt).await?;
        let feedback = feedback_segment(&st.lt).await?;
        let mut invalidation = invalidation_segment(&st.lt).await?;
        // conflict_open 直接取现成 by_status 分布键（零扫描）
        let conflict_open = v
            .counts
            .memories_by_status
            .iter()
            .find(|(k, _)| k == "conflict")
            .map(|(_, n)| *n)
            .unwrap_or(0);
        invalidation["conflict_open"] = serde_json::json!(conflict_open);
        // （spec §七）：prospective 两键——pending（挂账未触发，
        // 无状态门——「配了没反应」排障面）+ fired_24h（24h 窗口内已
        // 触发未 ack）。now 服务端取（due_sched tick 同款形态）；dream
        // 五键不动（accept-m7 冻结断言）。
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let (pending, fired_24h) = st.lt.store.prospective_stats(&now).await?;
        anyhow::Ok((v, auto_review, feedback, invalidation, pending, fired_24h))
    }
    .await;
    match combined {
        Ok((v, auto_review, feedback, invalidation, pending, fired_24h)) => {
            // （M98）LLM 用量进程内快照——additive 段消费
            let (llm_calls, llm_prompt, llm_completion) = lingtai_llm::LlmMeter::snapshot();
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
                    // （M113/R7-J）additive 三组时序段：30 天零日补齐
                    // （approved = memories.approved + conflicts.resolved
                    // 合并——人工审核裁决审计面一列承载）
                    "daily": {
                        "days": v.daily.days,
                        "added": v.daily.added,
                        "approved": v.daily.approved,
                        "opened": v.daily.opened,
                    },
                    "dream": dream,
                    "events_tail": tail,
                    "auto_review": auto_review,
                    "feedback": feedback,
                    // （M101 A5-4/C4）additive 失效摘要段：dream 自动失效
                    // 分列 + 人工否决计数；conflict_open = 现成 by_status 键
                    "invalidation": invalidation,
                    // （M101 C5）additive 认证安全段：节流器/限流器内存
                    // 计数直读（不扫事件；双限流器关 = 0）
                    "auth": {
                        "invalid_token_5m": st.auth_fail.window_total(),
                        "anon_throttled": st
                            .rate_limiter
                            .as_ref()
                            .map(|s| {
                                s.anon_throttled
                                    .load(std::sync::atomic::Ordering::Relaxed)
                            })
                            .unwrap_or(0),
                    },
                    // （spec §七）：additive 顶层段——排障定位
                    // 「配了没反应」：pending 不动 = 没进扫描面（pending
                    // 待审），fired_24h 有数 = fire 了没消费。
                    "prospective": {
                        "pending": pending,
                        "fired_24h": fired_24h,
                    },
                    // （M98）additive LLM 用量段：进程内总账
                    // （complete_with_usage 唯一写点），进程生命周期累计、
                    // 重启清零；usage 缺失端 tokens 按 0 计——调用事实本身
                    // 计量（approximate: true 如实声明）。
                    "llm_usage": {
                        "approximate": true,
                        "reset": "process",
                        "calls": llm_calls,
                        "prompt_tokens": llm_prompt,
                        "completion_tokens": llm_completion,
                    },
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}
