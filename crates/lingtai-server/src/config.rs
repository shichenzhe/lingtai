//! serve 配置面：TOML 反序列化结构体族（全部段可缺省，未知键/非法值
//! 解析即拒——配置语义明确铁则）+ 启动校验；[`crate::run`] 启动消费。

use lingtai_identity::ldap::LdapCfg;
use lingtai_llm::{ChatCfg, EmbedCfg, RerankerCfg};
use lingtai_search::timeannot::TranscriptRender;

use crate::governance;
use crate::oauth;

/// 服务配置（TOML 反序列化；全部字段可缺省，见 [`ServeConfig::default`]）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServeConfig {
    pub server: ServerCfg,
    /// `[auth]` 段（由 `[auth.ldap]` 复活，窄结构）：
    /// `None` = 段缺失（现状兼容）；`Some` 且 ldap 子段缺失（空段）→
    /// 既有启动报错路径；`Some(ldap)` → [`validate_ldap`] 六条校验。
    pub auth: Option<AuthSection>,
    pub storage: StorageCfg,
    pub backup: BackupCfg,
    pub llm: LlmCfg,
    pub dream: DreamCfg,
    pub search: SearchCfg,
    /// 写入门禁（spec §12.8-3；整段可缺省 = 空列表 = 现状直通）。
    pub governance: governance::GovernanceCfg,
    /// 生成物配置（spec §12.9-2；整段可缺省 = 缺省值）。
    /// 字段名 `r#gen`（`gen` 是 Rust 2024 保留字）；TOML 节名 `gen`。
    pub r#gen: GenCfg,
    /// 增量采集配置（`[ingest]`，spec 2026-11-23 §7；整段可缺省 = 缺省值）。
    pub ingest: IngestCfg,
    /// webhook 投递调度参数（`[webhook]`，spec 2026-11-27；整段可
    /// 缺省 = 缺省值——订阅本身在 webhooks 表动态管理，此处只承载调度
    /// 参数）。
    pub webhook: WebhookCfg,
    /// transcripts 保留策略（`[transcripts]`，spec 2026-11-28；整段
    /// 可缺省 = 缺省值——**硬默认启用**，用户裁定）。
    pub transcripts: TranscriptsCfg,
    /// MCP 面配置（`[mcp]`，spec §3.3；整段可缺省 = 缺省值）。
    pub mcp: McpCfg,
    /// prospective memory 到期触发扫描（`[prospective]`，spec
    /// 2026-12-01；整段可缺省 = 缺省 60 开——无到期行零事件零日志，
    /// 事实零漂移）。
    pub prospective: ProspectiveCfg,
    /// dream 产出遥测门（`[monitor]`，spec 2026-12-07-monitor-sched；
    /// 整段可缺省 = 缺省开——无越界零事件零日志，事实零漂移）。
    pub monitor: MonitorCfg,
    /// events 分级保留（`[events_retention]`，spec 2026-12-08-events-retention；
    /// 整段可缺省 = 缺省开——白名单制，稳态零清理零事件零日志）。
    pub events_retention: EventsRetentionCfg,
    /// 机密主密钥（`[security]`，整段可缺省——缺省落
    /// `<data_dir>/secrets.key` 自动生成）。
    pub security: SecurityCfg,
}

/// `[security]` 段：库内机密（系统设置保存的模型 API Key）的加密主
/// 密钥。缺省不配 = `<data_dir>/secrets.key`（首次保存时自动生成，
/// 0600，须随数据库一并备份）；容器 / 多节点部署数据目录不持久时须
/// 显式配置，否则重启后已存设置无法解密。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecurityCfg {
    /// 32 字节主密钥：64 位 hex 或 base64。
    pub secrets_key: Option<String>,
}

/// transcripts 保留策略配置（`[transcripts]`，spec 2026-11-28）：
/// 原始会话层自动过期（tombstone 化——内容清、行留驻保 `lt:t:` 指针
/// 链；两档豁免见 [`crate::retention_sched`]）。
///
/// **硬默认**：`retention_days` 缺省 30（业界锚点：Claude
/// Code 本地转录 `cleanupPeriodDays` 30 天默认/云端 30 天；Codex
/// Chronicle 帧 >6h；Copilot 记忆 90 天分层）——段缺失即生效，旧库升级
/// 后首轮清理即清 30 天前存量（首轮前启动日志打存量预警；export
/// 是逃生舱）。`retention_days = 0` = 显式关闭（不 spawn 清理循环）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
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

/// prospective memory 到期触发扫描配置（`[prospective]`，spec
/// 2026-12-01）：周期扫描 `trigger_at` 到期的 active 记忆行并 fire
/// `memory.due` 事件（core [`StoreBackend::fire_due_triggers`] 单事务
/// 落事件——webhook/listen/REST events 消费面，spec §五）。
///
/// **缺省 60 开**（「写入即生效」产品直觉——dream 调度器缺省开先例）：
/// 无到期行零查询零事件零日志 = 事实零漂移；`scan_secs = 0` = 显式
/// 关闭（不进循环，同 dream `schedule_secs=0` 语义）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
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

/// dream 产出遥测门配置（`[monitor]`，spec 2026-12-07-monitor-sched）：
/// 消费 events 表 `dream.encode` 事件的 SPC 收窄版——单 EWMA + 固定
/// 阈值，**无自动调参**（跨域借鉴 A 桶裁决：复杂异常检测 = 告警疲劳）。
///
/// **缺省开**（due/retention 先例）：无越界零事件零日志 = 事实零漂移；
/// `enabled = false` 或 `scan_secs = 0` = 显式关闭（不进循环）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MonitorCfg {
    /// 总开关（false = 不 spawn 遥测循环）。
    pub enabled: bool,
    /// 评估间隔（秒）；钳 ≥60（遥测非紧急面）。
    pub scan_secs: u64,
    /// Rule A：per-owner 连续零产出轮数阈值（≥1，消费侧钳）。
    pub zero_rounds: u32,
    /// Rule B：EWMA 平滑系数；(0,1]，NaN/±inf 启动校验拒。
    pub ewma_alpha: f64,
    /// Rule B：llm 错误率 EWMA 告警上限；[0,1]，NaN/±inf 启动校验拒。
    pub error_ratio_max: f64,
    /// 同 (rule, owner) 告警冷却（小时）；进程内存，重启重置。
    pub cooldown_hours: u64,
}

impl Default for MonitorCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            scan_secs: 600,
            zero_rounds: 2,
            ewma_alpha: 0.3,
            error_ratio_max: 0.8,
            cooldown_hours: 24,
        }
    }
}

