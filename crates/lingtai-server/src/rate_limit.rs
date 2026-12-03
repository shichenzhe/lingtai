//! M68（T-7）：per-user 固定窗限流——token 指纹键 + HTTP 层 429 传输防护。
//!
//! 设计裁定见 `docs/specs/2026-11-27-lingtai-m68-rate-limit-design.md`
//! （R-M68-1..6 权威）：
//!
//! - **算法 = 固定窗计数**（R-M68-1）：60s 窗 per-key 计数、周期翻转，
//!   `RwLock<HashMap<String, Cell>>` 写锁内 check-and-increment 原子
//!   （单机足够，不做 CAS 优化）；惰性清理兜底键空间增长（阈值触发全扫，
//!   不做周期 task——单机键空间为用户数级，从简）。
//! - **键 = 认证 token 的 sha256 前 16 hex**（R-M68-2）：中间件层轻提取
//!   （复用 [`crate::auth`] 三通道提取函数，同源不复制），不查库不解析
//!   用户；指纹不可逆推 token。**无 token = 无键 = 纯透传**（不计数
//!   不挂头——单机无鉴权态限流无意义）。
//! - **挂载面**（R-M68-4）：`/api/*`（[`crate::api::router`] 尾 layer）+
//!   `/mcp`（lib.rs 构建时同层挂）——MCP wire 零变化，429 是传输层
//!   错误非 wire 语义。
//! - **响应契约**（R-M68-5）：超限 → `429`、`Retry-After: <窗剩余秒>`、
//!   `X-RateLimit-Limit` 与 `X-RateLimit-Remaining: 0` 三头；未超限 →
//!   恒加 Limit/Remaining 两头（可观测性）；关闭（`rate_limit_per_min
//!   = 0` 不挂层）→ 零头零行为（零漂移铁则）。

use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// 固定窗长（R-M68-1：60s 窗，`rate_limit_per_min` 即窗内配额）。
const WINDOW: Duration = Duration::from_secs(60);

/// `X-RateLimit-Limit` 头名（R-M68-5 业界惯例头）。
const RATE_LIMIT_LIMIT: &str = "x-ratelimit-limit";
/// `X-RateLimit-Remaining` 头名。
const RATE_LIMIT_REMAINING: &str = "x-ratelimit-remaining";

/// 惰性清理阈值（R-M68-1）：map 键数超过该值时 check 顺带全扫过期窗
/// （`retain` 掉 `window_start` 已出窗的 Cell）。单机键空间小（用户数
/// 级），不做周期 task；万用户级 ~1MB 内存亦在阈值之下，清理只是兜底。
const CLEANUP_THRESHOLD: usize = 4096;

/// 限流键的 sha256 hex 截断长度（R-M68-2：前 16 hex = 64 bit 指纹——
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

/// per-user 固定窗限流器（R-M68-1）。pub 的可见性只服务于 [`AppState`]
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
    /// （R-M68-1：窗口边界并发由锁序保证，单机足够）。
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

/// 限流键（R-M68-2）：`sha256(token)` 前 16 hex——token 指纹（同 token
/// 恒同键、不可逆推原文）。哈希原语复用 [`crate::auth::sha256_hex`]
/// （users 表 `token_hash` 同源函数，不复制口径）。
pub(crate) fn rate_limit_key(token: &str) -> String {
    crate::auth::sha256_hex(token)[..KEY_HEX_LEN].to_string()
}

/// 窗剩余秒（Denied 分支专用：`elapsed < WINDOW` 恒成立——出窗已在
/// check_at 翻转——故结果域 1..=60）。向上取整（subsec 进位）：宁让
/// 客户端晚半秒重试，不让 Retry-After 短于真实窗尾吃一次必 429。
fn window_remaining_secs(elapsed: Duration) -> u64 {
    let remaining = WINDOW.saturating_sub(elapsed);
    remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
}

/// 限流中间件本体（R-M68-4/R-M68-5；`from_fn_with_state` 挂载，state =
/// 限流器 Arc——api `/api/*` 尾层与 lib.rs `/mcp` 同层两处消费）。
///
/// token 提取与 [`crate::auth::auth_mw`] 同源三通道（Bearer >
/// X-Lingtai-Token > cookie，复用 auth.rs 提取函数不复制口径），取首个
/// 非空呈递；本中间件不查身份表（键是指纹不是身份——auth_mw 对混合
/// 凭证请求可能判到低优先通道的有效 token，此处按呈递序取指纹即可，
/// 常见单凭证请求两者一致）。无 token = 无键 = 纯透传（R-M68-2：不计数
/// 不挂头）。
pub(crate) async fn rate_limit_mw(
    State(rl): State<Arc<RateLimiter>>,
    req: Request,
    next: Next,
) -> Response {
    // 三通道同源提取，取首个非空呈递（与 auth_mw 的 Bearer >
    // X-Lingtai-Token > cookie 呈递序一致）
    let token = {
        let headers = req.headers();
        let bearer = crate::auth::bearer_token(headers);
        if !bearer.is_empty() {
            bearer
        } else {
            let x = crate::auth::x_lingtai_token(headers);
            if !x.is_empty() {
                x
            } else {
                crate::auth::cookie_token(headers)
            }
        }
    };
    // 无 token = 无键：纯透传——不计数不挂头（R-M68-2 裁定）
    if token.is_empty() {
        return next.run(req).await;
    }
    match rl.check(&rate_limit_key(token)) {
        Decision::Denied { retry_after_secs } => too_many_requests(rl.per_min, retry_after_secs),
        Decision::Allow { remaining } => {
            let mut resp = next.run(req).await;
            // 启用时恒挂 Limit/Remaining 两头（R-M68-5 可观测性；
            // 429 形态在 [`too_many_requests`] 内自带 Remaining: 0）
            insert_rate_header(&mut resp, RATE_LIMIT_LIMIT, rl.per_min);
            insert_rate_header(&mut resp, RATE_LIMIT_REMAINING, remaining);
            resp
        }
    }
}

/// 429 响应（R-M68-5 契约）：`Retry-After: <窗剩余秒>` +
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
}
