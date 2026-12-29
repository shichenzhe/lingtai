//! LingTai 领域模型：记忆、转录与事件的类型定义与校验。
//!
//! 约定：ID 为小写 ULID 字符串；时间戳为 RFC3339（UTC）字符串；均由存储层生成。

/// 记忆类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryType {
    Episodic,
    Semantic,
    Procedural,
    Feedback,
    User,
}

impl MemoryType {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryType::Episodic => "episodic",
            MemoryType::Semantic => "semantic",
            MemoryType::Procedural => "procedural",
            MemoryType::Feedback => "feedback",
            MemoryType::User => "user",
        }
    }

    /// 固有方法形态（配对 [`MemoryType::as_str`]）：有意不实现
    /// `FromStr` trait，调用点免 trait 引入直接 `MemoryType::from_str`。
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Result<Self, CoreError> {
        match s {
            "episodic" => Ok(MemoryType::Episodic),
            "semantic" => Ok(MemoryType::Semantic),
            "procedural" => Ok(MemoryType::Procedural),
            "feedback" => Ok(MemoryType::Feedback),
            "user" => Ok(MemoryType::User),
            other => Err(CoreError::Invalid(format!("unknown memory type: {other}"))),
        }
    }
}

/// 记忆状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryStatus {
    Active,
    Pending,
    Conflict,
    Archived,
}

impl MemoryStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            MemoryStatus::Active => "active",
            MemoryStatus::Pending => "pending",
            MemoryStatus::Conflict => "conflict",
            MemoryStatus::Archived => "archived",
        }
    }

    /// 固有方法形态（配对 [`MemoryStatus::as_str`]），同 [`MemoryType::from_str`]。
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Result<Self, CoreError> {
        match s {
            "active" => Ok(MemoryStatus::Active),
            "pending" => Ok(MemoryStatus::Pending),
            "conflict" => Ok(MemoryStatus::Conflict),
            "archived" => Ok(MemoryStatus::Archived),
            other => Err(CoreError::Invalid(format!(
                "unknown memory status: {other}"
            ))),
        }
    }

    /// 合法转移判定（现行简化状态机的守卫单点；SQL 侧条件更新守卫不改，
    /// 本函数供服务层复用与测试锁定）。唯一拒绝面 = archived 逃逸（离开归档态走
    /// rollback_memory 与 restore_archived 两个正门）；自环一律合法——幂等写（如幂等归档）
    /// 是既有语义。
    pub fn transition_allowed(from: Self, to: Self) -> bool {
        !matches!(
            (from, to),
            (MemoryStatus::Archived, MemoryStatus::Active)
                | (MemoryStatus::Archived, MemoryStatus::Pending)
                | (MemoryStatus::Archived, MemoryStatus::Conflict)
        )
    }
}

/// 已持久化的记忆（含存储层生成的 id 与时间戳）。
#[derive(Debug, Clone, PartialEq)]
pub struct Memory {
    pub id: String,
    pub type_: MemoryType,
    pub scope: String,
    pub title: Option<String>,
    pub body: String,
    pub confidence: f64,
    pub status: MemoryStatus,
    pub tags: Vec<String>,
    pub sources: Vec<String>,
    pub created_at: String,
    pub modified_at: String,
    pub last_accessed_at: Option<String>,
    /// 过期时刻（RFC3339 UTC 归一 Z 串，NULL = 永续）。读面动态隐身：
    /// `expires_at < now` 从检索与列表隐身（`include_expired=true` 可见、
    /// get 单条带字段直取）——数据不动、可逆，dream 不清理。
    pub expires_at: Option<String>,
    /// 到期触发时刻（RFC3339 UTC，NULL = 普通记忆）。与 `expires_at`
    /// 镜像语义：TTL 到点 = 消失（负向生命周期），本字段到点 = 浮现
    /// （正向提醒）。
    pub trigger_at: Option<String>,
    /// 触发记账时刻（RFC3339 UTC，NULL = 未触发）——一次性语义的
    /// 去重键：fire 落账后不再进扫描面；ack 双置 NULL 归零（行普通
    /// 记忆化，保留可检索）。
    pub fired_at: Option<String>,
    /// 业务发生时间（RFC3339 UTC Z 定宽串）：这条记忆所述的事发生
    /// （或被得知）的时刻。库里缺值的行读出面回落 `created_at`。
    pub occurred_at: String,
    /// 置顶位：人显式置顶的常驻记忆——会话启动全文注入；dream 不自动
    /// 归档，对它的提案不自动应用。
    pub pinned: bool,
}

