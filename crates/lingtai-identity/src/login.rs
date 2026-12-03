//! LDAP login 核心管道：一处实现三面共用——
//! REST `POST /api/auth/login`（serve 的 `login_rest` 薄壳）、Web UI
//! 登录表单（serve 的 `login_submit` 壳）、CLI `lingtai login`（经
//! REST）。状态面 [`LoginCtx`]（验证器 + Store 窄视图）由 serve 组合
//! 根装配注入——管道本身不持可变状态。
//!
//! 管道序(错序即漏洞）：
//! 1. `[auth.ldap]` 未配置 → 404（能力不暴露——零漂移铁则：未配置时
//!    `/api/auth/login` 恒 404，中间件面（无凭证请求）与 handler 面
//!    （带凭证/无中间件形态）双兜）；
//! 2. body 缺 username/password → 422（serde 拒收，壳面收值）；
//! 3. username 白名单（`user_create_validate`——与建号面同口径，先于
//!    LDAP 外呼）→ 400；
//! 4. LDAP 验证（[`crate::ldap::LdapVerifier`]，装配注入）：凭据错
//!    → 401；上游不可达/超时 → 503（对称 L0「上游错如实 503」——通用
//!    文案，细节只进服务端日志）；
//! 5. users 表：disabled → 403（拒登不自动恢复）；不存在 → JIT 建号
//!    （恒非超管，首枚令牌即登录令牌——create_user 单事务原子）+ 审计
//!    `user.created`；存在 → 继续（同名语义：身份权威归 LDAP 密码，
//!    管理员预建号的主人同样可 LDAP 登录换发新 token。不区分来源）；
//! 6. 发 token：`generate_user_token`（32 字节 hex）sha256 入
//!    `user_tokens`（明文 token 永不落库），label 记请求
//!    值（缺省 "login"；CLI 传 hostname 标签；入口 clamp 128
//!    字符——审计与行同吃截断值）；审计 `user.ldap_login` +
//!    `user.token_issued`。body 可选键 `expires_in_secs`
//!    （u64；0/缺省 = 永久——只做按次登录可选）带 TTL 签发：
//!    钳 60..31_536_000（不 400，文档明示钳制）后换算 RFC3339 到期串，
//!    既有用户入 `issue_token`、JIT 建号首枚入 `create_user`（JIT
//!    JIT 同样尊重 TTL——用户显式带 TTL 登录不得静默拿永久
//!    token）；审计键记实际生效的 TTL。
//!
//! 安全铁则：密码三不进——不进日志、不进审计事件
//! payload（payload 只含 username + label [+ 生效时的 expires_in_secs]）、
//! 不进错误消息（503 通用文案）；失败登录不记审计事件（暴力破解审计归
//! LDAP 服务器日志。边界如实记录，不做虚假承诺）。

use std::sync::Arc;

use lingtai_store::Store;
use lingtai_store::backend::StoreBackend;
use lingtai_types::model::NewEvent;

use crate::credentials::{generate_user_token, sha256_hex};
use crate::identities::{SUPER_USER, valid_username};
use crate::ldap::LdapVerifier;

/// 建号审计事件 kind：JIT 建号与建号管理面同 kind（serve 转发消费）。
pub const USER_EVENT_CREATED: &str = "user.created";
const USER_EVENT_LDAP_LOGIN: &str = "user.ldap_login";
const USER_EVENT_TOKEN_ISSUED: &str = "user.token_issued";

/// label 字符上限：超长截断（128 字符，char 边界安全）——审计事件与
/// user_tokens 行都吃 clamp 后的值；CLI hostname / 表单自由文本远短于
/// 此，防御恶意超长输入撑爆行宽与事件体。
const LABEL_MAX_CHARS: usize = 128;

/// TTL 下界（秒）：1 分钟——小于此值钳到此（钳制
/// 不 400，api.md/帮助文案明示；减少 CLI 侧分支）。
const TTL_MIN_SECS: u64 = 60;
/// TTL 上界（秒）：365 天（31_536_000）——超过钳到此（防手滑签出
/// 「名义 TTL、事实长寿命」的令牌）。
const TTL_MAX_SECS: u64 = 31_536_000;

/// 截断到前 `n` 个字符（按字符边界，不切碎 UTF-8）——与
/// `lingtai_dream::common::truncate_chars` 同一截断语义（identity 不
/// 依赖 dream——依赖红线；镜像实现，双向指针）。
fn truncate_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 请求 TTL（秒）→ 生效 TTL：**0 = 永久（None）**；非 0 钳
/// [`TTL_MIN_SECS`]..[`TTL_MAX_SECS`]。钳制发生在换算到期串之前——
/// 行、审计与后续 REST 文档描述都吃同一个生效值。
fn effective_ttl(ttl_secs: u64) -> Option<u64> {
    match ttl_secs {
        0 => None,
        n => Some(n.clamp(TTL_MIN_SECS, TTL_MAX_SECS)),
    }
}

