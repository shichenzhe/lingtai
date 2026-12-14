//! monitor 调度器集成测试（spec 2026-12-07-monitor-sched §五）：合成
//! `dream.encode` 事件 → `monitor_round` → 断言 `monitor.alert` 落表 /
//! 冷却去重 / 良性轮不告警 / 三条规则的触发与最小样本；配置缺省与浮点
//! 校验。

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

/// 合成一条 dream.encode 事件（五个读数键 = 规则 A、B 的消费面；规则 C
/// 读写入时校验的键，由 [`append_encode_checked`] 另带）。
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

/// 同 [`append_encode`]，另带写入时校验的四键（规则 C 的消费面）；
/// 有产出、无编码调用错误，不触发规则 A、B。
async fn append_encode_checked(lt: &Lingtai, owner: &str, checked: u64, errors: u64) {
    lt.append_event(NewEvent {
        kind: EVENT_DREAM_ENCODE.to_string(),
        actor: "dream".to_string(),
        payload: json!({
            "owner": owner,
            "transcripts_scanned": 2,
            "memories_created": 1,
            "skipped_dup": 0,
            "skipped_llm_error": 0,
            "check_checked": checked,
            "check_corrected": 0,
            "check_pending": 0,
            "check_errors": errors,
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

/// Rule C：写入时校验失败率——存量事件（无四键）、校验关闭的轮（四键
/// 全 0）与健康轮都不告警；判别端失效的轮连续出现后 EWMA 越限、告警
/// 一条，冷却内不重复；样本不足不告警，够了才告警。
#[tokio::test]
async fn check_error_ewma_alert_and_quiet_rounds() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let lt = state.lt.clone();
    let cfg = MonitorCfg::default();
    // 写入时校验上线前的存量事件 ×3
    for _ in 0..3 {
        append_encode(&lt, "a", 2, 1, 0, 0).await;
    }
    // 校验关闭或本轮无候选的轮 ×3（四键全 0）
    for _ in 0..3 {
        append_encode_checked(&lt, "a", 0, 0).await;
    }
    // 健康的轮 ×3
    for _ in 0..3 {
        append_encode_checked(&lt, "a", 5, 0).await;
    }
    let mut cd = Cooldowns::default();
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 0);
    assert!(alerts(&lt).await.is_empty());

    // 判别端失效的轮 ×5（熔断打开后条条计 errors、无有效判决）：EWMA
    // 从 0 起折叠五步越过 0.8
    for _ in 0..5 {
        append_encode_checked(&lt, "a", 0, 5).await;
    }
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 1);
    let rows = alerts(&lt).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].payload["rule"], "encode_check_error_ewma");
    assert_eq!(
        rows[0].payload["window"], 8,
        "3 条健康 + 5 条失效进样本；存量与关闭的轮不进"
    );
    // 3 条 0.0 起折、随后 5 条 1.0：ewma = 1 − (1 − alpha)^5
    let expected = 1.0 - (1.0 - cfg.ewma_alpha).powi(5);
    let value = rows[0].payload["value"].as_f64().unwrap();
    assert!(
        (value - expected).abs() < 1e-9,
        "EWMA 是跨轮折叠的：{value}"
    );
    // 冷却复评零新增
    assert_eq!(monitor_round(&state, &cfg, &mut cd).await.unwrap(), 0);

    // 两轮失效：EWMA 已是 1.0，样本不足不告警；第三轮起样本够了才告警
    let dir2 = tempfile::tempdir().unwrap();
    let state2 = test_state(dir2.path());
    for _ in 0..2 {
        append_encode_checked(&state2.lt, "b", 0, 5).await;
    }
    let mut cd2 = Cooldowns::default();
    assert_eq!(monitor_round(&state2, &cfg, &mut cd2).await.unwrap(), 0);
    append_encode_checked(&state2.lt, "b", 0, 5).await;
    assert_eq!(monitor_round(&state2, &cfg, &mut cd2).await.unwrap(), 1);

    // 零候选的轮不占样本窗的名额：失效轮之后再来 20 轮零候选，窗里
    // 仍是那 3 条健康 + 5 条失效，照常告警
    let dir3 = tempfile::tempdir().unwrap();
    let state3 = test_state(dir3.path());
    for _ in 0..3 {
        append_encode_checked(&state3.lt, "c", 5, 0).await;
    }
    for _ in 0..5 {
        append_encode_checked(&state3.lt, "c", 0, 5).await;
    }
    for _ in 0..20 {
        append_encode_checked(&state3.lt, "c", 0, 0).await;
    }
    let mut cd3 = Cooldowns::default();
    assert_eq!(monitor_round(&state3, &cfg, &mut cd3).await.unwrap(), 1);
    let rows = alerts(&state3.lt).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].payload["window"], 8);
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
