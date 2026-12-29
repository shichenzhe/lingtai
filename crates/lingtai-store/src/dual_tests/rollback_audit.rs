//! 回滚审计事件的双后端等价用例：`memories.rolled_back` 与回滚同一事务——
//! `from_status` 取事务内被快照的旧行状态、事件写不进去则回滚不发生、回滚没
//! 提交则事件不落。设计见 docs/specs/2026-12-23-rollback-audit-in-transaction.md §二。

use super::harness::*;
use crate::backend::{EVENT_MEMORIES_ROLLED_BACK, StoreBackend};
use crate::pg::{Bm25Backend, PgStore, ROLLBACK_LOCK_TIMEOUT_MS};
use crate::sqlite::SqliteStore;
use lingtai_types::model::{Memory, MemoryStatus, NewEvent};

/// 独立新库上的用例体不 panic——不成立以 `Err` 返回，库由调用方收尾。
type R<T> = Result<T, String>;

fn why(e: anyhow::Error) -> String {
    format!("{e:#}")
}

macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => {
        if !$cond {
            return Err(format!($($arg)*));
        }
    };
}

/// 建行（active）后人工归档——v1 是归档前的 active 行（建行不进版本链）。
async fn archived_row(b: &dyn StoreBackend) -> R<Memory> {
    let mut seed = nm("回滚审计的夹具正文：第一版");
    seed.status = MemoryStatus::Active;
    let m = b.add_memory(&seed).await.map_err(why)?;
    b.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .map_err(why)?;
    Ok(m)
}

async fn rolled_back_events(b: &dyn StoreBackend) -> anyhow::Result<Vec<crate::backend::Event>> {
    b.list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10).await
}

/// 回滚事务写进版本链的最新一条快照：`(reason, 快照里的 status)`。
async fn last_snapshot(b: &dyn StoreBackend, id: &str) -> (Option<String>, String) {
    let (_, _, reason, _, snapshot) = b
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
    (reason, status)
}

/// 回滚恰落一条、actor 取入参、payload 恰四键；`from_status` 等于同一事务写进版本链
/// 的快照里的 status（事务内被快照的旧行），`to_status` 等于还原后的状态；失败的
/// 回滚不落（矩阵）。
#[tokio::test]
async fn rollback_lands_one_rolled_back_event_taken_from_the_transaction_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = archived_row(b.as_ref()).await.unwrap();
        let out = b
            .rollback_memory(&m.id, 1, "human:bob", None)
            .await
            .unwrap();
        assert_eq!(out.memory.status, MemoryStatus::Active, "[{name}]");
        let evs = rolled_back_events(b.as_ref()).await.unwrap();
        assert_eq!(evs.len(), 1, "[{name}] 回滚恰落一条（实得 {}）", evs.len());
        assert_eq!(evs[0].actor, "human:bob", "[{name}] actor 取入参原值");
        assert_eq!(
            evs[0].payload,
            serde_json::json!({
                "memory_id": m.id,
                "version_no": 1,
                "from_status": "archived",
                "to_status": "active",
            }),
            "[{name}] payload 恰四键"
        );
        let (reason, snap_status) = last_snapshot(b.as_ref(), &m.id).await;
        assert_eq!(
            reason.as_deref(),
            Some("rollback to version 1"),
            "[{name}] 版本链末条是回滚写的那一条"
        );
        assert_eq!(
            evs[0].payload["from_status"], snap_status,
            "[{name}] from_status = 同一事务里被快照的旧行状态"
        );

        // → conflict 再回滚：from_status 记事务内的 conflict，不是写死的 archived
        b.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
            .await
            .unwrap();
        b.rollback_memory(&m.id, 1, "human:carol", None)
            .await
            .unwrap();
        let evs = rolled_back_events(b.as_ref()).await.unwrap();
        assert_eq!(evs.len(), 2, "[{name}] 两次回滚两条（实得 {}）", evs.len());
        let second = evs
            .iter()
            .find(|e| e.actor == "human:carol")
            .expect("第二次回滚的事件");
        assert_eq!(
            second.payload,
            serde_json::json!({
                "memory_id": m.id,
                "version_no": 1,
                "from_status": "conflict",
                "to_status": "active",
            }),
            "[{name}] from_status 取回滚事务内的状态"
        );

        // 版本不存在：事务回滚，不落事件
        assert!(
            b.rollback_memory(&m.id, 99, "human:dave", None)
                .await
                .is_err(),
            "[{name}] 版本不存在应 NotFound"
        );
        let evs = rolled_back_events(b.as_ref()).await.unwrap();
        assert_eq!(evs.len(), 2, "[{name}] 失败的回滚不落事件");

        // to_status 取回滚后的新行状态，不是写死的 active：待审起步 → 批准 → 归档，
        // 回到 v1（待审快照）
        let p = b
            .add_memory(&nm("回滚审计的夹具正文：待审起步"))
            .await
            .unwrap();
        b.set_status(&p.id, MemoryStatus::Active, "human:alice", "批准")
            .await
            .unwrap();
        b.set_status(&p.id, MemoryStatus::Archived, "human:alice", "人工归档")
            .await
            .unwrap();
        b.rollback_memory(&p.id, 1, "human:erin", None)
            .await
            .unwrap();
        let third = rolled_back_events(b.as_ref())
            .await
            .unwrap()
            .into_iter()
            .find(|e| e.actor == "human:erin")
            .expect("回到 v1 的那一次回滚落了事件");
        assert_eq!(
            third.payload,
            serde_json::json!({
                "memory_id": p.id,
                "version_no": 1,
                "from_status": "archived",
                "to_status": "pending",
            }),
            "[{name}] to_status 取回滚后的状态，不是写死的 active"
        );
    }
}

