//! 共享内核：领域模型、查询选择器与指针族纯解析原语。零 IO 依赖。
pub mod i18n;
pub mod model;
pub mod pointer;
pub mod query;
pub mod reasons;
pub mod text;

/// 未鉴权 / 单 token 部署的恒定身份——owner↔scope 映射的锚、REST 无鉴权
/// 分支的请求者、CLI 信任态收窄与 MCP direct 面交接单工具四处同引。
pub const DEFAULT_OWNER: &str = "default";
