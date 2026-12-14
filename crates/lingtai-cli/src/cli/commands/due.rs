//! due 子命令：到期目录面——已触发未 ack 的提醒行
//! （`<id>：<body 首行>（due <trigger_at>）` 行目录——hooks 会话注入用；
//! 谓词/ack/升序在 serve 单点，`list_due` trait 面）。缺省不限时间窗
//! （未 ack 不出局；`--due-window-secs` 传值才按窗口筛）；`--max-lines`
//! 缺省 200，客户端截断。原文直出、空结果零输出（hook 契约零噪音）。

use anyhow::Result;

use super::memories::backend;
use crate::cli::args::DueArgs;

pub fn execute(args: DueArgs) -> Result<()> {
    let DueArgs {
        scope,
        due_window_secs,
        max_lines,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let mut mems = rt.block_on(async {
        use lingtai_mcp::MemoryBackend as _;
        backend(config.as_deref())?
            .list_due(
                scope.as_deref(),
                due_window_secs.unwrap_or(lingtai_store::backend::DUE_WINDOW_UNBOUNDED),
            )
            .await
    })?;
    mems.truncate(max_lines);
    print!("{}", lingtai_mcp::render_due_catalog(&mems));
    Ok(())
}
