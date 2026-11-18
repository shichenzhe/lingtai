//! 画像级（profile pass，M12-TB，spec §12.8-4）：聚合 `personal:<default_user>`
//! 的 user/feedback 型 active 记忆 → LLM 归纳 → 以 `lt:profile:<user>` 为
//! source 的 **pending user 型**画像记忆单键 upsert（进审核队列；批准后
//! 旧画像版本链可回滚——裁定 R-M12-3：提议恒 pending）。
//!
//! 一轮流程：
//!
//! 1. **聚合输入**：scope 内 user/feedback 型、status=active 的全部记忆
//!    （**排除既有画像件本身**——sources 含本 pass 的 `lt:profile:` 键者
//!    是派生物而非素材，纳入会让画像自我引用漂移；被排除后本 pass 自己
//!    的写入/批准翻转也不扰动输入水位）。user 在前 feedback 在后，各按
//!    `list_memories` 的 modified_at DESC 序——输入序确定。空集 → 全零
//!    报告（不触 LLM、不落事件），但仍推进输入水位（见 3）。
//! 2. **LLM 归纳**：输入 title/body 先脱敏（M11 四管同款：`redact = true`
//!    缺省开）→ 序列化 `{"memories":[{title,body}...]}` → 截断 24k chars
//!    → [`ChatClient::complete`]（system prompt 中文常量，输出仅
//!    `{"profile": "...", "tags": [...]}`）。
//! 3. **稳态水位（M6 同款安静铁则）**：dream_state `pf:<user>` 键存**输入
//!    集水位**（排除画像件后的 user/feedback 行——**任意状态**——的最大
//!    modified_at；集合成员变化必然刷新该行 modified_at：新增/编辑/状态
//!    翻转都刷，删除不存在；空集记 "-"）。水位未动 → 整轮安静跳过（零
//!    重送 LLM、零事件）。**memo 只在归纳落定后写**（新建/更新/内容未变
//!    跳过/空素材）：LLM 失败（宕机/HTTP 4xx/5xx/坏 JSON）与底账写失败
//!    不落 memo → 下轮重试同输入。
//! 4. **单键 upsert**（幂等 = 内容不变不更新，版本链不动）：
//!    探测 sources **精确含** `lt:profile:<user>` 的既有条目
//!    （`memories_by_source` 是前缀匹配，`lt:profile:default` 会误中
//!    `lt:profile:default2`——逐条核对精确成员，与 REST upsert 端点同款）：
//!    - 无 → `lt.add`（pending user 型，confidence 0.6，sources=[键]）；
//!    - 有且 (title, body, tags) 未变 → **no-op**（不 update、不刷
//!      modified_at、不留版本快照）；
//!    - 有且内容变化 → `lt.update` 同 id 版本链更新（旧行快照入
//!      memory_versions，actor=`dream`，reason `dream profile distillation`
//!      可 grep）；**落点恒 pending**——已批准画像被改写后重新进审核
//!      队列（R-M12-3）。
//!
//!    写入成功后 `tokio::spawn` 后台嵌入（同 encode/upgrade：不串行等
//!    嵌入，失败仅 warn，缺行由 `lingtai embed` backfill 补齐）。
//! 5. **事件** `dream.profile`（actor=`dream`，报告字段 + source 键入
//!    payload；全零报告的空转轮不落）。
//!
//! 失败分类沿编码级（encode.rs）：ChatClient 不可达（连接错误，含 DNS）
//! → 整轮 `Err`（调度层 warn，下轮重试）；HTTP 4xx/5xx 与 JSON 解析/
//! 校验失败 → 计数跳过（事件照落、memo 不写）。
//!
//! 指针族隔离：`lt:profile:` 键**不入**升级级的 `lt:e:` 对账扫描——
//! 对账只认 type==semantic 且 sources 前缀 `lt:e:` 的行（画像件是 user
//! 型），无交叉；encode 的 `lt:t:` 判重前缀亦不相交。

use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::Lingtai;
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewEvent, NewMemory};
use lingtai_core::redact::redact_text;

use crate::encode::{is_unreachable, strip_code_fence, truncate_chars};

