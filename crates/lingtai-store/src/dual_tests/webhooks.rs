//! webhooks 域 PG 用例（CRUD/事件游标/自愈）。

use crate::pg::{Bm25Backend, PG_GUARD, PgStore};
use lingtai_types::model::NewEvent;
use sqlx::Row;

/// PG 面镜像（sqlite 侧见 sqlite.rs `webhooks_crud_and_cursor_
/// semantics`）：CRUD 六法 + 游标/增量读语义逐断言等价——create 游标
/// 初值 = 当时最大 event id、list id 升序含 disabled、update 部分字段、
/// delete 幂等、list_events_since ULID 升序排他。
#[tokio::test]
async fn webhooks_crud_and_events_since_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，webhooks PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
    // 清场（重跑幂等；events 为共享库历史行不清——游标断言自适应口径）
    sqlx::query("DELETE FROM webhooks")
        .execute(&store.pool)
        .await
        .unwrap();
    let pre_max: Option<String> = sqlx::query("SELECT max(id) FROM events")
        .fetch_one(&store.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();

    let w0 = store
        .create_webhook("http://a.example/hook", "s0", &[])
        .await
        .unwrap();
    assert_eq!(
        w0.last_delivered_id,
        pre_max.unwrap_or_default(),
        "空库（或共享库现状）游标 = 当时最大 event id"
    );
    assert!(w0.enabled);
    let e1 = store
        .append_event(&NewEvent {
            kind: "handoff.created".into(),
            actor: "u1".into(),
            payload: serde_json::json!({"x": 1}),
        })
        .await
        .unwrap();
    let e2 = store
        .append_event(&NewEvent {
            kind: "memories.approved".into(),
            actor: "dream".into(),
            payload: serde_json::json!({}),
        })
        .await
        .unwrap();
    let w1 = store
        .create_webhook("http://b.example/hook", "s1", &["handoff.*".into()])
        .await
        .unwrap();
    assert_eq!(w1.last_delivered_id, e2, "游标初值 = 当时最大 event id");

    let all = store.list_webhooks().await.unwrap();
    assert_eq!(all.len(), 2, "幂等清场后恰两行");
    assert_eq!(all[0].id, w0.id, "id 升序");
    assert_eq!(
        all[1].kinds,
        vec!["handoff.*".to_string()],
        "kinds JSONB 解码"
    );

    let upd = store
        .update_webhook(&w0.id, None, Some(&["memories.*".into()]), Some(false))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(upd.url, "http://a.example/hook", "None 字段不动");
    assert_eq!(upd.kinds, vec!["memories.*".to_string()]);
    assert!(!upd.enabled);
    assert!(
        store
            .update_webhook("01NOPE", Some("http://c.example"), None, None)
            .await
            .unwrap()
            .is_none(),
        "不存在行 → None"
    );
    store.set_webhook_cursor(&w1.id, &e2).await.unwrap();
    assert_eq!(
        store.list_webhooks().await.unwrap()[1].last_delivered_id,
        e2
    );

    // 共享测试库含历史 events 行——since 全量读按「定位 e1」断言
    let since = store.list_events_since("", 1000).await.unwrap();
    let pos1 = since.iter().position(|ev| ev.id == e1).expect("e1 应在列");
    assert_eq!(
        since[pos1 + 1].id,
        e2,
        "插入序即 id 字典序（单调 ULID，ULID 升序）"
    );
    assert_eq!(since[pos1].payload["x"], 1, "payload JSONB 解码回 JSON 值");
    let after1 = store.list_events_since(&e1, 10).await.unwrap();
    assert!(
        after1.iter().all(|ev| ev.id != e1),
        "after_id 排他（不含边界）"
    );
    assert!(after1.iter().any(|ev| ev.id == e2), "e2 在 e1 之后");
    assert_eq!(
        store.list_events_since("", 1).await.unwrap().len(),
        1,
        "limit"
    );

    assert!(store.delete_webhook(&w0.id).await.unwrap());
    assert!(
        !store.delete_webhook(&w0.id).await.unwrap(),
        "再删幂等 false"
    );
    assert_eq!(store.list_webhooks().await.unwrap().len(), 1);
}

/// ② PG 自愈面（迁移截断改造：原 v18→v19 链式重放部分
/// 随历史版本链废除而删，保留现役自愈面）：已记版本 + DROP 表 →
/// reconnect 基线列归一/自愈段补建空表，DAO 随即可用。
#[tokio::test]
async fn webhooks_self_heal_pg() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，webhooks 自愈 PG 用例跳过");
        return;
    };
    let _g = PG_GUARD.lock().await;
    let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("connect 应建全形基线");
    store.truncate_for_test().await.expect("truncate PG 测试表");
    assert!(
        store.list_webhooks().await.unwrap().is_empty(),
        "零回填（空表起步）"
    );
    // DAO 随即可用
    let w = store
        .create_webhook("http://m.example/h", "sec", &[])
        .await
        .unwrap();
    assert!(store.delete_webhook(&w.id).await.unwrap());

    // 自愈：DROP 表 → reconnect 补建空表
    sqlx::query("DROP TABLE webhooks")
        .execute(&store.pool)
        .await
        .expect("drop webhooks for self-heal shape");
    drop(store);
    let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("reconnect 应自愈补建 webhooks");
    let healed: Option<String> = sqlx::query("SELECT to_regclass('webhooks')::text")
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    assert!(healed.is_some(), "自愈补建订阅表");
    assert!(s2.list_webhooks().await.unwrap().is_empty(), "空表起步");
}
