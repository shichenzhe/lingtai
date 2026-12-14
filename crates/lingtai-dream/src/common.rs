//! crate 共享层——owner↔scope 映射与 LLM 输出提取工具。

/// 未鉴权 / 单 token 部署的恒定 owner。
pub const DEFAULT_OWNER: &str = lingtai_types::DEFAULT_OWNER;

/// owner → episodic 落库 scope：`"default"`（未鉴权 / 单 token 部署）→
/// `personal:<default_user>`（default_user 是公开可配键，配置过非
/// "default" 值的部署 encode 落点不得漂移）；具名 owner →
/// `personal:<owner>`。逆映射 [`owner_of_scope_str`] 与本品两口互逆同源。
pub fn scope_of_owner(owner: &str, default_user: &str) -> String {
    if owner == DEFAULT_OWNER {
        format!("personal:{default_user}")
    } else {
        format!("personal:{owner}")
    }
}

/// [`scope_of_owner`] 的逆：`personal:<user>[:<project>]` strip 前缀后取
/// **首段** user（三段子 scope 取首段——取整段会把它当成另一个 owner）；
/// 首段 == default_user → owner "default"，否则自映射；非 personal scope
/// （team: 等）/ 空首段 → None。
pub fn owner_of_scope_str(scope: &str, default_user: &str) -> Option<String> {
    let user = scope
        .strip_prefix("personal:")?
        .split(':')
        .next()
        .filter(|u| !u.is_empty())?;
    if user == default_user {
        Some(DEFAULT_OWNER.to_string())
    } else {
        Some(user.to_string())
    }
}

/// 从 sources 的首个 `lt:t:` 指针**直取** session_id（新格式专用）：
/// `lt:t:<machine>:<session_id>:<hash16>` 的倒数第二段。旧格式（末段
/// 非 hash16 形）→ None（其 session 归属须经 transcript_id_of 回表，由
/// 调用方处理）。crate 内共享（upgrade 跨场景资格的判定输入）。
pub(crate) fn session_hint_of(m: &lingtai_types::model::Memory) -> Option<String> {
    lingtai_types::pointer::content_pointer_of(&m.sources)
        .map(|(_, session, _)| session.to_string())
}

/// 从 LLM 原始输出中提取 JSON 载荷：取首个 `[`/`{` 到末个 `]`/`}` 的
/// 切片（含定界符）——vLLM/本地模型常在围栏或 JSON 前后夹闲聊文本，
/// 首尾定界符切片同时容忍围栏与闲聊；找不到成对定界符时原样返回
/// （交给上层按坏输出分类）。
pub fn strip_code_fence(raw: &str) -> &str {
    let t = raw.trim();
    let start = t.find(['[', '{']);
    let end = t.rfind([']', '}']);
    match (start, end) {
        (Some(s), Some(e)) if s < e => &t[s..=e],
        _ => t,
    }
}

/// 错误链中是否为 reqwest 连接类失败（连不上/DNS）——整轮不可达的判据
/// （不可达返回 Err 水位不动，由调度层重试同一批）；HTTP 4xx/5xx 由
/// ChatClient::complete 以文本 bail，天然落入"单条失败推进"分支。
pub(crate) fn is_unreachable(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_connect)
    })
}

/// pass 计量的 complete 统一入口：切 `complete_with_usage` 并按
/// `(pass, direction)` 记 token counter（进程内总账在 llm 层
/// complete_with_usage 内自动记账，无需本层重复）；返回 content——与
/// `complete` 同形态，调用点下游零改动；usage 缺失端 0 计（容错内建）。
/// `pass` 值 = `PASS_ORDER` 常量族（含 `cross_check` 与写入时校验 `check`）。
pub async fn complete_metered(
    chat: &lingtai_llm::ChatClient,
    pass: &'static str,
    system: &str,
    user: &str,
    max_tokens: u32,
) -> anyhow::Result<String> {
    let out = chat.complete_with_usage(system, user, max_tokens).await;
    if let Ok(c) = &out {
        metrics::counter!("lingtai_dream_llm_tokens_total", "pass" => pass, "direction" => "prompt")
            .increment(c.prompt_tokens);
        metrics::counter!(
            "lingtai_dream_llm_tokens_total",
            "pass" => pass,
            "direction" => "completion"
        )
        .increment(c.completion_tokens);
    }
    out.map(|c| c.content)
}

