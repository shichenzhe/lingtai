//! 衰减级（decay pass，spec §12.3-1）：dream 第五级——**纯规则无
//! LLM**。长期无人访问的记忆逐级退场：先软降 confidence（可逆、无破坏，
//! confidence 降低联动检索加权自然降权——加权公式零改动），衰退到底
//! 再提议人工裁决（铁则：**硬提议（conflict）永不自动归档**）。
//!
//! 一轮流程（软硬同轮串行，逐条判定）：
//!
//! 1. **窗口**：[`StoreBackend::stale_memories`]（取启用各级阈值的较小者
//!    ——两参全 0 整级关闭，全零报告不落事件）**带 `decay_cursor` 水位
//!    游标、每轮钳 500 条**（大窗口分批消化，已否决/
//!    地板条目随水位推进不再每轮重扫，滞留自然解决）。窗口在
//!    SQL 层即限定 type ∈ {episodic, semantic, procedural} 且
//!    status = active，按 id（ULID 字典序 = 时间序）升序分页：
//!    **user/feedback 型永不衰减**（铁则）；conflict/pending/archived
//!    非 active 天然不参与（pending 是编码级产出、未经人工批准的新记忆，
//!    不衰减）。判龄口径：`last_accessed_at` 距今天数，NULL 回落
//!    `created_at`。批满（== 500）→ 游标推进到本批末条 id；批不满
//!    （窗口扫尽）→ 游标回卷到头（空串），下轮从头开新纪元——每个
//!    纪元内每条至多软降一次，回卷后进入下一轮 ×0.9（逐Epoch 退场）。
//! 2. **软衰减**：unaccessed > `soft_days` 且 confidence > 0.1 →
//!    confidence ×0.9（地板 0.1：乘后不足地板取地板；已地板短路不再降，
//!    计 `skipped_floor`）。写回走 store 专用 [`StoreBackend::
//!    adjust_confidence`] 直写：**不走版本链快照、不刷
//!    modified_at**——高频数值微调进版本链会淹没人工编辑史，刷
//!    modified_at 会把记忆浮回归并/升级窗口并解锁 `nm:`/`mj:` 记忆化
//!    水位，制造无谓 LLM 重判；审计由 `dream.decay` 事件聚合承担。
//!    confidence 不在 tantivy 索引 schema，无需索引同步。
//! 3. **硬提议**：confidence（软级同轮先行，判据取 ×0.9 后的落点值）
//!    < 0.2 且 unaccessed > `hard_days` → 置 conflict（门面
//!    [`Lingtai::set_status`]，actor=`dream`，reason=`decay candidate:
//!    <n>d unaccessed, confidence <0.2`，旧行快照进版本链，UI `/review`
//!    冲突段即见）。**幂等两半**（与 merge candidate 同模式）：
//!    置位后非 active 自动退出窗口不重置；人工否决（翻回 active）后版本
//!    链前缀判重——整条跳过（不重提、不再软降、不进任何计数）。
//!
//! 失败语义：底账读写失败 → 整轮 `Err`，**游标不动**（与 encode 水位同
//! 口径，下轮重扫同批重试）；无 LLM 依赖，无"不可达"分类。事件
//! `dream.decay`（payload = 报告三计数 + memory_id 明细列表**常态附带**
//! ——各截断 100 条 + 溢出计数；"仅溢出时附"的门已
//! 撤除，常规轮次同样可审计到条）仅在有过实际动作
//! （soft_decayed/hard_proposed 非零）时落——地板短路纯计数的稳态轮不落
//! 事件（稳态安静教义：常驻窗口的地板条不得让每 tick 落事件）。

use std::sync::Arc;

use lingtai_memory::Lingtai;
use lingtai_types::model::{Memory, MemoryStatus, NewEvent};

