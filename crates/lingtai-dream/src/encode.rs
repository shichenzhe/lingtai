//! 编码级（encode pass，brief M2-4）：水位驱动的 transcripts → episodic 提炼。
//!
//! 一轮流程：读水位 → [`Lingtai::store`] 的 `unprocessed_transcripts` 扫一批
//! → 逐条（content 截断 24k chars 后）调 LLM → 解析 JSON 数组 → 幂等判重
//! 入库 → 全部处理完推进水位。M3-1 起 store 数据面经 async trait
//! （`StoreBackend`）调用，阻塞池桥接在 SQLite 实现内部。失败分类
//! （brief 步骤 5）：
//! - 单条失败（HTTP 4xx/5xx 响应、JSON 解析失败、条目校验失败）→ 计数跳过，
//!   **水位仍推进**（坏条不重试）；
//! - ChatClient 整轮不可达（连接错误，含 DNS）→ 返回 `Err`，**水位不动**，
//!   调度层 warn 后下一轮重试同一批。
//!
//! 幂等判重（裁定 R-M2-3）：入库前查 sources 含 `lt:t:<machine>:<session_id>:<hash16>`
//! 的既有条目（store 的 `memories_by_source`），命中 → `skipped_dup`。
//! M14（spec §12.10-3）起 source 内容寻址化（hash16 = content 的 FNV-1a 64），
//! 配合 dream_state `enc:t:<machine>:<session_id>` 哈希水位——同会话重捕获
//! 同内容（Unchanged）整条 NOOP，不再因换行 id 跨不过判重而全量重编码。
//! 每条新建记忆后台 `tokio::spawn` 嵌入（M2-9 R-M2-7：不串行等嵌入；
//! 失败仅 warn，缺行由 `lingtai embed` backfill 补齐）。

use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::Lingtai;
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{MemoryStatus, MemoryType, NewEvent, NewMemory, TranscriptRecord};
use lingtai_core::redact::redact_text;

