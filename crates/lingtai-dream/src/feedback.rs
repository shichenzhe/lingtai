//! 反馈隔离级（feedback quarantine，消费端检索反馈闭环）。
//!
//! 业界对照（UGC 审核 auto-quarantine / 防围剿 / 时效滞回三原则）在
//! 灵台的落地：`memory.feedback`负反馈信号此前止于观测
//! （summary/stats/webhook），本 pass 把达阈条目接进 **conflicts 人审
//! 队列**（现成裁决面：UI/webhook/resolve 零新建）——检索即隐、
//! 人工 dismiss 即恢复。
//!
//! - **判据**：窗口（`window_days`）内同一 memory 的 rejected 信号，按
//!   **distinct actors** 去重计数（防单点围剿——反馈本身是不可信输入），
//!   计数 ≥ `rejected_floor` 且 actors ≥ `actors_floor` 才隔离；
//! - **动作**：仅 Active 行（pending 本就待审、conflict/archived 已处理
//!   ——状态过滤天然幂等，与 decay 硬提议同款）；置 conflict（reason
//!   `feedback quarantine: ` 前缀）+ conflicts 行（kind 复用
//!   `AuditUnverifiable`——避免 kind CHECK 枚举的双后端迁移线；来源
//!   判别走 `conflicts.opened` payload additive 键 `trigger:"feedback"`，
//!   audit 分支不带该键）；
//! - **滞回**：游标增量消费（`feedback_cursor` 水位，失败游标不动——
//!   decay 同口径）；resolve 恢复后旧信号已消费，须新窗口重新达阈才
//!   再隔离（防拉锯）；
//! - **稳态安静**：`rejected_floor = 0` 整级关闭（零漂移缺省）；无
//!   隔离动作的轮次不落 `dream.feedback` 报告事件。
//!
//! 报告事件 `dream.feedback`（payload quarantined/scanned）**不进**
//! `DREAM_EVENT_KINDS` 五键数组（accept-m7 冻结面不动）；webhook 与
//! events 面仍可按 kind 订阅/读取。

use std::sync::Arc;

use lingtai_memory::Lingtai;
use lingtai_types::model::{ConflictKind, NewConflict, NewEvent};

/// dream_state 表中的反馈级游标键（decay_cursor 同模式）：值为已消费至
/// 的 event id（ULID）；空串 = 从头消费（初始态）。
pub const FEEDBACK_CURSOR_KEY: &str = "feedback_cursor";
/// 隔离落款前缀（decay candidate 同模式）：`feedback quarantine: `——
/// 人工可 grep 的幂等落款。
const FEEDBACK_REASON_PREFIX: &str = "feedback quarantine: ";
/// 每轮消费钳制（分批推进同款）：事件再多每轮也只消化一批。
const FEEDBACK_BATCH: u32 = 1000;

/// 反馈隔离级配置（`[dream.feedback]` 子段，整段可缺省）。
#[derive(Debug, Clone, PartialEq)]
pub struct FeedbackCfg {
    /// rejected 达阈计数（distinct actors 去重后）。**0 = 整级关闭**
    /// （缺省，零漂移——不消费事件、不动游标、不落报告）。
    pub rejected_floor: u32,
    /// distinct actors 下限（防单点围剿：单 actor 再多 rejected 也不
    /// 隔离）。缺省 2。
    pub actors_floor: u32,
    /// 信号新鲜度窗（天）：窗口外的 rejected 不计（防陈年信号翻案）。
    /// 缺省 7。
    pub window_days: u64,
    /// owner=="default" 的归属映射（同键同源，audit 反解同款）。
    pub default_user: String,
    /// 软失效全自动（M101 A5-1，缺省 false 零漂移）：true 时达阈行跳过
    /// conflict 行与人审直接 Archived（reason 落款不变——否决抑制判定
    /// 扫版本链前缀）；false 保持现行为（conflict 行 + opened 事件）。
    pub auto_invalidate: bool,
}

impl Default for FeedbackCfg {
    fn default() -> Self {
        Self {
            rejected_floor: 0,
            actors_floor: 2,
            window_days: 7,
            default_user: "default".to_string(),
            auto_invalidate: false,
        }
    }
}

/// 反馈隔离级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FeedbackReport {
    /// 本轮消费的 memory.feedback 事件数（窗口内 rejected 计入聚合的）。
    pub scanned: usize,
    /// 置 conflict（隔离入队）的条数。
    pub quarantined: usize,
}

/// 窗口谓词（纯函数）：事件时间戳 `at`（RFC3339）距今是否在
/// `window_days` 天内。不可解析 → false（防御路径：坏时间戳不得
/// 拉陈年信号入场）。
fn within_window(at: &str, window_days: u64, now: chrono::DateTime<chrono::Utc>) -> bool {
    match chrono::DateTime::parse_from_rfc3339(at) {
        Ok(t) => {
            let t = t.with_timezone(&chrono::Utc);
            now.signed_duration_since(t) <= chrono::TimeDelta::days(window_days as i64) && now >= t
        }
        Err(_) => false,
    }
}

