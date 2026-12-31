//! PG 底账 DAO（[`StoreBackend`] 的团队部署实现）：sqlx 非宏查询
//! （只走 `sqlx::query()`/`query_scalar()` 运行时 API + 手工 row 映射，
//! 不用 `query!` 宏，编译期不连库）。
//!
//! 迁移双轨：`schema_migrations(version BIGINT PRIMARY KEY)` 逐版推进，
//! v1..v7 与 SQLite `user_version` 链语义等价（v1 基础表——tags/sources 用
//! JSONB、ULID TEXT 主键、时间列 timestamptz；v2 transcripts 按
//! (machine, session_id) 去重 + 唯一索引；v3 dream_state；v4 memory_vectors
//! ——pgvector 形态一次到位，`embedding vector(<dims>)`；v5 HNSW 余弦
//! 索引 `vector_cosine_ops`，KNN `ORDER BY embedding <=> $1 LIMIT k` 吃序；
//! v6 scope_acl 权限表——`(scope, "user")` 主键 + role CHECK 约束，`user`
//! 为 PG 保留字故列名带引号；v7 gen_cache 生成物缓存表——L0 会话摘要的
//! 指纹缓存，列全 TEXT 与 SQLite 同形）；v9（PG 专属）pg_search
//! BM25 索引——**仅 pg_search 模式执行 DDL**（tantivy 逃生舱跳过 DDL
//! 但照记版本；SQLite user_version 不动——SQLite 形态零变化）；
//! v10 transcripts owner 列 + 唯一索引换代
//! `(owner, machine, session_id)`——与 SQLite 同号对齐。
//!
//! 时间映射：PG timestamptz ↔ [`Memory`] 的 RFC3339 字符串（读出统一
//! 格式化为固定 9 位纳秒形式，与 SQLite 同形，字典序 = 时间序）。
//!
//! 快照：`snapshot_to` = `pg_dump -Fc` 子进程（二进制读
//! `PG_DUMP_BIN` env，缺省 `pg_dump`；缺失时返回 Err——降级铁则口径，
//! serve 侧表现为启动 warn"快照不可用"、备份循环跳过）。
//!
//! 凭据卫生（评审修复轮 1）：DSN 密码不进 argv（ps 全员可见）也不进
//! 错误链/日志——子进程密码经 `PGPASSWORD` env 传递，错误消息经
//! [`redact_dsn`] 脱敏（保留 host/port/dbname 定位信息）。

use std::path::Path;
use std::sync::Arc;

use anyhow::Context as _;
use chrono::{DateTime, SubsecRound, Utc};
use sqlx::pool::PoolConnection;
use sqlx::postgres::PgPoolOptions;
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Row};

use crate::backend::{
    AclRow, AliasRow, EVENT_USER_PURGED, Entity, ExportBundle, KnnFilter, LoginCodeRow,
    MemoryOrder, NewLoginCode, PURGE_PAYLOAD_KINDS, PURGE_REASON_PLACEHOLDER, ProjectTeamRow,
    PurgeCounts, PurgeScope, Relation, ReplaceKind, Restored, Role, RolledBack, ScopeMetaRow,
    ScopeSel, ScopeView, StatsCounts, StoreBackend, TeamMemberRow, TimeRange, TokenRecord,
    TranscriptFilter, TranscriptSummary, TranscriptUpsert, UserRecord, VectorDimMismatch,
    VersionRow, Visibility, ensure_acl_input, ensure_alias_input, ensure_alias_name,
    ensure_asof_input, ensure_conflict_input, ensure_edge_hops, ensure_entity_input,
    ensure_handoff_input, ensure_relation_input, ensure_relation_scopes, ensure_scope_input,
    ensure_user_exists, escape_like, login_code_hash, normalize_entity_name, purged_actor,
    valid_username_shape,
};
use crate::backend::{MemFilter, SearchHit};
use crate::purge_ir::{PURGE_FULL_START, PURGE_OWNER_START, PURGE_TABLES_ORDER, purge_delete_sql};
use crate::query_ir::Dialect;
use crate::sqlite::{
    SnapshotRow, Snapshoted, applied_proposal_final_msg, applied_proposal_reapply_msg,
    cross_scope_proposal_msg, illegal_archived_msg, memory_snapshot_json, monotonic_event_ulid,
    new_ulid, not_archived_msg, parse_snapshot_full, restore_target_status,
    seed_monotonic_event_ulid_db, stale_pinned_msg, stale_proposal_msg, stale_restore_msg,
    stale_rollback_msg, stale_scope_msg,
};
use lingtai_types::model::{
    ConflictKind, ConflictRecord, ConflictResolution, ConflictStatus, CoreError,
    DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, HandoffRecord, HandoffStatus,
    Memory, MemoryStatus, MemoryType, NewConflict, NewEvent, NewHandoff, NewMemory, NewTranscript,
    ProposalKind, ProposalPatch, TranscriptRecord, is_proposal_memory,
    negative_proposal_version_msg, proposal_kind_of,
};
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
mod transcripts;
mod triggers;
mod users_auth;
mod webhooks;
#[cfg(test)]
pub(crate) use migrations::extversion_at_least;
use migrations::*;

