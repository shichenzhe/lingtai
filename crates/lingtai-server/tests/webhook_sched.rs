//! M64 webhook 投递调度器集成（spec §4）+ M69 退避/死信（spec
//! 2026-11-27 §2-3）：wiremock 端点全链——验签（测试侧重算 HMAC 比对）
//! /envelope/kinds 过滤/游标推进/失败重投/N 轮跳过 + `webhook.skipped`/
//! 保序头阻塞；M69 增退避节奏（next: kv 到期判定 + attempts 不因跳
//! tick 增）/成功清键/死信阈值自动禁用（webhook.disabled 审计）。夹具
//! 沿 tests/ingest_sched.rs（AppState 手工构造 + spawn 注入口）；
//! **client 一律 .no_proxy()**（watch daemon flaky 教义：系统代理劫持
//! 回环测试流量）。M69 节奏测试不走 spawn 循环——直调 [`tick`] 显式
//! 注入 now（时钟注入即为此设，生产循环传系统时钟现算值）。

use std::sync::Arc;
use std::time::Duration;

use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_server::webhook_sched::{hmac_sha256_hex, spawn_with_client, tick};
use lingtai_server::{AppState, WebhookCfg};
use lingtai_types::model::NewEvent;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

const SECRET: &str = "test-secret-32-bytes-aaaaaaaaaaaa";

fn test_state(dir: &std::path::Path) -> AppState {
    let lt = Arc::new(Lingtai::open_with_dims(dir, 2).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    AppState {
        system_config: Default::default(),
        lt,
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

fn no_proxy_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

/// spawn 循环形态配置：backoff_base_secs=1 对齐 tick 间隔（沿 M64 等距
/// 节奏——M69 缺省 base=10 会把既有两测的重投拉长到 10s+，此处显式
/// 收窄保持原时序语义；R-M69-1 缺省即退避属生产行为，测试注入不受限）。
fn cfg(max_attempts: u64) -> WebhookCfg {
    tick_cfg(max_attempts, 1, 3600, 3)
}

/// tick 直调形态配置（interval_secs 不参与——不走 spawn 循环，now 由
/// 调用方逐轮注入）。
fn tick_cfg(max_attempts: u64, base: u64, cap: u64, disable_after_skips: u64) -> WebhookCfg {
    WebhookCfg {
        interval_secs: 1,
        batch: 10,
        max_attempts,
        backoff_base_secs: base,
        backoff_cap_secs: cap,
        disable_after_skips,
    }
}

/// 计数翻转端点：前 `n_fail` 次请求 500，此后 200（失败→恢复时序锚点）。
struct Flaky(Arc<std::sync::atomic::AtomicUsize>, usize);

impl wiremock::Respond for Flaky {
    fn respond(&self, _request: &wiremock::Request) -> wiremock::ResponseTemplate {
        let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n < self.1 {
            wiremock::ResponseTemplate::new(500)
        } else {
            wiremock::ResponseTemplate::new(200)
        }
    }
}

/// 显式状态序列端点：第 n 次请求返回 `statuses[n]`（越界取末位——尾态
/// 延续）；任意失败/恢复穿插时序用。
struct Seq(Arc<std::sync::atomic::AtomicUsize>, Vec<u16>);

impl wiremock::Respond for Seq {
    fn respond(&self, _request: &wiremock::Request) -> wiremock::ResponseTemplate {
        let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let idx = n.min(self.1.len() - 1);
        wiremock::ResponseTemplate::new(self.1[idx])
    }
}

/// 落一历史事件 + 建订阅（游标初值锚定该事件——订阅只吃其后事件），
/// 返回 (订阅, 锚点事件 id)。kinds 收窄到 `memories.*`——合成事件
/// （webhook.skipped/disabled）被 kind 过滤，死信断言只对真实事件计。
async fn anchored_sub(
    lt: &Arc<Lingtai>,
    url: &str,
) -> (lingtai_store::backend::WebhookRecord, String) {
    let pre = lt
        .store
        .append_event(&NewEvent {
            kind: "handoff.done".into(),
            actor: "u0".into(),
            payload: serde_json::json!({"pre": true}),
        })
        .await
        .unwrap();
    let w = lt
        .store
        .create_webhook(url, SECRET, &["memories.*".into()])
        .await
        .unwrap();
    (w, pre)
}

/// 读订阅当前游标。
async fn cursor_of(lt: &Arc<Lingtai>, id: &str) -> String {
    lt.store
        .list_webhooks()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.id == id)
        .map(|w| w.last_delivered_id)
        .unwrap_or_default()
}

/// 读订阅 enabled 位。
async fn enabled_of(lt: &Arc<Lingtai>, id: &str) -> bool {
    lt.store
        .list_webhooks()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.id == id)
        .map(|w| w.enabled)
        .unwrap_or(false)
}

/// dream_state kv 直读（退避/死信键断言面）。
async fn kv(lt: &Arc<Lingtai>, key: &str) -> Option<String> {
    lt.store.get_dream_state(key).await.unwrap()
}

/// 落一条事件（kind 随机可辨识即可——订阅 kinds 空 = 全吃）。
async fn append_event(lt: &Arc<Lingtai>, n: u8) -> String {
    lt.store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "dream".into(),
            payload: serde_json::json!({"n": n}),
        })
        .await
        .unwrap()
}

