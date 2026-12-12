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
/// **首段** user（三段子 scope 取首段——取整段会让 audit 哈希门控查错
/// owner 全体退化 skip）；首段 == default_user → owner "default"，否则自
/// 映射；非 personal scope（team: 等）/ 空首段 → None。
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
/// `pass` 值 = `PASS_ORDER` 常量族（含 `cross_check`）。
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
        assert_eq!(owner_of_scope_str("personal:", "default"), None);
        assert_eq!(
            owner_of_scope_str("personal::proj", "default"),
            None,
            "空首段 → None"
        );
    }

    #[test]
    fn truncate_chars_respects_char_boundaries() {
        assert_eq!(truncate_chars("字字字", 2), "字字");
        assert_eq!(truncate_chars("abc", 10), "abc");
        assert_eq!(truncate_chars("", 5), "");
    }
}
