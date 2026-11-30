//! M73（MCP OAuth，T-9）：内置轻量 AS——JWT 原语层 + `[auth.oauth]`
//! 配置段（Task 1）与 AS 端点组（Task 2）。
//!
//! M73 定位（spec：docs/specs/2026-11-28-lingtai-m73-mcp-oauth-design.md）：
//! 内置轻量 AS（R-M73-1——`/.well-known/oauth-authorization-server` 等端点
//! 组）+ 授权码 + PKCE S256 强制（R-M73-2），token 签发走 JWT HS256
//! （R-M73-4），`/mcp` 面经 auth_mw 识别 `Bearer <JWT>` 第五通道。
//!
//! Task 2 交付：[`OAuthState`] 运行态（配置快照 + 身份表 + 授权码
//! 内存态 + 测试时钟注入）与四端点——well-known×2（AS/RS 元数据
//! 发现）、`/oauth/register`（public client 动态注册，kv 持久
//! R-M73-3）、`/oauth/authorize`（GET 同意页 / POST 发码，校验序 +
//! 登录态自判）。`[auth.oauth]` 缺席 = 全部新面不挂载（零漂移
//! R-M73-7）。Task 3 交付：`/oauth/token` 授权码 + PKCE 换 JWT
//! （[`token`]，本文件）与 auth_mw Bearer JWT 第五通道（auth.rs 消费
//! [`verify_jwt`]）。
//!
//! M81（refresh_token，R-M73-8 递延项）：token 端点第二 grant 分支
//! `refresh_token`（RFC 6749 §6）——签发面 authorization_code 200 加
//! `refresh_token` 键（32 字节 hex，kv `oauth:refresh:{token}` 持久
//! `{sub, is_super, client_id, resource, exp}`，TTL 30 天固定）；刷新
//! rotate-on-use（旧删新发防重放）；client 绑定校验。60min access 过期
//! 后 MCP client 免重走浏览器授权。
//!
//! 手写纪律（R-M8-2「手写不引依赖」/ R-M64-6 同源）：base64url（RFC
//! 4648 §5 无 padding）与 JWT 签发/验签手写；HMAC 复用
//! [`crate::webhook_sched::hmac_sha256`] 字节核心（单一构造权威）——
//! 零新依赖。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Json;
use axum::extract::rejection::{FormRejection, JsonRejection, QueryRejection};
use axum::extract::{Form, OriginalUri, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use lingtai_core::Lingtai;
use serde::Deserialize;

// ---- base64url（RFC 4648 §5：字母表 A-Za-z0-9-_，无 padding） ----

/// base64url 字母表（标准 base64 的 62/63 位换 `+`/`/` 为 `-`/`_`，
/// URL 安全字符集——JWT 三段式经查询串/头部传递的形态前提）。
const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url 编码（无 padding）：3 字节 → 4 字符组；尾部残组 2 字节 →
/// 3 字符、1 字节 → 2 字符（残组低位补零位后截断，不补 `=`）。
/// JWT 签发消费（sign_jwt 内联调用）；authorize 的 PKCE challenge
/// 字符集校验走解码侧 [`b64url_decode`]；token 端点的 PKCE 重算比对
/// （sha256 摘要 → 编码 → 恒时比较）同源消费。
pub(crate) fn b64url_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        // 残组不足 3 字节按零拼成 24 bit 组，多余的低 6bit 组不输出
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        out.push(B64URL_ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(B64URL_ALPHABET[(n >> 12) as usize & 63] as char);
        match chunk.len() {
            3 => {
                out.push(B64URL_ALPHABET[(n >> 6) as usize & 63] as char);
                out.push(B64URL_ALPHABET[n as usize & 63] as char);
            }
            // 2 字节 → 3 字符（第四 6bit 组是补零产物，丢弃）
            2 => out.push(B64URL_ALPHABET[(n >> 6) as usize & 63] as char),
            // 1 字节 → 2 字符（第三/四组丢弃）
            _ => {}
        }
    }
    out
}

/// base64url 解码（逆运算，fail-closed）：非法字符（含标准 base64 的
/// `+`/`/` 与 padding `=`，及任何字母表外字符）→ `None`；长度残 1 字符
/// （%4==1，不可能来自任何字节组编码）→ `None`。残组的低位填充位
/// （非 canonical 输入）不校验——只守字符集与长度两道硬界。
/// Task 2 起生产消费：authorize 的 code_challenge 字符集校验
/// （[`valid_challenge`]）经此拒字母表外输入。
pub(crate) fn b64url_decode(s: &str) -> Option<Vec<u8>> {
    // %4==1 无合法来源：3 字节→4 字符、2→3、1→2、0→0，残数只可能是
    // 0/2/3
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4 + 2);
    // 6bit 流式拼装：攒满 8bit 出一字节，尾部不足 8bit 的填充位丢弃
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &c in s.as_bytes() {
        let v = match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'-' => 62,
            b'_' => 63,
            // 字母表外（含 + / =）即拒
            _ => return None,
        };
        buffer = (buffer << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

// ---- JWT HS256 签发/验签（R-M73-4；JWS RFC 7515 §4.1.1 三段式紧凑形态） ----

/// 签发 JWT（HS256）：header 固定 `{"alg":"HS256","typ":"JWT"}`（键序
/// 固定 alg,typ——本工作区 serde_json 未启 `preserve_order`，Map 按
/// 字典序序列化，`"alg" < "typ"` 恰与固定序一致；验签对 wire 字节重算
/// MAC 不重序列化，claims 键序不影响正确性）。输出 =
/// `b64url(header_json) + "." + b64url(claims_json) + "." +
/// b64url(hmac_sha256(key, signing_input))`，其中 signing_input =
/// `header_b64 + "." + claims_b64` 的 UTF-8 字节（JWS 签名输入是前两段
/// 的 wire 形态，非解码重组）。生产消费：[`token`] 端点签发。
pub(crate) fn sign_jwt(claims: &serde_json::Value, key: &[u8]) -> String {
    let header = serde_json::json!({"alg": "HS256", "typ": "JWT"});
    // Value 序列化不会失败（无非法 UTF-8/非字符串键面），unwrap 直取
    let header_json = serde_json::to_string(&header).expect("header 序列化不会失败");
    let claims_json = serde_json::to_string(claims).expect("claims 序列化不会失败");
    let header_b64 = b64url_encode(header_json.as_bytes());
    let claims_b64 = b64url_encode(claims_json.as_bytes());
    let sig =
        crate::webhook_sched::hmac_sha256(key, format!("{header_b64}.{claims_b64}").as_bytes());
    format!("{header_b64}.{claims_b64}.{}", b64url_encode(&sig))
}

/// 验签 JWT（HS256，fail-closed 逐步收紧）：
/// 1. `split('.')` 恰三段，否则 `None`；
/// 2. 各段 b64url 解码 + header/claims UTF-8 解 JSON（任一失败 → `None`）；
/// 3. header.alg == "HS256" 否则 `None`——**算法白名单**（防 `none`/
///    算法混淆攻击：验签方绝不接受 header 自述的其它算法）；
/// 4. 对 wire 字节重算 HMAC，与签名段恒时比较（复用
///    [`crate::auth::constant_time_eq`]——长度差折叠进累加器 + 逐字节
///    XOR 累积，无提前退出；长度非秘密可先行短路，本实现直接交折叠）；
/// 5. claims.exp（u64）> now_secs 否则 `None`（严格大于，等于即过期）；
///    exp 缺失/非 u64 → `None`（fail-closed：无期限的 token 不放行）；
/// 6. 全过 → `Some(claims)`。
///
/// 生产消费：auth_mw 第五通道（auth.rs，Bearer 三段 heuristic 命中后
/// 验签注入身份）。
pub(crate) fn verify_jwt(token: &str, key: &[u8], now_secs: u64) -> Option<serde_json::Value> {
    // 1. 恰三段
    let mut parts = token.split('.');
    let header_b64 = parts.next()?;
    let claims_b64 = parts.next()?;
    let sig_b64 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    // 2. 解码 + 解 JSON（from_slice 内含 UTF-8 校验）
    let header: serde_json::Value = serde_json::from_slice(&b64url_decode(header_b64)?).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&b64url_decode(claims_b64)?).ok()?;
    let sig = b64url_decode(sig_b64)?;
    // 3. 算法白名单
    if header.get("alg")?.as_str()? != "HS256" {
        return None;
    }
    // 4. 恒时 MAC 比较（signing_input 用 token 的 wire 段原样，不重组）
    let signing_input = format!("{header_b64}.{claims_b64}");
    let expect = crate::webhook_sched::hmac_sha256(key, signing_input.as_bytes());
    if !crate::auth::constant_time_eq(&sig, &expect) {
        return None;
    }
    // 5. exp 严格大于当前时刻（缺失/非 u64 fail-closed）
    let exp = claims.get("exp")?.as_u64()?;
    if exp <= now_secs {
        return None;
    }
    // 6. 全过
    Some(claims)
}

