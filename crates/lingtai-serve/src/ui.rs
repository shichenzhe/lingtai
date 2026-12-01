//! UI：搜索页 `/`、审核队列 `/review`（M30 起含「自动批准（dream）」
//! 观测段——`memories.approved` 最近 20 条回放，spec §B4）、记忆详情页
//! `/memories/{id}`
//! （M2 起详情页含编辑表单、状态操作、版本历史回滚——零 JS 纯 form，
//! POST 成功后 303 回详情（PRG 模式）；写路径一律走 `Lingtai` 门面，
//! Ruling R-M2-5：索引同步与 archived 守卫不旁路）；
//! M7 起统计页 `/stats`（只读：计数分布 + dream 五级最新报告 + 最近
//! 事件尾部；数据组装复用 [`crate::api::stats_view`]）；
//! M9-T2 起治理页 `/acl`（超管可视：scope ACL 列表 + 增删改表单，
//! 303 PRG、零 JS；顶部导航对超管附管理链接，见 [`nav_admin_links`]）；
//! M15 Task B 起账号管理页 `/users`（超管可视：users 表列表 + 建号表单 +
//! 重置/禁用/启用/删除；token 创建/重置后在结果页**一次性**显示——不走
//! 303（重定向即丢），再次 GET 不可复得；锁死/校验失败以横幅重渲染）；
//! M50 Task 7 起行内扩「设为/撤销超管」表单（REST PATCH 同 DAO 同审计）
//! 与令牌管理子页 `/users/{u}/tokens`（label/created_at/到期〔M54：
//! `—`=永久 / RFC3339 串〕列表、行级吊销与重置换发；吊销 303 PRG 回子页）；
//! M23 起 SVG 邻域页 `/graph`（R-M23-4：服务端渲染 SVG——种子居中辐射
//! 布局、边深浅映射 weight、reason 悬停提示、节点 href 点击=新种子；
//! 纯 SVG 零 JS，门与 `/api/graph` 同套，见 [`graph_page`]）；
//! M44 Task 6 起项目归属页 `/project-team`（超管可视：project_team 表
//! 列表 + set 表单 + 行删除，303 PRG、零 JS；门与 REST `/api/project-team`
//! 同套 `acl_management_denied`，见 [`project_team_page`]）。
//! M48 Task 8 起团队管理页 `/teams`（超管可视：team_members 成员表 +
//! scope_meta 档位表 + 三表单 set/delete/meta，303 PRG、零 JS；门与 REST
//! `/api/teams*`/`/api/scope-meta*` 同套 `team_management_denied`/
//! `scope_meta_management_denied`，见 [`teams_page`]；天花板违例以 409
//! 明细页呈现——UI 写点与 REST 四收口同判）。
//! M9-T3 起执行面：读页走已认证全局门（跨库搜索/队列/统计，同 REST
//! 口径——README 治理节）；详情页读 = reader、编辑表单 = writer、状态
//! 翻转/回滚 = admin，全部按条目 scope 精确判（403 HTML 页
//! [`ui_forbidden`]）；actor 审计有身份模式记 `human:<user>`（表单
//! actor 字段仅无鉴权模式生效，R-M9-5）。
//!
//! 零外部 JS/CDN，样式内嵌 `<style>`。XSS 规则（控制器补充）：
//! 所有动态文本先经 [`html_escape`]；snippet（tantivy `to_html()` 产物，
//! 含 `<b>` 高亮）经 [`snippet_to_html`]——先整体转义，再把 `&lt;b&gt;`/
//! `&lt;/b&gt;` 还原为 `<b>`/`</b>`（仅此两标签），其余一律保持转义。

use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Extension, Form, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use lingtai_core::Lingtai;
use lingtai_core::backend::{Event, Role, VersionRow, Visibility};
use lingtai_core::graph::{GraphEdge, GraphNode, SubGraph};
use lingtai_core::index::{MemFilter, SearchHit};
use lingtai_core::model::{
    HandoffRecord, HandoffStatus, Memory, MemoryStatus, MemoryType, NewMemory, TranscriptRecord,
};
use lingtai_core::tpointer::{PointerResolution, resolve_pointer};
use lingtai_dream::encode::DEFAULT_OWNER;
use serde::Deserialize;

use crate::AppState;
use crate::auth::{AuthContext, Denial, ScopeGuard};

/// UI 表单缺省 actor（hidden `actor` 字段缺省值，与 REST 的
/// `x-lingtai-actor` 缺省 "human:anonymous" 区分场景）。
const UI_ACTOR: &str = "human:ui";
/// 审核队列每段至多列出的条数（与 REST /api/memories 缺省一致）。
const REVIEW_LIMIT: u32 = 100;
/// 自动批准观测段至多列出的事件条数（M30-T6，spec §B4：`/review` 页
/// 「自动批准（dream）」段 = `memories.approved` 最近 N 条回放）。
const REVIEW_APPROVED_LIMIT: u32 = 20;

/// `/review` 三段列表：待审核 + 矛盾（conflict 行附最近非编辑 reason）+
/// 自动批准事件（M30-T6，`memories.approved` 行）。
type ReviewLists = (Vec<Memory>, Vec<(Memory, Option<String>)>, Vec<Event>);

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(home))
        // 2026-11-30 起记忆浏览页：scope 三层命名空间视图（personal/
        // project/team）+ type/status 筛选 + offset 分页（零 JS）——
        // 数据面与 REST /api/memories 同口径（行级可见谓词 SQL 下推）
        .route("/memories", get(memories_page))
        .route("/review", get(review))
        .route("/stats", get(stats))
        .route("/acl", get(acl_page))
        .route("/users", get(users_page))
        // M50 Task 7（spec §3）：令牌管理子页（超管门；label/created_at
        // 列表 + 行级吊销 + 重置换发表单）
        .route("/users/{username}/tokens", get(user_tokens_page))
        // M44 Task 6（spec Part C，R-M44-5）：项目归属管理页 + 写路径
        .route("/project-team", get(project_team_page))
        .route("/project-team/set", post(ui_project_team_set))
        .route("/project-team/delete", post(ui_project_team_delete))
        // M48 Task 8（spec §5）：团队成员名册 + 档位管理页 + 写路径（与
        // /acl、/project-team 同位挂法）
        .route("/teams", get(teams_page))
        .route("/ui/teams/set", post(ui_teams_set))
        .route("/ui/teams/delete", post(ui_teams_delete))
        .route("/ui/teams/meta", post(ui_teams_meta))
        .route("/memories/{id}", get(detail))
        // 2026-11-30 起 transcript 下钻页：从详情页 sources 的 `lt:t:`
        // 指针进——双语义（指针解析/行 id 直读）与 REST 同口径，owner
        // 恒取请求者身份（UI 不收 owner 参数）
        .route("/transcripts/{id}", get(transcript_page))
        // 2026-11-30 起交接单 UI 面（M46 REST 八路由的 UI 皮）：列表/
        // 详情 + 五状态转移（accept/done/cancel/redirect/decline）——
        // 门与动作语义照搬 REST（handoff_action_ctx 单点复用），303 PRG
        .route("/handoffs", get(handoffs_page))
        .route("/handoffs/{id}", get(handoff_page))
        .route("/ui/handoffs/{id}/accept", post(ui_handoff_accept))
        .route("/ui/handoffs/{id}/done", post(ui_handoff_done))
        .route("/ui/handoffs/{id}/cancel", post(ui_handoff_cancel))
        .route("/ui/handoffs/{id}/redirect", post(ui_handoff_redirect))
        .route("/ui/handoffs/{id}/decline", post(ui_handoff_decline))
        // 2026-12-01 起交接单后续两块管理闭环：webhooks 订阅管理页
        // （M64 五路由 UI 皮，secret 一次性显示沿 token 先例）+ 矛盾
        // 人工裁决队列（M86 A3 resolve 的 UI 面，review 页第四段）
        .route("/webhooks", get(webhooks_page))
        .route("/ui/webhooks", post(ui_webhook_create))
        .route("/ui/webhooks/{id}/toggle", post(ui_webhook_toggle))
        .route("/ui/webhooks/{id}/delete", post(ui_webhook_delete))
        .route("/ui/webhooks/{id}/replay", post(ui_webhook_replay))
        .route("/ui/conflicts/{id}/resolve", post(ui_conflict_resolve))
        // 2026-12-01 第二批：transcripts 会话底账列表/检索页（M53 面）
        // + 实体清单/邻域页（M89 面，清单行直达实体邻域 SVG/表）
        .route("/transcripts", get(transcripts_page))
        .route("/graph/entities", get(entities_page))
        // M23（spec §12.19，R-M23-4）：SVG 邻域页（additive——既有路由零触碰）
        .route("/graph", get(graph_page))
        .route("/ui/memories/{id}/edit", post(ui_edit))
        .route("/ui/memories/{id}/status", post(ui_set_status))
        .route("/ui/memories/{id}/rollback", post(ui_rollback))
        .route("/ui/acl/set", post(ui_acl_set))
        .route("/ui/acl/delete", post(ui_acl_delete))
        .route("/ui/users/create", post(ui_users_create))
        .route(
            "/ui/users/{username}/reset-token",
            post(ui_users_reset_token),
        )
        // M50 Task 7（spec §3）：设/撤超管表单 + 令牌行级吊销（均超管门，
        // 对称 ui_users_disable 先例；set-admin 与 REST PATCH 同 DAO 同审计）
        .route("/ui/users/{username}/set-admin", post(ui_users_set_admin))
        .route(
            "/ui/users/{username}/tokens/{id}/revoke",
            post(ui_users_token_revoke),
        )
        .route("/ui/users/{username}/disable", post(ui_users_disable))
        .route("/ui/users/{username}/enable", post(ui_users_enable))
        .route("/ui/users/{username}/delete", post(ui_users_delete))
        .route("/ui/export", get(export_page))
        .route("/ui/export/download", get(export_download))
}

/// 顶部导航是否附管理链接（`/acl` 治理 + `/users` 账号 + `/project-team`
/// 项目归属 + `/teams` 团队管理，M9-T2/M15/M44/M48）：无鉴权模式（无身份
/// 注入）恒显示——内网信任态，与管理端点同口径开放；鉴权模式仅超管
/// （非超管不见入口，直达由页内权限门 403）。
pub(crate) fn nav_admin_links(auth: Option<&AuthContext>) -> bool {
    auth.map(|c| c.is_super).unwrap_or(true)
}

/// 构造 UI 请求授权门（同 [`crate::api::guard_of`]，M9-T3）。
async fn guard_of(
    st: &Arc<AppState>,
    auth: Option<Extension<AuthContext>>,
) -> Result<ScopeGuard, Response> {
    ScopeGuard::for_identity(&st.lt, auth.map(|e| e.0))
        .await
        .map_err(crate::api::error_response)
}

/// UI 面 403 页（与 REST 的 JSON 403 同判不同皮）：越权事实回显
/// scope 与所需角色，所有动态文本经 [`html_escape`]。
fn ui_forbidden(d: &Denial) -> Response {
    let needed = d.needed.as_str();
    (
        StatusCode::FORBIDDEN,
        Html(page(
            "无权限 · 灵台",
            &format!(
                "<h1>403 · 需要 {needed} 权限</h1>\n\
                 <p>scope <code>{}</code> 的该操作需要 <code>{needed}</code> 及以上角色\
                 （当前身份不足；角色由 scope ACL 或默认策略决定）。</p>\n\
                 <p><a href=\"/\">← 返回搜索</a></p>",
                html_escape(&d.scope)
            ),
        )),
    )
        .into_response()
}

/// UI 面 400 页（与 [`ui_forbidden`] 同皮肤）：浏览页参数白名单外 /
/// 枚举非法时的统一形态。
fn ui_bad_request(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Html(page(
            "参数错误 · 灵台",
            &format!(
                "<h1>400 · 参数错误</h1>\n<p class=\"error\">{}</p>\n\
                 <p><a href=\"/memories\">← 返回记忆列表</a></p>",
                html_escape(msg)
            ),
        )),
    )
        .into_response()
}

// ---- 记忆浏览页 /memories（2026-11-30）：scope 三层视图 + 筛选 + 分页 ----

/// 浏览页每页条数（over-fetch 1 条判定下一页）。
const BROWSE_LIMIT: u32 = 50;

/// 三层命名空间视图：(ns 参数值, 展示名, scope 前缀段)。空 ns = 全部。
/// 前缀段复用 M11 尾星语义（store 层 `substr(scope,1,窗宽) = 前缀`
/// SQL 下推——M62 段列表同口径）。
const BROWSE_VIEWS: [(&str, &str, Option<&str>); 4] = [
    ("", "全部", None),
    ("personal", "个人", Some("personal:*")),
    ("project", "项目", Some("project:*")),
    ("team", "团队", Some("team:*")),
];

/// 浏览页 query：`ns` 视图 + `type`/`status` 枚举筛选 + `offset` 分页。
#[derive(Deserialize)]
struct MemBrowseQuery {
    ns: Option<String>,
    r#type: Option<String>,
    status: Option<String>,
    offset: Option<u32>,
}

/// 浏览页链接构造：保持视图/筛选参数，翻页换 offset（空参数集省略 `?`）。
fn browse_href(ns: &str, type_: Option<&str>, status: Option<&str>, offset: u32) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !ns.is_empty() {
        parts.push(format!("ns={ns}"));
    }
    if let Some(t) = type_ {
        parts.push(format!("type={t}"));
    }
    if let Some(s) = status {
        parts.push(format!("status={s}"));
    }
    if offset > 0 {
        parts.push(format!("offset={offset}"));
    }
    if parts.is_empty() {
        "/memories".to_string()
    } else {
        format!("/memories?{}", parts.join("&"))
    }
}

/// GET /memories：记忆浏览页（读页）。门与数据面同 REST `/api/memories`
/// 跨库列表口径：guard 行级可见谓词（普通用户只见可见行，超管/无鉴权
/// 全可见）SQL 下推；视图只是 scope 前缀筛选（不触发 REST 的 reader 门
/// ——谓词已保证安全，视图不缩小权限面）。
async fn memories_page(
    State(st): State<Arc<AppState>>,
    Query(p): Query<MemBrowseQuery>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    // 视图白名单：ns 非法值 400（页内链接生成，正常流量不触）
    let ns = p.ns.as_deref().unwrap_or("");
    let view_sel = match BROWSE_VIEWS.iter().find(|(k, _, _)| *k == ns) {
        Some(v) => *v,
        None => {
            return ui_bad_request(&format!(
                "未知视图 ns={ns:?}（合法：personal / project / team / 空=全部）"
            ));
        }
    };
    let type_ = match p.r#type.as_deref() {
        None | Some("") => None,
        Some(s) => match MemoryType::from_str(s) {
            Ok(t) => Some(t),
            Err(e) => return ui_bad_request(&e.to_string()),
        },
    };
    let status = match p.status.as_deref() {
        None | Some("") => None,
        Some(s) => match MemoryStatus::from_str(s) {
            Ok(s) => Some(s),
            Err(e) => return ui_bad_request(&e.to_string()),
        },
    };
    let offset = p.offset.unwrap_or(0);

    let guard = match guard_of(&st, auth.clone()).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let view = guard.scope_view();
    let scope_list: Option<Vec<String>> = view_sel.2.map(|s| vec![s.to_string()]);
    let type_list = type_.map(|t| vec![t]);
    let mems = match st
        .lt
        .store
        .list_memories_ranged(
            type_list.as_deref(),
            status.as_ref(),
            scope_list.as_deref(),
            None,
            None,
            view.as_ref(),
            None,
            true, // exclude_expired：同 REST /api/memories 缺省（TTL 过期行隐身）
            BROWSE_LIMIT + 1,
            offset,
        )
        .await
    {
        Ok(m) => m,
        Err(e) => return crate::api::error_response(e),
    };
    let has_next = mems.len() > BROWSE_LIMIT as usize;
    let rows: &[Memory] = if has_next {
        &mems[..BROWSE_LIMIT as usize]
    } else {
        &mems[..]
    };

    // 视图胶囊：当前视图 accent 实底，切换链接保持 type/status 筛选
    // （筛选值取原始 query 串——from_str 已验合法，且免枚举所有权纠缠）
    let type_val = p.r#type.as_deref().filter(|s| !s.is_empty());
    let status_val = p.status.as_deref().filter(|s| !s.is_empty());
    let mut views_html = String::from("<div class=\"views\">");
    for (k, label, _) in BROWSE_VIEWS {
        let cur = k == view_sel.0;
        views_html.push_str(&format!(
            "<a{} href=\"{}\">{}</a>",
            if cur { " class=\"cur\"" } else { "" },
            browse_href(k, type_val, status_val, 0),
            label
        ));
    }
    views_html.push_str("</div>");

    // 筛选表单：枚举下拉 + 隐藏视图字段（GET 提交保持 ns）
    let opts = |sel: Option<&str>, all: &str, pairs: &[(&str, &str)]| -> String {
        let mut out = String::from("<option value=\"\">");
        out.push_str(all);
        out.push_str("</option>");
        for (v, name) in pairs {
            let selected = if sel == Some(*v) { " selected" } else { "" };
            out.push_str(&format!("<option value=\"{v}\"{selected}>{name}</option>"));
        }
        out
    };
    let type_opts = opts(
        type_val,
        "全部类型",
        &[
            ("episodic", "情景（episodic）"),
            ("semantic", "语义（semantic）"),
            ("procedural", "程序性（procedural）"),
            ("feedback", "反馈（feedback）"),
            ("user", "用户画像（user）"),
        ],
    );
    let status_opts = opts(
        status_val,
        "全部状态",
        &[
            ("active", "在场（active）"),
            ("pending", "待审（pending）"),
            ("conflict", "矛盾（conflict）"),
            ("archived", "归档（archived）"),
        ],
    );
    let hidden_ns = if view_sel.0.is_empty() {
        String::new()
    } else {
        format!(
            "<input type=\"hidden\" name=\"ns\" value=\"{}\">",
            view_sel.0
        )
    };
    let filter_html = format!(
        "<form class=\"browse-filter\" method=\"get\" action=\"/memories\">{hidden_ns}\n\
         <label>类型 <select name=\"type\">{type_opts}</select></label>\n\
         <label>状态 <select name=\"status\">{status_opts}</select></label>\n\
         <button type=\"submit\" class=\"primary\">筛选</button></form>"
    );

    // 列表：标题链接详情（title 缺省回落 body 截断），行 hover 走全局样式
    let list_html = if rows.is_empty() {
        String::from("<p class=\"meta\">该视图暂无记忆。</p>")
    } else {
        let mut t = String::from(
            "<table class=\"fields\">\n<tr><th>标题</th><th>类型</th><th>范围</th>\
             <th>状态</th><th>修改时间</th></tr>\n",
        );
        for m in rows {
            let label = m
                .title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| truncate_chars(s, 40))
                .unwrap_or_else(|| truncate_chars(&m.body, 40));
            let at = m.modified_at.get(..19).unwrap_or(&m.modified_at);
            t.push_str(&format!(
                "<tr><td><a href=\"/memories/{}\">{}</a></td><td>{}</td>\
                 <td><code>{}</code></td><td>{}</td><td>{}</td></tr>\n",
                urlencode(&m.id),
                html_escape(&label),
                m.type_.as_str(),
                html_escape(&m.scope),
                m.status.as_str(),
                html_escape(at),
            ));
        }
        t.push_str("</table>");
        t
    };

    // 分页条：over-fetch 1 条判下一页；空窗（offset 越界）给回落提示
    let mut pager_html = String::from("<div class=\"pager\">");
    if offset > 0 {
        pager_html.push_str(&format!(
            "<a href=\"{}\">← 上一页</a>",
            browse_href(
                view_sel.0,
                type_val,
                status_val,
                offset.saturating_sub(BROWSE_LIMIT)
            )
        ));
    }
    if has_next {
        pager_html.push_str(&format!(
            "<a href=\"{}\">下一页 →</a>",
            browse_href(view_sel.0, type_val, status_val, offset + BROWSE_LIMIT)
        ));
    }
    if rows.is_empty() {
        if offset > 0 {
            pager_html.push_str("<span class=\"meta\">已超出末页。</span>");
        }
    } else {
        pager_html.push_str(&format!(
            "<span class=\"meta\">第 {}–{} 条</span>",
            offset + 1,
            offset + rows.len() as u32
        ));
    }
    pager_html.push_str("</div>");

    let body = format!("<h1>记忆</h1>\n{views_html}\n{filter_html}\n{list_html}\n{pager_html}\n");
    Html(page_named(
        "记忆 · 灵台",
        "memories",
        &body,
        nav_admin_links(auth.as_deref()),
    ))
    .into_response()
}

// ---- transcript 下钻页 /transcripts/{id}（2026-11-30）----
//
// 从详情页 sources 的 `lt:t:` 指针下钻会话原文。双语义与 REST
// `GET /api/transcripts/{id}`（api.rs transcript_view）同口径：指针走
// [`resolve_pointer`]（哈希门控），其余按行 id 直读。差异只有一处——
// UI 不收 owner 参数：请求者身份即 owner（租户收口天然满足，指针路径
// 的 REST 必带 owner 参数形态不复存在）。

/// transcript 页行级守卫（REST 同款）：行 owner == 请求者，或活跃交接单
/// 会话键命中（M46 窄放行）。不过 → 404 与无行同形（防探测）。
async fn ui_transcript_granted(st: &Arc<AppState>, me: &str, row: &TranscriptRecord) -> bool {
    row.owner == me
        || crate::api::handoff_grants_transcript(st, me, &row.owner, &row.machine, &row.session_id)
            .await
}

/// transcript 下钻 404 页：他人行 / 无行同文案同码（防探测语义与 REST
/// `transcript_not_found` 对齐）。
fn ui_transcript_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(page(
            "未找到会话 · 灵台",
            &format!(
                "<h1>404 · 会话不存在</h1>\n<p class=\"meta\">指针或行 id \
                 <code>{}</code> 无可达会话原文。</p>\n<p><a href=\"/\">← 返回搜索</a></p>",
                html_escape(id)
            ),
        )),
    )
        .into_response()
}

/// transcript 正文/占位渲染：purged → 「已过期清理」占位（M83 R-M83-2，
/// content 已置空元数据留行保指针链）；missing → 200 页（R-M31-3 分层，
/// 恒本人语义）；changed → 横幅如实标注「已非编码时原文」（spec A4-2，
/// 不静默对照）。正文按 [`crate::api::clamp_transcript_max_chars`] 同款
/// 钳制截断（truncated 时带 meta 标注）。
fn ui_transcript_body(
    kind: &str,
    row: Option<&TranscriptRecord>,
    pointer_hash: Option<&str>,
) -> String {
    let Some(row) = row else {
        return "<h1>会话原文</h1>\n<p class=\"meta\">指针解析无对应行（可能已重捕获或清理）。</p>\n"
            .to_string();
    };
    let purged = row.purged_at.is_some();
    let banner = if purged {
        format!(
            "<p class=\"error\">此记录已过保留期清理（T0 原文已置空，元数据留行保指针链）；\
             清理时刻 {}。</p>\n",
            html_escape(row.purged_at.as_deref().unwrap_or("—"))
        )
    } else if kind == "changed" {
        format!(
            "<p class=\"error\">已非编码时原文：指针哈希 <code>{}</code> 与当前行内容不一致\
             （行经重捕获/更新，展示当前行，不静默对照）。</p>\n",
            html_escape(pointer_hash.unwrap_or("—"))
        )
    } else {
        String::new()
    };
    let max = crate::api::clamp_transcript_max_chars(None);
    let truncated = !purged && row.content.chars().count() > max;
    let content_html = if purged {
        String::new()
    } else {
        format!(
            "<h2>原文</h2>\n<pre class=\"body\">{}</pre>\n",
            html_escape(&truncate_chars(&row.content, max))
        )
    };
    let trunc_meta = if truncated {
        format!(
            "<p class=\"meta\">内容超长，已截断至 {} 字符（完整原文经 REST \
             <code>GET /api/transcripts/…</code> 调 max_chars 获取）。</p>\n",
            max
        )
    } else {
        String::new()
    };
    let status_label = if purged { "purged" } else { kind };
    format!(
        "<h1>会话原文</h1>\n{banner}\
         <table class=\"fields\">\n\
         <tr><th>行号</th><td><code>{}</code></td></tr>\n\
         <tr><th>状态</th><td>{}</td></tr>\n\
         <tr><th>所有者</th><td>{}</td></tr>\n\
         <tr><th>机器</th><td>{}</td></tr>\n\
         <tr><th>项目</th><td>{}</td></tr>\n\
         <tr><th>会话</th><td><code>{}</code></td></tr>\n\
         <tr><th>代理</th><td>{}</td></tr>\n\
         <tr><th>时间</th><td>{}</td></tr>\n\
         </table>\n{content_html}{trunc_meta}\
         <p><a href=\"/\">← 返回搜索</a></p>",
        html_escape(&row.id),
        html_escape(status_label),
        html_escape(&row.owner),
        html_escape(&row.machine),
        html_escape(&row.project),
        html_escape(&row.session_id),
        html_escape(&row.agent),
        html_escape(&row.at),
    )
}

/// GET /transcripts/{id}：会话原文查看页（零 JS 读页，阅读宽度）。
/// `lt:t:` 指针路径 + 行 id 直读路径，双语义与 REST 同口径；行级守卫
/// [`ui_transcript_granted`]。页面名 "transcript"（阅读宽度，无导航
/// 主链接——下钻页）。
async fn transcript_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    // 身份链 owner（REST transcript_view 同源：token 用户名；无鉴权 "default"）
    let me = auth
        .as_ref()
        .map(|e| e.0.user.clone())
        .unwrap_or_else(|| DEFAULT_OWNER.to_string());

    let (kind, row, pointer_hash) = if id.starts_with("lt:t:") {
        // 指针路径：ptr_owner 恒 = 请求者（UI 不收 owner 参数）
        match resolve_pointer(&*st.lt.store, &id, &me).await {
            Ok(PointerResolution::Exact(row)) => {
                if ui_transcript_granted(&st, &me, &row).await {
                    ("exact", Some(row), None)
                } else {
                    return ui_transcript_not_found(&id);
                }
            }
            Ok(PointerResolution::Changed {
                current,
                pointer_hash,
            }) => {
                if ui_transcript_granted(&st, &me, &current).await {
                    ("changed", Some(current), Some(pointer_hash))
                } else {
                    return ui_transcript_not_found(&id);
                }
            }
            // 解析无行：端点可达内容缺席——200 missing（R-M31-3，本人语义）
            Ok(PointerResolution::Missing) => ("missing", None, None),
            Err(e) => return crate::api::error_response(e),
        }
    } else {
        // 行 id 路径：直读 + 行 owner 门（M46 窄放行同款）
        match st.lt.store.get_transcript(&id).await {
            Ok(Some(row)) => {
                if ui_transcript_granted(&st, &me, &row).await {
                    ("exact", Some(row), None)
                } else {
                    return ui_transcript_not_found(&id);
                }
            }
            Ok(None) => return ui_transcript_not_found(&id),
            Err(e) => return crate::api::error_response(e),
        }
    };

    let body = ui_transcript_body(kind, row.as_ref(), pointer_hash.as_deref());
    let title = if kind == "missing" {
        "会话原文（无行）· 灵台"
    } else {
        "会话原文 · 灵台"
    };
    Html(page_named(
        title,
        "transcript",
        &body,
        nav_admin_links(auth.as_deref()),
    ))
    .into_response()
}

