//! index 子命令：打印 scope 索引视图**原文**（无额外前后缀——session-start
//! hook 直接注入会话，契约依赖）。M92 起 `--skills` 走 skill 目录面
//! （active procedural 投影，`lingtai-<id>：description` 行目录——同样
//! 原文无前后缀，注入方自行定界）。

use std::path::Path;

use anyhow::Result;

use super::memories::backend;

pub fn execute(
    scope: Option<String>,
    max_lines: usize,
    skills: bool,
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
    let view = rt.block_on(backend(settings_path)?.index_view(scope.as_deref(), max_lines))?;
    print!("{view}");
    Ok(())
}
