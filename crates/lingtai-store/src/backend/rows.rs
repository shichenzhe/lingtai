//! backend 契约行形态（行类型与固有方法）。

use super::*;

/// scope ACL 角色：`None < Reader < Writer < Admin`
/// （派生序即权限序——执行面以 `role >= 所需` 判定）。`None` 仅作为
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

/// scope_acl 行：`(scope, user)` 主键 + 角色。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AclRow {
    pub scope: String,
    pub user: String,
    pub role: Role,
}

/// project_team 行：项目 slug → 团队 scope 的归属映射，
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

/// team_members 行:成员实体——`(team, user)` 主键 + 角色。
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

/// scope_meta 行:共享 scope 根档位——库开放度。
/// `scope` 为两段根 `team:<name>` / `project:<slug>`(personal:* 拒绝)。
/// `note`(v23):备注——项目/团队 scope 的人读说明(管理面维护,治理
/// 语义不参与;NULL = 无备注)。
/// `name`:显示名(管理面维护,scope 人读标签的单源;治理语义不参与;
/// NULL = 未设,界面回落代码段)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeMetaRow {
    pub scope: String,
    pub visibility: Visibility,
    pub name: Option<String>,
    pub note: Option<String>,
    pub created_at: String,
    pub modified_at: String,
}

/// 可见性档位:internal = 已认证可读(现状缺省);private = 仅成员/
/// 显式行/根主。开放度偏序 internal > private(天花板比较)。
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

    /// 开放度比较:self 比 other 更开放(天花板:project 档位
    /// more_open_than 所属 team 档位 → 违例)。
    pub fn more_open_than(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Internal, Self::Private))
    }
}

/// KNN pre-filter：[`crate::index::MemFilter`] 的引擎侧归一形态
/// ——type/scope 原样 + 可见状态集（`MemFilter::knn_filter` 归一：显式
/// active/pending → 单状态；未指定 → {active, pending}；conflict/archived
/// → 空集，KNN 不可见，与检索可见性同口径）。
///
/// 语义契约：`knn` 带 filter 返回的是**过滤后**的 top-k——被过滤项不再
/// 占用 k 个槽位（修的就是"过滤项占满 top-k 窗口时窗口外合格项
/// 丢失"）。两后端各自取最优解：PG 把过滤下推进 KNN SQL（JOIN memories，
/// pgvector 0.8 迭代扫描语义）；SQLite 侧 sqlite-vec over-fetch 迭代扩窗
/// （k→3k→9k 上限，窗内过滤后仍不足即真不足）。
///
/// [`ScopeSel`] 语义：`scope` 字段可携带尾星前缀语法（`team:eng*`），
/// 由各后端 knn 下推同语义。`type_`/`scope` 列表化（诚实 IN 语义）：
/// 字段内列表 = OR（任一命中），跨字段 = AND，`None` = 不过滤；scope
/// 每段独立星语法（段级 [`ScopeSel::parse`]），单值 `vec![x]` 与旧
/// 单值同语义（零漂移）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnnFilter {
    pub type_: Option<Vec<MemoryType>>,
    /// 原样透传的 scope 段列表——每段可携带尾星（`team:eng*` = 前缀
    /// 匹配），语义由 [`ScopeSel::parse`] 逐段归一。
    pub scope: Option<Vec<String>>,
    /// 可见状态集；空集 = 无可见行（conflict/archived 归一结果）。
    pub statuses: Vec<MemoryStatus>,
}

impl KnnFilter {
    /// 检索缺省可见性（仅 active，type/scope 不过滤）——与
    /// `MemFilter::default()` 的可见语义一致（pending 默认不可见）；直调
    /// knn 的测试/工具路径用。
    pub fn visible() -> Self {
        Self {
            type_: None,
            scope: None,
            // 默认可见集与 MemFilter::knn_filter 的 None 分支同义
            // （R-B15-1：pending 默认不可见，管理面走显式 statuses）
            statuses: vec![MemoryStatus::Active],
        }
    }
}

/// 列表排序键（M113/R7-I③ REST `?order=` 面）：变体 = 列 + 方向的
/// 白名单闭集——store 层映射硬编码 ORDER BY 片段（零字符串拼接注入面），
/// 恒附 `, id ASC` tie-break（分页确定性）。缺省语义 = `ModifiedAtDesc`
/// （既有固定序零漂移）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryOrder {
    /// 修改时间降序（既有缺省序）。
    ModifiedAtDesc,
    /// 创建时间降序。
    CreatedAtDesc,
    /// 创建时间升序。
    CreatedAtAsc,
    /// 置信度降序。
    ConfidenceDesc,
    /// 置信度升序。
    ConfidenceAsc,
}

