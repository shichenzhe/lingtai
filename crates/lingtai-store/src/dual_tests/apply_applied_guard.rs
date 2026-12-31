//! apply 事务处「已应用」守卫的双后端等价用例：链上有应用快照的 pending 提案行不再被批准
//! （回滚守卫落地前经 REST 回到在途的存量），提案行 / 目标行 / 两条版本链都不动。
//! 设计见 docs/specs/2026-12-23-apply-applied-guard.md §二。
//! 同文件另放批准面的提案内容版本前置条件（`expected_proposal_version`）与 apply 的取锁点用例。

use super::harness::*;
use crate::backend::StoreBackend;
use lingtai_types::model::{CoreError, Memory, MemoryStatus, NewMemory};
use lingtai_types::reasons::{
    DEPRECATE_PROPOSAL_APPLY, EDIT_PROPOSAL_APPLY, PROPOSAL_ROW_ARCHIVED, reserved_reason_msg,
};
use std::sync::Arc;

/// 守卫的文案标记（期望值另行断言）；回滚守卫那条文案的标记——两条不得混用。
const REAPPLY_MARK: &str = "cannot be applied again";
const ROLLBACK_MARK: &str = "cannot be rolled back";
/// 夹具里那次旧版本回滚落在链上的 reason（回滚端点的缺省 reason 形态）。
const REVIVE_REASON: &str = "rollback to version 1";

/// active 的目标行（提案只作用于 active 目标）。
async fn active_target(b: &dyn StoreBackend) -> Memory {
    let mut seed = nm("已应用守卫的夹具：目标行的原始正文");
    seed.status = MemoryStatus::Active;
    b.add_memory(&seed).await.unwrap()
}

/// 读一条快照的原文（两后端只有占位符不同）。
async fn snapshot_text(
    b: &dyn StoreBackend,
    dir: &std::path::Path,
    id: &str,
    version_no: i64,
) -> String {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.query_row(
                "SELECT snapshot FROM memory_versions WHERE memory_id = ?1 AND version_no = ?2",
                rusqlite::params![id, version_no],
                |r| r.get(0),
            )
            .unwrap()
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            let text = sqlx::query_scalar::<_, String>(
                "SELECT snapshot FROM memory_versions WHERE memory_id = $1 AND version_no = $2",
            )
            .bind(id)
            .bind(version_no)
            .fetch_one(&pool)
            .await
            .unwrap();
            pool.close().await;
            text
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 夹具直改库：两后端各执行一条不带回参的 SQL（字面量由调用方拼好）。
async fn exec(b: &dyn StoreBackend, dir: &std::path::Path, sql: &str) {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(sql, []).unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(sql).execute(&pool).await.unwrap();
            pool.close().await;
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 直改库复活一条已应用的提案行（调用前链上恰一条快照），照回滚守卫落地前经 REST 回滚回到
/// 在途的形态：状态列是 pending、指针还在，链上留着应用快照、其后是那次回滚落下的归档态快照。
/// 现在写面上没有这条路（回滚守卫拒、通用状态路径拒 `archived → X`），只有直接改库做得到。
async fn revive(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, id: &str) {
    let mut snap: serde_json::Value =
        serde_json::from_str(&snapshot_text(b.as_ref(), dir, id, 1).await).unwrap();
    snap["status"] = serde_json::json!("archived");
    let snap = serde_json::to_string(&snap).unwrap();
    match b.as_ref().backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at) \
                 SELECT memory_id, 2, ?1, 'human:bob', ?2, at \
                 FROM memory_versions WHERE memory_id = ?3 AND version_no = 1",
                rusqlite::params![snap, REVIVE_REASON, id],
            )
            .unwrap();
            conn.execute(
                "UPDATE memories SET status = 'pending' WHERE id = ?1",
                rusqlite::params![id],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(
                "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at) \
                 SELECT memory_id, 2, $1, 'human:bob', $2, at \
                 FROM memory_versions WHERE memory_id = $3 AND version_no = 1",
            )
            .bind(&snap)
            .bind(REVIVE_REASON)
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("UPDATE memories SET status = 'pending' WHERE id = $1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 断言一条链是复活的已应用提案行的形态：v1 是应用快照（归档前的 pending 行），v2 是那次回滚
/// 落下的归档态快照。
async fn assert_revived_chain(b: &dyn StoreBackend, dir: &std::path::Path, id: &str, name: &str) {
    let chain = b.list_versions(id).await.unwrap();
    assert_eq!(
        (chain.len(), chain[0].2.as_deref(), chain[1].2.as_deref()),
        (2, Some(PROPOSAL_ROW_ARCHIVED), Some(REVIVE_REASON)),
        "[{name}] 夹具：链上是应用快照与其后的回滚快照——应用快照不是最新一条"
    );
    let status_of = |text: String| {
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["status"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        (
            status_of(snapshot_text(b, dir, id, 1).await),
            status_of(snapshot_text(b, dir, id, 2).await),
        ),
        ("pending".to_string(), "archived".to_string()),
        "[{name}] 夹具：应用快照是归档前的待审行，回滚快照是归档态"
    );
}

/// 生成并应用一条 edit 提案，返回（提案行，应用后的目标行）。
async fn applied_edit(b: &dyn StoreBackend) -> (Memory, Memory) {
    let t = active_target(b).await;
    let p = b
        .propose_memory_edit(&t.id, &patch_of("已应用守卫的夹具：提案要写进目标的正文"))
        .await
        .unwrap();
    let target = b
        .apply_memory_proposal(&p.id, "human:rev", EDIT_PROPOSAL_APPLY, None, None)
        .await
        .unwrap();
    (p, target)
}

fn is(e: &anyhow::Error, want: fn(&CoreError) -> bool) -> bool {
    e.downcast_ref::<CoreError>().is_some_and(want)
}

/// 断言是守卫的拒绝：`IllegalTransition`、带新文案的标记、不是回滚守卫那条。
fn rejected(e: anyhow::Error, name: &str) {
    assert!(
        is(&e, |x| matches!(x, CoreError::IllegalTransition(_))),
        "[{name}] 应是 IllegalTransition：{e:#}"
    );
    assert!(
        e.to_string().contains(REAPPLY_MARK),
        "[{name}] 应是已应用守卫的文案：{e:#}"
    );
    assert!(
        !e.to_string().contains(ROLLBACK_MARK),
        "[{name}] 不得答回滚守卫那条文案：{e:#}"
    );
}

/// 复活到在途的 edit 提案再被批准 → IllegalTransition（新文案）：提案行、提案链、目标行、
/// 目标链都不动；带置顶期望键的调用同样被拒。
#[tokio::test]
async fn a_revived_applied_proposal_is_not_applied_again() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let (p, target) = applied_edit(b.as_ref()).await;
        revive(b, h._dir.path(), &p.id).await;
        let row = b.get_memory_quiet(&p.id).await.unwrap();
        assert_eq!(
            row.as_ref().unwrap().status,
            MemoryStatus::Pending,
            "[{name}] 夹具：提案行回到在途"
        );
        assert_revived_chain(b.as_ref(), h._dir.path(), &p.id, name).await;
        let target_chain = b.list_versions(&target.id).await.unwrap().len();

        for expected in [None, Some(false)] {
            let err = b
                .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, expected, None)
                .await
                .err()
                .unwrap_or_else(|| panic!("[{name}] 复活到在途的提案再批准应被拒"));
            rejected(err, name);
        }
        assert_eq!(
            b.get_memory_quiet(&p.id).await.unwrap(),
            row,
            "[{name}] 提案行不动"
        );
        assert_eq!(
            b.list_versions(&p.id).await.unwrap().len(),
            2,
            "[{name}] 提案链不动"
        );
        assert_eq!(
            b.list_versions(&target.id).await.unwrap().len(),
            target_chain,
            "[{name}] 目标链不动"
        );
        assert_eq!(
            b.get_memory_quiet(&target.id).await.unwrap(),
            Some(target),
            "[{name}] 目标行不动"
        );
    }
}

/// deprecate 提案同理：应用后目标已是 conflict，复活的提案行再批准会把目标再写一遍。
#[tokio::test]
async fn a_revived_applied_deprecation_is_not_applied_again() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_deprecation(&t.id, "已应用守卫的夹具：下线提案的理由")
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
        revive(b, h._dir.path(), &p.id).await;
        let row = b.get_memory_quiet(&p.id).await.unwrap();
        assert_revived_chain(b.as_ref(), h._dir.path(), &p.id, name).await;
        let target_chain = b.list_versions(&target.id).await.unwrap().len();

        let err = b
            .apply_memory_proposal(&p.id, "human:bob", DEPRECATE_PROPOSAL_APPLY, None, None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 复活到在途的下线提案再批准应被拒"));
        rejected(err, name);
        assert_eq!(
            b.get_memory_quiet(&p.id).await.unwrap(),
            row,
            "[{name}] 提案行不动"
        );
        assert_eq!(
            b.list_versions(&p.id).await.unwrap().len(),
            2,
            "[{name}] 提案链不动"
        );
        assert_eq!(
            b.list_versions(&target.id).await.unwrap().len(),
            target_chain,
            "[{name}] 目标链不动"
        );
        assert_eq!(
            b.get_memory_quiet(&target.id).await.unwrap(),
            Some(target),
            "[{name}] 目标行不动"
        );
    }
}