/// `rollback_memory` 把事务内读到的回滚前那一行带出来：`previous` 与调用前静读的那一行逐字段
/// 相同（PG 在 `SELECT … FOR UPDATE` 之后读）、就是同一事务快照进版本链的那一份；`memory`
/// 是回滚之后的那一行——内容与状态都回到目标版本（矩阵）。
#[tokio::test]
async fn rollback_carries_the_previous_row_out_of_the_transaction_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let mut seed = nm("前像夹具：第一版正文");
        seed.status = MemoryStatus::Active;
        let m = b.add_memory(&seed).await.unwrap();
        // 改内容再归档：链上 v1 = 第一版、v2 = 归档前的第二版
        let mut second = nm("前像夹具：第二版正文");
        second.title = Some("前像夹具：改过的标题".into());
        second.status = MemoryStatus::Active;
        b.update_memory(&m.id, &second, "human:alice", "edit")
            .await
            .unwrap();
        b.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
            .await
            .unwrap();
        let before = b.get_memory_quiet(&m.id).await.unwrap().expect("行在场");

        let out = b
            .rollback_memory(&m.id, 1, "human:bob", None)
            .await
            .unwrap();

        assert_eq!(
            out.previous, before,
            "[{name}] previous = 调用前那一行的逐字段原样"
        );
        let after = b
            .get_memory_quiet(&m.id)
            .await
            .unwrap()
            .expect("回滚后行在场");
        assert_eq!(out.memory, after, "[{name}] memory = 回滚之后的那一行");
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 回到第一版的状态"
        );
        assert_eq!(out.memory.title, m.title, "[{name}] 回到第一版的标题");
        assert_eq!(out.memory.body, m.body, "[{name}] 回到第一版的正文");
        assert_eq!(
            out.previous.status,
            MemoryStatus::Archived,
            "[{name}] 前像是归档态"
        );
        assert_eq!(
            out.previous.body, second.body,
            "[{name}] 前像的正文是第二版"
        );
        // 前像 = 同一事务快照进版本链的那一份（这条断言锁的是两者一致；读了几次观测不到）
        let (_, _, reason, _, snapshot) = b
            .list_versions(&m.id)
            .await
            .unwrap()
            .pop()
            .expect("版本链非空");
        assert_eq!(
            reason.as_deref(),
            Some("rollback to version 1"),
            "[{name}] 链末是回滚写的那一条"
        );
        let snap: serde_json::Value = serde_json::from_str(&snapshot).expect("快照是 JSON");
        assert_eq!(snap["status"], "archived", "[{name}] 快照里的状态 = 前像的");
        assert_eq!(
            snap["body"],
            second.body.as_str(),
            "[{name}] 快照里的正文 = 前像的"
        );
        assert_eq!(
            snap["title"], "前像夹具：改过的标题",
            "[{name}] 快照里的标题 = 前像的"
        );
    }
}