// ---- OAuth 运行态 + AS 端点组（M73 Task 2） ----

/// OAuth 运行态（M73 T2）：配置快照 + 身份表（authorize 判登录态）+
/// 授权码内存态 + 测试时钟注入。client 注册持久在 dream_state kv
/// （`oauth:client:{id}` → JSON），不走内存缓存（注册频度极低，简单优先）。
///
/// 挂 [`crate::AppState::oauth`]（`Option<Arc<..>>`——None = `[auth.oauth]`
/// 缺席，新面零漂移 R-M73-7）；端点组装在 `build_router_with_identities`
/// 按在场性并入。
pub struct OAuthState {
    pub cfg: OAuthCfg,
    /// 身份表共享（authorize 判登录态与 auth_mw 挂载实例等价——
    /// `AuthIdentities` 浅 Clone 共享 `Arc<Lingtai>` 与 bootstrap 表）。
    pub identities: Arc<crate::auth::AuthIdentities>,
    /// 授权码：一次性拿即删 + 60s TTL（HashMap 单锁内 remove-then-check，
    /// spec §5；消费面 = Task 3 [`token`] 端点）。
    pub codes: Mutex<HashMap<String, PendingCode>>,
    /// 测试时钟注入（0 = 系统时钟；沿 M69 tick 注入精神）。
    pub now: Arc<AtomicU64>,
}

/// 授权码挂账（spec §5：一次性短凭证）。
pub struct PendingCode {
    pub client_id: String,
    pub redirect_uri: String,
    /// S256 code_challenge（`b64url(sha256(verifier))`——Task 3 token
    /// 端点对 verifier 重算比对）。
    pub challenge: String,
    /// 授权者用户名（sub claim 源）。
    pub sub: String,
    /// 授权者身份级别（super claim 源，R-M73-4：JWT 跟随授权者——超管
    /// 授权的 client 得超管 JWT，普通用户授权得普通 JWT）。
    pub is_super: bool,
    /// resource indicator（RFC 8707，authorize 表单透传——同意页隐藏域
    /// 回传）：aud claim 源（R-M73-4「aud=resource 或 lingtai-mcp」）。
    /// 空串归一 None（authorize 入表侧收口——aud 永不落空串）。
    pub resource: Option<String>,
    /// 过期时刻（now + 60，epoch 秒）。
    pub exp: u64,
}

/// 授权码 TTL（秒）：60——浏览器跳转往返的宽裕窗口，短凭证面收窄。
const CODE_TTL_SECS: u64 = 60;

impl OAuthState {
    /// 构造（`run()` 装配与测试注入同源）：时钟注入 0 = 系统时钟。
    pub fn new(cfg: OAuthCfg, identities: Arc<crate::auth::AuthIdentities>) -> Self {
        Self {
            cfg,
            identities,
            codes: Mutex::new(HashMap::new()),
            now: Arc::new(AtomicU64::new(0)),
        }
    }

    /// 当前时刻（epoch 秒）：注入时钟非 0 值优先（测试确定性），0 =
    /// 系统时钟。
    pub(crate) fn now_secs(&self) -> u64 {
        match self.now.load(Ordering::Relaxed) {
            0 => std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("系统时钟早于 UNIX_EPOCH（不应发生）")
                .as_secs(),
            n => n,
        }
    }
}

/// client 注册记录（kv `oauth:client:{id}` 的 JSON 值形态）。
#[derive(serde::Serialize, serde::Deserialize)]
struct ClientRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
}

/// client 注册 kv 键。
fn client_key(id: &str) -> String {
    format!("oauth:client:{id}")
}

/// 读取 client 注册（kv 持久，无内存缓存——注册频度极低）。坏值
/// （JSON 解析失败）按未注册处理（fail-closed，沿 webhook 退避键先例：
/// 键缺席/值损坏同不放大行为）。
async fn load_client(lt: &Arc<Lingtai>, id: &str) -> anyhow::Result<Option<ClientRecord>> {
    Ok(lt
        .store
        .get_dream_state(&client_key(id))
        .await?
        .and_then(|v| serde_json::from_str(&v).ok()))
}

// ---- M81 refresh_token：kv 持久记录（R-M81-1/2） ----

/// refresh token TTL（秒）：**30 天固定**（R-M81-1——v1 不加配置键：
/// config.example.toml 零生效铁则 + 单值不值得配置面；可配 TTL 递延
/// R-M81-5）。refresh 是长期凭证须跨重启，与授权码的 60s 内存态裁定
/// 相反——kv 持久 + 30d 窗口。
const REFRESH_TTL_SECS: u64 = 30 * 24 * 3600;

