//! 存储后端契约（M3-1）：L0 事实源全部 DAO 的 async 收口。
//!
//! 方法签名逐字收口自原 store.rs（现 [`crate::sqlite::SqliteStore`]）的
//! pub 方法——本 trait 不改任何方法语义/参数/返回；SQLite 实现的 async
//! 桥接统一走阻塞池（spawn_blocking，见 sqlite.rs 的
//! [`on_blocking_pool`]），禁止在 async 上下文直接阻塞 rusqlite。
//!
//! 构造（`SqliteStore::open` / 后续 `PgStore::connect`）不进 trait：
//! 由门面工厂按配置选择实现（M3-4），本契约只收口打开后的数据面。

use std::path::Path;

use crate::model::{
    ConflictRecord, ConflictStatus, CoreError, HandoffRecord, HandoffStatus, Memory, MemoryStatus,
    MemoryType, NewConflict, NewEvent, NewHandoff, NewMemory, NewTranscript, ProposalPatch,
    TranscriptRecord,
};

/// （M96，spec §五）到期触发事件的 kind：fire 落账（fire_due_triggers
/// 事务内 INSERT），webhook 拉取游标 / M95 listen 订阅 / hooks 第三段的
/// 共同消费信号。沿 events 表既有 `<域>.<动作>` 命名风格
/// （dream.encode / memories.invalidated / …）。**core 单源**：serve 的
/// events 路由 kind 白名单（T4）与 stats/调度面复用本常量，不手抄
/// 字面量（M95 R-M95-F-1「勿手抄字符串」口径，INVALIDATE_EVENT_KIND
/// 同先例——彼处常量在 lib.rs，本族随 StoreBackend 契约面收口于此）。
pub const MEMORY_DUE_EVENT_KIND: &str = "memory.due";
/// （M96，spec §六）消费确认事件的 kind：ack 归零事务内落档，与
/// [`MEMORY_DUE_EVENT_KIND`] 成对可查（due→ack 观测闭环）。
pub const MEMORY_ACK_EVENT_KIND: &str = "memory.ack";
/// （M96）fire 事件的 actor 身份：到期触发是 prospective 子系统的
/// 机器行为（沿 `"retention"` / `"capture"` 机身份惯例——非人工编辑）。
/// ack 事件**不走本常量**（R-M96-T4b）：消费确认是人机行为，actor 记
/// 调用者身份（`ack_trigger` 入参——REST `human:<user>` / MCP 会话
/// 用户名或 `"agent"`），「谁 ack 的」审计可辨。
pub(crate) const PROSPECTIVE_ACTOR: &str = "prospective";

/// （M96 T7，spec §六）到期目录批上限（消费面——mcp `list_due` / serve
/// `GET /api/due` 两调用方共用单源）：due 行天然稀疏（提醒的消费节奏），
/// 200 与 serve 扫描批（due_sched `MEMORY_DUE_BATCH`）同量级；升序 +
/// LIMIT = 超限保最老（最逾期优先呈现）。病态堆积（数百条未 ack）属
/// 治理面（stats prospective 段排障），不扩目录面。
/// **serve `/api/due` 的 LIMIT-截断边缘**（T7 fix1 记档）：行级可见视图
/// 是 SQL LIMIT **之后**的内存后滤——不可见行填满上限时可见行可能被截
/// （病态：堆积 × 越权视角叠加；due 行稀疏前提下不可达）。根治须视图
/// 谓词下推 SQL（`list_memories_ranged` 同构），非本期要求。
pub const DUE_CATALOG_LIMIT: u32 = 200;

/// （M96 T7 fix1，F-2）到期窗口秒数的饱和上界：三重险面中最紧的是
/// **PG TIMESTAMPTZ 下界 4713 BC**（cutoff 绑 `DateTime<Utc>`，窗口
/// 超约 2.1e11 秒越界 → encode Err）；chrono `Duration::seconds` 在
/// 超过 9.22e15 直接 panic、`DateTime` 减法安全域约 8.3e12 秒居后。钳
/// 1e11 秒（约 3170 年，cutoff 约公元前 1145 年——任何合法窗口语义下
/// 不可达），「退化输入不 panic/不 Err」不变量由两后端实现共用本常量
/// 保障。
pub const MAX_DUE_WINDOW_SECS: i64 = 100_000_000_000;

/// 版本链行：`(version_no, actor, reason, at)`（reason 可空）。
pub type VersionRow = (i64, String, Option<String>, String);

/// scope ACL 角色（M9-T2，裁定 R-M9-3）：`None < Reader < Writer < Admin`
/// （派生序即权限序——T3 执行面以 `role >= 所需` 判定）。`None` 仅作为
/// serve 侧 `role_for` 的"无任何权限"返回值出现，**不可存储**
/// （scope_acl 的 CHECK 约束只收 reader|writer|admin，
/// [`StoreBackend::set_acl`] 拒绝）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    /// 无任何权限（personal scope 非本人且无显式行）。
    None,
    /// 读 / 检索 / gen / index。
    Reader,
    /// reader + 写入 / 编辑 / embed 回填。
    Writer,
    /// writer + 审核裁决 / 回滚 / ACL 管理。
    Admin,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::None => "none",
            Role::Reader => "reader",
            Role::Writer => "writer",
            Role::Admin => "admin",
        }
    }

    /// 固有方法形态（配对 [`Role::as_str`]，同
    /// [`crate::model::MemoryType::from_str`]）：有意不实现 `FromStr` trait。
    /// "none" 不可解析（不可存储——无权限不是可赋角色）。
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Result<Self, CoreError> {
        match s {
            "reader" => Ok(Role::Reader),
            "writer" => Ok(Role::Writer),
            "admin" => Ok(Role::Admin),
            other => Err(CoreError::Invalid(format!(
                "unknown acl role: {other} (allowed: reader | writer | admin)"
            ))),
        }
    }
}

/// scope_acl 行（M9-T2）：`(scope, user)` 主键 + 角色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclRow {
    pub scope: String,
    pub user: String,
    pub role: Role,
}

/// project_team 行（M44，spec Part C）：项目 slug → 团队 scope 的归属映射，
/// L2 泛化的目标解析源。created_at 首插定、modified_at 随 UPSERT 刷新
///（行形状与 gen_cache 同为两后端 TEXT RFC3339）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTeamRow {
    /// 项目 slug（valid_project 同口径，校验在 serve 写入面收口）。
    pub project: String,
    /// 目标 scope 全形 `team:<name>`（两段）。
    pub team: String,
    pub created_at: String,
    pub modified_at: String,
}

/// team_members 行(M48,spec §1):成员实体——`(team, user)` 主键 + 角色。
/// `team` 为全形两段根 `team:<name>`(与 `ProjectTeamRow::team` 同形);
/// 名单是授权数据,写侧白名单校验在 serve 写入面收口(users/project_team 先例)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamMemberRow {
    pub team: String,
    pub user: String,
    pub role: Role,
    pub created_at: String,
    pub modified_at: String,
}

/// scope_meta 行(M48,spec §1):共享 scope 根档位——库开放度。
/// `scope` 为两段根 `team:<name>` / `project:<slug>`(personal:* 拒绝)。
/// `note`(v23):备注——项目/团队 scope 的人读说明(管理面维护,治理
/// 语义不参与;NULL = 无备注)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeMetaRow {
    pub scope: String,
    pub visibility: Visibility,
    pub note: Option<String>,
    pub created_at: String,
    pub modified_at: String,
}

/// 可见性档位(M48):internal = 已认证可读(现状缺省);private = 仅成员/
/// 显式行/根主。开放度偏序 internal > private(天花板比较,spec §4)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Internal,
}

impl Visibility {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Internal => "internal",
        }
    }

    pub fn parse(s: &str) -> Result<Self, CoreError> {
        match s {
            "private" => Ok(Self::Private),
            "internal" => Ok(Self::Internal),
            other => Err(CoreError::Invalid(format!(
                "unknown visibility: {other} (allowed: private | internal)"
            ))),
        }
    }

    /// 开放度比较:self 比 other 更开放(R-M48-4 天花板:project 档位
    /// more_open_than 所属 team 档位 → 违例)。
    pub fn more_open_than(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Internal, Self::Private))
    }
}

/// scope 的两段根(冒号前两段;不足两段整段返回):`team:eng:lingtai`
/// → `team:eng`,`project:x` → `project:x`。is_visible 内存谓词与 serve
/// role_for 兜底共用(两处同口径)。
pub fn two_seg_root(scope: &str) -> String {
    let mut segs = scope.split(':');
    let a = segs.next().unwrap_or_default();
    match segs.next() {
        Some(b) => format!("{a}:{b}"),
        None => a.to_string(),
    }
}

/// 行级可见性视图（M10-TA，R-M10-1；M48 四通道扩展）：某用户对记忆行的
/// 可见性上下文。
///
/// 可见谓词统一为 **四通道判定树**（spec §2.2，与 SQL 版同语义）：
/// ① **personal 通道**（不变）：`personal:<me>` 判主（三段子树取首段
///    owner——M32）或显式 ACL 行（显式行覆盖 personal 默认私有——R-M9-6
///    行 > 默认；行角色必 ≥ reader，故行存在即可见）；
/// ② **显式 ACL 行**精确命中 → 可见（行 > 档位，R-M9-6 保留）；
/// ③ **成员通道**（M48）：scope 落在本人任一成员根 `team:<name>` 子树内；
/// ④ **档位收紧**（M48）：两段根 ∈ private 根集合 → 不可见；
/// ⑤ 其余可见（internal 兜底 = 现状）。
/// 两个消费面同一语义：
/// - **SQL 版**（[`StoreBackend::list_memories_visible`]，列表端点）：
///   同语义谓词下推进 WHERE（ACL 判定走库内子查询；成员/档位通道走库内
///   team_members/scope_meta 子查询；private 收紧为 NOT EXISTS 反连接，
///   外层列限定 `memories.scope`——子查询内裸 `scope` 会被 m.scope 遮蔽），
///   分页窗口在过滤后的行集上取（分页精确）；
/// - **内存版**（检索融合后的行过滤，[`crate::Lingtai::hybrid_search_visible`]）：
///   以构造时携带的 ACL/成员/档位快照逐条判定（与 SQL 子查询同语义——双后端
///   参数化等价测试锁定）。
///
/// 等价前提（两通道判定的同构条件）：④ 内存版按两段根比对、SQL 版以
/// **substr 字节序等值**做子树反连接（根前缀等值 + 后随分隔符 `:` 单字符；
/// 与内存版/personal 通道 M10-B 同口径）——两者在 scope_meta 行为两段根
/// 全形时逐点重合（行契约见 [`ScopeMetaRow`]）；且根白名单 `%` 非法
/// （通配符）与冒号、`_` 合法——子树匹配非 LIKE，通配符语义不适用
/// （实证背景：`_` 根在 LIKE 单字符通配下会过匹配异团队根 fail-open，
/// R-M48 审查裁定 fix round 改 substr 口径；serve 写入面收口，行契约见
/// [`TeamMemberRow`]）。
///
/// 超管与无鉴权模式**不构造本视图**（调用方视图取值返回 None 走全可见
/// 原路径——单 token/无鉴权行为零漂移）。
#[derive(Debug, Clone)]
pub struct ScopeView {
    /// 视角用户(`[auth] tokens` 解析出的 username;`personal:<me>` 判主)。
    pub user: String,
    /// ACL 快照(内存谓词的行授权输入;SQL 版不消费——走库内子查询)。
    acl: Vec<AclRow>,
    /// 本人成员行快照(M48):成员通道输入;role 在 is_visible 不消费
    /// (可见性不分角色),role_for/is_member 消费。
    memberships: Vec<TeamMemberRow>,
    /// private 根集合快照(M48):档位收紧输入(两段根全形)。
    private_roots: Vec<String>,
}

impl ScopeView {
    /// 构造(M48 四参):快照由调用方每请求取一次——serve 侧 ScopeGuard
    /// 的复用模式(超管/无鉴权不构造本视图,语义不变)。
    pub fn new(
        user: impl Into<String>,
        acl: Vec<AclRow>,
        memberships: Vec<TeamMemberRow>,
        private_roots: Vec<String>,
    ) -> Self {
        Self {
            user: user.into(),
            acl,
            memberships,
            private_roots,
        }
    }

    /// 内存可见谓词(M48 四通道,spec §2.2;与 SQL 版同语义):
    /// ① personal 通道(不变):首段判主或显式行;
    /// ② 显式 ACL 行精确命中 → 可见(行 > 档位,R-M9-6 保留);
    /// ③ 成员通道(新):scope 落在本人任一成员根子树内;
    /// ④ 档位收紧(新):两段根 ∈ private 集合 → 不可见;
    /// ⑤ 否则可见(internal 兜底 = 现状)。
    pub fn is_visible(&self, scope: &str) -> bool {
        if let Some(rest) = scope.strip_prefix("personal:") {
            let owner = rest.split(':').next().unwrap_or_default();
            return owner == self.user
                || self
                    .acl
                    .iter()
                    .any(|r| r.scope == scope && r.user == self.user);
        }
        if self
            .acl
            .iter()
            .any(|r| r.scope == scope && r.user == self.user)
        {
            return true;
        }
        if self
            .memberships
            .iter()
            .any(|m| scope == m.team || scope.starts_with(&format!("{}:", m.team)))
        {
            return true;
        }
        let root = crate::backend::two_seg_root(scope);
        // (brief 原稿 iter().any(|r| *r == root) 触发 clippy manual_contains
        // ——-D warnings 硬门槛,contains 语义恒等改写)
        !self.private_roots.contains(&root)
    }

    /// private 根是否在飞（M48 §3 检索扩窗缓解）：非空 = 档位收紧过滤
    /// 将作用于检索候选池（融合后行过滤按 private 根剔除子树行）。检索
    /// 窗宽分支消费（lib.rs 融合路 prefilter / 纯 BM25 降级路 mult 两处
    /// "过滤在飞"触发面）——字段私有，读面以访问器收口（构造经
    /// [`ScopeView::new`]，同款分工）。
    pub fn private_roots_in_flight(&self) -> bool {
        !self.private_roots.is_empty()
    }
}

/// ACL 写入入参校验（两后端共用，保证等价口径）：scope/user 非空白、
/// role 可存储（reader|writer|admin——[`Role::None`] 不可入库）。
pub(crate) fn ensure_acl_input(scope: &str, user: &str, role: Role) -> Result<(), CoreError> {
    if scope.trim().is_empty() {
        return Err(CoreError::Invalid(
            "acl scope must not be empty".to_string(),
        ));
    }
    if user.trim().is_empty() {
        return Err(CoreError::Invalid("acl user must not be empty".to_string()));
    }
    if role == Role::None {
        return Err(CoreError::Invalid(
            "acl role `none` is not storable (allowed: reader | writer | admin)".to_string(),
        ));
    }
    Ok(())
}

/// users 行不存在（UPDATE/DELETE 命中 0 行）的统一错误（M15）：包成
/// [`CoreError::NotFound`]——serve 的 REST 面映射 404；两后端共用同口径。
pub(crate) fn ensure_user_exists(rows: usize, username: &str) -> anyhow::Result<()> {
    if rows == 0 {
        Err(anyhow::Error::new(CoreError::NotFound(format!(
            "user {username}"
        ))))
    } else {
        Ok(())
    }
}

/// scope 选择语义（M11，R-M11-2）：`?scope=team:eng*` 尾星语法 = **前缀
/// 递归匹配**（命中 `team:eng` 及其全部子树 scope）；无尾星 = 既有精确
/// 等值。三处消费面同一语义（由本类型归一）：
/// - 列表 SQL（两后端 `substr(scope, 1, :n) = :p`——substr 取**字符**窗、
///   等值按 BINARY 逐字节，与 Rust `str::starts_with` 同口径；不用 LIKE：
///   SQLite LIKE 对 ASCII 大小写不敏感会误命中 `Team:Eng`——M10-B 教训）；
/// - BM25 索引（tantivy RegexQuery：前缀转义 + `.*`，整 term 匹配）；
/// - knn 候选（两后端 SQL 同式下推）。
///
/// 纯星 `*`（空前缀）匹配一切 = 越权面，[`ScopeSel::parse`] 拒绝
/// （`CoreError::Invalid` → REST/MCP 400）。前缀只扩候选集：行级 ACL
/// 谓词（[`ScopeView`]）照逐行判（preflight A2，两层正交）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeSel {
    /// 精确等值（既有语义，无尾星）。
    Exact(String),
    /// 前缀匹配（尾星剥离后的前缀，非空）。
    Prefix(String),
}

impl ScopeSel {
    /// 解析 scope 参数串：尾星 → [`ScopeSel::Prefix`]（星前为空 →
    /// `Invalid`——纯星/空前缀 400，R-M11-2）；否则 → [`ScopeSel::Exact`]。
    /// 星只认尾位：`te*am` 中的星按字面字符参与精确等值（scope 字符集
    /// 实际不含星，等价于无命中，不构成第三种语义）。
    pub fn parse(raw: &str) -> Result<Self, CoreError> {
        match raw.strip_suffix('*') {
            None => Ok(Self::Exact(raw.to_string())),
            Some("") => Err(CoreError::Invalid(
                "scope `*` (empty prefix) would match every scope; \
                 omit the parameter instead"
                    .to_string(),
            )),
            Some(prefix) => Ok(Self::Prefix(prefix.to_string())),
        }
    }

    /// `Option<&str>` 便捷形态（None = 不过滤）。
    pub fn parse_opt(raw: Option<&str>) -> Result<Option<Self>, CoreError> {
        raw.map(Self::parse).transpose()
    }

    /// SQL 侧 substr 的窗宽（**字符数**：两后端 substr 对 text 均按字符
    /// 取窗，随后等值比较按字节——先取 N 个字符再逐字节比较前缀等价于
    /// `str::starts_with`，对任意 UTF-8 前缀成立）。
    pub fn prefix_window_chars(prefix: &str) -> i64 {
        prefix.chars().count() as i64
    }

    /// 内存判定（与 SQL/索引版同语义；测试与防御路径用）。
    pub fn matches(&self, scope: &str) -> bool {
        match self {
            Self::Exact(s) => s == scope,
            Self::Prefix(p) => scope.starts_with(p.as_str()),
        }
    }
}

/// created_at 时间区间（M13，spec §12.9-1）：`GET /api/memories` 与
/// `GET /api/search` 可选 `since`/`until` 查询参数的归一形态——**闭区间**、
/// 作用 `created_at`（记忆形成时间；R-M13-1：不用受审核/touch 干扰的
/// modified_at）。
///
/// 语义契约（两后端等价的根基）：
/// - **解析**：RFC3339 **必须带时区**（`Z` 或 `±hh:mm`；无时区/垃圾串 →
///   [`CoreError::Invalid`] → REST 400），先归一成 UTC 定宽形态
///   `YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ`（纳秒恒 9 位 + `Z`——与两后端写
///   created_at 的 `now_rfc3339` / `ts_str` 同款 chrono `SecondsFormat::Nanos`
///   形态），故 `+08:00` 与 `Z` 表达的同一时刻归一为同一字符串（跨时区
///   等价由测试锁定）。
/// - **比较**：定宽同形态字符串的字典序 = 时间序（M12 终审对 modified_at
///   同款核实；库内 created_at 恒为该形态——SQLite 写入恒走 `now_rfc3339`，
///   PG 读回经 `ts_str`，rollback 只回放行快照同源形态）。SQLite TEXT
///   列按字符串比较下推；PG TIMESTAMPTZ 列绑 [`Self::since_dt`] /
///   [`Self::until_dt`] 的 `DateTime<Utc>` 原生时刻比较（归一字符串解析
///   回 DateTime，自产物解析必成）。
/// - **亚 µs 语义**（R1）：PG TIMESTAMPTZ 只有 µs 分辨率（sqlx 编码向下
///   截整）。**下界的 PG 绑定值（[`Self::since_dt`]）亚 µs 分量向上取整
///   到下一 µs**——floor 会放松下界造成双后端/PG 两路分歧，ceil 使对
///   µs 对齐行（PG created_at 恒 µs 对齐）与 ns 精确比较逐 case 同判，
///   一致排除界下 sub-µs 滑窗内的行；归一串与上界绑定保留 ns 精度
///   （floor 对上界是收紧，与字典序同向，本就一致）。
/// - **空区间**：两界均缺 → [`Self::parse_opt`] 折叠为 `None`（调用方
///   过滤分支整体不进场，无参数零漂移）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TimeRange {
    /// 下界（含）：归一 UTC 定宽形态；None = 不设下限。
    pub since: Option<String>,
    /// 上界（含）：归一 UTC 定宽形态；None = 不设上限。
    pub until: Option<String>,
}

impl TimeRange {
    /// 解析 `since`/`until` 查询参数（None = 省略）：任一在场即解析并
    /// 归一；均省略 → `Ok(None)`（无过滤）。空串/纯空白、非法 RFC3339、
    /// 缺时区 → `Invalid`（REST 400；空参数严格式与 R-FU-2 同口径）。
    pub fn parse_opt(since: Option<&str>, until: Option<&str>) -> Result<Option<Self>, CoreError> {
        if since.is_none() && until.is_none() {
            return Ok(None);
        }
        let since = since.map(|s| normalize_bound("since", s)).transpose()?;
        let until = until.map(|s| normalize_bound("until", s)).transpose()?;
        Ok(Some(Self { since, until }))
    }