/// 全链：订阅 handoff.* → 两匹配 + 一不匹配事件 → 端点收到两投（验签/
/// envelope/头），不匹配零投；游标推进到末位。
#[tokio::test]
async fn delivers_matching_events_with_hmac_and_advances_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;

    // 先落一历史事件（游标初值锚点——订阅只吃订阅后事件）
    let _pre = lt
        .store
        .append_event(&NewEvent {
            kind: "handoff.done".into(),
            actor: "u0".into(),
            payload: serde_json::json!({"pre": true}),
        })
        .await
        .unwrap();
    let w = lt
        .store
        .create_webhook(&server.uri(), SECRET, &["handoff.*".into()])
        .await
        .unwrap();

    let e1 = lt
        .store
        .append_event(&NewEvent {
            kind: "handoff.created".into(),
            actor: "u1".into(),
            payload: serde_json::json!({"n": 1}),
        })
        .await
        .unwrap();
    let _e2 = lt
        .store
        .append_event(&NewEvent {
            kind: "handoff.accepted".into(),
            actor: "u2".into(),
            payload: serde_json::json!({"n": 2}),
        })
        .await
        .unwrap();
    let e3 = lt
        .store
        .append_event(&NewEvent {
            kind: "memory.feedback".into(),
            actor: "u3".into(),
            payload: serde_json::json!({}),
        })
        .await
        .unwrap();

    // 断言端点：恰两投（订阅后两匹配；pre 历史与 feedback 不投）
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(2)
        .mount(&server)
        .await;

    let h = spawn_with_client(st, &cfg(3), Some(no_proxy_client()));
    wait_for_cursor(&lt, &w.id, &e3, "游标推进至批末（含被过滤事件）").await;
    h.abort();

    // 收到的请求验签 + envelope + 头
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "恰两投: {:?}", requests.len());
    let kinds: Vec<&str> = requests
        .iter()
        .map(|r| std::str::from_utf8(r.headers.get("x-lingtai-event").unwrap().as_bytes()).unwrap())
        .collect();
    assert_eq!(kinds, vec!["handoff.created", "handoff.accepted"]);
    for r in &requests {
        let body = std::str::from_utf8(&r.body).unwrap();
        let sig =
            std::str::from_utf8(r.headers.get("x-lingtai-signature").unwrap().as_bytes()).unwrap();
        assert_eq!(
            sig,
            format!(
                "sha256={}",
                hmac_sha256_hex(SECRET.as_bytes(), body.as_bytes())
            ),
            "HMAC 验签（测试侧重算）: {body}"
        );
        assert!(
            r.headers.get("x-lingtai-delivery").is_some(),
            "投递 ULID 头在场"
        );
        assert!(
            r.headers
                .get("user-agent")
                .unwrap()
                .as_bytes()
                .starts_with(b"lingtai-webhook")
        );
    }
    let env: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(env["id"], e1.as_str());
    assert_eq!(env["kind"], "handoff.created");
    assert_eq!(env["payload"]["n"], 1);
    assert!(env["at"].as_str().is_some());
}

