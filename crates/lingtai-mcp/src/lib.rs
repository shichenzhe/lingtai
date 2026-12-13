//! lingtai-mcp：`MemoryBackend` 后端契约 + MCP 工具服务器（rmcp）。
//!
//! - [`MemoryBackend`] 是跨边界记忆契约：`DirectBackend`（direct.rs）直连 lingtai-memory 的 Lingtai 门面；
//!   `RestBackend`（rest.rs）基于同一 trait 走 lingtai-server 的 HTTP API。
//! - [`MemServer`] 用 rmcp 把十四个固定工具（`memory_search`/`memory_get`/
//!   `memory_add`/`session_capture`/`source_view`——第五件，spec §A4-2；
//!   `memory_edit`/`memory_deprecate`——提案两件；`memory_feedback`——
//!   检索反馈信号；`reminder_ack`——到期提醒消费确认，第十一件；
//!   `handoff_list`/`handoff_get`/`handoff_accept`——交接单三件，经
//!   `MemServer::all_tools` 并入路由）
//!   暴露为 MCP 工具；
//!   工具名与参数名是跨任务契约，禁止变更。
//! - 工具错误一律返回 `Err`（JSON-RPC error），不允许 panic；输入反序列化失败由
//!   rmcp 层转 `invalid_params`。
//! - 工具层身份贯穿：[`IdentityPart`] 容缺提取（无身份=现状自由）、
//!   [`resolve_scope`] 钳制单点（非超管 scope 恒 `personal:<sub>`）。

pub mod direct;
pub mod extract;
mod handoffs;
pub mod judge;
pub mod rest;

pub use direct::{DirectBackend, capture_event};
pub use extract::{AddExtractor, ExtractCfg, ExtractedFact};
pub(crate) use handoffs::{HANDOFF_ACTIVE, handoff_visible};
pub use handoffs::{
    HandoffAcceptOutcome, HandoffBase, HandoffBrief, HandoffDetail, HandoffListResponse,
};
pub use judge::{ConfidenceJudge, DEFAULT_ADD_CONFIDENCE, JudgeInput, LlmConfidenceJudge};
mod skill_render;
mod source_view;
mod subscription;
pub use rest::{RestBackend, SearchError, auth_headers};

use rmcp::handler::server::common::{AsRequestContext, FromContextPart};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ErrorCode, ErrorData, GetSkillRequestParams,
    GetSkillResult, Implementation, ListResourcesResult, ListSkillsResult, PaginatedRequestParams,
    ProtocolVersion, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ServerCapabilities, ServerConfig, Skill, SkillFrontmatter, SkillResource,
    SkillResources,
};
use rmcp::service::{RequestContext, RoleServer, SubscriptionContext};
use rmcp::{Json, ServerHandler, tool, tool_handler, tool_router};

use lingtai_store::backend::Event;
use lingtai_types::model::ProposalPatch;
pub use source_view::{MemoryBrief, SourceEntry, SourceViewResponse};
pub(crate) use source_view::{
    NOTE_ENDPOINT_404, NOTE_MEMORY_MISSING, NOTE_MISSING, has_drilldown_pointer, memory_pointer_id,
    non_personal_note, owner_of_scope,
};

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
    /// 业务发生时间（RFC3339 UTC 归一串）——这条记忆所述的事发生或被得知的
    /// 时刻；库里缺值的行回落创建时刻。**恒在**（不 skip）：Agent 靠它回答「这件事
    /// 什么时候发生」；旧版 wire 缺键时反序列化回空串。
    #[serde(default)]
    pub occurred_at: String,
    /// 记忆级 TTL 过期时刻（RFC3339 UTC 归一串）——
    /// **仅带 TTL 的行序列化该键**（skip None：既有 wire 形状零漂移，
    /// 永续行不带 `expires_at: null`）。读面动态隐身：过期
    /// 行从检索/列表缺省隐身，get 单条带字段直取。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub expires_at: Option<String>,
    /// 到期触发时刻（RFC3339 UTC 归一串）——
    /// **仅挂账行序列化该键**（skip None：既有 wire 形状零漂移，普通
    /// 记忆不带 `trigger_at: null`）。与 `expires_at` 成对呈现「何时
    /// 到期」；ack 归零后两键同时缺席（行普通记忆化）。写面请求键同位
    /// （[`MemoryAddRequest::trigger_at`]），本键是读回投影。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub trigger_at: Option<String>,
    /// 触发记账时刻（fire 落账——一次性去重键
    /// 的读面呈现）：已触发未 ack 行携带；写入面恒 None（wire 不暴露
    /// ——fire 由存储层扫描循环独占落账，[`MemoryAddRequest`] 无此键）。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fired_at: Option<String>,
    /// 提案行标注（批 15b A4b——**仅提案行序列化**，普通行两键缺席
    /// 零漂移）：`"edit"` / `"deprecate"`，派生自 sources 指针前缀
    /// （[`lingtai_types::model::proposal_kind_of`] 单点）。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub proposal_kind: Option<String>,
    /// 提案目标记忆 id（与 `proposal_kind` 成对呈现——review 面渲染
    /// "批准将改写目标 #<id>"）。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub proposal_target: Option<String>,
    /// 写入面原子化抽取结果（M102 R4-D1——**仅抽取触发的 add 响应
    /// 序列化**）：本次拆分落库的全部行 id（含响应体本行 = 首条）；
    /// 未触发 = None = wire 形状零漂移（direct/rest 两形态同 schema）。
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub extracted_ids: Option<Vec<String>>,
}

// ---- skill 投影渲染：本体在 skill_render.rs（四消费通道逐字节同源的单点）----

pub use skill_render::{
    render_due_catalog, render_skill_catalog, render_skill_md, skill_description, skill_headline,
};
pub(crate) use skill_render::{skill_name_to_id, skill_row_expired};

// ---- （spec 2026-11-24 实体图谱）memory_search 的 graph_hits 块 ----

/// graph_hits 单条（spec §2.3）：实体锚定子图线性化的有向
/// 三元组行 + 溯源。wire 五键（snake_case，与 core
/// [`lingtai_graph::GraphHit`] 同名投影）：`src_name → predicate →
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

impl From<&lingtai_graph::GraphHit> for GraphHitDto {
    fn from(h: &lingtai_graph::GraphHit) -> Self {
        Self {
            src_name: h.src_name.clone(),
            predicate: h.predicate.clone(),
            dst_name: h.dst_name.clone(),
            source_memory_id: h.source_memory_id.clone(),
            src_status: h.src_status.clone(),
        }
    }
}

