//! memory view 子命令：打印 scope 索引视图原文（无额外前后缀——session-start
//! hook 直接注入会话，契约依赖）。

use anyhow::Result;

use crate::cli::args::ViewArgs;

use super::backend;

pub fn execute(args: ViewArgs) -> Result<()> {
    let ViewArgs {
        scope,
        max_lines,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let view = rt.block_on(backend(config.as_deref())?.index_view(scope.as_deref(), max_lines))?;
    print!("{view}");
    Ok(())
}
