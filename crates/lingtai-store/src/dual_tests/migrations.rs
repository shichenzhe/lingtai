//! PG 迁移自愈与版本门用例（重连探针重放）。

use super::harness::*;
use crate::backend::{KnnFilter, MemoryOrder, Role, Visibility};
use crate::pg::{Bm25Backend, PG_GUARD, PG_SCHEMA_VERSION, PgStore};
use lingtai_types::model::{HandoffStatus, MemoryStatus, NewHandoff};
use sqlx::Row;

/// ⑦（PG 面镜像，sqlite 侧见 sqlite.rs `v11_self_heal_recreates_
/// dropped_edges_table`）：`schema_migrations` 已记 v11 但表被 DROP →
/// 重连单事务自愈补建（表 + 索引）；版本账不重记；补建后表可写。
#[tokio::test]
async fn pg_v11_self_heal_recreates_dropped_edges_table() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v11 边表自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.unwrap();
    sqlx::query("DROP TABLE memory_edges")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    for obj in ["memory_edges", "idx_edges_dst"] {
        let n: i64 = if obj == "memory_edges" {
            sqlx::query("SELECT COUNT(*) FROM to_regclass('memory_edges')")
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap()
        } else {
            sqlx::query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = $1")
                .bind(obj)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap()
        };
        assert_eq!(n, 1, "自愈应补建 {obj}");
    }
    // 版本账不动（2026-12-02 迁移截断：自愈不记账，账恒为基线单行）
    let recorded: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(recorded, 1, "自愈不得重记版本账（基线单行）");
    // 补建后表可写可读（空表形态；边 DAO 已退役，走直 SQL）
    let x = s2.add_memory(&nm("pg 自愈甲")).await.unwrap();
    let y = s2.add_memory(&nm("pg 自愈乙")).await.unwrap();
    let (a, z) = if x.id <= y.id {
        (&x.id, &y.id)
    } else {
        (&y.id, &x.id)
    };
    sqlx::query(
        "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
         VALUES ($1, $2, 0.5, 'rule:knn', now())",
    )
    .bind(a)
    .bind(z)
    .execute(&s2.pool)
    .await
    .unwrap();
    let n: i64 = sqlx::query("SELECT COUNT(*) FROM memory_edges WHERE src_id = $1 OR dst_id = $1")
        .bind(&x.id)
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(n, 1);
}

/// ⑨（sqlite 侧见 sqlite.rs `handoff_v13_selfheal_rebuilds_empty_
/// table` 的 PG 镜像）：`schema_migrations` 已记 v13 但 handoffs 被
/// DROP → 重连单事务自愈补建（表 + 三索引同事务提交，v30 批起含池单
/// idx_handoffs_team）；版本账不重记；补建后 DAO 可写（建单初态
/// pending）。
#[tokio::test]
async fn pg_v13_self_heal_recreates_dropped_handoffs_table() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v13 交接单表自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.unwrap();
    sqlx::query("DROP TABLE handoffs")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    // 表 + 三索引同批在场（表探针口径与 migrate 自愈一致；池单索引
    // 随 v30 批的 MIGRATE_V13 新形态同批）
    let present: Option<String> = sqlx::query("SELECT to_regclass('handoffs')::text")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert!(present.is_some(), "自愈应补建 handoffs 表");
    let idx: i64 = sqlx::query(
        "SELECT COUNT(*) FROM pg_indexes WHERE indexname IN \
         ('idx_handoffs_inbox', 'idx_handoffs_outbox', 'idx_handoffs_team')",
    )
    .fetch_one(&s2.pool)
    .await
    .unwrap()
    .try_get(0)
    .unwrap();
    assert_eq!(idx, 3, "三索引应同批补建");
    // 版本账不动（2026-12-02 迁移截断：自愈不记账，账恒为基线单行）
    let recorded: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(recorded, 1, "自愈不得重记版本账（基线单行）");
    // 补建后 DAO 可写（空表形态）：建单初态 pending
    let h = s2
        .create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: Some("bob".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .await
        .unwrap();
    assert_eq!(h.status, HandoffStatus::Pending);
}

/// ⑨（PG 面镜像，sqlite 侧见 sqlite.rs `v14_self_heal_
/// recreates_dropped_entity_tables`）：`schema_migrations` 已记 v14
/// 但实体两表被 DROP → 重连单事务自愈补建（两表 + 索引）；版本账
/// 不重记；补建后 DAO 可写。
#[tokio::test]
async fn pg_v14_self_heal_recreates_dropped_entity_tables() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v14 实体表自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.unwrap();
    // FK 序齐 DROP（entity_aliases.canonical_id 外键锚 entities
    // ——子表先行，users 自愈用例同房式；entity_aliases 同缺席使重连
    // 的 v18 自愈段一并受验）
    sqlx::query("DROP TABLE entity_aliases")
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE entity_relations")
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE entities")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    for obj in ["entities", "entity_relations", "idx_entity_relations_dst"] {
        let n: i64 = if obj == "idx_entity_relations_dst" {
            sqlx::query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = $1")
                .bind(obj)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap()
        } else {
            sqlx::query("SELECT COUNT(*) FROM to_regclass($1)")
                .bind(obj)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap()
        };
        assert_eq!(n, 1, "自愈应补建 {obj}");
    }
    // 版本账不动（2026-12-02 迁移截断：自愈不记账，账恒为基线单行）
    let recorded: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(recorded, 1, "自愈不得重记版本账（基线单行）");
    // 补建后 DAO 可写（空表形态：实体幂等 + 关系写入 + 邻接读回）
    let m = s2.add_memory(&nm("pg 实体自愈源")).await.unwrap();
    let e = s2
        .upsert_entity("Healed", "personal:hjx", None)
        .await
        .unwrap();
    let e2 = s2
        .upsert_entity("Entity", "personal:hjx", None)
        .await
        .unwrap();
    s2.insert_relation(&e, &e2, "测试", &m.id, "personal:hjx")
        .await
        .unwrap();
    let got = s2
        .relations_from_entities("personal:hjx", std::slice::from_ref(&e), 1)
        .await
        .unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(
        (got[0].src_id.as_str(), got[0].dst_id.as_str()),
        (e.as_str(), e2.as_str())
    );
}

