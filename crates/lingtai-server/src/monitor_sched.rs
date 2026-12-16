//! dream 产出遥测门调度器（spec 2026-12-07-monitor-sched）：纯消费
//! events 表的 `dream.encode` 事件 → 三固定阈值规则评估（零产出签名 /
//! 编码调用错误率 / 写入时校验失败率）→ `monitor.alert` 告警事件 + warn
//! 日志。**SPC 收窄版**：单 EWMA + 固定阈值，无自动调参（跨域借鉴 A 桶
//! 裁决：复杂异常检测 = 告警疲劳）。
//!
//! 与 dream 解耦独立 tick（dream 挂掉时监控才要报警，内联轮末 = 同归于尽）；
//! 稳态安静（due/retention 同口径）：无越界零事件零日志。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use lingtai_dream::EVENT_DREAM_ENCODE;
use lingtai_memory::events::EVENT_MONITOR_ALERT;
use lingtai_store::backend::Event;
use lingtai_types::model::NewEvent;
use serde_json::Value;

use crate::sched;
use crate::{AppState, MonitorCfg};

/// 单轮读取的 encode 事件窗（覆盖 per-owner streak 与 EWMA 窗足够）。
const READ_WINDOW: u32 = 64;
/// 比率类规则（B、C）的 EWMA 样本窗（最近 N 个进样本的 encode 事件，
/// owner 混合 = 全局面）。
const EWMA_WINDOW: usize = 20;
/// 比率类规则（B、C）的最小样本数（少于此不判——单轮噪声不足以告警）。
const EWMA_MIN_SAMPLE: usize = 3;
/// 告警事件 actor（沿 human:/dream/prospective 系统身份惯例）。
const ACTOR: &str = "monitor";

/// 告警冷却簿（进程内存）：key = `rule|owner`（全局规则 owner 位 `*`）。
/// 重启重置 = 至多重复一条告警（spec 记档接受）。
#[derive(Default)]
pub struct Cooldowns {
    until: HashMap<String, Instant>,
}

impl Cooldowns {
    fn ready(&self, key: &str, now: Instant) -> bool {
        self.until.get(key).is_none_or(|t| *t <= now)
    }

    fn stamp(&mut self, key: String, now: Instant, dur: Duration) {
        self.until.insert(key, now + dur);
    }
}

/// 启动遥测循环（run() 挂点）。`enabled=false` 或 `scan_secs=0` → 不 spawn
/// （控制意图明确）；间隔钳 ≥60（遥测非紧急面）；首个 tick 立即（存量
/// 零产出签名启动即报——M106 形态回看也能拦）。
pub fn spawn_monitor_scheduler(state: AppState, cfg: &MonitorCfg) -> tokio::task::JoinHandle<()> {
    if !cfg.enabled || cfg.scan_secs == 0 {
        return tokio::spawn(async {
            tracing::info!(
                "dream 产出遥测门关闭：monitor.enabled=false 或 scan_secs=0（不进入循环）"
            );
        });
    }
    let interval = clamp_scan_secs(cfg.scan_secs);
    let cfg = cfg.clone();
    sched::spawn_tick_loop(
        "monitor",
        interval,
        "monitor: 本轮失败（下轮重试）",
        move || {
            tracing::info!(
                interval_secs = interval,
                "monitor scheduler started（dream 产出遥测：零产出签名 + 编码调用错误率 EWMA + 写入时校验失败率 EWMA → monitor.alert）"
            );
            Some((state, cfg, Cooldowns::default()))
        },
        |st: &mut (AppState, MonitorCfg, Cooldowns), _first: bool| {
            sched::boxed(async {
                monitor_round(&st.0, &st.1, &mut st.2).await?;
                Ok(())
            })
        },
    )
}

/// 间隔钳（纯函数，测试锁）：遥测是分钟级需求，比 due（≥30）粗一档取
/// ≥60——频次再高无收益（encode 事件本身小时级产出）。
fn clamp_scan_secs(secs: u64) -> u64 {
    secs.max(60)
}

