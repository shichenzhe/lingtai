//! 会话摘要层：`GET /api/l0`——**未经审核的
//! 最近会话滚动摘要**，供 `lingtai generate`（AGENTS_MD 目标）头部段消费。
//!
//! 输入：**请求者本人**最近 N 个会话（`recent_session_transcripts`：按
//! (machine, session_id) 去重、`at` 降序取前 N）。owner
//! 口径沿身份链：**身份即 owner**——请求者 token 解析出的用户名
//! （未鉴权 / 无鉴权模式恒 "default"，与 `default_user` 记忆库配置无关
//! ——会话摘要端点是底账视图不是记忆库视图；与 capture 的 owner 注入同口径）。
//! 他人行不进窗口、不占窗口名额。授权面：已认证全局门
//! （中间件 401 已拒未认证；reader+ 可读，无逐行 scope 判定）。
//!
//! 流程（每次请求）：
//! 1. `[gen] l0 = false` → **404**（配置性关停 = 能力不存在，
//!    端点不撒谎）；
//! 2. 零本人 transcripts → 200 `{summary: "", sessions: 0, cached: false}`
//!    （不足 N 会话返回现有全部——窗口取 min(N, 现有)）；
//! 3. 指纹 = 所选行 `(id, content)` 确定性哈希（FNV-1a 64，
//!    字段定界防拼接歧义）+ 所选行数 N——**不依赖 `at`**（时钟扰动不改
//!    指纹；同会话重捕获换 id/content 即变指纹触发重算）。`gen_cache`
//!    行（cache_key 由 owner + 窗口参数派生：`l0:o=<owner>:s=N:
//!    l=L`——default 也用新格式，内部键非 wire 面；旧键自然失效重算一次）
//!    指纹命中 → 直接返回缓存载荷（`cached: true`，**零 LLM 调用**）；
//! 4. 未命中 → 输入侧 redact（**必过滤**，无开关——transcripts 可能含
//!    凭据）→ 序列化 JSON → 截断 24k chars → LLM（中文 system prompt
//!    常量，行数上限 `[gen] l0_lines` 注入）→ 产出侧再 redact（双重
//!    过滤，dream 惯例）+ 行数服务端钳制 ≤ l0_lines → 落缓存 → 200
//!    （`cached: false`）。
//!
//! 失败语义：端点如实 503，gen 侧降级省段不阻塞（端点不撒谎，
//! 客户端容错）：`llm.chat` 未配置/配置非法、LLM HTTP 失败、空产出
//! → 503（通用文案，细节只进服务端日志）。缓存写失败不致命（warn 后
//! 照常 200——缓存是优化，缺行下一请求重算）。

use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use lingtai_dream::encode::{DEFAULT_OWNER, truncate_chars};
use lingtai_dream::redact::redact_text;
use lingtai_llm::ChatClient;
use lingtai_types::model::TranscriptRecord;

use crate::AppState;
use crate::auth::AuthContext;

/// 会话摘要 system prompt（中文常量；`{LINES}` 占位符在调用处替换为
/// `[gen] l0_lines` 的值——行数是配置参数，常量只锁措辞）。
pub const SESSION_SUMMARY_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的会话摘要器。给你若干个编码 Agent 会话的流水（JSON，每会话含 machine/session_id/agent/content），产出一段供 Agent 开新会话时快速回顾的中文摘要。
只依据给出的会话内容归纳，不得臆造会话之外的结论。
输出：不超过 {LINES} 行的中文纯文本摘要（无标题、无列表符号、无 JSON、无其他文字）。";

/// 送 LLM 前的输入截断上限（chars，按字符边界——与编码级/画像级同额）。
const MAX_INPUT_CHARS: usize = 24_000;

