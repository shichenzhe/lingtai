//! per-user 固定窗限流——token 指纹键 + HTTP 层 429 传输防护。
//!
//! 设计裁定见 `docs/archive/specs/2026-11-27-lingtai-m68-rate-limit-design.md`
//! （该文档为裁定权威）：
//!
//! - **算法 = 固定窗计数**：60s 窗 per-key 计数、周期翻转，
//!   `RwLock<HashMap<String, Cell>>` 写锁内 check-and-increment 原子
//!   （单机足够，不做 CAS 优化）；惰性清理兜底键空间增长（阈值触发全扫，
//!   不做周期 task——单机键空间为用户数级，从简）。
//! - **键 = 认证 token 的 sha256 前 16 hex**：中间件层轻提取
//!   （复用 [`crate::auth`] 三通道提取函数，同源不复制），不查库不解析
//!   用户；指纹不可逆推 token。**无 token = 无键 = 纯透传**（不计数
//!   不挂头——单机无鉴权态限流无意义）。
//! - **挂载面**：`/api/*`（[`crate::api::router`] 尾 layer）+
//!   `/mcp`（lib.rs 构建时同层挂）——MCP wire 零变化，429 是传输层
//!   错误非 wire 语义。
//! - **响应契约**：超限 → `429`、`Retry-After: <窗剩余秒>`、
//!   `X-RateLimit-Limit` 与 `X-RateLimit-Remaining: 0` 三头；未超限 →
//!   恒加 Limit/Remaining 两头（可观测性）；关闭（`rate_limit_per_min
//!   = 0` 不挂层）→ 零头零行为（零漂移铁则）。
//!
//! M101 C5 扩展（同文件同族——认证失败节流与 anon IP 限流同属传输
//! 防护面）：
//! - [`RateLimitStack`]：per-token 与 anon-IP 双限流器的挂载单元
//!   （任一启用即挂层，双关不挂——零漂移铁则不变）；
//! - 无凭据请求走 per-IP 键（`rate_limit_anon_per_min`，peer addr 取
//!   ConnectInfo extension——无 extension fail-open）；
//! - [`AuthFailThrottle`] + [`auth_fail_audit_mw`]：带凭据 401 的
//!   `user.login_failed` 节流事件（同指纹 5 分钟窗最多 1 条——防爆破
//!   事件洪水，Auth0 聚合审计口径）；
//! - [`LoginThrottle`]（挂在同一个节流器上）：口令猜测这一面的限流——
//!   判定即占位，在登录管道里（lingtai-identity `login_core`），这里只放
//!   装配态（策略 + 运行态）与取址。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use lingtai_identity::login_throttle::{
    LoginGuard, LoginThrottlePolicy, LoginThrottleState, limiter_address,
};
use lingtai_identity::middleware::API_LOGIN_PATH;

/// 固定窗长（60s 窗，`rate_limit_per_min` 即窗内配额）。
const WINDOW: Duration = Duration::from_secs(60);

/// `X-RateLimit-Limit` 头名（业界惯例头）。
const RATE_LIMIT_LIMIT: &str = "x-ratelimit-limit";
/// `X-RateLimit-Remaining` 头名。
const RATE_LIMIT_REMAINING: &str = "x-ratelimit-remaining";

/// 惰性清理阈值：map 键数超过该值时 check 顺带全扫过期窗
/// （`retain` 掉 `window_start` 已出窗的 Cell）。单机键空间小（用户数
/// 级），不做周期 task；万用户级 ~1MB 内存亦在阈值之下，清理只是兜底。
const CLEANUP_THRESHOLD: usize = 4096;

/// 限流键的 sha256 hex 截断长度（前 16 hex = 64 bit 指纹——
/// 万用户级碰撞概率可忽略，且截断进一步拉开与 users 表 `token_hash`
/// 全串形态的距离，杜绝限流键被挪作认证旁路的误用）。
const KEY_HEX_LEN: usize = 16;

/// `check` 判定结果（brief 接口契约：Allow 携余量 / Denied 携窗剩余秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// 放行（携本窗剩余额度——`X-RateLimit-Remaining` 头值）。
    Allow { remaining: u64 },
    /// 拒绝（携窗剩余秒——向上取整、至少 1，`Retry-After` 头值）。
    Denied { retry_after_secs: u64 },
}

/// 单 key 计数格：窗起点 + 窗内计数（写锁内整体读改写，无需原子字段）。
struct Cell {
    window_start: Instant,
    count: u64,
}

/// per-user 固定窗限流器。pub 的可见性只服务于 [`AppState`]
/// pub 字段类型与 e2e 构造（`RateLimiter::new`）；判定面 `check` 是
/// crate 内中间件专属。
pub struct RateLimiter {
    per_min: u64,
    cells: RwLockCellMap,
}

/// 锁包装：仅为了 `poison` 时 fail-open（限流是可用性防护而非安全边界
/// ——中毒（=持锁线程 panic，本模块逻辑无 panic 路径）时放行优于全站
/// 503；与认证锁的 fail-closed 取向刻意相反，见 [`RateLimiter::check`]）。
struct RwLockCellMap(RwLock<HashMap<String, Cell>>);

