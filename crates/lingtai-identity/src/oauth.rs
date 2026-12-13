//! 内置轻量 OAuth AS（`[auth.oauth]` 配置段）：授权码 + PKCE S256
//! 强制 + JWT HS256 签发（refresh_token 旋转）与端点组——well-known×2
//! （AS/RS 元数据发现）、`/oauth/register`（public client 动态注册，kv
//! 持久）、`/oauth/authorize`（GET 校验后登录态转静态同意页 / POST 发码
//! ——校验序 + 登录态自判）、`/oauth/token`（授权码 + PKCE 换 JWT /
//! refresh 旋转）与同意页展示信息端点（须登录，组合根挂 `/api` 下）。
//! 本 crate 只出 JSON 与重定向，不渲染 HTML。
//! `[auth.oauth]` 缺席 = 端点组整体不挂载（缺席零漂移——serve 装配面
//! 按在场性并入路由）。
//!
//! 端点组状态面 [`OAuthCtx`]（store 窄视图 + 运行态在场性）——组合根
//! 以子路由自持状态装填（本 crate 不依赖 server）。运行态 [`OAuthState`]
//! 持身份表（authorize 判登录态——与 auth_mw 挂载实例共享同一身份表，
//! resolve 行为等价）、授权码内存态（一次性拿即删 + TTL）与测试时钟注入。
//!
//! 手写纪律：base64url（RFC 4648 §5 无 padding）与 JWT 签发/验签手写
//! （不引 jsonwebtoken/hmac crate）；HMAC 字节核心复用
//! [`crate::jwt::hmac_sha256`]——与验签面、webhook 签名单一构造权威，
//! 零新依赖。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Json;
use axum::extract::rejection::{FormRejection, JsonRejection, QueryRejection};
use axum::extract::{Form, OriginalUri, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lingtai_store::Store;
use serde::Deserialize;

// base64url 解码原语在 crate::jwt（与验签面同源；authorize 的 PKCE
// challenge 字符集校验与 token 端点的编码侧消费）。
use crate::jwt::b64url_decode;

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

// ---- JWT HS256 签发（验签原语在 crate::jwt） ----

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
    let sig = crate::jwt::hmac_sha256(key, format!("{header_b64}.{claims_b64}").as_bytes());
    format!("{header_b64}.{claims_b64}.{}", b64url_encode(&sig))
}

// ---- OAuth 运行态 + AS 端点组 ----

/// OAuth 运行态：配置快照 + 身份表（authorize 判登录态）+ 授权码
/// 内存态 + 测试时钟注入。client 注册持久在 dream_state kv
/// （`oauth:client:{id}` → JSON），不走内存缓存（注册频度极低，简单优先）。
///
/// serve AppState 经适配壳持有（`Option<Arc<..>>`——None = `[auth.oauth]`
/// 缺席，端点组不挂载）；端点组按在场性并入路由。
pub struct OAuthState {
    pub cfg: OAuthCfg,
    /// 身份表共享（authorize 判登录态与 auth_mw 挂载实例等价——
    /// `AuthIdentities` 浅 Clone 共享 store 视图与 bootstrap 表）。
    pub identities: Arc<crate::identities::AuthIdentities>,
    /// 授权码：一次性拿即删 + 60s TTL（HashMap 单锁内
    /// remove-then-check；消费面 = [`token`] 端点）。
    pub codes: Mutex<HashMap<String, PendingCode>>,
    /// 测试时钟注入（0 = 系统时钟）。
    pub now: Arc<AtomicU64>,
}

/// 授权码挂账（一次性短凭证）。
pub struct PendingCode {
    pub client_id: String,
    pub redirect_uri: String,
    /// S256 code_challenge（`b64url(sha256(verifier))`——token 端点对
    /// verifier 重算比对）。
    pub challenge: String,
    /// 授权者用户名（sub claim 源）。
    pub sub: String,
    /// 授权者身份级别（super claim 源：JWT 跟随授权者——超管授权的
    /// client 得超管 JWT，普通用户授权得普通 JWT）。
    pub is_super: bool,
    /// resource indicator（RFC 8707，authorize 表单透传——同意页隐藏域
    /// 回传）：aud claim 源（aud = resource 或缺省 lingtai-mcp）。
    /// 空串归一 None（authorize 入表侧收口——aud 永不落空串）。
    pub resource: Option<String>,
    /// 过期时刻（now + 60，epoch 秒）。
    pub exp: u64,
}