/// （PG 面镜像，sqlite 侧见 sqlite.rs `v15_team_members_scope_meta_
/// roundtrip_and_selfheal`）：`schema_migrations` 已记 v15 但成员/档位
/// 两表被 DROP → 重连单事务自愈补建（两表 + 索引）；版本账不重记；
/// 补建后 DAO 可写。
#[tokio::test]
async fn pg_v15_self_heal_recreates_dropped_tables() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v15 成员/档位表自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.unwrap();
    // CASCADE：v_scope_visible 视图（批 3）依赖本表——DBA DROP 须连带
    // 视图，重连由表自愈 + 视图自愈双段收敛
    sqlx::query("DROP TABLE team_members CASCADE")
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("DROP TABLE scope_meta CASCADE")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    for obj in ["team_members", "scope_meta", "v_scope_visible"] {
        // to_regclass 是标量函数——`SELECT COUNT(*) FROM to_regclass(...)`
        // 恒产一行（缺表时为 NULL 值行）恒真不可证伪（审查 Important-1）；
        // 存在性判定取 `to_regclass($1) IS NOT NULL` 的 bool 值
        let present: bool = sqlx::query("SELECT to_regclass($1) IS NOT NULL")
            .bind(obj)
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert!(present, "自愈应补建 {obj}");
    }
    let idx: i64 =
        sqlx::query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = 'idx_team_members_user'")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
    assert_eq!(idx, 1, "自愈应补建 idx_team_members_user");
    // 版本账不动（2026-12-02 迁移截断：自愈不记账，账恒为基线单行）
    let recorded: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(recorded, 1, "自愈不得重记版本账（基线单行）");
    // 补建后 DAO 可写（空表形态：成员 + 档位写入读回）
    s2.upsert_team_member("team:heal", "alice", Role::Admin)
        .await
        .unwrap();
    s2.upsert_scope_meta("team:heal", Visibility::Internal, None, None)
        .await
        .unwrap();
    let members = s2.list_team_members().await.unwrap();
    assert_eq!(members.len(), 1, "自愈补建后成员可写");
    assert_eq!(members[0].role, Role::Admin);
    let scopes = s2.list_scope_meta().await.unwrap();
    assert_eq!(scopes.len(), 1, "自愈补建后档位可写");
    assert_eq!(scopes[0].visibility, Visibility::Internal);
}

// ---- L0 输入窗口 + gen_cache DAO（双后端等价，迁移 v7） ----
// （gen_cache DAO 与自愈已随 L0 退役删除——批 H 表停写不删：基线仍建
// 空表、缺表不再补建；本节仅存迁移账等价用例）

/// schema_migrations 双轨等价（2026-12-02 迁移截断改写）：空库（drop
/// schema 模拟）connect 走**单步全量基线**（建表全形 + 列归一 + 全索引）
/// 记单行 PG_SCHEMA_VERSION；重连幂等（基线不重跑、数据不动）。
#[tokio::test]
async fn pg_migrates_fresh_schema_and_reconnect_idempotent() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，PG 迁移用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
        sqlx::query("DROP SCHEMA public CASCADE")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("CREATE SCHEMA public")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
    }
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
    .await
    .expect("空库 connect 应套用全量基线（单步：全部表最终形态 + 列归一 + 全索引，2026-12-02 迁移截断）");
    let versions: Vec<i64> = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&s.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get::<i64, _>(0).unwrap())
        .collect();
    assert_eq!(
        versions,
        vec![PG_SCHEMA_VERSION],
        "单步基线记账（一行 = 当前 PG_SCHEMA_VERSION；历史版本链已废除）"
    );
    // 基线全形抽查：核心表在场 + 可见性视图（批 3——to_regclass 对
    // view 同样命中）
    for t in [
        "memories",
        "transcripts",
        "events",
        "dream_state",
        "memory_vectors",
        "scope_acl",
        "gen_cache",
        "users",
        "user_tokens",
        "memory_edges",
        "project_team",
        "handoffs",
        "entities",
        "entity_relations",
        "team_members",
        "scope_meta",
        "entity_aliases",
        "webhooks",
        "conflicts",
        "transcript_vectors",
        "v_scope_visible",
    ] {
        let present: Option<String> = sqlx::query("SELECT to_regclass($1)::text")
            .bind(t)
            .fetch_one(&s.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert!(present.is_some(), "基线应建表 {t}");
    }
    let m = s.add_memory(&nm("全链迁移后的首条记忆")).await.unwrap();
    s.upsert_vector(&m.id, 2, &[0.99, 0.1]).await.unwrap();
    s.set_acl("team:eng", "alice", crate::backend::Role::Reader)
        .await
        .unwrap();

    // 重连幂等：IF NOT EXISTS 空转，数据不动
    drop(s);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    assert_eq!(
        s2.list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
            .len(),
        1,
        "重连不得丢数据"
    );
    assert_eq!(s2.get_all_vectors().await.unwrap().len(), 1);
    assert_eq!(s2.list_acl().await.unwrap().len(), 1, "重连不得丢 ACL 行");

    // CHECK 约束（库级兜底）：绕过 DAO 直插越权 role → 报错
    let chk = sqlx::query("INSERT INTO scope_acl (scope, \"user\", role) VALUES ('x','y','owner')")
        .execute(&s2.pool)
        .await;
    let err = chk.expect_err("CHECK 约束应拒绝非法 role");
    assert!(
        err.to_string().contains("check"),
        "PG CHECK 约束应拒绝：{err}"
    );
}

/// v10 owner 列自愈（2026-12-02 迁移截断改造：原「撤 v10 版本账重放迁移」
/// 路径废除，保留现役自愈面——DROP COLUMN owner（连带删 owner 侧索引）
/// → 重连自愈补列回填 default + 索引重建；sqlite.rs
/// `migration_v10_backfills_default_owner` 的 PG 镜像语义）。
#[tokio::test]
async fn pg_owner_column_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，owner 列自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.unwrap();
    // 残态：撤列（自动删 owner 侧索引）+ 种一行存量
    sqlx::query("ALTER TABLE transcripts DROP COLUMN owner")
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO transcripts (id, machine, project, session_id, agent, content, at)
     VALUES ('01jdz0m8ry4mq2xq5v2y8a9b1a', 'mac1', 'p', 's1', 'claude-code',
             '旧存量全量', '2026-11-15T00:00:00Z')",
    )
    .execute(&s.pool)
    .await
    .unwrap();
    drop(s);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let owner: String = sqlx::query("SELECT owner FROM transcripts WHERE id = $1")
        .bind("01jdz0m8ry4mq2xq5v2y8a9b1a")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(owner, "default", "自愈补列给存量行回填 owner='default'");
    let idx: i64 = sqlx::query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = $1")
        .bind("idx_transcripts_owner_machine_session")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(idx, 1, "owner 侧唯一索引重建（DROP COLUMN 连带删过）");

    // 回填后的存量行走 owner 范围 DAO：default 口径可查（零漂移锚点）
    let got = s2
        .latest_transcript_for("default", "mac1", "s1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.content, "旧存量全量");
    assert_eq!(got.owner, "default");
}

