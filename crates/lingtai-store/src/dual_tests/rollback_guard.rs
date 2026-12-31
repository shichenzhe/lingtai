//! 回滚的前置条件与终局守卫的双后端等价用例：已应用的提案行不离开归档态、可选的
//! 「链上最新快照号」前置条件在行锁之后判、视图过期先于终局守卫应答。设计见
//! docs/specs/2026-12-23-rollback-precondition.md §二。

use super::harness::*;
use crate::backend::{EVENT_MEMORIES_ROLLED_BACK, StoreBackend};
use lingtai_types::model::{CoreError, Memory, MemoryStatus, NewMemory};
use lingtai_types::reasons::{
    DEPRECATE_PROPOSAL_APPLY, EDIT_PROPOSAL_APPLY, EDIT_VIA_PATCH, PROPOSAL_ROW_ARCHIVED,
};
use std::sync::Arc;

/// 前置条件判负的文案标记（期望值与实得值另行断言）。
const STALE_MARK: &str = "moved on: latest version is";
/// 终局守卫的文案标记。
const FINAL_MARK: &str = "was already applied";

/// 普通归档行：建行（active）后人工归档——v1 是归档前的 active 行。
async fn archived_row(b: &dyn StoreBackend) -> Memory {
    let mut seed = nm("回滚前置条件的夹具正文：第一版");
    seed.status = MemoryStatus::Active;
    let m = b.add_memory(&seed).await.unwrap();
    b.set_status(
        &m.id,
        MemoryStatus::Archived,
        "human:alice",
        "人工归档",
        None,
    )
    .await
    .unwrap();
    m
}

/// active 的目标行（提案只作用于 active 目标）。
async fn active_target(b: &dyn StoreBackend) -> Memory {
    let mut seed = nm("终局守卫的夹具：目标行的原始正文");
    seed.status = MemoryStatus::Active;
    b.add_memory(&seed).await.unwrap()
}

/// 生成并应用一条 edit 提案，返回（提案行，应用后的目标行）：提案行归档，链上恰一条
/// `proposal applied` 快照（归档前的 pending 行）。
async fn applied_proposal(b: &dyn StoreBackend) -> (Memory, Memory) {
    let t = active_target(b).await;
    let p = b
        .propose_memory_edit(&t.id, &patch_of("终局守卫的夹具：提案要写进目标的正文"))
        .await
        .unwrap();
    let target = b
        .apply_memory_proposal(&p.id, "human:rev", EDIT_PROPOSAL_APPLY, None, None)
        .await
        .unwrap();
    (p, target)
}

/// 改一条归档行的标题（归档态不变——详情页的编辑按钮对归档行也在），落一条归档态
/// 快照；其余字段照旧行。
async fn edit_archived(b: &dyn StoreBackend, row: &Memory, title: &str) -> Memory {
    b.update_memory(
        &row.id,
        &NewMemory {
            type_: row.type_.clone(),
            scope: row.scope.clone(),
            title: Some(title.into()),
            body: row.body.clone(),
            confidence: row.confidence,
            status: MemoryStatus::Archived,
            tags: row.tags.clone(),
            sources: row.sources.clone(),
            expires_at: row.expires_at.clone(),
            trigger_at: row.trigger_at.clone(),
            fired_at: row.fired_at.clone(),
            occurred_at: Some(row.occurred_at.clone()),
            pinned: Some(row.pinned),
        },
        "human:alice",
        EDIT_VIA_PATCH,
    )
    .await
    .unwrap()
}

/// 直插一条带保留 reason 的快照 v2（内容抄 v1）：伪造「已应用」的事实源。写面上没有
/// 这条路（通用状态路径拒绝保留 reason，其余写面的 reason 都是服务端常量），只有
/// 直接改库做得到——守卫因此还要求行带提案指针。
async fn forge_applied_snapshot(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, id: &str) {
    let sql = format!(
        "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at) \
         SELECT memory_id, 2, snapshot, 'probe', '{PROPOSAL_ROW_ARCHIVED}', at \
         FROM memory_versions WHERE memory_id = '{id}' AND version_no = 1"
    );
    match b.as_ref().backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(&sql, []).unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(&sql).execute(&pool).await.unwrap();
            pool.close().await;
        }
        other => panic!("unknown backend {other}"),
    }
}

