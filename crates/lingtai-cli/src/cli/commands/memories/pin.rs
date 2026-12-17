//! memory pin / unpin 子命令：置顶位是人定的常驻层开关——经 REST PATCH
//! 只带 `pinned` 一个键；拿回 DTO 后核对置顶位是否等于想要的值——置顶时
//! 旧服务端会忽略不认识的键，不核对就会谎报成功。

use anyhow::Result;

use crate::cli::args::PinArgs;
use crate::cli::i18n::{ct, ctf};

use super::backend;

pub fn execute(args: PinArgs, pinned: bool) -> Result<()> {
    let PinArgs { id, config } = args;
    let rt = tokio::runtime::Runtime::new()?;
    let dto = rt.block_on(backend(config.as_deref())?.patch_pinned(&id, pinned))?;
    if dto.pinned != pinned {
        return Err(anyhow::anyhow!(ctf(
            "memory.pin.unsupported",
            &[("id", dto.id.as_str())],
        )));
    }
    let untitled = ct("memory.pin.untitled");
    let title = dto.title.as_deref().unwrap_or(&untitled);
    let key = if pinned {
        "memory.pin.done"
    } else {
        "memory.unpin.done"
    };
    println!("{}", ctf(key, &[("id", dto.id.as_str()), ("title", title)]));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// PATCH 只带 `{"pinned": <wanted>}` 一个键 → 以给定 DTO 应答（挂到
    /// `/api/memories/01A`）。
    fn mount_patch(
        rt: &tokio::runtime::Runtime,
        server: &MockServer,
        wanted: bool,
        respond: serde_json::Value,
    ) {
        rt.block_on(async {
            Mock::given(method("PATCH"))
                .and(path("/api/memories/01A"))
                .and(body_json(serde_json::json!({ "pinned": wanted })))
                .respond_with(ResponseTemplate::new(200).set_body_json(respond))
                .expect(1)
                .mount(server)
                .await;
        });
    }

    /// 写一份指向桩服务器的客户端配置；tempdir 须活到 execute 之后。
    fn config_for(server: &MockServer) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = crate::config::settings::Settings::skeleton();
        settings
            .set("client", "server_url", server.uri().as_str())
            .unwrap();
        let cfg = dir.path().join("config.toml");
        settings.save_to(&cfg).unwrap();
        (dir, cfg)
    }

    fn dto_json(pinned: bool) -> serde_json::Value {
        let mut v = serde_json::json!({
            "id": "01A", "type": "semantic", "scope": "personal:hjx", "title": "常驻规约",
            "body": "合并前跑全量门", "confidence": 0.8, "status": "active", "tags": [],
            "sources": [], "modified_at": "2026-12-16T01:02:03.000000000Z",
            "occurred_at": "2026-12-16T01:02:03.000000000Z",
        });
        if pinned {
            v["pinned"] = serde_json::json!(true);
        }
        v
    }

    /// 服务端把置顶位存上了 → 成功返回。
    #[test]
    fn pin_succeeds_when_the_server_stores_the_flag() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(MockServer::start());
        mount_patch(&rt, &server, true, dto_json(true));
        let (_dir, cfg) = config_for(&server);

        execute(
            PinArgs {
                id: "01A".into(),
                config: Some(cfg),
            },
            true,
        )
        .unwrap();
        rt.block_on(server.verify());
    }

    /// 旧服务端忽略不认识的键：拿回的 DTO 没置上 → 报不支持、不谎报成功。
    #[test]
    fn pin_fails_when_the_server_ignores_the_flag() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(MockServer::start());
        mount_patch(&rt, &server, true, dto_json(false));
        let (_dir, cfg) = config_for(&server);

        let err = execute(
            PinArgs {
                id: "01A".into(),
                config: Some(cfg),
            },
            true,
        )
        .unwrap_err();
        assert!(err.to_string().contains("01A"), "报错里带 id：{err}");
        rt.block_on(server.verify());
    }

    /// 取消置顶：PATCH 体是 `{"pinned": false}`，拿回未置顶的 DTO → 成功返回。
    #[test]
    fn unpin_succeeds_when_the_server_clears_the_flag() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(MockServer::start());
        mount_patch(&rt, &server, false, dto_json(false));
        let (_dir, cfg) = config_for(&server);

        execute(
            PinArgs {
                id: "01A".into(),
                config: Some(cfg),
            },
            false,
        )
        .unwrap();
        rt.block_on(server.verify());
    }
}
