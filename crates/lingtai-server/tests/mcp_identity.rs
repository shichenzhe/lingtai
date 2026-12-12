//! M76 Task 3 集成测试：serve 直连 `/mcp` 的身份贯穿钳制矩阵（R-M76-4
//! e2e 面——T1/T2 的工具层钳制在此经真实 HTTP 塔层验证：auth_mw 双插
//! `MemIdentity` 进 request extensions → rmcp StreamableHttpService 会话
//! → `IdentityPart` 提取器读得 Some）。oneshot 驱动真实 router；sqlite
//! 临时库；身份形态 = bootstrap 超管 + users 表 DB 源 + MCP OAuth（JWT
//! 臂；装配形态复制 tests/oauth_flow.rs 的 build_app——测试文件独立
//! 惯例，不 import 其它测试文件）。
//!
//! 七臂矩阵：
//! 1. 普通用户 JWT → memory_search 缺省钳制本人库（身份贯穿主证据——
//!    无身份则自由全量，双命中对照见臂内断言）；
//! 2. 旧通道非超管静态 token → 同钳制（M9-T4 门退役后的新行为——
//!    从 403 变可用被钳制）；
//! 3. 超管 token → 跨 scope 搜索自由（现状对照）；
//! 4. 无鉴权 router → 全工具自由（零漂移锚）；
//! 5. 普通用户 session_capture → transcripts owner 强制会话 sub（配置
//!    owner 被覆盖；超管对照臂走配置 owner）；
//! 6. （M78）普通用户 memory_edit 本人库目标行提案成功——M51 配置 owner
//!    自查门身份感知（F-1 缺口闭合：default_user 未对齐不再阻断）；
//! 7. 交接单三件 wire 级身份贯穿（静态 token 经塔层取身份：无关人不可
//!    见、受赠人幂等接手、超管接他人单被拒）+ 信任态「我」恒 DEFAULT_OWNER
//!    （与 REST 无鉴权分支同值，与配置 owner 无关）。

mod common;

use common::{DataDir, create_user};

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::ldap::MockVerifier;
use lingtai_server::oauth::{OAuthCfg, OAuthState};
use lingtai_server::{AppState, LdapCfg, build_router, build_router_with_identities};
use lingtai_types::model::NewHandoff;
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
/// 播种检索共用关键字（两库正文同含——查询双命中，钳制臂只回本人；
/// ASCII 词嵌中文正文，jieba 分词与 oauth_flow 的 m76clamp 同形态）。
const SEED_KW: &str = "m76idnt";

/// 夹具：router + 数据目录守卫（目录保活随返回值同寿命）。
struct Fixture {
    app: axum::Router,
    _dir: DataDir,
}

/// 装配（生产形态 AppState + db_backed 身份表开 ldap login 放行位 +
/// Mock 验证器——复制 tests/oauth_flow.rs 的 build_app，差异两处：
/// `backend_owner` 参数化 DirectBackend 配置 owner（臂 5 钳制覆盖的
/// 对照面）；`authed = false` 走无鉴权 router（臂 4 零漂移锚）。
fn build_app(
    lt: &Arc<Lingtai>,
    backend_owner: &str,
    authed: bool,
    with_oauth: bool,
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
            skills_supply: true,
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
    if authed {
        (build_router_with_identities(state, Some(ids)), oauth)
    } else {
        (build_router(state), None)
    }
}

/// 已鉴权夹具（oauth 在场——JWT 臂可用；`owner` = DirectBackend 配置
/// owner，缺省 "default" 与生产缺省部署同值）。
fn authed_fixture(owner: &str) -> Fixture {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, owner, true, true);
    Fixture { app, _dir: dir }
}

/// 无鉴权夹具（零漂移锚——中间件不挂，extensions 恒无身份）。
fn plain_fixture() -> Fixture {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, "default", false, false);
    Fixture { app, _dir: dir }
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
/// token〕→ token 交换；形态复制 tests/oauth_flow.rs 同名流）。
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
        ("state", "st-t3"),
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

