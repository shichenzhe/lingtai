//! 衰减级（decay_pass，spec §12.3-1，M7）行为测试：纯规则无 LLM——
//! 软降 confidence 数值（0.5→0.45→0.405、地板 0.1 短路）、user/feedback
//! 铁则不动、NULL last_accessed 回落 created_at、硬提议条件与 reason
//! 格式（`decay candidate: <n>d unaccessed, confidence <0.2`）与幂等
//! （conflict 退出窗口 + 前缀判重）、软级关闭/整级关闭、conflict/
//! pending/archived 不参与、检索加权联动（confidence 变小 → 因子变小）。

use std::sync::Arc;

use lingtai_core::Lingtai;
use lingtai_core::model::{Memory, MemoryStatus, MemoryType, NewMemory};
use lingtai_dream::DecayReport;
use lingtai_dream::decay_pass;

/// 回拨一条记忆的时间戳（独立连接直写；WAL 允许与 store 连接并存）：
/// created_at 回拨 `created_days_ago` 天；`accessed_days_ago` 为 None 置
/// NULL（衰减级应回落 created_at），Some(n) 回拨 last_accessed_at。
fn backdate(
    dir: &std::path::Path,
    id: &str,
    created_days_ago: u64,
    accessed_days_ago: Option<u64>,
) {
    let ts = |d: u64| {
        (chrono::Utc::now() - chrono::TimeDelta::days(d as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
    };
    let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
    conn.execute(
        "UPDATE memories SET created_at = ?1, last_accessed_at = ?2 WHERE id = ?3",
        rusqlite::params![ts(created_days_ago), accessed_days_ago.map(ts), id],
    )
    .unwrap();
}

/// 一条 active 记忆（可指定类型与 confidence）。
async fn add_active(lt: &Lingtai, type_: MemoryType, body: &str, confidence: f64) -> Memory {
    lt.add(NewMemory {
        type_,
        scope: "personal:hjx".into(),
        title: Some("衰减标题".into()),
        body: body.into(),
        confidence,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
    })
    .await
    .unwrap()
}

/// 按 id 读回记忆（经 list_memories——get 单条读取会顺带刷新
/// last_accessed_at，污染衰减窗口观察）。
async fn mem_by_id(lt: &Lingtai, id: &str) -> Memory {
    lt.store
        .list_memories(None, None, None, u32::MAX, 0)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.id == id)
        .unwrap()
}

/// 直查 memory_versions（version_no, actor, reason）：置 conflict 时的
/// 快照断言用（同 merge 测试：独立连接只读直查）。
fn versions_of(data_dir: &std::path::Path, memory_id: &str) -> Vec<(i64, String, String)> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT version_no, actor, reason FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )
        .unwrap();
    stmt.query_map([memory_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// 直查 events 表 dream.decay 事件累计条数 / 最近一条 payload。
fn dream_decay_count(data_dir: &std::path::Path) -> i64 {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM events WHERE kind = 'dream.decay'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn dream_decay_payload(data_dir: &std::path::Path) -> Option<serde_json::Value> {
    let conn = rusqlite::Connection::open(data_dir.join("lingtai.db")).unwrap();
    let payload: String = conn
        .query_row(
            "SELECT payload FROM events WHERE kind = 'dream.decay'
             ORDER BY at DESC, id ASC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .ok()?;
    serde_json::from_str(&payload).ok()
}

fn approx(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} vs {b}");
}

/// 软降数值链（spec §12.3-1）：0.5 →×0.9→ 0.45 →×0.9→ 0.405；
/// 已地板（0.1）短路不再降（skipped_floor 计数）；软降是 store 直写
/// （R-M7-1）——不落版本链快照、不刷 modified_at；衰减后的 confidence
/// 联动检索加权（因子变小，M5-T1 公式零改动）。
#[tokio::test]
async fn soft_decay_multiplies_confidence_with_floor_short_circuit() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());

    let m = add_active(&lt, MemoryType::Episodic, "软降数值链正文", 0.5).await;
    let floored = add_active(&lt, MemoryType::Episodic, "已在地板的正文", 0.1).await;
    let sem = add_active(&lt, MemoryType::Semantic, "semantic 同样衰减正文", 0.3).await;
    let proc = add_active(&lt, MemoryType::Procedural, "procedural 同样衰减正文", 0.4).await;
    backdate(dir.path(), &m.id, 100, None);
    backdate(dir.path(), &floored.id, 100, None);
    backdate(dir.path(), &sem.id, 100, None);
    backdate(dir.path(), &proc.id, 100, None);
    let modified_before = mem_by_id(&lt, &m.id).await.modified_at;

    let rep = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(
        rep,
        DecayReport {
            soft_decayed: 3,
            hard_proposed: 0,
            skipped_floor: 1,
        },
        "三型各软降一条、地板一条短路"
    );

    approx(mem_by_id(&lt, &m.id).await.confidence, 0.45);
    approx(mem_by_id(&lt, &sem.id).await.confidence, 0.27);
    approx(mem_by_id(&lt, &proc.id).await.confidence, 0.36);
    approx(mem_by_id(&lt, &floored.id).await.confidence, 0.1);

    // R-M7-1：直写不进版本链；modified_at 不动（不浮回归并/升级窗口）
    assert!(
        versions_of(dir.path(), &m.id).is_empty(),
        "软降不得落版本链快照"
    );
    assert_eq!(
        mem_by_id(&lt, &m.id).await.modified_at,
        modified_before,
        "软降不得刷 modified_at"
    );

    // 第二轮：0.45 → 0.405；地板条持续短路计数（事件因有实际动作照落）
    let rep2 = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(rep2.soft_decayed, 3);
    assert_eq!(rep2.skipped_floor, 1);
    approx(mem_by_id(&lt, &m.id).await.confidence, 0.405);

    // 检索加权联动（M5-T1 公式零改动）：confidence 变小 → 因子变小
    let (w_c, rrf, boost) = (0.2f32, 1.0f32, 0.1f32);
    let before = lingtai_core::vector::weighted_score(rrf, 0.5, boost, w_c);
    let after = lingtai_core::vector::weighted_score(rrf, 0.405, boost, w_c);
    assert!(
        after < before,
        "衰减后 weighted_score 应变小：{after} vs {before}"
    );

    // 事件落库（payload = 报告三字段）
    assert_eq!(dream_decay_count(dir.path()), 2);
    let payload = dream_decay_payload(dir.path()).unwrap();
    assert_eq!(payload["soft_decayed"], 3);
    assert_eq!(payload["hard_proposed"], 0);
    assert_eq!(payload["skipped_floor"], 1);
}

/// 铁则：user/feedback 型永不衰减（spec §12.3-1）——超龄 400 天也原样
/// 不动，全零报告、不落事件。
#[tokio::test]
async fn user_and_feedback_types_never_decay() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let user = add_active(&lt, MemoryType::User, "用户偏好正文", 0.9).await;
    let feedback = add_active(&lt, MemoryType::Feedback, "反馈正文", 0.8).await;
    backdate(dir.path(), &user.id, 400, None);
    backdate(dir.path(), &feedback.id, 400, None);

    let rep = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(rep, DecayReport::default(), "user/feedback 不进窗口");
    approx(mem_by_id(&lt, &user.id).await.confidence, 0.9);
    approx(mem_by_id(&lt, &feedback.id).await.confidence, 0.8);
    assert!(
        versions_of(dir.path(), &user.id).is_empty()
            && versions_of(dir.path(), &feedback.id).is_empty()
    );
    assert_eq!(dream_decay_count(dir.path()), 0, "全零轮不落事件");
}

