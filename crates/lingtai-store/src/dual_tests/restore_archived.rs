//! 归档行恢复转移的双后端等价用例：只翻状态位、留痕 `restore from archive`、落
//! `memories.restored`——目标状态取自版本链、归档后的编辑不撤回、三类拒绝（非归档 /
//! 已应用 / 期望不符）零写且次序固定、事件写不进去则整个恢复失败；另住 PG 事件写序锁域
//! 的等行锁上限用例与「归档判定在行锁之下读」的交错用例。

use super::harness::*;
use crate::backend::{EVENT_MEMORIES_RESTORED, RESTORE_FROM_ARCHIVE_REASON, StoreBackend};
use crate::pg::{Bm25Backend, EVENT_LOCK_ROW_WAIT_MS, PgStore};
use crate::sqlite::SqliteStore;
use lingtai_types::model::{
    CoreError, Memory, MemoryStatus, NewEvent, NewMemory, proposal_kind_of,
};
use lingtai_types::reasons::{EDIT_PROPOSAL_APPLY, PROPOSAL_ROW_ARCHIVED};
use std::sync::Arc;

/// 前置条件判负的文案标记（期望值与实得值另行断言）。
const STALE_MARK: &str = "moved on since it was read: latest version is";
/// 非归档行拒绝的文案标记。
const NOT_ARCHIVED_MARK: &str = "not archived; only archived rows can be restored";
/// 终局守卫的文案标记。
const FINAL_MARK: &str = "was already applied";

