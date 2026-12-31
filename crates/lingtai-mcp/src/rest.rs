//! `RestBackend`：把 [`MemoryBackend`] 映射到 lingtai-server 的 `/api` REST 端点。
//!
//! CLI（save/search/get/index）与 local 网关共用这一层：所有 URL 只在本模块拼接
//! （`base` 是 serve 根地址）。错误约定：`get` 的 404 → `Ok(None)`；
//! 其余非 2xx（含 5xx）→ `Err`，消息携带上游状态码与响应体。
//!
//! 基础设施
//! 失败（传输错 / 5xx / 解码漂移）折 [`SourceEntry`] 的 kind=error entry
//! 按指针隔离（一条坏指针不炸整聚合，聚合整体成功；分类见
//! [`PointerFailure`]）；403 越权等其余非 2xx 仍硬 Err（doctrine：
//! 显式呈错优于静默折叠，不吞越权信号）、404 仍 missing entry。聚合外
//! 通道（get/search/add 与 source_view 的持有记忆行本体获取）
//! 错误约定不变。
//!
//! `auth_token` 配置时经 [`auth_headers`]（本 crate 客户端鉴权头
//! 统一收口）随每次调用注入。
//!
//! （spec §A4-2）：`source`（source_view）——GET `/api/memories/{id}`
//! 取行后逐 `lt:t:` 指针 GET `/api/transcripts/{urlencoded 指针}?owner=`
//! （T2 端点）聚合回溯响应。扩 `lt:e:` 簇指针：GET
//! `/api/memories/{id}`（既有 memory_get 通道——serve 侧按 id get 无 status
//! 滤，archived 原件放行）取关联记忆行聚合概要。记忆
//! 指针族扩 `lt:promote:`/`lt:generalize:`（L1 晋升件→个人库原件 / L2
//! 泛化件→项目库原件），同一 GET 通道回表。

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;

use lingtai_identity::ScopeGuard;
use lingtai_types::model::{HandoffStatus, ProposalPatch};

use crate::{
    GraphHitDto, HandoffAcceptOutcome, HandoffBrief, HandoffDetail, MemIdentity, MemoryAddRequest,
    MemoryBackend, MemoryBrief, MemoryDto, MemorySearchResponse, NOTE_ENDPOINT_404,
    NOTE_MEMORY_MISSING, NOTE_MISSING, SourceEntry, SourceViewResponse, TranscriptHitDto,
    memory_pointer_id, non_personal_note, owner_of_scope,
};

use lingtai_store::backend::{Event, ScopeView};

/// REST 后端：`base` 指向 lingtai-server 根（如 `http://127.0.0.1:8420`）。
pub struct RestBackend {
    pub base: reqwest::Url,
    /// serve 鉴权 token：`None`/空 = 不注入（鉴权关闭态零变化）；
    /// 配置后每次调用都带 [`auth_headers`] 双凭证头。
    pub auth_token: Option<String>,
    /// 请求总超时：None = 无超时（eval 批处理面——长跑自管时限）；
    /// local 网关与 CLI 注入有限值——serve 挂死有界失败。
    pub timeout: Option<std::time::Duration>,
}

/// `/api/search` 的响应形状（serve 端固定 `{"hits": [...]}`；
/// enabled 且实体锚定命中时 additive 附 `graph_hits`——键缺席 = 空集，
/// [`serde(default)`] 容忍旧版 serve / disabled / 无匹配三形态）。
/// （spec 2026-11-29 §1.2）扩 additive `transcript_hits`（serve
/// 端渲染后 DTO——snippet 形态随 serve `[search] transcript_render`
/// 配置：full = `<past_conversation>` 框架文本 / plain = 裸正文，
/// 本面纯中继不重渲染；键缺席 = 空，同款三形态容忍）。
#[derive(serde::Deserialize)]
struct SearchResponse {
    hits: Vec<MemoryDto>,
    #[serde(default)]
    graph_hits: Vec<GraphHitDto>,
    #[serde(default)]
    transcript_hits: Vec<TranscriptHitDto>,
}

/// `GET /api/events` 的响应形状（serve 端 `{events, next}`）：
/// 行结构本地镜像 core `Event`（该类型无 serde derive——沿本文件
/// `SearchResponse`/`TranscriptView` 本地镜像先例解码后回组，不给 core
/// 类型扩 derive 面；字段漂移由 serve 端 wire 契约锁）。
/// `next` **本面消费**：路由按 kind 过滤后 rows 是幸存行，
/// `next` 才是原始扫描位（scan cursor）——listen 游标据其越过白名单外
/// 区（旧「取批末事件 id」形态在过滤批上会钝滞，裁定根治）。
#[derive(serde::Deserialize)]
struct EventsResponse {
    events: Vec<EventRow>,
    #[serde(default)]
    next: Option<String>,
}

/// `events` 行镜像（id/kind/actor/payload/at 五键——serve 端 json! 手拼
/// 同序）。
#[derive(serde::Deserialize)]
struct EventRow {
    id: String,
    kind: String,
    actor: String,
    payload: serde_json::Value,
    at: String,
}

impl From<EventRow> for Event {
    fn from(r: EventRow) -> Self {
        Event {
            id: r.id,
            kind: r.kind,
            actor: r.actor,
            payload: r.payload,
            at: r.at,
        }
    }
}

/// `/api/transcripts/{id}`（T2 端点）的响应形状：wire 以 T2 实现为准
/// （`{status, id, owner, machine, project, session_id, agent, at, content,
/// truncated, pointer_hash?}`——元信息键 serde 默认忽略；回溯聚合消费
/// status/content/truncated/pointer_hash——truncated 必须取端点标记：端点
/// 已按 24k 截断的内容恰为 24000 字符，本地 `> 24000` 重算恒 false，丢标记
/// 会让 Agent 误以为拿到全文。非法 status / 缺 content 等契约漂移在
/// [`RestBackend::trace_pointer`] 处 bail。
#[derive(serde::Deserialize)]
struct TranscriptView {
    status: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    pointer_hash: Option<String>,
    /// status=purged 时的清理时刻（服务端 tombstone 占位）。
    #[serde(default)]
    purged_at: Option<String>,
}