// ---- 交接单 UI 面 /handoffs（2026-11-30）：M46 REST 八路由的 UI 皮 ----
//
// 列表/详情读页 + 五状态转移 POST（303 PRG 回详情）。门与动作语义照搬
// REST：可见性门在 [`crate::api::handoff_action_ctx`] 单点复用（三方
// 可见 or 404 与无行同形），角色/状态规则逐条对齐 REST handler 注释。

/// 交接单 UI 403 页（REST `handoff_forbidden` 的 HTML 皮）。
fn ui_handoff_forbidden(msg: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(page(
            "无权限 · 灵台",
            &format!(
                "<h1>403 · 无权限</h1>\n<p class=\"error\">{}</p>\n\
                 <p><a href=\"/handoffs\">← 返回交接单</a></p>",
                html_escape(msg)
            ),
        )),
    )
        .into_response()
}

/// 交接单 UI 409 页（状态机冲突，REST `handoff_conflict` 的 HTML 皮）。
fn ui_handoff_conflict(msg: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Html(page(
            "状态冲突 · 灵台",
            &format!(
                "<h1>409 · 状态冲突</h1>\n<p class=\"error\">{}</p>\n\
                 <p><a href=\"/handoffs\">← 返回交接单</a></p>",
                html_escape(msg)
            ),
        )),
    )
        .into_response()
}

/// 交接单 UI 400 页（表单输入非法，如 redirect 目标 username 白名单外）。
fn ui_handoff_bad_request(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Html(page(
            "参数错误 · 灵台",
            &format!(
                "<h1>400 · 参数错误</h1>\n<p class=\"error\">{}</p>\n\
                 <p><a href=\"/handoffs\">← 返回交接单</a></p>",
                html_escape(msg)
            ),
        )),
    )
        .into_response()
}

/// 单值 status 解析（UI 筛选下拉四态；空/all = 全部）。多值形态走 REST。
fn parse_ui_handoff_status(s: Option<&str>) -> Result<Option<HandoffStatus>, String> {
    match s.unwrap_or("").trim() {
        "" | "all" => Ok(None),
        "pending" => Ok(Some(HandoffStatus::Pending)),
        "accepted" => Ok(Some(HandoffStatus::Accepted)),
        "done" => Ok(Some(HandoffStatus::Done)),
        "cancelled" => Ok(Some(HandoffStatus::Cancelled)),
        other => Err(format!(
            "status {other:?} 非法（pending/accepted/done/cancelled/空）"
        )),
    }
}

/// 交接单列表 query：`status` 单值筛选 + `direction`（in/out/all，仅
/// 普通用户有方向语义——超管/信任态全量视图）。
#[derive(Deserialize)]
struct HandoffBrowseQuery {
    status: Option<String>,
    direction: Option<String>,
}

/// GET /handoffs：交接单列表（wide）。门照搬 REST `handoff_list`：无鉴权
/// 信任态/超管全量（`list_handoffs_all`），普通用户按本人 in/out 方向
/// （`list_handoffs`）。
async fn handoffs_page(
    State(st): State<Arc<AppState>>,
    Query(p): Query<HandoffBrowseQuery>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let status_sel = match parse_ui_handoff_status(p.status.as_deref()) {
        Ok(s) => s,
        Err(e) => return ui_handoff_bad_request(&e),
    };
    let statuses: Vec<HandoffStatus> = status_sel.into_iter().collect();
    let direction = p
        .direction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    if !matches!(direction, "in" | "out" | "all") {
        return ui_handoff_bad_request(&format!("direction {direction:?} 非法（in | out | all）"));
    }
    let is_super_or_none = auth.as_deref().is_none_or(|c| c.is_super);
    let rows = if is_super_or_none {
        st.lt.store.list_handoffs_all(&statuses).await
    } else {
        st.lt
            .store
            .list_handoffs(auth.as_deref().unwrap().user.as_str(), direction, &statuses)
            .await
    };
    let rows = match rows {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };

    // 筛选行：status 下拉（GET 表单）+ direction 胶囊（仅普通用户）
    let status_opts = {
        let mut out = String::from("<option value=\"\">全部状态</option>");
        for (v, name) in [
            ("pending", "待接（pending）"),
            ("accepted", "已接（accepted）"),
            ("done", "完成（done）"),
            ("cancelled", "已撤（cancelled）"),
        ] {
            let selected = if p.status.as_deref() == Some(v) {
                " selected"
            } else {
                ""
            };
            out.push_str(&format!("<option value=\"{v}\"{selected}>{name}</option>"));
        }
        out
    };
    let hidden_dir = if is_super_or_none || direction == "all" {
        String::new()
    } else {
        format!("<input type=\"hidden\" name=\"direction\" value=\"{direction}\">")
    };
    let filter_html = format!(
        "<form class=\"browse-filter\" method=\"get\" action=\"/handoffs\">{hidden_dir}\n\
         <label>状态 <select name=\"status\">{status_opts}</select></label>\n\
         <button type=\"submit\" class=\"primary\">筛选</button></form>"
    );
    let dir_views = if is_super_or_none {
        String::new()
    } else {
        let mut out = String::from("<div class=\"views\">");
        for (k, label) in [("all", "全部"), ("in", "收到的"), ("out", "发起的")] {
            let cur = k == direction;
            let mut href = format!("/handoffs?direction={k}");
            if let Some(s) = p.status.as_deref().filter(|s| !s.is_empty()) {
                href.push_str(&format!("&status={s}"));
            }
            out.push_str(&format!(
                "<a{} href=\"{href}\">{}</a>",
                if cur { " class=\"cur\"" } else { "" },
                label
            ));
        }
        out.push_str("</div>");
        out
    };

    let list_html = if rows.is_empty() {
        String::from("<p class=\"meta\">暂无交接单。</p>")
    } else {
        let mut t = String::from(
            "<table class=\"fields\">\n<tr><th>单号</th><th>发起人</th><th>受赠人</th>\
             <th>状态</th><th>创建时间</th><th>关闭时间</th></tr>\n",
        );
        for h in &rows {
            t.push_str(&format!(
                "<tr><td><a href=\"/handoffs/{}\">{}</a></td><td>{}</td><td>{}</td>\
                 <td>{}</td><td>{}</td><td>{}</td></tr>\n",
                urlencode(&h.id),
                html_escape(&truncate_chars(&h.id, 16)),
                html_escape(&h.from_user),
                html_escape(&h.to_user),
                html_escape(h.status.as_str()),
                html_escape(h.created_at.get(..19).unwrap_or(&h.created_at)),
                h.closed_at
                    .as_deref()
                    .map(|s| html_escape(s.get(..19).unwrap_or(s)))
                    .unwrap_or_else(|| "—".to_string()),
            ));
        }
        t.push_str("</table>");
        t
    };

    let body = format!("<h1>交接单</h1>\n{dir_views}\n{filter_html}\n{list_html}\n");
    Html(page_named(
        "交接单 · 灵台",
        "handoffs",
        &body,
        nav_admin_links(auth.as_deref()),
    ))
    .into_response()
}

/// 交接单可见性判定（REST `handoff_detail` 同款）：from/to/超管可读；
/// 越权与无行同 404（存在性不泄露）。
fn ui_handoff_readable(me: &str, is_super: bool, h: &HandoffRecord) -> bool {
    is_super || h.from_user == me || h.to_user == me
}

/// 交接单 404 页（越权与无行同形，防探测）。
fn ui_handoff_not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(page(
            "未找到交接单 · 灵台",
            "<h1>404 · 交接单不存在</h1>\n<p class=\"meta\">该单不存在或不可见。</p>\n\
             <p><a href=\"/handoffs\">← 返回交接单</a></p>",
        )),
    )
        .into_response()
}

/// JSON 值区块渲染（note/docs/memory_snapshots/session_refs）：标题 +
/// pretty JSON pre.body；损坏 JSON（历史脏行）回落原文转义展示。
fn ui_handoff_json_section(heading: &str, v: &serde_json::Value) -> String {
    let pretty = serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string());
    format!(
        "<h2>{heading}</h2>\n<pre class=\"body\">{}</pre>\n",
        html_escape(&pretty)
    )
}

/// 状态转移按钮/表单区（按当前状态 + 角色条件渲染）：
/// - pending：accept（to）、cancel（from/super）、redirect 表单
///   （pending=from/super）、decline 表单（to）
/// - accepted：done（to/from/super）、cancel（from/super）、redirect 表单
///   （accepted 仅超管）
/// - 终态：meta 提示
fn ui_handoff_actions(me: &str, is_super: bool, h: &HandoffRecord) -> String {
    let act = |label: &str, path: &str, cls: &str| -> String {
        format!(
            "<form class=\"inline\" method=\"post\" action=\"/ui/handoffs/{}/{}\">\
             <button type=\"submit\" class=\"{cls}\">{label}</button></form>",
            urlencode(&h.id),
            path
        )
    };
    let mut out = String::from("<h2>操作</h2>\n<p>");
    match h.status {
        HandoffStatus::Pending => {
            if h.to_user == me {
                out.push_str(&act("接受（accept）", "accept", "primary"));
            }
            if h.from_user == me || is_super {
                out.push_str(&act("撤单（cancel）", "cancel", "danger"));
            }
            if h.from_user == me || is_super {
                out.push_str(&format!(
                    "<form class=\"inline\" method=\"post\" action=\"/ui/handoffs/{}/redirect\">\
                     <input type=\"text\" name=\"to_user\" list=\"dl-users\" placeholder=\"改派给（username）\" required> \
                     <button type=\"submit\">改派（redirect）</button></form> ",
                    urlencode(&h.id)
                ));
            }
            if h.to_user == me {
                out.push_str(&format!(
                    "<form class=\"inline\" method=\"post\" action=\"/ui/handoffs/{}/decline\">\
                     <input type=\"text\" name=\"reason\" placeholder=\"拒收原因（可空）\"> \
                     <button type=\"submit\" class=\"danger\">拒收（decline）</button></form>",
                    urlencode(&h.id)
                ));
            }
        }
        HandoffStatus::Accepted => {
            out.push_str(&act("完成收权（done）", "done", "primary"));
            if h.from_user == me || is_super {
                out.push_str(&act("撤单（cancel）", "cancel", "danger"));
            }
            if is_super {
                out.push_str(&format!(
                    "<form class=\"inline\" method=\"post\" action=\"/ui/handoffs/{}/redirect\">\
                     <input type=\"text\" name=\"to_user\" list=\"dl-users\" placeholder=\"改派给（username）\" required> \
                     <button type=\"submit\">改派（redirect）</button></form>",
                    urlencode(&h.id)
                ));
            }
        }
        HandoffStatus::Done | HandoffStatus::Cancelled => {
            out.push_str("<span class=\"meta\">终态，无可用操作。</span>");
        }
    }
    out.push_str("</p>");
    out
}

/// GET /handoffs/{id}：交接单详情。可见性同 REST `handoff_detail`
/// （from/to/超管，越权 404 与无行同形）；全量渲染四 JSON 区块 +
/// declined 回查横幅 + 条件转移动作区。
async fn handoff_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let (me, is_super) = match auth.as_deref() {
        Some(c) => (c.user.clone(), c.is_super),
        None => (DEFAULT_OWNER.to_string(), true),
    };
    let h = match st.lt.store.get_handoff(&id).await {
        Ok(Some(h)) => h,
        Ok(None) => return ui_handoff_not_found(),
        Err(e) => return crate::api::error_response(e),
    };
    if !ui_handoff_readable(&me, is_super, &h) {
        return ui_handoff_not_found();
    }
    let declined = crate::api::handoff_declined(&st, &id)
        .await
        .unwrap_or_default();
    let declined_banner = declined
        .map(|d| {
            let reason = d
                .get("reason")
                .map(|v| if v.is_null() { "—".to_string() } else { v.to_string() })
                .unwrap_or_else(|| "—".to_string());
            let at = d.get("at").and_then(|v| v.as_str()).unwrap_or("—");
            format!(
                "<p class=\"error\">该单曾被拒收：reason {} · {}（可经 redirect 改派后重发）。</p>\n",
                html_escape(&reason),
                html_escape(at)
            )
        })
        .unwrap_or_default();

    let closed_cell = h
        .closed_at
        .as_deref()
        .map(html_escape)
        .unwrap_or_else(|| "—".to_string());
    // 改派受赠人 datalist（users 表清单——值域明确的自由输入降难）
    let users_dl = match st.lt.store.list_users().await {
        Ok(users) => format!(
            "<datalist id=\"dl-users\">{}</datalist>",
            users
                .iter()
                .map(|u| format!("<option value=\"{}\">", html_escape(&u.username)))
                .collect::<String>()
        ),
        // 只读降级面：读不到用户清单不拦详情页（datalist 是纯增强）
        Err(_) => String::new(),
    };
    let body = format!(
        "<h1>交接单 {}</h1>\n{declined_banner}\
         <table class=\"fields\">\n\
         <tr><th>单号</th><td><code>{}</code></td></tr>\n\
         <tr><th>状态</th><td>{}</td></tr>\n\
         <tr><th>发起人</th><td>{} @ {}（{}）</td></tr>\n\
         <tr><th>受赠人</th><td>{} @ {}（{}）</td></tr>\n\
         <tr><th>父单</th><td>{}</td></tr>\n\
         <tr><th>创建时间</th><td>{}</td></tr>\n\
         <tr><th>接受时间</th><td>{}</td></tr>\n\
         <tr><th>关闭时间</th><td>{closed_cell}</td></tr>\n\
         </table>\n{}{}{}{}{}",
        html_escape(&truncate_chars(&h.id, 16)),
        html_escape(&h.id),
        html_escape(h.status.as_str()),
        html_escape(&h.from_user),
        html_escape(h.from_machine.as_deref().unwrap_or("—")),
        html_escape(h.from_agent.as_deref().unwrap_or("—")),
        html_escape(&h.to_user),
        html_escape(h.to_machine.as_deref().unwrap_or("—")),
        html_escape(h.to_agent.as_deref().unwrap_or("—")),
        h.parent_handoff_id
            .as_deref()
            .map(|s| format!("<code>{}</code>", html_escape(s)))
            .unwrap_or_else(|| "—".to_string()),
        html_escape(&h.created_at),
        h.accepted_at
            .as_deref()
            .map(html_escape)
            .unwrap_or_else(|| "—".to_string()),
        ui_handoff_json_section("note", &h.note),
        ui_handoff_json_section("docs", &h.docs),
        ui_handoff_json_section("memory_snapshots", &h.memory_snapshots),
        ui_handoff_json_section("session_refs", &h.session_refs),
        ui_handoff_actions(&me, is_super, &h),
    );
    let body = format!("{body}{users_dl}");
    Html(page_named(
        "交接单详情 · 灵台",
        "handoffs",
        &body,
        nav_admin_links(auth.as_deref()),
    ))
    .into_response()
}

/// 转移动作上下文（REST `handoff_action_ctx` 复用：可见性门 + actor）；
/// Err 已是渲染好的 Response（404 同形 / store 错误）。
async fn ui_handoff_ctx(
    st: &Arc<AppState>,
    auth: &Option<Extension<AuthContext>>,
    headers: &axum::http::HeaderMap,
    id: &str,
) -> Result<(HandoffRecord, String, bool, String), Response> {
    crate::api::handoff_action_ctx(st, auth, headers, id).await
}

/// 转移动作 store 错误分类（REST `handoff_action_store_err` 的 HTML 皮）：
/// NotFound → 404 与无行同形、Invalid（状态机拒）→ 409 冲突页、其余
/// 通用错误响应。
fn ui_handoff_store_err(_id: &str, e: anyhow::Error) -> Response {
    match e.downcast_ref::<lingtai_core::model::CoreError>() {
        Some(lingtai_core::model::CoreError::NotFound(_)) => ui_handoff_not_found(),
        Some(lingtai_core::model::CoreError::Invalid(msg)) => ui_handoff_conflict(msg),
        _ => crate::api::error_response(e),
    }
}

/// POST /ui/handoffs/{id}/accept：仅 to_user（REST 同款）；303 回详情。
async fn ui_handoff_accept(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (rec, me, _is_super, actor) = match ui_handoff_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if rec.to_user != me {
        return ui_handoff_forbidden(&format!("handoff {id}: accept 仅受赠人（to_user）可操作"));
    }
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Accepted, &actor)
        .await
    {
        Ok(updated) => {
            crate::api::audit_handoff_event(
                &st,
                crate::api::HANDOFF_EVENT_ACCEPTED,
                &actor,
                crate::api::handoff_event_payload(&updated),
            )
            .await;
            Redirect::to(&format!("/handoffs/{id}")).into_response()
        }
        Err(e) => ui_handoff_store_err(&id, e),
    }
}

/// POST /ui/handoffs/{id}/done：to|from|超管（ctx 可见性即角色门）；
/// 仅 accepted（store 状态机拒 → 409）；303 回详情。
async fn ui_handoff_done(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (rec, _me, _is_super, actor) = match ui_handoff_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let _ = rec;
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Done, &actor)
        .await
    {
        Ok(updated) => {
            crate::api::audit_handoff_event(
                &st,
                crate::api::HANDOFF_EVENT_DONE,
                &actor,
                crate::api::handoff_event_payload(&updated),
            )
            .await;
            Redirect::to(&format!("/handoffs/{id}")).into_response()
        }
        Err(e) => ui_handoff_store_err(&id, e),
    }
}

/// POST /ui/handoffs/{id}/cancel：发起人或超管；幂等（已 cancelled →
/// 303 不重复审计）；303 回详情。
async fn ui_handoff_cancel(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (rec, me, is_super, actor) = match ui_handoff_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !(is_super || rec.from_user == me) {
        return ui_handoff_forbidden(&format!(
            "handoff {id}: cancel 仅发起人（from_user）或超管可操作"
        ));
    }
    if rec.status == HandoffStatus::Cancelled {
        return Redirect::to(&format!("/handoffs/{id}")).into_response();
    }
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Cancelled, &actor)
        .await
    {
        Ok(updated) => {
            crate::api::audit_handoff_event(
                &st,
                crate::api::HANDOFF_EVENT_CANCELLED,
                &actor,
                crate::api::handoff_event_payload(&updated),
            )
            .await;
            Redirect::to(&format!("/handoffs/{id}")).into_response()
        }
        Err(e) => ui_handoff_store_err(&id, e),
    }
}

/// POST /ui/handoffs/{id}/redirect 表单形态：to_user 输入 + reason 可空。
#[derive(Deserialize)]
struct UiHandoffRedirectForm {
    to_user: String,
}

/// POST /ui/handoffs/{id}/redirect：pending = 发起人或超管、accepted =
/// 仅超管、终态 409 优先于 403（REST 同款次序）；目标 username 白名单
/// 前置校验；CAS 期望态防并发翻态；303 回详情。
async fn ui_handoff_redirect(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<UiHandoffRedirectForm>,
) -> Response {
    let (rec, me, is_super, actor) = match ui_handoff_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !crate::auth::valid_username(&f.to_user) {
        return ui_handoff_bad_request(&format!(
            "redirect 目标 username {:?} 非法：须匹配白名单 ^[a-z0-9][a-z0-9_-]{{0,31}}$",
            f.to_user
        ));
    }
    let authorized = match rec.status {
        HandoffStatus::Pending => is_super || rec.from_user == me,
        HandoffStatus::Accepted => is_super,
        HandoffStatus::Done | HandoffStatus::Cancelled => false,
    };
    if !authorized {
        return match rec.status {
            HandoffStatus::Done | HandoffStatus::Cancelled => ui_handoff_conflict(&format!(
                "handoff {id} 已终态（{}），不可 redirect（仅 pending/accepted）",
                rec.status.as_str()
            )),
            _ => ui_handoff_forbidden(&format!(
                "handoff {id}: redirect pending 态 = 发起人或超管、accepted 态仅超管"
            )),
        };
    }
    let old_to = rec.to_user.clone();
    match st
        .lt
        .store
        .redirect_handoff(&id, &f.to_user, rec.status, &actor)
        .await
    {
        Ok(updated) => {
            let mut payload = crate::api::handoff_event_payload(&updated);
            payload["old_to"] = serde_json::json!(old_to);
            payload["new_to"] = serde_json::json!(updated.to_user);
            crate::api::audit_handoff_event(
                &st,
                crate::api::HANDOFF_EVENT_REDIRECTED,
                &actor,
                payload,
            )
            .await;
            Redirect::to(&format!("/handoffs/{id}")).into_response()
        }
        Err(e) => ui_handoff_conflict(&format!("handoff {id}: {e}")),
    }
}

/// POST /ui/handoffs/{id}/decline 表单形态：reason 可空。
#[derive(Deserialize)]
struct UiHandoffDeclineForm {
    reason: Option<String>,
}

/// POST /ui/handoffs/{id}/decline：仅 to_user、仅 pending（REST 同款）；
/// 不改单据状态（events 落 `handoff.declined` 详情回查键）；303 回详情。
async fn ui_handoff_decline(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<UiHandoffDeclineForm>,
) -> Response {
    let (rec, me, _is_super, actor) = match ui_handoff_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if rec.to_user != me {
        return ui_handoff_forbidden(&format!("handoff {id}: decline 仅受赠人（to_user）可操作"));
    }
    if rec.status != HandoffStatus::Pending {
        return ui_handoff_conflict(&format!(
            "handoff {id} 非 pending（当前 {}），decline 仅配 pending",
            rec.status.as_str()
        ));
    }
    let mut payload = crate::api::handoff_event_payload(&rec);
    payload["reason"] = serde_json::json!(f.reason);
    let e = lingtai_core::model::NewEvent {
        kind: crate::api::HANDOFF_DECLINED_EVENT.to_string(),
        actor,
        payload,
    };
    match lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        Ok(_) => Redirect::to(&format!("/handoffs/{id}")).into_response(),
        Err(err) => crate::api::error_response(err),
    }
}

// ---- Webhooks 管理页 /webhooks（2026-12-01）：M64 五路由的 UI 皮 ----
//
// 门沿 users 族（user_management_denied 超管门，webhooks.rs 同款）；
// secret 管理面脱敏（尾 4 位）与创建一次性全量显示（R-M64-4 沿
// UserTokenDto 先例——结果页不走 303）。

/// GET /webhooks：订阅列表 + 建表单（+ 创建结果页形态：`created`
/// Some 时页首一次性显示 secret 全量）。
async fn webhooks_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let rows = match st.lt.store.list_webhooks().await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    // 创建结果（一次性 secret 显示）由 ui_webhook_create 渲染——列表页
    // 本体不承载
    render_webhooks_page(&rows, None, auth.as_deref()).await
}

/// 建/改后的重渲染形态：`banner` = 一次性 secret 提示（ok-token 横幅）。
async fn render_webhooks_page(
    rows: &[lingtai_core::backend::WebhookRecord],
    banner: Option<String>,
    auth: Option<&AuthContext>,
) -> Response {
    let secret_tail = |s: &str| -> String {
        let n = s.chars().count();
        s.chars().skip(n.saturating_sub(4)).collect()
    };
    let list_html = if rows.is_empty() {
        String::from("<p class=\"meta\">暂无订阅。</p>")
    } else {
        let mut t = String::from(
            "<table class=\"fields\">\n<tr><th>接收端点</th><th>事件过滤</th><th>启用</th>\
             <th>签名密钥</th><th>投递游标</th><th>创建时间</th><th>操作</th></tr>\n",
        );
        for w in rows {
            let toggle_label = if w.enabled { "停用" } else { "启用" };
            t.push_str(&format!(
                "<tr><td><code>{}</code></td><td>{}</td><td>{}</td>\
                 <td>…{}</td><td><code>{}</code></td><td>{}</td>\
                 <td><form class=\"inline\" method=\"post\" action=\"/ui/webhooks/{}/toggle\">\
                 <button type=\"submit\">{}</button></form> \
                 <form class=\"inline\" method=\"post\" action=\"/ui/webhooks/{}/replay\">\
                 <input type=\"text\" name=\"after\" placeholder=\"after(可空=全量)\" style=\"width:10rem\"> \
                 <button type=\"submit\">回放</button></form> \
                 <form class=\"inline\" method=\"post\" action=\"/ui/webhooks/{}/delete\">\
                 <button type=\"submit\" class=\"danger\">删除</button></form></td></tr>\n",
                html_escape(&w.url),
                html_escape(&w.kinds.join(", ")),
                if w.enabled { "✓" } else { "✗" },
                html_escape(&secret_tail(&w.secret)),
                html_escape(&w.last_delivered_id),
                html_escape(w.created_at.get(..19).unwrap_or(&w.created_at)),
                urlencode(&w.id),
                toggle_label,
                urlencode(&w.id),
                urlencode(&w.id),
            ));
        }
        t.push_str("</table>");
        t
    };
    let create_form = "<h2>新建订阅</h2>\n\
         <form class=\"edit\" method=\"post\" action=\"/ui/webhooks\">\n\
         <label>接收端点（http/https）\n\
         <input type=\"text\" name=\"url\" placeholder=\"https://example.invalid/hook\" required></label>\n\
         <fieldset style=\"border:0;padding:0;margin:0\">\n\
         <legend style=\"font-size:.875rem;color:var(--fg-muted)\">事件过滤（族通配，可多选；不选 = 全部事件）</legend>\n\
         <label style=\"display:inline-flex;align-items:center;gap:.3rem;margin:.15rem .9rem .15rem 0;font-size:.875rem\">\n\
         <input type=\"checkbox\" name=\"kinds\" value=\"memories.*\">记忆入库/失效（memories.*）</label>\n\
         <label style=\"display:inline-flex;align-items:center;gap:.3rem;margin:.15rem .9rem .15rem 0;font-size:.875rem\">\n\
         <input type=\"checkbox\" name=\"kinds\" value=\"memory.*\">编辑/弃用/反馈（memory.*）</label>\n\
         <label style=\"display:inline-flex;align-items:center;gap:.3rem;margin:.15rem .9rem .15rem 0;font-size:.875rem\">\n\
         <input type=\"checkbox\" name=\"kinds\" value=\"dream.*\">提炼管道（dream.*）</label>\n\
         <label style=\"display:inline-flex;align-items:center;gap:.3rem;margin:.15rem .9rem .15rem 0;font-size:.875rem\">\n\
         <input type=\"checkbox\" name=\"kinds\" value=\"handoff.*\">交接单（handoff.*）</label>\n\
         <label style=\"display:inline-flex;align-items:center;gap:.3rem;margin:.15rem .9rem .15rem 0;font-size:.875rem\">\n\
         <input type=\"checkbox\" name=\"kinds\" value=\"conflicts.*\">矛盾审计（conflicts.*）</label>\n\
         <label style=\"display:inline-flex;align-items:center;gap:.3rem;margin:.15rem .9rem .15rem 0;font-size:.875rem\">\n\
         <input type=\"checkbox\" name=\"kinds\" value=\"user.*\">账号治理（user.*）</label>\n\
         <label style=\"display:inline-flex;align-items:center;gap:.3rem;margin:.15rem .9rem .15rem 0;font-size:.875rem\">\n\
         <input type=\"checkbox\" name=\"kinds\" value=\"team.*\">团队/归属/档位（team.*）</label>\n\
         </fieldset>\n\
         <label>精确 kind 补充（可空，逗号分隔——族复选之外的细粒度如 memories.approved）\n\
         <input type=\"text\" name=\"kinds\" placeholder=\"memories.approved\"></label>\n\
         <label>签名密钥（可空 = 服务端生成 32 字节 CSPRNG hex；显式给须 ≥16 字符）\n\
         <input type=\"text\" name=\"secret\" placeholder=\"留空自动生成\"></label>\n\
         <button type=\"submit\" class=\"primary\">创建订阅</button>\n\
         </form>\n\
         <p class=\"meta\">HMAC-SHA256 签名密钥仅在创建响应一次性显示（管理面此后只见尾 4 位）。</p>";
    let banner_html = banner
        .map(|b| format!("<p class=\"ok-token\">{b}</p>\n"))
        .unwrap_or_default();
    let body = format!("<h1>Webhooks 订阅</h1>\n{banner_html}{list_html}\n{create_form}");
    Html(page_named(
        "Webhooks · 灵台",
        "webhooks",
        &body,
        nav_admin_links(auth),
    ))
    .into_response()
}

