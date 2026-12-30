//! memory pinned 子命令：置顶记忆列表——session-start hook 的置顶注入面。
//! 全文进上下文（单条与总量都有预算）。确定性预取：置顶是人定下的常驻
//! 内容，每会话都该在。

use anyhow::Result;

use crate::cli::args::PinnedArgs;
use crate::cli::i18n::ctf;

use super::backend;

/// 单条正文上限（字符）——超出截断并给 memory_get 指针。
const ITEM_BODY_MAX_CHARS: usize = 800;

/// 渲染一条：`- id｜title（type，date）`，下一行起是缩进两格的正文。
/// 日期取业务发生时间（与 `memory profile` / `memory view` 同轴）：置顶动作
/// 会刷新 `modified_at`，拿它当日期每次置顶都会变。
fn render_item(m: &lingtai_mcp::MemoryDto) -> String {
    let date = m.occurred_at.split('T').next().unwrap_or("");
    let title = m.title.as_deref().unwrap_or("无标题");
    let mut out = format!("- {}｜{title}（{}，{date}）\n", m.id, m.type_);
    let full = m.body.chars().count();
    let body = lingtai_types::text::truncate_chars(&m.body, ITEM_BODY_MAX_CHARS);
    for line in body.split('\n') {
        out.push_str("  ");
        out.push_str(line);
        out.push('\n');
    }
    if full > ITEM_BODY_MAX_CHARS {
        out.push_str(&format!(
            "  …（正文已截断：原文 {full} 字符；全文用 memory_get({})）\n",
            m.id
        ));
    }
    out
}

/// 整段渲染（纯函数，测试锁）：按列表顺序贪心装填，条目间空一行，累计
/// 字符数不超过 `max_total_chars`（0 = 不设预算），第一条恒加载。返回
/// 文本与已加载条数。
fn render_pinned(mems: &[lingtai_mcp::MemoryDto], max_total_chars: usize) -> (String, usize) {
    let mut out = String::new();
    let (mut used, mut loaded) = (0usize, 0usize);
    for m in mems {
        let item = render_item(m);
        let sep = if loaded == 0 { 0 } else { 1 };
        let item_chars = item.chars().count();
        if max_total_chars != 0 && loaded > 0 && used + sep + item_chars > max_total_chars {
            break;
        }
        if loaded > 0 {
            out.push('\n');
        }
        out.push_str(&item);
        used += sep + item_chars;
        loaded += 1;
    }
    (out, loaded)
}

/// 尾部告知行（有未加载的置顶条目才出）：没装下的条数、预算与单次上限；
/// 文案键按有无预算选。
fn more_unloaded_line(skipped: u64, max_chars: usize, limit: usize) -> Option<String> {
    (skipped > 0).then(|| {
        let key = if max_chars == 0 {
            "memory.pinned.more_unloaded_unbounded"
        } else {
            "memory.pinned.more_unloaded"
        };
        ctf(
            key,
            &[
                ("n", &skipped.to_string()),
                ("budget", &max_chars.to_string()),
                ("limit", &limit.to_string()),
            ],
        )
    })
}

