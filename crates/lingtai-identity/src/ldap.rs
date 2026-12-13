//! LDAP 验证抽象层：[`LdapVerifier`] 单一验证面——
//! `verify(username, password) -> Result<(), LdapError>`，登录管道
//! 消费（users 表之外的旁路身份源，经装配槽注入）。
//!
//! - 生产实现 [`Ldap3Verifier`]：ldap3（rustls 栈）直绑/服务账号搜索
//!   两形态，形态互斥由 [`validate_ldap`] 启动校验守（构造期
//!   再校验一次，防绕过启动装配直接构造）；真 LDAP 服务器行为用例归
//!   容器集成锁（serve tests/ldap_real.rs），本模块测试只锚构造期校验、
//!   错误映射与 Mock 行为；
//! - 测试实现 [`MockVerifier`]：记录调用 + 可编程结果序列，登录管道
//!   单测经装配槽注入。
//!
//! 密码三不进铁则：不进日志、不进 argv、不进错误消息——
//! [`LdapError::Unreachable`] 的 String 只含连接层错误（ldap3 的
//! `LdapError` Display 不含呈递凭证；bind 凭证走协议报文，不进错误
//! 路径），本模块零 tracing 调用、本层代码不 panic（`{login}` 注入由
//! 管道序的白名单守，本层 `replace` 天然不 panic）。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, Scope, SearchEntry};

use crate::login_throttle::LoginThrottlePolicy;

/// LDAP 认证配置（`[auth.ldap]`）：两种绑定形态二选一——
/// 直绑（`dn_template` 带 `{login}` 占位，匿名免服务账号）或搜索
/// （`user_base` + `user_filter`（`{login}` 占位）定位用户 DN；
/// `service_dn`/`service_password` 为可选服务账号——双键配则同配，
/// 单缺 `service_dn` 属孤儿键（校验⑥拒）；匿名 bind/search 形态有意
/// 允许（校验③注记），由 [`validate_ldap`] 启动校验守）。全部键可缺省
/// （`url` 缺省空串，由校验①拦——配了段却没给服务器地址属配置错误，
/// 不得静默）。`login_*` 三键是登录失败限流（[`LdapCfg::login_throttle_policy`]）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LdapCfg {
    /// LDAP 服务器地址（`ldap://host:389` 或 `ldaps://host:636`）。
    pub url: String,
    /// 明文端口上协商 STARTTLS（缺省 false；`ldaps://` 下配 true 属
    /// 双重封装，校验④拒）。
    pub starttls: bool,
    /// 连接/搜索超时秒（缺省 5）。
    pub timeout_secs: u64,
    /// 直绑形态：用户 DN 模板，`{login}` 占位（如
    /// `uid={login},ou=people,dc=example,dc=com`）。
    pub dn_template: Option<String>,
    /// 服务账号搜索形态：绑定用服务账号 DN（与 `service_password`
    /// 成对——无 password 为匿名服务 bind，合法；有 password 无本键
    /// 为孤儿键，校验⑥拒）。
    pub service_dn: Option<String>,
    /// 服务账号密码。
    pub service_password: Option<String>,
    /// 用户搜索基 DN（如 `ou=people,dc=example,dc=com`）。
    pub user_base: Option<String>,
    /// 用户搜索过滤器，`{login}` 占位（如 `(uid={login})`）。
    pub user_filter: Option<String>,
    /// 登录失败限流·账号维度的阈值（窗内该账号的失败次数，跨地址）；
    /// 0 = 该维度关。缺省 10。
    pub login_max_failures_per_account: u32,
    /// 登录失败限流·地址维度的阈值（窗内该客户端地址的失败次数，跨
    /// 账号）；0 = 该维度关。缺省 30。
    pub login_max_failures_per_ip: u32,
    /// 登录失败限流的滑动窗长（秒）；阈值开着时须在 1..=86400。缺省 900。
    pub login_window_secs: u64,
}

impl Default for LdapCfg {
    fn default() -> Self {
        Self {
            url: String::new(),
            starttls: false,
            timeout_secs: 5,
            dn_template: None,
            service_dn: None,
            service_password: None,
            user_base: None,
            user_filter: None,
            login_max_failures_per_account: 10,
            login_max_failures_per_ip: 30,
            login_window_secs: 900,
        }
    }
}

