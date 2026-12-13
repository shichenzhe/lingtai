//! M94-T2 集成测试：stateless（2026-07-28 代际）身份链 wire 回归锚 +
//! 双代际协议版本广告 + 裸 POST 老代际语义锁。oneshot 驱动真实 router；
//! sqlite 临时库；身份形态 = bootstrap 超管 + users 表 DB 源 + MCP OAuth
//! （JWT 臂；harness 整体复制 tests/mcp_identity.rs 的 helper 区——测试
//! 文件独立惯例，不 import 其它测试文件）。
//!
//! 三臂：
//! 1. stateless 直连（无 initialize、无 Mcp-Session-Id，`_meta` 携
//!    2026-07-28 代际信号，tower 据此走 stateless 路径、整个
//!    http::request::Parts 入 request extensions）→ 工具层身份钳制与
//!    legacy session 同语义（普通用户恒 personal:<sub>）；
//! 2. server/discover（MUST，框架由 supported_protocol_versions+get_info
//!    构成）→ supportedVersions 精确双代际 [2026-07-28, 2025-06-18]
//!    （2025-11-25 不入列——已裁定）；
//! 3. 无 `_meta` 信号的裸 POST → 不触发 stateless 分支（会话缺失类
//!    失败，非 200 成功——与 0.6.4 相同的失败形态）。

mod common;

use common::{DataDir, create_user};

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer, MemoryBackend, render_skill_md};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::ldap::MockVerifier;
use lingtai_server::oauth::{OAuthCfg, OAuthState};
use lingtai_server::{AppState, LdapCfg, build_router_with_identities};
use lingtai_types::model::{MemoryStatus, MemoryType, NewEvent, NewMemory};
use tower::ServiceExt;

/// bootstrap 超管 token（cookie/bearer 呈递即超管 "default"）。
const ADMIN_TOKEN: &str = "tok-admin";
/// HS256 测试密钥（32 字节下限——validate_oauth 的最小合法形态）。
const SIGNING_KEY: &str = "0123456789abcdef0123456789abcdef";
/// RFC 7636 附录 B 的 verifier 向量（43 字符——合法下限形态）。
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
/// 上 verifier 的 S256 challenge（b64url(sha256(verifier))，恰 43 字符）。
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
/// 注册用回调（MCP 本地回环形态：http + 127.0.0.1 + 任意端口）。
const REDIRECT_URI: &str = "http://127.0.0.1:8931/callback";
/// 播种检索共用关键字（ASCII 词嵌中文正文，jieba 分词——与 mcp_identity
/// 的 m76idnt 同形态）。
const SEED_KW: &str = "m94stls";
/// 超管直通臂播种共用关键字（与 SEED_KW 同形态）。
const SUPER_KW: &str = "m95supr";
/// 订阅点亮臂（M95-T3）播种正文关键字。
const SUB_KW: &str = "m95subs";
/// ack 到达等待时限（订阅流长开——ack 为首个通知，正常亚秒）。
const ACK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// 单轮通知等待时限（listen 1s 轮询窗——两跳余量）。
const NOTIFY_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// 夹具：router + core 直插口（M95 skills 供给面播种用——`lt.add` 绕过
/// pending 审批流直落 Active 行，M92 direct.rs 测试同款形态）+ 数据目录
/// 守卫（目录保活随返回值同寿命）。
struct Fixture {
    app: axum::Router,
    lt: Arc<Lingtai>,
    _dir: DataDir,
}

/// 装配（生产形态 AppState + db_backed 身份表开 ldap login 放行位 +
/// Mock 验证器——复制 tests/mcp_identity.rs 的 build_app，差异一处：
/// 不带 `backend_owner` 参数化（本文件无 owner 覆盖对照臂）；M95 增
/// `skills_supply` 参数化（供给开关臂））。
fn build_app(
    lt: &Arc<Lingtai>,
    backend_owner: &str,
    with_oauth: bool,
    skills_supply: bool,
) -> (axum::Router, Option<Arc<OAuthState>>) {
    let backend = Arc::new(DirectBackend::new(
        Arc::clone(lt),
        "personal:default",
        backend_owner,
        None,
    ));
    let ids = AuthIdentities::db_backed(Some(ADMIN_TOKEN.into()), Arc::clone(lt)).with_ldap_login();
    let oauth = with_oauth.then(|| {
        Arc::new(OAuthState::new(
            OAuthCfg {
                signing_key: SIGNING_KEY.into(),
                token_ttl_secs: 3600,
            },
            Arc::new(ids.clone()),
        ))
    });
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(lt),
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply,
        },
        ldap: Some(LdapCfg {
            url: "ldap://ldap.example.com:389".into(),
            dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
            ..LdapCfg::default()
        }),
        ldap_verifier: Some(
            Arc::new(MockVerifier::new()) as Arc<dyn lingtai_server::ldap::LdapVerifier>
        ),
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: oauth.clone(),
        metrics: None,
    };
    (build_router_with_identities(state, Some(ids)), oauth)
}

/// 已鉴权夹具（oauth 在场——JWT 臂可用；`owner` = DirectBackend 配置
/// owner，缺省 "default" 与生产缺省部署同值）。M95 增供给开关变体。
fn authed_fixture_supply(owner: &str, skills_supply: bool) -> Fixture {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, owner, true, skills_supply);
    Fixture {
        app,
        lt: Arc::clone(&lt),
        _dir: dir,
    }
}

fn authed_fixture(owner: &str) -> Fixture {
    authed_fixture_supply(owner, true)
}

/// 任意 method + 头 + body 的请求（owned 头，免生命周期纠缠）。
async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(k.as_str(), v.as_str());
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

/// 响应体 JSON。
async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// 响应体文本（SSE 面断言用）。
async fn text_body(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).expect("响应体应为 UTF-8")
}

/// 完整授权链拿普通用户 JWT（register → approve〔cookie = 用户静态
/// token〕→ token 交换；形态复制 tests/mcp_identity.rs 同名流）。
async fn user_jwt(app: &axum::Router, user_token: &str) -> String {
    // register（public client 无认证——R-M73-3）
    let resp = req(
        app,
        "POST",
        "/oauth/register",
        &[("content-type".to_string(), "application/json".to_string())],
        &serde_json::json!({ "client_name": null, "redirect_uris": [REDIRECT_URI] }).to_string(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "注册应 201");
    let client_id = json_body(resp).await["client_id"]
        .as_str()
        .expect("应含 client_id")
        .to_string();

    // approve（cookie 呈递用户 token——授权者即该用户）→ 302 取 code
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in [
        ("client_id", client_id.as_str()),
        ("redirect_uri", REDIRECT_URI),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "st-m94"),
        ("decision", "approve"),
    ] {
        ser.append_pair(k, v);
    }
    let resp = req(
        app,
        "POST",
        "/oauth/authorize",
        &[
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            ("cookie".to_string(), format!("lingtai_auth={user_token}")),
        ],
        &ser.finish(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "approve 应 302");
    let loc = resp
        .headers()
        .get(header::LOCATION)
        .expect("应有 Location 头")
        .to_str()
        .expect("Location 应为 ASCII");
    let code = form_urlencoded::parse(
        loc.strip_prefix(&format!("{REDIRECT_URI}?"))
            .expect("Location 应以 redirect_uri? 开头")
            .as_bytes(),
    )
    .find(|(k, _)| k == "code")
    .map(|(_, v)| v.into_owned())
    .expect("应带 code");

    // token 交换（verifier 与 challenge 配对）
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in [
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("code_verifier", VERIFIER),
        ("client_id", client_id.as_str()),
        ("redirect_uri", REDIRECT_URI),
    ] {
        ser.append_pair(k, v);
    }
    let resp = req(
        app,
        "POST",
        "/oauth/token",
        &[(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )],
        &ser.finish(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "token 交换应 200");
    json_body(resp).await["access_token"]
        .as_str()
        .expect("应含 access_token")
        .to_string()
}

/// MCP initialize（JSON-RPC over streamable http，形态复制 tests/
/// mcp_identity.rs 同名流）——返回响应（`mcp-session-id` 头在断言侧自取）。
async fn mcp_initialize(app: &axum::Router, auth: Option<&str>) -> axum::http::Response<Body> {
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "m94-stateless-test", "version": "0"}
        }
    });
    let mut b = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(a) = auth {
        b = b.header(header::AUTHORIZATION, a);
    }
    app.clone()
        .oneshot(b.body(Body::from(init.to_string())).unwrap())
        .await
        .unwrap()
}

