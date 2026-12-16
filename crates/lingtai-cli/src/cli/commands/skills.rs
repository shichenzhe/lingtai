//! skills 子命令：active procedural 记忆的 skill 目录面
//! （`<id>：<description>` 行目录——会话启动 hook 注入用；description
//! 与原生 skills 的 frontmatter 同源）。原文无前后缀，注入方自行定界。

use anyhow::Result;

use super::memories::backend;
use crate::cli::args::SkillsArgs;

pub fn execute(args: SkillsArgs) -> Result<()> {
    let SkillsArgs {
        scope,
        max_lines,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    // max_lines 兼作 limit（缺省 200 = 目录上限，钳 1..200）；list_skills 语义
    // 固化 type/status/TTL 过滤。
    let mems = rt.block_on(async {
        use lingtai_mcp::MemoryBackend as _;
        backend(config.as_deref())?
            .list_skills(scope.as_deref(), max_lines.clamp(1, 200) as u32, None)
            .await
    })?;
    print!("{}", lingtai_mcp::render_skill_catalog(&mems));
    Ok(())
}