/// 链上没有应用快照的 pending 提案照常被批准：驳回后恢复的那一种——链上有归档快照、没有
/// 保留 reason。
#[tokio::test]
async fn a_restored_rejected_proposal_still_applies() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_edit(&t.id, &patch_of("已应用守卫的夹具：驳回后又恢复的提案正文"))
            .await
            .unwrap();
        b.set_status(
            &p.id,
            MemoryStatus::Archived,
            "human:rev",
            "rejected by reviewer",
            None,
        )
        .await
        .unwrap();
        let restored = b
            .rollback_memory(&p.id, 1, "human:bob", None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] 未应用过的提案行可以恢复：{e:#}"));
        assert_eq!(
            restored.memory.status,
            MemoryStatus::Pending,
            "[{name}] 夹具：提案行回到在途"
        );
        let chain = b.list_versions(&p.id).await.unwrap();
        assert_eq!(chain.len(), 2, "[{name}] 夹具：驳回与恢复各落一条快照");
        assert!(
            !chain
                .iter()
                .any(|v| v.2.as_deref() == Some(PROPOSAL_ROW_ARCHIVED)),
            "[{name}] 夹具：链上没有应用快照"
        );

        let target = b
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None, None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] 没应用过的提案照常批准：{e:#}"));
        assert_eq!(
            target.body, "已应用守卫的夹具：驳回后又恢复的提案正文",
            "[{name}]"
        );
        let chain = b.list_versions(&p.id).await.unwrap();
        assert_eq!(
            (chain.len(), chain[2].2.as_deref()),
            (3, Some(PROPOSAL_ROW_ARCHIVED)),
            "[{name}] 批准后才落下应用快照"
        );
    }
}