/// 客户端鉴权头统一收口（CLI 各命令共用）：token 非空（trim 后）→
/// `Authorization: Bearer <t>` + `X-Lingtai-Token: <t>` 双头——serve 三通道
/// 任一命中即过，双头等价同值；`None`/空白 → 空 HeaderMap（不发送任何
/// 凭证头，鉴权关闭态与现状逐字节一致）。token 含 HTTP 头非法字符
/// （非 ASCII/控制字符）→ 跳过注入并 warn：错误面由服务端 401 呈现，
/// 不在客户端静默吞掉。
pub fn auth_headers(token: Option<&str>) -> reqwest::header::HeaderMap {
    let mut hs = reqwest::header::HeaderMap::new();
    let Some(t) = token.map(str::trim).filter(|t| !t.is_empty()) else {
        return hs;
    };
    let pairs = [
        (reqwest::header::AUTHORIZATION, format!("Bearer {t}")),
        (
            reqwest::header::HeaderName::from_static("x-lingtai-token"),
            t.to_string(),
        ),
    ];
    for (name, value) in pairs {
        match reqwest::header::HeaderValue::from_str(&value) {
            Ok(v) => {
                hs.insert(name, v);
            }
            Err(_) => tracing::warn!(
                "auth token 含 HTTP 头非法字符，{} 注入被跳过（服务端将回 401）",
                name.as_str()
            ),
        }
    }
    hs
}

/// `/api/search` 的失败分级：`Http` = 服务端
/// 应答了非 2xx（携带状态码——调用方可分级处置：eval 仅把 400 查询语法
/// 类失败降级为单查询 skip+计数，连接错 / 5xx 等其余失败仍硬中断）；
/// `Transport` = 请求未达或应答不可解码（连接错等，恒硬失败）。转
/// anyhow 时保持既有错误消息（`GET /api/search failed: {status}: {body}`）。
#[derive(Debug)]
pub enum SearchError {
    /// HTTP 非 2xx 应答（4xx/5xx）
    Http { status: StatusCode, body: String },
    /// 传输/解码失败（context 沿 `GET /api/search` / `decode …` 既有口径）
    Transport(anyhow::Error),
}

impl From<SearchError> for anyhow::Error {
    fn from(e: SearchError) -> Self {
        match e {
            SearchError::Http { status, body } => {
                anyhow::Error::msg(format!("GET /api/search failed: {status}: {body}"))
            }
            SearchError::Transport(e) => e,
        }
    }
}

/// 转发总超时（批 15 C1）：对齐 lingtai-llm 缺省口径——serve 挂死
/// （进程在、不响应）时 MCP 调用 60s 内失败返回，而非无限期吊死。
pub const LOCAL_FORWARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// 每次调用新建短生命周期客户端（CLI 用量下无须连接池配置）；
/// token 配置时经 `default_headers` 统一注入；恒 no_proxy——
/// local 网关/CLI 转发目标恒为本机 serve（自有面直连，见
/// `lingtai_llm::http::lingtai_client`），系统代理劫持回环只会带来
/// 启动停顿与断链面；总超时 [`LOCAL_FORWARD_TIMEOUT`]（连接拒绝/
/// 网络黑洞/挂死三分形态都有界）。
fn client_for(token: Option<&str>, timeout: Option<std::time::Duration>) -> reqwest::Client {
    let mut b = lingtai_llm::http::lingtai_client().default_headers(auth_headers(token));
    if let Some(t) = timeout {
        b = b.timeout(t);
    }
    b.build().expect("reqwest client build")
}

/// 失败响应读出 (状态码, 响应体)，供错误消息透出上游细节。
async fn read_err(r: reqwest::Response) -> (StatusCode, String) {
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    (status, body)
}

/// 抹掉只属 REST 面的随行键——serve 的单条 GET / 列表在行上下发、MCP 两形态同
/// wire（direct 的恒 None）：提案目标置顶位、请求者角色位、归档提案行的已应用位。
/// 网关每个解码 `MemoryDto` 的中继点都过这里，wire 上不出这些键。
fn strip_rest_only_keys(mut dto: MemoryDto) -> MemoryDto {
    dto.proposal_target_pinned = None;
    dto.viewer_role = None;
    dto.proposal_applied = None;
    dto
}

/// source_view 聚合内**单指针回溯**失败的二分：
///
/// - [`Infra`](PointerFailure::Infra)：回溯基础设施失败（传输错 / 5xx /
///   解码漂移）——聚合循环折 kind=error entry 按指针隔离，一条坏指针
///   不炸整聚合（聚合整体成功，其余 entries 照常返回）；
/// - [`Fatal`](PointerFailure::Fatal)：其余失败（403 越权及一切非 5xx 的
///   非 2xx 应答）——沿本模块「非 2xx → Err 整聚合」既有约定硬 Err
///   （doctrine：显式呈错优于静默折叠，不吞越权信号）。
///
/// 404 不经本类型：transcripts 侧映射 missing entry（owner 门归因文案）、
/// memories 侧映射 `Ok(None)` → missing entry，均为既有口径（二分
/// doctrine 原样保持）。转 anyhow 时两臂同形还原（消息逐字节
/// 保持——trait 版 `get` 等聚合外通道经此零漂移）。
enum PointerFailure {
    /// 基础设施失败 → error entry 隔离
    Infra(anyhow::Error),
    /// 越权等显式呈错口径 → 硬 Err 炸聚合
    Fatal(anyhow::Error),
}

impl From<PointerFailure> for anyhow::Error {
    fn from(f: PointerFailure) -> Self {
        match f {
            PointerFailure::Infra(e) | PointerFailure::Fatal(e) => e,
        }
    }
}