impl RwLockCellMap {
    fn write(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, Cell>> {
        match self.0.write() {
            Ok(g) => g,
            // 中毒锁：拿底层表继续服务（fail-open，见类型注释）
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl RateLimiter {
    /// 构造（`per_min` = 60s 窗内配额）。装配面只在 `> 0` 时构造
    /// （`run()` 对 `rate_limit_per_min` 的门——0 = 关 = 不挂层）；
    /// `0` 直构造的语义是恒拒（防御，不特殊处理）。
    pub fn new(per_min: u64) -> Self {
        Self {
            per_min,
            cells: RwLockCellMap(RwLock::new(HashMap::new())),
        }
    }

    /// 计数判定（真实时钟形态——中间件消费）。
    pub(crate) fn check(&self, key: &str) -> Decision {
        self.check_at(key, Instant::now())
    }

    /// `check` 的可注入时钟形态：窗翻转/惰性清理的单测驱动面（单测不
    /// 等 60s 真时间）。逻辑本体在此——写锁内 check-and-increment 原子
    /// （窗口边界并发由锁序保证，单机足够）。
    fn check_at(&self, key: &str, now: Instant) -> Decision {
        let mut cells = self.cells.write();
        // 惰性清理（阈值触发全扫，见 CLEANUP_THRESHOLD 注释）：先扫后计
        // ——本 key 即将 entry 占位，顺序无影响
        if cells.len() > CLEANUP_THRESHOLD {
            cells.retain(|_, c| now.duration_since(c.window_start) < WINDOW);
        }
        let cell = cells.entry(key.to_string()).or_insert(Cell {
            window_start: now,
            count: 0,
        });
        // 出窗翻转：窗起点重置到本次判定时刻（翻新配额）
        if now.duration_since(cell.window_start) >= WINDOW {
            cell.window_start = now;
            cell.count = 0;
        }
        if cell.count >= self.per_min {
            let elapsed = now.duration_since(cell.window_start);
            Decision::Denied {
                retry_after_secs: window_remaining_secs(elapsed),
            }
        } else {
            cell.count += 1;
            Decision::Allow {
                remaining: self.per_min - cell.count,
            }
        }
    }

    /// 键数观测（仅单测断言惰性清理用）。
    #[cfg(test)]
    fn key_count(&self) -> usize {
        match self.cells.0.read() {
            Ok(g) => g.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }
}

/// 限流键：`sha256(token)` 前 16 hex——token 指纹（同 token
/// 恒同键、不可逆推原文）。哈希原语复用 [`crate::auth::sha256_hex`]
/// （users 表 `token_hash` 同源函数，不复制口径）。
pub(crate) fn rate_limit_key(token: &str) -> String {
    crate::auth::sha256_hex(token)[..KEY_HEX_LEN].to_string()
}

/// 三通道凭证提取（rate_limit_mw 与 auth_fail_audit_mw 共用——取首个
/// 非空呈递，与 auth_mw 的 Bearer > X-Lingtai-Token > cookie 呈递序一致）。
fn extract_token(headers: &axum::http::HeaderMap) -> String {
    let bearer = crate::auth::bearer_token(headers);
    if !bearer.is_empty() {
        return bearer.to_string();
    }
    let x = crate::auth::x_lingtai_token(headers);
    if !x.is_empty() {
        return x.to_string();
    }
    crate::auth::cookie_token(headers).to_string()
}

/// 双限流器挂载单元（M101 C5）：per-token 与 anon-IP 任一启用即挂层
/// （`run()` 装配门），双关不挂（`None` 态两面零层零行为——零漂移铁则
/// 不变）。`anon_throttled` 是 anon 429 累计（stats `auth.anon_throttled`
/// 直读，进程内原子量零写放大）。
pub struct RateLimitStack {
    /// per-token 限流器（`rate_limit_per_min > 0` 时 Some）。
    pub(crate) per_token: Option<Arc<RateLimiter>>,
    /// anon IP 限流器（`rate_limit_anon_per_min > 0` 时 Some）。
    pub(crate) anon: Option<Arc<RateLimiter>>,
    /// anon 429 累计（进程生命周期，重启清零）。
    pub anon_throttled: std::sync::atomic::AtomicU64,
    /// 受信代理网段（`[server] trusted_proxies`，启动时解析）：非空时
    /// 来自这些网段的连接按 `X-Forwarded-For` 取客户端地址（[`client_ip`]）。
    pub(crate) trusted_proxies: Arc<[Cidr]>,
}

impl RateLimitStack {
    /// 装配（两器独立开关联动，`run()` 消费）。
    pub fn new(per_token: Option<Arc<RateLimiter>>, anon: Option<Arc<RateLimiter>>) -> Self {
        Self {
            per_token,
            anon,
            anon_throttled: std::sync::atomic::AtomicU64::new(0),
            trusted_proxies: Arc::from(Vec::new()),
        }
    }

    /// 带受信代理网段的装配（缺省空 = 不读转发头，行为不变）。
    pub fn with_trusted_proxies(mut self, trusted: Vec<Cidr>) -> Self {
        self.trusted_proxies = Arc::from(trusted);
        self
    }
}

/// 受信代理网段（`[server] trusted_proxies` 的解析产物）：地址 + 前缀长。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    prefix: u8,
}

impl Cidr {
    /// 解析 `a.b.c.d/n` / `x::y/n`；不带 `/` = 单地址（/32 或 /128）。
    /// 主机位不要求为零（比较时两侧同掩）。IPv4 映射地址
    /// （`::ffff:a.b.c.d`）归一成 IPv4、前缀减 96——对端地址已归一，
    /// 不归一永远匹配不上。
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("空串".into());
        }
        let (addr, prefix) = match raw.split_once('/') {
            None => (raw, None),
            Some((a, p)) => (a, Some(p)),
        };
        let parsed: IpAddr = addr
            .parse()
            .map_err(|_| format!("{addr:?} 不是合法 IP 地址"))?;
        let mapped = matches!(parsed, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some());
        let net = parsed.to_canonical();
        let max = match net {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        // 映射地址不带前缀 = 单个 IPv4 地址（已归一，`max` 即 32）；带前缀
        // 则按 IPv6 写法解析后减 96
        let prefix = match prefix {
            None => max,
            Some(p) => {
                let p = p
                    .parse::<u8>()
                    .map_err(|_| format!("前缀长度 {p:?} 不是 0–128 的整数"))?;
                if mapped {
                    if p < 96 {
                        return Err(format!(
                            "IPv4 映射地址 {addr} 的前缀长度 {p} 小于 96——盖不住 IPv4 部分"
                        ));
                    }
                    p - 96
                } else {
                    p
                }
            }
        };
        if prefix > max {
            return Err(format!("前缀长度 {prefix} 超过该地址版本的上限 {max}"));
        }
        Ok(Self { net, prefix })
    }

    /// 地址是否落在网段内（地址版本不同恒 false）。
    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.net, ip) {
            (IpAddr::V4(n), IpAddr::V4(a)) => {
                let m = v4_mask(self.prefix);
                u32::from(n) & m == u32::from(a) & m
            }
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                let (hi, lo) = v6_mask(self.prefix);
                let (n_hi, n_lo) = v6_halves(n);
                let (a_hi, a_lo) = v6_halves(a);
                n_hi & hi == a_hi & hi && n_lo & lo == a_lo & lo
            }
            _ => false,
        }
    }
}