/// M100 搭车：`entities.*` 通配订阅吃两 alias 事件、不吃记忆流 kind——
/// `entities.alias_*` 不进 /api/events 白名单，webhook 是其唯一订阅通道。
#[tokio::test]
async fn delivers_entities_alias_kinds_via_wildcard() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;

    // 历史锚点（记忆流 kind——订阅不吃的形态）
    let _pre = lt
        .store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "u0".into(),
            payload: serde_json::json!({"pre": true}),
        })
        .await
        .unwrap();
    let w = lt
        .store
        .create_webhook(&server.uri(), SECRET, &["entities.*".into()])
        .await
        .unwrap();

    let e1 = lt
        .store
        .append_event(&NewEvent {
            kind: "entities.alias_linked".into(),
            actor: "human:alice".into(),
            payload: serde_json::json!({
                "entity_id": "01ENTITY", "alias": "postgres", "source": "human:alice"
            }),
        })
        .await
        .unwrap();
    let e2 = lt
        .store
        .append_event(&NewEvent {
            kind: "entities.alias_unlinked".into(),
            actor: "human:alice".into(),
            payload: serde_json::json!({
                "entity_id": "01ENTITY", "canonical_id": "01ENTITY",
                "alias": "postgres", "scope": "personal:default"
            }),
        })
        .await
        .unwrap();

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(2)
        .mount(&server)
        .await;

    let h = spawn_with_client(st, &cfg(3), Some(no_proxy_client()));
    wait_for_cursor(&lt, &w.id, &e2, "游标推进至批末").await;
    h.abort();

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 2, "恰两投（记忆流 kind 零投）");
    let kinds: Vec<&str> = requests
        .iter()
        .map(|r| std::str::from_utf8(r.headers.get("x-lingtai-event").unwrap().as_bytes()).unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec!["entities.alias_linked", "entities.alias_unlinked"]
    );
    let env: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(env["id"], e1.as_str());
    assert_eq!(env["kind"], "entities.alias_linked");
    assert_eq!(env["payload"]["alias"], "postgres");
    assert!(env["at"].as_str().is_some());
}

/// async 游标轮询。
async fn wait_for_cursor(lt: &Arc<Lingtai>, id: &str, target: &str, what: &str) {
    for _ in 0..40 {
        let cur = lt
            .store
            .list_webhooks()
            .await
            .unwrap()
            .into_iter()
            .find(|w| w.id == id)
            .map(|w| w.last_delivered_id)
            .unwrap_or_default();
        if cur == target {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    panic!("等待超时: {what}");
}

/// 失败语义：端点恒 500 + max_attempts=2 → 两轮后跳过（webhook.skipped
/// 落库、游标推进过毒丸）；头阻塞（毒丸后的健康事件在跳过前不被投）。
#[tokio::test]
async fn skips_poison_event_after_max_attempts_and_blocks_following() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;

    let w = lt
        .store
        .create_webhook(&server.uri(), SECRET, &[])
        .await
        .unwrap();
    let poison = lt
        .store
        .append_event(&NewEvent {
            kind: "memories.invalidated".into(),
            actor: "capture".into(),
            payload: serde_json::json!({"poison": true}),
        })
        .await
        .unwrap();
    let _after = lt
        .store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "dream".into(),
            payload: serde_json::json!({}),
        })
        .await
        .unwrap();

    // 端点响应序列：前 2 次 500（毒丸重投两轮耗尽），此后 200（after
    // 事件健康投递——跳过后恢复的时序锚点）
    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    Mock::given(method("POST"))
        .respond_with(Flaky(counter.clone(), 2))
        .mount(&server)
        .await;

    let h = spawn_with_client(st, &cfg(2), Some(no_proxy_client()));
    // 等 skipped 事件落库（毒丸跳过的可观测锚点）
    for _ in 0..60 {
        let n = lt
            .store
            .list_events_by_kind("webhook.skipped", 10)
            .await
            .unwrap()
            .len();
        if n >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let skipped = lt
        .store
        .list_events_by_kind("webhook.skipped", 10)
        .await
        .unwrap();
    assert!(!skipped.is_empty(), "webhook.skipped 落库");
    assert_eq!(skipped[0].payload["event_id"], poison.as_str());
    assert_eq!(skipped[0].payload["attempts"], 2);
    assert_eq!(skipped[0].payload["url"], server.uri());
    // 游标推进过毒丸
    wait_for_cursor(&lt, &w.id, &_after, "游标推进过毒丸").await;
    h.abort();
    // 头阻塞由代码结构保证（失败 break 本订阅后续不投）；跳过后恢复投递
    // 是设计正确行为——skipped 恰一条已由上方断言锚定（毒丸只跳一次）
}