/// 建/删/改/replay 后的列表页快速重取（门已过，错误即通用响应）。
async fn webhooks_rows(st: &Arc<AppState>) -> Vec<lingtai_core::backend::WebhookRecord> {
    st.lt.store.list_webhooks().await.unwrap_or_default()
}

/// POST /ui/webhooks：创建订阅（url 校验 + secret 规则照搬 REST create；
/// secret 全量一次性在结果页显示——不走 303，R-M64-4）。表单经
/// [`axum::extract::RawForm`] 手工解析：kinds 是**复选框族（重复键）+
/// 精确文本框（逗号分隔）**两源混合——`serde_urlencoded` 不支持重复键
/// 聚合 Vec，RawForm + `form_urlencoded` 逐对解析天然支持。
async fn ui_webhook_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    raw: axum::extract::RawForm,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let pairs: Vec<(String, String)> = form_urlencoded::parse(&raw.0)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let first = |name: &str| -> Option<String> {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let url = first("url").unwrap_or_default();
    let url = match validate_webhook_url(&url) {
        Ok(u) => u,
        Err(msg) => return ui_handoff_bad_request(&msg),
    };
    // kinds 混合归一：复选框族（重复 kinds 键）+ 精确文本框（逗号分隔）
    // 拼接后统一拆分去空，再按值去重保序（复选在前、文本在后）
    let kinds: Vec<String> = {
        let mut seen = std::collections::HashSet::new();
        pairs
            .iter()
            .filter(|(k, _)| k == "kinds")
            .flat_map(|(_, v)| v.split(','))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|s| seen.insert((*s).to_string()))
            .map(String::from)
            .collect()
    };
    let secret = first("secret").and_then(|s| {
        let t = s.trim().to_string();
        (!t.is_empty()).then_some(t)
    });
    let secret = match secret.as_deref() {
        Some(s) => {
            if s.chars().count() < 16 {
                return ui_handoff_bad_request(
                    "secret 显式给定须 ≥16 字符（HMAC 安全下限；留空由服务端生成）",
                );
            }
            s.to_string()
        }
        None => crate::auth::generate_user_token(),
    };
    let w = match st.lt.store.create_webhook(&url, &secret, &kinds).await {
        Ok(w) => w,
        Err(e) => return crate::api::error_response(e),
    };
    let actor = crate::api::user_mgmt_actor(&auth, &headers);
    audit_webhook_ui(
        &st,
        "webhook.created",
        &actor,
        serde_json::json!({ "id": w.id, "url": w.url, "kinds": w.kinds }),
    )
    .await;
    let rows = webhooks_rows(&st).await;
    let banner = format!(
        "订阅已创建。secret（<b>仅此一次显示，请立即保存</b>）：<code>{}</code>",
        html_escape(&secret)
    );
    // 创建结果页一次性形态（沿 users token 先例：不走 303，secret 仅此
    // 一屏可见）
    render_webhooks_page(&rows, Some(banner), auth.as_deref()).await
}

/// POST /ui/webhooks/{id}/toggle：enabled 翻转（PATCH update 的 UI 形态）；
/// 303 回列表。
async fn ui_webhook_toggle(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let current = st
        .lt
        .store
        .list_webhooks()
        .await
        .ok()
        .and_then(|rows| rows.into_iter().find(|w| w.id == id));
    let Some(w) = current else {
        return ui_handoff_not_found();
    };
    match st
        .lt
        .store
        .update_webhook(&id, None, None, Some(!w.enabled))
        .await
    {
        Ok(Some(updated)) => {
            let actor = crate::api::user_mgmt_actor(&auth, &headers);
            audit_webhook_ui(
                &st,
                "webhook.updated",
                &actor,
                serde_json::json!({ "id": updated.id, "enabled": updated.enabled }),
            )
            .await;
            Redirect::to("/webhooks").into_response()
        }
        Ok(None) => ui_handoff_not_found(),
        Err(e) => crate::api::error_response(e),
    }
}

/// POST /ui/webhooks/{id}/delete：删订阅（游标/attempts kv 残留无害——
/// 订阅已删即永不触达）；303 回列表。
async fn ui_webhook_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.delete_webhook(&id).await {
        Ok(true) => {
            let actor = crate::api::user_mgmt_actor(&auth, &headers);
            audit_webhook_ui(
                &st,
                "webhook.deleted",
                &actor,
                serde_json::json!({ "id": id }),
            )
            .await;
            Redirect::to("/webhooks").into_response()
        }
        Ok(false) => ui_handoff_not_found(),
        Err(e) => crate::api::error_response(e),
    }
}

/// POST /ui/webhooks/{id}/replay 表单形态：after 可空（空 = 回拨最早，
/// 全量回放——M72 R-M72-1）。
#[derive(Deserialize)]
struct UiWebhookReplayForm {
    after: Option<String>,
}

/// POST /ui/webhooks/{id}/replay：游标回拨（set_webhook_cursor 为准，
/// 并发删除下静默 no-op）；303 回列表。
async fn ui_webhook_replay(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<UiWebhookReplayForm>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let after = f.after.as_deref().map(str::trim).unwrap_or("");
    match st.lt.store.set_webhook_cursor(&id, after).await {
        Ok(()) => {
            let actor = crate::api::user_mgmt_actor(&auth, &headers);
            audit_webhook_ui(
                &st,
                "webhook.replayed",
                &actor,
                serde_json::json!({ "id": id, "after": after }),
            )
            .await;
            Redirect::to("/webhooks").into_response()
        }
        Err(e) => crate::api::error_response(e),
    }
}

/// webhook url 校验（webhooks.rs `validate_url` 同款规则：http/https
/// scheme + 非空 host + 长度上限）。
fn validate_webhook_url(url: &str) -> Result<String, String> {
    let url = url.trim().to_string();
    if url.is_empty() {
        return Err("url 不能为空".to_string());
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!("url {url:?} 非法：须以 http:// 或 https:// 开头"));
    }
    if url.chars().count() > 2048 {
        return Err("url 超长（上限 2048 字符）".to_string());
    }
    Ok(url)
}

async fn audit_webhook_ui(st: &Arc<AppState>, kind: &str, actor: &str, payload: serde_json::Value) {
    crate::api::audit_user_event_payload(st, kind, actor, payload).await;
}

/// 矛盾裁决表单形态：action（confirm/dismiss）+ confirm 时的 keep 侧
///（left/right）。
#[derive(Deserialize)]
struct UiConflictResolveForm {
    action: String,
    #[serde(default)]
    keep: Option<String>,
}

/// POST /ui/conflicts/{id}/resolve：人工裁决（M86 A3）。owner 门照搬
/// REST（普通用户仅本人库记录，越权 404 同形）；动作经
/// [`Lingtai::resolve_conflict`] 高层门面单事务（abandon/restore/reason
/// 细节在门面内）；303 回审核队列。
async fn ui_conflict_resolve(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
    Path(id): Path<String>,
    Form(f): Form<UiConflictResolveForm>,
) -> Response {
    let guard = match guard_of(&st, auth.clone()).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let row = match st.lt.store.get_conflict(&id).await {
        Ok(Some(r)) => r,
        Ok(None) => return ui_handoff_not_found(),
        Err(e) => return crate::api::error_response(e),
    };
    if let Some(view) = guard.scope_view() {
        if row.owner != view.user {
            return ui_handoff_not_found();
        }
    }
    let action = match f.action.as_str() {
        "confirm" => lingtai_core::model::ConflictAction::Confirm,
        "dismiss" => lingtai_core::model::ConflictAction::Dismiss,
        other => {
            return ui_handoff_bad_request(&format!("action {other:?} 非法（confirm/dismiss）"));
        }
    };
    // keep 侧：confirm 必带（left/right），dismiss 无需
    let keep = match (f.action.as_str(), f.keep.as_deref()) {
        ("dismiss", _) => None,
        (_, Some("left")) => Some(lingtai_core::model::ConflictSide::Left),
        (_, Some("right")) => Some(lingtai_core::model::ConflictSide::Right),
        (_, other) => {
            return ui_handoff_bad_request(&format!("confirm 需 keep=left|right，got {other:?}"));
        }
    };
    let actor = crate::api::user_mgmt_actor(&auth, &headers);
    match st.lt.resolve_conflict(&id, action, keep, &actor).await {
        Ok(_rec) => Redirect::to("/review").into_response(),
        Err(e) => crate::api::error_response(e),
    }
}

// ---- 会话底账列表 /transcripts（2026-12-01，UI 补全第二批）：M53
// 检索面（REST `GET /api/transcripts`）的 UI 皮。 ----

/// 每页条数（over-fetch 1 判下一页，memories_page 同法）。
const TRANSCRIPTS_PAGE_LIMIT: u32 = 50;

/// 列表 query：检索词 + machine/session_id/project 过滤 + offset 分页；
/// owner 仅超管/信任态可用（普通用户被 REST 同款硬门强制本人，入参
/// 无意义故不出表单）。
#[derive(Deserialize)]
struct TranscriptsBrowseQuery {
    q: Option<String>,
    owner: Option<String>,
    machine: Option<String>,
    session_id: Option<String>,
    project: Option<String>,
    offset: Option<u32>,
}

/// `GET /transcripts`：会话底账列表/检索页（wide）。门照搬 REST
/// `list_transcripts`：普通用户（scope_view Some）强制 owner=本人；
/// 超管/信任态全量且 owner 参数可用。行链接复用 `/transcripts/{id}`
/// 查看页；`include_purged: false`（tombstone 行不入管理列表——治理
/// 巡检面在 REST）。
async fn transcripts_page(
    State(st): State<Arc<AppState>>,
    Query(p): Query<TranscriptsBrowseQuery>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let owner_filter = match guard.scope_view() {
        Some(view) => Some(view.user.clone()),
        None => p.owner.clone(),
    };
    let filter = lingtai_core::backend::TranscriptFilter {
        owner: owner_filter,
        machine: p.machine.clone(),
        session_id: p.session_id.clone(),
        project: p.project.clone(),
        query: p.q.clone(),
        range: None,
        include_purged: false,
    };
    let offset = p.offset.unwrap_or(0);
    let mut rows = match st
        .lt
        .store
        .list_transcripts(&filter, TRANSCRIPTS_PAGE_LIMIT + 1, offset)
        .await
    {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    let has_next = rows.len() > TRANSCRIPTS_PAGE_LIMIT as usize;
    rows.truncate(TRANSCRIPTS_PAGE_LIMIT as usize);

    // 检索表单（owner 下拉仅超管/信任态显示——普通用户被硬门强制本人，
    // 无输入意义；值域 = users 表清单，bounded）
    let is_all_scope = guard.scope_view().is_none();
    let mut fields = String::new();
    if is_all_scope {
        let users = match st.lt.store.list_users().await {
            Ok(u) => u,
            Err(e) => return crate::api::error_response(e),
        };
        let mut owner_opts = String::from("<option value=\"\">全部用户</option>");
        for u in &users {
            let selected = if p.owner.as_deref() == Some(u.username.as_str()) {
                " selected"
            } else {
                ""
            };
            owner_opts.push_str(&format!(
                "<option value=\"{}\"{selected}>{}</option>",
                html_escape(&u.username),
                html_escape(&u.username)
            ));
        }
        fields.push_str(&format!(
            "<label>所有者 <select name=\"owner\">{owner_opts}</select></label>\n"
        ));
    }
    for (name, label, val, ph) in [
        ("q", "检索", p.q.as_deref(), "全文子串…"),
        ("machine", "机器", p.machine.as_deref(), ""),
        ("session_id", "会话", p.session_id.as_deref(), ""),
        ("project", "项目", p.project.as_deref(), ""),
    ] {
        fields.push_str(&format!(
            "<label>{label} <input type=\"text\" name=\"{name}\" value=\"{}\" placeholder=\"{ph}\"></label>\n",
            html_escape(val.unwrap_or(""))
        ));
    }
    let filter_html = format!(
        "<form class=\"browse-filter\" method=\"get\" action=\"/transcripts\">\n\
         {fields}<button type=\"submit\" class=\"primary\">检索</button></form>"
    );

    let list_html = if rows.is_empty() {
        String::from("<p class=\"meta\">无会话记录。</p>")
    } else {
        let mut t = String::from(
            "<table class=\"fields\">\n<tr><th>时间</th><th>所有者</th><th>机器</th>\
             <th>会话</th><th>代理</th><th>摘要</th></tr>\n",
        );
        for r in &rows {
            let mark = if r.untrusted { " ⚠外部" } else { "" };
            t.push_str(&format!(
                "<tr><td style=\"white-space:nowrap\"><a href=\"/transcripts/{}\">{}</a></td>\
                 <td>{}</td><td>{}</td>\
                 <td><code style=\"white-space:nowrap\">{}</code></td><td style=\"white-space:nowrap\">{}</td>\
                 <td>{}{}</td></tr>\n",
                urlencode(&r.id),
                html_escape(&truncate_chars(&r.at, 19)),
                html_escape(&r.owner),
                html_escape(&truncate_chars(&r.machine, 24)),
                html_escape(&truncate_chars(&r.session_id, 16)),
                html_escape(&r.agent),
                html_escape(&truncate_chars(r.excerpt.trim(), 60)),
                mark,
            ));
        }
        t.push_str("</table>");
        t
    };

    // 分页链接（保持全部筛选参数；qs 闭包借用 p，先于 move 使用）
    let base = {
        let mut parts: Vec<String> = Vec::new();
        for (k, v) in [
            ("q", p.q.as_deref()),
            ("owner", p.owner.as_deref()),
            ("machine", p.machine.as_deref()),
            ("session_id", p.session_id.as_deref()),
            ("project", p.project.as_deref()),
        ] {
            if let Some(v) = v.filter(|s| !s.is_empty()) {
                parts.push(format!("{k}={}", urlencode(v)));
            }
        }
        if parts.is_empty() {
            "/transcripts".to_string()
        } else {
            format!("/transcripts?{}", parts.join("&"))
        }
    };
    let qs = |off: u32| -> String {
        if off > 0 {
            format!("{base}&offset={off}")
        } else {
            base.clone()
        }
    };
    let mut pager_html = String::from("<div class=\"pager\">");
    if offset > 0 {
        pager_html.push_str(&format!(
            "<a href=\"{}\">← 上一页</a>",
            html_escape(&qs(offset.saturating_sub(TRANSCRIPTS_PAGE_LIMIT)))
        ));
    }
    if has_next {
        pager_html.push_str(&format!(
            "<a href=\"{}\">下一页 →</a>",
            html_escape(&qs(offset + TRANSCRIPTS_PAGE_LIMIT))
        ));
    }
    if !rows.is_empty() {
        pager_html.push_str(&format!(
            "<span class=\"meta\">第 {}–{} 条</span>",
            offset + 1,
            offset + rows.len() as u32
        ));
    }
    pager_html.push_str("</div>");

    let body = format!("<h1>会话底账</h1>\n{filter_html}\n{list_html}\n{pager_html}\n");
    Html(page_named(
        "会话底账 · 灵台",
        "transcripts",
        &body,
        acl_link,
    ))
    .into_response()
}

// ---- 实体清单/邻域页 /graph/entities（2026-12-01，UI 补全第二批）：
// M89 实体图谱 REST 面（`GET /api/graph/entities` + entities_for 清单）
// 的 UI 皮。 ----

/// 实体页 query：无 seed = scope 维度清单；seed 在场 = 邻域视图（hops
/// 经 [`crate::api::resolve_graph_hops`]，缺省 1）。
#[derive(Deserialize)]
struct EntitiesBrowseQuery {
    scope: Option<String>,
    seed: Option<String>,
    hops: Option<u32>,
}

/// `GET /graph/entities`：实体清单 + 邻域双视图（零 JS）。scope 归一与
/// Reader 门照搬 REST `entity_graph_view`（`personal_default` 兜底 +
/// `denied` 403）；邻域经 [`Lingtai::entity_neighborhood`]（双 miss →
/// 404 页，R-M89-3）；实体数据的 scope 过滤由 `entities_for`/关系查询
/// 天然收口（M18），不做 personal 前缀门（显式查询面语义）。
async fn entities_page(
    State(st): State<Arc<AppState>>,
    Query(p): Query<EntitiesBrowseQuery>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let scope = p
        .scope
        .clone()
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return ui_forbidden(&d);
    }

    // 邻域视图：seed 在场（空串视同缺省 → 清单）
    let Some(seed) = p.seed.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return entities_list_page(&st, &guard, &scope, acl_link).await;
    };
    let hops = match crate::api::resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => return graph_bad_request_page(&msg, acl_link),
    };
    let sub = match st.lt.entity_neighborhood(seed, &scope, hops).await {
        // 双 miss（canonical + 别名）→ 404 页（判定源在 core，R-M89-3）
        Ok(Some(sub)) => sub,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Html(page_named(
                    "未找到 · 灵台",
                    "graph",
                    &format!(
                        "<h1>未找到该实体</h1>\n<p>范围 <code>{}</code> 下无实体 \
                         <code>{}</code>（canonical 与别名均未命中）。</p>\n\
                         <p><a href=\"/graph/entities?scope={}\">← 返回清单</a></p>",
                        html_escape(&scope),
                        html_escape(seed),
                        urlencode(&scope)
                    ),
                    acl_link,
                )),
            )
                .into_response();
        }
        Err(e) => return crate::api::error_response(e),
    };
    let seed_url = format!(
        "/graph/entities?scope={}&seed={}",
        urlencode(&scope),
        urlencode(seed)
    );
    let mut nodes_t = String::from(
        "<table class=\"fields\">\n<tr><th>实体</th><th>类型</th><th>度数</th></tr>\n",
    );
    for n in &sub.nodes {
        let is_seed = n.name == seed;
        nodes_t.push_str(&format!(
            "<tr><td>{}<a href=\"{seed_url}&hops={hops}\">{}</a>{}</td><td>{}</td><td>{}</td></tr>\n",
            if is_seed { "<strong>" } else { "" },
            html_escape(&n.name),
            if is_seed { "</strong>" } else { "" },
            n.type_.as_deref().map(html_escape).unwrap_or_else(|| "—".to_string()),
            n.degree,
        ));
    }
    nodes_t.push_str("</table>");
    let mut edges_t = String::from(
        "<table class=\"fields\">\n<tr><th>源实体</th><th>关系谓词</th><th>目标实体</th>\
         <th>溯源记忆</th></tr>\n",
    );
    for e in &sub.edges {
        // 节点表恒含子图全实体（「nodes 恒含 seed」不变量的超集），按
        // id 取名兜底 id 原文
        let name_of = |id: &str| -> String {
            sub.nodes
                .iter()
                .find(|n| n.id == id)
                .map(|n| n.name.clone())
                .unwrap_or_else(|| id.to_string())
        };
        let src_mem = format!(
            "<a href=\"/memories/{}\">{}</a>",
            urlencode(&e.source_memory_id),
            html_escape(&truncate_chars(&e.source_memory_id, 12))
        );
        edges_t.push_str(&format!(
            "<tr><td>{}</td><td><code>{}</code></td><td>{}</td><td>{src_mem}</td></tr>\n",
            html_escape(&name_of(&e.src_id)),
            html_escape(&e.predicate),
            html_escape(&name_of(&e.dst_id)),
        ));
    }
    edges_t.push_str("</table>");
    let other = if hops == 1 { 2 } else { 1 };
    let body = format!(
        "<h1>实体邻域</h1>\n\
         <p class=\"meta\">种子 <code>{}</code> · 范围 <code>{}</code> · \
         <a href=\"{seed_url}&hops={other}\">{other} 跳</a> · \
         <a href=\"/graph/entities?scope={}\">← 返回清单</a></p>\n\
         <h2>节点（{hops} 跳）</h2>\n{nodes_t}\n\
         <h2>关系（有向三元组，不折叠）</h2>\n{edges_t}\n",
        html_escape(seed),
        html_escape(&scope),
        urlencode(&scope),
    );
    Html(page_named("实体邻域 · 灵台", "graph", &body, acl_link)).into_response()
}

/// 实体清单正文（scope 维度全清单 + scope 快捷胶囊 + 自由输入切换）。
/// `guard` 仅用于普通用户的 scope 快捷胶囊裁剪（scope_view 之外的
/// project/team 胶囊对不可见者无意义——点击即 403，干脆不展示）。
async fn entities_list_page(
    st: &Arc<AppState>,
    guard: &ScopeGuard,
    scope: &str,
    acl_link: bool,
) -> Response {
    let entities = match st.lt.store.entities_for(scope, None).await {
        Ok(e) => e,
        Err(e) => return crate::api::error_response(e),
    };
    let list_html = if entities.is_empty() {
        String::from("<p class=\"meta\">该 scope 暂无实体（dream entity pass 抽取产出）。</p>")
    } else {
        let mut t = String::from(
            "<table class=\"fields\">\n<tr><th>实体名</th><th>类型</th><th>创建时间</th></tr>\n",
        );
        for e in &entities {
            let seed_url = format!(
                "/graph/entities?scope={}&seed={}",
                urlencode(scope),
                urlencode(&e.name)
            );
            t.push_str(&format!(
                "<tr><td><a href=\"{seed_url}\">{}</a></td><td>{}</td><td>{}</td></tr>\n",
                html_escape(&e.name),
                e.type_
                    .as_deref()
                    .map(html_escape)
                    .unwrap_or_else(|| "—".to_string()),
                html_escape(&e.created_at.format("%Y-%m-%d %H:%M:%S").to_string()),
            ));
        }
        t.push_str("</table>");
        t
    };
    // scope 快捷胶囊：本人 personal 恒在；project/team 按可见性裁剪
    let mut scope_views = String::from("<div class=\"views\">");
    let mut capsules: Vec<String> = vec![
        guard
            .personal_default()
            .unwrap_or_else(|| "personal:default".into()),
    ];
    for s in ["project:alpha", "team:eng"] {
        if guard.denied(s, Role::Reader).is_none() {
            capsules.push(s.to_string());
        }
    }
    for s in &capsules {
        let cur = s == scope;
        scope_views.push_str(&format!(
            "<a{} href=\"/graph/entities?scope={}\">{}</a>",
            if cur { " class=\"cur\"" } else { "" },
            urlencode(s),
            html_escape(s)
        ));
    }
    scope_views.push_str("</div>");
    let scope_form = format!(
        "<form class=\"browse-filter\" method=\"get\" action=\"/graph/entities\">\n\
         <label>范围 <input type=\"text\" name=\"scope\" value=\"{}\" placeholder=\"personal:default\"></label>\n\
         <button type=\"submit\" class=\"primary\">切换</button></form>",
        html_escape(scope)
    );
    let body = format!(
        "<h1>实体清单</h1>\n{scope_views}\n{scope_form}\n\
         <p class=\"meta\">范围 <code>{}</code> · {} 个实体（dream entity pass 抽取；\
         点击实体查看邻域与有向关系）。</p>\n{list_html}\n",
        html_escape(scope),
        entities.len()
    );
    Html(page_named("实体清单 · 灵台", "graph", &body, acl_link)).into_response()
}

