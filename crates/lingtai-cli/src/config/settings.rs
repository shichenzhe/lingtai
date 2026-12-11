//! 客户端配置（`~/.lingtai/config.toml`）：参照 shu-rust-cli-starter 的
//! config/settings.rs（load/load_from/save/init/set/display/skeleton + 0600 权限）。
//!
//! 服务端定位与鉴权凭证的解析优先级（memory add/search/get/view、skills/due、
//! generate、embed、watch、local/doctor 共用同一函数 [`resolve_client`]）：`LINGTAI_URL` /
//! `LINGTAI_TOKEN` env > 配置文件（`server_url` / `auth_token`）> 内置默认 /
//! 不发送。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// 覆盖 server_url 的环境变量名（验收脚本与 hooks 依赖）。
pub const ENV_SERVER_URL: &str = "LINGTAI_URL";

/// 覆盖 auth_token 的环境变量名（hooks / CI 注入凭证的通道；
/// 优先级 `LINGTAI_TOKEN` env > `[client] auth_token` > 不发送）。
pub const ENV_AUTH_TOKEN: &str = "LINGTAI_TOKEN";

/// 应用配置（`~/.lingtai/config.toml`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub client: ClientSettings,
    /// 客户端 LLM 段（仅 vision——CLI session ingest docs 的本地图片描述
    /// 的配置）。缺省整段缺席 = 不做图片识别（零漂移）；序列化时整段
    /// skip（toml 不支持 None 值，且保 skeleton 落盘输出逐字节不变——
    /// `config set`/`init` 既有行为零漂移）。
    #[serde(default, skip_serializing_if = "CliLlm::is_absent")]
    pub llm: CliLlm,
}

/// `[llm]`（客户端段）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CliLlm {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<lingtai_llm::ChatCfg>,
}

impl CliLlm {
    /// 整段缺席判定（Settings.llm 序列化 skip 用）。
    fn is_absent(&self) -> bool {
        self.vision.is_none()
    }
}

/// `[client]` 段：服务端定位与本地网关监听。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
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
    /// MCP 缺省落点的用户段：`lingtai local` 网关的 memory_add 无
    /// scope 时落 `personal:<default_user>`——与上游 serve `[dream]
    /// default_user` 的 encode 落点对齐（owner 链；上游配置过非
    /// "default" 值时本键同值声明，缺省写点即一致）。缺省 "default" →
    /// personal:default（缺省现状，零漂移）。派生见
    /// [`ClientSettings::mcp_default_scope`]。
    #[serde(default = "default_default_user")]
    pub default_user: String,
    /// serve 鉴权 token：空 = 未配置（不发送——鉴权关闭态现状
    /// 兼容）；生效优先级 `LINGTAI_TOKEN` env > 本键（见 [`resolve_client`]）
    #[serde(default)]
    pub auth_token: String,
    /// `lingtai pull` 的共享缓存根目录（空 = 未显式配置——pull 落缺省
    /// ~/.lingtai/shared-cache；**非空时 watch 叠加刷新启用**，spec
    /// 2026-11-24 Part C）
    #[serde(default)]
    pub shared_cache_dir: String,
}

impl Default for ClientSettings {
    fn default() -> Self {
        Self {
            server_url: default_server_url(),
            gateway_bind: default_gateway_bind(),
            memory_dir: String::new(),
            watch_scope: default_watch_scope(),
            default_user: default_default_user(),
            auth_token: String::new(),
            shared_cache_dir: String::new(),
        }
    }
}

impl ClientSettings {
    /// 生效的鉴权 token：trim 后非空才算配置；`None` = 不发送。
    pub fn effective_auth_token(&self) -> Option<&str> {
        let t = self.auth_token.trim();
        (!t.is_empty()).then_some(t)
    }

