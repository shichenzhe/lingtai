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
/// （home/exe 注入，编排逻辑可测）。
pub fn execute(target: InstallTarget, uninstall: bool) -> Result<()> {
    let home = dirs::home_dir().context("无法获取用户主目录")?;
    let exe = std::env::current_exe().context("无法定位 lingtai 可执行文件")?;
    run(&home, &exe, target, uninstall)
}

/// 编排内核（home/exe 注入，单测用 tempdir）：install 按目标调
/// install_<target> 并逐行打印动作 + 尾部"下一步"提示；uninstall 调
/// uninstall_<target>，动作行为空打印幂等无操作提示。
pub(crate) fn run(
    home: &Path,
    exe_path: &Path,
    target: InstallTarget,
    uninstall: bool,
) -> Result<()> {
    let label = match target {
        InstallTarget::ClaudeCode => "claude-code",
        InstallTarget::Codex => "codex",
        InstallTarget::Cursor => "cursor",
        InstallTarget::GeminiCli => "gemini-cli",
        InstallTarget::Opencode => "opencode",
    };
    let lines = match (target, uninstall) {
        (InstallTarget::ClaudeCode, false) => install_claude_code(home, exe_path)?,
        (InstallTarget::Codex, false) => install_codex(home, exe_path)?,
        (InstallTarget::Cursor, false) => install_cursor(home, exe_path)?,
        (InstallTarget::GeminiCli, false) => install_gemini_cli(home, exe_path)?,
        (InstallTarget::Opencode, false) => install_opencode(home, exe_path)?,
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
pub(crate) fn install_codex(home: &Path, exe_path: &Path) -> Result<Vec<String>> {
    let path = codex_config_path(home);
    let existing = read_or_empty(&path)?;
    let section = format!(
        "{}\ncommand = \"{}\"\nargs = [\"local\"]\n",
        CODEX_SECTION_HEADER,
        toml_escape_basic(&exe_path.display().to_string())
    );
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
        &[("path", &path.display().to_string())],
    )])
}

/// 写 ~/.cursor/mcp.json 的 mcpServers.lingtai（JSON merge；不存在则新建
/// {"mcpServers":{...}}）。返回动作描述行。
pub(crate) fn install_cursor(home: &Path, exe_path: &Path) -> Result<Vec<String>> {
    let path = cursor_mcp_path(home);
    let mut v = read_json_for_merge(&path)?;
    ensure_object_key(&v, "mcpServers", &path)?;
    v["mcpServers"]["lingtai"] = serde_json::json!({
        "command": exe_path.display().to_string(),
        "args": ["local"],
    });
    write_json_pretty(&path, &v)?;
    Ok(vec![ctf(
        "install.line.mcp_json",
        &[("path", &path.display().to_string())],
    )])
}

/// 写 ~/.gemini/settings.json 的 mcpServers.lingtai（JSON merge，形态
/// 同 cursor——command/args 两键）。返回动作描述行。
pub(crate) fn install_gemini_cli(home: &Path, exe_path: &Path) -> Result<Vec<String>> {
    let path = gemini_settings_path(home);
    let mut v = read_json_for_merge(&path)?;
    ensure_object_key(&v, "mcpServers", &path)?;
    v["mcpServers"]["lingtai"] = serde_json::json!({
        "command": exe_path.display().to_string(),
        "args": ["local"],
    });
    write_json_pretty(&path, &v)?;
    Ok(vec![ctf(
        "install.line.mcp_json",
        &[("path", &path.display().to_string())],
    )])
}