/// 硬提议 conflict 的 reason 前缀（与 merge candidate 同模式）：
/// `decay candidate: <n>d unaccessed, confidence <0.2`——前缀即人工可
/// grep 的幂等落款，重提议判重按前缀扫版本链。
const DECAY_REASON_PREFIX: &str = "decay candidate: ";
/// dream_state 表中的衰减级游标键（与 encode 水位
/// `encode_watermark` 同模式）。值为窗口内已扫至的记忆 id（ULID）；
/// 空串 = 从头扫（初始态/回卷后）。
pub const DECAY_CURSOR_KEY: &str = "decay_cursor";
/// 每轮扫描钳制：窗口再大每 tick 也只消化一批（500 条）——
/// 分批推进游标，已否决/地板条目随水位推进不再每轮重扫。
const DECAY_BATCH: u32 = 500;
/// 软衰减乘子（spec §12.3-1 逐字：×0.9）。
const DECAY_FACTOR: f64 = 0.9;
/// confidence 地板（spec §12.3-1 逐字：地板 0.1，已地板不再降）。
const CONFIDENCE_FLOOR: f64 = 0.1;
/// 硬提议的 confidence 阈值（< 0.2 且超硬窗口 → conflict 提议）。
const HARD_CONFIDENCE_THRESHOLD: f64 = 0.2;
/// dream.decay 事件 payload 的明细列表截断（裁定）：
/// soft/hard 的 memory_id 明细列表**常态附带**（不再仅在
/// 溢出时附，常规轮次同样可审计到条）：各截断保序前 100 条，真溢出时
/// 另附 `_omitted` 溢出计数键（无溢出不附）。
const DECAY_DETAIL_CAP: usize = 100;

/// 衰减级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DecayReport {
    /// 软降（×0.9、地板钳制）写回的条数。
    pub soft_decayed: usize,
    /// 置为 conflict（decay candidate）的条数。
    pub hard_proposed: usize,
    /// 软级窗口内已地板短路（confidence ≤ 0.1 不再降）的条数——纯计数，
    /// 不构成事件落库条件（稳态安静）。
    pub skipped_floor: usize,
}

/// 单 type 的衰减阈值对（`[dream.decay_type_days.<type>]`，spec
/// 2026-12-09-decay-type-days）；`0 = 该级关`（与全局两键同语义）。
/// 未知键拒收（配置语义明确铁则——与其余配置结构体同口径）。
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeDecayDays {
    pub soft_days: u64,
    pub hard_days: u64,
}

/// 衰减阈值集：全局两键 + per-type 覆盖表（缺省空 = 零漂移）。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DecayThresholds {
    pub global: TypeDecayDays,
    pub per_type: std::collections::BTreeMap<String, TypeDecayDays>,
}

impl DecayThresholds {
    /// 全局两键形态（旧签名转发用）。
    pub fn global(soft_days: u64, hard_days: u64) -> Self {
        Self {
            global: TypeDecayDays {
                soft_days,
                hard_days,
            },
            per_type: Default::default(),
        }
    }

    /// 逐条生效阈值：type 覆盖表命中优先，否则全局。
    pub fn of(&self, type_: &str) -> TypeDecayDays {
        self.per_type.get(type_).copied().unwrap_or(self.global)
    }

    /// 扫描窗下界：全局与各 type 的**全部启用值**取最小（窗口只宽不窄，
    /// 逐条判据再按生效值细分）；全零 → 0 = 整级关。
    pub fn window_min(&self) -> u64 {
        let mut mins: Vec<u64> = [self.global.soft_days, self.global.hard_days]
            .into_iter()
            .filter(|&d| d > 0)
            .collect();
        for t in self.per_type.values() {
            mins.extend([t.soft_days, t.hard_days].into_iter().filter(|&d| d > 0));
        }
        mins.into_iter().min().unwrap_or(0)
    }
}

/// 单轮衰减：水位扫描（钳 [`DECAY_BATCH`]）→ 逐条软降 + 硬提议（软硬
/// 同轮串行）→ 推进/回卷游标。返回 `Err` 仅当底账读写失败——游标不动
/// （下轮重扫同批，与 encode 水位同口径）。`soft_days=0` 跳过软级、
/// `hard_days=0` 跳过硬级、两参全 0 整级关闭（全零报告，不落事件、不动
/// 游标）。`auto_invalidate`（M101 A5-1）：true 时硬提议跳过人审直接
/// Archived（reason 落款不变——否决抑制判定扫版本链前缀，与终态无关）。
pub async fn decay_pass(
    lt: Arc<Lingtai>,
    soft_days: u64,
    hard_days: u64,
    auto_invalidate: bool,
) -> anyhow::Result<DecayReport> {
    decay_pass_typed(
        lt,
        DecayThresholds::global(soft_days, hard_days),
        auto_invalidate,
    )
    .await
}