impl PointerFailure {
    /// 非 2xx 应答的二分构造：5xx（服务端自身缺陷）→ Infra；其余（403
    /// 越权等一切 4xx）→ Fatal。`build` 产出既有口径的错误消息（携带
    /// 上游状态码与响应体——两臂消息同形，仅处置不同）。
    fn from_status(status: StatusCode, build: impl FnOnce() -> anyhow::Error) -> Self {
        if status.as_u16() >= 500 {
            Self::Infra(build())
        } else {
            Self::Fatal(build())
        }
    }
}

/// path 段百分号编码（仅字母数字与 `-_` 原样保留）。
/// id 是路径段而非 URL 模板：`?`（截成查询串）、`/` 与 `..`（越出
/// /api/memories/）、`%`（被二次解码）等必须转义，避免改变请求路径。
/// 不用 `Url::path_segments_mut`：它对 `.`/`..` 段是静默丢弃而非编码。
fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl RestBackend {
    fn http(&self) -> reqwest::Client {
        client_for(self.auth_token.as_deref(), self.timeout)
    }

    /// （spec §A4-2）单指针回溯：GET `/api/transcripts/{urlencoded
    /// 指针}?owner=<scope 反解 owner>`——T2 端点指针路径（双语义分径在
    /// 服务端单点；三道门：owner 参数 == 请求者、resolve 三态、行级守卫）。
    /// 200 exact/changed/missing 逐态映射 [`SourceEntry`]；**404**（owner
    /// 门/行级守卫拦截）→ missing + 404 归因文案（跨租户原文直读不开放）；
    /// 其余失败经 [`PointerFailure`] 二分——5xx / 传输错 /
    /// 解码失败 → Infra（聚合循环折 error entry），403 等其余非 2xx →
    /// Fatal（硬 Err 炸聚合）。
    async fn trace_pointer(
        &self,
        pointer: &str,
        owner: &str,
    ) -> std::result::Result<SourceEntry, PointerFailure> {
        let path = format!("/api/transcripts/{}", encode_path_segment(pointer));
        let mut url = self
            .base
            .join(&path)
            .with_context(|| format!("join {path}"))
            .map_err(PointerFailure::Infra)?;
        url.query_pairs_mut().append_pair("owner", owner);
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .with_context(|| format!("GET {path}"))
            .map_err(PointerFailure::Infra)?;
        match resp.status() {
            StatusCode::NOT_FOUND => Ok(SourceEntry::missing(pointer, NOTE_ENDPOINT_404)),
            s if !s.is_success() => {
                let (_, body) = read_err(resp).await;
                Err(PointerFailure::from_status(s, || {
                    anyhow::anyhow!("GET {path} failed: {s}: {body}")
                }))
            }
            _ => {
                let v = resp
                    .json::<TranscriptView>()
                    .await
                    .with_context(|| format!("decode {path} response"))
                    .map_err(PointerFailure::Infra)?;
                let entry = match (v.status.as_str(), v.content) {
                    ("exact", Some(content)) => SourceEntry::exact(pointer, &content, v.truncated),
                    ("changed", Some(content)) => {
                        let Some(hash) = v.pointer_hash else {
                            // 解码漂移（契约破裂）→ 基础设施失败类
                            return Err(PointerFailure::Infra(anyhow::anyhow!(
                                "decode {path} response: changed without pointer_hash"
                            )));
                        };
                        SourceEntry::changed(pointer, &content, v.truncated, hash)
                    }
                    ("missing", _) => SourceEntry::missing(pointer, NOTE_MISSING),
                    // tombstone 占位（行在场、原文已清——
                    // purged_at 缺席按解码漂移不成立：服务端契约必带，但
                    // 缺席时仍给占位（时刻文案缺省）而非炸聚合）
                    ("purged", _) => {
                        let at = v.purged_at.as_deref().unwrap_or("unknown");
                        SourceEntry::purged(pointer, at)
                    }
                    (status, content) => {
                        // 解码漂移（契约破裂）→ 基础设施失败类
                        return Err(PointerFailure::Infra(anyhow::anyhow!(
                            "decode {path} response: unexpected status/content pair ({status:?}, {})",
                            if content.is_some() { "some" } else { "none" }
                        )));
                    }
                };
                Ok(entry)
            }
        }
    }

    /// [`MemoryBackend::get`] 的失败分级形态（聚合循环专用）：404 →
    /// `Ok(None)`、5xx / 传输错 / 解码漂移 → [`PointerFailure::Infra`]、
    /// 403 等其余非 2xx → [`PointerFailure::Fatal`]——各臂消息与 trait 版
    /// 逐字节一致（trait 版经 `From` 还原为 anyhow 硬 Err，聚合外通道
    /// 零漂移）。
    async fn get_graded(&self, id: &str) -> std::result::Result<Option<MemoryDto>, PointerFailure> {
        self.get_graded_with(id, false).await
    }

    /// 单条 GET 中继；`quiet` → 带 `?quiet=true`（serve 的静默读：判权次序不变、不刷本行
    /// `last_accessed_at`；旧 serve 忽略该参数、照旧响读）。错误口径与缺省读逐字相同。
    async fn get_graded_with(
        &self,
        id: &str,
        quiet: bool,
    ) -> std::result::Result<Option<MemoryDto>, PointerFailure> {
        let url = self
            .base
            .join(&format!(
                "/api/memories/{}{}",
                encode_path_segment(id),
                if quiet { "?quiet=true" } else { "" }
            ))
            .with_context(|| format!("join /api/memories/{id}"))
            .map_err(PointerFailure::Infra)?;
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .with_context(|| format!("GET /api/memories/{id}"))
            .map_err(PointerFailure::Infra)?;
        match resp.status() {
            StatusCode::NOT_FOUND => Ok(None),
            s if !s.is_success() => {
                let (_, body) = read_err(resp).await;
                Err(PointerFailure::from_status(s, || {
                    anyhow::anyhow!("GET /api/memories/{id} failed: {s}: {body}")
                }))
            }
            _ => {
                let dto = resp
                    .json::<MemoryDto>()
                    .await
                    .with_context(|| format!("decode /api/memories/{id} response"))
                    .map_err(PointerFailure::Infra)?;
                // 只属 REST 面的随行键不透传（MCP 两形态同 wire——与 direct 的恒 None 一致）
                Ok(Some(strip_rest_only_keys(dto)))
            }
        }
    }

    /// （spec §A4-2；扩 lt:e:；扩 lt:promote:/lt:generalize:；
    /// 毒指针隔离）source_view 聚合：记忆行（既有 memory_get 通道）→
    /// 逐指针分径——`lt:t:` 走 [`Self::trace_pointer`]（scope 反解 owner：
    /// `personal:<owner>`——team 等非个人 scope 无 owner，不出回溯 HTTP，
    /// 指针标 missing + 文案）；记忆指针族（`lt:e:`/`lt:promote:`/
    /// `lt:generalize:`——三前缀）走 [`Self::get_graded`]
    /// （GET `/api/memories/{id}`——archived 放行；404 → None →
    /// missing + note；不递归）。非 `lt:t:`/记忆指针族（`lt:e:`/
    /// `lt:promote:`/`lt:generalize:`）source 不进聚合。M41起
    /// 两分径的**基础设施失败**（[`PointerFailure::Infra`]
    /// ——传输错 / 5xx / 解码漂移）折 kind=error entry 按指针隔离（一条
    /// 坏指针不炸整聚合，序保持）；403 等越权信号（`Fatal`）仍 `?` 硬
    /// Err 炸聚合（doctrine 不吞）。
    async fn source_of(&self, mem: &MemoryDto) -> Result<SourceViewResponse> {
        let owner = owner_of_scope(&mem.scope);
        let mut sources = Vec::with_capacity(mem.sources.len());
        for ptr in mem.sources.iter() {
            let entry = if ptr.starts_with("lt:t:") {
                match owner {
                    Some(owner) => match self.trace_pointer(ptr, owner).await {
                        Ok(entry) => entry,
                        Err(PointerFailure::Infra(e)) => {
                            // {e:#} 全链透传（T1 评审 Med）：context 层
                            // 之下的根因（connection refused / serde
                            // 语法错等）必须进 entry 消息
                            SourceEntry::trace_error(ptr, &format!("{e:#}"))
                        }
                        Err(PointerFailure::Fatal(e)) => return Err(e),
                    },
                    None => SourceEntry::missing(ptr, non_personal_note(&mem.scope)),
                }
            } else if let Some(tid) = memory_pointer_id(ptr) {
                // 空 id 残形被 filter 拦下、走下方 continue 跳过
                // 不进聚合（dream reconcile 同款跳过口径，不出
                // /api/memories/ 空段请求）；scope 门由 serve 端 get
                // handler 的 reader ACL 承担（403 等其余非 2xx 沿模块
                // 错误约定硬失败——越权显式呈错不静默折叠；5xx/传输/
                // 解码折 error entry）。
                // 族扩 lt:promote:/lt:generalize:（L1 晋升件
                // →个人库原件 / L2 泛化件→项目库原件）——GET
                // /api/memories/{id} 回表同径同语义，三前缀共用本分径链
                // （剥离收口 lib memory_pointer_id 单点）。
                match self.get_graded(tid).await {
                    Ok(Some(row)) => SourceEntry::memory(ptr, &row),
                    Ok(None) => SourceEntry::memory_missing(ptr, NOTE_MEMORY_MISSING),
                    // {e:#} 全链透传（同 lt:t: 分径——根因进 entry 消息）
                    Err(PointerFailure::Infra(e)) => {
                        SourceEntry::trace_error(ptr, &format!("{e:#}"))
                    }
                    Err(PointerFailure::Fatal(e)) => return Err(e),
                }
            } else {
                continue;
            };
            sources.push(entry);
        }
        Ok(SourceViewResponse {
            memory: MemoryBrief {
                id: mem.id.clone(),
                title: mem.title.clone(),
                type_: mem.type_.clone(),
                scope: mem.scope.clone(),
            },
            sources,
        })
    }

    /// 全文检索（带 limit；trait 版 [`MemoryBackend::search`] 固定 20）。
    /// GET `/api/search?q=&type=&scope=&limit=`。
    pub async fn search_with_limit(
        &self,
        query: &str,
        type_: Option<&str>,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MemoryDto>> {
        self.search_with_limit_graded(query, type_, scope, limit)
            .await
            .map_err(Into::into)
    }

    /// [`search_with_limit`] 的失败分级形态：失败以 [`SearchError`] 透出
    /// （`Http` 携状态码，调用方可按 400 / 5xx / 连接错差异化处置——
    /// eval 的单查询降级判定走这里）；成功路径与错误消息（转 anyhow 后）
    /// 与 [`search_with_limit`] 完全一致。
    pub async fn search_with_limit_graded(
        &self,
        query: &str,
        type_: Option<&str>,
        scope: Option<&str>,
        limit: usize,
    ) -> std::result::Result<Vec<MemoryDto>, SearchError> {
        Ok(self
            .search_fetch_graded(query, type_, scope, None, None, None, limit)
            .await?
            .hits)
    }

    /// as-of 检索（eval bisect 臂）：`until` 闭区间过滤业务发生时间
    /// （缺值回落 `created_at`）——memory 臂播种不带发生时间，读数口径仍是
    /// 「该时刻已存在」的记忆集；失败分级同 [`Self::search_with_limit_graded`]。
    pub async fn search_until_graded(
        &self,
        query: &str,
        limit: usize,
        until: &str,
    ) -> std::result::Result<Vec<MemoryDto>, SearchError> {
        Ok(self
            .search_fetch_graded(query, None, None, None, Some(until), None, limit)
            .await?
            .hits)
    }

    /// （eval 管线化播种臂）`/api/search` 完整响应的失败分级
    /// 取数——hits 与 additive `transcript_hits` 两键一并透出（serve 端
    /// 已渲染的 DTO 直通；transcript 通道关 / 旧服务端 / 无匹配 → 空集，
    /// [`serde(default)`] 三形态容忍）。消费面 = eval `--sow pipeline`
    /// 打分循环（ranked 段 id 取 transcript_hits，QA 上下文吃渲染
    /// snippet）——失败分级与 [`search_with_limit_graded`] 同口径。
    pub async fn search_hits_transcripts_graded(
        &self,
        query: &str,
        type_: Option<&str>,
        scope: Option<&str>,
        limit: usize,
    ) -> std::result::Result<(Vec<MemoryDto>, Vec<TranscriptHitDto>), SearchError> {
        let resp = self
            .search_fetch_graded(query, type_, scope, None, None, None, limit)
            .await?;
        Ok((resp.hits, resp.transcript_hits))
    }

    /// `/api/search` 的取数本体（两 trait/CLI 口共用单点）：GET + 解码
    /// 完整响应（`hits` + additive `graph_hits`——键缺席解码为
    /// 空集，旧服务端零破坏）。`since`/`until`（M99）非 None 时
    /// append 到 query（serve 端校验——非法 400 原样上抛）。
    #[allow(clippy::too_many_arguments)] // as_of 一参超 7 上限（G2 通道；仓库既有口径）
    async fn search_fetch_graded(
        &self,
        query: &str,
        type_: Option<&str>,
        scope: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
        as_of: Option<&str>,
        limit: usize,
    ) -> std::result::Result<SearchResponse, SearchError> {
        let mut url = self
            .base
            .join("/api/search")
            .context("join /api/search")
            .map_err(SearchError::Transport)?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("q", query);
            if let Some(t) = type_ {
                q.append_pair("type", t);
            }
            if let Some(s) = scope {
                q.append_pair("scope", s);
            }
            if let Some(v) = since {
                q.append_pair("since", v);
            }
            if let Some(v) = until {
                q.append_pair("until", v);
            }
            // G2 历史回看通道：as_of 透传（与 since/until 互斥在 serve 端 400）
            if let Some(v) = as_of {
                q.append_pair("as_of", v);
            }
            q.append_pair("limit", &limit.max(1).to_string());
        }
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/search")
            .map_err(SearchError::Transport)?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            return Err(SearchError::Http { status, body });
        }
        resp.json::<SearchResponse>()
            .await
            .context("decode /api/search response")
            .map_err(SearchError::Transport)
    }

    /// 画像正文预载（会话启动 hook 的画像段取数）：GET
    /// `/api/memories?type=user&status=active[&pinned=false]`——复用既有列表面
    /// （type 过滤 + TTL 隐身缺省口径；排除置顶由调用方按需声明）。
    pub async fn profile_fetch(
        &self,
        scope: Option<&str>,
        limit: usize,
        exclude_pinned: bool,
    ) -> Result<Vec<crate::MemoryDto>> {
        let mut url = self
            .base
            .join("/api/memories")
            .context("join /api/memories")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("type", "user");
            q.append_pair("status", "active");
            if exclude_pinned {
                // 已置顶的 user 型只走会话启动的置顶段（全文注入）；旧服务端
                // 忽略不认识的参数，那里也没有置顶行
                q.append_pair("pinned", "false");
            }
            if let Some(s) = scope {
                q.append_pair("scope", s);
            }
            q.append_pair("limit", &limit.max(1).to_string());
        }
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/memories (profile)")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/memories (profile) failed: {status}: {body}");
        }
        let dtos: Vec<crate::MemoryDto> = resp
            .json()
            .await
            .context("decode /api/memories (profile) body")?;
        Ok(dtos.into_iter().map(strip_rest_only_keys).collect())
    }

    /// 置顶列表（会话启动 hook 的置顶段取数）：GET `/api/memories?pinned=true&
    /// status=active&order=created_at_asc`。返回前按 DTO 的 `pinned` 再过滤
    /// 一遍——旧服务端会忽略不认识的查询参数。第二项 = 服务端的置顶总数。
    pub async fn pinned_fetch(
        &self,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<(Vec<crate::MemoryDto>, u64)> {
        let mut url = self
            .base
            .join("/api/memories")
            .context("join /api/memories")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("pinned", "true");
            q.append_pair("status", "active");
            if let Some(s) = scope {
                q.append_pair("scope", s);
            }
            q.append_pair("order", "created_at_asc");
            q.append_pair("limit", &limit.max(1).to_string());
        }
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/memories (pinned)")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/memories (pinned) failed: {status}: {body}");
        }
        let header_total = resp
            .headers()
            .get("X-Total-Count")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let mems: Vec<crate::MemoryDto> = resp
            .json()
            .await
            .context("decode /api/memories (pinned) body")?;
        let mems: Vec<crate::MemoryDto> = mems
            .into_iter()
            .map(strip_rest_only_keys)
            .filter(|m| m.pinned)
            .collect();
        // 旧服务端回的是全部 active 行、DTO 没有置顶位：过滤后为空，总数
        // 也按 0 算，免得尾部告知行凭空报「未加载」
        let total = if mems.is_empty() {
            0
        } else {
            header_total.unwrap_or(0).max(mems.len() as u64)
        };
        Ok((mems, total))
    }

    /// 置顶 / 取消置顶：PATCH `/api/memories/{id}` 只带 `pinned` 一个键，
    /// 返回更新后的 DTO（调用方自行核对 `pinned` 是否置上）。
    pub async fn patch_pinned(&self, id: &str, pinned: bool) -> Result<crate::MemoryDto> {
        let url = self
            .base
            .join(&format!("/api/memories/{}", encode_path_segment(id)))
            .context("join /api/memories/{id}")?;
        let resp = self
            .http()
            .patch(url)
            .json(&serde_json::json!({ "pinned": pinned }))
            .send()
            .await
            .context("PATCH /api/memories/{id} (pinned)")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("PATCH /api/memories/{id} (pinned) failed: {status}: {body}");
        }
        let dto = resp
            .json::<crate::MemoryDto>()
            .await
            .context("decode PATCH /api/memories/{id} (pinned) body")?;
        Ok(strip_rest_only_keys(dto))
    }

    /// scope 索引视图（MEMORY.md 列表文本）。GET `/api/index?scope=&max_lines=`。
    pub async fn index_view(&self, scope: Option<&str>, max_lines: usize) -> Result<String> {
        let mut url = self.base.join("/api/index").context("join /api/index")?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(s) = scope {
                q.append_pair("scope", s);
            }
            q.append_pair("max_lines", &max_lines.max(1).to_string());
        }
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/index")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/index failed: {status}: {body}");
        }
        resp.text().await.context("read /api/index body")
    }
}

