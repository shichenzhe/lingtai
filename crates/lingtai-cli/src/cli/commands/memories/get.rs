//! get 子命令：pretty JSON 输出；404 → 明确错误退出码 1（现状保留）。

use anyhow::Result;
use lingtai_mcp::MemoryBackend;

use crate::cli::args::GetArgs;

use super::backend;

pub fn execute(args: GetArgs) -> Result<()> {
    let GetArgs { id, config } = args;
    let rt = tokio::runtime::Runtime::new()?;
    match rt.block_on(backend(config.as_deref())?.get(&id))? {
        Some(dto) => {
            println!("{}", serde_json::to_string_pretty(&dto)?);
            Ok(())
        }
        None => anyhow::bail!("memory {id} not found"),
    }
}
