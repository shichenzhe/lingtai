//! install/uninstall：一键接入 AI Agent 客户端。Task 2 已落 codex TOML 段
//! 操作 + cursor JSON merge 两个 writer 内核；claude-code 内核与 execute
//! 编排由 Task 3-4 填充。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::cli::args::InstallTarget;

pub fn execute(_target: InstallTarget, uninstall: bool) -> Result<()> {
    bail!(
        "{} 尚未实现",
        if uninstall { "uninstall" } else { "install" }
    )
}

const CODEX_SECTION_HEADER: &str = "[mcp_servers.lingtai]";

fn codex_config_path(home: &Path) -> PathBuf {
    home.join(".codex/config.toml")
}

fn cursor_mcp_path(home: &Path) -> PathBuf {
    home.join(".cursor/mcp.json")
}

/// TOML 基本字符串转义：仅处理路径场景现实会出现的反斜杠与双引号（控制
/// 字符不在此列），保证拼接出的 command 值恒为合法 TOML 字符串字面量。
fn toml_escape_basic(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// 读文本文件；不存在返回空串（其余 IO 错误带路径上下文上抛）。
fn read_or_empty(path: &Path) -> Result<String> {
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

/// 提取段头行的表名：兼容 `[表]` / `[[数组表]]` / 表名两侧空白 / 行尾注释
/// （首个 `]` 之后只许空白或 `#` 注释）。非段头行（段体内以 `[` 起头的
/// 续行、全行注释、`]` 后跟其他内容的畸形行）返回 None。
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
/// 段头匹配 = trim 后整行等于 header（严格等值，避免误命中前缀相同的段名）；
/// 段体终点 = 段头行之后首个"非本段子表"的段头行行首字节偏移——本段子表
/// `[header.xxx]` 属同段范围一并吞入（替换/删除须覆盖子表），或 text.len()。
fn toml_section_span(text: &str, header: &str) -> Option<(usize, usize)> {
    let base = section_header_name(header)?;
    let mut offset = 0usize;
    let mut start: Option<usize> = None;
    // split_inclusive 保留 '\n'：字节偏移逐行累加，CRLF 与无尾换行天然兼容
    for line in text.split_inclusive('\n') {
        if let Some(s) = start {
            if let Some(name) = section_header_name(line) {
                if !is_subtable_name(name, base) {
                    return Some((s, offset));
                }
            }
        } else if line.trim() == header {
            start = Some(offset);
        }
        offset += line.len();
    }
    start.map(|s| (s, text.len()))
}

/// 写 ~/.codex/config.toml 的 [mcp_servers.lingtai] 段（文本级：文件存在
/// 则替换同段（含子表范围），否则追加；文件不存在则新建）。返回动作描述行。
#[allow(dead_code)] // Task 4 编排接入 execute 后移除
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
    Ok(vec![format!(
        "  ✓ MCP 注册 → {} ([mcp_servers.lingtai], stdio: lingtai local)",
        path.display()
    )])
}

/// 写 ~/.cursor/mcp.json 的 mcpServers.lingtai（JSON merge；不存在则新建
/// {"mcpServers":{...}}）。返回动作描述行。
#[allow(dead_code)] // Task 4 编排接入 execute 后移除
pub(crate) fn install_cursor(home: &Path, exe_path: &Path) -> Result<Vec<String>> {
    let path = cursor_mcp_path(home);
    let mut v: serde_json::Value = match fs::read_to_string(&path) {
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
    // merge 只认对象形态：顶层或 mcpServers 非对象时拒绝写入（防静默破坏）
    if !v.is_object() {
        bail!("{} 顶层不是 JSON 对象，拒绝 merge 写入", path.display());
    }
    if !v.get("mcpServers").is_none_or(|s| s.is_object()) {
        bail!(
            "{} 的 mcpServers 不是 JSON 对象，拒绝 merge 写入",
            path.display()
        );
    }
    v["mcpServers"]["lingtai"] = serde_json::json!({
        "command": exe_path.display().to_string(),
        "args": ["local"],
    });
    let mut out = serde_json::to_string_pretty(&v)
        .with_context(|| format!("序列化 {} 失败", path.display()))?;
    out.push('\n');
    write_text(&path, &out)?;
    Ok(vec![format!(
        "  ✓ MCP 注册 → {} (mcpServers.lingtai, stdio: lingtai local)",
        path.display()
    )])
}

/// 删 ~/.codex/config.toml 的 [mcp_servers.lingtai] 段（含子表；段不存在
/// = 幂等无操作，不重写文件）。返回动作描述行。
#[allow(dead_code)] // Task 4 编排接入 execute 后移除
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
    Ok(vec![format!(
        "  − MCP 注销 ← {} ([mcp_servers.lingtai])",
        path.display()
    )])
}

/// 删 ~/.cursor/mcp.json 的 mcpServers.lingtai 键（键不存在 = 幂等无操作；
/// mcpServers 删空后保留空对象）。返回动作描述行。
#[allow(dead_code)] // Task 4 编排接入 execute 后移除
pub(crate) fn uninstall_cursor(home: &Path) -> Result<Vec<String>> {
    let path = cursor_mcp_path(home);
    let raw = match fs::read_to_string(&path) {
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
    // 仅删键不删容器：mcpServers 删空后保留空对象
    let removed = v
        .get_mut("mcpServers")
        .and_then(serde_json::Value::as_object_mut)
        .is_some_and(|servers| servers.remove("lingtai").is_some());
    if !removed {
        return Ok(vec![]); // 键不存在 = 幂等无操作（不重写文件）
    }
    let mut out = serde_json::to_string_pretty(&v)
        .with_context(|| format!("序列化 {} 失败", path.display()))?;
    out.push('\n');
    write_text(&path, &out)?;
    Ok(vec![format!(
        "  − MCP 注销 ← {} (mcpServers.lingtai)",
        path.display()
    )])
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
}
