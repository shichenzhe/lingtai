//! lingtai-serve：axum REST（`/api`）+ 只读 UI（`/`、`/memories/{id}`）
//! + MCP streamable-http 挂载（`/mcp`，rmcp `StreamableHttpService`）
//! + 快照备份循环
//! + Token 鉴权中间件（M8：`[server] auth_token` 配置时全端点鉴权，
//!   缺省关闭零旁路，见 [`auth`]；M15 起身份源迁库——bootstrap 超管 +
//!   users 表（sha256 等值查）双源，`[auth]` 配置段曾整体移除（出现即启动
//!   报错，R-M15-3），M50 起由 `[auth.ldap]` 复活为窄结构（R-M50-I1：
//!   仅允许 ldap 子键——空段仍走 M15 报错，未知键解析层即拒；配置面见
//!   [`AuthSection`]/[`LdapCfg`]，认证逻辑后续 task 接线），通过即注入
//!   [`auth::AuthContext`], 403 语义见 [`auth::forbidden`]）。
//!
//! 日志初始化（tracing_subscriber）在 CLI 侧完成，本 crate 只发事件不 init。

pub mod api;
pub mod auth;
pub mod backup;
pub mod dream_sched;
pub mod due_sched;
pub mod feedback;
pub mod governance;
pub mod ingest_sched;
pub mod l0;
pub mod ldap;
pub mod login;
pub mod oauth;
pub mod purge;
pub mod rate_limit;
pub mod retention_sched;
pub mod ui;
pub mod webhook_sched;
pub mod webhooks;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use lingtai_core::Lingtai;
use lingtai_core::graph::GraphBackend;
use lingtai_core::llm::{ChatCfg, ChatClient, EmbedCfg, RerankerCfg};
use lingtai_core::pg::PgStore;
use lingtai_core::sqlite::DEFAULT_DIMS;
use lingtai_core::timeannot::TranscriptRender;
use lingtai_core::vector::{Embedder, Reranker};
use lingtai_mcp::{DirectBackend, MemServer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

/// 服务配置（TOML 反序列化；全部字段可缺省，见 [`ServeConfig::default`]）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct ServeConfig {
    pub server: ServerCfg,
    /// `[auth]` 段（M50 起由 `[auth.ldap]` 复活，R-M50-I1 窄结构）：
    /// `None` = 段缺失（现状兼容）；`Some` 且 ldap 子段缺失（空段）→
    /// M15 启动报错路径；`Some(ldap)` → [`validate_ldap`] 六条校验。
    pub auth: Option<AuthSection>,
    pub storage: StorageCfg,
    pub backup: BackupCfg,
    pub llm: LlmCfg,
    pub dream: DreamCfg,
    pub search: SearchCfg,
    /// 写入门禁（M12，spec §12.8-3；整段可缺省 = 空列表 = 现状直通）。
    pub governance: governance::GovernanceCfg,
    /// 生成物配置（M13-TB，spec §12.9-2；整段可缺省 = 缺省值）。
    /// 字段名 `r#gen`（`gen` 是 Rust 2024 保留字）；TOML 节名 `gen`。
    pub r#gen: GenCfg,
    /// 增量采集配置（`[ingest]`，spec 2026-11-23 §7；整段可缺省 = 缺省值）。
    pub ingest: IngestCfg,
    /// webhook 投递调度参数（`[webhook]`，M64 spec 2026-11-27；整段可
    /// 缺省 = 缺省值——订阅本身在 webhooks 表动态管理，此处只承载调度
    /// 参数，R-M64-2）。
    pub webhook: WebhookCfg,
    /// transcripts 保留策略（`[transcripts]`，M83 spec 2026-11-28；整段
    /// 可缺省 = 缺省值——**硬默认启用**，R-M83-1 用户裁定）。
    pub transcripts: TranscriptsCfg,
    /// MCP 面配置（`[mcp]`，M95 spec §3.3；整段可缺省 = 缺省值）。
    pub mcp: McpCfg,
    /// prospective memory 到期触发扫描（`[prospective]`，M96 spec
    /// 2026-12-01；整段可缺省 = 缺省 60 开——无到期行零事件零日志，
    /// 事实零漂移）。
    pub prospective: ProspectiveCfg,
}

/// transcripts 保留策略配置（`[transcripts]`，M83，spec 2026-11-28）：
/// 原始会话层自动过期（tombstone 化——内容清、行留驻保 `lt:t:` 指针
/// 链；两档豁免见 [`crate::retention_sched`]）。
///
/// **R-M83-1（硬默认）**：`retention_days` 缺省 30（业界锚点：Claude
/// Code 本地转录 `cleanupPeriodDays` 30 天默认/云端 30 天；Codex
/// Chronicle 帧 >6h；Copilot 记忆 90 天分层）——段缺失即生效，旧库升级
/// 后首轮清理即清 30 天前存量（首轮前启动日志打存量预警；M56 export
/// 是逃生舱）。`retention_days = 0` = 显式关闭（不 spawn 清理循环）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct TranscriptsCfg {
    /// 保留天数（at 距今超此值且过两档豁免 → 清理）；0 = 关闭。
    pub retention_days: u32,
    /// 清理循环间隔（秒）；钳 ≥60（清理非紧急面，频次过高无收益）。
    pub interval_secs: u64,
}

impl Default for TranscriptsCfg {
    fn default() -> Self {
        Self {
            retention_days: 30,
            interval_secs: 3600,
        }
    }
}

/// prospective memory 到期触发扫描配置（`[prospective]`，M96，spec
/// 2026-12-01）：周期扫描 `trigger_at` 到期的 active 记忆行并 fire
/// `memory.due` 事件（core [`StoreBackend::fire_due_triggers`] 单事务
/// 落事件——webhook/listen/REST events 消费面，spec §五）。
///
/// **缺省 60 开**（「写入即生效」产品直觉——dream 调度器缺省开先例）：
/// 无到期行零查询零事件零日志 = 事实零漂移；`scan_secs = 0` = 显式
/// 关闭（不进循环，同 dream `schedule_secs=0` 语义）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct ProspectiveCfg {
    /// 扫描间隔（秒）；钳 ≥30（due 是分钟级提醒需求，比 retention
    /// 清理面的 ≥60 更细一档）。
    pub scan_secs: u64,
}

impl Default for ProspectiveCfg {
    fn default() -> Self {
        Self { scan_secs: 60 }
    }
}

/// 增量采集配置（`[ingest]`，spec 2026-11-23 §7）：定时扫描各 Agent 的
/// session 存储，静默后捕获新会话（ingest_sched 消费）。`agents` 空 =
/// 不 spawn 调度（控制意图明确——与 dream `schedule_secs=0` 同语义）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct IngestCfg {
    /// 启用的 adapter 名（agent wire 值；registry 按名解析，未知名 warn 跳过）。
    pub agents: Vec<String>,
    /// 扫描间隔（秒）；钳 ≥1。
    pub interval_secs: u64,
    /// 会话静默判定（秒）：文件 mtime 距今超过该值才算写完（进行中不采）。
    pub quiet_secs: u64,
    /// per-agent 扫描根覆盖（M75 R-M75-1：`[ingest.roots]` 段，键 =
    /// agent 名，值 = 路径数组）。键存在即**完全取代**该 agent 的
    /// `default_roots()`（空数组 = 显式不扫）；缺键 = 默认根原行为。
    pub roots: std::collections::BTreeMap<String, Vec<std::path::PathBuf>>,
}

impl Default for IngestCfg {
    fn default() -> Self {
        Self {
            agents: vec![],
            interval_secs: 300,
            quiet_secs: 120,
            roots: std::collections::BTreeMap::new(),
        }
    }
}

/// `[ingest.roots]` → 调度器注入 map（M75 R-M75-3）：启动面对配置中
/// 不存在的路径打一次 warn（serve 不因目录缺拒启——tick 面天然宽容，
/// list_sessions 缺目录 = 空扫描）。
pub fn ingest_cfg_roots(
    cfg: &IngestCfg,
) -> std::collections::HashMap<String, Vec<std::path::PathBuf>> {
    cfg.roots
        .iter()
        .map(|(agent, paths)| {
            for p in paths {
                if !p.is_dir() {
                    tracing::warn!(
                        agent = %agent,
                        path = %p.display(),
                        "[ingest.roots] 配置目录不存在（跳过扫描；目录出现后下轮自动生效）"
                    );
                }
            }
            (agent.clone(), paths.clone())
        })
        .collect()
}

/// `[webhook]` 段（M64 spec 2026-11-27 §5 + M69 退避/死信）：投递调度
/// 参数——订阅清单在 webhooks 表（REST 动态管理），本段只承载节奏与
/// 护栏；`interval_secs` 钳 ≥1、`batch`/`max_attempts` 钳 ≥1、
/// `backoff_base_secs` 钳 ≥1（M69）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct WebhookCfg {
    /// 投递轮询间隔（秒）；缺省 10。
    pub interval_secs: u64,
    /// 单订阅单轮最大拉取事件数；缺省 100。
    pub batch: u32,
    /// 单事件重投轮数上限（at-least-once；耗尽跳过 + `webhook.skipped`
    /// 事件可观测，R-M64-3）；缺省 5。
    pub max_attempts: u64,
    /// 指数退避基间隔（秒，M69 R-M69-1）：失败后下次可试时刻 =
    /// now + min(base × 2^(attempts-1), cap)——等距重投改指数，接收方
    /// 喘息；钳 ≥1；缺省 10。
    pub backoff_base_secs: u64,
    /// 指数退避封顶（秒，M69）；缺省 3600。
    pub backoff_cap_secs: u64,
    /// 连续 skip 死信阈值（M69 R-M69-2）：达此值自动禁用订阅
    /// （enabled=false + `webhook.disabled` 审计事件 + dead 键清理，
    /// PATCH enabled=true 重启用即重新计数）；**0 = 关自动禁用**；
    /// 缺省 3。
    pub disable_after_skips: u64,
}

impl Default for WebhookCfg {
    fn default() -> Self {
        Self {
            interval_secs: 10,
            batch: 100,
            max_attempts: 5,
            backoff_base_secs: 10,
            backoff_cap_secs: 3600,
            disable_after_skips: 3,
        }
    }
}

/// MCP 面配置（`[mcp]`，M95 spec §3.3；整段可缺省 = 缺省值）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct McpCfg {
    /// skills 供给开关：false 关闭 capabilities 广告（企业自审场景）。
    pub skills_supply: bool,
}

impl Default for McpCfg {
    fn default() -> Self {
        Self {
            skills_supply: true,
        }
    }
}

/// `[auth]` 段（M50，R-M50-I1 裁定：窄结构）：仅允许 `ldap`（M73 起增
/// `oauth`）子键——
/// `deny_unknown_fields` 使旧键（tokens/admins 等）与任何未知键在 TOML
/// 解析层即报错（M15 前为解析吞下 + 启动报错，报错时机前移且指名键）；
/// 段出现而无 ldap 子键（唯一到达形态 = 空段）仍走 M15 启动报错路径
/// （[`reject_removed_auth_section`]，文案与迁移指引不弱化）。旧 `[auth]
/// tokens`/`admins` 的语义由 users 表 + `POST /api/users` 承接（不做自动
/// 导入——账号由管理员显式重建，README 迁移 runbook）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthSection {
    /// LDAP 身份源（M50 Task 2 配置面；认证逻辑后续 task 接线）。
    pub ldap: Option<LdapCfg>,
    /// 内置 OAuth AS 配置（M73 Task 1 配置面——JWT HS256 签发密钥与
    /// TTL；端点组/通道接线归后续 task，缺段 = 能力关闭零漂移）。
    pub oauth: Option<oauth::OAuthCfg>,
}

/// LDAP 认证配置（`[auth.ldap]`，M50 Task 2）：两种绑定形态二选一——
/// 直绑（`dn_template` 带 `{login}` 占位，匿名免服务账号）或搜索
/// （`user_base` + `user_filter`（`{login}` 占位）定位用户 DN；
/// `service_dn`/`service_password` 为可选服务账号——双键配则同配，
/// 单缺 `service_dn` 属孤儿键（校验⑥拒）；匿名 bind/search 形态有意
/// 允许（校验③注记），由 [`validate_ldap`] 启动校验守）。全部键可缺省
/// （`url` 缺省空串，由校验①拦——配了段却没给服务器地址属配置错误，
/// 不得静默）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LdapCfg {
    /// LDAP 服务器地址（`ldap://host:389` 或 `ldaps://host:636`）。
    pub url: String,
    /// 明文端口上协商 STARTTLS（缺省 false；`ldaps://` 下配 true 属
    /// 双重封装，校验④拒）。
    pub starttls: bool,
    /// 连接/搜索超时秒（缺省 5）。
    pub timeout_secs: u64,
    /// 直绑形态：用户 DN 模板，`{login}` 占位（如
    /// `uid={login},ou=people,dc=example,dc=com`）。
    pub dn_template: Option<String>,
    /// 服务账号搜索形态：绑定用服务账号 DN（与 `service_password`
    /// 成对——无 password 为匿名服务 bind，合法；有 password 无本键
    /// 为孤儿键，校验⑥拒）。
    pub service_dn: Option<String>,
    /// 服务账号密码。
    pub service_password: Option<String>,
    /// 用户搜索基 DN（如 `ou=people,dc=example,dc=com`）。
    pub user_base: Option<String>,
    /// 用户搜索过滤器，`{login}` 占位（如 `(uid={login})`）。
    pub user_filter: Option<String>,
}

impl Default for LdapCfg {
    fn default() -> Self {
        Self {
            url: String::new(),
            starttls: false,
            timeout_secs: 5,
            dn_template: None,
            service_dn: None,
            service_password: None,
            user_base: None,
            user_filter: None,
        }
    }
}

/// LLM 能力配置（M2 起可选；降级铁则：段缺失=能力关闭，不报错）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct LlmCfg {
    pub chat: Option<ChatCfg>,
    /// 判别/抽取小模型（M82，R-M82-1/2）：缺省 None → 判别 pass 走主
    /// chat（零漂移）；dream_sched 建 fallback。
    #[serde(default)]
    pub chat_small: Option<ChatCfg>,
    pub embedding: Option<EmbedCfg>,
    /// 精排（M2-9，TEI `/rerank` 形状）；仅配置该段时启用。
    pub reranker: Option<RerankerCfg>,
    /// VLM 图片描述（M82，R-M82-8）：docs 摄取内嵌图片引用识别；
    /// 缺省 None → 图片行原样保留（零漂移）。
    #[serde(default)]
    pub vision: Option<ChatCfg>,
}

/// 生成物配置（`[gen]`，M13-TB，spec §12.9-2；整段可缺省 = 缺省值，
/// 见 [`GenCfg::default`]）。当前消费方是 L0 会话摘要端点
/// `GET /api/l0`（运行态装配见 [`l0::GenState`]）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct GenCfg {
    /// L0 会话摘要端点开关：false = `GET /api/l0` 404（R-M13-6：配置性
    /// 关停 = 能力不存在——端点不撒谎，`lingtai gen` 侧降级省段）。
    /// **缺省 true**。
    pub l0: bool,
    /// L0 输入窗口：最近会话数 N（钳 ≥1；不足 N 返回现有全部）。
    /// **缺省 8**。
    pub l0_sessions: usize,
    /// L0 产出行数上限（system prompt 注入 + 服务端行数钳制）。
    /// **缺省 15**。
    pub l0_lines: usize,
}

impl Default for GenCfg {
    fn default() -> Self {
        Self {
            l0: true,
            l0_sessions: 8,
            l0_lines: 15,
        }
    }
}

/// dream 离线固化配置（`[dream]`，M2-4 起可选）。编码级接
/// `schedule_secs`（M18 起逐 owner：owners = transcripts DISTINCT owner，
/// 各自 `enc:o:<owner>` 水位，落库 scope 经 `scope_of_owner(owner,
/// default_user)` 映射）；
/// 纠错级（M2-5）接 `audit_sample`
/// （每轮 encode 后同轮随机抽查的 active episodic 条数，0 = 关闭）；
/// 升级级（M5-T2）接 `upgrade_scan`（每轮同轮扫描的最近 active
/// episodic 窗口条数，0 = 关闭升级级含批准对账）；归并级（M5-T3）接
/// `merge_scan`（每轮同轮扫描的最近 active 记忆窗口条数，0 = 关闭
/// 归并级）；衰减级（M7）接 `decay_soft_days`/`decay_hard_days`（软降/
/// 硬提议的未访问天数阈值，单键 0 = 关该级，两参全 0 = 整级关闭——
/// 衰减级纯规则无 LLM，未配置 `llm.chat` 时也照常运行）。
/// M11 起接 `redact`（五级 LLM 管道敏感信息双重过滤，R-M11-1：输入侧
/// +产出 body；decay 无 LLM 不接；false = 直通）。M12-TB 起接 `profile`
/// （画像级开关，缺省开——M18 Task 4 起逐 owner：各 owner 聚合
/// `scope_of_owner(owner)` 库的 user/feedback 型 active 记忆归纳画像，
/// 见 lingtai-dream profile 模块）。M14 起接
/// `invalidate_on_rewrite`（会话回退软失效联动开关，缺省开——false =
/// Rewrite 三态判定仍返回但不联动，见 spec §12.10-4）。M21 起接 `link`
///（链接级第七位参数，见 [`LinkCfg`]——整段缺省时链接级照跑缺省参数）。
/// M43 起接 `audit_on_write`（on-write 横向对账开关，缺省开——encode
/// 每条新记忆入库后的同 scope 矛盾裁决，见 lingtai-dream audit_write）。
/// M44 起接晋升级五键（spec §2.2：`promote`/`promote_scan`/
/// `promote_confidence_floor`/`generalize_confidence_floor`/
/// `promote_dedup_sim`——第八位 pass 的总开关/扫描窗/L1、L2 人审阈与
/// 前置查重下限，见字段注；缺省开的零漂移由 ACL 资格门保证——无
/// project ACL 行的部署晋升级全程零动作，spec §2.1）。M46 起接
/// `entity_graph`（实体图谱段 [`EntityGraphCfg`]——link 之后同轮的
/// 三元组抽取 pass；**缺省关**：逐记忆 LLM 调用的成本闸门须显式开启）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct DreamCfg {
    /// 调度间隔（秒）；钳 ≥1。
    pub schedule_secs: u64,
    /// owner=="default" 的 dream 落库映射用户（M18，`scope_of_owner`）：
    /// 未鉴权/单 token 部署的 transcripts 恒落 owner "default"，其编码落点、
    /// audit 指针反解（`owner_of_scope` 为本映射之逆）、画像级聚合库三处
    /// 同源消费本键——映射为 `personal:<default_user>`（**改前行为保持**，
    /// R-M18-2：配置过非 "default" 值的存量部署落点零漂移）；具名 owner
    /// 恒落 `personal:<owner>` 不受此键影响。水位键恒按原始 owner 命名
    /// 空间（`enc:o:<owner>` / `pf:o:<owner>`），映射只作用于落库 scope
    /// 与反解。缺省 "default"。
    pub default_user: String,
    /// 纠错级每轮随机抽查条数（无水位，每轮独立抽样；0 = 关闭纠错级）。
    pub audit_sample: usize,
    /// 升级级每轮扫描的最近 active episodic 窗口条数（无水位；0 = 关闭
    /// 升级级，含批准对账）。
    pub upgrade_scan: usize,
    /// 归并级每轮扫描的最近 active 记忆窗口条数（无水位；0 = 关闭归并级）。
    pub merge_scan: usize,
    /// 衰减级软降阈值（天）：unaccessed 超此天数 → confidence ×0.9
    /// （地板 0.1；user/feedback 永不衰减）。0 = 关闭软级。
    pub decay_soft_days: u64,
    /// 衰减级硬提议阈值（天）：unaccessed 超此天数且 confidence <0.2 →
    /// 置 conflict 提议人工裁决（永不自动归档）。0 = 关闭硬级。
    pub decay_hard_days: u64,
    /// LLM 五级管道敏感信息脱敏（M11，R-M11-1）：true = 送 LLM 的
    /// transcript/记忆文本与产出的 memory body 双重过滤（命中计报告
    /// `redacted`）；false = 直通。**缺省 true**（安全默认）。
    pub redact: bool,
    /// 画像级开关（M12-TB，spec §12.8-4；M18 Task 4 起逐 owner）：true =
    /// merge 后同轮跑画像归纳（owners 集各自聚合 `scope_of_owner(owner)`
    /// 库的 user/feedback 型 active 记忆 → LLM 归纳 → 该库
    /// `lt:profile:<库用户段>` 单键 upsert 的 active user 型画像——M30
    /// spec §B1 自动批准）；false = 跳过。**缺省 true**。
    pub profile: bool,
    /// 会话回退软失效联动开关（M14，spec §12.10-4）：true = capture 侧
    /// Rewrite 重捕获（回退/分叉/改写）后把旧 source 记忆批量置 conflict
    /// （软失效，版本链留快照可人工回滚）；false = 三态判定仍返回但
    /// **不执行联动**。**缺省 true**（缺省行为变化经用户显式批准记录
    /// 在案——spec §12.10-4 铁则例外裁定；既有测试与七脚本不覆盖
    /// Rewrite 重报场景，零漂移照绿为证）。
    pub invalidate_on_rewrite: bool,
    /// on-write 横向对账开关（M43，spec 薄弱点②）：true = encode 每条
    /// 新记忆入库后同轮横向对账（同 scope 近邻检索 → 智能门 → LLM 矛盾
    /// 裁决——supersede 旧条归档 + `memories.approved`
    /// pipeline=audit_on_write 事件 / new_suspect 新条 conflict 进
    /// /review 安全阀，见 lingtai-dream audit_write 模块）；false = 钩子
    /// 整体短路（encode 路径逐字节零漂移）。**缺省 true**（R-M43-3 有意
    /// 行为变更，用户授权链：薄弱点②推进——台账记翻案锚与成本 caveat）。
    pub audit_on_write: bool,
    /// 晋升级总开关（M44，spec §2.2）：true = link 之后同轮跑
    /// [`lingtai_dream::promote_pass`]（L1 personal→project 晋升 + L2
    /// project→team 泛化，dream 第八位 pass）；false = 整体短路零漂移。
    /// **缺省 true**——缺省零漂移由 ACL 资格门保证：无 project ACL 行的
    /// 单用户/无鉴权部署 promote 全程零动作（spec §2.1 论证）。
    pub promote: bool,
    /// 晋升级每轮候选上限（M44，spec §2.2；沿 `upgrade_scan` 先例——
    /// 无水位、每轮取最近 active 记忆窗口）。**缺省 500**；0 = 关闭
    /// 晋升级（pass 内部全零返回，稳态安静）。
    pub promote_scan: usize,
    /// L1 晋升低置信人审阈值（M44，spec §2.2）：LLM 判 worth 而
    /// confidence < 此值 → 落 project 库 pending 人审（≥ 此值直接
    /// active）。**缺省 0.7**；消费时钳 [0,1]
    /// （[`DreamCfg::promote_floors`]），NaN 启动校验报错
    /// （[`validate_dream_promote_floats`]）。
    pub promote_confidence_floor: f64,
    /// L2 泛化低置信人审阈值（M44，spec §3.2，R-M44-4/6）：LLM 判
    /// org_level 而 confidence < 此值 → 落 team 库 pending 人审。
    /// **缺省 0.8**（比 L1 严——team 广播面更宽，误泛化代价更高）；
    /// 消费时钳 [0,1]，NaN 启动校验报错。
    pub generalize_confidence_floor: f64,
    /// 目标库前置查重相似度下限（M44，spec §2.2；L1/L2 共用——无矩阵
    /// 证据不分裂键，spec §5.1 递延项）：目标库 knn top-1 相似度 ≥ 此值
    /// → deduped 跳过（不重写等价内容）。**缺省 0.6**；消费时钳 [0,1]，
    /// NaN 启动校验报错。
    pub promote_dedup_sim: f64,
    /// 链接级参数（M21，spec §12.17）：`[dream.link]` 两键
    /// （[`LinkCfg`]）——整段缺省时链接级**照跑缺省参数**（行为可关的
    /// 语义在参数自身：top_n=0 关闭；降级铁则见 LinkCfg 字段注）。
    pub link: LinkCfg,
    /// encode 级 system prompt 覆盖（M91，R-M91-13 配套）：**缺省 None =
    /// 现行生产常量逐字零漂移**（缺省铁则）；配置值（空白串按缺省处理）
    /// 经调度器透传 [`lingtai_dream::encode_pass`] 的 prompt 选择点。
    /// 动机是消融跑数 D/H 臂的域适配 prompt（生产 prompt 是编码 Agent
    /// 会话口径，对 LoCoMo 等日常生活语料结构性输出 `[]`——T8 报告
    /// 发现一）：**方法学对照件非生产行为变更**，域适配值只进跑数
    /// EXTRA_TOML 与报告，config.example 仅注释示例（零生效键铁则）。
    pub encode_prompt: Option<String>,
    /// 实体图谱参数（M46，spec 2026-11-24）：`[dream.entity_graph]` 两键
    /// （[`EntityGraphCfg`]）——link 之后同轮的三元组抽取 pass。
    /// **缺省关**（enabled=false）：实体抽取逐记忆一次 LLM 调用，
    /// 成本闸门须显式开启（对照：promote 缺省开靠 ACL 门零漂移——
    /// 本 pass 无等价资格门，缺省开即对全部水位后新 active 记忆收费）。
    pub entity_graph: EntityGraphCfg,
    /// 反馈隔离级（`[dream.feedback]` 子段）：消费端检索负反馈达阈 →
    /// conflict 隔离入 M86 人审队列。缺省 `rejected_floor=0` 整级关
    /// （零漂移——M52 负反馈止于观测的现状即缺省态）。
    pub feedback: DreamFeedbackCfg,
}

/// `[dream.feedback]`（反馈隔离级）：`rejected_floor` 是主开关——
/// 0 = 整级关闭；distinct actors 去重计数防单点围剿；新鲜窗防陈年
/// 信号翻案。语义详见 `lingtai_dream::feedback`。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct DreamFeedbackCfg {
    /// 窗口内 rejected 的 distinct actors 达阈计数（去重后）。
    /// **0 = 整级关闭**（缺省）。
    pub rejected_floor: u32,
    /// distinct actors 下限（防单点围剿）。缺省 2。
    pub actors_floor: u32,
    /// 信号新鲜度窗（天）。缺省 7。
    pub window_days: u64,
}

impl Default for DreamFeedbackCfg {
    fn default() -> Self {
        Self {
            rejected_floor: 0,
            actors_floor: 2,
            window_days: 7,
        }
    }
}

/// `[dream.link]`（M21，spec §12.17，R-M21-2）：dream 第七位链接级的
/// 两阶段产边参数（候选 = 纯规则 knn，确认 = LLM 增强或降级规则边）。
/// 降级铁则：无 `[llm.chat]` → 候选降级规则边（weight 恒 0.5、reason
/// `rule:knn`）；无 `[llm.embedding]` → 链接级整体 skip（单次 warn，
/// 零写入零报错）；`top_n = 0` → 关闭链接级（零漂移面与
/// `audit_sample = 0` 同语义）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct LinkCfg {
    /// 每条水位后新记忆取的 knn 候选邻居数（自身命中占一槽后取前 N）。
    /// **缺省 8**；0 = 关闭链接级。
    pub top_n: usize,
    /// 候选余弦下限：低于此分的近邻不成候选（纯规则分阈，无 LLM 参与
    /// 候选生成——R-M21-2「候选必须便宜且确定」）。**缺省 0.35**。
    pub sim_floor: f64,
}

impl Default for LinkCfg {
    fn default() -> Self {
        Self {
            top_n: 8,
            sim_floor: 0.35,
        }
    }
}