/// MCP 三步会话（initialize → notifications/initialized → tools/call），
/// 全程带 Authorization 头（auth_mw 逐请求判定——extensions 不跨请求，
/// 会话只承载协议态；无鉴权臂传 None）。返回 tools/call 的 SSE 响应体
/// 文本（legacy 对照面——本文件的 stateless 臂经 `stateless_rpc` 直连）。
async fn mcp_tools_call(
    app: &axum::Router,
    auth: Option<&str>,
    name: &str,
    arguments: serde_json::Value,
) -> String {
    let resp = mcp_initialize(app, auth).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "initialize 应 200（MCP 协议响应）"
    );
    let sid = resp
        .headers()
        .get("mcp-session-id")
        .expect("initialize 应下发会话 id")
        .to_str()
        .expect("会话 id 应为 ASCII")
        .to_string();
    let mut headers = vec![
        ("content-type".to_string(), "application/json".to_string()),
        (
            "accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
        ("mcp-session-id".to_string(), sid),
    ];
    if let Some(a) = auth {
        headers.push(("authorization".to_string(), a.to_string()));
    }
    let mut last = String::new();
    for body in [
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
        .to_string(),
    ] {
        let resp = req(app, "POST", "/mcp", &headers, &body).await;
        assert!(
            resp.status().is_success(),
            "MCP 会话步骤失败：{}",
            resp.status()
        );
        last = text_body(resp).await;
    }
    last
}

/// SSE 体 → tools/call 的 JSON-RPC 响应 JSON（`data:` 行逐行解析，取含
/// `result` 或 `error` 键的首个；工具层 `Err(ErrorData)` 在 rmcp 分发层
/// 折 JSON-RPC error 对象，两形态都收）。
fn sse_rpc_json(body: &str) -> serde_json::Value {
    body.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("data 行应为合法 JSON"))
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .unwrap_or_else(|| panic!("SSE 体应含 JSON-RPC 响应：{body}"))
}

/// tools/call 成功结果 → 工具产物 JSON（`structuredContent` 在场取之，
/// 否则 `content[0].text` 再解析——rmcp `Json<T>` 包装两落点同源）。
fn tool_payload(msg: &serde_json::Value) -> serde_json::Value {
    let result = msg
        .get("result")
        .unwrap_or_else(|| panic!("成功响应应有 result：{msg}"));
    if let Some(sc) = result.get("structuredContent") {
        return sc.clone();
    }
    let text = result["content"][0]["text"]
        .as_str()
        .expect("应有 text content");
    serde_json::from_str(text).expect("text content 应为工具产物 JSON")
}

/// stateless 直连请求辅助：无 initialize、无 Mcp-Session-Id，
/// `_meta` 携 2026-07-28 代际信号（tower 据此走 stateless 路径，
/// 整个 http::request::Parts 入 request extensions）。
///
/// 头面为 rmcp 3.12 对 2026-07-28 代际请求的成对闸（缺任一 → 400）：
/// - `MCP-Protocol-Version` 与 `_meta.protocolVersion` 必须同值成对；
/// - 声明版本 >= STANDARD_HEADERS（2026-07-28）还要求 SEP-2243
///   `Mcp-Method` 路由头（tools/call 另要求 `Mcp-Name` = params.name）。
async fn stateless_rpc(
    app: &axum::Router,
    auth: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> axum::http::Response<Body> {
    let mut params = params;
    let meta = params
        .get("_meta")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    params["_meta"] = {
        let mut m = meta;
        m["io.modelcontextprotocol/protocolVersion"] = serde_json::json!("2026-07-28");
        m["io.modelcontextprotocol/clientCapabilities"] = serde_json::json!({ "tools": {} });
        m
    };
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": params
    })
    .to_string();
    let mut headers = vec![
        ("content-type".to_string(), "application/json".to_string()),
        (
            "accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
        ("mcp-protocol-version".to_string(), "2026-07-28".to_string()),
        ("mcp-method".to_string(), method.to_string()),
    ];
    // SEP-2243 Mcp-Name：params.name（tools/call、prompts/get）或
    // params.uri（resources/read 族——M95 resources/read 需带 URI 本身）
    // 承载请求名（rmcp mcp_headers.rs NAME_FROM_NAME/NAME_FROM_URI 实证；
    // 缺值方法如 skills/list、skills/get 不要求该头）。
    if let Some(name) = params.get("name").and_then(|n| n.as_str()) {
        headers.push(("mcp-name".to_string(), name.to_string()));
    } else if let Some(uri) = params.get("uri").and_then(|n| n.as_str()) {
        headers.push(("mcp-name".to_string(), uri.to_string()));
    }
    if let Some(a) = auth {
        headers.push(("authorization".to_string(), a.to_string()));
    }
    req(app, "POST", "/mcp", &headers, &body).await
}

/// 响应 → JSON-RPC 消息（stateless 简单请求在 json_response=false 缺省下
/// 走 SSE 体；兼容直接 JSON 体——两种都收，取首个含 result/error 的）。
///
/// R-M94-T2-3 加固：原 `find_map(可解析).filter(含 result/error)` 形态在
/// notification 前置的 SSE 流上会误 panic——首个 data 行是通知（无
/// result/error）则整个 Option 为 None。改 `mcp_identity.rs::sse_rpc_json`
/// 同款形态：`.map(解析).find(含 result/error)` 逐行跳过非响应行。
async fn rpc_message(resp: axum::http::Response<Body>) -> serde_json::Value {
    let text = text_body(resp).await;
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
        return v;
    }
    text.lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|l| serde_json::from_str::<serde_json::Value>(l).expect("data 行应为合法 JSON"))
        .find(|v| v.get("result").is_some() || v.get("error").is_some())
        .unwrap_or_else(|| panic!("响应应含 JSON-RPC 消息：{text}"))
}

/// 读 SSE 流直到谓词命中或帧数耗尽（订阅流长开，不可读到底）。
///
/// 帧读逐帧加 10s 超时——谓词永不命中且服务端不发不关时测试不得悬挂
/// （帧数 32 只限轮次，单帧 await 本身无界）。
async fn read_stream_until(
    resp: axum::http::Response<Body>,
    mut pred: impl FnMut(&str) -> bool,
) -> String {
    use http_body_util::BodyExt;
    let mut body = resp.into_body();
    let mut acc = String::new();
    for _ in 0..32 {
        let frame = match tokio::time::timeout(
            std::time::Duration::from_secs(10),
            BodyExt::frame(&mut body),
        )
        .await
        {
            Ok(frame) => frame,
            Err(_) => break,
        };
        match frame {
            Some(Ok(frame)) => {
                if let Ok(chunk) = frame.into_data() {
                    acc.push_str(&String::from_utf8_lossy(&chunk));
                    if pred(&acc) {
                        return acc;
                    }
                }
            }
            _ => break,
        }
    }
    acc
}

/// （M95-T3）读 SSE 流直到谓词命中或总时限到——返回累积体与**剩余
/// body** 供续读（订阅流长开读不完；「插入→等通知」轮换重试形态用，
/// `read_stream_until` 只进不出装不下）。帧读超时 = min(剩余时限, 10s)
/// ——单帧防悬挂上限沿用 [`read_stream_until`] 口径。
async fn read_body_for(
    body: Body,
    mut pred: impl FnMut(&str) -> bool,
    total: std::time::Duration,
) -> (Body, String) {
    use http_body_util::BodyExt;
    let mut body = body;
    let mut acc = String::new();
    let deadline = tokio::time::Instant::now() + total;
    loop {
        let budget = deadline.saturating_duration_since(tokio::time::Instant::now());
        if budget.is_zero() {
            return (body, acc);
        }
        let frame = match tokio::time::timeout(
            budget.min(std::time::Duration::from_secs(10)),
            BodyExt::frame(&mut body),
        )
        .await
        {
            Ok(frame) => frame,
            Err(_) => return (body, acc),
        };
        match frame {
            Some(Ok(frame)) => {
                if let Ok(chunk) = frame.into_data() {
                    acc.push_str(&String::from_utf8_lossy(&chunk));
                    if pred(&acc) {
                        return (body, acc);
                    }
                }
            }
            _ => return (body, acc),
        }
    }
}