/// events 分级保留配置（`[events_retention]`，spec
/// 2026-12-08-events-retention；Kafka log compaction / S3 lifecycle
/// 同构）：**白名单制**——仅清 `retire_days` 显式列入的 kind（未列入
/// 含未来新增事件常量默认永久，审计底账安全边）；`retire_days` 值 0 =
/// 该 kind 不清。**缺省开**：零配置单机 SQLite 文件无界增长是缺省痛点，
/// 缺省白名单 `{"memory.exposed": 30}`（exposed 明细在分母聚合后价值
/// 衰减）；`enabled = false` = 显式关闭（不进循环）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EventsRetentionCfg {
    /// 总开关（false = 不 spawn 保留循环）。
    pub enabled: bool,
    /// 清理循环间隔（秒）；钳 ≥600（治理日批非紧急面）。
    pub interval_secs: u64,
    /// 白名单：事件 kind → 保留天数（at 距今超此值 → 删）；0 = 不清。
    pub retire_days: std::collections::HashMap<String, u64>,
}

impl Default for EventsRetentionCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_secs: 86400,
            retire_days: std::collections::HashMap::from([("memory.exposed".to_string(), 30)]),
        }
    }
}

/// `[dream.decay_type_days]` 白名单启动校验（spec 2026-12-09）：键
/// 限衰减域三型（episodic/semantic/procedural）——user/feedback 恒不
/// 衰减是 store 契约铁则（stale_memories type IN 硬编码），越域配键
/// 即拒（fail-closed，拼错/越域立即暴露）。
pub fn validate_decay_type_days(cfg: &ServeConfig) -> anyhow::Result<()> {
    for k in cfg.dream.decay_type_days.keys() {
        if !matches!(k.as_str(), "episodic" | "semantic" | "procedural") {
            anyhow::bail!(
                "[dream.decay_type_days] 键 `{k}` 越域：白名单 = episodic / \
                 semantic / procedural（user/feedback 恒不衰减是契约铁则，\
                 不可经分层表开启）"
            );
        }
    }
    Ok(())
}

/// `[monitor]` 浮点键启动校验（`validate_dream_promote_floats` 同形态）：
/// `ewma_alpha` ∈ (0,1]、`error_ratio_max` ∈ [0,1]；NaN/±inf 一并拒
/// （is_finite 前置判——NaN 比较语义不可靠，不能只写区间包含）。
pub fn validate_monitor_floats(cfg: &ServeConfig) -> anyhow::Result<()> {
    let m = &cfg.monitor;
    let ok = m.ewma_alpha.is_finite()
        && m.ewma_alpha > 0.0
        && m.ewma_alpha <= 1.0
        && m.error_ratio_max.is_finite()
        && (0.0..=1.0).contains(&m.error_ratio_max);
    if ok {
        Ok(())
    } else {
        anyhow::bail!("[monitor] ewma_alpha 须在 (0,1]、error_ratio_max 须在 [0,1]（NaN/inf 拒）")
    }
}

/// 增量采集配置（`[ingest]`，spec 2026-11-23 §7）：定时扫描各 Agent 的
/// session 存储，静默后捕获新会话（ingest_sched 消费）。`agents` 空 =
/// 不 spawn 调度（控制意图明确——与 dream `schedule_secs=0` 同语义）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct IngestCfg {
    /// 启用的 adapter 名（agent wire 值；registry 按名解析，未知名 warn 跳过）。
    pub agents: Vec<String>,
    /// 扫描间隔（秒）；钳 ≥1。
    pub interval_secs: u64,
    /// 会话静默判定（秒）：文件 mtime 距今超过该值才算写完（进行中不采）。
    pub quiet_secs: u64,
    /// per-agent 扫描根覆盖（`[ingest.roots]` 段，键 =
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

/// `[ingest.roots]` → 调度器注入 map：启动面对配置中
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

/// `[webhook]` 段（spec 2026-11-27 §5 + 退避/死信）：投递调度
/// 参数——订阅清单在 webhooks 表（REST 动态管理），本段只承载节奏与
/// 护栏；`interval_secs` 钳 ≥1、`batch`/`max_attempts` 钳 ≥1、
/// `backoff_base_secs` 钳 ≥1。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebhookCfg {
    /// 投递轮询间隔（秒）；缺省 10。
    pub interval_secs: u64,
    /// 单订阅单轮最大拉取事件数；缺省 100。
    pub batch: u32,
    /// 单事件重投轮数上限（at-least-once；耗尽跳过 + `webhook.skipped`
    /// 事件可观测）；缺省 5。
    pub max_attempts: u64,
    /// 指数退避基间隔（秒）：失败后下次可试时刻 =
    /// now + min(base × 2^(attempts-1), cap)——等距重投改指数，接收方
    /// 喘息；钳 ≥1；缺省 10。
    pub backoff_base_secs: u64,
    /// 指数退避封顶（秒）；缺省 3600。
    pub backoff_cap_secs: u64,
    /// 连续 skip 死信阈值：达此值自动禁用订阅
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

/// MCP 面配置（`[mcp]`，spec §3.3；整段可缺省 = 缺省值）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpCfg {
    /// skills 供给开关：false 关闭 capabilities 广告、四个供给方法答
    /// method_not_found（企业自审场景）。
    pub skills_supply: bool,
}

impl Default for McpCfg {
    fn default() -> Self {
        Self {
            skills_supply: true,
        }
    }
}

/// `[auth]` 段（窄结构）：仅允许 `ldap`（含
/// `oauth`）子键——
/// `deny_unknown_fields` 使旧键（tokens/admins 等）与任何未知键在 TOML
/// 解析层即报错（此前为解析吞下 + 启动报错，报错时机前移且指名键）；
/// 段出现而无 ldap 子键（唯一到达形态 = 空段）仍走启动报错路径
/// （[`reject_removed_auth_section`]，文案与迁移指引不弱化）。旧 `[auth]
/// tokens`/`admins` 的语义由 users 表 + `POST /api/users` 承接（不做自动
/// 导入——账号由管理员显式重建，README 迁移 runbook）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthSection {
    /// LDAP 身份源（配置面；认证接线见 [`crate::login`]）。
    pub ldap: Option<LdapCfg>,
    /// 内置 OAuth AS 配置（配置面——JWT HS256 签发密钥与
    /// TTL；端点组/通道接线归后续 task，缺段 = 能力关闭零漂移）。
    pub oauth: Option<oauth::OAuthCfg>,
}

/// LLM 能力配置（可选；降级铁则：段缺失=能力关闭，不报错）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LlmCfg {
    pub chat: Option<ChatCfg>,
    /// 判别/抽取小模型：缺省 None → 判别 pass 走主
    /// chat（零漂移）；dream_sched 建 fallback。
    #[serde(default)]
    pub chat_small: Option<ChatCfg>,
    pub embedding: Option<EmbedCfg>,
    /// 精排（TEI `/rerank` 形状）；仅配置该段时启用。
    pub reranker: Option<RerankerCfg>,
    /// VLM 图片描述：docs 摄取内嵌图片引用识别；
    /// 缺省 None → 图片行原样保留（零漂移）。
    #[serde(default)]
    pub vision: Option<ChatCfg>,
}

