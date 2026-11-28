//! lingtai-mcp：`MemoryBackend` 后端契约 + MCP 工具服务器（rmcp）。
//!
//! - [`MemoryBackend`] 是跨边界记忆契约：`DirectBackend`（direct.rs）直连 lingtai-core；
//!   `RestBackend`（rest.rs）基于同一 trait 走 lingtai-serve 的 HTTP API。
//! - [`MemServer`] 用 rmcp 把八个固定工具（`mem_search`/`mem_get`/`mem_add`/
//!   `mem_capture`/`mem_source`——M31 起第五件，spec §A4-2；`mem_edit`/
//!   `mem_deprecate`——M51 起提案两件；`mem_feedback`——M52 起检索反馈
//!   信号）暴露为 MCP 工具；
//!   工具名与参数名是跨任务契约，禁止变更。
//! - 工具错误一律返回 `Err`（JSON-RPC error），不允许 panic；输入反序列化失败由
//!   rmcp 层转 `invalid_params`。
//! - M76 起工具层身份贯穿：[`IdentityPart`] 容缺提取（无身份=现状自由）、
//!   [`resolve_scope`] 钳制单点（非超管 scope 恒 `personal:<sub>`）。

pub mod direct;
pub mod rest;

pub use direct::{DirectBackend, capture_event};
pub use rest::{RestBackend, SearchError, auth_headers};

use rmcp::handler::server::common::{AsRequestContext, FromContextPart};
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{ErrorData, Implementation, ServerCapabilities, ServerInfo};
use rmcp::{Json, ServerHandler, tool, tool_handler, tool_router};

use lingtai_core::model::ProposalPatch;

/// 记忆 DTO：`core::Memory` 的纯字符串投影，跨 backend 边界的稳定形状。
/// wire 键统一 `type`（Rust 字段名保留 `type_`，serde rename）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct MemoryDto {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub scope: String,
    pub title: Option<String>,
    pub body: String,
    pub confidence: f64,
    pub status: String,
    pub tags: Vec<String>,
    pub sources: Vec<String>,
    pub modified_at: String,
}

// ---- M47 T3（spec 2026-11-24 实体图谱）：mem_search 的 graph_hits 块 ----

/// graph_hits 单条（M47 T3，spec §2.3）：实体锚定子图线性化的有向
/// 三元组行 + 溯源。wire 五键（snake_case，与 core
/// [`lingtai_core::GraphHit`] 同名投影）：`src_name → predicate →
/// dst_name` 为关系本体（规范化名，大小写折叠形态）；`source_memory_id`
/// 是下钻锚（mem_get / mem_source）；`src_status` = 溯源记忆**当前**
/// 状态（active/pending/conflict/archived；行已物理清理 → `"missing"`
/// 防御形态）——archived/conflict 如实标注由消费方自行裁量，实体面
/// **不滤状态**（关系是抽取面底账事实）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct GraphHitDto {
    pub src_name: String,
    pub predicate: String,
    pub dst_name: String,
    pub source_memory_id: String,
    pub src_status: String,
}

impl From<&lingtai_core::GraphHit> for GraphHitDto {
    fn from(h: &lingtai_core::GraphHit) -> Self {
        Self {
            src_name: h.src_name.clone(),
            predicate: h.predicate.clone(),
            dst_name: h.dst_name.clone(),
            source_memory_id: h.source_memory_id.clone(),
            src_status: h.src_status.clone(),
        }
    }
}

/// `mem_search` 响应包络（M47 T3）：`{hits: [...], graph_hits?}`。
/// `graph_hits` 为 **additive 键**——`[dream.entity_graph]` disabled /
/// scope 无锚（team/project/前缀星/无 scope）/ 实体无匹配时空集，
/// 键缺席（`skip_serializing_if`）；`hits` 条目形状与排序不变。
/// **包络演进注记**：M47 前本工具结构化输出是裸 `Vec<MemoryDto>`
/// 数组；数组顶层无法 additive 挂键，经包络对象化（工具名/参数名/
/// hits 条目形状不动——M11 冻结面）——数组索引式旧消费者需按
/// `.hits` 适配（对外公告归 M47 文档面）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MemSearchResponse {
    /// 检索命中（至多 20 条，形状/排序与 M47 前逐项一致）。
    pub hits: Vec<MemoryDto>,
    /// 实体图谱独立上下文块（空集 → 键缺席；见类型注）。
    ///
    /// **Option 形态是 schema requiredness 语义**（M47 T3 review Med）：
    /// rmcp 0.6.4 从返回类型自动生成 tools/list 的 `outputSchema`，
    /// schemars 对非 Option 字段一律标 required——`skip_serializing_if`
    /// 不影响 schema。非 Option 时 disabled/无匹配/无锚态的实例是
    /// `{"hits":[...]}`（无 graph_hits 键）而 schema 声明 required，
    /// 严格做 structuredContent schema 校验的 MCP 客户端会在缺省部署
    /// 的每次 mem_search 上判违例。`Option`（+ `default`）即标非
    /// required；实例面 None 与空集路径同语义（内部逻辑零变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_hits: Option<Vec<GraphHitDto>>,
}

/// 新增记忆请求（`mem_add` 工具与 `MemoryBackend::add` 的入参契约）。
/// wire 键统一 `type`（REST `POST /api/memories` 的 JSON 键；Rust 字段名保留 `type_`）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AddMemoryRequest {
    #[serde(rename = "type")]
    pub type_: String,
    pub body: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
}

/// 采集事件（`mem_capture` 工具与 `MemoryBackend::capture` 的入参契约）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CaptureEvent {
    pub kind: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

// ---- M31（spec §A4-2/A4-3）：mem_source 回溯聚合 + sources_readable 提示 ----

/// 回溯正文截断上限（与 T2 transcripts 端点同界：24k chars，按 UTF-8 字符
/// 边界——REST 面服务端已截断，此处二次钳制幂等无害；direct 面由本常量
/// 承担同一语义）。
pub(crate) const SOURCE_MAX_CHARS: usize = 24_000;

/// changed 标注文案（spec §A4-2 裁定原文；T3 任务指令给定）。
pub(crate) const NOTE_CHANGED: &str = "已非编码时原文（内容寻址哈希不匹配，返回当前最新行）";
/// missing 标注（T2 评审裁定：missing ≠ 404 语义须在文案显式说明防 Agent
/// 误读——missing 是指针解析结果（原文缺席、调用成功），与 404 的行不存在/
/// 无权限不同义）。行级门拦截（direct 面他人 owner 行）复用本文案——与
/// 无行不区分不泄漏（T2 的 404 统一口径在 direct 面的同构）。
pub(crate) const NOTE_MISSING: &str = "指针所指会话行已不在库中，无法回溯原文（status=missing 是指针解析结果而非错误，与 404 的行不存在/无权限不同义——调用成功，仅原文缺席）";
/// team scope 的 missing 标注（R-M31-5：非个人库无 owner 可定位会话行，
/// 回溯递延）。
pub(crate) const NOTE_TEAM_SCOPE: &str =
    "team scope 暂不支持回溯（记忆非个人库，无 owner 可定位会话行）";