impl LdapCfg {
    /// 登录失败限流的策略（`run()` 装配消费；校验⑦保证阈值开着时窗口
    /// 合法）。
    pub fn login_throttle_policy(&self) -> LoginThrottlePolicy {
        LoginThrottlePolicy {
            max_per_account: self.login_max_failures_per_account as usize,
            max_per_ip: self.login_max_failures_per_ip as usize,
            window: Duration::from_secs(self.login_window_secs),
        }
    }
}

/// LDAP 配置启动校验七条（配置错误不得静默——文案含键名与修复指引
/// 自助；serve 启动装配消费）：
/// 1. `url` 空（缺键取缺省空串——配了 `[auth.ldap]` 段却没给服务器
///    地址是最糟状态，不得静默当关闭处理）；
/// 2. `dn_template` 与 service 形态键（`service_dn`/`service_password`/
///    `user_base`/`user_filter` 任一）同配——直绑与搜索两形态二选一；
/// 3. service 形态键在场但缺 `user_base` 或 `user_filter`（两者是搜索
///    定位用户 DN 的必备键；service_dn/service_password 可缺省——匿名
///    bind/search 形态有意允许，见函数体注记）；
/// 4. `ldaps://`（大小写不敏感）且 `starttls = true`（ldaps 连接建立时已完成 TLS
///    封装，再发 STARTTLS 属双重封装冗余且多数服务器将拒）；
/// 5. 绑定形态必选一：`dn_template`（直绑）与
///    `service_dn` / `user_base`+`user_filter`（搜索两变体）均不在场 →
///    拒——只配 `url` 的退化形态每次登录恒 Unreachable（无从定位用户
///    DN），不得静默放行到运行期；
/// 6. 孤儿 `service_password`：有 password 无
///    `service_dn` → 拒——服务账号密码只与服务账号 DN 成对使用；匿名
///    形态（`service_dn` 无 password）仍合法（对称方向不放开）；
/// 7. 登录失败限流的窗口：阈值开着（任一 `login_max_failures_*` > 0）
///    时 `login_window_secs` 须在 1..=86400——0 等于出了窗立刻又能试
///    （限流形同虚设），超过一天等于事实上的永久锁定（自动到期是这条
///    限流的边界）；两个阈值都关时窗口不参与。
pub fn validate_ldap(cfg: &LdapCfg) -> Result<(), String> {
    if cfg.url.is_empty() {
        return Err("[auth.ldap] url 为空：配了 [auth.ldap] 段却未给服务器地址\
             （缺键取缺省空串）——请配置 ldap://host:389 或 \
             ldaps://host:636 后重启"
            .into());
    }
    let service_keys = [
        ("service_dn", cfg.service_dn.is_some()),
        ("service_password", cfg.service_password.is_some()),
        ("user_base", cfg.user_base.is_some()),
        ("user_filter", cfg.user_filter.is_some()),
    ];
    let service_form = service_keys.iter().any(|(_, present)| *present);
    if cfg.dn_template.is_some() && service_form {
        return Err("[auth.ldap] dn_template 与 service 搜索形态键\
             （service_dn/service_password/user_base/user_filter）同配：\
             直绑与搜索两形态二选一——直绑只留 dn_template，搜索则删除\
             dn_template 并配齐 user_base/user_filter（service_dn/\
             service_password 为可选服务账号，配则两键同配）；请修正后重启"
            .into());
    }
    if service_form {
        let missing: Vec<&str> = service_keys
            .iter()
            .filter(|(key, present)| !present && (*key == "user_base" || *key == "user_filter"))
            .map(|(key, _)| *key)
            .collect();
        if !missing.is_empty() {
            // 只强制 user_base/user_filter（搜索定位用户 DN 的必备键）；
            // service_dn/service_password 可缺省——匿名搜索形态有意
            // 允许（user_base + filter 无 service_dn 可跑匿名 search、
            // service_dn 无 password 可匿名服务 bind，两键配则同配）。
            return Err(format!(
                "[auth.ldap] service 搜索形态缺 {missing:?}：\
                 user_base 与 user_filter 是搜索定位用户 DN 的必备键，\
                 两者不可缺；service_dn/service_password 可缺省（匿名\
                 bind/search 形态，两键需同配为服务账号）；请补齐后重启"
            ));
        }
    }
    if cfg.url.to_ascii_lowercase().starts_with("ldaps://") && cfg.starttls {
        // scheme 判断大小写不敏感——RFC 3986 scheme 大小写不敏感
        //（ldap3/url 解析侧 scheme 归一小写；校验侧同口径，大写
        // 形态同拦）
        return Err(
            "[auth.ldap] url 为 ldaps:// 且 starttls = true：ldaps 在连接\
             建立时已完成 TLS 封装，再发 STARTTLS 属双重封装冗余（多数\
             服务器将拒）。两选一：ldaps:// 配 starttls = false，或 \
             ldap:// 配 starttls = true；请修正后重启"
                .into(),
        );
    }
    // 规则⑤：绑定形态必选一——直绑（dn_template）
    // 或搜索（service_dn，或匿名 user_base+user_filter）至少一者在场。
    // 只配 url 的形态无从定位用户 DN（每次登录恒 Unreachable），属
    // 「配了段却等于没配」的最糟状态，启动即拒（规则①同族）。
    let search_form_ready =
        cfg.service_dn.is_some() || (cfg.user_base.is_some() && cfg.user_filter.is_some());
    if cfg.dn_template.is_none() && !search_form_ready {
        return Err("[auth.ldap] 未配置任何绑定形态：dn_template（直绑）或 \
             user_base+user_filter（搜索；service_dn/service_password 为\
             可选服务账号）至少配一者——只配 url 无从定位用户 DN，每次\
             登录都将 Unreachable；请补齐后重启"
            .into());
    }
    // 规则⑥：孤儿 service_password——密码只与
    // 服务账号 DN 成对使用；匿名形态 = service_dn 无 password（合法，
    // 规则③注记），反向（有 password 无 service_dn）是配置残迹，拒。
    if cfg.service_password.is_some() && cfg.service_dn.is_none() {
        return Err("[auth.ldap] service_password 无 service_dn（孤儿键）：服务\
             账号密码只与服务账号 DN 成对使用——匿名搜索形态请删除\
             service_password，配服务账号则补 service_dn；请修正后重启"
            .into());
    }
    // 规则⑦：限流窗口（两个阈值都关时不参与——窗口多少都无所谓）
    let throttle_on = cfg.login_max_failures_per_account > 0 || cfg.login_max_failures_per_ip > 0;
    if throttle_on && !(1..=86_400).contains(&cfg.login_window_secs) {
        return Err(format!(
            "[auth.ldap] login_window_secs = {} 非法：登录失败限流的阈值开着\
             （login_max_failures_per_account / login_max_failures_per_ip 任一大于 0）\
             时窗口须在 1..=86400 秒——0 等于不限流，超过一天等于永久锁定；\
             要关限流请把两个阈值都配 0。请修正后重启",
            cfg.login_window_secs
        ));
    }
    Ok(())
}

