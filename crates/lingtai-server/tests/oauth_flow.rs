//! M73 Task 3 集成测试：token PKCE 交换（`/oauth/token`）+ auth_mw JWT
//! 第五通道 + RS 面全链 e2e。oneshot 驱动真实 router；sqlite 临时库；
//! 身份形态 = bootstrap 超管 + users 表 DB 源 + LDAP Mock（装配形态复制
//! tests/oauth_as.rs 的 build_app——测试文件独立惯例，不 import 其它
//! 测试文件）。
//!
//! 语义锚（M76 R-M76-4 起）：
//! - /mcp 门退役：普通用户 JWT 直连可用、按角色访问（不传 scope = 跨库
//!   检索只留本人可见行；显式指向没有读权的 scope → invalid_params
//!   「身份无权」）；超管 JWT 自由（既有断言不动）；
//! - REST ACL 完整可用：普通用户 JWT 走 `/api/*` 非 403/401；
//! - 零漂移锚：oauth None 态 JWT 通道不激活（三段 Bearer 照旧 401）+
//!   `/mcp` 无凭证 401 无 resource_metadata 发现锚头。
//!
//! M81（refresh_token）追加 §10 五组：authorization_code 签发面带
//! refresh_token（kv 持久）/ refresh grant 旋转（rotate-on-use 防
//! 重放）/ client 绑定与过期 / 既有流照绿（additive 新键）/ refresh
//! 不过 auth_mw。

mod common;

use common::DataDir;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::auth::AuthIdentities;
use lingtai_server::ldap::MockVerifier;
use lingtai_server::oauth::{OAuthCfg, OAuthState};
use lingtai_server::{AppState, LdapCfg, build_router_with_identities};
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

/// oauth 在场夹具：router + OAuthState 句柄（now 时钟注入面）+ 目录守卫。
struct Fixture {
    app: axum::Router,
    oauth: Arc<OAuthState>,
    _dir: DataDir,
}

/// 装配（生产形态 AppState + db_backed 身份表开 ldap login 放行位 +
/// Mock 验证器默认放行）：`with_oauth` false = 零漂移锚对照。复制
/// tests/oauth_as.rs 同款（jwt_key 由 build_router_with_identities 按
/// st.oauth 在场性自动填充——auth_mw 挂载实例与生产同源）。
fn build_app(lt: &Arc<Lingtai>, with_oauth: bool) -> (axum::Router, Option<Arc<OAuthState>>) {
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(lt)));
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
    (build_router_with_identities(state, Some(ids)), oauth)
}

/// oauth 在场夹具（新库）。
fn oauth_fixture() -> Fixture {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, oauth) = build_app(&lt, true);
    Fixture {
        app,
        oauth: oauth.expect("with_oauth=true 应有 OAuthState"),
        _dir: dir,
    }
}

/// oauth 缺席夹具（零漂移锚对照；目录守卫随返回值同寿命）。
fn plain_fixture() -> (axum::Router, DataDir) {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, false);
    (app, dir)
}

/// 表单键值序列化（percent-编码——查询串与 form body 两用）。
fn qs(pairs: &[(&str, &str)]) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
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

async fn get(
    app: &axum::Router,
    uri: &str,
    headers: &[(String, String)],
) -> axum::http::Response<Body> {
    req(app, "GET", uri, headers, "").await
}

/// 响应体 JSON。
async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// WWW-Authenticate 头原值（缺失 → 空串，断言侧自明）。
fn www_authenticate(resp: &axum::http::Response<Body>) -> String {
    resp.headers()
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string()
}

/// 注册一个 client（201 断言 + 返回 client_id）。
async fn register_client(app: &axum::Router, name: Option<&str>, uris: &[&str]) -> String {
    let body = serde_json::json!({
        "client_name": name,
        "redirect_uris": uris,
    });
    let resp = req(
        app,
        "POST",
        "/oauth/register",
        &[("content-type".to_string(), "application/json".to_string())],
        &body.to_string(),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "注册应 201");
    let v = json_body(resp).await;
    v["client_id"].as_str().expect("应含 client_id").to_string()
}

/// POST /oauth/authorize approve（指定登录 cookie 值）→ 302 取 code。
/// challenge 恒用 RFC 向量（token 交换侧对 VERIFIER 重算比对）。
async fn approve_code(
    app: &axum::Router,
    cookie: &str,
    client_id: &str,
    resource: Option<&str>,
) -> String {
    let mut pairs: Vec<(&str, &str)> = vec![
        ("client_id", client_id),
        ("redirect_uri", REDIRECT_URI),
        ("response_type", "code"),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "st-t3"),
    ];
    if let Some(r) = resource {
        pairs.push(("resource", r));
    }
    pairs.push(("decision", "approve"));
    let resp = req(
        app,
        "POST",
        "/oauth/authorize",
        &[
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            ("cookie".to_string(), cookie.to_string()),
        ],
        &qs(&pairs),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "approve 应 302");
    let loc = resp
        .headers()
        .get(header::LOCATION)
        .expect("应有 Location 头")
        .to_str()
        .expect("Location 应为 ASCII")
        .to_string();
    // RFC 9207（SEP-2468）：授权响应必带 iss，值与 metadata 端点
    // issuer 同源（issuer_from_headers）
    assert!(loc.contains("iss="), "approve 授权响应应含 iss 参数：{loc}");
    let query = loc
        .strip_prefix(&format!("{REDIRECT_URI}?"))
        .unwrap_or_else(|| panic!("Location 应以 redirect_uri? 开头：{loc}"));
    form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .expect("应带 code")
}

/// POST /oauth/token（form-urlencoded）——参数全显式（失败矩阵复用）。
async fn token_exchange_raw(
    app: &axum::Router,
    host: Option<&str>,
    code: &str,
    verifier: &str,
    client_id: &str,
    redirect_uri: &str,
    grant_type: &str,
) -> axum::http::Response<Body> {
    let mut headers = vec![(
        "content-type".to_string(),
        "application/x-www-form-urlencoded".to_string(),
    )];
    if let Some(h) = host {
        headers.push(("host".to_string(), h.to_string()));
    }
    req(
        app,
        "POST",
        "/oauth/token",
        &headers,
        &qs(&[
            ("grant_type", grant_type),
            ("code", code),
            ("code_verifier", verifier),
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
        ]),
    )
    .await
}

