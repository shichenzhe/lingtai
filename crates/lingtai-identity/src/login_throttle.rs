//! 登录失败限流的计数件（纯逻辑，进程内状态）：滑动窗 + 两个维度。
//!
//! 两个维度各自计数——按客户端地址（跨账号，挡单点喷洒与单点猜口令）
//! 与按账号（跨地址，挡分散到多个地址猜同一个账号）；任一维度在窗内
//! 的失败数达到阈值即拒，到期自动放行（最老的一次失败出窗）。
//!
//! - 算法 = 滑动窗：每个键只留窗内的失败时刻，键内条数封顶在阈值
//!   （被拒的尝试由调用方不记账，这里的封顶只兜并发超调）。
//! - 判定与记账都由调用方传入「现在」——单测用可控时钟走窗，不等真
//!   时间；生产传 `Instant::now()`。
//! - 状态只在进程内存：重启清零，多副本各计各的（与既有 limiter 同
//!   口径，边界记在 docs/deployment.md）。

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// 限流策略（`[auth.ldap]` 三个 `login_*` 键的生效值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginThrottlePolicy {
    /// 账号维度的阈值（跨地址）；0 = 该维度关。
    pub max_per_account: usize,
    /// 地址维度的阈值（跨账号）；0 = 该维度关。
    pub max_per_ip: usize,
    /// 滑动窗长。
    pub window: Duration,
}

impl Default for LoginThrottlePolicy {
    fn default() -> Self {
        Self {
            max_per_account: 10,
            max_per_ip: 30,
            window: Duration::from_secs(900),
        }
    }
}

/// 判定结论：放行，或拒绝（携建议等待——两个维度都拦时取较长者）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny { retry_after: Duration },
}

/// 一次失败记账之后，哪些维度已到阈值（下一次尝试会被拒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Reached {
    pub account: bool,
    pub ip: bool,
}

/// 键表超过这个条数时，记账顺带全扫一遍：清掉窗外的失败时刻与空键
/// （被拒的尝试不记账，表的增长有上界；扫描只是兜底）。
const CLEANUP_THRESHOLD: usize = 4096;

/// 失败时刻表（进程内，随组合根的认证失败节流器常驻）。
pub struct FailureTracker {
    cells: RwLock<HashMap<String, VecDeque<Instant>>>,
}

impl Default for FailureTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl FailureTracker {
    pub fn new() -> Self {
        Self {
            cells: RwLock::new(HashMap::new()),
        }
    }

    /// 这次尝试放不放行：任一在用的维度在窗内已到阈值 → 拒。
    pub fn check(
        &self,
        policy: &LoginThrottlePolicy,
        ip: Option<IpAddr>,
        account: &str,
        now: Instant,
    ) -> Verdict {
        let cells = self.read();
        let mut wait = None;
        if policy.max_per_account > 0 {
            wait = wait_until(
                &cells,
                &account_key(account),
                policy.max_per_account,
                policy.window,
                now,
            );
        }
        if policy.max_per_ip > 0
            && let Some(addr) = ip
        {
            wait = wait.max(wait_until(
                &cells,
                &ip_key(&addr),
                policy.max_per_ip,
                policy.window,
                now,
            ));
        }
        match wait {
            Some(retry_after) => Verdict::Deny { retry_after },
            None => Verdict::Allow,
        }
    }

    /// 记一次真做了凭证校验的失败；返回记账后已到阈值的维度。
    pub fn record_failure(
        &self,
        policy: &LoginThrottlePolicy,
        ip: Option<IpAddr>,
        account: &str,
        now: Instant,
    ) -> Reached {
        let mut cells = self.write();
        if cells.len() >= CLEANUP_THRESHOLD {
            cells.retain(|_, times| {
                drop_expired(times, policy.window, now);
                !times.is_empty()
            });
        }
        let mut reached = Reached::default();
        if policy.max_per_account > 0 {
            reached.account = push(
                &mut cells,
                account_key(account),
                policy.max_per_account,
                policy.window,
                now,
            );
        }
        if policy.max_per_ip > 0
            && let Some(addr) = ip
        {
            reached.ip = push(
                &mut cells,
                ip_key(&addr),
                policy.max_per_ip,
                policy.window,
                now,
            );
        }
        reached
    }