/// 画像级 system prompt（中文常量；输出形状 brief M12-TB 指定，勿改动措辞）。
pub const PROFILE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的用户画像归纳器。给你一位用户的全部 user/feedback 型记忆（偏好、反馈与长期特征），归纳为一段综合的用户画像陈述。
只依据给出的记忆归纳，不得臆造记忆之外的结论。
输出：仅一个 JSON 对象 {\"profile\": \"一段用户画像陈述\", \"tags\": [\"主题\"]}，无其他文字。";

/// 画像级单轮 max_tokens（一段画像陈述 + 标签，与升格级同额）。
const PROFILE_MAX_TOKENS: u32 = 1024;

/// 送 LLM 前的输入截断上限（chars，按字符边界——与编码级 transcript 同额）。
const MAX_INPUT_CHARS: usize = 24_000;

/// 画像提议的固定 confidence（人工批准前的一档置信，与升格级提议同额）。
const PROPOSAL_CONFIDENCE: f64 = 0.6;

/// 版本链更新 reason（人工排查可 grep）。
const PROFILE_UPDATE_REASON: &str = "dream profile distillation";

/// 画像件的来源键：`lt:profile:<user>`（单键 upsert 的幂等锚）。
pub fn profile_source(user: &str) -> String {
    format!("lt:profile:{user}")
}

/// dream_state 输入水位键：`pf:<user>` → 值 = 排除画像件后的 user/feedback
/// 行（任意状态）最大 modified_at（空集 = "-"）。稳态安静（M6 同款）：
/// 水位未动整轮跳过，零重送 LLM。
pub fn profile_memo_key(user: &str) -> String {
    format!("pf:{user}")
}

/// 画像级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfileReport {
    /// 聚合输入条数（scope 内 user/feedback 型 active，排除画像件本身）。
    pub memories_scanned: usize,
    /// 新建画像（此前无该 source 条目）。
    pub created: usize,
    /// 版本链更新（内容变化；落点恒 pending）。
    pub updated: usize,
    /// 幂等跳过（归纳内容与既有画像一致：不更新、版本链不动）。
    pub skipped_unchanged: usize,
    pub skipped_llm_error: usize,
    pub skipped_parse_fail: usize,
    /// 敏感信息脱敏命中数（M11 四管同款）：输入侧（记忆 title/body）+
    /// 产出侧（画像 body）的总和。
    pub redacted: usize,
}

/// LLM 输出的形状（tags 可缺省）。
#[derive(serde::Deserialize)]
struct RawProfile {
    profile: String,
    #[serde(default)]
    tags: Vec<String>,
}

/// 解析后的画像。
#[derive(Debug)]
struct Distilled {
    body: String,
    tags: Vec<String>,
}

