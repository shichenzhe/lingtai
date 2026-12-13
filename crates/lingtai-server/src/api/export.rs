//! `GET /api/export`：库级 Markdown 导出下载——`/app/export` 静态页的
//! 数据面（单用户/脚本化导出走 CLI `lingtai memory export`）。

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::AppState;
use crate::auth::AuthContext;

use super::error_response;

/// 查询串：`scope` 过滤（缺省全部；逗号多值 = 勾选多个范围）、
/// `with_transcripts` 真值形
/// （"1"/"on"/"true"/"yes"）、`max_chars` 截断上限（缺省沿 core 24k
/// 口径，0 = 不截断）。
#[derive(Deserialize)]
pub(super) struct ExportQuery {
    scope: Option<String>,
    with_transcripts: Option<String>,
    max_chars: Option<usize>,
}

/// 库级导出下载（仅超管，无鉴权模式 = 信任态开放）：`text/markdown`
/// 附件，内存拼装（管理员单次操作，库级数据量峰值可接受）。
pub(super) async fn export_download(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<ExportQuery>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // scope 逗号多值（界面勾选多个范围；split_multi_param 铁则：逐段
    // trim、空段 / 超 64 段 400）
    let scopes = match super::search::split_multi_param(
        q.scope.as_deref().filter(|s| !s.trim().is_empty()),
        "scope",
    ) {
        Ok(list) => list,
        Err(resp) => return *resp,
    };
    let scope_label = scopes.as_ref().map(|l| l.join(", "));
    let with_t0 = q
        .with_transcripts
        .as_deref()
        .is_some_and(|v| matches!(v, "1" | "on" | "true" | "yes"));
    let max_chars = q
        .max_chars
        .unwrap_or(lingtai_store::export::DEFAULT_TRANSCRIPT_MAX_CHARS);

    let mems = match st
        .lt
        .store
        .list_memories(None, None, scopes.as_deref(), None, None, u32::MAX, 0)
        .await
    {
        Ok(m) => m,
        Err(e) => return error_response(e),
    };
    let transcripts = if with_t0 {
        match st
            .lt
            .store
            .unprocessed_transcripts(None, u32::MAX, true)
            .await
        {
            Ok(t) => t,
            Err(e) => return error_response(e),
        }
    } else {
        Vec::new()
    };

    let now = chrono::Utc::now();
    let mut md = format!(
        "# lingtai memory export\n\n\
         - generated: {}\n\
         - scope filter: {}\n\
         - memories: {} rows（全状态）\n\
         - transcripts: {} rows{}\n\n\
         ## memories\n\n",
        now.to_rfc3339(),
        scope_label.as_deref().unwrap_or("(all)"),
        mems.len(),
        // 附带底账时明示跨 owner：底账部分不受 scope 过滤
        transcripts.len(),
        if with_t0 {
            "（全部所有者，不受 scope 过滤）"
        } else {
            "（未含）"
        }
    );
    for m in &mems {
        // 标题行防换行破坏结构（Content-Type 是 text/markdown，无 XSS 面）
        let title = lingtai_store::export::label(m).replace(['\n', '\r'], " ");
        md.push_str(&format!(
            "### {} · {}\n\n{}\n\n---\n\n",
            m.id,
            title,
            lingtai_store::export::memory_md(m)
        ));
    }
    if with_t0 {
        md.push_str("## transcripts\n\n");
        for t in &transcripts {
            md.push_str(&format!(
                "### {} · owner={}\n\n{}\n\n---\n\n",
                t.id,
                t.owner,
                lingtai_store::export::transcript_md(t, max_chars)
            ));
        }
    }

    let filename = format!("lingtai-export-{}.md", now.format("%Y%m%d-%H%M%S"));
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                "text/markdown; charset=utf-8".to_string(),
            ),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
        ],
        md,
    )
        .into_response()
}