async fn rolled_back_events(b: &dyn StoreBackend) -> Vec<crate::backend::Event> {
    b.list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10)
        .await
        .unwrap()
}

fn is(e: &anyhow::Error, want: fn(&CoreError) -> bool) -> bool {
    e.downcast_ref::<CoreError>().is_some_and(want)
}

/// 已应用的提案行回不到非归档态：回滚到应用快照（归档前的 pending 行）→
/// IllegalTransition，行、版本链、事件都不动，目标行不动；应用之后的编辑落下的归档态
/// 快照照常可回退。
#[tokio::test]
async fn an_applied_proposal_cannot_leave_the_archived_state_by_rollback() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let (p, target) = applied_proposal(b.as_ref()).await;
        let row = b.get_memory_quiet(&p.id).await.unwrap();
        assert_eq!(
            row.as_ref().unwrap().status,
            MemoryStatus::Archived,
            "[{name}] 夹具：提案行已归档"
        );
        let chain = b.list_versions(&p.id).await.unwrap();
        assert_eq!(
            (chain.len(), chain[0].2.as_deref()),
            (1, Some(PROPOSAL_ROW_ARCHIVED)),
            "[{name}] 夹具：链上恰一条应用快照"
        );

        let err = b
            .rollback_memory(&p.id, 1, "human:bob", None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 回到应用快照应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
            "[{name}] 应是 IllegalTransition：{err:#}"
        );
        assert!(err.to_string().contains(FINAL_MARK), "[{name}] {err:#}");
        assert_eq!(
            b.get_memory_quiet(&p.id).await.unwrap(),
            row,
            "[{name}] 行不动"
        );
        assert_eq!(
            b.list_versions(&p.id).await.unwrap().len(),
            1,
            "[{name}] 版本链不动"
        );
        assert!(
            rolled_back_events(b.as_ref()).await.is_empty(),
            "[{name}] 不落事件"
        );

        // 应用之后这条归档行被编辑一次（归档态快照 v2）——归档态的回退照常
        let row = row.unwrap();
        edit_archived(b.as_ref(), &row, "应用后改的标题").await;
        let chain = b.list_versions(&p.id).await.unwrap();
        assert_eq!(
            (chain.len(), chain[1].2.as_deref()),
            (2, Some(EDIT_VIA_PATCH)),
            "[{name}] 夹具：编辑落了一条归档态快照"
        );
        let out = b
            .rollback_memory(&p.id, 2, "human:bob", None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] 归档态的回退照常：{e:#}"));
        assert_eq!(
            out.memory.status,
            MemoryStatus::Archived,
            "[{name}] 归档态的回退照常"
        );
        // 非归档态的那一条仍被拒
        let err = b
            .rollback_memory(&p.id, 1, "human:bob", None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 回到应用快照应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
            "[{name}] 应是 IllegalTransition：{err:#}"
        );
        assert_eq!(
            b.list_versions(&p.id).await.unwrap().len(),
            3,
            "[{name}] 被拒的那次不留快照"
        );
        assert_eq!(
            rolled_back_events(b.as_ref()).await.len(),
            1,
            "[{name}] 只有归档态那次回退落了事件"
        );
        assert_eq!(
            b.get_memory_quiet(&target.id).await.unwrap(),
            Some(target),
            "[{name}] 目标行全程不动"
        );
    }
}

