//! 检索命中回写的在途面：`touch_hits_async`（fire-and-forget 回写，体自
//! engine.rs 平移）+ 在途计数与 `wait_touches`——serve 优雅退出排空 HTTP
//! 之后等一拍在途回写（此前回写任务随进程退出即丢）。

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::SearchEngine;
use crate::index::SearchHit;

/// 在途回写的计数与唤醒：spawn 前 +1、任务体结束 -1 并 `notify_waiters`；
/// 等待方只读计数侧（[`wait_inflight`]）。
#[derive(Default)]
pub(super) struct TouchInflight {
    count: AtomicUsize,
    notify: tokio::sync::Notify,
}

/// 在途回写的计数守卫：构造 +1，析构 -1 并唤醒等待者——任务体正常结束、
/// 回写失败 warn 之后、panic 展开三条路都经 Drop 出账，不靠任务体末尾
/// 的手写语句。
pub(super) struct TouchGuard(Arc<TouchInflight>);

impl TouchGuard {
    fn enter(inflight: &Arc<TouchInflight>) -> Self {
        inflight.count.fetch_add(1, Ordering::AcqRel);
        TouchGuard(Arc::clone(inflight))
    }
}

impl Drop for TouchGuard {
    fn drop(&mut self) {
        self.0.count.fetch_sub(1, Ordering::AcqRel);
        self.0.notify.notify_waiters();
    }
}

/// 等在途计数归零：归零 → true，超时 → false。循环「先查计数 → 登记等待
/// → 再查一次计数 → 才 await」：登记前后各查一次，-1 与唤醒落在登记之前
/// 的空窗被第二次查计数接住，之后的唤醒必能等到——不丢唤醒、不忙等。
pub(super) async fn wait_inflight(inflight: &TouchInflight, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if inflight.count.load(Ordering::Acquire) == 0 {
            return true;
        }
        let notified = inflight.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if inflight.count.load(Ordering::Acquire) == 0 {
            return true;
        }
        if tokio::time::timeout_at(deadline, notified.as_mut())
            .await
            .is_err()
        {
            return false;
        }
    }
}

impl SearchEngine {
    /// 命中 id 异步回写 last_accessed_at（fire-and-forget）：克隆
    /// store 句柄丢给后台任务，[`StoreBackend::touch_accessed`] 失败仅 warn
    /// ——回写永不上抛、永不阻塞检索响应。空命中空转；spawn 前计入在途
    /// （守卫随任务体析构出账），[`Self::wait_touches`] 据此等。
    pub(super) fn touch_hits_async(&self, hits: &[SearchHit]) {
        if hits.is_empty() {
            return;
        }
        let ids: Vec<String> = hits.iter().map(|h| h.id.clone()).collect();
        let store = self.store.clone();
        let inflight = TouchGuard::enter(&self.inflight_touches);
        tokio::spawn(async move {
            if let Err(e) = store.memories().touch_accessed(&ids).await {
                tracing::warn!(error = %e,
                    "touch_accessed failed; last_accessed_at stays stale (search unaffected)");
            }
            drop(inflight);
        });
    }

    /// 等在途的检索回写归零（归零 → true；超时 → false，此后仍在途的
    /// 回写随进程退出丢弃）——serve 优雅退出排空 HTTP 之后调用。
    pub async fn wait_touches(&self, timeout: Duration) -> bool {
        wait_inflight(&self.inflight_touches, timeout).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 守卫被持住不放 → 等待在时限处回 false；放掉后回 true。
    #[tokio::test]
    async fn wait_times_out_while_guard_held() {
        let inflight = Arc::new(TouchInflight::default());
        let guard = TouchGuard::enter(&inflight);
        assert!(!wait_inflight(&inflight, Duration::from_millis(30)).await);
        drop(guard);
        assert!(wait_inflight(&inflight, Duration::from_millis(30)).await);
    }

    /// 任务体 panic 展开：守卫经 Drop 出账，等待归零回 true（tokio 任务
    /// 边界接住 panic，测试进程不倒）。
    #[tokio::test]
    async fn guard_releases_on_panic() {
        let inflight = Arc::new(TouchInflight::default());
        let task_inflight = Arc::clone(&inflight);
        let guard = TouchGuard::enter(&task_inflight);
        assert_eq!(inflight.count.load(Ordering::Acquire), 1);
        tokio::spawn(async move {
            let _guard = guard;
            panic!("task body panicked");
        });
        assert!(wait_inflight(&inflight, Duration::from_secs(5)).await);
    }

    /// 超时的基准不重置：一个守卫持住不放，另一任务每 10 毫秒进出一次
    /// 守卫（持续 1 秒的唤醒扰动）——`wait_inflight(50 毫秒)` 在虚时 50
    /// 毫秒处回 false，不被唤醒一轮轮推后、不撑到扰动结束。
    #[tokio::test(start_paused = true)]
    async fn timeout_baseline_survives_wakeups() {
        let inflight = Arc::new(TouchInflight::default());
        let held = TouchGuard::enter(&inflight);
        let noisy = Arc::clone(&inflight);
        tokio::spawn(async move {
            for _ in 0..100 {
                tokio::time::sleep(Duration::from_millis(10)).await;
                drop(TouchGuard::enter(&noisy));
            }
        });
        let started = tokio::time::Instant::now();
        let zero = wait_inflight(&inflight, Duration::from_millis(50)).await;
        let waited = started.elapsed();
        assert!(!zero, "守卫持住不放：应超时回 false");
        assert!(
            waited >= Duration::from_millis(50) && waited < Duration::from_millis(100),
            "应在虚时 50 毫秒处超时，实际 {waited:?}"
        );
        drop(held);
    }
}