/// 其余非 personal scope（无 `personal:<owner>` 前缀）的 missing 标注。
pub(crate) const NOTE_SCOPE_WITHOUT_OWNER: &str =
    "scope 非 personal:<owner> 形，无 owner 可定位会话行，暂不支持回溯";
/// REST 面 transcripts 端点 404 的标注（owner 门/行级守卫拦截——指针
/// owner 与请求者不一致或所指行不存在，跨租户原文直读不开放）。
pub(crate) const NOTE_ENDPOINT_404: &str = "回溯端点对该指针回 404：指针 owner 与请求者不一致或所指行不存在（跨租户原文直读不开放），按不可回溯处理";
/// `lt:e:` / `lt:promote:` / `lt:generalize:` 记忆指针族的 missing 标注
/// （M34，R-M34-1；M44 起三前缀族共用）：语义沿 NOTE_MISSING
/// 口径——status=missing 是指针解析结果（原件行已不在库中）而非错误，
/// 与 404 的行不存在/无权限不同义。
pub(crate) const NOTE_MEMORY_MISSING: &str = "记忆指针（lt:e:/lt:promote:/lt:generalize:）所指记忆行已不在库中，无法下钻原件（status=missing 是指针解析结果而非错误，与 404 的行不存在/无权限不同义——调用成功，仅原件缺席）";

/// `lt:e:` 条目 excerpt 截断上限（M34，spec §A4-2 补遗：body 前 200 chars，
/// 按 UTF-8 字符边界——R-M34-3 概要不递归，Agent 需要全文时对其 id 显式
/// mem_get 下钻）。
pub(crate) const MEMORY_EXCERPT_CHARS: usize = 200;

/// body 前 [`MEMORY_EXCERPT_CHARS`] 字符（字符边界截断，不切碎 UTF-8）。
pub(crate) fn memory_excerpt(body: &str) -> String {
    body.chars().take(MEMORY_EXCERPT_CHARS).collect()
}

/// `personal:<owner>` → owner 段（M31 Task 3）：dream encode 侧
/// `owner_of_scope_str(scope, default_user)` 的轻量等价——MCP 面不持有
/// `[dream] default_user` 配置，取 owner 段自映射（`default_user = "default"`
/// 的缺省部署与具名 owner 部署两形态下均与 dream 逆映射一致）。非
/// personal 前缀 / 空 owner 段 → None（team 等非个人 scope 的回溯递延，
/// R-M31-5）。M32（spec §A1-2）三段子 scope `personal:<owner>:<project>`
/// 取**首段** owner（与 dream 侧同款语义——取整段会令 mem_source 回溯
/// 查错 owner 恒 404 退化）；两段输入首段即整段，行为零漂移。
/// M35 Task 1 起实现改委托 core `tpointer::owner_of_scope`（单点防漂移
/// ——core 面 rerank 精排日期回溯与 eval qa-context-date 与本品同语义）。
pub(crate) fn owner_of_scope(scope: &str) -> Option<&str> {
    lingtai_core::tpointer::owner_of_scope(scope)
}

/// sources 里是否存在可下钻指针（R-M34-5，M34 起；M44 扩三前缀族；M51
/// 扩提案两族）：`lt:t:` transcript 指针或记忆指针族（`lt:e:` 簇指针 /
/// `lt:promote:` L1 晋升指针 / `lt:generalize:` L2 泛化指针 / `lt:edit:`
/// edit 提案指针 / `lt:deprecate:` deprecate 提案指针，R-M44-8、M51）**
/// 任一在场** → true（mem_get 的 `sources_readable` 提示与 mem_source 的
/// 回溯范围共用同一判定——语义 =「存在可下钻指针」；晋升/泛化/提案件的
/// 单族指针亦如实提示可下钻，两判定面同步前缀集）。
pub(crate) fn has_drilldown_pointer(sources: &[String]) -> bool {
    sources.iter().any(|s| {
        s.starts_with("lt:t:")
            || s.starts_with("lt:e:")
            || s.starts_with("lt:promote:")
            || s.starts_with("lt:generalize:")
            || s.starts_with("lt:edit:")      // M51 提案
            || s.starts_with("lt:deprecate:") // M51 提案
    })
}

/// （M44，R-M44-8；M51 扩提案两族）记忆指针 id 剥离：`lt:e:`（M34 簇
/// 指针）/ `lt:promote:`（L1 晋升件→个人库原件）/ `lt:generalize:`（L2
/// 泛化件→项目库原件）/ `lt:edit:`（M51 edit 提案行→目标原件）/
/// `lt:deprecate:`（M51 deprecate 提案行→目标原件）五前缀族——M34 语义
/// 原样延展（archived 放行、不递归）。空 id 残形 None（调用方 continue
/// 跳过不进聚合）。
pub(crate) fn memory_pointer_id(ptr: &str) -> Option<&str> {
    [
        "lt:e:",
        "lt:promote:",
        "lt:generalize:",
        "lt:edit:",
        "lt:deprecate:",
    ]
    .iter()
    .find_map(|p| ptr.strip_prefix(p))
    .filter(|s| !s.is_empty())
}

/// 非 personal scope 的 missing 说明（team 前缀给 R-M31-5 文案，其余给
/// 通用文案）。
pub(crate) fn non_personal_note(scope: &str) -> &'static str {
    if scope.starts_with("team:") {
        NOTE_TEAM_SCOPE
    } else {
        NOTE_SCOPE_WITHOUT_OWNER
    }
}

/// 正文按 [`SOURCE_MAX_CHARS`] 截断（字符边界，不切碎 UTF-8），返回
/// （截断后正文, 是否实际截断）。
pub(crate) fn truncate_content(content: &str) -> (String, bool) {
    if content.chars().count() > SOURCE_MAX_CHARS {
        (content.chars().take(SOURCE_MAX_CHARS).collect(), true)
    } else {
        (content.to_string(), false)
    }
}

/// mem_source 聚合响应里的记忆简报（`{id, title?, type, scope}` 四键投影
/// ——body 等全量 DTO 键不进聚合）。wire 键统一 `type`（沿 [`MemoryDto`]
/// 的 rename 先例）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MemoryBrief {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "type")]
    pub type_: String,
    pub scope: String,
}