/// 生成物配置（`[gen]`，spec §12.9-2；整段可缺省 = 缺省值，
/// 见 [`GenCfg::default`]）。当前消费方是会话摘要端点
/// `GET /api/l0`（运行态装配见 [`session_summary::GenState`]）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GenCfg {
    /// L0 会话摘要端点开关：false = `GET /api/l0` 404（配置性
    /// 关停 = 能力不存在——端点不撒谎，`lingtai generate` 侧降级省段）。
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

/// dream 离线固化配置（`[dream]`，可选）。编码级接
/// `schedule_secs`（逐 owner：owners = transcripts DISTINCT owner，
/// 各自 `enc:o:<owner>` 水位，落库 scope 经 `scope_of_owner(owner,
/// default_user)` 映射）；
/// 纠错级接 `audit_sample`
/// （每轮 encode 后同轮随机抽查的 active episodic 条数，0 = 关闭）；
/// 升级级接 `upgrade_scan`（每轮同轮扫描的最近 active
/// episodic 窗口条数，0 = 关闭升级级含批准对账）；归并级接
/// `merge_scan`（每轮同轮扫描的最近 active 记忆窗口条数，0 = 关闭
/// 归并级）；衰减级接 `decay_soft_days`/`decay_hard_days`（软降/
/// 硬提议的未访问天数阈值，单键 0 = 关该级，两参全 0 = 整级关闭——
/// 衰减级纯规则无 LLM，未配置 `llm.chat` 时也照常运行）。
/// 接 `redact`（LLM 管道敏感信息双重过滤，输入侧
/// +产出 body；decay 无 LLM 不接；false = 直通）。接 `profile`
/// （画像级开关，缺省开——逐 owner：各 owner 聚合
/// `scope_of_owner(owner)` 库的 user/feedback 型 active 记忆归纳画像，
/// 见 lingtai-dream profile 模块）。接
/// `invalidate_on_rewrite`（会话回退软失效联动开关，缺省开——false =
/// Rewrite 三态判定仍返回但不联动，见 spec §12.10-4）。接 `link`
///（链接级第七位参数，见 [`LinkCfg`]——整段缺省时链接级照跑缺省参数）。
/// 接 `audit_on_write`（on-write 横向对账开关，缺省开——encode
/// 每条新记忆入库后的同 scope 矛盾裁决，见 lingtai-dream cross_check）。
/// 接晋升级五键（spec §2.2：`promote`/`promote_scan`/
/// `promote_confidence_floor`/`generalize_confidence_floor`/
/// `promote_dedup_sim`——第八位 pass 的总开关/扫描窗/L1、L2 人审阈与
/// 前置查重下限，见字段注；缺省开的零漂移由 ACL 资格门保证——无
/// project ACL 行的部署晋升级全程零动作，spec §2.1）。接
/// `entity_graph`（实体图谱段 [`EntityGraphCfg`]——link 之后同轮的
/// 三元组抽取 pass；**缺省关**：逐记忆 LLM 调用的成本闸门须显式开启）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DreamCfg {
    /// 调度间隔（秒）；钳 ≥1。
    pub schedule_secs: u64,
    /// owner=="default" 的 dream 落库映射用户（`scope_of_owner`）：
    /// 未鉴权/单 token 部署的 transcripts 恒落 owner "default"，其编码落点、
    /// audit 指针反解（`owner_of_scope` 为本映射之逆）、画像级聚合库三处
    /// 同源消费本键——映射为 `personal:<default_user>`（**改前行为保持**，
    /// 配置过非 "default" 值的存量部署落点零漂移）；具名 owner
    /// 恒落 `personal:<owner>` 不受此键影响。水位键恒按原始 owner 命名
    /// 空间（`enc:o:<owner>` / `pf:o:<owner>`），映射只作用于落库 scope
    /// 与反解。缺省 "default"。
    pub default_user: String,
    /// 纠错级每轮随机抽查条数（无水位，每轮独立抽样；0 = 关闭纠错级）。
    pub audit_sample: usize,
    /// 质量分层审计每层配额（第十一位 pass，spec
    /// 2026-12-08-quality-audit：type 五层随机抽样 × LLM 三布尔评估，
    /// 纯读数落 `dream.quality` 聚合事件；0 = 整级关——纯 LLM 成本
    /// 闸门须显式开启，entity_graph 同款）。
    pub quality_sample: usize,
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
    /// type 分层衰减覆盖表（spec 2026-12-09-decay-type-days）：
    /// 衰减域三型（episodic/semantic/procedural）→ {soft_days,
    /// hard_days}（域外型 user/feedback 恒不衰减是 store 契约铁则，
    /// 配键启动拒）；缺省空表 = 全局两键语义零漂移——分层缺省不装
    /// （未校准的隐式分层 = 难审计），部署按读数配。
    #[serde(default)]
    pub decay_type_days: std::collections::BTreeMap<String, lingtai_dream::TypeDecayDays>,
    /// LLM 五级管道敏感信息脱敏：true = 送 LLM 的
    /// transcript/记忆文本与产出的 memory body 双重过滤（命中计报告
    /// `redacted`）；false = 直通。**缺省 true**（安全默认）。
    pub redact: bool,
    /// 画像级开关（spec §12.8-4；逐 owner）：true =
    /// merge 后同轮跑画像归纳（owners 集各自聚合 `scope_of_owner(owner)`
    /// 库的 user/feedback 型 active 记忆 → LLM 归纳 → 该库
    /// `lt:profile:<库用户段>` 单键 upsert 的 active user 型画像——
    /// spec §B1 自动批准）；false = 跳过。**缺省 true**。
    pub profile: bool,
    /// 会话回退软失效联动开关（spec §12.10-4）：true = capture 侧
    /// Rewrite 重捕获（回退/分叉/改写）后把旧 source 记忆批量置 conflict
    /// （软失效，版本链留快照可人工回滚）；false = 三态判定仍返回但
    /// **不执行联动**。**缺省 true**（缺省行为变化经用户显式批准记录
    /// 在案——spec §12.10-4 铁则例外裁定；既有测试与七脚本不覆盖
    /// Rewrite 重报场景，零漂移照绿为证）。
    pub invalidate_on_rewrite: bool,
    /// on-write 横向对账开关（spec 薄弱点②）：true = encode 每条
    /// 新记忆入库后同轮横向对账（同 scope 近邻检索 → 智能门 → LLM 矛盾
    /// 裁决——supersede 旧条归档 + `memories.approved`
    /// pipeline=audit_on_write 事件 / new_suspect 新条 conflict 进
    /// /review 安全阀，见 lingtai-dream cross_check 模块）；false = 钩子
    /// 整体短路（encode 路径逐字节零漂移）。**缺省 true**（有意
    /// 行为变更，用户授权链：薄弱点②推进——台账记翻案锚与成本 caveat）。
    pub audit_on_write: bool,
    /// 晋升级总开关（spec §2.2）：true = link 之后同轮跑
    /// [`lingtai_dream::promote_pass`]（L1 personal→project 晋升 + L2
    /// project→team 泛化，dream 第八位 pass）；false = 整体短路零漂移。
    /// **缺省 true**——缺省零漂移由 ACL 资格门保证：无 project ACL 行的
    /// 单用户/无鉴权部署 promote 全程零动作（spec §2.1 论证）。
    pub promote: bool,
    /// 晋升级每轮候选上限（spec §2.2；沿 `upgrade_scan` 先例——
    /// 无水位、每轮取最近 active 记忆窗口）。**缺省 500**；0 = 关闭
    /// 晋升级（pass 内部全零返回，稳态安静）。
    pub promote_scan: usize,
    /// L1 晋升低置信人审阈值（spec §2.2）：LLM 判 worth 而
    /// confidence < 此值 → 落 project 库 pending 人审（≥ 此值直接
    /// active）。**缺省 0.7**；消费时钳 [0,1]
    /// （[`DreamCfg::promote_floors`]），NaN 启动校验报错
    /// （[`validate_dream_promote_floats`]）。
    pub promote_confidence_floor: f64,
    /// L2 泛化低置信人审阈值（spec §3.2）：LLM 判
    /// org_level 而 confidence < 此值 → 落 team 库 pending 人审。
    /// **缺省 0.8**（比 L1 严——team 广播面更宽，误泛化代价更高）；
    /// 消费时钳 [0,1]，NaN 启动校验报错。
    pub generalize_confidence_floor: f64,
    /// L2 泛化默认人审（R-B15-3）：true → 泛化产物恒落 team 库
    /// pending 等人批（team 是全组织信任边界，晋升裁决留人；pending
    /// 落点连带跳过 on-write cross_check）；false 回旧径
    /// （confidence ≥ floor 直接 active）。**缺省 true**——与检索
    /// 默认可见集（R-B15-1）联动成闭环：批准前团队检索不到。
    pub generalize_require_approval: bool,
    /// 目标库前置查重相似度下限（spec §2.2；L1/L2 共用——无矩阵
    /// 证据不分裂键，spec §5.1 递延项）：目标库 knn top-1 相似度 ≥ 此值
    /// → deduped 跳过（不重写等价内容）。**缺省 0.6**；消费时钳 [0,1]，
    /// NaN 启动校验报错。
    pub promote_dedup_sim: f64,
    /// 链接级参数（spec §12.17）：`[dream.link]` 两键
    /// （[`LinkCfg`]）——整段缺省时链接级**照跑缺省参数**（行为可关的
    /// 语义在参数自身：top_n=0 关闭；降级铁则见 LinkCfg 字段注）。
    pub link: LinkCfg,
    /// encode 级 system prompt 覆盖：**缺省 None =
    /// 现行生产常量逐字零漂移**（缺省铁则）；配置值（空白串按缺省处理）
    /// 经调度器透传 [`lingtai_dream::encode_pass`] 的 prompt 选择点。
    /// 动机是消融跑数 D/H 臂的域适配 prompt（生产 prompt 是编码 Agent
    /// 会话口径，对 LoCoMo 等日常生活语料结构性输出 `[]`——T8 报告
    /// 发现一）：**方法学对照件非生产行为变更**，域适配值只进跑数
    /// EXTRA_TOML 与报告，config.example 仅注释示例（零生效键铁则）。
    pub encode_prompt: Option<String>,
    /// 实体图谱参数（spec 2026-11-24）：`[dream.entity_graph]` 两键
    /// （[`EntityGraphCfg`]）——link 之后同轮的三元组抽取 pass。
    /// **缺省关**（enabled=false）：实体抽取逐记忆一次 LLM 调用，
    /// 成本闸门须显式开启（对照：promote 缺省开靠 ACL 门零漂移——
    /// 本 pass 无等价资格门，缺省开即对全部水位后新 active 记忆收费）。
    pub entity_graph: EntityGraphCfg,
    /// 反馈隔离级（`[dream.feedback]` 子段）：消费端检索负反馈达阈 →
    /// conflict 隔离入人审队列。缺省 `rejected_floor=0` 整级关
    /// （零漂移——负反馈止于观测的现状即缺省态）。
    pub feedback: DreamFeedbackCfg,
}

