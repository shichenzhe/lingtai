//! M97 CLI `--lang`/`LT_LANG` 命令级断言（进程级隔离——init_lang 的全局
//! OnceLock 不受单测并行污染；沿 bin_e2e.rs 的 CARGO_BIN_EXE spawn 形态）。
//!
//! 命令断言面：`doctor`（表格 + 鉴权/后端行 + 详情插值——键化最厚的一
//! 面）与 `config set`（简单插值行）。缺省断言 zh 现状文案（零漂移），
//! `LT_LANG=en` / `--lang en` 断英译，flag 优先于 env。
//!
//! 缺省语言的事实修正（相对 spec §1「CLI 纯英文」记载）：CLI 现状 prose
//! 以中文为主 → **zh = 现状逐字、缺省 zh**（零漂移铁则），en 为新译。
//! 见 src/cli/i18n.rs 模块头注释。

use std::process::Command;

/// doctor 的服务端地址指向一个先占后释的随机端口（无人监听——连接即拒，
/// 不挂起；输出确定：两项 FAIL + 后端/鉴权显示行）。
fn dead_port_url() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    format!("http://127.0.0.1:{port}")
}

fn run_doctor(lang_flag: Option<&str>, lang_env: Option<&str>) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_lingtai"));
    if let Some(f) = lang_flag {
        cmd.args(["--lang", f]);
    }
    if let Some(e) = lang_env {
        cmd.env("LT_LANG", e);
    } else {
        cmd.env_remove("LT_LANG");
    }
    let out = cmd
        .env("LINGTAI_URL", dead_port_url())
        .arg("doctor")
        .output()
        .expect("spawn lingtai doctor");
    // 不可达服务端 → 任一 FAIL → 退出码 1（既有语义）；表格仍在 stdout
    assert!(!out.status.success(), "dead port 应 FAIL 退出");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// 缺省：zh 现状文案逐字（零漂移——表头/后端行/鉴权行均为现状中文）。
#[test]
fn doctor_default_lang_is_zh_status_quo() {
    let out = run_doctor(None, None);
    assert!(out.contains("检查项"), "缺省表头应中文（现状）：{out}");
    assert!(out.contains("存储后端: 未知（服务端未上报）"), "{out}");
    assert!(out.contains("鉴权: 未知（REST 探测未获得响应）"), "{out}");
    assert!(out.contains("无法访问: "), "详情应现状中文：{out}");
    assert!(!out.contains("Storage backend"), "{out}");
}

/// `LT_LANG=en`：英译面（表头/后端行/鉴权行/详情）。
#[test]
fn doctor_env_en_renders_english() {
    let out = run_doctor(None, Some("en"));
    assert!(out.contains("Check"), "en 表头：{out}");
    assert!(out.contains("Storage backend: unknown"), "{out}");
    assert!(
        out.contains("Auth: unknown (REST probe got no response)"),
        "{out}"
    );
    assert!(out.contains("unreachable: "), "en 详情：{out}");
    assert!(!out.contains("检查项"), "en 不得残留中文表头：{out}");
}

/// `--lang en` flag 与 env 同效；且 flag 优先于 env（en flag 压过 zh env）。
#[test]
fn doctor_flag_wins_over_env() {
    let out = run_doctor(Some("en"), Some("zh"));
    assert!(out.contains("Storage backend"), "flag=en 应英文：{out}");
    assert!(!out.contains("存储后端"), "flag 优先于 env：{out}");

    let out = run_doctor(Some("zh"), Some("en"));
    assert!(out.contains("存储后端"), "flag=zh 应中文：{out}");
    assert!(
        !out.contains("Storage backend"),
        "flag=zh 压过 env=en：{out}"
    );
}

/// `LT_LANG` 未知值静默回落缺省 zh（不报错）。
#[test]
fn doctor_bogus_env_falls_back_zh() {
    let out = run_doctor(None, Some("fr"));
    assert!(out.contains("检查项"), "未知值回落 zh：{out}");
}