/// 单个指针的解析结果（`mem_source` 聚合响应的 sources 元素），三形态以
/// `kind` 区分（M34 R-M34-4 additive；M41 R-M41-1 增第三形态）：
///
/// - `kind="transcript"`（`lt:t:` 回溯，M31 现状 + additive kind 键）：
///   `{kind, pointer, status, content?, truncated, pointer_hash?, note?}`——
///   status ∈ exact（原文逐字节在场）/ changed（哈希不等，返回当前最新行 +
///   指针哈希 + note）/ missing（无行 / 不可回溯 + note）；exact 无 note、
///   missing 无 content（键缺席）。
/// - `kind="memory"`（记忆指针族关联记忆概要——`lt:e:` 簇指针（M34）/
///   `lt:promote:` L1 晋升件→个人库原件 / `lt:generalize:` L2 泛化件→
///   项目库原件（M44 起三前缀，R-M44-8））：
///   `{kind, pointer, id, type, title?, status, excerpt}`——status 为原件
///   **行状态**（pending/active/conflict/archived——archived 亦可达，R-M34-2
///   溯源语义：M30 升格同轮归档的原件仍可下钻）或 missing（无行 + note，
///   id/type/title/excerpt 缺席）；excerpt = body 前
///   [`MEMORY_EXCERPT_CHARS`] 字符。不递归（R-M34-3）：原件自身 sources
///   不展开，Agent 需要时对其 id 显式 mem_get/mem_source 下钻。
/// - `kind="error"`（回溯基础设施失败隔离，M41 新）：`{kind, pointer,
///   error}`——该指针的回溯在基础设施层失败（传输错 / 5xx / 解码漂移 /
///   direct 面底账读失败），按指针折成 error entry 不炸整聚合（其余
///   entries 照常返回，聚合整体成功）；error 为完整 anyhow 因果链折平
///   （`{e:#}`——携带上游状态码/响应体与链尾根因，T1 评审 Med）。
///   **不携带 status**（回溯失败非指针解析结果）
///   与 content；403 越权不落此形态（仍硬 Err——M34 doctrine 不吞越权
///   信号）、404 仍 missing（R-M41-1 二分不动）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct SourceEntry {
    /// 条目形态：`"transcript"`（lt:t: 回溯）| `"memory"`（记忆指针族概要
    /// ——lt:e:/lt:promote:/lt:generalize:，M44 起三前缀）|
    /// `"error"`（回溯基础设施失败，M41）。
    pub kind: String,
    pub pointer: String,
    /// transcript：exact/changed/missing；memory：原件行状态或 missing。
    /// error 形态空串（wire 缺席——失败非解析结果，无 status 可言）。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// transcript 专有（memory 条目无此键——excerpt 自带 200 chars 上限，
    /// 无 24k 全文钳制语义）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pointer_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    // ---- kind="memory"（记忆指针族——lt:e:/lt:promote:/lt:generalize:，
    // M44 起三前缀）专有键（M34）----
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    // ---- kind="error"（M41，R-M41-1）专有键 ----
    /// 回溯基础设施失败的底层消息（传输错 / 5xx / 解码漂移 / direct 面
    /// 底账读失败——携带上游状态码与响应体）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl SourceEntry {
    /// exact/changed 共用构造：`content` 为服务端/direct 原文，本地按
    /// [`SOURCE_MAX_CHARS`] 钳制（REST 面服务端同界截断后的二次钳制幂等
    /// 无害，且本地越界时强制 truncated）；`truncated` 入参为上游截断
    /// 标记（REST = T2 端点的 truncated；direct = false，由本地钳制决定）。
    fn with_content(
        pointer: &str,
        status: &'static str,
        content: &str,
        truncated_upstream: bool,
        pointer_hash: Option<String>,
        note: Option<&'static str>,
    ) -> Self {
        let (content, truncated_local) = truncate_content(content);
        Self {
            kind: "transcript".to_string(),
            pointer: pointer.to_string(),
            status: status.to_string(),
            content: Some(content),
            truncated: Some(truncated_upstream || truncated_local),
            pointer_hash,
            note: note.map(str::to_string),
            id: None,
            type_: None,
            title: None,
            excerpt: None,
            error: None,
        }
    }

    pub(crate) fn exact(pointer: &str, content: &str, truncated_upstream: bool) -> Self {
        Self::with_content(pointer, "exact", content, truncated_upstream, None, None)
    }

    pub(crate) fn changed(
        pointer: &str,
        content: &str,
        truncated_upstream: bool,
        pointer_hash: String,
    ) -> Self {
        Self::with_content(
            pointer,
            "changed",
            content,
            truncated_upstream,
            Some(pointer_hash),
            Some(NOTE_CHANGED),
        )
    }

    pub(crate) fn missing(pointer: &str, note: &'static str) -> Self {
        Self {
            kind: "transcript".to_string(),
            pointer: pointer.to_string(),
            status: "missing".to_string(),
            content: None,
            truncated: Some(false),
            pointer_hash: None,
            note: Some(note.to_string()),
            id: None,
            type_: None,
            title: None,
            excerpt: None,
            error: None,
        }
    }

    /// kind="memory"（记忆指针族——`lt:e:`/`lt:promote:`/`lt:generalize:`，
    /// M44 起三前缀）命中构造：入参为原件行 DTO（direct 面
    /// `get_memory` / REST 面 `GET /api/memories/{id}` 的应答行——两形态
    /// 同一投影），excerpt 按 [`memory_excerpt`] 截断。archived 亦经此
    /// 构造如实透出（R-M34-2）。
    pub(crate) fn memory(pointer: &str, row: &MemoryDto) -> Self {
        Self {
            kind: "memory".to_string(),
            pointer: pointer.to_string(),
            status: row.status.clone(),
            content: None,
            truncated: None,
            pointer_hash: None,
            note: None,
            id: Some(row.id.clone()),
            type_: Some(row.type_.clone()),
            title: row.title.clone(),
            excerpt: Some(memory_excerpt(&row.body)),
            error: None,
        }
    }

    /// kind="memory"（记忆指针族——`lt:e:`/`lt:promote:`/`lt:generalize:`，
    /// M44 起三前缀）无行构造：missing + note（[`NOTE_MEMORY_MISSING`]）。
    pub(crate) fn memory_missing(pointer: &str, note: &'static str) -> Self {
        Self {
            kind: "memory".to_string(),
            pointer: pointer.to_string(),
            status: "missing".to_string(),
            content: None,
            truncated: None,
            pointer_hash: None,
            note: Some(note.to_string()),
            id: None,
            type_: None,
            title: None,
            excerpt: None,
            error: None,
        }
    }

    /// kind="error"（M41，R-M41-1）回溯基础设施失败构造：`msg` 为底层失败
    /// 的**完整 anyhow 因果链**（调用方以 `{e:#}` 交替格式折平——最外层
    /// context 之下的根因〔connection refused / serde 语法错 / rusqlite
    /// 错误等〕一并进 entry，T1 评审 Med）。status 置空串（wire 缺席——
    /// 失败非指针解析结果）；不携带 content / truncated / note（无从谈起）。
    pub(crate) fn trace_error(pointer: &str, msg: &str) -> Self {
        Self {
            kind: "error".to_string(),
            pointer: pointer.to_string(),
            status: String::new(),
            content: None,
            truncated: None,
            pointer_hash: None,
            note: None,
            id: None,
            type_: None,
            title: None,
            excerpt: None,
            error: Some(msg.to_string()),
        }
    }
}