/// 单条 source 指针 → 安全 HTML：`lt:t:` 走 transcript 下钻页；五记忆
/// 指针族（后缀即记忆 id，前缀集与 MCP `mem_source` 的
/// `memory_pointer_id` 同口径——M34 簇/M44 晋升泛化/M51 提案目标，
/// archived 放行、不递归）直达原件详情页，hover 标题给溯源语义；
/// 其余（`lt:profile:` 等无页指针）保持纯文本。
fn source_link_html(s: &str) -> String {
    if s.starts_with("lt:t:") {
        return format!(
            "<a href=\"/transcripts/{}\">{}</a>",
            urlencode(s),
            html_escape(s)
        );
    }
    let hints: [(&str, &str); 5] = [
        ("lt:e:", "encode 簇溯源（按 id 回表）"),
        ("lt:promote:", "晋升来源：个人库原件"),
        ("lt:generalize:", "泛化来源：项目库原件"),
        ("lt:edit:", "编辑提案：目标原件"),
        ("lt:deprecate:", "弃用提案：目标原件"),
    ];
    if let Some((prefix, hint)) = hints.iter().find(|(p, _)| s.starts_with(p)) {
        // 后缀即记忆 id（空 id 残形回落纯文本）
        let id = &s[prefix.len()..];
        if !id.is_empty() {
            return format!(
                "<a href=\"/memories/{}\" title=\"{}\">{}</a>",
                urlencode(id),
                html_escape(hint),
                html_escape(s)
            );
        }
    }
    html_escape(s)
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

/// 设计 token 双主题（`prefers-color-scheme` 跟随系统，浅深同精度）：
/// 三层背景（`--bg` 页面 / `--bg-raised` 卡片·顶栏 / `--bg-inset` 输入·
/// 代码）+ 前景三级（`--fg` / `--fg-muted` / `--fg-faint`）+ 边框两级 +
/// accent 靛蓝系与 ok/danger 状态色。深色模式以边框表达层次（阴影关闭）。
const STYLE: &str = r#"<style>
:root { color-scheme: light dark; }
:root {
  --bg: #f6f7f9; --bg-raised: #ffffff; --bg-inset: #eceef2;
  --fg: #1c2126; --fg-muted: #5b6470; --fg-faint: #8a92a0;
  --border: #e2e5ea; --border-strong: #c8cdd6;
  --accent: #4f46e5; --accent-hover: #4338ca; --accent-fg: #ffffff;
  --accent-soft: rgba(79, 70, 229, .10);
  --danger: #b42318; --danger-soft: rgba(180, 35, 24, .08);
  --ok: #147a3d; --ok-soft: rgba(20, 122, 61, .08);
  --radius: 8px; --radius-s: 5px;
  --shadow: 0 1px 2px rgba(16, 20, 26, .05);
  --mono: ui-monospace, "SF Mono", Menlo, Consolas, "Liberation Mono", monospace;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #101318; --bg-raised: #181d24; --bg-inset: #0b0e12;
    --fg: #e5e9ef; --fg-muted: #9aa4b2; --fg-faint: #69727f;
    --border: #272d37; --border-strong: #3b4350;
    --accent: #8b95f8; --accent-hover: #a1aaf9; --accent-fg: #12141c;
    --accent-soft: rgba(139, 149, 248, .16);
    --danger: #f5736a; --danger-soft: rgba(245, 115, 106, .10);
    --ok: #4cc38a; --ok-soft: rgba(76, 195, 138, .10);
    --shadow: none;
  }
}
html { background: var(--bg); }
body { font: 15px/1.65 system-ui, -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif; margin: 0; background: var(--bg); color: var(--fg); }
a { color: var(--accent); }
a:hover { color: var(--accent-hover); }
h1 { font-size: 1.45rem; line-height: 1.3; margin: 0 0 1.1rem; letter-spacing: -.01em; }
h2 { font-size: 1.13rem; margin: 2.2rem 0 .7rem; }
h3 { font-size: 1rem; margin: 1.5rem 0 .5rem; }
/* 顶栏：sticky、raised 背景 + 底边框；品牌居左、管理链接靠右分组 */
.site-header { position: sticky; top: 0; z-index: 20; background: var(--bg-raised); border-block-end: 1px solid var(--border); }
nav.top { display: flex; align-items: center; flex-wrap: wrap; gap: .15rem; max-width: 76rem; margin: 0 auto; padding: .55rem 1rem; font-size: .875rem; }
nav.top a { color: var(--fg-muted); text-decoration: none; padding: .35rem .6rem; border-radius: var(--radius-s); white-space: nowrap; }
nav.top a:hover { color: var(--fg); background: var(--bg-inset); }
nav.top a.brand { color: var(--fg); font-weight: 700; font-size: 1rem; margin-inline-end: .5rem; }
nav.top a.brand::before { content: "◆"; color: var(--accent); font-size: .75em; margin-inline-end: .45rem; vertical-align: 1px; }
nav.top .admin { margin-inline-start: auto; display: inline-flex; gap: .15rem; padding-inline-start: .75rem; border-inline-start: 1px solid var(--border); }
/* 当前页高亮（body.page-X 纯 CSS 匹配，零 JS）。属性选择器统一单引号：
   双引号形态会与测试的导航泄漏 contains 断言撞子串（本注释亦避开该形态） */
body.page-home nav.top a[href='/']:not(.brand),
body.page-memories nav.top a[href='/memories'],
body.page-transcripts nav.top a[href='/transcripts'],
body.page-review nav.top a[href='/review'],
body.page-handoffs nav.top a[href='/handoffs'],
body.page-stats nav.top a[href='/stats'],
body.page-acl nav.top a[href='/acl'],
body.page-users nav.top a[href='/users'],
body.page-tokens nav.top a[href='/users'],
body.page-teams nav.top a[href='/teams'] { color: var(--fg); background: var(--accent-soft); font-weight: 600; }
/* 记忆浏览页：三层视图胶囊切换 + 筛选表单 + 分页条 */
.views { display: flex; flex-wrap: wrap; gap: .35rem; margin: 0 0 1rem; font-size: .875rem; }
.views a { color: var(--fg-muted); text-decoration: none; padding: .28rem .75rem; border-radius: 999px; border: 1px solid var(--border); background: var(--bg-raised); }
.views a:hover { color: var(--fg); background: var(--bg-inset); }
.views a.cur { color: var(--accent-fg); background: var(--accent); border-color: var(--accent); font-weight: 600; }
/* 团队·项目合并页：左栏团队清单（raised 卡片 + 纵列链接）+ 右面板 Tab 条 */
.team-layout { display: grid; grid-template-columns: 15rem minmax(0, 1fr); gap: 1.25rem; align-items: start; }
.team-side { background: var(--bg-raised); border: 1px solid var(--border); border-radius: var(--radius); padding: .45rem; box-shadow: var(--shadow); }
.team-side h2 { margin: .3rem .5rem .5rem; font-size: .8rem; color: var(--fg-muted); text-transform: none; letter-spacing: .05em; }
.team-side a { display: block; padding: .35rem .6rem; border-radius: var(--radius-s); color: var(--fg-muted); text-decoration: none; font-size: .9rem; overflow-wrap: anywhere; }
.team-side a:hover { color: var(--fg); background: var(--bg-inset); }
.team-side a.cur { color: var(--accent); background: var(--accent-soft); font-weight: 600; }
.tabbar { display: flex; gap: .25rem; border-block-end: 1px solid var(--border); margin: 0 0 1.1rem; }
.tabbar a { padding: .45rem 1rem; color: var(--fg-muted); text-decoration: none; border-block-end: 2px solid transparent; font-size: .925rem; }
.tabbar a:hover { color: var(--fg); }
.tabbar a.cur { color: var(--accent); border-block-end-color: var(--accent); font-weight: 600; }
form.browse-filter { display: flex; flex-wrap: wrap; align-items: center; gap: .75rem; margin: 0 0 1.25rem; }
form.browse-filter label { display: inline-flex; align-items: center; gap: .35rem; font-size: .875rem; color: var(--fg-muted); }
form.browse-filter button { padding: .35rem .75rem; }
.pager { display: flex; align-items: center; gap: .9rem; margin: 1.25rem 0 0; font-size: .875rem; }
/* 主区：阅读页适中行宽，数据密集页宽容器（main.wide） */
main { display: block; max-width: 52rem; margin: 0 auto; padding: 2rem 1rem 4rem; }
main.wide { max-width: 76rem; }
/* 表单与控件 */
form { display: flex; gap: .5rem; margin: 1rem 0 1.5rem; }
input, textarea, select { font: inherit; color: var(--fg); background: var(--bg-raised); border: 1px solid var(--border-strong); border-radius: var(--radius-s); padding: .45rem .65rem; }
input:focus-visible, textarea:focus-visible, select:focus-visible { outline: 2px solid var(--accent); outline-offset: -1px; border-color: var(--accent); }
input[name=q], input[name=seed] { flex: 1; padding: .55rem .75rem; }
form.edit { display: grid; gap: .7rem; align-items: start; max-width: 32rem; }
form.edit button { justify-self: start; }
form.edit label { display: grid; gap: .3rem; font-size: .875rem; color: var(--fg-muted); }
form.edit input, form.edit textarea { width: 100%; box-sizing: border-box; padding: .5rem .65rem; }
form.inline { display: inline-flex; margin: 0; }
/* 按钮三级：默认次级 / primary 主操作 / danger 破坏性 */
button { font: inherit; color: var(--fg); background: var(--bg-raised); border: 1px solid var(--border-strong); border-radius: var(--radius-s); padding: .45rem .9rem; cursor: pointer; }
button:hover { background: var(--bg-inset); }
button:focus-visible { outline: 2px solid var(--accent); outline-offset: -1px; }
button.primary { background: var(--accent); border-color: var(--accent); color: var(--accent-fg); font-weight: 600; }
button.primary:hover { background: var(--accent-hover); border-color: var(--accent-hover); }
button.danger { color: var(--danger); border-color: color-mix(in srgb, var(--danger) 45%, transparent); background: transparent; }
button.danger:hover { background: var(--danger-soft); }
/* 状态横幅：左粗边 + 淡底 */
p.error { margin: 1rem 0; padding: .6rem .8rem; border-radius: var(--radius-s); border-inline-start: 3px solid var(--danger); background: var(--danger-soft); }
p.ok-token { margin: 1rem 0; padding: .6rem .8rem; border-radius: var(--radius-s); border-inline-start: 3px solid var(--ok); background: var(--ok-soft); }
p.ok-token code { word-break: break-all; }
/* 检索结果：卡片化 */
.hits { list-style: none; padding: 0; margin: 1rem 0; display: grid; gap: .6rem; }
.hits li { background: var(--bg-raised); border: 1px solid var(--border); border-radius: var(--radius); padding: .8rem 1rem; box-shadow: var(--shadow); transition: border-color .15s ease; }
.hits li:hover { border-color: var(--border-strong); }
.hits a.title { font-weight: 600; text-decoration: none; color: var(--fg); }
.hits a.title:hover { color: var(--accent); }
.meta { color: var(--fg-muted); font-size: .85rem; display: block; }
.snippet { margin: .3rem 0 0; }
/* 表格：去全边框网格，表头底边框 + 行分隔线 + 行 hover；
   首行 th = 列头（底边框加重），非首行 th = 键值列（定宽弱化） */
table.fields { border-collapse: collapse; margin: 1rem 0; width: 100%; }
table.fields th, table.fields td { padding: .45rem .65rem; text-align: left; vertical-align: top; border-block-end: 1px solid var(--border); }
table.fields tr:first-child th { color: var(--fg-muted); font-weight: 600; border-block-end: 2px solid var(--border-strong); }
table.fields tr:not(:first-child) th { width: 8rem; color: var(--fg-muted); font-weight: 500; white-space: nowrap; }
table.fields tr:hover td { background: var(--bg-inset); }
/* 代码 */
code { font-family: var(--mono); font-size: .875em; background: var(--bg-inset); border-radius: 4px; padding: .1em .35em; }
pre.body { white-space: pre-wrap; margin: 1rem 0; background: var(--bg-inset); border: 1px solid var(--border); border-radius: var(--radius); padding: .8rem .9rem; font-family: var(--mono); font-size: .85rem; line-height: 1.55; }
pre.body code { background: none; padding: 0; }
/* SVG 图谱：种子节点 accent 描边 + 悬停高亮（着色本体走 currentColor；
   属性选择器单引号，避开测试对 data-hop 属性计数的 contains 断言） */
svg .nodes g[data-hop='0'] rect { stroke: var(--accent); }
svg .nodes g:hover rect { stroke: var(--accent); }
/* 小屏退化：容器全宽、管理分组换行去分隔线 */
@media (max-width: 50rem) {
  main, main.wide { max-width: none; }
  nav.top { padding: .5rem .75rem; }
  nav.top .admin { margin-inline-start: 0; border-inline-start: 0; padding-inline-start: 0; }
  .team-layout { grid-template-columns: minmax(0, 1fr); }
}
</style>"#;

/// 页面骨架（无管理导航链接的形态：`/login`、403 页等无身份页使用）。
pub(crate) fn page(title: &str, body: &str) -> String {
    page_named(title, "", body, false)
}

/// 容器宽档：数据密集页（表格/队列/统计/图谱/管理页）用宽容器
///（`main.wide`，76rem），阅读页（搜索/详情/登录/错误页）缺省适中
/// 行宽（52rem）。
fn wide_page(name: &str) -> bool {
    matches!(
        name,
        "review"
            | "stats"
            | "acl"
            | "users"
            | "tokens"
            | "project-team"
            | "teams"
            | "graph"
            | "memories"
            | "handoffs"
            | "transcripts"
    )
}

/// 页面骨架（完整形态）：`name` 生成 `body class="page-{name}"`（导航
/// 当前页高亮的纯 CSS 锚点，零 JS）并决定容器宽档（见 [`wide_page`]）；
/// `admin_nav` 时顶部导航附 `/acl` 治理、`/users` 账号管理、
/// `/teams` 团队·项目合并管理（成员/归属/档位一页三源）与
/// `/webhooks` 链接组（取值见 [`nav_admin_links`]——超管或无鉴权信任态）。
pub(crate) fn page_named(title: &str, name: &str, body: &str, admin_nav: bool) -> String {
    let admin = if admin_nav {
        "<span class=\"admin\"><a href=\"/acl\">ACL</a><a href=\"/users\">用户</a>\
         <a href=\"/teams\">团队·项目</a><a href=\"/webhooks\">Webhooks</a></span>"
    } else {
        ""
    };
    let body_class = if name.is_empty() {
        String::new()
    } else {
        format!(" class=\"page-{name}\"")
    };
    let main_open = if wide_page(name) {
        "<main class=\"wide\">"
    } else {
        "<main>"
    };
    format!(
        "<!doctype html>\n<html lang=\"zh\">\n<head>\n<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>{}</title>{STYLE}\n</head>\n<body{body_class}>\n\
<header class=\"site-header\"><nav class=\"top\"><a class=\"brand\" href=\"/\">灵台</a>\
<a href=\"/\">搜索</a><a href=\"/memories\">记忆</a><a href=\"/transcripts\">会话</a><a href=\"/review\">审核队列</a><a href=\"/handoffs\">交接单</a><a href=\"/stats\">统计</a>{admin}</nav></header>\n\
{main_open}\n{}\n</main>\n</body>\n</html>\n",
        html_escape(title),
        body
    )
}

#[derive(Deserialize)]
struct HomeQuery {
    q: Option<String>,
}

async fn home(
    State(st): State<Arc<AppState>>,
    Query(p): Query<HomeQuery>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let q = p.q.unwrap_or_default();
    let results = if q.trim().is_empty() {
        String::new()
    } else {
        // M10-TA2：UI 跨库检索与 REST /api/search 同口径——普通用户走
        // 行级可见版（融合后内存谓词）；超管/无鉴权走原路径（零漂移）
        let guard = match guard_of(&st, auth.clone()).await {
            Ok(g) => g,
            Err(resp) => return resp,
        };
        match search_rows(&st, &q, guard.scope_view().as_ref()).await {
            Ok(rows) if rows.is_empty() => "<p class=\"meta\">无命中。</p>".to_string(),
            Ok(rows) => render_hits(&rows),
            Err(e) => return crate::api::error_response(e),
        }
    };
    let body = format!(
        "<h1>灵台 · 记忆</h1>\n\
<form method=\"get\" action=\"/\">\n\
<input type=\"search\" name=\"q\" value=\"{}\" placeholder=\"全文检索…\">\n\
<button type=\"submit\" class=\"primary\">搜索</button>\n</form>\n{}",
        html_escape(&q),
        results
    );
    Html(page_named(
        "灵台 · 记忆",
        "home",
        &body,
        nav_admin_links(auth.as_deref()),
    ))
    .into_response()
}

/// 检索 + 逐 id 回填完整记忆（同 DirectBackend 回填模式），返回 (记忆, snippet)。
/// M4-B1 起走 `hybrid_search`（与 REST /api/search、MCP mem_search 同一
/// 检索面）：向量召回 + RRF 融合 + 条件 rerank；未配置 embedder 时门面
/// 内部等价纯 BM25（M1 行为），零 JS 与页面形态不变。M10-TA2 起 `view`
/// 在场时走 `hybrid_search_visible`（跨库行级可见谓词，与 REST 同口径）。
async fn search_rows(
    st: &AppState,
    q: &str,
    view: Option<&lingtai_core::backend::ScopeView>,
) -> anyhow::Result<Vec<(Memory, SearchHit)>> {
    let hits = match view {
        Some(v) => {
            st.lt
                .hybrid_search_visible(q, &MemFilter::default(), v, 20)
                .await?
        }
        None => st.lt.hybrid_search(q, &MemFilter::default(), 20).await?,
    };
    let mut rows = Vec::with_capacity(hits.len());
    for h in &hits {
        if let Some(m) = st.lt.get(&h.id).await? {
            rows.push((m, h.clone()));
        }
    }
    Ok(rows)
}

/// M85-b（M93 T4）：TTL 行 meta 后缀「 · 到期 <RFC3339>」——仅有值时
/// 追加；永续行返回空串（meta 行逐字节不变，零漂移铁则）。
fn ttl_suffix(m: &Memory) -> String {
    match m.expires_at.as_deref() {
        Some(v) => format!(" · 到期 {}", html_escape(v)),
        None => String::new(),
    }
}

