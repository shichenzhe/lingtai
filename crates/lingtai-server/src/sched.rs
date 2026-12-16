//! 调度器共享 tick 循环骨架（spec §6.1 Template Method）：全部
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

/// 唤醒轮询参数（[`spawn_tick_loop_with_wake`]）：轮询间隔、取到标记后的
/// 静置期、相邻两轮的最小开轮间隔。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WakePoll {
    pub poll: Duration,
    pub settle: Duration,
    pub min_gap: Duration,
}

/// 取走唤醒标记的单轮 future：`Ok(Some(标记值))` = 取到，`Ok(None)` = 没有。
#[allow(dead_code)]
pub(crate) type WakeFuture<'a> =
    Pin<Box<dyn Future<Output = anyhow::Result<Option<String>>> + Send + 'a>>;

/// 取标记 future 的装箱点（闭包返回位的类型收口）。
#[allow(dead_code)]
pub(crate) fn boxed_wake<'a, F: Future<Output = anyhow::Result<Option<String>>> + Send + 'a>(
    fut: F,
) -> WakeFuture<'a> {
    Box::pin(fut)
}

/// [`spawn_tick_loop`] 的可唤醒变体：按 `wake.poll` 轮询唤醒标记（`take_wake`
/// 取走即消费），取到就多开一轮、把标记值交给 tick。定时轮也顺手取走标记、
/// 最小间隔内不探测——规则全文见 docs/architecture.md 的 dream 调度一节。
#[allow(dead_code)]
pub(crate) fn spawn_tick_loop_with_wake<T, P>(
    sched_name: &'static str,
    interval_secs: u64,
    wake: WakePoll,
    err_msg: &'static str,
    prologue: P,
    mut tick: impl for<'a> FnMut(&'a mut T, bool, Option<&'a str>) -> TickFuture<'a> + Send + 'static,
    mut take_wake: impl for<'a> FnMut(&'a mut T) -> WakeFuture<'a> + Send + 'static,
) -> tokio::task::JoinHandle<()>
where
    T: Send + 'static,
    P: FnOnce() -> Option<T> + Send + 'static,
{
    tokio::spawn(async move {
        let Some(mut state) = prologue() else { return };
        let mut ticker = tokio::time::interval(Duration::from_secs(interval_secs));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip); // 慢轮不补跑
        let mut poller = tokio::time::interval(wake.poll);
        poller.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut first = true;
        let mut last_round: Option<std::time::Instant> = None;
        loop {
            let marker = tokio::select! {
                biased;
                _ = ticker.tick() => {
                    // 定时轮也取走标记：轮内会处理全部新内容，留着只会多开一轮
                    if let Err(e) = take_wake(&mut state).await {
                        tracing::warn!(error = %e, "{} scheduler: 取走唤醒标记失败（本轮照跑）", sched_name);
                    }
                    None
                }
                _ = poller.tick() => {
                    // 最小间隔之内不探测：标记留在原地，只延迟不丢失
                    if last_round.is_some_and(|t| t.elapsed() < wake.min_gap) {
                        continue;
                    }
                    let marker = match take_wake(&mut state).await {
                        Ok(marker) => marker,
                        Err(e) => {
                            tracing::warn!(error = %e, "{} scheduler: 取走唤醒标记失败（下个轮询点再试）", sched_name);
                            continue;
                        }
                    };
                    let Some(marker) = marker else { continue };
                    // 静置：同一次采集的其余部分还在逐段落库
                    tokio::time::sleep(wake.settle).await;
                    if let Err(e) = take_wake(&mut state).await {
                        tracing::warn!(error = %e, "{} scheduler: 取走唤醒标记失败（本轮照跑）", sched_name);
                    }
                    Some(marker)
                }
            };
            last_round = Some(std::time::Instant::now());
            metrics::counter!("lingtai_scheduler_ticks_total", "scheduler" => sched_name)
                .increment(1);
            if let Err(e) = tick(&mut state, first, marker.as_deref()).await {
                tracing::warn!(error = %e, "{}", err_msg);
            }
            first = false;
        }
    })
}

#[cfg(test)]
#[path = "sched_tests.rs"]
mod tests;
