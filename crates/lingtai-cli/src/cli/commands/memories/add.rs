//! memory add 子命令：`RestBackend::add` 写入；**stdout 末行纯 ULID**（hooks 与
//! 验收脚本 `awk '{print $NF}'` 依赖；tracing 一律走 stderr，不得污染）。

use anyhow::Result;
use lingtai_mcp::{MemoryAddRequest, MemoryBackend};

use crate::cli::args::AddArgs;

use super::backend;

pub fn execute(args: AddArgs) -> Result<()> {
    let AddArgs {
        text,
        r#type,
        title,
        scope,
        tags,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let dto = rt.block_on(backend(config.as_deref())?.add(MemoryAddRequest {
        type_: r#type.unwrap_or_else(|| "episodic".into()),
        body: text,
        title,
        scope,
        tags,
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        confidence: None,
        // CLI 命令面未接发生时间键（REST / MCP 面可传；此处保持零漂移）
        occurred_at: None,
    }))?;
    // 末行只打印 ULID
    println!("{}", dto.id);
    Ok(())
}
