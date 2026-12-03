//! 身份上下文类型：serve 请求身份与 MCP 工具层身份（两类型并存——
//! extensions 注入面共用，消费域不同）。

/// 请求身份：中间件校验通过后注入 request extensions，scope ACL 判定
/// 与 actor 审计的输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// token 解析出的用户名（users 表行；bootstrap 快捷方式为
    /// [`crate::SUPER_USER`]）。
    pub user: String,
    /// 超管（users 表 `is_admin`；bootstrap 快捷方式恒 true）——
    /// 超管旁路一切 scope ACL。
    pub is_super: bool,
}

/// MCP 工具层身份：serve 的 auth_mw 从 AuthContext 映射并插 extensions
/// （与 AuthContext 并存——工具层取本类型，serve 内部继续用 serve
/// 类型；lingtai-mcp re-export 本类型保引用面零改）。
#[derive(Debug, Clone, PartialEq)]
pub struct MemIdentity {
    /// 用户名（scope/owner 钳制的锚）。
    pub user: String,
    /// 超管标志（true=现状自由语义）。
    pub is_super: bool,
}
