//! login 子命令：`lingtai login` —— LDAP 凭证换发 token 并
//! 落盘客户端配置 `[client] auth_token`（复用 `config set` 的既有写入路径：
//! `Settings::set` → `save_to`，0600 权限同源收口）。
//!
//! 密码三不进（spec §6 客户端面）：**不进 argv**（无命令行参数，交互隐藏读
//! 或 `LINGTAI_PASSWORD` env 非交互通道）、**不进日志**（本模块零 tracing
//! 语句携带凭证）、**不打印回显**（stdout 是数据通道——确认行只含
//! username/label/token 尾 4 位，脱敏复用 [`mask_secret`] 与 `config show`
//! 同源）。服务端定位同 memory add/search 链：`resolve_client`
//! （`LINGTAI_URL` env > `[client] server_url` > 默认）。
//!
//! 交互序：username（可见，stdin）→ password（env 优先，否则
//! `rpassword` TTY 隐藏读）→ label（缺省 `hostname -s`——复用 session ingest 的
//! [`machine_name`] 同源口径）→ POST `/api/auth/login` → 写 config +
//! stdout 一行确认。失败（401/503/404/网络错/写盘错）anyhow Err → stderr
//! 中文报错、退出码 1（main 既有链）。
//!
//! HTTP 薄壳（[`login`]）与可测逻辑分离：错误映射/落盘/确认行格式均可在
//! wiremock 或真 serve（MockVerifier，非真 LDAP——真 LDAP 容器矩阵是
//! Task 9 e2e 的事）下单测。

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::cli::args::LoginArgs;
use crate::config::settings::{Settings, mask_secret, resolve_client};
use lingtai_ingest::extract::machine_name;

/// 密码的非交互通道（CI / 脚本注入；密码绝不进 argv）。
pub const ENV_PASSWORD: &str = "LINGTAI_PASSWORD";

/// login 整体超时：覆盖服务端 LDAP 外呼（`[auth.ldap] timeout_secs` 缺省
/// 5s）与存储写入的合理余量，同时兜「黑洞」地址不挂起（doctor 同款纪律）。
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);

/// `/api/auth/login` 的 200 响应形状：`{username, token, created}`
/// （token 唯一一次可见——同口径）。
#[derive(Debug, Deserialize, PartialEq)]
pub(crate) struct LoginGranted {
    pub(crate) username: String,
    pub(crate) token: String,
    pub(crate) created: bool,
}

/// login 子命令入口：定位服务端 → 交互读凭证 → POST → 落盘 + stdout 确认行。
/// `ttl_secs`：`--ttl-secs` 直传（None/0 = 永久——与缺省
/// 同义；服务端钳 60..31_536_000）。
pub fn execute(args: LoginArgs) -> Result<()> {
    let LoginArgs {
        label,
        ttl_secs,
        config,
    } = args;
    // 服务端定位先于交互（坏 server_url 早失败，不浪费用户一次密码输入）
    let client = resolve_client(config.as_deref())?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let username = read_username()?;
    let password = match env_password(std::env::var(ENV_PASSWORD).ok().as_deref()) {
        Some(p) => p,
        None => rpassword::prompt_password("LDAP 密码: ")
            .context("读取密码失败（非交互环境请设置 LINGTAI_PASSWORD 环境变量）")?,
    };
    let label = resolve_label(label);
    let line = login_and_store(
        &base,
        &username,
        &password,
        &label,
        ttl_secs,
        config.as_deref(),
    )?;
    println!("{line}");
    Ok(())
}

/// LINGTAI_PASSWORD 命中判定：trim 后非空才算设置（空白视同未设置，与
/// LINGTAI_URL/LINGTAI_TOKEN 的空白口径一致）；**值本身不 trim**——密码
/// 允许含首尾空白，直取原值。
fn env_password(env: Option<&str>) -> Option<String> {
    env.filter(|s| !s.trim().is_empty()).map(str::to_string)
}

