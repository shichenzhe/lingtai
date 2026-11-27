//! M58：`lingtai import`——他牌记忆/rules 导入。
//!
//! Task 2 落解析器族（[`parsers`]：五格式 + auto 嗅探 + `## ` 拆条 +
//! frontmatter 简易解析 + Redactor 过导）。入库编排（upsert-by-source
//! 逐条调用、source 键 `import:<fmt>:<rel>#<n>`、mtime、`--dry-run`/
//! `--limit`/`--scope`/`--type` 覆盖与报告）归 Task 3 在本模块接管。

pub mod parsers;

/// 子命令入口（Task 3 接管前的 stub——保证新命令面可用且不 panic）。
pub fn run(
    format: parsers::Format,
    path: Option<std::path::PathBuf>,
    scope: Option<String>,
    r#type: Option<String>,
    dry_run: bool,
    limit: Option<usize>,
) -> anyhow::Result<()> {
    // T3 编排未接：先消费参数避免未用告警；打印说明后正常退出（不 panic）。
    let _ = (format, path, scope, r#type, dry_run, limit);
    println!("lingtai import：解析器族已就位（M58 Task 2）；入库编排在 Task 3 接入");
    Ok(())
}
