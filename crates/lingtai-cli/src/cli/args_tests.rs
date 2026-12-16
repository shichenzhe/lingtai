//! `args.rs` 的单元用例（从 `args.rs` 拆出，生产面留在原处）。

use super::*;
use clap::Parser;

/// 内部标签识别：里程碑编号（M1 / M98）、批次（批 16）、spec 名
/// （spec 2026-12-08-…）、裁决编号（R-M76-4）。`BM25` 这类字母前缀
/// 的 M+数字不算。
fn internal_label(line: &str) -> Option<&'static str> {
    for (needle, kind) in [
        ("spec 20", "spec 名"),
        ("批 ", "批次编号"),
        ("R-M", "裁决编号"),
    ] {
        if line.contains(needle) {
            return Some(kind);
        }
    }
    let b = line.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c != b'M' || i == 0 || b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' {
            continue;
        }
        let digits = b[i + 1..]
            .iter()
            .take_while(|&&d| d.is_ascii_digit())
            .count();
        let after = b.get(i + 1 + digits).copied();
        if (1..=3).contains(&digits)
            && after.is_none_or(|a| !(a.is_ascii_alphanumeric() && a != b'_'))
        {
            return Some("里程碑编号");
        }
    }
    None
}

/// `--help` 是用户面：不得出现内部里程碑 / 批次 / spec 标签——读者
/// 无从解读，且随版本演进变成错误线索。全命令树（短帮助 + 长帮助）。
#[test]
fn help_text_carries_no_internal_milestone_labels() {
    use clap::CommandFactory as _;
    fn check(cmd: &mut clap::Command, offenders: &mut Vec<String>) {
        for help in [cmd.render_help(), cmd.render_long_help()] {
            for line in help.to_string().lines() {
                if let Some(kind) = internal_label(line) {
                    offenders.push(format!(
                        "`lingtai … {}` 的 --help 含{kind}：{line}",
                        cmd.get_name()
                    ));
                }
            }
        }
        for sub in cmd.get_subcommands_mut() {
            check(sub, offenders);
        }
    }
    let mut offenders = Vec::new();
    check(&mut Cli::command(), &mut offenders);
    assert!(offenders.is_empty(), "\n{}", offenders.join("\n"));
}

/// lingtai-mcp 源码串（工具描述、目录渲染提示）里以 `lingtai <子命令>`
/// 指路的命令必须真实存在——agent 会照描述去跑，指向不存在的命令
/// 等于指路失效（clap 命令树是命令名的唯一事实源）。
#[test]
fn mcp_cli_hints_name_real_subcommands() {
    use clap::CommandFactory as _;
    let known: Vec<String> = Cli::command()
        .get_subcommands()
        .map(|c| c.get_name().to_string())
        .collect();
    let mut stack = vec![
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("lingtai-mcp")
            .join("src"),
    ];
    let mut checked = 0usize;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)
            .expect("lingtai-mcp/src 可读")
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).expect("源文件应为 UTF-8");
            for (i, line) in src.lines().enumerate() {
                let mut rest = line;
                while let Some(pos) = rest.find("`lingtai ") {
                    let after = &rest[pos + "`lingtai ".len()..];
                    let word: String = after
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                        .collect();
                    checked += 1;
                    assert!(
                        known.contains(&word),
                        "{}:{} 指向不存在的 CLI 命令 `lingtai {word}`（现有：{known:?}）",
                        path.display(),
                        i + 1
                    );
                    rest = after;
                }
            }
        }
    }
    assert!(
        checked >= 4,
        "扫描面异常：只找到 {checked} 处 `lingtai <cmd>` 提示"
    );
}

#[test]
fn log_level_defaults_to_warn() {
    let cli = Cli::try_parse_from(["lingtai", "doctor"]).unwrap();
    assert!(matches!(cli.log_level, LogLevel::Warn));
}

#[test]
fn log_level_accepts_value() {
    let cli = Cli::try_parse_from(["lingtai", "--log-level", "debug", "doctor"]).unwrap();
    assert!(matches!(cli.log_level, LogLevel::Debug));
}

#[test]
fn subcommand_config_flag_parses() {
    // --config 收编为各子命令显式旗标（原全局槽位已退役）：子命令位
    // 生效、缺省 None（resolve_client 回落 ~/.lingtai/config.toml）
    let cli = Cli::try_parse_from([
        "lingtai",
        "memory",
        "search",
        "词",
        "--config",
        "/tmp/a.toml",
    ])
    .unwrap();
    match cli.command {
        Command::Memory {
            command: MemoryCommand::Search(SearchArgs { config, .. }),
        } => {
            assert_eq!(config, Some(PathBuf::from("/tmp/a.toml")));
        }
        other => panic!("应解析为 Memory(Search)，实际 {other:?}"),
    }
}

#[test]
fn global_config_form_is_rejected() {
    // 全局形态退役（预告性破坏）：--config 只在各子命令位生效，
    // 顶层形态 clap 直接拒绝（unrecognized argument——不静默忽略）
    assert!(
        Cli::try_parse_from(["lingtai", "--config", "/tmp/a.toml", "doctor"]).is_err(),
        "全局 --config 形态须拒绝（旗标已收编子命令位）"
    );
    assert!(
        Cli::try_parse_from([
            "lingtai",
            "--config",
            "/tmp/a.toml",
            "memory",
            "search",
            "词",
        ])
        .is_err()
    );
}