/// 判定次序：行不是 pending 的仍答「not pending」，不带指针的行仍答「no proposal pointer」
/// ——两条既有拒绝都在守卫之前；目标侧的三道检查（目标 archived / 跨 scope / 目标缺失）
/// 都在守卫之后——复活的提案行配上这三种目标，答的都是守卫的文案。
#[tokio::test]
async fn the_guard_answers_after_the_pending_and_pointer_checks() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 已归档的已应用行
        let (p, _) = applied_edit(b.as_ref()).await;
        let err = b
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None, None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 归档的提案行不应被批准"));
        assert!(
            is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
            "[{name}] 应是 IllegalTransition：{err:#}"
        );
        assert!(
            err.to_string().contains("is not pending (got archived)"),
            "[{name}] 归档的已应用行应答 not pending：{err:#}"
        );
        assert!(
            !err.to_string().contains(REAPPLY_MARK),
            "[{name}] 归档行仍答既有的 not pending：{err:#}"
        );

        // 不带指针、链上却被人直插了应用快照的 pending 行：夹具先让它落一条快照（归档）、
        // 复活（补一条回滚快照），再直插应用快照
        let seed = nm("已应用守卫的夹具：不带指针的普通行");
        let plain = b.add_memory(&seed).await.unwrap();
        b.set_status(
            &plain.id,
            MemoryStatus::Archived,
            "human:rev",
            "rejected by reviewer",
            None,
        )
        .await
        .unwrap();
        revive(b, h._dir.path(), &plain.id).await;
        let sql = format!(
            "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at) \
             SELECT memory_id, 3, snapshot, 'probe', '{PROPOSAL_ROW_ARCHIVED}', at \
             FROM memory_versions WHERE memory_id = '{}' AND version_no = 1",
            plain.id
        );
        exec(b.as_ref(), h._dir.path(), &sql).await;
        let err = b
            .apply_memory_proposal(&plain.id, "human:bob", EDIT_PROPOSAL_APPLY, None, None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 不带指针的行不应被批准"));
        assert!(
            is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
            "[{name}] 应是 IllegalTransition：{err:#}"
        );
        assert!(
            err.to_string().contains("carries no proposal pointer"),
            "[{name}] 无指针行应答 no pointer：{err:#}"
        );
        assert!(
            !err.to_string().contains(REAPPLY_MARK),
            "[{name}] 无指针行仍答既有的 no pointer：{err:#}"
        );

        // 目标侧的三道检查都在守卫之后：断言次序 = archived、跨 scope、缺失（一条用例一次
        // 只红在第一个失败的断言上——把守卫挪到这三道之后的变异各自红在点名的那一条）
        // 行为语句写成完整字面（变异判决与预期表核的是源码里的连续字面）
        macro_rules! refused_by_guard {
            ($p:expr, $what:literal) => {{
                let err = b
                    .apply_memory_proposal(&$p.id, "human:bob", EDIT_PROPOSAL_APPLY, None, None)
                    .await
                    .err()
                    .unwrap_or_else(|| panic!("[{name}] {}", $what));
                // 一条路径只答一句文案：守卫文案在场，目标侧那一道就没答
                assert!(
                    err.to_string().contains(REAPPLY_MARK),
                    "[{name}] {}：{err:#}",
                    $what
                );
            }};
        }
        let (p, target) = applied_edit(b.as_ref()).await;
        revive(b, h._dir.path(), &p.id).await;
        b.set_status(
            &target.id,
            MemoryStatus::Archived,
            "human:rev",
            "target archived",
            None,
        )
        .await
        .unwrap();
        refused_by_guard!(p, "目标已归档的复活行应答已应用守卫");

        let (p, target) = applied_edit(b.as_ref()).await;
        revive(b, h._dir.path(), &p.id).await;
        exec(
            b.as_ref(),
            h._dir.path(),
            &format!(
                "UPDATE memories SET scope = 'personal:other' WHERE id = '{}'",
                target.id
            ),
        )
        .await;
        refused_by_guard!(p, "目标跨 scope 的复活行应答已应用守卫");

        let (p, _) = applied_edit(b.as_ref()).await;
        revive(b, h._dir.path(), &p.id).await;
        exec(
            b.as_ref(),
            h._dir.path(),
            &format!(
                "UPDATE memories SET sources = '[\"lt:edit:01AAAAAAAAAAAAAAAAAAAAAAAA\"]' WHERE id = '{}'",
                p.id
            ),
        )
        .await;
        refused_by_guard!(p, "目标缺失的复活行应答已应用守卫");
    }
}

/// 出路：复活的行可以经通用路径归档，归档后再批准答「not pending」。
#[tokio::test]
async fn a_revived_proposal_can_still_be_archived() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let (p, _) = applied_edit(b.as_ref()).await;
        revive(b, h._dir.path(), &p.id).await;
        let out = b
            .set_status(
                &p.id,
                MemoryStatus::Archived,
                "human:rev",
                "rejected by reviewer",
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("[{name}] 复活的行可以驳回：{e:#}"));
        assert_eq!(out.status, MemoryStatus::Archived, "[{name}]");
        let chain = b.list_versions(&p.id).await.unwrap();
        assert_eq!(
            (
                chain.len(),
                chain[0].2.as_deref(),
                chain[1].2.as_deref(),
                chain[2].2.as_deref()
            ),
            (
                3,
                Some(PROPOSAL_ROW_ARCHIVED),
                Some(REVIVE_REASON),
                Some("rejected by reviewer")
            ),
            "[{name}] 应用快照与回滚快照留在链上、驳回另落一条"
        );
        let err = b
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None, None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 归档后不应被批准"));
        assert!(
            err.to_string().contains("is not pending (got archived)"),
            "[{name}] {err:#}"
        );
    }
}