/// RFC 4511 结果码：invalidCredentials（凭证错——用户可感知，换
/// 用户名/密码重试）。
const LDAP_INVALID_CREDENTIALS: u32 = 49;

/// LDAP 验证错误：两态穷尽——凭证错与不可达（服务端
/// 问题，管理员看 [`LdapError::Unreachable`] 内文定位）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LdapError {
    /// 凭证无效（用户 bind 结果码 49；搜索形态零/多命中同罪——多命中
    /// 不猜选账号）。
    InvalidCredentials,
    /// 服务器不可达/超时/其余错误。内文来自连接层错误串或结果码描述，
    /// 客户端侧不注入凭证（密码三不进铁则——服务器侧回文原样透传，
    /// 不代其作承诺）。
    Unreachable(String),
}

/// LDAP 验证面：`Ok(())` = 凭证有效。实现方保证不
/// panic（`username` 已过登录管道白名单；本 trait 是防线内侧的
/// 唯一 LDAP 出口）。
#[async_trait::async_trait]
pub trait LdapVerifier: Send + Sync {
    async fn verify(&self, username: &str, password: &str) -> Result<(), LdapError>;
}

/// 生产验证器（ldap3 0.12，rustls 栈）：`[auth.ldap]` 两形态二选一——
/// 直绑（`dn_template` 的 `{login}` 占位替换后 bind）或服务账号搜索
/// （先服务 bind 再按 `user_base` + `user_filter` 定位唯一用户 DN 后
/// bind）。字段快照自 [`LdapCfg`]（构造后与配置解耦——运行中改配置
/// 不影响已装配验证器）。
pub struct Ldap3Verifier {
    url: String,
    starttls: bool,
    timeout: Duration,
    /// 直绑形态：DN 模板（`{login}` 占位）。`Some` 即直绑。
    dn_template: Option<String>,
    /// 搜索形态：服务账号 DN 与密码——**双 `Some` 才做服务 bind**，
    /// 任一缺省即匿名 search（有意允许的形态，裁定见
    /// [`validate_ldap`] 第③条）。
    service_dn: Option<String>,
    service_password: Option<String>,
    user_base: String,
    user_filter: String,
}

