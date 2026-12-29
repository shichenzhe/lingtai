//! 跨 crate 测试夹具单一来源（批 14 T5 C③ 夹具同源收口）。
//!
//! 双后端等价用例的公共宿主与夹具（Harness/PgCase/setup 族/构造器）——
//! crate 内 cfg(test)（dual_tests）与跨 crate dev-dep（memory
//! tests/pg_facade 等）两形态共用；可见性经 `test-util` feature 门控
//! （release 构建恒关），与 pg::truncate_for_test/PG_GUARD 同门。

use rusqlite::OptionalExtension as _;

use crate::backend::StoreBackend;
use crate::pg::{Bm25Backend, PG_GUARD, PgStore};
use crate::sqlite::SqliteStore;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory, NewTranscript, ProposalPatch};
use std::sync::Arc;

/// 双后端用例集：sqlite 恒在（临时目录隔离，可并行）；pg 仅当
/// `LINGTAI_TEST_PG_DSN` 已设（未设 → skip-warn，默认路径零依赖 PG）。
/// 宿主结构持有 TempDir 与串行锁守卫，活到测试结束。
///
/// 本容器的既有 PG 夹具全部显式 `bm25_backend = "tantivy"`
///（逃生舱——该容器无 pg_search，既有断言不动应全绿）；
/// pg_search 主路径用例走 [`pgsearch_only`]（单容器两库矩阵下 =
/// `lingtai-pg17-all` @15436 的 lingtai_test 库，
/// `LINGTAI_TEST_PGSEARCH_DSN` skip-if-missing 门）。
pub struct Harness {
    pub _dir: tempfile::TempDir,
    // struct 字段**按声明序** drop
    // （非局部变量逆序）——cases（含 PG 池 = 守卫
    // 会话持有者）声明在 _pg_guard **之前**，drop 时池先关、guard 后放
    // （同向）：半开连接滞留窗口推出互斥区外，下一用例
    // 取锁时旧池连接已先行关闭。
    pub cases: Vec<(&'static str, Arc<dyn StoreBackend>)>,
    /// 守卫在场性可读（消费方按持锁窗口形态分派 unguarded 副本）。
    pub _pg_guard: Option<tokio::sync::MutexGuard<'static, ()>>,
}

pub async fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    // dims=2 与 PG 侧 connect(dsn, 2) 对齐（KNN 双后端同维度断言）
    let sqlite = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
    let mut cases = vec![("sqlite", Arc::new(sqlite) as Arc<dyn StoreBackend>)];
    let mut guard = None;
    match std::env::var("LINGTAI_TEST_PG_DSN") {
        Ok(dsn) => {
            let g = PG_GUARD.lock().await;
            let pg = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
                .await
                .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
            pg.truncate_for_test().await.expect("truncate PG 测试表");
            cases.push(("pg", Arc::new(pg) as Arc<dyn StoreBackend>));
            guard = Some(g);
        }
        Err(_) => {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，双后端用例仅跑 sqlite");
        }
    }
    Harness {
        cases,
        _pg_guard: guard,
        _dir: dir,
    }
}

/// PG 独有用例宿主：字段序裁定 = store 在前、guard 在
/// 后——struct 字段按声明序 drop，使 store（sqlx 池 = 守卫会话持有者）**先于**
/// PG_GUARD 释放，半开连接滞后窗口（colima 转发断开延迟）结构上被推出
/// 互斥区外（Harness 字段序同手法）。
pub struct PgCase {
    pub store: PgStore,
    /// 守卫可显式移出（未持锁形态回落 pgsearch_only 自带锁）。
    pub _guard: tokio::sync::MutexGuard<'static, ()>,
}

/// PG 独有用例的 setup：同上，但只返回 PG store + 串行锁守卫。
pub async fn pg_only() -> Option<PgCase> {
    let dsn = std::env::var("LINGTAI_TEST_PG_DSN").ok()?;
    let g = PG_GUARD.lock().await;
    let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
        .await
        .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
    store.truncate_for_test().await.expect("truncate PG 测试表");
    Some(PgCase { store, _guard: g })
}