/// 保留 reason 的 store 侧纵深：`PROPOSAL_ROW_ARCHIVED` 是提案行「已应用」的事实源，store 的通用
/// 写面（`set_status` / `update_memory`）带上它即拒——`Invalid`、文案同服务层那一道，行与版本链
/// 不动；写得到它的只有 apply 事务（正向对照：批准后提案行链上恰一条保留 reason 快照）。
#[tokio::test]
async fn generic_store_writes_cannot_forge_the_applied_reason() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_target(b.as_ref()).await;
        let before = b.get_memory_quiet(&t.id).await.unwrap();
        let chain_before = b.list_versions(&t.id).await.unwrap().len();
        let reserved = |e: anyhow::Error, what: &str| {
            assert!(
                matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Invalid(s))
                    if s == &reserved_reason_msg(PROPOSAL_ROW_ARCHIVED)),
                "[{name}] {what} 带保留 reason 应答 Invalid 且文案点名 reason：{e:#}"
            );
        };
        reserved(
            b.set_status(
                &t.id,
                MemoryStatus::Archived,
                "human:bob",
                PROPOSAL_ROW_ARCHIVED,
                None,
            )
            .await
            .expect_err(&format!("[{name}] set_status 带保留 reason 应拒")),
            "set_status",
        );
        reserved(
            b.update_memory(
                &t.id,
                &nm("伪造应用快照的改写正文，长度足够"),
                "human:bob",
                PROPOSAL_ROW_ARCHIVED,
            )
            .await
            .expect_err(&format!("[{name}] update_memory 带保留 reason 应拒")),
            "update_memory",
        );
        assert_eq!(
            b.get_memory_quiet(&t.id).await.unwrap(),
            before,
            "[{name}] 行不动"
        );
        assert_eq!(
            b.list_versions(&t.id).await.unwrap().len(),
            chain_before,
            "[{name}] 版本链不增"
        );

        let (p, _) = applied_edit(b.as_ref()).await;
        let chain = b.list_versions(&p.id).await.unwrap();
        assert_eq!(
            (chain.len(), chain[0].2.as_deref()),
            (1, Some(PROPOSAL_ROW_ARCHIVED)),
            "[{name}] 正向对照：apply 事务照旧写出保留 reason"
        );
    }
}

/// 并发双发批准同一条提案恰一胜一败：另一会话先扣住目标行——apply 的第一个取锁点（锁序
/// 目标行 → 提案行）——等两个事务都排到这一行的行锁上再放锁；先取到目标锁的那个再锁提案行、
/// 归档、提交，后到的取到目标锁之后再锁提案行，带锁重读到的已是胜者归档后的行，在 pending
/// 检查处判负、整个事务回滚。不扣的话败者的落点也只有这一处（实测：不扣锁的 20 次并发双发
/// 全部如此——两个事务在目标行上串行化，后到的带锁重读时行已归档）。SQLite 天然串行，PG 单臂。
#[tokio::test]
async fn concurrent_approvals_of_one_proposal_apply_it_once() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，并发双发批准用例跳过");
        return;
    };
    let store = &case.store;
    let mut seed = nm("已应用守卫的夹具：并发双发的目标行原始正文");
    seed.status = MemoryStatus::Active;
    let t = store.add_memory(&seed).await.unwrap();
    let p = store
        .propose_memory_edit(&t.id, &patch_of("已应用守卫的夹具：并发双发的提案正文"))
        .await
        .unwrap();
    // 持锁会话走独立连接（不占 store 的池：守卫占 1 条，两臂各 1 条）。两臂起跑有先有后
    // （池里未必有两条空闲连接）——交错不靠 join! 的次序，靠「都排到目标行的行锁上」这个观察
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    let (page, tuple) = ctid_parts(&lock_ctid(&mut hold, &t.id).await);
    let release = async {
        let queued = wait_row_waiters(&mut hold, page, tuple, 2).await;
        assert!(
            queued,
            "两个 apply 应都排到目标行的行锁上再放锁（10 秒内不足 2 个在等——少于 2 说明有一臂在取锁之前就返回了）"
        );
        hold.commit().await.unwrap();
    };
    let (ra, rb, ()) = tokio::join!(
        store.apply_memory_proposal(&p.id, "human:a", EDIT_PROPOSAL_APPLY, None, None),
        store.apply_memory_proposal(&p.id, "human:b", EDIT_PROPOSAL_APPLY, None, None),
        release,
    );
    // 两个事务都还没过 pending 检查（它们是在目标行的行锁上等过放锁的，取到锁之后才带锁重读
    // 提案行）：败者的拒绝只出自带锁重读之后
    let (winner, loser) = match (ra, rb) {
        (Ok(w), Err(l)) | (Err(l), Ok(w)) => (w, l),
        (Ok(_), Ok(_)) => panic!("并发双发批准不应两次都成功"),
        (Err(a), Err(b)) => panic!("并发双发批准不应两次都失败：{a:#} / {b:#}"),
    };
    assert_eq!(winner.id, t.id);
    assert_eq!(winner.body, "已应用守卫的夹具：并发双发的提案正文");
    assert!(
        is(&loser, |e| matches!(e, CoreError::IllegalTransition(_))),
        "败者应是 IllegalTransition：{loser:#}"
    );
    assert!(
        loser.to_string().contains("is not pending (got archived)"),
        "并发双发的败者应在带锁重读后的 pending 检查判负：{loser:#}"
    );
    let row = store.get_memory_quiet(&p.id).await.unwrap();
    assert_eq!(row.as_ref().unwrap().status, MemoryStatus::Archived);
    let pchain = store.list_versions(&p.id).await.unwrap();
    assert_eq!(
        (pchain.len(), pchain[0].2.as_deref()),
        (1, Some(PROPOSAL_ROW_ARCHIVED)),
        "提案链恰一条应用快照——败者的随事务回滚"
    );
    let tchain = store.list_versions(&t.id).await.unwrap();
    assert_eq!(
        (tchain.len(), tchain[0].1.as_str()),
        (1, store_won_by(&pchain)),
        "目标链只多一条应用前快照"
    );
    assert_eq!(
        store.get_memory_quiet(&t.id).await.unwrap(),
        Some(winner),
        "目标行是胜者写的那一份"
    );
}