#[async_trait::async_trait]
impl MemoryBackend for RestBackend {
    /// 工具层没有身份，恒回信任态——授权在 serve 的 REST 面按网关令牌判。
    async fn scope_guard(&self, _identity: Option<&MemIdentity>) -> Result<ScopeGuard> {
        Ok(ScopeGuard::trusted())
    }

    async fn search(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
    ) -> Result<MemorySearchResponse> {
        // graph_hits 由 serve 端算（配置在服务端），本面纯中继
        // REST `/api/search` 的 additive 键——键缺席（旧服务端/disabled/
        // 无锚/无匹配）解码为空集，memory_search wire 同态缺席。空 → None
        // （review Med）：实例键缺席与 outputSchema 非 required 声明一致。
        // transcript_hits 同款中继（serve 已渲染——snippet 直通
        // 不重渲染；空集 → 键缺席）。
        let resp = self
            .search_fetch_graded(
                query,
                type_.as_deref(),
                scope.as_deref(),
                None,
                None,
                None,
                20,
            )
            .await
            .map_err(Into::<anyhow::Error>::into)?;
        Ok(MemorySearchResponse {
            hits: resp.hits,
            graph_hits: (!resp.graph_hits.is_empty()).then_some(resp.graph_hits),
            transcript_hits: (!resp.transcript_hits.is_empty()).then_some(resp.transcript_hits),
            retrieval: None, // v1 边界：rest 网关不解析 serve 的 additive 键（旧 serve 兼容）
        })
    }