/// MCP initialize（JSON-RPC over streamable http，形态复制 tests/serve.rs
/// 先例）——返回响应（`mcp-session-id` 头在断言侧自取）。
async fn mcp_initialize(app: &axum::Router, auth: Option<&str>) -> axum::http::Response<Body> {
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "m76-identity-test", "version": "0"}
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
/// 文本（步骤序列复制 tests/serve.rs 的 mcp_oneshot_tools_call 先例）。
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

/// 超管经 MCP memory_add 播种一行（scope 显式——自由臂放行原值）。
async fn seed_via_mcp(app: &axum::Router, scope: &str) {
    let body = mcp_tools_call(
        app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "memory_add",
        serde_json::json!({
            "type": "episodic", "scope": scope,
            "body": format!("{SEED_KW} {scope} 播种样本正文")
        }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(msg.get("error").is_none(), "超管播种应成功：{msg}");
    let scope_got = tool_payload(&msg)["scope"].clone();
    assert_eq!(scope_got, serde_json::json!(scope), "播种落点如实");
    // R-B15-1：memory_add 恒 pending 默认不可检索——种子批转 active
    // （经 REST status 面，超管 token；用例断言身份钳制非可见性）
    let mid = tool_payload(&msg)["id"]
        .as_str()
        .expect("播种响应含 id")
        .to_string();
    let resp = app
        .clone()
        .oneshot(
            axum::extract::Request::builder()
                .method("POST")
                .uri(format!("/api/memories/{mid}/status"))
                .header("authorization", format!("Bearer {ADMIN_TOKEN}"))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    r#"{"status":"active","reason":"seed"}"#.to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("status 请求");
    assert_eq!(resp.status(), 200, "种子批转 active：{mid}");
}

/// memory_search（查询恒 SEED_KW）→ hits 数组。
async fn search_hits(
    app: &axum::Router,
    auth: Option<&str>,
    scope: Option<&str>,
) -> Vec<serde_json::Value> {
    let mut args = serde_json::json!({ "query": SEED_KW });
    if let Some(s) = scope {
        args["scope"] = serde_json::json!(s);
    }
    let body = mcp_tools_call(app, auth, "memory_search", args).await;
    tool_payload(&sse_rpc_json(&body))["hits"]
        .as_array()
        .cloned()
        .expect("memory_search 应有 hits")
}

/// 只读直查 transcripts 行的 owner 位（machine+session 定位；缺行 →
/// None）——形态复制 tests/serve.rs 的 transcript_owner。
fn transcript_owner(data_dir: &Path, machine: &str, session_id: &str) -> Option<String> {
    let conn = rusqlite::Connection::open_with_flags(
        data_dir.join("lingtai.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    match conn.query_row(
        "SELECT owner FROM transcripts WHERE machine = ?1 AND session_id = ?2",
        [machine, session_id],
        |r| r.get(0),
    ) {
        Ok(o) => Some(o),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => panic!("transcripts owner 查询失败：{e}"),
    }
}

// ---- 1. 普通用户 JWT：身份贯穿主证据 ----

/// 普通用户 JWT 直连 /mcp：initialize 200（M9-T4 门退役）+ memory_search
/// scope 缺省 → 恒命中 personal:bob 库（双用户播种对照——本人+他人各
/// 一行同命中查询，钳制只回本人）。本测即 T1/T2 递延的「在场臂真
/// 分发」验证：身份若未贯穿（MemIdentity 缺席=自由），同查询会双命中
/// ——单命中且 scope=personal:bob 是 auth_mw → 塔层 → IdentityPart 全链
/// 读得 Some 的行为级证据。
#[tokio::test]
async fn normal_jwt_identity_flows_to_tools() {
    let fxt = authed_fixture("default");
    let bob_token = create_user(&fxt.app, ADMIN_TOKEN, "bob").await;
    let jwt = user_jwt(&fxt.app, &bob_token).await;
    seed_via_mcp(&fxt.app, "personal:bob").await;
    seed_via_mcp(&fxt.app, "personal:carol").await;

    // 门退役 + 身份贯穿：缺省查询只回本人库一行
    let hits = search_hits(&fxt.app, Some(&format!("Bearer {jwt}")), None).await;
    assert_eq!(
        hits.len(),
        1,
        "缺省 scope 钳制 personal:bob——他人库不得命中"
    );
    assert_eq!(hits[0]["scope"], serde_json::json!("personal:bob"));
}

// ---- 2. 旧通道非超管静态 token：同钳制（新行为）----

/// 旧通道（Bearer 静态 token）非超管直连 /mcp：M9-T4 门退役后从 403
/// 变可用被钳制——memory_search 缺省只回本人库；scope=team:x → JSON-RPC
/// error invalid_params 文案含「身份钳制」。
#[tokio::test]
async fn old_channel_normal_token_clamped() {
    let fxt = authed_fixture("default");
    let bob_token = create_user(&fxt.app, ADMIN_TOKEN, "bob").await;
    seed_via_mcp(&fxt.app, "personal:bob").await;
    seed_via_mcp(&fxt.app, "personal:carol").await;
    let auth = format!("Bearer {bob_token}");

    let hits = search_hits(&fxt.app, Some(&auth), None).await;
    assert_eq!(hits.len(), 1, "旧通道缺省 scope 同钳制 personal:bob");
    assert_eq!(hits[0]["scope"], serde_json::json!("personal:bob"));

    let body = mcp_tools_call(
        &fxt.app,
        Some(&auth),
        "memory_search",
        serde_json::json!({ "query": SEED_KW, "scope": "team:x" }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32602),
        "越界 scope 须 invalid_params：{msg}"
    );
    assert!(
        msg["error"]["message"]
            .as_str()
            .expect("error 应有 message")
            .contains("身份钳制"),
        "钳制文案锚：{msg}"
    );
}

// ---- 3. 超管 token：跨 scope 自由（现状对照）----

/// 超管 token 直连 /mcp：memory_search 显式跨 scope（他人库）自由命中；
/// scope 缺省透传 None → 无过滤全量（双命中）——超管=现状自由语义
/// （R-M76-2 超管臂零漂移）。
#[tokio::test]
async fn super_token_free() {
    let fxt = authed_fixture("default");
    seed_via_mcp(&fxt.app, "personal:bob").await;
    seed_via_mcp(&fxt.app, "personal:carol").await;
    let auth = format!("Bearer {ADMIN_TOKEN}");

    // 显式跨 scope：他人库照常可检（无身份门）
    let hits = search_hits(&fxt.app, Some(&auth), Some("personal:carol")).await;
    assert_eq!(hits.len(), 1, "超管跨 scope 搜索自由");
    assert_eq!(hits[0]["scope"], serde_json::json!("personal:carol"));

    // 缺省透传 None → 无过滤：双库全量（与钳制臂的 1 命中成对照）
    let hits = search_hits(&fxt.app, Some(&auth), None).await;
    assert_eq!(hits.len(), 2, "超管缺省无过滤全量（现状）");
}

// ---- 4. 无鉴权 router：全工具自由（零漂移锚）----

/// 无鉴权 router：extensions 恒无身份 → 工具层缺席=自由（R-M76-2 的
/// None 臂）——memory_add 跨 scope 直落（无身份门）；memory_search 缺省无
/// 过滤全量；session_capture transcript owner = 配置 owner（"default"——
/// 现状零漂移）。
#[tokio::test]
async fn no_auth_router_free() {
    let fxt = plain_fixture();

    // 播种兼自由锚：无鉴权 memory_add 跨 scope 放行原值
    let body = mcp_tools_call(
        &fxt.app,
        None,
        "memory_add",
        serde_json::json!({
            "type": "episodic", "scope": "personal:bob",
            "body": format!("{SEED_KW} personal:bob 播种样本正文")
        }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(
        msg.get("error").is_none(),
        "无鉴权 memory_add 应自由：{msg}"
    );
    assert_eq!(
        tool_payload(&msg)["scope"],
        serde_json::json!("personal:bob"),
        "跨 scope 存储放行原值（无身份门）"
    );
    // R-B15-1：裸播种子同样批转 active（无鉴权无 token——status 面同放行）
    let free_id = tool_payload(&msg)["id"].as_str().expect("id").to_string();
    let resp = fxt
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/memories/{free_id}/status"))
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"status":"active","reason":"seed"}"#.to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("status 请求");
    assert_eq!(resp.status(), 200, "裸播种子批转");
    seed_via_mcp(&fxt.app, "personal:carol").await;

    // memory_search 缺省 → 无过滤全量
    let hits = search_hits(&fxt.app, None, None).await;
    assert_eq!(hits.len(), 2, "无鉴权缺省无过滤全量（零漂移锚）");

    // session_capture → owner = 配置 owner（default）——身份缺席不强制
    let body = mcp_tools_call(
        &fxt.app,
        None,
        "session_capture",
        serde_json::json!({
            "kind": "transcript",
            "payload": {
                "machine": "m76-noauth", "project": "lingtai",
                "session_id": "s-noauth", "agent": "claude-code",
                "content": "无鉴权臂 capture 样本"
            }
        }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(
        msg.get("error").is_none(),
        "无鉴权 session_capture 应自由：{msg}"
    );
    assert_eq!(
        transcript_owner(fxt._dir.path(), "m76-noauth", "s-noauth").as_deref(),
        Some("default"),
        "无身份 → owner = 配置 default（现状零漂移）"
    );
}

// ---- 5. session_capture owner 强制（D 分面 e2e）----

/// 普通用户 session_capture（payload 夹带外来 owner 字段——客户端不可声明
/// 租户，M18 铁则）→ transcripts owner 强制会话 sub（bob），配置 owner
/// （alice——部署声明的 trusted-operator）被覆盖；超管对照臂 → 配置
/// owner 原样（R-M76-5 现状零漂移）。
#[tokio::test]
async fn capture_owner_forced_e2e() {
    let fxt = authed_fixture("alice");
    let bob_token = create_user(&fxt.app, ADMIN_TOKEN, "bob").await;

    // bob（非超管）：owner 强制 bob（配置 alice + payload 外来 owner 双双
    // 被覆盖/忽略）
    let body = mcp_tools_call(
        &fxt.app,
        Some(&format!("Bearer {bob_token}")),
        "session_capture",
        serde_json::json!({
            "kind": "transcript",
            "payload": {
                "machine": "m76-capture", "project": "lingtai",
                "session_id": "s-bob", "agent": "claude-code",
                "content": "bob 会话流水样本",
                "owner": "alice"
            }
        }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(
        msg.get("error").is_none(),
        "非超管 session_capture 应可用：{msg}"
    );
    assert_eq!(
        transcript_owner(fxt._dir.path(), "m76-capture", "s-bob").as_deref(),
        Some("bob"),
        "非超管 capture owner 强制会话 sub（配置 alice 被覆盖）"
    );

    // 超管对照：owner = 配置 alice 原样（不强制）
    let body = mcp_tools_call(
        &fxt.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "session_capture",
        serde_json::json!({
            "kind": "transcript",
            "payload": {
                "machine": "m76-capture", "project": "lingtai",
                "session_id": "s-super", "agent": "claude-code",
                "content": "超管会话流水样本"
            }
        }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(
        msg.get("error").is_none(),
        "超管 session_capture 应自由：{msg}"
    );
    assert_eq!(
        transcript_owner(fxt._dir.path(), "m76-capture", "s-super").as_deref(),
        Some("alice"),
        "超管 capture owner = 配置 alice（现状零漂移）"
    );
}

// ---- 6.（M78）普通用户 memory_edit 本人库提案：F-1 缺口闭合 ----

/// 普通用户 JWT 直连 /mcp → memory_edit **本人库**目标行提案成功（工具
/// 响应非 error，pending + `lt:edit:` 指针）——M76 终审 F-1 根治锚：
/// F-1 部署形态（配置 owner="default"，`[dream] default_user` 未与账号
/// bob 对齐）下，M51 配置 owner 自查门 M78 起身份感知（非超管按会话
/// 身份判 owner 域），本人库提案不再被 "outside operator scope" 阻断
/// （M76 T2 顾虑 2 的递延交互在此收口；actor 身份联动仍递延 R-M76-7）。
#[tokio::test]
async fn normal_user_memory_edit_own_row_proposes() {
    let fxt = authed_fixture("default");
    let bob_token = create_user(&fxt.app, ADMIN_TOKEN, "bob").await;
    let jwt = user_jwt(&fxt.app, &bob_token).await;

    // 超管播种 personal:bob 目标行（显式 scope——自由臂放行原值）
    let body = mcp_tools_call(
        &fxt.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "memory_add",
        serde_json::json!({
            "type": "episodic", "scope": "personal:bob",
            "body": format!("{SEED_KW} m78 本人库目标行样本正文")
        }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(msg.get("error").is_none(), "超管播种应成功：{msg}");
    let target_id = tool_payload(&msg)["id"]
        .as_str()
        .expect("memory_add 产物应含 id")
        .to_string();

    // 播种行 pending（memory_add 恒 pending）——提案校验链要求目标 active，
    // 经既有 REST status 面激活（人批语义的生产同一条链路，超管呈递）
    let resp = req(
        &fxt.app,
        "POST",
        &format!("/api/memories/{target_id}/status"),
        &[
            ("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}")),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        r#"{"status":"active"}"#,
    )
    .await;
    assert!(
        resp.status().is_success(),
        "播种行激活应成功：{}",
        resp.status()
    );

    // bob（非超管）memory_edit 本人行 → 提案成功（F-1：M78 前此处被配置
    // owner 自查门拒 "outside operator scope"）
    let body = mcp_tools_call(
        &fxt.app,
        Some(&format!("Bearer {jwt}")),
        "memory_edit",
        serde_json::json!({ "id": target_id, "body": "M78 身份感知提案正文。" }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert!(
        msg.get("error").is_none(),
        "非超管本人库 memory_edit 应可用：{msg}"
    );
    let prop = tool_payload(&msg);
    assert_eq!(prop["status"], serde_json::json!("pending"));
    assert_eq!(
        prop["sources"],
        serde_json::json!([format!("lt:edit:{target_id}")]),
        "提案经 lt:edit: 指针锚定目标行"
    );
}

// ---- 7. 交接单三件：wire 级身份贯穿 + 信任态「我」锁 ----

/// 交接单三件 wire 级身份贯穿 + 信任态「我」锁：有身份臂（超管建单发给
/// bob）——无关人不可见 / 超管不可接 / 受赠人幂等接手；信任态臂（配置
/// owner = alice）——无 Authorization 头接手，me 恒 default 而非配置 owner。
#[tokio::test]
async fn handoff_tools_wire_identity_and_trust_mode_me() {
    /// 一次 tools/call → JSON-RPC 响应（`error` 面由调用方自取）。
    async fn rpc(
        app: &axum::Router,
        auth: Option<&str>,
        name: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        sse_rpc_json(&mcp_tools_call(app, auth, name, arguments).await)
    }

    fn error_message(msg: &serde_json::Value) -> &str {
        msg["error"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("应为 JSON-RPC error：{msg}"))
    }

    /// 成功响应 → 工具产物 JSON（落了 error 面带语义上下文 panic）。
    fn payload_of(msg: &serde_json::Value, ctx: &str) -> serde_json::Value {
        assert!(msg.get("error").is_none(), "{ctx}：{msg}");
        tool_payload(msg)
    }

    // ---- 有身份臂 ----
    let fxt = authed_fixture("default");
    let bob_token = create_user(&fxt.app, ADMIN_TOKEN, "bob").await;
    let carol_token = create_user(&fxt.app, ADMIN_TOKEN, "carol").await;
    let resp = req(
        &fxt.app,
        "POST",
        "/api/handoffs",
        &[
            ("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}")),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        &serde_json::json!({
            "to_user": "bob", "from_machine": "mac-a", "from_agent": "claude-code",
            "note": {"state": ["现状一。", "现状二。"], "decisions": "决策。",
                     "next_steps": "下一步。", "pitfalls": "坑。"},
            "docs": [{"name": "runbook.md", "content": "正文。"}],
            "memory_snapshots": [],
            "session_refs": [{"machine": "mac-a", "session_id": "s-1"}],
        })
        .to_string(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "超管建单应 201");
    let note_id = json_body(resp).await["id"]
        .as_str()
        .expect("建单响应应含 id")
        .to_string();
    let id_args = || serde_json::json!({ "id": note_id });

    // 无关人 carol：列表空、详情 null、接手 not found（不可见 = 不在场）
    let carol = format!("Bearer {carol_token}");
    let msg = rpc(
        &fxt.app,
        Some(&carol),
        "handoff_list",
        serde_json::json!({ "direction": "in" }),
    )
    .await;
    assert_eq!(
        payload_of(&msg, "无关人列表调用应成功")["handoffs"],
        serde_json::json!([]),
        "无关人收件箱空：{msg}"
    );
    let msg = rpc(&fxt.app, Some(&carol), "handoff_get", id_args()).await;
    assert!(
        payload_of(&msg, "无关人详情调用应成功").is_null(),
        "无关人详情 = null：{msg}"
    );
    let msg = rpc(&fxt.app, Some(&carol), "handoff_accept", id_args()).await;
    assert!(
        error_message(&msg).contains("not found"),
        "无关人接手 not found：{msg}"
    );

    // 超管：可见 ≠ 可接（接手仍仅受赠人）
    let msg = rpc(
        &fxt.app,
        Some(&format!("Bearer {ADMIN_TOKEN}")),
        "handoff_accept",
        id_args(),
    )
    .await;
    assert!(
        error_message(&msg).contains("recipient-only"),
        "超管接他人单须拒：{msg}"
    );

    // 受赠人 bob：收件箱恰一条；接手成功，幂等重放 already=true
    let bob = format!("Bearer {bob_token}");
    let msg = rpc(
        &fxt.app,
        Some(&bob),
        "handoff_list",
        serde_json::json!({ "direction": "in" }),
    )
    .await;
    let inbox = payload_of(&msg, "受赠人列表调用应成功")["handoffs"]
        .as_array()
        .unwrap_or_else(|| panic!("handoffs 应为数组：{msg}"))
        .clone();
    assert_eq!(inbox.len(), 1, "受赠人收件箱恰一条：{msg}");
    assert_eq!(inbox[0]["id"], serde_json::json!(note_id));
    let msg = rpc(&fxt.app, Some(&bob), "handoff_accept", id_args()).await;
    assert_eq!(
        payload_of(&msg, "受赠人首次接手应成功"),
        serde_json::json!({ "status": "accepted", "already": false }),
        "受赠人首次接手：{msg}"
    );
    let msg = rpc(&fxt.app, Some(&bob), "handoff_accept", id_args()).await;
    assert_eq!(
        payload_of(&msg, "受赠人重复接手应成功"),
        serde_json::json!({ "status": "accepted", "already": true }),
        "重复接手幂等：{msg}"
    );

    // ---- 信任态臂：配置 owner = alice，与信任态「我」（default）不同 ----
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, "alice", false, false);
    let fxt = Fixture { app, _dir: dir };
    let seed = |to_user: &str| NewHandoff {
        from_user: "erin".into(),
        from_machine: Some("mac-a".into()),
        from_agent: None,
        to_user: to_user.into(),
        to_machine: Some("mac-b".into()),
        to_agent: None,
        note: serde_json::json!({
            "state": "现状。", "decisions": "决策。",
            "next_steps": "下一步。", "pitfalls": "坑。"
        }),
        docs: serde_json::json!([]),
        memory_snapshots: serde_json::json!([]),
        session_refs: serde_json::json!([]),
        parent_handoff_id: None,
    };
    let to_default = lt.store.create_handoff(&seed("default")).await.unwrap().id;
    let to_alice = lt.store.create_handoff(&seed("alice")).await.unwrap().id;

    let msg = rpc(
        &fxt.app,
        None,
        "handoff_accept",
        serde_json::json!({ "id": to_default }),
    )
    .await;
    assert_eq!(
        payload_of(&msg, "信任态接手发给 default 的单应成功"),
        serde_json::json!({ "status": "accepted", "already": false }),
        "信任态「我」= default：发给 default 的单可接：{msg}"
    );
    let msg = rpc(
        &fxt.app,
        None,
        "handoff_accept",
        serde_json::json!({ "id": to_alice }),
    )
    .await;
    assert!(
        error_message(&msg).contains("recipient-only"),
        "信任态「我」不是配置 owner：发给 alice 的单须拒：{msg}"
    );
}