/// 当前 schema 版本（`schema_migrations` 最大已应用版本）。两后端
/// **独立计数**（同名不同值曾是踩坑点）：v9 为 PG 专属 pg_search 索引
/// （SQLite user_version 不经过 9；v10 transcripts owner 列起与 SQLite
/// 重新对齐）；本侧 v24 = 段 BM25 索引（SQLite 链的 24 是用户档案列——
/// 同号不同义）、v25 = 用户档案列（老库经此步补列）、v26 = prospective
/// 两列（与 SQLite `migrate_v25` 语义等价——其 24/25 已被档案面占用）、
/// v27 = events (kind,at) 复合索引（与 SQLite `migrate_v26` 语义等价）、
/// v28 = scope_meta 显示名列（与 SQLite `migrate_v27` 语义等价）、
/// v29 = memories 业务发生时间列（与 SQLite `migrate_v28` 语义等价）、
/// v30 = handoffs 池单改造（与 SQLite `migrate_v29` 语义等价）、
/// v31 = memories 置顶位列（与 SQLite `migrate_v30` 语义等价）、v32 =
/// `memory_vectors.content_hash` 向量内容哈希列（与 SQLite `migrate_v31`
/// 语义等价——其侧单独建 `mem_vec_hash` 表）。
/// 各步建表/加列语义见对应 MIGRATE_VN / migrate_vN 文档。
pub const PG_SCHEMA_VERSION: i64 = 33;

/// serve 单写者守卫的 session advisory lock key。
/// 取值理由：高 48 位 = `"LINGTA"` ASCII（0x4C 49 4E 47 54 41）——应用
/// 指纹，与同库其他潜在 advisory lock 使用方（人工/运维脚本）错开；
/// 低 16 位 = `0x0014`（= 20），留低位供未来换代（改
/// key = 换锁语义 = 显式决策）。固定 magic 常量、非 DSN 派生——同库
/// 同 key 才构成单写者互斥，跨库天然隔离。pub：serve
/// 启动 info 行（advisory lock acquired）与本常量同源，防两处漂移。
pub const SERVE_GUARD_ADVISORY_KEY: i64 = 0x4C49_4E47_5441_0014;

/// 守卫探活失败回调——收诊断文案。
/// 生产闭包由 serve 注入：`tracing::error!` + `std::process::exit(1)`
/// （fail-closed，宁可停服不可双写）；测试闭包 channel 发送（锁定判定
/// 逻辑而非 exit 本身）。
pub type GuardProbeFail = Arc<dyn Fn(&str) + Send + Sync>;

/// PG 形态 BM25 通道选择：`[storage.postgres]
/// bm25_backend` 配置键的归一形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bm25Backend {
    /// ParadeDB pg_search 引擎内置 BM25（缺省）：memories 数据与全文索引
    /// 同库；connect 预建扩展 + 代际校验（≥ 0.25）+ v9 索引 + 自愈。
    PgSearch,
    /// 本地 tantivy（逃生舱）：无法安装 pg_search 的环境走本地 tantivy
    /// ——不探测扩展、不建 bm25 索引，门面走本地 tantivy 全链路。
    Tantivy,
}

impl Bm25Backend {
    /// 配置串解析（serve/cli 两入口同源经此收口）：未知取值明确报错
    ///（启动面，不静默回退——拼写错误连错通道比报错更糟）。
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "pg_search" => Ok(Self::PgSearch),
            "tantivy" => Ok(Self::Tantivy),
            other => Err(anyhow::anyhow!(
                "未知 [storage.postgres] bm25_backend = \"{other}\"\
                 （可选 \"pg_search\" | \"tantivy\"）"
            )),
        }
    }

    /// 配置串形态（日志/测试用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PgSearch => "pg_search",
            Self::Tantivy => "tantivy",
        }
    }
}

/// PG 底账（[`StoreBackend`] 实现）。`connect` 即迁移（extension 预检 +
/// schema_migrations 逐版推进；全新库 / 待引导库上的并发首连由
/// [`BootLock`] 排队）；PgPool 天然 Clone/共享，连接由池管理。
/// connect 成功同时取 session 级 advisory lock（serve 单写者守卫，
/// 见 [`SERVE_GUARD_ADVISORY_KEY`]）——锁绑下方专用守卫连接，随句柄
/// 生命周期存续。守卫语义 = 「一库一调度器持有者」
/// （role = all/worker）；unguarded 入口
/// （[`PgStore::connect_with_pool_unguarded`]）跳过取锁段（api 副本）。
#[derive(Clone)]
pub struct PgStore {
    pub(crate) pool: PgPool,
    /// serve 单写者守卫：专用连接（`pool.acquire()` 长持，不参与
    /// 池化借还竞争），其 PG 会话持有 session 级
    /// `pg_try_advisory_lock`。**Arc 共享**（preflight ①：PgStore Clone
    /// 克隆的是同一守卫句柄，不二次加锁、不破坏单写者唯一性）。占用
    /// 计入 pool 语义（preflight ②：max_pool 条连接中恒有 1 条为守卫，
    /// 业务可用 = max_pool - 1；README 部署节注记由 T2 承接）。最后
    /// 一个 PgStore 句柄（及探活任务，见 [`PgStore::spawn_guard_probe`]）
    /// drop → 守卫连接归还/关闭 → session 锁自动释放（连接纪律：不显式
    /// UNLOCK，全靠 session 生命周期）。内裹 tokio Mutex——探活
    /// 周期任务经 `&mut *guard` 独占借用同连接跑自检（业务路径零触碰，
    /// 探活自身经 interval 天然串行；connect 时一次性取锁与首拍探针同
    /// 一互斥面）。`Option` 化——None = 不持锁形态
    /// （api 角色 / 测试用，经 [`PgStore::connect_with_pool_unguarded`]
    /// 进入），守卫连接与锁的绑定语义不变。
    pub(crate) _guard: Option<Arc<tokio::sync::Mutex<PoolConnection<Postgres>>>>,
    /// events 写序锁——单调 ULID 的 Mutex 只保**生成序**，
    /// 池上并发 INSERT 下「大 id 已提交、小 id 在飞」窗口会让游标读面
    /// 越过后漏投。本锁把「生成 + INSERT」封进同一 async 临界域（事件
    /// 写频率低，争用可忽略）。**每个 PgStore 实例一把**（`connect` 各建、
    /// Clone 共享同一把；serve 进程只建一个实例，等价于进程级——api 副本是
    /// 另一个进程，不在锁域内）；事务内插事件的路径经 [`PgStore::event_write_tx`] 进锁域。
    pub(crate) event_write_lock: Arc<tokio::sync::Mutex<()>>,
    /// 原始 DSN（pg_dump 快照用）。
    pub(crate) dsn: String,
    /// 向量维度（connect 固定，v4 建表透传，upsert 校验）。
    pub(crate) dims: usize,
    /// BM25 通道：pg_search 模式承担 BM25 检索
    ///（[`StoreBackend::bm25_native`] true）；tantivy 逃生舱回落门面
    /// 本地索引。
    pub(crate) bm25: Bm25Backend,
}

