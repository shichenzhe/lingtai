//! 晋升级（promote pass，spec Part C）：
//! personal → project 的知识晋升（L1 相）与 project → team 的跨项目
//! 泛化（L2 相）——三段子库 `personal:<owner>:<project>` 近窗 active 的
//! semantic/procedural 记忆逐条经 LLM 判定「值不值得进该项目的共享知识
//! 库」，值得且高置信 → `project:<project>` 落新条 **active**
//! （`memories.approved` 事件 pipeline=promote）；值得但低置信 → 同形
//! **pending** 提议（进 /review，无 approved 事件）；不值得 → 写否决
//! memo。**双活铁则**：原件永不改动——无 set_status/
//! update 调用，个人库记忆晋升后原位保留，删原件不级联（指针 source
//! 仍可溯源）。
//!
//! 一轮流程（L1 相 = personal→project；L2 相 = project→team 泛化
//! ，同轮紧随 L1——共用同一 recent 快照与 chat/嵌入设施）：
//!
//! 1. **候选**：`list_memories`（modified_at DESC）近窗 `scan` 条内
//!    active 的三段 personal + semantic/procedural 型（[`l1_candidate`]，
//!    episodic 单场记忆/画像件/反馈不晋——共享库收的是跨人
//!    通用的知识与流程）；无水位——防重由三路守卫承担（见 3）。候选
//!    扫描前有**结构性零资格短路**（见 [`promote_pass`] 头注）：
//!    无任何 `project:` scope 的 ≥Writer ACL 行且 project_team 映射为空
//!    → 直接返回全零报告（两相都只可能产出全 skip 计数——零候选零动作）。
//! 2. **资格门**：scope_acl 行 `(project:<project>, owner)`
//!    角色 writer|admin 才可晋（reader = 观察者不晋；无行不晋——
//!    **超管旁路不获资格**：本 pass 只读原始 ACL 行，不构造 serve 的
//!    ScopeView/超管判定，共享是成员的授权行为而非管理员的行政行为）。
//! 3. **防重三路（LLM 前置）**：①已晋升指针——sources 前缀
//!    `lt:promote:<id>` 在**目标库** `project:<project>` 任一命中 →
//!    `skipped_promoted`（别库的同键行是存量伪造，不算；ULID 定长，前缀
//!    不误中他条）；②否决 memo——dream_state `pv:<id>:<hash16>`
//!    （[`promote_memo_key`]）在场 → `declined`，hash16 内容寻址
//!    （title+body 的 FNV-1a，复用编码级 [`content_hash16`] helper）：
//!    原件被编辑 → hash 变 → memo 失配可重判（编辑救回，encode 会话
//!    哈希水位同族语义）；③目标库前置查重——knn top-1 余弦 ≥
//!    `dedup_sim`（scope=`project:<project>` + active）→ `deduped`
//!    （候选无向量或未配 embedder 时跳过本路：无向量的候选无从比对，
//!    embedder 缺席的部署向量面不适用）。
//! 4. **判定**（[`PROMOTE_SYSTEM_PROMPT`] 单条送判）：user payload
//!    `{"project": "<slug>", "memory": {"id","title","body"}}`——title/body
//!    按 `redact` 开关脱敏，任何长度不截断（[`sanitize_for_judge`]）。
//! 5. **路由**：见模块文档头；Active 晋升落库后挂 on-write 横向
//!    对账钩子（[`crate::cross_check::cross_check`]，encode 同款——失败
//!    计数跳过不阻断；**仅 Active 晋升挂**：pending 提议未经自动批准，
//!    不得以未批准内容触发对账归档）。新条 spawn 后台嵌入（
//!    同款：不串行等嵌入，缺行由 backfill 补齐）。
//! 6. **事件**：非全零轮落单条 `dream.promote`（actor=dream，payload
//!    `{owners, l1, l2}`——owners = 本轮 L1 送判候选的 owner 去重升序
//!    集，L2 候选无 owner 段不入）。stats 五键冻结面零触碰（/api/stats
//!    只读五种既有 kind，同教义）。
//!
//! L2 相（project → team 泛化；L1 循环后同轮跑）：
//!
//! 1. **候选**：同一 recent 快照内**两段精确** `project:<slug>` 的
//!    active semantic/procedural 记忆（[`l2_candidate`]——L1 本轮产物
//!    落库在快照后，下轮才入窗；三段子 scope 不回流）。
//! 2. **目标解析**：`project_team` 归属表（migration v12，Task 1 DAO）
//!    slug → `team:<name>` 全形 scope；无映射 → `no_team_mapping`
//!    跳过（不判不强造目标）。
//! 3. **防重三路（同 L1 形）**：①已泛化指针——sources 前缀
//!    `lt:generalize:<id>` 在**映射到的 team 库**任一命中 →
//!    `skipped_promoted`（候选与等价簇成员都挂指针，簇成员跨轮不重复
//!    泛化；映射变更后旧 team 库的产物不算数）；②泛化否决 memo
//!    `gv:<id>:<hash16>`（[`generalize_memo_key`]，内容寻址同
//!    `pv:`——编辑后 hash 失配可重判）→ `declined`；③目标 team 库
//!    knn 前置查重（top-1 余弦 ≥ `dedup_sim`，scope 精确 + active）
//!    → `deduped`（候选无向量或未配 embedder 时跳过本路）。
//! 4. **等价簇（豁免）**：其它 `project:` scope 记忆中与候选
//!    余弦 ≥ `dedup_sim` 者（内存全量比对 recent + get_all_vectors，
//!    缺向量无从比对即空簇）——**只作判定器输入信号，
//!    零写入**：等价件不动、不标、不归并（豁免正来自「晋升是复制不
//!    是搬运」的双活铁则——等价关系不产生对原件的任何触达）。
//! 5. **判定**（[`GENERALIZE_SYSTEM_PROMPT`] 单条送判）：user payload
//!    `{"team": "<team scope>", "memory": {...}, "equivalents":
//!    [{"project","title","body"}...]}`——title/body 同过脱敏（不截断）；
//!    独立 [`parse_judge_l2`] 读 `org_level`（字段名与 L1 的
//!    worth_sharing 分途）。
//! 6. **路由**：org_level 且 confidence ≥ `conf_floor_l2` → team scope
//!    落新条 **active**（sources = 候选自身 + 等价簇成员各一条
//!    `lt:generalize:<id>` 指针；`memories.approved` 事件
//!    pipeline=generalize + on-write 对账钩子，仅 Active 挂）；低于
//!    水位 → **pending** 提议（无事件）；!org_level → `gv:` memo。
//!
//! 失败语义（沿编码级）：chat 缺席 → 整轮 skip（`skipped_reason =
//! "no chat"`，零写入零报错）；
//! ChatClient 不可达（连接错误含 DNS）→ 整轮 `Err`（下轮重扫同窗——
//! 三路防重保证幂等，无水位不丢不重）；HTTP 4xx/5xx → `skipped_llm_error`
//! 跳过继续；解析失败 → `skipped_parse_fail` 跳过继续（**不写 memo**——
//! 坏输出是模型问题非内容问题，下轮重试）。

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_search::vector::cosine;
use lingtai_store::backend::{AclRow, KnnFilter, Role, TeamMemberRow};
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewEvent, NewMemory};

