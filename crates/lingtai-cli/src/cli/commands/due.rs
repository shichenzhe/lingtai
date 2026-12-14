//! due 子命令：到期目录面——已触发未 ack 的提醒行
//! （`<id>：<body 首行>（due <trigger_at>）` 行目录——hooks 会话注入用；
//! 谓词/ack/升序在 serve 单点，`list_due` trait 面）。缺省不限时间窗
//! （未 ack 不出局；`--due-window-secs` 传值才按窗口筛）；`--max-lines`
//! 缺省 200，客户端截断。原文直出、空结果零输出（hook 契约零噪音）。

use anyhow::Result;

use super::memories::backend;
use crate::cli::args::DueArgs;

pub fn execute(args: DueArgs) -> Result<()> {
    let DueArgs {
        scope,
        due_window_secs,
        max_lines,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let mut mems = rt.block_on(async {
        use lingtai_mcp::MemoryBackend as _;
        backend(config.as_deref())?
            .list_due(
                scope.as_deref(),
                due_window_secs.unwrap_or(lingtai_store::backend::DUE_WINDOW_UNBOUNDED),
            )
            .await
    })?;
    mems.truncate(max_lines);
    print!("{}", lingtai_mcp::render_due_catalog(&mems));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DueArgs, execute};

    /// 缺省不限窗：不带 `--due-window-secs` 时，中继请求里的 `window_secs`
    /// 是无界取值（未 ack 不出局）；显式窗口原样透传。
    #[test]
    fn due_window_defaults_to_unbounded_and_explicit_window_passes_through() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let setup = tokio::runtime::Runtime::new().unwrap();
        let server = setup.block_on(MockServer::start());
        setup.block_on(async {
            for window in [u64::MAX.to_string(), "3600".to_string()] {
                Mock::given(method("GET"))
                    .and(path("/api/due"))
                    .and(query_param("window_secs", window))
                    .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                    .expect(1)
                    .mount(&server)
                    .await;
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let mut settings = crate::config::settings::Settings::skeleton();
        settings
            .set("client", "server_url", server.uri().as_str())
            .unwrap();
        let cfg = dir.path().join("config.toml");
        settings.save_to(&cfg).unwrap();
        let args = |due_window_secs| DueArgs {
            scope: None,
            due_window_secs,
            max_lines: 200,
            config: Some(cfg.clone()),
        };

        execute(args(None)).unwrap();
        execute(args(Some(3600))).unwrap();
    }
}
