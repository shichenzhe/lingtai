//! 置顶位（`memories.pinned`）的双后端等价矩阵：插入缺省、更新两态、
//! 定点状态变更不冲位、快照第 14 键与回滚、PG 结构自愈。

use super::harness::*;
use crate::backend::MemoryOrder;
use crate::pg::{Bm25Backend, PG_GUARD, PG_SCHEMA_VERSION, PgStore};
use lingtai_types::model::CoreError;
use lingtai_types::model::MemoryStatus;
use sqlx::Row;

/// 插入缺省不置顶；`update_memory` 传 `None` 保留现值、传 `Some` 置值。
#[tokio::test]
async fn pinned_insert_default_and_update_two_states() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("置顶前的正文")).await.unwrap();
        assert!(!m.pinned, "[{name}] 插入缺省不置顶");

        let v2 = nm("只改正文，置顶位不传");
        let m2 = b
            .update_memory(&m.id, &v2, "human:hjx", "edit")
            .await
            .unwrap();
        assert!(!m2.pinned, "[{name}] None 不无中生有");

        let mut v3 = nm("置顶后的正文");
        v3.pinned = Some(true);
        let m3 = b
            .update_memory(&m.id, &v3, "human:hjx", "pin")
            .await
            .unwrap();
        assert!(m3.pinned, "[{name}] Some(true) 置顶");

        let v4 = nm("置顶行上只改正文");
        let m4 = b
            .update_memory(&m.id, &v4, "human:hjx", "edit")
            .await
            .unwrap();
        assert!(m4.pinned, "[{name}] 改正文不动置顶位");

        let mut v5 = nm("取消置顶后的正文");
        v5.pinned = Some(false);
        let m5 = b
            .update_memory(&m.id, &v5, "human:hjx", "unpin")
            .await
            .unwrap();
        assert!(!m5.pinned, "[{name}] Some(false) 取消置顶");
    }
}

/// 显式置顶的新行落库即置顶；`set_status` 只动状态列，置顶位原样。
#[tokio::test]
async fn pinned_survives_status_changes() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut v = nm("带置顶写入的新行");
        v.pinned = Some(true);
        v.status = MemoryStatus::Active;
        let m = b.add_memory(&v).await.unwrap();
        assert!(m.pinned, "[{name}] 插入时置顶");

        b.set_status(&m.id, MemoryStatus::Conflict, "dream", "test", None)
            .await
            .unwrap();
        let got = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert!(got.pinned, "[{name}] 置 conflict 不冲置顶位");

        b.set_status(&m.id, MemoryStatus::Active, "human:hjx", "test", None)
            .await
            .unwrap();
        let got = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(got.status, MemoryStatus::Active, "[{name}] 恢复 active");
        assert!(got.pinned, "[{name}] 恢复 active 后置顶位还在");
    }
}

/// 人审通过置顶行上的提案（edit 改正文、deprecate 置 conflict）：应用只动
/// 正文 / 状态，置顶位保留。
#[tokio::test]
async fn pinned_survives_proposal_apply() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut v = nm("提案之前的置顶正文");
        v.status = MemoryStatus::Active;
        v.pinned = Some(true);
        let m = b.add_memory(&v).await.unwrap();

        let edit = b
            .propose_memory_edit(&m.id, &patch_of("人审通过后改写的正文"))
            .await
            .unwrap();
        let applied = b
            .apply_memory_proposal(&edit.id, "human:hjx", "approved", None, None)
            .await
            .unwrap();
        assert_eq!(applied.body, "人审通过后改写的正文", "[{name}] edit 已应用");
        assert_eq!(
            applied.status,
            MemoryStatus::Active,
            "[{name}] edit 不动状态"
        );
        assert!(applied.pinned, "[{name}] edit 应用后置顶位保留");

        let deprecate = b
            .propose_memory_deprecation(&m.id, "内容过时")
            .await
            .unwrap();
        let applied = b
            .apply_memory_proposal(&deprecate.id, "human:hjx", "approved", None, None)
            .await
            .unwrap();
        assert_eq!(
            applied.status,
            MemoryStatus::Conflict,
            "[{name}] deprecate 已应用"
        );
        assert!(applied.pinned, "[{name}] deprecate 应用后置顶位保留");
    }
}

