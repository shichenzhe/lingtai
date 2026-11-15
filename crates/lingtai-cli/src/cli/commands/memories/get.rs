//! get 子命令：pretty JSON 输出；404 → 明确错误退出码 1（现状保留）。

use std::path::Path;

use anyhow::Result;
use lingtai_mcp::MemoryBackend;

use super::backend;

pub fn execute(id: String, settings_path: Option<&Path>) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    match rt.block_on(backend(settings_path)?.get(&id))? {
        Some(dto) => {
            println!("{}", serde_json::to_string_pretty(&dto)?);
            Ok(())
        }
        None => anyhow::bail!("memory {id} not found"),
    }
}