/// config set：缺省中文确认行 / LT_LANG=en 英文（--config 指 tempdir，
/// 绝不动 ~/.lingtai）。
#[test]
fn config_set_confirms_in_both_langs() {
    let run = |lang_env: Option<&str>| -> String {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("c.toml");
        // set 需配置文件已存在（load 面语义）——先 init 再 set
        let init = Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(["config", "--config"])
            .arg(&cfg)
            .args(["init"])
            .output()
            .expect("spawn lingtai config init");
        assert!(init.status.success());
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lingtai"));
        match lang_env {
            Some(v) => cmd.env("LT_LANG", v),
            None => cmd.env_remove("LT_LANG"),
        };
        let out = cmd
            .args(["config", "--config"])
            .arg(cfg.to_str().unwrap())
            .args(["set", "server_url", "http://127.0.0.1:8420"])
            .output()
            .expect("spawn lingtai config set");
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert_eq!(
        run(None),
        "已设置 client.server_url = http://127.0.0.1:8420\n"
    );
    assert_eq!(
        run(Some("en")),
        "Set client.server_url = http://127.0.0.1:8420\n"
    );
}

/// `config set auth_token`：回显脱敏（尾 4 位可见，与 config show 同源）、
/// 终端不见明文；落盘仍是全值（否则凭据失效）。中英两臂。
#[test]
fn config_set_auth_token_echo_is_masked() {
    let run = |lang_env: Option<&str>| -> (String, String) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("c.toml");
        let init = Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(["config", "--config"])
            .arg(&cfg)
            .args(["init"])
            .output()
            .expect("spawn lingtai config init");
        assert!(init.status.success());
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lingtai"));
        match lang_env {
            Some(v) => cmd.env("LT_LANG", v),
            None => cmd.env_remove("LT_LANG"),
        };
        let out = cmd
            .args(["config", "--config"])
            .arg(cfg.to_str().unwrap())
            .args(["set", "auth_token", "tok-e2e-secret-9876"])
            .output()
            .expect("spawn lingtai config set auth_token");
        assert!(out.status.success());
        // stdout + stderr 合并：凭据不得经任何一条输出流回终端
        let mut shown = String::from_utf8_lossy(&out.stdout).into_owned();
        shown.push_str(&String::from_utf8_lossy(&out.stderr));
        let file = std::fs::read_to_string(&cfg).expect("配置文件已落盘");
        (shown, file)
    };
    for (lang, want) in [
        (None, "已设置 client.auth_token = ****9876\n"),
        (Some("en"), "Set client.auth_token = ****9876\n"),
    ] {
        let (shown, file) = run(lang);
        assert_eq!(shown, want, "回显脱敏：{lang:?}");
        assert!(
            !shown.contains("tok-e2e-secret-9876"),
            "终端不得出现明文凭据"
        );
        assert!(
            file.contains("auth_token = \"tok-e2e-secret-9876\""),
            "落盘仍是全值：{file}"
        );
    }
}

/// 会话待发队列里有积压或失败记录时，doctor 在表格后追加一行提示（两语）
/// ——投递进程的输出不进任何日志，这是失败记录唯一露面的地方。
#[test]
fn doctor_reports_the_session_outbox_backlog() {
    let home = tempfile::tempdir().unwrap();
    let spool = home.path().join(".lingtai/spool");
    std::fs::create_dir_all(spool.join("pending")).unwrap();
    std::fs::create_dir_all(spool.join("failed")).unwrap();
    let gone = home.path().join("gone.jsonl");
    let pending = serde_json::json!({
        "transcript_path": gone,
        "session_id": "s1",
        "project": "p",
        "enqueued_at": "2026-12-13T01:00:00Z",
    });
    let failed = serde_json::json!({
        "transcript_path": home.path().join("gone2.jsonl"),
        "session_id": "s2",
        "project": "p",
        "enqueued_at": "2026-12-13T02:00:00Z",
        "failed_reason": "source_missing",
        "failed_at": "2026-12-13T02:05:00Z",
    });
    std::fs::write(spool.join("pending/a.json"), pending.to_string()).unwrap();
    std::fs::write(spool.join("failed/b.json"), failed.to_string()).unwrap();
    let run = |lang: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(["--lang", lang, "doctor"])
            .env("HOME", home.path())
            .env("LINGTAI_URL", dead_port_url())
            .env_remove("LT_LANG")
            .output()
            .expect("spawn lingtai doctor");
        assert!(!out.status.success(), "死端口照旧 FAIL 退出");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let zh = run("zh");
    assert!(
        zh.contains("1 条待发") && zh.contains("1 条投递失败") && zh.contains("session flush"),
        "{zh}"
    );
    let en = run("en");
    assert!(
        en.contains("1 pending") && en.contains("1 failed deliveries"),
        "{en}"
    );
    // 队列清空之后不再提示
    std::fs::remove_file(spool.join("pending/a.json")).unwrap();
    std::fs::remove_file(spool.join("failed/b.json")).unwrap();
    assert!(!run("zh").contains("条待发"));
}

/// 已装的 hook 脚本与内嵌版本不一致时，doctor 在表格后追加一行提示（两语；
/// 不参与 FAIL 判定——连通性失败照旧退出码 1）。
#[test]
fn doctor_reports_installed_hook_scripts_that_differ() {
    let home = tempfile::tempdir().unwrap();
    let hooks = home.path().join(".lingtai/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(
        hooks.join("session-end.sh"),
        "#!/usr/bin/env bash\necho old\n",
    )
    .unwrap();
    let run = |lang: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_lingtai"))
            .args(["--lang", lang, "doctor"])
            .env("HOME", home.path())
            .env("LINGTAI_URL", dead_port_url())
            .env_remove("LT_LANG")
            .output()
            .expect("spawn lingtai doctor");
        assert!(!out.status.success(), "死端口照旧 FAIL 退出");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let zh = run("zh");
    assert!(
        zh.contains("session-end.sh")
            && zh.contains("与当前版本不一致")
            && zh.contains("lingtai install claude-code"),
        "{zh}"
    );
    let en = run("en");
    assert!(
        en.contains("session-end.sh")
            && en.contains("differs from this version")
            && en.contains("lingtai install claude-code"),
        "{en}"
    );
}
