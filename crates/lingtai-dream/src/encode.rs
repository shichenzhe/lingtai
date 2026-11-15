//! 编码级（encode pass，brief M2-4）：水位驱动的 transcripts → episodic 提炼。
//!
//! 一轮流程：读水位 → [`Store::unprocessed_transcripts`] 扫一批 → 逐条
//! （content 截断 24k chars 后）调 LLM → 解析 JSON 数组 → 幂等判重入库 →
//! 全部处理完推进水位。core 的全部同步调用（sqlite 底账 + tantivy 索引，
//! fsync 级延迟）一律经 [`tokio::task::spawn_blocking`] 下阻塞池执行，
//! 避免阻塞 async 运行时（与 lingtai-mcp direct.rs 同约定）。失败分类
//! （brief 步骤 5）：
//! - 单条失败（HTTP 4xx/5xx 响应、JSON 解析失败、条目校验失败）→ 计数跳过，
//!   **水位仍推进**（坏条不重试）；
//! - ChatClient 整轮不可达（连接错误，含 DNS）→ 返回 `Err`，**水位不动**，
//!   调度层 warn 后下一轮重试同一批。
//!
//! 幂等判重（裁定 R-M2-3）：入库前查 sources 含 `lt:t:<machine>:<date>:<id>`
//! 的既有条目（[`Store::memories_by_source`]），命中 → `skipped_dup`。
//! 每条新建记忆后台 `tokio::spawn` 嵌入（M2-9 R-M2-7：不串行等嵌入；
//! 失败仅 warn，缺行由 `lingtai embed` backfill 补齐）。

use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::Lingtai;
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{MemoryStatus, MemoryType, NewEvent, NewMemory, TranscriptRecord};

/// 编码级 system prompt（逐字常量，brief M2-4 指定，勿改动措辞）。
pub const ENCODE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆编码器。从一段编码 Agent 的会话流水（JSONL）中提炼值得长期记住的隐性经验。
只提炼：明确的决策与选型理由、新发现的长效约束/规则、踩坑与根因、用户表达的偏好、敲定的固定流程。
不要记录：易变事实（当前坐标/临时状态/文件当前内容）、寒暄、单次查询结果、可以从代码推导的信息。
输出：仅一个 JSON 数组，无其他文字。每元素 {\"title\": \"简短标题(<=20字)\", \"body\": \"一两句完整陈述，剥离单次场景\", \"tags\": [\"主题\"], \"type\": \"episodic\"}。
没有值得记的内容时输出 []。";

/// dream_state 表中的编码级水位键。
pub const WATERMARK_KEY: &str = "encode_watermark";

/// 单条 transcript 送 LLM 前的 content 截断上限（chars，按字符边界）。
const MAX_CONTENT_CHARS: usize = 24_000;

/// 编码级 LLM 调用的 max_tokens（提炼输出上限，非截断输入）。
const ENCODE_MAX_TOKENS: u32 = 4096;

/// 编码级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EncodeReport {
    pub transcripts_scanned: usize,
    pub memories_created: usize,
    pub skipped_parse_fail: usize,
    pub skipped_llm_error: usize,
    pub skipped_dup: usize,
}

/// LLM 单条输出的元素形状（title/tags 可缺省；wire 里的 "type" 键
/// 按约定恒为 "episodic"，入库类型由本层固定，故不反序列化该字段）。
#[derive(serde::Deserialize)]
struct RawItem {
    #[serde(default)]
    title: Option<String>,
    body: String,
    #[serde(default)]
    tags: Vec<String>,
}

