# 奥卡姆批 D′ 实施计划：install 缺省直连 /mcp，stdio 网关降 --gateway 可选

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `lingtai install <target>` 缺省写直连 serve `/mcp` 的客户端远程条目（五家各自的形态；令牌在场时按各家语法写 `LINGTAI_TOKEN` 环境变量引用、不写值；Gemini 裸 `httpUrl` 条目），`--gateway` 旗保持 stdio 网关条目逐字节同现状；文档两语随动把网关形态降为可选。

**Architecture:** 安装面单点改动——`InstallMode` 注入（`execute` 经 `resolve_client` 构造直连形态，`run` 透传五个 `install_<target>`）：Gateway 臂走现行代码路径，Direct 臂新增条目构造。uninstall / `lingtai local` / hooks / 服务端零改动。文档六板块两语 + 模板用替换表驱动（每条旧串恰一处）。

**Tech Stack:** Rust（clap derive、serde_json、TOML 文本段操作）、双语 YAML locales（rust-i18n `_version: 2`）、markdown 双语文档。

**Spec:** `docs/specs/2026-12-15-occam-dp-local-optional.md`（条目形态表 §3.1、文案 §3.3、裁定 R-DP-1…5 以 spec 为准；行号对批 G 尖端 `1b9fa8a3`）。

## Global Constraints

- 工作树 `/private/tmp/lt-occam2-wt`（分支 `occam-dp-local-optional`）；构建缓存 `CARGO_TARGET_DIR=/private/tmp/lt-occam2-target`，跑 cargo 前先 `export CARGO_INCREMENTAL=0`。
- 环境前缀（每条 shell 命令）：`export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"`。
- 实现者不提交——完成与验证结论写报告文件，提交由控制者审后做；git 一律 `git -C /private/tmp/lt-occam2-wt`。
- 代码注释中文、rustdoc ≤ 3 行、不写里程碑编号与流程词汇；生产文件 < 2000 行。
- Gateway 臂逐字节保持现行 stdio 条目与输出（zh 缺省路径字节级零漂移——cli.yml 文件头的字典面保证）；Direct 臂条目形态按 spec §3.1 表逐字。
- 不动：uninstall、`lingtai local` 命令、hooks 三脚本、settings.json hooks 段、CLAUDE.md 记忆规范段、服务端代码、`[client]` 配置键集。
- 用户可见文案双语：新 locales 键必须 zh/en 并列（`i18n.rs:97` 键集守卫自动覆盖）。

---

### Task 1: install 直连条目 + `--gateway` 旗（代码与单测）

**Files:**

- Modify: `crates/lingtai-cli/src/cli/args.rs:196-200`（`InstallArgs` 加旗）
- Modify: `crates/lingtai-cli/src/main.rs:58`（分发透传）
- Modify: `crates/lingtai-cli/src/cli/commands/install.rs`（`InstallMode` + `direct_url` + `hint_key` + `execute`/`run` 改形 + 五个 `install_<target>` 加 mode 参数）
- Modify: `crates/lingtai-cli/locales/cli.yml:164-175`（三键改 `%{detail}` 占位 + config_hint 后插两新键）
- Test: `crates/lingtai-cli/src/cli/commands/install_tests.rs`（既有 47 用例调用点机械改 + 末尾追加 13 个新用例）

**Interfaces:**

- Produces（本任务内自洽，无跨任务消费）:
  - `pub(crate) enum InstallMode { Direct { url: String, with_token: bool }, Gateway }`（install.rs，`detail(&self, gateway_note: &str) -> String` 私有方法）
  - `pub(crate) fn direct_url(server_url: &str) -> String`
  - `fn hint_key(target: InstallTarget, mode: &InstallMode) -> Option<&'static str>`（私有）
  - `pub fn execute(target: InstallTarget, uninstall: bool, gateway: bool) -> Result<()>`
  - `pub(crate) fn run(home: &Path, exe_path: &Path, target: InstallTarget, uninstall: bool, mode: &InstallMode) -> Result<()>`（uninstall 分支不读 mode，占位传 `&InstallMode::Gateway`）
  - 五个 `install_<target>` 签名统一 `(home: &Path, exe_path: &Path, mode: &InstallMode)`；`uninstall_<target>` 不变

- [ ] **Step 1: 写失败的新测试**

在 `install_tests.rs` 末尾（`run_uninstall_removes_all_targets` 用例与其收尾断言之后、文件尾）追加以下整块（`use super::*;` 已覆盖 `InstallMode` / `InstallTarget` / 五函数 / `hint_key` / `direct_url`——同模块子文件）：

