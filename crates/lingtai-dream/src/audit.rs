//! 纠错级（audit pass，brief M2-5）：active episodic 记忆对照 transcripts
//! 底账的随机抽查。
//!
//! 一轮流程：store 的 `random_active_episodic` 抽 `sample` 条（**无水位**：
//! 每轮独立抽查，同一条可重复命中）→ 逐条从 sources 解析首个 `lt:t:` 指针
//! 取 transcript 原文（缺失 → skipped_no_transcript）→ LLM 裁决 →
//! **M30 起三分支仲裁**（spec §B2，推翻 M2「contradictory → conflict 进
//! 人工终审」——conflict 状态保留给本级的 unverifiable 兜底与 decay 硬
//! 提议）：
//!
//! - **contradictory + correction**（新代旧，UPDATE 语义，mem0 形态）：
//!   correction 落新条 active（type/scope/tags/sources/confidence 沿旧条，
//!   走 [`Lingtai::add`] 门面 + 自动批准审计事件），旧条
//!   `set_status(id, Archived, "dream", "audit: superseded by <新条id>")`
//!   （旧行自动快照进 memory_versions，软删可回滚）；
//! - **contradictory 无 correction**：audit 自身无新内容不产新条，只作废
//!   旧条（`audit: contradicted, no successor`）；
//! - **coexist**：LLM 判两者皆真（视角/时间尺度不同）→ 双 active 不动作；
//! - **unverifiable**：证据链断裂不硬裁 → conflict 兜底进 `/review`
//!   （`audit: unverifiable, needs human review`，安全阀保持人工可见）；
//! - **consistent**：不动。
//!
//! 四种 verdict 均计入 checked。失败分类与编码级（encode.rs）一致：单条
//! LLM 失败（HTTP 4xx/5xx、JSON 解析失败）→ 计数跳过；ChatClient 不可达
//! （连接错误）→ 整轮 `Err`（无状态，下轮重新独立抽样）。M3-1 起 store
//! 数据面经 async trait 调用（阻塞池桥接在 SQLite 实现内部）。
//!
//! M14（spec §12.10-3，R-M14-7）起指针分两代（见 [`resolve_transcript`]）：
//! 旧格式 `lt:t:<machine>:<date>:<id>` 照旧按末段 id 回表；新格式
//! `lt:t:<machine>:<session_id>:<hash16>` 走**哈希门控精确对照**——取该
//! 会话最新行（[`StoreBackend::latest_transcript_for`]），**行内容的
//! FNV-1a 64 == hash16 才对照**（原文逐字节在场，精确纠错）；不等
//! （Growth/Rewrite 后行内容已非编码时原文）或查无行 → 优雅跳过计
//! skipped_no_transcript（对照会产生伪矛盾，跳过是诚实行为）。
//!
//! M18（spec §12.14，R-M18-5 + T3 评审 Important 1）起新格式对照按记忆
//! 归属 owner 反解：owner 取自记忆 scope `personal:<user>`（strip 前缀后
//! 经 encode 落库映射的**逆**映射——user == default_user → owner
//! "default"，否则自映射）——只查**该 owner** 名下的会话行（跨租户不串
//! 审计）；非 personal scope（team: 等）的新格式指针
//! 无从归属捕获者 → 诚实跳过计 skipped_non_personal（独立明细计数，与
//! 悬空指针的 skipped_no_transcript 分桶）。旧格式 id 回表不受影响：行 id
//! 全局唯一，是记忆显式引用的行，无需 owner 归属。

use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::Lingtai;
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{Memory, MemoryStatus, NewEvent, NewMemory, TranscriptRecord};
use lingtai_core::redact::redact_text;

use crate::encode::{content_hash16, is_unreachable, strip_code_fence, truncate_chars};

