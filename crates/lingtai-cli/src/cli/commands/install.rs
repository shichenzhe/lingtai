//! install/uninstall：一键接入 AI Agent 客户端。writer 内核（codex TOML
//! 段操作 / cursor・gemini-cli・opencode JSON merge / claude-code 全套）+
//! `run` 编排（按目标分发、打印动作行与"下一步"提示）；`execute` 为薄壳
//! （解析 HOME 与当前可执行文件路径后注入编排内核，单测用 tempdir 直调
//! `run`）。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::cli::args::InstallTarget;
use crate::cli::i18n::{ct, ctf};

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
            InstallMode::Direct { url, .. } => ctf("install.detail.direct", &[("url", url)]),
            InstallMode::Gateway => gateway_note.to_string(),
        }
    }
}

/// 直连且有令牌时的条件提示键：四家提示环境变量可见性，Gemini 提示
/// 内建 OAuth（其远程条目不展开 headers 里的环境变量）。
fn hint_key(target: InstallTarget, mode: &InstallMode) -> Option<&'static str> {
    match mode {
        InstallMode::Gateway => None,
        InstallMode::Direct {
            with_token: false, ..
        } => None,
        InstallMode::Direct {
            with_token: true, ..
        } => Some(match target {
            InstallTarget::GeminiCli => "install.oauth_hint",
            _ => "install.auth_hint",
        }),
    }
}

/// 编排内核（home/exe 注入，单测用 tempdir）：install 按目标调
/// install_<target> 并逐行打印动作 + 尾部"下一步"提示；uninstall 调
/// uninstall_<target>，动作行为空打印幂等无操作提示。
pub(crate) fn run(
    home: &Path,
    exe_path: &Path,
    target: InstallTarget,
    uninstall: bool,
    mode: &InstallMode,
) -> Result<()> {
    let label = match target {
        InstallTarget::ClaudeCode => "claude-code",
        InstallTarget::Codex => "codex",
        InstallTarget::Cursor => "cursor",
        InstallTarget::GeminiCli => "gemini-cli",
        InstallTarget::Opencode => "opencode",
    };
    let lines = match (&target, uninstall) {
        (InstallTarget::ClaudeCode, false) => install_claude_code(home, exe_path, mode)?,
        (InstallTarget::Codex, false) => install_codex(home, exe_path, mode)?,
        (InstallTarget::Cursor, false) => install_cursor(home, exe_path, mode)?,
        (InstallTarget::GeminiCli, false) => install_gemini_cli(home, exe_path, mode)?,
        (InstallTarget::Opencode, false) => install_opencode(home, exe_path, mode)?,
        (InstallTarget::ClaudeCode, true) => uninstall_claude_code(home)?,
        (InstallTarget::Codex, true) => uninstall_codex(home)?,
        (InstallTarget::Cursor, true) => uninstall_cursor(home)?,
        (InstallTarget::GeminiCli, true) => uninstall_gemini_cli(home)?,
        (InstallTarget::Opencode, true) => uninstall_opencode(home)?,
    };
    if uninstall {
        println!("{}", ctf("install.removed", &[("label", label)]));
    } else {
        println!("{}", ctf("install.added", &[("label", label)]));
    }
    if uninstall && lines.is_empty() {
        println!("{}", ct("install.nothing"));
    } else {
        for l in &lines {
            println!("{l}");
        }
    }
    if !uninstall {
        println!("{}", ct("install.next"));
        println!("{}", ct("install.restart_hint"));
        println!("{}", ct("install.config_hint"));
        if let Some(k) = hint_key(target, mode) {
            println!("{}", ct(k));
        }
    }
    Ok(())
}

const CODEX_SECTION_HEADER: &str = "[mcp_servers.lingtai]";

fn codex_config_path(home: &Path) -> PathBuf {
    home.join(".codex/config.toml")
}

fn cursor_mcp_path(home: &Path) -> PathBuf {
    home.join(".cursor/mcp.json")
}

/// Gemini CLI 配置：mcpServers 块所在。
fn gemini_settings_path(home: &Path) -> PathBuf {
    home.join(".gemini/settings.json")
}

/// OpenCode 配置：mcp 块所在（XDG 形态目录）。
fn opencode_config_path(home: &Path) -> PathBuf {
    home.join(".config/opencode/opencode.json")
}

/// TOML 基本字符串转义：仅处理路径场景现实会出现的反斜杠与双引号（控制
/// 字符不在此列），保证拼接出的 command 值恒为合法 TOML 字符串字面量。
fn toml_escape_basic(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 读文本文件；不存在返回空串（其余 IO 错误带路径上下文上抛）。
pub(crate) fn read_or_empty(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(anyhow::Error::new(e).context(format!("读取 {} 失败", path.display()))),
    }
}