/// `[dream.feedback]`（反馈隔离级）：`rejected_floor` 是主开关——
/// 0 = 整级关闭；distinct actors 去重计数防单点围剿；新鲜窗防陈年
/// 信号翻案。语义详见 `lingtai_dream::feedback`。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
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

/// `[dream.link]`（spec §12.17）：dream 第七位链接级的
/// 两阶段产边参数（候选 = 纯规则 knn，确认 = LLM 增强或降级规则边）。
/// 降级铁则：无 `[llm.chat]` → 候选降级规则边（weight 恒 0.5、reason
/// `rule:knn`）；无 `[llm.embedding]` → 链接级整体 skip（单次 warn，
/// 零写入零报错）；`top_n = 0` → 关闭链接级（零漂移面与
/// `audit_sample = 0` 同语义）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkCfg {
    /// 每条水位后新记忆取的 knn 候选邻居数（自身命中占一槽后取前 N）。
    /// **缺省 8**；0 = 关闭链接级。
    pub top_n: usize,
    /// 候选余弦下限：低于此分的近邻不成候选（纯规则分阈，无 LLM 参与
    /// 候选生成——「候选必须便宜且确定」）。**缺省 0.35**。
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

/// `[dream.entity_graph]`（spec 2026-11-24 实体图谱）：link 之后
/// 同轮的三元组抽取 pass 参数。**缺省关**——实体抽取逐记忆一次 LLM
/// 调用，无 promote 式 ACL 等价资格门兜底，缺省开即对全部水位后新
/// active 记忆收费，故成本闸门须显式开启；开启后无 `[llm.chat]` 时
/// pass 内部自 skip（`skipped_reason = "no chat"`，单次 warn 稳态安静）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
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