/// SSE 累积体中含 `frag` 的 data 行 → JSON 值列表（ack / 通知解析）。
fn sse_data_jsons(acc: &str, frag: &str) -> Vec<serde_json::Value> {
    acc.lines()
        .filter(|l| l.starts_with("data: ") && l.contains(frag))
        .filter_map(|l| {
            serde_json::from_str::<serde_json::Value>(l.trim_start_matches("data: ")).ok()
        })
        .collect()
}

/// 递归取 `io.modelcontextprotocol/subscriptionId`（rmcp meta.rs
/// META_KEY_SUBSCRIPTION_ID——ack 与 sink 通知同键承载；ack 经
/// extensions 插入、通知经 get_meta_mut 同键——落点分层但键一致）。
fn find_subscription_id(v: &serde_json::Value) -> Option<serde_json::Value> {
    match v {
        serde_json::Value::Object(m) => m
            .get("io.modelcontextprotocol/subscriptionId")
            .cloned()
            .or_else(|| m.values().find_map(find_subscription_id)),
        serde_json::Value::Array(a) => a.iter().find_map(find_subscription_id),
        _ => None,
    }
}

// ---- 1. stateless 身份链贯穿：钳制与 legacy session 同语义 ----

/// stateless 请求身位贯穿：普通用户（bob）JWT 直发 tools/call memory_search，
/// 钳制语义与 legacy session 一致（IdentityPart 从 stateless Parts 读得，
/// 恒钳 personal:bob——播种即 bob 本人，非超管 owner 强制）。
#[tokio::test]
async fn stateless_identity_flows_and_clamps() {
    let fx = authed_fixture("default");
    let bob_token = create_user(&fx.app, ADMIN_TOKEN, "bob").await;
    let jwt = user_jwt(&fx.app, &bob_token).await;

    // bob 本人播种（非超管 memory_add，owner 强制 sub=bob → personal:bob）
    let seed_body = mcp_tools_call(
        &fx.app,
        Some(&format!("Bearer {bob_token}")),
        "memory_add",
        serde_json::json!({
            "type": "episodic",
            "body": format!("{SEED_KW} stateless 钳制播种样本正文")
        }),
    )
    .await;
    assert!(
        sse_rpc_json(&seed_body).get("error").is_none(),
        "bob 播种应成功：{seed_body}"
    );
    // R-B15-1：wire 播种恒 pending 默认不可检索——本人批转 active
    let seed_id = tool_payload(&sse_rpc_json(&seed_body))["id"]
        .as_str()
        .expect("播种响应含 id")
        .to_string();
    let resp = fx
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/memories/{seed_id}/status"))
                .header("authorization", format!("Bearer {bob_token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"status":"active","reason":"seed"}"#.to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("status 请求");
    assert_eq!(resp.status(), StatusCode::OK, "bob 种子批转");

    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {jwt}")),
        "tools/call",
        serde_json::json!({ "name": "memory_search", "arguments": { "query": SEED_KW } }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(
        msg.get("error").is_none(),
        "stateless memory_search 应成功：{msg}"
    );
    let hits = tool_payload(&msg)["hits"].as_array().cloned().unwrap();
    assert!(!hits.is_empty(), "应命中本人播种");
    for h in &hits {
        assert_eq!(
            h["scope"],
            serde_json::json!("personal:bob"),
            "stateless 路径 scope 钳制须与 legacy session 同语义（恒 personal:bob）"
        );
    }
}

// ---- 2. server/discover：双代际精确广告 ----

/// server/discover（MUST，框架由 supported_protocol_versions+get_info 构成
/// ——DiscoverResult::from_server_info）：supportedVersions 精确断言双代际
/// 列表（顺序即 override 次序；2025-11-25 等其余 KNOWN_VERSIONS 不入列
/// ——已裁定），resultType 必填。鉴权沿 lingtai 零漂移基线（/mcp 恒要求
/// 凭证，auth_mw 无 discover 豁免）——超管 token 呈递。
#[tokio::test]
async fn discover_advertises_both_generations() {
    let fx = authed_fixture("default");
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "server/discover",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    let result = msg.get("result").expect("discover 应有 result");
    let versions = result["supportedVersions"]
        .as_array()
        .expect("应有 supportedVersions");
    let vs: Vec<&str> = versions.iter().filter_map(|v| v.as_str()).collect();
    assert!(vs.contains(&"2026-07-28"), "应广告新代际：{vs:?}");
    assert!(vs.contains(&"2025-06-18"), "应广告老代际：{vs:?}");
    assert_eq!(
        vs,
        vec!["2026-07-28", "2025-06-18"],
        "supportedVersions 精确双代际（2025-11-25 不入列——已裁定）：{vs:?}"
    );
    assert_eq!(
        result["resultType"],
        serde_json::json!("complete"),
        "resultType 必填"
    );
}

// ---- 3. 老代际零漂移对照：裸 POST 不触发 stateless ----

/// 老代际零漂移对照：无 _meta 信号的普通 POST（无 session）行为与
/// 0.6.4 一致——不因新代际存在而改变失败形态：不进 stateless 分支、
/// 不吞出成功应答（会话缺失类错误；initialize 三步流仍走 session，由
/// 既有 mcp_identity.rs 测试矩阵保证）。
#[tokio::test]
async fn plain_post_without_meta_keeps_legacy_semantics() {
    let fx = authed_fixture("default");
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}
    })
    .to_string();
    let resp = req(
        &fx.app,
        "POST",
        "/mcp",
        &[
            ("content-type".to_string(), "application/json".to_string()),
            (
                "accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
        ],
        &body,
    )
    .await;
    // 无 session 无 initialize 的裸 POST：会话缺失类错误（rmcp 400
    // Session ID is required），非 200 成功
    assert!(
        !resp.status().is_success(),
        "裸 POST（无 session 无 _meta）不得成功：{}",
        resp.status()
    );
    let text = text_body(resp).await;
    assert!(
        !text.contains("\"tools\""),
        "裸 POST 不得被 stateless 路径吞掉成功应答：{text}"
    );
}

// ---- 4. subscriptions/listen：filter 协商 + 生命周期（M94-T4）----

/// subscriptions/listen 端点生命周期：建立 → ack（wire 方法
/// `notifications/subscriptions/acknowledged`，subscriptionId 在其 _meta，
/// params 形状 = `{ "notifications": SubscriptionFilter }`——rmcp 3.12
/// model.rs:2475/2641 实证）→ 客户端断连 → 服务端 listen 优雅退出（默认
/// 实现等 cancelled）。M94 起诚实不虚诺：accepted filter 由能力面与
/// supported_by 交集裁定——M95-T1 点亮 resources+resourcesListChanged
/// capability 后 resourcesListChanged **开始承诺**（lib.rs M94 注释预告
/// 的「M95 点亮后自动放行」），toolsListChanged 仍不承诺（tools 面未
/// 广告 list_changed）。
///
/// 鉴权与 discover 臂同基线：/mcp 恒要求凭证（auth_mw 无豁免，oauth 在
/// 场时无凭证 401 挑战）——超管 token 呈递（brief 原稿 auth=None 会撞
/// 401 挑战，按文件既有形态适配）。
#[tokio::test]
async fn subscriptions_listen_establishes_and_acks() {
    let fx = authed_fixture("default");
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "subscriptions/listen",
        serde_json::json!({
            "notifications": {
                "toolsListChanged": true,
                "resourcesListChanged": true
            }
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let acc = read_stream_until(resp, |s| {
        s.contains("notifications/subscriptions/acknowledged")
    })
    .await;
    assert!(
        acc.contains("notifications/subscriptions/acknowledged"),
        "SSE 体应含 ack 通知：{acc}"
    );
    // ack 携带 subscriptionId（协议要求，位于通知 _meta）
    assert!(
        acc.contains("subscriptionId"),
        "ack 应带 subscriptionId：{acc}"
    );
    // 诚实性锁（M95-T1 更新承诺面）：resourcesListChanged 已随能力面点亮
    // 开始承诺；toolsListChanged 仍不承诺（tools 未广告 list_changed）
    assert!(
        !acc.contains("\"toolsListChanged\":true"),
        "accepted filter 不得虚诺 toolsListChanged：{acc}"
    );
    assert!(
        acc.contains("\"resourcesListChanged\":true"),
        "M95 点亮 resources 能力后 accepted filter 应承诺 resourcesListChanged：{acc}"
    );
}

// ---- 5. M95 skills 供给面（stateless wire）----

/// M95 播种（M92 direct.rs `list_skills_active_procedural_only` 的 mk 形态
/// 迁移）：core 直插 Active 行——供给面只收 active procedural，wire 播种
/// 不走 memory_add（恒落 pending 必被面级过滤，须绕过审批流直插；brief 裁定）。
async fn seed_row(
    lt: &Arc<Lingtai>,
    type_: MemoryType,
    scope: &str,
    body: &str,
    expires_at: Option<&str>,
) -> String {
    lt.add(NewMemory {
        type_,
        scope: scope.into(),
        title: None,
        body: body.into(),
        confidence: 0.8,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: expires_at.map(String::from),
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
    })
    .await
    .unwrap()
    .id
}

/// skills/list：active procedural 全量投影（frontmatter name/description
/// 与 M92 skill_list 工具同源；episodic 与 TTL 过期行排除）。
#[tokio::test]
async fn skills_list_projects_active_procedural() {
    let fx = authed_fixture("default");
    let proc_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "发布前跑 export 校验流程（m95skill 供给投影样本）",
        None,
    )
    .await;
    let sem_id = seed_row(
        &fx.lt,
        MemoryType::Episodic,
        "personal:default",
        "会话语料不得出现在 skill 供给面（m95skill 排除样本）",
        None,
    )
    .await;
    let expired_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "TTL 过期 procedural 不得入供给面（m95skill 过期样本）",
        Some("2020-01-01T00:00:00Z"),
    )
    .await;

    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/list",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(msg.get("error").is_none(), "skills/list 应成功：{msg}");
    let skills = msg["result"]["skills"]
        .as_array()
        .expect("result 应有 skills 数组");
    assert_eq!(
        skills.len(),
        1,
        "供给面恰 1 条（episodic 与 TTL 过期行排除）：{skills:?}"
    );
    let s = &skills[0];
    assert_eq!(
        s["uri"],
        serde_json::json!(format!("skill://lingtai-{proc_id}/SKILL.md")),
        "uri 形态 skill://lingtai-<id>/SKILL.md"
    );
    assert_eq!(
        s["frontmatter"]["name"],
        serde_json::json!(format!("lingtai-{proc_id}")),
        "frontmatter.name 与 M92 命名同源"
    );
    let digest = s["resources"][0]["digest"]
        .as_str()
        .expect("resources[0].digest 应在场");
    assert!(
        digest.starts_with("sha256:") && digest.len() == 7 + 64,
        "digest 应为 sha256:<64hex> 形态：{digest}"
    );
    // 排除面：episodic 与过期行的 name 不在供给面
    let names: Vec<&str> = skills
        .iter()
        .filter_map(|s| s["frontmatter"]["name"].as_str())
        .collect();
    assert!(!names.contains(&format!("lingtai-{sem_id}").as_str()));
    assert!(!names.contains(&format!("lingtai-{expired_id}").as_str()));
}

/// 身份钳制：bob 的 skills/list 只见 personal:bob（与 skill_list 工具同
/// 语义——resolve_scope 单点）；admin（超管）见全域（双径自由路径 None
/// 透传 = 无 scope 过滤）。
#[tokio::test]
async fn skills_face_clamps_to_personal_bob() {
    let fx = authed_fixture("default");
    let bob_token = create_user(&fx.app, ADMIN_TOKEN, "bob").await;
    let jwt = user_jwt(&fx.app, &bob_token).await;
    let admin_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "超管播种的 default 库 procedural（m95clamp 管理员样本）",
        None,
    )
    .await;
    let bob_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:bob",
        "bob 本人库 procedural（m95clamp 普通用户样本）",
        None,
    )
    .await;

    // bob：恰见本人那条
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {jwt}")),
        "skills/list",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(msg.get("error").is_none(), "bob skills/list 应成功：{msg}");
    let skills = msg["result"]["skills"].as_array().expect("skills 数组");
    assert_eq!(
        skills.len(),
        1,
        "bob 供给面恰见本人一条（default 库行被钳制排除）：{skills:?}"
    );
    assert_eq!(
        skills[0]["frontmatter"]["name"],
        serde_json::json!(format!("lingtai-{bob_id}")),
        "恰是 bob 那条"
    );

    // admin：见全域（personal:default 与 personal:bob 两行都在）
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/list",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(
        msg.get("error").is_none(),
        "admin skills/list 应成功：{msg}"
    );
    let skills = msg["result"]["skills"].as_array().expect("skills 数组");
    let names: Vec<&str> = skills
        .iter()
        .filter_map(|s| s["frontmatter"]["name"].as_str())
        .collect();
    assert!(
        names.contains(&format!("lingtai-{admin_id}").as_str())
            && names.contains(&format!("lingtai-{bob_id}").as_str()),
        "超管供给面见全域（两条都在）：{names:?}"
    );
}