/// 普通归档行：建行（active）后人工归档——v1 是归档前的 active 行（建行不进版本链）。
async fn archived_row(b: &dyn StoreBackend) -> Memory {
    let mut seed = nm("恢复转移的夹具正文：第一版");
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

/// 归档后改过一次正文、动过一次置顶的归档行：链上三条（v1 = 归档前的 active 行、
/// v2 = 改正文前的归档行、v3 = 动置顶前的归档行）。
async fn archived_row_with_post_archive_edits(b: &dyn StoreBackend) -> Memory {
    let m = archived_row(b).await;
    let row = b.get_memory_quiet(&m.id).await.unwrap().expect("行在场");
    let edited = b
        .update_memory(
            &row.id,
            &NewMemory {
                body: "归档后改的正文：恢复不该撤回它".into(),
                pinned: Some(row.pinned),
                ..new_memory_like(&row)
            },
            "human:alice",
            "post-archive edit",
        )
        .await
        .unwrap();
    b.update_memory(
        &edited.id,
        &NewMemory {
            pinned: Some(!edited.pinned),
            ..new_memory_like(&edited)
        },
        "human:alice",
        "post-archive pin",
    )
    .await
    .unwrap();
    m
}

/// 与给定行同形的 NewMemory（归档态——update_memory 的归档守卫放行 archived→archived）。
fn new_memory_like(row: &Memory) -> NewMemory {
    NewMemory {
        type_: row.type_.clone(),
        scope: row.scope.clone(),
        title: row.title.clone(),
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
    }
}

/// active 的目标行（提案只作用于 active 目标）。
async fn active_target(b: &dyn StoreBackend) -> Memory {
    let mut seed = nm("恢复转移的夹具：目标行的原始正文");
    seed.status = MemoryStatus::Active;
    b.add_memory(&seed).await.unwrap()
}

/// 生成并应用一条 edit 提案，返回（提案行，应用后的目标行）：提案行归档，链上恰一条
/// `proposal applied` 快照（归档前的 pending 行）。
async fn applied_proposal(b: &dyn StoreBackend) -> (Memory, Memory) {
    let t = active_target(b).await;
    let p = b
        .propose_memory_edit(&t.id, &patch_of("恢复转移的夹具：提案要写进目标的正文"))
        .await
        .unwrap();
    let target = b
        .apply_memory_proposal(&p.id, "human:rev", EDIT_PROPOSAL_APPLY, None, None)
        .await
        .unwrap();
    (p, target)
}

async fn restored_events(b: &dyn StoreBackend) -> anyhow::Result<Vec<crate::backend::Event>> {
    b.list_events_by_kind(EVENT_MEMORIES_RESTORED, 10).await
}

/// 版本链末条：`(version_no, actor, reason, 快照里的 status)`。
async fn last_snapshot(b: &dyn StoreBackend, id: &str) -> (i64, String, Option<String>, String) {
    let (vno, actor, reason, _, snapshot) = b
        .list_versions(id)
        .await
        .unwrap()
        .pop()
        .expect("版本链非空");
    let status =
        serde_json::from_str::<serde_json::Value>(&snapshot).expect("快照是 JSON")["status"]
            .as_str()
            .unwrap_or("")
            .to_string();
    (vno, actor, reason, status)
}

fn is(e: &anyhow::Error, want: fn(&CoreError) -> bool) -> bool {
    e.downcast_ref::<CoreError>().is_some_and(want)
}

fn why(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// RFC3339 时刻 → UTC（断言比较用；两后端读回的 `modified_at` 定宽位数不同，解析后比）。
fn ts(s: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(s)
        .expect("RFC3339")
        .with_timezone(&chrono::Utc)
}

/// 直改一行的 `modified_at`（夹具：让「恢复刷 modified_at」可断言——sqlite 开第二个连接写同一个
/// 库文件、pg 用测试库的独立连接；PG 侧显式转 timestamptz）。
async fn set_modified_at_raw(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, id: &str, at: &str) {
    match b.as_ref().backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "UPDATE memories SET modified_at = ?1 WHERE id = ?2",
                rusqlite::params![at, id],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query("UPDATE memories SET modified_at = $1::timestamptz WHERE id = $2")
                .bind(at)
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 直改一条快照的正文（夹具：造「库里的数据坏了」——`set_expr` 是 SQL 表达式，两后端通用的
/// `replace(...)` 或字面量；sqlite 开第二个连接写同一个库文件、pg 用测试库的独立连接）。
async fn rewrite_snapshot(
    b: &Arc<dyn StoreBackend>,
    dir: &std::path::Path,
    set_expr: &str,
    id: &str,
    version_no: i64,
) {
    match b.as_ref().backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                &format!(
                    "UPDATE memory_versions SET snapshot = {set_expr} \
                     WHERE memory_id = ?1 AND version_no = ?2"
                ),
                rusqlite::params![id, version_no],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(&format!(
                "UPDATE memory_versions SET snapshot = {set_expr} \
                 WHERE memory_id = $1 AND version_no = $2"
            ))
            .bind(id)
            .bind(version_no)
            .execute(&pool)
            .await
            .unwrap();
            pool.close().await;
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 这一行恢复恰落一条事件、actor 取入参、payload 恰三键且 `from_status` 等于同一事务写进版本链
/// 的快照里的 status（恒 archived）、`to_status` 等于恢复后的状态；链末是恢复写的那条快照。
async fn assert_restore_trail(b: &dyn StoreBackend, name: &str, id: &str, actor: &str, to: &str) {
    let all = restored_events(b).await.unwrap();
    let evs: Vec<&crate::backend::Event> = all
        .iter()
        .filter(|e| e.payload["memory_id"] == serde_json::json!(id))
        .collect();
    assert_eq!(
        evs.len(),
        1,
        "[{name}] 这一行恢复恰落一条（实得 {} 条；库内共 {} 条）：{:?}",
        evs.len(),
        all.len(),
        all.iter().map(|e| e.payload.clone()).collect::<Vec<_>>()
    );
    let ev = evs[0];
    assert_eq!(ev.actor, actor, "[{name}] actor 取入参原值");
    assert_eq!(
        ev.payload.as_object().map(|o| o.len()),
        Some(3),
        "[{name}] payload 恰三键：{}",
        ev.payload
    );
    assert_eq!(
        ev.payload,
        serde_json::json!({ "memory_id": id, "from_status": "archived", "to_status": to }),
        "[{name}] payload 三键"
    );
    let (vno, snap_actor, reason, snap_status) = last_snapshot(b, id).await;
    assert_eq!(
        (snap_actor.as_str(), reason.as_deref()),
        (actor, Some(RESTORE_FROM_ARCHIVE_REASON)),
        "[{name}] 链末是恢复写的那条快照（v{vno}）"
    );
    assert_eq!(
        (snap_status.as_str(), ev.payload["from_status"].as_str()),
        ("archived", Some("archived")),
        "[{name}] from_status = 同一事务里被快照的旧行状态"
    );
}

/// 归档的 active 行恢复 → active：只翻状态位（与 `modified_at`）——正文 / 标题 / 置顶 / 类型 /
/// scope / 置信度 / 来源与恢复前逐字段相同，归档后改的正文与动过的置顶都还在；`modified_at` 刷新为
/// 恢复时刻（归档后先把这一列直改成很早的时刻，恢复后它晚于那个时刻、且不早于调用前取的时间戳）；
/// `previous` 是调用前那一行的逐字段原样；链上多一条 `restore from archive`、状态 archived 的快照；
/// 事件三键对、actor 取调用方原值（矩阵）。
#[tokio::test]
async fn restore_flips_only_the_status_and_keeps_post_archive_edits_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = archived_row_with_post_archive_edits(b.as_ref()).await;
        // modified_at 直改成很早的时刻：恢复若不刷这一列，下面「晚于它」就钉不住
        set_modified_at_raw(b, h._dir.path(), &m.id, "2000-01-01T00:00:00Z").await;
        let before = b.get_memory_quiet(&m.id).await.unwrap().expect("行在场");
        assert_eq!(
            before.status,
            MemoryStatus::Archived,
            "[{name}] 夹具：归档态"
        );
        assert!(before.pinned, "[{name}] 夹具：归档后置顶已动过");
        assert_eq!(
            before.body, "归档后改的正文：恢复不该撤回它",
            "[{name}] 夹具：归档后正文已改过"
        );
        assert_eq!(
            ts(&before.modified_at),
            ts("2000-01-01T00:00:00Z"),
            "[{name}] 夹具：modified_at 已改成很早的时刻（实得 {}）",
            before.modified_at
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            3,
            "[{name}] 夹具：链上三条"
        );
        assert!(
            !has_vector_row(b.as_ref(), &m.id).await,
            "[{name}] 夹具：没有向量行"
        );

        let called_at = chrono::Utc::now();
        let out = b.restore_archived(&m.id, "human:bob", None).await.unwrap();

        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 回到归档前的 active"
        );
        // 只翻状态位：把前像的状态与 modified_at 换成恢复后的值，应与恢复后的行逐字段相同
        let mut expected = before.clone();
        expected.status = MemoryStatus::Active;
        expected.modified_at = out.memory.modified_at.clone();
        assert_eq!(
            out.memory, expected,
            "[{name}] 正文 / 标题 / 置顶 / 类型 / scope / 置信度 / 来源与恢复前逐字段相同"
        );
        assert!(
            ts(&out.memory.modified_at) > ts(&before.modified_at),
            "[{name}] 恢复刷 modified_at（实得 {}）",
            out.memory.modified_at
        );
        assert!(
            ts(&out.memory.modified_at) >= called_at,
            "[{name}] modified_at 不早于调用前取的时间戳（实得 {}）",
            out.memory.modified_at
        );
        assert_eq!(
            out.previous, before,
            "[{name}] previous = 调用前那一行的逐字段原样"
        );
        assert_eq!(
            out.memory,
            b.get_memory_quiet(&m.id)
                .await
                .unwrap()
                .expect("恢复后行在场"),
            "[{name}] memory = 恢复之后的那一行"
        );
        let chain = b.list_versions(&m.id).await.unwrap();
        assert_eq!(
            chain.len(),
            4,
            "[{name}] 恢复自己进链（实得 {} 条）",
            chain.len()
        );
        assert_eq!(chain[3].0, 4, "[{name}] 链末的快照号");
        assert!(!out.has_vector, "[{name}] 没有向量行：has_vector = false");
        assert_restore_trail(b.as_ref(), name, &m.id, "human:bob", "active").await;
    }
}

/// 这一行有没有向量行（契约面读全量向量；夹具自检用）。
async fn has_vector_row(b: &dyn StoreBackend, id: &str) -> bool {
    b.get_all_vectors()
        .await
        .unwrap()
        .iter()
        .any(|(v_id, _, _)| v_id == id)
}

/// `Restored::has_vector` 如实（事务内一条主键查询）且恢复不动向量行：写了向量行再归档再恢复
/// 是 `true`；恢复前后向量逐位不变（矩阵）。
#[tokio::test]
async fn restore_reports_whether_the_row_has_a_vector_and_leaves_it_alone_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = archived_row(b.as_ref()).await;
        b.upsert_vector(&m.id, 2, &[0.25, 0.75]).await.unwrap();
        let out = b.restore_archived(&m.id, "human:bob", None).await.unwrap();
        assert!(out.has_vector, "[{name}] 有向量行：has_vector = true");
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 回到 active"
        );
        // 再归档一次再恢复（离开归档态只有恢复与回滚两个正门）：仍如实
        b.set_status(&m.id, MemoryStatus::Archived, "human:alice", "再归档", None)
            .await
            .unwrap();
        let out = b
            .restore_archived(&m.id, "human:carol", None)
            .await
            .unwrap();
        assert!(
            out.has_vector,
            "[{name}] 再归档再恢复：has_vector 仍为 true"
        );
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 回到 active"
        );
        let vectors = b.get_all_vectors().await.unwrap();
        let got: Vec<(&str, Vec<f32>)> = vectors
            .iter()
            .map(|(v_id, _, v)| (v_id.as_str(), v.clone()))
            .collect();
        assert_eq!(
            got,
            vec![(m.id.as_str(), vec![0.25, 0.75])],
            "[{name}] 恢复不动向量行"
        );
    }
}