```rust

// ---- 直连形态（缺省）：条目构造、URL 拼接与条件提示 ----

const DIRECT_URL: &str = "http://127.0.0.1:8420/mcp";

fn direct(with_token: bool) -> InstallMode {
    InstallMode::Direct { url: DIRECT_URL.to_string(), with_token }
}

#[test]
fn codex_install_direct_writes_url_section_without_token() {
    let (_d, home) = td();
    install_codex(&home, Path::new(EXE), &direct(false)).unwrap();
    let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(text.contains(
        "[mcp_servers.lingtai]\nurl = \"http://127.0.0.1:8420/mcp\"\n"
    ));
    assert!(!text.contains("command"), "直连段不带 stdio command: {text}");
    assert!(!text.contains("bearer_token_env_var"), "无令牌不写凭证键: {text}");
}

#[test]
fn codex_install_direct_with_token_writes_env_var_ref_not_value() {
    let (_d, home) = td();
    install_codex(&home, Path::new(EXE), &direct(true)).unwrap();
    let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(text.contains("url = \"http://127.0.0.1:8420/mcp\"\n"));
    assert!(text.contains("bearer_token_env_var = \"LINGTAI_TOKEN\"\n"));
    // 引用的是环境变量名，条目里没有任何令牌值
    assert!(!text.contains("secret"), "不得写入令牌值: {text}");
}

#[test]
fn codex_install_direct_replaces_existing_stdio_section() {
    let (_d, home) = td();
    let p = home.join(".codex/config.toml");
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(
        &p,
        "[mcp_servers.lingtai]\ncommand = \"/old/lingtai\"\nargs = [\"local\"]\n",
    )
    .unwrap();
    install_codex(&home, Path::new(EXE), &direct(false)).unwrap();
    let text = fs::read_to_string(&p).unwrap();
    assert!(!text.contains("command"), "旧 stdio 段被整体替换: {text}");
    assert!(text.contains("url = \"http://127.0.0.1:8420/mcp\""));
    assert!(text.matches("[mcp_servers.lingtai]").count() == 1);
}

#[test]
fn cursor_install_direct_writes_http_entry_with_env_ref() {
    let (_d, home) = td();
    install_cursor(&home, Path::new(EXE), &direct(true)).unwrap();
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".cursor/mcp.json")).unwrap(),
    )
    .unwrap();
    let e = &v["mcpServers"]["lingtai"];
    assert_eq!(e["url"], "http://127.0.0.1:8420/mcp");
    assert_eq!(e["headers"]["Authorization"], "Bearer ${env:LINGTAI_TOKEN}");
    assert!(e.get("command").is_none(), "直连条目不带 stdio command");
}

#[test]
fn cursor_install_direct_without_token_is_bare_entry() {
    let (_d, home) = td();
    install_cursor(&home, Path::new(EXE), &direct(false)).unwrap();
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".cursor/mcp.json")).unwrap(),
    )
    .unwrap();
    let e = &v["mcpServers"]["lingtai"];
    assert_eq!(e["url"], "http://127.0.0.1:8420/mcp");
    assert!(e.get("headers").is_none());
}

#[test]
fn gemini_install_direct_writes_httpurl_even_with_token() {
    let (_d, home) = td();
    install_gemini_cli(&home, Path::new(EXE), &direct(true)).unwrap();
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".gemini/settings.json")).unwrap(),
    )
    .unwrap();
    let e = &v["mcpServers"]["lingtai"];
    assert_eq!(e["httpUrl"], "http://127.0.0.1:8420/mcp");
    // Gemini headers 不展开环境变量：有令牌也写裸条目（提示行走 OAuth）
    assert!(e.get("headers").is_none(), "Gemini 远程条目不带凭证头");
    assert!(e.get("command").is_none());
}

#[test]
fn opencode_install_direct_writes_remote_entry() {
    let (_d, home) = td();
    install_opencode(&home, Path::new(EXE), &direct(false)).unwrap();
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap(),
    )
    .unwrap();
    let e = &v["mcp"]["servers"]["lingtai"];
    assert_eq!(e["type"], "remote");
    assert_eq!(e["url"], "http://127.0.0.1:8420/mcp");
    assert!(e.get("headers").is_none());
}

#[test]
fn opencode_install_direct_with_token_sets_oauth_false_and_env_header() {
    let (_d, home) = td();
    install_opencode(&home, Path::new(EXE), &direct(true)).unwrap();
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap(),
    )
    .unwrap();
    let e = &v["mcp"]["servers"]["lingtai"];
    assert_eq!(e["type"], "remote");
    assert_eq!(e["oauth"], false);
    assert_eq!(e["headers"]["Authorization"], "Bearer {env:LINGTAI_TOKEN}");
}

#[test]
fn claude_code_install_direct_writes_http_entry_and_full_assets() {
    let (_d, home) = td();
    install_claude_code(&home, Path::new(EXE), &direct(true)).unwrap();
    let v: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".claude.json")).unwrap(),
    )
    .unwrap();
    let e = &v["mcpServers"]["lingtai"];
    assert_eq!(e["type"], "http");
    assert_eq!(e["url"], "http://127.0.0.1:8420/mcp");
    assert_eq!(e["headers"]["Authorization"], "Bearer ${LINGTAI_TOKEN}");
    // 直连只换 MCP 条目：hooks 三件照常落盘
    assert!(home.join(".lingtai/hooks/session-start.sh").exists());
    assert!(home.join(".claude/settings.json").exists());
    assert!(home.join(".claude/CLAUDE.md").exists());
}

#[test]
fn codex_install_direct_is_idempotent() {
    let (_d, home) = td();
    install_codex(&home, Path::new(EXE), &direct(true)).unwrap();
    install_codex(&home, Path::new(EXE), &direct(true)).unwrap();
    let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
    assert!(text.matches("[mcp_servers.lingtai]").count() == 1);
    assert!(text.matches("bearer_token_env_var").count() == 1);
}

#[test]
fn direct_url_appends_mcp_after_trimming_trailing_slash() {
    assert_eq!(direct_url("http://127.0.0.1:8420"), "http://127.0.0.1:8420/mcp");
    assert_eq!(direct_url("http://127.0.0.1:8420/"), "http://127.0.0.1:8420/mcp");
    assert_eq!(direct_url("http://h/"), "http://h/mcp");
}

#[test]
fn hint_key_distinguishes_gemini_oauth_from_env_visibility() {
    let d_t = direct(true);
    let d_n = direct(false);
    assert_eq!(hint_key(InstallTarget::Codex, &InstallMode::Gateway), None);
    assert_eq!(hint_key(InstallTarget::Codex, &d_n), None);
    assert_eq!(hint_key(InstallTarget::Codex, &d_t), Some("install.auth_hint"));
    assert_eq!(
        hint_key(InstallTarget::GeminiCli, &d_t),
        Some("install.oauth_hint")
    );
    assert_eq!(
        hint_key(InstallTarget::ClaudeCode, &d_t),
        Some("install.auth_hint")
    );
}
```

- [ ] **Step 2: 跑测试确认失败形态**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt && cargo test -p lingtai-cli --lib install
```

预期：编译失败（`InstallMode` / `direct_url` / `hint_key` 未定义、五函数参数不匹配）——这就是本步的「红」；不需要跑到断言层。

- [ ] **Step 3: 实现安装面**

三处编辑，全部落在 `crates/lingtai-cli`：

**3a. `src/cli/args.rs`**——`InstallArgs`（:196-200）加第三字段：

```rust
pub struct InstallArgs {
    /// 目标客户端（claude-code 全套 / codex / cursor / gemini-cli / opencode）
    #[arg(value_enum)]
    pub target: InstallTarget,
    /// 写 stdio 网关条目（lingtai local）；缺省写直连 serve /mcp 的远程条目
    #[arg(long)]
    pub gateway: bool,
}
```

**3b. `src/main.rs:58`**——分发臂改为透传（rustfmt 预折行）：

```rust
        Command::Install(InstallArgs { target, gateway }) => {
            cli::commands::install::execute(target, false, gateway)?
        }
```

**3c. `src/cli/commands/install.rs`**——五块编辑：

（i）`execute`（:19-26 区域）整函数替换，紧随其后新增两个条目与两个辅助：

```rust
/// CLI 入口薄壳：解析真实用户主目录与当前可执行文件路径后调编排内核
/// （home/exe 注入，编排逻辑可测）；install 且非 `--gateway` 时解析客户端
/// 配置构造直连形态（uninstall 不读配置，形态参数仅占位）。
pub fn execute(target: InstallTarget, uninstall: bool, gateway: bool) -> Result<()> {
    let home = dirs::home_dir().context("无法获取用户主目录")?;
    let exe = std::env::current_exe().context("无法定位 lingtai 可执行文件")?;
    let mode = if uninstall || gateway {
        InstallMode::Gateway
    } else {
        let client = crate::config::settings::resolve_client(None)?;
        InstallMode::Direct {
            url: direct_url(&client.server_url),
            with_token: !client.auth_token.trim().is_empty(),
        }
    };
    run(&home, &exe, target, uninstall, &mode)
}

/// 直连端点：server_url 去尾部 `/` 后拼 `/mcp`。
pub(crate) fn direct_url(server_url: &str) -> String {
    format!("{}/mcp", server_url.trim_end_matches('/'))
}

/// install 写入形态：直连条目（url 已带 `/mcp` 后缀；with_token 决定写
/// 不写凭证的环境变量引用——写引用不写值；Gemini 远程条目无此面恒裸）
/// 或 stdio 网关条目（`--gateway`，逐字节同旧缺省）。
pub(crate) enum InstallMode {
    Direct { url: String, with_token: bool },
    Gateway,
}

