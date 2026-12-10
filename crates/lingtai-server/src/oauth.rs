//! OAuth AS 适配壳：内芯（状态机 + 端点组 + 配置段）整体在
//! lingtai-identity::oauth，本模块驻留三件：
//!
//! **适配壳 [`OAuthState`]**：门面构造签名保持 `Arc<AuthIdentities>`
//! （serve auth 壳类型——组合根装配面与 tests/ 夹具零改，auth.rs 壳同
//! 法）；内芯经 Deref 透传（cfg/identities/codes/now 断言面同实例共享）。
//!
//! **子路由状态装配 [`ctx`]**：identity 端点组状态面
//! [`lingtai_identity::oauth::OAuthCtx`]（store 窄视图 + oauth 运行态）
//! 自 serve AppState 派生——identity 不依赖 server，状态面在组合根
//! 侧接线（lib.rs 装配面经子路由 `with_state` 装填）。
//!
//! **re-export**：`OAuthCfg`/`validate_oauth` 与端点组 handler——lib.rs
//! 装配/挂载面与 tests/ 的 `serve::oauth` 路径零改。

use std::sync::Arc;

use crate::AppState;

pub use lingtai_identity::oauth::{
    OAuthCfg, authorize_get, authorize_post, consent_info, register, token, validate_oauth,
    well_known_as, well_known_rs,
};

/// OAuth 运行态适配壳：构造签名保持（identities = serve auth 壳类型，
/// 内芯经 `identity_core` 浅 clone 共享 store 与 bootstrap 表），状态机
/// 与授权码内存态在 lingtai-identity；Deref 透传 `cfg`/`identities`/
/// `codes`/`now`。
pub struct OAuthState {
    pub(crate) inner: Arc<lingtai_identity::oauth::OAuthState>,
}

impl OAuthState {
    pub fn new(cfg: OAuthCfg, identities: Arc<crate::auth::AuthIdentities>) -> Self {
        Self {
            inner: Arc::new(lingtai_identity::oauth::OAuthState::new(
                cfg,
                Arc::new(identities.identity_core()),
            )),
        }
    }
}

impl std::ops::Deref for OAuthState {
    type Target = lingtai_identity::oauth::OAuthState;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// oauth 端点组状态面装配：store 窄视图自门面槽位派生（`Arc<dyn
/// StoreBackend>` 指针递增），oauth 运行态经壳内芯 Arc 同实例共享
/// （codes/now/cfg 与 AppState 持有的壳同源）；lib.rs 装配面子路由
/// `with_state` 装填消费。
pub(crate) fn ctx(s: &AppState) -> lingtai_identity::oauth::OAuthCtx {
    lingtai_identity::oauth::OAuthCtx {
        store: lingtai_store::Store::from_arc(Arc::clone(&s.lt.store)),
        oauth: s.oauth.as_ref().map(|sh| Arc::clone(&sh.inner)),
    }
}