/// 待写入的记忆（id 与时间戳由存储层补充）。
#[derive(Debug, Clone, PartialEq)]
pub struct NewMemory {
    pub type_: MemoryType,
    pub scope: String,
    pub title: Option<String>,
    pub body: String,
    pub confidence: f64,
    pub status: MemoryStatus,
    pub tags: Vec<String>,
    pub sources: Vec<String>,
    /// 写入面可选 TTL（REST/MCP additive 可选键，绝对 RFC3339 串，
    /// 存储层归一落库）；缺省 None = 永续。
    pub expires_at: Option<String>,
    /// 到期触发时刻（RFC3339 绝对串；缺省 None = 普通记忆，wire 不出现
    /// 该键时行为与旧版逐字节一致）。**不校验「必须未来」**——过去时间
    /// 合法 = 立即触发，是特性不是错误。编辑面改 `trigger_at` 后
    /// `fired_at` 重置 None（新触发周期）。
    pub trigger_at: Option<String>,
    /// 触发记账（一次性去重键）。写入面恒 None（wire 不暴露——fire 由
    /// 存储层扫描循环独占落账）；读面/导出面携带。
    pub fired_at: Option<String>,
    /// 业务发生时间（RFC3339 串，写入前归一）。`Some` = 设值；`None` =
    /// 缺省——插入取创建时刻、更新保留旧值。
    pub occurred_at: Option<String>,
    /// 置顶位。`Some` = 显式置值；`None` = 缺省——插入取 false、更新保留
    /// 现值（整行覆盖的调用点因此不会冲掉置顶）。
    pub pinned: Option<bool>,
}

impl Default for NewMemory {
    fn default() -> Self {
        Self {
            type_: MemoryType::Episodic,
            scope: "personal:default".to_string(),
            title: None,
            body: String::new(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: Vec::new(),
            sources: Vec::new(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        }
    }
}

impl NewMemory {
    /// 校验规则：
    /// - body 去除首尾空白后非空；
    /// - scope 形如 `personal:<非空>`、`team:<非空>` 或 `project:<非空>`
    ///   （project 与 team 同语义——promote 晋升的落点；三段子 scope
    ///   由 split_once 天然放行），且不含逗号（查询面 `scope=` 按逗号
    ///   切分，带逗号的行无法被单值过滤命中）；
    /// - confidence ∈ [0.0, 1.0]；
    /// - type_ 为 Semantic/Procedural 时 body（去空白）≥ 10 字符。
    pub fn validate(&self) -> Result<(), CoreError> {
        self.validate_inner(false)
    }

    /// 更新路径的校验：规则同 [`Self::validate`]，唯一例外——scope 与行
    /// 的现值相同（原样带过的存量值）时不查逗号禁令。禁令拦的是「新
    /// 引入带逗号的 scope」，不让存量行从此改不了。
    pub fn validate_on_update(&self, current_scope: Option<&str>) -> Result<(), CoreError> {
        self.validate_inner(current_scope == Some(self.scope.as_str()))
    }

    fn validate_inner(&self, scope_carried: bool) -> Result<(), CoreError> {
        let body = self.body.trim();
        if body.is_empty() {
            return Err(CoreError::Invalid(
                "body must not be empty or whitespace".to_string(),
            ));
        }
        if !Self::is_valid_scope(&self.scope) {
            return Err(CoreError::Invalid(format!(
                "scope must be personal:<user>, team:<team> or project:<project>, got {:?}",
                self.scope
            )));
        }
        // 逗号是查询面 `scope=` 的多值分隔符——带逗号的行落库后无法被
        // 单值过滤命中，落库即拒
        if !scope_carried && self.scope.contains(',') {
            return Err(CoreError::Invalid(format!(
                "scope must not contain ',' (the scope= filter splits on commas), got {:?}",
                self.scope
            )));
        }
        if !(0.0..=1.0).contains(&self.confidence) {
            return Err(CoreError::Invalid(format!(
                "confidence must be within [0.0, 1.0], got {}",
                self.confidence
            )));
        }
        if matches!(self.type_, MemoryType::Semantic | MemoryType::Procedural)
            && body.chars().count() < 10
        {
            return Err(CoreError::Invalid(format!(
                "{} memory body must be at least 10 characters, got {}",
                self.type_.as_str(),
                body.chars().count()
            )));
        }
        Ok(())
    }

    fn is_valid_scope(scope: &str) -> bool {
        match scope.split_once(':') {
            Some(("personal", unit)) | Some(("team", unit)) | Some(("project", unit)) => {
                !unit.is_empty()
            }
            _ => false,
        }
    }
}

/// 待写入的 agent 转录。`owner` = 捕获者身份——服务端由呈递 token 解析
/// 填充（未鉴权 / 单 token 部署恒 `"default"`），客户端不可声明
/// （capture payload 的外来 owner 字段被忽略）。`untrusted` = 外部
/// 上下文标记——粘贴的网文/他源材料等不可信内容：行照常落库
/// （`lt:t:` 溯源与读面不受影响），但 encode 门排除（不可信会话不进
/// 提炼——污染隔离在源头）。缺省 false。
#[derive(Debug, Clone, PartialEq)]
pub struct NewTranscript {
    pub owner: String,
    pub machine: String,
    pub project: String,
    pub session_id: String,
    pub agent: String,
    pub content: String,
    pub untrusted: bool,
}

/// 已持久化的 agent 转录（id 与 at 由存储层生成；owner 同
/// [`NewTranscript`] 的身份口径，存量行回填 `"default"`）。
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptRecord {
    pub id: String,
    pub at: String,
    pub owner: String,
    pub machine: String,
    pub project: String,
    pub session_id: String,
    pub agent: String,
    pub content: String,
    /// tombstone 位：`Some(purged_at)` = 已过保留期清理（content 已
    /// 置空，元数据留行保 `lt:t:` 指针链）；`None` = 活行。读面
    /// （REST/MCP）据此回「已过期」占位而非 404。
    pub purged_at: Option<String>,
    /// 外部上下文标记位：true = 不可信会话（encode 门排除，不进提炼）；
    /// 读面/溯源照常——隔离的是提炼不是删除。
    pub untrusted: bool,
}

/// 待写入的事件。
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub kind: String,
    pub actor: String,
    pub payload: serde_json::Value,
}

// ---- Agent 自编辑提案 ----

/// edit 提案行 sources 指针前缀（联结语义沿 lt:promote:/lt:generalize:
/// 先例——提案行 → 目标原件）。
pub const EDIT_PROPOSAL_POINTER_PREFIX: &str = "lt:edit:";

/// deprecate 提案行 sources 指针前缀。
pub const DEPRECATE_PROPOSAL_POINTER_PREFIX: &str = "lt:deprecate:";

/// 提案 kind（由指针前缀唯一判定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalKind {
    Edit,
    Deprecate,
}