/// IPv4 前缀掩码（`/0` → 0，`/32` → 全 1；移位量按 32 取模，`<< 32` 会溢出）。
fn v4_mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - u32::from(prefix))
    }
}

/// IPv6 前缀掩码（高 64 位、低 64 位两段）。
fn v6_mask(prefix: u8) -> (u64, u64) {
    let prefix = u32::from(prefix);
    let hi = if prefix == 0 {
        0
    } else {
        u64::MAX << (64 - prefix.min(64))
    };
    let lo = if prefix <= 64 {
        0
    } else {
        u64::MAX << (128 - prefix)
    };
    (hi, lo)
}

fn v6_halves(a: Ipv6Addr) -> (u64, u64) {
    let seg = a.segments();
    let fold = |parts: &[u16]| {
        parts
            .iter()
            .fold(0u64, |acc, s| (acc << 16) | u64::from(*s))
    };
    (fold(&seg[..4]), fold(&seg[4..]))
}

/// 客户端地址：对端不受信 → 对端（不读转发头）；受信 → `X-Forwarded-For`
/// 自右向左第一个非受信地址，读到即停（其左侧是客户端自填的）。头缺失、
/// 读不到或整链皆受信 → 对端。规则全文见 configuration.md `trusted_proxies`。
pub fn client_ip(peer: IpAddr, forwarded_for: Option<&str>, trusted: &[Cidr]) -> IpAddr {
    let peer = peer.to_canonical();
    if !trusted.iter().any(|c| c.contains(peer)) {
        return peer;
    }
    if let Some(raw) = forwarded_for {
        for entry in raw.rsplit(',') {
            // 真实客户端的右侧（代理追加的一侧）出现读不出的条目：再往左
            // 都不可信，整个头作废
            let Ok(ip) = entry.trim().parse::<IpAddr>() else {
                break;
            };
            let ip = ip.to_canonical();
            if !trusted.iter().any(|c| c.contains(ip)) {
                return ip;
            }
        }
    }
    peer
}

/// `X-Forwarded-For` 全部头行并成一行（RFC 9110 §5.3：同名字段多行等价
/// 于逗号并起的一行；代理另起一行追加地址时，只读第一行 = 采信客户端自
/// 填的那行）。坏字节的行替换后并入，与文本垃圾在 [`client_ip`] 同一条规则。
pub(crate) fn forwarded_for(headers: &axum::http::HeaderMap) -> Option<String> {
    let mut lines = headers.get_all("x-forwarded-for").iter();
    let mut joined = String::from_utf8_lossy(lines.next()?.as_bytes()).into_owned();
    for line in lines {
        joined.push_str(", ");
        joined.push_str(&String::from_utf8_lossy(line.as_bytes()));
    }
    Some(joined)
}

/// 对端 IP 提取（匿名限流的键与登录限流的取址共用）：ConnectInfo extension
///（`into_make_service_with_connect_info` 注入）→ IP；无 extension
///（oneshot 测试形态）→ None（调用侧 fail-open 放行）。
pub(crate) fn peer_ip(extensions: &axum::http::Extensions) -> Option<IpAddr> {
    extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip())
}

