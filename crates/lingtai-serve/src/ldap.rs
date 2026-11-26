//! LDAP 验证抽象层（M50 Task 3）：[`LdapVerifier`] 单一验证面——
//! `verify(username, password) -> Result<(), LdapError>`，Task 4 认证
//! 管道消费（登录路径 users 表之外的旁路身份源，经 AppState 的
//! `ldap_verifier` 字段注入）。
//!
//! - 生产实现 [`Ldap3Verifier`]：ldap3（rustls 栈）直绑/服务账号搜索
//!   两形态，形态互斥由 [`crate::validate_ldap`] 启动校验守（构造期
//!   再校验一次，防绕过启动装配直接构造）；真 LDAP 服务器行为用例归
//!   Task 9 容器矩阵，本模块测试只锚构造期校验、错误映射与 Mock 行为；
//! - 测试实现 [`MockVerifier`]：记录调用 + 可编程结果序列，Task 4 起
//!   注入 AppState 做认证管道单测。
//!
//! 密码三不进铁则（M50）：不进日志、不进 argv、不进错误消息——
//! [`LdapError::Unreachable`] 的 String 只含连接层错误（ldap3 的
//! `LdapError` Display 不含呈递凭证；bind 凭证走协议报文，不进错误
//! 路径），本模块零 tracing 调用、本层代码不 panic（`{login}` 注入由
//! Task 4 管道序的白名单守，本层 `replace` 天然不 panic）。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, Scope, SearchEntry};

use crate::LdapCfg;

/// RFC 4511 结果码：invalidCredentials（凭证错——用户可感知，换
/// 用户名/密码重试）。
const LDAP_INVALID_CREDENTIALS: u32 = 49;

/// LDAP 验证错误（M50 Task 3）：两态穷尽——凭证错与不可达（服务端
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

/// LDAP 验证面（M50 Task 3）：`Ok(())` = 凭证有效。实现方保证不
/// panic（`username` 已过 Task 4 管道白名单；本 trait 是防线内侧的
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
    /// [`crate::validate_ldap`] 第③条）。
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
    /// 构造期复跑 [`crate::validate_ldap`] 六条——未过校验的配置
    /// 返回 `Err`（与启动报错同源同文案；防绕过启动装配直接构造的
    /// 编程错误）。`timeout_secs` 钳 ≥1（0 秒 = 恒超时的坏配置，
    /// `[ingest] interval_secs` 先例——消费点钳制不报错）。
    pub fn new(cfg: &LdapCfg) -> anyhow::Result<Self> {
        crate::validate_ldap(cfg).map_err(anyhow::Error::msg)?;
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

/// 测试 Mock（M50 Task 3；Task 4 起认证管道单测经 AppState 注入）：
/// 记录每次 `verify` 的 `(username, password)` 快照 + 可编程结果序列
/// （[`MockVerifier::script`] 压入按 FIFO 弹出，耗尽后恒 `Ok(())`——
/// 「默认放行」便于多用例只编排个别失败）。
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

    /// trait object 形态可用（AppState 挂的是 `Arc<dyn LdapVerifier>`，
    /// Task 4 注入口子）。
    #[tokio::test]
    async fn mock_verifier_usable_as_trait_object() {
        let v: Arc<dyn LdapVerifier> = Arc::new(MockVerifier::new());
        assert!(v.verify("u", "p").await.is_ok());
    }

    /// `Ldap3Verifier::new` 构造期校验：①至④未过各一例返回 Err（⑤⑥见 lib.rs 用例）（与
    /// [`crate::validate_ldap`] 同源——绕过启动装配直接构造是编程错误）。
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

    /// 真连接错误路径（无服务器——非 Task 9 容器矩阵，只锚编排不
    /// panic、错误两态、内文无密码）：不可达端口 → Unreachable。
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
