//! doctor 子命令：服务端连通性检测（真实 HTTP，非 in-process oneshot）。
//!
//! 1. server_url 与鉴权 token 由调用方按统一链解析（`LINGTAI_URL` /
//!    `LINGTAI_TOKEN` env > settings > 默认/不发送）；
//! 2. GET `{url}/api/index?max_lines=1` → OK/FAIL + 耗时（顺带探测
//!    `x-lingtai-storage` 响应头，输出加一行后端显示）；
//! 3. POST `{url}/mcp` initialize（JSON-RPC 报文与 accept-m1.sh 一致，双
//!    Accept 头；响应体 grep "lingtai" 判 serverInfo）→ OK/FAIL；
//! 4. `format_table` 三列输出（检查项/结果/详情）+ 后端显示一行 + 鉴权
//!    探测一行（见 [`auth_line`]）+ 存量自检一行（见 [`integrity_line`]：REST 可达
//!    时向服务端问一次——有 token 带 token、没有也发，拿不到就静默）；任一 FAIL →
//!    Err（退出码 1）。

use std::time::{Duration, Instant};

use anyhow::Result;
use axum::http::StatusCode;

use crate::cli::i18n::{ct, ctf};
use crate::output::formatter::format_table;

/// doctor 单项请求的整体超时：TCP 可 accept 但永不响应的「黑洞」地址
/// （挂死的 serve / 经慢代理的黑洞端口）必须在此时限内判 FAIL，不得挂起。
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

/// 存量自检那一请求的整体超时：比 [`HTTP_TIMEOUT`] 长——服务端对每条带指针的待审行读一次
/// 版本链，待审行多时要跑好几秒，恰在存量最大、最需要这一行的时候 5 秒会把它静默掉。
const INTEGRITY_TIMEOUT: Duration = Duration::from_secs(15);

/// doctor 专用 HTTP 客户端（两项检测共用）：恒 no_proxy（自有面直连，
/// 防系统代理把连通性自检劫持成慢代理停顿/黑洞）+ 整体超时（连接→响应
/// 体读完）+ 鉴权头注入（token 配置时两项检测都带凭证）。
fn http_client(auth: Option<&str>) -> Result<reqwest::Client> {
    http_client_with_timeout(auth, HTTP_TIMEOUT)
}

/// [`http_client`] 的超时可指定形态（存量自检用 [`INTEGRITY_TIMEOUT`]；测试用短超时）。
fn http_client_with_timeout(auth: Option<&str>, timeout: Duration) -> Result<reqwest::Client> {
    Ok(lingtai_llm::http::lingtai_client()
        .timeout(timeout)
        .default_headers(lingtai_mcp::auth_headers(auth))
        .build()?)
}

/// 超时错误的补充提示（对齐 starter doctor 的 is_timeout 分支）。
fn timeout_hint(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        ct("doctor.timeout_hint")
    } else {
        String::new()
    }
}

/// 执行 doctor：跑两项检测、打印表格；任一失败返回 Err（main 退出码 1）。
/// `auth_token` 为可选凭证（随两项检测注入）。
pub fn execute(server_url: &str, auth_token: Option<&str>) -> Result<()> {
    let rt = tokio::runtime::Runtime::new()?;
    let (table, failed) = run(server_url, auth_token, &rt);
    println!("{table}");
    // 已装 hook 脚本与内嵌版本不一致的提示（不是检查项，不参与 FAIL 判定）
    if let Some(home) = dirs::home_dir() {
        for line in crate::cli::commands::install::claude_hook_drift_lines(&home) {
            println!("{line}");
        }
        // 会话待发队列有积压或失败记录（同样不是检查项）
        if let Some(line) = crate::cli::commands::session::flush::spool_note(&home) {
            println!("{line}");
        }
    }
    if failed {
        anyhow::bail!("连通性检测存在失败项（server_url={server_url}）");
    }
    Ok(())
}

/// 执行两项检测并渲染表格；返回 (表格文本, 是否有失败)。execute 与测试共用。
/// 表格后附一行后端显示（探测 `x-lingtai-storage` 头，见
/// [`storage_line`]）；再附一行鉴权探测（见 [`auth_line`]）；REST 可达时再附
/// 一行存量自检（见 [`integrity_line`]，拿不到不附）——三个显示项都不是检查项，
/// 不参与 FAIL 判定。
pub(crate) fn run(
    server_url: &str,
    auth: Option<&str>,
    rt: &tokio::runtime::Runtime,
) -> (String, bool) {
    let rest = check_rest(server_url, auth, rt);
    let storage = rest.storage.clone();
    let rest_status = rest.status;
    let checks = [rest, check_mcp(server_url, auth, rt)];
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
    let out = format!(
        "{}\n{}\n{}{}",
        format_table(
            &[
                &ct("doctor.h.item"),
                &ct("doctor.h.result"),
                &ct("doctor.h.detail")
            ],
            &rows
        ),
        storage_line(storage.as_deref()),
        auth_line(rest_status, auth),
        integrity_tail(server_url, auth, rest_status, rt)
    );
    (out, failed)
}