impl InstallMode {
    /// 动作行括注：直连带端点地址；网关带各键现行 stdio 字样（zh 缺省
    /// 路径字节级零漂移——mcp_oc 的现行字样与另两键不同，经参传入）。
    fn detail(&self, gateway_note: &str) -> String {
        match self {
            InstallMode::Direct { url, .. } => format!("直连 {url}"),
            InstallMode::Gateway => gateway_note.to_string(),
        }
    }
}

/// 直连且有令牌时的条件提示键：四家提示环境变量可见性，Gemini 提示
/// 内建 OAuth（其远程条目不展开 headers 里的环境变量）。
fn hint_key(target: InstallTarget, mode: &InstallMode) -> Option<&'static str> {
    match mode {
        InstallMode::Gateway => None,
        InstallMode::Direct { with_token: false, .. } => None,
        InstallMode::Direct { with_token: true, .. } => Some(match target {
            InstallTarget::GeminiCli => "install.oauth_hint",
            _ => "install.auth_hint",
        }),
    }
}
```

（ii）`run`（:31-73 区域）两处编辑——签名与 install 分发臂加 `mode`，尾部提示块加条件行：

```rust
pub(crate) fn run(
    home: &Path,
    exe_path: &Path,
    target: InstallTarget,
    uninstall: bool,
    mode: &InstallMode,
) -> Result<()> {
```

分发臂（install 五行）逐行改为 `install_claude_code(home, exe_path, mode)?` 形态（uninstall 五行不动）；尾部：

```rust
    if !uninstall {
        println!("{}", ct("install.next"));
        println!("{}", ct("install.restart_hint"));
        println!("{}", ct("install.config_hint"));
        if let Some(k) = hint_key(target, mode) {
            println!("{}", ct(k));
        }
    }
    Ok(())
```

（iii）五个 `install_<target>` 的条目构造与动作行——每函数签名加 `mode: &InstallMode`，条目构造改 match，动作行 ctf 加 `detail` 插值。逐函数：

`install_codex`（:264）——`section` 构造改：

```rust
    let section = match mode {
        InstallMode::Gateway => format!(
            "{}\ncommand = \"{}\"\nargs = [\"local\"]\n",
            CODEX_SECTION_HEADER,
            toml_escape_basic(&exe_path.display().to_string())
        ),
        InstallMode::Direct { url, with_token: false } => format!(
            "{}\nurl = \"{}\"\n",
            CODEX_SECTION_HEADER,
            toml_escape_basic(url)
        ),
        InstallMode::Direct { url, .. } => format!(
            "{}\nurl = \"{}\"\nbearer_token_env_var = \"LINGTAI_TOKEN\"\n",
            CODEX_SECTION_HEADER,
            toml_escape_basic(url)
        ),
    };
```

段替换 / 追加 / 空行收敛逻辑（`toml_section_span` 分支体）不动；返回值改：

```rust
    Ok(vec![ctf(
        "install.line.mcp_toml",
        &[
            ("path", &path.display().to_string()),
            ("detail", &mode.detail("stdio: lingtai local")),
        ],
    )])
```

`install_cursor`（:310）——条目改：

```rust
    v["mcpServers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "command": exe_path.display().to_string(),
            "args": ["local"],
        }),
        InstallMode::Direct { url, with_token: true } => serde_json::json!({
            "url": url,
            "headers": {"Authorization": "Bearer ${env:LINGTAI_TOKEN}"},
        }),
        InstallMode::Direct { url, .. } => serde_json::json!({
            "url": url,
        }),
    };
```

返回值 ctf 的键仍是 `install.line.mcp_json`、插值加 `("detail", &mode.detail("stdio: lingtai local"))`。

`install_gemini_cli`（:327）——同 cursor 的签名改法，条目改：

```rust
    v["mcpServers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "command": exe_path.display().to_string(),
            "args": ["local"],
        }),
        InstallMode::Direct { url, .. } => serde_json::json!({
            "httpUrl": url,
        }),
    };
```

（直连恒裸条目——headers 无环境变量展开，令牌在场性由 `hint_key` 的 OAuth 提示覆盖。）返回值 ctf 同 cursor。

`install_opencode`（:347）——条目改：

```rust
    v["mcp"]["servers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "type": "local",
            "command": [exe_path.display().to_string(), "local"],
        }),
        InstallMode::Direct { url, with_token: true } => serde_json::json!({
            "type": "remote",
            "url": url,
            "oauth": false,
            "headers": {"Authorization": "Bearer {env:LINGTAI_TOKEN}"},
        }),
        InstallMode::Direct { url, .. } => serde_json::json!({
            "type": "remote",
            "url": url,
        }),
    };
```

返回值 ctf 的键 `install.line.mcp_oc`、插值 `("detail", &mode.detail("local: lingtai local"))`（mcp_oc 现行字样与另两键不同）。

`install_claude_code`（:589）——`:617-620` 的条目赋值改：

```rust
    cj["mcpServers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "command": exe_path.display().to_string(),
            "args": ["local"],
        }),
        InstallMode::Direct { url, with_token: true } => serde_json::json!({
            "type": "http",
            "url": url,
            "headers": {"Authorization": "Bearer ${LINGTAI_TOKEN}"},
        }),
        InstallMode::Direct { url, .. } => serde_json::json!({
            "type": "http",
            "url": url,
        }),
    };
```

hooks 三脚本 / settings.json 三段 / CLAUDE.md 记忆规范段全不动；`install.line.mcp_json` 的 ctf 加 `("detail", &mode.detail("stdio: lingtai local"))`。函数内其余 `install.line.*` 的 ctf（hooks_scripts / hooks_cfg / memspec）不动。

**3d. `locales/cli.yml`**——两处编辑：

三键改 `%{detail}` 占位（:167-175 区域，键名与 `✓` 前缀不变）：

```yaml
install.line.mcp_toml:
  zh: '  ✓ MCP 注册 → %{path} ([mcp_servers.lingtai], %{detail})'
  en: '  ✓ MCP registered → %{path} ([mcp_servers.lingtai], %{detail})'
install.line.mcp_json:
  zh: '  ✓ MCP 注册 → %{path} (mcpServers.lingtai, %{detail})'
  en: '  ✓ MCP registered → %{path} (mcpServers.lingtai, %{detail})'
install.line.mcp_oc:
  zh: '  ✓ MCP 注册 → %{path} (mcp.servers.lingtai, %{detail})'
  en: '  ✓ MCP registered → %{path} (mcp.servers.lingtai, %{detail})'
```

`install.config_hint` 块（:164-166）与 `install.line.mcp_toml`（:167）之间插两新键：

```yaml
install.auth_hint:
  zh: '  ⚠ 鉴权头是 LINGTAI_TOKEN 的环境变量引用——请确保该变量在客户端会话环境可见（如 shell profile 中 export）'
  en: '  ⚠ The auth header references the env var LINGTAI_TOKEN — make sure it is visible in the client session environment (e.g. export it in your shell profile)'