/// `[dream.entity_graph]`（M46，spec 2026-11-24 实体图谱）：link 之后
/// 同轮的三元组抽取 pass 参数。**缺省关**——实体抽取逐记忆一次 LLM
/// 调用，无 promote 式 ACL 等价资格门兜底，缺省开即对全部水位后新
/// active 记忆收费，故成本闸门须显式开启；开启后无 `[llm.chat]` 时
/// pass 内部自 skip（`skipped_reason = "no chat"`，单次 warn 稳态安静）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct EntityGraphCfg {
    /// 实体图谱总开关：true = link 之后同轮跑
    /// [`lingtai_dream::entity_pass`]（水位后新 active 记忆的 LLM 三元组
    /// 抽取 + 规范化合并落 entities/entity_relations 两表）；false = 整体
    /// skip（`skipped_reason = "disabled"`，零写入零 LLM 零报错——安静
    /// 态，不消费水位：重新启用后从上次水位续扫，不丢存量）。
    /// **缺省 false**。
    pub enabled: bool,
    /// 实体邻接遍历跳数上限（消费面参数——T3 查询 API 消费，T2 仅
    /// 接线）：以命中实体为种子取图距离 ≤ hops 的关系子图。**缺省 1**
    ///（直接邻居）；消费时钳 `1..=2`（0 → 1、>2 → 2——2 跳钳制是
    /// 深链爆炸防线，T1 `ensure_edge_hops` 同口径）。
    pub hops: u32,
}

impl Default for EntityGraphCfg {
    fn default() -> Self {
        Self {
            enabled: false,
            hops: 1,
        }
    }
}

/// M49(spec §1)：服务角色。缺省 all = 单机/单实例现状零漂移；
/// api = 无状态读扩容副本（不取守卫、不 spawn 三调度器）；
/// worker = 调度器持有者（当前行为同 all，预留将来分化枚举空间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerRole {
    #[default]
    All,
    Api,
    Worker,
}

impl ServerRole {
    /// 是否持守卫跑后台调度（advisory lock + dream/ingest/backup）。
    pub fn runs_schedulers(self) -> bool {
        !matches!(self, ServerRole::Api)
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct ServerCfg {
    pub bind: String,
    /// Token 鉴权（M8，R-M8-1）：缺省 `None` = 关闭（内网信任期零迁移
    /// 成本，现状兼容）；`Some(非空)` = 全端点鉴权（REST `/api/*`、MCP
    /// `/mcp`、UI——见 [`crate::auth`]）。空串视为配置错误（启动报错）。
    pub auth_token: Option<String>,
    /// 登录 cookie Secure 标记（M54 Task 3，SEC-3）：`true` = 浏览器登录
    /// cookie（`?token=` 换发流与 `/login` 表单流）追加 `; Secure`（仅经
    /// HTTPS 发送）；缺省 `false` = cookie 串逐字节不变（零漂移）。纯
    /// HTTP 部署勿开——浏览器会拒收 Secure cookie 导致登录失效。
    pub cookie_secure: bool,
    /// 服务角色（M49，spec §1）：`"all"`（缺省，零漂移）| `"api"`（读扩
    /// 容副本，不跑后台调度）| `"worker"`；`LINGTAI_ROLE` env 覆盖之
    /// （优先级 env > toml，沿客户端 LINGTAI_URL 同序惯例）。
    pub role: ServerRole,
    /// per-user 固定窗限流配额（M68，T-7，R-M68-3）：60s 窗内每 token
    /// 指纹的最大请求数。缺省 `0` = 关——不挂限流层零头零行为（零漂移
    /// 铁则）；`>0` 启用（超限 429 + Retry-After + X-RateLimit-* 头，
    /// `/api/*` 与 `/mcp` 一层覆盖）。
    pub rate_limit_per_min: u64,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct StorageCfg {
    /// 存储后端（M3-4，R-M3-1）：`"sqlite"`（缺省，单机零配置）|
    /// `"postgres"`（团队部署）。未知取值启动报错，不回退缺省。
    pub backend: String,
    pub data_dir: String,
    /// PG 参数（仅 `backend = "postgres"` 时消费）。
    pub postgres: PostgresCfg,
    /// 图谱面配置（M24，spec §12.20，`[storage.graph]`）：图后端与
    /// **存储后端解耦首例**（sqlite 库 + neo4j 图合法组合）。
    pub graph: GraphCfg,
}

/// 图谱面配置（M24，spec §12.20，`[storage.graph]`）。
///
/// `graph_backend` 键语义：**None = 未配置** → 回落 `[storage.postgres]
/// graph_backend`（M23 键——既有 PG 部署零漂移）；**Some** → 覆盖之
/// （解耦面的权威键，两键同设以本键为准——文档与错误文案同口径）。
/// 取值域同 [`lingtai_core::graph::GraphBackendKind::parse`]：
/// `"relational"` | `"age"`（仅 postgres 存储——同库同事务前提）|
/// `"neo4j"`（任意存储；连接参数见 [`Neo4jCfg`]）。
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(default)]
pub struct GraphCfg {
    pub graph_backend: Option<String>,
    pub neo4j: Neo4jCfg,
}

/// Neo4j 连接参数（`[storage.graph.neo4j]`，M24）：`graph_backend =
/// "neo4j"` 时 uri/user/password **三键必填**——缺任一启动明确报错指名
/// 缺键（配置语义明确铁则，R-M24-2）；连不上启动明确报错不静默回落。
/// uri 形态 `neo4j://host:port`（bolt 端口缺省 7687；userinfo 里的
/// 凭据不被解析——认证走 user/password 两键）。
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(default)]
pub struct Neo4jCfg {
    pub uri: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
}

/// PG 部署参数（`[storage.postgres]`，M3-4；模板见 config.server.example.toml）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct PostgresCfg {
    /// PG 连接 DSN；`backend = "postgres"` 必填——缺失或连不上启动即
    /// 明确报错退出（R-M3-1：不静默回退 sqlite）。
    pub dsn: Option<String>,
    /// 连接池上限（可选，钳 ≥2——M20 起单写者守卫连接恒占池中 1 条，
    /// 业务可用 = max_pool − 1；缺省 8）。
    pub max_pool: u32,
    /// BM25 通道（M16，spec §12.12-5）：`"pg_search"`（缺省——BM25 内置
    /// PG，connect 预建扩展 + v9 索引）| `"tantivy"`（逃生舱：无法安装
    /// pg_search 的环境沿用本地 tantivy，行为 = M16 前现状，不探测扩展
    /// 不建索引）。未知取值启动报错（serve/cli 两入口同源经
    /// [`lingtai_core::pg::Bm25Backend::parse`] 收口，不静默回退）。
    pub bm25_backend: String,
    /// 图谱查询面后端（M23，spec §12.19；M24 起为回落键——权威键是
    /// `[storage.graph] graph_backend`，见 [`GraphCfg`]）：`"relational"`
    /// （缺省——既有递归 CTE，零漂移）| `"age"`（Apache AGE openCypher
    /// 镜像：扩展在场 + 显式开启，缺席启动明确报错不静默回落——
    /// R-M23-5）| `"neo4j"`（跨服务镜像，参数在
    /// `[storage.graph.neo4j]`）。未知取值启动报错（serve/cli 两入口
    /// 同源经 [`lingtai_core::graph::GraphBackendKind::parse`] 收口）。
    /// SQLite 部署经 `[storage.graph]` 键选图后端（本键不消费）。
    pub graph_backend: String,
    /// 守卫连接 split-brain 探活周期秒（M25，spec §12.21）：缺省 30——
    /// serve 启动 spawn 周期任务，经守卫连接自身跑 advisory lock 持有
    /// 自检（[`lingtai_core::pg::PgStore::spawn_guard_probe`]），探针
    /// 失败或锁不在 → `error!` + `exit(1)` fail-closed（宁可停服不可
    /// 双写）；成功静默零日志（可观察面不变——缺省开启为 M25 有意的
    /// 语义修订，README/design 由 Task 2 承接）。0 = 关闭逃生舱（回
    /// M20 行为：split-brain 风险由部署侧自查承担）。M49（spec §2）：
    /// api 角色不持守卫连接，不 spawn 探活——本键对其不生效。
    pub guard_probe_secs: u32,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct BackupCfg {
    /// M1 仅支持 `"snapshot"`。
    pub strategy: String,
    pub interval_secs: u64,
    pub keep: usize,
}

/// 检索加权配置（`[search]`，M5-T1 起可选；**M12 校准落定缺省
/// 0.1/0/τ30**，spec §12.8-1：eval 矩阵（synth-zh-100 混合态，实测表
/// 见 README 调优指南）显示 w_c 是有害因子——任何含非零 w_c 的组合
/// 都压低词法 R@5/MRR；w_r 单开 0.1 近乎无害。eval 全局最优 0/0 与
/// **冻结 accept-m5 §1 冲突**（该段断言「缺省 recency 加权在位」：
/// 启动日志 + 同分平手重排，w_r=0 即 FAIL）——冻结兼容域内取最优，
/// R-M5-3 的 0.2/0.2 温和缺省退役）：hybrid 融合分（及纯 BM25 降级
/// 路径分）乘 `1 + w_r·exp(-days_ago/τ) + w_c·confidence` 后重排
/// ——只改相对序，不改召回集与 wire。任一键 ≤0 = 对应因子关闭
/// （"0=关"；负值钳 0）；recency 信号取 last_accessed_at（命中异步
/// 回写 + get 单条刷新同源）。τ 缺省 30：单独开 recency_weight
/// 即得可用时间常数，无需同时配 τ。
/// rerank 精排文本上下文（M27 W6，`[search] rerank_context`；M35 起日期源
/// = 事件时间）：
/// - [`RerankContext::Plain`]（**缺省** = "plain"）：精排文本 = 嵌入文本
///   （title+\n\n+body），现状逐字节零漂移；
/// - [`RerankContext::Meta`]（"meta"）：精排文本追加 `\n[YYYY-MM-DD]
///   tags: …`——日期 = 记忆 `lt:t:` 指针回溯的 transcript `at`（事件
///   发生时间，非记忆行回写时间；无指针 / 回溯 missing / 非个人 scope →
///   无日期段，不回落行时间；core [`Lingtai::rerank_text`] 消费点分派；
///   嵌入写入格式不动——改它使全库存量向量失效）。LOCOMO 实证 rerank
///   文本无时间元数据即无从判时序新旧。
///
/// 未知值由 serde 在配置解析层直接拒绝（`rename_all = "lowercase"`，沿
/// [`lingtai_core::vector::RerankFormat`] format 键先例——配置语义明确，
/// 不自动探测）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RerankContext {
    /// 嵌入文本形态（缺省，现状零漂移）。
    #[default]
    Plain,
    /// 追加事件日期（transcript `at` 回溯）与 tags 上下文行（M35 事件
    /// 时间口径；无日期 → 无该行）。
    Meta,
}

/// 查询改写喂给哪几路（M27 W3，`[search] query_rewrite_roads`）：
/// - [`RewriteRoads::Bm25`]（**缺省** = "bm25"）：改写只喂 BM25 路，
///   向量路吃原查询（M17 现状逐字节零漂移）；
/// - [`RewriteRoads::Both`]（"both"）：向量路嵌入输入同吃改写产物
///   （A 组实验：改写 +7.6% 全来自单路，改写产物对嵌入也贴近陈述句
///   形态）。
///
/// 未知值由 serde 在配置解析层直接拒绝（同 [`RerankContext`] 先例）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RewriteRoads {
    /// 改写只喂 BM25 路（缺省，M17 现状零漂移）。
    #[default]
    Bm25,
    /// 双路同吃改写产物。
    Both,
}

/// 正浮点权重值（M36，`[search.type_weights]` 值域门）：≤0 / NaN / inf
/// 在 serde 反序列化期即拒——「解析期报错」形态沿 `hybrid_recall` 负值拒
/// 先例（0 = 全灭该 type 属配置错误非合法关闭态；关闭态 = 不给键 = 1；
/// inf 虽为正但属退化配置——inf 分经 serde_json 序列化成 null 的边角，
/// 拒绝优于接受，F-3；serde 面无法用类型表达值域，自定义
/// [`serde::Deserialize`] 补齐）。
#[derive(Debug, Clone, Copy, PartialEq)]
struct PositiveF64(f64);

impl<'de> serde::de::Deserialize<'de> for PositiveF64 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = f64::deserialize(d)?;
        // is_finite 一并拒 NaN 与 ±inf（NaN/inf 的比较语义均不可靠，
        // 显式前置判——NaN <= 0.0 为 false，不能只写 v <= 0.0）；
        // 上界钉 f32::MAX（终审 L-3：打分侧 as f32 转换，(f32::MAX,
        // f64::MAX] 的有限值会饱和成 inf——F-3 防的 JSON-null 退化从
        // 另一带宽进入，解析期一并拒）
        if !v.is_finite() || v <= 0.0 || v > f32::MAX as f64 {
            return Err(serde::de::Error::custom(format!(
                "type_weights values must be positive finite floats (<= f32::MAX), got {v}"
            )));
        }
        Ok(PositiveF64(v))
    }
}