/// 纠错级 system prompt（brief M2-5 指定底稿；M30 spec §B2 扩展四值
/// verdict + 可选 correction，保持既有输出格式约定风格）。
pub const AUDIT_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆审计员。给你一条从会话流水提炼出的记忆和该流水的原文，判断记忆陈述是否与流水事实矛盾。
verdict 取值：consistent（流水支持该记忆）/ contradictory（流水显示记忆陈述有误）/ coexist（两者皆真：视角或时间尺度不同，不构成矛盾）/ unverifiable（流水中找不到依据）。
contradictory 时可附 correction 字段：从流水原文提取的正确事实表述（一句话、自含、可直接作记忆正文）；给不出则省略该字段。
输出：仅一个 JSON 对象 {\"verdict\": \"...\", \"reason\": \"一句话依据\", \"correction\": \"正确事实表述（仅 contradictory 且给得出时附）\"}，无其他文字。";

/// 送 LLM 前的 transcript content 截断上限（chars，按字符边界，与编码级同额）。
const MAX_TRANSCRIPT_CHARS: usize = 24_000;

/// 纠错级单次裁决的 max_tokens（一个 verdict 对象 + 一句依据，远小于编码级）。
const AUDIT_MAX_TOKENS: u32 = 1024;

/// 状态翻转落款（[`Lingtai::set_status`] 门面，含索引同步）的 reason
/// 前缀（人工排查可 grep 的落款；M30 起三种固定落款——
/// `superseded by <新条id>` / `contradicted, no successor` /
/// `unverifiable, needs human review`，LLM 依据不再拼入版本链）。
const REASON_PREFIX: &str = "audit: ";

/// 纠错级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditReport {
    pub checked: usize,
    /// M30（spec §B2）三分支仲裁计数（原单一 `conflicts` 拆三）：
    /// contradictory（有/无 correction 均计）——旧条被作废（归档）数。
    pub superseded: usize,
    /// coexist（两者皆真）——双 active 不动作数。
    pub coexist: usize,
    /// unverifiable——conflict 兜底进 /review 数。
    pub unverifiable: usize,
    pub skipped_no_transcript: usize,
    /// 非 personal scope 的新格式指针跳过数（M18，R-M18-5）：记忆不归属
    /// 任何捕获者（team:/global 等），lt:t 指针无从按 owner 反解——独立
    /// 明细计数，与悬空指针的 skipped_no_transcript 分桶（additive 键）。
    pub skipped_non_personal: usize,
    pub skipped_parse_fail: usize,
    pub errors: usize,
    /// 敏感信息脱敏命中数（M11，R-M11-1）：LLM 输入侧（记忆 title/body +
    /// transcript content）与产出侧（correction 落新条正文 + 调试日志
    /// reason 字符串，B 批②）的总和。
    pub redacted: usize,
}