/// refresh token 持久记录（kv `oauth:refresh:{token}` 的 JSON 值形态，
/// R-M81-1：`{sub, is_super, client_id, resource, exp}`——刷新时按此
/// 重签同身份 access 并校验 client 绑定；resource 记入沿用（刷新请求
/// 不带 resource——绑定不变，R-M81-3）。
#[derive(serde::Serialize, serde::Deserialize)]
struct RefreshRecord {
    sub: String,
    is_super: bool,
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    exp: u64,
}

/// refresh token kv 键。
fn refresh_key(token: &str) -> String {
    format!("oauth:refresh:{token}")
}

/// issuer 从请求 Host 头推导 `http://{host}`（Host 缺失/非法 →
/// `http://lingtai` 字面量——测试确定性；Host 含端口原样保留）。
///
/// 形态裁定 http 而非 https：自托管内网部署主流形态是反代终结 TLS、
/// 后端明文——从 Host 推不出真实 scheme，统一 http 字面量让 client
/// 侧按自身发现链路处理（issuer 的消费面是端点发现，非传输安全）。
fn issuer_from_headers(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| !h.is_empty())
        .unwrap_or("lingtai");
    format!("http://{host}")
}

/// `GET /.well-known/oauth-authorization-server`：AS 元数据（MCP
/// Authorization 规范的发现锚，R-M73-1 七键）。
pub(crate) async fn well_known_as(
    State(st): State<Arc<crate::AppState>>,
    headers: HeaderMap,
) -> Response {
    if st.oauth.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let issuer = issuer_from_headers(&headers);
    Json(serde_json::json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "token_endpoint": format!("{issuer}/oauth/token"),
        "registration_endpoint": format!("{issuer}/oauth/register"),
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "code_challenge_methods": ["S256"],
    }))
    .into_response()
}

/// `GET /.well-known/oauth-protected-resource`：RS 元数据（authorization_
/// servers 单元素自指——MCP client 无凭证撞 `/mcp` 401 时的发现锚，
/// Task 3 中间件响应头消费）。
pub(crate) async fn well_known_rs(
    State(st): State<Arc<crate::AppState>>,
    headers: HeaderMap,
) -> Response {
    if st.oauth.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(serde_json::json!({
        "authorization_servers": [issuer_from_headers(&headers)],
    }))
    .into_response()
}

/// `POST /oauth/register` 请求体。
#[derive(Deserialize)]
pub(crate) struct RegisterRequest {
    #[serde(default)]
    client_name: Option<String>,
    #[serde(default)]
    redirect_uris: Vec<String>,
}

/// redirect_uri 注册校验（开放重定向防线的注册侧半边——授权侧是
/// 精确字符串匹配）：绝对 http(s) URL 且 host 非空——涵盖 MCP client
/// 本地回环回调（`http://127.0.0.1:*` / `http://[::1]:*` /
/// `http://localhost:*`，公开客户端 PKCE 护持的标准形态）与远程托管
/// 形态（`https://…`）；拒绝相对路径、其它 scheme、空白/反斜杠与
/// fragment（RFC 6749 §3.1.2 禁 fragment——追加 query 参数会断裂）。
fn valid_redirect_uri(uri: &str) -> bool {
    let Some(rest) = uri
        .strip_prefix("https://")
        .or_else(|| uri.strip_prefix("http://"))
    else {
        return false;
    };
    if uri
        .chars()
        .any(|c| c.is_whitespace() || c == '\\' || c == '#')
    {
        return false;
    }
    // authority（首个 / ? # 前）非空且含 host（IPv6 方括号字面量或
    // 冒号前的 host 段）
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    if let Some(inner) = authority.strip_prefix('[') {
        return inner.split(']').next().is_some_and(|h| !h.is_empty());
    }
    match authority.rsplit_once(':') {
        Some((host, _port)) => !host.is_empty(),
        None => true,
    }
}

/// `POST /oauth/register`：public client 动态注册（R-M73-3——RFC 7591
/// 简化形态，无 client_secret：MCP client 皆公开客户端，PKCE 护持）。
/// 201 回 `{client_id, client_name?, redirect_uris}`；注册落 kv（跨重启
/// 持久）；畸形 body / 空 uris / 非法 uri → 400 中文错误 JSON。
pub(crate) async fn register(
    State(st): State<Arc<crate::AppState>>,
    body: Result<Json<RegisterRequest>, JsonRejection>,
) -> Response {
    if st.oauth.is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(Json(req)) = body else {
        return oauth_error(StatusCode::BAD_REQUEST, "请求体不是合法的注册 JSON");
    };
    if req.redirect_uris.is_empty() {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "redirect_uris 不能为空（至少注册一条回调）",
        );
    }
    for uri in &req.redirect_uris {
        if !valid_redirect_uri(uri) {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                &format!("redirect_uri 非法（须绝对 http(s) URL，含 host、无 fragment）：{uri}"),
            );
        }
    }
    // client_name：空白归一为 None（kv 与响应一致省键；同意页回退
    // client_id 前 8 字符展示）
    let client_name = req.client_name.filter(|s| !s.trim().is_empty());
    // client_id：26 字符小写 ULID（沿 webhook 投递 ULID 精神——全局
    // 唯一且 URL 安全）
    let client_id = ulid::Ulid::new().to_string().to_lowercase();
    let rec = ClientRecord {
        client_name: client_name.clone(),
        redirect_uris: req.redirect_uris.clone(),
    };
    let value = serde_json::to_string(&rec).expect("ClientRecord 序列化不会失败");
    if let Err(e) = st
        .lt
        .store
        .set_dream_state(&client_key(&client_id), &value)
        .await
    {
        tracing::error!(error = %e, client_id = %client_id, "oauth client 注册落 kv 失败");
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "注册持久化失败（存储暂不可用）",
        );
    }
    let mut resp = serde_json::json!({
        "client_id": client_id,
        "redirect_uris": req.redirect_uris,
    });
    if let Some(name) = client_name {
        resp["client_name"] = serde_json::json!(name);
    }
    (StatusCode::CREATED, Json(resp)).into_response()
}

/// authorize 请求参数（GET 查询 / POST 表单同一形态——POST 重跑 GET
/// 全部校验防篡改；`decision` 仅 POST 表单携带，GET 查询恒 None）。
#[derive(Deserialize, Default, Clone)]
pub(crate) struct AuthorizeRequest {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    code_challenge: Option<String>,
    #[serde(default)]
    code_challenge_method: Option<String>,
    #[serde(default)]
    state: Option<String>,
    /// resource indicator（RFC 8707）——可选透传，同意页展示 + 隐藏域
    /// 回传（aud claim 的候选源，Task 3 消费）。
    #[serde(default)]
    resource: Option<String>,
    #[serde(default)]
    decision: Option<String>,
}