install.oauth_hint:
  zh: '  ⚠ 该客户端的远程条目不支持在 headers 里引用环境变量——已解析到令牌但未写入：走客户端内建 OAuth 授权，或手动加静态 Authorization 头'
  en: '  ⚠ Remote entries of this client do not expand env vars in headers — a token was resolved but not written: use its built-in OAuth flow, or add a static Authorization header by hand'
```

- [ ] **Step 4: 既有用例调用点机械改**

`install_tests.rs` 既有 47 用例中所有直接调用改调用点（预期断言一律不动）：

- `install_codex(&home, Path::new(EXE))` 等五函数全部直接调用点 → 尾加 `, &InstallMode::Gateway`
- `run(&home, Path::new(EXE), <target>, false)` / `…, true)` 全部调用点 → 尾加 `, &InstallMode::Gateway`（签名已变，编译器把漏改处全数报出——以编译零错为准，不点数）

Gateway 臂行为与现状逐字节相同，故既有断言全部原样通过——这是「`--gateway` 保现状」的测试面证据。

- [ ] **Step 5: 全量验证本任务**

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-cli --lib install 2>&1 | tail -5
cargo test -p lingtai-cli --lib i18n 2>&1 | tail -3
cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
cargo fmt --all -- --check && echo FMT_OK
```

预期：install 60 / i18n 全绿（47 既有 + 13 新）、clippy 零告警、fmt 干净。locale 键集守卫（i18n.rs:97）自动核两新键的 zh/en 并列，无需改守卫。

---

### Task 2: 文档六板块两语 + 模板随动（替换表驱动）

**Files:**

- Modify: `docs/integrations.md` / `docs/integrations.zh-CN.md`（§2.1 形态序、§2.2 写入形态与矩阵行、§3.2 模板行、集群句）
- Modify: `integrations/claude-code/settings.example.json`（mcpServers 块改直连形态）
- Modify: `docs/deployment.md` / `docs/deployment.zh-CN.md`（§2 第 2 步、团队流程行、升级须知新条、集群零变化行、§7.2 引言）
- Modify: `docs/architecture.md` / `docs/architecture.zh-CN.md`（L3 描述、§4.1 组件表本地网关行）
- Modify: `docs/api.md` / `docs/api.zh-CN.md`（CLI 章 `--config` 句、`local` 行、`install` 行、install 展开段）
- Modify: `docs/configuration.md` / `docs/configuration.zh-CN.md`（`client.gateway_bind` 行）
- Modify: `README.md` / `README.zh-CN.md`（接入形态句）

**Interfaces:** 无代码接口；本任务消费 Task 1 的行为语义（缺省直连、`--gateway`、环境变量引用、Gemini 裸条目、两提示键）。

**执行方式**：控制者把下表写进 `/tmp/lt-occam-dp-ctrl/docs_data.py`（`(文件, 旧串, 新串)` 三元组表 + check/apply 执行器，check 模式断言每条旧串在目标文件恰一处）；实现者先跑 check 全 0、再跑 apply、然后按下表核对 git diff。表外一字不动（第 37 条是「不动」的防误改说明，不进数据表；模板整文件重写在 Step 3 单独做——故数据表 36 条；任务审查回合追补第 39–42 条后共 40 条）。

- [ ] **Step 1: 替换表 check（旧串恰一处，36 条全过；审查补条后 40 条）**
- [ ] **Step 2: apply + git diff 逐条核对（只允许表内差异）**
- [ ] **Step 3: `settings.example.json` 整文件重写（见第 38 条）+ `node --check` 不适用（JSON 用 `/usr/bin/python3 -I -m json.tool` 验合法）**

**替换表**（每条给旧串（完整行或行内唯一子串）→ 新串）：

1. `docs/integrations.md`——§2.1 引言行 + 两条形态（连续三行整块换，形态对调并改写）：

旧：
```text
Two forms cover every MCP client — pick whichever matches the client's config shape:

- **stdio gateway form**: register an `mcpServers.lingtai` entry (JSON-shaped client config) or an `[mcp_servers.lingtai]` section (TOML-shaped) whose launch command is `lingtai local` — the per-machine stdio MCP gateway (default `127.0.0.1:8421`) that forwards uniformly to serve. Credentials are read from `~/.lingtai/config.toml` / environment, so nothing credential-bearing sits in the client config.
- **http form**: point the client at the serve endpoint `http://<host>:8420/mcp` (streamable-http MCP). In multi-user mode a normal user's direct `/mcp` connection is authorized by that account's roles — the same ACL rows, team membership, and scope tiers as REST — so team/project libraries are read and written directly; the `lingtai local` gateway remains available for clients that need stdio ([architecture.md](architecture.md) §4.4).
```

新：
```text
Two forms cover every MCP client — the http form is what `lingtai install` writes by default; the stdio gateway form is the `--gateway` opt-in:

- **http form (default)**: point the client at the serve endpoint `http://<host>:8420/mcp` (streamable-http MCP) — each client's own remote-entry shape (five-target shapes in §2.2). In multi-user mode a normal user's direct `/mcp` connection is authorized by that account's roles — the same ACL rows, team membership, and scope tiers as REST — so team/project libraries are read and written directly ([architecture.md](architecture.md) §4.4).
- **stdio gateway form (optional)**: register an `mcpServers.lingtai` entry (JSON-shaped client config) or an `[mcp_servers.lingtai]` section (TOML-shaped) whose launch command is `lingtai local` — the per-machine stdio MCP gateway (default `127.0.0.1:8421`) that forwards uniformly to serve, for stdio-only clients or a local relay; `lingtai install --gateway` writes this form. Credentials are read from `~/.lingtai/config.toml` / environment, so nothing credential-bearing sits in the client config.
```

2. `docs/integrations.zh-CN.md`——同上对应块：

旧：
```text
两种形态覆盖一切 MCP 客户端——按客户端配置形态任选：

- **stdio 网关形态**：JSON 形客户端注册 `mcpServers.lingtai` 条目 / TOML 形客户端注册 `[mcp_servers.lingtai]` 段，启动命令为 `lingtai local`——每台机器的 stdio MCP 网关（缺省 `127.0.0.1:8421`），统一转发 serve。凭证由 `~/.lingtai/config.toml` / 环境变量读取，客户端配置里不含任何凭证。
- **http 形态**：指向 serve 端点 `http://<host>:8420/mcp`（streamable-http MCP）。多用户模式普通用户直连 `/mcp` 按该账号的角色授权——与 REST 面同一套 ACL 行、团队成员与库的档位，team/project 共享库可直接读写；需要 stdio 的客户端仍可用 `lingtai local` 网关（[architecture.zh-CN.md](architecture.zh-CN.md) §4.4）。
```

新：
```text
两种形态覆盖一切 MCP 客户端——`lingtai install` 缺省写 http 形态，stdio 网关形态是 `--gateway` 的显式选择：