/// `RolledBack::has_vector` 如实（事务内一条主键查询）：没有向量行的行回滚后是 `false`；
/// 写了向量行（无条件写即可——向量不随回滚变）再回滚是 `true`；回滚不动向量行（矩阵）。
#[tokio::test]
async fn rollback_reports_whether_the_row_has_a_vector_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let m = archived_row(b.as_ref()).await.expect("夹具：建行并归档");
        assert!(
            b.get_all_vectors().await.unwrap().is_empty(),
            "[{name}] 夹具前提：没有向量行"
        );
        let out = b
            .rollback_memory(&m.id, 1, "human:bob", None)
            .await
            .unwrap();
        assert!(!out.has_vector, "[{name}] 没有向量行：has_vector = false");

        b.upsert_vector(&m.id, 2, &[0.25, 0.75]).await.unwrap();
        b.set_status(&m.id, MemoryStatus::Archived, "human:alice", "再归档")
            .await
            .unwrap();
        let target = b.list_versions(&m.id).await.unwrap().len() as i64;
        let out = b
            .rollback_memory(&m.id, target, "human:bob", None)
            .await
            .unwrap();
        assert!(out.has_vector, "[{name}] 有向量行：has_vector = true");
        assert_eq!(
            out.memory.status,
            MemoryStatus::Active,
            "[{name}] 夹具：回到再归档前的 active"
        );
        let vectors = b.get_all_vectors().await.unwrap();
        let ids: Vec<&str> = vectors.iter().map(|(v_id, _, _)| v_id.as_str()).collect();
        assert_eq!(ids, [m.id.as_str()], "[{name}] 回滚不动向量行");
    }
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
const DENY_MARK: &str = "lt deny memories.rolled_back";
const SQLITE_DENY_ON: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_deny_rolled_back",
    "CREATE TRIGGER lt_deny_rolled_back BEFORE INSERT ON events \
     WHEN NEW.kind = 'memories.rolled_back' \
     BEGIN SELECT RAISE(ABORT, 'lt deny memories.rolled_back'); END",
];
const SQLITE_DENY_OFF: &[&str] = &["DROP TRIGGER IF EXISTS lt_deny_rolled_back"];
const PG_DENY_ON: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_deny_rolled_back ON events",
    "DROP FUNCTION IF EXISTS lt_deny_rolled_back()",
    "CREATE FUNCTION lt_deny_rolled_back() RETURNS trigger LANGUAGE plpgsql AS $$ \
     BEGIN RAISE EXCEPTION 'lt deny memories.rolled_back'; END $$",
    "CREATE TRIGGER lt_deny_rolled_back BEFORE INSERT ON events FOR EACH ROW \
     WHEN (NEW.kind = 'memories.rolled_back') EXECUTE FUNCTION lt_deny_rolled_back()",
];
const PG_DENY_OFF: &[&str] = &[
    "DROP TRIGGER IF EXISTS lt_deny_rolled_back ON events",
    "DROP FUNCTION IF EXISTS lt_deny_rolled_back()",
];
/// 提交失败的报错标记（两后端各自的机制报出来的话）。
const SQLITE_COMMIT_MARK: &str = "FOREIGN KEY constraint failed";
const PG_COMMIT_MARK: &str = "lt forced commit failure";
/// 等行锁的上限到点时 PostgreSQL 的原话。
const LOCK_TIMEOUT_MARK: &str = "canceling statement due to lock timeout";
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

