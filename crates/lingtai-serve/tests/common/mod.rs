//! serve 集成测试公共夹具（M22，spec §12.18 R-M22-5）：M18 的
//! `authed_test_app`（tests/serve.rs）与 tests/users.rs 的 `test_app`
//! 同形重复，抽公共 helper——生产形态 AppState + DB 双源身份表（bootstrap
//! 超管 + users 表，[`lingtai_serve::auth::AuthIdentities::db_backed`]），
//! 返回与 AppState 共享同一 `Arc<Lingtai>` 的带鉴权 router。bootstrap
//! token 入参化（两消费点沿各自原值——纯重构零行为）。
//!
//! M50 Task 4 加 `ldap_test_app`：`authed_test_app` 同生产形态 + AppState
//! 注入 `MockVerifier` 与 `[auth.ldap]` 配置快照 + 身份表开 ldap login
//! 放行位（`run()` 装配的同构注入——tests/ldap_login.rs 消费）。
//!
//! M50 Task 9 加 `ldap_verifier_test_app`（`ldap_test_app` 的泛化底座，
//! 验证器入参为 `Arc<dyn LdapVerifier>`）：真库用例 tests/ldap_real.rs 经
//! 此注入生产 `Ldap3Verifier`（Mock 是其同位替身——夹具不关心实现）。
//!
//! M93 Task 11 加 `DataDir`（测试数据目录守卫）：原 26 个测试文件各自
//! 本地定义的同形副本归一上移（M89-F6 跟进，纯重构零行为）。

use std::path::Path;
use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::auth::AuthIdentities;
use lingtai_serve::{AppState, build_router_with_identities};

/// 带鉴权测试 router（tests/users.rs 同款生产形态）：`bootstrap_token`
/// 即 serve `[server] auth_token` 的等价入参（建号通道的超管凭证）。
///
/// `#[allow(dead_code)]`：共享夹具模块按测试二进制各编译一份，消费是
/// per-binary subset（ldap_real 只用 ldap 系夹具）——同
/// [`ldap_test_app`] 的既有豁免理由。
#[allow(dead_code)]
pub(crate) fn authed_test_app(dir: &Path, bootstrap_token: &str) -> (axum::Router, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        lt: Arc::clone(&lt),
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        oauth: None,
    };
    let ids = AuthIdentities::db_backed(Some(bootstrap_token.into()), Arc::clone(&lt));
    (build_router_with_identities(state, Some(ids)), lt)
}

/// LDAP login 测试 router（M50 Task 4）：[`authed_test_app`] 的生产形态，
/// 加 AppState 注入 `MockVerifier`（trait object 形态，`run()` 的
/// `Ldap3Verifier` 同位）与 `[auth.ldap]` 配置快照 + 身份表开 ldap
/// login 放行位（生产 `run()` 由 ldap 段在场同源开）。`verifier` 入参
/// 共享 `Arc`——测试侧先 script 后断言 recorded。
///
/// `#[allow(dead_code)]`：本模块按测试二进制各编译一份，消费方仅
/// users / ldap_login 两 binary——其余 binary 视作死码（共享夹具模块的
/// 固有形态；lingtai-cli `cfg_attr(not(test), allow(dead_code))` 同款豁免）。
#[allow(dead_code)]
#[allow(clippy::type_complexity)]
pub(crate) fn ldap_test_app(
    dir: &Path,
    bootstrap_token: &str,
    ldap: lingtai_serve::LdapCfg,
    verifier: std::sync::Arc<lingtai_serve::ldap::MockVerifier>,
) -> (axum::Router, Arc<Lingtai>) {
    ldap_verifier_test_app(dir, bootstrap_token, ldap, verifier)
}

/// [`ldap_test_app`] 的泛化底座（M50 Task 9）：验证器入参直接是
/// `Arc<dyn LdapVerifier>`——真库用例（tests/ldap_real.rs）注入生产
/// `Ldap3Verifier`，Mock 用例注入 `MockVerifier`，装配面一字不差。
///
/// `#[allow(dead_code)]` 同上（消费方是测试二进制 subset 的固有形态）。
#[allow(dead_code)]
pub(crate) fn ldap_verifier_test_app(
    dir: &Path,
    bootstrap_token: &str,
    ldap: lingtai_serve::LdapCfg,
    verifier: std::sync::Arc<dyn lingtai_serve::ldap::LdapVerifier>,
) -> (axum::Router, Arc<Lingtai>) {
    ldap_verifier_test_app_with(dir, bootstrap_token, ldap, verifier, false)
}

/// [`ldap_verifier_test_app`] 的 cookie_secure 位变体（M54 Task 3
/// SEC-3）：身份表加开 cookie Secure 位（生产 `run()` 由
/// `[server] cookie_secure` 同源开）——表单登录流 Set-Cookie 追加
/// `; Secure` 断言用（tests/ldap_login.rs 消费）。
#[allow(dead_code)]
pub(crate) fn ldap_verifier_test_app_with(
    dir: &Path,
    bootstrap_token: &str,
    ldap: lingtai_serve::LdapCfg,
    verifier: std::sync::Arc<dyn lingtai_serve::ldap::LdapVerifier>,
    cookie_secure: bool,
) -> (axum::Router, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
    let state = AppState {
        lt: Arc::clone(&lt),
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
        },
        ldap: Some(ldap),
        ldap_verifier: Some(verifier),
        rate_limiter: None,
        oauth: None,
    };
    let ids = AuthIdentities::db_backed(Some(bootstrap_token.into()), Arc::clone(&lt))
        .with_ldap_login()
        .with_cookie_secure(cookie_secure);
    (build_router_with_identities(state, Some(ids)), lt)
}

/// 测试数据目录守卫（M93-T11 上移）：tantivy 收尾线程异步，TempDir 一次
/// 性 remove_dir_all 会撞 ENOTEMPTY——小步重试清理（40 次 × 25ms；原
/// 26 处本地副本逐字同形，governance.rs 的 `-> Self` 与 conflicts.rs 系
/// 的 `Duration` 短名仅为路径限定差异，行为零差异）。
///
/// `#[allow(dead_code)]`：共享夹具模块按测试二进制各编译一份，消费是
/// per-binary subset——同 [`authed_test_app`] 的既有豁免理由。
#[allow(dead_code)]
pub(crate) struct DataDir {
    inner: Option<tempfile::TempDir>,
}

impl DataDir {
    #[allow(dead_code)]
    pub(crate) fn new() -> DataDir {
        DataDir {
            inner: Some(tempfile::tempdir().unwrap()),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn path(&self) -> &Path {
        self.inner.as_ref().unwrap().path()
    }
}

impl Drop for DataDir {
    fn drop(&mut self) {
        let p = self.inner.take().unwrap().keep();
        for attempt in 0..40 {
            match std::fs::remove_dir_all(&p) {
                Ok(()) => return,
                Err(e) if attempt == 39 => {
                    eprintln!("DataDir 清理 40 次重试后仍失败（{e}）：{p:?}")
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(25)),
            }
        }
    }
}