#[test]
fn serve_and_local_config_bind_to_own_args() {
    // serve/local 的 --config 同名不同义（服务端 TOML / 网关客户端
    // 配置）：绑定各自 Args——独立于客户端配置旗标面
    let cli = Cli::try_parse_from(["lingtai", "serve", "--config", "/srv.toml"]).unwrap();
    match cli.command {
        Command::Serve(ServeArgs { config }) => {
            assert_eq!(config, Some(PathBuf::from("/srv.toml")))
        }
        other => panic!("应解析为 Serve，实际 {other:?}"),
    }
    let cli = Cli::try_parse_from(["lingtai", "local", "--config", "/tmp/sub.toml"]).unwrap();
    match cli.command {
        Command::Local(LocalArgs { config }) => {
            assert_eq!(config, Some(PathBuf::from("/tmp/sub.toml")))
        }
        other => panic!("应解析为 Local，实际 {other:?}"),
    }
}

#[test]
fn generate_flags_parse() {
    let cli = Cli::try_parse_from([
        "lingtai",
        "generate",
        "--target",
        "agents-md",
        "--out",
        "/tmp/AGENTS.md",
        "--scope",
        "team:eng",
        "--project",
        "lingtai",
        "--machine",
        "mac-1",
        "--agent",
        "claude-code",
    ])
    .unwrap();
    match cli.command {
        Command::Generate(GenerateArgs {
            target,
            out,
            scope,
            project,
            machine,
            agent,
            ..
        }) => {
            assert!(matches!(target, GenerateTarget::AgentsMd));
            assert_eq!(out, Some(PathBuf::from("/tmp/AGENTS.md")));
            assert_eq!(scope.as_deref(), Some("team:eng"));
            // --project 显式 slug 绑定（缺省 basename $PWD 同口径）
            assert_eq!(project.as_deref(), Some("lingtai"));
            // --machine/--agent 注入路由键绑定（缺省不限定路由）
            assert_eq!(machine.as_deref(), Some("mac-1"));
            assert_eq!(agent.as_deref(), Some("claude-code"));
        }
        other => panic!("应解析为 Generate，实际 {other:?}"),
    }
    // 缺省 None = 不限定路由（无隐式 hostname 探测——路由可复现）
    let cli = Cli::try_parse_from(["lingtai", "generate", "--target", "agents-md"]).unwrap();
    match cli.command {
        Command::Generate(GenerateArgs { machine, agent, .. }) => {
            assert_eq!(machine, None);
            assert_eq!(agent, None);
        }
        other => panic!("应解析为 Generate，实际 {other:?}"),
    }
}

#[test]
fn generate_target_is_required_and_rejects_unknown_value() {
    assert!(
        Cli::try_parse_from(["lingtai", "generate"]).is_err(),
        "target 必填"
    );
    assert!(
        Cli::try_parse_from(["lingtai", "generate", "--target", "bogus"]).is_err(),
        "未知 target 取值应拒绝"
    );
}

#[test]
fn skills_flags_parse() {
    // skills 目录面（自已退役 index 命令的 --skills 形拆出）——构造 argv → parse → 断言
    let cli = Cli::try_parse_from(["lingtai", "skills", "--scope", "personal:hjx"]).unwrap();
    match cli.command {
        Command::Skills(SkillsArgs {
            scope, max_lines, ..
        }) => {
            assert_eq!(scope.as_deref(), Some("personal:hjx"));
            assert_eq!(max_lines, 200, "缺省 max-lines 200（原索引缺省同源）");
        }
        other => panic!("应解析为 Skills，实际 {other:?}"),
    }
    // 缺省零漂移：scope 可选、max_lines 200
    let cli = Cli::try_parse_from(["lingtai", "skills"]).unwrap();
    match cli.command {
        Command::Skills(SkillsArgs {
            scope, max_lines, ..
        }) => {
            assert_eq!(scope, None);
            assert_eq!(max_lines, 200);
        }
        other => panic!("应解析为 Skills，实际 {other:?}"),
    }
}

#[test]
fn due_flags_parse() {
    // due + --due-window-secs（flag/值是对外契约——hooks 会话注入第三段
    // 消费）——构造 argv → parse → 断言
    let cli = Cli::try_parse_from([
        "lingtai",
        "due",
        "--due-window-secs",
        "3600",
        "--scope",
        "personal:hjx",
    ])
    .unwrap();
    match cli.command {
        Command::Due(DueArgs {
            due_window_secs,
            scope,
            ..
        }) => {
            assert_eq!(due_window_secs, Some(3600), "--due-window-secs 须解析为值");
            assert_eq!(scope.as_deref(), Some("personal:hjx"));
        }
        other => panic!("应解析为 Due，实际 {other:?}"),
    }
    // 缺省：不限窗（未 ack 不出局）+ 至多 200 行
    let cli = Cli::try_parse_from(["lingtai", "due"]).unwrap();
    match cli.command {
        Command::Due(DueArgs {
            due_window_secs,
            scope,
            max_lines,
            ..
        }) => {
            assert_eq!(due_window_secs, None, "缺省不限窗");
            assert_eq!(scope, None);
            assert_eq!(max_lines, 200);
        }
        other => panic!("应解析为 Due，实际 {other:?}"),
    }
}

