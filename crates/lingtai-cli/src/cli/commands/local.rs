//! 本地网关（`lingtai local`）：同进程双监听——stdio MCP server 与本地
//! 挂载的 streamable-http MCP 并发运行，任一退出则整体退出
//! （`tokio::select!`）。
//!
//! 例外：http 面 **bind 失败**（典型：本机已有一个 local 实例占着
//! `gateway_bind`）不致命——告警后降级为仅 stdio 模式继续服务；stdio 退出
//! 仍结束进程。
//!
//! - **stdio MCP server**：`MemServer` 挂 `RestBackend`，经 rmcp 的
//!   `transport::io::stdio()`（`transport-io` feature）对外服务——本进程 stdout
//!   被协议占用，日志一律走 stderr（main.rs 初始化时固定）。
//! - **http 面**：8421 从裸反代上游 `/mcp` 改为
//!   **本地挂载** streamable-http MCP 服务（与 serve 的 `/mcp` 挂载同一
//!   rmcp `StreamableHttpService` 用法）——两面共用同一 `RestBackend`
//!   （Arc 共享），工具调用走上游 REST `/api/*` 矩阵：
//!   - **通道身份 = 网关 token**（`[client] auth_token` / `LINGTAI_TOKEN`，
//!     链路不变）——多用户上游下 8421 的会话即网关 token 身份，
//!     memory_search 无 scope 走行级可见谓词、越权 403 语义经 REST
//!     生效（旧裸反代把请求透传上游 `/mcp`，多用户模式非超管一律 403
//!     ——直挂硬化后 8421 一度不可用，网关挂载即根治）；
//!   - 单 token / 无鉴权上游：`/mcp` 上的 initialize → initialized →
//!     tools/call 流与旧反代逐段等价（accept-m1 段 3 实跑为证）；
//!   - 裸反代代码退役：不再有转发/逐跳头/凭证补头逻辑。
//! - 网关自身的 stdio 面不鉴权（本机信任），凭证只对上游。

use std::sync::Arc;

use anyhow::{Context, Result};
use axum::Router;
use lingtai_mcp::{MemServer, RestBackend};
use rmcp::ServiceExt;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::cli::args::LocalArgs;
use crate::config::settings::{self, ClientSettings};

/// local 子命令入口：解析客户端配置（`LINGTAI_URL` env > settings 文件 > 默认，
/// 与其它客户端命令同一链）→ 自建 Runtime 运行网关。
/// `--config` 是**网关客户端配置文件**路径（缺省 resolve_client 回落
/// ~/.lingtai/config.toml）。
pub fn run(args: LocalArgs) -> Result<()> {
    let LocalArgs { config } = args;
    let client = settings::resolve_client(config.as_deref())?;
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(run_gateway(client))
}