/// `mem_source` 的聚合响应（两 backend 同 schema——REST 走 T2 端点 +
/// `/api/memories/{id}` 聚合、direct 进程内 `resolve_pointer`/`get_memory`
/// 聚合）：`{memory: {id, title?, type, scope}, sources: [...]}`——sources
/// 元素形态见 [`SourceEntry`]（kind=transcript / memory / error 混排，
/// 持有记忆 sources 序保持，非指针 source 不进聚合；error = 单指针回溯
/// 基础设施失败隔离，M41 起不炸聚合）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MemorySourceResponse {
    pub memory: MemoryBrief,
    pub sources: Vec<SourceEntry>,
}

/// `mem_get` 的响应形态（M31，spec §A4-3，additive——R-M31-4）：全量
/// [`MemoryDto`] 键 flatten 原样 + `sources_readable`（存在可下钻指针
/// ——`lt:t:` 或 `lt:e:` 任一在场 → true，M34 起两类，R-M34-5——Agent
/// 可感知可回溯性，配 mem_source 消费）。旧客户端忽略新键零漂移。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MemGetResponse {
    #[serde(flatten)]
    pub memory: MemoryDto,
    pub sources_readable: bool,
}

/// 记忆后端契约。
#[async_trait::async_trait]
pub trait MemoryBackend: Send + Sync {
    /// 全文检索（M47 T3 起返回 [`MemSearchResponse`] 包络：`hits` +
    /// additive `graph_hits` 块——direct 面经
    /// [`Lingtai::search_graph_hits`] 现算，rest 面中继 REST `/api/search`
    /// 的同名键；disabled / 无锚 / 无匹配 → 空集，键缺席）。
    async fn search(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
    ) -> anyhow::Result<MemSearchResponse>;
    async fn get(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>;
    async fn add(&self, req: AddMemoryRequest) -> anyhow::Result<MemoryDto>;
    async fn capture(&self, ev: CaptureEvent) -> anyhow::Result<()>;
    /// （M31 spec §A4-2；M34 扩 lt:e:；M44 扩 lt:promote:/lt:generalize:）
    /// 回溯记忆 sources 里的两类指针：`lt:t:` transcript 指针（两代指针
    /// 分径在 core/端点单点）与记忆指针族——`lt:e:` 簇指针 / `lt:promote:`
    /// L1 晋升件→个人库原件 / `lt:generalize:` L2 泛化件→项目库原件
    /// （M44 起三前缀，R-M44-8；按 id 取关联记忆行，archived 亦可达——
    /// R-M34-2；不递归——R-M34-3）；聚合 [`MemorySourceResponse`]。记忆
    /// 不在场 → `Ok(None)`（与 [`MemoryBackend::get`] 的 404 → None 契约
    /// 一致）。M41（R-M41-1）
    /// 起单指针**回溯基础设施失败**（传输错 / 5xx / 解码漂移 / direct 面
    /// 底账读失败）折 kind=error entry 不炸聚合；403 越权仍硬 Err、404 仍
    /// missing（M34 二分 doctrine 不动）。
    async fn source(&self, id: &str) -> anyhow::Result<Option<MemorySourceResponse>>;
    /// （M51）edit 提案：创建 pending 提案行（全内容快照），目标行不动
    /// ——批准经 REST/UI set_status 门面分支单点生效（R-M51-3）。
    async fn propose_edit(
        &self,
        target_id: &str,
        patch: ProposalPatch,
    ) -> anyhow::Result<MemoryDto>;
    /// （M51）deprecate 提案：reason 兼提案 body；批准后目标置 conflict。
    async fn propose_deprecate(&self, target_id: &str, reason: &str) -> anyhow::Result<MemoryDto>;
    /// （M52）检索反馈信号：events additive 落库（agent 高频反馈源）。
    async fn feedback(
        &self,
        memory_id: &str,
        signal: &str,
        query: Option<&str>,
    ) -> anyhow::Result<()>;
}

/// anyhow 错误 → MCP 错误：core 的校验错误（CoreError::Invalid）映射为 invalid_params
/// （多为调用方输入问题），其余按 internal_error 透出消息。
fn err_data(e: anyhow::Error) -> ErrorData {
    match e.downcast_ref::<lingtai_core::model::CoreError>() {
        Some(lingtai_core::model::CoreError::Invalid(msg)) => {
            ErrorData::invalid_params(msg.clone(), None)
        }
        _ => ErrorData::internal_error(e.to_string(), None),
    }
}

// ---- M76（spec 2026-11-28 工具层身份贯穿）：身份类型 + 容缺提取器 + 钳制单点 ----

/// MCP 工具层身份（M76 R-M76-1）：serve 的 auth_mw 从 AuthContext 映射
/// 并插 extensions（与 AuthContext 并存——工具层取 mcp 类型，serve
/// 内部继续用 serve 类型；依赖方向 serve→mcp 不变）。
#[derive(Debug, Clone, PartialEq)]
pub struct MemIdentity {
    /// 用户名（scope/owner 钳制的锚）。
    pub user: String,
    /// 超管标志（true=现状自由语义）。
    pub is_super: bool,
}

/// 身份提取器（R-M76-2）：rmcp 无 Option<Extension<T>> 支持（Extension
/// 缺失=invalid_params 直接报错——direct 单测/rest 网关/无鉴权形态全崩），
/// 故手写容缺形态：恒 Ok，缺失=自由（现状语义）。
///
/// 已鉴权形态 auth_mw 401 早退保证 MemIdentity 必在场——「已鉴权但无
/// 身份」路径不存在，None=自由 仅覆盖合法自由面。
pub struct IdentityPart(pub Option<MemIdentity>);

impl<S> FromContextPart<ToolCallContext<'_, S>> for IdentityPart {
    fn from_context_part(context: &mut ToolCallContext<'_, S>) -> Result<Self, rmcp::ErrorData> {
        // 提取链：RequestContext.extensions → http::request::Parts（rmcp
        // tower 注入）→ Parts.extensions → MemIdentity（serve auth_mw 插入）
        let got = context
            .as_request_context()
            .extensions
            .get::<http::request::Parts>()
            .and_then(|parts| parts.extensions.get::<MemIdentity>())
            .cloned();
        Ok(IdentityPart(got))
    }
}