/// 单轮画像归纳：聚合 → LLM → pending user 型画像单键 upsert。
/// 返回 `Err` 仅当整轮不可达（连接错误）或底账读写失败。`redact`
/// （M11 同款）：true = 送 LLM 的记忆 title/body 与产出的画像 body 双重
/// 过滤（命中计报告 `redacted`）；false = 直通。
pub async fn profile_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    default_user: &str,
    redact: bool,
) -> anyhow::Result<ProfileReport> {
    let mut report = ProfileReport::default();
    let scope = format!("personal:{default_user}");
    let source = profile_source(default_user);

    // 1+3. 输入集与水位集（排除画像件本身）：user/feedback × 任意状态
    let mut watermark_rows: Vec<Memory> = Vec::new();
    for t in [MemoryType::User, MemoryType::Feedback] {
        let rows = lt
            .store
            .list_memories(Some(&t), None, Some(&scope), u32::MAX, 0)
            .await?;
        watermark_rows.extend(
            rows.into_iter()
                .filter(|m| !m.sources.iter().any(|s| s == &source)),
        );
    }
    let watermark = watermark_rows
        .iter()
        .map(|m| m.modified_at.as_str())
        .max()
        .unwrap_or("-")
        .to_string();
    let memo_key = profile_memo_key(default_user);
    if lt
        .store
        .get_dream_state(&memo_key)
        .await?
        .is_some_and(|stored| stored >= watermark)
    {
        // 稳态安静（M6 同款）：输入未动 → 零重送、零事件
        return Ok(report);
    }

    // 聚合输入 = 水位集取 active
    let inputs: Vec<&Memory> = watermark_rows
        .iter()
        .filter(|m| m.status == MemoryStatus::Active)
        .collect();
    report.memories_scanned = inputs.len();
    if inputs.is_empty() {
        // 空素材：全零报告（memo 推进——下轮安静），不触 LLM 不落事件
        lt.store.set_dream_state(&memo_key, &watermark).await?;
        return Ok(report);
    }

    // 2. 输入侧脱敏 + 序列化（user 在前 feedback 在后，各按库序——确定）
    let mut red_n = 0usize;
    let members: Vec<serde_json::Value> = inputs
        .iter()
        .map(|m| {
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
            serde_json::json!({"title": title, "body": body})
        })
        .collect();
    report.redacted += red_n;
    let user = serde_json::json!({ "memories": members }).to_string();
    let user = truncate_chars(&user, MAX_INPUT_CHARS).to_string();

    let raw = match chat
        .complete(PROFILE_SYSTEM_PROMPT, &user, PROFILE_MAX_TOKENS)
        .await
    {
        Ok(raw) => raw,
        Err(e) => {
            if is_unreachable(&e) {
                // 整轮不可达：Err 返回（memo 未写），调度层 warn 后下轮
                // 重试同一输入
                anyhow::bail!("dream profile round aborted: chat unreachable: {e:#}");
            }
            tracing::warn!(error = %e, "dream profile: chat call failed; skip round");
            report.skipped_llm_error += 1;
            finish_with_event(&lt, &source, &report).await?;
            return Ok(report);
        }
    };

    let distilled = match parse_profile(&raw) {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "dream profile: LLM output not parseable; skip round");
            report.skipped_parse_fail += 1;
            finish_with_event(&lt, &source, &report).await?;
            return Ok(report);
        }
    };

    // 产出侧脱敏（M11 第二道网）：画像 body 入库前再过一遍（LLM 可能
    // 回显输入里漏网的凭据）；tags 是受控短标签，与 encode 同口径不过滤
    let (body, n) = if redact {
        redact_text(&distilled.body)
    } else {
        (distilled.body, 0)
    };
    report.redacted += n;

    let new = NewMemory {
        type_: MemoryType::User,
        scope: scope.clone(),
        title: None,
        body,
        confidence: PROPOSAL_CONFIDENCE,
        status: MemoryStatus::Pending,
        tags: distilled.tags,
        sources: vec![source.clone()],
    };
    new.validate()
        .context("LLM profile proposal failed validation")?;

    // 4. 单键 upsert：探测 sources 精确含该键的既有条目（前缀探测 + 精确核对）
    let existing = probe_by_source(&lt, &source).await?;
    // 后台嵌入句柄（同 encode/upgrade：写后 spawn，不串行等嵌入）
    let rt = tokio::runtime::Handle::current();
    match existing {
        None => {
            let mem = lt.add(new).await?;
            spawn_embed(&lt, &rt, &mem.id);
            report.created += 1;
            tracing::debug!(memory_id = %mem.id, "dream profile: pending profile created");
        }
        Some(old) => {
            if (old.title.as_deref(), old.body.as_str(), old.tags.as_slice())
                == (new.title.as_deref(), new.body.as_str(), new.tags.as_slice())
            {
                // 幂等：内容不变不更新（版本链不动、modified_at 不刷）
                report.skipped_unchanged += 1;
                tracing::debug!(memory_id = %old.id, "dream profile: content unchanged; skip");
            } else {
                let mem = lt
                    .update(&old.id, &new, "dream", PROFILE_UPDATE_REASON)
                    .await?;
                spawn_embed(&lt, &rt, &mem.id);
                report.updated += 1;
                tracing::debug!(memory_id = %mem.id,
                    "dream profile: profile updated via version chain (pending)");
            }
        }
    }

    // 归纳落定（新建/更新/内容未变）才写水位 memo——失败轮（Err /
    // llm_error / parse_fail / upsert 报错）不落，下轮重试同输入
    lt.store.set_dream_state(&memo_key, &watermark).await?;
    finish_with_event(&lt, &source, &report).await?;
    Ok(report)
}

/// 探测 sources **精确含** `source` 的既有条目（`memories_by_source` 前缀
/// 匹配——`lt:profile:a` 会误中 `lt:profile:ab`，逐条核对精确成员；与
/// REST upsert-by-source 端点同款手法）。取首见（探测序确定）。
async fn probe_by_source(lt: &Lingtai, source: &str) -> anyhow::Result<Option<Memory>> {
    for id in lt.store.memories_by_source(source).await? {
        if let Some(m) = lt.store.get_memory_quiet(&id).await? {
            if m.sources.iter().any(|s| s == source) {
                return Ok(Some(m));
            }
        }
    }
    Ok(None)
}

