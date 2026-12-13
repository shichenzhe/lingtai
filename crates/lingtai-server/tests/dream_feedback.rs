//! 反馈隔离级（dream feedback pass）集成测试：真 store + 事件流 +
//! conflicts 入队 + 游标滞回。纯函数判据见 lingtai-dream/src/feedback.rs。

use std::sync::Arc;

use lingtai_dream::feedback::{FEEDBACK_CURSOR_KEY, FeedbackCfg, feedback_pass};
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

fn cfg(floor: u32, actors: u32, window: u64) -> FeedbackCfg {
    FeedbackCfg {
        rejected_floor: floor,
        actors_floor: actors,
        window_days: window,
        default_user: "default".into(),
        auto_invalidate: false,
    }
}

async fn active_mem(lt: &Lingtai, body: &str, status: MemoryStatus) -> String {
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: body.into(),
            confidence: 0.9,
            status,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        })
        .await
        .unwrap();
    m.id
}

async fn rejected(lt: &Lingtai, id: &str, actor: &str) {
    lt.feedback(id, "rejected", Some("查询上下文样本"), None, None, actor)
        .await
        .unwrap();
}

/// 主臂：双 actor 达阈 → 置 conflict + conflicts 行 + opened 事件带
/// trigger=feedback + dream.feedback 报告 + 游标推进。
#[tokio::test]
async fn feedback_pass_quarantines_on_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let id = active_mem(
        &lt,
        "双 actor 负反馈达阈待隔离的记忆正文样本",
        MemoryStatus::Active,
    )
    .await;
    rejected(&lt, &id, "human:alice").await;
    rejected(&lt, &id, "human:bob").await;

    let report = feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();
    assert_eq!(report.quarantined, 1, "达阈恰隔离一条");
    assert_eq!(report.scanned, 2, "两条 rejected 计入扫描");

    // 行已置 conflict（检索即隐）
    let m = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(m.status, MemoryStatus::Conflict);

    // conflicts 入队：kind 复用 audit_unverifiable、owner 从 scope 反解
    let rows = lt
        .store
        .list_conflicts(
            Some("hjx"),
            &[lingtai_types::model::ConflictStatus::Open],
            10,
            0,
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "人审队列恰一行");
    assert_eq!(rows[0].left_id, id);
    assert_eq!(rows[0].right_id, None, "单侧形态");
    assert_eq!(
        rows[0].kind,
        lingtai_types::model::ConflictKind::AuditUnverifiable
    );
    assert!(
        rows[0]
            .evidence
            .as_deref()
            .unwrap()
            .contains("2 distinct actors")
    );

    // conflicts.opened 事件带 trigger=feedback（来源判别 additive 键）
    let opened = lt
        .store
        .list_events_by_kind("conflicts.opened", 10)
        .await
        .unwrap();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].payload["trigger"], "feedback");
    assert_eq!(opened[0].payload["left"], id);

    // 报告事件（有动作才落）
    let rpt = lt
        .store
        .list_events_by_kind(lingtai_dream::EVENT_DREAM_FEEDBACK, 10)
        .await
        .unwrap();
    assert_eq!(rpt.len(), 1);
    assert_eq!(rpt[0].payload["quarantined"], 1);

    // 游标已推进（非空）
    let cursor = lt.store.get_dream_state(FEEDBACK_CURSOR_KEY).await.unwrap();
    assert!(cursor.is_some() && !cursor.unwrap().is_empty());
}

/// 调度器轮内（run 上下文在位）：本 pass 的事件与同轮其它 pass 同口径
/// 自动附 `run_id`（`/api/dream/runs` 按 run_id 聚合，漏附的行被省略）；
/// 轮外直跑（上下文已清）不带。
#[tokio::test]
async fn feedback_pass_events_carry_run_id_within_round() {
    const RUN: &str = "01jqround000000000000000000";
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());

    let in_round = active_mem(
        &lt,
        "轮内隔离的事件须归入本轮 run 的记忆正文样本",
        MemoryStatus::Active,
    )
    .await;
    rejected(&lt, &in_round, "human:alice").await;
    rejected(&lt, &in_round, "human:bob").await;
    lt.set_dream_run_context(RUN);
    let report = feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();
    lt.clear_dream_run_context();
    assert_eq!(report.quarantined, 1);

    let opened = lt
        .store
        .list_events_by_kind("conflicts.opened", 10)
        .await
        .unwrap();
    assert_eq!(
        opened[0].payload["run_id"], RUN,
        "conflicts.opened 须带本轮 run_id"
    );
    let rpt = lt
        .store
        .list_events_by_kind(lingtai_dream::EVENT_DREAM_FEEDBACK, 10)
        .await
        .unwrap();
    assert_eq!(
        rpt[0].payload["run_id"], RUN,
        "dream.feedback 须带本轮 run_id"
    );

    // 对照：上下文已清（调度器轮外直跑）落的事件不带 run_id
    let outside = active_mem(
        &lt,
        "轮外直跑隔离的事件不归属任何 run 的记忆正文样本",
        MemoryStatus::Active,
    )
    .await;
    rejected(&lt, &outside, "human:alice").await;
    rejected(&lt, &outside, "human:bob").await;
    feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();
    let opened = lt
        .store
        .list_events_by_kind("conflicts.opened", 10)
        .await
        .unwrap();
    let mine = opened
        .iter()
        .find(|e| e.payload["left"] == outside)
        .expect("轮外隔离行在场");
    assert!(mine.payload.get("run_id").is_none(), "轮外事件不带 run_id");
}