/// 列在场但 v10 索引缺失（DBA
/// DROP INDEX 后重启）→ 重连自愈**单事务**补齐两索引；列在场故重放
/// 不触 ALTER（撞列即连接报错——connect 成功本身即守卫证明）；版本
/// 账不重记；存量数据不动，owner 范围 upsert/latest 照常。
#[tokio::test]
async fn pg_v10_self_heal_recreates_dropped_owner_indexes() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v10 索引自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.unwrap();
    s.upsert_transcript_tristate_timed(&nt("s-heal", "自愈前的存量"), None)
        .await
        .unwrap();
    sqlx::query("DROP INDEX idx_transcripts_owner_machine_session")
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("DROP INDEX idx_transcripts_owner_at")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    for idx in [
        "idx_transcripts_owner_machine_session",
        "idx_transcripts_owner_at",
    ] {
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = $1")
            .bind(idx)
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(n, 1, "自愈应重建 {idx}");
    }
    // 版本账不动（2026-12-02 迁移截断：自愈不记账，账恒为基线单行）
    let recorded: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(recorded, 1, "自愈不得重记版本账（基线单行）");
    // 存量数据不动 + owner 范围 DAO 照常（重传替换为单行新 id）
    let again = s2
        .upsert_transcript_tristate_timed(&nt("s-heal", "自愈后的重传"), None)
        .await
        .unwrap()
        .record;
    let got = s2
        .latest_transcript_for("default", "mac1", "s-heal")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.id, again.id);
    assert_eq!(got.content, "自愈后的重传");
}

/// 前向降级守卫：schema_migrations 出现未来版本 → 拒绝连接（含两个
/// 版本号），且绝不回写版本号。
#[tokio::test]
async fn pg_rejects_future_schema_version() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，降级守卫用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    sqlx::query("INSERT INTO schema_migrations (version) VALUES ($1)")
        .bind(PG_SCHEMA_VERSION + 1)
        .execute(&s.pool)
        .await
        .unwrap();
    let err = match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
        Ok(_) => panic!("未来版本必须拒绝降级连接"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    let max: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
        .fetch_one(&s.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(
        max,
        PG_SCHEMA_VERSION + 1,
        "拒开后不得改写 schema_migrations"
    );
    sqlx::query("DELETE FROM schema_migrations WHERE version = $1")
        .bind(PG_SCHEMA_VERSION + 1)
        .execute(&s.pool)
        .await
        .unwrap();
    assert!(msg.contains("拒绝降级"), "消息应说明拒绝降级：{msg}");
    assert!(
        msg.contains(&format!("{}", PG_SCHEMA_VERSION + 1)),
        "应含库版本 {}：{msg}",
        PG_SCHEMA_VERSION + 1
    );
    assert!(
        msg.contains(&format!("{PG_SCHEMA_VERSION}")),
        "应含程序支持版本 {PG_SCHEMA_VERSION}：{msg}"
    );
}

/// 最低版本拒绝门（2026-12-02 迁移截断，与上方前向守卫对称）：历史
/// 版本链废除后，0 < current < PG_SCHEMA_VERSION 的旧库拒绝连接（含库
/// 版本与程序版本），且绝不回写版本账、不做任何基线套用。
#[tokio::test]
async fn pg_rejects_old_schema_version() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，旧版本拒绝门用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    // 构造旧版本账（新基线只记 PG_SCHEMA_VERSION 单行——改为整账替换：
    // 删 26 记 25，使 max 真正回拨到 PG_SCHEMA_VERSION-1）
    sqlx::query("DELETE FROM schema_migrations WHERE version = $1")
        .bind(PG_SCHEMA_VERSION)
        .execute(&s.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO schema_migrations (version) VALUES ($1)")
        .bind(PG_SCHEMA_VERSION - 1)
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);
    let err = match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
        Ok(_) => panic!("旧版本库必须被拒绝门拦截（不可静默套用基线）"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(msg.contains("过旧"), "消息应说明版本过旧：{msg}");
    assert!(
        msg.contains(&format!("{}", PG_SCHEMA_VERSION - 1)),
        "应含库版本：{msg}"
    );
    assert!(
        msg.contains(&format!("{PG_SCHEMA_VERSION}")),
        "应含程序支持版本 {PG_SCHEMA_VERSION}：{msg}"
    );
    // 拒开后版本账不得被改写；清账复原（交还全形态供后续用例）
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&dsn)
        .await
        .unwrap();
    let max: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
        .fetch_one(&pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(
        max,
        PG_SCHEMA_VERSION - 1,
        "拒开后不得改写 schema_migrations"
    );
    sqlx::query("DELETE FROM schema_migrations WHERE version = $1")
        .bind(PG_SCHEMA_VERSION - 1)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO schema_migrations (version) VALUES ($1)")
        .bind(PG_SCHEMA_VERSION)
        .execute(&pool)
        .await
        .unwrap();
    pool.close().await;
}

/// v5：connect 建 HNSW 余弦索引（vector_cosine_ops；pgvector
/// hnsw 索引上限 2000 维，超界跳过建索引、KNN 走顺序扫描——本用例
/// dims=2 在界内，必须建出）。
#[tokio::test]
async fn pg_hnsw_index_created_at_connect() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，HNSW 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let n: i64 = sqlx::query(
        "SELECT count(*) FROM pg_indexes i
         JOIN pg_class c ON c.relname = i.indexname
         JOIN pg_am a ON a.oid = c.relam
         WHERE i.tablename = 'memory_vectors' AND a.amname = 'hnsw'",
    )
    .fetch_one(&s.pool)
    .await
    .unwrap()
    .try_get(0)
    .unwrap();
    assert!(n >= 1, "connect 应在 memory_vectors 上建 HNSW 索引");
    let def: String = sqlx::query(
        "SELECT indexdef FROM pg_indexes
         WHERE tablename = 'memory_vectors' AND indexdef LIKE '%hnsw%'",
    )
    .fetch_one(&s.pool)
    .await
    .unwrap()
    .try_get(0)
    .unwrap();
    assert!(
        def.contains("vector_cosine_ops"),
        "HNSW 索引应为余弦算子类：{def}"
    );
}