fn render_hits(rows: &[(Memory, SearchHit)]) -> String {
    let mut out = String::from("<ul class=\"hits\">\n");
    for (m, hit) in rows {
        let title = m.title.clone().unwrap_or_else(|| excerpt(&m.body));
        let date = m.modified_at.split('T').next().unwrap_or("");
        let ttl = ttl_suffix(m);
        out.push_str(&format!(
            "<li>\n<a class=\"title\" href=\"/memories/{id}\">{title}</a>\n\
<span class=\"meta\">{type_} · {status} · {date}{ttl}</span>\n\
<p class=\"snippet\">{snippet}</p>\n</li>\n",
            id = html_escape(&m.id),
            title = html_escape(&title),
            type_ = html_escape(m.type_.as_str()),
            status = html_escape(m.status.as_str()),
            date = html_escape(date),
            ttl = ttl,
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

// ---- M2-7：审核队列 ----

/// 版本链 reason 是否为内容编辑类快照（不携带状态语义）：判定与前缀集
/// 收口在 core（`lingtai_core::reasons`，M4-C2）——UI 编辑（`EDIT_VIA_UI`）、
/// REST PATCH（`EDIT_VIA_PATCH`）与 watch 文件同步 upsert
/// （`watch_upsert(…)`）在彼处登记；状态翻转（`ui: …`/`audit: …`）与
/// rollback 快照（含状态语义）不属编辑类。
use lingtai_core::reasons::is_edit_reason;

/// 版本链（升序）中最近一条非编辑 reason（T7-M1）：矛盾原因只由状态翻转
/// 产生，但 conflict 期间的编辑/文件同步会追加快照把翻转 reason 盖到链尾——
/// 展示时向前跳过编辑类快照取最近的状态类 reason；全为编辑类（或链上无非
/// 编辑 reason）→ None，展示层回退"（未记录）"。
fn latest_non_edit_reason(versions: &[(i64, String, Option<String>, String)]) -> Option<String> {
    versions
        .iter()
        .rev()
        .filter_map(|(_, _, r, _)| r.as_deref())
        .find(|r| !is_edit_reason(r))
        .map(str::to_string)
}

/// `GET /review`：pending 与 conflict 两段列表（conflict 行附矛盾 reason，
/// 取版本链最近一条非编辑 reason——翻转 reason 会被 conflict 期间的编辑
/// 快照盖到链尾，T7-M1）+ **自动批准观测段**（M30-T6，spec §B4：
/// `memories.approved` 最近 [`REVIEW_APPROVED_LIMIT`] 条回放——四管道
/// 自动批准是事后可观测面，行链 `/memories/{id}` 供复核与回滚导航）。
async fn review(State(st): State<Arc<AppState>>, auth: Option<Extension<AuthContext>>) -> Response {
    let guard = match guard_of(&st, auth.clone()).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // M10-TA1：审核队列同为跨库列表——普通用户叠加行级可见谓词（SQL 下推，
    // 与 GET /api/memories 同口径；超管/无鉴权照旧全量）
    let scope_view = guard.scope_view();
    let view = scope_view.as_ref();
    let lt = Arc::clone(&st.lt);
    let res: anyhow::Result<ReviewLists> = async {
        // 读路径走 store 列表（同 REST /api/memories 既有路径，不涉索引同步）
        let pending = review_slice(&lt, MemoryStatus::Pending, view).await?;
        let conflicts_raw = review_slice(&lt, MemoryStatus::Conflict, view).await?;
        let mut conflicts = Vec::with_capacity(conflicts_raw.len());
        for m in conflicts_raw {
            let reason = latest_non_edit_reason(&lt.versions_of(&m.id).await?);
            conflicts.push((m, reason));
        }
        // M30-T6：自动批准观测段（`memories.approved` 最近 N 条，kind 侧
        // store 读取口；事件不带 scope——行链详情页自有权限门，本段是
        // 全局审计视图）
        let approved = lt
            .store
            .list_events_by_kind(lingtai_core::APPROVED_EVENT_KIND, REVIEW_APPROVED_LIMIT)
            .await?;
        Ok((pending, conflicts, approved))
    }
    .await;
    let (pending, conflicts, approved) = match res {
        Ok(x) => x,
        Err(e) => return crate::api::error_response(e),
    };
    let pending_rows: Vec<(Memory, Option<String>)> =
        pending.into_iter().map(|m| (m, None)).collect();
    // M86 A3 人工裁决队列（2026-12-01 起 UI 面）：open 态 ConflictRecord
    // 行（与 REST /api/conflicts 同门同口径——普通用户 owner=本人，超管/
    // 无鉴权全量；含近期已裁决记录供回溯，open 在前）
    let owner_filter = view.map(|v| v.user.as_str());
    let queue = st.lt.store.list_conflicts(owner_filter, &[], 50).await;
    let queue = match queue {
        Ok(q) => q,
        Err(e) => return crate::api::error_response(e),
    };
    let queue_html = if queue.is_empty() {
        "<p class=\"meta\">暂无人工裁决记录。</p>".to_string()
    } else {
        let mut t = String::from(
            "<table class=\"fields\">\n<tr><th>类型</th><th>左侧</th><th>右侧</th>\
             <th>状态</th><th>证据</th><th>裁决（open 态）</th></tr>\n",
        );
        for c in &queue {
            let link = |id: &str| -> String {
                format!(
                    "<a href=\"/memories/{}\">{}</a>",
                    urlencode(id),
                    html_escape(&truncate_chars(id, 12))
                )
            };
            let actions = if c.status == lingtai_core::model::ConflictStatus::Open {
                format!(
                    "<form class=\"inline\" method=\"post\" action=\"/ui/conflicts/{}/resolve\">\
                     <input type=\"hidden\" name=\"action\" value=\"confirm\">\
                     <input type=\"hidden\" name=\"keep\" value=\"left\">\
                     <button type=\"submit\" class=\"danger\">确认·留左</button></form> \
                     <form class=\"inline\" method=\"post\" action=\"/ui/conflicts/{}/resolve\">\
                     <input type=\"hidden\" name=\"action\" value=\"confirm\">\
                     <input type=\"hidden\" name=\"keep\" value=\"right\">\
                     <button type=\"submit\" class=\"danger\">确认·留右</button></form> \
                     <form class=\"inline\" method=\"post\" action=\"/ui/conflicts/{}/resolve\">\
                     <input type=\"hidden\" name=\"action\" value=\"dismiss\">\
                     <button type=\"submit\">误报驳回</button></form>",
                    urlencode(&c.id),
                    urlencode(&c.id),
                    urlencode(&c.id)
                )
            } else {
                c.resolution
                    .as_deref()
                    .map(html_escape)
                    .unwrap_or_else(|| "—".to_string())
            };
            t.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                html_escape(&format!("{:?}", c.kind)),
                link(&c.left_id),
                c.right_id
                    .as_deref()
                    .map(link)
                    .unwrap_or_else(|| "—".to_string()),
                html_escape(c.status.as_str()),
                c.evidence
                    .as_deref()
                    .map(|s| html_escape(&truncate_chars(s, 40)))
                    .unwrap_or_else(|| "—".to_string()),
                actions,
            ));
        }
        t.push_str("</table>");
        t
    };
    let body = format!(
        "<h1>审核队列</h1>\n\
<h2>待审核（pending）</h2>\n{}\n\
<h2>矛盾待裁决（conflict）</h2>\n{}\n\
<h2>自动批准（dream）</h2>\n\
<p class=\"meta\">M30 起四管道（encode/upgrade/profile/audit）产出自动批准生效，无需人工动作——\
本段为最近 {} 条审计回放（memories.approved 事件）；误批条目经详情页版本历史回滚。</p>\n{}\n\
<h2>人工裁决队列（conflicts）</h2>\n\
<p class=\"meta\">M86 A3：confirm = 矛盾成立（保留侧恢复 active、弃侧归档）；dismiss = 误报\
（Conflict 记忆恢复 active）。裁决经 Lingtai 门面单事务。</p>\n{}",
        render_queue(&pending_rows, "暂无待审核记忆。", false),
        render_queue(&conflicts, "暂无矛盾记忆。", true),
        REVIEW_APPROVED_LIMIT,
        render_approved(&approved),
        queue_html,
    );
    Html(page_named(
        "审核队列 · 灵台",
        "review",
        &body,
        nav_admin_links(auth.as_deref()),
    ))
    .into_response()
}

/// 审核队列一段的取数（M10-TA1）：可见视图在场走行级可见列表，否则
/// 原全量路径（超管/无鉴权零漂移）。
async fn review_slice(
    lt: &Arc<Lingtai>,
    status: MemoryStatus,
    view: Option<&lingtai_core::backend::ScopeView>,
) -> anyhow::Result<Vec<Memory>> {
    match view {
        Some(v) => {
            lt.store
                .list_memories_visible(None, Some(&status), None, None, None, v, REVIEW_LIMIT, 0)
                .await
        }
        None => {
            lt.store
                .list_memories(None, Some(&status), None, None, None, REVIEW_LIMIT, 0)
                .await
        }
    }
}

/// 审核队列一段：每行标题链接、type、时间、来源数；`with_reason` 时附矛盾 reason。
fn render_queue(rows: &[(Memory, Option<String>)], empty_msg: &str, with_reason: bool) -> String {
    if rows.is_empty() {
        return format!("<p class=\"meta\">{empty_msg}</p>\n");
    }
    let mut out = String::from("<ul class=\"hits\">\n");
    for (m, reason) in rows {
        let title = m.title.clone().unwrap_or_else(|| excerpt(&m.body));
        let ttl = ttl_suffix(m);
        let reason_line = if with_reason {
            format!(
                "<span class=\"meta\">矛盾原因：{}</span>\n",
                html_escape(reason.as_deref().unwrap_or("（未记录）"))
            )
        } else {
            String::new()
        };
        out.push_str(&format!(
            "<li>\n<a class=\"title\" href=\"/memories/{id}\">{title}</a>\n\
<span class=\"meta\">{type_} · {at} · 来源 {n}{ttl}</span>\n{reason_line}</li>\n",
            id = html_escape(&m.id),
            title = html_escape(&title),
            type_ = html_escape(m.type_.as_str()),
            at = html_escape(&m.modified_at),
            n = m.sources.len(),
            ttl = ttl,
        ));
    }
    out.push_str("</ul>\n");
    out
}

/// 自动批准观测段（M30-T6）：`memories.approved` 事件行表——memory_id
/// （行链 `/memories/{id}`，复核与回滚导航）/ pipeline / reason / 时间；
/// payload 逐键取出，缺键如实空串（防御历史脏行）；全部动态文本经
/// [`html_escape`]（沿页内 `table.fields` 表格渲染风格）。
fn render_approved(rows: &[Event]) -> String {
    if rows.is_empty() {
        return "<p class=\"meta\">暂无自动批准记录。</p>\n".to_string();
    }
    let field =
        |e: &Event, k: &str| html_escape(e.payload.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    let mut out = String::from("<table class=\"fields\">\n");
    for e in rows {
        let id = html_escape(&e.id); // ULID ASCII，转义为形式统一
        out.push_str(&format!(
            "<tr><th><a href=\"/memories/{mem_id}\">{mem_id}</a></th>\
<td>{pipeline} · {reason} · {at} · <span class=\"meta\">事件 {id}</span></td></tr>\n",
            mem_id = field(e, "memory_id"),
            pipeline = field(e, "pipeline"),
            reason = field(e, "reason"),
            at = html_escape(&e.at),
        ));
    }
    out.push_str("</table>\n");
    out
}

// ---- M7-T2：统计页 /stats（只读，零 JS；数据组装同 GET /api/stats） ----

/// `GET /stats`：计数分布 + dream 五级最新报告（events 回放）+ 最近事件
/// 尾部。所有动态文本（分布键、报告 JSON、kind/actor/at）经
/// [`html_escape`]。
async fn stats(State(st): State<Arc<AppState>>, auth: Option<Extension<AuthContext>>) -> Response {
    let view = match crate::api::stats_view(&st.lt).await {
        Ok(v) => v,
        Err(e) => return crate::api::error_response(e),
    };
    Html(page_named(
        "统计 · 灵台",
        "stats",
        &render_stats(&view),
        nav_admin_links(auth.as_deref()),
    ))
    .into_response()
}

/// 计数分布一段：`(k, n)` 行表（k 作 th、n 作 td）。
fn render_dist(out: &mut String, heading: &str, pairs: &[(String, u64)]) {
    out.push_str(&format!("<h2>{heading}</h2>\n"));
    if pairs.is_empty() {
        out.push_str("<p class=\"meta\">暂无。</p>\n");
        return;
    }
    out.push_str("<table class=\"fields\">\n");
    for (k, n) in pairs {
        out.push_str(&format!(
            "<tr><th>{}</th><td>{n}</td></tr>\n",
            html_escape(k)
        ));
    }
    out.push_str("</table>\n");
}

fn render_stats(v: &crate::api::StatsView) -> String {
    let c = &v.counts;
    let mut out = String::from("<h1>统计</h1>\n");
    out.push_str("<h2>总览</h2>\n<table class=\"fields\">\n");
    out.push_str(&format!(
        "<tr><th>记忆</th><td>{}</td></tr>\n\
         <tr><th>transcripts</th><td>{}</td></tr>\n\
         <tr><th>向量行</th><td>{}</td></tr>\n</table>\n",
        c.memories_total, c.transcripts, c.vectors,
    ));
    render_dist(&mut out, "记忆 · 按类型", &c.memories_by_type);
    render_dist(&mut out, "记忆 · 按状态", &c.memories_by_status);

    out.push_str("<h2>dream · 最近报告</h2>\n");
    for (level, payload) in &v.dream {
        out.push_str(&format!("<h3>{}</h3>\n", html_escape(level)));
        match payload {
            Some(p) => {
                let pretty = serde_json::to_string_pretty(p).unwrap_or_else(|_| p.to_string());
                out.push_str(&format!(
                    "<pre class=\"body\">{}</pre>\n",
                    html_escape(&pretty)
                ));
            }
            None => out.push_str("<p class=\"meta\">（无记录）</p>\n"),
        }
    }

    out.push_str("<h2>最近事件</h2>\n");
    if v.tail.is_empty() {
        out.push_str("<p class=\"meta\">（无事件）</p>\n");
    } else {
        out.push_str("<table class=\"fields\">\n<tr><th>kind</th><th>actor</th><th>at</th></tr>\n");
        for (_id, kind, actor, at) in &v.tail {
            out.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                html_escape(kind),
                html_escape(actor),
                html_escape(at),
            ));
        }
        out.push_str("</table>\n");
    }
    out
}

// ---- M23（spec §12.19，R-M23-4）：/graph SVG 邻域页（零 JS） ----

/// 辐射布局常量（v1 最小辐射布局，不做力导向）：种子居中原点，hop=1
/// 内环半径 [`GRAPH_RING_R1`]、hop=2 外环 [`GRAPH_RING_R2`]；viewBox 留
/// 外环 + 节点框半宽的边距。
const GRAPH_RING_R1: f64 = 130.0;
const GRAPH_RING_R2: f64 = 250.0;
/// 角度起点固定正上方（-π/2，顺时针均分）——确定性锚点。
const GRAPH_ANGLE_START: f64 = -std::f64::consts::FRAC_PI_2;
/// 节点框（圆角矩形）尺寸与标题截断上限（按字符，防越界截断 panic）。
const GRAPH_NODE_W: f64 = 132.0;
const GRAPH_NODE_H: f64 = 40.0;
const GRAPH_TITLE_MAX: usize = 12;

/// 种子 → 各节点跳数（0/1/2）：可见子图边集上的 BFS（深度 ≤ 2——邻域
/// 域钳制同源）。返回表缺席的 id（理论不可达——后端装配即邻域）由
/// 调用方按外环兜底。纯函数，单测锁定。
fn graph_hops(seed: &str, edges: &[GraphEdge]) -> HashMap<String, u32> {
    let mut adj: HashMap<String, Vec<String>> = HashMap::new();
    for e in edges {
        adj.entry(e.src_id.clone())
            .or_default()
            .push(e.dst_id.clone());
        adj.entry(e.dst_id.clone())
            .or_default()
            .push(e.src_id.clone());
    }
    let mut hops: HashMap<String, u32> = HashMap::new();
    hops.insert(seed.to_string(), 0);
    let mut frontier: Vec<String> = vec![seed.to_string()];
    for depth in 1..=2u32 {
        let mut next = Vec::new();
        for id in &frontier {
            for nb in adj.get(id).into_iter().flatten() {
                if !hops.contains_key(nb) {
                    hops.insert(nb.clone(), depth);
                    next.push(nb.clone());
                }
            }
        }
        frontier = next;
    }
    hops
}

/// 辐射布局纯函数（R-M23-4）：种子（hop 0）居中原点；hop=1 内环 /
/// hop≥2 外环，同环角度均分、起点固定 [`GRAPH_ANGLE_START`]；环内按 id
/// 升序布位——**同输入同输出，且与输入顺序无关**（确定性，单测锁定）。
/// 返回 `(id, x, y)`（SVG 坐标系，y 向下）。
fn graph_layout(nodes: &[String], hop_of: impl Fn(&str) -> u32) -> Vec<(String, f64, f64)> {
    let mut out = Vec::with_capacity(nodes.len());
    for hop in [0u32, 1, 2] {
        // hop≥2 同入外环（域钳 1..=2，防御性收口）
        let mut ring: Vec<&String> = nodes
            .iter()
            .filter(|n| match hop {
                2 => hop_of(n) >= 2,
                h => hop_of(n) == h,
            })
            .collect();
        ring.sort();
        let n = ring.len();
        for (i, id) in ring.into_iter().enumerate() {
            let (x, y) = if hop == 0 {
                (0.0, 0.0)
            } else {
                let r = if hop == 1 {
                    GRAPH_RING_R1
                } else {
                    GRAPH_RING_R2
                };
                let angle = GRAPH_ANGLE_START + i as f64 * (std::f64::consts::TAU / n as f64);
                (r * angle.cos(), r * angle.sin())
            };
            out.push((id.clone(), x, y));
        }
    }
    out
}

/// 边深浅/线宽映射（weight ∈ (0,1]——写入校验口径；域外钳 [0,1] 为
/// 防御面）：weight 越大线越粗（1→4）越深（0.25→0.9）。纯函数，单测锁定。
fn edge_style(weight: f64) -> (f64, f64) {
    let w = if weight.is_finite() {
        weight.clamp(0.0, 1.0)
    } else {
        0.0
    };
    (1.0 + 3.0 * w, 0.25 + 0.65 * w)
}

/// hop 层级着色（描边宽/不透明度：越近越实；seed 最重）。
fn node_style(hop: u32) -> (f64, f64) {
    match hop {
        0 => (2.0, 1.0),
        1 => (1.5, 0.8),
        _ => (1.2, 0.55),
    }
}

/// SVG 转义：与 HTML 共用 [`html_escape`] 的五字符集（`& < > " '`——
/// `'` 走数字引用 `&#39;`，XML 合法）。SVG 文本节点与属性值两上下文的
/// 注入面由此闭死（inline SVG 在 HTML 里同时受两套解析规则约束）。
fn svg_escape(s: &str) -> String {
    html_escape(s)
}

/// query 值百分号编码（节点 href 用）：unreserved（ALNUM / `-_.~`）外
/// 全部 `%XX`——id/scope 任意字节不破坏 URL 结构。
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// 标题截断（按字符，防 UTF-8 边界 panic）：超限取前 `max` 字符 + `…`。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max).collect();
        format!("{cut}…")
    }
}

#[derive(Deserialize)]
struct GraphPageQuery {
    seed: Option<String>,
    hops: Option<u32>,
    scope: Option<String>,
}

/// `GET /graph?seed=…&hops=1|2&scope=`：SVG 邻域页（M23，R-M23-4——零
/// JS 服务端渲染）。与 /api/graph 同一套参数与门（hops 预检 400 HTML
/// 页 / scope guard / 种子悬空 404 页 / 行级 fail-closed 第二道）；另加
/// **种子本体 reader 门**（详情页同款）：本页渲染种子标题等元数据，
/// 对不可见 scope 的种子按越权 403（不可见即不存在口径下标题不外泄）。
/// 缺 seed 给引导页（200，零 JS GET 表单）。
async fn graph_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<GraphPageQuery>,
) -> Response {
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let Some(seed) = p.seed.filter(|s| !s.is_empty()) else {
        return graph_prompt_page(acl_link);
    };
    let hops = match crate::api::resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => return graph_bad_request_page(&msg, acl_link),
    };
    // 种子存在性（R-M23-9）+ 种子本体 reader 门（本页渲染种子内容）
    let m = match st.lt.get(&seed).await {
        Ok(Some(m)) => m,
        Ok(None) => return not_found_response(acl_link),
        Err(e) => return crate::api::error_response(e),
    };
    if let Some(d) = guard.denied(&m.scope, Role::Reader) {
        return ui_forbidden(&d);
    }
    // scope 归一 + Reader 门（index_view / /api/graph 同款）
    let scope_param = p.scope.clone();
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return ui_forbidden(&d);
    }
    match st
        .lt
        .graph_neighborhood(std::slice::from_ref(&m.id), hops, Some(&scope))
        .await
    {
        Ok(mut sub) => {
            if let Some(view) = guard.scope_view() {
                crate::api::apply_graph_row_visibility(&mut sub, &view);
            }
            graph_neighborhood_page(&m, &sub, hops, &scope, scope_param.as_deref(), acl_link)
        }
        Err(e) => crate::api::error_response(e),
    }
}

/// 邻域页正文组装（种子元数据行 + 跳数切换链接 + SVG）。
fn graph_neighborhood_page(
    m: &Memory,
    sub: &SubGraph,
    hops: u32,
    scope: &str,
    scope_param: Option<&str>,
    acl_link: bool,
) -> Response {
    let seed_node = GraphNode {
        id: m.id.clone(),
        title: m.title.clone(),
        scope: m.scope.clone(),
        type_: m.type_.as_str().to_string(),
        status: m.status.as_str().to_string(),
    };
    let svg = graph_svg(&seed_node, sub, hops, scope_param);
    let title = m.title.clone().unwrap_or_else(|| excerpt(&m.body));
    let empty_note = if sub.edges.is_empty() {
        "<p class=\"meta\">该记忆在此 scope 下暂无关联边。</p>\n"
    } else {
        ""
    };
    // 跳数切换（零 JS 链接）
    let other = if hops == 1 { 2 } else { 1 };
    let link = |h: u32| {
        let mut url = format!("/graph?seed={}&hops={h}", urlencode(&m.id));
        if let Some(s) = scope_param {
            url.push_str(&format!("&scope={}", urlencode(s)));
        }
        url
    };
    let body = format!(
        "<h1>图谱邻域</h1>\n\
         <p class=\"meta\">种子：<a href=\"/memories/{id}\">{title}</a> · \
         范围 <code>{scope}</code> · <a href=\"{l1}\">{hops} 跳</a> / \
         <a href=\"{l2}\">{other} 跳</a></p>\n{empty_note}{svg}",
        id = html_escape(&m.id),
        title = html_escape(&title),
        scope = html_escape(scope),
        l1 = html_escape(&link(hops)),
        l2 = html_escape(&link(other)),
    );
    (
        StatusCode::OK,
        Html(page_named("图谱邻域 · 灵台", "graph", &body, acl_link)),
    )
        .into_response()
}

/// 缺 seed 引导页（200）：说明 + 零 JS GET 表单（action=/graph）。
fn graph_prompt_page(acl_link: bool) -> Response {
    let body = "<h1>图谱邻域</h1>\n\
        <p class=\"meta\">指定种子记忆 id 查看邻域图：种子居中，1 跳邻居内环、\
        2 跳外环；边深浅映射权重；点击节点即以该节点为新种子展开。</p>\n\
        <form method=\"get\" action=\"/graph\">\n\
        <input type=\"search\" name=\"seed\" placeholder=\"记忆 id（如 01J…）\">\n\
        <button type=\"submit\">查看邻域</button>\n</form>\n\
        <h2>实体图谱</h2>\n\
        <p class=\"meta\">M89：实体清单与实体邻域（subject → predicate → object \
        有向三元组）另有独立面——<a href=\"/graph/entities\">实体清单 →</a></p>\n";
    (
        StatusCode::OK,
        Html(page_named("图谱邻域 · 灵台", "graph", body, acl_link)),
    )
        .into_response()
}

/// /graph 参数错误页（400 HTML，文案经 [`html_escape`]）。
fn graph_bad_request_page(msg: &str, acl_link: bool) -> Response {
    let body = format!(
        "<h1>400 · 参数错误</h1>\n<p class=\"error\">{}</p>\n\
         <p><a href=\"/\">← 返回搜索</a></p>\n",
        html_escape(msg)
    );
    (
        StatusCode::BAD_REQUEST,
        Html(page_named("参数错误 · 灵台", "graph", &body, acl_link)),
    )
        .into_response()
}

/// 邻域 SVG（服务端渲染，零 JS）：环参考线（虚线）→ 边（先画，节点框
/// 盖线端；`<title>` 悬停给 reason）→ 节点（圆角矩形 + 截断标题 +
/// href 新种子链接；`data-hop` 层级标记兼作确定性测试锚）。所有用户
/// 文本（标题/scope/reason/状态）经 [`svg_escape`]。着色走
/// `currentColor` + 不透明度——随页面明暗主题自适应。
fn graph_svg(seed: &GraphNode, sub: &SubGraph, hops: u32, scope_param: Option<&str>) -> String {
    let hop_map = graph_hops(&seed.id, &sub.edges);
    let ring_ids: Vec<String> = sub
        .nodes
        .iter()
        .filter(|n| n.id != seed.id)
        .map(|n| n.id.clone())
        .collect();
    let hop_of = |id: &str| hop_map.get(id).copied().unwrap_or(2);
    let placed = graph_layout(&ring_ids, hop_of);
    let node_of: HashMap<&str, &GraphNode> = sub.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let pos_of: HashMap<&str, (f64, f64)> = placed
        .iter()
        .map(|(id, x, y)| (id.as_str(), (*x, *y)))
        .collect();
    let center = |id: &str| pos_of.get(id).copied().unwrap_or((0.0, 0.0));

    let mut out = String::from(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"-340 -300 680 600\" \
         role=\"img\" aria-label=\"记忆邻域图\" style=\"max-width:100%;height:auto\">\n",
    );
    for r in [GRAPH_RING_R1, GRAPH_RING_R2] {
        out.push_str(&format!(
            "<circle cx=\"0\" cy=\"0\" r=\"{r:.0}\" fill=\"none\" stroke=\"currentColor\" \
             stroke-opacity=\"0.12\" stroke-dasharray=\"4 6\"/>\n"
        ));
    }
    out.push_str("<g class=\"edges\">\n");
    for e in &sub.edges {
        let (x1, y1) = center(&e.src_id);
        let (x2, y2) = center(&e.dst_id);
        let (w, o) = edge_style(e.weight);
        out.push_str(&format!(
            "<line x1=\"{x1:.1}\" y1=\"{y1:.1}\" x2=\"{x2:.1}\" y2=\"{y2:.1}\" \
             stroke=\"currentColor\" stroke-width=\"{w:.2}\" stroke-opacity=\"{o:.2}\">\
             <title>{}</title></line>\n",
            svg_escape(&e.reason)
        ));
    }
    out.push_str("</g>\n<g class=\"nodes\">\n");
    out.push_str(&svg_node(seed, 0.0, 0.0, 0, hops, scope_param));
    for (id, x, y) in &placed {
        if let Some(n) = node_of.get(id.as_str()) {
            out.push_str(&svg_node(n, *x, *y, hop_of(id), hops, scope_param));
        }
    }
    out.push_str("</g>\n</svg>\n");
    out
}

/// 单节点 SVG 组：`<a href>` 包裹（点击 = 该节点为新种子），`data-hop`
/// 层级标记，`<title>` 悬停给完整未截断元数据。
fn svg_node(
    n: &GraphNode,
    x: f64,
    y: f64,
    hop: u32,
    hops: u32,
    scope_param: Option<&str>,
) -> String {
    let full_title = n.title.as_deref().unwrap_or(&n.id);
    let label = truncate_chars(full_title, GRAPH_TITLE_MAX);
    let (sw, so) = node_style(hop);
    let mut href = format!("/graph?seed={}&hops={hops}", urlencode(&n.id));
    if let Some(s) = scope_param {
        href.push_str(&format!("&scope={}", urlencode(s)));
    }
    let tip = format!("{} · {} · {} · {}", full_title, n.scope, n.type_, n.status);
    format!(
        "<a href=\"{href}\"><g class=\"node\" data-hop=\"{hop}\" \
         transform=\"translate({x:.1},{y:.1})\">\n\
         <title>{tip}</title>\n\
         <rect x=\"{rx:.0}\" y=\"{ry:.0}\" width=\"{rw:.0}\" height=\"{rh:.0}\" rx=\"8\" \
         fill=\"none\" stroke=\"currentColor\" stroke-width=\"{sw:.1}\" \
         stroke-opacity=\"{so:.2}\"/>\n\
         <text text-anchor=\"middle\" dominant-baseline=\"middle\" font-size=\"13\" \
         fill=\"currentColor\">{label}</text>\n</g></a>\n",
        href = svg_escape(&href),
        tip = svg_escape(&tip),
        label = svg_escape(&label),
        rx = -GRAPH_NODE_W / 2.0,
        ry = -GRAPH_NODE_H / 2.0,
        rw = GRAPH_NODE_W,
        rh = GRAPH_NODE_H,
    )
}

// ---- 详情页（M1 只读字段 + M2 编辑 / 状态操作 / 版本历史） ----

async fn detail(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let guard = Some(guard);
    detail_response(&st, &id, None, acl_link, guard.as_ref()).await
}

/// 详情页渲染（GET 与 POST 错误路径共用）。`error` 非空时页首给错误横幅、
/// 状态码 400；记忆不存在 → 既有 404 页。`acl_link` 为顶部导航标志
/// （[`nav_admin_links`]）。`guard`（M9-T3）：条目在场时按其 scope 判
/// reader——越权给 [`ui_forbidden`]；POST 路径各自先判写权限，此处为
/// 共享渲染的兜底复检（快照已取，零额外 IO）；`None` 跳过（无鉴权态）。
async fn detail_response(
    st: &Arc<AppState>,
    id: &str,
    error: Option<&str>,
    acl_link: bool,
    guard: Option<&ScopeGuard>,
) -> Response {
    let lt = Arc::clone(&st.lt);
    let id = id.to_string();
    let res: anyhow::Result<Option<(Memory, Vec<VersionRow>)>> = async {
        let Some(m) = lt.get(&id).await? else {
            return Ok(None);
        };
        Ok(Some((m, lt.versions_of(&id).await?)))
    }
    .await;
    let (m, versions) = match res {
        Ok(Some(x)) => x,
        Ok(None) => return not_found_response(acl_link),
        Err(e) => return crate::api::error_response(e),
    };
    if let Some(g) = guard {
        if let Some(d) = g.denied(&m.scope, Role::Reader) {
            return ui_forbidden(&d);
        }
    }

    let title = m.title.clone().unwrap_or_else(|| excerpt(&m.body));
    let banner = match error {
        Some(msg) => format!("<p class=\"error\">操作失败：{}</p>\n", html_escape(msg)),
        None => String::new(),
    };
    let row = |k: &str, v: String| format!("<tr><th>{k}</th><td>{v}</td></tr>\n");
    let mut table = String::from("<table class=\"fields\">\n");
    table.push_str(&row("id", html_escape(&m.id)));
    table.push_str(&row("type", html_escape(m.type_.as_str())));
    table.push_str(&row("scope", html_escape(&m.scope)));
    table.push_str(&row("title", html_escape(&title)));
    table.push_str(&row("confidence", format!("{}", m.confidence)));
    table.push_str(&row("status", html_escape(m.status.as_str())));
    table.push_str(&row("tags", html_escape(&m.tags.join(", "))));
    // sources 链接化（2026-11-30）：全指针族下钻——`lt:t:` → transcript
    // 查看页；`lt:e:`/`lt:promote:`/`lt:generalize:`/`lt:edit:`/
    // `lt:deprecate:` 五记忆指针族 → 原件详情页直达（语义与 MCP
    // mem_source 的 memory_pointer_id 同前缀集同口径：archived 放行、
    // 不递归）；其余（lt:profile: 等无页指针）保持纯文本
    let sources_cell = m
        .sources
        .iter()
        .map(|s| source_link_html(s))
        .collect::<Vec<_>>()
        .join(", ");
    table.push_str(&row("sources", sources_cell));
    table.push_str(&row("created_at", html_escape(&m.created_at)));
    table.push_str(&row("modified_at", html_escape(&m.modified_at)));
    // M85-b（M93 T4）：TTL 指示——NULL = 永续 → `—`（em dash，沿令牌页
    // 先例）；TTL 行如实渲染 RFC3339 串（转义纵深防御）
    let expires = match m.expires_at.as_deref() {
        Some(s) => html_escape(s),
        None => "—".to_string(),
    };
    table.push_str(&row("expires_at", expires));
    table.push_str("</table>\n");

    let conflict_reason = latest_non_edit_reason(&versions);
    let body = format!(
        "{banner}<h1>{}</h1>\n{table}<h2>正文</h2>\n<pre class=\"body\">{}</pre>\n{}{}{}\
<p><a href=\"/\">← 返回搜索</a></p>\n",
        html_escape(&title),
        html_escape(&m.body),
        edit_form(&m),
        status_section(&m, conflict_reason.as_deref()),
        versions_table(&m.id, &versions),
    );
    let code = if error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    (
        code,
        Html(page_named(
            &format!("{title} · 灵台"),
            "detail",
            &body,
            acl_link,
        )),
    )
        .into_response()
}

/// 既有 404 详情页（M1 行为，POST 不存在 id 同样落到这里）。
fn not_found_response(acl_link: bool) -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(page_named(
            "未找到 · 灵台",
            "detail",
            "<h1>未找到该记忆</h1>\n<p><a href=\"/\">← 返回搜索</a></p>",
            acl_link,
        )),
    )
        .into_response()
}

/// 编辑表单：title/body/tags（逗号分隔）/confidence（数字输入）。
/// 未列出的字段（type/scope/status/sources）由处理器保留旧值。
fn edit_form(m: &Memory) -> String {
    format!(
        "<h2>编辑</h2>\n\
<form class=\"edit\" method=\"post\" action=\"/ui/memories/{id}/edit\">\n\
<input type=\"hidden\" name=\"actor\" value=\"{UI_ACTOR}\">\n\
<label>标题<input type=\"text\" name=\"title\" value=\"{title}\"></label>\n\
<label>正文<textarea name=\"body\" rows=\"6\">{body}</textarea></label>\n\
<label>标签（逗号分隔）<input type=\"text\" name=\"tags\" value=\"{tags}\"></label>\n\
<label>置信度（0–1）<input type=\"number\" name=\"confidence\" min=\"0\" max=\"1\" step=\"0.01\" value=\"{conf}\"></label>\n\
<button type=\"submit\" class=\"primary\">保存编辑</button>\n</form>\n",
        id = html_escape(&m.id),
        title = html_escape(m.title.as_deref().unwrap_or("")),
        body = html_escape(&m.body),
        tags = html_escape(&m.tags.join(", ")),
        conf = m.confidence,
    )
}

