//! memory profile 子命令：画像正文预载（spec 2026-12-08-profile-preload）
//! ——user 型记忆紧凑渲染，session-start hook 注入面。确定性预取：
//! 画像恒相关（每会话都该知道用户是谁），非投机赌注。

use anyhow::Result;

use crate::cli::args::ProfileArgs;

use super::backend;

/// body 单条截断（字符）——注入体积防线（画像正文通常几百字，超长
/// 罕见态截断 + 指针提示深读）。
const BODY_MAX_CHARS: usize = 300;

/// 渲染（纯函数，测试锁）：`- title（date）：body` 行序列；超长 body
/// 截断 + memory_get 指针行。
fn render_profiles(mems: &[lingtai_mcp::MemoryDto]) -> String {
    let mut out = String::new();
    for m in mems {
        let date = m.occurred_at.split('T').next().unwrap_or("");
        let title = m.title.as_deref().unwrap_or("（无标题）");
        let body = lingtai_types::text::truncate_chars(&m.body, BODY_MAX_CHARS);
        out.push_str(&format!("- {title}（{date}）：{body}\n"));
        if m.body.chars().count() > BODY_MAX_CHARS {
            out.push_str(&format!("  …（截断，全文 memory_get {}）\n", m.id));
        }
    }
    out
}

pub fn execute(args: ProfileArgs) -> Result<()> {
    let ProfileArgs {
        scope,
        limit,
        exclude_pinned,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let be = backend(config.as_deref())?;
    let mems = rt.block_on(be.profile_fetch(scope.as_deref(), limit, exclude_pinned))?;
    print!("{}", render_profiles(&mems));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dto(id: &str, title: Option<&str>, body: &str) -> lingtai_mcp::MemoryDto {
        lingtai_mcp::MemoryDto {
            id: id.to_string(),
            type_: "user".to_string(),
            scope: "personal:hjx".to_string(),
            title: title.map(String::from),
            body: body.to_string(),
            confidence: 0.8,
            status: "active".to_string(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-12-08T01:02:03.000000000Z".to_string(),
            created_at: "2026-01-01T00:00:00Z".into(),
            occurred_at: "2026-12-08T01:02:03.000000000Z".to_string(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            proposal_target_pinned: None,
            viewer_role: None,
            proposal_applied: None,
            extracted_ids: None,
            pinned: false,
        }
    }

    /// 渲染形状：title 缺省占位、日期截 T、正文原样、无截断行。
    #[test]
    fn renders_title_date_and_body() {
        let out = render_profiles(&[dto("01a", Some("偏好"), "代码注释用中文")]);
        assert_eq!(out, "- 偏好（2026-12-08）：代码注释用中文\n");
        let out = render_profiles(&[dto("01b", None, "x")]);
        assert!(out.starts_with("- （无标题）（2026-12-08）：x"));
    }

    /// 超长 body 截断 + memory_get 指针行；恰好 300 字符不加行。
    #[test]
    fn truncates_long_body_with_pointer() {
        let long = "长".repeat(400);
        let out = render_profiles(&[dto("01c", Some("t"), &long)]);
        assert!(out.contains("…（截断，全文 memory_get 01c）"));
        assert!(!out.contains(&long), "超长正文不整段进上下文");
        let exact = "字".repeat(super::BODY_MAX_CHARS);
        let out = render_profiles(&[dto("01d", Some("t"), &exact)]);
        assert!(out.contains(&exact));
        assert!(!out.contains("截断"), "恰好边界不加指针行");
    }
}