impl ProposalKind {
    /// wire 投影（DTO 纯字符串风格）：`"edit"` / `"deprecate"`。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Edit => "edit",
            Self::Deprecate => "deprecate",
        }
    }
}

/// 提案内容字段（memory_edit PATCH 式四字段；全 Option，至少一项由
/// store 层 `is_empty` 校验拒全空）。
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct ProposalPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub confidence: Option<f64>,
}

impl ProposalPatch {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.body.is_none()
            && self.tags.is_none()
            && self.confidence.is_none()
    }
}

/// sources → 提案 kind 与目标 id（指针前缀是 kind 的唯一事实源）。无前
/// 缀 / 空 id 残形 / 双前缀脏数据 → None（apply 侧按 IllegalTransition 拒）。
pub fn proposal_kind_of(sources: &[String]) -> Option<(ProposalKind, String)> {
    let mut found: Option<(ProposalKind, String)> = None;
    for s in sources {
        let hit = s
            .strip_prefix(EDIT_PROPOSAL_POINTER_PREFIX)
            .filter(|id| !id.is_empty())
            .map(|id| (ProposalKind::Edit, id.to_string()))
            .or_else(|| {
                s.strip_prefix(DEPRECATE_PROPOSAL_POINTER_PREFIX)
                    .filter(|id| !id.is_empty())
                    .map(|id| (ProposalKind::Deprecate, id.to_string()))
            });
        if hit.is_some() {
            if found.is_some() {
                return None; // 双前缀：脏数据防御
            }
            found = hit;
        }
    }
    found
}

/// 批准在途提案的判定单源（服务层 apply 分支与 REST 批量面共用）：pending
/// 提案行 × 目标状态 Active 时给出提案类型，其余 `None`。
pub fn proposal_approval_of(row: &Memory, target: &MemoryStatus) -> Option<ProposalKind> {
    if *target != MemoryStatus::Active || row.status != MemoryStatus::Pending {
        return None;
    }
    proposal_kind_of(&row.sources).map(|(kind, _)| kind)
}

/// 批准在途提案的版本前置条件里负数的拒写文案（协议层英文）：服务层与 store
/// 同一句——负数不是任何调用方「看到过」的版本号，答 `Invalid` 而不是 `Stale`。
pub fn negative_proposal_version_msg(expected: i64) -> String {
    format!("expected_proposal_version must be a version number (>= 0), got {expected}")
}

/// 是否提案行（目标行嵌套提案检查与门面批准分支共用）。
pub fn is_proposal_memory(sources: &[String]) -> bool {
    proposal_kind_of(sources).is_some()
}