/// `/api/l0` 运行态（`[gen]` 节的装配产物，`run()` 构建后随 AppState
/// 冻结——配置在进程生命周期内不变）。
#[derive(Clone)]
pub struct GenState {
    /// 端点开关（false → 404）。
    pub enabled: bool,
    /// 输入窗口：最近会话数 N（消费时钳 ≥1；不足 N 返回现有全部）。
    pub sessions: usize,
    /// 产出行数上限（system prompt 注入 + 服务端钳制）。
    pub lines: usize,
    /// chat 客户端槽（`[llm.chat]` 装配；槽内 None = 能力缺失 → 有
    /// transcripts 时 503，零 transcripts 的空响应不受影响）。共享槽：
    /// 模型接入设置保存后热刷新原地换新，飞行中的请求持旧值自然用完。
    pub chat: ChatSlot,
}

/// l0 chat 共享槽（GenState 持有；serve 组合根收集句柄进热刷新面）。
pub type ChatSlot = Arc<std::sync::RwLock<Option<Arc<ChatClient>>>>;

/// 空槽。
pub(crate) fn empty_chat_slot() -> ChatSlot {
    Arc::new(std::sync::RwLock::new(None))
}

/// 按生效 `[llm.chat]` 建客户端（启动装配与热刷新共用单源）：建不出按
/// "能力缺失"处理（单次 warn；端点届时 503）——与 dream 调度器同口径。
pub(crate) fn build_chat(llm: &crate::LlmCfg) -> Option<Arc<ChatClient>> {
    llm.chat.as_ref().and_then(|c| match ChatClient::new(c) {
        Ok(client) => Some(Arc::new(client)),
        Err(e) => {
            tracing::warn!(error = %e, "GET /api/l0 将 503：llm.chat 配置无效（单次提示）");
            None
        }
    })
}

impl GenState {
    /// 给定客户端建槽（测试直构注入 wiremock 客户端用；生产装配走
    /// [`GenState::build`]）。
    pub fn chat_slot(chat: Option<Arc<ChatClient>>) -> ChatSlot {
        Arc::new(std::sync::RwLock::new(chat))
    }
}

impl Default for GenState {
    fn default() -> Self {
        Self {
            enabled: true,
            sessions: 8,
            lines: 15,
            chat: empty_chat_slot(),
        }
    }
}

impl GenState {
    /// 从 `[gen]` + `[llm]` 配置装配（`run()` 启动消费）。chat 建不出按
    /// "能力缺失"处理（单次 warn；端点届时 503）——与 dream 调度器同口径。
    pub fn build(cfg: &crate::GenCfg, llm: &crate::LlmCfg) -> Self {
        Self {
            enabled: cfg.l0,
            sessions: cfg.l0_sessions,
            lines: cfg.l0_lines,
            chat: Arc::new(std::sync::RwLock::new(build_chat(llm))),
        }
    }
}

/// 缓存载荷（`gen_cache.payload` 的 JSON 形状；命中时原样回放）。
#[derive(serde::Serialize, serde::Deserialize)]
struct CachedPayload {
    summary: String,
    sessions: usize,
    generated_at: String,
}

/// `gen_cache` 键：owner + 窗口参数派生
/// `l0:o=<owner>:s=<N>:l=<L>`——owner 命名空间（跨用户缓存不得串；配置
/// 变 → 换键 → 旧缓存自然失效）。default 也用新格式（内部键非 wire 面；
/// 旧键 `l0:s=N:l=L` 自然失效重算一次，无害）。
fn cache_key(owner: &str, sessions: usize, lines: usize) -> String {
    format!("l0:o={owner}:s={sessions}:l={lines}")
}

/// 输入指纹：所选行 `(id, content)` 的 FNV-1a 64 确定性哈希
/// （字段定界混入 `0x1f`——防 `"ab"+"c"` 与 `"a"+"bc"` 拼接歧义）+ 所选
/// 行数 N。不依赖 `at`（时钟扰动不改指纹）；同会话重捕获换 id/content
/// 即变指纹 → 缓存未命中 → 重算。FNV-1a 对非对抗性输入足够（缓存失效
/// 判据，非安全哈希）；16 hex 定长。
fn fingerprint_of(rows: &[TranscriptRecord]) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = FNV_OFFSET;
    fn mix(h: &mut u64, part: &str) {
        for b in part.as_bytes() {
            *h ^= u64::from(*b);
            *h = h.wrapping_mul(FNV_PRIME);
        }
        *h ^= 0x1f;
        *h = h.wrapping_mul(FNV_PRIME);
    }
    mix(&mut h, &rows.len().to_string());
    for r in rows {
        mix(&mut h, &r.id);
        mix(&mut h, &r.content);
    }
    format!("{h:016x}")
}