/// scope 身份钳制（R-M76-3）：非超管身份下 scope 恒 personal:<sub>——
/// 显式传其他 scope（含缺省 default 非 personal 形态）→ Err（文案明确
/// 被拒值与钳制语义，不静默改写防语义欺骗）；超管/无身份 → 现状
/// requested.or(default) 自由。
///
/// 匹配规则：`== personal:<sub>` 精确，或 `starts_with("personal:<sub>:")`
/// ——三段 `personal:<sub>:<project>` 是本人项目库（M32 项目打标同款
/// 分段；冒号终结前缀防近名用户误放，如 alice/alex）。
pub fn resolve_scope(
    requested: Option<String>,
    default_scope: &str,
    identity: &IdentityPart,
) -> Result<String, String> {
    match &identity.0 {
        // 非超管：缺省回填本人库——default 一并不看（非超管会话的
        // default 不可信）；显式本人库/本人项目库放行原值；其余一律 Err
        Some(m) if !m.is_super => {
            let own = format!("personal:{}", m.user);
            match requested {
                None => Ok(own),
                Some(v) if v == own || v.starts_with(&format!("{own}:")) => Ok(v),
                Some(v) => Err(format!(
                    "身份钳制：当前身份 {sub} 仅可访问 personal:{sub}，请求的 scope {v} 被拒",
                    sub = m.user
                )),
            }
        }
        // 超管/无身份（R-M76-2 None=自由）：现状自由——requested.or(default)
        _ => Ok(requested.unwrap_or_else(|| default_scope.to_string())),
    }
}

/// MCP 工具服务器：把 [`MemoryBackend`] 暴露为八个固定工具（M31 起含
/// mem_source；M51 起含提案两件 mem_edit/mem_deprecate；M52 起含
/// mem_feedback）。默认 scope 由 `default_scope` 字段承担（mem_add 未传
/// scope 时在此回填）。
pub struct MemServer {
    pub backend: std::sync::Arc<dyn MemoryBackend>,
    pub default_scope: String,
}

impl MemServer {
    pub fn new(
        backend: std::sync::Arc<dyn MemoryBackend>,
        default_scope: impl Into<String>,
    ) -> Self {
        Self {
            backend,
            default_scope: default_scope.into(),
        }
    }
}

// ---- 工具入参 schema（参数名即跨任务契约） ----

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemSearchParams {
    query: String,
    /// 记忆类型（wire 参数名 `type`，与 mem_add 一致；Rust 字段名保留 `type_`）。
    #[serde(default, rename = "type")]
    type_: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemGetParams {
    id: String,
}

/// mem_source 入参（跨任务契约）：`{id: string}`——记忆 id。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemSourceParams {
    id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemAddParams {
    /// 记忆类型（wire 参数名 `type`，与 mem_search 一致）。
    #[serde(rename = "type")]
    r#type: String,
    body: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    sources: Option<Vec<String>>,
}

/// mem_edit 入参（M51）：PATCH 式四字段全 Option，至少一项（工具层校验
/// 后 invalid_params）；wire 参数名即契约。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemEditParams {
    id: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    confidence: Option<f64>,
}

/// mem_deprecate 入参（M51）：reason 必填（提案 body 兼审计 payload）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemDeprecateParams {
    id: String,
    reason: String,
}

/// mem_feedback 入参（M52）：signal 二元枚举。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemFeedbackParams {
    memory_id: String,
    signal: String,
    #[serde(default)]
    query: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemCaptureParams {
    kind: String,
    #[serde(default)]
    payload: Option<serde_json::Value>,
}