/// code_challenge 校验：43-128 字符（RFC 7636 §4.2 的 verifier 长度域
/// ——S256 challenge 恒 43，上界沿用协议域）且全部为 base64url 字符
/// （经 [`b64url_decode`] 拒字母表外与残 1 字符形态——fail-closed）。
fn valid_challenge(s: &str) -> bool {
    (43..=128).contains(&s.len()) && b64url_decode(s).is_some()
}

/// AS 错误响应（400/500 族统一 JSON `{"error": 中文文案}`——与 REST
/// 错误面同形）。
fn oauth_error(status: StatusCode, msg: &str) -> Response {
    (status, Json(serde_json::json!({ "error": msg }))).into_response()
}

/// authorize 校验序（brief 契约；全 400 中文错误 JSON）：
/// 1. client_id 未知（kv 查无）；
/// 2. redirect_uri 不在白名单（**精确字符串匹配**——开放重定向防线）；
/// 3. response_type ≠ "code"；
/// 4. code_challenge_method ≠ "S256"（plain 拒，R-M73-2）；
/// 5. code_challenge 缺失或非 43-128 base64url 字符。
///
/// 通过 → `Ok(client_name)`（同意页展示用）。
async fn validate_authorize(
    lt: &Arc<Lingtai>,
    p: &AuthorizeRequest,
) -> Result<Option<String>, Response> {
    let rec = match load_client(lt, &p.client_id).await {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            return Err(oauth_error(
                StatusCode::BAD_REQUEST,
                "client_id 未知或未注册",
            ));
        }
        Err(e) => {
            tracing::error!(error = %e, "oauth client kv 读取失败");
            return Err(oauth_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "存储访问失败，请稍后重试",
            ));
        }
    };
    if !rec.redirect_uris.iter().any(|u| u == &p.redirect_uri) {
        return Err(oauth_error(
            StatusCode::BAD_REQUEST,
            "redirect_uri 未在客户端注册白名单内",
        ));
    }
    if p.response_type != "code" {
        return Err(oauth_error(
            StatusCode::BAD_REQUEST,
            "response_type 仅支持 code",
        ));
    }
    if p.code_challenge_method.as_deref() != Some("S256") {
        return Err(oauth_error(
            StatusCode::BAD_REQUEST,
            "code_challenge_method 仅支持 S256（plain 被拒）",
        ));
    }
    match p.code_challenge.as_deref() {
        Some(c) if valid_challenge(c) => {}
        _ => {
            return Err(oauth_error(
                StatusCode::BAD_REQUEST,
                "code_challenge 缺失或非 43-128 base64url 字符",
            ));
        }
    }
    Ok(rec.client_name)
}

/// authorize 判登录态（handler 自判——中间件对端点公开放行）：cookie
/// 三通道同源提取 → 身份表 resolve。未登录是 302 `/login?next=` 的
/// 设计行为（不是 401）。
async fn resolve_login(oa: &OAuthState, headers: &HeaderMap) -> Option<crate::auth::AuthContext> {
    oa.identities
        .resolve(crate::auth::cookie_token(headers))
        .await
}

/// 表单键值序列化（percent-编码——`next` 跳回与表单隐藏域两用）。
fn form_pair(key: &str, value: &str) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    ser.append_pair(key, value);
    ser.finish()
}

/// authorize 全参数重建查询串（POST 匿名跳回 login 的 next 目标——
/// GET 用原始 URI 原样，POST 从表单域重建）。
fn rebuild_authorize_query(p: &AuthorizeRequest) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    ser.append_pair("client_id", &p.client_id);
    ser.append_pair("redirect_uri", &p.redirect_uri);
    ser.append_pair("response_type", &p.response_type);
    if let Some(v) = &p.code_challenge {
        ser.append_pair("code_challenge", v);
    }
    if let Some(v) = &p.code_challenge_method {
        ser.append_pair("code_challenge_method", v);
    }
    if let Some(v) = &p.state {
        ser.append_pair("state", v);
    }
    if let Some(v) = &p.resource {
        ser.append_pair("resource", v);
    }
    ser.finish()
}

/// 同意页展示名：client_name 或 client_id 前 8 字符。
fn client_display(client_name: Option<&str>, client_id: &str) -> String {
    client_name
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| client_id.chars().take(8).collect())
}

/// 同意页正文（零 JS，沿 login_form_body 模板风格）：client 名 + 请求
/// 资源 + 授权范围说明 + 超管警示横幅（ctx.is_super 时）+ 表单 POST 回
/// `/oauth/authorize`（hidden 域回传全部校验过的参数 + decision 两枚
/// submit 按钮）。
fn consent_body(client_name: Option<&str>, p: &AuthorizeRequest, is_super: bool) -> String {
    use crate::ui::html_escape;
    let banner = if is_super {
        "<p class=\"error\">注意：你的账号是管理员——同意将授予该应用管理员级权限</p>\n"
    } else {
        ""
    };
    let name = client_display(client_name, &p.client_id);
    let resource = p
        .resource
        .as_deref()
        .filter(|r| !r.is_empty())
        .unwrap_or("灵台记忆服务");
    // 隐藏域回传全部校验过的参数（防 GET 校验后表单缺参）
    let mut hidden = String::new();
    for (k, v) in [
        ("client_id", Some(p.client_id.as_str())),
        ("redirect_uri", Some(p.redirect_uri.as_str())),
        ("response_type", Some(p.response_type.as_str())),
        ("code_challenge", p.code_challenge.as_deref()),
        ("code_challenge_method", p.code_challenge_method.as_deref()),
        ("state", p.state.as_deref()),
        ("resource", p.resource.as_deref()),
    ] {
        if let Some(v) = v {
            hidden.push_str(&format!(
                "<input type=\"hidden\" name=\"{k}\" value=\"{}\">\n",
                html_escape(v)
            ));
        }
    }
    format!(
        "{banner}\
         <h1>授权 · 灵台</h1>\n\
         <p>应用 <b>{}</b> 请求访问 <b>{}</b>。</p>\n\
         <p>授权范围：读写该账号可访问的记忆（检索、写入、编辑与来源回溯）。</p>\n\
         <form class=\"edit\" method=\"post\" action=\"/oauth/authorize\">\n\
         {hidden}\
         <button type=\"submit\" name=\"decision\" value=\"approve\">同意</button>\n\
         <button type=\"submit\" name=\"decision\" value=\"deny\">拒绝</button>\n\
         </form>\n",
        html_escape(&name),
        html_escape(resource),
    )
}