/// 手写 Debug（密码三不进铁则的 Debug 面）：`service_password` 打码
/// 为 `"***"`——derive 会原样打印凭证，而测试断言依赖 `unwrap_err()`
/// 的 Ok 侧 Debug（仅形态字段，无敏感值）。
impl std::fmt::Debug for Ldap3Verifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ldap3Verifier")
            .field("url", &self.url)
            .field("starttls", &self.starttls)
            .field("timeout", &self.timeout)
            .field("dn_template", &self.dn_template)
            .field("service_dn", &self.service_dn)
            .field(
                "service_password",
                &self.service_password.as_ref().map(|_| "***"),
            )
            .field("user_base", &self.user_base)
            .field("user_filter", &self.user_filter)
            .finish()
    }
}

impl Ldap3Verifier {
    /// 由 [`LdapCfg`] 构造（`run()` 装配面在启动校验后调用）：
    /// 构造期复跑 [`validate_ldap`] 六条——未过校验的配置
    /// 返回 `Err`（与启动报错同源同文案；防绕过启动装配直接构造的
    /// 编程错误）。`timeout_secs` 钳 ≥1（0 秒 = 恒超时的坏配置，
    /// `[ingest] interval_secs` 先例——消费点钳制不报错）。
    pub fn new(cfg: &LdapCfg) -> anyhow::Result<Self> {
        validate_ldap(cfg).map_err(anyhow::Error::msg)?;
        Ok(Self {
            url: cfg.url.clone(),
            starttls: cfg.starttls,
            timeout: Duration::from_secs(cfg.timeout_secs.max(1)),
            dn_template: cfg.dn_template.clone(),
            service_dn: cfg.service_dn.clone(),
            service_password: cfg.service_password.clone(),
            user_base: cfg.user_base.clone().unwrap_or_default(),
            user_filter: cfg.user_filter.clone().unwrap_or_default(),
        })
    }

    /// 搜索形态：定位用户 DN。服务账号双键在场先服务 bind（失败 →
    /// [`LdapError::Unreachable`]：服务凭证是部署配置问题，用户不为
    /// 它买单，不映射 InvalidCredentials）；任一缺省跳过 bind 直接
    /// 匿名 search。零/多命中 → [`LdapError::InvalidCredentials`]
    /// （多命中 = filter 不够精确，不猜选账号）。
    async fn search_user_dn(&self, ldap: &mut Ldap, username: &str) -> Result<String, LdapError> {
        if let (Some(dn), Some(pw)) = (&self.service_dn, &self.service_password) {
            let res = ldap.simple_bind(dn, pw).await.map_err(map_ldap_err)?;
            if res.rc != 0 {
                return Err(LdapError::Unreachable(format!(
                    "服务账号 bind 失败（结果码 {}）：检查 service_dn/service_password",
                    res.rc
                )));
            }
        }
        let filter = self.user_filter.replace("{login}", username);
        let (entries, _res) = ldap
            .search(&self.user_base, Scope::Subtree, &filter, ["dn"])
            .await
            .map_err(map_ldap_err)?
            .success()
            .map_err(map_ldap_err)?;
        if entries.len() != 1 {
            // 零命中 = 用户不存在；多命中 = filter 不够精确（同名多账号）
            return Err(LdapError::InvalidCredentials);
        }
        Ok(SearchEntry::construct(entries.into_iter().next().expect("上方已判唯一命中")).dn)
    }
}

