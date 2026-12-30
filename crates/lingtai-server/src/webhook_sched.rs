//! webhook 投递调度器（spec 2026-11-27 §4）+ 指数退避/死信
//! 自动禁用（spec 2026-11-27 §2）：拉取游标模型（用户裁定
//! ——零侵入不动 append_event 写点、崩溃安全：游标与 attempts 全持
//! 久）。周期 tick 读 enabled 订阅 → `list_events_since` 游标增量拉
//! 取 → kinds 过滤（空 = 全部；`prefix.*` 通配按点分界 + 精确，容未知
//! kind——订阅方可以写目录里还没有的 kind）→ 逐条 POST 外发。
//!
//! 投递形态：envelope = Event 全字段 JSON；头 `X-Lingtai-Event` /
//! `X-Lingtai-Delivery`（投递 ULID，每次投递尝试新铸——重试会换号，
//! 不是去重键，接收方按信封 `id` 去重）/ `X-Lingtai-
//! Signature: sha256=<HMAC-SHA256(secret, body)>`（手写 ipad/
//! opad，不引 subtle 同精神——RFC 4231 向量锁测试）。成功 = HTTP
//! 2xx；超时 10s；**外部端点保留系统代理**（llm::http 划界注释：外部
//! 端点非 lingtai 自有面）。
//!
//! 失败语义（at-least-once 简化版）：attempts 记 dream_state kv
//! `webhook:att:{sub}:{event}`；< max_attempts → 游标停（**保序头阻塞**
//! 头卡住本订阅后续不投，乱序并行递延）；≥ max_attempts → 落
//! `webhook.skipped` 事件（可观测）+ 删 kv + 游标推进过该条（毒丸不卡）。
//! 成功批末一次 `set_webhook_cursor`（最后成功 event id）。
//!
//! 可靠性对（缺省即启用——安全默认）：
//! - **指数退避**：失败写 `webhook:next:{sub}:{event}` = now +
//!   min(base×2^(attempts-1), cap)（unix 秒）；tick 扫到事件且 next >
//!   now → 本轮不试（游标停/attempts 不增，保序头阻塞不变）；成功或
//!   跳过（≥max）删 next。旧数据键缺席 → 立即可试（零漂移兼容）。
//! - **死信自动禁用**：`webhook:dead:{sub}` 计连续 skip（每次 ≥max
//!   跳过 +1，任一成功清零）；≥ `disable_after_skips`（0 = 关）→ 订阅
//!   enabled=false + `webhook.disabled` 审计事件 + 删 dead/att/next
//!   （PATCH enabled=true 重启用即重新计数）。
//!
//! 稳态安静（ingest 同口径）：零事件零投递不落 events；零订阅 tick 首查
//! 即短路（调度器恒 spawn——订阅动态增删，REST 创建即刻生效，
//! 无配置开关；零漂移 = 空转不写库不落事件）。

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use lingtai_store::backend::WebhookRecord;
use lingtai_types::model::NewEvent;

use crate::sched;
use crate::{AppState, ServeConfig, WebhookCfg};

/// 投递请求超时（webhook 惯例：秒级——慢端点不得拖垮整轮 tick）。
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);

/// webhook 投递循环轮状态（原 spawn 体内捕获面 → 骨架轮参数）；
/// `now_secs` 每轮现算（退避基准 = 壁钟，见 `unix_now_secs`）。
struct WebhookLoop {
    state: Arc<AppState>,
    client: reqwest::Client,
    cfg: WebhookCfg,
}

/// 启动投递循环（run() 挂点，runs_schedulers 门内；返回句柄便于测试
/// abort）；首 tick 立即（interval 语义）。
pub fn spawn_webhook_scheduler(state: AppState, cfg: &ServeConfig) -> tokio::task::JoinHandle<()> {
    spawn_with_client(state, &cfg.webhook, None)
}

/// [`spawn_webhook_scheduler`] 的客户端注入形态（集成测试面：wiremock
/// 端点打点）；`client` None = 生产构建（保留系统代理 + 10s 超时）。
pub fn spawn_with_client(
    state: AppState,
    cfg: &crate::WebhookCfg,
    client: Option<reqwest::Client>,
) -> tokio::task::JoinHandle<()> {
    let interval = cfg.interval_secs.max(1);
    let cfg = cfg.clone();
    let state = Arc::new(state);
    let client = client.unwrap_or_else(|| {
        reqwest::Client::builder()
            .timeout(DELIVERY_TIMEOUT)
            .build()
            .expect("reqwest client")
    });
    sched::spawn_tick_loop(
        "webhook",
        interval,
        "webhook: 本轮失败（游标不动，下轮重试）",
        move || {
            tracing::info!(interval_secs = interval, "webhook scheduler started");
            Some(WebhookLoop { state, client, cfg })
        },
        |st: &mut WebhookLoop, _first: bool| {
            sched::boxed(tick(&st.state, &st.client, &st.cfg, unix_now_secs()))
        },
    )
}