/// 服务角色。缺省 all = 单机/单实例现状零漂移；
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
#[serde(default, deny_unknown_fields)]
pub struct ServerCfg {
    pub bind: String,
    /// Token 鉴权：缺省 `None` = 关闭（内网信任期零迁移
    /// 成本，现状兼容）；`Some(非空)` = 全端点鉴权（REST `/api/*`、MCP
    /// `/mcp`、UI——见 [`crate::auth`]）。空串视为配置错误（启动报错）。
    pub auth_token: Option<String>,
    /// 登录 cookie Secure 标记（SEC-3）：`true` = 浏览器登录
    /// cookie（`?token=` 换发流与 `/login` 表单流）追加 `; Secure`（仅经
    /// HTTPS 发送）；缺省 `false` = cookie 串逐字节不变（零漂移）。纯
    /// HTTP 部署勿开——浏览器会拒收 Secure cookie 导致登录失效。
    pub cookie_secure: bool,
    /// 服务角色（spec §1）：`"all"`（缺省，零漂移）| `"api"`（读扩
    /// 容副本，不跑后台调度）| `"worker"`；`LINGTAI_ROLE` env 覆盖之
    /// （优先级 env > toml，沿客户端 LINGTAI_URL 同序惯例）。
    pub role: ServerRole,
    /// per-user 固定窗限流配额（T-7）：60s 窗内每 token
    /// 指纹的最大请求数。缺省 `0` = 关——不挂限流层零头零行为（零漂移
    /// 铁则）；`>0` 启用（超限 429 + Retry-After + X-RateLimit-* 头，
    /// `/api/*` 与 `/mcp` 一层覆盖）。
    pub rate_limit_per_min: u64,
    /// 无凭据请求的 per-IP 固定窗限流配额（M101 C5）：60s 窗内每
    /// peer IP 的最大请求数（仅计三通道均无凭据的请求——有 token 走
    /// `rate_limit_per_min` 的指纹键）。缺省 `0` = 关（零漂移）；生效
    /// 依赖 `into_make_service_with_connect_info` 注入的 peer addr
    /// （无 extension 时中间件 fail-open 放行——oneshot 测试零漂移）。
    pub rate_limit_anon_per_min: u64,
    /// `/metrics` 指标端点开关(M98):缺省 `true`——新面无 previous
    /// world,给 kill switch 不做漂移规避(`[mcp] skills_supply` 先例);
    /// false = 路由不挂载(404 形态,`[gen] l0=false` 先例)。计数采集
    /// 不受此键控制(进程内原子量,零写放大)。
    pub metrics_enabled: bool,
    /// 受信代理网段（`[server] trusted_proxies`，CIDR 或单个地址）：非空
    /// 时来自这些网段的连接按 `X-Forwarded-For` 取客户端地址（anon 限流
    /// 键）。缺省空 = 不读转发头（直连形态）。经 TLS 反代部署时必配——
    /// 否则全部客户端共用代理那一个限流窗。
    pub trusted_proxies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageCfg {
    /// 存储后端：`"sqlite"`（缺省，单机零配置）|
    /// `"postgres"`（团队部署）。未知取值启动报错，不回退缺省。
    pub backend: String,
    pub data_dir: String,
    /// PG 参数（仅 `backend = "postgres"` 时消费）。
    pub postgres: PostgresCfg,
    /// 图谱面配置（spec §12.20，`[storage.graph]`）：图后端与
    /// **存储后端解耦首例**（sqlite 库 + neo4j 图合法组合）。
    pub graph: GraphCfg,
}

/// 图谱面配置（spec §12.20，`[storage.graph]`）。
///
/// `graph_backend` 键语义：**None = 未配置** → 回落 `[storage.postgres]
/// graph_backend`（既有键，既有 PG 部署零漂移）；**Some** → 覆盖之
/// （解耦面的权威键，两键同设以本键为准——文档与错误文案同口径）。
/// 取值域同 [`lingtai_graph::GraphBackendKind::parse`]：
/// `"relational"` | `"age"`（仅 postgres 存储——同库同事务前提）|
/// `"neo4j"`（任意存储；连接参数见 [`Neo4jCfg`]）。
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GraphCfg {
    pub graph_backend: Option<String>,
    pub neo4j: Neo4jCfg,
}

/// Neo4j 连接参数（`[storage.graph.neo4j]`）：`graph_backend =
/// "neo4j"` 时 uri/user/password **三键必填**——缺任一启动明确报错指名
/// 缺键（配置语义明确铁则）；连不上启动明确报错不静默回落。
/// uri 形态 `neo4j://host:port`（bolt 端口缺省 7687；userinfo 里的
/// 凭据不被解析——认证走 user/password 两键）。
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Neo4jCfg {
    pub uri: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
}

/// PG 部署参数（`[storage.postgres]`；模板见 config.server.example.toml）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PostgresCfg {
    /// PG 连接 DSN；`backend = "postgres"` 必填——缺失或连不上启动即
    /// 明确报错退出（不静默回退 sqlite）。
    pub dsn: Option<String>,
    /// 连接池上限（可选，钳 ≥2——单写者守卫连接恒占池中 1 条，
    /// 业务可用 = max_pool − 1；缺省 8）。
    pub max_pool: u32,
    /// BM25 通道（spec §12.12-5）：`"pg_search"`（缺省——BM25 内置
    /// PG，connect 预建扩展 + v9 索引）| `"tantivy"`（逃生舱：无法安装
    /// pg_search 的环境沿用本地 tantivy（既有行为），不探测扩展
    /// 不建索引）。未知取值启动报错（serve/cli 两入口同源经
    /// [`lingtai_store::pg::Bm25Backend::parse`] 收口，不静默回退）。
    pub bm25_backend: String,
    /// 图谱查询面后端（spec §12.19；本键为回落键——权威键是
    /// `[storage.graph] graph_backend`，见 [`GraphCfg`]）：`"relational"`
    /// （缺省——既有递归 CTE，零漂移）| `"age"`（Apache AGE openCypher
    /// 镜像：扩展在场 + 显式开启，缺席启动明确报错不静默回落——
    /// ）| `"neo4j"`（跨服务镜像，参数在
    /// `[storage.graph.neo4j]`）。未知取值启动报错（serve/cli 两入口
    /// 同源经 [`lingtai_graph::GraphBackendKind::parse`] 收口）。
    /// SQLite 部署经 `[storage.graph]` 键选图后端（本键不消费）。
    pub graph_backend: String,
    /// 守卫连接 split-brain 探活周期秒（spec §12.21）：缺省 30——
    /// serve 启动 spawn 周期任务，经守卫连接自身跑 advisory lock 持有
    /// 自检（[`lingtai_store::pg::PgStore::spawn_guard_probe`]），探针
    /// 失败或锁不在 → `error!` + `exit(1)` fail-closed（宁可停服不可
    /// 双写）；成功静默零日志（可观察面不变——缺省开启为有意的
    /// 语义修订，README/design 由 Task 2 承接）。0 = 关闭逃生舱（回
    /// split-brain 风险由部署侧自查承担）。集群角色（spec §2）：
    /// api 角色不持守卫连接，不 spawn 探活——本键对其不生效。
    pub guard_probe_secs: u32,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackupCfg {
    /// 仅支持 `"snapshot"`。
    pub strategy: String,
    pub interval_secs: u64,
    pub keep: usize,
}

/// 检索加权配置（`[search]`，可选；**校准落定缺省
/// 0.1/0/τ30**，spec §12.8-1：eval 矩阵（synth-zh-100 混合态，实测表
/// 见 README 调优指南）显示 w_c 是有害因子——任何含非零 w_c 的组合
/// 都压低词法 R@5/MRR；w_r 单开 0.1 近乎无害。eval 全局最优 0/0 与
/// **冻结 accept-m5 §1 冲突**（该段断言「缺省 recency 加权在位」：
/// 启动日志 + 同分平手重排，w_r=0 即 FAIL）——冻结兼容域内取最优，
/// 早期 0.2/0.2 温和缺省已退役）：hybrid 融合分（及纯 BM25 降级
/// 路径分）乘 `1 + w_r·exp(-days_ago/τ) + w_c·confidence` 后重排
/// ——只改相对序，不改召回集与 wire。任一键 ≤0 = 对应因子关闭
/// （"0=关"；负值钳 0）；recency 信号取 last_accessed_at（命中异步
/// 回写 + get 单条刷新同源）。τ 缺省 30：单独开 recency_weight
/// 即得可用时间常数，无需同时配 τ。
/// rerank 精排文本上下文（`[search] rerank_context`；日期源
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
/// [`lingtai_search::vector::RerankFormat`] format 键先例——配置语义明确，
/// 不自动探测）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RerankContext {
    /// 嵌入文本形态（缺省，现状零漂移）。
    #[default]
    Plain,
    /// 追加事件日期（transcript `at` 回溯）与 tags 上下文行（事件
    /// 时间口径；无日期 → 无该行）。
    Meta,
}