    /// M60（R-M60-1/2）：改写产物时间构造器——LLM 改写次行 `TIME:` 协议的
    /// 两段（已剥前缀与竖线）。各段过 [`normalize_bound`]（RFC3339 带时区
    /// 强制 + UTC 定宽归一）；任一段非法 → None；两段皆缺 → None（恒真
    /// 区间对过滤无意义，等价弃档）；倒挂（since > until）→ None（不可信
    /// 弃用，fail-open 由调用方回落无时间过滤）。
    pub fn from_rewrite_pair(since: Option<&str>, until: Option<&str>) -> Option<Self> {
        let since = since
            .map(|s| normalize_bound("since", s))
            .transpose()
            .ok()?;
        let until = until
            .map(|s| normalize_bound("until", s))
            .transpose()
            .ok()?;
        if since.is_none() && until.is_none() {
            return None;
        }
        if let (Some(s), Some(u)) = (&since, &until) {
            if s > u {
                return None;
            }
        }
        Some(Self { since, until })
    }

    /// 两界均缺（恒真区间）——防御性判定用（[`Self::parse_opt`] 的 None
    /// 折叠已使 `Some` 自带至少一界，此口供独立构造的区间兜底）。
    pub fn is_empty(&self) -> bool {
        self.since.is_none() && self.until.is_none()
    }

    /// 内存闭区间判定（与两后端 SQL 下推同语义）：库内规范形态的
    /// created_at 定宽字典序比较。候选缺项/非规范形态按字符串序如实
    /// 比较——与 SQLite 列比较口径一致（fail-closed 由调用方缺项剔除
    /// 承担，本口只判值）。
    pub fn contains_created(&self, created_at: &str) -> bool {
        if let Some(s) = &self.since {
            if created_at < s.as_str() {
                return false;
            }
        }
        if let Some(u) = &self.until {
            if created_at > u.as_str() {
                return false;
            }
        }
        true
    }

    /// PG 绑定形态（TIMESTAMPTZ 时刻比较）：下界归一串解析回
    /// `DateTime<Utc>`，**亚 µs 分量向上取整到下一 µs**（R1）——PG
    /// TIMESTAMPTZ 只有 µs 分辨率且 sqlx 编码向下截整：floor 会**放松**
    /// 下界（界下同 µs 滑窗内的 µs 对齐行被 PG SQL 路误含，而 SQLite
    /// 字典序与融合前 retain 路正确排除——双后端、PG 内部两路互不一致）；
    /// ceil 把下界收到 µs 格点上，对 µs 对齐行（PG 侧 created_at 恒为
    /// µs 对齐）与 ns 精确比较**逐 case 同判**，两后端、两路一致地排除
    /// 界下 sub-µs 滑窗内的行。µs 对齐入参不受影响（取整幂等）。
    pub fn since_dt(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.since
            .as_deref()
            .map(|s| ceil_to_microsecond(bound_dt(s)))
    }

    /// PG 绑定形态：上界（**不取整**——floor 对上界是收紧，与 SQLite
    /// 字典序同向排除，两后端本就一致；ns 精度保留）。
    pub fn until_dt(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.until.as_deref().map(bound_dt)
    }
}

/// 单界归一：RFC3339（带时区）→ UTC 定宽形态（ns 精度保留）；否则
/// `Invalid`。亚 µs 分量的处置不在本层（见 [`TimeRange::since_dt`] 的
/// 绑定层取整——归一层保持 ns 精确使「since = 行 created_at 原串」的
/// 闭区间惯例在 sqlite 亚 µs 行上仍然成立）。
///
/// `pub`（M57 Part B）：REST `GET /api/memories/{id}?at=` 的归一复用本
/// 口（`field` 传 `"at"` 使错误文案指向实参）——与 since/until 同一口径
/// 单点收口，serve 不另立归一实现。
pub fn normalize_bound(field: &str, raw: &str) -> Result<String, CoreError> {
    let t = chrono::DateTime::parse_from_rfc3339(raw).map_err(|e| {
        CoreError::Invalid(format!(
            "parameter `{field}` must be RFC3339 with a timezone offset \
             (e.g. 2026-11-18T00:00:00Z or 2026-11-18T08:00:00+08:00): {e}"
        ))
    })?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// （M83，R-M83-1）保留期截止串：`now`（RFC3339 归一串）减
/// `retention_days` 天再归一 Z 纳秒形态——与 `transcripts.at` 同形，
/// 字典序即时间序（候选谓词 `at < cutoff` 直比）。两后端共用（cutoff
/// 计算与后端无关，单点防口径漂移）。
pub(crate) fn retention_cutoff(now_rfc3339: &str, retention_days: u32) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(now_rfc3339)
        .map_err(|e| CoreError::Invalid(format!("now must be RFC3339: {e}")))?;
    // M83 快审修复：retention_days 未钳上界（u32 全域收）——巨值（≳95M
    // 天）chrono Sub 越界 panic，而调度任务 JoinHandle 被弃、静默死。改
    // checked：越界（保留期超出可表达范围）回退 epoch——cutoff 取 1970
    // 后现实库无 `at < 1970` 行 → 恒零候选，语义 = 保留期视为无穷不清。
    let cutoff = t
        .with_timezone(&chrono::Utc)
        .checked_sub_signed(chrono::Duration::days(i64::from(retention_days)))
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap());
    Ok(cutoff.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// （M85，R-M85-3，A1 记忆级 TTL）写入面 expires_at 归一：RFC3339 解析
/// → UTC Z 纳秒定长串（与库内 created_at/modified_at 同形——sqlite TEXT
/// 字典序即时间序、谓词直比）。非法形态 `Invalid`（REST 400 / MCP 工具
/// 错——fail-fast 不静默落永续）。两后端共用（归一与后端无关，单点防
/// 口径漂移——[`retention_cutoff`] 同族）。PG 侧绑定时由
/// `parse_from_rfc3339` 再转 TIMESTAMPTZ（自产物解析必成）。
pub fn normalize_expires_at(raw: &str) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(raw)
        .map_err(|e| CoreError::Invalid(format!("expires_at must be RFC3339: {e}")))?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// （M96 T4，R-M96-T1a，spec §三）写入面 trigger_at 归一：RFC3339 解析
/// → UTC Z 纳秒定长串（[`normalize_expires_at`] 同族同形——sqlite TEXT
/// 字典序即时间序，due 谓词 `trigger_at <= now` 直比不偏斜；消除
/// `...:00Z` vs `...:00.000000001Z` 同秒形态偏斜 + 双后端入参形态统一
/// ——PG TIMESTAMPTZ 原生比较本免疫，统一是行为等价的前提）。非法形态
/// `Invalid`（REST 400 / MCP 工具错——fail-fast 不静默落普通记忆）。
/// **不校验必须未来**——过去时间合法 = 立即触发，是特性不是错误
/// （spec §三）。调用面三口单点：[`crate::Lingtai::add`]（add 键——
/// direct/rest/dream/import 统一覆盖）+ serve PATCH / upsert 编辑面
/// （update 路径 store 不再归一）。
pub fn normalize_trigger_at(raw: &str) -> anyhow::Result<String> {
    let t = chrono::DateTime::parse_from_rfc3339(raw)
        .map_err(|e| CoreError::Invalid(format!("trigger_at must be RFC3339: {e}")))?;
    Ok(t.with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
}

/// （M96 T2，spec §四/§七）due 面时刻入参解析：RFC3339 → `DateTime<Utc>`
/// （两后端共用单点，防口径漂移——[`retention_cutoff`] /
/// [`normalize_expires_at`] 同族）。调用方是 serve 扫描循环与 stats 面
/// （传服务端 now）；非法形态 `Invalid` fail-fast（调度循环 warn 下轮
/// 重试，不静默错窗）。sqlite 侧再归一 Z 纳秒定长串做 TEXT 字典序比较；
/// PG 侧原生 TIMESTAMPTZ 绑定。
pub(crate) fn parse_due_now(raw: &str) -> anyhow::Result<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|t| t.with_timezone(&chrono::Utc))
        .map_err(|e| CoreError::Invalid(format!("now must be RFC3339: {e}")).into())
}

/// 归一串 → `DateTime<Utc>`（PG 绑定用；自产物解析必成，expect 防未来
/// 形态漂移——炸在测试而非静默错序）。
fn bound_dt(s: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(s)
        .expect("self-produced canonical RFC3339 bound")
        .with_timezone(&chrono::Utc)
}

/// 亚 µs 分量向上取整到下一 µs（R1，PG 下界绑定专用；µs 对齐幂等）。
fn ceil_to_microsecond(t: chrono::DateTime<chrono::Utc>) -> chrono::DateTime<chrono::Utc> {
    let sub_us = t.timestamp_subsec_nanos() % 1_000;
    if sub_us == 0 {
        t
    } else {
        t + chrono::TimeDelta::nanoseconds(i64::from(1_000 - sub_us))
    }
}

/// KNN pre-filter（R-M4-1）：[`crate::index::MemFilter`] 的引擎侧归一形态
/// ——type/scope 原样 + 可见状态集（`MemFilter::knn_filter` 归一：显式
/// active/pending → 单状态；未指定 → {active, pending}；conflict/archived
/// → 空集，KNN 不可见，与检索可见性同口径）。
///
/// 语义契约：`knn` 带 filter 返回的是**过滤后**的 top-k——被过滤项不再
/// 占用 k 个槽位（R-M4-1 修的就是"过滤项占满 top-k 窗口时窗口外合格项
/// 丢失"）。两后端各自取最优解：PG 把过滤下推进 KNN SQL（JOIN memories，
/// pgvector 0.8 迭代扫描语义）；SQLite 侧 sqlite-vec over-fetch 迭代扩窗
/// （k→3k→9k 上限，窗内过滤后仍不足即真不足）。
///
/// M11 起持 [`ScopeSel`]：`scope` 字段可携带尾星前缀语法（`team:eng*`），
/// 由各后端 knn 下推同语义（R-M11-2）。M62（R-M62-4）起 `type_`/`scope`
/// 列表化（诚实 IN 语义）：字段内列表 = OR（任一命中），跨字段 = AND，
/// `None` = 不过滤；scope 每段独立星语法（段级 [`ScopeSel::parse`]
/// 沿用），单值 `vec![x]` 与旧单值同语义（零漂移，R-M62-5）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnnFilter {
    pub type_: Option<Vec<MemoryType>>,
    /// 原样透传的 scope 段列表——每段可携带尾星（`team:eng*` = 前缀
    /// 匹配），语义由 [`ScopeSel::parse`] 逐段归一（R-M11-2；M62 列表化）。
    pub scope: Option<Vec<String>>,
    /// 可见状态集；空集 = 无可见行（conflict/archived 归一结果）。
    pub statuses: Vec<MemoryStatus>,
}

impl KnnFilter {
    /// 检索缺省可见性（active|pending，type/scope 不过滤）——与
    /// `MemFilter::default()` 的可见语义一致；直调 knn 的测试/工具路径用。
    pub fn visible() -> Self {
        Self {
            type_: None,
            scope: None,
            statuses: vec![MemoryStatus::Active, MemoryStatus::Pending],
        }
    }
}

/// `/api/stats` 的计数聚合（M7-T2）：单条聚合查询（GROUP BY/COUNT 下推，
/// 不逐行拉回 Rust 计数）的读侧产物。`memories_by_type` / `by_status`
/// 只含**在场取值**（GROUP BY 语义，零计数取值不出现），按 key 升序
/// （Rust 侧归一，两后端同形）——双后端参数化等价测试直接比整个结构。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatsCounts {
    pub memories_total: u64,
    pub memories_by_type: Vec<(String, u64)>,
    pub memories_by_status: Vec<(String, u64)>,
    pub transcripts: u64,
    pub vectors: u64,
}

/// `gen_cache` 行（M13-TB，v7 表）：服务端生成物缓存（当前唯一消费方是
/// L0 会话摘要 `/api/l0`）。`payload` 为调用方自定义的 JSON 载荷字符串，
/// `fingerprint` 为输入指纹（缓存命中判据），`updated_at` 为 RFC3339 写入
/// 时间（审计参考，不参与命中判定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenCacheRow {
    pub payload: String,
    pub fingerprint: String,
    pub updated_at: String,
}

/// events 行（M30-T6，spec §B4 观测面）：完整事件行的读取形态——
/// [`StoreBackend::list_recent_events`] 只回 `(id, kind, actor, at)` 四元组
/// （不含 payload），`/review` 自动批准段需要 payload 里的 memory_id/
/// pipeline/reason，故本结构按行整读（沿 [`Edge`]/[`GenCacheRow`] 的
/// 读行结构先例）。`at` 为 RFC3339 UTC 串（PG 侧经 `ts_str` 归一同形态）；
/// `payload` 为解析后的 JSON 值（TEXT/JSONB 落库形态由各后端解码）。
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: String,
    pub kind: String,
    pub actor: String,
    pub payload: serde_json::Value,
    pub at: String,
}

/// `users` 行（M15，spec §12.11-1，v8 表）——**不含 `token_hash`**：管理面
/// （列表/详情）与认证查询的返回都只消费身份与状态字段；hash 是凭证等价物
/// （高熵 token 的 sha256），除认证等值匹配外不向任何调用方外泄（R-M15-1：
/// 明文 token 永不落库，hash 也不出门）。M50（v16）起 hash 迁 `user_tokens`
/// 多 token 表（见 [`TokenRecord`]），本结构不含 hash 的口径不变。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    /// 用户名（主键；白名单 `^[a-z0-9][a-z0-9_-]{0,31}$` 在 serve 写入面收口）。
    pub username: String,
    /// 全局超管（旁路一切 scope ACL；与 scope_acl 的范围授权两层正交）。
    pub is_admin: bool,
    /// 姓名（v24，管理面人读档案；None = 未设——认证/授权语义不参与）。
    pub display_name: Option<String>,
    /// 邮箱（v24，管理面人读档案；None = 未设——通知外发等消费面递延）。
    pub email: Option<String>,
    /// RFC3339 创建时间。
    pub created_at: String,
    /// RFC3339 软禁用时间（None = 启用中；禁用即认证失效）。
    pub disabled_at: Option<String>,
}

/// `user_tokens` 行（M50，spec §2，v16 表；M54 v17 增到期列）——**不含
/// `token_hash`**（沿 [`UserRecord`] 同口径：hash 是凭证机密面，列表/管理面
/// 永不外泄；结构体没有 hash 字段 = 编译期锁死泄漏面）。id 是吊销的定向键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenRecord {
    /// 行 id（SQLite `INTEGER PRIMARY KEY` / PG `BIGSERIAL`；两后端 i64 同形）。
    pub id: i64,
    /// 令牌标签（人读用途面：LDAP 登录带 label、CLI 缺省 `hostname -s`；
    /// 固定形态：迁移行 `"migrated"`、reset 行 `"reset"`、建号行 `"created"`）。
    pub label: String,
    /// RFC3339 签发时间。
    pub created_at: String,
    /// RFC3339 UTC 到期时间（M54 SEC-1，v17 列；None = 永久）。与
    /// `created_at` 同格式同精度（固定 9 位纳秒定长）——同格式 RFC3339
    /// UTC 串的差异只落在数字位，**字典序即时间序**，过滤比较按字符串序
    /// 进行（now 由 Rust 侧现算绑定，不落 DB 时钟——双后端无时区漂移面）。
    pub expires_at: Option<String>,
}

/// `webhooks` 行（M64，spec 2026-11-27，v19 表）——事件外发订阅。与
/// [`UserRecord`] 的「hash 不出门」不同口径：`secret` 是**须送达接收方**
/// 的 HMAC 共享密钥（哈希即无法投递），故明文随行——脱敏边界在 serve
/// 管理面（列表只回尾 4 位）；`kinds` 为订阅过滤（空 = 全部；条目支持
/// `prefix.*` 通配，匹配在 serve 投递面）。`last_delivered_id` 是投递
/// 游标（拉取游标调度器 R-M64-1：create 时 = 当时最大 event id，新订阅
/// 从创建时刻起不回放历史）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookRecord {
    /// 行 id（ULID）。
    pub id: String,
    /// 接收端点（http/https；校验在 serve 写入面收口）。
    pub url: String,
    /// HMAC-SHA256 签名密钥（明文行存，R-M64-4）。
    pub secret: String,
    /// 订阅过滤（空 = 全部；`prefix.*` 通配）。
    pub kinds: Vec<String>,
    /// 启用态（false = 调度器跳过，行保留）。
    pub enabled: bool,
    /// 投递游标（最后成功投递的 event id；空串 = 尚无投递）。
    pub last_delivered_id: String,
    /// RFC3339 创建时间。
    pub created_at: String,
}

/// M14 替换三态（spec §12.10-1，R-M14-1）：同 (machine, session_id)
/// 重捕获时新旧行内容的纯字节判定，无启发式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceKind {
    /// 内容逐字节相同（同内容重报）。
    Unchanged,
    /// 新内容以旧内容为前缀（会话续写）。
    Growth,
    /// 其余一切（回退/收缩/分叉/改写）——唯一触发软失效联动的态
    /// （spec §12.10-2；Unchanged/Growth 不失效不重编码联动）。
    Rewrite,
}

impl ReplaceKind {
    /// 纯字节三态判定：等值优先（同串同时是前缀，须先判等）→
    /// [`Self::Unchanged`]；new 以 old 为前缀 → [`Self::Growth`]；
    /// 其余（含收缩——old 不再是 new 的前缀）→ [`Self::Rewrite`]。
    pub fn classify(old: &str, new: &str) -> Self {
        if old == new {
            Self::Unchanged
        } else if new.starts_with(old) {
            Self::Growth
        } else {
            Self::Rewrite
        }
    }
}

/// [`StoreBackend::upsert_transcript_tristate`] 的返回（M14，
/// spec §12.10-1）：新落库记录（与 [`StoreBackend::upsert_transcript`]
/// 同语义产物）+ 被替换旧记录与三态判定——同 (owner, machine, session_id)
/// 无旧行（首次上传）时 `replaced = None`。捕获路径持 `Rewrite` 判定
/// 调 [`crate::Lingtai::invalidate_transcript_memories`] 执行软失效联动。
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptUpsert {
    pub record: TranscriptRecord,
    pub replaced: Option<(TranscriptRecord, ReplaceKind)>,
}

/// （M53，spec §13）transcripts 列表过滤栈：等值×4（owner/machine/
/// session_id/project）+ `query` 子串 + `at` 闭区间（[`TimeRange`]）。
/// 全 `None` 不参与过滤（恒真）；`query` 为**原始子串**（大小写不敏感
/// 口径由两后端 LIKE/ILIKE 天然对齐，ASCII 域锁定），通配符按字面——
/// 转义在实现内经 [`escape_like`] 单点收口（`%`/`_`/`\` 前加 `\` +
/// `ESCAPE '\'`，两后端共用同一事实源）；空串 `query` 视同缺省。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TranscriptFilter {
    pub owner: Option<String>,
    pub machine: Option<String>,
    pub session_id: Option<String>,
    pub project: Option<String>,
    pub query: Option<String>,
    pub range: Option<TimeRange>,
    /// M83（R-M83-7）：tombstone 行默认缺席；`true` 显式可见（治理巡检面）。
    pub include_purged: bool,
}

/// （M53，spec §13）transcripts 摘要投影行——content 不出库：`excerpt`
/// = 前 200 字符、`content_len` = 字符数（两后端 substr/length 均按
/// 字符非字节，中文同口径）；`at` 为库内归一 RFC3339 UTC 串（与
/// [`TranscriptRecord::at`] 同形）。全文经
/// [`StoreBackend::get_transcript`] 下钻。
///
/// `Serialize`（M53 Task 2）：serve `GET /api/transcripts` 的裸数组响应
/// 直投本投影（字段名原样——id/owner/machine/project/session_id/agent/
/// at/excerpt/content_len；M83 purged 行附 purged_at；M86 起恒附
/// untrusted 位——additive）。
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TranscriptSummary {
    pub id: String,
    pub owner: String,
    pub machine: String,
    pub project: String,
    pub session_id: String,
    pub agent: String,
    pub at: String,
    pub excerpt: String,
    pub content_len: i64,
    /// M83（R-M83-2）：tombstone 时刻——**仅 purged 行序列化该键**（skip
    /// None：M53 裸数组九键 wire 形状零漂移，活行不带 `purged_at: null`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purged_at: Option<String>,
    /// M86（A6，spec 2026-11-28）：外部上下文标记位（additive 键——十键
    /// wire 形状；true = 不可信会话，encode 门排除但读面照常）。
    pub untrusted: bool,
}

/// （M53）LIKE 子串匹配的字面转义（单一事实源，sqlite `LIKE` / pg
/// `ILIKE` 共用）：`%`/`_`/`\` 前加 `\`，配合 `ESCAPE '\'` 使三者按
/// 字面匹配——否则 `%`/`_` 是通配符（过匹配），PG 侧 `\` 还是缺省
/// 转义符（欠匹配），两后端在三种字符上口径漂移。
pub fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// （M91 T5）段 session_id `{key}-w{nnn}` 解析（单一事实源，sqlite/pg
/// 两后端的 [`StoreBackend::transcript_neighbors`] 共用）：`rsplit_once
/// ("-w")` 只剥**末位**窗编号分量，返回 `(key, w)`；末位分量非纯数字
/// （如 `x-wiki`）、空分量或无 `-w` 分量的原生形态 → `None`（非 ingest
/// 段落，不参与邻扩）。与 lib.rs `session_key_of` 同键域（会话级重排的
/// 分组键）。
pub(crate) fn parse_segment_session_id(session_id: &str) -> Option<(&str, u64)> {
    let (key, suffix) = session_id.rsplit_once("-w")?;
    if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    suffix.parse::<u64>().ok().map(|w| (key, w))
}