/// 归档时仍在途的提案行恢复 → pending（归档动作自己的快照就是待审行），指针还在；目标行不动；
/// 事件 `to_status` 取恢复后的 pending、不是写死的 active（矩阵）。
#[tokio::test]
async fn an_archived_pending_proposal_row_restores_to_pending_with_its_pointer_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let t = active_target(b.as_ref()).await;
        let p = b
            .propose_memory_edit(&t.id, &patch_of("恢复转移的夹具：被驳回的提案正文"))
            .await
            .unwrap();
        b.set_status(&p.id, MemoryStatus::Archived, "human:rev", "驳回", None)
            .await
            .unwrap();
        assert_eq!(
            b.list_versions(&p.id).await.unwrap().len(),
            1,
            "[{name}] 夹具：链上恰一条归档快照（待审行）"
        );

        let out = b.restore_archived(&p.id, "human:bob", None).await.unwrap();

        assert_eq!(
            out.memory.status,
            MemoryStatus::Pending,
            "[{name}] 回到待审"
        );
        assert_eq!(out.memory.sources, p.sources, "[{name}] 指针还在");
        assert!(
            proposal_kind_of(&out.memory.sources).is_some(),
            "[{name}] 仍读作提案行"
        );
        assert_eq!(
            b.get_memory_quiet(&t.id).await.unwrap(),
            Some(t),
            "[{name}] 目标行全程不动"
        );
        assert_restore_trail(b.as_ref(), name, &p.id, "human:bob", "pending").await;
    }
}

/// 归档的 conflict 行恢复 → conflict（矩阵）。
#[tokio::test]
async fn an_archived_conflict_row_restores_to_conflict_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut seed = nm("恢复转移的夹具：conflict 行的正文");
        seed.status = MemoryStatus::Active;
        let m = b.add_memory(&seed).await.unwrap();
        b.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾", None)
            .await
            .unwrap();
        b.set_status(
            &m.id,
            MemoryStatus::Archived,
            "human:alice",
            "人工归档",
            None,
        )
        .await
        .unwrap();

        let out = b.restore_archived(&m.id, "human:bob", None).await.unwrap();

        assert_eq!(
            out.memory.status,
            MemoryStatus::Conflict,
            "[{name}] 回到 conflict"
        );
        assert_eq!(out.memory.body, m.body, "[{name}] 正文不动");
        assert_restore_trail(b.as_ref(), name, &m.id, "human:bob", "conflict").await;
    }
}

/// 兜底：链上没有更早的非 archived 快照 → 恢复到 active——建行即归档（不进版本链）的行，与建行即
/// 归档、再在归档态编辑两次（链上两条都是 archived 快照）的行都回 active；归档后的编辑照旧保留（矩阵）。
#[tokio::test]
async fn a_row_archived_at_birth_restores_to_active_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut seed = nm("恢复转移的夹具：建行即归档");
        seed.status = MemoryStatus::Archived;
        let m = b.add_memory(&seed).await.unwrap();
        assert!(
            b.list_versions(&m.id).await.unwrap().is_empty(),
            "[{name}] 夹具：链为空"
        );
        let out = b.restore_archived(&m.id, "human:bob", None).await.unwrap();
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 没有 → active"
        );
        assert_restore_trail(b.as_ref(), name, &m.id, "human:bob", "active").await;

        // 全链皆 archived：建行即归档的行在归档态再编辑两次——链上两条都是归档态快照，仍回 active
        let mut seed = nm("恢复转移的夹具：建行即归档、归档态再编辑");
        seed.status = MemoryStatus::Archived;
        let m = b.add_memory(&seed).await.unwrap();
        let row = b.get_memory_quiet(&m.id).await.unwrap().expect("行在场");
        let edited = b
            .update_memory(
                &row.id,
                &NewMemory {
                    body: "归档态改的正文：恢复不该撤回它".into(),
                    ..new_memory_like(&row)
                },
                "human:alice",
                "post-archive edit",
            )
            .await
            .unwrap();
        b.update_memory(
            &edited.id,
            &NewMemory {
                title: Some("归档态改的标题".into()),
                ..new_memory_like(&edited)
            },
            "human:alice",
            "post-archive edit",
        )
        .await
        .unwrap();
        let chain = b.list_versions(&m.id).await.unwrap();
        let statuses: Vec<String> = chain
            .iter()
            .map(|(_, _, _, _, snap)| {
                serde_json::from_str::<serde_json::Value>(snap).expect("快照是 JSON")["status"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            })
            .collect();
        assert_eq!(
            (chain.len(), statuses),
            (2, vec!["archived".to_string(), "archived".to_string()]),
            "[{name}] 夹具：链上两条都是 archived 快照"
        );

        let out = b
            .restore_archived(&m.id, "human:carol", None)
            .await
            .unwrap();

        assert_eq!(
            (
                out.memory.status,
                out.memory.body.as_str(),
                out.memory.title.as_deref()
            ),
            (
                MemoryStatus::Active,
                "归档态改的正文：恢复不该撤回它",
                Some("归档态改的标题")
            ),
            "[{name}] 全链皆 archived → active，归档态的编辑照旧保留"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            3,
            "[{name}] 恢复自己进链"
        );
        assert_restore_trail(b.as_ref(), name, &m.id, "human:carol", "active").await;
    }
}

