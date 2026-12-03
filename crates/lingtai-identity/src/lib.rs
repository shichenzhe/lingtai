//! 身份域 crate：请求身份上下文（AuthContext / MCP 工具层 MemIdentity）、
//! token 身份表（AuthIdentities 两源解析）、凭证原语（token 生成 /
//! sha256 哈希 / 恒时比较）与 scope 授权门（role_for 五层序 +
//! ScopeGuard 三快照判定）。传输面（auth_mw 中间件、登录页、OAuth AS
//! 端点）驻 serve（组合根侧）。
//!
//! 五形态鉴权叠加关系（后者依赖前者）：
//! ```text
//! 无鉴权      = 不挂中间件
//! bootstrap token = 静态单超管
//! users 表    = token sha256 哈希查库
//! LDAP        = login 管道 JIT 入 users 表
//! MCP OAuth   = JWT 第五通道（AS 判登录态依赖前三）
//! ```

pub mod context;
pub mod credentials;
pub mod guard;
pub mod identities;

pub use context::{AuthContext, MemIdentity};
pub use credentials::{constant_time_eq, generate_user_token, sha256_hex};
pub use guard::{
    Denial, ScopeGuard, acl_management_denied, forbidden, role_for, scope_meta_management_denied,
    team_management_denied, user_management_denied,
};
pub use identities::{AuthIdentities, SUPER_USER};
