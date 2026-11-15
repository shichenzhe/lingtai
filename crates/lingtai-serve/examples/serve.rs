//! 手动冒烟用例（不绑定 Task 8 CLI）：
//! `cargo run -p lingtai-serve --example serve -- [config.toml]`（默认 config.example.toml）。

fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "config.example.toml".into());
    let raw = std::fs::read_to_string(&path)?;
    let cfg: lingtai_serve::ServeConfig = toml::from_str(&raw)?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(lingtai_serve::run(cfg))
}
