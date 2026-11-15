//! lingtai-dream：离线固化（dream）——把 transcripts 编码为 episodic 记忆。
//!
//! 编码级（encode pass）由水位（`dream_state` 表 `encode_watermark` 键）驱动：
//! 扫描水位之后的 transcripts，逐条交 LLM 提炼为 episodic 记忆（pending，
//! 待人工/后续分级确认），幂等判重按 sources 中的 transcript id（裁定 R-M2-3）。
//! 调度（周期触发）在 lingtai-serve 的 dream_sched。

pub mod encode;

pub use encode::{ENCODE_SYSTEM_PROMPT, EncodeReport, encode_pass};