use lingtai_memory::events::EVENT_MEMORIES_APPROVED;

use crate::common::{is_unreachable, strip_code_fence, truncate_chars};
use crate::encode::content_hash16;

/// 晋升级 system prompt（L1 判定器，brief 逐字常量——输出
/// 形状 spec Part C 指定：仅一个 JSON 对象，worth_sharing/confidence/
/// reason 三键）。
pub const PROMOTE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的项目晋升判定器。给你一条候选记忆与目标项目名，判断它是否值得进入该项目的共享知识库——项目里任何人（不只是本人）都该知道才值得共享；个人偏好、单人临时经验、尚不确定的猜测不值得。包含个人隐私或敏感信息（薪资、健康状况、人事评价、私人秘密、凭证密钥）的内容一律不共享。
输出：仅一个 JSON 对象 {\"worth_sharing\": true, \"confidence\": 0.85, \"reason\": \"一句话依据\"}，无其他文字。confidence 取 0 到 1。";

/// 泛化相 system prompt（L2 判定器，brief 逐字常量——输出
/// 形状 spec Part C 指定：仅一个 JSON 对象，org_level/confidence/
/// reason 三键；与 L1 判定器字段名分途）。
pub const GENERALIZE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的组织级泛化判定器。给你一条项目共享知识（可能附带其它项目中的等价知识），判断它是否跨项目通用、应该进入团队级共享库。仅单项目适用、或尚不确定的不要泛化。包含个人隐私或敏感信息（薪资、健康状况、人事评价、私人秘密、凭证密钥）的内容一律不共享。
输出：仅一个 JSON 对象 {\"org_level\": true, \"confidence\": 0.9, \"reason\": \"一句话依据\"}，无其他文字。confidence 取 0 到 1。";

/// 单条判定的 max_tokens（一个判定对象 + 一句依据）。
const PROMOTE_MAX_TOKENS: u32 = 512;

/// LLM reason 的截断上限（reason 仅进调试日志——Judge 结构不携带）。
const MAX_REASON_CHARS: usize = 200;

/// dream_state 否决 memo 键（内容寻址）：`pv:<id>:<hash16>`
/// → 值恒 "1"（在位即否决；重判由 hash 失配达成，不改值语义）。
pub fn promote_memo_key(id: &str, hash16: &str) -> String {
    format!("pv:{id}:{hash16}")
}

/// dream_state 泛化否决 memo 键（L2 相，同族内容寻址）：`gv:
/// <id>:<hash16>` → 值恒 "1"（在位即否决；重判由 hash 失配达成——
/// 原件编辑后 hash 变自动解锁，与 `pv:` 同语义）。前缀隔离：`gv:` =
/// generalized verdict，防重①的指针前缀是 `lt:generalize:`（ULID 定长
/// 不互扰）。
pub fn generalize_memo_key(id: &str, hash16: &str) -> String {
    format!("gv:{id}:{hash16}")
}

/// L1 相（personal→project）一轮计数（事件 payload 的 `l1` 子对象同形）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct L1Rep {
    /// 进入处理的三段 personal semantic/procedural 候选数（守卫前）。
    pub candidates: u64,
    /// 高置信晋升落地 active 的条数。
    pub promoted: u64,
    /// 低置信（worth 而 confidence < conf_floor_l1）pending 提议数。
    pub pending_proposed: u64,
    /// LLM 判不值得（含否决 memo 命中的重扫轮）条数。
    pub declined: u64,
    /// 目标库前置查重命中（knn top-1 ≥ dedup_sim）条数。
    pub deduped: u64,
    /// 资格门拦截（无 ACL 行 / reader）条数。
    pub skipped_not_member: u64,
    /// 已晋升指针命中条数。
    pub skipped_promoted: u64,
    /// LLM 调用失败（HTTP 4xx/5xx）跳过条数。
    pub skipped_llm_error: u64,
    /// 判定输出不可解析跳过条数（无 memo，下轮重试）。
    pub skipped_parse_fail: u64,
}

/// L2 相（project→team 泛化）一轮计数（事件 payload 的
/// `l2` 子对象同形）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct L2Rep {
    /// 进入 L2 处理的两段 project semantic/procedural 候选数（守卫前）。
    pub candidates: u64,
    /// 高置信泛化落地 active 的条数。
    pub generalized: u64,
    /// 低置信（org_level 而 confidence < conf_floor_l2）pending 提议数。
    pub pending_proposed: u64,
    /// 判不泛化（含 `gv:` memo 命中的重扫轮）条数。
    pub declined: u64,
    /// 目标团队库前置查重命中（knn top-1 ≥ dedup_sim）条数。
    pub deduped: u64,
    /// 无 project_team 归属映射跳过条数。
    pub no_team_mapping: u64,
    /// 已泛化指针命中条数（候选自身或作为簇成员被先行泛化）。
    pub skipped_promoted: u64,
    /// LLM 调用失败（HTTP 4xx/5xx）跳过条数。
    pub skipped_llm_error: u64,
    /// 判定输出不可解析跳过条数（无 memo，下轮重试）。
    pub skipped_parse_fail: u64,
}

/// 晋升级一轮报告（L1/L2 两相计数 + 整轮 skip 态）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromoteReport {
    /// L1 相（personal→project）计数。
    pub l1: L1Rep,
    /// L2 相（project→team 泛化）计数。
    pub l2: L2Rep,
    /// 整轮 skip 原因（目前唯一取值 "no chat"）；正常轮 None。
    pub skipped_reason: Option<String>,
}

/// LLM 判定的受控形态（reason 仅日志——见 [`parse_judge`]）。L1/L2 两
/// 判定器共用：L1 语义下 `worth` 携带 `worth_sharing`，L2 语义下携带
/// `org_level`（[`parse_judge_l2`]）——布尔 + 置信的裁决面同形。
#[derive(Debug, Clone, PartialEq)]
pub struct Judge {
    pub worth: bool,
    pub confidence: f64,
}

/// 解析判定 JSON：先提取 JSON 载荷切片（复用编码级 [`strip_code_fence`]
/// ——容忍围栏与前后闲聊），confidence 钳 [0,1]（越界值保守收边不拒判）；
/// reason 截断后仅进调试日志（判定面只消费 worth/confidence）。
fn parse_judge(raw: &str) -> anyhow::Result<Judge> {
    #[derive(serde::Deserialize)]
    struct Raw {
        worth_sharing: bool,
        confidence: f64,
        #[serde(default)]
        reason: Option<String>,
    }
    let v: Raw = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a promote judge object")?;
    if let Some(r) = v.reason.as_deref() {
        tracing::debug!(reason = %truncate_chars(r.trim(), MAX_REASON_CHARS),
            "dream promote: judge reason");
    }
    Ok(Judge {
        worth: v.worth_sharing,
        confidence: v.confidence.clamp(0.0, 1.0),
    })
}

