use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_dream::encode::{DEFAULT_OWNER, truncate_chars};
use lingtai_store::backend::{TimeRange, TranscriptFilter};
use lingtai_store::tpointer_store::resolve_pointer;
use lingtai_types::model::CoreError;
use lingtai_types::model::TranscriptRecord;
use lingtai_types::pointer::PointerResolution;
use serde::Deserialize;

use crate::AppState;
use crate::auth::{AuthContext, ScopeGuard, is_privileged, valid_username};

use super::{error_response, guard_of, system_write_denied};

// ---- （spec §13）GET /api/transcripts 底账列表/检索端点 ----

/// `GET /api/transcripts` 查询参数（spec §13）：等值过滤×4 +
/// `q` 子串 + `since`/`until` 时间闭区间 + `limit`/`offset` 分页。
#[derive(Deserialize)]
pub(super) struct TranscriptListQuery {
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
    /// tombstone 行默认缺席；`true` 显式可见（治理巡检
    /// 面——purged_at 时刻随摘要投影返回）。
    #[serde(default)]
    include_purged: bool,
}

/// `GET /api/transcripts`（spec §13）：底账列表/检索——`q` 缺省纯
/// 过滤列表，`q` 在场 content 子串包含（通配符按字面）。**普通用户
/// owner 硬门**：服务端强制 `owner=本人`（入参无视——「租户不可
/// 客户端声明」；判定分支与 [`list_memories`] 的行级可见谓词同源：
/// [`ScopeGuard::scope_view`] 为 `Some` 即普通用户，`None` 即超管/无
/// 鉴权）；超管/无鉴权 `owner` 入参可用（缺省全量）。摘要投影（excerpt
/// 前 200 字符 + content_len 字符数——content 不出库），全文经
/// `/api/transcripts/{id}` 下钻。裸数组响应，`at DESC`（同 at 并列
/// id ASC，分页确定性）；`limit` 钳 [1,100] 缺省 20。
pub(super) async fn list_transcripts(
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
    // since/until 时间闭区间（作用 at，RFC3339 带时区）——
    // 非法/无时区 → Invalid → 400；None/None 折叠 None（无谓词零漂移）
    let range = match TimeRange::parse_opt(p.since.as_deref(), p.until.as_deref()) {
        Ok(r) => r,
        Err(e) => return error_response(anyhow::Error::new(e)),
    };
    // owner 硬门：普通用户 = 有身份且非超管（scope_view() Some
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
    // X-Total-Count（M113/R7-I②）：同过滤栈 COUNT——分页窗口元数据
    // （与 /api/memories 列表同款响应头形态，前端「共 N 条」共用读法）
    let res = tokio::try_join!(
        st.lt.store.list_transcripts(&filter, limit, offset),
        st.lt.store.count_transcripts(&filter),
    );
    match res {
        Ok((rows, total)) => {
            let mut resp = (StatusCode::OK, Json(rows)).into_response();
            resp.headers_mut()
                .insert("X-Total-Count", axum::http::HeaderValue::from(total));
            resp
        }
        Err(e) => error_response(e),
    }
}

// ---- POST /api/transcripts 段直写端点 ----

/// `POST /api/transcripts` 请求体：machine/project/
/// session_id/agent/content 必填 + 可选 `at`（RFC3339 事件时间——时间
/// 保真透传，缺键 = 服务端墙钟）+ 可选 `owner`（只有超管 / 无鉴权
/// 信任态的声明生效，见 [`transcript_write_owner`]）。
#[derive(Deserialize)]
pub(super) struct NewTranscriptReq {
    machine: String,
    project: String,
    session_id: String,
    agent: String,
    content: String,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    owner: Option<String>,
}

/// 底账写入面的 owner 裁定（`POST /api/transcripts` 与 `POST /api/capture`
/// 的 transcript 分支共用）：超管 / 无鉴权信任态可代他人写入——显式声明
/// 的 `owner` 生效；其余请求的声明被忽略、恒落本人（「租户不可客户端
/// 声明」）。声明的用户名不合法 → 400 指名，零写入。Err 装箱：
/// [`Response`] ≥128 字节而 Ok 侧窄（clippy result_large_err）。
pub(crate) fn transcript_write_owner(
    guard: &ScopeGuard,
    declared: Option<&str>,
) -> Result<String, Box<Response>> {
    if guard.is_privileged()
        && let Some(owner) = declared.map(str::trim).filter(|o| !o.is_empty())
    {
        if !valid_username(owner) {
            return Err(Box::new(error_response(
                CoreError::Invalid(format!(
                    "owner {owner:?} 不是合法用户名（小写字母或数字开头，可含 - 与 _，至多 32 字符）"
                ))
                .into(),
            )));
        }
        return Ok(owner.to_string());
    }
    Ok(guard.user().unwrap_or("default").to_string())
}

