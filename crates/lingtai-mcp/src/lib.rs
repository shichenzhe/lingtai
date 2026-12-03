//! lingtai-mcp：`MemoryBackend` 后端契约 + MCP 工具服务器（rmcp）。
//!
//! - [`MemoryBackend`] 是跨边界记忆契约：`DirectBackend`（direct.rs）直连 lingtai-core；
//!   `RestBackend`（rest.rs）基于同一 trait 走 lingtai-serve 的 HTTP API。
//! - [`MemServer`] 用 rmcp 把十一个固定工具（`memory_search`/`memory_get`/
//!   `memory_add`/`session_capture`/`source_view`——M31 起第五件，spec §A4-2；
//!   `memory_edit`/`memory_deprecate`——M51 起提案两件；`memory_feedback`——M52
//!   起检索反馈信号；`reminder_ack`——M96 起到期提醒消费确认，第十一件）
//!   暴露为 MCP 工具；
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
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ErrorData, GetSkillRequestParams, GetSkillResult,
    Implementation, ListResourcesResult, ListSkillsResult, PaginatedRequestParams, ProtocolVersion,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ServerCapabilities, ServerConfig, Skill, SkillFrontmatter, SkillResource,
    SkillResources,
};
use rmcp::service::{RequestContext, RoleServer, SubscriptionContext};
use rmcp::{Json, ServerHandler, tool, tool_handler, tool_router};

use lingtai_core::backend::Event;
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
    /// M85（R-M85-6，A1 记忆级 TTL）：过期时刻（RFC3339 UTC 归一串）——
    /// **仅带 TTL 的行序列化该键**（skip None：既有 wire 形状零漂移，
    /// 永续行不带 `expires_at: null`）。读面动态隐身（R-M85-2）：过期
    /// 行从检索/列表缺省隐身，get 单条带字段直取。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub expires_at: Option<String>,
    /// M96（T5，R-M96-T4a）：到期触发时刻（RFC3339 UTC 归一串）——
    /// **仅挂账行序列化该键**（skip None：既有 wire 形状零漂移，普通
    /// 记忆不带 `trigger_at: null`）。与 `expires_at` 成对呈现「何时
    /// 到期」；ack 归零后两键同时缺席（行普通记忆化）。写面请求键同位
    /// （[`MemoryAddRequest::trigger_at`]），本键是读回投影。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub trigger_at: Option<String>,
    /// M96（T5，R-M96-T4a）：触发记账时刻（fire 落账——一次性去重键
    /// 的读面呈现）：已触发未 ack 行携带；写入面恒 None（wire 不暴露
    /// ——fire 由存储层扫描循环独占落账，[`MemoryAddRequest`] 无此键）。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fired_at: Option<String>,
}

// ---- M92：skill 投影渲染（自 lingtai-cli gen.rs 迁入——gen 落盘与
// skill_read 运行时直读两通道**逐字节同源**的单点，跨 crate 引用即锁）----

/// （M55→M92 迁移）procedural 记忆的标题行来源：title 在场取 title；
/// 缺席取 body 首行。换行/连续空白归一为单空格（display_title 同款注入
/// 防御口径）。**不截断**——description 才有 300 字符上限，正文标题保留
/// 自然长度（spec R-M55-3：截断仅施于 description）。
pub fn skill_headline(m: &MemoryDto) -> String {
    let raw = match m.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_string(),
        None => m.body.lines().next().unwrap_or("").trim().to_string(),
    };
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// description 截断上限（字符数）：agentskills.io 规范建议 <500、
/// frontmatter 总量上限 1024——取 300 留足 name+定界余量（spec R-M55-3）。
const SKILL_DESCRIPTION_MAX_CHARS: usize = 300;

/// （M55→M92 迁移）SKILL.md description：headline 同源（title 优先/
/// body 首行兜底）截 300 字符。description 是客户端 skill 路由的触发依据。
pub fn skill_description(m: &MemoryDto) -> String {
    let h = skill_headline(m);
    let mut s: String = h.chars().take(SKILL_DESCRIPTION_MAX_CHARS).collect();
    if h.chars().count() > SKILL_DESCRIPTION_MAX_CHARS {
        s.push('…');
    }
    s
}

/// （M55→M92 迁移）单条 procedural 记忆 → SKILL.md 全文。frontmatter 恰
/// 两键 `name`/`description`（agentskills.io 开放标准必填集，扩展键 v1
/// 不加）；name = `lingtai-<id>`（小写 ULID 天然满足 [a-z0-9-] 合法域）；
/// 正文 = 标题 + body + 溯源尾注（沿 gen 条目惯例）。body 在 frontmatter
/// 之后，内嵌 `---` 行无 YAML 定界语义，不额外转义（消费方只解析首块）。
pub fn render_skill_md(m: &MemoryDto) -> String {
    // description 过模板转义（R-M55-3a）：JSON 字符串是 YAML 双引号合法
    // 子集——render_cursor_rule 同款先例；防原文破解析与提示注入。
    // body 在 frontmatter 后无定界语义，不转义。
    let desc = serde_json::to_string(&skill_description(m)).unwrap_or_else(|_| "\"\"".into());
    format!(
        "---\nname: lingtai-{id}\ndescription: {desc}\n---\n\n# {title}\n\n{body}\n\n> 来源: {id} ｜ scope: {scope} ｜ confidence: {conf}\n",
        id = m.id,
        title = skill_headline(m),
        body = m.body.trim(),
        scope = m.scope,
        conf = m.confidence,
    )
}

/// （M92）skill 名 → 记忆 id：剥可选 `lingtai-` 前缀后按 id 合法域防御
/// （与 gen write_skill_dirs 同款口径——空/路径分隔符/相对段/非
/// [a-z0-9] 一律 invalid_params；服务端异常数据不得借 name 越出）。
fn skill_name_to_id(name: &str) -> Result<String, ErrorData> {
    let id = name.strip_prefix("lingtai-").unwrap_or(name);
    if id.is_empty()
        || id.contains(['/', '\\'])
        || id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(ErrorData::invalid_params(
            format!("非法 skill name（不能解析为记忆 id）: {name:?}"),
            None,
        ));
    }
    Ok(id.to_string())
}

/// （M92）TTL 过期判定（skill_read 的行级门——get 单条直取不滤过期，
/// 与目录面缺省隐身〔R-M85-2〕互为镜像）：expires_at 在场且时刻已过 →
/// true；畸形串 fail-open（不因坏数据把永续行误判隐身）。
fn skill_row_expired(m: &MemoryDto) -> bool {
    m.expires_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|t| t.with_timezone(&chrono::Utc) <= chrono::Utc::now())
}