/// 状态操作（按当前状态条件渲染；archived 不给翻转入口——错误记忆永不删除，
/// 复活走版本回滚，后端守卫另有兜底）。`conflict_reason` 为版本链最近一条
/// 非编辑 reason（矛盾原因展示，T7-M1）。
fn status_section(m: &Memory, conflict_reason: Option<&str>) -> String {
    let action = |status: &str, label: &str| {
        format!(
            "<form class=\"inline\" method=\"post\" action=\"/ui/memories/{id}/status\">\n\
<input type=\"hidden\" name=\"actor\" value=\"{UI_ACTOR}\">\n\
<input type=\"hidden\" name=\"status\" value=\"{status}\">\n\
<button type=\"submit\">{label}</button>\n</form>\n",
            id = html_escape(&m.id),
            status = html_escape(status),
            label = html_escape(label),
        )
    };
    let mut out = format!(
        "<h2>状态</h2>\n<p class=\"meta\">当前状态：{}</p>\n",
        html_escape(m.status.as_str())
    );
    match m.status {
        MemoryStatus::Pending => {
            out.push_str(&action("active", "批准（active）"));
            out.push_str(&action("archived", "驳回（archived）"));
        }
        MemoryStatus::Conflict => {
            out.push_str(&format!(
                "<p class=\"meta\">矛盾原因：{}</p>\n",
                html_escape(conflict_reason.unwrap_or("（未记录）"))
            ));
            out.push_str(&action("active", "裁决通过（active）"));
        }
        MemoryStatus::Active => {
            out.push_str(&action("conflict", "标记矛盾（conflict）"));
            out.push_str(&action("archived", "归档（archived）"));
        }
        MemoryStatus::Archived => out.push_str(
            "<p class=\"meta\">已归档记忆不再提供状态操作；如需恢复请从下方版本历史回滚。</p>\n",
        ),
    }
    out
}

/// 版本历史表：version_no/actor/reason/at，每行带回滚表单。
fn versions_table(id: &str, versions: &[(i64, String, Option<String>, String)]) -> String {
    let mut out = String::from("<h2>版本历史</h2>\n");
    if versions.is_empty() {
        out.push_str("<p class=\"meta\">尚无版本历史。</p>\n");
        return out;
    }
    out.push_str(
        "<table class=\"fields\">\n\
<tr><th>version</th><th>actor</th><th>reason</th><th>at</th><th>操作</th></tr>\n",
    );
    for (no, actor, reason, at) in versions {
        out.push_str(&format!(
            "<tr><td>{no}</td><td>{actor}</td><td>{reason}</td><td>{at}</td>\n\
<td><form class=\"inline\" method=\"post\" action=\"/ui/memories/{id}/rollback\">\n\
<input type=\"hidden\" name=\"actor\" value=\"{UI_ACTOR}\">\n\
<input type=\"hidden\" name=\"version_no\" value=\"{no}\">\n\
<button type=\"submit\" class=\"danger\">回滚到此版</button>\n</form></td></tr>\n",
            actor = html_escape(actor),
            reason = html_escape(reason.as_deref().unwrap_or("")),
            at = html_escape(at),
            id = html_escape(id),
        ));
    }
    out.push_str("</table>\n");
    out
}

// ---- 三个 POST 处理器：表单 → 门面 → 303 回详情（PRG） ----

/// POST 统一结果：成功（303）/ 记忆不存在（404 详情页）/ 业务拒绝（400 +
/// 横幅）/ 越权（403 HTML 页，M9-T3）。
enum PostOutcome {
    Done,
    Missing,
    Bad(String),
    /// scope ACL 越权（M9-T3）：越权事实回显 403 页。
    Denied(Denial),
}

/// UI 写路径的错误文案：store 层 archived 守卫（T-C4）的拒绝给既有中文
/// 提示，其余错误原样展示。
fn illegal_transition_msg_or(e: &anyhow::Error) -> String {
    if matches!(
        e.downcast_ref::<lingtai_core::model::CoreError>(),
        Some(lingtai_core::model::CoreError::IllegalTransition(_))
    ) {
        "已归档记忆不能翻转状态；如需恢复请从版本历史回滚".to_string()
    } else {
        e.to_string()
    }
}

/// UI 表单 actor：空串视为缺省 `human:ui`。M9-T3（R-M9-5）：仅**无鉴权
/// 模式**消费（显示名）；有身份模式 actor 以 token 解析为准
///（[`ScopeGuard::actor`] → `human:<user>`），表单字段被忽略——防伪造。
fn ui_actor(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        UI_ACTOR.to_string()
    } else {
        trimmed.to_string()
    }
}

async fn post_response(
    st: &Arc<AppState>,
    id: &str,
    res: anyhow::Result<PostOutcome>,
    acl_link: bool,
    guard: Option<&ScopeGuard>,
) -> Response {
    match res {
        Ok(PostOutcome::Done) => Redirect::to(&format!("/memories/{id}")).into_response(),
        Ok(PostOutcome::Missing) => not_found_response(acl_link),
        Ok(PostOutcome::Bad(msg)) => detail_response(st, id, Some(&msg), acl_link, guard).await,
        Ok(PostOutcome::Denied(d)) => ui_forbidden(&d),
        Err(e) => crate::api::error_response(e),
    }
}

#[derive(Deserialize)]
struct EditForm {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    confidence: String,
    #[serde(default)]
    actor: String,
}

/// POST /ui/memories/{id}/edit：编辑 title/body/tags/confidence，
/// 其余字段（type/scope/status/sources/expires_at）保留旧值；版本链 +1。
/// M9-T3：写 = writer，按条目 scope 精确判（403 HTML 页）。
/// 终审 I-1（M85）：表单无 TTL 字段——expires_at 恒保旧（与 REST
/// PATCH/upsert 的「不传 = 保旧」语义对齐），防 UI 改错别字静默清空
/// TTL 变永续。
async fn ui_edit(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<EditForm>,
) -> Response {
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| ui_actor(&f.actor));
    let lt = Arc::clone(&st.lt);
    let job_id = id.clone();
    let res: anyhow::Result<PostOutcome> = async {
        let Some(old) = lt.get(&job_id).await? else {
            return Ok(PostOutcome::Missing);
        };
        if let Some(d) = guard.denied(&old.scope, Role::Writer) {
            return Ok(PostOutcome::Denied(d));
        }
        // confidence 留空 = 保留旧值（表单常态预填；crafted POST 可省）
        let confidence = if f.confidence.trim().is_empty() {
            old.confidence
        } else {
            match f.confidence.trim().parse::<f64>() {
                Ok(c) => c,
                Err(_) => {
                    return Ok(PostOutcome::Bad(format!(
                        "confidence 必须是 0 到 1 之间的数字，收到 {:?}",
                        f.confidence
                    )));
                }
            }
        };
        let title = f.title.trim();
        let next = NewMemory {
            type_: old.type_.clone(),
            scope: old.scope.clone(),
            title: if title.is_empty() {
                None
            } else {
                Some(title.to_string())
            },
            body: f.body,
            confidence,
            status: old.status.clone(),
            tags: f
                .tags
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .collect(),
            sources: old.sources.clone(),
            // 终审 I-1：UI 表单无 TTL 字段——恒保旧值（防静默清空变永续）
            expires_at: old.expires_at.clone(),
        };
        match lt
            .update(&job_id, &next, &actor, lingtai_core::reasons::EDIT_VIA_UI)
            .await
        {
            Ok(_) => Ok(PostOutcome::Done),
            Err(e) => Ok(PostOutcome::Bad(illegal_transition_msg_or(&e))),
        }
    }
    .await;
    // 写成功后内联重嵌（终审 Important-1 补齐：与 REST PATCH 同款，嵌入文本
    // = title+\n\n+body，编辑改写后向量行不再停留在旧文本）；失败仅 warn——
    // 绝不阻断 303 重定向（embedder 未配置时空转）
    if matches!(&res, Ok(PostOutcome::Done)) {
        if let Err(e) = st.lt.embed_memory(&id).await {
            tracing::warn!(memory_id = %id, error = %e,
                "re-embed after UI edit failed; vector stale until next backfill");
        }
    }
    post_response(&st, &id, res, acl_link, Some(&guard)).await
}

#[derive(Deserialize)]
struct StatusForm {
    #[serde(default)]
    status: String,
    #[serde(default)]
    actor: String,
}

/// POST /ui/memories/{id}/status（hidden `status`）：状态翻转。
/// UI 不给 archived 翻转入口；archived 守卫由 store 层单事务条件更新原子
/// 判定（T-C4，与 REST 端点同源：get→act 竞态不复活归档行），拒绝映射为
/// 既有中文提示（复活走 rollback）。M9-T3：裁决 = admin，按条目 scope
/// 精确判（/review 裁决按钮的落点）。
async fn ui_set_status(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<StatusForm>,
) -> Response {
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| ui_actor(&f.actor));
    let lt = Arc::clone(&st.lt);
    let job_id = id.clone();
    let res: anyhow::Result<PostOutcome> = async {
        let Some(old) = lt.get(&job_id).await? else {
            return Ok(PostOutcome::Missing);
        };
        if let Some(d) = guard.denied(&old.scope, Role::Admin) {
            return Ok(PostOutcome::Denied(d));
        }
        let target = match MemoryStatus::from_str(&f.status) {
            Ok(t) => t,
            Err(e) => return Ok(PostOutcome::Bad(e.to_string())),
        };
        let reason = match (&old.status, &target) {
            (MemoryStatus::Pending, MemoryStatus::Active) => "ui: 批准",
            (MemoryStatus::Pending, MemoryStatus::Archived) => "ui: 驳回",
            (MemoryStatus::Conflict, MemoryStatus::Active) => "ui: 裁决通过",
            (MemoryStatus::Active, MemoryStatus::Conflict) => "ui: 标记矛盾",
            (MemoryStatus::Active, MemoryStatus::Archived) => "ui: 归档",
            _ => "ui: 状态变更",
        };
        match lt.set_status(&job_id, target, &actor, reason).await {
            Ok(_) => Ok(PostOutcome::Done),
            Err(e) => Ok(PostOutcome::Bad(illegal_transition_msg_or(&e))),
        }
    }
    .await;
    post_response(&st, &id, res, acl_link, Some(&guard)).await
}

#[derive(Deserialize)]
struct RollbackForm {
    #[serde(default)]
    version_no: String,
    #[serde(default)]
    actor: String,
}

/// POST /ui/memories/{id}/rollback（hidden `version_no`）：快照整体覆盖，
/// 当前行先再快照（版本链 +1）；archived 复活的正门。M9-T3：裁决级 =
/// admin，按条目 scope 精确判。
async fn ui_rollback(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<RollbackForm>,
) -> Response {
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| ui_actor(&f.actor));
    let lt = Arc::clone(&st.lt);
    let job_id = id.clone();
    let res: anyhow::Result<PostOutcome> = async {
        let Some(old) = lt.get(&job_id).await? else {
            return Ok(PostOutcome::Missing);
        };
        if let Some(d) = guard.denied(&old.scope, Role::Admin) {
            return Ok(PostOutcome::Denied(d));
        }
        let Ok(version_no) = f.version_no.trim().parse::<i64>() else {
            return Ok(PostOutcome::Bad(format!(
                "version_no 必须是整数，收到 {:?}",
                f.version_no
            )));
        };
        match lt.rollback(&job_id, version_no, &actor).await {
            Ok(_) => Ok(PostOutcome::Done),
            Err(e) => Ok(PostOutcome::Bad(e.to_string())),
        }
    }
    .await;
    // 回滚整体覆盖 title/body → 同样内联重嵌（终审 Important-1 补齐，与
    // REST PATCH/UI 编辑同款）；失败仅 warn 不阻断 303
    if matches!(&res, Ok(PostOutcome::Done)) {
        if let Err(e) = st.lt.embed_memory(&id).await {
            tracing::warn!(memory_id = %id, error = %e,
                "re-embed after UI rollback failed; vector stale until next backfill");
        }
    }
    post_response(&st, &id, res, acl_link, Some(&guard)).await
}

// ---- M9-T2：/acl 治理页（超管可视；列表 + 增删改表单；零 JS；303 PRG） ----

/// GET /acl：ACL 列表 + 增改/删除表单。权限门同 REST（仅超管；无鉴权
/// 信任态放行），非超管 403 页（导航不给出入口，直达者同样拦下）。
async fn acl_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if crate::auth::acl_management_denied(auth.as_deref()).is_some() {
        return acl_forbidden_response();
    }
    acl_page_response(&st, auth.as_deref(), None).await
}

/// 403 页（UI 面的 ACL 管理拒绝；与 REST 的 JSON 403 同判不同皮）。
fn acl_forbidden_response() -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(page(
            "无权限 · 灵台",
            "<h1>403 · 需要 ACL 管理权限</h1>\n             <p>scope ACL 管理仅限超管（users 表 <code>is_admin</code> 账号，\n             或 bootstrap token 持有者）。</p>\n             <p><a href=\"/\">← 返回搜索</a></p>",
        )),
    )
        .into_response()
}

/// /acl 页渲染（GET 与 POST 校验失败横幅共用）：现有授权表（逐行删除
/// 表单）+ 新增/更新表单（scope/user/role）。所有动态文本经
/// [`html_escape`]（负向断言见 tests/acl.rs）。
async fn acl_page_response(
    st: &Arc<AppState>,
    auth: Option<&AuthContext>,
    error: Option<&str>,
) -> Response {
    let rows = match st.lt.store.list_acl().await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    let banner = match error {
        Some(msg) => format!("<p class=\"error\">操作失败：{}</p>\n", html_escape(msg)),
        None => String::new(),
    };
    let mut table = String::from(
        "<h2>现有授权</h2>\n<table class=\"fields\">\n\
         <tr><th>scope</th><th>user</th><th>role</th><th>操作</th></tr>\n",
    );
    if rows.is_empty() {
        table = String::from(
            "<h2>现有授权</h2>\n<p class=\"meta\">暂无 ACL 行——全部 scope 走默认策略。</p>\n",
        );
    }
    for r in &rows {
        table.push_str(&format!(
            "<tr><td>{scope}</td><td>{user}</td><td>{role}</td>\n\
             <td><form class=\"inline\" method=\"post\" action=\"/ui/acl/delete\">\n\
             <input type=\"hidden\" name=\"scope\" value=\"{scope}\">\n\
             <input type=\"hidden\" name=\"user\" value=\"{user}\">\n\
             <button type=\"submit\" class=\"danger\">删除</button>\n</form></td></tr>\n",
            scope = html_escape(&r.scope),
            user = html_escape(&r.user),
            role = html_escape(r.role.as_str()),
        ));
    }
    if !rows.is_empty() {
        table.push_str("</table>\n");
    }
    let form = "<h2>新增 / 更新授权</h2>\n\
<form class=\"edit\" method=\"post\" action=\"/ui/acl/set\">\n\
<label>scope（如 team:eng / personal:alice）<input type=\"text\" name=\"scope\" required></label>\n\
<label>user（白名单 [a-z0-9][a-z0-9_-]{0,31}）<input type=\"text\" name=\"user\" required></label>\n\
<label>role<select name=\"role\">\n\
<option value=\"reader\">reader（读 / 检索 / gen / index）</option>\n\
<option value=\"writer\">writer（reader + 写入 / 编辑 / embed）</option>\n\
<option value=\"admin\">admin（writer + 裁决 / 回滚）</option>\n\
</select></label>\n\
<button type=\"submit\" class=\"primary\">保存</button>\n</form>\n\
<p class=\"meta\">同 (scope, user) 再次保存即覆盖角色。默认策略（无行时）：\n\
personal:&lt;user&gt; 仅本人 admin，其余用户无权限；team:* 及其余共享 scope\n\
已认证 reader；超管恒 admin。显式行覆盖默认。</p>\n";
    let body = format!("{banner}<h1>scope ACL</h1>\n{table}{form}");
    let code = if error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    (
        code,
        Html(page_named(
            "scope ACL · 灵台",
            "acl",
            &body,
            nav_admin_links(auth),
        )),
    )
        .into_response()
}

#[derive(Deserialize)]
struct AclSetForm {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    role: String,
}

/// POST /ui/acl/set：新增/更新一行（PRG——成功 303 回 /acl，校验失败
/// 400 + 横幅重渲染）。校验与 REST PUT 同口径（[`crate::api::acl_set_validate`]）。
async fn ui_acl_set(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<AclSetForm>,
) -> Response {
    if crate::auth::acl_management_denied(auth.as_deref()).is_some() {
        return acl_forbidden_response();
    }
    match crate::api::acl_set_validate(&f.scope, &f.user, &f.role) {
        Ok((scope, user, role)) => match st.lt.store.set_acl(&scope, &user, role).await {
            Ok(()) => Redirect::to("/acl").into_response(),
            Err(e) => crate::api::error_response(e),
        },
        Err(msg) => acl_page_response(&st, auth.as_deref(), Some(&msg)).await,
    }
}

#[derive(Deserialize)]
struct AclDeleteForm {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    user: String,
}

/// POST /ui/acl/delete：删一行（幂等——缺行同 303）；PRG 回 /acl。
async fn ui_acl_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<AclDeleteForm>,
) -> Response {
    if crate::auth::acl_management_denied(auth.as_deref()).is_some() {
        return acl_forbidden_response();
    }
    let (scope, user) = (f.scope.trim().to_string(), f.user.trim().to_string());
    if scope.is_empty() || user.is_empty() {
        return acl_page_response(&st, auth.as_deref(), Some("scope 与 user 均不能为空")).await;
    }
    match st.lt.store.delete_acl(&scope, &user).await {
        Ok(()) => Redirect::to("/acl").into_response(),
        Err(e) => crate::api::error_response(e),
    }
}

// ---- M44 Task 6（2026-12-01 第三批收编）：/project-team 路由退役为
// /teams 合并页的项目 Tab 入口（303——写路径 set/delete 保留原路由，
// PRG 回合并页；见 [`teams_page`] 文档块）。 ----

/// GET /project-team：303 → `/teams?tab=projects`（项目归属并入团队·项目
/// 合并页；非超管仍 403 同皮——不借重定向泄漏可达性）。
async fn project_team_page(auth: Option<Extension<AuthContext>>) -> Response {
    if crate::auth::acl_management_denied(auth.as_deref()).is_some() {
        return project_team_forbidden_response();
    }
    Redirect::to("/teams?tab=projects").into_response()
}

/// 403 页（UI 面的项目归属管理拒绝；与 REST 的 JSON 403 同判不同皮）。
fn project_team_forbidden_response() -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(page(
            "无权限 · 灵台",
            "<h1>403 · 需要项目归属管理权限</h1>\n             <p>project_team 归属管理仅限超管（users 表 <code>is_admin</code> 账号，\n             或 bootstrap token 持有者）。</p>\n             <p><a href=\"/\">← 返回搜索</a></p>",
        )),
    )
        .into_response()
}

#[derive(Deserialize)]
struct ProjectTeamSetForm {
    #[serde(default)]
    project: String,
    #[serde(default)]
    team: String,
}

/// POST /project-team/set：新增/更新一行（PRG——成功 303 回本页，校验
/// 失败 400 + 横幅重渲染）。校验与 REST PUT 同口径
/// （[`crate::api::project_team_validate`]）；天花板收口点 3 与 REST PUT
/// 同判（R-M48-4 UI 绕过面闭合——违例 409 明细重渲染，不落库）；审计
/// `project.team.set`（actor 沿 [`users_actor`] 口径：有身份 `human:<user>`、
/// 无鉴权 `human:ui`）。
async fn ui_project_team_set(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<ProjectTeamSetForm>,
) -> Response {
    if crate::auth::acl_management_denied(auth.as_deref()).is_some() {
        return project_team_forbidden_response();
    }
    match crate::api::project_team_validate(&f.project, &f.team) {
        Ok((project, team)) => {
            // 天花板收口点 3（R-M48-4 移交收口，M48 Task 8）：UI 表单此前
            // 直调 set_project_team 无校验——超管经 UI 可挂倒挂映射绕过
            // REST 收口。与 REST project_team_put（api.rs 同名注释块）同判：
            // 挂/改映射前双侧现值校验（两侧均取库内现值，project 无行 =
            // internal 缺省），违例 409 明细重渲染、不落库。DAO 的 project
            // 是裸 slug，override/查表统一 project:{slug} 全形与 scope_meta
            // 行对齐（T7 slug 归一语义），违例明细裸 slug（DAO 行身份口径）。
            let proj_scope = format!("project:{project}");
            let metas = match st.lt.store.list_scope_meta().await {
                Ok(m) => m,
                Err(e) => return crate::api::error_response(e),
            };
            let vis_of = |scope: &str| {
                metas
                    .iter()
                    .find(|m| m.scope == scope)
                    .map(|m| m.visibility)
                    .unwrap_or(Visibility::Internal)
            };
            let (pv, tv) = (vis_of(&proj_scope), vis_of(&team));
            let mut violations = match crate::api::ceiling_violations(
                &st,
                Some((&proj_scope, pv)),
                Some((&team, tv)),
            )
            .await
            {
                Ok(vs) => vs,
                Err(e) => return crate::api::error_response(e),
            };
            // 目标对违例且未被既有映射扫描点名时补入——新映射不在库面，
            // ①扫不到，是 spec §4「目标 team private 且该 project 档位更
            // 开放 → 409」的唯一防线（REST project_team_put 同款目标对直判）
            if pv.more_open_than(&tv)
                && !violations.iter().any(|(p, t)| p == &project && t == &team)
            {
                violations.push((project.clone(), team.clone()));
            }
            if !violations.is_empty() {
                return teams_page_response(
                    &st,
                    auth.as_deref(),
                    Some(&team),
                    TeamTab::Projects,
                    None,
                    &violations,
                )
                .await;
            }
            match st.lt.store.set_project_team(&project, &team).await {
                Ok(()) => {
                    let actor = users_actor(auth.as_deref());
                    crate::api::audit_project_team_event(
                        &st,
                        crate::api::PROJECT_TEAM_EVENT_SET,
                        &actor,
                        &project,
                        Some(&team),
                    )
                    .await;
                    Redirect::to(&format!("/teams?tab=projects&team={}", urlencode(&team)))
                        .into_response()
                }
                Err(e) => crate::api::error_response(e),
            }
        }
        Err(msg) => {
            let team_sel = f.team.trim();
            let team_sel = (!team_sel.is_empty()).then_some(team_sel);
            teams_page_response(
                &st,
                auth.as_deref(),
                team_sel,
                TeamTab::Projects,
                Some(&msg),
                &[],
            )
            .await
        }
    }
}

#[derive(Deserialize)]
struct ProjectTeamDeleteForm {
    #[serde(default)]
    project: String,
}

/// POST /project-team/delete：删一行（幂等——缺行同 303）；PRG 回本页；
/// 审计 `project.team.delete`（[`ui_project_team_set`] 同口径）。
async fn ui_project_team_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<ProjectTeamDeleteForm>,
) -> Response {
    if crate::auth::acl_management_denied(auth.as_deref()).is_some() {
        return project_team_forbidden_response();
    }
    let project = f.project.trim().to_string();
    if project.is_empty() {
        return teams_page_response(
            &st,
            auth.as_deref(),
            None,
            TeamTab::Projects,
            Some("project 不能为空"),
            &[],
        )
        .await;
    }
    match st.lt.store.delete_project_team(&project).await {
        Ok(()) => {
            let actor = users_actor(auth.as_deref());
            crate::api::audit_project_team_event(
                &st,
                crate::api::PROJECT_TEAM_EVENT_DELETE,
                &actor,
                &project,
                None,
            )
            .await;
            Redirect::to("/teams?tab=projects").into_response()
        }
        Err(e) => crate::api::error_response(e),
    }
}

// ---- M48 Task 8 + 2026-12-01 第三批收编：/teams 团队·项目合并页
//（超管可视；零 JS；303 PRG）。左栏团队清单 + 右面板 Tab（成员|项目）；
// /project-team 页退役为其项目 Tab 入口（写路径 set/delete 保留原路由）。 ----

/// 右面板 Tab（查询参数驱动、零 JS）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum TeamTab {
    Members,
    Projects,
}

fn tab_name(t: TeamTab) -> &'static str {
    match t {
        TeamTab::Members => "members",
        TeamTab::Projects => "projects",
    }
}

/// 合并页 query：`?team=<scope>` 选中团队 + `?tab=members|projects`。
#[derive(Deserialize)]
struct TeamsPageQuery {
    team: Option<String>,
    tab: Option<String>,
}

/// GET /teams：团队·项目合并管理页。左栏 = 已知团队清单（成员行 ∪
/// team:* 档位行 ∪ project_team 映射三源去重升序——团队身份在灵台是
/// 涌现的：任一行即团队存在，无独立建团实体）；右面板 = 两 Tab：
/// 「团队成员」（选中团队的成员表、行内移除、添加表单，用户名
/// datalist）与「项目」（映射该团队的归属行、行内删除、新增/更新映射、
/// 该团队及其项目的 scope_meta 档位表、设档位表单）。`?team=` 未知值
/// 合法 = 新团队引导视图（表单预填、行段空态 meta）。权限门同 REST
/// `/api/teams*`（`team_management_denied`——仅超管；无鉴权信任态放行），
/// 非超管 403 页（导航不给出入口，直达者同样拦下）。页面是管理面，只判
/// 超管、不取 [`ScopeGuard::scope_view`]（无 scope 级可见性语义可判）。
async fn teams_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<TeamsPageQuery>,
) -> Response {
    if crate::auth::team_management_denied(auth.as_deref()).is_some() {
        return teams_forbidden_response();
    }
    let tab = match p.tab.as_deref() {
        None | Some("members") => TeamTab::Members,
        Some("projects") => TeamTab::Projects,
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Html(page(
                    "参数错误 · 灵台",
                    &format!(
                        "<h1>400 · 参数错误</h1>\n<p class=\"error\">tab {other:?} 非法（members/projects）</p>\n\
                         <p><a href=\"/teams\">← 返回团队·项目管理</a></p>"
                    ),
                )),
            )
                .into_response();
        }
    };
    let team_sel = p.team.as_deref().map(str::trim).filter(|s| !s.is_empty());
    teams_page_response(&st, auth.as_deref(), team_sel, tab, None, &[]).await
}