/// 系统时钟 unix 秒——退避基准用壁钟而非单调钟：next: kv 跨重启持久，
/// 两时钟在同进程内才可比（崩溃重启后 monotonic 归零会令退避立即失效）。
fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 单轮投递：逐订阅拉取→过滤→外发→推游标。`now_secs` 显式注入（时钟
/// 注入面：集成测试直调控制退避节奏——spawn 循环传系统时钟现算值）。
pub async fn tick(
    state: &AppState,
    client: &reqwest::Client,
    cfg: &WebhookCfg,
    now_secs: u64,
) -> anyhow::Result<()> {
    let lt = &state.lt;
    // 零订阅短路（空转零成本——一次 SELECT 即返回）
    let subs: Vec<WebhookRecord> = lt
        .store
        .list_webhooks()
        .await?
        .into_iter()
        .filter(|w| w.enabled)
        .collect();
    if subs.is_empty() {
        return Ok(());
    }
    for sub in subs {
        // 单订阅的存储层失败不拖累同轮其它订阅：某个订阅的游标窗口里
        // 有读不出的行（读面 fail-closed）时，排在后面的订阅照常投递；
        // 出错的订阅游标不动，下轮重试。
        if let Err(e) = deliver_one_sub(lt, client, &sub, cfg, now_secs).await {
            tracing::error!(
                webhook = %sub.id,
                error = %e,
                "webhook 单订阅本轮失败（游标不动，下轮重试；同轮其它订阅照常投递）"
            );
        }
    }
    Ok(())
}

