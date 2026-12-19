//! source_view 指针族：回溯聚合的指针解析/截断/文案与聚合响应形态
//! （spec §A4-2/A4-3；direct/rest 两 backend 同 schema 共用单源）。

use super::*;

// ---- （spec §A4-2/A4-3）source_view 回溯聚合 + sources_readable 提示 ----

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
/// team scope 的 missing 标注（非个人库无 owner 可定位会话行，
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
/// （三前缀族共用）：语义沿 NOTE_MISSING
/// 口径——status=missing 是指针解析结果（原件行已不在库中）而非错误，
/// 与 404 的行不存在/无权限不同义。
pub(crate) const NOTE_MEMORY_MISSING: &str = "记忆指针（lt:e:/lt:promote:/lt:generalize:）所指记忆行已不在库中，无法下钻原件（status=missing 是指针解析结果而非错误，与 404 的行不存在/无权限不同义——调用成功，仅原件缺席）";

/// `lt:e:` 条目 excerpt 截断上限（spec §A4-2 补遗：body 前 200 chars，
/// 按 UTF-8 字符边界——概要不递归，Agent 需要全文时对其 id 显式
/// memory_get 下钻）。
pub(crate) const MEMORY_EXCERPT_CHARS: usize = 200;

/// body 前 [`MEMORY_EXCERPT_CHARS`] 字符（字符边界截断，不切碎 UTF-8）。
pub(crate) fn memory_excerpt(body: &str) -> String {
    body.chars().take(MEMORY_EXCERPT_CHARS).collect()
}

/// `personal:<owner>` → owner 段：dream encode 侧
/// `owner_of_scope_str(scope, default_user)` 的轻量等价——MCP 面不持有
/// `[dream] default_user` 配置，取 owner 段自映射（`default_user = "default"`
/// 的缺省部署与具名 owner 部署两形态下均与 dream 逆映射一致）。非
/// personal 前缀 / 空 owner 段 → None（team 等非个人 scope 的回溯递延
/// ）。（spec §A1-2）三段子 scope `personal:<owner>:<project>`
/// 取**首段** owner（与 dream 侧同款语义——取整段会令 source_view 回溯
/// 查错 owner 恒 404 退化）；两段输入首段即整段，行为零漂移。
/// 实现改委托 core `tpointer::owner_of_scope`（单点防漂移
/// ——core 面 rerank 精排日期回溯与本品同语义）。
pub(crate) fn owner_of_scope(scope: &str) -> Option<&str> {
    lingtai_types::pointer::owner_of_scope(scope)
}

/// sources 里是否存在可下钻指针（
/// 扩提案两族）：`lt:t:` transcript 指针或记忆指针族（`lt:e:` 簇指针 /
/// `lt:promote:` L1 晋升指针 / `lt:generalize:` L2 泛化指针 / `lt:edit:`
/// edit 提案指针 / `lt:deprecate:` deprecate 提案指针）**
/// 任一在场** → true（memory_get 的 `sources_readable` 提示与 source_view 的
/// 回溯范围共用同一判定——语义 =「存在可下钻指针」；晋升/泛化/提案件的
/// 单族指针亦如实提示可下钻，两判定面同步前缀集）。
pub(crate) fn has_drilldown_pointer(sources: &[String]) -> bool {
    sources.iter().any(|s| {
        s.starts_with("lt:t:")
            || s.starts_with("lt:e:")
            || s.starts_with("lt:promote:")
            || s.starts_with("lt:generalize:")
            || s.starts_with("lt:edit:")      // edit 提案
            || s.starts_with("lt:deprecate:") // deprecate 提案
    })
}

/// 记忆指针 id 剥离：`lt:e:`（簇
/// 指针）/ `lt:promote:`（L1 晋升件→个人库原件）/ `lt:generalize:`（L2
/// 泛化件→项目库原件）/ `lt:edit:`（edit 提案行→目标原件）/
/// `lt:deprecate:`（deprecate 提案行→目标原件）五前缀族——语义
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

/// 非 personal scope 的 missing 说明（team 前缀给专属文案，其余给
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

/// source_view 聚合响应里的记忆简报（`{id, title?, type, scope}` 四键投影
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