/// 向量表自愈：`schema_migrations` 已记 v4/v5
/// 但 `memory_vectors` 被 DROP（README「换模型重建向量表」路径）→
/// 重连须 info 日志 + 按当前 dims 补建空表与 HNSW 索引——`lingtai embed`
/// 的回填写入随后直接走通（旧代码把 relation does not exist 留给 embed）。
#[tokio::test]
async fn pg_self_heals_dropped_memory_vectors() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，向量表自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.expect("truncate PG 测试表");
    let recorded: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
        .fetch_one(&s.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(
        recorded, PG_SCHEMA_VERSION,
        "前置：版本账已记 v{PG_SCHEMA_VERSION}"
    );
    // 换模型重建路径第一步：DROP 向量表（HNSW 索引随表消亡，版本账不动）
    sqlx::query("DROP TABLE memory_vectors")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);

    // 重连：表缺失但已记账 → 自愈补建空表（而非把缺失留给首次向量读写）
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    let mut m_new = nm("自愈后回填的记忆");
    m_new.status = lingtai_types::model::MemoryStatus::Active;
    let m = s2.add_memory(&m_new).await.unwrap();
    s2.upsert_vector(&m.id, 2, &[0.7, 0.7]).await.unwrap();
    assert_eq!(s2.get_all_vectors().await.unwrap().len(), 1);
    assert!(
        s2.memories_without_vector(10).await.unwrap().is_empty(),
        "回填后缺向量扫描清零"
    );
    // heal→knn e2e：自愈表不止可写——回填后
    // KNN 即在自愈表上命中（含 HNSW 补建索引路径），完整还原
    // 「DROP → 重启 → embed → 检索恢复向量路」的换模型重建链路
    let hits = s2.knn(&[0.7, 0.7], 1, &KnnFilter::visible()).await.unwrap();
    assert_eq!(
        hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![m.id.as_str()],
        "自愈补建的表上 KNN 应命中回填向量（heal→embed→knn e2e）"
    );
    // HNSW 索引同批补建（v5 原句幂等重放）
    let n: i64 = sqlx::query(
        "SELECT count(*) FROM pg_indexes i
         JOIN pg_class c ON c.relname = i.indexname
         JOIN pg_am a ON a.oid = c.relam
         WHERE i.tablename = 'memory_vectors' AND a.amname = 'hnsw'",
    )
    .fetch_one(&s2.pool)
    .await
    .unwrap()
    .try_get(0)
    .unwrap();
    assert!(n >= 1, "自愈应连带补建 HNSW 索引");
    // 自愈不动版本账（schema_migrations 保持已记状态，无新增行）
    let versions: Vec<i64> = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&s2.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get::<i64, _>(0).unwrap())
        .collect();
    assert_eq!(
        versions,
        vec![PG_SCHEMA_VERSION],
        "自愈不得改写版本账（v15 = team_members + scope_meta；v16 = \
         user_tokens 多 token 表；v17 = user_tokens.expires_at TTL \
         列；v18 = entity_aliases 实体别名表；v19 = webhooks 订阅表；v20 = transcripts.purged_at tombstone 列；v21 = memories.expires_at TTL 列；v22 = transcripts.untrusted 列 + conflicts 矛盾裁决表；v23 = transcript_vectors 段向量表；v24 = transcripts 段 pg_search 索引——tantivy 逃生舱跳过 DDL 但照记 24；v25 = memories.trigger_at/fired_at prospective 两列）"
    );
}

/// scope_acl 自愈——`schema_migrations` 已记 v6 但表被 DROP
/// → 重连须 info 日志 + 补建**空表**（数据丢失不恢复——同向量表教义，
/// ACL DAO 随即可用；自愈不动版本账。
#[tokio::test]
async fn pg_self_heals_dropped_scope_acl() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，scope_acl 自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.expect("truncate PG 测试表");
    s.set_acl("team:eng", "alice", crate::backend::Role::Reader)
        .await
        .unwrap();
    assert_eq!(s.list_acl().await.unwrap().len(), 1, "前置：行已落");
    let recorded: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
        .fetch_one(&s.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(
        recorded, PG_SCHEMA_VERSION,
        "前置：版本账已记 v{PG_SCHEMA_VERSION}"
    );
    // DROP 表（版本账不动——「表缺失但版本已记账」即自愈判定条件；
    // CASCADE：v_scope_visible 视图（批 3）依赖本表，连带去后由
    // 视图自愈段重连补建）
    sqlx::query("DROP TABLE scope_acl CASCADE")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);

    // 重连：表缺失但已记账 → 自愈补建空表（而非把 relation does not
    // exist 留给首次 ACL 读写）
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    assert!(
        s2.list_acl().await.unwrap().is_empty(),
        "自愈补建的是空表（行不恢复——教义同向量表）"
    );
    s2.set_acl("team:eng", "bob", crate::backend::Role::Writer)
        .await
        .unwrap();
    assert_eq!(s2.list_acl().await.unwrap().len(), 1, "ACL DAO 随即可用");
    // 自愈不动版本账
    let versions: Vec<i64> = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&s2.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get::<i64, _>(0).unwrap())
        .collect();
    assert_eq!(
        versions,
        vec![PG_SCHEMA_VERSION],
        "自愈不得改写版本账（v15 = team_members + scope_meta；v16 = \
         user_tokens 多 token 表；v17 = user_tokens.expires_at TTL \
         列；v18 = entity_aliases 实体别名表；v19 = webhooks 订阅表；v20 = transcripts.purged_at tombstone 列；v21 = memories.expires_at TTL 列；v22 = transcripts.untrusted 列 + conflicts 矛盾裁决表；v23 = transcript_vectors 段向量表；v24 = transcripts 段 pg_search 索引——tantivy 逃生舱跳过 DDL 但照记 24；v25 = memories.trigger_at/fired_at prospective 两列）"
    );
}

/// 批 3（restructure）：v_scope_visible 视图自愈——PG 臂（与 sqlite
/// `v_scope_visible_created_and_self_heals_without_version_bump` 同
/// 口径）：基线建视图（在场断言）→ DROP VIEW 残态 → 重连
/// `CREATE OR REPLACE VIEW` 补建（视图不携数据，重建零损失）；
/// 版本账不动。
#[tokio::test]
async fn pg_self_heals_dropped_v_scope_visible() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v_scope_visible 自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    s.truncate_for_test().await.expect("truncate PG 测试表");
    async fn view_present(pool: &sqlx::PgPool) -> bool {
        sqlx::query("SELECT to_regclass('v_scope_visible')::text")
            .fetch_one(pool)
            .await
            .unwrap()
            .try_get::<Option<String>, _>(0)
            .unwrap()
            .is_some()
    }
    assert!(
        view_present(&s.pool).await,
        "前置：基线应建 v_scope_visible"
    );
    sqlx::query("DROP VIEW v_scope_visible")
        .execute(&s.pool)
        .await
        .unwrap();
    drop(s);
    // 重连：视图缺失但基线已记账 → CREATE OR REPLACE 补建
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    assert!(
        view_present(&s2.pool).await,
        "DROP VIEW 后重连应补建视图（自愈）"
    );
    let versions: Vec<i64> = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&s2.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get::<i64, _>(0).unwrap())
        .collect();
    assert_eq!(versions, vec![PG_SCHEMA_VERSION], "自愈不动版本账");
}