/// RFC3339 UTC 时间戳（固定 9 位纳秒——与底账时间戳同形）。
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// 剥掉产出外层的 markdown 围栏（LLM 惯性包裹 ``` 纯文本；无围栏原样
/// trim 返回）。**不**复用 dream 的 `strip_code_fence`——那个按首 `[`/`{`
/// 切 JSON 载荷，会把摘要里的 `[REDACTED:*]` 标记误当定界符切坏。
fn strip_outer_fence(raw: &str) -> &str {
    let t = raw.trim();
    let Some(rest) = t.strip_prefix("```") else {
        return t;
    };
    // 跳过语言标注行（```text 等）；无换行的退化围栏按整体处理
    let body = rest.split_once('\n').map(|(_, b)| b).unwrap_or(rest);
    let body = body.trim();
    body.strip_suffix("```").map(str::trim).unwrap_or(body)
}

/// `GET /api/l0`：见模块注释的流程与失败语义。授权面 = 已认证全局门
/// （中间件 401 已拒未认证；无鉴权模式直通——stats 同款）。数据面按
/// **请求者身份**过滤——身份即 owner（token 用户名；
/// 未鉴权 / 无鉴权模式恒 [`DEFAULT_OWNER`]，与 `default_user` 记忆库配置
/// 无关——会话摘要端点是底账视图；与 capture 的 owner 注入同口径），窗口/指纹/
/// cache_key 全按该 owner 命名空间。
pub(crate) async fn view(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let g = &st.session_summary;
    // 配置性关停 = 能力不存在 → 404（非 503：不是"坏了"而是"没有"）
    if !g.enabled {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": "l0 summary endpoint disabled ([gen] l0 = false)"
            })),
        )
            .into_response();
    }
    // 请求者身份即 owner（读路径无 scope 判定，不建 ScopeGuard——
    // 免一次 ACL 快照；身份解析与 capture 的 guard.user() 同源）
    let owner = auth
        .map(|e| e.0.user)
        .unwrap_or_else(|| DEFAULT_OWNER.to_string());
    let window = g.sessions.max(1);
    let rows = match st
        .lt
        .store
        .recent_session_transcripts(&owner, window as u32)
        .await
    {
        Ok(rows) => rows,
        Err(e) => return crate::api::error_response(e),
    };
    if rows.is_empty() {
        // 零本人 transcripts：空摘要形态（不触 LLM、不落缓存——空态重算零成本）
        return l0_response("", 0, &now_rfc3339(), false);
    }

    // 指纹缓存：命中直接回放，零 LLM 调用
    let fingerprint = fingerprint_of(&rows);
    let key = cache_key(&owner, window, g.lines);
    let cached = match st.lt.store.get_gen_cache(&key).await {
        Ok(c) => c,
        Err(e) => return crate::api::error_response(e),
    };
    if let Some(row) = cached
        && row.fingerprint == fingerprint
    {
        if let Ok(payload) = serde_json::from_str::<CachedPayload>(&row.payload) {
            tracing::debug!(cache_key = %key, "l0: cache hit; LLM untouched");
            return l0_response(
                &payload.summary,
                payload.sessions,
                &payload.generated_at,
                true,
            );
        }
        tracing::warn!(cache_key = %key, "l0: cached payload corrupt; recomputing");
    }

    // LLM 路径：chat 缺失 / 调用失败 / 空产出 → 如实 503
    let Some(chat) = g.chat.read().unwrap_or_else(|e| e.into_inner()).clone() else {
        return unavailable("llm.chat not configured");
    };
    // 输入侧脱敏（必过滤，无开关）→ 序列化 → 截断（先脱敏后截断，A1 同款）
    let mut sessions = Vec::with_capacity(rows.len());
    for t in &rows {
        let (content, _) = redact_text(&t.content);
        sessions.push(serde_json::json!({
            "machine": t.machine,
            "session_id": t.session_id,
            "agent": t.agent,
            "content": content,
        }));
    }
    let user = serde_json::json!({ "sessions": sessions }).to_string();
    let user = truncate_chars(&user, MAX_INPUT_CHARS);
    let system = SESSION_SUMMARY_SYSTEM_PROMPT.replace("{LINES}", &g.lines.to_string());
    // 行数感知的输出预算：每行 128 tokens、下限 1024（15 行 → 1920）、
    // 上限 4096（与编码级同顶）
    let max_tokens: u32 = (g.lines.saturating_mul(128)).clamp(1024, 4096) as u32;
    let out = chat.complete_with_usage(&system, user, max_tokens).await;
    if let Ok(c) = &out {
        metrics::counter!("lingtai_dream_llm_tokens_total", "pass" => "l0", "direction" => "prompt")
            .increment(c.prompt_tokens);
        metrics::counter!(
            "lingtai_dream_llm_tokens_total",
            "pass" => "l0",
            "direction" => "completion"
        )
        .increment(c.completion_tokens);
    }
    let raw = match out.map(|c| c.content) {
        Ok(raw) => raw,
        Err(e) => {
            tracing::warn!(error = %e, "l0: chat call failed; returning 503");
            return unavailable("llm call failed");
        }
    };
    let text = strip_outer_fence(&raw);
    if text.is_empty() {
        tracing::warn!("l0: chat returned empty summary; returning 503");
        return unavailable("llm returned empty summary");
    }
    // 行数服务端钳制（≤ l0_lines——prompt 约束的兜底）+ 产出侧脱敏
    // （第二道网：LLM 回显输入里漏网的凭据）
    let summary: String = text
        .lines()
        .take(g.lines.max(1))
        .collect::<Vec<_>>()
        .join("\n");
    let (summary, _) = redact_text(&summary);

    // 落缓存（失败不致命——warn 后照常返回；缺行下一请求重算）
    let generated_at = now_rfc3339();
    let payload = CachedPayload {
        summary: summary.clone(),
        sessions: rows.len(),
        generated_at: generated_at.clone(),
    };
    if let Err(e) = st
        .lt
        .store
        .set_gen_cache(
            &key,
            &serde_json::to_string(&payload).unwrap_or_default(),
            &fingerprint,
        )
        .await
    {
        tracing::warn!(error = %e, cache_key = %key, "l0: cache write failed (non-fatal)");
    }
    l0_response(&summary, rows.len(), &generated_at, false)
}