#[tool_router(router = tool_router)]
impl MemServer {
    /// 全文检索记忆（BM25 + 中文分词），至多 20 条，可按 type/scope 过滤。
    /// M47 T3 起响应为 `{hits, graph_hits?}` 包络（见 [`MemSearchResponse`]）。
    /// M76 起非超管身份下 scope 被钳制为本人库 `personal:<sub>`（显式
    /// 越界 → invalid_params，不静默改写）。
    #[tool(
        name = "mem_search",
        description = "Full-text search over memories (BM25 + Chinese tokenization). Optional type (episodic|semantic|procedural|feedback|user) and scope filters. Returns {hits: [up to 20 memories], graph_hits?}: graph_hits is an independent entity-graph context block — linearized triples {src_name, predicate, dst_name, source_memory_id, src_status} from the subgraph anchored on entities whose names match query tokens (exact personal scope only; src_status is the source memory's current status — archived/conflict included for your judgment). Present only when the entity graph is enabled and matched; drill into source_memory_id with mem_get/mem_source."
    )]
    async fn mem_search(
        &self,
        params: Parameters<MemSearchParams>,
        identity: IdentityPart,
    ) -> Result<Json<MemSearchResponse>, ErrorData> {
        let p = params.0;
        // M76（R-M76-3）钳制 PoC 接线：非超管身份 → resolve_scope 单点
        // 收口（缺省回填 personal:<sub>、显式越界 invalid_params——不
        // 静默改写防语义欺骗）；自由路径（超管/无身份）沿现状 Option
        // 透传（None=无过滤）——不走 resolve_scope 的缺省回填：free+None
        // 若喂 Some(default_scope) 会吞跨 scope 命中（hit 面漂移，既有
        // 「无 scope 全量」断言锁死；R-M76-6 零漂移禁）。
        let scope = if identity.0.as_ref().is_some_and(|m| !m.is_super) {
            Some(
                resolve_scope(p.scope, &self.default_scope, &identity)
                    .map_err(|msg| ErrorData::invalid_params(msg, None))?,
            )
        } else {
            p.scope
        };
        self.backend
            .search(&p.query, p.type_, scope)
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 按 id 读取单条记忆；未命中返回 null。M31 起响应附 `sources_readable`
    /// （存在可下钻指针 → true——`lt:t:` transcript 与记忆指针族
    /// `lt:e:`/`lt:promote:`/`lt:generalize:` 任一，M34 两类 R-M34-5、
    /// M44 起三前缀族；配 mem_source 回溯，additive）。
    #[tool(
        name = "mem_get",
        description = "Get a memory by id. Returns null when not found. The response carries sources_readable: true when the memory has drill-down pointers (`lt:t:` transcript pointers, or memory pointers — `lt:e:` cluster entries, `lt:promote:` promotion originals, `lt:generalize:` generalization originals) — trace them with mem_source."
    )]
    async fn mem_get(
        &self,
        params: Parameters<MemGetParams>,
    ) -> Result<Json<Option<MemGetResponse>>, ErrorData> {
        let got = self.backend.get(&params.0.id).await.map_err(err_data)?;
        Ok(Json(got.map(|memory| MemGetResponse {
            sources_readable: has_drilldown_pointer(&memory.sources),
            memory,
        })))
    }

    /// 回溯记忆 sources 里的两类指针（M34 起；M44 记忆指针族扩三前缀）：
    /// `lt:t:` transcript 原文（两代指针分径）+ 记忆指针族（`lt:e:` 簇
    /// 指针 / `lt:promote:` L1 晋升件→个人库原件 / `lt:generalize:` L2
    /// 泛化件→项目库原件——R-M44-8）关联记忆概要（archived 原件亦可
    /// 下钻，不递归）；changed/missing 附防误读 note；单指针回溯基础设施
    /// 失败（M41 起）折 kind=error entry 不炸聚合。
    #[tool(
        name = "mem_source",
        description = "Trace a memory's source pointers. Two pointer kinds: `lt:t:` transcript pointers resolve to source transcript text (both pointer generations); `lt:e:` cluster pointers — and `lt:promote:`/`lt:generalize:` promotion pointers (M44: promoted project/team rows trace back to their personal/project originals) — resolve to the linked memory rows (for `lt:e:` upgrade archives originals in the same round; `lt:promote:`/`lt:generalize:` originals are never modified — promote copies, never moves) as summaries {id, type, title?, status, excerpt (first 200 chars)} you can drill into with mem_get/mem_source. Input is a memory id. Returns {memory: {id, title?, type, scope}, sources: [{kind, pointer, ...}]}. kind=transcript entries carry {status: exact = verbatim original | changed = hash mismatch, current row returned (see note) | missing = no row behind the pointer (see note; not an error), content?, truncated, pointer_hash?, note?}; kind=memory entries carry {id, type, title?, status = the row status (pending|active|conflict|archived) or missing (no row; see note), excerpt}; kind=error entries carry {error} — that pointer's trace failed at the infrastructure level (transport / 5xx / decode drift) and is isolated per pointer; other entries are unaffected. Returns null when the memory id is not found."
    )]
    async fn mem_source(
        &self,
        params: Parameters<MemSourceParams>,
    ) -> Result<Json<Option<MemorySourceResponse>>, ErrorData> {
        self.backend
            .source(&params.0.id)
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 新增记忆：status=pending、confidence=0.5；scope 缺省用服务器默认 scope。
    #[tool(
        name = "mem_add",
        description = "Add a memory. type is one of episodic|semantic|procedural|feedback|user; semantic/procedural bodies need >=10 chars. Returns the created memory (status=pending)."
    )]
    async fn mem_add(
        &self,
        params: Parameters<MemAddParams>,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        let req = AddMemoryRequest {
            type_: p.r#type,
            body: p.body,
            title: p.title,
            scope: p.scope.or_else(|| Some(self.default_scope.clone())),
            tags: p.tags.unwrap_or_default(),
            sources: p.sources.unwrap_or_default(),
        };
        self.backend.add(req).await.map(Json).map_err(err_data)
    }

    /// 提案编辑（M51）：产 pending 提案行，目标不动；人批后生效。
    #[tool(
        name = "mem_edit",
        description = "Propose an edit to an existing memory (gated: the memory is NOT modified until a human reviewer approves). Provide at least one of body/title/tags/confidence — they replace the memory's current values, omitted fields stay. Returns the created proposal (status=pending) linked to the target via an `lt:edit:` source pointer; trace with mem_source. Do not propose on pending/archived/conflict memories or on other proposals."
    )]
    async fn mem_edit(
        &self,
        params: Parameters<MemEditParams>,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        if p.body.is_none() && p.title.is_none() && p.tags.is_none() && p.confidence.is_none() {
            return Err(ErrorData::invalid_params(
                "at least one of body/title/tags/confidence is required",
                None,
            ));
        }
        self.backend
            .propose_edit(
                &p.id,
                ProposalPatch {
                    title: p.title,
                    body: p.body,
                    tags: p.tags,
                    confidence: p.confidence,
                },
            )
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 提案废弃（M51）：产 pending 提案行；人批后目标置 conflict 软失效。
    #[tool(
        name = "mem_deprecate",
        description = "Propose deprecating an existing memory as outdated/wrong (gated: takes effect only after human approval; the memory then becomes conflict — excluded from search but traceable). reason is required and becomes the proposal text a human reads. Returns the created proposal (status=pending) linked via an `lt:deprecate:` source pointer."
    )]
    async fn mem_deprecate(
        &self,
        params: Parameters<MemDeprecateParams>,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        self.backend
            .propose_deprecate(&p.id, &p.reason)
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 反馈检索信号（M52）：adopted=该命中被采纳/rejected=无用。
    #[tool(
        name = "mem_feedback",
        description = "Report whether a memory hit was useful for your task: signal \"adopted\" (you used/trusted it) or \"rejected\" (it was useless or wrong). Pass the original query when available — it powers retrieval-quality analytics. Input is the memory id from mem_search/mem_get. Returns \"ok\"."
    )]
    async fn mem_feedback(
        &self,
        params: Parameters<MemFeedbackParams>,
    ) -> Result<String, ErrorData> {
        let p = params.0;
        self.backend
            .feedback(&p.memory_id, &p.signal, p.query.as_deref())
            .await
            .map(|()| "ok".to_string())
            .map_err(err_data)
    }

    /// 采集事件；kind="transcript" 时 payload 须含 machine/project/session_id/agent/content。
    #[tool(
        name = "mem_capture",
        description = "Capture an event or transcript. kind=\"transcript\" requires payload {machine, project, session_id, agent, content}; any other kind stores payload as an event. Returns \"ok\"."
    )]
    async fn mem_capture(&self, params: Parameters<MemCaptureParams>) -> Result<String, ErrorData> {
        let p = params.0;
        let ev = CaptureEvent {
            kind: p.kind,
            payload: p.payload.unwrap_or(serde_json::Value::Null),
        };
        self.backend
            .capture(ev)
            .await
            .map(|_| "ok".to_string())
            .map_err(err_data)
    }
}