/// 胜者的 actor：从提案链的应用快照上读（两臂 actor 不同）。
fn store_won_by(pchain: &[(i64, String, Option<String>, String, String)]) -> &str {
    &pchain[0].1
}

/// 逐臂跑一段断言、各自起在任务上：一臂的 panic 由任务边界接住（JoinError），另一臂照样跑，
/// 结束时把红臂一并报出（变异核验要看到「两臂都红」——`for` 循环里直接断言只报得到第一臂）。
async fn per_arm<F, Fut>(h: &crate::test_support::Harness, body: F) -> Vec<&'static str>
where
    F: Fn(&'static str, Arc<dyn StoreBackend>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let mut red = Vec::new();
    for (name, b) in &h.cases {
        if tokio::spawn(body(name, Arc::clone(b))).await.is_err() {
            red.push(*name);
        }
    }
    red
}

/// 持锁会话扣住一行（`FOR UPDATE`）并带回它的 ctid 页 / 号——轮询「谁在等这一行的行锁」用。
async fn lock_ctid(hold: &mut sqlx::Transaction<'_, sqlx::Postgres>, id: &str) -> String {
    sqlx::query_scalar("SELECT ctid::text FROM memories WHERE id = $1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut **hold)
        .await
        .unwrap()
}

/// 把 ctid 文本拆成 (page, tuple)。
fn ctid_parts(ctid: &str) -> (i64, i16) {
    let (page, tuple) = ctid
        .trim_matches(|c| c == '(' || c == ')')
        .split_once(',')
        .unwrap();
    (page.parse().unwrap(), tuple.parse().unwrap())
}

/// 等到至少 `min` 个别的会话排在这一行的行锁上（行锁排队是两级的——队首拿住该行的 tuple 锁、
/// 等持锁事务的 xid；其余排在 tuple 锁上。两种都数、按 pid 去重）；10 秒内没等到回 false。
async fn wait_row_waiters(
    hold: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page: i64,
    tuple: i16,
    min: i64,
) -> bool {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT pid) FROM pg_locks \
             WHERE pid <> pg_backend_pid() AND NOT granted \
               AND ((locktype = 'transactionid' \
                     AND transactionid::text = pg_current_xact_id()::text) \
                 OR (locktype = 'tuple' AND relation = 'memories'::regclass \
                     AND page = $1 AND tuple = $2))",
        )
        .bind(page)
        .bind(tuple)
        .fetch_one(&mut **hold)
        .await
        .unwrap();
        if waiting >= min {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// apply 的第一个取锁点是目标行（锁序目标行 → 提案行，与 per-user purge 按堆序加锁同序）：
/// 另一会话扣住目标行，apply 排到这一行的行锁上；它挂着期间提案行仍能被第三方以 `NOWAIT`
/// 取锁（apply 还没碰到提案行）；放锁后 apply 照常完成。只有 PG 有行锁（SQLite 的写入整体
/// 在连接锁里）。
#[tokio::test]
async fn an_apply_queues_on_the_target_row_before_it_touches_the_proposal_on_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，取锁点用例跳过");
        return;
    };
    let t = active_target(&case.store).await;
    let p = case
        .store
        .propose_memory_edit(&t.id, &patch_of("取锁点用例的夹具：要写进目标的提案正文"))
        .await
        .unwrap();
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    let (page, tuple) = ctid_parts(&lock_ctid(&mut hold, &t.id).await);

    let store = case.store.clone();
    let pid = p.id.clone();
    let ap = tokio::spawn(async move {
        store
            .apply_memory_proposal(&pid, "human:rev", EDIT_PROPOSAL_APPLY, None, None)
            .await
    });
    let queued = wait_row_waiters(&mut hold, page, tuple, 1).await;
    // 先探再放锁：apply 挂在目标行上时，提案行此刻必须还能被第三方 NOWAIT 取锁
    let apply_still_running = !ap.is_finished();
    let proposal_free = sqlx::query("SELECT id FROM memories WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(&p.id)
        .fetch_one(&raw)
        .await
        .is_ok();
    hold.commit().await.unwrap();
    let out = ap.await.unwrap();

    assert!(queued, "apply 应挂在目标行的行锁上——交错没有成立");
    assert!(
        apply_still_running,
        "探提案行时 apply 应仍在等目标行的锁（它已经返回说明没排到锁上）"
    );
    assert!(
        proposal_free,
        "apply 挂在目标行上期间提案行应是自由的：第一个取锁点是目标行，不是提案行"
    );
    let target = out.unwrap();
    assert_eq!(target.body, "取锁点用例的夹具：要写进目标的提案正文");
    let row = case.store.get_memory_quiet(&p.id).await.unwrap();
    assert_eq!(row.as_ref().unwrap().status, MemoryStatus::Archived);
}

