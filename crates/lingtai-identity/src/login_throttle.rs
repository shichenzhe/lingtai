//! 登录失败限流的计数件（纯逻辑，进程内状态）：滑动窗 + 两个维度。
//!
//! 两个维度各自计数——按客户端地址（跨账号，挡单点喷洒与单点猜口令）
//! 与按账号（跨地址，挡分散到多个地址猜同一个账号）；任一维度在窗内
//! 的次数达到阈值即拒，到期自动放行（最老的一次出窗）。
//!
//! 判定即占位：放行的同一次加锁里先记一笔「在途」，验完确是错口令才
//! 留作失败（[`Reservation::commit`]），其余结局随 [`Reservation`]
//! 析构撤回——于是任一窗长内真去验凭证的次数至多等于阈值，并发突发
//! 也突不破。调用方传入「现在」（单测用可控时钟走窗）；状态只在进程
//! 内存，重启清零、多副本各计各的。

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, RwLock};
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

/// 哪些维度正好在阈值上：一次失败落定时它推满的维度（审计 payload 的
/// `blocked_by`），或一次尝试被拒时在拦的维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Reached {
    pub account: bool,
    pub ip: bool,
}

/// 这次尝试被拒的详情（等待建议 + 留痕用的两个数）：两个维度都在拦时
/// `refused` 报账号维度的累计，否则报地址维度的。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Denied {
    /// 距最早一次失败出窗（那一次出窗即恢复）。
    pub retry_after: Duration,
    /// 现在在拦的维度。
    pub blocked_by: Reached,
    /// 拦着的键在这一轮拦截里累计被拒了多少次（再被放行即从头数）。
    pub refused: u64,
}

/// 键表达到这个条数时，下一次占位顺带全扫一遍：清掉出窗的时刻与空键
/// （每个键至多阈值条，占内存的是键数；扫描只是兜底，触发线会随在窗
/// 键数上抬——见 [`FailureTracker::reserve`]）。
const CLEANUP_THRESHOLD: usize = 4096;

/// 登录失败限流的运行态（组合根构造一次，进程内常驻）。
#[derive(Debug)]
pub struct LoginThrottleState {
    tracker: Arc<FailureTracker>,
    policy: LoginThrottlePolicy,
}

impl Default for LoginThrottleState {
    fn default() -> Self {
        Self::new(LoginThrottlePolicy::default())
    }
}

impl LoginThrottleState {
    /// 以给定策略构造（组合根按 `[auth.ldap]` 的生效值装配一次）。
    pub fn new(policy: LoginThrottlePolicy) -> Self {
        Self {
            tracker: Arc::new(FailureTracker::new()),
            policy,
        }
    }

    /// 一次登录调用的守卫：`ip` = 客户端地址（取不到时 `None`——地址
    /// 维度不参与，不能把「没有地址」当成同一个地址）。
    pub fn guard(&self, ip: Option<IpAddr>, face: &'static str) -> LoginGuard {
        LoginGuard {
            tracker: Arc::clone(&self.tracker),
            policy: self.policy,
            ip,
            face,
        }
    }
}

/// 一次登录调用的限流上下文：客户端地址 + 入口面标签（审计 payload
/// 的 `ip` / `face`）。
#[derive(Debug, Clone)]
pub struct LoginGuard {
    tracker: Arc<FailureTracker>,
    policy: LoginThrottlePolicy,
    ip: Option<IpAddr>,
    face: &'static str,
}

impl LoginGuard {
    /// 这次尝试放不放行；放行即占位。`Err` = 被拒的详情（两个维度都拦时
    /// 等待取较长者）。
    pub(crate) fn reserve(&self, account: &str, now: Instant) -> Result<Reservation, Denied> {
        self.tracker
            .reserve(&self.policy, self.ip.as_ref(), account, now)
            .map(|reached| Reservation {
                tracker: Arc::clone(&self.tracker),
                policy: self.policy,
                ip: self.ip,
                account: account.to_string(),
                at: now,
                reached,
                held: true,
            })
    }

    /// 客户端地址（取不到为 `None`）。
    pub(crate) fn ip(&self) -> Option<IpAddr> {
        self.ip
    }

