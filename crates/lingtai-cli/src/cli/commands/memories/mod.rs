//! memory 命令组：add / search / get / view / pin / unpin / pinned 经 `RestBackend` 走 serve 的
//! REST API（URL 只在 lingtai-mcp 的 rest.rs 拼接）。各命令自建 tokio
//! Runtime。import（他牌记忆导入）与 export（直连数据目录）同组。

pub mod add;
pub mod export;
pub mod get;
pub mod import_mem;
pub mod pin;
pub mod pinned;
pub mod profile;
pub mod search;
pub mod view;

use std::path::Path;
use std::time::Duration;

use anyhow::Result;

use crate::config::settings::resolve_client;
use lingtai_mcp::RestBackend;

/// 快读面请求总超时（目录/画像/skill/到期/单条/写入——纯库读写无
/// LLM）：10s，与 CLI 其它只读客户端（doctor/generate）同口径。
/// hooks 在会话启动/压缩前调用这些命令，serve 挂死须有界失败。
const QUICK_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// 客户端配置（settings 路径可选覆盖，env 链在 resolve 内）→ 快读面
/// `RestBackend`（server_url 解析失败立即报错；auth_token 按同链注入）。
pub(crate) fn backend(settings_path: Option<&Path>) -> Result<RestBackend> {
    backend_with(settings_path, QUICK_READ_TIMEOUT)
}

/// 检索面 `RestBackend`：embed + 可选 rerank 走 LLM，慢是常态——上限
/// 与 local 网关转发同口径（[`lingtai_mcp::rest::LOCAL_FORWARD_TIMEOUT`]）。
pub(crate) fn search_backend(settings_path: Option<&Path>) -> Result<RestBackend> {
    backend_with(settings_path, lingtai_mcp::rest::LOCAL_FORWARD_TIMEOUT)
}

fn backend_with(settings_path: Option<&Path>, timeout: Duration) -> Result<RestBackend> {
    let client = resolve_client(settings_path)?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    Ok(RestBackend {
        base,
        auth_token: client.effective_auth_token().map(str::to_string),
        timeout: Some(timeout),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    /// 客户端配置文件（`[client] server_url` 指向给定地址）。
    fn settings_pointing_at(dir: &Path, url: &str) -> PathBuf {
        let mut s = crate::config::settings::Settings::skeleton();
        s.set("client", "server_url", url).unwrap();
        let path = dir.join("config.toml");
        s.save_to(&path).unwrap();
        path
    }

    /// serve 挂死形态的 listener（连接照收、永不应答）→ 根地址 + 持有句柄。
    async fn hung_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hold = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        (format!("http://{addr}"), hold)
    }

    /// serve 挂死 → 请求在有界时间内失败返回，而非无限期吊死（hooks
    /// 在会话启动/压缩前调用这些命令，无人在场，不能靠 Ctrl-C）。
    #[tokio::test]
    async fn hung_server_fails_within_the_bound() {
        let (url, hold) = hung_server().await;
        let dir = tempfile::tempdir().unwrap();
        let path = settings_pointing_at(dir.path(), &url);
        let be = backend_with(Some(&path), Duration::from_millis(300)).unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), be.index_view(None, 10)).await;
        hold.abort();
        let res = outcome.expect("请求须有界返回而非吊死");
        assert!(res.is_err(), "挂死的 serve 不应给出结果");
    }

    /// 档位接线：快读面（目录/画像/skill/到期/单条/写入——纯库读写无
    /// LLM）10s；检索面（embed + 可选 rerank）60s。
    #[test]
    fn timeout_tiers_are_wired() {
        let dir = tempfile::tempdir().unwrap();
        let path = settings_pointing_at(dir.path(), "http://127.0.0.1:9");
        let quick = backend(Some(&path)).unwrap();
        let search = search_backend(Some(&path)).unwrap();
        assert_eq!(quick.timeout, Some(Duration::from_secs(10)));
        assert_eq!(
            search.timeout,
            Some(lingtai_mcp::rest::LOCAL_FORWARD_TIMEOUT)
        );
    }
}