/// 非零报告落 `dream.profile` 事件（全零空转轮不落——稳态安静）。
async fn finish_with_event(
    lt: &Lingtai,
    source: &str,
    report: &ProfileReport,
) -> anyhow::Result<()> {
    if *report == ProfileReport::default() {
        return Ok(());
    }
    let payload = serde_json::json!({
        "memories_scanned": report.memories_scanned,
        "created": report.created,
        "updated": report.updated,
        "skipped_unchanged": report.skipped_unchanged,
        "skipped_llm_error": report.skipped_llm_error,
        "skipped_parse_fail": report.skipped_parse_fail,
        "redacted": report.redacted,
        "source": source,
    });
    lt.store
        .append_event(&NewEvent {
            kind: "dream.profile".into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    Ok(())
}

/// 写后后台嵌入（fire-and-forget；embedder 未配置时空转，失败仅 warn——
/// 缺行由 `lingtai embed` backfill 补齐）。
fn spawn_embed(lt: &Arc<Lingtai>, rt: &tokio::runtime::Handle, id: &str) {
    let lt = Arc::clone(lt);
    let id = id.to_string();
    rt.spawn(async move {
        if let Err(e) = lt.embed_memory(&id).await {
            tracing::warn!(memory_id = %id, error = %e,
                "dream profile: spawned embed failed; backfill will cover");
        }
    });
}

/// 解析 LLM 输出为画像：先提取 JSON 载荷切片（复用编码级
/// [`strip_code_fence`]——容忍围栏与前后闲聊），再反序列化；坏 JSON /
/// 缺 `profile` 键 / 画像空白（无可归纳内容却硬输出）均为解析失败
/// （skipped_parse_fail）。
fn parse_profile(raw: &str) -> anyhow::Result<Distilled> {
    let p: RawProfile = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a profile JSON object")?;
    let body = p.profile.trim().to_string();
    anyhow::ensure!(!body.is_empty(), "profile statement is empty");
    Ok(Distilled { body, tags: p.tags })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_constant_locked() {
        // 常量关键措辞抽样锁定（输出形状 brief 指定）
        assert!(PROFILE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的用户画像归纳器"));
        assert!(PROFILE_SYSTEM_PROMPT.contains("user/feedback 型记忆"));
        assert!(PROFILE_SYSTEM_PROMPT.contains("不得臆造"));
        assert!(PROFILE_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(
            PROFILE_SYSTEM_PROMPT.contains(r#"{"profile": "一段用户画像陈述", "tags": ["主题"]}"#)
        );
    }

    #[test]
    fn source_and_memo_key_formats() {
        assert_eq!(profile_source("default"), "lt:profile:default");
        assert_eq!(profile_source("hjx"), "lt:profile:hjx");
        assert_eq!(profile_memo_key("default"), "pf:default");
        // 与 lt:e:/lt:t: 指针族前缀不相交（升级级对账/编码级判重不受扰）
        assert!(!profile_source("default").starts_with("lt:e:"));
        assert!(!profile_source("default").starts_with("lt:t:"));
    }

    #[test]
    fn parse_profile_accepts_bare_fenced_and_chitchat() {
        let d = parse_profile(r#"{"profile":"偏好中文。","tags":["偏好"]}"#).unwrap();
        assert_eq!(d.body, "偏好中文。");
        assert_eq!(d.tags, vec!["偏好".to_string()]);
        // 围栏 + 前后闲聊（复用编码级首尾定界提取）
        let chatty = "归纳完成：\n```json\n{\"profile\":\"重视迁移步骤。\"}\n```\n以上。";
        let d = parse_profile(chatty).unwrap();
        assert_eq!(d.body, "重视迁移步骤。");
        assert!(d.tags.is_empty(), "tags 缺省容忍为空");
        // 前后空白 trim
        let d = parse_profile(r#"{"profile":"  带空白。  "}"#).unwrap();
        assert_eq!(d.body, "带空白。");
    }

    #[test]
    fn parse_profile_rejects_bad_output() {
        let e = parse_profile("not json").unwrap_err();
        assert!(e.to_string().contains("not a profile JSON object"), "{e:#}");
        // 缺 profile 键 / 空白画像 / 编码级数组形状（本级的坏输出）
        assert!(parse_profile(r#"{"tags":[]}"#).is_err());
        assert!(parse_profile(r#"{"profile":"   "}"#).is_err());
        assert!(parse_profile(r#"[{"body":"..."}]"#).is_err());
    }
}