    /// 入口面标签。
    pub(crate) fn face(&self) -> &'static str {
        self.face
    }

    /// 凭证验证通过：清掉该账号的失败（地址维度的不清——一个有效账号
    /// 登录一次不该替同一地址上的猜测赎罪）。
    pub(crate) fn verified(&self, account: &str) {
        self.tracker.clear_account(account);
    }
}

/// 占下的名额：验完确是错口令就 `commit`（留作一次失败）；其余任何
/// 结局随析构撤回。
#[must_use = "不 commit 的占位会在析构时撤回"]
#[derive(Debug)]
pub(crate) struct Reservation {
    tracker: Arc<FailureTracker>,
    policy: LoginThrottlePolicy,
    ip: Option<IpAddr>,
    account: String,
    at: Instant,
    /// 占位时正好把维度填满——落定时复核一次（[`Reservation::commit`]）。
    reached: Reached,
    held: bool,
}

impl Reservation {
    /// 这次尝试确实验错了凭证：占位留作一次失败，返回落定时仍在阈值上
    /// 的维度（它占下之后若有更早的占位被撤回或出窗，维度就不再满）。
    pub(crate) fn commit(mut self, now: Instant) -> Reached {
        self.held = false;
        self.tracker.landed(
            &self.policy,
            self.ip.as_ref(),
            &self.account,
            now,
            self.reached,
        )
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.held {
            self.tracker
                .release(&self.policy, self.ip.as_ref(), &self.account, self.at);
        }
    }
}

/// 时刻表（进程内，随运行态常驻）；一次加锁里完成判定与占位。
#[derive(Debug)]
struct FailureTracker {
    table: RwLock<Table>,
}

/// 键表：各键的格 + 下一次清扫的触发条数。
#[derive(Debug, Default)]
struct Table {
    cells: HashMap<String, Cell>,
    /// 上次清扫后在窗键数的两倍（0 = 还没扫过，按 [`CLEANUP_THRESHOLD`]）。
    sweep_at: usize,
}

/// 一个键上的账：失败时刻表（占位与落定的失败都算）与这一轮拦截里
/// 累计被拒的次数（键再被放行即清零）。
#[derive(Debug, Default)]
struct Cell {
    times: VecDeque<Instant>,
    refused: u64,
}

impl FailureTracker {
    fn new() -> Self {
        Self {
            table: RwLock::new(Table::default()),
        }
    }

    /// 判定并占位：任一在用的维度在窗内已到阈值 → 拒（不占位，拦着的
    /// 键的被拒计数各加一）。
    fn reserve(
        &self,
        policy: &LoginThrottlePolicy,
        ip: Option<&IpAddr>,
        account: &str,
        now: Instant,
    ) -> Result<Reached, Denied> {
        let mut table = self.write();
        // 清扫腾不出位置（键都在窗内）时把触发线抬到在窗键数的两倍：
        // 两次清扫之间至少进了同样多的新键，摊还 O(1)——否则键表停在
        // 线上时每次占位都全扫一遍，耗时随在窗键数线性涨，还是在写锁里
        if table.cells.len() >= table.sweep_at.max(CLEANUP_THRESHOLD) {
            table.cells.retain(|_, cell| {
                drop_expired(&mut cell.times, policy.window, now);
                !cell.times.is_empty()
            });
            table.sweep_at = table.cells.len().saturating_mul(2);
        }
        let cells = &mut table.cells;
        let mut wait = None;
        let mut blocking = Reached::default();
        if policy.max_per_account > 0 {
            wait = wait_until(
                cells,
                &account_key(account),
                policy.max_per_account,
                policy.window,
                now,
            );
            blocking.account = wait.is_some();
        }
        if policy.max_per_ip > 0
            && let Some(addr) = ip
        {
            let ip_wait = wait_until(cells, &ip_key(addr), policy.max_per_ip, policy.window, now);
            blocking.ip = ip_wait.is_some();
            wait = wait.max(ip_wait);
        }
        if let Some(retry_after) = wait {
            let mut refused = 0;
            if blocking.account {
                refused = bump_refused(cells, &account_key(account));
            }
            if blocking.ip
                && let Some(addr) = ip
            {
                let on_ip = bump_refused(cells, &ip_key(addr));
                if !blocking.account {
                    refused = on_ip;
                }
            }
            return Err(Denied {
                retry_after,
                blocked_by: blocking,
                refused,
            });
        }
        let mut reached = Reached::default();
        if policy.max_per_account > 0 {
            reached.account = push(
                cells,
                account_key(account),
                policy.max_per_account,
                policy.window,
                now,
            );
        }
        if policy.max_per_ip > 0
            && let Some(addr) = ip
        {
            reached.ip = push(cells, ip_key(addr), policy.max_per_ip, policy.window, now);
        }
        Ok(reached)
    }