/// 分层入口（spec 2026-12-09-decay-type-days）：逐条按其 type 的生效
/// 阈值判级（覆盖表命中优先）；窗口下界 = [`DecayThresholds::window_min`]。
pub async fn decay_pass_typed(
    lt: Arc<Lingtai>,
    thresholds: DecayThresholds,
    auto_invalidate: bool,
) -> anyhow::Result<DecayReport> {
    let mut report = DecayReport::default();
    // 审计明细：软降/硬提议的 memory_id 逐条收集，事件 payload
    // 附明细列表（各截断 [`DECAY_DETAIL_CAP`]，见 [`decay_payload`]）。
    let mut soft_ids: Vec<String> = Vec::new();
    let mut hard_ids: Vec<String> = Vec::new();
    if thresholds.window_min() == 0 {
        return Ok(report); // 整级关闭（全部生效值 0）
    }
    // 窗口取全部生效阈值的较小者：分层下窗口只宽不窄，逐条判据按
    // 生效值细分（覆盖表命中优先，否则全局）
    let older_than = thresholds.window_min();
    // 水位游标：空串/缺省 = 从头扫
    let cursor_raw = lt.store.get_dream_state(DECAY_CURSOR_KEY).await?;
    let after = cursor_raw.as_deref().filter(|c| !c.is_empty());
    let window = lt
        .store
        .stale_memories(older_than, after, DECAY_BATCH)
        .await?;
    let now = chrono::Utc::now();

    for m in &window {
        let Some(days) = unaccessed_days(m, now) else {
            continue; // 时间戳不可解析（防御路径，store 生成值恒为 RFC3339）
        };

        // 分层生效阈值（spec 2026-12-09：type 覆盖表优先，否则全局）
        let th = thresholds.of(m.type_.as_str());

        // 软级预演：本条若衰减，confidence 落点是多少（地板钳制；已地板 →
        // None 即短路）。只算不写——硬级判据要取 ×0.9 后的值，而幂等判重
        // 必须发生在任何写之前。
        let soft_eligible = th.soft_days > 0 && days > th.soft_days as f64;
        let target = if soft_eligible && m.confidence > CONFIDENCE_FLOOR {
            Some((m.confidence * DECAY_FACTOR).max(CONFIDENCE_FLOOR))
        } else {
            None
        };

        // 硬级候选（spec §12.3-1：confidence < 0.2 且未访问 > hard_days；
        // 判据取软级先行后的落点值 = 预演值）
        let post_confidence = target.unwrap_or(m.confidence);
        let hard_candidate = th.hard_days > 0
            && days > th.hard_days as f64
            && post_confidence < HARD_CONFIDENCE_THRESHOLD;

        // 幂等前半（前缀判重）：版本链已有 decay candidate: 落款 =
        // 曾硬提议且被人工否决（翻回 active）→ 整条跳过——不重提、不再
        // 软降（人工已裁决"保留"，不再逐年压低其 confidence）、不进任何
        // 计数。另一半幂等由状态过滤承担：conflict 置位后自动退出 active
        // 窗口。人工把 confidence 调回 ≥0.2 后硬级判据自然不再命中，软级
        // 随之恢复（无需另设解锁水位）。
        if hard_candidate && already_proposed(&lt, &m.id).await? {
            tracing::warn!(memory_id = %m.id,
                "dream decay: decay candidate already proposed and human-rejected; skip");
            continue;
        }

        // 软级落点：直写（不进版本链、不刷 modified_at、无索引
        // 同步：confidence 不在 tantivy schema）
        match target {
            Some(v) => {
                lt.store.adjust_confidence(&m.id, v).await?;
                tracing::debug!(memory_id = %m.id, from = m.confidence, to = v,
                    "dream decay: soft confidence decay");
                report.soft_decayed += 1;
                soft_ids.push(m.id.clone());
            }
            // 地板短路：已地板不再降，仅计数（稳态轮不因此落事件）
            None if soft_eligible => report.skipped_floor += 1,
            None => {}
        }

        // 硬级落点：门面 set_status（含索引同步；旧行快照进版本链）。
        // 缺省 Conflict 进 /review 冲突段终审（dream 绝不自动归档）；
        // auto_invalidate（M101 A5-1）直通 Archived——reason 落款前缀
        // 不变（否决抑制判定扫版本链前缀，与终态无关），conflict 即时
        // 对检索不可见的性质 Archived 同样具备。
        if hard_candidate {
            let reason = format!(
                "{DECAY_REASON_PREFIX}{}d unaccessed, confidence <0.2",
                days.floor() as u64
            );
            let target = if auto_invalidate {
                MemoryStatus::Archived
            } else {
                MemoryStatus::Conflict
            };
            lt.set_status(&m.id, target, "dream", &reason).await?;
            tracing::debug!(memory_id = %m.id, days = days.floor() as u64,
                auto = auto_invalidate,
                "dream decay: hard proposal ({})",
                if auto_invalidate { "auto-archived" } else { "flagged for review" });
            report.hard_proposed += 1;
            hard_ids.push(m.id.clone());
        }
    }

    // 水位推进：批满 → 游标推到本批末条 id；批不满
    // （窗口扫尽）→ 回卷到头（空串），下轮从头开新纪元。值有变化才写
    // （稳态空窗不产生每 tick 写 churn）。中途任何写失败已提前 bail——
    // 游标停在批前，下轮重扫同批（重试语义与 encode 水位一致）。
    let new_cursor = if window.len() < DECAY_BATCH as usize {
        ""
    } else {
        window.last().expect("批满必非空").id.as_str()
    };
    if new_cursor != after.unwrap_or("") {
        lt.store
            .set_dream_state(DECAY_CURSOR_KEY, new_cursor)
            .await?;
    }

    // 事件仅在有实际动作时落（地板短路纯计数不构成动作——常驻窗口的
    // 地板条不得让每 tick 落事件，稳态安静教义）
    if report.soft_decayed > 0 || report.hard_proposed > 0 {
        let payload = decay_payload(&report, &soft_ids, &hard_ids);
        lt.append_event(NewEvent {
            kind: crate::EVENT_DREAM_DECAY.into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    }
    Ok(report)
}

/// dream.decay 事件 payload 组装（审计明细）：报告三计数恒在
/// （wire 口径的计数键不动）；soft/hard 的 memory_id 明细列表**常态
/// 附带**（撤除"仅溢出时附"门——accept-m7 段 2 原"恰三键"
/// 断言属验收惯例冻结件，已授权透明修订）：各截断保序前
/// [`DECAY_DETAIL_CAP`] 条，真溢出时另附 `_omitted` 溢出计数键
/// （无溢出不附）。`/api/stats` dream 段对 payload 原样透传。
fn decay_payload(
    report: &DecayReport,
    soft_ids: &[String],
    hard_ids: &[String],
) -> serde_json::Value {
    /// 明细侧视图：前 [`DECAY_DETAIL_CAP`] 条 + 溢出计数。
    fn detail_of(ids: &[String]) -> (Vec<&str>, usize) {
        (
            ids.iter()
                .take(DECAY_DETAIL_CAP)
                .map(String::as_str)
                .collect(),
            ids.len().saturating_sub(DECAY_DETAIL_CAP),
        )
    }
    let mut payload = serde_json::json!({
        "soft_decayed": report.soft_decayed,
        "hard_proposed": report.hard_proposed,
        "skipped_floor": report.skipped_floor,
    });
    let obj = payload.as_object_mut().expect("json! 恒产对象");
    for (ids, list_key, omitted_key) in [
        (soft_ids, "soft_decayed_ids", "soft_decayed_ids_omitted"),
        (hard_ids, "hard_proposed_ids", "hard_proposed_ids_omitted"),
    ] {
        // 常态附带：列表键恒在（空侧为 []，形状对消费方稳定）；
        // `_omitted` 溢出计数仅真溢出时标注
        let (listed, omitted) = detail_of(ids);
        obj.insert(list_key.into(), serde_json::json!(listed));
        if omitted > 0 {
            obj.insert(omitted_key.into(), serde_json::json!(omitted));
        }
    }
    payload
}

/// 距上次访问的天数（小数）：`last_accessed_at` 为 NULL 回落 `created_at`；
/// 不可解析 → None（调用方跳过——store 全路径生成的 RFC3339 定长串恒可
/// 解析，纯防御）。
fn unaccessed_days(m: &Memory, now: chrono::DateTime<chrono::Utc>) -> Option<f64> {
    let ts = m.last_accessed_at.as_deref().unwrap_or(&m.created_at);
    let t = chrono::DateTime::parse_from_rfc3339(ts).ok()?;
    Some((now - t.with_timezone(&chrono::Utc)).num_milliseconds() as f64 / 86_400_000.0)
}

/// 版本链中已有 `decay candidate:` 落款 = 该记忆曾硬提议且被人工否决。
async fn already_proposed(lt: &Lingtai, id: &str) -> anyhow::Result<bool> {
    Ok(lt
        .versions_of(id)
        .await?
        .iter()
        .any(|(_, _, reason, _, _)| {
            reason
                .as_deref()
                .is_some_and(|r| r.starts_with(DECAY_REASON_PREFIX))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_types::model::MemoryType;

    fn mem(id: &str, created_at: &str, last_accessed_at: Option<&str>) -> Memory {
        Memory {
            id: id.into(),
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("t".into()),
            body: "正文".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: created_at.into(),
            modified_at: created_at.into(),
            last_accessed_at: last_accessed_at.map(Into::into),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    #[test]
    fn unaccessed_days_prefers_last_accessed_and_falls_back_to_created() {
        let now = chrono::Utc::now();
        // fixture 从 now 相对计算（now-7d）：硬编码日历日会让 <1.0 天容差
        // 断言随时间腐烂（M10-B 必修教训）
        let week_ago = {
            let t = now - chrono::TimeDelta::days(7);
            t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        // last_accessed 优先：created 更老也不影响判龄
        let m = mem("01a", "2000-01-01T00:00:00.000000000Z", Some(&week_ago));
        let days = unaccessed_days(&m, now).unwrap();
        assert!((days - 7.0).abs() < 1.0, "判龄取 last_accessed：{days}");
        // NULL 回落 created_at
        let m = mem("01b", &week_ago, None);
        let days = unaccessed_days(&m, now).unwrap();
        assert!((days - 7.0).abs() < 1.0, "NULL 回落 created_at：{days}");
        // 不可解析 → None（防御路径）
        assert!(unaccessed_days(&mem("01c", "not-a-ts", None), now).is_none());
    }

    #[test]
    fn decay_constants_locked() {
        // spec §12.3-1 逐字常量抽样锁定 + R-M8-4 水位口径
        assert_eq!(DECAY_REASON_PREFIX, "decay candidate: ");
        assert_eq!(DECAY_CURSOR_KEY, "decay_cursor");
        assert_eq!(DECAY_BATCH, 500);
        assert!((DECAY_FACTOR - 0.9).abs() < f64::EPSILON);
        assert!((CONFIDENCE_FLOOR - 0.1).abs() < f64::EPSILON);
        assert!((HARD_CONFIDENCE_THRESHOLD - 0.2).abs() < f64::EPSILON);
        assert_eq!(DECAY_DETAIL_CAP, 100, "R-M10-4：明细截断 100 条");
    }

    /// payload 组装（M10-B 审计明细，R-M10-5 常态附带）：常规轮次即五键
    /// ——三计数 + 两侧明细列表（保序全录，空侧为 []）；仅真溢出时另附
    /// [`DECAY_DETAIL_CAP`] 截断 + `_omitted` 溢出计数（两侧独立）。
    #[test]
    fn decay_payload_detail_keys_always_attached_and_truncated_on_overflow() {
        let report = DecayReport {
            soft_decayed: 2,
            hard_proposed: 1,
            skipped_floor: 3,
        };
        // 常规轮次（两侧均未超上限）：明细列表常态附带（R-M10-5——不再
        // 仅溢出时附），无溢出不附 _omitted
        let p = decay_payload(
            &report,
            &["01a".to_string(), "01b".to_string()],
            &["01c".to_string()],
        );
        assert_eq!(
            p,
            serde_json::json!({
                "soft_decayed": 2,
                "hard_proposed": 1,
                "skipped_floor": 3,
                "soft_decayed_ids": ["01a", "01b"],
                "hard_proposed_ids": ["01c"],
            }),
            "常规轮次 payload = 三计数 + 两侧明细常态附带（R-M10-5）"
        );

        // 截断：soft 侧 120 条 → 列表恰 100 条（保序）+ 溢出 20；
        // hard 侧空 → 空列表照附（形状稳定），无溢出不标注（两侧独立）
        let many: Vec<String> = (0..120).map(|i| format!("id{i:03}")).collect();
        let p = decay_payload(&DecayReport::default(), &many, &[]);
        let listed = p["soft_decayed_ids"].as_array().unwrap();
        assert_eq!(listed.len(), DECAY_DETAIL_CAP);
        assert_eq!(listed[0], "id000");
        assert_eq!(listed[99], "id099");
        assert_eq!(p["soft_decayed_ids_omitted"], 20);
        assert_eq!(
            p["hard_proposed_ids"],
            serde_json::json!([]),
            "空侧列表常态附带（[]）"
        );
        assert!(p.get("hard_proposed_ids_omitted").is_none(), "无溢出不标注");
        // 恰好等于上限（100 条全录无溢出）也不附 _omitted——仅真溢出时携带
        let exact: Vec<String> = (0..100).map(|i| format!("id{i:03}")).collect();
        let p = decay_payload(&report, &exact, &[]);
        assert_eq!(
            p["soft_decayed_ids"].as_array().unwrap().len(),
            DECAY_DETAIL_CAP,
            "恰等上限全录"
        );
        assert!(
            p.get("soft_decayed_ids_omitted").is_none(),
            "恰等上限无溢出不标注"
        );
    }
}
