//! 晋升级（promote pass，M44 第八位，spec Part C；R-M44-2/3/7）：
//! personal → project 的知识晋升——三段子库 `personal:<owner>:<project>`
//! 近窗 active 的 semantic/procedural 记忆逐条经 LLM 判定「值不值得进
//! 该项目的共享知识库」，值得且高置信 → `project:<project>` 落新条
//! **active**（`memories.approved` 事件 pipeline=promote）；值得但低置信
//! → 同形 **pending** 提议（进 /review，无 approved 事件）；不值得 → 写
//! 否决 memo。**双活铁则（R-M44-3）**：原件永不改动——无 set_status/
//! update 调用，个人库记忆晋升后原位保留，删原件不级联（指针 source
//! 仍可溯源）。
//!
//! 一轮流程（L1 相 = personal→project；L2 相 = personal→team 泛化，
//! Task 3 填——本任务 [`L2Rep`] 恒零存根）：
//!
//! 1. **候选**：`list_memories`（modified_at DESC）近窗 `scan` 条内
//!    active 的三段 personal + semantic/procedural 型（[`l1_candidate`]，
//!    R-M44-3：episodic 单场记忆/画像件/反馈不晋——共享库收的是跨人
//!    通用的知识与流程）；无水位——防重由三路守卫承担（见 3）。
//! 2. **资格门（R-M44-2）**：scope_acl 行 `(project:<project>, owner)`
//!    角色 writer|admin 才可晋（reader = 观察者不晋；无行不晋——
//!    **超管旁路不获资格**：本 pass 只读原始 ACL 行，不构造 serve 的
//!    ScopeView/超管判定，共享是成员的授权行为而非管理员的行政行为）。
//! 3. **防重三路（LLM 前置，R-M44-7）**：①已晋升指针——sources 前缀
//!    `lt:promote:<id>` 任一命中 → `skipped_promoted`（ULID 定长，前缀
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
//!    先脱敏（M11，`redact` 开关）后截断（120/480 chars，编码级 A1 裁定
//!    同序：脱敏标记不吃截断预算）。
//! 5. **路由**：见模块文档头；Active 晋升落库后挂 M43 on-write 横向
//!    对账钩子（[`crate::audit_write::cross_check`]，encode 同款——失败
//!    计数跳过不阻断；**仅 Active 晋升挂**：pending 提议未经自动批准，
//!    不得以未批准内容触发对账归档）。新条 spawn 后台嵌入（R-M2-7
//!    同款：不串行等嵌入，缺行由 backfill 补齐）。
//! 6. **事件**：非全零轮落单条 `dream.promote`（actor=dream，payload
//!    `{owners, l1, l2}`——owners = 本轮送判候选的 owner 去重升序集；
//!    l2 本任务恒零）。stats 五键冻结面零触碰（/api/stats 只读五种
//!    既有 kind，R-M21-4 同教义）。
//!
//! 失败语义（沿编码级）：chat 缺席 → 整轮 skip（`skipped_reason =
//! "no chat"`，零写入零报错——link 无 embedder 同款降级铁则）；
//! ChatClient 不可达（连接错误含 DNS）→ 整轮 `Err`（下轮重扫同窗——
//! 三路防重保证幂等，无水位不丢不重）；HTTP 4xx/5xx → `skipped_llm_error`
//! 跳过继续；解析失败 → `skipped_parse_fail` 跳过继续（**不写 memo**——
//! 坏输出是模型问题非内容问题，下轮重试）。

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::Lingtai;
use lingtai_core::backend::{AclRow, KnnFilter, Role};
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewEvent, NewMemory};
use lingtai_core::redact::redact_text;

use lingtai_core::APPROVED_EVENT_KIND;

use crate::encode::{content_hash16, is_unreachable, strip_code_fence, truncate_chars};