/// 窗剩余秒（Denied 分支专用：`elapsed < WINDOW` 恒成立——出窗已在
/// check_at 翻转——故结果域 1..=60）。向上取整（subsec 进位）：宁让
/// 客户端晚半秒重试，不让 Retry-After 短于真实窗尾吃一次必 429。
fn window_remaining_secs(elapsed: Duration) -> u64 {
    let remaining = WINDOW.saturating_sub(elapsed);
    remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
}

/// 限流中间件本体（`from_fn_with_state` 挂载，state =
/// [`RateLimitStack`]——api `/api/*` 尾层与 lib.rs `/mcp`/oauth 同层
/// 三处消费）。
///
/// per-token 指纹键限流（M68 形态）：三通道提取与 auth_mw 同源；无
/// token 请求**不在本层限流**——鉴权开启时 auth_mw 在外层 401 短路，
/// 无凭据请求到不了本层（anon per-IP 面在 [`anon_limit_mw`]，auth_mw
/// 外层挂载——见其注释）。
pub(crate) async fn rate_limit_mw(
    State(stack): State<Arc<RateLimitStack>>,
    req: Request,
    next: Next,
) -> Response {
    let Some(rl) = stack.per_token.as_ref() else {
        return next.run(req).await; // 仅 anon 启用：本层纯透传
    };
    let token = extract_token(req.headers());
    if token.is_empty() {
        return next.run(req).await;
    }
    match rl.check(&rate_limit_key(&token)) {
        Decision::Denied { retry_after_secs } => too_many_requests(rl.per_min, retry_after_secs),
        Decision::Allow { remaining } => {
            let mut resp = next.run(req).await;
            // 启用时恒挂 Limit/Remaining 两头（可观测性；
            // 429 形态在 [`too_many_requests`] 内自带 Remaining: 0）
            insert_rate_header(&mut resp, RATE_LIMIT_LIMIT, rl.per_min);
            insert_rate_header(&mut resp, RATE_LIMIT_REMAINING, remaining);
            resp
        }
    }
}

/// anon per-IP 限流中间件（M101 C5）：挂 auth_mw **外层**——鉴权开启
/// 时无凭据请求在外层即 401，内层限流面看不到它们；防爆破必须比认证
/// 更早拦截。仅罩**程序化前缀**（`/api` `/mcp` `/oauth` `/.well-known`
/// ——爆破目标 = token 认证的 API 面；UI 静态资源/`/login`/`/metrics`
/// 无凭据加载属正常浏览行为，不得受限）。有凭据请求透传（交内层
/// per-token 面）。state 为 `Option`：`None`（双关，恒挂层）或栈内
/// `anon = None`（配置关）或无 ConnectInfo extension（oneshot 测试
/// 形态）——三路均 fail-open 放行（传输防护不阻断服务）。
pub(crate) async fn anon_limit_mw(
    State(stack): State<Option<Arc<RateLimitStack>>>,
    req: Request,
    next: Next,
) -> Response {
    let Some(anon) = stack.as_ref().and_then(|s| s.anon.as_ref()) else {
        return next.run(req).await;
    };
    if !extract_token(req.headers()).is_empty() {
        return next.run(req).await; // 有凭据：交内层 per-token 面
    }
    let path = req.uri().path();
    let in_scope = path.starts_with("/api")
        || path.starts_with("/mcp")
        || path.starts_with("/oauth")
        || path.starts_with("/.well-known");
    if !in_scope {
        return next.run(req).await;
    }
    let Some(peer) = peer_ip(req.extensions()) else {
        return next.run(req).await;
    };
    // 反代后按真实客户端计：对端在受信代理网段内才读 X-Forwarded-For；
    // IPv6 按 /64 计（与登录限流的地址维度同一把尺子）
    let trusted = &stack.as_ref().expect("anon 在场则栈在场").trusted_proxies;
    let client = client_ip(peer, forwarded_for(req.headers()).as_deref(), trusted);
    let ip = limiter_address(client).to_string();
    match anon.check(&ip) {
        Decision::Denied { retry_after_secs } => {
            stack
                .as_ref()
                .expect("anon 在场则栈在场")
                .anon_throttled
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            too_many_requests(anon.per_min, retry_after_secs)
        }
        Decision::Allow { remaining } => {
            let mut resp = next.run(req).await;
            insert_rate_header(&mut resp, RATE_LIMIT_LIMIT, anon.per_min);
            insert_rate_header(&mut resp, RATE_LIMIT_REMAINING, remaining);
            resp
        }
    }
}

// ---- 认证失败节流事件（M101 C5）----

/// 认证失败节流窗（5 分钟——Auth0 聚合审计量级：窗内同指纹只落 1 条，
/// 余量走 count 累计）。
const AUTH_FAIL_WINDOW: Duration = Duration::from_secs(300);

/// 认证失败节流器：同 token 指纹（[`rate_limit_key`] 同款）5 分钟窗
/// 最多 1 条 `user.login_failed` 事件（防爆破事件洪水）；`window_total`
/// 供 stats `auth.invalid_token_5m` 直读（不扫事件）。固定窗同
/// [`RateLimiter`] 算法，复用 `Cell`（窗起点 + 计数）。
pub struct AuthFailThrottle {
    cells: RwLock<HashMap<String, Cell>>,
    /// 登录失败限流的装配态（认证失败的另一面——口令猜测）；`run()` 按
    /// 配置填策略与受信代理网段，缺省构造吃缺省策略。
    pub(crate) login: LoginThrottle,
}

