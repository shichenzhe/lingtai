//! project_team DAO 双后端往返用例（M44 Task 1，spec Part C，R-M44-5）：
//! 归属表 `project_team`（项目 slug → 团队 scope 全形）的
//! UPSERT / 列表 / 幂等删除三法，sqlite 与 PG 同一断言集（双后端语义
//! 等价是本任务核心交付）。PG 段沿 `LINGTAI_TEST_PG_DSN` env 门控先例
//! （pg.rs dual_tests 的 skip-warn 模式）：未设 → 跳过并告警，默认路径
//! 零依赖 PG；sqlite 用例无条件跑（临时目录隔离）。

use lingtai_store::backend::StoreBackend;

#[tokio::test]
async fn project_team_upsert_list_delete_roundtrip_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let store = lingtai_store::sqlite::SqliteStore::open(&dir.path().join("t.db")).unwrap();
    // 空 → 空列表
    assert!(store.list_project_team().await.unwrap().is_empty());
    // 插入
    store.set_project_team("lingtai", "team:eng").await.unwrap();
    store
        .set_project_team("pos-sync", "team:infra")
        .await
        .unwrap();
    let rows = store.list_project_team().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].project, "lingtai"); // project ASC
    assert_eq!(rows[0].team, "team:eng");
    // UPSERT：team 覆盖、modified_at 刷新、created_at 不变
    let before = rows[0].clone();
    std::thread::sleep(std::time::Duration::from_millis(10));
    store
        .set_project_team("lingtai", "team:platform")
        .await
        .unwrap();
    let after = &store.list_project_team().await.unwrap()[0];
    assert_eq!(after.team, "team:platform");
    assert_eq!(after.created_at, before.created_at);
    assert!(after.modified_at > before.modified_at);
    // 幂等删除
    store.delete_project_team("lingtai").await.unwrap();
    store.delete_project_team("lingtai").await.unwrap();
    assert_eq!(store.list_project_team().await.unwrap().len(), 1);
}

/// PG 同体用例（env 门控先例：`LINGTAI_TEST_PG_DSN` 未设 → skip-warn）。
/// dims=2 + tantivy 逃生舱与 pg.rs dual_tests 夹具同口径（15436 pgvector
/// 容器无 pg_search）。共库前置清账：integration 测试触不到
/// `truncate_for_test`（pub(crate)），经 DAO 自清 project_team 行（用例
/// 自身残留 + 人工运维行，清后断言集与 sqlite 侧逐字同形）。
#[tokio::test]
async fn project_team_upsert_list_delete_roundtrip_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，project_team PG 用例跳过");
        return;
    };
    let store =
        lingtai_store::pg::PgStore::connect(&dsn, 2, lingtai_store::pg::Bm25Backend::Tantivy)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
    for row in store.list_project_team().await.unwrap() {
        store.delete_project_team(&row.project).await.unwrap();
    }
    // 空 → 空列表
    assert!(store.list_project_team().await.unwrap().is_empty());
    // 插入
    store.set_project_team("lingtai", "team:eng").await.unwrap();
    store
        .set_project_team("pos-sync", "team:infra")
        .await
        .unwrap();
    let rows = store.list_project_team().await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].project, "lingtai"); // project ASC
    assert_eq!(rows[0].team, "team:eng");
    // UPSERT：team 覆盖、modified_at 刷新、created_at 不变
    let before = rows[0].clone();
    std::thread::sleep(std::time::Duration::from_millis(10));
    store
        .set_project_team("lingtai", "team:platform")
        .await
        .unwrap();
    let after = &store.list_project_team().await.unwrap()[0];
    assert_eq!(after.team, "team:platform");
    assert_eq!(after.created_at, before.created_at);
    assert!(after.modified_at > before.modified_at);
    // 幂等删除
    store.delete_project_team("lingtai").await.unwrap();
    store.delete_project_team("lingtai").await.unwrap();
    assert_eq!(store.list_project_team().await.unwrap().len(), 1);
}