/// users 自愈——PG 臂（覆盖用例，与 sqlite
/// `open_self_heals_dropped_users` 同口径）：users/user_tokens 齐 DROP
/// （v16 起 FK 要求先删子表）→ 重连**不得**在 `'users'::regclass` 列
/// 探针上抛 relation does not exist，而是自愈收敛 v16 形态（v16 专段
/// 前置 MIGRATE_V8 重放建 v8 形态空表 + 搬运步收走 token_hash 列）；
/// 账号/令牌行不恢复（身份数据自证不能——空表后 bootstrap 重建，
/// 表是结构，行是数据）；DAO 随即可用；重连幂等；版本账不动。
#[tokio::test]
async fn pg_self_heals_dropped_users() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，users 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        s.create_user("alice", "hash-alice", false, None)
            .await
            .unwrap();
        assert_eq!(s.list_users().await.unwrap().len(), 1, "前置：行已落");
        assert_eq!(
            s.list_tokens("alice").await.unwrap().len(),
            1,
            "前置：令牌行已落"
        );
        // FK 序齐 DROP（版本账不动——「表缺失但已记账」即自愈判定条件）
        sqlx::query("DROP TABLE user_tokens")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("DROP TABLE users")
            .execute(&s.pool)
            .await
            .unwrap();
    }

    // 重连：users 缺席不得炸列探针，自愈收敛 v16 形态（空表——账号与
    // 令牌行不恢复，重发即恢复）
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("users 表缺席时 connect 应走自愈而非列探针报错");
    assert!(
        s2.list_users().await.unwrap().is_empty(),
        "自愈补建的是空表（账号不恢复）"
    );
    assert!(
        s2.list_tokens("alice").await.unwrap().is_empty(),
        "令牌行不恢复"
    );
    s2.create_user("bob", "hash-bob", false, None)
        .await
        .unwrap();
    assert_eq!(s2.list_users().await.unwrap().len(), 1, "DAO 随即可用");
    // 收敛断言：users 回 v16 形态（无 token_hash 列——非 v8 重放残态）
    let gone: Option<String> = sqlx::query(
        "SELECT attname FROM pg_attribute \
         WHERE attrelid = 'users'::regclass AND attname = 'token_hash' \
           AND attnum > 0 AND NOT attisdropped",
    )
    .fetch_optional(&s2.pool)
    .await
    .unwrap()
    .map(|r| r.try_get(0))
    .transpose()
    .unwrap();
    assert!(
        gone.is_none(),
        "自愈收敛回 v16 形态（users 无 token_hash 列）"
    );
    drop(s2);

    // 重连幂等（行保留）+ 版本账不动
    let s3 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .unwrap();
    assert_eq!(
        s3.list_users().await.unwrap().len(),
        1,
        "重连幂等（行保留）"
    );
    let versions: Vec<i64> = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&s3.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get::<i64, _>(0).unwrap())
        .collect();
    assert_eq!(versions, vec![PG_SCHEMA_VERSION], "自愈不得改写版本账");
}

/// v17 expires_at 列自愈——PG 臂（与
/// sqlite `open_self_heals_dropped_expires_at` 同口径）：版本账已记
/// v17 但列被 DROP → 重连探针补列（链后专段 ADD COLUMN IF NOT
/// EXISTS，幂等重放安全）；**行数据不动**（旧 token 照常认证，补列恒
/// NULL = 永久——只补结构不触行，与 v16 表自愈的「行不恢复」不同面）；
/// 版本账不动。
#[tokio::test]
async fn pg_self_heals_dropped_expires_at() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，expires_at 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        s.create_user("alice", "hash-alice", false, None)
            .await
            .unwrap();
        assert_eq!(
            s.list_tokens("alice").await.unwrap().len(),
            1,
            "前置：令牌行已落"
        );
        // DROP 列（版本账不动——「列缺失但已记账」即 v17 链后专段
        // 探针的判定条件）
        sqlx::query("ALTER TABLE user_tokens DROP COLUMN expires_at")
            .execute(&s.pool)
            .await
            .unwrap();
    }

    // 重连：列缺失但已记账 → 探针补列（而非把 column does not exist
    // 留给首次认证 JOIN）
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("expires_at 列缺席时 connect 应走探针自愈而非报错");
    assert!(
        s2.find_user_by_token_hash("hash-alice")
            .await
            .unwrap()
            .is_some(),
        "自愈补列不丢行（旧 token 照常认证）"
    );
    let toks = s2.list_tokens("alice").await.unwrap();
    assert_eq!(toks.len(), 1);
    assert_eq!(toks[0].expires_at, None, "补列恒 NULL = 永久");
    // 自愈不动版本账
    let versions: Vec<i64> = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&s2.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get::<i64, _>(0).unwrap())
        .collect();
    assert_eq!(versions, vec![PG_SCHEMA_VERSION], "自愈不得改写版本账");
    drop(s2);
}

/// v22 结构自愈（PG 臂，与 sqlite `untrusted_conflicts_self_heal`
/// 同口径）——版本账已记 22 但列/表被 DROP（DBA 残态）→ 重连探针
/// 单事务重放 v22 补齐；版本账不动、行数据不动。
#[tokio::test]
async fn pg_untrusted_conflicts_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v22 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        s.upsert_transcript_tristate_timed(&nt("s-heal", "自愈前的会话"), None)
            .await
            .unwrap();
        // 拆 v22 增量但**不动版本账**（已记账残态——自愈面）
        sqlx::query("ALTER TABLE transcripts DROP COLUMN untrusted")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("DROP TABLE conflicts")
            .execute(&s.pool)
            .await
            .unwrap();
    }
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v22 残态库重连应走探针自愈而非报错");
    let max_ver: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert_eq!(max_ver, PG_SCHEMA_VERSION, "自愈不动版本账");
    // 行数据不动（存量行 FALSE）+ 门/读面照常
    let un = s2.unprocessed_transcripts(None, 10, false).await.unwrap();
    assert_eq!(un.len(), 1);
    assert!(!un[0].untrusted, "自愈不触行数据");
    let conflicts: Option<String> = sqlx::query("SELECT to_regclass('conflicts')::text")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert!(conflicts.is_some(), "自愈补回 conflicts 表");
    drop(s2);
}

