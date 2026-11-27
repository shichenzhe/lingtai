//! M64 webhook 投递调度器（spec 2026-11-27 §4）：拉取游标模型（用户
//! 裁定 R-M64-1）——周期 tick 读 enabled 订阅，`list_events_since` 游标
//! 增量拉取，逐条 POST 外发（HMAC-SHA256 签名头）；成功批末推游标，
//! 失败记 attempts（dream_state kv），≥ max_attempts 轮跳过并落
//! `webhook.skipped` 事件（R-M64-3：at-least-once，毒丸不卡可观测）。
//! T3 实现。

use crate::{AppState, ServeConfig};

/// 启动投递循环（run() 挂点；返回句柄便于测试 abort）。
pub fn spawn_webhook_scheduler(state: AppState, cfg: &ServeConfig) -> tokio::task::JoinHandle<()> {
    let _ = (state, cfg);
    tokio::spawn(async {})
}