/// 非 archived 行 → IllegalTransition（文案点名行与实得状态）、零写：不快照、不落事件、行不动
/// （active / pending / conflict 三种矩阵）。
#[tokio::test]
async fn a_non_archived_row_is_refused_with_zero_writes_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        for st in [
            MemoryStatus::Active,
            MemoryStatus::Pending,
            MemoryStatus::Conflict,
        ] {
            let mut seed = nm(&format!("恢复转移的夹具：非归档行 {:?}", st));
            seed.status = st.clone();
            let m = b.add_memory(&seed).await.unwrap();
            let before = b.get_memory_quiet(&m.id).await.unwrap();

            let err = b
                .restore_archived(&m.id, "human:bob", None)
                .await
                .err()
                .unwrap_or_else(|| panic!("[{name}] {:?} 行不应可恢复", st));

            assert!(
                is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
                "[{name}] 应是 IllegalTransition：{err:#}"
            );
            let msg = err.to_string();
            assert!(
                msg.contains(&m.id)
                    && msg.contains(&format!("is {}", st.as_str()))
                    && msg.contains(NOT_ARCHIVED_MARK),
                "[{name}] 文案点名行与实得状态：{msg}"
            );
            assert_eq!(
                b.get_memory_quiet(&m.id).await.unwrap(),
                before,
                "[{name}] 行不动"
            );
            assert!(
                b.list_versions(&m.id).await.unwrap().is_empty(),
                "[{name}] 不快照"
            );
            assert!(
                restored_events(b.as_ref()).await.unwrap().is_empty(),
                "[{name}] 不落事件"
            );
        }

        // 行不在 → NotFound（与两后端的读面同口径）
        let err = b
            .restore_archived("01NOSUCHMEMORY00000000000000", "human:bob", None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 缺行应 NotFound"));
        assert!(
            is(&err, |e| matches!(e, CoreError::NotFound(_))),
            "[{name}] 应是 NotFound：{err:#}"
        );
    }
}

/// 已应用的提案行不可恢复：IllegalTransition（文案点名「要再改就新提一条」）、行 / 版本链 /
/// 事件都不动、目标行不动（矩阵）。
#[tokio::test]
async fn an_applied_proposal_row_is_not_restorable_across_backends() {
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
            .restore_archived(&p.id, "human:bob", None)
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 已应用的提案行不应可恢复"));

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
            restored_events(b.as_ref()).await.unwrap().is_empty(),
            "[{name}] 不落事件"
        );
        assert_eq!(
            b.get_memory_quiet(&target.id).await.unwrap(),
            Some(target),
            "[{name}] 目标行全程不动"
        );
    }
}

/// 前置条件：期望值 = 行锁之后链上的最新快照号 → 恢复照常；过期 → Stale（文案带期望值与实得值）、
/// 行 / 版本链 / 事件都不动；不带期望值不比对（矩阵）。
#[tokio::test]
async fn a_stale_latest_version_takes_the_restore_down_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = archived_row_with_post_archive_edits(b.as_ref()).await;
        let row = b.get_memory_quiet(&m.id).await.unwrap();
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            3,
            "[{name}] 夹具：链上三条"
        );

        // 过期：声明的仍是动置顶之前那条链的最新号
        let err = b
            .restore_archived(&m.id, "human:carol", Some(2))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 过期的期望值应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::Stale(_))),
            "[{name}] 应是 Stale：{err:#}"
        );
        let msg = err.to_string();
        assert!(
            msg.contains(&m.id)
                && msg.contains(STALE_MARK)
                && msg.contains("latest version is 3, expected 2"),
            "[{name}] 文案带实得值与期望值：{msg}"
        );
        assert_eq!(
            b.get_memory_quiet(&m.id).await.unwrap(),
            row,
            "[{name}] 行不动"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            3,
            "[{name}] 版本链不动"
        );
        assert!(
            restored_events(b.as_ref()).await.unwrap().is_empty(),
            "[{name}] 不落事件"
        );

        // 相符
        let out = b
            .restore_archived(&m.id, "human:carol", Some(3))
            .await
            .unwrap_or_else(|e| panic!("[{name}] 期望值相符则恢复：{e:#}"));
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 期望值相符则恢复"
        );
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            4,
            "[{name}] 恢复自己进链"
        );
        assert_eq!(
            restored_events(b.as_ref()).await.unwrap().len(),
            1,
            "[{name}] 恰落一条"
        );

        // 再归档一次（链上五条）：刚才的期望值现在过期；链为空时声明的 0 也过期（最新是 4）
        b.set_status(&m.id, MemoryStatus::Archived, "human:alice", "再归档", None)
            .await
            .unwrap();
        for stale in [4, 0] {
            let err = b
                .restore_archived(&m.id, "human:carol", Some(stale))
                .await
                .err()
                .unwrap_or_else(|| panic!("[{name}] 过期的期望值 {stale} 应被拒"));
            assert!(
                is(&err, |e| matches!(e, CoreError::Stale(_))),
                "[{name}] 应是 Stale：{err:#}"
            );
        }
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            5,
            "[{name}] 版本链不动"
        );
        // 相符的 0（新行、链为空时）：建行即归档的行恢复到 active，期望 0 就是它的最新号
        let mut seed = nm("恢复转移的夹具：期望 0 的那一行");
        seed.status = MemoryStatus::Archived;
        let fresh = b.add_memory(&seed).await.unwrap();
        let out = b
            .restore_archived(&fresh.id, "human:carol", Some(0))
            .await
            .unwrap_or_else(|e| panic!("[{name}] 链为空时期望 0 相符：{e:#}"));
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 期望 0 相符则恢复"
        );

        // 不带期望值：不比对（链上五条、最新是 5）
        let out = b
            .restore_archived(&m.id, "human:carol", None)
            .await
            .unwrap_or_else(|e| panic!("[{name}] 不带期望值照常恢复：{e:#}"));
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 不带期望值照常恢复"
        );
    }
}