/// 是否保留的提案指针：以 `lt:edit:` / `lt:deprecate:` 开头即命中（含空
/// id 残形与嵌套前缀）——提案行只经 `propose_*` 出生，写面按前缀拒。
pub fn is_reserved_proposal_pointer(source: &str) -> bool {
    source.starts_with(EDIT_PROPOSAL_POINTER_PREFIX)
        || source.starts_with(DEPRECATE_PROPOSAL_POINTER_PREFIX)
}

/// `sources` 里第一条保留的提案指针（写面 / 编辑面拒绝时取它点名）。
pub fn reserved_proposal_pointer(sources: &[String]) -> Option<&str> {
    sources
        .iter()
        .map(String::as_str)
        .find(|s| is_reserved_proposal_pointer(s))
}

/// 保留提案指针被拒时的文案（协议层英文；条目原样带入）。
pub fn reserved_proposal_pointer_msg(entry: &str) -> String {
    format!("sources entry uses a reserved proposal pointer prefix: {entry}")
}

/// `sources` 的系统指针命名空间：`lt:` 打头的条目只由系统侧写入（capture /
/// dream / propose_*），客户端写面一律拒——按前缀判，裸 `lt:` 与未知族同样命中。
pub const POINTER_NAMESPACE_PREFIX: &str = "lt:";

/// 是否保留指针：以 `lt:` 打头即命中（含裸前缀、嵌套前缀与未知族）。
pub fn is_reserved_pointer(source: &str) -> bool {
    source.starts_with(POINTER_NAMESPACE_PREFIX)
}

/// `sources` 里第一条保留指针（客户端写面拒绝时取它点名）。
pub fn reserved_pointer(sources: &[String]) -> Option<&str> {
    sources
        .iter()
        .map(String::as_str)
        .find(|s| is_reserved_pointer(s))
}

/// 保留指针被拒时的文案（协议层英文；条目原样带入）。
pub fn reserved_pointer_msg(entry: &str) -> String {
    format!(
        "sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): {entry}"
    )
}

// ---- handoffs 交接单（跨用户会话交接通道） ----

/// 交接单状态：`pending`（待受赠人接手）→ `accepted`（已接手）→
/// `done`（完成收权）；`pending`/`accepted` 亦可 → `cancelled`（撤单）。
/// 状态机在存储层 `StoreBackend::set_handoff_status` 收口：其余转移
/// （含同态重复、终态再动）一律拒绝。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffStatus {
    /// 待接手（初态）。
    Pending,
    /// 已接手，工作中。
    Accepted,
    /// 完成收权（终态）。
    Done,
    /// 撤单（终态）。
    Cancelled,
}

impl HandoffStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            HandoffStatus::Pending => "pending",
            HandoffStatus::Accepted => "accepted",
            HandoffStatus::Done => "done",
            HandoffStatus::Cancelled => "cancelled",
        }
    }

    /// 精确等值四态解析（配对 [`HandoffStatus::as_str`]）；未知值 →
    /// `None`（DAO 读面把 `None` 映射为数据损坏 `Invalid`，tags/sources
    /// JSON 同先例）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(HandoffStatus::Pending),
            "accepted" => Some(HandoffStatus::Accepted),
            "done" => Some(HandoffStatus::Done),
            "cancelled" => Some(HandoffStatus::Cancelled),
            _ => None,
        }
    }
}

/// 待写入的交接单。id / created_at 由存储层生成（小写 ULID +
/// RFC3339 纳秒定宽）；`from_*` / `to_*` 身份由 serve 鉴权面填装（发起人
/// 为呈递 token 身份，受赠人来自请求体）。JSON 列以 serde_json 序列化
/// TEXT 存储：
/// - `note`：交接说明，四键齐 `{state, decisions, next_steps, pitfalls}`；
/// - `docs`：随单文档 `[{name, path?, content}]`（每项 name 非空）；
/// - `memory_snapshots`：随单记忆快照（形态由 serve 产出面定）；
/// - `session_refs`：授权会话引用 `[{machine, session_id}]`（每项两键
///   非空——`handoff_reachable` 放行查询的命中键）。
#[derive(Debug, Clone)]
pub struct NewHandoff {
    pub from_user: String,
    pub from_machine: Option<String>,
    pub from_agent: Option<String>,
    /// 受赠人；`None` = 团队池单（to_team 必填，创建面缺省物化）。
    pub to_user: Option<String>,
    pub to_machine: Option<String>,
    pub to_agent: Option<String>,
    /// 团队池 scope（`team:<code>`）；与 to_user 互斥（validators 拒同传）。
    pub to_team: Option<String>,
    pub note: serde_json::Value,
    pub docs: serde_json::Value,
    pub memory_snapshots: serde_json::Value,
    pub session_refs: serde_json::Value,
    /// 父交接单（续交链）；悬空引用在建单面拒绝。
    pub parent_handoff_id: Option<String>,
}