/// 版本快照第 14 键 `pinned`：as-of 取快照里的值；回滚按快照还原。
#[tokio::test]
async fn pinned_snapshot_rollback_and_as_of() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b.add_memory(&nm("第一版正文：未置顶")).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        let mut v2 = nm("第二版正文：置顶");
        v2.pinned = Some(true);
        b.update_memory(&m.id, &v2, "human:hjx", "pin")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        let mut v3 = nm("第三版正文：取消置顶");
        v3.pinned = Some(false);
        b.update_memory(&m.id, &v3, "human:hjx", "unpin")
            .await
            .unwrap();

        let vers = b.list_versions(&m.id).await.unwrap();
        assert_eq!(vers.len(), 2, "[{name}] 两次更新两条快照");
        let snap2: serde_json::Value = serde_json::from_str(&vers[1].4).unwrap();
        assert_eq!(snap2.as_object().unwrap().len(), 14, "[{name}] 快照 14 键");
        assert_eq!(snap2["pinned"], true, "[{name}] 第 14 键是置顶位");

        let at = |i: usize| {
            chrono::DateTime::parse_from_rfc3339(&vers[i].3)
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        let before = |t: chrono::DateTime<chrono::Utc>| {
            (t - chrono::TimeDelta::milliseconds(1))
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        let (got, _) = b
            .get_memory_as_of(&m.id, &before(at(0)))
            .await
            .unwrap()
            .unwrap();
        assert!(!got.pinned, "[{name}] 第一版快照之前：未置顶");
        let (got, _) = b
            .get_memory_as_of(&m.id, &before(at(1)))
            .await
            .unwrap()
            .unwrap();
        assert!(got.pinned, "[{name}] 第二版快照之前：已置顶");

        let restored = b
            .rollback_memory(&m.id, 1, "human:hjx", None)
            .await
            .unwrap();
        assert!(!restored.memory.pinned, "[{name}] 回滚到第 1 版：未置顶");
        let restored = b
            .rollback_memory(&m.id, 2, "human:hjx", None)
            .await
            .unwrap();
        assert!(restored.memory.pinned, "[{name}] 回滚到第 2 版：置顶还原");
    }
}

/// v31 结构自愈（PG 臂）：版本账已记 31 但 `memories.pinned` 被 DROP
/// → 重连探针重放补列；版本账不动，存量行取缺省 false。
#[tokio::test]
async fn pg_pinned_v31_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v31 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        let mut v = nm("自愈前写入的置顶行");
        v.pinned = Some(true);
        s.add_memory(&v).await.unwrap();
        sqlx::query("ALTER TABLE memories DROP COLUMN pinned")
            .execute(&s.pool)
            .await
            .unwrap();
    }
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v31 残态库重连应走探针自愈而非报错");
    let healed: bool = sqlx::query_scalar("SELECT pinned FROM memories")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    assert!(!healed, "补列取缺省：旧行不被回填");
    let ver_row = sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    assert_eq!(
        ver_row.try_get::<i64, _>(0).unwrap(),
        PG_SCHEMA_VERSION,
        "自愈不动版本账（max）"
    );
    assert_eq!(ver_row.try_get::<i64, _>(1).unwrap(), 1, "自愈不重复记账");
    drop(s2);
}

/// 列表与计数认 `pinned` 谓词，与 status 过滤叠加；缺省不过滤。
#[tokio::test]
async fn pinned_filter_in_list_and_count() {
    let h = harness().await;
    for (name, b) in &h.cases {
        for (body, pinned) in [("置顶甲", true), ("置顶乙", true), ("未置顶", false)] {
            let mut v = nm(body);
            v.pinned = Some(pinned);
            v.status = MemoryStatus::Active;
            b.add_memory(&v).await.unwrap();
        }
        let mut pending = nm("待审的置顶行");
        pending.pinned = Some(true);
        b.add_memory(&pending).await.unwrap();

        let active = MemoryStatus::Active;
        let listed = b
            .list_memories_ranged(
                None,
                Some(&active),
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                Some(true),
                MemoryOrder::CreatedAtAsc,
                10,
                0,
            )
            .await
            .unwrap();
        let mut bodies: Vec<&str> = listed.iter().map(|m| m.body.as_str()).collect();
        bodies.sort_unstable();
        assert_eq!(
            bodies,
            ["置顶乙", "置顶甲"],
            "[{name}] 置顶且 active 的两条"
        );
        assert_eq!(
            b.count_memories_ranged(
                None,
                Some(&active),
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                Some(true),
                None
            )
            .await
            .unwrap(),
            2,
            "[{name}] 计数同栈"
        );
        let unpinned = b
            .list_memories_ranged(
                None,
                Some(&active),
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                Some(false),
                MemoryOrder::CreatedAtAsc,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(unpinned.len(), 1, "[{name}] pinned=false 取另一边");
        let all = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                false,
                None,
                MemoryOrder::CreatedAtAsc,
                10,
                0,
            )
            .await
            .unwrap();
        assert_eq!(all.len(), 4, "[{name}] 缺省不过滤");
    }
}