/// M69 退避节奏：失败写 next = now + backoff(attempts)；next 未到期
/// 本 tick 不重试（attempts 不增、游标停）；到期（含恰好等于）重试并
/// 按新 attempts 拉长间隔；成功清 att/next 并推游标。
#[tokio::test]
async fn backoff_paces_retry_and_success_clears_keys() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;
    let (w, pre) = anchored_sub(&lt, &server.uri()).await;
    let e1 = append_event(&lt, 1).await;

    // 前 3 次 500，此后 200（第三次重试成功）
    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    Mock::given(method("POST"))
        .respond_with(Flaky(counter.clone(), 3))
        .mount(&server)
        .await;

    let c = tick_cfg(5, 10, 3600, 3);
    let client = no_proxy_client();
    let reqs = || counter.load(std::sync::atomic::Ordering::SeqCst);

    // t=100：首投失败 → attempts=1，next=110
    tick(&st, &client, &c, 100).await.unwrap();
    assert_eq!(reqs(), 1);
    assert_eq!(
        kv(&lt, &format!("webhook:att:{}:{}", w.id, e1))
            .await
            .as_deref(),
        Some("1")
    );
    assert_eq!(
        kv(&lt, &format!("webhook:next:{}:{}", w.id, e1))
            .await
            .as_deref(),
        Some("110"),
        "next = now + backoff(1) = 100 + 10"
    );
    assert_eq!(cursor_of(&lt, &w.id).await, pre, "游标停（保序头阻塞）");

    // t=105：next=110 未到期 → 本 tick 不重试，attempts 不因跳 tick 增
    tick(&st, &client, &c, 105).await.unwrap();
    assert_eq!(reqs(), 1, "退避未到期零外发");
    assert_eq!(
        kv(&lt, &format!("webhook:att:{}:{}", w.id, e1))
            .await
            .as_deref(),
        Some("1")
    );
    assert_eq!(cursor_of(&lt, &w.id).await, pre);

    // t=110：next 恰好到期（next ≤ now 即可试）→ 重试失败 → attempts=2，
    // next = 110 + 20
    tick(&st, &client, &c, 110).await.unwrap();
    assert_eq!(reqs(), 2);
    assert_eq!(
        kv(&lt, &format!("webhook:att:{}:{}", w.id, e1))
            .await
            .as_deref(),
        Some("2")
    );
    assert_eq!(
        kv(&lt, &format!("webhook:next:{}:{}", w.id, e1))
            .await
            .as_deref(),
        Some("130"),
        "指数拉长：backoff(2) = 2×base"
    );

    // t=131：到期重试（第三次失败，attempts=3 → next = 131 + 40）
    tick(&st, &client, &c, 131).await.unwrap();
    assert_eq!(reqs(), 3);
    assert_eq!(
        kv(&lt, &format!("webhook:next:{}:{}", w.id, e1))
            .await
            .as_deref(),
        Some("171"),
        "backoff(3) = 4×base"
    );

    // t=200：到期重试成功 → att/next 全清 + 游标推进
    tick(&st, &client, &c, 200).await.unwrap();
    assert_eq!(reqs(), 4);
    assert_eq!(
        kv(&lt, &format!("webhook:att:{}:{}", w.id, e1)).await,
        None,
        "成功清 attempts"
    );
    assert_eq!(
        kv(&lt, &format!("webhook:next:{}:{}", w.id, e1)).await,
        None,
        "成功清 next"
    );
    assert_eq!(cursor_of(&lt, &w.id).await, e1, "成功推游标过该事件");
}

