//! 客户端配置（`~/.lingtai/config.toml`）：参照 shu-rust-cli-starter 的
//! config/settings.rs（load/load_from/save/init/set/display/skeleton + 0600 权限）。
//!
//! 服务端定位的解析优先级（save/search/get/index/gen/local/doctor 共用同一函数
//! [`resolve_client`]）：`LINGTAI_URL` env > 配置文件 > 内置默认。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// 覆盖 server_url 的环境变量名（验收脚本与 hooks 依赖）。
pub const ENV_SERVER_URL: &str = "LINGTAI_URL";

/// 应用配置（`~/.lingtai/config.toml`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Settings {
    #[serde(default)]
    pub client: ClientSettings,
}

/// `[client]` 段：服务端定位与本地网关监听。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientSettings {
    /// serve 根地址（REST `/api` 与 MCP `/mcp` 同源）
    #[serde(default = "default_server_url")]
    pub server_url: String,
    /// `lingtai local` 的 http 反代监听地址
    #[serde(default = "default_gateway_bind")]
    pub gateway_bind: String,
    /// `lingtai watch` 的 auto memory 同步根目录（空 = 未启用；
    /// 与 Claude Code 的 autoMemoryDirectory 指向同一目录）
    #[serde(default)]
    pub memory_dir: String,
    /// `lingtai watch` 同步的 scope
    #[serde(default = "default_watch_scope")]
    pub watch_scope: String,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            server_url: default_server_url(),
            gateway_bind: default_gateway_bind(),
            memory_dir: String::new(),
            watch_scope: default_watch_scope(),
        }
    }
}

fn default_server_url() -> String {
    "http://127.0.0.1:8420".to_string()
}

fn default_gateway_bind() -> String {
    "127.0.0.1:8421".to_string()
}

fn default_watch_scope() -> String {
    "personal:default".to_string()
}

impl Settings {
    /// 配置目录：`~/.lingtai`。目录名固定为 `.lingtai` 而非取自包名：
    /// 二进制名（lingtai）与包名（lingtai-cli）本就不同，且该路径是对外
    /// 契约（README / hooks 文档、`--config` 默认值），不应随 crate 改名漂移。
    pub fn config_dir() -> Result<PathBuf> {
        let home = dirs::home_dir().context("无法获取用户主目录")?;
        Ok(home.join(".lingtai"))
    }

    /// 配置文件：`~/.lingtai/config.toml`
    pub fn config_path() -> Result<PathBuf> {
        Ok(Self::config_dir()?.join("config.toml"))
    }