/// label 缺省：显式值 trim 后非空用之，否则 `hostname -s`（复用 session ingest 的
/// [`machine_name`]——machine 字段统一口径；取不到时其内部兜底常量）。
fn resolve_label(label: Option<String>) -> String {
    label
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .unwrap_or_else(machine_name)
}

/// 交互读用户名（可见；stdin 可管道喂入，提示走 stderr——stdout 是数据
/// 通道，不得混入提示文本）。trim 后空串早拒（免打一次必败的 POST）。
fn read_username() -> Result<String> {
    let mut stderr = std::io::stderr();
    write!(stderr, "用户名: ")
        .and_then(|_| stderr.flush())
        .context("写用户名提示失败")?;
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .context("读取用户名失败")?;
    let username = line.trim();
    if username.is_empty() {
        anyhow::bail!("用户名不能为空");
    }
    Ok(username.to_string())
}

/// 成功确认行（stdout 数据通道唯一输出）：不含明文 token——脱敏复用
/// `config show` 同源 [`mask_secret`]（尾 4 位可见，便于核对）。
fn confirm_line(username: &str, label: &str, token: &str) -> String {
    format!(
        "login ok: {username} label={label} token={}",
        mask_secret(token)
    )
}

/// POST `/api/auth/login`（HTTP 薄壳；execute 与测试共用）。已知失败面
/// （401/403/404/429/503——服务端 login 管道拒绝映射的镜像）出可行动的中文
/// 文案；其余非 2xx 透传状态码与响应体（截断防刷屏）。`ttl_secs`
/// **>0 才带 body 键**（`expires_in_secs`）——None/0 不带键，
/// wire 与三键形态逐字节同形（零漂移）。
pub(crate) async fn login(
    base: &reqwest::Url,
    username: &str,
    password: &str,
    label: &str,
    ttl_secs: Option<u64>,
) -> Result<LoginGranted> {
    let url = base
        .join("/api/auth/login")
        .context("拼接 /api/auth/login 地址失败")?;
    // 不带鉴权头：登录前无身份（免鉴权公开端点）；旧 token 与本请求无关。
    // 直连裁定（审查 2026-11-26）：`.no_proxy()` 旁路系统代理——① 请求体携带
    // username+password，过系统代理（clash 等）是凭证外泄面（密码三不进的
    // 传输面延伸）；② 仓库前科：watch daemon 曾因系统代理劫持回环停顿
    // 13-15s（51bd7dd 根因修复同面）；③ server_url 语义是内网 serve/nginx
    // 地址，直连无损失。
    let http = reqwest::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .no_proxy()
        .build()
        .context("构造 HTTP 客户端失败")?;
    let mut body = serde_json::json!({
        "username": username,
        "password": password,
        "label": label,
    });
    if let Some(secs) = ttl_secs.filter(|s| *s > 0) {
        body["expires_in_secs"] = serde_json::json!(secs);
    }
    let resp = http
        .post(url)
        .json(&body)
        .send()
        .await
        .context("登录失败：无法连接服务端（POST /api/auth/login）")?;
    let status = resp.status();
    if !status.is_success() {
        match status.as_u16() {
            401 => anyhow::bail!("登录失败：用户名或密码错误（401）"),
            403 => anyhow::bail!("登录失败：账号已被禁用（403）"),
            404 => anyhow::bail!("登录失败：服务端未配置 LDAP（404）"),
            503 => anyhow::bail!("登录失败：服务端暂时不可用，LDAP 上游不可达（503，可稍后重试）"),
            // 两种 429 以响应体的 error 分辨：登录失败到了限流阈值，或匿名
            // 请求限流（中间件按请求数节流，与失败次数无关）。等待秒数取
            // Retry-After，头被中间设备吃掉时退回响应体的 retry_after_secs
            429 => {
                let header_secs = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok());
                let body = resp.json::<serde_json::Value>().await.ok();
                let failed_logins = body
                    .as_ref()
                    .is_some_and(|v| v["error"] == "too many failed login attempts");
                let body_secs = body.as_ref().and_then(|v| v["retry_after_secs"].as_u64());
                let reason = if failed_logins {
                    "失败次数过多，服务端暂缓接受登录"
                } else {
                    "请求过于频繁，服务端限流中"
                };
                match header_secs.or(body_secs) {
                    Some(secs) => {
                        anyhow::bail!("登录失败：{reason}（429，约 {secs} 秒后可重试）")
                    }
                    None => anyhow::bail!("登录失败：{reason}（429，请稍后重试）"),
                }
            }
            _ => {
                let body = resp.text().await.unwrap_or_default();
                anyhow::bail!(
                    "登录失败：POST /api/auth/login failed: {status}: {}",
                    truncate(&body)
                );
            }
        }
    }
    resp.json::<LoginGranted>()
        .await
        .context("解析 /api/auth/login 响应失败")
}