    /// 身份感知检索覆写：rest 形态身份在 serve 端按呈递
    /// token 解析（transcript 通道 owner 锚由服务端 guard 承担）——
    /// 显式委托 [`Self::search`]。`since`/`until`（M99）raw 串 append
    /// 到 `/api/search` query——校验/归一在 serve 端（非法 400 →
    /// `SearchError::Http` → 工具层 err_data）。批 11 起 trait 零缺省
    /// 实现（spec §5.2——语义与原缺省体逐字节同）。
    #[allow(clippy::too_many_arguments)]
    async fn search_as(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
        _owner: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
        as_of: Option<&str>,
        _view: Option<&ScopeView>,
    ) -> Result<MemorySearchResponse> {
        let resp = self
            .search_fetch_graded(
                query,
                type_.as_deref(),
                scope.as_deref(),
                since,
                until,
                as_of,
                20,
            )
            .await
            .map_err(Into::<anyhow::Error>::into)?;
        Ok(MemorySearchResponse {
            hits: resp.hits,
            graph_hits: (!resp.graph_hits.is_empty()).then_some(resp.graph_hits),
            transcript_hits: (!resp.transcript_hits.is_empty()).then_some(resp.transcript_hits),
            retrieval: None, // v1 边界：rest 网关不解析 serve 的 additive 键（旧 serve 兼容）
        })
    }