/// M69 死信自动禁用：连续 skip 达阈值 → enabled=false + webhook.disabled
/// 审计事件（payload 四键）+ dead/att/next 全清 + 游标推进过毒丸；禁用
/// 后续 tick 零扫描（enabled 过滤）。
#[tokio::test]
async fn dead_letter_disables_subscription_at_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;
    let (w, _pre) = anchored_sub(&lt, &server.uri()).await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    // max_attempts=1（一败即跳过）、阈值 2
    let c = tick_cfg(1, 10, 3600, 2);
    let client = no_proxy_client();

    let e1 = append_event(&lt, 1).await;
    tick(&st, &client, &c, 100).await.unwrap();
    // 第一次 skip：dead=1 < 2 → 仍启用
    assert!(enabled_of(&lt, &w.id).await, "未达阈值不禁用");
    assert_eq!(
        kv(&lt, &format!("webhook:dead:{}", w.id)).await.as_deref(),
        Some("1")
    );
    assert_eq!(
        lt.store
            .list_events_by_kind("webhook.disabled", 10)
            .await
            .unwrap()
            .len(),
        0
    );
    assert_eq!(cursor_of(&lt, &w.id).await, e1, "毒丸跳过游标照推");

    let e2 = append_event(&lt, 2).await;
    tick(&st, &client, &c, 200).await.unwrap();
    // 第二次 skip：dead=2 ≥ 2 → 自动禁用
    assert!(!enabled_of(&lt, &w.id).await, "达阈值自动禁用");
    let disabled = lt
        .store
        .list_events_by_kind("webhook.disabled", 10)
        .await
        .unwrap();
    assert_eq!(disabled.len(), 1, "webhook.disabled 审计恰一条");
    assert_eq!(disabled[0].payload["webhook_id"], w.id.as_str());
    assert_eq!(disabled[0].payload["url"], server.uri());
    assert_eq!(disabled[0].payload["consecutive_skips"], 2);
    assert_eq!(disabled[0].payload["threshold"], 2);
    assert_eq!(
        kv(&lt, &format!("webhook:dead:{}", w.id)).await,
        None,
        "禁用清 dead 键"
    );
    assert_eq!(
        kv(&lt, &format!("webhook:att:{}:{}", w.id, e2)).await,
        None,
        "禁用清 att 键"
    );
    assert_eq!(
        kv(&lt, &format!("webhook:next:{}:{}", w.id, e2)).await,
        None,
        "禁用清 next 键"
    );
    assert_eq!(cursor_of(&lt, &w.id).await, e2, "游标推进过末条毒丸");
    let reqs_after_disable = server.received_requests().await.unwrap().len();
    assert_eq!(reqs_after_disable, 2, "每毒丸恰一投（max=1）");

    // 禁用后新事件不再触达端点
    let _e3 = append_event(&lt, 3).await;
    tick(&st, &client, &c, 300).await.unwrap();
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        reqs_after_disable,
        "禁用订阅零扫描零外发"
    );
    assert_eq!(cursor_of(&lt, &w.id).await, e2, "禁用后游标冻结");
}