/// token 落盘：复用 `config set` 的既有写入路径（`Settings::set("client",
/// "auth_token")` → `save_to`，0600 权限同源）；文件不存在时以骨架起步
/// （resolve 链同款「配置可选」语义——首登机器无须先 `config init`）。
fn store_token(token: &str, settings_path: Option<&Path>) -> Result<()> {
    let path = match settings_path {
        Some(p) => p.to_path_buf(),
        None => Settings::config_path()?,
    };
    let mut settings = if path.exists() {
        Settings::load_from(&path)?
    } else {
        Settings::skeleton()
    };
    settings.set("client", "auth_token", token)?;
    settings.save_to(&path)
}

/// login 主链（交互读取之后的全部）：POST → token 落盘 → 返回 stdout 确认行
/// （打印归 [`execute`]，测试直接断言返回值——stdout 捕获面留 e2e）。
pub(crate) fn login_and_store(
    base: &reqwest::Url,
    username: &str,
    password: &str,
    label: &str,
    ttl_secs: Option<u64>,
    settings_path: Option<&Path>,
) -> Result<String> {
    let rt = tokio::runtime::Runtime::new()?;
    let granted = rt.block_on(login(base, username, password, label, ttl_secs))?;
    store_token(&granted.token, settings_path)?;
    Ok(confirm_line(&granted.username, label, &granted.token))
}

