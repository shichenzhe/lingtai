//! REST API（前缀 `/api`）：search / memories get+add+list+patch / 审核
//! （status 翻转 / versions / rollback）/ capture / index / embed-backfill /
//! upsert-by-source（`memory import` 落点；服务端 mtime 终审仲裁）。
//!
//! 写路径（add/capture）复用 `AppState.mcp.backend`（DirectBackend，
//! 与 MCP 工具同一行为：默认 scope 回填、校验；add 成功后内联嵌入，
//! 失败仅 warn 不阻断）；
//! capture 的 kind="transcript" 分流按 (owner, machine, session_id) upsert
//! （upsert 键含 owner——owner = 呈递 token 解析出的用户名，未鉴权/
//! 单 token 恒 "default"，请求体 owner 字段忽略）——同 owner 同
//! 会话重传全量只留最新一行（服务端去重），其余 kind 落 events 不变
//! （actor 参数化：有身份记 `human:<user>`，无鉴权沿用 "agent"）；
//! search 走 `Lingtai::hybrid_search`（向量召回 + RRF + 条件 rerank；
//! 未配置 embedder 时等价 BM25，wire 不变），index 需要 limit/max_lines
//! 精确控制，直连 `Lingtai`；
//! 审核/版本端点（PATCH/status/rollback/versions/list）走 `Lingtai` 门面
//! （状态变更同步索引）。
//! store 数据面经 async trait（阻塞池桥接在 SQLite 实现内部），
//! 处理器直接 await。
//! `/api/acl` 管理端点（GET 列表 / PUT 落行 / DELETE 删行，
//! 仅超管——见 [`crate::auth::acl_management_denied`]）。
//! **全 handler 按 scope×角色矩阵执行**（[`crate::auth::ScopeGuard`]
//! ——每请求一次 ACL 快照；无鉴权模式恒放行 = 现状零漂移）。矩阵：
//! 读（get/versions/按 scope 的列表/检索/索引）= reader；写（add/PATCH/
//! upsert-by-source）= writer；裁决（status/rollback）= admin；无 scope
//! 参数的跨库列表/检索走**行级可见谓词**（普通用户：
//! `(非 personal) ∪ (personal:<me>) ∪ (显式行)`——列表 SQL 下推 / 检索
//! 融合后内存版，两版语义一致；超管/无鉴权零漂移）；stats 仍为已认证
//! 全局门（聚合口径，README 治理节注明）；
//! capture/embed-backfill（无 scope 的系统级写）= 本人 `personal:<user>`
//! 的 writer。actor 审计：有身份模式 versions/events 记
//! `human:<user>`，`x-lingtai-actor` 头仅在无鉴权模式生效。
//! `GET /api/l0`（会话摘要，[`crate::session_summary`]）——已认证全局门
//! （stats 同款 reader+）；数据面按请求者身份（owner）过滤
//! ——本人的最近会话窗口，见 [`crate::session_summary`] 模块注释。
//! （spec §A4-1）`GET /api/transcripts/{id}` T0 回溯读端点——
//! `:id` 双语义（ULID 行 id 直读 / URL 编码 `lt:t:` 指针串经
//! [`resolve_pointer`] 展示语义解析），owner 门沿身份链口径（他人行
//! 404 与无行同义；指针路径 `?owner=` 必须 == 请求者本人）。transcript
//! **原文未脱敏**——本人租户限制是安全边界（spec §A4 边界）。
//! `/api/users` 账号管理六端点（GET 列表 / POST 建号（201 + token
//! 一次性返回）/ reset-token / disable / enable / DELETE（物理删 + scope_acl
//! 级联清理）——仅超管（[`crate::auth::user_management_denied`]，无鉴权
//! 信任态开放）；最后超管锁死保护（disable/delete 拒 409）；
//! 五类审计事件 `user.*`（payload 含目标 username 不含 token）。
//! `POST /api/auth/login`（免鉴权公开端点——LDAP 验证 +
//! JIT 建号 + token 换发；管道与审计常量在 [`crate::login`]，未配置
//! `[auth.ldap]` 恒 404）。
//! users 面扩 `PATCH /api/users/{u}` is_admin（最后超管
//! 锁死同族，审计 `user.role_changed`）与令牌列表/单枚吊销端点
//! （`{id, label, created_at}`——无 hash；审计 `user.token_revoked`）。
//!
//! 错误 → 状态码映射：`CoreError::Invalid`（调用方输入问题）与查询语法错误
//! → 400，`CoreError::NotFound` → 404，状态机非法转换（archived→其他）
//! → 422，其余 → 500（body 通用文案，细节只进日志）；
//! JSON 反序列化失败由 axum 提取器给 4xx。