/// 存量自检行的拼接形态：有行 = `\n<行>`、静默 = 空串（表格尾不多空行）。
fn integrity_tail(
    base: &str,
    auth: Option<&str>,
    rest_status: Option<StatusCode>,
    rt: &tokio::runtime::Runtime,
) -> String {
    match integrity_line(base, auth, rest_status, rt) {
        Some(line) => format!("\n{line}"),
        None => String::new(),
    }
}

/// 存量自检行：REST 可达时向服务端问一次存量（`GET /api/admin/integrity`，有 token 带上、
/// 没有也发——信任态部署端点本就开放；200 → 「回到待审的已应用提案 N 条」，N > 0 追加怎么办、
/// `truncated` 追加「N 只是下界」；其余状态 / 超时 / 不合形 / REST 不可达 → None，静默不参与 FAIL）。
fn integrity_line(
    base: &str,
    auth: Option<&str>,
    rest_status: Option<StatusCode>,
    rt: &tokio::runtime::Runtime,
) -> Option<String> {
    integrity_line_with_timeout(base, auth, rest_status, rt, INTEGRITY_TIMEOUT)
}

/// [`integrity_line`] 的超时可指定形态（测试用短超时钉「超时 → 静默」那一支）。
fn integrity_line_with_timeout(
    base: &str,
    auth: Option<&str>,
    rest_status: Option<StatusCode>,
    rt: &tokio::runtime::Runtime,
    timeout: Duration,
) -> Option<String> {
    if !rest_status.is_some_and(|s| s.is_success()) {
        return None;
    }
    let token = auth.map(str::trim).filter(|t| !t.is_empty());
    let client = http_client_with_timeout(token, timeout).ok()?;
    let counted = rt.block_on(async {
        let resp = client
            .get(format!("{base}/api/admin/integrity"))
            .send()
            .await
            .ok()?;
        if resp.status() != StatusCode::OK {
            return None;
        }
        let body: serde_json::Value = resp.json().await.ok()?;
        let count = body["revived_applied_proposals"].as_array().map(Vec::len)?;
        Some((count, body["truncated"] == serde_json::Value::Bool(true)))
    })?;
    let (count, truncated) = counted;
    let mut line = ctf("doctor.integrity", &[("n", &count.to_string())]);
    if count > 0 {
        line.push_str(&ct("doctor.integrity_fix"));
    }
    if truncated {
        line.push_str(&ct("doctor.integrity_truncated"));
    }
    Some(line)
}

/// 后端显示行：REST 探测到的 `x-lingtai-storage` 头 →
/// `存储后端: sqlite|postgres`；头缺失（旧版服务端）→ "未知"——
/// 向后兼容：旧服务端不因新头缺失而 FAIL。
fn storage_line(v: Option<&str>) -> String {
    ctf(
        "doctor.storage",
        &[("v", v.unwrap_or(&ct("doctor.storage_unknown")))],
    )
}

/// 鉴权探测行：由 REST 检测拿到的 HTTP 状态 + 本机 token 配置推断——
/// - 401 = 服务端鉴权开启：无 token → 提示配置链（LINGTAI_TOKEN /
///   `[client] auth_token`）；带 token → token 被拒（错误或已轮换）；
/// - 2xx 无 token = 鉴权关闭（开启态无凭证必 401，2xx 即证明关闭）；
/// - 2xx 带 token = 凭证已携带（服务端开启或关闭均可通过）；
/// - 其他有响应状态（404/500/302 等）→ 如实显示状态码
///   （非 401/2xx 无法判定鉴权态，但"有响应"是事实，不得写成未获得响应）；
/// - 无响应（不可达/超时）→ 未知（两项检测已按各自详情 FAIL）。
fn auth_line(rest_status: Option<StatusCode>, token: Option<&str>) -> String {
    let has_token = token.map(str::trim).filter(|t| !t.is_empty()).is_some();
    let desc = match rest_status {
        Some(s) if s == StatusCode::UNAUTHORIZED => {
            if has_token {
                ct("doctor.auth.on_rejected")
            } else {
                ct("doctor.auth.on_no_token")
            }
        }
        Some(s) if s.is_success() => {
            if has_token {
                ct("doctor.auth.carried")
            } else {
                ct("doctor.auth.off")
            }
        }
        Some(s) => ctf("doctor.auth.unknown_status", &[("s", &s.to_string())]),
        None => ct("doctor.auth.unknown_no_resp"),
    };
    ctf("doctor.auth.label", &[("d", &desc)])
}