/// 200 响应（`{summary, sessions, generated_at, cached}`）。
fn l0_response(summary: &str, sessions: usize, generated_at: &str, cached: bool) -> Response {
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "summary": summary,
            "sessions": sessions,
            "generated_at": generated_at,
            "cached": cached,
        })),
    )
        .into_response()
}

// 503 响应（通用文案；细节只进服务端日志）。
fn unavailable(reason: &str) -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": format!("l0 summary unavailable: {reason}") })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, content: &str) -> TranscriptRecord {
        TranscriptRecord {
            id: id.into(),
            at: "2026-11-18T00:00:00.000000000Z".into(),
            owner: "default".into(),
            machine: "mac-1".into(),
            project: "p".into(),
            session_id: "s".into(),
            agent: "claude-code".into(),
            content: content.into(),
            purged_at: None,
            untrusted: false,
        }
    }

    /// prompt 常量措辞锁定（占位符 `{LINES}` 在调用处替换）。
    #[test]
    fn system_prompt_constant_locked() {
        assert!(SESSION_SUMMARY_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的会话摘要器"));
        assert!(SESSION_SUMMARY_SYSTEM_PROMPT.contains("不得臆造"));
        assert!(SESSION_SUMMARY_SYSTEM_PROMPT.contains("不超过 {LINES} 行的中文纯文本摘要"));
        let filled = SESSION_SUMMARY_SYSTEM_PROMPT.replace("{LINES}", "15");
        assert!(filled.contains("不超过 15 行"));
        assert!(!filled.contains("{LINES}"), "占位符应全被替换");
    }

    /// 指纹：确定性（同输入同指纹）、内容/行数敏感（重捕获
    /// 变 id 或 content 即变）、`at` 不参与（时钟扰动不改指纹）、拼接
    /// 定界（("ab","c") 与 ("a","bc") 不同指纹）。
    #[test]
    fn fingerprint_deterministic_and_sensitive() {
        let rows = [rec("01A", "内容甲"), rec("01B", "内容乙")];
        let again = [rec("01A", "内容甲"), rec("01B", "内容乙")];
        assert_eq!(fingerprint_of(&rows), fingerprint_of(&again), "确定性");

        let recaptured = [rec("01C", "内容甲"), rec("01B", "内容乙")];
        assert_ne!(
            fingerprint_of(&rows),
            fingerprint_of(&recaptured),
            "同会话重捕获换 id → 变指纹"
        );

        let edited = [rec("01A", "内容甲改"), rec("01B", "内容乙")];
        assert_ne!(
            fingerprint_of(&rows),
            fingerprint_of(&edited),
            "content 变 → 变指纹"
        );

        // at 扰动不改指纹
        let mut shifted = rows.clone();
        shifted[0].at = "2027-01-01T00:00:00.000000000Z".into();
        assert_eq!(fingerprint_of(&rows), fingerprint_of(&shifted), "at 不参与");

        // 行数 N 参与（+N）：同 (id, content) 前缀、多一行 → 变指纹
        let longer = [rows[0].clone(), rows[1].clone(), rec("01D", "内容丙")];
        assert_ne!(fingerprint_of(&rows), fingerprint_of(&longer), "N 参与");

        // 字段定界：id/content 拼接歧义防
        let ab_c = [rec("ab", "c")];
        let a_bc = [rec("a", "bc")];
        assert_ne!(fingerprint_of(&ab_c), fingerprint_of(&a_bc));
    }

    /// 围栏剥离：无围栏 trim、带语言标注围栏、纯围栏退化形。
    #[test]
    fn strip_outer_fence_variants() {
        assert_eq!(strip_outer_fence("  摘要正文\n"), "摘要正文");
        assert_eq!(
            strip_outer_fence("```text\n第一行\n第二行\n```\n"),
            "第一行\n第二行"
        );
        assert_eq!(strip_outer_fence("```\n围栏内\n```"), "围栏内");
        // 摘要含 [REDACTED:*] 标记不被误切（不用 JSON 定界切片的原因）
        assert_eq!(
            strip_outer_fence("密钥 [REDACTED:api_key] 已脱敏"),
            "密钥 [REDACTED:api_key] 已脱敏"
        );
    }

    /// cache_key 形状：`l0:o=<owner>:s=<N>:l=<L>`——owner
    /// 命名空间 + 窗口参数派生（default 也用新格式——内部键非 wire 面；
    /// gen_cache 旧键自然失效重算一次，无害）。
    #[test]
    fn cache_key_derives_from_owner_and_window_params() {
        assert_eq!(cache_key("default", 8, 15), "l0:o=default:s=8:l=15");
        assert_eq!(cache_key("alice", 8, 15), "l0:o=alice:s=8:l=15");
        assert_ne!(
            cache_key("alice", 8, 15),
            cache_key("bob", 8, 15),
            "owner 维度隔离（跨用户缓存不得串）"
        );
        assert_ne!(cache_key("alice", 8, 15), cache_key("alice", 8, 30));
        assert_ne!(cache_key("alice", 8, 15), cache_key("alice", 10, 15));
    }
}
