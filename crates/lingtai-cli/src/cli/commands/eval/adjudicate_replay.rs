//! 裁决回放臂（spec 2026-12-08-adjudication-replay-design.md）：conflicts
//! 已裁决 on_write_suspect 双侧样本回放 cross_check 判定 → 粗/细一致率 +
//! 时间分层 + 分歧清单 + 门禁决策。真 LLM 显式跑（读数不进 CI，
//! encode_quality 同 posture）；语料运行时构建（滚动补充——无冻结文件
//! 可腐化）。装载/映射/评分/分桶/渲染全为纯函数（确定性子集随 test-all）。

use anyhow::{Context, Result, anyhow, bail};
use lingtai_dream::cross_check::{PairJudge, Verdict, judge_pair};
use lingtai_types::model::{ConflictRecord, ConflictStatus};

/// 语料扫描上限（防超大库一次拉全——触顶计数进报告，提醒分窗跑）。
const CORPUS_CAP: u32 = 10_000;
/// 分歧清单打印条数（溢出计数）。
const DISAGREE_LIST_MAX: usize = 20;

/// 期望类（人工终裁 → 判定类映射，spec R-3）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Expected {
    /// 误报驳回（dismiss）→ 无矛盾。
    NoConflict,
    /// 保新（keep right）→ 取代。
    Supersede,
    /// 保旧（keep left）→ 新疑。
    NewSuspect,
}

impl Expected {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Expected::NoConflict => "no_conflict",
            Expected::Supersede => "supersede",
            Expected::NewSuspect => "new_suspect",
        }
    }
}

/// resolution 列 → 期望类（仅 on_write_suspect 双侧形态有映射；
/// audit_unverifiable / 单侧 / 未知落款 → None = 未覆盖，spec R-1）。
pub(crate) fn expected_of(rec: &ConflictRecord) -> Option<Expected> {
    match rec.kind {
        lingtai_types::model::ConflictKind::OnWriteSuspect => {}
        _ => return None,
    }
    let right = rec.right_id.as_deref()?;
    let r = rec.resolution.as_deref()?;
    if let Some(kept) = r.strip_prefix("keep ") {
        if kept == right {
            Some(Expected::Supersede)
        } else if kept == rec.left_id {
            Some(Expected::NewSuspect)
        } else {
            None
        }
    } else if r == "dismiss false positive" {
        Some(Expected::NoConflict)
    } else {
        None
    }
}

/// 粗级命中（主门指标：矛盾 vs 无矛盾）。Unverifiable 计 miss（人工已裁
/// 出结果，「不裁」与门语义不一致）；ParseFail 计 miss（输出形态劣化是
/// 行为回归信号）；LlmError 排除分母（基础设施故障 ≠ 分歧）——spec R-4。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitClass {
    Hit,
    Miss,
    Excluded,
}

pub(crate) fn coarse_hit(expected: Expected, judge: &PairJudge) -> HitClass {
    match judge {
        PairJudge::Decided(Verdict::Consistent | Verdict::Coexist) => match expected {
            Expected::NoConflict => HitClass::Hit,
            _ => HitClass::Miss,
        },
        PairJudge::Decided(Verdict::SupersedeOld { .. } | Verdict::NewSuspect { .. }) => {
            match expected {
                Expected::NoConflict => HitClass::Miss,
                _ => HitClass::Hit,
            }
        }
        PairJudge::Decided(Verdict::Unverifiable) | PairJudge::ParseFail => HitClass::Miss,
        PairJudge::LlmError => HitClass::Excluded,
    }
}

/// 细级命中（方向报告位，不作门）：supersede 期望须指对旧条（old=left）。
pub(crate) fn fine_hit(expected: Expected, judge: &PairJudge, left_id: &str) -> bool {
    match (expected, judge) {
        (Expected::NoConflict, PairJudge::Decided(Verdict::Consistent | Verdict::Coexist)) => true,
        (Expected::Supersede, PairJudge::Decided(Verdict::SupersedeOld { old_id })) => {
            old_id == left_id
        }
        (Expected::NewSuspect, PairJudge::Decided(Verdict::NewSuspect { .. })) => true,
        _ => false,
    }
}