/// 已持久化的交接单。`status`/时间戳由存储层维护：accepted 封
/// `accepted_at`、done/cancelled 封 `closed_at`（终态时间戳一次性，不
/// 随读刷新）。
#[derive(Debug, Clone)]
pub struct HandoffRecord {
    pub id: String,
    pub from_user: String,
    pub from_machine: Option<String>,
    pub from_agent: Option<String>,
    /// 受赠人；`None` = 团队池单（认领前 to_user 恒空）。
    pub to_user: Option<String>,
    pub to_machine: Option<String>,
    pub to_agent: Option<String>,
    /// 团队池 scope（`team:<code>`）；池单出身标记，认领后保留。
    pub to_team: Option<String>,
    pub note: serde_json::Value,
    pub docs: serde_json::Value,
    pub memory_snapshots: serde_json::Value,
    pub session_refs: serde_json::Value,
    pub parent_handoff_id: Option<String>,
    pub status: HandoffStatus,
    pub created_at: String,
    pub accepted_at: Option<String>,
    pub closed_at: Option<String>,
}

impl HandoffRecord {
    /// handoff.* 审计事件的公共 payload 键（id/from_user/to_user/to_team
    /// 四键）——serve 与 MCP direct 两面同引，防事件形状漂移。
    pub fn event_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "from_user": self.from_user,
            "to_user": self.to_user,
            "to_team": self.to_team,
        })
    }
}

// ---- conflicts 矛盾裁决表 ----

/// 矛盾来源两源枚举（表 `kind` CHECK 的 Rust 面）：
/// `StoreBackend::insert_conflict` 写入与 conflicts.opened 事件 payload
/// 共用 [`ConflictKind::as_str`] 单点，防两侧字面量漂移。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    /// cross_check 横向对账 new_suspect——新条嫌疑（左旧右新双侧；
    /// LLM 指不出矛盾对象时退单侧 left=新条 right=NULL）。
    OnWriteSuspect,
    /// 旧抽查 pass 的纵向对账 unverifiable——证据链断裂（单侧：left=
    /// 记忆 id，right NULL）；该 pass 已退役、不再有生产者，枚举留给存量行。
    AuditUnverifiable,
}

impl ConflictKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConflictKind::OnWriteSuspect => "on_write_suspect",
            ConflictKind::AuditUnverifiable => "audit_unverifiable",
        }
    }

    /// 精确等值两态解析（配对 [`ConflictKind::as_str`]，沿
    /// [`HandoffStatus::parse`] 形态）；未知值 → `None`（DAO 读面把
    /// `None` 映射为数据损坏 `Invalid`——CHECK 约束下仅外部手工改库
    /// 可达）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "on_write_suspect" => Some(ConflictKind::OnWriteSuspect),
            "audit_unverifiable" => Some(ConflictKind::AuditUnverifiable),
            _ => None,
        }
    }
}

/// 矛盾裁决三态（表 `status` CHECK 的 Rust 面）：open 为落表初态；
/// resolved/dismissed 为单次裁决终态（REST 裁决面写入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictStatus {
    /// 待人工裁决（初态）。
    Open,
    /// 已裁决确认（confirm）。
    Resolved,
    /// 已驳回（dismiss）。
    Dismissed,
}

impl ConflictStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConflictStatus::Open => "open",
            ConflictStatus::Resolved => "resolved",
            ConflictStatus::Dismissed => "dismissed",
        }
    }

    /// 精确等值三态解析（配对 [`ConflictStatus::as_str`]，沿
    /// [`HandoffStatus::parse`] 形态）；未知值 → `None`（DAO 读面
    /// `Invalid`）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(ConflictStatus::Open),
            "resolved" => Some(ConflictStatus::Resolved),
            "dismissed" => Some(ConflictStatus::Dismissed),
            _ => None,
        }
    }
}

/// 待写入的矛盾记录。id / status（恒 open）/ created_at 由
/// 存储层生成；`evidence` 为 **redact 通道产物**（LLM 裁决理由摘要——
/// 开态替换凭据形态后入表，关态直通；调用方负责过通道，DAO 不再滤）。
/// 矛盾对形态：on_write 双侧左旧右新 / LLM 指不出对侧时单侧 left=新条；
/// unverifiable 单侧 left=记忆 id——**right NULL = 裁决对象即 left**
/// （confirm 恢复 active 的目标记忆判据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewConflict {
    /// 归属 owner（队列 owner 门的键——与新记忆/被标记记忆的归属一致，
    /// 调用方从上下文传入）。
    pub owner: String,
    pub kind: ConflictKind,
    pub left_id: String,
    pub right_id: Option<String>,
    pub evidence: Option<String>,
}

