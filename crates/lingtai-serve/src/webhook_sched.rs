//! M64 webhook 投递调度器（spec 2026-11-27 §4）：拉取游标模型（用户
//! 裁定 R-M64-1——零侵入不动 append_event 写点、崩溃安全：游标与
//! attempts 全持久）。周期 tick 读 enabled 订阅 → `list_events_since`
//! 游标增量拉取 → kinds 过滤（空 = 全部；`prefix.*` 通配 + 精确，容
//! 未知 kind——kind 命名空间对 MCP capture 开放）→ 逐条 POST 外发。
//!
//! 投递形态：envelope = Event 全字段 JSON；头 `X-Lingtai-Event` /
//! `X-Lingtai-Delivery`（投递 ULID，接收方对账去重）/ `X-Lingtai-
//! Signature: sha256=<HMAC-SHA256(secret, body)>`（R-M64-6 手写 ipad/
//! opad，R-M8-2 不引 subtle 同精神——RFC 4231 向量锁测试）。成功 = HTTP
//! 2xx；超时 10s；**外部端点保留系统代理**（core::http 划界注释：外部
//! 端点非 lingtai 自有面）。
//!
//! 失败语义（R-M64-3 at-least-once 简化版）：attempts 记 dream_state kv
//! `webhook:att:{sub}:{event}`；< max_attempts → 游标停（**保序头阻塞**
//! R-M64-5：头卡住本订阅后续不投，乱序并行递延）；≥ max_attempts → 落
//! `webhook.skipped` 事件（可观测）+ 删 kv + 游标推进过该条（毒丸不卡）。
//! 成功批末一次 `set_webhook_cursor`（最后成功 event id）。
//!
//! 稳态安静（ingest 同口径）：零事件零投递不落 events；零订阅 tick 首查
//! 即短路（R-M64-7：调度器恒 spawn——订阅动态增删，REST 创建即刻生效，
//! 无配置开关；零漂移 = 空转不写库不落事件）。

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use lingtai_core::backend::WebhookRecord;
use lingtai_core::model::NewEvent;
use sha2::Digest as _;

use crate::{AppState, ServeConfig};

/// 投递请求超时（webhook 惯例：秒级——慢端点不得拖垮整轮 tick）。
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);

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
    let batch = cfg.batch.max(1);
    let max_attempts = cfg.max_attempts.max(1);
    let state = Arc::new(state);
    let client = client.unwrap_or_else(|| {
        reqwest::Client::builder()
            .timeout(DELIVERY_TIMEOUT)
            .build()
            .expect("reqwest client")
    });
    tokio::spawn(async move {
        tracing::info!(interval_secs = interval, "webhook scheduler started");
        let mut ticker = tokio::time::interval(Duration::from_secs(interval));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            if let Err(e) = tick(&state, &client, batch, max_attempts).await {
                tracing::warn!(error = %e, "webhook: 本轮失败（游标不动，下轮重试）");
            }
        }
    })
}

/// 单轮投递：逐订阅拉取→过滤→外发→推游标。
async fn tick(
    state: &Arc<AppState>,
    client: &reqwest::Client,
    batch: u32,
    max_attempts: u64,
) -> anyhow::Result<()> {
    let lt = &state.lt;
    // 零订阅短路（R-M64-7：空转零成本——一次 SELECT 即返回）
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
        deliver_one_sub(lt, client, &sub, batch, max_attempts).await?;
    }
    Ok(())
}

/// 单订阅投递（存储层 Err 上抛停本轮后续订阅——下轮自愈，语义同
/// ingest「失败不推水位」；投递失败本身在内部消化为日志 + attempts）。
async fn deliver_one_sub(
    lt: &Arc<lingtai_core::Lingtai>,
    client: &reqwest::Client,
    sub: &WebhookRecord,
    batch: u32,
    max_attempts: u64,
) -> anyhow::Result<()> {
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
        match deliver(client, sub, ev).await {
            Ok(()) => {
                last_ok = Some(&ev.id);
                // 重投成功后删 attempts 计数行（I-3：UPSERT 空串不删行会
                // 随事件量×订阅数无界累积；删除才是真清理）
                let _ = lt.store.delete_dream_state(&att_key(&sub.id, &ev.id)).await;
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
                        "webhook 投递失败（游标停，保序头阻塞，下轮重投）"
                    );
                    lt.store
                        .set_dream_state(&key, &attempts.to_string())
                        .await?;
                    break; // R-M64-5：头阻塞——本订阅后续不投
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
                let _ = lt.store.delete_dream_state(&key).await;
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
            }
        }
    }
    if let Some(cursor) = last_ok {
        if cursor != sub.last_delivered_id {
            lt.store.set_webhook_cursor(&sub.id, cursor).await?;
        }
    }
    Ok(())
}

/// kinds 匹配：空 = 全部；`prefix.*` 通配（吃任意后缀含多层点）；其余
/// 精确。容未知 kind（命名空间对 MCP capture 开放——不在订阅内的直接
/// 不匹配）。
fn kind_matches(kinds: &[String], kind: &str) -> bool {
    if kinds.is_empty() {
        return true;
    }
    kinds.iter().any(|k| match k.strip_suffix(".*") {
        Some(prefix) => kind.starts_with(prefix) && kind.len() > prefix.len(),
        None => k == kind,
    })
}

/// attempts kv 键（dream_state 命名空间，ingest: 前缀同族隔离）。
fn att_key(sub_id: &str, event_id: &str) -> String {
    format!("webhook:att:{sub_id}:{event_id}")
}

/// 单条投递：POST envelope + 三头（Event/Delivery/Signature）。
async fn deliver(
    client: &reqwest::Client,
    sub: &WebhookRecord,
    ev: &lingtai_core::backend::Event,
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

/// 投递 ULID（对账去重键；进程内单调——同毫秒保序，R-M64-8 同款语义
/// 但独立计数面，不与 events id 混用）。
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

/// HMAC-SHA256（R-M64-6 手写：ipad/opad 两轮 SHA-256，块长 64——SHA-2
/// 家族标准构造；RFC 4231 测试向量锁定。不引 hmac crate 沿 R-M8-2
/// 「手写不引依赖」精神）。
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    // 密钥长于块（64B）先压缩；短于块右填零
    let key_block: [u8; 64] = if key.len() > 64 {
        let digested = sha2::Sha256::digest(key);
        let mut b = [0u8; 64];
        b[..32].copy_from_slice(&digested);
        b
    } else {
        let mut b = [0u8; 64];
        b[..key.len()].copy_from_slice(key);
        b
    };
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = sha2::Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();
    let mut outer = sha2::Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let out = outer.finalize();
    out.iter().fold(String::with_capacity(64), |mut s, b| {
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
}