/// v21 结构自愈——memories TTL 面（PG 臂，v22
/// 自愈同房式；sqlite 同语义臂记档未落——其自愈分支被 open 前置的
/// 基线 DDL 部分索引遮蔽不可达）：版本账
/// 已记 21+ 但 memories.expires_at 列与 idx_memories_ttl 被 DROP（DBA
/// 残态两件套；PG 的 DROP COLUMN 会连带回收列上索引，故拆序先 DROP
/// INDEX 再 DROP COLUMN——两步都真实执行）→ 重连探针重放 MIGRATE_V21
/// 补列补部分索引；版本账不动、既有行不动（TTL 位随列去、补列恒
/// NULL = 回永续——同 v17 `pg_self_heals_dropped_expires_at` 先例
/// 口径：只补结构不触行）；自愈后新写 TTL 记忆照常（归一 + exclude
/// 面语义完整）。
#[tokio::test]
async fn pg_memories_ttl_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v21 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    // 探针与生产 migrate 同款（pg_attribute 查列在场）
    let probe = "SELECT EXISTS (
       SELECT 1 FROM pg_attribute
       WHERE attrelid = to_regclass('memories') AND attname = 'expires_at')";
    let (forever_id, ttl_id) = {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        let forever = s.add_memory(&nm("自愈前的永续记忆")).await.unwrap();
        let mut ttl = nm("自愈前的 TTL 记忆");
        ttl.expires_at =
            Some(crate::backend::normalize_expires_at("2099-01-01T00:00:00Z").unwrap());
        let ttl_row = s.add_memory(&ttl).await.unwrap();
        // 拆 v21 增量但不动版本账（已记账残态——自愈面，非迁移面）
        sqlx::query("DROP INDEX idx_memories_ttl")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE memories DROP COLUMN expires_at")
            .execute(&s.pool)
            .await
            .unwrap();
        // 前置自证：残态成立（列真缺席——重连后补回才可归因自愈分支）
        let has: bool = sqlx::query_scalar(probe).fetch_one(&s.pool).await.unwrap();
        assert!(!has, "前置：DROP 后 memories.expires_at 缺席");
        (forever.id, ttl_row.id)
    };
    // 重连：列缺失但已记账 → pg_attribute 探针重放 MIGRATE_V21 补列补索引
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v21 残态库重连应走探针自愈而非报错");
    let has: bool = sqlx::query_scalar(probe).fetch_one(&s2.pool).await.unwrap();
    assert!(has, "自愈补回 memories.expires_at 列");
    let idx: Option<String> = sqlx::query("SELECT to_regclass('idx_memories_ttl')::text")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert!(idx.is_some(), "自愈补回 idx_memories_ttl 部分索引");
    // 版本账不动（max 不推进、无重复记账行）
    let ver_row = sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    let max_ver: i64 = ver_row.try_get(0).unwrap();
    let rows: i64 = ver_row.try_get(1).unwrap();
    assert_eq!(max_ver, PG_SCHEMA_VERSION, "自愈不动版本账（max）");
    assert_eq!(
        rows, 1,
        "自愈不重复记账（2026-12-02 迁移截断后账为单行 PG_SCHEMA_VERSION）"
    );
    // 既有行仍在且字段值不丢；TTL 位随列去、补列恒 NULL = 回永续
    let got = s2.get_memory(&ttl_id).await.unwrap().unwrap();
    assert_eq!(
        got.body, "自愈前的 TTL 记忆",
        "自愈不丢既有行（字段值不丢）"
    );
    assert_eq!(got.expires_at, None, "TTL 位随列去、补列恒 NULL = 回永续");
    // 自愈后新写 TTL 记忆照常：归一落库 + exclude 面语义完整
    let mut fresh = nm("自愈后的新 TTL 记忆");
    fresh.expires_at = Some(crate::backend::normalize_expires_at("2099-06-01T00:00:00Z").unwrap());
    let fr = s2.add_memory(&fresh).await.unwrap();
    assert_eq!(
        fr.expires_at.as_deref(),
        Some("2099-06-01T00:00:00.000000000Z"),
        "自愈后新写 TTL 归一照常"
    );
    let mut gone = nm("自愈后的已过期记忆");
    gone.expires_at = Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
    let g = s2.add_memory(&gone).await.unwrap();
    let vis = s2
        .list_memories_ranged(
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            true,
            None,
            MemoryOrder::ModifiedAtDesc,
            100,
            0,
        )
        .await
        .unwrap();
    let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
    assert!(
        ids.contains(&forever_id.as_str()) && ids.contains(&ttl_id.as_str()),
        "既有行 exclude 面照常可见（补列 NULL = 永续）"
    );
    assert!(ids.contains(&fr.id.as_str()), "新 TTL 行照常可见");
    assert!(!ids.contains(&g.id.as_str()), "新过期行 exclude 面隐身");
    drop(s2);
}

/// v26 结构自愈（PG 臂，`pg_memories_ttl_self_heal` 同房式）——
/// 版本账已记 26 但 trigger_at/fired_at 列与 idx_memories_due 被 DROP
/// （DBA 残态）→ 重连探针重放 MIGRATE_V26 补列补索引；版本账不动、
/// 行数据不动（触发位随列去、补列恒 NULL = 回普通记忆）。
#[tokio::test]
async fn pg_prospective_v26_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v25/v26 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let old_id = {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        let old = s.add_memory(&nm("自愈前的普通记忆")).await.unwrap();
        // 拆 v25 增量但**不动版本账**（已记账残态——自愈面）
        sqlx::query("DROP INDEX idx_memories_due")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE memories DROP COLUMN trigger_at")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE memories DROP COLUMN fired_at")
            .execute(&s.pool)
            .await
            .unwrap();
        old.id
    };
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v25 残态库重连应走探针自愈而非报错");
    // 自愈补列补索引；版本账不动（max 不推进、无重复记账行）
    for col in ["trigger_at", "fired_at"] {
        let has: bool = sqlx::query_scalar(&format!(
            "SELECT EXISTS (SELECT 1 FROM pg_attribute \
             WHERE attrelid = to_regclass('memories') AND attname = '{col}')"
        ))
        .fetch_one(&s2.pool)
        .await
        .unwrap();
        assert!(has, "自愈补回 memories.{col} 列");
    }
    let idx: Option<String> = sqlx::query("SELECT to_regclass('idx_memories_due')::text")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert!(idx.is_some(), "自愈补回 idx_memories_due 部分索引");
    let ver_row = sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    let max_ver: i64 = ver_row.try_get(0).unwrap();
    let rows: i64 = ver_row.try_get(1).unwrap();
    assert_eq!(max_ver, PG_SCHEMA_VERSION, "自愈不动版本账（max）");
    assert_eq!(
        rows, 1,
        "自愈不重复记账（2026-12-02 迁移截断后账为单行 PG_SCHEMA_VERSION）"
    );
    // 行数据不动（触发位随列去、补列恒 NULL）
    let got = s2.get_memory(&old_id).await.unwrap().unwrap();
    assert_eq!(got.trigger_at, None, "触发位随列去、补列恒 NULL");
    assert_eq!(got.fired_at, None);
    drop(s2);
}

/// v28 结构自愈（PG 臂，`pg_prospective_v26_self_heal` 同房式）——版本账
/// 已记 28 但 `scope_meta.name` 被 DROP（DBA 残态）→ 重连探针重放
/// MIGRATE_V28 补列；版本账不动、行数据不动（显示名随列去，管理面可
/// 重填）。
#[tokio::test]
async fn pg_scope_meta_name_v28_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v28 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        s.upsert_scope_meta(
            "team:eng",
            Visibility::Internal,
            Some("平台工程"),
            Some("备注"),
        )
        .await
        .unwrap();
        sqlx::query("ALTER TABLE scope_meta DROP COLUMN name")
            .execute(&s.pool)
            .await
            .unwrap();
    }
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v28 残态库重连应走探针自愈而非报错");
    let has: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute \
         WHERE attrelid = to_regclass('scope_meta') AND attname = 'name')",
    )
    .fetch_one(&s2.pool)
    .await
    .unwrap();
    assert!(has, "自愈补回 scope_meta.name 列");
    let rows = s2.list_scope_meta().await.unwrap();
    assert_eq!(rows.len(), 1, "自愈行数据不动");
    assert_eq!(rows[0].name, None, "显示名随列去（补列恒 NULL）");
    assert_eq!(rows[0].note.as_deref(), Some("备注"));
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