/// `POST /api/transcripts`：段直写端点——写入语义
/// 单点 = [`Lingtai::capture_transcript_timed`]（(owner, machine,
/// session_id) upsert 轮换 + ReplaceKind 三态 + Rewrite 软失效联动 +
/// 段索引/段向量联动，与 POST /api/capture 的 transcript 分支同径；
/// 坏 `at` → 400 零写入——门面 fail-closed 拒绝，不静默回落墙钟）。
/// 与 capture 的差异仅在响应面：200 + [`TranscriptDto`]（落库行回显，
/// `status = "exact"`——行内容与响应一致；复用 `GET /{id}` 的 wire
/// 形态）。权限沿 transcripts 写面口径：本人 `personal:<user>` 的
/// writer（[`system_write_denied`]——capture 同门：owner/admin 缺省可
/// 写，显式降权行可封禁；普通用户恒写本人行——owner 由身份解析强制，
/// 超管可带 `owner` 代他人补录，见 [`transcript_write_owner`]）。
pub(super) async fn add_transcript(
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
    let owner = match transcript_write_owner(&guard, req.owner.as_deref()) {
        Ok(o) => o,
        Err(resp) => return *resp,
    };
    let nt = lingtai_types::model::NewTranscript {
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

// ---- （spec §A4-1）GET /api/transcripts/{id} T0 回溯读端点 ----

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
pub(super) struct TranscriptQuery {
    /// `lt:t:` 指针路径必带（缺/空串 → 400 带指引文案）——指针串不带
    /// owner，它是解析提示；行 id 路径不需要（行 owner 由行自身携带）。
    owner: Option<String>,
    /// content 截断上限（钳制见 [`clamp_transcript_max_chars`]）。
    max_chars: Option<usize>,
}

/// transcript 响应 wire 形态（键序即裁定文案原序）：`{status, id, owner,
/// machine, project, session_id, agent, at, content, truncated,
/// pointer_hash?}`。missing 时内容键全 null（端点可达、内容缺席——与
/// 404〔行不存在/无权限〕语义分层）；`pointer_hash` 仅 changed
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
    /// tombstone 清理时刻（仅 status=purged 附带；
    /// exact/changed/missing 无此键）。
    #[serde(skip_serializing_if = "Option::is_none")]
    purged_at: Option<String>,
}

impl TranscriptDto {
    /// 在场行（exact/changed 共用）：元信息全量 + 截断后的 content
    /// （`truncated` = 截断是否实际发生——按字符数计，不切碎 UTF-8）。
    /// 行是 tombstone（`purged_at` 在场）→ status 覆盖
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

    /// 无行形态：200 + status=missing + 内容键 null（分层语义）。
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
/// 同文案同码，不区分不泄漏（行级口径——越权 ≠ 不存在）。
fn transcript_not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("transcript {id} not found") })),
    )
        .into_response()
}

/// 窄放行探针（fail-closed）：活跃交接单（pending/accepted）
/// `to_user = me` 且 `from_user = row_owner` 且 `session_refs` 命中行的
/// `{machine, session_id}` → true；团队池单支（`to_user` 恒空 ∧
/// `to_team` ∈ 本人所属团队 ∧ pending——认领前团队成员可读源会话的
/// 预览上下文，spec §3.3）同判。这是 `owner == me` 租户不变式的唯一
/// additive 例外（交接通道的判权原语——行 id 径与指针径同款消费）。
/// store 查询失败（Err，含花名册查询）→ warn + false：**按不放行处
/// 理**——安全面开孔从窄，故障态宁可拒绝合法请求也不放行越权读
/// （404 与无行同文案，不泄漏故障成因）。2026-11-30 起 UI transcript
/// 下钻页同款消费（pub(crate) 放开，行为零变化）。
pub(crate) async fn handoff_grants_transcript(
    st: &Arc<AppState>,
    me: &str,
    row_owner: &str,
    machine: &str,
    session_id: &str,
) -> bool {
    // 池单支的成员资格（花名册过滤）：Err 按零团队处理（fail-closed 同款）
    let my_teams = match super::handoffs::my_teams_for(st, me).await {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(
                error = %e,
                me,
                "team_members 花名册查询失败，池单支按零团队处理（fail-closed）"
            );
            Vec::new()
        }
    };
    match st
        .lt
        .store
        .handoff_reachable(me, &my_teams, row_owner, machine, session_id)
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

