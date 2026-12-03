//! REST API（前缀 `/api`）：search / memories get+add+list+patch / 审核
//! （status 翻转 / versions / rollback）/ capture / index / embed-backfill /
//! upsert-by-source（M2-10 watch 同步；R-M2-15 服务端 mtime 终审仲裁）。
//!
//! 写路径（add/capture）复用 `AppState.mcp.backend`（DirectBackend，
//! 与 MCP 工具同一行为：默认 scope 回填、校验；add 成功后内联嵌入，
//! M2-9 R-M2-7）；
//! capture 的 kind="transcript" 分流按 (owner, machine, session_id) upsert
//! （M18 起 upsert 键含 owner——owner = 呈递 token 解析出的用户名，未鉴权/
//! 单 token 恒 "default"，请求体 owner 字段忽略，R-M18-1）——同 owner 同
//! 会话重传全量只留最新一行（M2-2 服务端去重），其余 kind 落 events 不变
//! （M9-T3 起 actor 参数化：有身份记 `human:<user>`，无鉴权沿用 "agent"）；
//! search 走 `Lingtai::hybrid_search`（M2-9：向量召回 + RRF + 条件 rerank；
//! 未配置 embedder 时等价 BM25，wire 不变），index 需要 limit/max_lines
//! 精确控制，直连 `Lingtai`；
//! 审核/版本端点（PATCH/status/rollback/versions/list）走 `Lingtai` 门面
//! （M2-6：状态变更同步索引，R-M2-4）。
//! M3-1 起 store 数据面经 async trait（阻塞池桥接在 SQLite 实现内部），
//! 处理器直接 await。
//! M9-T2 起：`/api/acl` 管理端点（GET 列表 / PUT 落行 / DELETE 删行，
//! 仅超管——见 [`crate::auth::acl_management_denied`]）。
//! M9-T3 起：**全 handler 按 scope×角色矩阵执行**（[`crate::auth::ScopeGuard`]
//! ——每请求一次 ACL 快照；无鉴权模式恒放行 = M1 起现状零漂移）。矩阵：
//! 读（get/versions/按 scope 的列表/检索/索引）= reader；写（add/PATCH/
//! upsert-by-source）= writer；裁决（status/rollback）= admin；无 scope
//! 参数的跨库列表/检索自 M10-TA 起走**行级可见谓词**（普通用户：
//! `(非 personal) ∪ (personal:<me>) ∪ (显式行)`——列表 SQL 下推 / 检索
//! 融合后内存版，两版语义一致；超管/无鉴权零漂移）；stats 仍为已认证
//! 全局门（聚合口径，README 治理节注明）；
//! capture/embed-backfill（无 scope 的系统级写）= 本人 `personal:<user>`
//! 的 writer。actor 审计（R-M9-5）：有身份模式 versions/events 记
//! `human:<user>`，`x-lingtai-actor` 头仅在无鉴权模式生效。
//! M13-TB 起：`GET /api/l0`（L0 会话摘要，[`crate::l0`]）——已认证全局门
//! （stats 同款 reader+）；M18 Task 4 起数据面按请求者身份（owner）过滤
//! ——本人的最近会话窗口，见 [`crate::l0`] 模块注释。
//! M31 起（spec §A4-1）：`GET /api/transcripts/{id}` T0 回溯读端点——
//! `:id` 双语义（ULID 行 id 直读 / URL 编码 `lt:t:` 指针串经
//! [`resolve_pointer`] 展示语义解析），owner 门沿 M18 身份链口径（他人行
//! 404 与无行同义；指针路径 `?owner=` 必须 == 请求者本人）。transcript
//! **原文未脱敏**——本人租户限制是安全边界（spec §A4 边界）。
//! M15 起：`/api/users` 账号管理六端点（GET 列表 / POST 建号（201 + token
//! 一次性返回）/ reset-token / disable / enable / DELETE（物理删 + scope_acl
//! 级联清理）——仅超管（[`crate::auth::user_management_denied`]，无鉴权
//! 信任态开放）；最后超管锁死保护（disable/delete 拒 409，R-M15-4）；
//! 五类审计事件 `user.*`（payload 含目标 username 不含 token）。
//! M50 Task 4 起：`POST /api/auth/login`（免鉴权公开端点——LDAP 验证 +
//! JIT 建号 + token 换发；管道与审计常量在 [`crate::login`]，未配置
//! `[auth.ldap]` 恒 404）。
//! M50 Task 5/6 起：users 面扩 `PATCH /api/users/{u}` is_admin（最后超管
//! 锁死同族，审计 `user.role_changed`）与令牌列表/单枚吊销端点
//! （`{id, label, created_at}`——无 hash；审计 `user.token_revoked`）。
//!
//! 错误 → 状态码映射：`CoreError::Invalid`（调用方输入问题）与查询语法错误
//! → 400，`CoreError::NotFound` → 404，状态机非法转换（archived→其他）
//! → 422，其余 → 500（body 通用文案，细节只进日志）；
//! JSON 反序列化失败由 axum 提取器给 4xx。

use std::collections::HashSet;
use std::sync::Arc;

use axum::Extension;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use lingtai_core::Lingtai;
use lingtai_core::backend::{
    Event, PurgeCounts, PurgeScope, Role, ScopeSel, ScopeView, TimeRange, TranscriptFilter,
    Visibility, normalize_bound,
};
use lingtai_core::graph::SubGraph;
use lingtai_core::index::MemFilter;
use lingtai_core::model::{
    ConflictAction, ConflictRecord, ConflictSide, ConflictStatus, CoreError, HandoffRecord,
    HandoffStatus, Memory, MemoryStatus, MemoryType, NewHandoff, NewMemory, ProposalPatch,
    TranscriptRecord,
};
use lingtai_core::tpointer::{PointerResolution, resolve_pointer};
use lingtai_dream::encode::{DEFAULT_OWNER, truncate_chars};
use lingtai_mcp::{AddMemoryRequest, CaptureEvent, MemoryDto, capture_event};
use serde::Deserialize;

use crate::AppState;
use crate::auth::{
    AuthContext, ScopeGuard, acl_management_denied, scope_meta_management_denied,
    team_management_denied,
};

/// `/api/*` 响应头名（M4-B3 / R-M4-2）：`x-lingtai-storage: sqlite|postgres`。
pub(crate) const STORAGE_HEADER: &str = "x-lingtai-storage";

/// `/api/*` 路由树（M1 形态）。`rate_limiter`（M68，T-7，R-M68-4）：
/// `Some` → 尾层挂 per-user 限流中间件（一层覆盖本树全部路由；token
/// 提取在中间件内独立做，不依赖 handler 的 guard）；`None`（缺省
/// `rate_limit_per_min = 0`）→ 短路不挂——零头零行为零漂移。
pub fn router(rate_limiter: Option<Arc<crate::rate_limit::RateLimiter>>) -> Router<Arc<AppState>> {
    let routes = Router::new()
        .route("/api/search", get(search))
        .route("/api/memories", post(add_memory).get(list_memories))
        .route("/api/memories/upsert-by-source", post(upsert_by_source))
        .route("/api/memories/{id}", get(get_memory).patch(patch_memory))
        .route("/api/memories/{id}/status", post(set_status))
        // M96（spec §六，T4）：消费确认面——到期提醒处理完毕的摘除动作
        //（两字段归零、行保留普通记忆化）；owner/超管门沿 status 面。
        .route("/api/memories/{id}/ack", post(ack_memory))
        // M51（spec §5）：Agent 自编辑提案 REST 面——提案行落库（pending 待
        // 审，批准/驳回走既有 /status 面），写门 = Writer-on-目标scope
        .route("/api/memories/{id}/edit-proposal", post(edit_proposal))
        .route(
            "/api/memories/{id}/deprecate-proposal",
            post(deprecate_proposal),
        )
        .route("/api/memories/{id}/versions", get(versions))
        .route("/api/memories/{id}/rollback/{version_no}", post(rollback))
        .route("/api/capture", post(capture))
        .route("/api/index", get(index_view))
        // M96（T7，spec §六）：到期目录——已触发未 ack 行列表（CLI
        // `index --due` 经 RestBackend 中继的数据源，hooks 第三段注入）。
        // additive 路由：门沿 GET /api/memories（scope 段基 reader /
        // 无 scope 行级视图），渲染在 mcp render_due_catalog 客户端单源。
        .route("/api/due", get(due_list))
        .route("/api/admin/embed-backfill", post(embed_backfill))
        // M23（spec §12.19，R-M23-3）：图谱邻域查询面（additive——既有路由
        // 与 MCP wire 零触碰；UI 的 /graph SVG 页见 ui.rs）
        .route("/api/graph", get(graph_view))
        // M89（D3）：实体图谱邻域查询面（REST-only——MCP wire 冻结不变；
        // seed=实体名 + degree 装配，spec 2026-11-28-lingtai-m89-entity-graph）
        .route("/api/graph/entities", get(entity_graph_view))
        // M7-T2：只读统计端点（wire 唯一授权扩展，M1 契约不动）
        .route("/api/stats", get(stats))
        // M95（O-4 裁定）：事件游标读——仅记忆变更四类 kind，payload 投影
        // 为 id 键白名单（memory_id/target_id/memory_ids），无正文/无用户
        // 输入回显/无管理面配置字段；MCP 订阅 listen 循环（rest 形态）的
        // 数据面。authed 恒可读（stats 同款已认证全局门，本树 auth_mw
        // 统一早退，不做逐 scope 判定）。
        .route("/api/events", get(events_list))
        // M13-TB：L0 会话摘要端点（spec §12.9-2；已认证全局门——stats
        // 同款 reader+；`[gen] l0 = false` 时处理器内出 404）
        .route("/api/l0", get(crate::l0::view))
        // M31（spec §A4-1）：T0 回溯读端点——`:id` 双语义（ULID 行 id 直读
        // / URL 编码 `lt:t:` 指针串，owner 门 M18 身份链口径）；M53 起与
        // 列表端点 `/api/transcripts`（摘要 + 过滤栈）共存（静态段与参数
        // 段不同路径，axum 路由合法并存）；M91 T6（R-M91-4）起同路径挂
        // POST 段直写（eval 回填/自举形态的专用端点——响应面与 capture
        // 的 204 不同：200 + 落库行回显）
        .route(
            "/api/transcripts",
            post(add_transcript).get(list_transcripts),
        )
        .route("/api/transcripts/{id}", get(transcript_view))
        // M46（spec handoffs）：交接单 REST 面——建单（from_user 强制 =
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
        // M86（spec 2026-11-28 A3，T4）：矛盾裁决面——审阅队列（owner 门
        // 沿 M53 transcripts 形态：超管/无鉴权 owner 入参可用缺省全量；
        // 普通用户本人库，显式 owner=他人 403 指认）+ 人工裁决终态（四
        // 分支状态机：双侧 confirm 择留弃置/单侧 confirm 恢复/dismiss
        // 误报恢复；409 两形态：已裁决再裁/目标记忆态不符；
        // conflicts.resolved 审计事件）。
        .route("/api/conflicts", get(conflicts_list))
        .route("/api/conflicts/{id}/resolve", post(conflict_resolve))
        // M86（spec 2026-11-28 A4，T5）：dream runs 只读观测面——run 聚合
        // 列表（events 按 dream.* 倒序按 payload run_id 聚合）+ 单 run
        // 明细（未知 404）；门沿 /api/stats 形态（M9-T3 已认证全局门，
        // reader 可见——治理观测面内网口径，中间件 401 已拒未认证）
        .route("/api/dream/runs", get(dream_runs_list))
        .route("/api/dream/runs/{id}", get(dream_run_detail))
        // M9-T2：scope ACL 管理端点（仅超管，v1 简化裁定）
        .route("/api/acl", get(acl_list))
        .route(
            "/api/acl/{scope}",
            axum::routing::put(acl_put).delete(acl_delete),
        )
        // M44（spec Part C，R-M44-5）：project_team 归属管理端点（仅超管，
        // /api/acl 同款门——项目→团队映射是 L2 泛化的目标解析源）
        .route("/api/project-team", get(project_team_list))
        .route(
            "/api/project-team/{project}",
            axum::routing::put(project_team_put).delete(project_team_delete),
        )
        // M48（spec §5）：团队成员管理端点（仅超管，/api/acl 同款门——
        // team_members 名单是授权数据，决定 team:<name> 子树的可见主体）
        .route("/api/teams", get(teams_list))
        .route("/api/teams/{team}/members", get(team_members_list))
        .route(
            "/api/teams/{team}/members/{user}",
            axum::routing::put(team_member_put).delete(team_member_delete),
        )
        // M48（spec §4/§5）：scope_meta 档位端点（仅超管，face="scope-meta"）
        // ——天花板四收口的写入面（收口点 1/2 PUT 调档、收口点 4 DELETE 回落）
        // + 管理面清单
        .route("/api/scope-meta", get(scope_meta_list))
        .route(
            "/api/scope-meta/{scope}",
            axum::routing::put(scope_meta_put).delete(scope_meta_delete),
        )
        // M15（spec §12.11-3）：用户账号管理端点（仅超管；无鉴权模式同
        // 既有管理面口径开放——信任态）。create/reset 的 token **一次性**
        // 返回，明文永不落库/日志/事件（R-M15-1）。
        .route("/api/users", get(users_list).post(users_create))
        .route("/api/users/{username}/reset-token", post(users_reset_token))
        .route("/api/users/{username}/disable", post(users_disable))
        .route("/api/users/{username}/enable", post(users_enable))
        // M50 Task 5（spec §3）：PATCH is_admin 挂既有项（get/delete 旁）
        .route(
            "/api/users/{username}",
            axum::routing::patch(users_set_admin).delete(users_delete),
        )
        // M50 Task 6（spec §3）：令牌列表/单枚吊销（label/created_at 面，
        // 无 hash；吊销幂等 204）
        .route("/api/users/{username}/tokens", get(users_tokens_list))
        .route(
            "/api/users/{username}/tokens/{id}",
            axum::routing::delete(users_token_revoke),
        )
        // M56（spec §1/§2）：per-user 导出/抹除——export 双格式（超管或
        // 本人，M53 owner 硬门同款防探测）/ purge 仅超管（users 族门）+
        // 分层抹除编排（core purge 单事务 + tantivy 索引清理，crate::purge）
        .route("/api/users/{username}/export", get(users_export))
        .route("/api/users/{username}/purge", post(users_purge))
        // M50 Task 4：LDAP login 免鉴权公开端点——管道在 [`crate::login`]
        // 一处实现（REST 本壳 / UI 表单 Task 7 / CLI Task 8 经 REST 三面
        // 共用）；未配置 [auth.ldap] 恒 404（中间件放行位与 handler 双面
        // 同语义，零漂移铁则）；路径经放行表同源取径（PUBLIC_PATHS 单一
        // 权威——挂载与放行两处不漂移）
        .route(
            crate::auth::public_path("/api/auth/login"),
            post(crate::login::login_rest),
        )
        // M52（spec §2）：反馈面子路由（/api/feedback + summary）——进 api
        // 子路由树，storage 头中间件与既有 /api/* 同覆盖
        .merge(crate::feedback::routes())
        // M64（spec §3）：webhook 订阅管理面四路由（users 族管理门）——
        // 同覆盖 storage 头；M72 增第五路由 replay（游标回拨补历史）
        .merge(crate::webhooks::routes());
    // M68（T-7）：尾层挂限流（None 态短路不挂——挂载面见函数文档；
    // lib.rs 的 storage 头层叠在本层之外，429 响应同样携带
    // x-lingtai-storage，与该层「错误响应同样携带」语义一致）
    match rate_limiter {
        Some(rl) => routes.layer(axum::middleware::from_fn_with_state(
            rl,
            crate::rate_limit::rate_limit_mw,
        )),
        None => routes,
    }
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
/// - rusqlite 行转换失败（`FromSqlConversionFailure`）内芯的 CoreError
///   同表映射（R-M46-3-1 二次探——见 [`rusqlite_conv_core_error`]）；
/// - 其余 → 500：body 只给通用文案（细节记入服务端日志，不向客户端外泄）。
pub(crate) fn error_response(e: anyhow::Error) -> Response {
    // R-M46-3-1（F2 收口）：主 downcast 未命中时对 rusqlite 行转换失败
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

/// `rusqlite::Error::FromSqlConversionFailure` 内芯的 CoreError 二次探
/// （R-M46-3-1）：外壳类型是 rusqlite::Error 时向内一层（`Box<dyn Error>`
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

/// 构造请求授权门（M9-T3）：无鉴权态信任放行；有身份取一次 ACL 快照
/// （快照读失败按既有 500 面出）。M52 起 feedback.rs 同消费（pub(crate)）。
pub(crate) async fn guard_of(
    st: &Arc<AppState>,
    auth: Option<Extension<AuthContext>>,
) -> Result<ScopeGuard, Response> {
    ScopeGuard::for_identity(&st.lt, auth.map(|e| e.0))
        .await
        .map_err(error_response)
}

/// 无 scope 参数操作的门口径（M9-T3 裁定 → M10-TA 收口 → M62 R-M62-3
/// 列表化）：跨库检索/stats 不做按行判定的面以"已认证"为门（stats 为聚合
/// 口径，README 治理节注明）——但无 `scope=` 的列表/检索自 M10-TA 起叠加
/// **行级可见谓词**（[`ScopeGuard::scope_view`]：普通用户过滤、超管/无鉴权
/// 全可见）。带 `scope=` 参数时按段基 scope 逐段判 reader（多值请求任一段
/// denied 即 403）。本函数即"该请求携带的 scope 段列表"的检查点：非空
/// 列表才逐段判，空列表放行（行过滤在数据面收口，不在此处）。
///
/// 调用点：search 传多段基（M62 多值解析产物，R-M62-1/2）；`GET
/// /api/memories` 传单段（list 面 wire 扩形只动 `/api/search`，单值语义
/// 与 M62 前一致）。
fn require_scope_reader(guard: &ScopeGuard, scopes: &[String]) -> Option<crate::auth::Denial> {
    // M62（R-M62-3）列表化：逐段基 scope 判 reader，**任一段 denied 即
    // 返回该 Denial**（403 体回显被拒段基——与单值形态的指认口径同构；
    // 混合授权与未授权段的请求整只拒绝，不静默裁剪段）。空列表 = 无
    // `scope=` 参数 → 放行（行过滤在数据面收口，不在此处）。空串基自
    // M62 起不可达（search 空段 400 严格式先行；list 的 R-FU-2 五参
    // 守卫同拒）。
    scopes.iter().find_map(|s| guard.denied(s, Role::Reader))
}

/// 系统级写（capture / embed-backfill）的门（M9-T3 裁定）：无 scope 参数
/// 的写以**本人 `personal:<user>`** 判 writer——"以本人身份向系统写入"；
/// owner 对 personal:<user> 默认 admin（全员可采集/回填，hooks/watch 等
/// agent 链路零配置可用），显式降权行（personal:<user> → reader）可封禁
/// 受损 token。无鉴权态由 [`ScopeGuard`] 恒放行。
fn system_write_denied(guard: &ScopeGuard) -> Option<crate::auth::Denial> {
    guard
        .user()
        .and_then(|u| guard.denied(&format!("personal:{u}"), Role::Writer))
}

/// 按条目 scope 授权的预取三分支（set_status/rollback/versions 共用；
/// M9-T4，T3 评审 Minor 1：fail-open → **fail-closed**）：
/// - `Ok(Some)` → 按条目 scope 判所需角色（[`ScopeGuard::denied`]）；
/// - `Ok(None)` → 放行：缺 id 的 404 / versions 200 `[]` 语义在原路径
///   保持（越权 ≠ 不存在）；
/// - `Err` → **透传错误**（调用方 [`error_response`] 出 500）——权限执行
///   面不得因存储读失败跳过检查（对照 PATCH/get/UI 的既有 fail-closed
///   口径；利用窗口原为"同一 store 两次调用间瞬时故障恢复"，现收口）。
fn prefetch_denied(
    quiet: anyhow::Result<Option<Memory>>,
    guard: &ScopeGuard,
    needed: Role,
) -> anyhow::Result<Option<crate::auth::Denial>> {
    match quiet {
        Ok(Some(m)) => Ok(guard.denied(&m.scope, needed)),
        Ok(None) => Ok(None),
        Err(e) => Err(e),
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
    r#type: Option<String>,
    scope: Option<String>,
    /// M86 A7：`not_type`/`not_scope` NOT 排除（REST-only——MCP wire
    /// 冻结，沿 explain/since 先例）——与 type/scope 对称的多值逗号段
    ///（复用 [`split_multi_param`] 全规则：空段 400 / >64 段 400 /
    /// scope 纯星段沿正面规则）；语义 `NOT (匹配任一排除值)`，与正面
    /// 过滤跨字段 AND。
    not_type: Option<String>,
    not_scope: Option<String>,
    limit: Option<usize>,
    /// M11（R-M11-3）：`?explain=1`（或 `true`）附每条命中的分路贡献分解
    /// （REST-only 可选参——MCP wire 零变化；无参数响应形状零变化）。
    explain: Option<String>,
    /// M13（spec §12.9-1，R-M13-1）：`since`/`until` 可选时间区间
    /// （RFC3339 **带时区**，闭区间，作用 created_at）——REST-only（MCP
    /// wire 冻结，沿 explain 先例）；非法/无时区 → 400（[`TimeRange`]）。
    since: Option<String>,
    until: Option<String>,
    /// M85（R-M85-2，A1 记忆级 TTL）：TTL 过期行可见开关——缺省 false
    /// （检索面滤过期行），true 显式含过期（治理/巡检；REST-only 沿
    /// explain 先例，与列表端点同参数名）。
    include_expired: Option<bool>,
}

/// `?explain=` 取值归一：缺省 = false；`1`/`true`（大小写不敏感）= true；
/// 其余取值 → `None`（调用方出 400——显式拒绝而非静默忽略，调用方拼错
/// 能立即发现）。
fn explain_enabled(v: Option<&str>) -> Option<bool> {
    match v {
        None => Some(false),
        Some("1") | Some("true") => Some(true),
        Some(other) => match other.to_ascii_lowercase().as_str() {
            "1" | "true" => Some(true),
            _ => None,
        },
    }
}

/// 多值参数分段数上限（M62 终审 minor-①）：防畸形超长参数把 SQL
/// 参数化 IN 的占位符推爆（无钳制会撞 PG 参数上限报 500，非优雅）。
const MULTI_PARAM_MAX_SEGMENTS: usize = 64;

/// M62（R-M62-1）：`type`/`scope` 多值参数分段——逗号切分、逐段 trim；
/// 空段（中段空/首尾逗号/整段纯空白/整参空串）→ 400 严格式（沿 R-FU-2
/// 空参数口径：拼错立即暴露而非静默忽略）。段内语义（type 枚举/scope
/// 星语法）由调用方逐段解析；`Ok(None)` = 参数缺席（不过滤）。单值请求
/// 同路径（切分出一段）——行为零漂移。Err 装箱：[`Response`] ≥128 字节
/// 而 Ok 侧窄（clippy result_large_err；调用方 `*resp` 解箱即返）。
/// 分段数超 [`MULTI_PARAM_MAX_SEGMENTS`]（64）→ 400。
fn split_multi_param(raw: Option<&str>, name: &str) -> Result<Option<Vec<String>>, Box<Response>> {
    let Some(raw) = raw else { return Ok(None) };
    let mut segs = Vec::new();
    for seg in raw.split(',') {
        let seg = seg.trim();
        if seg.is_empty() {
            return Err(Box::new(
                (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": format!(
                            "parameter `{name}` must not contain empty segments; \
                             comma-separated values must all be non-empty"
                        )
                    })),
                )
                    .into_response(),
            ));
        }
        segs.push(seg.to_string());
    }
    // M62（终审 minor-①）：段数钳制——超上限 400（文案言明上限），防
    // 占位符爆炸；恰在上限（64 段）放行。
    if segs.len() > MULTI_PARAM_MAX_SEGMENTS {
        return Err(Box::new(
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `{name}` must not exceed {MULTI_PARAM_MAX_SEGMENTS} \
                         comma-separated segments; got {}",
                        segs.len()
                    )
                })),
            )
                .into_response(),
        ));
    }
    Ok(Some(segs))
}