    /// 登录成功：清掉该账号的失败（地址维度的不清——一个有效账号
    /// 登录一次不该替同一地址上的猜测赎罪）。
    pub fn clear_account(&self, account: &str) {
        self.write().remove(&account_key(account));
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, VecDeque<Instant>>> {
        match self.cells.read() {
            Ok(cells) => cells,
            // 中毒锁：限流是可用性防护而非安全边界，拿底层表继续服务（放行优于拒绝）
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, VecDeque<Instant>>> {
        match self.cells.write() {
            Ok(cells) => cells,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 键数（仅单测断言惰性清理用）。
    #[cfg(test)]
    fn key_count(&self) -> usize {
        match self.cells.read() {
            Ok(cells) => cells.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }
}

fn account_key(account: &str) -> String {
    format!("a:{account}")
}

fn ip_key(ip: &IpAddr) -> String {
    format!("i:{ip}")
}

/// 丢掉已出窗的失败时刻。
fn drop_expired(times: &mut VecDeque<Instant>, window: Duration, now: Instant) {
    while times
        .front()
        .is_some_and(|t| now.duration_since(*t) >= window)
    {
        times.pop_front();
    }
}

/// 这个键现在拦不拦：窗内的失败数到了阈值就拦，等到最老的一次出窗
///（只读，不改动时刻表）。
fn wait_until(
    cells: &HashMap<String, VecDeque<Instant>>,
    key: &str,
    limit: usize,
    window: Duration,
    now: Instant,
) -> Option<Duration> {
    let times = cells.get(key)?;
    let mut in_window = times.iter().filter(|t| now.duration_since(**t) < window);
    let oldest = *in_window.next()?;
    (in_window.count() + 1 >= limit).then(|| (oldest + window).saturating_duration_since(now))
}

/// 记一次失败；条数封顶在阈值（到了就不再追加——被拒的尝试由调用方
/// 不记账，这里只兜并发超调）。返回记账后这个键是否已到阈值。
fn push(
    cells: &mut HashMap<String, VecDeque<Instant>>,
    key: String,
    limit: usize,
    window: Duration,
    now: Instant,
) -> bool {
    let times = cells.entry(key).or_default();
    drop_expired(times, window, now);
    if times.len() < limit {
        times.push_back(now);
    }
    times.len() >= limit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d))
    }

    /// 自定义策略（窗 60 秒）；阈值按用例给。
    fn policy(max_per_account: usize, max_per_ip: usize) -> LoginThrottlePolicy {
        LoginThrottlePolicy {
            max_per_account,
            max_per_ip,
            window: Duration::from_secs(60),
        }
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn fail(
        t: &FailureTracker,
        p: &LoginThrottlePolicy,
        ip: Option<IpAddr>,
        account: &str,
        now: Instant,
    ) {
        let _ = t.record_failure(p, ip, account, now);
    }

    fn denied(
        t: &FailureTracker,
        p: &LoginThrottlePolicy,
        ip: Option<IpAddr>,
        account: &str,
        now: Instant,
    ) -> Verdict {
        t.check(p, ip, account, now)
    }

    #[test]
    fn stays_quiet_below_the_threshold() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(3, 5);
        let ip = Some(v4(10, 0, 0, 1));
        fail(&t, &p, ip, "alice", t0);
        fail(&t, &p, ip, "alice", t0 + secs(10));
        assert_eq!(denied(&t, &p, ip, "alice", t0 + secs(11)), Verdict::Allow);
    }

    #[test]
    fn denies_at_the_account_threshold_and_tells_when_the_oldest_failure_expires() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(3, 100);
        let ip = Some(v4(10, 0, 0, 1));
        for i in 0..3 {
            fail(&t, &p, ip, "alice", t0 + secs(i * 10));
        }
        assert_eq!(
            denied(&t, &p, ip, "alice", t0 + secs(21)),
            Verdict::Deny {
                retry_after: secs(39)
            },
            "最老的一次在 t0，出窗在 t0+60"
        );
    }

    #[test]
    fn failures_age_out_of_the_window() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(3, 100);
        let ip = Some(v4(10, 0, 0, 1));
        for i in 0..3 {
            fail(&t, &p, ip, "alice", t0 + secs(i * 10));
        }
        assert!(matches!(
            denied(&t, &p, ip, "alice", t0 + secs(59)),
            Verdict::Deny { .. }
        ));
        assert_eq!(
            denied(&t, &p, ip, "alice", t0 + secs(60)),
            Verdict::Allow,
            "最老的一次整 60 秒出窗"
        );
    }

    /// 到期后不是整窗放开：窗内还剩阈值少一次的失败，放一次、再错就又拦，
    /// 平均每个「窗长 ÷ 阈值」放一次。
    #[test]
    fn after_the_block_decays_one_failure_re_blocks_until_the_next_one_expires() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(3, 100);
        let ip = Some(v4(10, 0, 0, 1));
        for i in 0..3 {
            fail(&t, &p, ip, "alice", t0 + secs(i * 10));
        }
        assert_eq!(denied(&t, &p, ip, "alice", t0 + secs(61)), Verdict::Allow);
        let reached = t.record_failure(&p, ip, "alice", t0 + secs(61));
        assert_eq!(
            reached,
            Reached {
                account: true,
                ip: false
            }
        );
        assert_eq!(
            denied(&t, &p, ip, "alice", t0 + secs(62)),
            Verdict::Deny {
                retry_after: secs(8)
            },
            "现在最老的是 t0+10，出窗在 t0+70"
        );
    }