    /// MCP 缺省 scope：`personal:<default_user>`——local 网关 stdio
    /// 与 http 两面 `MemServer.default_scope` 同源派生（serve 侧直连面经
    /// `dream_default_scope` 同式）。缺省 "default" → personal:default
    /// （缺省现状逐字节）。
    pub fn mcp_default_scope(&self) -> String {
        format!("personal:{}", self.default_user)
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

/// `[client] default_user` 缺省：与 `DreamCfg.default_user` 同值
/// "default"——缺省落点即 personal:default。
fn default_default_user() -> String {
    "default".to_string()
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
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            fs::create_dir_all(dir)
                .with_context(|| format!("无法创建配置目录: {}", dir.display()))?;
        }
        let content = toml::to_string_pretty(self).context("无法序列化配置")?;
        fs::write(path, content)
            .with_context(|| format!("无法写入配置文件: {}", path.display()))?;

        // 配置含环境拓扑信息（将含 api_key 等凭据）；权限统一收敛 0600（仅属主可读写）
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
            ("client", "default_user") => self.client.default_user = value.to_string(),
            ("client", "auth_token") => self.client.auth_token = value.to_string(),
            ("client", "shared_cache_dir") => self.client.shared_cache_dir = value.to_string(),
            _ => anyhow::bail!(
                "未知配置项: {}.{}, 可选: server_url, gateway_bind, memory_dir, watch_scope, default_user, auth_token, shared_cache_dir",
                section,
                key
            ),
        }
        Ok(())
    }

    /// 显示指定 section 的配置。`auth_token` 是敏感凭据，
    /// 展示走 [`mask_secret`] 脱敏（尾 4 位可见，便于核对而非泄露）。
    pub fn display(&self, section: &str) -> String {
        match section {
            "client" => format!(
                "[client]\n  server_url = {}\n  gateway_bind = {}\n  memory_dir = {}\n  watch_scope = {}\n  default_user = {}\n  auth_token = {}\n  shared_cache_dir = {}",
                self.client.server_url,
                self.client.gateway_bind,
                if self.client.memory_dir.is_empty() {
                    "(未设置)"
                } else {
                    &self.client.memory_dir
                },
                self.client.watch_scope,
                self.client.default_user,
                if self.client.auth_token.trim().is_empty() {
                    "(未设置)".to_string()
                } else {
                    mask_secret(&self.client.auth_token)
                },
                if self.client.shared_cache_dir.is_empty() {
                    "(未设置)"
                } else {
                    &self.client.shared_cache_dir
                },
            ),
            _ => format!("[{}]\n  (未知 section)", section),
        }
    }

    /// 构造默认值骨架（不读磁盘，供 init 与测试使用）。
    pub fn skeleton() -> Self {
        Settings::default()
    }
}

/// 敏感值脱敏（[client] auth_token）：尾 4 位保留（核对用），
/// 其余打码；长度 ≤4 全打码（短值尾 4 位即全值，不得露明文）。
/// login 确认行同源复用（token=…<尾4位> 展示口径一致）。
pub(crate) fn mask_secret(v: &str) -> String {
    let chars: Vec<char> = v.trim().chars().collect();
    if chars.len() > 4 {
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("****{tail}")
    } else {
        "*".repeat(chars.len())
    }
}

/// 客户端命令（memory add/search/get/view、skills/due、generate、local/doctor）共用的服务端定位入口：
/// `path` 缺省读 `~/.lingtai/config.toml`，文件不存在 → 全默认（配置可选），
/// 最后套用 env 覆盖（`LINGTAI_URL` → server_url、`LINGTAI_TOKEN` → auth_token）。
pub fn resolve_client(path: Option<&Path>) -> Result<ClientSettings> {
    let env_url = std::env::var(ENV_SERVER_URL).ok();
    let env_token = std::env::var(ENV_AUTH_TOKEN).ok();
    resolve_client_with_env(path, env_url.as_deref(), env_token.as_deref())
}

/// 同 [`resolve_client`]，但 env 显式传入（供其复用与单测，避免测试改全局 env）。
pub(crate) fn resolve_client_with_env(
    path: Option<&Path>,
    env_url: Option<&str>,
    env_token: Option<&str>,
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
    Ok(apply_env(settings.client, env_url, env_token))
}

/// 覆盖链最后一环（双键）：非空（trim 后）env 覆盖——
/// `LINGTAI_URL` → server_url、`LINGTAI_TOKEN` → auth_token（凭证优先级
/// env > 配置文件 > 无）。空白 env 视同未设置，不冲掉文件值。
fn apply_env(
    mut client: ClientSettings,
    env_url: Option<&str>,
    env_token: Option<&str>,
) -> ClientSettings {
    if let Some(u) = env_url.map(str::trim).filter(|u| !u.is_empty()) {
        client.server_url = u.to_string();
    }
    if let Some(t) = env_token.map(str::trim).filter(|t| !t.is_empty()) {
        client.auth_token = t.to_string();
    }
    client
}

