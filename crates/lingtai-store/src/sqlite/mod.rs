//! SQLite 底账 DAO（[`StoreBackend`] 的内置缺省实现）：open 即迁移
//! （两段式：新库 `user_version=0` 全序列初始化，现役库结构自愈，见
//! [`SqliteStore::open_with_dims`]）；同步 DAO 原样保留，对外数据面经
//! [`StoreBackend`] async trait 暴露（[`on_blocking_pool`] 桥阻塞调用）。

use std::path::Path;
use std::sync::Arc;

use anyhow::Context as _;
use rusqlite::{Connection, OptionalExtension, params};

use crate::backend::{
    AclRow, AliasRow, EVENT_USER_PURGED, Entity, ExportBundle, LoginCodeRow, MemoryOrder,
    NewLoginCode, PURGE_PAYLOAD_KINDS, PURGE_REASON_PLACEHOLDER, ProjectTeamRow, PurgeCounts,
    PurgeScope, Relation, ReplaceKind, Restored, Role, RolledBack, ScopeMetaRow, ScopeSel,
    ScopeView, StatsCounts, StoreBackend, TeamMemberRow, TimeRange, TokenRecord, TranscriptFilter,
    TranscriptSummary, TranscriptUpsert, UserRecord, VectorDimMismatch, VersionRow, Visibility,
    ensure_acl_input, ensure_alias_input, ensure_alias_name, ensure_asof_input,
    ensure_conflict_input, ensure_edge_hops, ensure_entity_input, ensure_handoff_input,
    ensure_relation_input, ensure_relation_scopes, ensure_scope_input, ensure_user_exists,
    escape_like, login_code_hash, normalize_entity_name, purged_actor, valid_username_shape,
};
use crate::backend::{MemFilter, SearchHit};
use crate::purge_ir::{PURGE_FULL_START, PURGE_OWNER_START, PURGE_TABLES_ORDER, purge_delete_sql};
use crate::query_ir::{Dialect, SqliteDialect};
use lingtai_types::model::{
    ConflictKind, ConflictRecord, ConflictResolution, ConflictStatus, CoreError,
    DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, HandoffRecord, HandoffStatus,
    Memory, MemoryStatus, MemoryType, NewConflict, NewEvent, NewHandoff, NewMemory, NewTranscript,
    ProposalKind, ProposalPatch, TranscriptRecord, is_proposal_memory,
    negative_proposal_version_msg, proposal_kind_of,
};

/// 当前 schema 版本（`PRAGMA user_version`）。两后端**独立计数**
/// （同名不同值曾是踩坑点）：v9 为 PG 专属 pg_search 索引（SQLite 跳号、
/// `user_version` 不经过 9；v10 transcripts owner 列起两链重新对齐）；
/// 本侧 v24 = Web UI 用户档案列（PG 侧的 24 是段 BM25 索引）、v25 =
/// prospective 两列（PG 侧同语义落 26——其 24/25 已被用户档案面占用）、
/// v26 = events (kind,at) 复合索引（PG 侧同语义落 27）、v27 = scope_meta 显示名列
/// （PG 侧同语义落 28）、v28 = memories 业务发生时间列（PG 侧同语义落 29）、
/// v29 = handoffs 池单改造（to_user 可空 + to_team 池位列；PG 侧同语义落 30）、
/// v30 = memories 置顶位列（PG 侧同语义落 31）、v31 = 向量内容哈希表
/// `mem_vec_hash`（PG 侧同语义落 32——给 `memory_vectors` 加列）。
/// 各步建表/加列语义见对应 migrate_vN / MIGRATE_VN 文档。
pub const SQLITE_SCHEMA_VERSION: i64 = 32;

/// 缺省向量维度（bge-m3 口径 1024）。sqlite-vec vec0 表按
/// open 时的 dims 建（[`SqliteStore::open_with_dims`]）；既有表的维度
/// 是事实源——以不同 dims 重开旧库时采用表内维度，读/回填路径不炸。
pub const DEFAULT_DIMS: usize = 1024;

/// SQLite 底账（[`StoreBackend`] 实现）。单连接 + Mutex 串行化访问；
/// 句柄可廉价克隆（[`Arc`] 共享同一连接），trait 桥接以此把工作移进
/// 阻塞线程池。
#[derive(Clone)]
pub struct SqliteStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    conn: std::sync::Mutex<rusqlite::Connection>,
    /// 向量维度：open 时固定为 vec0 表实际维度（既有表优先于
    /// open 参数），upsert/knn 的维度校验以此为准。
    dims: usize,
}

