//! install/uninstall：一键接入 AI Agent 客户端（Task 2-4 填充三个 writer
//! 内核与编排；本 task 只落 CLI 骨架）。

use anyhow::{Result, bail};

use crate::cli::args::InstallTarget;

pub fn execute(_target: InstallTarget, uninstall: bool) -> Result<()> {
    bail!(
        "{} 尚未实现",
        if uninstall { "uninstall" } else { "install" }
    )
}