/// 晋升级 system prompt（L1 判定器，brief M44 Task 2 逐字常量——输出
/// 形状 spec Part C 指定：仅一个 JSON 对象，worth_sharing/confidence/
/// reason 三键）。
pub const PROMOTE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的项目晋升判定器。给你一条候选记忆与目标项目名，判断它是否值得进入该项目的共享知识库——项目里任何人（不只是本人）都该知道才值得共享；个人偏好、单人临时经验、尚不确定的猜测不值得。
输出：仅一个 JSON 对象 {\"worth_sharing\": true, \"confidence\": 0.85, \"reason\": \"一句话依据\"}，无其他文字。confidence 取 0 到 1。";

/// 单条判定的 max_tokens（一个判定对象 + 一句依据）。
const PROMOTE_MAX_TOKENS: u32 = 512;

/// 判定 payload 的 title 截断上限（chars，按字符边界——link 候选成员
/// 同额）。
const MAX_TITLE_CHARS: usize = 120;

/// 判定 payload 的 body 截断上限（chars）。
const MAX_BODY_CHARS: usize = 480;

/// LLM reason 的截断上限（reason 仅进调试日志——Judge 结构不携带）。
const MAX_REASON_CHARS: usize = 200;

/// dream_state 否决 memo 键（R-M44-7，内容寻址）：`pv:<id>:<hash16>`
/// → 值恒 "1"（在位即否决；重判由 hash 失配达成，不改值语义）。
pub fn promote_memo_key(id: &str, hash16: &str) -> String {
    format!("pv:{id}:{hash16}")
}

/// dream_state 泛化 memo 键（L2 相，Task 3 消费；与 `pv:` 同族前缀隔离
/// ——`gv:` = generalized verdict）。本任务仅落键形态，无写入方。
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

/// L2 相（personal→team 泛化，M44 Task 3 填充语义）的计数存根——本
/// 任务恒零：L2 相未实现，事件 payload 的 `l2` 子对象由
/// [`L2Rep::default`] 构造（全零）。字段面按 L1 同族预置，Task 3 落地
/// 时按 spec 终形调整。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct L2Rep {
    /// 进入 L2 处理的候选数。
    pub candidates: u64,
    /// 泛化落地 active 的条数。
    pub generalized: u64,
    /// 低置信 pending 提议数。
    pub pending_proposed: u64,
    /// 判不泛化（含 memo 命中）条数。
    pub declined: u64,
    /// 目标团队库前置查重命中条数。
    pub deduped: u64,
    /// 无 project_team 归属映射跳过条数。
    pub skipped_no_team: u64,
    /// 已泛化指针命中条数。
    pub skipped_promoted: u64,
    /// LLM 调用失败跳过条数。
    pub skipped_llm_error: u64,
    /// 判定输出不可解析跳过条数。
    pub skipped_parse_fail: u64,
}

/// 晋升级一轮报告（L1/L2 两相计数 + 整轮 skip 态）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromoteReport {
    /// L1 相（personal→project）计数。
    pub l1: L1Rep,
    /// L2 相（personal→team 泛化，Task 3）计数——本任务恒零。
    pub l2: L2Rep,
    /// 整轮 skip 原因（目前唯一取值 "no chat"）；正常轮 None。
    pub skipped_reason: Option<String>,
}

/// LLM 判定的受控形态（reason 仅日志——见 [`parse_judge`]）。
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

/// 资格门纯函数（R-M44-2）：`(scope, user)` 精确命中的 ACL 行且角色
/// ≥ writer（派生序即权限序——repo 判定惯例）才可晋。reader = 观察
/// 者不晋；无行不晋——调用方只喂原始 ACL 行，超管旁路不进本判定
/// （共享是成员的授权行为，与 serve 视图的越权判定两层正交）。
fn is_member(acl: &[AclRow], scope: &str, user: &str) -> bool {
    acl.iter()
        .any(|r| r.scope == scope && r.user == user && r.role >= Role::Writer)
}

/// L1 候选门（R-M44-3）：三段 `personal:<owner>:<project>` +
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

