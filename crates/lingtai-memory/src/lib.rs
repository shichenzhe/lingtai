//! lingtai-memory：记忆域 crate——events 审计事件常量单源、
//! MemoryService 写入服务（memory-write 面）与 LedgerService 底账
//! 写入服务（transcripts capture 面）；WriteHooks/LedgerHooks 为两
//! 服务的跨域检索副作用端口。

pub mod events;
pub mod facade;
pub mod hooks;
pub mod ledger;
pub mod service;

pub use facade::Lingtai;
pub use hooks::{LedgerHooks, WriteHooks};
pub use ledger::LedgerService;
pub use service::{AutoReviewPolicy, MemoryService};