/// 解析 L2 泛化判定 JSON（与 [`parse_judge`] 字段名分途：读 `org_level`
/// 而非 worth_sharing——L1 判定器的字段名不吃，缺键即 Err）；余同形：
/// 围栏/闲聊提取、confidence 钳 [0,1]、reason 截断后仅进调试日志。
fn parse_judge_l2(raw: &str) -> anyhow::Result<Judge> {
    #[derive(serde::Deserialize)]
    struct Raw {
        org_level: bool,
        confidence: f64,
        #[serde(default)]
        reason: Option<String>,
    }
    let v: Raw = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a generalize judge object")?;
    if let Some(r) = v.reason.as_deref() {
        tracing::debug!(reason = %truncate_chars(r.trim(), MAX_REASON_CHARS),
            "dream promote: generalize judge reason");
    }
    Ok(Judge {
        worth: v.org_level,
        confidence: v.confidence.clamp(0.0, 1.0),
    })
}

/// 资格门纯函数(spec §6):显式 ACL 行 ≥Writer,
/// 或成员默认 ≥Writer(目标落在本人在 team_members 的某根子树内——
/// 「共享是成员的授权行为」在成员实体上的真载体;L2 目标 team:<name>
/// 恰为成员根,L1 目标 project:<slug> 不在 team 子树故不受影响)。
/// 超管旁路不进本判定(调用方只喂原始行,与 serve 视图两层正交,口径不变)。
fn is_member(acl: &[AclRow], memberships: &[TeamMemberRow], scope: &str, user: &str) -> bool {
    if acl
        .iter()
        .any(|r| r.scope == scope && r.user == user && r.role >= Role::Writer)
    {
        return true;
    }
    memberships.iter().any(|m| {
        m.user == user
            && m.role >= Role::Writer
            && (scope == m.team || scope.starts_with(&format!("{}:", m.team)))
    })
}

/// L1 候选门：三段 `personal:<owner>:<project>` +
/// semantic/procedural 型。两段 base 无项目段不晋；episodic（单场）、
/// user（画像件）、feedback（个人反馈）不晋；project/team 库自身不回流。
fn l1_candidate(m: &Memory) -> bool {
    m.scope.starts_with("personal:")
        && m.scope.split(':').count() == 3
        && matches!(m.type_, MemoryType::Semantic | MemoryType::Procedural)
}

/// 三段 personal scope → `(owner, project)`（[`l1_candidate`] 已保证
/// 形状；畸形段退空串——后续资格门按无 ACL 行处理，不毒化整轮）。
fn split_personal_project(scope: &str) -> (String, String) {
    let mut segs = scope
        .strip_prefix("personal:")
        .unwrap_or_default()
        .split(':');
    (
        segs.next().unwrap_or_default().to_string(),
        segs.next().unwrap_or_default().to_string(),
    )
}

/// L2 候选门：两段精确 `project:<slug>` + semantic/procedural
/// 型。三段（L1 产物的个人子 scope）不回流；episodic/user/feedback 不
/// 泛化；personal/team 库不经此相（team 是本相的**目标**不是候选）。
fn l2_candidate(m: &Memory) -> bool {
    m.scope.starts_with("project:")
        && m.scope.split(':').count() == 2
        && matches!(m.type_, MemoryType::Semantic | MemoryType::Procedural)
}

/// 两段 project scope → slug（[`l2_candidate`] 已保证形状；空 slug 退
/// 空串——映射查无此键按 no_team_mapping 处理，不毒化整轮）。
fn project_slug_of(scope: &str) -> String {
    scope
        .strip_prefix("project:")
        .unwrap_or_default()
        .to_string()
}

/// 记忆 title+body 的内容寻址 hash16（FNV-1a 64，复用 core 的
/// [`content_hash16`]——跨进程/跨编译版本稳定）：否决 memo 的键成分，
/// 原件编辑（title/body 任一变化）→ hash 变 → memo 失配可重判。
fn content_hash16_of(m: &Memory) -> String {
    content_hash16(&format!(
        "{}\n\n{}",
        m.title.as_deref().unwrap_or(""),
        m.body
    ))
}

/// 单条判定的结局（错误面收口——不可达在调用方 bail 整轮）。
enum JudgeOutcome {
    /// 判定落定。
    Decided(Judge),
    /// LLM 调用失败（HTTP 4xx/5xx 或连接不可达——后者由调用方分拣）。
    LlmError(anyhow::Error),
    /// 判定输出不可解析。
    ParseFail(anyhow::Error),
}

/// 送判/共享同源视图：redact 开启时对 title/body 脱敏，**任何长度
/// 不截断**（R-B15 同源化裁决：判定器看到的就是将被共享的——共享
/// 产物与送判 payload 同出于本函数）。redact=false 全文送判全文
/// 落库（配置者自担）。
fn sanitize_for_judge(m: &Memory, redact: bool) -> (Option<String>, String) {
    if redact {
        (
            m.title.as_deref().map(|t| redact_text(t).0),
            redact_text(&m.body).0,
        )
    } else {
        (m.title.clone(), m.body.clone())
    }
}

/// L2 泛化落点（R-B15-3）：`generalize_require_approval`（缺省 true）
/// → 恒 pending 人审——team 是全组织信任边界，晋升裁决留人；关闸回
/// 旧径（confidence ≥ floor 直接 active）。pending 落点连带跳过
/// on-write cross_check（`generalized_active` 为假）——未生效内容
/// 不参与矛盾裁决。
fn l2_status(confidence: f64, floor: f64, require_approval: bool) -> MemoryStatus {
    if require_approval || confidence < floor {
        MemoryStatus::Pending
    } else {
        MemoryStatus::Active
    }
}

/// 单条送判：拼 user payload（`{"project": slug, "memory": {id,title,
/// body}}`——title/body 经 [`sanitize_for_judge`] 脱敏、不截断）→ `chat.complete` → [`parse_judge`]。
async fn judge(chat: &ChatClient, project: &str, m: &Memory, redact: bool) -> JudgeOutcome {
    let (title, body) = sanitize_for_judge(m, redact);
    let payload = serde_json::json!({
        "project": project,
        "memory": {"id": m.id, "title": title, "body": body},
    });
    match crate::common::complete_metered(
        chat,
        "promote",
        PROMOTE_SYSTEM_PROMPT,
        &payload.to_string(),
        PROMOTE_MAX_TOKENS,
    )
    .await
    {
        Ok(raw) => match parse_judge(&raw) {
            Ok(j) => JudgeOutcome::Decided(j),
            Err(e) => JudgeOutcome::ParseFail(e),
        },
        Err(e) => JudgeOutcome::LlmError(e),
    }
}