/// `GET /oauth/authorize`：校验序 → 判登录态——匿名 302
/// `/login?next=<authorize 完整 URL>`（复用既有登录面，R-M73-2 三形态
/// 全通）；已登录 200 同意页。
pub(crate) async fn authorize_get(
    State(st): State<Arc<crate::AppState>>,
    uri: OriginalUri,
    headers: HeaderMap,
    query: Result<Query<AuthorizeRequest>, QueryRejection>,
) -> Response {
    let Some(oa) = st.oauth.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(Query(p)) = query else {
        return oauth_error(StatusCode::BAD_REQUEST, "authorize 查询参数解析失败");
    };
    let client_name = match validate_authorize(&st.lt, &p).await {
        Ok(name) => name,
        Err(resp) => return resp,
    };
    match resolve_login(&oa, &headers).await {
        None => {
            // 完整 URL 取原始 URI（查询串原样——next 回跳后 authorize
            // 重放同参数）
            let target = match uri.query() {
                Some(q) => format!("/oauth/authorize?{q}"),
                None => "/oauth/authorize".to_string(),
            };
            crate::auth::found_redirect(&format!("/login?{}", form_pair("next", &target)))
        }
        Some(ctx) => Html(crate::ui::page(
            "授权 · 灵台",
            &consent_body(client_name.as_deref(), &p, ctx.is_super),
        ))
        .into_response(),
    }
}

/// 授权重定向组装：`{redirect_uri}?{pairs…}&state=`（已含 query 的
/// redirect_uri 用 `&` 续接；state 缺省省略参数）。
fn redirect_with_params(uri: &str, pairs: &[(&str, &str)], state: Option<&str>) -> String {
    let mut ser = form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    if let Some(s) = state {
        ser.append_pair("state", s);
    }
    let sep = if uri.contains('?') { '&' } else { '?' };
    format!("{uri}{sep}{}", ser.finish())
}

/// `POST /oauth/authorize`（form-urlencoded）：**重跑 GET 全部校验**
/// （参数来自表单域，防篡改）+ 判登录态 → decision=deny → 302
/// `{redirect_uri}?error=access_denied&iss=&state=`；decision=approve →
/// code = ULID 入 [`OAuthState::codes`]（exp=now+60，一次性拿即删归
/// Task 3 token 端点）→ 302 `{redirect_uri}?code&iss=&state=`（iss =
/// RFC 9207 授权响应必带参数，M94-T3；两分支同源 issuer_from_headers）；
/// decision 缺失/未知 → 400（fail-closed：非用户动作不落到任何授权语义）。
pub(crate) async fn authorize_post(
    State(st): State<Arc<crate::AppState>>,
    headers: HeaderMap,
    form: Result<Form<AuthorizeRequest>, FormRejection>,
) -> Response {
    let Some(oa) = st.oauth.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(Form(p)) = form else {
        return oauth_error(StatusCode::BAD_REQUEST, "authorize 表单参数解析失败");
    };
    if let Err(resp) = validate_authorize(&st.lt, &p).await {
        return resp;
    }
    let Some(ctx) = resolve_login(&oa, &headers).await else {
        // 未登录（表单直发等形态）：与 GET 同语义跳登录——表单域重建
        // 查询串（决策未记录，重登后重新同意）
        let target = format!("/oauth/authorize?{}", rebuild_authorize_query(&p));
        return crate::auth::found_redirect(&format!("/login?{}", form_pair("next", &target)));
    };
    match p.decision.as_deref() {
        Some("deny") => {
            // RFC 9207（SEP-2468）：deny 重定向同样必带 iss（与 metadata
            // 端点 issuer 同源——Host 头推导）
            let issuer = issuer_from_headers(&headers);
            crate::auth::found_redirect(&redirect_with_params(
                &p.redirect_uri,
                &[("error", "access_denied"), ("iss", &issuer)],
                p.state.as_deref(),
            ))
        }
        Some("approve") => {
            let code = ulid::Ulid::new().to_string().to_lowercase();
            let pending = PendingCode {
                client_id: p.client_id.clone(),
                redirect_uri: p.redirect_uri.clone(),
                challenge: p
                    .code_challenge
                    .clone()
                    .expect("校验序已保证 code_challenge 在场"),
                sub: ctx.user.clone(),
                is_super: ctx.is_super,
                // resource 透传（同意页隐藏域回传值）；空串归一 None
                //（aud 源不落空串）
                resource: p
                    .resource
                    .as_deref()
                    .filter(|r| !r.is_empty())
                    .map(str::to_string),
                exp: oa.now_secs() + CODE_TTL_SECS,
            };
            // 过期清扫（终审 I-1）：入表前先清掉逻辑过期滞留的未消费码
            // ——token 端点 remove-then-check 只删被消费的码，未消费码
            // 60s 后须由此处回收，防进程生命周期内无界增长（内存 DoS 面）
            let now = oa.now_secs();
            let mut codes = oa
                .codes
                .lock()
                .expect("OAuthState.codes 锁中毒（进程内不应发生）");
            codes.retain(|_, pc| pc.exp > now);
            codes.insert(code.clone(), pending);
            // RFC 9207（SEP-2468）：授权响应必带 iss（与 metadata 端点
            // issuer 同源——Host 头推导）
            let issuer = issuer_from_headers(&headers);
            crate::auth::found_redirect(&redirect_with_params(
                &p.redirect_uri,
                &[("code", &code), ("iss", &issuer)],
                p.state.as_deref(),
            ))
        }
        _ => oauth_error(
            StatusCode::BAD_REQUEST,
            "decision 无效（须 approve 或 deny）",
        ),
    }
}

// ---- POST /oauth/token：授权码 + PKCE 换 JWT（M73 Task 3） ----

/// `POST /oauth/token` 请求参数（form-urlencoded）：authorization_code
/// 形态（RFC 6749 §4.1.3）与 refresh_token 形态（§6，M81）共用——缺键
/// 容缺省空串：空值由校验序收口（空 code 查无此码、空 verifier 重算
/// 比对自然拒、空 refresh kv 查无自然拒），不依赖表单必填位。
#[derive(Deserialize, Default)]
pub(crate) struct TokenRequest {
    #[serde(default)]
    grant_type: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    code_verifier: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    refresh_token: String,
}

/// token 端点错误响应（全 400 JSON `{"error": "<oauth 错误码>"}`）。
/// 与 [`oauth_error`] 的中文文案域刻意分离：消费方是 MCP client 程序
/// 而非浏览器用户，错误码走 RFC 6749 §5.2 标准值域
/// （`invalid_grant` / `unsupported_grant_type` / `invalid_request`）。
fn token_error(code: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": code })),
    )
        .into_response()
}

/// token 端点存储故障响应（500 `server_error`——RFC 6749 §5.2 服务端
/// 错误码值域；机器消费面同 [`token_error`] 与中文文案域分离）。M81
/// 起 refresh 落/读/删 kv 引入的故障面。
fn token_server_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "server_error" })),
    )
        .into_response()
}