/// `[search.type_weights]` 子表（M36，spec §A3，A3 分层检索路由的配置
/// 面）：键 = `episodic|semantic|procedural|feedback|user` 五 type 显式
///（非法 type 名 `deny_unknown_fields` 拒）；值 = 正浮点（≤0 / NaN /
/// inf 解析即拒，见 [`PositiveF64`]）；未给键槽位 = 1（identity）。缺省无
/// 子表 = None = identity 全 1——检索行为逐字节零漂移（M12 教训：读数
/// 出来前不动生产缺省，评测臂经 `LINGTAI_EVAL_EXTRA_TOML` 显式开）。
/// 核心侧形态与加权语义见 [`lingtai_core::vector::TypeWeights`]。
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeWeightsCfg {
    /// episodic 行权重（缺省 1 = identity）。
    episodic: Option<PositiveF64>,
    /// semantic 行权重（缺省 1 = identity）。
    semantic: Option<PositiveF64>,
    /// procedural 行权重（缺省 1 = identity）。
    procedural: Option<PositiveF64>,
    /// feedback 行权重（缺省 1 = identity）。
    feedback: Option<PositiveF64>,
    /// user 行权重（缺省 1 = identity）。
    user: Option<PositiveF64>,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct SearchCfg {
    /// recency 加权强度 w_r（0 = 关 recency 因子）。
    pub recency_weight: f64,
    /// confidence 加权强度 w_c（0 = 关 confidence 因子）。
    pub confidence_weight: f64,
    /// recency 时间常数 τ，天（0 = 关 recency 因子；w_r>0 且 τ>0 才生效）。
    pub recency_tau_days: f64,
    /// RRF 融合常数 k（M12，spec §12.8-1）：两路 id 按 `1/(k+rank)` 求和
    /// 融合——k 越大位次差越平缓。缺省 60（业界常用；eval 矩阵校准后
    /// 保留——权重全关下 k ∈ {1,60,600} 读数持平，60 无损）；0 钳 1
    /// （[`SearchCfg::rrf_k`]）；负值/非整数 TOML 解析即拒。
    pub rrf_k: u32,
    /// RRF 两路权重之 BM25 路（M27 W2）：hybrid 融合分 =
    /// `w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`。缺省 1.0 =
    /// 等权 RRF（M2-9 现状逐位零漂移）；0 = 该路零贡献（条目仍入池
    /// 分恒 0）；负值钳 0（[`SearchCfg::road_weights`]）；NaN 启动校验
    /// 明确报错（[`validate_search_road_weights`]）。A 组实验实证等权
    /// RRF 有「双路弱共识挤出单路强命中」缺陷——eval 同 seed A/B 经
    /// `LINGTAI_EVAL_EXTRA_TOML` 注入本键对扫参校准。
    pub bm25_road_weight: f64,
    /// RRF 两路权重之向量路（M27 W2）：语义同 [`SearchCfg::
    /// bm25_road_weight`]（缺省 1.0 = 等权现状；0 = 向量路零贡献）。
    pub vec_road_weight: f64,
    /// 查询改写开关（M17，spec §12.13）：true 时混合检索 BM25 路先经
    /// `[llm.chat]` 改写（向量路不变）；缺省 false = 行为零漂移。chat 未
    /// 配置时恒关（启动单次 warn——降级铁则不报错不阻断）。
    pub query_rewrite: bool,
    /// reranker 精排窗口（`[search] rerank_top`）：融合序前 N 条送精排。
    /// 缺省 20 = M2-9 现状逐字节零漂移；0 钳 1（core
    /// [`Lingtai::set_rerank_top`]）。LOCOMO 实证 r@20 与窗口同界即窗外
    /// 天花板——扩窗可再收（代价：精排调用文本量线性增长）。
    pub rerank_top: usize,
    /// rerank 精排文本上下文（M27 W6，`[search] rerank_context`）：缺省
    /// [`RerankContext::Plain`] = 嵌入文本形态（现状逐字节零漂移）；
    /// "meta" 追加 `\n[YYYY-MM-DD] tags: …`（M35 起日期 = `lt:t:` 指针
    /// 回溯 transcript `at` 的事件时间——时序查询精排判新旧，LOCOMO
    /// 实证 rerank 文本无时间元数据即无从判；无指针/回溯 missing → 无
    /// 日期段不回落行时间）。未知值 TOML 解析即拒
    /// （[`RerankContext`]）。
    pub rerank_context: RerankContext,
    /// 查询改写双路（M27 W3，`[search] query_rewrite_roads`）：缺省
    /// [`RewriteRoads::Bm25`] = 改写只喂 BM25 路、向量路吃原查询（M17
    /// 现状逐字节零漂移）；"both" 时向量路嵌入输入同吃改写产物（改写
    /// 产物对嵌入也贴近陈述句形态）。未知值 TOML 解析即拒
    /// （[`RewriteRoads`]）。
    pub query_rewrite_roads: RewriteRoads,
    /// hybrid 两路召回条数（M27 W1，`[search] hybrid_recall`）：缺省 30 =
    /// M2-9 现状逐字节零漂移（A 组实证召回窗 100 双臂负收益，作为提升
    /// 杠杆证伪——收编为可配键）；0 钳 1（[`SearchCfg::hybrid_recall`]）；
    /// 过滤在场的 over-fetch 窗仍受 core BM25_WEIGHT_WINDOW_CAP=200 钳制。
    /// 负值/非整数 TOML 解析即拒（沿 `rrf_k` 先例）。
    pub hybrid_recall: usize,
    /// type 路由权重（M36，spec §A3，`[search.type_weights]` 子表）：五
    /// type 显式键（`episodic|semantic|procedural|feedback|user`）= 正
    /// 浮点；缺省无子表 = None = identity 全 1（现状逐字节零漂移——M12
    /// 教训：读数出来前不动生产缺省，评测臂经 `LINGTAI_EVAL_EXTRA_TOML`
    /// 显式开）。≤0 / NaN / inf / 非法 type 名 TOML 解析即拒
    /// （[`TypeWeightsCfg`] / [`PositiveF64`]）；注入形态
    /// [`SearchCfg::type_weights`]。
    pub type_weights: Option<TypeWeightsCfg>,
    /// MMR 多样性选择 λ（M44 T1，spec §12.40，`[search] mmr_lambda`）：
    /// 缺省 0 = 关闭（检索路径逐字节零漂移——M12 教训：读数出来前不动
    /// 生产缺省，评测臂经 `LINGTAI_EVAL_EXTRA_TOML` 显式开）；> 0 时
    /// hybrid 管线在截断前对加权窗 `min(200, limit×4)` 做 MMR 选择出
    /// limit 条（cross-topic 第二主题不再被同簇挤出 top-N）。λ = 相关度
    /// vs 多样性权衡（两项均 cosine 同域——spec 公式，1 = 纯语义相关序
    /// cos 降序；T2 读数驱动返工口径）。值域 [0,1]：<0 / >1 / NaN 启动
    /// 校验明确报错（[`validate_search_mmr_lambda`]）；注入形态
    /// [`SearchCfg::mmr_lambda`]。
    pub mmr_lambda: f64,
    /// transcripts 段检索通道总开关（M91 T3，spec §1.4 `[search]
    /// transcript_enabled`）：缺省 **false** = 通道整体关闭
    /// （`Lingtai::transcript_search` 恒空——REST/MCP 面零新键，既有
    /// 检索行为零漂移）；true 时段混合通道（BM25+向量 RRF + 会话级
    /// 两级重排 + token 预算尾裁）就绪，`transcript_hits` 包络面（T4）
    /// 消费。
    pub transcript_enabled: bool,
    /// 邻段扩展窗（M91 T5，`[search] adjacent_w`）：`transcript_hits`
    /// 入选每段随附同会话 ±w 相邻段（`adjacent` 键——不占 top_k
    /// 名额；超预算先裁邻段）。缺省 **0 = 不扩**（adjacent 键恒缺席
    /// ——零漂移铁则，opt-in）。
    pub adjacent_w: usize,
    /// 会话级两级重排权重 w（M91，`[search] session_weight`）：段分加
    /// `w/(60+会话排名)`——会话得分 = 会话内融合分最高的前 5 段之和
    /// （spec §1.3-1，starwingMem 部署值起步）；缺省 0.5；0 = 关；
    /// 负/NaN 钳 0（core setter 单点，[`Lingtai::set_session_weight`]）。
    pub session_weight: f64,
    /// transcript 通道两路召回窗（M91，`[search] transcript_top_k`）：
    /// transcript_hits **独立 top_k**（spec §1.2——不与 memory 通道共享
    /// limit，分层排序下原文证据层自带条数闸门）；缺省 20；0 钳 1
    /// （[`Lingtai::set_transcript_top_k`]）；窗仍受 core CAP 200 钳制。
    pub transcript_top_k: usize,
    /// transcript_hits token 预算（M91，`[search]
    /// transcript_budget_tokens`）：snippet chars/4 近似逐段累计，超预算
    /// 从尾部裁段（AML textual-v1 尾裁语义，首段保底）；缺省 16_000。
    pub transcript_budget_tokens: usize,
    /// transcript snippet 渲染模式（M91 T8c，`[search]
    /// transcript_render`，R-M91-15）：缺省 [`TranscriptRender::Full`]
    /// = "full" = 现行三件套渲染（框架标签 + 自然日期前缀 + 相对标注
    /// ——零漂移）；"plain" = 裸 snippet 三剥（无包裹/无日期前缀/无
    /// 相对标注，content 前 200 字符口径不变——消融跑数分离渲染增益）。
    /// 未知值 TOML 解析即拒（[`TranscriptRender`]，沿 `rerank_context`
    /// 枚举先例）。
    pub transcript_render: TranscriptRender,
}

impl Default for SearchCfg {
    fn default() -> Self {
        Self {
            recency_weight: 0.1,
            confidence_weight: 0.0,
            recency_tau_days: 30.0,
            rrf_k: 60,
            bm25_road_weight: 1.0,
            vec_road_weight: 1.0,
            query_rewrite: false,
            rerank_top: 20,
            rerank_context: RerankContext::Plain,
            query_rewrite_roads: RewriteRoads::Bm25,
            hybrid_recall: 30,
            type_weights: None,
            mmr_lambda: 0.0,
            // M91 T3：transcripts 段检索通道缺省关（零漂移铁则）；其余
            // 三键 = spec §1.2/§1.3-1 起步值。M91 T5：adjacent_w 缺省
            // 0 = 不扩（opt-in）。M91 T8c：transcript_render 缺省 full =
            // 现行三件套渲染（零漂移）
            transcript_enabled: false,
            session_weight: 0.5,
            transcript_top_k: 20,
            transcript_budget_tokens: 16_000,
            adjacent_w: 0,
            transcript_render: TranscriptRender::Full,
        }
    }
}

impl SearchCfg {
    /// 核心侧注入形态（负值钳 0——负 w_c 会把低置信排前，属配置错误，
    /// 按 0 关闭处理）。
    pub fn weights(&self) -> lingtai_core::vector::SearchWeights {
        lingtai_core::vector::SearchWeights {
            recency_weight: self.recency_weight.max(0.0),
            confidence_weight: self.confidence_weight.max(0.0),
            recency_tau_days: self.recency_tau_days.max(0.0),
        }
    }

    /// RRF 融合常数注入形态（0 钳 1——rank 从 1 起，k=0 属退化配置）。
    pub fn rrf_k(&self) -> u32 {
        self.rrf_k.max(1)
    }

    /// RRF 两路权重注入形态 `(w_bm25, w_vec)`（M27 W2；负值钳 0——
    /// 配置错误按该路零贡献处理，与 [`SearchCfg::weights`] 同口径；
    /// NaN 由启动校验 [`validate_search_road_weights`] 拦截）。
    pub fn road_weights(&self) -> (f32, f32) {
        (
            self.bm25_road_weight.max(0.0) as f32,
            self.vec_road_weight.max(0.0) as f32,
        )
    }

    /// 精排窗口注入形态（0 钳 1——与 core setter 同口径）。
    pub fn rerank_top(&self) -> usize {
        self.rerank_top.max(1)
    }

    /// 精排文本上下文注入形态（M27 W6；true = core
    /// [`Lingtai::set_rerank_meta`] 的 meta 分派——追加事件日期〔transcript
    /// `at` 回溯，M35 口径〕与 tags）。
    pub fn rerank_meta(&self) -> bool {
        matches!(self.rerank_context, RerankContext::Meta)
    }

    /// 改写双路注入形态（M27 W3；true = core
    /// [`Lingtai::set_rewrite_both`] 的 both 分派——向量路同吃改写产物）。
    pub fn rewrite_both(&self) -> bool {
        matches!(self.query_rewrite_roads, RewriteRoads::Both)
    }

    /// 召回窗注入形态（M27 W1；0 钳 1——与 core
    /// [`Lingtai::set_hybrid_recall`] 同口径）。
    pub fn hybrid_recall(&self) -> usize {
        self.hybrid_recall.max(1)
    }

    /// type 路由权重注入形态（M36，spec §A3）：None 或未给键槽位 → 1
    /// （identity）；值域已由解析面校验（正浮点），此处直接透传（缺省
    /// identity = 检索行为零漂移）。
    pub fn type_weights(&self) -> lingtai_core::vector::TypeWeights {
        let Some(t) = &self.type_weights else {
            return lingtai_core::vector::TypeWeights::default();
        };
        lingtai_core::vector::TypeWeights {
            episodic: t.episodic.map_or(1.0, |p| p.0),
            semantic: t.semantic.map_or(1.0, |p| p.0),
            procedural: t.procedural.map_or(1.0, |p| p.0),
            feedback: t.feedback.map_or(1.0, |p| p.0),
            user: t.user.map_or(1.0, |p| p.0),
        }
    }

    /// MMR 多样性选择 λ 注入形态（M44 T1；钳 [0,1]——与 core
    /// [`Lingtai::set_mmr_lambda`] 同口径；NaN → 0，`f64::clamp` 对
    /// NaN 传播 NaN 的防御面）。
    pub fn mmr_lambda(&self) -> f64 {
        if self.mmr_lambda.is_finite() {
            self.mmr_lambda.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// MMR 多样性选择 λ 校验（M44 T1，spec §12.40；`run()` 启动消费）：值域
/// [0,1]——0 = 关闭（缺省零漂移）、(0,1) = 相关度 vs 多样性权衡（两项均
/// cosine 同域——spec 公式）、1 = 纯语义相关序 cos 降序；<0 / >1 / NaN
/// 属配置错误，启动明确报错（[`effective_auth_token`] 校验先例
/// ——文案含键名与值域指引自助修复）。
fn validate_search_mmr_lambda(cfg: &ServeConfig) -> anyhow::Result<()> {
    let l = cfg.search.mmr_lambda;
    anyhow::ensure!(
        // RangeInclusive::contains 对 NaN 天然不命中（PartialOrd）——ensure 照常触发
        (0.0..=1.0).contains(&l),
        "[search] mmr_lambda = {l} 非法：值域 [0,1]\
         （0 = 关闭缺省；λ = 相关度 vs 多样性权衡（两项均 cosine），\
         1 = 纯语义相关序）；负值/超一/NaN 属配置错误，请修正后重启"
    );
    Ok(())
}

/// RRF 两路权重校验（M27 W2，`[search] bm25/vec_road_weight`；`run()`
/// 启动消费）：NaN 属配置错误，启动明确报错
/// （[`effective_auth_token`] 校验先例——文案含键名与值域指引
/// 自助修复）；负值不在此拦（钳 0 = 该路零贡献，语义明确——0 合法）。
fn validate_search_road_weights(cfg: &ServeConfig) -> anyhow::Result<()> {
    for (key, v) in [
        ("bm25_road_weight", cfg.search.bm25_road_weight),
        ("vec_road_weight", cfg.search.vec_road_weight),
    ] {
        anyhow::ensure!(
            !v.is_nan(),
            "[search] {key} = NaN 非法：需 ≥0（0 = 该路零贡献）；\
             NaN 属配置错误，请修正后重启"
        );
    }
    Ok(())
}

/// 晋升级三浮点键校验（M44，spec §2.2；`run()` 启动消费）：NaN 属配置
/// 错误，启动明确报错（[`validate_search_road_weights`] 先例——文案含
/// 键名与值域指引自助修复）；越界值不在此拦（消费点钳 [0,1]，见
/// [`DreamCfg::promote_floors`]——与 road_weights「负值钳 0」同口径：
/// 越界语义明确可收边，NaN 比较语义不可靠必须拒）。
fn validate_dream_promote_floats(cfg: &ServeConfig) -> anyhow::Result<()> {
    for (key, v) in [
        (
            "promote_confidence_floor",
            cfg.dream.promote_confidence_floor,
        ),
        (
            "generalize_confidence_floor",
            cfg.dream.generalize_confidence_floor,
        ),
        ("promote_dedup_sim", cfg.dream.promote_dedup_sim),
    ] {
        anyhow::ensure!(
            !v.is_nan(),
            "[dream] {key} = NaN 非法：需 [0,1]（越界消费时钳 [0,1]）；\
             NaN 属配置错误，请修正后重启"
        );
    }
    Ok(())
}

impl Default for ServerCfg {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8420".into(),
            auth_token: None,
            cookie_secure: false,
            role: ServerRole::All,
            // M68：0 = 限流关（零漂移缺省）
            rate_limit_per_min: 0,
        }
    }
}

impl Default for StorageCfg {
    fn default() -> Self {
        Self {
            backend: "sqlite".into(),
            data_dir: "./data".into(),
            postgres: PostgresCfg::default(),
            // M24：graph 段缺省空（graph_backend None → 回落 postgres 键，
            // 缺省 relational 零漂移）
            graph: GraphCfg::default(),
        }
    }
}

impl Default for PostgresCfg {
    fn default() -> Self {
        Self {
            dsn: None,
            max_pool: 8,
            // M16（spec §12.12-5）：PG 形态缺省 pg_search（内置 BM25）；
            // "tantivy" 为显式逃生舱。
            bm25_backend: "pg_search".into(),
            // M23（spec §12.19）：缺省 relational（既有递归 CTE 行为，
            // 逐字节零漂移）；"age" 为显式开启（扩展缺席启动报错）。
            graph_backend: "relational".into(),
            // M25（spec §12.21）：缺省 30s 开启（语义修订）；
            // 0 = 逃生舱关闭（回 M20 行为）。
            guard_probe_secs: 30,
        }
    }
}

impl Default for BackupCfg {
    fn default() -> Self {
        Self {
            strategy: "snapshot".into(),
            interval_secs: 300,
            keep: 24,
        }
    }
}

impl Default for DreamCfg {
    fn default() -> Self {
        Self {
            schedule_secs: 3600,
            default_user: "default".into(),
            audit_sample: 20,
            upgrade_scan: 2000,
            merge_scan: 1000,
            decay_soft_days: 90,
            decay_hard_days: 180,
            redact: true,
            profile: true,
            invalidate_on_rewrite: true,
            audit_on_write: true,
            // M44（spec §2.2/§3.2）：晋升级缺省开 + 500/0.7/0.8/0.6
            promote: true,
            promote_scan: 500,
            promote_confidence_floor: 0.7,
            generalize_confidence_floor: 0.8,
            promote_dedup_sim: 0.6,
            link: LinkCfg::default(),
            // M91（R-M91-13 配套）：encode prompt 覆盖缺省 None——生产常量零漂移
            encode_prompt: None,
            // M46（spec 2026-11-24）：实体图谱缺省关（enabled=false，
            // 成本闸门显式开启）+ hops=1
            entity_graph: EntityGraphCfg::default(),
            // 反馈隔离级缺省关（rejected_floor=0 整级零漂移——M52 负反馈
            // 信号止于观测的现状即缺省态）
            feedback: DreamFeedbackCfg::default(),
        }
    }
}

impl DreamCfg {
    /// 实体图谱 hops 注入形态（M46；T3 查询面消费）：钳 `1..=2`——
    /// 0 → 1（配置错误收边到最小跳数）、>2 → 2（2 跳钳制是深链爆炸
    /// 防线，T1 [`lingtai_core::backend::StoreBackend::relations_from_entities`]
    /// 的 `ensure_edge_hops` 同口径——此处预钳避免消费面各自为政）。
    pub fn entity_graph_hops(&self) -> u32 {
        self.entity_graph.hops.clamp(1, 2)
    }

    /// 晋升级三浮点键注入形态（M44，spec §2.2；`dream_sched` 消费）：
    /// 钳 [0,1]——负值→0（floor 收紧到全人审/dedup 全拦截方向的保守
    /// 收边）、>1→1（floor 放宽到全直批），沿 [`SearchCfg::road_weights`]
    /// 「负值钳 0」先例（配置错误按收边处理不报错）；NaN 穿透 clamp
    /// （NaN 比较恒 false），由启动校验 [`validate_dream_promote_floats`]
    /// 拦截。
    pub fn promote_floors(&self) -> (f64, f64, f64) {
        (
            self.promote_confidence_floor.clamp(0.0, 1.0),
            self.generalize_confidence_floor.clamp(0.0, 1.0),
            self.promote_dedup_sim.clamp(0.0, 1.0),
        )
    }
}

/// 组装态：core 门面 + MCP 工具服务器（DirectBackend 直连）+ 写入门禁
/// （M12：`[governance] require_approval` 编译后的匹配器；缺省空门 =
/// 恒 false 直通，见 [`governance`]）+ 生成物运行态（M13-TB：`[gen]`
/// 装配产物，`/api/l0` 消费，见 [`l0::GenState`]）+ LDAP 验证器（M50
/// Task 3：`[auth.ldap]` 装配产物，Task 4 认证管道消费，见
/// [`ldap`]）。字段名 `l0`（非 `gen`——Rust 2024 保留字）。
pub struct AppState {
    pub lt: Arc<Lingtai>,
    pub mcp: MemServer,
    pub governance: governance::GovernanceGate,
    pub l0: l0::GenState,
    /// LDAP 身份源配置快照（M50 Task 3；`None` = `[auth.ldap]` 未配，
    /// 现状零漂移）。生产由 `run()` 从 `ServeConfig` 装填。
    pub ldap: Option<LdapCfg>,
    /// LDAP 验证器（M50 Task 3：生产 = [`ldap::Ldap3Verifier`]，`run()`
    /// 构造；测试注入口子——Task 4 认证管道单测填
    /// [`ldap::MockVerifier`]）。`None` = 未配 `[auth.ldap]`。
    pub ldap_verifier: Option<Arc<dyn ldap::LdapVerifier>>,
    /// per-user 限流器（M68，T-7）：`[server] rate_limit_per_min > 0` 时
    /// `run()` 装配；`None` = 关——api `/api/*` 与 `/mcp` 两面都不挂
    /// 限流层（零头零行为，零漂移铁则）。见 [`rate_limit`]。
    pub rate_limiter: Option<Arc<rate_limit::RateLimiter>>,
    /// OAuth 运行态（M73 Task 2）：`[auth.oauth]` 在场时 `run()` 装配
    /// （配置快照 + 身份表共享 + 授权码内存态，见 [`oauth::OAuthState`]）；
    /// `None` = 段缺席——AS 端点组整体不挂载（零漂移，R-M73-7）。
    pub oauth: Option<Arc<oauth::OAuthState>>,
}

impl Clone for AppState {
    fn clone(&self) -> Self {
        Self {
            lt: Arc::clone(&self.lt),
            mcp: MemServer {
                backend: Arc::clone(&self.mcp.backend),
                default_scope: self.mcp.default_scope.clone(),
                skills_supply: self.mcp.skills_supply,
            },
            governance: self.governance.clone(),
            l0: self.l0.clone(),
            ldap: self.ldap.clone(),
            ldap_verifier: self.ldap_verifier.clone(),
            rate_limiter: self.rate_limiter.clone(),
            oauth: self.oauth.clone(),
        }
    }
}

/// M94-T1（spec O-6 零漂移）：rmcp 3.12 起 streamable-http 服务入口
/// 无条件校验 Host（`validate_dns_rebinding_headers`）——**缺 Host 头
/// 且 URI 无 authority 的请求直接 400**（0.6.4 无此校验，行为是 Host
/// 无关）。真 HTTP（hyper 恒合成 Host）不受影响，但 axum `oneshot`
/// 形态（测试 `req()` 助手）不带 Host——挂本中间件给无 Host 请求补
/// `Host: 127.0.0.1`，恢复 0.6.4 的接受语义（serve 面已
/// `disable_allowed_hosts`，补值仅过 rmcp 的解析闸；wire 不可见）。
async fn mcp_fill_missing_host(
    mut req: axum::http::Request<axum::body::Body>,
) -> axum::http::Request<axum::body::Body> {
    if req.headers().get(axum::http::header::HOST).is_none() && req.uri().authority().is_none() {
        req.headers_mut().insert(
            axum::http::header::HOST,
            axum::http::HeaderValue::from_static("127.0.0.1"),
        );
    }
    req
}

/// 组装完整 router：REST + UI + `/mcp`（streamable http）。
///
/// 鉴权关闭便捷入口（现状=M1 行为）：见 [`build_router_with_auth`]。
pub fn build_router(state: AppState) -> axum::Router {
    build_router_with_auth(state, None)
}

/// 组装带 Token 鉴权的完整 router（M8-T1；M9-T1 起内部走身份表——单
/// token 映射超管 "default"，外部语义与 M8 逐字节一致）。
///
/// - `auth_token = None`：**不挂鉴权中间件**——与 M1 起的现状逐字节一致
///   （零旁路开销；`/login` 路由也不存在）；
/// - `Some(token)`：`/login` 提示页（公开、零数据）入路由 + 鉴权中间件
///   挂在最外层（layer 在所有路由注册**之后**添加=最外层，请求先进
///   鉴权再进既有 `/api/*` storage 头层/处理器/UI/`/mcp` 的
///   `route_service` 挂载——`route_service` 先注册后加 layer 即被覆盖）。
pub fn build_router_with_auth(state: AppState, auth_token: Option<String>) -> axum::Router {
    build_router_with_identities(state, auth_token.map(auth::AuthIdentities::single_super))
}

/// 组装带多用户 token 身份的完整 router（M9-T1）。
///
/// - `identities = None`：**不挂鉴权中间件**——与 [`build_router`] 同一
///   现状直通（`/login` 路由不存在）；
/// - `Some(身份表)`：`/login` 提示页入路由 + 鉴权中间件最外层挂载，
///   校验通过即注入 [`auth::AuthContext`]（user/is_super）进 request
///   extensions——T2/T3 的 scope ACL 判定与 actor 审计消费。
pub fn build_router_with_identities(
    state: AppState,
    identities: Option<auth::AuthIdentities>,
) -> axum::Router {
    let st = Arc::new(state);
    // M68（T-7）：限流器在场性快照——api `/api/*` 尾层与下方 `/mcp`
    // 同层两处消费；None（缺省 0）= 两面都不挂层（零漂移）
    let rate_limiter = st.rate_limiter.clone();
    // MCP：每会话一个 MemServer 实例（backend 共享同一 Arc）
    let mcp = {
        let backend = Arc::clone(&st.mcp.backend);
        let default_scope = st.mcp.default_scope.clone();
        // M95：skills 供给开关随 MemServer 快照（bool Copy——闭包 move st
        // 前先取值，与 backend/default_scope 两 clone 同法）
        let skills_supply = st.mcp.skills_supply;
        StreamableHttpService::new(
            move || {
                Ok(MemServer {
                    backend: Arc::clone(&backend),
                    default_scope: default_scope.clone(),
                    skills_supply,
                })
            },
            // M94-T1：rmcp 3.12 起缺省 allowed_hosts=[localhost,127.0.0.1,::1]
            // （DNS rebinding 防护）——serve 绑 0.0.0.0 且反代经容器网/局域网
            // 访问，Host 校验会拒非 loopback Host；显式 disable 保零漂移。
            // sse_retry=None 关掉 3.12 新增的 SSE priming 事件（空 `data: `
            // + retry 提示；0.6.4 从不发送——SSE 首个 data 行恒 JSON-RPC
            // 响应，既有 wire 测试逐行解析锁此形状）。会话层 per-request 流
            // 的 priming 由 LocalSessionManager 自带 SessionConfig.sse_retry
            // 控制（非 tower config）——一并关。
            {
                let mut session_manager = LocalSessionManager::default();
                session_manager.session_config.sse_retry = None;
                Arc::new(session_manager)
            },
            StreamableHttpServerConfig::default()
                .disable_allowed_hosts()
                .with_sse_retry(None),
        )
    };
    // M68：/mcp 同层覆盖（R-M68-4）——独立子 router 挂层再并入（UI 面
    // 不入限流；HTTP 层 429 是传输防护，MCP wire 零变化）；None 态
    // 短路不挂
    let mcp_router = match rate_limiter.clone() {
        Some(rl) => axum::Router::<Arc<AppState>>::new()
            .route_service("/mcp", mcp)
            .layer(axum::middleware::map_request(mcp_fill_missing_host))
            .layer(axum::middleware::from_fn_with_state(
                rl,
                rate_limit::rate_limit_mw,
            )),
        None => axum::Router::<Arc<AppState>>::new()
            .route_service("/mcp", mcp)
            .layer(axum::middleware::map_request(mcp_fill_missing_host)),
    };
    // M73 Task 2（实现裁定，brief 装配节）：oauth 端点组独立子 router +
    // 自挂 rate_limit_mw（from_fn_with_state(rl, ...) 与 M68 的 /api、
    // /mcp 面同款）后 merge 进主 router——限流覆盖语义与 M68 一致
    //（register 是无认证开放注册面，spec §5 风险表明示靠限流窗兜），
    // 不动 api.rs 的 router 构造。oauth 缺席（None）＝空子 router，
    // 零路由零漂移（R-M73-7）；auth_mw 对这些路径的公开放行判定在
    // auth.rs（路由不在场时判定落空无害，404 由 router 自然出）。
    let oauth_router = if st.oauth.is_some() {
        let routes = axum::Router::<Arc<AppState>>::new()
            .route(
                "/.well-known/oauth-authorization-server",
                axum::routing::get(oauth::well_known_as),
            )
            .route(
                "/.well-known/oauth-protected-resource",
                axum::routing::get(oauth::well_known_rs),
            )
            .route("/oauth/register", axum::routing::post(oauth::register))
            .route("/oauth/token", axum::routing::post(oauth::token))
            .route(
                "/oauth/authorize",
                axum::routing::get(oauth::authorize_get).post(oauth::authorize_post),
            );
        match rate_limiter.clone() {
            Some(rl) => routes.layer(axum::middleware::from_fn_with_state(
                rl,
                rate_limit::rate_limit_mw,
            )),
            None => routes,
        }
    } else {
        axum::Router::new()
    };
    let router = api::router(rate_limiter)
        // M4-B3（R-M4-2）：/api/* 统一注入只读响应头 x-lingtai-storage
        // （sqlite|postgres，doctor 后端探测）；只挂 api 子路由——UI 与
        // /mcp 不带，只增不改向后兼容
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&st),
            api::storage_header_mw,
        ))
        .merge(oauth_router)
        .merge(ui::router())
        .merge(mcp_router);
    match identities {
        Some(mut ids) => {
            // M73 Task 3：oauth 在场 → JWT 验签密钥随身份表走（**装配面
            // 唯一填充点**——jwt_key 在场性 = oauth 在场性，auth_mw 第五
            // 通道与 /mcp 无凭证挑战头同源消费该位）。run() 装配序里
            // OAuthState 内嵌的身份表 clone 发生在本填充之前（不含
            // jwt_key）——该副本只服务 authorize 登录态判别（resolve
            // 面，无 JWT 语义），行为等价不受影响。
            if let Some(oa) = st.oauth.as_ref() {
                ids.jwt_key = Some(oa.cfg.signing_key.clone().into_bytes());
            }
            // M54 Task 3（SEC-3）：cookie_secure 随身份表走（`run()` 装配，
            // 测试经 `with_cookie_secure` 同源注入）——/login 表单流经
            // [`auth::login_route`] 闭包捕获（表单 handler 状态面是
            // AppState，cookie 配置单源在身份表；换发流由中间件直读）
            let cookie_secure = ids.cookie_secure();
            router
                // M50 Task 7：GET 条件渲染（未配置 = M8 起静态提示页逐字节
                // 零漂移 / 配置 = 表单）+ POST 表单壳（管道在 crate::login；
                // 未配置态 handler 恒 404——与 /api/auth/login 同口径）
                .route("/login", auth::login_route(cookie_secure))
                .layer(axum::middleware::from_fn_with_state(ids, auth::auth_mw))
        }
        None => router,
    }
    .with_state(st)
}

/// 启动时打印 LLM 能力就绪/缺失（M2）：`info!` 就绪、`warn!` 关闭原因。
/// 降级铁则：配置缺失=能力关闭，不报错；dream（T4）/向量召回（T9）据此跳过。
pub fn log_llm_capabilities(cfg: &ServeConfig) {
    match &cfg.llm.chat {
        Some(c) => {
            tracing::info!(model = %c.model, base_url = %c.base_url, "llm.chat ready");
        }
        None => {
            tracing::warn!("dream LLM 五级将跳过：未配置 llm.chat（衰减级无 LLM 依赖，照常运行）")
        }
    }
    match &cfg.llm.embedding {
        Some(c) => {
            tracing::info!(model = %c.model, base_url = %c.base_url, "llm.embedding ready");
        }
        None => tracing::warn!("向量召回关闭：未配置 llm.embedding"),
    }
    match &cfg.llm.reranker {
        Some(c) => {
            tracing::info!(base_url = %c.base_url, "llm.reranker ready (TEI /rerank)");
        }
        None => tracing::warn!("精排关闭：未配置 llm.reranker（可选能力，不影响检索）"),
    }
}

/// 鉴权 token 生效值（M8-T1，`run()` 启动消费；M8-T3 起加字符集校验）：
/// - `None` → `None`（关闭，不打日志——现状兼容）；
/// - `Some(非空)` → 字符集校验（见 [`valid_auth_token_charset`]）→
///   `Some(token)` + `info!` 一行 `"auth enabled (token auth)"`；
/// - `Some("")` → 明确报错（空串=配了却等于没配的最糟状态，不得静默
///   当关闭或当开启处理——中间件侧另有空串永不匹配的兜底）；
/// - `Some(含非法字符)` → 明确报错（T1 评审 Minor 1：分号会让 cookie 值
///   首处分号截断 → 登录静默失败；空格/控制字符/非 ASCII 走 Set-Cookie
///   构造 warn——配置错误不得静默，铁则）。
fn effective_auth_token(cfg: &ServeConfig) -> anyhow::Result<Option<String>> {
    match cfg.server.auth_token.as_deref() {
        None => Ok(None),
        Some("") => anyhow::bail!(
            "server.auth_token 为空串：开启鉴权请配置非空 token\
             （openssl rand -hex 32），或整键删除回到关闭态"
        ),
        Some(t) => {
            anyhow::ensure!(
                valid_auth_token_charset(t),
                "server.auth_token 含非法字符（允许：ASCII 字母数字与 -._~+/=）：\
                 分号会截断 cookie 值致登录静默失败，空格/控制字符/非 ASCII\
                 无法构造 Set-Cookie 头。请改用 openssl rand -hex 32 生成的 token"
            );
            tracing::info!("auth enabled (token auth)");
            Ok(Some(t.to_string()))
        }
    }
}

/// token 字符集白名单（M8-T3）：ASCII 字母数字 + `-._~+/=`（URL/Cookie
/// 安全子集——`openssl rand -hex 32` / base64url 天然在列）。分号（cookie
/// 值定界符）、空格/控制字符/非 ASCII（HeaderValue 非法）、逗号/引号等
/// 一概拒绝，校验前移到启动（配置错误不得静默）。M15 起 users 表的
/// token 由服务端生成（hex，天然合规）；本白名单只守 bootstrap 的
/// `[server] auth_token`。
fn valid_auth_token_charset(t: &str) -> bool {
    t.chars()
        .all(|c| c.is_ascii_alphanumeric() || "-._~+/=".contains(c))
}

/// SEC-2 无鉴权 + 非 loopback 启动警告判定（M54 Task 3，`run()` 启动
/// 消费；纯函数——单测友好，不抓真日志）：
/// - `auth_token = None`（鉴权关闭）**且** bind host ∉ {`127.0.0.1`、
///   `::1`、`localhost`} → `true`（该警）；
/// - `auth_token` 在场（`Some`，含空串——空串在 `run()` 装配序里已先
///   于本判定被 [`effective_auth_token`] 明确报错拦下）→ 恒 `false`：
///   单 token、users 表多用户、LDAP 三形态都以 bootstrap
///   `[server] auth_token` 在场为前提（[`effective_auth_identities`]
///   装配序），判定只看本参数即覆盖全部已鉴权形态，不多看别的键；
/// - bind host 解析：先 `SocketAddr` 直解（覆盖 `0.0.0.0:8420` /
///   `127.0.0.1:8420` 与带方括号的 `[::1]:8420`）；失败再按 `host:port`
///   字符串拆最后一段冒号（覆盖 `localhost:8420` 名字形态与无方括号
///   `::1:8420`——名字比较 ASCII 大小写不敏感）；两路都失败（畸形
///   bind，如缺端口/非 host:port 形态）按非 loopback 处理——保守方向
///   宁警勿漏（畸形 bind 随后会在 TcpListener 处报错退出，但配置
///   意图已不可信，警告先行不亏）。
fn warn_open_bind(auth_token: Option<&str>, bind: &str) -> bool {
    if auth_token.is_some() {
        return false;
    }
    let host_is_loopback = if let Ok(addr) = bind.parse::<std::net::SocketAddr>() {
        addr.ip().is_loopback()
    } else if let Some((host, _port)) = bind.rsplit_once(':') {
        host.eq_ignore_ascii_case("localhost") || host == "::1"
    } else {
        false
    };
    !host_is_loopback
}

/// LDAP 配置启动校验六条（M50 Task 2；`effective_auth_token` 校验先例
/// ——配置错误不得静默，文案含键名与修复指引自助；`run()` 经
/// [`effective_auth_identities`] 消费，挂同一装配面）：
/// 1. `url` 空（缺键取缺省空串——配了 `[auth.ldap]` 段却没给服务器
///    地址是最糟状态，不得静默当关闭处理）；
/// 2. `dn_template` 与 service 形态键（`service_dn`/`service_password`/
///    `user_base`/`user_filter` 任一）同配——直绑与搜索两形态二选一；
/// 3. service 形态键在场但缺 `user_base` 或 `user_filter`（两者是搜索
///    定位用户 DN 的必备键；service_dn/service_password 可缺省——匿名
///    bind/search 形态有意允许，小修①，M50 Task 3）；
/// 4. `ldaps://`（大小写不敏感，小修②）且 `starttls = true`（ldaps 连接建立时已完成 TLS
///    封装，再发 STARTTLS 属双重封装冗余且多数服务器将拒）；
/// 5. 绑定形态必选一（M50 Task 4 审查带下）：`dn_template`（直绑）与
///    `service_dn` / `user_base`+`user_filter`（搜索两变体）均不在场 →
///    拒——只配 `url` 的退化形态每次登录恒 Unreachable（无从定位用户
///    DN），不得静默放行到运行期；
/// 6. 孤儿 `service_password`（M50 Task 4 审查带下）：有 password 无
///    `service_dn` → 拒——服务账号密码只与服务账号 DN 成对使用；匿名
///    形态（`service_dn` 无 password）仍合法（对称方向不放开）。
fn validate_ldap(cfg: &LdapCfg) -> Result<(), String> {
    if cfg.url.is_empty() {
        return Err("[auth.ldap] url 为空：配了 [auth.ldap] 段却未给服务器地址\
             （缺键取缺省空串）——请配置 ldap://host:389 或 \
             ldaps://host:636 后重启"
            .into());
    }
    let service_keys = [
        ("service_dn", cfg.service_dn.is_some()),
        ("service_password", cfg.service_password.is_some()),
        ("user_base", cfg.user_base.is_some()),
        ("user_filter", cfg.user_filter.is_some()),
    ];
    let service_form = service_keys.iter().any(|(_, present)| *present);
    if cfg.dn_template.is_some() && service_form {
        return Err("[auth.ldap] dn_template 与 service 搜索形态键\
             （service_dn/service_password/user_base/user_filter）同配：\
             直绑与搜索两形态二选一——直绑只留 dn_template，搜索则删除\
             dn_template 并配齐 user_base/user_filter（service_dn/\
             service_password 为可选服务账号，配则两键同配）；请修正后重启"
            .into());
    }
    if service_form {
        let missing: Vec<&str> = service_keys
            .iter()
            .filter(|(key, present)| !present && (*key == "user_base" || *key == "user_filter"))
            .map(|(key, _)| *key)
            .collect();
        if !missing.is_empty() {
            // 小修①（M50 Task 3 审查带下）：只强制 user_base/user_filter
            // （搜索定位用户 DN 的必备键）；service_dn/service_password
            // 可缺省——匿名搜索形态有意允许（user_base + filter 无
            // service_dn 可跑匿名 search、service_dn 无 password 可匿名
            // 服务 bind，两键配则同配）。文案不再称 service 四键
            // 「同进同出/缺一不可」。
            return Err(format!(
                "[auth.ldap] service 搜索形态缺 {missing:?}：\
                 user_base 与 user_filter 是搜索定位用户 DN 的必备键，\
                 两者不可缺；service_dn/service_password 可缺省（匿名\
                 bind/search 形态，两键需同配为服务账号）；请补齐后重启"
            ));
        }
    }
    if cfg.url.to_ascii_lowercase().starts_with("ldaps://") && cfg.starttls {
        // 小修②（M50 Task 3 审查带下）：scheme 判断大小写不敏感——
        // RFC 3986 scheme 大小写不敏感，`LDAPS://` 此前逃逸本条校验
        //（ldap3/url 解析侧 scheme 归一小写，校验侧同口径）
        return Err(
            "[auth.ldap] url 为 ldaps:// 且 starttls = true：ldaps 在连接\
             建立时已完成 TLS 封装，再发 STARTTLS 属双重封装冗余（多数\
             服务器将拒）。两选一：ldaps:// 配 starttls = false，或 \
             ldap:// 配 starttls = true；请修正后重启"
                .into(),
        );
    }
    // 规则⑤（M50 Task 4 审查带下）：绑定形态必选一——直绑（dn_template）
    // 或搜索（service_dn，或匿名 user_base+user_filter）至少一者在场。
    // 只配 url 的形态无从定位用户 DN（每次登录恒 Unreachable），属
    // 「配了段却等于没配」的最糟状态，启动即拒（规则①同族）。
    let search_form_ready =
        cfg.service_dn.is_some() || (cfg.user_base.is_some() && cfg.user_filter.is_some());
    if cfg.dn_template.is_none() && !search_form_ready {
        return Err("[auth.ldap] 未配置任何绑定形态：dn_template（直绑）或 \
             user_base+user_filter（搜索；service_dn/service_password 为\
             可选服务账号）至少配一者——只配 url 无从定位用户 DN，每次\
             登录都将 Unreachable；请补齐后重启"
            .into());
    }
    // 规则⑥（M50 Task 4 审查带下）：孤儿 service_password——密码只与
    // 服务账号 DN 成对使用；匿名形态 = service_dn 无 password（合法，
    // 规则③注记），反向（有 password 无 service_dn）是配置残迹，拒。
    if cfg.service_password.is_some() && cfg.service_dn.is_none() {
        return Err("[auth.ldap] service_password 无 service_dn（孤儿键）：服务\
             账号密码只与服务账号 DN 成对使用——匿名搜索形态请删除\
             service_password，配服务账号则补 service_dn；请修正后重启"
            .into());
    }
    Ok(())
}