/// pg_search 主路径用例的 setup：`LINGTAI_TEST_PGSEARCH_DSN`
/// skip-if-missing 门（未设 → None，用例跳过 PG 侧断言）。连接固定
/// `Bm25Backend::PgSearch`（缺省主路径）。串行锁取 [`PG_GUARD`]
/// （与 tantivy 套同一把）——2026-11-25 单容器三库合并后 connect 所取
/// 守卫 key 跨库可见，独立锁并发会令守卫断言假红。
pub async fn pgsearch_only() -> Option<PgCase> {
    let dsn = std::env::var("LINGTAI_TEST_PGSEARCH_DSN").ok()?;
    let g = PG_GUARD.lock().await;
    let store = PgStore::connect(&dsn, 2, Bm25Backend::PgSearch)
        .await
        .expect("LINGTAI_TEST_PGSEARCH_DSN 已设但连接失败");
    store.truncate_for_test().await.expect("truncate PG 测试表");
    Some(PgCase { store, _guard: g })
}

/// pg_search 主路径连接的 **harness 窗口内** 形态：
/// 调用方经 [`harness`] 已持 [`PG_GUARD`]（`Harness::_pg_guard` 在场）
/// 时使用——本函数**不再取进程内锁**（同任务对 tokio Mutex 重入 =
/// 自死锁，T1 遗留形态），改走 [`PgStore::connect_with_pool_unguarded`]
/// （api 副本形态：不取 advisory 守卫锁，可与 harness 持锁
/// store 同实例并存）。
///
/// 根因背景：session advisory lock 键固定
/// 且**按 database 互斥**（harness 与 pgsearch 段连同一个库，仍互斥）；且 `drop(PgStore)` 后
/// 守卫会话经 sqlx 池**异步**关闭——锁释放滞后于 store 生命周期。T1 的
/// 「pgsearch 先行段（自带锁）→ 释放 → harness 再取锁连接」结构每测
/// 两次持锁生命周期，第二段连接常撞上第一段（或他测）滞后释放的守卫
/// 会话 → fail-fast 假红。收口：单测试单 PG_GUARD 窗口 + 单
/// advisory lock 生命周期（harness store 独占持锁），pgsearch 段以
/// unguarded 副本并存。
pub async fn pgsearch_under_guard() -> Option<PgStore> {
    let dsn = std::env::var("LINGTAI_TEST_PGSEARCH_DSN").ok()?;
    let store = PgStore::connect_with_pool_unguarded(&dsn, 2, 4, Bm25Backend::PgSearch)
        .await
        .expect("LINGTAI_TEST_PGSEARCH_DSN 已设但连接失败");
    store.truncate_for_test().await.expect("truncate PG 测试表");
    Some(store)
}

