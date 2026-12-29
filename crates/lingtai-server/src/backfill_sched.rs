//! 嵌入回填调度器（批 15b C2）：周期驱动门面
//! [`Lingtai::backfill_embeddings`] 收敛缺向量行——dims 漂移窗口 /
//! embed 服务宕机窗口落下的缺行，此前只有手动触发点（REST admin +
//! CLI `lingtai embed`），serve 运行态无自愈路径。记忆与会话段两面的
//! 缺行都收敛（会话段的向量只在采集时写入，采集时没有 embedder 的段
//! 靠这里补上）。已有向量只重算掉队的（带内容哈希、哈希对不上当前内容
//! ——重嵌读行之后行被改写、或嵌入失败后内容又变了，或哈希是按另一个嵌入
//! 模型记的——换模型后带指纹的向量在下一轮全部重算）；升级前的存量向量
//! （只认内容的旧哈希）与会话段向量仍须手动强制重嵌（`lingtai embed --force`），
//! 调度器不碰它们。不挑内容的系统性失败（维度与库内不符 / 鉴权 / 路径 /
//! 限流）每轮只试一行、打一条 warn 就停——换模型触发全库重算时的刹车；其余
//! 失败整轮连续 5 次也停（报告 `aborted = true`；调度器不改，errors ≥ 1 的轮
//! 本来就会打日志）。
//!
//! **缺省 300 开**（`[search] backfill_secs` 段缺失 = 缺省生效——收敛
//! 性任务「写入即生效」直觉，due 调度器缺省开先例）；`backfill_secs = 0`
//! = 显式关闭（不进循环，单次 info——同 due `scan_secs=0` 语义）；
//! 间隔钳 ≥60（回填是收敛任务非实时需求，比 due 的 ≥30 粗一档）。
//!
//! **稳态安静**：embedder 未配置时 tick 首查 `has_embedder` 短路空转
//! （静默——`backfill_embeddings` 内部的 "not configured" warn 是手动
//! 触发面文案，调度面每 5 分钟刷一次是噪音）；无缺行、无掉队行时
//! `backfill_embeddings` 零嵌入调用（PG 缺行与掉队各一次扫描查询；SQLite 的掉队
//! 扫描按块查询），零日志。内容被端点拒的毒行在引擎里按轮退避（跳轮期间只计入
//! `backoff`、不打日志）；端点宕机 / 5xx 这类不挑内容的失败每轮照旧重试、每轮一条
//! warn；REST / CLI 的回填在飞时本轮拿到 busy 报告，同样不打。

use std::sync::Arc;

use lingtai_search::engine::BackfillReport;

use crate::AppState;

/// 回填的批宽 / 页宽：`backfill_embeddings` 内部记忆按此分批、会话段按此
/// 分页（每页至多这么多行完整行进内存——单轮不设上限，缺行全补）；
/// 32 = admin REST 端点同款建议值。
const BACKFILL_BATCH: usize = 32;

/// 启动嵌入回填循环（run() 挂点）。`backfill_secs = 0` → 不 spawn
/// （控制意图明确）；间隔钳 ≥60；首个 tick 立即（interval 语义——停机
/// 窗口落下的缺行首轮即收敛）。
pub fn spawn_backfill_scheduler(
    state: AppState,
    backfill_secs: u64,
) -> tokio::task::JoinHandle<()> {
    if backfill_secs == 0 {
        return tokio::spawn(async {
            tracing::info!("embed backfill 调度关闭：backfill_secs = 0（不进入循环）");
        });
    }
    let interval = clamp_backfill_secs(backfill_secs);
    let state = Arc::new(state);
    crate::sched::spawn_tick_loop(
        "backfill",
        interval,
        "embed backfill: 本轮失败（下轮重试）",
        move || {
            tracing::info!(
                interval_secs = interval,
                "embed backfill scheduler started（缺向量行补齐、掉队向量重算，周期收敛；embedder 未配置时空转）"
            );
            Some(state)
        },
        |st: &mut Arc<AppState>, _first: bool| crate::sched::boxed(tick(&*st)),
    )
}

/// 间隔钳（纯函数，测试锁）：收敛性任务 ≥60 一档（与 retention 同档；
/// 频次再高无收益——幂等扫描本身是库负载）。
fn clamp_backfill_secs(secs: u64) -> u64 {
    secs.max(60)
}

/// 本轮回填是否值得打日志（纯函数，测试锁）：`embedded` / `errors` / `skipped`
/// / `segments_embedded` / `segment_errors` 任一大于 0 才打；`stale` 不进条件
/// ——列出的掉队行各落入 embedded / skipped / errors 之一，「只有 stale 大于 0」
/// 的唯一情形是 embedder 中途被摘掉，那一轮静默留给下一轮。`backoff`（毒行
/// 退避）与 `busy`（另一次回填在飞、本轮没跑）同样不进条件——都不是新事件。
fn backfill_round_is_loggable(report: &BackfillReport) -> bool {
    report.embedded > 0
        || report.errors > 0
        || report.skipped > 0
        || report.segments_embedded > 0
        || report.segment_errors > 0
}

/// 单轮：embedder 未配置短路空转（静默——缺省无 embedder 部署不刷日志）；
/// 有 embedder 时补缺行、重算掉队的向量行（都没有时零嵌入调用零日志）。
async fn tick(state: &Arc<AppState>) -> anyhow::Result<()> {
    if !state.lt.has_embedder() {
        return Ok(());
    }
    let report = state.lt.backfill_embeddings(BACKFILL_BATCH).await?;
    if backfill_round_is_loggable(&report) {
        tracing::info!(
            embedded = report.embedded,
            errors = report.errors,
            stale = report.stale,
            skipped = report.skipped,
            segments_embedded = report.segments_embedded,
            segment_errors = report.segment_errors,
            backoff = report.backoff,
            "embed backfill: 本轮回填（缺行补齐 + 掉队重算）"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 间隔钳 ≥60：1 钳 60、59 钳 60、60 原样、300 原样。
    #[test]
    fn clamp_backfill_secs_min_60() {
        assert_eq!(clamp_backfill_secs(1), 60);
        assert_eq!(clamp_backfill_secs(59), 60);
        assert_eq!(clamp_backfill_secs(60), 60);
        assert_eq!(clamp_backfill_secs(300), 300);
    }

    /// 单轮批上限锁 32（admin REST 端点同款建议值；改动须连文档一起审）。
    #[test]
    fn backfill_batch_locked_at_32() {
        assert_eq!(BACKFILL_BATCH, 32);
    }

    /// 只有跳过的轮也打日志；全 0 与「只有 stale 大于 0」（embedder 中途
    /// 被摘、掉队行一无所获）不打。
    #[test]
    fn a_round_with_only_skips_is_logged_and_a_bare_stale_scan_is_not() {
        assert!(
            !backfill_round_is_loggable(&BackfillReport::default()),
            "全 0 不打"
        );
        assert!(
            backfill_round_is_loggable(&BackfillReport {
                skipped: 1,
                ..Default::default()
            }),
            "只有跳过的轮要打——操作者分得清「没有跳过」和「有、被跳过了」"
        );
        assert!(
            !backfill_round_is_loggable(&BackfillReport {
                stale: 1,
                ..Default::default()
            }),
            "只有掉队扫描列出而行未动：不打，留给下一轮"
        );
    }
}
