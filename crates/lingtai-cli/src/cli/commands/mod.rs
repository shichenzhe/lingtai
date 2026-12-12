pub mod config;
pub mod doctor;
pub mod due;
pub mod embed;
pub mod eval;
pub mod generate;
pub mod handoff;
pub mod install;
pub mod list_active;
pub mod local;
pub mod login;
pub mod memories;
pub mod pull;
pub mod serve;
pub mod session;
pub mod skills;

// 公共基准（locomo/longmemeval）转换/探测/装载——convert_bench
// example 提库（example 不可被库代码 import；eval/ 拆轴后不再增厚）；
// 模块本体随拆轴归位 eval::eval_datasets，旧路径 re-export 保
// args.rs 的 From impl 等消费面零改。
pub use eval::eval_datasets;

// 客户端全链 token 注入 e2e（跨命令收敛，测试专用）
#[cfg(test)]
mod auth_tests;