/// 单轮纠错：随机抽查 active episodic → 逐条对照 transcript 原文裁决 →
/// M30 三分支仲裁（见模块文档，spec §B2）。返回 `Err` 仅当整轮不可达
/// （连接错误）或底账读写失败——**无状态**（不设水位，Err 后下一轮
/// 重新独立抽样）。
/// `default_user`（T3 评审 Important 1）：scope 反解映射的配置侧——
/// `personal:<default_user>` 的记忆反解 owner "default"，与 encode 落库
/// 映射同源（见 [`owner_of_scope`]）。
/// `redact`（M11，R-M11-1）：true = 送 LLM 的记忆 title/body 与 transcript
/// content 先脱敏（**先脱敏后截断**，A1 裁定同编码级），产出侧 correction
/// （新条正文）与调试日志 reason 同过滤（B 批②——LLM 产物可能回显
/// 凭据），命中计入报告；false = 直通。
pub async fn audit_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    default_user: &str,
    sample: usize,
    redact: bool,
) -> anyhow::Result<AuditReport> {
    let mut report = AuditReport::default();
    if sample == 0 {
        return Ok(report);
    }
    let limit = u32::try_from(sample).unwrap_or(u32::MAX);

    // 随机抽样（M3-1：store 经 async trait，阻塞池在实现内部）
    let memories = lt.store.random_active_episodic(limit).await?;
    let sampled = memories.len();
    if sampled == 0 {
        return Ok(report);
    }
    // 分支①新条的后台嵌入句柄（沿 encode/upgrade R-M2-7：add 后 spawn，
    // 批处理不串行等嵌入；失败仅 warn，缺行由 `lingtai embed` backfill 补齐）
    let rt = tokio::runtime::Handle::current();

    for m in &memories {
        // sources 里的首个 transcript 指针 → 原文；指针缺失/查无原文 → 跳过
        // （M14 起两代指针分径 + M18 起 owner 反解，见 [`resolve_transcript`]）
        let t = match resolve_transcript(&lt, m, default_user).await? {
            Resolved::Row(t) => t,
            Resolved::NonPersonalScope => {
                tracing::debug!(memory_id = %m.id,
                    "dream audit: non-personal scope behind lt:t pointer; skip");
                report.skipped_non_personal += 1;
                continue;
            }
            Resolved::NoTranscript => {
                tracing::debug!(memory_id = %m.id, "dream audit: no transcript behind sources; skip");
                report.skipped_no_transcript += 1;
                continue;
            }
        };

        // 输入侧脱敏（M11）：title/body + transcript content 送 LLM 前过滤；
        // content 同编码级口径——先脱敏后截断（A1）。title 保持 Option 形态
        // （None 序列化为 null，与既有请求体一致）。
        let mut red_n = 0usize;
        let title = if redact {
            m.title.as_deref().map(|t| {
                let (out, n) = redact_text(t);
                red_n += n;
                out
            })
        } else {
            m.title.clone()
        };
        let body = if redact {
            let (b, n) = redact_text(&m.body);
            red_n += n;
            b
        } else {
            m.body.clone()
        };
        let content = if redact {
            let (c, n) = redact_text(&t.content);
            red_n += n;
            truncate_chars(&c, MAX_TRANSCRIPT_CHARS).to_string()
        } else {
            truncate_chars(&t.content, MAX_TRANSCRIPT_CHARS).to_string()
        };
        report.redacted += red_n;
        let user = serde_json::json!({
            "memory": { "title": title, "body": body },
            "transcript_content": content,
        });
        let raw = match chat
            .complete(AUDIT_SYSTEM_PROMPT, &user.to_string(), AUDIT_MAX_TOKENS)
            .await
        {
            Ok(raw) => raw,
            Err(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：Err 返回，调度层 warn 后下轮重新独立抽样
                    anyhow::bail!(
                        "dream audit round aborted at memory {}: chat unreachable: {e:#}",
                        m.id
                    );
                }
                // HTTP 4xx/5xx 等该条失败：计数跳过
                tracing::warn!(memory_id = %m.id, error = %e,
                    "dream audit: chat call failed; skip memory");
                report.errors += 1;
                continue;
            }
        };

        match parse_verdict(&raw) {
            Ok(v) => {
                report.checked += 1;
                // M30: 政策——audit 三分支仲裁（spec §B2，推翻 M2
                // 「contradictory → conflict 人工终审」）：contradictory
                // 新代旧 / coexist 并存不裁 / unverifiable 兜底进人审；
                // conflict 状态保留给 unverifiable 与 decay 硬提议
                match v.kind {
                    VerdictKind::Contradictory => {
                        // 产出侧脱敏（M11，B 批②沿袭）：correction 落新条
                        // 正文、reason 进调试日志——离开本函数边界的 LLM
                        // 产物一律过滤（关态直通零计数）
                        let (llm_reason, rn) = if redact {
                            redact_text(&v.reason)
                        } else {
                            (v.reason, 0)
                        };
                        let (correction, cn) = if redact {
                            redact_text(&v.correction)
                        } else {
                            (v.correction, 0)
                        };
                        report.redacted += rn + cn;
                        if !correction.trim().is_empty() {
                            // 分支①（新代旧，UPDATE 语义）：correction 落新条
                            // active（type/scope/tags/sources/confidence 沿
                            // 旧条；title 不沿——旧题可能同错，correction
                            // 自含事实），走 add 门面（store 落定后进索引）
                            let new = lt
                                .add(NewMemory {
                                    type_: m.type_.clone(),
                                    scope: m.scope.clone(),
                                    title: None,
                                    body: correction,
                                    confidence: m.confidence,
                                    status: MemoryStatus::Active,
                                    tags: m.tags.clone(),
                                    sources: m.sources.clone(),
                                })
                                .await?;
                            // M30（spec §B1）：自动批准审计事件——新条逐条
                            // 照落 memories.approved（actor=dream，payload 带
                            // pipeline/reason `auto:` 前缀，additive 区分
                            // 人工批准；范式同 encode/upgrade）。事件失败不
                            // 阻断 audit 主链：warn 即可（沿 dream 容错惯例）
                            if let Err(e) = lt
                                .store
                                .append_event(&NewEvent {
                                    kind: lingtai_core::APPROVED_EVENT_KIND.to_string(),
                                    actor: "dream".to_string(),
                                    payload: serde_json::json!({
                                        "memory_id": new.id,
                                        "pipeline": "audit",
                                        "reason": "auto: audit",
                                    }),
                                })
                                .await
                            {
                                tracing::warn!(memory_id = %new.id, error = %e,
                                    "dream audit: append memories.approved failed; audit continues");
                            }
                            let lt_e = Arc::clone(&lt);
                            let mid = new.id.clone();
                            rt.spawn(async move {
                                if let Err(e) = lt_e.embed_memory(&mid).await {
                                    tracing::warn!(memory_id = %mid, error = %e,
                                        "dream audit: spawned embed failed; backfill will cover");
                                }
                            });
                            // 旧条版本链快照后归档（软删可回滚），落款指向
                            // 新条（人工排查 grep 锚 + 回滚导航）。失败时新条
                            // 已落库而旧条未归档（非原子窗口）——warn 带
                            // new_id 供收尸 grep（孤儿新条 = active 无对账
                            // 归档，T5 评审 Minor-2），错误照旧上抛中断整轮。
                            // 注意：correction 新条走 add 纯插入无判重——旧条
                            // 未归档则下轮可再抽中再产新条（链式风险，递延
                            // 观测口径见 README audit_sample 指引），收尸即
                            // grep new_id。
                            let reason = format!("{REASON_PREFIX}superseded by {}", new.id);
                            if let Err(e) = lt
                                .set_status(&m.id, MemoryStatus::Archived, "dream", &reason)
                                .await
                            {
                                tracing::warn!(memory_id = %m.id, new_id = %new.id,
                                    error = %e,
                                    "dream audit: archive of superseded memory failed; \
                                     correction orphaned (grep new_id to reconcile)");
                                return Err(e);
                            }
                            tracing::debug!(memory_id = %m.id, superseded_by = %new.id,
                                llm_reason = %llm_reason,
                                "dream audit: contradictory; superseded by correction");
                            report.superseded += 1;
                        } else {
                            // 分支②（作废旧条）：audit 自身无新内容不产新条
                            let reason = format!("{REASON_PREFIX}contradicted, no successor");
                            lt.set_status(&m.id, MemoryStatus::Archived, "dream", &reason)
                                .await?;
                            tracing::debug!(memory_id = %m.id, llm_reason = %llm_reason,
                                "dream audit: contradictory without correction; archived");
                            report.superseded += 1;
                        }
                    }
                    VerdictKind::Coexist => {
                        // 分支③（并存不裁）：LLM 判两者皆真（视角/时间尺度
                        // 不同）→ 双 active 不动作
                        tracing::debug!(memory_id = %m.id,
                            "dream audit: coexist; both stay active");
                        report.coexist += 1;
                    }
                    VerdictKind::Unverifiable => {
                        // 分支④（兜底人审，B2-3）：证据链断裂不硬裁——
                        // conflict 进 /review（conflict 状态保留给本分支与
                        // decay 硬提议）
                        let reason = format!("{REASON_PREFIX}unverifiable, needs human review");
                        lt.set_status(&m.id, MemoryStatus::Conflict, "dream", &reason)
                            .await?;
                        tracing::debug!(memory_id = %m.id,
                            "dream audit: unverifiable; marked conflict for human review");
                        report.unverifiable += 1;
                    }
                    VerdictKind::Consistent => {} // 分支⑤：不动（现状保留）
                }
            }
            Err(e) => {
                tracing::warn!(memory_id = %m.id, error = %e,
                    "dream audit: LLM verdict not parseable; skip memory");
                report.skipped_parse_fail += 1;
            }
        }
    }

    // 审计事件（与 dream.encode 同款：有实际抽样的轮次才落，空转/抽零不落）
    let payload = serde_json::json!({
        "checked": report.checked,
        "superseded": report.superseded,
        "coexist": report.coexist,
        "unverifiable": report.unverifiable,
        "skipped_no_transcript": report.skipped_no_transcript,
        "skipped_non_personal": report.skipped_non_personal,
        "skipped_parse_fail": report.skipped_parse_fail,
        "errors": report.errors,
        "redacted": report.redacted,
    });
    lt.store
        .append_event(&NewEvent {
            kind: "dream.audit".into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    Ok(report)
}

/// LLM 裁决输出的形状（reason/correction 缺省容忍为空串）。
#[derive(serde::Deserialize)]
struct RawVerdict {
    verdict: String,
    #[serde(default)]
    reason: String,
    /// M30（spec §B2）：contradictory 时可选的正确事实表述（从 transcript
    /// 原文提取，可直接作新条正文；给不出则缺省空串 → 分支②）。
    #[serde(default)]
    correction: String,
}

/// verdict 取值（M30 起四值，spec §B2；其余按解析失败计）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VerdictKind {
    Consistent,
    Contradictory,
    Coexist,
    Unverifiable,
}