/// （M95 终审 F-3，spec §3.5）供给上限钳制：播种 101 条 active procedural
/// → 供给面恰 100 条；最旧一条（首插行——modified_at 逐行递增，降序钳尾）
/// 不在场、其余 100 条逐一在场（非空洞断言）。
#[tokio::test]
async fn skills_supply_clamps_to_100_newest() {
    let fx = authed_fixture("default");
    let mut ids: Vec<String> = Vec::with_capacity(101);
    for i in 0..101 {
        ids.push(
            seed_row(
                &fx.lt,
                MemoryType::Procedural,
                "personal:default",
                &format!("供给上限钳制播种 {i}：会话收尾先 export 再提交（m95cap 样本）"),
                None,
            )
            .await,
        );
    }
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/list",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(msg.get("error").is_none(), "skills/list 应成功：{msg}");
    let skills = msg["result"]["skills"].as_array().expect("skills 数组");
    assert_eq!(
        skills.len(),
        100,
        "供给面恰 100 条（SKILL_SUPPLY_MAX 钳制）：{}",
        skills.len()
    );
    let names: Vec<String> = skills
        .iter()
        .filter_map(|s| s["frontmatter"]["name"].as_str().map(str::to_string))
        .collect();
    // 最旧（首插）行被钳出
    assert!(
        !names.contains(&format!("lingtai-{}", ids[0])),
        "首插（最旧）行应被钳出供给面：{}",
        ids[0]
    );
    // 其余 100 条逐一在场（非空洞）
    for id in &ids[1..] {
        assert!(
            names.contains(&format!("lingtai-{id}")),
            "行 {id} 应在供给面（钳制只去最旧）"
        );
    }
}

/// （M95 终审 F-3，spec §3.5）SKILL.md 字节上限：110KB 正文投影超 100KB
/// → 跳过供给；同库正常行在场（供给面恰 1 条）。
#[tokio::test]
async fn skills_supply_skips_oversized_skill_md() {
    let fx = authed_fixture("default");
    let normal_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "正常行：会话收尾先 export 再提交（m95size 样本）",
        None,
    )
    .await;
    // 110KB 正文（> SKILL_MD_MAX_BYTES 100KB——渲染含 frontmatter/footer
    // 只增不减，超限可辨）
    let oversized_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        &format!("超限行正文 {}", "x".repeat(110 * 1024)),
        None,
    )
    .await;
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/list",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(msg.get("error").is_none(), "skills/list 应成功：{msg}");
    let skills = msg["result"]["skills"].as_array().expect("skills 数组");
    assert_eq!(
        skills.len(),
        1,
        "供给面恰 1 条（超限行跳过供给）：{skills:?}"
    );
    assert_eq!(
        skills[0]["frontmatter"]["name"],
        serde_json::json!(format!("lingtai-{normal_id}")),
        "在场的是正常行"
    );
    assert!(
        !serde_json::to_string(&skills)
            .unwrap()
            .contains(oversized_id.as_str()),
        "超限行不得入供给面：{oversized_id}"
    );
}

/// （M95 终审 F-3，spec §3.5）空供给面：仅 episodic 播种（无 procedural）
/// → skills/list 200 + 空数组（face 空 ≠ 库空——类型过滤实证，非空洞）。
#[tokio::test]
async fn skills_supply_empty_face() {
    let fx = authed_fixture("default");
    seed_row(
        &fx.lt,
        MemoryType::Episodic,
        "personal:default",
        "会话语料不进供给面（m95empty 样本）",
        None,
    )
    .await;
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/list",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(msg.get("error").is_none(), "skills/list 应成功：{msg}");
    let skills = msg["result"]["skills"].as_array().expect("skills 数组");
    assert!(
        skills.is_empty(),
        "无 procedural 播种 → 供给面空数组：{skills:?}"
    );
}