/// REST 可达性：GET /api/index?max_lines=1（真实 HTTP），报耗时；顺带探测
/// `x-lingtai-storage` 响应头（serve 的 /api/* 中间件统一注入）。
/// `auth` 随请求注入；HTTP 状态记录进 Check.status 供鉴权探测行。
fn check_rest(base: &str, auth: Option<&str>, rt: &tokio::runtime::Runtime) -> Check {
    let url = format!("{base}/api/index?max_lines=1");
    let client = match http_client(auth) {
        Ok(c) => c,
        Err(e) => {
            return Check::new(
                "REST /api/index",
                false,
                ctf("doctor.client_build_fail", &[("e", &format!("{e}"))]),
            );
        }
    };
    let started = Instant::now();
    // 探测结果三态：2xx（附 storage 头）/ 非 2xx（附详情，含 401）/
    // 连接失败（含超时提示）——状态码单列供鉴权探测行消费
    let outcome = rt.block_on(async {
        match client.get(&url).send().await {
            Err(e) => RestProbe::Unreachable(format!("{e}{}", timeout_hint(&e))),
            Ok(resp) => {
                let status = resp.status();
                let storage = resp
                    .headers()
                    .get("x-lingtai-storage")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let body = resp.text().await.unwrap_or_default();
                if status.is_success() {
                    RestProbe::Ok(status, storage)
                } else {
                    RestProbe::Bad(status, format!("HTTP {status}: {}", truncate(&body)))
                }
            }
        }
    });
    let elapsed = started.elapsed().as_millis();
    match outcome {
        RestProbe::Ok(status, storage) => Check::new(
            "REST /api/index",
            true,
            ctf("doctor.rest_ok", &[("ms", &elapsed.to_string())]),
        )
        .with_storage(storage)
        .with_status(status),
        RestProbe::Bad(status, e) => Check::new(
            "REST /api/index",
            false,
            ctf("doctor.unreachable", &[("e", &e)]),
        )
        .with_status(status),
        RestProbe::Unreachable(e) => Check::new(
            "REST /api/index",
            false,
            ctf("doctor.unreachable", &[("e", &e)]),
        ),
    }
}

/// REST 探测结果（check_rest 内部三态）。
enum RestProbe {
    /// 2xx：附 `x-lingtai-storage` 头值（可空）
    Ok(StatusCode, Option<String>),
    /// 非 2xx（含 401 鉴权拒绝）：附失败详情
    Bad(StatusCode, String),
    /// 连接失败/超时（无 HTTP 状态可言）
    Unreachable(String),
}