/// 单轮编码：水位扫描 → 逐条 LLM 提炼 → 幂等判重入库 → 推进水位。
/// 返回 `Err` 仅当整轮不可达（连接错误）或底账读写失败——水位不动。
pub async fn encode_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    default_user: &str,
    batch: usize,
) -> anyhow::Result<EncodeReport> {
    let mut report = EncodeReport::default();
    let limit = u32::try_from(batch.max(1)).unwrap_or(u32::MAX);
    // 异步嵌入任务的 spawn 句柄（M2-9 R-M2-7：每条 add 后 spawn 嵌入，
    // 批处理不串行等嵌入；在阻塞池线程里用显式 Handle spawn）
    let rt = tokio::runtime::Handle::current();

    // 水位读取 + 批扫描（同步 core 调用 → 阻塞池）
    let (_watermark, transcripts) = {
        let lt = Arc::clone(&lt);
        on_blocking_pool(move || {
            let wm = lt.store.get_dream_state(WATERMARK_KEY)?;
            let ts = lt.store.unprocessed_transcripts(wm.as_deref(), limit)?;
            Ok((wm, ts))
        })
        .await?
    };
    report.transcripts_scanned = transcripts.len();

    let scope = format!("personal:{default_user}");
    // 最后一条已处理 transcript 的 id（本轮结束写回水位；各失败分类均推进，
    // 唯独整轮不可达提前 bail 时不会走到写回）。
    let mut last_processed: Option<String> = None;

    for t in &transcripts {
        let source = transcript_source(t);
        // 幂等判重（R-M2-3）：该 transcript 已产出过记忆 → 跳过并推进
        let dup = {
            let lt = Arc::clone(&lt);
            let source = source.clone();
            on_blocking_pool(move || Ok(!lt.store.memories_by_source(&source)?.is_empty())).await?
        };
        if dup {
            tracing::debug!(transcript_id = %t.id, "dream encode: duplicate transcript; skip");
            report.skipped_dup += 1;
            last_processed = Some(t.id.clone());
            continue;
        }

        let content = truncate_chars(&t.content, MAX_CONTENT_CHARS);
        let raw = match chat
            .complete(ENCODE_SYSTEM_PROMPT, content, ENCODE_MAX_TOKENS)
            .await
        {
            Ok(raw) => raw,
            Err(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：水位不动，调度层 warn 后下轮重试同一批
                    anyhow::bail!(
                        "dream encode round aborted at transcript {}: chat unreachable: {e:#}",
                        t.id
                    );
                }
                // HTTP 4xx/5xx 等该条失败：跳过坏条，水位仍推进
                tracing::warn!(transcript_id = %t.id, error = %e,
                    "dream encode: chat call failed; skip transcript (watermark advances)");
                report.skipped_llm_error += 1;
                last_processed = Some(t.id.clone());
                continue;
            }
        };

        match parse_items(&raw, &scope, &source) {
            Ok(items) => {
                let created = items.len();
                if created > 0 {
                    let lt = Arc::clone(&lt);
                    let t_id = t.id.clone();
                    let rt = rt.clone();
                    on_blocking_pool(move || {
                        for m in items {
                            let mem = lt.add(m)?;
                            // R-M2-7：spawn 后台嵌入（fire-and-forget）——
                            // embedder 未配置时空转；失败仅 warn，缺行由
                            // `lingtai embed` backfill 补齐
                            let lt_e = Arc::clone(&lt);
                            let mid = mem.id.clone();
                            rt.spawn(async move {
                                if let Err(e) = lt_e.embed_memory(&mid).await {
                                    tracing::warn!(memory_id = %mid, error = %e,
                                        "dream encode: spawned embed failed; backfill will cover");
                                }
                            });
                            tracing::debug!(memory_id = %mem.id, transcript_id = %t_id,
                                "dream encode: episodic memory created");
                        }
                        Ok(())
                    })
                    .await?;
                }
                report.memories_created += created;
                last_processed = Some(t.id.clone());
            }
            Err(e) => {
                tracing::warn!(transcript_id = %t.id, error = %e,
                    "dream encode: LLM output not a valid memory array; skip transcript \
                     (watermark advances)");
                report.skipped_parse_fail += 1;
                last_processed = Some(t.id.clone());
            }
        }
    }

    if report.transcripts_scanned > 0 {
        if let Some(id) = &last_processed {
            let lt = Arc::clone(&lt);
            let id = id.clone();
            on_blocking_pool(move || lt.store.set_dream_state(WATERMARK_KEY, &id)).await?;
        }
        let lt = Arc::clone(&lt);
        let payload = serde_json::json!({
            "transcripts_scanned": report.transcripts_scanned,
            "memories_created": report.memories_created,
            "skipped_parse_fail": report.skipped_parse_fail,
            "skipped_llm_error": report.skipped_llm_error,
            "skipped_dup": report.skipped_dup,
        });
        on_blocking_pool(move || {
            lt.store.append_event(&NewEvent {
                kind: "dream.encode".into(),
                actor: "dream".into(),
                payload,
            })
        })
        .await?;
    }
    Ok(report)
}