/// 签发收口（两 grant 共用，M81 抽取）：签 access JWT（super 跟随
/// 授权者，R-M73-4；aud = resource 或缺省 lingtai-mcp）+ 生成 refresh
/// token（32 字节 CSPRNG → 64 hex，同 [`crate::auth::generate_user_token`]
/// 形态）落 kv（TTL 30 天固定）→ 200 响应 `{access_token, token_type,
/// expires_in, refresh_token}`（RFC 6749 §5.1；refresh_token 键 M81 起
/// additive，R-M81-4 既有断言不破）。kv 写失败 → `Err(500
/// server_error)`（fail-closed：凭证不落盘不得呈递）。
async fn issue_tokens(
    lt: &Arc<Lingtai>,
    oa: &OAuthState,
    headers: &HeaderMap,
    sub: &str,
    is_super: bool,
    client_id: &str,
    resource: Option<&str>,
) -> Result<Response, Response> {
    let now = oa.now_secs();
    let ttl = oa.cfg.token_ttl_secs;
    // aud = resource 或缺省 lingtai-mcp；jti = ULID 26 字符
    let claims = serde_json::json!({
        "iss": issuer_from_headers(headers),
        "aud": resource.unwrap_or("lingtai-mcp"),
        "sub": sub,
        "super": is_super,
        "iat": now,
        "exp": now + ttl,
        "jti": ulid::Ulid::new().to_string(),
    });
    let jwt = sign_jwt(&claims, oa.cfg.signing_key.as_bytes());
    // refresh：32 字节 CSPRNG → 64 hex（服务端生成，同 user token 形态
    // ——R-M81-1；与 user token 撞值理论不可达 2^256，不特殊处理）
    let refresh = crate::auth::generate_user_token();
    let rec = RefreshRecord {
        sub: sub.to_string(),
        is_super,
        client_id: client_id.to_string(),
        resource: resource.map(str::to_string),
        exp: now + REFRESH_TTL_SECS,
    };
    let value = serde_json::to_string(&rec).expect("RefreshRecord 序列化不会失败");
    if let Err(e) = lt
        .store
        .set_dream_state(&refresh_key(&refresh), &value)
        .await
    {
        tracing::error!(error = %e, client_id = client_id, "oauth refresh 落 kv 失败");
        return Err(token_server_error());
    }
    Ok(Json(serde_json::json!({
        "access_token": jwt,
        "token_type": "Bearer",
        "expires_in": ttl,
        "refresh_token": refresh,
    }))
    .into_response())
}

/// `POST /oauth/token`（form-urlencoded）：授权码 + PKCE 一次性消费换
/// JWT（M73 Task 3），M81 起第二 grant 分支 refresh_token（旋转换发）。
///
/// **authorization_code 分支**校验序（错误全 400 `invalid_grant`——
/// **不存在/已用/过期/参数不符/PKCE 失败同码不区分错误细节**，防探测）：
/// 1. **remove-then-check 单锁**：`codes` 锁内 `remove`（一次性拿即删
///    ——并发重放第二发自然落 None）→ None 即 `invalid_grant`；
///    Some(pc) 且 `pc.exp <= now` → `invalid_grant`（码已删，直接拒）；
/// 2. `client_id`/`redirect_uri` 与发码时绑定值精确比对（防码挪用）；
/// 3. PKCE：`b64url(sha256(code_verifier))` 与 `pc.challenge` **恒时
///    比较**（复用 [`crate::auth::constant_time_eq`]——T1 审查确认的
///    复用形态）；空 verifier 走比较自然拒；
/// 4. [`issue_tokens`] 签发（签发时记入 refresh——R-M81-1）。
///
/// **refresh_token 分支**（M81，R-M81-2/3——错误面同不区分细节防探测）：
/// 1. refresh 在场：kv `oauth:refresh:{token}` 查（空值/未知/坏值同
///    `invalid_grant`——坏值 fail-closed 沿 [`load_client`] 口径）；
/// 2. `rec.exp <= now` → `invalid_grant`（严格大于，等于即过期——与
///    [`verify_jwt`] 同界）；
/// 3. client 绑定：`rec.client_id != p.client_id` → `invalid_grant`
///    （防跨 client 盗用；resource 沿用记录值，刷新请求不带 resource）；
/// 4. rotate-on-use：旧 refresh 即删（复用自然落 kv 查无——防重放；
///    删除先于签发，fail-closed：签发失败旧凭证已焚毁，不放大重放窗）
///    → [`issue_tokens`] 发新 access+新 refresh → 200。
///
/// **aud 校验裁定（递延记录）**：[`verify_jwt`] 验签面不校 aud（T1
/// 形态保持）——本服务单 issuer 单 RS，跨 audience 攻击面不存在；aud
/// claim 签发面带上（resource 或缺省 "lingtai-mcp"）备未来多 RS 形态。
/// 多 audience 严格校验递延（届时 token 端点带 aud 白名单 + 验签比对）。
///
/// **refresh 记录清退递延**：过期未再刷的 refresh 行滞留 kv 至 30d
/// 过期后成死行（正常旋转每次删旧，累积仅限弃用会话——低频面）；
/// 撤销 API/清退与可配 TTL 同 R-M81-5 递延线。
pub(crate) async fn token(
    State(st): State<Arc<crate::AppState>>,
    headers: HeaderMap,
    form: Result<Form<TokenRequest>, FormRejection>,
) -> Response {
    let Some(oa) = st.oauth.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // 表单畸形（非 form-urlencoded 等）→ invalid_request（标准码值域）
    let Ok(Form(p)) = form else {
        return token_error("invalid_request");
    };
    // grant 白名单分派（两形态共用端点，R-M81-2）
    match p.grant_type.as_str() {
        "authorization_code" => token_authorization_code(&st, &oa, &headers, &p).await,
        "refresh_token" => token_refresh(&st, &oa, &headers, &p).await,
        _ => token_error("unsupported_grant_type"),
    }
}

/// authorization_code grant 分支（M73 Task 3 既有校验序原样，签发收口
/// 换 [`issue_tokens`]——响应多 refresh_token 键 additive）。
async fn token_authorization_code(
    st: &Arc<crate::AppState>,
    oa: &OAuthState,
    headers: &HeaderMap,
    p: &TokenRequest,
) -> Response {
    // 1. remove-then-check 单锁（一次性：锁内删除，None = 不存在/已用）
    let Some(pc) = oa
        .codes
        .lock()
        .expect("OAuthState.codes 锁中毒（进程内不应发生）")
        .remove(&p.code)
    else {
        return token_error("invalid_grant");
    };
    if pc.exp <= oa.now_secs() {
        return token_error("invalid_grant");
    }
    // 2. 发码绑定值精确比对
    if pc.client_id != p.client_id || pc.redirect_uri != p.redirect_uri {
        return token_error("invalid_grant");
    }
    // 3. PKCE S256：verifier 重算与 challenge 恒时比较（challenge 长度
    //    43-128 公开，长度差折叠进累加器不损恒时纪律）
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(p.code_verifier.as_bytes());
    if !crate::auth::constant_time_eq(b64url_encode(&digest).as_bytes(), pc.challenge.as_bytes()) {
        return token_error("invalid_grant");
    }
    // 4. 签发（client 绑定值取发码侧 pc——与请求侧已比对等价）
    match issue_tokens(
        &st.lt,
        oa,
        headers,
        &pc.sub,
        pc.is_super,
        &pc.client_id,
        pc.resource.as_deref(),
    )
    .await
    {
        Ok(resp) => resp,
        Err(resp) => resp,
    }
}

