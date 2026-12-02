//! lingtai-memory：记忆域 crate——events 审计事件常量单源、
//! MemoryService 写入服务与 WriteHooks 跨域检索副作用端口。

pub mod events;
pub mod hooks;
pub mod service;

pub use hooks::WriteHooks;
pub use service::{AutoReviewPolicy, MemoryService};