/// 在阻塞线程池上跑一段同步 core 工作（sqlite/tantivy 均为阻塞调用，
/// 直接在 async 上下文执行会拖慢同 runtime 的 API 请求；
/// 参照 lingtai-mcp direct.rs 的包裹约定）。crate 内共享（audit.rs 复用）。
pub(crate) async fn on_blocking_pool<T, F>(f: F) -> anyhow::Result<T>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .context("dream blocking task join failed")?
}

/// transcript 的记忆来源标识：`lt:t:<machine>:<date>:<id>`（date 取 at 的日期部分）。
fn transcript_source(t: &TranscriptRecord) -> String {
    let date = t.at.split('T').next().unwrap_or("");
    format!("lt:t:{}:{}:{}", t.machine, date, t.id)
}

/// 解析 LLM 输出为待入库记忆列表：先提取 JSON 载荷切片（[`strip_code_fence`]：
/// 容忍 markdown 围栏与前后闲聊文本——vLLM/本地模型常把有效 JSON 包在
/// ```json ... ``` 里甚至夹闲聊，直接解析会落入 parse_fail 且水位推进 =
/// 该 transcript 编码永久丢失），再按
/// JSON 数组反序列化，逐条构造 `NewMemory` 并校验（body 空/越界等构造
/// 失败按整条解析失败计）。空数组（"没有值得记的内容"）返回空列表。
fn parse_items(raw: &str, scope: &str, source: &str) -> anyhow::Result<Vec<NewMemory>> {
    let items: Vec<RawItem> = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a JSON array of memory items")?;
    let mut out = Vec::with_capacity(items.len());
    for (i, it) in items.into_iter().enumerate() {
        let title = it
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let m = NewMemory {
            type_: MemoryType::Episodic,
            scope: scope.to_string(),
            title,
            body: it.body.trim().to_string(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: it.tags,
            sources: vec![source.to_string()],
        };
        m.validate()
            .with_context(|| format!("LLM memory item #{i} failed validation"))?;
        out.push(m);
    }
    Ok(out)
}

/// 从 LLM 原始输出中提取 JSON 载荷：取首个 `[`/`{` 到末个 `]`/`}` 的
/// 切片（含定界符）。这是对"只剥围栏"的升级（T4-M1 递延根治）：vLLM/
/// 本地模型常在围栏或 JSON 前后夹闲聊文本（"好的，以下是……"），首尾
/// 定界符切片同时容忍围栏与闲聊——围栏内纯 JSON 的既有场景结果不变。
/// 找不到成对定界符时原样返回（交给上层按坏输出分类，行为与旧版一致）。
/// crate 内共享（audit.rs 的 verdict JSON 同样容忍，brief M2-5）。
pub fn strip_code_fence(raw: &str) -> &str {
    let t = raw.trim();
    let start = t.find(['[', '{']);
    let end = t.rfind([']', '}']);
    match (start, end) {
        (Some(s), Some(e)) if s < e => &t[s..=e],
        _ => t,
    }
}

/// 错误链中是否为 reqwest 连接类失败（连不上/DNS）——整轮不可达的判据。
/// HTTP 4xx/5xx 由 [`ChatClient::complete`] 以文本 bail，不含 reqwest::Error，
/// 天然落入"单条失败推进"分支。crate 内共享（audit.rs 复用同一分类）。
pub(crate) fn is_unreachable(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_connect)
    })
}