- **http 形态（缺省）**：指向 serve 端点 `http://<host>:8420/mcp`（streamable-http MCP）——各客户端按自家远程条目形态写（五家形态见 §2.2）。多用户模式普通用户直连 `/mcp` 按该账号的角色授权——与 REST 面同一套 ACL 行、团队成员与库的档位，team/project 共享库可直接读写（[architecture.zh-CN.md](architecture.zh-CN.md) §4.4）。
- **stdio 网关形态（可选）**：JSON 形客户端注册 `mcpServers.lingtai` 条目 / TOML 形客户端注册 `[mcp_servers.lingtai]` 段，启动命令为 `lingtai local`——每台机器的 stdio MCP 网关（缺省 `127.0.0.1:8421`），统一转发 serve，面向只支持 stdio 的客户端或要本机中继的场景；`lingtai install --gateway` 写这一形态。凭证由 `~/.lingtai/config.toml` / 环境变量读取，客户端配置里不含任何凭证。
```

3. `docs/integrations.md`——集群句：

旧：`In a cluster deployment, the member-side `server_url` / `LINGTAI_URL` simply points at the nginx load-balancer address — the `lingtai local` gateway works unchanged (see the cluster topology in [deployment.md](deployment.md)).`
新：`In a cluster deployment, the member-side `server_url` / `LINGTAI_URL` simply points at the nginx load-balancer address — install-written direct entries carry it and the `lingtai local` gateway works unchanged (see the cluster topology in [deployment.md](deployment.md)).`

4. `docs/integrations.zh-CN.md`——集群句：

旧：`集群部署时，成员侧 `server_url` / `LINGTAI_URL` 指 nginx 负载均衡地址即可——`lingtai local` 网关照旧（见 [deployment.zh-CN.md](deployment.zh-CN.md) 集群形态）。`
新：`集群部署时，成员侧 `server_url` / `LINGTAI_URL` 指 nginx 负载均衡地址即可——直连条目带该地址，`lingtai local` 网关照旧（见 [deployment.zh-CN.md](deployment.zh-CN.md) 集群形态）。`

5. `docs/integrations.md`——§2.2 矩阵 OpenCode 行尾（行内子串）：

旧：``entry shaped `{"type": "local", "command": ["<exe>", "local"]}` (argv array) |``
新：``entry shaped `{"type": "remote", "url": "<serve>/mcp"}` (direct default) / `{"type": "local", "command": ["<exe>", "local"]}` with `--gateway` (argv array) |``

6. `docs/integrations.zh-CN.md`——§2.2 矩阵 OpenCode 行尾（行内子串）：

旧：``条目为异构形态 `{"type": "local", "command": ["<exe>", "local"]}`（argv 数组） |``
新：``条目为异构形态 `{"type": "remote", "url": "<serve>/mcp"}`（缺省直连）/ `--gateway` 时 `{"type": "local", "command": ["<exe>", "local"]}`（argv 数组） |``

7. `docs/integrations.md`——§2.2「What gets written」整行：

旧：
```text
- **What gets written**: all five targets register the **stdio gateway** `lingtai local` — `command` is the absolute path of the lingtai binary install runs under (client launch needs no PATH lookup), with `args = ["local"]` in the command/args form and the argv-array form for OpenCode. Nothing credential-bearing is written into the client config — credentials stay in `~/.lingtai/config.toml` (§2.1).
```

新：
```text
- **What gets written**: the default is each client's **direct remote entry** pointing at `{server_url}/mcp` — the address and token are resolved from `~/.lingtai/config.toml` / `LINGTAI_URL` / `LINGTAI_TOKEN` (§2.1): Claude Code `{"type":"http","url":…}`, Codex `url = …`, Cursor `{"url":…}`, Gemini CLI `{"httpUrl":…}`, OpenCode `{"type":"remote","url":…}`. When a token resolves, the entry carries an **environment-variable reference in the client's own syntax** — `Bearer ${LINGTAI_TOKEN}` (Claude Code), `bearer_token_env_var = "LINGTAI_TOKEN"` (Codex), `Bearer ${env:LINGTAI_TOKEN}` (Cursor), `Bearer {env:LINGTAI_TOKEN}` plus `"oauth": false` (OpenCode) — never the token value; make sure `LINGTAI_TOKEN` is visible in the client's session environment. The Gemini CLI entry carries no credential (its headers do not expand env vars — use its built-in OAuth or a hand-added static header on multi-user deployments). `--gateway` writes the **stdio gateway** `lingtai local` instead — `command` is the absolute path of the lingtai binary install runs under (client launch needs no PATH lookup), with `args = ["local"]` in the command/args form and the argv-array form for OpenCode; credentials then stay in `~/.lingtai/config.toml` (§2.1).
```

8. `docs/integrations.zh-CN.md`——§2.2「写入形态」整行：

旧：
```text
- **写入形态**：五 target 注册的都是 **stdio 网关** `lingtai local`——`command` 为 install 运行时 lingtai 二进制的绝对路径（客户端拉起不依赖 PATH），command/args 两键形 `args = ["local"]`、OpenCode argv 数组形同列。写入的客户端配置不含任何凭证——凭证在 `~/.lingtai/config.toml`（§2.1）。
```

新：
```text
- **写入形态**：缺省写各客户端的**直连远程条目**，指向 `{server_url}/mcp`——地址与令牌按 `~/.lingtai/config.toml` / `LINGTAI_URL` / `LINGTAI_TOKEN` 解析（§2.1）：Claude Code `{"type":"http","url":…}`、Codex `url = …`、Cursor `{"url":…}`、Gemini CLI `{"httpUrl":…}`、OpenCode `{"type":"remote","url":…}`。解析到令牌时按各家语法写**环境变量引用**——Claude Code `Bearer ${LINGTAI_TOKEN}`、Codex `bearer_token_env_var = "LINGTAI_TOKEN"`、Cursor `Bearer ${env:LINGTAI_TOKEN}`、OpenCode `Bearer {env:LINGTAI_TOKEN}` 加 `"oauth": false`——不写令牌值；须确保 `LINGTAI_TOKEN` 在客户端会话环境可见。Gemini CLI 的条目不带凭证（其 headers 不展开环境变量——多用户部署走它的内建 OAuth 或手加静态头）。`--gateway` 改写 **stdio 网关** `lingtai local`——`command` 为 install 运行时 lingtai 二进制的绝对路径（客户端拉起不依赖 PATH），command/args 两键形 `args = ["local"]`、OpenCode argv 数组形同列；凭证收敛于 `~/.lingtai/config.toml`（§2.1）。
```

9. `docs/integrations.md`——§3.2 模板行整行：

旧：``- `mcpServers.lingtai`: command `lingtai` + args `local` (the per-machine stdio MCP gateway); env sets `LINGTAI_URL`. The token rides `LINGTAI_TOKEN` — env takes precedence over `[client] auth_token` in `~/.lingtai/config.toml`; when serve runs without auth, configure nothing and send nothing. Comment keys inside the template must be deleted once used.``

新：``- `mcpServers.lingtai`: the direct http form — `{"type": "http", "url": "<serve>/mcp"}` (what `lingtai install` writes by default); the token rides `LINGTAI_TOKEN` expanded by `${…}` in the headers entry, env taking precedence over `[client] auth_token` in `~/.lingtai/config.toml`. When serve runs without auth, delete the whole `headers` block. The stdio gateway form (command `lingtai` + args `local`, env `LINGTAI_URL`) is the alternative for stdio-only setups — `lingtai install --gateway` wires it. Comment keys inside the template must be deleted once used.``

10. `docs/integrations.zh-CN.md`——§3.2 模板行整行：

旧：``- `mcpServers.lingtai`：command `lingtai` + args `local`（每台机器的 stdio MCP 网关）；env 注 `LINGTAI_URL`。token 经 `LINGTAI_TOKEN` 注入——env 优先于 `~/.lingtai/config.toml` 的 `[client] auth_token`，serve 未开鉴权则不配置不发送。模板内注释键用后须删。``

新：``- `mcpServers.lingtai`：直连 http 形态——`{"type": "http", "url": "<serve>/mcp"}`（`lingtai install` 缺省写入的形态）；token 经 headers 里 `${LINGTAI_TOKEN}` 的环境变量展开注入——env 优先于 `~/.lingtai/config.toml` 的 `[client] auth_token`，serve 未开鉴权则整段 `headers` 删除。stdio 网关形态（command `lingtai` + args `local`、env 注 `LINGTAI_URL`）是 stdio-only 场景的替代——`lingtai install --gateway` 接这一形态。模板内注释键用后须删。``

11. `docs/deployment.md`——§2 第 2 步整行：

旧：
```text
2. **Wire the agent clients**: Claude Code hooks point at the local machine (integration artifacts in [integrations.md](integrations.md)); the `lingtai local` gateway (one process with two listeners — a stdio MCP server plus a locally mounted streamable-http MCP endpoint on 127.0.0.1:8421 — both calling serve's REST `/api/*` with the gateway token; it is no longer a reverse proxy to `/mcp`) is optional on a single machine.
```

新：
```text
2. **Wire the agent clients**: `lingtai install <target>` writes each client a direct entry pointing at this serve's `/mcp` (landing points in [integrations.md](integrations.md) §2.2); the `lingtai local` gateway (one process with two listeners — a stdio MCP server plus a locally mounted streamable-http MCP endpoint on 127.0.0.1:8421 — both calling serve's REST `/api/*` with the gateway token; it is no longer a reverse proxy to `/mcp`) stays available via `lingtai install --gateway` for stdio-only clients.
```

12. `docs/deployment.zh-CN.md`——§2 第 2 步整行：

旧：
```text
2. **接 agent 客户端**：Claude Code hooks 指本机（接入物见 [integrations.md](integrations.zh-CN.md)）；`lingtai local` 网关（同进程双监听——stdio MCP server + 127.0.0.1:8421 本地挂载的 streamable-http MCP 端点，两面都持网关 token 调 serve 的 REST `/api/*`，已不是 `/mcp` 的反代）在单机形态下可选。
```

新：
```text
2. **接 agent 客户端**：`lingtai install <target>` 给各客户端写指向本 serve `/mcp` 的直连条目（落点见 [integrations.md](integrations.zh-CN.md) §2.2）；`lingtai local` 网关（同进程双监听——stdio MCP server + 127.0.0.1:8421 本地挂载的 streamable-http MCP 端点，两面都持网关 token 调 serve 的 REST `/api/*`，已不是 `/mcp` 的反代）经 `lingtai install --gateway` 仍可用，面向 stdio-only 客户端。
```

13. `docs/deployment.md`——团队流程行（行内子串）：

旧：`create accounts → members use their own token through the local gateway → enable the write gate`
新：`create accounts → members use their own token (direct client entries by default, or the `lingtai local` gateway) → enable the write gate`

14. `docs/deployment.zh-CN.md`——团队流程行（行内子串）：

旧：`建号 → 成员持本人 token 走 local 网关 → 开门禁`
新：`建号 → 成员持本人 token 接入（缺省直连条目，或走 `lingtai local` 网关）→ 开门禁`

15. `docs/deployment.md`——升级须知系列**插入新条**（锚 = 批 G 条的行首，新条插到它上面，锚行原样保留在新串尾部）：

锚（旧串）：`- **Upgrade note — 2026-12-15, Occam batch G (MCP team access)**: no config key`

新串（新条 + 换行 + 锚原样）：
```text
- **Upgrade note — 2026-12-15, Occam batch D′ (install default direct)**: `lingtai install <target>` now writes each client a direct `http://<serve>/mcp` entry instead of the stdio `lingtai local` entry. A resolved token is written as an environment-variable reference (`LINGTAI_TOKEN` must be visible in the client's session environment), and the Gemini CLI entry carries no credential (its remote form does not expand env vars in headers — use its built-in OAuth or a hand-added static header). Re-running install migrates an installed client to the direct entry; pass `--gateway` to keep the stdio gateway form. `lingtai local` itself is unchanged.
- **Upgrade note — 2026-12-15, Occam batch G (MCP team access)**: no config key
```

16. `docs/deployment.zh-CN.md`——同上中文插入：

锚（旧串）：`- **升级须知——2026-12-15，奥卡姆批 G（MCP 面团队权限）**：本批没有增删配置键`

新串：
```text
- **升级须知——2026-12-15，奥卡姆批 D′（install 缺省直连）**：`lingtai install <target>` 给各客户端写的条目从 stdio `lingtai local` 换成直连 `http://<serve>/mcp` 的远程条目。解析到令牌时写的是环境变量引用（`LINGTAI_TOKEN` 须在客户端会话环境可见）；Gemini CLI 的条目不带凭证（其远程形态不展开 headers 里的环境变量——走它的内建 OAuth 或手加静态头）。重跑 install 即把已装客户端迁移到直连条目；要保 stdio 网关形态传 `--gateway`。`lingtai local` 命令本身不变。
- **升级须知——2026-12-15，奥卡姆批 G（MCP 面团队权限）**：本批没有增删配置键
```

17. `docs/deployment.md`——集群零变化行：

旧：`- **Member onboarding is zero-change**: `server_url` points at the nginx address; the `lingtai local` gateway is unchanged (see [integrations.md](integrations.md)).`
新：`- **Member onboarding is zero-change**: `server_url` points at the nginx address; install-written direct entries carry it, and the `lingtai local` gateway is unchanged (see [integrations.md](integrations.md)).`

18. `docs/deployment.zh-CN.md`——集群零变化行：

旧：`- **成员接入零变化**：`server_url` 指 nginx 地址，`lingtai local` 网关照旧（见 [integrations.md](integrations.zh-CN.md)）。`
新：`- **成员接入零变化**：`server_url` 指 nginx 地址，install 写的直连条目带该地址，`lingtai local` 网关照旧（见 [integrations.md](integrations.zh-CN.md)）。`

19. `docs/deployment.md`——§7.2 引言句（行内子串）：

旧：`(agents on other machines connecting directly instead of through a per-machine `lingtai local` gateway)`
新：`(agents on other machines connecting to it directly — the default install form — over an untrusted network)`

20. `docs/deployment.zh-CN.md`——§7.2 引言句（行内子串）：

旧：`（其他机器上的 agent 直连，而非经每机 `lingtai local` 网关）`
新：`（其他机器上的 agent 经不可信网络直连——install 缺省即直连形态）`

21. `docs/architecture.md`——L3 描述（行内子串）：

旧：`plus the per-machine local gateway (8421) and the Claude Code hooks package`
新：`plus the optional per-machine local gateway (8421) and the Claude Code hooks package`

22. `docs/architecture.zh-CN.md`——L3 描述（行内子串）：

旧：`外加每机本地网关（8421）与 Claude Code hooks 三件`
新：`外加可选的每机本地网关（8421）与 Claude Code hooks 三件`

23. `docs/architecture.md`——§4.1 组件表本地网关行（行内子串）：

旧：`; the local MCP access point for Agent clients; performs no storage |`
新：`; an optional local access point for stdio-only Agent clients (client wiring defaults to direct `/mcp` entries); performs no storage |`

24. `docs/architecture.zh-CN.md`——§4.1 组件表本地网关行（行内子串）：

旧：`，Agent 客户端本机 MCP 接入点；不做存储 |`
新：`，stdio-only 客户端可选的本机接入点（客户端接线缺省是直连 `/mcp` 条目）；不做存储 |`

25. `docs/api.md`——CLI 章 `--config` 句尾（行内子串）：

旧：`while `install`/`uninstall`/`memory export`/`eval` read no client config and carry no such flag.`
新：`while `uninstall`/`memory export`/`eval` read no client config and carry no such flag; `install` reads the client config (server_url / auth_token decide the entry it writes — direct by default) but carries no `--config` flag either.`

26. `docs/api.zh-CN.md`——同句中文：

旧：`install/uninstall/`memory export`/eval 不读客户端配置、无此旗标。`
新：`uninstall/`memory export`/eval 不读客户端配置、无此旗标；install 读客户端配置（server_url / auth_token 决定写出的条目——缺省直连），但同样不带 `--config` 旗标。`

27. `docs/api.md`——CLI 表 `local` 行（行内子串）：

旧：``| `local` | per-machine stdio MCP gateway plus a locally mounted``
新：``| `local` | optional per-machine stdio MCP gateway plus a locally mounted``

28. `docs/api.zh-CN.md`——CLI 表 `local` 行（行内子串）：

旧：``| `local` | 每台机器的 stdio MCP 网关 + 本地挂载的 streamable-http MCP 面``
新：``| `local` | 每台机器的 stdio MCP 网关（可选形态——install 缺省写直连条目）+ 本地挂载的 streamable-http MCP 面``

29. `docs/api.md`——CLI 表 `install` 行整格：

旧：``| `install <TARGET>` | one-shot client wiring for five targets — see the install paragraph below; idempotent; landing points in [docs/integrations.md](integrations.md) §2.2 |``
新：``| `install <TARGET>` | one-shot client wiring for five targets — direct `/mcp` entries by default, `--gateway` for the stdio gateway form (install paragraph below); idempotent; landing points in [docs/integrations.md](integrations.md) §2.2 |``

30. `docs/api.zh-CN.md`——CLI 表 `install` 行整格：

旧：``| `install <TARGET>` | 五 target 一键接入客户端——见下 install 段；幂等；落点清单见 [docs/integrations.md](integrations.zh-CN.md) §2.2 |``
新：``| `install <TARGET>` | 五 target 一键接入客户端——缺省写直连 `/mcp` 条目，`--gateway` 写 stdio 网关形态（见下 install 段）；幂等；落点清单见 [docs/integrations.md](integrations.zh-CN.md) §2.2 |``

31. `docs/api.md`——install 展开段首行整行：

旧：``**`lingtai install <TARGET>`** — stdio `lingtai local` with the binary's absolute path; credentials stay in `~/.lingtai/config.toml`; does not read client config (pure wiring). Targets:``

新：``**`lingtai install <TARGET>`** — writes each client's direct remote entry pointing at `{server_url}/mcp` (address and token resolved from `~/.lingtai/config.toml` / env; a resolved token is written as an environment-variable reference in the client's own syntax, never the value; the Gemini CLI entry carries no credential). `--gateway` writes the stdio `lingtai local` entry instead (the binary's absolute path; credentials stay in `~/.lingtai/config.toml`). Targets:``

32. `docs/api.zh-CN.md`——install 展开段首行整行：

旧：``**`lingtai install <TARGET>`**——stdio `lingtai local`、写入二进制绝对路径，凭证收敛于 `~/.lingtai/config.toml`；不读客户端配置（纯接线动作）。target：``

新：``**`lingtai install <TARGET>`**——缺省写各客户端的直连远程条目，指向 `{server_url}/mcp`（地址与令牌按 `~/.lingtai/config.toml` / 环境变量解析；解析到令牌时按各家语法写环境变量引用、不写值；Gemini CLI 条目不带凭证）；`--gateway` 改写 stdio `lingtai local` 条目（二进制绝对路径，凭证收敛于 `~/.lingtai/config.toml`）。target：``

33. `docs/configuration.md`——`client.gateway_bind` 行尾（行内子串）：

旧：``(the stdio gateway's companion face) |``
新：``(the stdio gateway's companion face) — exercised only in the optional `--gateway` wiring (install defaults to direct `/mcp` entries) |``

34. `docs/configuration.zh-CN.md`——`client.gateway_bind` 行尾（行内子串）：

旧：``（stdio 网关的伴生面） |``
新：``（stdio 网关的伴生面）——仅在 `--gateway` 可选形态下用到（install 缺省写直连 `/mcp` 条目） |``

35. `README.md`——接入形态句（行内子串）：

旧：``Connection forms for other MCP clients (stdio gateway / http endpoint) are in the same doc.``
新：``Connection forms for other MCP clients (http endpoint by default / stdio gateway) are in the same doc.``

36. `README.zh-CN.md`——接入形态句（行内子串）：

旧：``其他 MCP 客户端的接入形态（stdio 网关 / http 端点）亦见该文档。``
新：``其他 MCP 客户端的接入形态（http 端点为缺省 / stdio 网关可选）亦见该文档。``

37. `docs/specs/README.md` 批 D′ 行的状态列——**本任务不动**（Task 4 收口时改），列出仅为防误改。

38. `integrations/claude-code/settings.example.json`——整文件重写（hooks 三段逐字节保留，仅 `mcpServers` 块换直连形态）：

```json
{
  "mcpServers": {
    "lingtai": {
      "type": "http",
      "url": "http://lingtai.internal:8420/mcp",
      "headers": {
        "Authorization": "Bearer ${LINGTAI_TOKEN}",
        "_comment_headers": "serve 开启 [server] auth_token 时保留 Authorization 行（${LINGTAI_TOKEN} 在会话环境展开，env 优先于 ~/.lingtai/config.toml 的 [client] auth_token）；未开鉴权则整段 headers 删除。此注释键请勿保留"
      }
    }
  },
  "hooks": {
    "SessionStart": [{ "hooks": [{ "type": "command", "command": "bash /path/to/integrations/claude-code/hooks/session-start.sh" }] }],
    "SessionEnd": [{ "hooks": [{ "type": "command", "command": "bash /path/to/integrations/claude-code/hooks/session-end.sh" }] }],
    "PreCompact": [{ "matcher": "manual|auto", "hooks": [{ "type": "command", "command": "bash /path/to/integrations/claude-code/hooks/precompact.sh" }] }]
  }
}
```

39. `README.md`——手动接线步骤 1（任务审查 F1 补条：模板已无 `env` 块，指引改指 `url` 与 `LINGTAI_TOKEN`）：

旧：``1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into the project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.``
新：``1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into the project (or `~/.claude/settings.json`); point `url` at the serve address (`…/mcp`), and with auth on make sure `LINGTAI_TOKEN` is visible in the session environment (delete the `headers` block when auth is off).``

40. `README.zh-CN.md`——手动接线步骤 1：

旧：``1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址。``
新：``1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`url` 指向 serve 地址（`…/mcp`），开鉴权时确保会话环境可见 `LINGTAI_TOKEN`（未开鉴权删除 `headers` 段）。``

41. `docs/integrations.md`——§3 手动接线步骤 1（与第 39 条仅 the/your 之差）：

旧：``1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into your project (or `~/.claude/settings.json`); point `env.LINGTAI_URL` at the serve address.``
新：``1. **MCP**: copy the `mcpServers.lingtai` block from `settings.example.json` into your project (or `~/.claude/settings.json`); point `url` at the serve address (`…/mcp`), and with auth on make sure `LINGTAI_TOKEN` is visible in the session environment (delete the `headers` block when auth is off).``

42. `docs/integrations.zh-CN.md`——§3 手动接线步骤 1（与第 40 条同文，两文件各一处）：

旧：``1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`env.LINGTAI_URL` 指向 serve 地址。``
新：``1. **MCP**：把 `settings.example.json` 的 `mcpServers.lingtai` 复制进项目（或 `~/.claude/settings.json`）；`url` 指向 serve 地址（`…/mcp`），开鉴权时确保会话环境可见 `LINGTAI_TOKEN`（未开鉴权删除 `headers` 段）。``

- [ ] **Step 4: 本任务验证**

```bash
cd /private/tmp/lt-occam2-wt
git diff --stat   # 只有表内 12 个文档 + 1 个模板
/usr/bin/python3 -I -m json.tool integrations/claude-code/settings.example.json > /dev/null && echo JSON_OK
/usr/bin/grep -rn "stdio: lingtai local\|stdio 网关 \`lingtai local\`——\`command\`" docs/integrations.md docs/integrations.zh-CN.md | wc -l   # 旧形态句已清零
/usr/bin/grep -c "install --gateway\|--gateway" docs/integrations.md docs/integrations.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/api.md docs/api.zh-CN.md   # 每文件 ≥1
```

预期：diff 只含表内文件；JSON 合法；旧「五 target 注册的都是 stdio 网关」句零残留；六板块双语义上都有 `--gateway`。

---

### Task 3: 行为门 D′-B1 + 全量门 + 验收（控制者执行）

**Files:** 无仓库文件（控制目录 `/tmp/lt-occam-dp-ctrl/`；读数落 spec §八与 docs/testing.md 的标准句）。

- [ ] **Step 1: D′-B1 真客户端探针（无头 Claude Code 直连 http 形态）**

前置：分支尖端已含 Task 1；探针二进制 `cargo build --release`（探针构建期可以跑 cargo，**探针运行期间不跑任何 cargo**）。两臂各 2 次会话：

- **无鉴权臂**：临时 data_dir 起 serve（`--bind 127.0.0.1:18020`，无 auth_token）；mcp 配置 `{"mcpServers":{"lingtai":{"type":"http","url":"http://127.0.0.1:18020/mcp"}}}`。
- **令牌臂**：serve 加 `auth_token`；mcp 配置 headers `{"Authorization":"Bearer ${LINGTAI_TOKEN}"}`，进程环境注入同名变量（值不回显、不落日志，探针配置 0600）。

两臂同一无头调用骨架：`claude -p <提示> --mcp-config <mcp.json> --strict-mcp-config --setting-sources "" --tools "" --allowedTools "mcp__lingtai__memory_search,mcp__lingtai__memory_get"`（不用 `--safe-mode`；先看 init 事件）。通过线（每次会话两条）：init 事件 `mcp_servers` 恰含 `lingtai`；提示「用 memory_search 检索 <预播种子关键词>」的工具调用成功返回（命中预播种行）。

批 D 的 D2 已证无鉴权直连可用——本门的关键增量是**令牌臂的 `${LINGTAI_TOKEN}` headers 展开**。估时 < 5 分钟、费用 < 0.5 美元（spec §五）。

- [ ] **Step 2: 全量门**（复用 `/tmp/lt-occam-g-ctrl/run-full-gate.sh` 的排队 / LDAP 闸门 / 私有四库 DSN / CARGO_INCREMENTAL=0 形态，控制目录换 `/tmp/lt-occam-dp-ctrl/`；工作树干净才起跑）。预期：四段全绿——目标数与批 G 的 101 持平（新用例并入既有套件 `install_tests`，不新增目标），用例总数自 2349 起加（+13 为 Task 1 新增下限；红零是硬线）。
- [ ] **Step 3: 验收** `scripts/accept-m3.sh`（`LINGTAI_ACCEPT_PG_DSN` 指私有库 `lingtai_rpg`），预期 ALL PASS。
- [ ] **Step 4: 浏览器级**不触发（不动 `static/` 与 Web 路由——记录判定依据即可）。

---

### Task 4: 收口记档（控制者执行）

- [ ] **Step 1:** spec §八收口记档（执行形态、提交序列、D′-B1 读数、审查轨迹、停在合并确认点、合并时随动清单——含「合并后 specs README 与总账行、testing.md 标准句已随动，无需另做」）。
- [ ] **Step 2:** `docs/testing.md` / `testing.zh-CN.md` 全量标准句更新为本批读数（保留旧读数对账链）。
- [ ] **Step 3:** `docs/specs/README.md` 批 D′行状态改「已收口，停在合并确认点」（含尖端与读数摘要）；总账 `docs/specs/2026-12-12-occam-program.md` 拆批表批 D 行的 `lingtai local` 半段标注已随批 D′ 收口（若该行结构不含细分则按现状措辞补一句）。
- [ ] **Step 4:** SDD 账本收官行（`/Users/hjx/workspace/lingtai/.superpowers/sdd/2026-12-15-occam-dp-local-optional/progress.md`）、队列 6′ 行改已收口、项目记忆更新。
- [ ] **Step 5:** 停在合并确认点，报告用户（合并顺序 B → C → D → E → F → G → D′，均 `--no-ff`，等发话）。

---

## 附记：与 spec 的对照

- §3.1 条目表逐字 ⇔ Task 1 Step 3c 五个 match；§3.2 定位 ⇔ `execute` 的 `resolve_client(None)` + `direct_url`；§3.3 ⇔ `hint_key` + locales 三键两新键；§3.4 ⇔ Task 2 替换表 40 条 + 模板；§四涟漪 ⇔ 两任务的 Files；§五 ⇔ Task 1 Step 5（单测）、Task 3（D′-B1 + 门 + 验收）。
- Gateway 臂逐字节保持现状的证据 = 既有 47 用例只改调用点、断言原样通过（Task 1 Step 4）+ zh 动作行经 `%{detail}` 渲染回现行字节（`detail("stdio: lingtai local")` / `detail("local: lingtai local")`）。