/// 403 页（UI 面的团队管理拒绝；与 REST 的 JSON 403 同判不同皮——
/// [`acl_forbidden_response`] 同型静态页；成员名册与档位管理同一超管门，
/// 页面共用一张 403 皮）。
fn teams_forbidden_response() -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(page(
            "无权限 · 灵台",
            "<h1>403 · 需要团队管理权限</h1>\n             <p>团队成员名册与共享 scope 档位管理仅限超管（users 表 <code>is_admin</code> 账号，\n             或 bootstrap token 持有者）。</p>\n             <p><a href=\"/\">← 返回搜索</a></p>",
        )),
    )
        .into_response()
}

/// /teams 合并页渲染（GET 与 POST 校验失败/天花板违例共用）。`team_sel`
/// = 选中团队（None = 清单缺省/空态）；violations 非空 = 天花板 409 形态
/// （违例明细表 行=project/team，M48 R-M48-4 UI 收口——不落库重渲染，
/// 渲染在项目 Tab）。所有动态文本经 [`html_escape`]。
async fn teams_page_response(
    st: &Arc<AppState>,
    auth: Option<&AuthContext>,
    team_sel: Option<&str>,
    tab: TeamTab,
    error: Option<&str>,
    violations: &[(String, String)],
) -> Response {
    // 三源并读（清单 + 两个 Tab 的全部数据面）
    let members = match st.lt.store.list_team_members().await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    let metas = match st.lt.store.list_scope_meta().await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    let mappings = match st.lt.store.list_project_team().await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    let users = match st.lt.store.list_users().await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };

    // 左栏团队清单：三源去重升序（成员 team / team:* 档位 / 映射 team）
    let mut teams: Vec<String> = members
        .iter()
        .map(|m| m.team.clone())
        .chain(
            metas
                .iter()
                .filter(|m| m.scope.starts_with("team:"))
                .map(|m| m.scope.clone()),
        )
        .chain(mappings.iter().map(|r| r.team.clone()))
        .collect();
    teams.sort();
    teams.dedup();
    let sel: Option<String> = match team_sel {
        Some(t) => Some(t.to_string()),
        None => teams.first().cloned(),
    };
    let sel_ref = sel.as_deref();

    // 侧栏（选中团队 carried 进每个链接）
    let mut side = String::from("<aside class=\"team-side\"><h2>团队</h2>");
    if teams.is_empty() {
        side.push_str(
            "<p class=\"meta\" style=\"padding:.35rem .6rem\">暂无团队——在右侧表单新增成员/归属即创建。</p>",
        );
    }
    for t in &teams {
        side.push_str(&format!(
            "<a{} href=\"/teams?team={}&tab={}\">{}</a>",
            if sel_ref == Some(t) {
                " class=\"cur\""
            } else {
                ""
            },
            urlencode(t),
            tab_name(tab),
            html_escape(t),
        ));
    }
    side.push_str("</aside>");

    // Tab 条（零 JS 查询参数切换；tab 取值白名单已在 handler 收口）
    let tab_link = |t: TeamTab| -> String {
        match sel_ref {
            Some(s) => format!("/teams?team={}&tab={}", urlencode(s), tab_name(t)),
            None => format!("/teams?tab={}", tab_name(t)),
        }
    };
    let tabbar = format!(
        "<nav class=\"tabbar\"><a{} href=\"{}\">团队成员</a><a{} href=\"{}\">项目</a></nav>",
        if tab == TeamTab::Members {
            " class=\"cur\""
        } else {
            ""
        },
        html_escape(&tab_link(TeamTab::Members)),
        if tab == TeamTab::Projects {
            " class=\"cur\""
        } else {
            ""
        },
        html_escape(&tab_link(TeamTab::Projects)),
    );

    let banner = match error {
        Some(msg) => format!("<p class=\"error\">操作失败：{}</p>\n", html_escape(msg)),
        None => String::new(),
    };

    // datalist 两枚（用户名 / 团队清单——值域明确的自由输入降难）
    let datalists = format!(
        "<datalist id=\"dl-users\">{}</datalist>\n\
         <datalist id=\"dl-teams\">{}</datalist>",
        users
            .iter()
            .map(|u| format!("<option value=\"{}\">", html_escape(&u.username)))
            .collect::<String>(),
        teams
            .iter()
            .map(|t| format!("<option value=\"{}\">", html_escape(t)))
            .collect::<String>(),
    );

    let panel = match tab {
        TeamTab::Members => members_panel(&members, sel_ref),
        TeamTab::Projects => projects_panel(&mappings, &metas, sel_ref, violations),
    };

    let body = format!(
        "{banner}<h1>团队·项目管理</h1>\n\
         <p class=\"meta\">左侧选择团队；右侧 Tab 切换成员与项目维护。\
         团队身份是涌现的（成员/档位/归属任一行即存在，无独立建团实体）。</p>\n\
         <div class=\"team-layout\">{side}<section>{tabbar}{panel}</section></div>\n{datalists}"
    );
    let code = if !violations.is_empty() {
        StatusCode::CONFLICT
    } else if error.is_some() {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::OK
    };
    (
        code,
        Html(page_named(
            "团队·项目管理 · 灵台",
            "teams",
            &body,
            nav_admin_links(auth),
        )),
    )
        .into_response()
}

/// 成员 Tab 面板：选中团队的成员表（行内移除表单）+ 添加成员表单
///（团队预填选中值 + 用户名 datalist + 角色下拉中文主位）。
fn members_panel(members: &[lingtai_core::backend::TeamMemberRow], sel: Option<&str>) -> String {
    let mut seg = match sel {
        Some(t) => format!(
            "<h2>成员名册（team_members）· <code>{}</code></h2>\n",
            html_escape(t)
        ),
        None => String::from("<h2>成员名册（team_members）</h2>\n"),
    };
    let rows: Vec<_> = members
        .iter()
        .filter(|m| sel.is_none_or(|s| m.team == s))
        .collect();
    if rows.is_empty() {
        seg.push_str("<p class=\"meta\">暂无成员行——team:&lt;name&gt; 子树无成员默认授权。</p>\n");
    } else {
        seg.push_str("<table class=\"fields\">\n<tr><th>团队</th><th>用户</th><th>角色</th><th>操作</th></tr>\n");
        for m in &rows {
            seg.push_str(&format!(
                "<tr><td>{team}</td><td>{user}</td><td>{role}</td>\n\
                 <td><form class=\"inline\" method=\"post\" action=\"/ui/teams/delete\">\n\
                 <input type=\"hidden\" name=\"team\" value=\"{team}\">\n\
                 <input type=\"hidden\" name=\"user\" value=\"{user}\">\n\
                 <button type=\"submit\" class=\"danger\">移除</button>\n</form></td></tr>\n",
                team = html_escape(&m.team),
                user = html_escape(&m.user),
                role = html_escape(m.role.as_str()),
            ));
        }
        seg.push_str("</table>\n");
    }
    seg.push_str(&format!(
        "<h2>新增 / 更新成员</h2>\n\
<form class=\"edit\" method=\"post\" action=\"/ui/teams/set\">\n\
<label>团队（如 team:eng——两段 team:&lt;name&gt;，name 走白名单）<input type=\"text\" name=\"team\" list=\"dl-teams\" value=\"{}\" required></label>\n\
<label>用户（白名单 [a-z0-9][a-z0-9_-]{{0,31}}）<input type=\"text\" name=\"user\" list=\"dl-users\" required></label>\n\
<label>角色<select name=\"role\">\n\
<option value=\"reader\">读（reader）</option>\n\
<option value=\"writer\">写（writer，含读）</option>\n\
<option value=\"admin\">管理（admin，含写）</option>\n\
</select></label>\n\
<button type=\"submit\" class=\"primary\">保存</button>\n</form>\n\
<p class=\"meta\">成员行决定 team:&lt;name&gt; 子树的默认可见主体（role_for 第三层成员通道）。</p>\n",
        html_escape(sel.unwrap_or(""))
    ));
    seg
}

/// 项目 Tab 面板：选中团队的归属行（行内删除）+ 新增/更新映射 +
/// 档位表（该团队及其映射项目；无选中 = 全量）+ 设档位表单 +
/// 天花板违例明细（409 形态）。violations 渲染无视选中（违例是全局
/// 校验面，明细行自带 project/team 两列）。
fn projects_panel(
    mappings: &[lingtai_core::backend::ProjectTeamRow],
    metas: &[lingtai_core::backend::ScopeMetaRow],
    sel: Option<&str>,
    violations: &[(String, String)],
) -> String {
    let mut seg = match sel {
        Some(t) => format!(
            "<h2>项目归属（project_team）· <code>{}</code></h2>\n",
            html_escape(t)
        ),
        None => String::from("<h2>项目归属（project_team）</h2>\n"),
    };
    let rows: Vec<_> = mappings
        .iter()
        .filter(|r| sel.is_none_or(|s| r.team == s))
        .collect();
    if rows.is_empty() {
        seg.push_str(
            "<p class=\"meta\">暂无归属行——该项目尚未映射团队 scope（全局无映射时所有项目走 internal 缺省）。</p>\n",
        );
    } else {
        seg.push_str("<table class=\"fields\">\n<tr><th>项目</th><th>团队</th><th>修改时间</th><th>操作</th></tr>\n");
        for r in &rows {
            seg.push_str(&format!(
                "<tr><td>{project}</td><td>{team}</td><td>{modified}</td>\n\
                 <td><form class=\"inline\" method=\"post\" action=\"/project-team/delete\">\n\
                 <input type=\"hidden\" name=\"project\" value=\"{project}\">\n\
                 <button type=\"submit\" class=\"danger\">删除</button>\n</form></td></tr>\n",
                project = html_escape(&r.project),
                team = html_escape(&r.team),
                modified = html_escape(&r.modified_at),
            ));
        }
        seg.push_str("</table>\n");
    }
    // 天花板违例明细（409 形态：行 = project/team，DAO 裸 slug × 两段全形）
    if !violations.is_empty() {
        seg.push_str(
            "<h2>天花板违例明细（project 档位不得超过映射 team，本次未落库）</h2>\n\
             <table class=\"fields\">\n<tr><th>项目</th><th>团队</th></tr>\n",
        );
        for (p, t) in violations {
            seg.push_str(&format!(
                "<tr><td>{p}</td><td>{t}</td></tr>\n",
                p = html_escape(p),
                t = html_escape(t),
            ));
        }
        seg.push_str("</table>\n");
    }
    seg.push_str(&format!(
        "<h2>新增 / 更新归属</h2>\n\
<form class=\"edit\" method=\"post\" action=\"/project-team/set\">\n\
<label>项目（slug：非空 / 无冒号 / ≤64 chars）<input type=\"text\" name=\"project\" required></label>\n\
<label>目标团队（如 team:eng——两段 team:&lt;name&gt;）<input type=\"text\" name=\"team\" list=\"dl-teams\" value=\"{}\" required></label>\n\
<button type=\"submit\" class=\"primary\">保存</button>\n</form>\n\
<p class=\"meta\">同 project 再次保存即覆盖目标团队。该映射是 L2 泛化的\
目标解析源（项目 slug → 团队 scope）；校验与 REST PUT 同口径。</p>\n",
        html_escape(sel.unwrap_or(""))
    ));
    // 档位段：有选中 = 该团队 + 其映射项目（project:{slug} 全形）；无选中 = 全量
    let relevant: Vec<String> = match sel {
        Some(t) => std::iter::once(t.to_string())
            .chain(
                mappings
                    .iter()
                    .filter(|r| r.team == t)
                    .map(|r| format!("project:{}", r.project)),
            )
            .collect(),
        None => metas.iter().map(|m| m.scope.clone()).collect(),
    };
    let meta_rows: Vec<_> = metas
        .iter()
        .filter(|m| relevant.iter().any(|s| s == &m.scope))
        .collect();
    seg.push_str("<h2>共享 scope 档位（scope_meta）</h2>\n");
    if meta_rows.is_empty() {
        seg.push_str("<p class=\"meta\">暂无档位行——共享 scope 根均走 internal 缺省档。</p>\n");
    } else {
        seg.push_str("<table class=\"fields\">\n<tr><th>范围</th><th>可见性</th></tr>\n");
        for m in &meta_rows {
            seg.push_str(&format!(
                "<tr><td>{scope}</td><td>{vis}</td></tr>\n",
                scope = html_escape(&m.scope),
                vis = html_escape(m.visibility.as_str()),
            ));
        }
        seg.push_str("</table>\n");
    }
    // 设档位 datalist：选中团队 + 其映射项目 + 全部 team:*/project:* 档位行
    let scope_opts: Vec<String> = match sel {
        Some(t) => std::iter::once(t.to_string())
            .chain(
                mappings
                    .iter()
                    .filter(|r| r.team == t)
                    .map(|r| format!("project:{}", r.project)),
            )
            .chain(
                metas
                    .iter()
                    .filter(|m| m.scope.starts_with("team:") || m.scope.starts_with("project:"))
                    .map(|m| m.scope.clone()),
            )
            .collect(),
        None => Vec::new(),
    };
    let mut scope_dl = scope_opts;
    scope_dl.sort();
    scope_dl.dedup();
    seg.push_str("<h2>设共享 scope 档位</h2>\n\
<form class=\"edit\" method=\"post\" action=\"/ui/teams/meta\">\n\
<label>范围（两段根：team:&lt;name&gt; / project:&lt;slug&gt;；personal:* 不参与档位）<input type=\"text\" name=\"scope\" list=\"dl-scopes\" required></label>\n\
<label>可见性<select name=\"visibility\">\n\
<option value=\"internal\">内部（internal，已认证可读，缺省档）</option>\n\
<option value=\"private\">私有（private，仅成员 / 显式行，更收紧）</option>\n\
</select></label>\n\
<button type=\"submit\" class=\"primary\">保存</button>\n</form>\n");
    if !scope_dl.is_empty() {
        seg.push_str("<datalist id=\"dl-scopes\">");
        for s in &scope_dl {
            seg.push_str(&format!("<option value=\"{}\">", html_escape(s)));
        }
        seg.push_str("</datalist>\n");
    }
    seg.push_str(
        "<p class=\"meta\">档位即天花板（spec §4）：映射 project 的档位不得超过其映射\
team——违例 409 拒写（REST 四收口同判）。scope_meta 缺行 = internal 缺省档。</p>\n",
    );
    seg
}

#[derive(Deserialize)]
struct TeamMemberForm {
    #[serde(default)]
    team: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    role: String,
}

/// POST /ui/teams/set：UPSERT 成员行（PRG——成功 303 回 /teams，校验失败
/// 400 + 横幅重渲染）。校验与 REST PUT 同口径
///（[`crate::api::team_member_validate`]——写侧白名单是 `personal:alice`
/// 形态成员行的唯一防线）；审计 added/changed 二分判定用写前
/// `list_team_members()` 查一次（REST team_member_put 同款）；actor 沿
/// [`users_actor`] 口径（= [`ScopeGuard::actor`] 有身份形态 `human:<user>`
/// ——token 解析为准防伪造（R-M9-5）；无鉴权态回退 UI 表单惯例 `human:ui`）。
async fn ui_teams_set(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<TeamMemberForm>,
) -> Response {
    if crate::auth::team_management_denied(auth.as_deref()).is_some() {
        return teams_forbidden_response();
    }
    let (team, user, role) = match crate::api::team_member_validate(&f.team, &f.user, &f.role) {
        Ok(v) => v,
        Err(msg) => {
            let team_sel = f.team.trim();
            let team_sel = (!team_sel.is_empty()).then_some(team_sel);
            return teams_page_response(
                &st,
                auth.as_deref(),
                team_sel,
                TeamTab::Members,
                Some(&msg),
                &[],
            )
            .await;
        }
    };
    // 写前查一次：既有行 → 角色变更，否则新增（审计事件二分判定，REST 同款）
    let existed = matches!(
        st.lt.store.list_team_members().await,
        Ok(rows) if rows.iter().any(|r| r.team == team && r.user == user)
    );
    let role_str = role.as_str(); // upsert 按值消费 Role，审计串先取
    match st.lt.store.upsert_team_member(&team, &user, role).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 REST 端点）
            let actor = users_actor(auth.as_deref());
            let kind = if existed {
                crate::api::TEAM_EVENT_MEMBER_ROLE_CHANGED
            } else {
                crate::api::TEAM_EVENT_MEMBER_ADDED
            };
            crate::api::audit_team_event(&st, kind, &actor, &team, &user, Some(role_str)).await;
            Redirect::to(&format!("/teams?team={}&tab=members", urlencode(&team))).into_response()
        }
        Err(e) => crate::api::error_response(e),
    }
}

#[derive(Deserialize)]
struct TeamMemberDeleteForm {
    #[serde(default)]
    team: String,
    #[serde(default)]
    user: String,
}

/// POST /ui/teams/delete：删成员行（幂等——缺行同 303）；PRG 回 /teams；
/// 审计 `team.member_removed`（Ok 即审计，REST team_member_delete 同口径
/// ——行不存在不特判）。team/user 不做白名单校验（纯删面，任意形态查不到
/// 行 = 幂等空删）；空字段 400 横幅重渲染。actor 口径同 [`ui_teams_set`]。
async fn ui_teams_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<TeamMemberDeleteForm>,
) -> Response {
    if crate::auth::team_management_denied(auth.as_deref()).is_some() {
        return teams_forbidden_response();
    }
    let (team, user) = (f.team.trim().to_string(), f.user.trim().to_string());
    if team.is_empty() || user.is_empty() {
        let team_sel = f.team.trim();
        let team_sel = (!team_sel.is_empty()).then_some(team_sel);
        return teams_page_response(
            &st,
            auth.as_deref(),
            team_sel,
            TeamTab::Members,
            Some("team 与 user 均不能为空"),
            &[],
        )
        .await;
    }
    match st.lt.store.delete_team_member(&team, &user).await {
        Ok(()) => {
            let actor = users_actor(auth.as_deref());
            crate::api::audit_team_event(
                &st,
                crate::api::TEAM_EVENT_MEMBER_REMOVED,
                &actor,
                &team,
                &user,
                None,
            )
            .await;
            Redirect::to(&format!("/teams?team={}&tab=members", urlencode(&team))).into_response()
        }
        Err(e) => crate::api::error_response(e),
    }
}

#[derive(Deserialize)]
struct ScopeMetaForm {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    visibility: String,
}

/// POST /ui/teams/meta：设共享 scope 档位（PRG——成功 303 回 /teams，校验
/// 失败 400 + 横幅重渲染）。校验与 REST PUT 同口径
///（[`crate::api::scope_meta_validate`]——personal:* 拒设、两段根全形）；
/// 天花板（R-M48-4，spec §4 收口点 1/2）与 REST scope_meta_put 同判
///（[`crate::api::ceiling_violations`]）——违例 409 渲染 /teams 页 +
/// 违例明细表（行 = project/team），**不落库**（UI 面与 REST 409 同判
/// 不同皮）；审计 `scope_meta.visibility_changed`。actor 口径同
/// [`ui_teams_set`]。
async fn ui_teams_meta(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<ScopeMetaForm>,
) -> Response {
    if crate::auth::scope_meta_management_denied(auth.as_deref()).is_some() {
        return teams_forbidden_response();
    }
    let (s, v) = match crate::api::scope_meta_validate(&f.scope, &f.visibility) {
        Ok(v) => v,
        Err(msg) => {
            return teams_page_response(
                &st,
                auth.as_deref(),
                None,
                TeamTab::Projects,
                Some(&msg),
                &[],
            )
            .await;
        }
    };
    // 天花板（R-M48-4，spec §4 收口点 1/2）：本侧以目标档、映射对侧以库内
    // 现值（缺行 = internal 缺省）参与判定——project 调档查所属 team，
    // team 收紧反查映射 project（REST scope_meta_put 同判）
    let violations = if s.starts_with("project:") {
        crate::api::ceiling_violations(&st, Some((&s, v)), None).await
    } else {
        crate::api::ceiling_violations(&st, None, Some((&s, v))).await
    };
    match violations {
        Ok(vs) if !vs.is_empty() => {
            // 409：合并页项目 Tab + 违例明细表重渲染，不落库（UI 皮）
            return teams_page_response(&st, auth.as_deref(), None, TeamTab::Projects, None, &vs)
                .await;
        }
        Ok(_) => {}
        Err(e) => return crate::api::error_response(e),
    }
    match st.lt.store.upsert_scope_meta(&s, v).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 REST 端点）
            let actor = users_actor(auth.as_deref());
            crate::api::audit_scope_meta_event(
                &st,
                crate::api::SCOPE_META_EVENT_VISIBILITY_CHANGED,
                &actor,
                &s,
                v.as_str(),
            )
            .await;
            // PRG 回项目 Tab；team: 形态携带目标团队，其余回 Tab 缺省
            let target = if s.starts_with("team:") {
                format!("/teams?team={}&tab=projects", urlencode(&s))
            } else {
                "/teams?tab=projects".to_string()
            };
            Redirect::to(&target).into_response()
        }
        Err(e) => crate::api::error_response(e),
    }
}

// ---- M15 Task B：/users 账号管理页（超管可视；零 JS；token 一次性显示） ----

/// GET /users：账号列表（username/角色/created/状态）+ 建号表单 + 行内
/// 令牌子页入口/设撤超管/重置/禁用/启用/删除（M50 Task 7 起行内扩两面）。
/// 权限门同 REST（仅超管；无鉴权信任态放行），非超管 403 页（导航不给
/// 出入口，直达者同样拦下）。
async fn users_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    users_page_response(&st, auth.as_deref(), None, None).await
}

/// 403 页（UI 面的用户管理拒绝；与 REST 的 JSON 403 同判不同皮）。
fn users_forbidden_response() -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(page(
            "无权限 · 灵台",
            "<h1>403 · 需要账号管理权限</h1>\n             <p>用户账号管理仅限超管（users 表 <code>is_admin</code> 账号，\n             或 bootstrap token 持有者）。</p>\n             <p><a href=\"/\">← 返回搜索</a></p>",
        )),
    )
        .into_response()
}

/// 页面渲染（GET 与 POST 结果共用）：`notice` =（状态码， 横幅文案）——
/// 校验失败/锁死/缺用户等以横幅重渲染（不走 303，文案留在当场）；
/// `token` = Some((username, token)) 时**一次性** token 横幅（明示仅此
/// 一次可见——token 不落任何持久层，刷新/再 GET 即不可复得，错过只能
/// 重置）。所有动态文本经 [`html_escape`]。
async fn users_page_response(
    st: &Arc<AppState>,
    auth: Option<&AuthContext>,
    notice: Option<(StatusCode, String)>,
    token: Option<(&str, &str)>,
) -> Response {
    let rows = match st.lt.store.list_users().await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    let banner = match &notice {
        Some((_, msg)) => format!("<p class=\"error\">操作失败：{}</p>\n", html_escape(msg)),
        None => String::new(),
    };
    let token_banner = match token {
        Some((username, tok)) => format!(
            "<p class=\"ok-token\">账号 <strong>{}</strong> 的 token（<strong>仅此一次可见</strong>，\n\
             明文不再展示、不落库——请立即复制分发；错过只能重置）：<code>{}</code></p>\n",
            html_escape(username),
            html_escape(tok)
        ),
        None => String::new(),
    };
    let mut table = String::from(
        "<h2>账号列表</h2>\n<table class=\"fields\">\n\
         <tr><th>username</th><th>角色</th><th>创建时间</th><th>状态</th><th>操作</th></tr>\n",
    );
    if rows.is_empty() {
        table = String::from(
            "<h2>账号列表</h2>\n<p class=\"meta\">暂无账号——bootstrap 超管（[server] auth_token）\n\
             不入 users 表；首个账号由下方表单创建。</p>\n",
        );
    }
    for u in &rows {
        let inline = |action: &str, label: &str| {
            format!(
                "<form class=\"inline\" method=\"post\" action=\"/ui/users/{u}/{action}\">\n\
                 <button type=\"submit\">{label}</button>\n</form>\n",
                u = html_escape(&u.username),
                action = html_escape(action),
                label = html_escape(label),
            )
        };
        // 状态列 + 状态操作按当前态二选一（禁用行给启用入口，反之亦然）；
        // 重置/删除恒在。is_admin 行受最后超管锁死保护（core 单语句判定）。
        let (state, flip) = if u.disabled_at.is_some() {
            ("已禁用", inline("enable", "启用"))
        } else {
            ("启用中", inline("disable", "禁用"))
        };
        let role = if u.is_admin { "超管" } else { "普通" };
        // M50 Task 7：行级「设为/撤销超管」表单（is_admin 隐藏位随当前角色
        // 取反——POST /ui/users/{u}/set-admin，REST PATCH 同 DAO 同审计）
        // + 令牌管理子页入口
        let (flip_val, flip_label) = if u.is_admin {
            ("false", "撤销超管")
        } else {
            ("true", "设为超管")
        };
        let set_admin = format!(
            "<form class=\"inline\" method=\"post\" action=\"/ui/users/{u}/set-admin\">\n\
             <input type=\"hidden\" name=\"is_admin\" value=\"{v}\">\n\
             <button type=\"submit\">{label}</button>\n</form>\n",
            u = html_escape(&u.username),
            v = flip_val,
            label = flip_label,
        );
        let tokens_link = format!(
            "<a href=\"/users/{u}/tokens\">令牌</a>\n",
            u = html_escape(&u.username),
        );
        table.push_str(&format!(
            "<tr><td>{}</td><td>{role}</td><td>{}</td><td>{state}</td>\n\
             <td>{}{}{}{}{}</td></tr>\n",
            html_escape(&u.username),
            html_escape(&u.created_at),
            tokens_link,
            set_admin,
            inline("reset-token", "重置 token"),
            flip,
            inline("delete", "删除"),
        ));
    }
    if !rows.is_empty() {
        table.push_str("</table>\n");
    }
    let form = "<h2>新建账号</h2>\n\
<form class=\"edit\" method=\"post\" action=\"/ui/users/create\">\n\
<label>username（白名单 [a-z0-9][a-z0-9_-]{0,31}；保留名 default 不可用）\n\
<input type=\"text\" name=\"username\" required></label>\n\
<label><input type=\"checkbox\" name=\"is_admin\"> 超管（is_admin——旁路一切 scope ACL）</label>\n\
<button type=\"submit\" class=\"primary\">创建账号</button>\n</form>\n\
<p class=\"meta\">创建/重置的 token 由服务端生成（64 位 hex），仅在结果页显示一次\n\
（明文不落库、不进日志与事件）；username 白名单同 REST POST /api/users。</p>\n";
    let body = format!("{banner}{token_banner}<h1>用户账号</h1>\n{table}{form}");
    let code = notice.map(|(c, _)| c).unwrap_or(StatusCode::OK);
    (
        code,
        Html(page_named(
            "用户账号 · 灵台",
            "users",
            &body,
            nav_admin_links(auth),
        )),
    )
        .into_response()
}