pub fn nm(body: &str) -> NewMemory {
    NewMemory {
        type_: MemoryType::Episodic,
        scope: "personal:hjx".into(),
        title: Some("t".into()),
        body: body.into(),
        confidence: 0.6,
        status: MemoryStatus::Pending,
        tags: vec!["proj".into()],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}

pub fn nt(session_id: &str, content: &str) -> NewTranscript {
    NewTranscript {
        owner: "default".into(),
        machine: "mac1".into(),
        project: "p".into(),
        session_id: session_id.into(),
        agent: "claude-code".into(),
        content: content.into(),
        untrusted: false,
    }
}

/// 显式 owner 的转录夹具（nt 的 owner 参数化形态）。
pub fn nt_owner(owner: &str, session_id: &str, content: &str) -> NewTranscript {
    NewTranscript {
        owner: owner.into(),
        ..nt(session_id, content)
    }
}

pub fn patch_of(body: &str) -> ProposalPatch {
    ProposalPatch {
        title: None,
        body: Some(body.to_string()),
        tags: None,
        confidence: None,
    }
}

/// 测试夹具：scope 参数化的记忆夹具（nm 的 scope 变体——跨 scope
/// 对照的用例在用）。
pub fn nm_scope(body: &str, scope: &str) -> NewMemory {
    NewMemory {
        scope: scope.into(),
        ..nm(body)
    }
}

/// 测试夹具：绕过写入口直改向量行的哈希列——造「存量行」：升级前写入的行记的是只认内容的
/// 旧算法哈希（[`crate::backend::content_hash`]），带指纹的自愈不该碰它。`dir` 是 harness 的
/// 临时目录（sqlite 库文件所在）；PG 臂经 `LINGTAI_TEST_PG_DSN` 另开一条连接。
pub async fn set_vector_hash_raw(
    b: &Arc<dyn StoreBackend>,
    dir: &std::path::Path,
    id: &str,
    hash: &str,
) {
    match b.as_ref().backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "UPDATE mem_vec_hash SET content_hash = ?1 WHERE memory_id = ?2",
                rusqlite::params![hash, id],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query("UPDATE memory_vectors SET content_hash = $1 WHERE memory_id = $2")
                .bind(hash)
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 读回向量行的哈希列（绕过契约面直读）：没有哈希 / 没有向量行时 `None`。
pub async fn vector_hash_raw(
    b: &Arc<dyn StoreBackend>,
    dir: &std::path::Path,
    id: &str,
) -> Option<String> {
    match b.as_ref().backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.query_row(
                "SELECT content_hash FROM mem_vec_hash WHERE memory_id = ?1",
                [id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()
            .unwrap()
            .flatten()
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            let out = sqlx::query_scalar::<_, Option<String>>(
                "SELECT content_hash FROM memory_vectors WHERE memory_id = $1",
            )
            .bind(id)
            .fetch_optional(&pool)
            .await
            .unwrap()
            .flatten();
            pool.close().await;
            out
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 测试夹具：绕过写入面直插一条存量 `memory_edges` 行（边 DAO 已随记忆边
/// 图谱退役——清除类路径的用例改用直插；canonical 存储序由本函数保证）。
pub async fn seed_edge(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, a: &str, z: &str) {
    let (src, dst) = if a <= z { (a, z) } else { (z, a) };
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
                 VALUES (?1, ?2, 0.5, 'rule:knn', '2026-01-01T00:00:00Z')",
                rusqlite::params![src, dst],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(
                "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at) \
                 VALUES ($1, $2, 0.5, 'rule:knn', now())",
            )
            .bind(src)
            .bind(dst)
            .execute(&pool)
            .await
            .unwrap();
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 测试夹具：直插 `gen_cache` 行（gen_cache DAO 已随 L0 退役删除——
/// 批 H 表停写不删，purge 级联用例经直 SQL 夹具种行，断言原样保留）。
pub async fn seed_gen_cache(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, key: &str) {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.execute(
                "INSERT INTO gen_cache (cache_key, payload, fingerprint, updated_at) \
                 VALUES (?1, '{}', 'fp', '2026-12-15T00:00:00.000000000Z')",
                rusqlite::params![key],
            )
            .unwrap();
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query(
                "INSERT INTO gen_cache (cache_key, payload, fingerprint, updated_at) \
                 VALUES ($1, '{}', 'fp', '2026-12-15T00:00:00.000000000Z')",
            )
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 测试夹具：直数 `gen_cache` 里 `cache_key` 是否在场（种行对侧断言）。
pub async fn gen_cache_present(
    b: &Arc<dyn StoreBackend>,
    dir: &std::path::Path,
    key: &str,
) -> bool {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM gen_cache WHERE cache_key = ?1",
                rusqlite::params![key],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
                > 0
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM gen_cache WHERE cache_key = $1")
                .bind(key)
                .fetch_one(&pool)
                .await
                .unwrap()
                > 0
        }
        other => panic!("unknown backend {other}"),
    }
}

/// 测试夹具：直数 `memory_edges` 里触达 `id` 的存量行（任一端命中）。
pub async fn edges_touching(b: &Arc<dyn StoreBackend>, dir: &std::path::Path, id: &str) -> i64 {
    match b.backend_name() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
            conn.query_row(
                "SELECT COUNT(*) FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
                rusqlite::params![id],
                |r| r.get(0),
            )
            .unwrap()
        }
        "postgres" => {
            let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
            let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
            sqlx::query_scalar::<_, i64>(
                "SELECT COUNT(*) FROM memory_edges WHERE src_id = $1 OR dst_id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
        other => panic!("unknown backend {other}"),
    }
}