/// 隔离判据（纯函数）：窗口内 rejected 的 distinct actors 数同时压过
/// 两阈（计数即 actors 集大小——去重后计数与 actor 数同源）。
fn should_quarantine(actors: usize, cfg: &FeedbackCfg) -> bool {
    cfg.rejected_floor > 0
        && actors >= cfg.rejected_floor as usize
        && actors >= cfg.actors_floor as usize
}

/// 单轮反馈隔离：游标增量消费 `memory.feedback` → 聚合（去重 actor +
/// 新鲜窗）→ 达阈 Active 行置 conflict + conflicts 行 + opened 事件 →
/// 推进游标。返回 `Err` 仅当底账读写失败——游标不动（下轮重扫同批）。
/// `rejected_floor = 0` 整级关闭（全零报告，不落事件、不动游标）。
pub async fn feedback_pass(lt: Arc<Lingtai>, cfg: &FeedbackCfg) -> anyhow::Result<FeedbackReport> {
    let mut report = FeedbackReport::default();
    if cfg.rejected_floor == 0 {
        return Ok(report); // 整级关闭（缺省零漂移）
    }
    let cursor_raw = lt.store.get_dream_state(FEEDBACK_CURSOR_KEY).await?;
    let after = cursor_raw
        .as_deref()
        .filter(|c| !c.is_empty())
        .unwrap_or("");
    let events = lt.store.list_events_since(after, FEEDBACK_BATCH).await?;
    if events.is_empty() {
        return Ok(report);
    }
    let now = chrono::Utc::now();
    // 聚合：memory_id → distinct actors（窗口内 rejected 才计）
    let mut agg: std::collections::HashMap<String, std::collections::HashSet<String>> =
        std::collections::HashMap::new();
    for ev in &events {
        if ev.kind != lingtai_memory::events::EVENT_MEMORY_FEEDBACK {
            continue;
        }
        if ev.payload.get("signal").and_then(|v| v.as_str()) != Some("rejected") {
            continue;
        }
        if !within_window(&ev.at, cfg.window_days, now) {
            continue;
        }
        let Some(id) = ev.payload.get("memory_id").and_then(|v| v.as_str()) else {
            continue;
        };
        agg.entry(id.to_string())
            .or_default()
            .insert(ev.actor.clone());
        report.scanned += 1;
    }
    // 达阈 → 隔离（仅 Active；insert/置位失败 warn 不中断轮——审计容错
    // 与 audit 分支同款，游标照推：单条失败不卡水位）
    for (id, actors) in &agg {
        if !should_quarantine(actors.len(), cfg) {
            continue;
        }
        let Some(m) = lt.store.get_memory_quiet(id).await? else {
            continue;
        };
        if m.status != lingtai_types::model::MemoryStatus::Active {
            continue; // pending 待审面/conflict 已隔离/archived 已退场
        }
        // 否决抑制（M101 A5-3）：版本链已有 `feedback quarantine: ` 落款 =
        // 曾隔离且被人工否决恢复（恢复后信号计数不变，无抑制则下轮立即
        // 再隔离、否决无效）——整条跳过（decay already_proposed 同款）。
        if lt
            .versions_of(&m.id)
            .await?
            .iter()
            .any(|(_, _, reason, _, _)| {
                reason
                    .as_deref()
                    .is_some_and(|r| r.starts_with(FEEDBACK_REASON_PREFIX))
            })
        {
            tracing::debug!(memory_id = %m.id,
                "dream feedback: quarantine previously vetoed by human; skip");
            continue;
        }
        let reason = format!(
            "{FEEDBACK_REASON_PREFIX}{} rejected by {} actors (window {}d)",
            actors.len(),
            actors.len(),
            cfg.window_days
        );
        // 全自动轮（M101 A5-1）：Archived 直通，不开 conflict 行、不发
        // opened 事件（stats quarantined 口径经 memories.invalidated
        // 单点事件仍可计——见 api/dream.rs feedback_segment）。
        let target = if cfg.auto_invalidate {
            lingtai_types::model::MemoryStatus::Archived
        } else {
            lingtai_types::model::MemoryStatus::Conflict
        };
        if let Err(e) = lt.set_status(&m.id, target, "dream", &reason).await {
            tracing::warn!(memory_id = %m.id, error = %e,
                "dream feedback: quarantine status flip failed; skip row");
            continue;
        }
        if cfg.auto_invalidate {
            report.quarantined += 1;
            continue;
        }
        let owner = lingtai_dream_owner_of(&m, &cfg.default_user);
        let evidence = Some(format!(
            "{} distinct actors rejected this memory in retrieval (window {}d)",
            actors.len(),
            cfg.window_days
        ));
        match lt
            .store
            .insert_conflict(&NewConflict {
                owner,
                kind: ConflictKind::AuditUnverifiable,
                left_id: m.id.clone(),
                right_id: None,
                evidence,
            })
            .await
        {
            Ok(_row) => {
                let ev = NewEvent {
                    kind: lingtai_memory::events::EVENT_CONFLICT_OPENED.to_string(),
                    actor: "dream".to_string(),
                    payload: serde_json::json!({
                        "conflict_id": _row.id,
                        "left": m.id,
                        "right": null,
                        "kind": "audit_unverifiable",
                        // 来源判别 additive 键：audit 分支不带 → 唯一标记
                        "trigger": "feedback",
                    }),
                };
                // 经门面落事件：与同轮其它 pass 同口径自动附 `run_id`
                //（直写 store 会漏——`/api/dream/runs` 按 run_id 聚合）
                if let Err(e) = lt.append_event(ev).await {
                    tracing::warn!(memory_id = %m.id, error = %e,
                        "dream feedback: append conflicts.opened failed; quarantine stands");
                }
                report.quarantined += 1;
            }
            Err(e) => {
                tracing::warn!(memory_id = %m.id, error = %e,
                    "dream feedback: insert_conflict failed; status flipped, row skipped");
            }
        }
    }
    // 报告事件：有实际动作才落（稳态安静，decay 同教义）
    if report.quarantined > 0 {
        let ev = NewEvent {
            kind: crate::EVENT_DREAM_FEEDBACK.to_string(),
            actor: "dream".to_string(),
            payload: serde_json::json!({
                "scanned": report.scanned,
                "quarantined": report.quarantined,
            }),
        };
        if let Err(e) = lt.append_event(ev).await {
            tracing::warn!(error = %e, "dream feedback: append dream.feedback failed");
        }
    }
    // 游标推进至末事件（不分 kind——水位按事件流全局推进，webhook 同模式）
    if let Some(last) = events.last() {
        lt.store
            .set_dream_state(FEEDBACK_CURSOR_KEY, &last.id)
            .await?;
    }
    Ok(report)
}

