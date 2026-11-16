//! serve / export 子命令（服务端侧；客户端配置见 [`crate::config::settings`]）。
//!
//! - serve：读服务端 TOML（`[server]/[storage]/[backup]`，与 lingtai-serve 一致）
//!   → `lingtai_serve::run`；本命令自建 tokio Runtime（main 是同步的）。
//! - export：直连数据目录（不走 REST）。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// serve 子命令：读 TOML（缺省用 `ServeConfig::default`）→ `lingtai_serve::run`。
/// 注意此处 `config` 是**服务端**配置，与顶层客户端 `--config` 语义不同（见 args.rs）。
pub fn serve_cmd(config: Option<&Path>) -> Result<()> {
    let cfg = match config {
        Some(p) => {
            let raw =
                std::fs::read_to_string(p).with_context(|| format!("read {}", p.display()))?;
            toml::from_str(&raw).with_context(|| format!("parse {}", p.display()))?
        }
        None => lingtai_serve::ServeConfig::default(),
    };
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(lingtai_serve::run(cfg))
}

/// export 子命令：直连 `data_dir` 只开底账库（`SqliteStore` 装箱为
/// `Arc<dyn StoreBackend>`）后 `export_all(out)`，返回导出根目录。导出只需要
/// 底账——绝不开 `Lingtai` 门面：门面会开 tantivy 索引，与运行中的 serve 抢
/// writer 锁（此前还会触发误清索引，见 F1）。M3-1 起 store 数据面经 async
/// trait（阻塞池在实现内部），本命令自建 Runtime（main 是同步的，与
/// serve_cmd 同款）。
pub fn export_cmd(out: Option<&Path>, data_dir: Option<&Path>) -> Result<PathBuf> {
    let data_dir = data_dir.unwrap_or_else(|| Path::new("./data"));
    let out = out.unwrap_or_else(|| Path::new("./export"));
    let store: std::sync::Arc<dyn lingtai_core::backend::StoreBackend> = std::sync::Arc::new(
        lingtai_core::sqlite::SqliteStore::open(&data_dir.join("lingtai.db"))
            .with_context(|| format!("open lingtai data dir {}", data_dir.display()))?,
    );
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(lingtai_core::export::export_all(store.as_ref(), out))
}
