//! events 分级保留调度器（spec 2026-12-08-events-retention）：白名单
//! kind 窗口外 DELETE + `events.pruned` 自审计（仅删 > 0 才落——稳态
//! 安静，transcripts retention / monitor 同口径）。
//!
//! 与 transcripts 的 [`crate::retention_sched`] 正交（对象/节奏/开关
//! 独立——两调度器共用 actor `"retention"`：保留治理域身份，非调度器
//! 身份）。白名单语义见 [`crate::EventsRetentionCfg`]：未列入的 kind
//! （含未来新增事件常量）默认永久。

use lingtai_memory::events::{EVENT_EVENTS_PRUNED, RETENTION_ACTOR};
use lingtai_types::model::NewEvent;

use crate::sched;
use crate::{AppState, EventsRetentionCfg};

/// 启动 events 分级保留循环（run() 挂点）。`enabled=false` → 不 spawn
/// （控制意图明确）；间隔钳 ≥600（治理日批非紧急面）；首个 tick 立即
/// （interval 语义——存量过期事件首轮即清）。
pub fn spawn_events_retention_scheduler(
    state: AppState,
    cfg: &EventsRetentionCfg,
) -> tokio::task::JoinHandle<()> {
    if !cfg.enabled {
        return tokio::spawn(async {
            tracing::info!("events 分级保留关闭：events_retention.enabled=false（不进入循环）");
        });
    }
    let interval = clamp_interval_secs(cfg.interval_secs);
    let cfg = cfg.clone();
    sched::spawn_tick_loop(
        "events_retention",
        interval,
        "events retention: 本轮失败（下轮重试）",
        move || {
            tracing::info!(
                interval_secs = interval,
                kinds = ?cfg.retire_days,
                "events retention scheduler started（白名单 kind 窗口外清理 + events.pruned 自审计）"
            );
            Some((state, cfg))
        },
        |st: &mut (AppState, EventsRetentionCfg), _first: bool| {
            sched::boxed(async {
                events_retention_round(&st.0, &st.1).await?;
                Ok(())
            })
        },
    )
}

/// 间隔钳（纯函数，测试锁）：治理日批非紧急面，比 monitor（≥60）粗一档
/// 取 ≥600——频次再高无收益（窗口是天级）。
fn clamp_interval_secs(secs: u64) -> u64 {
    secs.max(600)
}

/// 单轮（pub：集成测试驱动同一入口）：白名单逐 kind 删窗口外行，每有
/// 删除的 kind 落一条 `events.pruned`。返回本轮总删除数。
pub async fn events_retention_round(
    state: &AppState,
    cfg: &EventsRetentionCfg,
) -> anyhow::Result<u64> {
    // 确定性序：kind 升序遍历（HashMap 无序——事件落账序可复现）。
    let mut kinds: Vec<(&String, &u64)> = cfg.retire_days.iter().collect();
    kinds.sort_by(|a, b| a.0.cmp(b.0));
    let mut total = 0u64;
    for (kind, &days) in kinds {
        if days == 0 {
            continue; // 0 = 该 kind 显式不清（白名单内关闭位）
        }
        let before = (chrono::Utc::now() - chrono::Duration::days(days as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let deleted = state.lt.store.prune_events(kind, &before).await?;
        if deleted > 0 {
            state
                .lt
                .append_event(NewEvent {
                    kind: EVENT_EVENTS_PRUNED.to_string(),
                    actor: RETENTION_ACTOR.to_string(),
                    payload: serde_json::json!({
                        "kind": kind,
                        "deleted": deleted,
                        "before": before,
                        "retire_days": days,
                    }),
                })
                .await?;
            tracing::info!(kind = %kind, deleted, "events retention: 本轮清理");
        }
        total += deleted;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 间隔钳 ≥600（治理日批裁定；改动须连 spec §配置一起审）。
    #[test]
    fn clamp_interval_secs_min_600() {
        assert_eq!(clamp_interval_secs(1), 600);
        assert_eq!(clamp_interval_secs(599), 600);
        assert_eq!(clamp_interval_secs(600), 600);
        assert_eq!(clamp_interval_secs(86400), 86400);
    }
}