impl MemoryOrder {
    /// ORDER BY 片段（硬编码白名单——调用方不可注入任意列名）；
    /// 恒附 id 升序 tie-break。
    pub fn sql_fragment(self) -> &'static str {
        match self {
            Self::ModifiedAtDesc => "modified_at DESC, id ASC",
            Self::CreatedAtDesc => "created_at DESC, id ASC",
            Self::CreatedAtAsc => "created_at ASC, id ASC",
            Self::ConfidenceDesc => "confidence DESC, id ASC",
            Self::ConfidenceAsc => "confidence ASC, id ASC",
        }
    }
}

/// `/api/stats` 的计数聚合：单条聚合查询（GROUP BY/COUNT 下推，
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

/// `gen_cache` 行（v7 表）：服务端生成物缓存（当前唯一消费方是
/// L0 会话摘要 `/api/l0`）。`payload` 为调用方自定义的 JSON 载荷字符串，
/// `fingerprint` 为输入指纹（缓存命中判据），`updated_at` 为 RFC3339 写入
/// 时间（审计参考，不参与命中判定）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenCacheRow {
    pub payload: String,
    pub fingerprint: String,
    pub updated_at: String,
}

/// events 行（观测面）：完整事件行的读取形态——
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

/// `users` 行（v8 表）——**不含 `token_hash`**：管理面
/// （列表/详情）与认证查询的返回都只消费身份与状态字段；hash 是凭证等价物
/// （高熵 token 的 sha256），除认证等值匹配外不向任何调用方外泄（明文
/// token 永不落库，hash 也不出门）。hash 在 `user_tokens` 多 token 表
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

/// `user_tokens` 行（v16 表；v17 增到期列）——**不含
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
    /// RFC3339 UTC 到期时间（v17 列；None = 永久）。与
    /// `created_at` 同格式同精度（固定 9 位纳秒定长）——同格式 RFC3339
    /// UTC 串的差异只落在数字位，**字典序即时间序**，过滤比较按字符串序
    /// 进行（now 由 Rust 侧现算绑定，不落 DB 时钟——双后端无时区漂移面）。
    pub expires_at: Option<String>,
}

/// `webhooks` 行（v19 表）——事件外发订阅。与
/// [`UserRecord`] 的「hash 不出门」不同口径：`secret` 是**须送达接收方**
/// 的 HMAC 共享密钥（哈希即无法投递），故明文随行——脱敏边界在 serve
/// 管理面（列表只回尾 4 位）；`kinds` 为订阅过滤（空 = 全部；条目支持
/// `prefix.*` 通配，匹配在 serve 投递面）。`last_delivered_id` 是投递
/// 游标（拉取游标调度器：create 时 = 当时最大 event id，新订阅
/// 从创建时刻起不回放历史）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebhookRecord {
    /// 行 id（ULID）。
    pub id: String,
    /// 接收端点（http/https；校验在 serve 写入面收口）。
    pub url: String,
    /// HMAC-SHA256 签名密钥（明文行存）。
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

/// 替换三态：同 (machine, session_id)
/// 重捕获时新旧行内容的纯字节判定，无启发式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceKind {
    /// 内容逐字节相同（同内容重报）。
    Unchanged,
    /// 新内容以旧内容为前缀（会话续写）。
    Growth,
    /// 其余一切（回退/收缩/分叉/改写）——唯一触发软失效联动的态
    /// （Unchanged/Growth 不失效不重编码联动）。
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

/// [`StoreBackend::upsert_transcript_tristate_timed`] 的返回：新落库记录 + 被替换旧记录与三态判定——同 (owner, machine, session_id)
/// 无旧行（首次上传）时 `replaced = None`。捕获路径持 `Rewrite` 判定
/// 调 [`crate::Lingtai::invalidate_transcript_memories`] 执行软失效联动。
#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptUpsert {
    pub record: TranscriptRecord,
    pub replaced: Option<(TranscriptRecord, ReplaceKind)>,
}

/// transcripts 列表过滤栈：等值×4（owner/machine/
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
    /// tombstone 行默认缺席；`true` 显式可见（治理巡检面）。
    pub include_purged: bool,
}