#[test]
fn handoff_inbox_parses_flags_and_defaults() {
    let cli = Cli::try_parse_from([
        "lingtai",
        "handoff",
        "inbox",
        "--machine",
        "mac-b",
        "--agent",
        "claude-code",
        "--limit",
        "3",
    ])
    .unwrap();
    match cli.command {
        Command::Handoff {
            command:
                HandoffCommand::Inbox(InboxArgs {
                    machine,
                    agent,
                    limit,
                    config,
                }),
        } => {
            assert_eq!(machine.as_deref(), Some("mac-b"));
            assert_eq!(agent.as_deref(), Some("claude-code"));
            assert_eq!(limit, 3);
            assert_eq!(config, None);
        }
        other => panic!("应解析为 handoff inbox，实际 {other:?}"),
    }
    // 缺省：不限定路由、limit 5
    let cli = Cli::try_parse_from(["lingtai", "handoff", "inbox"]).unwrap();
    match cli.command {
        Command::Handoff {
            command:
                HandoffCommand::Inbox(InboxArgs {
                    machine,
                    agent,
                    limit,
                    ..
                }),
        } => assert_eq!((machine, agent, limit), (None, None, 5)),
        other => panic!("应解析为 handoff inbox，实际 {other:?}"),
    }
}

#[test]
fn generate_target_skill_md_is_rejected() {
    // skill-md 目标已退役：flag 值不再是合法值域（与不存在的值同样被拒）
    assert!(Cli::try_parse_from(["lingtai", "generate", "--target", "skill-md"]).is_err());
}

/// `pull` 子命令与 generate 的 cursor-rules / finetune-data 两 target
/// 已退役（奥卡姆批 H）：旧脚本当场失败，不静默落到别的行为（与
/// skill-md 拒绝测同款）；finetune 三旗标随目标一并退役。
#[test]
fn removed_pull_and_generate_targets_are_rejected() {
    let err = Cli::try_parse_from(["lingtai", "pull"]).unwrap_err();
    assert!(
        err.to_string().contains("unrecognized subcommand"),
        "应报未知子命令：{err}"
    );
    assert!(
        Cli::try_parse_from(["lingtai", "generate", "--target", "cursor-rules"]).is_err(),
        "cursor-rules 目标已退役"
    );
    assert!(
        Cli::try_parse_from(["lingtai", "generate", "--target", "finetune-data"]).is_err(),
        "finetune-data 目标已退役"
    );
    // finetune 专属旗标（--per-memory / --negatives / --limit）随目标退役
    for flag in ["--per-memory", "--negatives", "--limit"] {
        assert!(
            Cli::try_parse_from(["lingtai", "generate", "--target", "agents-md", flag, "2"])
                .is_err(),
            "{flag} 已随 finetune-data 退役，应被拒绝"
        );
    }
}

#[test]
fn generate_target_claude_md_parses() {
    // claude-md（flag 值是对外契约）——构造 argv → parse → 断言 target
    let cli = Cli::try_parse_from(["lingtai", "generate", "--target", "claude-md"]).unwrap();
    match cli.command {
        Command::Generate(GenerateArgs { target, .. }) => {
            assert!(matches!(target, GenerateTarget::ClaudeMd))
        }
        other => panic!("应解析为 Generate，实际 {other:?}"),
    }
}