/// 单轮评估（pub：集成测试驱动同一入口）。返回本轮发出的告警条数。
pub async fn monitor_round(
    state: &AppState,
    cfg: &MonitorCfg,
    cd: &mut Cooldowns,
) -> anyhow::Result<usize> {
    let mut evs = state
        .lt
        .store
        .list_events_by_kind(EVENT_DREAM_ENCODE, READ_WINDOW)
        .await?;
    // 契约序 at DESC, id ASC——at 平局时组内 id ASC（旧→新）会倒置「最近」
    // 语义；id 单调（monotonic_event_ulid：字典序 = 插入序），客户端按
    // id 重排 desc 免疫平局。
    evs.sort_by(|a, b| b.id.cmp(&a.id));

    let now = Instant::now();
    let cooldown = Duration::from_secs(cfg.cooldown_hours.saturating_mul(3600));
    let mut fired = 0usize;

    // Rule A：per-owner 连续零产出签名（行为有效性面）
    let k = (cfg.zero_rounds.max(1)) as usize;
    for (owner, rounds, last) in zero_yield_owners(&evs, k) {
        let key = format!("encode_zero_yield|{owner}");
        if cd.ready(&key, now) {
            state
                .lt
                .append_event(NewEvent {
                    kind: EVENT_MONITOR_ALERT.to_string(),
                    actor: ACTOR.to_string(),
                    payload: serde_json::json!({
                        "rule": "encode_zero_yield",
                        "owner": owner,
                        "rounds": rounds,
                        "transcripts_scanned": last.scanned,
                        "memories_created": last.created,
                        "skipped_dup": last.dup,
                        "skipped_llm_error": last.llm_error,
                    }),
                })
                .await?;
            cd.stamp(key, now, cooldown);
            fired += 1;
            tracing::warn!(
                owner = %owner,
                rounds,
                "monitor: encode 零产出签名连续 {rounds} 轮（有输入无产出且非全 dup 跳过）——行为有效性疑似断裂，已落 monitor.alert"
            );
        }
    }

    // Rule B：全局 llm 错误率 EWMA 漂移（LLM 端健康面）
    if let Some((ratio, n)) = ewma_of(&evs, cfg.ewma_alpha, encode_error_ratio_of)
        && n >= EWMA_MIN_SAMPLE
        && ratio > cfg.error_ratio_max
    {
        let key = "encode_llm_error_ewma|*".to_string();
        if cd.ready(&key, now) {
            state
                .lt
                .append_event(NewEvent {
                    kind: EVENT_MONITOR_ALERT.to_string(),
                    actor: ACTOR.to_string(),
                    payload: serde_json::json!({
                        "rule": "encode_llm_error_ewma",
                        "value": ratio,
                        "threshold": cfg.error_ratio_max,
                        "window": n,
                        "alpha": cfg.ewma_alpha,
                    }),
                })
                .await?;
            cd.stamp(key, now, cooldown);
            fired += 1;
            tracing::warn!(
                ratio,
                window = n,
                "monitor: encode llm 错误率 EWMA 越限（阈值 {}）——LLM 端健康疑似劣化，已落 monitor.alert",
                cfg.error_ratio_max
            );
        }
    }

    // Rule C：全局写入时校验失败率 EWMA 漂移（判别端健康面）——判别端
    // 长期不可达或输出不可解析时 encode 照常写库（校验放行），只有
    // 这个比率看得出校验已名存实亡
    if let Some((ratio, n)) = ewma_of(&evs, cfg.ewma_alpha, check_error_ratio_of)
        && n >= EWMA_MIN_SAMPLE
        && ratio > cfg.error_ratio_max
    {
        let key = "encode_check_error_ewma|*".to_string();
        if cd.ready(&key, now) {
            state
                .lt
                .append_event(NewEvent {
                    kind: EVENT_MONITOR_ALERT.to_string(),
                    actor: ACTOR.to_string(),
                    payload: serde_json::json!({
                        "rule": "encode_check_error_ewma",
                        "value": ratio,
                        "threshold": cfg.error_ratio_max,
                        "window": n,
                        "alpha": cfg.ewma_alpha,
                    }),
                })
                .await?;
            cd.stamp(key, now, cooldown);
            fired += 1;
            tracing::warn!(
                ratio,
                window = n,
                "monitor: encode 写入时校验失败率 EWMA 越限（阈值 {}）——判别端疑似失效、候选记忆未校验即入库，已落 monitor.alert",
                cfg.error_ratio_max
            );
        }
    }
    Ok(fired)
}