#[async_trait::async_trait]
impl LdapVerifier for Ldap3Verifier {
    async fn verify(&self, username: &str, password: &str) -> Result<(), LdapError> {
        // timeout 罩全段（连接 + 服务 bind + search + 用户 bind——一次
        // 验证一个整体期限，慢速攻击无分段续命窗口）；到期 future 被
        // drop，连接随驱动任务关闭，无泄漏
        let outcome = tokio::time::timeout(self.timeout, async {
            let settings = LdapConnSettings::new()
                .set_starttls(self.starttls)
                .set_conn_timeout(self.timeout);
            let (conn, mut ldap) = LdapConnAsync::with_settings(settings, &self.url)
                .await
                .map_err(map_ldap_err)?;
            ldap3::drive!(conn);
            // 用户 DN：直绑 = 模板替换；搜索 = 服务 bind（可匿名）+ 唯一命中
            let dn = match &self.dn_template {
                Some(tpl) => tpl.replace("{login}", username),
                None => self.search_user_dn(&mut ldap, username).await?,
            };
            let res = ldap
                .simple_bind(&dn, password)
                .await
                .map_err(map_ldap_err)?;
            // 验证结果已定，优雅收尾 best-effort（失败不影响结论）
            let _ = ldap.unbind().await;
            bind_outcome(res)
        })
        .await;
        outcome.map_err(|_| {
            LdapError::Unreachable(format!(
                "LDAP 验证超时（{}s 内未完成）",
                self.timeout.as_secs()
            ))
        })?
    }
}

/// 连接层错误 → [`LdapError::Unreachable`]（密码三不进铁则：ldap3 的
/// `LdapError` Display 只含连接/协议层信息，bind 凭证走协议报文不进
/// 错误路径）。
fn map_ldap_err(e: ldap3::LdapError) -> LdapError {
    LdapError::Unreachable(e.to_string())
}

/// 用户 bind 结果码三态映射：0 = Ok；49（invalidCredentials）=
/// [`LdapError::InvalidCredentials`]；其余码 = [`LdapError::Unreachable`]
/// （服务器明确拒绝但非凭证错——如繁忙/不愿处理；内文只含码与服务器
/// 文本，无凭证）。
fn bind_outcome(res: ldap3::LdapResult) -> Result<(), LdapError> {
    match res.rc {
        0 => Ok(()),
        LDAP_INVALID_CREDENTIALS => Err(LdapError::InvalidCredentials),
        rc => Err(LdapError::Unreachable(format!(
            "LDAP bind 被服务器拒绝（结果码 {rc}：{}）",
            res.text.trim()
        ))),
    }
}

/// 测试 Mock：记录每次 `verify` 的 `(username, password)` 快照 +
/// 可编程结果序列（[`MockVerifier::script`] 压入按 FIFO 弹出；耗尽后
/// 恒 `Ok(())`——「默认放行」便于多用例只编排个别失败）；登录管道
/// 单测经装配槽注入。
#[derive(Default)]
pub struct MockVerifier {
    /// 调用记录（呈递凭证快照——测试断言面，不外泄）。
    pub calls: Mutex<Vec<(String, String)>>,
    scripted: Mutex<VecDeque<Result<(), LdapError>>>,
}

impl MockVerifier {
    pub fn new() -> Self {
        Self::default()
    }

    /// 压入一次可编程结果（按调用序消费）。
    pub fn script(&self, r: Result<(), LdapError>) {
        self.scripted
            .lock()
            .expect("Mock scripted 锁中毒（测试进程内不应发生）")
            .push_back(r);
    }

    /// 已记录调用快照。
    pub fn recorded(&self) -> Vec<(String, String)> {
        self.calls
            .lock()
            .expect("Mock calls 锁中毒（测试进程内不应发生）")
            .clone()
    }
}