/// 生效 TTL → RFC3339 UTC 到期串（复刻 core `now_rfc3339` 生成式：
/// 固定 9 位纳秒 + `Z` 后缀——定长串字典序即时间序，与 `created_at`/
/// 认证过滤的 `now` 同格式同精度，勿引新格式）。基点 = 签发时刻
/// now（非请求到达时刻——与 `issue_token` 内部落的 created_at 至多
/// 微秒级错位，对分钟粒度 TTL 无影响）。
fn expires_at_rfc3339(ttl_secs: u64) -> String {
    (chrono::Utc::now() + chrono::Duration::seconds(ttl_secs as i64))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// login 管道拒绝原因（REST 映射：NotConfigured→404 / BadRequest→400 /
/// InvalidCredentials→401 / Unreachable→503 / Disabled→403）。
pub enum LoginDenied {
    /// `[auth.ldap]` 未配置（能力不暴露——零漂移铁则）。
    NotConfigured,
    /// username 未过白名单/保留名（文案来自 [`user_create_validate`]）。
    BadRequest(String),
    /// LDAP 凭据无效（含空密码早拒——不依赖服务器端 unauthenticated
    /// bind 配置）。
    InvalidCredentials,
    /// LDAP 上游不可达/超时，或服务端存储层暂不可用（503 重试语义；
    /// 细节只进日志——不新增 500 臂，保本枚举对 [`crate::ldap::LdapError`]
    /// 的镜像性）。
    Unreachable,
    /// 用户被禁用（`disabled_at` 非空——拒登不自动恢复）。
    Disabled,
}

/// login 管道状态面：LDAP 验证器（`None` = 未配置 `[auth.ldap]`——
/// 管道恒 404，能力不暴露）+ Store 窄视图（users 表三法与事件落库）。
/// serve 组合根经 [`LoginCtx::new`] 装配（验证器自 `AppState.ldap_verifier`，
/// 后端自门面 `lt.store` 槽位派生）。
pub struct LoginCtx {
    pub verifier: Option<Arc<dyn LdapVerifier>>,
    pub store: Store,
}

impl LoginCtx {
    /// 从验证器与存储后端装配（serve 组合根消费；`lt.store` 槽位
    /// 派生先例——auth.rs 适配壳同法）。
    pub fn new(verifier: Option<Arc<dyn LdapVerifier>>, backend: Arc<dyn StoreBackend>) -> Self {
        Self {
            verifier,
            store: Store::from_arc(backend),
        }
    }
}

/// 建号入参校验（REST POST；UI 建号表单同口径消费）：trim + username
/// 白名单 + "default" 保留名拒绝（bootstrap 超管的固定身份名——users 行
/// 占用会造成审计/scope 归属歧义）。
pub fn user_create_validate(username: &str) -> Result<String, String> {
    let username = username.trim().to_string();
    if username.is_empty() {
        return Err("username 不能为空".to_string());
    }
    if !valid_username(&username) {
        return Err(format!(
            "username {username:?} 非法：须匹配白名单 ^[a-z0-9][a-z0-9_-]{{0,31}}$\
             （小写字母/数字开头，可含连字符与下划线，至多 32 字符）"
        ));
    }
    if username == SUPER_USER {
        return Err(format!(
            "username {username:?} 是 bootstrap 超管保留名（[server] auth_token 恒映射\
             该身份，R-M15-2）；请为账号另取用户名"
        ));
    }
    Ok(username)
}

/// login 审计事件落库（payload 只含 username + label [+ 生效 TTL 时的
/// `expires_in_secs`——**钳后有效值**，且仅当签出的 token
/// 真带到期才记（None/0/缺省不带键）：不为永久令牌记虚值]——密码
/// 三不进之审计面；actor = 登录者本人 `human:<username>`——免鉴权端点
/// 无操作者身份，身份即登录主体；失败仅 warn 不阻断——审计是旁路，主写
/// 已提交）。
async fn login_audit(
    ctx: &LoginCtx,
    kind: &str,
    username: &str,
    label: &str,
    ttl_secs: Option<u64>,
) {
    let mut payload = serde_json::json!({ "username": username, "label": label });
    if let Some(secs) = ttl_secs {
        payload["expires_in_secs"] = serde_json::json!(secs);
    }
    let e = NewEvent {
        kind: kind.to_string(),
        actor: format!("human:{username}"),
        payload,
    };
    if let Err(err) = ctx.store.events().append_event(&e).await {
        tracing::warn!(kind, error = %err, "login 审计事件落库失败（主操作已提交）");
    }
}

/// login 核心管道(REST 壳（serve `login_rest`）/ UI 表单壳
/// （serve `login_submit`）共用——三面单一实现）：成功返回
/// `(token 明文, 是否 JIT 建号)`。`ttl_secs`：0 = 永久
/// （缺省零漂移），非 0 经 [`effective_ttl`] 钳制后换算到期串——REST 壳
/// 透传 body 可选键，UI 表单流恒 0（表单无 TTL 输入位）。
///
/// 明文 token 只进返回值（REST 一次性响应 / UI 一次性 Set-Cookie），库里
/// 只落 sha256 hex；密码只进 [`crate::ldap::LdapVerifier::verify`] 的协议
/// 报文——不进日志、审计事件与错误消息。
pub async fn login_core(
    ctx: &LoginCtx,
    username: &str,
    password: &str,
    label: &str,
    ttl_secs: u64,
) -> Result<(String, bool), LoginDenied> {
    // label clamp（管道开头——三面单一入口）：审计事件与 user_tokens 行
    // 都吃 clamp 后的值（char 边界安全，不劈多字节）
    let label = truncate_chars(label, LABEL_MAX_CHARS);
    // 1. 未配置 → 404（验证器是管道的操作性依赖；配置快照与验证器在
    //    run() 同源装配、测试同源注入，二者不同时缺席）
    let Some(verifier) = ctx.verifier.as_ref() else {
        return Err(LoginDenied::NotConfigured);
    };
    // 3. 白名单先于 LDAP 外呼（组织外输入不触上游；与建号面同口径——
    //    trim、valid_username、default 保留名）
    let username = user_create_validate(username).map_err(LoginDenied::BadRequest)?;
    // 空密码早拒（InvalidCredentials 语义：空密码永不可能是有效凭证；
    // 也不给服务器端误配的 unauthenticated bind 留面）
    if password.is_empty() {
        return Err(LoginDenied::InvalidCredentials);
    }
    // 4. LDAP 验证（失败登录不记审计）
    match verifier.verify(&username, password).await {
        Ok(()) => {}
        Err(crate::ldap::LdapError::InvalidCredentials) => {
            return Err(LoginDenied::InvalidCredentials);
        }
        Err(crate::ldap::LdapError::Unreachable(detail)) => {
            tracing::warn!(error = %detail, "login: LDAP 上游不可达（将 503）");
            return Err(LoginDenied::Unreachable);
        }
    }
    // 5. users 表三分支：disabled / JIT 建号 / 继续发 token
    // TTL 生效值与到期串在分支前算好（两分支同吃）：JIT 首枚经
    // create_user（JIT 同样尊重 TTL）、既有用户经
    // issue_token——镜像形态、同一到期串
    let ttl = effective_ttl(ttl_secs);
    let expires_at = ttl.map(expires_at_rfc3339);
    let token = generate_user_token();
    let hash = sha256_hex(&token);
    let mut created = false;
    // 首枚令牌是否已随建号原子落（create_user 单事务 users 行 + 首枚
    // token，label="created"——DAO 建号语义；JIT 非竞态路径不再单独
    // issue，避免同 hash 撞 UNIQUE 或遗留无主凭证）
    let mut token_in_db = false;
    match ctx.store.users().get_user(&username).await {
        Ok(Some(u)) if u.disabled_at.is_some() => return Err(LoginDenied::Disabled),
        Ok(Some(_)) => {}
        Ok(None) => match ctx
            .store
            .users()
            .create_user(&username, &hash, false, expires_at.as_deref())
            .await
        {
            Ok(()) => {
                created = true;
                token_in_db = true;
                login_audit(ctx, USER_EVENT_CREATED, &username, label, None).await;
            }
            Err(e) => {
                // JIT 竞态（并发同 username 首登，极窄窗）：对手已建号 →
                // 转查继续发 token（响亮收口不 panic）；用户仍不存在 =
                // 真存储层错误
                match ctx.store.users().get_user(&username).await {
                    Ok(Some(u)) if u.disabled_at.is_some() => {
                        return Err(LoginDenied::Disabled);
                    }
                    Ok(Some(_)) => {}
                    _ => {
                        tracing::error!(error = %e, "login: JIT 建号失败（存储层，将 503）");
                        return Err(LoginDenied::Unreachable);
                    }
                }
            }
        },
        Err(e) => {
            tracing::error!(error = %e, "login: users 表读取失败（存储层，将 503）");
            return Err(LoginDenied::Unreachable);
        }
    }
    // 6. 发 token（既有用户与竞态败者；JIT 成功路径首枚已随建号落——
    // JIT 首枚同样带 TTL（create_user 镜像 issue_token 形态），
    // 两分支同一到期串）
    if !token_in_db {
        if let Err(e) = ctx
            .store
            .users()
            .issue_token(&username, &hash, label, expires_at.as_deref())
            .await
        {
            tracing::error!(error = %e, "login: token 签发失败（存储层，将 503）");
            return Err(LoginDenied::Unreachable);
        }
    }
    login_audit(ctx, USER_EVENT_LDAP_LOGIN, &username, label, None).await;
    // 审计 TTL 键记实际生效面（钳后值）——两分支（JIT/既有用户）的
    // token 都真带到期，不为永久令牌（None）记虚值
    login_audit(ctx, USER_EVENT_TOKEN_ISSUED, &username, label, ttl).await;
    Ok((token, created))
}
