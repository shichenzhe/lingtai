//! lingtai CLI 入口：clap 定义 + tracing 初始化（仅此处；写 stderr，
//! 因 `local` 的 stdio MCP 协议占用 stdout）+ 子命令分发。
//!
//! 客户端命令（save/search/get/index）的 HTTP 调用全部经
//! `lingtai_mcp::RestBackend`（可测函数层，URL 不在本文件拼）；
//! serve/local/export 分发到 serve.rs / local.rs。
//!
//! 子命令与 flag 名是跨任务契约（Task 9 hooks、Task 10 验收脚本依赖），禁止改名。

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use lingtai_mcp::{AddMemoryRequest, MemoryBackend, RestBackend};

mod local;
mod serve;

#[derive(Debug, Parser)]
#[command(name = "lingtai", version, about = "LingTai M1 记忆服务 CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 启动 REST/UI/MCP 服务（lingtai-serve）
    Serve {
        /// serve 配置 TOML（缺省用内置默认：bind 0.0.0.0:8420、./data）
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// 本地网关：stdio MCP server + /mcp http 反代
    Local {
        /// 客户端配置 TOML（缺省 ~/.config/lingtai.toml）
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// 保存一条记忆；成功时最后一行打印新记忆的 ULID id
    Save {
        /// 记忆正文
        text: String,
        /// 记忆类型：episodic|semantic|procedural|feedback|user（缺省 episodic）
        #[arg(long = "type")]
        r#type: Option<String>,
        /// 标题
        #[arg(long)]
        title: Option<String>,
        /// scope（缺省由服务端回填 personal:default）
        #[arg(long)]
        scope: Option<String>,
        /// 逗号分隔标签
        #[arg(long, value_delimiter = ',')]
        tags: Vec<String>,
    },
    /// 全文检索，表格输出（id/类型/状态/标题或摘要）
    Search {
        query: String,
        /// 按类型过滤
        #[arg(long = "type")]
        r#type: Option<String>,
        /// 按 scope 过滤
        #[arg(long)]
        scope: Option<String>,
        /// 至多返回条数
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// 按 id 读取单条记忆，打印 JSON
    Get {
        id: String,
    },
    /// 打印 scope 索引视图（MEMORY.md 列表文本）
    Index {
        /// scope（缺省 personal:default）
        #[arg(long)]
        scope: Option<String>,
        /// 至多行数
        #[arg(long, default_value_t = 200)]
        max_lines: usize,
    },
    /// 直连数据目录导出 Markdown（不走 REST）
    Export {
        /// 导出目录（缺省 ./export）
        #[arg(long)]
        out: Option<PathBuf>,
        /// 数据目录（缺省 ./data）
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

/// 客户端配置 → RestBackend（server_url 解析失败立即报错）。
fn rest_backend(cfg: &serve::ClientConfig) -> anyhow::Result<RestBackend> {
    let base = reqwest::Url::parse(&cfg.client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", cfg.client.server_url))?;
    Ok(RestBackend { base })
}

/// search 表格行末列：title 优先，否则 body 前 30 字截断。
fn title_or_body(title: &Option<String>, body: &str) -> String {
    match title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_string(),
        None => {
            let mut s: String = body.chars().take(30).collect();
            if body.chars().count() > 30 {
                s.push('…');
            }
            s
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Command::Serve { config } => serve::serve_cmd(config.as_deref()).await,
        Command::Local { config } => {
            let cfg = serve::load_client_config(config.as_deref())?;
            local::run_gateway(cfg).await
        }
        Command::Save {
            text,
            r#type,
            title,
            scope,
            tags,
        } => {
            let cfg = serve::load_client_config(None)?;
            let dto = rest_backend(&cfg)?
                .add(AddMemoryRequest {
                    type_: r#type.unwrap_or_else(|| "episodic".into()),
                    body: text,
                    title,
                    scope,
                    tags,
                    sources: vec![],
                })
                .await?;
            // 末行只打印 ULID（验收脚本 awk '{print $NF}' 依赖）
            println!("{}", dto.id);
            Ok(())
        }
        Command::Search {
            query,
            r#type,
            scope,
            limit,
        } => {
            let cfg = serve::load_client_config(None)?;
            let hits = rest_backend(&cfg)?
                .search_with_limit(&query, r#type.as_deref(), scope.as_deref(), limit)
                .await?;
            println!("{:<28} {:<10} {:<8} TITLE/BODY", "ID", "TYPE", "STATUS");
            for h in &hits {
                println!(
                    "{:<28} {:<10} {:<8} {}",
                    h.id,
                    h.type_,
                    h.status,
                    title_or_body(&h.title, &h.body)
                );
            }
            Ok(())
        }
        Command::Get { id } => {
            let cfg = serve::load_client_config(None)?;
            match rest_backend(&cfg)?.get(&id).await? {
                Some(dto) => {
                    println!("{}", serde_json::to_string_pretty(&dto)?);
                    Ok(())
                }
                None => anyhow::bail!("memory {id} not found"),
            }
        }
        Command::Index { scope, max_lines } => {
            let cfg = serve::load_client_config(None)?;
            let view = rest_backend(&cfg)?
                .index_view(scope.as_deref(), max_lines)
                .await?;
            print!("{view}");
            Ok(())
        }
        Command::Export { out, data_dir } => {
            let root = serve::export_cmd(out.as_deref(), data_dir.as_deref())?;
            println!("{}", root.display());
            Ok(())
        }
    }
}