/// `GET /api/transcripts/{id}`（spec §A4-1）：Agent 回溯 T0 原文——
/// `:id` 双语义：
///
/// - **ULID 行 id**（非 `lt:t:` 起头）：直读 [`StoreBackend::get_transcript`]
///   加行 owner 门（`row.owner == 请求者` → 200 exact；他人行/无行 → 404
///   同义）；
/// - **`lt:t:` 指针串**（URL 编码进路径段，前缀判别后走
///   [`resolve_pointer`] 展示语义解析）：**`?owner=` 必带**（缺/空 → 400
///   指引文案）；普通用户必须 == 本人（他人 owner → 404 防探测）；解析三态
///   ——Exact → 200 exact / Changed → 200 changed（当前内容 +
///   `pointer_hash`，不静默对照）/ Missing → **200 + status=missing +
///   内容键 null**（端点可达、内容缺席，与 404 分层）。三态之上
///   再叠**行级守卫**：Exact/Changed 的在场行 owner 必须 == 请求者
///   （resolve_pointer 的旧格式/残形回落按行 id 回表不做 owner 过滤——
///   T1 audit 级合同；租户收口在端点层，不过 → 404 与无行同义）。
///
/// 窄放行（唯一既有安全面开孔）：以上 `owner == me` 门的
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
/// 超管通道：超管与无鉴权信任态对行 id 径、指针径三态一律放行
/// （可携任意 `owner` 解析指针——他人 owner 的 missing 同样回 200，
/// 探测限制只对普通用户成立）。
///
/// 授权面 = 已认证全局门（中间件 401 已拒未认证；无鉴权
/// 模式直通）。owner 口径沿身份链（token 用户名；未鉴权/无鉴权模式
/// 恒 [`DEFAULT_OWNER`]，与 capture 的 owner 注入同源）。`?max_chars=`
/// 钳 [1, 24000] 缺省 24000（[`clamp_transcript_max_chars`]）。
/// transcript 原文**未脱敏**（dream 输入侧才脱敏）——本人租户限制是
/// 安全边界（spec §A4 边界），不做 redact。
pub(super) async fn transcript_view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
    Path(id): Path<String>,
    Query(p): Query<TranscriptQuery>,
) -> Response {
    // 身份链 owner（l0 view 同源：token 用户名；无鉴权态恒 "default"
    // ——读路径无 scope 判定，不建 ScopeGuard）
    // 超管 / 无鉴权信任态：跨用户读写底账的放行位（先借用判定，再取用户名）
    let privileged = is_privileged(auth.as_deref());
    let me = auth
        .map(|e| e.0.user)
        .unwrap_or_else(|| DEFAULT_OWNER.to_string());
    let max_chars = clamp_transcript_max_chars(p.max_chars);
    if id.starts_with("lt:t:") {
        // 指针路径：owner 参数必带（缺/空 → 400 指引）
        let Some(ptr_owner) = p.owner.as_deref().map(str::trim).filter(|o| !o.is_empty()) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "query parameter `owner` is required when :id is an `lt:t:` \
                     pointer (URL-encoded): GET /api/transcripts/<pointer>?owner=<username> \
                     — pointer lookup is tenant-scoped; owner names the user the session \
                     belongs to and must be the requesting user (super admins may name any user)"
                })),
            )
                .into_response();
        };
        return match resolve_pointer(&*st.lt.store, &id, ptr_owner).await {
            // 行级守卫 + 窄放行：resolve_pointer 的
            // 旧格式/残形回落按末段行 id 回表**不做 owner 过滤**（T1 audit
            // 级合同，core 侧不改）——端点层的租户收口在此：Exact/Changed
            // 的在场行 owner 必须 == 请求者，或活跃交接单会话键命中
            // （row_owner 实参 = 行的 owner：交接单 from_user 必须对位
            // 行主）——不过 → 404 与无行同文案同码
            Ok(PointerResolution::Exact(row)) => {
                if privileged
                    || row.owner == me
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
                if privileged
                    || current.owner == me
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
            // **missing 分层仅限本人 owner**（语义零漂移）：非本人
            // owner 落 404 同义（防探测——解析无行即无 machine/session_id
            // 可探针，无单者不得凭 missing/404 差异探测他人会话）
            Ok(PointerResolution::Missing) if privileged || ptr_owner == me => {
                (StatusCode::OK, Json(TranscriptDto::missing())).into_response()
            }
            // 他人 owner + 解析无行 / 探针不通过的跨租户行：同 404
            Ok(_) => transcript_not_found(&id),
            Err(e) => error_response(e),
        };
    }
    // 行 id 路径：直读 + 行 owner 门（窄放行 OR 活跃交接单会话键命中
    // ——guard 不过 → 落 404 分支：他人行与无行同文案同码，不区分不泄漏）
    match st.lt.store.get_transcript(&id).await {
        Ok(Some(row)) => {
            if privileged
                || row.owner == me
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
}
