//! 归档行的恢复转移端点 `POST /api/memories/{id}/restore`：只翻状态位（目标 = 归档前
//! 那一版的状态）、不撤回归档后的编辑；当前行先再快照、落 `memories.restored` 审计事件。
//! 与回滚端点同一个 DTO、同一道裁决级门；深语义见 docs/api.md「版本与回滚」。

use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lingtai_store::backend::Role;
use lingtai_types::model::CoreError;
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::memories::prefetch_denied;
use super::{actor_of, error_response, guard_of, to_dto};

/// `POST /api/memories/{id}/restore` 的请求体（可选）：`expected_latest_version` 是调用方声明的
/// 链上最新快照号——恢复事务内在行锁之后比对，不符 409、什么都不写。键缺席、键值为 `null`、
/// 空 body 与 `{}` 同义 = 不带前置条件；语义见 docs/api.md。
#[derive(Deserialize)]
struct RestoreRequest {
    #[serde(default)]
    expected_latest_version: Option<i64>,
}

/// 恢复请求体 → 期望值：空 body → `None`；非空 body 必须解得出 [`RestoreRequest`]，解不出
/// 答 `Invalid`（400）——不静默当成「不带键」，那会让调用方以为前置条件生效了。
fn restore_expectation(body: &[u8]) -> anyhow::Result<Option<i64>> {
    if body.is_empty() {
        return Ok(None);
    }
    let req: RestoreRequest = serde_json::from_slice(body)
        .map_err(|e| CoreError::Invalid(format!("invalid restore body: {e}")))?;
    Ok(req.expected_latest_version)
}

/// POST /api/memories/{id}/restore：归档行的恢复转移——只翻状态位、不撤回归档后的编辑，当前行
/// 先再快照。裁决级操作 = admin（与回滚同一道门）；可选请求体见 [`RestoreRequest`]，非 archived
/// 行与已应用的提案行 422。判定次序照回滚处理函数：403 → 400 → 404 → 422 / 409。
pub(super) async fn restore(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let lt = Arc::clone(&st.lt);
    // 鉴权门与判定次序照回滚处理函数：预取走无副作用读；缺 id 的 404 由服务层给，排在
    // 请求体解析之后；越权者拿 403（请求体形态差异不另开响应面）
    let quiet = lt.store.get_memory_quiet(&id).await;
    let quiet_scope = match &quiet {
        Ok(Some(m)) => Some(m.scope.clone()),
        _ => None,
    };
    match prefetch_denied(quiet, &guard, Role::Admin) {
        Ok(Some(d)) => {
            super::memories::audit_status_denied(
                &lt,
                "restore",
                &id,
                &actor,
                quiet_scope.as_deref(),
            )
            .await;
            return d.rest();
        }
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
    let expected = match restore_expectation(&body) {
        Ok(e) => e,
        Err(e) => return error_response(e),
    };
    let res = lt
        .restore_archived_with_expectation(&id, &actor, expected)
        .await;
    match res {
        Ok(m) => (StatusCode::OK, Json(to_dto(&m))).into_response(),
        Err(e) => error_response(e),
    }
}