#[async_trait::async_trait]
impl LdapVerifier for MockVerifier {
    async fn verify(&self, username: &str, password: &str) -> Result<(), LdapError> {
        self.calls
            .lock()
            .expect("Mock calls 锁中毒（测试进程内不应发生）")
            .push((username.to_string(), password.to_string()));
        self.scripted
            .lock()
            .expect("Mock scripted 锁中毒（测试进程内不应发生）")
            .pop_front()
            .unwrap_or(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// 直绑形态合法配置（测试共用）。
    fn direct_cfg() -> LdapCfg {
        LdapCfg {
            url: "ldap://ldap.example.com:389".into(),
            dn_template: Some("uid={login},ou=people,dc=example,dc=com".into()),
            ..LdapCfg::default()
        }
    }

    /// 搜索形态合法配置（service 四键齐全）。
    fn search_cfg() -> LdapCfg {
        LdapCfg {
            url: "ldap://ldap.example.com:389".into(),
            service_dn: Some("cn=lingtai,ou=apps,dc=example,dc=com".into()),
            service_password: Some("change-me".into()),
            user_base: Some("ou=people,dc=example,dc=com".into()),
            user_filter: Some("(uid={login})".into()),
            ..LdapCfg::default()
        }
    }

    /// Mock 行为：记录调用（含呈递凭证快照）+ 可编程结果按序弹出 +
    /// 耗尽后恒 Ok。
    #[tokio::test]
    async fn mock_verifier_records_calls_and_scripts_results() {
        let m = MockVerifier::new();
        m.script(Err(LdapError::InvalidCredentials));
        m.script(Err(LdapError::Unreachable("boom".into())));
        assert_eq!(
            m.verify("alice", "pw1").await,
            Err(LdapError::InvalidCredentials)
        );
        assert_eq!(
            m.verify("bob", "pw2").await,
            Err(LdapError::Unreachable("boom".into()))
        );
        assert_eq!(m.verify("carol", "pw3").await, Ok(()), "耗尽后默认放行");
        assert_eq!(
            m.recorded(),
            vec![
                ("alice".into(), "pw1".into()),
                ("bob".into(), "pw2".into()),
                ("carol".into(), "pw3".into()),
            ]
        );
    }

    /// trait object 形态可用（装配槽类型是 `Arc<dyn LdapVerifier>`）。
    #[tokio::test]
    async fn mock_verifier_usable_as_trait_object() {
        let v: Arc<dyn LdapVerifier> = Arc::new(MockVerifier::new());
        assert!(v.verify("u", "p").await.is_ok());
    }

    /// 登录失败限流三键的缺省值与策略映射（两个阈值都配 0 = 关）。
    #[test]
    fn login_throttle_keys_default_and_map_to_the_policy() {
        let cfg = direct_cfg();
        let policy = cfg.login_throttle_policy();
        assert_eq!(policy.max_per_account, 10, "账号维度缺省 10 次");
        assert_eq!(policy.max_per_ip, 30, "地址维度缺省 30 次");
        assert_eq!(policy.window, Duration::from_secs(900), "窗缺省 15 分钟");
        let off = LdapCfg {
            login_max_failures_per_account: 0,
            login_max_failures_per_ip: 0,
            login_window_secs: 60,
            ..direct_cfg()
        };
        let policy = off.login_throttle_policy();
        assert_eq!((policy.max_per_account, policy.max_per_ip), (0, 0));
        assert_eq!(policy.window, Duration::from_secs(60));
    }

    /// 规则⑦：阈值开着时窗口须在 1..=86400，报错指名键；两个阈值都关
    /// 时窗口不参与；只关一个维度不算关。
    #[test]
    fn login_window_is_bounded_while_a_threshold_is_on() {
        for window in [0, 86_401] {
            let cfg = LdapCfg {
                login_window_secs: window,
                ..direct_cfg()
            };
            let err = validate_ldap(&cfg).unwrap_err();
            assert!(err.contains("login_window_secs"), "{window}：{err}");
            let only_ip = LdapCfg {
                login_max_failures_per_account: 0,
                ..cfg.clone()
            };
            assert!(validate_ldap(&only_ip).is_err(), "只关账号维度时窗口仍参与");
        }
        for window in [1, 900, 86_400] {
            assert!(
                validate_ldap(&LdapCfg {
                    login_window_secs: window,
                    ..direct_cfg()
                })
                .is_ok(),
                "{window} 是合法窗口"
            );
        }
        let off = LdapCfg {
            login_max_failures_per_account: 0,
            login_max_failures_per_ip: 0,
            login_window_secs: 0,
            ..direct_cfg()
        };
        assert!(validate_ldap(&off).is_ok(), "两个阈值都关时窗口不参与");
    }

    /// `Ldap3Verifier::new` 构造期校验：①至④未过各一例返回 Err（⑤⑥见 serve 启动校验测试用例）（与
    /// [`validate_ldap`] 同源——绕过启动装配直接构造是编程错误）。
    #[test]
    fn ldap3_verifier_new_rejects_unvalidated_configs() {
        // ① url 空
        let err = Ldap3Verifier::new(&LdapCfg {
            dn_template: Some("uid={login},dc=example,dc=com".into()),
            ..LdapCfg::default()
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("url"), "① 报错指名 url：{err}");
        // ② dn_template 与 service 键同配
        let err = Ldap3Verifier::new(&LdapCfg {
            url: "ldap://ldap.example.com".into(),
            dn_template: Some("uid={login},dc=example,dc=com".into()),
            service_dn: Some("cn=lingtai,dc=example,dc=com".into()),
            service_password: Some("change-me".into()),
            user_base: Some("ou=people,dc=example,dc=com".into()),
            user_filter: Some("(uid={login})".into()),
            ..LdapCfg::default()
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("dn_template"), "② 报错指名 dn_template：{err}");
        // ③ 搜索形态缺 user_base / user_filter
        let err = Ldap3Verifier::new(&LdapCfg {
            url: "ldap://ldap.example.com".into(),
            service_dn: Some("cn=lingtai,dc=example,dc=com".into()),
            service_password: Some("change-me".into()),
            user_filter: Some("(uid={login})".into()),
            ..LdapCfg::default()
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("user_base"), "③ 缺 base 报错指名：{err}");
        // ④ ldaps:// 且 starttls
        let err = Ldap3Verifier::new(&LdapCfg {
            url: "ldaps://ldap.example.com:636".into(),
            starttls: true,
            dn_template: Some("uid={login},dc=example,dc=com".into()),
            ..LdapCfg::default()
        })
        .unwrap_err()
        .to_string();
        assert!(err.contains("starttls"), "④ 报错指名 starttls：{err}");
    }

    /// 合法两形态构造 Ok；timeout 钳 ≥1（0 秒 = 恒超时坏配置）。
    #[test]
    fn ldap3_verifier_new_accepts_valid_forms() {
        assert!(Ldap3Verifier::new(&direct_cfg()).is_ok(), "直绑形态合法");
        assert!(Ldap3Verifier::new(&search_cfg()).is_ok(), "搜索形态合法");
        let v = Ldap3Verifier::new(&LdapCfg {
            timeout_secs: 0,
            ..direct_cfg()
        })
        .expect("timeout_secs = 0 钳 1 不报错");
        assert_eq!(v.timeout, Duration::from_secs(1));
    }

    /// 错误映射：连接层错误的 Display 不含密码（密码三不进之错误消息面）。
    #[test]
    fn unreachable_error_message_carries_no_credentials() {
        let e = map_ldap_err(ldap3::LdapError::Io {
            source: std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "connection refused by peer",
            ),
        });
        let LdapError::Unreachable(msg) = e else {
            panic!("连接层错误应映射 Unreachable：{e:?}");
        };
        assert!(msg.contains("connection refused"), "内文保留原因：{msg}");
        assert!(!msg.contains("sekret"), "内文不得含密码：{msg}");
    }

    /// bind 结果码三态：0 = Ok；49 = InvalidCredentials；其余 =
    /// Unreachable（内文只含码与服务器文本，无凭证）。
    #[test]
    fn bind_outcome_maps_result_codes() {
        use ldap3::LdapResult;
        let mk = |rc: u32| LdapResult {
            rc,
            matched: String::new(),
            text: String::new(),
            refs: vec![],
            ctrls: vec![],
        };
        assert_eq!(bind_outcome(mk(0)), Ok(()));
        assert_eq!(
            bind_outcome(mk(LDAP_INVALID_CREDENTIALS)),
            Err(LdapError::InvalidCredentials)
        );
        let err = bind_outcome(mk(51)).unwrap_err();
        let LdapError::Unreachable(msg) = err else {
            panic!("非 49 拒绝码应映射 Unreachable：{err:?}");
        };
        assert!(msg.contains("51"), "内文含结果码：{msg}");
    }

    /// 真连接错误路径（无服务器——容器真跑行为归集成锁；此处只锚
    /// 编排不 panic、错误两态、内文无密码）：不可达端口 → Unreachable。
    #[tokio::test]
    async fn verify_unreachable_server_maps_to_unreachable_without_credentials() {
        let v = Ldap3Verifier::new(&LdapCfg {
            // 127.0.0.1:1 保留端口，本机必连接拒绝（无监听）
            url: "ldap://127.0.0.1:1".into(),
            timeout_secs: 3,
            dn_template: Some("uid={login},dc=example,dc=com".into()),
            ..LdapCfg::default()
        })
        .expect("直绑形态合法");
        let err = v
            .verify("alice", "super-secret-pw")
            .await
            .expect_err("连接拒绝应报 Unreachable");
        let LdapError::Unreachable(msg) = err else {
            panic!("连接层失败应映射 Unreachable：{err:?}");
        };
        assert!(
            !msg.contains("super-secret-pw"),
            "错误内文不得含密码：{msg}"
        );
    }
}
