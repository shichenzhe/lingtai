//! memory 命令组：add / search / get / view 经 `RestBackend` 走 serve 的
//! REST API（URL 只在 lingtai-mcp 的 rest.rs 拼接）。各命令自建 tokio
//! Runtime。import（他牌记忆导入）与 export（直连数据目录）同组。

pub mod add;
pub mod export;
pub mod get;
pub mod import_mem;
pub mod profile;
pub mod search;
pub mod view;

use std::path::Path;

use anyhow::Result;

use crate::config::settings::resolve_client;
use lingtai_mcp::RestBackend;

/// 客户端配置（settings 路径可选覆盖，env 链在 resolve 内）→ `RestBackend`
/// （server_url 解析失败立即报错；auth_token 按同链注入）。
pub(crate) fn backend(settings_path: Option<&Path>) -> Result<RestBackend> {
    let client = resolve_client(settings_path)?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    Ok(RestBackend {
        base,
        auth_token: client.effective_auth_token().map(str::to_string),

        timeout: None,
    })
}