/// 失败响应体截断（对齐 doctor 的 truncate 先例：代理/网关错误页可能很长）。
fn truncate(s: &str) -> String {
    let mut out: String = s.chars().take(100).collect();
    if s.chars().count() > 100 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_memory::Lingtai;
    use lingtai_server::LdapCfg;
    use lingtai_server::auth::AuthIdentities;
    use lingtai_server::ldap::{LdapError, LdapVerifier, MockVerifier};
    use lingtai_server::{AppState, build_router_with_identities};
    use serde_json::json;
    use std::sync::Arc;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // ---- 纯逻辑面：env 优先序 / label 缺省 / 确认行脱敏 ----

    /// LINGTAI_PASSWORD 优先序：非空直取原值（不 trim——密码可含空白边界）；
    /// 空白/缺失 → None（回落交互隐藏读）。
    #[test]
    fn env_password_takes_exact_value_and_blanks_mean_unset() {
        assert_eq!(env_password(Some("pw-ci")), Some("pw-ci".to_string()));
        assert_eq!(
            env_password(Some(" pw ")),
            Some(" pw ".to_string()),
            "值不 trim"
        );
        assert_eq!(env_password(Some("   ")), None, "纯空白视同未设置");
        assert_eq!(env_password(Some("")), None, "空串视同未设置");
        assert_eq!(env_password(None), None);
    }

    /// label 缺省逻辑：显式值 trim 后用之；空白/缺省回落 hostname -s
    /// （machine_name 非空——session ingest 侧已有同款兜底断言）。
    #[test]
    fn resolve_label_trims_explicit_and_defaults_to_hostname() {
        assert_eq!(resolve_label(Some(" mac-x ".into())), "mac-x");
        assert!(!resolve_label(Some("  ".into())).is_empty(), "空白回落缺省");
        assert!(!resolve_label(None).is_empty(), "缺省 hostname -s 非空");
    }

    /// 确认行格式与脱敏：`login ok: <username> label=<label> token=****<尾4>`；
    /// 明文全串不得出现（stdout 数据通道铁则）。
    #[test]
    fn confirm_line_masks_token_to_tail4() {
        let line = confirm_line("alice", "mac-x", "tok-m50-secret-1234");
        assert_eq!(line, "login ok: alice label=mac-x token=****1234");
        assert!(
            !line.contains("tok-m50-secret"),
            "明文 token 不得回显：{line}"
        );
    }

    // ---- HTTP 薄壳面：wiremock（请求形状 / 错误映射 / 网络错）----

    /// 请求形状锁：POST /api/auth/login 的 body 恰为 {username, password,
    /// label}（缺一或多余键 mock 即不匹配 → 非 2xx → 测试红）。
    #[tokio::test]
    async fn login_posts_exact_body_and_decodes_granted() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/auth/login"))
            .and(body_json(json!({
                "username": "alice",
                "password": "pw-hush",
                "label": "mac-x",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "username": "alice",
                "token": "tok-wire-6789",
                "created": true,
            })))
            .expect(1)
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let granted = login(&base, "alice", "pw-hush", "mac-x", None)
            .await
            .unwrap();
        assert_eq!(
            granted,
            LoginGranted {
                username: "alice".into(),
                token: "tok-wire-6789".into(),
                created: true,
            }
        );
        server.verify().await;
    }

    /// TTL 透传（M54 Task 2）：`--ttl-secs` > 0 → body 增第四键
    /// `expires_in_secs`（wiremock 精确匹配锁透传值）；None 与显式 0 →
    /// 不带键（与 M50 三键 body 逐字节同形——零漂移，「>0 才带键」保持
    /// wire 干净）。两形态各起独立 mock server（匹配器互斥，混跑即红）。
    #[tokio::test]
    async fn login_ttl_secs_adds_body_key_only_when_positive() {
        // Some(3600)：四键 body，expires_in_secs 直传
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/auth/login"))
            .and(body_json(json!({
                "username": "alice",
                "password": "pw-hush",
                "label": "mac-x",
                "expires_in_secs": 3600,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "username": "alice",
                "token": "tok-ttl-1234",
                "created": false,
            })))
            .expect(1)
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let granted = login(&base, "alice", "pw-hush", "mac-x", Some(3600))
            .await
            .unwrap();
        assert_eq!(granted.token, "tok-ttl-1234");
        server.verify().await;

        // Some(0)（= 与缺省同义——永久）：不带键的三键 body
        let server0 = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/auth/login"))
            .and(body_json(json!({
                "username": "alice",
                "password": "pw-hush",
                "label": "mac-x",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "username": "alice",
                "token": "tok-zero-5678",
                "created": false,
            })))
            .expect(1)
            .mount(&server0)
            .await;
        let base0 = reqwest::Url::parse(&server0.uri()).unwrap();
        let granted = login(&base0, "alice", "pw-hush", "mac-x", Some(0))
            .await
            .unwrap();
        assert_eq!(granted.token, "tok-zero-5678");
        server0.verify().await;
    }

    /// 已知失败面的专属中文映射（服务端 login 管道拒绝映射的镜像——五臂
    /// 均有专属文案）：401 凭据错 / 403 账号禁用 / 404 未配置 LDAP / 429
    /// 失败次数到阈值 / 503 上游不可达。needle 锁专属语义文案（删对应
    /// arm 落 catch-all 即红；429 行钉的是「响应体兜底秒数」——头缺失时
    /// 仍带秒数）；catch-all 臂另见
    /// [`login_catchall_passes_status_and_truncated_body`]。
    #[tokio::test]
    async fn login_maps_known_failures_to_actionable_errors() {
        for (status, body, needle) in [
            (
                401u16,
                json!({"error": "invalid credentials"}),
                "用户名或密码错误",
            ),
            (404, json!({}), "未配置 LDAP"),
            (
                503,
                json!({"error": "login unavailable"}),
                "LDAP 上游不可达",
            ),
            (403, json!({"error": "account is disabled"}), "账号已被禁用"),
            (
                429,
                json!({"error": "too many failed login attempts", "retry_after_secs": 42}),
                "约 42 秒",
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/auth/login"))
                .respond_with(ResponseTemplate::new(status).set_body_json(body))
                .mount(&server)
                .await;
            let base = reqwest::Url::parse(&server.uri()).unwrap();
            let e = login(&base, "alice", "pw", "mac-x", None)
                .await
                .unwrap_err();
            let msg = e.to_string();
            assert!(
                msg.contains(&status.to_string()),
                "{status} 应含状态码：{msg}"
            );
            assert!(msg.contains(needle), "{status} 应含「{needle}」：{msg}");
            assert!(!msg.contains("pw"), "错误消息不得携带密码：{msg}");
        }
    }

    /// 429：等待秒数取 `Retry-After` 头（头在就以头为准），文案带秒数、
    /// 不带密码。
    #[tokio::test]
    async fn login_429_reports_the_wait_from_the_retry_after_header() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/auth/login"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("Retry-After", "17")
                    .set_body_json(
                        json!({"error": "too many failed login attempts", "retry_after_secs": 99}),
                    ),
            )
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let e = login(&base, "alice", "pw", "mac-x", None)
            .await
            .unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("429"), "{msg}");
        assert!(msg.contains("失败次数过多"), "{msg}");
        assert!(msg.contains("约 17 秒"), "以 Retry-After 头为准：{msg}");
        assert!(!msg.contains("99"), "{msg}");
        assert!(!msg.contains("pw"), "错误消息不得携带密码：{msg}");
    }

    /// 429 的另一种来源：匿名请求限流（中间件按请求数节流，与失败次数
    /// 无关，响应体 `{"error":"rate limit exceeded"}`）不得报成「失败次数
    /// 过多」——等待秒数照取。
    #[tokio::test]
    async fn login_429_from_the_anonymous_limiter_is_not_blamed_on_failed_logins() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/auth/login"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("Retry-After", "7")
                    .set_body_json(json!({"error": "rate limit exceeded"})),
            )
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let e = login(&base, "alice", "pw", "mac-x", None)
            .await
            .unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("429"), "{msg}");
        assert!(msg.contains("请求过于频繁"), "{msg}");
        assert!(!msg.contains("失败次数过多"), "{msg}");
        assert!(msg.contains("约 7 秒"), "{msg}");
        assert!(!msg.contains("pw"), "错误消息不得携带密码：{msg}");
    }

    /// 429 且头与体都没有秒数：不说「约 N 秒」，改说稍后重试。
    #[tokio::test]
    async fn login_429_without_any_wait_says_retry_later() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/auth/login"))
            .respond_with(
                ResponseTemplate::new(429)
                    .set_body_json(json!({"error": "too many failed login attempts"})),
            )
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let e = login(&base, "alice", "pw", "mac-x", None)
            .await
            .unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("失败次数过多"), "{msg}");
        assert!(msg.contains("请稍后重试"), "{msg}");
        assert!(!msg.contains("约 "), "{msg}");
        assert!(!msg.contains("pw"), "错误消息不得携带密码：{msg}");
    }

    /// catch-all 臂（500 等无专属映射的状态）：透传状态码与响应体——body
    /// 截断到 100 字符 + 省略号（防代理/网关错误页刷屏），超长尾巴不回显。
    #[tokio::test]
    async fn login_catchall_passes_status_and_truncated_body() {
        let server = MockServer::start().await;
        // 164 字符 body：「gate-500-boom-」14 字符前缀 + 150 个 x——截断后
        // 恰为前缀 + 86 个 x（连续 x 第 87 个起不得出现）
        let body = format!("gate-500-boom-{}", "x".repeat(150));
        Mock::given(method("POST"))
            .and(path("/api/auth/login"))
            .respond_with(ResponseTemplate::new(500).set_body_string(body))
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let e = login(&base, "alice", "pw", "mac-x", None)
            .await
            .unwrap_err();
        let msg = e.to_string();
        assert!(msg.contains("500"), "透传状态码：{msg}");
        assert!(msg.contains("gate-500-boom-"), "响应体前缀透传：{msg}");
        assert!(msg.contains(&"x".repeat(86)), "截窗内字符保留：{msg}");
        assert!(
            !msg.contains(&"x".repeat(87)),
            "超长响应体必须截断（100 字符）：{msg}"
        );
        assert!(msg.contains('…'), "截断带省略号：{msg}");
        assert!(!msg.contains("pw"), "错误消息不得携带密码：{msg}");
    }

    /// 网络错（不可达端口）：Err（退出码 1 面）。login 客户端已裁定直连
    /// （`.no_proxy()`，见 [`login`] 注释）——成因稳定为连接拒绝 → 中文
    /// transport 错误；断言锁「中文失败前缀 + 不带密码」。
    #[tokio::test]
    async fn unreachable_server_is_an_error() {
        // 先占一个随机端口再释放：该端口无人监听，连接必被拒（embed 先例）
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let base = reqwest::Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        let e = login(&base, "alice", "pw", "mac-x", None)
            .await
            .unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("登录失败"), "{msg}");
        assert!(
            msg.contains("无法连接服务端"),
            "直连后应为连接拒绝的中文 transport 错误：{msg}"
        );
        assert!(!msg.contains("pw"), "错误消息不得携带密码：{msg}");
    }

    // ---- 主链面：login_and_store（同步自建 Runtime，auth_tests.rs 同款形态）----

    /// 起一个应答固定 JSON 的 login mock（plain 测试 + 外层 Runtime 先例）。
    /// 返回 server 句柄随测试持有——wiremock 的 `MockServer` 在 Drop 时
    /// 优雅关停并释放端口（并行测试下端口被他人的 server 抢注，请求会
    /// 打中陌生 mock 得到 404/503 假失败），句柄必须活到断言结束。
    #[allow(clippy::type_complexity)]
    fn mock_login_ok(rt: &tokio::runtime::Runtime) -> (wiremock::MockServer, reqwest::Url) {
        rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/auth/login"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "username": "alice",
                    "token": "tok-store-9abc",
                    "created": false,
                })))
                .mount(&server)
                .await;
            let base = reqwest::Url::parse(&server.uri()).unwrap();
            (server, base)
        })
    }

    /// 成功链：确认行格式 + auth_token 落盘（复用 config set 写入路径）+
    /// 既有配置键保值 + 文件不存在时骨架起步。
    #[test]
    fn login_and_store_writes_auth_token_and_keeps_other_keys() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (_server, base) = mock_login_ok(&rt);
        let dir = tempfile::tempdir().unwrap();

        // 文件已存在（带自定义 server_url）：token 覆写、其余键保值
        let cfg = dir.path().join("with.toml");
        let mut s = Settings::skeleton();
        s.set("client", "server_url", "http://from-file:8420")
            .unwrap();
        s.save_to(&cfg).unwrap();
        let line = login_and_store(&base, "alice", "pw", "mac-x", None, Some(&cfg)).unwrap();
        assert_eq!(line, "login ok: alice label=mac-x token=****9abc");
        let back = Settings::load_from(&cfg).unwrap();
        assert_eq!(back.client.auth_token, "tok-store-9abc", "明文全量落盘");
        assert_eq!(
            back.client.server_url, "http://from-file:8420",
            "既有键保值"
        );

        // 文件不存在（首登机器）：骨架起步，不要求先 config init
        let fresh = dir.path().join("fresh.toml");
        let line = login_and_store(&base, "alice", "pw", "mac-x", None, Some(&fresh)).unwrap();
        assert!(line.starts_with("login ok: alice label=mac-x token=****"));
        let back = Settings::load_from(&fresh).unwrap();
        assert_eq!(back.client.auth_token, "tok-store-9abc");
        assert_eq!(back.client.server_url, "http://127.0.0.1:8420", "骨架缺省");
    }

    /// 写盘错（父路径被同名文件占据，create_dir_all 必败）：Err（退出码 1 面，
    /// token 不落半截文件）。
    #[test]
    fn login_and_store_write_failure_is_an_error() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (_server, base) = mock_login_ok(&rt);
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "占位文件").unwrap();
        let bad = blocker.join("config.toml");
        assert!(login_and_store(&base, "alice", "pw", "mac-x", None, Some(&bad)).is_err());
    }

    // ---- 真 serve 全链面（MockVerifier——非真 LDAP；真容器矩阵归 Task 9）----

    /// 起 ldap 已配置 + MockVerifier 注入的真 listener serve（auth_tests.rs /
    /// serve common 夹具的 ldap_test_app 同构），返回 (根地址, verifier)。
    fn spawn_ldap_serve(
        rt: &tokio::runtime::Runtime,
        data: &Path,
        verifier: Arc<MockVerifier>,
    ) -> reqwest::Url {
        rt.block_on(async {
            let lt = Arc::new(Lingtai::open(data).unwrap());
            let lt_for_ids = Arc::clone(&lt);
            let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt_for_ids)));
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
                ldap: Some(LdapCfg {
                    url: "ldap://ldap.example.com:389".into(),
                    dn_template: Some("uid={login},dc=example,dc=com".into()),
                    ..LdapCfg::default()
                }),
                ldap_verifier: Some(verifier as Arc<dyn LdapVerifier>),
                rate_limiter: None,
                auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
                oauth: None,
                metrics: None,
            };
            let ids =
                AuthIdentities::db_backed(Some("boot-tok".into()), lt_for_ids).with_ldap_login();
            let app = build_router_with_identities(state, Some(ids));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            reqwest::Url::parse(&format!("http://{addr}")).unwrap()
        })
    }

    /// 全链：CLI login → 真 HTTP → 服务端 login 管道（MockVerifier 放行 →
    /// JIT 建号 + 发 token）→ 落盘；script InvalidCredentials → 401 臂。
    #[test]
    fn full_chain_against_real_serve_with_mock_verifier() {
        let data = tempfile::tempdir().unwrap();
        let cfg_dir = tempfile::tempdir().unwrap();
        let verifier = Arc::new(MockVerifier::new());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let base = spawn_ldap_serve(&rt, data.path(), Arc::clone(&verifier));

        // 成功：确认行 + 落盘 + MockVerifier 收到的正是呈递凭证
        let cfg = cfg_dir.path().join("config.toml");
        let line = login_and_store(&base, "alice", "pw-e2e", "mac-e2e", None, Some(&cfg)).unwrap();
        let back = Settings::load_from(&cfg).unwrap();
        let tok = back.client.auth_token.clone();
        assert!(!tok.is_empty(), "JIT 建号应换发 token");
        assert_eq!(
            line,
            format!("login ok: alice label=mac-e2e token={}", mask_secret(&tok)),
            "确认行 = username + label + 尾 4 位脱敏"
        );
        assert!(!line.contains(&tok), "明文 token 不得回显：{line}");
        assert_eq!(
            verifier.recorded(),
            vec![("alice".to_string(), "pw-e2e".to_string())],
            "密码只进协议报文（verify 调用面）"
        );

        // 401 臂：凭据错 → Err 含 401（退出码 1 面；config 不被覆写）
        verifier.script(Err(LdapError::InvalidCredentials));
        let e = login_and_store(&base, "alice", "bad-pw", "mac-e2e", None, Some(&cfg)).unwrap_err();
        assert!(e.to_string().contains("401"), "{e}");
        assert_eq!(
            Settings::load_from(&cfg).unwrap().client.auth_token,
            tok,
            "失败登录不得动既有 token"
        );
    }
}