/// 首启引导锁的键高位（`"LING"` ASCII，advisory lock 64 位键的高 32 位）；
/// 低 32 位取库 OID——advisory lock 的键空间按 database 隔离（PG17
/// 实测同实例跨库不互斥），按库派生键只是把同一隔离面写显式；键值不变。
/// 与 serve 守卫锁（[`SERVE_GUARD_ADVISORY_KEY`]）同族不同键，互不干涉。
const BOOT_ADVISORY_CLASS: i64 = 0x4C49_4E47;

/// 首启引导锁：池外专用连接持 session 级 advisory lock，drop 关闭
/// 连接即释放（不占业务池配额；不显式 UNLOCK）。消费方 =
/// [`PgStore`] 的首连引导。
pub struct BootLock {
    /// 持锁连接：只为随句柄 drop 关闭（= 释放锁）而持有，不执行查询。
    _conn: sqlx::PgConnection,
}

impl BootLock {
    /// 取锁：阻塞等锁，[`boot_lock_wait`] 窗口耗尽即明确报错并点名
    /// 持锁会话（best-effort 诊断，取不到不影响主错误文案）——持锁方
    /// 崩溃后连接滞留时不无限等。
    pub async fn acquire(dsn: &str) -> anyhow::Result<Self> {
        Self::acquire_with_wait(dsn, boot_lock_wait()).await
    }

    /// 显式等锁窗口（毫秒）的取锁——测试与运维脚本用；生产走
    /// [`Self::acquire`]。
    pub async fn acquire_with_wait(dsn: &str, wait_ms: u64) -> anyhow::Result<Self> {
        let mut conn = <sqlx::PgConnection as sqlx::Connection>::connect(dsn)
            .await
            .with_context(|| format!("connect boot lock at {}", redact_dsn(dsn)))?;
        let oid: i32 = sqlx::query_scalar(
            "SELECT oid::int FROM pg_database WHERE datname = current_database()",
        )
        .fetch_one(&mut conn)
        .await
        .context("read database oid for boot lock")?;
        let key = boot_lock_key(oid);
        sqlx::query("SELECT set_config('lock_timeout', $1, false)")
            .bind(format!("{wait_ms}ms"))
            .execute(&mut conn)
            .await
            .context("set lock_timeout for boot lock")?;
        if let Err(e) = sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut conn)
            .await
        {
            let timed_out = e
                .as_database_error()
                .is_some_and(|d| d.code().as_deref() == Some("55P03"));
            if !timed_out {
                return Err(e).context("pg_advisory_lock 执行失败（首启引导）");
            }
            let holders = advisory_holders(&mut conn, key).await;
            let diag = if holders.is_empty() {
                String::new()
            } else {
                format!("（持锁会话 {holders}）")
            };
            anyhow::bail!(
                "首启引导锁等待超时（{wait_ms}ms）：另一个实例正在初始化此库\
                 （建扩展 / 迁移 / 建图），或其持锁连接已滞留{diag}——\
                 前者稍后重启即可，后者清掉该会话后重启"
            );
        }
        Ok(Self { _conn: conn })
    }
}

/// 引导锁键：高 32 位应用指纹 + 低 32 位库 OID。
pub fn boot_lock_key(db_oid: i32) -> i64 {
    (BOOT_ADVISORY_CLASS << 32) | i64::from(db_oid)
}

