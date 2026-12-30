//! due 子命令：到期目录面——已触发未 ack 的提醒行（`<id>：<body 首行>
//! （due <trigger_at>）`；谓词与升序在 serve 单点、`list_due` trait 面）。
//! 缺省不限时间窗、`--max-lines` 缺省 200：截断保最老，段尾出尾注报未列出的条数。

use anyhow::Result;

use super::memories::backend;
use crate::cli::args::DueArgs;
use crate::cli::i18n::ctf;

pub fn execute(args: DueArgs) -> Result<()> {
    let DueArgs {
        scope,
        due_window_secs,
        max_lines,
        config,
    } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let mems = rt.block_on(async {
        use lingtai_mcp::MemoryBackend as _;
        backend(config.as_deref())?
            .list_due(
                scope.as_deref(),
                due_window_secs.unwrap_or(lingtai_store::backend::DUE_WINDOW_UNBOUNDED),
            )
            .await
    })?;
    print!("{}", catalog(&mems, max_lines));
    Ok(())
}

/// 目录正文加截断尾注：超过 `max_lines` 时只列最老的那几条，段尾一行报
/// 未列出的条数——取数已到目录上限时真实条数未知，写「至少」。空结果或
/// `max_lines == 0` 返回空串（hook 的零噪音契约）。
fn catalog(mems: &[lingtai_mcp::MemoryDto], max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let mut out = lingtai_mcp::render_due_catalog(&mems[..max_lines.min(mems.len())]);
    let hidden = mems.len().saturating_sub(max_lines);
    if hidden > 0 {
        let cap = lingtai_store::backend::DUE_CATALOG_LIMIT as usize;
        let line = if mems.len() >= cap {
            ctf("due.more_unlisted_capped", &[("n", &hidden.to_string())])
        } else {
            ctf("due.more_unlisted", &[("n", &hidden.to_string())])
        };
        out.push('\n');
        out.push_str(&line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{DueArgs, catalog, execute};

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
        setup.block_on(server.verify());
    }

    /// 到期行 DTO（字段清单同 `lingtai-mcp` 目录渲染用例的夹具）。
    fn row(id: &str) -> lingtai_mcp::MemoryDto {
        lingtai_mcp::MemoryDto {
            id: id.into(),
            type_: "episodic".into(),
            scope: "personal:default".into(),
            title: None,
            body: format!("提醒正文 {id}"),
            confidence: 0.5,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-12-14T00:00:00Z".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            occurred_at: "2026-12-14T00:00:00Z".into(),
            expires_at: None,
            trigger_at: Some("2020-01-01T00:00:00.000000000Z".into()),
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            proposal_target_pinned: None,
            viewer_role: None,
            proposal_applied: None,
            extracted_ids: None,
            pinned: false,
        }
    }

    /// 截断保最老并出尾注：未到目录上限时报准确条数；`max_lines == 0` 与
    /// 不超限时零尾注（目录正文逐字节不变）。
    #[test]
    fn catalog_keeps_oldest_and_notes_the_rest() {
        use crate::cli::i18n::ctf;

        let rows: Vec<_> = ["01a", "01b", "01c"].iter().map(|id| row(id)).collect();
        assert_eq!(catalog(&rows, 0), "");
        assert_eq!(catalog(&rows, 3), lingtai_mcp::render_due_catalog(&rows));
        assert_eq!(catalog(&rows, 5), lingtai_mcp::render_due_catalog(&rows));

        let out = catalog(&rows, 1);
        let mut lines = out.lines();
        assert!(lines.next().unwrap().starts_with("01a："), "保最老：{out}");
        assert_eq!(
            lines.next(),
            Some(ctf("due.more_unlisted", &[("n", "2")]).as_str()),
            "尾注报未列出的条数：{out}"
        );
        assert_eq!(lines.next(), None, "尾注只有一行：{out}");
    }

    /// 取数到了目录上限（200）：真实条数未知，尾注写「至少」。
    #[test]
    fn catalog_says_at_least_when_the_cap_is_full() {
        use crate::cli::i18n::ctf;

        let rows: Vec<_> = (0..200).map(|i| row(&format!("{i:03}"))).collect();
        let out = catalog(&rows, 30);
        assert_eq!(out.lines().count(), 31, "30 行正文 + 1 行尾注：{out}");
        assert!(
            out.ends_with(&ctf("due.more_unlisted_capped", &[("n", "170")])),
            "{out}"
        );
    }
}