/// 确保父目录存在后写文本文件。
fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("创建目录 {} 失败", dir.display()))?;
    }
    fs::write(path, text).with_context(|| format!("写入 {} 失败", path.display()))?;
    Ok(())
}

// ---- JSON merge 公共骨架（DRY：cursor / gemini-cli / opencode /
// claude-code 两文件共用；错误文案与行为沿既有三家零漂移） ----

/// 读 JSON 配置作 merge 载体：文件缺失 = 空对象新建；损坏 JSON / 顶层非
/// 对象报错带路径上下文拒绝写入（防静默破坏用户配置）。
fn read_json_for_merge(path: &Path) -> Result<serde_json::Value> {
    let v: serde_json::Value = match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).with_context(|| {
            format!(
                "解析 {} 失败（JSON 损坏，请手工修复后重试）",
                path.display()
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => {
            return Err(anyhow::Error::new(e).context(format!("读取 {} 失败", path.display())));
        }
    };
    if !v.is_object() {
        bail!("{} 顶层不是 JSON 对象，拒绝 merge 写入", path.display());
    }
    Ok(v)
}

/// merge 子键守卫：键缺失或对象形态才放行（非对象键拒绝写入防静默破坏）。
fn ensure_object_key(v: &serde_json::Value, key: &str, path: &Path) -> Result<()> {
    if !v.get(key).is_none_or(|s| s.is_object()) {
        bail!(
            "{} 的 {key} 不是 JSON 对象，拒绝 merge 写入",
            path.display()
        );
    }
    Ok(())
}

/// pretty 序列化 + 尾换行落盘（JSON 目标输出形态统一）。
fn write_json_pretty(path: &Path, v: &serde_json::Value) -> Result<()> {
    let mut out = serde_json::to_string_pretty(v)
        .with_context(|| format!("序列化 {} 失败", path.display()))?;
    out.push('\n');
    write_text(path, &out)
}

/// 删 JSON 配置的 <键路径>.lingtai 键（JSON 目标 uninstall 共用；键路径
/// 一级如 ["mcpServers"]、两级如 ["mcp", "servers"]）：文件缺失/键不存
/// 在 = 幂等无操作不重写；容器删空保留空对象。返回动作描述行（空 vec =
/// 无操作）。
fn uninstall_json_mcp_entry(path: &Path, keys: &[&str]) -> Result<Vec<String>> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => {
            return Err(anyhow::Error::new(e).context(format!("读取 {} 失败", path.display())));
        }
    };
    let mut v: serde_json::Value = serde_json::from_str(&raw).with_context(|| {
        format!(
            "解析 {} 失败（JSON 损坏，请手工修复后重试）",
            path.display()
        )
    })?;
    // 沿键路径下钻到最后一级容器（中间/末端非对象或缺失 = 键不存在，幂等）
    let mut cursor: &mut serde_json::Value = &mut v;
    for key in keys {
        cursor = match cursor.get_mut(key) {
            Some(next) if next.is_object() => next,
            _ => return Ok(vec![]),
        };
    }
    let Some(container) = cursor.as_object_mut() else {
        return Ok(vec![]);
    };
    if container.remove("lingtai").is_none() {
        return Ok(vec![]);
    }
    write_json_pretty(path, &v)?;
    Ok(vec![ctf(
        "install.line.mcp_unreg_json",
        &[
            ("path", &path.display().to_string()),
            ("keys", &keys.join(".")),
        ],
    )])
}

/// 提取段头行的表名：兼容 `[表]` / `[[数组表]]` / 表名两侧空白 / 行尾注释。
/// 实现按**行内最后一个 `]`**（rfind）定位闭合——支持 `[[...]]` 归一，代价是
/// 已知偏窄边界：行尾注释内含 `]` 的段头行（如 `[seg] # see [x]`）提取出的
/// 段名错乱 → 判定非段头 → install 走 append 产生重复段（错误在 codex 解析
/// 时即时可见，手改该行即可）。非段头行（段体内以 `[` 起头的续行、全行注释、
/// `]` 后跟其他内容的畸形行）返回 None。
fn section_header_name(line: &str) -> Option<&str> {
    let t = line.trim();
    if !t.starts_with('[') {
        return None;
    }
    let end = t.rfind(']')?;
    // `]` 之后除空白外只认行尾注释，如 `[seg]  # 说明`
    let tail = t[end + 1..].trim();
    if !tail.is_empty() && !tail.starts_with('#') {
        return None;
    }
    let inner = &t[..=end];
    let inner = inner.strip_prefix('[')?.strip_suffix(']')?;
    // 兼容数组表 [[name]]：再剥一层
    let inner = inner.strip_prefix('[').unwrap_or(inner);
    let inner = inner.strip_suffix(']').unwrap_or(inner);
    let name = inner.trim();
    if name.is_empty() {
        return None;
    }
    Some(name)
}