/// v29 结构自愈（PG 臂）——版本账已记 29 但 `memories.occurred_at` 被 DROP
/// （DBA 残态）→ 重连探针重放 MIGRATE_V29 补列；版本账不动、行数据不动
/// （补列恒 NULL）。
#[tokio::test]
async fn pg_occurred_at_v29_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v29 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let id = {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        let m = s.add_memory(&nm("v29 自愈前写入的记忆正文")).await.unwrap();
        sqlx::query("ALTER TABLE memories DROP COLUMN occurred_at")
            .execute(&s.pool)
            .await
            .unwrap();
        m.id
    };
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v29 残态库重连应走探针自愈而非报错");
    let has: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute \
         WHERE attrelid = to_regclass('memories') AND attname = 'occurred_at')",
    )
    .fetch_one(&s2.pool)
    .await
    .unwrap();
    assert!(has, "自愈补回 memories.occurred_at 列");
    let occ = sqlx::query_scalar::<_, Option<chrono::DateTime<chrono::Utc>>>(
        "SELECT occurred_at FROM memories WHERE id = $1",
    )
    .bind(&id)
    .fetch_one(&s2.pool)
    .await
    .unwrap();
    assert!(occ.is_none(), "补列恒 NULL：旧行不被回填");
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

/// v30 升级路径（交接单团队池批，`pg_v13_self_heal` 同房式）：现役库
/// handoffs 被拆回 v29 前旧形态（to_user SET NOT NULL、去 to_team 列与
/// idx_handoffs_team）+ 存量定向单 → 版本账回零重连走基线列归一段
/// （`MIGRATE_V30` ALTER 镜像）→ 收敛新形态：存量行保留、to_user 可空
/// 生效、idx_handoffs_team 补建；版本账重记单行 PG_SCHEMA_VERSION。
#[tokio::test]
async fn pg_handoff_pool_v30_upgrade_converges_old_shape() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v30 池单升级路径用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.unwrap();
        s.create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: Some("bob".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .await
        .unwrap();
        // 拆回旧形态（本批之前的 MIGRATE_V13 本体；存量行 to_user 全非空，
        // SET NOT NULL 可施加）
        sqlx::query("ALTER TABLE handoffs ALTER COLUMN to_user SET NOT NULL")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("DROP INDEX idx_handoffs_team")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE handoffs DROP COLUMN to_team")
            .execute(&s.pool)
            .await
            .unwrap();
        // 版本账回零：构造「未记账旧形态库」，重连走基线（列归一段收敛）
        sqlx::query("DELETE FROM schema_migrations")
            .execute(&s.pool)
            .await
            .unwrap();
    }
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("未记账旧形态库重连应走基线收敛而非报错");
    // 存量行保留 + 新列恒 NULL
    let row = sqlx::query("SELECT to_user, to_team FROM handoffs WHERE to_user = 'bob'")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    assert_eq!(row.try_get::<String, _>(0).unwrap(), "bob", "存量行保留");
    assert!(
        row.try_get::<Option<String>, _>(1).unwrap().is_none(),
        "存量行 to_team 恒 NULL（不回填）"
    );
    // to_user 可空生效（池单裸插——DAO 面扩形在后续任务，先走直 SQL）
    sqlx::query(
        "INSERT INTO handoffs (id, from_user, to_user, to_team, note, status, created_at) \
         VALUES ('01jdz0v30pool0000000000000', 'alice', NULL, 'team:eng', '{}', 'pending', \
         '2026-12-16T00:00:00Z')",
    )
    .execute(&s2.pool)
    .await
    .unwrap();
    // idx_handoffs_team 补建
    let idx: i64 =
        sqlx::query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = 'idx_handoffs_team'")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
    assert_eq!(idx, 1, "基线收敛应补建 idx_handoffs_team");
    // 版本账重记单行（基线记账纪律）
    let versions: Vec<i64> = sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
        .fetch_all(&s2.pool)
        .await
        .unwrap()
        .iter()
        .map(|r| r.try_get::<i64, _>(0).unwrap())
        .collect();
    assert_eq!(versions, vec![PG_SCHEMA_VERSION], "基线记账单行");
    drop(s2);
}

/// v30 残态自愈（`pg_occurred_at_v29_self_heal` 同房式）——版本账已记
/// 30 但 handoffs.to_team 被 DROP（DBA 残态）→ 重连探针重放
/// MIGRATE_V30 补列补索引；版本账不动、行数据不动（补列恒 NULL）。
#[tokio::test]
async fn pg_handoff_pool_v30_self_heal() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v30 池单自愈用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.unwrap();
        s.create_handoff(&NewHandoff {
            from_user: "alice".into(),
            from_machine: None,
            from_agent: None,
            to_user: Some("bob".into()),
            to_team: None,
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        })
        .await
        .unwrap();
        // 拆 v30 增量但不动版本账（已记账残态——自愈面）
        sqlx::query("DROP INDEX idx_handoffs_team")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("ALTER TABLE handoffs DROP COLUMN to_team")
            .execute(&s.pool)
            .await
            .unwrap();
    }
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v30 残态库重连应走探针自愈而非报错");
    let has: bool = sqlx::query_scalar(
        "SELECT EXISTS (
           SELECT 1 FROM pg_attribute
           WHERE attrelid = to_regclass('handoffs') AND attname = 'to_team')",
    )
    .fetch_one(&s2.pool)
    .await
    .unwrap();
    assert!(has, "自愈补回 handoffs.to_team 列");
    let row = sqlx::query("SELECT to_user, to_team FROM handoffs WHERE to_user = 'bob'")
        .fetch_one(&s2.pool)
        .await
        .unwrap();
    assert_eq!(
        row.try_get::<String, _>(0).unwrap(),
        "bob",
        "自愈不丢存量行"
    );
    assert!(
        row.try_get::<Option<String>, _>(1).unwrap().is_none(),
        "补列恒 NULL（不回填）"
    );
    let idx: i64 =
        sqlx::query("SELECT COUNT(*) FROM pg_indexes WHERE indexname = 'idx_handoffs_team'")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
    assert_eq!(idx, 1, "自愈连带补回 idx_handoffs_team");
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

/// 版本账对账：双后端版本常量钉死——sqlite v29 表重建（交接单团队池）/
/// v30 memories.pinned 加列 / v31 mem_vec_hash 建表（向量内容哈希），PG 各高一号；防后续批次误动版本账。
#[test]
fn schema_versions_pinned() {
    use crate::sqlite::SQLITE_SCHEMA_VERSION;
    assert_eq!(
        SQLITE_SCHEMA_VERSION, 31,
        "sqlite v31 = mem_vec_hash 建表（向量内容哈希；v30 = memories.pinned 加列）"
    );
    assert_eq!(
        PG_SCHEMA_VERSION, 32,
        "pg v32 = memory_vectors.content_hash 加列（向量内容哈希；v31 = memories.pinned 加列）"
    );
}

