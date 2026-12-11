//! search 子命令：默认 `format_table` 表格输出（**含 id 列**，可 grep ULID——
//! 验收脚本契约）；`--csv` / `--json`（同时给出时 --json 优先）。

use anyhow::Result;
use lingtai_mcp::MemoryDto;

use crate::cli::args::SearchArgs;
use crate::output::formatter::{format_csv, format_json, format_table};

use super::search_backend;

pub fn execute(args: SearchArgs) -> Result<()> {
    let SearchArgs {
        q,
        r#type,
        scope,
        limit,
        csv,
        json,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let hits = rt.block_on(search_backend(config.as_deref())?.search_with_limit(
        &q,
        r#type.as_deref(),
        scope.as_deref(),
        limit,
    ))?;

    if json {
        println!("{}", format_json(&hits)?);
    } else if csv {
        println!("{}", format_csv(&HEADERS, &rows(&hits))?);
    } else {
        println!("{}", format_table(&HEADERS, &rows(&hits)));
    }
    Ok(())
}

const HEADERS: [&str; 4] = ["ID", "TYPE", "STATUS", "TITLE/BODY"];

/// 表格 / CSV 行组装。
fn rows(hits: &[MemoryDto]) -> Vec<Vec<String>> {
    hits.iter()
        .map(|h| {
            vec![
                h.id.clone(),
                h.type_.clone(),
                h.status.clone(),
                title_or_body(&h.title, &h.body),
            ]
        })
        .collect()
}

/// 行末列：title 优先，否则 body 前 30 字截断。
fn title_or_body(title: &Option<String>, body: &str) -> String {
    match title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_string(),
        None => {
            let mut s: String = body.chars().take(30).collect();
            if body.chars().count() > 30 {
                s.push('…');
            }
            s
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_takes_priority_over_body() {
        let out = title_or_body(&Some("  标题  ".into()), "正文");
        assert_eq!(out, "标题");
        // 空白 title 视为无标题
        let out = title_or_body(&Some("   ".into()), "正文");
        assert_eq!(out, "正文");
    }

    #[test]
    fn body_truncated_at_30_chars_with_ellipsis() {
        let long: String = "字".repeat(41);
        let out = title_or_body(&None, &long);
        assert_eq!(out.chars().count(), 31); // 30 字 + 省略号
        assert!(out.ends_with('…'));
        let short = "短正文";
        assert_eq!(title_or_body(&None, short), "短正文");
    }
}
