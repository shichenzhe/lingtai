//! 存储基础设施：Backend 契约 + SQLite/PG 双实现 + Repository 视图。
pub mod backend;
pub mod export;
pub mod pg;
pub mod purge_ir;
pub mod query_ir;
pub mod sqlite;
pub mod tpointer_store;
pub mod views;

pub use views::Store;
