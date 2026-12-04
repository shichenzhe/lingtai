//! serve 子命令（服务端侧；memory export 已分家至 [`super::memories::export`]，
//! 客户端配置见 [`crate::config::settings`]）。
//!
//! - serve：读服务端 TOML（`[server]/[storage]/[backup]`，与 lingtai-server 一致）
//!   → `lingtai_server::run`；本命令自建 tokio Runtime（main 是同步的）。

use anyhow::{Context, Result};

use crate::cli::args::ServeArgs;

/// serve 子命令：读 TOML（缺省用 `ServeConfig::default`）→ `lingtai_server::run`。
/// 注意此处 `--config` 是**服务端**配置，与客户端配置旗标语义不同（见 args.rs）。
pub fn serve_cmd(args: ServeArgs) -> Result<()> {
    let ServeArgs { config } = args;
    let cfg = match config.as_deref() {
        Some(p) => {
            let raw =
                std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
            toml::from_str(&raw).with_context(|| format!("parse {}", p.display()))?
        }
        None => lingtai_server::ServeConfig::default(),
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(lingtai_server::run(cfg))
}