async fn search(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<SearchQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // scope 语法归一（M11 R-M11-2；M62 R-M62-1/2 多段化）：逗号分段（空段
    // 400——[`split_multi_param`]），每段独立星语法——尾星 = 前缀递归；纯星
    // 段 400（M11 语义段级沿用）。段透传 trim 后原形（Exact 即基串、Prefix
    // 回填尾星）——索引/SQL/knn 三面同语义逐段解析。
    let scope_segs: Option<Vec<ScopeSel>> = match split_multi_param(p.scope.as_deref(), "scope") {
        Ok(None) => None,
        Ok(Some(segs)) => {
            let mut out = Vec::with_capacity(segs.len());
            for seg in &segs {
                match ScopeSel::parse(seg) {
                    Ok(sel) => out.push(sel),
                    Err(e) => return error_response(anyhow::Error::new(e)),
                }
            }
            Some(out)
        }
        Err(resp) => return *resp,
    };
    // 带 scope= → 逐段基 scope（星剥离后）判 reader（M62 R-M62-3：多段
    // 任一段 denied 即 403）；无 scope → 跨库检索叠加行级可见谓词
    // （M10-TA2，见下方 hybrid_search_visible 分流）
    let scope_bases: Vec<String> = scope_segs
        .iter()
        .flatten()
        .map(|sel| match sel {
            ScopeSel::Exact(s) => s.clone(),
            ScopeSel::Prefix(pfx) => pfx.clone(),
        })
        .collect();
    if let Some(d) = require_scope_reader(&guard, &scope_bases) {
        return d.rest();
    }
    let explain = match explain_enabled(p.explain.as_deref()) {
        Some(v) => v,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `explain` accepts `1` or `true`; got {:?}",
                        p.explain.as_deref().unwrap_or_default()
                    )
                })),
            )
                .into_response();
        }
    };
    // M62（R-M62-1）：type 多值——逗号分段（空段 400），逐段
    // `MemoryType::from_str`（任一段非法 → 400 沿现错误语义）；单段亦走
    // 同路径（vec![one]，单值请求零漂移）。
    let type_list: Option<Vec<MemoryType>> = match split_multi_param(p.r#type.as_deref(), "type") {
        Ok(None) => None,
        Ok(Some(segs)) => {
            let mut out = Vec::with_capacity(segs.len());
            for seg in &segs {
                match MemoryType::from_str(seg) {
                    Ok(t) => out.push(t),
                    Err(e) => return error_response(anyhow::Error::new(e)),
                }
            }
            Some(out)
        }
        Err(resp) => return *resp,
    };
    // M86 A7：not_type 多值——与 type 对称（空段/超段 400、逐段枚举
    // 解析任一段非法 400）；None = 不排除。
    let not_type_list: Option<Vec<MemoryType>> =
        match split_multi_param(p.not_type.as_deref(), "not_type") {
            Ok(None) => None,
            Ok(Some(segs)) => {
                let mut out = Vec::with_capacity(segs.len());
                for seg in &segs {
                    match MemoryType::from_str(seg) {
                        Ok(t) => out.push(t),
                        Err(e) => return error_response(anyhow::Error::new(e)),
                    }
                }
                Some(out)
            }
            Err(resp) => return *resp,
        };
    // M86 A7：not_scope 多段——段语法与正面 scope 完全一致（逐段
    // [`ScopeSel::parse`]，尾星前缀 / 纯星段 400 沿正面规则）。**不进
    // ACL 判定**（scope_bases 只吃正面 scope 段）：排除只收窄结果集，
    // 不引入新的检索锚——无 scope= 参数时普通用户的行级可见谓词
    // （scope_view，M10-TA2）照常叠加，排除面无越权通道。
    let not_scope_segs: Option<Vec<ScopeSel>> =
        match split_multi_param(p.not_scope.as_deref(), "not_scope") {
            Ok(None) => None,
            Ok(Some(segs)) => {
                let mut out = Vec::with_capacity(segs.len());
                for seg in &segs {
                    match ScopeSel::parse(seg) {
                        Ok(sel) => out.push(sel),
                        Err(e) => return error_response(anyhow::Error::new(e)),
                    }
                }
                Some(out)
            }
            Err(resp) => return *resp,
        };
    // M13：since/until 时间区间解析（REST-only）——非法/无时区/空串 →
    // CoreError::Invalid → 400（空串守卫与 type/status/scope 同口径）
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
    let time = match TimeRange::parse_opt(p.since.as_deref(), p.until.as_deref()) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // M62（R-M62-1/2）：MemFilter type_/scope 多值列表（字段内 OR——core
    // 三路 OR-of-list 消费，Task 1 产物）；scope 段透传 trim 后原形
    // （Exact 即基串、Prefix 回填尾星——三面同语义逐段解析）。graph_hits
    // 锚定仍吃原始 scope 参数（R-M47 精确 personal 判定——多值形态无锚，
    // 单值形态行为不变）。M86 A7：not_type/not_scope 同构透传（NOT 排除
    // 在 core 双后端 SQL + 融合管线候选面消费）。
    let filter = MemFilter {
        type_: type_list,
        status: None,
        scope: scope_segs.map(|segs| {
            segs.into_iter()
                .map(|sel| match sel {
                    ScopeSel::Exact(s) => s,
                    ScopeSel::Prefix(pfx) => format!("{pfx}*"),
                })
                .collect()
        }),
        not_type: not_type_list,
        not_scope: not_scope_segs.map(|segs| {
            segs.into_iter()
                .map(|sel| match sel {
                    ScopeSel::Exact(s) => s,
                    ScopeSel::Prefix(pfx) => format!("{pfx}*"),
                })
                .collect()
        }),
        time,
        // M85（R-M85-2）：TTL 过期行检索面缺省隐身；include_expired=true
        // 显式含过期（治理/巡检——与列表端点同参数名同语义）
        include_expired: p.include_expired.unwrap_or(false),
    };
    let limit = p.limit.unwrap_or(20).max(1); // 缺省 20，钳 ≥1
    let lt = Arc::clone(&st.lt);
    let q = p.q.clone();
    // 混合检索（M2-9）：向量召回 + RRF 融合 + 条件 rerank；未配置 embedder
    // 时门面内部等价纯 BM25——wire 不变，仅排序变优。查询语法错误仍映射 400。
    // M10-TA2（R-M10-1）：普通用户的无 scope 跨库检索走行级可见版（两路
    // over-fetch 3× → 融合 → 内存谓词（与列表 SQL 版同语义）→ 截断）；
    // 超管/无鉴权走原路径（零漂移）。M11（R-M11-3）：explain=1 走可解释
    // 口（同管线附分解；MCP wire 不动）。
    // M17：explain 口返回 ExplainOutcome（命中 + 带外 rewritten_query
    // ——查询改写发生时才有）；非 explain 路归一为 (hits, None, None)。
    // M60：带外扩 rewritten_time（改写器时间档解析产物，R-M60-7 同面
    // 透出）。两分支的 Err 统一单点走 error_response（查询语法错误 →
    // 400 语义同源）
    let searched = if explain {
        lt.hybrid_search_explain(&q, &filter, guard.scope_view().as_ref(), limit)
            .await
            .map(|outcome| {
                (
                    outcome.hits,
                    outcome.rewritten_query,
                    outcome.rewritten_time,
                )
            })
    } else {
        // M91 T4（控制器裁定「双改写调用收口」）：非 explain 路改走
        // [`Lingtai::hybrid_search_outcome`]——与 hybrid_search /
        // hybrid_search_visible 同管线同行为（view None/Some 两形态），
        // 仅多带出改写产物供 transcript 通道双消费（同请求单次 LLM
        // 改写，见下方 transcript_hits 块）。
        let h = match guard.scope_view() {
            Some(v) => lt.hybrid_search_outcome(&q, &filter, Some(&v), limit).await,
            None => lt.hybrid_search_outcome(&q, &filter, None, limit).await,
        };
        h.map(|o| (o.hits, o.rewritten_query, o.rewritten_time))
    };
    let (hits, rewritten_query, rewritten_time) = match searched {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    // M47 T3（spec 2026-11-24）：graph_hits additive 块——`[dream.entity_graph]
    // enabled` 且 scope 可锚定（**精确 personal**——[`graph_hits_anchor`]
    // 单点：前缀星/无 scope 无锚；team/project 由门面 personal 门收口
    // R-M47-5）时尝试实体匹配 → 子图线性化。独立上下文块：不融合不
    // 重排不注入命中序（R-M47-2 核心裁定）；空集（关/无锚/team/无匹配/
    // 存储错丢块）键不出现——`skip_serializing_if` 空语义，既有响应形状
    // 零漂移。hops 取门面槽（serve 启动按 `[dream.entity_graph] hops` 钳后
    // 注入）。
    let graph_dtos: Vec<lingtai_mcp::GraphHitDto> = match lingtai_core::graph_hits_anchor(
        p.scope.as_deref(),
    ) {
        Some(scope) => match lt
            .search_graph_hits(&q, &scope, lt.entity_graph_hops())
            .await
        {
            Ok(gh) => gh.iter().map(lingtai_mcp::GraphHitDto::from).collect(),
            // M47 终审 A-1 fail-open：graph_hits 是独立上下文块——存储
            // 抖动只丢块（键缺席，与空集同形），不拖垮主检索（未消费
            // 该块的调用方零损失）；warn 可 grep 计数（`{e:#}` 因果链，
            // 与 MCP direct 面同文——单点 grep 双面）
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "graph_hits block dropped on storage error (M47 A-1 fail-open); search continues"
                );
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    let graph_value = if graph_dtos.is_empty() {
        None
    } else {
        // 纯 String 字段 DTO 序列化无现实失败面；失败按 500 呈错不静默丢块
        match serde_json::to_value(&graph_dtos) {
            Ok(v) => Some(v),
            Err(e) => return error_response(e.into()),
        }
    };
    // M91 T4（spec 2026-11-29 §1.2）：transcript_hits additive 块——
    // transcripts 段检索独立上下文块（原文证据层，不融合不重排，
    // R-M91-2；分层排序在 `hits` 之后——包络键序）。`[search]
    // transcript_enabled` 门在 [`Lingtai::transcript_search`] 门面内收口
    // （disabled 恒空 → 键缺席，graph_hits 同款空语义）；owner 取身份链
    // 用户名（无鉴权 `"default"`——与 transcripts 读面 [`transcript_view`]
    // 口径一致）；top_k 独立槽（`transcript_top_k`，不与 memory 通道
    // limit 共享——spec §1.2）；渲染走 timeannot 单点
    // （[`lingtai_mcp::transcript_hit_dtos`]——MCP/eval 消费面同源；M91
    // T8c 起按 `transcript_render` 配置槽分派 full/plain）。
    // 改写产物双消费（控制器裁定「双改写调用收口」）：memories 通道
    // 带外产物喂 `pre_rewrite`（None = 改写器缺席或 conflict/archived
    // 早退未调——transcript 通道内自行判定，无重复调用面）。存储错
    // fail-open 丢块（M47 A-1 同款：独立块的抖动不拖垮主检索，warn
    // 与 MCP direct 面同文——单点 grep 双面）。
    let pre_rewrite: Option<lingtai_core::RewriteProduct> = rewritten_query
        .clone()
        .map(|kw| (kw, rewritten_time.clone()));
    let t_owner = guard.user().unwrap_or(DEFAULT_OWNER).to_string();
    let transcript_dtos: Vec<lingtai_mcp::TranscriptHitDto> = match lt
        .transcript_search(&q, &t_owner, lt.transcript_top_k(), pre_rewrite.as_ref())
        .await
    {
        Ok(th) => lingtai_mcp::transcript_hit_dtos(&th, chrono::Utc::now(), lt.transcript_render()),
        Err(e) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "transcript_hits block dropped on storage error (M91 fail-open); search continues"
            );
            Vec::new()
        }
    };
    let transcript_value = if transcript_dtos.is_empty() {
        None
    } else {
        match serde_json::to_value(&transcript_dtos) {
            Ok(v) => Some(v),
            Err(e) => return error_response(e.into()),
        }
    };
    if !explain {
        // 无 explain 参数：响应形状零变化（R-M11-3）——与既有路径逐字节
        // 同构（Dto 直接序列化，不经 Value 转手）；transcript_hits/
        // graph_hits 两 additive 键仅非空时在场（M91 T4/M47 T3）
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
        return match res {
            Ok(hits) => {
                let mut body = serde_json::json!({ "hits": hits });
                if let Some(v) = graph_value {
                    body.as_object_mut().unwrap().insert("graph_hits".into(), v);
                }
                if let Some(v) = transcript_value {
                    body.as_object_mut()
                        .unwrap()
                        .insert("transcript_hits".into(), v);
                }
                (StatusCode::OK, Json(body)).into_response()
            }
            Err(e) => error_response(e),
        };
    }
    // explain=1：命中后逐 id 回填 Dto 并并入 explain 对象
    // （MCP wire 不动——REST-only 扩展）
    let res: anyhow::Result<Vec<serde_json::Value>> = async {
        let mut dtos = Vec::with_capacity(hits.len());
        for h in &hits {
            if let Some(m) = lt.get(&h.id).await? {
                let mut v = serde_json::to_value(to_dto(&m))?;
                if let Some(e) = &h.explain {
                    v.as_object_mut()
                        .unwrap()
                        .insert("explain".into(), serde_json::to_value(e)?);
                }
                dtos.push(v);
            }
        }
        Ok(dtos)
    }
    .await;
    match res {
        Ok(dtos) => {
            // M17：rewritten_query 仅改写发生时出现在顶层（缺省不出现
            // ——explain=0 / 无改写两路响应形状零漂移）
            let mut body = serde_json::json!({ "hits": dtos });
            if let Some(rq) = &rewritten_query {
                body.as_object_mut().unwrap().insert(
                    "rewritten_query".into(),
                    serde_json::Value::String(rq.clone()),
                );
            }
            // M60（R-M60-7）：改写时间档带外——与 rewritten_query 同面
            // （仅 explain 口），skip-None 缺席不出现。TimeRange 无
            // serde derive，此处手动组装 {"since","until"}（值 = 归一
            // UTC 定宽串或 null——恒真区间已被 from_rewrite_pair 折叠，
            // 在场的档至少含一界）
            if let Some(rt) = &rewritten_time {
                body.as_object_mut().unwrap().insert(
                    "rewritten_time".into(),
                    serde_json::json!({
                        "since": rt.since,
                        "until": rt.until,
                    }),
                );
            }
            // M47 T3：graph_hits 在 explain 分支同附（additive 键在两响应
            // 分支一致——explain 只是命中条目附分解，不改变块语义）；
            // M91 T4：transcript_hits 同附（同款两分支一致）
            if let Some(v) = graph_value {
                body.as_object_mut().unwrap().insert("graph_hits".into(), v);
            }
            if let Some(v) = transcript_value {
                body.as_object_mut()
                    .unwrap()
                    .insert("transcript_hits".into(), v);
            }
            (StatusCode::OK, Json(body)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// GET /api/memories/{id} 查询参数（M57 Part B additive）：`at` 省略 =
/// 现状当前行读（零漂移）；在场 → as-of 历史读。未知查询参沿 serde
/// 缺省忽略——既有调用方不受新增提取器影响。
#[derive(Deserialize)]
struct GetMemoryQuery {
    #[serde(default)]
    at: Option<String>,
}

/// GET /api/memories/{id}（M57 起 additive `?at=`）：按条目 scope 精确判
/// reader（M9-T3）；不存在仍 404（现状）——403 只对在场条目出（越权 ≠
/// 不存在）。缺省（无 at）走 `lt.get` 触 recency——现状零漂移；at 在场
/// → as-of 历史读（`get_memory_as_of`，quiet——历史读不触
/// last_accessed_at，沿 versions 面惯例），响应在 DTO 之上 additive 组装
/// `as_of`/`as_of_version` 两键（handler 层组装——MemoryDto 零改动，MCP
/// 面恒不出现）。`as_of` 回显归一 UTC 串；`as_of_version`：命中链上
/// 快照的 version_no，当前行 → JSON null。校验口径沿 since/until：空串/
/// 纯空白 → 400（R-FU-2 严格式）；RFC3339 必须带时区（normalize_bound
/// 单点复用，field 名指向实参 `at`）。
async fn get_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(p): Query<GetMemoryQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // at 空串严格式（R-FU-2 同口径）：过滤参数只有"省略 = 不过滤"一种
    // 免过滤形态，纯空白同空串
    if p.at.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "parameter `at` must not be empty; omit it to disable the filter"
            })),
        )
            .into_response();
    }
    match p.at.as_deref() {
        // 缺省分支：现状零改动（lt.get 触 recency + 纯 DTO 响应）
        None => match st.lt.get(&id).await {
            Ok(Some(m)) => {
                if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                    return d.rest();
                }
                (StatusCode::OK, Json(to_dto(&m))).into_response()
            }
            Ok(None) => (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("memory {id} not found") })),
            )
                .into_response(),
            Err(e) => error_response(e),
        },
        // as-of 分支（M57）：归一 → store 直调（quiet）→ 门按命中形态的
        // scope 判（快照 scope 可能与当前行相异——判所回数据）→ 双键组装
        Some(raw) => {
            let at = match normalize_bound("at", raw) {
                Ok(t) => t,
                Err(e) => return error_response(anyhow::Error::new(e)),
            };
            match st.lt.store.get_memory_as_of(&id, &at).await {
                Ok(Some((m, version_no))) => {
                    if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                        return d.rest();
                    }
                    let mut v = serde_json::to_value(to_dto(&m)).unwrap();
                    v["as_of"] = serde_json::json!(at);
                    // Option<i64> 序列化：Some(vn) → 数字；None → JSON null
                    v["as_of_version"] = serde_json::json!(version_no);
                    (StatusCode::OK, Json(v)).into_response()
                }
                Ok(None) => (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({ "error": format!("memory {id} not found") })),
                )
                    .into_response(),
                Err(e) => error_response(e),
            }
        }
    }
}

/// POST /api/memories：写 = writer（M9-T3）——scope 取 body 或 default_scope
/// 回填（回填点与 MCP mem_add 同一），判过再进 backend。
async fn add_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<AddMemoryRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // scope 缺省：有身份 → 本人 personal:<user>（"无 scope = 本人的库"，
    // M9-T3 裁定——单 token "default"/无鉴权态沿用服务器缺省，零漂移）。
    // 判定与落库同源：回填进 req 再经 backend（与 MCP mem_add 的
    // default_scope 回填同属"缺省落点"，此处仅多用户分流）。
    let mut req = req;
    if req.scope.is_none() {
        if let Some(mine) = guard.personal_default() {
            req.scope = Some(mine);
        }
    }
    let effective = req
        .scope
        .clone()
        .unwrap_or_else(|| st.mcp.default_scope.clone());
    if let Some(d) = guard.denied(&effective, Role::Writer) {
        return d.rest();
    }
    match st.mcp.backend.add(req).await {
        Ok(dto) => (StatusCode::CREATED, Json(dto)).into_response(),
        Err(e) => error_response(e),
    }
}

// ---- M2-6：审核/版本端点（走门面：store 写成功后同步索引，R-M2-4） ----

/// `x-lingtai-actor` 头 → actor；缺省 "human:anonymous"。M9-T3（R-M9-5）
/// 起仅**无鉴权模式**消费本函数（显示名）；有身份模式 actor 以 token 解析
/// 为准（[`ScopeGuard::actor`] → `human:<user>`），头被忽略——防伪造。
/// M52 起 feedback.rs 同消费（pub(crate)）。
pub(crate) fn actor_of(headers: &HeaderMap) -> String {
    headers
        .get("x-lingtai-actor")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| "human:anonymous".into())
}

/// PATCH /api/memories/{id}：部分更新——body 中出现的字段更新
/// （title/body/tags/confidence/type），未出现的字段保留旧值（scope/status/
/// sources 不经 PATCH）；版本链 +1，actor 取 [`ScopeGuard::actor`]（有身份
/// `human:<user>`；无鉴权态回落 `x-lingtai-actor` 头）。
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
    /// M85（快审 F1，R-M85-2 配套出口）：可选 `expires_at`——TTL 修正/
    /// 续期出口（typo 抢救；传合法 RFC3339 = 设值，**不传 = 保留旧值**；
    /// 显式清空先不做双态〔serde None 语义混叠〕——清 TTL 走设远未来
    /// 等效或治理面，记档跟进池）。非法形态 400（与 save 面同口径）。
    #[serde(default)]
    expires_at: Option<String>,
    /// M96（T4，spec §三）：可选 `trigger_at`——编辑面改挂到期触发
    ///（传合法 RFC3339 = 归一设值 + `fired_at` **强制重置 None**——新
    /// 触发周期，spec §三编辑面条款；不传 = 两键保旧——fired 状态跨
    /// 无关编辑存活）。非法形态 400（与 save 面同口径，R-M96-T1a 归一
    /// 单点）；显式清空同 expires_at 不做双态（清触发走 ack——归零语义
    /// 的正门）。
    #[serde(default)]
    trigger_at: Option<String>,
}

async fn patch_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<PatchMemoryRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let type_ = match req.type_.as_deref().map(MemoryType::from_str).transpose() {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let lt = Arc::clone(&st.lt);
    // 先取旧值（缺 id 404 语义保持）→ 写门（403，按条目 scope 判 writer）
    // → 合并更新；merged 携带 get 时刻的 status（archived 守卫由 store 原子判）
    let old = match lt.get(&id).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_response(anyhow::Error::new(CoreError::NotFound(format!(
                "memory {id}"
            ))));
        }
        Err(e) => return error_response(e),
    };
    if let Some(d) = guard.denied(&old.scope, Role::Writer) {
        return d.rest();
    }
    let res: anyhow::Result<(MemoryDto, bool)> = async {
        // M85（快审 F1）：expires_at 传入即归一（fail-fast 400），不传保留
        // 旧值——TTL 写后可改（typo 抢救/续期正门）。
        let expires_at = match &req.expires_at {
            Some(raw) => Some(lingtai_core::backend::normalize_expires_at(raw)?),
            None => old.expires_at.clone(),
        };
        // M96（T4，R-M96-T1a+spec §三）：trigger_at 传入即归一（fail-fast
        // 400）+ fired_at 强制重置 None（新触发周期）；不传两键保旧——
        // 归一单点收口（update 路径 store 不再归一，expires_at 同款）。
        let (trigger_at, fired_at) = match &req.trigger_at {
            Some(raw) => (
                Some(lingtai_core::backend::normalize_trigger_at(raw)?),
                None,
            ),
            None => (old.trigger_at.clone(), old.fired_at.clone()),
        };
        let merged = NewMemory {
            type_: type_.unwrap_or_else(|| old.type_.clone()),
            scope: old.scope.clone(),
            title: req.title.clone().or_else(|| old.title.clone()),
            body: req.body.clone().unwrap_or_else(|| old.body.clone()),
            confidence: req.confidence.unwrap_or(old.confidence),
            status: old.status.clone(),
            tags: req.tags.clone().unwrap_or_else(|| old.tags.clone()),
            sources: old.sources.clone(),
            expires_at,
            trigger_at,
            fired_at,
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

/// POST /api/memories/{id}/edit-proposal（M51 spec §5）：{body?, title?,
/// tags?, confidence?} 至少一项 → 门面 propose_edit → 200 提案 Dto。
/// 门 = Writer-on-目标scope（沿 PATCH get→denied 顺序）；actor =
/// guard.actor()，缺失回落 x-lingtai-actor 头（R-M51-7 rest 面=传输身份）。
#[derive(Deserialize)]
struct EditProposalRequest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    confidence: Option<f64>,
}

async fn edit_proposal(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<EditProposalRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let lt = Arc::clone(&st.lt);
    let old = match lt.get(&id).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_response(anyhow::Error::new(CoreError::NotFound(format!(
                "memory {id}"
            ))));
        }
        Err(e) => return error_response(e),
    };
    if let Some(d) = guard.denied(&old.scope, Role::Writer) {
        return d.rest();
    }
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let patch = ProposalPatch {
        title: req.title,
        body: req.body,
        tags: req.tags,
        confidence: req.confidence,
    };
    match lt
        .propose_edit(&id, &patch, &actor, "edit proposal via REST")
        .await
    {
        Ok(p) => (StatusCode::OK, Json(to_dto(&p))).into_response(),
        Err(e) => error_response(e),
    }
}

/// POST /api/memories/{id}/deprecate-proposal（M51）：{reason} 必填。
#[derive(Deserialize)]
struct DeprecateProposalRequest {
    #[serde(default)]
    reason: Option<String>,
}