    /// 占位落定为失败时复核：占位时填满的维度现在还满不满。
    fn landed(
        &self,
        policy: &LoginThrottlePolicy,
        ip: Option<&IpAddr>,
        account: &str,
        now: Instant,
        mut reached: Reached,
    ) -> Reached {
        let table = self.write();
        reached.account &= policy.max_per_account > 0
            && is_full(
                &table.cells,
                &account_key(account),
                policy.max_per_account,
                policy.window,
                now,
            );
        reached.ip &= ip.is_some_and(|addr| {
            is_full(
                &table.cells,
                &ip_key(addr),
                policy.max_per_ip,
                policy.window,
                now,
            )
        });
        reached
    }

    /// 撤回一笔没有落到失败上的占位。
    fn release(
        &self,
        policy: &LoginThrottlePolicy,
        ip: Option<&IpAddr>,
        account: &str,
        at: Instant,
    ) {
        let mut table = self.write();
        let cells = &mut table.cells;
        remove_one(cells, &account_key(account), at);
        if policy.max_per_ip > 0
            && let Some(addr) = ip
        {
            remove_one(cells, &ip_key(addr), at);
        }
    }

    fn clear_account(&self, account: &str) {
        self.write().cells.remove(&account_key(account));
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, Table> {
        match self.table.write() {
            Ok(table) => table,
            // 中毒锁：限流是可用性防护而非安全边界，拿底层表继续服务
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// 键数（仅单测断言惰性清理用）。
    #[cfg(test)]
    fn key_count(&self) -> usize {
        match self.table.read() {
            Ok(table) => table.cells.len(),
            Err(poisoned) => poisoned.into_inner().cells.len(),
        }
    }
}

fn account_key(account: &str) -> String {
    format!("a:{account}")
}

/// 限流用的地址键：IPv6 取前 64 位——一个终端通常至少握有整个 /64，逐
/// 地址计数等于没限；IPv4 映射的 IPv6 先归一为 IPv4。审计记的仍是原地址。
pub fn limiter_address(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
        v4 => v4,
    }
}

fn ip_key(ip: &IpAddr) -> String {
    format!("i:{}", limiter_address(*ip))
}

/// 这个键又被拒了一次；返回这一轮的累计。
fn bump_refused(cells: &mut HashMap<String, Cell>, key: &str) -> u64 {
    let cell = cells.get_mut(key).expect("在拦的键窗内必有失败，格一定在");
    cell.refused = cell.refused.saturating_add(1);
    cell.refused
}

/// 丢掉已出窗的时刻。
fn drop_expired(times: &mut VecDeque<Instant>, window: Duration, now: Instant) {
    while times
        .front()
        .is_some_and(|t| now.duration_since(*t) >= window)
    {
        times.pop_front();
    }
}

/// 这个键在窗内的次数（占位与落定的失败都算）与最早一次的时刻；没有
/// 在窗的条目时为 `None`（只读，不改动时刻表）。
fn in_window(
    cells: &HashMap<String, Cell>,
    key: &str,
    window: Duration,
    now: Instant,
) -> Option<(usize, Instant)> {
    let times = &cells.get(key)?.times;
    let mut fresh = times.iter().filter(|t| now.duration_since(**t) < window);
    let oldest = *fresh.next()?;
    Some((fresh.count() + 1, oldest))
}

/// 这个键现在拦不拦：窗内的次数到了阈值就拦，等到最老的一次出窗。
fn wait_until(
    cells: &HashMap<String, Cell>,
    key: &str,
    limit: usize,
    window: Duration,
    now: Instant,
) -> Option<Duration> {
    let (count, oldest) = in_window(cells, key, window, now)?;
    (count >= limit).then(|| (oldest + window).saturating_duration_since(now))
}

fn is_full(
    cells: &HashMap<String, Cell>,
    key: &str,
    limit: usize,
    window: Duration,
    now: Instant,
) -> bool {
    in_window(cells, key, window, now).is_some_and(|(count, _)| count >= limit)
}

/// 记一笔（占位）；放行说明这个键现在不拦，上一轮的被拒计数作废。
/// 返回记完后这个键是否正好到阈值。
fn push(
    cells: &mut HashMap<String, Cell>,
    key: String,
    limit: usize,
    window: Duration,
    now: Instant,
) -> bool {
    let cell = cells.entry(key).or_default();
    drop_expired(&mut cell.times, window, now);
    cell.times.push_back(now);
    cell.refused = 0;
    cell.times.len() >= limit
}

/// 摘掉一笔占位；键空了连键一起摘。
fn remove_one(cells: &mut HashMap<String, Cell>, key: &str, at: Instant) {
    let now_empty = match cells.get_mut(key) {
        Some(cell) => {
            if let Some(pos) = cell.times.iter().position(|t| *t == at) {
                cell.times.remove(pos);
            }
            cell.times.is_empty()
        }
        None => return,
    };
    if now_empty {
        cells.remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d))
    }