/// 解析后的裁决。
#[derive(Debug)]
struct Verdict {
    kind: VerdictKind,
    reason: String,
    correction: String,
}

/// 从 sources 解析首个 `lt:t:<machine>:<date>:<id>` 指针的 transcript id
/// （最后一个 `:` 之后的段，rsplit 对机器名/日期含 `:` 也稳）。无此类来源
/// 或 id 段为空（畸形指针）→ None。crate 内共享（upgrade.rs 的跨场景判定
/// 复用同一指针解析）。
///
/// M14（spec §12.10-3）起新格式 source 为
/// `lt:t:<machine>:<session_id>:<hash16>`——末段是内容哈希而非行 id，回表
/// 查无行。audit 侧对**旧格式**仍走本函数回表（现状路径不变）；新格式的
/// 对照原文由 [`resolve_transcript`] 经 [`content_pointer_of`] 哈希门控
/// 解析；场景归属（session_id）直取指针段，见 [`session_hint_of`]。
pub(crate) fn transcript_id_of(m: &Memory) -> Option<String> {
    m.sources
        .iter()
        .find(|s| s.starts_with("lt:t:"))
        .and_then(|s| s.rsplit(':').next())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// 末段是否为 M14 内容寻址 hash16 形（16 位 hex；旧格式末段恒为 26 位
/// ULID——两代生成器口径固定，无交集，判别是格式约定而非启发式）。
fn is_hash16_segment(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 从 sources 的首个 `lt:t:` 指针**直取** session_id（新格式专用）：
/// `lt:t:<machine>:<session_id>:<hash16>` 的倒数第二段。旧格式（末段
/// 非 hash16 形）→ None（其 session 归属须经 [`transcript_id_of`] 回表，
/// 由调用方处理）。crate 内共享（upgrade.rs 跨场景资格的判定输入）。
pub(crate) fn session_hint_of(m: &Memory) -> Option<String> {
    content_pointer_of(m).map(|(_, session, _)| session.to_string())
}

/// （M14，R-M14-7）解析新格式内容寻址指针 `(machine, session_id, hash16)`
/// （借用切片，无分配）：从 `lt:t:` 尾部 rsplit 取末两段（hash16 判别 +
/// session），余前缀整体为 machine（machine 名含 `:` 也稳——只剥尾两段）。
/// 旧格式（末段非 hash16 形）/ 无指针 / 空段 / **残形** → None。audit
/// 哈希门控对照（[`resolve_transcript`]）与 [`session_hint_of`] 共用本
/// 解析，单点防漂移。
///
/// 残形守卫（Fix R1，审查 F1）：二段形 `lt:t:<非空段>:<hash16>`（漏
/// session 段）session 守卫拦不住（首段非空、hash16 合法），剥尾两段的
/// 减数超余长——usize 减法下溢会 panic（sources 是无校验输入，agent 手写
/// 漏段是现实误形）。`checked_sub` 链式 `?` 让一切余长不足的形状统一
/// 优雅返回 None（audit 回落旧格式回表路径、upgrade 无场景证据，两侧
/// 均跳过不炸管线）。
pub(crate) fn content_pointer_of(m: &Memory) -> Option<(&str, &str, &str)> {
    let src = m.sources.iter().find(|s| s.starts_with("lt:t:"))?;
    let rest = &src["lt:t:".len()..];
    let mut parts = rest.rsplit(':');
    let hash = parts.next()?;
    let session = parts.next()?;
    if !is_hash16_segment(hash) || session.is_empty() {
        return None;
    }
    // 剥掉末两段（hash + session）与两个分隔符，余下整体是 machine；
    // 余长不足（二段残形缺 machine 段）→ checked_sub None 优雅拒绝
    let machine = &rest[..rest.len().checked_sub(session.len() + hash.len() + 2)?];
    (!machine.is_empty()).then_some((machine, session, hash))
}

/// （M18，R-M18-5 + T3 评审 Important 1）从记忆 scope 反解捕获者 owner——
/// encode 落库映射（[`crate::encode::scope_of_owner`]）的**逆**：
/// `personal:<user>` strip 前缀后，user == default_user → owner "default"
/// （未鉴权部署的 encode 产物落 `personal:<default_user>`——不反解回
/// "default" 则哈希门控查 `latest_transcript_for(user)` 查无行，全体退化
/// skip）；否则 owner = user（具名 owner 自映射）。非 personal scope
/// （team: 等）/ 空 user 段 → None——新格式指针的对照行查询
/// （[`StoreBackend::latest_transcript_for`]）需要 owner，无从归属即
/// 无从查行。M18 Task 4 起逆映射本体在 [`crate::encode::owner_of_scope_str`]
/// （profile 的 owners 集共用，同源），本品为其 Memory 包装。
pub(crate) fn owner_of_scope(m: &Memory, default_user: &str) -> Option<String> {
    crate::encode::owner_of_scope_str(&m.scope, default_user)
}

/// 抽中记忆的对照原文解析结果（[`resolve_transcript`] 的三态：区分
/// "非 personal scope 的跳过"与"查无原文的跳过"，R-M18-5 计数分桶）。
enum Resolved {
    /// 对照原文（新格式路径：原文逐字节在场）
    Row(TranscriptRecord),
    /// 非 personal scope 的新格式指针——无从归属捕获者（skipped_non_personal）
    NonPersonalScope,
    /// 查无原文/哈希不等/无指针/畸形（skipped_no_transcript）
    NoTranscript,
}

/// （M14，R-M14-7；M18，R-M18-5）抽中记忆的对照原文解析——两代指针分径：
///
/// - **新格式**（末段 hash16，[`content_pointer_of`] 命中）：owner 从记忆
///   scope `personal:<owner>` 反解（[`owner_of_scope`]），取**该 owner**
///   会话最新行（[`StoreBackend::latest_transcript_for`]），**行内容的
///   [`content_hash16`] == 指针 hash16 才返回**（编码时原文逐字节在场，
///   对照即精确纠错）；不等（Growth/Rewrite 后）、查无行（含他人库记忆
///   指向本人会话——owner 反解天然跨租户隔离）→ NoTranscript 优雅跳过
///   （拿最新行硬对照会产伪矛盾）；scope 非 personal → NonPersonalScope
///   （无从归属捕获者，不产伪矛盾也不跨租户猜行）；
/// - **旧格式**（末段 26 位 ULID）：照旧按 [`transcript_id_of`] 回表
///   （`lt:t:<machine>:<date>:<id>` 现状路径；行 id 全局唯一，无需 owner）。
///
/// NoTranscript / NonPersonalScope 一律由调用方分桶计数跳过。
async fn resolve_transcript(
    lt: &Lingtai,
    m: &Memory,
    default_user: &str,
) -> anyhow::Result<Resolved> {
    if let Some((machine, session, hash)) = content_pointer_of(m) {
        // M18 Task 3（R-M18-5）：owner 从记忆 scope personal:<owner> 反解
        //（Task 1 的"暂恒 default"零漂移口径到此退役）
        let Some(owner) = owner_of_scope(m, default_user) else {
            return Ok(Resolved::NonPersonalScope);
        };
        let row = lt
            .store
            .latest_transcript_for(owner.as_str(), machine, session)
            .await?;
        // 哈希门控：原文逐字节在场才可对照（内容寻址 = 原文身份证明）
        return Ok(row
            .filter(|r| content_hash16(&r.content) == hash)
            .map_or(Resolved::NoTranscript, Resolved::Row));
    }
    match transcript_id_of(m) {
        Some(id) => Ok(lt
            .store
            .get_transcript(&id)
            .await?
            .map_or(Resolved::NoTranscript, Resolved::Row)),
        None => Ok(Resolved::NoTranscript),
    }
}

/// 解析裁决 JSON：先提取 JSON 载荷切片（复用编码级 [`strip_code_fence`]，
/// 容忍围栏与前后闲聊文本），再校验 verdict 取值；坏 JSON / 未知 verdict
/// 均为解析失败（skipped_parse_fail，不误伤记忆也不误裁）。
fn parse_verdict(raw: &str) -> anyhow::Result<Verdict> {
    let v: RawVerdict = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a verdict JSON object")?;
    let kind = match v.verdict.as_str() {
        "consistent" => VerdictKind::Consistent,
        "contradictory" => VerdictKind::Contradictory,
        "coexist" => VerdictKind::Coexist,
        "unverifiable" => VerdictKind::Unverifiable,
        other => anyhow::bail!("unknown verdict: {other:?}"),
    };
    Ok(Verdict {
        kind,
        reason: v.reason,
        correction: v.correction,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_core::model::{MemoryType, TranscriptRecord};

    fn mem_with_sources(sources: &[&str]) -> Memory {
        Memory {
            id: "01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("t".into()),
            body: "正文".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: sources.iter().map(|s| s.to_string()).collect(),
            created_at: "2026-11-15T00:00:00.000000000Z".into(),
            modified_at: "2026-11-15T00:00:00.000000000Z".into(),
            last_accessed_at: None,
        }
    }

    #[test]
    fn system_prompt_constant_locked() {
        // 常量逐字在位（M2-5 底稿 + M30 扩展）；关键措辞抽样锁定
        assert!(AUDIT_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆审计员"));
        assert!(AUDIT_SYSTEM_PROMPT.contains("consistent（流水支持该记忆）"));
        assert!(AUDIT_SYSTEM_PROMPT.contains("contradictory（流水显示记忆陈述有误）"));
        // M30（spec §B2）：四值 verdict + 可选 correction
        assert!(
            AUDIT_SYSTEM_PROMPT.contains("coexist（两者皆真：视角或时间尺度不同，不构成矛盾）")
        );
        assert!(AUDIT_SYSTEM_PROMPT.contains("unverifiable（流水中找不到依据）"));
        assert!(AUDIT_SYSTEM_PROMPT.contains("contradictory 时可附 correction 字段"));
        assert!(AUDIT_SYSTEM_PROMPT.contains("给不出则省略该字段"));
        assert!(AUDIT_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(AUDIT_SYSTEM_PROMPT.contains(
            r#"{"verdict": "...", "reason": "一句话依据", "correction": "正确事实表述（仅 contradictory 且给得出时附）"}"#
        ));
    }

    #[test]
    fn transcript_id_takes_first_lt_t_pointer_last_segment() {
        let m = mem_with_sources(&[
            "lt:file:notes/x.md",
            "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa",
            "lt:t:mac-2:2026-11-16:01jdz0bbbbbbbbbbbbbbbbbbbbbb",
        ]);
        assert_eq!(
            transcript_id_of(&m).as_deref(),
            Some("01jdz0aaaaaaaaaaaaaaaaaaaaaa"),
            "取首个 lt:t: 指针的 id 段"
        );
        // 无 lt:t: 指针 → None
        assert_eq!(transcript_id_of(&mem_with_sources(&["lt:file:x.md"])), None);
        assert_eq!(transcript_id_of(&mem_with_sources(&[])), None);
        // 畸形指针（id 段为空）→ None
        assert_eq!(transcript_id_of(&mem_with_sources(&["lt:t:"])), None);
    }

    /// （M14，spec §12.10-3）session 直取只对新格式（末段 hash16）生效；
    /// 旧格式（末段 26 位 ULID）→ None（归属走 id 回表）；两代判别无交集。
    #[test]
    fn session_hint_only_resolves_new_content_addressed_format() {
        // 新格式：session_id 直取倒数第二段
        let m = mem_with_sources(&["lt:t:mac-1:m5-accept-s1:0123456789abcdef"]);
        assert_eq!(session_hint_of(&m).as_deref(), Some("m5-accept-s1"));
        let m = mem_with_sources(&["lt:file:x.md", "lt:t:mac-1:s-2:abcdef0123456789"]);
        assert_eq!(
            session_hint_of(&m).as_deref(),
            Some("s-2"),
            "跨过非 lt:t: 前导"
        );
        // 旧格式：末段 26 位 ULID → None（回表路径）
        let legacy = mem_with_sources(&["lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa"]);
        assert_eq!(session_hint_of(&legacy), None);
        // 无指针 / 空段 → None
        assert_eq!(session_hint_of(&mem_with_sources(&["lt:file:x.md"])), None);
        assert_eq!(session_hint_of(&mem_with_sources(&[])), None);
        assert_eq!(
            session_hint_of(&mem_with_sources(&["lt:t:mac-1::0123456789abcdef"])),
            None
        );
    }

    /// （M14，R-M14-7）三段解析：machine/session/hash16 借用直取；旧格式
    /// （末段 ULID）→ None；machine 含 `:` 只剥尾两段仍稳；空段 → None。
    #[test]
    fn content_pointer_parses_three_segments_new_format_only() {
        let m = mem_with_sources(&["lt:t:mac-1:s-1:0123456789abcdef"]);
        assert_eq!(
            content_pointer_of(&m),
            Some(("mac-1", "s-1", "0123456789abcdef")),
            "新格式三段直取"
        );
        // 跨过非 lt:t: 前导；machine 含 ':' 只剥尾两段
        let m = mem_with_sources(&["lt:file:x.md", "lt:t:mac:1:s-2:abcdef0123456789"]);
        assert_eq!(
            content_pointer_of(&m),
            Some(("mac:1", "s-2", "abcdef0123456789"))
        );
        // 旧格式（末段 26 位 ULID）→ None（走 transcript_id_of 回表路径）
        let legacy = mem_with_sources(&["lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa"]);
        assert_eq!(content_pointer_of(&legacy), None);
        // 无指针 / 空段 → None
        assert_eq!(
            content_pointer_of(&mem_with_sources(&["lt:file:x.md"])),
            None
        );
        assert_eq!(content_pointer_of(&mem_with_sources(&[])), None);
        assert_eq!(
            content_pointer_of(&mem_with_sources(&["lt:t:mac-1::0123456789abcdef"])),
            None,
            "空 session → None"
        );
        assert_eq!(
            content_pointer_of(&mem_with_sources(&["lt:t::s-1:0123456789abcdef"])),
            None,
            "空 machine → None"
        );
    }

    /// （Fix R1，审查 F1）二段残形 `lt:t:<非空段>:<hash16>`（漏 session 段，
    /// machine 段整个缺失——首段被 rsplit 当作 session，剥尾两段的减数超
    /// 余长）：不得 usize 下溢 panic，优雅返回 None（audit 回落旧格式
    /// 回表路径查无行跳过、upgrade 无场景证据跳过——两侧到达路径的集成
    /// 断言见 tests）。F2：空 machine 三段形（`lt:t::s:<hash>`）钉死为
    /// None（Task A 的 session_hint_of 旧实现对它回 Some——两种都优雅，
    /// 统一按残形拒绝，测试钉死现行为防漂移）。
    #[test]
    fn content_pointer_rejects_residual_shapes_without_underflow() {
        // 二段残形：session 守卫拦不住（首段非空、hash16 合法），
        // 减法下溢点必须优雅让位
        let residual = mem_with_sources(&["lt:t:onlyseg:0123456789abcdef"]);
        assert_eq!(
            content_pointer_of(&residual),
            None,
            "二段残形 → None（不得下溢 panic）"
        );
        assert_eq!(session_hint_of(&residual), None, "session 直取同 None");
        // F2：空 machine 三段形现行为 = None（钉死）
        let empty_machine = mem_with_sources(&["lt:t::s-9:0123456789abcdef"]);
        assert_eq!(content_pointer_of(&empty_machine), None);
        assert_eq!(session_hint_of(&empty_machine), None);
    }

    /// （M18，R-M18-5 + T3 评审 Important 1）owner 反解 = encode 落库映射
    /// 的逆：user == default_user → "default"；具名 owner 自映射；非
    /// personal scope（team:）/ 空 user 段 / 无前缀 → None。
    #[test]
    fn owner_of_scope_strips_personal_prefix() {
        let mut m = mem_with_sources(&[]);
        // default_user="accept"：personal:accept → owner "default"（未鉴权
        // 产物映射反解）
        m.scope = "personal:accept".into();
        assert_eq!(owner_of_scope(&m, "accept"), Some("default".to_string()));
        // 具名 owner 自映射（不受 default_user 影响）
        m.scope = "personal:alice".into();
        assert_eq!(owner_of_scope(&m, "accept"), Some("alice".to_string()));
        // default_user="default"（缺省配置）：personal:default → "default"
        // （恒等亦走映射分支）
        m.scope = "personal:default".into();
        assert_eq!(owner_of_scope(&m, "default"), Some("default".to_string()));
        m.scope = "team:eng".into();
        assert_eq!(
            owner_of_scope(&m, "accept"),
            None,
            "非 personal scope → None"
        );
        m.scope = "personal:".into();
        assert_eq!(owner_of_scope(&m, "accept"), None, "空 owner 段 → None");
        m.scope = "personalish:alice".into();
        assert_eq!(owner_of_scope(&m, "accept"), None, "前缀须精确为 personal:");
    }

    #[test]
    fn parse_verdict_accepts_bare_fenced_and_defaulted_reason() {
        let v = parse_verdict(r#"{"verdict":"contradictory","reason":"流水显示用 npm"}"#).unwrap();
        assert_eq!(v.kind, VerdictKind::Contradictory);
        assert_eq!(v.reason, "流水显示用 npm");
        assert_eq!(v.correction, "", "correction 缺省容忍为空串（分支②）");
        // M30（spec §B2）：contradictory + correction 完整形状
        let v = parse_verdict(
            r#"{"verdict":"contradictory","reason":"流水显示用 npm","correction":"本仓库统一用 npm 管理依赖。"}"#,
        )
        .unwrap();
        assert_eq!(v.kind, VerdictKind::Contradictory);
        assert_eq!(v.correction, "本仓库统一用 npm 管理依赖。");
        // coexist 四值之一
        let v = parse_verdict(r#"{"verdict":"coexist","reason":"两者皆真"}"#).unwrap();
        assert_eq!(v.kind, VerdictKind::Coexist);
        // ```json 围栏 + 尾随 ```：正常解析
        let fenced =
            parse_verdict("```json\n{\"verdict\":\"consistent\",\"reason\":\"ok\"}\n```").unwrap();
        assert_eq!(fenced.kind, VerdictKind::Consistent);
        // 无语言标注围栏 + 前后空白 + reason 缺省（容忍为空串）
        let bare = parse_verdict("  ```\n{\"verdict\":\"unverifiable\"}\n```  ").unwrap();
        assert_eq!(bare.kind, VerdictKind::Unverifiable);
        assert_eq!(bare.reason, "");
    }

    #[test]
    fn parse_verdict_tolerates_chitchat_around_fenced_object() {
        // T4-M1 递延（encode/audit 共用提取法）：verdict JSON 前后夹闲聊
        // 文本 + 围栏 → 首 { 到末 } 切片提取后正常解析
        let chatty = "分析完成，裁决如下：\n```json\n{\"verdict\":\"contradictory\",\"reason\":\"流水与记忆相反\"}\n```\n如需复核请查看原文。";
        let v = parse_verdict(chatty).unwrap();
        assert_eq!(v.kind, VerdictKind::Contradictory);
        assert_eq!(v.reason, "流水与记忆相反");

        // 无围栏、纯前后闲聊
        let bare = "结论：{\"verdict\":\"consistent\"} 完毕。";
        assert_eq!(parse_verdict(bare).unwrap().kind, VerdictKind::Consistent);
    }

    #[test]
    fn parse_verdict_rejects_bad_json_and_unknown_verdict() {
        let e = parse_verdict("not json").unwrap_err();
        assert!(e.to_string().contains("not a verdict JSON object"), "{e:#}");
        let e = parse_verdict(r#"{"verdict":"bogus"}"#).unwrap_err();
        assert!(e.to_string().contains("unknown verdict"), "{e:#}");
        // 编码级输出形状（JSON 数组）在纠错级是坏输出
        assert!(parse_verdict(r#"[{"body":"..."}]"#).is_err());
        // verdict 非字符串（类型错）同样解析失败
        assert!(parse_verdict(r#"{"verdict":1}"#).is_err());
    }

    #[test]
    fn transcript_record_shape_unused_guard() {
        // 保持 TranscriptRecord 构造可用性说明：audit 不直接消费 TranscriptRecord
        // 的 machine/date 段（只取末段 id），此测试锁死该理解不漂移。
        let t = TranscriptRecord {
            id: "01jdz0cccccccccccccccccccccc".into(),
            at: "2026-11-15T08:00:00.000000000Z".into(),
            owner: "default".into(),
            machine: "mac-1".into(),
            project: "p".into(),
            session_id: "s".into(),
            agent: "claude-code".into(),
            content: "c".into(),
        };
        let mut m = mem_with_sources(&[]);
        m.sources = vec![format!(
            "lt:t:{}:{}:{}",
            t.machine,
            t.at.split('T').next().unwrap_or(""),
            t.id
        )];
        assert_eq!(transcript_id_of(&m).as_deref(), Some(t.id.as_str()));
    }
}