/// 单订阅投递（存储层 Err 上抛给 [`tick`]——记日志后继续下一个订阅；
/// 语义同 ingest「失败不推水位」；投递失败本身在内部消化为日志 + kv
/// 计数）。
async fn deliver_one_sub(
    lt: &Arc<lingtai_memory::Lingtai>,
    client: &reqwest::Client,
    sub: &WebhookRecord,
    cfg: &WebhookCfg,
    now: u64,
) -> anyhow::Result<()> {
    let batch = cfg.batch.max(1);
    let max_attempts = cfg.max_attempts.max(1);
    let base = cfg.backoff_base_secs.max(1);
    let cap = cfg.backoff_cap_secs;
    let threshold = cfg.disable_after_skips;
    let events = lt
        .store
        .list_events_since(&sub.last_delivered_id, batch)
        .await?;
    if events.is_empty() {
        return Ok(()); // 稳态安静
    }
    let mut last_ok: Option<&str> = None;
    for ev in &events {
        if !kind_matches(&sub.kinds, &ev.kind) {
            last_ok = Some(&ev.id); // 过滤掉的事件 = 无需投递，游标照推
            continue;
        }
        // 退避未到期 → 本轮不试（游标停/attempts 不增；
        // 保序头阻塞同款 break——后续事件不得越过）。键缺席/值损坏 =
        // 立即可试（旧数据零漂移兼容）。
        if let Some(next) = lt
            .store
            .get_dream_state(&next_key(&sub.id, &ev.id))
            .await?
            .and_then(|v| v.parse::<u64>().ok())
            && next > now
        {
            tracing::debug!(
                webhook = %sub.id,
                event = %ev.id,
                next,
                "webhook 退避未到期，本轮不试（游标停）"
            );
            break;
        }
        match deliver(client, sub, ev).await {
            Ok(()) => {
                metrics::counter!("lingtai_webhook_deliveries_total", "result" => "ok")
                    .increment(1);
                last_ok = Some(&ev.id);
                // 重投成功后删 attempts/next 计数键（I-3：UPSERT 空串不
                // 删行会随事件量×订阅数无界累积；删除才是真清理）+ 死信
                // 计数清零（任一成功即清——缺键 = 0）
                let _ = lt.store.delete_dream_state(&att_key(&sub.id, &ev.id)).await;
                let _ = lt
                    .store
                    .delete_dream_state(&next_key(&sub.id, &ev.id))
                    .await;
                let _ = lt.store.delete_dream_state(&dead_key(&sub.id)).await;
            }
            Err(e) => {
                let key = att_key(&sub.id, &ev.id);
                let attempts: u64 = lt
                    .store
                    .get_dream_state(&key)
                    .await?
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0)
                    + 1;
                if attempts < max_attempts {
                    tracing::warn!(
                        webhook = %sub.id,
                        event = %ev.id,
                        attempts,
                        error = %e,
                        "webhook 投递失败（游标停，保序头阻塞，退避后重投）"
                    );
                    lt.store
                        .set_dream_state(&key, &attempts.to_string())
                        .await?;
                    // 写下次可试时刻（unix 秒，kv 持久——
                    // 崩溃重启后退避不丢，同 attempts 语义）
                    lt.store
                        .set_dream_state(
                            &next_key(&sub.id, &ev.id),
                            &(now + backoff_secs(base, cap, attempts)).to_string(),
                        )
                        .await?;
                    metrics::counter!("lingtai_webhook_deliveries_total", "result" => "retry")
                        .increment(1);
                    break; // 头阻塞——本订阅后续不投
                }
                // 毒丸跳过：可观测 + 删 kv + 游标推进过该条。I-4 自反馈
                // 守卫：被跳过的事件本身就是 webhook.skipped 时不再生成
                // 新 skip 事件（订阅 webhook.* 且端点宕机会 otherwise
                // 无限链——每 max_attempts×interval 一条合成事件污染审计账）
                tracing::warn!(
                    webhook = %sub.id,
                    event = %ev.id,
                    attempts,
                    "webhook 重投轮数耗尽，跳过该事件（可观测落 webhook.skipped）"
                );
                metrics::counter!("lingtai_webhook_deliveries_total", "result" => "skip")
                    .increment(1);
                let _ = lt.store.delete_dream_state(&key).await;
                let _ = lt
                    .store
                    .delete_dream_state(&next_key(&sub.id, &ev.id))
                    .await;
                if ev.kind != "webhook.skipped" {
                    lt.store
                        .append_event(&NewEvent {
                            kind: "webhook.skipped".into(),
                            actor: "webhook".into(),
                            payload: serde_json::json!({
                                "webhook_id": sub.id,
                                "url": sub.url,
                                "event_id": ev.id,
                                "event_kind": ev.kind,
                                "attempts": attempts,
                            }),
                        })
                        .await?;
                }
                last_ok = Some(&ev.id);
                // 死信计数（连续 skip；键缺席 = 0 起步）。
                // 阈值 0 = 关自动禁用（计数照走，可观测面保留）。
                let dkey = dead_key(&sub.id);
                let dead: u64 = lt
                    .store
                    .get_dream_state(&dkey)
                    .await?
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0)
                    + 1;
                if threshold > 0 && dead >= threshold {
                    tracing::warn!(
                        webhook = %sub.id,
                        consecutive_skips = dead,
                        threshold,
                        "webhook 死信阈值达限，自动禁用订阅（webhook.disabled 审计；PATCH enabled=true 重启用重新计数）"
                    );
                    metrics::counter!("lingtai_webhook_deliveries_total", "result" => "disable")
                        .increment(1);
                    // set enabled=false（core 既有 CRUD 复用；行不存在
                    // = 并发删除，None 静默）→ 审计事件 → 清键
                    lt.store
                        .update_webhook(&sub.id, None, None, Some(false))
                        .await?;
                    lt.store
                        .append_event(&NewEvent {
                            kind: "webhook.disabled".into(),
                            actor: "webhook".into(),
                            payload: serde_json::json!({
                                "webhook_id": sub.id,
                                "url": sub.url,
                                "consecutive_skips": dead,
                                "threshold": threshold,
                            }),
                        })
                        .await?;
                    let _ = lt.store.delete_dream_state(&dkey).await;
                    // 已禁用：本订阅本轮后续不再尝试（游标已过毒丸——
                    // 未投的后续事件在重启用后自续，at-least-once 不破）
                    break;
                }
                lt.store.set_dream_state(&dkey, &dead.to_string()).await?;
            }
        }
    }
    if let Some(cursor) = last_ok
        && cursor != sub.last_delivered_id
    {
        lt.store.set_webhook_cursor(&sub.id, cursor).await?;
    }
    Ok(())
}

/// kinds 匹配：空 = 全部；`prefix.*` 通配按点分界（前缀之后必须是点——不吃
/// 只是字符串前缀相同的别的域；点后缀任意层数）；其余精确。容未知 kind（订阅
/// 方写了目录里没有的 kind 不报错——不在订阅内的直接不匹配）。
fn kind_matches(kinds: &[String], kind: &str) -> bool {
    if kinds.is_empty() {
        return true;
    }
    kinds.iter().any(|k| match k.strip_suffix(".*") {
        // 空前缀（条目 `.*`）= 订阅全部非空 kind（既有行为不变）
        Some("") => !kind.is_empty(),
        Some(prefix) => kind
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.')),
        None => k == kind,
    })
}