/// 视图过期且行已应用：先答 Stale（让调用方重读），期望值相符才答终局守卫的 IllegalTransition
/// （矩阵；钉次序）。
#[tokio::test]
async fn a_stale_view_is_answered_before_the_final_guard_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let (p, _) = applied_proposal(b.as_ref()).await;
        let err = b
            .restore_archived(&p.id, "human:bob", Some(9))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 过期的期望值应被拒"));
        assert!(
            is(&err, |e| matches!(e, CoreError::Stale(_))),
            "[{name}] 视图过期先答 Stale：{err:#}"
        );
        let err = b
            .restore_archived(&p.id, "human:bob", Some(1))
            .await
            .err()
            .unwrap_or_else(|| panic!("[{name}] 已应用的提案行不应可恢复"));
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
            restored_events(b.as_ref()).await.unwrap().is_empty(),
            "[{name}] 不落事件"
        );
    }
}

/// 链上有解不出的快照（库里的数据坏了，不是请求写错）：缺 `status` 键、状态串未知、不是 JSON
/// 三种都答裸服务端错误——不是 `Invalid`（400）/ `Stale` / `IllegalTransition` 任何一种——行、
/// 版本链、事件都不动；坏快照在链上的位置不论（归档态的那条、本该当目标的那条；矩阵）。
#[tokio::test]
async fn a_corrupt_snapshot_in_the_chain_takes_the_restore_down_as_a_server_error_across_backends()
{
    let h = harness().await;
    for (name, b) in &h.cases {
        for (version_no, set_expr, mark) in [
            // 归档态的 v2：status 键被抹掉
            (
                2,
                "replace(snapshot, '\"status\":\"', '\"status_x\":\"')",
                "version snapshot has no status",
            ),
            // 归档态的 v2：状态串不是四个状态之一
            (
                2,
                "replace(snapshot, '\"status\":\"archived\"', '\"status\":\"bogus\"')",
                "unknown memory status",
            ),
            // 本该当目标的 v1（归档前的 active 行）：整条不是 JSON
            (1, "'not json'", "parse version snapshot"),
        ] {
            let m = archived_row_with_post_archive_edits(b.as_ref()).await;
            rewrite_snapshot(b, h._dir.path(), set_expr, &m.id, version_no).await;
            let row = b.get_memory_quiet(&m.id).await.unwrap();
            assert_eq!(
                b.list_versions(&m.id).await.unwrap().len(),
                3,
                "[{name}] 夹具：链上三条"
            );

            let err = b
                .restore_archived(&m.id, "human:bob", None)
                .await
                .err()
                .unwrap_or_else(|| panic!("[{name}] v{version_no} 坏成 {set_expr}：恢复不应成功"));

            assert!(
                err.downcast_ref::<CoreError>().is_none(),
                "[{name}] v{version_no}：数据坏了答服务端错误，不是任何 CoreError（REST 500）：{err:#}"
            );
            assert!(
                format!("{err:#}").contains(mark),
                "[{name}] v{version_no}：文案点名坏在哪一步（应含 {mark:?}）：{err:#}"
            );
            assert_eq!(
                b.get_memory_quiet(&m.id).await.unwrap(),
                row,
                "[{name}] v{version_no} 行不动"
            );
            assert_eq!(
                b.list_versions(&m.id).await.unwrap().len(),
                3,
                "[{name}] v{version_no} 版本链不动（被拒的恢复不快照）"
            );
            assert!(
                restored_events(b.as_ref()).await.unwrap().is_empty(),
                "[{name}] v{version_no} 不落事件"
            );
        }
    }
}

// ---- 事件写不进去则整个恢复失败（DDL 型用例：sqlite 臂临时库、pg 臂独立新库） ----

/// 独立新库上的用例体不 panic——不成立以 `Err` 返回，库由调用方收尾。
type R<T> = Result<T, String>;

macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if !$cond {
            return Err(format!($($arg)*));
        }
    };
}

/// DDL 型用例直连底账的句柄：sqlite 是库文件路径，pg 是独立新库上的连接池。
enum Raw {
    Sqlite(std::path::PathBuf),
    Pg(sqlx::PgPool),
}

impl Raw {
    /// 逐条执行，不成立以 `Err` 返回。
    async fn run(&self, stmts: &[&str]) -> R<()> {
        match self {
            Raw::Sqlite(path) => {
                let conn = rusqlite::Connection::open(path).map_err(|e| format!("open: {e}"))?;
                for s in stmts {
                    conn.execute_batch(s).map_err(|e| format!("{s}: {e}"))?;
                }
            }
            Raw::Pg(pool) => {
                for s in stmts {
                    sqlx::query(s)
                        .execute(pool)
                        .await
                        .map_err(|e| format!("{s}: {e}"))?;
                }
            }
        }
        Ok(())
    }
}