/// 进程级一次性注册 sqlite-vec 自动扩展（crate 官方加载方式：静态链接
/// C 扩展 + `sqlite3_auto_extension`，之后本进程打开的每个连接都装载
/// vec0 模块）。注册失败或探针失败 → open 明确报错，不静默
/// 降内存余弦。
static SQLITE_VEC_ONCE: std::sync::Once = std::sync::Once::new();
static SQLITE_VEC_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn register_sqlite_vec() -> anyhow::Result<()> {
    SQLITE_VEC_ONCE.call_once(|| {
        // 与 sqlite-vec crate 自带 rusqlite 测试同一加载形态
        #[allow(clippy::missing_transmute_annotations)]
        let rc = unsafe {
            rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute(
                sqlite_vec::sqlite3_vec_init as *const (),
            )))
        };
        SQLITE_VEC_OK.store(
            rc == rusqlite::ffi::SQLITE_OK,
            std::sync::atomic::Ordering::Relaxed,
        );
    });
    anyhow::ensure!(
        SQLITE_VEC_OK.load(std::sync::atomic::Ordering::Relaxed),
        "sqlite-vec 扩展注册失败：向量引擎不可用，拒绝打开库"
    );
    Ok(())
}

/// 向量维度事实源解析：既有 mem_vec 表（DDL 的 `float[N]`）优先——以
/// 不同 dims 重开旧库时采用表内维度，读/回填路径不因缺省 dims 楔死；
/// 无表 → open dims（建新表）。（legacy memory_vectors 表已随迁移
/// 截断废除，不可达。）
fn resolve_vec_dims(conn: &Connection, open_dims: usize) -> anyhow::Result<usize> {
    let ddl: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'mem_vec'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(ddl) = ddl {
        let dims = parse_vec0_dims(&ddl)
            .with_context(|| format!("mem_vec DDL 无法解析向量维度：{ddl}"))?;
        return Ok(dims);
    }
    Ok(open_dims)
}

/// 从 vec0 建表 DDL 里解析 `float[N]` 的 N。
fn parse_vec0_dims(ddl: &str) -> Option<usize> {
    let start = ddl.find("float[")? + "float[".len();
    let rest = &ddl[start..];
    let end = rest.find(']')?;
    rest[..end].parse().ok()
}

/// 在阻塞线程池上跑一段同步 sqlite 工作（rusqlite 为阻塞调用，直接在
/// async 上下文执行会拖慢同 runtime 的其它任务；与 lingtai-dream
/// encode.rs 的 on_blocking_pool 同一约定）。
async fn on_blocking_pool<T, F>(f: F) -> anyhow::Result<T>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .context("sqlite blocking task join failed")?
}

impl SqliteStore {
    /// 打开（或创建）底账库：启用 WAL 与外键后按 `PRAGMA user_version`
    /// 两段式迁移（与 PG「单基线 + 自愈」形态对齐）：
    /// `version==0` 的新库跑 DDL 全形 + 幂等初始化全序列（步序 = 历史版本
    /// 链序，见 [`open_with_dims`] 内联注）；`version==SQLITE_SCHEMA_VERSION`
    /// 的现役库走结构自愈（缺表补表/缺列补列/缺索引补索引）；两道拒绝门
    /// 之间的历史中间态库 bail。开库时最后把版本盖章到
    /// [`SQLITE_SCHEMA_VERSION`]。dims 取 [`DEFAULT_DIMS`]（1024）。
    pub fn open(path: &Path) -> anyhow::Result<SqliteStore> {
        Self::open_with_dims(path, DEFAULT_DIMS)
    }

    /// 同 [`SqliteStore::open`]，但显式指定向量维度（vec0 表按
    /// 此建；由 serve 的 `[llm.embedding] dims` 接线，缺省
    /// [`DEFAULT_DIMS`]）。既有 vec0 表的维度优先于本参数。
    pub fn open_with_dims(path: &Path, open_dims: usize) -> anyhow::Result<SqliteStore> {
        // 先注册扩展再开连接（auto extension 只对之后打开的连接生效）
        register_sqlite_vec()?;
        let conn = Connection::open(path)
            .with_context(|| format!("open sqlite store at {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .context("set journal_mode=WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .context("set foreign_keys=ON")?;
        // sqlite-vec 探针：静态注册后仍以 vec_version() 实证
        // vec0 模块在位——失败即明确报错，不静默降内存余弦
        let _: String = conn
            .query_row("SELECT vec_version()", [], |r| r.get(0))
            .context("sqlite-vec 扩展不可用：vec_version 探针失败")?;
        let dims = SqliteStore::init_schema(&conn, open_dims)?;
        // dims 漂移启动 warn（批 15b C2）：配置 dims ≠ 库内 vec0 表维度
        // ——库内维度是事实源（零漂移），静默按库内用会让新写入 embed
        // 维度不符被拒（记忆照存但缺向量）、查询向量维度不符 knn 报错。
        // warn 一次不阻断，需人工对齐 `[llm.embedding] dims`（或重建库）。
        if dims != open_dims {
            tracing::warn!(
                configured = open_dims,
                store = dims,
                "vector dims mismatch: 库内维度是事实源；新写入将缺向量、\
                 检索将报维度错——需人工对齐 [llm.embedding] dims"
            );
        }
        Ok(SqliteStore {
            inner: Arc::new(StoreInner {
                conn: std::sync::Mutex::new(conn),
                dims,
            }),
        })
    }

    /// 用 `VACUUM INTO` 导出独立快照（原子写：临时名 +
    /// rename 两步）：先落 `<dst>.tmp` 再 rename 到 `dst`——强退/断电至多
    /// 留下 .tmp 残留（下一轮快照覆盖 + 启动清扫），正式名要么完整要么
    /// 不存在，恢复侧只认正式名。临时名已存在时先删除（`VACUUM INTO`
    /// 拒绝覆盖已存在文件）；父目录缺失时先创建；rename 同目录内原子
    /// 替换既有正式名。
    pub(crate) fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        if let Some(parent) = dst.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create snapshot dir {}", parent.display()))?;
        }
        let tmp = crate::backend::snapshot_tmp_path(dst);
        if tmp.exists() {
            std::fs::remove_file(&tmp)
                .with_context(|| format!("remove existing snapshot tmp {}", tmp.display()))?;
        }
        let tmp_s = tmp.to_string_lossy().into_owned();
        {
            let conn = self.inner.conn.lock().unwrap();
            conn.execute("VACUUM INTO ?1", params![tmp_s])
                .context("VACUUM INTO snapshot")?;
        }
        std::fs::rename(&tmp, dst)
            .with_context(|| format!("rename snapshot {} -> {}", tmp.display(), dst.display()))?;
        Ok(())
    }
}

