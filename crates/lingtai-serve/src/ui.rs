//! 只读 UI：搜索页 `/` 与记忆详情页 `/memories/{id}`。
//!
//! 零外部 JS/CDN，样式内嵌 `<style>`。XSS 规则（控制器补充）：
//! 所有动态文本先经 [`html_escape`]；snippet（tantivy `to_html()` 产物，
//! 含 `<b>` 高亮）经 [`snippet_to_html`]——先整体转义，再把 `&lt;b&gt;`/
//! `&lt;/b&gt;` 还原为 `<b>`/`</b>`（仅此两标签），其余一律保持转义。

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use lingtai_core::index::{MemFilter, SearchHit};
use lingtai_core::model::Memory;
use serde::Deserialize;

use crate::AppState;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(home))
        .route("/memories/{id}", get(detail))
}

/// HTML 转义：`& < > " '` 五个字符，其余原样。
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// snippet → 安全 HTML：先 [`html_escape`]，再仅还原 `<b>`/`</b>` 两个高亮标签。
pub fn snippet_to_html(s: &str) -> String {
    html_escape(s)
        .replace("&lt;b&gt;", "<b>")
        .replace("&lt;/b&gt;", "</b>")
}

const STYLE: &str = r#"<style>
:root { color-scheme: light dark; }
body { font: 15px/1.6 system-ui, "PingFang SC", sans-serif; margin: 2rem auto; max-width: 46rem; padding: 0 1rem; }
form { display: flex; gap: .5rem; margin: 1rem 0 1.5rem; }
input[name=q] { flex: 1; padding: .45rem .6rem; }
.hits { list-style: none; padding: 0; }
.hits li { border-block-end: 1px solid color-mix(in srgb, currentColor 15%, transparent); padding: .8rem 0; }
.hits a.title { font-weight: 600; text-decoration: none; }
.meta { color: color-mix(in srgb, currentColor 60%, transparent); font-size: .85rem; display: block; }
.snippet { margin: .3rem 0 0; }
table.fields { border-collapse: collapse; margin: 1rem 0; }
table.fields th, table.fields td { border: 1px solid color-mix(in srgb, currentColor 25%, transparent); padding: .3rem .6rem; text-align: left; vertical-align: top; }
table.fields th { width: 8rem; }
pre.body { white-space: pre-wrap; background: color-mix(in srgb, currentColor 6%, transparent); padding: .8rem; }
</style>"#;

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"zh\">\n<head>\n<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>{}</title>{STYLE}\n</head>\n<body>\n{}\n</body>\n</html>\n",
        html_escape(title),
        body
    )
}

#[derive(Deserialize)]
struct HomeQuery {
    q: Option<String>,
}

async fn home(State(st): State<Arc<AppState>>, Query(p): Query<HomeQuery>) -> Response {
    let q = p.q.unwrap_or_default();
    let results = if q.trim().is_empty() {
        String::new()
    } else {
        match search_rows(&st, &q).await {
            Ok(rows) if rows.is_empty() => "<p class=\"meta\">无命中。</p>".to_string(),
            Ok(rows) => render_hits(&rows),
            Err(e) => return crate::api::error_response(e),
        }
    };
    let body = format!(
        "<h1>灵台 · 记忆</h1>\n\
<form method=\"get\" action=\"/\">\n\
<input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"全文检索…\">\n\
<button type=\"submit\">搜索</button>\n</form>\n{}",
        html_escape(&q),
        results
    );
    Html(page("灵台 · 记忆", &body)).into_response()
}

/// 检索 + 逐 id 回填完整记忆（同 DirectBackend 回填模式），返回 (记忆, snippet)。
async fn search_rows(st: &AppState, q: &str) -> anyhow::Result<Vec<(Memory, SearchHit)>> {
    let lt = Arc::clone(&st.lt);
    let q = q.to_string();
    let hits = tokio::task::spawn_blocking(move || {
        let hits = lt.search(&q, &MemFilter::default(), 20)?;
        let mut rows = Vec::with_capacity(hits.len());
        for h in &hits {
            if let Some(m) = lt.get(&h.id)? {
                rows.push((m, h.clone()));
            }
        }
        anyhow::Ok(rows)
    })
    .await??;
    Ok(hits)
}