async fn deprecate_proposal(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<DeprecateProposalRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let reason = match req.reason.filter(|r| !r.trim().is_empty()) {
        Some(r) => r,
        None => {
            return error_response(anyhow::Error::new(CoreError::Invalid(
                "reason is required for deprecation proposals".to_string(),
            )));
        }
    };
    let lt = Arc::clone(&st.lt);
    let old = match lt.get(&id).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_response(anyhow::Error::new(CoreError::NotFound(format!(
                "memory {id}"
            ))));
        }
        Err(e) => return error_response(e),
    };
    if let Some(d) = guard.denied(&old.scope, Role::Writer) {
        return d.rest();
    }
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    match lt.propose_deprecate(&id, &reason, &actor).await {
        Ok(p) => (StatusCode::OK, Json(to_dto(&p))).into_response(),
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
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<SetStatusRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let target = match MemoryStatus::from_str(&req.status) {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    // 缺省/空串 reason → 实义默认（T6-M3）
    let reason = req
        .reason
        .filter(|r| !r.trim().is_empty())
        .unwrap_or_else(|| "status change via REST".to_string());
    // 裁决 = admin（M9-T3）：按条目 scope 判；缺 id 不在此处 404——
    // 保持既有路径（store NotFound → 404）。预取走 `get_memory_quiet`
    //（无副作用读——set_status 不触 last_accessed_at 是检索加权的既有
    // 不变量，不得为授权探查破坏）；三分支 fail-closed（M9-T4，Minor 1）。
    let lt = Arc::clone(&st.lt);
    match prefetch_denied(lt.store.get_memory_quiet(&id).await, &guard, Role::Admin) {
        Ok(Some(d)) => return d.rest(),
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
    let res = lt.set_status(&id, target, &actor, &reason).await;
    match res {
        Ok(m) => (StatusCode::OK, Json(to_dto(&m))).into_response(),
        Err(e) => error_response(e),
    }
}

/// POST /api/memories/{id}/ack（M96，spec §六，T4）：到期提醒消费确认
/// ——store `ack_trigger` 单事务（`trigger_at`/`fired_at` 双置 NULL、行
/// 保留普通记忆化可检索、刷新 modified_at + `memory.ack` 事件，payload
/// `{memory_id}`——与 `memory.due` 成对可查）。响应 `200 {acked: n}`：
/// **幂等**——无 trigger 行（重复 ack / 迟到 ack）no-op 返回 0 也 200，
/// 不报错。门沿 set_status 形态（spec §六「与 status 面同门」）：裁决 =
/// admin 按条目 scope 判（personal 库即 owner/超管——默认策略同门），预
/// 取走 `get_memory_quiet`（无副作用读——不触 last_accessed_at 检索加权
/// 不变量）；**缺 id 在此显式 404**（与 set_status 透传 store NotFound
/// 的差异：ack_trigger 对未知 id 静默 0，404 须由路由预取收口——幂等
/// no-op 只对「行在场的重复 ack」成立，未知 id 是调用方错误）。无请求
/// 体（fire 的 `fired_at` 落账由存储层扫描循环独占，wire 无输入面）。
/// **事件 actor = 调用者身份**（R-M96-T4b，T5 接线）：set_status 同源
/// 取法——有身份 `human:<user>`（token 解析，头不可伪造）；无鉴权态回落
/// `x-lingtai-actor` 头/匿名显示名。fire 的 actor 恒 `"prospective"`
/// 系统常量（系统行为），ack 是人机消费确认——两口径分流。
async fn ack_memory(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let lt = Arc::clone(&st.lt);
    // 预取三分支（fail-closed 同 set_status，但不走 prefetch_denied——
    // 其 Ok(None) 对「缺 id」与「在场已授权」同形，ack 须区分：缺 id 显式
    // 404〔ack_trigger 对未知 id 静默 0，见函数文档〕，已授权放行进 ack）。
    match lt.store.get_memory_quiet(&id).await {
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("memory {id} not found") })),
            )
                .into_response();
        }
        Ok(Some(m)) => {
            if let Some(d) = guard.denied(&m.scope, Role::Admin) {
                return d.rest();
            }
        }
        Err(e) => return error_response(e),
    }
    match lt.store.ack_trigger(&id, &actor).await {
        Ok(n) => (StatusCode::OK, Json(serde_json::json!({ "acked": n }))).into_response(),
        Err(e) => error_response(e),
    }
}

/// GET /api/memories/{id}/versions：[{version_no, actor, reason, at}] 升序。
/// M9-T3：reader 按条目 scope 精确判；未知 id → 200 []（现状保持——
/// 角色检查只在条目在场时发生）。
#[derive(serde::Serialize)]
struct VersionDto {
    version_no: i64,
    actor: String,
    reason: Option<String>,
    at: String,
}