/// 整级关臂：floor=0 → 无隔离无事件无游标（缺省零漂移）。
#[tokio::test]
async fn feedback_pass_disabled_zero_floor_zero_drift() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let id = active_mem(
        &lt,
        "整级关闭零漂移对照的记忆正文样本",
        MemoryStatus::Active,
    )
    .await;
    rejected(&lt, &id, "human:alice").await;
    rejected(&lt, &id, "human:bob").await;

    let report = feedback_pass(Arc::clone(&lt), &cfg(0, 2, 7)).await.unwrap();
    assert_eq!(report.quarantined, 0);
    assert_eq!(report.scanned, 0, "关级不消费事件");
    let m = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(m.status, MemoryStatus::Active, "行不动");
    let cursor = lt.store.get_dream_state(FEEDBACK_CURSOR_KEY).await.unwrap();
    assert!(cursor.is_none(), "游标不动");
    let rows = lt
        .store
        .list_conflicts(None, &[lingtai_types::model::ConflictStatus::Open], 10, 0)
        .await
        .unwrap();
    assert!(rows.is_empty());
}

/// 反围剿臂：单 actor 多条 rejected 不隔离。
#[tokio::test]
async fn feedback_pass_single_actor_insufficient() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let id = active_mem(&lt, "单 actor 围剿防御的记忆正文样本", MemoryStatus::Active).await;
    rejected(&lt, &id, "human:solo").await;
    rejected(&lt, &id, "human:solo").await;
    rejected(&lt, &id, "human:solo").await;

    let report = feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();
    assert_eq!(report.quarantined, 0, "去重后 1 actor < 2 阈");
    assert_eq!(report.scanned, 3, "信号照计扫描（聚合去重）");
    let m = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(m.status, MemoryStatus::Active);
}

/// 非 Active 不动臂：pending 行本就待审，不隔离。
#[tokio::test]
async fn feedback_pass_skips_pending_rows() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let id = active_mem(&lt, "待审行不参与隔离的记忆正文样本", MemoryStatus::Pending).await;
    rejected(&lt, &id, "human:alice").await;
    rejected(&lt, &id, "human:bob").await;

    let report = feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();
    assert_eq!(report.quarantined, 0, "pending 行不动（状态过滤幂等）");
    let m = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(m.status, MemoryStatus::Pending);
}

/// 滞回臂：第一轮隔离 → 人工 resolve 恢复（set_status 翻回 active）→
/// 第二轮无新信号不重复隔离（旧信号已被游标消费）。
#[tokio::test]
async fn feedback_pass_cursor_hysteresis_no_requarantine() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let id = active_mem(&lt, "滞回防拉锯验证的记忆正文样本", MemoryStatus::Active).await;
    rejected(&lt, &id, "human:alice").await;
    rejected(&lt, &id, "human:bob").await;
    feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();

    // 人工裁决 dismiss 语义：conflict 行 + 记忆翻回 active
    lt.set_status(
        &id,
        MemoryStatus::Active,
        "human:hjx",
        "人工恢复（dismiss）",
    )
    .await
    .unwrap();

    let report2 = feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();
    assert_eq!(report2.quarantined, 0, "无新信号不重复隔离");
    assert_eq!(report2.scanned, 0, "游标已消费旧信号");
    let m = lt.get(&id).await.unwrap().unwrap();
    assert_eq!(m.status, MemoryStatus::Active, "恢复态保持");
}

/// adopted 信号不计臂：正反馈不参与隔离判据。
#[tokio::test]
async fn feedback_pass_adopted_signals_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open_with_dims(dir.path(), 2).unwrap());
    let id = active_mem(
        &lt,
        "正反馈不参与隔离判据的记忆正文样本",
        MemoryStatus::Active,
    )
    .await;
    lt.feedback(&id, "adopted", Some("q"), None, None, "human:alice")
        .await
        .unwrap();
    rejected(&lt, &id, "human:bob").await;

    let report = feedback_pass(Arc::clone(&lt), &cfg(2, 2, 7)).await.unwrap();
    assert_eq!(report.quarantined, 0, "adopted 不计");
    assert_eq!(report.scanned, 1, "仅 rejected 计扫描");
}
