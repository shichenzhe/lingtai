//! index 子命令：打印 scope 索引视图**原文**（无额外前后缀——session-start
//! hook 直接注入会话，契约依赖）。

use std::path::Path;

use anyhow::Result;

use super::memories::backend;

pub fn execute(
    scope: Option<String>,
    max_lines: usize,
    settings_path: Option<&Path>,
) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let view = rt.block_on(backend(settings_path)?.index_view(scope.as_deref(), max_lines))?;
    print!("{view}");
    Ok(())
}