/// `memory_edges` 行（M21，spec §12.17，R-M21-1）：memory↔memory 的
/// **无类型加权无向边**——`(src_id, dst_id)` 主键按 canonical 存储序
/// （字典序小者为 src，[`canonical_edge`]——防 A→B/B→A 双向重复，任意
/// 查询面对称）；`weight ∈ (0,1]` 关联强度（产边方给定：LLM 确认值或
/// 规则降级恒 0.5）；`reason` 记产边依据（规则候选来源/LLM 判定摘录，
/// 审计可解释）。类型化边（SIMILAR/EVOLVES/RELATES）递延——加 `kind`
/// 列 additive 远期可补（R-M21-1）。
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub src_id: String,
    pub dst_id: String,
    pub weight: f64,
    pub reason: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// [`StoreBackend::replace_edges`] 的写入入参（M21）：dst 侧端点 + 权重
/// 与依据（src 由方法签名携带；实际落库前经 [`canonical_edge`] 归一到
/// canonical 存储序）。
#[derive(Debug, Clone, PartialEq)]
pub struct NewEdge {
    pub dst_id: String,
    pub weight: f64,
    pub reason: String,
}

/// 无向边的 canonical 存储序（M21，R-M21-1）：两端 id 字典序小者为
/// src——写入路径统一经此归一，库内每条无向边至多一行（`(src_id,
/// dst_id)` 主键防双向重复）。纯函数：link pass 候选产边（Task 2）与
/// 存储写入共用同一判定源，防两侧序判定漂移。
pub fn canonical_edge(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

/// `replace_edges` 写入入参校验（M21，两后端共用等价口径——
/// [`ensure_acl_input`] 先例）：weight ∈ (0,1]（与表级 CHECK 同式，
/// 错误文案双后端统一「weight 须 ∈ (0,1]」）、无自环、批内无重复 dst
/// （canonical 主键下重复即约束冲突，提前明确报错不静默）。
pub(crate) fn ensure_edge_input(src_id: &str, edges: &[NewEdge]) -> Result<(), CoreError> {
    for e in edges {
        if e.dst_id == src_id {
            return Err(CoreError::Invalid(format!(
                "edge self-loop on memory {src_id} 拒绝（无向边两端须为不同记忆）"
            )));
        }
        if !(e.weight > 0.0 && e.weight <= 1.0) {
            return Err(CoreError::Invalid(format!(
                "edge weight {} 须 ∈ (0,1]（memory {src_id} → {}）",
                e.weight, e.dst_id
            )));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for e in edges {
        if !seen.insert(e.dst_id.as_str()) {
            return Err(CoreError::Invalid(format!(
                "同批重复边端点 {}（src {src_id}，批内至多一条——canonical 主键）",
                e.dst_id
            )));
        }
    }
    Ok(())
}

/// `edges_for` 的 hops 域校验（M21，两后端共用）：1..=2 之外明确报错
/// ——递归 CTE 的 2 跳钳制（深链爆炸防线，R-M21-6），0 同为非法。
pub(crate) fn ensure_edge_hops(hops: u32) -> Result<(), CoreError> {
    if (1..=2).contains(&hops) {
        Ok(())
    } else {
        Err(CoreError::Invalid(format!(
            "edges_for hops = {hops} 越界（须 1..=2——递归 CTE 2 跳钳制，R-M21-6）"
        )))
    }
}

/// 边两端 scope 一致性校验（M21，R-M21-5 租户口径，两后端共用）：
/// `scope_of` 为调用方在**同一事务/连接**上预取的 id → scope 查询闭包；
/// 任一端点不在场（无 scope）→ 明确报错（边端点须为在场记忆，防悬空
/// 边绕过 scope 纪律）；两端 scope 不一致 → 拒绝，**错误文案含两端
/// scope**（M18 租户口径）。
pub(crate) fn ensure_edge_scopes(
    src_id: &str,
    edges: &[NewEdge],
    scope_of: impl Fn(&str) -> Option<String>,
) -> Result<(), CoreError> {
    let src_scope = scope_of(src_id).ok_or_else(|| {
        CoreError::Invalid(format!(
            "edge 端点记忆 {src_id} 不存在（边两端须为在场记忆，拒绝悬空边）"
        ))
    })?;
    for e in edges {
        let dst_scope = scope_of(&e.dst_id).ok_or_else(|| {
            CoreError::Invalid(format!(
                "edge 端点记忆 {} 不存在（边两端须为在场记忆，拒绝悬空边）",
                e.dst_id
            ))
        })?;
        if dst_scope != src_scope {
            return Err(CoreError::Invalid(format!(
                "edge ({src_id} → {}) 跨 scope 拒绝：两端 scope 不一致\
                 （{src_scope} vs {dst_scope}，R-M21-5 租户口径）",
                e.dst_id
            )));
        }
    }
    Ok(())
}

// ---- M46（spec 2026-11-24 实体图谱）：实体-关系图行形态与校验 ----

/// `entities` 行（M46，spec §2.1）：实体-关系图的**节点**——人/项目/
/// 技术/模块/决策主题等抽取面名词。`name` 为**规范化形态**（大小写
/// 折叠，[`normalize_entity_name`]）——存储即归一、查询同归一（写入与
/// 匹配两侧共用同一判定源，[`canonical_edge`] 的先例）；`type` 可空
/// （抽取 prompt 不保证分类，None = 未分类）；`(scope, name)` 唯一
/// ——同 scope 同规范化名至多一行（幂等合并的库级不变量，M18 scope
/// 纪律：跨 scope 同名是不同实体行）。
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub id: String,
    /// 规范化名（存储即归一形态；原始大小写形态不保留——消费面按需经
    /// `source_memory_id` 回读原文，本层只存合并键）。
    pub name: String,
    pub scope: String,
    /// 实体类型（人/项目/技术……；None = 未分类）。
    pub type_: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// `entity_relations` 行（M46，spec §2.1）：**有向**类型化三元组
/// `subject → predicate → object`。**不做 canonical 方向折叠**（与
/// [`Edge`] 的无向 canonical 存储序有意相左——关系语义携带方向载荷，
/// 「A 迁移到 B」与「B 迁移到 A」是两条不同事实，spec §2.1 明确）；
/// `(src_id, dst_id, predicate, source_memory_id)` 主键——同源同谓同对
/// 幂等（重复抽取不重复建边）；`source_memory_id` **溯源**（lingtai
/// 特色：审计/消歧翻案依赖，Mem0 无此）；`scope` 冗余列供邻接遍历
/// 逐步过滤（M18：跨 scope 实体不可作中介）。
#[derive(Debug, Clone, PartialEq)]
pub struct Relation {
    pub src_id: String,
    pub dst_id: String,
    /// 短动词/介词短语形态的关系谓词（抽取 prompt 约束）。
    pub predicate: String,
    /// 溯源记忆 id（三元组的证据行——审计下钻与消费面的状态标注源）。
    pub source_memory_id: String,
    pub scope: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// 实体名规范化（M46 起步口径，spec §2.1）：**大小写折叠**（Unicode
/// `to_lowercase`——ASCII 域内即 ASCII 折叠，CJK 恒等），其余归一
/// （trim/空白折叠/NFKC/别名表）**递延**——消歧最难面从简起步，质量
/// 读数后再议（spec §2.2 实体合并裁定）。写入
/// （[`StoreBackend::upsert_entity`]）与查询
/// （[`StoreBackend::entities_for`]）两侧共用本函数，防两侧归一漂移。
pub fn normalize_entity_name(name: &str) -> String {
    name.to_lowercase()
}

/// 实体图谱面的 scope 入参校验（两后端共用等价口径——[`ensure_acl_input`]
/// 先例）：scope 非空白（空 scope 无租户语义，严格式拒绝——R-FU-2 空
/// 参数同口径；读写两面共用）。
pub(crate) fn ensure_scope_input(scope: &str) -> Result<(), CoreError> {
    if scope.trim().is_empty() {
        return Err(CoreError::Invalid(
            "entity graph scope must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// `upsert_entity` 写入入参校验（两后端共用）：归一名非空白（空名实体
/// 无合并意义）+ scope 非空白（[`ensure_scope_input`]）。
pub(crate) fn ensure_entity_input(name: &str, scope: &str) -> Result<(), CoreError> {
    ensure_scope_input(scope)?;
    if name.trim().is_empty() {
        return Err(CoreError::Invalid(
            "entity name must not be empty (after normalization)".to_string(),
        ));
    }
    Ok(())
}

/// `get_memory_as_of` 入参校验（M57 Part B，两后端共用等价口径——
/// [`ensure_scope_input`] 先例）：id 与 at 均非空白。at 的 RFC3339 归一
/// 在 REST 层做（[`TimeRange::parse_opt`] 的 normalize_bound 口径）——
/// store 层收已归一定宽串，此处只拒空（空参数严格式与 R-FU-2 同口径）。
pub(crate) fn ensure_asof_input(id: &str, at: &str) -> Result<(), CoreError> {
    if id.trim().is_empty() || at.trim().is_empty() {
        return Err(CoreError::Invalid(
            "as-of read requires non-empty id and at".to_string(),
        ));
    }
    Ok(())
}

/// 别名名值校验（M57 Part A，两后端共用——link/resolve 共用口径）：
/// 归一后非空白（空别名无解析意义；[`normalize_entity_name`] 不动空白，
/// trim 判空与 [`ensure_entity_input`] 的 name 面同口径）。
pub(crate) fn ensure_alias_name(alias: &str) -> Result<(), CoreError> {
    if alias.trim().is_empty() {
        return Err(CoreError::Invalid(
            "entity alias must not be empty (after normalization)".to_string(),
        ));
    }
    Ok(())
}

/// `link_entity_alias` 写入入参校验（M57 Part A，R-M57-3，两后端共用——
/// [`ensure_entity_input`] 惯例）：canonical_id / alias（归一后）/ source
/// 均非空白 + scope 非空白（[`ensure_scope_input`]）。source 是写者标记
/// （provenance-on-every-mapping 惯例——v1 唯一写者 dream.entity；空白
/// 无溯源意义）。
pub(crate) fn ensure_alias_input(
    canonical_id: &str,
    alias: &str,
    scope: &str,
    source: &str,
) -> Result<(), CoreError> {
    ensure_scope_input(scope)?;
    ensure_alias_name(alias)?;
    if canonical_id.trim().is_empty() {
        return Err(CoreError::Invalid(
            "canonical entity id must not be empty".to_string(),
        ));
    }
    if source.trim().is_empty() {
        return Err(CoreError::Invalid(
            "alias source must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// `insert_relation` 写入入参校验（两后端共用——[`ensure_edge_input`]
/// 先例）：无自环（src == dst 的自指三元组是抽取伪影，拒绝）、predicate
/// 非空白（空谓词的三元组无语义）。
pub(crate) fn ensure_relation_input(
    src_id: &str,
    dst_id: &str,
    predicate: &str,
) -> Result<(), CoreError> {
    if src_id == dst_id {
        return Err(CoreError::Invalid(format!(
            "relation self-loop on entity {src_id} 拒绝（三元组两端须为不同实体）"
        )));
    }
    if predicate.trim().is_empty() {
        return Err(CoreError::Invalid(
            "relation predicate must not be empty".to_string(),
        ));
    }
    Ok(())
}

/// 关系三方 scope 一致性校验（M46，M18 租户口径——[`ensure_edge_scopes`]
/// 先例的两端实体 + 溯源记忆扩展）：`entity_scope_of` / `memory_scope_of`
/// 为调用方在**同一事务/连接**上预取的 id → scope 查询闭包；任一方不在
/// 场 → 明确报错（悬空关系/悬空溯源拒绝——防绕过 scope 纪律写暗数据）；
/// 任一方 scope 与关系声明的 `scope` 不一致 → 拒绝，**错误文案含两侧
/// scope 值**（M18 口径）。
pub(crate) fn ensure_relation_scopes(
    src_id: &str,
    dst_id: &str,
    source_memory_id: &str,
    scope: &str,
    entity_scope_of: impl Fn(&str) -> Option<String>,
    memory_scope_of: impl Fn(&str) -> Option<String>,
) -> Result<(), CoreError> {
    for (side, id) in [("src", src_id), ("dst", dst_id)] {
        let es = entity_scope_of(id).ok_or_else(|| {
            CoreError::Invalid(format!(
                "relation {side} 实体 {id} 不存在（关系两端须为在场实体，拒绝悬空关系）"
            ))
        })?;
        if es != scope {
            return Err(CoreError::Invalid(format!(
                "relation ({src_id} → {dst_id}) 跨 scope 拒绝：{side} 实体 scope 不一致\
                 （{scope} vs {es}，M18 租户口径）"
            )));
        }
    }
    let ms = memory_scope_of(source_memory_id).ok_or_else(|| {
        CoreError::Invalid(format!(
            "relation 溯源记忆 {source_memory_id} 不存在（关系须溯源到在场记忆）"
        ))
    })?;
    if ms != scope {
        return Err(CoreError::Invalid(format!(
            "relation ({src_id} → {dst_id}) 溯源跨 scope 拒绝：\
             source_memory scope 不一致（{scope} vs {ms}，M18 租户口径）"
        )));
    }
    Ok(())
}

// ---- M46：handoffs 交接单共用校验（两后端同口径，ensure_edge_input 先例） ----

/// 机器/代理身份的"视为相同"判定（M46 同工作位判定原语）：两侧相等 →
/// 相同；任一侧 `None`（未声明）→ 视为相同（放行判定从严只能靠两侧
/// **同时在场且不等**才能证明"确实换了工作位"）。
pub(crate) fn handoff_identity_eq(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

/// username 形态白名单（M46 redirect 面）：`^[a-z0-9][a-z0-9_-]{0,31}$`
/// ——小写字母/数字开头，可含连字符与下划线，至多 32 字符。与 serve
/// `auth::valid_username` 逐字同口径（依赖方向 serve → core，core 不能
/// 反向引用，故此处收口 DAO 面校验的副本；serve 面另有同形测试矩阵）。
pub(crate) fn valid_username_shape(u: &str) -> bool {
    let mut chars = u.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    let mut len = 1usize;
    for c in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
            return false;
        }
        len += 1;
        if len > 32 {
            return false;
        }
    }
    true
}

/// `create_handoff` 写入入参校验（M46，两后端共用等价口径）。同函数内
/// 收口（全部 [`CoreError::Invalid`]）：
/// - from/to 身份非空（serve 鉴权面填装，防御直连的空身份行）；
/// - **同工作位拒绝**：`from_user == to_user` 且 machine/agent 均未
///   "明确换新"（[`handoff_identity_eq`]）——同人跨机/跨代理才可交接；
/// - `note` 须为对象且四键齐（state/decisions/next_steps/pitfalls；
///   键值形态不校验——空串合法，交由 serve 产出面把关）；
/// - `session_refs` 须为数组，每项 machine/session_id 非空白字符串
///   （放行查询的命中键）；空数组合法（无会话授权的纯交接）；
/// - `docs` 须为数组，每项 name 非空白字符串（path/content 可缺省）；
///   空数组合法。
pub(crate) fn ensure_handoff_input(h: &NewHandoff) -> Result<(), CoreError> {
    if h.from_user.trim().is_empty() {
        return Err(CoreError::Invalid(
            "handoff from_user must not be empty".to_string(),
        ));
    }
    if h.to_user.trim().is_empty() {
        return Err(CoreError::Invalid(
            "handoff to_user must not be empty".to_string(),
        ));
    }
    if h.from_user == h.to_user
        && handoff_identity_eq(&h.from_machine, &h.to_machine)
        && handoff_identity_eq(&h.from_agent, &h.to_agent)
    {
        return Err(CoreError::Invalid(format!(
            "handoff 同工作位拒绝：from/to 均为 {:?} 且 machine/agent 未明确换新\
             （跨用户或同人跨机/跨代理才可交接）",
            h.from_user
        )));
    }
    if !h.note.is_object() {
        return Err(CoreError::Invalid(
            "handoff note 须为对象（{state, decisions, next_steps, pitfalls} 四键齐）".to_string(),
        ));
    }
    for key in ["state", "decisions", "next_steps", "pitfalls"] {
        if h.note.get(key).is_none() {
            return Err(CoreError::Invalid(format!(
                "handoff note 缺键 {key:?}（四键 state/decisions/next_steps/pitfalls 须齐）"
            )));
        }
    }
    let refs = h.session_refs.as_array().ok_or_else(|| {
        CoreError::Invalid("handoff session_refs 须为数组（[{machine, session_id}]）".to_string())
    })?;
    for (i, r) in refs.iter().enumerate() {
        let machine = r.get("machine").and_then(serde_json::Value::as_str);
        let session_id = r.get("session_id").and_then(serde_json::Value::as_str);
        if machine.map(str::trim).unwrap_or("").is_empty() {
            return Err(CoreError::Invalid(format!(
                "handoff session_refs[{i}] machine 须为非空白字符串"
            )));
        }
        if session_id.map(str::trim).unwrap_or("").is_empty() {
            return Err(CoreError::Invalid(format!(
                "handoff session_refs[{i}] session_id 须为非空白字符串"
            )));
        }
    }
    let docs = h.docs.as_array().ok_or_else(|| {
        CoreError::Invalid("handoff docs 须为数组（[{name, path?, content}]）".to_string())
    })?;
    for (i, d) in docs.iter().enumerate() {
        let name = d.get("name").and_then(serde_json::Value::as_str);
        if name.map(str::trim).unwrap_or("").is_empty() {
            return Err(CoreError::Invalid(format!(
                "handoff docs[{i}] name 须为非空白字符串（path/content 可缺省）"
            )));
        }
    }
    Ok(())
}

/// `insert_conflict` 写入入参校验（两后端共用——[`ensure_handoff_input`]
/// 先例）：owner / left_id 非空白（owner 是队列 owner 门的键；left_id
/// 是裁决对象或矛盾对侧，空串行无意义）；right_id 显式空串/纯空白拒收
/// （N2，T3 审查留档 T4 清偿——`Some("")` 与 `None` 不同义：None = 单侧
/// 形态，空串是无意义行）；双侧形态时 right_id 不得与 left_id 相同
/// （自指矛盾对是写入面伪影）。kind 为枚举类型，编译期即锁定两源取值，
/// 无须运行时校验。
pub(crate) fn ensure_conflict_input(c: &NewConflict) -> Result<(), CoreError> {
    if c.owner.trim().is_empty() {
        return Err(CoreError::Invalid(
            "conflict owner must not be empty".to_string(),
        ));
    }
    if c.left_id.trim().is_empty() {
        return Err(CoreError::Invalid(
            "conflict left_id must not be empty".to_string(),
        ));
    }
    if c.right_id.as_deref().is_some_and(|s| s.trim().is_empty()) {
        return Err(CoreError::Invalid(
            "conflict right_id must not be empty; use null for the single-sided form".to_string(),
        ));
    }
    if c.right_id.as_deref() == Some(c.left_id.as_str()) {
        return Err(CoreError::Invalid(format!(
            "conflict 矛盾对自指拒绝：left/right 均为 {:?}",
            c.left_id
        )));
    }
    Ok(())
}

/// （M56，spec §1）per-user 导出投影的结果束：`personal:<username>`
/// scope 的全部记忆行 + `owner = username` 的全部 transcripts。行类型
/// 复用既有 DAO 读面（[`crate::model::Memory`] / [`crate::model::TranscriptRecord`]
/// ——全字段，指针消费面所需的 id/machine/session_id 元数据在列）；
/// serve 导出端点（jsonl/md 双格式）的拼装底座。
#[derive(Debug, Clone, PartialEq)]
pub struct ExportBundle {
    /// `personal:<u>` 根/子树的**全 status** 行（含 conflict/archived/
    /// pending——数据主体有权拿到全部）。
    pub memories: Vec<Memory>,
    /// `owner = <u>` 的全部转录行（全字段含 content）。
    pub transcripts: Vec<TranscriptRecord>,
}

/// （M56，spec §2，R-M56-3）抹除档位：`Memories` = 记忆 + 版本链 +
/// 向量 + 边 + personal 图谱；`Full` = 前者 + transcripts + handoffs。
/// events 审计流两档**恒匿名化**（R-M56-1：append-only 契约不破——
/// 物理删审计反而违约 GDPR Art.30 处理记录义务）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeScope {
    /// 记忆面抹除（个人图谱 + 版本链 + 向量 + 边）。
    Memories,
    /// 全量抹除（+ transcripts + handoffs）。
    Full,
}

impl PurgeScope {
    /// 串形态（tombstone payload 的 `scope` 键值 / REST body 值域）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Memories => "memories",
            Self::Full => "full",
        }
    }
}

/// （M56，spec §2）抹除计数：各 DELETE/UPDATE 的**实际受影响行数**（幂等
/// 语义：重跑对空集操作全 0）。tombstone payload 的 `counts` 键与此同源
/// 十一键；serve 响应体直接序列化本结构面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PurgeCounts {
    /// 删的 memories 行数（personal 子树全 status）。
    pub memories: u64,
    /// 删的 memory_versions 行数。
    pub versions: u64,
    /// 删的向量行数（sqlite mem_vec / PG memory_vectors）。
    pub vectors: u64,
    /// 删的 memory_edges 行数（触达个人记忆集的边）。
    pub edges: u64,
    /// 删的 entities 行数（personal 子树）。
    pub entities: u64,
    /// 删的 entity_relations 行数（personal 子树）。
    pub entity_relations: u64,
    /// 删的 entity_aliases 行数（personal 子树；M89 快审 F1——不清会
    /// 被 entities 的 FK 卡死整个抹除事务）。
    pub entity_aliases: u64,
    /// 删的 transcripts 行数（Full 档；Memories 档恒 0）。
    pub transcripts: u64,
    /// 删的 handoffs 行数（from/to 任一为本用户；Full 档）。
    pub handoffs: u64,
    /// events **实际改写**行数（actor 改写 ∪ 白名单 payload.username 改写
    /// ；幂等计数语义：已是 purged 形态的行不重算、不计数——重跑为 0）。
    pub events_anonymized: u64,
    /// 幸存记忆（共享 scope，R-M56-5）版本链 actor 匿名化行数（档内已删
    /// versions 不重复计）。
    pub surviving_versions_anonymized: u64,
}

/// （M56，R-M56-5）匿名化标识：`human:purged:<sha256(username) 前 8 hex>`
/// ——同人多事件同标识（确定性幂等）、不可逆、可区分（不同用户不同短
/// 哈希；8 hex = 32 bit 标识面，用途是可区分性非抗碰撞性，spec §2 裁定
/// 形态）。
pub fn purged_actor(username: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(username.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("human:purged:{}", &hex[..8])
}

/// （M56，spec §2）events payload.username 白名单 kind 集：`user.*` 族
/// 审计事件（payload = `{"username": <目标用户>, ...}`——目标用户名须随
/// 抹除同改为 [`purged_actor`] 形态）；其余 kind（`memory.*` /
/// `memories.*`）payload **不动**（memory_id/signal 等已是不可关联 ID）。
pub const PURGE_PAYLOAD_KINDS: [&str; 9] = [
    "user.created",
    "user.token_reset",
    "user.disabled",
    "user.enabled",
    "user.deleted",
    "user.role_changed",
    "user.token_revoked",
    "user.token_issued",
    "user.ldap_login",
];

/// （M56，spec §2）tombstone 事件 kind：purge 完成（事务提交前）落一条
/// 自证「抹除发生过」（GDPR 处理记录），payload 携 `{scope, counts 十一键,
/// username_purged}`、actor = 操作超管（调用方注入）。幂等重跑再落一条。
pub const EVENT_USER_PURGED: &str = "user.purged";

/// 存储后端（M3：SQLite 内置缺省 / PG 团队部署约定）。
///
/// 语义约定随方法逐字保留自 SQLite 版：ID 小写 ULID；时间戳 RFC3339 UTC
/// 字符串；`update_memory` / `set_status` 携 archived 条件守卫（TOCTOU
/// 收口，拒写连同版本快照同事务回滚）且快照随写在同一事务落版本链；
/// `list_memories` 按 `modified_at DESC, id ASC` 确定性排序。
#[async_trait::async_trait]
pub trait StoreBackend: Send + Sync {
    /// 新增记忆（先校验），生成 ULID id 与 created_at/modified_at；last_accessed_at 置 NULL。
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory>;

    /// 按 id 读取记忆；命中时顺带刷新 last_accessed_at（返回值含刷新后的时间）。
    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>>;

    /// 按 id 原样读取（**不触** `last_accessed_at` 刷新——无副作用）：
    /// M9-T3 起授权检查等"只为拿 scope/判存在"的只读探查走本口
    /// （REST set_status/rollback/versions 的预取不得污染 recency 信号——
    /// `set_status 不触 last_accessed_at` 是检索加权的既有不变量）。
    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>>;

    /// （M57 Part B）as-of 历史读：T 时刻的行形态（链上快照按 at 定界
    /// 直取，不重放）。定界（快照 N 恒为第 N 次变更前状态，rollback 追加
    /// 不改旧序）：`at >= 末条快照 at` → 当前行（quiet——不触
    /// `last_accessed_at`）；否则第一条 `at > T` 的快照（严格大于：
    /// T == at(vK) → v_{K+1} 形态；T < at(v1) → v1 初态），以快照 at 为
    /// 权威序。返回二元组：快照命中 → `Some((Memory, Some(version_no)))`
    /// （version_no 供 REST 面 as_of_version 键）；当前行 →
    /// `Some((Memory, None))`；未知 id → `None`。盲区：confidence 的
    /// decay 软级直写不进链（R-M7-1）；last_accessed_at 排除出语义
    /// （快照偶然值如实带回）。
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>>;

    /// 批量回写 `last_accessed_at = now`（M5-T1：检索命中路径的异步回写，
    /// `UPDATE ... WHERE id IN`；单条读取的刷新仍由 [`StoreBackend::get_memory`]
    /// 承担，两写同值幂等）。空切片空转；未命中 id 静默忽略（不构成错误）。
    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()>;

    /// 整体更新：同一事务内先把旧行快照写入 memory_versions（version_no 递增），
    /// 再改写全部内容字段；archived 守卫下沉 UPDATE 的 WHERE 原子判定。
    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// 仅改状态：同样先落旧行快照，再改 status 与 modified_at（archived
    /// 守卫同 update_memory 下沉 WHERE）。
    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// 列表查询：`ORDER BY modified_at DESC, id ASC`，limit/offset 走 SQL
    /// 分页窗口；三个过滤参数为 None 时不参与过滤。M62（R-M62-4）起
    /// `type_`/`scope` 为**列表形**（诚实 IN 语义：字段内 OR / 跨字段
    /// AND；scope 每段独立星语法）——单值 `&[x]` 与旧单值同语义（零漂移）。
    /// M86 A7：`not_type`/`not_scope` 布尔 NOT 排除下推（`type NOT IN` /
    /// scope 段列表 OR 的否定外裹 `NOT (…)`）——`NOT (匹配任一排除值)`，
    /// 与正面过滤跨字段 AND；None/空列表 = 不排除（否定空集恒真，
    /// 与正面空列表恒假互为镜像）。
    #[allow(clippy::too_many_arguments)]
    async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// 行级可见列表（M10-TA1，R-M10-1；M48 四通道下推）：语义同
    /// [`Self::list_memories`] 加可见性谓词（见 [`ScopeView`] 四通道判定树
    /// ——① `scope = personal:<me>` 精确/冒号子树 ∪ ② 显式 ACL 行 ∪
    /// ③ team_members 成员根子树 ∪ ④ 非 personal 且不在 scope_meta
    /// private 根子树内）下推进 SQL WHERE，**LIMIT/OFFSET 分页窗口在谓词
    /// 过滤后的行集上取**（分页精确——R-M10-1 列表过滤在 SQL 谓词的裁定
    /// 落点）。子树匹配用 substr 字节序等值（根前缀等值 + 后随分隔符
    /// `:` 单字符；R-M48 审查裁定 fix-1——根白名单 `_` 合法，LIKE 单字符
    /// 通配会过匹配异团队根 fail-open，substr 等值下通配符语义整体不适用；
    /// `%` 与冒号被白名单禁除，写入面收口见 [`TeamMemberRow`]）。调用方
    /// 对超管/无鉴权走 [`Self::list_memories`]（全可见，不构造视图）。
    /// M86 A7：`not_type`/`not_scope` NOT 排除同 [`Self::list_memories`]
    /// 下推（语义见彼处注记）。
    #[allow(clippy::too_many_arguments)]
    async fn list_memories_visible(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        view: &ScopeView,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// 时间区间列表（M13，spec §12.9-1，R-M13-1）：既有过滤栈（type/
    /// status/scope 前缀/view 行级 ACL）与 `created_at` **闭区间**
    /// （[`TimeRange`]，归一 UTC 定宽形态）的 AND 组合——时间谓词同下推
    /// 进 SQL WHERE（SQLite TEXT 字典序 = 时间序；PG TIMESTAMPTZ 绑
    /// `DateTime<Utc>` 原生时刻比较），分页窗口在全部谓词过滤后的行集上
    /// 取（分页精确）。`view`/`range` 为 None 时对应谓词不参与——两参均
    /// None 时与 [`Self::list_memories`] 同语义（零漂移）。既有两口为签名
    /// 兼容保留（REST 列表端点 M13 起走本口）。
    /// 11 参（含 self）为既有过滤栈 + NOT 排除（M86 A7：`not_type`/
    /// `not_scope` 同栈 AND 组合下推，语义见 [`Self::list_memories`] 注记）
    /// + view + range + TTL 全参数化的诚实形态，聚参 struct 反而模糊调用点
    /// （allow 有意）。exclude_expired（M85，R-M85-2）：true = 滤
    /// `expires_at` 过期行（SQL 下推，分页窗口在过滤后行集上取）；缺省
    /// 调用面（dream/watch/gen 全量拉取）传 false 零漂移——仅 REST 列表/
    /// 检索端点经查询参数显式开启。
    #[allow(clippy::too_many_arguments)]
    async fn list_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// 版本链（version_no, actor, reason, at），按 version_no 升序；
    /// 该记忆尚无快照时返回空（不报 NotFound）。
    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>>;

    /// （M85，快审 F5）库内是否存在带 TTL 的记忆行——检索面 TTL 过滤门：
    /// pure BM25 降级路仅在 `true` 时才付全量候选元数据加载的成本（无
    /// TTL 世界回到零额外加载，行为零漂移）。EXISTS 谓词走 v21 部分索引
    /// `idx_memories_ttl`（O(1)；两后端同形谓词）。
    async fn has_ttl_memories(&self) -> anyhow::Result<bool>;

    // ---- M96（spec 2026-12-01）：prospective memory 四原语（双后端等价） ----

    /// 到期候选批（M96 T2，spec §四）：`trigger_at <= now AND fired_at IS
    /// NULL AND status = 'active'`（治理门：REST 写入落 pending 待人审，
    /// 审过翻 active 才进扫描面），`ORDER BY trigger_at, id`（最老先触发
    /// ——ULID 作并列次序键），至多 `batch` 条（防长事务，T3 调度面
    /// MEMORY_DUE_BATCH 配对）。`now` 为 RFC3339（[`parse_due_now`] 归一：
    /// sqlite TEXT 字典序 / PG TIMESTAMPTZ 原生比较）。谓词走 v24/v25
    /// 部分索引 `idx_memories_due`。
    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>>;

    /// fire 单事务（M96 T2，spec §四/§五）：逐 id 条件置 `fired_at = now`
    /// （`trigger_at IS NOT NULL AND fired_at IS NULL` 才命中——一次性
    /// 去重键；未知 id 静默跳过不计）+ 同事务 INSERT events（kind =
    /// [`MEMORY_DUE_EVENT_KIND`]，actor = `"prospective"`，payload
    /// `{memory_id, body, trigger_at, scope}`——webhook/listen 消费面要
    /// body 呈现）。返回 fire 的行数；行本体不动（不删除、不降级、检索
    /// 面照常）。**不进版本链**（与 [`Self::set_status`] 的关键差异：
    /// fire 不改内容字段不改 status——trigger 生命周期不是内容状态机，
    /// 版本链只锁内容/状态变更；快照面触发位不随 rollback 还原，与 TTL
    /// 位同口径）；不刷 modified_at（fire 不是编辑）。
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64>;

    /// ack（M96 T2，spec §六）消费确认：`trigger_at`/`fired_at` 双置
    /// NULL（行保留——普通记忆化，可检索，不再提醒；`index --due` 的
    /// 查询条件天然排除）、刷新 modified_at（生命周期终结是可观察变更），
    /// 同事务 INSERT events（kind = [`MEMORY_ACK_EVENT_KIND`]，payload
    /// `{memory_id}`——due→ack 成对可查）。**事件 actor = `actor` 入参**
    /// （R-M96-T4b：ack 是人机消费确认——REST `human:<user>` / MCP 会话
    /// 用户名或 `"agent"`；fire 的 actor 恒 [`PROSPECTIVE_ACTOR`] 系统
    /// 常量，两口径分流）。幂等：无 trigger 行 no-op 返回 0（重复 ack/
    /// 迟到 ack 都安全，不报错；**未知 id 同样静默 0**——行在场的区分
    /// 由调用面预取收口，REST 路由 404 / MCP backend Invalid not found）。
    /// 同 fire 不进版本链。
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64>;

    /// stats prospective 两键（M96 T2，spec §七）：`(pending, fired_24h)`
    /// ——pending = 挂账未触发（`trigger_at IS NOT NULL AND fired_at IS
    /// NULL`，**无状态门**：pending 行也计——「配了没反应」排障面，
    /// 与 [`Self::list_due_triggers`] 的 active 门语义不同）；fired_24h
    /// = 24h 窗口内已触发未 ack（`fired_at > now - 24h AND trigger_at IS
    /// NOT NULL`——已 ack 行天然排除）。单语句两标量子查询，两后端同形。
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)>;

    /// （M96 T7，spec §六）到期目录批（**消费面**——与 [`Self::
    /// list_due_triggers`] 的扫描面相对）：已触发未 ack 的行——
    /// `fired_at IS NOT NULL AND trigger_at IS NOT NULL`（ack 双置 NULL
    /// 天然出局）× 窗口内（`fired_at > now - window_secs`，调用方承担
    /// 缺省语义——mcp `list_due`/CLI `--due-window-secs` 缺省 86400）。
    /// `ORDER BY fired_at ASC, id ASC`（最老先呈现——待办队列语义，
    /// 扫描侧「最老先触发」同构；ULID 作并列次序键），至多 `limit` 条
    /// （调用方恒传 [`DUE_CATALOG_LIMIT`]）。**无状态门**（spec §六谓词
    /// 原文——fired 行由扫描侧 active 门产出，fire 后行状态变更是治理
    /// 面非本谓词面）。`scope` 段语法（M11 尾星前缀，与
    /// [`Self::list_memories_ranged`] 同口径）由本谓词下推 SQL；None =
    /// 无过滤全库（可见性执法在调用面：serve reader 门/行级视图）。
    /// `now` 为 RFC3339（[`parse_due_now`] 归一：sqlite TEXT 字典序 /
    /// PG TIMESTAMPTZ 原生比较）。
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// by ids 批量取记忆行（M23，图谱查询面用——[`crate::graph`] 的节点
    /// 元数据装配：单查询防 N+1；按 id 升序确定性返回；不在场的 id 静默
    /// 缺席——调用方按 fail-closed 口径处理缺席端点）。空集不触库返回
    /// 空（零漂移口径与 [`Self::edges_for`] 一致）。
    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>>;

    /// by ids 批量取实体行（M93 T6，M89-F4 跟进——[`crate::Lingtai::
    /// entity_neighborhood`] 装配消 `entities_for` 全表实体加载）：scope
    /// 过滤 + id 精取，单查询防 N+1（IN 列表构造同 [`Self::memories_by_ids`]
    /// 先例）；按 id 升序确定性返回；不在场的 id 静默缺席（他 scope 同
    /// id 亦缺席——M18 查询过滤口径）；空集不触库返回空（与
    /// [`Self::memories_by_ids`] / [`Self::entities_for`] 空集口径一致）。
    async fn entities_by_ids(&self, scope: &str, ids: &[&str]) -> anyhow::Result<Vec<Entity>>;

    /// 回滚到指定版本：同一事务内先把当前行快照入版本链，再用该版本快照
    /// 整体覆盖内容字段（含 status 与 created_at）。版本不存在 → NotFound。
    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
    ) -> anyhow::Result<Memory>;

    /// （M51，spec R-M51-1）edit 提案：对 active 目标行单事务校验链——读
    /// 目标（缺失 → NotFound）→ 非 active 拒（IllegalTransition）/ 提案行
    /// 拒（Invalid）→ 合并 patch 成提案内容（未传字段继承目标）→ validate
    /// → 单开提案互斥（同目标已存在 pending 的 edit/deprecate 提案 →
    /// Invalid）→ 插入 pending 提案行（sources 恰一根 `lt:edit:<target>`
    /// 指针）。目标行零改动；返回提案行。
    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory>;

    /// （M51，spec R-M51-5）deprecate 提案：同 [`Self::propose_memory_edit`]
    /// 的事务与校验/互斥语义；提案行 type=feedback、title 合成
    /// `deprecation proposal: <label>`、body=reason、
    /// sources=[`lt:deprecate:<target>`]。返回提案行。
    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// （M51，spec R-M51-6）批准提案：单事务——提案 pending 校验（非
    /// pending → IllegalTransition）→ sources 指针解析 kind/target（无指针
    /// → IllegalTransition；目标缺失 → NotFound）→ 目标 archived 守卫 →
    /// edit：快照 + 整体改写（sources 保目标自带，status 保持目标现状）/
    /// deprecate：快照 + 置 conflict → 提案行快照 + 归档（快照 reason =
    /// "proposal applied"）。返回**更新后的目标行**。
    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// 按 `(owner, machine, session_id)` 先删后插（同一事务，M18 起 upsert
    /// 键含 owner——owner 随 [`NewTranscript`] 携带，未鉴权 / 单 token 部署
    /// 恒 `"default"`，既有 (machine, session_id) 语义零漂移）：同 owner 同
    /// 会话多次上传全量只留最新一行，且每次生成新 ULID。
    async fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord>;

    /// （M14，spec §12.10-1）三态形态的 [`Self::upsert_transcript`]：写路径
    /// 与返回的新记录逐字同语义，额外返回被替换旧记录与替换判定
    /// （[`ReplaceKind::classify`]，纯字节）——捕获路径据此在 Rewrite 时
    /// 执行软失效联动（[`crate::Lingtai::invalidate_transcript_memories`]）。
    /// 既有 [`Self::upsert_transcript`] 是本方法弃置 `replaced` 的薄壳
    /// （签名冻结，既有调用面零漂移）。
    async fn upsert_transcript_tristate(
        &self,
        t: &NewTranscript,
    ) -> anyhow::Result<TranscriptUpsert>;

    /// （M35，devpipeline Task 2）时间保真形态的
    /// [`Self::upsert_transcript_tristate`]：`at = Some(RFC3339)` 时以
    /// 事件时间落库（自举回填路径——transcripts.at 是 `lt:t:` 指针日期面
    /// 与 T1 起检索时间上下文的事实源，回填用墙钟会污染整条时间线），
    /// `None` 时与既有方法逐字节一致（服务端墙钟——既有调用面零漂移）。
    /// 默认实现只在 `None` 时转发既有方法（真实后端 sqlite/pg 均覆写；
    /// 测试 mock 转发面继承本缺省不受影响）。
    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        match at {
            None => self.upsert_transcript_tristate(t).await,
            Some(_) => Err(anyhow::anyhow!(
                "this backend does not support explicit transcript at"
            )),
        }
    }

    /// 按 id 读取转录记录。
    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>>;

    /// （M91 T3，spec 2026-11-29 §1.2）by ids 批量取 transcripts 段行
    /// （[`crate::Lingtai::transcript_search`] 命中回填的薄查询）：
    /// 动态 IN 集合成员判定，按 id 升序确定性返回
    /// （[`Self::memories_by_ids`] 同口径）；不在场的 id 静默缺席
    /// （调用方按不外浮处理）；空集不触库返回空。
    ///
    /// **单行 decode 容错**（控制器裁定）：行转换 Err（含 T1 占位段行
    /// machine/session_id NULL 形态——[`TranscriptRecord`] 的非 Option
    /// 读面）只 `warn` + 跳过该行，不炸整个检索；查询级失败原样上抛。
    async fn get_transcripts_by_ids(&self, ids: &[String])
    -> anyhow::Result<Vec<TranscriptRecord>>;

    /// （M91 T5，spec 2026-11-29 §1.2）段邻查：`seg_session_id` 形如
    /// `{key}-w{nnn}`（ingest 切段公共层窗编号后缀，解析与 lib.rs
    /// `session_key_of` 同键域），返回**与主段同 owner+machine+key** 的
    /// `w ∈ [nnn-adjacent, nnn+adjacent]` 各段（不含自身），按 w 数值
    /// 升序（`-w9` < `-w10`——字典序不保数值序，排序在解析后数值域）。
    /// `adjacent = 0` / 形态不符（末位 `-w` 分量非纯数字 / 无分量——
    /// 非 ingest 段落不参与邻扩）→ 空 Vec 不触库。
    ///
    /// **owner+machine 锚定形参**（fix-1，R-M91-10 控制器裁定）：原
    /// brief 签名只带 `seg_session_id`，锚定需自 `session_id` 等值反查
    /// `(owner, machine)`——跨 owner 同 session_id 碰撞时字典序首组的
    /// **他用户段**会随附进检索方上下文（M76 身份钳制底线的泄漏路径，
    /// 回归测试 `adjacent_segments_owner_scoped_under_session_id_
    /// collision` 锁死）。`owner`/`machine` 由调用方从主段
    /// [`TranscriptRecord`] 透传（[`crate::Lingtai::transcript_search`]
    /// 组装点持 `by_id` 行集），SQL 侧 `owner = ? AND machine = ?`
    /// 等值下推（键唯一索引 `(owner, machine, session_id)` 前缀可用）
    /// ——锚定与返回段都限定主段身份，碰撞组不混出。前缀收窄
    /// （`session_id LIKE '{key}-w%'`——[`escape_like`] 按字面；两后端
    /// LIKE 大小写宽容差异不外溢：key 精确等值与 w 窗在 Rust 侧收口）。
    /// tombstone 行（`purged_at` 非空——content 已置空无信息量）缺席
    /// （读面默认口径，[`Self::list_transcripts`] 一致）；untrusted 行
    /// 照常（M86：隔离的是提炼不是删除，读面照常）。单行 decode 容错
    /// （warn + 跳过，[`Self::get_transcripts_by_ids`] 控制器裁定
    /// 同款）。
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>>;

    /// （M14，R-M14-7；M18 起 owner 范围）按 `(owner, machine, session_id)`
    /// 取该 owner 会话**最新**行——owner 范围唯一索引保证至多一行（重捕获
    /// = DELETE+INSERT 整体替换，存活行即最新）；查无会话 → `None`。
    /// 纠错级哈希门控对照的 DAO 底座：audit 抽中新格式
    /// `lt:t:<machine>:<session_id>:<hash16>` 指针的记忆时取此行，**行内容
    /// 的哈希 == hash16 才对照**（原文逐字节在场）——不等（Growth/Rewrite
    /// 后）由调用方优雅跳过，不产生伪矛盾。
    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>>;

    /// 水位之后未处理的转录，按 id（ULID 字典序 = 时间序）升序、至多
    /// `limit` 条；`after_id` 为 None 时从头扫。**M18（R-M18-3）：全局
    /// 扫描跨 owner**——owner 过滤在 dream 侧（encode 逐 owner 处理），
    /// 本口签名不动（避免 backend 面膨胀）。**M86（A6）：untrusted 行
    /// 按 `include_untrusted` 分流**——encode 门传 `false`（`untrusted = 0`
    /// / `NOT untrusted` SQL 下推，不可信会话不进提炼，隔离在源头）；导出
    /// 逃生舱两口传 `true`（全量扫表语义——**M86 Minor-1 清偿**：untrusted
    /// 隔离的是提炼不是删除，export_transcripts/UI with_t0 与 GDPR 面同口径
    /// 含 untrusted 行）。排除后空窗 = 水位不动（encode_owner 两推进分支
    /// 都不触发）。
    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>>;

    /// （M18，R-M18-3）transcripts 表的 DISTINCT owner 集，按 owner 字典序
    /// 升序（**各自字典序**——两后端 collation 差异可使非 ASCII owner 集
    /// 不同序，仅影响 encode 逐 owner 事件先后（`/api/stats` encode 段取
    /// 最新一条的归属可观察面），无正确性影响）——dream 编码级逐 owner
    /// 扫描的驱动面（owners 集 = 有转录行的捕获者）。空表 → 空集（调用
    /// 方单次 warn 后空转）。
    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>>;

    /// （M83，spec 2026-11-28 R-M83-2..5）保留期过期清理（tombstone 化，
    /// 非物理删）：单事务批量把过期行 `content` 置空 + `purged_at` 落清理
    /// 时刻，行与元数据留驻（`lt:t:` 行 id 指针消费面回「已过期」占位而
    /// 非断链 404）。两档豁免内嵌候选谓词：
    /// - **被引用豁免**（R-M83-3）：存在 `status='active'` 且 `sources` 含
    ///   指向该行的 `lt:t:` 行 id 指针 → 跳过（非 active 引用不豁免）；
    /// - **dream 水位豁免**（R-M83-4）：行 id > 该 owner 行水位
    ///   `enc:o:<owner>`（或无水位）→ 未提炼，跳过。
    /// 候选序 `at ASC, id ASC`（最老先清）至多 `batch` 条/轮；返回受影响
    /// 行数（幂等：tombstone 行不再入候选，重跑恒 0）。`retention_days`
    /// 由调用方钳正（serve 配置面缺省 30，R-M83-1 硬默认）。
    async fn purge_expired_transcripts(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64>;

    /// （M91 T6）[`Self::purge_expired_transcripts`] 的 ids 形态：同候选
    /// 谓词同批次同豁免，返回本轮实际 tombstone 化的行 **id 集**（保留
    /// 清理的索引联动消费面——段向量行/段索引文档须按 id 同步清理，
    /// [`crate::Lingtai::deindex_transcript`]；u64 形态 = 本返回的 len，
    /// 两形态逐调用等价）。单语句 `UPDATE ... RETURNING id` 原子产出
    /// （两后端同形）；幂等：tombstone 行不再入候选，重跑恒空集。
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>>;

    /// （M83，R-M83-8）首轮存量预警计数：与 [`Self::purge_expired_transcripts`]
    /// 同候选谓词的 COUNT（同豁免口径——预警只报真会被清的量），供 serve
    /// 启动日志打「将清 N 条存量」。
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64>;

    /// （M93 T10，R-M93-5）按 `(owner, machine, session_id)` 精确 tombstone：
    /// 命中行 `content` 置空 + `purged_at` 落 `now_rfc3339`，行与元数据留驻
    /// ——**tombstone 语义与 [`Self::purge_expired_transcripts`] 同源复用**
    /// （M83 零件：content 清空、`lt:t:` 指针消费面回占位、include_purged
    /// 治理面可见）。差异面（实现裁定，SDD T10 设计分叉）：目标是调用方
    /// 显式给出的会话键非保留期候选，故 **M83 两档豁免（被引用/未提炼）
    /// 不适用**——docs 摄取孤儿清理的触发是事实源消失（源文件已删，原文
    /// 客观不存在，tombstone 是诚实记录；派生记忆不动由调用方语义保证）。
    /// 仅触达 `purged_at IS NULL` 行（幂等：已 tombstone 行不重写、值稳定，
    /// 口径同 M83 候选谓词）；返回新 tombstone 行数（0 = 无命中或均已清）。
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<u64>;

    /// （M56，spec §1）per-user 导出投影（GDPR Art.20 可携带权的数据面
    /// 底座，见 [`ExportBundle`]）：memories = `personal:<username>` 的
    /// **全部 status** 行（含 conflict/archived/pending——数据主体有权
    /// 拿到全部；判主口径与 [`ScopeView`] personal 通道同式：两段精确 ∪
    /// 冒号后继子树——`personal:u1` 不误收 `personal:u11`，M32 三段子
    /// scope 归首段 owner）；transcripts = `owner = username` 全部行。
    /// 共享 scope（team:/project:）与他人数据零混入（R-M56-5 导出面同
    /// 裁定）。无分页——导出是全量快照；排序取各表既有列表确定性序
    /// （`modified_at DESC, id ASC` / `at DESC, id ASC`），导出可复现。
    /// 用户无任何行 → 空 bundle（不报错——存在性 404 在 serve 面）。
    async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle>;

    /// （M56，spec §2）per-user 分层抹除（GDPR 删除权的数据面底座）：
    /// 物理删个人数据本体 + events 匿名化 + tombstone 自证（R-M56-1），
    /// **单事务原子**（PG 单事务 / SQLite 同锁单事务，
    /// [`Self::delete_user_cascade`] 先例）。**不动 users/user_tokens 行**
    /// （R-M56-8：purge 与删号正交，「重置」语义——离职终态 = purge +
    /// 既有 DELETE）。
    ///
    /// - 判主（R-M56-9）：`personal:<username>` 全 status，
    ///   [`Self::export_user_data`] 同款 substr 前缀谓词（两段精确 ∪ 冒号
    ///   后继子树——M32 三段子 scope 归首段 owner，`personal:u1` 不误收
    ///   `personal:u11`）。
    /// - 清理序守 FK（memory_versions/向量先于 memories——NO ACTION 外键
    ///   下先删 memories 会被拒）；边按端点触达清（`src IN 集 OR dst IN
    ///   集`——[`Self::delete_edges_touching`] 语义的集形式，单事务内
    ///   一条语句）；图谱 entities/entity_relations 同判主清（共享 scope
    ///   不动，R-M56-5 正面锁）。
    /// - `Full` 档增量：transcripts `owner = u` + handoffs `from_user = u
    ///   OR to_user = u`（from 是个人署名、to 是个人收件，双向归属全清）。
    /// - 匿名化（两档恒做，幂等）：events `actor = 'human:<u>'` →
    ///   [`purged_actor`] 形态；白名单 kind（[`PURGE_PAYLOAD_KINDS`]）的
    ///   payload.username 键值同改（非对象 payload / 无该键跳过；其余键
    ///   与其余 kind payload 不动）。**幂等计数语义**：
    ///   `events_anonymized` 只计实际改写的行（actor 改写 ∪ payload 键
    ///   改写；WHERE 不含「已是 purged 形态」支——重跑各支零命中、计数
    ///   恒 0）。幸存记忆（共享 scope 未删）的版本链 `actor = 'human:<u>'`
    ///   同款匿名化（`surviving_versions_anonymized`；档内已删 versions
    ///   不重复计）。
    /// - tombstone：事务末 INSERT 事件 [`EVENT_USER_PURGED`]（actor =
    ///   `operator`——调用方传 `human:<admin>` 形态；payload =
    ///   `{scope, counts 十一键, username_purged}`）。**幂等重跑再落一条**
    ///   、全计数 0（对空集操作）。
    /// - 缓存/游标族随 owner 清（终审小修 I-1/M-1，**两档均清**、行数不
    ///   计入 counts——tombstone 十一键保持 spec 冻结形态）：gen_cache 的
    ///   `l0:o=<u>:` 前缀族（L0 摘要 = LLM 派生个人内容）+ dream_state
    ///   per-owner 键（`enc:o:<u>` 精确 ∪ `:t:` 会话子键前缀 / `pf:o:<u>`
    ///   / `lk:o:<u>` / `ent:o:<u>` 精确）；非 per-owner 族（decay_cursor
    ///   等全局键、记忆 id 键族）与 pre-M18 遗留键不清。
    async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts>;

    /// 随机抽取 `n` 条 active 的 episodic 记忆（`ORDER BY RANDOM() LIMIT n`）。
    async fn random_active_episodic(&self, n: u32) -> anyhow::Result<Vec<Memory>>;

    /// 最近修改的 `limit` 条 active episodic 记忆（`ORDER BY modified_at
    /// DESC, id ASC`，与 `list_memories` 同确定性排序）——升级级（dream
    /// upgrade，M5-T2）的扫描窗口：无水位、每轮取最近窗口，无指针/已被
    /// semantic 引用的成员由调用方滤除。
    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>>;

    /// 衰减级（dream decay，M7）扫描窗口（M8-T3 起带 ULID 游标，R-M8-4）：
    /// type ∈ {episodic, semantic, procedural} 且 status = active 且"距上次
    /// 访问"超 `older_than_days` 天（`last_accessed_at < cutoff`；NULL 回落
    /// `created_at` 同式）且 id > `after`，至多 `limit` 条。**user/feedback
    /// 型永不衰减**（铁则）——窗口在 SQL 层即排除；conflict/pending/
    /// archived 非 active 天然不参与。排序 `id ASC`（ULID 字典序 = 时间序
    /// ——游标分页键，保证跨轮分页稳定；`after` 为 None 时从头扫）。
    async fn stale_memories(
        &self,
        older_than_days: u64,
        after: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// confidence 直写（裁定 R-M7-1）：衰减级高频数值微调的专用写点——
    /// **不走版本链快照、不刷 modified_at**（进版本链会淹没人工编辑史；
    /// 刷 modified_at 会把记忆浮回归并/升级窗口并解锁 `nm:`/`mj:` 记忆化
    /// 水位，制造无谓 LLM 重判。审计由 `dream.decay` 事件聚合承担）。
    /// confidence 不在 tantivy 索引 schema（索引只收 id/type/scope/status/
    /// title/body 文本字段），无需索引同步。new_v 须 ∈ [0.0, 1.0]；id 不
    /// 存在 → NotFound。
    async fn adjust_confidence(&self, id: &str, new_v: f64) -> anyhow::Result<Memory>;

    /// 读取 dream 水位/状态键。
    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>>;

    /// 写 dream 水位/状态键（UPSERT：同 key 覆盖）。
    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()>;

    /// 删 kv 行（M64 I-3 修复波：webhook attempts 计数清退——UPSERT 空串
    /// 哨兵会无界累积行，删除才是真清理）。键不存在 = 幂等无操作。
    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()>;

    /// （M93 T10）前缀枚举 dream_state 键值对（`key ASC` 确定性序）——
    /// serve docs 孤儿清理的水位键集来源（`ingest:docs:` 前缀）。前缀匹配
    /// 是**定长截取等值**（substr/left 按**字符**计数——UTF-8 边界唯一
    /// 性下与字节前缀等价；非 LIKE 通配——键含文件路径，`%`/`_` 是合法
    /// 文件名字符，LIKE 域会误配）。M93 前该表只有逐键 get/set/delete；
    /// 本口只读不改。
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>>;

    /// L0 会话摘要的输入窗口（M13-TB，spec §12.9-2）：**该 owner** 的会话按
    /// `(machine, session_id)` 去重后 `at` 降序（同分 id 降序定序）取前
    /// `limit` 条完整转录行（M18 Task 4，R-M18-10：窗口按 owner 过滤——
    /// L0 是底账视图，按请求者身份取**本人最近 N 会话**，他人行不占窗口
    /// 名额；owner 口径 = 请求者身份，未鉴权 "default"）。去重在 SQL 内
    /// 显式做（GROUP BY / DISTINCT ON）——语义不依赖 v2 唯一索引的存量
    /// 前提；两后端对同一行集给同一顺序。
    async fn recent_session_transcripts(
        &self,
        owner: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>>;

    /// （M53，spec §13）transcripts 列表/检索：过滤栈（[`TranscriptFilter`]
    /// ——等值×4 + `query` 子串 + `at` 闭区间）+ `at DESC, id ASC` 确定性
    /// 排序 + `LIMIT/OFFSET` 窗口在全部谓词后的行集上取（分页精确，
    /// R-M10-1 同裁定）。摘要投影 SQL 侧完成（content 不出库，见
    /// [`TranscriptSummary`]）。`query` 子串匹配：sqlite `LIKE` / pg
    /// `ILIKE`，ASCII 大小写不敏感口径天然一致，通配符经
    /// [`escape_like`] 按字面。时间界：sqlite TEXT 列字典序（库内归一
    /// 形态）；pg TIMESTAMPTZ 原生时刻比较（[`TimeRange::since_dt`]/
    /// [`TimeRange::until_dt`] 绑定，与 `list_memories_ranged` 同口径）。
    async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>>;

    /// 读 `gen_cache` 行（v7 表，M13-TB）：按 `cache_key` 精确读；缺行 =
    /// `None`（缓存未命中）。行是纯缓存（表缺失/行丢失由调用方重算兜底）。
    async fn get_gen_cache(&self, cache_key: &str) -> anyhow::Result<Option<GenCacheRow>>;

    /// `gen_cache` 行 UPSERT（同 `cache_key` 整行覆盖；`updated_at` 由实现
    /// 侧写为当前 RFC3339 UTC 时间——两后端同形定长纳秒串）。
    async fn set_gen_cache(
        &self,
        cache_key: &str,
        payload: &str,
        fingerprint: &str,
    ) -> anyhow::Result<()>;

    /// 向量行 UPSERT（同 memory_id 整行覆盖）；dim 与 vec 长度不符直接拒绝。
    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()>;

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序；坏行跳过。
    /// 生产检索走 [`Self::knn`] 引擎下推、backfill 扫描走
    /// [`Self::memories_without_vector`]；本方法的现存调用方是 dream
    /// 升级级聚类批量取窗口成员向量（M5-T2）与跨后端一致性断言的
    /// 直读检查（M45 起检索面 MMR 段改走 [`Self::vectors_for`] 批口——
    /// 窗内候选读面，全表读退役）。
    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>>;

    /// 按 id 批量取向量行 `(id, vec)`（M45 T1，R-M45-2）：**按输入序**
    /// 返回有向量行的条目；无向量行/坏行的 id 静默缺席（与 MMR 段
    /// 「无向量候选压尾」防御口径衔接——缺席即落选补尾，不阻断检索）；
    /// 重复 id 按首现去重；空 ids 不触库。向量体与
    /// [`Self::get_all_vectors`] 同 id 条目同一存储行、同一解码路径，
    /// 逐位一致（等价换读的零漂移前提）。消费点：MMR 选择段窗内候选
    /// 向量批取（M44 §12.40 递延——每查询 O(库向量量) 全表读治成
    /// O(窗内候选数)）。规模上限：sqlite 轨动态 IN 占位受
    /// SQLITE_MAX_VARIABLE_NUMBER（编译缺省 999）钳制——超限集整批
    /// 返回 Err（明确失败，不静默截断）；现消费点窗上限 =
    /// BM25_WEIGHT_WINDOW_CAP（200）远低于界无暴露，未来直接调用方传
    /// 大集需自行分批。PG 轨 `= ANY($1)` 数组无此界。
    async fn vectors_for(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Vec<f32>)>>;

    /// KNN 余弦近邻（M3-3，R-M4-1 扩 filter）：`query_vec` 对库内向量取
    /// top-k，返回 `(memory_id, cosine_score)` 按 score 降序（同分 id 升序，
    /// 确定性）。由各后端原生向量引擎下推（PG：pgvector `<=>` + HNSW；
    /// SQLite：sqlite-vec vec0 虚拟表），替代内存全量余弦。`filter` 语义
    /// 见 [`KnnFilter`]：返回结果是**过滤后**的 top-k（PG SQL 下推 /
    /// SQLite over-fetch 扩窗，双轨见 R-M4-1）。
    /// 查询维度与库内固定维度不符 → 明确报错（R-M3-6）；零向量（余弦
    /// 无定义）score 记 0.0（与 vector 模块余弦的零范数守卫同语义，
    /// 见 `vector::cosine` 测试 oracle）。
    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>>;

    /// 带时间区间的 KNN（M13，spec §12.9-1）：`created_at` 闭区间
    /// （[`TimeRange`]）并入 pre-filter——返回**过滤后**的 top-k（界外
    /// 近邻不占槽位）。PG 轨把区间下推进 KNN SQL（`m.created_at
    /// BETWEEN`/`>=`/`<=`，timestamptz 原生比较，迭代扫描语义不变）；
    /// sqlite-vec 轨并入逐候选行判定（over-fetch 扩窗形状与 R-M4-1 同
    /// 教义）。`range = None` 时与 [`Self::knn`] 同语义（零漂移）；
    /// [`KnnFilter`] 本体不动（既有签名兼容）。
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>>;

    /// （M91 T1，spec 2026-11-29 §1.1）transcripts 段向量行 UPSERT（同
    /// 段 id 整行覆盖，mem_vec/memory_vectors 同口径）：`transcript_id`
    /// = ingest 段 id（`-wNNN` 全形），embedding 须与库内固定维度一致
    /// （R-M3-6，不符明确报错）。
    ///
    /// **占位段行**：transcripts 行缺席时补最小占位行（machine/session_id
    /// NULL、content 空、owner 走列缺省）——PG 侧 FK
    ///（`REFERENCES transcripts(id)`）强制行在场，SQLite 同构补齐保双
    /// 后端等价。生产写入路径（索引联动）恒先落真实段行，占位分支只在
    /// 直连 DAO 面出现；占位行随 [`Self::transcript_delete_vec`] 清理，
    /// 生命周期封闭在 upsert/delete 对内。
    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()>;

    /// （M91 T1）批量删段向量行（`ids` 空集不触库）；顺带清理仍为占位
    /// 形态的段行（machine/session_id NULL——真实段行不动，purge/untrusted
    /// 联动只出向量不出底账）。
    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()>;

    /// （M91 T1）transcripts 段 KNN 余弦近邻：`qvec` 对段向量取 top-k，
    /// 返回 `(段id, cosine_score)` 按 score 降序（同分 id 升序，确定性，
    /// 与 [`Self::knn_ranged`] 同序口径）；`owner`/`range`（`at` 闭区间，
    /// R-M91-6：事件时间取 `TranscriptRecord.at` 不另加列）经 join
    /// transcripts 逐段判定（join 键 `transcripts.id = 段id`）——返回
    /// **过滤后**的 top-k（界外/异主段不占槽位，PG 迭代扫描下推 /
    /// SQLite over-fetch 扩窗，双轨与 R-M4-1 同教义）。
    ///
    /// **占位段行**（[`Self::transcript_upsert_vec`] 补的 machine/
    /// session_id NULL 行）无 owner/at 元数据 → 跳过两谓词（任何 owner
    /// 可检）；真实段行按 owner 等值 + at 闭区间严格判定。段行缺席的
    /// 孤儿向量（仅 SQLite 外力残态可达，DAO 面不产生）不命中——
    /// fail-closed。查询维度与库内固定维度不符明确报错（R-M3-6）；
    /// 零向量（余弦无定义）score 记 0.0（与 [`Self::knn`] 同语义）。
    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>>;

    /// （M91 T2，spec 2026-11-29 §1.2）transcripts 段**引擎内置** BM25
    /// 检索：`q` 为原始查询串（与 [`Self::bm25_search`] 收 token 数组不同
    /// ——段通道 token 化在后端侧经共享 jieba 单源完成，
    /// [`crate::index::tokenize_transcript_query`]），`owner` 等值过滤，
    /// 返回 `(段id, BM25 分)` 按 `(score DESC, id ASC)` 确定性排序。
    /// 语义同 [`Self::bm25_native`] 分路：`Some(r)` = 本后端承担段 BM25
    /// 通道（`r` 为 `Ok(hits)` / `Err`——SQL 失败原样上抛不吞错）；
    /// `None` = 无内置通道，门面回落本地 tantivy
    /// [`crate::index::TranscriptIndexer::search`]（sqlite 全链路 / PG
    /// tantivy 逃生舱——默认实现；PG pg_search 模式覆写为段表全文检索）。
    /// R-M91-3/7 守卫（`untrusted = FALSE AND session_id NOT LIKE '%-p%'`）
    /// 与 [`crate::index::TranscriptIndexer::indexable`] 同一语义；空查询
    /// token / 零窗 → `Some(空)`（0 命中，与 memories 通道同口径）。
    async fn transcript_bm25_native(
        &self,
        _q: &str,
        _owner: &str,
        _limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        None
    }

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）——backfill 的扫描入口。
    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>>;

    /// sources 数组中存在以 `prefix` 开头元素的记忆 id 列表（按 id 升序）。
    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>>;

    /// （M14，spec §12.10-2）sources 数组中存在以 `prefix` 开头元素的
    /// **完整记忆行**（按 id 升序）——软失效联动的目标查询口。与
    /// [`Self::memories_by_source`] 同一前缀语义（SQLite substr 等值 /
    /// PG `starts_with`，逐字节精确，无 LIKE 大小写宽容——M10-B 先例），
    /// 但返回整行（含 status）供调用方按状态过滤，免 N+1 回读。
    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>>;

    /// 追加事件（payload 序列化为 JSON 字符串），返回生成的 ULID id。
    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String>;

    /// 最近事件，返回 (id, kind, actor, at)，按 at 降序（id 升序作确定性次序）。
    /// **events 审计读取口**：生产写入走 [`Self::append_event`]；M7-T2 起
    /// `/api/stats` 与 UI `/stats` 以本方法取 `events_tail`（dream 段报告
    /// 另走 [`Self::latest_event_payloads`]）；dream/serve 集成测试以本方法
    /// 断言事件副作用。
    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>>;

    /// `/api/stats` 的计数聚合（M7-T2，只读）：memories 总数 / by_type /
    /// by_status 分布、transcripts 行数、向量行数——**单条聚合语句**，各
    /// 后端取原生写法（SQLite `json_group_object` 动态 pivot / PG
    /// `jsonb_object_agg`；分布键序在 Rust 侧归一为 key 升序，两后端
    /// 等价，见 [`StatsCounts`]）。
    async fn stats_counts(&self) -> anyhow::Result<StatsCounts>;

    /// `/api/stats` 的 dream 段回放（M7-T2，R-M7-3：events 表是单一事实
    /// 源，不另存状态）：`kinds` 中每个 kind 各取**最新一条**事件的
    /// payload（次序同 [`Self::list_recent_events`]：`at DESC, id ASC`），
    /// 返回 `(kind, Option<payload>)` 按 `kinds` 输入序；该 kind 从未落过
    /// 事件（或 payload 为 NULL）→ `None`。未请求的 kind 不出现。
    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>>;

    /// 按 kind 的最近事件（M30-T6，spec §B4 观测面）：完整事件行
    /// （[`Event`]，含 payload），按 `at` 降序（id 升序作确定性次序——同
    /// [`Self::list_recent_events`]），至多 `limit` 条；该 kind 无事件 →
    /// 空集。`/review` 自动批准观测段（`memories.approved` 回放）的读取口；
    /// payload 解码失败（历史脏行）按错误上抛（fail-closed，不静默截断）。
    async fn list_events_by_kind(&self, kind: &str, limit: u32) -> anyhow::Result<Vec<Event>>;

    /// （M86 A4，spec 2026-11-28）dream runs 观测面的读取口：`dream.`
    /// 前缀事件的最近行（完整 [`Event`] 含 payload），确定性次序
    /// `at DESC, id ASC`（同 [`Self::list_events_by_kind`]），至多
    /// `limit` 条。`run_id = Some(id)` 时只取 payload `run_id` 键等于
    /// 该值的事件（sqlite `json_extract` / PG `payload->>'run_id'`——
    /// 无键与非对象 payload 的行不命中）；`None` = 全前缀（含无
    /// run_id 的 legacy 行——聚合调用方负责省略，不在此滤）。payload
    /// 解码失败按错误上抛（fail-closed，同 [`Self::list_events_by_kind`]）。
    /// 前缀等值判定沿 M74 先例（sqlite `substr` 等值 / PG
    /// `starts_with`，逐字节精确无 LIKE 大小写宽容）。
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Event>>;

    // ---- M46：handoffs 交接单 DAO（跨用户会话交接通道；两后端同形） ----

    /// 建交接单（M46）：id（小写 ULID）与 `created_at` 服务端生成；初态
    /// `pending`。写入校验 [`ensure_handoff_input`]（同工作位 / note 四键
    /// 齐 / session_refs 与 docs 形态，全部 `CoreError::Invalid`——serve
    /// 面转 400）；`parent_handoff_id` 有值时目标行必须在场（悬空 →
    /// `Invalid`）。身份非空校验同在（serve 鉴权面填装，防御直连）。
    async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord>;

    /// 按 id 原样读取交接单；未命中 → `None`。JSON 列解析失败（历史脏行
    /// / 手工改动）→ `CoreError::Invalid`（数据损坏显式化，row_to_memory
    /// 同先例）。
    async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>>;

    /// 某用户的交接单列表（M46）：`direction` = `"in"`（收件箱，
    /// `to_user = user`）| `"out"`（发件箱，`from_user = user`）| `"all"`
    /// （两向并集）；其他值 → `CoreError::Invalid`。`statuses` 为状态
    /// 过滤集（空切片 = 不过滤）。确定性排序 `created_at DESC, id ASC`
    /// （最新在前，两后端同形——`list_recent_events` 同先例）。超管全量
    /// 走 [`StoreBackend::list_handoffs_all`]，不在本方法加旁路。
    async fn list_handoffs(
        &self,
        user: &str,
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>>;

    /// 全量交接单列表（M46 超管面）：无 user 过滤，`statuses` 语义同
    /// [`StoreBackend::list_handoffs`]（空切片 = 不过滤）；排序同形。
    /// 调用方（serve）负责超管鉴权——DAO 不做权限判定。
    async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>>;

    /// 状态机转移（M46）：`pending → accepted → done` 与
    /// `pending/accepted → cancelled` 之外一律 `CoreError::Invalid`
    /// （含同态重复与终态再动；serve 面转 409）。行不存在 →
    /// `CoreError::NotFound`。`accepted` 封 `accepted_at`、
    /// `done`/`cancelled` 封 `closed_at`（时间戳为转移时刻，服务端生成
    /// ——客户端不可声明）；终态列一次性写入不随读刷新。条件 UPDATE
    /// 原子判定（`WHERE status = 转移前值`——并发侧写命中 0 行同样按
    /// `Invalid` 拒绝，内存 set_status 的 archived 守卫同思路）。
    /// `actor` 为调用方身份（serve 鉴权后传入）；底账表无 actor 列，
    /// 本层不落库（审计面由 serve 的事件流决定）。
    async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord>;

    /// 重定向（M46）：改派受赠人——仅 `pending`/`accepted` 可改（终态 →
    /// `Invalid`）；行不存在 → `CoreError::NotFound`。`new_to_user` 过
    /// username 形态白名单（[`valid_username_shape`]，非法 → `Invalid`）；
    /// 改写 `to_user` 并**清空** `to_machine`/`to_agent`（原受赠人的机器
    /// /代理提示对新受赠人不再成立）。`actor` 同
    /// [`StoreBackend::set_handoff_status`]（不落库）。
    ///
    /// R-M46-4-2：`expect_status` 期望态 CAS——调用方（serve）传其授权
    /// 判定所依据的行状态（pending-redirect 传 `Pending`、accepted-redirect
    /// 传 `Accepted`），条件 UPDATE 加 `AND status = expect`（沿
    /// [`StoreBackend::set_handoff_status`] 的 CAS 形态）：读值与写时状态
    /// 不符（并发 accept 翻态 / 并发改派翻态）→ 0 行命中 →
    /// `CoreError::Invalid`（serve 转 409，客户端重读重判）——收口"并发
    /// accept 翻态后 from 绕过 accepted 仅超管授权窗"的竞窗。
    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord>;

    /// 会话放行查询（M46，Task 5 交接通道的判权原语）：存在**活跃单**
    /// （pending/accepted）满足 `to_user = to_user` 且
    /// `from_user = row_owner` 且 `session_refs` 中某项的
    /// `{machine, session_id}` 与入参命中 → true。单条 EXISTS 谓词，
    /// 只读无副作用。`session_refs` 形态脏行（历史脏数据：整列非数组 /
    /// 数组内混入非对象元素）按不命中计（→ false，不报错）——两后端
    /// 防御谓词对称（R-M46-3-2；合法行元素全为对象，行为零变更）。
    async fn handoff_reachable(
        &self,
        to_user: &str,
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool>;

    /// scope ACL 全量列表（M9-T2，只读），按 `(scope, user)` 升序——两后端
    /// 同形（确定性排序，`GET /api/acl` 与 UI `/acl` 列表、serve 侧
    /// `role_for` 判定的消费方都吃稳定序）。空表 = 无 ACL 数据（单 token
    /// 兼容态：表空且超管全权，现状零漂移）。
    async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>>;

    /// ACL 行 UPSERT（M9-T2）：同 `(scope, user)` 覆盖 role；入参校验见
    /// [`crate::backend::Role`]（空 scope/user、`Role::None` → Invalid）。
    async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()>;

    /// 删 ACL 行（M9-T2）：行不存在 → `Ok(())` 空转（幂等——REST/UI 的
    /// DELETE 语义同 204 不区分存在性）。
    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()>;

    /// 团队成员全量(M48):管理面清单与 serve 快照共用(GET /api/teams、
    /// ScopeGuard——serve 侧按 user 过滤,同 `list_acl()` 快照模式)。
    /// team 升序确定性返回。
    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>>;

    /// 成员行 UPSERT(M48):同 `(team, user)` 覆盖 role;created_at 首插
    /// 定、modified_at 每写刷新。白名单校验在 serve 写入面收口(ACL 同口径)。
    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()>;

    /// 删成员行;行不存在 → Ok 空转(幂等,与 delete_acl 同口径)。
    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()>;

    /// scope_meta 全量(M48):档位快照 + 管理面清单共用;scope 升序。
    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>>;

    /// 档位行 UPSERT(M48):同 scope 覆盖 visibility + note(v23 全行覆盖
    /// ——serve 面保留语义由 handler 读旧行补值实现)。天花板校验在
    /// serve 写入面收口(spec §4 三收口点),DAO 不判。
    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        note: Option<&str>,
    ) -> anyhow::Result<()>;

    /// 删档位行 = 回缺省 internal;行不存在 → Ok 空转(幂等)。
    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()>;

    // ---- M44（spec Part C）：project_team DAO（项目归属映射；两后端同形） ----

    /// 项目归属全量列表（M44，只读），按 `project` 升序——两后端同形
    /// （确定性排序，`list_acl`/`list_users` 同先例；L2 泛化的目标解析源
    /// 与管理面列表都吃稳定序）。空表 = 无归属映射（缺省世界无映射行，
    /// promote L2 全程零候选——零漂移）。
    async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>>;

    /// 归属行 UPSERT（M44）：同 `project` 覆盖 `team`；`created_at` 首插定、
    /// `modified_at` 随每次 UPSERT 刷新（gen_cache 的 updated_at 同语义）。
    /// slug / scope 全形校验不在 DAO（serve 写入面收口，users 先例）。
    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()>;

    /// 删归属行（M44）：行不存在 → `Ok(())` 空转（幂等——同
    /// [`Self::delete_acl`] 的 DELETE 语义，不区分存在性）。
    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()>;

    // ---- M15（spec §12.11-3）：users 表 DAO（账号入库；两后端同形） ----
    // ---- M50（spec §2，v16）：token 面迁 user_tokens 多 token 表 ----

    /// token_hash 等值查用户（认证路径）：v16 起 `user_tokens` 等值查 JOIN
    /// `users`（`disabled_at IS NULL` 过滤——禁用即该用户**全部** token 齐失效，
    /// 多 token 下语义自然升级）；M54（v17）起 JOIN 另加
    /// `(expires_at IS NULL OR expires_at > now)` 过滤——过期即与未知 token
    /// 同语义（None → REST 401，不新增变体）；未命中（含禁用/过期行）→
    /// `None`。hash 是 sha256(token) hex，调用方（serve 中间件）对呈递
    /// token 现算后查表；now 由实现侧 Rust 现算 RFC3339 UTC 串绑定传参
    /// （不落 DB 时钟）。
    async fn find_user_by_token_hash(&self, token_hash: &str)
    -> anyhow::Result<Option<UserRecord>>;

    /// 单个用户按 username 精确读（管理面 404/锁死保护的前置查询）。
    async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>>;

    /// 全部用户，按 username 升序（确定性，两后端同形——PG 显式
    /// `COLLATE "C"` 与 SQLite BINARY 序对齐，`list_acl` 同先例）。
    async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>>;

    /// 建用户（username 主键兜底）+ 首枚令牌（label=`"created"`，同事务/同锁
    /// 原子）；token_hash 唯一索引兜底——重复由调用方前置 get_user 判 409，
    /// 库级约束为并发兜底。username 白名单与 token 形态校验在 serve 写入面
    /// 收口（API 是唯一写者）。M54（spec §1 勘误，协调器裁定 2026-11-26）
    /// 增 `expires_at: Option<&str>`（镜像 [`Self::issue_token`] 形态）：
    /// JIT 建号首枚**同样尊重 TTL**——用户显式带 TTL 登录却拿永久 token
    /// 是静默降级安全语义；`None` = 永久（管理员建号/无 TTL 登录零漂移）；
    /// 到期串由调用方用与 DAO 同源的 RFC3339 工具现算，钳制与换算归
    /// REST/CLI 层。
    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()>;

    /// 签发一枚令牌（M50，spec §2；M54 增可选 TTL）：hash 入 `user_tokens`
    /// （明文 token 永不落库，R-M15-1 沿袭）；`expires_at` = RFC3339 UTC
    /// 到期串（**None = 永久**，缺省零漂移——R-M54-2 只做按次登录可选，
    /// 不做服务端全局缺省 TTL；到期串由调用方用与 DAO 同源的 RFC3339
    /// 工具现算，`expires_in_secs` 的钳制与换算归 REST/CLI 层）；用户不
    /// 存在 → `CoreError::NotFound`（REST 404）。返回新行 id（吊销的
    /// 定向键）。
    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64>;

    /// 用户令牌列表（M50）：按 id 升序（确定性，两后端同形——签发序）；
    /// [`TokenRecord`] 不含 hash。用户不存在 → 空集（404 由调用方前置
    /// get_user 区分，list_users 同口径）。
    async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>>;

    /// 吊销一枚令牌（M50）：`DELETE ... WHERE username AND id`——username
    /// 定域（不可跨用户吊销他人令牌）；返回删除行数（幂等：行不存在再删
    /// = 0，REST 204 对称 teams DELETE 先例）。
    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64>;

    // ---- M64：webhooks 订阅表（spec 2026-11-27，v19）——事件外发 ----

    /// 建订阅：游标初值 = 当时最大 event id（无历史 = 空串）——新订阅从
    /// 创建时刻起，不回放历史（R-M64-1）。url/kinds/secret 校验在 serve
    /// 写入面收口（API 是唯一写者）；返回完整行。
    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<WebhookRecord>;

    /// 全部订阅按 id 升序（确定性，两后端同形；含 disabled——管理面
    /// 要显示全量，调度器自行过滤 enabled）。
    async fn list_webhooks(&self) -> anyhow::Result<Vec<WebhookRecord>>;

    /// 部分更新（None 字段不动）：url / kinds / enabled；返回更新后完整
    /// 行；行不存在 → `None`（REST 404 由调用方映射）。
    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<WebhookRecord>>;

    /// 删订阅：返回是否删除（false = 行不存在，REST 404）。游标与
    /// attempts kv 残留无害（键含 sub id，订阅已删即永不触达）。
    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool>;

    /// 推进投递游标（调度器批末一次调用——最后成功投递的 event id）。
    /// 行不存在（并发删除）→ `Ok(())` 静默（订阅已删，投递面随下轮
    /// list_webhooks 收敛）。
    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()>;

    /// 游标增量读事件（投递面）：`id > after_id ORDER BY id ASC LIMIT n`
    /// ——ULID 时间有序走 PK 索引免新索引；`after_id` 空串 = 从头（游标
    /// 初值非空的常态订阅不会走到；空库新建即空串起步）。
    async fn list_events_since(&self, after_id: &str, limit: u32) -> anyhow::Result<Vec<Event>>;

    /// 吊销用户全部令牌（M50）：返回删除行数（无令牌/用户不存在 → 0，
    /// 空集语义；reset_user_token 内部复用）。
    async fn revoke_all_tokens(&self, username: &str) -> anyhow::Result<u64>;

    /// 重置 token（M50，R-M50-I2：替代 v15 的单列 set_user_token_hash——
    /// trait 面已移除）：吊销全部旧令牌 + **同锁/同事务**签发一枚
    /// label=`"reset"` 的新令牌（「重置 = 核弹」心智在多 token 下保持）；
    /// 用户不存在 → `CoreError::NotFound`（REST 404）。
    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()>;

    /// 升降超管位（M50）：单语句条件 UPDATE——**降级（false）需存在其他
    /// 超管行**（最后超管锁死，R-M15-4 同族；判定与写入同语句，
    /// [`StoreBackend::disable_user_guard_last_admin`] 同房式），升级恒放行；
    /// 返回是否生效（false = 锁死拒绝或行不存在，调用方以前置
    /// [`StoreBackend::get_user`] 区分 404 与 409）。
    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool>;

    /// 用户档案更新（v24）：`display_name` / `email` 逐字段独立——
    /// `None` = 不改；`Some("")` = 清空；`Some(v)` = 设值。行不存在 →
    /// `Ok(false)`（[`Self::set_user_admin`] 同款 bool；REST 404 由调用
    /// 方前置 get_user 收口）。档案是人读元数据：认证/授权/审计语义均
    /// 不参与。
    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool>;

    /// 软禁用/启用（`disabled=true` 落当前时间戳；false 置 NULL）；用户
    /// 不存在 → `CoreError::NotFound`。**最后超管锁死保护**：disable 走
    /// [`StoreBackend::disable_user_guard_last_admin`]（单语句条件判定，
    /// R-M15-4）；本方法保留给 enable（恢复路径恒放行）与测试往返。
    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()>;

    /// 物理删用户行 + **级联清理** `user_tokens` 与 `scope_acl` 同名行
    /// （v16 起令牌行先行清理——FK 顺序保证；同事务/同锁原子完成）；
    /// memories/events 软数据不动（R-M15-5）。返回 users 行删除
    /// 数（0 = 用户不存在 → `CoreError::NotFound`）。
    async fn delete_user_cascade(&self, username: &str) -> anyhow::Result<u64>;

    /// `is_admin = TRUE` 的 users 行数（最后超管锁死保护的判定查询，
    /// R-M15-4；bootstrap "default" 是配置身份不入 users 表，不占此名额）。
    async fn count_admin_users(&self) -> anyhow::Result<u64>;

    /// **锁死保护单语句化**（R-M15-4 审查裁定）：单条条件 UPDATE——
    /// `UPDATE users SET disabled_at = <now> WHERE username = $1 AND
    /// (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)`，
    /// 以 rows_affected 判定（true = 已禁用；false = 锁死拒绝或行已消失，
    /// 调用方以前置 [`StoreBackend::get_user`] 区分 404 与 409）。计数含
    /// 已禁用的超管行（is_admin 行数，Task A 语义保持）。
    ///
    /// 并发语义：SQLite 单连接互斥下语句天然串行；PG READ COMMITTED 下
    /// 计数子查询与写入同语句取快照——两并发语句禁**不同**的最后两个超管
    /// 行仍可双成（各自快照均见 count=2；与三步版语义一致，窗口收窄到
    /// 语句内；bootstrap "default" 恒为兜底入口、enable 可恢复）；同目标
    /// 行并发则行锁串行化，后到者重估谓词失败。
    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool>;

    /// 锁死保护版级联删除（同上 guard 谓词；v16 起因 user_tokens FK 要求
    /// 子行先行，单语句条件删除改为**行锁/同锁前置判定** + 同事务/同锁的
    /// `user_tokens`/`scope_acl` 级联清理 + users 删——同目标行串行化，
    /// 跨行计数窗与 disable 版同性质；true = 已删除，false = 锁死或行
    /// 已消失）。
    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool>;

    // ---- M21（spec §12.17，R-M21-1/5/6）：memory_edges DAO ----

    /// 邻居边查询（M21）：以 `ids` 为种子集，取图距离 ≤ `hops` 的
    /// **去重边集**（含种子直接触达的种子边），按 `(src_id, dst_id)`
    /// 升序确定性返回（ULID ASCII 字典序，两后端同形）。递归 CTE 下推
    /// ——`WITH RECURSIVE` 语法交集内实现（SQLite 动态 IN 占位 / PG
    /// `= ANY($1)` 文本数组），双后端语义等价（UNION 行级去重消环 +
    /// `depth < hops` 钳制终止）。`hops ∈ 1..=2`，越界（0 或 >2）明确
    /// 报错——2 跳钳制是深链爆炸防线（R-M21-6）；空种子集 → 空集
    /// （不触库，零漂移）。边是底账事实：两端记忆的逻辑状态
    /// （conflict/archived/pending）不过滤——浮现与否由检索侧谓词把门
    /// （R-M21-5）。
    async fn edges_for(&self, ids: &[String], hops: u32) -> anyhow::Result<Vec<Edge>>;

    /// 同 src 边集全换（M21，R-M21-2 link pass 的批量写口）：单事务内
    /// 先删**触达 `src_id` 的全部既有边**（`src_id = ? OR dst_id = ?`——
    /// canonical 存储序下 src 端点可能落在 dst 列，按端点删才是"全换
    /// 不留旧"的唯一一致语义），再按 [`canonical_edge`] 归一插入新集。
    /// 幂等：同参重跑结果一致（link pass 重扫安全）。写入校验单事务内
    /// fail-fast（任一不过整体回滚、零写入）：① [`ensure_edge_input`]
    /// （weight ∈ (0,1]、无自环、无重复 dst）；② 两端记忆在场且
    /// **scope 一致**（[`ensure_edge_scopes`]，R-M21-5 租户口径——
    /// 错误文案含两端 scope）。空 `edges` = 清空触达边（全换的空集形态）。
    async fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> anyhow::Result<()>;

    /// 删触达 `id` 的全部边（M21，R-M21-5 级联面）：记忆**物理清理**
    /// 路径的联动清理口（`src_id = id OR dst_id = id`），返回删除行数；
    /// 幂等（0 = 无触达边）。逻辑状态流转（conflict/archived）**不走
    /// 本口**——边是底账事实，状态是视图维度（R-M21-5）。
    async fn delete_edges_touching(&self, id: &str) -> anyhow::Result<u64>;

    // ---- M46（spec 2026-11-24 实体图谱）：entities / entity_relations DAO
    //（v14 两表；三法形态沿 memory_edges 先例——查询/写入/邻接遍历） ----

    /// 实体 UPSERT（M46，spec §2.2）：`name` 经 [`normalize_entity_name`]
    /// 归一后落库（存储即规范化形态）；同 `(scope, name)` 幂等——命中
    /// 既有行返回**既有 id**（created_at 不动），`type` 按 NULL 填充单调
    /// 升级（既有 NULL 采纳新值、已有值不覆盖）。跨 scope 同名 = 不同
    /// 实体行（M18）。返回行 id（小写 ULID）。入参校验
    /// [`ensure_entity_input`]（归一名非空白、scope 非空白）。
    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String>;

    /// scope 内实体查询（M46）：`names = None` → 该 scope 全部实体；
    /// `Some(names)` → 仅规范化名命中者（入参名经 [`normalize_entity_name`]
    /// 归一后匹配——与写入同口径，防两侧归一漂移）；空名集 → 空集
    /// （不触库）。按 `(name, id)` 升序确定性返回（PG 侧 `COLLATE "C"`
    /// 与 SQLite BINARY 序对齐，`list_acl` 同先例）；他 scope 实体不可见
    /// （M18 查询过滤口径）。
    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>>;

    /// 关系写入（M46，spec §2.1）：有向三元组 + 溯源。同 `(src_id, dst_id,
    /// predicate, source_memory_id)` 幂等（主键 DO NOTHING——重复抽取
    /// 不重复建边；同谓同对不同溯源、同对同源不同谓均为不同行）。单事务
    /// 内先做入参校验（[`ensure_relation_input`]：无自环、predicate 非空）
    /// 与三方 scope 校验（[`ensure_relation_scopes`]：两端实体与溯源记忆
    /// 均须在场且 scope 与声明一致——M18 租户口径，文案含两侧 scope），
    /// 校验不过零写入。方向**不做 canonical 折叠**——「A→B」与「B→A」
    /// 是不同事实。
    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()>;

    /// 实体邻接关系查询（M46，spec §2.3）：以 `ids` 为种子集，取图距离
    /// ≤ `hops` 的关系子图。**邻接发现按无向**（匹配实体可能居于关系
    /// 宾语位——只顺方向展开会漏「谁迁到了它」的入边；发现面与
    /// [`Self::edges_for`] 同构），**返回行保持有向三元组**（方向语义
    /// 不折叠）。scope 过滤逐步下推（walk 的每一跳都在 scope 内——跨
    /// scope 实体不可作中介，M18）；递归 CTE 形态与 [`Self::edges_for`]
    /// 同构（UNION 行级去重消环 + `depth < hops` 钳制终止）；`hops ∈
    /// 1..=2` 越界明确报错（[`ensure_edge_hops`] 复用——2 跳钳制是深链
    /// 爆炸防线）；空种子集 → 空集（不触库，零漂移）。关系是抽取面
    /// 底账事实：source_memory 的逻辑状态不过滤（消费面按溯源自行标注，
    /// spec §2.3——与 memory_edges「边是底账事实」同口径）。按
    /// `(src_id, dst_id, predicate, source_memory_id)` 升序确定性返回
    /// （主键全列，两后端同形）。
    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>>;

    // ---- M57 Part A（R-M57-3，spec 2026-11-27）：entity_aliases v18 三法
    //（形态沿 M46 实体四法先例——写入/单点解析/清单） ----

    /// 实体别名链接（M57 Part A，R-M57-3）：`alias` 经
    /// [`normalize_entity_name`] 归一后落库（存储即归一形态——与 canonical
    /// 名同口径，写入与查询两侧共用判定源防漂移）；`source` 为写者标记
    /// （provenance 惯例，v1 唯一写者 dream.entity）。四步**单事务**
    ///（sqlite conn 锁天然覆盖 / PG 事务块——校验不过零写入）：
    /// ① canonical 存在性（同 scope——M18：跨 scope 实体不可作别名目标）；
    /// ② alias 归一后不撞该 scope 任何 canonical 名（**别名与 canonical 名
    /// 不相交**——别名指到两个实体的歧义消不掉；含自身目标名，自指同拒）；
    /// ③ 幂等：同 `(scope, alias)` 已链**同目标** → no-op（不报错不重复
    /// 行），已链**异目标** → Invalid；④ INSERT（小写 ULID id +
    /// `now` 时间戳）。`UNIQUE(scope, alias)` 为库级兜底（跨 scope 同名
    /// 别名是不同行，M18）。入参校验 [`ensure_alias_input`]（四参非空白）。
    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<()>;

    /// 别名解析（M57 Part A，R-M57-3）：`alias` 归一后单点查
    /// `(scope, alias)` → 命中返回 canonical_id，未命中 None（消费面：
    /// entity pass 消歧的精确命中级）。入参先归一（与写入同口径）；他
    /// scope 别名不可见（M18 查询过滤口径）。空白入参 Invalid
    /// （[`ensure_alias_name`] / [`ensure_scope_input`]）。
    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>>;

    /// scope 内别名清单（M57 Part A，R-M57-3）：`(alias, canonical_id)`
    /// 元组集。`names = None` → 该 scope 全量（search_graph_hits 候选名集
    /// 扩展面——拉全量别名与现状全量拉实体同量级）；`Some(names)` → 入参
    /// 归一后命中过滤（与写入同口径）；空名集 → 空集（不触库）。按
    /// `(alias, canonical_id)` 升序确定性返回（PG `COLLATE "C"` 与 SQLite
    /// BINARY 序对齐，[`Self::entities_for`] 同先例）；他 scope 别名不可见
    /// （M18）。
    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>>;

    // ---- M86（spec 2026-11-28 A3）：conflicts 矛盾裁决表三法（v22 表；
    // 形态沿 handoffs DAO 先例——写入/单点/清单） ----

    /// 落矛盾记录（M86 A3）：id（小写 ULID）与 `created_at`（RFC3339
    /// 纳秒定宽）服务端生成、`status` 恒 `open` 初态（resolved/dismissed
    /// 终态归 T4 裁决面）；`evidence` 为调用方过 redact 通道后的 LLM
    /// 裁决理由摘要（DAO 不再滤）。写入校验 [`ensure_conflict_input`]
    /// （owner/left_id 非空白、双侧不自指，`CoreError::Invalid`）。矛盾对
    /// 形态见 [`crate::model::NewConflict`]（right NULL = 裁决对象即
    /// left）。**重复落表不合并**——同一记忆多次 flagged 各自成行
    /// （版本链 reason 已防重；队列去重是 T4 读面裁量，写面保留全量
    /// 审计轨迹）。返回完整行（id 供调用方落 `conflicts.opened` 事件）。
    async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord>;

    /// 矛盾记录列表（M86 A3，T4 审阅队列的读取口）：`owner = None` =
    /// 全量（**门在 serve 层做**——本人库 owner 过滤 / 超管全量，沿
    /// transcripts 列表 M53 门形态；DAO 不判权限）；`statuses` 为状态
    /// 过滤集（空切片 = 不过滤）；至多 `limit` 条。确定性排序
    /// `created_at DESC, id ASC`（最新在前，`list_recent_events` 同先例
    /// ——PG 侧 `COLLATE "C"` 与 SQLite BINARY 序对齐）。
    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>>;

    /// 按 id 原样读矛盾记录；未命中 → `None`。kind/status 坏值（外部
    /// 手工改库绕过 CHECK 的理论残态）→ 数据损坏 `CoreError::Invalid`
    /// （tags/sources JSON、handoff status 同先例）。
    async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>>;

    /// 裁决矛盾记录（M86 A3，T4 终态写入面）：**单事务**内完成行终态 +
    /// 记忆态迁移（[`crate::sqlite::SqliteStore::apply_memory_proposal`]
    /// 的写链形态——快照与状态变更同事务，拒写连同快照回滚）。入参
    /// `to` 只收 Resolved/Dismissed（Open 是调用方 bug → `Invalid`）；
    /// `abandon`/`restore` 为迁移决定（门面按 action/keep/矛盾对形态
    /// 算好传入，DAO 不重复推导）。事务内序：
    /// ① 读行：缺 → `NotFound`；非 open → `IllegalTransition`（已
    ///    resolved/dismissed 再裁——serve 409 形态一）；
    /// ② `abandon` 逐条：现态 Conflict/Active → 旧行快照入版本链
    ///    （reason 入参）+ 置 archived（守卫下沉 WHERE，T-C4）；其余态
    ///    （archived/pending）→ `IllegalTransition`（目标记忆态不符
    ///    ——serve 409 形态二）；
    /// ③ `restore` 逐条：Conflict → 快照 + 置 active；Active → 幂等
    ///    跳过不落版本快照（kept 侧本就 active 的典型态——on_write
    ///    双侧的旧条；当前行原样入返回集）；其余态同②拒；
    /// ④ 行终态条件 UPDATE（`WHERE status = 'open'` 原子判定并发再裁，
    ///    0 行 → `IllegalTransition`）。
    /// 返回 [`crate::model::ConflictResolution`]（终态行 + 迁移后行集
    /// ——门面以此同步检索索引）。
    #[allow(clippy::too_many_arguments)]
    async fn resolve_conflict(
        &self,
        id: &str,
        to: ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<crate::model::ConflictResolution>;

    /// 导出独立快照到 `dst`（SQLite 为 `VACUUM INTO` 产物；PG 侧为
    /// pg_dump 产物，T2）。M6-B2 起两步原子写：先落 `<dst>.tmp` 再
    /// rename 到 `dst`（强退至多留 .tmp 残留，正式名要么完整要么不
    /// 存在——恢复侧只认正式名）；父目录缺失时先创建。
    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()>;

    /// 快照产物文件后缀（含点；M3-4 / T2 Minor-2）：门面
    /// [`crate::Lingtai::snapshot`] 的命名与备份 prune 的过滤按后端取
    /// （sqlite `.db`、pg 的 pg_dump 自定义格式 `.dump`）。同步默认方法，
    /// 后端按自身快照产物形态覆盖。
    fn snapshot_suffix(&self) -> &'static str {
        ".db"
    }

    /// 存储后端标识（M4-B3 / R-M4-2）：serve 的 `/api/*` 只读响应头
    /// `x-lingtai-storage` 取此值（`"sqlite"` | `"postgres"`），doctor
    /// 后端探测显示同源。**无默认实现**（M4-C，B 批递延）：新增后端漏报
    /// 在编译期即失败，不再有"忘覆盖而静默报 sqlite"的窗口（与
    /// [`StoreBackend::snapshot_suffix`] 的默认方法先例有意相左）。
    fn backend_name(&self) -> &'static str;

    /// BM25 通道能力探询（M16，spec §12.12-2）：本后端是否提供**引擎内置**
    /// BM25 检索。sqlite 恒 false（门面回落本地 tantivy，行为逐字节现状）；
    /// pg 按配置——pg_search 模式 true / tantivy 逃生舱 false。**无默认
    /// 实现**（同 [`StoreBackend::backend_name`] 先例：新增后端漏答在
    /// 编译期即失败，不留"忘覆盖而静默回落"的窗口）。
    fn bm25_native(&self) -> bool;

    /// 引擎内置 BM25 检索（M16，spec §12.12-2）：`query_tokens` 为 Rust
    /// 侧 jieba 预分词 token 数组（[`crate::index::Indexer::tokenize_query`]
    /// 产物——pg_search 形态 `|||` 数组查询的规避空格污染前提）；`cap`
    /// 为调用侧召回窗上限（over-fetch CAP 口径照旧）。返回
    /// `Some(hits)` = 本后端承担 BM25 通道（hits 已按 `(score DESC,
    /// id ASC)` 确定性排序，score 为引擎 BM25 分——rank 由调用侧按序
    /// 赋予）；`Ok(None)` = 无内置通道，门面回落本地 tantivy
    /// [`crate::index::Indexer::search`]（默认实现；sqlite 全链路 / PG
    /// tantivy 逃生舱——既有语义逐字节保持）。空 token 数组 →
    /// `Some(vec![])`（0 命中，与 tantivy 空查询语义对齐）。
    ///
    /// 签名注记：任务 brief 给出的裸 `Option<Vec<SearchHit>>` 收口为
    /// `Result<Option<..>>`——错误通道与本 trait 其余 async 方法同构
    /// （`anyhow::Result`），SQL 失败原样上抛而非吞错降级（fail-closed；
    /// 详见任务报告的自审发现）。
    async fn bm25_search(
        &self,
        _query_tokens: &[String],
        _filter: &crate::index::MemFilter,
        _cap: usize,
    ) -> anyhow::Result<Option<Vec<crate::index::SearchHit>>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// （M83 快审修复防回归）retention_days 巨值不 panic：chrono 直减
    /// 越界（≳95M 天）曾 panic 且调度任务静默死；checked 回退 epoch 后
    /// cutoff = 1970——现实库无 `at < 1970` 行 → 恒零候选（保留期视为
    /// 无穷不清）。正常量级路径同测锁定（30 天 = 减法正确性）。
    #[test]
    fn retention_cutoff_huge_days_no_panic() {
        let now = "2026-11-28T00:00:00Z";
        let huge = retention_cutoff(now, u32::MAX).expect("巨值不 panic");
        assert_eq!(
            huge, "1970-01-01T00:00:00.000000000Z",
            "越界回退 epoch（语义 = 无候选）"
        );
        let normal = retention_cutoff(now, 30).expect("正常量级");
        assert_eq!(normal, "2026-10-29T00:00:00.000000000Z", "30 天减法正确");
    }

    // ---- M21（spec §12.17，R-M21-1）：无向边 canonical 存储序 ----

    /// 字典序小者恒 src（与参数序无关——写入侧与查询侧共用防双向重复）；
    /// 相等如实返回（自环由 [`ensure_edge_input`] 在写入面拒绝）；比较
    /// 为 UTF-8 字节序（ULID 恒 ASCII，`01A` < `01z`）。存储层双后端
    /// 等价由 pg.rs dual_tests 的 edges 用例锁定。
    #[test]
    fn canonical_edge_orders_lexicographically() {
        let (s, d) = canonical_edge("01b", "01a");
        assert_eq!((s.as_str(), d.as_str()), ("01a", "01b"), "字典序小者为 src");
        let (s, d) = canonical_edge("01a", "01b");
        assert_eq!(
            (s.as_str(), d.as_str()),
            ("01a", "01b"),
            "参数序不影响 canonical 序（无向语义）"
        );
        // 相等：纯函数如实返回（幂等）；自环拒绝在 replace_edges 写入面
        let (s, d) = canonical_edge("01a", "01a");
        assert_eq!((s.as_str(), d.as_str()), ("01a", "01a"));
        // 字节序：大写 ASCII < 小写（非 locale 宽容比较）
        let (s, _) = canonical_edge("01z", "01A");
        assert_eq!(s, "01A", "比较须逐字节（大写 < 小写）");
        // 多字节按 UTF-8 字节序（与两后端 TEXT/BINARY 列序同口径）
        let (s, _) = canonical_edge("记忆乙", "记忆甲");
        assert_eq!(s, "记忆乙", "UTF-8 字节序（乙 < 甲）");
        // 返回 owned（防调用方误持借用跨 await）
        let pair = canonical_edge("01a", "01b");
        assert_eq!(pair, ("01a".to_string(), "01b".to_string()));
    }

    /// 写入入参域校验：weight 越界（0 / 负 / >1）拒绝且文案含两端 id
    /// 与 (0,1] 口径；边界值 1.0 与极小正数放行；自环拒绝；批内重复
    /// dst 拒绝（双后端 DAO 开头的共用守卫，行为由 dual_tests 间接锁定）。
    #[test]
    fn ensure_edge_input_validates_weight_selfloop_dup() {
        let ne = |dst: &str, w: f64| NewEdge {
            dst_id: dst.into(),
            weight: w,
            reason: "rule:knn".into(),
        };
        // 合法批：边界 1.0 与极小正数
        assert!(ensure_edge_input("01a", &[ne("01b", 1.0), ne("01c", 0.000_1)]).is_ok());
        assert!(
            ensure_edge_input("01a", &[]).is_ok(),
            "空批合法（全换空集）"
        );
        // weight 越界：0 / 负 / >1，文案含「(0,1]」与两端 id
        for bad in [0.0, -0.5, 1.5, f64::NAN] {
            let err = ensure_edge_input("01a", &[ne("01b", bad)]).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad:?} 应 Invalid：{err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains("(0,1]"), "文案含统一口径：{msg}");
            assert!(msg.contains("01b"), "文案含 dst 端点：{msg}");
        }
        // 自环拒绝
        let err = ensure_edge_input("01a", &[ne("01a", 0.5)]).unwrap_err();
        assert!(err.to_string().contains("self-loop"), "{err}");
        // 批内重复 dst 拒绝
        let err = ensure_edge_input("01a", &[ne("01b", 0.5), ne("01b", 0.6)]).unwrap_err();
        assert!(err.to_string().contains("重复"), "{err}");
    }

    /// hops 域校验：1/2 放行，0/3/99 明确报错（文案含须为 1..=2 与
    /// R-M21-6 钳制依据——dual_tests 的 edges_for 用例经 DAO 间接锁定
    /// 本守卫在两后端同触发）。
    #[test]
    fn ensure_edge_hops_bounds() {
        assert!(ensure_edge_hops(1).is_ok());
        assert!(ensure_edge_hops(2).is_ok());
        for bad in [0, 3, 99] {
            let err = ensure_edge_hops(bad).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad} 应 Invalid：{err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains("1..=2"), "文案含 hops 域：{msg}");
            assert!(msg.contains(&bad.to_string()), "文案含实际值 {bad}：{msg}");
        }
    }

    /// scope 一致性校验（R-M21-5）：两端同 scope 放行；不一致拒绝且
    /// 文案含**两端 scope 值**；任一端点缺失（悬空边）拒绝。
    #[test]
    fn ensure_edge_scopes_rejects_cross_scope_and_dangling() {
        let mut scopes = std::collections::HashMap::new();
        scopes.insert("01a".to_string(), "personal:hjx".to_string());
        scopes.insert("01b".to_string(), "personal:hjx".to_string());
        scopes.insert("01t".to_string(), "team:eng".to_string());
        let lookup = |id: &str| scopes.get(id).cloned();
        let ne = |dst: &str| NewEdge {
            dst_id: dst.into(),
            weight: 0.5,
            reason: String::new(),
        };
        assert!(ensure_edge_scopes("01a", &[ne("01b")], lookup).is_ok());
        // 跨 scope：文案含两端 scope（M18 租户口径）
        let err = ensure_edge_scopes("01a", &[ne("01t")], lookup).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("personal:hjx") && msg.contains("team:eng"),
            "{msg}"
        );
        assert!(msg.contains("跨 scope"), "{msg}");
        // 悬空端点：src 缺失 / dst 缺失均拒绝
        let err = ensure_edge_scopes("01nope", &[ne("01b")], lookup).unwrap_err();
        assert!(err.to_string().contains("不存在"), "{err}");
        let err = ensure_edge_scopes("01a", &[ne("01nope")], lookup).unwrap_err();
        assert!(err.to_string().contains("不存在"), "{err}");
    }

    // ---- M46（spec 2026-11-24 实体图谱）：规范化与校验纯函数 ----

    /// 规范化 = 大小写折叠（Unicode `to_lowercase`）：ASCII 折叠、带音符
    /// 折叠、CJK 恒等；**不触空白**（trim/空白折叠递延——归一起步口径，
    /// spec §2.2）；入参不可变（新分配返回）。双后端 DAO 行为等价由
    /// pg.rs dual_tests 的 entity 用例锁定（写入/查询共用本源）。
    #[test]
    fn normalize_entity_name_folds_case_only() {
        assert_eq!(normalize_entity_name("PostgreSQL"), "postgresql");
        assert_eq!(normalize_entity_name("ALICE"), "alice");
        assert_eq!(normalize_entity_name("Alice"), "alice");
        assert_eq!(normalize_entity_name("Café"), "café", "带音符折叠");
        assert_eq!(
            normalize_entity_name("张三"),
            "张三",
            "CJK 恒等（无大小写）"
        );
        // 只折叠不改空白：前后空白保留（归一面递延，空白形态是不同名）
        assert_eq!(normalize_entity_name(" spaced "), " spaced ");
        assert_eq!(normalize_entity_name(""), "");
    }

    /// ensure_entity_input / ensure_scope_input 域：空白名（含纯空白——
    /// 折叠不动空白）与空白 scope 拒绝；合法（含 CJK/带空白名）放行。
    #[test]
    fn ensure_entity_and_scope_input_domain() {
        assert!(ensure_entity_input("postgresql", "personal:hjx").is_ok());
        assert!(ensure_entity_input("张三", "team:eng").is_ok());
        assert!(ensure_entity_input(" spaced ", "personal:hjx").is_ok());
        for bad_name in ["", "  ", "\t"] {
            let err = ensure_entity_input(bad_name, "personal:hjx").unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad_name:?} 应 Invalid：{err:?}"
            );
            assert!(
                err.to_string().contains("entity name"),
                "文案点名 entity name：{err}"
            );
        }
        for bad_scope in ["", "  "] {
            let err = ensure_entity_input("x", bad_scope).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad_scope:?} 应 Invalid：{err:?}"
            );
            assert!(err.to_string().contains("scope"), "文案点名 scope：{err}");
        }
        // 读面共用同源：空白 scope 同口径拒绝
        assert!(ensure_scope_input("personal:hjx").is_ok());
        assert!(ensure_scope_input(" ").is_err());
    }

    /// ensure_relation_input 域：自环拒绝（文案 self-loop）；空/纯空白
    /// predicate 拒绝（文案 predicate）；合法（两端不同 + 非空谓词）放行。
    #[test]
    fn ensure_relation_input_domain() {
        assert!(ensure_relation_input("01a", "01b", "负责").is_ok());
        assert!(ensure_relation_input("01a", "01b", "  works on  ").is_ok());
        let err = ensure_relation_input("01a", "01a", "负责").unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
        assert!(err.to_string().contains("self-loop"), "{err}");
        for bad_pred in ["", "  "] {
            let err = ensure_relation_input("01a", "01b", bad_pred).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad_pred:?} 应 Invalid：{err:?}"
            );
            assert!(
                err.to_string().contains("predicate"),
                "文案点名 predicate：{err}"
            );
        }
    }

    /// 三方 scope 校验全矩阵（R-M18 口径）：两端实体 + 溯源记忆同 scope
    /// 放行；任一实体缺失 → 不存在；任一实体跨 scope → 拒绝且文案含
    /// 两侧 scope；溯源缺失/跨 scope 同口径（文案点名溯源）。
    #[test]
    fn ensure_relation_scopes_matrix() {
        let mut entities = std::collections::HashMap::new();
        entities.insert("e1".to_string(), "personal:hjx".to_string());
        entities.insert("e2".to_string(), "personal:hjx".to_string());
        entities.insert("e9".to_string(), "team:eng".to_string());
        let entity_scope = |id: &str| entities.get(id).cloned();
        let mut memories = std::collections::HashMap::new();
        memories.insert("m1".to_string(), "personal:hjx".to_string());
        memories.insert("m9".to_string(), "team:eng".to_string());
        let memory_scope = |id: &str| memories.get(id).cloned();

        // 合法：三方同 scope
        assert!(
            ensure_relation_scopes("e1", "e2", "m1", "personal:hjx", entity_scope, memory_scope)
                .is_ok()
        );
        // 悬空端点：src / dst 缺失
        for (src, dst) in [("nope", "e2"), ("e1", "nope")] {
            let err =
                ensure_relation_scopes(src, dst, "m1", "personal:hjx", entity_scope, memory_scope)
                    .unwrap_err();
            assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
            assert!(err.to_string().contains("不存在"), "{err}");
        }
        // 跨 scope 端点：文案含两侧 scope（M18 口径）
        for (src, dst) in [("e1", "e9"), ("e9", "e1")] {
            let err =
                ensure_relation_scopes(src, dst, "m1", "personal:hjx", entity_scope, memory_scope)
                    .unwrap_err();
            let msg = err.to_string();
            assert!(msg.contains("跨 scope"), "{msg}");
            assert!(
                msg.contains("personal:hjx") && msg.contains("team:eng"),
                "文案含两侧 scope：{msg}"
            );
        }
        // 溯源缺失
        let err = ensure_relation_scopes(
            "e1",
            "e2",
            "nope",
            "personal:hjx",
            entity_scope,
            memory_scope,
        )
        .unwrap_err();
        assert!(err.to_string().contains("不存在"), "{err}");
        // 溯源跨 scope：文案点名溯源 + 两侧 scope
        let err =
            ensure_relation_scopes("e1", "e2", "m9", "personal:hjx", entity_scope, memory_scope)
                .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("溯源"), "文案点名溯源面：{msg}");
        assert!(
            msg.contains("personal:hjx") && msg.contains("team:eng"),
            "文案含两侧 scope：{msg}"
        );
    }

    // ---- M14（spec §12.10-1，R-M14-1）：替换三态纯字节判定 ----

    /// 判定矩阵：等值 = Unchanged（同串也是前缀，等值优先）；恰含前缀 =
    /// Growth；差一字节/收缩/中插/分叉 = Rewrite。双后端行为等价由
    /// upsert_transcript_tristate 参数化测试锁定（sqlite.rs / pg.rs）。
    #[test]
    fn replace_kind_classify_byte_exact() {
        // 逐字节相同 → Unchanged
        assert_eq!(ReplaceKind::classify("abc", "abc"), ReplaceKind::Unchanged);
        assert_eq!(ReplaceKind::classify("", ""), ReplaceKind::Unchanged);
        assert_eq!(
            ReplaceKind::classify("会话", "会话"),
            ReplaceKind::Unchanged
        );
        // new 恰以 old 为前缀 → Growth（续写；空旧串是新串前缀同理）
        assert_eq!(ReplaceKind::classify("abc", "abcdef"), ReplaceKind::Growth);
        assert_eq!(ReplaceKind::classify("", "x"), ReplaceKind::Growth);
        assert_eq!(
            ReplaceKind::classify("会话", "会话续写"),
            ReplaceKind::Growth
        );
        // 其余一切 → Rewrite：差一字节
        assert_eq!(
            ReplaceKind::classify("abcdef", "abcdeX"),
            ReplaceKind::Rewrite
        );
        // 收缩（回退）：old 不再是 new 的前缀
        assert_eq!(ReplaceKind::classify("abcdef", "abc"), ReplaceKind::Rewrite);
        // 中插（前缀关系断裂）
        assert_eq!(
            ReplaceKind::classify("abcdef", "abcXdef"),
            ReplaceKind::Rewrite
        );
        // 多字节字符集下同口径（字节前缀 = 字符前缀）
        assert_eq!(
            ReplaceKind::classify("会话甲", "会话乙"),
            ReplaceKind::Rewrite
        );
        // 大小写敏感（逐字节，非 ASCII 大小写宽容）
        assert_eq!(ReplaceKind::classify("Abc", "abc"), ReplaceKind::Rewrite);
    }

    /// M11（R-M11-2）：尾星 → 前缀；纯星/空前缀 → Invalid；无星 → 精确。
    /// matches 与三面（SQL substr / 索引 / knn）同语义（双后端参数化
    /// 测试在 pg.rs 锁定 SQL 面）。
    #[test]
    fn scope_sel_parse_and_matches() {
        assert_eq!(
            ScopeSel::parse("team:eng").unwrap(),
            ScopeSel::Exact("team:eng".into())
        );
        assert_eq!(
            ScopeSel::parse("team:eng*").unwrap(),
            ScopeSel::Prefix("team:eng".into())
        );
        // 纯星（空前缀）→ Invalid（匹配一切 = 越权面，400）；空串无尾星
        // → Exact("")（REST 的空参数 400 由端点既有守卫承担，语义源不重叠）
        let err = ScopeSel::parse("*").unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
        assert_eq!(ScopeSel::parse("").unwrap(), ScopeSel::Exact("".into()));
        // None 直通
        assert_eq!(ScopeSel::parse_opt(None).unwrap(), None);

        // matches：前缀命中子树；逐字符前缀（无分隔符感知）——
        // `team:engops` 同样以 `team:eng` 起头，命中是 substr 语义的本义
        // （SQL substr 版同口径；需要按段过滤时用 `team:eng:*`）
        let p = ScopeSel::parse("team:eng*").unwrap();
        assert!(p.matches("team:eng"));
        assert!(p.matches("team:eng:be"));
        assert!(p.matches("team:engops"));
        assert!(!p.matches("team:ops"));
        let seg = ScopeSel::parse("team:eng:*").unwrap();
        assert!(!seg.matches("team:eng"), "带冒号前缀不含裸父名");
        assert!(seg.matches("team:eng:be"));
        let e = ScopeSel::parse("team:eng").unwrap();
        assert!(e.matches("team:eng"));
        assert!(!e.matches("team:eng:be"));

        // 逐字节（非 LIKE 大小写宽容）：大小写不同不命中
        let mixed = ScopeSel::parse("Team:Eng*").unwrap();
        assert!(!mixed.matches("team:eng"), "前缀比较须逐字节");

        // 字符窗宽（SQL substr 参数）：多字节前缀按字符数
        assert_eq!(ScopeSel::prefix_window_chars("team:eng"), 8);
        assert_eq!(ScopeSel::prefix_window_chars("团队:工程"), 5);
    }

    fn row(scope: &str, user: &str, role: Role) -> AclRow {
        AclRow {
            scope: scope.into(),
            user: user.into(),
            role,
        }
    }

    /// 内存可见谓词全矩阵（M10-TA，R-M10-1）：(非 personal) ∪
    /// (personal:<me>) ∪ (显式行)；SQL 版一致性由双后端参数化测试锁定。
    #[test]
    fn scope_view_is_visible_matrix() {
        let view = ScopeView::new(
            "bob",
            vec![
                row("personal:alice", "bob", Role::Reader),
                row("team:eng", "carol", Role::Writer),
            ],
            Vec::new(),
            Vec::new(),
        );
        // 非 personal 前缀（team/global/裸名/近似前缀）→ 可见
        for scope in ["team:eng", "global:x", "anything", "personality:x"] {
            assert!(view.is_visible(scope), "{scope} 非 personal 前缀应可见");
        }
        // 本人 personal → 可见；他人 personal 无行 → 不可见
        assert!(view.is_visible("personal:bob"));
        assert!(
            !view.is_visible("personal:carol"),
            "无行他人 personal 不可见"
        );
        // 显式行覆盖默认（personal 可分享，R-M9-6 行>默认）：
        // (personal:alice, bob) 命中 → 可见
        assert!(
            view.is_visible("personal:alice"),
            "显式行覆盖 personal 默认私有"
        );
        // 行只对 (scope, user) 精确命中生效：他人行不授权我
        let others_row = ScopeView::new(
            "bob",
            vec![row("personal:carol", "alice", Role::Admin)],
            Vec::new(),
            Vec::new(),
        );
        assert!(!others_row.is_visible("personal:carol"), "他人行不授权我");
        // 前缀边界：personal: 后为空 ≠ personal:bob
        assert!(
            !view.is_visible("personal:"),
            "空 user 的 personal 不等于 personal:bob"
        );
        // M32: 项目打标（spec §A1-2）——三段子 scope personal:<owner>:<project>
        // 归首段 owner：本人子树可见、他人子树无行不可见（两段语义沿首段
        // 自然保持）
        assert!(
            view.is_visible("personal:bob:lingtai"),
            "本人项目子 scope 可见（首段 == 本人）"
        );
        assert!(
            !view.is_visible("personal:carol:lingtai"),
            "他人项目子 scope 无行不可见"
        );
        // 前缀边界不放宽：personal:bob2 不是 personal:bob 的子 scope
        assert!(
            !view.is_visible("personal:bob2"),
            "personal:bob2 ≠ personal:bob（子段须以 : 分隔）"
        );
    }

    // ---- M13（spec §12.9-1，R-M13-1）：created_at 时间区间 ----

    /// 解析与归一：`+08:00` 与 `Z` 的同一时刻归一为同一字符串（跨时区
    /// 等价的语义源）；无时区/垃圾串/空串 → Invalid（REST 400 语义源）；
    /// 两界均缺 → None（调用方零漂移）。
    #[test]
    fn time_range_parse_normalizes_and_validates() {
        // Z 形与 +08:00 形同一时刻 → 同一归一串（定宽 UTC 形态）
        let z = TimeRange::parse_opt(Some("2026-11-18T00:00:00Z"), None)
            .unwrap()
            .unwrap();
        let cst = TimeRange::parse_opt(Some("2026-11-18T08:00:00+08:00"), None)
            .unwrap()
            .unwrap();
        assert_eq!(z, cst, "+08:00 与 Z 同一时刻须归一为同一区间");
        assert_eq!(
            z.since.as_deref(),
            Some("2026-11-18T00:00:00.000000000Z"),
            "归一到纳秒 9 位定宽 + Z（字典序 = 时间序的根基）"
        );
        // 小数位宽度归一：不足 9 位补零
        let frac = TimeRange::parse_opt(Some("2026-11-18T00:00:00.5Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            frac.since.as_deref(),
            Some("2026-11-18T00:00:00.500000000Z")
        );
        // 负偏移换算：-05:00 的 19:00 = 次日 00:00Z
        let neg = TimeRange::parse_opt(Some("2026-11-18T19:00:00-05:00"), None)
            .unwrap()
            .unwrap();
        assert_eq!(neg.since.as_deref(), Some("2026-11-19T00:00:00.000000000Z"));
        // until 单独在场；两界均在
        let both = TimeRange::parse_opt(Some("2026-11-18T00:00:00Z"), Some("2026-11-19T00:00:00Z"))
            .unwrap()
            .unwrap();
        assert_eq!(
            both.until.as_deref(),
            Some("2026-11-19T00:00:00.000000000Z")
        );

        // 均缺 → None；空串/纯空白/无时区/垃圾/非法月 → Invalid
        assert!(TimeRange::parse_opt(None, None).unwrap().is_none());
        for bad in [
            "",
            "  ",
            "2026-11-18T00:00:00",
            "2026-11-18",
            "garbage",
            "2026-13-01T00:00:00Z",
        ] {
            let err = TimeRange::parse_opt(Some(bad), None).unwrap_err();
            assert!(
                matches!(err, CoreError::Invalid(_)),
                "{bad:?} 应为 Invalid：{err:?}"
            );
        }
        // until 侧同口径
        let err = TimeRange::parse_opt(None, Some("nope")).unwrap_err();
        assert!(matches!(err, CoreError::Invalid(_)), "{err:?}");
    }

    // ---- M60：改写产物时间构造器（R-M60-1/2）----

    /// 改写次行两段 → TimeRange：合法双界归一 UTC 定宽（带时区偏移
    /// 输入）、单界×2、两界皆缺 → None、倒挂 → None（不可信弃用）、
    /// 非法 RFC3339/缺时区 → None（normalize_bound 同口径）、等界合法。
    /// 注：归一期望值以 `normalize_bound` 实际输出为准（纳秒恒 9 位
    /// 定宽 + `Z`，与既有 `time_range_parse_normalizes_and_validates`
    /// 同款形态）。
    #[test]
    fn time_range_from_rewrite_pair_matrix() {
        use super::TimeRange;
        // 合法双界：归一 UTC 定宽（带时区偏移输入）
        let r = TimeRange::from_rewrite_pair(
            Some("2026-11-16T00:00:00+08:00"),
            Some("2026-11-23T00:00:00+08:00"),
        )
        .unwrap();
        assert_eq!(r.since.as_deref(), Some("2026-11-15T16:00:00.000000000Z"));
        assert_eq!(r.until.as_deref(), Some("2026-11-22T16:00:00.000000000Z"));
        // 单界×2：空段/缺席段 → None 界
        let r = TimeRange::from_rewrite_pair(None, Some("2026-11-23T00:00:00Z")).unwrap();
        assert_eq!(r.since, None);
        let r = TimeRange::from_rewrite_pair(Some("2026-11-16T00:00:00Z"), None).unwrap();
        assert_eq!(r.until, None);
        // 两界皆 None → None（恒真区间无意义）
        assert!(TimeRange::from_rewrite_pair(None, None).is_none());
        // 倒挂 → None（R-M60-2：不可信弃用）
        assert!(
            TimeRange::from_rewrite_pair(
                Some("2026-11-23T00:00:00Z"),
                Some("2026-11-16T00:00:00Z")
            )
            .is_none()
        );
        // 非法 RFC3339 / 缺时区 → None（normalize_bound 同口径）
        assert!(TimeRange::from_rewrite_pair(Some("not-a-time"), None).is_none());
        assert!(TimeRange::from_rewrite_pair(Some("2026-11-16T00:00:00"), None).is_none());
        // 等界合法（闭区间 since==until）
        assert!(
            TimeRange::from_rewrite_pair(
                Some("2026-11-16T00:00:00Z"),
                Some("2026-11-16T00:00:00Z")
            )
            .is_some()
        );
    }

    /// contains_created：闭区间（两端 = 界值恰好命中）、界外剔除；
    /// DateTime 绑定形态（PG 用）与字符串界同一时刻。
    #[test]
    fn time_range_contains_closed_interval() {
        // 上界用 +08:00 形态（12:00+08:00 = 04:00Z）：同区间跨时区表达
        let r = TimeRange::parse_opt(
            Some("2026-11-18T00:00:00Z"),
            Some("2026-11-18T12:00:00+08:00"),
        )
        .unwrap()
        .unwrap();
        // 闭区间：两端恰好命中
        assert!(r.contains_created("2026-11-18T00:00:00.000000000Z"));
        assert!(r.contains_created("2026-11-18T04:00:00.000000000Z"));
        assert!(r.contains_created("2026-11-18T02:30:00.123456789Z"));
        assert!(!r.contains_created("2026-11-17T23:59:59.999999999Z"));
        assert!(!r.contains_created("2026-11-18T04:00:00.000000001Z"));
        // 空区间恒真（防御形态；parse_opt 折叠后 Some 自带至少一界）
        assert!(TimeRange::default().contains_created("1970-01-01T00:00:00.000000000Z"));
        // PG 绑定形态：归一串 ↔ DateTime 同一时刻
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.000000000Z"
        );
        assert_eq!(
            r.until_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T04:00:00.000000000Z"
        );
        // 单界形态：另一界不设限
        let only_since = TimeRange::parse_opt(Some("2026-11-18T00:00:00Z"), None)
            .unwrap()
            .unwrap();
        assert!(only_since.contains_created("2999-01-01T00:00:00.000000000Z"));
        assert!(only_since.until_dt().is_none());
    }

    /// R1（亚 µs 下界跨后端分歧）：PG TIMESTAMPTZ 只有 µs 分辨率且 sqlx
    /// 编码向下截整——floor 会**放松**下界（界下同 µs 滑窗内的 µs 对齐行
    /// 被 PG SQL 路误含，sqlite 字典序与融合前 retain 路则正确排除）。
    /// 修法：下界的 **PG 绑定值**（`since_dt`）亚 µs 分量向上取整到下一
    /// µs——归一串保持 ns 精确（「since = 行 created_at 原串」的闭区间
    /// 惯例在 sqlite 亚 µs 行上仍成立）；until 绑定不取整（floor 收紧
    /// 上界，与字典序同向，本就一致）。
    #[test]
    fn time_range_since_dt_ceil_to_microsecond() {
        // 归一串保留 ns 精度（两侧均是）
        let r = TimeRange::parse_opt(
            Some("2026-11-18T00:00:00.000000789Z"),
            Some("2026-11-18T00:00:00.000000789Z"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            r.since.as_deref(),
            Some("2026-11-18T00:00:00.000000789Z"),
            "归一层不取整（ns 精确）"
        );
        assert_eq!(r.until.as_deref(), Some("2026-11-18T00:00:00.000000789Z"));
        // PG 绑定：since_dt ceil 到下一 µs；until_dt 原样
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.000001000Z",
            "since 绑定亚 µs 向上取整"
        );
        assert_eq!(
            r.until_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.000000789Z",
            "until 绑定不取整"
        );
        // 进位跨秒：999999789ns → 下一秒整
        let r = TimeRange::parse_opt(Some("2026-11-18T00:00:00.999999789Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:01.000000000Z",
            "跨秒进位"
        );
        // µs 对齐入参幂等（500ms = 500000000ns，sub-µs 分量 0）
        let r = TimeRange::parse_opt(Some("2026-11-18T00:00:00.5Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            r.since_dt()
                .unwrap()
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            "2026-11-18T00:00:00.500000000Z"
        );
        // 内存判定保持 ns 精确闭区间：µs 对齐行被 since=row+789ns 排除
        //（sqlite 字典序同判——双后端在该边缘一致的根基），row+1µs 含入
        let r = TimeRange::parse_opt(Some("2026-11-18T00:00:00.000000789Z"), None)
            .unwrap()
            .unwrap();
        assert!(!r.contains_created("2026-11-18T00:00:00.000000000Z"));
        assert!(r.contains_created("2026-11-18T00:00:00.000001000Z"));
        // 亚 µs 行本体仍被 since=自身原串含入（闭区间惯例保留——sqlite 专属
        // 精度面；PG 侧此类行不存在〔TIMESTAMPTZ 恒 µs 对齐〕）
        assert!(r.contains_created("2026-11-18T00:00:00.000000789Z"));
    }
}