/// events 表上拒绝 `memories.rolled_back` 的触发器（装 / 拆，只拒这一个 kind）。
async fn deny_rolled_back(raw: &Raw, on: bool) -> R<()> {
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

/// 事件写不进去则整个回滚不发生：回滚答错（出自被拒的事件写入）、行与版本链不动、
/// 不落事件，别的事件照写；撤掉触发器后同一次回滚成功。
async fn denied_body(b: &dyn StoreBackend, raw: &Raw) -> R<()> {
    let m = archived_row(b).await?;
    deny_rolled_back(raw, true).await?;
    // 触发器装着的时候只取数、不断言（见文件头）
    let before = b.get_memory_quiet(&m.id).await.map_err(why);
    let out = b
        .rollback_memory(&m.id, 1, "human:bob", None)
        .await
        .map_err(why);
    let after = b.get_memory_quiet(&m.id).await.map_err(why);
    let versions = b.list_versions(&m.id).await.map_err(why);
    let events = rolled_back_events(b).await.map_err(why);
    let other = b
        .append_event(&NewEvent {
            kind: "probe.rollback-audit".into(),
            actor: "probe".into(),
            payload: serde_json::json!({ "n": 1 }),
        })
        .await
        .map_err(why);
    deny_rolled_back(raw, false).await?;
    let again = b
        .rollback_memory(&m.id, 1, "human:bob", None)
        .await
        .map_err(why);
    let again_events = rolled_back_events(b).await.map_err(why);

    let err = match out {
        Ok(m) => {
            return Err(format!(
                "事件被拒时回滚必须失败，实得 Ok（状态 {}）",
                m.memory.status.as_str()
            ));
        }
        Err(e) => e,
    };
    ensure!(err.contains(DENY_MARK), "失败应出自被拒的事件写入：{err}");
    let (before, after) = (before?, after?);
    ensure!(before.is_some(), "夹具：行在场");
    ensure!(
        after == before,
        "行不动（回滚前 {before:?}，实得 {after:?}）"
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
        "撤掉触发器后同一次回滚成功（实得 {}）",
        again.memory.status.as_str()
    );
    let again_events = again_events?;
    ensure!(
        again_events.len() == 1,
        "撤掉触发器后回滚落一条（实得 {}）",
        again_events.len()
    );
    Ok(())
}

/// 回滚没提交则事件不落：提交那一步才失败的回滚答错、行与版本链不动、事务内写的
/// 事件随事务回滚；撤掉之后同一次回滚成功。
async fn commit_fail_body(b: &dyn StoreBackend, raw: &Raw) -> R<()> {
    let m = archived_row(b).await?;
    let mark = fail_at_commit(raw, true).await?;
    let before = b.get_memory_quiet(&m.id).await.map_err(why);
    let out = b
        .rollback_memory(&m.id, 1, "human:bob", None)
        .await
        .map_err(why);
    let after = b.get_memory_quiet(&m.id).await.map_err(why);
    let versions = b.list_versions(&m.id).await.map_err(why);
    let events = rolled_back_events(b).await.map_err(why);
    fail_at_commit(raw, false).await?;
    let again = b
        .rollback_memory(&m.id, 1, "human:bob", None)
        .await
        .map_err(why);
    let again_events = rolled_back_events(b).await.map_err(why);

    let err = match out {
        Ok(_) => return Err("提交失败时回滚必须失败".into()),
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
        "行不动（回滚前 {before:?}，实得 {after:?}）"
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
        "撤掉之后同一次回滚成功（实得 {}）",
        again.memory.status.as_str()
    );
    let again_events = again_events?;
    ensure!(
        again_events.len() == 1,
        "撤掉之后回滚落一条（实得 {}）",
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

/// 事件写不进去则整个回滚不发生（矩阵；pg 臂在独立新库上）。用例体的错误带臂标签——
/// 两臂跑的是同一段体，失败在哪一臂只能从消息上分。
#[tokio::test]
async fn a_rejected_rolled_back_event_takes_the_whole_rollback_down_across_backends() {
    let (_dir, store, raw) = sqlite_arm();
    denied_body(&store, &raw)
        .await
        .map_err(|e| format!("[sqlite] {e}"))
        .unwrap();
    let Some(fresh) = pg_arm("rbdeny").await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，拒绝事件的 PG 臂跳过");
        return;
    };
    let outcome = denied_body(&fresh.pg, &fresh.raw).await;
    fresh.finish().await;
    outcome.map_err(|e| format!("[pg] {e}")).unwrap();
}

/// 回滚没提交则事件不落（矩阵；pg 臂在独立新库上）。
#[tokio::test]
async fn a_rollback_that_fails_at_commit_leaves_no_event_across_backends() {
    let (_dir, store, raw) = sqlite_arm();
    commit_fail_body(&store, &raw)
        .await
        .map_err(|e| format!("[sqlite] {e}"))
        .unwrap();
    let Some(fresh) = pg_arm("rbcommit").await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，提交失败的 PG 臂跳过");
        return;
    };
    let outcome = commit_fail_body(&fresh.pg, &fresh.raw).await;
    fresh.finish().await;
    outcome.map_err(|e| format!("[pg] {e}")).unwrap();
}

/// `from_status` 是行锁之下读到的那一行：回滚被挡在 `SELECT … FOR UPDATE` 上期间，
/// 持锁方把状态改成 conflict 再提交——事件记 conflict，不是回滚开始前的 archived。
/// 只有 PG 有这段交错（行锁）：SQLite 的回滚整段在连接锁里，造不出「锁前读到旧行」。
#[tokio::test]
async fn from_status_is_the_row_state_read_under_the_lock_on_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，行锁交错用例跳过");
        return;
    };
    let m = archived_row(&case.store).await.unwrap();
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    sqlx::query("SELECT id FROM memories WHERE id = $1 FOR UPDATE")
        .bind(&m.id)
        .fetch_one(&mut *hold)
        .await
        .unwrap();

    let store = case.store.clone();
    let id = m.id.clone();
    let rb = tokio::spawn(async move { store.rollback_memory(&id, 1, "human:bob", None).await });
    // 等回滚真的被挡在行锁上（别的会话在等锁、正在跑的就是那句 FOR UPDATE）。
    // 预算按墙钟计，比回滚事务自己的等锁上限短——持锁方一定在回滚撞上上限之前放行
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_millis(ROLLBACK_LOCK_TIMEOUT_MS - 500);
    let mut blocked = false;
    while std::time::Instant::now() < deadline {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE wait_event_type = 'Lock' AND query ILIKE '%FROM memories%FOR UPDATE%'",
        )
        .fetch_one(&raw)
        .await
        .unwrap();
        if waiting > 0 {
            blocked = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // 先放行再断言：被挡的回滚无论如何都要走完，不留悬挂任务
    sqlx::query("UPDATE memories SET status = 'conflict' WHERE id = $1")
        .bind(&m.id)
        .execute(&mut *hold)
        .await
        .unwrap();
    hold.commit().await.unwrap();
    let out = rb.await.unwrap();

    assert!(blocked, "回滚应在行锁上被挡住——交错没有成立");
    let out = out.unwrap();
    assert_eq!(
        out.memory.status,
        MemoryStatus::Active,
        "回滚在持锁方提交后完成"
    );
    assert_eq!(
        out.previous.status,
        MemoryStatus::Conflict,
        "带回的前像是行锁之下读到的那一行：持锁方改过的 conflict，不是回滚开始前的 archived"
    );
    let evs = rolled_back_events(&case.store).await.unwrap();
    let (reason, snap_status) = last_snapshot(&case.store, &m.id).await;
    assert_eq!(evs.len(), 1, "回滚恰落一条（实得 {}）", evs.len());
    assert_eq!(
        evs[0].payload,
        serde_json::json!({
            "memory_id": m.id,
            "version_no": 1,
            "from_status": "conflict",
            "to_status": "active",
        }),
        "from_status 取行锁之下读到的状态，不是回滚开始前的 archived"
    );
    assert_eq!(reason.as_deref(), Some("rollback to version 1"));
    assert_eq!(
        snap_status, "conflict",
        "被快照的旧行就是持锁方改过的那一行"
    );
}