/// MCP initialize 请求（JSON-RPC over streamable http——形态复制
/// tests/serve.rs 的 mcp_http_mount_initialize_and_delete 先例，勿自造）。
async fn mcp_initialize(app: &axum::Router, auth: Option<&str>) -> axum::http::Response<Body> {
    let init = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {"name": "oauth-flow-test", "version": "0"}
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
/// 会话只承载协议态）。返回 tools/call 的 SSE 响应体文本（步骤序列复制
/// tests/serve.rs 的 mcp_oneshot_tools_call 先例：oneshot 克隆共享
/// StreamableHttpService 会话态，勿自造）。
async fn mcp_tools_call_auth(
    app: &axum::Router,
    auth: &str,
    name: &str,
    arguments: serde_json::Value,
) -> String {
    let resp = mcp_initialize(app, Some(auth)).await;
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
    let mut last = String::new();
    for body in [
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        })
        .to_string(),
    ] {
        let resp = req(
            app,
            "POST",
            "/mcp",
            &[
                ("authorization".to_string(), auth.to_string()),
                ("content-type".to_string(), "application/json".to_string()),
                (
                    "accept".to_string(),
                    "application/json, text/event-stream".to_string(),
                ),
                ("mcp-session-id".to_string(), sid.clone()),
            ],
            &body,
        )
        .await;
        assert!(
            resp.status().is_success(),
            "MCP 会话步骤失败：{}",
            resp.status()
        );
        last = text_body(resp).await;
    }
    last
}

/// 响应体文本（SSE 面断言用）。
async fn text_body(resp: axum::http::Response<Body>) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(bytes.to_vec()).expect("响应体应为 UTF-8")
}

/// SSE 体 → tools/call 的 JSON-RPC 响应 JSON（`data:` 行逐行解析，取含
/// `result` 或 `error` 键的首个——通知行无响应负载不匹配；工具层
/// `Err(ErrorData)` 在 rmcp 分发层折 JSON-RPC error 对象，两形态都收）。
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

/// 手工 base64url 解码（测试断言面——crate 内 b64url_decode 是
/// pub(crate)，集成测试不可见；6bit 流式拼装简版，输入已由签发面
/// 保证合法字符集）。
fn b64url_decode(s: &str) -> Vec<u8> {
    fn val(c: u8) -> u32 {
        match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'-' => 62,
            _ => 63,
        }
    }
    let mut out = Vec::new();
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &c in s.as_bytes() {
        buffer = (buffer << 6) | val(c);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}

/// JWT claims 段解码（三段取中段 → b64url → JSON）。
fn jwt_claims(jwt: &str) -> serde_json::Value {
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3, "JWT 应三段式：{jwt}");
    let bytes = b64url_decode(parts[1]);
    serde_json::from_slice(&bytes).expect("claims 应为合法 JSON")
}

/// 超管走完整授权链拿 (client_id, access_token, refresh_token)（register →
/// approve → token；resource 缺省——aud 断言 lingtai-mcp）。M81 起 token
/// 响应含 refresh_token（R-M81-1 签发面）。
async fn admin_tokens(app: &axum::Router) -> (String, String, String) {
    let client_id = register_client(app, None, &[REDIRECT_URI]).await;
    let code = approve_code(
        app,
        &format!("lingtai_auth={ADMIN_TOKEN}"),
        &client_id,
        None,
    )
    .await;
    let resp = token_exchange_raw(
        app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "token 交换应 200");
    let v = json_body(resp).await;
    (
        client_id,
        v["access_token"]
            .as_str()
            .expect("应含 access_token")
            .to_string(),
        v["refresh_token"]
            .as_str()
            .expect("应含 refresh_token（M81 R-M81-1）")
            .to_string(),
    )
}

/// 超管走完整授权链拿 JWT（register → approve → token；resource 缺省）。
/// M81 起复用 [`admin_tokens`] 三元组（只取 access）。
async fn admin_jwt(app: &axum::Router) -> String {
    admin_tokens(app).await.1
}

// ---- 1. 全链超管 ----

/// register → authorize（超管 cookie，resource=lingtai-mcp）→ approve →
/// 302 取 code → token（verifier=S256 对）→ 200 access_token 三段式；
/// claims 断言 sub/iss/aud/super=true/exp>now/jti 26 字符。
#[tokio::test]
async fn full_flow_super() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, Some("e2e 客户端"), &[REDIRECT_URI]).await;
    let code = approve_code(
        &fxt.app,
        &format!("lingtai_auth={ADMIN_TOKEN}"),
        &client_id,
        Some("lingtai-mcp"),
    )
    .await;
    let resp = token_exchange_raw(
        &fxt.app,
        Some("lingtai.test:8420"),
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "token 交换应 200");
    let v = json_body(resp).await;
    assert_eq!(v["token_type"], serde_json::json!("Bearer"));
    assert_eq!(v["expires_in"], serde_json::json!(3600), "ttl = cfg");
    let jwt = v["access_token"]
        .as_str()
        .expect("应含 access_token")
        .to_string();
    assert_eq!(jwt.split('.').count(), 3, "JWT 三段式");

    let claims = jwt_claims(&jwt);
    assert_eq!(claims["sub"], serde_json::json!("default"), "授权者超管");
    // iss 从 token 请求 Host 头推导（T2 同源逻辑复用）
    assert_eq!(
        claims["iss"],
        serde_json::json!("http://lingtai.test:8420"),
        "issuer = Host 推导"
    );
    assert_eq!(
        claims["aud"],
        serde_json::json!("lingtai-mcp"),
        "resource 在场 → aud 跟随"
    );
    assert_eq!(claims["super"], serde_json::json!(true), "超管授权");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert!(
        claims["exp"].as_u64().unwrap() > now,
        "exp 在未来（exp={} now={}）",
        claims["exp"],
        now
    );
    assert_eq!(
        claims["jti"].as_str().unwrap().len(),
        26,
        "jti 是 26 字符 ULID"
    );
}