/// resources/read 与 render_skill_md 逐字节同源（gen 落盘 / skill_read 工具
/// 之外的**第三消费通道**锚——同 MemoryDto 重算逐字节相等）。
#[tokio::test]
async fn resources_read_returns_render_skill_md_bytes() {
    let fx = authed_fixture("default");
    let id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "字节同源锚样本：会话收尾先 export 再提交（m95bytes）",
        None,
    )
    .await;
    let uri = format!("skill://lingtai-{id}/SKILL.md");

    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "resources/read",
        serde_json::json!({ "uri": uri }),
    )
    .await;
    let msg = rpc_message(resp).await;
    assert!(msg.get("error").is_none(), "resources/read 应成功：{msg}");
    let contents = msg["result"]["contents"]
        .as_array()
        .expect("result 应有 contents 数组");
    assert_eq!(contents.len(), 1, "SKILL.md 单内容块：{contents:?}");
    let c = &contents[0];
    assert_eq!(c["uri"], serde_json::json!(uri));
    assert_eq!(
        c["mimeType"],
        serde_json::json!("text/markdown"),
        "mime_type 应为 text/markdown"
    );
    // 逐字节同源锚：direct backend 重取同 MemoryDto 重算 render_skill_md
    let backend = DirectBackend::with_defaults(Arc::clone(&fx.lt));
    let dto = backend.get(&id).await.unwrap().expect("播种行应在库");
    assert_eq!(
        c["text"],
        serde_json::json!(render_skill_md(&dto)),
        "resources/read 文本与 render_skill_md 逐字节相等（三通道同源）"
    );
}

/// skills_supply=false：capabilities 不广告（discover 面无 resources 键、
/// 无 skills 扩展键——企业自审场景客户端只见工具面；工具面仍承诺）。
#[tokio::test]
async fn skills_supply_false_hides_capabilities() {
    let fx = authed_fixture_supply("default", false);
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "server/discover",
        serde_json::json!({}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    let caps = msg["result"]["capabilities"]
        .as_object()
        .expect("discover result 应有 capabilities");
    // 正面承诺：false 分支只是关 skills/resources 供给，工具面不动
    assert!(caps.contains_key("tools"), "工具面恒在场：{caps:?}");
    assert!(
        !caps.contains_key("resources"),
        "skills_supply=false 不得广告 resources：{caps:?}"
    );
    let caps_json = serde_json::to_string(caps).unwrap();
    assert!(
        !caps_json.contains("io.modelcontextprotocol/skills"),
        "skills_supply=false 不得广告 skills 扩展：{caps_json}"
    );
}

/// skills_supply=false：供给面四方法一律不回答。capability 已不广告，
/// 直接请求也答 method_not_found（-32601；2026-07-28 代际映射 HTTP
/// 404）——rmcp 的 capability 门只拦 skills/*，resources/* 须由
/// handler 自读开关。老代际会话路径同口径（带内 error）。
#[tokio::test]
async fn skills_supply_false_answers_method_not_found_on_all_four_methods() {
    let fx = authed_fixture_supply("default", false);
    let id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "供给开关关闭臂样本：直接请求也不得回答（m95offkw）",
        None,
    )
    .await;
    let uri = format!("skill://lingtai-{id}/SKILL.md");
    let auth = format!("Bearer {ADMIN_TOKEN}");
    let calls = [
        ("skills/list", serde_json::json!({})),
        ("skills/get", serde_json::json!({ "uri": uri.clone() })),
        ("resources/list", serde_json::json!({})),
        ("resources/read", serde_json::json!({ "uri": uri })),
    ];
    // 无状态路径（2026-07-28 代际）
    for (method, params) in &calls {
        let resp = stateless_rpc(&fx.app, Some(&auth), method, params.clone()).await;
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "{method}：method_not_found 映射 404"
        );
        let msg = rpc_message(resp).await;
        assert_eq!(
            msg["error"]["code"],
            serde_json::json!(-32601),
            "{method} 应答 method_not_found：{msg}"
        );
        assert_eq!(msg["error"]["message"], *method, "error 须指名方法：{msg}");
        assert!(msg.get("result").is_none(), "{method} 不得带 result：{msg}");
    }
    // 老代际会话路径：initialize → initialized → 逐方法
    let init = mcp_initialize(&fx.app, Some(&auth)).await;
    let sid = init
        .headers()
        .get("mcp-session-id")
        .expect("initialize 应下发会话 id")
        .to_str()
        .expect("会话 id 应为 ASCII")
        .to_string();
    let _ = text_body(init).await;
    let headers: Vec<(String, String)> = vec![
        ("content-type".to_string(), "application/json".to_string()),
        (
            "accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
        ("mcp-session-id".to_string(), sid),
        ("authorization".to_string(), auth.clone()),
    ];
    let resp = req(
        &fx.app,
        "POST",
        "/mcp",
        &headers,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    )
    .await;
    let _ = text_body(resp).await;
    for (method, params) in &calls {
        let body = serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": method, "params": params
        })
        .to_string();
        let resp = req(&fx.app, "POST", "/mcp", &headers, &body).await;
        let msg = rpc_message(resp).await;
        assert_eq!(
            msg["error"]["code"],
            serde_json::json!(-32601),
            "会话路径 {method} 应答 method_not_found：{msg}"
        );
        assert!(
            msg.get("result").is_none(),
            "会话路径 {method} 不得带 result：{msg}"
        );
    }
    // 对照：开关打开时 resources/read 正常供给——拦截来自开关而非夹具
    let fx_on = authed_fixture_supply("default", true);
    let id_on = seed_row(
        &fx_on.lt,
        MemoryType::Procedural,
        "personal:default",
        "供给开关打开对照样本（m95onkw）",
        None,
    )
    .await;
    let resp = stateless_rpc(
        &fx_on.app,
        Some(&auth),
        "resources/read",
        serde_json::json!({ "uri": format!("skill://lingtai-{id_on}/SKILL.md") }),
    )
    .await;
    let msg = rpc_message(resp).await;
    assert!(
        msg.get("error").is_none(),
        "对照臂 resources/read 应成功：{msg}"
    );
    assert_eq!(
        msg["result"]["contents"][0]["uri"],
        format!("skill://lingtai-{id_on}/SKILL.md")
    );
}

// ---- 6. 终审必带两臂（R-M94-final）：wire 闸负路径 / stateless 超管直通 ----

/// 终审必带（R-M94-final）：wire 闸负路径——缺 SEP-2243 `Mcp-Method` 头的
/// POST → 400（3.12 头闸语义锁，防未来闸退化静默放行）。
///
/// 与 brief 草案的差异（记档）：body 携**完整 stateless 信号**（
/// `_meta.protocolVersion` + `clientCapabilities`，沿 `stateless_rpc` 夹具
/// 形态）。草案裸 body（无 `_meta`）会在更早的 `_meta` 必填闸
/// （rmcp `validate_request_protocol_version_meta`——头面声明
/// 2026-07-28 而请求缺 `_meta` → invalid_params/400）被拒——同样 400 但锁
/// 的是另一道闸；携信号后唯一失败点即 SEP-2243 头闸，断言才真正落在 rmcp
/// 3.12 `validate_standard_headers` 的 "missing required Mcp-Method header"
/// （header_mismatch，-32020）上。附错误码断言防「别的闸顶替」假绿。
#[tokio::test]
async fn stateless_post_without_mcp_method_header_is_400() {
    let fx = authed_fixture("default");
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/list",
        "params": {
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": { "tools": {} }
            }
        }
    })
    .to_string();
    let resp = req(
        &fx.app,
        "POST",
        "/mcp",
        &[
            ("content-type".to_string(), "application/json".to_string()),
            (
                "accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
            ("mcp-protocol-version".to_string(), "2026-07-28".to_string()),
            ("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}")),
        ], // 故意不带 mcp-method / mcp-name（tools/list 不要求后者）
        &body,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let msg = json_body(resp).await;
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32020),
        "应报 header_mismatch（SEP-2243 Mcp-Method 头闸）：{msg}"
    );
    assert!(
        msg["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Mcp-Method"),
        "错误文案锚定缺 Mcp-Method 头：{msg}"
    );
}