/// `[auth]` 段收窄后的启动报错（M15 R-M15-3 路径保持）：段出现而无
/// ldap 子段（M50 后唯一到达形态 = 空段——其余键 TOML 解析层已拒，
/// [`AuthSection`]）即拒——文案附迁移指引不弱化（显式破坏经用户批准
/// 在案，R-M14-5 同类程序；不做自动导入：账号由 bootstrap 超管显式
/// 重建）。`[auth.ldap]` 在场 = M50 合法新形态，本检查放行（合法性归
/// [`validate_ldap`] 六条）；M73 起 `[auth.oauth]` 单配（ldap 缺席）同为
/// 合法形态（T1 接线点 1——合法性归 [`oauth::validate_oauth`]）——仅
/// 两子段皆缺（真空段）保持 M15 报错路径不动。
fn reject_removed_auth_section(cfg: &ServeConfig) -> anyhow::Result<()> {
    if cfg
        .auth
        .as_ref()
        .is_some_and(|a| a.ldap.is_none() && a.oauth.is_none())
    {
        anyhow::bail!(
            "[auth] 配置段已移除（M15）：用户账号迁入数据库 users 表，由管理员统一创建\
             与分配权限。请先以 [server] auth_token 的 bootstrap 超管登录，经 \
             POST /api/users（或 UI /users 页）重建账号，然后删除配置中的 [auth] 段；\
             详见 README「安全」节的迁移指引"
        );
    }
    Ok(())
}

/// M15 身份源装配（`run()` 启动消费）：`[server] auth_token` = bootstrap
/// 超管（[`auth::SUPER_USER`]，常量时间比较照旧——R-M15-2）+ users 表
/// DB 身份源（sha256 等值查）——
/// - `[auth]` 段出现而 ldap/oauth 两子段皆缺（真空段）→ **启动明确
///   报错**（[`reject_removed_auth_section`]，R-M15-3；含迁移指引，
///   不做自动导入）；旧 tokens/admins 等键 TOML 解析层即拒（M50，
///   R-M50-I1）；M73 起单配 `[auth.oauth]` 是合法形态，放行；
/// - `[auth.ldap]` 在场 → [`validate_ldap`] 六条启动校验（挂
///   `effective_auth_token` 先例旁——配置错误不得静默；认证逻辑后续
///   task 接线，本面只收配置）；
/// - `[auth.oauth]` 在场 → [`oauth::validate_oauth`] 启动校验（M73
///   Task 2，同位挂）+ **鉴权须开启**（oauth 授权流以登录态为前提，
///   鉴权关闭即报错——配置错误不得静默）；
/// - `auth_token = None` → `None`（鉴权关闭，现状兼容——无鉴权模式零漂移）；
/// - `auth_token = Some(非空)` → DB 双源形态；同 token 双源撞值（bootstrap
///   token 的 sha256 与某用户 token_hash 相同）→ **启动不炸**：warn 一行，
///   认证以 bootstrap 超管优先（2^256 理论不可达，R-M15-7）；
/// - 开启态能力日志一行 `auth enabled (token auth)`（[`effective_auth_token`]）。
async fn effective_auth_identities(
    cfg: &ServeConfig,
    lt: &Arc<Lingtai>,
) -> anyhow::Result<Option<auth::AuthIdentities>> {
    reject_removed_auth_section(cfg)?;
    // M50 Task 2：[auth.ldap] 配置面校验六条（配置错误不得静默铁则）
    if let Some(ldap) = cfg.auth.as_ref().and_then(|a| a.ldap.as_ref()) {
        validate_ldap(ldap).map_err(anyhow::Error::msg)?;
    }
    // M73 Task 2：[auth.oauth] 启动校验（validate_ldap 同位挂——
    // signing_key ≥32 字节 / token_ttl_secs ≥60，Err 即启动失败）
    if let Some(oauth) = cfg.auth.as_ref().and_then(|a| a.oauth.as_ref()) {
        oauth::validate_oauth(oauth)?;
    }
    // M8 半边原样复用：空串/字符集校验与单 token 能力日志行
    let bootstrap = effective_auth_token(cfg)?;
    if bootstrap.is_none() {
        // M73 Task 2：oauth 在场却鉴权关闭——authorize 的登录态判别
        // 无从谈起（无 bootstrap token = 无身份表，`/login` 面也不在），
        // 明确报错不静默（配置错误不得静默铁则）
        if cfg.auth.as_ref().is_some_and(|a| a.oauth.is_some()) {
            anyhow::bail!(
                "[auth.oauth] 需要鉴权开启：OAuth 授权流以登录态为前提\
                 （authorize 判登录 → 同意页发码）。请配置 [server] auth_token\
                 （bootstrap 超管，openssl rand -hex 32；LDAP 表单登录〔[auth.ldap]〕\
                 同样以该 token 在场为前提——可搭配使用供普通用户登录）后\
                 重启；不需要 OAuth 请删除 [auth.oauth] 段"
            );
        }
        return Ok(None);
    }
    let bootstrap = bootstrap.expect("上方已判 None 分支返回");
    // 双源撞值探测（不炸：bootstrap 优先 + warn 指引 reset）
    let bootstrap_hash = auth::sha256_hex(&bootstrap);
    match lingtai_core::backend::StoreBackend::find_user_by_token_hash(&*lt.store, &bootstrap_hash)
        .await
    {
        Ok(Some(u)) => tracing::warn!(
            user = %u.username,
            "server.auth_token 与用户 {} 的 token 撞值（2^256 理论不可达）：\
             认证以 bootstrap 超管优先；建议 reset 该用户 token",
            u.username
        ),
        Ok(None) => {}
        Err(e) => tracing::warn!(
            error = %e,
            "users 表撞值探测失败（鉴权不受阻——bootstrap 通道独立于 users 表）"
        ),
    }
    Ok(Some(auth::AuthIdentities::db_backed(
        Some(bootstrap),
        Arc::clone(lt),
    )))
}

/// 存储后端种类（M3-4 工厂分流结果；启动能力日志与测试共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageKind {
    Sqlite,
    Postgres,
}

impl StorageKind {
    /// 从 `[storage] backend` 解析；未知取值明确报错（拼写错误不得静默
    /// 落回 sqlite——连错库比报错更糟）。
    fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "sqlite" => Ok(Self::Sqlite),
            "postgres" => Ok(Self::Postgres),
            other => anyhow::bail!(
                "未知 storage.backend = \"{other}\"（可选 \"sqlite\" | \"postgres\"）"
            ),
        }
    }

    /// 向量引擎名（启动能力日志一行用）。
    fn vectors(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite-vec",
            Self::Postgres => "pgvector",
        }
    }
}

/// 向量维度（R-M3-6）：`[llm.embedding] dims` 可选，缺省 1024
/// （bge-m3 口径）。传给两后端建/校验向量表；须与嵌入模型输出一致。
fn embedding_dims(cfg: &ServeConfig) -> usize {
    cfg.llm
        .embedding
        .as_ref()
        .and_then(|c| c.dims)
        .unwrap_or(DEFAULT_DIMS)
}

/// M3-4 存储工厂：按 `[storage]` 配置开 `Lingtai`——缺省 sqlite（单机
/// 零配置，M1 行为不动）；`backend = "postgres"` 时连 PG 并开门面
/// （dsn 缺失或连不上 → 明确报错退出，R-M3-1：不静默回退 sqlite）；
/// 未知 backend 取值同样报错。
///
/// M24（spec §12.20，R-M24-2）：图后端选择**前置统一收口**（存储后端
/// 分派之前——`[storage.graph] graph_backend` 权威键优先，未设回落
/// `[storage.postgres] graph_backend`），`"neo4j"` 与存储后端正交
/// （sqlite/PG 库 + Neo4j 图均合法——解耦首例）。
pub async fn open_lingtai(cfg: &ServeConfig) -> anyhow::Result<(Arc<Lingtai>, StorageKind)> {
    let dims = embedding_dims(cfg);
    let data_dir = PathBuf::from(&cfg.storage.data_dir);
    let kind = StorageKind::parse(&cfg.storage.backend)?;
    // M24：图后端归一前置（未知取值启动报错，两入口同源收口）。age
    // 需同库 PG（同事务前提）；neo4j 跨服务与存储解耦；解析先于任何
    // 连接动作（无网络触碰——错误面与 R-M23-5 同口径）
    let graph_kind = lingtai_core::graph::GraphBackendKind::parse(
        cfg.storage
            .graph
            .graph_backend
            .as_deref()
            .unwrap_or(&cfg.storage.postgres.graph_backend),
    )?;
    // M49(spec §3)：集群角色校验第 1 刀（storage 分派前，sqlite 形态
    // bm25 传 None）——role ∈ {api, worker} 仅支持 PG；PG 分支 bm25
    // 解析后二次调用（幂等无害），补第 2 刀 api 禁 tantivy。
    validate_cluster_role(cfg, None)?;
    let lt = match kind {
        StorageKind::Sqlite => match graph_kind {
            lingtai_core::graph::GraphBackendKind::Relational => {
                Lingtai::open_with_dims(&data_dir, dims).with_context(|| {
                    format!("open lingtai sqlite data dir {}", data_dir.display())
                })?
            }
            lingtai_core::graph::GraphBackendKind::Age => anyhow::bail!(
                "graph_backend = \"age\" 仅 postgres 存储可用（AGE 图与业务表同库\
                 同事务前提，R-M23-2）；sqlite 存储可选 \"neo4j\"（跨服务镜像，\
                 M24 spec §12.20）或保持缺省 \"relational\"（递归 CTE 零漂移）"
            ),
            lingtai_core::graph::GraphBackendKind::Neo4j => {
                // 解耦首例：sqlite 库（事实源）+ Neo4j 图镜像（查询面）
                std::fs::create_dir_all(&data_dir)
                    .with_context(|| format!("create data dir {}", data_dir.display()))?;
                let store = Arc::new(lingtai_core::sqlite::SqliteStore::open_with_dims(
                    &data_dir.join("lingtai.db"),
                    dims,
                )?) as Arc<dyn lingtai_core::backend::StoreBackend>;
                let neo4j = attach_neo4j(cfg, Arc::clone(&store)).await?;
                let lt = Lingtai::open_with_backend(&data_dir, store)
                    .await
                    .with_context(|| {
                        format!(
                            "open lingtai on sqlite store + neo4j graph (data dir {})",
                            data_dir.display()
                        )
                    })?;
                mount_neo4j(&lt, neo4j).await?;
                lt
            }
        },
        StorageKind::Postgres => {
            let pg = &cfg.storage.postgres;
            let dsn = pg.dsn.as_deref().ok_or_else(|| {
                anyhow::anyhow!(
                    "storage.backend = \"postgres\" 但 [storage.postgres] dsn 未配置\
                     （R-M3-1：明确报错退出，不回退 sqlite）"
                )
            })?;
            // M16（spec §12.12-5）：bm25_backend 归一（未知取值启动报错，
            // serve/cli 两入口同源经本工厂收口——cli 的 serve 子命令读同
            // 形 TOML 后走 [`crate::run`] → 本函数）
            let bm25 = lingtai_core::pg::Bm25Backend::parse(&pg.bm25_backend)?;
            // M49(spec §3)第 2 刀：api 禁 tantivy（分派前已查过 sqlite 面，
            // 函数幂等——all+PG 二次调用无害）。
            validate_cluster_role(cfg, Some(bm25))?;
            // M23/M24 图后端分派：age = 同库同事务钩子（AgeGraph 挂载 +
            // store 边写同步钩子注入 + 启动 rebuild）；neo4j = 跨服务镜像
            //（attach 明确报错 R-M24-2 + 门面镜像槽 + 启动 rebuild 收敛）；
            // relational 缺省：零额外动作零漂移
            // M49（spec §2）：守卫降位——api 角色走 unguarded（不持锁不占
            // 守卫连接，同库可与持锁 worker 并存）；all/worker 照旧持锁
            // （advisory lock 语义 = 一库一调度器持有者，M20 fail-fast
            // 不回归）
            let store = if cfg.server.role.runs_schedulers() {
                PgStore::connect_with_pool(dsn, dims, pg.max_pool, bm25).await?
            } else {
                PgStore::connect_with_pool_unguarded(dsn, dims, pg.max_pool, bm25).await?
            };
            // M25（spec §12.21，R-M25-1/2/4）：守卫连接 split-brain 探活
            // ——周期经守卫连接自身跑锁持有自检；失败/失锁 → 生产闭包
            // error! + exit(1) fail-closed（宁可停服不可双写；测试注入
            // 面在 lingtai-core pg 用例）。guard_probe_secs=0 → 不 spawn
            //（逃生舱，回 M20 行为）；成功静默零日志。M49（spec §2）：
            // api 角色不持守卫连接，不 spawn 探活（core 侧对 None 形态
            // 亦短路——双保险）。图后端三分派分支共用，故置于 match
            // 之前注入。
            let _probe = if cfg.server.role.runs_schedulers() {
                store.spawn_guard_probe(
                    pg.guard_probe_secs,
                    Arc::new(|msg: &str| {
                        tracing::error!("{msg}");
                        std::process::exit(1);
                    }),
                )
            } else {
                None
            };
            match graph_kind {
                lingtai_core::graph::GraphBackendKind::Relational => {}
                lingtai_core::graph::GraphBackendKind::Age => {
                    let age = lingtai_core::graph::AgeGraph::attach(dsn).await?;
                    store.set_edge_sync(Arc::new(age.clone()));
                    let lt = Lingtai::open_with_backend(&data_dir, Arc::new(store))
                        .await
                        .with_context(|| {
                            format!(
                                "open lingtai on postgres store (data dir {})",
                                data_dir.display()
                            )
                        })?;
                    let n = age
                        .rebuild_graph()
                        .await
                        .context("AGE 图谱启动全量重建（M23 rebuild_graph）")?;
                    tracing::info!(edges = n, "AGE graph rebuilt from memory_edges (M23)");
                    lt.set_graph_backend(Arc::new(age));
                    return Ok((Arc::new(lt), kind));
                }
                lingtai_core::graph::GraphBackendKind::Neo4j => {
                    let store = Arc::new(store) as Arc<dyn lingtai_core::backend::StoreBackend>;
                    let neo4j = attach_neo4j(cfg, Arc::clone(&store)).await?;
                    let lt = Lingtai::open_with_backend(&data_dir, store)
                        .await
                        .with_context(|| {
                            format!(
                                "open lingtai on postgres store + neo4j graph (data dir {})",
                                data_dir.display()
                            )
                        })?;
                    mount_neo4j(&lt, neo4j).await?;
                    return Ok((Arc::new(lt), kind));
                }
            }
            Lingtai::open_with_backend(&data_dir, Arc::new(store))
                .await
                .with_context(|| {
                    format!(
                        "open lingtai on postgres store (data dir {})",
                        data_dir.display()
                    )
                })?
        }
    };
    Ok((Arc::new(lt), kind))
}

/// M24（spec §12.20，R-M24-2）：`[storage.graph.neo4j]` 参数齐备性校验 +
/// [`lingtai_core::graph::Neo4jGraph::attach`]（连不上明确报错不静默
/// 回落——attach 面文案点名配置键 + 脱敏 uri）。uri/user/password
/// 三键必填，缺任一指名报错。
async fn attach_neo4j(
    cfg: &ServeConfig,
    store: Arc<dyn lingtai_core::backend::StoreBackend>,
) -> anyhow::Result<lingtai_core::graph::Neo4jGraph> {
    let n = &cfg.storage.graph.neo4j;
    let uri = n.uri.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "graph_backend = \"neo4j\" 但 [storage.graph.neo4j] uri 未配置\
             （R-M24-2：明确报错退出，不静默回落 relational；user/password 同须齐备）"
        )
    })?;
    let user = n.user.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "graph_backend = \"neo4j\" 但 [storage.graph.neo4j] user 未配置\
             （R-M24-2：三键 uri/user/password 须齐备）"
        )
    })?;
    let password = n.password.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "graph_backend = \"neo4j\" 但 [storage.graph.neo4j] password 未配置\
             （R-M24-2：三键 uri/user/password 须齐备）"
        )
    })?;
    lingtai_core::graph::Neo4jGraph::attach(uri, user, password, store).await
}

/// M24：Neo4j 图挂载（open 链 neo4j 分支共用——sqlite/PG 两存储同款）：
/// 启动全量 rebuild（镜像收敛点——上轮镜像落后在此抹平）→ 门面替换图
/// 后端 + 注入边镜像槽（成对，replace_edges 提交后分派）。
async fn mount_neo4j(lt: &Lingtai, neo4j: lingtai_core::graph::Neo4jGraph) -> anyhow::Result<()> {
    let n = neo4j
        .rebuild_graph()
        .await
        .context("Neo4j 图谱启动全量重建（M24 rebuild_graph——镜像收敛点）")?;
    tracing::info!(edges = n, "Neo4j graph rebuilt from memory_edges (M24)");
    let neo4j = Arc::new(neo4j);
    lt.set_graph_backend(Arc::clone(&neo4j) as Arc<dyn lingtai_core::graph::GraphBackend>);
    lt.set_edge_mirror(neo4j);
    Ok(())
}

/// 启动存储能力日志（M3-4）：一行 `storage=<backend> vectors=<引擎>`；
/// postgres 时调度器持有者顺带探 pg_dump 可用性（缺失单次 warn"快照不可
/// 用"——备份循环此后逐轮跳过并记 error，快照产物依赖 pg_dump；api 副本
/// 不跑备份循环，不探不打——M49 收口）。M49（spec §2）：守卫日志行按
/// 角色分派——持锁角色（all/worker）报 advisory lock 已取得（附 role）；
/// api 副本报无守卫读扩容形态一行。
pub fn log_storage_capabilities(kind: StorageKind, role: ServerRole) {
    tracing::info!("{}", storage_capability_line(kind));
    if let StorageKind::Postgres = kind {
        // M20：本函数在 open_lingtai 成功之后调用——PG 分支此时守卫
        // advisory lock 已取得（PgStore::connect 语义），info 一行如实
        // 报告（auth enabled 行同类：能力日志，分支 only，零漂移面
        // 多一行）。M49（spec §2）：仅持锁角色（runs_schedulers）打
        // 守卫行；api 角色走 unguarded connect，改打无守卫行。
        if role.runs_schedulers() {
            tracing::info!("{}", guard_lock_line(role));
        } else {
            tracing::info!(
                role = "api",
                "lingtai-serve api 副本(无守卫无调度器,读扩容形态)"
            );
        }
        // M49：pg_dump 缺失 warn 只对跑备份循环的角色有意义（api 不跑，
        // 不该见此 warn）
        if role.runs_schedulers() && !pg_dump_available() {
            tracing::warn!(
                "快照不可用：pg_dump 不在 PATH（可安装 postgresql 客户端或设 PG_DUMP_BIN 指路；\
                 备份循环将逐轮跳过）"
            );
        }
    }
}

/// 能力日志行（内容单测锁定）。
fn storage_capability_line(kind: StorageKind) -> String {
    format!(
        "storage={} vectors={}",
        match kind {
            StorageKind::Sqlite => "sqlite",
            StorageKind::Postgres => "postgres",
        },
        kind.vectors()
    )
}

/// M20 单写者守卫日志行（内容单测锁定）：PG 分支在 open_lingtai 成功
/// （= 守卫 advisory lock 已取得）后打一行——key 直接消费 core 常量
/// [`lingtai_core::pg::SERVE_GUARD_ADVISORY_KEY`]，与锁实现同源不漂移。
/// M49（spec §2）：附 role——持锁角色 = 调度器持有者（worker/all 可辨）。
fn guard_lock_line(role: ServerRole) -> String {
    format!(
        "advisory lock acquired (key {:#x}, role={})",
        lingtai_core::pg::SERVE_GUARD_ADVISORY_KEY,
        role_name(role)
    )
}

/// pg_dump 可用性探测：`--version` 可跑即视为可用（与 pg.rs `snapshot_to`
/// 的 `PG_DUMP_BIN` 口径一致）。
fn pg_dump_available() -> bool {
    let bin = std::env::var("PG_DUMP_BIN").unwrap_or_else(|_| "pg_dump".to_string());
    std::process::Command::new(bin)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// 查询改写 chat 调用超时（M17）：改写在交互检索关键路径上，缺省 60s
/// （LLM 长响应的 dream 口径）不可接受——超时即 warn 回落原查询，检索
/// 不因改写慢而拖住。
const QUERY_REWRITE_TIMEOUT_SECS: u64 = 10;

/// serve 侧 MCP/REST 缺省 scope（M41，Task 2）：`personal:<[dream]
/// default_user>`——`run()` 组装 `AppState` 时消费（直连 `/mcp` 的
/// `MemServer.default_scope`；REST `/api/memories` 及 upsert-by-source 的
/// scope 回填同源取 `st.mcp.default_scope`），与 encode 落点
/// `scope_of_owner(owner, default_user)` 对齐（R-M18-4 owner 链——改前
/// 硬编码 "personal:default" 即 M31 台账递延的同类错位）。缺省
/// "default" → personal:default（现状零漂移）。
fn dream_default_scope(cfg: &ServeConfig) -> String {
    format!("personal:{}", cfg.dream.default_user)
}

/// serve 侧 direct 面操作者身份（M41，Task 3）：`[dream] default_user`——
/// `run()` 组装 `AppState` 时注入 `DirectBackend.owner`（直连 `/mcp` 的
/// mem_capture transcript owner 位；actor 位不动恒 "agent"）。与
/// [`dream_default_scope`] **同键同源**（单真相：缺省写点
/// `personal:<default_user>` 与 transcript 采集 owner `<default_user>` 必属
/// 同一操作者——配置声明式 trusted-operator，单用户便利不破）；缺省
/// "default" 现状零漂移（M18 起该面无身份传播恒 "default"，跨租户对称性
/// 递延到本任务收口）。
fn dream_owner(cfg: &ServeConfig) -> String {
    cfg.dream.default_user.clone()
}

/// 查询改写接线（M17，`[search] query_rewrite` + `[llm.chat]` 双重闸，
/// 由 [`run`] 在 `set_rrf_k` 之后调用；独立成函数以便矩阵测试）：开关
/// 开且 chat 在场才注入 [`Lingtai::set_query_rewriter`]；chat 缺失单次
/// warn（配置意图未满足，R-M17-3 降级铁则不报错不阻断），chat 在场但
/// 构造失败同款单次 warn。缺省 false = 零注入零漂移。client 超时收紧
/// 到 [`QUERY_REWRITE_TIMEOUT_SECS`]（构造失败含超时 client 建立失败，
/// 同款单次 warn）。
fn wire_query_rewriter(lt: &Lingtai, cfg: &ServeConfig) {
    if cfg.search.query_rewrite {
        match &cfg.llm.chat {
            Some(chat_cfg) => {
                match ChatClient::new(chat_cfg)
                    .and_then(|c| c.with_timeout_secs(QUERY_REWRITE_TIMEOUT_SECS))
                {
                    Ok(c) => lt.set_query_rewriter(Some(c)),
                    Err(e) => tracing::warn!(error = %e, "查询改写关闭：llm.chat 配置无效"),
                }
            }
            None => tracing::warn!(
                "[search] query_rewrite = true 但未配置 [llm.chat]；查询改写关闭（降级铁则）"
            ),
        }
    }
}

/// M49(spec §1)：LINGTAI_ROLE env 覆盖 toml（优先级 env > toml，沿客户端
/// LINGTAI_URL 同序惯例）。非法值明确报错不静默（未知取值拒绝铁则）。
fn apply_role_env_override(cfg: &mut ServeConfig, v: Option<&str>) -> anyhow::Result<()> {
    let Some(v) = v else { return Ok(()) };
    if v.is_empty() {
        return Ok(());
    }
    cfg.server.role = match v {
        "all" => ServerRole::All,
        "api" => ServerRole::Api,
        "worker" => ServerRole::Worker,
        other => anyhow::bail!("LINGTAI_ROLE 取值非法：{other}（合法值 all / api / worker）"),
    };
    Ok(())
}

/// M49(spec §1)：role 字面量（启动日志与报错文案共用）。
pub fn role_name(role: ServerRole) -> &'static str {
    match role {
        ServerRole::All => "all",
        ServerRole::Api => "api",
        ServerRole::Worker => "worker",
    }
}

/// M49(spec §3)：集群角色启动校验（fail-fast，明确报错不静默）。
/// ① role ∈ {api, worker} 仅支持 PG（sqlite 文件多进程共享锁竞争，
///    守卫不覆盖；单机保持缺省 role = "all" 即现状）；
/// ② role = api 禁 tantivy 逃生舱（本地文件索引多副本读写都漂移），
///    worker 单例本地索引 = 现行为合法。
fn validate_cluster_role(
    cfg: &ServeConfig,
    bm25: Option<lingtai_core::pg::Bm25Backend>,
) -> anyhow::Result<()> {
    use lingtai_core::pg::Bm25Backend;
    if cfg.server.role != ServerRole::All {
        anyhow::ensure!(
            cfg.storage.backend == "postgres",
            "server.role = \"{}\" 仅支持 storage.backend = \"postgres\"\
             (sqlite 文件多进程共享会锁竞争，单写者守卫不覆盖 sqlite;\
             单机部署请保持缺省 role = \"all\")",
            role_name(cfg.server.role),
        );
    }
    if cfg.server.role == ServerRole::Api {
        if let Some(Bm25Backend::Tantivy) = bm25 {
            anyhow::bail!(
                "server.role = \"api\" 与 bm25_backend = \"tantivy\" 互斥\
                 (本地文件索引多副本读写都漂移)——api 副本请用 pg_search\
                 (paradedb 镜像 / deb+rpm+pkg + preload,见 deployment §2);\
                 托管 PG 无法 preload 的 tantivy 逃生舱场景无读扩容能力,\
                 保持单实例 role = \"all\""
            );
        }
    }
    Ok(())
}