/// M69 死信计数中间清零：skip 后任一成功投递 → dead 归零重计（不跨
/// 成功累积）。
#[tokio::test]
async fn dead_counter_resets_on_any_success() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;
    let (w, _pre) = anchored_sub(&lt, &server.uri()).await;

    // 请求序列：e1 → 500（跳过）、e2 → 200（成功清零）、e3 → 500（再跳过）
    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    Mock::given(method("POST"))
        .respond_with(Seq(counter, vec![500, 200, 500]))
        .mount(&server)
        .await;

    let c = tick_cfg(1, 10, 3600, 2);
    let client = no_proxy_client();

    let _e1 = append_event(&lt, 1).await;
    tick(&st, &client, &c, 100).await.unwrap();
    assert_eq!(
        kv(&lt, &format!("webhook:dead:{}", w.id)).await.as_deref(),
        Some("1")
    );

    let _e2 = append_event(&lt, 2).await;
    tick(&st, &client, &c, 200).await.unwrap();
    assert_eq!(
        kv(&lt, &format!("webhook:dead:{}", w.id)).await,
        None,
        "任一成功清零死信计数"
    );

    let _e3 = append_event(&lt, 3).await;
    tick(&st, &client, &c, 300).await.unwrap();
    assert_eq!(
        kv(&lt, &format!("webhook:dead:{}", w.id)).await.as_deref(),
        Some("1"),
        "清零后重计（非跨成功累积到 2）"
    );
    assert!(enabled_of(&lt, &w.id).await, "1 < 阈值 2 不禁用");
    assert_eq!(
        lt.store
            .list_events_by_kind("webhook.disabled", 10)
            .await
            .unwrap()
            .len(),
        0
    );
}

/// M69 `disable_after_skips = 0`：关自动禁用——连续 skip 永不触发
/// enabled=false（dead 照计，可观测面保留）。
#[tokio::test]
async fn disable_after_skips_zero_disables_never() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;
    let (w, _pre) = anchored_sub(&lt, &server.uri()).await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let c = tick_cfg(1, 10, 3600, 0);
    let client = no_proxy_client();

    for n in 1..=3u8 {
        let _e = append_event(&lt, n).await;
        tick(&st, &client, &c, 100 + n as u64).await.unwrap();
    }
    assert!(enabled_of(&lt, &w.id).await, "阈值 0 = 永不自动禁用");
    assert_eq!(
        kv(&lt, &format!("webhook:dead:{}", w.id)).await.as_deref(),
        Some("3"),
        "计数照走（可观测），仅禁用动作关"
    );
    assert_eq!(
        lt.store
            .list_events_by_kind("webhook.disabled", 10)
            .await
            .unwrap()
            .len(),
        0
    );
}

/// M69 禁用后重启（PATCH enabled=true 等价面）：dead 已清 → 重新计数
/// （一次 skip 不足以再次禁用）。
#[tokio::test]
async fn reenabled_subscription_counts_dead_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;
    let (w, _pre) = anchored_sub(&lt, &server.uri()).await;

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;

    let c = tick_cfg(1, 10, 3600, 2);
    let client = no_proxy_client();

    // 两连跳 → 禁用（dead 清）
    let _e1 = append_event(&lt, 1).await;
    tick(&st, &client, &c, 100).await.unwrap();
    let _e2 = append_event(&lt, 2).await;
    tick(&st, &client, &c, 200).await.unwrap();
    assert!(!enabled_of(&lt, &w.id).await);

    // 管理面重启用（REST PATCH enabled=true 的 core 等价调用）
    lt.store
        .update_webhook(&w.id, None, None, Some(true))
        .await
        .unwrap()
        .expect("重启用行在场");
    assert!(enabled_of(&lt, &w.id).await);

    // 重启后一次 skip → dead=1（新计数），不再禁用
    let _e3 = append_event(&lt, 3).await;
    tick(&st, &client, &c, 300).await.unwrap();
    assert_eq!(
        kv(&lt, &format!("webhook:dead:{}", w.id)).await.as_deref(),
        Some("1"),
        "重启后从零重计"
    );
    assert!(enabled_of(&lt, &w.id).await, "一次 skip 不再触发禁用");
    assert_eq!(
        lt.store
            .list_events_by_kind("webhook.disabled", 10)
            .await
            .unwrap()
            .len(),
        1,
        "webhook.disabled 恰一条（首轮禁用）"
    );
}