/// 版本前置条件比对的数是**提案行锁之后**读到的：另一会话扣住提案行，并在同一事务里照 PATCH
/// 的形态给这条提案行落一条版本快照（version_no = 1）、改了正文，不提交——带 0 的 apply 过了
/// 目标行的锁之后排到提案行上（目标行没有被别人扣着）；放行后 apply 答 `Stale`（latest version
/// is 1），目标行与提案行都没被它写过。把 `latest` 的读取挪到取提案行锁之前的话，它会看到 0
/// 而放行。PG 单臂（SQLite 的写入整体在连接锁里，凑不出「快照未提交」的窗口）。
#[tokio::test]
async fn the_compared_version_is_read_after_the_proposal_row_lock_on_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，版本读取时点用例跳过");
        return;
    };
    let store = &case.store;
    let t = active_target(store).await;
    let p = store
        .propose_memory_edit(&t.id, &patch_of("版本读取时点的夹具：要写进目标的提案正文"))
        .await
        .unwrap();
    // 快照原文从一条真实的链上拷（与 update_memory 落的形态一样，不用手拼 JSON）
    let decoy = store
        .add_memory(&nm("版本读取时点的夹具：快照原文的来源"))
        .await
        .unwrap();
    edited_after_review(store, &decoy, "版本读取时点的夹具：快照原文的来源，改过").await;
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    let (page, tuple) = ctid_parts(&lock_ctid(&mut hold, &p.id).await);
    sqlx::query(
        "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at) \
         SELECT $1, 1, snapshot, $3, $4, now() FROM memory_versions \
         WHERE memory_id = $2 ORDER BY version_no LIMIT 1",
    )
    .bind(&p.id)
    .bind(&decoy.id)
    .bind("human:carol")
    .bind("edited after review")
    .execute(&mut *hold)
    .await
    .unwrap();
    sqlx::query("UPDATE memories SET body = $2, modified_at = now() WHERE id = $1")
        .bind(&p.id)
        .bind("版本读取时点的夹具：审核之后改过的提案正文，长度足够通过校验")
        .execute(&mut *hold)
        .await
        .unwrap();

    let store = case.store.clone();
    let pid = p.id.clone();
    let ap = tokio::spawn(async move {
        store
            .apply_memory_proposal(&pid, "human:rev", EDIT_PROPOSAL_APPLY, None, Some(0))
            .await
    });
    let queued = wait_row_waiters(&mut hold, page, tuple, 1).await;
    let apply_still_running = !ap.is_finished();
    hold.commit().await.unwrap();
    let out = ap.await.unwrap();

    // 结果先断言（判别点）：放行之后比对的数必须是持锁会话刚提交的那条快照
    let err = out
        .err()
        .unwrap_or_else(|| panic!("未提交的快照放行后，带 0 的 apply 应答版本前置条件"));
    let text = err.to_string();
    assert!(
        is(&err, |e| matches!(e, CoreError::Stale(_)))
            && text.contains(CHANGED_MARK)
            && text.contains("latest version is 1, expected 0"),
        "比对应看到提案行锁之后读到的最新快照号 1：{err:#}"
    );
    assert!(queued, "apply 应挂在提案行的行锁上——交错没有成立");
    assert!(
        apply_still_running,
        "放锁时 apply 应仍在等提案行的锁（它已经返回说明在取锁之前就比对了）"
    );
    let store = &case.store;
    let row = store.get_memory_quiet(&t.id).await.unwrap().unwrap();
    assert_eq!(
        (row.status.clone(), row.body.as_str()),
        (MemoryStatus::Active, t.body.as_str()),
        "目标行不动"
    );
    assert!(
        store.list_versions(&t.id).await.unwrap().is_empty(),
        "目标链不动"
    );
    let row = store.get_memory_quiet(&p.id).await.unwrap().unwrap();
    assert_eq!(row.status, MemoryStatus::Pending, "提案行仍在途");
    assert_eq!(
        row.body,
        "版本读取时点的夹具：审核之后改过的提案正文，长度足够通过校验"
    );
    let chain = store.list_versions(&p.id).await.unwrap();
    assert_eq!(
        (chain.len(), chain[0].0, chain[0].2.as_deref()),
        (1, 1, Some("edited after review")),
        "提案链只有持锁会话那一条——apply 的拒绝没有落下任何写入"
    );
}

// ---- 批准面的提案内容版本前置条件 ----

/// 版本前置条件的文案标记（期望值另行断言）。
const CHANGED_MARK: &str = "changed since review";

/// 把一行改写成同一行的另一个正文（PATCH 对提案行的形态：类型 / scope / 状态 / 指针都保留）。
fn edited_of(m: &Memory, body: &str) -> NewMemory {
    NewMemory {
        type_: m.type_.clone(),
        scope: m.scope.clone(),
        title: m.title.clone(),
        body: body.to_string(),
        confidence: m.confidence,
        status: m.status.clone(),
        tags: m.tags.clone(),
        sources: m.sources.clone(),
        expires_at: m.expires_at.clone(),
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
        // 两键 None = 保留库内现值（PATCH 也不动它们）
        occurred_at: None,
        pinned: None,
    }
}

/// 审核之后提案行被改了一次（PATCH 形态），带回改后的行；链上多一条快照。
async fn edited_after_review(b: &dyn StoreBackend, p: &Memory, body: &str) -> Memory {
    b.update_memory(
        &p.id,
        &edited_of(p, body),
        "human:carol",
        "edited after review",
    )
    .await
    .unwrap();
    b.get_memory_quiet(&p.id).await.unwrap().unwrap()
}

/// 批准面对提案行自身内容的版本前置条件：审核时看到的提案行（链上最新快照号 0）之后被改过，
/// 带旧 `expected_proposal_version` 的 apply 答 `Stale`——提案行、提案链、目标行、目标链都不动；
/// 带新值照常应用（目标拿到的是改过的正文）；没改过的行带 0 照常应用、不带键零漂移；负数 `Invalid`。
#[tokio::test]
async fn a_stale_proposal_version_refuses_the_apply_before_anything_is_written() {
    let h = harness().await;
    let red = per_arm(&h, stale_version_arm).await;
    assert!(red.is_empty(), "红臂：{red:?}");
}

