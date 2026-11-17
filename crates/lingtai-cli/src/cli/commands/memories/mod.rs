//! save / search / get：经 `RestBackend` 走 serve 的 REST API
//! （URL 只在 lingtai-mcp 的 rest.rs 拼接）。各命令自建 tokio Runtime。

pub mod get;
pub mod save;
pub mod search;

use std::path::Path;

use anyhow::Result;

use crate::config::settings::resolve_client;
use lingtai_mcp::RestBackend;

/// 客户端配置（settings 路径可选覆盖，env 链在 resolve 内）→ `RestBackend`
/// （server_url 解析失败立即报错；auth_token 按同链注入——M8-T2）。
pub(crate) fn backend(settings_path: Option<&Path>) -> Result<RestBackend> {
    let client = resolve_client(settings_path)?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    Ok(RestBackend {
        base,
        auth_token: client.effective_auth_token().map(str::to_string),
    })
}