/// 拒绝触发器的报错标记。
const DENY_MARK: &str = "lt deny memories.restored";
const SQLITE_DENY_ON: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_deny_restored",
    "CREATE TRIGGER lt_deny_restored BEFORE INSERT ON events \
     WHEN NEW.kind = 'memories.restored' \
     BEGIN SELECT RAISE(ABORT, 'lt deny memories.restored'); END",
];
const SQLITE_DENY_OFF: &[&str] = &["DROP TRIGGER IF EXISTS lt_deny_restored"];
const PG_DENY_ON: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_deny_restored ON events",
    "DROP FUNCTION IF EXISTS lt_deny_restored()",
    "CREATE FUNCTION lt_deny_restored() RETURNS trigger LANGUAGE plpgsql AS $$ \
     BEGIN RAISE EXCEPTION 'lt deny memories.restored'; END $$",
    "CREATE TRIGGER lt_deny_restored BEFORE INSERT ON events FOR EACH ROW \
     WHEN (NEW.kind = 'memories.restored') EXECUTE FUNCTION lt_deny_restored()",
];
const PG_DENY_OFF: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_deny_restored ON events",
    "DROP FUNCTION IF EXISTS lt_deny_restored()",
];
/// 提交失败的报错标记（两后端各自的机制报出来的话）。
const SQLITE_COMMIT_MARK: &str = "FOREIGN KEY constraint failed";
const PG_COMMIT_MARK: &str = "lt forced commit failure";
/// sqlite：带延迟外键的探针表 + `AFTER UPDATE ON memories` 触发器往里插一行悬空引用
/// （提交时才报外键）。pg：提交时才触发的延迟约束触发器。
const SQLITE_FAIL_ON: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_fail_commit",
    "DROP TABLE IF EXISTS lt_fail_commit_probe",
    "CREATE TABLE lt_fail_commit_probe (mem TEXT REFERENCES memories(id) \
     DEFERRABLE INITIALLY DEFERRED)",
    "CREATE TRIGGER lt_fail_commit AFTER UPDATE ON memories \
     BEGIN INSERT INTO lt_fail_commit_probe (mem) VALUES ('lt_fail_commit_missing'); END",
];
const SQLITE_FAIL_OFF: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_fail_commit",
    "DROP TABLE IF EXISTS lt_fail_commit_probe",
];
const PG_FAIL_ON: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_fail_commit ON memories",
    "DROP FUNCTION IF EXISTS lt_fail_commit()",
    "CREATE FUNCTION lt_fail_commit() RETURNS trigger LANGUAGE plpgsql AS $$ \
     BEGIN RAISE EXCEPTION 'lt forced commit failure'; END $$",
    "CREATE CONSTRAINT TRIGGER lt_fail_commit AFTER UPDATE ON memories \
     DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION lt_fail_commit()",
];
const PG_FAIL_OFF: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_fail_commit ON memories",
    "DROP FUNCTION IF EXISTS lt_fail_commit()",
];

/// events 表上拒绝 `memories.restored` 的触发器（装 / 拆，只拒这一个 kind）。
async fn deny_restored(raw: &Raw, on: bool) -> R<()> {
    raw.run(match (raw, on) {
        (Raw::Sqlite(_), true) => SQLITE_DENY_ON,
        (Raw::Sqlite(_), false) => SQLITE_DENY_OFF,
        (Raw::Pg(_), true) => PG_DENY_ON,
        _ => PG_DENY_OFF,
    })
    .await
}

/// 让提交在最后一步失败（装 / 拆）；装上时返回该后端的报错标记。
async fn fail_at_commit(raw: &Raw, on: bool) -> R<&'static str> {
    let (mark, stmts) = match (raw, on) {
        (Raw::Sqlite(_), true) => (SQLITE_COMMIT_MARK, SQLITE_FAIL_ON),
        (Raw::Sqlite(_), false) => ("", SQLITE_FAIL_OFF),
        (Raw::Pg(_), true) => (PG_COMMIT_MARK, PG_FAIL_ON),
        _ => ("", PG_FAIL_OFF),
    };
    raw.run(stmts).await?;
    Ok(mark)
}

/// 事件写不进去则整个恢复不发生：恢复答错（出自被拒的事件写入）、行与版本链不动、
/// 不落事件，别的事件照写；撤掉触发器后同一次恢复成功。
async fn denied_body(b: &dyn StoreBackend, raw: &Raw) -> R<()> {
    let m = archived_row(b).await;
    deny_restored(raw, true).await?;
    // 触发器装着的时候只取数、不断言：断言留到拆掉触发器、跑完对照臂之后——中途 return 不把触发器留在库里
    let before = b.get_memory_quiet(&m.id).await.map_err(why);
    let out = b
        .restore_archived(&m.id, "human:bob", None)
        .await
        .map_err(why);
    let after = b.get_memory_quiet(&m.id).await.map_err(why);
    let versions = b.list_versions(&m.id).await.map_err(why);
    let events = restored_events(b).await.map_err(why);
    let other = b
        .append_event(&NewEvent {
            kind: "probe.restore-audit".into(),
            actor: "probe".into(),
            payload: serde_json::json!({ "n": 1 }),
        })
        .await
        .map_err(why);
    deny_restored(raw, false).await?;
    let again = b
        .restore_archived(&m.id, "human:bob", None)
        .await
        .map_err(why);
    let again_events = restored_events(b).await.map_err(why);

    let err = match out {
        Ok(out) => {
            return Err(format!(
                "事件被拒时恢复必须失败，实得 Ok（状态 {}）",
                out.memory.status.as_str()
            ));
        }
        Err(e) => e,
    };
    ensure!(err.contains(DENY_MARK), "失败应出自被拒的事件写入：{err}");
    let (before, after) = (before?, after?);
    ensure!(before.is_some(), "夹具：行在场");
    ensure!(
        after == before,
        "行不动（恢复前 {before:?}，实得 {after:?}）"
    );
    let versions = versions?;
    ensure!(
        versions.len() == 1,
        "版本链不动（实得 {} 条）",
        versions.len()
    );
    let events = events?;
    ensure!(events.is_empty(), "不落事件（实得 {} 条）", events.len());
    other?;
    let again = again?;
    ensure!(
        again.memory.status == MemoryStatus::Active,
        "撤掉触发器后同一次恢复成功（实得 {}）",
        again.memory.status.as_str()
    );
    let again_events = again_events?;
    ensure!(
        again_events.len() == 1,
        "撤掉触发器后恢复落一条（实得 {} 条）",
        again_events.len()
    );
    Ok(())
}