/// refresh_token grant 分支（M81，R-M81-2/3）：kv 验在场 + 未过期 +
/// client 绑定 → rotate（旧删新发）→ 200。
async fn token_refresh(
    st: &Arc<crate::AppState>,
    oa: &OAuthState,
    headers: &HeaderMap,
    p: &TokenRequest,
) -> Response {
    // 1. refresh 在场（kv 查；空值/未知/坏值同 invalid_grant 防探测）
    let rec = match st
        .lt
        .store
        .get_dream_state(&refresh_key(&p.refresh_token))
        .await
    {
        Ok(Some(v)) => match serde_json::from_str::<RefreshRecord>(&v) {
            Ok(rec) => rec,
            Err(_) => return token_error("invalid_grant"),
        },
        Ok(None) => return token_error("invalid_grant"),
        Err(e) => {
            tracing::error!(error = %e, "oauth refresh kv 读取失败");
            return token_server_error();
        }
    };
    // 2. 未过期（严格大于——与 verify_jwt 同界）
    if rec.exp <= oa.now_secs() {
        return token_error("invalid_grant");
    }
    // 3. client 绑定（R-M81-3：不匹配 400；resource 沿用记录值）
    if rec.client_id != p.client_id {
        return token_error("invalid_grant");
    }
    // 4. rotate：旧 refresh 即删（防重放）→ 发新（身份/sub/super/resource
    //    全沿用记录——刷新不改授权语义）
    if let Err(e) = st
        .lt
        .store
        .delete_dream_state(&refresh_key(&p.refresh_token))
        .await
    {
        tracing::error!(error = %e, "oauth refresh 旧值删除失败");
        return token_server_error();
    }
    match issue_tokens(
        &st.lt,
        oa,
        headers,
        &rec.sub,
        rec.is_super,
        &rec.client_id,
        rec.resource.as_deref(),
    )
    .await
    {
        Ok(resp) => resp,
        Err(resp) => resp,
    }
}

// ---- [auth.oauth] 配置段（M73 Task 1 配置面；validate_oauth 挂 effective_
// auth_identities 装配序——Task 2 接线） ----

/// `[auth.oauth]` 配置段（M73 Task 1）：内置轻量 AS 的 JWT 签发参数。
/// 全部键可缺省（沿 [`crate::LdapCfg`] 形态：`serde(default)` +
/// `deny_unknown_fields`——新键即合法键，未知键解析层即拒）；段缺席 =
/// OAuth 能力整体关闭（R-M73-7 缺省零漂移）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OAuthCfg {
    /// HS256 签名密钥（字节计；[`validate_oauth`] 强制 ≥32 字节——RFC
    /// 7518 对 HS256 的密钥强度建议下限）。
    pub signing_key: String,
    /// access token TTL 秒（缺省 3600；[`validate_oauth`] 拒 <60）。
    pub token_ttl_secs: u64,
}

impl Default for OAuthCfg {
    fn default() -> Self {
        Self {
            signing_key: String::new(),
            token_ttl_secs: 3600,
        }
    }
}