/// owner 反解（audit 同款口径）：personal scope → owner 段；非 personal
/// （team/project 等）→ default_user 兜底。
fn lingtai_dream_owner_of(m: &lingtai_types::model::Memory, default_user: &str) -> String {
    lingtai_types::pointer::owner_of_scope(&m.scope)
        .map(str::to_string)
        .unwrap_or_else(|| default_user.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(floor: u32, actors: u32, window: u64) -> FeedbackCfg {
        FeedbackCfg {
            rejected_floor: floor,
            actors_floor: actors,
            window_days: window,
            default_user: "default".into(),
            auto_invalidate: false,
        }
    }

    #[test]
    fn constants_locked() {
        assert_eq!(FEEDBACK_CURSOR_KEY, "feedback_cursor");
        assert_eq!(FEEDBACK_REASON_PREFIX, "feedback quarantine: ");
        assert_eq!(FEEDBACK_BATCH, 1000);
        assert_eq!(
            FeedbackCfg::default().rejected_floor,
            0,
            "缺省整级关（零漂移）"
        );
        assert_eq!(FeedbackCfg::default().actors_floor, 2, "缺省双 actor 门槛");
        assert_eq!(FeedbackCfg::default().window_days, 7);
    }

    /// 判据矩阵：floor/actors 双阈同时压过才隔离；0 恒关。
    #[test]
    fn should_quarantine_matrix() {
        let c = cfg(2, 2, 7);
        assert!(!should_quarantine(0, &c), "无信号");
        assert!(!should_quarantine(1, &c), "单 actor 不足双阈（防围剿）");
        assert!(should_quarantine(2, &c), "恰达双阈");
        assert!(should_quarantine(5, &c), "远超");
        // floor 抬到 3：2 actors 不够
        let c3 = cfg(3, 2, 7);
        assert!(!should_quarantine(2, &c3));
        assert!(should_quarantine(3, &c3));
        // actors 门槛抬到 3：floor 2 也不够
        let ca = cfg(2, 3, 7);
        assert!(!should_quarantine(2, &ca));
        assert!(should_quarantine(3, &ca));
        // 整级关恒 false
        assert!(!should_quarantine(10, &cfg(0, 2, 7)));
    }

    /// 窗口谓词：窗内/窗外/坏时间戳三臂（fixture 相对 now，防腐烂）。
    #[test]
    fn within_window_arms() {
        let now = chrono::Utc::now();
        let fresh =
            (now - chrono::TimeDelta::days(1)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let stale =
            (now - chrono::TimeDelta::days(30)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        assert!(within_window(&fresh, 7, now), "窗内");
        assert!(!within_window(&stale, 7, now), "窗外（陈年信号不计）");
        assert!(!within_window("not-a-ts", 7, now), "坏时间戳防御位");
        assert!(within_window(&stale, 60, now), "窗放大后陈年回场");
    }
}