async fn stale_version_arm(name: &str, b: Arc<dyn StoreBackend>) {
    let t = active_target(b.as_ref()).await;
    let p = b
        .propose_memory_edit(&t.id, &patch_of("版本前置条件的夹具：审核时看到的提案正文"))
        .await
        .unwrap();
    assert!(
        b.list_versions(&p.id).await.unwrap().is_empty(),
        "[{name}] 夹具：刚提出的提案行链上是空的——最新快照号是 0"
    );
    let edited = edited_after_review(
        b.as_ref(),
        &p,
        "版本前置条件的夹具：审核之后被改过的提案正文",
    )
    .await;
    assert_eq!(
        b.list_versions(&p.id).await.unwrap().len(),
        1,
        "[{name}] 夹具：改过一次，链上最新快照号是 1"
    );

    // 带审核时看到的旧值 → Stale，文案点名提案与两个号；什么都不写
    let err = b
        .apply_memory_proposal(&p.id, "human:rev", EDIT_PROPOSAL_APPLY, None, Some(0))
        .await
        .err()
        .unwrap_or_else(|| panic!("[{name}] 带旧版本令牌的批准应被拒"));
    assert!(
        is(&err, |e| matches!(e, CoreError::Stale(_))),
        "[{name}] 应是 Stale：{err:#}"
    );
    assert!(
        err.to_string().contains(&format!(
            "proposal {} {CHANGED_MARK}: latest version is 1, expected 0",
            p.id
        )),
        "[{name}] 文案点名提案行与两个号：{err:#}"
    );
    assert_eq!(
        b.get_memory_quiet(&p.id).await.unwrap(),
        Some(edited.clone()),
        "[{name}] 提案行不动"
    );
    assert_eq!(
        b.list_versions(&p.id).await.unwrap().len(),
        1,
        "[{name}] 提案链不动"
    );
    assert_eq!(
        b.get_memory_quiet(&t.id).await.unwrap(),
        Some(t.clone()),
        "[{name}] 目标行不动"
    );
    assert!(
        b.list_versions(&t.id).await.unwrap().is_empty(),
        "[{name}] 目标链不动"
    );

    // 带重读之后看到的新值 → 照常应用，目标拿到的是改过的正文
    let applied = b
        .apply_memory_proposal(&p.id, "human:rev", EDIT_PROPOSAL_APPLY, None, Some(1))
        .await
        .unwrap_or_else(|e| panic!("[{name}] 带新令牌应照常应用：{e:#}"));
    assert_eq!(
        applied.body, "版本前置条件的夹具：审核之后被改过的提案正文",
        "[{name}] 目标拿到的是改过的提案正文"
    );
    let chain = b.list_versions(&p.id).await.unwrap();
    assert_eq!(
        (chain.len(), chain[0].2.as_deref(), chain[1].2.as_deref()),
        (2, Some("edited after review"), Some(PROPOSAL_ROW_ARCHIVED)),
        "[{name}] 提案链：改写快照在前、应用快照在后"
    );

    // 没改过的提案行：带 0 照常应用（页面上的版本链为空时令牌就是 0）
    let t2 = active_target(b.as_ref()).await;
    let p2 = b
        .propose_memory_edit(&t2.id, &patch_of("版本前置条件的夹具：没改过的提案正文"))
        .await
        .unwrap();
    let applied = b
        .apply_memory_proposal(&p2.id, "human:rev", EDIT_PROPOSAL_APPLY, None, Some(0))
        .await
        .unwrap_or_else(|e| panic!("[{name}] 没改过的提案带 0 应照常应用：{e:#}"));
    assert_eq!(
        applied.body, "版本前置条件的夹具：没改过的提案正文",
        "[{name}]"
    );

    // 不带键零漂移：改过的提案行照旧被应用（目标拿到改过的正文），链上恰两条
    let t3 = active_target(b.as_ref()).await;
    let p3 = b
        .propose_memory_edit(&t3.id, &patch_of("版本前置条件的夹具：不带键的提案正文"))
        .await
        .unwrap();
    edited_after_review(
        b.as_ref(),
        &p3,
        "版本前置条件的夹具：不带键时改过的提案正文",
    )
    .await;
    let applied = b
        .apply_memory_proposal(&p3.id, "human:rev", EDIT_PROPOSAL_APPLY, None, None)
        .await
        .unwrap_or_else(|e| panic!("[{name}] 不带键应照常应用：{e:#}"));
    assert_eq!(
        applied.body, "版本前置条件的夹具：不带键时改过的提案正文",
        "[{name}] 不带键不比对"
    );
    assert_eq!(
        b.list_versions(&p3.id).await.unwrap().len(),
        2,
        "[{name}] 改写快照 + 应用快照"
    );

    // 负数 → Invalid（请求写错了，不是视图过期）；行与链都不动
    let t4 = active_target(b.as_ref()).await;
    let p4 = b
        .propose_memory_edit(&t4.id, &patch_of("版本前置条件的夹具：负数令牌的提案正文"))
        .await
        .unwrap();
    let err = b
        .apply_memory_proposal(&p4.id, "human:rev", EDIT_PROPOSAL_APPLY, None, Some(-1))
        .await
        .err()
        .unwrap_or_else(|| panic!("[{name}] 负数令牌应被拒"));
    assert!(
        is(&err, |e| matches!(e, CoreError::Invalid(_))),
        "[{name}] 负数应是 Invalid：{err:#}"
    );
    assert!(
        err.to_string()
            .contains("must be a version number (>= 0), got -1"),
        "[{name}] 文案点名负数：{err:#}"
    );
    assert_eq!(
        b.get_memory_quiet(&p4.id).await.unwrap().unwrap().status,
        MemoryStatus::Pending,
        "[{name}] 提案行不动"
    );
    assert!(
        b.list_versions(&t4.id).await.unwrap().is_empty(),
        "[{name}] 目标链不动"
    );
}

/// deprecate 提案同理：下线理由（提案行正文）在审核之后被改过，带旧令牌的批准同样 `Stale`、
/// 目标仍是 active；带新值才应用（目标置 conflict）。
#[tokio::test]
async fn a_stale_deprecation_proposal_is_refused_the_same_way() {
    let h = harness().await;
    let red = per_arm(&h, stale_deprecation_arm).await;
    assert!(red.is_empty(), "红臂：{red:?}");
}