/// 终审必带：stateless 超管直通——super Bearer 的 tools/call memory_search
/// 全域自由（scope 不钳 personal:*——M76 双径自由路径 None 透传 = 无过滤
/// 全库），与 legacy 面 `super_token_free`（mcp_identity.rs）同语义。
#[tokio::test]
async fn stateless_super_free_scope() {
    let fx = authed_fixture("default");
    let default_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        &format!("{SUPER_KW} 超管直通 personal:default 域播种样本正文"),
        None,
    )
    .await;
    let other_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:other",
        &format!("{SUPER_KW} 超管直通 personal:other 域播种样本正文"),
        None,
    )
    .await;

    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "tools/call",
        serde_json::json!({ "name": "memory_search", "arguments": { "query": SUPER_KW } }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(
        msg.get("error").is_none(),
        "超管 memory_search 应成功：{msg}"
    );
    let hits = tool_payload(&msg)["hits"].as_array().cloned().unwrap();
    let hit_ids: Vec<&str> = hits.iter().filter_map(|h| h["id"].as_str()).collect();
    assert!(
        hit_ids.contains(&default_id.as_str()) && hit_ids.contains(&other_id.as_str()),
        "超管命中须跨两域（scope 不钳 personal:*）：{hits:?}"
    );
    let scopes: Vec<&str> = hits.iter().filter_map(|h| h["scope"].as_str()).collect();
    assert!(
        scopes.contains(&"personal:default") && scopes.contains(&"personal:other"),
        "两域 scope 都在命中面：{scopes:?}"
    );
}

// ---- 7. skills/get 专设 wire（T1 审查 Minor-2 递延项随带落地）----

/// skills/get 三臂：①正常臂——单条 Skill 条目回读（uri 回显 + frontmatter
/// 与 skills/list 同源 + sha256 digest 形态）；②不在供给面（不在场 id）→
/// -32602 invalid_params（rmcp get_skill 缺省语义同——不区分不泄漏在场性，
/// in-band 错误 HTTP 200）；③skills_supply=false → capability 门 -32601
/// （rmcp dispatch `validate_skills_capability` method_not_found——
/// 2026-07-28 代际 METHOD_NOT_FOUND 映射 HTTP 404，与 skills/list 同门）。
#[tokio::test]
async fn skills_get_returns_entry_off_supply_and_hidden_capability() {
    let fx = authed_fixture("default");
    let id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        "skills/get 回读样本：会话收尾先 export 再提交（m95get）",
        None,
    )
    .await;
    let uri = format!("skill://lingtai-{id}/SKILL.md");

    // ① 正常臂：uri 回显 + frontmatter + digest 形态
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/get",
        serde_json::json!({ "uri": uri }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let msg = rpc_message(resp).await;
    assert!(msg.get("error").is_none(), "skills/get 应成功：{msg}");
    let skill = &msg["result"]["skill"];
    assert_eq!(
        skill["uri"],
        serde_json::json!(uri),
        "dispatch 层校验返回 uri == 请求 uri（rmcp 3.12 get_skill 契约）"
    );
    assert_eq!(
        skill["frontmatter"]["name"],
        serde_json::json!(format!("lingtai-{id}")),
        "frontmatter.name 与 skills/list 同源"
    );
    let digest = skill["resources"][0]["digest"]
        .as_str()
        .expect("resources[0].digest 应在场");
    assert!(
        digest.starts_with("sha256:") && digest.len() == 7 + 64,
        "digest 应为 sha256:<64hex> 形态：{digest}"
    );
    // （M95-T3 顺带——T2 审查 Minor）digest 交叉验证：sha256(SKILL.md
    // 字节) == skills/get 报的 digest——字节经 resources/read 回读，
    // 哈希用 rmcp 同款单点（SkillResource::from_bytes 内部同函数）。
    let resp_read = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "resources/read",
        serde_json::json!({ "uri": uri }),
    )
    .await;
    let msg_read = rpc_message(resp_read).await;
    assert!(
        msg_read.get("error").is_none(),
        "resources/read 应成功（digest 交叉验证前置）：{msg_read}"
    );
    let text = msg_read["result"]["contents"][0]["text"]
        .as_str()
        .expect("resources/read 应有 text");
    assert_eq!(
        rmcp::model::sha256_digest(text.as_bytes()),
        digest,
        "skills/get digest 须等于 SKILL.md 字节的 sha256（防形态对不防内容错的假绿）"
    );

    // ② 不在供给面（不在场 id）→ -32602 invalid_params（in-band，HTTP 200）
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/get",
        serde_json::json!({ "uri": "skill://lingtai-zz9x7q/SKILL.md" }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "invalid_params 是 in-band 错误（非 malformed-meta 形态）"
    );
    let msg = rpc_message(resp).await;
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32602),
        "不在供给面 → invalid_params：{msg}"
    );

    // ③ skills_supply=false → capability 门 -32601 / HTTP 404（2026-07-28
    //    代际 method_not_found 映射；与 skills_supply_false_hides_capabilities
    //    的 capability 隐藏面互证——没广告就不得回答）
    let fxs = authed_fixture_supply("default", false);
    let resp = stateless_rpc(
        &fxs.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "skills/get",
        serde_json::json!({ "uri": uri }),
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "2026-07-28 代际 method_not_found 映射 404"
    );
    let msg = rpc_message(resp).await;
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32601),
        "capability 未广告 → method_not_found：{msg}"
    );
}

// ---- 8. M95-T3 订阅点亮：kind→通知映射（O-4 游标轮询）----

/// 订阅点亮：订阅建立（resourcesListChanged=true）→ 夹具 lt 直插
/// `memories.approved` 事件 → SSE 流收 notifications/resources/
/// list_changed。wire 测试锁的是「kind→通知」映射，非 dream 管道本身
/// （brief 裁定——事件经 `lt.append_event` 直插）。
///
/// 轮换重试形态吃**尾锚竞态**：listen 起跑的游标尾锚分页与事件插入
/// 并发——极端调度下锚点快照可能已含首个插入件（单调 ULID 下后续
/// 插入件 id 恒更大），下一轮必命中；≤3 轮不中即真红。
#[tokio::test]
async fn subscription_receives_resources_list_changed_on_memory_change() {
    let fx = authed_fixture("default");
    // ① 订阅建立（请求 id=1——ack 与通知的 subscriptionId 同源此 id）
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "subscriptions/listen",
        serde_json::json!({ "notifications": { "resourcesListChanged": true } }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    // ② ack（流长开——读至 ack 即返，body 留作续读）
    let (mut body, acc) = read_body_for(
        resp.into_body(),
        |s| s.contains("notifications/subscriptions/acknowledged"),
        ACK_WAIT,
    )
    .await;
    assert!(
        acc.contains("notifications/subscriptions/acknowledged"),
        "SSE 体应含 ack 通知：{acc}"
    );
    let ack_id = find_subscription_id(
        &sse_data_jsons(&acc, "subscriptions/acknowledged")
            .into_iter()
            .next()
            .expect("ack data 行应为合法 JSON"),
    )
    .expect("ack 应携 subscriptionId");
    // ③ 直插 supply-relevant 事件（memories.approved——M95 kind 集
    //    四类之一；payload 对齐 core 落库真实形状 {memory_id, pipeline,
    //    reason}——encode.rs:588）+ 等通知（≤3 轮——见上尾锚竞态注）
    let mid = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        &format!("{SUB_KW} 订阅点亮样本：会话收尾先 export 再提交"),
        None,
    )
    .await;
    let mut notified = String::new();
    for _ in 0..3 {
        fx.lt
            .append_event(NewEvent {
                kind: lingtai_memory::events::EVENT_MEMORIES_APPROVED.into(),
                actor: "dream".into(),
                payload: serde_json::json!({
                    "memory_id": mid,
                    "pipeline": "encode",
                    "reason": "auto: encode",
                }),
            })
            .await
            .unwrap();
        let (b, acc2) = read_body_for(
            body,
            |s| s.contains("notifications/resources/list_changed"),
            NOTIFY_WAIT,
        )
        .await;
        body = b;
        if acc2.contains("notifications/resources/list_changed") {
            notified = acc2;
            break;
        }
    }
    assert!(
        notified.contains("notifications/resources/list_changed"),
        "订阅流应收到 resources/list_changed（kind→通知映射首连）"
    );
    // ④ 诚实性副断言：通知 _meta 的 subscriptionId 与 ack 一致
    //    （证明通知确出自本订阅流——rmcp sink send() 逐通知附 subscriptionId）
    let notif_id = find_subscription_id(
        &sse_data_jsons(&notified, "resources/list_changed")
            .into_iter()
            .next()
            .expect("list_changed data 行应为合法 JSON"),
    )
    .expect("list_changed 通知应携 subscriptionId");
    assert_eq!(
        notif_id, ack_id,
        "通知 subscriptionId 须与 ack 一致（确出自本订阅）：ack={ack_id} 通知={notif_id}"
    );
}

