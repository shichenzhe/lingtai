//! apply 事务处「已应用」守卫的双后端等价用例：链上有应用快照的 pending 提案行不再被批准
//! （回滚守卫落地前经 REST 回到在途的存量），提案行 / 目标行 / 两条版本链都不动。
//! 设计见 docs/specs/2026-12-23-apply-applied-guard.md §二。

use super::harness::*;
use crate::backend::StoreBackend;
use lingtai_types::model::{CoreError, Memory, MemoryStatus};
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
        .apply_memory_proposal(&p.id, "human:rev", EDIT_PROPOSAL_APPLY, None)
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
                .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, expected)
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
            .apply_memory_proposal(&p.id, "human:rev", DEPRECATE_PROPOSAL_APPLY, None)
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
            .apply_memory_proposal(&p.id, "human:bob", DEPRECATE_PROPOSAL_APPLY, None)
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
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None)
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
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None)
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
            .apply_memory_proposal(&plain.id, "human:bob", EDIT_PROPOSAL_APPLY, None)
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
                    .apply_memory_proposal(&$p.id, "human:bob", EDIT_PROPOSAL_APPLY, None)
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
            .apply_memory_proposal(&p.id, "human:bob", EDIT_PROPOSAL_APPLY, None)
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

/// 并发双发批准同一条提案恰一胜一败（批前保证，此前没有用例）：另一会话先扣住目标行——两个
/// apply 过完守卫后的第一个取锁点——等两个事务都排到行锁上再放锁，败者必在归档步的条件 UPDATE
/// 上判负、整个事务回滚。不扣的话败者的落点有三处、文案两种，取决于交错窗口。SQLite 天然串行，PG 单臂。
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
    // （池里未必有两条空闲连接）——交错不靠 join! 的次序，靠「都排到行锁上」这个观察
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    let ctid: String =
        sqlx::query_scalar("SELECT ctid::text FROM memories WHERE id = $1 FOR UPDATE")
            .bind(&t.id)
            .fetch_one(&mut *hold)
            .await
            .unwrap();
    let (page, tuple) = ctid
        .trim_matches(|c| c == '(' || c == ')')
        .split_once(',')
        .unwrap();
    let (page, tuple): (i64, i16) = (page.parse().unwrap(), tuple.parse().unwrap());
    let release = async {
        // 排在这一行的行锁上的会话数：行锁排队是两级的——队首拿住该行的 tuple 锁、等持锁事务
        // 的 xid；其余排在 tuple 锁上。两种都数、按 pid 去重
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
            .fetch_one(&mut *hold)
            .await
            .unwrap();
            if waiting >= 2 {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "两个 apply 应都排到目标行的行锁上再放锁（10 秒内只有 {waiting} 个在等——少于 2 说明有一臂在取锁之前就返回了）"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        hold.commit().await.unwrap();
    };
    let (ra, rb, ()) = tokio::join!(
        store.apply_memory_proposal(&p.id, "human:a", EDIT_PROPOSAL_APPLY, None),
        store.apply_memory_proposal(&p.id, "human:b", EDIT_PROPOSAL_APPLY, None),
        release,
    );
    // 两个事务都已过 pending 检查与守卫（它们是在目标行的行锁上等过放锁的）：败者的拒绝
    // 只出自归档步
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
        "并发双发的败者应在归档步判负：{loser:#}"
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