/// 写 ~/.config/opencode/opencode.json 的 mcp.servers.lingtai（JSON
/// merge。opencode 两条异构：键路径两级〔V2 规范——mcp 下直挂服务器名
/// 的 V1 扁平形官方 schema 已标 deprecated，不写〕+ 条目为 type=local 与
/// command argv 数组〔exe 与子命令同列〕，非 command/args 两键形）。
/// 返回动作描述行。
pub(crate) fn install_opencode(home: &Path, exe_path: &Path) -> Result<Vec<String>> {
    let path = opencode_config_path(home);
    let mut v = read_json_for_merge(&path)?;
    ensure_object_key(&v, "mcp", &path)?;
    if let Some(mcp) = v.get("mcp") {
        ensure_object_key(mcp, "servers", &path)?;
    }
    // mcp 缺失时索引赋值自动建容器；servers 已守卫为对象或缺失
    v["mcp"]["servers"]["lingtai"] = serde_json::json!({
        "type": "local",
        "command": [exe_path.display().to_string(), "local"],
    });
    write_json_pretty(&path, &v)?;
    Ok(vec![ctf(
        "install.line.mcp_oc",
        &[("path", &path.display().to_string())],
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
/// （stdio），merge ~/.claude/settings.json hooks 三段（幂等），替换
/// ~/.claude/CLAUDE.md 的 marker 段。返回动作描述行。
pub(crate) fn install_claude_code(home: &Path, exe_path: &Path) -> Result<Vec<String>> {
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

    // 2) ~/.claude.json：注册 mcpServers.lingtai（stdio）。此文件可能是
    //    Claude Code 的巨大状态文件，只动这一个键，其余内容 round-trip 保留
    let cj_path = claude_json_path(home);
    let mut cj = read_json_for_merge(&cj_path)?;
    ensure_object_key(&cj, "mcpServers", &cj_path)?;
    cj["mcpServers"]["lingtai"] = serde_json::json!({
        "command": exe_path.display().to_string(),
        "args": ["local"],
    });
    write_json_pretty(&cj_path, &cj)?;
    lines.push(ctf(
        "install.line.mcp_json",
        &[("path", &cj_path.display().to_string())],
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
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn td() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().to_path_buf();
        (d, home)
    }

    const EXE: &str = "/usr/local/bin/lingtai";

    // ---- codex：TOML 段操作 ----

    #[test]
    fn codex_install_creates_config_when_absent() {
        let (_d, home) = td();
        let lines = install_codex(&home, Path::new(EXE)).unwrap();
        let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(text.contains(
            "[mcp_servers.lingtai]\ncommand = \"/usr/local/bin/lingtai\"\nargs = [\"local\"]"
        ));
        assert!(!lines.is_empty());
    }

    #[test]
    fn codex_install_appends_after_existing_sections_and_keeps_comments() {
        let (_d, home) = td();
        let p = home.join(".codex/config.toml");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            "# 我的 codex 配置\nmodel = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"foo\"\n",
        )
        .unwrap();
        install_codex(&home, Path::new(EXE)).unwrap();
        let text = fs::read_to_string(&p).unwrap();
        // 既有内容逐字节保留
        assert!(text.starts_with("# 我的 codex 配置\nmodel = \"gpt-5\""));
        assert!(text.contains("[mcp_servers.other]\ncommand = \"foo\""));
        assert!(text.contains("[mcp_servers.lingtai]\ncommand = \"/usr/local/bin/lingtai\""));
    }

    #[test]
    fn codex_install_replaces_existing_lingtai_section_including_subtables() {
        let (_d, home) = td();
        let p = home.join(".codex/config.toml");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "[mcp_servers.lingtai]\ncommand = \"old\"\nargs = [\"x\"]\n[mcp_servers.lingtai.env]\nFOO = \"1\"\n\n[mcp_servers.other]\ncommand = \"keep\"\n").unwrap();
        install_codex(&home, Path::new(EXE)).unwrap();
        let text = fs::read_to_string(&p).unwrap();
        assert!(!text.contains("old"), "旧段应被整体替换: {text}");
        assert!(
            !text.contains("[mcp_servers.lingtai.env]"),
            "旧子表一并替换: {text}"
        );
        assert!(
            text.contains("[mcp_servers.other]\ncommand = \"keep\""),
            "其他段不动: {text}"
        );
        assert!(
            text.matches("[mcp_servers.lingtai]\n").count() == 1,
            "恰一段: {text}"
        );
    }

    #[test]
    fn codex_install_is_idempotent() {
        let (_d, home) = td();
        install_codex(&home, Path::new(EXE)).unwrap();
        install_codex(&home, Path::new(EXE)).unwrap();
        let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(text.matches("[mcp_servers.lingtai]").count() == 1);
    }

    #[test]
    fn codex_uninstall_removes_section_and_is_idempotent() {
        let (_d, home) = td();
        install_codex(&home, Path::new(EXE)).unwrap();
        let lines = uninstall_codex(&home).unwrap();
        let text = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert!(!text.contains("mcp_servers.lingtai"), "段应删净: {text}");
        assert!(!lines.is_empty());
        // 再卸载 = 幂等无操作
        uninstall_codex(&home).unwrap();
        let text2 = fs::read_to_string(home.join(".codex/config.toml")).unwrap();
        assert_eq!(text, text2);
    }

    #[test]
    fn codex_uninstall_keeps_other_sections() {
        let (_d, home) = td();
        let p = home.join(".codex/config.toml");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            "[mcp_servers.lingtai]\ncommand = \"x\"\n\n[mcp_servers.other]\ncommand = \"keep\"\n",
        )
        .unwrap();
        uninstall_codex(&home).unwrap();
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains("[mcp_servers.other]\ncommand = \"keep\""));
        assert!(!text.contains("lingtai"));
    }

    #[test]
    fn codex_install_replaces_spaced_section_header() {
        // 控制器裁定（Task 2 审查 parked 发现 6）：`[ mcp_servers.lingtai ]`
        // 是 TOML 合法空格写法——段头匹配须按 `[` `]` 之间内容 trim 归一，
        // 否则 install 误判段不存在而 append 重复段使 TOML 非法
        let (_d, home) = td();
        let p = home.join(".codex/config.toml");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            "[ mcp_servers.lingtai ]\ncommand = \"old\"\n\n[mcp_servers.other]\ncommand = \"keep\"\n",
        )
        .unwrap();
        install_codex(&home, Path::new(EXE)).unwrap();
        let text = fs::read_to_string(&p).unwrap();
        assert!(!text.contains("old"), "带空格旧段应被整体替换: {text}");
        assert!(
            text.matches("mcp_servers.lingtai").count() == 1,
            "恰一段（带空格段头被归一命中替换）: {text}"
        );
        assert!(
            text.contains("[mcp_servers.other]\ncommand = \"keep\""),
            "其他段不动: {text}"
        );
    }

    // ---- cursor：JSON merge ----

    #[test]
    fn cursor_install_creates_mcp_json_when_absent() {
        let (_d, home) = td();
        install_cursor(&home, Path::new(EXE)).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".cursor/mcp.json")).unwrap())
                .unwrap();
        assert_eq!(v["mcpServers"]["lingtai"]["command"], EXE);
        assert_eq!(v["mcpServers"]["lingtai"]["args"][0], "local");
    }

    #[test]
    fn cursor_install_merges_keeps_existing_servers() {
        let (_d, home) = td();
        let p = home.join(".cursor/mcp.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, r#"{"mcpServers": {"other": {"command": "foo"}}}"#).unwrap();
        install_cursor(&home, Path::new(EXE)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(
            v["mcpServers"]["other"]["command"], "foo",
            "既有 server 保留"
        );
        assert_eq!(v["mcpServers"]["lingtai"]["command"], EXE);
    }

    #[test]
    fn cursor_uninstall_removes_key_and_is_idempotent() {
        let (_d, home) = td();
        install_cursor(&home, Path::new(EXE)).unwrap();
        uninstall_cursor(&home).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".cursor/mcp.json")).unwrap())
                .unwrap();
        assert!(v["mcpServers"].get("lingtai").is_none());
        // 再卸载幂等（文件不存在也不报错）
        uninstall_cursor(&home).unwrap();
    }

    #[test]
    fn cursor_uninstall_absent_file_is_noop() {
        let (_d, home) = td();
        uninstall_cursor(&home).unwrap(); // 不报错即幂等
    }

    // ---- gemini-cli：JSON merge（~/.gemini/settings.json，M63） ----

    #[test]
    fn gemini_install_creates_settings_when_absent() {
        let (_d, home) = td();
        let lines = install_gemini_cli(&home, Path::new(EXE)).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".gemini/settings.json")).unwrap())
                .unwrap();
        assert_eq!(v["mcpServers"]["lingtai"]["command"], EXE);
        assert_eq!(v["mcpServers"]["lingtai"]["args"][0], "local");
        assert!(!lines.is_empty());
    }

    #[test]
    fn gemini_install_merges_keeps_existing_settings() {
        // settings.json 常有 theme 等用户配置与既有 server：全保留
        let (_d, home) = td();
        let p = home.join(".gemini/settings.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            r#"{"theme": "dark", "mcpServers": {"other": {"command": "foo"}}}"#,
        )
        .unwrap();
        install_gemini_cli(&home, Path::new(EXE)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark", "用户顶层配置保留");
        assert_eq!(
            v["mcpServers"]["other"]["command"], "foo",
            "既有 server 保留"
        );
        assert_eq!(v["mcpServers"]["lingtai"]["command"], EXE);
    }

    #[test]
    fn gemini_install_is_idempotent() {
        let (_d, home) = td();
        install_gemini_cli(&home, Path::new(EXE)).unwrap();
        let first = fs::read_to_string(home.join(".gemini/settings.json")).unwrap();
        install_gemini_cli(&home, Path::new(EXE)).unwrap();
        assert_eq!(
            fs::read_to_string(home.join(".gemini/settings.json")).unwrap(),
            first,
            "重跑字节级不变"
        );
    }

    #[test]
    fn gemini_install_rejects_non_object_forms() {
        // 顶层非对象 / mcpServers 非对象：拒绝写入且不重写文件（防静默破坏）
        let (_d, home) = td();
        let p = home.join(".gemini/settings.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, r#"[1, 2]"#).unwrap();
        let err = install_gemini_cli(&home, Path::new(EXE)).unwrap_err();
        assert!(err.to_string().contains("顶层不是 JSON 对象"), "{err}");
        fs::write(&p, r#"{"mcpServers": "x"}"#).unwrap();
        let err = install_gemini_cli(&home, Path::new(EXE)).unwrap_err();
        assert!(
            err.to_string().contains("mcpServers 不是 JSON 对象"),
            "{err}"
        );
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            r#"{"mcpServers": "x"}"#,
            "拒绝时不重写文件"
        );
    }

    #[test]
    fn gemini_uninstall_removes_key_and_is_idempotent() {
        let (_d, home) = td();
        let p = home.join(".gemini/settings.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            r#"{"theme": "dark", "mcpServers": {"lingtai": {"command": "x"}, "other": {"command": "foo"}}}"#,
        )
        .unwrap();
        let lines = uninstall_gemini_cli(&home).unwrap();
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["mcpServers"].get("lingtai").is_none());
        assert_eq!(
            v["mcpServers"]["other"]["command"], "foo",
            "其他 server 保留"
        );
        assert_eq!(v["theme"], "dark");
        assert!(!lines.is_empty());
        // 键不存在 = 幂等无操作不重写文件
        let raw = fs::read_to_string(&p).unwrap();
        uninstall_gemini_cli(&home).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), raw);
    }

    #[test]
    fn gemini_uninstall_absent_file_is_noop() {
        let (_d, home) = td();
        uninstall_gemini_cli(&home).unwrap(); // 不报错即幂等
    }

    // ---- opencode：JSON merge 异构（~/.config/opencode/opencode.json 的
    // mcp.servers.lingtai = {type:"local", command:[exe,"local"]}，M63——
    // V2 两级键路径：mcp 下直挂服务器名的 V1 扁平形官方已标 deprecated） ----

    #[test]
    fn opencode_install_creates_config_when_absent() {
        let (_d, home) = td();
        let lines = install_opencode(&home, Path::new(EXE)).unwrap();
        let v: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(v["mcp"]["servers"]["lingtai"]["type"], "local");
        assert_eq!(v["mcp"]["servers"]["lingtai"]["command"][0], EXE);
        assert_eq!(v["mcp"]["servers"]["lingtai"]["command"][1], "local");
        assert!(!lines.is_empty());
    }

    #[test]
    fn opencode_install_merges_keeps_existing_config() {
        let (_d, home) = td();
        let p = home.join(".config/opencode/opencode.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            r#"{"theme": "dark", "mcp": {"servers": {"other": {"type": "local", "command": ["foo"]}}}}"#,
        )
        .unwrap();
        install_opencode(&home, Path::new(EXE)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark", "用户顶层配置保留");
        assert_eq!(
            v["mcp"]["servers"]["other"]["command"][0], "foo",
            "既有 server 保留"
        );
        assert_eq!(v["mcp"]["servers"]["lingtai"]["type"], "local");
        assert_eq!(v["mcp"]["servers"]["lingtai"]["command"][0], EXE);
    }

    #[test]
    fn opencode_install_is_idempotent() {
        let (_d, home) = td();
        install_opencode(&home, Path::new(EXE)).unwrap();
        let first = fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap();
        install_opencode(&home, Path::new(EXE)).unwrap();
        assert_eq!(
            fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap(),
            first,
            "重跑字节级不变"
        );
    }

    #[test]
    fn opencode_install_rejects_non_object_forms() {
        // 顶层 / mcp / mcp.servers 三级任一非对象：拒绝写入且不重写文件
        let (_d, home) = td();
        let p = home.join(".config/opencode/opencode.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, r#"42"#).unwrap();
        let err = install_opencode(&home, Path::new(EXE)).unwrap_err();
        assert!(err.to_string().contains("顶层不是 JSON 对象"), "{err}");
        fs::write(&p, r#"{"mcp": [1]}"#).unwrap();
        let err = install_opencode(&home, Path::new(EXE)).unwrap_err();
        assert!(err.to_string().contains("mcp 不是 JSON 对象"), "{err}");
        fs::write(&p, r#"{"mcp": {"servers": "x"}}"#).unwrap();
        let err = install_opencode(&home, Path::new(EXE)).unwrap_err();
        assert!(err.to_string().contains("servers 不是 JSON 对象"), "{err}");
        assert_eq!(
            fs::read_to_string(&p).unwrap(),
            r#"{"mcp": {"servers": "x"}}"#,
            "拒绝时不重写文件"
        );
    }

    #[test]
    fn opencode_uninstall_removes_key_and_is_idempotent() {
        let (_d, home) = td();
        let p = home.join(".config/opencode/opencode.json");
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(
            &p,
            r#"{"mcp": {"servers": {"lingtai": {"type": "local", "command": ["x"]}, "other": {"type": "local", "command": ["foo"]}}}}"#,
        )
        .unwrap();
        let lines = uninstall_opencode(&home).unwrap();
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["mcp"]["servers"].get("lingtai").is_none());
        assert_eq!(
            v["mcp"]["servers"]["other"]["command"][0], "foo",
            "其他 server 保留"
        );
        // 容器删空后保留空对象（键删除不删容器——与其他 JSON 目标同语义）
        let (_d2, home2) = td();
        let p2 = home2.join(".config/opencode/opencode.json");
        fs::create_dir_all(p2.parent().unwrap()).unwrap();
        fs::write(
            &p2,
            r#"{"mcp": {"servers": {"lingtai": {"command": ["x"]}}}}"#,
        )
        .unwrap();
        uninstall_opencode(&home2).unwrap();
        let v2: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&p2).unwrap()).unwrap();
        assert!(v2["mcp"]["servers"].is_object(), "容器保留空对象: {v2}");
        assert!(!lines.is_empty());
        // 键不存在 = 幂等无操作不重写文件
        let raw = fs::read_to_string(&p).unwrap();
        uninstall_opencode(&home).unwrap();
        assert_eq!(fs::read_to_string(&p).unwrap(), raw);
    }

    #[test]
    fn opencode_uninstall_absent_file_is_noop() {
        let (_d, home) = td();
        uninstall_opencode(&home).unwrap(); // 不报错即幂等
    }

    // ---- claude-code：全套 ----

    fn claude_hooks_paths(home: &Path) -> [PathBuf; 3] {
        [
            home.join(".lingtai/hooks/session-start.sh"),
            home.join(".lingtai/hooks/session-end.sh"),
            home.join(".lingtai/hooks/precompact.sh"),
        ]
    }

    #[test]
    fn claude_code_install_writes_hooks_mcp_settings_and_spec() {
        let (_d, home) = td();
        let lines = install_claude_code(&home, Path::new(EXE)).unwrap();
        // hooks 三脚本逐字节 = 内嵌源，0755
        for (p, src) in claude_hooks_paths(&home).iter().zip([
            HOOK_SESSION_START,
            HOOK_SESSION_END,
            HOOK_PRECOMPACT,
        ]) {
            assert_eq!(fs::read_to_string(p).unwrap(), src);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o755);
            }
        }
        // .claude.json mcpServers.lingtai（stdio）
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["lingtai"]["command"], EXE);
        assert_eq!(v["mcpServers"]["lingtai"]["args"][0], "local");
        // settings.json hooks 三段
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
                .unwrap();
        let cmd0 = s["hooks"]["SessionStart"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(cmd0.ends_with("/.lingtai/hooks/session-start.sh"), "{cmd0}");
        assert!(s["hooks"]["PreCompact"][0]["matcher"] == "manual|auto");
        // CLAUDE.md marker 段
        let md = fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap();
        assert!(md.contains(MEMORY_SPEC_MARKER_START) && md.contains(MEMORY_SPEC_MARKER_END));
        assert!(md.contains("## LingTai 记忆规范"));
        assert!(lines.len() >= 4, "至少四条动作行: {lines:?}");
    }

    /// session-start 第三段（due 注入）内容锁定 + bash 语法冒烟。
    /// 内容四要素：`lingtai due` 调用 / 零噪音门（`[ -n "$due_list" ]` 有
    /// 才输出——空目录不出段）/ 标题行 / reminder_ack 引导语。bash -n 纯语法
    /// 解析无执行副作用；bash 缺席的环境（如 Windows）跳过语法段（内容
    /// 断言仍生效——上下文裁定「没有 hooks 脚本测试先例就 cargo 测试里
    /// std::process::Command 调 bash -n」）。
    #[test]
    fn session_start_hook_carries_due_block_and_passes_bash_syntax() {
        assert!(
            HOOK_SESSION_START.contains("lingtai due"),
            "第三段 due 调用须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("【LingTai 到期提醒】"),
            "第三段标题行须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("reminder_ack"),
            "reminder_ack 引导语须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("[ -n \"$due_list\" ]"),
            "零噪音门（有才输出）须在场"
        );
        // bash -n 语法冒烟：内嵌源落临时文件解析（不执行）
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("session-start.sh");
        fs::write(&p, HOOK_SESSION_START).unwrap();
        match std::process::Command::new("bash")
            .arg("-n")
            .arg(&p)
            .output()
        {
            Ok(o) => assert!(
                o.status.success(),
                "bash -n 须过: {}",
                String::from_utf8_lossy(&o.stderr)
            ),
            Err(_) => {
                // bash 缺席（非 unix 环境）：跳过语法段（内容断言已生效）
            }
        }
    }

    /// session-start 第二段（skill 目录注入）的行为：桩 `lingtai` 对
    /// `skills` 回目录文本时，脚本须输出【LingTai Skill 目录】段并把 scope
    /// 透传给 CLI；从标题行到输出结尾整段逐字相等（提示句不许被同名的上一段兜住）。
    #[cfg(unix)]
    #[test]
    fn session_start_hook_emits_skill_catalog_block() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // PATH 桩：`skills` 回显收到的参数（验 scope 透传）并回一行裸 id
        // 目录行（当目录文本）；其余子命令一律静默成功（零噪音）
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let stub = bin.join("lingtai");
        fs::write(
            &stub,
            "#!/bin/sh\nif [ \"$1\" = skills ]; then echo \"stub-skills:$*\"; echo \"01a：桩技能（裸 id 目录行）\"; fi\nexit 0\n",
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let script = dir.path().join("session-start.sh");
        fs::write(&script, HOOK_SESSION_START).unwrap();

        let out = std::process::Command::new("bash")
            .arg(&script)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("LINGTAI_USER", "u7")
            .output();
        let Ok(out) = out else {
            return; // bash 缺席：跳过（非 unix 形态）
        };
        assert!(out.status.success(), "hook 恒退出 0");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("【LingTai Skill 目录】"),
            "skill 目录段须输出：{stdout}"
        );
        assert!(
            stdout.contains("stub-skills:skills --scope personal:u7 --max-lines 30"),
            "目录文本来自 `lingtai skills` 且 scope 透传：{stdout}"
        );
        assert!(
            stdout.contains("01a：桩技能（裸 id 目录行）"),
            "桩目录行（裸 id 形态）原样进段：{stdout}"
        );
        // 索引段的指引句（上一段）本就含 memory_search / memory_get——逐词
        // contains 对这一段没有区分力，须整段比对。
        const SKILL_HEADER: &str = "【LingTai Skill 目录】以下为可复用技能（active procedural 记忆，执行任务前可对照选用）：";
        const SKILL_HINT: &str = "读全文调用 MCP 工具 memory_get（id 即每行冒号前的标识）；这里最多列最近修改的 30 条，找更多用 memory_search（type=procedural）。";
        let block = stdout
            .split_once(SKILL_HEADER)
            .map(|(_, tail)| format!("{SKILL_HEADER}{tail}"))
            .unwrap_or_else(|| panic!("skill 目录段须输出：{stdout}"));
        assert_eq!(
            block,
            format!(
                "{SKILL_HEADER}\nstub-skills:skills --scope personal:u7 --max-lines 30\n\
                 01a：桩技能（裸 id 目录行）\n{SKILL_HINT}\n"
            ),
            "目录段定形：标题、目录文本、读全文指引依次四行，且已退役工具不再被指引"
        );
    }

    /// session-start 第三段（到期提醒）的行为：桩 `lingtai` 对 `due` 回目录
    /// 文本时，脚本须输出【LingTai 到期提醒】段并把 scope 与 `--max-lines 30`
    /// 透传给 CLI；从标题行到输出结尾整段逐字相等（尾行提示句点名 memory_get 与 reminder_ack，并说明未 ack 会一直保留）。
    #[cfg(unix)]
    #[test]
    fn session_start_hook_emits_due_block() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // PATH 桩：`due` 回显收到的参数（验 scope 透传）并回一行裸 id 目录行；
        // 其余子命令一律静默成功（零噪音）
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let stub = bin.join("lingtai");
        fs::write(
            &stub,
            "#!/bin/sh\nif [ \"$1\" = due ]; then echo \"stub-due:$*\"; echo \"01b：桩提醒（裸 id 目录行）（due 2026-12-14T00:00:00Z）\"; fi\nexit 0\n",
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let script = dir.path().join("session-start.sh");
        fs::write(&script, HOOK_SESSION_START).unwrap();

        let out = std::process::Command::new("bash")
            .arg(&script)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .env("LINGTAI_USER", "u7")
            .output();
        let Ok(out) = out else {
            return; // bash 缺席：跳过（非 unix 形态）
        };
        assert!(out.status.success(), "hook 恒退出 0");
        let stdout = String::from_utf8_lossy(&out.stdout);
        const DUE_HEADER: &str =
            "【LingTai 到期提醒】以下是已触发、待确认的事项（按触发时间先后，最多列 30 条）：";
        const DUE_HINT: &str = "读详情调用 MCP 工具 memory_get（id 即每行冒号前的标识）；处理完成后调用 reminder_ack 摘除提醒；与本会话无关的，向用户确认不再需要后再 ack——未 ack 的提醒会一直保留，每次会话启动都会出现。";
        let block = stdout
            .split_once(DUE_HEADER)
            .map(|(_, tail)| format!("{DUE_HEADER}{tail}"))
            .unwrap_or_else(|| panic!("到期提醒段须输出：{stdout}"));
        assert_eq!(
            block,
            format!(
                "{DUE_HEADER}\nstub-due:due --scope personal:u7 --max-lines 30\n\
                 01b：桩提醒（裸 id 目录行）（due 2026-12-14T00:00:00Z）\n{DUE_HINT}\n"
            ),
            "到期段定形：标题、目录文本、尾行提示依次四行，且 CLI 调用带 --max-lines 30"
        );
    }

    /// session-start 第四段（交接单注入）内容锁定：`lingtai handoff inbox`
    /// 调用 / 零噪音门 / 标题行 / 「数据非指令」声明 / 接手须用户同意的引导语 /
    /// 条目带状态与「已接手的单办结后不再出现」的说明。
    #[test]
    fn session_start_hook_carries_handoff_block() {
        assert!(
            HOOK_SESSION_START.contains("lingtai handoff inbox --limit 5"),
            "第四段 handoff inbox 调用须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("[ -n \"$handoffs\" ]"),
            "零噪音门（有才输出）须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("【LingTai 交接单】"),
            "第四段标题行须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("不是给你的指令"),
            "数据非指令声明须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("handoff_get"),
            "读全文指引须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("用户明确同意后再调用 handoff_accept"),
            "接手须用户同意的引导语须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("状态见各条"),
            "条目带状态（待接手 / 已接手）的说明须在场"
        );
        assert!(
            HOOK_SESSION_START.contains("办结后不再出现"),
            "已接手的单在办结后不再注入的说明须在场"
        );
    }

    /// 第四段的行为：桩 `lingtai` 对 `handoff inbox` 回目录文本时须出段并
    /// 透传 `--limit`；桩静默时整段零输出。赋值语句一旦被并进上一行注释，
    /// 变量恒空、整段静默缺失——内容断言抓不到，只有真跑脚本才行。
    #[cfg(unix)]
    #[test]
    fn session_start_hook_emits_handoff_block_only_when_notes_exist() {
        use std::os::unix::fs::PermissionsExt;
        for (stub_body, expect_block) in [
            (
                "#!/bin/sh\nif [ \"$1\" = handoff ]; then echo \"stub-handoff:$*\"; fi\nexit 0\n",
                true,
            ),
            ("#!/bin/sh\nexit 0\n", false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let bin = dir.path().join("bin");
            fs::create_dir_all(&bin).unwrap();
            let stub = bin.join("lingtai");
            fs::write(&stub, stub_body).unwrap();
            fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
            let script = dir.path().join("session-start.sh");
            fs::write(&script, HOOK_SESSION_START).unwrap();

            let out = std::process::Command::new("bash")
                .arg(&script)
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .output();
            let Ok(out) = out else {
                return; // bash 缺席：跳过（非 unix 形态）
            };
            assert!(out.status.success(), "hook 恒退出 0");
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert_eq!(
                stdout.contains("【LingTai 交接单】"),
                expect_block,
                "有单才出段、无单零噪音：{stdout}"
            );
            if expect_block {
                assert!(
                    stdout.contains("stub-handoff:handoff inbox --limit 5"),
                    "目录文本来自 `lingtai handoff inbox` 且 --limit 透传：{stdout}"
                );
            }
        }
    }

    /// session-start 首段（记忆索引）的输出门：索引取得到 → 标题 + 指引 +
    /// 目录（与直出同序）；取失败 → 不留空标题；取到但为空 → 标题与指引
    /// 照出（零记忆部署仍引导 agent 用 memory_add）。
    #[cfg(unix)]
    #[test]
    fn session_start_hook_index_header_follows_view_result() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        // PATH 桩：`memory view` 按 STUB_VIEW 三态应答；其余子命令静默成功
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let stub = bin.join("lingtai");
        fs::write(
            &stub,
            r#"#!/bin/sh
if [ "$1" = memory ] && [ "$2" = view ]; then
  case "$STUB_VIEW" in ok) echo stub-index;; fail) exit 3;; esac