/// 启动服务：按 `[storage]` 工厂开门面（缺省 sqlite / postgres 显式，
/// M3-4）→ 组装 router → `axum::serve`；后台 `tokio::spawn` 备份循环与
/// dream 调度器（未配置 llm.chat 时 LLM 五级单次 warn 后跳过、衰减级
/// 照常运行）。
/// 优雅退出（M4-C1）：SIGINT/SIGTERM → 停止接入新请求、在途请求排空
/// （`SHUTDOWN_DRAIN_SECS` 超时后放弃等待强退——runtime 收尾切断连接）；
/// 排空完成或超时后 `run` 返回，进程以退出码 0 结束。排空期内第二个
/// SIGINT/SIGTERM → warn + 立即退出（M6-B3，见 [`shutdown_sequence`]
/// ——冻结验收脚本只发一次信号，不受影响）。
pub async fn run(mut cfg: ServeConfig) -> anyhow::Result<()> {
    apply_role_env_override(&mut cfg, std::env::var("LINGTAI_ROLE").ok().as_deref())?;
    if cfg.backup.strategy != "snapshot" {
        tracing::warn!(
            strategy = %cfg.backup.strategy,
            "unknown backup strategy; M1 supports only \"snapshot\""
        );
    }
    log_llm_capabilities(&cfg);
    let (lt, kind) = open_lingtai(&cfg).await?;
    // M49（spec §2）：守卫日志行按角色分派（api 无守卫行）
    log_storage_capabilities(kind, cfg.server.role);
    // Token 鉴权（M8-T1 / M15）：开 → 能力日志一行（info）；关 → 不打
    // （现状兼容）；空串 = 配置错误，明确报错退出；[auth] 段出现（M15 已
    // 移除）→ 报错附迁移指引；开启态 = bootstrap 超管 + users 表双源
    let identities = effective_auth_identities(&cfg, &lt).await?;
    // SEC-2（M54 Task 3）：无鉴权 + 非 loopback bind → 启动 warn 一行
    //（内网信任期定位说明 + 指路配置键与部署文档）。挂在 identities
    // 装配之后、listener bind 之前：配置级警告（与上方「auth enabled」
    // 能力日志同一装配面），bind 后续失败也能让运维看到该配置形态的
    // 安全提示。缺省 bind 0.0.0.0 + 无鉴权会警——这是 SEC-2 的有意
    // 行为（spec §5：全网卡无鉴权本就该警），不属漂移。
    if warn_open_bind(cfg.server.auth_token.as_deref(), &cfg.server.bind) {
        tracing::warn!(
            bind = %cfg.server.bind,
            "无鉴权且监听非回环地址：任何可达本机网络者均可读写全部记忆。\
             无鉴权形态按内网信任期定位（仅在可信内网使用）；如需暴露给\
             不可信网络，请配置 [server] auth_token（openssl rand -hex 32）\
             或将 bind 改为回环地址，详见 docs/deployment.md"
        );
    }
    // 写入门禁（M12，spec §12.8-3）：条目解析失败的配置错误启动明确报错；
    // 空门 = 现状直通（零漂移），不开日志
    let governance = governance::GovernanceGate::build(&cfg.governance)?;
    if !cfg.governance.require_approval.is_empty() {
        tracing::info!(
            patterns = ?cfg.governance.require_approval,
            "governance require_approval enabled: gated new writes land pending for review"
        );
    }
    // 向量召回 / 精排（M2-9）：按配置注入门面。降级铁则：段缺失=能力关闭；
    // 配置非法（如坏 URL）按能力关闭处理（单次 warn，不阻断启动）。
    if let Some(c) = &cfg.llm.embedding {
        match Embedder::new(c) {
            Ok(e) => lt.set_embedder(Some(e)),
            Err(e) => tracing::warn!(error = %e, "向量召回关闭：llm.embedding 配置无效"),
        }
    }
    if let Some(c) = &cfg.llm.reranker {
        match Reranker::new(c) {
            Ok(r) => lt.set_reranker(Some(r)),
            Err(e) => tracing::warn!(error = %e, "精排关闭：llm.reranker 配置无效"),
        }
    }
    // 检索加权（M5-T1）：无条件注入（M12 校准落定缺省 0.1/0/τ30，
    // spec §12.8-1——[search] 显式给键即改；全 0 时能力日志一行说明）
    let weights = cfg.search.weights();
    lt.set_search_weights(weights);
    // type 路由权重（M36，spec §A3，[search.type_weights]）：缺省 None =
    // identity 全 1（检索行为逐字节零漂移——M12 教训：读数出来前不动
    // 生产缺省，评测臂经 LINGTAI_EVAL_EXTRA_TOML 显式开）。权重作用于
    // 混合排序段（rerank 前——精排窗按加权序取，精排语义相关性不被
    // type 扭曲）；explain 因子分解含 type 项（M40 起 `HitExplain.type_w`
    // 两路同做——hybrid/降级路 attach 与分数乘同源，identity 时键不出现）
    let type_weights = cfg.search.type_weights();
    lt.set_type_weights(type_weights);
    if !type_weights.is_identity() {
        tracing::info!(
            episodic = type_weights.episodic,
            semantic = type_weights.semantic,
            procedural = type_weights.procedural,
            feedback = type_weights.feedback,
            user = type_weights.user,
            "search type routing enabled (M36): fused scores scaled per memory type before rerank"
        );
    }
    // RRF 融合常数（M12，[search] rrf_k）：缺省 60，注入覆盖（eval 扫参通路）
    lt.set_rrf_k(cfg.search.rrf_k());
    // RRF 两路权重（M27 W2，[search] bm25/vec_road_weight）：缺省
    // (1.0, 1.0) = 等权 RRF 现状零漂移；负值钳 0 = 该路零贡献（条目
    // 仍入池分恒 0）；NaN 启动校验拦截（eval A/B 扫参校准通路）
    lt.set_road_weights(cfg.search.bm25_road_weight, cfg.search.vec_road_weight);
    lt.set_rerank_top(cfg.search.rerank_top());
    // 精排文本上下文（M27 W6，[search] rerank_context）：缺省 plain =
    // 精排文本恒等嵌入文本（现状零漂移）；meta 追加事件日期与 tags
    // （M35 起日期 = lt:t: 指针回溯 transcript at；eval A/B 校准通路）
    lt.set_rerank_meta(cfg.search.rerank_meta());
    // 改写双路（M27 W3，[search] query_rewrite_roads）：缺省 bm25 =
    // 向量路吃原查询（M17 现状零漂移）；both 时向量路同吃改写产物
    lt.set_rewrite_both(cfg.search.rewrite_both());
    // 召回窗（M27 W1，[search] hybrid_recall）：缺省 30 = 现状零漂移
    //（A 组实证扩窗双臂负收益，收编为可配键）；0 钳 1
    lt.set_hybrid_recall(cfg.search.hybrid_recall());
    // transcripts 段检索通道（M91 T3，[search] transcript_enabled /
    // session_weight / transcript_top_k / transcript_budget_tokens 四键 +
    // T5 adjacent_w）：缺省关 = transcript_search 恒空返回（REST/MCP
    // 面零新键——零漂移铁则）；开启后段混合通道（BM25+向量 RRF + 会话级
    // 两级重排 + token 预算尾裁）就绪，T4 包络面消费。session_weight
    // 负/NaN 与 top_k 0 的钳制在 core setter 单点（与 road_weights 的
    // 「serve 校验 NaN / core 面钳」分工一致，不设专项启动校验）。
    lt.set_transcript_enabled(cfg.search.transcript_enabled);
    lt.set_session_weight(cfg.search.session_weight);
    lt.set_transcript_top_k(cfg.search.transcript_top_k);
    lt.set_transcript_budget_tokens(cfg.search.transcript_budget_tokens);
    // 邻段扩展（M91 T5，[search] adjacent_w）：缺省 0 = 不扩（core setter
    // 直通——usize 无非法值域）
    lt.set_adjacent_w(cfg.search.adjacent_w);
    // 渲染模式（M91 T8c，[search] transcript_render，R-M91-15）：缺省
    // full = 现行三件套渲染零漂移；plain = 裸 snippet 三剥（消融跑数
    // 分离渲染增益——枚举无非法值域，setter 直通）
    lt.set_transcript_render(cfg.search.transcript_render);
    if cfg.search.transcript_enabled {
        tracing::info!(
            top_k = cfg.search.transcript_top_k,
            budget_tokens = cfg.search.transcript_budget_tokens,
            session_weight = cfg.search.session_weight,
            adjacent_w = cfg.search.adjacent_w,
            render = ?cfg.search.transcript_render,
            "transcript search channel enabled (M91): hybrid segment search with session-level rerank"
        );
    }
    // M21 检索图路已废弃（R-GRAPH-AB，2026-11-25：A/B 判负 MRR -19.4%
    // 且与权重无关；spec §12.17/12.18 废止）——[search] graph_weight /
    // edge_weight_floor 两键随之移除（曾配该两键的部署重启时 TOML 将
    // 报 unknown key，按报错文案删除即可）。
    // RRF 两路权重（M27 W2）：NaN 属配置错误，启动明确报错（负值不拦——
    // 钳 0 = 该路零贡献，语义明确）
    validate_search_road_weights(&cfg)?;
    // MMR 多样性选择（M44 T1，[search] mmr_lambda）：缺省 0 = 关闭
    //（检索路径逐字节零漂移）；> 0 时 hybrid 管线在截断前对加权窗做
    // MMR 选择（cross-topic 第二主题不再被同簇挤出 top-N）；<0 / >1 /
    // NaN 启动校验明确报错（配置错误不得静默铁则）
    validate_search_mmr_lambda(&cfg)?;
    lt.set_mmr_lambda(cfg.search.mmr_lambda());
    if cfg.search.mmr_lambda() > 0.0 {
        tracing::info!(
            mmr_lambda = cfg.search.mmr_lambda(),
            "search MMR diversity enabled (M44): weighted window re-selected by maximal marginal relevance before truncation"
        );
    }
    // 实体图谱查询面（M47 T3，spec 2026-11-24）：`[dream.entity_graph]`
    // 的消费侧注入（enabled 门 + hops——与产图侧 T2 同键同源，钳后
    // 形态经 [`DreamCfg::entity_graph_hops`]）。REST `/api/search` 与
    // MCP mem_search 两面同读门面槽 [`Lingtai::set_entity_graph_query`]
    // （配置单点，不各自持副本）；缺省关 = graph_hits 键恒不出现
    // （两 wire 零漂移）。
    lt.set_entity_graph_query(
        cfg.dream.entity_graph.enabled,
        cfg.dream.entity_graph_hops(),
    );
    if cfg.dream.entity_graph.enabled {
        tracing::info!(
            hops = cfg.dream.entity_graph_hops(),
            "entity graph hits enabled (M47): entity-anchored searches append graph_hits block (independent context, no fusion/rerank)"
        );
    }
    // 查询改写（M17，[search] query_rewrite）：双重闸——开关开且 [llm.chat]
    // 在场才注入；chat 缺失单次 warn（配置意图未满足，能力关闭不报错）。
    wire_query_rewriter(&lt, &cfg);
    // M14（spec §12.10-4）：Rewrite 软失效联动开关注入 core 门面——capture
    // 两面（REST /api/capture 与 MCP mem_capture 直连）同经
    // Lingtai::capture_transcript 消费；缺省 true（零注入即缺省开）
    lt.set_invalidate_on_rewrite(cfg.dream.invalidate_on_rewrite);
    if !cfg.dream.invalidate_on_rewrite {
        tracing::info!(
            "M14 rewrite soft-invalidation disabled ([dream] invalidate_on_rewrite = false): \
             Rewrite re-captures classify but do not invalidate session memories"
        );
    }
    // 晋升级三浮点键（M44，[dream] promote_confidence_floor /
    // generalize_confidence_floor / promote_dedup_sim）：NaN 启动校验拦截
    //（配置错误不得静默）；越界由消费点钳 [0,1]（dream_sched 启动捕获经
    // [`DreamCfg::promote_floors`]）
    validate_dream_promote_floats(&cfg)?;
    if weights.all_disabled() {
        tracing::warn!("[search] 加权全 0：recency/confidence 因子关闭（原始 RRF/BM25 序）");
    } else {
        tracing::info!(
            recency_weight = weights.recency_weight,
            confidence_weight = weights.confidence_weight,
            recency_tau_days = weights.recency_tau_days,
            rrf_k = cfg.search.rrf_k(),
            "search weighting enabled (M5-T1)"
        );
    }
    // M41（Task 2）：缺省落点接 [dream] default_user（dream_default_scope
    // ——直连 /mcp 与 REST /api/memories 回填同源，与 encode 落点对齐；
    // 缺省 "default" → personal:default 现状零漂移）
    let default_scope = dream_default_scope(&cfg);
    // M41（Task 3）：direct 面操作者身份——mem_capture 的 transcript
    // owner 接同键 [dream] default_user（与 default_scope 同源单真相：
    // 写点 personal:<default_user> 与采集 owner=<default_user> 必属
    // 同一操作者）；actor 位不动（恒 "agent"）。缺省 "default" 现状
    // 零漂移（M18 起该面恒 "default"）。M42 起构造走
    // DirectBackend::new 显式全参（终审 F-3 构造收口）；auto_review 从
    // [governance] auto_approve 配置构建（缺省 None = 关零漂移）。
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(&lt),
        default_scope.clone(),
        dream_owner(&cfg),
        crate::governance::auto_review_policy(&cfg.governance),
    ));
    // M50 Task 3：[auth.ldap] 验证器装配——配置已过 validate_ldap 六条
    //（effective_auth_identities 于上方先行，未过即启动报错），这里
    // 构造生产 ldap3 验证器挂 AppState（Task 4 认证管道消费；测试经
    // ldap_verifier 字段注入 Mock）。未配段 = 双 None，现状零漂移。
    let (ldap_cfg, ldap_verifier) = match cfg.auth.as_ref().and_then(|a| a.ldap.as_ref()) {
        Some(ldap) => (
            Some(ldap.clone()),
            Some(Arc::new(ldap::Ldap3Verifier::new(ldap)?) as Arc<dyn ldap::LdapVerifier>),
        ),
        None => (None, None),
    };
    // M50 Task 4：ldap 已配置 → 身份表开 login 免鉴权放行位（中间件
    // 据此放行 POST /api/auth/login 与 POST /login；未配置恒关——
    // /api/auth/login 中间件面 404，零漂移）。管道本体在 login.rs。
    let identities = match (identities, ldap_cfg.is_some()) {
        (Some(ids), true) => Some(ids.with_ldap_login()),
        (ids, _) => ids,
    };
    // M54 Task 3（SEC-3）：[server] cookie_secure = true → 登录 cookie
    // 追加 `; Secure`（`?token=` 换发流与 `/login` 表单流同吃——单一
    // choke point `auth::set_auth_cookie`，配置随身份表走）。缺省
    // false = cookie 串逐字节不变（零漂移）。
    let identities = identities.map(|ids| ids.with_cookie_secure(cfg.server.cookie_secure));
    // M68（T-7）：[server] rate_limit_per_min > 0 → 构造 per-user 固定窗
    // 限流器挂 AppState（api /api/* 与 /mcp 两面中间件消费）；缺省 0 =
    // None——两面都不挂层，零头零行为（零漂移铁则，R-M68-3）
    let rate_limiter = (cfg.server.rate_limit_per_min > 0).then(|| {
        tracing::info!(
            per_min = cfg.server.rate_limit_per_min,
            "rate limit enabled (per-user fixed window)"
        );
        Arc::new(rate_limit::RateLimiter::new(cfg.server.rate_limit_per_min))
    });
    // M73 Task 2：[auth.oauth] 在场 → OAuthState 运行态挂 AppState（端点
    // 组装在 build_router_with_identities 按 oauth 在场性并入）。身份表
    // 经 clone 后 Arc 化共享：AuthIdentities 是浅 Clone（store/Lingtai
    // 与 bootstrap 表随 clone 共享），authorize 的登录态判别与 auth_mw
    // 挂载实例行为等价；此处取终态（with_ldap_login/with_cookie_secure
    // 之后的 shaping 全量同源）。鉴权关闭 + oauth 在场的组合已在
    // effective_auth_identities 明确报错——这里 identities 必在场。
    let oauth_state = cfg
        .auth
        .as_ref()
        .and_then(|a| a.oauth.as_ref())
        .map(|oauth_cfg| {
            tracing::info!(
                token_ttl_secs = oauth_cfg.token_ttl_secs,
                "oauth AS enabled (M73): well-known x2 + /oauth/register + /oauth/authorize + /oauth/token mounted"
            );
            Arc::new(oauth::OAuthState::new(
                oauth_cfg.clone(),
                Arc::new(
                    identities
                        .clone()
                        .expect("鉴权关闭 + oauth 在场已在装配序报错"),
                ),
            ))
        });
    let state = AppState {
        lt,
        governance,
        l0: l0::GenState::build(&cfg.r#gen, &cfg.llm),
        mcp: MemServer {
            backend,
            default_scope,
            skills_supply: cfg.mcp.skills_supply,
        },
        ldap: ldap_cfg,
        ldap_verifier,
        rate_limiter,
        oauth: oauth_state,
    };
    // M49(spec §1)：三调度器归调度器持有者(all/worker)；api 副本零后台
    // 任务(真·无状态,dream/ingest/backup 全收口 worker)
    if cfg.server.role.runs_schedulers() {
        dream_sched::spawn_dream_scheduler(state.clone(), &cfg);
        ingest_sched::spawn_ingest_scheduler(state.clone(), &cfg);
        // M64：webhook 投递调度器同块（订阅动态增删——恒 spawn，零订阅
        // tick 首查短路，R-M64-7）
        webhook_sched::spawn_webhook_scheduler(state.clone(), &cfg);
        // M83：transcripts 保留清理调度器同块（retention_days=0 在
        // spawn 内自短路；硬默认 30 天生效，R-M83-1）
        retention_sched::spawn_retention_scheduler(state.clone(), &cfg.transcripts);
        // M96：prospective 到期触发扫描调度器同块（scan_secs=0 在
        // spawn 内自短路；缺省 60 开——无到期行零事件零日志）
        due_sched::spawn_due_scheduler(state.clone(), &cfg.prospective);
        // backup 循环同归本块：lt clone 只在跑调度器时发生（api 路径不
        // clone）——spawn 必须在 state 移入 build_router 之前，故从原
        // listener bind 之后上移至此。
        tokio::spawn(backup::backup_loop(
            Arc::clone(&state.lt),
            cfg.backup.interval_secs,
            cfg.backup.keep,
        ));
    }
    let app = build_router_with_identities(state, identities);

    let listener = tokio::net::TcpListener::bind(&cfg.server.bind)
        .await
        .with_context(|| format!("bind {}", cfg.server.bind))?;
    tracing::info!(
        addr = %cfg.server.bind,
        data_dir = %cfg.storage.data_dir,
        role = role_name(cfg.server.role),
        "lingtai-serve listening (REST /api, UI /, MCP /mcp)"
    );
    // 启动提示（M4-C1）：优雅退出语义一行（-l info 起可见）
    tracing::info!(
        drain_secs = SHUTDOWN_DRAIN_SECS,
        "graceful shutdown armed: SIGINT/SIGTERM 停止接入新请求，在途请求排空（超时强退）；\
         排空期内第二信号立即退出"
    );
    // 优雅退出接线（M4-C1 + M6-B3）：信号经 watch 广播给两方——axum 的
    // graceful shutdown 触发器（停 accept、排空在途）与 run() 自己的
    // 排空窗口计时。**超时只罩信号后的排空段**，不罩正常服务期（首版
    // 误把 timeout 套在整个 serve future 上：无信号也会在 10s 处被当
    // 排空超时强退——验收脚本段 C 的 serve 活不到断言就死，已修）。
    // 排空期内第二个信号 → warn 一句 + 立即退出（M6-B3）。
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(shutdown_sequence(shutdown_tx));
    let shutdown_seen = shutdown_rx.clone();
    // axum 的 WithGracefulShutdown 是 IntoFuture：先转 Future 再 pin，
    // 才能在 select 与排空超时两处以 &mut 复用同一 future
    let mut server = std::pin::pin!(
        axum::serve(listener, app)
            .with_graceful_shutdown(flag_when(shutdown_rx))
            .into_future()
    );
    let drained = tokio::select! {
        // serve 自行结束（未收信号：listener 报错等罕见路径）
        res = &mut server => Some(res),
        // 信号到达 → 排空窗口开始
        _ = flag_when(shutdown_seen) => None,
    };
    match drained {
        Some(res) => res.context("axum serve")?,
        None => {
            let drain = std::time::Duration::from_secs(SHUTDOWN_DRAIN_SECS);
            match tokio::time::timeout(drain, &mut server).await {
                Ok(res) => res.context("axum serve")?,
                Err(_) => tracing::warn!(
                    drain_secs = SHUTDOWN_DRAIN_SECS,
                    "graceful shutdown 超时：在途请求未排空，强制退出（连接被切断）"
                ),
            }
        }
    }
    tracing::info!("lingtai-serve stopped");
    Ok(())
}

/// 优雅退出窗口（M4-C1）：SIGINT/SIGTERM 后在途请求的排空时限——超时即
/// 放弃等待（在途连接被 runtime 收尾切断），防单条悬挂请求拖死停机。
const SHUTDOWN_DRAIN_SECS: u64 = 10;