/// 查询改写喂给哪几路（`[search] query_rewrite_roads`）：
/// - [`RewriteRoads::Bm25`]（**缺省** = "bm25"）：改写只喂 BM25 路，
///   向量路吃原查询（现状逐字节零漂移）；
/// - [`RewriteRoads::Both`]（"both"）：向量路嵌入输入同吃改写产物
///   （A 组实验：改写 +7.6% 全来自单路，改写产物对嵌入也贴近陈述句
///   形态）。
///
/// 未知值由 serde 在配置解析层直接拒绝（同 [`RerankContext`] 先例）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RewriteRoads {
    /// 改写只喂 BM25 路（缺省，现状零漂移）。
    #[default]
    Bm25,
    /// 双路同吃改写产物。
    Both,
}

/// 正浮点权重值（`[search.type_weights]` 值域门）：≤0 / NaN / inf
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

/// `[search.type_weights]` 子表（spec §A3，A3 分层检索路由的配置
/// 面）：键 = `episodic|semantic|procedural|feedback|user` 五 type 显式
///（非法 type 名 `deny_unknown_fields` 拒）；值 = 正浮点（≤0 / NaN /
/// inf 解析即拒，见 [`PositiveF64`]）；未给键槽位 = 1（identity）。缺省无
/// 子表 = None = identity 全 1——检索行为逐字节零漂移（教训：读数
/// 出来前不动生产缺省，评测臂经 `LINGTAI_EVAL_EXTRA_TOML` 显式开）。
/// 核心侧形态与加权语义见 [`lingtai_search::vector::TypeWeights`]。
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
#[serde(default, deny_unknown_fields)]
pub struct SearchCfg {
    /// 检索曝光记档开关（spec 2026-12-08-exposure-signals）：true =
    /// 用户面检索（REST /api/search 与 MCP memory_search）每次落一条
    /// `memory.exposed` 事件（带 rank 的曝光分母——去偏/FSRS 燃料）；
    /// **缺省 true**，false = no-op（events 增速的运维逃生舱）。
    pub exposure_log: bool,
    /// 检索低置信元信号总开关（spec 2026-12-08-confidence-hint）：
    /// true = thin（返回 < 3）时响应附 `retrieval` additive 键；false =
    /// 恒缺席。缺省 true。
    pub confidence_hint: bool,
    /// rerank 分数门阈值：精排跑过且 top 分 < 此值 → hint reason
    /// `rerank_score`。**缺省 0.0 = 门关**——tei/cohere 分数域不同，
    /// 部署方按自配 reranker 格式校准后开（未校准的阈值不装门）。
    pub rerank_score_min: f64,
    /// recency 加权强度 w_r（0 = 关 recency 因子）。
    pub recency_weight: f64,
    /// confidence 加权强度 w_c（0 = 关 confidence 因子）。
    pub confidence_weight: f64,
    /// recency 时间常数 τ，天（0 = 关 recency 因子；w_r>0 且 τ>0 才生效）。
    pub recency_tau_days: f64,
    /// RRF 融合常数 k（spec §12.8-1）：两路 id 按 `1/(k+rank)` 求和
    /// 融合——k 越大位次差越平缓。缺省 60（业界常用；eval 矩阵校准后
    /// 保留——权重全关下 k ∈ {1,60,600} 读数持平，60 无损）；0 钳 1
    /// （[`SearchCfg::rrf_k`]）；负值/非整数 TOML 解析即拒。
    pub rrf_k: u32,
    /// RRF 两路权重之 BM25 路：hybrid 融合分 =
    /// `w_bm25·1/(k+rank_bm25) + w_vec·1/(k+rank_vec)`。缺省 1.0 =
    /// 等权 RRF（现状逐位零漂移）；0 = 该路零贡献（条目仍入池
    /// 分恒 0）；负值钳 0（[`SearchCfg::road_weights`]）；NaN 启动校验
    /// 明确报错（[`validate_search_road_weights`]）。A 组实验实证等权
    /// RRF 有「双路弱共识挤出单路强命中」缺陷——eval 同 seed A/B 经
    /// `LINGTAI_EVAL_EXTRA_TOML` 注入本键对扫参校准。
    pub bm25_road_weight: f64,
    /// RRF 两路权重之向量路：语义同 [`SearchCfg::
    /// bm25_road_weight`]（缺省 1.0 = 等权现状；0 = 向量路零贡献）。
    pub vec_road_weight: f64,
    /// 查询改写开关（spec §12.13）：true 时混合检索 BM25 路先经
    /// `[llm.chat]` 改写（向量路不变）；缺省 false = 行为零漂移。chat 未
    /// 配置时恒关（启动单次 warn——降级铁则不报错不阻断）。
    pub query_rewrite: bool,
    /// reranker 精排窗口（`[search] rerank_top`）：融合序前 N 条送精排。
    /// 缺省 20 = 现状逐字节零漂移；0 钳 1（core
    /// [`SearchTuning::normalized`]）。LOCOMO 实证 r@20 与窗口同界即窗外
    /// 天花板——扩窗可再收（代价：精排调用文本量线性增长）。
    pub rerank_top: usize,
    /// rerank 精排文本上下文（`[search] rerank_context`）：缺省
    /// [`RerankContext::Plain`] = 嵌入文本形态（现状逐字节零漂移）；
    /// "meta" 追加 `\n[YYYY-MM-DD] tags: …`（日期 = `lt:t:` 指针
    /// 回溯 transcript `at` 的事件时间——时序查询精排判新旧，LOCOMO
    /// 实证 rerank 文本无时间元数据即无从判；无指针/回溯 missing → 无
    /// 日期段不回落行时间）。未知值 TOML 解析即拒
    /// （[`RerankContext`]）。
    pub rerank_context: RerankContext,
    /// 查询改写双路（`[search] query_rewrite_roads`）：缺省
    /// [`RewriteRoads::Bm25`] = 改写只喂 BM25 路、向量路吃原查询（
    /// 现状逐字节零漂移）；"both" 时向量路嵌入输入同吃改写产物（改写
    /// 产物对嵌入也贴近陈述句形态）。未知值 TOML 解析即拒
    /// （[`RewriteRoads`]）。
    pub query_rewrite_roads: RewriteRoads,
    /// hybrid 两路召回条数（`[search] hybrid_recall`）：缺省 30 =
    /// 现状逐字节零漂移（A 组实证召回窗 100 双臂负收益，作为提升
    /// 杠杆证伪——收编为可配键）；0 钳 1（[`SearchCfg::hybrid_recall`]）；
    /// 过滤在场的 over-fetch 窗仍受 core BM25_WEIGHT_WINDOW_CAP=200 钳制。
    /// 负值/非整数 TOML 解析即拒（沿 `rrf_k` 先例）。
    pub hybrid_recall: usize,
    /// type 路由权重（spec §A3，`[search.type_weights]` 子表）：五
    /// type 显式键（`episodic|semantic|procedural|feedback|user`）= 正
    /// 浮点；缺省无子表 = None = identity 全 1（现状逐字节零漂移——
    /// 教训：读数出来前不动生产缺省，评测臂经 `LINGTAI_EVAL_EXTRA_TOML`
    /// 显式开）。≤0 / NaN / inf / 非法 type 名 TOML 解析即拒
    /// （[`TypeWeightsCfg`] / [`PositiveF64`]）；注入形态
    /// [`SearchCfg::type_weights`]。
    pub type_weights: Option<TypeWeightsCfg>,
    /// transcripts 段检索通道总开关（spec §1.4 `[search]
    /// transcript_enabled`）：缺省 **false** = 通道整体关闭
    /// （`Lingtai::transcript_search` 恒空——REST/MCP 面零新键，既有
    /// 检索行为零漂移）；true 时段混合通道（BM25+向量 RRF + 会话级
    /// 两级重排 + token 预算尾裁）就绪，`transcript_hits` 包络面（T4）
    /// 消费。
    pub transcript_enabled: bool,
    /// 邻段扩展窗（`[search] adjacent_w`）：`transcript_hits`
    /// 入选每段随附同会话 ±w 相邻段（`adjacent` 键——不占 top_k
    /// 名额；超预算先裁邻段）。缺省 **0 = 不扩**（adjacent 键恒缺席
    /// ——零漂移铁则，opt-in）。
    pub adjacent_w: usize,
    /// transcript 通道两路召回窗（`[search] transcript_top_k`）：
    /// transcript_hits **独立 top_k**（spec §1.2——不与 memory 通道共享
    /// limit，分层排序下原文证据层自带条数闸门）；缺省 20；0 钳 1
    /// （[`SearchTuning::normalized`]）；窗仍受 core CAP 200 钳制。
    pub transcript_top_k: usize,
    /// transcript_hits token 预算（`[search]
    /// transcript_budget_tokens`）：snippet chars/4 近似逐段累计，超预算
    /// 从尾部裁段（AML textual-v1 尾裁语义，首段保底）；缺省 16_000。
    pub transcript_budget_tokens: usize,
    /// transcript snippet 渲染模式（`[search]
    /// transcript_render`）：缺省 [`TranscriptRender::Full`]
    /// = "full" = 现行三件套渲染（框架标签 + 自然日期前缀 + 相对标注
    /// ——零漂移）；"plain" = 裸 snippet 三剥（无包裹/无日期前缀/无
    /// 相对标注，content 前 200 字符口径不变——消融跑数分离渲染增益）。
    /// 未知值 TOML 解析即拒（[`TranscriptRender`]，沿 `rerank_context`
    /// 枚举先例）。
    pub transcript_render: TranscriptRender,
    /// 嵌入回填调度间隔秒（`[search] backfill_secs`，批 15b C2）：周期
    /// 驱动 [`Lingtai::backfill_embeddings`] 收敛缺向量行（dims 漂移窗口/
    /// embed 服务宕机窗口的缺行）。缺省 300 开（收敛性任务）；0 = 显式
    /// 关闭；间隔钳 ≥60（[`backfill_sched::clamp_backfill_secs`]）。
    /// embedder 未配置时空转 no-op（无缺行零嵌入调用）。
    pub backfill_secs: u64,
}