/// UI 用户管理操作的审计 actor：有身份 → `human:<user>`（token 解析为准，
/// R-M9-5 同口径）；无鉴权信任态 → `human:ui`（UI 表单惯例显示名）。
fn users_actor(auth: Option<&AuthContext>) -> String {
    auth.map(|c| format!("human:{}", c.user))
        .unwrap_or_else(|| UI_ACTOR.to_string())
}

/// 目标用户前置读取：Some(404 横幅渲染)（缺行）/ Some(500)（读失败）/
/// None（行在——交调用方继续）。
async fn users_target_missing(
    st: &Arc<AppState>,
    auth: Option<&AuthContext>,
    username: &str,
) -> Option<Response> {
    match st.lt.store.get_user(username).await {
        Ok(Some(_)) => None,
        Ok(None) => Some(
            users_page_response(
                st,
                auth,
                Some((StatusCode::NOT_FOUND, format!("用户 {username:?} 不存在"))),
                None,
            )
            .await,
        ),
        Err(e) => Some(crate::api::error_response(e)),
    }
}

#[derive(Deserialize)]
struct UserCreateForm {
    #[serde(default)]
    username: String,
    #[serde(default)]
    is_admin: String,
}

/// POST /ui/users/create：建号（token 在结果页一次性显示——不走 303，
/// 重定向会丢 token）；校验同 REST（[`crate::api::user_create_validate`]），
/// 失败/同名以横幅重渲染（400/409）；审计 `user.created`。
async fn ui_users_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Form(f): Form<UserCreateForm>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    let username = match crate::api::user_create_validate(&f.username) {
        Ok(u) => u,
        Err(msg) => {
            return users_page_response(
                &st,
                auth.as_deref(),
                Some((StatusCode::BAD_REQUEST, msg)),
                None,
            )
            .await;
        }
    };
    // 同名先查（409 指引）；库级 PK 为并发兜底（REST 同口径）
    match st.lt.store.get_user(&username).await {
        Ok(Some(_)) => {
            return users_page_response(
                &st,
                auth.as_deref(),
                Some((
                    StatusCode::CONFLICT,
                    format!("用户 {username:?} 已存在（重置 token 可替代重建）"),
                )),
                None,
            )
            .await;
        }
        Ok(None) => {}
        Err(e) => return crate::api::error_response(e),
    }
    // 服务端生成 token：明文只进本响应（一次性），库里只落 sha256 hex；
    // 管理员建号无 TTL 面 → None = 首枚永久（缺省零漂移）
    let token = crate::auth::generate_user_token();
    let hash = crate::auth::sha256_hex(&token);
    let is_admin = !f.is_admin.trim().is_empty(); // 勾选框：on / 缺省空
    if let Err(e) = st
        .lt
        .store
        .create_user(&username, &hash, is_admin, None)
        .await
    {
        return crate::api::error_response(e);
    }
    let actor = users_actor(auth.as_deref());
    crate::api::audit_user_event(&st, crate::api::USER_EVENT_CREATED, &actor, &username).await;
    users_page_response(&st, auth.as_deref(), None, Some((&username, &token))).await
}

/// POST /ui/users/{u}/reset-token：换新 token（旧即失效；结果页一次性
/// 显示）；缺用户 404 横幅；审计 `user.token_reset`。
async fn ui_users_reset_token(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    if let Some(resp) = users_target_missing(&st, auth.as_deref(), &username).await {
        return resp;
    }
    let token = crate::auth::generate_user_token();
    let hash = crate::auth::sha256_hex(&token);
    if let Err(e) = st.lt.store.reset_user_token(&username, &hash).await {
        return crate::api::error_response(e);
    }
    let actor = users_actor(auth.as_deref());
    crate::api::audit_user_event(&st, crate::api::USER_EVENT_TOKEN_RESET, &actor, &username).await;
    users_page_response(&st, auth.as_deref(), None, Some((&username, &token))).await
}

/// POST /ui/users/{u}/set-admin 的表单位（M50 Task 7）：隐藏 input 的
/// 固定两值——非法值 400 横幅收口（不猜真意；REST PATCH 的 serde bool
/// 拒收同语义异皮）。
#[derive(Deserialize)]
struct SetAdminForm {
    #[serde(default)]
    is_admin: String,
}

/// POST /ui/users/{u}/set-admin（M50 Task 7）：设/撤超管——与 REST
/// `PATCH /api/users/{u} {is_admin}` 同口径消费
/// [`lingtai_core::backend::StoreBackend::set_user_admin`]（最后超管
/// 单语句锁死）；缺用户 404 横幅；锁死拒绝 → 409 横幅重渲染（角色不变）；
/// 成功 303 PRG 回 /users；审计 `user.role_changed`（payload = username +
/// is_admin，REST 同款 [`crate::api::audit_user_event_payload`]）。
async fn ui_users_set_admin(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
    Form(f): Form<SetAdminForm>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    let is_admin = match f.is_admin.as_str() {
        "true" => true,
        "false" => false,
        other => {
            return users_page_response(
                &st,
                auth.as_deref(),
                Some((
                    StatusCode::BAD_REQUEST,
                    format!("is_admin 字段须为 true/false（收到 {other:?}）"),
                )),
                None,
            )
            .await;
        }
    };
    // 前置读只负责 404（锁死与否由单语句的生效判定——disable/delete 同款）
    if let Some(resp) = users_target_missing(&st, auth.as_deref(), &username).await {
        return resp;
    }
    let applied = match st.lt.store.set_user_admin(&username, is_admin).await {
        Ok(b) => b,
        Err(e) => return crate::api::error_response(e),
    };
    if !applied {
        return users_page_response(
            &st,
            auth.as_deref(),
            Some((
                StatusCode::CONFLICT,
                format!(
                    "拒绝移除最后一个超管账号 {username:?}（降级需存在其他超管行——\
                     请先创建第二个超管）"
                ),
            )),
            None,
        )
        .await;
    }
    let actor = users_actor(auth.as_deref());
    crate::api::audit_user_event_payload(
        &st,
        crate::api::USER_EVENT_ROLE_CHANGED,
        &actor,
        serde_json::json!({ "username": username, "is_admin": is_admin }),
    )
    .await;
    Redirect::to("/users").into_response()
}

/// GET /users/{u}/tokens（M50 Task 7）：令牌管理子页（超管门）——
/// (label, created_at, 到期) 列表 + 行级吊销表单（[`ui_users_token_revoke`]）
/// +「重置全部并换发」表单（**复用** [`ui_users_reset_token`] 动作——新
/// token 一次性横幅沿 /users 页先例）；缺用户以 /users 页 404 横幅呈现
/// （[`users_target_missing`] 先例）。列表源
/// [`lingtai_core::backend::TokenRecord`] 无 hash 字段——明文/hash 永不
/// 上页（R-M15-1 编译期锁死）。「到期」列（M54 Task 2）：`expires_at`
/// 缺省 NULL = 永久 → 渲染 `—`；TTL 行如实渲染 RFC3339 串（html_escape
/// 照旧——只读列，无新操作面）。
async fn user_tokens_page(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    if let Some(resp) = users_target_missing(&st, auth.as_deref(), &username).await {
        return resp;
    }
    let rows = match st.lt.store.list_tokens(&username).await {
        Ok(r) => r,
        Err(e) => return crate::api::error_response(e),
    };
    let mut table = String::from(
        "<h2>令牌列表</h2>\n<table class=\"fields\">\n\
         <tr><th>label</th><th>签发时间</th><th>到期</th><th>操作</th></tr>\n",
    );
    if rows.is_empty() {
        table = String::from(
            "<h2>令牌列表</h2>\n<p class=\"meta\">暂无令牌——建号/重置/登录签发后此处可见\n\
             （label 记来源：建号 \"created\"、重置 \"reset\"、登录记请求标签如 \"web\"）。</p>\n",
        );
    }
    for t in &rows {
        let revoke = format!(
            "<form class=\"inline\" method=\"post\" action=\"/ui/users/{u}/tokens/{id}/revoke\">\n\
             <button type=\"submit\" class=\"danger\">吊销</button>\n</form>\n",
            u = html_escape(&username),
            id = t.id,
        );
        // 到期：NULL = 永久 → `—`（em dash）；TTL 行如实串（转义纵深防御）
        let expires = match t.expires_at.as_deref() {
            Some(s) => html_escape(s),
            None => "—".to_string(),
        };
        table.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td>\n<td>{}</td></tr>\n",
            html_escape(&t.label),
            html_escape(&t.created_at),
            expires,
            revoke,
        ));
    }
    if !rows.is_empty() {
        table.push_str("</table>\n");
    }
    let reset = format!(
        "<h2>重置全部并换发</h2>\n\
         <form class=\"inline\" method=\"post\" action=\"/ui/users/{u}/reset-token\">\n\
         <button type=\"submit\" class=\"danger\">重置全部并换发</button>\n</form>\n\
         <p class=\"meta\">重置 = 该账号现有令牌<strong>全部失效</strong>并换发新 token\n\
         （结果页一次性显示——明文不落库；错过只能再重置）。</p>\n",
        u = html_escape(&username),
    );
    let body = format!(
        "<h1>令牌 · {u}</h1>\n<p class=\"meta\"><a href=\"/users\">← 返回账号列表</a></p>\n\
         {table}{reset}",
        u = html_escape(&username),
    );
    (
        StatusCode::OK,
        Html(page_named(
            &format!("令牌 · {username} · 灵台"),
            "tokens",
            &body,
            nav_admin_links(auth.as_deref()),
        )),
    )
        .into_response()
}

/// POST /ui/users/{u}/tokens/{id}/revoke（M50 Task 7）：吊销一枚——幂等
/// （行不存在再点 = 无操作，REST DELETE 204 同语义）；username 定域
/// （DAO `WHERE username AND id` 双键）；成功 303 PRG 回子页；审计
/// `user.token_revoked`（payload = username + id，**仅实际删行时落**——
/// REST 同款）。非数字 id 由 Path 提取器拒收 400。
async fn ui_users_token_revoke(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path((username, id)): Path<(String, i64)>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    if let Some(resp) = users_target_missing(&st, auth.as_deref(), &username).await {
        return resp;
    }
    let revoked = match st.lt.store.revoke_token(&username, id).await {
        Ok(n) => n,
        Err(e) => return crate::api::error_response(e),
    };
    if revoked > 0 {
        let actor = users_actor(auth.as_deref());
        crate::api::audit_user_event_payload(
            &st,
            crate::api::USER_EVENT_TOKEN_REVOKED,
            &actor,
            serde_json::json!({ "username": username, "id": id }),
        )
        .await;
    }
    // username 已过存在性检查——库内行必经白名单/管道校验，URL 安全
    Redirect::to(&format!("/users/{username}/tokens")).into_response()
}

/// POST /ui/users/{u}/disable：软禁用（最后超管锁死由 core 单语句判定，
/// 拒绝 → 409 横幅）；成功 303 PRG 回 /users；审计 `user.disabled`。
async fn ui_users_disable(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    if let Some(resp) = users_target_missing(&st, auth.as_deref(), &username).await {
        return resp;
    }
    let applied = match st.lt.store.disable_user_guard_last_admin(&username).await {
        Ok(b) => b,
        Err(e) => return crate::api::error_response(e),
    };
    if !applied {
        return users_page_response(
            &st,
            auth.as_deref(),
            Some((
                StatusCode::CONFLICT,
                format!(
                    "拒绝移除最后一个超管账号 {username:?}（bootstrap \"default\" 是配置身份\
                     不入 users 表，但库内至少保留一个超管行——请先创建第二个超管）"
                ),
            )),
            None,
        )
        .await;
    }
    let actor = users_actor(auth.as_deref());
    crate::api::audit_user_event(&st, crate::api::USER_EVENT_DISABLED, &actor, &username).await;
    Redirect::to("/users").into_response()
}

/// POST /ui/users/{u}/enable：恢复路径恒放行（锁死例外）；303 PRG；
/// 审计 `user.enabled`。
async fn ui_users_enable(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    if let Some(resp) = users_target_missing(&st, auth.as_deref(), &username).await {
        return resp;
    }
    if let Err(e) = st.lt.store.set_user_disabled(&username, false).await {
        return crate::api::error_response(e);
    }
    let actor = users_actor(auth.as_deref());
    crate::api::audit_user_event(&st, crate::api::USER_EVENT_ENABLED, &actor, &username).await;
    Redirect::to("/users").into_response()
}

/// POST /ui/users/{u}/delete：物理删 + scope_acl 级联清理（最后超管锁死
/// 同 disable——core 单语句判定，拒绝 → 409 横幅）；303 PRG；审计
/// `user.deleted`。
async fn ui_users_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
) -> Response {
    if crate::auth::user_management_denied(auth.as_deref()).is_some() {
        return users_forbidden_response();
    }
    if let Some(resp) = users_target_missing(&st, auth.as_deref(), &username).await {
        return resp;
    }
    let deleted = match st
        .lt
        .store
        .delete_user_cascade_guard_last_admin(&username)
        .await
    {
        Ok(b) => b,
        Err(e) => return crate::api::error_response(e),
    };
    if !deleted {
        return users_page_response(
            &st,
            auth.as_deref(),
            Some((
                StatusCode::CONFLICT,
                format!(
                    "拒绝移除最后一个超管账号 {username:?}（bootstrap \"default\" 是配置身份\
                     不入 users 表，但库内至少保留一个超管行——请先创建第二个超管）"
                ),
            )),
            None,
        )
        .await;
    }
    let actor = users_actor(auth.as_deref());
    crate::api::audit_user_event(&st, crate::api::USER_EVENT_DELETED, &actor, &username).await;
    Redirect::to("/users").into_response()
}

// ---- UI 导出（`/ui/export` 页 + `/ui/export/download` 单文件下载） ----

/// 下载端点查询串（表单 GET）：`scope` 前缀过滤（缺省全部）、
/// `with_transcripts` 真值形（"1"/"on"/"true"）、`max_chars` 截断上限
/// （缺省沿 core 24k 口径，0 = 不截断）。
#[derive(Deserialize)]
struct ExportQuery {
    scope: Option<String>,
    with_transcripts: Option<String>,
    max_chars: Option<usize>,
}

/// 导出页/下载端点的门：超管（users 页同款门——UI 是管理面，自助导出
/// 走 CLI/REST；transcripts 原文的隐私边界〔spec §12.27 A4〕在 admin
/// 视角下不扩面：admin 本就是全库管理面）。
fn export_denied(auth: Option<&AuthContext>) -> bool {
    crate::auth::user_management_denied(auth).is_some()
}

fn export_forbidden_response() -> Response {
    (
        StatusCode::FORBIDDEN,
        Html(page(
            "无权限 · 灵台",
            "<h1>403 · 需要管理员权限</h1>\n             <p>数据导出仅限超管（users 表 <code>is_admin</code> 账号，\n             或 bootstrap token 持有者）。自助导出可用 <code>lingtai export</code> CLI。</p>\n             <p><a href=\"/\">← 返回搜索</a></p>",
        )),
    )
        .into_response()
}

/// 导出选项页（零 JS 纯表单，GET 提交直达下载端点触发浏览器下载）。
async fn export_page(
    State(_st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if export_denied(auth.as_deref()) {
        return export_forbidden_response();
    }
    Html(page(
        "数据导出 · 灵台",
        &format!(
            "<h1>数据导出</h1>\n\
             <p>导出为单文件 Markdown（记忆层全状态逐条 + 可选 transcripts 原文，\n\
             逐条 frontmatter 口径与 <code>lingtai export</code> CLI 一致）。</p>\n\
             <form class=\"edit\" method=\"get\" action=\"/ui/export/download\">\n\
             <label>scope 前缀过滤（缺省全部，如 <code>personal:alice</code>）\n\
             <input type=\"text\" name=\"scope\" placeholder=\"personal:alice\"></label>\n\
             <label><input type=\"checkbox\" name=\"with_transcripts\" value=\"1\"> 追加 transcripts 原文（T0）</label>\n\
             <label>transcripts 截断上限（chars，0 = 不截断）\n\
             <input type=\"number\" name=\"max_chars\" value=\"{}\" min=\"0\"></label>\n\
             <button type=\"submit\" class=\"primary\">导出下载</button>\n\
             </form>",
            lingtai_core::export::DEFAULT_TRANSCRIPT_MAX_CHARS
        ),
    ))
    .into_response()
}

/// 下载端点：`text/markdown` 附件流式（内存拼装——管理员单次操作，库级
/// 数据量峰值可接受；流式分块优化递延）。
async fn export_download(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<ExportQuery>,
) -> Response {
    if export_denied(auth.as_deref()) {
        return export_forbidden_response();
    }
    let scope = q.scope.as_deref().filter(|s| !s.trim().is_empty());
    let with_t0 = q
        .with_transcripts
        .as_deref()
        .is_some_and(|v| matches!(v, "1" | "on" | "true" | "yes"));
    let max_chars = q
        .max_chars
        .unwrap_or(lingtai_core::export::DEFAULT_TRANSCRIPT_MAX_CHARS);

    // M62：scope 过滤参数列表形（单值 vec 同旧语义——机械适配）
    let scope_list: Option<Vec<String>> = scope.map(|s| vec![s.to_string()]);
    let mems = match st
        .lt
        .store
        .list_memories(None, None, scope_list.as_deref(), None, None, u32::MAX, 0)
        .await
    {
        Ok(m) => m,
        Err(e) => return crate::api::error_response(e),
    };
    let transcripts = if with_t0 {
        match st
            .lt
            .store
            .unprocessed_transcripts(None, u32::MAX, true)
            .await
        {
            Ok(t) => t,
            Err(e) => return crate::api::error_response(e),
        }
    } else {
        Vec::new()
    };

    let now = chrono::Utc::now();
    let mut md = format!(
        "# lingtai export\n\n\
         - generated: {}\n\
         - scope filter: {}\n\
         - memories: {} rows（全状态）\n\
         - transcripts: {} rows{}\n\n\
         ## memories\n\n",
        now.to_rfc3339(),
        scope.unwrap_or("(all)"),
        mems.len(),
        transcripts.len(),
        if with_t0 { "" } else { "（未含）" }
    );
    for m in &mems {
        // 标题行防换行破坏结构（Content-Type 是 text/markdown，无 XSS 面）
        let title = lingtai_core::export::label(m).replace(['\n', '\r'], " ");
        md.push_str(&format!(
            "### {} · {}\n\n{}\n\n---\n\n",
            m.id,
            title,
            lingtai_core::export::memory_md(m)
        ));
    }
    if with_t0 {
        md.push_str("## transcripts\n\n");
        for t in &transcripts {
            md.push_str(&format!(
                "### {} · owner={}\n\n{}\n\n---\n\n",
                t.id,
                t.owner,
                lingtai_core::export::transcript_md(t, max_chars)
            ));
        }
    }

    let filename = format!("lingtai-export-{}.md", now.format("%Y%m%d-%H%M%S"));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/markdown; charset=utf-8")
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{filename}\""),
        )
        .body(axum::body::Body::from(md))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_non_edit_reason_skips_edit_snapshots() {
        let vs = vec![
            (
                1,
                "human:hjx".into(),
                Some("edit via UI".into()),
                "t1".into(),
            ),
            (2, "dream".into(), Some("audit: 矛盾".into()), "t2".into()),
            (
                3,
                "human:ui".into(),
                Some("edit via UI".into()),
                "t3".into(),
            ),
            (
                4,
                "watch".into(),
                Some("watch upsert (file mtime 123)".into()),
                "t4".into(),
            ),
        ];
        assert_eq!(
            latest_non_edit_reason(&vs).as_deref(),
            Some("audit: 矛盾"),
            "编辑/文件同步快照跳过，取最近状态类 reason"
        );

        // 全部为编辑类 → None（展示层回退“（未记录）”）
        let edits = vec![
            (
                1,
                "human:hjx".into(),
                Some("edit via PATCH".into()),
                "t1".into(),
            ),
            (
                2,
                "watch".into(),
                Some("watch upsert (file mtime 9)".into()),
                "t2".into(),
            ),
        ];
        assert_eq!(latest_non_edit_reason(&edits), None);

        // None reason 的版本行跳过，继续向前找
        let with_none = vec![
            (
                1,
                "human:ui".into(),
                Some("ui: 标记矛盾".into()),
                "t1".into(),
            ),
            (2, "human:hjx".into(), None, "t2".into()),
        ];
        assert_eq!(
            latest_non_edit_reason(&with_none).as_deref(),
            Some("ui: 标记矛盾")
        );

        // rollback 快照含状态语义，不属编辑类
        let rollback = vec![(
            1,
            "human:hjx".into(),
            Some("rollback to version 2".into()),
            "t1".into(),
        )];
        assert_eq!(
            latest_non_edit_reason(&rollback).as_deref(),
            Some("rollback to version 2")
        );
    }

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

    // ---- M23（spec §12.19）：/graph 纯函数 ----

    #[test]
    fn graph_layout_seed_center_and_two_rings() {
        // 种子居中原点；hop1 内环 / hop2 外环半径精确；角度起点固定正上方
        let ids = ["n1", "n2", "a", "x", "y", "z"]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>();
        let hop_of = |id: &str| match id {
            "n1" | "n2" => 1u32,
            "a" => 0u32,
            _ => 2u32,
        };
        let placed = graph_layout(&ids, hop_of);
        assert_eq!(placed.len(), 6);
        let pos = |id: &str| {
            placed
                .iter()
                .find(|(p, _, _)| p == id)
                .map(|(_, x, y)| (*x, *y))
                .unwrap()
        };
        // 种子：原点
        let (x, y) = pos("a");
        assert_eq!((x, y), (0.0, 0.0));
        // 内环两节点：半径 R1、起点 -π/2（正上）与对侧
        let (x1, y1) = pos("n1");
        let (x2, y2) = pos("n2");
        assert!((x1.hypot(y1) - GRAPH_RING_R1).abs() < 1e-9);
        assert!((x2.hypot(y2) - GRAPH_RING_R1).abs() < 1e-9);
        assert!(
            (x1 - 0.0).abs() < 1e-9 && (y1 + GRAPH_RING_R1).abs() < 1e-9,
            "起点正上方"
        );
        assert!(
            (x2 - 0.0).abs() < 1e-9 && (y2 - GRAPH_RING_R1).abs() < 1e-9,
            "对侧"
        );
        // 外环三节点：半径 R2、三等分（起点正上）
        for (id, expect_deg) in [("x", -90.0), ("y", 30.0), ("z", 150.0)] {
            let (x, y) = pos(id);
            assert!((x.hypot(y) - GRAPH_RING_R2).abs() < 1e-9, "{id} 在外环");
            let deg = y.atan2(x).to_degrees();
            assert!(
                (deg - expect_deg).abs() < 1e-6,
                "{id} 角度 {deg} ≈ {expect_deg}"
            );
        }
        // 确定性：同输入同输出；输入顺序无关（环内按 id 排序布位）
        let shuffled = ["z", "n2", "a", "y", "x", "n1"]
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>();
        assert_eq!(graph_layout(&shuffled, hop_of), placed);
        assert_eq!(graph_layout(&ids, hop_of), placed);
    }

    #[test]
    fn graph_edge_style_maps_weight_monotonically() {
        let (w_hi, o_hi) = edge_style(1.0);
        let (w_lo, o_lo) = edge_style(0.25);
        assert_eq!(w_hi, 4.0);
        assert_eq!(o_hi, 0.9);
        assert_eq!(w_lo, 1.75);
        assert!((o_lo - 0.4125).abs() < 1e-12);
        // 域外钳制（weight 库内恒 (0,1]——钳制是防御面）
        assert_eq!(edge_style(7.5), (w_hi, o_hi));
        assert_eq!(edge_style(-1.0), edge_style(0.0));
        // 单调：weight 越大线越粗、越深
        assert!(w_lo < w_hi && o_lo < o_hi);
    }

    #[test]
    fn svg_escape_covers_xml_context() {
        // XML 文本/属性两上下文的注入面：& < > " ' 全转义（' 走数字引用，
        // XML 合法——复用 html_escape 的五字符集，见 svg_escape 文档）
        assert_eq!(svg_escape(""), "");
        assert_eq!(svg_escape("plain 中文 · 灵台"), "plain 中文 · 灵台");
        assert_eq!(
            svg_escape("<script>alert(\"x\")</script>"),
            "&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;"
        );
        assert_eq!(svg_escape("a&b'c\"d<e>f"), "a&amp;b&#39;c&quot;d&lt;e&gt;f");
    }

    #[test]
    fn graph_hops_bfs_within_two() {
        let e = |a: &str, b: &str, w: f64| GraphEdge {
            src_id: a.to_string(),
            dst_id: b.to_string(),
            weight: w,
            reason: "r".into(),
        };
        // 链 seed–a–b + 环 a–c：
        let edges = vec![e("seed", "a", 1.0), e("a", "b", 0.5), e("a", "c", 0.5)];
        let hops = graph_hops("seed", &edges);
        assert_eq!(hops.get("seed"), Some(&0));
        assert_eq!(hops.get("a"), Some(&1));
        assert_eq!(hops.get("b"), Some(&2));
        assert_eq!(hops.get("c"), Some(&2));
        assert!(!hops.contains_key("unrelated"), "域外节点不进表");
        // 无边种子：只有自身
        let hops = graph_hops("seed", &[]);
        assert_eq!(hops.get("seed"), Some(&0));
        assert_eq!(hops.len(), 1);
    }

    #[test]
    fn graph_title_truncates_on_char_boundary() {
        assert_eq!(truncate_chars("短标题", 12), "短标题");
        let long = "乙邻居超长标题需要截断处理才行";
        // take(9)：乙邻居超长标题需要（9 字符）+ …
        assert_eq!(truncate_chars(long, 9), "乙邻居超长标题需要…");
        assert_eq!(truncate_chars(long, 12), "乙邻居超长标题需要截断处…");
        assert_eq!(truncate_chars("", 12), "");
    }

    #[test]
    fn graph_urlencode_keeps_unreserved() {
        assert_eq!(urlencode("01ABZZ0"), "01ABZZ0");
        assert_eq!(urlencode("a b"), "a%20b");
        assert_eq!(urlencode("a&b=c?d#e"), "a%26b%3Dc%3Fd%23e");
        assert_eq!(urlencode("中"), "%E4%B8%AD");
        assert_eq!(urlencode("-_.~"), "-_.~");
    }
}