    async fn get(&self, id: &str) -> Result<Option<MemoryDto>> {
        // 单实现收口 get_graded——Infra/Fatal 同形还原 anyhow（消息
        // 逐字节保持既有口径），聚合外调用面零漂移
        self.get_graded(id).await.map_err(Into::into)
    }

    async fn get_quiet(&self, id: &str) -> Result<Option<MemoryDto>> {
        // 网关形态的授权在 serve 的 REST 面（静默读之后先判权、次序不变），工具层对它
        // 没有身份——走 serve 的静默读 `?quiet=true`：判权预读不刷本行 last_accessed_at
        //（与直连形态同口径；旧 serve 忽略该参数照旧响读）
        self.get_graded_with(id, true).await.map_err(Into::into)
    }

    /// 中继既有列表端点（零新 REST 面）——过滤语义在服务端（type/status/
    /// exclude_expired 由端点缺省承担），本面纯转发；scope 仅 Some 时入 query
    /// （None = 自由路径全库，不带段）。`view` 不消费：可见性由 serve 端按令牌叠加。
    async fn list_skills(
        &self,
        scope: Option<&str>,
        limit: u32,
        _view: Option<&ScopeView>,
    ) -> Result<Vec<MemoryDto>> {
        let mut url = self
            .base
            .join("/api/memories")
            .context("join /api/memories")?;
        url.query_pairs_mut()
            .append_pair("type", "procedural")
            .append_pair("status", "active")
            .append_pair("limit", &limit.to_string());
        if let Some(s) = scope {
            url.query_pairs_mut().append_pair("scope", s);
        }
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/memories（list_skills）")?;
        let status = resp.status();
        if !status.is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/memories failed: {status}: {body}");
        }
        let dtos = resp.text().await.context("read /api/memories body")?;
        let dtos: Vec<MemoryDto> =
            serde_json::from_str(&dtos).context("decode /api/memories response (list_skills)")?;
        Ok(dtos.into_iter().map(strip_rest_only_keys).collect())
    }

    /// 到期目录中继：GET `/api/due?scope=&window_secs=`（serve
    /// T7 路由——due 谓词/reader 门/升序在服务端单点；窗口缺省不限在
    /// 两端同值——本面恒传显式值，serve 端缺省仅为裸 REST 调用者保留）。
    /// 响应 `Vec<MemoryDto>` 与 `/api/memories` 同 schema（含
    /// trigger_at/fired_at 读键——`render_due_catalog` 消费 trigger_at）。
    /// scope 仅 Some 时入 query（None = 自由路径全库，不带段——
    /// `list_skills` 同款形态）。
    async fn list_due(&self, scope: Option<&str>, window_secs: u64) -> Result<Vec<MemoryDto>> {
        let mut url = self.base.join("/api/due").context("join /api/due")?;
        url.query_pairs_mut()
            .append_pair("window_secs", &window_secs.to_string());
        if let Some(s) = scope {
            url.query_pairs_mut().append_pair("scope", s);
        }
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/due（list_due）")?;
        let status = resp.status();
        if !status.is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/due failed: {status}: {body}");
        }
        let dtos = resp.text().await.context("read /api/due body")?;
        let dtos: Vec<MemoryDto> =
            serde_json::from_str(&dtos).context("decode /api/due response (list_due)")?;
        Ok(dtos.into_iter().map(strip_rest_only_keys).collect())
    }

    async fn add(&self, req: MemoryAddRequest) -> Result<MemoryDto> {
        let url = self
            .base
            .join("/api/memories")
            .context("join /api/memories")?;
        let resp = self
            .http()
            .post(url)
            .json(&req)
            .send()
            .await
            .context("POST /api/memories")?;
        let status = resp.status();
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("POST /api/memories failed: {status}: {body}");
        }
        let dto = resp
            .json::<MemoryDto>()
            .await
            .context("decode POST /api/memories response")?;
        Ok(strip_rest_only_keys(dto))
    }

    /// edit 提案中继：POST `/api/memories/{id}/edit-proposal`，体
    /// = ProposalPatch 序列化（与 serve 端反序列化同 schema——URL 契约即
    /// serve 侧提案端点）。非 2xx → Err 消息携带上游状态码与响应体（沿
    /// add 的既有口径，不静默吞）。目标行校验链（active / 非提案行 /
    /// 单开互斥 / not found）在服务端单事务内。
    async fn propose_edit(&self, target_id: &str, patch: ProposalPatch) -> Result<MemoryDto> {
        let url = self
            .base
            .join(&format!("/api/memories/{target_id}/edit-proposal"))
            .context("join edit-proposal")?;
        let resp = self
            .http()
            .post(url)
            .json(&patch)
            .send()
            .await
            .context("POST edit-proposal")?;
        let status = resp.status();
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("POST /api/memories/{target_id}/edit-proposal failed: {status}: {body}");
        }
        let dto = resp
            .json::<MemoryDto>()
            .await
            .context("decode edit-proposal response")?;
        Ok(strip_rest_only_keys(dto))
    }

    /// deprecate 提案中继：POST `/api/memories/{id}/deprecate-proposal`，
    /// 体 = `{"reason": ...}` 单键（reason 兼提案 body——serve 端同语义）。
    /// 非 2xx 处置同上。
    async fn propose_deprecate(&self, target_id: &str, reason: &str) -> Result<MemoryDto> {
        let url = self
            .base
            .join(&format!("/api/memories/{target_id}/deprecate-proposal"))
            .context("join deprecate-proposal")?;
        let resp = self
            .http()
            .post(url)
            .json(&serde_json::json!({ "reason": reason }))
            .send()
            .await
            .context("POST deprecate-proposal")?;
        let status = resp.status();
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("POST /api/memories/{target_id}/deprecate-proposal failed: {status}: {body}");
        }
        let dto = resp
            .json::<MemoryDto>()
            .await
            .context("decode deprecate-proposal response")?;
        Ok(strip_rest_only_keys(dto))
    }

    /// 身份感知 edit 提案覆写：rest 形态治理由 serve 端
    /// reader/writer ACL 承担（operator 身份在服务端）——显式委托
    /// [`Self::propose_edit`]。`guard` 忽略：角色复判在 serve 端
    /// `row_for_write`（direct 形态的 #65 窄窗在 rest 面不存在——
    /// 治理整个在服务端）。批 11 起 trait 零缺省实现（spec §5.2
    /// ——语义与原缺省体逐字节同）。
    async fn propose_edit_as(
        &self,
        target_id: &str,
        patch: ProposalPatch,
        _operator: Option<&str>,
        _guard: Option<&ScopeGuard>,
    ) -> Result<MemoryDto> {
        self.propose_edit(target_id, patch).await
    }

    /// 身份感知 deprecate 提案覆写：同 [`Self::propose_edit_as`]
    /// 分工（治理在 serve 端）——显式委托 [`Self::propose_deprecate`]。
    async fn propose_deprecate_as(
        &self,
        target_id: &str,
        reason: &str,
        _operator: Option<&str>,
        _guard: Option<&ScopeGuard>,
    ) -> Result<MemoryDto> {
        self.propose_deprecate(target_id, reason).await
    }

    /// ack 中继：POST `/api/memories/{id}/ack`（无请求体——
    /// fire 的 `fired_at` 落账由存储层扫描循环独占）。200 体 `{acked: n}`
    /// 逐值回传（幂等 0 直通——两形态同 schema）；非 2xx → Err 消息
    /// 携带上游状态码与响应体（沿 [`Self::propose_deprecate`] 既有口径
    /// ——未知 id 的 404 原样透传，不静默吞为 0）。`operator` 忽略：
    /// serve 端按呈递 token 解析身份（治理门与事件 actor 都在服务端——
    /// [`Self::propose_edit_as`] 同款分工）。
    async fn ack(&self, id: &str, _operator: Option<&str>) -> Result<u64> {
        let path = format!("/api/memories/{}/ack", encode_path_segment(id));
        let url = self
            .base
            .join(&path)
            .with_context(|| format!("join {path}"))?;
        let resp = self
            .http()
            .post(url)
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        let status = resp.status();
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("POST {path} failed: {status}: {body}");
        }
        #[derive(serde::Deserialize)]
        struct AckResponse {
            acked: u64,
        }
        resp.json::<AckResponse>()
            .await
            .with_context(|| format!("decode {path} response"))
            .map(|v| v.acked)
    }

    /// 交接单目录中继：GET `/api/handoffs?direction=&status=pending,accepted`
    /// （鉴权与收窄在服务端——serve 按 token 解析身份，[`Self::ack`] 同款分工）。
    async fn handoff_list(
        &self,
        direction: &str,
        _me: Option<&str>,
        _is_super: bool,
    ) -> Result<Vec<HandoffBrief>> {
        let mut url = self
            .base
            .join("/api/handoffs")
            .context("join /api/handoffs")?;
        url.query_pairs_mut()
            .append_pair("direction", direction)
            .append_pair("status", "pending,accepted");
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/handoffs（handoff_list）")?;
        let status = resp.status();
        if !status.is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/handoffs failed: {status}: {body}");
        }
        let body = resp.text().await.context("read /api/handoffs body")?;
        serde_json::from_str(&body).context("decode /api/handoffs response (handoff_list)")
    }

    /// 详情中继：GET `/api/handoffs/{id}`；404（无行 / 越权同义）→ None。
    async fn handoff_get(
        &self,
        id: &str,
        _me: Option<&str>,
        _is_super: bool,
    ) -> Result<Option<HandoffDetail>> {
        let path = format!("/api/handoffs/{}", encode_path_segment(id));
        let url = self
            .base
            .join(&path)
            .with_context(|| format!("join {path}"))?;
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .with_context(|| format!("GET {path}"))?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("GET {path} failed: {status}: {body}");
        }
        let body = resp
            .text()
            .await
            .with_context(|| format!("read {path} body"))?;
        serde_json::from_str(&body).with_context(|| format!("decode {path} response (handoff_get)"))
    }

    /// 接手中继：POST `/api/handoffs/{id}/accept`（200 体取 status）。幂等面：
    /// 409 回查详情——已是 accepted 折 `already=true` 成功，其余（done /
    /// cancelled / 回查 None）透传上游冲突；回查报错则两侧信息一并上抛。
    async fn handoff_accept(
        &self,
        id: &str,
        _me: Option<&str>,
        _is_super: bool,
    ) -> Result<HandoffAcceptOutcome> {
        let path = format!("/api/handoffs/{}/accept", encode_path_segment(id));
        let url = self
            .base
            .join(&path)
            .with_context(|| format!("join {path}"))?;
        let resp = self
            .http()
            .post(url)
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        let status = resp.status();
        // 幂等面：REST 对重复 accept 回 409——回查详情判别「已是 accepted」
        if status == StatusCode::CONFLICT {
            let (status, body) = read_err(resp).await;
            let conflict = format!("POST {path} failed: {status}: {body}");
            return match self.handoff_get(id, None, true).await {
                Ok(Some(d)) if d.base.status == HandoffStatus::Accepted.as_str() => {
                    Ok(HandoffAcceptOutcome {
                        status: d.base.status,
                        already: true,
                    })
                }
                Ok(_) => bail!("{conflict}"),
                // 回查报错不得吞掉上游冲突：两侧信息一并上抛
                Err(e) => bail!("{conflict} (conflict probe failed: {e:#})"),
            };
        }
        if !status.is_success() {
            let (status, body) = read_err(resp).await;
            bail!("POST {path} failed: {status}: {body}");
        }
        #[derive(serde::Deserialize)]
        struct ActionDto {
            status: String,
        }
        let dto = resp
            .json::<ActionDto>()
            .await
            .with_context(|| format!("decode {path} response"))?;
        Ok(HandoffAcceptOutcome {
            status: dto.status,
            already: false,
        })
    }

    /// 事件游标增量读中继：GET `/api/events?after=…&limit=…`
    /// （webhook 投递面同原语的 REST 形态——本面即订阅 listen 的数据源）。
    /// `after` None = 不带段（serve 端缺省从头）；limit 直传（serve 端
    /// 钳 [1,500]——本面 200 批窗远在其内）。行镜像解码回组 `Event`
    /// （[`EventsResponse`]）。返回 `(幸存行, scan 位)`
    /// ——scan 位 = 路由 `next`（**原始扫描位**：路由按 kind 过滤后 rows
    /// 是幸存行、next 恒原始批尾，listen 游标据其越过白名单外区；缺键
    /// /null 回退 None，listen 侧 or_else 批尾兜底）。非 2xx → Err 携
    /// 上游状态码与响应体（提案中继同口径）。
    async fn list_events_since(
        &self,
        after: Option<&str>,
        limit: u32,
    ) -> Result<(Vec<Event>, Option<String>)> {
        let mut url = self.base.join("/api/events").context("join /api/events")?;
        if let Some(a) = after {
            url.query_pairs_mut().append_pair("after", a);
        }
        url.query_pairs_mut()
            .append_pair("limit", &limit.to_string());
        let resp = self
            .http()
            .get(url)
            .send()
            .await
            .context("GET /api/events")?;
        let status = resp.status();
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("GET /api/events failed: {status}: {body}");
        }
        let decoded = resp
            .json::<EventsResponse>()
            .await
            .context("decode /api/events response")?;
        let scan = decoded.next;
        Ok((decoded.events.into_iter().map(Event::from).collect(), scan))
    }

    async fn source(&self, id: &str) -> Result<Option<SourceViewResponse>> {
        // 记忆行经既有 memory_get 通道（404 → None 契约复用）
        match self.get(id).await? {
            Some(mem) => self.source_of(&mem).await.map(Some),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 批 15 C1：转发链恒带 60s 总超时（serve 挂死有界失败；reqwest
    /// timeout 语义由库保证——60s 真等不可测，锁常量值与构造引用）。
    #[test]
    fn local_forward_timeout_is_60s() {
        assert_eq!(LOCAL_FORWARD_TIMEOUT, std::time::Duration::from_secs(60));
    }
}