impl Default for SearchCfg {
    fn default() -> Self {
        Self {
            exposure_log: true,
            confidence_hint: true,
            rerank_score_min: 0.0,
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
            // transcripts 段检索通道缺省关（零漂移铁则）；其余
            // 两键 = spec §1.2 起步值。adjacent_w 缺省
            // 0 = 不扩（opt-in）。transcript_render 缺省 full =
            // 现行三件套渲染（零漂移）
            transcript_enabled: false,
            transcript_top_k: 20,
            transcript_budget_tokens: 16_000,
            adjacent_w: 0,
            transcript_render: TranscriptRender::Full,
            // 嵌入回填缺省 300 开（批 15b C2：缺行收敛性任务）
            backfill_secs: 300,
        }
    }
}

impl SearchCfg {
    /// 核心侧注入形态（负值钳 0——负 w_c 会把低置信排前，属配置错误，
    /// 按 0 关闭处理）。
    pub fn weights(&self) -> lingtai_search::vector::SearchWeights {
        lingtai_search::vector::SearchWeights {
            recency_weight: self.recency_weight.max(0.0),
            confidence_weight: self.confidence_weight.max(0.0),
            recency_tau_days: self.recency_tau_days.max(0.0),
        }
    }

    /// RRF 融合常数注入形态（0 钳 1——rank 从 1 起，k=0 属退化配置）。
    pub fn rrf_k(&self) -> u32 {
        self.rrf_k.max(1)
    }

    /// RRF 两路权重注入形态 `(w_bm25, w_vec)`（负值钳 0——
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

    /// 精排文本上下文注入形态（true = core
    /// [`SearchTuning::rerank_meta`] 的 meta 分派——追加事件日期〔transcript
    /// `at` 回溯〕与 tags）。
    pub fn rerank_meta(&self) -> bool {
        matches!(self.rerank_context, RerankContext::Meta)
    }

    /// 改写双路注入形态（true = core
    /// [`SearchTuning::rewrite_both`] 的 both 分派——向量路同吃改写产物）。
    pub fn rewrite_both(&self) -> bool {
        matches!(self.query_rewrite_roads, RewriteRoads::Both)
    }

    /// 召回窗注入形态（0 钳 1——与 core
    /// [`SearchTuning::normalized`] 同口径）。
    pub fn hybrid_recall(&self) -> usize {
        self.hybrid_recall.max(1)
    }