// ---- 1b. authorize 重定向 iss（RFC 9207 / SEP-2468，M94-T3） ----

/// POST deny → 302 `error=access_denied&iss=`（deny 响应同样必带 iss；
/// 值从请求 Host 头推导——与 metadata 端点 issuer 同源）。表单形态复制
/// [`approve_code`] 既有 deny 变体（approve 表单 decision=deny），host 头
/// 形态复制 [`token_exchange_raw`] 既有用例。
#[tokio::test]
async fn deny_authorization_response_carries_iss() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let resp = req(
        &fxt.app,
        "POST",
        "/oauth/authorize",
        &[
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded".to_string(),
            ),
            ("cookie".to_string(), format!("lingtai_auth={ADMIN_TOKEN}")),
            ("host".to_string(), "lingtai.test:8420".to_string()),
        ],
        &qs(&[
            ("client_id", client_id.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("response_type", "code"),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("state", "st-t3"),
            ("decision", "deny"),
        ]),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::FOUND, "deny 应 302");
    let loc = resp
        .headers()
        .get(header::LOCATION)
        .expect("应有 Location 头")
        .to_str()
        .expect("Location 应为 ASCII")
        .to_string();
    assert!(
        loc.contains("error=access_denied"),
        "deny 应带 error：{loc}"
    );
    assert!(loc.contains("state=st-t3"), "state 透传：{loc}");
    // RFC 9207：deny 授权响应同样必带 iss
    assert!(loc.contains("iss="), "deny 授权响应应含 iss 参数：{loc}");
    let query = loc
        .strip_prefix(&format!("{REDIRECT_URI}?"))
        .unwrap_or_else(|| panic!("Location 应以 redirect_uri? 开头：{loc}"));
    let iss = form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "iss")
        .map(|(_, v)| v.into_owned())
        .expect("应带 iss");
    assert_eq!(
        iss, "http://lingtai.test:8420",
        "iss 与 metadata 端点 issuer 同源（Host 推导）"
    );
}

// ---- 2. 普通用户全链：/mcp 可用且按角色访问 + REST 200 ----

/// 检索播种共用关键字（两库各一正文同含——查询双命中，授权臂只回本人
/// 可见行；ASCII 词嵌中文正文，jieba 分词与既有 clampstar 测试同形态）。
const CLAMP_KW: &str = "m76clamp";

/// users 表建普通用户（超管 POST /api/users——生产同一条链路）→ 用户
/// token 设 cookie authorize → JWT super=false → 该 JWT 直连 `/mcp`
/// （R-M76-4：M9-T4 门退役——普通用户从 403 变可用、按角色访问）：
/// initialize 非 403（MCP 协议响应）；同 JWT `memory_search`（JSON-RPC
/// tools/call）scope 缺省 → 只命中 personal:bob 库（预播种本人+他人
/// 记忆，行级可见性只留本人可见行）；scope 指向没有读权的他人库 →
/// JSON-RPC error invalid_params 文案含「身份无权」；同 JWT GET
/// /api/memories 200（REST ACL 完整可用）。
#[tokio::test]
async fn full_flow_normal_user_mcp_gated_by_role() {
    let fxt = oauth_fixture();
    let resp = req(
        &fxt.app,
        "POST",
        "/api/users",
        &[
            ("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}")),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        r#"{"username":"bob","is_admin":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建号应 201");
    let user_token = json_body(resp).await["token"]
        .as_str()
        .expect("建号响应应含 token")
        .to_string();

    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let code = approve_code(
        &fxt.app,
        &format!("lingtai_auth={user_token}"),
        &client_id,
        None,
    )
    .await;
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "普通用户 token 交换应 200");
    let jwt = json_body(resp).await["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    let claims = jwt_claims(&jwt);
    assert_eq!(claims["sub"], serde_json::json!("bob"));
    assert_eq!(claims["super"], serde_json::json!(false), "普通用户 JWT");
    assert_eq!(
        claims["aud"],
        serde_json::json!("lingtai-mcp"),
        "resource 缺省 aud = lingtai-mcp"
    );

    // 预播种：超管静态 token 经 MCP memory_add 落 bob 本人库 + carol 他人库
    // 各一（两正文同含 CLAMP_KW——查询双命中，授权臂只回本人可见行）
    for scope in ["personal:bob", "personal:carol"] {
        let body = mcp_tools_call_auth(
            &fxt.app,
            &format!("Bearer {ADMIN_TOKEN}"),
            "memory_add",
            serde_json::json!({
                "type": "episodic", "scope": scope,
                "body": format!("{CLAMP_KW} {scope} 播种样本正文")
            }),
        )
        .await;
        let msg = sse_rpc_json(&body);
        assert!(msg.get("error").is_none(), "超管播种应成功：{msg}");
        // R-B15-1：wire 播种恒 pending 默认不可检索——超管批转 active
        // （授权断言与可见性解耦）
        let sid = tool_payload(&msg)["id"].as_str().expect("id").to_string();
        let resp = fxt
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/memories/{sid}/status"))
                    .header("authorization", format!("Bearer {ADMIN_TOKEN}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"status":"active","reason":"seed"}"#.to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .expect("status 请求");
        assert_eq!(resp.status(), StatusCode::OK, "种子批转 {sid}");
    }

    // /mcp initialize：非 403——M9-T4 门退役后是 MCP 协议响应（200 建会话）
    let resp = mcp_initialize(&fxt.app, Some(&format!("Bearer {jwt}"))).await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "普通用户 JWT 应得 MCP 协议响应（M9-T4 门退役，非 403）"
    );

    // 同 JWT memory_search scope 缺省 → 跨库检索只留本人可见行：双命中查询
    // 只回本人库一行
    let body = mcp_tools_call_auth(
        &fxt.app,
        &format!("Bearer {jwt}"),
        "memory_search",
        serde_json::json!({ "query": CLAMP_KW }),
    )
    .await;
    let hits = tool_payload(&sse_rpc_json(&body))["hits"]
        .as_array()
        .cloned()
        .expect("memory_search 应有 hits");
    assert_eq!(
        hits.len(),
        1,
        "缺省 scope = 本人可见行（bob 没有团队授权，恰是本人库）——他人库不得命中"
    );
    assert_eq!(hits[0]["scope"], serde_json::json!("personal:bob"));

    // 同 JWT memory_search scope 指向没有读权的他人库 → invalid_params
    // 「身份无权」（显式被拒不静默改写——R-M76-3 文案锚）
    let body = mcp_tools_call_auth(
        &fxt.app,
        &format!("Bearer {jwt}"),
        "memory_search",
        serde_json::json!({ "query": CLAMP_KW, "scope": "personal:carol" }),
    )
    .await;
    let msg = sse_rpc_json(&body);
    assert_eq!(
        msg["error"]["code"],
        serde_json::json!(-32602),
        "无读权的 scope 须 invalid_params：{msg}"
    );
    assert!(
        msg["error"]["message"]
            .as_str()
            .expect("error 应有 message")
            .contains("身份无权"),
        "拒绝文案锚：{msg}"
    );

    // REST ACL 完整可用：同 JWT 走 /api/*（列表 200——非 403/401）
    let resp = get(
        &fxt.app,
        "/api/memories",
        &[("authorization".to_string(), format!("Bearer {jwt}"))],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "REST 面普通用户 JWT 应 200");
}

// ---- 3. 超管 JWT 过 /mcp 门 ----

/// 超管 JWT POST /mcp initialize → 非 403（M9-T4 门退役后语义不变——
/// 超管 JWT 自由直连；R-M76-4 改造中本断言保留，注释更新背景）。
#[tokio::test]
async fn super_jwt_passes_mcp_gate() {
    let fxt = oauth_fixture();
    let jwt = admin_jwt(&fxt.app).await;
    let resp = mcp_initialize(&fxt.app, Some(&format!("Bearer {jwt}"))).await;
    assert_ne!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "超管 JWT 应过 /mcp 门（状态 {}）",
        resp.status()
    );
}

// ---- 4/5. 过期与篡改 JWT ----

/// OAuthState.now 注入过去值（epoch 1）签发 → exp << 系统时钟 →
/// `/api/memories` 401 + `WWW-Authenticate` 含 invalid_token。
#[tokio::test]
async fn expired_jwt_401() {
    let fxt = oauth_fixture();
    // 注入 epoch 1：code exp=61 仍 > 1 过交换校验，签出的 JWT
    // exp = 1 + 3600 << 系统时钟（auth_mw 无注入面走真实时钟）
    fxt.oauth.now.store(1, std::sync::atomic::Ordering::Relaxed);
    let jwt = admin_jwt(&fxt.app).await;
    let resp = get(
        &fxt.app,
        "/api/memories",
        &[("authorization".to_string(), format!("Bearer {jwt}"))],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "过期 JWT 应 401");
    let www = www_authenticate(&resp);
    assert!(
        www.contains("invalid_token"),
        "挑战头应含 invalid_token：{www}"
    );
}

/// 合法 JWT 签名末字符按字母表值异或 0x10 翻高 2 位（末字符低 4 位是
/// 填充位，换固定字符可能解码字节不变——oauth.rs 单测同款手法）→ 401
/// + invalid_token。
#[tokio::test]
async fn tampered_jwt_401() {
    let fxt = oauth_fixture();
    let jwt = admin_jwt(&fxt.app).await;
    let flipped = alphabet_flip(jwt.chars().last().unwrap());
    let tampered = format!("{}{flipped}", &jwt[..jwt.len() - 1]);
    assert_ne!(tampered, jwt, "翻转应改变末字符");
    let resp = get(
        &fxt.app,
        "/api/memories",
        &[("authorization".to_string(), format!("Bearer {tampered}"))],
    )
    .await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "篡改 JWT 应 401");
    let www = www_authenticate(&resp);
    assert!(
        www.contains("invalid_token"),
        "挑战头应含 invalid_token：{www}"
    );
}