/// name 是否为 base 段的子表段头（形如 `base.xxx`；`base` 本身与前缀近似
/// 名如 `base2` 均不算）。
fn is_subtable_name(name: &str, base: &str) -> bool {
    name.strip_prefix(base)
        .is_some_and(|rest| rest.starts_with('.'))
}

/// 定位 TOML 文件中某段头行的字节范围 [段头行起, 下一非子表段头行首或 EOF)。
/// 段头匹配 = `[` `]` 之间内容 trim 归一后比较（`[ mcp_servers.lingtai ]` 是
/// TOML 合法写法——严格字面等值会误判段不存在而 append 重复段使 TOML 非法；
/// 按段名归一比较，段名前缀近似如 `mcp_servers.lingtai2` 仍不会误命中）；
/// 段体终点 = 段头行之后首个"非本段子表"的段头行行首字节偏移——本段子表
/// `[header.xxx]` 属同段范围一并吞入（替换/删除须覆盖子表），或 text.len()。
fn toml_section_span(text: &str, header: &str) -> Option<(usize, usize)> {
    let base = section_header_name(header)?;
    let mut offset = 0usize;
    let mut start: Option<usize> = None;
    // split_inclusive 保留 '\n'：字节偏移逐行累加，CRLF 与无尾换行天然兼容
    for line in text.split_inclusive('\n') {
        if let Some(s) = start {
            if let Some(name) = section_header_name(line)
                && !is_subtable_name(name, base)
            {
                return Some((s, offset));
            }
        } else if section_header_name(line) == Some(base) {
            start = Some(offset);
        }
        offset += line.len();
    }
    start.map(|s| (s, text.len()))
}

/// 写 ~/.codex/config.toml 的 [mcp_servers.lingtai] 段（文本级：文件存在
/// 则替换同段（含子表范围），否则追加；文件不存在则新建）。返回动作描述行。
pub(crate) fn install_codex(
    home: &Path,
    exe_path: &Path,
    mode: &InstallMode,
) -> Result<Vec<String>> {
    let path = codex_config_path(home);
    let existing = read_or_empty(&path)?;
    let section = match mode {
        InstallMode::Gateway => format!(
            "{}\ncommand = \"{}\"\nargs = [\"local\"]\n",
            CODEX_SECTION_HEADER,
            toml_escape_basic(&exe_path.display().to_string())
        ),
        InstallMode::Direct {
            url,
            with_token: false,
        } => format!(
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
    let new_text = match toml_section_span(&existing, CODEX_SECTION_HEADER) {
        // 同段已存在：整体替换（含子表）；段体终点前的空行已随 span 一并
        // 移除，与下一段之间补回恰好一个空行
        Some((start, end)) => {
            let mut text = String::with_capacity(existing.len() + section.len() + 1);
            text.push_str(&existing[..start]);
            text.push_str(&section);
            if end < existing.len() {
                text.push('\n');
            }
            text.push_str(&existing[end..]);
            text
        }
        // 同段不存在：尾部空行归一为恰好一个空行作段间分隔后追加（空文件不补）
        None => {
            let mut text = existing;
            while text.ends_with("\n\n") {
                text.pop();
            }
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&section);
            text
        }
    };
    write_text(&path, &new_text)?;
    Ok(vec![ctf(
        "install.line.mcp_toml",
        &[
            ("path", &path.display().to_string()),
            ("detail", &mode.detail("stdio: lingtai local")),
        ],
    )])
}

/// 写 ~/.cursor/mcp.json 的 mcpServers.lingtai（JSON merge；不存在则新建
/// {"mcpServers":{...}}）。返回动作描述行。
pub(crate) fn install_cursor(
    home: &Path,
    exe_path: &Path,
    mode: &InstallMode,
) -> Result<Vec<String>> {
    let path = cursor_mcp_path(home);
    let mut v = read_json_for_merge(&path)?;
    ensure_object_key(&v, "mcpServers", &path)?;
    v["mcpServers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "command": exe_path.display().to_string(),
            "args": ["local"],
        }),
        InstallMode::Direct {
            url,
            with_token: true,
        } => serde_json::json!({
            "url": url,
            "headers": {"Authorization": "Bearer ${env:LINGTAI_TOKEN}"},
        }),
        InstallMode::Direct { url, .. } => serde_json::json!({
            "url": url,
        }),
    };
    write_json_pretty(&path, &v)?;
    Ok(vec![ctf(
        "install.line.mcp_json",
        &[
            ("path", &path.display().to_string()),
            ("detail", &mode.detail("stdio: lingtai local")),
        ],
    )])
}