/// L2 单条送判：拼 user payload（`{"team": <scope>, "memory": {id,
/// title, body}, "equivalents": [{project,title,body}...]}`——候选与
/// 等价摘要同过 [`sanitize_for_judge`] 脱敏（不截断）；equivalents 只携带
/// 溯源无关的 project/title/body，不带 id）→ `chat.complete` →
/// [`parse_judge_l2`]。
async fn judge_l2(
    chat: &ChatClient,
    team: &str,
    m: &Memory,
    equivalents: &[&Memory],
    redact: bool,
) -> JudgeOutcome {
    let (title, body) = sanitize_for_judge(m, redact);
    let equivalents: Vec<serde_json::Value> = equivalents
        .iter()
        .map(|e| {
            let (t, b) = sanitize_for_judge(e, redact);
            serde_json::json!({
                "project": project_slug_of(&e.scope),
                "title": t,
                "body": b,
            })
        })
        .collect();
    let payload = serde_json::json!({
        "team": team,
        "memory": {"id": m.id, "title": title, "body": body},
        "equivalents": equivalents,
    });
    match crate::common::complete_metered(
        chat,
        "promote",
        GENERALIZE_SYSTEM_PROMPT,
        &payload.to_string(),
        PROMOTE_MAX_TOKENS,
    )
    .await
    {
        Ok(raw) => match parse_judge_l2(&raw) {
            Ok(j) => JudgeOutcome::Decided(j),
            Err(e) => JudgeOutcome::ParseFail(e),
        },
        Err(e) => JudgeOutcome::LlmError(e),
    }
}

/// 无 chat 的单次 warn（进程生命周期只提示一次，稳态不刷屏）。
fn warn_no_chat_once() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            "dream promote 空转：未配置 llm.chat（无判定器，整轮 skip；\
             单次提示，配置后下一轮自动生效）"
        );
    }
}

/// 事件 payload 的 l1 子对象（键序即 [`L1Rep`] 字段序）。
fn l1_payload(l1: &L1Rep) -> serde_json::Value {
    serde_json::json!({
        "candidates": l1.candidates,
        "promoted": l1.promoted,
        "pending_proposed": l1.pending_proposed,
        "declined": l1.declined,
        "deduped": l1.deduped,
        "skipped_not_member": l1.skipped_not_member,
        "skipped_promoted": l1.skipped_promoted,
        "skipped_llm_error": l1.skipped_llm_error,
        "skipped_parse_fail": l1.skipped_parse_fail,
    })
}

/// 事件 payload 的 l2 子对象（键序即 [`L2Rep`] 字段序，与 l1 同面全键
/// 镜像——Task 2 事件形）。
fn l2_payload(l2: &L2Rep) -> serde_json::Value {
    serde_json::json!({
        "candidates": l2.candidates,
        "generalized": l2.generalized,
        "pending_proposed": l2.pending_proposed,
        "declined": l2.declined,
        "deduped": l2.deduped,
        "no_team_mapping": l2.no_team_mapping,
        "skipped_promoted": l2.skipped_promoted,
        "skipped_llm_error": l2.skipped_llm_error,
        "skipped_parse_fail": l2.skipped_parse_fail,
    })
}