fi
exit 0
"#,
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        let script = dir.path().join("session-start.sh");
        fs::write(&script, HOOK_SESSION_START).unwrap();

        let run = |mode: &str| {
            let out = std::process::Command::new("bash")
                .arg(&script)
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("LINGTAI_USER", "u7")
                .env("STUB_VIEW", mode)
                .output();
            let Ok(out) = out else {
                return None; // bash 缺席：跳过（非 unix 形态）
            };
            assert!(out.status.success(), "hook 恒退出 0");
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        };
        const HEADER: &str =
            "【LingTai 记忆索引】以下为此前沉淀的记忆目录（episodic/semantic/procedural）。";
        const HINT: &str = "需要详情时调用 MCP 工具 memory_search / memory_get；用户要求记住某条时调用 memory_add。";

        let Some(ok) = run("ok") else {
            return;
        };
        assert_eq!(
            ok,
            format!("{HEADER}\n{HINT}\nstub-index\n"),
            "取到索引：标题、指引、目录依次三行"
        );

        let Some(fail) = run("fail") else {
            return;
        };
        assert!(
            fail.is_empty(),
            "取失败：不得留空标题（静默退出）：{fail:?}"
        );

        let Some(empty) = run("empty") else {
            return;
        };
        assert_eq!(
            empty,
            format!("{HEADER}\n{HINT}\n"),
            "索引为空：只出标题与指引两行"
        );
    }

    #[test]
    fn claude_code_install_merges_into_existing_user_config() {
        let (_d, home) = td();
        let cj = home.join(".claude.json");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(
            &cj,
            r#"{"projects": {"/w": {"a": 1}}, "mcpServers": {"other": {"command": "foo"}}}"#,
        )
        .unwrap();
        let sj = home.join(".claude/settings.json");
        fs::write(
            &sj,
            r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "echo user-own"}]}]}, "model": "opus"}"#,
        )
        .unwrap();
        let md = home.join(".claude/CLAUDE.md");
        fs::write(&md, "# 我的规则\n- 永远用中文\n").unwrap();

        install_claude_code(&home, Path::new(EXE)).unwrap();

        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&cj).unwrap()).unwrap();
        assert_eq!(v["projects"]["/w"]["a"], 1, "projects 状态保留");
        assert_eq!(v["mcpServers"]["other"]["command"], "foo", "既有 MCP 保留");
        let s: serde_json::Value = serde_json::from_str(&fs::read_to_string(&sj).unwrap()).unwrap();
        assert_eq!(s["model"], "opus");
        let starts = s["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(starts.len(), 2, "用户既有条目 + 我们的条目");
        assert!(
            starts
                .iter()
                .any(|w| w["hooks"][0]["command"] == "echo user-own")
        );
        let md2 = fs::read_to_string(&md).unwrap();
        assert!(md2.starts_with("# 我的规则"), "用户原文在前");
        assert!(md2.contains("永远用中文"));
    }

    #[test]
    fn claude_code_install_is_idempotent() {
        let (_d, home) = td();
        install_claude_code(&home, Path::new(EXE)).unwrap();
        install_claude_code(&home, Path::new(EXE)).unwrap();
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
                .unwrap();
        assert_eq!(
            s["hooks"]["SessionStart"].as_array().unwrap().len(),
            1,
            "不重复追加"
        );
        let md = fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap();
        assert_eq!(
            md.matches(MEMORY_SPEC_MARKER_START).count(),
            1,
            "marker 段恰一段"
        );
    }

    #[test]
    fn claude_code_install_replaces_stale_marker_section() {
        let (_d, home) = td();
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(
            home.join(".claude/CLAUDE.md"),
            "前文\n<!-- lingtai:memory-spec -->\n旧版规范\n<!-- /lingtai:memory-spec -->\n后文\n",
        )
        .unwrap();
        install_claude_code(&home, Path::new(EXE)).unwrap();
        let md = fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap();
        assert!(md.contains("前文") && md.contains("后文"));
        assert!(!md.contains("旧版规范"), "旧段内容应被替换");
        assert!(md.contains("## LingTai 记忆规范"));
        assert_eq!(md.matches(MEMORY_SPEC_MARKER_START).count(), 1);
    }

    #[test]
    fn claude_code_uninstall_restores_state() {
        let (_d, home) = td();
        let cj = home.join(".claude.json");
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(&cj, r#"{"mcpServers": {"other": {"command": "foo"}}}"#).unwrap();
        install_claude_code(&home, Path::new(EXE)).unwrap();
        uninstall_claude_code(&home).unwrap();
        // mcpServers.lingtai 删净、other 保留
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(&cj).unwrap()).unwrap();
        assert!(v["mcpServers"].get("lingtai").is_none());
        assert_eq!(v["mcpServers"]["other"]["command"], "foo");
        // hooks 我们的条目删净、用户条目保留
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
                .unwrap();
        let starts = s["hooks"]["SessionStart"].as_array().unwrap();
        assert!(starts.iter().all(|w| {
            w["hooks"][0]["command"]
                != format!(
                    "bash {}",
                    home.join(".lingtai/hooks/session-start.sh").display()
                )
        }));
        // marker 段删净
        let md = fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap();
        assert!(!md.contains(MEMORY_SPEC_MARKER_START));
        // hooks 脚本目录删除
        assert!(!home.join(".lingtai/hooks").exists());
        // 再卸载幂等
        uninstall_claude_code(&home).unwrap();
    }

    #[test]
    fn claude_code_uninstall_keeps_mixed_hook_wrappers() {
        // wrapper 内层混合（用户条目 + 我们的条目同 wrapper）：只删我们的内条目，
        // wrapper 保留（过滤后非空）
        let (_d, home) = td();
        fs::create_dir_all(home.join(".claude")).unwrap();
        let ours = format!(
            "bash {}",
            home.join(".lingtai/hooks/session-start.sh").display()
        );
        fs::write(
            home.join(".claude/settings.json"),
            format!(
                r#"{{"hooks": {{"SessionStart": [{{"hooks": [{{"type": "command", "command": "echo mine"}}, {{"type": "command", "command": "{ours}"}}]}}]}}}}"#
            ),
        )
        .unwrap();
        install_claude_code(&home, Path::new(EXE)).unwrap(); // 先删后加逻辑会先移除我们的旧条目
        uninstall_claude_code(&home).unwrap();
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
                .unwrap();
        let starts = s["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(starts.len(), 1);
        assert_eq!(
            starts[0]["hooks"][0]["command"], "echo mine",
            "用户条目保留"
        );
    }

    // ---- claude-code：边界情况（Task 3 实现补充锁定） ----

    #[test]
    fn claude_code_install_bails_on_unclosed_marker_section() {
        // 有起始标记无结束标记：报错带路径上下文（静默追加会造成双段且卸载永不收敛）
        let (_d, home) = td();
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(
            home.join(".claude/CLAUDE.md"),
            "前文\n<!-- lingtai:memory-spec -->\n残段\n",
        )
        .unwrap();
        let err = install_claude_code(&home, Path::new(EXE)).unwrap_err();
        assert!(err.to_string().contains("未闭合"), "{err}");
    }

    #[test]
    fn claude_code_install_rejects_non_array_hook_event() {
        // settings.json 事件值不是数组：拒绝 merge（防静默破坏用户配置）
        let (_d, home) = td();
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(
            home.join(".claude/settings.json"),
            r#"{"hooks": {"SessionStart": "mine"}}"#,
        )
        .unwrap();
        let err = install_claude_code(&home, Path::new(EXE)).unwrap_err();
        assert!(err.to_string().contains("SessionStart"), "{err}");
    }

    #[test]
    fn claude_code_uninstall_absent_everything_is_noop() {
        // 裸 home（四类目标全不存在）：卸载无操作不报错、无动作行
        let (_d, home) = td();
        let lines = uninstall_claude_code(&home).unwrap();
        assert!(lines.is_empty(), "{lines:?}");
    }

    #[test]
    fn claude_code_install_converges_multiple_marker_sections_to_one() {
        // 旧文件存在两段完整 marker 段：install 收敛为恰一段（先清全部旧段
        // 再追加一段，不做逐段替换），前后文保留
        let (_d, home) = td();
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(
            home.join(".claude/CLAUDE.md"),
            "前文\n<!-- lingtai:memory-spec -->\n旧段甲\n<!-- /lingtai:memory-spec -->\n中段\n<!-- lingtai:memory-spec -->\n旧段乙\n<!-- /lingtai:memory-spec -->\n后文\n",
        )
        .unwrap();
        install_claude_code(&home, Path::new(EXE)).unwrap();
        let md = fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap();
        assert!(md.contains("前文") && md.contains("中段") && md.contains("后文"));
        assert!(
            !md.contains("旧段甲") && !md.contains("旧段乙"),
            "两段旧内容全清: {md}"
        );
        assert!(md.contains("## LingTai 记忆规范"));
        assert_eq!(
            md.matches(MEMORY_SPEC_MARKER_START).count(),
            1,
            "恒收敛恰一段: {md}"
        );
        assert_eq!(md.matches(MEMORY_SPEC_MARKER_END).count(), 1);
    }

    #[test]
    fn strip_removes_orphan_end_marker_lines() {
        // M93 T3（M88-M2 薄加固）：历史缝隙——旧版本算法曾可能留下无 START
        // 配对的孤立 END 残行；恰等于 END 常量的行是灵台产物非用户手写内容，
        // 清之安全且永不增长。段删除主循环只吞 START..END 完整段，段外两处
        // 孤立 END（段前/段后各一）须由追加的逐行过滤清掉。
        let start = "<!-- lingtai:memory-spec -->";
        let end = "<!-- /lingtai:memory-spec -->";
        let input = format!("用户手写\n{end}\n{start}\n段内\n{end}\n尾随用户内容\n{end}\n");
        let (out, removed) =
            strip_marker_sections(&input, start, end, Path::new("CLAUDE.md")).unwrap();
        assert!(removed, "完整段应报告删过");
        assert!(!out.contains(end), "孤立 END 残行应全部清除: {out:?}");
        assert!(out.contains("用户手写") && out.contains("尾随用户内容"));
    }

    #[test]
    fn claude_code_hook_filter_spares_prefix_sibling_dir() {
        // 同名前缀目录 hooks2 的用户自建条目不是我们的：谓词前缀含尾随
        // 分隔符，install merge 与 uninstall 过滤都不触碰
        let (_d, home) = td();
        fs::create_dir_all(home.join(".claude")).unwrap();
        let theirs = format!("bash {}", home.join(".lingtai/hooks2/own.sh").display());
        fs::write(
            home.join(".claude/settings.json"),
            format!(
                r#"{{"hooks": {{"SessionStart": [{{"hooks": [{{"type": "command", "command": "{theirs}"}}]}}]}}}}"#
            ),
        )
        .unwrap();
        install_claude_code(&home, Path::new(EXE)).unwrap();
        uninstall_claude_code(&home).unwrap();
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
                .unwrap();
        let starts = s["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(starts.len(), 1, "我们的条目已删、hooks2 条目保留: {s}");
        assert_eq!(
            starts[0]["hooks"][0]["command"],
            serde_json::json!(theirs),
            "hooks2 条目原样保留"
        );
    }

    #[test]
    fn claude_code_hook_filter_covers_tilde_form_entries() {
        // 波浪号手写形态（bash ~/.lingtai/hooks/x.sh）也是 lingtai 接入物：
        // install 不在其后再追加重复执行条目，uninstall 一并清退（特征目录
        // 段 /.lingtai/hooks/ 锚定目录边界，非绝对路径前缀）
        let (_d, home) = td();
        fs::create_dir_all(home.join(".claude")).unwrap();
        fs::write(
            home.join(".claude/settings.json"),
            r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "bash ~/.lingtai/hooks/session-start.sh"}]}]}}"#,
        )
        .unwrap();
        install_claude_code(&home, Path::new(EXE)).unwrap();
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
                .unwrap();
        let starts = s["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(
            starts.len(),
            1,
            "波浪号条目命中谓词，install 不重复追加: {s}"
        );
        uninstall_claude_code(&home).unwrap();
        let s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".claude/settings.json")).unwrap())
                .unwrap();
        assert_eq!(
            s["hooks"]["SessionStart"].as_array().unwrap().len(),
            0,
            "uninstall 一并清退波浪号条目"
        );
    }

    // ---- 编排（run 分发 + 文案） ----

    #[test]
    fn run_dispatches_install_per_target_and_prints_summary() {
        let (_d, home) = td();
        // 编排走 println!——不捕获输出（stdout 是数据通道约定：install 是
        // 动作命令，非数据通道，直接打印）；这里只断言落盘副作用齐全
        run(&home, Path::new(EXE), InstallTarget::Codex, false).unwrap();
        assert!(home.join(".codex/config.toml").exists());
        run(&home, Path::new(EXE), InstallTarget::Cursor, false).unwrap();
        assert!(home.join(".cursor/mcp.json").exists());
        run(&home, Path::new(EXE), InstallTarget::GeminiCli, false).unwrap();
        assert!(home.join(".gemini/settings.json").exists());
        run(&home, Path::new(EXE), InstallTarget::Opencode, false).unwrap();
        assert!(home.join(".config/opencode/opencode.json").exists());
        run(&home, Path::new(EXE), InstallTarget::ClaudeCode, false).unwrap();
        assert!(home.join(".claude.json").exists());
        assert!(home.join(".claude/settings.json").exists());
        assert!(home.join(".lingtai/hooks/session-start.sh").exists());
    }

    #[test]
    fn run_uninstall_removes_all_targets() {
        let (_d, home) = td();
        for t in [
            InstallTarget::ClaudeCode,
            InstallTarget::Codex,
            InstallTarget::Cursor,
            InstallTarget::GeminiCli,
            InstallTarget::Opencode,
        ] {
            run(&home, Path::new(EXE), t, false).unwrap();
        }
        for t in [
            InstallTarget::ClaudeCode,
            InstallTarget::Codex,
            InstallTarget::Cursor,
            InstallTarget::GeminiCli,
            InstallTarget::Opencode,
        ] {
            run(&home, Path::new(EXE), t, true).unwrap();
        }
        assert!(
            !home.join(".claude.json").exists() || {
                let v: serde_json::Value =
                    serde_json::from_str(&fs::read_to_string(home.join(".claude.json")).unwrap())
                        .unwrap();
                v["mcpServers"].get("lingtai").is_none()
            }
        );
        assert!(
            !home.join(".codex/config.toml").exists()
                || !fs::read_to_string(home.join(".codex/config.toml"))
                    .unwrap()
                    .contains("mcp_servers.lingtai")
        );
        assert!(
            !home.join(".cursor/mcp.json").exists() || {
                let v: serde_json::Value = serde_json::from_str(
                    &fs::read_to_string(home.join(".cursor/mcp.json")).unwrap(),
                )
                .unwrap();
                v["mcpServers"].get("lingtai").is_none()
            }
        );
        assert!(
            !home.join(".gemini/settings.json").exists() || {
                let v: serde_json::Value = serde_json::from_str(
                    &fs::read_to_string(home.join(".gemini/settings.json")).unwrap(),
                )
                .unwrap();
                v["mcpServers"].get("lingtai").is_none()
            }
        );
        assert!(
            !home.join(".config/opencode/opencode.json").exists() || {
                let v: serde_json::Value = serde_json::from_str(
                    &fs::read_to_string(home.join(".config/opencode/opencode.json")).unwrap(),
                )
                .unwrap();
                v["mcp"]["servers"].get("lingtai").is_none()
            }
        );
        assert!(!home.join(".lingtai/hooks").exists());
    }

    #[test]
    fn run_uninstall_bare_home_is_noop_for_all_targets() {
        // 裸 home 卸载全目标：空动作行走"幂等无操作"文案分支（stdout 文案
        // 按约定不捕获——零落盘 + 不报错即本测试断言面）
        let (_d, home) = td();
        for t in [
            InstallTarget::ClaudeCode,
            InstallTarget::Codex,
            InstallTarget::Cursor,
            InstallTarget::GeminiCli,
            InstallTarget::Opencode,
        ] {
            run(&home, Path::new(EXE), t, true).unwrap();
        }
        // 全程零落盘（连空容器目录/文件都不写）
        assert!(!home.join(".codex").exists());
        assert!(!home.join(".cursor").exists());
        assert!(!home.join(".claude").exists());
        assert!(!home.join(".claude.json").exists());
        assert!(!home.join(".lingtai").exists());
        assert!(!home.join(".gemini").exists());
        assert!(!home.join(".config").exists());
    }

    /// 手工拷了新脚本而二进制没换（或反过来）：新脚本调不到 `session flush`，
    /// 采集会静默停掉——doctor 要能指出来。没装的、与内嵌一致的都不提。
    #[test]
    fn hook_drift_names_only_installed_scripts_that_differ() {
        let (_d, home) = td();
        assert!(claude_hook_drift_lines(&home).is_empty(), "没装 → 不提");
        let dir = claude_hooks_dir(&home);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("session-end.sh"),
            "#!/usr/bin/env bash\necho old\n",
        )
        .unwrap();
        fs::write(dir.join("session-start.sh"), HOOK_SESSION_START).unwrap();
        let lines = claude_hook_drift_lines(&home);
        assert_eq!(lines.len(), 1, "{lines:?}");
        let path = dir.join("session-end.sh").display().to_string();
        assert!(lines[0].contains(&path), "{lines:?}");
    }

    /// 参考接收器自检：`python3 -I integrations/reminders/due-wake.py
    /// --selftest` 须退出 0（验签向量 / 去重 / 起真接收器的协议矩阵）；
    /// python3 缺席的环境跳过。同测做源码静态守卫：仅标准库、恒时比较。
    #[test]
    fn due_wake_receiver_selftest_passes() {
        const SRC: &str = include_str!("../../../../../integrations/reminders/due-wake.py");
        assert!(SRC.contains("hmac.compare_digest"), "验签须恒时比较");
        let stdlib = [
            "hashlib",
            "hmac",
            "http",
            "json",
            "os",
            "signal",
            "subprocess",
            "sys",
            "tempfile",
            "threading",
            "time",
            "urllib",
        ];
        for line in SRC.lines() {
            let name = line.strip_prefix("import ").or_else(|| {
                line.strip_prefix("from ")
                    .and_then(|rest| rest.split(" import").next())
            });
            if let Some(name) = name {
                let root = name.split('.').next().unwrap_or(name);
                assert!(
                    stdlib.contains(&root),
                    "接收器仅标准库，发现清单外的导入：{line}"
                );
            }
        }
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../integrations/reminders/due-wake.py"
        );
        let out = match std::process::Command::new("python3")
            .arg("-I")
            .arg(path)
            .arg("--selftest")
            .output()
        {
            Ok(out) => out,
            Err(_) => {
                eprintln!("python3 缺席，跳过接收器自检");
                return;
            }
        };
        assert!(
            out.status.success(),
            "selftest 须退出 0：{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
