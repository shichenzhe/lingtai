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
use axum::extract::{Extension, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use lingtai_core::backend::Role;
use lingtai_core::graph::{GraphEdge, GraphNode, SubGraph};
use lingtai_core::i18n::Lang;
use lingtai_core::model::Memory;
use serde::Deserialize;

use crate::AppState;
use crate::auth::{AuthContext, Denial, ScopeGuard};

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        // 2026-12-01 静态前端全量铺开 + 旧 Rust 版页面退役：静态版已
        // 覆盖的 /memories 等十入口与 /ui/* 表单面全数摘线（数据面
        // 恒走 REST）；保留面 = 静态资产/泛型入口 + /graph 图谱页 +
        // /ui/export 导出页（静态版未覆盖的两页）
        .route("/", get(|| async { Redirect::to("/app/search") }))
        // 2026-11-30 起记忆浏览页：scope 三层命名空间视图（personal/
        // project/team）+ type/status 筛选 + offset 分页（零 JS）——
        // 数据面与 REST /api/memories 同口径（行级可见谓词 SQL 下推）
        // 样式/静态资源（2026-12-01：外置 static/，磁盘直读优先免编译
        // 迭代——见 ui_static_asset 文档）+ 静态前端试点入口
        .route("/static/{*path}", get(ui_static_asset))
        .route("/app/{*path}", get(app_page))
        // M50 Task 7（spec §3）：令牌管理子页（超管门；label/created_at
        // 列表 + 行级吊销 + 重置换发表单）
        // M44 Task 6（spec Part C，R-M44-5）：项目归属管理页 + 写路径
        // M48 Task 8（spec §5）：团队成员名册 + 档位管理页 + 写路径（与
        // /acl、/project-team 同位挂法）
        // 2026-11-30 起 transcript 下钻页：从详情页 sources 的 `lt:t:`
        // 指针进——双语义（指针解析/行 id 直读）与 REST 同口径，owner
        // 恒取请求者身份（UI 不收 owner 参数）
        // 2026-11-30 起交接单 UI 面（M46 REST 八路由的 UI 皮）：列表/
        // 详情 + 五状态转移（accept/done/cancel/redirect/decline）——
        // 门与动作语义照搬 REST（handoff_action_ctx 单点复用），303 PRG
        // 2026-12-01 起交接单后续两块管理闭环：webhooks 订阅管理页
        // （M64 五路由 UI 皮，secret 一次性显示沿 token 先例）+ 矛盾
        // 人工裁决队列（M86 A3 resolve 的 UI 面，review 页第四段）
        // 2026-12-01 第二批：transcripts 会话底账列表/检索页（M53 面）
        // + 实体清单/邻域页（M89 面，清单行直达实体邻域 SVG/表）
        .route("/graph/entities", get(entities_page))
        // M23（spec §12.19，R-M23-4）：SVG 邻域页（additive——既有路由零触碰）
        .route("/graph", get(graph_page))
        // M50 Task 7（spec §3）：设/撤超管表单 + 令牌行级吊销（均超管门，
        // 对称 ui_users_disable 先例；set-admin 与 REST PATCH 同 DAO 同审计）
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
/// scope 与所需角色，所有动态文本经 [`html_escape`]。文案键化（M97），
/// zh 表条目 = 原文逐字——zh 渲染零漂移。
fn ui_forbidden(d: &Denial, lang: Lang) -> Response {
    let needed = d.needed.as_str();
    (
        StatusCode::FORBIDDEN,
        // M97 终审 F-1：壳语言随请求（原 page() 硬编码 zh 壳嵌英文正文，
        // auth.rs login_page 同款 page_named 直传 lang 形态）。
        Html(page_named(
            lang,
            &crate::i18n::ui_t(lang, "err.forbidden.title"),
            "",
            &format!(
                "<h1>{}</h1>\n\
                 <p>{}</p>\n\
                 <p><a href=\"/\">{}</a></p>",
                crate::i18n::ui_tf(lang, "err.forbidden.h1", &[("role", needed)],),
                crate::i18n::ui_tf(
                    lang,
                    "err.forbidden.p",
                    &[("role", needed), ("scope", &html_escape(&d.scope))],
                ),
                crate::i18n::ui_t(lang, "nav.back_search"),
            ),
            false,
        )),
    )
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
    headers: axum::http::HeaderMap,
) -> Response {
    let lang = crate::i18n::header_lang(&headers);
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
        return ui_forbidden(&d, lang);
    }

    // 邻域视图：seed 在场（空串视同缺省 → 清单）
    let Some(seed) = p.seed.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return entities_list_page(&st, &guard, &scope, acl_link, lang).await;
    };
    let hops = match crate::api::resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => return graph_bad_request_page(&msg, acl_link, lang),
    };
    let sub = match st.lt.entity_neighborhood(seed, &scope, hops).await {
        // 双 miss（canonical + 别名）→ 404 页（判定源在 core，R-M89-3）
        Ok(Some(sub)) => sub,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Html(page_named(
                    lang,
                    &crate::i18n::ui_t(lang, "err.notfound.title"),
                    "graph",
                    &format!(
                        "<h1>{}</h1>\n<p>{}</p>\n\
                         <p><a href=\"/graph/entities?scope={}\">{}</a></p>",
                        crate::i18n::ui_t(lang, "graph.entity.notfound.h1"),
                        crate::i18n::ui_tf(
                            lang,
                            "graph.entity.notfound.p",
                            &[
                                ("scope", &html_escape(&scope)),
                                ("seed", &html_escape(seed)),
                            ]
                        ),
                        urlencode(&scope),
                        crate::i18n::ui_t(lang, "graph.entity.back_list"),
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
    let mut nodes_t = format!(
        "<table class=\"fields\">\n<tr><th>{}</th><th>{}</th><th>{}</th></tr>\n",
        crate::i18n::ui_t(lang, "graph.entity.th.entity"),
        crate::i18n::ui_t(lang, "graph.entity.th.type"),
        crate::i18n::ui_t(lang, "graph.entity.th.degree"),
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
    let mut edges_t = format!(
        "<table class=\"fields\">\n<tr><th>{}</th><th>{}</th><th>{}</th>\
         <th>{}</th></tr>\n",
        crate::i18n::ui_t(lang, "graph.entity.th.src"),
        crate::i18n::ui_t(lang, "graph.entity.th.predicate"),
        crate::i18n::ui_t(lang, "graph.entity.th.dst"),
        crate::i18n::ui_t(lang, "graph.entity.th.srcmem"),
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
        "<h1>{}</h1>\n\
         <p class=\"meta\">{}</p>\n\
         <h2>{}</h2>\n{nodes_t}\n\
         <h2>{}</h2>\n{edges_t}\n",
        crate::i18n::ui_t(lang, "graph.entity.nbr.h1"),
        crate::i18n::ui_tf(
            lang,
            "graph.entity.nbr.meta",
            &[
                ("seed", &html_escape(seed)),
                ("scope", &html_escape(&scope)),
                ("other_href", &format!("{seed_url}&hops={other}")),
                ("other", &other.to_string()),
                (
                    "list_href",
                    &format!("/graph/entities?scope={}", urlencode(&scope)),
                ),
            ]
        ),
        crate::i18n::ui_tf(
            lang,
            "graph.entity.nbr.nodes_h2",
            &[("hops", &hops.to_string())]
        ),
        crate::i18n::ui_t(lang, "graph.entity.nbr.edges_h2"),
    );
    Html(page_named(
        lang,
        &crate::i18n::ui_t(lang, "graph.entity.nbr.title"),
        "graph",
        &body,
        acl_link,
    ))
    .into_response()
}

/// 实体清单正文（scope 维度全清单 + scope 快捷胶囊 + 自由输入切换）。
/// `guard` 仅用于普通用户的 scope 快捷胶囊裁剪（scope_view 之外的
/// project/team 胶囊对不可见者无意义——点击即 403，干脆不展示）。
async fn entities_list_page(
    st: &Arc<AppState>,
    guard: &ScopeGuard,
    scope: &str,
    acl_link: bool,
    lang: Lang,
) -> Response {
    let entities = match st.lt.store.entities_for(scope, None).await {
        Ok(e) => e,
        Err(e) => return crate::api::error_response(e),
    };
    let list_html = if entities.is_empty() {
        format!(
            "<p class=\"meta\">{}</p>",
            crate::i18n::ui_t(lang, "graph.entity.empty")
        )
    } else {
        let mut t = format!(
            "<table class=\"fields\">\n<tr><th>{}</th><th>{}</th><th>{}</th></tr>\n",
            crate::i18n::ui_t(lang, "graph.entity.th.name"),
            crate::i18n::ui_t(lang, "graph.entity.th.type"),
            crate::i18n::ui_t(lang, "graph.entity.th.created"),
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
         <label>{} <input type=\"text\" name=\"scope\" value=\"{}\" placeholder=\"personal:default\"></label>\n\
         <button type=\"submit\" class=\"primary\">{}</button></form>",
        crate::i18n::ui_t(lang, "graph.entity.scope_label"),
        html_escape(scope),
        crate::i18n::ui_t(lang, "graph.entity.switch"),
    );
    let body = format!(
        "<h1>{}</h1>\n{scope_views}\n{scope_form}\n\
         <p class=\"meta\">{}</p>\n{list_html}\n",
        crate::i18n::ui_t(lang, "graph.entity.list.h1"),
        crate::i18n::ui_tf(
            lang,
            "graph.entity.list.meta",
            &[
                ("scope", &html_escape(scope)),
                ("count", &entities.len().to_string())
            ]
        ),
    );
    Html(page_named(
        lang,
        &crate::i18n::ui_t(lang, "graph.entity.list.title"),
        "graph",
        &body,
        acl_link,
    ))
    .into_response()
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
/// app.css 的编译期内嵌兜底副本（安装形态单二进制离开源码树时的最后
/// 退路；dev/源码树形态优先磁盘直读——改样式零编译零重启，见
/// [`ui_static_asset`]）。样式本体已外置 `static/app.css`（2026-12-01
/// 第三批收尾：UI 迭代解绑 Rust 编译）。
const STYLE_EMBEDDED: &str = include_str!("../static/app.css");

/// 静态资源根（编译期烤进的源码树绝对路径；磁盘直读的 dev 优先形态）。
const STATIC_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/static");

/// GET /static/{*path}：静态资源泛型服务（css/js/html，试点静态前端
/// [`static/html`] 的基建）。**磁盘直读优先**（源码树绝对路径 → CWD
/// 相对），`app.css` 缺文件回退 [`STYLE_EMBEDDED`]（安装形态单二进制
/// 兜底——仅样式有内嵌副本，试点期其余资源 404）。防穿越（M82 同款
/// 姿势）：拒绝 `..` 分量与空段，段字符白名单外的直接 404；content-type
/// 按扩展名映射。dev 改任意静态文件保存即生效（浏览器强刷），零编译
/// 零重启；`no-cache` 保迭代正确性。
async fn ui_static_asset(Path(path): Path<String>) -> Response {
    // 防穿越：逐段白名单（字母数字与 . _ -），拒绝 `..` 与空段
    for seg in path.split('/') {
        if seg.is_empty()
            || seg == ".."
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return (StatusCode::NOT_FOUND, "not found".to_string()).into_response();
        }
    }
    let disk = std::fs::read(format!("{STATIC_ROOT}/{path}"))
        .or_else(|_| std::fs::read(format!("static/{path}")));
    let body: Vec<u8> = match disk {
        Ok(b) => b,
        Err(_) if path == "app.css" => STYLE_EMBEDDED.as_bytes().to_vec(),
        Err(_) => {
            return (StatusCode::NOT_FOUND, "not found".to_string()).into_response();
        }
    };
    let ct = match path.rsplit('.').next() {
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    ([("cache-control", "no-cache"), ("content-type", ct)], body).into_response()
}

/// GET /app/{*path}：静态前端页面入口（磁盘直读 static/html/<path>，
/// 免编译迭代；缺文件 404——试点期不内嵌）。数据面全走既有 REST
/// （cookie/Bearer/X-Lingtai-Token 三通道等价，same-origin fetch 自动
/// 携带 cookie——已登录无缝，401 由前端跳 /login）。
/// M97 起 html 壳页做服务端语言替换（lang != zh 时）：`<html lang>`
/// 属性 + `<title>` 换译（磁盘文件不动，按 zh 原文小表匹配）+ login 页
/// 表单文案标记替换（Task 5，见 [`LOGIN_SWAP`]）；zh 路径
/// **字节级不变**，非 html 扩展名直通。
async fn app_page(Path(path): Path<String>, headers: axum::http::HeaderMap) -> Response {
    // 防穿越与合法页名（白名单段——与 ui_static_asset 同口径）
    for seg in path.split('/') {
        if seg.is_empty()
            || seg == ".."
            || !seg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return (StatusCode::NOT_FOUND, "not found".to_string()).into_response();
        }
    }
    // 无扩展名路径自动补 .html（/app/teams → html/teams.html——入口
    // 用干净 URL；带 .html 的显式形态同样放行）
    let candidates = if path.ends_with(".html") {
        vec![path]
    } else {
        vec![format!("{path}.html"), path]
    };
    for p in &candidates {
        if let Ok(b) = std::fs::read(format!("{STATIC_ROOT}/html/{p}"))
            .or_else(|_| std::fs::read(format!("static/html/{p}")))
        {
            let lang = crate::i18n::header_lang(&headers);
            let body = if lang != Lang::Zh && p.ends_with(".html") {
                let page = p.strip_suffix(".html").unwrap_or(p);
                localize_shell(&b, lang, page)
            } else {
                b
            };
            return (
                [("cache-control", "no-cache")],
                [(axum::http::header::CONTENT_TYPE, "text/html; charset=utf-8")],
                body,
            )
                .into_response();
        }
    }
    (StatusCode::NOT_FOUND, "not found".to_string()).into_response()
}

/// 壳页服务端语言替换（M97，仅 en 等 zh 之外语言调用；`page` = 去扩展名
/// 页名）：`<html lang="zh"` 前缀换语（保留标签其余属性，如
/// data-bs-theme）+ `<title>` 内文按 zh 原文小表换译 + login 页的表单
/// 文案标记替换（[`LOGIN_SWAP`]——登录页是零 JS 表单，无客户端字典
/// 可依，服务端换译是唯一通路）。其余页内容文案不走这里（i18n.js 客户端
/// 字典的分工面）。
fn localize_shell(b: &[u8], lang: Lang, page: &str) -> Vec<u8> {
    let mut body = String::from_utf8_lossy(b).to_string();
    body = body.replace(
        "<html lang=\"zh\"",
        &format!("<html lang=\"{}\"", lang.as_str()),
    );
    if let Some(k) = title_text(&body).and_then(shell_title_key) {
        body = replace_title(&body, &crate::i18n::ui_t(lang, k));
    }
    if page == "login" {
        for (marker, key) in LOGIN_SWAP {
            body = body.replace(marker, &crate::i18n::ui_t(lang, key));
        }
    }
    body.into_bytes()
}

/// login 静态页表单文案标记替换表（M97 Task 5）：(原文标记, 字典键)——
/// 标记是 login.html 源里的**含锚定标签整段原文**（防裸文本子串误伤），
/// 换译值单源取自 `locales/ui.yml` 对应键（en 值与 yml en 字段恒一致——
/// 不是镜像而是同一次取值；zh 字段须与标记逐字相等，由
/// `login_swap_table_dict_consistency` 单测锁）。title 不在本表（走上方
/// [`shell_title_key`] 通用机制——`shell.title.login`）。静态页改版动到
/// 这些标记时须同步本表与 yml（单测的源文件包含性断言会红）。
const LOGIN_SWAP: &[(&str, &str)] = &[
    ("</svg>灵台</div>", "login.brand"),
    ("<h1>登录</h1>", "login.h1"),
    ("<label>用户名</label>", "login.username"),
    ("<label>密码</label>", "login.password"),
    (">登 录</button>", "login.submit"),
];

/// 壳页 `<title>` zh 原文 → 字典键（15 条：11 入口页 + 4 detail 页；
/// grep static/html 实际清单枚举——新增壳页须同步补行）。
fn shell_title_key(zh_title: &str) -> Option<&'static str> {
    Some(match zh_title {
        "搜索 · 灵台" => "shell.title.search",
        "记忆库 · 灵台" => "shell.title.memories",
        "会话底账 · 灵台" => "shell.title.transcripts",
        "交接单 · 灵台" => "shell.title.handoffs",
        "审核队列 · 灵台" => "shell.title.review",
        "统计 · 灵台" => "shell.title.stats",
        "用户 · 灵台" => "shell.title.users",
        "scope ACL · 灵台" => "shell.title.acl",
        "团队·项目 · 灵台" => "shell.title.teams",
        "Webhooks · 灵台" => "shell.title.webhooks",
        "登录 · 灵台" => "shell.title.login",
        "记忆详情 · 灵台" => "shell.title.memories_detail",
        "会话详情 · 灵台" => "shell.title.transcripts_detail",
        "交接单详情 · 灵台" => "shell.title.handoffs_detail",
        "用户详情 · 灵台" => "shell.title.users_detail",
        _ => return None,
    })
}

/// 提取首个 `<title>…</title>` 内文（壳页换译定位；缺失返回 None）。
fn title_text(body: &str) -> Option<&str> {
    let start = body.find("<title>")? + "<title>".len();
    let end = body[start..].find("</title>").map(|i| start + i)?;
    Some(&body[start..end])
}

/// 整段替换 `<title>…</title>` 内文（定位失败原样返回——防御面）。
fn replace_title(body: &str, new_title: &str) -> String {
    if let (Some(start), Some(end)) = (body.find("<title>"), body.find("</title>")) {
        let inner_start = start + "<title>".len();
        if inner_start <= end {
            return format!("{}{}{}", &body[..inner_start], new_title, &body[end..]);
        }
    }
    body.to_string()
}

/// 页面骨架（zh 固定形态）：现仅 oauth 授权页使用（golden 零漂移契约
/// 优先）；M97 Task 5 起登录提示页、M97 终审 F-1 起图谱 403/导出两页
/// 均改走 [`page_named`] 直传 lang——zh 路径输出与本形态逐字节等值。
pub(crate) fn page(title: &str, body: &str) -> String {
    page_named(Lang::Zh, title, "", body, false)
}

/// 容器宽档：数据密集页用宽容器（`main.wide`，76rem），阅读页（登录
/// 提示/导出表单/错误页）缺省适中行宽（52rem）。2026-12-01 静态前端
/// 转型后 Rust 保留页仅图谱系（`graph`——邻域/实体清单同族共名）。
fn wide_page(name: &str) -> bool {
    name == "graph"
}

/// 页面骨架（完整形态）：`name` 生成 `body class="page-{name}"`（导航
/// 当前页高亮的纯 CSS 锚点，零 JS）并决定容器宽档（见 [`wide_page`]）；
/// `admin_nav` 时顶部导航附 `/acl` 治理、`/users` 账号管理、
/// `/teams` 团队·项目合并管理（成员/归属/档位一页三源）与
/// `/webhooks` 链接组（取值见 [`nav_admin_links`]——超管或无鉴权信任态）。
pub(crate) fn page_named(
    lang: Lang,
    title: &str,
    name: &str,
    body: &str,
    admin_nav: bool,
) -> String {
    let admin = if admin_nav {
        format!(
            "<span class=\"admin\"><a href=\"/app/acl\">ACL</a><a href=\"/app/users\">{}</a>\
             <a href=\"/app/teams\">{}</a><a href=\"/app/webhooks\">Webhooks</a></span>",
            crate::i18n::ui_t(lang, "nav.users"),
            crate::i18n::ui_t(lang, "nav.teams_projects"),
        )
    } else {
        String::new()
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
        "<!doctype html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<title>{}</title>\n<link rel=\"stylesheet\" href=\"/static/app.css\">\n</head>\n<body{body_class}>\n\
<header class=\"site-header\"><nav class=\"top\"><a class=\"brand\" href=\"/app/search\">{}</a>\
<a href=\"/app/search\">{}</a><a href=\"/app/memories\">{}</a><a href=\"/app/transcripts\">{}</a><a href=\"/app/review\">{}</a><a href=\"/app/handoffs\">{}</a><a href=\"/app/stats\">{}</a>{admin}</nav></header>\n\
{main_open}\n{}\n</main>\n</body>\n</html>\n",
        lang.as_str(),
        html_escape(title),
        crate::i18n::ui_t(lang, "nav.brand"),
        crate::i18n::ui_t(lang, "nav.search"),
        crate::i18n::ui_t(lang, "nav.memories"),
        crate::i18n::ui_t(lang, "nav.transcripts"),
        crate::i18n::ui_t(lang, "nav.review"),
        crate::i18n::ui_t(lang, "nav.handoffs"),
        crate::i18n::ui_t(lang, "nav.stats"),
        body
    )
}

/// 无标题时取正文首行做展示摘要（按字符截断，避免 panic）。
fn excerpt(body: &str) -> String {
    let first_line = body.lines().next().unwrap_or("").trim();
    first_line.chars().take(60).collect()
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
    headers: axum::http::HeaderMap,
) -> Response {
    let lang = crate::i18n::header_lang(&headers);
    let acl_link = nav_admin_links(auth.as_deref());
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let Some(seed) = p.seed.filter(|s| !s.is_empty()) else {
        return graph_prompt_page(acl_link, lang);
    };
    let hops = match crate::api::resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => return graph_bad_request_page(&msg, acl_link, lang),
    };
    // 种子存在性（R-M23-9）+ 种子本体 reader 门（本页渲染种子内容）
    let m = match st.lt.get(&seed).await {
        Ok(Some(m)) => m,
        Ok(None) => return not_found_response(acl_link, lang),
        Err(e) => return crate::api::error_response(e),
    };
    if let Some(d) = guard.denied(&m.scope, Role::Reader) {
        return ui_forbidden(&d, lang);
    }
    // scope 归一 + Reader 门（index_view / /api/graph 同款）
    let scope_param = p.scope.clone();
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return ui_forbidden(&d, lang);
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
            graph_neighborhood_page(
                &m,
                &sub,
                hops,
                &scope,
                scope_param.as_deref(),
                acl_link,
                lang,
            )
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
    lang: Lang,
) -> Response {
    let seed_node = GraphNode {
        id: m.id.clone(),
        title: m.title.clone(),
        scope: m.scope.clone(),
        type_: m.type_.as_str().to_string(),
        status: m.status.as_str().to_string(),
    };
    let svg = graph_svg(&seed_node, sub, hops, scope_param, lang);
    let title = m.title.clone().unwrap_or_else(|| excerpt(&m.body));
    let empty_note = if sub.edges.is_empty() {
        format!(
            "<p class=\"meta\">{}</p>\n",
            crate::i18n::ui_t(lang, "graph.nbr.empty")
        )
    } else {
        String::new()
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
        "<h1>{}</h1>\n\
         <p class=\"meta\">{}</p>\n{empty_note}{svg}",
        crate::i18n::ui_t(lang, "graph.nbr.h1"),
        crate::i18n::ui_tf(
            lang,
            "graph.nbr.meta",
            &[
                ("mem_href", &format!("/memories/{}", html_escape(&m.id))),
                ("title", &html_escape(&title)),
                ("scope", &html_escape(scope)),
                ("l1", &html_escape(&link(hops))),
                ("l2", &html_escape(&link(other))),
                ("hops", &hops.to_string()),
                ("other", &other.to_string()),
            ]
        ),
    );
    (
        StatusCode::OK,
        Html(page_named(
            lang,
            &crate::i18n::ui_t(lang, "graph.nbr.title"),
            "graph",
            &body,
            acl_link,
        )),
    )
        .into_response()
}

/// 缺 seed 引导页（200）：说明 + 零 JS GET 表单（action=/graph）。
fn graph_prompt_page(acl_link: bool, lang: Lang) -> Response {
    let body = format!(
        "<h1>{}</h1>\n\
        <p class=\"meta\">{}</p>\n\
        <form method=\"get\" action=\"/graph\">\n\
        <input type=\"search\" name=\"seed\" placeholder=\"{}\">\n\
        <button type=\"submit\">{}</button>\n</form>\n\
        <h2>{}</h2>\n\
        <p class=\"meta\">{}</p>\n",
        crate::i18n::ui_t(lang, "graph.nbr.h1"),
        crate::i18n::ui_t(lang, "graph.prompt.p"),
        crate::i18n::ui_t(lang, "graph.prompt.placeholder"),
        crate::i18n::ui_t(lang, "graph.prompt.submit"),
        crate::i18n::ui_t(lang, "graph.prompt.entities_h2"),
        crate::i18n::ui_t(lang, "graph.prompt.entities_p"),
    );
    (
        StatusCode::OK,
        Html(page_named(
            lang,
            &crate::i18n::ui_t(lang, "graph.nbr.title"),
            "graph",
            &body,
            acl_link,
        )),
    )
        .into_response()
}

/// /graph 参数错误页（400 HTML，文案经 [`html_escape`]）。
fn graph_bad_request_page(msg: &str, acl_link: bool, lang: Lang) -> Response {
    let body = format!(
        "<h1>{}</h1>\n<p class=\"error\">{}</p>\n\
         <p><a href=\"/\">{}</a></p>\n",
        crate::i18n::ui_t(lang, "err.badrequest.h1"),
        html_escape(msg),
        crate::i18n::ui_t(lang, "nav.back_search"),
    );
    (
        StatusCode::BAD_REQUEST,
        Html(page_named(
            lang,
            &crate::i18n::ui_t(lang, "err.badrequest.title"),
            "graph",
            &body,
            acl_link,
        )),
    )
        .into_response()
}

/// 邻域 SVG（服务端渲染，零 JS）：环参考线（虚线）→ 边（先画，节点框
/// 盖线端；`<title>` 悬停给 reason）→ 节点（圆角矩形 + 截断标题 +
/// href 新种子链接；`data-hop` 层级标记兼作确定性测试锚）。所有用户
/// 文本（标题/scope/reason/状态）经 [`svg_escape`]。着色走
/// `currentColor` + 不透明度——随页面明暗主题自适应。
fn graph_svg(
    seed: &GraphNode,
    sub: &SubGraph,
    hops: u32,
    scope_param: Option<&str>,
    lang: Lang,
) -> String {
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

    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"-340 -300 680 600\" \
         role=\"img\" aria-label=\"{}\" style=\"max-width:100%;height:auto\">\n",
        crate::i18n::ui_t(lang, "graph.svg.aria")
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

/// 通用 404 详情页（原 M1 记忆详情 404，现服务导出等保留页）。
fn not_found_response(acl_link: bool, lang: Lang) -> Response {
    (
        StatusCode::NOT_FOUND,
        Html(page_named(
            lang,
            &crate::i18n::ui_t(lang, "err.notfound.title"),
            "detail",
            &format!(
                "<h1>{}</h1>\n<p><a href=\"/\">{}</a></p>",
                crate::i18n::ui_t(lang, "err.notfound.mem_h1"),
                crate::i18n::ui_t(lang, "nav.back_search"),
            ),
            acl_link,
        )),
    )
        .into_response()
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

fn export_forbidden_response(lang: Lang) -> Response {
    (
        StatusCode::FORBIDDEN,
        // M97 终审 F-1：壳语言随请求（同 ui_forbidden 形态）。
        Html(page_named(
            lang,
            &crate::i18n::ui_t(lang, "err.forbidden.title"),
            "",
            &format!(
                "<h1>{}</h1>\n             <p>{}</p>\n             <p><a href=\"/\">{}</a></p>",
                crate::i18n::ui_t(lang, "err.export.denied_h1"),
                crate::i18n::ui_t(lang, "err.export.denied_p"),
                crate::i18n::ui_t(lang, "nav.back_search"),
            ),
            false,
        )),
    )
        .into_response()
}

/// 导出选项页（零 JS 纯表单，GET 提交直达下载端点触发浏览器下载）。
async fn export_page(
    State(_st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: axum::http::HeaderMap,
) -> Response {
    let lang = crate::i18n::header_lang(&headers);
    if export_denied(auth.as_deref()) {
        return export_forbidden_response(lang);
    }
    // M97 终审 F-1：壳语言随请求（同 ui_forbidden 形态）。
    Html(page_named(
        lang,
        &crate::i18n::ui_t(lang, "export.title"),
        "",
        &format!(
            "<h1>{}</h1>\n\
             <p>{}</p>\n\
             <form class=\"edit\" method=\"get\" action=\"/ui/export/download\">\n\
             <label>{}\n\
             <input type=\"text\" name=\"scope\" placeholder=\"personal:alice\"></label>\n\
             <label><input type=\"checkbox\" name=\"with_transcripts\" value=\"1\"> {}</label>\n\
             <label>{}\n\
             <input type=\"number\" name=\"max_chars\" value=\"{}\" min=\"0\"></label>\n\
             <button type=\"submit\" class=\"primary\">{}</button>\n\
             </form>",
            crate::i18n::ui_t(lang, "export.h1"),
            crate::i18n::ui_t(lang, "export.intro"),
            crate::i18n::ui_t(lang, "export.scope_label"),
            crate::i18n::ui_t(lang, "export.t0_label"),
            crate::i18n::ui_t(lang, "export.max_label"),
            lingtai_core::export::DEFAULT_TRANSCRIPT_MAX_CHARS,
            crate::i18n::ui_t(lang, "export.submit"),
        ),
        false,
    ))
    .into_response()
}

/// 下载端点：`text/markdown` 附件流式（内存拼装——管理员单次操作，库级
/// 数据量峰值可接受；流式分块优化递延）。
async fn export_download(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<ExportQuery>,
    headers: axum::http::HeaderMap,
) -> Response {
    let lang = crate::i18n::header_lang(&headers);
    if export_denied(auth.as_deref()) {
        return export_forbidden_response(lang);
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

    // ---- M97 Task 5：login 页标记替换表 ↔ 字典 ↔ 源文件三方一致性 ----

    /// LOGIN_SWAP 每对：① 字典 zh 字段值与原文标记逐字相等（zh 零漂移的
    /// 字典面保证——zh 路径不进替换，但守卫标记本身别漂）；② login.html
    /// 源文件确实含该标记（静态页改版动到标记时此处先红，替换不会静默
    /// 扑空）；③ en 值含换译后文本非空（缺译回落 zh 会撞 ① 的标记形态
    /// 之外——en 取值单源 yml，双字段守卫在 i18n.rs）。
    #[test]
    fn login_swap_table_dict_consistency() {
        let src = std::fs::read_to_string("static/html/login.html").expect("login.html readable");
        for (marker, key) in LOGIN_SWAP {
            assert_eq!(
                crate::i18n::ui_t(Lang::Zh, key),
                *marker,
                "{key} 的 zh 字段应与原文标记逐字一致"
            );
            assert!(
                src.contains(marker),
                "login.html 应含原文标记 {marker:?}（静态页改版须同步 LOGIN_SWAP 与 ui.yml）"
            );
            let en = crate::i18n::ui_t(Lang::En, key);
            assert!(
                !en.is_empty() && en != *marker,
                "{key} 的 en 值应在场：{en:?}"
            );
        }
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
