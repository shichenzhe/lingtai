//! events 分级保留调度器集成测试（spec 2026-12-08-events-retention
//! §五）：真 sqlite AppState 直驱 `events_retention_round`——稳态零删
//! 零事件 / 窗外清理 + `events.pruned` 自审计落账 / 白名单 0 天跳过。
//! 时序语料经第二 rusqlite 连接回填 `at`（落库面恒 now——round 的窗口
//! 语义只能从数据侧构造）。

use std::sync::Arc;

use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_memory::events::{EVENT_EVENTS_PRUNED, EVENT_MEMORY_EXPOSED, RETENTION_ACTOR};
use lingtai_server::EventsRetentionCfg;
use lingtai_server::events_retention_sched::events_retention_round;
use lingtai_types::model::NewEvent;
use serde_json::json;

fn test_state(dir: &std::path::Path) -> lingtai_server::AppState {
    let lt = Arc::new(Lingtai::open_with_dims(dir, lingtai_store::sqlite::DEFAULT_DIMS).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    lingtai_server::AppState {
        system_config: Default::default(),
        lt,
        governance: lingtai_server::governance::GovernanceGate::default(),
        session_summary: lingtai_server::session_summary::GenState::default(),
        mcp: MemServer {
            backend,
            default_scope: "personal:default".into(),
            skills_supply: true,
        },
        ldap: None,
        ldap_verifier: None,
        rate_limiter: None,
        auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
        oauth: None,
        metrics: None,
    }
}

fn cfg(days: u64) -> EventsRetentionCfg {
    EventsRetentionCfg {
        enabled: true,
        interval_secs: 86400,
        retire_days: std::collections::HashMap::from([(EVENT_MEMORY_EXPOSED.to_string(), days)]),
    }
}

async fn seed_exposed(lt: &Lingtai, n: usize) {
    for _ in 0..n {
        lt.append_event(NewEvent {
            kind: EVENT_MEMORY_EXPOSED.to_string(),
            actor: "human:hjx".to_string(),
            payload: json!({"query": "q", "hits": []}),
        })
        .await
        .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
}

/// 把最老一条 exposed 事件的 `at` 回填到 40 天前（窗口外）。
fn backdate_oldest(dir: &std::path::Path) {
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    let old = (chrono::Utc::now() - chrono::Duration::days(40))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
    let n = conn
        .execute(
            "UPDATE events SET at = ?1 WHERE id = (
               SELECT min(id) FROM events WHERE kind = 'memory.exposed'
             )",
            rusqlite::params![old],
        )
        .unwrap();
    assert_eq!(n, 1, "恰回填最老一条");
}

/// 稳态安静：窗口内事件零删、不落 events.pruned（monitor/retention
/// 同口径——零清理轮零事件零日志）。
#[tokio::test]
async fn round_steady_state_zero_delete_no_event() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    seed_exposed(&state.lt, 2).await;
    let deleted = events_retention_round(&state, &cfg(30)).await.unwrap();
    assert_eq!(deleted, 0, "窗口内零删");
    let remaining = state
        .lt
        .store
        .list_events_by_kind(EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 2, "全留驻");
    assert!(
        state
            .lt
            .store
            .list_events_by_kind(EVENT_EVENTS_PRUNED, 10)
            .await
            .unwrap()
            .is_empty(),
        "零删不落自审计事件"
    );
}

/// 窗外清理 + 自审计：40 天前一条删、窗内留；`events.pruned` 恰一条
/// （payload 带 kind/deleted/before/retire_days，actor = retention）。
#[tokio::test]
async fn round_prunes_stale_and_audits() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    seed_exposed(&state.lt, 3).await;
    backdate_oldest(dir.path());
    let deleted = events_retention_round(&state, &cfg(30)).await.unwrap();
    assert_eq!(deleted, 1, "窗外恰 1 条");
    let remaining = state
        .lt
        .store
        .list_events_by_kind(EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 2, "窗内 2 条留驻");
    let audit = state
        .lt
        .store
        .list_events_by_kind(EVENT_EVENTS_PRUNED, 10)
        .await
        .unwrap();
    assert_eq!(audit.len(), 1, "自审计恰一条");
    assert_eq!(audit[0].kind, EVENT_EVENTS_PRUNED);
    assert_eq!(audit[0].actor, RETENTION_ACTOR);
    assert_eq!(audit[0].payload["kind"], EVENT_MEMORY_EXPOSED);
    assert_eq!(audit[0].payload["deleted"], 1);
    assert_eq!(audit[0].payload["retire_days"], 30);
    assert!(
        audit[0].payload["before"].as_str().is_some(),
        "payload 带 before 窗口串"
    );
}

/// 白名单 0 天 = 该 kind 显式不清（白名单内关闭位）——窗外行也留驻。
#[tokio::test]
async fn round_zero_days_skips_kind() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    seed_exposed(&state.lt, 2).await;
    backdate_oldest(dir.path());
    let deleted = events_retention_round(&state, &cfg(0)).await.unwrap();
    assert_eq!(deleted, 0, "0 天 = 不清");
    let remaining = state
        .lt
        .store
        .list_events_by_kind(EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 2, "全留驻（含窗外行）");
}

/// 配置缺省：enabled 开 + 白名单恰 memory.exposed→30（键集守卫外的
/// 语义锁——复制 example 件即得此行为）。
#[test]
fn default_cfg_enabled_with_exposed_30() {
    let d = EventsRetentionCfg::default();
    assert!(d.enabled);
    assert_eq!(d.interval_secs, 86400);
    assert_eq!(
        d.retire_days.get(EVENT_MEMORY_EXPOSED),
        Some(&30),
        "缺省白名单恰 memory.exposed → 30"
    );
    assert_eq!(d.retire_days.len(), 1, "无其他缺省 kind");
}