/// b64url 字母表内按值异或 0x10 翻高 2 位（结果仍在字母表内——A-P↔Q-Z、
/// a-p↔q-z、0-9/-_ 越界折返取模内安全候选）。
fn alphabet_flip(c: char) -> char {
    const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let idx = ALPHA
        .iter()
        .position(|&b| b as char == c)
        .expect("字母表内字符");
    ALPHA[(idx ^ 0x10) % ALPHA.len()] as char
}

// ---- 6. 无凭证 /mcp 挑战头（含零漂移对照） ----

/// oauth 在场：无任何凭证 POST /mcp → 401 + `WWW-Authenticate` 含
/// `resource_metadata="/.well-known/oauth-protected-resource"`（MCP
/// client 发现锚）；oauth None 态同请求 → 401 无该头（零漂移锚）。
#[tokio::test]
async fn no_credential_mcp_challenge() {
    let fxt = oauth_fixture();
    let resp = mcp_initialize(&fxt.app, None).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "无凭证应 401");
    let www = www_authenticate(&resp);
    // 完整值锁定（T3 审查 Finding 2 加固）：手拼头字面量未来改动须过
    // 此断言网——error 参数与分隔形态一并锁（Rust 续行剥除后生产端
    // 形态 = "Bearer resource_metadata=..., error=..."，逗号+单空格）
    assert!(
        www.starts_with("Bearer ")
            && www.contains("resource_metadata=\"/.well-known/oauth-protected-resource\"")
            && www.contains("error=\"invalid_token\"")
            && www.matches('"').count() == 4,
        "挑战头完整形态锚：{www}"
    );

    // oauth None 态对照：同请求 401 但无发现锚头（既有 unauthorized 形态）
    let (app, _dir) = plain_fixture();
    let resp = mcp_initialize(&app, None).await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "无凭证应 401");
    let www = www_authenticate(&resp);
    assert!(
        !www.contains("resource_metadata"),
        "oauth 缺席不带发现锚头：{www}"
    );
}

// ---- 7. token 失败矩阵 ----