/// 回滚等行锁有上限：被别的会话扣住的行锁挡住时，回滚在 `ROLLBACK_LOCK_TIMEOUT_MS`
/// 之后答错（行 / 版本链 / 事件都不动）并放开事件写序锁——同进程别的事件写入不再
/// 跟着挂；行锁放开后同一次回滚成功。只有 PG 有行锁等待（SQLite 的写入整体串行）。
#[tokio::test]
async fn a_rollback_waiting_on_a_row_lock_gives_up_and_frees_the_event_lock_on_pg() {
    let Some(case) = pg_only().await else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，等行锁上限用例跳过");
        return;
    };
    let m = archived_row(&case.store).await.unwrap();
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
    let raw = sqlx::PgPool::connect(&dsn).await.unwrap();
    let mut hold = raw.begin().await.unwrap();
    sqlx::query("SELECT id FROM memories WHERE id = $1 FOR UPDATE")
        .bind(&m.id)
        .fetch_one(&mut *hold)
        .await
        .unwrap();

    let before = case.store.get_memory_quiet(&m.id).await.unwrap();
    // 预算远宽于等锁上限：回滚必须在上限之内自己答错，而不是在这里被掐掉
    let budget = std::time::Duration::from_millis(ROLLBACK_LOCK_TIMEOUT_MS * 4);
    let started = std::time::Instant::now();
    let out = tokio::time::timeout(
        budget,
        case.store.rollback_memory(&m.id, 1, "human:bob", None),
    )
    .await;
    let waited = started.elapsed();
    // 先放行再断言：不留扣着行锁的事务
    hold.rollback().await.unwrap();
    let out = match out {
        Ok(out) => out.map_err(why),
        Err(_) => panic!(
            "回滚应在等锁上限（{ROLLBACK_LOCK_TIMEOUT_MS} 毫秒）之内答错—— \
             它在行锁上没有上限，事件写序锁跟着一直被持有"
        ),
    };
    let err = match out {
        Ok(m) => panic!(
            "行锁被扣住时回滚不应成功（实得 Ok，状态 {}）",
            m.memory.status.as_str()
        ),
        Err(e) => e,
    };
    assert!(
        waited.as_millis() as u64 + 250 >= ROLLBACK_LOCK_TIMEOUT_MS,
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
        rolled_back_events(&case.store).await.unwrap().is_empty(),
        "不落事件"
    );

    // 事件写序锁已放开：同进程别的事件写入不再等它
    let probe = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        case.store.append_event(&NewEvent {
            kind: "probe.rollback-lock-timeout".into(),
            actor: "probe".into(),
            payload: serde_json::json!({ "n": 1 }),
        }),
    )
    .await;
    assert!(
        probe.is_ok(),
        "回滚答错之后事件写序锁应已放开（别的事件写入 2 秒内返回）"
    );

    // 行锁放开后同一次回滚成功
    let again = case
        .store
        .rollback_memory(&m.id, 1, "human:bob", None)
        .await
        .unwrap();
    assert_eq!(again.memory.status, MemoryStatus::Active);
    assert_eq!(
        rolled_back_events(&case.store).await.unwrap().len(),
        1,
        "回滚恰落一条"
    );
}