/// 恢复没提交则事件不落：提交那一步才失败的恢复答错、行与版本链不动、事务内写的
/// 事件随事务回滚；撤掉之后同一次恢复成功。
async fn commit_fail_body(b: &dyn StoreBackend, raw: &Raw) -> R<()> {
    let m = archived_row(b).await;
    let mark = fail_at_commit(raw, true).await?;
    let before = b.get_memory_quiet(&m.id).await.map_err(why);
    let out = b
        .restore_archived(&m.id, "human:bob", None)
        .await
        .map_err(why);
    let after = b.get_memory_quiet(&m.id).await.map_err(why);
    let versions = b.list_versions(&m.id).await.map_err(why);
    let events = restored_events(b).await.map_err(why);
    fail_at_commit(raw, false).await?;
    let again = b
        .restore_archived(&m.id, "human:bob", None)
        .await
        .map_err(why);
    let again_events = restored_events(b).await.map_err(why);

    let err = match out {
        Ok(_) => return Err("提交失败时恢复必须失败".into()),
        Err(e) => e,
    };
    ensure!(
        err.contains(mark),
        "失败应出自提交那一步（标记 {mark:?}）：{err}"
    );
    let (before, after) = (before?, after?);
    ensure!(before.is_some(), "夹具：行在场");
    ensure!(
        after == before,
        "行不动（恢复前 {before:?}，实得 {after:?}）"
    );
    let versions = versions?;
    ensure!(
        versions.len() == 1,
        "版本链不动（实得 {} 条）",
        versions.len()
    );
    let events = events?;
    ensure!(
        events.is_empty(),
        "事务内写的事件随事务回滚（实得 {} 条）",
        events.len()
    );
    let again = again?;
    ensure!(
        again.memory.status == MemoryStatus::Active,
        "撤掉之后同一次恢复成功（实得 {}）",
        again.memory.status.as_str()
    );
    let again_events = again_events?;
    ensure!(
        again_events.len() == 1,
        "撤掉之后恢复落一条（实得 {} 条）",
        again_events.len()
    );
    Ok(())
}

/// DDL 型用例的 sqlite 臂：临时目录里的一座库（目录活到用例结束）。
fn sqlite_arm() -> (tempfile::TempDir, SqliteStore, Raw) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lingtai.db");
    let store = SqliteStore::open_with_dims(&db, 2).unwrap();
    (dir, store, Raw::Sqlite(db))
}

/// DDL 型用例的 pg 臂：**独立新库**——触发器是 DDL，不落在共享测试库上；`finish` 收尾。
/// 进程若在窗口里被杀则留一个残库，不污染别的用例。
struct FreshPg {
    pg: PgStore,
    raw: Raw,
    admin: sqlx::PgPool,
    db: String,
}

impl FreshPg {
    /// 用例体的结果先取走、再收尾、最后才断言。
    async fn finish(self) {
        let Self { admin, db, pg, .. } = self;
        drop(pg);
        sqlx::query(&format!("DROP DATABASE {db} WITH (FORCE)"))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
    }
}

/// 建独立新库；DSN 未设 → `None`（这一臂跳过）。
async fn pg_arm(tag: &str) -> Option<FreshPg> {
    let base = std::env::var("LINGTAI_TEST_PG_DSN").ok()?;
    let admin = sqlx::PgPool::connect(&base).await.unwrap();
    let (db, dsn) = super::pg_connect::fresh_db(&admin, &base, tag).await;
    let pg = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    Some(FreshPg {
        pg,
        raw: Raw::Pg(raw),
        admin,
        db,
    })
}

/// 事件写不进去则整个恢复不发生（矩阵；pg 臂在独立新库上）。用例体的错误带臂标签——
/// 两臂跑的是同一段体，失败在哪一臂只能从消息上分。
#[tokio::test]
async fn a_rejected_restored_event_takes_the_whole_restore_down_across_backends() {
    let (_dir, store, raw) = sqlite_arm();
    denied_body(&store, &raw)
        .await
        .map_err(|e| format!("[sqlite] {e}"))
        .unwrap();
    let Some(fresh) = pg_arm("rsdeny").await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，拒绝事件的 PG 臂跳过");
        return;
    };
    let outcome = denied_body(&fresh.pg, &fresh.raw).await;
    fresh.finish().await;
    outcome.map_err(|e| format!("[pg] {e}")).unwrap();
}

/// 恢复没提交则事件不落（矩阵；pg 臂在独立新库上）。
#[tokio::test]
async fn a_restore_that_fails_at_commit_leaves_no_event_across_backends() {
    let (_dir, store, raw) = sqlite_arm();
    commit_fail_body(&store, &raw)
        .await
        .map_err(|e| format!("[sqlite] {e}"))
        .unwrap();
    let Some(fresh) = pg_arm("rscommit").await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，提交失败的 PG 臂跳过");
        return;
    };
    let outcome = commit_fail_body(&fresh.pg, &fresh.raw).await;
    fresh.finish().await;
    outcome.map_err(|e| format!("[pg] {e}")).unwrap();
}

// ---- 事件写序锁域：恢复等行锁有上限、归档判定在行锁之下读 ----

/// 等行锁的上限到点时 PostgreSQL 的原话。
const LOCK_TIMEOUT_MARK: &str = "canceling statement due to lock timeout";