mod admin;
mod audit;
mod conflicts;
mod dream;
mod entities;
mod events;
mod export;
mod graph;
mod handoffs;
mod kind_catalog;
mod me;
mod memories;
mod search;
pub mod system;
mod team_project;
mod transcripts;
mod users;

use std::collections::HashSet;
use std::sync::Arc;

use axum::Extension;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use lingtai_graph::SubGraph;
use lingtai_mcp::MemoryDto;
use lingtai_memory::Lingtai;
use lingtai_store::backend::{Role, ScopeView};
use lingtai_types::model::{CoreError, Memory};

use crate::AppState;
use crate::auth::{AuthContext, ScopeGuard};

use admin::{
    acl_delete, acl_list, acl_put, embed_backfill, project_team_delete, project_team_list,
    project_team_put, scope_meta_delete, scope_meta_list, scope_meta_put, team_member_delete,
    team_member_put, team_members_list, teams_list,
};
use audit::audit_list;
use conflicts::{conflict_resolve, conflicts_list};
use dream::{dream_run_detail, dream_runs_list, stats};
use entities::{entity_alias_add, entity_alias_delete, entity_detail, entity_list};
use events::events_list;
use export::export_download;
use graph::{entity_graph_view, graph_view};
use handoffs::{
    handoff_accept, handoff_cancel, handoff_create, handoff_decline, handoff_detail, handoff_done,
    handoff_list, handoff_redirect,
};
use memories::{
    ack_memory, add_memory, capture, deprecate_proposal, due_list, edit_proposal, get_memory,
    index_view, list_memories, patch_memory, rollback, scope_facets, set_status, status_batch,
    upsert_by_source, versions,
};
use search::search;
use system::{system_backup_get, system_config_get};
use transcripts::{add_transcript, list_transcripts, transcript_view};
use users::{
    users_create, users_delete, users_disable, users_enable, users_export, users_list, users_purge,
    users_reset_token, users_set_admin, users_token_revoke, users_tokens_list,
};

/// `/api/*` 响应头名：`x-lingtai-storage: sqlite|postgres`。
pub(crate) const STORAGE_HEADER: &str = "x-lingtai-storage";