/// Rule A 的单轮读数（payload 计数快照）。
struct ZeroRound {
    scanned: u64,
    created: u64,
    dup: u64,
    llm_error: u64,
}

fn u64_of(p: &Value, k: &str) -> u64 {
    p.get(k).and_then(Value::as_u64).unwrap_or(0)
}

/// 单轮零产出判定：有输入、零产出、且非全 dup 跳过（良性重复捕获轮
/// 排除——dup < scanned 即存在「应产出而未产出」的输入）。M106 形态
/// llm_error 可为 0（LLM「成功」返回空产出），故**不**要求错误计数。
fn is_zero_yield(p: &Value) -> bool {
    let scanned = u64_of(p, "transcripts_scanned");
    let created = u64_of(p, "memories_created");
    let dup = u64_of(p, "skipped_dup");
    scanned > 0 && created == 0 && dup < scanned
}

fn zero_round_of(p: &Value) -> ZeroRound {
    ZeroRound {
        scanned: u64_of(p, "transcripts_scanned"),
        created: u64_of(p, "memories_created"),
        dup: u64_of(p, "skipped_dup"),
        llm_error: u64_of(p, "skipped_llm_error"),
    }
}

/// per-owner 连续零产出轮（输入 = **id 降序**即最新在前的事件片）：
/// 从最新往回数，遇首个非零产出轮即断；streak ≥ k 的 owner 出列
/// （首遇序，确定性的轮询序）。返回 (owner, streak, 最新一轮读数)。
fn zero_yield_owners(evs: &[Event], k: usize) -> Vec<(String, usize, ZeroRound)> {
    if k == 0 {
        return Vec::new();
    }
    let mut order: Vec<String> = Vec::new();
    let mut streak: HashMap<String, usize> = HashMap::new();
    let mut newest: HashMap<String, ZeroRound> = HashMap::new();
    let mut closed: HashSet<String> = HashSet::new();
    for e in evs {
        let Some(owner) = e.payload.get("owner").and_then(Value::as_str) else {
            continue;
        };
        let owner = owner.to_string();
        if closed.contains(&owner) {
            continue;
        }
        if is_zero_yield(&e.payload) {
            if !streak.contains_key(&owner) {
                order.push(owner.clone());
                newest.insert(owner.clone(), zero_round_of(&e.payload));
            }
            *streak.entry(owner).or_insert(0) += 1;
        } else {
            closed.insert(owner);
        }
    }
    order
        .into_iter()
        .filter_map(|owner| {
            let n = streak.get(&owner).copied().unwrap_or(0);
            let last = newest.remove(&owner)?;
            (n >= k).then_some((owner, n, last))
        })
        .collect()
}

/// 比率类规则的 EWMA（规则 B 与 C 共用）：`ratio_of` 给出单事件的比率样本
/// （`None` = 不进样本），最近 EWMA_WINDOW 个样本按 oldest→newest 折叠——
/// 不进样本的事件不占名额，零候选的轮挤不掉带样本的轮。返回 (ewma 值, 样本数)。
fn ewma_of(
    evs_newest_first: &[Event],
    alpha: f64,
    ratio_of: impl Fn(&Value) -> Option<f64>,
) -> Option<(f64, usize)> {
    let mut ratios: Vec<f64> = evs_newest_first
        .iter()
        .filter_map(|e| ratio_of(&e.payload))
        .take(EWMA_WINDOW)
        .collect();
    if ratios.is_empty() {
        return None;
    }
    ratios.reverse(); // oldest → newest
    let mut ewma = ratios[0];
    for &x in &ratios[1..] {
        ewma = alpha * x + (1.0 - alpha) * ewma;
    }
    Some((ewma, ratios.len()))
}

