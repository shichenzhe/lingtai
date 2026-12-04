//! config 子命令：管 `[client]` section（key 不带 section 前缀，参照 starter
//! demo config 命令样式）。`--config` 组级旗标（缺省 ~/.lingtai/config.toml）。

use std::path::Path;

use anyhow::Result;

use crate::cli::args::{ConfigArgs, ConfigCommands};
use crate::cli::i18n::ctf;
use crate::config::settings::Settings;

pub fn execute(args: ConfigArgs) -> Result<()> {
    let ConfigArgs { command, config } = args;
    let path = config.as_deref();
    match command {
        ConfigCommands::Init => init(path)?,
        ConfigCommands::Show => {
            let settings = load(path)?;
            // [client] 含敏感凭据 auth_token（M8-T2）：display 侧已脱敏
            // （尾 4 位可见），config show 可安全展示/贴日志
            println!("{}", settings.display("client"));
        }
        ConfigCommands::Set { key, value } => {
            let mut settings = load(path)?;
            settings.set("client", &key, &value)?;
            save(&settings, path)?;
            println!(
                "{}",
                ctf("config.set_done", &[("key", &key), ("value", &value)])
            );
        }
    }
    Ok(())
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