/// 单个指针的解析结果（`source_view` 聚合响应的 sources 元素），三形态以
/// `kind` 区分（additive；增第三形态）：
///
/// - `kind="transcript"`（`lt:t:` 回溯 + additive kind 键）：
///   `{kind, pointer, status, content?, truncated, pointer_hash?, note?}`——
///   status ∈ exact（原文逐字节在场）/ changed（哈希不等，返回当前最新行 +
///   指针哈希 + note）/ missing（无行 / 不可回溯 + note）；exact 无 note、
///   missing 无 content（键缺席）。
/// - `kind="memory"`（记忆指针族关联记忆概要——`lt:e:` 簇指针/
///   `lt:promote:` L1 晋升件→个人库原件 / `lt:generalize:` L2 泛化件→
///   项目库原件（三前缀））：
///   `{kind, pointer, id, type, title?, status, excerpt, scope}`——status 为原件
///   **行状态**（pending/active/conflict/archived——archived 亦可达
///   升格同轮归档的原件仍可下钻）或 missing（无行 + note，
///   id/type/title/excerpt 缺席）；excerpt = body 前
///   [`MEMORY_EXCERPT_CHARS`] 字符。不递归：原件自身 sources
///   不展开，Agent 需要时对其 id 显式 memory_get/source_view 下钻。
/// - `kind="error"`（回溯基础设施失败隔离）：`{kind, pointer,
///   error}`——该指针的回溯在基础设施层失败（传输错 / 5xx / 解码漂移 /
///   direct 面底账读失败），按指针折成 error entry 不炸整聚合（其余
///   entries 照常返回，聚合整体成功）；error 为完整 anyhow 因果链折平
///   （`{e:#}`——携带上游状态码/响应体与链尾根因，T1 评审 Med）。
///   **不携带 status**（回溯失败非指针解析结果）
///   与 content；403 越权不落此形态（仍硬 Err——doctrine 不吞越权
///   信号）、404 仍 missing（二分不动）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct SourceEntry {
    /// 条目形态：`"transcript"`（lt:t: 回溯）| `"memory"`（记忆指针族概要
    /// ——lt:e:/lt:promote:/lt:generalize:——三前缀）|
    /// `"error"`（回溯基础设施失败）。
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
    // 三前缀）专有键----
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    /// 被指向行的 scope——工具层判读权用（回表走静默读，判权须先于触该行
    /// recency）；仅 memory 条目携带。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    // ---- kind="error"专有键 ----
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
            scope: None,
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
            scope: None,
            error: None,
        }
    }

    /// 行在场但内容已过保留期清理
    /// （status=purged，`lt:t:` 指针链不断——与 missing 的行不在库语义
    /// 分层）；note 说明清理时刻语义。direct 面专用（REST 面在
    /// TranscriptDto::of_row 收口同口径）。
    pub(crate) fn purged(pointer: &str, purged_at: &str) -> Self {
        Self {
            kind: "transcript".to_string(),
            pointer: pointer.to_string(),
            status: "purged".to_string(),
            content: None,
            truncated: Some(false),
            pointer_hash: None,
            note: Some(format!(
                "会话内容已过保留期自动清理（清理时刻 {purged_at}）；\
                 行元数据保留、指针链有效，原文不可回溯——\
                 与 missing（行不在库）语义不同"
            )),
            id: None,
            type_: None,
            title: None,
            excerpt: None,
            scope: None,
            error: None,
        }
    }

    /// kind="memory"（记忆指针族——`lt:e:`/`lt:promote:`/`lt:generalize:`，
    /// 三前缀）命中构造：入参为原件行 DTO（direct 面
    /// `get_memory_quiet` / REST 面 `GET /api/memories/{id}` 的应答行——两形态
    /// 同一投影），excerpt 按 [`memory_excerpt`] 截断。archived 亦经此
    /// 构造如实透出。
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
            scope: Some(row.scope.clone()),
            error: None,
        }
    }

    /// kind="memory"（记忆指针族——`lt:e:`/`lt:promote:`/`lt:generalize:`，
    /// 三前缀）无行构造：missing + note（[`NOTE_MEMORY_MISSING`]）。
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
            scope: None,
            error: None,
        }
    }

    /// kind="error"回溯基础设施失败构造：`msg` 为底层失败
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
            scope: None,
            error: Some(msg.to_string()),
        }
    }
}

/// `source_view` 的聚合响应（两 backend 同 schema——REST 走 T2 端点 +
/// `/api/memories/{id}` 聚合、direct 进程内 `resolve_pointer`/`get_memory_quiet`
/// 聚合）：`{memory: {id, title?, type, scope}, sources: [...]}`——sources
/// 元素形态见 [`SourceEntry`]（kind=transcript / memory / error 混排，
/// 持有记忆 sources 序保持，非指针 source 不进聚合；error = 单指针回溯
/// 基础设施失败隔离——不炸聚合）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct SourceViewResponse {
    pub memory: MemoryBrief,
    pub sources: Vec<SourceEntry>,
}
