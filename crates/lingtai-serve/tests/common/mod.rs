//! serve 集成测试公共夹具（M22，spec §12.18 R-M22-5）：M18 的
//! `authed_test_app`（tests/serve.rs）与 tests/users.rs 的 `test_app`
//! 同形重复，抽公共 helper——生产形态 AppState + DB 双源身份表（bootstrap
//! 超管 + users 表，[`lingtai_serve::auth::AuthIdentities::db_backed`]），
//! 返回与 AppState 共享同一 `Arc<Lingtai>` 的带鉴权 router。bootstrap
//! token 入参化（两消费点沿各自原值——纯重构零行为）。

use std::path::Path;
use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_serve::auth::AuthIdentities;
use lingtai_serve::{AppState, build_router_with_identities};

/// 带鉴权测试 router（tests/users.rs 同款生产形态）：`bootstrap_token`
/// 即 serve `[server] auth_token` 的等价入参（建号通道的超管凭证）。
pub(crate) fn authed_test_app(dir: &Path, bootstrap_token: &str) -> (axum::Router, Arc<Lingtai>) {
    let lt = Arc::new(Lingtai::open(dir).unwrap());
    let backend = Arc::new(DirectBackend {
        lt: Arc::clone(&lt),
        default_scope: "personal:default".into(),
        owner: "default".into(),
    });
    let state = AppState {
        lt: Arc::clone(&lt),
        governance: lingtai_serve::governance::GovernanceGate::default(),
        l0: lingtai_serve::l0::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
        },
    };
    let ids = AuthIdentities::db_backed(Some(bootstrap_token.into()), Arc::clone(&lt));
    (build_router_with_identities(state, Some(ids)), lt)
}
