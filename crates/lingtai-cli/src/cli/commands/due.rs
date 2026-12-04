//! due 子命令：到期目录面——已触发未 ack 的提醒行
//! （`lingtai-<id>：<body 首行>（due <trigger_at>）` 行目录——hooks 会话
//! 注入用；窗口/ack/升序谓词在 serve/core 单点，`list_due` trait 面）。
//! 原文直出、空结果零输出（hook 契约零噪音）；行数上限在
//! DUE_CATALOG_LIMIT 单点（due 行稀疏），不设 --max-lines。

use anyhow::Result;

use super::memories::backend;
use crate::cli::args::DueArgs;

pub fn execute(args: DueArgs) -> Result<()> {
    let DueArgs {
        scope,
        due_window_secs,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let mems = rt.block_on(async {
        use lingtai_mcp::MemoryBackend as _;
        backend(config.as_deref())?
            .list_due(scope.as_deref(), due_window_secs)
            .await
    })?;
    print!("{}", lingtai_mcp::render_due_catalog(&mems));
    Ok(())
}