async fn versions(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let lt = Arc::clone(&st.lt);
    // 预取走无副作用读（同 set_status：versions 调用不得触 recency 刷新）；
    // 三分支 fail-closed（M9-T4，Minor 1）
    match prefetch_denied(lt.store.get_memory_quiet(&id).await, &guard, Role::Reader) {
        Ok(Some(d)) => return d.rest(),
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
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
/// archived 的复活正门），当前行先再快照（版本链 +1）。裁决级操作 =
/// admin（M9-T3）。
async fn rollback(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path((id, version_no)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let actor = guard.actor().unwrap_or_else(|| actor_of(&headers));
    let lt = Arc::clone(&st.lt);
    // 缺 id 走原路径（store NotFound → 404 现状保持）；在场才判 403；
    // 预取走无副作用读（同 set_status）；三分支 fail-closed（M9-T4，Minor 1）
    match prefetch_denied(lt.store.get_memory_quiet(&id).await, &guard, Role::Admin) {
        Ok(Some(d)) => return d.rest(),
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
    let res = lt.rollback(&id, version_no, &actor).await;
    match res {
        Ok(m) => (StatusCode::OK, Json(to_dto(&m))).into_response(),
        Err(e) => error_response(e),
    }
}

/// GET /api/memories?type=&status=&scope=&since=&until=&limit=&offset=：
/// 审核列表（Ruling R-M2-1，T8 gen 消费；不按检索可见性过滤——archived/
/// conflict 也要能列出），按 modified_at DESC, id ASC（确定性）；limit
/// 默认 100、钳制 ≥1；offset 可选（缺省 0，T-B1 分页窗口——与 limit 组合
/// 翻页）。M13（spec §12.9-1，R-M13-1）：可选 `since`/`until`
/// （RFC3339 **带时区**、闭区间、作用 created_at）与既有过滤栈 AND——
/// SQL 下推、分页窗口在全部谓词过滤后的行集上取。
///
/// 空串参数语义统一（R-FU-2 严格式，T-B1）：`type`/`status`/`scope`/
/// `since`/`until` 出现但为空串（或纯空白）一律 400——过滤参数只有
/// "省略 = 不过滤"一种免过滤形态，与未知枚举值同列调用方输入错误。
#[derive(Deserialize)]
struct ListQuery {
    r#type: Option<String>,
    status: Option<String>,
    scope: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
    since: Option<String>,
    until: Option<String>,
    /// M85（R-M85-2）：TTL 过期行可见开关——缺省 false（列表滤过期行），
    /// true 显式含过期（治理/巡检面）；与 M83 transcripts `include_purged`
    /// 同款语义形态。
    include_expired: Option<bool>,
}

async fn list_memories(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<ListQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 空串守卫先于枚举解析（type/status 空串本就会被 from_str 拒绝，
    // 此处显式统一五参口径，错误消息直指空参数本身）
    for (name, v) in [
        ("type", &p.r#type),
        ("status", &p.status),
        ("scope", &p.scope),
        ("since", &p.since),
        ("until", &p.until),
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
    // M9-T3：带 scope= 按该 scope 精确判 reader；无 scope 跨库列表 =
    // 已认证门 + 行级可见谓词（M10-TA1，见下方 list_memories_ranged 传 view 分流）。
    // M11（R-M11-2）：scope 可带尾星前缀——纯星 400；reader 门按星剥离
    // 后的基 scope 判（前缀只扩候选，行级谓词照逐行判，两层正交）。
    let scope_sel = match p.scope.as_deref().map(ScopeSel::parse) {
        Some(Ok(sel)) => Some(sel),
        Some(Err(e)) => return error_response(anyhow::Error::new(e)),
        None => None,
    };
    let scope_base = scope_sel.as_ref().map(|sel| match sel {
        ScopeSel::Exact(s) => s.clone(),
        ScopeSel::Prefix(pfx) => pfx.clone(),
    });
    // M62：`require_scope_reader` 列表化——list 面单值形态（wire 扩形只动
    // /api/search），单段列表与旧单值语义一致（零漂移）
    let scope_bases: Vec<String> = scope_base.into_iter().collect();
    if let Some(d) = require_scope_reader(&guard, &scope_bases) {
        return d.rest();
    }
    let type_ = match p.r#type.as_deref().map(MemoryType::from_str).transpose() {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let status = match p.status.as_deref().map(MemoryStatus::from_str).transpose() {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // M13：since/until 时间区间（闭区间、created_at）——非法/无时区 →
    // Invalid → 400；None/None 折叠为 None（无谓词零漂移）
    let range = match TimeRange::parse_opt(p.since.as_deref(), p.until.as_deref()) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let limit = u32::try_from(p.limit.unwrap_or(100).max(1)).unwrap_or(u32::MAX);
    let offset = u32::try_from(p.offset.unwrap_or(0)).unwrap_or(u32::MAX);
    let lt = Arc::clone(&st.lt);
    // M10-TA1（R-M10-1）+ M13（spec §12.9-1）：跨库列表的行级可见谓词与
    // created_at 时间区间同走 [`StoreBackend::list_memories_ranged`]（全部
    // 谓词 AND 下推进 SQL——LIMIT/OFFSET 分页窗口在过滤后的行集上取，
    // 分页精确）；超管/无鉴权 `scope_view()` → None 走全可见（谓词=全可见，
    // 行为零漂移）。显式 ACL 行覆盖 personal 默认私有（R-M9-6 行>默认
    // ——谓词 IN 子句即覆盖路径）。
    let view = guard.scope_view();
    let res: anyhow::Result<Vec<MemoryDto>> = async {
        // M62：type/scope 列表形（单值 vec 同旧语义——REST 多值解析是
        // Task 2 的事，本处机械适配形态）。M86 A7：list 面 wire 不扩
        // （沿 M62 先例只动 /api/search），not_* 恒 None（零漂移）。
        let type_list = type_.map(|t| vec![t]);
        let scope_list = p.scope.clone().map(|s| vec![s]);
        let mems = lt
            .store
            .list_memories_ranged(
                type_list.as_deref(),
                status.as_ref(),
                scope_list.as_deref(),
                None,
                None,
                view.as_ref(),
                range.as_ref(),
                // M85（R-M85-2）：缺省滤 TTL 过期行；include_expired=true
                // 显式含过期（SQL 下推——分页窗口在过滤后行集上取）
                !p.include_expired.unwrap_or(false),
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

/// POST /api/capture：采集事件/transcript。M9-T3：无 scope 的系统级写，
/// 门 = 本人 `personal:<user>` 的 writer（[`system_write_denied`]——owner
/// 默认 admin 即通，hooks/watch 等 agent 链路零配置可用，显式降权行可
/// 封禁）；actor：有身份 `human:<user>`（events 审计），无鉴权 "agent"
/// （现状）。M18（spec §12.14，R-M18-1）：transcript 的 owner = 呈递
/// token 解析出的用户名（单 token 超管恒 "default"），未鉴权 `"default"`
/// （现状零漂移）；请求体任何 owner 字段被 direct.rs 的 payload 反序列化
/// 忽略（客户端不可声明租户）。M35（devpipeline Task 2）：transcript
/// payload 可选 `at`（RFC3339）= 事件时间透传（自举回填时间保真——
/// 缺键仍服务端墙钟，既有调用面零漂移）。信任边界（T2 评审 F3）：at 与
/// content 同级信任锚（事件时刻只有客户端知道，墙钟只知捕获时刻）；当前
/// 单用户 localhost 自举形态 client == owner 无伪造面，多租户开放前应
/// 钳制远未来值（递延记档，见 direct.rs TranscriptPayload 注释）。
/// M86（A6，spec 2026-11-28）：transcript payload 可选 `untrusted`
/// （bool，缺省 false 零漂移）= 外部上下文标记——行照常落库（读面/
/// `lt:t:` 溯源照常），encode 门下推排除（不可信会话不进提炼）。
async fn capture(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Json(ev): Json<CaptureEvent>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    if let Some(d) = system_write_denied(&guard) {
        return d.rest();
    }
    let actor = guard.actor().unwrap_or_else(|| "agent".into());
    let owner = guard.user().unwrap_or("default").to_string();
    match capture_event(&st.lt, ev, &actor, &owner).await {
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
/// R-M2-7 同款；守卫跳过的两分支不重嵌）；actor：有身份 `human:<user>`
///（M9-T3/R-M9-5），无鉴权态固定 "watch"（现状）。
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
    /// M85（快审 F3）：可选 TTL——import（本家 mirror 格式）逃生舱读回
    /// 透传（additive 键：watch 客户端不传 = 既有行为零漂移）。语义同
    /// PATCH：传入即设（归一在 Lingtai 层单点）、不传保旧值。
    #[serde(default)]
    expires_at: Option<String>,
    /// M96（T2，spec §三）：可选到期触发——import（本家 mirror 格式）
    /// 逃生舱读回透传（additive 键：watch 客户端不传 = 既有行为零漂移，
    /// 语义同 expires_at——传入即设、不传保旧值）。归一已由 T4 收口
    /// （R-M96-T1a：update 分支归本 handler、create 分支归 Lingtai::add
    /// 单点）；本家导出值已归一往返保形。
    #[serde(default)]
    trigger_at: Option<String>,
    /// M96（T2）：可选触发记账——仅本家导出还原面使用（fired 状态一并
    /// 还原，导入后不重复触发；fire 常规写入由存储层扫描独占，wire 不
    /// 暴露）。空串视同缺席（防裸 "" 落库后字典序恒 due 的伪触发）。
    #[serde(default)]
    fired_at: Option<String>,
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
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<UpsertBySourceRequest>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let type_ = match MemoryType::from_str(req.type_.as_deref().unwrap_or("episodic")) {
        Ok(t) => t,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let scope = req
        .scope
        .clone()
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| st.mcp.default_scope.clone());
    // M9-T3：watch push = writer——目标 scope（body scope 或 default 回填）
    // 精确判（R-M2-15 仲裁之外先过权限门：reader 探测 no-op/内容相同性
    // 也算越权——fail-closed）
    if let Some(d) = guard.denied(&scope, Role::Writer) {
        return d.rest();
    }
    let actor = guard.actor().unwrap_or_else(|| "watch".to_string());
    let lt = Arc::clone(&st.lt);
    // 判存（提到权限门外）：前缀扫描后逐条核对 sources **精确含**该 source
    // （memories_by_source 是前缀匹配，`lt:file:a.md` 会误中 `lt:file:a.md2`）
    let existing = {
        let probed: anyhow::Result<Option<lingtai_core::model::Memory>> = async {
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
            Ok(found)
        }
        .await;
        match probed {
            Ok(v) => v,
            Err(e) => return error_response(e),
        }
    };
    // M9-T3 跨库搬移守卫：目标 scope 与条目所在 scope 不同时，旧 scope 也
    // 须 writer——防 writer@目标库 以同 source 把他人 personal 库条目"接走"
    //（改写 + 迁库一步完成）；同 scope 时目标门已覆盖
    if let Some(old) = &existing {
        if old.scope != scope {
            if let Some(d) = guard.denied(&old.scope, Role::Writer) {
                return d.rest();
            }
        }
    }
    let res: anyhow::Result<UpsertAction> = async {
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
                    // M85（快审 F3）：传入即归一设值、不传保旧（PATCH 同款）
                    expires_at: match &req.expires_at {
                        Some(raw) => Some(lingtai_core::backend::normalize_expires_at(raw)?),
                        None => old.expires_at.clone(),
                    },
                    // M96（T2 接线/T4 归一 R-M96-T1a）：import 逃生舱读回
                    //——传入即归一设值、不传保旧（expires_at 同款；watch
                    // push 不携两键 → 恒保旧值零漂移。空串视同缺席——防
                    // 裸 "" 落库后字典序恒 due 的伪触发）。fired_at 不联动
                    // 重置：本家导出成对携带（fire 仅在 trigger_at 非空时置
                    // fired_at），重置会破坏 fired 状态还原——「改 trigger_at
                    // 重置 fired_at」是 PATCH/mem_edit 内容编辑面口径
                    //（spec §三），非导入还原面（T2 审查顾虑②裁定）。
                    trigger_at: match req.trigger_at.as_deref().filter(|s| !s.trim().is_empty()) {
                        Some(raw) => Some(lingtai_core::backend::normalize_trigger_at(raw)?),
                        None => old.trigger_at.clone(),
                    },
                    fired_at: req
                        .fired_at
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| old.fired_at.clone()),
                };
                let updated = lt
                    .update(
                        &old.id,
                        &merged,
                        &actor,
                        &lingtai_core::reasons::watch_upsert(req.mtime),
                    )
                    .await?;
                Ok(UpsertAction::Updated(updated))
            }
            None => {
                // 写入门禁（M12，spec §12.8-3 / R-M12-2）：命中
                // `[governance] require_approval` 的新写入落 pending 进人工
                // 审核（watch push 是唯一现状直落 active 的写入面——本分支
                // 即门禁的功能落点）；未命中保持现状 active。update 分支与
                // PATCH 同属"编辑既有"（版本链可回滚），不设门。REST save /
                // MCP mem_add 经 DirectBackend 恒落 pending（M1 审核队列
                // 语义），门禁对那两面天然满足。
                let status = if st.governance.requires_approval(&scope) {
                    MemoryStatus::Pending
                } else {
                    MemoryStatus::Active
                };
                let m = lt
                    .add(NewMemory {
                        type_,
                        scope,
                        title: req.title.clone(),
                        body: req.body.clone(),
                        confidence: 0.6,
                        status,
                        tags: req.tags.clone(),
                        sources: vec![req.source.clone()],
                        expires_at: req.expires_at.clone(),
                        // M96（T2 接线/T4 归一）：import 逃生舱读回透传
                        //（空串视同缺席——防裸 "" 落库后字典序恒 due 的
                        // 伪触发；fired 状态一并还原，导出侧成对导出）。
                        // 归一在 Lingtai::add 单点（R-M96-T1a——update
                        // 分支归本 handler，create 分支归门面，两口同形）
                        trigger_at: req.trigger_at.clone().filter(|s| !s.trim().is_empty()),
                        fired_at: req.fired_at.clone().filter(|s| !s.trim().is_empty()),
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
                    // M12：落点状态如实透出（门禁命中的新写入 = pending）——
                    // 只增键，watch 客户端按既有三键消费不受影响
                    "status": m.status.as_str(),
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
/// M9-T3（R-M9-4 embed=writer）：无 scope 的全库回填以本人
/// `personal:<user>` 判 writer（[`system_write_denied`]）。
#[derive(Deserialize)]
struct BackfillQuery {
    batch: Option<usize>,
}

async fn embed_backfill(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<BackfillQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    if let Some(d) = system_write_denied(&guard) {
        return d.rest();
    }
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

/// GET /api/index：索引视图 = reader（M9-T3），scope 取参数或无参落点
/// （有身份 → 本人 `personal:<user>`，M9-T3 裁定；单 token/无鉴权 →
/// `personal:default` 既有口径）——按生效 scope 精确判。
async fn index_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<IndexQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return d.rest();
    }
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

// ---- M96（T7，spec §六）：GET /api/due 到期目录（消费闭环的注入数据面）----

/// GET /api/due 入参：`scope`（可选——M11 尾星语法与 `/api/memories` 同
/// 口径）；`window_secs`（可选，缺省 86400 = 24h——spec §六缺省窗口，
/// CLI `--due-window-secs` 缺省同值）。
#[derive(Deserialize)]
struct DueQuery {
    scope: Option<String>,
    window_secs: Option<u64>,
}

/// GET /api/due（M96 T7，spec §六）：到期目录——已触发未 ack 行
/// （[`StoreBackend::list_fired_triggers`]：`fired_at IS NOT NULL AND
/// fired_at > now-window AND trigger_at IS NOT NULL`——ack 双置 NULL 天然
/// 出局）的 `MemoryDto` 列表，fired_at 升序（最老先呈现）。消费面 =
/// CLI `lingtai index --due`（hooks session-start 第三段注入）经
/// RestBackend 中继本路由——目录行渲染在 mcp `render_due_catalog`
/// 客户端单源（skill 目录同范式：本路由出 JSON 行）。
///
/// 门沿 [`list_memories`]（M9-T3/M10-TA 同源）：scope 在场按段基判
/// reader（M11：前缀只扩候选集，门口径不放松）；**行级可见谓词 view
/// 在场即无条件叠加**（内存后滤——与 `/api/memories` 的 SQL 视图谓词、
/// `/api/search` 的检索管线两层正交的既有形态对齐：scope 过滤与行级
/// 视图独立执行，ACL 精确行授根不放宽子树可见性；due 行稀疏，逐行
/// [`ScopeView::is_visible`] 成本可忽略）。`LIMIT` 截断在行过滤前
/// （不可见行填满上限时可见行可能被截——病态堆积边缘，记档于
/// [`DUE_CATALOG_LIMIT`] 注）。now 服务端墙钟（stats handler /
/// due_sched tick 同形态）。
async fn due_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<DueQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 空串守卫（R-FU-2 严格式——scope 单参口径同 list_memories：过滤参数
    // 只有省略一种免过滤形态）
    if p.scope.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "parameter `scope` must not be empty; omit it to disable the filter"
            })),
        )
            .into_response();
    }
    let scope_sel = match p.scope.as_deref().map(ScopeSel::parse) {
        Some(Ok(sel)) => Some(sel),
        Some(Err(e)) => return error_response(anyhow::Error::new(e)),
        None => None,
    };
    let scope_bases: Vec<String> = scope_sel
        .as_ref()
        .map(|sel| match sel {
            ScopeSel::Exact(s) => s.clone(),
            ScopeSel::Prefix(pfx) => pfx.clone(),
        })
        .into_iter()
        .collect();
    if let Some(d) = require_scope_reader(&guard, &scope_bases) {
        return d.rest();
    }
    let window = p.window_secs.unwrap_or(86_400);
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let view = guard.scope_view();
    let lt = Arc::clone(&st.lt);
    let res = lt
        .store
        .list_fired_triggers(
            &now,
            window,
            p.scope.as_deref(),
            lingtai_core::backend::DUE_CATALOG_LIMIT,
        )
        .await;
    match res {
        Ok(rows) => {
            // 行级可见谓词（内存后滤）：view 在场即**无条件**叠加——与
            // /api/memories、/api/search 两先例同语义（T7 fix1 F-1：scope
            // 过滤与行级视图两层正交，前缀段只扩候选集，ACL 精确行授根
            // 不放宽子树可见性；超管/无鉴权 view None 全可见零漂移）
            let rows = match &view {
                Some(v) => rows
                    .into_iter()
                    .filter(|m| v.is_visible(&m.scope))
                    .collect::<Vec<_>>(),
                None => rows,
            };
            (
                StatusCode::OK,
                Json(rows.iter().map(to_dto).collect::<Vec<_>>()),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- M23（spec §12.19，R-M23-3）：GET /api/graph 图谱邻域查询面 ----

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

/// 行级可见第二道（防御纵深，M10/M21 口径）：图后端已在 `only_scope`
/// 上收口（scope 不符节点剔除、其边不外泄——core `apply_only_scope`），
/// handler 层再过一遍 [`ScopeView`] 行级视图——与 M21 图路融合后的
/// fail-closed 谓词同构：不可见节点剔除，其边随之不外泄。当前参数面下
/// （scope 级 Reader 门先行通过）两道语义重叠，本道防的是**面间漂移**
/// （scope 形态扩展/后端替换时查询面不裸奔）。UI 的 /graph 页共用。
pub(crate) fn apply_graph_row_visibility(sub: &mut SubGraph, view: &ScopeView) {
    sub.nodes.retain(|n| view.is_visible(&n.scope));
    let visible: HashSet<&str> = sub.nodes.iter().map(|n| n.id.as_str()).collect();
    sub.edges
        .retain(|e| visible.contains(e.src_id.as_str()) && visible.contains(e.dst_id.as_str()));
}

/// 邻域节点 wire 形态（R-M23-3）：`{id,title,scope,type,status}`——键序
/// 即裁定文案原序；`type` 键沿 [`MemoryDto`] 的 rename 先例（Rust 字段名
/// 保留 `type_`）。`title` 可空（无标题记忆）照 `Option` 直出 null。
#[derive(serde::Serialize)]
struct GraphNodeDto {
    id: String,
    title: Option<String>,
    scope: String,
    #[serde(rename = "type")]
    type_: String,
    status: String,
}

/// 邻域边 wire 形态（R-M23-3）：`{src,dst,weight,reason}`——无向边的
/// canonical 存储序（字典序小者为 src，与 core `GraphEdge` 同源）。
#[derive(serde::Serialize)]
struct GraphEdgeDto {
    src: String,
    dst: String,
    weight: f64,
    reason: String,
}

// 查询形态复用面：/api/graph（M23，seed=记忆 id）与 /api/graph/entities
//（M89，seed=实体名——归一匹配）两 handler 共用本 struct（字段全同）。
#[derive(Deserialize)]
struct GraphQuery {
    seed: String,
    hops: Option<u32>,
    scope: Option<String>,
}

/// `GET /api/graph?seed=<id>&hops=1|2&scope=`：图谱邻域查询（M23，
/// additive REST-only——MCP wire 冻结，explain/since 先例）。
///
/// - hops 缺省 1；`0`/越界 → 400（2 跳钳制，R-M21-6 域延续）；
/// - ACL 同 index_view guard 模式：scope 缺省
///   `guard.personal_default()`（无鉴权态回退 `personal:default`），
///   denied → 403（[`Denial::rest`] 同款）；
/// - seed 悬空 → 404（R-M23-9：handler 查 memories 表判存在性，与图
///   后端解耦——图后端对不可能存在的 seed 返回空集而非报错）；
/// - 数据面走 [`Lingtai::graph_neighborhood`] 门面（缺省 RelationalGraph，
///   `graph_backend = "age"` 时 AgeGraph——open 链分派，T2）；行级
///   fail-closed 第二道见 [`apply_graph_row_visibility`]。
async fn graph_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<GraphQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let hops = match resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // scope 归一 + Reader 门（index_view 同款：显式参数 > 本人 personal
    // 缺省 > 无鉴权回退 personal:default）
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return d.rest();
    }
    // 种子存在性（R-M23-9）：查表判定，404 与图后端解耦
    match st.lt.get(&p.seed).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("memory {} not found", p.seed) })),
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    }
    // 邻域（only_scope 第一道在后端；行级 ScopeView 第二道在 handler）
    let fetched = st
        .lt
        .graph_neighborhood(std::slice::from_ref(&p.seed), hops, Some(&scope))
        .await;
    let mut sub = match fetched {
        Ok(sub) => sub,
        Err(e) => return error_response(e),
    };
    if let Some(view) = guard.scope_view() {
        apply_graph_row_visibility(&mut sub, &view);
    }
    let dto = |sub: &SubGraph| GraphResponseDto {
        nodes: sub
            .nodes
            .iter()
            .map(|n| GraphNodeDto {
                id: n.id.clone(),
                title: n.title.clone(),
                scope: n.scope.clone(),
                type_: n.type_.clone(),
                status: n.status.clone(),
            })
            .collect(),
        edges: sub
            .edges
            .iter()
            .map(|e| GraphEdgeDto {
                src: e.src_id.clone(),
                dst: e.dst_id.clone(),
                weight: e.weight,
                reason: e.reason.clone(),
            })
            .collect(),
    };
    (StatusCode::OK, Json(dto(&sub))).into_response()
}

/// 邻域响应 wire 形态：`{nodes:[…],edges:[…]}`（键序即裁定文案原序）。
#[derive(serde::Serialize)]
struct GraphResponseDto {
    nodes: Vec<GraphNodeDto>,
    edges: Vec<GraphEdgeDto>,
}

// ---- M89（D3，spec 2026-11-28-lingtai-m89-entity-graph）：
// GET /api/graph/entities 实体图谱邻域查询面 ----

/// 实体邻域节点 wire 形态（R-M89-6）：`{id,name,type,degree}`——键序即
/// 裁定文案原序；`type` 可空 null（`Entity.type_` Option，GraphNodeDto 的
/// rename 先例）。
#[derive(serde::Serialize)]
struct EntityNodeDto {
    id: String,
    name: String,
    #[serde(rename = "type")]
    type_: Option<String>,
    degree: u32,
}

/// 实体邻域边 wire 形态（R-M89-6）：`{src,dst,predicate,source_memory_id}`
/// ——有向三元组不折叠（底账事实，方向语义载荷）；溯源 id 供消费方
/// 下钻（mem_get/mem_source），逻辑状态不标注（实体面不滤状态，T1 口径）。
#[derive(serde::Serialize)]
struct EntityEdgeDto {
    src: String,
    dst: String,
    predicate: String,
    source_memory_id: String,
}

#[derive(serde::Serialize)]
struct EntityGraphResponseDto {
    nodes: Vec<EntityNodeDto>,
    edges: Vec<EntityEdgeDto>,
}

// 查询形态复用 [`GraphQuery`]（快审 F5：字段全同 {seed,hops,scope} 的
// 重复声明会随参数演进而静默漂移）——注意 seed 的**语义**两路不同：
// /api/graph 是记忆 id、/api/graph/entities 是实体名（归一匹配）。

/// `GET /api/graph/entities?seed=<name>&hops=1|2&scope=`：实体图谱邻域
/// 查询（M89，D3——REST-only，MCP wire 冻结不变）。
///
/// - seed 为**实体名**（core 门面归一后精确匹配 canonical，miss 过别名
///   表解析——双 miss → 404，判定源在 core `Option` 返回与查询面解耦）；
/// - hops 解析复用 [`resolve_graph_hops`]（缺省 1，`0`/越界 → 400）；
/// - ACL 同 graph_view guard 模式：scope 缺省 `guard.personal_default()`
///   （无鉴权态回退 `personal:default`），denied → 403；实体数据的
///   scope 过滤由 `entities_for`/`relations_from_entities` 天然收口
///   （M18——不做 graph_hits 的 personal 前缀门：显式查询面语义）；
/// - degree = 子图内无向度数（core 装配）；命中但无关系 → 200 空态
///   （nodes 含 seed 单节点 degree=0）。
async fn entity_graph_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<GraphQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    let hops = match resolve_graph_hops(p.hops) {
        Ok(h) => h,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // scope 归一 + Reader 门（graph_view 同款）
    let scope = p
        .scope
        .or_else(|| guard.personal_default())
        .unwrap_or_else(|| "personal:default".into());
    if let Some(d) = guard.denied(&scope, Role::Reader) {
        return d.rest();
    }
    match st.lt.entity_neighborhood(&p.seed, &scope, hops).await {
        // 双 miss（canonical + 别名）→ 404（R-M89-3；判定源在 core）
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("entity {:?} not found in scope {}", p.seed, scope)
            })),
        )
            .into_response(),
        Ok(Some(sub)) => {
            let dto = EntityGraphResponseDto {
                nodes: sub
                    .nodes
                    .iter()
                    .map(|n| EntityNodeDto {
                        id: n.id.clone(),
                        name: n.name.clone(),
                        type_: n.type_.clone(),
                        degree: n.degree,
                    })
                    .collect(),
                edges: sub
                    .edges
                    .iter()
                    .map(|e| EntityEdgeDto {
                        src: e.src_id.clone(),
                        dst: e.dst_id.clone(),
                        predicate: e.predicate.clone(),
                        source_memory_id: e.source_memory_id.clone(),
                    })
                    .collect(),
            };
            (StatusCode::OK, Json(dto)).into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- M53（spec §13）：GET /api/transcripts 底账列表/检索端点 ----

/// `GET /api/transcripts` 查询参数（M53，spec §13）：等值过滤×4 +
/// `q` 子串 + `since`/`until` 时间闭区间 + `limit`/`offset` 分页。
#[derive(Deserialize)]
struct TranscriptListQuery {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    machine: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    offset: Option<u32>,
    /// M83（R-M83-7）：tombstone 行默认缺席；`true` 显式可见（治理巡检
    /// 面——purged_at 时刻随摘要投影返回）。
    #[serde(default)]
    include_purged: bool,
}

/// `GET /api/transcripts`（M53，spec §13）：底账列表/检索——`q` 缺省纯
/// 过滤列表，`q` 在场 content 子串包含（通配符按字面）。**普通用户
/// owner 硬门**：服务端强制 `owner=本人`（入参无视——沿 M18「租户不可
/// 客户端声明」；判定分支与 [`list_memories`] 的行级可见谓词同源：
/// [`ScopeGuard::scope_view`] 为 `Some` 即普通用户，`None` 即超管/无
/// 鉴权）；超管/无鉴权 `owner` 入参可用（缺省全量）。摘要投影（excerpt
/// 前 200 字符 + content_len 字符数——content 不出库），全文经
/// `/api/transcripts/{id}` 下钻。裸数组响应，`at DESC`（同 at 并列
/// id ASC，分页确定性）；`limit` 钳 [1,100] 缺省 20。
async fn list_transcripts(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<TranscriptListQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 空串守卫（七参统一口径沿 /api/search / list_memories 文案：显式
    // 拒绝而非静默忽略——调用方拼错参数能立即发现；q 不做滤空，守卫后
    // 原样传入）
    for (name, v) in [
        ("owner", &p.owner),
        ("machine", &p.machine),
        ("session_id", &p.session_id),
        ("project", &p.project),
        ("q", &p.q),
        ("since", &p.since),
        ("until", &p.until),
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
    // M13 同款：since/until 时间闭区间（作用 at，RFC3339 带时区）——
    // 非法/无时区 → Invalid → 400；None/None 折叠 None（无谓词零漂移）
    let range = match TimeRange::parse_opt(p.since.as_deref(), p.until.as_deref()) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // owner 硬门（M53）：普通用户 = 有身份且非超管（scope_view() Some
    // 分支——与 list_memories 行级可见谓词同一判定源）→ 强制 owner=本人
    //（入参无视）；超管/无鉴权（scope_view() None，全可见口径）→ 入参
    // owner 可用。
    let owner = match guard.scope_view() {
        Some(view) => Some(view.user),
        None => p.owner,
    };
    let filter = TranscriptFilter {
        owner,
        machine: p.machine,
        session_id: p.session_id,
        project: p.project,
        query: p.q,
        range,
        include_purged: p.include_purged,
    };
    let limit = p.limit.unwrap_or(20).clamp(1, 100);
    let offset = p.offset.unwrap_or(0);
    match st.lt.store.list_transcripts(&filter, limit, offset).await {
        Ok(rows) => (StatusCode::OK, Json(rows)).into_response(),
        Err(e) => error_response(e),
    }
}

// ---- M91 T6（R-M91-4）：POST /api/transcripts 段直写端点 ----

/// `POST /api/transcripts` 请求体（M91 T6，R-M91-4）：machine/project/
/// session_id/agent/content 必填 + 可选 `at`（RFC3339 事件时间——M35 时间
/// 保真透传，缺键 = 服务端墙钟）。**owner 不可客户端声明**（M18
/// R-M18-1：恒取呈递 token 解析出的用户名，未鉴权 `"default"`——body
/// 携带的外来 owner 字段被本结构反序列化天然忽略）。
#[derive(Deserialize)]
struct NewTranscriptReq {
    machine: String,
    project: String,
    session_id: String,
    agent: String,
    content: String,
    #[serde(default)]
    at: Option<String>,
}

/// `POST /api/transcripts`（M91 T6，R-M91-4）：段直写端点——写入语义
/// 单点 = [`Lingtai::capture_transcript_timed`]（(owner, machine,
/// session_id) upsert 轮换 + ReplaceKind 三态 + Rewrite 软失效联动 +
/// M91 段索引/段向量联动，与 POST /api/capture 的 transcript 分支同径；
/// 坏 `at` → 400 零写入——门面 fail-closed 拒绝，不静默回落墙钟）。
/// 与 capture 的差异仅在响应面：200 + [`TranscriptDto`]（落库行回显，
/// `status = "exact"`——行内容与响应一致；复用 `GET /{id}` 的 wire
/// 形态）。权限沿 transcripts 写面口径：本人 `personal:<user>` 的
/// writer（[`system_write_denied`]——capture 同门：owner/admin 缺省可
/// 写，显式降权行可封禁；普通用户恒写本人行——owner 由身份解析强制，
/// 「超管或 owner 本人」的读面口径在写面由构造保证）。
async fn add_transcript(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Json(req): Json<NewTranscriptReq>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    if let Some(d) = system_write_denied(&guard) {
        return d.rest();
    }
    let owner = guard.user().unwrap_or("default").to_string();
    let nt = lingtai_core::model::NewTranscript {
        owner,
        machine: req.machine,
        project: req.project,
        session_id: req.session_id,
        agent: req.agent,
        content: req.content,
        untrusted: false,
    };
    match st.lt.capture_transcript_timed(&nt, req.at.as_deref()).await {
        Ok(up) => (
            StatusCode::OK,
            Json(TranscriptDto::of_row(
                "exact",
                &up.record,
                TRANSCRIPT_MAX_CHARS,
            )),
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

// ---- M31（spec §A4-1）：GET /api/transcripts/{id} T0 回溯读端点 ----

/// content 截断缺省与钳制顶（spec §A4-1："沿 encode 的 24k 上限或参数化"
/// ——两者兼取：`?max_chars=` 钳 [1, 24000]，缺省 24000；截断按字符边界
/// 不切碎 UTF-8，[`truncate_chars`] 与 encode / l0 同一截断语义）。
const TRANSCRIPT_MAX_CHARS: usize = 24_000;

/// `?max_chars=` 归一：缺省 24000，域 [1, 24000]（0 → 1、越顶 → 24000）。
/// UI transcript 下钻页同款消费（pub(crate)，行为零变化）。
pub(crate) fn clamp_transcript_max_chars(raw: Option<usize>) -> usize {
    raw.unwrap_or(TRANSCRIPT_MAX_CHARS)
        .clamp(1, TRANSCRIPT_MAX_CHARS)
}

#[derive(Deserialize)]
struct TranscriptQuery {
    /// `lt:t:` 指针路径必带（缺/空串 → 400 带指引文案）；行 id 路径
    /// 不需要（行 owner 由行自身携带判定）。
    owner: Option<String>,
    /// content 截断上限（钳制见 [`clamp_transcript_max_chars`]）。
    max_chars: Option<usize>,
}

/// transcript 响应 wire 形态（键序即裁定文案原序）：`{status, id, owner,
/// machine, project, session_id, agent, at, content, truncated,
/// pointer_hash?}`。missing 时内容键全 null（端点可达、内容缺席——与
/// 404〔行不存在/无权限〕语义分层，R-M31-3）；`pointer_hash` 仅 changed
/// 附带（skip 序列化——exact/missing 响应无此键）。
#[derive(serde::Serialize)]
struct TranscriptDto {
    status: &'static str,
    id: Option<String>,
    owner: Option<String>,
    machine: Option<String>,
    project: Option<String>,
    session_id: Option<String>,
    agent: Option<String>,
    at: Option<String>,
    content: Option<String>,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pointer_hash: Option<String>,
    /// M83（R-M83-6）：tombstone 清理时刻（仅 status=purged 附带；
    /// exact/changed/missing 无此键）。
    #[serde(skip_serializing_if = "Option::is_none")]
    purged_at: Option<String>,
}

impl TranscriptDto {
    /// 在场行（exact/changed 共用）：元信息全量 + 截断后的 content
    /// （`truncated` = 截断是否实际发生——按字符数计，不切碎 UTF-8）。
    /// M83（R-M83-6）：行是 tombstone（`purged_at` 在场）→ status 覆盖
    /// 为 `"purged"`、content 恒 None（已清空，截断位无意义）——200 占
    /// 位而非 404，`lt:t:` 指针消费面不断链。
    fn of_row(status: &'static str, row: &TranscriptRecord, max_chars: usize) -> Self {
        let truncated = row.content.chars().count() > max_chars;
        let purged = row.purged_at.clone();
        let status = if purged.is_some() { "purged" } else { status };
        Self {
            status,
            id: Some(row.id.clone()),
            owner: Some(row.owner.clone()),
            machine: Some(row.machine.clone()),
            project: Some(row.project.clone()),
            session_id: Some(row.session_id.clone()),
            agent: Some(row.agent.clone()),
            at: Some(row.at.clone()),
            content: if purged.is_some() {
                None
            } else {
                Some(truncate_chars(&row.content, max_chars).to_string())
            },
            truncated: if purged.is_some() { false } else { truncated },
            pointer_hash: None,
            purged_at: purged,
        }
    }

    /// 无行形态：200 + status=missing + 内容键 null（R-M31-3 分层语义）。
    fn missing() -> Self {
        Self {
            status: "missing",
            id: None,
            owner: None,
            machine: None,
            project: None,
            session_id: None,
            agent: None,
            at: None,
            content: None,
            truncated: false,
            pointer_hash: None,
            purged_at: None,
        }
    }
}

/// 404（行 id 路径无行 / 他人行；指针路径 owner 非本人——防探测）：两因
/// 同文案同码，不区分不泄漏（M18 行级口径——越权 ≠ 不存在）。
fn transcript_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("transcript {id} not found") })),
    )
        .into_response()
}

/// M46 Task 5 窄放行探针（fail-closed）：活跃交接单（pending/accepted）
/// `to_user = me` 且 `from_user = row_owner` 且 `session_refs` 命中行的
/// `{machine, session_id}` → true。这是 `owner == me` 租户不变式的唯一
/// additive 例外（交接通道的判权原语——行 id 径与指针径同款消费）。
/// store 查询失败（Err）→ warn + false：**按不放行处理**——安全面开孔
/// 从窄，故障态宁可拒绝合法请求也不放行越权读（404 与无行同文案，不
/// 泄漏故障成因）。2026-11-30 起 UI transcript 下钻页同款消费
/// （pub(crate) 放开，行为零变化）。
pub(crate) async fn handoff_grants_transcript(
    st: &Arc<AppState>,
    me: &str,
    row_owner: &str,
    machine: &str,
    session_id: &str,
) -> bool {
    match st
        .lt
        .store
        .handoff_reachable(me, row_owner, machine, session_id)
        .await
    {
        Ok(hit) => hit,
        Err(e) => {
            tracing::warn!(
                error = %e,
                me,
                row_owner,
                machine,
                session_id,
                "handoff_reachable 查询失败，按不放行处理（fail-closed）"
            );
            false
        }
    }
}

/// `GET /api/transcripts/{id}`（M31，spec §A4-1）：Agent 回溯 T0 原文——
/// `:id` 双语义：
///
/// - **ULID 行 id**（非 `lt:t:` 起头）：直读 [`StoreBackend::get_transcript`]
///   加行 owner 门（`row.owner == 请求者` → 200 exact；他人行/无行 → 404
///   同义）；
/// - **`lt:t:` 指针串**（URL 编码进路径段，前缀判别后走
///   [`resolve_pointer`] 展示语义解析）：**`?owner=` 必带**（缺/空 → 400
///   指引文案）且必须 == 请求者本人（他人 owner → 404 防探测）；解析三态
///   ——Exact → 200 exact / Changed → 200 changed（当前内容 +
///   `pointer_hash`，不静默对照）/ Missing → **200 + status=missing +
///   内容键 null**（端点可达、内容缺席，与 404 分层，R-M31-3）。三态之上
///   再叠**行级守卫**：Exact/Changed 的在场行 owner 必须 == 请求者
///   （resolve_pointer 的旧格式/残形回落按行 id 回表不做 owner 过滤——
///   T1 audit 级合同；租户收口在端点层，不过 → 404 与无行同义）。
///
/// M46 Task 5 窄放行（唯一既有安全面开孔）：以上 `owner == me` 门的
/// **additive 例外**——活跃交接单（pending/accepted）to=请求者 且
/// from=行 owner 且 session_refs 命中行的 `{machine, session_id}`
/// （[`StoreBackend::handoff_reachable`]）→ 放行，行 id 径与指针径同款：
///
/// - 行 id 径：`row.owner == me || handoff_reachable(me, row.owner,
///   row.machine, row.session_id)`（探针 Err → 不放行 fail-closed）；
/// - 指针径：非本人 owner 的早退 404 改为**解析后探针**——先 resolve
///   拿行的实值（machine/session_id/owner），探针通过则继续三态流程；
///   行级守卫同扩 `OR reachable`（row_owner 实参 = 行的 owner——旧格式
///   回表行跨 owner 时以行实值为准，交接单 from_user 必须对位行主）；
///   **missing 分层仍仅限本人 owner**——非本人 owner 解析无行 → 404
///   （防探测不变式：无单者不得凭 missing/404 差异探测他人会话，探针
///   失败/不通过对 exact/changed/missing 一律既有 404 文案）。
/// - 行级守卫以行实值为准：旧格式指针 owner 参数失配但行
///   owner==请求者 → 仍 200（参数是解析提示非授权原语）。
///
/// 授权面 = 已认证全局门（`/api/l0` 同款：中间件 401 已拒未认证；无鉴权
/// 模式直通）。owner 口径沿 M18 身份链（token 用户名；未鉴权/无鉴权模式
/// 恒 [`DEFAULT_OWNER`]，与 capture 的 owner 注入同源）。`?max_chars=`
/// 钳 [1, 24000] 缺省 24000（[`clamp_transcript_max_chars`]）。
/// transcript 原文**未脱敏**（dream 输入侧才脱敏）——本人租户限制是
/// 安全边界（spec §A4 边界），不做 redact。
async fn transcript_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(p): Query<TranscriptQuery>,
) -> Response {
    // 身份链 owner（l0 view 同源：token 用户名；无鉴权态恒 "default"
    // ——读路径无 scope 判定，不建 ScopeGuard）
    let me = auth
        .map(|e| e.0.user)
        .unwrap_or_else(|| DEFAULT_OWNER.to_string());
    let max_chars = clamp_transcript_max_chars(p.max_chars);
    if id.starts_with("lt:t:") {
        // 指针路径：owner 参数必带（缺/空 → 400 指引）且 == 本人（他人
        // owner → 404，与无行同义——防探测）
        let Some(ptr_owner) = p.owner.as_deref().map(str::trim).filter(|o| !o.is_empty()) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "query parameter `owner` is required when :id is an `lt:t:` \
                     pointer (URL-encoded): GET /api/transcripts/<pointer>?owner=<username> \
                     — pointer lookup is tenant-scoped; owner must equal the requesting user"
                })),
            )
                .into_response();
        };
        return match resolve_pointer(&*st.lt.store, &id, ptr_owner).await {
            // 行级守卫（T2 评审 Major-1）+ M46 窄放行：resolve_pointer 的
            // 旧格式/残形回落按末段行 id 回表**不做 owner 过滤**（T1 audit
            // 级合同，core 侧不改）——端点层的租户收口在此：Exact/Changed
            // 的在场行 owner 必须 == 请求者，或活跃交接单会话键命中
            // （row_owner 实参 = 行的 owner：交接单 from_user 必须对位
            // 行主）——不过 → 404 与无行同文案同码
            Ok(PointerResolution::Exact(row)) => {
                if row.owner == me
                    || handoff_grants_transcript(
                        &st,
                        &me,
                        &row.owner,
                        &row.machine,
                        &row.session_id,
                    )
                    .await
                {
                    (
                        StatusCode::OK,
                        Json(TranscriptDto::of_row("exact", &row, max_chars)),
                    )
                        .into_response()
                } else {
                    transcript_not_found(&id)
                }
            }
            Ok(PointerResolution::Changed {
                current,
                pointer_hash,
            }) => {
                if current.owner == me
                    || handoff_grants_transcript(
                        &st,
                        &me,
                        &current.owner,
                        &current.machine,
                        &current.session_id,
                    )
                    .await
                {
                    let mut dto = TranscriptDto::of_row("changed", &current, max_chars);
                    dto.pointer_hash = Some(pointer_hash);
                    (StatusCode::OK, Json(dto)).into_response()
                } else {
                    transcript_not_found(&id)
                }
            }
            // 指针解析无行：端点可达、内容缺席——200 missing（非 404）。
            // **missing 分层仅限本人 owner**（R-M31-3 语义零漂移）：非本人
            // owner 落 404 同义（防探测——解析无行即无 machine/session_id
            // 可探针，无单者不得凭 missing/404 差异探测他人会话）
            Ok(PointerResolution::Missing) if ptr_owner == me => {
                (StatusCode::OK, Json(TranscriptDto::missing())).into_response()
            }
            // 他人 owner + 解析无行 / 探针不通过的跨租户行：同 404
            Ok(_) => transcript_not_found(&id),
            Err(e) => error_response(e),
        };
    }
    // 行 id 路径：直读 + 行 owner 门（M46 窄放行 OR 活跃交接单会话键命中
    // ——guard 不过 → 落 404 分支：他人行与无行同文案同码，不区分不泄漏）
    match st.lt.store.get_transcript(&id).await {
        Ok(Some(row)) => {
            if row.owner == me
                || handoff_grants_transcript(&st, &me, &row.owner, &row.machine, &row.session_id)
                    .await
            {
                (
                    StatusCode::OK,
                    Json(TranscriptDto::of_row("exact", &row, max_chars)),
                )
                    .into_response()
            } else {
                transcript_not_found(&id)
            }
        }
        Ok(None) => transcript_not_found(&id),
        Err(e) => error_response(e),
    }
}

// ---- M46：交接单 REST 面（建单/列表/详情；状态机转移端点由 Task 4 接） ----

/// 交接单 wire 形态（M46）：`HandoffRecord` → JSON。note/docs/
/// memory_snapshots/session_refs 是透传 JSON 值（store 原样往返），
/// 静态 struct 反而失真——组装式 `serde_json::Value`（`TranscriptDto`
/// 的组合同先例）。两个变体：
/// - [`HandoffDto::of_record`] 详情全量（docs/memory_snapshots 原文整附）
///   ——Task 4 状态机转移响应同款消费；
/// - [`HandoffDto::of_record_list`] 列表瘦身——docs/memory_snapshots
///   全文不出现，以 `docs_count`/`memory_count` 计数键替代（列表面不拖
///   全文；断言面 `body`/`content` 键随数组整体缺席）。
pub(crate) struct HandoffDto;

/// 计数键（列表瘦身）：JSON 数组的元素数；非数组形态（脏行防御）计 0。
fn json_len(v: &serde_json::Value) -> usize {
    v.as_array().map_or(0, Vec::len)
}

impl HandoffDto {
    /// 两变体公共字段（身份四元组 + note/session_refs 透传 + 状态机
    /// 时间戳；docs/memory_snapshots 由变体各自决定全文或计数）。
    fn base(r: &HandoffRecord) -> serde_json::Value {
        serde_json::json!({
            "id": r.id,
            "from_user": r.from_user,
            "from_machine": r.from_machine,
            "from_agent": r.from_agent,
            "to_user": r.to_user,
            "to_machine": r.to_machine,
            "to_agent": r.to_agent,
            "note": r.note,
            "session_refs": r.session_refs,
            "parent_handoff_id": r.parent_handoff_id,
            "status": r.status.as_str(),
            "created_at": r.created_at,
            "accepted_at": r.accepted_at,
            "closed_at": r.closed_at,
        })
    }