/// 授权码 TTL（秒）：60——浏览器跳转往返的宽裕窗口，短凭证面收窄。
const CODE_TTL_SECS: u64 = 60;

impl OAuthState {
    /// 构造（组合根装配与测试注入同源）：时钟注入 0 = 系统时钟。
    pub fn new(cfg: OAuthCfg, identities: Arc<crate::identities::AuthIdentities>) -> Self {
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

/// oauth 端点组共享状态面：store 窄视图（client 注册/refresh kv 持久
/// 消费）+ oauth 运行态在场性（`None` = `[auth.oauth]` 缺席——serve 装配
/// 面不挂端点组，handler 兜 404）。组合根侧以子路由自持状态装填（
/// `with_state`——本 crate 不依赖 server；`OAuthState` 实例与 server
/// AppState 同源共享，codes/now/cfg 断言面同实例）。
#[derive(Clone)]
pub struct OAuthCtx {
    pub store: Store,
    pub oauth: Option<Arc<OAuthState>>,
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
async fn load_client(store: &Store, id: &str) -> anyhow::Result<Option<ClientRecord>> {
    Ok(store
        .dream_state()
        .get_dream_state(&client_key(id))
        .await?
        .and_then(|v| serde_json::from_str(&v).ok()))
}

// ---- refresh_token：kv 持久记录 ----

/// refresh token TTL（秒）：**30 天固定**（单值不加配置键——配置面
/// 只加用户可感键；可配 TTL 递延项）。refresh 是长期凭证须跨重启，
/// 与授权码的 60s 内存态裁定相反——kv 持久 + 30d 窗口。
const REFRESH_TTL_SECS: u64 = 30 * 24 * 3600;

/// refresh token 持久记录（kv `oauth:refresh:<sha256(token)>` 的 JSON 值形态）：
/// `{sub, is_super, client_id, resource, exp}`——刷新时按此重签同身份
/// access 并校验 client 绑定；resource 记入沿用（刷新请求不带
/// resource——绑定不变）；`is_super` 是签发时快照，刷新时以账号现态
/// 为准（[`subject_state`]）。
#[derive(serde::Serialize, serde::Deserialize)]
struct RefreshRecord {
    sub: String,
    is_super: bool,
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resource: Option<String>,
    exp: u64,
}

/// refresh token 的 kv 键：`oauth:refresh:<sha256(token)>`——落库的是
/// token 的哈希而不是明文（库转储或备份泄露拿不到可用的长期凭证，
/// 与 users 表静态 token 的 sha256 存储同口径）。
fn refresh_key(token: &str) -> String {
    format!("oauth:refresh:{}", crate::credentials::sha256_hex(token))
}

/// 旧版（明文）键：记录改按哈希存键之前签发的 refresh 还在这个键下。
fn legacy_refresh_key(token: &str) -> String {
    format!("oauth:refresh:{token}")
}

/// 读 refresh 记录：先按现行哈希键，查不到再按旧版明文键——两种键都是
/// 64 位 hex 后缀，形状上分不出，只能两处都查；不补这一查，升级后全部
/// OAuth 客户端会被迫重新授权。
async fn get_refresh_record(st: &OAuthCtx, token: &str) -> anyhow::Result<Option<String>> {
    if let Some(v) = st
        .store
        .dream_state()
        .get_dream_state(&refresh_key(token))
        .await?
    {
        return Ok(Some(v));
    }
    st.store
        .dream_state()
        .get_dream_state(&legacy_refresh_key(token))
        .await
}

/// 取走 refresh 记录（两处键同口径，取走即删）：返回是否取到。
async fn take_refresh_record(st: &OAuthCtx, token: &str) -> anyhow::Result<bool> {
    if st
        .store
        .dream_state()
        .take_dream_state(&refresh_key(token))
        .await?
        .is_some()
    {
        return Ok(true);
    }
    Ok(st
        .store
        .dream_state()
        .take_dream_state(&legacy_refresh_key(token))
        .await?
        .is_some())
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
/// Authorization 规范的发现锚，七键）。
pub async fn well_known_as(State(st): State<OAuthCtx>, headers: HeaderMap) -> Response {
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
/// auth_mw 挑战头消费）。
pub async fn well_known_rs(State(st): State<OAuthCtx>, headers: HeaderMap) -> Response {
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
pub struct RegisterRequest {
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

/// `POST /oauth/register`：public client 动态注册（RFC 7591 简化形态，
/// 无 client_secret：MCP client 皆公开客户端，PKCE 护持）。
/// 201 回 `{client_id, client_name?, redirect_uris}`；注册落 kv（跨重启
/// 持久）；畸形 body / 空 uris / 非法 uri → 400 中文错误 JSON。
pub async fn register(
    State(st): State<OAuthCtx>,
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
        .store
        .dream_state()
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
pub struct AuthorizeRequest {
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
    /// 回传（aud claim 的候选源，token 端点消费）。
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

/// authorize 校验序（全 400 中文错误 JSON）：
/// 1. client_id 未知（kv 查无）；
/// 2. redirect_uri 不在白名单（**精确字符串匹配**——开放重定向防线）；
/// 3. response_type ≠ "code"；
/// 4. code_challenge_method ≠ "S256"（plain 拒——S256 强制）；
/// 5. code_challenge 缺失或非 43-128 base64url 字符。
///
/// 通过 → `Ok(client_name)`（同意页展示用）。
async fn validate_authorize(
    store: &Store,
    p: &AuthorizeRequest,
) -> Result<Option<String>, Response> {
    let rec = match load_client(store, &p.client_id).await {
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
async fn resolve_login(
    oa: &OAuthState,
    headers: &HeaderMap,
) -> Option<crate::context::AuthContext> {
    oa.identities
        .resolve(crate::middleware::cookie_token(headers))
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

/// `GET /oauth/authorize`：校验序 → 判登录态——匿名 302
/// `/login?next=<authorize 完整 URL>`；已登录 303 静态同意页
/// `/app/oauth/consent`（查询串原样透传，页面据此取展示信息并回传）。
pub async fn authorize_get(
    State(st): State<OAuthCtx>,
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
    if let Err(resp) = validate_authorize(&st.store, &p).await {
        return resp;
    }
    if resolve_login(&oa, &headers).await.is_none() {
        // 完整 URL 取原始 URI（查询串原样——next 回跳后 authorize
        // 重放同参数）
        let target = match uri.query() {
            Some(q) => format!("/oauth/authorize?{q}"),
            None => "/oauth/authorize".to_string(),
        };
        return crate::middleware::found_redirect(&format!(
            "/login?{}",
            form_pair("next", &target)
        ));
    }
    // 已登录：转静态同意页，查询串原样透传
    let target = match uri.query() {
        Some(q) => format!("/app/oauth/consent?{q}"),
        None => "/app/oauth/consent".to_string(),
    };
    crate::middleware::see_other(&target)
}

/// 同意页展示信息（`GET /api/oauth/consent`，须登录）：重跑 authorize
/// 校验序，回 client 展示名 / resource（未带为 null）/ 授权者超管位。
/// 登录态与 authorize 同判（[`resolve_login`]）——警示级别即发码级别。
pub async fn consent_info(
    State(st): State<OAuthCtx>,
    headers: HeaderMap,
    query: Result<Query<AuthorizeRequest>, QueryRejection>,
) -> Response {
    let Some(oa) = st.oauth.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(Query(p)) = query else {
        return oauth_error(StatusCode::BAD_REQUEST, "authorize 查询参数解析失败");
    };
    let client_name = match validate_authorize(&st.store, &p).await {
        Ok(name) => name,
        Err(resp) => return resp,
    };
    let Some(ctx) = resolve_login(&oa, &headers).await else {
        return oauth_error(StatusCode::UNAUTHORIZED, "未登录或登录态已失效");
    };
    Json(serde_json::json!({
        "client_name": client_display(client_name.as_deref(), &p.client_id),
        "resource": p.resource.as_deref().filter(|r| !r.is_empty()),
        "is_super": ctx.is_super,
    }))
    .into_response()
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
/// token 端点）→ 302 `{redirect_uri}?code&iss=&state=`（iss =
/// RFC 9207 授权响应必带参数；两分支同源 issuer_from_headers）；
/// decision 缺失/未知 → 400（fail-closed：非用户动作不落到任何授权语义）。
pub async fn authorize_post(
    State(st): State<OAuthCtx>,
    headers: HeaderMap,
    form: Result<Form<AuthorizeRequest>, FormRejection>,
) -> Response {
    let Some(oa) = st.oauth.clone() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(Form(p)) = form else {
        return oauth_error(StatusCode::BAD_REQUEST, "authorize 表单参数解析失败");
    };
    if let Err(resp) = validate_authorize(&st.store, &p).await {
        return resp;
    }
    let Some(ctx) = resolve_login(&oa, &headers).await else {
        // 未登录（表单直发等形态）：与 GET 同语义跳登录——表单域重建
        // 查询串（决策未记录，重登后重新同意）
        let target = format!("/oauth/authorize?{}", rebuild_authorize_query(&p));
        return crate::middleware::found_redirect(&format!(
            "/login?{}",
            form_pair("next", &target)
        ));
    };
    match p.decision.as_deref() {
        Some("deny") => {
            // RFC 9207（SEP-2468）：deny 重定向同样必带 iss（与 metadata
            // 端点 issuer 同源——Host 头推导）
            let issuer = issuer_from_headers(&headers);
            crate::middleware::found_redirect(&redirect_with_params(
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
            crate::middleware::found_redirect(&redirect_with_params(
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

// ---- POST /oauth/token：授权码 + PKCE 换 JWT ----

/// `POST /oauth/token` 请求参数（form-urlencoded）：authorization_code
/// 形态（RFC 6749 §4.1.3）与 refresh_token 形态（RFC 6749 §6）共用——缺键
/// 容缺省空串：空值由校验序收口（空 code 查无此码、空 verifier 重算
/// 比对自然拒、空 refresh kv 查无自然拒），不依赖表单必填位。
#[derive(Deserialize, Default)]
pub struct TokenRequest {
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
/// 错误码值域；机器消费面同 [`token_error`] 与中文文案域分离）。
/// refresh 落/读/删 kv 的故障面。
fn token_server_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "server_error" })),
    )
        .into_response()
}

/// 签发收口（两 grant 共用）：签 access JWT（super 跟随授权者——
/// JWT 与授权者身份同权；aud = resource 或缺省 lingtai-mcp）+ 生成
/// refresh token（32 字节 CSPRNG → 64 hex，同 [`crate::credentials::
/// generate_user_token`] 形态）落 kv（TTL 30 天固定）→ 200 响应
/// `{access_token, token_type, expires_in, refresh_token}`
/// （RFC 6749 §5.1；refresh_token 键 additive——既有断言不破）。
/// kv 写失败 → `Err(500 server_error)`（fail-closed：凭证不落盘
/// 不得呈递）。
async fn issue_tokens(
    store: &Store,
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
    // ——与 user token 撞值理论不可达 2^256，不特殊处理）
    let refresh = crate::credentials::generate_user_token();
    let rec = RefreshRecord {
        sub: sub.to_string(),
        is_super,
        client_id: client_id.to_string(),
        resource: resource.map(str::to_string),
        exp: now + REFRESH_TTL_SECS,
    };
    let value = serde_json::to_string(&rec).expect("RefreshRecord 序列化不会失败");
    if let Err(e) = store
        .dream_state()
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
/// JWT；第二 grant 分支 refresh_token（旋转换发）。
///
/// **authorization_code 分支**校验序（错误全 400 `invalid_grant`——
/// **不存在/已用/过期/参数不符/PKCE 失败同码不区分错误细节**，防探测）：
/// 1. **remove-then-check 单锁**：`codes` 锁内 `remove`（一次性拿即删
///    ——并发重放第二发自然落 None）→ None 即 `invalid_grant`；
///    Some(pc) 且 `pc.exp <= now` → `invalid_grant`（码已删——直接拒）；
/// 2. `client_id`/`redirect_uri` 与发码时绑定值精确比对（防码挪用）；
/// 3. PKCE：`b64url(sha256(code_verifier))` 与 `pc.challenge` **恒时
///    比较**（复用 [`crate::credentials::constant_time_eq`]）；空 verifier
///    走比较自然拒；
/// 4. [`issue_tokens`] 签发（签发时记入 refresh）。
///
/// **refresh_token 分支**（错误面同不区分细节防探测）：
/// 1. refresh 在场：kv `oauth:refresh:<sha256(token)>` 查（空值/未知/坏值同
///    `invalid_grant`——坏值 fail-closed 沿 [`load_client`] 口径）；
/// 2. `rec.exp <= now` → `invalid_grant`（严格大于，等于即过期——与
///    [`verify_jwt`] 同界）；
/// 3. client 绑定：`rec.client_id != p.client_id` → `invalid_grant`
///    （防跨 client 盗用；resource 沿用记录值——刷新请求不带 resource）；
/// 4. 账号现态回查（[`subject_state`]，撤销面）：授权者已禁用/已删除
///    → 焚毁旧 refresh 后 `invalid_grant`；读库失败 → 500 且不动凭证；
/// 5. rotate-on-use：旧 refresh **原子取走**（[`take_dream_state`]——
///    单语句取值即删；同一枚 refresh 并发使用时恰有一个请求拿到记录，
///    其余落 `invalid_grant`；复用自然落 kv 查无——防重放；取走先于
///    签发，fail-closed：签发失败旧凭证已焚毁，不放大重放窗）
///    → [`issue_tokens`] 发新 access+新 refresh → 200。
///
/// **aud 校验裁定（递延记录）**：[`verify_jwt`] 验签面不校 aud（单
/// issuer 单 RS 形态——跨 audience 攻击面不存在）；aud claim 签发面
/// 带上（resource 或缺省 "lingtai-mcp"）备未来多 RS 形态。
/// 多 audience 严格校验递延（届时 token 端点带 aud 白名单 + 验签比对）。
///
/// **仍递延**：过期未再刷的 refresh 行滞留 kv 成死行（正常旋转每次删
/// 旧，累积仅限弃用会话）；记录清退、显式撤销 API 与可配 TTL 同线。
pub async fn token(
    State(st): State<OAuthCtx>,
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
    // grant 白名单分派（两形态共用端点）
    match p.grant_type.as_str() {
        "authorization_code" => token_authorization_code(&st, &oa, &headers, &p).await,
        "refresh_token" => token_refresh(&st, &oa, &headers, &p).await,
        _ => token_error("unsupported_grant_type"),
    }
}

/// authorization_code grant 分支（既有校验序原样，签发收口
/// 换 [`issue_tokens`]——响应多 refresh_token 键 additive）。
async fn token_authorization_code(
    st: &OAuthCtx,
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
    if !crate::credentials::constant_time_eq(
        b64url_encode(&digest).as_bytes(),
        pc.challenge.as_bytes(),
    ) {
        return token_error("invalid_grant");
    }
    // 4. 签发（client 绑定值取发码侧 pc——与请求侧已比对等价）
    match issue_tokens(
        &st.store,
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

/// refresh 前的授权者账号现态（撤销面）。
enum SubjectState {
    /// 配置身份 bootstrap 超管（[`crate::identities::SUPER_USER`]——无
    /// users 行，不随账号面撤销；super 沿用记录值）。
    Bootstrap,
    /// users 行在位且启用；超管位取现值（签发时快照不作数）。
    Active { is_super: bool },
}

/// 回查授权者账号现态：`Err(None)` = 已禁用或已删除（拒）；
/// `Err(Some(e))` = 读库失败（调用侧 fail-closed，不动凭证）。
async fn subject_state(store: &Store, sub: &str) -> Result<SubjectState, Option<anyhow::Error>> {
    if sub == crate::identities::SUPER_USER {
        return Ok(SubjectState::Bootstrap);
    }
    match store.users().get_user(sub).await {
        Ok(Some(u)) if u.disabled_at.is_none() => Ok(SubjectState::Active {
            is_super: u.is_admin,
        }),
        Ok(_) => Err(None),
        Err(e) => Err(Some(e)),
    }
}

/// 焚毁 refresh 记录（账号已禁用/已删除时的撤销拒绝用；轮换走
/// [`StoreBackend::take_dream_state`] 原子取走）：删除失败 → 500
/// `server_error`（fail-closed）。
async fn burn_refresh(st: &OAuthCtx, token: &str) -> Result<(), Response> {
    for key in [refresh_key(token), legacy_refresh_key(token)] {
        if let Err(e) = st.store.dream_state().delete_dream_state(&key).await {
            tracing::error!(error = %e, "oauth refresh 旧值删除失败");
            return Err(token_server_error());
        }
    }
    Ok(())
}

/// refresh_token grant 分支：kv 验在场 + 未过期 + client 绑定 + 账号
/// 现态回查 → rotate（旧值原子取走后发新）→ 200。
async fn token_refresh(
    st: &OAuthCtx,
    oa: &OAuthState,
    headers: &HeaderMap,
    p: &TokenRequest,
) -> Response {
    // 1. refresh 在场（kv 查，现行哈希键与旧版明文键两处；空值/未知/
    //    坏值同 invalid_grant 防探测）
    let rec = match get_refresh_record(st, &p.refresh_token).await {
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
    // 3. client 绑定（不匹配 400；resource 沿用记录值）
    if rec.client_id != p.client_id {
        return token_error("invalid_grant");
    }
    // 4. 账号现态回查（撤销面）：已禁用/已删除 → 焚毁旧凭证后拒（重新
    //    启用也不复活被拒时刻的凭证）；读库失败 fail-closed——500 且
    //    不动凭证（瞬时故障不销毁客户端的 refresh）
    let is_super = match subject_state(&st.store, &rec.sub).await {
        Ok(SubjectState::Bootstrap) => rec.is_super,
        Ok(SubjectState::Active { is_super }) => is_super,
        Err(None) => {
            return match burn_refresh(st, &p.refresh_token).await {
                Ok(()) => token_error("invalid_grant"),
                Err(resp) => resp,
            };
        }
        Err(Some(e)) => {
            tracing::error!(error = %e, "oauth refresh 账号回查失败：fail-closed");
            return token_server_error();
        }
    };
    // 5. rotate：旧 refresh **原子取走**（单语句取值即删——并发使用
    //    同一枚 refresh 时恰有一个请求拿到记录，其余 invalid_grant；
    //    读与删之间没有窗口）→ 发新（sub/resource 沿用记录；超管位
    //    取账号现态）
    match take_refresh_record(st, &p.refresh_token).await {
        Ok(true) => {}
        Ok(false) => return token_error("invalid_grant"),
        Err(e) => {
            tracing::error!(error = %e, "oauth refresh 旧值取走失败");
            return token_server_error();
        }
    }
    match issue_tokens(
        &st.store,
        oa,
        headers,
        &rec.sub,
        is_super,
        &rec.client_id,
        rec.resource.as_deref(),
    )
    .await
    {
        Ok(resp) => resp,
        Err(resp) => resp,
    }
}

// ---- [auth.oauth] 配置段（validate_oauth 挂 serve effective_auth_
// identities 装配序的启动校验位——validate_ldap 同位） ----

/// `[auth.oauth]` 配置段：内置轻量 AS 的 JWT 签发参数。
/// 全部键可缺省（`serde(default)` +
/// `deny_unknown_fields`——新键即合法键，未知键解析层即拒）；段缺席 =
/// OAuth 能力整体关闭（缺省零漂移）。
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

/// `[auth.oauth]` 启动校验（挂 `effective_auth_identities` 装配序的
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
    // 验签原语在 crate::jwt（签发 sign_jwt 在本模块——测试锁签发/验签对）
    use crate::jwt::verify_jwt;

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
}
