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

use cli::args::{Cli, Command, MemoryCommand, SessionCommand};

mod cli;
mod config;
mod output;

// M97：rust-i18n `t!` 宏展开引用 crate 根的 `_rust_i18n_t`/
// `_rust_i18n_try_translate`，而两者由 `i18n!` 生成于 cli::i18n——
// 根部再导出闭环（serve lib.rs 同款 glue；二进制 crate 根 = 本文件）。
pub(crate) use cli::i18n::{_rust_i18n_t, _rust_i18n_try_translate};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // M97：输出语言一次解析（--lang 优先于 LT_LANG；分发子命令前）
    cli::i18n::init_lang(cli.lang);

    let level: tracing::Level = cli.log_level.clone().into();
    // 日志统一输出到 stderr：stdout 是命令数据通道（表格 / CSV / JSON / ULID /
    // index 原文），常被重定向到文件或管道，任何日志混入都会污染输出。
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(level)
        .init();

    match cli.command {
        // serve 的 --config 是服务端 TOML，与顶层客户端 --config 语义不同（args.rs）
        Command::Serve { config } => cli::commands::serve::serve_cmd(config.as_deref())?,
        Command::Local { config } => {
            // local 的 --config 是网关客户端配置文件；缺省回落顶层客户端 --config
            let path = config.as_deref().or(cli.config.as_deref());
            cli::commands::local::run(path)?
        }
        // M50 Task 8：LDAP 凭证换发 token 落盘 [client] auth_token（--config
        // 双消费：server_url 定位 + auth_token 写入）；M54 加 --ttl-secs
        // （缺省 = 永久）
        Command::Login { label, ttl_secs } => {
            cli::commands::login::execute(label, ttl_secs, cli.config.as_deref())?
        }
        Command::Config { command } => {
            cli::commands::config::execute(command, cli.config.as_deref())?
        }
        Command::Doctor => {
            // M8-T2：server_url 与鉴权 token 同链解析（LINGTAI_URL/LINGTAI_TOKEN
            // env > settings > 默认/不发送），doctor 两项检测都带凭证
            let c = config::settings::resolve_client(cli.config.as_deref())?;
            cli::commands::doctor::execute(&c.server_url, c.effective_auth_token())?
        }
        Command::Install { target } => cli::commands::install::execute(target, false)?,
        Command::Uninstall { target } => cli::commands::install::execute(target, true)?,
        Command::Memory {
            command:
                MemoryCommand::Add {
                    text,
                    r#type,
                    title,
                    scope,
                    tags,
                },
        } => cli::commands::memories::add::execute(
            text,
            r#type,
            title,
            scope,
            tags,
            cli.config.as_deref(),
        )?,
        Command::Memory {
            command:
                MemoryCommand::Search {
                    q,
                    r#type,
                    scope,
                    limit,
                    csv,
                    json,
                },
        } => cli::commands::memories::search::execute(
            q,
            r#type,
            scope,
            limit,
            csv,
            json,
            cli.config.as_deref(),
        )?,
        Command::Memory {
            command: MemoryCommand::Get { id },
        } => cli::commands::memories::get::execute(id, cli.config.as_deref())?,
        Command::Memory {
            command: MemoryCommand::View { scope, max_lines },
        } => cli::commands::memories::view::execute(scope, max_lines, cli.config.as_deref())?,
        // 他牌记忆/rules 导入（五格式 + auto 嗅探 → upsert-by-source
        // 直 active）
        Command::Memory {
            command:
                MemoryCommand::Import {
                    format,
                    path,
                    scope,
                    r#type,
                    dry_run,
                    limit,
                },
        } => cli::commands::memories::import_mem::run(
            format,
            path,
            scope,
            r#type,
            dry_run,
            limit,
            cli.config.as_deref(),
        )?,
        Command::Memory {
            command:
                MemoryCommand::Export {
                    out,
                    data_dir,
                    with_transcripts,
                    transcript_max_chars,
                    owner,
                },
        } => {
            let root = cli::commands::memories::export::export_cmd(
                out.as_deref(),
                data_dir.as_deref(),
                with_transcripts,
                transcript_max_chars,
                owner.as_deref(),
            )?;
            println!("{}", root.display());
        }
        Command::Session {
            command:
                SessionCommand::Ingest {
                    agent,
                    path,
                    since,
                    limit,
                    dry_run,
                },
        } => cli::commands::session::ingest::execute(
            agent,
            path,
            since,
            limit,
            dry_run,
            cli.config.as_deref(),
        )?,
        Command::Embed { batch } => cli::commands::embed::execute(batch, cli.config.as_deref())?,
        Command::Skills { scope, max_lines } => {
            cli::commands::skills::execute(scope, max_lines, cli.config.as_deref())?
        }
        Command::Due {
            scope,
            due_window_secs,
        } => cli::commands::due::execute(scope, due_window_secs, cli.config.as_deref())?,
        Command::Watch {
            dir,
            debounce_ms,
            pull_secs,
        } => cli::commands::watch::execute(dir, debounce_ms, pull_secs, cli.config.as_deref())?,
        Command::Pull { out } => cli::commands::pull::execute(out, cli.config.as_deref())?,
        Command::Generate {
            target,
            out,
            scope,
            project,
            machine,
            agent,
            per_memory,
            negatives,
            limit,
        } => {
            // --project slug（缺省 basename $PWD）→ agents-md 项目共享段
            // --machine/--agent 注入路由键 → agents-md 交接单段
            cli::commands::generate::execute(
                target,
                out,
                scope,
                project,
                machine,
                agent,
                per_memory,
                negatives,
                limit,
                cli.config.as_deref(),
            )?
        }
        Command::Eval {
            suite,
            dataset_file,
            dataset_format,
            k,
            embedding_url,
            embedding_model,
            json,
            seed,
            adopt,
            data_dir,
            warmup_secs,
            pg_dsn,
            qa_judge,
            qa_context_date,
            qa_bootstrap_context,
            qa_per_query,
            qa_context_top,
            qa_transcript_ctx_budget,
            sow,
        } => cli::commands::eval::execute(
            suite,
            dataset_file,
            dataset_format,
            k,
            embedding_url,
            embedding_model,
            json,
            seed,
            adopt,
            data_dir,
            warmup_secs,
            pg_dsn,
            qa_judge,
            qa_context_date,
            qa_bootstrap_context,
            qa_per_query,
            qa_context_top,
            qa_transcript_ctx_budget,
            sow,
        )?,
    }
    Ok(())
}