    /// 详情全量（M46）：docs/memory_snapshots 原文整附。`declined`
    /// additive 键由 [`handoff_detail`] 自 events 回查后注入（建单/转移
    /// 响应不附——Task 4 的响应形态自理）。
    pub(crate) fn of_record(r: &HandoffRecord) -> serde_json::Value {
        let mut v = Self::base(r);
        v["docs"] = r.docs.clone();
        v["memory_snapshots"] = r.memory_snapshots.clone();
        v
    }

    /// 列表瘦身变体（M46）：docs/memory_snapshots 数组整体缺席，
    /// `docs_count`/`memory_count` 计数键替代。
    pub(crate) fn of_record_list(r: &HandoffRecord) -> serde_json::Value {
        let mut v = Self::base(r);
        v["docs_count"] = serde_json::json!(json_len(&r.docs));
        v["memory_count"] = serde_json::json!(json_len(&r.memory_snapshots));
        v
    }
}

/// 404（无行 / 越权同文案同码，M18 行级口径——越权 ≠ 不存在，存在性
/// 不泄露；transcript_not_found 先例）。
fn handoff_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("handoff {id} not found") })),
    )
        .into_response()
}

/// 详情 `declined` additive 键的事件 kind（M46）：Task 4 状态机端点
/// 拒收时落库（本 task 只读回查——事件未落 → 响应键 null）。
pub(crate) const HANDOFF_DECLINED_EVENT: &str = "handoff.declined";

/// `handoff.declined` 回查窗口（[`StoreBackend::list_events_by_kind`]
/// 限窗，新→旧扫描）：store 无按 payload.id 的窄查询，加一个需动两
/// 后端+等价套——复用按 kind 的既有读取面是简者（200 条窗口对拒收
/// 事件密度是宽裕上限，首条 payload.id 命中即该单最近一次拒收）。
const HANDOFF_DECLINED_SCAN: u32 = 200;

/// 最近一条该单的拒收事件 → `{reason, at}`（M46 详情 additive 键）：
/// events 表按 kind 取最近 [`HANDOFF_DECLINED_SCAN`] 条
/// （`at DESC, id ASC`），首个 `payload.id == 单 id` 的事件（各单只看
/// 自己的；kind 不同 / payload.id 不同的事件不入）。payload 缺 reason
/// 键的历史事件按缺键容忍（reason → null）。
pub(crate) async fn handoff_declined(
    st: &Arc<AppState>,
    id: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    let events = st
        .lt
        .store
        .list_events_by_kind(HANDOFF_DECLINED_EVENT, HANDOFF_DECLINED_SCAN)
        .await?;
    Ok(events
        .into_iter()
        .find(|ev| ev.payload.get("id").and_then(serde_json::Value::as_str) == Some(id))
        .map(|ev| {
            serde_json::json!({
                "reason": ev
                    .payload
                    .get("reason")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                "at": ev.at,
            })
        }))
}

/// POST /api/handoffs 建单入参（M46）：`from_user` **不在形态里**——
/// 服务端强制 = 请求者（capture 的 owner 忽略先例：body 同名字段静默
/// 忽略，客户端不可声明租户）；`from_machine`/`from_agent` 由 body
/// 显式给（发起侧机器/代理标注是客户端自述，服务端不自动填）。四个
/// JSON 列缺位 → Null → store 写入校验拒绝（[`CoreError::Invalid`] →
/// 400，文案指路）；`to_user` 缺位 → 空串 → store 身份非空校验拒
/// （400，错误形态统一走 [`error_response`] JSON）。
#[derive(Deserialize)]
struct HandoffCreateRequest {
    #[serde(default)]
    from_machine: Option<String>,
    #[serde(default)]
    from_agent: Option<String>,
    #[serde(default)]
    to_user: Option<String>,
    #[serde(default)]
    to_machine: Option<String>,
    #[serde(default)]
    to_agent: Option<String>,
    #[serde(default)]
    note: serde_json::Value,
    #[serde(default)]
    docs: serde_json::Value,
    #[serde(default)]
    memory_snapshots: serde_json::Value,
    #[serde(default)]
    session_refs: serde_json::Value,
    /// 续交链父单（悬空引用 store 建单面拒绝 → 400）。
    #[serde(default)]
    parent_handoff_id: Option<String>,
}

/// `POST /api/handoffs`（M46）：建交接单。身份沿 M18 身份链
/// （token 用户名；未鉴权/无鉴权模式恒 [`DEFAULT_OWNER`]，与
/// transcript_view 同源）；from_user 强制 = 请求者。store 写入校验
/// （同工作位 / note 四键齐 / docs 与 session_refs 形态 / parent 在场）
/// 未过 → [`CoreError::Invalid`] → 400。审计事件 `handoff.created`
/// 随建单成功落库（payload 标识三件套；失败仅 warn——主写已提交，
/// [`audit_handoff_event`]）。201 + 详情全量 DTO。
async fn handoff_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<HandoffCreateRequest>,
) -> Response {
    let me = auth
        .as_ref()
        .map(|Extension(ctx)| ctx.user.clone())
        .unwrap_or_else(|| DEFAULT_OWNER.to_string());
    let nh = NewHandoff {
        from_user: me,
        from_machine: req.from_machine,
        from_agent: req.from_agent,
        to_user: req.to_user.unwrap_or_default(),
        to_machine: req.to_machine,
        to_agent: req.to_agent,
        note: req.note,
        docs: req.docs,
        memory_snapshots: req.memory_snapshots,
        session_refs: req.session_refs,
        parent_handoff_id: req.parent_handoff_id,
    };
    match st.lt.store.create_handoff(&nh).await {
        Ok(rec) => {
            let actor = user_mgmt_actor(&auth, &headers);
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_CREATED,
                &actor,
                handoff_event_payload(&rec),
            )
            .await;
            (StatusCode::CREATED, Json(HandoffDto::of_record(&rec))).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// GET /api/handoffs 查询参数（M46）。
#[derive(Deserialize)]
struct HandoffListQuery {
    /// `in`（收件箱，to_user=me）/ `out`（发件箱，from_user=me）/
    /// `all`（两向并集，缺省）——非法值 400（serve 分支前统一校验，超管
    /// 分支同口径不再静默忽略）；超管全量形态下合法值不参与过滤
    /// （list_handoffs_all 无 user 维度）。
    #[serde(default)]
    direction: Option<String>,
    /// 逗号分隔多值状态过滤（缺省 `pending,accepted`——两态是"在手
    /// 工作集"的口径；done/cancelled 要显式要）。未知值 → 400。
    #[serde(default)]
    status: Option<String>,
}

/// `?status=` 逗号多值解析（M46）：缺省/空值 → `pending,accepted`；
/// 空白段跳过；未知值 → [`CoreError::Invalid`]（400，四态白名单指路）。
fn parse_handoff_statuses(spec: Option<&str>) -> Result<Vec<HandoffStatus>, CoreError> {
    let Some(spec) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(vec![HandoffStatus::Pending, HandoffStatus::Accepted]);
    };
    spec.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            HandoffStatus::parse(s).ok_or_else(|| {
                CoreError::Invalid(format!(
                    "status {s:?} 非法（pending | accepted | done | cancelled，逗号分隔多值）"
                ))
            })
        })
        .collect()
}

/// `GET /api/handoffs`（M46）：交接单列表。**己方单** = `from_user==me
/// OR to_user==me`（direction 过滤方向；缺省 all）；**超管**
/// （[`AuthContext`] 的 `is_super`——users 面先例，DB `is_admin` 进身份
/// 时已归一）走 `list_handoffs_all` 全量（合法 direction 值不参与过滤，
/// 但非法值不再被静默忽略）；无鉴权信任态同超管全量（`management_denied`
/// 的 None 放行同源）。响应 = 瘦身 DTO 数组（[`HandoffDto::of_record_list`]
/// ——全文以计数键替代），确定性排序 `created_at DESC, id ASC`（store 面）。
async fn handoff_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(q): Query<HandoffListQuery>,
) -> Response {
    let statuses = match parse_handoff_statuses(q.status.as_deref()) {
        Ok(s) => s,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    let direction = q
        .direction
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    // direction 校验统一（一处 match，分支前）：超管/信任态分支此前经
    // list_handoffs_all 静默忽略非法值——收口为非法一律 400（store
    // list_handoffs 的同款校验仍在，双后端直连防御不变；文案同源）。
    let direction = match direction {
        "in" | "out" | "all" => direction,
        other => {
            return error_response(anyhow::Error::new(CoreError::Invalid(format!(
                "list_handoffs direction {other:?} 非法（in | out | all）"
            ))));
        }
    };
    let result = match auth.as_deref() {
        // 无鉴权信任态 / 超管 → 全量（DAO 无 user 维度，合法 direction
        // 值不参与过滤）
        None | Some(AuthContext { is_super: true, .. }) => {
            st.lt.store.list_handoffs_all(&statuses).await
        }
        Some(ctx) => {
            st.lt
                .store
                .list_handoffs(&ctx.user, direction, &statuses)
                .await
        }
    };
    match result {
        Ok(rows) => {
            let dtos: Vec<serde_json::Value> =
                rows.iter().map(HandoffDto::of_record_list).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `GET /api/handoffs/{id}`（M46）：交接单详情。**from/to/超管可读**
/// （`from_user==me OR to_user==me OR is_super`；无鉴权信任态同超管）；
/// 越权 404 与无行同文案同码（存在性不泄露，transcript_not_found 先例
/// ——M18 行级口径）。响应 = 全量 DTO（[`HandoffDto::of_record`]，docs/
/// memory_snapshots 原文整附）+ additive 键 `declined`：自 events 回查
/// 最近一条 `handoff.declined` 且 payload.id==该单的事件（`{reason, at}`
/// 或 null——见 [`handoff_declined`]）。读面损坏 JSON（历史脏行）→
/// [`CoreError::Invalid`] → 400（R-M46-3-1 二次探）。
async fn handoff_detail(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
) -> Response {
    let (me, is_super) = match auth {
        Some(Extension(ctx)) => (ctx.user, ctx.is_super),
        None => (DEFAULT_OWNER.to_string(), true),
    };
    match st.lt.store.get_handoff(&id).await {
        Ok(Some(rec)) if is_super || rec.from_user == me || rec.to_user == me => {
            let mut dto = HandoffDto::of_record(&rec);
            match handoff_declined(&st, &id).await {
                Ok(d) => dto["declined"] = d.unwrap_or(serde_json::Value::Null),
                Err(e) => return error_response(e),
            }
            (StatusCode::OK, Json(dto)).into_response()
        }
        // 无行 / 越权（from/to/超管门槛不过）→ 同 404，不区分不泄漏
        Ok(_) => handoff_not_found(&id),
        Err(e) => error_response(e),
    }
}

// ---- M46 Task 4：交接单动作端点（accept/done/cancel/redirect/decline）+ 审计 ----

/// handoff.* 审计事件 kind（六类）：沿 user.* 事件先例——payload 只含
/// 标识不含快照内容（note/docs/memory_snapshots 不进事件）；declined 的
/// kind 常量沿用详情回查处的 [`HANDOFF_DECLINED_EVENT`]（同一字面量）。
const HANDOFF_EVENT_CREATED: &str = "handoff.created";
pub(crate) const HANDOFF_EVENT_ACCEPTED: &str = "handoff.accepted";
pub(crate) const HANDOFF_EVENT_DONE: &str = "handoff.done";
pub(crate) const HANDOFF_EVENT_CANCELLED: &str = "handoff.cancelled";
pub(crate) const HANDOFF_EVENT_REDIRECTED: &str = "handoff.redirected";

/// 409（动作面状态机冲突）：**手动构造**，不走 [`error_response`] 的
/// `CoreError::Invalid`→400 通用表——动作端点的 Invalid 语义是"与当前
/// 资源状态冲突"（重复 accept / 终态再动 / redirect 目标形态非法），按
/// 状态机冲突统一判 409。
fn handoff_conflict(msg: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

/// 403（已认证且可见，但不持该动作角色）：与 404 分明——可见性门已过
/// （from/to/超管可读），存在性已暴露，无需同文案遮蔽；仅缺角色。
fn handoff_forbidden(msg: String) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

/// 动作端点 store 调用失败映射：`NotFound` → 404（越权/无行同文案——
/// 存在性不泄露）；`Invalid` → 409（[`handoff_conflict`]——状态机冲突
/// 语义覆盖 400 通用表）；其余走 [`error_response`] 通用表。
fn handoff_action_store_err(id: &str, e: anyhow::Error) -> Response {
    match e.downcast_ref::<CoreError>() {
        Some(CoreError::NotFound(_)) => handoff_not_found(id),
        Some(CoreError::Invalid(msg)) => handoff_conflict(msg),
        _ => error_response(e),
    }
}

/// 动作端点公共前置：身份解析（无鉴权信任态同超管——[`handoff_detail`]
/// 同源）+ 读行 + **可见性门**（非 from/to/超管 → 404 与无行同文案，
/// 存在性不泄露）+ actor（R-M9-5 口径：有身份 `human:<user>`，信任态
/// `x-lingtai-actor` 头 / `human:anonymous`——[`user_mgmt_actor`]）。
/// 返回（行, me, is_super, actor）或已成形错误响应。
pub(crate) async fn handoff_action_ctx(
    st: &Arc<AppState>,
    auth: &Option<Extension<AuthContext>>,
    headers: &HeaderMap,
    id: &str,
) -> Result<(HandoffRecord, String, bool, String), Response> {
    let (me, is_super) = match auth {
        Some(Extension(ctx)) => (ctx.user.clone(), ctx.is_super),
        None => (DEFAULT_OWNER.to_string(), true),
    };
    let rec = match st.lt.store.get_handoff(id).await {
        Ok(Some(r)) => r,
        Ok(None) => return Err(handoff_not_found(id)),
        Err(e) => return Err(error_response(e)),
    };
    if !(is_super || rec.from_user == me || rec.to_user == me) {
        return Err(handoff_not_found(id));
    }
    let actor = user_mgmt_actor(auth, headers);
    Ok((rec, me, is_super, actor))
}

/// handoff.* 审计事件落库（失败仅 warn 不阻断——[`audit_user_event`] 同
/// 款审计旁路：store 主写已提交，事件可回补；唯一例外 decline——事件是
/// 其全部写面，见 [`handoff_decline`] 内注）。
pub(crate) async fn audit_handoff_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    payload: serde_json::Value,
) {
    let e = lingtai_core::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "handoff 审计事件落库失败（主操作已提交）");
    }
}

/// handoff 动作公共 payload 键：标识三件套（id/from_user/to_user）——
/// redirected 另附 old_to/new_to、declined 另附 reason，均不含快照内容。
pub(crate) fn handoff_event_payload(rec: &HandoffRecord) -> serde_json::Value {
    serde_json::json!({
        "id": rec.id,
        "from_user": rec.from_user,
        "to_user": rec.to_user,
    })
}

/// `POST /api/handoffs/{id}/accept`：受赠人接手。**仅 to**（from/超管
/// 非 to → 403）；仅 pending（重复 accept / 终态再动 → store 状态机拒
/// → 409）。审计 `handoff.accepted`。200 + 全量 DTO。
async fn handoff_accept(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (rec, me, _is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if rec.to_user != me {
        return handoff_forbidden(format!("handoff {id}: accept 仅受赠人（to_user）可操作"));
    }
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Accepted, &actor)
        .await
    {
        Ok(updated) => {
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_ACCEPTED,
                &actor,
                handoff_event_payload(&updated),
            )
            .await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// `POST /api/handoffs/{id}/done`：完成收权。**to|from|超管 三方均可**
/// （可见性门即角色门——能看见这单的三方就是收权的相关方，越权者已在
/// [`handoff_action_ctx`] 落 404）；仅当前 accepted（pending/终态 →
/// store 状态机拒 → 409）。审计 `handoff.done`。200 + 全量 DTO。
async fn handoff_done(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (_rec, _me, _is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Done, &actor)
        .await
    {
        Ok(updated) => {
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_DONE,
                &actor,
                handoff_event_payload(&updated),
            )
            .await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// `POST /api/handoffs/{id}/cancel`：撤单。**from|超管**（to 无撤单权
/// → 403）；pending/accepted 任意在手游态可撤；**幂等**：已 cancelled
/// → 204 空体（不重复落事件）；done 是终态（状态机无 done→cancelled
/// 转移）→ store 拒 → 409。审计 `handoff.cancelled`。
async fn handoff_cancel(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let (rec, me, is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if !(is_super || rec.from_user == me) {
        return handoff_forbidden(format!(
            "handoff {id}: cancel 仅发起人（from_user）或超管可操作"
        ));
    }
    // 幂等：已 cancelled → 204 空体（重复撤单不重复落审计事件）
    if rec.status == HandoffStatus::Cancelled {
        return StatusCode::NO_CONTENT.into_response();
    }
    match st
        .lt
        .store
        .set_handoff_status(&id, HandoffStatus::Cancelled, &actor)
        .await
    {
        Ok(updated) => {
            audit_handoff_event(
                &st,
                HANDOFF_EVENT_CANCELLED,
                &actor,
                handoff_event_payload(&updated),
            )
            .await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// POST /api/handoffs/{id}/redirect 请求体：`to_user` 必填。username
/// 形态白名单**serve 侧前置校验**（R-M46-4-1：[`auth::valid_username`]
/// 形态错 → 400 [`error_response`] 通用表，在调 store 之前——修正"缺
/// to_user 键 400 / 键在形态坏 409"的内部不一致，body 输入问题统一
/// 400；store 侧 [`StoreBackend::redirect_handoff`] 白名单保留为防御
/// 纵深）。
#[derive(Deserialize)]
struct HandoffRedirectRequest {
    to_user: String,
}

/// POST /api/handoffs/{id}/decline 请求体：`reason` 可缺省（缺键 →
/// payload reason=null）可空串——均落事件。
#[derive(Deserialize)]
struct HandoffDeclineRequest {
    #[serde(default)]
    reason: Option<String>,
}

/// 动作端点 body 解析（**授权门之后**的显式解析，不用 Json 提取器）：
/// 提取器在授权判定前拒绝（缺字段/坏 JSON → 422），越权者会凭 body
/// 形态差异拿到独立响应面——行级口径（越权 404 与无行同义）要求授权
/// 先行，故走 `Bytes` + 手工解析：越权一律先落 404，body 只对过门的
/// 人生效。坏 JSON / 缺必填键 → [`CoreError::Invalid`]（调用方输入
/// 问题，调用方经 [`error_response`] 转 400 统一 JSON 形态）。
fn handoff_body_json<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, CoreError> {
    serde_json::from_slice(body)
        .map_err(|e| CoreError::Invalid(format!("请求体 JSON 解析失败：{e}")))
}

/// `POST /api/handoffs/{id}/redirect`：改派受赠人。**pending 态
/// from|超管、accepted 态仅超管**（受赠人已开工，改派是管理动作，from
/// 不再单方可改 → 403）；终态（done/cancelled）对任何可见方都不可行 →
/// 409（状态冲突优先于角色判定——store 同文案拒）。改写 to_user 并清空
/// to_machine/to_agent（原受赠人的机器/代理提示对新受赠人不再成立，
/// store 侧已实现）。审计 `handoff.redirected`（old_to/new_to）。
///
/// R-M46-4-2：期望态 CAS——store `redirect_handoff` 按**授权判定所读
/// 状态**（`rec.status`）条件 UPDATE（`AND status = expect`）：授权读值
/// 与写时状态不符（并发 accept 翻态后 from 绕过"accepted 仅超管"授权
/// 窗 / 并发改派翻态）→ 0 行命中 → `Invalid` → 409，客户端重读重判。
/// `old_to` 沿授权读值（CAS 保证读时状态 = 写时状态；同态并发改派的
/// old_to 漂移面由"改派不改状态、事件记录授权所见值"口径兜底——事件
/// 轨迹不失真的实现简者）。
/// 目标 username 形态**serve 侧前置校验**（R-M46-4-1）→ 形态错 400。
async fn handoff_redirect(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let (rec, me, is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let authorized = match rec.status {
        HandoffStatus::Pending => is_super || rec.from_user == me,
        HandoffStatus::Accepted => is_super,
        HandoffStatus::Done | HandoffStatus::Cancelled => false,
    };
    if !authorized {
        return match rec.status {
            // 终态：动作对谁都不可行——状态冲突 409 优先于角色 403
            HandoffStatus::Done | HandoffStatus::Cancelled => handoff_conflict(&format!(
                "handoff {id} 已终态（{}），不可 redirect（仅 pending/accepted）",
                rec.status.as_str()
            )),
            _ => handoff_forbidden(format!(
                "handoff {id}: redirect pending 态 = 发起人或超管、accepted 态仅超管"
            )),
        };
    }
    // 授权门全过才解析 body（越权者拿 404，body 形态差异无响应面）
    let req: HandoffRedirectRequest = match handoff_body_json(&body) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // R-M46-4-1：目标 username 形态 serve 侧前置校验（调 store 之前）——
    // body 输入问题 → 400 通用表（与缺 to_user 键 400 同形态，消除
    // "键在形态坏走 409"的动作面内部不一致）
    if !crate::auth::valid_username(&req.to_user) {
        return error_response(anyhow::Error::new(CoreError::Invalid(format!(
            "redirect 目标 username {:?} 非法：须匹配白名单 \
             ^[a-z0-9][a-z0-9_-]{{0,31}}$（小写字母/数字开头，可含连字符与下划线，至多 32 字符）",
            req.to_user
        ))));
    }
    let old_to = rec.to_user.clone();
    // 期望态 = 授权判定所读状态（pending-redirect / accepted-redirect 各
    // 传对应期望态）——store 条件 UPDATE CAS 收口并发翻态竞窗
    match st
        .lt
        .store
        .redirect_handoff(&id, &req.to_user, rec.status, &actor)
        .await
    {
        Ok(updated) => {
            let mut payload = handoff_event_payload(&updated);
            payload["old_to"] = serde_json::json!(old_to);
            payload["new_to"] = serde_json::json!(updated.to_user);
            audit_handoff_event(&st, HANDOFF_EVENT_REDIRECTED, &actor, payload).await;
            (StatusCode::OK, Json(HandoffDto::of_record(&updated))).into_response()
        }
        Err(e) => handoff_action_store_err(&id, e),
    }
}

/// `POST /api/handoffs/{id}/decline`：受赠人拒收。**仅 to 且 pending**
/// （from/超管非 to → 403；非 pending → 409——decline 只配待接手态）；
/// 单**保持 pending**（拒收是表态不改状态：受赠人不接手，发起人可改派
/// 或撤单）。审计 `handoff.declined`（含 reason）——详情 `declined`
/// additive 键即回查本事件（[`handoff_declined`]）。
///
/// 与其余四动作的审计旁路口径不同：decline 无 store 状态转移，**事件即
/// 本动作的全部写面**——落库失败 → 500（动作未生效，客户端可见可重试），
/// 不做 warn 放行（静默丢拒收等于动作假成功）。body 可整体缺席（空体 =
/// reason 缺省 null；[`handoff_body_json`] 授权门后解析）。
async fn handoff_decline(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let (rec, me, _is_super, actor) = match handoff_action_ctx(&st, &auth, &headers, &id).await {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if rec.to_user != me {
        return handoff_forbidden(format!("handoff {id}: decline 仅受赠人（to_user）可操作"));
    }
    if rec.status != HandoffStatus::Pending {
        return handoff_conflict(&format!(
            "handoff {id} 非 pending（当前 {}），decline 仅配 pending",
            rec.status.as_str()
        ));
    }
    // 授权门全过才解析 body；空体（全空白）容忍 = reason 缺省 null
    let req = if body.iter().all(|b| b.is_ascii_whitespace()) {
        HandoffDeclineRequest { reason: None }
    } else {
        match handoff_body_json::<HandoffDeclineRequest>(&body) {
            Ok(r) => r,
            Err(e) => return error_response(anyhow::Error::new(e)),
        }
    };
    let mut payload = handoff_event_payload(&rec);
    payload["reason"] = serde_json::json!(req.reason);
    let e = lingtai_core::model::NewEvent {
        kind: HANDOFF_DECLINED_EVENT.to_string(),
        actor: actor.to_string(),
        payload,
    };
    match lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        Ok(_) => (StatusCode::OK, Json(HandoffDto::of_record(&rec))).into_response(),
        Err(err) => error_response(err),
    }
}

// ---- M86（spec 2026-11-28 A3，T4）：矛盾审阅队列 + 人工裁决终态 ----

/// `GET /api/conflicts` 查询参数：`status`（open 缺省 | resolved |
/// dismissed | all——brief 三值外补 dismissed：终态两支各自可筛，all
/// 全量兜底）+ `owner`（超管/无鉴权可用；普通用户硬门）+ `limit`（钳
/// [1,100] 缺省 20，列表惯例）。
#[derive(Deserialize)]
struct ConflictListQuery {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

/// 队列/裁决响应行投影（`HandoffDto` 同款 serve 侧 DTO——core 行不带
/// serde）：全字段透出（治理审计面；evidence 已是 redact 通道产物）。
fn conflict_dto(r: &ConflictRecord) -> serde_json::Value {
    serde_json::json!({
        "id": r.id,
        "owner": r.owner,
        "kind": r.kind.as_str(),
        "left_id": r.left_id,
        "right_id": r.right_id,
        "status": r.status.as_str(),
        "evidence": r.evidence,
        "resolution": r.resolution,
        "resolved_by": r.resolved_by,
        "resolved_at": r.resolved_at,
        "created_at": r.created_at,
    })
}

/// `GET /api/conflicts`（M86 A3）：审阅队列。**owner 门**（M53
/// transcripts 列表形态 + 一处有意收严）：超管/无鉴权（`scope_view()`
/// None）owner 入参可用、缺省全量；普通用户硬门本人库——与 M53 的
/// 「入参无视」不同，**显式 `owner=他人` → 403 指认**（治理裁决面：
/// 显式索取他人队列是越权意图，不是拼错过滤参数——裁定记 T4 报告）。
/// 裸数组响应，`created_at DESC`（DAO 确定性序）。
async fn conflicts_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Query(p): Query<ConflictListQuery>,
) -> Response {
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 空串守卫（七参 transcripts 同款文案口径：显式拒绝而非静默忽略）
    for (name, v) in [("status", &p.status), ("owner", &p.owner)] {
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
    let statuses = match p.status.as_deref() {
        None | Some("open") => vec![ConflictStatus::Open],
        Some("resolved") => vec![ConflictStatus::Resolved],
        Some("dismissed") => vec![ConflictStatus::Dismissed],
        Some("all") => Vec::new(),
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `status` must be one of open|resolved|dismissed|all, \
                         got {other:?}"
                    )
                })),
            )
                .into_response();
        }
    };
    // owner 门三态（见函数文档）
    let owner = match guard.scope_view() {
        Some(view) => match p.owner.as_deref() {
            None => Some(view.user),
            Some(o) if o == view.user => Some(view.user),
            Some(_) => {
                return (
                    StatusCode::FORBIDDEN,
                    Json(serde_json::json!({
                        "error": "conflicts queue: 普通用户仅可访问本人库（owner=本人）\
                                  ；显式指定他人 owner 被拒"
                    })),
                )
                    .into_response();
            }
        },
        None => p.owner,
    };
    let limit = p.limit.unwrap_or(20).clamp(1, 100);
    match st
        .lt
        .store
        .list_conflicts(owner.as_deref(), &statuses, limit)
        .await
    {
        Ok(rows) => (
            StatusCode::OK,
            Json(rows.iter().map(conflict_dto).collect::<Vec<_>>()),
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

/// `POST /api/conflicts/{id}/resolve` body：`action`（confirm|dismiss，
/// 必填）+ `keep`（left|right，可选——仅双侧 confirm 消费，形态对合在
/// 门面 [`lingtai_core::Lingtai::resolve_conflict`]）。
#[derive(Deserialize)]
struct ConflictResolveRequest {
    action: String,
    #[serde(default)]
    keep: Option<String>,
}

/// 403（conflicts 面构造，`handoff_forbidden` 同款：可见性门已过、仅缺
/// 归属——存在性已暴露无需遮蔽）。
fn conflict_forbidden(msg: String) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

/// 裁决端点 store/门面错误映射：`NotFound` → 404（无行）；`
/// IllegalTransition` → **409**（两形态：已裁决再裁 / 目标记忆态不符
/// ——状态机冲突语义，`handoff_conflict` 同款手动构造，不走
/// `Invalid`→400 通用表）；`Invalid`（keep 形态对合——资源形态耦合的
/// 入参）→ 400；其余 [`error_response`] 通用表。
fn conflict_action_err(e: anyhow::Error) -> Response {
    match e.downcast_ref::<CoreError>() {
        Some(CoreError::NotFound(m)) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": m })),
        )
            .into_response(),
        Some(CoreError::IllegalTransition(m)) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": m })),
        )
            .into_response(),
        _ => error_response(e),
    }
}

/// `POST /api/conflicts/{id}/resolve`（M86 A3）：人工裁决终态。owner 门
/// （读行 → 普通用户 × 他人行 → 403；无行 → 404）→ body 值域（action/
/// keep 非 Enum 值 → 400）→ 门面 [`lingtai_core::Lingtai::resolve_conflict`]
/// （形态对合 400 + 状态机 409 + 事务迁移 + 索引同步 + 审计事件）。
/// actor 沿 M80 口径：有身份 `human:<user>`，无鉴权回落
/// `x-lingtai-actor` 头 / `human:anonymous`（[`user_mgmt_actor`]）。
async fn conflict_resolve(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<ConflictResolveRequest>,
) -> Response {
    let guard = match guard_of(&st, auth.clone()).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // owner 门先于 body 值域（handoff 动作端点同序：越权者拿 403/404，
    // body 形态差异无泄露面；Json 提取器的 422 形态面在 handler 之前，
    // 属 axum 固有顺序）
    let row = match st.lt.store.get_conflict(&id).await {
        Ok(Some(r)) => r,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("conflict {id} not found") })),
            )
                .into_response();
        }
        Err(e) => return error_response(e),
    };
    if let Some(view) = guard.scope_view() {
        if row.owner != view.user {
            return conflict_forbidden(format!("conflict {id}: 普通用户仅可裁决本人库的矛盾记录"));
        }
    }
    let action = match ConflictAction::parse(&body.action) {
        Some(a) => a,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "action must be \"confirm\" or \"dismiss\", got {:?}",
                        body.action
                    )
                })),
            )
                .into_response();
        }
    };
    let keep = match body.keep.as_deref() {
        None => None,
        Some("left") => Some(ConflictSide::Left),
        Some("right") => Some(ConflictSide::Right),
        Some(other) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("keep must be \"left\" or \"right\", got {other:?}")
                })),
            )
                .into_response();
        }
    };
    let actor = user_mgmt_actor(&auth, &headers);
    match st.lt.resolve_conflict(&id, action, keep, &actor).await {
        Ok(rec) => (StatusCode::OK, Json(conflict_dto(&rec))).into_response(),
        Err(e) => conflict_action_err(e),
    }
}

