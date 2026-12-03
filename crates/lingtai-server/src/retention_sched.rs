//! transcripts 保留调度器（M83，spec 2026-11-28）：原始会话层自动过期
//! ——周期驱动 core 的 [`StoreBackend::purge_expired_transcripts_ids`]
//! （tombstone 化：content 置空 + `purged_at` 落时刻，行与元数据留驻
//! ——`lt:t:` 行 id 指针消费面回「已过期」占位而非断链 404，R-M83-2）。
//!
//! 两档豁免在 core 候选谓词单点收口（R-M83-3/4）：
//! - **被引用豁免**：仍被 active 记忆 sources 的 `lt:t:` 行 id 指针引用
//!   → 不清理（业界「被使用不删」信号；非 active 引用不豁免）；
//! - **dream 水位豁免**：行 id 超 owner 行水位 `enc:o:<owner>`（或无
//!   水位）→ 未提炼，不清理。
//!
//! **R-M83-1（硬默认）**：`[transcripts]` 段缺失 = retention_days 30
//! 生效（用户裁定，业界锚点）；`retention_days = 0` = 显式关闭（不进
//! 循环，单次 info——同 dream `schedule_secs=0` 语义）。
//!
//! **R-M83-8（首轮存量预警）**：首轮清理前 COUNT 候选（同豁免口径）
//! 打 warn——旧库升级存量命运可见；预警只在首轮（此后常态静默）。
//!
//! 稳态安静（dream/ingest 同口径）：零清理轮不落 events、不打 info；
//! 有清理轮落 `kind="transcripts.purged"`（payload：purged 计数 +
//! retention_days + batch 上限），单轮一批（批满 500 下轮续清——
//! `ORDER BY at, id` 最老先清，长事务防线）。
//!
//! **M91 T6（R-M91-4）**：每轮清理后按被清 id 集联动出段索引
//! （[`Lingtai::deindex_transcript`]——段向量行 + tantivy 段文档；
//! tombstone 化只清 content，索引/向量残留会让已过期段继续命中检索）。

use std::sync::Arc;
use std::time::Duration;

use lingtai_core::model::NewEvent;

use crate::{AppState, TranscriptsCfg};

/// 单轮清理批上限（R-M83-5）：防长事务（sqlite 单连接 Mutex 串行面，
/// 大库全量清一轮会饿死读写）。
const PURGE_BATCH: u32 = 500;

/// 启动保留清理循环（run() 挂点）。`retention_days = 0` → 不 spawn
/// （控制意图明确）；`interval_secs` 钳 ≥60；首个 tick 立即（interval
/// 语义——首轮即预警+首清）。
pub fn spawn_retention_scheduler(
    state: AppState,
    cfg: &TranscriptsCfg,
) -> tokio::task::JoinHandle<()> {
    if cfg.retention_days == 0 {
        return tokio::spawn(async {
            tracing::info!("transcripts 保留清理关闭：retention_days = 0（不进入循环）");
        });
    }
    let days = cfg.retention_days;
    let interval = cfg.interval_secs.max(60);
    let state = Arc::new(state);
    tokio::spawn(async move {
        tracing::info!(
            retention_days = days,
            interval_secs = interval,
            "transcripts retention scheduler started（M83：过期会话 tombstone 化，被引用/未提炼豁免）"
        );
        let mut ticker = tokio::time::interval(Duration::from_secs(interval));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut first = true;
        loop {
            ticker.tick().await;
            if let Err(e) = tick(&state, days, first).await {
                tracing::warn!(error = %e, "transcripts retention: 本轮失败（下轮重试）");
            }
            first = false;
        }
    })
}

/// 单轮：首轮先 COUNT 存量预警（R-M83-8），再批量清理 + 事件落账
/// （有清理才落，R-M83-5）。
async fn tick(state: &Arc<AppState>, days: u32, first: bool) -> anyhow::Result<()> {
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    if first {
        // 存量预警：旧库升级（或大额积压）时首轮可见命运面——只报
        // 真会被清的量（同豁免口径 COUNT）
        let n = state.lt.store.count_expired_transcripts(days, &now).await?;
        if n > 0 {
            tracing::warn!(
                pending = n,
                retention_days = days,
                "transcripts 保留策略生效（M83 硬默认）：上述存量会话将在本轮及后续轮被清理\
                 （content 清空、元数据留行；被 active 记忆引用或未提炼的豁免；\
                 需要原文请先经 export 导出）"
            );
        }
    }
    let purged_ids = state
        .lt
        .store
        .purge_expired_transcripts_ids(days, PURGE_BATCH, &now)
        .await?;
    // M91 T6（R-M91-4）：保留清理的索引联动——被 tombstone 化的段同步出
    // 索引（段向量行 + tantivy 段文档，[`Lingtai::deindex_transcript`]；
    // tombstone 化只清 content，残留会让已过期段继续命中段检索两路）。
    // 失败仅 warn（底账 tombstone 已提交是事实源；tantivy 残留由下次
    // open rebuild 收敛，段向量行无自愈面——warn 级可观察，罕见态）。
    for id in &purged_ids {
        if let Err(e) = state.lt.deindex_transcript(id).await {
            tracing::warn!(
                transcript_id = %id,
                error = %e,
                "retention: purged segment deindex failed (rebuildable cache)"
            );
        }
    }
    let purged = purged_ids.len() as u64;
    if purged > 0 {
        state
            .lt
            .store
            .append_event(&NewEvent {
                kind: "transcripts.purged".into(),
                actor: "retention".into(),
                payload: serde_json::json!({
                    "purged": purged,
                    "retention_days": days,
                    "batch": PURGE_BATCH,
                }),
            })
            .await?;
        tracing::info!(
            purged,
            retention_days = days,
            "transcripts retention: 本轮清理"
        );
    }
    Ok(())
}
