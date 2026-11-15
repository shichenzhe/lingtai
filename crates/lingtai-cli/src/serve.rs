//! serve/export 子命令实现 + 配置装载：
//! - serve 配置（`[server]/[storage]/[backup]`，与 lingtai-serve 一致）；
//! - 客户端配置（`~/.config/lingtai.toml` 的 `[client] server_url/gateway_bind`，
//!   `LINGTAI_URL` 覆盖 server_url）——save/search/get/index/local 共用；
//! - export 直连数据目录（不走 REST）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// 客户端配置文件根形状（`[client]` 段可缺省）。
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(default)]
pub struct ClientConfig {
    pub client: ClientSection,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct ClientSection {
    pub server_url: String,
    pub gateway_bind: String,
}

impl Default for ClientSection {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:8420".into(),
            gateway_bind: "127.0.0.1:8421".into(),
        }
    }
}

impl ClientConfig {
    fn from_toml_str(raw: &str) -> Result<ClientConfig> {
        toml::from_str(raw).context("parse client config toml")
    }

    /// env `LINGTAI_URL` 覆盖 server_url（验收脚本与 Task 9 hooks 依赖）。
    fn apply_env(self) -> Self {
        match std::env::var("LINGTAI_URL") {
            Ok(u) if !u.trim().is_empty() => Self {
                client: ClientSection {
                    server_url: u.trim().to_string(),
                    ..self.client
                },
            },
            _ => self,
        }
    }
}

/// 装载客户端配置：`path` 缺省读 `$HOME/.config/lingtai.toml`；
/// 文件不存在 → 全默认；最后套用 env 覆盖。
pub fn load_client_config(path: Option<&Path>) -> Result<ClientConfig> {
    let path = match path {
        Some(p) => Some(p.to_path_buf()),
        None => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/lingtai.toml")),
    };
    let cfg = match path {
        Some(p) if p.exists() => {
            let raw =
                std::fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
            ClientConfig::from_toml_str(&raw)?
        }
        _ => ClientConfig::default(),
    };
    Ok(cfg.apply_env())
}

/// serve 子命令：读 TOML（缺省用 `ServeConfig::default`）→ `lingtai_serve::run`。
pub async fn serve_cmd(config: Option<&Path>) -> Result<()> {
    let cfg = match config {
        Some(p) => {
            let raw =
                std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
            toml::from_str(&raw).with_context(|| format!("parse {}", p.display()))?
        }
        None => lingtai_serve::ServeConfig::default(),
    };
    lingtai_serve::run(cfg).await
}

/// export 子命令：直连 `data_dir` 只开底账库（`Store`）后 `export_all(out)`，
/// 返回导出根目录。导出只需要 SQLite 底账——绝不开 `Lingtai` 门面：门面会开
/// tantivy 索引，与运行中的 serve 抢 writer 锁（此前还会触发误清索引，见 F1）。
pub fn export_cmd(out: Option<&Path>, data_dir: Option<&Path>) -> Result<PathBuf> {
    let data_dir = data_dir.unwrap_or_else(|| Path::new("./data"));
    let out = out.unwrap_or_else(|| Path::new("./export"));
    let store = lingtai_core::store::Store::open(&data_dir.join("lingtai.db"))
        .with_context(|| format!("open lingtai data dir {}", data_dir.display()))?;
    lingtai_core::export::export_all(&store, out)
}