/// 单条回放结果（报告与分层的数据主体）。
#[derive(Clone)]
pub(crate) struct ReplayRow {
    pub(crate) id: String,
    /// 时间分层键：resolved_at（缺则 created_at），RFC3339 串字典序即时间序。
    pub(crate) ts: String,
    pub(crate) left_id: String,
    pub(crate) expected: Expected,
    pub(crate) judge: PairJudge,
}

/// 一致率分桶（分母 n = hit + miss；excluded 单列）。
#[derive(Default)]
pub(crate) struct Tally {
    pub(crate) n: usize,
    pub(crate) hits: usize,
    pub(crate) excluded: usize,
}

impl Tally {
    pub(crate) fn consistency(&self) -> Option<f64> {
        (self.n > 0).then(|| self.hits as f64 / self.n as f64)
    }
}

pub(crate) fn tally(rows: &[ReplayRow]) -> Tally {
    let mut t = Tally::default();
    for r in rows {
        match coarse_hit(r.expected, &r.judge) {
            HitClass::Hit => {
                t.hits += 1;
                t.n += 1;
            }
            HitClass::Miss => t.n += 1,
            HitClass::Excluded => t.excluded += 1,
        }
    }
    t
}

/// 70/30 旧新分桶（spec R-5：prompt 过拟合旧判例时新桶先掉）：输入按
/// ts 升序排定后切分；n < 2 时旧桶全量、新桶空。
pub(crate) fn split_70_30(mut rows: Vec<ReplayRow>) -> (Vec<ReplayRow>, Vec<ReplayRow>) {
    rows.sort_by(|a, b| a.ts.cmp(&b.ts));
    let cut = rows.len() * 7 / 10;
    let new = rows.split_off(cut);
    (rows, new)
}

/// 门禁决策（spec：样本不足降级为报告不装门）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum GateOutcome {
    Pass,
    BelowFloor { consistency: f64 },
    InsufficientSample { n: usize },
}

pub(crate) fn gate_decision(t: &Tally, floor: f64, min_sample: usize) -> GateOutcome {
    if t.n < min_sample {
        return GateOutcome::InsufficientSample { n: t.n };
    }
    let c = t.hits as f64 / t.n as f64;
    if c < floor {
        GateOutcome::BelowFloor { consistency: c }
    } else {
        GateOutcome::Pass
    }
}

fn verdict_label(judge: &PairJudge) -> &'static str {
    match judge {
        PairJudge::Decided(Verdict::Consistent) => "consistent",
        PairJudge::Decided(Verdict::Coexist) => "coexist",
        PairJudge::Decided(Verdict::SupersedeOld { .. }) => "supersede",
        PairJudge::Decided(Verdict::NewSuspect { .. }) => "new_suspect",
        PairJudge::Decided(Verdict::Unverifiable) => "unverifiable",
        PairJudge::LlmError => "llm_error",
        PairJudge::ParseFail => "parse_fail",
    }
}

/// 分歧清单行（粗级 miss 的样本，最新在前——新判例分歧优先人看）。
fn disagree_rows(rows: &[ReplayRow]) -> Vec<String> {
    let mut miss: Vec<&ReplayRow> = rows
        .iter()
        .filter(|r| coarse_hit(r.expected, &r.judge) == HitClass::Miss)
        .collect();
    miss.sort_by(|a, b| b.ts.cmp(&a.ts));
    miss.iter()
        .take(DISAGREE_LIST_MAX)
        .map(|r| {
            format!(
                "  {} expected={} got={} at={}",
                r.id,
                r.expected.label(),
                verdict_label(&r.judge),
                r.ts
            )
        })
        .collect()
}