/// attempts kv 键（dream_state 命名空间，ingest: 前缀同族隔离）。
fn att_key(sub_id: &str, event_id: &str) -> String {
    format!("webhook:att:{sub_id}:{event_id}")
}

/// 退避到期时刻 kv 键（与 att 同族同生命周期）。
fn next_key(sub_id: &str, event_id: &str) -> String {
    format!("webhook:next:{sub_id}:{event_id}")
}

/// 死信计数 kv 键（订阅级——跨事件连续 skip）。
fn dead_key(sub_id: &str) -> String {
    format!("webhook:dead:{sub_id}")
}

/// 指数退避间隔：`min(base × 2^(attempts-1), cap)`，
/// attempts 为失败后的新值（≥1：1→base、2→2b、3→4b…）。位移钳 30 +
/// saturating_mul 双保险防 u64 溢出（base=10 时 2^9 已触 cap，钳位只
/// 对极端 base 生效）；base 钳 ≥1（0 配置不退化成零退避）。
fn backoff_secs(base: u64, cap: u64, attempts: u64) -> u64 {
    let shift = attempts.saturating_sub(1).min(30);
    base.max(1).saturating_mul(1u64 << shift).min(cap)
}

/// 单条投递：POST envelope + 三头（Event/Delivery/Signature）。
async fn deliver(
    client: &reqwest::Client,
    sub: &WebhookRecord,
    ev: &lingtai_store::backend::Event,
) -> anyhow::Result<()> {
    let body = serde_json::to_string(&serde_json::json!({
        "id": ev.id,
        "kind": ev.kind,
        "actor": ev.actor,
        "payload": ev.payload,
        "at": ev.at,
    }))
    .context("序列化投递 envelope 失败")?;
    let signature = format!(
        "sha256={}",
        hmac_sha256_hex(sub.secret.as_bytes(), body.as_bytes())
    );
    let delivery = new_delivery_id();
    let resp = client
        .post(&sub.url)
        .header("content-type", "application/json")
        .header("user-agent", "lingtai-webhook")
        .header("x-lingtai-event", &ev.kind)
        .header("x-lingtai-delivery", &delivery)
        .header("x-lingtai-signature", &signature)
        .body(body)
        .send()
        .await
        .with_context(|| format!("POST {} 失败", sub.url))?;
    let status = resp.status();
    if !status.is_success() {
        anyhow::bail!("端点返回 {status}（非 2xx 视为失败，下轮重投）");
    }
    Ok(())
}

/// 投递 ULID（每次投递尝试新铸，重试会换号——不是去重键，接收方按信封
/// `id` 去重；进程内单调——同毫秒保序，但独立计数面，不与 events id 混用）。
fn new_delivery_id() -> String {
    static LAST: std::sync::Mutex<u128> = std::sync::Mutex::new(0);
    let mut last = LAST.lock().unwrap();
    let mut candidate: u128 = ulid::Ulid::new().into();
    if candidate <= *last {
        candidate = *last + 1;
    }
    *last = candidate;
    ulid::Ulid::from(candidate).to_string().to_lowercase()
}

/// HMAC-SHA256 字节核心：已迁 lingtai-identity（JWT HS256 验签同源——
/// 单一构造权威；RFC 4231 测试向量仍在下方测试锁定）。
pub use lingtai_identity::hmac_sha256;

