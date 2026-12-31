//! lingtai CLI 入口：tracing 初始化（统一 stderr——`local` 的 stdio MCP 协议
//! 占用 stdout，且 memory add/search/get/view 与 skills/due 的
//! stdout 是数据通道）+ 同步命令分发。
//! 异步命令各自建 tokio Runtime（参照 shu-rust-cli-starter 的同步 main）。
//!
//! 客户端命令（memory add/search/get/view、skills/due、generate、local、doctor）的
//! 服务端定位统一走
//! `config::settings::resolve_client`（`LINGTAI_URL` env > settings 文件 > 默认）。
//!
//! 子命令与 flag 名是跨任务契约（hooks、验收脚本依赖），禁止改名。

use clap::Parser;

use commands::session::flush::FlushArgs;

use cli::args::{
    Cli, Command, DoctorArgs, HandoffCommand, InstallArgs, MemoryCommand, SessionCommand,
    UninstallArgs,
};
use cli::commands;

mod cli;
mod config;
mod output;

// rust-i18n `t!` 宏展开引用 crate 根的 `_rust_i18n_t`/
// `_rust_i18n_try_translate`，而两者由 `i18n!` 生成于 cli::i18n——
// 根部再导出闭环（serve lib.rs 同款 glue；二进制 crate 根 = 本文件）。
pub(crate) use cli::i18n::{_rust_i18n_t, _rust_i18n_try_translate};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // 输出语言一次解析（--lang 优先于 LT_LANG；分发子命令前）
    cli::i18n::init_lang(cli.lang);

    let level: tracing::Level = cli.log_level.clone().into();
    // 日志统一输出到 stderr：stdout 是命令数据通道（表格 / CSV / JSON / ULID /
    // index 原文），常被重定向到文件或管道，任何日志混入都会污染输出。
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(level)
        .init();

    // 各 Args struct 直传命令模块（三层手动转发退役）；--config 收编为
    // 各子命令显式旗标（serve/local 同名不同义；doctor 在此解析客户端配置）
    match cli.command {
        Command::Serve(args) => cli::commands::serve::serve_cmd(args)?,
        Command::Local(args) => cli::commands::local::run(args)?,
        Command::Login(args) => cli::commands::login::execute(args)?,
        Command::Config(args) => cli::commands::config::execute(args)?,
        // server_url 与鉴权 token 同链解析（LINGTAI_URL/LINGTAI_TOKEN env >
        // settings > 默认/不发送），doctor 两项检测都带凭证
        Command::Doctor(DoctorArgs { config }) => {
            let c = config::settings::resolve_client(config.as_deref())?;
            cli::commands::doctor::execute(&c.server_url, c.effective_auth_token())?
        }
        Command::Install(InstallArgs { target, gateway }) => {
            cli::commands::install::execute(target, false, gateway)?
        }
        Command::Uninstall(UninstallArgs { target }) => {
            cli::commands::install::execute(target, true, false)?
        }
        Command::Memory {
            command: MemoryCommand::Add(args),
        } => cli::commands::memories::add::execute(args)?,
        Command::Memory {
            command: MemoryCommand::Search(args),
        } => cli::commands::memories::search::execute(args)?,
        Command::Memory {
            command: MemoryCommand::Get(args),
        } => cli::commands::memories::get::execute(args)?,
        Command::Memory {
            command: MemoryCommand::View(args),
        } => cli::commands::memories::view::execute(args)?,
        Command::Memory {
            command: MemoryCommand::Profile(args),
        } => cli::commands::memories::profile::execute(args)?,
        Command::Memory {
            command: MemoryCommand::Pin(args),
        } => cli::commands::memories::pin::execute(args, true)?,
        Command::Memory {
            command: MemoryCommand::Unpin(args),
        } => cli::commands::memories::pin::execute(args, false)?,
        Command::Memory {
            command: MemoryCommand::Pinned(args),
        } => cli::commands::memories::pinned::execute(args)?,
        Command::Memory {
            command: MemoryCommand::Import(args),
        } => cli::commands::memories::import_mem::run(args)?,
        Command::Memory {
            command: MemoryCommand::Export(args),
        } => {
            let root = cli::commands::memories::export::export_cmd(args)?;
            println!("{}", root.display());
        }
        Command::Session {
            command: SessionCommand::Ingest(args),
        } => cli::commands::session::ingest::execute(args)?,
        Command::Session {
            command: SessionCommand::PurgeLegacyHookRows { config, apply },
        } => cli::commands::session::purge_legacy_hook_rows::execute(config.as_deref(), apply)?,
        Command::Session {
            command:
                SessionCommand::Flush {
                    enqueue,
                    spawn,
                    drain,
                    status,
                    config,
                    compact,
                },
        } => cli::commands::session::flush::execute(FlushArgs {
            enqueue,
            spawn,
            drain,
            status,
            config,
            compact,
        })?,
        Command::Embed(args) => cli::commands::embed::execute(args)?,
        Command::Skills(args) => cli::commands::skills::execute(args)?,
        Command::Due(args) => cli::commands::due::execute(args)?,
        Command::Handoff {
            command: HandoffCommand::Inbox(args),
        } => cli::commands::handoff::execute(args)?,
        Command::Generate(args) => cli::commands::generate::execute(args)?,
        Command::Eval(args) => cli::commands::eval::execute(args)?,
    }
    Ok(())
}
