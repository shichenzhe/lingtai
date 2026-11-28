//! 各家 adapter 实现（spec §5.4）。共同约定：只读解读、缺源计空、
//! 坏行跳过——切段/脱敏归 [`crate::extract`] 公共层。

pub mod claude_code;
pub mod codex;
pub mod deepseek_harness;
pub mod docs;
pub mod gemini_cli;
pub mod opencode;
pub mod pi;
pub mod qoder;
pub mod vscdb;
pub mod workbuddy;