/// 编码级 system prompt（逐字常量，brief M2-4 指定，勿改动措辞）。
pub const ENCODE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆编码器。从一段编码 Agent 的会话流水（JSONL）中提炼值得长期记住的隐性经验。
只提炼：明确的决策与选型理由、新发现的长效约束/规则、踩坑与根因、用户表达的偏好、敲定的固定流程。
不要记录：易变事实（当前坐标/临时状态/文件当前内容）、寒暄、单次查询结果、可以从代码推导的信息。
输出：仅一个 JSON 数组，无其他文字。每元素 {\"title\": \"简短标题(<=20字)\", \"body\": \"一两句完整陈述，剥离单次场景\", \"tags\": [\"主题\"], \"type\": \"episodic\"}。
没有值得记的内容时输出 []。";

/// dream_state 表中的编码级水位键。
pub const WATERMARK_KEY: &str = "encode_watermark";

/// dream_state 表中的编码级"最近已编码哈希"水位键（M14，spec §12.10-3）：
/// `enc:t:<machine>:<session_id>` → 该会话最近一次**成功编码**内容的
/// hash16（[`content_hash16`]）。同会话重捕获同内容（Unchanged）→
/// 同哈希 → 整条 NOOP（skipped_dup 同类计数）；parse_fail/llm_error
/// 未编码成，不记（重捕获同内容可再试一次）。
pub fn encode_session_key(machine: &str, session_id: &str) -> String {
    format!("enc:t:{machine}:{session_id}")
}

/// content 的 FNV-1a 64 十六进制（16 位定宽小写；非安全边界——内容寻址
/// 判重用，与 serve l0 指纹 / 升级级 `ug:` 键同款确定性哈希族，跨进程/
/// 跨编译版本稳定）。
pub fn content_hash16(content: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in content.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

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
    /// 敏感信息脱敏命中数（M11，R-M11-1）：LLM 输入侧（transcript
    /// content）+ 产出侧（memory title/body）两道网的总和；`redact = false`
    /// 时恒 0（直通）。
    pub redacted: usize,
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
/// `redact`（M11，R-M11-1）：true = LLM 输入侧（content，**先脱敏后截断**
/// ——preflight A1：脱敏标记不吃 24k 窗口预算）与产出侧（memory title/body）
/// 双重过滤，命中计入报告；false = 直通。
pub async fn encode_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    default_user: &str,
    batch: usize,
    redact: bool,
) -> anyhow::Result<EncodeReport> {
    let mut report = EncodeReport::default();
    let limit = u32::try_from(batch.max(1)).unwrap_or(u32::MAX);
    // 异步嵌入任务的 spawn 句柄（M2-9 R-M2-7：每条 add 后 spawn 嵌入，
    // 批处理不串行等嵌入；显式 Handle spawn 与本函数解耦）
    let rt = tokio::runtime::Handle::current();

    // 水位读取 + 批扫描（M3-1 起 store 经 async trait，阻塞池在实现内部）
    let transcripts = {
        let wm = lt.store.get_dream_state(WATERMARK_KEY).await?;
        lt.store
            .unprocessed_transcripts(wm.as_deref(), limit)
            .await?
    };
    report.transcripts_scanned = transcripts.len();

    let scope = format!("personal:{default_user}");
    // 最后一条已处理 transcript 的 id（本轮结束写回水位；各失败分类均推进，
    // 唯独整轮不可达提前 bail 时不会走到写回）。
    let mut last_processed: Option<String> = None;

    for t in &transcripts {
        let hash = content_hash16(&t.content);
        let source = transcript_source(t);
        let enc_key = encode_session_key(&t.machine, &t.session_id);
        // 同哈希水位跳过（M14，spec §12.10-3）：该会话最近已编码内容与
        // 当前逐字节相同（重捕获 Unchanged 等，行 id 已换）→ 整条 NOOP
        if lt.store.get_dream_state(&enc_key).await?.as_deref() == Some(hash.as_str()) {
            tracing::debug!(transcript_id = %t.id, "dream encode: same content hash; skip");
            report.skipped_dup += 1;
            last_processed = Some(t.id.clone());
            continue;
        }
        // 幂等判重（R-M2-3，双保险）：该 content 寻址 source 已产出过记忆
        // → 跳过并推进；命中时回补哈希水位（水位缺失/被清而记忆在场的
        // 存量收敛路径）
        if !lt.store.memories_by_source(&source).await?.is_empty() {
            lt.store.set_dream_state(&enc_key, &hash).await?;
            tracing::debug!(transcript_id = %t.id, "dream encode: duplicate transcript; skip");
            report.skipped_dup += 1;
            last_processed = Some(t.id.clone());
            continue;
        }

        // 输入侧脱敏（M11）：先 redact 后截断（A1 裁定——脱敏标记不吃
        // 24k 窗口预算：先截断后脱敏会让替换标记占窗、可见内容失真）
        let (content_red, n_red) = if redact {
            redact_text(&t.content)
        } else {
            (t.content.clone(), 0)
        };
        report.redacted += n_red;
        let content = truncate_chars(&content_red, MAX_CONTENT_CHARS);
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
                for mut m in items {
                    // 产出侧脱敏（M11 双重过滤第二道网）：LLM 回显/补全的
                    // 凭据（截断边界半截 token 等）入库前再过一遍——
                    // title 与 body 两道（B 批①：标题同样可能回显凭据）
                    if redact {
                        let (body, n) = redact_text(&m.body);
                        m.body = body;
                        report.redacted += n;
                        if let Some(t) = m.title.as_deref() {
                            let (title, n) = redact_text(t);
                            m.title = Some(title);
                            report.redacted += n;
                        }
                    }
                    let mem = lt.add(m).await?;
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
                    tracing::debug!(memory_id = %mem.id, transcript_id = %t.id,
                        "dream encode: episodic memory created");
                }
                report.memories_created += created;
                // 编码成功（含空数组产出）：推进该会话"最近已编码"哈希水位
                // ——下次同内容（换行 id 的重捕获）在此整条 NOOP
                lt.store.set_dream_state(&enc_key, &hash).await?;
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
            lt.store.set_dream_state(WATERMARK_KEY, id).await?;
        }
        let payload = serde_json::json!({
            "transcripts_scanned": report.transcripts_scanned,
            "memories_created": report.memories_created,
            "skipped_parse_fail": report.skipped_parse_fail,
            "skipped_llm_error": report.skipped_llm_error,
            "skipped_dup": report.skipped_dup,
            "redacted": report.redacted,
        });
        lt.store
            .append_event(&NewEvent {
                kind: "dream.encode".into(),
                actor: "dream".into(),
                payload,
            })
            .await?;
    }
    Ok(report)
}