/// 写 ~/.gemini/settings.json 的 mcpServers.lingtai（JSON merge；条目形态
/// 按 mode 分叉：Gateway 同 cursor 的 command/args 两键，Direct 恒裸
/// httpUrl 远程条目、不带凭证头——其 headers 不展开环境变量）。
/// 返回动作描述行。
pub(crate) fn install_gemini_cli(
    home: &Path,
    exe_path: &Path,
    mode: &InstallMode,
) -> Result<Vec<String>> {
    let path = gemini_settings_path(home);
    let mut v = read_json_for_merge(&path)?;
    ensure_object_key(&v, "mcpServers", &path)?;
    v["mcpServers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "command": exe_path.display().to_string(),
            "args": ["local"],
        }),
        InstallMode::Direct { url, .. } => serde_json::json!({
            "httpUrl": url,
        }),
    };
    write_json_pretty(&path, &v)?;
    Ok(vec![ctf(
        "install.line.mcp_json",
        &[
            ("path", &path.display().to_string()),
            ("detail", &mode.detail("stdio: lingtai local")),
        ],
    )])
}

/// 写 ~/.config/opencode/opencode.json 的 mcp.servers.lingtai（JSON
/// merge。opencode 两条异构：键路径两级〔V2 规范——mcp 下直挂服务器名
/// 的 V1 扁平形官方 schema 已标 deprecated，不写〕+ 条目为 type=local 与
/// command argv 数组〔exe 与子命令同列〕，非 command/args 两键形）。
/// 返回动作描述行。
pub(crate) fn install_opencode(
    home: &Path,
    exe_path: &Path,
    mode: &InstallMode,
) -> Result<Vec<String>> {
    let path = opencode_config_path(home);
    let mut v = read_json_for_merge(&path)?;
    ensure_object_key(&v, "mcp", &path)?;
    if let Some(mcp) = v.get("mcp") {
        ensure_object_key(mcp, "servers", &path)?;
    }
    // mcp 缺失时索引赋值自动建容器；servers 已守卫为对象或缺失
    v["mcp"]["servers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "type": "local",
            "command": [exe_path.display().to_string(), "local"],
        }),
        InstallMode::Direct {
            url,
            with_token: true,
        } => serde_json::json!({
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
    write_json_pretty(&path, &v)?;
    Ok(vec![ctf(
        "install.line.mcp_oc",
        &[
            ("path", &path.display().to_string()),
            ("detail", &mode.detail("local: lingtai local")),
        ],
    )])
}

/// 删 ~/.codex/config.toml 的 [mcp_servers.lingtai] 段（含子表；段不存在
/// = 幂等无操作，不重写文件）。返回动作描述行。
pub(crate) fn uninstall_codex(home: &Path) -> Result<Vec<String>> {
    let path = codex_config_path(home);
    let existing = read_or_empty(&path)?;
    let Some((start, end)) = toml_section_span(&existing, CODEX_SECTION_HEADER) else {
        return Ok(vec![]);
    };
    let mut new_text = String::with_capacity(existing.len());
    new_text.push_str(&existing[..start]);
    new_text.push_str(&existing[end..]);
    // 段尾紧随的空行已随 span 吞掉；段头前的分隔空行若成了文件尾残留，
    // 收口为单换行（防 install/uninstall 反复循环时空行累积）
    while new_text.ends_with("\n\n") {
        new_text.pop();
    }
    write_text(&path, &new_text)?;
    Ok(vec![ctf(
        "install.line.mcp_unreg_toml",
        &[("path", &path.display().to_string())],
    )])
}

/// 删 ~/.cursor/mcp.json 的 mcpServers.lingtai 键（键不存在 = 幂等无操作；
/// mcpServers 删空后保留空对象）。返回动作描述行。
pub(crate) fn uninstall_cursor(home: &Path) -> Result<Vec<String>> {
    uninstall_json_mcp_entry(&cursor_mcp_path(home), &["mcpServers"])
}

/// 删 ~/.gemini/settings.json 的 mcpServers.lingtai 键（幂等语义同
/// cursor——键不存在不重写、容器保留）。
pub(crate) fn uninstall_gemini_cli(home: &Path) -> Result<Vec<String>> {
    uninstall_json_mcp_entry(&gemini_settings_path(home), &["mcpServers"])
}

/// 删 ~/.config/opencode/opencode.json 的 mcp.servers.lingtai 键（
/// V2 两级键路径，幂等语义同上）。
pub(crate) fn uninstall_opencode(home: &Path) -> Result<Vec<String>> {
    uninstall_json_mcp_entry(&opencode_config_path(home), &["mcp", "servers"])
}

// ---- claude-code：hooks 内嵌 + MCP/hooks 配置 merge + 记忆规范段 ----

const HOOK_SESSION_START: &str =
    include_str!("../../../../../integrations/claude-code/hooks/session-start.sh");
const HOOK_SESSION_END: &str =
    include_str!("../../../../../integrations/claude-code/hooks/session-end.sh");
const HOOK_PRECOMPACT: &str =
    include_str!("../../../../../integrations/claude-code/hooks/precompact.sh");
const MEMORY_SPEC: &str = include_str!("../../../../../integrations/claude-code/CLAUDE-memory.md");
const MEMORY_SPEC_MARKER_START: &str = "<!-- lingtai:memory-spec -->";
const MEMORY_SPEC_MARKER_END: &str = "<!-- /lingtai:memory-spec -->";

/// hooks 三脚本：(文件名, 内嵌源)。install 逐字节落盘。
const CLAUDE_HOOK_SCRIPTS: [(&str, &str); 3] = [
    ("session-start.sh", HOOK_SESSION_START),
    ("session-end.sh", HOOK_SESSION_END),
    ("precompact.sh", HOOK_PRECOMPACT),
];

/// hooks settings.json 三事件：(事件键, 脚本名, matcher)。install 注入与
/// uninstall 过滤共用此表，保证两侧动的是同一组事件键。
const CLAUDE_HOOK_EVENTS: [(&str, &str, Option<&str>); 3] = [
    ("SessionStart", "session-start.sh", None),
    ("SessionEnd", "session-end.sh", None),
    ("PreCompact", "precompact.sh", Some("manual|auto")),
];

fn claude_json_path(home: &Path) -> PathBuf {
    home.join(".claude.json")
}

fn claude_settings_path(home: &Path) -> PathBuf {
    home.join(".claude/settings.json")
}

fn claude_md_path(home: &Path) -> PathBuf {
    home.join(".claude/CLAUDE.md")
}

fn claude_hooks_dir(home: &Path) -> PathBuf {
    home.join(".lingtai/hooks")
}

/// 谓词用路径前缀：hooks 目录串 + 尾随分隔符。install merge 与 uninstall
/// 过滤经此同源构造，避免两侧手拼漂移；尾随 `/` 保证不误伤同名前缀目录
/// （如用户自建 `.lingtai/hooks2/`）。
fn claude_hooks_prefix(home: &Path) -> String {
    format!("{}/", claude_hooks_dir(home).display())
}

/// 已装 hook 脚本与内嵌版本逐字节比对，不一致的各给一行提示（没装的、
/// 一致的都不提）。手工拷了新脚本而二进制没换时，新脚本调不到
/// `session flush`，采集会静默停掉——由 doctor 指出来。
pub(crate) fn claude_hook_drift_lines(home: &Path) -> Vec<String> {
    let dir = claude_hooks_dir(home);
    CLAUDE_HOOK_SCRIPTS
        .iter()
        .filter(|(name, src)| {
            fs::read(dir.join(name)).is_ok_and(|installed| installed != src.as_bytes())
        })
        .map(|(name, _)| {
            let path = dir.join(name).display().to_string();
            ctf("doctor.hook_drift", &[("path", &path)])
        })
        .collect()
}

/// 单条内层 hook 是否为我们的条目：取 command，剥掉可选的 `bash ` 前缀后
/// 比对路径部分是否以 `<hooks_dir>/` 开头（前缀含尾随分隔符，见
/// claude_hooks_prefix）。我们写入的 command 形如 `bash <hooks_dir>/<脚本>.sh`，
/// 若按整条 command 串做前缀比对则永不命中（幂等与卸载全失效），故谓词
/// 作用在剥离解释器前缀后的路径段上。install 的 merge 与 uninstall 的过滤
/// 共用此谓词（同源，两侧判定一致）。
fn hook_command_is_ours(hook: &serde_json::Value, hooks_dir_prefix: &str) -> bool {
    hook.get("command")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|cmd| {
            let path = cmd.strip_prefix("bash ").unwrap_or(cmd);
            // 绝对路径形态（install 写出）直接前缀匹配；波浪号/相对手写
            // 形态（用户自行配置）按特征目录段识别——`.lingtai/hooks/`
            // 前带 `/` 锚定目录边界（`.lingtai` 目录名为本项目专属，
            // 不误伤同名前缀目录如 `hooks2`）。命中即视为 lingtai 接入物：
            // install 不重复追加、uninstall 一并清退。
            path.starts_with(hooks_dir_prefix) || path.contains("/.lingtai/hooks/")
        })
}

