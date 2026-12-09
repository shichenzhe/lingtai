//! monitor 调度器集成测试（spec 2026-12-07-monitor-sched §五）：合成
//! `dream.encode` 事件 → `monitor_round` → 断言 `monitor.alert` 落表 /
//! 冷却去重 / 良性轮不告警 / EWMA 触发与最小样本；配置缺省与浮点校验。

use std::sync::Arc;

use lingtai_dream::EVENT_DREAM_ENCODE;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MONITOR_ALERT;
use lingtai_server::monitor_sched::{Cooldowns, monitor_round};
use lingtai_server::{AppState, MonitorCfg, ServeConfig, validate_monitor_floats};
use lingtai_types::model::{NewEvent, NewTranscript};
use serde_json::json;

fn test_state(dir: &std::path::Path) -> AppState {
    let lt = Arc::new(Lingtai::open_with_dims(dir, lingtai_store::sqlite::DEFAULT_DIMS).unwrap());
    let backend = Arc::new(DirectBackend::with_defaults(lt.clone()));
    AppState {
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

/// 合成一条 dream.encode 事件（五个读数键即规则消费面全量）。
async fn append_encode(
    lt: &Lingtai,
    owner: &str,
    scanned: u64,
    created: u64,
    dup: u64,
    llm_err: u64,
) {
    lt.append_event(NewEvent {
        kind: EVENT_DREAM_ENCODE.to_string(),
        actor: "dream".to_string(),
        payload: json!({
            "owner": owner,
            "transcripts_scanned": scanned,
            "memories_created": created,
            "skipped_dup": dup,
            "skipped_llm_error": llm_err,
        }),
    })
    .await
    .unwrap();
}

async fn alerts(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind(EVENT_MONITOR_ALERT, 10)
        .await
        .unwrap()
}

/// Rule A：连续两轮零产出 → 告警一条；冷却内复评不重复。
#[tokio::test]
async fn zero_yield_alert_fires_and_cooldowns() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = state.lt.clone();
    append_encode(&lt, "alice", 3, 0, 1, 0).await; // 较早轮
    append_encode(&lt, "alice", 2, 0, 0, 0).await; // 最新轮（读数快照来源）
    let cfg = MonitorCfg::default();
    let mut cd = Cooldowns::default();
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 1);
    let rows = alerts(&lt).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].actor, "monitor");
    assert_eq!(rows[0].payload["rule"], "encode_zero_yield");
    assert_eq!(rows[0].payload["owner"], "alice");
    assert_eq!(rows[0].payload["rounds"], 2);
    assert_eq!(rows[0].payload["transcripts_scanned"], 2);
    // 冷却：同签名复评零新增
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 0);
    assert_eq!(alerts(&lt).await.len(), 1);
}

/// 良性形态不告警：全 dup 轮（重复捕获）、最新轮有产出（断链）、
/// 单轮零产出不满 k、无事件空表。
#[tokio::test]
async fn benign_rounds_do_not_alert() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = state.lt.clone();
    // 全 dup 轮 ×2：良性重复捕获
    append_encode(&lt, "alice", 2, 0, 2, 0).await;
    append_encode(&lt, "alice", 3, 0, 3, 0).await;
    // bob 最新轮有产出，断链（历史零产出不计）
    append_encode(&lt, "bob", 3, 2, 0, 0).await;
    append_encode(&lt, "bob", 2, 0, 0, 0).await;
    // carol 单轮零产出：k=2 不满
    append_encode(&lt, "carol", 1, 0, 0, 0).await;
    let mut cd = Cooldowns::default();
    assert_eq!(
        monitor_round(&state, &MonitorCfg::default(), &mut cd)
            .await
            .unwrap(),
        0
    );
    assert!(alerts(&lt).await.is_empty());
}

/// Rule B：错误率 1.0 ×3 轮（有产出，避开 Rule A）→ EWMA 越限告警；
/// 两轮样本不足不告警。
#[tokio::test]
async fn llm_error_ewma_alert_and_min_sample() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = state.lt.clone();
    let cfg = MonitorCfg::default();
    // 两轮：n=2 < 最小样本 3 → 不告警
    append_encode(&lt, "a", 2, 1, 0, 2).await;
    append_encode(&lt, "a", 2, 1, 0, 2).await;
    let mut cd = Cooldowns::default();
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 0);
    // 第三轮：EWMA=1.0 > 0.8 → 告警（cooldown 键与 Rule A 分离）
    append_encode(&lt, "a", 2, 1, 0, 2).await;
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 1);
    let rows = alerts(&lt).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].payload["rule"], "encode_llm_error_ewma");
    assert_eq!(rows[0].payload["window"], 3);
    // 冷却复评零新增
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 0);
}

/// 配置：整段缺省值锁 + 分段覆盖 + 浮点校验拒（NaN/越界）。
#[test]
fn monitor_config_defaults_and_validate() {
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert!(cfg.monitor.enabled);
    assert_eq!(cfg.monitor.scan_secs, 600);
    assert_eq!(cfg.monitor.zero_rounds, 2);
    assert!((cfg.monitor.ewma_alpha - 0.3).abs() < 1e-12);
    assert!((cfg.monitor.error_ratio_max - 0.8).abs() < 1e-12);
    assert_eq!(cfg.monitor.cooldown_hours, 24);
    assert!(validate_monitor_floats(&cfg).is_ok());

    // 分段覆盖：单键覆盖，其余取缺省
    let cfg: ServeConfig = toml::from_str("[monitor]\nscan_secs = 120\n").unwrap();
    assert_eq!(cfg.monitor.scan_secs, 120);
    assert!(cfg.monitor.enabled);
    assert!(validate_monitor_floats(&cfg).is_ok());

    // 校验拒：α=0 / α=1.5 / NaN / 阈值越界（fail-closed，不得静默）
    for bad in [
        "[monitor]\newma_alpha = 0.0\n",
        "[monitor]\newma_alpha = 1.5\n",
        "[monitor]\newma_alpha = nan\n",
        "[monitor]\nerror_ratio_max = 1.5\n",
        "[monitor]\nerror_ratio_max = -0.1\n",
    ] {
        let cfg: ServeConfig = toml::from_str(bad).unwrap();
        assert!(
            validate_monitor_floats(&cfg).is_err(),
            "须拒非法配置：{bad}"
        );
    }
}

/// 零产物 smoke：无 encode 事件的空库 → 零告警零事件（稳态安静）。
#[tokio::test]
async fn empty_store_is_silent() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let mut cd = Cooldowns::default();
    assert_eq!(
        monitor_round(&state, &MonitorCfg::default(), &mut cd)
            .await
            .unwrap(),
        0
    );
    assert!(alerts(&state.lt).await.is_empty());
    // 现有底账不受影响（transcripts 表存在性 smoke——monitor 零写入）
    assert!(
        state
            .lt
            .store
            .upsert_transcript_tristate_timed(
                &NewTranscript {
                    owner: "default".into(),
                    machine: "m".into(),
                    project: "p".into(),
                    session_id: "s".into(),
                    agent: "claude-code".into(),
                    content: "x".into(),
                    untrusted: false,
                },
                None,
            )
            .await
            .is_ok()
    );
}