/// `memory_search` 响应包络：`{hits: [...], graph_hits?}`。
/// `graph_hits` 为 **additive 键**——`[dream.entity_graph]` disabled /
/// scope 无锚（team/project/前缀星/无 scope）/ 实体无匹配时空集，
/// 键缺席（`skip_serializing_if`）；`hits` 条目形状与排序不变。
/// **包络演进注记**：此前本工具结构化输出是裸 `Vec<MemoryDto>`
/// 数组；数组顶层无法 additive 挂键，经包络对象化（工具名/参数名/
/// hits 条目形状不动）——数组索引式旧消费者需按
/// `.hits` 适配。
/// （spec 2026-11-29 §1.2）扩第三键 `transcript_hits?`：transcripts
/// 段检索通道的独立上下文块（原文证据层——与 `hits` 提炼层并列分层
/// 排序，不融合不重排；`[search] transcript_enabled` 缺省关 →
/// 恒空键缺席——additive 先例延续）。
#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct MemorySearchResponse {
    /// 检索命中（至多 20 条，形状/排序与此前逐项一致）。
    pub hits: Vec<MemoryDto>,
    /// 实体图谱独立上下文块（空集 → 键缺席；见类型注）。
    ///
    /// **Option 形态是 schema requiredness 语义**：
    /// rmcp 0.6.4 从返回类型自动生成 tools/list 的 `outputSchema`，
    /// schemars 对非 Option 字段一律标 required——`skip_serializing_if`
    /// 不影响 schema。非 Option 时 disabled/无匹配/无锚态的实例是
    /// `{"hits":[...]}`（无 graph_hits 键）而 schema 声明 required，
    /// 严格做 structuredContent schema 校验的 MCP 客户端会在缺省部署
    /// 的每次 memory_search 上判违例。`Option`（+ `default`）即标非
    /// required；实例面 None 与空集路径同语义（内部逻辑零变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_hits: Option<Vec<GraphHitDto>>,
    /// transcripts 段检索独立上下文块（空集/关 → 键缺席）。
    /// Option 形态同 `graph_hits`——outputSchema 非 required 声明 +
    /// 实例键缺席两态一致（review Med 先例）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_hits: Option<Vec<TranscriptHitDto>>,
    /// 检索低置信元信号（spec 2026-12-08-confidence-hint）：confident →
    /// 键缺席；Option 形态同 graph_hits（outputSchema 非 required）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieval: Option<lingtai_search::engine::LowConfidenceHint>,
}

// ---- （spec 2026-11-29 §1.2/§1.3）memory_search 的 transcript_hits 块 ----

/// transcript 通道命中的 wire 投影：检索单位 = ingest 段
/// （`-wNNN`）；`at` = 事件时间 RFC3339 原值；**`snippet` =
/// 渲染产物**（框架标签 `<past_conversation index>` + 自然日期前缀 +
/// 相对表达标注——[`lingtai_search::timeannot`] 单点，spec §1.3-2「渲染面
/// 统一走 timeannot」），`at`/`session_id` 等结构化字段保留原值（消费方
/// 自选）。`adjacent`= 同会话 ±w 邻段的同款投影（渲染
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
    /// 裸正文——[`TranscriptRender`] 模式分派）。
    pub snippet: String,
    /// 邻段（T5 填充；空 → 键缺席）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adjacent: Vec<TranscriptHitDto>,
}

/// core [`TranscriptHit`] 集 → [`TranscriptHitDto`] 渲染转换：
/// snippet = [`lingtai_search::timeannot::TranscriptRender::render`] 产物
/// （`index` 取 1 起序号——消费方按序引用；**按
/// `render` 模式分派**：full = 三件套〔框架标签 + 日期前缀 + 相对标注，
/// 缺省零漂移〕/ plain = 裸 snippet 三剥——消融跑数分离渲染增益）；
/// `now` = 相对表达解析锚（调用方取请求时刻，plain 臂不消费）。REST
/// `/api/search` 与 MCP direct 两面共用本口（rest 面中继 serve 已渲染
/// 键，不走本口）。递归投影 `adjacent`（一层：邻段不再嵌套
/// ——core 侧已封口；渲染 `index` 沿所属主段序号，同槽补充轮次不占
/// 新序）。
pub fn transcript_hit_dtos(
    hits: &[lingtai_search::engine::TranscriptHit],
    now: chrono::DateTime<chrono::Utc>,
    render: lingtai_search::timeannot::TranscriptRender,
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
    /// **已忽略**（保留键兼容既有调用方）：写入面的置信度不采信客户端
    /// 自报值——由服务端判定器给分，无判定器取缺省 0.5（见
    /// [`crate::judge`]）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f64>,
    /// （spec §三）可选到期触发时刻（RFC3339）——
    /// additive 键（不传 = 普通记忆，既有行为零漂移）。落库前归一
    /// （`Lingtai::add` 单点，非法形态 400/Invalid fail-fast 不静默落
    /// 普通记忆）；**不校验必须未来**——过去时间合法 = 立即触发。
    /// **skip None**：请求 wire 不带 null 键（confidence 同款——rest
    /// 网关精确 mock 匹配零漂移）。fired_at 不进 wire（fire 由存储层
    /// 扫描循环独占落账）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_at: Option<String>,
    /// 记忆级 TTL 的可选绝对过期时刻（RFC3339）——
    /// additive 键（不传 = 既有行为零漂移 = 永续）。落库前归一（非法
    /// 形态 400/Invalid）。**skip None**：请求 wire 不带 null 键——与
    /// 既有 wire 形态逐字节一致（rest 网关精确 mock 匹配回归锁定）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// 业务发生时间（RFC3339）——这条记忆所述的事发生或被得知的时刻。
    /// additive 键（不传 = 缺省：取创建时刻）。落库前归一（`Lingtai::add`
    /// 单点，非法形态 400/Invalid）。**skip None**：请求 wire 不带 null 键。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_at: Option<String>,
}

/// 采集事件（`session_capture` 工具与 `MemoryBackend::capture` 的入参契约）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionCaptureEvent {
    pub kind: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// `memory_get` 的响应形态（spec §A4-3，additive）：全量