    /// 读默认路径配置（文件不存在/不可解析均报错；命令侧的可缺省语义见
    /// [`resolve_client`]）。
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::config_path()?)
    }

    /// 读指定路径配置。
    pub fn load_from(path: &Path) -> Result<Self> {
        let content = fs::read_to_string(path)
            .with_context(|| format!("无法读取配置文件: {}", path.display()))?;
        toml::from_str(&content).with_context(|| format!("无法解析配置文件: {}", path.display()))
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::config_path()?)
    }

    /// 写入指定路径（建父目录；0600 权限）。`save`/`init` 与测试共用。
    pub(crate) fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                fs::create_dir_all(dir)
                    .with_context(|| format!("无法创建配置目录: {}", dir.display()))?;
            }
        }
        let content = toml::to_string_pretty(self).context("无法序列化配置")?;
        fs::write(path, content)
            .with_context(|| format!("无法写入配置文件: {}", path.display()))?;

        // 配置含环境拓扑信息，M2 将加 api_key 等凭据；权限统一收敛 0600（仅属主可读写）
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .with_context(|| format!("无法设置文件权限: {}", path.display()))?;
        }
        Ok(())
    }

    /// 初始化配置文件骨架（默认路径；已存在则跳过）。
    pub fn init() -> Result<()> {
        Self::init_at(&Self::config_path()?)
    }

    /// 幂等初始化（指定路径；已存在则跳过、不覆盖既有内容）。
    pub(crate) fn init_at(path: &Path) -> Result<()> {
        if path.exists() {
            println!("配置文件已存在: {}", path.display());
            return Ok(());
        }
        Settings::skeleton().save_to(path)?;
        println!("配置文件已创建: {}", path.display());
        println!("常用配置:");
        println!(
            "  {} config set server_url <serve 地址>",
            env!("CARGO_BIN_NAME")
        );
        println!(
            "  {} config set gateway_bind <local 反代监听地址>",
            env!("CARGO_BIN_NAME")
        );
        Ok(())
    }

    /// 按 section + key 设置配置项。
    pub fn set(&mut self, section: &str, key: &str, value: &str) -> Result<()> {
        match (section, key) {
            ("client", "server_url") => self.client.server_url = value.to_string(),
            ("client", "gateway_bind") => self.client.gateway_bind = value.to_string(),
            ("client", "memory_dir") => self.client.memory_dir = value.to_string(),
            ("client", "watch_scope") => self.client.watch_scope = value.to_string(),
            _ => anyhow::bail!(
                "未知配置项: {}.{}, 可选: server_url, gateway_bind, memory_dir, watch_scope",
                section,
                key
            ),
        }
        Ok(())
    }

    /// 显示指定 section 的配置。当前 `[client]` 无敏感字段直接展示；
    /// M2 引入 api_key 等凭据后需在此套用脱敏（参照 starter 的 mask：保留尾 4 位）。
    pub fn display(&self, section: &str) -> String {
        match section {
            "client" => format!(
                "[client]\n  server_url = {}\n  gateway_bind = {}\n  memory_dir = {}\n  watch_scope = {}",
                self.client.server_url,
                self.client.gateway_bind,
                if self.client.memory_dir.is_empty() {
                    "(未设置)"
                } else {
                    &self.client.memory_dir
                },
                self.client.watch_scope
            ),
            _ => format!("[{}]\n  (未知 section)", section),
        }
    }

    /// 构造默认值骨架（不读磁盘，供 init 与测试使用）。
    pub fn skeleton() -> Self {
        Settings::default()
    }
}

/// 客户端命令（save/search/get/index/local/doctor）共用的服务端定位入口：
/// `path` 缺省读 `~/.lingtai/config.toml`，文件不存在 → 全默认（配置可选），
/// 最后套用 `LINGTAI_URL` env 覆盖 server_url。
pub fn resolve_client(path: Option<&Path>) -> Result<ClientSettings> {
    let env_url = std::env::var(ENV_SERVER_URL).ok();
    resolve_client_with_env(path, env_url.as_deref())
}

/// 同 [`resolve_client`]，但 env 显式传入（供其复用与单测，避免测试改全局 env）。
pub(crate) fn resolve_client_with_env(
    path: Option<&Path>,
    env_url: Option<&str>,
) -> Result<ClientSettings> {
    let path = match path {
        Some(p) => p.to_path_buf(),
        None => Settings::config_path()?,
    };
    let settings = if path.exists() {
        Settings::load_from(&path)?
    } else {
        Settings::skeleton()
    };
    Ok(apply_env(settings.client, env_url))
}