pub fn execute(args: PinnedArgs) -> Result<()> {
    let PinnedArgs {
        scope,
        limit,
        max_chars,
        usage,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let be = backend(config.as_deref())?;
    let (mems, total) = rt.block_on(be.pinned_fetch(scope.as_deref(), limit))?;
    let (text, loaded) = render_pinned(&mems, max_chars);
    print!("{text}");
    let skipped = total.saturating_sub(loaded as u64);
    if let Some(line) = more_unloaded_line(skipped, max_chars, limit) {
        println!("{line}");
    }
    if usage {
        let budget = if max_chars == 0 {
            "∞".to_string()
        } else {
            max_chars.to_string()
        };
        println!(
            "{}",
            ctf(
                "memory.pinned.usage",
                &[
                    ("used", &text.chars().count().to_string()),
                    ("budget", &budget),
                    ("total", &total.to_string()),
                    ("loaded", &loaded.to_string()),
                ],
            )
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dto(id: &str, title: Option<&str>, type_: &str, body: &str) -> lingtai_mcp::MemoryDto {
        lingtai_mcp::MemoryDto {
            id: id.to_string(),
            type_: type_.to_string(),
            scope: "personal:hjx".to_string(),
            title: title.map(String::from),
            body: body.to_string(),
            confidence: 0.8,
            status: "active".to_string(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-12-16T01:02:03.000000000Z".to_string(),
            created_at: "2026-12-16T01:02:03.000000000Z".to_string(),
            occurred_at: "2026-12-16T01:02:03.000000000Z".to_string(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            proposal_target_pinned: None,
            viewer_role: None,
            proposal_applied: None,
            extracted_ids: None,
            pinned: true,
        }
    }

    /// 渲染形状：标题行带 id、类型、日期；多行正文逐行缩进两格；无标题
    /// 用占位。
    #[test]
    fn renders_header_and_indented_body() {
        let out = render_pinned(
            &[
                dto(
                    "01a",
                    Some("发布前规约"),
                    "semantic",
                    "先跑全量门。\n再跑验收。",
                ),
                dto("01b", None, "procedural", "单行"),
            ],
            6000,
        );
        assert_eq!(
            out.0,
            "- 01a｜发布前规约（semantic，2026-12-16）\n  先跑全量门。\n  再跑验收。\n\n\
             - 01b｜无标题（procedural，2026-12-16）\n  单行\n"
        );
        assert_eq!(out.1, 2);
    }

    /// 标题行的日期取业务发生时间：置顶动作会刷新 `modified_at`，拿它当
    /// 日期每次置顶都会变；与 `memory profile` / `memory view` 同轴。
    #[test]
    fn item_date_is_occurred_at_not_modified_at() {
        let mut m = dto("01d", Some("常驻规约"), "semantic", "正文");
        m.modified_at = "2027-03-04T05:06:07.000000000Z".to_string();
        m.occurred_at = "2026-02-01T00:00:00.000000000Z".to_string();
        let (out, loaded) = render_pinned(&[m], 6000);
        assert_eq!(loaded, 1);
        assert!(
            out.starts_with("- 01d｜常驻规约（semantic，2026-02-01）\n"),
            "{out}"
        );
    }

    /// 单条超 800 字符截断并给指针行；恰好 800 不加。
    #[test]
    fn truncates_item_body_with_pointer() {
        let long = "长".repeat(900);
        let (out, loaded) = render_pinned(&[dto("01c", Some("t"), "semantic", &long)], 6000);
        assert_eq!(loaded, 1);
        assert!(
            out.contains("…（正文已截断：原文 900 字符；全文用 memory_get(01c)）"),
            "{out}"
        );
        assert!(!out.contains(&"长".repeat(801)), "超出部分不进上下文");
        let exact = "字".repeat(super::ITEM_BODY_MAX_CHARS);
        let (out, _) = render_pinned(&[dto("01d", Some("t"), "semantic", &exact)], 6000);
        assert!(!out.contains("截断"), "恰好边界不加指针行");
    }

    /// 预算：第一条恒加载；装不下的尾部不加载；0 = 不设预算。
    #[test]
    fn budget_is_greedy_and_the_first_item_always_loads() {
        let items = [
            dto("01a", Some("甲"), "semantic", &"一".repeat(100)),
            dto("01b", Some("乙"), "semantic", &"二".repeat(100)),
            dto("01c", Some("丙"), "semantic", &"三".repeat(100)),
        ];
        let full = render_pinned(&items, 0);
        assert_eq!(full.1, 3, "0 = 不设预算");
        let (out, loaded) = render_pinned(&items, full.0.chars().count());
        assert_eq!(loaded, 3, "恰好装满：三条都在\n{out}");
        let (out, loaded) = render_pinned(&items, full.0.chars().count() - 1);
        assert_eq!(loaded, 2, "差一个字符装不下第三条：\n{out}");
        assert!(out.contains("01a｜甲") && out.contains("01b｜乙") && !out.contains("01c｜丙"));
        let (out, loaded) = render_pinned(&items, 1);
        assert_eq!(loaded, 1, "第一条恒加载");
        assert!(out.starts_with("- 01a｜甲"));
    }

    /// 没有置顶行 → 空文本（hook 的零噪音契约靠它）。
    #[test]
    fn empty_input_renders_nothing() {
        assert_eq!(render_pinned(&[], 6000), (String::new(), 0));
    }

    /// 尾部告知行：没有未加载的就不出；出了必带条数、预算与单次上限，
    /// 文案键按有无预算选，占位符全部替换。
    #[test]
    fn trailer_only_when_something_is_left_unloaded() {
        assert_eq!(more_unloaded_line(0, 6000, 50), None);
        let bounded = more_unloaded_line(3, 6000, 50).unwrap();
        assert!(
            bounded.contains("另有 3 条置顶未加载")
                && bounded.contains("常驻预算 6000 字符")
                && bounded.contains("单次最多 50 条"),
            "{bounded}"
        );
        let unbounded = more_unloaded_line(2, 0, 5).unwrap();
        assert!(
            unbounded.contains("另有 2 条置顶未加载")
                && unbounded.contains("不设常驻预算")
                && unbounded.contains("单次最多 5 条")
                && !unbounded.contains("%{"),
            "{unbounded}"
        );
    }
}