// ---- M86 A4：dream runs 只读观测端点（spec 2026-11-28，T5）----

/// 每 run 聚合的事件预算（列表路由取回窗口 = limit × 本值）：一轮 ≤
/// 九个 dream.* kind 各一（多 owner 轮 encode 逐 owner 分事件），16
/// 覆盖常规轮；超预算的深 run 在窗口内截尾（按 run_id 聚合不分裂，
/// 尾段 pass 缺席——低频形态，记 T5 报告）。
const DREAM_RUN_EVENT_BUDGET: u32 = 16;

/// 明细路由的单 run 取回上限（run 事件数为个位数量级，防御性上限）。
const DREAM_RUN_DETAIL_LIMIT: u32 = 512;

/// `GET /api/dream/runs` 查询参数。
#[derive(Deserialize)]
struct DreamRunsQuery {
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

/// `GET /api/dream/runs?limit=`（M86 A4）：dream run 聚合列表——events
/// 按 dream.* 倒序按 payload `run_id` 聚合，`limit` = 返回 run 行数上限
/// （缺省 20，钳 1..=100——conflicts 面同款）。裸数组响应
/// （`conflicts_list` 先例），最新 run 在前。**门形态沿 `/api/stats`**
/// （M9-T3 已认证全局门：跨 owner 只读观测聚合，reader 可见——内网
/// 口径；中间件 401 已拒未认证，handler 无逐 scope 判定）。
async fn dream_runs_list(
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

/// `GET /api/dream/runs/{id}`（M86 A4）：单 run 全明细——run_id 精确
/// 过滤直取（SQL 侧 payload 键过滤，不受列表取回窗口深度限制）；
/// 未知 id / A4 前历史事件（无 run_id）→ 404。
async fn dream_run_detail(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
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
        .list_events_by_kind(lingtai_core::EVENT_MEMORIES_APPROVED, AUTO_REVIEW_SCAN)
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
        .list_events_by_kind(lingtai_core::EVENT_CONFLICT_OPENED, AUTO_REVIEW_SCAN)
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
        .list_events_by_kind(lingtai_core::EVENT_MEMORY_FEEDBACK, AUTO_REVIEW_SCAN)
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
/// M9-T3：跨库只读聚合走**已认证全局门**（无逐 scope 判定——内网口径，
/// reader 可见，README 治理节注明；中间件 401 已拒未认证）。
/// 反馈隔离回流段扫描窗（与 [`AUTO_REVIEW_SCAN`] 同口径独立常量）。
const FEEDBACK_SCAN: u32 = 2000;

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
        .list_events_by_kind(lingtai_core::EVENT_CONFLICT_OPENED, FEEDBACK_SCAN)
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
    let (mut confirm, mut dismiss) = (0u64, 0u64);
    for ev in lt
        .store
        .list_events_by_kind(lingtai_core::EVENT_CONFLICT_RESOLVED, FEEDBACK_SCAN)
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
        .list_events_by_kind(lingtai_core::EVENT_MEMORY_FEEDBACK, FEEDBACK_SCAN)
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

async fn stats(State(st): State<Arc<AppState>>) -> Response {
    let combined = async {
        let v = stats_view(&st.lt).await?;
        let auto_review = auto_review_segment(&st.lt).await?;
        let feedback = feedback_segment(&st.lt).await?;
        // M96（T4，spec §七）：prospective 两键——pending（挂账未触发，
        // 无状态门——「配了没反应」排障面）+ fired_24h（24h 窗口内已
        // 触发未 ack）。now 服务端取（due_sched tick 同款形态）；dream
        // 五键不动（accept-m7 冻结断言）。
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let (pending, fired_24h) = st.lt.store.prospective_stats(&now).await?;
        anyhow::Ok((v, auto_review, feedback, pending, fired_24h))
    }
    .await;
    match combined {
        Ok((v, auto_review, feedback, pending, fired_24h)) => {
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
                    "auto_review": auto_review,
                    "feedback": feedback,
                    // M96（T4，spec §七）：additive 顶层段——排障定位
                    // 「配了没反应」：pending 不动 = 没进扫描面（pending
                    // 待审），fired_24h 有数 = fire 了没消费。
                    "prospective": {
                        "pending": pending,
                        "fired_24h": fired_24h,
                    },
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- M95（O-4 裁定）：GET /api/events 事件游标增量读 ----

/// （M95 终审 F-1，R-M95-F-1）events 路由 kind 白名单：记忆变更四类
/// （dream 自动批准 / rewrite 联动失效 / M51 两提案 apply）+ M96 due/ack
/// 两类（到期触发与消费确认——spec §五：hooks/listen/webhook 三消费面
/// 共用的事件流；常量单源 core，勿手抄字符串）。其余 kind（feedback /
/// 提案 proposed / webhook 审计 / conflicts.opened 等）不出路由——
/// authed 恒可读的路由面只放记忆变更行。
const EVENTS_ROUTE_KINDS: [&str; 6] = [
    lingtai_core::EVENT_MEMORIES_APPROVED,
    lingtai_core::EVENT_MEMORIES_INVALIDATED,
    lingtai_core::EVENT_MEMORY_EDIT_APPLIED,
    lingtai_core::EVENT_MEMORY_DEPRECATE_APPLIED,
    // M96（T4，spec §五）：due→ack 成对入白名单（消费确认闭环的事件面）
    lingtai_core::backend::MEMORY_DUE_EVENT_KIND,
    lingtai_core::backend::MEMORY_ACK_EVENT_KIND,
];

/// （M95 终审 F-1）payload 投影白名单键：id 三键 + M96 `trigger_at`
/// （due 事件的呈现键——到期时刻对订阅方有信息量；**body 永不出**——
/// events 路由是 skills 订阅面，正文经 MCP `mem_get` 按需取，沿 M95
/// 跨租户泄露教训）。query/signal/reason/pipeline/proposal_id/scope 等
/// 一律不回显（检索原文等用户输入与管理面配置字段不出 authed 恒可读
/// 的路由面——跨租户泄露面收敛）。
const EVENTS_PAYLOAD_ALLOW_KEYS: [&str; 4] = ["memory_id", "target_id", "memory_ids", "trigger_at"];

/// payload 白名单投影：在 serde_json Value 上重建 object，仅保留白名单键
/// （缺键跳过；非 object payload → 空 object；envelope {id, kind, actor,
/// at} 不在投影域内）。
fn project_event_payload(payload: &serde_json::Value) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    if let Some(obj) = payload.as_object() {
        for key in EVENTS_PAYLOAD_ALLOW_KEYS {
            if let Some(v) = obj.get(key) {
                out.insert(key.to_string(), v.clone());
            }
        }
    }
    serde_json::Value::Object(out)
}

/// 入参：`after` = 事件 ULID 游标（缺省/空 = 从头——core 原语同口径，
/// 不透明游标不校验字形）；`limit` 缺省 100，钳 [1,500]（u32 形参负数/
/// 溢出由 Query 提取器 400 拒收）。
#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

/// GET /api/events：事件游标增量读 `{events, next}`——webhook 投递面
/// `list_events_since` 的 REST 形态（同一游标原语，O-4 裁定），MCP 订阅
/// listen 循环 rest 网关形态的数据源。（M95 终审 F-1）行限记忆变更类
/// kind（[`EVENTS_ROUTE_KINDS`]——M95 四类 + M96 due/ack 两类），payload
/// 投影为白名单键（[`EVENTS_PAYLOAD_ALLOW_KEYS`]——id 三键 + M96
/// trigger_at），无正文/无用户输入回显/无管理面配置字段；`Event` 无
/// serde derive → `json!` 手拼，stats handler 同款先例。`next` = **原始
/// 批**批末 id（kind 过滤不回退游标——webhook 投递面同款语义：被滤
/// kind 照推游标，下批不重读、不漏行）。空原始批 next = null。已认证
/// 全局门（stats 同款——本树 auth_mw 统一 401 早退，不做逐 scope 判定）。
async fn events_list(State(st): State<Arc<AppState>>, Query(p): Query<EventsQuery>) -> Response {
    let after = p.after.unwrap_or_default();
    let after = after.trim();
    let limit = p.limit.unwrap_or(100).clamp(1, 500);
    match st.lt.store.list_events_since(after, limit).await {
        Ok(evs) => {
            let events: Vec<serde_json::Value> = evs
                .iter()
                .filter(|e| EVENTS_ROUTE_KINDS.contains(&e.kind.as_str()))
                .map(|e| {
                    serde_json::json!({
                        "id": e.id,
                        "kind": e.kind,
                        "actor": e.actor,
                        "payload": project_event_payload(&e.payload),
                        "at": e.at,
                    })
                })
                .collect();
            let next = evs
                .last()
                .map(|e| serde_json::json!(e.id))
                .unwrap_or(serde_json::Value::Null);
            (
                StatusCode::OK,
                Json(serde_json::json!({ "events": events, "next": next })),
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
             （与 users 表 username 同口径）"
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

// ---- M44（spec Part C，R-M44-5）：project_team 归属管理端点（仅超管，/api/acl 同款门） ----

/// project_team 审计事件两类（actor=请求者身份；payload 含 project/team，
/// 不含凭证）。
pub(crate) const PROJECT_TEAM_EVENT_SET: &str = "project.team.set";
pub(crate) const PROJECT_TEAM_EVENT_DELETE: &str = "project.team.delete";

/// project_team 行 wire 形态（字段序 project/team/created_at/modified_at，
/// 与 DAO 行同源）。
#[derive(serde::Serialize)]
struct ProjectTeamDto {
    project: String,
    team: String,
    created_at: String,
    modified_at: String,
}

/// 归属写入入参归一校验（沿 [`acl_set_validate`] 形态）：project slug
/// （非空/无冒号/≤64 chars）+ team 两段 `team:<name>`（name 非空 ≤64）；
/// 用户可读错误消息（REST 400 体同源）。
pub(crate) fn project_team_validate(project: &str, team: &str) -> Result<(String, String), String> {
    let p = project.trim().to_string();
    if p.is_empty() || p.contains(':') || p.chars().count() > 64 {
        return Err(format!(
            "project {project:?} 非法：非空/无冒号/≤64 chars（slug）"
        ));
    }
    let t = team.trim().to_string();
    let segs: Vec<&str> = t.split(':').collect();
    if segs.len() != 2 || segs[0] != "team" || segs[1].is_empty() || segs[1].chars().count() > 64 {
        return Err(format!("team {team:?} 非法：须为两段 team:<name> 形态"));
    }
    Ok((p, t))
}

/// GET /api/project-team：全量归属行（`project` 升序，DAO 同序直传）。
async fn project_team_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_project_team().await {
        Ok(rows) => {
            let dtos: Vec<ProjectTeamDto> = rows
                .iter()
                .map(|r| ProjectTeamDto {
                    project: r.project.clone(),
                    team: r.team.clone(),
                    created_at: r.created_at.clone(),
                    modified_at: r.modified_at.clone(),
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// PUT /api/project-team/{project} body `{team}`：UPSERT 后回读行 DTO
/// （DAO 写入返回 `()`，`created_at`/`modified_at` 库内定——回读取实，
/// users 管理面 200 行回显同语义）；审计 `project.team.set`。
#[derive(Deserialize)]
struct PutProjectTeamRequest {
    team: String,
}

async fn project_team_put(
    State(st): State<Arc<AppState>>,
    Path(project): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<PutProjectTeamRequest>,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    let (project, team) = match project_team_validate(&project, &req.team) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // 天花板收口点 3（spec §4，R-M48-4）：挂/改映射前双侧校验，两侧均取库内
    // 现值（project 无行 = internal 缺省），违例 409 列明细，不静默改写：
    // ①既有映射全量扫（库面倒挂存量防御——brief 收口口径）；
    // ②目标对直判——新映射不在库面，①扫不到，是 spec「目标 team private 且
    //   该 project 档位更开放 → 409」的唯一防线（PF-1 教义：不变式在每个
    //   可能破坏它的写入点收口）。
    // DAO 的 project 是裸 slug，override/查表统一 project:{slug} 全形与
    // scope_meta 行对齐（[`ceiling_violations`] 同口径）。
    let proj_scope = format!("project:{project}");
    let metas = match st.lt.store.list_scope_meta().await {
        Ok(m) => m,
        Err(e) => return error_response(e),
    };
    let vis_of = |scope: &str| {
        metas
            .iter()
            .find(|m| m.scope == scope)
            .map(|m| m.visibility)
            .unwrap_or(Visibility::Internal)
    };
    let (pv, tv) = (vis_of(&proj_scope), vis_of(&team));
    let mut violations =
        match ceiling_violations(&st, Some((&proj_scope, pv)), Some((&team, tv))).await {
            Ok(vs) => vs,
            Err(e) => return error_response(e),
        };
    // 目标对违例且未被①点名（既有映射重挂场景①已列）时补入
    if pv.more_open_than(&tv) && !violations.iter().any(|(p, t)| p == &project && t == &team) {
        violations.push((project.clone(), team.clone()));
    }
    if !violations.is_empty() {
        return ceiling_too_open(&violations);
    }
    match st.lt.store.set_project_team(&project, &team).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 audit_user_event）
            let actor = user_mgmt_actor(&auth, &headers);
            audit_project_team_event(&st, PROJECT_TEAM_EVENT_SET, &actor, &project, Some(&team))
                .await;
            // 回读组装响应（UPSERT 刚落行，list 必含该 project）
            let row = st
                .lt
                .store
                .list_project_team()
                .await
                .ok()
                .and_then(|rows| rows.into_iter().find(|r| r.project == project));
            match row {
                Some(r) => (
                    StatusCode::OK,
                    Json(ProjectTeamDto {
                        project: r.project,
                        team: r.team,
                        created_at: r.created_at,
                        modified_at: r.modified_at,
                    }),
                )
                    .into_response(),
                None => error_response(anyhow::anyhow!(
                    "project_team 行回读缺失（写入刚成功）：{project}"
                )),
            }
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/project-team/{project}：删行；行不存在同 204（幂等，与
/// acl_delete 同口径）；审计 `project.team.delete`。
async fn project_team_delete(
    State(st): State<Arc<AppState>>,
    Path(project): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = acl_management_denied(auth.as_deref()) {
        return denied;
    }
    let project = project.trim().to_string();
    match st.lt.store.delete_project_team(&project).await {
        Ok(()) => {
            let actor = user_mgmt_actor(&auth, &headers);
            audit_project_team_event(&st, PROJECT_TEAM_EVENT_DELETE, &actor, &project, None).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

/// project_team 审计事件落库（payload：set `{project, team}` / delete
/// `{project}`；失败仅 warn 不阻断管理操作——[`audit_user_event`] 同款
/// 审计旁路口径）。REST 三端点与 UI /project-team 页（M44 Task 6）共用。
pub(crate) async fn audit_project_team_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    project: &str,
    team: Option<&str>,
) {
    let payload = match team {
        Some(t) => serde_json::json!({ "project": project, "team": t }),
        None => serde_json::json!({ "project": project }),
    };
    let e = lingtai_core::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "project_team 审计事件落库失败（主操作已提交）");
    }
}

// ---- M48（spec §5）：团队成员管理端点（仅超管，/api/acl 同款门） ----

/// team_members 审计事件三类（actor=请求者身份；payload 最小化含 team/user
/// ——added/changed 另带 role，removed 不带——行已删，无角色可记）。
pub(crate) const TEAM_EVENT_MEMBER_ADDED: &str = "team.member_added";
pub(crate) const TEAM_EVENT_MEMBER_REMOVED: &str = "team.member_removed";
pub(crate) const TEAM_EVENT_MEMBER_ROLE_CHANGED: &str = "team.member_role_changed";

/// 团队根 wire 形态（GET /api/teams 聚合行）。
#[derive(serde::Serialize)]
struct TeamSummaryDto {
    team: String,
    members: usize,
    visibility: &'static str, // scope_meta 缺行 = internal（缺省档）
}

/// team_members 行 wire 形态（字段序 team/user/role/created_at/modified_at，
/// 与 DAO 行同源）。
#[derive(serde::Serialize)]
struct TeamMemberDto {
    team: String,
    user: String,
    role: &'static str,
    created_at: String,
    modified_at: String,
}

/// team_members 写入入参归一校验（沿 [`acl_set_validate`] 形态）：team 全形
/// 两段 `team:<name>` + name/user 走 username 白名单同口径 + role 解析；
/// 用户可读错误消息（REST 400 体同源）。
///
/// **写侧白名单是 `personal:alice` 形态成员行的唯一防线**（M48 移交硬要求）：
/// role_for 第三层成员通道不做前缀校验——若放过非 `team:` 前缀的成员行，
/// 成员默认会在 personal 判主前命中他人 personal 子树（越权）。team 根名
/// 白名单与 user 名同口径（[`crate::auth::valid_username`]）——白名单禁
/// `%`（通配符）与冒号；`_` 合法——子树匹配走 substr 字节序等值（非
/// LIKE），通配符语义不适用（与 personal 通道 M10-B 同口径）。
pub(crate) fn team_member_validate(
    team: &str,
    user: &str,
    role: &str,
) -> Result<(String, String, Role), String> {
    let t = team.trim().to_string();
    if !t.starts_with("team:")
        || !crate::auth::valid_username(t.strip_prefix("team:").unwrap_or(""))
    {
        return Err(format!(
            "team {team:?} 非法：team:<name> 两段根，name 走 \
             ^[a-z0-9][a-z0-9_-]{{0,31}}$ 白名单"
        ));
    }
    let u = user.trim().to_string();
    if !crate::auth::valid_username(&u) {
        return Err(format!(
            "user {user:?} 非法：走 ^[a-z0-9][a-z0-9_-]{{0,31}}$ 白名单"
        ));
    }
    let r = Role::from_str(role.trim()).map_err(|e| e.to_string())?;
    Ok((t, u, r))
}

/// team_members 审计事件落库（payload `{team, user[, role]}`；失败仅 warn
/// 不阻断管理操作——[`audit_project_team_event`] 同款审计旁路口径）。REST
/// PUT/DELETE 端点共用。
pub(crate) async fn audit_team_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    team: &str,
    user: &str,
    role: Option<&str>,
) {
    let mut payload = serde_json::json!({ "team": team, "user": user });
    if let Some(r) = role {
        payload["role"] = serde_json::json!(r);
    }
    let e = lingtai_core::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "team 审计事件落库失败（主操作已提交）");
    }
}

/// GET /api/teams：团队根聚合（team_members 成员行 ∪ scope_meta 的 `team:`
/// 根，distinct 升序）；members = 该根成员行数，visibility = scope_meta 档位
/// （缺行 = internal 缺省档）。`project:` 根不属于团队面，不进本列表。
async fn teams_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    match (
        st.lt.store.list_team_members().await,
        st.lt.store.list_scope_meta().await,
    ) {
        (Ok(members), Ok(metas)) => {
            // 根集合：成员行根 ∪ scope_meta 的 team: 根（member DAO 行
            // 已是两段全形，白名单收口见 team_member_validate）
            let mut roots: Vec<String> = members.iter().map(|r| r.team.clone()).collect();
            roots.extend(
                metas
                    .iter()
                    .map(|m| m.scope.clone())
                    .filter(|s| s.starts_with("team:")),
            );
            roots.sort();
            roots.dedup();
            let dtos: Vec<TeamSummaryDto> = roots
                .iter()
                .map(|root| TeamSummaryDto {
                    team: root.clone(),
                    members: members.iter().filter(|r| &r.team == root).count(),
                    visibility: metas
                        .iter()
                        .find(|m| &m.scope == root)
                        .map(|m| m.visibility.as_str())
                        .unwrap_or("internal"), // scope_meta 缺行 = internal 缺省档
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        (Err(e), _) | (_, Err(e)) => error_response(e),
    }
}

/// GET /api/teams/{team}/members：单团队成员行（DAO `(team, user)` 升序，
/// 同序直传——project_team_list 先例）；team 不做白名单校验（纯读面，任意
/// 形态查不到行 = 空列表）。
async fn team_members_list(
    State(st): State<Arc<AppState>>,
    Path(team): Path<String>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_team_members().await {
        Ok(rows) => {
            let dtos: Vec<TeamMemberDto> = rows
                .iter()
                .filter(|r| r.team == team)
                .map(|r| TeamMemberDto {
                    team: r.team.clone(),
                    user: r.user.clone(),
                    role: r.role.as_str(),
                    created_at: r.created_at.clone(),
                    modified_at: r.modified_at.clone(),
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// PUT /api/teams/{team}/members/{user} body `{role}`：UPSERT 成员行后 200
/// 回读行 DTO（`created_at`/`modified_at` 库内定——回读取实，
/// project_team_put 同语义）；审计 added/changed 二分判定用**写前**
/// `list_team_members()` 查一次——同 `(team, user)` 既有行 =
/// `member_role_changed`，否则 `member_added`。
#[derive(Deserialize)]
struct PutTeamMemberRequest {
    role: String,
}

async fn team_member_put(
    State(st): State<Arc<AppState>>,
    Path((team, user)): Path<(String, String)>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<PutTeamMemberRequest>,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    let (team, user, role) = match team_member_validate(&team, &user, &req.role) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // 写前查一次：既有行 → 角色变更，否则新增（审计事件二分判定）
    let existed = matches!(
        st.lt.store.list_team_members().await,
        Ok(rows) if rows.iter().any(|r| r.team == team && r.user == user)
    );
    let role_str = role.as_str(); // upsert 按值消费 Role，审计串先取
    match st.lt.store.upsert_team_member(&team, &user, role).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 audit_user_event）
            let actor = user_mgmt_actor(&auth, &headers);
            let kind = if existed {
                TEAM_EVENT_MEMBER_ROLE_CHANGED
            } else {
                TEAM_EVENT_MEMBER_ADDED
            };
            audit_team_event(&st, kind, &actor, &team, &user, Some(role_str)).await;
            // 回读组装响应（UPSERT 刚落行，list 必含该 (team, user)）
            let row = st
                .lt
                .store
                .list_team_members()
                .await
                .ok()
                .and_then(|rows| rows.into_iter().find(|r| r.team == team && r.user == user));
            match row {
                Some(r) => (
                    StatusCode::OK,
                    Json(TeamMemberDto {
                        team: r.team,
                        user: r.user,
                        role: r.role.as_str(),
                        created_at: r.created_at,
                        modified_at: r.modified_at,
                    }),
                )
                    .into_response(),
                None => error_response(anyhow::anyhow!(
                    "team_members 行回读缺失（写入刚成功）：{team}/{user}"
                )),
            }
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/teams/{team}/members/{user}：删行；行不存在同 204（幂等，
/// acl_delete/project_team_delete 同口径——Ok 即审计 `team.member_removed`）。
async fn team_member_delete(
    State(st): State<Arc<AppState>>,
    Path((team, user)): Path<(String, String)>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = team_management_denied(auth.as_deref()) {
        return denied;
    }
    let (team, user) = (team.trim().to_string(), user.trim().to_string());
    match st.lt.store.delete_team_member(&team, &user).await {
        Ok(()) => {
            let actor = user_mgmt_actor(&auth, &headers);
            audit_team_event(&st, TEAM_EVENT_MEMBER_REMOVED, &actor, &team, &user, None).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

// ---- M48（spec §4/§5）：scope_meta 档位端点 + 天花板四收口（R-M48-4，仅超管） ----

/// scope_meta 审计事件（actor=请求者身份；payload 最小化 {scope, visibility}——
/// spec §5 口径，team.* 事件同型）。
pub(crate) const SCOPE_META_EVENT_VISIBILITY_CHANGED: &str = "scope_meta.visibility_changed";

/// scope_meta 写入校验：两段根形态 + team/project 前缀 + name 白名单；
/// personal:* 拒绝（400）——personal 私有语义独立不可改档（spec §4）。
/// name 白名单即通配符禁令：`%` 非法（通配符）——子树匹配走 substr 字节序
/// 等值（T6 修复轮，spec §2.2），通配符语义不适用（与成员通道 M10-B 同口径）；
/// `_` 合法。M48 移交硬要求（T5 Minor-2）：Private 行若存三段 scope，
/// `two_seg_root` 比对会静默失效——故此处 enforce 两段根全形。
pub(crate) fn scope_meta_validate(
    scope: &str,
    visibility: &str,
) -> Result<(String, Visibility), String> {
    let s = scope.trim().to_string();
    if s.starts_with("personal:") {
        return Err(format!(
            "scope {scope:?} 非法：personal scope 不参与档位(spec §4)"
        ));
    }
    let segs: Vec<&str> = s.split(':').collect();
    if segs.len() != 2
        || segs.iter().any(|x| x.is_empty())
        || (segs[0] != "team" && segs[0] != "project")
        || !segs[1]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        || segs[1].is_empty()
        || segs[1].chars().count() > 31
    {
        return Err(format!(
            "scope {scope:?} 非法：须为两段根 team:<name> / project:<slug>"
        ));
    }
    let v = Visibility::parse(visibility)
        .map_err(|_| format!("visibility {visibility:?} 非法 (allowed: private | internal)"))?;
    Ok((s, v))
}

/// 天花板违例判定（M48 R-M48-4，spec §4）：对每个相关映射，project 侧
/// 生效档位 > team 侧生效档位 → 违例。override 传 Some((scope, 目标档))
/// 表示该侧以目标档替换现值（None = 库内现值；缺行 = internal 缺省）。
///
/// 违例元组沿 DAO 行原样回传（project 为裸 slug，team 为两段全形）——409
/// 明细与 /api/project-team 管理面同一身份口径。比对注意：DAO 的
/// [`lingtai_core::backend::ProjectTeamRow`] project 是裸 slug，而
/// scope_meta 行与 override scope 是两段全形——查表与 override 匹配前统一
/// `project:{slug}` 全形（brief 原稿直接以 m.project 查 metas，裸 slug 永不
/// 命中 = 四收口静默失效 + 私有 team 恒误报，计划缺陷；M44 行契约为准）。
/// `pub(crate)`：REST 四收口端点之外，UI 面同判复用（Task 8 `/teams` meta
/// 表单 + `/project-team/set` 绕过面收口——UI 写点与 REST 同套判定）。
pub(crate) async fn ceiling_violations(
    st: &Arc<AppState>,
    project_override: Option<(&str, Visibility)>,
    team_override: Option<(&str, Visibility)>,
) -> anyhow::Result<Vec<(String, String)>> {
    use lingtai_core::backend::StoreBackend;
    let maps = StoreBackend::list_project_team(&*st.lt.store).await?;
    let metas = StoreBackend::list_scope_meta(&*st.lt.store).await?;
    let vis = |scope: &str| {
        metas
            .iter()
            .find(|m| m.scope == scope)
            .map(|m| m.visibility)
            .unwrap_or(Visibility::Internal)
    };
    let mut out = Vec::new();
    for m in maps {
        let proj_scope = format!("project:{}", m.project);
        let pv = match &project_override {
            Some((s, v)) if *s == proj_scope => *v,
            _ => vis(&proj_scope),
        };
        let tv = match &team_override {
            Some((s, v)) if *s == m.team => *v,
            _ => vis(&m.team),
        };
        if pv.more_open_than(&tv) {
            out.push((m.project, m.team));
        }
    }
    Ok(out)
}

/// 天花板 409 响应体（spec §4：违规 409 + 响应体列违例明细，不级联、
/// 不静默改写——violations 逐项 {project, team}）。
fn ceiling_too_open(violations: &[(String, String)]) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": "ceiling violation: project visibility must not exceed mapped team (spec §4)",
            "violations": violations.iter().map(|(p, t)| serde_json::json!({"project": p, "team": t})).collect::<Vec<_>>(),
        })),
    )
        .into_response()
}

/// scope_meta 行 wire 形态（GET /api/scope-meta 清单行；字段序
/// scope/visibility）。
#[derive(serde::Serialize)]
struct ScopeMetaDto {
    scope: String,
    visibility: &'static str,
    /// v23（2026-12-01）：scope 备注（项目/团队人读说明；NULL = 无）。
    note: Option<String>,
}

/// GET /api/scope-meta：全量档位行（scope 升序，DAO 同序直传——
/// project_team_list 同款）。
async fn scope_meta_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = scope_meta_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_scope_meta().await {
        Ok(rows) => {
            let dtos: Vec<ScopeMetaDto> = rows
                .iter()
                .map(|r| ScopeMetaDto {
                    scope: r.scope.clone(),
                    visibility: r.visibility.as_str(),
                    note: r.note.clone(),
                })
                .collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// PUT /api/scope-meta/{scope} body `{visibility}`：设档——spec §4 收口点 1
/// （`project:*` 调档查映射 team）/ 收口点 2（`team:*` 收紧反查映射
/// project），违例 409 列明细；通过 → UPSERT → 200 回 `{scope, visibility}`
/// → 审计 `scope_meta.visibility_changed`。
#[derive(Deserialize)]
struct PutScopeMetaRequest {
    visibility: String,
    /// v23：备注——缺省（键不在）= 保留旧值；显式传串（含空串）= 覆盖。
    #[serde(default)]
    note: Option<String>,
}

async fn scope_meta_put(
    State(st): State<Arc<AppState>>,
    Path(scope): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<PutScopeMetaRequest>,
) -> Response {
    if let Some(denied) = scope_meta_management_denied(auth.as_deref()) {
        return denied;
    }
    let (s, v) = match scope_meta_validate(&scope, &req.visibility) {
        Ok(v) => v,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // 天花板（R-M48-4，spec §4 收口点 1/2）：本侧以目标档、映射对侧以库内
    // 现值（缺行 = internal 缺省）参与判定——project 调档查所属 team，
    // team 收紧反查映射 project
    let violations = if s.starts_with("project:") {
        ceiling_violations(&st, Some((&s, v)), None).await
    } else {
        ceiling_violations(&st, None, Some((&s, v))).await
    };
    match violations {
        Ok(vs) if !vs.is_empty() => return ceiling_too_open(&vs),
        Ok(_) => {}
        Err(e) => return error_response(e),
    }
    // v23 note 保留语义：键不在（None）→ 沿用旧行备注（旧 UI / 旧脚本
    // 只调档不丢备注）；显式 Some（含空串）→ 覆盖。旧值读 list 全量过
    // 滤（档位表行数 = 治理域规模，量级可忽略）。
    let note_owned = match &req.note {
        Some(n) => Some(n.clone()),
        None => st
            .lt
            .store
            .list_scope_meta()
            .await
            .ok()
            .and_then(|rows| rows.into_iter().find(|r| r.scope == s).and_then(|r| r.note)),
    };
    match st
        .lt
        .store
        .upsert_scope_meta(&s, v, note_owned.as_deref())
        .await
    {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，同 audit_user_event）
            let actor = user_mgmt_actor(&auth, &headers);
            audit_scope_meta_event(
                &st,
                SCOPE_META_EVENT_VISIBILITY_CHANGED,
                &actor,
                &s,
                v.as_str(),
            )
            .await;
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "scope": s,
                    "visibility": v.as_str(),
                    "note": note_owned,
                })),
            )
                .into_response()
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/scope-meta/{scope}：删行 = 回缺省 internal；行不存在同 204
/// （幂等，delete_acl/project_team_delete 同口径）。spec §4 收口点 4
/// （PF-1 控制器裁定）：`project:*` 删除使库面回落缺省，视同调档 internal
/// 校验——非空 → 409；team 侧删除回落 internal 恒不违例，免校验。删除
/// 成功落审计 `scope_meta.visibility_changed`（删后生效档位即 internal，
/// payload 语义准确——行有无同 204 幂等，二者均成立；复用既有 kind 不
/// 新增事件族，final-fix 裁定）。
async fn scope_meta_delete(
    State(st): State<Arc<AppState>>,
    Path(scope): Path<String>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
) -> Response {
    if let Some(denied) = scope_meta_management_denied(auth.as_deref()) {
        return denied;
    }
    let s = scope.trim().to_string();
    if s.starts_with("project:") {
        match ceiling_violations(&st, Some((&s, Visibility::Internal)), None).await {
            Ok(vs) if !vs.is_empty() => return ceiling_too_open(&vs),
            Ok(_) => {}
            Err(e) => return error_response(e),
        }
    }
    match st.lt.store.delete_scope_meta(&s).await {
        Ok(()) => {
            // 主写已提交：事件是审计旁路（失败仅 warn，与 PUT 同款）；
            // 删除即生效档位回落 internal（幂等路径行不存在亦然）
            let actor = user_mgmt_actor(&auth, &headers);
            audit_scope_meta_event(
                &st,
                SCOPE_META_EVENT_VISIBILITY_CHANGED,
                &actor,
                &s,
                Visibility::Internal.as_str(),
            )
            .await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

/// scope_meta 审计事件落库（payload `{scope, visibility}` 最小化——spec §5
/// 口径；失败仅 warn 不阻断管理操作——[`audit_project_team_event`] 同款
/// 审计旁路口径）。REST PUT/DELETE 端点消费（DELETE 落生效档位 internal）。
pub(crate) async fn audit_scope_meta_event(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    scope: &str,
    visibility: &str,
) {
    let e = lingtai_core::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload: serde_json::json!({ "scope": scope, "visibility": visibility }),
    };
    if let Err(err) = lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "scope_meta 审计事件落库失败（主操作已提交）");
    }
}

// ---- M15（spec §12.11-3）：用户账号管理端点（仅超管；R-M15-1/4/5） ----

/// 审计事件五类（spec §12.11-7；payload 含目标 username，不含 token）。
pub(crate) const USER_EVENT_CREATED: &str = "user.created";
pub(crate) const USER_EVENT_TOKEN_RESET: &str = "user.token_reset";
pub(crate) const USER_EVENT_DISABLED: &str = "user.disabled";
pub(crate) const USER_EVENT_ENABLED: &str = "user.enabled";
pub(crate) const USER_EVENT_DELETED: &str = "user.deleted";
/// M50 Task 5（spec §3）：角色变更审计——payload 含 username + is_admin
/// （目标账号 + 变更后角色；仍无 token 面）。
pub(crate) const USER_EVENT_ROLE_CHANGED: &str = "user.role_changed";
/// v24（2026-12-01）：用户档案变更审计——payload 含 username +
/// display_name/email（请求镜像；None = 未改字段，Some = 终值语义同 PATCH）。
pub(crate) const USER_EVENT_PROFILE_UPDATED: &str = "user.profile_updated";
/// M50 Task 6（spec §3）：令牌吊销审计——payload 含 username + id
/// （定向吊销键；token 明文/hash 永不进事件）。
pub(crate) const USER_EVENT_TOKEN_REVOKED: &str = "user.token_revoked";

/// 用户 wire 形态（列表/状态变更响应；**无 token_hash**——hash 是凭证
/// 等价物，不出管理面，R-M15-1）。
#[derive(serde::Serialize)]
pub(crate) struct UserDto {
    username: String,
    is_admin: bool,
    /// v24（2026-12-01）：姓名 / 邮箱（人读档案；None = 未设）。
    display_name: Option<String>,
    email: Option<String>,
    created_at: String,
    disabled_at: Option<String>,
}

impl UserDto {
    fn of(u: &lingtai_core::backend::UserRecord) -> Self {
        Self {
            username: u.username.clone(),
            is_admin: u.is_admin,
            display_name: u.display_name.clone(),
            email: u.email.clone(),
            created_at: u.created_at.clone(),
            disabled_at: u.disabled_at.clone(),
        }
    }
}

/// 建/重置响应（`{username, token}`——token **唯一一次可见**，R-M15-1）。
#[derive(serde::Serialize)]
pub(crate) struct UserTokenDto {
    username: String,
    token: String,
}

/// 角色变更响应（M50，spec §3：精确两键 `{username, is_admin}`）。
#[derive(serde::Serialize)]
pub(crate) struct UserRoleDto {
    username: String,
    is_admin: bool,
    /// v24：PATCH 响应回显档案终态（读回源行——多字段 PATCH 后各字段
    /// 现值由服务端权威，不回显请求镜像）。
    display_name: Option<String>,
    email: Option<String>,
}

/// 令牌 wire 形态（M50，spec §3）：`{id, label, created_at}`——源
/// [`lingtai_core::backend::TokenRecord`] 无 hash 字段 = 编译期锁死泄漏面
/// （明文 token 库里本就没有，R-M15-1 沿袭）；id 是吊销的定向键。
#[derive(serde::Serialize)]
pub(crate) struct TokenDto {
    id: i64,
    label: String,
    created_at: String,
}

impl TokenDto {
    fn of(t: &lingtai_core::backend::TokenRecord) -> Self {
        Self {
            id: t.id,
            label: t.label.clone(),
            created_at: t.created_at.clone(),
        }
    }
}

/// 建号入参校验（REST POST；UI 建号表单同口径消费）：trim + username
/// 白名单 + "default" 保留名拒绝（bootstrap 超管的固定身份名——users 行
/// 占用会造成审计/scope 归属歧义，M9 保留名规则在 DB 形态的延续）。
pub(crate) fn user_create_validate(username: &str) -> Result<String, String> {
    let username = username.trim().to_string();
    if username.is_empty() {
        return Err("username 不能为空".to_string());
    }
    if !crate::auth::valid_username(&username) {
        return Err(format!(
            "username {username:?} 非法：须匹配白名单 ^[a-z0-9][a-z0-9_-]{{0,31}}$\
             （小写字母/数字开头，可含连字符与下划线，至多 32 字符）"
        ));
    }
    if username == crate::auth::SUPER_USER {
        return Err(format!(
            "username {username:?} 是 bootstrap 超管保留名（[server] auth_token 恒映射\
             该身份，R-M15-2）；请为账号另取用户名"
        ));
    }
    Ok(username)
}

/// 操作者审计 actor（R-M9-5 同口径）：有身份 → `human:<user>`（token
/// 解析为准）；无鉴权态 → `x-lingtai-actor` 头 / "human:anonymous"。
pub(crate) fn user_mgmt_actor(
    auth: &Option<Extension<AuthContext>>,
    headers: &HeaderMap,
) -> String {
    auth.as_ref()
        .map(|Extension(ctx)| format!("human:{}", ctx.user))
        .unwrap_or_else(|| actor_of(headers))
}

/// 用户审计事件落库（payload 只含目标 username——token 明文永不进事件，
/// R-M15-1；失败仅 warn 不阻断管理操作——事件是审计旁路，主写已提交）。
pub(crate) async fn audit_user_event(st: &Arc<AppState>, kind: &str, actor: &str, username: &str) {
    audit_user_event_payload(st, kind, actor, serde_json::json!({ "username": username })).await;
}

/// 用户审计事件落库（自定义 payload 面，M50 Task 5 起）：role_changed 等
/// 事件的 payload 除 username 外携带操作参数（is_admin / id）——token
/// 明文与 hash 仍永不进事件（R-M15-1）；失败仅 warn 不阻断——事件是
/// 审计旁路，主写已提交（[`audit_user_event`] 同款旁路语义）。M50
/// Task 7 起 UI 表单面（ui.rs set-admin / 令牌吊销）同款复用——REST/UI
/// 同审计形状。
pub(crate) async fn audit_user_event_payload(
    st: &Arc<AppState>,
    kind: &str,
    actor: &str,
    payload: serde_json::Value,
) {
    let e = lingtai_core::model::NewEvent {
        kind: kind.to_string(),
        actor: actor.to_string(),
        payload,
    };
    if let Err(err) = lingtai_core::backend::StoreBackend::append_event(&*st.lt.store, &e).await {
        tracing::warn!(kind, error = %err, "用户审计事件落库失败（主操作已提交）");
    }
}

/// 最后超管锁死 409 响应（R-M15-4）：判定已下沉到 core 的**单语句条件
/// disable/delete**（[`lingtai_core::backend::StoreBackend::disable_user_guard_last_admin`]
/// / [`lingtai_core::backend::StoreBackend::delete_user_cascade_guard_last_admin`]，
/// rows_affected 判定——三步 TOCTOU 窗口收窄到语句内；并发语义注记见
/// trait 文档）。bootstrap "default" 是配置身份不入 users 表 = 永远有
/// 兜底入口，但库内至少保留一个超管行是账号体系的完整性要求。
fn last_admin_locked_response(username: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": format!(
                "refusing to remove the last admin user {:?} (bootstrap \"default\" \
                 is a config identity outside the users table; keep at least one \
                 admin row — add another admin first)",
                username
            )
        })),
    )
        .into_response()
}

/// 目标用户前置读取：Some(404)（缺行）/ Some(500)（读失败）/ None(行)。
async fn get_target_user(
    st: &Arc<AppState>,
    username: &str,
) -> Result<lingtai_core::backend::UserRecord, Response> {
    match st.lt.store.get_user(username).await {
        Ok(Some(u)) => Ok(u),
        Ok(None) => Err(error_response(anyhow::Error::new(CoreError::NotFound(
            format!("user {username}"),
        )))),
        Err(e) => Err(error_response(e)),
    }
}

/// GET /api/users：全量用户（username 升序；无 token_hash）。
async fn users_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    match st.lt.store.list_users().await {
        Ok(rows) => {
            let dtos: Vec<UserDto> = rows.iter().map(UserDto::of).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// POST /api/users `{username, is_admin?}`：服务端生成 token（32 字节 hex，
/// R-M15-7）→ 201 + `{username, token}`（token 唯一一次可见）；同名 409；
/// 审计 `user.created`。
#[derive(Deserialize)]
struct CreateUserRequest {
    username: String,
    #[serde(default)]
    is_admin: bool,
    /// v24：建号可携档案（缺省未设；建号后编辑面可改）。
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

async fn users_create(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Json(req): Json<CreateUserRequest>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    let username = match user_create_validate(&req.username) {
        Ok(u) => u,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    // 同名先查（409 指引）；库级 PK 为并发兜底
    match st.lt.store.get_user(&username).await {
        Ok(Some(_)) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!("user {username:?} already exists")
                })),
            )
                .into_response();
        }
        Ok(None) => {}
        Err(e) => return error_response(e),
    }
    // 服务端生成 token：明文只进响应（一次性），库里只落 sha256 hex；
    // 管理员建号无 TTL 面 → None = 首枚永久（缺省零漂移；TTL 只在
    // login 管道按次可选——R-M54-2）
    let token = crate::auth::generate_user_token();
    let hash = crate::auth::sha256_hex(&token);
    if let Err(e) = st
        .lt
        .store
        .create_user(&username, &hash, req.is_admin, None)
        .await
    {
        return error_response(e);
    }
    // v24：建号可携档案（可选步——失败仅响应该错，账号已建可编辑补档）
    if req.display_name.is_some() || req.email.is_some() {
        if let Err(e) = st
            .lt
            .store
            .update_user_profile(&username, req.display_name.as_deref(), req.email.as_deref())
            .await
        {
            return error_response(e);
        }
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_CREATED, &actor, &username).await;
    (StatusCode::CREATED, Json(UserTokenDto { username, token })).into_response()
}

/// POST /api/users/{u}/reset-token：新 token（旧即失效——hash 整行覆盖）；
/// 200 + `{username, token}`；审计 `user.token_reset`（不受最后超管锁死
/// 约束——reset 不是移除路径）。
async fn users_reset_token(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let token = crate::auth::generate_user_token();
    let hash = crate::auth::sha256_hex(&token);
    if let Err(e) = st.lt.store.reset_user_token(&username, &hash).await {
        return error_response(e);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_TOKEN_RESET, &actor, &username).await;
    (StatusCode::OK, Json(UserTokenDto { username, token })).into_response()
}

/// POST /api/users/{u}/disable：软禁用（`disabled_at` 落当前时间——认证
/// 即时失效）；最后超管锁死（R-M15-4，单语句条件 UPDATE——判定与写入
/// 原子）；审计 `user.disabled`；响应刷新后的用户行。
async fn users_disable(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404（锁死与否由单语句的 rows_affected 判定；前置读到
    // 语句之间行被并发删除的窄窗按 409 收口——拒错侧不损安全）
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let applied = match st.lt.store.disable_user_guard_last_admin(&username).await {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };
    if !applied {
        return last_admin_locked_response(&username);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_DISABLED, &actor, &username).await;
    match get_target_user(&st, &username).await {
        Ok(u) => (StatusCode::OK, Json(UserDto::of(&u))).into_response(),
        Err(resp) => resp,
    }
}

/// POST /api/users/{u}/enable：解除软禁用（`disabled_at` 置 NULL）——锁死
/// 保护的例外（enable 是恢复路径，恒放行）；审计 `user.enabled`。
async fn users_enable(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    if let Err(e) = st.lt.store.set_user_disabled(&username, false).await {
        return error_response(e);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_ENABLED, &actor, &username).await;
    match get_target_user(&st, &username).await {
        Ok(u) => (StatusCode::OK, Json(UserDto::of(&u))).into_response(),
        Err(resp) => resp,
    }
}

/// DELETE /api/users/{u}：物理删 + scope_acl 同名行级联清理（R-M15-5；
/// memories/events 软数据不动）；最后超管锁死（R-M15-4，单语句条件
/// DELETE——判定与删除 + 级联同事务/同锁原子）；审计 `user.deleted`；204。
async fn users_delete(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404（同 disable：锁死与否由单语句判定）
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let deleted = match st
        .lt
        .store
        .delete_user_cascade_guard_last_admin(&username)
        .await
    {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };
    if !deleted {
        return last_admin_locked_response(&username);
    }
    let actor = user_mgmt_actor(&auth, &headers);
    audit_user_event(&st, USER_EVENT_DELETED, &actor, &username).await;
    StatusCode::NO_CONTENT.into_response()
}

/// PATCH /api/users/{u} `{is_admin}`（M50，spec §3，R-M50-3 操作面）：
/// 升降超管位——仅超管；缺 is_admin 字段 → 422（serde 拒收）；404 不
/// 存在（前置 [`get_user`]）；**最后超管锁死**（单语句条件 UPDATE，
/// R-M50-I3——降级需存在其他超管行，判定与写入同语句原子，
/// [`lingtai_core::backend::StoreBackend::set_user_admin`] 返 false → 409，
/// disable/delete 同族）；审计 `user.role_changed`（payload = username +
/// is_admin）；200 回 `{username, is_admin}`。UI 表单
/// `/ui/users/{username}/set-admin` 同口径消费（Task 7）。
#[derive(Deserialize)]
/// PATCH /api/users/{u} 请求（v24 扩展，**is_admin 必填语义零漂移**——
/// 缺键 422 既有契约不动）；`display_name` / `email` 为 additive 可选：
/// `None` = 不改、`Some("")` = 清空、`Some(v)` = 设值（v23 note 同款
/// 语义）。UI 编辑面恒带 is_admin 现值。
struct PatchUserRequest {
    is_admin: bool,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    email: Option<String>,
}

async fn users_set_admin(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    Json(req): Json<PatchUserRequest>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // 前置读只负责 404（锁死与否由单语句的生效判定；前置读到语句之间行被
    // 并发删除的窄窗按 409 收口——拒错侧不损安全，disable/delete 同款）
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    // 角色步（必填语义零漂移；末超管锁死判定不变）
    {
        let applied = match st.lt.store.set_user_admin(&username, req.is_admin).await {
            Ok(b) => b,
            Err(e) => return error_response(e),
        };
        if !applied {
            return last_admin_locked_response(&username);
        }
        let actor = user_mgmt_actor(&auth, &headers);
        audit_user_event_payload(
            &st,
            USER_EVENT_ROLE_CHANGED,
            &actor,
            serde_json::json!({ "username": username, "is_admin": req.is_admin }),
        )
        .await;
    }
    // 档案步（v24：display_name/email 逐字段独立——None 不改 / Some 覆盖）
    if req.display_name.is_some() || req.email.is_some() {
        if let Err(e) = st
            .lt
            .store
            .update_user_profile(&username, req.display_name.as_deref(), req.email.as_deref())
            .await
        {
            return error_response(e);
        }
        let actor = user_mgmt_actor(&auth, &headers);
        audit_user_event_payload(
            &st,
            USER_EVENT_PROFILE_UPDATED,
            &actor,
            serde_json::json!({
                "username": username,
                "display_name": req.display_name,
                "email": req.email,
            }),
        )
        .await;
    }
    // 读回终态（多字段 PATCH 后档案现值由服务端权威）
    let row = match st.lt.store.get_user(&username).await {
        Ok(Some(r)) => r,
        _ => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "error": format!("user {username:?} 并发删除") })),
            )
                .into_response();
        }
    };
    (
        StatusCode::OK,
        Json(UserRoleDto {
            username,
            is_admin: row.is_admin,
            display_name: row.display_name,
            email: row.email,
        }),
    )
        .into_response()
}

/// GET /api/users/{u}/tokens（M50，spec §3）：用户令牌列表——仅超管；
/// 404 用户不存在（前置 [`get_user`]，404 存在性口径沿 users 面先例）；
/// `[{id, label, created_at}]`（id 升序 = 签发序；无 token 明文——库里
/// 本就没有，[`TokenDto`] 无 hash 面）。
async fn users_tokens_list(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    match st.lt.store.list_tokens(&username).await {
        Ok(rows) => {
            let dtos: Vec<TokenDto> = rows.iter().map(TokenDto::of).collect();
            (StatusCode::OK, Json(dtos)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// DELETE /api/users/{u}/tokens/{id}（M50，spec §3）：吊销一枚——仅超管；
/// **幂等 204**（对称 teams DELETE 先例：行不存在再删 = 无操作）；
/// username 定域（DAO `WHERE username AND id` 双键——不可跨用户吊销他人
/// 令牌）；审计 `user.token_revoked`（payload = username + id；**仅实际
/// 删行时落**——幂等再删不重复记事件，审计如实）。缺用户 404（存在性
/// 先于 id 语义——404 口径沿 users 面先例）。
async fn users_token_revoke(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path((username, id)): Path<(String, i64)>,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    if let Err(resp) = get_target_user(&st, &username).await {
        return resp;
    }
    let revoked = match st.lt.store.revoke_token(&username, id).await {
        Ok(n) => n,
        Err(e) => return error_response(e),
    };
    if revoked > 0 {
        let actor = user_mgmt_actor(&auth, &headers);
        audit_user_event_payload(
            &st,
            USER_EVENT_TOKEN_REVOKED,
            &actor,
            serde_json::json!({ "username": username, "id": id }),
        )
        .await;
    }
    StatusCode::NO_CONTENT.into_response()
}

// ---- M56（spec §1/§2）：per-user 导出/抹除端点 ----

/// `GET /api/users/{u}/export` 查询参数。
#[derive(Deserialize)]
struct UserExportQuery {
    /// `jsonl`（缺省，机器可读全字段——Art.20 可携带权）/ `md`（人类可读，
    /// core `memory_md`/`transcript_md` 渲染）；非法值 → 400（serve Query
    /// 面惯例——explain/direction/status 同款；R-① 修复回合：原 422 裁定
    /// 改 400，query 面 400 与 purge body 面 422 各随其面）。
    #[serde(default)]
    format: Option<String>,
}

/// format 归一：缺省（键缺席）→ jsonl；白名单值 → 纯旗；**显式空串/纯
/// 空白/未知值 → None**（调用方出 400——Query 惯例「拼错立即可见」，
/// M5 修复：不得静默折回缺省）。
fn export_format(raw: Option<&str>) -> Option<&'static str> {
    match raw {
        None => Some("jsonl"),
        Some(s) => match s.trim() {
            "jsonl" => Some("jsonl"),
            "md" => Some("md"),
            // 显式空串/纯空白/未知值一律 None（400）——trim 后空串与其余
            // 非白名单值同归（M5：不静默折回缺省）
            _ => None,
        },
    }
}

/// 导出 404（用户不存在 / 普通用户探他人——两因同文案同码，M53 防探测
/// 同款）：与 [`get_target_user`] 缺行 NotFound 的 `{"error": "user <u>"}` 逐字
/// 一致，不区分不泄漏。
fn user_export_not_found(username: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("user {username}") })),
    )
        .into_response()
}

/// Content-Disposition 的 filename 段防御：鉴权形态 `u` 经 users 白名单
/// 恒原样；无鉴权信任态的任意 `u` 只保留用户名字符集（其余折叠 `_`）——
/// 引号串不受注入/截断（头部构造不再有失败面）。
fn export_filename_safe(username: &str) -> String {
    username
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// memory 行 → jsonl JSON 对象（`kind` + [`Memory`] 全字段；`type_`/`title`
/// 等 wire 名沿模型 snake_case，`last_accessed_at` null 直出）。
fn memory_jsonl(m: &Memory) -> serde_json::Value {
    serde_json::json!({
        "kind": "memory",
        "id": m.id,
        "type": m.type_.as_str(),
        "scope": m.scope,
        "title": m.title,
        "body": m.body,
        "confidence": m.confidence,
        "status": m.status.as_str(),
        "tags": m.tags,
        "sources": m.sources,
        "created_at": m.created_at,
        "modified_at": m.modified_at,
        "last_accessed_at": m.last_accessed_at,
    })
}

/// 多用户形态判定（R-M56-12）：export/purge 的 users 前置读（用户不存在
/// 404）仅在本判定为真时生效。判据两条（形态面，非权限面——权限门各自
/// 在前）：
///
/// - **LDAP 配置在场**：`st.ldap_verifier` 非空——与 login 管道同一判据口
///   （`crate::login` 的「未配置恒 404」读同槽；JIT 建号可随时产生身份行，
///   在场即多用户部署）；
/// - **DB users 表有行**：`list_users()` 非空——users 表是唯一多用户身份
///   供给路径（`[auth] tokens` 静态表已随 M15 夹具迁移退役，
///   [`crate::auth::AuthIdentities::db_backed`] 注释在案）。
///
/// 两者皆无 = 无鉴权 / 单 token 信任态（无身份库）：u 不过前置读，按
/// 谓词直取——export default 部署 = 全库、ghost u = 空 bundle 200；purge
/// 对称可达（空集幂等全 0）。读库失败 → Err(500)（判定面 fail-closed，
/// 不把存储故障静默折成信任态）。
async fn multi_user_form(st: &Arc<AppState>) -> Result<bool, Response> {
    if st.ldap_verifier.is_some() {
        return Ok(true);
    }
    match st.lt.store.list_users().await {
        Ok(rows) => Ok(!rows.is_empty()),
        Err(e) => Err(error_response(e)),
    }
}

/// users 前置读（R-M56-12）：多用户形态 + 非保留身份 → [`get_target_user`]
/// （缺行 404）；bootstrap 超管 "default" 是 users 表外的配置身份（M15
/// 注释在案）——在场性由配置自证，恒过前置读（多用户形态下超管导出/
/// 抹除自己名下数据不受「config 身份不入表」牵连）；信任态（无鉴权/
/// 单 token）整段跳过。
async fn user_row_precheck(
    st: &Arc<AppState>,
    username: &str,
    multi_user: bool,
) -> Result<(), Response> {
    if !multi_user || username == crate::auth::SUPER_USER {
        return Ok(());
    }
    match get_target_user(st, username).await {
        Ok(_) => Ok(()),
        Err(resp) => Err(resp),
    }
}

/// `GET /api/users/{u}/export?format=jsonl|md`（M56，spec §1，R-M56-2/4/6）：
/// per-user 数据导出（GDPR Art.20）。内容 = [`StoreBackend::export_user_data`]
/// 投影（`personal:<u>` 全 status + `owner=u` transcripts，他人/共享零混入）。
///
/// - **jsonl**（缺省）：首行 meta（`kind=export.meta` + username/
///   generated_at/counts），随后每 memory/transcript 一行（全字段）；
///   `Content-Type: application/x-ndjson`；
/// - **md**：头部（用户名/时间/计数）+ 逐记忆 [`memory_md`] + 逐转录
///   [`transcript_md`]（`max_chars = 0` 不截断——导出是全量快照，与 UI
///   导出的 24k 截断口径不同，单点在案）；`text/markdown; charset=utf-8`
///   （UI 导出同款 charset 后缀）；
/// - 两形态均 `Content-Disposition: attachment;
///   filename="lingtai-export-<u>.<ext>"`（`u` 经 [`export_filename_safe`]）。
///
/// **响应是原文**（R-M56-6：不接 redact——本人导本人/超管有权限，脱敏破坏
/// 用途）。权限门：超管放行；普通用户（`scope_view` Some）强制 `u == 请求者`
/// ，否则 404 与无行同文案（M53 防探测）；未认证 401（中间件面）；用户不
/// 存在 404（users 前置读**仅多用户形态**——R-M56-12：users 表有行或 LDAP
/// 在场；无鉴权/单 token 信任态无身份库，u 按谓词直取：default 部署 =
/// 全库、ghost u = 空 bundle 200，spec §1）。
async fn users_export(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(username): Path<String>,
    Query(q): Query<UserExportQuery>,
) -> Response {
    // format 校验先于 guard 构造：非法参数对任何身份都是调用方错误（省
    // 一次 ACL 快照）；未认证 401 由鉴权中间件先行——先于本 handler 全部
    // 逻辑，故本序只对已认证请求有意义。400 指路（Query 面惯例）
    let fmt = match export_format(q.format.as_deref()) {
        Some(f) => f,
        None => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!(
                        "parameter `format` accepts `jsonl` or `md`; got {:?}",
                        q.format.as_deref().unwrap_or_default()
                    )
                })),
            )
                .into_response();
        }
    };
    let guard = match guard_of(&st, auth).await {
        Ok(g) => g,
        Err(resp) => return resp,
    };
    // 普通用户（scope_view Some）：强制 u == 请求者——他人 404 与无行同
    // 文案（M53 owner 硬门同款语义）；超管 scope_view None 旁路
    if let Some(view) = guard.scope_view() {
        if username != view.user {
            return user_export_not_found(&username);
        }
    }
    // users 前置读（R-M56-12）：仅多用户形态 + 非 SUPER_USER——信任态
    // （无鉴权/单 token）无身份库，u 按谓词直取（default = 全库、
    // ghost = 空 bundle 200）
    let multi = match multi_user_form(&st).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if let Err(resp) = user_row_precheck(&st, &username, multi).await {
        return resp;
    }
    let bundle = match st.lt.store.export_user_data(&username).await {
        Ok(b) => b,
        Err(e) => return error_response(e),
    };
    let generated_at = chrono::Utc::now().to_rfc3339();
    let safe = export_filename_safe(&username);
    let (content_type, filename_ext, body) = match fmt {
        "md" => {
            let mut md = format!(
                "# lingtai user export\n\n\
                 - user: {username}\n\
                 - generated: {generated_at}\n\
                 - memories: {} rows（全 status）\n\
                 - transcripts: {} rows\n\n\
                 ## memories\n\n",
                bundle.memories.len(),
                bundle.transcripts.len()
            );
            for m in &bundle.memories {
                // 标题行防换行破坏结构（text/markdown 无 XSS 面——UI 导出
                // 同款处理）
                let title = lingtai_core::export::label(m).replace(['\n', '\r'], " ");
                md.push_str(&format!(
                    "### {} · {}\n\n{}\n\n---\n\n",
                    m.id,
                    title,
                    lingtai_core::export::memory_md(m)
                ));
            }
            md.push_str("## transcripts\n\n");
            for t in &bundle.transcripts {
                md.push_str(&format!(
                    "### {} · owner={}\n\n{}\n\n---\n\n",
                    t.id,
                    t.owner,
                    lingtai_core::export::transcript_md(t, 0)
                ));
            }
            (
                "text/markdown; charset=utf-8",
                "md",
                axum::body::Body::from(md),
            )
        }
        _ => {
            let mut jsonl = String::new();
            let meta = serde_json::json!({
                "kind": "export.meta",
                "username": username,
                "generated_at": generated_at,
                "counts": {
                    "memories": bundle.memories.len(),
                    "transcripts": bundle.transcripts.len(),
                },
            });
            jsonl.push_str(&meta.to_string());
            jsonl.push('\n');
            for m in &bundle.memories {
                jsonl.push_str(&memory_jsonl(m).to_string());
                jsonl.push('\n');
            }
            for t in &bundle.transcripts {
                jsonl.push_str(
                    &serde_json::json!({
                        "kind": "transcript",
                        "id": t.id,
                        "at": t.at,
                        "owner": t.owner,
                        "machine": t.machine,
                        "project": t.project,
                        "session_id": t.session_id,
                        "agent": t.agent,
                        "content": t.content,
                    })
                    .to_string(),
                );
                jsonl.push('\n');
            }
            (
                "application/x-ndjson",
                "jsonl",
                axum::body::Body::from(jsonl),
            )
        }
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"lingtai-export-{safe}.{filename_ext}\""),
        )
        .body(body)
        .unwrap()
}

/// purge body 的 scope 值域解析结果（REST 值 → core 枚举）。
///
/// 解析规则（spec §2）：**空 body / `{}` / 缺 `scope` 键 → 缺省 memories**；
/// `"memories"` / `"full"` → 对应档；**键在场但值非串（null/数字/数组）→
/// Err**（Important-1 修复：`as_str()` 不得折叠 None 静默落缺省——破坏性
/// 端点的 body 语义不可静默重释）；**整 body 非对象（数组/数字/字符串/
/// `null`）→ Err**（T4 复审 Minor：同一裁定面——scope 键只在对象 body 上
/// 有语义，非对象 body 折叠缺省同样是无声重释）；其余串 → Err(值域指路)。
/// 调用方组 422 `{"error"}`。走 `Bytes` + 授权门后显式解析（handoff 动作
/// 端点先例——Json 提取器会在权限门前拒收，越权者凭 body 形态差异拿到
/// 独立响应面）。
fn parse_purge_scope(body: &[u8]) -> Result<PurgeScope, String> {
    if body.is_empty() {
        return Ok(PurgeScope::Memories);
    }
    let v: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(e) => return Err(format!("请求体 JSON 解析失败：{e}")),
    };
    // 非对象 body 显式拒收（v.is_object() 否则 Err）——与「键在场值非串
    // 拒收」同一语义面：破坏性端点的 body 不可静默重释为缺省档
    if !v.is_object() {
        return Err(format!("请求体须为 JSON 对象（{{\"scope\": …}}），got {v}"));
    }
    let raw = match v.get("scope") {
        // 缺键 = 缺省 memories（调用方省略，非错误）
        None => return Ok(PurgeScope::Memories),
        // 键在场必须是串——非串形态显式拒收
        Some(s) => match s.as_str() {
            Some(s) => s,
            None => return Err(format!("scope 须为字符串（memories | full），got {s}")),
        },
    };
    match raw {
        "memories" => Ok(PurgeScope::Memories),
        "full" => Ok(PurgeScope::Full),
        other => Err(format!("scope {other:?} 非法（memories | full）")),
    }
}