/// 就地剥离 wrapper 数组中各 wrapper 内层的我们的条目；剥空的 wrapper 整个
/// 丢弃，非空 wrapper 保留（用户条目与 matcher 等外围字段原样）。返回是否
/// 有改动。install merge 与 uninstall 过滤共用。
fn strip_ours_from_hook_wrappers(arr: &mut Vec<serde_json::Value>, hooks_dir_prefix: &str) -> bool {
    let mut changed = false;
    arr.retain_mut(|wrapper| {
        let Some(inner) = wrapper.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
            return true; // 无内层 hooks 数组的 wrapper 与我们无关，原样保留
        };
        let before = inner.len();
        inner.retain(|h| !hook_command_is_ours(h, hooks_dir_prefix));
        changed |= inner.len() != before;
        !inner.is_empty() // 剥空 = 纯我们的 wrapper，整个丢弃
    });
    changed
}

/// 在 text[start..] 中定位结束标记；缺失则报"标记段未闭合"错（带文件路径
/// 上下文）——静默跳过会让 install 追加双段、uninstall 永不收敛。
/// end_marker 由调用方传入（install 记忆规范段与 generate claude-md
/// 记忆清单段两套 marker 共用此定位算法）。
pub(crate) fn find_marker_end(
    text: &str,
    start: usize,
    end_marker: &str,
    start_marker: &str,
    path: &Path,
) -> Result<usize> {
    text[start..]
        .find(end_marker)
        .map(|rel| start + rel)
        .with_context(|| {
            format!(
                "{} 的 {} 标记段未闭合（缺 {}），请手工修复后重试",
                path.display(),
                start_marker,
                end_marker
            )
        })
}