    fn v6(s: &str) -> IpAddr {
        s.parse().unwrap()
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

    /// 这次调用的守卫（地址按用例给）。
    fn guard(st: &LoginThrottleState, ip: Option<IpAddr>) -> LoginGuard {
        st.guard(ip, "test")
    }

    /// 占位并落定为一次失败。
    fn fail(g: &LoginGuard, account: &str, now: Instant) -> Reached {
        g.reserve(account, now).unwrap().commit(now)
    }

    /// 这次尝试的等待建议：`None` = 放行（占位随即撤回，不占名额）。
    fn wait_of(g: &LoginGuard, account: &str, now: Instant) -> Option<Duration> {
        g.reserve(account, now)
            .err()
            .map(|denied| denied.retry_after)
    }

    /// 这次尝试被拒的详情（放行则 panic）。
    fn denied_of(g: &LoginGuard, account: &str, now: Instant) -> Denied {
        g.reserve(account, now).expect_err("应被拒")
    }

    #[test]
    fn stays_quiet_below_the_threshold() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 5)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        fail(&g, "alice", t0);
        fail(&g, "alice", t0 + secs(10));
        assert_eq!(wait_of(&g, "alice", t0 + secs(11)), None);
    }

    #[test]
    fn denies_at_the_account_threshold_and_tells_when_the_oldest_failure_expires() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 100)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for i in 0..3u64 {
            fail(&g, "alice", t0 + secs(i * 10));
        }
        assert_eq!(
            wait_of(&g, "alice", t0 + secs(21)),
            Some(secs(39)),
            "最老的一次在 t0，出窗在 t0+60"
        );
    }

    #[test]
    fn failures_age_out_of_the_window() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 100)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for i in 0..3u64 {
            fail(&g, "alice", t0 + secs(i * 10));
        }
        assert!(wait_of(&g, "alice", t0 + secs(59)).is_some());
        assert_eq!(
            wait_of(&g, "alice", t0 + secs(60)),
            None,
            "最老的一次整 60 秒出窗"
        );
    }

    /// 到期后不是整窗放开：窗内还剩阈值少一次的失败，放一次、再错就又拦。
    #[test]
    fn after_the_block_decays_one_failure_re_blocks_until_the_next_one_expires() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 100)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for i in 0..3u64 {
            fail(&g, "alice", t0 + secs(i * 10));
        }
        assert_eq!(wait_of(&g, "alice", t0 + secs(61)), None);
        assert_eq!(
            fail(&g, "alice", t0 + secs(61)),
            Reached {
                account: true,
                ip: false
            }
        );
        assert_eq!(
            wait_of(&g, "alice", t0 + secs(62)),
            Some(secs(8)),
            "现在最老的是 t0+10，出窗在 t0+70"
        );
    }

    #[test]
    fn the_address_dimension_counts_failures_across_accounts() {
        let (st, t0) = (LoginThrottleState::new(policy(100, 3)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for name in ["alice", "bob"] {
            assert_eq!(
                fail(&g, name, t0),
                Reached::default(),
                "{name}：地址上还没到阈值"
            );
        }
        assert_eq!(
            fail(&g, "carol", t0),
            Reached {
                account: false,
                ip: true
            },
            "第三次把地址维度推到阈值"
        );
        assert_eq!(wait_of(&g, "dave", t0 + secs(1)), Some(secs(59)));
        assert_eq!(
            wait_of(&guard(&st, Some(v4(10, 0, 0, 2))), "alice", t0 + secs(1)),
            None,
            "别的地址不受牵连"
        );
    }

    /// 限流用的地址键：IPv6 归到 /64（一个终端通常至少握有整个 /64，
    /// 逐地址计数等于没限）；IPv4 映射的 IPv6 归一为 IPv4。
    #[test]
    fn limiter_address_keeps_the_first_half_of_an_ipv6_address() {
        assert_eq!(
            limiter_address(v6("2001:db8:1:2:3:4:5:6")),
            v6("2001:db8:1:2::")
        );
        assert_eq!(
            limiter_address(v6("::ffff:198.51.100.7")),
            v4(198, 51, 100, 7)
        );
        let v4 = v4(198, 51, 100, 7);
        assert_eq!(limiter_address(v4), v4);
    }

    /// 地址维度按 /64 计：同一段里的地址共用一份配额，别的段不受牵连
    ///（`2001:db8:1::10` 与 `2001:db8:1::ffff:1` 同段）。
    #[test]
    fn the_address_dimension_counts_ipv6_per_prefix() {
        let (st, t0) = (LoginThrottleState::new(policy(100, 2)), Instant::now());
        assert_eq!(
            fail(&guard(&st, Some(v6("2001:db8:1::10"))), "alice", t0),
            Reached::default(),
            "段上第一次：还没到阈值"
        );
        assert_eq!(
            fail(&guard(&st, Some(v6("2001:db8:1::ffff:1"))), "bob", t0),
            Reached {
                account: false,
                ip: true
            },
            "同段的第二个地址把这一段推到阈值"
        );
        assert_eq!(
            wait_of(
                &guard(&st, Some(v6("2001:db8:1::abcd"))),
                "bob",
                t0 + secs(1)
            ),
            Some(secs(59)),
            "同 /64 内轮换地址绕不过"
        );
        assert_eq!(
            wait_of(
                &guard(&st, Some(v6("2001:db8:2::10"))),
                "alice",
                t0 + secs(1)
            ),
            None,
            "别的 /64 不受牵连"
        );
    }

    #[test]
    fn the_account_dimension_counts_failures_across_addresses() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 100)), Instant::now());
        for i in 1..=3u64 {
            let g = guard(&st, Some(v4(10, 0, 0, i as u8)));
            let reached = fail(&g, "alice", t0 + secs(i));
            assert_eq!(
                reached,
                Reached {
                    account: i == 3,
                    ip: false
                },
                "只有第三次把账号维度推到阈值"
            );
        }
        let elsewhere = guard(&st, Some(v4(10, 0, 0, 9)));
        assert_eq!(
            wait_of(&elsewhere, "alice", t0 + secs(10)),
            Some(secs(51)),
            "换地址也进不来；等待按账号的最老一次算"
        );
    }

    #[test]
    fn both_dimensions_blocking_reports_the_longer_wait() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 3)), Instant::now());
        let x = Some(v4(10, 0, 0, 1));
        // 账号维度：三个地址各错一次，最老在 t0
        fail(&guard(&st, Some(v4(10, 0, 0, 2))), "alice", t0);
        fail(&guard(&st, Some(v4(10, 0, 0, 3))), "alice", t0 + secs(5));
        let g = guard(&st, x);
        fail(&g, "alice", t0 + secs(10));
        fail(&g, "bob", t0 + secs(25));
        assert_eq!(
            fail(&g, "carol", t0 + secs(28)),
            Reached {
                account: false,
                ip: true
            },
            "地址维度：alice + bob + carol 在 x 上凑满三次"
        );
        assert_eq!(
            wait_of(&g, "alice", t0 + secs(30)),
            Some(secs(40)),
            "账号还要 30 秒、地址还要 40 秒——取长者"
        );
    }

    #[test]
    fn without_an_address_only_the_account_dimension_counts() {
        let (st, t0) = (LoginThrottleState::new(policy(2, 1)), Instant::now());
        let g = guard(&st, None);
        fail(&g, "alice", t0);
        assert_eq!(
            fail(&g, "bob", t0 + secs(1)),
            Reached::default(),
            "地址阈值是 1，但缺地址时它不参与：换账号照常放行"
        );
        assert_eq!(
            fail(&g, "alice", t0 + secs(2)),
            Reached {
                account: true,
                ip: false
            },
            "账号维度照常到阈值"
        );
        assert_eq!(wait_of(&g, "alice", t0 + secs(3)), Some(secs(57)));
        assert_eq!(st.tracker.key_count(), 2, "缺地址不建地址键");
    }

    #[test]
    fn a_dimension_at_zero_is_off() {
        let (st, t0) = (LoginThrottleState::new(policy(0, 0)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for i in 0..50u64 {
            assert_eq!(fail(&g, "alice", t0 + secs(i)), Reached::default());
            assert_eq!(
                fail(&g, &format!("user-{i}"), t0 + secs(i)),
                Reached::default()
            );
        }
        assert_eq!(wait_of(&g, "alice", t0 + secs(50)), None);
        assert_eq!(st.tracker.key_count(), 0, "关着的维度不落键");
    }

    /// 只开一个维度时它单独生效（另一个配 0）。
    #[test]
    fn each_dimension_runs_alone() {
        let (st, t0) = (LoginThrottleState::new(policy(0, 2)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        assert_eq!(fail(&g, "alice", t0), Reached::default());
        assert_eq!(
            fail(&g, "bob", t0 + secs(1)),
            Reached {
                account: false,
                ip: true
            },
            "地址维度到阈值"
        );
        assert_eq!(wait_of(&g, "carol", t0 + secs(2)), Some(secs(58)));

        let (st, t0) = (LoginThrottleState::new(policy(2, 0)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        fail(&g, "alice", t0);
        assert_eq!(
            fail(&g, "alice", t0 + secs(1)),
            Reached {
                account: true,
                ip: false
            }
        );
        assert_eq!(
            wait_of(&g, "bob", t0 + secs(2)),
            None,
            "地址维度关着：同一地址的别的账号不受影响"
        );
    }

    #[test]
    fn a_successful_login_clears_that_account_and_only_that_account() {
        let (st, t0) = (LoginThrottleState::new(policy(2, 100)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for name in ["alice", "bob"] {
            fail(&g, name, t0);
            fail(&g, name, t0 + secs(1));
        }
        g.verified("alice");
        assert_eq!(wait_of(&g, "alice", t0 + secs(2)), None, "该账号的失败已清");
        assert!(wait_of(&g, "bob", t0 + secs(2)).is_some(), "别的账号不动");
    }

    #[test]
    fn a_successful_login_does_not_clear_the_address_dimension() {
        let (st, t0) = (LoginThrottleState::new(policy(2, 4)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for name in ["alice", "bob"] {
            fail(&g, name, t0);
            fail(&g, name, t0 + secs(1));
        }
        g.verified("alice");
        assert!(
            wait_of(&g, "alice", t0 + secs(2)).is_some(),
            "地址上的四次失败不随成功清掉"
        );
        // 验证通过的那次尝试本身不占名额：在地址出窗后能进
        assert_eq!(wait_of(&g, "alice", t0 + secs(61)), None);
    }

    /// 没落到失败上的占位随析构撤回（验对了、上游不可达、请求中途
    /// 断掉）；在途的占位先占着名额。
    #[test]
    fn a_reservation_that_does_not_end_in_a_failure_is_released() {
        let (st, t0) = (LoginThrottleState::new(policy(1, 1)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for i in 0..5u64 {
            drop(g.reserve("alice", t0 + secs(i)).unwrap());
        }
        assert_eq!(st.tracker.key_count(), 0, "撤回后不留键");
        let slot = g.reserve("alice", t0 + secs(10)).unwrap();
        assert!(
            wait_of(&g, "bob", t0 + secs(11)).is_some(),
            "在途的占位占着地址上的名额（阈值 1）"
        );
        assert_eq!(
            slot.commit(t0 + secs(10)),
            Reached {
                account: true,
                ip: true
            }
        );
    }

    /// 标记得经得起落定时的复核：占位时填满维度的名额，若在它落定前有
    /// 更早的占位被撤回，落定时维度并不满——这一行不能标成跨过阈值。
    #[test]
    fn a_slot_that_filled_the_dimension_is_not_flagged_once_it_is_no_longer_full() {
        let (st, t0) = (LoginThrottleState::new(policy(2, 0)), Instant::now());
        let g = guard(&st, None);
        let first = g.reserve("alice", t0).unwrap();
        let second = g.reserve("alice", t0 + secs(1)).unwrap();
        drop(first);
        assert_eq!(
            second.commit(t0 + secs(2)),
            Reached::default(),
            "落定时窗内只有这一次的失败，账号维度没满"
        );
        assert_eq!(wait_of(&g, "alice", t0 + secs(2)), None, "确实没拦");
    }

    /// 地址维度同样要复核：后占的名额落定时，同地址更早的占位已被撤回。
    #[test]
    fn the_address_dimension_is_re_checked_when_the_slot_lands() {
        let (st, t0) = (LoginThrottleState::new(policy(10, 2)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        let first = g.reserve("alice", t0).unwrap();
        let second = g.reserve("bob", t0 + secs(1)).unwrap();
        drop(first);
        assert_eq!(
            second.commit(t0 + secs(2)),
            Reached::default(),
            "落定时这个地址窗内只有一次失败"
        );
    }

    #[test]
    fn keys_are_isolated_by_exact_name() {
        let (st, t0) = (LoginThrottleState::new(policy(1, 100)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        fail(&g, "alice", t0);
        assert!(wait_of(&g, "alice", t0).is_some());
        assert_eq!(
            wait_of(&g, "alice2", t0),
            None,
            "前缀相同的账号名不是同一个键"
        );
        let (st, t0) = (LoginThrottleState::new(policy(100, 1)), Instant::now());
        fail(&guard(&st, Some(v4(10, 0, 0, 1))), "alice9", t0);
        assert_eq!(
            wait_of(&guard(&st, Some(v4(10, 0, 0, 10))), "alice9", t0),
            None,
            "10.0.0.1 与 10.0.0.10 不是同一个键"
        );
    }

    /// 被拒的次数按键累计、随每次拒绝报出来：拦着的键从第 1 次被拒起
    /// 往上数，再被放行过一次就从头数（新的一轮拦截）。
    #[test]
    fn refusals_are_counted_until_the_key_is_admitted_again() {
        let (st, t0) = (LoginThrottleState::new(policy(2, 100)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        fail(&g, "alice", t0);
        fail(&g, "alice", t0);
        let d = denied_of(&g, "alice", t0 + secs(1));
        assert_eq!(
            d.blocked_by,
            Reached {
                account: true,
                ip: false
            },
            "只有账号维度在拦"
        );
        assert_eq!(d.refused, 1);
        assert_eq!(denied_of(&g, "alice", t0 + secs(2)).refused, 2);
        assert_eq!(denied_of(&g, "alice", t0 + secs(3)).refused, 3);
        // 被拒不占名额：两次失败出窗后照常放行
        fail(&g, "alice", t0 + secs(60));
        fail(&g, "alice", t0 + secs(61));
        assert_eq!(
            denied_of(&g, "alice", t0 + secs(62)).refused,
            1,
            "放行过之后从 1 数起"
        );
    }

    /// 报哪一份计数：两个维度都在拦时报账号维度的（同一个账号被堵的
    /// 规模），只有地址维度在拦时报地址键的（同一地址上跨账号累计）。
    #[test]
    fn the_reported_count_follows_the_blocking_dimension() {
        let (st, t0) = (LoginThrottleState::new(policy(100, 2)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        fail(&g, "alice", t0);
        fail(&g, "bob", t0);
        let d = denied_of(&g, "carol", t0 + secs(1));
        assert_eq!(
            d.blocked_by,
            Reached {
                account: false,
                ip: true
            }
        );
        assert_eq!(d.refused, 1);
        assert_eq!(
            denied_of(&g, "dave", t0 + secs(2)).refused,
            2,
            "同一地址上的别的账号也记在这份里"
        );

        let (st, t0) = (LoginThrottleState::new(policy(2, 2)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        fail(&g, "alice", t0);
        fail(&g, "alice", t0);
        assert_eq!(
            denied_of(&g, "bob", t0).refused,
            1,
            "bob 的账号没满，是地址在拦"
        );
        let d = denied_of(&g, "alice", t0);
        assert_eq!(
            d.blocked_by,
            Reached {
                account: true,
                ip: true
            }
        );
        assert_eq!(d.refused, 1, "两个维度都在拦：报账号维度的计数");
    }

    /// 判定即占位：阈值 3 的键上同时挂 20 个在途尝试，只有 3 个拿得到
    /// 名额——并发突发突不破阈值（先判后记的话 20 个全过）。
    #[test]
    fn a_concurrent_burst_gets_only_threshold_slots() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 100)), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        let mut held = Vec::new();
        let mut refused = 0;
        for _ in 0..20 {
            match g.reserve("alice", t0) {
                Ok(slot) => held.push(slot),
                Err(_) => refused += 1,
            }
        }
        assert_eq!((held.len(), refused), (3, 17));
        assert_eq!(
            held.remove(2).commit(t0),
            Reached {
                account: true,
                ip: false
            },
            "第三个名额正好把账号维度推到阈值"
        );
        assert_eq!(
            held.remove(0).commit(t0),
            Reached::default(),
            "前两个不是跨阈值的那一次"
        );
    }

    #[test]
    fn stale_keys_are_swept_once_the_table_grows() {
        let (st, t0) = (LoginThrottleState::new(policy(100, 1)), Instant::now());
        let g = guard(&st, None);
        for i in 0..CLEANUP_THRESHOLD {
            fail(&g, &format!("user-{i}"), t0);
        }
        assert_eq!(st.tracker.key_count(), CLEANUP_THRESHOLD, "没到阈值不扫");
        fail(&g, "fresh", t0 + secs(120));
        assert_eq!(
            st.tracker.key_count(),
            1,
            "到了阈值后出窗的键全清，只剩当窗的"
        );
    }

    /// 键表大而键都在窗内时，清扫腾不出位置：下次清扫的触发线抬到在窗
    /// 键数的两倍，出窗的键攒到那条线才一起清——两次清扫之间至少进了
    /// 同样多的新键（摊还 O(1)；被拒的请求刷不出反复全扫）。
    #[test]
    fn sweeping_backs_off_while_the_keys_stay_in_the_window() {
        let (st, t0) = (LoginThrottleState::new(policy(3, 0)), Instant::now());
        let g = guard(&st, None);
        let cold = |i: usize| format!("cold-{i}");
        let live = |i: usize| format!("live-{i}");
        // 先进一批冷键，再进在窗键——表过清扫线那一刻扫过一次，冷键那时
        // 还在窗内，一个也清不掉
        for i in 0..CLEANUP_THRESHOLD - 1 {
            fail(&g, &cold(i), t0);
        }
        for i in 0..CLEANUP_THRESHOLD {
            fail(&g, &live(i), t0 + secs(30));
        }
        // 冷键出窗后：表还差一个到两倍线，这一次不扫
        let late = t0 + secs(61);
        fail(&g, &live(CLEANUP_THRESHOLD), late);
        assert_eq!(
            st.tracker.key_count(),
            2 * CLEANUP_THRESHOLD,
            "没到两倍线不扫，出窗的键先留着"
        );
        // 到线：出窗的键一次清掉，在窗的都在
        fail(&g, &live(CLEANUP_THRESHOLD + 1), late);
        assert_eq!(
            st.tracker.key_count(),
            CLEANUP_THRESHOLD + 2,
            "到两倍线才扫"
        );
    }

    #[test]
    fn default_policy_is_ten_per_account_thirty_per_address_in_fifteen_minutes() {
        let p = LoginThrottlePolicy::default();
        assert_eq!(p.max_per_account, 10);
        assert_eq!(p.max_per_ip, 30);
        assert_eq!(p.window, secs(900));
        let (st, t0) = (LoginThrottleState::default(), Instant::now());
        let g = guard(&st, Some(v4(10, 0, 0, 1)));
        for i in 0..9u64 {
            assert_eq!(fail(&g, "alice", t0 + secs(i)), Reached::default());
        }
        assert_eq!(
            fail(&g, "alice", t0 + secs(9)),
            Reached {
                account: true,
                ip: false
            },
            "第十次到阈值"
        );
        assert_eq!(
            wait_of(&g, "alice", t0 + secs(10)),
            Some(secs(890)),
            "最老的一次在 t0，出窗在 t0+900"
        );
    }
}