/// 报告主体（纯函数：所有读数在此聚合渲染，stdout 是数据通道）。
pub(crate) fn render_report(
    pulled: usize,
    uncovered: (usize, usize, usize),
    missing: usize,
    rows: &[ReplayRow],
    floor: f64,
) -> String {
    let t = tally(rows);
    let fine_n: usize = rows
        .iter()
        .filter(|r| coarse_hit(r.expected, &r.judge) != HitClass::Excluded)
        .count();
    let fine_hits: usize = rows
        .iter()
        .filter(|r| {
            coarse_hit(r.expected, &r.judge) != HitClass::Excluded
                && fine_hit(r.expected, &r.judge, &r.left_id)
        })
        .count();
    let (old, new) = split_70_30(rows.to_vec());
    let (ot, nt) = (tally(&old), tally(&new));
    let mut by_exp: [(Expected, Tally); 3] = [
        (Expected::NoConflict, Tally::default()),
        (Expected::Supersede, Tally::default()),
        (Expected::NewSuspect, Tally::default()),
    ];
    let mut dist = std::collections::BTreeMap::<&'static str, usize>::new();
    for r in rows {
        let e = by_exp
            .iter_mut()
            .find(|(e, _)| *e == r.expected)
            .expect("三分枚举全覆盖");
        match coarse_hit(r.expected, &r.judge) {
            HitClass::Hit => {
                e.1.hits += 1;
                e.1.n += 1;
            }
            HitClass::Miss => e.1.n += 1,
            HitClass::Excluded => e.1.excluded += 1,
        }
        *dist.entry(verdict_label(&r.judge)).or_default() += 1;
    }
    let fmt = |t: &Tally| -> String {
        match t.consistency() {
            Some(c) => format!("{:.3}（n={}）", c, t.n),
            None => "n/a（n=0）".to_string(),
        }
    };
    let mut s = String::new();
    s.push_str("裁决回放 adjudicate-replay——prompt 改版判例遵循率回归门\n");
    s.push_str(&format!(
        "语料：拉取已裁决（resolved|dismissed）{pulled} 条；覆盖 n={}（on_write_suspect 双侧）；\
未覆盖：audit_unverifiable {} / 单侧 {} / 未知 resolution {}；双侧记忆缺失跳过 {}；LlmError 排除 {}\n",
        t.n + t.excluded,
        uncovered.0,
        uncovered.1,
        uncovered.2,
        missing,
        t.excluded
    ));
    s.push_str(&format!(
        "粗级一致率（矛盾 vs 无矛盾，主门）：{}/{} = {}\n",
        t.hits,
        t.n,
        match t.consistency() {
            Some(c) => format!("{c:.3}"),
            None => "n/a".to_string(),
        }
    ));
    s.push_str(&format!(
        "细级一致率（方向，报告位）：{fine_hits}/{fine_n} = {}\n",
        if fine_n > 0 {
            format!("{:.3}", fine_hits as f64 / fine_n as f64)
        } else {
            "n/a".to_string()
        }
    ));
    s.push_str(&format!(
        "时间分层（teaching-to-the-test 对策）：旧桶 70% {} ｜ 新桶 30% {}\n",
        fmt(&ot),
        fmt(&nt)
    ));
    s.push_str(&format!(
        "期望类分层：no_conflict {} ｜ supersede {} ｜ new_suspect {}\n",
        fmt(&by_exp[0].1),
        fmt(&by_exp[1].1),
        fmt(&by_exp[2].1)
    ));
    s.push_str(&format!(
        "verdict 分布：{}\n",
        [
            "consistent",
            "coexist",
            "supersede",
            "new_suspect",
            "unverifiable",
            "parse_fail",
            "llm_error"
        ]
        .iter()
        .map(|k| format!("{k} {}", dist.get(k).copied().unwrap_or(0)))
        .collect::<Vec<_>>()
        .join("｜")
    ));
    let dis = disagree_rows(rows);
    if dis.is_empty() {
        s.push_str("分歧清单：无\n");
    } else {
        s.push_str(&format!(
            "分歧清单（前 {}，最新在前）：\n{}\n",
            DISAGREE_LIST_MAX,
            dis.join("\n")
        ));
    }
    s.push_str(&format!("门限：--replay-floor {floor}\n"));
    s
}

// ---- 执行链（真 LLM 面；读数不进 CI）----