/// `POST /api/capture` 独享的请求体上限（64 MiB）：session-end hook 上送原始
/// JSONL 整文件（不切段），axum 缺省 2MB 会把长会话恒拒 413；其余端点仍沿
/// 缺省上限。整文件按单条底账行建索引，内存峰值随文件增大（最坏约 30 倍）。
pub(crate) const CAPTURE_MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// `/api/*` 路由树。`rate_stack`：
/// `Some` → 尾层挂限流中间件（一层覆盖本树全部路由；per-token 与
/// anon-IP 分流在中间件内做，token 提取不依赖 handler 的 guard）；
/// `None`（缺省两键 = 0）→ 短路不挂——零头零行为零漂移。
pub fn router(rate_stack: Option<Arc<crate::rate_limit::RateLimitStack>>) -> Router<Arc<AppState>> {
    let routes = Router::new()
        .route("/api/search", get(search))
        .route("/api/memories", post(add_memory).get(list_memories))
        // scope 筛选 facet（M113/R7-I①）：列表 scope 下拉单源
        .route("/api/scope-facets", get(scope_facets))
        .route("/api/memories/upsert-by-source", post(upsert_by_source))
        .route("/api/memories/{id}", get(get_memory).patch(patch_memory))
        .route("/api/memories/{id}/status", post(set_status))
        // （批 15 A4a）批量状态翻转——逐条复用上面的单条面（行级门/
        // M51 提案检测/版本链/审计），部分失败逐条上报；上限 100。
        .route("/api/memories/status-batch", post(status_batch))
        // （spec §六）消费确认面——到期提醒处理完毕的摘除动作
        //（两字段归零、行保留普通记忆化）；owner/超管门沿 status 面。
        .route("/api/memories/{id}/ack", post(ack_memory))
        // （spec §5）Agent 自编辑提案 REST 面——提案行落库（pending 待
        // 审，批准/驳回走既有 /status 面），写门 = Writer-on-目标scope
        .route("/api/memories/{id}/edit-proposal", post(edit_proposal))
        .route(
            "/api/memories/{id}/deprecate-proposal",
            post(deprecate_proposal),
        )
        .route("/api/memories/{id}/versions", get(versions))
        .route("/api/memories/{id}/rollback/{version_no}", post(rollback))
        // 请求体上限只在本路由放宽（[`CAPTURE_MAX_BODY_BYTES`]——上限
        // 须先于 Json 提取器进入请求扩展，故挂路由内层）
        .route(
            "/api/capture",
            post(capture).layer(DefaultBodyLimit::max(CAPTURE_MAX_BODY_BYTES)),
        )
        .route("/api/index", get(index_view))
        // （spec §六）到期目录——已触发未 ack 行列表（CLI
        // `lingtai due` 经 RestBackend 中继的数据源，hooks 第三段注入）。
        // additive 路由：门沿 GET /api/memories（scope 段基 reader /
        // 无 scope 行级视图），渲染在 mcp render_due_catalog 客户端单源。
        .route("/api/due", get(due_list))
        .route("/api/admin/embed-backfill", post(embed_backfill))
        // （spec §12.19）图谱邻域查询面（additive——既有路由
        // 与 MCP wire 零触碰；消费方 /app/graph 静态页）
        .route("/api/graph", get(graph_view))
        // 实体图谱邻域查询面（REST-only——MCP wire 冻结不变；
        // seed=实体名 + degree 装配，spec 2026-11-28-lingtai-m89-entity-graph）
        .route("/api/graph/entities", get(entity_graph_view))
        // 实体管理面（M100 / R4-A3——REST-only；Reader 读 / Writer
        // 补链 / Admin 拆链三级 scope 门；事件 entities.alias_*）
        .route("/api/entities", get(entity_list))
        .route("/api/entities/{id}", get(entity_detail))
        .route("/api/entities/{id}/aliases", post(entity_alias_add))
        .route(
            "/api/entities/{id}/aliases/{alias}",
            delete(entity_alias_delete),
        )
        // 只读统计端点（wire 唯一授权扩展，既有契约不动）
        .route("/api/stats", get(stats))
        // （O-4 裁定）事件游标读——仅记忆变更四类 kind，payload 投影
        // 为 id 键白名单（memory_id/target_id/memory_ids），无正文/无用户
        // 输入回显/无管理面配置字段；MCP 订阅 listen 循环（rest 形态）的
        // 数据面。authed 恒可读（stats 同款已认证全局门，本树 auth_mw
        // 统一早退，不做逐 scope 判定）。
        .route("/api/events", get(events_list))
        .route("/api/events/kinds", get(audit::event_kinds_list))
        // 会话摘要端点（已认证全局门——stats
        // 同款 reader+；`[gen] l0 = false` 时处理器内出 404）
        .route("/api/l0", get(crate::session_summary::view))
        // （spec §A4-1）T0 回溯读端点——`:id` 双语义（ULID 行 id 直读
        // / URL 编码 `lt:t:` 指针串，owner 门身份链口径）；与
        // 列表端点 `/api/transcripts`（摘要 + 过滤栈）共存（静态段与参数
        // 段不同路径，axum 路由合法并存）；同路径另挂
        // POST 段直写（eval 回填/自举形态的专用端点——响应面与 capture
        // 的 204 不同：200 + 落库行回显）
        .route(
            "/api/transcripts",
            post(add_transcript).get(list_transcripts),
        )
        .route("/api/transcripts/{id}", get(transcript_view))
        // （spec handoffs）交接单 REST 面——建单（from_user 强制 =
        // 请求者）/ 列表（direction + status 过滤，超管全量；direction
        // 校验分支前统一）/ 详情（from/to/超管可读，越权 404 同义）；
        // 状态机动作五端点（accept 仅 to / done 三方 / cancel 幂等 /
        // redirect 分态分角色 / decline 仅 to 且 pending——403/404/409
        // 分明，409 手动构造不走 Invalid→400 通用表）；handoff.created/
        // accepted/done/cancelled/redirected/declined 六类审计事件。
        .route("/api/handoffs", post(handoff_create).get(handoff_list))
        .route("/api/handoffs/{id}", get(handoff_detail))
        .route("/api/handoffs/{id}/accept", post(handoff_accept))
        .route("/api/handoffs/{id}/done", post(handoff_done))
        .route("/api/handoffs/{id}/cancel", post(handoff_cancel))
        .route("/api/handoffs/{id}/redirect", post(handoff_redirect))
        .route("/api/handoffs/{id}/decline", post(handoff_decline))
        // （spec 2026-11-28 A3）矛盾裁决面——审阅队列（owner 门
        // 沿 transcripts 形态：超管/无鉴权 owner 入参可用缺省全量；
        // 普通用户本人库，显式 owner=他人 403 指认）+ 人工裁决终态（四
        // 分支状态机：双侧 confirm 择留弃置/单侧 confirm 恢复/dismiss
        // 误报恢复；409 两形态：已裁决再裁/目标记忆态不符；
        // conflicts.resolved 审计事件）。
        .route("/api/conflicts", get(conflicts_list))
        .route("/api/conflicts/{id}/resolve", post(conflict_resolve))
        // （spec 2026-11-28 A4）dream runs 只读观测面——run 聚合
        // 列表（events 按 dream.* 倒序按 payload run_id 聚合）+ 单 run
        // 明细（未知 404）；门沿 /api/stats 形态（已认证全局门，
        // reader 可见——治理观测面内网口径，中间件 401 已拒未认证）
        .route("/api/dream/runs", get(dream_runs_list))
        .route("/api/dream/runs/{id}", get(dream_run_detail))
        // scope ACL 管理端点（仅超管，v1 简化裁定）
        .route("/api/acl", get(acl_list))
        .route(
            "/api/acl/{scope}",
            axum::routing::put(acl_put).delete(acl_delete),
        )
        // （spec Part C）project_team 归属管理端点（仅超管，
        // /api/acl 同款门——项目→团队映射是 L2 泛化的目标解析源）
        .route("/api/project-team", get(project_team_list))
        .route(
            "/api/project-team/{project}",
            axum::routing::put(project_team_put).delete(project_team_delete),
        )
        // （spec §5）团队成员管理端点（仅超管，/api/acl 同款门——
        // team_members 名单是授权数据，决定 team:<name> 子树的可见主体）
        .route(
            "/api/teams",
            get(teams_list).post(team_project::team_create),
        )
        .route(
            "/api/teams/{team}",
            put(team_project::team_update).delete(team_project::team_delete),
        )
        .route(
            "/api/projects",
            get(team_project::project_list).post(team_project::project_create),
        )
        .route(
            "/api/projects/{project}",
            put(team_project::project_update).delete(team_project::project_delete),
        )
        .route("/api/teams/{team}/members", get(team_members_list))
        .route(
            "/api/teams/{team}/members/{user}",
            axum::routing::put(team_member_put).delete(team_member_delete),
        )
        // （spec §4/§5）scope_meta 档位端点（仅超管，face="scope-meta"）
        // ——天花板四收口的写入面（收口点 1/2 PUT 调档、收口点 4 DELETE 回落）
        // + 管理面清单
        .route("/api/scope-meta", get(scope_meta_list))
        .route(
            "/api/scope-meta/{scope}",
            axum::routing::put(scope_meta_put).delete(scope_meta_delete),
        )
        // （R8-C/M115）审计事件浏览——超管门全量 payload 的治理呈现面
        // （/api/events 白名单投影流的超管补充面；kinds 过滤走白名单
        // 闭集，非法 kind / 非法 RFC3339 → 400）
        .route("/api/audit", get(audit_list))
        // （R8-F/M118）系统观测两端点——超管门：config 白名单脱敏包络
        // （secrets 只出已配置布尔）+ backups 快照清单与最近成功时间
        .route("/api/system/config", get(system_config_get))
        .route("/api/system/backup", get(system_backup_get))
        // 库级 Markdown 导出下载（仅超管；/app/export 静态页的数据面）
        .route("/api/export", get(export_download))
        // （spec §12.11-3）用户账号管理端点（仅超管；无鉴权模式同
        // 既有管理面口径开放——信任态）。create/reset 的 token **一次性**
        // 返回，明文永不落库/日志/事件。
        .route("/api/users", get(users_list).post(users_create))
        .route("/api/users/{username}/reset-token", post(users_reset_token))
        .route("/api/users/{username}/disable", post(users_disable))
        .route("/api/users/{username}/enable", post(users_enable))
        // （spec §3）PATCH is_admin 挂既有项（get/delete 旁）
        .route(
            "/api/users/{username}",
            axum::routing::patch(users_set_admin).delete(users_delete),
        )
        // （spec §3）令牌列表/单枚吊销（label/created_at 面，
        // 无 hash；吊销幂等 204）
        .route("/api/users/{username}/tokens", get(users_tokens_list))
        .route(
            "/api/users/{username}/tokens/{id}",
            axum::routing::delete(users_token_revoke),
        )
        // （spec §1/§2）per-user 导出/抹除——export 双格式（超管或
        // 本人，owner 硬门同款防探测）/ purge 仅超管（users 族门）+
        // 分层抹除编排（core purge 单事务 + tantivy 索引清理，crate::purge）
        .route("/api/users/{username}/export", get(users_export))
        .route("/api/users/{username}/purge", post(users_purge))
        // （M101 C3）/api/me 自助面——身份取认证态，路径零参数无越权
        // 面；token 元数据只读 + 档案自编辑（超管管理面保留不动）
        .route("/api/me/tokens", get(crate::api::me::me_tokens))
        .route("/api/me/peers", get(crate::api::me::me_peers))
        .route(
            "/api/me/profile",
            get(crate::api::me::me_profile_get).patch(crate::api::me::me_profile_patch),
        )
        // LDAP login 免鉴权公开端点——管道在 [`crate::login`]
        // 一处实现（REST 本壳 / UI 表单 Task 7 / CLI Task 8 经 REST 三面
        // 共用）；未配置 [auth.ldap] 恒 404（中间件放行位与 handler 双面
        // 同语义，零漂移铁则）；路径经放行表同源取径（PUBLIC_PATHS 单一
        // 权威——挂载与放行两处不漂移）
        .route(
            crate::auth::public_path("/api/auth/login"),
            post(crate::login::login_rest),
        )
        // （spec §2）反馈面子路由（/api/feedback + summary）——进 api
        // 子路由树，storage 头中间件与既有 /api/* 同覆盖
        .merge(crate::feedback::routes())
        // （spec §3）webhook 订阅管理面四路由（users 族管理门）——
        // 同覆盖 storage 头；第五路由 replay（游标回拨补历史）
        .merge(crate::webhooks::routes())
        .merge(crate::llm_settings::routes());
    // 尾层挂限流（None 态短路不挂——挂载面见函数文档；
    // lib.rs 的 storage 头层叠在本层之外，429 响应同样携带
    // x-lingtai-storage，与该层「错误响应同样携带」语义一致）
    match rate_stack {
        Some(rl) => routes.layer(axum::middleware::from_fn_with_state(
            rl,
            crate::rate_limit::rate_limit_mw,
        )),
        None => routes,
    }
}