async fn stale_deprecation_arm(name: &str, b: Arc<dyn StoreBackend>) {
    let t = active_target(b.as_ref()).await;
    let p = b
        .propose_memory_deprecation(&t.id, "版本前置条件的夹具：审核时看到的下线理由")
        .await
        .unwrap();
    let edited = edited_after_review(
        b.as_ref(),
        &p,
        "版本前置条件的夹具：审核之后被改过的下线理由",
    )
    .await;
    let err = b
        .apply_memory_proposal(&p.id, "human:rev", DEPRECATE_PROPOSAL_APPLY, None, Some(0))
        .await
        .err()
        .unwrap_or_else(|| panic!("[{name}] 带旧版本令牌的下线批准应被拒"));
    assert!(
        is(&err, |e| matches!(e, CoreError::Stale(_))) && err.to_string().contains(CHANGED_MARK),
        "[{name}] 应是 Stale 且带版本前置条件的文案：{err:#}"
    );
    assert_eq!(
        b.get_memory_quiet(&t.id).await.unwrap(),
        Some(t.clone()),
        "[{name}] 目标行不动"
    );
    assert_eq!(
        b.get_memory_quiet(&p.id).await.unwrap(),
        Some(edited),
        "[{name}] 提案行不动"
    );
    let applied = b
        .apply_memory_proposal(&p.id, "human:rev", DEPRECATE_PROPOSAL_APPLY, None, Some(1))
        .await
        .unwrap_or_else(|e| panic!("[{name}] 带新令牌应照常应用：{e:#}"));
    assert_eq!(
        applied.status,
        MemoryStatus::Conflict,
        "[{name}] 下线已应用"
    );
}

/// 判定次序：行不是 pending、已应用守卫两条既有拒绝都在版本前置条件之前（带过期令牌的请求
/// 答的仍是那两条的文案）；目标侧的检查（跨 scope / 目标归档 / 目标缺失）都在它之后——同样的
/// 请求答的是版本前置条件的 `Stale`。
#[tokio::test]
async fn the_version_precondition_sits_between_the_proposal_side_and_target_side_checks() {
    let h = harness().await;
    for (name, b) in &h.cases {
        // 归档的提案行：仍答 not pending
        let (p, _) = applied_edit(b.as_ref()).await;
        let err = b
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None, Some(0))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 归档的提案行不应被批准"));
        assert!(
            err.to_string().contains("is not pending (got archived)")
                && !err.to_string().contains(CHANGED_MARK),
            "[{name}] 归档行仍答既有的 not pending：{err:#}"
        );

        // 复活到在途的已应用行：仍答已应用守卫（链上有快照，令牌 0 本就不符——守卫在前）
        let (p, _) = applied_edit(b.as_ref()).await;
        revive(b, h._dir.path(), &p.id).await;
        let err = b
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None, Some(0))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 复活到在途的已应用行不应被批准"));
        assert!(
            err.to_string().contains(REAPPLY_MARK) && !err.to_string().contains(CHANGED_MARK),
            "[{name}] 复活的已应用行仍答已应用守卫：{err:#}"
        );

        // 目标侧三道检查都在版本前置条件之后：改过的提案行 + 过期令牌 × 三种目标，答的都是
        // Stale（一条用例一次只红在第一个失败的断言上——把前置条件挪到这三道之后的变异各自
        // 红在点名的那一条）。行为语句写成完整字面
        macro_rules! stale_before_target_check {
            ($p:expr, $what:literal) => {{
                let err = b
                    .apply_memory_proposal(&$p.id, "human:bob", EDIT_PROPOSAL_APPLY, None, Some(0))
                    .await
                    .err()
                    .unwrap_or_else(|| panic!("[{name}] {}", $what));
                assert!(
                    is(&err, |e| matches!(e, CoreError::Stale(_)))
                        && err.to_string().contains(CHANGED_MARK),
                    "[{name}] {}：{err:#}",
                    $what
                );
            }};
        }
        // 目标已归档
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_edit(
                &t.id,
                &patch_of("版本前置条件次序的夹具：提案正文，长度足够通过校验"),
            )
            .await
            .unwrap();
        edited_after_review(
            b.as_ref(),
            &p,
            "版本前置条件次序的夹具：改过的提案正文，长度足够通过校验",
        )
        .await;
        b.set_status(
            &t.id,
            MemoryStatus::Archived,
            "human:rev",
            "target archived",
            None,
        )
        .await
        .unwrap();
        stale_before_target_check!(p, "目标已归档 + 过期令牌应答版本前置条件");

        // 目标跨 scope
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_edit(
                &t.id,
                &patch_of("版本前置条件次序的夹具：跨 scope 目标的提案正文，长度足够"),
            )
            .await
            .unwrap();
        edited_after_review(
            b.as_ref(),
            &p,
            "版本前置条件次序的夹具：跨 scope 改过的提案正文，长度足够通过校验",
        )
        .await;
        exec(
            b.as_ref(),
            h._dir.path(),
            &format!(
                "UPDATE memories SET scope = 'personal:other' WHERE id = '{}'",
                t.id
            ),
        )
        .await;
        stale_before_target_check!(p, "目标跨 scope + 过期令牌应答版本前置条件");

        // 目标缺失
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_edit(
                &t.id,
                &patch_of("版本前置条件次序的夹具：目标缺失的提案正文，长度足够通过校验"),
            )
            .await
            .unwrap();
        edited_after_review(
            b.as_ref(),
            &p,
            "版本前置条件次序的夹具：目标缺失改过的提案正文，长度足够通过校验",
        )
        .await;
        exec(
            b.as_ref(),
            h._dir.path(),
            &format!(
                "UPDATE memories SET sources = '[\"lt:edit:01AAAAAAAAAAAAAAAAAAAAAAAA\"]' WHERE id = '{}'",
                p.id
            ),
        )
        .await;
        stale_before_target_check!(p, "目标缺失 + 过期令牌应答版本前置条件");
    }
}
