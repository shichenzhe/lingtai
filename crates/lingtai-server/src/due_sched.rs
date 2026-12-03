//! prospective memory 到期触发扫描调度器（M96，spec 2026-12-01）：
//! 周期驱动 core 的 [`StoreBackend::list_due_triggers`] →
//! [`StoreBackend::fire_due_triggers`]（fire 单事务内置 `fired_at`
//! 落账 + `memory.due` 事件落档——本调度器**不再额外 append 事件**，
//! 与 retention 的「purge 后补 append」形态的关键差异）。
//!
//! 治理门在 core 候选谓词单点收口：只有 active 行进扫描面（REST 写入
//! 落 pending 待人审，审过翻 active 才生效）；fire 的一次性去重键
//! （`fired_at IS NULL` 条件 UPDATE）保证重复扫描不重复落事件。
//!
//! **缺省 60 开**（`[prospective]` 段缺失 = scan_secs 60 生效——
//! 「写入即生效」产品直觉，dream 调度器缺省开先例）；`scan_secs = 0`
//! = 显式关闭（不进循环，单次 info——同 dream `schedule_secs=0`
//! 语义）。
//!
//! **无首轮存量预警**（与 retention 的关键差异）：due 是正向提醒非
//! 删除——到期行被 fire 无损失面，无需 R-M83-8 式的「首轮命运预警」
//! （启动 info 一行 started 即可）。
//!
//! 稳态安静（dream/ingest/retention 同口径）：零到期轮不落 events、
//! 不打 info；有触发轮 fire 内部已落 `kind="memory.due"` 事件（actor
//! = `"prospective"`，core 侧单点），本层只补一行 info（可观察面）。

use std::sync::Arc;
use std::time::Duration;

use crate::{AppState, ProspectiveCfg};

/// 单轮扫描批上限：防长事务（沿 retention PURGE_BATCH=500 教义取小值
/// ——due 行天然稀疏，200 足够；批满下轮续扫，`ORDER BY trigger_at,
/// id` 最老先触发）。
const MEMORY_DUE_BATCH: u32 = 200;

/// 启动到期触发扫描循环（run() 挂点）。`scan_secs = 0` → 不 spawn
/// （控制意图明确）；间隔钳 ≥30；首个 tick 立即（interval 语义——
/// 回补场景：停机期间到期的行首轮即触发）。
pub fn spawn_due_scheduler(state: AppState, cfg: &ProspectiveCfg) -> tokio::task::JoinHandle<()> {
    if cfg.scan_secs == 0 {
        return tokio::spawn(async {
            tracing::info!("prospective 到期触发扫描关闭：scan_secs = 0（不进入循环）");
        });
    }
    let interval = clamp_scan_secs(cfg.scan_secs);
    let state = Arc::new(state);
    tokio::spawn(async move {
        tracing::info!(
            interval_secs = interval,
            "prospective due scheduler started（M96：trigger_at 到期的 active 行 fire memory.due 事件）"
        );
        let mut ticker = tokio::time::interval(Duration::from_secs(interval));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(e) = tick(&state).await {
                tracing::warn!(error = %e, "prospective due: 本轮失败（下轮重试）");
            }
        }
    })
}

/// 间隔钳（纯函数，测试锁）：due 是分钟级提醒需求，比 retention 清理
/// 面（≥60）更细一档钳 ≥30；频次再高无收益（fire 本身幂等去重，但
/// 空扫描仍是库负载）。
fn clamp_scan_secs(secs: u64) -> u64 {
    secs.max(30)
}

/// 单轮：list 到期候选 → fire（事件在 fire 事务内部落档，本层不额外
/// append）。有触发才打 info（稳态零行零日志）。
async fn tick(state: &Arc<AppState>) -> anyhow::Result<()> {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let due = state
        .lt
        .store
        .list_due_triggers(&now, MEMORY_DUE_BATCH)
        .await?;
    let ids: Vec<String> = due.iter().map(|m| m.id.clone()).collect();
    let fired = state.lt.store.fire_due_triggers(&ids, &now).await?;
    if fired > 0 {
        tracing::info!(fired, "prospective due: 本轮触发（memory.due 事件已落档）");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 间隔钳 ≥30：1 钳 30、30 原样、300 原样（分钟级需求下限，比
    /// retention 的 ≥60 更细一档——M96 T3 brief 裁定）。
    #[test]
    fn clamp_scan_secs_min_30() {
        assert_eq!(clamp_scan_secs(1), 30);
        assert_eq!(clamp_scan_secs(29), 30);
        assert_eq!(clamp_scan_secs(30), 30);
        assert_eq!(clamp_scan_secs(300), 300);
    }

    /// 单轮批上限锁 200（防长事务小值裁定——due 行天然稀疏；改动须连
    /// spec §四批语义一起审）。
    #[test]
    fn memory_due_batch_locked_at_200() {
        assert_eq!(MEMORY_DUE_BATCH, 200);
    }
}