impl Default for AuthFailThrottle {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthFailThrottle {
    pub fn new() -> Self {
        Self {
            cells: RwLock::new(HashMap::new()),
            login: LoginThrottle::default(),
        }
    }

    /// 带登录失败限流的策略与受信代理网段（`run()` 装配消费）。
    pub fn with_login_throttle(
        mut self,
        policy: LoginThrottlePolicy,
        trusted_proxies: Vec<Cidr>,
    ) -> Self {
        self.login = LoginThrottle {
            state: LoginThrottleState::new(policy),
            trusted_proxies: Arc::from(trusted_proxies),
        };
        self
    }

    /// 判定 + 计数（写锁内原子）：窗内首见（或出窗翻转）→ `Some(count)`
    /// （中间件落事件）；窗内复见 → `None`（只累计，不落事件）。
    pub fn should_emit(&self, key: &str) -> Option<u64> {
        let mut cells = match self.cells.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(), // fail-open 同族教义
        };
        let now = Instant::now();
        let cell = cells.entry(key.to_string()).or_insert(Cell {
            window_start: now,
            count: 0,
        });
        if now.duration_since(cell.window_start) >= AUTH_FAIL_WINDOW {
            cell.window_start = now;
            cell.count = 0;
        }
        cell.count += 1;
        (cell.count == 1).then_some(cell.count)
    }

    /// 当前 5 分钟窗内失败总数（含未落事件的重复失败——stats 段直读，
    /// 键空间为无效指纹量级，全扫够用）。
    pub fn window_total(&self) -> u64 {
        let cells = match self.cells.read() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let now = Instant::now();
        cells
            .values()
            .filter(|c| now.duration_since(c.window_start) < AUTH_FAIL_WINDOW)
            .map(|c| c.count)
            .sum()
    }
}

/// 登录失败限流的装配态：计数件（进程内常驻，重启清零）+ 策略
/// （`[auth.ldap]` 的三个 `login_*` 键）+ 受信代理网段（取址规则与匿名
/// 限流同源，[`client_ip`]）。深语义在 docs/architecture.md §10。
#[derive(Default)]
pub(crate) struct LoginThrottle {
    state: LoginThrottleState,
    trusted_proxies: Arc<[Cidr]>,
}

impl LoginThrottle {
    /// 一次登录调用的上下文：`peer` = 连接对端（没有 ConnectInfo 时
    /// `None`——地址维度不参与），`forwarded_for` = `X-Forwarded-For`，
    /// `face` = 入口面标签（审计 payload 的 `face`）。
    pub(crate) fn context(
        &self,
        peer: Option<IpAddr>,
        forwarded_for: Option<&str>,
        face: &'static str,
    ) -> LoginGuard {
        let ip = peer.map(|peer| client_ip(peer, forwarded_for, &self.trusted_proxies));
        self.state.guard(ip, face)
    }
}

/// 认证失败审计中间件（M101 C5）：挂在 auth_mw **外层**（后 layer =
/// 先进本层）——请求带凭据且响应 401 时经节流器落 `user.login_failed`
/// （payload `{reason, count, token_fingerprint}`，指纹不可逆推）。
/// 纯缺凭据（三通道全空）不落——无 actor 键可记，只归 anon 面。
pub(crate) async fn auth_fail_audit_mw(
    State((lt, throttle)): State<(Arc<lingtai_memory::Lingtai>, Arc<AuthFailThrottle>)>,
    req: Request,
    next: Next,
) -> Response {
    // 登录端点的 401 只来自登录管道（口令错，token 没被判定）——失败事件
    // 由管道自己落（错口令形态），这里不再按「带了 token」记一条无效 token
    if req.method() == Method::POST && req.uri().path() == API_LOGIN_PATH {
        return next.run(req).await;
    }
    let token = extract_token(req.headers());
    let resp = next.run(req).await;
    if resp.status() == StatusCode::UNAUTHORIZED && !token.is_empty() {
        let key = rate_limit_key(&token);
        if let Some(count) = throttle.should_emit(&key) {
            let ev = lingtai_types::model::NewEvent {
                kind: lingtai_identity::login::USER_EVENT_LOGIN_FAILED.to_string(),
                actor: "anonymous".to_string(),
                payload: serde_json::json!({
                    "reason": "invalid_token",
                    "count": count,
                    "token_fingerprint": key,
                }),
            };
            if let Err(e) = lt.store.append_event(&ev).await {
                tracing::warn!(error = %e, "auth fail audit: append user.login_failed failed");
            }
        }
    }
    resp
}