/// resourceSubscriptions per-URI：订阅 `skill://lingtai-<id>/SKILL.md`
/// → 同 id 的 `memory.edit_applied` 事件 → notify_resource_updated 命中
/// （sink 侧闸门 = accepted.resource_subscriptions；capability 面
/// resources.subscribe 须在广告位——supported_by 对 resourceSubscriptions
/// 的放行门，get_info `enable_resources_subscribe` 承载）。
#[tokio::test]
async fn subscription_per_uri_receives_resource_updated() {
    let fx = authed_fixture("default");
    // 播种先于订阅（URI 须在订阅请求前确定；行事件被尾锚吃掉——无害）
    let mid = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        &format!("{SUB_KW} per-URI 订阅样本：会话收尾先 export 再提交"),
        None,
    )
    .await;
    let uri = format!("skill://lingtai-{mid}/SKILL.md");
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "subscriptions/listen",
        serde_json::json!({ "notifications": { "resourceSubscriptions": [uri] } }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (mut body, acc) = read_body_for(
        resp.into_body(),
        |s| s.contains("notifications/subscriptions/acknowledged"),
        ACK_WAIT,
    )
    .await;
    assert!(
        acc.contains("notifications/subscriptions/acknowledged"),
        "SSE 体应含 ack 通知：{acc}"
    );
    // accepted filter 回显订阅 URI——capability 放行证据（resources
    // subscribe 未广告时 supported_by 会把 resourceSubscriptions 整体削掉）
    assert!(
        acc.contains(uri.as_str()),
        "accepted filter 应回显订阅 URI（capability 放行门）：{acc}"
    );
    let ack_id = find_subscription_id(
        &sse_data_jsons(&acc, "subscriptions/acknowledged")
            .into_iter()
            .next()
            .expect("ack data 行应为合法 JSON"),
    )
    .expect("ack 应携 subscriptionId");
    // 同 id 的 memory.edit_applied 事件 → resource_updated 命中
    // （≤3 轮尾锚竞态自愈，同上一臂）。payload 对齐 core 落库真实形状
    // {proposal_id, target_id, actor}（lingtai-memory `MemoryService::set_status` 提案 apply 分支）——R-M95-T3-1：
    // 提取面吃 target_id，虚构 {memory_id} 会与真实键域相悖
    let mut notified = String::new();
    for _ in 0..3 {
        fx.lt
            .append_event(NewEvent {
                kind: lingtai_memory::events::EVENT_MEMORY_EDIT_APPLIED.into(),
                actor: "gate".into(),
                payload: serde_json::json!({
                    "proposal_id": "01PROPPROPPROPPROPPROPPROP",
                    "target_id": mid,
                    "actor": "gate",
                }),
            })
            .await
            .unwrap();
        let (b, acc2) = read_body_for(
            body,
            |s| s.contains("notifications/resources/updated"),
            NOTIFY_WAIT,
        )
        .await;
        body = b;
        if acc2.contains("notifications/resources/updated") {
            notified = acc2;
            break;
        }
    }
    assert!(
        notified.contains("notifications/resources/updated"),
        "订阅流应收到 resources/updated（target_id↔skill URI 映射）"
    );
    let notif = sse_data_jsons(&notified, "resources/updated")
        .into_iter()
        .next()
        .expect("resource_updated data 行应为合法 JSON");
    assert!(
        serde_json::to_string(&notif)
            .unwrap()
            .contains(uri.as_str()),
        "通知应指向订阅 URI：{notif}"
    );
    let notif_id = find_subscription_id(&notif).expect("resource_updated 通知应携 subscriptionId");
    assert_eq!(
        notif_id, ack_id,
        "通知 subscriptionId 须与 ack 一致（确出自本订阅）：ack={ack_id} 通知={notif_id}"
    );
}

/// resourceSubscriptions 数组形状（R-M95-T3-1）：`memories.invalidated`
/// 的真实 payload `{machine, session, memory_ids[], overflow}`（lingtai-memory
/// `invalidate_transcript_memories`——rewrite 联动软失效批量，唯一数组键域来源）→
/// memory_ids[] 逐个映射，订阅 URI 命中 resource_updated。
#[tokio::test]
async fn subscription_per_uri_receives_resource_updated_on_invalidated_batch() {
    let fx = authed_fixture("default");
    let mid = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        &format!("{SUB_KW} invalidated 批量订阅样本：会话收尾先 export 再提交"),
        None,
    )
    .await;
    let uri = format!("skill://lingtai-{mid}/SKILL.md");
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "subscriptions/listen",
        serde_json::json!({ "notifications": { "resourceSubscriptions": [uri] } }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (mut body, acc) = read_body_for(
        resp.into_body(),
        |s| s.contains("notifications/subscriptions/acknowledged"),
        ACK_WAIT,
    )
    .await;
    assert!(
        acc.contains("notifications/subscriptions/acknowledged"),
        "SSE 体应含 ack 通知：{acc}"
    );
    // 无 resourceListChanged 请求——本订阅为 per-URI-only 形态
    // （Minor-4 预闸的实证面：list_changed 未承诺，本流只出 updated）
    assert!(
        !acc.contains("\"resourcesListChanged\":true"),
        "per-URI-only 订阅的 accepted filter 不得虚诺 resourcesListChanged：{acc}"
    );
    // memories.invalidated 批量事件（真实形状，memory_ids 混入他者 id）
    // → 订阅 URI 的 resource_updated 命中（≤3 轮尾锚竞态自愈）
    let mut notified = String::new();
    for _ in 0..3 {
        fx.lt
            .append_event(NewEvent {
                kind: "memories.invalidated".into(),
                actor: "system".into(),
                payload: serde_json::json!({
                    "machine": "mac",
                    "session": "s-0123456789abcdef",
                    "memory_ids": ["01OTHEROTHEROTHEROTHEROTHER1", mid],
                    "overflow": 0,
                }),
            })
            .await
            .unwrap();
        let (b, acc2) = read_body_for(
            body,
            |s| s.contains("notifications/resources/updated"),
            NOTIFY_WAIT,
        )
        .await;
        body = b;
        if acc2.contains("notifications/resources/updated") {
            notified = acc2;
            break;
        }
    }
    assert!(
        notified.contains("notifications/resources/updated"),
        "订阅流应收到 resources/updated（memory_ids[] 数组形状映射）"
    );
    let notif = sse_data_jsons(&notified, "resources/updated")
        .into_iter()
        .next()
        .expect("resource_updated data 行应为合法 JSON");
    assert!(
        serde_json::to_string(&notif)
            .unwrap()
            .contains(uri.as_str()),
        "通知应指向订阅 URI（数组中命中本订阅那条）：{notif}"
    );
}