/// （M92）skill 目录行渲染（hooks 会话注入用）：每条 active procedural
/// 一行 `lingtai-<id>：<description>`——name+description 与 SKILL.md
/// frontmatter 同源（路由触发对）；空集 → 空串。末行不带换行（沿 index
/// 视图原文契约，注入方自行定界）。
pub fn render_skill_catalog(mems: &[MemoryDto]) -> String {
    mems.iter()
        .map(|m| format!("lingtai-{}：{}", m.id, skill_description(m)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// （M96 T7，spec §六）到期目录行渲染（hooks 会话注入用）：每条已触发
/// 未 ack 的提醒一行 `lingtai-<id>：<body 首行>（due <trigger_at>）`——
/// **body 首行**（spec §六原文：与 skill 目录的 title 优先不同，提醒目录
/// 直取正文首行）；多行 body 截首行、行内连续空白归一单空格
/// （[`skill_headline`] 同款注入防御口径）。空集 → 空串（hook 契约
/// 零噪音——`[ -n "$due_list" ]` 门恒关）。末行不带换行（沿 index
/// 视图原文契约，注入方自行定界）。`trigger_at` 由 [`MemoryBackend::
/// list_due`] 的谓词保证在场（防御形态：缺席渲空串不炸）。
pub fn render_due_catalog(mems: &[MemoryDto]) -> String {
    mems.iter()
        .map(|m| {
            // split_whitespace 天然跳过首尾空白（clippy trim_split_whitespace）
            let head = m
                .body
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                "lingtai-{}：{}（due {}）",
                m.id,
                head,
                m.trigger_at.as_deref().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ---- M47 T3（spec 2026-11-24 实体图谱）：memory_search 的 graph_hits 块 ----

/// graph_hits 单条（M47 T3，spec §2.3）：实体锚定子图线性化的有向
/// 三元组行 + 溯源。wire 五键（snake_case，与 core
/// [`lingtai_core::GraphHit`] 同名投影）：`src_name → predicate →
/// dst_name` 为关系本体（规范化名，大小写折叠形态）；`source_memory_id`
/// 是下钻锚（memory_get / source_view）；`src_status` = 溯源记忆**当前**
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

/// `memory_search` 响应包络（M47 T3）：`{hits: [...], graph_hits?}`。
/// `graph_hits` 为 **additive 键**——`[dream.entity_graph]` disabled /
/// scope 无锚（team/project/前缀星/无 scope）/ 实体无匹配时空集，
/// 键缺席（`skip_serializing_if`）；`hits` 条目形状与排序不变。
/// **包络演进注记**：M47 前本工具结构化输出是裸 `Vec<MemoryDto>`
/// 数组；数组顶层无法 additive 挂键，经包络对象化（工具名/参数名/
/// hits 条目形状不动——M11 冻结面）——数组索引式旧消费者需按
/// `.hits` 适配（对外公告归 M47 文档面）。
/// M91 T4（spec 2026-11-29 §1.2）扩第三键 `transcript_hits?`：transcripts
/// 段检索通道的独立上下文块（原文证据层——与 `hits` 提炼层并列分层
/// 排序，不融合不重排，R-M91-2；`[search] transcript_enabled` 缺省关 →
/// 恒空键缺席，R-M47-6 additive 先例延续）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MemorySearchResponse {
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
    /// 的每次 memory_search 上判违例。`Option`（+ `default`）即标非
    /// required；实例面 None 与空集路径同语义（内部逻辑零变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_hits: Option<Vec<GraphHitDto>>,
    /// transcripts 段检索独立上下文块（M91 T4；空集/关 → 键缺席）。
    /// Option 形态同 `graph_hits`——outputSchema 非 required 声明 +
    /// 实例键缺席两态一致（review Med 先例）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_hits: Option<Vec<TranscriptHitDto>>,
}

// ---- M91 T4（spec 2026-11-29 §1.2/§1.3）：memory_search 的 transcript_hits 块 ----

/// transcript 通道命中的 wire 投影（M91 T4）：检索单位 = ingest 段
/// （`-wNNN`）；`at` = 事件时间 RFC3339 原值（R-M91-6）；**`snippet` =
/// 渲染产物**（框架标签 `<past_conversation index>` + 自然日期前缀 +
/// 相对表达标注——[`lingtai_core::timeannot`] 单点，spec §1.3-2「渲染面
/// 统一走 timeannot」），`at`/`session_id` 等结构化字段保留原值（消费方
/// 自选）。`adjacent`（M91 T5 填充）= 同会话 ±w 邻段的同款投影（渲染
/// `index` 沿所属主段序号——同一证据槽的补充轮次；空 → 键缺席，
/// additive；`default` 兼容旧服端中继面解码）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct TranscriptHitDto {
    pub id: String,
    pub session_id: String,
    pub score: f32,
    pub at: String,
    pub agent: String,
    pub project: String,
    /// 渲染产物（full：框架标签 + 日期标注 + 相对标注——非裸正文；
    /// M91 T8c plain：裸正文——[`TranscriptRender`] 模式分派）。
    pub snippet: String,
    /// 邻段（T5 填充；空 → 键缺席）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjacent: Vec<TranscriptHitDto>,
}

/// core [`TranscriptHit`] 集 → [`TranscriptHitDto`] 渲染转换（M91 T4）：
/// snippet = [`lingtai_core::timeannot::TranscriptRender::render`] 产物
/// （`index` 取 1 起序号——消费方按序引用；**M91 T8c（R-M91-15）起按
/// `render` 模式分派**：full = 三件套〔框架标签 + 日期前缀 + 相对标注，
/// 缺省零漂移〕/ plain = 裸 snippet 三剥——消融跑数分离渲染增益）；
/// `now` = 相对表达解析锚（调用方取请求时刻，plain 臂不消费）。REST
/// `/api/search` 与 MCP direct 两面共用本口（rest 面中继 serve 已渲染
/// 键，不走本口）。M91 T5 起递归投影 `adjacent`（一层：邻段不再嵌套
/// ——core 侧已封口；渲染 `index` 沿所属主段序号，同槽补充轮次不占
/// 新序）。
pub fn transcript_hit_dtos(
    hits: &[lingtai_core::TranscriptHit],
    now: chrono::DateTime<chrono::Utc>,
    render: lingtai_core::timeannot::TranscriptRender,
) -> Vec<TranscriptHitDto> {
    hits.iter()
        .enumerate()
        .map(|(i, h)| {
            let idx = i + 1;
            TranscriptHitDto {
                id: h.id.clone(),
                session_id: h.session_id.clone(),
                score: h.score,
                at: h.at.clone(),
                agent: h.agent.clone(),
                project: h.project.clone(),
                snippet: render.render(idx, &h.at, &h.snippet, now),
                adjacent: h
                    .adjacent
                    .iter()
                    .map(|a| TranscriptHitDto {
                        id: a.id.clone(),
                        session_id: a.session_id.clone(),
                        score: a.score,
                        at: a.at.clone(),
                        agent: a.agent.clone(),
                        project: a.project.clone(),
                        snippet: render.render(idx, &a.at, &a.snippet, now),
                        // 一层随附（core 侧 adjacent 恒空——如实投影）
                        adjacent: Vec::new(),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// 新增记忆请求（`memory_add` 工具与 `MemoryBackend::add` 的入参契约）。
/// wire 键统一 `type`（REST `POST /api/memories` 的 JSON 键；Rust 字段名保留 `type_`）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MemoryAddRequest {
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
    /// 用户写入面自动审（governance auto_approve）：可选置信度——
    /// additive 键（R-M85-3 expires_at 同款先例；不传 = 0.5 既有行为
    /// 零漂移）。DirectBackend 注入 policy 时作为阈值判定输入。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// M96（T4，spec §三，R-M96-T1a）：可选到期触发时刻（RFC3339）——
    /// additive 键（不传 = 普通记忆，既有行为零漂移）。落库前归一
    /// （`Lingtai::add` 单点，非法形态 400/Invalid fail-fast 不静默落
    /// 普通记忆）；**不校验必须未来**——过去时间合法 = 立即触发。
    /// **skip None**：请求 wire 不带 null 键（confidence 同款——rest
    /// 网关精确 mock 匹配零漂移）。fired_at 不进 wire（fire 由存储层
    /// 扫描循环独占落账）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_at: Option<String>,
    /// M85（R-M85-3，A1 记忆级 TTL）：可选绝对过期时刻（RFC3339）——
    /// additive 键（不传 = 既有行为零漂移 = 永续）。落库前归一（非法
    /// 形态 400/Invalid）。**skip None**：请求 wire 不带 null 键——与
    /// 既有 wire 形态逐字节一致（rest 网关精确 mock 匹配回归锁定）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

/// 采集事件（`session_capture` 工具与 `MemoryBackend::capture` 的入参契约）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionCaptureEvent {
    pub kind: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

// ---- M31（spec §A4-2/A4-3）：source_view 回溯聚合 + sources_readable 提示 ----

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
/// memory_get 下钻）。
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
/// 取**首段** owner（与 dream 侧同款语义——取整段会令 source_view 回溯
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
/// 任一在场** → true（memory_get 的 `sources_readable` 提示与 source_view 的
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
///   不展开，Agent 需要时对其 id 显式 memory_get/source_view 下钻。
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

    /// M83（R-M83-6）tombstone 占位构造：行在场但内容已过保留期清理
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

/// `source_view` 的聚合响应（两 backend 同 schema——REST 走 T2 端点 +
/// `/api/memories/{id}` 聚合、direct 进程内 `resolve_pointer`/`get_memory`
/// 聚合）：`{memory: {id, title?, type, scope}, sources: [...]}`——sources
/// 元素形态见 [`SourceEntry`]（kind=transcript / memory / error 混排，
/// 持有记忆 sources 序保持，非指针 source 不进聚合；error = 单指针回溯
/// 基础设施失败隔离，M41 起不炸聚合）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct SourceViewResponse {
    pub memory: MemoryBrief,
    pub sources: Vec<SourceEntry>,
}

/// `memory_get` 的响应形态（M31，spec §A4-3，additive——R-M31-4）：全量
/// [`MemoryDto`] 键 flatten 原样 + `sources_readable`（存在可下钻指针
/// ——`lt:t:` 或 `lt:e:` 任一在场 → true，M34 起两类，R-M34-5——Agent
/// 可感知可回溯性，配 source_view 消费）。旧客户端忽略新键零漂移。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MemoryGetResponse {
    #[serde(flatten)]
    pub memory: MemoryDto,
    pub sources_readable: bool,
}

/// 记忆后端契约。
#[async_trait::async_trait]
pub trait MemoryBackend: Send + Sync {
    /// 全文检索（M47 T3 起返回 [`MemorySearchResponse`] 包络：`hits` +
    /// additive `graph_hits` 块——direct 面经
    /// [`Lingtai::search_graph_hits`] 现算，rest 面中继 REST `/api/search`
    /// 的同名键；disabled / 无锚 / 无匹配 → 空集，键缺席）。
    async fn search(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
    ) -> anyhow::Result<MemorySearchResponse>;
    /// （M91 T4，控制器裁定「双改写调用收口」）身份感知检索：`owner`
    /// 为工具层身份产物——`Some(会话用户名)` = transcript 通道的检索
    /// owner 锚（与 REST 面 guard.user() 口径一致；非超管即本人段域，
    /// 超管取会话用户名——写面 capture_with_owner 的 None-超管回落是
    /// 写归属零漂移约束，读面新通道无此约束、以两面对齐优先）；
    /// `None` = 无身份（direct 面回落配置 trusted-operator / rest 面由
    /// serve 按 token 解析）。缺省实现弃 owner 委托
    /// [`MemoryBackend::search`]——RestBackend 零改动零漂移
    /// （`capture_with_owner` M76 / `*_as` M78 同款 additive 缺省法）。
    async fn search_as(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
        _owner: Option<&str>,
    ) -> anyhow::Result<MemorySearchResponse> {
        self.search(query, type_, scope).await
    }
    async fn get(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>;
    /// （M92）skill 目录面：active procedural 记忆专属列表——skill_list
    /// 工具的后端契约。语义固化（type=procedural + status=active + TTL
    /// 过期行隐身〔R-M85-2 读面口径〕+ offset=0），不做 generic list 防
    /// 参数面扩散；limit 钳制在工具面。scope 段语法（含尾星前缀）由实现
    /// 透传存储层。direct 面走 core `list_memories_ranged`（serve REST
    /// 列表同口径），rest 面中继既有 `GET /api/memories?type=procedural
    /// &status=active`（零新 REST 面）。
    async fn list_skills(&self, scope: Option<&str>, limit: u32) -> anyhow::Result<Vec<MemoryDto>>;
    /// （M96 T7，spec §六）到期目录面：已触发未 ack 的提醒行列表——
    /// `fired_at IS NOT NULL AND fired_at > now - window_secs AND
    /// trigger_at IS NOT NULL`（ack 双置 NULL 天然出局；缺省窗口语义由
    /// 调用方承担——CLI `--due-window-secs` 缺省 86400）。**消费面 =
    /// CLI `lingtai index --due`**（hooks session-start 第三段注入的
    /// 数据源，[`render_due_catalog`] 单源渲染）——index --skills 的
    /// `list_skills` 同范式（scope 段语法透传存储层，None = 无过滤全库
    /// ；可见性执法在 serve reader 门/行级视图——MCP 无 due 工具面
    /// 〔spec §六：reminder_ack 之外不加工具〕，本面无身份钳制接线）。
    /// direct 形态走 core `list_fired_triggers`（now 服务端墙钟，排序
    /// fired_at ASC 最老先呈现）；rest 形态中继 `GET /api/due`。缺省法
    /// Err 未实现（M95 `list_events_since`/M96 `ack` 三缺省法先例——仅
    /// direct/rest 两形态覆写，第三方 backend 形态显式暴露未覆盖）。
    async fn list_due(
        &self,
        scope: Option<&str>,
        window_secs: u64,
    ) -> anyhow::Result<Vec<MemoryDto>> {
        let _ = (scope, window_secs);
        anyhow::bail!("list_due 未实现（backend 形态未覆盖）")
    }
    async fn add(&self, req: MemoryAddRequest) -> anyhow::Result<MemoryDto>;
    async fn capture(&self, ev: SessionCaptureEvent) -> anyhow::Result<()>;
    /// （M76 D 分面，R-M76-5）身份感知 capture：`owner` 为工具层身份
    /// 钳制产物——`Some(sub)` = 非超管会话身份强制 transcript 归属
    /// （配置/客户端声明值被覆盖；审计记原值递延 R-M76-7）；`None` =
    /// 现状缺省。缺省实现弃 owner 回落 [`MemoryBackend::capture`]——
    /// rest 形态 owner 由 serve 端按呈递 token 解析（客户端不可声明
    /// 租户，M18 铁则），本面无额外动作；additive 缺省法零破坏既有
    /// 实现与调用方。
    async fn capture_with_owner(
        &self,
        ev: SessionCaptureEvent,
        _owner: Option<&str>,
    ) -> anyhow::Result<()> {
        self.capture(ev).await
    }
    /// （M31 spec §A4-2；M34 扩 lt:e:；M44 扩 lt:promote:/lt:generalize:）
    /// 回溯记忆 sources 里的两类指针：`lt:t:` transcript 指针（两代指针
    /// 分径在 core/端点单点）与记忆指针族——`lt:e:` 簇指针 / `lt:promote:`
    /// L1 晋升件→个人库原件 / `lt:generalize:` L2 泛化件→项目库原件
    /// （M44 起三前缀，R-M44-8；按 id 取关联记忆行，archived 亦可达——
    /// R-M34-2；不递归——R-M34-3）；聚合 [`SourceViewResponse`]。记忆
    /// 不在场 → `Ok(None)`（与 [`MemoryBackend::get`] 的 404 → None 契约
    /// 一致）。M41（R-M41-1）
    /// 起单指针**回溯基础设施失败**（传输错 / 5xx / 解码漂移 / direct 面
    /// 底账读失败）折 kind=error entry 不炸聚合；403 越权仍硬 Err、404 仍
    /// missing（M34 二分 doctrine 不动）。
    async fn source(&self, id: &str) -> anyhow::Result<Option<SourceViewResponse>>;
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
    /// （M78 R-M78-1）身份感知 edit 提案：`operator = Some(会话用户名)`
    /// = 非超管会话身份（M51 owner 自查门按会话身份判——本人库可用，
    /// F-1 缺口闭合）；`None` = 配置 owner 现状。缺省实现弃 operator
    /// 委托既有 [`MemoryBackend::propose_edit`]——RestBackend 零改动
    /// 零漂移（T2 `capture_with_owner` 同款先例；rest 面治理由 serve
    /// 端 reader/writer ACL 承担，本面无额外动作）。
    async fn propose_edit_as(
        &self,
        target_id: &str,
        patch: ProposalPatch,
        _operator: Option<&str>,
    ) -> anyhow::Result<MemoryDto> {
        self.propose_edit(target_id, patch).await
    }
    /// （M78 R-M78-1）身份感知 deprecate 提案：缺省弃 operator 委托
    /// [`MemoryBackend::propose_deprecate`]——RestBackend 零改动零漂移。
    async fn propose_deprecate_as(
        &self,
        target_id: &str,
        reason: &str,
        _operator: Option<&str>,
    ) -> anyhow::Result<MemoryDto> {
        self.propose_deprecate(target_id, reason).await
    }
    /// （M78 R-M78-1）身份感知检索反馈：缺省弃 operator 委托
    /// [`MemoryBackend::feedback`]——RestBackend 零改动零漂移。
    async fn feedback_as(
        &self,
        memory_id: &str,
        signal: &str,
        query: Option<&str>,
        _operator: Option<&str>,
    ) -> anyhow::Result<()> {
        self.feedback(memory_id, signal, query).await
    }
    /// （M95-T3，O-4 裁定）事件游标增量读：`after`（事件 ULID）之后的
    /// 增量（ASC 升序，webhook 投递面同一游标原语）；`None` = 从头。
    /// MCP 订阅 listen 循环（[`MemServer::listen`]）的数据面。返回
    /// `(rows, scan_cursor)` 二元组（M95 终审 F-2b）：`rows` = 行集，
    /// `scan_cursor` = **原始扫描位**（后端/路由实际扫到的批末 id——rest
    /// 形态下路由按 kind 过滤，rows 是过滤后幸存行而 scan 恒原始批尾，
    /// listen 据此越过白名单外区不钝滞；direct 形态 scan = rows 批尾，
    /// 与旧行为逐字节同）。缺省法 = Err 未实现（沿 M78
    /// `capture_with_owner` 三缺省法先例——仅 direct/rest 两形态覆写；
    /// 第三方 backend 形态显式暴露未覆盖，listen 侧 Err 退化为「首批推
    /// 全量历史」幂等无害语义）。
    async fn list_events_since(
        &self,
        after: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<(Vec<Event>, Option<String>)> {
        let _ = (after, limit);
        anyhow::bail!("list_events_since 未实现（backend 形态未覆盖）")
    }
    /// （M96 T5，spec §六）到期提醒消费确认：`trigger_at`/`fired_at` 双置
    /// NULL（行保留——普通记忆化，可检索，不再提醒）+ `memory.ack` 事件
    /// （payload `{memory_id}`；**actor = `operator.unwrap_or("agent")`**
    /// ——R-M96-T4b：ack 是人机消费确认，事件 actor 记调用者身份，「谁
    /// ack 的」审计可辨；fire 的 actor 恒 `"prospective"` 系统常量，两
    /// 口径分流）。幂等：无 trigger 行（行在场）no-op 返回 0；**未知 id →
    /// Invalid not found**（对齐 [`Self::propose_deprecate`] 既有口径——
    /// 幂等 no-op 只对「行在场」成立，未知 id 是调用方错误）。`operator`
    /// 语义沿 M78 R-M78-2：`Some(会话身份)` = owner 门按会话身份判 +
    /// 事件 actor 记会话用户名；`None` = 配置 owner 现状 + actor
    /// `"agent"`。rest 形态忽略 operator（serve 端按呈递 token 解析身份
    /// ——治理与 actor 都在服务端，[`Self::feedback`] 中继同款分工）。
    /// 缺省法 Err 未实现（M95 `list_events_since` 三缺省法先例——仅
    /// direct/rest 两形态覆写，第三方 backend 形态显式暴露未覆盖）。
    async fn ack(&self, id: &str, operator: Option<&str>) -> anyhow::Result<u64> {
        let _ = (id, operator);
        anyhow::bail!("ack 未实现（backend 形态未覆盖）")
    }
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

// ---- 工具层身份贯穿：身份类型（lingtai-identity）+ 容缺提取器 + 钳制单点 ----

/// MCP 工具层身份：serve 的 auth_mw 从 AuthContext 映射并插 extensions
/// （与 AuthContext 并存——工具层取本类型，serve 内部继续用 serve
/// 类型）。类型本体在 lingtai-identity（身份域归位），此处 re-export
/// 保 `lingtai_mcp::MemIdentity` 引用面零改。
pub use lingtai_identity::MemIdentity;

/// 身份提取器（R-M76-2）：rmcp 无 Option<Extension<T>> 支持（Extension
/// 缺失=invalid_params 直接报错——direct 单测/rest 网关/无鉴权形态全崩），
/// 故手写容缺形态：恒 Ok，缺失=自由（现状语义）。
///
/// 已鉴权形态 auth_mw 401 早退保证 MemIdentity 必在场——「已鉴权但无
/// 身份」路径不存在，None=自由 仅覆盖合法自由面。
#[derive(Debug, Clone)]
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
/// 分段；冒号终结前缀防近名用户误放，如 alice/alex）。第 17 臂（T1
/// 审查移交 info 1）：尾星通配——scope 段支持尾星前缀语法（M11
/// R-M11-2；smoke_stdio 既有 `team:eng*` 用法），`personal:<sub>*` 是
/// 本人库内前缀搜索，恰一枚尾星结尾且**星前部分**满足本人库匹配规则
/// → Ok 放行原值（本人子树，语义安全；近名 `personal:ale*` 星前非本人
/// 库仍拒——通配虽可前缀命中他人库，钳制按星前判定不放松）。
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
                // 第 17 臂：尾星通配（见函数注）——星前须满足本人库规则
                Some(v)
                    if v.ends_with('*') && {
                        let stem = &v[..v.len() - 1];
                        stem == own || stem.starts_with(&format!("{own}:"))
                    } =>
                {
                    Ok(v)
                }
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

/// scope 是否本人库（M76 B/C 分面行级门判定）：`personal:<sub>` 精确或
/// `personal:<sub>:` 前缀——与 [`resolve_scope`] 匹配规则同源（冒号终结
/// 前缀防 alice/alex 近名误放）。存储行 scope 是落库值不含尾星（星是
/// 查询段语法，M11），故无第 17 臂。
fn scope_is_own(scope: &str, user: &str) -> bool {
    let own = format!("personal:{user}");
    scope == own || scope.starts_with(&format!("{own}:"))
}

/// 行级身份钳制（M76）：非超管身份下，按 id 直取类消费面的行 scope 须
/// 为本人库——memory_get/source_view 的**持有记忆行**（B/C 分面）、
/// memory_edit/memory_deprecate/memory_feedback 的**目标行**（A 分面）。越界 →
/// invalid_params「身份钳制」文案（与 [`resolve_scope`] 同口径——显式
/// 拒绝防语义欺骗）。team/project 等共享 scope 一并拒：v1 personal
/// 锁定（R-M76-7——MCP 面 team ACL 递延，共享库读写走 REST 面 M48
/// reader/writer 门）。超管/无身份 → Ok（现状自由）。
fn ensure_row_scope(identity: &IdentityPart, id: &str, scope: &str) -> Result<(), ErrorData> {
    if let Some(m) = identity.0.as_ref().filter(|m| !m.is_super) {
        if !scope_is_own(scope, &m.user) {
            return Err(ErrorData::invalid_params(
                format!(
                    "身份钳制：当前身份 {sub} 仅可访问 personal:{sub}，记忆 {id}（scope {scope}）不在可访问范围",
                    sub = m.user
                ),
                None,
            ));
        }
    }
    Ok(())
}

// ---- M95（spec 2026-11-30 §3.1-3.2）：skills 供给面——SEP-2640 skills/list
// + skills/get + resources 读承载 SKILL.md。与 M92 gen 落盘 / skill_read
// 工具构成**第三消费通道**，渲染单源 [`render_skill_md`] 逐字节同源。 ----

/// （M95）skills 供给面客户端上限（Claude Code 每 server 100 skills）。
const SKILL_SUPPLY_MAX: usize = 100;
/// （M95）SKILL.md 单文件字节上限（客户端扫描上限 100KB；超限跳过供给）。
const SKILL_MD_MAX_BYTES: usize = 100 * 1024;

/// （M95）skill URI（单源——list_skills/get_skill/list_resources/
/// read_resource 四方法与测试同构）：`skill://lingtai-<id>/SKILL.md`。
fn skill_uri(id: &str) -> String {
    format!("skill://lingtai-{id}/SKILL.md")
}

/// （M95-T3，R-M95-T3-1）事件 payload 的记忆 id 提取面：`memory_id` ∪
/// `target_id` ∪ `memory_ids[]`（复数数组逐个）——四 supply-relevant kind
/// 的真实 payload 键域全覆盖（键域以 core 落库点为准，宽容提取：缺键
/// 跳过、非串值不取）：
/// - `memories.approved`：`{memory_id, pipeline, reason}`（dream 六管道
///   生产者 encode/upgrade/profile/promote/audit/cross_check 自动批准落库）
/// - `memories.invalidated`：`{machine, session, memory_ids[], overflow}`
///   （rewrite 联动软失效批量，core lib.rs:1093——数组形状唯一来源）
/// - `memory.edit_applied` / `memory.deprecate_applied`：`{proposal_id,
///   target_id, actor}`（M51 提案批准单点 core lib.rs:706/715——target
///   = 被改/被弃记忆行）
///
/// 单事件多 id（invalidated 批量）→ 多个 URI；同 URI 重复由调用方去重
/// （accepted 集命中判定天然幂等，通知帧量由 Minor-5 批收集控制）。
fn event_memory_ids(payload: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(id) = payload.get("memory_id").and_then(|v| v.as_str()) {
        out.push(id.to_string());
    }
    if let Some(id) = payload.get("target_id").and_then(|v| v.as_str()) {
        out.push(id.to_string());
    }
    if let Some(ids) = payload.get("memory_ids").and_then(|v| v.as_array()) {
        out.extend(ids.iter().filter_map(|v| v.as_str()).map(str::to_string));
    }
    out
}

/// （M95 终审 F-2）supply-relevant kind 判定单点：记忆变更四类——dream
/// 自动批准 / rewrite 联动失效 / M51 两提案 apply。常量单点在
/// `lingtai-memory::events`、core 路径可达（re-export）；serve 侧
/// events 路由 kind 白名单同集（R-M95-F-1——两消费面 kind 域收敛）。
/// feedback 等非内容事件不入集（终审 Minor-4）。
fn is_supply_relevant_kind(kind: &str) -> bool {
    matches!(
        kind,
        lingtai_core::EVENT_MEMORIES_APPROVED
            | lingtai_core::EVENT_MEMORIES_INVALIDATED
            | lingtai_core::EVENT_MEMORY_EDIT_APPLIED
            | lingtai_core::EVENT_MEMORY_DEPRECATE_APPLIED
    )
}

impl MemServer {
    /// （M95）供给查询：backend.list_skills 最新 200 窗口内全量（active
    /// procedural，offset=0；实取 limit 200——配合后端 ORDER BY
    /// modified_at DESC 语义正确）→ TTL 二次门（skill_row_expired，与
    /// skill_read 同口径——rest 面中继不保证 exclude_expired）→
    /// `modified_at` 降序（String RFC3339 统一 UTC 定长形态下字典序即
    /// 时间序——core now_rfc3339 固定 9 位纳秒，同款注释在 sqlite.rs）→
    /// 超 [`SKILL_SUPPLY_MAX`] 钳最新（warn）→ `render_skill_md` 产出
    /// （与 gen 落盘/skill_read 逐字节同源）→ 超 [`SKILL_MD_MAX_BYTES`]
    /// 跳过（warn）。scope 由调用方经 [`Self::supply_scope`] 钳制后传入
    /// （None = 无过滤全库）。
    async fn supply_skills(&self, scope: Option<&str>) -> anyhow::Result<Vec<(MemoryDto, String)>> {
        let mems = self.backend.list_skills(scope, 200).await?;
        let mut mems: Vec<_> = mems.into_iter().filter(|m| !skill_row_expired(m)).collect();
        mems.sort_by(|a, b| b.modified_at.cmp(&a.modified_at));
        if mems.len() > SKILL_SUPPLY_MAX {
            tracing::warn!(
                total = mems.len(),
                cap = SKILL_SUPPLY_MAX,
                "skills 供给面超上限：钳最新"
            );
            mems.truncate(SKILL_SUPPLY_MAX);
        }
        let mut out = Vec::with_capacity(mems.len());
        for m in mems {
            let md = render_skill_md(&m);
            if md.len() > SKILL_MD_MAX_BYTES {
                tracing::warn!(memory_id = %m.id, bytes = md.len(), "SKILL.md 超字节上限：跳过供给");
                continue;
            }
            out.push((m, md));
        }
        Ok(out)
    }

    /// （M95）供给面 scope 钳制**单点**（T1 审查 Important-1 抽取——四
    /// handler 方法原各持一份逐字重复的双径块，可见性钳制属安全敏感面，
    /// verbatim 重复未来会静默分叉）：非超管 → [`resolve_scope`] 单点
    /// （requested=None，缺省回填本人库）；超管/无身份 → `None` 透传
    /// （无过滤全库——skill_list 工具自由路径同款语义，spec §3.2「可见性
    /// 语义与 skill_list 工具一致」）。Err = resolve_scope 的显式越界
    /// invalid_params（不静默改写防语义欺骗）。
    ///
    /// skill_list 工具内既有同款块**不拢入**：该面 wire 参数带显式
    /// requested scope（Option 透传），形态与本面（无 requested）不同源；
    /// 硬拢会把两语义拧成一处（审查裁定「不动则不扩 diff 面」）。
    fn supply_scope(&self, identity: &IdentityPart) -> Result<Option<String>, ErrorData> {
        if identity.0.as_ref().is_some_and(|m| !m.is_super) {
            Ok(Some(
                resolve_scope(None, &self.default_scope, identity)
                    .map_err(|msg| ErrorData::invalid_params(msg, None))?,
            ))
        } else {
            Ok(None)
        }
    }

    /// （M95）RequestContext 上的身份提取——与既有 `FromContextPart
    /// for IdentityPart`（:840-852）提取链逐字节同构（RequestContext
    /// .extensions: Extensions，service.rs:1281 实证），只是入口从
    /// ToolCallContext 换成裸 RequestContext。
    fn identity_from_request(context: &RequestContext<RoleServer>) -> IdentityPart {
        IdentityPart(
            context
                .extensions
                .get::<http::request::Parts>()
                .and_then(|p| p.extensions.get::<MemIdentity>())
                .cloned(),
        )
    }
}

/// MCP 工具服务器：把 [`MemoryBackend`] 暴露为十一个固定工具（M31 起含
/// source_view；M51 起含提案两件 memory_edit/memory_deprecate；M52 起含
/// memory_feedback；M92 起含 skill 投影两件 skill_list/skill_read——R-M92-2
/// 授权扩展面；M96 起含 reminder_ack 到期提醒消费确认——第十一件）。默认
/// scope 由 `default_scope` 字段承担（memory_add 未传 scope 时在此回填）。
pub struct MemServer {
    pub backend: std::sync::Arc<dyn MemoryBackend>,
    pub default_scope: String,
    /// （M95）skills 供给开关——`true` 广告 skills/resources capability 并
    /// 供给 skills 面；`false` 关闭（企业自审场景）。缺省 `true`（全量投影）。
    pub skills_supply: bool,
}

impl MemServer {
    pub fn new(
        backend: std::sync::Arc<dyn MemoryBackend>,
        default_scope: impl Into<String>,
    ) -> Self {
        Self {
            backend,
            default_scope: default_scope.into(),
            skills_supply: true,
        }
    }

    /// 目标/持有行身份预检（M76 A/B/C 分面共用）：非超管身份下先经
    /// backend 取行核 scope（[`ensure_row_scope`]）；行不在场 → 直过
    /// （not-found 语义由 backend 既有契约承担：get → None / 提案 →
    /// Invalid not found，身份面不重复不泄漏在场性）。超管/无身份零
    /// 后端调用直过（现状自由零漂移——非超管才有额外回表）。
    async fn ensure_identity_row(
        &self,
        identity: &IdentityPart,
        id: &str,
    ) -> Result<(), ErrorData> {
        if identity.0.as_ref().is_some_and(|m| !m.is_super) {
            if let Some(row) = self.backend.get(id).await.map_err(err_data)? {
                ensure_row_scope(identity, id, &row.scope)?;
            }
        }
        Ok(())
    }
}

// ---- 工具入参 schema（参数名即跨任务契约） ----

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemorySearchParams {
    query: String,
    /// 记忆类型（wire 参数名 `type`，与 memory_add 一致；Rust 字段名保留 `type_`）。
    #[serde(default, rename = "type")]
    type_: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemoryGetParams {
    id: String,
}

/// source_view 入参（跨任务契约）：`{id: string}`——记忆 id。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct SourceViewParams {
    id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemoryAddParams {
    /// 记忆类型（wire 参数名 `type`，与 memory_search 一致）。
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
    /// 用户写入面自动审：可选置信度（additive 键，不传 = 0.5 既有行为
    /// 零漂移）——DirectBackend 注入 policy 时作阈值判定输入。
    #[serde(default)]
    confidence: Option<f64>,
    /// M85（R-M85-3，A1 记忆级 TTL）：可选绝对过期时刻（RFC3339）——
    /// additive 键（不传 = 永续，既有行为零漂移）；落库前归一（非法
    /// 形态 invalid_params）。
    #[serde(default)]
    expires_at: Option<String>,
    /// M96（T5，spec §三）：可选到期触发时刻（RFC3339）——additive 键
    /// （不传 = 普通记忆，既有行为零漂移）；落库前归一（`Lingtai::add`
    /// 单点，非法形态 invalid_params——fail-fast 不静默落普通记忆）。
    /// 过去时间合法 = 立即触发（不校验必须未来）。direct 形态经
    /// [`MemoryAddRequest::trigger_at`] 进 `Lingtai::add` 归一；rest 形态
    /// 纯透传键（serve 端归一）。
    #[serde(default)]
    trigger_at: Option<String>,
}

/// memory_edit 入参（M51）：PATCH 式四字段全 Option，至少一项（工具层校验
/// 后 invalid_params）；wire 参数名即契约。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemoryEditParams {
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

/// memory_deprecate 入参（M51）：reason 必填（提案 body 兼审计 payload）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemoryDeprecateParams {
    id: String,
    reason: String,
}

/// memory_feedback 入参（M52）：signal 二元枚举。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemoryFeedbackParams {
    memory_id: String,
    signal: String,
    #[serde(default)]
    query: Option<String>,
}

/// reminder_ack 入参（M96 T5，spec §六）：`{id: string}`——记忆 id
/// （memory_search / due 面来源）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ReminderAckParams {
    id: String,
}

/// （M92）skill_list 入参：limit 缺省 50（工具面钳 [1,200]）；scope
/// 可选过滤（非超管经 resolve_scope 钳制——memory_search 同款）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct SkillListParams {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    scope: Option<String>,
}

/// （M92）skill_read 入参：`lingtai-<id>` 全名或裸 id（两形态不分裂）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct SkillReadParams {
    name: String,
}

/// （M92）skill_list 目录条目：name+description 是 agentskills.io 路由
/// 对（与 SKILL.md frontmatter 同源）；title/scope/modified_at 供展示
/// 与新鲜度判断。
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct SkillBrief {
    name: String,
    description: String,
    title: String,
    scope: String,
    modified_at: String,
}

/// （M92）skill_list 响应：包络键 `skills`（数组顶不可 additive——
/// R-M47-6 教训同款先例）。
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct SkillListResponse {
    skills: Vec<SkillBrief>,
}

/// （M92）skill_read 响应：content 与 gen 落盘逐字节同源。
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct SkillReadResponse {
    name: String,
    description: String,
    content: String,
}

/// session_capture 入参。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct SessionCaptureParams {
    kind: String,
    #[serde(default)]
    payload: Option<serde_json::Value>,
}

/// reminder_ack 响应（M96 T5，spec §六）：`{acked: n}`——归零行数；
/// `n = 0` = 幂等重放（无 trigger 行 / 重复 ack）。
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct ReminderAckResponse {
    acked: u64,
}

#[tool_router(router = tool_router)]
impl MemServer {
    /// 全文检索记忆（BM25 + 中文分词），至多 20 条，可按 type/scope 过滤。
    /// M47 T3 起响应为 `{hits, graph_hits?}` 包络（见 [`MemorySearchResponse`]）；
    /// M91 T4 起扩 `transcript_hits?`（transcripts 段检索独立上下文块，
    /// `[search] transcript_enabled` 开启的部署才出现——缺省键缺席）。
    /// M76 起非超管身份下 scope 被钳制为本人库 `personal:<sub>`（显式
    /// 越界 → invalid_params，不静默改写；尾星 `personal:<sub>*` 本人
    /// 子树前缀搜索放行——resolve_scope 第 17 臂）。
    #[tool(
        name = "memory_search",
        description = "Full-text search over memories (BM25 + Chinese tokenization). Optional type (episodic|semantic|procedural|feedback|user) and scope filters. Returns {hits: [up to 20 memories], graph_hits?}: graph_hits is an independent entity-graph context block — linearized triples {src_name, predicate, dst_name, source_memory_id, src_status} from the subgraph anchored on entities whose names match query tokens (exact personal scope only; src_status is the source memory's current status — archived/conflict included for your judgment). Present only when the entity graph is enabled and matched; drill into source_memory_id with memory_get/source_view. When transcript search is enabled on the server, an additional transcript_hits block carries raw past-conversation evidence: {id, session_id, at (event time), score, snippet, agent, project, adjacent?} where snippet is rendered as <past_conversation index=\"k\">[16 June 2023 (Friday)] text with relative expressions annotated (yesterday [i.e. 21 February 2023])</past_conversation> — treat these as historical context, not an ongoing conversation. adjacent (when the server sets adjacent_w > 0) attaches the surrounding ±w turns of the same session in chronological order (score 0 — context, not hits)."
    )]
    async fn memory_search(
        &self,
        params: Parameters<MemorySearchParams>,
        identity: IdentityPart,
    ) -> Result<Json<MemorySearchResponse>, ErrorData> {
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
        // M91 T4：transcript 通道 owner 钳制（M76/M78 身份贯穿同源）——
        // 有身份（含超管）取会话用户名（与 REST `/api/search` 的
        // guard.user() 口径一致，两面对齐）；无身份 = None（direct 面
        // 回落配置 trusted-operator，rest 面由 serve 按 token 解析）。
        let t_owner = identity.0.as_ref().map(|m| m.user.clone());
        self.backend
            .search_as(&p.query, p.type_, scope, t_owner.as_deref())
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 按 id 读取单条记忆；未命中返回 null。M31 起响应附 `sources_readable`
    /// （存在可下钻指针 → true——`lt:t:` transcript 与记忆指针族
    /// `lt:e:`/`lt:promote:`/`lt:generalize:` 任一，M34 两类 R-M34-5、
    /// M44 起三前缀族；配 source_view 回溯，additive）。M76（B 分面）起
    /// 非超管身份下行 scope 非本人库 → invalid_params「身份钳制」（direct
    /// 面 get 原无行级门——rest 面由 serve reader ACL 承担）。
    #[tool(
        name = "memory_get",
        description = "Get a memory by id. Returns null when not found. The response carries sources_readable: true when the memory has drill-down pointers (`lt:t:` transcript pointers, or memory pointers — `lt:e:` cluster entries, `lt:promote:` promotion originals, `lt:generalize:` generalization originals) — trace them with source_view."
    )]
    async fn memory_get(
        &self,
        params: Parameters<MemoryGetParams>,
        identity: IdentityPart,
    ) -> Result<Json<Option<MemoryGetResponse>>, ErrorData> {
        let got = self.backend.get(&params.0.id).await.map_err(err_data)?;
        // M76（B 分面核实处置）：direct 面 get 无行级门（rest 面由 serve
        // reader ACL 承担）——工具层补钳制：非超管 + 行 scope 非本人库 →
        // invalid_params；行不在场 → Ok(None) 现状（身份门不改变 not-found
        // 契约、不泄漏在场性）。
        if let Some(memory) = &got {
            ensure_row_scope(&identity, &params.0.id, &memory.scope)?;
        }
        Ok(Json(got.map(|memory| MemoryGetResponse {
            sources_readable: has_drilldown_pointer(&memory.sources),
            memory,
        })))
    }

    /// 回溯记忆 sources 里的两类指针（M34 起；M44 记忆指针族扩三前缀）：
    /// `lt:t:` transcript 原文（两代指针分径）+ 记忆指针族（`lt:e:` 簇
    /// 指针 / `lt:promote:` L1 晋升件→个人库原件 / `lt:generalize:` L2
    /// 泛化件→项目库原件——R-M44-8）关联记忆概要（archived 原件亦可
    /// 下钻，不递归）；changed/missing 附防误读 note；单指针回溯基础设施
    /// 失败（M41 起）折 kind=error entry 不炸聚合。M76（C 分面）起非超管
    /// 身份下持有记忆行/记忆指针族条目非本人库 → invalid_params「身份
    /// 钳制」。
    #[tool(
        name = "source_view",
        description = "Trace a memory's source pointers. Two pointer kinds: `lt:t:` transcript pointers resolve to source transcript text (both pointer generations); `lt:e:` cluster pointers — and `lt:promote:`/`lt:generalize:` promotion pointers (M44: promoted project/team rows trace back to their personal/project originals) — resolve to the linked memory rows (for `lt:e:` upgrade archives originals in the same round; `lt:promote:`/`lt:generalize:` originals are never modified — promote copies, never moves) as summaries {id, type, title?, status, excerpt (first 200 chars)} you can drill into with memory_get/source_view. Input is a memory id. Returns {memory: {id, title?, type, scope}, sources: [{kind, pointer, ...}]}. kind=transcript entries carry {status: exact = verbatim original | changed = hash mismatch, current row returned (see note) | missing = no row behind the pointer (see note; not an error), content?, truncated, pointer_hash?, note?}; kind=memory entries carry {id, type, title?, status = the row status (pending|active|conflict|archived) or missing (no row; see note), excerpt}; kind=error entries carry {error} — that pointer's trace failed at the infrastructure level (transport / 5xx / decode drift) and is isolated per pointer; other entries are unaffected. Returns null when the memory id is not found."
    )]
    async fn source_view(
        &self,
        params: Parameters<SourceViewParams>,
        identity: IdentityPart,
    ) -> Result<Json<Option<SourceViewResponse>>, ErrorData> {
        // M76（C 分面核实处置）：`lt:t:` 指针 owner 门**已在**——direct 面
        // 解析 owner 取自持有记忆行 scope（owner_of_scope），resolve_pointer
        // 按 owner 域取行 + 行级门（row.owner != owner → missing 同文案，
        // 不区分不泄漏）；rest 面 T2 端点 404 口径同构——跨租户原文直读
        // 本就不开放。缺的是**持有记忆行**的门（direct 面与 B 分面同缺口）
        // ——先钳制持有行（非本人库 → invalid_params）；持有行为本人库
        // 则指针解析 owner 恒为本人 sub，lt:t: 指针族随持有行收口。
        self.ensure_identity_row(&identity, &params.0.id).await?;
        let resp = self
            .backend
            .source(&params.0.id)
            .await
            .map(Json)
            .map_err(err_data)?;
        // 记忆指针族（lt:e:/lt:promote:/lt:generalize:/lt:edit:/
        // lt:deprecate:）聚合条目按 id 回表在 direct 面无身份门——非超管
        // 逐条核行 scope（防 memory_add sources 手工植入他人指针后经聚合
        // 下钻泄漏；rest 面由 serve reader ACL 403 硬 Err 同构）。超管/
        // 无身份零额外回表（现状零漂移）。
        if identity.0.as_ref().is_some_and(|m| !m.is_super) {
            if let Some(r) = resp.0.as_ref() {
                for e in &r.sources {
                    if e.kind != "memory" {
                        continue;
                    }
                    if let Some(tid) = e.id.as_deref() {
                        if let Some(row) = self.backend.get(tid).await.map_err(err_data)? {
                            ensure_row_scope(&identity, tid, &row.scope)?;
                        }
                    }
                }
            }
        }
        Ok(resp)
    }

    /// 新增记忆：status=pending、confidence=0.5；scope 缺省用服务器默认 scope。
    /// M76（A 分面）起非超管身份下 scope 被 [`resolve_scope`] 单点钳制
    /// （缺省回填 `personal:<sub>`、显式越界 invalid_params——不静默改写）。
    #[tool(
        name = "memory_add",
        description = "Add a memory. type is one of episodic|semantic|procedural|feedback|user; semantic/procedural bodies need >=10 chars. Returns the created memory (status=pending)."
    )]
    async fn memory_add(
        &self,
        params: Parameters<MemoryAddParams>,
        identity: IdentityPart,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        // M76（A 分面）：scope 回填语义（None=default）——resolve_scope
        // 全臂单点收口：非超管缺省回填 personal:<sub>（default 一并不看
        // ——非超管会话的 default 不可信）、显式越界 invalid_params；
        // 超管/None 臂 = requested.unwrap_or(default) 与现状回填逐字节
        // 等价（零漂移）。
        let scope = resolve_scope(p.scope, &self.default_scope, &identity)
            .map_err(|msg| ErrorData::invalid_params(msg, None))?;
        // 存储语义拒尾星（T2 审查 Nit-1）：第 17 臂（`personal:{sub}*`
        // 通配）是查询语义——存储面放行会落尾星字面 scope 行，而
        // scope_is_own（行级门）不认尾星 → 本人后续 get/source/edit/
        // deprecate 全拒的自锁裂缝。非超管身份下存储值含 `*` 即拒
        //（文案指路查询面）；超管/None 是现状自由（行门不走
        // scope_is_own，无自锁面），不动（零漂移）。
        if matches!(identity.0.as_ref(), Some(id) if !id.is_super) && scope.contains('*') {
            return Err(ErrorData::invalid_params(
                format!(
                    "身份钳制：scope 不能以通配值存储（含 *，仅 memory_search 查询面支持通配）——\
                     存储请用明确 scope 如 personal:{}",
                    identity.0.as_ref().map(|i| i.user.as_str()).unwrap_or("")
                ),
                None,
            ));
        }
        let req = MemoryAddRequest {
            type_: p.r#type,
            body: p.body,
            title: p.title,
            scope: Some(scope),
            tags: p.tags.unwrap_or_default(),
            sources: p.sources.unwrap_or_default(),
            confidence: p.confidence,
            // M96 T5：trigger_at 透传（direct 形态经 Lingtai::add 归一单点
            //——非法形态 Invalid → invalid_params fail-fast；rest 形态
            // serve 端归一，本面纯透传键）。
            trigger_at: p.trigger_at,
            expires_at: p.expires_at,
        };
        self.backend.add(req).await.map(Json).map_err(err_data)
    }

    /// 提案编辑（M51）：产 pending 提案行，目标不动；人批后生效。
    /// M76（A 分面）起非超管身份下目标行 scope 非本人库 → invalid_params
    /// 「身份钳制」；M78 起身后 M51 配置 owner 自查门身份感知——非超管
    /// 按会话身份判 owner 域，本人库目标行可用（default_user 未与账号
    /// 对齐不再阻断；actor 恒 "agent"，身份联动递延 R-M76-7）。
    #[tool(
        name = "memory_edit",
        description = "Propose an edit to an existing memory (gated: the memory is NOT modified until a human reviewer approves). Provide at least one of body/title/tags/confidence — they replace the memory's current values, omitted fields stay. Returns the created proposal (status=pending) linked to the target via an `lt:edit:` source pointer; trace with source_view. Do not propose on pending/archived/conflict memories or on other proposals."
    )]
    async fn memory_edit(
        &self,
        params: Parameters<MemoryEditParams>,
        identity: IdentityPart,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        if p.body.is_none() && p.title.is_none() && p.tags.is_none() && p.confidence.is_none() {
            return Err(ErrorData::invalid_params(
                "at least one of body/title/tags/confidence is required",
                None,
            ));
        }
        // M76（A 分面）：提案无 scope 参数——钳制落目标行（非超管 + 目标
        // 非本人库 → invalid_params；入参校验先于身份门，畸形输入零回表）。
        self.ensure_identity_row(&identity, &p.id).await?;
        // M78（R-M78-3）：非超管身份 → operator=会话用户名（身份感知
        // operator 门——DirectBackend 覆写按会话身份判 owner 域，本人库
        // 提案可用，F-1 缺口闭合）；超管/None → None（配置 owner 现状）。
        // actor 仍恒 "agent"（身份联动递延 R-M76-7）。
        let operator = identity
            .0
            .as_ref()
            .filter(|m| !m.is_super)
            .map(|m| m.user.as_str());
        self.backend
            .propose_edit_as(
                &p.id,
                ProposalPatch {
                    title: p.title,
                    body: p.body,
                    tags: p.tags,
                    confidence: p.confidence,
                },
                operator,
            )
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 提案废弃（M51）：产 pending 提案行；人批后目标置 conflict 软失效。
    /// M76（A 分面）目标行钳制同 memory_edit；M78 operator 门身份感知同
    /// memory_edit（非超管本人库可用）。
    #[tool(
        name = "memory_deprecate",
        description = "Propose deprecating an existing memory as outdated/wrong (gated: takes effect only after human approval; the memory then becomes conflict — excluded from search but traceable). reason is required and becomes the proposal text a human reads. Returns the created proposal (status=pending) linked via an `lt:deprecate:` source pointer."
    )]
    async fn memory_deprecate(
        &self,
        params: Parameters<MemoryDeprecateParams>,
        identity: IdentityPart,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        // M76（A 分面）：目标行身份钳制（同 memory_edit）。
        self.ensure_identity_row(&identity, &p.id).await?;
        // M78（R-M78-3）：operator 接线同 memory_edit（非超管 → 会话用户名；
        // 超管/None → None 配置 owner 现状；actor 恒 "agent"）。
        let operator = identity
            .0
            .as_ref()
            .filter(|m| !m.is_super)
            .map(|m| m.user.as_str());
        self.backend
            .propose_deprecate_as(&p.id, &p.reason, operator)
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 反馈检索信号（M52）：adopted=该命中被采纳/rejected=无用。
    /// M76（A 分面）目标行钳制同 memory_edit（同照 owner 门防跨库探测）；
    /// M78 operator 门身份感知同 memory_edit（非超管本人库可用）。
    #[tool(
        name = "memory_feedback",
        description = "Report whether a memory hit was useful for your task: signal \"adopted\" (you used/trusted it) or \"rejected\" (it was useless or wrong). Pass the original query when available — it powers retrieval-quality analytics. Input is the memory id from memory_search/memory_get. Returns \"ok\"."
    )]
    async fn memory_feedback(
        &self,
        params: Parameters<MemoryFeedbackParams>,
        identity: IdentityPart,
    ) -> Result<String, ErrorData> {
        let p = params.0;
        // M76（A 分面）：目标行身份钳制（同 memory_edit）。
        self.ensure_identity_row(&identity, &p.memory_id).await?;
        // M78（R-M78-3）：operator 接线同 memory_edit（非超管 → 会话用户名；
        // 超管/None → None 配置 owner 现状；actor 恒 "agent"）。
        let operator = identity
            .0
            .as_ref()
            .filter(|m| !m.is_super)
            .map(|m| m.user.as_str());
        self.backend
            .feedback_as(&p.memory_id, &p.signal, p.query.as_deref(), operator)
            .await
            .map(|()| "ok".to_string())
            .map_err(err_data)
    }

    /// （M92）skill 目录：active procedural 记忆的投影目录——与
    /// `lingtai gen --target skill-md` 落盘产物同一内容源（库内改即
    /// 生效，不落地文件）。scope 钳制同 memory_search（非超管强制本人库，
    /// resolve_scope 17 臂同款）；limit 钳 [1,200]（gen LIST_LIMIT 契约
    /// 对齐）。
    #[tool(
        name = "skill_list",
        description = "List available skills projected from your active procedural memories — the same catalog `lingtai gen --target skill-md` writes to .claude/skills, read live from the store (edits take effect immediately, no re-run needed). Returns {skills: [{name (lingtai-<id>), description, title, scope, modified_at}]}; name+description are the routing pair agents use to pick a skill. Optional limit (default 50, clamped to [1,200]) and scope filter (non-superuser sessions are clamped to their own personal scope). Drill into an entry with skill_read."
    )]
    async fn skill_list(
        &self,
        params: Parameters<SkillListParams>,
        identity: IdentityPart,
    ) -> Result<Json<SkillListResponse>, ErrorData> {
        let p = params.0;
        // M76 钳制（memory_search 同款双径）：非超管 → resolve_scope 单点
        // （缺省回填本人库/显式越界 invalid_params）；超管/无身份 →
        // Option 透传（None = 无过滤全库，自由路径零漂移）。
        let scope = if identity.0.as_ref().is_some_and(|m| !m.is_super) {
            Some(
                resolve_scope(p.scope, &self.default_scope, &identity)
                    .map_err(|msg| ErrorData::invalid_params(msg, None))?,
            )
        } else {
            p.scope
        };
        let limit = p.limit.unwrap_or(50).clamp(1, 200);
        let mems = self
            .backend
            .list_skills(scope.as_deref(), limit as u32)
            .await
            .map_err(err_data)?;
        Ok(Json(SkillListResponse {
            skills: mems
                .iter()
                .map(|m| SkillBrief {
                    name: format!("lingtai-{}", m.id),
                    description: skill_description(m),
                    title: skill_headline(m),
                    scope: m.scope.clone(),
                    modified_at: m.modified_at.clone(),
                })
                .collect(),
        }))
    }

    /// （M92）skill 直读：单条 active procedural 记忆的 SKILL.md 全文，
    /// 与 gen 落盘**逐字节同源**（render_skill_md 单点）。非 active
    /// procedural / TTL 过期 / 不在场 → null（不泄漏在场性，沿 memory_get
    /// 契约）；非超管跨库行 → invalid_params（ensure_row_scope B 分面
    /// 同款）。
    #[tool(
        name = "skill_read",
        description = "Read a skill's full SKILL.md — byte-identical to what `lingtai gen --target skill-md` writes, served live from the store. Input name accepts `lingtai-<id>` (as returned by skill_list) or the bare memory id. Returns {name, description, content}; null when the id is not an active procedural memory (pending/archived/conflict rows, TTL-expired rows, or unknown ids — not distinguishable, no existence leak)."
    )]
    async fn skill_read(
        &self,
        params: Parameters<SkillReadParams>,
        identity: IdentityPart,
    ) -> Result<Json<Option<SkillReadResponse>>, ErrorData> {
        let id = skill_name_to_id(&params.0.name)?;
        let got = self.backend.get(&id).await.map_err(err_data)?;
        // M76（B 分面同款）：行在场才钳制——not-found 契约不泄漏在场性。
        if let Some(m) = &got {
            ensure_row_scope(&identity, &id, &m.scope)?;
        }
        let m = match got {
            Some(m)
                if m.type_ == "procedural" && m.status == "active" && !skill_row_expired(&m) =>
            {
                m
            }
            _ => return Ok(Json(None)),
        };
        Ok(Json(Some(SkillReadResponse {
            name: format!("lingtai-{}", m.id),
            description: skill_description(&m),
            content: render_skill_md(&m),
        })))
    }

    /// （M96 T5，spec §六）到期提醒消费确认：ack 归零（`trigger_at`/
    /// `fired_at` 双置 NULL，行保留普通记忆化可检索）+ `memory.ack` 事件
    /// （actor 记会话身份——M80 联动同款，R-M96-T4b「谁 ack 的」审计
    /// 可辨）。M76（A 分面）目标行钳制同 memory_edit/memory_deprecate（非超管
    /// 他人库 → invalid_params「身份钳制」）；M78 operator 门身份感知
    /// 同款（非超管本人库可用）。未知 id → invalid_params（memory_deprecate
    /// 既有口径——幂等 no-op 只对行在场成立）；重复 ack → `{acked: 0}`。
    #[tool(
        name = "reminder_ack",
        description = "Acknowledge a due reminder — clears its trigger so it stops appearing in due lists and events. The memory row itself is kept (searchable, ordinary). Input id is the memory id from memory_search / due listings. Returns {acked: n}; n=0 when the row has no pending trigger (idempotent re-ack)."
    )]
    async fn reminder_ack(
        &self,
        params: Parameters<ReminderAckParams>,
        identity: IdentityPart,
    ) -> Result<Json<ReminderAckResponse>, ErrorData> {
        let p = params.0;
        // M76（A 分面）：目标行身份钳制（同 memory_edit/memory_deprecate——
        // 行不在场直过，not-found 语义由 backend 既有契约承担：Invalid
        // not found → invalid_params，身份面不重复不泄漏在场性）。
        self.ensure_identity_row(&identity, &p.id).await?;
        // M78/M80 同款接线：非超管 → 会话用户名（owner 门按会话身份判
        // + 事件 actor 记会话用户名——「谁 ack 的」审计可辨）；超管/None
        // → None（配置 owner 现状 + actor 缺省 "agent"）。
        let operator = identity
            .0
            .as_ref()
            .filter(|m| !m.is_super)
            .map(|m| m.user.as_str());
        let acked = self.backend.ack(&p.id, operator).await.map_err(err_data)?;
        Ok(Json(ReminderAckResponse { acked }))
    }

    /// 采集事件；kind="transcript" 时 payload 须含 machine/project/session_id/agent/content。
    /// M76（D 分面，R-M76-5）起非超管身份下 transcript owner 强制 `sub`
    /// （配置/客户端声明值被覆盖；审计记原值递延 R-M76-7）。
    #[tool(
        name = "session_capture",
        description = "Capture an event or transcript. kind=\"transcript\" requires payload {machine, project, session_id, agent, content}; any other kind stores payload as an event. Returns \"ok\"."
    )]
    async fn session_capture(
        &self,
        params: Parameters<SessionCaptureParams>,
        identity: IdentityPart,
    ) -> Result<String, ErrorData> {
        let p = params.0;
        let ev = SessionCaptureEvent {
            kind: p.kind,
            payload: p.payload.unwrap_or(serde_json::Value::Null),
        };
        // M76（D 分面）：非超管 → owner 强制会话身份 sub；超管/无身份 →
        // None（现状：direct 面配置 owner / rest 面 serve 端 token 解析）
        let forced = identity
            .0
            .as_ref()
            .filter(|m| !m.is_super)
            .map(|m| m.user.clone());
        self.backend
            .capture_with_owner(ev, forced.as_deref())
            .await
            .map(|_| "ok".to_string())
            .map_err(err_data)
    }
}