/// 已持久化的矛盾记录。`resolution`/`resolved_by`/
/// `resolved_at` 为裁决终态面（裁决前恒 None）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictRecord {
    pub id: String,
    pub owner: String,
    pub kind: ConflictKind,
    pub left_id: String,
    pub right_id: Option<String>,
    pub status: ConflictStatus,
    pub evidence: Option<String>,
    pub resolution: Option<String>,
    pub resolved_by: Option<String>,
    pub resolved_at: Option<String>,
    pub created_at: String,
}

/// 裁决动作：REST `POST /api/conflicts/{id}/resolve` body
/// 的 `action` 键 Rust 面——confirm = 确认矛盾成立（双侧形态必配
/// [`ConflictSide`] 择留；单侧形态 = 裁决对象恢复 active）；dismiss =
/// 误报驳回（在场记忆恢复 active）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictAction {
    /// 确认矛盾成立：被弃侧归档（版本链可回滚），kept/裁决对象恢复
    /// active。
    Confirm,
    /// 误报：Conflict 态记忆恢复 active，行 → dismissed。
    Dismiss,
}

impl ConflictAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConflictAction::Confirm => "confirm",
            ConflictAction::Dismiss => "dismiss",
        }
    }

    /// 精确等值两态解析（配对 [`ConflictAction::as_str`]，沿
    /// [`HandoffStatus::parse`] 形态）；未知值 → `None`（serve 400）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "confirm" => Some(ConflictAction::Confirm),
            "dismiss" => Some(ConflictAction::Dismiss),
            _ => None,
        }
    }
}

/// 矛盾对择留侧：body `keep` 键 Rust 面——keep=left 弃
/// right / keep=right 弃 left。仅双侧形态（`right_id` 在场）的 confirm
/// 消费；单侧与 dismiss 携带均被门面拒收（`Invalid`——静默忽略会掩盖
/// 调用方把单侧当双侧的建模错误）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    /// 留左（on_write 双侧 = 旧条）弃右。
    Left,
    /// 留右（on_write 双侧 = 新条）弃左。
    Right,
}

impl ConflictSide {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConflictSide::Left => "left",
            ConflictSide::Right => "right",
        }
    }

    /// 精确等值两态解析（配对 [`ConflictSide::as_str`]）；未知值 → `None`
    /// （serve 400）。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "left" => Some(ConflictSide::Left),
            "right" => Some(ConflictSide::Right),
            _ => None,
        }
    }
}

/// 裁决产物：终态行 + 记忆态迁移后的行集（含 restore 幂等跳过侧的
/// 当前行）——调用方（serve 门面）以 `migrated` 逐行同步检索索引
/// （archived/conflict 即时对检索不可见）。
#[derive(Debug, Clone, PartialEq)]
pub struct ConflictResolution {
    pub conflict: ConflictRecord,
    pub migrated: Vec<Memory>,
}