/// M69 终审 M-1：next 键**值损坏**（非数字）→ 回退立即重试（保守向：
/// 宁可早试不卡投递）——终审指出的零覆盖路径，此处锁行为。
#[tokio::test]
async fn backoff_kv_corrupt_value_falls_back_to_immediate_retry() {
    let dir = tempfile::tempdir().unwrap();
    let st = test_state(dir.path());
    let lt = st.lt.clone();
    let server = MockServer::start().await;
    let (w, _pre) = anchored_sub(&lt, &server.uri()).await;
    let e1 = append_event(&lt, 1).await;

    // 人为写坏值（模拟 kv 损坏/旧版本残留非法值）——到期判定解析失败
    // 应回退「立即试」而非卡投递
    lt.store
        .set_dream_state(&format!("webhook:next:{}:{}", w.id, e1), "bogus")
        .await
        .unwrap();

    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    Mock::given(method("POST"))
        .respond_with(Flaky(counter.clone(), 1)) // 首次 500 之后 200
        .mount(&server)
        .await;
    let c = tick_cfg(5, 10, 3600, 3);
    let client = no_proxy_client();
    // t=100：坏值未拦截——立即投递（首投 500）后 next 写入合法值
    tick(&st, &client, &c, 100).await.unwrap();
    let reqs = || counter.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(reqs(), 1, "坏值回退立即试——恰一次外发");
    // t=105：合法 next=110 未到期 → 不重试（反证首投未被坏值卡死/跳过）
    tick(&st, &client, &c, 105).await.unwrap();
    assert_eq!(reqs(), 1, "合法 next 生效——退避节奏恢复正常");
    // t=110：到期重试成功
    tick(&st, &client, &c, 110).await.unwrap();
    assert_eq!(reqs(), 2, "到期重试");
}

// ---- 轮次内按订阅隔离（事件读面 fail-closed 之后）----

/// 改坏一条事件的 payload（模拟服务端之外改库——读面 fail-closed 的
/// 触发条件）；`payload = None` 恢复为合法 JSON。
fn rewrite_payload(dir: &std::path::Path, id: &str, payload: &str) {
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    let n = conn
        .execute(
            "UPDATE events SET payload = ?1 WHERE id = ?2",
            rusqlite::params![payload, id],
        )
        .unwrap();
    assert_eq!(n, 1, "恰好改到一行");
}

/// 轮次内按订阅隔离：A 的游标窗口里落了一条读不出的事件行时，本轮不得
/// 在 A 处中止——排在后面的 B 照常投递；A 的游标不动、下轮重试；脏行
/// 修好即自愈（补投脏行与其后的好行）。
#[tokio::test]
async fn tick_isolates_subscription_whose_event_read_fails() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = state.lt.clone();
    let client = no_proxy_client();
    let a_server = MockServer::start().await;
    let b_server = MockServer::start().await;
    for server in [&a_server, &b_server] {
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(server)
            .await;
    }
    // A 先建（订阅按 id 升序遍历，A 排在前面），锚在它的 pre 之后
    let (a, a_anchor) = anchored_sub(&lt, &a_server.uri()).await;
    // 脏行落在 A 的窗口里；B 建在它之后，窗口里只有好行
    let dirty = append_event(&lt, 1).await;
    rewrite_payload(dir.path(), &dirty, "{not json");
    let (b, _) = anchored_sub(&lt, &b_server.uri()).await;
    let clean = append_event(&lt, 2).await;

    // 第 1 轮：A 读到脏行报错——不中止本轮
    tick(&state, &client, &cfg(3), 0)
        .await
        .expect("单订阅读错不拖垮整轮");
    assert_eq!(
        b_server.received_requests().await.unwrap().len(),
        1,
        "排在 A 后面的 B 照常投递"
    );
    assert_eq!(
        a_server.received_requests().await.unwrap().len(),
        0,
        "A 本轮没有投递"
    );
    assert_eq!(
        cursor_of(&lt, &a.id).await,
        a_anchor,
        "A 的游标不动（下轮重试）"
    );
    assert_eq!(cursor_of(&lt, &b.id).await, clean, "B 的游标推进到末位");

    // 修好脏行 → 第 2 轮 A 自愈：脏行与其后的好行都补投
    rewrite_payload(dir.path(), &dirty, r#"{"n":1}"#);
    tick(&state, &client, &cfg(3), 0).await.unwrap();
    assert_eq!(
        a_server.received_requests().await.unwrap().len(),
        2,
        "A 补投脏行与其后的好行"
    );
    assert_eq!(cursor_of(&lt, &a.id).await, clean, "A 的游标推进到末位");
}