/// transcript 的记忆来源标识（M14 内容寻址，spec §12.10-3）：
/// `lt:t:<machine>:<session_id>:<hash16>`（hash16 = content 的
/// [`content_hash16`]）——判重键不再含行 id（重捕获换 id 跨不过判重的
/// 缺口由此收口）。M14 前旧格式 `lt:t:<machine>:<date>:<id>` 存量不迁移
/// 不受扰：软失效联动按"旧格式精确键（core 的
/// [`lingtai_core::model::legacy_transcript_source`]）+ 新格式前缀"双查询
/// 覆盖两代产物。
fn transcript_source(t: &TranscriptRecord) -> String {
    format!(
        "lt:t:{}:{}:{}",
        t.machine,
        t.session_id,
        content_hash16(&t.content)
    )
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
/// crate 内共享（audit.rs 的 transcript_content 同额截断）；M13-TB 起
/// serve 的 L0 会话摘要（`/api/l0`）跨 crate 复用同一截断语义。
pub fn truncate_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 检索/嵌入文本形状：`title + 空行 + body`（无标题即 body）——与门面
/// [`Lingtai::embed_memory`] 的嵌入文本同形状（其内部为私有 fn，crate 内
/// 镜像实现）。crate 内共享（upgrade/merge 的 BM25 退化检索共用）。
pub(crate) fn search_text(m: &lingtai_core::model::Memory) -> String {
    match m.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{t}\n\n{}", m.body),
        None => m.body.clone(),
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

    /// FNV-1a 64 标准向量（宽 x 定参；`{h:016x}` 定宽 16 位小写）。
    #[test]
    fn content_hash16_fnv1a_vectors() {
        assert_eq!(content_hash16(""), "cbf29ce484222325");
        assert_eq!(content_hash16("a"), "af63dc4c8601ec8c");
        assert_eq!(content_hash16("foobar"), "85944171f73967e8");
        assert_eq!(content_hash16("会话内容").len(), 16, "定宽 16 hex");
        // 内容差一字节 → 哈希全变（判重键的内容敏感性）
        assert_ne!(content_hash16("内容甲"), content_hash16("内容乙"));
    }

    /// （M14，R-M14-4）source 内容寻址：`lt:t:<machine>:<session_id>:<hash16>`
    /// ——不含行 id（重捕获换 id 不再改判重键），date 段退役。
    #[test]
    fn transcript_source_is_content_addressed() {
        let t = TranscriptRecord {
            id: "01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            at: "2026-11-15T08:00:00.000000000Z".into(),
            owner: "default".into(),
            machine: "mac-1".into(),
            project: "p".into(),
            session_id: "s".into(),
            agent: "claude-code".into(),
            content: "c".into(),
        };
        assert_eq!(
            transcript_source(&t),
            format!("lt:t:mac-1:s:{}", content_hash16("c")),
            "新格式 = machine:session_id:content 哈希，与行 id/at 无关"
        );
        // 同内容同 session 换行 id（重捕获）→ 判重键不变
        let t2 = TranscriptRecord {
            id: "01jdz0zzzzzzzzzzzzzzzzzzzz".into(),
            at: "2026-11-19T09:00:00.000000000Z".into(),
            ..t.clone()
        };
        assert_eq!(transcript_source(&t), transcript_source(&t2));
    }

    /// （M14，R-M14-4）dream_state 哈希水位键：`enc:t:<machine>:<session_id>`
    /// ——与 encode_watermark（行 id 水位）正交，按会话维度各持一键。
    #[test]
    fn encode_session_key_shape() {
        assert_eq!(encode_session_key("mac-1", "s-9"), "enc:t:mac-1:s-9");
        assert_ne!(
            encode_session_key("mac-1", "s-9"),
            encode_session_key("mac-2", "s-9"),
            "machine 维度隔离"
        );
    }
}
