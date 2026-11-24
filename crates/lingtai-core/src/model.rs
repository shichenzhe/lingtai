//! LingTai 领域模型：记忆、转录与事件的类型定义与校验。
//!
//! 约定：ID 为小写 ULID 字符串；时间戳为 RFC3339（UTC）字符串；均由存储层（Task 3）生成。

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

    /// 固有方法形态（配对 [`MemoryType::as_str`]）：全仓 17 处调用点免
    /// trait 引入直接 `MemoryType::from_str`，有意不实现 `FromStr` trait。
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
        }
    }
}

impl NewMemory {
    /// 校验规则：
    /// - body 去除首尾空白后非空；
    /// - scope 形如 `personal:<非空>`、`team:<非空>` 或 `project:<非空>`
    ///   （M44 spec Part C：project 共享库与 team 同语义——design §4.1
    ///   「其它（`project:<x>` 等）：同 team 语义」；晋升级 promote 的
    ///   落点。三段子 scope 由 split_once 天然放行，R-M32-4）；
    /// - confidence ∈ [0.0, 1.0]；
    /// - type_ 为 Semantic/Procedural 时 body（去空白）≥ 10 字符。
    pub fn validate(&self) -> Result<(), CoreError> {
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

/// 待写入的 agent 转录。`owner`（M18，spec §12.14）= 捕获者身份——
/// 服务端由呈递 token 解析填充（未鉴权 / 单 token 部署恒 `"default"`），
/// 客户端不可声明（capture payload 的外来 owner 字段被忽略，R-M18-1）。
#[derive(Debug, Clone, PartialEq)]
pub struct NewTranscript {
    pub owner: String,
    pub machine: String,
    pub project: String,
    pub session_id: String,
    pub agent: String,
    pub content: String,
}

/// 已持久化的 agent 转录（id 与 at 由存储层生成；owner 同
/// [`NewTranscript`] 的身份口径，迁移 v10 前的存量行回填 `"default"`）。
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
}

/// 旧格式 transcript source 指针：`lt:t:<machine>:<date(at)>:<id>`
/// （date 取 `at` 的日期部分）。M14 前编码产物的存量格式——软失效联动
/// （[`crate::Lingtai::invalidate_transcript_memories`]）双查询中的精确
/// 旧格式键，构造与 lingtai-dream encode 侧 M14 前的 `transcript_source`
/// 逐字同形（spec §12.10-2）。存量 source 不迁移、不受扰。
pub fn legacy_transcript_source(t: &TranscriptRecord) -> String {
    let date = t.at.split('T').next().unwrap_or("");
    format!("lt:t:{}:{}:{}", t.machine, date, t.id)
}

/// 待写入的事件。
#[derive(Debug, Clone, PartialEq)]
pub struct NewEvent {
    pub kind: String,
    pub actor: String,
    pub payload: serde_json::Value,
}

// ---- M46：handoffs 交接单（跨用户会话交接通道） ----

/// 交接单状态（M46）：`pending`（待受赠人接手）→ `accepted`（已接手）
/// → `done`（完成收权）；`pending`/`accepted` 亦可 → `cancelled`（撤单）。
/// 状态机在 [`crate::backend::StoreBackend::set_handoff_status`] 收口：
/// 其余转移（含同态重复、终态再动）一律拒绝。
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

/// 待写入的交接单（M46）。id / created_at 由存储层生成（小写 ULID +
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
    pub to_user: String,
    pub to_machine: Option<String>,
    pub to_agent: Option<String>,
    pub note: serde_json::Value,
    pub docs: serde_json::Value,
    pub memory_snapshots: serde_json::Value,
    pub session_refs: serde_json::Value,
    /// 父交接单（续交链）；悬空引用在建单面拒绝。
    pub parent_handoff_id: Option<String>,
}

/// 已持久化的交接单（M46）。`status`/时间戳由存储层维护：accepted 封
/// `accepted_at`、done/cancelled 封 `closed_at`（终态时间戳一次性，不
/// 随读刷新）。
#[derive(Debug, Clone)]
pub struct HandoffRecord {
    pub id: String,
    pub from_user: String,
    pub from_machine: Option<String>,
    pub from_agent: Option<String>,
    pub to_user: String,
    pub to_machine: Option<String>,
    pub to_agent: Option<String>,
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

/// lingtai-core 统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid: {0}")]
    Invalid(String),
    /// 状态机拒绝（T-C4/T6-M1）：archived 行的条件更新守卫在 store 层单事务
    /// 内原子判负——get→act 之间被并发归档的过期写由此拒绝（复活走 rollback）。
    #[error("illegal transition: {0}")]
    IllegalTransition(String),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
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
        };
        assert!(matches!(m.validate(), Err(CoreError::Invalid(_)))); // scope 必须是 personal:<u> / team:<t> / project:<p>，非空
    }

    /// M44（spec Part C）：`project:<name>` 与 team 同语义的共享 scope
    /// ——promote pass 的晋升落点；空段仍拒（`project:` 畸形）。
    #[test]
    fn new_memory_accepts_project_scope_m44() {
        let base = |scope: &str| NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: Some("选型".into()),
            body: "连接池耗尽用 pgbouncer 缓解。".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
        };
        assert!(base("project:lingtai").validate().is_ok());
        assert!(
            base("personal:alice:lingtai").validate().is_ok(),
            "三段子 scope 天然放行（R-M32-4）"
        );
        assert!(base("project:").validate().is_err(), "空段仍拒");
        assert!(base("project").validate().is_err(), "无冒号仍拒");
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
        };
        assert!(m.validate().is_err()); // 仅接受 0.0..=1.0
    }

    // 以下测试覆盖 Step 3 明确要求、但四个基础测试未触达的行为。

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
}