/// Rule B 样本：`skipped_llm_error / transcripts_scanned`（scanned=0
/// 防御跳过）。
fn encode_error_ratio_of(p: &Value) -> Option<f64> {
    let scanned = u64_of(p, "transcripts_scanned");
    (scanned > 0).then(|| u64_of(p, "skipped_llm_error") as f64 / scanned as f64)
}

/// Rule C 样本：`check_errors / (check_checked + check_errors)`——本轮
/// 没有候选、校验关闭、写入时校验上线前的存量事件都是 0 / 0，不进
/// 样本。
fn check_error_ratio_of(p: &Value) -> Option<f64> {
    let checked = u64_of(p, "check_checked");
    let errors = u64_of(p, "check_errors");
    (checked + errors > 0).then(|| errors as f64 / (checked + errors) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: &str, payload: Value) -> Event {
        Event {
            id: id.to_string(),
            kind: EVENT_DREAM_ENCODE.to_string(),
            actor: "dream".to_string(),
            payload,
            at: "2026-12-07T00:00:00Z".to_string(),
        }
    }

    fn enc_payload_checked(checked: u64, errors: u64) -> Value {
        serde_json::json!({"check_checked": checked, "check_errors": errors})
    }

    fn enc_payload(owner: &str, scanned: u64, created: u64, dup: u64, llm_err: u64) -> Value {
        serde_json::json!({
            "owner": owner,
            "transcripts_scanned": scanned,
            "memories_created": created,
            "skipped_dup": dup,
            "skipped_llm_error": llm_err,
        })
    }

    /// 间隔钳 ≥60（遥测分钟级需求裁定；改动须连 spec §配置一起审）。
    #[test]
    fn clamp_scan_secs_min_60() {
        assert_eq!(clamp_scan_secs(1), 60);
        assert_eq!(clamp_scan_secs(59), 60);
        assert_eq!(clamp_scan_secs(60), 60);
        assert_eq!(clamp_scan_secs(600), 600);
    }

    /// 零产出判定四分支：命中 / 全 dup 良性 / 有产出 / 无输入。
    #[test]
    fn is_zero_yield_branches() {
        // 命中：有输入、零产出、非全 dup（M106 形态，llm_error 可为 0）
        assert!(is_zero_yield(&enc_payload("a", 3, 0, 1, 0)));
        // 全 dup 轮：良性重复捕获，排除
        assert!(!is_zero_yield(&enc_payload("a", 2, 0, 2, 0)));
        // 有产出：正常
        assert!(!is_zero_yield(&enc_payload("a", 3, 2, 1, 0)));
        // 无输入：无判据
        assert!(!is_zero_yield(&enc_payload("a", 0, 0, 0, 0)));
        // 缺键（历史脏行防御）：按 0 计 → 无输入分支
        assert!(!is_zero_yield(&serde_json::json!({"owner": "a"})));
    }

    /// streak 语义：最新轮有产出即断链；owner 之间互不串扰；
    /// k 阈值判定与最新一轮读数。
    #[test]
    fn zero_yield_owners_streak_and_reset() {
        // id 降序（最新在前）：alice 产出轮（断链）→ alice 两轮零产出
        let evs = vec![
            ev("04", enc_payload("alice", 3, 2, 0, 0)),
            ev("03", enc_payload("alice", 3, 0, 0, 0)),
            ev("02", enc_payload("alice", 2, 0, 0, 0)),
            ev("01", enc_payload("bob", 2, 0, 0, 0)),
        ];
        assert!(zero_yield_owners(&evs, 2).is_empty());
        // 去掉产出轮：alice streak=2 触发（读数取最新轮）、bob 不满 k
        let evs = vec![
            ev("03", enc_payload("alice", 3, 0, 1, 0)),
            ev("02", enc_payload("alice", 2, 0, 0, 0)),
            ev("01", enc_payload("bob", 2, 0, 0, 0)),
        ];
        let out = zero_yield_owners(&evs, 2);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "alice");
        assert_eq!(out[0].1, 2);
        assert_eq!(out[0].2.scanned, 3);
        // k=1 时 bob 也触发
        assert_eq!(zero_yield_owners(&evs, 1).len(), 2);
        // k=0 短路（防御）
        assert!(zero_yield_owners(&evs, 0).is_empty());
    }

    /// EWMA 手算锁：[1.0, 0.0] α=0.5 → 0.5；20 条窗截断（第 21 条
    /// 高值不进入）。
    #[test]
    fn ewma_math_and_window() {
        let evs = vec![
            ev("02", enc_payload("a", 1, 0, 0, 0)), // ratio 0.0（最新）
            ev("01", enc_payload("a", 1, 0, 0, 1)), // ratio 1.0（最旧）
        ];
        let (v, n) = ewma_of(&evs, 0.5, encode_error_ratio_of).unwrap();
        assert_eq!(n, 2);
        assert!((v - 0.5).abs() < 1e-12);
        // 窗截断：21 条全 0 错误 + 第 22 条（最旧）错误率 1.0 被 20 条
        // 窗排除 → EWMA 恒 0
        let mut evs: Vec<Event> = (0..20)
            .map(|i| ev(&format!("{i:02}"), enc_payload("a", 2, 1, 0, 0)))
            .collect();
        evs.push(ev("99", enc_payload("a", 1, 0, 0, 1)));
        let (v, n) = ewma_of(&evs, 0.3, encode_error_ratio_of).unwrap();
        assert_eq!(n, 20);
        assert_eq!(v, 0.0);
        // 同一折叠给规则 C 用：熔断后的轮（1.0）在前、健康轮（0.0）在后
        let evs = vec![
            ev("02", enc_payload_checked(5, 0)),
            ev("01", enc_payload_checked(0, 5)),
        ];
        let (v, n) = ewma_of(&evs, 0.5, check_error_ratio_of).unwrap();
        assert_eq!(n, 2);
        assert!((v - 0.5).abs() < 1e-12);
    }

    /// 样本窗数的是进样本的事件：规则 C 不进样本的零候选轮不占名额。
    #[test]
    fn ewma_window_counts_sampled_events_only() {
        // 最旧三条进样本（0、1、1），其后 25 条零候选轮
        let mut evs: Vec<Event> = (0..25)
            .map(|i| ev(&format!("{i:02}"), enc_payload_checked(0, 0)))
            .collect();
        evs.push(ev("98", enc_payload_checked(0, 5)));
        evs.push(ev("97", enc_payload_checked(0, 5)));
        evs.push(ev("96", enc_payload_checked(5, 0)));
        let (v, n) = ewma_of(&evs, 0.5, check_error_ratio_of).unwrap();
        assert_eq!(n, 3);
        assert!((v - 0.75).abs() < 1e-12, "{v}");
    }

    /// Rule C 样本：`check_errors / (check_checked + check_errors)`；本轮
    /// 无候选、校验关闭、存量事件缺键都是 0 / 0，不进样本。
    #[test]
    fn check_error_ratio_branches() {
        let p = |checked: u64, errors: u64| serde_json::json!({"check_checked": checked, "check_errors": errors});
        assert_eq!(check_error_ratio_of(&p(3, 1)), Some(0.25));
        // 熔断打开后的轮：无有效判决、条条计 errors
        assert_eq!(check_error_ratio_of(&p(0, 5)), Some(1.0));
        // 校验关闭 / 本轮无候选：分母 0
        assert_eq!(check_error_ratio_of(&p(0, 0)), None);
        // 存量事件缺键
        assert_eq!(
            check_error_ratio_of(&serde_json::json!({"owner": "a"})),
            None
        );
    }

    /// 冷却：stamp 后未到期不可再发、到期恢复。
    #[test]
    fn cooldown_ready_and_stamp() {
        let mut cd = Cooldowns::default();
        let now = Instant::now();
        assert!(cd.ready("k", now));
        cd.stamp("k".into(), now, Duration::from_secs(10));
        assert!(!cd.ready("k", now));
        assert!(cd.ready("k", now + Duration::from_secs(11)));
        // 其他 key 不受影响
        assert!(cd.ready("other", now));
    }
}
