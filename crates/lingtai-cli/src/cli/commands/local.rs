//! 本地网关（`lingtai local`）：同进程双监听——stdio MCP server 与 http 反代
//! 并发运行，任一退出则整体退出（`tokio::select!`）。
//!
//! 例外：http 反代 **bind 失败**（典型：本机已有一个 local 实例占着
//! `gateway_bind`）不致命——告警后降级为仅 stdio 模式继续服务；stdio 退出
//! 仍结束进程。
//!
//! - **stdio MCP server**：`MemServer` 挂 `RestBackend`，经 rmcp 的
//!   `transport::io::stdio()`（`transport-io` feature）对外服务——本进程 stdout
//!   被协议占用，日志一律走 stderr（main.rs 初始化时固定）。
//! - **http 反代**：axum `/mcp` 与 `/mcp/{*rest}` 收到请求后以同 method/
//!   headers（完整透传，含 `mcp-session-id`）/body/query 转发上游 serve 的
//!   `/mcp[...]`，响应状态/headers/body 原样回写（SSE 以流转发，不缓冲）。
//!   reqwest 手写，不引 tower-http。

use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use lingtai_mcp::{MemServer, RestBackend};
use rmcp::ServiceExt;

use crate::config::settings::{self, ClientSettings};

/// 与 serve 端一致的默认 scope。
pub const DEFAULT_SCOPE: &str = "personal:default";

/// local 子命令入口：解析客户端配置（`LINGTAI_URL` env > settings 文件 > 默认，
/// 与其它客户端命令同一链）→ 自建 Runtime 运行网关。
/// `config` 是**网关客户端配置文件**路径，缺省回落顶层客户端 `--config`（main 分发）。
pub fn run(config: Option<&std::path::Path>) -> Result<()> {
    let client = settings::resolve_client(config)?;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_gateway(client))
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

/// 运行网关：stdio MCP server 与 http 反代并发，任一退出即返回；
/// 反代 bind 失败（端口被占）仅告警降级为 stdio 单模，不退出进程。
pub async fn run_gateway(client: ClientSettings) -> Result<()> {
    let base = reqwest::Url::parse(&client.server_url)
        .with_context(|| format!("parse server_url {}", client.server_url))?;
    let backend = Arc::new(RestBackend { base });

    // stdio MCP server：stdin EOF / 对端关闭 → serve 结束 → 网关退出
    let stdio_mcp = {
        let backend = Arc::clone(&backend);
        async move {
            let server = MemServer {
                backend,
                default_scope: DEFAULT_SCOPE.into(),
            };
            let (stdin, stdout) = rmcp::transport::io::stdio();
            let running = server.serve((stdin, stdout)).await?;
            running.waiting().await?;
            Ok(())
        }
    };

    // http 反代：先 bind（在 select 之前），失败只是降级而非退出——
    // 典型场景是本机已有另一个 local 实例占住 gateway_bind，此时本进程
    // 作为 stdio MCP server 仍应可用，杀掉整个进程会连带断掉 stdio 会话。
    let proxy = match tokio::net::TcpListener::bind(&client.gateway_bind).await {
        Ok(listener) => {
            tracing::info!(gateway = %client.gateway_bind, upstream = %client.server_url,
                "lingtai local gateway: stdio MCP + /mcp reverse proxy");
            let app = proxy_router(reqwest::Url::parse(&client.server_url)?);
            Some(async move {
                axum::serve(listener, app)
                    .await
                    .context("gateway http serve")
            })
        }
        Err(e) => {
            tracing::warn!(bind = %client.gateway_bind, error = %e,
                "gateway bind failed (another lingtai local on this machine?); \
                 running in stdio-only mode");
            None
        }
    };

    match proxy {
        Some(http_proxy) => tokio::select! {
            res = stdio_mcp => {
                tracing::info!("stdio MCP server exited; gateway shutting down");
                res
            }
            res = http_proxy => {
                tracing::info!("gateway http exited; gateway shutting down");
                res
            }
        },
        None => stdio_mcp.await,
    }
}

fn proxy_router(base: reqwest::Url) -> Router {
    Router::new()
        .route("/mcp", any(proxy))
        .route("/mcp/{*rest}", any(proxy_rest))
        .with_state(base)
}

async fn proxy(State(base): State<reqwest::Url>, req: Request) -> Response {
    forward(base, String::new(), req).await
}

async fn proxy_rest(
    State(base): State<reqwest::Url>,
    Path(rest): Path<String>,
    req: Request,
) -> Response {
    forward(base, rest, req).await
}

/// 请求侧跳过逐跳/长度头（reqwest/hyper 自行重算）；其余头原样透传。
fn is_request_hop_header(name: &axum::http::HeaderName) -> bool {
    matches!(
        *name,
        header::HOST | header::CONTENT_LENGTH | header::CONNECTION | header::TRANSFER_ENCODING
    )
}

/// 响应侧同理：content-length/逐跳头丢弃（body 长度由 hyper 重算），
/// `mcp-session-id`/`content-type` 等业务头全量透传。
fn is_response_hop_header(name: &axum::http::HeaderName) -> bool {
    matches!(
        *name,
        header::CONTENT_LENGTH | header::CONNECTION | header::TRANSFER_ENCODING
    )
}

/// 一次转发：同 method/headers/body/query 打到上游 `/mcp[/rest]`，
/// 响应状态/headers/body（流式）原样回写。
async fn forward(base: reqwest::Url, rest: String, req: Request) -> Response {
    let method = req.method().clone();
    let query = req.uri().query().map(str::to_string);
    let headers = req.headers().clone();
    let body = match axum::body::to_bytes(req.into_body(), usize::MAX).await {
        Ok(b) => b,
        Err(e) => {
            return (StatusCode::BAD_REQUEST, format!("read request body: {e}")).into_response();
        }
    };

    let path = if rest.is_empty() {
        "/mcp".to_string()
    } else {
        format!("/mcp/{rest}")
    };
    let mut upstream = match base.join(&path) {
        Ok(u) => u,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("build upstream url {path:?}: {e}"),
            )
                .into_response();
        }
    };
    if let Some(q) = query {
        upstream.set_query(Some(&q));
    }

    let mut fwd = client().request(method, upstream);
    for (name, value) in &headers {
        if !is_request_hop_header(name) {
            fwd = fwd.header(name, value);
        }
    }
    let resp = match fwd.body(body).send().await {
        Ok(r) => r,
        Err(e) => {
            return (
                StatusCode::BAD_GATEWAY,
                format!("upstream {base} unreachable: {e}"),
            )
                .into_response();
        }
    };

    let mut builder = Response::builder().status(resp.status());
    for (name, value) in resp.headers() {
        if !is_response_hop_header(name) {
            builder = builder.header(name, value);
        }
    }
    match builder.body(Body::from_stream(resp.bytes_stream())) {
        Ok(r) => r,
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            format!("build proxied response: {e}"),
        )
            .into_response(),
    }
}