/// 解析 `[llm.vision]`（CLI session ingest docs 的本地图片描述配置）。
/// 缺省语义同 [`resolve_client`]：文件不存在 → None（未配置 = 能力关闭，
/// 零漂移）；无 env 覆盖（vision 段无 env 通道）。execute 侧在
/// `resolve_client` 之后调用——文件存在时两读同一文件，可解析性已验证。
pub fn resolve_vision(path: Option<&Path>) -> Result<Option<lingtai_llm::ChatCfg>> {
    let p = match path {
        Some(p) => p.to_path_buf(),
        None => Settings::config_path()?,
    };
    if !p.exists() {
        return Ok(None);
    }
    Ok(Settings::load_from(&p)?.llm.vision)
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
        s2.set("client", "watch_scope", "personal:hjx").unwrap();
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
        let c = resolve_client_with_env(Some(&path), None, None).unwrap();
        assert_eq!(c.server_url, "http://from-file:8420");
        // env 覆盖文件（trim 后非空才生效）
        let c = resolve_client_with_env(Some(&path), Some("http://from-env:9"), None).unwrap();
        assert_eq!(c.server_url, "http://from-env:9");
        let c = resolve_client_with_env(Some(&path), Some("  "), None).unwrap();
        assert_eq!(c.server_url, "http://from-file:8420");
        // 文件不存在 → 全默认（配置文件是可选的），env 仍生效
        let missing = dir.path().join("nope.toml");
        let c = resolve_client_with_env(Some(&missing), None, None).unwrap();
        assert_eq!(c.server_url, "http://127.0.0.1:8420");
        assert_eq!(c.gateway_bind, "127.0.0.1:8421");
        let c = resolve_client_with_env(Some(&missing), Some("http://from-env:9"), None).unwrap();
        assert_eq!(c.server_url, "http://from-env:9");
    }

    // ---- M8-T2：[client] auth_token + LINGTAI_TOKEN env 优先链 ----

    #[test]
    fn auth_token_set_roundtrip_and_display_masked() {
        let mut s = Settings::skeleton();
        assert_eq!(s.client.auth_token, "", "缺省空 = 不发送");
        s.set("client", "auth_token", "tok-m8-secret-1234").unwrap();
        assert_eq!(s.client.auth_token, "tok-m8-secret-1234");
        assert_eq!(
            s.client.effective_auth_token(),
            Some("tok-m8-secret-1234"),
            "trim 后非空才算配置"
        );
        // roundtrip 保值
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.client.auth_token, "tok-m8-secret-1234");
        // 旧式配置文件（无该键）可解析，缺省空
        let old: Settings = toml::from_str("[client]\nserver_url = \"http://x:1\"\n").unwrap();
        assert_eq!(old.client.auth_token, "");
        // 空白值 = 未配置（effective None）
        let mut blank = Settings::skeleton();
        blank.set("client", "auth_token", "   ").unwrap();
        assert_eq!(blank.client.effective_auth_token(), None);
        // 未知 key 列表应含 auth_token
        assert!(blank.set("client", "nope", "x").is_err());

        // config show 脱敏：尾 4 位可见、明文全串不得出现
        let out = s.display("client");
        assert!(out.contains("auth_token"), "应展示 auth_token 项：{out}");
        assert!(out.contains("1234"), "尾 4 位可见便于核对：{out}");
        assert!(
            !out.contains("tok-m8-secret"),
            "明文 token 不得出现在 config show：{out}"
        );
        // 未配置时显示占位而非 ****
        let plain = Settings::skeleton().display("client");
        assert!(plain.contains("auth_token = (未设置)"), "{plain}");
    }

    #[test]
    fn auth_token_env_overrides_file_chain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut s = Settings::skeleton();
        s.set("client", "auth_token", "from-file-tok").unwrap();
        s.save_to(&path).unwrap();

        // 文件值
        let c = resolve_client_with_env(Some(&path), None, None).unwrap();
        assert_eq!(c.effective_auth_token(), Some("from-file-tok"));
        // LINGTAI_TOKEN env > [client] auth_token
        let c = resolve_client_with_env(Some(&path), None, Some("from-env-tok")).unwrap();
        assert_eq!(c.effective_auth_token(), Some("from-env-tok"));
        // env 空白不覆盖文件值
        let c = resolve_client_with_env(Some(&path), None, Some("  ")).unwrap();
        assert_eq!(c.effective_auth_token(), Some("from-file-tok"));
        // 文件不存在 + env 有 → env
        let missing = dir.path().join("nope.toml");
        let c = resolve_client_with_env(Some(&missing), None, Some("env-only")).unwrap();
        assert_eq!(c.effective_auth_token(), Some("env-only"));
        // 都无 → None（不发送——鉴权关闭态无害）
        let c = resolve_client_with_env(Some(&missing), None, None).unwrap();
        assert_eq!(c.effective_auth_token(), None);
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

    // ---- M82：[llm.vision] —— CLI session ingest docs 的图片描述配置 ----

    /// M82：llm.vision 缺省 None；配齐解析逐字段。
    #[test]
    fn cli_llm_vision_parse() {
        let s: Settings = toml::from_str("").unwrap();
        assert!(s.llm.vision.is_none());
        let s: Settings = toml::from_str(
            r#"
[llm.vision]
base_url = "http://127.0.0.1:8001/v1"
model = "qwen2.5-vl-7b"
"#,
        )
        .unwrap();
        let v = s.llm.vision.unwrap();
        assert_eq!(v.model, "qwen2.5-vl-7b");
        assert_eq!(v.base_url, "http://127.0.0.1:8001/v1");
        assert_eq!(v.api_key, None, "缺省无鉴权");
        assert_eq!(v.enable_thinking, None);
    }

    /// M82 零漂移锁：skeleton（无 llm 段）序列化输出不含 "llm"（init/
    /// config set 落盘逐字节不变）；配了 vision 的 roundtrip 保值、
    /// api_key/enable_thinking 可选键落盘省略但回读等价。
    #[test]
    fn cli_llm_vision_roundtrip_and_skeleton_zero_drift() {
        let text = toml::to_string_pretty(&Settings::skeleton()).unwrap();
        assert!(
            !text.contains("llm"),
            "skeleton 落盘不得出现 llm 段：{text}"
        );

        let s: Settings = toml::from_str(
            r#"
[llm.vision]
base_url = "http://127.0.0.1:8001/v1"
model = "qwen2.5-vl-7b"
api_key = "sk-vlm"
enable_thinking = false
"#,
        )
        .unwrap();
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back, s, "roundtrip 保值（含可选键）");

        // config set 后 save 不丢 llm 段（skip 仅对整段缺席生效）
        let mut s2 = s.clone();
        s2.set("client", "server_url", "http://x:1").unwrap();
        let saved = toml::to_string_pretty(&s2).unwrap();
        assert!(saved.contains("[llm.vision]"), "落盘保留 llm 段：{saved}");
        let back2: Settings = toml::from_str(&saved).unwrap();
        assert_eq!(back2.llm.vision.unwrap().model, "qwen2.5-vl-7b");

        // resolve_vision 缺省语义：文件不存在 → None；文件有段 → 透传
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.toml");
        assert!(resolve_vision(Some(&missing)).unwrap().is_none());
        s.save_to(&dir.path().join("cfg.toml")).unwrap();
        let v = resolve_vision(Some(&dir.path().join("cfg.toml")))
            .unwrap()
            .unwrap();
        assert_eq!(v.model, "qwen2.5-vl-7b");
        assert_eq!(v.enable_thinking, Some(false));
    }

    // ---- M41：[client] default_user —— local 网关 MCP 缺省 scope 用户段 ----

    /// 缺省形态锁：default_user="default"（DreamCfg 同款缺省）→ MCP 缺省
    /// scope personal:default（M41 前现状逐字节）。
    #[test]
    fn default_user_defaults_to_personal_default_scope() {
        let c = ClientSettings::default();
        assert_eq!(c.default_user, "default");
        assert_eq!(c.mcp_default_scope(), "personal:default");
        // 旧式配置文件（无该键）可解析，字段级 default 兜底（缺省零漂移）
        let s: Settings = toml::from_str("[client]\nserver_url = \"http://x:1\"\n").unwrap();
        assert_eq!(s.client.default_user, "default");
        assert_eq!(s.client.mcp_default_scope(), "personal:default");
    }

    /// default_user="accept" 配置形态：MCP 缺省 scope personal:accept（与
    /// 上游 serve `[dream] default_user` 的 encode 落点对齐——R-M18-4）。
    #[test]
    fn default_user_accept_derives_personal_accept_scope() {
        let mut s = Settings::skeleton();
        s.set("client", "default_user", "accept").unwrap();
        assert_eq!(s.client.default_user, "accept");
        assert_eq!(s.client.mcp_default_scope(), "personal:accept");
        // roundtrip 保值
        let text = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.client.mcp_default_scope(), "personal:accept");
        // resolve 链：文件里的值原样到达 local 命令
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        s.save_to(&path).unwrap();
        let c = resolve_client_with_env(Some(&path), None, None).unwrap();
        assert_eq!(c.mcp_default_scope(), "personal:accept");
        // config show 可见（非敏感，明文展示）
        let out = s.display("client");
        assert!(
            out.contains("default_user") && out.contains("accept"),
            "应展示 default_user 项：{out}"
        );
    }

    /// 客户端配置同样拒未知键并指名键（顶层 / [client] / [llm] /
    /// [llm.vision] 逐段）。
    #[test]
    fn client_config_rejects_unknown_keys_naming_the_key() {
        for src in [
            "bogus_key = 1\n",
            "[client]\nbogus_key = 1\n",
            "[llm]\nbogus_key = 1\n",
            "[llm.vision]\nbogus_key = 1\n",
        ] {
            let err = toml::from_str::<Settings>(src)
                .err()
                .map(|e| e.to_string())
                .unwrap_or_default();
            assert!(err.contains("unknown field `bogus_key`"), "{src:?}：{err}");
        }
    }
}