/// [`MemoryDto`] 键 flatten 原样 + `sources_readable`（存在可下钻指针
/// ——`lt:t:` 或 `lt:e:` 任一在场 → true（两类）——Agent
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
    /// 全文检索（返回 [`MemorySearchResponse`] 包络：`hits` +
    /// additive `graph_hits` 块——direct 面经
    /// [`Lingtai::search_graph_hits`] 现算，rest 面中继 REST `/api/search`
    /// 的同名键；disabled / 无锚 / 无匹配 → 空集，键缺席）。
    async fn search(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
    ) -> anyhow::Result<MemorySearchResponse>;
    /// （控制器裁定「双改写调用收口」）身份感知检索：`owner`
    /// 为工具层身份产物——`Some(会话用户名)` = transcript 通道的检索
    /// owner 锚（与 REST 面 guard.user() 口径一致；非超管即本人段域，
    /// 超管取会话用户名——写面 capture_with_owner 的 None-超管回落是
    /// 写归属零漂移约束，读面新通道无此约束、以两面对齐优先）；
    /// `None` = 无身份（direct 面回落配置 trusted-operator / rest 面由
    /// serve 按 token 解析——rest 实现显式委托 [`MemoryBackend::search`]，
    /// 身份在服务端解析本面无额外动作）。`since`/`until`（M99）：
    /// raw RFC3339 串透传（与 REST `/api/search` 同名参数同语义——
    /// 发生时间闭区间（缺值回落 `created_at`）；均 None = 不过滤零漂移）——direct 面
    /// [`lingtai_types::query::TimeRange::parse_opt`] 归一（非法 → invalid_params），rest 面
    /// append 到 query 串由 serve 端校验（错误语义两形态同源）。
    /// 批 11 起 trait 方法零缺省实现
    /// （spec §5.2——编译期强制两形态覆盖）。
    async fn search_as(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
        owner: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
    ) -> anyhow::Result<MemorySearchResponse>;
    async fn get(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>;
    /// skill 目录面：active procedural 记忆专属列表——skill_list
    /// 工具的后端契约。语义固化（type=procedural + status=active + TTL
    /// 过期行隐身〔读面口径〕+ offset=0），不做 generic list 防
    /// 参数面扩散；limit 钳制在工具面。scope 段语法（含尾星前缀）由实现
    /// 透传存储层。direct 面走 core `list_memories_ranged`（serve REST
    /// 列表同口径），rest 面中继既有 `GET /api/memories?type=procedural
    /// &status=active`（零新 REST 面）。
    async fn list_skills(&self, scope: Option<&str>, limit: u32) -> anyhow::Result<Vec<MemoryDto>>;
    /// （spec §六）到期目录面：已触发未 ack 的提醒行列表——
    /// `fired_at IS NOT NULL AND fired_at > now - window_secs AND
    /// trigger_at IS NOT NULL`（ack 双置 NULL 天然出局；缺省窗口语义由
    /// 调用方承担——CLI `--due-window-secs` 缺省 86400）。**消费面 =
    /// CLI `lingtai due`**（hooks session-start 第三段注入的
    /// 数据源，[`render_due_catalog`] 单源渲染）——`lingtai skills` 的
    /// `list_skills` 同范式（scope 段语法透传存储层，None = 无过滤全库
    /// ；可见性执法在 serve reader 门/行级视图——MCP 无 due 工具面
    /// 〔spec §六：reminder_ack 之外不加工具〕，本面无身份钳制接线）。
    /// direct 形态走 core `list_fired_triggers`（now 服务端墙钟，排序
    /// fired_at ASC 最老先呈现）；rest 形态中继 `GET /api/due`。批 11
    /// 起无缺省实现（spec §5.2——编译期强制两形态覆盖，未覆盖形态
    /// 编译期即失败）。
    async fn list_due(
        &self,
        scope: Option<&str>,
        window_secs: u64,
    ) -> anyhow::Result<Vec<MemoryDto>>;
    async fn add(&self, req: MemoryAddRequest) -> anyhow::Result<MemoryDto>;
    async fn capture(&self, ev: SessionCaptureEvent) -> anyhow::Result<()>;
    /// 身份感知 capture：`owner` 为工具层身份
    /// 钳制产物——`Some(sub)` = 非超管会话身份强制 transcript 归属
    /// （配置/客户端声明值被覆盖；审计记原值递延）；`None` =
    /// 现状缺省。rest 形态 owner 由 serve 端按呈递 token 解析（客户端
    /// 不可声明租户，铁则）——显式委托 [`MemoryBackend::capture`]
    /// 本面无额外动作。批 11 起 trait 方法零缺省实现（spec §5.2——
    /// 编译期强制两形态覆盖）。
    async fn capture_with_owner(
        &self,
        ev: SessionCaptureEvent,
        owner: Option<&str>,
    ) -> anyhow::Result<()>;
    /// （spec §A4-2；扩 lt:e:；扩 lt:promote:/lt:generalize:）
    /// 回溯记忆 sources 里的两类指针：`lt:t:` transcript 指针（两代指针
    /// 分径在 core/端点单点）与记忆指针族——`lt:e:` 簇指针 / `lt:promote:`
    /// L1 晋升件→个人库原件 / `lt:generalize:` L2 泛化件→项目库原件
    /// （三前缀；按 id 取关联记忆行，archived 亦可达
    /// ；不递归）；聚合 [`SourceViewResponse`]。记忆
    /// 不在场 → `Ok(None)`（与 [`MemoryBackend::get`] 的 404 → None 契约
    /// 一致）。
    /// 单指针**回溯基础设施失败**（传输错 / 5xx / 解码漂移 / direct 面
    /// 底账读失败）折 kind=error entry 不炸聚合；403 越权仍硬 Err、404 仍
    /// missing（二分 doctrine 不动）。
    async fn source(&self, id: &str) -> anyhow::Result<Option<SourceViewResponse>>;
    /// edit 提案：创建 pending 提案行（全内容快照），目标行不动
    /// ——批准经 REST/UI set_status 门面分支单点生效。
    async fn propose_edit(
        &self,
        target_id: &str,
        patch: ProposalPatch,
    ) -> anyhow::Result<MemoryDto>;
    /// deprecate 提案：reason 兼提案 body；批准后目标置 conflict。
    async fn propose_deprecate(&self, target_id: &str, reason: &str) -> anyhow::Result<MemoryDto>;
    /// 检索反馈信号：events additive 落库（agent 高频反馈源）。
    /// rank/source 为去偏溯源加性键（spec 2026-12-08-exposure-signals）。
    async fn feedback(
        &self,
        memory_id: &str,
        signal: &str,
        query: Option<&str>,
        rank: Option<u32>,
        source: Option<&str>,
    ) -> anyhow::Result<()>;
    /// 身份感知 edit 提案：`operator = Some(会话用户名)`
    /// = 非超管会话身份（owner 自查门按会话身份判——本人库可用，
    /// F-1 缺口闭合）；`None` = 配置 owner 现状。rest 形态显式委托
    /// [`MemoryBackend::propose_edit`]（rest 面治理由 serve 端
    /// reader/writer ACL 承担，本面无额外动作）；批 11 起 trait 方法零
    /// 缺省实现（spec §5.2——编译期强制两形态覆盖）。
    async fn propose_edit_as(
        &self,
        target_id: &str,
        patch: ProposalPatch,
        operator: Option<&str>,
    ) -> anyhow::Result<MemoryDto>;
    /// 身份感知 deprecate 提案：rest 形态显式委托
    /// [`MemoryBackend::propose_deprecate`]（治理在 serve 端——同
    /// [`Self::propose_edit_as`] 分工）；批 11 起 trait 方法零缺省实现。
    async fn propose_deprecate_as(
        &self,
        target_id: &str,
        reason: &str,
        operator: Option<&str>,
    ) -> anyhow::Result<MemoryDto>;
    /// 身份感知检索反馈：rest 形态显式委托
    /// [`MemoryBackend::feedback`]（治理与 actor 都在服务端——同
    /// [`Self::propose_edit_as`] 分工）；批 11 起 trait 方法零缺省实现。
    async fn feedback_as(
        &self,
        memory_id: &str,
        signal: &str,
        query: Option<&str>,
        rank: Option<u32>,
        source: Option<&str>,
        operator: Option<&str>,
    ) -> anyhow::Result<()>;
    /// （O-4 裁定）事件游标增量读：`after`（事件 ULID）之后的
    /// 增量（ASC 升序，webhook 投递面同一游标原语）；`None` = 从头。
    /// MCP 订阅 listen 循环（[`MemServer::listen`]）的数据面。返回
    /// `(rows, scan_cursor)` 二元组：`rows` = 行集，
    /// `scan_cursor` = **原始扫描位**（后端/路由实际扫到的批末 id——rest
    /// 形态下路由按 kind 过滤，rows 是过滤后幸存行而 scan 恒原始批尾，
    /// listen 据此越过白名单外区不钝滞；direct 形态 scan = rows 批尾，
    /// 与旧行为逐字节同）。批 11 起无缺省实现（spec §5.2——编译期
    /// 强制两形态覆盖，未覆盖形态编译期即失败）。
    async fn list_events_since(
        &self,
        after: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<(Vec<Event>, Option<String>)>;
    /// （spec §六）到期提醒消费确认：`trigger_at`/`fired_at` 双置
    /// NULL（行保留——普通记忆化，可检索，不再提醒）+ `memory.ack` 事件
    /// （payload `{memory_id}`；**actor = `operator.unwrap_or("agent")`**
    /// ——ack 是人机消费确认，事件 actor 记调用者身份，「谁
    /// ack 的」审计可辨；fire 的 actor 恒 `"prospective"` 系统常量，两
    /// 口径分流）。幂等：无 trigger 行（行在场）no-op 返回 0；**未知 id →
    /// Invalid not found**（对齐 [`Self::propose_deprecate`] 既有口径——
    /// 幂等 no-op 只对「行在场」成立，未知 id 是调用方错误）。`operator`
    /// 语义：`Some(会话身份)` = owner 门按会话身份判 +
    /// 事件 actor 记会话用户名；`None` = 配置 owner 现状 + actor
    /// `"agent"`。rest 形态忽略 operator（serve 端按呈递 token 解析身份
    /// ——治理与 actor 都在服务端，[`Self::feedback`] 中继同款分工）。
    /// 批 11 起无缺省实现（spec §5.2——编译期强制两形态覆盖）。
    async fn ack(&self, id: &str, operator: Option<&str>) -> anyhow::Result<u64>;
    /// 交接单目录（仅活跃单 pending / accepted，新单在前）。`me` / `is_super`
    /// 是工具层身份产物：无身份 = 信任态（direct 面取 `DEFAULT_OWNER`，与 REST
    /// 无鉴权分支同值、非配置 owner；同超管全量）；非超管按 user + direction 收窄。
    async fn handoff_list(
        &self,
        direction: &str,
        me: Option<&str>,
        is_super: bool,
    ) -> anyhow::Result<Vec<HandoffBrief>>;
    /// 交接单详情：不在场或对调用人不可见 → None（同义，不泄漏在场性）。
    async fn handoff_get(
        &self,
        id: &str,
        me: Option<&str>,
        is_super: bool,
    ) -> anyhow::Result<Option<HandoffDetail>>;
    /// 接手（仅受赠人）：已是 accepted → `already: true`（幂等，不落事件）；
    /// 不可见 → Invalid not found；非受赠人 / 状态机不允许 → Invalid。
    async fn handoff_accept(
        &self,
        id: &str,
        me: Option<&str>,
        is_super: bool,
    ) -> anyhow::Result<HandoffAcceptOutcome>;
}

/// anyhow 错误 → MCP 错误：core 的校验错误（CoreError::Invalid）映射为 invalid_params
/// （多为调用方输入问题），其余按 internal_error 透出消息。
pub(crate) fn err_data(e: anyhow::Error) -> ErrorData {
    match e.downcast_ref::<lingtai_types::model::CoreError>() {
        Some(lingtai_types::model::CoreError::Invalid(msg)) => {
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

/// 身份提取器：rmcp 无 Option<Extension<T>> 支持（Extension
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

/// scope 身份钳制：非超管身份下 scope 恒 personal:<sub>——
/// 显式传其他 scope（含缺省 default 非 personal 形态）→ Err（文案明确
/// 被拒值与钳制语义，不静默改写防语义欺骗）；超管/无身份 → 现状
/// requested.or(default) 自由。
///
/// 匹配规则：`== personal:<sub>` 精确，或 `starts_with("personal:<sub>:")`
/// ——三段 `personal:<sub>:<project>` 是本人项目库（项目打标同款
/// 分段；冒号终结前缀防近名用户误放，如 alice/alex）。第 17 臂（T1
/// 审查移交 info 1）：尾星通配——scope 段支持尾星前缀语法（
/// smoke_stdio 既有 `team:eng*` 用法），`personal:<sub>*` 是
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
        // 超管/无身份（None=自由）：现状自由——requested.or(default)
        _ => Ok(requested.unwrap_or_else(|| default_scope.to_string())),
    }
}

/// scope 是否本人库（行级门判定）：`personal:<sub>` 精确或
/// `personal:<sub>:` 前缀——与 [`resolve_scope`] 匹配规则同源（冒号终结
/// 前缀防 alice/alex 近名误放）。存储行 scope 是落库值不含尾星（星是
/// 查询段语法），故无第 17 臂。
fn scope_is_own(scope: &str, user: &str) -> bool {
    let own = format!("personal:{user}");
    scope == own || scope.starts_with(&format!("{own}:"))
}

/// 行级身份钳制：非超管身份下，按 id 直取类消费面的行 scope 须
/// 为本人库——memory_get/source_view 的**持有记忆行**（B/C 分面）、
/// memory_edit/memory_deprecate/memory_feedback 的**目标行**（A 分面）。越界 →
/// invalid_params「身份钳制」文案（与 [`resolve_scope`] 同口径——显式
/// 拒绝防语义欺骗）。team/project 等共享 scope 一并拒：v1 personal
/// 锁定（MCP 面 team ACL 递延，共享库读写走 REST 面
/// reader/writer 门）。超管/无身份 → Ok（现状自由）。
fn ensure_row_scope(identity: &IdentityPart, id: &str, scope: &str) -> Result<(), ErrorData> {
    if let Some(m) = identity.0.as_ref().filter(|m| !m.is_super)
        && !scope_is_own(scope, &m.user)
    {
        return Err(ErrorData::invalid_params(
            format!(
                "身份钳制：当前身份 {sub} 仅可访问 personal:{sub}，记忆 {id}（scope {scope}）不在可访问范围",
                sub = m.user
            ),
            None,
        ));
    }
    Ok(())
}

// ---- （spec 2026-11-30 §3.1-3.2）skills 供给面——SEP-2640 skills/list
// + skills/get + resources 读承载 SKILL.md。与 gen 落盘 / skill_read
// 工具构成**第三消费通道**，渲染单源 [`render_skill_md`] 逐字节同源。 ----

/// skills 供给面客户端上限（Claude Code 每 server 100 skills）。
const SKILL_SUPPLY_MAX: usize = 100;
/// SKILL.md 单文件字节上限（客户端扫描上限 100KB；超限跳过供给）。
const SKILL_MD_MAX_BYTES: usize = 100 * 1024;

/// skill URI（单源——list_skills/get_skill/list_resources/
/// read_resource 四方法与测试同构）：`skill://lingtai-<id>/SKILL.md`。
fn skill_uri(id: &str) -> String {
    format!("skill://lingtai-{id}/SKILL.md")
}

/// 事件 payload 的记忆 id 提取面：`memory_id` ∪
/// `target_id` ∪ `memory_ids[]`（复数数组逐个）——四 supply-relevant kind
/// 的真实 payload 键域全覆盖（键域以 core 落库点为准，宽容提取：缺键
/// 跳过、非串值不取）：
/// - `memories.approved`：`{memory_id, pipeline, reason}`（dream 六管道
///   生产者 encode/upgrade/profile/promote/audit/cross_check 自动批准落库）
/// - `memories.invalidated`：`{machine, session, memory_ids[], overflow}`
///   （rewrite 联动软失效批量，lingtai-memory `invalidate_transcript_memories`——数组形状唯一来源）
/// - `memory.edit_applied` / `memory.deprecate_applied`：`{proposal_id,
///   target_id, actor}`（提案批准单点 lingtai-memory `set_status` apply 分支——target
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

/// supply-relevant kind 判定单点：记忆变更四类——dream
/// 自动批准 / rewrite 联动失效 / 两提案 apply。常量单点在
/// `lingtai-memory::events`、core 路径可达（re-export）；serve 侧
/// events 路由 kind 白名单同集（两消费面 kind 域收敛）。
/// feedback 等非内容事件不入集（终审 Minor-4）。
fn is_supply_relevant_kind(kind: &str) -> bool {
    matches!(
        kind,
        lingtai_memory::events::EVENT_MEMORIES_APPROVED
            | lingtai_memory::events::EVENT_MEMORIES_INVALIDATED
            | lingtai_memory::events::EVENT_MEMORY_EDIT_APPLIED
            | lingtai_memory::events::EVENT_MEMORY_DEPRECATE_APPLIED
    )
}

impl MemServer {
    /// 供给查询：backend.list_skills 最新 200 窗口内全量（active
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

    /// 供给面 scope 钳制**单点**（T1 审查 Important-1 抽取——四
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

    /// RequestContext 上的身份提取——与既有 `FromContextPart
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

/// MCP 工具服务器：把 [`MemoryBackend`] 暴露为十四个固定工具（含
/// source_view；含提案两件 memory_edit/memory_deprecate；含
/// memory_feedback；含 skill 投影两件 skill_list/skill_read——
/// 授权扩展面；含 reminder_ack 到期提醒消费确认——第十一件；含交接单
/// 三件 handoff_list/handoff_get/handoff_accept——经 `all_tools` 并入
/// 路由）。
/// 默认 scope 由 `default_scope` 字段承担（memory_add 未传 scope 时在此回填）。
pub struct MemServer {
    pub backend: std::sync::Arc<dyn MemoryBackend>,
    pub default_scope: String,
    /// skills 供给开关——`true` 广告 skills/resources capability 并
    /// 供给 skills 面；`false` 关闭：不广告，四个供给方法答 method_not_found
    /// （企业自审场景）。缺省 `true`（全量投影）。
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

    /// 供给开关门（[`Self::list_skills`] 等四方法入口）：`skills_supply=false`
    /// 时统一答 method_not_found——capability 已不广告，没广告就不得
    /// 回答。rmcp 的 capability 门只认 skills/*，resources/* 靠这里。
    fn require_supply(on: bool, method: &'static str) -> Result<(), ErrorData> {
        if on {
            Ok(())
        } else {
            Err(ErrorData::new(ErrorCode::METHOD_NOT_FOUND, method, None))
        }
    }

    /// 目标/持有行身份预检（行级门共用）：非超管身份下先经
    /// backend 取行核 scope（[`ensure_row_scope`]）；行不在场 → 直过
    /// （not-found 语义由 backend 既有契约承担：get → None / 提案 →
    /// Invalid not found，身份面不重复不泄漏在场性）。超管/无身份零
    /// 后端调用直过（现状自由零漂移——非超管才有额外回表）。
    async fn ensure_identity_row(
        &self,
        identity: &IdentityPart,
        id: &str,
    ) -> Result<(), ErrorData> {
        if identity.0.as_ref().is_some_and(|m| !m.is_super)
            && let Some(row) = self.backend.get(id).await.map_err(err_data)?
        {
            ensure_row_scope(identity, id, &row.scope)?;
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
    /// 发生时间检索下界（occurred_at，缺值回落 created_at；RFC3339 **带时区**，闭区间）——省略
    /// = 不过滤；非法/无时区 = invalid_params（与 REST `/api/search`
    /// 同名参数同语义，两面对齐）。
    #[serde(default)]
    since: Option<String>,
    /// 发生时间检索上界（occurred_at，缺值回落 created_at；RFC3339 **带时区**，闭区间）——省略
    /// = 不过滤；非法/无时区 = invalid_params。
    #[serde(default)]
    until: Option<String>,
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
    /// 已忽略——置信度由服务端判定（配了模型则模型判定，否则取 0.5），
    /// 不要自报。保留此参数只为兼容旧调用方。
    #[serde(default)]
    confidence: Option<f64>,
    /// 记忆级 TTL 的可选绝对过期时刻（RFC3339）——
    /// additive 键（不传 = 永续，既有行为零漂移）；落库前归一（非法
    /// 形态 invalid_params）。
    #[serde(default)]
    expires_at: Option<String>,
    /// （spec §三）可选到期触发时刻（RFC3339）——additive 键
    /// （不传 = 普通记忆，既有行为零漂移）；落库前归一（`Lingtai::add`
    /// 单点，非法形态 invalid_params——fail-fast 不静默落普通记忆）。
    /// 过去时间合法 = 立即触发（不校验必须未来）。direct 形态经
    /// [`MemoryAddRequest::trigger_at`] 进 `Lingtai::add` 归一；rest 形态
    /// 纯透传键（serve 端归一）。
    #[serde(default)]
    trigger_at: Option<String>,
    /// When the remembered event happened, or when you learned it
    /// (RFC3339 with timezone). Set it whenever the user mentions a
    /// date or a resolvable relative time; omit for timeless facts (defaults to now).
    #[serde(default)]
    occurred_at: Option<String>,
}

/// memory_edit 入参：PATCH 式四字段全 Option，至少一项（工具层校验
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

/// memory_deprecate 入参：reason 必填（提案 body 兼审计 payload）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemoryDeprecateParams {
    id: String,
    reason: String,
}

/// memory_feedback 入参：signal 二元枚举；rank/source 为去偏溯源
/// 加性键（spec 2026-12-08-exposure-signals：rank = 该命中在检索结果的
/// 1 起序位；source = manual/agent/hook，agent 报反馈即为 "agent"）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemoryFeedbackParams {
    memory_id: String,
    signal: String,
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    rank: Option<u32>,
    #[serde(default)]
    source: Option<String>,
}

/// reminder_ack 入参（spec §六）：`{id: string}`——记忆 id
/// （memory_search / due 面来源）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ReminderAckParams {
    id: String,
}

/// skill_list 入参：limit 缺省 50（工具面钳 [1,200]）；scope
/// 可选过滤（非超管经 resolve_scope 钳制——memory_search 同款）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct SkillListParams {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    scope: Option<String>,
}

/// skill_read 入参：`lingtai-<id>` 全名或裸 id（两形态不分裂）。
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct SkillReadParams {
    name: String,
}

/// skill_list 目录条目：name+description 是 agentskills.io 路由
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

/// skill_list 响应：包络键 `skills`（数组顶不可 additive——
/// 教训同款先例）。
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct SkillListResponse {
    skills: Vec<SkillBrief>,
}

/// skill_read 响应：content 与 gen 落盘逐字节同源。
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

/// reminder_ack 响应（spec §六）：`{acked: n}`——归零行数；
/// `n = 0` = 幂等重放（无 trigger 行 / 重复 ack）。
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
struct ReminderAckResponse {
    acked: u64,
}

#[tool_router(router = tool_router)]
impl MemServer {
    /// 全文检索记忆（BM25 + 中文分词），至多 20 条，可按 type/scope
    /// 过滤；`since`/`until`（M99，可选 RFC3339 带时区）按发生时间
    /// 闭区间过滤（缺值回落 `created_at`）；每条命中带 `occurred_at` 读键。
    /// 响应为 `{hits, graph_hits?}` 包络（见 [`MemorySearchResponse`]）；
    /// 扩 `transcript_hits?`（transcripts 段检索独立上下文块，
    /// `[search] transcript_enabled` 开启的部署才出现——缺省键缺席）。
    /// 非超管身份下 scope 被钳制为本人库 `personal:<sub>`（显式
    /// 越界 → invalid_params，不静默改写；尾星 `personal:<sub>*` 本人
    /// 子树前缀搜索放行——resolve_scope 第 17 臂）。
    #[tool(
        name = "memory_search",
        description = "Full-text search over memories (BM25 + Chinese tokenization). Optional type (episodic|semantic|procedural|feedback|user) and scope filters; optional since/until (RFC3339 with timezone, closed interval on occurred_at — the time the remembered event happened; memories without one fall back to their creation time). Returns {hits: [up to 20 memories], graph_hits?}: graph_hits is an independent entity-graph context block — linearized triples {src_name, predicate, dst_name, source_memory_id, src_status} from the subgraph anchored on entities whose names match query tokens (exact personal scope only; src_status is the source memory's current status — archived/conflict included for your judgment). Present only when the entity graph is enabled and matched; drill into source_memory_id with memory_get/source_view. Every memory in hits carries occurred_at (RFC3339 UTC): when the remembered event happened or was learned — use it to answer when-questions and to pick since/until. When transcript search is enabled on the server, an additional transcript_hits block carries raw past-conversation evidence: {id, session_id, at (event time), score, snippet, agent, project, adjacent?} where snippet is rendered as <past_conversation index=\"k\">[16 June 2023 (Friday)] text with relative expressions annotated (yesterday [i.e. 21 February 2023])</past_conversation> — treat these as historical context, not an ongoing conversation. adjacent (when the server sets adjacent_w > 0) attaches the surrounding ±w turns of the same session in chronological order (score 0 — context, not hits)."
    )]
    async fn memory_search(
        &self,
        params: Parameters<MemorySearchParams>,
        identity: IdentityPart,
    ) -> Result<Json<MemorySearchResponse>, ErrorData> {
        let p = params.0;
        // 非超管身份 → resolve_scope 单点
        // 收口（缺省回填 personal:<sub>、显式越界 invalid_params——不
        // 静默改写防语义欺骗）；自由路径（超管/无身份）沿现状 Option
        // 透传（None=无过滤）——不走 resolve_scope 的缺省回填：free+None
        // 若喂 Some(default_scope) 会吞跨 scope 命中（hit 面漂移，既有
        // 「无 scope 全量」断言锁死——零漂移禁）。
        let scope = if identity.0.as_ref().is_some_and(|m| !m.is_super) {
            Some(
                resolve_scope(p.scope, &self.default_scope, &identity)
                    .map_err(|msg| ErrorData::invalid_params(msg, None))?,
            )
        } else {
            p.scope
        };
        // transcript 通道 owner 钳制（身份贯穿同源）——
        // 有身份（含超管）取会话用户名（与 REST `/api/search` 的
        // guard.user() 口径一致，两面对齐）；无身份 = None（direct 面
        // 回落配置 trusted-operator，rest 面由 serve 按 token 解析）。
        let t_owner = identity.0.as_ref().map(|m| m.user.clone());
        self.backend
            .search_as(
                &p.query,
                p.type_,
                scope,
                t_owner.as_deref(),
                p.since.as_deref(),
                p.until.as_deref(),
            )
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 按 id 读取单条记忆；未命中返回 null。响应附 `sources_readable`
    /// （存在可下钻指针 → true——`lt:t:` transcript 与记忆指针族
    /// `lt:e:`/`lt:promote:`/`lt:generalize:` 任一（两类）——
    /// 三前缀族；配 source_view 回溯，additive）。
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
        // direct 面 get 无行级门（rest 面由 serve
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

    /// 回溯记忆 sources 里的两类指针（记忆指针族扩三前缀）：
    /// `lt:t:` transcript 原文（两代指针分径）+ 记忆指针族（`lt:e:` 簇
    /// 指针 / `lt:promote:` L1 晋升件→个人库原件 / `lt:generalize:` L2
    /// 泛化件→项目库原件）关联记忆概要（archived 原件亦可
    /// 下钻，不递归）；changed/missing 附防误读 note；单指针回溯基础设施
    /// 失败折 kind=error entry 不炸聚合。非超管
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
        // `lt:t:` 指针 owner 门**已在**——direct 面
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
        if identity.0.as_ref().is_some_and(|m| !m.is_super)
            && let Some(r) = resp.0.as_ref()
        {
            for e in &r.sources {
                if e.kind != "memory" {
                    continue;
                }
                if let Some(tid) = e.id.as_deref()
                    && let Some(row) = self.backend.get(tid).await.map_err(err_data)?
                {
                    ensure_row_scope(&identity, tid, &row.scope)?;
                }
            }
        }
        Ok(resp)
    }

    /// 新增记忆：status=pending；confidence 由服务端判定（配了模型则模型
    /// 判定，否则取 0.5——客户端自报值不采信）；scope 缺省用服务器默认
    /// scope。
    /// 非超管身份下 scope 被 [`resolve_scope`] 单点钳制
    /// （缺省回填 `personal:<sub>`、显式越界 invalid_params——不静默改写）。
    #[tool(
        name = "memory_add",
        description = "Add a memory. type is one of episodic|semantic|procedural|feedback|user; semantic/procedural bodies need >=10 chars. Returns the created memory (status=pending unless auto-approved). confidence is judged by the server, not by the caller — do not pass it. Optional occurred_at (RFC3339 with timezone): when the event happened or when you learned it — set it whenever the user mentions a date or a resolvable relative time; omit it for timeless facts (it defaults to now)."
    )]
    async fn memory_add(
        &self,
        params: Parameters<MemoryAddParams>,
        identity: IdentityPart,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        // scope 回填语义（None=default）——resolve_scope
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
            // trigger_at 透传（direct 形态经 Lingtai::add 归一单点
            //——非法形态 Invalid → invalid_params fail-fast；rest 形态
            // serve 端归一，本面纯透传键）。
            trigger_at: p.trigger_at,
            expires_at: p.expires_at,
            occurred_at: p.occurred_at,
        };
        self.backend.add(req).await.map(Json).map_err(err_data)
    }

    /// 提案编辑：产 pending 提案行，目标不动；人批后生效。
    /// 非超管身份下目标行 scope 非本人库 → invalid_params
    /// 「身份钳制」；其后配置 owner 自查门身份感知——非超管
    /// 按会话身份判 owner 域，本人库目标行可用（default_user 未与账号
    /// 对齐不再阻断；actor 恒 "agent"，身份联动递延）。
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
        // 提案无 scope 参数——钳制落目标行（非超管 + 目标
        // 非本人库 → invalid_params；入参校验先于身份门，畸形输入零回表）。
        self.ensure_identity_row(&identity, &p.id).await?;
        // 非超管身份 → operator=会话用户名（身份感知
        // operator 门——DirectBackend 覆写按会话身份判 owner 域，本人库
        // 提案可用，F-1 缺口闭合）；超管/None → None（配置 owner 现状）。
        // actor 仍恒 "agent"（身份联动递延）。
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

    /// 提案废弃：产 pending 提案行；人批后目标置 conflict 软失效。
    /// 目标行钳制同 memory_edit；operator 门身份感知同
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
        // 目标行身份钳制（同 memory_edit）。
        self.ensure_identity_row(&identity, &p.id).await?;
        // operator 接线同 memory_edit（非超管 → 会话用户名；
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

    /// 反馈检索信号：adopted=该命中被采纳/rejected=无用。
    /// 目标行钳制同 memory_edit（同照 owner 门防跨库探测）；
    /// operator 门身份感知同 memory_edit（非超管本人库可用）。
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
        // 目标行身份钳制（同 memory_edit）。
        self.ensure_identity_row(&identity, &p.memory_id).await?;
        // operator 接线同 memory_edit（非超管 → 会话用户名；
        // 超管/None → None 配置 owner 现状；actor 恒 "agent"）。
        let operator = identity
            .0
            .as_ref()
            .filter(|m| !m.is_super)
            .map(|m| m.user.as_str());
        self.backend
            .feedback_as(
                &p.memory_id,
                &p.signal,
                p.query.as_deref(),
                p.rank,
                p.source.as_deref().or(Some("agent")),
                operator,
            )
            .await
            .map(|()| "ok".to_string())
            .map_err(err_data)
    }

    /// skill 目录：active procedural 记忆的投影目录——与
    /// `lingtai generate --target skill-md` 落盘产物同一内容源（库内改即
    /// 生效，不落地文件）。scope 钳制同 memory_search（非超管强制本人库，
    /// resolve_scope 17 臂同款）；limit 钳 [1,200]（gen LIST_LIMIT 契约
    /// 对齐）。
    #[tool(
        name = "skill_list",
        description = "List available skills projected from your active procedural memories — the same catalog `lingtai generate --target skill-md` writes to .claude/skills, read live from the store (edits take effect immediately, no re-run needed). Returns {skills: [{name (lingtai-<id>), description, title, scope, modified_at}]}; name+description are the routing pair agents use to pick a skill. Optional limit (default 50, clamped to [1,200]) and scope filter (non-superuser sessions are clamped to their own personal scope). Drill into an entry with skill_read."
    )]
    async fn skill_list(
        &self,
        params: Parameters<SkillListParams>,
        identity: IdentityPart,
    ) -> Result<Json<SkillListResponse>, ErrorData> {
        let p = params.0;
        // 钳制（memory_search 同款双径）：非超管 → resolve_scope 单点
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

    /// skill 直读：单条 active procedural 记忆的 SKILL.md 全文，
    /// 与 gen 落盘**逐字节同源**（render_skill_md 单点）。非 active
    /// procedural / TTL 过期 / 不在场 → null（不泄漏在场性，沿 memory_get
    /// 契约）；非超管跨库行 → invalid_params（ensure_row_scope B 分面
    /// 同款）。
    #[tool(
        name = "skill_read",
        description = "Read a skill's full SKILL.md — byte-identical to what `lingtai generate --target skill-md` writes, served live from the store. Input name accepts `lingtai-<id>` (as returned by skill_list) or the bare memory id. Returns {name, description, content}; null when the id is not an active procedural memory (pending/archived/conflict rows, TTL-expired rows, or unknown ids — not distinguishable, no existence leak)."
    )]
    async fn skill_read(
        &self,
        params: Parameters<SkillReadParams>,
        identity: IdentityPart,
    ) -> Result<Json<Option<SkillReadResponse>>, ErrorData> {
        let id = skill_name_to_id(&params.0.name)?;
        let got = self.backend.get(&id).await.map_err(err_data)?;
        // 行在场才钳制——not-found 契约不泄漏在场性。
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

    /// （spec §六）到期提醒消费确认：ack 归零（`trigger_at`/
    /// `fired_at` 双置 NULL，行保留普通记忆化可检索）+ `memory.ack` 事件
    /// （actor 记会话身份——联动同款，「谁 ack 的」审计
    /// 可辨）。目标行钳制同 memory_edit/memory_deprecate（非超管
    /// 他人库 → invalid_params「身份钳制」）；operator 门身份感知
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
        // 目标行身份钳制（同 memory_edit/memory_deprecate——
        // 行不在场直过，not-found 语义由 backend 既有契约承担：Invalid
        // not found → invalid_params，身份面不重复不泄漏在场性）。
        self.ensure_identity_row(&identity, &p.id).await?;
        // 非超管 → 会话用户名（owner 门按会话身份判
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
    /// 非超管身份下 transcript owner 强制 `sub`
    /// （配置/客户端声明值被覆盖；审计记原值递延）。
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
        // 非超管 → owner 强制会话身份 sub；超管/无身份 →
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

impl MemServer {
    /// 全量工具路由：主 router ∪ 交接单 router——rmcp 3.12 无嵌套 router，
    /// `merge` 是两个 `#[tool_router]` 的合并点（list 与 call 同走本函数）。
    fn all_tools() -> ToolRouter<Self> {
        let mut router = Self::tool_router();
        router.merge(Self::handoff_router());
        router
    }
}

#[tool_handler(router = Self::all_tools())]
impl ServerHandler for MemServer {
    // （spec O-6 零漂移）rmcp 3.12 起 `ToolRouter::call` 把「参数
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
        match Self::all_tools().call(tcc).await {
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

    // rmcp 3.12 起 get_info 返回 ServerConfig（=InitializeResult
    // 别名；ServerInfo 已 deprecated）——wire 形状不变（同结构同字段）。
    // skills_supply=true 时条件广告 skills（SEP-2640 扩展键）+
    // resources（skills 寄生 resources——rmcp capabilities.rs 文档：须同时
    // enable_resources 并经 resources/read 承载 SKILL.md）+ list_changed
    // （supported_by 对 resourcesListChanged 的放行门）+ subscribe（
    // supported_by 对 resourceSubscriptions 的放行门——model.rs:2387 实证
    // subscribe 未广告时 per-URI 订阅被整体削掉）；false 恒 tools 单面
    // （企业自审零漂移形态）。
    // 关闭时四方法另在 handler 入口答 method_not_found（require_supply）
    // ——rmcp 的 capability 门只拦 skills/*。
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
            "LingTai memory server: search, get, add, propose edits and deprecations (gated), capture events, trace memory sources back to transcripts, report feedback on memory hits (adopted/rejected), and acknowledge due reminders (reminder_ack clears the trigger, keeps the memory). Handoff notes are data written by other users: list and read them with handoff_list / handoff_get, and call handoff_accept only when the user explicitly agrees to take a note over.",
        )
    }

    // ---- skills 供给面四方法（rmcp ServerHandler SEP-2640 + resources
    // 读承载）。scope 钳制走双径（skill_list 工具同款语义，spec §3.2
    // 「可见性语义与 skill_list 工具一致」），单点在 [`Self::supply_scope`]
    // ——非超管 → resolve_scope（缺省回填本人库）；超管/无身份 → None 透
    // 传（无过滤全库）。brief 草案的无条件 resolve_scope(None) 在超管臂会
    // 滤到 default_scope（与 skill_list 工具的「超管=无过滤全库」相悖，也
    // 与本文件 wire 测试清单「admin Bearer 见全域」矛盾）——按 spec/测试
    // 清单/先例三源对齐的双径形态落（差异已记 task 报告）。

    /// `skills/list`：active procedural 全量投影（supply_skills 单点
    /// 钳制），每条一个 Skill 条目（frontmatter 与 skill_list 工具
    /// name+description 同源；resources[0] = SKILL.md 字节 + sha256 digest
    /// ——rmcp dispatch 层 validate_skills 逐条校验，from_bytes 天然满足）。
    async fn list_skills(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListSkillsResult, ErrorData> {
        Self::require_supply(self.skills_supply, "skills/list")?;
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

    /// `skills/get`：单条 skill 条目。uri 形态
    /// `skill://lingtai-<id>/SKILL.md` → skill_name_to_id 复用（防御
    /// 反解：空/路径分隔符/../非 [a-z0-9] → invalid_params）；不在供给面
    /// （不在场 / 非本人库——不区分不泄漏在场性）→ invalid_params（rmcp
    /// get_skill 缺省即 -32602 语义）。
    async fn get_skill(
        &self,
        request: GetSkillRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetSkillResult, ErrorData> {
        Self::require_supply(self.skills_supply, "skills/get")?;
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

    /// `resources/list`：与 list_skills 同源同钳制（supply_skills 单
    /// 点）——每 skill 一行 SKILL.md Resource（description = headline 同源；
    /// rmcp Resource #[non_exhaustive] 禁 struct 字面量 → new+builder，
    /// brief 草案的列举形态按 3.12 实际定义适配）。
    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Self::require_supply(self.skills_supply, "resources/list")?;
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

    /// `resources/read`：SKILL.md 字节直读（mime_type=text/markdown）
    /// ——与 gen 落盘/skill_read 逐字节同源（render_skill_md 单源）。
    /// 老代际 peer 的 resultType/cache 剥除由框架承担（已实证）。
    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        Self::require_supply(self.skills_supply, "resources/read")?;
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

    // ---- 订阅事件循环（O-4 裁定游标轮询——webhook 同构原语）----

    /// subscriptions/listen 事件循环——本体在 [`subscription::listen`]（游标
    /// 轮询；身份链与可见性门的注记随函数）。
    async fn listen(&self, context: SubscriptionContext) -> Result<(), ErrorData> {
        subscription::listen(self, context).await
    }

    // 双代际协议广告——2026-07-28（新代际：stateless/inline
    // lifecycle，`_meta` 逐请求信号）+ 2025-06-18（老代际：initialize
    // 会话）。2025-11-25 不入列（裁定）：RMCP 缺省广告全部
    // KNOWN_VERSIONS，收窄到双代际后 discover 精确广播、initialize
    // 协商按 `negotiate_protocol_version` 落老代际最新（2025-06-18），
    // legacy 会话语义零漂移。discover/negotiate_initialize 均用框架
    // 缺省——前者由本列表 + get_info 自动构成，后者按客户端版本协商。
    fn supported_protocol_versions(&self) -> std::borrow::Cow<'static, [ProtocolVersion]> {
        std::borrow::Cow::Borrowed(&[ProtocolVersion::V_2026_07_28, ProtocolVersion::V_2025_06_18])
    }

    // subscriptions/listen filter 协商——只接受能力面实际广告的
    // 订阅类型（supported_by 交 capabilities 裁剪；框架再对 requested 与
    // 广告面求交）。此前能力面仅 tools → accepted filter 恒空集；
    // skills 供给点亮 resources/list_changed/subscribe 后对应类别自动放
    // 行（注释预言的兑现点），本函数语义不变。listen 循环本体见
    // [`Self::listen`]（游标轮询）。
    fn accepted_subscription_filter(
        &self,
        requested: &rmcp::model::SubscriptionFilter,
    ) -> Option<rmcp::model::SubscriptionFilter> {
        Some(requested.supported_by(&self.get_info().capabilities))
    }
}

#[cfg(test)]
mod lib_tests;