/// 429 响应（契约）：`Retry-After: <窗剩余秒>` +
/// `X-RateLimit-Limit` / `X-RateLimit-Remaining: 0`；body 与 REST 错误面
/// 同形（JSON error——MCP 面是 HTTP 层传输错误，客户端按重试面处理）。
fn too_many_requests(per_min: u64, retry_after_secs: u64) -> Response {
    use axum::http::HeaderName;
    (
        StatusCode::TOO_MANY_REQUESTS,
        [
            (header::RETRY_AFTER, retry_after_secs.to_string()),
            (
                HeaderName::from_static(RATE_LIMIT_LIMIT),
                per_min.to_string(),
            ),
            (
                HeaderName::from_static(RATE_LIMIT_REMAINING),
                "0".to_string(),
            ),
        ],
        Json(serde_json::json!({ "error": "rate limit exceeded" })),
    )
        .into_response()
}

/// 余量头注入（Allow 响应）。值为 u64 十进制串，HeaderValue 构造仅剩
/// 防御位（不可能失败——数字恒为合法 ASCII），失败即静默跳过（限流头
/// 是可观测性附加，不值得为此 panic 中断服务）。
fn insert_rate_header(resp: &mut Response, name: &'static str, value: u64) {
    use axum::http::{HeaderName, HeaderValue};
    if let Ok(v) = HeaderValue::from_str(&value.to_string()) {
        resp.headers_mut().insert(HeaderName::from_static(name), v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 窗内计数：配额逐次扣减、耗尽即拒、余量递减 ----

    #[test]
    fn within_window_counts_down_and_denies() {
        let rl = RateLimiter::new(3);
        assert_eq!(rl.check("k"), Decision::Allow { remaining: 2 });
        assert_eq!(rl.check("k"), Decision::Allow { remaining: 1 });
        assert_eq!(rl.check("k"), Decision::Allow { remaining: 0 });
        // 第 4 次（配额 3 已耗尽）：拒 + 窗剩余秒（1..=60）
        match rl.check("k") {
            Decision::Denied { retry_after_secs } => {
                assert!((1..=60).contains(&retry_after_secs));
            }
            other => panic!("配额耗尽应拒：{other:?}"),
        }
        // 持续拒（窗未翻）
        assert!(matches!(rl.check("k"), Decision::Denied { .. }));
    }

    // ---- 窗翻转重置：出窗即新配额 ----

    #[test]
    fn window_rollover_resets_quota() {
        let rl = RateLimiter::new(1);
        let t0 = Instant::now();
        assert_eq!(rl.check_at("k", t0), Decision::Allow { remaining: 0 });
        assert!(matches!(
            rl.check_at("k", t0 + Duration::from_secs(30)),
            Decision::Denied { .. }
        ));
        // 跨过整窗（61s > 60s）：新窗新配额
        assert_eq!(
            rl.check_at("k", t0 + Duration::from_secs(61)),
            Decision::Allow { remaining: 0 }
        );
        assert!(matches!(
            rl.check_at("k", t0 + Duration::from_secs(100)),
            Decision::Denied { .. }
        ));
    }

    // ---- 多键隔离：各 token 指纹独立计数 ----

    #[test]
    fn keys_are_isolated() {
        let rl = RateLimiter::new(1);
        let t0 = Instant::now();
        assert_eq!(rl.check_at("tok-a", t0), Decision::Allow { remaining: 0 });
        // tok-a 已耗尽不影响 tok-b / tok-c
        assert_eq!(rl.check_at("tok-b", t0), Decision::Allow { remaining: 0 });
        assert!(matches!(rl.check_at("tok-a", t0), Decision::Denied { .. }));
        assert!(matches!(rl.check_at("tok-b", t0), Decision::Denied { .. }));
        assert_eq!(rl.check_at("tok-c", t0), Decision::Allow { remaining: 0 });
    }

    // ---- 惰性清理：阈值触发全扫、阈值之下不扫 ----

    #[test]
    fn lazy_cleanup_sweeps_expired_cells_above_threshold() {
        let rl = RateLimiter::new(1);
        let t0 = Instant::now();
        // 阈值之下（100 键）：出窗后仍在表（不触发全扫）
        for i in 0..100 {
            let _ = rl.check_at(&format!("below-{i}"), t0);
        }
        let _ = rl.check_at("probe", t0 + Duration::from_secs(120));
        assert_eq!(rl.key_count(), 101, "阈值之下不做清理（键全保留）");
        // 超阈值（4100 键）：check 顺带 retain 掉出窗 Cell，只留当窗键
        for i in 0..4100 {
            let _ = rl.check_at(&format!("bulk-{i}"), t0 + Duration::from_secs(120));
        }
        let _ = rl.check_at("final", t0 + Duration::from_secs(180));
        assert_eq!(
            rl.key_count(),
            1,
            "超阈值全扫后只应留当窗键 final（旧 4200+ 键全出窗）"
        );
    }

    // ---- 键派生：指纹形态（长度/稳定性/区分度） ----

    #[test]
    fn rate_limit_key_fingerprint_shape() {
        let k = rate_limit_key("m68-token-sample");
        assert_eq!(k.len(), KEY_HEX_LEN);
        assert!(k.chars().all(|c| c.is_ascii_hexdigit()));
        // 同 token 恒同键 / 异 token 异键
        assert_eq!(k, rate_limit_key("m68-token-sample"));
        assert_ne!(k, rate_limit_key("m68-token-samplf"));
    }

    // ---- AuthFailThrottle（M101 C5）：窗内首见落/复见不落/总量含重复 ----

    #[test]
    fn auth_fail_throttle_emits_first_only_per_window() {
        let t = AuthFailThrottle::new();
        assert_eq!(t.should_emit("k"), Some(1), "窗内首见应落事件");
        assert_eq!(t.should_emit("k"), None, "窗内复见不落");
        assert_eq!(t.should_emit("k"), None);
        // 异指纹独立
        assert_eq!(t.should_emit("k2"), Some(1));
        assert_eq!(t.should_emit("k"), None);
        // 总量含未落事件的重复失败
        assert_eq!(t.window_total(), 5);
    }

    // ---- 受信代理网段（`[server] trusted_proxies`）----

    fn cidr(raw: &str) -> Cidr {
        Cidr::parse(raw).unwrap()
    }

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d))
    }

    /// 网段解析：CIDR、裸地址（= /32 或 /128）、去首尾空白；主机位被
    /// 掩掉；版本不同的地址恒不匹配。
    #[test]
    fn cidr_parse_and_contains() {
        let ten = cidr("10.0.0.0/8");
        assert!(ten.contains(v4(10, 1, 2, 3)));
        assert!(!ten.contains(v4(11, 0, 0, 1)));
        assert!(!ten.contains("::1".parse().unwrap()), "版本不同恒不匹配");
        assert!(cidr("127.0.0.1").contains(v4(127, 0, 0, 1)));
        assert!(!cidr("127.0.0.1").contains(v4(127, 0, 0, 2)));
        assert!(
            cidr(" 10.1.2.3/8 ").contains(v4(10, 9, 9, 9)),
            "主机位被掩掉"
        );
        assert!(
            cidr("0.0.0.0/0").contains(v4(203, 0, 113, 1)),
            "全零段 = 全部 IPv4"
        );
        let v6 = cidr("fd00::/8");
        assert!(v6.contains("fd12::1".parse().unwrap()));
        assert!(!v6.contains("fc00::1".parse().unwrap()));
        assert!(!v6.contains(v4(10, 0, 0, 1)));
        for bad in [
            "",
            "abc",
            "10.0.0.0/33",
            "10.0.0.0/x",
            "10.0.0.0/-1",
            "fd00::/129",
            "10.0.0.0/",
            "/8",
            "10.0.0.0/8/1",
        ] {
            assert!(Cidr::parse(bad).is_err(), "{bad:?} 应拒绝");
        }
    }

    /// IPv4 映射地址（`::ffff:a.b.c.d`）归一成 IPv4：对端地址已经归一，
    /// 名单里写成映射形态时不归一就永远匹配不上（静默退回按对端计）。
    /// 前缀同步减 96；前缀小于 96 的映射网段覆盖不到 IPv4 部分，拒绝。
    #[test]
    fn cidr_parse_canonicalizes_ipv4_mapped_addresses() {
        let ten = cidr("::ffff:10.0.0.0/104");
        assert!(ten.contains(v4(10, 1, 2, 3)), "映射网段按 IPv4 匹配");
        assert!(!ten.contains(v4(11, 0, 0, 1)));
        assert!(
            cidr("::ffff:192.0.2.7").contains(v4(192, 0, 2, 7)),
            "裸映射地址 = /32"
        );
        assert!(
            Cidr::parse("::ffff:10.0.0.0/64").is_err(),
            "前缀小于 96 的映射网段拒绝"
        );
    }

    /// 客户端地址判定：对端不受信 → 头一律不读；对端受信 → 自右向左
    /// 第一个非受信地址（读到即停——左侧客户端自填的条目不读；多级代理
    /// 同样成立）；头缺失 / 真实客户端右侧出现坏条目 / 整链皆受信 →
    /// 对端地址。
    #[test]
    fn client_ip_trusts_forwarded_for_only_from_trusted_proxy() {
        let trusted = [cidr("127.0.0.1"), cidr("10.0.0.0/8")];
        let proxy = v4(127, 0, 0, 1);
        let client = v4(198, 51, 100, 7);

        // 受信代理 + 单跳：取 XFF 里的客户端
        assert_eq!(client_ip(proxy, Some("198.51.100.7"), &trusted), client);
        // IPv4 映射的 IPv6 写法（双栈监听形态）：条目与对端都先归一为 IPv4
        assert_eq!(
            client_ip(proxy, Some("::ffff:198.51.100.7"), &trusted),
            client
        );
        assert_eq!(
            client_ip(
                IpAddr::V6("::ffff:127.0.0.1".parse().unwrap()),
                Some("198.51.100.7"),
                &trusted
            ),
            client,
            "映射写法的受信对端同样读转发头"
        );
        assert_eq!(
            client_ip(proxy, Some("  198.51.100.7 , 198.51.100.8 "), &trusted),
            v4(198, 51, 100, 8),
            "多值取最右侧的非受信地址"
        );
        // 多级代理：客户端自填的左侧条目不采信
        assert_eq!(
            client_ip(proxy, Some("1.2.3.4, 198.51.100.7, 10.0.0.5"), &trusted),
            client,
            "跳过受信的内层代理，落在真实客户端"
        );
        // 头缺失 / 整链皆受信 → 对端
        assert_eq!(client_ip(proxy, None, &trusted), proxy);
        assert_eq!(client_ip(proxy, Some(""), &trusted), proxy);
        assert_eq!(
            client_ip(proxy, Some("10.0.0.5, 10.0.0.6"), &trusted),
            proxy
        );
        // 真实客户端的右侧（代理追加的一侧）出现无法解析的条目 → 再往左
        // 都不可信，整个头不采信
        assert_eq!(
            client_ip(proxy, Some("198.51.100.7, unknown"), &trusted),
            proxy
        );
        assert_eq!(
            client_ip(proxy, Some("198.51.100.7, unknown, 10.0.0.5"), &trusted),
            proxy
        );
        assert_eq!(client_ip(proxy, Some("garbage"), &trusted), proxy);
        // 读到真实客户端即停：它左侧的条目是客户端自填的，既不采信也不
        // 作废整个头（作废的话，带垃圾头的客户端就落到代理的地址上计，
        // 同一代理后的其他人被拖累）
        assert_eq!(
            client_ip(proxy, Some("garbage, 198.51.100.7"), &trusted),
            client
        );
        assert_eq!(
            client_ip(
                proxy,
                Some("unknown, 1.2.3.4, 198.51.100.7, 10.0.0.5"),
                &trusted
            ),
            client
        );
        assert_eq!(
            client_ip(proxy, Some(", 198.51.100.7"), &trusted),
            client,
            "空的左侧条目同样不读"
        );

        // 对端不受信：伪造的头一律不读
        let direct = v4(203, 0, 113, 50);
        assert_eq!(client_ip(direct, Some("198.51.100.7"), &trusted), direct);
        assert_eq!(client_ip(direct, None, &trusted), direct);
        // 未配受信网段 = 缺省形态：任何对端的头都不读
        assert_eq!(client_ip(proxy, Some("198.51.100.7"), &[]), proxy);
    }

    /// 多条 `X-Forwarded-For` 头行等价于逗号并起的一行（RFC 9110 §5.3）：
    /// 代理把追加的地址写成另一条头行时，只读第一行等于采信客户端自填的
    /// 那行。头缺失 → `None`（调用侧退回对端地址）。
    #[test]
    fn forwarded_for_joins_every_header_line() {
        let trusted = [cidr("127.0.0.1")];
        let proxy = v4(127, 0, 0, 1);
        let mut headers = axum::http::HeaderMap::new();
        headers.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("1.2.3.4"),
        );
        headers.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("198.51.100.7"),
        );
        let joined = forwarded_for(&headers).unwrap();
        assert_eq!(joined, "1.2.3.4, 198.51.100.7");
        assert_eq!(
            client_ip(proxy, Some(&joined), &trusted),
            v4(198, 51, 100, 7),
            "落在代理追加的那行，不是客户端自填的第一行"
        );

        let mut single = axum::http::HeaderMap::new();
        single.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static(" 198.51.100.7 "),
        );
        assert_eq!(
            forwarded_for(&single).as_deref(),
            Some(" 198.51.100.7 "),
            "单行原样交给 client_ip 裁空白"
        );
        assert_eq!(forwarded_for(&axum::http::HeaderMap::new()), None);

        // 读不成文本的行（坏字节换成替换字符并进来）与文本垃圾走同一条
        // 左右规则：在真实客户端左侧不读，在右侧则整个头作废。整行不读的
        // 话，带坏字节的客户端又落回代理的地址上计
        let mut binary_left = axum::http::HeaderMap::new();
        binary_left.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap(),
        );
        binary_left.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("198.51.100.7"),
        );
        assert_eq!(
            client_ip(proxy, forwarded_for(&binary_left).as_deref(), &trusted),
            v4(198, 51, 100, 7),
            "坏字节在左侧：落在代理追加的那行"
        );
        let mut binary_right = axum::http::HeaderMap::new();
        binary_right.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_static("198.51.100.7"),
        );
        binary_right.append(
            "x-forwarded-for",
            axum::http::HeaderValue::from_bytes(&[0xff, 0xfe]).unwrap(),
        );
        assert_eq!(
            client_ip(proxy, forwarded_for(&binary_right).as_deref(), &trusted),
            proxy,
            "坏字节在右侧：再往左都不可信，整个头不采信"
        );
        let merged = axum::http::HeaderValue::from_bytes(&[
            0xff, b',', b'1', b'9', b'8', b'.', b'5', b'1', b'.', b'1', b'0', b'0', b'.', b'7',
        ])
        .unwrap();
        let mut merged_headers = axum::http::HeaderMap::new();
        merged_headers.append("x-forwarded-for", merged);
        assert_eq!(
            client_ip(proxy, forwarded_for(&merged_headers).as_deref(), &trusted),
            v4(198, 51, 100, 7),
            "代理把坏头并入同一行再追加地址（nginx 的形态）：追加的地址仍是客户端"
        );
    }

    // ---- peer_ip：无 ConnectInfo extension fail-open（None） ----

    #[test]
    fn anon_stack_missing_anon_is_transparent_shape() {
        // 栈形态检查：仅 per_token 启用时 anon 槽为空（构造面契约）
        let stack = RateLimitStack::new(Some(Arc::new(RateLimiter::new(1))), None);
        assert!(stack.anon.is_none());
        assert_eq!(
            stack
                .anon_throttled
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }
}