#[test]
fn memory_add_flags_parse() {
    let cli = Cli::try_parse_from([
        "lingtai",
        "memory",
        "add",
        "正文",
        "--type",
        "semantic",
        "--title",
        "t",
        "--scope",
        "personal:hjx",
        "--tags",
        "a,b",
    ])
    .unwrap();
    match cli.command {
        Command::Memory {
            command:
                MemoryCommand::Add(AddArgs {
                    text,
                    r#type,
                    title,
                    scope,
                    tags,
                    ..
                }),
        } => {
            assert_eq!(text, "正文");
            assert_eq!(r#type.as_deref(), Some("semantic"));
            assert_eq!(title.as_deref(), Some("t"));
            assert_eq!(scope.as_deref(), Some("personal:hjx"));
            assert_eq!(tags, vec!["a".to_string(), "b".to_string()]);
        }
        other => panic!("应解析为 Memory(Add)，实际 {other:?}"),
    }
}

#[test]
fn memory_view_flags_parse() {
    // memory view（读视图——即已退役 index 命令的主路径）——构造 argv →
    // parse → 断言
    let cli = Cli::try_parse_from([
        "lingtai",
        "memory",
        "view",
        "--scope",
        "personal:hjx",
        "--max-lines",
        "50",
    ])
    .unwrap();
    match cli.command {
        Command::Memory {
            command:
                MemoryCommand::View(ViewArgs {
                    scope, max_lines, ..
                }),
        } => {
            assert_eq!(scope.as_deref(), Some("personal:hjx"));
            assert_eq!(max_lines, 50, "--max-lines 须解析为值");
        }
        other => panic!("应解析为 Memory(View)，实际 {other:?}"),
    }
    // 缺省零漂移：scope 可选、max_lines 200（原索引缺省同源）
    let cli = Cli::try_parse_from(["lingtai", "memory", "view"]).unwrap();
    match cli.command {
        Command::Memory {
            command:
                MemoryCommand::View(ViewArgs {
                    scope, max_lines, ..
                }),
        } => {
            assert_eq!(scope, None);
            assert_eq!(max_lines, 200, "缺省 max-lines 200");
        }
        other => panic!("应解析为 Memory(View)，实际 {other:?}"),
    }
}

#[test]
fn embed_flags_parse() {
    // 缺省 batch=32
    let cli = Cli::try_parse_from(["lingtai", "embed"]).unwrap();
    match cli.command {
        Command::Embed(EmbedArgs { batch, .. }) => assert_eq!(batch, 32),
        other => panic!("应解析为 Embed，实际 {other:?}"),
    }
    // 显式 --batch
    let cli = Cli::try_parse_from(["lingtai", "embed", "--batch", "8"]).unwrap();
    match cli.command {
        Command::Embed(EmbedArgs { batch, .. }) => assert_eq!(batch, 8),
        other => panic!("应解析为 Embed，实际 {other:?}"),
    }
    // 缺 batch 值 → 解析失败
    assert!(Cli::try_parse_from(["lingtai", "embed", "--batch"]).is_err());
    // --force 缺省关；显式给出即开
    let cli = Cli::try_parse_from(["lingtai", "embed"]).unwrap();
    match cli.command {
        Command::Embed(EmbedArgs { force, .. }) => assert!(!force),
        other => panic!("应解析为 Embed，实际 {other:?}"),
    }
    // --cursor 只随 --force：单独给出 → 解析失败
    assert!(Cli::try_parse_from(["lingtai", "embed", "--cursor", "m:01"]).is_err());
    let cli = Cli::try_parse_from(["lingtai", "embed", "--force", "--cursor", "m:01ABC"]).unwrap();
    match cli.command {
        Command::Embed(EmbedArgs { cursor, .. }) => {
            assert_eq!(cursor.as_deref(), Some("m:01ABC"));
        }
        other => panic!("应解析为 Embed，实际 {other:?}"),
    }
    let cli = Cli::try_parse_from(["lingtai", "embed", "--force", "--batch", "4"]).unwrap();
    match cli.command {
        Command::Embed(EmbedArgs { force, batch, .. }) => {
            assert!(force);
            assert_eq!(batch, 4);
        }
        other => panic!("应解析为 Embed，实际 {other:?}"),
    }
}

/// 已移除的 `watch` 子命令不可解析（更名/移除不保留别名——旧脚本
/// 应当场失败，而不是落到别的命令上）。
/// --follow / --follow-interval 解析；interval 单独给、follow 配 dry-run
/// 都当场报错（不落到缺省行为）。
#[test]
fn follow_flags_parse_and_reject_bad_combinations() {
    use clap::error::ErrorKind;
    let cli = Cli::try_parse_from([
        "lingtai",
        "session",
        "ingest",
        "docs",
        "--follow",
        "--follow-interval",
        "5",
    ])
    .unwrap();
    match cli.command {
        Command::Session {
            command: SessionCommand::Ingest(a),
        } => {
            assert!(a.follow);
            assert_eq!(a.follow_interval, 5);
        }
        other => panic!("应解析为 Ingest，实际 {other:?}"),
    }
    // 缺省 30
    let cli = Cli::try_parse_from(["lingtai", "session", "ingest", "docs", "--follow"]).unwrap();
    match cli.command {
        Command::Session {
            command: SessionCommand::Ingest(a),
        } => assert_eq!(a.follow_interval, 30),
        other => panic!("应解析为 Ingest，实际 {other:?}"),
    }
    // interval 依赖 follow
    let err = Cli::try_parse_from([
        "lingtai",
        "session",
        "ingest",
        "docs",
        "--follow-interval",
        "5",
    ])
    .unwrap_err();
    assert!(
        matches!(err.kind(), ErrorKind::MissingRequiredArgument),
        "{err}"
    );
    // follow 与 dry-run 互斥
    let err = Cli::try_parse_from([
        "lingtai",
        "session",
        "ingest",
        "docs",
        "--follow",
        "--dry-run",
    ])
    .unwrap_err();
    assert!(matches!(err.kind(), ErrorKind::ArgumentConflict), "{err}");
}

/// 已移除的 `watch` 子命令不可解析（更名/移除不保留别名——旧脚本
/// 应当场失败，而不是落到别的命令上）。
#[test]
fn removed_watch_subcommand_no_longer_parses() {
    let err = Cli::try_parse_from(["lingtai", "watch"]).unwrap_err();
    assert!(
        err.to_string().contains("unrecognized subcommand"),
        "应报未知子命令：{err}"
    );
}

#[test]
fn eval_dataset_file_flag_parses_and_conflicts_with_suite() {
    // 单给 → Some(path)
    let cli = Cli::try_parse_from(["lingtai", "eval", "--dataset-file", "/tmp/ds.json"]).unwrap();
    match cli.command {
        Command::Eval(EvalArgs { dataset_file, .. }) => {
            assert_eq!(dataset_file, Some(PathBuf::from("/tmp/ds.json")))
        }
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // 与 --suite 同给 → clap 明确报错（M19 互斥）
    assert!(
        Cli::try_parse_from([
            "lingtai",
            "eval",
            "--suite",
            "synth-zh-10",
            "--dataset-file",
            "/tmp/ds.json",
        ])
        .is_err(),
        "--suite 与 --dataset-file 互斥"
    );
    // 都不给 → None（缺省 synth 套件路径零漂移）
    let cli = Cli::try_parse_from(["lingtai", "eval"]).unwrap();
    match cli.command {
        Command::Eval(EvalArgs { dataset_file, .. }) => assert_eq!(dataset_file, None),
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // 缺值 → 解析失败
    assert!(Cli::try_parse_from(["lingtai", "eval", "--dataset-file"]).is_err());
}

/// encode-quality 臂三旗标解析与互斥（批 16 T5）：独立解析、requires、
/// 与既有评测旗标互斥、--json 可组合。
#[test]
fn encode_quality_flags_parse_and_conflict() {
    // 独立 + --json 组合：解析成功，三新旗标两缺省一真
    let cli = Cli::try_parse_from(["lingtai", "eval", "--encode-quality", "--json"]).unwrap();
    match cli.command {
        Command::Eval(a) => {
            assert!(a.encode_quality);
            assert_eq!(a.encode_gold_file, None);
            assert_eq!(a.draft_gold, None);
            assert!(a.json, "--json 与 --encode-quality 可组合");
        }
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // --encode-gold-file 覆盖路径 + requires --encode-quality 在场
    let cli = Cli::try_parse_from([
        "lingtai",
        "eval",
        "--encode-quality",
        "--encode-gold-file",
        "/tmp/g.json",
    ])
    .unwrap();
    match cli.command {
        Command::Eval(a) => {
            assert!(a.encode_quality);
            assert_eq!(
                a.encode_gold_file.unwrap().to_str(),
                Some("/tmp/g.json"),
                "金标路径覆盖解析"
            );
        }
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // --encode-gold-file 单独出现（无 --encode-quality）→ requires 拒
    let err = Cli::try_parse_from(["lingtai", "eval", "--encode-gold-file", "/tmp/g.json"]);
    assert!(err.is_err(), "--encode-gold-file requires --encode-quality");
    // --encode-quality 与 --sow 互斥
    let err = Cli::try_parse_from(["lingtai", "eval", "--encode-quality", "--sow", "pipeline"]);
    assert!(err.is_err(), "--encode-quality 与 --sow 互斥");
    // --encode-quality 与 --suite 互斥
    let err = Cli::try_parse_from(["lingtai", "eval", "--encode-quality", "--suite", "x"]);
    assert!(err.is_err(), "--encode-quality 与 --suite 互斥");
    // --draft-gold 单独解析（建库模式）
    let cli = Cli::try_parse_from(["lingtai", "eval", "--draft-gold", "/tmp/t.txt"]).unwrap();
    match cli.command {
        Command::Eval(a) => {
            assert!(!a.encode_quality);
            assert_eq!(a.draft_gold.unwrap().to_str(), Some("/tmp/t.txt"));
        }
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // --draft-gold 与 --encode-quality 互斥
    let err = Cli::try_parse_from([
        "lingtai",
        "eval",
        "--encode-quality",
        "--draft-gold",
        "/tmp/t.txt",
    ]);
    assert!(err.is_err(), "--draft-gold 与全部评测旗标互斥");
    // --draft-gold 与 --sow 互斥
    let err = Cli::try_parse_from([
        "lingtai",
        "eval",
        "--draft-gold",
        "/tmp/t.txt",
        "--sow",
        "pipeline",
    ]);
    assert!(err.is_err(), "--draft-gold 与 --sow 互斥");
}

#[test]
fn eval_flags_parse() {
    // 缺省：suite synth-zh-100 / k 5,20 / seed 42 / 纯 BM25 态 / adopt 关
    let cli = Cli::try_parse_from(["lingtai", "eval"]).unwrap();
    match cli.command {
        Command::Eval(EvalArgs {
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
            pg_dsn: _,
            qa_judge,
            judge_form,
            qa_context_date,
            qa_bootstrap_context,
            qa_context_graph: _,
            qa_per_query,
            qa_context_top,
            qa_context_sweep: _,
            bisect: _,
            qa_transcript_ctx_budget,
            sow,
            encode_quality: _,
            encode_gold_file: _,
            draft_gold: _,
            adjudicate_replay: _,
            replay_floor: _,
            replay_min: _,
        }) => {
            assert_eq!(suite, "synth-zh-100");
            assert_eq!(dataset_file, None);
            // M58：--dataset-format 缺省 auto（不传 = 探测路径零漂移）
            assert_eq!(dataset_format, EvalDatasetFormat::Auto);
            assert_eq!(k, vec![5, 20]);
            assert_eq!(embedding_url, None);
            assert_eq!(embedding_model, None);
            assert!(!json);
            assert_eq!(seed, 42);
            assert_eq!(adopt, 0);
            // M28 两旗标缺省零漂移：无预热库、不等待
            assert_eq!(data_dir, None);
            assert_eq!(warmup_secs, 0);
            // M29：QA-judge 缺省关（报告零漂移）
            assert!(!qa_judge);
            // M98:judge_form 缺省 strict(回归护栏零漂移)
            assert_eq!(judge_form, JudgeForm::Strict);
            // M33：QA 上下文日期前缀缺省关（零漂移）
            assert!(!qa_context_date);
            // M36：QA 上下文分层前置缺省关（零漂移）
            assert!(!qa_bootstrap_context);
            // M38：QA 逐查询分数缺省关（报告无 per_query 键）
            assert!(!qa_per_query);
            // QA 上下文窗口缺省 5（零漂移）
            assert_eq!(qa_context_top, None);
            // QA 上下文段全文预算缺省 16k（零漂移）
            assert_eq!(qa_transcript_ctx_budget, None);
            // M91 T7：--sow 缺省 memory（现行播种形态零漂移）
            assert_eq!(sow, SowMode::Memory);
        }
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
    // 显式全参（embedding 成对）
    let cli = Cli::try_parse_from([
        "lingtai",
        "eval",
        "--suite",
        "synth-zh-10",
        "--k",
        "5,10,20",
        "--embedding-url",
        "http://127.0.0.1:9999/v1",
        "--embedding-model",
        "bge-m3",
        "--json",
        "--seed",
        "7",
        "--adopt",
        "3",
        "--data-dir",
        "/tmp/eval-store",
        "--warmup-secs",
        "30",
        "--qa-judge",
        "--qa-context-date",
        "--qa-bootstrap-context",
        "--qa-per-query",
        "--sow",
        "pipeline",
    ])
    .unwrap();
    match cli.command {
        Command::Eval(EvalArgs {
            suite,
            dataset_file,
            dataset_format: _, // M58 显式解析面归 eval_dataset_format_flag_parses_and_requires_dataset_file
            k,
            embedding_url,
            embedding_model,
            json,
            seed,
            adopt,
            data_dir,
            warmup_secs,
            pg_dsn: _,
            qa_judge,
            judge_form: _,
            qa_context_date,
            qa_bootstrap_context,
            qa_context_graph: _,
            qa_per_query,
            qa_context_top,
            qa_context_sweep: _,
            bisect: _,
            qa_transcript_ctx_budget,
            sow,
            encode_quality: _,
            encode_gold_file: _,
            draft_gold: _,
            adjudicate_replay: _,
            replay_floor: _,
            replay_min: _,
        }) => {
            assert_eq!(suite, "synth-zh-10");
            assert_eq!(dataset_file, None);
            assert_eq!(k, vec![5, 10, 20]);
            assert_eq!(embedding_url.as_deref(), Some("http://127.0.0.1:9999/v1"));
            assert_eq!(embedding_model.as_deref(), Some("bge-m3"));
            assert!(json);
            assert_eq!(seed, 7);
            assert_eq!(adopt, 3);
            // M28：显式 --data-dir / --warmup-secs 解析
            assert_eq!(data_dir, Some(PathBuf::from("/tmp/eval-store")));
            assert_eq!(warmup_secs, 30);
            // M29：显式 --qa-judge 开
            assert!(qa_judge);
            // M33：显式 --qa-context-date 开
            assert!(qa_context_date);
            // M36：显式 --qa-bootstrap-context 开
            assert!(qa_bootstrap_context);
            // M38：显式 --qa-per-query 开（双开形态）
            assert!(qa_per_query);
            assert_eq!(qa_context_top, None);
            // M91 AML 契约臂：预算缺省 None（16k 缺省在 eval.rs 收口）
            assert_eq!(qa_transcript_ctx_budget, None);
            // M91 T7：显式 --sow pipeline 解析
            assert_eq!(sow, SowMode::Pipeline);
        }
        other => panic!("应解析为 Eval，实际 {other:?}"),
    }
}

#[test]
fn login_flags_parse() {
    // 缺省：无 --label（运行时取 hostname -s）、无 --ttl-secs（= 永久）
    let cli = Cli::try_parse_from(["lingtai", "login"]).unwrap();
    match cli.command {
        Command::Login(LoginArgs {
            label, ttl_secs, ..
        }) => {
            assert_eq!(label, None);
            assert_eq!(ttl_secs, None, "缺省无 TTL（永久）");
        }
        other => panic!("应解析为 Login，实际 {other:?}"),
    }
    // 显式 --label
    let cli = Cli::try_parse_from(["lingtai", "login", "--label", "mac-x"]).unwrap();
    match cli.command {
        Command::Login(LoginArgs { label, .. }) => assert_eq!(label.as_deref(), Some("mac-x")),
        other => panic!("应解析为 Login，实际 {other:?}"),
    }
    // M54 Task 2：显式 --ttl-secs（u64；0 = 与缺省同义——服务端永久）
    let cli = Cli::try_parse_from(["lingtai", "login", "--ttl-secs", "60"]).unwrap();
    match cli.command {
        Command::Login(LoginArgs { ttl_secs, .. }) => assert_eq!(ttl_secs, Some(60)),
        other => panic!("应解析为 Login，实际 {other:?}"),
    }
    // TTL 非法形态拒绝（负数不是 u64——防「-1 溢成巨值」类手滑）
    assert!(Cli::try_parse_from(["lingtai", "login", "--ttl-secs", "-1"]).is_err());
    assert!(Cli::try_parse_from(["lingtai", "login", "--ttl-secs", "abc"]).is_err());
    // 密码不做命令行参数（三不进之 argv 面）：带位置参数应拒绝
    assert!(Cli::try_parse_from(["lingtai", "login", "pw"]).is_err());
}

#[test]
fn export_owner_flag_parses() {
    // --owner <u> per-user 过滤（缺省 None = 既有全库导出零漂移）
    let cli = Cli::try_parse_from(["lingtai", "memory", "export", "--owner", "u1"]).unwrap();
    match cli.command {
        Command::Memory {
            command: MemoryCommand::Export(ExportArgs { owner, .. }),
        } => {
            assert_eq!(owner.as_deref(), Some("u1"))
        }
        other => panic!("应解析为 Memory(Export)，实际 {other:?}"),
    }
    let cli = Cli::try_parse_from(["lingtai", "memory", "export"]).unwrap();
    match cli.command {
        Command::Memory {
            command: MemoryCommand::Export(ExportArgs { owner, .. }),
        } => {
            assert_eq!(owner, None)
        }
        other => panic!("应解析为 Memory(Export)，实际 {other:?}"),
    }
    // 缺值 → 解析失败
    assert!(Cli::try_parse_from(["lingtai", "memory", "export", "--owner"]).is_err());
}

#[test]
fn install_uninstall_targets_parse() {
    for (verb, expected_uninstall) in [("install", false), ("uninstall", true)] {
        for (name, which) in [
            ("claude-code", InstallTarget::ClaudeCode),
            ("codex", InstallTarget::Codex),
            ("cursor", InstallTarget::Cursor),
            ("gemini-cli", InstallTarget::GeminiCli),
            ("opencode", InstallTarget::Opencode),
        ] {
            let cli = Cli::try_parse_from(["lingtai", verb, name]).unwrap();
            match cli.command {
                Command::Install(InstallArgs { target, .. }) if !expected_uninstall => {
                    assert!(
                        matches!(target, w if std::mem::discriminant(&w) == std::mem::discriminant(&which))
                    )
                }
                Command::Uninstall(UninstallArgs { target }) if expected_uninstall => {
                    assert!(
                        matches!(target, w if std::mem::discriminant(&w) == std::mem::discriminant(&which))
                    )
                }
                other => panic!("{verb} {name} 应解析对应臂，实际 {other:?}"),
            }
        }
    }
    // 未知 target 拒绝（ValueEnum 列举合法值；trae 落点零证据递延未
    // 收录——M63 短设计裁定，用它作未知值样例）
    assert!(Cli::try_parse_from(["lingtai", "install", "trae"]).is_err());
    // target 缺失拒绝
    assert!(Cli::try_parse_from(["lingtai", "install"]).is_err());
}

#[test]
fn session_ingest_subcommand_parses_and_memory_import_rejects_positional_form() {
    // 底账域 transcripts 采集 `session ingest`（语义对齐 lingtai-ingest
    // crate）；他牌记忆导入 `memory import` **无位置参数**（五格式经
    // --format 给出）——带位置参数的调用形持续非法。
    let cli = Cli::try_parse_from([
        "lingtai",
        "session",
        "ingest",
        "claude-code",
        "--path",
        "/tmp/sessions",
        "--since",
        "2026-01-01T00:00:00Z",
        "--limit",
        "5",
        "--dry-run",
    ])
    .unwrap();
    match cli.command {
        Command::Session {
            command:
                SessionCommand::Ingest(IngestArgs {
                    agent,
                    path,
                    since,
                    limit,
                    dry_run,
                    ..
                }),
        } => {
            assert_eq!(agent, "claude-code");
            assert_eq!(path, Some(PathBuf::from("/tmp/sessions")));
            assert_eq!(since.as_deref(), Some("2026-01-01T00:00:00Z"));
            assert_eq!(limit, Some(5));
            assert!(dry_run);
        }
        other => panic!("应解析为 Session(Ingest)，实际 {other:?}"),
    }
    // 最小缺省形：仅必填 agent，其余 flag 全缺省
    let cli = Cli::try_parse_from(["lingtai", "session", "ingest", "claude-code"]).unwrap();
    match cli.command {
        Command::Session {
            command:
                SessionCommand::Ingest(IngestArgs {
                    path,
                    since,
                    limit,
                    dry_run,
                    ..
                }),
        } => {
            assert_eq!(path, None);
            assert_eq!(since, None);
            assert_eq!(limit, None);
            assert!(!dry_run);
        }
        other => panic!("应解析为 Session(Ingest)，实际 {other:?}"),
    }
    // memory import 无位置参数：带位置参数的调用形拒绝
    assert!(Cli::try_parse_from(["lingtai", "memory", "import", "claude-code"]).is_err());
}

#[test]
fn memory_import_subcommand_parses_without_positional_args() {
    // `memory import` 他牌记忆导入（五格式 + auto 嗅探）——无位置参数，
    // 全 flag 面（spec §1）。
    let cli = Cli::try_parse_from([
        "lingtai",
        "memory",
        "import",
        "--format",
        "cursor-rules",
        "--path",
        "/tmp/rules",
        "--scope",
        "personal:hjx",
        "--type",
        "semantic",
        "--dry-run",
        "--limit",
        "5",
    ])
    .unwrap();
    match cli.command {
        Command::Memory {
            command:
                MemoryCommand::Import(ImportArgs {
                    format,
                    path,
                    scope,
                    r#type,
                    dry_run,
                    limit,
                    ..
                }),
        } => {
            assert!(matches!(format, Format::CursorRules));
            assert_eq!(path, Some(PathBuf::from("/tmp/rules")));
            assert_eq!(scope.as_deref(), Some("personal:hjx"));
            assert_eq!(r#type.as_deref(), Some("semantic"));
            assert!(dry_run);
            assert_eq!(limit, Some(5));
        }
        other => panic!("应解析为 Memory(Import)，实际 {other:?}"),
    }
    // 最小缺省形：format=auto，其余全缺省
    let cli = Cli::try_parse_from(["lingtai", "memory", "import"]).unwrap();
    match cli.command {
        Command::Memory {
            command:
                MemoryCommand::Import(ImportArgs {
                    format,
                    path,
                    scope,
                    r#type,
                    dry_run,
                    limit,
                    ..
                }),
        } => {
            assert!(matches!(format, Format::Auto));
            assert_eq!(path, None);
            assert_eq!(scope, None);
            assert_eq!(r#type, None);
            assert!(!dry_run);
            assert_eq!(limit, None);
        }
        other => panic!("应解析为 Memory(Import)（缺省 auto），实际 {other:?}"),
    }
    // 非法格式值拒绝（ValueEnum 列举合法值）
    assert!(Cli::try_parse_from(["lingtai", "memory", "import", "--format", "yaml"]).is_err());
}

/// `session flush` 的旗标互斥与 `--config` 的作用面：`--enqueue` 是 hook
/// 路径、不读客户端配置，与 `--config` 互斥；`--spawn` 带 `--config`
/// 合法（原样传给后台投递进程）；`--compact` 只与 `--enqueue` 连用。
#[test]
fn session_flush_flags_and_config_scope() {
    use SessionCommand::Flush;
    let parse =
        |args: &[&str]| Cli::try_parse_from(["lingtai", "session", "flush"].iter().chain(args));
    let flags = |cli: Cli| match cli.command {
        Command::Session {
            command:
                Flush {
                    enqueue,
                    spawn,
                    drain,
                    status,
                    config,
                    compact,
                },
        } => (enqueue, spawn, drain, status, config, compact),
        other => panic!("应解析为 Session(Flush)，实际 {other:?}"),
    };
    assert_eq!(
        flags(parse(&[]).unwrap()),
        (false, false, false, false, None, false),
        "不带开关 = 看状态"
    );
    assert_eq!(
        flags(parse(&["--spawn", "--config", "/x/lt.toml"]).unwrap()),
        (false, true, false, false, Some("/x/lt.toml".into()), false)
    );
    assert_eq!(
        flags(parse(&["--enqueue", "--compact"]).unwrap()),
        (true, false, false, false, None, true),
        "--compact 与 --enqueue 连用合法"
    );
    for bad in [
        &["--enqueue", "--drain"][..],
        &["--spawn", "--drain"][..],
        &["--enqueue", "--status"][..],
        &["--status", "--config", "/x/lt.toml"][..],
        &["--enqueue", "--config", "/x/lt.toml"][..],
        &["--compact"][..],
        &["--spawn", "--compact"][..],
        &["--drain", "--compact"][..],
    ] {
        assert!(parse(bad).is_err(), "{bad:?} 应当互斥");
    }
}

/// `memory pin / unpin / pinned` 的参数形状：id 是位置参数；pinned 的
/// 三个数值旗标有缺省（50 条 / 6000 字符），`--usage` 是开关。
#[test]
fn memory_pin_unpin_pinned_args() {
    use MemoryCommand::{Pin, Pinned, Unpin};
    let parse = |a: &[&str]| Cli::try_parse_from(a).unwrap();
    match parse(&["lingtai", "memory", "pin", "01A", "--config", "/x/lt.toml"]) {
        Cli {
            command: Command::Memory { command: Pin(args) },
            ..
        } => {
            assert_eq!(args.id, "01A");
            assert_eq!(args.config, Some(std::path::PathBuf::from("/x/lt.toml")));
        }
        other => panic!("应解析为 Memory(Pin)，实际 {other:?}"),
    }
    assert!(matches!(
        parse(&["lingtai", "memory", "unpin", "01B"]),
        Cli {
            command: Command::Memory { command: Unpin(_) },
            ..
        }
    ));
    let pinned = |a: &[&str]| {
        let cli = Cli::try_parse_from(["lingtai", "memory", "pinned"].iter().chain(a)).unwrap();
        match cli {
            Cli {
                command:
                    Command::Memory {
                        command: Pinned(args),
                    },
                ..
            } => args,
            other => panic!("应解析为 Memory(Pinned)，实际 {other:?}"),
        }
    };
    let args = pinned(&[]);
    assert_eq!((args.limit, args.max_chars, args.usage), (50, 6000, false));
    let args = pinned(&[
        "--scope",
        "u1",
        "--limit",
        "5",
        "--max-chars",
        "0",
        "--usage",
    ]);
    assert_eq!(args.scope.as_deref(), Some("u1"));
    assert_eq!((args.limit, args.max_chars, args.usage), (5, 0, true));
    assert!(
        Cli::try_parse_from(["lingtai", "memory", "pin"]).is_err(),
        "缺 id 应报错"
    );
}

/// `memory profile --exclude-pinned` 是开关，缺省关。
#[test]
fn memory_profile_exclude_pinned_flag() {
    let parse = |a: &[&str]| match Cli::try_parse_from(a).unwrap() {
        Cli {
            command:
                Command::Memory {
                    command: MemoryCommand::Profile(args),
                },
            ..
        } => args,
        other => panic!("应解析为 Memory(Profile)，实际 {other:?}"),
    };
    assert!(!parse(&["lingtai", "memory", "profile"]).exclude_pinned);
    assert!(parse(&["lingtai", "memory", "profile", "--exclude-pinned"]).exclude_pinned);
}