/// 中间件本体（挂在 [`crate::build_router`] 的 api 子路由上）：
/// `/api/*` 响应统一注入只读头 `x-lingtai-storage`（值取 store 的后端
/// 标识，doctor 后端探测同源）。只增不改、无状态、不挑状态码——错误
/// 响应同样携带；向后兼容 wire（唯一例外）。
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
/// - rusqlite 行转换失败（`FromSqlConversionFailure`）内芯的 CoreError
///   同表映射（rusqlite 二次探——见 [`rusqlite_conv_core_error`]）；
/// - 其余 → 500：body 只给通用文案（细节记入服务端日志，不向客户端外泄）。
pub(crate) fn error_response(e: anyhow::Error) -> Response {
    // rusqlite 二次探：主 downcast 未命中时对 rusqlite 行转换失败
    // 外壳做二次探——sqlite 行读面把数据损坏包成
    // `rusqlite::Error::FromSqlConversionFailure(_, _, Box<dyn Error>)`
    // （sqlite.rs `from_sql_conv`），anyhow 主 downcast 只见 rusqlite 外壳
    // 不见内芯。命中 → 与主路径同表映射（handoff 读面损坏 JSON → 400
    // 而非 500；row_to_memory tags/sources 同形态受益）；未命中 → 原样
    // 落回默认 500 臂（存量行为零变更）。
    let core = e
        .downcast_ref::<CoreError>()
        .or_else(|| rusqlite_conv_core_error(&e));
    let (status, msg) = match core {
        Some(CoreError::Invalid(m)) => (StatusCode::BAD_REQUEST, m.clone()),
        Some(CoreError::NotFound(m)) => (StatusCode::NOT_FOUND, m.clone()),
        // 状态机拒绝（archived 守卫，T-C4）：store 层原子判负的过期/非法写
        Some(CoreError::IllegalTransition(m)) => (StatusCode::UNPROCESSABLE_ENTITY, m.clone()),
        _ if lingtai_search::index::is_query_syntax_error(&e) => {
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

/// `rusqlite::Error::FromSqlConversionFailure` 内芯的 CoreError 二次探
/// （rusqlite 二次探）：外壳类型是 rusqlite::Error 时向内一层（`Box<dyn Error>`
/// 的 [`std::error::Error::downcast_ref`]）。仅行转换失败面（损坏 JSON
/// / 坏枚举值——sqlite.rs `from_sql_conv` 的唯一打包口）可达。
fn rusqlite_conv_core_error(e: &anyhow::Error) -> Option<&CoreError> {
    match e.downcast_ref::<rusqlite::Error>() {
        Some(rusqlite::Error::FromSqlConversionFailure(_, _, inner)) => {
            inner.downcast_ref::<CoreError>()
        }
        _ => None,
    }
}

/// 构造请求授权门：无鉴权态信任放行；有身份取一次 ACL 快照
/// （快照读失败按既有 500 面出）。feedback.rs 同消费（pub(crate)）。
pub(crate) async fn guard_of(
    st: &Arc<AppState>,
    auth: Option<Extension<AuthContext>>,
) -> Result<ScopeGuard, Response> {
    ScopeGuard::for_identity(&st.lt, auth.map(|e| e.0))
        .await
        .map_err(error_response)
}

/// 无 scope 参数操作的门口径：
/// 跨库检索/stats 不做按行判定的面以"已认证"为门（stats 为聚合
/// 口径，README 治理节注明）——但无 `scope=` 的列表/检索叠加
/// **行级可见谓词**（[`ScopeGuard::scope_view`]：普通用户过滤、超管/无鉴权
/// 全可见）。带 `scope=` 参数时按段基 scope 逐段判 reader（多值请求任一段
/// denied 即 403）。本函数即"该请求携带的 scope 段列表"的检查点：非空
/// 列表才逐段判，空列表放行（行过滤在数据面收口，不在此处）。
///
/// 调用点：search 传多段基（多值解析产物）；`GET
/// /api/memories` 传单段（list 面 wire 扩形只动 `/api/search`，单值语义
/// 与扩形前一致）。
fn require_scope_reader(guard: &ScopeGuard, scopes: &[String]) -> Option<crate::auth::Denial> {
    // 逐段基 scope 判 reader，**任一段 denied 即
    // 返回该 Denial**（403 体回显被拒段基——与单值形态的指认口径同构；
    // 混合授权与未授权段的请求整只拒绝，不静默裁剪段）。空列表 = 无
    // `scope=` 参数 → 放行（行过滤在数据面收口，不在此处）。空串基自
    // 空段基不可达（search 空段 400 严格式先行；list 的五参
    // 守卫同拒）。
    scopes.iter().find_map(|s| guard.denied(s, Role::Reader))
}

/// 系统级写（capture / embed-backfill）的门：无 scope 参数
/// 的写以**本人 `personal:<user>`** 判 writer——"以本人身份向系统写入"；
/// owner 对 personal:<user> 默认 admin（全员可采集/回填，hooks/ingest 等
/// agent 链路零配置可用），显式降权行（personal:<user> → reader）可封禁
/// 受损 token。无鉴权态由 [`ScopeGuard`] 恒放行。
fn system_write_denied(guard: &ScopeGuard) -> Option<crate::auth::Denial> {
    guard
        .user()
        .and_then(|u| guard.denied(&format!("personal:{u}"), Role::Writer))
}

/// `x-lingtai-actor` 头 → actor；缺省 "human:anonymous"。仅
/// **无鉴权模式**消费本函数（显示名）；有身份模式 actor 以 token 解析
/// 为准（[`ScopeGuard::actor`] → `human:<user>`），头被忽略——防伪造。
/// feedback.rs 同消费（pub(crate)）。
pub(crate) fn actor_of(headers: &HeaderMap) -> String {
    headers
        .get("x-lingtai-actor")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| "human:anonymous".into())
}

/// /api/graph 与 /graph 共用的 hops 参数解析：缺省 1；`0`/越界（>2）
/// → `Err(文案)`（调用方出 400——与 core `ensure_graph_hops` 同域的
/// handler 侧预检，报错文案走各自面的错误形态）。
pub(crate) fn resolve_graph_hops(raw: Option<u32>) -> Result<u32, String> {
    match raw {
        None => Ok(1),
        Some(h) if (1..=2).contains(&h) => Ok(h),
        Some(h) => Err(format!("parameter `hops` must be 1 or 2; got {h}")),
    }
}

/// 行级可见第二道（防御纵深）：图后端已在 `only_scope`
/// 上收口（scope 不符节点剔除、其边不外泄——core `apply_only_scope`），
/// handler 层再过一遍 [`ScopeView`] 行级视图——与图路融合后的
/// fail-closed 谓词同构：不可见节点剔除，其边随之不外泄。当前参数面下
/// （scope 级 Reader 门先行通过）两道语义重叠，本道防的是**面间漂移**
/// （scope 形态扩展/后端替换时查询面不裸奔）。UI 的 /graph 页共用。
pub(crate) fn apply_graph_row_visibility(sub: &mut SubGraph, view: &ScopeView) {
    sub.nodes.retain(|n| view.is_visible(&n.scope));
    let visible: HashSet<&str> = sub.nodes.iter().map(|n| n.id.as_str()).collect();
    sub.edges
        .retain(|e| visible.contains(e.src_id.as_str()) && visible.contains(e.dst_id.as_str()));
}

/// `events_tail` 条数（计划 JSON 定 20）。
const EVENTS_TAIL: u32 = 20;

/// dream 观测面的 events kind（dream 段从 events 表回放——单一事实源，
/// 不另存状态）。响应键取 kind 去 `dream.` 前缀；常量单源
/// `lingtai_dream`，勿手抄字面量。
const DREAM_EVENT_KINDS: [&str; 6] = [
    lingtai_dream::EVENT_DREAM_ENCODE,
    lingtai_dream::EVENT_DREAM_AUDIT,
    lingtai_dream::EVENT_DREAM_UPGRADE,
    lingtai_dream::EVENT_DREAM_MERGE,
    lingtai_dream::EVENT_DREAM_DECAY,
    lingtai_dream::EVENT_DREAM_QUALITY,
];

/// 六键里 pass 已退役的两类：键保留、恒 null，**不回放**——回放会让存量
/// 部署永远显示退役前的最后一份报告。
const DREAM_RETIRED_KINDS: [&str; 2] = [
    lingtai_dream::EVENT_DREAM_DECAY,
    lingtai_dream::EVENT_DREAM_QUALITY,
];

/// 统计视图（`GET /api/stats` 与 UI `/stats` 共用一次读侧组装，只读不写）。
/// `dream` 固定六级序（级名 = kind 前缀剥离，键集单源 `DREAM_EVENT_KINDS`）；`tail` 为
/// `(id, kind, actor, at)` 最新在前（UI 侧不渲染 id）。
pub(crate) struct StatsView {
    pub counts: lingtai_store::backend::StatsCounts,
    pub dream: Vec<(&'static str, Option<serde_json::Value>)>,
    pub tail: Vec<(String, String, String, String)>,
    /// 三组时序（M113/R7-J 柱图数据源）：30 天零日补齐、days 轴共享。
    pub daily: DailyCounts,
}

/// 时序柱图三组（R7-J）：`added` = memories.added；`approved` =
/// memories.approved + conflicts.resolved **合并**（两 kind 同为人工
/// 审核裁决的审计面，柱图一列承载）；`opened` = conflicts.opened。
pub(crate) struct DailyCounts {
    pub days: Vec<String>,
    pub added: Vec<u64>,
    pub approved: Vec<u64>,
    pub opened: Vec<u64>,
}

/// daily 窗宽（R7-J）：30 天零日补齐，days 轴 = 今日往前含今日。
const DAILY_DAYS: u32 = 30;

/// 一次组装统计视图：`stats_counts` 单查询聚合 + dream 段在役四类最新
/// payload 回放（退役两类恒 null）+ 最近 20 条事件 + 三组按日计数
/// （30 天零日补齐）。
pub(crate) async fn stats_view(lt: &Lingtai) -> anyhow::Result<StatsView> {
    let counts = lt.store.stats_counts().await?;
    // 只回放在役的四类；退役两类不进查询，落段时取不到即 null
    let replayed: Vec<&str> = DREAM_EVENT_KINDS
        .iter()
        .copied()
        .filter(|k| !DREAM_RETIRED_KINDS.contains(k))
        .collect();
    let kinds: Vec<String> = replayed.iter().map(|s| s.to_string()).collect();
    let payloads = lt.store.latest_event_payloads(&kinds).await?;
    let mut by_kind: std::collections::HashMap<&str, Option<serde_json::Value>> = replayed
        .iter()
        .copied()
        .zip(payloads.into_iter().map(|(_, p)| p))
        .collect();
    let dream = DREAM_EVENT_KINDS
        .iter()
        .map(|kind| (&kind["dream.".len()..], by_kind.remove(*kind).flatten()))
        .collect();
    let tail = lt.store.list_recent_events(EVENTS_TAIL).await?;
    // R7-J 三组：kind 清单单次下推（event_daily_counts 一次 IN 查询
    // 承载三组），行按 kind 分桶后沿 days 轴补齐
    let added_kinds = [lingtai_memory::events::EVENT_MEMORIES_ADDED];
    let approved_kinds = [
        lingtai_memory::events::EVENT_MEMORIES_APPROVED,
        lingtai_memory::events::EVENT_CONFLICT_RESOLVED,
    ];
    let opened_kinds = [lingtai_memory::events::EVENT_CONFLICT_OPENED];
    let mut all_kinds: Vec<String> = Vec::new();
    all_kinds.extend(
        added_kinds
            .iter()
            .chain(approved_kinds.iter())
            .chain(opened_kinds.iter())
            .map(|s| s.to_string()),
    );
    let rows = lt.store.event_daily_counts(&all_kinds, DAILY_DAYS).await?;
    let mut by_kind: std::collections::HashMap<&str, std::collections::HashMap<String, u64>> =
        std::collections::HashMap::new();
    for (kind, day, n) in &rows {
        *by_kind
            .entry(kind.as_str())
            .or_default()
            .entry(day.clone())
            .or_insert(0) += n;
    }
    // days 轴：今日往前 30 天含今日（YYYY-MM-DD；两后端 day 形态同此）
    let today = chrono::Utc::now().date_naive();
    let days: Vec<String> = (0..i64::from(DAILY_DAYS))
        .rev()
        .map(|i| (today - chrono::Duration::days(i)).to_string())
        .collect();
    let take = |kinds: &[&str], days: &[String]| -> Vec<u64> {
        days.iter()
            .map(|d| {
                kinds
                    .iter()
                    .filter_map(|k| by_kind.get(*k).and_then(|m| m.get(d)))
                    .sum()
            })
            .collect()
    };
    let daily = DailyCounts {
        added: take(&added_kinds, &days),
        approved: take(&approved_kinds, &days),
        opened: take(&opened_kinds, &days),
        days,
    };
    Ok(StatsView {
        counts,
        dream,
        tail,
        daily,
    })
}

/// 操作者审计 actor：有身份 → `human:<user>`（token
/// 解析为准）；无鉴权态 → `x-lingtai-actor` 头 / "human:anonymous"。
pub(crate) fn user_mgmt_actor(
    auth: &Option<Extension<AuthContext>>,
    headers: &HeaderMap,
) -> String {
    auth.as_ref()
        .map(|Extension(ctx)| format!("human:{}", ctx.user))
        .unwrap_or_else(|| actor_of(headers))
}

/// 实体面（团队 / 项目等）审计事件落库：失败仅 warn 不阻断管理操作
/// ——事件是审计旁路，主写已提交（[`audit_user_event_payload`] 同款）。
pub(crate) async fn audit_domain_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    payload: serde_json::Value,
) {
    let e = lingtai_types::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_store::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "审计事件落库失败（主操作已提交）");
    }
}