/// `[auth.oauth]` 启动校验（Task 2 起挂 `effective_auth_identities` 的
/// validate_ldap 同位）：
/// - `signing_key` 字节长 < 32 → 拒（HS256 密钥须与 SHA-256 输出等强，
///   报错附 `openssl rand -base64 48` 生成建议）；
/// - `token_ttl_secs` < 60 → **拒**（本实现选 bail 形态而非钳 ≥60：
///   「配置错误不得静默」铁则——静默钳制会让运维以为配的短 TTL 生效，
///   实际 token 却活 60 秒，排查面反被污染；与 `validate_ldap` 同族）。
pub fn validate_oauth(cfg: &OAuthCfg) -> anyhow::Result<()> {
    if cfg.signing_key.len() < 32 {
        anyhow::bail!(
            "[auth.oauth] signing_key 长度不足：HS256 密钥须 ≥32 字节\
             （当前 {} 字节）——可用 `openssl rand -base64 48` 生成后\
             填入 signing_key；请修正后重启",
            cfg.signing_key.len()
        );
    }
    if cfg.token_ttl_secs < 60 {
        anyhow::bail!(
            "[auth.oauth] token_ttl_secs 过小：须 ≥60（当前 {}）——过短\
             TTL 令客户端拿到 token 即过期；请修正后重启",
            cfg.token_ttl_secs
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4648 §5 base64url 向量：2 字节残组 → 3 字符无 padding
    /// （0xfb 0xff → `-_8`）；常规组（`fo` → `Zm8`）。
    #[test]
    fn b64url_vectors() {
        assert_eq!(b64url_encode(&[0xfb, 0xff]), "-_8");
        assert_eq!(b64url_encode(b"fo"), "Zm8");
        // 往返：0..=5 字节全覆盖（残组三分支：整组 / 1 字节残 / 2 字节残）
        for len in 0..=5usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            assert_eq!(
                b64url_decode(&b64url_encode(&data)).as_deref(),
                Some(data.as_slice()),
                "往返失败 len={len}"
            );
        }
        // 非法字符：标准 base64 的 + / 与 padding = 均不在 base64url 字母表
        assert_eq!(b64url_decode("+"), None);
        assert_eq!(b64url_decode("/"), None);
        assert_eq!(b64url_decode("="), None);
        // 长度非法：残 1 字符（%4==1）不可能来自任何字节组编码
        assert_eq!(b64url_decode("A"), None);
    }

    /// JWT HS256 签发→验签往返：三段式；同 key 验签通过且 claims 各键还原。
    #[test]
    fn jwt_roundtrip() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        let claims = serde_json::json!({
            "iss": "lingtai",
            "sub": "alice",
            "exp": now + 600,
            "super": false,
        });
        let token = sign_jwt(&claims, key);
        assert_eq!(token.split('.').count(), 3, "三段式（header.claims.sig）");
        let verified = verify_jwt(&token, key, now).expect("同 key 验签应通过");
        assert_eq!(verified["iss"], "lingtai");
        assert_eq!(verified["sub"], "alice");
        assert_eq!(verified["super"], false);
        assert_eq!(verified["exp"], now + 600);
    }

    /// A key 签 B key 验 → None（密钥不匹配）。
    #[test]
    fn jwt_wrong_key() {
        let now = 1_000_000_000u64;
        let key_a = b"0123456789abcdef0123456789abcdef";
        let key_b = b"fedcba9876543210fedcba9876543210";
        let token = sign_jwt(
            &serde_json::json!({"sub": "alice", "exp": now + 600}),
            key_a,
        );
        assert!(verify_jwt(&token, key_b, now).is_none());
    }

    /// exp 过期：exp=now-1 与 exp=now（边界——严格大于才通过，等于即拒）
    /// 均 None；exp 缺失 fail-closed 亦 None。
    #[test]
    fn jwt_expired() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        let expired = sign_jwt(&serde_json::json!({"sub": "alice", "exp": now - 1}), key);
        assert!(verify_jwt(&expired, key, now).is_none(), "exp=now-1 已过期");
        let boundary = sign_jwt(&serde_json::json!({"sub": "alice", "exp": now}), key);
        assert!(
            verify_jwt(&boundary, key, now).is_none(),
            "exp=now 边界：严格大于"
        );
        let no_exp = sign_jwt(&serde_json::json!({"sub": "alice"}), key);
        assert!(
            verify_jwt(&no_exp, key, now).is_none(),
            "exp 缺失 fail-closed"
        );
    }

    /// 篡改：签名末字符替换（仍合法 b64url 编码，走 MAC 比较失败路径）
    /// 与 claims 段替换（合法 JSON，MAC 对不上）均 None。
    /// b64url 字母表内按值异或 0x10（翻高 2 位；结果仍在字母表内——
    /// A-P↔Q-Z、a-p↔q-z、0-9 越界折返 2-9，取模内安全候选）。
    fn alphabet_flip(c: char) -> char {
        const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let idx = ALPHA
            .iter()
            .position(|&b| b as char == c)
            .expect("字母表内字符");
        ALPHA[(idx ^ 0x10) % ALPHA.len()] as char
    }

    #[test]
    fn jwt_tampered() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        let token = sign_jwt(&serde_json::json!({"sub": "alice", "exp": now + 600}), key);
        let parts: Vec<&str> = token.split('.').collect();
        // 签名末字符替换：按字母表值异或 0x10 翻转高 2 位（32 字节签名
        // 编码 43 字符时末字符仅高 2 位有效，低 4 位是丢弃的填充位——
        // 换固定字符可能解码字节不变致断言误红；翻高 2 位必改有效位）
        let sig = parts[2];
        let last = sig.as_bytes()[sig.len() - 1] as char;
        let flipped = alphabet_flip(last);
        let mut tampered_sig = sig.to_string();
        tampered_sig.pop();
        tampered_sig.push(flipped);
        let tampered = format!("{}.{}.{}", parts[0], parts[1], tampered_sig);
        assert!(
            verify_jwt(&tampered, key, now).is_none(),
            "签名末字符替换即拒"
        );
        // claims 段替换：另一合法 token 的 claims（JSON 合法可解），
        // 签名输入已变 → MAC 比较失败
        let other = sign_jwt(
            &serde_json::json!({"sub": "mallory", "exp": now + 600}),
            key,
        );
        let other_parts: Vec<&str> = other.split('.').collect();
        let franken = format!("{}.{}.{}", parts[0], other_parts[1], parts[2]);
        assert!(
            verify_jwt(&franken, key, now).is_none(),
            "claims 段替换即拒"
        );
    }

    /// 畸形输入：两段 / 四段 / 非 base64url 字符 / header alg=none
    /// （算法混淆攻击面）均 None。
    #[test]
    fn jwt_malformed() {
        let now = 1_000_000_000u64;
        let key = b"0123456789abcdef0123456789abcdef";
        assert!(verify_jwt("a.b", key, now).is_none(), "两段");
        assert!(verify_jwt("a.b.c.d", key, now).is_none(), "四段");
        assert!(
            verify_jwt("e30.e30.a+b", key, now).is_none(),
            "非 base64url 字符（+）"
        );
        // alg=none：header 声明 none + 空签名段（经典 none 攻击形态）——
        // 验签只认 HS256，算法面白名单即拒
        let none_header = b64url_encode(br#"{"alg":"none","typ":"JWT"}"#);
        let claims_b64 = b64url_encode(
            serde_json::to_string(&serde_json::json!({"sub": "alice", "exp": now + 600}))
                .unwrap()
                .as_bytes(),
        );
        let none_token = format!("{none_header}.{claims_b64}.");
        assert!(
            verify_jwt(&none_token, key, now).is_none(),
            "alg=none 算法混淆即拒"
        );
    }

    /// [`validate_oauth`]：signing_key 31 字节 → Err（含生成建议文案）；
    /// 32 字节 → Ok；token_ttl_secs 59 → Err（本实现选 bail 形态）。
    #[test]
    fn oauth_cfg_validation() {
        let mk = |key_len: usize, ttl: u64| OAuthCfg {
            signing_key: "k".repeat(key_len),
            token_ttl_secs: ttl,
        };
        let short = validate_oauth(&mk(31, 3600)).unwrap_err();
        let msg = format!("{short:#}");
        assert!(msg.contains("32"), "报错含长度下限：{msg}");
        assert!(
            msg.contains("openssl rand -base64 48"),
            "报错含生成建议：{msg}"
        );
        assert!(validate_oauth(&mk(32, 3600)).is_ok(), "32 字节下限通过");
        assert!(
            validate_oauth(&mk(32, 59)).is_err(),
            "ttl<60 拒（bail 形态）"
        );
        assert!(validate_oauth(&mk(32, 60)).is_ok(), "ttl=60 下限通过");
    }

    /// `[auth.oauth]` TOML 解析面（经 [`crate::ServeConfig`] 全量解析，
    /// 沿 lib.rs `parse_cfg`/`ldap_of` 同款口径）：合法键直解 + 缺省
    /// （ttl=3600）+ 未知键 `deny_unknown_fields` 解析层即拒（沿
    /// R-M50-I1 窄结构语义——新键即合法键，未知键仍拒）。
    #[test]
    fn oauth_cfg_parses_and_denies_unknown() {
        let cfg: crate::ServeConfig = toml::from_str(
            "[auth.oauth]\nsigning_key = \"0123456789abcdef0123456789abcdef\"\
             \ntoken_ttl_secs = 120\n",
        )
        .unwrap();
        let oauth = cfg
            .auth
            .expect("[auth] 段出现")
            .oauth
            .expect("[auth.oauth] 子段出现");
        assert_eq!(oauth.signing_key.len(), 32);
        assert_eq!(oauth.token_ttl_secs, 120);
        // 缺省：只给 signing_key → token_ttl_secs=3600
        let cfg: crate::ServeConfig =
            toml::from_str("[auth.oauth]\nsigning_key = \"0123456789abcdef0123456789abcdef\"\n")
                .unwrap();
        assert_eq!(
            cfg.auth.unwrap().oauth.unwrap().token_ttl_secs,
            3600,
            "ttl 缺省 3600"
        );
        // 未知键解析层即拒且报错指名键
        let err = toml::from_str::<crate::ServeConfig>("[auth.oauth]\nissuer_root = \"x\"\n")
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("issuer_root"), "报错指名未知键：{msg}");
    }
}