/// 删除 text 中全部完整 marker 段（起至结束标记止，含两 marker 行 + 段尾
/// 紧随换行；删段后文件尾残留的分隔空行收口为单换行防装卸循环累积）。
/// 存在未闭合起始标记时报错。返回 (新文本, 是否删过段)。install 的
/// "清空旧段再追加一段"与 uninstall 的"删段"共用——install 恒收敛为恰一段，
/// 不做逐段替换（多段旧文件会残留多段输出）。
/// marker 对由调用方传入（generate claude-md 复用，行为同构）。
/// 段删除后顺带清「孤立 END 残行」——历史版本
/// 算法曾可能留下无 START 配对、恰等于 END 常量的行；那是灵台产物非用户
/// 手写内容，清之安全且永不增长。逐行 trim 整行比较（行内含 marker 的
/// 普通行不动）；段内 END 已随段删除不会双重处理；尾空行收口保持在过滤
/// 之后执行（残行剔除后新暴露的文件尾空行一并收口）。
pub(crate) fn strip_marker_sections(
    text: &str,
    start_marker: &str,
    end_marker: &str,
    path: &Path,
) -> Result<(String, bool)> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut removed = false;
    loop {
        let Some(s) = rest.find(start_marker) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..s]);
        let e = find_marker_end(rest, s, end_marker, start_marker, path)?;
        let mut e = e + end_marker.len();
        if rest[e..].starts_with('\n') {
            e += 1; // 段尾紧随换行一并删除
        }
        rest = &rest[e..];
        removed = true;
    }
    let mut filtered = String::with_capacity(out.len());
    for line in out.split_inclusive('\n') {
        if line.trim() == end_marker {
            continue; // 孤立 END 残行剔除（含其行尾换行）
        }
        filtered.push_str(line);
    }
    out = filtered;
    if removed {
        while out.ends_with("\n\n") {
            out.pop();
        }
    }
    Ok((out, removed))
}