/// NULL last_accessed 回落 created_at（spec §12.3-1）：从未访问的老记忆
/// 按创建时间判龄；近期访问过的老记忆（created 400d 前、accessed 10d
/// 前）不衰减——"距上次访问"以 last_accessed_at 为准。
#[tokio::test]
async fn null_last_accessed_falls_back_to_created_at() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let never_accessed = add_active(&lt, MemoryType::Episodic, "从未访问的老记忆", 0.5).await;
    let recently_accessed = add_active(&lt, MemoryType::Episodic, "近期访问过的老记忆", 0.5).await;
    backdate(dir.path(), &never_accessed.id, 100, None);
    backdate(dir.path(), &recently_accessed.id, 400, Some(10));

    let rep = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(rep.soft_decayed, 1, "只有从未访问的按 created_at 衰减");
    approx(mem_by_id(&lt, &never_accessed.id).await.confidence, 0.45);
    // 近期访问过（10d < 90d）不衰减，哪怕 created 400d 前
    approx(mem_by_id(&lt, &recently_accessed.id).await.confidence, 0.5);
}

/// 硬提议（spec §12.3-1）：confidence 衰减后 <0.2 且超硬窗口 → 置
/// conflict（reason=`decay candidate: <n>d unaccessed, confidence <0.2`，
/// 门面 set_status 落版本链快照）；幂等两半——conflict 置位后退出 active
/// 窗口不重置，人工否决翻回 active 后版本链前缀判重不重提（R-M7-2，
/// 与 merge candidate 同模式）且整条跳过（confidence 不再衰减）。
#[tokio::test]
async fn hard_proposal_conflict_reason_and_idempotency() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_active(&lt, MemoryType::Episodic, "硬提议正文", 0.15).await;
    backdate(dir.path(), &m.id, 250, None);

    // 软硬同轮串行：0.15×0.9=0.135（soft_decayed）后 <0.2 且 250d>180d
    // → conflict（hard_proposed）
    let rep = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(
        rep,
        DecayReport {
            soft_decayed: 1,
            hard_proposed: 1,
            skipped_floor: 0,
        }
    );
    let after = mem_by_id(&lt, &m.id).await;
    assert_eq!(after.status, MemoryStatus::Conflict);
    approx(after.confidence, 0.135);
    let versions = versions_of(dir.path(), &m.id);
    assert_eq!(versions.len(), 1, "置位落 1 条快照（可回滚）");
    assert_eq!(versions[0].1, "dream");
    assert_eq!(
        versions[0].2, "decay candidate: 250d unaccessed, confidence <0.2",
        "reason = decay candidate: <n>d unaccessed, confidence <0.2"
    );

    // 幂等其一：conflict 置位 → 非 active 退出窗口，重跑全零、不重复置位
    let rep2 = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(rep2, DecayReport::default());
    assert_eq!(versions_of(dir.path(), &m.id).len(), 1);

    // 幂等其二（R-M7-2 前缀判重）：人工否决（误判）翻回 active → 版本链
    // 已有 decay candidate: 落款 → 整条跳过：不重提、也不再软降
    lt.set_status(&m.id, MemoryStatus::Active, "human:hjx", "误判：保留该记忆")
        .await
        .unwrap();
    let conf_at_rejection = mem_by_id(&lt, &m.id).await.confidence;
    let rep3 = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(
        rep3,
        DecayReport::default(),
        "被否决的硬提议候选不得进任何计数"
    );
    // 否决后不再衰减 confidence
    approx(mem_by_id(&lt, &m.id).await.confidence, conf_at_rejection);
    assert_eq!(
        mem_by_id(&lt, &m.id).await.status,
        MemoryStatus::Active,
        "否决后保持 active（dream 绝不自动归档）"
    );
    assert_eq!(versions_of(dir.path(), &m.id).len(), 2, "不得追加快照");
}