/// 七臂全 400（error 码区分）：verifier 错 / code 复用 / code 过期
/// （now 注入 +65）/ client_id 不符 / redirect_uri 不符 各 `invalid_grant`；
/// grant_type=client_credentials → `unsupported_grant_type`。
#[tokio::test]
async fn token_failure_matrix() {
    let fxt = oauth_fixture();
    let client_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let cookie = format!("lingtai_auth={ADMIN_TOKEN}");

    // verifier 错（challenge 对 VERIFIER，交换呈递另一串）
    let code = approve_code(&fxt.app, &cookie, &client_id, None).await;
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        "totally-wrong-verifier-totally-wrong-verifier",
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "verifier 错应 400");
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );

    // code 复用：首换 200，同 code 二换 invalid_grant（一次性拿即删）
    let code = approve_code(&fxt.app, &cookie, &client_id, None).await;
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "首换应 200");
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "复用应 400");
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );

    // code 过期：发码后注入 now+65（code exp = 发码时 now+60）→ invalid_grant
    let code = approve_code(&fxt.app, &cookie, &client_id, None).await;
    let later = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 65;
    fxt.oauth
        .now
        .store(later, std::sync::atomic::Ordering::Relaxed);
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "过期 code 应 400");
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );
    // 还原系统时钟（后续臂不受注入影响）
    fxt.oauth.now.store(0, std::sync::atomic::Ordering::Relaxed);

    // client_id 不符（换用不存在的 client）
    let code = approve_code(&fxt.app, &cookie, &client_id, None).await;
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        VERIFIER,
        "00000000000000000000000000",
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "client_id 不符应 400"
    );
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );

    // redirect_uri 不符
    let code = approve_code(&fxt.app, &cookie, &client_id, None).await;
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        VERIFIER,
        &client_id,
        "http://127.0.0.1:9999/other",
        "authorization_code",
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "redirect_uri 不符应 400"
    );
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );

    // grant_type=client_credentials → unsupported_grant_type
    let code = approve_code(&fxt.app, &cookie, &client_id, None).await;
    let resp = token_exchange_raw(
        &fxt.app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "client_credentials",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "非法 grant 应 400");
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("unsupported_grant_type")
    );
}

// ---- 8. 静态 token 旧通道并存锚 ----

/// 超管静态 token 直连 /mcp initialize 非 403（三通道与 JWT 第五通道
/// 并存，旧通道零漂移）。
#[tokio::test]
async fn static_token_still_works() {
    let fxt = oauth_fixture();
    let resp = mcp_initialize(&fxt.app, Some(&format!("Bearer {ADMIN_TOKEN}"))).await;
    assert_ne!(
        resp.status(),
        StatusCode::FORBIDDEN,
        "静态超管 token 应照旧过门（状态 {}）",
        resp.status()
    );
}

// ---- 9. oauth 关闭态 JWT 通道不激活 ----

/// oauth None 态 router：三段式 Bearer（任意）→ `/api/memories` 401
/// （无 JWT 判定激活——与现状无效 Bearer 同为 401，零漂移）。
#[tokio::test]
async fn jwt_when_oauth_disabled() {
    let (app, _dir) = plain_fixture();
    let resp = get(
        &app,
        "/api/memories",
        &[(
            "authorization".to_string(),
            "Bearer aaa.bbb.ccc".to_string(),
        )],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "oauth 关：三段 Bearer 不激活 JWT 判定（现状 401）"
    );
    let www = www_authenticate(&resp);
    assert_eq!(www, "Bearer", "既有裸挑战头形态不变");
}

// ---- 10. M81 refresh_token（spec §2 五组：签发/旋转/绑定过期/既有流/零漂移） ----

/// POST /oauth/token refresh grant（form-urlencoded）——grant_type 显式
/// 参数化（失败矩阵复用：未知 grant 走 unsupported 分支）。
async fn refresh_exchange_raw(
    app: &axum::Router,
    refresh_token: &str,
    client_id: &str,
    grant_type: &str,
) -> axum::http::Response<Body> {
    req(
        app,
        "POST",
        "/oauth/token",
        &[(
            "content-type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )],
        &qs(&[
            ("grant_type", grant_type),
            ("refresh_token", refresh_token),
            ("client_id", client_id),
        ]),
    )
    .await
}

/// refresh 记录的 kv 键（持久层断言用）：`oauth:refresh:<sha256(token)>`
/// ——落库的是 token 的哈希，不是明文。
fn refresh_kv_key(refresh: &str) -> String {
    format!("oauth:refresh:{}", lingtai_identity::sha256_hex(refresh))
}

/// 组 1（签发，R-M81-1）：authorization_code 200 响应含 refresh_token
/// ——64 字符小写 hex（32 字节 CSPRNG，同 user token 形态）；kv
/// `oauth:refresh:<sha256(token)>` 落盘 JSON `{sub, is_super, client_id, resource,
/// exp}`（exp = now+30d 固定）；**另一 OAuthState 实例**（codes 内存态
/// 全新——服务重启形态）同库 refresh 换发 200（持久证：refresh 态在 kv
/// 不在内存，与授权码的内存态裁定相反）。
#[tokio::test]
async fn refresh_issued_and_persisted() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, true);
    let client_id = register_client(&app, None, &[REDIRECT_URI]).await;
    let code = approve_code(
        &app,
        &format!("lingtai_auth={ADMIN_TOKEN}"),
        &client_id,
        Some("lingtai-res-m81"),
    )
    .await;
    let resp = token_exchange_raw(
        &app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "token 交换应 200");
    let v = json_body(resp).await;
    let rt = v["refresh_token"]
        .as_str()
        .expect("authorization_code 200 应含 refresh_token（R-M81-1）")
        .to_string();
    assert_eq!(rt.len(), 64, "32 字节 hex = 64 字符：{rt}");
    assert!(
        rt.chars()
            .all(|c| c.is_ascii_digit() || (c.is_ascii_lowercase() && c.is_ascii_hexdigit())),
        "小写 hex 字符集：{rt}"
    );

    // kv 落盘形状（直接读 store——持久层断言，非仅响应面）
    let raw = lt
        .store
        .get_dream_state(&refresh_kv_key(&rt))
        .await
        .unwrap()
        .expect("refresh 应落 kv（跨重启持久，R-M81-1）");
    let rec: serde_json::Value = serde_json::from_str(&raw).expect("kv 值应为合法 JSON");
    assert_eq!(rec["sub"], serde_json::json!("default"), "授权者 sub");
    assert_eq!(rec["is_super"], serde_json::json!(true), "super 跟随授权者");
    assert_eq!(
        rec["client_id"],
        serde_json::json!(client_id),
        "client 绑定"
    );
    assert_eq!(
        rec["resource"],
        serde_json::json!("lingtai-res-m81"),
        "resource 记入（刷新时沿用）"
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let exp = rec["exp"].as_u64().expect("exp 应为 u64");
    assert!(
        exp > now + 29 * 24 * 3600 && exp <= now + 30 * 24 * 3600,
        "TTL 30 天固定（exp={exp} now={now}）"
    );

    // 跨实例持久证：全新 OAuthState（codes 空）同库换发 200
    let (app2, _) = build_app(&lt, true);
    let resp = refresh_exchange_raw(&app2, &rt, &client_id, "refresh_token").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "另一 OAuthState 实例 refresh 换发应 200（kv 持久非内存）"
    );
}