/// 写 hooks 三脚本到 ~/.lingtai/hooks/*.sh（0755，内容 = 仓库 integrations/
/// claude-code/hooks/ 逐字节），注册 ~/.claude.json mcpServers.lingtai
/// （stdio 或直连条目，按 mode），merge ~/.claude/settings.json hooks 三段
/// （幂等），替换 ~/.claude/CLAUDE.md 的 marker 段。返回动作描述行。
pub(crate) fn install_claude_code(
    home: &Path,
    exe_path: &Path,
    mode: &InstallMode,
) -> Result<Vec<String>> {
    let mut lines = Vec::new();

    // 1) hooks 三脚本逐字节落盘（unix 0755；非 unix 不设位）
    let hooks_dir = claude_hooks_dir(home);
    fs::create_dir_all(&hooks_dir)
        .with_context(|| format!("创建目录 {} 失败", hooks_dir.display()))?;
    for (name, src) in CLAUDE_HOOK_SCRIPTS {
        let script_path = hooks_dir.join(name);
        fs::write(&script_path, src)
            .with_context(|| format!("写入 {} 失败", script_path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755))
                .with_context(|| format!("设置权限 {} 失败", script_path.display()))?;
        }
        lines.push(ctf(
            "install.line.hooks_scripts",
            &[("path", &script_path.display().to_string())],
        ));
    }

    // 2) ~/.claude.json：注册 mcpServers.lingtai（stdio 或直连条目，按
    //    mode）。此文件可能是 Claude Code 的巨大状态文件，只动这一个键，
    //    其余内容 round-trip 保留
    let cj_path = claude_json_path(home);
    let mut cj = read_json_for_merge(&cj_path)?;
    ensure_object_key(&cj, "mcpServers", &cj_path)?;
    cj["mcpServers"]["lingtai"] = match mode {
        InstallMode::Gateway => serde_json::json!({
            "command": exe_path.display().to_string(),
            "args": ["local"],
        }),
        InstallMode::Direct {
            url,
            with_token: true,
        } => serde_json::json!({
            "type": "http",
            "url": url,
            "headers": {"Authorization": "Bearer ${LINGTAI_TOKEN}"},
        }),
        InstallMode::Direct { url, .. } => serde_json::json!({
            "type": "http",
            "url": url,
        }),
    };
    write_json_pretty(&cj_path, &cj)?;
    lines.push(ctf(
        "install.line.mcp_json",
        &[
            ("path", &cj_path.display().to_string()),
            ("detail", &mode.detail("stdio: lingtai local")),
        ],
    ));

    // 3) ~/.claude/settings.json：hooks 三事件 merge——先剥同段内我们的旧
    //    条目（剥空 wrapper 丢弃、用户条目保留）再追加我们的 wrapper，幂等
    let sj_path = claude_settings_path(home);
    let mut sj = read_json_for_merge(&sj_path)?;
    ensure_object_key(&sj, "hooks", &sj_path)?;
    if sj.get("hooks").is_none() {
        sj["hooks"] = serde_json::json!({});
    }
    let hooks_obj = sj.get_mut("hooks").unwrap().as_object_mut().unwrap();
    let hooks_prefix = claude_hooks_prefix(home);
    for (event, script, matcher) in CLAUDE_HOOK_EVENTS {
        let command = format!("bash {}", hooks_dir.join(script).display());
        let mut wrapper = serde_json::json!({
            "hooks": [{ "type": "command", "command": command }],
        });
        if let Some(m) = matcher {
            wrapper["matcher"] = serde_json::json!(m);
        }
        if hooks_obj.contains_key(event) {
            let arr = hooks_obj
                .get_mut(event)
                .unwrap()
                .as_array_mut()
                .with_context(|| {
                    format!(
                        "{} 的 hooks.{event} 不是 JSON 数组，拒绝 merge 写入",
                        sj_path.display()
                    )
                })?;
            strip_ours_from_hook_wrappers(arr, &hooks_prefix);
            arr.push(wrapper);
        } else {
            hooks_obj.insert(event.to_string(), serde_json::json!([wrapper]));
        }
    }
    write_json_pretty(&sj_path, &sj)?;
    lines.push(ctf(
        "install.line.hooks_cfg",
        &[("path", &sj_path.display().to_string())],
    ));

    // 4) ~/.claude/CLAUDE.md：marker 段收敛——含 marker 先清空全部旧段（未
    //    闭合段报错），再统一走追加路径落恰一段（brief 公式
    //    `\n{START}\n{SPEC}\n{END}\n`），幂等安装器语义 = 恒一段
    let md_path = claude_md_path(home);
    let existing = read_or_empty(&md_path)?;
    let base = if existing.contains(MEMORY_SPEC_MARKER_START) {
        strip_marker_sections(
            &existing,
            MEMORY_SPEC_MARKER_START,
            MEMORY_SPEC_MARKER_END,
            &md_path,
        )?
        .0
    } else {
        existing
    };
    // 尾部空行归一为恰好一个空行作段间分隔后追加（空文件不补前导空行）
    let mut new_md = base;
    while new_md.ends_with("\n\n") {
        new_md.pop();
    }
    if !new_md.is_empty() {
        if !new_md.ends_with('\n') {
            new_md.push('\n');
        }
        new_md.push('\n');
    }
    let block = format!("{MEMORY_SPEC_MARKER_START}\n{MEMORY_SPEC}\n{MEMORY_SPEC_MARKER_END}");
    new_md.push_str(&block);
    new_md.push('\n');
    write_text(&md_path, &new_md)?;
    lines.push(ctf(
        "install.line.memspec",
        &[("path", &md_path.display().to_string())],
    ));

    Ok(lines)
}