/// 地板条跨硬阈：conf=0.1（地板短路）但 <0.2 且超硬窗口 → 照样硬提议
/// （skipped_floor 与 hard_proposed 各计一次——软级地板只挡数值下降，
/// 不挡归档提议）。
#[tokio::test]
async fn floor_sitting_memory_can_still_be_hard_proposed() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_active(&lt, MemoryType::Episodic, "地板硬提议正文", 0.1).await;
    backdate(dir.path(), &m.id, 250, None);

    let rep = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(
        rep,
        DecayReport {
            soft_decayed: 0,
            hard_proposed: 1,
            skipped_floor: 1,
        }
    );
    approx(mem_by_id(&lt, &m.id).await.confidence, 0.1);
    assert_eq!(mem_by_id(&lt, &m.id).await.status, MemoryStatus::Conflict);
}

/// 两级关闭（spec §12.3-1 配置语义）：soft_days=0 → 跳过软级（confidence
/// 原样）但硬级照跑；两参全 0 → 整级关闭（全零报告、不落事件、不动库）。
#[tokio::test]
async fn soft_off_skips_soft_level_and_both_off_skips_pass() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let m = add_active(&lt, MemoryType::Episodic, "软级关闭正文", 0.15).await;
    backdate(dir.path(), &m.id, 250, None);

    // soft_days=0：不软降（0.15 原样），硬级照跑（0.15 < 0.2 且 >180d）
    let rep = decay_pass(Arc::clone(&lt), 0, 180).await.unwrap();
    assert_eq!(
        rep,
        DecayReport {
            soft_decayed: 0,
            hard_proposed: 1,
            skipped_floor: 0,
        }
    );
    approx(mem_by_id(&lt, &m.id).await.confidence, 0.15);
    assert_eq!(
        mem_by_id(&lt, &m.id).await.status,
        MemoryStatus::Conflict,
        "软级关闭不得动数值，硬级照跑"
    );

    // 两参全 0：整级关闭——新库造一条超龄记忆原样不动
    let dir2 = tempfile::tempdir().unwrap();
    let lt2 = Arc::new(Lingtai::open(dir2.path()).unwrap());
    let fresh = add_active(&lt2, MemoryType::Episodic, "整级关闭正文", 0.05).await;
    backdate(dir2.path(), &fresh.id, 400, None);
    let rep2 = decay_pass(Arc::clone(&lt2), 0, 0).await.unwrap();
    assert_eq!(rep2, DecayReport::default(), "两参全 0 → 全零报告");
    approx(mem_by_id(&lt2, &fresh.id).await.confidence, 0.05);
    assert_eq!(
        mem_by_id(&lt2, &fresh.id).await.status,
        MemoryStatus::Active
    );
    assert_eq!(dream_decay_count(dir2.path()), 0, "空转不落事件");
}