/// 用户审计事件落库（payload 只含目标 username——token 明文永不进事件，
/// 失败仅 warn 不阻断管理操作——事件是审计旁路，主写已提交）。
pub(crate) async fn audit_user_event(st: &Arc<AppState>, kind: &str, actor: &str, username: &str) {
    audit_user_event_payload(st, kind, actor, serde_json::json!({ "username": username })).await;
}

/// 用户审计事件落库（自定义 payload 面）：role_changed 等
/// 事件的 payload 除 username 外携带操作参数（is_admin / id）——token
/// 明文与 hash 仍永不进事件；失败仅 warn 不阻断——事件是
/// 审计旁路，主写已提交（[`audit_user_event`] 同款旁路语义）。UI
/// 表单面（ui.rs set-admin / 令牌吊销）同款复用——REST/UI
/// 同审计形状。
pub(crate) async fn audit_user_event_payload(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    payload: serde_json::Value,
) {
    let e = lingtai_types::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_store::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "用户审计事件落库失败（主操作已提交）");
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
        occurred_at: m.occurred_at.clone(),
        expires_at: m.expires_at.clone(),
        // prospective 两读键投影（skip None——
        // 普通记忆 wire 形状零漂移；挂账行「何时到期」读回呈现）
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
        proposal_kind: lingtai_types::model::proposal_kind_of(&m.sources)
            .map(|(k, _)| k.as_str().to_string()),
        proposal_target: lingtai_types::model::proposal_kind_of(&m.sources).map(|(_, t)| t),
        extracted_ids: None,
    }
}