/// 组 2（刷新旋转，R-M81-2）：refresh grant → 200 同 authorization_code
/// 响应形态（access_token 三段 JWT——sub/super/aud 断言 + auth_mw 可用
/// 性；expires_in = access TTL）；**新 refresh ≠ 旧**（rotate-on-use）；
/// 旧 refresh 复用 → 400 invalid_grant（已删自然拒——防重放）；新
/// refresh 可续链（再刷 200——60min 后免重授权的长期形态）。
#[tokio::test]
async fn refresh_grant_rotates() {
    let fxt = oauth_fixture();
    let (client_id, _access, old_refresh) = admin_tokens(&fxt.app).await;
    let resp = refresh_exchange_raw(&fxt.app, &old_refresh, &client_id, "refresh_token").await;
    assert_eq!(resp.status(), StatusCode::OK, "refresh 换发应 200");
    let v = json_body(resp).await;
    assert_eq!(v["token_type"], serde_json::json!("Bearer"));
    assert_eq!(
        v["expires_in"],
        serde_json::json!(3600),
        "expires_in = access TTL（cfg.token_ttl_secs）"
    );
    let new_access = v["access_token"]
        .as_str()
        .expect("应含 access_token")
        .to_string();
    let new_refresh = v["refresh_token"]
        .as_str()
        .expect("refresh grant 应含新 refresh_token（rotate）")
        .to_string();
    assert_ne!(new_refresh, old_refresh, "rotate：新旧 refresh 不同");
    assert_eq!(new_access.split('.').count(), 3, "新 access 三段式");
    let claims = jwt_claims(&new_access);
    assert_eq!(claims["sub"], serde_json::json!("default"), "sub 沿签发时");
    assert_eq!(claims["super"], serde_json::json!(true), "super 沿签发时");
    assert_eq!(
        claims["aud"],
        serde_json::json!("lingtai-mcp"),
        "resource 沿用签发时的（缺省 lingtai-mcp）"
    );
    // 新 access 经 auth_mw 可用（REST 200——换发的 JWT 是真凭证）
    let resp = get(
        &fxt.app,
        "/api/memories",
        &[("authorization".to_string(), format!("Bearer {new_access}"))],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "刷新出的 access 应过 auth_mw"
    );
    // 旧 refresh 复用 → 400 invalid_grant（rotate 已删，防重放）
    let resp = refresh_exchange_raw(&fxt.app, &old_refresh, &client_id, "refresh_token").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "旧 refresh 复用应 400"
    );
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );
    // 新 refresh 续链（再刷 200——旋转不断链）
    let resp = refresh_exchange_raw(&fxt.app, &new_refresh, &client_id, "refresh_token").await;
    assert_eq!(resp.status(), StatusCode::OK, "旋转后的 refresh 应可续刷");
}

/// 组 3（绑定与过期，R-M81-3）：client_id 不匹配 → 400 invalid_grant
/// （防跨 client 盗用）；未知/空 refresh（kv 查无）→ 400；过期（now
/// 注入签发后 +31d——refresh exp = 签发时 +30d）→ 400。
#[tokio::test]
async fn refresh_grant_binding_and_expiry() {
    let fxt = oauth_fixture();
    let (client_id, _access, refresh) = admin_tokens(&fxt.app).await;

    // client 绑定：换用另一注册 client 的 id → 400
    let other_id = register_client(&fxt.app, None, &[REDIRECT_URI]).await;
    let resp = refresh_exchange_raw(&fxt.app, &refresh, &other_id, "refresh_token").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "client 不匹配应 400"
    );
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );

    // 未知 refresh（kv 查无）与空值 → 400 invalid_grant
    for unknown in [
        "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef",
        "",
    ] {
        let resp = refresh_exchange_raw(&fxt.app, unknown, &client_id, "refresh_token").await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "未知/空 refresh 应 400（{unknown:?}）"
        );
        assert_eq!(
            json_body(resp).await["error"],
            serde_json::json!("invalid_grant")
        );
    }

    // 过期：注入 now=1 签发（refresh exp = 1+30d）→ 注入 1+31d → 400
    fxt.oauth.now.store(1, std::sync::atomic::Ordering::Relaxed);
    let (stale_client, _a, stale_refresh) = admin_tokens(&fxt.app).await;
    fxt.oauth
        .now
        .store(1 + 31 * 24 * 3600, std::sync::atomic::Ordering::Relaxed);
    let resp = refresh_exchange_raw(&fxt.app, &stale_refresh, &stale_client, "refresh_token").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "过期 refresh 应 400"
    );
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );
    // 还原系统时钟（后续断言不受注入影响）
    fxt.oauth.now.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// 组 4（零漂移补充锚，R-M81-4）：refresh token 直接作 Bearer 过
/// auth_mw → 401——refresh 只进 token 端点换 JWT 不直接用（64 hex 无
/// 点，不落三段 heuristic，按无效静态 token 401）。既有流照绿由本文件
/// §1-§9 全套承担（authorization_code 断言不破——refresh_token 新键
/// additive）；oauth None 态锚 = 既有 jwt_when_oauth_disabled。
#[tokio::test]
async fn refresh_token_not_accepted_by_auth_mw() {
    let fxt = oauth_fixture();
    let (_client_id, _access, refresh) = admin_tokens(&fxt.app).await;
    let resp = get(
        &fxt.app,
        "/api/memories",
        &[("authorization".to_string(), format!("Bearer {refresh}"))],
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::UNAUTHORIZED,
        "refresh 不得过 auth_mw（只进 token 端点换 JWT）"
    );
}