/// 测试用的嵌入模型指纹（向量哈希契约面要它；这两条用例不验指纹语义）。
const VECTOR_FP: &str = "http://127.0.0.1:11434/v1|bge-m3";

/// v32 结构自愈（PG 臂）：版本账已记 32 但 `memory_vectors.content_hash` 被 DROP
/// → 重连探针重放补列（全 NULL——存量向量按无哈希处理）；版本账不动、不重复记账。
#[tokio::test]
async fn pg_self_heals_dropped_content_hash() {
    let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v32 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let m_id = {
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        let mut v = nm("自愈前已有向量");
        v.status = MemoryStatus::Active;
        let m = s.add_memory(&v).await.unwrap();
        assert!(
            s.upsert_vector_if_content(
                &m.id,
                2,
                &[0.6, 0.8],
                m.title.as_deref(),
                &m.body,
                VECTOR_FP
            )
            .await
            .unwrap()
        );
        sqlx::query("ALTER TABLE memory_vectors DROP COLUMN content_hash")
            .execute(&s.pool)
            .await
            .unwrap();
        m.id
    };
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("v32 残态库重连应走探针自愈而非报错");
    let hashes: Vec<Option<String>> =
        sqlx::query_scalar("SELECT content_hash FROM memory_vectors ORDER BY memory_id")
            .fetch_all(&s2.pool)
            .await
            .unwrap();
    assert_eq!(hashes.len(), 1, "存量向量行还在");
    assert_eq!(hashes[0], None, "补列全 NULL：存量向量按无哈希处理");
    assert!(
        s2.stale_vector_ids(10, VECTOR_FP).await.unwrap().is_empty(),
        "无哈希的行不进掉队扫描"
    );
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
    // 补列后条件写照常：重新记上哈希
    let m = s2
        .get_memory_quiet(&m_id)
        .await
        .unwrap()
        .expect("记忆行还在");
    assert!(
        s2.upsert_vector_if_content(
            &m.id,
            2,
            &[0.6, 0.8],
            m.title.as_deref(),
            &m.body,
            VECTOR_FP
        )
        .await
        .unwrap()
    );
}

/// 直连执行一条语句（被拒开的库经不了 `PgStore::connect`）。
async fn raw_pg(dsn: &str, sql: &str) {
    let pool = sqlx::PgPool::connect(dsn).await.unwrap();
    sqlx::query(sql).execute(&pool).await.unwrap();
    pool.close().await;
}

/// 升级须知的 PG 配方锁（docs/deployment.md §4.3）：版本账记 31、`content_hash` 列不在的库被最低
/// 版本门拒开；按配方补列、记到 32 之后新二进制可用、列在场（存量向量全 NULL = 来历不明）、单行
/// 账上配方恰好追加一行。在独立新库上跑——它改版本账，进程若在「退回 31」窗口里被杀，共享库会拒连。
#[tokio::test]
async fn pg_hand_recipe_books_a_v31_library_to_v32() {
    let Some(base) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v32 配方锁 PG 用例跳过");
        return;
    };
    let admin = sqlx::PgPool::connect(&base).await.unwrap();
    let (db, dsn) = super::pg_connect::fresh_db(&admin, &base, "recipe32").await;
    // 用例体不 panic：库由下一行收尾，不成立以 `Err` 返回
    let outcome = pg_v31_recipe_body(&dsn).await;
    sqlx::query(&format!("DROP DATABASE {db} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
    outcome.unwrap();
}

/// 以测试矩阵的形态连库（二维、tantivy 逃生舱）。
async fn connect_tantivy(dsn: &str) -> anyhow::Result<PgStore> {
    PgStore::connect(dsn, 2, Bm25Backend::Tantivy).await
}

/// 配方锁的用例体：不成立以 `Err` 返回。
async fn pg_v31_recipe_body(dsn: &str) -> Result<(), String> {
    {
        let s = connect_tantivy(dsn)
            .await
            .map_err(|e| format!("夹具：全新库首连应引导到当前版本：{e:#}"))?;
        let m = s
            .add_memory(&nm("升级前就有的记忆"))
            .await
            .map_err(|e| format!("夹具：{e:#}"))?;
        s.upsert_vector(&m.id, 2, &[0.6, 0.8])
            .await
            .map_err(|e| format!("夹具：{e:#}"))?;
        // 退回 v31 形态：列不在、版本账 31（全新库的账是单行）
        for stmt in [
            "ALTER TABLE memory_vectors DROP COLUMN content_hash",
            "UPDATE schema_migrations SET version = 31",
        ] {
            sqlx::query(stmt)
                .execute(&s.pool)
                .await
                .map_err(|e| format!("夹具：{stmt}：{e:#}"))?;
        }
    }
    // 停在 v31：拒开（报错点名「库 schema 版本过旧」）
    match connect_tantivy(dsn).await {
        Ok(_) => return Err("v31 库应被最低版本门拒开".into()),
        Err(e) if !format!("{e:#}").contains("库 schema 版本过旧") => {
            return Err(format!("拒开的报错应点名「库 schema 版本过旧」：{e:#}"));
        }
        Err(_) => {}
    }
    // 配方
    raw_pg(
        dsn,
        "ALTER TABLE memory_vectors ADD COLUMN IF NOT EXISTS content_hash TEXT",
    )
    .await;
    raw_pg(dsn, "INSERT INTO schema_migrations (version) VALUES (32)").await;
    let s2 = connect_tantivy(dsn)
        .await
        .map_err(|e| format!("配方记账后新二进制应能连上：{e:#}"))?;
    let hashes: Vec<Option<String>> =
        sqlx::query_scalar("SELECT content_hash FROM memory_vectors ORDER BY memory_id")
            .fetch_all(&s2.pool)
            .await
            .map_err(|e| format!("读哈希列：{e:#}"))?;
    if hashes != vec![None] {
        return Err(format!("升级前的向量行应还在且不带哈希（实得 {hashes:?}）"));
    }
    let stale = s2
        .stale_vector_ids(10, VECTOR_FP)
        .await
        .map_err(|e| format!("掉队扫描：{e:#}"))?;
    if !stale.is_empty() {
        return Err(format!(
            "升级前的向量没有哈希：不该被判掉队（实得 {stale:?}）"
        ));
    }
    let ver_row = sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
        .fetch_one(&s2.pool)
        .await
        .map_err(|e| format!("读版本账：{e:#}"))?;
    let (max, rows) = (
        ver_row.try_get::<i64, _>(0).unwrap(),
        ver_row.try_get::<i64, _>(1).unwrap(),
    );
    if max != PG_SCHEMA_VERSION {
        return Err(format!("配方记的版本应与常量一致（实得 {max}）"));
    }
    if rows != 2 {
        return Err(format!("单行账上配方应恰好追加一行（实得 {rows} 行）"));
    }
    Ok(())
}