/// 截断到前 `n` 个字符（按字符边界，不切碎 UTF-8）——单源
/// [`lingtai_types::text::truncate_chars`]（crate 内 8 文件与 encode
/// re-export、serve L0 跨 crate 消费沿本 pub 面零改）。
pub fn truncate_chars(s: &str, n: usize) -> &str {
    lingtai_types::text::truncate_chars(s, n)
}

/// 检索/嵌入文本形状：`title + 空行 + body`（无标题即 body）——与门面
/// Lingtai::embed_memory 的嵌入文本同形状（其内部为私有 fn，crate 内
/// 镜像实现）；upgrade/merge 的 BM25 退化检索共用。
pub(crate) fn search_text(m: &lingtai_types::model::Memory) -> String {
    match m.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => format!("{t}\n\n{}", m.body),
        None => m.body.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// owner_of_scope_str 三段兼容：`personal:<owner>:<project>` 取
    /// **首段** owner（取整段会查错 owner）；两段/default_user 映射/
    /// team None/空段语义零漂移。
    #[test]
    fn owner_of_scope_str_three_segment_takes_first_segment() {
        // 三段子 scope 取首段
        assert_eq!(
            owner_of_scope_str("personal:alice:lingtai", "default"),
            Some("alice".to_string()),
            "三段取首段 owner"
        );
        assert_eq!(
            owner_of_scope_str("personal:accept:lingtai", "accept"),
            Some("default".to_string()),
            "三段 + default_user → DEFAULT_OWNER 映射不变"
        );
        // 两段现状零漂移
        assert_eq!(
            owner_of_scope_str("personal:alice", "default"),
            Some("alice".to_string())
        );
        assert_eq!(
            owner_of_scope_str("personal:accept", "accept"),
            Some("default".to_string())
        );
        // 非 personal / 空段 → None
        assert_eq!(owner_of_scope_str("team:eng", "default"), None);
        assert_eq!(
            owner_of_scope_str("personalish:alice", "default"),
            None,
            "前缀须精确为 personal:"
        );
        assert_eq!(owner_of_scope_str("personal:", "default"), None);
        assert_eq!(
            owner_of_scope_str("personal::proj", "default"),
            None,
            "空首段 → None"
        );
    }

    fn mem_with_sources(sources: &[&str]) -> lingtai_types::model::Memory {
        lingtai_types::model::Memory {
            id: "01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            type_: lingtai_types::model::MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("t".into()),
            body: "正文".into(),
            confidence: 0.8,
            status: lingtai_types::model::MemoryStatus::Active,
            tags: vec![],
            sources: sources.iter().map(|s| s.to_string()).collect(),
            created_at: "2026-11-15T00:00:00.000000000Z".into(),
            modified_at: "2026-11-15T00:00:00.000000000Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: "2026-11-15T00:00:00.000000000Z".into(),
        }
    }

    /// session 直取只对新格式（末段 hash16）生效；旧格式（末段 26 位
    /// ULID）→ None（归属走 id 回表）；两代判别无交集。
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

    /// 二段残形 `lt:t:<非空段>:<hash16>`（漏 session 段，machine 段整个
    /// 缺失）与空 machine 三段形都优雅 None，不下溢 panic。
    #[test]
    fn session_hint_rejects_residual_shapes() {
        let residual = mem_with_sources(&["lt:t:onlyseg:0123456789abcdef"]);
        assert_eq!(session_hint_of(&residual), None, "session 直取同 None");
        let empty_machine = mem_with_sources(&["lt:t::s-9:0123456789abcdef"]);
        assert_eq!(session_hint_of(&empty_machine), None);
    }

    #[test]
    fn truncate_chars_respects_char_boundaries() {
        assert_eq!(truncate_chars("字字字", 2), "字字");
        assert_eq!(truncate_chars("abc", 10), "abc");
        assert_eq!(truncate_chars("", 5), "");
    }
}