/// 覆盖链最后一环：非空（trim 后）`LINGTAI_URL` 覆盖 server_url。
fn apply_env(mut client: ClientSettings, env_url: Option<&str>) -> ClientSettings {
    if let Some(u) = env_url.map(str::trim).filter(|u| !u.is_empty()) {
        client.server_url = u.to_string();
    }
    client
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn defaults_point_at_local_serve_and_gateway() {
        let c = ClientSettings::default();
        assert_eq!(c.server_url, "http://127.0.0.1:8420");
        assert_eq!(c.gateway_bind, "127.0.0.1:8421");
        assert_eq!(Settings::skeleton().client, c);
    }

    #[test]
    fn set_client_fields_and_reject_unknown() {
        let mut s = Settings::skeleton();
        s.set("client", "server_url", "http://lingtai.internal:8420")
            .unwrap();
        s.set("client", "gateway_bind", "127.0.0.1:9000").unwrap();
        assert_eq!(s.client.server_url, "http://lingtai.internal:8420");
        assert_eq!(s.client.gateway_bind, "127.0.0.1:9000");
        // 未知 key / 未知 section 均报错并给出可选列表
        assert!(s.set("client", "nope", "x").is_err());
        assert!(s.set("demo", "server_url", "x").is_err());
    }

    #[test]
    fn watch_fields_default_off_and_optional() {
        // 缺省：memory_dir 空（= 未启用）、watch_scope personal:default
        let c = ClientSettings::default();
        assert_eq!(c.memory_dir, "");
        assert_eq!(c.watch_scope, "personal:default");
        // 旧式配置文件（无这两键）可解析，字段级 default 兜底
        let s: Settings = toml::from_str("[client]\nserver_url = \"http://x:1\"\n").unwrap();
        assert_eq!(s.client.memory_dir, "");
        assert_eq!(s.client.watch_scope, "personal:default");
        // set + roundtrip
        let mut s2 = Settings::skeleton();
        s2.set("client", "memory_dir", "/home/u/.claude/memories/proj")
            .unwrap();
        s2.set("client", "watch_scope", "personal:hjx")
            .unwrap();
        let text = toml::to_string_pretty(&s2).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.client.memory_dir, "/home/u/.claude/memories/proj");
        assert_eq!(back.client.watch_scope, "personal:hjx");
    }

    #[test]
    fn toml_roundtrip_keeps_values() {
        let mut s = Settings::skeleton();
        s.set("client", "server_url", "http://10.0.0.2:8420")
            .unwrap();
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.client.server_url, "http://10.0.0.2:8420");
        assert_eq!(back.client.gateway_bind, "127.0.0.1:8421");
    }

    #[test]
    fn missing_client_section_uses_defaults() {
        // 空文件 / 缺 gateway_bind 的旧式文件均可解析（字段级 serde default）
        let s: Settings = toml::from_str("").unwrap();
        assert_eq!(s.client.server_url, "http://127.0.0.1:8420");
        let s: Settings = toml::from_str("[client]\nserver_url = \"http://x:1\"\n").unwrap();
        assert_eq!(s.client.server_url, "http://x:1");
        assert_eq!(s.client.gateway_bind, "127.0.0.1:8421");
    }

    #[test]
    fn init_at_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Settings::init_at(&path).unwrap();
        assert!(path.exists());
        // 已存在则跳过：用户值不被覆盖
        std::fs::write(&path, "[client]\nserver_url = \"http://keep:1\"\n").unwrap();
        Settings::init_at(&path).unwrap();
        let s = Settings::load_from(&path).unwrap();
        assert_eq!(s.client.server_url, "http://keep:1");
    }

    #[cfg(unix)]
    #[test]
    fn save_to_sets_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        Settings::skeleton().save_to(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn resolve_chain_env_overrides_file_overrides_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut s = Settings::skeleton();
        s.set("client", "server_url", "http://from-file:8420")
            .unwrap();
        s.save_to(&path).unwrap();

        // 文件存在、无 env → 文件值
        let c = resolve_client_with_env(Some(&path), None).unwrap();
        assert_eq!(c.server_url, "http://from-file:8420");
        // env 覆盖文件（trim 后非空才生效）
        let c = resolve_client_with_env(Some(&path), Some("http://from-env:9")).unwrap();
        assert_eq!(c.server_url, "http://from-env:9");
        let c = resolve_client_with_env(Some(&path), Some("  ")).unwrap();
        assert_eq!(c.server_url, "http://from-file:8420");
        // 文件不存在 → 全默认（配置文件是可选的），env 仍生效
        let missing = dir.path().join("nope.toml");
        let c = resolve_client_with_env(Some(&missing), None).unwrap();
        assert_eq!(c.server_url, "http://127.0.0.1:8420");
        assert_eq!(c.gateway_bind, "127.0.0.1:8421");
        let c = resolve_client_with_env(Some(&missing), Some("http://from-env:9")).unwrap();
        assert_eq!(c.server_url, "http://from-env:9");
    }

    #[test]
    fn display_shows_both_client_keys() {
        let mut s = Settings::skeleton();
        s.set("client", "server_url", "http://lingtai.internal:8420")
            .unwrap();
        let out = s.display("client");
        assert!(out.contains("[client]"));
        assert!(out.contains("http://lingtai.internal:8420"));
        assert!(out.contains("127.0.0.1:8421"));
        assert!(s.display("nope").contains("未知 section"));
    }

    #[test]
    fn config_path_is_dot_lingtai_dir() {
        // ~/.lingtai/config.toml（目录名是对外契约，README/hooks 文档依赖）
        let p: PathBuf = Settings::config_path().unwrap();
        assert!(p.ends_with(".lingtai/config.toml"));
    }
}