/// 运行网关：stdio MCP server 与本地挂载的 http MCP 并发，任一退出即返回；
/// http bind 失败（端口被占）仅告警降级为 stdio 单模，不退出进程。
///
/// `[client] auth_token`（`LINGTAI_TOKEN` env 优先，resolve 链内）
/// 由 `RestBackend` 携带——两面（stdio / http）共用同一实例，即同一身份
/// 对上游 REST 生效。网关自身的 stdio 面不鉴权（本机信任），凭证只对上游。
///
/// 两面 `MemServer.default_scope` 同源派生自
/// `[client] default_user`（[`ClientSettings::mcp_default_scope`]，
/// `personal:<default_user>`）——memory_add 无 scope 的缺省落点与上游 serve
/// `[dream] default_user` 的 encode 落点对齐（owner 链；改前恒
/// 硬编码 personal:default 即本修复对象）。缺省 "default" →
/// personal:default（现状零漂移）。
pub async fn run_gateway(client: ClientSettings) -> Result<()> {
    let base = reqwest::Url::parse(&client.server_url)
        .with_context(|| format!("parse server_url {}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    let default_scope = client.mcp_default_scope();
    let backend = Arc::new(RestBackend {
        base: base.clone(),
        auth_token: auth.clone(),
        timeout: Some(lingtai_mcp::rest::LOCAL_FORWARD_TIMEOUT),
    });

    // stdio MCP server：stdin EOF / 对端关闭 → serve 结束 → 网关退出
    let stdio_mcp = {
        let backend = Arc::clone(&backend);
        let default_scope = default_scope.clone();
        async move {
            let server = MemServer {
                backend,
                default_scope,
                skills_supply: true,
            };
            let (stdin, stdout) = rmcp::transport::io::stdio();
            let running = server.serve((stdin, stdout)).await?;
            running.waiting().await?;
            Ok(())
        }
    };

    // http 面：先 bind（在 select 之前），失败只是降级而非退出——
    // 典型场景是本机已有另一个 local 实例占住 gateway_bind，此时本进程
    // 作为 stdio MCP server 仍应可用，杀掉整个进程会连带断掉 stdio 会话。
    let http = match tokio::net::TcpListener::bind(&client.gateway_bind).await {
        Ok(listener) => {
            tracing::info!(gateway = %client.gateway_bind, upstream = %client.server_url,
                "lingtai local gateway: stdio MCP + local streamable-http MCP mount (M10-TA3)");
            let app = mcp_router(Arc::clone(&backend), default_scope.clone());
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

    match http {
        Some(http_mcp) => tokio::select! {
            res = stdio_mcp => {
                tracing::info!("stdio MCP server exited; gateway shutting down");
                res
            }
            res = http_mcp => {
                tracing::info!("gateway http exited; gateway shutting down");
                res
            }
        },
        None => stdio_mcp.await,
    }
}

/// 本地 MCP 挂载面：与 serve 的 `/mcp` 挂载同一 rmcp
/// `StreamableHttpService` 用法——每会话一个 `MemServer`（backend 共享
/// 同一 Arc `RestBackend`，与 stdio 面同一实例 = 同一上游身份）。
/// `default_scope` 由调用方传入（run_gateway 经
/// `ClientSettings::mcp_default_scope` 派生——与 stdio 面同源）。
fn mcp_router(backend: Arc<RestBackend>, default_scope: String) -> Router {
    let mcp = StreamableHttpService::new(
        move || {
            // 先 clone 再入字段：Arc<RestBackend> → Arc<dyn MemoryBackend>
            // 的 unsize 强转发生在字段初始化的 move 处（直写字段会让期望
            // 类型回传进 Arc::clone 的推断而拒编译）
            let backend = Arc::clone(&backend);
            Ok(MemServer {
                backend,
                default_scope: default_scope.clone(),
                skills_supply: true,
            })
        },
        // rmcp 3.12 起每个 SSE 流首部发空载荷 priming
        // 事件（`data: ` + `id: 0` + retry 提示；0.6.4 从不发送）——与 serve
        // 面字节零漂移一致化，tower config 与 LocalSessionManager 自带的
        // SessionConfig **两处都要** sse_retry=None（per-request 流的 priming
        // 由 session 层独立 config 控制）。
        {
            let mut session_manager = LocalSessionManager::default();
            session_manager.session_config.sse_retry = None;
            Arc::new(session_manager)
        },
        StreamableHttpServerConfig::default().with_sse_retry(None),
    );
    Router::new().route_service("/mcp", mcp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_mcp::DirectBackend;
    use lingtai_memory::Lingtai;
    use lingtai_server::auth::AuthIdentities;
    use lingtai_server::{
        AppState, build_router, build_router_with_auth, build_router_with_identities,
    };
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
    use std::sync::Arc;

    /// 无鉴权上游（真 listener），播种一条含锚点「甲锚」的记忆，返回
    /// (根地址, 记忆 id)。
    async fn spawn_noauth_upstream() -> (reqwest::Url, String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: "personal:default".into(),
                title: Some("甲锚无鉴权条目".into()),
                body: "甲锚网关验收正文：无鉴权上游可见".into(),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
            })
            .await
            .unwrap();
        std::mem::forget(dir); // 测试进程内保活数据目录
        let app = build_router(AppState {
            system_config: Default::default(),
            lt: Arc::clone(&lt),
            governance: lingtai_server::governance::GovernanceGate::default(),
            session_summary: lingtai_server::session_summary::GenState::default(),
            mcp: MemServer {
                // 对齐 run() 无鉴权装配（R-B15-2：缺省注入 auto-approve）
                backend: Arc::new(DirectBackend::new(
                    Arc::clone(&lt),
                    "personal:default",
                    "default",
                    lingtai_server::governance::effective_auto_review_policy(
                        &lingtai_server::governance::GovernanceCfg::default(),
                        false,
                    ),
                )),
                default_scope: "personal:default".into(),
                skills_supply: true,
            },
            ldap: None,
            ldap_verifier: None,
            rate_limiter: None,
            auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
            oauth: None,
            metrics: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (
            reqwest::Url::parse(&format!("http://{addr}")).unwrap(),
            m.id,
        )
    }

    /// 多用户上游（M15 夹具迁移：DB 建号）：alice 超管 + bob 普通经
    /// `POST /api/users` 建号（bootstrap 超管通道，token 服务端生成——
    /// 旧 `AuthIdentities::multi` 静态表已退役）；播种 alice/carol 私有与
    /// bob/team 各一条（同锚点「乙锚」），返回 (根地址, 各 scope → id,
    /// bob 的 token)。
    async fn spawn_multi_upstream() -> (reqwest::Url, [String; 3], String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let mut ids = Vec::new();
        for scope in ["personal:alice", "personal:bob", "team:eng"] {
            let m = lt
                .add(NewMemory {
                    type_: MemoryType::Semantic,
                    scope: scope.into(),
                    title: Some(format!("乙锚{scope} 条目")),
                    body: format!("乙锚多用户网关正文（{scope}），内容互异"),
                    confidence: 0.8,
                    status: MemoryStatus::Active,
                    tags: vec![],
                    sources: vec![],
                    expires_at: None,
                    trigger_at: None,
                    fired_at: None,
                    occurred_at: None,
                })
                .await
                .unwrap();
            ids.push(m.id);
        }
        std::mem::forget(dir);
        let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
        let bootstrap = "tok-gw-bootstrap".to_string();
        let state = AppState {
            system_config: Default::default(),
            lt,
            governance: lingtai_server::governance::GovernanceGate::default(),
            session_summary: lingtai_server::session_summary::GenState::default(),
            mcp: MemServer {
                backend,
                default_scope: "personal:default".into(),
                skills_supply: true,
            },
            ldap: None,
            ldap_verifier: None,
            rate_limiter: None,
            auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
            oauth: None,
            metrics: None,
        };
        // db_backed 与 AppState 共享同一 Arc<Lingtai>——建号后即时可解析
        let ids_arc = Arc::clone(&state.lt);
        let app = build_router_with_identities(
            state,
            Some(AuthIdentities::db_backed(Some(bootstrap.clone()), ids_arc)),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let url = reqwest::Url::parse(&format!("http://{addr}")).unwrap();
        // 起服后以 bootstrap 超管建号（生产同链路），取回各自 token
        let create = |username: String, is_admin: bool| {
            let url = url.clone();
            let bootstrap = bootstrap.clone();
            async move {
                let resp = lingtai_llm::http::lingtai_client()
                    .build()
                    .unwrap()
                    .post(url.join("/api/users").unwrap())
                    .header("authorization", format!("Bearer {bootstrap}"))
                    .json(&serde_json::json!({"username": username, "is_admin": is_admin}))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(resp.status(), 201, "bootstrap 建号 {username} 应 201");
                let v: serde_json::Value = resp.json().await.unwrap();
                v["token"].as_str().unwrap().to_string()
            }
        };
        let _tok_alice = create("alice".into(), true).await;
        let tok_bob = create("bob".into(), false).await;
        let ids_arr: [String; 3] = ids.try_into().unwrap();
        (url, ids_arr, tok_bob)
    }

    /// 起挂载网关（真 listener），返回网关根地址。`default_user` 显式传参
    /// （M41：缺省落点 = personal:<default_user>——生产链
    /// `ClientSettings::mcp_default_scope` 同源）。
    async fn spawn_gateway(
        upstream: reqwest::Url,
        token: Option<String>,
        default_user: &str,
    ) -> String {
        let backend = Arc::new(RestBackend {
            base: upstream,
            auth_token: token,
            timeout: Some(lingtai_mcp::rest::LOCAL_FORWARD_TIMEOUT),
        });
        let client = ClientSettings {
            default_user: default_user.to_string(),
            ..Default::default()
        };
        let app = mcp_router(backend, client.mcp_default_scope());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    /// 经网关跑一次 `tools/call memory_search`（与 accept-m1 段 3 的 curl 序列
    /// 同源：initialize → notifications/initialized → tools/call），返回
    /// tools/call 的（SSE）响应体。
    async fn memory_search_via(gw: &str, query: &str, scope: Option<&str>) -> String {
        let client = lingtai_llm::http::lingtai_client().build().unwrap();
        let init = client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
            )
            .send()
            .await
            .unwrap();
        let sid = init
            .headers()
            .get("mcp-session-id")
            .expect("initialize 应下发 mcp-session-id")
            .to_str()
            .unwrap()
            .to_string();
        client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &sid)
            .body(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .send()
            .await
            .unwrap();
        let mut args = serde_json::json!({ "query": query });
        if let Some(s) = scope {
            args["scope"] = serde_json::Value::String(s.to_string());
        }
        client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &sid)
            .body(
                serde_json::json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": { "name": "memory_search", "arguments": args }
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    /// 经网关跑一次 `tools/call memory_add`（**无 scope**——缺省落点即被测
    /// 对象；M41），返回 tools/call 的（SSE）响应体。会话三步流与
    /// [`memory_search_via`] 同源（initialize → initialized → tools/call）。
    async fn memory_add_via(gw: &str, body: &str) -> String {
        let client = lingtai_llm::http::lingtai_client().build().unwrap();
        let init = client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
            )
            .send()
            .await
            .unwrap();
        let sid = init
            .headers()
            .get("mcp-session-id")
            .expect("initialize 应下发 mcp-session-id")
            .to_str()
            .unwrap()
            .to_string();
        client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &sid)
            .body(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .send()
            .await
            .unwrap();
        client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &sid)
            .body(
                serde_json::json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": { "name": "memory_add", "arguments": {
                        "type": "semantic", "body": body
                    } }
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    /// 经 `/mcp` 跑一次 `tools/call session_capture`（M41 Task 3 接线验收用；
    /// 三步会话与 [`memory_search_via`] 同源），返回 tools/call 的（SSE）
    /// 响应体。kind/payload 透传——transcript payload 的 machine/session
    /// 由调用方固定便于底账断言。
    async fn session_capture_via(gw: &str, kind: &str, payload: serde_json::Value) -> String {
        let client = lingtai_llm::http::lingtai_client().build().unwrap();
        let init = client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
            )
            .send()
            .await
            .unwrap();
        let sid = init
            .headers()
            .get("mcp-session-id")
            .expect("initialize 应下发 mcp-session-id")
            .to_str()
            .unwrap()
            .to_string();
        client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &sid)
            .body(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .send()
            .await
            .unwrap();
        client
            .post(format!("{gw}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &sid)
            .body(
                serde_json::json!({
                    "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                    "params": { "name": "session_capture", "arguments": {
                        "kind": kind, "payload": payload
                    } }
                })
                .to_string(),
            )
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    /// 无鉴权上游 + 无 token 网关：8421 经 memory_search 通（M10-TA3 行为
    /// 等价硬门槛——与旧反代同流的 initialize → tools/call 命中）。
    #[tokio::test]
    async fn local_mount_serves_memory_search_noauth() {
        let (upstream, id) = spawn_noauth_upstream().await;
        let gw = spawn_gateway(upstream, None, "default").await;
        let body = memory_search_via(&gw, "甲锚", None).await;
        assert!(
            body.contains(&id),
            "经 8421 的 memory_search 应命中（无鉴权回归）：{body}"
        );
    }

    /// M41（Task 2）：default_user 配置传播——网关 memory_add 无 scope 落
    /// `personal:<default_user>`。default_user="accept"（上游 serve
    /// `[dream] default_user = "accept"` 部署的同值声明）→ personal:accept，
    /// 与 encode 落点对齐（R-M18-4 owner 链——改前恒 personal:default 的
    /// owner 错位即本修复对象）。
    #[tokio::test]
    async fn local_mount_memory_add_default_scope_follows_default_user() {
        let (upstream, _id) = spawn_noauth_upstream().await;
        let gw = spawn_gateway(upstream, None, "accept").await;
        let body = memory_add_via(&gw, "M41 缺省落点验证正文：accept 部署锚点").await;
        assert!(
            body.contains("personal:accept"),
            "memory_add 无 scope 应落 personal:accept：{body}"
        );
        assert!(
            !body.contains("personal:default"),
            "不得再落缺省 personal:default（owner 错位）：{body}"
        );
        // 落点可回查：显式 scope=personal:accept 检索命中（无鉴权上游
        // 明文 scope 可读）
        let hit = memory_search_via(&gw, "accept 部署锚点", Some("personal:accept")).await;
        assert!(
            hit.contains("M41 缺省落点验证正文"),
            "应能在 personal:accept 检回刚写入的记忆：{hit}"
        );
    }

    /// M41（Task 2）缺省形态锁：default_user="default"（缺省）→ memory_add
    /// 无 scope 落 personal:default（M41 前现状逐字节零漂移）。
    #[tokio::test]
    async fn local_mount_memory_add_default_scope_defaults_to_personal_default() {
        let (upstream, _id) = spawn_noauth_upstream().await;
        let gw = spawn_gateway(upstream, None, "default").await;
        let body = memory_add_via(&gw, "M41 缺省形态锁正文：default 部署锚点").await;
        assert!(
            body.contains("personal:default"),
            "缺省应保持 personal:default（零漂移）：{body}"
        );
        assert!(
            !body.contains("personal:accept"),
            "缺省部署不得漂到 personal:accept：{body}"
        );
    }

    /// M41（Task 3）：direct 面操作者身份接线验收——上游 serve 以
    /// `[dream] default_user = "accept"` 部署形态组装（`run()` 内
    /// `dream_default_scope`/`dream_owner` 同键同源的生产接线在此复刻：
    /// default_scope=personal:accept + owner=accept），直连 `/mcp` 的
    /// `session_capture` 经真 HTTP 三步会话 → transcript **owner 位** = 配置
    /// 操作者 accept（default 名下无行——跨租户对称性）；**actor 位不动**
    /// （非 transcript kind 的 events actor 恒 "agent"）。
    /// 注：本用例打上游直连面（DirectBackend 所在）；local 网关自身两面是
    /// `RestBackend`（capture 走上游 REST，owner 由 token 身份解析——
    /// 客户端不得声明租户 R-M18-1），无 direct 接线点。
    #[tokio::test]
    async fn upstream_mcp_session_capture_owner_follows_dream_default_user() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        std::mem::forget(dir); // 测试进程内保活数据目录
        // accept 部署的 run() 同款两键（dream_default_scope / dream_owner
        // 同键同源——写点与采集 owner 同一操作者）
        let backend = Arc::new(DirectBackend::new(
            Arc::clone(&lt),
            "personal:accept",
            "accept",
            None,
        ));
        let app = build_router(AppState {
            system_config: Default::default(),
            lt: Arc::clone(&lt),
            governance: lingtai_server::governance::GovernanceGate::default(),
            session_summary: lingtai_server::session_summary::GenState::default(),
            mcp: MemServer {
                backend,
                default_scope: "personal:accept".into(),
                skills_supply: true,
            },
            ldap: None,
            ldap_verifier: None,
            rate_limiter: None,
            auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
            oauth: None,
            metrics: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let gw = format!("http://{addr}");

        // transcript：owner 位 = 配置操作者（配置声明式 trusted-operator）
        let body = session_capture_via(
            &gw,
            "transcript",
            serde_json::json!({
                "machine": "cli-m41t3", "project": "lingtai",
                "session_id": "s-t3", "agent": "claude-code",
                "content": "accept 部署操作者的会话流水（M41 T3 接线）"
            }),
        )
        .await;
        assert!(body.contains("ok"), "session_capture 应成功：{body}");
        let got = lt
            .store
            .latest_transcript_for("accept", "cli-m41t3", "s-t3")
            .await
            .unwrap()
            .expect("owner 位 = 配置操作者 accept");
        assert_eq!(got.content, "accept 部署操作者的会话流水（M41 T3 接线）");
        assert!(
            lt.store
                .latest_transcript_for("default", "cli-m41t3", "s-t3")
                .await
                .unwrap()
                .is_none(),
            "不得落缺省 default 名下（跨租户对称性）"
        );

        // 非 transcript kind：events 的 actor 位不动（恒 "agent"）
        let body =
            session_capture_via(&gw, "hook", serde_json::json!({"tool": "session_capture"})).await;
        assert!(body.contains("ok"), "事件捕获应成功：{body}");
        let events = lt.store.list_recent_events(10).await.unwrap();
        assert!(
            events
                .iter()
                .any(|(_, kind, actor, _)| kind == "hook" && actor == "agent"),
            "actor 位不动（owner 与 actor 正交）：{events:?}"
        );
    }

    /// 多用户上游 + 网关持 bob token：memory_search 无 scope 经 REST 行级
    /// 可见谓词（M10-TA1/2）——bob/team 命中、alice 私有不外泄；越权面
    /// 经 REST 生效（scope=personal:alice → 403 语义回传）。
    /// 旧裸反代在本场会把请求透传上游 `/mcp` → bob 非超管一律 403（M9-T4
    /// 直挂硬化），8421 不可用——本用例即根治证明。
    #[tokio::test]
    async fn local_mount_gateway_token_identity_and_403_via_rest() {
        let (upstream, [alice_id, bob_id, team_id], tok_bob) = spawn_multi_upstream().await;
        let gw = spawn_gateway(upstream, Some(tok_bob), "default").await;

        // 无 scope memory_search：通（网关 token 身份），且经 M10 行级过滤
        let body = memory_search_via(&gw, "乙锚", None).await;
        assert!(
            body.contains(&bob_id) && body.contains(&team_id),
            "网关持 bob token：本人 + team 命中：{body}"
        );
        assert!(
            !body.contains(&alice_id),
            "alice 私有不得经网关检索外泄（M10 行级过滤）：{body}"
        );

        // 越权面经 REST 生效：bob 对 personal:alice 无行 → 403 语义回传
        let body = memory_search_via(&gw, "乙锚", Some("personal:alice")).await;
        assert!(
            body.contains("403") && body.contains("forbidden"),
            "越权 scope 的 403 语义应经 REST 回传网关会话：{body}"
        );
    }

    /// 鉴权上游 + 网关未配 token：上游 401 经工具错误回传（不再是无凭证
    /// 反代的裸 401 状态码——会话可建，工具调用失败）。
    #[tokio::test]
    async fn local_mount_without_token_surfaces_upstream_401() {
        let (upstream, _id) = spawn_noauth_upstream_with_auth().await;
        let gw = spawn_gateway(upstream, None, "default").await;
        let body = memory_search_via(&gw, "甲锚", None).await;
        assert!(
            body.contains("401"),
            "无凭证网关对鉴权上游：401 应回传工具错误：{body}"
        );
    }

    /// 鉴权上游（单 token）+ 网关持 token：memory_search 通（单 token 兼容）。
    #[tokio::test]
    async fn local_mount_with_token_passes_single_token_auth() {
        let (upstream, id) = spawn_noauth_upstream_with_auth().await;
        let gw = spawn_gateway(upstream, Some("tok-gw-single".into()), "default").await;
        let body = memory_search_via(&gw, "甲锚", None).await;
        assert!(
            body.contains(&id),
            "网关注入 token 后应命中（单 token 兼容）：{body}"
        );
    }

    /// 单 token 鉴权上游（复用 noauth 播种逻辑 + build_router_with_auth）。
    async fn spawn_noauth_upstream_with_auth() -> (reqwest::Url, String) {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let m = lt
            .add(NewMemory {
                type_: MemoryType::Semantic,
                scope: "personal:default".into(),
                title: Some("甲锚单 token 条目".into()),
                body: "甲锚单 token 网关正文".into(),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
            })
            .await
            .unwrap();
        std::mem::forget(dir);
        let app = build_router_with_auth(
            AppState {
                system_config: Default::default(),
                lt: Arc::clone(&lt),
                governance: lingtai_server::governance::GovernanceGate::default(),
                session_summary: lingtai_server::session_summary::GenState::default(),
                mcp: MemServer {
                    backend: Arc::new(DirectBackend::with_defaults(lt)),
                    default_scope: "personal:default".into(),
                    skills_supply: true,
                },
                ldap: None,
                ldap_verifier: None,
                rate_limiter: None,
                auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
                oauth: None,
                metrics: None,
            },
            Some("tok-gw-single".into()),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (
            reqwest::Url::parse(&format!("http://{addr}")).unwrap(),
            m.id,
        )
    }
}