/// conflict/pending/archived 不参与（窗口 status='active' 过滤）：超龄
/// 低置信也不动状态、不进任何计数。
#[tokio::test]
async fn non_active_statuses_do_not_participate() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let pending_nm = NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("待审".into()),
        body: "pending 状态的超龄记忆正文".into(),
        confidence: 0.05,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources: vec![],
    };
    let pending = lt.add(pending_nm).await.unwrap();
    let conflict = add_active(&lt, MemoryType::Episodic, "冲突超龄正文", 0.05).await;
    lt.set_status(
        &conflict.id,
        MemoryStatus::Conflict,
        "tester",
        "audit: 测试置冲突",
    )
    .await
    .unwrap();
    let archived = add_active(&lt, MemoryType::Episodic, "归档超龄正文", 0.05).await;
    lt.set_status(
        &archived.id,
        MemoryStatus::Archived,
        "tester",
        "manual: 测试归档",
    )
    .await
    .unwrap();
    backdate(dir.path(), &pending.id, 400, None);
    backdate(dir.path(), &conflict.id, 400, None);
    backdate(dir.path(), &archived.id, 400, None);

    let rep = decay_pass(Arc::clone(&lt), 90, 180).await.unwrap();
    assert_eq!(rep, DecayReport::default(), "非 active 一律不进窗口");
    for m in [&pending, &conflict, &archived] {
        approx(mem_by_id(&lt, &m.id).await.confidence, 0.05);
    }
    assert_eq!(dream_decay_count(dir.path()), 0);
}