/// 删 ~/.claude.json 的 mcpServers.lingtai 键。文件缺失/键缺失/mcpServers
/// 非对象 = 幂等无操作（不重写文件）；JSON 解析失败报错带路径上下文。
fn uninstall_claude_mcp(home: &Path) -> Result<Option<String>> {
    // 收口进 uninstall_json_mcp_entry（行为/文案零漂移），Option 形仅
    // 适配四件套聚合（[].is_empty() → None，取首行动作行）
    uninstall_json_mcp_entry(&claude_json_path(home), &["mcpServers"]).map(|mut lines| {
        if lines.is_empty() {
            None
        } else {
            Some(lines.remove(0))
        }
    })
}

/// 过滤 ~/.claude/settings.json hooks 三事件中我们的内层条目（与 install
/// merge 同一谓词同源；剥空 wrapper 丢弃；过滤后空数组保留）。文件缺失/
/// 无我们的条目 = 幂等无操作（不重写文件）。
fn uninstall_claude_hooks_settings(home: &Path) -> Result<Option<String>> {
    let path = claude_settings_path(home);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(anyhow::Error::new(e).context(format!("读取 {} 失败", path.display())));
        }
    };
    let mut v: serde_json::Value = serde_json::from_str(&raw).with_context(|| {
        format!(
            "解析 {} 失败（JSON 损坏，请手工修复后重试）",
            path.display()
        )
    })?;
    let hooks_prefix = claude_hooks_prefix(home);
    let mut changed = false;
    if let Some(events) = v.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        for (event, _, _) in CLAUDE_HOOK_EVENTS {
            if let Some(arr) = events.get_mut(event).and_then(|x| x.as_array_mut()) {
                changed |= strip_ours_from_hook_wrappers(arr, &hooks_prefix);
            }
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut out = serde_json::to_string_pretty(&v)
        .with_context(|| format!("序列化 {} 失败", path.display()))?;
    out.push('\n');
    write_text(&path, &out)?;
    Ok(Some(ctf(
        "install.line.hooks_unreg",
        &[("path", &path.display().to_string())],
    )))
}

/// 删 ~/.claude/CLAUDE.md 的 marker 段（与 install 清空旧段共用
/// strip_marker_sections：含段尾紧随换行；文件尾残留分隔空行收口为单换行）。
/// 文件缺失/无 marker 段 = 幂等无操作（不重写文件）。
fn uninstall_claude_md(home: &Path) -> Result<Option<String>> {
    let path = claude_md_path(home);
    let existing = read_or_empty(&path)?;
    let (out, removed) = strip_marker_sections(
        &existing,
        MEMORY_SPEC_MARKER_START,
        MEMORY_SPEC_MARKER_END,
        &path,
    )?;
    if !removed {
        return Ok(None);
    }
    write_text(&path, &out)?;
    Ok(Some(ctf(
        "install.line.memspec_unreg",
        &[("path", &path.display().to_string())],
    )))
}

/// 删 ~/.lingtai/hooks 目录（含三脚本）。不存在 = 幂等无操作。
fn uninstall_claude_hooks_dir(home: &Path) -> Result<Option<String>> {
    let dir = claude_hooks_dir(home);
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(Some(ctf(
            "install.line.hooks_dir_unreg",
            &[("path", &dir.display().to_string())],
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow::Error::new(e).context(format!("删除 {} 失败", dir.display()))),
    }
}

/// 对称移除：.claude.json mcpServers.lingtai 键、settings.json hooks 三段
/// 中我们的条目、CLAUDE.md marker 段、~/.lingtai/hooks/ 目录。返回动作描述行。
pub(crate) fn uninstall_claude_code(home: &Path) -> Result<Vec<String>> {
    let mut lines = Vec::new();
    for line in [
        uninstall_claude_mcp(home)?,
        uninstall_claude_hooks_settings(home)?,
        uninstall_claude_md(home)?,
        uninstall_claude_hooks_dir(home)?,
    ]
    .into_iter()
    .flatten()
    {
        lines.push(line);
    }
    Ok(lines)
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
