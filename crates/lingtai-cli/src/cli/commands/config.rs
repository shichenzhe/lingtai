//! config 子命令：管 `[client]` section（key 不带 section 前缀，参照 starter
//! demo config 命令样式）。`--config` 组级旗标（缺省 ~/.lingtai/config.toml）。

use std::path::Path;

use anyhow::Result;

use crate::cli::args::{ConfigArgs, ConfigCommands};
use crate::cli::i18n::ctf;
use crate::config::settings::{Settings, mask_secret};

pub fn execute(args: ConfigArgs) -> Result<()> {
    let ConfigArgs { command, config } = args;
    let path = config.as_deref();
    match command {
        ConfigCommands::Init => init(path)?,
        ConfigCommands::Show => {
            let settings = load(path)?;
            // [client] 含敏感凭据 auth_token：display 侧已脱敏
            // （尾 4 位可见），config show 可安全展示/贴日志
            println!("{}", settings.display("client"));
        }
        ConfigCommands::Set { key, value } => {
            let mut settings = load(path)?;
            settings.set("client", &key, &value)?;
            save(&settings, path)?;
            println!(
                "{}",
                ctf(
                    "config.set_done",
                    &[("key", &key), ("value", &echo_value(&key, &value))],
                )
            );
        }
    }
    Ok(())
}

/// `config set` 回显值：`auth_token` 是凭据——落盘后 `config show` 与
/// login 确认行都脱敏，回显不得把明文打回终端（终端回滚与 shell
/// 日志都留痕）；其余键原值。
fn echo_value(key: &str, value: &str) -> String {
    if key == "auth_token" {
        mask_secret(value)
    } else {
        value.to_string()
    }
}

fn load(path: Option<&Path>) -> Result<Settings> {
    match path {
        Some(p) => Settings::load_from(p),
        None => Settings::load(),
    }
}

fn save(settings: &Settings, path: Option<&Path>) -> Result<()> {
    match path {
        Some(p) => settings.save_to(p),
        None => settings.save(),
    }
}

fn init(path: Option<&Path>) -> Result<()> {
    match path {
        Some(p) => Settings::init_at(p),
        None => Settings::init(),
    }
}

#[cfg(test)]
mod tests {
    use super::echo_value;

    /// `auth_token` 回显脱敏（尾 4 位可见，与 config show 同源）；
    /// 其余键原值回显。
    #[test]
    fn echo_value_masks_auth_token_only() {
        assert_eq!(echo_value("auth_token", "tok-m8-secret-1234"), "****1234");
        assert_eq!(echo_value("auth_token", "ab"), "**");
        assert_eq!(
            echo_value("server_url", "http://127.0.0.1:8420"),
            "http://127.0.0.1:8420"
        );
    }
}
