//! doctor 子命令：服务端连通性检测（真实 HTTP，非 in-process oneshot）。
//!
//! 1. server_url 由调用方按统一链解析（`LINGTAI_URL` env > settings > 默认）；
//! 2. GET `{url}/api/index?max_lines=1` → OK/FAIL + 耗时；
//! 3. POST `{url}/mcp` initialize（JSON-RPC 报文与 accept-m1.sh 一致，双
//!    Accept 头；响应体 grep "lingtai" 判 serverInfo）→ OK/FAIL；
//! 4. `format_table` 三列输出（检查项/结果/详情）；任一 FAIL → Err（退出码 1）。

use std::time::Instant;

use anyhow::Result;

use crate::output::formatter::format_table;

/// 执行 doctor：跑两项检测、打印表格；任一失败返回 Err（main 退出码 1）。
pub fn execute(server_url: &str) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let (table, failed) = run(server_url, &rt);
    println!("{table}");
    if failed {
        anyhow::bail!("连通性检测存在失败项（server_url={server_url}）");
    }
    Ok(())
}

/// 执行两项检测并渲染表格；返回 (表格文本, 是否有失败)。execute 与测试共用。
pub(crate) fn run(server_url: &str, rt: &tokio::runtime::Runtime) -> (String, bool) {
    let checks = [check_rest(server_url, rt), check_mcp(server_url, rt)];
    let rows: Vec<Vec<String>> = checks
        .iter()
        .map(|c| {
            vec![
                c.name.to_string(),
                if c.ok { "OK" } else { "FAIL" }.to_string(),
                c.detail.clone(),
            ]
        })
        .collect();
    let failed = checks.iter().any(|c| !c.ok);
    (format_table(&["检查项", "结果", "详情"], &rows), failed)
}

/// REST 可达性：GET /api/index?max_lines=1（真实 HTTP），报耗时。
fn check_rest(base: &str, rt: &tokio::runtime::Runtime) -> Check {
    let url = format!("{base}/api/index?max_lines=1");
    let started = Instant::now();
    let outcome = rt.block_on(async {
        match reqwest::get(&url).await {
            Err(e) => Err(format!("{e}")),
            Ok(resp) => {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                if status.is_success() {
                    Ok("读取正常".to_string())
                } else {
                    Err(format!("HTTP {status}: {}", truncate(&body)))
                }
            }
        }
    });
    let elapsed = started.elapsed().as_millis();
    match outcome {
        Ok(_) => Check::new("REST /api/index", true, format!("{elapsed}ms 内响应")),
        Err(e) => Check::new("REST /api/index", false, format!("无法访问: {e}")),
    }
}

/// MCP 握手：POST /mcp initialize。报文与 scripts/accept-m1.sh 一致；rmcp
/// streamable-http 要求同时接受 JSON 与 SSE（双 Accept 头，否则 406）；
/// 响应体（SSE 事件）里应含 serverInfo 的 "lingtai"。
fn check_mcp(base: &str, rt: &tokio::runtime::Runtime) -> Check {
    let url = format!("{base}/mcp");
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "lingtai-doctor", "version": "0"}
        }
    });
    let outcome = rt.block_on(async {
        // .json() 自动置 content-type: application/json；accept 必须双类型
        let resp = reqwest::Client::new()
            .post(&url)
            .header("accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await;
        match resp {
            Err(e) => Err(format!("{e}")),
            Ok(resp) => {
                let status = resp.status();
                match resp.text().await {
                    Err(e) => Err(format!("读取响应体失败: {e}")),
                    Ok(text) if status.is_success() && text.contains("lingtai") => {
                        Ok("握手成功".to_string())
                    }
                    Ok(text) => Err(format!("HTTP {status}: {}", truncate(&text))),
                }
            }
        }
    });
    match outcome {
        Ok(_) => Check::new(
            "MCP /mcp initialize",
            true,
            "serverInfo 含 lingtai".to_string(),
        ),
        Err(e) => Check::new("MCP /mcp initialize", false, format!("握手失败: {e}")),
    }
}

/// 失败详情截断（响应体可能很长）。
fn truncate(s: &str) -> String {
    let mut out: String = s.chars().take(100).collect();
    if s.chars().count() > 100 {
        out.push('…');
    }
    out
}

/// 单项检测结果
struct Check {
    name: &'static str,
    ok: bool,
    detail: String,
}

impl Check {
    fn new(name: &'static str, ok: bool, detail: String) -> Self {
        Self { name, ok, detail }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_core::Lingtai;
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_serve::{AppState, build_router};
    use std::sync::Arc;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Runtime::new().unwrap()
    }

    /// 起真实 `build_router`（doctor 走真实 HTTP，oneshot 不行）于 127.0.0.1:0
    /// 随机端口，返回根地址。
    async fn spawn_serve(dir: &std::path::Path) -> String {
        let lt = Arc::new(Lingtai::open(dir).unwrap());
        let backend = Arc::new(DirectBackend {
            lt: Arc::clone(&lt),
            default_scope: "personal:default".into(),
        });
        let app = build_router(AppState {
            lt,
            mcp: MemServer {
                backend,
                default_scope: "personal:default".into(),
            },
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    #[test]
    fn all_checks_ok_against_real_serve() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let base = rt.block_on(spawn_serve(dir.path()));
        let (table, failed) = run(&base, &rt);
        assert!(!failed, "真实 serve 应全部通过：\n{table}");
        assert!(table.contains("REST /api/index"));
        assert!(table.contains("MCP /mcp initialize"));
        assert_eq!(table.matches("OK").count(), 2, "两项均应 OK：\n{table}");
        assert!(!table.contains("FAIL"));
    }

    #[test]
    fn unreachable_server_fails_and_execute_errors() {
        // 先占一个随机端口再释放：该端口无人监听，连接必被拒
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let base = format!("http://127.0.0.1:{port}");
        let (table, failed) = run(&base, &rt());
        assert!(failed);
        assert!(table.contains("FAIL"));
        // 任一 FAIL → execute 返回 Err（main 以退出码 1 结束）
        assert!(execute(&base).is_err());
    }
}