    #[test]
    fn the_address_dimension_counts_failures_across_accounts() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(100, 3);
        let ip = Some(v4(10, 0, 0, 1));
        for name in ["alice", "bob", "carol"] {
            fail(&t, &p, ip, name, t0);
        }
        assert_eq!(
            denied(&t, &p, ip, "dave", t0 + secs(1)),
            Verdict::Deny {
                retry_after: secs(59)
            }
        );
        assert_eq!(
            denied(&t, &p, Some(v4(10, 0, 0, 2)), "alice", t0 + secs(1)),
            Verdict::Allow,
            "别的地址不受牵连"
        );
    }

    #[test]
    fn the_account_dimension_counts_failures_across_addresses() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(3, 100);
        for i in 1..=3u64 {
            fail(&t, &p, Some(v4(10, 0, 0, i as u8)), "alice", t0 + secs(i));
        }
        assert_eq!(
            denied(&t, &p, Some(v4(10, 0, 0, 9)), "alice", t0 + secs(10)),
            Verdict::Deny {
                retry_after: secs(51)
            },
            "换地址也进不来；等待按账号的最老一次算"
        );
    }

    #[test]
    fn both_dimensions_blocking_reports_the_longer_wait() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(3, 3);
        let ip = Some(v4(10, 0, 0, 1));
        fail(&t, &p, ip, "bob", t0);
        for i in 1..=3u64 {
            fail(&t, &p, ip, "alice", t0 + secs(i * 10));
        }
        // 账号三次：最老 t0+10，还要 39 秒；地址三次封顶（最老 t0），还要 29 秒——取长者
        assert_eq!(
            denied(&t, &p, ip, "alice", t0 + secs(31)),
            Verdict::Deny {
                retry_after: secs(39)
            }
        );
    }

    #[test]
    fn without_an_address_only_the_account_dimension_counts() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(100, 1);
        for i in 0..5 {
            fail(&t, &p, None, "alice", t0 + secs(i));
        }
        assert_eq!(
            denied(&t, &p, None, "alice", t0 + secs(6)),
            Verdict::Allow,
            "地址阈值 1 也不该因缺地址而生效"
        );
        assert_eq!(t.key_count(), 1, "缺地址不建地址键");
    }

    #[test]
    fn a_dimension_at_zero_is_off() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(0, 0);
        let ip = Some(v4(10, 0, 0, 1));
        for i in 0..50 {
            assert_eq!(
                t.record_failure(&p, ip, "alice", t0 + secs(i)),
                Reached::default()
            );
        }
        assert_eq!(denied(&t, &p, ip, "alice", t0 + secs(50)), Verdict::Allow);
        assert_eq!(t.key_count(), 0, "关着的维度不落键");
    }

    #[test]
    fn a_successful_login_clears_that_account_and_only_that_account() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(2, 100);
        let ip = Some(v4(10, 0, 0, 1));
        for name in ["alice", "bob"] {
            fail(&t, &p, ip, name, t0);
            fail(&t, &p, ip, name, t0 + secs(1));
        }
        t.clear_account("alice");
        assert_eq!(denied(&t, &p, ip, "alice", t0 + secs(2)), Verdict::Allow);
        assert!(
            matches!(
                denied(&t, &p, ip, "bob", t0 + secs(2)),
                Verdict::Deny { .. }
            ),
            "别的账号不动"
        );
        let tight = policy(100, 4);
        assert!(
            matches!(
                denied(&t, &tight, ip, "alice", t0 + secs(2)),
                Verdict::Deny { .. }
            ),
            "地址维度的失败不随成功清掉"
        );
    }

    #[test]
    fn keys_are_isolated_by_exact_name() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(1, 100);
        fail(&t, &p, Some(v4(10, 0, 0, 1)), "alice", t0);
        assert!(matches!(
            denied(&t, &p, Some(v4(10, 0, 0, 1)), "alice", t0),
            Verdict::Deny { .. }
        ));
        assert_eq!(
            denied(&t, &p, Some(v4(10, 0, 0, 1)), "alice2", t0),
            Verdict::Allow,
            "前缀相同的账号名不是同一个键"
        );
        let wide = policy(100, 1);
        assert_eq!(
            denied(&t, &wide, Some(v4(10, 0, 0, 10)), "alice9", t0),
            Verdict::Allow,
            "10.0.0.1 与 10.0.0.10 不是同一个键"
        );
    }

    /// 条数封顶在阈值：到阈值之后还在路上的失败（并发超调）不再追加
    /// ——不封顶的话被拦期间每次超调都把拦截往后推，窗走不完。
    #[test]
    fn a_key_never_holds_more_failures_than_its_threshold() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(3, 100);
        let ip = Some(v4(10, 0, 0, 1));
        // 每 10 秒来一次、连来六次（阈值 3）：只有最先的三次留得下
        for i in 0..6u64 {
            fail(&t, &p, ip, "alice", t0 + secs(i * 10));
        }
        assert_eq!(
            denied(&t, &p, ip, "alice", t0 + secs(59)),
            Verdict::Deny {
                retry_after: secs(1)
            }
        );
        assert_eq!(
            denied(&t, &p, ip, "alice", t0 + secs(60)),
            Verdict::Allow,
            "留得下的只有最先三次——最早一次出窗后窗内只剩两次，不再拦"
        );
    }

    #[test]
    fn stale_keys_are_swept_once_the_table_grows() {
        let (t, t0) = (FailureTracker::new(), Instant::now());
        let p = policy(100, 1);
        for i in 0..CLEANUP_THRESHOLD {
            fail(&t, &p, None, &format!("user-{i}"), t0);
        }
        assert_eq!(t.key_count(), CLEANUP_THRESHOLD, "没过阈值不扫");
        fail(&t, &p, None, "fresh", t0 + secs(120));
        assert_eq!(t.key_count(), 1, "过阈值后出窗的键全清，只剩当窗的");
    }

    #[test]
    fn default_policy_is_ten_per_account_thirty_per_address_in_fifteen_minutes() {
        let p = LoginThrottlePolicy::default();
        assert_eq!(p.max_per_account, 10);
        assert_eq!(p.max_per_ip, 30);
        assert_eq!(p.window, secs(900));
    }
}