/// 核心域统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid: {0}")]
    Invalid(String),
    /// 状态机拒绝：archived 行的条件更新守卫在 store 层单事务内原子
    /// 判负——get→act 之间被并发归档的过期写由此拒绝（离开归档态走 rollback / restore_archived）。
    #[error("illegal transition: {0}")]
    IllegalTransition(String),
    /// 状态前置条件判负：调用方声明的「期望现值」在落库侧单事务内比对
    /// 不符（置顶位随确认态变更）——提案与目标都不动，调用方重读后重试。
    #[error("stale state: {0}")]
    Stale(String),
    /// 驱动错误经 store 侧转字符串入此（types 零驱动依赖）。
    #[error("database error: {0}")]
    Db(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_type_roundtrip() {
        for t in [
            MemoryType::Episodic,
            MemoryType::Semantic,
            MemoryType::Procedural,
            MemoryType::Feedback,
            MemoryType::User,
        ] {
            assert_eq!(MemoryType::from_str(t.as_str()).unwrap(), t);
        }
    }

    #[test]
    fn new_memory_rejects_empty_body() {
        let m = NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: None,
            body: "  ".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(matches!(m.validate(), Err(CoreError::Invalid(_))));
    }

    #[test]
    fn new_memory_rejects_bad_scope() {
        let m = NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal".into(),
            title: None,
            body: "正文".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(matches!(m.validate(), Err(CoreError::Invalid(_)))); // scope 必须是 personal:<u> / team:<t> / project:<p>，非空
    }

    /// `project:<name>` 与 team 同语义的共享 scope——promote pass
    /// 的晋升落点；空段仍拒（`project:` 畸形）。
    #[test]
    fn new_memory_accepts_project_scope() {
        let base = |scope: &str| NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: Some("选型".into()),
            body: "连接池耗尽用 pgbouncer 缓解。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(base("project:lingtai").validate().is_ok());
        assert!(
            base("personal:alice:lingtai").validate().is_ok(),
            "三段子 scope 天然放行"
        );
        assert!(base("project:").validate().is_err(), "空段仍拒");
        assert!(base("project").validate().is_err(), "无冒号仍拒");
    }

    /// scope 含逗号拒写：逗号是查询面 `scope=` 的多值分隔符，带逗号的
    /// 行落库后无法被单值过滤命中——校验给专名文案（与「前缀不对」
    /// 的文案区分开）。
    #[test]
    fn new_memory_rejects_scope_with_comma() {
        let m = NewMemory {
            type_: MemoryType::Semantic,
            scope: "team:eng,ops".into(),
            title: None,
            body: "连接池耗尽用 pgbouncer 缓解。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        let err = m.validate().unwrap_err();
        assert!(
            matches!(&err, CoreError::Invalid(s) if s.contains("scope must not contain ','")),
            "{err:?}"
        );
        // 多段子 scope 的冒号分隔不受影响
        let ok = NewMemory {
            scope: "personal:alice:lingtai".into(),
            ..m
        };
        assert!(ok.validate().is_ok());
    }

    /// 更新路径的豁免：scope 与行现值相同（存量带逗号的行原样带过）时
    /// 不查逗号禁令——禁令拦的是新引入带逗号的 scope；换成别的带逗号
    /// 的 scope、或行不存在（现值 None）时照拒。
    #[test]
    fn validate_on_update_exempts_carried_over_scope_only() {
        let base = |scope: &str| NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: None,
            body: "正文".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(
            base("team:eng,ops")
                .validate_on_update(Some("team:eng,ops"))
                .is_ok()
        );
        assert!(
            base("team:eng,ops")
                .validate_on_update(Some("team:eng"))
                .is_err()
        );
        assert!(base("team:eng,ops").validate_on_update(None).is_err());
        assert!(
            base("team:eng")
                .validate_on_update(Some("team:eng"))
                .is_ok()
        );
        assert!(base("team:eng").validate_on_update(None).is_ok());
    }

    #[test]
    fn confidence_clamped() {
        let m = NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: None,
            body: "正文".into(),
            confidence: 1.7,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(m.validate().is_err()); // 仅接受 0.0..=1.0
    }

    // 边界补充：状态解析、校验分支与缺省值。

    #[test]
    fn memory_status_roundtrip() {
        for s in [
            MemoryStatus::Active,
            MemoryStatus::Pending,
            MemoryStatus::Conflict,
            MemoryStatus::Archived,
        ] {
            assert_eq!(MemoryStatus::from_str(s.as_str()).unwrap(), s);
        }
    }

    #[test]
    fn from_str_rejects_unknown() {
        assert!(matches!(
            MemoryType::from_str("bogus"),
            Err(CoreError::Invalid(_))
        ));
        assert!(matches!(
            MemoryStatus::from_str("bogus"),
            Err(CoreError::Invalid(_))
        ));
    }

    #[test]
    fn new_memory_accepts_valid() {
        let m = NewMemory {
            type_: MemoryType::Episodic,
            scope: "team:eng".into(),
            title: Some("标题".into()),
            body: "正文".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(m.validate().is_ok());
    }

    #[test]
    fn semantic_and_procedural_require_longer_body() {
        let short = NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: "短文".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(matches!(short.validate(), Err(CoreError::Invalid(_))));

        let ten = NewMemory {
            type_: MemoryType::Procedural,
            scope: "personal:hjx".into(),
            title: None,
            body: "一二三四五六七八九十".into(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        };
        assert!(ten.validate().is_ok());
    }

    #[test]
    fn new_memory_default_values() {
        let m = NewMemory::default();
        assert_eq!(m.type_, MemoryType::Episodic);
        assert_eq!(m.scope, "personal:default");
        assert_eq!(m.title, None);
        assert_eq!(m.confidence, 0.5);
        assert_eq!(m.status, MemoryStatus::Pending);
        assert_eq!(m.tags, Vec::<String>::new());
        assert_eq!(m.sources, Vec::<String>::new());
    }

    /// 提案 kind 解析——单前缀出 (kind, target_id)；无前缀/空 id 残形
    /// /双前缀脏数据 → None。
    #[test]
    fn proposal_kind_of_parses_two_families() {
        use super::*;
        assert_eq!(
            proposal_kind_of(&["lt:edit:01AB".to_string()]),
            Some((ProposalKind::Edit, "01AB".to_string()))
        );
        assert_eq!(
            proposal_kind_of(&["lt:file:x.md".to_string(), "lt:deprecate:01CD".to_string()]),
            Some((ProposalKind::Deprecate, "01CD".to_string()))
        );
        // 无前缀 / 空 id 残形 / 近 typo → None
        assert_eq!(proposal_kind_of(&["lt:e:01AB".to_string()]), None);
        assert_eq!(proposal_kind_of(&["lt:edit:".to_string()]), None);
        assert_eq!(proposal_kind_of(&["lt:edits:01AB".to_string()]), None);
        // 双前缀脏数据 → None（apply 侧拒，防御性）
        assert_eq!(
            proposal_kind_of(&["lt:edit:01AB".to_string(), "lt:deprecate:01CD".to_string()]),
            None
        );
        assert!(!is_proposal_memory(&[]));
        assert!(is_proposal_memory(&["lt:edit:01AB".to_string()]));
    }

    /// 保留提案指针判定——按前缀：两族指针、裸前缀、嵌套前缀都命中并返回该
    /// 条目；其余指针族与普通串不命中。
    #[test]
    fn reserved_proposal_pointer_matches_by_prefix() {
        use super::*;
        let hit = |s: &str| reserved_proposal_pointer(&[s.to_string()]).is_some();
        for s in [
            "lt:edit:01AB",
            "lt:deprecate:01CD",
            "lt:edit:",
            "lt:deprecate:",
            "lt:edit:lt:deprecate:01AB",
        ] {
            assert!(hit(s), "{s} 须命中");
        }
        for s in [
            "lt:t:01AB",
            "lt:e:01AB",
            "lt:promote:01AB",
            "lt:generalize:01AB",
            "lt:edits:01AB",
            "lt:",
            "file:a.md",
            "file:lt:edit:01AB",
            "",
        ] {
            assert!(!hit(s), "{s} 不得命中");
        }
        assert_eq!(reserved_proposal_pointer(&[]), None);
        let sources = ["file:a.md".to_string(), "lt:deprecate:01CD".to_string()];
        assert_eq!(
            reserved_proposal_pointer(&sources),
            Some("lt:deprecate:01CD"),
            "返回命中的那条，不是首条"
        );
        assert!(
            reserved_proposal_pointer_msg("lt:edit:01AB").contains("lt:edit:01AB"),
            "文案点名条目"
        );
    }

    /// 整族判定：已知六族、裸 `lt:` 与未知族都命中；条目中部、大写、缺冒号
    /// 与普通串不命中；文案逐字钉死。
    #[test]
    fn reserved_pointer_matches_whole_namespace() {
        use super::*;
        let hit = |s: &str| is_reserved_pointer(s);
        for s in [
            "lt:edit:01AB",
            "lt:deprecate:01CD",
            "lt:t:mac-1:s-1:0123456789abcdef",
            "lt:e:01AB",
            "lt:file:a.md",
            "lt:profile:default",
            "lt:promote:01AB",
            "lt:generalize:01AB",
            "lt:edit:lt:deprecate:01AB",
            "lt:",
            "lt:x:1",
        ] {
            assert!(hit(s), "{s} 须命中");
        }
        for s in [
            "file:a.md",
            "file:lt:edit:01AB",
            " lt:edit:01AB",
            "LT:edit:01AB",
            "lt",
            "edits:01AB",
            "",
        ] {
            assert!(!hit(s), "{s} 不得命中");
        }
        assert_eq!(reserved_pointer(&[]), None);
        let sources = ["file:a.md".to_string(), "lt:t:mac:s:ab".to_string()];
        assert_eq!(reserved_pointer(&sources), Some("lt:t:mac:s:ab"));
        assert_eq!(
            reserved_pointer_msg("lt:file:a.md"),
            "sources entry uses a reserved pointer prefix (the lt: namespace is system-owned): lt:file:a.md",
            "文案逐字（协议层英文，点名条目）"
        );
        assert_eq!(POINTER_NAMESPACE_PREFIX, "lt:");
    }
}

#[cfg(test)]
mod status_transition_tests {
    use super::MemoryStatus as S;

    /// 16 格穷举锁定现行简化状态机（与 store 层 archived 条件更新守卫
    /// 逐格一致，零漂移）：唯一拒绝面 = archived 逃逸（离开归档态走 rollback /
    /// restore_archived 两个正门）；其余 13 格全合法——含全部自环（幂等写是既有语义，
    /// 幂等归档有测试锁定）与 active/conflict→pending（REST status 面
    /// 不设目标白名单，守卫只挡 archived 源）。
    #[test]
    fn transition_matrix_locks_current_guard() {
        let all = [S::Pending, S::Active, S::Conflict, S::Archived];
        for from in &all {
            for to in &all {
                let want = from != &S::Archived || to == &S::Archived;
                assert_eq!(
                    S::transition_allowed(from.clone(), to.clone()),
                    want,
                    "{from:?} -> {to:?}"
                );
            }
        }
    }
}
