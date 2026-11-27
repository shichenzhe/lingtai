pub mod config;
pub mod doctor;
pub mod embed;
pub mod eval;
// M58 R-M58-3：公共基准（locomo/longmemeval）转换/探测/装载——convert_bench
// example 提库（example 不可被库代码 import；eval.rs 不再增厚）
pub mod eval_datasets;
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