/// （M95 终审 F-2）listen 身份链闭合 + 供给面可见性门：bob JWT 订阅
/// （resourcesListChanged 承诺）→ admin 播种 personal:default 的 approved
/// 事件（对 bob 不可见——supply_scope 钳 personal:bob）→ 流上无
/// list_changed 帧；再播种 bob 的 personal:bob approved 事件 → 收到帧。
/// 锁的是「订阅者的通知面 = 本人供给面」——无身份链时 listen 对全域
/// 四 kind 事件照发（跨租户可见性泄露面）。
#[tokio::test]
async fn listen_supplies_visible_events_only() {
    let fx = authed_fixture("default");
    let bob_token = create_user(&fx.app, ADMIN_TOKEN, "bob").await;
    let jwt = user_jwt(&fx.app, &bob_token).await;
    // 不可见臂播种行：personal:default（bob 供给面外——先插先有，事件
    // 引用真实行 id，锁「行可见性」而非虚构 id）
    let invisible_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:default",
        &format!("{SUB_KW} bob 不可见样本：default 库 procedural"),
        None,
    )
    .await;
    // ① bob 订阅（resourcesListChanged 承诺——非短路面；ack 先到）
    let resp = stateless_rpc(
        &fx.app,
        Some(&format!("Bearer {jwt}")),
        "subscriptions/listen",
        serde_json::json!({ "notifications": { "resourcesListChanged": true } }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (body, acc) = read_body_for(
        resp.into_body(),
        |s| s.contains("notifications/subscriptions/acknowledged"),
        ACK_WAIT,
    )
    .await;
    assert!(
        acc.contains("notifications/subscriptions/acknowledged"),
        "SSE 体应含 ack 通知：{acc}"
    );
    // ② 不可见臂：admin 域 approved 事件（memory_id 指 personal:default 行）
    //    → bob 供给面（personal:bob）不含该 id → 无 list_changed 帧
    //    （观察窗 NOTIFY_WAIT 覆盖 ≥3 个 1s 轮询跳）
    fx.lt
        .append_event(NewEvent {
            kind: lingtai_memory::events::EVENT_MEMORIES_APPROVED.into(),
            actor: "dream".into(),
            payload: serde_json::json!({
                "memory_id": invisible_id,
                "pipeline": "encode",
                "reason": "auto: encode",
            }),
        })
        .await
        .unwrap();
    let (mut body, quiet) = read_body_for(
        body,
        |s| s.contains("notifications/resources/list_changed"),
        NOTIFY_WAIT,
    )
    .await;
    assert!(
        !quiet.contains("notifications/resources/list_changed"),
        "bob 订阅流不得收到不可见行（personal:default）的 list_changed：{quiet}"
    );
    // ③ 可见臂：bob 本人库行 + approved 事件 → face 命中 → 收帧（轮换
    //    ≤3 轮——尾锚竞态自愈，同既有订阅臂形态；此帧同时证明流未死）
    let bob_id = seed_row(
        &fx.lt,
        MemoryType::Procedural,
        "personal:bob",
        &format!("{SUB_KW} bob 可见样本：本人库 procedural"),
        None,
    )
    .await;
    let mut notified = String::new();
    for _ in 0..3 {
        fx.lt
            .append_event(NewEvent {
                kind: lingtai_memory::events::EVENT_MEMORIES_APPROVED.into(),
                actor: "dream".into(),
                payload: serde_json::json!({
                    "memory_id": bob_id,
                    "pipeline": "encode",
                    "reason": "auto: encode",
                }),
            })
            .await
            .unwrap();
        let (b, acc2) = read_body_for(
            body,
            |s| s.contains("notifications/resources/list_changed"),
            NOTIFY_WAIT,
        )
        .await;
        body = b;
        if acc2.contains("notifications/resources/list_changed") {
            notified = acc2;
            break;
        }
    }
    assert!(
        notified.contains("notifications/resources/list_changed"),
        "bob 订阅流应收到本人库行（personal:bob）的 list_changed"
    );
}

// ---- 订阅轮询的读失败退避（游标读 / 供给面读两臂）----

/// 失败臂读数窗口：退避跳落在订阅后第 1/3/7 秒，下一跳第 15 秒在窗外
/// （不退避则每秒一跳，约 11 次）。
const BACKOFF_FAIL_WINDOW: std::time::Duration = std::time::Duration::from_secs(11);
/// 恢复臂读数窗口：读恢复后最迟第 4 秒跳一次，此后每秒一跳（约 8 次）。
const BACKOFF_RECOVER_WINDOW: std::time::Duration = std::time::Duration::from_secs(12);

/// 任意 backend 的装配（退避臂用 [`lingtai_mcp::RestBackend`] 指向
/// wiremock——上游读失败唯一可控的注入口；身份面与 [`build_app`] 同源，
/// 差异只有 oauth 缺席——超管静态 token 足以过 /mcp 鉴权）。
fn build_app_on(lt: &Arc<Lingtai>, backend: Arc<dyn MemoryBackend>) -> axum::Router {
    let ids = AuthIdentities::db_backed(Some(ADMIN_TOKEN.into()), Arc::clone(lt)).with_ldap_login();
    let state = AppState {
        system_config: Default::default(),
        lt: Arc::clone(lt),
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
    build_router_with_identities(state, Some(ids))
}

/// 指向 wiremock 上游的 REST backend（请求限时——上游若不应答，用例在
/// 时限内失败而不是挂死）。
fn rest_backend_on(upstream: &wiremock::MockServer) -> Arc<dyn MemoryBackend> {
    Arc::new(lingtai_mcp::RestBackend {
        base: reqwest::Url::parse(&upstream.uri()).expect("wiremock 地址应为合法 URL"),
        auth_token: None,
        timeout: Some(std::time::Duration::from_secs(5)),
    })
}

/// 建立订阅并读到 ack，返回可续读的 body——流长开即 listen 循环存活。
async fn listen_until_ack(app: &axum::Router) -> Body {
    let resp = stateless_rpc(
        app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "subscriptions/listen",
        serde_json::json!({ "notifications": { "resourcesListChanged": true } }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let (body, acc) = read_body_for(
        resp.into_body(),
        |s| s.contains("notifications/subscriptions/acknowledged"),
        ACK_WAIT,
    )
    .await;
    assert!(
        acc.contains("notifications/subscriptions/acknowledged"),
        "SSE 体应含 ack 通知：{acc}"
    );
    body
}

/// wiremock 上游收到的某路径请求数。
async fn upstream_hits(upstream: &wiremock::MockServer, path: &str) -> usize {
    upstream
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path() == path)
        .count()
}

/// 游标读（`GET /api/events`）持续失败时的轮询退避：间隔逐跳翻倍而不是
/// 每秒重试，上游恢复后回到每秒一跳。锁的是读数——失败窗口内的请求
/// 次数有上界、恢复窗口内有下界。
#[tokio::test]
async fn subscription_poll_backs_off_while_event_reads_fail() {
    use wiremock::matchers::path;
    use wiremock::{Mock, ResponseTemplate};

    let upstream = wiremock::MockServer::start().await;
    Mock::given(path("/api/events"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&upstream)
        .await;
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = build_app_on(&lt, rest_backend_on(&upstream));
    let body = listen_until_ack(&app).await;

    let before = upstream_hits(&upstream, "/api/events").await;
    let (body, _) = read_body_for(body, |_| false, BACKOFF_FAIL_WINDOW).await;
    let failing = upstream_hits(&upstream, "/api/events").await - before;
    assert!(
        failing <= 5,
        "游标读持续失败应退避：{:?} 内只应读 4 次左右（第 1/3/7 秒各一跳），实读 {failing} 次",
        BACKOFF_FAIL_WINDOW
    );

    // 上游恢复 → 间隔归位：最迟第 4 秒跳一次，此后每秒一跳
    upstream.reset().await;
    Mock::given(path("/api/events"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({ "events": [], "next": null })),
        )
        .mount(&upstream)
        .await;
    let (body, _) = read_body_for(body, |_| false, BACKOFF_RECOVER_WINDOW).await;
    let recovered = upstream_hits(&upstream, "/api/events").await;
    assert!(
        recovered >= 4,
        "读恢复后应回到每秒一跳：{:?} 内应读 7 次左右，实读 {recovered} 次",
        BACKOFF_RECOVER_WINDOW
    );
    drop(body);
}

/// 供给面读（`GET /api/memories`）持续失败时的轮询退避：事件里带
/// supply-relevant 记忆 id 的每一跳都会去读供给面，读失败同样逐跳翻倍。
#[tokio::test]
async fn subscription_poll_backs_off_while_supply_reads_fail() {
    use wiremock::matchers::path;
    use wiremock::{Mock, ResponseTemplate};

    let upstream = wiremock::MockServer::start().await;
    // 事件面恒答一条 memories.approved（payload 形状对齐 core 落库的
    // {memory_id, pipeline, reason}）→ 每跳都去读供给面
    Mock::given(path("/api/events"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "events": [{
                "id": "01kqzzzzzzzzzzzzzzzzzzzzzz0",
                "kind": lingtai_memory::events::EVENT_MEMORIES_APPROVED,
                "actor": "dream",
                "payload": { "memory_id": "01kqzzzzzzzzzzzzzzzzzzzzzz1" },
                "at": "2026-12-12T00:00:00.000000000Z",
            }],
            "next": "01kqzzzzzzzzzzzzzzzzzzzzzz0",
        })))
        .mount(&upstream)
        .await;
    Mock::given(path("/api/memories"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&upstream)
        .await;
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let app = build_app_on(&lt, rest_backend_on(&upstream));
    let body = listen_until_ack(&app).await;

    let before = upstream_hits(&upstream, "/api/memories").await;
    let (body, _) = read_body_for(body, |_| false, BACKOFF_FAIL_WINDOW).await;
    let failing = upstream_hits(&upstream, "/api/memories").await - before;
    assert!(
        failing <= 4,
        "供给面读持续失败应退避：{:?} 内只应读 3 次（第 1/3/7 秒各一跳），实读 {failing} 次",
        BACKOFF_FAIL_WINDOW
    );
    drop(body);
}
