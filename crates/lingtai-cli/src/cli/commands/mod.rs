pub mod config;
pub mod doctor;
pub mod embed;
pub mod eval;
pub mod export;
// `gen` 是 Rust 2024 保留字，模块名用原始标识符（文件仍为 gen.rs）
pub mod r#gen;
pub mod import_mem;
pub mod index;
pub mod ingest;
pub mod install;
pub mod local;
pub mod login;
pub mod memories;
pub mod pull;
pub mod serve;
pub mod watch;

// M8-T2：客户端全链 token 注入 e2e（跨命令收敛，测试专用）
#[cfg(test)]
mod auth_tests;