/// 恢复等行锁有上限：被别的会话扣住的行锁挡住时，恢复在 `EVENT_LOCK_ROW_WAIT_MS` 之后答错
/// （行 / 版本链 / 事件都不动）并放开事件写序锁——同进程别的事件写入不再跟着挂；行锁放开后
/// 同一次恢复成功。只有 PG 有行锁等待（SQLite 的写入整体串行）。
#[tokio::test]
async fn a_restore_waiting_on_a_row_lock_gives_up_and_frees_the_event_lock_on_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，等行锁上限用例跳过");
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

    let before = case.store.get_memory_quiet(&m.id).await.unwrap();
    // 预算远宽于等锁上限：恢复必须在上限之内自己答错，而不是在这里被掐掉
    let budget = std::time::Duration::from_millis(EVENT_LOCK_ROW_WAIT_MS * 4);
    let started = std::time::Instant::now();
    let out = tokio::time::timeout(
        budget,
        case.store.restore_archived(&m.id, "human:bob", None),
    )
    .await;
    let waited = started.elapsed();
    // 先放行再断言：不留扣着行锁的事务
    hold.rollback().await.unwrap();
    let out = match out {
        Ok(out) => out.map_err(why),
        Err(_) => panic!(
            "恢复应在等锁上限（{EVENT_LOCK_ROW_WAIT_MS} 毫秒）之内答错—— \
             它在行锁上没有上限，事件写序锁跟着一直被持有"
        ),
    };
    let err = match out {
        Ok(out) => panic!(
            "行锁被扣住时恢复不应成功（实得 Ok，状态 {}）",
            out.memory.status.as_str()
        ),
        Err(e) => e,
    };
    assert!(
        waited.as_millis() as u64 + 250 >= EVENT_LOCK_ROW_WAIT_MS,
        "答错不该早于等锁上限（实得 {} 毫秒）——实得的错误：{err}",
        waited.as_millis()
    );
    assert!(err.contains(LOCK_TIMEOUT_MARK), "失败应出自等锁上限：{err}");
    let after = case.store.get_memory_quiet(&m.id).await.unwrap();
    assert_eq!(after, before, "行不动");
    assert_eq!(
        case.store.list_versions(&m.id).await.unwrap().len(),
        1,
        "版本链不动"
    );
    assert!(
        restored_events(&case.store).await.unwrap().is_empty(),
        "不落事件"
    );

    // 事件写序锁已放开：同进程别的事件写入不再等它
    let probe = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        case.store.append_event(&NewEvent {
            kind: "probe.restore-lock-timeout".into(),
            actor: "probe".into(),
            payload: serde_json::json!({ "n": 1 }),
        }),
    )
    .await;
    assert!(
        probe.is_ok(),
        "恢复答错之后事件写序锁应已放开（别的事件写入 2 秒内返回）"
    );

    // 行锁放开后同一次恢复成功
    let again = case
        .store
        .restore_archived(&m.id, "human:bob", None)
        .await
        .unwrap();
    assert_eq!(again.memory.status, MemoryStatus::Active);
    assert_eq!(
        restored_events(&case.store).await.unwrap().len(),
        1,
        "恢复恰落一条"
    );
    raw.close().await;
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

/// 等到至少一个别的会话排在这一行的行锁上——**会话专属**的判定：数的是等持锁事务的 xid、或等
/// 该行 tuple 锁的 pid（行锁排队是两级的——队首拿住 tuple 锁、等持锁事务的 xid，其余排在 tuple
/// 锁上），不按 `pg_stat_activity` 的语句文本（同实例任何等锁会话都算）。`deadline` 内没等到回 false。
async fn a_session_waits_on_this_row(
    hold: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page: i64,
    tuple: i16,
    deadline: std::time::Instant,
) -> bool {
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
        if waiting >= 1 {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// 归档判定在行锁之下读：恢复被挡在 `SELECT … FOR UPDATE` 上期间，持锁方把状态改成 conflict
/// 再提交——放行后恢复答 IllegalTransition（行已不在归档态）、什么都不写；不是拿锁前读到的
/// archived 放行。只有 PG 有这段交错（行锁）：SQLite 的恢复整段在连接锁里。
#[tokio::test]
async fn the_archived_check_reads_the_row_under_the_lock_on_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，行锁交错用例跳过");
        return;
    };
    let m = archived_row(&case.store).await;
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    let (page, tuple) = ctid_parts(&lock_ctid(&mut hold, &m.id).await);

    let store = case.store.clone();
    let id = m.id.clone();
    let rs = tokio::spawn(async move { store.restore_archived(&id, "human:bob", None).await });
    // 等恢复真的排在这一行的行锁上。预算按墙钟计，比恢复事务自己的等锁上限短——持锁方一定在
    // 恢复撞上上限之前放行
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_millis(EVENT_LOCK_ROW_WAIT_MS - 500);
    let blocked = a_session_waits_on_this_row(&mut hold, page, tuple, deadline).await;
    // 先放行再断言：被挡的恢复无论如何都要走完，不留悬挂任务
    sqlx::query("UPDATE memories SET status = 'conflict' WHERE id = $1")
        .bind(&m.id)
        .execute(&mut *hold)
        .await
        .unwrap();
    hold.commit().await.unwrap();
    let out = rs.await.unwrap();

    assert!(blocked, "恢复应排在这一行的行锁上——交错没有成立");
    let err = match out {
        Ok(out) => panic!(
            "持锁方已把行改成 conflict，恢复不应成功（实得 Ok，状态 {}）",
            out.memory.status.as_str()
        ),
        Err(e) => e,
    };
    assert!(
        is(&err, |e| matches!(e, CoreError::IllegalTransition(_))),
        "应是 IllegalTransition：{err:#}"
    );
    assert!(
        err.to_string().contains("is conflict") && err.to_string().contains(NOT_ARCHIVED_MARK),
        "文案点名实得状态 conflict：{err:#}"
    );
    let after = case.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    assert_eq!(
        after.status,
        MemoryStatus::Conflict,
        "行仍是持锁方改过的 conflict"
    );
    assert_eq!(
        case.store.list_versions(&m.id).await.unwrap().len(),
        1,
        "版本链只有归档那一条（被拒的恢复不快照）"
    );
    assert!(
        restored_events(&case.store).await.unwrap().is_empty(),
        "不落事件"
    );
    raw.close().await;
}