/// 应用提案的置顶前置条件（知情确认）：`Some(x)` 与目标现值不符 →
/// `Stale`，提案与目标都不动、无快照残留；相符即应用；`None` = 不比对
/// （置顶目标上人工批准的既有路径）。
#[tokio::test]
async fn apply_precondition_checks_target_pinned() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = b
            .add_memory(&nm("前置条件验证之前的原始正文"))
            .await
            .unwrap();
        b.set_status(&m.id, MemoryStatus::Active, "human:hjx", "activate", None)
            .await
            .unwrap();
        // 激活本身就落一条版本快照——「判负零副作用」比的是版本数不变
        let vers_before = b.list_versions(&m.id).await.unwrap().len();

        // 未置顶目标 × 期望已置顶 → Stale，零副作用
        let edit = b
            .propose_memory_edit(&m.id, &patch_of("前置条件通过后改写的正文"))
            .await
            .unwrap();
        let err = b
            .apply_memory_proposal(&edit.id, "human:hjx", "approved", Some(true), None)
            .await
            .expect_err("期望不符应拒");
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))),
            "[{name}] 期望不符 → Stale：{err}"
        );
        let still = b.get_memory_quiet(&edit.id).await.unwrap().unwrap();
        assert_eq!(
            still.status,
            MemoryStatus::Pending,
            "[{name}] 提案仍 pending"
        );
        let target = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(target.body, m.body, "[{name}] 目标正文不动");
        assert_eq!(
            b.list_versions(&m.id).await.unwrap().len(),
            vers_before,
            "[{name}] 判负无快照残留"
        );

        // 相符（期望未置顶 × 目标未置顶）→ 应用
        let applied = b
            .apply_memory_proposal(&edit.id, "human:hjx", "approved", Some(false), None)
            .await
            .unwrap();
        assert_eq!(
            applied.body, "前置条件通过后改写的正文",
            "[{name}] 相符即应用"
        );
        assert!(!applied.pinned, "[{name}] 目标仍未置顶");

        // 置顶目标：None = 不比对（人工批准的既有路径）→ 应用
        let mut v = nm("置顶之后的原始正文");
        v.pinned = Some(true);
        v.status = MemoryStatus::Active;
        let pinned = b.add_memory(&v).await.unwrap();
        let edit2 = b
            .propose_memory_edit(&pinned.id, &patch_of("置顶目标上的人工批准正文"))
            .await
            .unwrap();
        let applied = b
            .apply_memory_proposal(&edit2.id, "human:hjx", "approved", None, None)
            .await
            .unwrap();
        assert_eq!(
            applied.body, "置顶目标上的人工批准正文",
            "[{name}] None 不比对"
        );
        assert!(applied.pinned, "[{name}] 应用不动置顶位");

        // 置顶目标 × 期望未置顶（自动审的期望）→ Stale；× 期望已置顶 → 应用
        let dep = b
            .propose_memory_deprecation(&pinned.id, "内容过时")
            .await
            .unwrap();
        let err = b
            .apply_memory_proposal(&dep.id, "auto", "auto approved", Some(false), None)
            .await
            .expect_err("置顶目标 × 期望未置顶应拒");
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Stale(_))),
            "[{name}] 置顶目标 × 期望未置顶 → Stale：{err}"
        );
        let still = b.get_memory_quiet(&dep.id).await.unwrap().unwrap();
        assert_eq!(
            still.status,
            MemoryStatus::Pending,
            "[{name}] deprecate 提案仍 pending"
        );
        let applied = b
            .apply_memory_proposal(&dep.id, "auto", "auto approved", Some(true), None)
            .await
            .unwrap();
        assert_eq!(
            applied.status,
            MemoryStatus::Conflict,
            "[{name}] 期望相符即应用"
        );
        assert!(applied.pinned, "[{name}] 置顶位保留");
    }
}