fn render_hits(rows: &[(Memory, SearchHit)]) -> String {
    let mut out = String::from("<ul class=\"hits\">\n");
    for (m, hit) in rows {
        let title = m.title.clone().unwrap_or_else(|| excerpt(&m.body));
        let date = m.modified_at.split('T').next().unwrap_or("");
        out.push_str(&format!(
            "<li>\n<a class=\"title\" href=\"/memories/{id}\">{title}</a>\n\
<span class=\"meta\">{type_} · {status} · {date}</span>\n\
<p class=\"snippet\">{snippet}</p>\n</li>\n",
            id = html_escape(&m.id),
            title = html_escape(&title),
            type_ = html_escape(m.type_.as_str()),
            status = html_escape(m.status.as_str()),
            date = html_escape(date),
            snippet = snippet_to_html(&hit.snippet),
        ));
    }
    out.push_str("</ul>\n");
    out
}

/// 无标题时取正文首行做展示摘要（按字符截断，避免 panic）。
fn excerpt(body: &str) -> String {
    let first_line = body.lines().next().unwrap_or("").trim();
    first_line.chars().take(60).collect()
}

async fn detail(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let lt = Arc::clone(&st.lt);
    let m = match tokio::task::spawn_blocking(move || lt.get(&id)).await {
        Ok(Ok(Some(m))) => m,
        Ok(Ok(None)) => {
            return (
                StatusCode::NOT_FOUND,
                Html(page(
                    "未找到 · 灵台",
                    "<h1>未找到该记忆</h1>\n<p><a href=\"/\">← 返回搜索</a></p>",
                )),
            )
                .into_response();
        }
        Ok(Err(e)) => return crate::api::error_response(e),
        Err(e) => return crate::api::error_response(anyhow::Error::new(e)),
    };

    let title = m.title.clone().unwrap_or_else(|| excerpt(&m.body));
    let row = |k: &str, v: String| format!("<tr><th>{k}</th><td>{v}</td></tr>\n");
    let mut table = String::from("<table class=\"fields\">\n");
    table.push_str(&row("id", html_escape(&m.id)));
    table.push_str(&row("type", html_escape(m.type_.as_str())));
    table.push_str(&row("scope", html_escape(&m.scope)));
    table.push_str(&row("title", html_escape(&title)));
    table.push_str(&row("confidence", format!("{}", m.confidence)));
    table.push_str(&row("status", html_escape(m.status.as_str())));
    table.push_str(&row("tags", html_escape(&m.tags.join(", "))));
    table.push_str(&row("sources", html_escape(&m.sources.join(", "))));
    table.push_str(&row("created_at", html_escape(&m.created_at)));
    table.push_str(&row("modified_at", html_escape(&m.modified_at)));
    table.push_str("</table>\n");

    let body = format!(
        "<h1>{}</h1>\n{table}<h2>正文</h2>\n<pre class=\"body\">{}</pre>\n\
<p><a href=\"/\">← 返回搜索</a></p>\n",
        html_escape(&title),
        html_escape(&m.body)
    );
    Html(page(&format!("{title} · 灵台"), &body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_escape_covers_five_chars() {
        assert_eq!(html_escape(""), "");
        assert_eq!(html_escape("plain 中文"), "plain 中文");
        assert_eq!(
            html_escape(r#"<script>alert("x")</script>"#),
            "&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;"
        );
        assert_eq!(
            html_escape("a<b>c&d'e\"f"),
            "a&lt;b&gt;c&amp;d&#39;e&quot;f"
        );
    }

    #[test]
    fn snippet_keeps_only_b_tags() {
        // <b>/</b> 还原为真实标签；其余标签保持转义
        assert_eq!(snippet_to_html("<b>中文</b>"), "<b>中文</b>");
        assert_eq!(
            snippet_to_html("<b>回答</b>一律<script>alert(1)</script>"),
            "<b>回答</b>一律&lt;script&gt;alert(1)&lt;/script&gt;"
        );
        // 输入里已是转义形态的 b 标签不会二次还原（避免把用户文本变成高亮）
        assert_eq!(snippet_to_html("&lt;b&gt;"), "&amp;lt;b&amp;gt;");
        // 实体字符安全：& → &amp;（不产生新实体注入）
        assert_eq!(snippet_to_html("<b>a&b</b>"), "<b>a&amp;b</b>");
    }
}