/// 等锁窗口（毫秒）：缺省 120000，env `LINGTAI_TEST_BOOT_LOCK_WAIT_MS`
/// 仅供测试缩短。
fn boot_lock_wait() -> u64 {
    std::env::var("LINGTAI_TEST_BOOT_LOCK_WAIT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(120_000)
}

/// 事件写序锁域里的事务等行锁的上限（毫秒）：rollback / restore / fire / ack / purge 持着事件写序锁
/// 改 `memories` 行，行锁被别的会话扣住不放时同实例的事件写入会跟着停——到点答错、
/// 写序锁随事务释放。经 [`PgStore::event_write_tx`] 以事务级 `lock_timeout` 下发。
pub(crate) const EVENT_LOCK_ROW_WAIT_MS: u64 = 5_000;

/// 稳态库判定（只读）：版本账记到当前版本，且本通道依赖的扩展都在场。
/// 版本账缺席 / 版本不等 / 扩展缺席 → false（按待引导处理）。读失败的
/// 错误原样上抛。
async fn boot_complete(pool: &PgPool, bm25: Bm25Backend) -> anyhow::Result<bool> {
    let table: Option<String> = sqlx::query("SELECT to_regclass('schema_migrations')::text")
        .fetch_one(pool)
        .await
        .context("probe schema_migrations")?
        .try_get(0)
        .context("probe schema_migrations")?;
    if table.is_none() {
        return Ok(false);
    }
    let version: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
            .fetch_one(pool)
            .await
            .context("read schema_migrations max version")?;
    if version != PG_SCHEMA_VERSION {
        return Ok(false);
    }
    let names: Vec<String> = if bm25 == Bm25Backend::PgSearch {
        vec!["vector".into(), "pg_search".into()]
    } else {
        vec!["vector".into()]
    };
    let want = names.len() as i64;
    let have: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_extension WHERE extname::text = ANY($1)")
            .bind(names)
            .fetch_one(pool)
            .await
            .context("probe installed extensions")?;
    Ok(have == want)
}

/// 扩展预建：预建则空转；服务端缺扩展 → 明确报错（pg_search 另带
/// 代际门）。
async fn create_extensions(pool: &PgPool, bm25: Bm25Backend) -> anyhow::Result<()> {
    sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
        .execute(pool)
        .await
        .context(
            "vector 扩展不可用：请在 PG 服务端安装 pgvector，\
             并对该库授予 CREATE EXTENSION 权限或由 DBA 预建",
        )?;
    if bm25 == Bm25Backend::PgSearch {
        sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_search")
            .execute(pool)
            .await
            .context(
                "pg_search 扩展不可用：部署三形态——\
                 ① 带 pg_search 的 PG 镜像（仓库样例 deploy/compose 用\
                 lingtai-pg17-all，自带 pg_search + pgvector + AGE；用\
                 paradedb/paradedb 须钉明确版本，latest 已漂到 PG19）；\
                 ② 既有 PG 安装 deb/rpm/pgk 包（PG15+）并设置\
                 shared_preload_libraries = 'pg_search'（必需；pgvector 为\
                 pg_search 自身依赖）；③ 托管 PG 无法 preload 时设\
                 [storage.postgres] bm25_backend = \"tantivy\" 逃生舱\
                 （沿用本地 tantivy）",
            )?;
        check_pg_search_generation(pool, bm25).await?;
    }
    Ok(())
}

/// pg_search 代际门（只读）：extversion < 0.25 的旧 API 代际不支持。
async fn check_pg_search_generation(pool: &PgPool, bm25: Bm25Backend) -> anyhow::Result<()> {
    if bm25 != Bm25Backend::PgSearch {
        return Ok(());
    }
    let ver: String =
        sqlx::query("SELECT extversion FROM pg_extension WHERE extname = 'pg_search'")
            .fetch_one(pool)
            .await
            .context("read pg_search extversion")?
            .try_get(0)
            .context("read pg_search extversion")?;
    anyhow::ensure!(
        extversion_at_least(&ver, 0, 25),
        "pg_search 版本过旧：extversion = {ver}，需 ≥ 0.25 的新 API 代际\
         （USING bm25 索引 + |||/&&& 操作符 + pdb.score()；0.17 旧 API\
         @@@+JSON 配置不支持——不为旧 API 写双路径，请升级）"
    );
    Ok(())
}

/// advisory lock 持锁会话诊断（best-effort）：`pg_stat_activity` 可见性
/// 受角色权限限制，取不到回空串；库过滤（`a.datname`）——`pg_locks` 是
/// 实例级视图。
async fn advisory_holders(conn: &mut sqlx::PgConnection, key: i64) -> String {
    let Ok(rows) = sqlx::query(
        "SELECT a.pid, coalesce(a.client_addr::text, '?') \
         FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
         WHERE l.locktype = 'advisory' AND l.objsubid = 1 \
           AND (l.classid::bigint << 32 | l.objid::bigint) = $1 \
           AND a.datname = current_database()",
    )
    .bind(key)
    .fetch_all(conn)
    .await
    else {
        return String::new();
    };
    rows.iter()
        .map(|r| {
            // pg_locks.pid / pg_stat_activity.pid 列类型为 int4
            // （i32）：以 i64 解码必失败被 unwrap_or 吞成 0
            let pid: i32 = r.try_get(0).unwrap_or(0);
            let addr: String = r.try_get(1).unwrap_or_else(|_| "?".into());
            format!("pid {pid}@{addr}")
        })
        .collect::<Vec<_>>()
        .join("，")
}

impl PgStore {
    /// 连接 + 迁移（池上限缺省 4，测试路径）；BM25 通道显式指定（
    /// 主路径 `pg_search` / 逃生舱 `tantivy`——serve 经
    /// [`PgStore::connect_with_pool`] 接 `[storage.postgres]` 两键）。
    pub async fn connect(dsn: &str, dims: usize, bm25: Bm25Backend) -> anyhow::Result<PgStore> {
        Self::connect_with_pool(dsn, dims, 4, bm25).await
    }

    /// 同 [`PgStore::connect`]，但显式指定连接池上限（serve 的
    /// `[storage.postgres] max_pool` 接线；钳 ≥2——守卫连接计入
    /// pool 语义恒占 1 条，0/1 连接池无法服务任何业务查询）与 BM25 通道
    /// （serve 的 `[storage.postgres] bm25_backend` 接线）。
    ///
    /// 成功返回 = 已取得 serve 单写者 session advisory lock
    /// （先自愈后锁）；锁被占 → Err（fail-fast）。
    /// 守卫语义 = 「一库一调度器持有者」（role = all/worker）：
    /// 第二持锁实例 fail-fast 照旧；api 副本走
    /// [`PgStore::connect_with_pool_unguarded`]。
    pub async fn connect_with_pool(
        dsn: &str,
        dims: usize,
        max_pool: u32,
        bm25: Bm25Backend,
    ) -> anyhow::Result<PgStore> {
        Self::connect_with_pool_inner(dsn, dims, max_pool, bm25, true).await
    }

    /// unguarded 形态——跳过 advisory lock 取锁段，其余
    /// 路径（pg_search 代际门 / migrate / v9 自愈）与
    /// [`PgStore::connect_with_pool`] 逐字节一致。serve `role = "api"`
    /// 副本走此入口：不持锁不占守卫连接，同库可与 worker 并存。
    pub async fn connect_with_pool_unguarded(
        dsn: &str,
        dims: usize,
        max_pool: u32,
        bm25: Bm25Backend,
    ) -> anyhow::Result<PgStore> {
        Self::connect_with_pool_inner(dsn, dims, max_pool, bm25, false).await
    }

    /// connect 族公共主体（`take_guard` 只分岔守卫段——false 时
    /// 跳过取锁段不占守卫连接，其余路径与 guarded 逐字节一致）。
    async fn connect_with_pool_inner(
        dsn: &str,
        dims: usize,
        max_pool: u32,
        bm25: Bm25Backend,
        take_guard: bool,
    ) -> anyhow::Result<PgStore> {
        anyhow::ensure!(
            (1..=16000).contains(&dims),
            "pg vector dims {dims} 越界（pgvector 支持 1..=16000）"
        );
        let pool = PgPoolOptions::new()
            // 钳 ≥2——守卫连接计入 pool 语义（preflight
            // ②），恒占 1 条；max_pool=1 时业务查询将无连接可借，钳到 2
            // 保「守卫 1 条 + 业务至少 1 条」最低可用形态
            .max_connections(max_pool.max(2))
            .connect(dsn)
            .await
            // 错误链只含脱敏 DSN——密码不随 anyhow 链
            // 进日志/告警（redact 保留 scheme/user/host/port/dbname 定位信息）
            .with_context(|| format!("connect postgres store at {}", redact_dsn(dsn)))?;
        // 首连引导的并发防护：全新库 / 待引导库上多实例同时首连，会并发
        // 跑同一批 `CREATE … IF NOT EXISTS`——IF NOT EXISTS 挡不住并发
        // （互相看不见未提交的行，输家撞唯一约束）。稳态库（版本最新且
        // 扩展齐）无 DDL 待做，不取锁直接走；否则先取库级引导锁再建
        // 扩展，把并发的引导排成一队（持锁方跑完，后到者进锁时一切已在
        // 位，幂等空转）。
        // 迁移必须留在锁的作用域内：锁连接随 `_boot` 在 else 块末释放，
        // 写在块外等于迁移仍无锁并发（建表同样撞唯一约束）。
        if boot_complete(&pool, bm25).await? {
            check_pg_search_generation(&pool, bm25).await?;
            migrate(&pool, dims, bm25).await?;
        } else {
            let _boot = BootLock::acquire(dsn).await?;
            create_extensions(&pool, bm25).await?;
            migrate(&pool, dims, bm25).await?;
        }
        // dims 漂移启动 warn（批 15b C2，与 sqlite `resolve_vec_dims`
        // 对称）：既有 memory_vectors 表 embedding 列维度（pgvector
        // typmod 直接存维度）与配置不符 → warn 一次不阻断（新写入将缺
        // 向量、检索将报维度错——需人工对齐）。新库（migrate 刚按 dims
        // 建）恒一致，零噪音。
        let store_dims: Option<i32> = sqlx::query_scalar(
            "SELECT atttypmod FROM pg_attribute \
             WHERE attrelid = 'memory_vectors'::regclass \
               AND attname = 'embedding' AND NOT attisdropped",
        )
        .fetch_optional(&pool)
        .await
        .context("read memory_vectors embedding dims")?;
        if let Some(store_dims) = store_dims.filter(|d| *d > 0 && *d as usize != dims) {
            tracing::warn!(
                configured = dims,
                store = store_dims,
                "vector dims mismatch: 库内维度是事实源；新写入将缺向量、\
                 检索将报维度错——需人工对齐 [llm.embedding] dims"
            );
        }
        // 先自愈后锁——自愈是 migrate 内的只读
        // 诊断 + 修复，锁语义纯 serve 实例面）：自愈完成后、返回句柄前，
        // 从池取专用守卫连接执行 session 级 `pg_try_advisory_lock`。
        // 锁与守卫连接绑定（长持不借还，见结构体 guard 字段注记）；
        // false → fail-fast 明确报错（不重试不自旋不静默）。
        // `take_guard = false`（api 角色经
        // [`PgStore::connect_with_pool_unguarded`] 进入）整体跳过本段
        // ——不取锁不占守卫连接，同库可与持锁调度器并存。
        let guard = if take_guard {
            let mut guard = pool
                .acquire()
                .await
                .context("acquire serve guard connection")?;
            // 短窗口重试——半开连接残留（测试进程被杀后
            // colima 代理断开延迟，守卫锁滞留秒级自灭型）在容忍窗口内被
            // 吸收；「不无限等不自旋」保留：真双调度器
            // 冲突在窗口耗尽后仍得同样明确的诊断。窗口缺省 2000ms（4 次
            // 尝试、间隔 window/3），env 注入仅供测试快跑。
            let window_ms = std::env::var("LINGTAI_TEST_GUARD_RETRY_WINDOW_MS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(2000);
            let interval = std::time::Duration::from_millis(window_ms / 3);
            let mut attempts: u32 = 1;
            let mut locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                .bind(SERVE_GUARD_ADVISORY_KEY)
                .fetch_one(&mut *guard)
                .await
                .context("pg_try_advisory_lock 执行失败（serve 守卫）")?;
            while !locked && attempts < 4 {
                tokio::time::sleep(interval).await;
                attempts += 1;
                locked = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                    .bind(SERVE_GUARD_ADVISORY_KEY)
                    .fetch_one(&mut *guard)
                    .await
                    .context("pg_try_advisory_lock 执行失败（serve 守卫）")?;
            }
            if !locked {
                // 持锁方诊断（best-effort）：pg_stat_activity 可见性受角色权限
                // 限制，取不到不影响主错误文案（明确报错铁则优先）。
                // 库过滤（a.datname）：pg_locks 实例级视图，单容器两库矩阵
                // 下它库同键守卫行同样可见——不过滤会把非阻塞方的它库
                // 持锁会话误列进诊断文案。
                let holders = advisory_holders(&mut guard, SERVE_GUARD_ADVISORY_KEY).await;
                let diag = if holders.is_empty() {
                    String::new()
                } else {
                    format!("；持锁会话 {holders}")
                };
                anyhow::bail!(
                    "serve 单写者守卫失败（语义 = 一库一调度器持有者）：\
                     session advisory lock {SERVE_GUARD_ADVISORY_KEY:#x} 被占——另一\
                     调度器持有者（server.role = all/worker）已持有此库；api 副本\
                     不持锁可并存（server.role = \"api\"），如确需多调度器实例，\
                     请各自使用独立 PG 库{diag}（{window_ms}ms 窗口内已重试\
                     {attempts} 次仍被占；明确报错，不无限等不自旋）"
                );
            }
            Some(Arc::new(tokio::sync::Mutex::new(guard)))
        } else {
            None
        };
        // M-6 修复波：跨重启播种单调 ULID（DB max id 进静态——时钟回拨
        // 重启期间新 id 不低于存量，游标不悬空漏投）
        seed_monotonic_event_ulid_db(
            sqlx::query("SELECT max(id) FROM events")
                .fetch_optional(&pool)
                .await
                .context("read max event id for monotonic seed")?
                .and_then(|r| r.try_get::<Option<String>, _>(0).ok().flatten())
                .as_deref(),
        );
        Ok(PgStore {
            pool,
            _guard: guard,
            dsn: dsn.to_string(),
            dims,
            bm25,
            event_write_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// spawn 守卫连接 split-brain 探活
    /// 任务。周期经**守卫连接自身**（`self._guard` Arc 同源——
    /// 同连接探活才能发现 TCP 半开，借池连接探活测的是别的连接）跑锁
    /// 持有自检（持锁诊断同款探针谓词）：
    /// `SELECT 1 FROM pg_locks WHERE locktype='advisory' AND objsubid=1
    /// AND (classid::bigint<<32|objid::bigint)=$1 AND 库过滤`——既探活又
    /// 验证锁还在（连接活但锁被清的极端态同覆盖；库过滤防它库同键行
    /// 遮蔽失锁判定——pg_locks 实例级视图）。探针查询以
    /// `tokio::time::timeout` 10s 封顶（T1 评审 Minor-1）：黑洞分区
    /// （包静默丢弃无 RST/FIN）下查询永不返回——超时 = 失败，与查询
    /// Err 同路交 `on_fail`，fail-closed 不被挂起。查询 Err、超时
    /// **或**零行 → 构造诊断
    /// 文案（split-brain 风险说明 + idle_session_timeout/NAT 排查指引 +
    /// 退出语义）交 `on_fail` 后任务收尾（失败只报一次——生产闭包
    /// `exit(1)` 不返回；测试闭包返回即止）。成功静默零日志（
    /// 可观察面不变，仅 PG 侧每周期一条轻查询）。
    ///
    /// 周期用 `tokio::time::interval`（首拍立即——启动即验一次接线，
    /// 此后每 `secs` 一拍）；`secs = 0` → 不 spawn（serve
    /// `guard_probe_secs` 逃生舱，回无探活行为），返回 `None`。
    /// （spec §2）：`_guard == None`（unguarded 形态）同样直接返回
    /// `None`——不持锁无守卫可探（防御性；serve 层已按角色条件调用）。
    /// 返回 `JoinHandle` 供测试 `abort` 自理生命周期（生产忽略——任务随
    /// 进程存续；serve 持句柄 drop 不取消 detached 任务）。
    pub fn spawn_guard_probe(
        &self,
        secs: u32,
        on_fail: GuardProbeFail,
    ) -> Option<tokio::task::JoinHandle<()>> {
        if secs == 0 {
            return None;
        }
        let Some(guard) = self._guard.clone() else {
            // 不持锁形态（api 角色）无守卫可探——不 spawn
            // （防御性；serve 层已按角色条件调用）
            return None;
        };
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(u64::from(secs)));
        Some(tokio::spawn(async move {
            loop {
                tick.tick().await;
                // 作用域收窄互斥守卫：回调（含生产 exit）前归还锁——
                // 失败收尾后连接可继续被借用（测试路径），不悬挂互斥面
                let cause = {
                    let mut conn = guard.lock().await;
                    // 超时包裹：黑洞分区（包被
                    // 静默丢弃，无 RST/FIN——NAT/防火墙状态表清空后的
                    // 典型态）下探针查询永不返回，fail-closed 会被无限
                    // 挂起。10s 封顶：超时 = 失败，与查询 Err 同路交
                    // on_fail（不区分病因——守卫连接此后无论如何不可
                    // 信；生产即 exit，测试回调后任务收尾，无需复位）。
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        sqlx::query_scalar::<_, i32>(
                            "SELECT 1 FROM pg_locks WHERE locktype = 'advisory' \
                             AND objsubid = 1 \
                             AND (classid::bigint << 32 | objid::bigint) = $1 \
                             AND database = (SELECT oid FROM pg_database \
                                             WHERE datname = current_database())",
                        )
                        .bind(SERVE_GUARD_ADVISORY_KEY)
                        // 双解引用：MutexGuard → PoolConnection →（DerefMut）
                        // &mut PgConnection——sqlx Executor 的 impl 面（0.8.6
                        // 无 &'c mut PoolConnection impl，经 Deref 落到连接）
                        .fetch_optional(&mut **conn),
                    )
                    .await
                    {
                        // 活且持锁（SELECT 1 常量列，有行即持锁）：
                        // 成功静默，零日志
                        Ok(Ok(Some(_))) => continue,
                        // 连接失联（idle_session_timeout/NAT/terminate）——
                        // 探针查询本身失败
                        Ok(Err(e)) => {
                            format!("探针查询失败——守卫连接失联/被掐断：{e:#}")
                        }
                        // 黑洞分区挂起（Minor-1）：超时即失败，同路 fail-closed
                        Err(_) => "探针查询超时（10s）——守卫连接疑入黑洞态\
                              （包被静默丢弃，无 RST/FIN，连接既不可用也\
                              不可证活）"
                            .to_string(),
                        // 连接活着但锁不在（锁被清除/会话已换代）
                        Ok(Ok(None)) => "锁不在——守卫连接活着但 session advisory lock 已不在\
                              （锁被清除或会话已换代）"
                            .to_string(),
                    }
                };
                let msg = format!(
                    "serve 单写者守卫 split-brain 探活失败：{cause}。\
                     session advisory lock {SERVE_GUARD_ADVISORY_KEY:#x} 的持有已\
                     不可证，本实例若继续服务将有双写（split-brain）风险——\
                     fail-closed 处置：记录本错误后进程立即退出（exit 1，宁可\
                     停服不可双写——单写者保证的运行期延伸）。排查指引：\
                     ① PG 侧 idle_session_timeout 与中间 NAT/防火墙的空闲连接\
                     回收（守卫连接长时无流量最易被静默掐断——本探针即为此\
                     设）；② 确认无第二个 serve 实例连同一库（多实例请各自\
                     独立 PG 库）；③ 排查处置后重启本实例重新取锁。"
                );
                on_fail(&msg);
                break;
            }
        }))
    }

    /// 测试置零：清全部数据表，RESTART IDENTITY CASCADE。
    /// memory_edges 入列（存量边表的清除用例直插边行——不清会跨用例残留）。project_team 入列
    /// （归属映射行同属测试数据——不清会跨用例残留，list 的全量
    /// 断言会被污染）。handoffs 入列（交接单行同属测试数据——
    /// 列表/放行断言同会跨用例残留）；entities / entity_relations 入列
    /// （实体与关系行同属测试数据——不清会跨用例残留，entities_for 的
    /// 全量与 relations_from_entities 的去重断言会被污染）。
    /// team_members / scope_meta 入列（成员与档位行同属测试数据——不清
    /// 会跨用例残留，list_team_members/list_scope_meta 的全量断言会被
    /// 污染）。user_tokens 入列（令牌行同属测试数据——不清会跨
    /// 用例残留，list_tokens 的全量与 UNIQUE 兜底断言会被污染；
    /// RESTART IDENTITY 同步归零 BIGSERIAL，issue_token 的 id 升序断言
    /// 不被上轮残号顶偏）。entity_aliases 入列（别名行同属
    /// 测试数据——不清会跨用例残留，list_entity_aliases 的全量升序与
    /// 幂等不重复行断言会被污染）。conflicts 入列（矛盾对行同属
    /// 测试数据——本批建表面先行入列，T3 落表后队列断言同理需要）。
    /// 测试夹具专用（清空全部业务表）——可见性经 `test-util` feature
    /// 门控（本 crate cfg(test) 与跨 crate dev-dep 测试两形态可编译；
    /// release 构建恒关）。生产禁用。
    #[cfg(any(test, feature = "test-util"))]
    #[doc(hidden)]
    pub async fn truncate_for_test(&self) -> anyhow::Result<()> {
        sqlx::query(
            "TRUNCATE memories, memory_versions, transcripts, events, dream_state, \
             memory_vectors, scope_acl, gen_cache, users, memory_edges, project_team, \
             handoffs, entities, entity_relations, team_members, scope_meta, user_tokens, \
             entity_aliases, conflicts, transcript_vectors, webhooks RESTART IDENTITY CASCADE",
        )
        .execute(&self.pool)
        .await
        .context("truncate PG test tables")?;
        Ok(())
    }

    /// 导出独立快照（原子写：临时名 + rename 两步）：
    /// `pg_dump -Fc` 先落 `<dst>.tmp` 再 rename 到 `dst`——强退/断电至多
    /// 留下 .tmp 残留（下一轮快照覆盖 + 启动清扫），正式名要么完整要么
    /// 不存在，恢复侧只认正式名。父目录缺失时先创建。二进制读
    /// `PG_DUMP_BIN` env（缺省 `pg_dump`）——缺失/失败返回 Err（错误带
    /// stderr），降级铁则由调用方收口（serve 启动 warn"快照不可用"、
    /// 备份循环跳过）。
    ///
    /// Important-1（评审）：argv 不含密码——DSN 剥密码后作连接参数，密码
    /// 经 `PGPASSWORD` env 递给子进程（argv 对 ps 全员可见，env 只对本机
    /// 同 uid 进程可见）。
    pub(crate) async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        if let Some(parent) = dst.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create snapshot dir {}", parent.display()))?;
        }
        let tmp = crate::backend::snapshot_tmp_path(dst);
        let bin = std::env::var("PG_DUMP_BIN").unwrap_or_else(|_| "pg_dump".to_string());
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.arg("--format=custom")
            .arg("--file")
            .arg(&tmp)
            .arg(strip_dsn_password(&self.dsn));
        if let Some(password) = dsn_password(&self.dsn) {
            cmd.env("PGPASSWORD", password);
        }
        let out = cmd.output().await.with_context(|| {
            format!("spawn {bin}（PG 快照不可用；可安装 pg 客户端或设 PG_DUMP_BIN 指路）")
        })?;
        if !out.status.success() {
            anyhow::bail!(
                "pg_dump 失败（退出码 {:?}）：{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::fs::rename(&tmp, dst)
            .with_context(|| format!("rename snapshot {} -> {}", tmp.display(), dst.display()))?;
        Ok(())
    }

    /// pg_dump 自定义格式（-Fc）产物 → `.dump`（T2 Minor-2：门面 snapshot
    /// 命名与备份 prune 按此后缀）。
    pub(crate) fn snapshot_suffix(&self) -> &'static str {
        ".dump"
    }

    /// PG 后端标识：`x-lingtai-storage: postgres`。
    pub(crate) fn backend_name(&self) -> &'static str {
        "postgres"
    }
}

// ---- conflicts 矛盾裁决表（v22 表；sqlite 同形，双后端等价） ----

/// timestamptz → RFC3339 UTC 字符串（固定 9 位纳秒形式：PG 微秒精度补零，
/// 与 SQLite 侧同形——字符串定长，字典序 = 时间序）。
fn ts_str(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

// ---- DSN 凭据处理（评审修复轮 1：密码不进 argv / 错误链） ----

/// URL 形 DSN → `(scheme://user, 密码原文, @host:port/db?query 尾部)`；
/// 非 URL 形 / 无 userinfo / userinfo 无密码或空密码（`user:@` 等价于
/// 无密码，不视为凭据）→ None。
fn url_credentials(dsn: &str) -> Option<(String, &str, String)> {
    let scheme_end = dsn.find("://")?;
    let after = &dsn[scheme_end + 3..];
    let auth_len = after.find(['/', '?']).unwrap_or(after.len());
    let authority = &after[..auth_len];
    let at = authority.rfind('@')?;
    let (user, password) = authority[..at].split_once(':')?;
    if password.is_empty() {
        return None;
    }
    Some((
        format!("{}://{user}", &dsn[..scheme_end]),
        password,
        after[at + 1..].to_string(),
    ))
}

/// keyword 形 DSN 的 token 切分：引号（单/双）内的空白不切——
/// `password='a b c'` 与 `password="a b c"` 都是一个 token（T2-Minor
/// 修复单引号残片漏进 pg_dump argv；双引号边界补齐——libpq 两种
/// 引号包裹等价，只认单引号会把双引号值按空白切碎，密码碎片照样暴露
/// 给 ps）。外层引号包裹期间另一引号是字面量（`'a "b" c'` 不切换状态）；
/// 仍只处理无转义的字面量子集（不做 libpq 双引号反斜杠转义全语法）。
fn keyword_tokens(dsn: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None; // 当前包裹引号（' 或 "）
    for ch in dsn.chars() {
        match ch {
            '\'' | '"' if quote.is_none() || quote == Some(ch) => {
                // 开引号 / 匹配的闭引号（保留在 token 内，取值侧统一剥）
                quote = if quote == Some(ch) { None } else { Some(ch) };
                cur.push(ch);
            }
            c if c.is_whitespace() && quote.is_none() => {
                if !cur.is_empty() {
                    tokens.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// DSN 中的密码（URL 形取 userinfo 并 percent-decode——sqlx 按 url 语义
/// 解码后连库，PGPASSWORD 也须是解码后的字面密码；keyword 形取
/// `password=` token 的值，去包裹的单/双引号）。取不到 → None（凭据由
/// PGPASSWORD/.pgpass 等外部承载，不注入子进程 env）。
pub(crate) fn dsn_password(dsn: &str) -> Option<String> {
    if let Some((_, password, _)) = url_credentials(dsn) {
        return Some(percent_decode(password));
    }
    let token = keyword_tokens(dsn)
        .into_iter()
        .find(|t| t.starts_with("password="))?;
    let value = token["password=".len()..].trim_matches(['\'', '"']);
    (!value.is_empty()).then(|| value.to_string())
}

/// 剥去 DSN 密码（子进程 argv 用）：URL 形 `user:pass@` → `user@`；
/// keyword 形整 token 删除（单/双引号值内的空格随 token 一并走，不留
/// 残片）；无密码 / 不含凭据 → 原样返回。query 尾部（sslmode 等）原样
/// 保留。
pub(crate) fn strip_dsn_password(dsn: &str) -> String {
    if let Some((head, _, tail)) = url_credentials(dsn) {
        return format!("{head}@{tail}");
    }
    if dsn.find("://").is_some() {
        return dsn.to_string(); // URL 形但无 userinfo 密码：无物可剥
    }
    keyword_tokens(dsn)
        .into_iter()
        .filter(|token| !token.starts_with("password="))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 错误/日志用 DSN 脱敏：保留 scheme/user/host/port/dbname 定位信息，密码
/// 置换 `***`（keyword 形自 `password=` 起截断——保证含空格的引号值也不
/// 留残片）。调用方只在 crate 内：本模块首连引导两处与 dual_tests 用例。
#[doc(hidden)]
pub fn redact_dsn(dsn: &str) -> String {
    if let Some((head, _, tail)) = url_credentials(dsn) {
        return format!("{head}:***@{tail}");
    }
    match dsn.find("password=") {
        Some(idx) => format!("{}password=***", &dsn[..idx]),
        None => dsn.to_string(),
    }
}

/// URL 百分号解码（%XX；非法序列原样保留）。
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// PG 测试串行锁（单测试库实例）：触达同一 PG 实例的测试（dual_tests
/// 与经 test_support 夹具的跨 crate 用例）先取锁再 TRUNCATE，杜绝并行
/// 互踩。生产禁用——消费者只在 cfg(test) 与 `test-util` 门控的模块里。
#[doc(hidden)]
pub static PG_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