/// watch 置位（true）即 resolve；供 graceful-shutdown 触发器与排空计时
/// 两方共享同一信号事件（各持一个 clone）。
async fn flag_when(mut rx: tokio::sync::watch::Receiver<bool>) {
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

/// 信号两段接线（M4-C1 + M6-B3）：首个 SIGINT/SIGTERM → watch 置位
/// （axum 停 accept + run() 开始排空计时，在途请求继续服务至完成）；
/// **排空期内第二个** SIGINT/SIGTERM → warn 一句 + 立即退出——第二击
/// = 操作者不愿再等排空。退出码 0（与排空超时强退同口径，"停止"语义
/// 统一，systemd/脚本的成功判定不受影响）。同一对已注册信号流贯穿
/// 两段等待，无重装丢号窗口。
///
/// Windows 移植（M90 dry-run 首跑发现，R-M90-T5）：无 unix 信号流，
/// 以 `tokio::signal::ctrl_c`（Ctrl+C；Ctrl+Break 未接——保持系统缺省
/// 强杀，类比 unix 侧不接 SIGQUIT）等价两段口径——首击置 watch 排空、
/// 排空期第二击立即退出；unix 路径代码生成零漂移。
async fn shutdown_sequence(shutdown_tx: tokio::sync::watch::Sender<bool>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigint = signal(SignalKind::interrupt()).expect("install SIGINT handler");
        let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = sigint.recv() => tracing::info!("received SIGINT, draining in-flight requests"),
            _ = sigterm.recv() => tracing::info!("received SIGTERM, draining in-flight requests"),
        }
        let _ = shutdown_tx.send(true);
        tokio::select! {
            _ = sigint.recv() => {}
            _ = sigterm.recv() => {}
        }
        tracing::warn!(
            "second SIGINT/SIGTERM during drain; exiting immediately (in-flight connections cut)"
        );
        std::process::exit(0);
    }
    #[cfg(windows)]
    {
        use tokio::signal::ctrl_c;
        if ctrl_c().await.is_ok() {
            tracing::info!("received Ctrl+C, draining in-flight requests");
        } else {
            // 安装失败（Err）实际路径：跳过首击日志直接走二段等价退出——
            // 补响亮度，控制流不变（审查 Minor-3）。
            tracing::error!("ctrl_c handler install failed; drain signaling degraded");
        }
        let _ = shutdown_tx.send(true);
        let _ = ctrl_c().await;
        tracing::warn!(
            "second Ctrl+C during drain; exiting immediately (in-flight connections cut)"
        );
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_core::llm::EmbedCfg;
    use lingtai_core::model::{MemoryStatus, MemoryType, NewMemory};

    fn cfg_with_data_dir(dir: &std::path::Path) -> ServeConfig {
        let mut cfg = ServeConfig::default();
        cfg.storage.data_dir = dir.display().to_string();
        cfg
    }

    fn parse_cfg(toml: &str) -> ServeConfig {
        toml::from_str(toml).unwrap()
    }

    // ---- M83：[transcripts] 保留策略配置面 ----

    /// （M83，R-M83-1 硬默认）段缺失 = 30 天生效（用户裁定——业界锚点
    /// Claude Code cleanupPeriodDays 同款）；显式 0 = 关闭；interval 钳
    /// 制在调度器（≥60）。
    #[test]
    fn transcripts_cfg_hard_default_and_overrides() {
        let d = TranscriptsCfg::default();
        assert_eq!(d.retention_days, 30, "缺省 30 天硬默认（R-M83-1）");
        assert_eq!(d.interval_secs, 3600);
        // 整段缺失 = 缺省值（serde(default)）
        let c = parse_cfg("");
        assert_eq!(c.transcripts, d);
        // 显式关闭
        let c = parse_cfg("[transcripts]\nretention_days = 0\n");
        assert_eq!(c.transcripts.retention_days, 0);
        // 显式覆盖
        let c = parse_cfg("[transcripts]\nretention_days = 90\ninterval_secs = 120\n");
        assert_eq!(
            (c.transcripts.retention_days, c.transcripts.interval_secs),
            (90, 120)
        );
    }

    // ---- M96：[prospective] 到期触发扫描配置面 ----

    /// M96 T3：[prospective] scan_secs 缺省 60 开（无行零事件=事实零漂移，
    /// 「写入即生效」产品直觉——dream 调度器缺省开先例）；0=显式关闭。
    #[test]
    fn config_prospective_scan_secs_default_and_override() {
        assert_eq!(
            ServeConfig::default().prospective.scan_secs,
            60,
            "缺省 60 开"
        );
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.prospective.scan_secs, 60, "段缺失 → 缺省");
        let cfg = parse_cfg("[prospective]\nscan_secs = 0\n");
        assert_eq!(cfg.prospective.scan_secs, 0, "0 = 关");
        let cfg = parse_cfg("[prospective]\nscan_secs = 300\n");
        assert_eq!(cfg.prospective.scan_secs, 300);
    }

    // ---- 配置面：backend 三态 + [storage.postgres] + [llm.embedding] dims ----

    /// 三态其一：缺省 sqlite（R-M3-1）——不写 backend 键时 sqlite，M1 零配置
    /// 行为与生效键集都不动。
    #[test]
    fn config_backend_defaults_to_sqlite() {
        assert_eq!(ServeConfig::default().storage.backend, "sqlite");
        let cfg = parse_cfg("[storage]\ndata_dir = \"/tmp/x\"\n");
        assert_eq!(cfg.storage.backend, "sqlite");
        assert_eq!(cfg.storage.postgres, PostgresCfg::default());
        assert_eq!(cfg.storage.data_dir, "/tmp/x");
    }

    /// 三态其二：postgres + dsn（+ max_pool）完整解析。
    #[test]
    fn config_backend_postgres_parses() {
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\ndata_dir = \"./data\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\nmax_pool = 3\n",
        );
        assert_eq!(cfg.storage.backend, "postgres");
        assert_eq!(
            cfg.storage.postgres.dsn.as_deref(),
            Some("postgresql://u:p@h:5432/lingtai")
        );
        assert_eq!(cfg.storage.postgres.max_pool, 3);
        // M16：bm25_backend 未给键取缺省 "pg_search"（PG 形态 BM25 内置）
        assert_eq!(cfg.storage.postgres.bm25_backend, "pg_search");
    }

    /// M41（Task 2）：serve 侧缺省落点接 `[dream] default_user`——直连
    /// `/mcp`（`AppState.mcp.default_scope`，REST `/api/memories` 的 scope
    /// 回填同源消费本值）与 encode 落点 `personal:<default_user>` 对齐
    ///（R-M18-4 owner 链）。缺省 "default" → personal:default（M41 前现状
    /// 逐字节零漂移）。改内建缺省需同步 mcp `DirectBackend::with_defaults`
    /// 的同值镜像（M42 构造单点，两侧漂移即缺省部署错位）。
    #[test]
    fn default_scope_follows_dream_default_user() {
        // 缺省形态锁
        assert_eq!(
            dream_default_scope(&ServeConfig::default()),
            "personal:default"
        );
        // default_user="accept" 部署：缺省写点随 encode 落点走 personal:accept
        let cfg = parse_cfg("[dream]\ndefault_user = \"accept\"\n");
        assert_eq!(dream_default_scope(&cfg), "personal:accept");
    }

    /// M41（Task 3）：direct 面操作者身份同键同源——`dream_owner` 与
    /// [`dream_default_scope`] 均派生 `[dream] default_user`（写点与采集
    /// owner 同一操作者）；缺省 "default" 现状零漂移（M18 起该面恒
    /// "default"），accept 部署 owner=accept（跨租户对称性）。改内建缺省
    /// 需同步 mcp `DirectBackend::with_defaults` 的同值镜像（M42 构造
    /// 单点，两侧漂移即缺省部署错位）。
    #[test]
    fn dream_owner_follows_dream_default_user() {
        // 缺省形态锁
        assert_eq!(dream_owner(&ServeConfig::default()), "default");
        // default_user="accept" 部署：direct 面 mem_capture 的 owner 位
        let cfg = parse_cfg("[dream]\ndefault_user = \"accept\"\n");
        assert_eq!(dream_owner(&cfg), "accept");
    }

    /// M16（spec §12.12-5）：`[storage.postgres] bm25_backend`——缺省
    /// `pg_search` / 显式 `tantivy`（逃生舱）/ 未知值启动报错（工厂面，
    /// serve 与 cli serve 两入口同源经 [`open_lingtai`] 收口——不碰 PG
    /// 即可断言：解析先于连接）。
    #[test]
    fn config_postgres_bm25_backend_values() {
        // 缺省：pg_search
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n",
        );
        assert_eq!(cfg.storage.postgres.bm25_backend, "pg_search");
        // 显式逃生舱
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n\
             bm25_backend = \"tantivy\"\n",
        );
        assert_eq!(cfg.storage.postgres.bm25_backend, "tantivy");
        // 归一面：Bm25Backend::parse（工厂消费的同一收口）
        assert_eq!(
            lingtai_core::pg::Bm25Backend::parse(&cfg.storage.postgres.bm25_backend).unwrap(),
            lingtai_core::pg::Bm25Backend::Tantivy
        );
    }

    /// M25（spec §12.21）：`[storage.postgres] guard_probe_secs`——缺省
    /// 30（守卫连接 split-brain 探活**缺省开启**，语义修订）/ 显式 0
    /// （关闭逃生舱，回 M20 行为）/ 显式值解析。
    #[test]
    fn config_postgres_guard_probe_secs_values() {
        // 缺省 30：未给键（含 PostgresCfg::default）
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n",
        );
        assert_eq!(cfg.storage.postgres.guard_probe_secs, 30);
        assert_eq!(PostgresCfg::default().guard_probe_secs, 30);
        // 显式 0 = 逃生舱关闭
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n\
             guard_probe_secs = 0\n",
        );
        assert_eq!(cfg.storage.postgres.guard_probe_secs, 0);
        // 显式自定义周期
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n\
             guard_probe_secs = 15\n",
        );
        assert_eq!(cfg.storage.postgres.guard_probe_secs, 15);
    }

    // —— M49(spec §1)：role 三值 + env 覆盖 ——

    /// 缺省 all 零漂移：不带 role 键的 TOML 解析为 All。
    #[test]
    fn server_role_defaults_to_all() {
        let cfg: ServeConfig = toml::from_str("").unwrap();
        assert_eq!(cfg.server.role, ServerRole::All);
    }

    /// 三值解析（lowercase serde）。
    #[test]
    fn server_role_parses_three_values() {
        for (s, r) in [
            ("all", ServerRole::All),
            ("api", ServerRole::Api),
            ("worker", ServerRole::Worker),
        ] {
            let cfg: ServeConfig = toml::from_str(&format!("[server]\nrole = \"{s}\"\n")).unwrap();
            assert_eq!(cfg.server.role, r);
        }
    }

    /// 未知取值 serde 层直接拒绝（沿 RerankContext 先例，不静默回退）。
    #[test]
    fn server_role_unknown_rejected() {
        let r: Result<ServeConfig, _> = toml::from_str("[server]\nrole = \"standby\"\n");
        assert!(r.is_err());
    }

    /// 调度器归属：all/worker 持调度，api 不持。
    #[test]
    fn server_role_runs_schedulers_matrix() {
        assert!(ServerRole::All.runs_schedulers());
        assert!(ServerRole::Worker.runs_schedulers());
        assert!(!ServerRole::Api.runs_schedulers());
    }

    /// env 覆盖优先级 env > toml（spec §1）；非法值明确报错；None/空串不覆盖。
    #[test]
    fn apply_role_env_override_matrix() {
        let mut cfg = ServeConfig::default();
        apply_role_env_override(&mut cfg, Some("api")).unwrap();
        assert_eq!(cfg.server.role, ServerRole::Api);
        // env > toml：toml 已写 worker，env api 覆盖之
        let mut cfg: ServeConfig = toml::from_str("[server]\nrole = \"worker\"\n").unwrap();
        apply_role_env_override(&mut cfg, Some("api")).unwrap();
        assert_eq!(cfg.server.role, ServerRole::Api);
        // None / 空串：不覆盖
        let mut cfg: ServeConfig = toml::from_str("[server]\nrole = \"worker\"\n").unwrap();
        apply_role_env_override(&mut cfg, None).unwrap();
        apply_role_env_override(&mut cfg, Some("")).unwrap();
        assert_eq!(cfg.server.role, ServerRole::Worker);
        // 非法值
        let mut cfg = ServeConfig::default();
        assert!(apply_role_env_override(&mut cfg, Some("nope")).is_err());
    }

    /// M49(spec §3)：集群角色仅 PG；api 禁 tantivy(本地索引多副本漂移)。
    #[test]
    fn validate_cluster_role_rejects_sqlite_cluster_roles() {
        for role in ["api", "worker"] {
            let cfg: ServeConfig = toml::from_str(&format!(
                "[server]\nrole = \"{role}\"\n[storage]\nbackend = \"sqlite\"\n"
            ))
            .unwrap();
            let err = validate_cluster_role(&cfg, None).unwrap_err();
            assert!(err.to_string().contains("仅支持"), "文案应明示仅 PG:{err}");
        }
        // all + sqlite:合法(现状)
        let cfg: ServeConfig = toml::from_str("[storage]\nbackend = \"sqlite\"\n").unwrap();
        assert!(validate_cluster_role(&cfg, None).is_ok());
    }

    #[test]
    fn validate_cluster_role_rejects_api_tantivy() {
        let cfg: ServeConfig = toml::from_str(
            "[server]\nrole = \"api\"\n[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://x/y\"\nbm25_backend = \"tantivy\"\n",
        )
        .unwrap();
        let bm25 = lingtai_core::pg::Bm25Backend::parse("tantivy").unwrap();
        let err = validate_cluster_role(&cfg, Some(bm25)).unwrap_err();
        assert!(
            err.to_string().contains("pg_search"),
            "文案应指路 pg_search:{err}"
        );
        // worker + tantivy:合法(单例本地索引 = 现行为)
        let cfg: ServeConfig = toml::from_str(
            "[server]\nrole = \"worker\"\n[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://x/y\"\nbm25_backend = \"tantivy\"\n",
        )
        .unwrap();
        assert!(validate_cluster_role(&cfg, Some(bm25)).is_ok());
    }

    /// 未知 bm25_backend → 工厂启动报错（不静默回退；dsn 给假值即可——
    /// 解析先于连接，无网络触碰）。
    #[tokio::test]
    async fn factory_postgres_unknown_bm25_backend_errors_clearly() {
        let mut cfg = ServeConfig::default();
        cfg.storage.backend = "postgres".into();
        cfg.storage.postgres.dsn = Some("postgresql://u:p@127.0.0.1:1/lingtai".into());
        cfg.storage.postgres.bm25_backend = "lucene".into();
        let err = match open_lingtai(&cfg).await {
            Ok(_) => panic!("未知 bm25_backend 必须报错，不得回退缺省"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("bm25_backend") && msg.contains("lucene"),
            "错误应指明键与原值：{msg}"
        );
        assert!(
            msg.contains("pg_search") && msg.contains("tantivy"),
            "错误应列出可选值：{msg}"
        );
    }

    /// `[llm.embedding] dims`（R-M3-6）：可选，缺省 None（工厂取后端缺省）。
    #[test]
    fn config_embedding_dims_optional() {
        let cfg = parse_cfg(
            "[llm.embedding]\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"bge-m3\"\n",
        );
        assert_eq!(cfg.llm.embedding.as_ref().unwrap().dims, None);
        let cfg = parse_cfg(
            "[llm.embedding]\nbase_url = \"http://127.0.0.1:11434/v1\"\n\
             model = \"bge-m3\"\ndims = 768\n",
        );
        assert_eq!(cfg.llm.embedding.as_ref().unwrap().dims, Some(768));
    }

    /// `[llm.reranker] format`（M26，R-M26-1）：缺省 "tei"（未配 format 的
    /// 既有配置零影响——现状逐字节零漂移）；显式 "cohere" 生效；model
    /// 透传键可选（cohere 形态请求携带，未配省略字段）；未知 format 值
    /// TOML 解析层直接拒绝（serve 启动明确报错——配置语义明确，不自动
    /// 探测）。
    #[test]
    fn config_reranker_format_default_tei_cohere_overridable_unknown_rejected() {
        // 缺省 tei：段内不写 format 键 = 现状形态
        let cfg = parse_cfg("[llm.reranker]\nbase_url = \"http://127.0.0.1:8080\"\n");
        let rr = cfg.llm.reranker.unwrap();
        assert_eq!(rr.format, lingtai_core::vector::RerankFormat::Tei);
        assert_eq!(rr.model, None);
        // 显式两值 + model 透传键
        let cfg = parse_cfg(
            "[llm.reranker]\nbase_url = \"http://127.0.0.1:8002/v1\"\nformat = \"cohere\"\n\
             model = \"bge-reranker-v2-m3\"\n",
        );
        let rr = cfg.llm.reranker.unwrap();
        assert_eq!(rr.format, lingtai_core::vector::RerankFormat::Cohere);
        assert_eq!(rr.model.as_deref(), Some("bge-reranker-v2-m3"));
        let cfg = parse_cfg("[llm.reranker]\nbase_url = \"http://x:1\"\nformat = \"tei\"\n");
        assert_eq!(
            cfg.llm.reranker.unwrap().format,
            lingtai_core::vector::RerankFormat::Tei
        );
        // 未知值：解析层直接拒绝（启动报错信息列出合法值）
        let err = toml::from_str::<ServeConfig>(
            "[llm.reranker]\nbase_url = \"http://x:1\"\nformat = \"voyager\"\n",
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("tei") && msg.contains("cohere"),
            "报错应列出合法值：{msg}"
        );
    }

    // ---- M23（spec §12.19）：[storage.postgres] graph_backend 配置面 ----

    /// 缺省 relational（零漂移——未配置时行为 = M23 前现状逐字节）；
    /// 显式两合法值可配。
    #[test]
    fn config_graph_backend_defaults_to_relational() {
        let cfg = parse_cfg("[storage]\nbackend = \"postgres\"\n");
        assert_eq!(cfg.storage.postgres.graph_backend, "relational");
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\n[storage.postgres]\ngraph_backend = \"age\"\n",
        );
        assert_eq!(cfg.storage.postgres.graph_backend, "age");
        let cfg = parse_cfg(
            "[storage]\nbackend = \"postgres\"\n[storage.postgres]\ngraph_backend = \"relational\"\n",
        );
        assert_eq!(cfg.storage.postgres.graph_backend, "relational");
    }

    /// M24：`[storage.graph]` 段解析（graph_backend 权威键 +
    /// `[storage.graph.neo4j]` 连接参数）；缺省无段 → graph_backend
    /// None（回落 postgres 键，零漂移）+ neo4j 全空。
    #[test]
    fn config_storage_graph_section_parses() {
        let cfg = parse_cfg(
            "[storage]\nbackend = \"sqlite\"\n\
             [storage.graph]\ngraph_backend = \"neo4j\"\n\
             [storage.graph.neo4j]\nuri = \"neo4j://127.0.0.1:17687\"\n\
             user = \"neo4j\"\npassword = \"p\"\n",
        );
        assert_eq!(cfg.storage.graph.graph_backend.as_deref(), Some("neo4j"));
        assert_eq!(
            cfg.storage.graph.neo4j.uri.as_deref(),
            Some("neo4j://127.0.0.1:17687")
        );
        assert_eq!(cfg.storage.graph.neo4j.user.as_deref(), Some("neo4j"));
        assert_eq!(cfg.storage.graph.neo4j.password.as_deref(), Some("p"));
        // 缺省：无段 → None / 全空（回落 [storage.postgres] graph_backend）
        let cfg = parse_cfg("[storage]\nbackend = \"postgres\"\n");
        assert_eq!(cfg.storage.graph.graph_backend, None);
        assert_eq!(cfg.storage.graph.neo4j, Neo4jCfg::default());
    }

    /// 未知取值启动明确报错（open 链同源收口——不静默回退缺省，R-M23-5
    /// 口径；M24 起 "neo4j" 为合法值，未知例改用 "falkordb"）；错误文案
    /// 指明键/原值/合法域（含 M24 扩域值）。不可达 DSN：parse 先于连接。
    #[tokio::test]
    async fn factory_postgres_unknown_graph_backend_errors_clearly() {
        let mut cfg = ServeConfig::default();
        cfg.storage.backend = "postgres".into();
        cfg.storage.postgres.dsn = Some("postgresql://u:p@127.0.0.1:1/lingtai".into());
        cfg.storage.postgres.graph_backend = "falkordb".into();
        let err = match open_lingtai(&cfg).await {
            Ok(_) => panic!("未知 graph_backend 必须报错，不得回退缺省"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("graph_backend") && msg.contains("falkordb"),
            "错误应指明键与原值：{msg}"
        );
        assert!(
            msg.contains("relational") && msg.contains("age") && msg.contains("neo4j"),
            "错误应列出全部合法值（M24 扩域）：{msg}"
        );
    }

    /// AGE 主路径 open 链冒烟（M23）：AGE DSN 真容器（15436 三库矩阵）（`LINGTAI_TEST_AGE_DSN`
    /// skip-if-missing 门）——graph_backend="age" 时 open 成功 = 扩展预检
    /// + 专用池 + 图就位 + 钩子注入 + 启动 rebuild 全链过；门面邻域查询
    /// 可用（空库空集）。**注意**：该容器测试库由 lingtai-core graph_tests
    /// 串行锁管理——本用例只读（无写入无 truncate），与 core 用例并发
    /// 只读安全；AGE 容器业务表清理由 core 夹具自理。
    #[tokio::test]
    async fn factory_postgres_age_backend_opens_end_to_end() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_AGE_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_AGE_DSN 未设置，AGE open 链冒烟跳过");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ServeConfig::default();
        cfg.storage.backend = "postgres".into();
        cfg.storage.data_dir = dir.path().display().to_string();
        cfg.storage.postgres.dsn = Some(dsn);
        // 15436 AGE 库无 pg_search——tantivy 逃生舱（graph 面与 BM25 通道正交）
        cfg.storage.postgres.bm25_backend = "tantivy".into();
        cfg.storage.postgres.graph_backend = "age".into();
        // M25 真用例探活注记（模板，两处同款）：真 PG 用例若尾部
        // DROP FORCE / 掐断守卫连接——不置 guard_probe_secs = 0 则
        // 下一拍探活生产闭包 exit(1) 杀掉整个测试进程（闭包不可注入），
        // 症状是测试进程消失而非断言失败；置 0 = 逃生舱用法，探活
        // 判定逻辑由 lingtai-core 的注入回调用例回归。本用例尾部虽
        // 无 DROP，保守同款（探活任务钉守卫连接至进程存续）。
        cfg.storage.postgres.guard_probe_secs = 0;
        let (lt, _kind) = open_lingtai(&cfg).await.expect("AGE open 链全通");
        let sub = lt.graph_neighborhood(&[], 1, None).await.unwrap();
        assert!(sub.nodes.is_empty(), "空种子空集（门面委托 AGE 后端）");
    }

    // ---- M24（spec §12.20）：[storage.graph] 配置面 + neo4j open 分派 ----

    /// `LINGTAI_TEST_NEO4J_URI`（neo4j://user:pass@host:port）→ 工厂
    /// 配置形态（uri/user/password 三键拆出）。
    fn neo4j_env_cfg() -> Option<Neo4jCfg> {
        let uri = std::env::var("LINGTAI_TEST_NEO4J_URI").ok()?;
        let (scheme, rest) = uri.split_once("://")?;
        let (userinfo, host) = rest.split_once('@')?;
        let (user, pass) = userinfo.split_once(':')?;
        Some(Neo4jCfg {
            uri: Some(format!("{scheme}://{host}")),
            user: Some(user.to_string()),
            password: Some(pass.to_string()),
        })
    }

    /// sqlite + age → 明确报错（AGE 图与业务表同库同事务前提，R-M23-2；
    /// 文案指路 neo4j/relational——配置语义明确铁则）。
    #[tokio::test]
    async fn factory_sqlite_age_rejected_clearly() {
        let mut cfg = ServeConfig::default();
        let dir = tempfile::tempdir().unwrap();
        cfg.storage.data_dir = dir.path().display().to_string();
        cfg.storage.graph.graph_backend = Some("age".into());
        let msg = match open_lingtai(&cfg).await {
            Ok(_) => panic!("sqlite + age 必须报错，不得静默组合"),
            Err(e) => format!("{e:#}"),
        };
        assert!(
            msg.contains("age") && msg.contains("仅 postgres 存储可用"),
            "文案指明 age 的存储前提：{msg}"
        );
        assert!(
            msg.contains("neo4j") && msg.contains("relational"),
            "文案指路合法替代：{msg}"
        );
    }

    /// neo4j 参数缺失：uri/user/password 缺任一 → 启动指名报错（R-M24-2
    /// 三键必填——不静默回落 relational）。
    #[tokio::test]
    async fn factory_neo4j_missing_params_error_names_key() {
        let dir = tempfile::tempdir().unwrap();
        // 全缺 → 点名 uri
        let mut cfg = ServeConfig::default();
        cfg.storage.data_dir = dir.path().display().to_string();
        cfg.storage.graph.graph_backend = Some("neo4j".into());
        let msg = match open_lingtai(&cfg).await {
            Ok(_) => panic!("缺参必须报错，不得静默回落"),
            Err(e) => format!("{e:#}"),
        };
        assert!(
            msg.contains("graph_backend") && msg.contains("uri 未配置"),
            "全缺点名 uri：{msg}"
        );
        // 有 uri 缺 user → 点名 user
        cfg.storage.graph.neo4j.uri = Some("neo4j://127.0.0.1:1".into());
        let msg = match open_lingtai(&cfg).await {
            Ok(_) => panic!("缺参必须报错，不得静默回落"),
            Err(e) => format!("{e:#}"),
        };
        assert!(msg.contains("user 未配置"), "缺 user 点名 user：{msg}");
        // 有 uri/user 缺 password → 点名 password
        cfg.storage.graph.neo4j.user = Some("neo4j".into());
        let msg = match open_lingtai(&cfg).await {
            Ok(_) => panic!("缺参必须报错，不得静默回落"),
            Err(e) => format!("{e:#}"),
        };
        assert!(
            msg.contains("password 未配置"),
            "缺 password 点名 password：{msg}"
        );
    }

    /// neo4j 连不上（死端口）→ 启动明确报错（R-M24-2：不静默回落
    /// relational）；密码不随错误链泄漏（userinfo 脱敏）。
    #[tokio::test]
    async fn factory_neo4j_unreachable_errors_clearly() {
        let mut cfg = ServeConfig::default();
        let dir = tempfile::tempdir().unwrap();
        cfg.storage.data_dir = dir.path().display().to_string();
        cfg.storage.graph.graph_backend = Some("neo4j".into());
        cfg.storage.graph.neo4j = Neo4jCfg {
            uri: Some("neo4j://neo4j:S3cret-pass@127.0.0.1:1".into()),
            user: Some("neo4j".into()),
            password: Some("x".into()),
        };
        let msg = match open_lingtai(&cfg).await {
            Ok(_) => panic!("死端口必须报错，不得静默回落 relational"),
            Err(e) => format!("{e:#}"),
        };
        assert!(
            msg.contains("graph_backend") && msg.contains("neo4j"),
            "文案点名配置键与后端：{msg}"
        );
        assert!(!msg.contains("S3cret-pass"), "密码不随错误链泄漏：{msg}");
        assert!(msg.contains("***@127.0.0.1:1"), "脱敏 uri 保留定位：{msg}");
    }

    /// **解耦首例端到端**（R-M24-2：sqlite 库 + Neo4j 图合法组合）：
    /// `LINGTAI_TEST_NEO4J_URI` skip-if-missing——open 全链（参数校验 →
    /// attach 探测 → sqlite store → 启动 rebuild → 门面挂载）成功，
    /// 门面邻域查询委托 Neo4j 后端（空库空集）。
    #[tokio::test]
    async fn factory_sqlite_neo4j_opens_end_to_end() {
        let Some(n4cfg) = neo4j_env_cfg() else {
            eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，sqlite+neo4j open 链冒烟跳过");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = ServeConfig::default();
        cfg.storage.data_dir = dir.path().display().to_string();
        cfg.storage.graph.graph_backend = Some("neo4j".into());
        cfg.storage.graph.neo4j = n4cfg;
        let (lt, kind) = open_lingtai(&cfg)
            .await
            .expect("sqlite + neo4j open 链全通");
        assert_eq!(kind, StorageKind::Sqlite, "存储面 sqlite 不因图后端改变");
        let sub = lt.graph_neighborhood(&[], 1, None).await.unwrap();
        assert!(sub.nodes.is_empty(), "空种子空集（门面委托 Neo4j 后端）");
    }

    // ---- M8-T1：[server] auth_token 配置面 + 生效值校验 ----

    /// auth_token 可选：缺省/段缺失 = None（鉴权关闭，现状兼容）；显式给值生效。
    #[test]
    fn config_auth_token_optional() {
        assert_eq!(ServeConfig::default().server.auth_token, None);
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.server.auth_token, None);
        let cfg = parse_cfg("[server]\nauth_token = \"tok-m8\"\n");
        assert_eq!(cfg.server.auth_token.as_deref(), Some("tok-m8"));
        assert_eq!(cfg.server.bind, "0.0.0.0:8420", "未给键取缺省");
    }

    /// SEC-3（M54 Task 3）：[server] cookie_secure 缺省 false（零漂移——
    /// 未配置时登录 cookie 串无 Secure）；显式 true 生效。
    #[test]
    fn config_server_cookie_secure_optional() {
        assert!(!ServeConfig::default().server.cookie_secure, "缺省 false");
        assert!(
            parse_cfg("[server]\ncookie_secure = true\n")
                .server
                .cookie_secure
        );
        assert!(
            !parse_cfg("[server]\ncookie_secure = false\n")
                .server
                .cookie_secure
        );
    }

    /// SEC-2（M54 Task 3）：无鉴权 + 非 loopback bind → 警（0.0.0.0 /
    /// [::] / 内网 IP 皆非回环）；鉴权在场恒不警——单 token、users 表
    /// 多用户、LDAP 三形态都以 bootstrap auth_token 在场为前提
    /// （effective_auth_identities 装配序），判定只看本参数即覆盖全部
    /// 已鉴权形态。
    #[test]
    fn warn_open_bind_no_auth_on_open_interface() {
        assert!(warn_open_bind(None, "0.0.0.0:8420"), "无鉴权 + 全网卡应警");
        assert!(warn_open_bind(None, "[::]:8420"), "IPv6 全地址应警");
        assert!(
            warn_open_bind(None, "192.168.1.10:8420"),
            "内网非回环 IP 应警"
        );
        assert!(
            !warn_open_bind(Some("tok-m8"), "0.0.0.0:8420"),
            "鉴权在场不警"
        );
    }

    /// SEC-2：loopback 三形态不警——SocketAddr 直解（127.0.0.1 / 带方括号
    /// [::1]）与 host:port 名字拆分（localhost，ASCII 大小写不敏感；无
    /// 方括号 ::1 同路）。
    #[test]
    fn warn_open_bind_loopback_forms_exempt() {
        assert!(!warn_open_bind(None, "127.0.0.1:8420"));
        assert!(!warn_open_bind(None, "[::1]:8420"));
        assert!(!warn_open_bind(None, "localhost:8420"));
        assert!(
            !warn_open_bind(None, "LOCALHOST:8420"),
            "名字比较大小写不敏感"
        );
        assert!(!warn_open_bind(None, "::1:8420"), "无方括号 IPv6 拆分形态");
    }

    /// SEC-2：畸形 bind 保守警（两路解析都失败按非 loopback——宁警勿漏）。
    #[test]
    fn warn_open_bind_malformed_conservative() {
        assert!(warn_open_bind(None, "garbage"));
        assert!(warn_open_bind(None, ""));
        assert!(warn_open_bind(None, "foo:bar"), "非回环主机名保守警");
    }

    /// 生效值三态：None 放行、非空通过、空串明确报错（文案指引自助修复）。
    #[test]
    fn effective_auth_token_validation() {
        let mut cfg = ServeConfig::default();
        assert_eq!(effective_auth_token(&cfg).unwrap(), None);
        cfg.server.auth_token = Some("tok-m8".into());
        assert_eq!(
            effective_auth_token(&cfg).unwrap().as_deref(),
            Some("tok-m8")
        );
        cfg.server.auth_token = Some(String::new());
        let err = effective_auth_token(&cfg).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("auth_token"), "{msg}");
        assert!(msg.contains("空串"), "{msg}");
    }

    /// 字符集校验（M8-T3，T1 评审 Minor 1）：分号/空格/逗号/引号/反斜杠/
    /// 控制字符/非 ASCII 一律启动明确报错（文案指引用 openssl 生成）；
    /// hex / base64url 天然在白名单内通过。
    #[test]
    fn effective_auth_token_rejects_unsafe_charset_at_startup() {
        // 合法：hex、base64（含 +/=）、base64url、点划线波浪线
        for ok in [
            "09afAF0182fedcba9876abcdef0123456789abcdef0123456789abcdef012345",
            "tok-m8",
            "abcDEF012._~+/=-",
        ] {
            let mut cfg = ServeConfig::default();
            cfg.server.auth_token = Some(ok.into());
            assert_eq!(
                effective_auth_token(&cfg).unwrap().as_deref(),
                Some(ok),
                "{ok} 应通过字符集校验"
            );
        }
        // 非法：分号（cookie 截断 → 登录静默失败）、空格/制表、控制字符、
        // 非 ASCII、逗号/引号/反斜杠/冒号等白名单外可见字符
        for bad in [
            "tok;injected",
            "tok with space",
            "tok\twith\ttab",
            "tok\u{7}bell",
            "token-中文",
            "a,b",
            "\"quoted\"",
            "back\\slash",
            "host:port",
        ] {
            let mut cfg = ServeConfig::default();
            cfg.server.auth_token = Some(bad.into());
            let err = effective_auth_token(&cfg).unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("非法字符"), "{bad}: {msg}");
            assert!(
                msg.contains("openssl rand -hex 32"),
                "{bad}: 文案须指引自助修复：{msg}"
            );
        }
    }

    // ---- M5-T1：[search] 检索加权配置 ----

    /// （M95，spec §3.3）`[mcp]` 节解析：段缺失 = 缺省 `skills_supply: true`
    /// （零漂移——既有部署无此节照常供给）；显式 `false` 生效（企业自审
    /// 场景关 capabilities 广告）。
    #[test]
    fn config_mcp_skills_supply_defaults_true_and_overridable() {
        assert!(ServeConfig::default().mcp.skills_supply, "缺省 true");
        // 段缺失 → 缺省（serde(default)，与既有段语义一致）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert!(cfg.mcp.skills_supply, "段缺失 → 缺省 true（零漂移）");
        // 显式 false 生效
        let cfg = parse_cfg("[mcp]\nskills_supply = false\n");
        assert!(!cfg.mcp.skills_supply, "显式 false 生效（企业自审）");
        // 显式 true 同缺省
        let cfg = parse_cfg("[mcp]\nskills_supply = true\n");
        assert!(cfg.mcp.skills_supply);
    }

    /// 缺省 = 校准落定 0.1/0/τ30（M12，spec §12.8-1 矩阵 + 冻结验收的
    /// 联合约束：eval 最优 0/0 与冻结 accept-m5 §1 冲突——该段断言
    /// 「缺省 recency 加权在位」（启动日志 `search weighting enabled` +
    /// 同分平手下刚访问者反超，w_r=0 即 FAIL）；冻结兼容组合里 (0.1, 0)
    /// 逐指标占优——w_c 是实测有害因子（0.1 即压词法 R@5 至 0.844），
    /// w_r=0.1 仅 −0.067 且改写 MRR +0.021。R-M5-3 的 0.2/0.2 温和
    /// 缺省退役；实测表见 README 调优指南。
    #[test]
    fn config_search_defaults_mild_and_overridable() {
        assert_eq!(
            ServeConfig::default().search,
            SearchCfg {
                recency_weight: 0.1,
                confidence_weight: 0.0,
                recency_tau_days: 30.0,
                rrf_k: 60,
                bm25_road_weight: 1.0,
                vec_road_weight: 1.0,
                query_rewrite: false,
                rerank_top: 20,
                rerank_context: RerankContext::Plain,
                query_rewrite_roads: RewriteRoads::Bm25,
                hybrid_recall: 30,
                type_weights: None,
                mmr_lambda: 0.0,
                // M91 T3：transcripts 段检索通道缺省关（零漂移铁则）；
                // M91 T5：adjacent_w 缺省 0 = 不扩；M91 T8c：
                // transcript_render 缺省 full（现行渲染零漂移）
                transcript_enabled: false,
                session_weight: 0.5,
                transcript_top_k: 20,
                transcript_budget_tokens: 16_000,
                adjacent_w: 0,
                transcript_render: TranscriptRender::Full,
            },
            "缺省 = 0.1/0/τ30（M12 校准落定：冻结兼容域内最优）"
        );
        // 段缺失 → 缺省（serde(default)，与既有段语义一致）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.search, ServeConfig::default().search);
        // 部分键覆盖：未给键取缺省
        let cfg = parse_cfg("[search]\nrecency_weight = 0.5\n");
        assert_eq!(cfg.search.recency_weight, 0.5);
        assert_eq!(cfg.search.confidence_weight, 0.0);
        assert_eq!(cfg.search.recency_tau_days, 30.0);
        // M91 T5：[search] adjacent_w 缺省 0（不扩）/ 显式覆盖生效
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.search.adjacent_w, 0, "段缺失 → 缺省 0 = 不扩");
        let cfg = parse_cfg("[search]\nadjacent_w = 2\n");
        assert_eq!(cfg.search.adjacent_w, 2);
        // 全键显式 0 = 全关
        let cfg = parse_cfg(
            "[search]\nrecency_weight = 0.0\nconfidence_weight = 0.0\nrecency_tau_days = 0.0\n",
        );
        assert!(cfg.search.weights().all_disabled());
        // 负值钳 0（w_c 负值会把低置信排到前面，属配置错误 → 当 0 关闭）
        let cfg = parse_cfg("[search]\nconfidence_weight = -0.3\nrecency_tau_days = -1\n");
        assert_eq!(cfg.search.weights().confidence_weight, 0.0);
        assert_eq!(cfg.search.weights().recency_tau_days, 0.0);
        assert!(!cfg.search.weights().recency_enabled());
        // 注入形态直查：缺省 recency 因子在位（w_r>0 且 τ>0——冻结
        // accept-m5 §1 的「缺省加权在位」语义）、confidence 因子关；
        // 显式给键仍可全开（能力保留）
        assert!(ServeConfig::default().search.weights().recency_enabled());
        assert!(!ServeConfig::default().search.weights().confidence_enabled());
        let on = parse_cfg("[search]\nrecency_weight = 0.2\nconfidence_weight = 0.2\n");
        assert!(on.search.weights().recency_enabled());
        assert!(on.search.weights().confidence_enabled());
    }

    /// 渲染模式 `[search] transcript_render`（M91 T8c，R-M91-15）：缺省
    /// full = 现行三件套渲染零漂移；显式 plain 生效（消融臂经
    /// `LINGTAI_EVAL_EXTRA_TOML` 注入分离渲染增益）；未知值 TOML 解析
    /// 即拒（沿 `rerank_context` 枚举先例——配置语义明确，不自动探测）。
    #[test]
    fn config_search_transcript_render_default_full_overridable() {
        assert_eq!(
            ServeConfig::default().search.transcript_render,
            TranscriptRender::Full,
            "缺省 = full（现行渲染零漂移）"
        );
        // 段缺失 → 缺省（serde(default)）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.search.transcript_render, TranscriptRender::Full);
        // 显式覆盖（消融臂通路）
        let cfg = parse_cfg("[search]\ntranscript_render = \"plain\"\n");
        assert_eq!(cfg.search.transcript_render, TranscriptRender::Plain);
        // 未知枚举值：解析即报错（不静默回退）
        assert!(
            toml::from_str::<ServeConfig>("[search]\ntranscript_render = \"bogus\"\n").is_err()
        );
    }

    /// RRF 融合常数 `[search] rrf_k`（M12，spec §12.8-1）：缺省 60；显式
    /// 覆盖生效（eval 经 `LINGTAI_EVAL_EXTRA_TOML` 扫参的通路）；0 钳 1
    /// （rank 从 1 起，k=0 属退化配置）；负值由 TOML→u32 反序列化直接
    /// 拒绝（启动明确报错，不静默回退）。
    #[test]
    fn config_search_rrf_k_default_overridable_clamped() {
        assert_eq!(
            ServeConfig::default().search.rrf_k,
            60,
            "缺省 = 业界常用 60（与 M2-9 既有行为一致）"
        );
        // 段缺失 → 缺省（serde(default)）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.search.rrf_k(), 60);
        // 显式覆盖
        let cfg = parse_cfg("[search]\nrrf_k = 600\n");
        assert_eq!(cfg.search.rrf_k(), 600);
        // 0 钳 1
        let cfg = parse_cfg("[search]\nrrf_k = 0\n");
        assert_eq!(cfg.search.rrf_k(), 1);
        // 负值 / 非整数：反序列化拒绝（配置错误明确报错）
        assert!(toml::from_str::<ServeConfig>("[search]\nrrf_k = -5\n").is_err());
        assert!(toml::from_str::<ServeConfig>("[search]\nrrf_k = 1.5\n").is_err());
    }

    /// RRF 两路权重 `[search] bm25_road_weight` / `vec_road_weight`
    /// （M27 W2）：缺省 1.0/1.0 = 等权 RRF（现状逐位零漂移）；显式覆盖
    /// 生效（eval A/B 经 `LINGTAI_EVAL_EXTRA_TOML` 校准通路——A 组实验
    /// 实证等权 RRF 有「双路弱共识挤出单路强命中」缺陷）；0 = 该路
    /// 零贡献（条目仍入池分恒 0）；负值钳 0（[`SearchCfg::road_weights`]，
    /// 与 [`SearchCfg::weights`] 同口径）；NaN 属配置错误，启动校验
    /// 明确报错（[`validate_search_road_weights`]，`run()` 消费）。
    #[test]
    fn config_search_road_weights_default_unity_overridable_and_validated() {
        assert_eq!(
            ServeConfig::default().search.road_weights(),
            (1.0, 1.0),
            "缺省 (1.0, 1.0) = 等权 RRF 现状零漂移"
        );
        // 段缺失 → 缺省（serde(default)）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.search.road_weights(), (1.0, 1.0));
        assert!(validate_search_road_weights(&cfg).is_ok());
        // 显式覆盖（eval A/B 通路）
        let cfg = parse_cfg("[search]\nbm25_road_weight = 1.5\nvec_road_weight = 0.5\n");
        assert_eq!(cfg.search.road_weights(), (1.5, 0.5));
        assert!(validate_search_road_weights(&cfg).is_ok());
        // 0 = 该路零贡献（合法——非关闭整路召回）
        let cfg = parse_cfg("[search]\nvec_road_weight = 0.0\n");
        assert_eq!(cfg.search.road_weights(), (1.0, 0.0));
        assert!(validate_search_road_weights(&cfg).is_ok());
        // 负值钳 0（配置错误按该路零贡献处理）
        let cfg = parse_cfg("[search]\nbm25_road_weight = -1\n");
        assert_eq!(cfg.search.road_weights(), (0.0, 1.0));
        // NaN：启动校验明确报错（文案含键名与值域指引自助修复）
        let cfg = parse_cfg("[search]\nbm25_road_weight = nan\n");
        assert!(cfg.search.bm25_road_weight.is_nan());
        let err = validate_search_road_weights(&cfg).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("bm25_road_weight"), "{msg}");
        assert!(msg.contains("≥0"), "{msg}");
        let cfg = parse_cfg("[search]\nvec_road_weight = nan\n");
        let err = validate_search_road_weights(&cfg).unwrap_err();
        assert!(
            format!("{err:#}").contains("vec_road_weight"),
            "vec 键 NaN 同报错"
        );
    }

    /// MMR 多样性选择 λ `[search] mmr_lambda`（M44 T1，spec §12.40）：
    /// 缺省 0 = 关闭（检索路径逐字节零漂移）；显式覆盖生效（eval A/B 经
    /// `LINGTAI_EVAL_EXTRA_TOML` 注入）；注入形态钳 [0,1]（与 core
    /// [`Lingtai::set_mmr_lambda`] 同口径）；<0 / >1 / NaN 属配置错误，
    /// 启动校验明确报错（[`validate_search_mmr_lambda`]，`run()` 消费
    /// ——文案含键名与值域指引自助修复）。
    #[test]
    fn config_search_mmr_lambda_default_off_overridable_and_validated() {
        assert_eq!(
            ServeConfig::default().search.mmr_lambda,
            0.0,
            "缺省 0 = MMR 关闭（零漂移铁则）"
        );
        // 段缺失 → 缺省（serde(default)）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.search.mmr_lambda(), 0.0);
        assert!(validate_search_mmr_lambda(&cfg).is_ok());
        // 显式覆盖（纸上验证 λ=0.7 有效零回退）
        let cfg = parse_cfg("[search]\nmmr_lambda = 0.7\n");
        assert_eq!(cfg.search.mmr_lambda(), 0.7);
        assert!(validate_search_mmr_lambda(&cfg).is_ok());
        // 边界值合法：1 = 纯语义相关序（cos 降序）
        let cfg = parse_cfg("[search]\nmmr_lambda = 1.0\n");
        assert_eq!(cfg.search.mmr_lambda(), 1.0);
        assert!(validate_search_mmr_lambda(&cfg).is_ok());
        // 注入形态钳 [0,1]（配置错误按关闭/饱和处理——防御直连面）
        let cfg = parse_cfg("[search]\nmmr_lambda = -0.1\n");
        assert_eq!(cfg.search.mmr_lambda(), 0.0);
        let cfg = parse_cfg("[search]\nmmr_lambda = 1.5\n");
        assert_eq!(cfg.search.mmr_lambda(), 1.0);
        // <0 / >1：启动校验明确报错（文案含键名与值域，指引自助修复）
        let cfg = parse_cfg("[search]\nmmr_lambda = -0.1\n");
        let err = validate_search_mmr_lambda(&cfg).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("mmr_lambda"), "{msg}");
        assert!(msg.contains("[0,1]"), "{msg}");
        let cfg = parse_cfg("[search]\nmmr_lambda = 1.5\n");
        let err = validate_search_mmr_lambda(&cfg).unwrap_err();
        assert!(format!("{err:#}").contains("mmr_lambda"), "超一同报错");
        // NaN：TOML nan 字面量可解析为 f64 NaN → 同为启动校验拦截面
        let cfg = parse_cfg("[search]\nmmr_lambda = nan\n");
        assert!(cfg.search.mmr_lambda.is_nan());
        assert_eq!(cfg.search.mmr_lambda(), 0.0, "NaN 注入形态钳 0");
        let err = validate_search_mmr_lambda(&cfg).unwrap_err();
        assert!(format!("{err:#}").contains("mmr_lambda"), "NaN 同报错");
    }

    /// M27 校准三键 `[search] rerank_context` / `query_rewrite_roads` /
    /// `hybrid_recall`：缺省 plain/bm25/30 = 现状逐字节零漂移（W6 精排
    /// 文本恒等嵌入文本 / W3 向量路吃原查询 / W1 两路召回 30）；显式
    /// 覆盖生效（eval A/B 经 `LINGTAI_EVAL_EXTRA_TOML` 注入）；未知枚举
    /// 值与负值/非整数 usize 由 TOML→serde 解析直接拒绝（沿 `rrf_k`
    /// 负值/非整数先例——配置错误明确报错不静默）；`hybrid_recall`
    /// 0 钳 1（与 core [`Lingtai::set_hybrid_recall`] 同口径）。
    #[test]
    fn config_search_m27_calibration_keys_defaults_overridable() {
        // 缺省 = plain/bm25/30（零漂移铁则）
        let d = ServeConfig::default().search;
        assert_eq!(d.rerank_context, RerankContext::Plain);
        assert_eq!(d.query_rewrite_roads, RewriteRoads::Bm25);
        assert_eq!(d.hybrid_recall, 30);
        assert!(!d.rerank_meta(), "缺省 plain：精排文本 = 嵌入文本形态");
        assert!(!d.rewrite_both(), "缺省 bm25：向量路吃原查询");
        // 段缺失 → 缺省（serde(default)）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.search.rerank_context, RerankContext::Plain);
        assert_eq!(cfg.search.query_rewrite_roads, RewriteRoads::Bm25);
        assert_eq!(cfg.search.hybrid_recall(), 30);
        // 显式覆盖（eval A/B 通路）
        let cfg = parse_cfg(
            "[search]\nrerank_context = \"meta\"\nquery_rewrite_roads = \"both\"\nhybrid_recall = 40\n",
        );
        assert_eq!(cfg.search.rerank_context, RerankContext::Meta);
        assert_eq!(cfg.search.query_rewrite_roads, RewriteRoads::Both);
        assert_eq!(cfg.search.hybrid_recall, 40);
        assert!(cfg.search.rerank_meta());
        assert!(cfg.search.rewrite_both());
        // 0 钳 1（0 条召回属退化配置）
        let cfg = parse_cfg("[search]\nhybrid_recall = 0\n");
        assert_eq!(cfg.search.hybrid_recall(), 1);
        // 未知枚举值：解析即报错（配置语义明确，不自动探测）
        assert!(toml::from_str::<ServeConfig>("[search]\nrerank_context = \"bogus\"\n").is_err());
        assert!(
            toml::from_str::<ServeConfig>("[search]\nquery_rewrite_roads = \"vec\"\n").is_err()
        );
        // 负值 / 非整数 usize：反序列化拒绝（沿 rrf_k 先例）
        assert!(toml::from_str::<ServeConfig>("[search]\nhybrid_recall = -1\n").is_err());
        assert!(toml::from_str::<ServeConfig>("[search]\nhybrid_recall = 1.5\n").is_err());
    }

    // ---- M17：[search] query_rewrite 查询改写 ----

    /// 查询改写开关 `[search] query_rewrite`（M17，spec §12.13）：缺省
    /// false（零漂移——不写键行为不变）；显式 true 生效（注入还要求
    /// `[llm.chat]` 在场——双重闸，见 [`wire_query_rewriter`]）。
    #[test]
    fn search_cfg_query_rewrite_default_off_parses() {
        let cfg = parse_cfg("");
        assert!(!cfg.search.query_rewrite, "缺省 false = 零漂移");
        assert!(!ServeConfig::default().search.query_rewrite);
        let cfg = parse_cfg("[search]\nquery_rewrite = true\n");
        assert!(cfg.search.query_rewrite);
    }

    /// 双重闸矩阵（R-M17-3）：开关开 + chat 在场 → 注入（explain 带外
    /// rewritten_query = mock 改写词，恰 1 次调用）；缺省（键不写）→
    /// 不注入——chat 在场也零调用；开关开但无 chat → 能力关闭不报错
    /// （降级铁则：检索照常返回，rewritten_query 恒 None）。
    #[tokio::test]
    async fn wire_query_rewriter_double_gate_matrix() {
        use lingtai_core::index::MemFilter;
        use wiremock::matchers::method;
        use wiremock::{Mock, ResponseTemplate};

        let server = wiremock::MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{"message": {"content": "改写词"}}]
            })))
            .mount(&server)
            .await;
        let chat_at_mock = ChatCfg {
            base_url: server.uri(),
            model: "test-model".into(),
            api_key: None,
            enable_thinking: None,
        };

        // 开关开 + chat 在场 → 注入生效：explain 带外返回改写词
        let d = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(d.path()).unwrap();
        let mut cfg = ServeConfig::default();
        cfg.search.query_rewrite = true;
        cfg.llm.chat = Some(chat_at_mock.clone());
        wire_query_rewriter(&lt, &cfg);
        let out = lt
            .hybrid_search_explain("q", &MemFilter::default(), None, 5)
            .await
            .unwrap();
        assert_eq!(out.rewritten_query.as_deref(), Some("改写词"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        // 缺省（键不写 = false）→ 不注入：chat 在场也零调用
        let d = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(d.path()).unwrap();
        let mut cfg = ServeConfig::default();
        cfg.llm.chat = Some(chat_at_mock.clone());
        wire_query_rewriter(&lt, &cfg);
        let out = lt
            .hybrid_search_explain("q", &MemFilter::default(), None, 5)
            .await
            .unwrap();
        assert!(out.rewritten_query.is_none(), "缺省 → 未注入");
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "零新增 chat 调用"
        );

        // 开关开但无 chat → 降级：不注入不报错（检索照常）
        let d = tempfile::tempdir().unwrap();
        let lt = Lingtai::open(d.path()).unwrap();
        let mut cfg = ServeConfig::default();
        cfg.search.query_rewrite = true;
        wire_query_rewriter(&lt, &cfg);
        let out = lt
            .hybrid_search_explain("q", &MemFilter::default(), None, 5)
            .await
            .unwrap();
        assert!(out.rewritten_query.is_none(), "无 chat → 恒关");
    }

    // ---- M13-TB：[gen] L0 会话摘要配置 ----

    /// 缺省 = l0 开 / 8 会话 / 15 行（spec §12.9-2）；段缺失或部分键 →
    /// 缺省；显式覆盖生效（false = 端点 404 语义）。
    #[test]
    fn config_gen_defaults_and_overrides() {
        assert_eq!(
            ServeConfig::default().r#gen,
            GenCfg {
                l0: true,
                l0_sessions: 8,
                l0_lines: 15
            },
            "缺省 = l0 开 + 8 会话 + 15 行"
        );
        // 段缺失 → 缺省（serde(default)，与既有段语义一致）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.r#gen, GenCfg::default());
        // 部分键覆盖：未给键取缺省
        let cfg = parse_cfg("[gen]\nl0_sessions = 12\n");
        assert!(cfg.r#gen.l0);
        assert_eq!(cfg.r#gen.l0_sessions, 12);
        assert_eq!(cfg.r#gen.l0_lines, 15);
        // 全键显式
        let cfg = parse_cfg("[gen]\nl0 = false\nl0_sessions = 3\nl0_lines = 7\n");
        assert!(!cfg.r#gen.l0, "false = 端点 404（R-M13-6）");
        assert_eq!(cfg.r#gen.l0_sessions, 3);
        assert_eq!(cfg.r#gen.l0_lines, 7);
    }

    // ---- M14（spec §12.10-4）：[dream] invalidate_on_rewrite 两态 ----

    /// 缺省 true（缺省行为变化经用户显式批准——铁则例外裁定）；段缺失/
    /// 键缺失 → 缺省；显式 false 生效（= 三态判定仍返回但不执行联动，
    /// 联动开关的消费面在 capture 侧，M14-Task B 接线）。
    #[test]
    fn config_dream_invalidate_on_rewrite_two_states() {
        assert!(
            ServeConfig::default().dream.invalidate_on_rewrite,
            "缺省开（软失效联动）"
        );
        // 段缺失 → 缺省 true（serde(default)，与既有段语义一致）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert!(cfg.dream.invalidate_on_rewrite, "段缺失 → 缺省开");
        // 部分键：本键缺失 → 缺省；其余 dream 键不受扰
        let cfg = parse_cfg("[dream]\naudit_sample = 5\n");
        assert!(cfg.dream.invalidate_on_rewrite);
        assert_eq!(cfg.dream.audit_sample, 5);
        // 显式关
        let cfg = parse_cfg("[dream]\ninvalidate_on_rewrite = false\n");
        assert!(
            !cfg.dream.invalidate_on_rewrite,
            "显式 false = 判定仍返回但不联动"
        );
    }

    // ---- M43（spec 薄弱点②）：[dream] audit_on_write 两态 ----

    /// 缺省 true（R-M43-3 有意行为变更——用户授权链：薄弱点②推进，台账
    /// 记翻案锚与成本 caveat）；段缺失/键缺失 → 缺省；显式 false 生效
    /// （= encode 钩子整体短路，路径逐字节零漂移）。
    #[test]
    fn config_dream_audit_on_write_two_states() {
        assert!(
            ServeConfig::default().dream.audit_on_write,
            "缺省开（on-write 横向对账）"
        );
        // 段缺失 → 缺省 true（serde(default)，与既有段语义一致）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert!(cfg.dream.audit_on_write, "段缺失 → 缺省开");
        // 部分键：本键缺失 → 缺省；其余 dream 键不受扰
        let cfg = parse_cfg("[dream]\naudit_sample = 5\n");
        assert!(cfg.dream.audit_on_write);
        assert_eq!(cfg.dream.audit_sample, 5);
        // 显式关
        let cfg = parse_cfg("[dream]\naudit_on_write = false\n");
        assert!(
            !cfg.dream.audit_on_write,
            "显式 false = encode 钩子整体短路（零漂移）"
        );
    }

    // ---- M44（spec §2.2）：[dream] 晋升级五键 ----

    /// M44（spec §2.2/§3.2）晋升级配置面：`promote`（缺省 true，false
    /// 整体短路零漂移）/ `promote_scan`（缺省 500，0=关——沿
    /// `upgrade_scan` 先例）/ `promote_confidence_floor`（L1 低置信
    /// 人审阈，缺省 0.7）/ `generalize_confidence_floor`（L2 人审阈，
    /// 缺省 0.8——team 广播面更宽故更严）/ `promote_dedup_sim`（目标库
    /// 前置查重下限，缺省 0.6，L1/L2 共用）。三浮点键消费时钳 [0,1]
    /// （[`DreamCfg::promote_floors`]——负值→0、>1→1，沿
    /// [`SearchCfg::road_weights`] 负值钳 0 先例）；NaN 属配置错误，
    /// 启动校验明确报错（[`validate_dream_promote_floats`]，`run()`
    /// 消费——沿 [`validate_search_road_weights`] NaN 拒先例）；
    /// `promote_scan` 负值/非整数由 TOML→serde 解析直接拒绝（沿
    /// `rrf_k` 先例）。
    #[test]
    fn config_dream_promote_five_keys_defaults_override_clamp_and_nan() {
        // 缺省形态锁：true/500/0.7/0.8/0.6（spec §2.2 表 + §3.2 的 0.8）
        let d = ServeConfig::default().dream;
        assert!(
            d.promote,
            "缺省开（无 project ACL 行的部署全程零动作——缺省零漂移由 ACL 门保证，spec §2.1）"
        );
        assert_eq!(d.promote_scan, 500);
        assert_eq!(d.promote_confidence_floor, 0.7);
        assert_eq!(d.generalize_confidence_floor, 0.8);
        assert_eq!(d.promote_dedup_sim, 0.6);
        // 段缺失 → 缺省（serde(default)）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.dream.promote_floors(), (0.7, 0.8, 0.6));
        assert!(validate_dream_promote_floats(&cfg).is_ok());
        // 显式覆盖：promote=false（第八 pass 整体短路）+ 非缺省 scan/floors
        let cfg = parse_cfg(
            "[dream]\npromote = false\npromote_scan = 100\n\
             promote_confidence_floor = 0.55\ngeneralize_confidence_floor = 0.95\n\
             promote_dedup_sim = 0.75\n",
        );
        assert!(
            !cfg.dream.promote,
            "显式 false = promote_pass 不进（零漂移）"
        );
        assert_eq!(cfg.dream.promote_scan, 100);
        assert_eq!(
            cfg.dream.promote_floors(),
            (0.55, 0.95, 0.75),
            "值域内原样透传"
        );
        assert!(validate_dream_promote_floats(&cfg).is_ok());
        // 越界钳 [0,1]（负值→0、>1→1：配置错误按收边处理不报错——与
        // road_weights 负值钳 0 同口径）
        let cfg = parse_cfg(
            "[dream]\npromote_confidence_floor = -1\n\
             generalize_confidence_floor = 2\npromote_dedup_sim = 7\n",
        );
        assert_eq!(cfg.dream.promote_floors(), (0.0, 1.0, 1.0));
        // NaN：启动校验明确报错（文案含键名——自助修复指引）
        for key in [
            "promote_confidence_floor",
            "generalize_confidence_floor",
            "promote_dedup_sim",
        ] {
            let cfg = parse_cfg(&format!("[dream]\n{key} = nan\n"));
            let err = validate_dream_promote_floats(&cfg).unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains(key), "{key} NaN 报错文案含键名：{msg}");
        }
        // promote_scan 负值/非整数：usize 解析直接拒（配置错误明确报错）
        assert!(toml::from_str::<ServeConfig>("[dream]\npromote_scan = -5\n").is_err());
        assert!(toml::from_str::<ServeConfig>("[dream]\npromote_scan = 1.5\n").is_err());
    }

    // ---- M46（spec 2026-11-24）：[dream.entity_graph] 两键 ----

    /// M46 实体图谱配置面：`enabled`（**缺省 false**——逐记忆 LLM 成本
    /// 闸门须显式开启，无 promote 式 ACL 门兜底）/ `hops`（缺省 1，
    /// T3 查询面消费参数——消费时钳 `1..=2`：0→1、>2→2，
    /// [`DreamCfg::entity_graph_hops`]；负值/非整数由 TOML→serde 的 u32
    /// 解析直接拒绝，`promote_scan` 先例）。
    #[test]
    fn config_dream_entity_graph_defaults_override_and_clamp() {
        // 缺省形态锁：关 + hops 1
        let d = ServeConfig::default().dream;
        assert!(!d.entity_graph.enabled, "缺省关（成本闸门）");
        assert_eq!(d.entity_graph.hops, 1);
        assert_eq!(d.entity_graph_hops(), 1);
        // 段缺失 → 缺省（serde(default)）
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert!(!cfg.dream.entity_graph.enabled);
        assert_eq!(cfg.dream.entity_graph_hops(), 1);
        // 显式开启 + 越界 hops
        let cfg = parse_cfg("[dream.entity_graph]\nenabled = true\nhops = 5\n");
        assert!(cfg.dream.entity_graph.enabled);
        assert_eq!(cfg.dream.entity_graph.hops, 5, "原始值透传存储");
        assert_eq!(cfg.dream.entity_graph_hops(), 2, ">2 钳 2（深链爆炸防线）");
        let cfg = parse_cfg("[dream.entity_graph]\nhops = 0\n");
        assert_eq!(cfg.dream.entity_graph_hops(), 1, "0 钳 1（最小跳数收边）");
        let cfg = parse_cfg("[dream.entity_graph]\nhops = 2\n");
        assert_eq!(cfg.dream.entity_graph_hops(), 2, "值域内原样");
        // 负值/非整数：u32 解析直接拒（配置错误明确报错）
        assert!(toml::from_str::<ServeConfig>("[dream.entity_graph]\nhops = -1\n").is_err());
        assert!(toml::from_str::<ServeConfig>("[dream.entity_graph]\nhops = 1.5\n").is_err());
        // 与 [dream] 平级键互不扰（部分段缺省）
        let cfg = parse_cfg("[dream]\naudit_sample = 5\n[dream.entity_graph]\nenabled = true\n");
        assert!(cfg.dream.entity_graph.enabled);
        assert_eq!(cfg.dream.audit_sample, 5);
    }

    // ---- 冻结契约：config.example.toml 零生效键 ----

    /// 递归收集生效键（dotted path；数组元素带 [] 下标）。
    fn effective_keys(v: &toml::Value, prefix: &str, out: &mut Vec<String>) {
        match v {
            toml::Value::Table(t) => {
                for (k, val) in t {
                    let path = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    effective_keys(val, &path, out);
                }
            }
            toml::Value::Array(a) => {
                for item in a {
                    effective_keys(item, &format!("{prefix}[]"), out);
                }
            }
            _ => out.push(prefix.to_string()),
        }
    }

    /// R-M3-1 两半的后一半：accept-m1.sh 以 sed 消费 config.example.toml
    /// 起 serve，任何新增**生效**键都会弄破冻结验收——本回归锁定 example
    /// 的生效键集与 M1/M2 完全一致（M3 的 backend/dsn/dims 只能以注释示例）。
    #[test]
    fn example_config_effective_keys_frozen() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
        let raw = std::fs::read_to_string(path).unwrap();
        let val: toml::Value = toml::from_str(&raw).unwrap();
        let mut keys = Vec::new();
        effective_keys(&val, "", &mut keys);
        keys.sort();
        assert_eq!(
            keys,
            vec![
                "backup.interval_secs",
                "backup.keep",
                "backup.strategy",
                "server.bind",
                "storage.data_dir",
            ],
            "config.example.toml 生效键集必须冻结（新增键请进 config.server.example.toml\
             或以注释示例）"
        );
        // 反序列化到 ServeConfig 也走通：缺省 backend=sqlite（M1 行为不变）
        let cfg: ServeConfig = toml::from_str(&raw).unwrap();
        assert_eq!(cfg.storage.backend, "sqlite");
    }

    /// M82：chat_small/vision 缺省 None（零漂移）；配齐时逐字段解析。
    /// （配齐侧经 parse_cfg 走 ServeConfig：`[llm]` 是根表键，直接
    /// `from_str::<LlmCfg>` 会被 serde 当未知键忽略而全 None——同 mod
    /// 既有 llm 段用例同口径经 `cfg.llm` 断言。）
    #[test]
    fn llm_cfg_small_and_vision_parse() {
        let none: LlmCfg = toml::from_str("").unwrap();
        assert!(none.chat_small.is_none() && none.vision.is_none());
        let cfg = parse_cfg(
            r#"
[llm]
[llm.chat]
base_url = "http://m:1/v1"
model = "main"
[llm.chat_small]
base_url = "http://s:2/v1"
model = "small"
api_key = "k"
[llm.vision]
base_url = "http://v:3/v1"
model = "vlm"
"#,
        );
        assert_eq!(cfg.llm.chat_small.as_ref().unwrap().model, "small");
        assert_eq!(cfg.llm.vision.as_ref().unwrap().model, "vlm");
    }

    /// PG 部署模板（M3-4 交付物）：占位 dsn 可解析，backend/max_pool 就位。
    #[test]
    fn server_example_template_parses() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../config.server.example.toml"
        );
        let raw = std::fs::read_to_string(path).unwrap();
        let cfg: ServeConfig = toml::from_str(&raw).unwrap();
        assert_eq!(cfg.storage.backend, "postgres");
        assert!(cfg.storage.postgres.dsn.is_some(), "模板应带 dsn 占位");
        assert!(cfg.storage.postgres.max_pool >= 1);
    }

    /// M54 SEC-4 静态断言：集群形态 nginx 样例的 access log 不落 query
    /// string。`?token=<t>` 是浏览器登录官方姿势，`$request`（完整请求
    /// 行，含 query string）出现在 log_format = 明文 token 进日志文件。
    /// 断言面精确到 **log_format 指令段**（自 `log_format` 起至 `;` 止）
    /// ——`$request` 在别处出现不违规（如未来加 `proxy_set_header
    /// X-Original-Request` 之类）；同因 `$args`/`$query_string` 一并禁
    /// （三者是仅有的带 query string 的内建变量）。缺省 `combined`
    /// 格式记 `$request`，故还断言 log_format 必须显式在场。
    #[test]
    fn cluster_nginx_log_format_omits_query_string() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../environments/cluster/nginx.conf"
        );
        let raw = std::fs::read_to_string(path).unwrap();
        // 抽取每个 log_format 指令段（跨行安全：吃到分号为止）
        let mut spans: Vec<&str> = Vec::new();
        let mut rest = raw.as_str();
        while let Some(i) = rest.find("log_format") {
            let after = &rest[i..];
            let end = after
                .find(';')
                .expect("environments/cluster/nginx.conf 的 log_format 指令须以 ; 结束");
            spans.push(&after[..end]);
            rest = &after[end..];
        }
        assert!(
            !spans.is_empty(),
            "nginx.conf 必须显式声明 log_format（缺省 combined 记 $request = 明文 token 落日志）"
        );
        for span in &spans {
            assert!(
                span.contains("$uri"),
                "log_format 须记 $uri（归一化路径，不含 query string）：{span}"
            );
            for banned in ["$request", "$args", "$query_string"] {
                assert!(
                    !span.contains(banned),
                    "log_format 不得记录带 query string 的变量 {banned}（?token= 明文凭证落日志）：{span}"
                );
            }
        }
    }

    // ---- 工厂：backend 分流与报错文案（R-M3-1：明确报错，不静默回退） ----

    /// 三态其三：backend=postgres 而 dsn 缺失 → 明确报错（不碰 PG 即可断言）。
    #[tokio::test]
    async fn factory_postgres_without_dsn_errors_clearly() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = cfg_with_data_dir(dir.path());
        cfg.storage.backend = "postgres".into();
        cfg.storage.postgres.dsn = None;
        let err = match open_lingtai(&cfg).await {
            Ok(_) => panic!("backend=postgres 无 dsn 必须报错，不得回退 sqlite"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(msg.contains("dsn"), "报错应指明缺 dsn：{msg}");
        assert!(msg.contains("postgres"), "{msg}");
        assert!(msg.contains("回退"), "报错应注明不回退：{msg}");
    }

    /// 未知 backend 取值：明确报错（拼写错误不得静默落到 sqlite）。
    #[tokio::test]
    async fn factory_unknown_backend_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = cfg_with_data_dir(dir.path());
        cfg.storage.backend = "mysql".into();
        let err = match open_lingtai(&cfg).await {
            Ok(_) => panic!("未知 backend 必须报错"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(msg.contains("mysql"), "报错应回显取值：{msg}");
        assert!(msg.contains("sqlite") && msg.contains("postgres"), "{msg}");
    }

    /// 缺省 sqlite 走通全路径（M1 行为不动）：开库 + 快照 .db + dims 透传
    /// （缺省 1024：维度不符的查询向量被 R-M3-6 守卫明确拒绝）。
    #[tokio::test]
    async fn factory_sqlite_default_opens_and_wires_dims() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = cfg_with_data_dir(dir.path());
        let (lt, kind) = open_lingtai(&cfg).await.unwrap();
        assert_eq!(kind, StorageKind::Sqlite);
        let err = lt
            .store
            .knn(
                &[0.1, 0.2, 0.3],
                1,
                &lingtai_core::backend::KnnFilter::visible(),
            )
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("dims"),
            "缺省 dims=1024 应透传到后端（R-M3-6）：{err:#}"
        );
        let snap = lt.snapshot().await.unwrap();
        assert!(
            snap.file_name().unwrap().to_string_lossy().ends_with(".db"),
            "sqlite 快照应保持 .db"
        );
    }

    /// PG 工厂集成（挂 LINGTAI_TEST_PG_DSN，未设 skip-warn）：自建独立临时库
    /// ——lingtai-core 的 PG 用例共享 lingtai_test 且以**进程内**锁串行，
    /// 跨 crate 测试进程无法共享该锁，独立库杜绝互踩。M16：该容器
    ///（pgvector:pg16，无 pg_search）显式 `bm25_backend = "tantivy"`
    /// 逃生舱（= M16 前现状；pg_search 主路径工厂由 pg.rs 的
    /// pgsearch 容器用例承载）。
    #[tokio::test]
    async fn factory_pg_backend_integration_env_gated() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，PG 工厂集成用例跳过");
            return;
        };
        let admin = sqlx::PgPool::connect(&dsn).await.unwrap();
        let db = format!("lingtai_test_serve_{}", std::process::id());
        sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
            .execute(&admin)
            .await
            .unwrap();
        sqlx::query(&format!("CREATE DATABASE {db}"))
            .execute(&admin)
            .await
            .unwrap();
        let isolated = dsn
            .rsplit_once('/')
            .map(|(prefix, _)| format!("{prefix}/{db}"))
            .expect("LINGTAI_TEST_PG_DSN 非 URL 形");

        let mut cfg = ServeConfig::default();
        cfg.storage.backend = "postgres".into();
        cfg.storage.postgres.dsn = Some(isolated);
        cfg.storage.postgres.max_pool = 2;
        // M16：15436 容器无 pg_search——显式 tantivy 逃生舱（R-M16-1 前
        // 现状；缺省 pg_search 会在该容器上启动报错）
        cfg.storage.postgres.bm25_backend = "tantivy".into();
        // M25 真用例探活注记（模板，两处同款）：真 PG 用例若尾部
        // DROP FORCE / 掐断守卫连接——不置 guard_probe_secs = 0 则
        // 下一拍探活生产闭包 exit(1) 杀掉整个测试进程（闭包不可注入），
        // 症状是测试进程消失而非断言失败；置 0 = 逃生舱用法，探活
        // 判定逻辑由 lingtai-core 的注入回调用例回归。本用例末尾即
        // DROP DATABASE WITH (FORCE) 掐断守卫——正是该形态，必须置 0。
        cfg.storage.postgres.guard_probe_secs = 0;
        cfg.llm.embedding = Some(EmbedCfg {
            base_url: "http://127.0.0.1:9/v1".into(),
            model: "test-embed".into(),
            api_key: None,
            dims: Some(2),
            query_prefix: None,
        });
        let dir = tempfile::tempdir().unwrap();
        cfg.storage.data_dir = dir.path().display().to_string();

        let (lt, kind) = open_lingtai(&cfg)
            .await
            .expect("backend=postgres + dsn 应连上（独立临时库）");
        assert_eq!(kind, StorageKind::Postgres);

        // M4-B3：PG 后端经 /api/* 中间件上报 x-lingtai-storage: postgres
        // （oneshot 直驱 build_router，与 sqlite 侧集成测试同一断言口径）
        {
            use tower::ServiceExt;
            let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
            let app = build_router(AppState {
                lt: Arc::clone(&lt),
                governance: governance::GovernanceGate::default(),
                l0: l0::GenState::default(),
                mcp: MemServer {
                    backend,
                    default_scope: "personal:default".into(),
                    skills_supply: true,
                },
                ldap: None,
                ldap_verifier: None,
                rate_limiter: None,
                oauth: None,
            });
            let resp = app
                .oneshot(
                    axum::extract::Request::builder()
                        .uri("/api/index?max_lines=1")
                        .body(axum::body::Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), 200);
            assert_eq!(
                resp.headers()
                    .get("x-lingtai-storage")
                    .and_then(|v| v.to_str().ok()),
                Some("postgres"),
                "PG 后端应上报 x-lingtai-storage: postgres"
            );
        }

        // dims 经工厂透传（R-M3-6）：[llm.embedding] dims=2 → 维度不符报错
        let err = lt
            .store
            .knn(
                &[0.1, 0.2, 0.3],
                1,
                &lingtai_core::backend::KnnFilter::visible(),
            )
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("dims"),
            "dims=2 应透传到 PG 后端：{err:#}"
        );

        // 数据面通：add → get（独立库，写不入共享测试库）
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: "personal:hjx".into(),
                title: Some("工厂集成".into()),
                body: "PG 工厂集成测试正文".into(),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
            })
            .await
            .unwrap();
        assert!(lt.get(&m.id).await.unwrap().is_some());

        drop(lt);
        sqlx::query(&format!("DROP DATABASE {db} WITH (FORCE)"))
            .execute(&admin)
            .await
            .unwrap();
    }

    // ---- 启动能力日志（M3-4） ----

    #[test]
    fn storage_capability_line_matches_backend() {
        assert_eq!(
            storage_capability_line(StorageKind::Sqlite),
            "storage=sqlite vectors=sqlite-vec"
        );
        assert_eq!(
            storage_capability_line(StorageKind::Postgres),
            "storage=postgres vectors=pgvector"
        );
    }

    /// M20 守卫日志行内容锁定：字面量断言（非同源 format! 重放）——
    /// core 换 key 而忘改文案/反之，此测试即红。M49：行附 role
    /// （spec §2 持锁角色 = 调度器持有者，worker/all 可辨）。
    #[test]
    fn guard_lock_line_locks_key_hex() {
        assert_eq!(
            guard_lock_line(ServerRole::All),
            "advisory lock acquired (key 0x4c494e4754410014, role=all)"
        );
        assert_eq!(
            guard_lock_line(ServerRole::Worker),
            "advisory lock acquired (key 0x4c494e4754410014, role=worker)"
        );
    }

    // ---- M15：[auth] 段收窄（R-M15-3 → M50 R-M50-I1）+ DB 双源身份（R-M15-2） ----

    /// `[auth]` 段探测：段缺失 → `None`（现状兼容）；空段 →
    /// `Some(AuthSection { ldap: None })`（仍触发 M15 启动报错，见
    /// [`reject_removed_auth_section`]）；旧 tokens/admins 等键 → M50 起
    /// `deny_unknown_fields` 在 TOML 解析层即拒（M50 前是解析吞下 +
    /// 启动报错——现为解析即报错，更早且指名键）。
    #[test]
    fn config_auth_section_presence_detection() {
        assert_eq!(ServeConfig::default().auth, None);
        let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
        assert_eq!(cfg.auth, None, "段缺失 = None（现状兼容）");
        // 空段也算出现（[auth] 一行即触发启动报错）
        let cfg = parse_cfg("[auth]\n");
        assert_eq!(
            cfg.auth,
            Some(AuthSection {
                ldap: None,
                oauth: None
            }),
            "空段 = 段出现（ldap 未配 → M15 路径）"
        );
        // 旧形态：未知键 TOML 解析层即拒（R-M50-I1 窄结构）
        let err = toml::from_str::<ServeConfig>("[auth]\nadmins = [\"root\"]\n").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("admins"), "报错指名未知键：{msg}");
        // 旧 [auth.tokens] 形态仍报错（零漂移——报错时机前移到解析层）
        let err =
            toml::from_str::<ServeConfig>("[auth.tokens]\ntok-alice = \"alice\"\n").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("tokens"), "旧 [auth.tokens] 解析即拒：{msg}");
    }

    /// `[auth]` 段启动报错（R-M15-3）：文案含迁移指引关键词——已移除声明、
    /// bootstrap 超管入口、POST /api/users 重建路径、UI /users 页（Task B
    /// 落地后该指引真实可走——启动指引文案自愈确认）、README 指引；段缺失
    /// 时该检查静默通过（鉴权关态不受扰）。M50 起 `[auth.ldap]` 在场 = 合法
    /// 新形态，不再视为旧段残留（M15 报错只收空段）。
    #[test]
    fn reject_removed_auth_section_message_guides_migration() {
        let mut cfg = ServeConfig::default();
        assert!(
            reject_removed_auth_section(&cfg).is_ok(),
            "段缺失 = 现状兼容"
        );
        cfg.auth = Some(AuthSection {
            ldap: None,
            oauth: None,
        });
        let msg = format!("{:#}", reject_removed_auth_section(&cfg).unwrap_err());
        for kw in [
            "[auth]",
            "已移除",
            "auth_token",
            "POST /api/users",
            "UI /users 页",
            "README",
        ] {
            assert!(msg.contains(kw), "报错应含指引关键词 {kw:?}：{msg}");
        }
        // [auth.ldap] 在场 → M15 检查放行（ldap 合法性归 validate_ldap）
        cfg.auth = Some(AuthSection {
            ldap: Some(LdapCfg::default()),
            oauth: None,
        });
        assert!(
            reject_removed_auth_section(&cfg).is_ok(),
            "[auth.ldap] 在场 = 新合法形态，不触发 M15 报错"
        );
    }

    // ---- M50 Task 2：[auth.ldap] 配置段解析 + 启动校验（Task 4 扩至六条） ----

    /// 直解 `[auth.ldap]` 段取 [`LdapCfg`]（测试三共用）。
    fn ldap_of(toml: &str) -> LdapCfg {
        parse_cfg(toml)
            .auth
            .expect("[auth] 段出现")
            .ldap
            .expect("[auth.ldap] 子段出现")
    }

    /// 合法直绑形态：最小段（url + dn_template）直解——其余键缺省
    /// （starttls=false / timeout_secs=5 / service 形态四键全 None），
    /// [`validate_ldap`] 放行。
    #[test]
    fn config_auth_ldap_direct_bind_form_parses() {
        let ldap = ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com:389\"\n\
             dn_template = \"uid={login},ou=people,dc=example,dc=com\"\n",
        );
        assert_eq!(ldap.url, "ldap://ldap.example.com:389");
        assert_eq!(
            ldap.dn_template.as_deref(),
            Some("uid={login},ou=people,dc=example,dc=com")
        );
        assert!(!ldap.starttls, "starttls 缺省 false");
        assert_eq!(ldap.timeout_secs, 5, "timeout_secs 缺省 5");
        assert_eq!(ldap.service_dn, None);
        assert_eq!(ldap.service_password, None);
        assert_eq!(ldap.user_base, None);
        assert_eq!(ldap.user_filter, None);
        assert!(validate_ldap(&ldap).is_ok(), "直绑最小形态合法");
    }

    /// 合法搜索形态：service 四键齐全 + starttls + 自定 timeout 直解放行；
    /// dn_template 不配（两形态互斥由校验②守，见下一用例）。
    #[test]
    fn config_auth_ldap_search_form_parses() {
        let ldap = ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com:389\"\nstarttls = true\n\
             timeout_secs = 10\nservice_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
        );
        assert!(ldap.starttls);
        assert_eq!(ldap.timeout_secs, 10);
        assert_eq!(ldap.dn_template, None, "搜索形态不配 dn_template");
        assert_eq!(
            ldap.service_dn.as_deref(),
            Some("cn=lingtai,ou=apps,dc=example,dc=com")
        );
        assert_eq!(ldap.service_password.as_deref(), Some("change-me"));
        assert_eq!(
            ldap.user_base.as_deref(),
            Some("ou=people,dc=example,dc=com")
        );
        assert_eq!(ldap.user_filter.as_deref(), Some("(uid={login})"));
        assert!(validate_ldap(&ldap).is_ok(), "搜索形态四键齐全合法");
    }

    /// 启动校验①至④各一例（⑤⑥见后续用例）（`toml::from_str::<ServeConfig>` 直解后
    /// [`validate_ldap`] 拒；`effective_auth_token` 先例——配置错误不得
    /// 静默，文案含键名与修复指引自助）：① url 空；② dn_template 与
    /// service_* 同配；③ service 形态缺 base 或 filter；④ ldaps:// 且
    /// starttls。
    #[test]
    fn validate_ldap_rejects_four_misconfigurations() {
        // ① url 空（缺键取缺省空串；显式空串同罪）
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\ndn_template = \"uid={login},dc=example,dc=com\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("url"), "① 报错指名 url：{err}");
        assert!(err.contains("空"), "① 报错说明空值：{err}");
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"\"\ndn_template = \"uid={login},dc=example,dc=com\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("url"), "① 显式空串同拒：{err}");

        // ② dn_template 与 service_* 同配（两形态互斥）
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("dn_template"), "② 报错指名 dn_template：{err}");
        assert!(err.contains("service"), "② 报错指名 service 形态：{err}");

        // ③ service 形态缺 user_base / 缺 user_filter（三键同进同出）
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_filter = \"(uid={login})\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("user_base"), "③ 缺 base 报错指名：{err}");
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("user_filter"), "③ 缺 filter 报错指名：{err}");

        // ④ ldaps:// 且 starttls（TLS 双重封装冗余且多数服务器拒）
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldaps://ldap.example.com:636\"\nstarttls = true\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("ldaps"), "④ 报错指名 ldaps：{err}");
        assert!(err.contains("starttls"), "④ 报错指名 starttls：{err}");
        // 边界对照：ldaps 不开 starttls、ldap:// 开 starttls 均合法
        assert!(
            validate_ldap(&ldap_of(
                "[auth.ldap]\nurl = \"ldaps://ldap.example.com:636\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
            ))
            .is_ok()
        );
        assert!(
            validate_ldap(&ldap_of(
                "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\nstarttls = true\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
            ))
            .is_ok()
        );
    }

    /// 小修①（M50 Task 3 审查带下，裁定已定）：第③条如实化——只强制
    /// `user_base`/`user_filter`（搜索定位用户 DN 的必备键）；匿名搜索
    /// 形态有意允许：`user_base` + `user_filter` 无 `service_dn` 可跑
    /// 匿名 search、`service_dn` 无 `service_password` 可匿名服务 bind
    /// （两键配则同配）。报错文案不再宣称 service 四键「同进同出/
    /// 缺一不可」。
    #[test]
    fn validate_ldap_allows_anonymous_search_forms() {
        // 匿名 search：user_base + user_filter，无 service_dn/password
        assert!(
            validate_ldap(&ldap_of(
                "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
                 user_base = \"ou=people,dc=example,dc=com\"\n\
                 user_filter = \"(uid={login})\"\n",
            ))
            .is_ok(),
            "匿名 search 形态有意允许"
        );
        // 匿名服务 bind：service_dn 无 service_password
        assert!(
            validate_ldap(&ldap_of(
                "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
                 service_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
                 user_base = \"ou=people,dc=example,dc=com\"\n\
                 user_filter = \"(uid={login})\"\n",
            ))
            .is_ok(),
            "service_dn 无 password 可匿名服务 bind"
        );
        // 缺 user_base 的报错如实：指名必备键，不再称 service 四键
        // 「同进同出/缺一不可」
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("user_base"), "报错指名缺失键：{err}");
        assert!(
            !err.contains("同进同出") && !err.contains("缺一不可"),
            "不再误称 service 四键缺一不可：{err}"
        );
    }

    /// 小修（M50 Task 4 审查带下，已裁定）：⑤ 绑定形态必选一——只配
    /// `url`（`dn_template` / `service_dn` / `user_base`+`user_filter`
    /// 均不在场）的退化形态启动即拒（该形态每次登录恒 Unreachable——
    /// 无从定位用户 DN）；⑥ 孤儿 `service_password`（有 password 无
    /// `service_dn`）启动即拒——匿名形态 = `service_dn` 无 password
    /// 仍合法（对称方向不放开）。附：② 文案扫尾（「配齐 service 四键」
    /// → 与③「匿名形态合法」语义一致）。
    #[test]
    fn validate_ldap_requires_binding_form_and_rejects_orphan_service_password() {
        // ⑤ 只配 url：无任何绑定形态 → 拒（文案指名三形态）
        let err = validate_ldap(&ldap_of("[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n"))
            .unwrap_err();
        for kw in ["绑定形态", "dn_template", "user_base"] {
            assert!(err.contains(kw), "⑤ 报错指名 {kw:?}：{err}");
        }
        // ⑤ 边界：附带 starttls/timeout 仍无形态 → 同拒
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\nstarttls = true\n\
             timeout_secs = 10\n",
        ))
        .unwrap_err();
        assert!(err.contains("绑定形态"), "⑤ 非键形态附件不豁免：{err}");

        // ⑥ 孤儿 service_password（匿名搜索 + 遗留密码）→ 拒
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_password = \"change-me\"\n\
             user_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
        ))
        .unwrap_err();
        for kw in ["service_password", "service_dn"] {
            assert!(err.contains(kw), "⑥ 报错指名成对键 {kw:?}：{err}");
        }
        // ⑥ 对称方向：service_dn 无 service_password 合法（既有小修①用例
        // 已锁，此处反向钉：补上 password 即放行）
        assert!(
            validate_ldap(&ldap_of(
                "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
                 service_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
                 service_password = \"change-me\"\n\
                 user_base = \"ou=people,dc=example,dc=com\"\n\
                 user_filter = \"(uid={login})\"\n",
            ))
            .is_ok(),
            "成对 service 键合法"
        );

        // ② 文案扫尾：不再称「配齐 service 四键」（匿名形态合法，与③一致）
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
        ))
        .unwrap_err();
        assert!(!err.contains("四键"), "② 文案不称四键：{err}");
        assert!(
            err.contains("user_base"),
            "② 指引含搜索必备键（匿名形态合法语义）：{err}"
        );
    }

    /// 小修②（M50 Task 3 审查带下）：`ldaps://` 前缀判断大小写不敏感
    /// ——URL scheme 按 RFC 3986 大小写不敏感，`LDAPS://` 此前逃逸
    /// 第④条校验（ldap3/url 解析侧 scheme 归一小写，校验侧须同口径）。
    #[test]
    fn validate_ldap_ldaps_check_is_case_insensitive() {
        let err = validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"LDAPS://ldap.example.com:636\"\nstarttls = true\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
        ))
        .unwrap_err();
        assert!(err.contains("ldaps"), "④ 大写 scheme 同拒：{err}");
        // 对照：大写 LDAPS 不开 starttls 合法
        assert!(
            validate_ldap(&ldap_of(
                "[auth.ldap]\nurl = \"LDAPS://ldap.example.com:636\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
            ))
            .is_ok()
        );
    }

    /// `[auth.ldap]` 段内未知键解析即拒（`deny_unknown_fields`——拼写错误
    /// 不得静默吞键，与 `[auth]` 段面同口径）。
    #[test]
    fn config_auth_ldap_unknown_key_rejected() {
        let err = toml::from_str::<ServeConfig>("[auth.ldap]\nurl = \"ldap://x\"\nport = 389\n")
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("port"), "报错指名未知键：{msg}");
    }

    /// 启动装配面接线（[`effective_auth_identities`]，挂
    /// `effective_auth_token` 先例旁）：`[auth.ldap]` 非法 → 启动明确报错
    /// （六条文案透传）；合法 `[auth.ldap]` → M15 检查放行、无 auth_token
    /// 时鉴权仍关（配置面与 token 身份装配正交——认证逻辑后续 task 接线）。
    #[tokio::test]
    async fn effective_auth_identities_validates_ldap_section_at_startup() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // 非法（① url 空）→ 启动明确报错
        let cfg = parse_cfg("[auth.ldap]\ndn_template = \"uid={login},dc=x\"\n");
        let err = effective_auth_identities(&cfg, &lt).await.unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("url"), "校验文案须透传到启动报错：{msg}");
        // 合法 → 放行（无 auth_token → 鉴权关，现状兼容）
        let cfg = parse_cfg(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
        );
        assert!(
            effective_auth_identities(&cfg, &lt)
                .await
                .unwrap()
                .is_none(),
            "合法 [auth.ldap] 不触发 M15 报错；鉴权开关仍由 auth_token 决定"
        );
    }

    /// DB 双源身份装配（R-M15-2）：无 auth_token → None（无鉴权零漂移）；
    /// 有 → bootstrap 恒超管 "default"（常量时间比较）+ users 表 token
    /// 解析出对应用户（is_admin = 超管）；撞值不炸、bootstrap 优先。
    /// （[auth] 段先行报错由 [`reject_removed_auth_section`] 单测锁定，
    /// 此处走空配置 + 显式 auth_token 两态。）
    #[tokio::test]
    async fn effective_auth_identities_db_backed_two_sources() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        // 关：无 auth_token → None（无鉴权模式零漂移）
        let cfg = ServeConfig::default();
        assert!(
            effective_auth_identities(&cfg, &lt)
                .await
                .unwrap()
                .is_none(),
            "无 auth_token = 鉴权关（现状兼容）"
        );

        // 开：bootstrap 超管 + users 表双源
        let mut cfg = ServeConfig::default();
        cfg.server.auth_token = Some("tok-boot".into());
        lt.store
            .create_user("alice", &auth::sha256_hex("tok-alice"), false, None)
            .await
            .unwrap();
        lt.store
            .create_user("root-u", &auth::sha256_hex("tok-root"), true, None)
            .await
            .unwrap();
        let ids = effective_auth_identities(&cfg, &lt).await.unwrap().unwrap();
        // bootstrap：恒超管 default
        assert_eq!(
            ids.resolve("tok-boot").await,
            Some(auth::AuthContext {
                user: "default".into(),
                is_super: true
            }),
            "bootstrap token 命中 → 超管 default（R-M15-2）"
        );
        // users 表：普通用户 / is_admin 超管 / 未知 token
        let alice = ids.resolve("tok-alice").await.unwrap();
        assert_eq!(alice.user, "alice");
        assert!(!alice.is_super, "is_admin=false → 非超管");
        let root = ids.resolve("tok-root").await.unwrap();
        assert_eq!(root.user, "root-u");
        assert!(root.is_super, "is_admin=true → 超管旁路 ACL");
        assert_eq!(ids.resolve("nope").await, None);

        // 撞值：用户 token 与 bootstrap 相同 → 启动不炸，认证 bootstrap 优先
        lt.store
            .create_user("clash", &auth::sha256_hex("tok-boot"), true, None)
            .await
            .unwrap();
        let ids = effective_auth_identities(&cfg, &lt).await.unwrap().unwrap();
        assert_eq!(
            ids.resolve("tok-boot").await,
            Some(auth::AuthContext {
                user: "default".into(),
                is_super: true
            }),
            "撞值认证以 bootstrap 超管优先（warn 已在启动侧打出）"
        );
    }

    // ---- 反馈隔离级（[dream.feedback]）配置面 ----

    /// 段缺失/键缺失 = 缺省（floor 0 = 整级关零漂移；actors 2；window 7d）；
    /// 显式配置完整解析。
    #[test]
    fn dream_feedback_cfg_defaults_and_parses() {
        assert_eq!(
            parse_cfg("").dream.feedback,
            DreamFeedbackCfg {
                rejected_floor: 0,
                actors_floor: 2,
                window_days: 7,
            }
        );
        let cfg =
            parse_cfg("[dream.feedback]\nrejected_floor = 3\nactors_floor = 4\nwindow_days = 14\n");
        assert_eq!(cfg.dream.feedback.rejected_floor, 3);
        assert_eq!(cfg.dream.feedback.actors_floor, 4);
        assert_eq!(cfg.dream.feedback.window_days, 14);
    }
}