#[tool_handler(router = Self::tool_router())]
impl ServerHandler for MemServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            protocol_version: Default::default(),
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            server_info: Implementation {
                name: "lingtai".into(),
                title: None,
                version: env!("CARGO_PKG_VERSION").into(),
                icons: None,
                website_url: None,
            },
            instructions: Some(
                "LingTai memory server: search, get, add, propose edits and deprecations (gated), capture events, trace memory sources back to transcripts, and report feedback on memory hits (adopted/rejected).".into(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srcs(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    /// owner 反解（前缀切分）：personal:<owner> → owner 段；team:/无前缀/
    /// 空段 → None（R-M31-5 递延面）。
    #[test]
    fn owner_of_scope_strips_personal_prefix() {
        assert_eq!(owner_of_scope("personal:default"), Some("default"));
        assert_eq!(owner_of_scope("personal:alice"), Some("alice"));
        assert_eq!(owner_of_scope("team:eng"), None);
        assert_eq!(owner_of_scope("personal:"), None, "空 owner 段 → None");
        assert_eq!(owner_of_scope(""), None);
        // M32: 项目打标（spec §A1-2）——三段子 scope personal:<owner>:<project>
        // 取首段 owner（与 dream owner_of_scope_str 同款语义；取整段会令
        // mem_source 回溯查错 owner → 恒 404 退化）
        assert_eq!(
            owner_of_scope("personal:alice:lingtai"),
            Some("alice"),
            "三段取首段 owner"
        );
        assert_eq!(owner_of_scope("personal::proj"), None, "空首段 → None");
    }

    /// sources_readable 判定三态（R-M34-5；M44 三前缀族，R-M44-8；M51
    /// 提案两族）：`lt:t:` 在场 → true；仅记忆指针族（`lt:e:` 簇 /
    /// `lt:promote:` 晋升 / `lt:generalize:` 泛化）在场 → true（单族指针
    /// 亦如实提示可下钻——与 mem_source 回溯范围同判定）；M51 起提案指针
    /// `lt:edit:`/`lt:deprecate:` 在场 → true（提案行经 mem_get 即得
    /// 可回溯提示，配 mem_source 回溯目标行）；各族皆无（lt:file:/
    /// chat:/空）→ false。
    #[test]
    fn has_drilldown_pointer_recognizes_both_pointer_kinds() {
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:t:mac:s:0123456789abcdef"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "chat:42",
            "lt:t:mac:s:0123456789abcdef"
        ])));
        // 仅 lt:e:（无 lt:t:）→ true：M34 起两类指针任一在场即提示可下钻
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:e:01ORIGORIGORIGORIGORIGORIG"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:file:x.md",
            "lt:e:01ORIGORIGORIGORIGORIGORIG"
        ])));
        // M44 单族指针：lt:promote:（L1 晋升件→个人原件）/
        // lt:generalize:（L2 泛化件→项目原件）任一在场 → true
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:promote:01PROMPROMPROMPROMPROM01"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:file:x.md",
            "lt:generalize:01GENGENGENGENGENGEN01"
        ])));
        // M51 提案两族：lt:edit:/lt:deprecate: 任一在场 → true（提案行
        // 单族指针即提示可下钻——Agent 据此 mem_source 回溯目标行）
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:edit:01EDITEDITEDITEDITEDIT01"
        ])));
        assert!(has_drilldown_pointer(&srcs(&[
            "lt:file:x.md",
            "lt:deprecate:01DEPRDEPRDEPRDEPRDEPR01"
        ])));
        assert!(!has_drilldown_pointer(&srcs(&["lt:file:x.md", "chat:42"])));
        assert!(!has_drilldown_pointer(&srcs(&[])));
    }

    /// （M44，R-M44-8；M51 扩五族）memory_pointer_id 五前缀族剥离：
    /// `lt:e:` / `lt:promote:` / `lt:generalize:` / `lt:edit:`（M51 提案）/
    /// `lt:deprecate:`（M51 提案）均出 id；空 id 残形 → None（五前缀
    /// 同款，调用方 continue 跳过不进聚合）；非记忆指针（lt:t:/lt:file:/
    /// chat:/裸串）→ None；近前缀 typo（lt:promot:/lt:generaliz:）→ None
    /// （不得误剥成半截 id 出查询）。
    #[test]
    fn memory_pointer_id_strips_five_prefix_families() {
        assert_eq!(
            memory_pointer_id("lt:e:01ORIGORIGORIGORIGORIGORIG"),
            Some("01ORIGORIGORIGORIGORIGORIG")
        );
        assert_eq!(
            memory_pointer_id("lt:promote:01PROMPROMPROMPROMPROM01"),
            Some("01PROMPROMPROMPROMPROM01")
        );
        assert_eq!(
            memory_pointer_id("lt:generalize:01GENGENGENGENGENGEN01"),
            Some("01GENGENGENGENGENGEN01")
        );
        // M51 提案两族：出目标 id
        assert_eq!(
            memory_pointer_id("lt:edit:01EDITEDITEDITEDITEDIT01"),
            Some("01EDITEDITEDITEDITEDIT01")
        );
        assert_eq!(
            memory_pointer_id("lt:deprecate:01DEPRDEPRDEPRDEPRDEPR01"),
            Some("01DEPRDEPRDEPRDEPRDEPR01")
        );
        // 空 id 残形 → None
        assert_eq!(memory_pointer_id("lt:e:"), None);
        assert_eq!(memory_pointer_id("lt:promote:"), None);
        assert_eq!(memory_pointer_id("lt:generalize:"), None);
        assert_eq!(memory_pointer_id("lt:edit:"), None);
        assert_eq!(memory_pointer_id("lt:deprecate:"), None);
        // 非记忆指针 → None
        assert_eq!(memory_pointer_id("lt:t:mac-1:s-1:0123456789abcdef"), None);
        assert_eq!(memory_pointer_id("lt:file:x.md"), None);
        assert_eq!(memory_pointer_id("chat:42"), None);
        assert_eq!(memory_pointer_id(""), None);
        // 近前缀 typo → None（误剥半截 id 会出幽灵查询）
        assert_eq!(memory_pointer_id("lt:promot:01XX"), None);
        assert_eq!(memory_pointer_id("lt:generaliz:01XX"), None);
    }

    /// （M51）提案前缀两族进 memory_pointer_id：出 target id；空 id 残形
    /// → None；近 typo（lt:edits:/lt:deprecation:）→ None。
    #[test]
    fn memory_pointer_id_strips_proposal_families() {
        assert_eq!(
            memory_pointer_id("lt:edit:01EDITEDITEDITEDITEDIT01"),
            Some("01EDITEDITEDITEDITEDIT01")
        );
        assert_eq!(
            memory_pointer_id("lt:deprecate:01DEPRDEPRDEPRDEPRDEPR01"),
            Some("01DEPRDEPRDEPRDEPRDEPR01")
        );
        assert_eq!(memory_pointer_id("lt:edit:"), None);
        assert_eq!(memory_pointer_id("lt:edits:01X"), None);
        assert_eq!(memory_pointer_id("lt:deprecation:01X"), None);
    }

    /// 非 personal scope 的 note 分流（team 前缀给 R-M31-5 文案）。
    #[test]
    fn non_personal_note_branches_team() {
        assert!(non_personal_note("team:eng").contains("team scope"));
        assert!(!non_personal_note("weird").contains("team scope"));
    }

    /// 截断语义：不越界原样返回 false；越界按字符截断标 true（UTF-8 边界）。
    #[test]
    fn truncate_content_clamps_at_char_boundaries() {
        assert_eq!(truncate_content("短文"), ("短文".to_string(), false));
        let long: String = "汉".repeat(SOURCE_MAX_CHARS + 5);
        let (cut, truncated) = truncate_content(&long);
        assert!(truncated);
        assert_eq!(cut.chars().count(), SOURCE_MAX_CHARS);
        assert!(cut.chars().all(|c| c == '汉'), "不切碎 UTF-8");
    }

    /// MemGetResponse wire：flatten 后 sources_readable 与全量 DTO 键同级
    /// （additive 单键，type 键不漂移）。
    #[test]
    fn mem_get_response_flattens_dto_plus_hint() {
        let dto = MemoryDto {
            id: "01M31M31M31M31M31M31M31M31".into(),
            type_: "episodic".into(),
            scope: "personal:default".into(),
            title: None,
            body: "正文".into(),
            confidence: 0.5,
            status: "pending".into(),
            tags: vec![],
            sources: srcs(&["lt:t:mac:s:0123456789abcdef"]),
            modified_at: "2026-11-22T08:00:00Z".into(),
        };
        let v = serde_json::to_value(MemGetResponse {
            sources_readable: true,
            memory: dto,
        })
        .unwrap();
        assert_eq!(v["sources_readable"], true);
        assert_eq!(v["type"], "episodic", "wire 键统一 type");
        assert_eq!(v["id"], "01M31M31M31M31M31M31M31M31");
        assert!(v.get("memory").is_none(), "flatten 不嵌套 memory 键");

        // SourceEntry wire：exact 无 note/pointer_hash 键；missing 无 content 键；
        // 上游 truncated 标记原样透出（REST 面端点已截断的正文不再被本地
        // `> 24k` 重算吞掉标记）
        let v = serde_json::to_value(SourceEntry::exact("lt:t:m:s:h", "原文", true)).unwrap();
        assert_eq!(v["status"], "exact");
        assert_eq!(v["truncated"], true, "上游截断标记透出");
        assert!(v.get("note").is_none() && v.get("pointer_hash").is_none());
        let v = serde_json::to_value(SourceEntry::missing("lt:t:m:s:h", NOTE_MISSING)).unwrap();
        assert_eq!(v["status"], "missing");
        assert!(v.get("content").is_none());
        assert_eq!(v["truncated"], false);
    }
}