/// 把 CoreError 包成 rusqlite 行转换失败错误。
fn from_sql_conv(idx: usize, e: CoreError) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
}

/// 任意驱动错误（取 Display 原文）→ [`CoreError::Db`] 的统一入口；
/// types 侧不持驱动类型，驱动错误一律经此转字符串入芯。
pub fn db_err(e: impl std::fmt::Display) -> CoreError {
    CoreError::Db(e.to_string())
}

/// 小写 ULID。pub(crate)：pg.rs 复用同一 id 生成口径。
pub(crate) fn new_ulid() -> String {
    ulid::Ulid::new().to_string().to_lowercase()
}

/// events 专用单调 ULID：进程级 Mutex 保 `id 字典序 =
/// 插入序`——普通 ULID 同毫秒随机尾部使字典序与插入序无关，拉取游标
/// （`WHERE id > cursor`）会**漏投**同毫秒 id 较小的后插事件（双后端
/// 测试实证）。临界区内 `candidate <= last`（同毫秒随机位偏小 / 时钟
/// 回拨两形态）→ `last + 1`（随机位溢出自然进位到时间位，时间位不
/// 回退）。进程内单调只覆盖单进程写入（PG 的 api 副本拓扑下跨进程不保证，
/// 见 docs/architecture.md §10）；CLI/测试直写为串行场景天然无并发。
static MONO_EVENT_LAST: std::sync::Mutex<u128> = std::sync::Mutex::new(0);

pub(crate) fn monotonic_event_ulid() -> String {
    let mut last = MONO_EVENT_LAST.lock().unwrap();
    let mut candidate: u128 = ulid::Ulid::new().into();
    if candidate <= *last {
        candidate = *last + 1;
    }
    *last = candidate;
    ulid::Ulid::from(candidate).to_string().to_lowercase()
}

/// 跨重启播种（M-6 修复波）：open/connect 时以 DB 存量 max(id) 抬升
/// 单调静态——时钟回拨重启期间新 id 不低于存量（否则游标停高位、新
/// 事件全漏投直至时钟追平）。坏串（非 ULID）静默跳过——存量脏数据
/// 不阻断启动。
pub(crate) fn seed_monotonic_event_ulid_db(db_max: Option<&str>) {
    let Some(max) = db_max else { return };
    let Ok(v) = ulid::Ulid::from_string(max) else {
        return;
    };
    let mut last = MONO_EVENT_LAST.lock().unwrap();
    let db_max: u128 = v.into();
    if db_max > *last {
        *last = db_max;
    }
}

/// RFC3339 UTC 时间戳（固定 9 位纳秒：字符串定长，字典序即时间序）。
/// `pub(crate)`：query_ir 的 SqliteDialect TTL-TEXT 绑定复用本口（单源）。
pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

mod acl_team;
mod backend_bridge;
mod compliance;
mod conflicts;
mod entity_graph;
mod events;
mod handoffs;
mod login_codes;
mod memories;
mod migrations;
mod retrieval;
mod stats_cache;
#[cfg(test)]
mod tests;
mod transcripts;
mod triggers;
mod users_auth;
mod webhooks;

// 跨 crate 消费面再导出（pg.rs 头部 use crate::sqlite::{...} 路径零改）
pub(crate) use memories::{
    SnapshotRow, Snapshoted, applied_proposal_final_msg, applied_proposal_reapply_msg,
    cross_scope_proposal_msg, illegal_archived_msg, memory_snapshot_json, not_archived_msg,
    parse_snapshot_full, restore_target_status, stale_pinned_msg, stale_proposal_msg,
    stale_restore_msg, stale_rollback_msg, stale_scope_msg,
};