// ---- 11. refresh 回查账号态（撤销面） ----

/// 普通用户授权链：超管建号（is_admin 显式）→ 用户 token 设 cookie →
/// register → approve → token，返回 (client_id, refresh_token)。
async fn user_refresh_grant(
    app: &axum::Router,
    username: &str,
    is_admin: bool,
) -> (String, String) {
    let resp = req(
        app,
        "POST",
        "/api/users",
        &[
            ("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}")),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        &format!(r#"{{"username":"{username}","is_admin":{is_admin}}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建号应 201");
    let user_token = json_body(resp).await["token"]
        .as_str()
        .expect("建号响应应含 token")
        .to_string();
    let client_id = register_client(app, None, &[REDIRECT_URI]).await;
    let code = approve_code(app, &format!("lingtai_auth={user_token}"), &client_id, None).await;
    let resp = token_exchange_raw(
        app,
        None,
        &code,
        VERIFIER,
        &client_id,
        REDIRECT_URI,
        "authorization_code",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "token 交换应 200");
    let refresh = json_body(resp).await["refresh_token"]
        .as_str()
        .expect("authorization_code 200 应含 refresh_token")
        .to_string();
    (client_id, refresh)
}

/// 超管管理面调用（bootstrap token；body 非空带 JSON 头）→ 状态码。
async fn admin_status(app: &axum::Router, method: &str, uri: &str, body: &str) -> StatusCode {
    let mut headers = vec![("authorization".to_string(), format!("Bearer {ADMIN_TOKEN}"))];
    if !body.is_empty() {
        headers.push(("content-type".to_string(), "application/json".to_string()));
    }
    req(app, method, uri, &headers, body).await.status()
}

/// 断言 refresh grant 被拒：400 + `invalid_grant`。
async fn assert_refresh_denied(app: &axum::Router, refresh: &str, client_id: &str) {
    let resp = refresh_exchange_raw(app, refresh, client_id, "refresh_token").await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "被撤销账号的 refresh 应 400"
    );
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("invalid_grant")
    );
}

/// 账号软禁用后 refresh 被拒：授权时账号在位（refresh 记录已落 kv）→
/// 超管 `POST /api/users/{u}/disable` → 同一 refresh 换发 400
/// `invalid_grant`；**拒绝即焚毁**——重新 enable 后同一 refresh 不复活。
#[tokio::test]
async fn refresh_denied_for_disabled_account() {
    let fxt = oauth_fixture();
    let (client_id, refresh) = user_refresh_grant(&fxt.app, "bob", false).await;
    let status = admin_status(&fxt.app, "POST", "/api/users/bob/disable", "").await;
    assert_eq!(status, StatusCode::OK, "禁用应 200");
    assert_refresh_denied(&fxt.app, &refresh, &client_id).await;

    let status = admin_status(&fxt.app, "POST", "/api/users/bob/enable", "").await;
    assert_eq!(status, StatusCode::OK, "启用应 200");
    assert_refresh_denied(&fxt.app, &refresh, &client_id).await;
}

/// 账号物理删除后 refresh 被拒：`DELETE /api/users/{u}` → 同一 refresh
/// 换发 400 `invalid_grant`。
#[tokio::test]
async fn refresh_denied_for_deleted_account() {
    let fxt = oauth_fixture();
    let (client_id, refresh) = user_refresh_grant(&fxt.app, "carol", false).await;
    let status = admin_status(&fxt.app, "DELETE", "/api/users/carol", "").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "删除应 204");
    assert_refresh_denied(&fxt.app, &refresh, &client_id).await;
}

/// 刷新出的 JWT 超管位跟随账号**现态**，不沿用授权时的快照：超管行
/// 被降级后刷新 → 200 且 `super=false`；普通行授权后被提为超管 →
/// 刷新出的 JWT `super=true`。
#[tokio::test]
async fn refresh_follows_current_admin_role() {
    let fxt = oauth_fixture();
    // 两个超管行（末超管锁死：降级需存在其他超管行）
    let (_root_client, _root_refresh) = user_refresh_grant(&fxt.app, "root", true).await;
    let (client_id, refresh) = user_refresh_grant(&fxt.app, "carol", true).await;
    let status = admin_status(
        &fxt.app,
        "PATCH",
        "/api/users/carol",
        r#"{"is_admin":false}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "降级应 200");
    let resp = refresh_exchange_raw(&fxt.app, &refresh, &client_id, "refresh_token").await;
    assert_eq!(resp.status(), StatusCode::OK, "降级账号照常可刷新");
    let access = json_body(resp).await["access_token"]
        .as_str()
        .expect("应含 access_token")
        .to_string();
    assert_eq!(
        jwt_claims(&access)["super"],
        serde_json::json!(false),
        "降级后刷新出的 JWT 不得再带超管位"
    );

    let (client_id, refresh) = user_refresh_grant(&fxt.app, "dave", false).await;
    let status = admin_status(&fxt.app, "PATCH", "/api/users/dave", r#"{"is_admin":true}"#).await;
    assert_eq!(status, StatusCode::OK, "升级应 200");
    let resp = refresh_exchange_raw(&fxt.app, &refresh, &client_id, "refresh_token").await;
    assert_eq!(resp.status(), StatusCode::OK, "升级账号照常可刷新");
    let access = json_body(resp).await["access_token"]
        .as_str()
        .expect("应含 access_token")
        .to_string();
    assert_eq!(
        jwt_claims(&access)["super"],
        serde_json::json!(true),
        "升级后刷新出的 JWT 带超管位"
    );
}

/// 账号回查读库失败 **fail-closed**：users 表不可读（裸连把表改名
/// 模拟存储故障——DROP 会撞外键）→ refresh 500 `server_error`（不放
/// 行）；refresh 记录不焚毁（瞬时故障不销毁客户端凭证，恢复后可重试）。
#[tokio::test]
async fn refresh_fail_closed_when_account_lookup_fails() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, true);
    let (client_id, refresh) = user_refresh_grant(&app, "bob", false).await;
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    conn.execute_batch("ALTER TABLE users RENAME TO users_unreadable")
        .unwrap();

    let resp = refresh_exchange_raw(&app, &refresh, &client_id, "refresh_token").await;
    assert_eq!(
        resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "账号回查失败不得放行"
    );
    assert_eq!(
        json_body(resp).await["error"],
        serde_json::json!("server_error")
    );
    let kept = lt
        .store
        .get_dream_state(&refresh_kv_key(&refresh))
        .await
        .unwrap();
    assert!(kept.is_some(), "读失败不焚毁 refresh 记录");
}

