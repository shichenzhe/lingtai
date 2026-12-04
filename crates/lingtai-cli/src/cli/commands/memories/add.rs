//! memory add 子命令：`RestBackend::add` 写入；**stdout 末行纯 ULID**（hooks 与
//! 验收脚本 `awk '{print $NF}'` 依赖；tracing 一律走 stderr，不得污染）。

use std::path::Path;

use anyhow::Result;
use lingtai_mcp::{MemoryAddRequest, MemoryBackend};

use super::backend;

pub fn execute(
    text: String,
    r#type: Option<String>,
    title: Option<String>,
    scope: Option<String>,
    tags: Vec<String>,
    settings_path: Option<&Path>,
) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let dto = rt.block_on(backend(settings_path)?.add(MemoryAddRequest {
        type_: r#type.unwrap_or_else(|| "episodic".into()),
        body: text,
        title,
        scope,
        tags,
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        confidence: None,
    }))?;
    // 末行只打印 ULID
    println!("{}", dto.id);
    Ok(())
}
