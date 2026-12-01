//! index 子命令：打印 scope 索引视图**原文**（无额外前后缀——session-start
//! hook 直接注入会话，契约依赖）。M92 起 `--skills` 走 skill 目录面
//! （active procedural 投影，`lingtai-<id>：description` 行目录——同样
//! 原文无前后缀，注入方自行定界）。M96 起 `--due` 走到期目录面（已触发
//! 未 ack 的提醒行，`lingtai-<id>：<body 首行>（due <trigger_at>）` 行
//! 目录——同样原文直出；空结果零输出，hook 契约零噪音）。

use std::path::Path;

use anyhow::Result;

use super::memories::backend;

pub fn execute(
    scope: Option<String>,
    max_lines: usize,
    skills: bool,
    due: bool,
    due_window_secs: u64,
    settings_path: Option<&Path>,
) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    if skills {
        // M92：max_lines 兼作 limit（缺省 200 = 工具面上界——gen LIST_LIMIT
        // 契约同源）；list_skills 语义固化 type/status/TTL 过滤。
        let mems = rt.block_on(async {
            use lingtai_mcp::MemoryBackend as _;
            backend(settings_path)?
                .list_skills(scope.as_deref(), max_lines.clamp(1, 200) as u32)
                .await
        })?;
        print!("{}", lingtai_mcp::render_skill_catalog(&mems));
        return Ok(());
    }
    if due {
        // M96：到期目录面——已触发未 ack 的提醒行（窗口/ack/升序谓词在
        // serve/core 单点，`list_due` trait 面）；窗口由 --due-window-secs
        // 承担（缺省 86400 = 24h）。max_lines 不参与本面（目录上限在
        // DUE_CATALOG_LIMIT 单点，due 行稀疏）；原文直出、空结果零输出
        // （hook 契约）。
        let mems = rt.block_on(async {
            use lingtai_mcp::MemoryBackend as _;
            backend(settings_path)?
                .list_due(scope.as_deref(), due_window_secs)
                .await
        })?;
        print!("{}", lingtai_mcp::render_due_catalog(&mems));
        return Ok(());
    }
    let view = rt.block_on(backend(settings_path)?.index_view(scope.as_deref(), max_lines))?;
    print!("{view}");
    Ok(())
}