    /// type 路由权重注入形态（spec §A3）：None 或未给键槽位 → 1
    /// （identity）；值域已由解析面校验（正浮点），此处直接透传（缺省
    /// identity = 检索行为零漂移）。
    pub fn type_weights(&self) -> lingtai_search::vector::TypeWeights {
        let Some(t) = &self.type_weights else {
            return lingtai_search::vector::TypeWeights::default();
        };
        lingtai_search::vector::TypeWeights {
            episodic: t.episodic.map_or(1.0, |p| p.0),
            semantic: t.semantic.map_or(1.0, |p| p.0),
            procedural: t.procedural.map_or(1.0, |p| p.0),
            feedback: t.feedback.map_or(1.0, |p| p.0),
            user: t.user.map_or(1.0, |p| p.0),
        }
    }
}

/// RRF 两路权重校验（`[search] bm25/vec_road_weight`；`run()`
/// 启动消费）：NaN 属配置错误，启动明确报错
/// （[`effective_auth_token`] 校验先例——文案含键名与值域指引
/// 自助修复）；负值不在此拦（钳 0 = 该路零贡献，语义明确——0 合法）。
pub(crate) fn validate_search_road_weights(cfg: &ServeConfig) -> anyhow::Result<()> {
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

/// 晋升级三浮点键校验（spec §2.2；`run()` 启动消费）：NaN 属配置
/// 错误，启动明确报错（[`validate_search_road_weights`] 先例——文案含
/// 键名与值域指引自助修复）；越界值不在此拦（消费点钳 [0,1]，见
/// [`DreamCfg::promote_floors`]——与 road_weights「负值钳 0」同口径：
/// 越界语义明确可收边，NaN 比较语义不可靠必须拒）。
pub(crate) fn validate_dream_promote_floats(cfg: &ServeConfig) -> anyhow::Result<()> {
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
            // 0 = 限流关（零漂移缺省）
            rate_limit_per_min: 0,
            // 0 = anon IP 限流关（零漂移缺省，M101 C5）
            rate_limit_anon_per_min: 0,
            // /metrics 缺省开(M98;kill switch = metrics_enabled)
            metrics_enabled: true,
            // 空集 = 不读转发头（直连形态，零漂移缺省）
            trusted_proxies: Vec::new(),
        }
    }
}

impl Default for StorageCfg {
    fn default() -> Self {
        Self {
            backend: "sqlite".into(),
            data_dir: "./data".into(),
            postgres: PostgresCfg::default(),
            // graph 段缺省空（graph_backend None → 回落 postgres 键，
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
            // PG 形态缺省 pg_search（内置 BM25）；
            // "tantivy" 为显式逃生舱。
            bm25_backend: "pg_search".into(),
            // 缺省 relational（既有递归 CTE 行为，
            // 逐字节零漂移）；"age" 为显式开启（扩展缺席启动报错）。
            graph_backend: "relational".into(),
            // 缺省 30s 开启；
            // 0 = 逃生舱关闭（不探活）。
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
            quality_sample: 0,
            upgrade_scan: 2000,
            merge_scan: 1000,
            decay_soft_days: 90,
            decay_hard_days: 180,
            decay_type_days: Default::default(),
            redact: true,
            profile: true,
            invalidate_on_rewrite: true,
            audit_on_write: true,
            // 晋升级缺省开 + 500/0.7/0.8/0.6
            promote: true,
            promote_scan: 500,
            promote_confidence_floor: 0.7,
            generalize_confidence_floor: 0.8,
            generalize_require_approval: true,
            promote_dedup_sim: 0.6,
            link: LinkCfg::default(),
            // encode prompt 覆盖缺省 None——生产常量零漂移
            encode_prompt: None,
            // 实体图谱缺省关（enabled=false，
            // 成本闸门显式开启）+ hops=1
            entity_graph: EntityGraphCfg::default(),
            // 反馈隔离级缺省关（rejected_floor=0 整级零漂移——负反馈
            // 信号止于观测的现状即缺省态）
            feedback: DreamFeedbackCfg::default(),
        }
    }
}

impl DreamCfg {
    /// 实体图谱 hops 注入形态（查询面消费）：钳 `1..=2`——
    /// 0 → 1（配置错误收边到最小跳数）、>2 → 2（2 跳钳制是深链爆炸
    /// 防线，T1 [`lingtai_store::backend::StoreBackend::relations_from_entities`]
    /// 的 `ensure_edge_hops` 同口径——此处预钳避免消费面各自为政）。
    pub fn entity_graph_hops(&self) -> u32 {
        self.entity_graph.hops.clamp(1, 2)
    }

    /// 晋升级三浮点键注入形态（spec §2.2；`dream_sched` 消费）：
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

/// LINGTAI_ROLE env 覆盖 toml（优先级 env > toml，沿客户端
/// LINGTAI_URL 同序惯例）。非法值明确报错不静默（未知取值拒绝铁则）。
pub(crate) fn apply_role_env_override(
    cfg: &mut ServeConfig,
    v: Option<&str>,
) -> anyhow::Result<()> {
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

/// role 字面量（启动日志与报错文案共用）。
pub fn role_name(role: ServerRole) -> &'static str {
    match role {
        ServerRole::All => "all",
        ServerRole::Api => "api",
        ServerRole::Worker => "worker",
    }
}

/// 集群角色启动校验（fail-fast，明确报错不静默）。
/// ① role ∈ {api, worker} 仅支持 PG（sqlite 文件多进程共享锁竞争，
///    守卫不覆盖；单机保持缺省 role = "all" 即现状）；
/// ② role = api 禁 tantivy 逃生舱（本地文件索引多副本读写都漂移），
///    worker 单例本地索引 = 现行为合法。
pub(crate) fn validate_cluster_role(
    cfg: &ServeConfig,
    bm25: Option<lingtai_store::pg::Bm25Backend>,
) -> anyhow::Result<()> {
    use lingtai_store::pg::Bm25Backend;
    if cfg.server.role != ServerRole::All {
        anyhow::ensure!(
            cfg.storage.backend == "postgres",
            "server.role = \"{}\" 仅支持 storage.backend = \"postgres\"\
             (sqlite 文件多进程共享会锁竞争，单写者守卫不覆盖 sqlite;\
             单机部署请保持缺省 role = \"all\")",
            role_name(cfg.server.role),
        );
    }
    if cfg.server.role == ServerRole::Api
        && let Some(Bm25Backend::Tantivy) = bm25
    {
        anyhow::bail!(
            "server.role = \"api\" 与 bm25_backend = \"tantivy\" 互斥\
                 (本地文件索引多副本读写都漂移)——api 副本请用 pg_search\
                 (paradedb 镜像 / deb+rpm+pkg + preload,见 deployment §2);\
                 托管 PG 无法 preload 的 tantivy 逃生舱场景无读扩容能力,\
                 保持单实例 role = \"all\""
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
