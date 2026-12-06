//! 调度器共享 tick 循环骨架（spec §6.1 Template Method）：五件
//! spawn_* 的「ticker + MissedTickBehavior::Skip + loop + 错误日志」
//! 形态单点收编；各调度器差异面（轮状态/一次性开场/首轮标志/错误
//! 文案）全经参数承载，语义逐件保形。

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

/// 单轮 tick future：借自轮状态（`&mut T` 存活期即 future 存活期），
/// 每轮 await 完即释放、下一轮重建。
pub(crate) type TickFuture<'a> = Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>>;

/// tick 闭包的单轮 future 装箱点（闭包返回位的类型收口）。
pub(crate) fn boxed<'a, F: Future<Output = anyhow::Result<()>> + Send + 'a>(
    fut: F,
) -> TickFuture<'a> {
    Box::pin(fut)
}

/// 启动调度循环（`tokio::spawn`，返回句柄便于测试 abort）。
///
/// - `sched_name`：调度器名（`lingtai_scheduler_ticks_total` 的
///   `scheduler` 标签值——每 tick 递增的心跳计数）；
/// - `interval_secs`：**调用方钳后传入**（0 值短路与 ≥1/≥30/≥60 各件
///   钳制留在各 spawn_*——「0 = 关闭」是控制意图面，不属循环骨架）；
/// - `prologue`：任务内一次性开场（started 日志等；返回 `None` =
///   单次提示后任务即完成、不进循环——配置异常态的早退口径）；
/// - `first`：首轮标志（仅首 tick 为 `true`——首轮特殊语义经闭包参数
///   承载，其余件忽略）；
/// - `err_msg`：单点错误日志文案（tick 返回 `Err` 时
///   `warn!(error = %e, <err_msg>)`）。
///
/// 首个 tick 立即触发（interval 语义）；慢轮不补跑（Skip）。
pub(crate) fn spawn_tick_loop<T, P>(
    sched_name: &'static str,
    interval_secs: u64,
    err_msg: &'static str,
    prologue: P,
    mut tick: impl for<'a> FnMut(&'a mut T, bool) -> TickFuture<'a> + Send + 'static,
) -> tokio::task::JoinHandle<()>
where
    T: Send + 'static,
    P: FnOnce() -> Option<T> + Send + 'static,
{
    tokio::spawn(async move {
        let Some(mut state) = prologue() else { return };
        let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip); // 慢轮不补跑
        let mut first = true;
        loop {
            ticker.tick().await;
            metrics::counter!("lingtai_scheduler_ticks_total", "scheduler" => sched_name)
                .increment(1);
            if let Err(e) = tick(&mut state, first).await {
                tracing::warn!(error = %e, "{}", err_msg);
            }
            first = false;
        }
    })
}