/// 截断到前 `n` 个字符（按字符边界，不切碎 UTF-8；与 core::llm 同语义）。
/// crate 内共享（audit.rs 的 transcript_content 同额截断）。
pub(crate) fn truncate_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_constant_locked() {
        // 常量逐字在位（brief 全文）；关键措辞抽样锁定
        assert!(ENCODE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆编码器"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("仅一个 JSON 数组"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("没有值得记的内容时输出 []"));
    }

    #[test]
    fn parse_items_accepts_optional_fields_and_empty_array() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        let none = parse_items("[]", scope, source).unwrap();
        assert!(none.is_empty());
        let one = parse_items(r#"[{"body":"统一用 pnpm。"}]"#, scope, source).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].title, None);
        assert!(one[0].tags.is_empty());
        assert_eq!(one[0].type_, MemoryType::Episodic);
        assert_eq!(one[0].sources, vec![source]);
    }

    #[test]
    fn parse_items_tolerates_code_fenced_json() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        // ```json 围栏 + 尾随 ```：正常解析入库
        let fenced =
            "```json\n[{\"title\":\"选型\",\"body\":\"统一用 pnpm。\",\"tags\":[\"工程\"]}]\n```";
        let items = parse_items(fenced, scope, source).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title.as_deref(), Some("选型"));
        // 无语言标注的围栏 + 前后空白
        assert!(
            parse_items("  ```\n[]\n```  ", scope, source)
                .unwrap()
                .is_empty()
        );
        // 缺尾栏（截断输出）：剥前导行后照常解析
        assert_eq!(
            parse_items("```json\n[{\"body\":\"内容。\"}]", scope, source)
                .unwrap()
                .len(),
            1
        );
        // 只有围栏头无内容 → 仍是解析失败（坏输出分类不变）
        assert!(parse_items("```json", scope, source).is_err());
    }

    #[test]
    fn parse_items_tolerates_chitchat_around_json() {
        // T4-M1 递延：围栏/JSON 前后夹闲聊文本（vLLM/本地模型常见）——
        // 首 [ 到末 ] 切片提取后仍能入库，而不是 parse_fail + 水位推进
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        let chatty = "好的，以下是提炼出的记忆：\n```json\n[{\"title\":\"闲聊\",\"body\":\"围栏前后有闲聊文本也要能入库。\"}]\n```\n希望对你有帮助。";
        let items = parse_items(chatty, scope, source).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title.as_deref(), Some("闲聊"));

        // 无围栏、纯前后闲聊同样提取
        let chatty2 = "提炼结果如下：[{\"body\":\"裸 JSON 前后带闲聊文本。\"}] 以上。";
        assert_eq!(parse_items(chatty2, scope, source).unwrap().len(), 1);

        // 纯闲聊无任何 JSON 定界符 → 仍是解析失败（坏输出分类不变）
        assert!(parse_items("这段输出里没有任何 JSON 载荷", scope, source).is_err());
    }

    #[test]
    fn parse_items_rejects_bad_json_and_empty_body() {
        let e = parse_items("not json", "personal:hjx", "s").unwrap_err();
        assert!(e.to_string().contains("not a JSON array"), "{e:#}");
        let e = parse_items(r#"[{"body":"   "}]"#, "personal:hjx", "s").unwrap_err();
        assert!(e.to_string().contains("validation"), "{e:#}");
    }

    #[test]
    fn truncate_chars_respects_char_boundaries() {
        assert_eq!(truncate_chars("字字字", 2), "字字");
        assert_eq!(truncate_chars("abc", 10), "abc");
        assert_eq!(truncate_chars("", 5), "");
    }

    #[test]
    fn transcript_source_uses_date_part_of_at() {
        let t = TranscriptRecord {
            id: "01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            at: "2026-11-15T08:00:00.000000000Z".into(),
            machine: "mac-1".into(),
            project: "p".into(),
            session_id: "s".into(),
            agent: "claude-code".into(),
            content: "c".into(),
        };
        assert_eq!(
            transcript_source(&t),
            "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa"
        );
    }
}