/// `PurgeCounts` → 响应 JSON（十一键 snake_case，与 tombstone payload 的
/// counts 同源数值——操作者即时可见；entity_aliases M89 增）。
fn purge_counts_json(c: &PurgeCounts) -> serde_json::Value {
    serde_json::json!({
        "memories": c.memories,
        "versions": c.versions,
        "vectors": c.vectors,
        "edges": c.edges,
        "entities": c.entities,
        "entity_relations": c.entity_relations,
        "entity_aliases": c.entity_aliases,
        "transcripts": c.transcripts,
        "handoffs": c.handoffs,
        "events_anonymized": c.events_anonymized,
        "surviving_versions_anonymized": c.surviving_versions_anonymized,
    })
}

/// `POST /api/users/{u}/purge` body `{"scope":"memories"|"full"}`（M56，
/// spec §2，R-M56-3/4）：per-user 分层抹除（GDPR 删除权）。**仅超管**
/// （[`crate::auth::user_management_denied`] 族——不可逆高危 + 离职场景
/// 本人常失联，无自毁路径；无鉴权放行=trusted）；404 用户不存在（users
/// 前置读**仅多用户形态**——R-M56-12 判定同 export：users 表有行或 LDAP
/// 在场；信任态对任意 u 对称可达，空集幂等全 0）；body 解析见
/// [`parse_purge_scope`]（缺省 memories、非串/非法 422）；编排见
/// [`crate::purge`]（core purge 单事务 → tantivy 索引清理）；响应 200 +
/// counts 十一键。tombstone（`user.purged`）由 core 事务末承担（actor =
/// operator = `human:<请求者名>`，身份解析同审计惯例），serve 层不重复落。
/// **幂等**：重跑对空集操作 = 全计数 0、tombstone 再落。
async fn users_purge(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    headers: HeaderMap,
    Path(username): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    if let Some(denied) = crate::auth::user_management_denied(auth.as_deref()) {
        return denied;
    }
    // users 前置读（R-M56-12）：仅多用户形态 + 非 SUPER_USER（同 export）
    let multi = match multi_user_form(&st).await {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if let Err(resp) = user_row_precheck(&st, &username, multi).await {
        return resp;
    }
    // 授权门 + 存在性全过才解析 body（越权者拿 403/404，body 形态差异无
    // 独立响应面——handoff 动作端点同款门序）
    let scope = match parse_purge_scope(&body) {
        Ok(s) => s,
        Err(msg) => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    let operator = user_mgmt_actor(&auth, &headers);
    match crate::purge::purge_and_reindex(&st, &username, scope, &operator).await {
        Ok(counts) => (StatusCode::OK, Json(purge_counts_json(&counts))).into_response(),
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
        expires_at: m.expires_at.clone(),
        // M96（T5，R-M96-T4a）：prospective 两读键投影（skip None——
        // 普通记忆 wire 形状零漂移；挂账行「何时到期」读回呈现）
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// （M83，R-M83-6）tombstone 行的 DTO 形态：status=purged、content
    /// None、truncated false、purged_at 附带；活行无 purged_at 键。
    #[test]
    fn transcript_dto_purged_placeholder_shape() {
        let row = TranscriptRecord {
            id: "01T".into(),
            at: "2026-10-01T00:00:00.000000000Z".into(),
            owner: "default".into(),
            machine: "mac".into(),
            project: "p".into(),
            session_id: "s".into(),
            agent: "claude-code".into(),
            content: String::new(),
            purged_at: Some("2026-11-28T12:00:00.000000000Z".into()),
            untrusted: false,
        };
        let dto = TranscriptDto::of_row("exact", &row, 100);
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["status"], "purged", "tombstone 覆盖 status");
        assert!(v["content"].is_null(), "content 不出");
        assert_eq!(v["truncated"], false);
        assert_eq!(v["purged_at"], "2026-11-28T12:00:00.000000000Z");
        assert_eq!(v["machine"], "mac", "元数据留驻（指针链可见性）");

        // 活行：无 purged_at 键（skip 序列化）
        let live = TranscriptRecord {
            purged_at: None,
            content: "正文".into(),
            ..row
        };
        let v = serde_json::to_value(TranscriptDto::of_row("exact", &live, 100)).unwrap();
        assert_eq!(v["status"], "exact");
        assert_eq!(v["content"], "正文");
        assert!(v.get("purged_at").is_none(), "活行无 purged_at 键");
    }

    /// 构造仅 scope 不同的最小 Memory（预取判定只消费 scope）。
    fn mem_in(scope: &str) -> Memory {
        Memory {
            id: "01TEST".into(),
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: None,
            body: "x".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: "2026-01-01T00:00:00Z".into(),
            modified_at: "2026-01-01T00:00:00Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    /// 预取三分支（T3 评审 Minor 1：fail-open → fail-closed）：
    /// Ok(Some) 按条目 scope 判定；Ok(None) 放行（缺 id 走原 404/200 []
    /// 语义）；**Err → Err（500）**——权限执行面不得因存储读失败跳过检查。
    #[tokio::test]
    async fn prefetch_denied_three_branches_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // bob（非超管，无 ACL 行）：personal:alice 默认 None、team:x 默认 reader
        let guard = ScopeGuard::for_identity(
            &lt,
            Some(AuthContext {
                user: "bob".into(),
                is_super: false,
            }),
        )
        .await
        .unwrap();

        // Ok(Some) + 权限不足 → Some(Denial)（越权面照判）
        let d = prefetch_denied(Ok(Some(mem_in("personal:alice"))), &guard, Role::Reader)
            .unwrap()
            .expect("bob 对 personal:alice 无行应拒");
        assert_eq!(d.scope, "personal:alice");

        // Ok(Some) + 权限足够（team:x 默认 reader）→ None（放行）
        assert!(
            prefetch_denied(Ok(Some(mem_in("team:x"))), &guard, Role::Reader)
                .unwrap()
                .is_none()
        );

        // Ok(None)（缺 id）→ None 放行（404/200 [] 语义在原路径保持）
        assert!(
            prefetch_denied(Ok(None), &guard, Role::Admin)
                .unwrap()
                .is_none()
        );

        // Err → Err：fail-closed（fail-open 时此处会 Ok(None) 跳过检查）
        let res = prefetch_denied(
            Err(anyhow::anyhow!("store read failed")),
            &guard,
            Role::Admin,
        );
        assert!(res.is_err(), "预取读失败必须 fail-closed（Err → 500）");
    }
}