// ---- M76：身份/提取器/钳制单点测试（T1） ----

#[cfg(test)]
mod m76_identity_tests {
    use super::*;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// R-M76-3 语义表全矩阵（15 臂 + 第 16 臂）：三身份（非超管
    /// sub=alice / 超管 / None=自由）× 五 requested 态（缺省 /
    /// personal:alice / personal:bob / team:eng / project:x）。
    #[test]
    fn resolve_scope_matrix() {
        const DEFAULT: &str = "personal:default";
        const EXPLICIT: [&str; 4] = ["personal:alice", "personal:bob", "team:eng", "project:x"];

        // ---- 非超管 alice：恒 personal:alice ----
        let alice = id("alice", false);
        // 缺省 → 回填本人库；default 一并不看（非超管会话的 default
        // 不可信——非 personal 形态亦不回填 default）
        assert_eq!(
            resolve_scope(None, DEFAULT, &alice).unwrap(),
            "personal:alice"
        );
        assert_eq!(
            resolve_scope(None, "team:eng", &alice).unwrap(),
            "personal:alice",
            "缺省臂不看 default 值"
        );
        // 本人库精确 → 原值放行
        assert_eq!(
            resolve_scope(Some("personal:alice".into()), DEFAULT, &alice).unwrap(),
            "personal:alice"
        );
        // 他人 personal / team / project → Err：文案含钳制语义、身份与被拒值
        for v in EXPLICIT.iter().skip(1) {
            let err = resolve_scope(Some((*v).to_string()), DEFAULT, &alice).unwrap_err();
            assert!(err.contains("身份钳制"), "钳制语义文案：{err}");
            assert!(
                err.contains("alice") && err.contains(v),
                "身份与被拒值：{err}"
            );
        }
        // 第 16 臂：本人项目库三段 personal:alice:<proj> → 放行原值
        // （前缀 personal:{sub}: 是本人库，M32 项目打标同款分段）
        assert_eq!(
            resolve_scope(Some("personal:alice:lingtai".into()), DEFAULT, &alice).unwrap(),
            "personal:alice:lingtai"
        );
        // 近名负例：personal:alex 非 alice 库（冒号终结前缀防串）
        assert!(resolve_scope(Some("personal:alex".into()), DEFAULT, &alice).is_err());

        // ---- 超管：五态全自由（requested.unwrap_or(default)——现状）----
        let super_user = id("root", true);
        assert_eq!(resolve_scope(None, DEFAULT, &super_user).unwrap(), DEFAULT);
        for v in EXPLICIT {
            assert_eq!(
                resolve_scope(Some(v.into()), DEFAULT, &super_user).unwrap(),
                v
            );
        }

        // ---- None（R-M76-2 无身份=自由）：五态同超管 ----
        let free = IdentityPart(None);
        assert_eq!(resolve_scope(None, DEFAULT, &free).unwrap(), DEFAULT);
        for v in EXPLICIT {
            assert_eq!(resolve_scope(Some(v.into()), DEFAULT, &free).unwrap(), v);
        }
    }

    /// R-M76-2 容缺提取器——缺席=自由（恒 Ok）的运行时验证：经 duplex
    /// 双流真分发（与 stdio 同构，无 HTTP 面 → extensions 恒无 Parts）
    /// 调探针工具，断言提取结果 None（不报错——rmcp 原生 Extension 缺失
    /// 即 invalid_params 的对照面）。
    ///
    /// **在场臂进程内不可构造**（brief 授权按可测性裁定）：
    /// `RequestContext` 的 peer 字段无公开构造（rmcp `Peer::new` 为
    /// pub(crate)），带 `http::request::Parts` 的请求上下文只能经 HTTP
    /// 塔层真请求产生——由 T3 serve e2e 盖（auth_mw 插 MemIdentity →
    /// 工具层读得 Some）。
    #[derive(Clone)]
    struct ProbeServer;

    #[tool_router(router = probe_router)]
    impl ProbeServer {
        /// 探针：回显提取到的身份在场性（缺席 → "absent"）。
        #[tool(name = "probe", description = "identity presence probe")]
        async fn probe(&self, identity: IdentityPart) -> Result<String, ErrorData> {
            match identity.0 {
                Some(m) => Ok(format!("{}:{}", m.user, m.is_super)),
                None => Ok("absent".to_string()),
            }
        }
    }

    #[tool_handler(router = Self::probe_router())]
    impl ServerHandler for ProbeServer {
        fn get_info(&self) -> ServerInfo {
            ServerInfo {
                protocol_version: Default::default(),
                capabilities: ServerCapabilities::builder().enable_tools().build(),
                server_info: Implementation {
                    name: "lingtai-identity-probe".into(),
                    title: None,
                    version: env!("CARGO_PKG_VERSION").into(),
                    icons: None,
                    website_url: None,
                },
                instructions: None,
            }
        }
    }

    #[tokio::test]
    async fn identity_part_absent_is_none() -> anyhow::Result<()> {
        use rmcp::ServiceExt;
        use rmcp::model::CallToolRequestParam;

        let (server_transport, client_transport) = tokio::io::duplex(4096);
        let server_handle = tokio::spawn(async move {
            ProbeServer.serve(server_transport).await?.waiting().await?;
            anyhow::Ok(())
        });
        let client = ().serve(client_transport).await?;

        let got = client
            .call_tool(CallToolRequestParam {
                name: "probe".into(),
                arguments: None,
            })
            .await?;
        assert_ne!(got.is_error, Some(true));
        let text = got
            .content
            .first()
            .and_then(|c| c.raw.as_text())
            .map(|t| t.text.as_str())
            .unwrap();
        assert_eq!(text, "absent", "无 HTTP 面 → 提取恒 Ok(None)=自由");

        client.cancel().await?;
        server_handle.await??;
        Ok(())
    }
}
