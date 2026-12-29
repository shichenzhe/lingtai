//! sqlite 方言单测（批 14 T5 展平+按域拆目录：原单文件 mod tests 壳
//! 去除〔路径 sqlite::tests::*〕，12 域文件纯搬移，行字节恒等——各子
//! 模块 `use super::*` 取共享助手）。
use super::migrations::{column_exists, migrate_v29, table_exists};
use super::*;

mod cursor_plans;
mod export_purge;
mod handoffs_proposals;
mod memories;
mod queries;
mod schema_status;
mod scope_team;
mod snapshots_events;
mod transcripts;
mod users_tokens;
mod vectors_scope;
mod webhooks_scans;

// ---- 共享助手（跨域消费：临时库/基础记忆与转录夹具） ----

/// 测试库宿主（T-C3 TMPDIR 泄漏修复）：`SqliteStore::open(NamedTempFile::new()
/// .path())` 的内联临时值在语句末尾——连接还开着——就把主库文件 unlink，
/// SQLite 关连接时收不回 `-wal`/`-shm` 边车，每跑一次测试就往 TMPDIR 漏
/// 两个文件。改由宿主结构体持有目录：字段按声明序 drop，先关 Store 连接、
/// 再由 TempDir 递归清掉库文件与边车（[`tmp_store_drop_leaves_no_residue`]）。
struct TmpStore {
    store: SqliteStore,
    _dir: tempfile::TempDir,
}

impl std::ops::Deref for TmpStore {
    type Target = SqliteStore;
    fn deref(&self) -> &SqliteStore {
        &self.store
    }
}

fn tmp_store() -> TmpStore {
    let dir = tempfile::tempdir().unwrap();
    // dims=2：向量用例的最小维度（dims 在 open 固定）
    let store = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
    TmpStore { store, _dir: dir }
}

fn nm(body: &str) -> NewMemory {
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