/// 单轮晋升）：L1 相近窗候选逐条「资格门 → 防重三路 → LLM
/// 判定 → 路由写入」，L2 相（project→team 泛化）同轮紧随——目标解析 →
/// 防重三路 → 等价簇信号 → LLM 判定 → 路由写入；非全零轮落单条
/// `dream.promote` 事件。返回 `Err` 仅当 ChatClient 整轮不可达或底账
/// 读写失败；chat 缺席整轮 skip（`skipped_reason = "no chat"`，零写入
/// 零报错）。原件永不改动（双活——L2 的等价簇成员同样零触达
/// ）。
///
/// **结构性零资格短路**：ACL/映射加载后、候选扫描前，若
/// 无任何 `project:` scope 的 ≥Writer ACL 行**且** project_team 映射
/// 为空 → 直接返回默认报告（零计数零事件——调度层 touched 判定同安
/// 静）。此时 L1 全员必被资格门拦（skipped_not_member）、L2 全员必
/// no_team_mapping，正常路径会每轮落 `dream.promote` 事件 + 调度 info
/// 日志——在缺省部署（三段 personal 子 scope 常见、无任何项目
/// 授权）下成为永久噪音，违反 spec §2.1/§8-1「无 ACL 行时零候选自然
/// 短路……零候选零动作」的稳态安静铁则。任一前提不满足（有项目
/// writer/admin 行，或映射非空）则照常扫描——计数面/事件面零漂移。
#[allow(clippy::too_many_arguments)] // pass 参数族沿调度器平铺传参（eval/generate 同款豁免）
pub async fn promote_pass(
    lt: Arc<Lingtai>,
    chat: Option<ChatClient>,
    scan: usize,
    conf_floor_l1: f64,
    conf_floor_l2: f64,
    dedup_sim: f64,
    redact: bool,
    l2_require_approval: bool,
) -> anyhow::Result<PromoteReport> {
    let mut report = PromoteReport::default();
    let Some(chat) = chat else {
        // 降级铁则：无判定器 → 整体 skip（零写入零报错，稳态安静）
        warn_no_chat_once();
        report.skipped_reason = Some("no chat".into());
        return Ok(report);
    };

    // ACL 全量 + 成员份全量 + L2 归属映射（个人规模全表拉取，profile
    // 先例）：映射 v12 project_team（Task 1 DAO），slug → `team:<name>` 全形
    // scope，内存索引——行量 = 项目数；成员份 v15 team_members（
    // DAO）——资格门成员默认通道的轮级快照，逐条判定共用（非逐条取值）。
    let acl: Vec<AclRow> = lt.store.list_acl().await?;
    let memberships: Vec<TeamMemberRow> = lt.store.list_team_members().await?;
    let mapping: HashMap<String, String> = lt
        .store
        .list_project_team()
        .await?
        .into_iter()
        .map(|r| (r.project, r.team))
        .collect();
    // 结构性零资格短路（见本函数头注）：无任何 `project:`
    // scope 的 ≥Writer ACL 行且映射为空 → 两相都只可能产出全 skip
    // 计数（skipped_not_member / no_team_mapping），提前返回默认报告
    // ——零计数零事件零调度日志（spec §2.1/§8-1「零候选零动作」）。
    let any_project_writer = acl
        .iter()
        .any(|r| r.scope.starts_with("project:") && r.role >= Role::Writer);
    if !any_project_writer && mapping.is_empty() {
        return Ok(report);
    }

    // 近窗候选快照（modified_at DESC，scan 条）+ 向量全量
    let recent = lt
        .store
        .list_memories(
            None,
            Some(&MemoryStatus::Active),
            None,
            None,
            None,
            scan as u32,
            0,
        )
        .await?;
    let vectors = lt.store.get_all_vectors().await?;
    let vec_by_id: HashMap<String, Vec<f32>> =
        vectors.into_iter().map(|(id, _, v)| (id, v)).collect();
    // 前置查重门的两前提之一：embedder 缺席的部署向量面不适用（模块
    // 文档第 3③条）
    let has_embedder = lt.has_embedder();
    // 新条后台嵌入的 spawn 句柄（encode 同款）
    let rt = tokio::runtime::Handle::current();
    // 本轮送判的 owner 去重集（事件 payload 用，升序确定）
    let mut owners: BTreeSet<String> = BTreeSet::new();
    // on-write 对账钩子的失败计数（报告面冻结无字段——仅聚合日志观测）
    let mut cross_check_errors = 0u64;

    for m in recent.iter().filter(|m| l1_candidate(m)) {
        report.l1.candidates += 1;
        let (owner, project) = split_personal_project(&m.scope);
        let target = format!("project:{project}");
        // 资格门：writer|admin 才可晋（reader/无行/超管旁路均不获资格）
        if !is_member(&acl, &memberships, &target, &owner) {
            report.l1.skipped_not_member += 1;
            continue;
        }
        // 防重①：已晋升指针（目标库 `project:<project>` 里的 lt:promote:<id>
        // 前缀命中——别库的同键行是存量伪造，不压制晋升）
        if lt
            .store
            .memories_by_source_prefix(&format!("lt:promote:{}", m.id))
            .await?
            .iter()
            .any(|row| row.scope == target)
        {
            report.l1.skipped_promoted += 1;
            continue;
        }
        // 防重②：否决 memo（内容寻址——编辑后 hash 变可重判）
        let hash16 = content_hash16_of(m);
        if lt
            .store
            .get_dream_state(&promote_memo_key(&m.id, &hash16))
            .await?
            .is_some()
        {
            report.l1.declined += 1;
            continue;
        }
        // 防重③：目标库前置查重（候选有向量且配了 embedder 才比对）
        if has_embedder
            && let Some(v) = vec_by_id.get(&m.id)
            && let Ok(hits) = lt
                .store
                .knn(
                    v,
                    1,
                    &KnnFilter {
                        type_: None,
                        scope: Some(vec![target.clone()]),
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
            && hits
                .first()
                .is_some_and(|(_, s)| f64::from(*s) >= dedup_sim)
        {
            report.l1.deduped += 1;
            continue;
        }
        // LLM 判定（单条）
        owners.insert(owner.clone());
        let j = match judge(&chat, &project, m, redact).await {
            JudgeOutcome::Decided(j) => j,
            JudgeOutcome::LlmError(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：Err 返回（无水位——三路防重保证下轮
                    // 重扫同窗不丢不重）
                    anyhow::bail!(
                        "dream promote round aborted at memory {}: chat unreachable: {e:#}",
                        m.id
                    );
                }
                tracing::warn!(memory_id = %m.id, error = %e,
                    "dream promote: chat call failed; skip memory");
                report.l1.skipped_llm_error += 1;
                continue;
            }
            JudgeOutcome::ParseFail(e) => {
                // 不写 memo（坏输出是模型问题非内容问题），下轮重试
                tracing::warn!(memory_id = %m.id, error = %e,
                    "dream promote: judge output not parseable; skip memory (no memo; \
                     retried next round)");
                report.l1.skipped_parse_fail += 1;
                continue;
            }
        };
        if !j.worth {
            // 否决 memo：同内容不再送判（编辑后 hash 失配自动解锁）
            lt.store
                .set_dream_state(&promote_memo_key(&m.id, &hash16), "1")
                .await?;
            report.l1.declined += 1;
            continue;
        }
        // 路由：高置信 active / 低置信 pending；type/title/body/tags 逐字
        // 复制原件（双活——晋升是共享副本，原件原位不动）
        let status = if j.confidence >= conf_floor_l1 {
            MemoryStatus::Active
        } else {
            MemoryStatus::Pending
        };
        let promoted_active = status == MemoryStatus::Active;
        // 共享产物 = 送判视图（R-B15 同源化：redact=true 时共享脱敏全文）
        let (shared_title, shared_body) = sanitize_for_judge(m, redact);
        let new = NewMemory {
            type_: m.type_.clone(),
            scope: target.clone(),
            title: shared_title,
            body: shared_body,
            confidence: 0.5,
            status,
            tags: m.tags.clone(),
            sources: vec![format!("lt:promote:{}", m.id)],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            // 发生时间继承原件（晋升 / 泛化是同一件事的共享副本）
            occurred_at: Some(m.occurred_at.clone()),
            pinned: None,
        };
        let mem = lt.add(new).await?;
        // 后台嵌入（fire-and-forget 同款：embedder 未配置时空转）
        let lt_e = Arc::clone(&lt);
        let mid = mem.id.clone();
        rt.spawn(async move {
            if let Err(e) = lt_e.embed_memory(&mid).await {
                tracing::warn!(memory_id = %mid, error = %e,
                    "dream promote: spawned embed failed; backfill will cover");
            }
        });
        if promoted_active {
            // 自动批准审计事件（spec §B1，encode 同形态）：事件失败不阻断
            if let Err(e) = lt
                .append_event(NewEvent {
                    kind: EVENT_MEMORIES_APPROVED.to_string(),
                    actor: "dream".to_string(),
                    payload: serde_json::json!({
                        "memory_id": mem.id,
                        "pipeline": "promote",
                        "reason": "auto: promote",
                    }),
                })
                .await
            {
                tracing::warn!(memory_id = %mem.id, error = %e,
                    "dream promote: append memories.approved failed; promote continues");
            }
            report.l1.promoted += 1;
            // on-write 横向对账钩子（encode 同款——仅 Active 晋升挂：
            // pending 提议未经自动批准，不得以未批准内容触发对账归档；
            // 钩子失败计数跳过不阻断）。owner = 源记忆 owner
            // （三段 personal scope 首段——晋升副本矛盾时该 owner 是
            // project 的 ACL 写者，天然适格裁决人）
            let mut redacted = 0usize;
            match crate::cross_check::cross_check(
                lt.as_ref(),
                &chat,
                &mem,
                &owner,
                redact,
                true,
                &mut redacted,
            )
            .await
            {
                crate::cross_check::Outcome::Decided(_) | crate::cross_check::Outcome::Gated => {}
                _ => {
                    cross_check_errors += 1;
                    tracing::warn!(memory_id = %mem.id,
                        "dream promote: on-write cross-check failed; counted and skipped \
                         (never blocks)");
                }
            }
        } else {
            report.l1.pending_proposed += 1;
        }
        tracing::debug!(memory_id = %mem.id, source_id = %m.id,
            status = mem.status.as_str(),
            "dream promote: memory routed");
    }

    // ---- L2 相（project→team 泛化）：同轮紧随 L1，共用
    // recent 快照（L1 本轮落库的 project 条不在快照内——下轮才入窗，
    // 天然错峰不重复判定）----
    // 归属映射已在扫描前与 ACL 同批加载（短路判定需要其空否——见函数
    // 头结构性短路判定）：project slug → team scope（v12 project_team）。
    for m in recent.iter().filter(|m| l2_candidate(m)) {
        report.l2.candidates += 1;
        // 目标解析：无映射跳过（不判不强造目标）
        let Some(team) = mapping.get(&project_slug_of(&m.scope)) else {
            report.l2.no_team_mapping += 1;
            continue;
        };
        // 防重①：已泛化指针（映射到的 team 库里的 lt:generalize:<id> 前缀
        // 命中——候选或作为簇成员被先行泛化，多指针使两者都命中；映射
        // 改过之后旧 team 库里的产物不算数，新 team 库重新获得泛化）
        if lt
            .store
            .memories_by_source_prefix(&format!("lt:generalize:{}", m.id))
            .await?
            .iter()
            .any(|row| row.scope == *team)
        {
            report.l2.skipped_promoted += 1;
            continue;
        }
        // 防重②：泛化否决 memo（gv: 内容寻址——编辑后 hash 变可重判）
        let hash16 = content_hash16_of(m);
        if lt
            .store
            .get_dream_state(&generalize_memo_key(&m.id, &hash16))
            .await?
            .is_some()
        {
            report.l2.declined += 1;
            continue;
        }
        // 防重③：目标 team 库前置查重（候选有向量且配了 embedder 才比对）
        if has_embedder
            && let Some(v) = vec_by_id.get(&m.id)
            && let Ok(hits) = lt
                .store
                .knn(
                    v,
                    1,
                    &KnnFilter {
                        type_: None,
                        scope: Some(vec![team.clone()]),
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
            && hits
                .first()
                .is_some_and(|(_, s)| f64::from(*s) >= dedup_sim)
        {
            report.l2.deduped += 1;
            continue;
        }
        // 等价簇（豁免）：其它 project scope 的近余弦记忆——仅作
        // 判定器输入信号，零写入（不动不标不归并；内存全量比对；
        // 缺向量无从比对即空簇）
        let equivalents: Vec<&Memory> = recent
            .iter()
            .filter(|o| o.scope.starts_with("project:") && o.scope != m.scope)
            .filter(|o| {
                matches!(
                    (vec_by_id.get(&o.id), vec_by_id.get(&m.id)),
                    (Some(a), Some(b)) if f64::from(cosine(a, b)) >= dedup_sim
                )
            })
            .collect();
        // LLM 判定（单条，payload 带 team + memory + equivalents 摘要）
        let j = match judge_l2(&chat, team, m, &equivalents, redact).await {
            JudgeOutcome::Decided(j) => j,
            JudgeOutcome::LlmError(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：Err 返回（同 L1——无水位下轮重扫同窗）
                    anyhow::bail!(
                        "dream promote L2 round aborted at memory {}: chat unreachable: {e:#}",
                        m.id
                    );
                }
                tracing::warn!(memory_id = %m.id, error = %e,
                    "dream promote L2: chat call failed; skip memory");
                report.l2.skipped_llm_error += 1;
                continue;
            }
            JudgeOutcome::ParseFail(e) => {
                // 不写 memo（坏输出是模型问题非内容问题），下轮重试
                tracing::warn!(memory_id = %m.id, error = %e,
                    "dream promote L2: generalize judge output not parseable; skip memory \
                     (no memo; retried next round)");
                report.l2.skipped_parse_fail += 1;
                continue;
            }
        };
        if !j.worth {
            // 泛化否决 memo：同内容不再送判（编辑后 hash 失配自动解锁）
            lt.store
                .set_dream_state(&generalize_memo_key(&m.id, &hash16), "1")
                .await?;
            report.l2.declined += 1;
            continue;
        }
        // 路由：高置信 active / 低置信 pending；sources = 候选自身 + 等价
        // 簇成员各一条 lt:generalize: 指针（簇成员经防重①不再重复泛化）；
        // type/title/body/tags 逐字复制候选原件（双活同 L1）
        let status = l2_status(j.confidence, conf_floor_l2, l2_require_approval);
        let generalized_active = status == MemoryStatus::Active;
        let mut sources = vec![format!("lt:generalize:{}", m.id)];
        sources.extend(
            equivalents
                .iter()
                .map(|e| format!("lt:generalize:{}", e.id)),
        );
        // 共享产物 = 送判视图（同 L1，R-B15 同源化）
        let (shared_title, shared_body) = sanitize_for_judge(m, redact);
        let new = NewMemory {
            type_: m.type_.clone(),
            scope: team.clone(),
            title: shared_title,
            body: shared_body,
            confidence: 0.5,
            status,
            tags: m.tags.clone(),
            sources,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            // 发生时间继承原件（晋升 / 泛化是同一件事的共享副本）
            occurred_at: Some(m.occurred_at.clone()),
            pinned: None,
        };
        let mem = lt.add(new).await?;
        // 后台嵌入（fire-and-forget，同 L1：embedder 未配置时空转）
        let lt_e = Arc::clone(&lt);
        let mid = mem.id.clone();
        rt.spawn(async move {
            if let Err(e) = lt_e.embed_memory(&mid).await {
                tracing::warn!(memory_id = %mid, error = %e,
                    "dream promote L2: spawned embed failed; backfill will cover");
            }
        });
        if generalized_active {
            // 自动批准审计事件（spec §B1，pipeline=generalize）；失败不阻断
            if let Err(e) = lt
                .append_event(NewEvent {
                    kind: EVENT_MEMORIES_APPROVED.to_string(),
                    actor: "dream".to_string(),
                    payload: serde_json::json!({
                        "memory_id": mem.id,
                        "pipeline": "generalize",
                        "reason": "auto: generalize",
                    }),
                })
                .await
            {
                tracing::warn!(memory_id = %mem.id, error = %e,
                    "dream promote L2: append memories.approved failed; generalize continues");
            }
            report.l2.generalized += 1;
            // on-write 横向对账钩子（仅 Active 泛化挂，同 L1；失败
            // 计数跳过不阻断）。owner = DEFAULT_OWNER——L2 候选
            // 是两段 project scope，无个人归属段；泛化副本（team scope）
            // 的矛盾记录落恒定 owner，超管面全量可见
            let mut redacted = 0usize;
            match crate::cross_check::cross_check(
                lt.as_ref(),
                &chat,
                &mem,
                crate::encode::DEFAULT_OWNER,
                redact,
                true,
                &mut redacted,
            )
            .await
            {
                crate::cross_check::Outcome::Decided(_) | crate::cross_check::Outcome::Gated => {}
                _ => {
                    cross_check_errors += 1;
                    tracing::warn!(memory_id = %mem.id,
                        "dream promote L2: on-write cross-check failed; counted and skipped \
                         (never blocks)");
                }
            }
        } else {
            report.l2.pending_proposed += 1;
        }
        tracing::debug!(memory_id = %mem.id, source_id = %m.id,
            status = mem.status.as_str(),
            "dream promote L2: memory routed");
    }
    if cross_check_errors > 0 {
        tracing::warn!(
            errors = cross_check_errors,
            "dream promote: on-write cross-check error count (non-blocking)"
        );
    }

    // 事件：非全零轮落单条 dream.promote（全零轮安静——profile 同款）
    if report.l1 != L1Rep::default() || report.l2 != L2Rep::default() {
        let payload = serde_json::json!({
            "owners": owners.into_iter().collect::<Vec<_>>(),
            "l1": l1_payload(&report.l1),
            "l2": l2_payload(&report.l2),
        });
        lt.append_event(NewEvent {
            kind: crate::EVENT_DREAM_PROMOTE.into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_store::backend::{AclRow, Role, TeamMemberRow};

    fn mem(id: &str, scope: &str, type_: MemoryType) -> Memory {
        Memory {
            id: id.into(),
            type_,
            scope: scope.into(),
            title: Some("标题".into()),
            body: "正文内容超过十个字符的语义记忆。".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: "2026-11-23T00:00:00.000000000Z".into(),
            modified_at: "2026-11-23T00:00:00.000000000Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: "2026-11-23T00:00:00.000000000Z".into(),
            pinned: false,
        }
    }

    #[test]
    fn prompt_constants_locked() {
        assert!(PROMOTE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的项目晋升判定器"));
        assert!(PROMOTE_SYSTEM_PROMPT.contains("worth_sharing"));
        assert!(PROMOTE_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        // R-B15 配套：两个判定器都带"该不该保密"否决判据
        assert!(PROMOTE_SYSTEM_PROMPT.contains("一律不共享"));
        assert!(GENERALIZE_SYSTEM_PROMPT.contains("一律不共享"));
    }

    /// 送判视图（= 共享产物视图，同源化）：任何长度不截断；redact
    /// 开启时脱敏且不截断。
    #[test]
    fn sanitize_for_judge_no_truncation_and_redact() {
        let mut m = mem("01", "personal:u", MemoryType::Semantic);
        m.title = Some("标".repeat(200));
        m.body = "正".repeat(600);
        let (t, b) = sanitize_for_judge(&m, false);
        assert_eq!(b.chars().count(), 600, "body 全文不截断");
        assert_eq!(t.as_ref().unwrap().chars().count(), 200, "title 全文不截断");

        m.body = format!("api_key=sk-{} 剩余正文", "x".repeat(600));
        let (_, b) = sanitize_for_judge(&m, true);
        assert!(b.contains("REDACTED"), "redact=true 脱敏生效");
        assert!(b.contains("剩余正文"), "脱敏不截断——密钥后的正文保留");
    }

    /// L2 泛化落点（R-B15-3）：require_approval 恒 pending 人审；
    /// 关闸回旧径（高置信 active / 低置信 pending）。
    #[test]
    fn l2_status_three_forms() {
        assert_eq!(
            l2_status(0.99, 0.8, true),
            MemoryStatus::Pending,
            "require_approval 恒人审（team 全组织信任边界）"
        );
        assert_eq!(
            l2_status(0.99, 0.8, false),
            MemoryStatus::Active,
            "关闸回旧径：高置信直接 active"
        );
        assert_eq!(
            l2_status(0.5, 0.8, false),
            MemoryStatus::Pending,
            "关闸回旧径：低置信照旧人审"
        );
    }

    #[test]
    fn parse_judge_accepts_fenced_and_clamps_confidence() {
        let j =
            parse_judge(r#"```json {"worth_sharing": true, "confidence": 1.7, "reason": "r"} ```"#)
                .unwrap();
        assert!(j.worth && (j.confidence - 1.0).abs() < 1e-9); // 钳 [0,1]
        assert!(parse_judge("not json").is_err());
    }

    #[test]
    fn memo_keys_namespaced() {
        assert_eq!(promote_memo_key("01A", "abcd1234"), "pv:01A:abcd1234");
        assert_eq!(generalize_memo_key("01A", "abcd1234"), "gv:01A:abcd1234");
    }

    #[test]
    fn eligibility_writer_admin_yes_reader_none_no() {
        // is_member(acl_rows, "project:lingtai", "alice") 纯函数
        let rows = |u: &str, r: Role| AclRow {
            scope: "project:lingtai".into(),
            user: u.into(),
            role: r,
        };
        assert!(is_member(
            &[rows("alice", Role::Writer)],
            &[],
            "project:lingtai",
            "alice"
        ));
        assert!(is_member(
            &[rows("alice", Role::Admin)],
            &[],
            "project:lingtai",
            "alice"
        ));
        assert!(
            !is_member(
                &[rows("carol", Role::Reader)],
                &[],
                "project:lingtai",
                "carol"
            ),
            "reader = 观察者不晋升（R-M44-2）"
        );
        assert!(
            !is_member(&[], &[], "project:lingtai", "alice"),
            "无行不晋（超管旁路不获资格）"
        );
        assert!(
            !is_member(
                &[rows("alice", Role::Writer)],
                &[],
                "project:other",
                "alice"
            ),
            "scope 精确匹配"
        );
    }

    /// 成员默认资格（M48,spec §6）:显式 ACL 行缺席时,本人 team_members
    /// 行 ≥Writer 且目标落在成员根子树(team:<name> 精确或 team:<name>:
    /// 子树)→ 晋;reader 成员不晋;project 目标不在 team 子树(L1 零漂移);
    /// 显式行独立生效;他人成员行不越。
    #[test]
    fn membership_default_grants_subtree_qualification() {
        let row = |team: &str, u: &str, r: Role| TeamMemberRow {
            team: team.into(),
            user: u.into(),
            role: r,
            created_at: "2026-11-25T00:00:00.000000000Z".into(),
            modified_at: "2026-11-25T00:00:00.000000000Z".into(),
        };
        let memberships = [row("team:eng", "alice", Role::Writer)];
        // 1. 成员默认:成员根精确命中
        assert!(
            is_member(&[], &memberships, "team:eng", "alice"),
            "成员根 team:<name> 精确命中"
        );
        // 2. 成员子树:根下子 scope 命中;project 目标不受影响(L1 零漂移)
        assert!(
            is_member(&[], &memberships, "team:eng:sub", "alice"),
            "成员根子树命中"
        );
        assert!(
            !is_member(&[], &memberships, "project:x", "alice"),
            "project 目标不在 team 子树——L1 零漂移"
        );
        // 3. reader 成员不晋
        assert!(
            !is_member(
                &[],
                &[row("team:eng", "alice", Role::Reader)],
                "team:eng",
                "alice"
            ),
            "成员 reader = 观察者不晋"
        );
        // 4. 显式行仍独立生效:无成员份,ACL 行 (project:x, alice, writer) 即可
        assert!(is_member(
            &[AclRow {
                scope: "project:x".into(),
                user: "alice".into(),
                role: Role::Writer,
            }],
            &[],
            "project:x",
            "alice"
        ));
        // 5. 他人成员行不越:user=bob 的行,判 alice 不命中
        assert!(
            !is_member(
                &[],
                &[row("team:eng", "bob", Role::Writer)],
                "team:eng",
                "alice"
            ),
            "成员默认只认本人行"
        );
    }

    /// 候选门（R-M44-3）：三段 personal + semantic/procedural——两段 base、
    /// 四段畸形、episodic/user/feedback 型、非 personal 前缀都不入候选。
    #[test]
    fn l1_candidate_gate() {
        assert!(l1_candidate(&mem(
            "01a",
            "personal:alice:lingtai",
            MemoryType::Semantic
        )));
        assert!(l1_candidate(&mem(
            "01b",
            "personal:alice:lingtai",
            MemoryType::Procedural
        )));
        assert!(
            !l1_candidate(&mem("01c", "personal:alice", MemoryType::Semantic)),
            "两段 base 不晋（无项目段）"
        );
        assert!(
            !l1_candidate(&mem(
                "01d",
                "personal:alice:lingtai:x",
                MemoryType::Semantic
            )),
            "四段畸形不晋"
        );
        assert!(
            !l1_candidate(&mem("01e", "personal:alice:lingtai", MemoryType::Episodic)),
            "episodic 不晋"
        );
        assert!(
            !l1_candidate(&mem("01f", "personal:alice:lingtai", MemoryType::User)),
            "user 画像件不晋"
        );
        assert!(
            !l1_candidate(&mem("01g", "personal:alice:lingtai", MemoryType::Feedback)),
            "feedback 不晋"
        );
        assert!(
            !l1_candidate(&mem("01h", "team:eng:lingtai", MemoryType::Semantic)),
            "team 三段不是 personal"
        );
        assert!(
            !l1_candidate(&mem("01i", "project:lingtai", MemoryType::Semantic)),
            "project 库自身不回流"
        );
    }

    #[test]
    fn split_personal_project_segments() {
        let (owner, project) = split_personal_project("personal:alice:lingtai");
        assert_eq!((owner.as_str(), project.as_str()), ("alice", "lingtai"));
    }

    /// parse_judge 下界钳与 reason 缺省容忍（围栏/闲聊包裹经
    /// strip_code_fence 提取——编码级同款容错）。
    #[test]
    fn parse_judge_clamps_low_and_tolerates_missing_reason() {
        let j = parse_judge(r#"{"worth_sharing": false, "confidence": -0.3}"#).unwrap();
        assert!(!j.worth && (j.confidence - 0.0).abs() < 1e-9);
        let chatty =
            "判定如下：\n```json\n{\"worth_sharing\": true, \"confidence\": 0.6}\n```\n以上。";
        let j = parse_judge(chatty).unwrap();
        assert!(j.worth && (j.confidence - 0.6).abs() < 1e-9);
        assert!(
            parse_judge(r#"{"worth_sharing": "yes", "confidence": 0.5}"#).is_err(),
            "worth_sharing 类型错 → Err"
        );
        assert!(
            parse_judge(r#"{"confidence": 0.5}"#).is_err(),
            "缺 worth_sharing → Err"
        );
    }

    /// 内容寻址 hash16：title+body 确定性、编辑敏感（编辑后 hash 变 →
    /// declined memo 失配可重判——R-M44-7 内容寻址语义）。
    #[test]
    fn content_hash16_of_stable_and_edit_sensitive() {
        let m = mem("01A", "personal:alice:lingtai", MemoryType::Semantic);
        assert_eq!(content_hash16_of(&m), content_hash16_of(&m), "同输入同哈希");
        let mut edited = m.clone();
        edited.body = "编辑后的正文内容，与原文不同。".into();
        assert_ne!(
            content_hash16_of(&m),
            content_hash16_of(&edited),
            "编辑 → 哈希变"
        );
        let mut untagged = m.clone();
        untagged.title = None;
        assert_ne!(
            content_hash16_of(&m),
            content_hash16_of(&untagged),
            "title 参与哈希"
        );
    }

    /// 报告缺省全零（L1/L2 两相；chat 缺席整轮 skip 的缺省形态）。
    #[test]
    fn report_defaults_all_zero() {
        let r = PromoteReport::default();
        assert_eq!(r.l1, L1Rep::default());
        assert_eq!(r.l2, L2Rep::default());
        assert!(r.skipped_reason.is_none());
    }

    /// L2 判定器 prompt 常量锁（brief M44 Task 3 逐字——org_level 三键
    /// 输出形状）。
    #[test]
    fn generalize_prompt_locked() {
        assert!(GENERALIZE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的组织级泛化判定器"));
        assert!(GENERALIZE_SYSTEM_PROMPT.contains("org_level"));
        assert!(GENERALIZE_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
    }

    /// parse_judge_l2 分途解析：读 org_level（L1 的 worth_sharing 字段名
    /// 不吃）、围栏/闲聊容忍、confidence 钳 [0,1]、reason 缺省容忍。
    #[test]
    fn parse_judge_l2_reads_org_level_fenced_and_clamps() {
        let j =
            parse_judge_l2(r#"```json {"org_level": true, "confidence": 1.7, "reason": "r"} ```"#)
                .unwrap();
        assert!(j.worth && (j.confidence - 1.0).abs() < 1e-9, "钳上界");
        let j = parse_judge_l2(r#"{"org_level": false, "confidence": -0.3}"#).unwrap();
        assert!(!j.worth && (j.confidence - 0.0).abs() < 1e-9, "钳下界");
        let chatty =
            "泛化判定如下：\n```json\n{\"org_level\": true, \"confidence\": 0.6}\n```\n以上。";
        let j = parse_judge_l2(chatty).unwrap();
        assert!(j.worth && (j.confidence - 0.6).abs() < 1e-9);
    }

    /// parse_judge_l2 坏输出与字段分途：非 JSON / org_level 类型错 /
    /// 缺 org_level（L1 字段名 worth_sharing 不吃——分途锁）→ Err。
    #[test]
    fn parse_judge_l2_rejects_bad_json_and_l1_field_name() {
        assert!(parse_judge_l2("not json").is_err(), "非 JSON → Err");
        assert!(
            parse_judge_l2(r#"{"org_level": "yes", "confidence": 0.5}"#).is_err(),
            "org_level 类型错 → Err"
        );
        assert!(
            parse_judge_l2(r#"{"worth_sharing": true, "confidence": 0.9}"#).is_err(),
            "缺 org_level（L1 字段名分途）→ Err"
        );
        assert!(
            parse_judge_l2(r#"{"confidence": 0.5}"#).is_err(),
            "缺 org_level → Err"
        );
    }

    /// L2 候选门（R-M44-4）：两段精确 project + semantic/procedural——
    /// 三段畸形、episodic/user/feedback 型、personal/team scope 不入。
    #[test]
    fn l2_candidate_gate() {
        assert!(l2_candidate(&mem(
            "02a",
            "project:lingtai",
            MemoryType::Semantic
        )));
        assert!(l2_candidate(&mem(
            "02b",
            "project:lingtai",
            MemoryType::Procedural
        )));
        assert!(
            !l2_candidate(&mem("02c", "project:lingtai:x", MemoryType::Semantic)),
            "三段畸形不入（L1 三段子产物不回流）"
        );
        assert!(
            !l2_candidate(&mem("02d", "project:lingtai", MemoryType::Episodic)),
            "episodic 不泛化"
        );
        assert!(
            !l2_candidate(&mem("02e", "project:lingtai", MemoryType::User)),
            "user 画像件不泛化"
        );
        assert!(
            !l2_candidate(&mem("02f", "project:lingtai", MemoryType::Feedback)),
            "feedback 不泛化"
        );
        assert!(
            !l2_candidate(&mem("02g", "personal:alice:lingtai", MemoryType::Semantic)),
            "personal 是 L1 相地盘"
        );
        assert!(
            !l2_candidate(&mem("02h", "team:eng", MemoryType::Semantic)),
            "team 库自身不回流"
        );
    }

    #[test]
    fn project_slug_of_segments() {
        assert_eq!(project_slug_of("project:lingtai"), "lingtai");
        assert_eq!(
            project_slug_of("project:"),
            "",
            "空 slug 退空串——按无映射处理不毒化整轮"
        );
    }
}