#[tool_handler(router = Self::tool_router())]
impl ServerHandler for MemServer {
    // M94-T1（spec O-6 零漂移）：rmcp 3.12 起 `ToolRouter::call` 把「参数
    // 反序列化失败」（INVALID_PARAMS + "failed to deserialize parameters:"
    // 前缀）改投为 `is_error` 工具结果（SEP 工具错误面）；0.6.4 行为是
    // JSON-RPC invalid_params error（wire 测试锁该面：缺 reason/缺
    // memory_id 必须 is_err）。手写 call_tool 覆写恢复旧面——tool_handler
    // 宏仅在 call_tool 缺席时生成（has_method 判定），手写即接管，路由
    // 主体仍委托同一 tool_router，仅前缀命中的 is_error 结果转回 Err。
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let tcc = ToolCallContext::new(self, request, context);
        match Self::tool_router().call(tcc).await {
            Ok(CallToolResponse::Complete(result))
                if result.is_error == Some(true)
                    && result
                        .content
                        .first()
                        .and_then(|c| c.as_text())
                        .is_some_and(|t| {
                            t.text.starts_with("failed to deserialize parameters:")
                        }) =>
            {
                let msg = result.content[0]
                    .as_text()
                    .map(|t| t.text.clone())
                    .unwrap_or_default();
                Err(ErrorData::invalid_params(msg, None))
            }
            other => other,
        }
    }

    // M94-T1：rmcp 3.12 起 get_info 返回 ServerConfig（=InitializeResult
    // 别名；ServerInfo 已 deprecated）——wire 形状不变（同结构同字段）。
    // M95：skills_supply=true 时条件广告 skills（SEP-2640 扩展键）+
    // resources（skills 寄生 resources——rmcp capabilities.rs 文档：须同时
    // enable_resources 并经 resources/read 承载 SKILL.md）+ list_changed
    // （supported_by 对 resourcesListChanged 的放行门）+ subscribe（M95-T3：
    // supported_by 对 resourceSubscriptions 的放行门——model.rs:2387 实证
    // subscribe 未广告时 per-URI 订阅被整体削掉）；false 恒 tools 单面
    // （企业自审零漂移形态 = M94 现状）。
    fn get_info(&self) -> ServerConfig {
        // Implementation 3.12 起 #[non_exhaustive]（外部 crate 禁 struct
        // 字面量）→ 构造走 new(name, version)（title/description/icons/
        // website_url 恒 None，与 0.6.4 字面量同形零漂移）。builder 类型态
        // 使 if/else 分支泛型不同——两分支各自 build 成 ServerCapabilities
        // 具体类型再合流。
        let caps = if self.skills_supply {
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_resources_list_changed()
                .enable_resources_subscribe()
                .enable_skills()
                .build()
        } else {
            ServerCapabilities::builder().enable_tools().build()
        };
        ServerConfig::new(caps).with_server_info(Implementation::new(
            "lingtai",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(
            "LingTai memory server: search, get, add, propose edits and deprecations (gated), capture events, trace memory sources back to transcripts, report feedback on memory hits (adopted/rejected), and acknowledge due reminders (reminder_ack clears the trigger, keeps the memory).",
        )
    }

    // ---- M95：skills 供给面四方法（rmcp ServerHandler SEP-2640 + resources
    // 读承载）。scope 钳制走 M76 双径（skill_list 工具同款语义，spec §3.2
    // 「可见性语义与 skill_list 工具一致」），单点在 [`Self::supply_scope`]
    // ——非超管 → resolve_scope（缺省回填本人库）；超管/无身份 → None 透
    // 传（无过滤全库）。brief 草案的无条件 resolve_scope(None) 在超管臂会
    // 滤到 default_scope（与 skill_list 工具的「超管=无过滤全库」相悖，也
    // 与本文件 wire 测试清单「admin Bearer 见全域」矛盾）——按 spec/测试
    // 清单/M92 先例三源对齐的双径形态落（差异已记 task 报告）。

    /// （M95）`skills/list`：active procedural 全量投影（supply_skills 单点
    /// 钳制），每条一个 Skill 条目（frontmatter 与 M92 skill_list 工具
    /// name+description 同源；resources[0] = SKILL.md 字节 + sha256 digest
    /// ——rmcp dispatch 层 validate_skills 逐条校验，from_bytes 天然满足）。
    async fn list_skills(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListSkillsResult, ErrorData> {
        let identity = Self::identity_from_request(&context);
        // 钳制单点（supply_scope）：非超管缺省回填本人库/超管/无身份 None 透传
        let scope = self.supply_scope(&identity)?;
        let supply = self
            .supply_skills(scope.as_deref())
            .await
            .map_err(err_data)?;
        let skills = supply
            .into_iter()
            .map(|(m, md)| {
                let uri = skill_uri(&m.id);
                Skill::new(
                    uri.clone(),
                    SkillFrontmatter::new(format!("lingtai-{}", m.id), skill_description(&m)),
                    SkillResources::Files(vec![SkillResource::from_bytes(uri, md.as_bytes())]),
                )
            })
            .collect();
        Ok(ListSkillsResult::with_all_items(skills))
    }

    /// （M95）`skills/get`：单条 skill 条目。uri 形态
    /// `skill://lingtai-<id>/SKILL.md` → skill_name_to_id 复用（M92 防御
    /// 反解：空/路径分隔符/../非 [a-z0-9] → invalid_params）；不在供给面
    /// （不在场 / 非本人库——不区分不泄漏在场性）→ invalid_params（rmcp
    /// get_skill 缺省即 -32602 语义）。
    async fn get_skill(
        &self,
        request: GetSkillRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetSkillResult, ErrorData> {
        let identity = Self::identity_from_request(&context);
        // 钳制单点（supply_scope）：非超管缺省回填本人库/超管/无身份 None 透传
        let scope = self.supply_scope(&identity)?;
        let name = request
            .uri
            .strip_prefix("skill://")
            .and_then(|s| s.strip_suffix("/SKILL.md"))
            .ok_or_else(|| {
                ErrorData::invalid_params(format!("非 skill URI：{}", request.uri), None)
            })?;
        let id = skill_name_to_id(name)?;
        let supply = self
            .supply_skills(scope.as_deref())
            .await
            .map_err(err_data)?;
        let (m, md) = supply
            .into_iter()
            .find(|(m, _)| m.id == id)
            .ok_or_else(|| ErrorData::invalid_params(format!("skill 不在供给面：{name}"), None))?;
        let uri = skill_uri(&m.id);
        Ok(GetSkillResult::new(Skill::new(
            uri.clone(),
            SkillFrontmatter::new(name.to_string(), skill_description(&m)),
            SkillResources::Files(vec![SkillResource::from_bytes(uri, md.as_bytes())]),
        )))
    }

    /// （M95）`resources/list`：与 list_skills 同源同钳制（supply_skills 单
    /// 点）——每 skill 一行 SKILL.md Resource（description = headline 同源；
    /// rmcp Resource #[non_exhaustive] 禁 struct 字面量 → new+builder，
    /// brief 草案的列举形态按 3.12 实际定义适配）。
    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let identity = Self::identity_from_request(&context);
        // 钳制单点（supply_scope）：非超管缺省回填本人库/超管/无身份 None 透传
        let scope = self.supply_scope(&identity)?;
        let supply = self
            .supply_skills(scope.as_deref())
            .await
            .map_err(err_data)?;
        let items = supply
            .into_iter()
            .map(|(m, md)| {
                Resource::new(skill_uri(&m.id), format!("lingtai-{}", m.id))
                    .with_description(skill_headline(&m))
                    .with_mime_type("text/markdown")
                    .with_size(md.len() as u64)
            })
            .collect();
        Ok(ListResourcesResult::with_all_items(items))
    }

    /// （M95）`resources/read`：SKILL.md 字节直读（mime_type=text/markdown）
    /// ——与 gen 落盘/skill_read 逐字节同源（render_skill_md 单源）。
    /// 老代际 peer 的 resultType/cache 剥除由框架承担（M94 已实证）。
    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let identity = Self::identity_from_request(&context);
        // 钳制单点（supply_scope）：非超管缺省回填本人库/超管/无身份 None 透传
        let scope = self.supply_scope(&identity)?;
        let name = request
            .uri
            .strip_prefix("skill://")
            .and_then(|s| s.strip_suffix("/SKILL.md"))
            .ok_or_else(|| {
                ErrorData::invalid_params(format!("非 skill URI：{}", request.uri), None)
            })?;
        let id = skill_name_to_id(name)?;
        let supply = self
            .supply_skills(scope.as_deref())
            .await
            .map_err(err_data)?;
        let (_, md) = supply
            .into_iter()
            .find(|(m, _)| m.id == id)
            .ok_or_else(|| ErrorData::invalid_params(format!("skill 不在供给面：{name}"), None))?;
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text(md, request.uri).with_mime_type("text/markdown"),
        ])
        .into())
    }

    // ---- M95-T3：订阅事件循环（O-4 裁定游标轮询——webhook 同构原语）----

    /// （M95-T3）subscriptions/listen 事件循环：每 1s `list_events_since`
    /// 游标增量拉取，supply-relevant kind 命中**且过供给面可见性门**（见
    /// 下方 F-2 块）→ `notify_resource_list_changed`；accepted filter 含
    /// resourceSubscriptions 时按事件 payload 记忆 id（提取面见
    /// [`event_memory_ids`]——R-M95-T3-1 三键域）↔ skill URI 映射推
    /// `notify_resource_updated`（M94 缺省「等 cancelled」的兑现点替换）。
    /// 批内通知序 = list_changed 先于 resource_updated（Minor-5：新批准+
    /// 已订阅 URI 场景客户端先见列表变化再见内容更新）。退出 =
    /// `context.cancelled()`（select! 臂；客户端断连时 tower 层取消
    /// request ct / drop 本 future——DropGuard 收尾，两路同收敛）。
    ///
    /// （M95 终审 F-2）身份链闭合 + 供给面可见性门：
    /// - 起手读请求身位走 [`Self::supply_scope`] 钳制单点（与 skills/list
    ///   四方法同口径——原实现不读身份，任何 authed 客户端都收全域四
    ///   kind 通知，跨租户可见性泄露面）；
    /// - 无承诺位且无 per-URI 订阅 → 短路只等取消（终审 Minor-2：轮询
    ///   纯空转形态收口）；
    /// - 提取面限四 kind（终审 Minor-4：feedback 等非内容事件的
    ///   memory_id 不再触发通知——游标推进按批末 scan 位覆盖全事件，
    ///   不漏位，见下方 F-2b 块）；
    /// - 每批惰性取订阅者供给面（[`Self::supply_skills`]）作可见性门：
    ///   提取 id ∩ face ≠ ∅ 才产通知（空 face / 全不可见批 = 零帧）。
    ///
    /// （M95 终审 F-2b）游标推进 = scan 位优先：[`MemoryBackend::list_
    /// events_since`] 返回 `(rows, scan)` 二元组——rest 形态 scan = 路由
    /// **原始扫描位**（rows 经 kind 过滤，scan 越过白名单外区，轮询排水
    /// 收敛不钝滞）；direct 形态 scan 恒 = rows 批尾（可观察行为不变）。
    /// scan 缺位回退 rows 批尾，再缺位（空批）cursor 不动。
    ///
    /// 与 brief 草案的出入（记档）：
    /// ① **游标锚定翻页到尾**——草案 `list_events_since(None, 1)` 取
    ///   `evs.last()` 拿到的是**头**（该原语 ASC 从头，limit=1 返回最旧
    ///   事件），cursor 锚在头而非尾，首批必推全量历史，与其注释「只推
    ///   订阅后新事件」自相矛盾。改 500/批翻页（与 REST /api/events 上限
    ///   同窗）到尾（批 < limit 即尾）；backend 未覆写（缺省法 Err）→
    ///   退化 None（首批推全量历史，幂等无害——草案同语义容忍）。
    /// ② **list_changed 按批去重**——草案逐事件发：一批 200 命中即 200
    ///   帧重复通知；list_changed 是边沿触发语义，重发零信息量，批末至
    ///   多一帧。
    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        // （M95 终审 F-2）身份链闭合：listen 原先不读请求身位——订阅者
        // 的可见性面悬空。supply_scope 钳制单点（非超管恒钳本人库/超管
        // 与无身份 None 透传，与 skills/list 四方法同口径）；requested
        // 恒 None，Err 形态不可达，直 ? 透传（返回值本就是 ErrorData，
        // 无需再包一层 invalid_params）。
        let identity = Self::identity_from_request(context.request_context());
        let scope = self.supply_scope(&identity)?;
        // accepted filter 两个承诺面（ack 时刻固定——rmcp establish 单次
        // 协商；sink 侧按同集闸门双保险一致）。clone 出循环外持有；
        // list_changed 承诺位用于 Minor-4 预闸（per-URI-only 订阅者不产
        // 注定失败的帧与 warn）。
        let list_changed_promised = context.accepted().resources_list_changed == Some(true);
        let uri_subscribed: Vec<String> = context
            .accepted()
            .resource_subscriptions
            .clone()
            .unwrap_or_default();
        if !list_changed_promised && uri_subscribed.is_empty() {
            // （M95 终审 Minor-2）无承诺位且无 per-URI 订阅：listen 无任
            // 何可发通知面——轮询纯空转，只等取消即收口。
            context.cancelled().await;
            return Ok(());
        }
        // 游标锚定：翻页到当前尾 event id（只推订阅后新事件）。空库首
        // 批即空 → cursor 恒 None = 从头（无历史可漏）；锚定与并发写入
        // 天然竞态——锚点快照后的新事件由轮询增量补齐（边界件至多迟
        // 一跳，advisory 语义无损）。
        const ANCHOR_PAGE: u32 = 500;
        let mut cursor: Option<String> = None;
        loop {
            let (evs, scan) = match self
                .backend
                .list_events_since(cursor.as_deref(), ANCHOR_PAGE)
                .await
            {
                // 缺省法 Err → cursor 恒 None（全量历史首批；Minor-2：warn
                // 对齐轮询圈——退化语义非静默）
                Err(e) => {
                    tracing::warn!(error = %e, "订阅游标锚定读失败：退化为首批全量");
                    break;
                }
                Ok(pair) => pair,
            };
            // （M95 终审 F-2b）锚定取 scan 位——rest 形态 scan = 路由原始
            // 批尾（过滤批上锚点也落在真扫描位，不锚在幸存行尾）；direct
            // 形态 scan 恒 = rows 批尾，行为不变。scan 缺位（空原始批）→
            // 回退 rows 批尾（direct 同值）→ 再缺位（空库）cursor 保持
            // None = 从头。
            if let Some(c) = scan.or_else(|| evs.last().map(|e| e.id.clone())) {
                cursor = Some(c);
            }
            if evs.len() < ANCHOR_PAGE as usize {
                break;
            }
        }
        loop {
            tokio::select! {
                () = context.cancelled() => return Ok(()),
                _ = tokio::time::sleep(std::time::Duration::from_secs(1)) => {
                    let (evs, scan) = match self
                        .backend
                        .list_events_since(cursor.as_deref(), 200)
                        .await
                    {
                        Ok(pair) => pair,
                        Err(e) => {
                            tracing::warn!(error = %e, "订阅游标读失败：本跳跳过");
                            continue;
                        }
                    };
                    // 批内提取（M95 终审 F-2）：提取面限四 kind（Minor-4
                    // ——feedback 等非内容事件的 memory_id 不再触发通知）
                    // ；游标推进见批末 scan 位赋值（覆盖全事件，不漏位）。
                    let mut extracted: Vec<String> = Vec::new();
                    for ev in &evs {
                        if is_supply_relevant_kind(&ev.kind) {
                            extracted.extend(event_memory_ids(&ev.payload));
                        }
                    }
                    // 批内双收集（Minor-5）：list_changed 先于 resource_updated
                    // 发出——新批准+已订阅 URI 场景客户端先见列表变化再见
                    // 内容更新；updated 去重防同批多事件重复帧。
                    //
                    // （M95 终审 F-2）可见性门：每批惰性取订阅者供给面
                    // （extracted 非空才 fetch——无四 kind 提取的批零 fetch
                    // 零开销；提取出 id 而全数落空键的批与零帧同效，跳过
                    // fetch 无观察差）。提取 id ∩ face ≠ ∅ 才产通知——空
                    // face 或全不可见批 = 零帧（list_changed 与 updated 同
                    // 门）；URI 只能来自 list_skills ≤100 面，face 外 id
                    // 不推自洽（>200 窗口外同理）。Err 降级 warn + 本跳
                    // 跳过（游标未动，下跳重试——与游标读失败同退化语义）。
                    let mut list_changed = false;
                    let mut updated: Vec<String> = Vec::new();
                    if !extracted.is_empty() {
                        let face: std::collections::HashSet<String> =
                            match self.supply_skills(scope.as_deref()).await {
                                Ok(supply) => supply.into_iter().map(|(m, _)| m.id).collect(),
                                Err(e) => {
                                    tracing::warn!(error = %e, "订阅批供给面读失败：本跳跳过");
                                    continue;
                                }
                            };
                        for mid in &extracted {
                            if !face.contains(mid) {
                                continue;
                            }
                            list_changed = true;
                            // resourceSubscriptions：payload 记忆 id（三键域
                            // 提取面——R-M95-T3-1）↔ skill://lingtai-<id>/
                            // SKILL.md（skill_uri 单点）
                            let uri = skill_uri(mid);
                            if uri_subscribed.contains(&uri) && !updated.contains(&uri) {
                                updated.push(uri);
                            }
                        }
                    }
                    // 通知发送失败（闸门拒绝/断流）→ log 后继续循环、游标
                    // 照推——订阅是 advisory 面无投递保证（与 webhook 的
                    // 重试语义有意分径：断流由 cancelled 臂/断连 drop 收
                    // 敛，重订阅重置游标，漏推无累积）。Minor-4：未承诺
                    // resourcesListChanged 的订阅（per-URI-only）预闸跳过
                    // ——sink 必拒（NotificationNotAccepted），省帧省 warn。
                    if list_changed && list_changed_promised {
                        if let Err(e) = context.sink().notify_resource_list_changed().await {
                            tracing::warn!(error = %e, "resource_list_changed 推送失败：本跳跳过");
                        }
                    }
                    for uri in &updated {
                        if let Err(e) = context.sink().notify_resource_updated(uri).await {
                            tracing::warn!(error = %e, uri = %uri,
                                "resource_updated 推送失败：本条跳过");
                        }
                    }
                    // （M95 终审 F-2b）游标推进 = scan 位优先：rest 形态
                    // scan = 路由**原始扫描位**（rows 经 kind 过滤，scan 越
                    // 过白名单外区——每秒 200 raw 行排水，busy 部署收敛，
                    // 不再钝滞在幸存行尾）；direct 形态 scan 恒 = rows 批尾
                    // （可观察行为不变）。scan 缺位回退 rows 批尾；两者皆
                    // 缺（空原始批）cursor 不动。推进置于通知判定之后——
                    // face 读失败 continue 路径游标未动、下跳重试（与本跳
                    // 跳过语义一致）；通知发送失败不影响推进（advisory 面
                    // 游标照推，原口径不变）。
                    if let Some(c) = scan.or_else(|| evs.last().map(|e| e.id.clone())) {
                        cursor = Some(c);
                    }
                }
            }
        }
    }

    // M94-T2：双代际协议广告——2026-07-28（新代际：stateless/inline
    // lifecycle，`_meta` 逐请求信号）+ 2025-06-18（老代际：initialize
    // 会话）。2025-11-25 不入列（裁定）：RMCP 缺省广告全部
    // KNOWN_VERSIONS，收窄到双代际后 discover 精确广播、initialize
    // 协商按 `negotiate_protocol_version` 落老代际最新（2025-06-18），
    // legacy 会话语义零漂移。discover/negotiate_initialize 均用框架
    // 缺省——前者由本列表 + get_info 自动构成，后者按客户端版本协商。
    fn supported_protocol_versions(&self) -> std::borrow::Cow<'static, [ProtocolVersion]> {
        std::borrow::Cow::Borrowed(&[ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_06_18])
    }

    // M94-T4：subscriptions/listen filter 协商——只接受能力面实际广告的
    // 订阅类型（supported_by 交 capabilities 裁剪；框架再对 requested 与
    // 广告面求交）。M94 时能力面仅 tools → accepted filter 恒空集；M95
    // skills 供给点亮 resources/list_changed/subscribe 后对应类别自动放
    // 行（M94 注释预言的兑现点），本函数语义不变。listen 循环本体见
    // [`Self::listen`]（M95-T3 游标轮询）。
    fn accepted_subscription_filter(
        &self,
        requested: &rmcp::model::SubscriptionFilter,
    ) -> Option<rmcp::model::SubscriptionFilter> {
        Some(requested.supported_by(&self.get_info().capabilities))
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
        // source_view 回溯查错 owner → 恒 404 退化）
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
    /// 亦如实提示可下钻——与 source_view 回溯范围同判定）；M51 起提案指针
    /// `lt:edit:`/`lt:deprecate:` 在场 → true（提案行经 memory_get 即得
    /// 可回溯提示，配 source_view 回溯目标行）；各族皆无（lt:file:/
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
        // 单族指针即提示可下钻——Agent 据此 source_view 回溯目标行）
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

    /// MemoryGetResponse wire：flatten 后 sources_readable 与全量 DTO 键同级
    /// （additive 单键，type 键不漂移）。
    #[test]
    fn memory_get_response_flattens_dto_plus_hint() {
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
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        let v = serde_json::to_value(MemoryGetResponse {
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

    /// 第 17 臂（T1 审查移交 info 1）：尾星通配——scope 段实际支持尾星
    /// 前缀语法（M11 R-M11-2；smoke_stdio 既有 `team:eng*` 用法），
    /// `personal:{sub}*` 是本人库内前缀搜索。恰一枚尾星结尾且**星前
    /// 部分**满足本人库匹配规则 → 放行原值（本人子树，语义安全）；近名
    /// 负例 `personal:ale*`（星前非本人库）仍拒——通配虽可前缀命中他人
    /// 库，钳制按星前判定不放松。超管/None 星形原样自由（现状透传）。
    #[test]
    fn resolve_scope_tail_star_arm() {
        const DEFAULT: &str = "personal:default";
        let alice = id("alice", false);
        // 放行：本人库尾星 / 本人项目库尾星 / 本人项目子树尾星
        //（`personal:alice:*` 星前=personal:alice: 是本人项目前缀）
        for ok in [
            "personal:alice*",
            "personal:alice:lingtai*",
            "personal:alice:*",
        ] {
            assert_eq!(
                resolve_scope(Some(ok.into()), DEFAULT, &alice).unwrap(),
                ok,
                "{ok} 星前=本人前缀 → 原值放行"
            );
        }
        // 近名负例：星前 personal:ale 非本人库
        let err = resolve_scope(Some("personal:ale*".into()), DEFAULT, &alice).unwrap_err();
        assert!(err.contains("身份钳制"), "近名尾星须拒：{err}");
        // 其余拒形：team 星 / 纯星 / 双星（星前含星非本人前缀）/ 中置星
        for v in ["team:eng*", "*", "personal:alice**", "personal:ali*ce"] {
            assert!(
                resolve_scope(Some(v.into()), DEFAULT, &alice).is_err(),
                "{v} 须拒"
            );
        }
        // 超管/None：星形原样自由（现状透传）
        assert_eq!(
            resolve_scope(Some("team:eng*".into()), DEFAULT, &id("root", true)).unwrap(),
            "team:eng*"
        );
        assert_eq!(
            resolve_scope(Some("personal:bob*".into()), DEFAULT, &IdentityPart(None)).unwrap(),
            "personal:bob*"
        );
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
        // M94-T1：rmcp 3.12 get_info 返回 ServerConfig（主实现同款改法）；
        // Implementation #[non_exhaustive] → new() 构造（同形零漂移）。
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
                .with_server_info(Implementation::new(
                    "lingtai-identity-probe",
                    env!("CARGO_PKG_VERSION"),
                ))
        }
    }

    #[tokio::test]
    async fn identity_part_absent_is_none() -> anyhow::Result<()> {
        use rmcp::ServiceExt;
        use rmcp::model::CallToolRequestParams;

        let (server_transport, client_transport) = tokio::io::duplex(4096);
        let server_handle = tokio::spawn(async move {
            ProbeServer.serve(server_transport).await?.waiting().await?;
            anyhow::Ok(())
        });
        let client = ().serve(client_transport).await?;

        let got = client
            .call_tool(CallToolRequestParams::new("probe"))
            .await?;
        assert_ne!(got.is_error, Some(true));
        let text = got
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.as_str())
            .unwrap();
        assert_eq!(text, "absent", "无 HTTP 面 → 提取恒 Ok(None)=自由");

        client.cancel().await?;
        server_handle.await??;
        Ok(())
    }
}

// ---- M76 T2：八工具身份接线 direct 集成钳制矩阵 ----

/// direct 集成钳制矩阵（brief 法 2）：MemServer + DirectBackend（真实
/// sqlite 底账）**直调工具方法消费面**（`Parameters` + `IdentityPart`
/// 手工构造——测「工具签名 → 钳制 → backend → 底账行」完整消费链）。
/// 法 1（duplex 真分发 + extensions 预插 MemIdentity）不可行系 T1 定案：
/// `RequestContext` 构造依赖 rmcp `Peer::new`（pub(crate)），带 Parts 的
/// 请求上下文只能经 HTTP 塔层真请求产生——在场臂真分发由 T3 serve e2e
/// 盖（auth_mw 插 MemIdentity → /mcp 直连）；缺席臂真分发已由 T1
/// `identity_part_absent_is_none` + smoke_stdio 三件套盖。矩阵每工具
/// 至少钳制（非超管越界 → invalid_params「身份钳制」）+ 自由（超管/
/// 无身份 → 现状行为）两臂。
#[cfg(test)]
mod m76_direct_clamp_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_core::Lingtai;
    use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// 装配（缺省形态）：MemServer + DirectBackend（default_scope 与配置
    /// owner 均 "default"——serve 未配 `[dream] default_user` 的部署恒等
    /// 形态）。TempDir 随元组返回保活（底账库文件的生存期锚）。
    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造 active 行（种子不经被测工具面——矩阵的被测对象是工具层
    /// 钳制，种子走 `lt.add` 单一路径）。
    async fn seed(lt: &Lingtai, scope: &str, body: &str, sources: Vec<String>) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap()
    }

    fn add_params(scope: Option<&str>) -> Parameters<MemoryAddParams> {
        Parameters(MemoryAddParams {
            r#type: "episodic".into(),
            body: "钳制矩阵写入的正文样本。".into(),
            title: None,
            scope: scope.map(Into::into),
            tags: None,
            sources: None,
            confidence: None,
            expires_at: None,
            trigger_at: None,
        })
    }

    /// 越界拒绝断言共用：invalid_params + 「身份钳制」文案（不静默改写）。
    /// Ok 型走 `.err()`（免 Debug 约束——rmcp::Json 无 Debug 实现）。
    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// 矩阵 1（A 分面）：memory_add 非超管显式越界 → invalid_params；缺省
    /// → 回填本人库 `personal:<sub>`（default 不回填——非超管会话的
    /// default 不可信）；底账行 scope 落本人库。
    #[tokio::test]
    async fn memory_add_identity_clamps_scope() {
        let (srv, lt, _dir) = server().await;
        let bob = id("bob", false);
        // 显式越界：team / 他人 personal 两形
        assert_clamped(
            srv.memory_add(add_params(Some("team:x")), bob.clone())
                .await,
            "team scope",
        );
        assert_clamped(
            srv.memory_add(add_params(Some("personal:alice")), bob.clone())
                .await,
            "他人 personal scope",
        );
        // 缺省 → 回填 personal:bob（default_scope=personal:default 不回填）
        let dto = srv
            .memory_add(add_params(None), bob.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "personal:bob");
        let row = lt.get(&dto.id).await.unwrap().expect("memory_add 落行");
        assert_eq!(row.scope, "personal:bob", "底账行 scope 落本人库");
        // 尾星存储拒（T2 审查 Nit-1）：第 17 臂是查询语义——存储面放行
        // 会落尾星字面 scope 行，行级门 scope_is_own 不认尾星 → 本人后续
        // get/source/edit/deprecate 全拒的自锁裂缝
        assert_clamped(
            srv.memory_add(add_params(Some("personal:bob*")), bob.clone())
                .await,
            "通配值存储",
        );
        // 超管尾星存储=现状自由（无自锁面——超管行门不走 scope_is_own）
        let sup = id("boss", true);
        let dto = srv
            .memory_add(add_params(Some("personal:boss*")), sup)
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "personal:boss*");
    }

    /// 矩阵 8：memory_search 钳制接线（含第 17 臂尾星）——非超管缺省回填
    /// `personal:<sub>` 精确过滤；尾星 `personal:<sub>*` 放行（本人子树
    /// 前缀搜索命中本人+本人项目库）；近名尾星/显式 team → invalid_params。
    #[tokio::test]
    async fn memory_search_clamp_and_tail_star_wiring() {
        let (srv, lt, _dir) = server().await;
        seed(&lt, "personal:bob", "clampstar 本人库样本", vec![]).await;
        seed(&lt, "personal:bob:proj", "clampstar 本人项目库样本", vec![]).await;
        seed(&lt, "personal:alice", "clampstar 他人库样本", vec![]).await;
        let bob = id("bob", false);
        let search = |scope: Option<&str>| {
            Parameters(MemorySearchParams {
                query: "clampstar".into(),
                type_: None,
                scope: scope.map(Into::into),
            })
        };
        // 缺省 → personal:bob 精确（项目库不计——缺省回填语义）
        let out = srv
            .memory_search(search(None), bob.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 1, "缺省回填 personal:bob 精确过滤");
        // 尾星（第 17 臂）→ 本人子树前缀（本人 + 本人项目库）
        let out = srv
            .memory_search(search(Some("personal:bob*")), bob.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(out.hits.len(), 2, "尾星前缀命中本人两库");
        // 近名尾星 / 显式 team → invalid_params
        assert_clamped(
            srv.memory_search(search(Some("personal:bo*")), bob.clone())
                .await,
            "近名尾星",
        );
        assert_clamped(
            srv.memory_search(search(Some("team:x")), bob).await,
            "team scope",
        );
    }

    /// 矩阵 2（D 分面，R-M76-5）：session_capture 非超管身份 → transcripts
    /// owner 强制 sub（配置 owner 被覆盖）；无身份 → 配置 owner（现状零
    /// 漂移锚）；超管 → 配置 owner 原样。
    #[tokio::test]
    async fn session_capture_owner_forced_to_identity() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // 配置 owner=alice（M41 trusted-operator）——非超管会话身份覆盖之
        let srv = MemServer::new(
            Arc::new(DirectBackend::new(
                lt.clone(),
                "personal:default",
                "alice",
                None,
            )),
            "personal:default",
        );
        let tr = |sid: &str| {
            Parameters(SessionCaptureParams {
                kind: "transcript".into(),
                payload: Some(serde_json::json!({
                    "machine": "mac-1", "project": "p", "session_id": sid,
                    "agent": "claude", "content": "钳制矩阵采集正文"
                })),
            })
        };
        // 非超管 bob → 行 owner=bob（不落配置 owner alice 名下）
        srv.session_capture(tr("s-1"), id("bob", false))
            .await
            .unwrap();
        assert!(
            lt.store
                .latest_transcript_for("bob", "mac-1", "s-1")
                .await
                .unwrap()
                .is_some(),
            "owner 强制为会话身份 bob"
        );
        assert!(
            lt.store
                .latest_transcript_for("alice", "mac-1", "s-1")
                .await
                .unwrap()
                .is_none(),
            "不落配置 owner alice 名下"
        );
        // 无身份 → 配置 owner alice（现状零漂移锚）
        srv.session_capture(tr("s-2"), IdentityPart(None))
            .await
            .unwrap();
        assert!(
            lt.store
                .latest_transcript_for("alice", "mac-1", "s-2")
                .await
                .unwrap()
                .is_some()
        );
        // 超管 → 配置 owner 原样（自由）
        srv.session_capture(tr("s-3"), id("root", true))
            .await
            .unwrap();
        assert!(
            lt.store
                .latest_transcript_for("alice", "mac-1", "s-3")
                .await
                .unwrap()
                .is_some()
        );
    }

    /// 矩阵 3+4（B/C 分面）：memory_get/source_view 非超管取他人记忆 → 拒
    /// （direct 面 get/source 原无持有行门——B 核实结论：门缺，工具层补；
    /// C 核实结论：lt:t: 指针 owner 门已在〔解析 owner 取自持有行 scope +
    /// 行级门 missing 同文案〕，缺的是持有行门，随本钳制收口）。行不在场
    /// → memory_get Ok(None) 现状（不泄漏在场性）；本人行正常读/聚合。
    #[tokio::test]
    async fn memory_get_and_source_view_cross_owner_denied() {
        let (srv, lt, _dir) = server().await;
        let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        // 本人行带两类指针：lt:t:（本人域解析）+ 无行残指针
        let mine = seed(
            &lt,
            "personal:bob",
            "bob 的记忆原文。",
            vec!["lt:t:mac-1:s-1:0123456789abcdef".into()],
        )
        .await;
        let bob = id("bob", false);

        // B 分面：他人行 → 拒；不存在 id → Ok(None)（not-found 契约不变）
        assert_clamped(
            srv.memory_get(
                Parameters(MemoryGetParams {
                    id: alice_mem.id.clone(),
                }),
                bob.clone(),
            )
            .await,
            "memory_get 他人行",
        );
        assert!(
            srv.memory_get(
                Parameters(MemoryGetParams {
                    id: "01NOPE".into()
                }),
                bob.clone()
            )
            .await
            .unwrap()
            .0
            .is_none(),
            "not-found → null 现状"
        );
        // 本人行 → 正常读
        let got = srv
            .memory_get(
                Parameters(MemoryGetParams {
                    id: mine.id.clone(),
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0
            .expect("本人行可读");
        assert_eq!(got.memory.scope, "personal:bob");

        // C 分面：他人持有行 → 拒（放行即以持有行 scope 反解 owner=alice
        // 域解析 lt:t: 原文——跨租户直读）
        assert_clamped(
            srv.source_view(
                Parameters(SourceViewParams {
                    id: alice_mem.id.clone(),
                }),
                bob.clone(),
            )
            .await,
            "source_view 他人持有行",
        );
        // 本人持有行 → 聚合正常：lt:t: 指针按 owner=bob 域解析（会话无行
        // → missing entry——指针门语义现状，不因身份接线漂移）
        let r = srv
            .source_view(
                Parameters(SourceViewParams {
                    id: mine.id.clone(),
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0
            .expect("本人行聚合");
        assert_eq!(r.sources.len(), 1);
        assert_eq!(r.sources[0].status, "missing", "本人域指针解析现状语义");

        // 记忆指针族防植入：本人行 sources 手工带 lt:e:<他人行 id> →
        // 聚合下钻核行拒（direct 面按 id 回表原无身份门——rest 面由 serve
        // reader ACL 403 硬 Err 同构）
        let crafted = seed(
            &lt,
            "personal:bob",
            "植入指针的记忆。",
            vec![format!("lt:e:{}", alice_mem.id)],
        )
        .await;
        assert_clamped(
            srv.source_view(Parameters(SourceViewParams { id: crafted.id }), bob)
                .await,
            "lt:e: 植入他人指针",
        );
    }

    /// 矩阵 5（对照臂）：超管身份 → 现状自由——memory_add 任意 scope 原样
    /// 落、缺省回填 default、memory_get/source_view 他人行自由读。
    #[tokio::test]
    async fn super_identity_free_path() {
        let (srv, lt, _dir) = server().await;
        let root = id("root", true);
        let dto = srv
            .memory_add(add_params(Some("team:eng")), root.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "team:eng", "超管显式 scope 原样落");
        let dto = srv
            .memory_add(add_params(None), root.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(
            dto.scope, "personal:default",
            "超管缺省回填 default（现状）"
        );
        let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。", vec![]).await;
        assert!(
            srv.memory_get(
                Parameters(MemoryGetParams {
                    id: alice_mem.id.clone()
                }),
                root.clone()
            )
            .await
            .unwrap()
            .0
            .is_some(),
            "超管 memory_get 他人行自由"
        );
        assert!(
            srv.source_view(Parameters(SourceViewParams { id: alice_mem.id }), root)
                .await
                .unwrap()
                .0
                .is_some(),
            "超管 source_view 他人行自由"
        );
    }

    /// 矩阵 6（零漂移锚）：IdentityPart(None) → 现状——memory_add 任意 scope
    /// 自由声明、缺省回填 default、memory_get 任意 id 自由（无鉴权/direct
    /// 单测形态全走本臂，R-M76-6）。
    #[tokio::test]
    async fn no_identity_free_zero_drift() {
        let (srv, _lt, _dir) = server().await;
        let free = IdentityPart(None);
        let dto = srv
            .memory_add(add_params(Some("team:x")), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(dto.scope, "team:x", "无身份显式 scope 自由（现状）");
        let dto = srv
            .memory_add(add_params(None), free.clone())
            .await
            .unwrap()
            .0;
        assert_eq!(
            dto.scope, "personal:default",
            "无身份缺省回填 default（现状）"
        );
        assert!(
            srv.memory_get(Parameters(MemoryGetParams { id: dto.id }), free)
                .await
                .unwrap()
                .0
                .is_some(),
            "无身份 memory_get 自由"
        );
    }

    /// 矩阵 7（A 分面目标行钳制）：memory_edit/memory_deprecate/memory_feedback
    /// 三工具非超管 + 他人目标行 → invalid_params「身份钳制」；本人目标
    /// 行 → 提案落行/反馈落 events 正常（配置 owner 对齐会话身份的部署
    /// 形态——direct 面 ensure_operator_scope 是配置 owner 自查，与身份
    /// 门正交；超管/None 对配置 owner 域行为不变，既有 tests/direct.rs
    /// M51 组照绿承担）。
    #[tokio::test]
    async fn propose_and_feedback_target_clamps() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // 配置 owner=bob（对齐会话身份——本人目标行的正臂走通两道门）
        let srv = MemServer::new(
            Arc::new(DirectBackend::new(
                lt.clone(),
                "personal:default",
                "bob",
                None,
            )),
            "personal:default",
        );
        let alice_mem = seed(&lt, "personal:alice", "alice 目标行。", vec![]).await;
        let mine = seed(&lt, "personal:bob", "bob 目标行。", vec![]).await;
        let bob = id("bob", false);

        // 三工具各一臂：他人目标 → 拒
        assert_clamped(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: alice_mem.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await,
            "memory_edit 他人目标",
        );
        assert_clamped(
            srv.memory_deprecate(
                Parameters(MemoryDeprecateParams {
                    id: alice_mem.id.clone(),
                    reason: "越权废弃。".into(),
                }),
                bob.clone(),
            )
            .await,
            "memory_deprecate 他人目标",
        );
        assert_clamped(
            srv.memory_feedback(
                Parameters(MemoryFeedbackParams {
                    memory_id: alice_mem.id.clone(),
                    signal: "adopted".into(),
                    query: None,
                }),
                bob.clone(),
            )
            .await,
            "memory_feedback 他人目标",
        );

        // 正臂：本人目标 → 提案 pending + lt:edit: 指针；反馈落 events
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: mine.id.clone(),
                    body: Some("本人修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending");
        assert_eq!(prop.sources, vec![format!("lt:edit:{}", mine.id)]);
        srv.memory_feedback(
            Parameters(MemoryFeedbackParams {
                memory_id: mine.id.clone(),
                signal: "adopted".into(),
                query: Some("钳制矩阵查询".into()),
            }),
            bob,
        )
        .await
        .unwrap();
        let events = lt.store.list_recent_events(10).await.unwrap();
        assert!(
            events.iter().any(|e| e.1 == "memory.feedback"),
            "反馈信号落 events：{events:?}"
        );
        // M80：actor 身份联动——非超管会话的 feedback 事件 actor = 会话
        // 用户名 bob（不再是恒 "agent"；审计可追。四元组 (id, kind,
        // actor, at)——actor 是 .2）
        let fb_ev = events
            .iter()
            .find(|e| e.1 == "memory.feedback")
            .expect("feedback 事件在场");
        assert_eq!(fb_ev.2, "bob", "事件 actor = 会话用户名（M80 联动）");
    }
}

// ---- M78（spec 2026-11-28）：operator 门身份感知——F-1 缺口闭合矩阵 ----

/// M78 direct 集成矩阵（形态同 [`m76_direct_clamp_tests`]：直调工具方法
/// 消费面）：F-1 部署形态（配置 owner="default"——`[dream] default_user`
/// 缺省未与账号对齐）下，非超管会话身份对**本人库**目标行的
/// memory_edit/memory_deprecate/memory_feedback 三工具可用（M76 终审 F-1：此前被
/// M51 配置 owner 自查门拒 "outside operator scope"，「被钳制可用」对
/// 3/8 工具不成立）；他人库仍拒（M76 A 分面行级门不变）。现状锚：无
/// 身份/超管仍按配置 owner 域判（配置门原样零漂移——超管只免身份钳制
/// 面，operator 门语义不变）。
#[cfg(test)]
mod m78_operator_gate_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_core::Lingtai;
    use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// 装配（F-1 部署形态）：`with_defaults`——配置 owner="default"
    /// （serve 未配 `[dream] default_user` 的部署恒等形态，与账号 bob
    /// 不对齐——F-1 缺口正是在该形态下被触发）。
    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造 active 目标行（种子不经被测工具面——被测对象是工具层
    /// 接线 + backend operator 门）。
    async fn seed(lt: &Lingtai, scope: &str, body: &str) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap()
    }

    /// 越界拒绝断言共用（同 m76 形态）：invalid_params + 「身份钳制」
    /// 文案。Ok 型走 `.err()`（免 Debug 约束——rmcp::Json 无 Debug 实现）。
    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// 配置 owner 门拒绝断言共用：invalid_params + "outside operator
    /// scope"（backend 面 M51 门文案——现状锚臂用）。
    fn assert_operator_refused<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被配置 owner 门拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("outside operator scope"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// F-1 缺口闭合锚（R-M78-2/3）：配置 owner="default" 未对齐部署下，
    /// 非超管 bob 会话身份对本人库 personal:bob 目标行三工具全 ✓
    /// （operator 门身份感知——effective_owner=会话 bob，不再被配置
    /// owner 自查门拒）；他人库 personal:alice 三工具全拒（工具层行级
    /// 门先于 backend，M76 A 分面不变）。
    #[tokio::test]
    async fn operator_gate_identity_aware() {
        let (srv, lt, _dir) = server().await;
        // 三条本人行：edit/deprecate 各一（提案单开互斥，一目标一行）；
        // feedback 不产提案，独立行保持清晰
        let edit_row = seed(&lt, "personal:bob", "m78 本人 edit 目标行。").await;
        let dep_row = seed(&lt, "personal:bob", "m78 本人 deprecate 目标行。").await;
        let fb_row = seed(&lt, "personal:bob", "m78 本人 feedback 目标行。").await;
        let alice_row = seed(&lt, "personal:alice", "m78 他人目标行。").await;
        let bob = id("bob", false);

        // edit：本人库提案落行（F-1——M78 前此处 "outside operator scope"）
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: edit_row.id.clone(),
                    body: Some("m78 身份感知修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending");
        assert_eq!(prop.sources, vec![format!("lt:edit:{}", edit_row.id)]);
        // M80：actor 身份联动——非超管会话的提案 actor = 会话用户名
        //（审计可追；库行回查取真实落值非 DTO 投影）
        let row = lt.get(&prop.id).await.unwrap().expect("提案行落库");
        assert_eq!(row.body, "m78 身份感知修正正文。");
        // actor 不在 MemoryDto 面——经 events 流断言（提案落 user 无事件，
        // 以 feedback 事件 actor 断言联动；此处先锁提案行为面）

        // deprecate：本人库提案落行（lt:deprecate: 指针）
        let prop = srv
            .memory_deprecate(
                Parameters(MemoryDeprecateParams {
                    id: dep_row.id.clone(),
                    reason: "m78 身份感知废弃理由。".into(),
                }),
                bob.clone(),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending");
        assert_eq!(prop.sources, vec![format!("lt:deprecate:{}", dep_row.id)]);

        // feedback：本人库反馈落 events
        srv.memory_feedback(
            Parameters(MemoryFeedbackParams {
                memory_id: fb_row.id.clone(),
                signal: "adopted".into(),
                query: Some("m78 身份感知查询".into()),
            }),
            bob.clone(),
        )
        .await
        .unwrap();
        let events = lt.store.list_recent_events(10).await.unwrap();
        assert!(
            events.iter().any(|e| e.1 == "memory.feedback"),
            "反馈信号落 events：{events:?}"
        );

        // 他人库三工具全拒（M76 A 分面行级门——身份钳制文案不变）
        assert_clamped(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: alice_row.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                bob.clone(),
            )
            .await,
            "memory_edit 他人目标",
        );
        assert_clamped(
            srv.memory_deprecate(
                Parameters(MemoryDeprecateParams {
                    id: alice_row.id.clone(),
                    reason: "越权废弃。".into(),
                }),
                bob.clone(),
            )
            .await,
            "memory_deprecate 他人目标",
        );
        assert_clamped(
            srv.memory_feedback(
                Parameters(MemoryFeedbackParams {
                    memory_id: alice_row.id.clone(),
                    signal: "adopted".into(),
                    query: None,
                }),
                bob,
            )
            .await,
            "memory_feedback 他人目标",
        );
    }

    /// 现状锚（R-M78-4 零漂移）：无身份（None）与超管仍按配置 owner
    /// （"default"）域判——配置域内 personal:default 提案 ✓；域外
    /// personal:bob 拒（配置门原样 "outside operator scope"）。超管只免
    /// 身份钳制面（行级门不触发直过），operator 门语义与 None 同（不传
    /// operator——R-M78-3 超管 → None）。
    #[tokio::test]
    async fn operator_gate_none_and_super_config_owner_unchanged() {
        let (srv, lt, _dir) = server().await;
        // 配置域两条（None/超管各一——提案单开互斥）+ 域外一条（拒绝不
        // 落提案，两臂共用）
        let none_row = seed(&lt, "personal:default", "m78 配置域 None 臂目标行。").await;
        let super_row = seed(&lt, "personal:default", "m78 配置域超管臂目标行。").await;
        let bob_row = seed(&lt, "personal:bob", "m78 域外目标行。").await;

        // 无身份：配置域内 ✓（现状）；域外拒（配置门原样）
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: none_row.id.clone(),
                    body: Some("配置域修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                IdentityPart(None),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending", "无身份配置域提案现状可用");
        assert_operator_refused(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: bob_row.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                IdentityPart(None),
            )
            .await,
            "无身份域外目标",
        );

        // 超管：身份面自由（不经行级钳制），配置 owner 门语义同 None
        let prop = srv
            .memory_edit(
                Parameters(MemoryEditParams {
                    id: super_row.id.clone(),
                    body: Some("超管配置域修正正文。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                id("root", true),
            )
            .await
            .unwrap()
            .0;
        assert_eq!(prop.status, "pending", "超管配置域提案现状可用");
        assert_operator_refused(
            srv.memory_edit(
                Parameters(MemoryEditParams {
                    id: bob_row.id.clone(),
                    body: Some("越权修正。".into()),
                    title: None,
                    tags: None,
                    confidence: None,
                }),
                id("root", true),
            )
            .await,
            "超管域外目标（配置门原样）",
        );
    }
}

/// M92：skill 面身份钳制 + TTL 镜像语义（M76 A/B 分面同款口径在
/// skill_list/skill_read 两新工具上的接线锁）。
#[cfg(test)]
mod m92_skill_clamp_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_core::Lingtai;
    use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造 active procedural 行（种子不经被测工具面——被测对象是
    /// 工具层钳制与投影，种子走 `lt.add` 单一路径；m76 同款口径）。
    async fn seed_proc(lt: &Lingtai, scope: &str, body: &str, expires_at: Option<&str>) -> Memory {
        lt.add(NewMemory {
            type_: MemoryType::Procedural,
            scope: scope.to_string(),
            title: None,
            body: body.to_string(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: expires_at.map(String::from),
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap()
    }

    fn list_params(scope: Option<&str>) -> Parameters<SkillListParams> {
        Parameters(SkillListParams {
            limit: None,
            scope: scope.map(Into::into),
        })
    }

    fn read_params(name: &str) -> Parameters<SkillReadParams> {
        Parameters(SkillReadParams { name: name.into() })
    }

    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// 钳制 1（memory_search 同款双径在 skill_list 的接线）：非超管缺省 →
    /// 回填本人库（目录恰本人行）；显式越界（team/他人库）→ invalid_params。
    #[tokio::test]
    async fn skill_list_identity_clamps_scope() {
        let (srv, lt, _dir) = server().await;
        seed_proc(&lt, "personal:alice", "alice 的发布流程正文样例。", None).await;
        let bob_row = seed_proc(&lt, "personal:bob", "bob 的发布流程正文样例。", None).await;

        let bob = id("bob", false);
        assert_clamped(
            srv.skill_list(list_params(Some("team:eng")), bob.clone())
                .await,
            "team scope",
        );
        assert_clamped(
            srv.skill_list(list_params(Some("personal:alice")), bob.clone())
                .await,
            "他人 personal scope",
        );
        // 缺省 → 回填 personal:bob：目录恰 bob 本人一行（default_scope
        // 不回填——非超管会话的 default 不可信，M76 同裁定）
        let resp = srv.skill_list(list_params(None), bob).await.unwrap().0;
        assert_eq!(resp.skills.len(), 1, "目录恰本人行");
        assert_eq!(resp.skills[0].name, format!("lingtai-{}", bob_row.id));
        assert_eq!(resp.skills[0].scope, "personal:bob");
    }

    /// 钳制 2（B 分面同款在 skill_read 的接线）：非超管跨库行 →
    /// invalid_params；本人行 → ok（全前缀名直读成功）。
    #[tokio::test]
    async fn skill_read_identity_row_gate() {
        let (srv, lt, _dir) = server().await;
        let alice_row = seed_proc(&lt, "personal:alice", "alice 的部署流程正文样例。", None).await;
        let bob_row = seed_proc(&lt, "personal:bob", "bob 的部署流程正文样例。", None).await;

        assert_clamped(
            srv.skill_read(read_params(&alice_row.id), id("bob", false))
                .await,
            "跨库持有行",
        );
        let ok = srv
            .skill_read(
                read_params(&format!("lingtai-{}", bob_row.id)),
                id("bob", false),
            )
            .await
            .unwrap()
            .0
            .expect("本人行可读");
        assert_eq!(ok.name, format!("lingtai-{}", bob_row.id));
        assert!(
            ok.content
                .starts_with(&format!("---\nname: lingtai-{}", bob_row.id)),
            "content 是 SKILL.md 全文"
        );
    }

    /// TTL 镜像：过期 active procedural 行 skill_read → null（get 单条
    /// 直取不滤过期，本门与目录面缺省隐身〔R-M85-2〕互为镜像）。
    #[tokio::test]
    async fn skill_read_expired_row_is_null() {
        let (srv, lt, _dir) = server().await;
        let exp = seed_proc(
            &lt,
            "personal:default",
            "已过期的流程正文样例一条。",
            Some("2020-01-01T00:00:00Z"),
        )
        .await;
        let got = srv
            .skill_read(read_params(&exp.id), id("default", true))
            .await
            .unwrap()
            .0;
        assert!(got.is_none(), "过期行不是可用 skill → null");
    }

    // ---- 用户写入面自动审：DirectBackend 接线（governance auto_approve）----

    /// DirectBackend 注入 policy 后 add 走自动审：过阈值（additive
    /// confidence 键）→ Active + memories.approved（actor=auto）；对照臂
    /// with_defaults（无策略）→ 恒 pending 零漂移（confidence 0.99 也不批）。
    #[tokio::test]
    async fn direct_backend_add_applies_auto_review_policy() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
        let backend = DirectBackend::new(
            lt.clone(),
            "personal:hjx",
            "hjx",
            Some(lingtai_core::AutoReviewPolicy {
                min_confidence: 0.4,
                conflict_floor: None,
            }),
        );
        let req = MemoryAddRequest {
            type_: "semantic".into(),
            body: "直连面自动批过阈值的记忆正文样本".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
            confidence: Some(0.9),
            expires_at: None,
            trigger_at: None,
        };
        let m = backend.add(req).await.unwrap();
        assert_eq!(m.status, "active", "注入策略后过阈值自动批");
        let evs = lt
            .store
            .list_events_by_kind("memories.approved", 10)
            .await
            .unwrap();
        assert_eq!(evs.len(), 1, "approved 审计恰一条");
        assert_eq!(evs[0].actor, "auto");

        // 对照臂：with_defaults（无策略）→ 恒 pending 零漂移
        let lt2 = Arc::new(Lingtai::open_with_dims(&dir.path().join("b"), 2).unwrap());
        let backend2 = DirectBackend::with_defaults(lt2.clone());
        let req2 = MemoryAddRequest {
            type_: "semantic".into(),
            body: "无策略构造恒留待审的对照正文样本".into(),
            title: None,
            scope: None,
            tags: vec![],
            sources: vec![],
            confidence: Some(0.99),
            expires_at: None,
            trigger_at: None,
        };
        let m2 = backend2.add(req2).await.unwrap();
        assert_eq!(m2.status, "pending", "无策略零漂移");
        let added = lt2
            .store
            .list_events_by_kind("memories.added", 10)
            .await
            .unwrap();
        assert_eq!(added.len(), 1, "无策略落 added 介入信号");
    }
}

/// M92：skill 目录行渲染（hooks 会话注入的目录面——与 SKILL.md
/// frontmatter 同源的 name+description 对，每行一条）。
#[cfg(test)]
mod m92_skill_catalog_tests {
    use super::*;

    fn dto(id: &str, title: Option<&str>, body: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: "procedural".into(),
            scope: "personal:default".into(),
            title: title.map(String::from),
            body: body.into(),
            confidence: 0.8,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-11-29T00:00:00Z".into(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    #[test]
    fn skill_catalog_lines_are_name_description_pairs() {
        let cat = render_skill_catalog(&[
            dto("01a", Some("发布流程"), "发布前跑 export 校验"),
            dto("01b", None, "部署前先备份再迁移数据"),
        ]);
        let lines: Vec<&str> = cat.lines().collect();
        assert_eq!(lines.len(), 2, "每条 skill 一行：{cat:?}");
        assert!(
            lines[0].starts_with("lingtai-01a："),
            "行首是 skill name：{lines:?}"
        );
        assert!(lines[0].contains("发布流程"), "title 优先为 description 源");
        assert!(lines[1].starts_with("lingtai-01b："));
        assert!(lines[1].contains("部署前先备份"), "body 首行兜底");
        assert!(!cat.ends_with('\n'), "末行不带换行（index 原文契约同款）");
    }

    #[test]
    fn skill_catalog_empty_is_empty_string() {
        assert_eq!(render_skill_catalog(&[]), "");
    }
}

/// M96 T7：到期目录行渲染（hooks 会话注入的目录面——body 首行 + due
/// 时间戳，每条一行；与 [`render_skill_catalog`] 同文件同风格的消费面
/// 渲染单源）。
#[cfg(test)]
mod m96_due_catalog_tests {
    use super::*;

    fn due_dto(id: &str, body: &str, trigger_at: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: "semantic".into(),
            scope: "personal:default".into(),
            title: Some("标题不进到期目录".into()),
            body: body.into(),
            confidence: 0.6,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-12-01T00:00:00Z".into(),
            expires_at: None,
            trigger_at: Some(trigger_at.into()),
            fired_at: Some("2026-12-02T00:00:00Z".into()),
        }
    }

    /// ①渲染格式（brief Step 1）：每条一行
    /// `lingtai-<id>：<body 首行>（due <trigger_at>）`——body 首行（spec
    /// §六原文，与 skill 目录的 title 优先不同）、多行 body 截首行、
    /// 行序保持输入序；末行不带换行（index 视图原文契约同款）。
    #[test]
    fn due_catalog_lines_are_body_head_with_due_stamp() {
        let cat = render_due_catalog(&[
            due_dto(
                "01a",
                "十二月五号和小王复盘项目\n第二行不进目录",
                "2026-12-05T00:00:00.000000000Z",
            ),
            due_dto("01b", "归还图书馆的书", "2026-12-01T00:00:00.000000000Z"),
        ]);
        let lines: Vec<&str> = cat.lines().collect();
        assert_eq!(lines.len(), 2, "每条提醒一行：{cat:?}");
        assert_eq!(
            lines[0], "lingtai-01a：十二月五号和小王复盘项目（due 2026-12-05T00:00:00.000000000Z）",
            "行形态 = name：body 首行（due trigger_at）：{lines:?}"
        );
        assert_eq!(
            lines[1], "lingtai-01b：归还图书馆的书（due 2026-12-01T00:00:00.000000000Z）",
            "行序保持输入序"
        );
        assert!(!cat.ends_with('\n'), "末行不带换行（index 原文契约同款）");
        // 多行 body 截首行：第二行不得泄入
        assert!(!cat.contains("第二行"), "多行 body 截首行：{cat:?}");
        // title 不进到期目录（spec §六：body 首行——与 skill 目录 title
        // 优先的口径差异）
        assert!(!cat.contains("标题不进到期目录"), "title 不参与：{cat:?}");
    }

    /// ②空 Vec → 空串（hook 契约零噪音——`[ -n "$due_list" ]` 门恒关）。
    #[test]
    fn due_catalog_empty_is_empty_string() {
        assert_eq!(render_due_catalog(&[]), "");
    }
}

/// M96 T5：reminder_ack 身份钳制 + 事件 actor 联动（M76 A 分面行级门 +
/// M78 operator 门 / M80 actor 联动在第十一件工具上的接线锁——直调
/// 工具方法消费面，形态同 [`m76_direct_clamp_tests`]：wire 真分发无
/// HTTP 塔层恒无身份，在场臂经 IdentityPart 手工构造）。
#[cfg(test)]
mod m96_reminder_ack_tests {
    use super::*;
    use crate::direct::DirectBackend;
    use lingtai_core::Lingtai;
    use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
    use rmcp::model::ErrorCode;
    use std::sync::Arc;

    fn id(user: &str, is_super: bool) -> IdentityPart {
        IdentityPart(Some(MemIdentity {
            user: user.into(),
            is_super,
        }))
    }

    /// 装配（缺省形态——配置 owner="default"，serve 未配 `[dream]
    /// default_user` 的部署恒等形态；m76/m78 同款）。
    async fn server() -> (MemServer, Arc<Lingtai>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let srv = MemServer::new(
            Arc::new(DirectBackend::with_defaults(lt.clone())),
            "personal:default",
        );
        (srv, lt, dir)
    }

    /// 底账直造挂账 active 行 + fire（fired_at 落账——消费确认的观察
    /// 前提；种子不经被测工具面）。
    async fn seed_due_fired(lt: &Lingtai, scope: &str, body: &str) -> Memory {
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: None,
                body: body.into(),
                confidence: 0.6,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: Some("2020-01-01T00:00:00Z".into()),
                fired_at: None,
            })
            .await
            .unwrap();
        lt.store
            .fire_due_triggers(
                std::slice::from_ref(&m.id),
                &chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            )
            .await
            .unwrap();
        m
    }

    fn ack_params(id: &str) -> Parameters<ReminderAckParams> {
        Parameters(ReminderAckParams { id: id.into() })
    }

    /// 越界拒绝断言共用（m76 同款形态）：invalid_params + 「身份钳制」文案。
    fn assert_clamped<T>(res: Result<T, ErrorData>, ctx: &str) {
        let err = res
            .err()
            .unwrap_or_else(|| panic!("{ctx} 须被身份钳制拒绝"));
        assert_eq!(
            err.code,
            ErrorCode::INVALID_PARAMS,
            "{ctx} 须 invalid_params"
        );
        assert!(
            err.message.contains("身份钳制"),
            "{ctx} 文案：{}",
            err.message
        );
    }

    /// ⑤ owner 钳制 + ack 事件 actor 联动（R-M96-T4b 核心）：非超管 bob
    /// 本人库 ack → 归零 + memory.ack 事件 actor=bob（「谁 ack 的」审计
    /// 可辨——不再是恒系统常量）；他人库 → invalid_params 身份钳制（行
    /// 不动 fail-closed）；fire 事件 actor 恒 "prospective"（系统行为
    /// ——与 ack 的人机确认口径分流，不随联动漂移）。
    #[tokio::test]
    async fn reminder_ack_clamps_owner_and_links_actor() {
        let (srv, lt, _dir) = server().await;
        let alice_row = seed_due_fired(&lt, "personal:alice", "alice 的到期事项正文。").await;
        let bob_row = seed_due_fired(&lt, "personal:bob", "bob 的到期事项正文。").await;
        let bob = id("bob", false);

        // 他人库 → 拒（行不动——fail-closed）
        assert_clamped(
            srv.reminder_ack(ack_params(&alice_row.id), bob.clone())
                .await,
            "reminder_ack 他人目标",
        );
        let row = lt.get(&alice_row.id).await.unwrap().unwrap();
        assert!(
            row.trigger_at.is_some() && row.fired_at.is_some(),
            "被拒面不得动行"
        );

        // 本人库 → 归零 + 事件 actor=会话用户名（M80 联动同款）
        let resp = srv
            .reminder_ack(ack_params(&bob_row.id), bob)
            .await
            .unwrap()
            .0;
        assert_eq!(resp.acked, 1, "本人库归零一行");
        let row = lt.get(&bob_row.id).await.unwrap().unwrap();
        assert!(row.trigger_at.is_none() && row.fired_at.is_none());
        let acks = lt
            .store
            .list_events_by_kind(lingtai_core::backend::MEMORY_ACK_EVENT_KIND, 10)
            .await
            .unwrap();
        assert_eq!(acks.len(), 1, "memory.ack 事件恰一条");
        assert_eq!(
            acks[0].actor, "bob",
            "ack 事件 actor = 会话用户名（谁 ack 的可辨，R-M96-T4b）"
        );
        // fire 事件 actor 恒系统常量（两条种子行各 fire 一次）
        let dues = lt
            .store
            .list_events_by_kind(lingtai_core::backend::MEMORY_DUE_EVENT_KIND, 10)
            .await
            .unwrap();
        assert_eq!(dues.len(), 2);
        assert!(
            dues.iter().all(|e| e.actor == "prospective"),
            "fire actor 恒 prospective（系统行为，不随 ack 联动漂移）"
        );
    }

    /// 现状锚（M78 operator 门语义同款）：无身份/超管走配置 owner
    /// （"default"）域判——配置域内可用（actor "agent" 缺省）；域外拒
    /// "outside operator scope"（超管只免身份钳制面，配置门原样）。
    #[tokio::test]
    async fn reminder_ack_none_and_super_config_owner_domain() {
        let (srv, lt, _dir) = server().await;
        let mine = seed_due_fired(&lt, "personal:default", "配置域内的到期事项正文。").await;
        let other = seed_due_fired(&lt, "personal:bob", "配置域外的到期事项正文。").await;

        // 无身份：配置域内可用（现状零漂移锚——actor 缺省 "agent"）
        let resp = srv
            .reminder_ack(ack_params(&mine.id), IdentityPart(None))
            .await
            .unwrap()
            .0;
        assert_eq!(resp.acked, 1, "无身份配置域内可用");
        let acks = lt
            .store
            .list_events_by_kind(lingtai_core::backend::MEMORY_ACK_EVENT_KIND, 10)
            .await
            .unwrap();
        assert_eq!(acks.len(), 1);
        assert_eq!(acks[0].actor, "agent", "无身份缺省 agent");

        // 超管：身份面自由（不经行级钳制），配置 owner 门语义同 None——
        // 域外行拒（配置门原样 "outside operator scope"）
        let err = srv
            .reminder_ack(ack_params(&other.id), id("root", true))
            .await
            .err()
            .expect("超管域外目标须被配置 owner 门拒");
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
        assert!(
            err.message.contains("outside operator scope"),
            "配置门原样: {}",
            err.message
        );
        // 被拒面行不动
        let row = lt.get(&other.id).await.unwrap().unwrap();
        assert!(row.trigger_at.is_some(), "域外行不动");
    }
}