/// HMAC-SHA256 hex 壳（手写原语；调字节核心格式化——
/// 单一构造权威，webhook 签名比较面沿用小写 hex 形态不变）。
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    hmac_sha256(key, message)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 4231 Test Case 1（HMAC-SHA256 标准向量）——手写实现正确性锁。
    #[test]
    fn hmac_sha256_rfc4231_vector() {
        assert_eq!(
            hmac_sha256_hex(&[0x0b; 20], b"Hi There"),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    /// RFC 4231 Test Case 1 字节形态（M73 T1）：字节核心 `hmac_sha256`
    /// 输出与 hex 向量逐字节一致——JWT 签名消费字节输出，此测试锁
    /// 「字节核心与 hex 壳同源」。
    #[test]
    fn hmac_sha256_rfc4231_tc1_bytes() {
        assert_eq!(
            hmac_sha256(&[0x0b; 20], b"Hi There"),
            [
                0xb0, 0x34, 0x4c, 0x61, 0xd8, 0xdb, 0x38, 0x53, 0x5c, 0xa8, 0xaf, 0xce, 0xaf, 0x0b,
                0xf1, 0x2b, 0x88, 0x1d, 0xc2, 0x00, 0xc9, 0x83, 0x3d, 0xa7, 0x26, 0xe9, 0x37, 0x6c,
                0x2e, 0x32, 0xcf, 0xf7,
            ]
        );
    }

    /// RFC 4231 Test Case 2（ASCII key/message）。
    #[test]
    fn hmac_sha256_rfc4231_vector_2() {
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    /// RFC 4231 Test Case 6（超长密钥 > 块长 64B：先压缩路径）。
    #[test]
    fn hmac_sha256_rfc4231_vector_6_long_key() {
        assert_eq!(
            hmac_sha256_hex(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            ),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    /// kinds 过滤三分支：空订阅全部、`prefix.*` 通配（多层点后缀也吃）、
    /// 精确。
    #[test]
    fn kind_matches_empty_wildcard_and_exact() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert!(kind_matches(&[], "anything.kind"));
        assert!(kind_matches(&s(&["handoff.*"]), "handoff.created"));
        assert!(kind_matches(&s(&["handoff.*"]), "handoff.redirected.deep"));
        assert!(!kind_matches(&s(&["handoff.*"]), "handoff"));
        assert!(kind_matches(&s(&["memory.feedback"]), "memory.feedback"));
        assert!(!kind_matches(
            &s(&["memory.feedback"]),
            "memory.edit_proposed"
        ));
    }

    /// 通配按点分界：`prefix.*` 只吃以 `prefix.` 开头的 kind——前缀之后不是
    /// 点的不算同域（`memories.*` 不吃 `memories2.custom`），多层前缀同理；
    /// 空前缀（条目 `.*`）仍是订阅全部。
    #[test]
    fn kind_matches_wildcard_stops_at_the_dot_boundary() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert!(kind_matches(&s(&["memories.*"]), "memories.added"));
        assert!(
            !kind_matches(&s(&["memories.*"]), "memories2.custom"),
            "前缀之后不是点：不是同一个域"
        );
        assert!(kind_matches(&s(&["a.b.*"]), "a.b.c.d"));
        assert!(!kind_matches(&s(&["a.b.*"]), "a.bc.d"));
        assert!(kind_matches(&s(&[".*"]), "anything.kind"));
        assert!(!kind_matches(&s(&[".*"]), ""));
    }

    /// 点后为空的 kind（`memories.`）落在 `memories.*` 通配域内：剥去前缀
    /// 恰剩一个点、满足点分界——空段不是例外（现行行为）。
    #[test]
    fn kind_matches_wildcard_covers_empty_segment_after_the_dot() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert!(
            kind_matches(&s(&["memories.*"]), "memories."),
            "点后为空的 kind 与 memories.added 同域，通配照吃"
        );
    }

    /// 点结尾条目（`memories.`，无星）走精确分支：只吃 kind 恰为 `memories.`
    /// 的行，不吃同域更长的 kind——点结尾不隐含通配。
    #[test]
    fn kind_matches_trailing_dot_entry_is_exact_not_wildcard() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert!(kind_matches(&s(&["memories."]), "memories."));
        assert!(
            !kind_matches(&s(&["memories."]), "memories.approved"),
            "点结尾条目是精确 kind，不是通配"
        );
    }

    /// M69 退避曲线：几何增长（1→base、2→2b、3→4b）+ cap 封顶 + base
    /// 钳 ≥1 + 溢出安全（位移 30 钳 + saturating_mul）。
    #[test]
    fn backoff_curve_geometric_and_capped() {
        assert_eq!(backoff_secs(10, 3600, 1), 10);
        assert_eq!(backoff_secs(10, 3600, 2), 20);
        assert_eq!(backoff_secs(10, 3600, 3), 40);
        assert_eq!(backoff_secs(10, 3600, 9), 2560);
        assert_eq!(backoff_secs(10, 3600, 10), 3600, "5120 触 cap 封顶");
        assert_eq!(backoff_secs(10, 3600, 1000), 3600, "attempts 再大恒 cap");
        // base 钳 ≥1：0 配置按 1 起算，不产生零退避
        assert_eq!(backoff_secs(0, 3600, 3), 4);
        // 溢出安全：极端 base 位移后 saturating 不 panic
        assert_eq!(backoff_secs(u64::MAX, u64::MAX, 40), u64::MAX);
        // cap < base：min 直取 cap（显式收紧合法）
        assert_eq!(backoff_secs(10, 5, 1), 5);
    }
}