/// deprecate 提案同理：应用后（目标置 conflict）提案行同样回不到非归档态。
#[tokio::test]
async fn an_applied_deprecation_proposal_is_final_too() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_deprecation(&t.id, "终局守卫的夹具：下线提案的理由")
            .await
            .unwrap();
        let target = b
            .apply_memory_proposal(&p.id, "human:rev", DEPRECATE_PROPOSAL_APPLY, None, None)
            .await
            .unwrap();
        assert_eq!(
            target.status,
            MemoryStatus::Conflict,
            "[{name}] 夹具：目标已置 conflict"
        );
        let err = b
            .rollback_memory(&p.id, 1, "human:bob", None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 回到应用快照应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
            "[{name}] 应是 IllegalTransition：{err:#}"
        );
        assert_eq!(
            b.list_versions(&p.id).await.unwrap().len(),
            1,
            "[{name}] 版本链不动"
        );
        assert!(
            rolled_back_events(b.as_ref()).await.is_empty(),
            "[{name}] 不落事件"
        );
    }
}

/// 守卫的三个条件缺一不拦：不带提案指针的行，链上有保留 reason 的快照（直插伪造）
/// 照常回滚；带指针、被驳回未应用的提案行回到待审照常（链上没有应用快照）。
#[tokio::test]
async fn the_final_guard_needs_the_pointer_and_the_applied_snapshot() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 没有指针：回到那条带保留 reason 的快照本身也不拦
        let m = archived_row(b.as_ref()).await;
        forge_applied_snapshot(b, h._dir.path(), &m.id).await;
        let out = b
            .rollback_memory(&m.id, 2, "human:bob", None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] 没有指针的行不因保留 reason 快照被拦：{e:#}"));
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 没有指针的行不因保留 reason 快照被拦"
        );

        // 没有应用快照：被驳回的提案行恢复后重新待审
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_edit(&t.id, &patch_of("终局守卫的夹具：被驳回的提案正文"))
            .await
            .unwrap();
        b.set_status(&p.id, MemoryStatus::Archived, "human:rev", "驳回", None)
            .await
            .unwrap();
        let out = b
            .rollback_memory(&p.id, 1, "human:bob", None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] 未应用的提案行回到待审：{e:#}"));
        assert_eq!(
            out.memory.status,
            MemoryStatus::Pending,
            "[{name}] 未应用的提案行回到待审"
        );
        assert_eq!(out.memory.sources, p.sources, "[{name}] 指针还在");
    }
}

/// 前置条件：期望值 = 拿到行锁之后链上的最新快照号 → 回滚照常；过期 → Stale（文案带
/// 期望值与实得值），行、版本链、事件都不动；不带期望值不比对。
#[tokio::test]
async fn a_stale_latest_version_takes_the_rollback_down() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = archived_row(b.as_ref()).await;
        let edited = edit_archived(b.as_ref(), &m, "归档后改的标题").await;
        let row = b.get_memory_quiet(&m.id).await.unwrap();
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            2,
            "[{name}] 夹具：链上两条"
        );

        // 过期：声明的仍是编辑之前那条链的最新号
        let err = b
            .rollback_memory(&m.id, 1, "human:carol", Some(1))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 过期的期望值应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::Stale(_))),
            "[{name}] 应是 Stale：{err:#}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains(STALE_MARK) && msg.contains("is 2, expected 1"),
            "[{name}] 文案带实得值与期望值：{msg}"
        );
        assert_eq!(
            b.get_memory_quiet(&m.id).await.unwrap(),
            row,
            "[{name}] 行不动"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            2,
            "[{name}] 版本链不动"
        );
        assert!(
            rolled_back_events(b.as_ref()).await.is_empty(),
            "[{name}] 不落事件"
        );

        // 相符
        let out = b
            .rollback_memory(&m.id, 1, "human:carol", Some(2))
            .await
            .unwrap_or_else(|e| panic!("[{name}] 期望值相符则回滚：{e:#}"));
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 期望值相符则回滚"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            3,
            "[{name}] 回滚自己进链"
        );
        assert_eq!(
            rolled_back_events(b.as_ref()).await.len(),
            1,
            "[{name}] 恰落一条"
        );

        // 回滚自己进了链：刚才的期望值现在已经过期
        let err = b
            .rollback_memory(&m.id, 2, "human:carol", Some(2))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 过期的期望值应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::Stale(_))),
            "[{name}] 应是 Stale：{err:#}"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            3,
            "[{name}] 版本链不动"
        );

        // 不带期望值：不比对（v3 = 上一次回滚之前的那一版——归档态、带编辑后的标题）
        let out = b
            .rollback_memory(&m.id, 3, "human:carol", None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] 不带期望值照常回滚：{e:#}"));
        assert_eq!(
            (out.memory.status, out.memory.title.as_deref()),
            (MemoryStatus::Archived, edited.title.as_deref()),
            "[{name}] 不带期望值照常回滚"
        );
    }
}

