pub mod config;
pub mod doctor;
pub mod due;
pub mod embed;
pub mod eval;
// 公共基准（locomo/longmemeval）转换/探测/装载——convert_bench
// example 提库（example 不可被库代码 import；eval.rs 不再增厚）
pub mod eval_datasets;
pub mod generate;
pub mod install;
pub mod local;
pub mod login;
pub mod memories;
pub mod pull;
pub mod serve;
pub mod session;
pub mod skills;
pub mod watch;

// 客户端全链 token 注入 e2e（跨命令收敛，测试专用）
#[cfg(test)]
mod auth_tests;