/// 单条送判：拼 user payload（`{"project": slug, "memory": {id,title,
/// body}}`——title/body 先脱敏后截断）→ `chat.complete` → [`parse_judge`]。
async fn judge(chat: &ChatClient, project: &str, m: &Memory, redact: bool) -> JudgeOutcome {
    let (title, body) = if redact {
        (
            m.title.as_deref().map(|t| redact_text(t).0),
            redact_text(&m.body).0,
        )
    } else {
        (m.title.clone(), m.body.clone())
    };
    let title = title.as_deref().map(|t| truncate_chars(t, MAX_TITLE_CHARS));
    let body = truncate_chars(&body, MAX_BODY_CHARS);
    let payload = serde_json::json!({
        "project": project,
        "memory": {"id": m.id, "title": title, "body": body},
    });
    match chat
        .complete(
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

/// 无 chat 的单次 warn（进程生命周期只提示一次——link 无 embedder 同款，
/// 稳态不刷屏）。
fn warn_no_chat_once() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            "dream promote 空转：未配置 llm.chat（无判定器，整轮 skip；\
             单次提示，配置后重启生效）"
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

/// 事件 payload 的 l2 子对象（本任务恒零——Task 3 前 [`L2Rep`] 存根）。
fn l2_payload(l2: &L2Rep) -> serde_json::Value {
    serde_json::json!({
        "candidates": l2.candidates,
        "generalized": l2.generalized,
        "pending_proposed": l2.pending_proposed,
        "declined": l2.declined,
        "deduped": l2.deduped,
        "skipped_no_team": l2.skipped_no_team,
        "skipped_promoted": l2.skipped_promoted,
        "skipped_llm_error": l2.skipped_llm_error,
        "skipped_parse_fail": l2.skipped_parse_fail,
    })
}

/// 单轮晋升（M44 第八位）：近窗候选逐条「资格门 → 防重三路 → LLM 判定
/// → 路由写入」；非全零轮落单条 `dream.promote` 事件。返回 `Err` 仅当
/// ChatClient 整轮不可达或底账读写失败；chat 缺席整轮 skip
/// （`skipped_reason = "no chat"`，零写入零报错）。原件永不改动（双活，
/// R-M44-3）。`conf_floor_l2` 为 L2 相（Task 3）参数——本任务占位不消费。
pub async fn promote_pass(
    lt: Arc<Lingtai>,
    chat: Option<ChatClient>,
    scan: usize,
    conf_floor_l1: f64,
    conf_floor_l2: f64,
    dedup_sim: f64,
    redact: bool,
) -> anyhow::Result<PromoteReport> {
    let mut report = PromoteReport::default();
    let Some(chat) = chat else {
        // 降级铁则：无判定器 → 整体 skip（零写入零报错，稳态安静）
        warn_no_chat_once();
        report.skipped_reason = Some("no chat".into());
        return Ok(report);
    };
    // L2 相（Task 3）消费的阈值——本任务占位引用防未用告警
    let _ = conf_floor_l2;

    // 近窗候选快照（modified_at DESC，scan 条）+ ACL/向量全量（个人规模
    // 全表拉取，link/profile 先例）
    let recent = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Active), None, scan as u32, 0)
        .await?;
    let acl: Vec<AclRow> = lt.store.list_acl().await?;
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
        // 资格门（R-M44-2）：writer|admin 才可晋（reader/无行/超管旁路均不获资格）
        if !is_member(&acl, &target, &owner) {
            report.l1.skipped_not_member += 1;
            continue;
        }
        // 防重①：已晋升指针（任一 lt:promote:<id> 前缀命中）
        if !lt
            .store
            .memories_by_source_prefix(&format!("lt:promote:{}", m.id))
            .await?
            .is_empty()
        {
            report.l1.skipped_promoted += 1;
            continue;
        }
        // 防重②：否决 memo（内容寻址——编辑后 hash 变可重判，R-M44-7）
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
        if has_embedder {
            if let Some(v) = vec_by_id.get(&m.id) {
                if let Ok(hits) = lt
                    .store
                    .knn(
                        v,
                        1,
                        &KnnFilter {
                            type_: None,
                            scope: Some(target.clone()),
                            statuses: vec![MemoryStatus::Active],
                        },
                    )
                    .await
                {
                    if hits
                        .first()
                        .is_some_and(|(_, s)| f64::from(*s) >= dedup_sim)
                    {
                        report.l1.deduped += 1;
                        continue;
                    }
                }
            }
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
        let new = NewMemory {
            type_: m.type_.clone(),
            scope: target.clone(),
            title: m.title.clone(),
            body: m.body.clone(),
            confidence: 0.5,
            status,
            tags: m.tags.clone(),
            sources: vec![format!("lt:promote:{}", m.id)],
        };
        let mem = lt.add(new).await?;
        // 后台嵌入（fire-and-forget，R-M2-7 同款：embedder 未配置时空转）
        let lt_e = Arc::clone(&lt);
        let mid = mem.id.clone();
        rt.spawn(async move {
            if let Err(e) = lt_e.embed_memory(&mid).await {
                tracing::warn!(memory_id = %mid, error = %e,
                    "dream promote: spawned embed failed; backfill will cover");
            }
        });
        if promoted_active {
            // M30 §B1 自动批准审计事件（encode 同形态）：事件失败不阻断
            if let Err(e) = lt
                .store
                .append_event(&NewEvent {
                    kind: APPROVED_EVENT_KIND.to_string(),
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
            // M43 on-write 横向对账钩子（encode 同款——仅 Active 晋升挂：
            // pending 提议未经自动批准，不得以未批准内容触发对账归档；
            // 钩子失败计数跳过不阻断）
            let mut redacted = 0usize;
            match crate::audit_write::cross_check(lt.as_ref(), &chat, &mem, redact, &mut redacted)
                .await
            {
                crate::audit_write::Outcome::Decided(_) | crate::audit_write::Outcome::Gated => {}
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
    if cross_check_errors > 0 {
        tracing::warn!(
            errors = cross_check_errors,
            "dream promote: on-write cross-check error count (non-blocking)"
        );
    }

    // 事件：非全零轮落单条 dream.promote（全零轮安静——profile/link 同款）
    if report.l1 != L1Rep::default() || report.l2 != L2Rep::default() {
        let payload = serde_json::json!({
            "owners": owners.into_iter().collect::<Vec<_>>(),
            "l1": l1_payload(&report.l1),
            "l2": l2_payload(&report.l2),
        });
        lt.store
            .append_event(&NewEvent {
                kind: "dream.promote".into(),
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
    use lingtai_core::backend::{AclRow, Role};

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
        }
    }

    #[test]
    fn prompt_constants_locked() {
        assert!(PROMOTE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的项目晋升判定器"));
        assert!(PROMOTE_SYSTEM_PROMPT.contains("worth_sharing"));
        assert!(PROMOTE_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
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
            "project:lingtai",
            "alice"
        ));
        assert!(is_member(
            &[rows("alice", Role::Admin)],
            "project:lingtai",
            "alice"
        ));
        assert!(
            !is_member(&[rows("carol", Role::Reader)], "project:lingtai", "carol"),
            "reader = 观察者不晋升（R-M44-2）"
        );
        assert!(
            !is_member(&[], "project:lingtai", "alice"),
            "无行不晋（超管旁路不获资格）"
        );
        assert!(
            !is_member(&[rows("alice", Role::Writer)], "project:other", "alice"),
            "scope 精确匹配"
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

    /// 报告缺省全零 + L2 存根形态（Task 3 前恒零）。
    #[test]
    fn report_defaults_all_zero_l2_stub() {
        let r = PromoteReport::default();
        assert_eq!(r.l1, L1Rep::default());
        assert_eq!(r.l2, L2Rep::default());
        assert!(r.skipped_reason.is_none());
    }
}