/// 视图过期且行已应用：先答 Stale（让调用方重读——重读之后页面自己就不出那些入口），
/// 期望值相符才答终局守卫的 IllegalTransition。
#[tokio::test]
async fn a_stale_view_is_answered_before_the_final_guard() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let (p, _) = applied_proposal(b.as_ref()).await;
        let err = b
            .rollback_memory(&p.id, 1, "human:bob", Some(9))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 过期的期望值应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::Stale(_))),
            "[{name}] 视图过期先答 Stale：{err:#}"
        );
        let err = b
            .rollback_memory(&p.id, 1, "human:bob", Some(1))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 回到应用快照应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
            "[{name}] 期望值相符则答终局守卫：{err:#}"
        );
        assert_eq!(
            b.list_versions(&p.id).await.unwrap().len(),
            1,
            "[{name}] 版本链不动"
        );
        assert!(
            rolled_back_events(b.as_ref()).await.is_empty(),
            "[{name}] 不落事件"
        );
    }
}

/// PG 独有：期望值的判定在行锁之后。另一会话扣着行锁、在同一事务里改了行并落了快照
/// （与真实写事务同构：先 `FOR UPDATE` 再写）；带过期期望值的回滚先在行锁上等，放行后
/// 答 Stale，并发写者的改动不被覆盖。SQLite 由单连接互斥保证，交错不成立。
#[tokio::test]
async fn a_latest_version_expectation_is_judged_after_the_row_lock_on_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，行锁之后的判定用例跳过");
        return;
    };
    let m = archived_row(&case.store).await;
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    sqlx::query("SELECT id FROM memories WHERE id = $1 FOR UPDATE")
        .bind(&m.id)
        .fetch_one(&mut *hold)
        .await
        .unwrap();
    sqlx::query("UPDATE memories SET title = '并发写者改的标题' WHERE id = $1")
        .bind(&m.id)
        .execute(&mut *hold)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at) \
         SELECT memory_id, 2, snapshot, 'probe', 'concurrent change', now() \
         FROM memory_versions WHERE memory_id = $1 AND version_no = 1",
    )
    .bind(&m.id)
    .execute(&mut *hold)
    .await
    .unwrap();

    let (id, store) = (m.id.clone(), case.store.clone());
    let mut task =
        tokio::spawn(async move { store.rollback_memory(&id, 1, "human:bob", Some(1)).await });
    // 回滚在行锁上等着：放行之前不返回
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(800), &mut task)
            .await
            .is_err(),
        "回滚应在行锁上等着别的会话放行"
    );
    hold.commit().await.unwrap();

    let err = task
        .await
        .unwrap()
        .err()
        .unwrap_or_else(|| panic!("放行之后应答 Stale：并发写者已让链上最新号变成 2"));
    assert!(
        is(&err, |e| matches!(e, CoreError::Stale(_))),
        "应是 Stale：{err:#}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains(STALE_MARK) && msg.contains("is 2, expected 1"),
        "文案带实得值与期望值：{msg}"
    );
    let after = case.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    assert_eq!(
        after.title.as_deref(),
        Some("并发写者改的标题"),
        "并发写者的改动不被覆盖"
    );
    assert_eq!(after.status, MemoryStatus::Archived, "行仍是归档态");
    assert_eq!(
        case.store.list_versions(&m.id).await.unwrap().len(),
        2,
        "版本链只有并发写者落的那一条"
    );
    assert!(rolled_back_events(&case.store).await.is_empty(), "不落事件");
    raw.close().await;
}