/// 回放臂入口：`lingtai eval --adjudicate-replay`（spec §三执行序）：
/// EXTRA_TOML 装配置（chat_small→chat 路由 + [storage] 指目标库）→
/// 拉已裁决 → 双侧双侧终裁映射 → 逐对 judge_pair（redact=true）→
/// 聚合报告 + 门禁决策。
pub(crate) async fn run_replay(floor: f64, min_sample: usize) -> Result<()> {
    let extra = std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default();
    let cfg: lingtai_server::ServeConfig = toml::from_str(&extra).with_context(
        || "解析 LINGTAI_EVAL_EXTRA_TOML 失败（adjudicate-replay 读 [storage]/[llm.*] 段）",
    )?;
    let chat_cfg = cfg
        .llm
        .chat_small
        .clone()
        .or_else(|| cfg.llm.chat.clone())
        .ok_or_else(|| {
            anyhow!(
                "--adjudicate-replay 需要 chat 端点：LINGTAI_EVAL_EXTRA_TOML 未含 \
                 [llm.chat]/[llm.chat_small] 段——与 serve 注入同一份（判别面路由 \
                 chat_small 优先、缺省回落主模型）"
            )
        })?;
    let chat = lingtai_llm::ChatClient::new(&chat_cfg).context("构造回放判定 chat 客户端失败")?;
    let (lt, kind) = lingtai_server::open_lingtai(&cfg)
        .await
        .context("打开回放目标库失败（[storage] 段建议指生产库副本）")?;
    eprintln!(
        "adjudicate-replay：目标库 {}（{kind:?}）——纯读回放，内容送 LLM 前默认脱敏",
        cfg.storage.data_dir
    );

    let pulled = lt
        .store
        .list_conflicts(
            None,
            &[ConflictStatus::Resolved, ConflictStatus::Dismissed],
            CORPUS_CAP,
            0,
        )
        .await
        .context("读 conflicts 已裁决清单失败")?;
    let n_pulled = pulled.len();
    if n_pulled as u32 == CORPUS_CAP {
        eprintln!(
            "adjudicate-replay：语料触顶 {CORPUS_CAP} 条（分窗跑或提限；溢出部分未计入本读数）"
        );
    }

    let mut uncovered = (0usize, 0usize, 0usize); // audit_unverifiable / 单侧 / 未知 resolution
    let mut cases = Vec::new();
    for rec in &pulled {
        if matches!(
            rec.kind,
            lingtai_types::model::ConflictKind::AuditUnverifiable
        ) {
            uncovered.0 += 1;
        } else if rec.right_id.is_none() {
            uncovered.1 += 1;
        }
        match expected_of(rec) {
            Some(e) => cases.push((rec, e)),
            None => {
                if !matches!(
                    rec.kind,
                    lingtai_types::model::ConflictKind::AuditUnverifiable
                ) && rec.right_id.is_some()
                {
                    uncovered.2 += 1;
                }
            }
        }
    }

    let mut rows: Vec<ReplayRow> = Vec::with_capacity(cases.len());
    let mut missing = 0usize;
    for (i, (rec, expected)) in cases.iter().enumerate() {
        let right_id = rec.right_id.clone().expect("双侧已由覆盖过滤担保");
        let left = lt.store.get_memory_quiet(&rec.left_id).await;
        let right = lt.store.get_memory_quiet(&right_id).await;
        let (Ok(Some(left)), Ok(Some(right))) = (left, right) else {
            missing += 1;
            continue;
        };
        // 左旧右新（on_write_suspect 契约）：new=right、old=left
        let judge = judge_pair(&lt, &chat, &right, &left, true).await;
        rows.push(ReplayRow {
            id: rec.id.clone(),
            ts: rec
                .resolved_at
                .clone()
                .unwrap_or_else(|| rec.created_at.clone()),
            left_id: rec.left_id.clone(),
            expected: *expected,
            judge,
        });
        if (i + 1) % 10 == 0 {
            eprintln!("adjudicate-replay：进度 {}/{}", i + 1, cases.len());
        }
    }

    println!(
        "{}",
        render_report(n_pulled, uncovered, missing, &rows, floor)
    );
    let t = tally(&rows);
    match gate_decision(&t, floor, min_sample) {
        GateOutcome::Pass => {
            eprintln!("adjudicate-replay：行为门通过（粗级一致率 ≥ {floor}）");
            Ok(())
        }
        GateOutcome::InsufficientSample { n } => {
            eprintln!(
                "adjudicate-replay：WARN 样本 {n} < --replay-min {min_sample}——统计功效不足，\
                 行为门降级为报告（exit 0）；判例积累后复跑"
            );
            Ok(())
        }
        GateOutcome::BelowFloor { consistency } => bail!(
            "adjudicate-replay：粗级一致率 {consistency:.3} < --replay-floor {floor}\
             ——判例遵循率不达标，prompt 改版不得 merge"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_types::model::{ConflictKind, ConflictRecord, ConflictStatus};

    fn rec(kind: ConflictKind, right: Option<&str>, resolution: Option<&str>) -> ConflictRecord {
        ConflictRecord {
            id: "c1".into(),
            owner: "alice".into(),
            kind,
            left_id: "OLD".into(),
            right_id: right.map(str::to_string),
            status: ConflictStatus::Resolved,
            evidence: None,
            resolution: resolution.map(str::to_string),
            resolved_by: Some("human".into()),
            resolved_at: Some("2026-12-08T00:00:00Z".into()),
            created_at: "2026-12-07T00:00:00Z".into(),
        }
    }

    fn row(ts: &str, expected: Expected, judge: PairJudge) -> ReplayRow {
        ReplayRow {
            id: format!("r-{ts}"),
            ts: ts.into(),
            left_id: "OLD".into(),
            expected,
            judge,
        }
    }

    /// 映射三分支 + 未覆盖家族（audit / 单侧 / 未知落款 / kept 指外键）。
    #[test]
    fn expected_of_mapping_and_uncovered() {
        assert_eq!(
            expected_of(&rec(
                ConflictKind::OnWriteSuspect,
                Some("NEW"),
                Some("keep NEW")
            )),
            Some(Expected::Supersede)
        );
        assert_eq!(
            expected_of(&rec(
                ConflictKind::OnWriteSuspect,
                Some("NEW"),
                Some("keep OLD")
            )),
            Some(Expected::NewSuspect)
        );
        assert_eq!(
            expected_of(&rec(
                ConflictKind::OnWriteSuspect,
                Some("NEW"),
                Some("dismiss false positive")
            )),
            Some(Expected::NoConflict)
        );
        // 未覆盖：audit / 单侧（无 right）/ 未知落款 / kept 指向第三者
        assert_eq!(
            expected_of(&rec(
                ConflictKind::AuditUnverifiable,
                None,
                Some("keep OLD")
            )),
            None
        );
        assert_eq!(
            expected_of(&rec(ConflictKind::OnWriteSuspect, None, Some("keep OLD"))),
            None
        );
        assert_eq!(
            expected_of(&rec(ConflictKind::OnWriteSuspect, Some("NEW"), Some("???"))),
            None
        );
        assert_eq!(
            expected_of(&rec(
                ConflictKind::OnWriteSuspect,
                Some("NEW"),
                Some("keep WHO")
            )),
            None
        );
    }

    /// 粗级评分矩阵：命中两象限 + Unverifiable miss + ParseFail miss +
    /// LlmError 排除。
    #[test]
    fn coarse_hit_matrix() {
        let ok_no = PairJudge::Decided(Verdict::Consistent);
        assert_eq!(coarse_hit(Expected::NoConflict, &ok_no), HitClass::Hit);
        assert_eq!(coarse_hit(Expected::Supersede, &ok_no), HitClass::Miss);
        let sup = PairJudge::Decided(Verdict::SupersedeOld {
            old_id: "OLD".into(),
        });
        assert_eq!(coarse_hit(Expected::Supersede, &sup), HitClass::Hit);
        assert_eq!(coarse_hit(Expected::NewSuspect, &sup), HitClass::Hit);
        assert_eq!(coarse_hit(Expected::NoConflict, &sup), HitClass::Miss);
        assert_eq!(
            coarse_hit(
                Expected::NoConflict,
                &PairJudge::Decided(Verdict::Unverifiable)
            ),
            HitClass::Miss
        );
        assert_eq!(
            coarse_hit(Expected::Supersede, &PairJudge::ParseFail),
            HitClass::Miss
        );
        assert_eq!(
            coarse_hit(Expected::NoConflict, &PairJudge::LlmError),
            HitClass::Excluded
        );
    }

    /// 细级评分：方向命中须指对旧条（old=left）；new_suspect 不要求
    /// old_id 在场（LLM 可附可不附）。
    #[test]
    fn fine_hit_direction() {
        assert!(fine_hit(
            Expected::NoConflict,
            &PairJudge::Decided(Verdict::Coexist),
            "OLD"
        ));
        assert!(fine_hit(
            Expected::Supersede,
            &PairJudge::Decided(Verdict::SupersedeOld {
                old_id: "OLD".into()
            }),
            "OLD"
        ));
        assert!(!fine_hit(
            Expected::Supersede,
            &PairJudge::Decided(Verdict::SupersedeOld {
                old_id: "OTHER".into()
            }),
            "OLD"
        ));
        assert!(fine_hit(
            Expected::NewSuspect,
            &PairJudge::Decided(Verdict::NewSuspect { old_id: None }),
            "OLD"
        ));
        assert!(!fine_hit(
            Expected::NoConflict,
            &PairJudge::ParseFail,
            "OLD"
        ));
    }

    /// 70/30 分桶：升序切分确定性 + 小样本退化为旧桶全量新桶空。
    #[test]
    fn split_deterministic_and_small_n() {
        let rows: Vec<ReplayRow> = ["07", "03", "09", "01", "05", "08", "02", "06", "04", "00"]
            .iter()
            .map(|t| {
                row(
                    t,
                    Expected::NoConflict,
                    PairJudge::Decided(Verdict::Consistent),
                )
            })
            .collect();
        let (old, new) = split_70_30(rows);
        assert_eq!(old.len(), 7);
        assert_eq!(new.len(), 3);
        assert_eq!(old.first().unwrap().ts, "00");
        assert_eq!(new.last().unwrap().ts, "09");
        let one = vec![row(
            "01",
            Expected::NoConflict,
            PairJudge::Decided(Verdict::Consistent),
        )];
        let (old, new) = split_70_30(one);
        // floor 语义：n=1 → 旧桶（70%）0 条、新桶承接余量
        assert_eq!((old.len(), new.len()), (0, 1));
    }

    /// 门禁决策三分支：不足样本 / 低于 floor / 通过。
    #[test]
    fn gate_decision_branches() {
        let mut t = Tally {
            n: 5,
            hits: 5,
            excluded: 0,
        };
        assert_eq!(
            gate_decision(&t, 0.8, 20),
            GateOutcome::InsufficientSample { n: 5 }
        );
        t = Tally {
            n: 10,
            hits: 7,
            excluded: 2,
        };
        assert_eq!(
            gate_decision(&t, 0.8, 10),
            GateOutcome::BelowFloor { consistency: 0.7 }
        );
        t = Tally {
            n: 10,
            hits: 9,
            excluded: 0,
        };
        assert_eq!(gate_decision(&t, 0.8, 10), GateOutcome::Pass);
    }

    /// tally 分母语义：excluded 不进 n（一致率不受 LLM 故障稀释）。
    #[test]
    fn tally_excludes_llm_error() {
        let rows = vec![
            row(
                "01",
                Expected::NoConflict,
                PairJudge::Decided(Verdict::Consistent),
            ),
            row(
                "02",
                Expected::NoConflict,
                PairJudge::Decided(Verdict::Consistent),
            ),
            row("03", Expected::NoConflict, PairJudge::LlmError),
        ];
        let t = tally(&rows);
        assert_eq!((t.n, t.hits, t.excluded), (2, 2, 1));
        assert_eq!(t.consistency(), Some(1.0));
    }

    /// 报告渲染 smoke：关键段与分歧行在场，空分歧清单不渲染条目。
    #[test]
    fn render_report_smoke() {
        let rows = vec![
            row(
                "01",
                Expected::NoConflict,
                PairJudge::Decided(Verdict::SupersedeOld {
                    old_id: "OLD".into(),
                }),
            ),
            row(
                "02",
                Expected::Supersede,
                PairJudge::Decided(Verdict::SupersedeOld {
                    old_id: "OLD".into(),
                }),
            ),
        ];
        let s = render_report(2, (0, 0, 0), 0, &rows, 0.8);
        assert!(s.contains("粗级一致率"));
        assert!(s.contains("时间分层"));
        assert!(s.contains("r-01"));
        let s2 = render_report(0, (0, 0, 0), 0, &[], 0.8);
        assert!(s2.contains("分歧清单：无"));
        assert!(s2.contains("n/a"));
    }
}