/// refresh 记录落库不含 token 明文：kv 键是 `oauth:refresh:<sha256(token)>`
/// ——库转储或备份泄露拿不到可用的长期凭证（与 users 表静态 token 的
/// sha256 存储同口径）；刷新照常可用。
#[tokio::test]
async fn refresh_record_stored_under_hashed_key() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, true);
    let (client_id, _access, refresh) = admin_tokens(&app).await;

    let plain = lt
        .store
        .get_dream_state(&format!("oauth:refresh:{refresh}"))
        .await
        .unwrap();
    assert!(plain.is_none(), "kv 不得以 token 明文为键");
    let rows = lt
        .store
        .list_dream_state_prefix("oauth:refresh:")
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "应恰有一条 refresh 记录");
    assert_eq!(rows[0].0, refresh_kv_key(&refresh), "键 = sha256(token)");
    assert!(
        !rows[0].0.contains(&refresh) && !rows[0].1.contains(&refresh),
        "键值里都不得出现 token 明文"
    );

    let resp = refresh_exchange_raw(&app, &refresh, &client_id, "refresh_token").await;
    assert_eq!(resp.status(), StatusCode::OK, "哈希键下刷新照常可用");
}

/// 升级兼容：refresh 记录改按 token 的 SHA-256 存键之前签发的记录还在旧键
/// （`oauth:refresh:<token>`）下——两种键都是 64 位 hex 后缀，形状上分不出，
/// 只能查不到现行键时再查旧键。旧记录照常刷新：轮换时旧键被取走，新记录
/// 落在哈希键下，旧 token 不再可用。
#[tokio::test]
async fn refresh_record_kept_under_legacy_plaintext_key_still_rotates() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, true);
    let (client_id, _access, refresh) = admin_tokens(&app).await;

    // 模拟升级：把记录挪回旧键
    let value = lt
        .store
        .take_dream_state(&refresh_kv_key(&refresh))
        .await
        .unwrap()
        .expect("授权后应有 refresh 记录");
    let legacy = format!("oauth:refresh:{refresh}");
    lt.store.set_dream_state(&legacy, &value).await.unwrap();

    let resp = refresh_exchange_raw(&app, &refresh, &client_id, "refresh_token").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "升级前签发的 refresh 照常可用"
    );
    let next = json_body(resp).await["refresh_token"]
        .as_str()
        .unwrap()
        .to_string();

    assert!(
        lt.store.get_dream_state(&legacy).await.unwrap().is_none(),
        "旧键随轮换取走"
    );
    assert!(
        lt.store
            .get_dream_state(&refresh_kv_key(&next))
            .await
            .unwrap()
            .is_some(),
        "新记录落在哈希键下"
    );
    let resp = refresh_exchange_raw(&app, &refresh, &client_id, "refresh_token").await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "旧 token 不再可用");
}

/// 旧键下的记录同样受账号撤销约束：账号被禁用后 refresh 被拒，**旧键上的
/// 记录一并焚毁**——明文键不会因为「焚毁只删哈希键」而留在库里。
#[tokio::test]
async fn legacy_plaintext_refresh_record_is_burned_when_account_disabled() {
    let dir = DataDir::new();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let (app, _) = build_app(&lt, true);
    let (client_id, refresh) = user_refresh_grant(&app, "dave", false).await;
    let value = lt
        .store
        .take_dream_state(&refresh_kv_key(&refresh))
        .await
        .unwrap()
        .expect("授权后应有 refresh 记录");
    let legacy = format!("oauth:refresh:{refresh}");
    lt.store.set_dream_state(&legacy, &value).await.unwrap();

    let status = admin_status(&app, "POST", "/api/users/dave/disable", "").await;
    assert_eq!(status, StatusCode::OK, "禁用应 200");
    assert_refresh_denied(&app, &refresh, &client_id).await;
    assert!(
        lt.store.get_dream_state(&legacy).await.unwrap().is_none(),
        "旧键上的记录被焚毁"
    );
}

/// 同一枚 refresh 被并发使用时只有一个请求换发成功（rotate-on-use 的
/// 「旧值即删」在并发下也成立）：其余全部 `invalid_grant`，赢家的新
/// refresh 可续刷。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refresh_rotation_single_winner_under_concurrent_use() {
    let fxt = oauth_fixture();
    let (client_id, _access, refresh) = admin_tokens(&fxt.app).await;

    const N: usize = 8;
    let mut handles = Vec::new();
    for _ in 0..N {
        let app = fxt.app.clone();
        let refresh = refresh.clone();
        let client_id = client_id.clone();
        handles.push(tokio::spawn(async move {
            let resp = refresh_exchange_raw(&app, &refresh, &client_id, "refresh_token").await;
            (resp.status(), json_body(resp).await)
        }));
    }
    let mut winners = Vec::new();
    for h in handles {
        let (status, v) = h.await.unwrap();
        if status == StatusCode::OK {
            winners.push(
                v["refresh_token"]
                    .as_str()
                    .expect("赢家响应应含新 refresh_token")
                    .to_string(),
            );
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST, "输家应 400：{v}");
            assert_eq!(v["error"], serde_json::json!("invalid_grant"));
        }
    }
    assert_eq!(winners.len(), 1, "同一 refresh 并发使用只能有一个赢家");

    let resp = refresh_exchange_raw(&fxt.app, &winners[0], &client_id, "refresh_token").await;
    assert_eq!(resp.status(), StatusCode::OK, "赢家的新 refresh 可续刷");
}