/// MCP 握手：POST /mcp initialize。报文与 scripts/accept-m1.sh 一致；rmcp
/// streamable-http 要求同时接受 JSON 与 SSE（双 Accept 头，否则 406）；
/// 响应体（SSE 事件）里应含 serverInfo 的 "lingtai"。
/// `auth` 随请求注入。
fn check_mcp(base: &str, auth: Option<&str>, rt: &tokio::runtime::Runtime) -> Check {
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
    let client = match http_client(auth) {
        Ok(c) => c,
        Err(e) => {
            return Check::new(
                "MCP /mcp initialize",
                false,
                ctf(
                    "doctor.mcp_handshake_fail",
                    &[(
                        "e",
                        &ctf("doctor.client_build_fail", &[("e", &format!("{e}"))]),
                    )],
                ),
            );
        }
    };
    let outcome = rt.block_on(async {
        // .json() 自动置 content-type: application/json；accept 必须双类型
        let resp = client
            .post(&url)
            .header("accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await;
        match resp {
            Err(e) => Err(format!("{e}{}", timeout_hint(&e))),
            Ok(resp) => {
                let status = resp.status();
                match resp.text().await {
                    Err(e) => Err(ctf(
                        "doctor.read_body_fail",
                        &[("e", &format!("{e}{}", timeout_hint(&e)))],
                    )),
                    Ok(text) if status.is_success() && text.contains("lingtai") => {
                        Ok(ct("doctor.mcp_ok_detail"))
                    }
                    Ok(text) => Err(format!("HTTP {status}: {}", truncate(&text))),
                }
            }
        }
    });
    match outcome {
        Ok(_) => Check::new("MCP /mcp initialize", true, ct("doctor.mcp_ok_detail")),
        Err(e) => Check::new(
            "MCP /mcp initialize",
            false,
            ctf("doctor.mcp_handshake_fail", &[("e", &e)]),
        ),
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

/// 单项检测结果；`storage` 为 REST 探测到的后端标识（可空——
/// 旧版服务端无 `x-lingtai-storage` 头）；`status` 为拿到的 HTTP 状态
/// （鉴权探测行消费，连接失败 → None）。
struct Check {
    name: &'static str,
    ok: bool,
    detail: String,
    storage: Option<String>,
    status: Option<StatusCode>,
}

impl Check {
    fn new(name: &'static str, ok: bool, detail: String) -> Self {
        Self {
            name,
            ok,
            detail,
            storage: None,
            status: None,
        }
    }

    /// 附后端标识（builder 形态：REST 检查项专属）。
    fn with_storage(mut self, storage: Option<String>) -> Self {
        self.storage = storage;
        self
    }

    /// 附 HTTP 状态（builder 形态：REST 检查项专属）。
    fn with_status(mut self, status: StatusCode) -> Self {
        self.status = Some(status);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_memory::Lingtai;
    use lingtai_server::{AppState, build_router, build_router_with_auth};
    use std::sync::Arc;

    /// doctor 鉴权测试共用 token。
    const TOK: &str = "tok-doctor-m8";

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Runtime::new().unwrap()
    }

    /// 起真实 `build_router`（doctor 走真实 HTTP，oneshot 不行）于 127.0.0.1:0
    /// 随机端口，返回根地址。
    async fn spawn_serve(dir: &std::path::Path) -> String {
        let lt = Arc::new(Lingtai::open(dir).unwrap());
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router(AppState {
            system_config: Default::default(),
            lt,
            governance: lingtai_server::governance::GovernanceGate::default(),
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
        let (table, failed) = run(&base, None, &rt);
        assert!(!failed, "真实 serve 应全部通过：\n{table}");
        assert!(table.contains("REST /api/index"));
        assert!(table.contains("MCP /mcp initialize"));
        assert_eq!(table.matches("OK").count(), 2, "两项均应 OK：\n{table}");
        assert!(!table.contains("FAIL"));
    }

    /// M4-B3：探测 `x-lingtai-storage` 头 → 输出加一行后端显示（真实
    /// serve = sqlite 后端）；显示行不是检查项——不影响 OK 计数。
    #[test]
    fn storage_backend_line_reported_for_real_serve() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let base = rt.block_on(spawn_serve(dir.path()));
        let (out, failed) = run(&base, None, &rt);
        assert!(!failed);
        assert!(
            out.contains("存储后端: sqlite"),
            "应显示后端（x-lingtai-storage 头）：\n{out}"
        );
    }

    /// M4-B3 向后兼容：M4 前的旧版服务端无 `x-lingtai-storage` 头——
    /// 两项连通性检查照常 OK，后端行显示"未知"，不构成 FAIL。
    #[test]
    fn legacy_server_without_header_shows_unknown_backend() {
        let rt = rt();
        let base = rt.block_on(async {
            // 最小假服务：/api/index 200 无新头；/mcp initialize 应答含
            // lingtai 的 SSE 形状（doctor 两项检查可过、头缺失）
            let app = axum::Router::new()
                .route("/api/index", axum::routing::get(|| async { "index" }))
                .route(
                    "/mcp",
                    axum::routing::post(|| async {
                        (
                            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                            "data: {\"serverInfo\":{\"name\":\"lingtai\"}}\n\n",
                        )
                    }),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            format!("http://{addr}")
        });
        let (out, failed) = run(&base, None, &rt);
        assert!(!failed, "旧版服务端不得因缺头而 FAIL：\n{out}");
        assert!(out.contains("存储后端: 未知"), "头缺失应显示未知：\n{out}");
        assert_eq!(out.matches("OK").count(), 2, "连通性两项照常 OK：\n{out}");
    }

    #[test]
    fn unreachable_server_fails_and_execute_errors() {
        // 先占一个随机端口再释放：该端口无人监听，连接必被拒
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let base = format!("http://127.0.0.1:{port}");
        let (table, failed) = run(&base, None, &rt());
        assert!(failed);
        assert!(table.contains("FAIL"));
        // 任一 FAIL → execute 返回 Err（main 以退出码 1 结束）
        assert!(execute(&base, None).is_err());
    }

    /// TCP 可 accept 但永不读写的「黑洞」地址（挂死的 serve / 经慢代理的黑洞
    /// 端口）：无超时保护的 doctor 会在此永久挂起。doctor 必须在秒级判 FAIL。
    #[tokio::test]
    async fn black_hole_server_times_out_as_fail() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // accept 并持有连接（不读不写），连接保持建立但永无响应
        tokio::spawn(async move {
            let mut held = Vec::new();
            loop {
                match listener.accept().await {
                    Ok((s, _)) => held.push(s),
                    Err(_) => return,
                }
            }
        });
        let base = format!("http://{addr}");

        // run 内部自建 Runtime block_on，不能在异步上下文直接调 → spawn_blocking；
        // 外层 timeout 兜底断言「不挂起」（两项检查各 5s 超时 + 余量）。
        // 看门狗 30s（M13 终审裁定自 15s 放宽）：断言语义是「不挂起」而非
        // 「15 秒内」——满载并行/双全量并发下 5s 余量曾四度产生 Elapsed
        // 假失败（doctor.rs 行为零改动、空闲机权威跑恒绿）；放宽去掉调度
        // 噪声，不弱化挂起检测（黑洞仍被内层 5s×2 判 FAIL）。
        let (table, failed) = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            tokio::task::spawn_blocking(move || {
                run(&base, None, &tokio::runtime::Runtime::new().unwrap())
            }),
        )
        .await
        .expect("doctor 不应挂起：黑洞地址必须因超时而失败")
        .expect("spawn_blocking join 失败");
        assert!(failed);
        assert_eq!(table.matches("FAIL").count(), 2, "两项均应 FAIL：\n{table}");
        assert!(table.contains("请求超时"), "失败详情应注明超时：\n{table}");
    }

    // ---- M8-T2：鉴权探测行三态 ----

    /// 同 spawn_serve 但鉴权开启（`auth_token = TOK`）。
    async fn spawn_serve_auth(dir: &std::path::Path) -> String {
        let lt = Arc::new(Lingtai::open(dir).unwrap());
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router_with_auth(
            AppState {
                system_config: Default::default(),
                lt,
                governance: lingtai_server::governance::GovernanceGate::default(),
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
            },
            Some(TOK.into()),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    /// 鉴权开 + 无 token：两项 401 FAIL，鉴权行提示配置 LINGTAI_TOKEN /
    /// [client] auth_token。
    #[test]
    fn auth_on_without_token_fails_with_config_hint() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let base = rt.block_on(spawn_serve_auth(dir.path()));
        let (out, failed) = run(&base, None, &rt);
        assert!(failed, "鉴权开而无 token 必须 FAIL：\n{out}");
        assert!(out.contains("401"), "详情应含 401：\n{out}");
        assert!(
            out.contains("服务端鉴权开启"),
            "鉴权行应说明服务端鉴权开启：\n{out}"
        );
        assert!(
            out.contains("LINGTAI_TOKEN"),
            "鉴权行应提示 LINGTAI_TOKEN：\n{out}"
        );
        assert!(
            out.contains("auth_token"),
            "鉴权行应提示 [client] auth_token：\n{out}"
        );
        // execute 同样报错（main 以退出码 1 结束）
        assert!(execute(&base, None).is_err());
    }

    /// 鉴权开 + 带 token：两项 OK（凭证随两项检测注入）。
    #[test]
    fn auth_on_with_token_all_checks_ok() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let base = rt.block_on(spawn_serve_auth(dir.path()));
        let (out, failed) = run(&base, Some(TOK), &rt);
        assert!(!failed, "带正确 token 应全部通过：\n{out}");
        assert_eq!(out.matches("OK").count(), 2, "两项均应 OK：\n{out}");
        assert!(
            out.contains("鉴权: 已携带"),
            "鉴权行应说明凭证已携带：\n{out}"
        );
    }

    /// 鉴权关：带不带 token 都全过（两态 200）；无 token 时鉴权行明确"关闭"。
    #[test]
    fn auth_off_both_with_and_without_token_ok() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let base = rt.block_on(spawn_serve(dir.path()));
        let (out_none, failed_none) = run(&base, None, &rt);
        assert!(!failed_none, "鉴权关 + 无 token 不得 FAIL：\n{out_none}");
        assert!(
            out_none.contains("鉴权: 关闭"),
            "无 token 探测 200 = 鉴权关闭：\n{out_none}"
        );
        let (out_tok, failed_tok) = run(&base, Some(TOK), &rt);
        assert!(!failed_tok, "鉴权关 + 带 token 不得 FAIL：\n{out_tok}");
        assert_eq!(
            out_tok.matches("OK").count(),
            2,
            "带 token 两项照常 OK：\n{out_tok}"
        );
    }

    /// 非常规状态码（M8-T3 措辞修正，T2 评审 Minor 1）：404/500/302 等
    /// **有响应**状态——鉴权行如实显示状态码，不得谎称"未获得响应"；
    /// 真正的无响应（None）才保留原措辞。
    #[test]
    fn auth_line_reports_nonstandard_status_codes_truthfully() {
        for code in [
            StatusCode::NOT_FOUND,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::FOUND, // 302：UI 鉴权开态对 GET 的重定向
            StatusCode::BAD_GATEWAY,
        ] {
            let line = auth_line(Some(code), None);
            assert!(
                line.contains(&code.as_str().to_string()),
                "{code} 应如实显示状态码：{line}"
            );
            assert!(
                line.contains("无法判定鉴权状态"),
                "{code} 应说明无法判定：{line}"
            );
            assert!(
                !line.contains("未获得响应"),
                "{code} 有响应，不得谎称未获得响应：{line}"
            );
        }
        // 真正的无响应（连接失败/超时）保持原措辞
        let none = auth_line(None, None);
        assert!(none.contains("未获得响应"), "无响应态保持原措辞：{none}");
    }
    // ---- 存量自检显示行（wiremock 桩）----

    use wiremock::matchers::{header, header_exists, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// doctor 两项检测都能过的最小桩：`/api/index` 200、`/mcp` initialize 应答含 lingtai。
    async fn two_checks_server() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/index"))
            .respond_with(ResponseTemplate::new(200).set_body_string("index"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("data: {\"serverInfo\":{\"name\":\"lingtai\"}}\n\n"),
            )
            .mount(&server)
            .await;
        server
    }

    /// `/api/admin/integrity` 的桩：GET 应答给定状态与正文，期望被调 `times` 次；
    /// `bearer = Some(..)` 另要求 `Authorization: Bearer <token>` 头（钉凭证随请求带上），
    /// `None` 不限请求头。
    fn integrity_mock(
        bearer: Option<&str>,
        status: StatusCode,
        body: serde_json::Value,
        times: u64,
    ) -> Mock {
        let given = Mock::given(method("GET")).and(path("/api/admin/integrity"));
        let given = match bearer {
            Some(tok) => given.and(header("Authorization", format!("Bearer {tok}"))),
            None => given,
        };
        given
            .respond_with(ResponseTemplate::new(status.as_u16()).set_body_json(body))
            .expect(times)
    }

    /// `/api/admin/integrity` 的 200 正文：`n` 条复活行。
    fn revived_body(n: usize) -> serde_json::Value {
        let ids: Vec<String> = (0..n).map(|i| format!("01ID{i:012}")).collect();
        serde_json::json!({
            "revived_applied_proposals": ids,
            "checked_at": "2026-12-29T00:00:00Z",
        })
    }

    /// 200 两条 + `truncated: true` 的正文。
    fn truncated_body() -> serde_json::Value {
        let mut body = revived_body(2);
        body["truncated"] = serde_json::Value::Bool(true);
        body
    }

    const INTEGRITY_LINE_MARK: &str = "存量自检：";
    /// `doctor.integrity_truncated` 的措辞标记（截断时 N 只是下界）。
    const TRUNCATED_MARK: &str = "下界";

    /// 200 一条 → 行在、数字对、带「怎么办」那句；凭证随请求带上；显示行不是检查项；
    /// 不带 `truncated` 就没有「下界」那句。
    #[test]
    fn integrity_line_reports_the_count_and_the_way_out() {
        let rt = rt();
        let server = rt.block_on(async {
            let server = two_checks_server().await;
            integrity_mock(Some("tok"), StatusCode::OK, revived_body(2), 1)
                .mount(&server)
                .await;
            server
        });
        let (out, failed) = run(&server.uri(), Some("tok"), &rt);
        assert!(!failed, "{out}");
        assert!(
            out.contains("存量自检：回到待审的已应用提案 2 条"),
            "行在、数字对：{out}"
        );
        assert!(
            out.contains("在审核队列把它们归档"),
            "多于零条带怎么办：{out}"
        );
        assert!(
            !out.contains(TRUNCATED_MARK),
            "不截断不带「下界」那句：{out}"
        );
        assert_eq!(out.matches("OK").count(), 2, "显示行不是检查项：{out}");
        rt.block_on(server.verify());
    }

    /// 200 两条 + `truncated: true` → 行在、数字对、带怎么办、再带「N 只是下界」那句；
    /// `truncated: false` 与不带该键都不带这句。
    #[test]
    fn integrity_line_marks_truncation_as_a_lower_bound() {
        let rt = rt();
        let server = rt.block_on(async {
            let server = two_checks_server().await;
            integrity_mock(Some("tok"), StatusCode::OK, truncated_body(), 1)
                .mount(&server)
                .await;
            server
        });
        let (out, failed) = run(&server.uri(), Some("tok"), &rt);
        assert!(!failed, "{out}");
        assert!(
            out.contains("存量自检：回到待审的已应用提案 2 条"),
            "行在、数字对：{out}"
        );
        assert!(out.contains("在审核队列把它们归档"), "带怎么办：{out}");
        assert!(
            out.contains("只扫了前 10000 条待审行") && out.contains(TRUNCATED_MARK),
            "截断时带「N 只是下界」那句：{out}"
        );
        assert_eq!(out.matches("OK").count(), 2, "显示行不是检查项：{out}");
        rt.block_on(server.verify());

        let mut not_truncated = revived_body(2);
        not_truncated["truncated"] = serde_json::Value::Bool(false);
        for (why, body) in [
            ("truncated: false", not_truncated),
            ("不带 truncated", revived_body(2)),
        ] {
            let server = rt.block_on(async {
                let server = two_checks_server().await;
                integrity_mock(Some("tok"), StatusCode::OK, body, 1)
                    .mount(&server)
                    .await;
                server
            });
            let (out, failed) = run(&server.uri(), Some("tok"), &rt);
            assert!(!failed, "{why}：{out}");
            assert!(
                out.contains(INTEGRITY_LINE_MARK) && !out.contains(TRUNCATED_MARK),
                "{why} 行在、不带「下界」那句：{out}"
            );
            rt.block_on(server.verify());
        }
    }

    /// 200 零条 → 行在、没有「怎么办」那句。
    #[test]
    fn integrity_line_has_no_hint_when_nothing_is_revived() {
        let rt = rt();
        let server = rt.block_on(async {
            let server = two_checks_server().await;
            integrity_mock(Some("tok"), StatusCode::OK, revived_body(0), 1)
                .mount(&server)
                .await;
            server
        });
        let (out, failed) = run(&server.uri(), Some("tok"), &rt);
        assert!(!failed, "{out}");
        assert!(
            out.contains("存量自检：回到待审的已应用提案 0 条"),
            "零条行在：{out}"
        );
        assert!(!out.contains("归档"), "零条不带怎么办：{out}");
        rt.block_on(server.verify());
    }

    /// 404（旧服务端没有这个面）/ 403 / 401 / 500、200 却不合形 → 静默：没有这一行，
    /// 两项连通性检测照常 OK。
    #[test]
    fn integrity_line_is_silent_when_the_endpoint_does_not_answer() {
        let rt = rt();
        let cases: Vec<(StatusCode, serde_json::Value)> = vec![
            (
                StatusCode::NOT_FOUND,
                serde_json::json!({"error": "not found"}),
            ),
            (
                StatusCode::FORBIDDEN,
                serde_json::json!({"error": "forbidden"}),
            ),
            (
                StatusCode::UNAUTHORIZED,
                serde_json::json!({"error": "unauthorized"}),
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::json!({"error": "internal error"}),
            ),
            (
                StatusCode::OK,
                serde_json::json!({"checked_at": "2026-12-29T00:00:00Z"}),
            ),
        ];
        for (code, body) in cases {
            let server = rt.block_on(async {
                let server = two_checks_server().await;
                integrity_mock(Some("tok"), code, body, 1)
                    .mount(&server)
                    .await;
                server
            });
            let (out, failed) = run(&server.uri(), Some("tok"), &rt);
            assert!(!failed, "{code}：{out}");
            assert!(
                !out.contains(INTEGRITY_LINE_MARK),
                "{code} 静默、没有这一行：{out}"
            );
            assert_eq!(out.matches("OK").count(), 2, "{code}：两项照常 OK：{out}");
            rt.block_on(server.verify());
        }
    }

    /// 无 token 也发这一请求（端点在信任态部署本就开放，那恰是这一行最可能的主场）：
    /// 200 两条 → 行在、数字对、带怎么办；请求不带 Authorization 头（带头的那条桩期望零次）；
    /// 空白 token 同无 token；显示行不是检查项。
    #[test]
    fn integrity_line_is_sent_without_a_token() {
        let rt = rt();
        let server = rt.block_on(async {
            let server = two_checks_server().await;
            Mock::given(method("GET"))
                .and(path("/api/admin/integrity"))
                .and(header_exists("Authorization"))
                .respond_with(ResponseTemplate::new(500))
                .expect(0)
                .mount(&server)
                .await;
            integrity_mock(None, StatusCode::OK, revived_body(2), 2)
                .mount(&server)
                .await;
            server
        });
        for (why, auth) in [("无 token", None), ("空白 token", Some("   "))] {
            let (out, failed) = run(&server.uri(), auth, &rt);
            assert!(!failed, "{why}：{out}");
            assert!(
                out.contains("存量自检：回到待审的已应用提案 2 条"),
                "{why} 行在、数字对：{out}"
            );
            assert!(
                out.contains("在审核队列把它们归档"),
                "{why} 带怎么办：{out}"
            );
            assert_eq!(
                out.matches("OK").count(),
                2,
                "{why}：显示行不是检查项：{out}"
            );
        }
        rt.block_on(server.verify());
    }

    /// 无 token + 401（有鉴权的部署）→ 静默：没有这一行，两项连通性检测照常 OK；
    /// 请求照发（桩期望一次）。
    #[test]
    fn integrity_line_without_a_token_is_silent_when_auth_is_on() {
        let rt = rt();
        let server = rt.block_on(async {
            let server = two_checks_server().await;
            integrity_mock(
                None,
                StatusCode::UNAUTHORIZED,
                serde_json::json!({"error": "unauthorized"}),
                1,
            )
            .mount(&server)
            .await;
            server
        });
        let (out, failed) = run(&server.uri(), None, &rt);
        assert!(!failed, "{out}");
        assert!(
            !out.contains(INTEGRITY_LINE_MARK),
            "401 静默、没有这一行：{out}"
        );
        assert_eq!(out.matches("OK").count(), 2, "两项照常 OK：{out}");
        rt.block_on(server.verify());
    }

    /// REST 不可达（/api/index 500）→ 两项 FAIL、这一请求不发（带不带 token 都不发）。
    #[test]
    fn integrity_line_is_not_requested_when_rest_is_down() {
        let rt = rt();
        let server = rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/index"))
                .respond_with(ResponseTemplate::new(500))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/mcp"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string("data: {\"serverInfo\":{\"name\":\"lingtai\"}}\n\n"),
                )
                .mount(&server)
                .await;
            integrity_mock(None, StatusCode::OK, revived_body(1), 0)
                .mount(&server)
                .await;
            server
        });
        for auth in [Some("tok"), None] {
            let (out, failed) = run(&server.uri(), auth, &rt);
            assert!(failed, "REST 500 → FAIL：{out}");
            assert!(
                !out.contains(INTEGRITY_LINE_MARK),
                "REST 不可达没有这一行：{out}"
            );
        }
        rt.block_on(server.verify());
    }

    /// 超时 / 发送失败 → 静默：服务端延迟远大于该请求的超时 → 到点放弃、不等延迟放行；
    /// 连接被拒 → 同样静默。两条都远快于 [`INTEGRITY_TIMEOUT`]（真实超时 15 秒，这里用短超时
    /// 钉同一支）。
    #[test]
    fn integrity_line_is_silent_on_timeout_or_send_failure() {
        let rt = rt();
        let server = rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/admin/integrity"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(revived_body(2))
                        .set_delay(Duration::from_secs(30)),
                )
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let timeout = Duration::from_millis(300);
        let started = std::time::Instant::now();
        let line = integrity_line_with_timeout(
            &server.uri(),
            Some("tok"),
            Some(StatusCode::OK),
            &rt,
            timeout,
        );
        assert!(line.is_none(), "超时 → 静默：{line:?}");
        let elapsed = started.elapsed();
        assert!(
            elapsed >= timeout && elapsed < Duration::from_secs(10),
            "到点就放弃、不等 30 秒的延迟：{elapsed:?}"
        );
        rt.block_on(server.verify());

        // 发送失败：先占一个随机端口再释放，连接必被拒
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let started = std::time::Instant::now();
        let line = integrity_line_with_timeout(
            &format!("http://127.0.0.1:{port}"),
            Some("tok"),
            Some(StatusCode::OK),
            &rt,
            INTEGRITY_TIMEOUT,
        );
        assert!(line.is_none(), "连接被拒 → 静默：{line:?}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "连接被拒不等到超时：{:?}",
            started.elapsed()
        );
    }

    /// 真实 serve：带超管 token 时端点答 200、零条（新库）——行在、不带怎么办；
    /// 鉴权关 + 带 token 的既有用例同一形态。
    #[test]
    fn integrity_line_against_real_serve_reports_zero() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let base = rt.block_on(spawn_serve_auth(dir.path()));
        let (out, failed) = run(&base, Some(TOK), &rt);
        assert!(!failed, "{out}");
        assert!(
            out.contains("存量自检：回到待审的已应用提案 0 条"),
            "真实 serve 的存量自检行：{out}"
        );
        assert!(!out.contains("归档"), "零条不带怎么办：{out}");
    }

    /// 真实 serve 的信任态（鉴权关）+ 无 token：端点开放、答 200 零条——行在。
    #[test]
    fn integrity_line_without_a_token_against_real_serve_reports_zero() {
        let dir = tempfile::tempdir().unwrap();
        let rt = rt();
        let base = rt.block_on(spawn_serve(dir.path()));
        let (out, failed) = run(&base, None, &rt);
        assert!(!failed, "{out}");
        assert!(
            out.contains("存量自检：回到待审的已应用提案 0 条"),
            "信任态无 token 的存量自检行：{out}"
        );
        assert!(!out.contains("归档"), "零条不带怎么办：{out}");
    }
}