/// transcripts 摘要投影行——content 不出库：`excerpt`
/// = 前 200 字符、`content_len` = 字符数（两后端 substr/length 均按
/// 字符非字节，中文同口径）；`at` 为库内归一 RFC3339 UTC 串（与
/// [`TranscriptRecord::at`] 同形）。全文经
/// [`StoreBackend::get_transcript`] 下钻。
///
/// `Serialize`：serve `GET /api/transcripts` 的裸数组响应
/// 直投本投影（字段名原样——id/owner/machine/project/session_id/agent/
/// at/excerpt/content_len；purged 行附 purged_at；恒附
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
    /// tombstone 时刻——**仅 purged 行序列化该键**（skip
    /// None：活行不带 `purged_at: null`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub purged_at: Option<String>,
    /// 外部上下文标记位（additive 键；true = 不可信会话，encode 门排除但读面照常）。
    pub untrusted: bool,
}

/// `memory_edges` 行：memory↔memory 的
/// **无类型加权无向边**——`(src_id, dst_id)` 主键按 canonical 存储序
/// （字典序小者为 src，[`canonical_edge`]——防 A→B/B→A 双向重复，任意
/// 查询面对称）；`weight ∈ (0,1]` 关联强度（产边方给定：LLM 确认值或
/// 规则降级恒 0.5）；`reason` 记产边依据（规则候选来源/LLM 判定摘录，
/// 审计可解释）。类型化边（SIMILAR/EVOLVES/RELATES）递延——加 `kind`
/// 列 additive 远期可补。
#[derive(Debug, Clone, PartialEq)]
pub struct Edge {
    pub src_id: String,
    pub dst_id: String,
    pub weight: f64,
    pub reason: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// [`StoreBackend::replace_edges`] 的写入入参：dst 侧端点 + 权重
/// 与依据（src 由方法签名携带；实际落库前经 [`canonical_edge`] 归一到
/// canonical 存储序）。
#[derive(Debug, Clone, PartialEq)]
pub struct NewEdge {
    pub dst_id: String,
    pub weight: f64,
    pub reason: String,
}

// ---- 实体图谱：实体-关系图行形态与校验 ----

/// `entities` 行：实体-关系图的**节点**——人/项目/
/// 技术/模块/决策主题等抽取面名词。`name` 为**规范化形态**（大小写
/// 折叠，[`normalize_entity_name`]）——存储即归一、查询同归一（写入与
/// 匹配两侧共用同一判定源，[`canonical_edge`] 同式）；`type` 可空
/// （抽取 prompt 不保证分类，None = 未分类）；`(scope, name)` 唯一
/// ——同 scope 同规范化名至多一行（幂等合并的库级不变量，scope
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

/// `entity_aliases` 全列行（M100 管理面 provenance 读）——
/// [`StoreBackend::list_entity_aliases`] 两元组形态的解析/判同消费面
/// 零触碰，管理面清单/详情走本形态区分 `dream.entity` 自动链与
/// `human:*` 人工链。
#[derive(Debug, Clone, PartialEq)]
pub struct AliasRow {
    pub alias: String,
    pub canonical_id: String,
    /// 写者标记（provenance）。
    pub source: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// `entity_relations` 行：**有向**类型化三元组
/// `subject → predicate → object`。**不做 canonical 方向折叠**（与
/// [`Edge`] 的无向 canonical 存储序有意相左——关系语义携带方向载荷，
/// 「A 迁移到 B」与「B 迁移到 A」是两条不同事实）；
/// `(src_id, dst_id, predicate, source_memory_id)` 主键——同源同谓同对
/// 幂等（重复抽取不重复建边）；`source_memory_id` **溯源**（lingtai
/// 特色：审计/消歧翻案依赖，Mem0 无此）；`scope` 冗余列供邻接遍历
/// 逐步过滤（跨 scope 实体不可作中介）。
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

/// per-user 导出投影的结果束：`personal:<username>`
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

/// 抹除档位：`Memories` = 记忆 + 版本链 +
/// 向量 + 边 + personal 图谱；`Full` = 前者 + transcripts + handoffs。
/// events 审计流两档**恒匿名化**（append-only 契约不破——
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

/// 抹除计数：各 DELETE/UPDATE 的**实际受影响行数**（幂等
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
    /// 删的 entity_aliases 行数（personal 子树——不清会
    /// 被 entities 的 FK 卡死整个抹除事务）。
    pub entity_aliases: u64,
    /// 删的 transcripts 行数（Full 档；Memories 档恒 0）。
    pub transcripts: u64,
    /// 删的 handoffs 行数（from/to 任一为本用户；Full 档）。
    pub handoffs: u64,
    /// events **实际改写**行数（actor 改写 ∪ 白名单 payload.username 改写
    /// ；幂等计数语义：已是 purged 形态的行不重算、不计数——重跑为 0）。
    pub events_anonymized: u64,
    /// 幸存记忆（共享 scope）版本链 actor 匿名化行数（档内已删
    /// versions 不重复计）。
    pub surviving_versions_anonymized: u64,
}
