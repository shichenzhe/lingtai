//! PG 底账 DAO（[`StoreBackend`] 的团队部署实现，M3-2）：sqlx 非宏查询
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
//! 指纹缓存，列全 TEXT 与 SQLite 同形）；v9（M16，PG 专属）pg_search
//! BM25 索引——**仅 pg_search 模式执行 DDL**（tantivy 逃生舱跳过 DDL
//! 但照记版本，R-M16-1；SQLite user_version 不动——SQLite 形态零变化）；
//! v10（M18，spec §12.14）transcripts owner 列 + 唯一索引换代
//! `(owner, machine, session_id)`——与 SQLite 同号对齐。
//!
//! 时间映射：PG timestamptz ↔ [`Memory`] 的 RFC3339 字符串（读出统一
//! 格式化为固定 9 位纳秒形式，与 SQLite 同形，字典序 = 时间序）。
//!
//! 快照（R-M3-5）：`snapshot_to` = `pg_dump -Fc` 子进程（二进制读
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
    AclRow, EVENT_USER_PURGED, Edge, Entity, ExportBundle, GenCacheRow, KnnFilter, NewEdge,
    PURGE_PAYLOAD_KINDS, ProjectTeamRow, PurgeCounts, PurgeScope, Relation, ReplaceKind, Role,
    ScopeMetaRow, ScopeSel, ScopeView, StatsCounts, StoreBackend, TeamMemberRow, TimeRange,
    TokenRecord, TranscriptFilter, TranscriptSummary, TranscriptUpsert, UserRecord, VersionRow,
    Visibility, canonical_edge, ensure_acl_input, ensure_alias_input, ensure_alias_name,
    ensure_asof_input, ensure_conflict_input, ensure_edge_hops, ensure_edge_input,
    ensure_edge_scopes, ensure_entity_input, ensure_handoff_input, ensure_relation_input,
    ensure_relation_scopes, ensure_scope_input, ensure_user_exists, escape_like,
    normalize_entity_name, purged_actor, valid_username_shape,
};
use crate::index::{MemFilter, SearchHit};
use crate::model::{
    ConflictKind, ConflictRecord, ConflictResolution, ConflictStatus, CoreError,
    DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, HandoffRecord, HandoffStatus,
    Memory, MemoryStatus, MemoryType, NewConflict, NewEvent, NewHandoff, NewMemory, NewTranscript,
    ProposalKind, ProposalPatch, TranscriptRecord, is_proposal_memory, proposal_kind_of,
};
use crate::sqlite::{
    SnapshotRow, illegal_archived_msg, memory_snapshot_json, monotonic_event_ulid, new_ulid,
    parse_snapshot_full, seed_monotonic_event_ulid_db,
};

/// 当前 schema 版本（`schema_migrations` 最大已应用版本）。v9 为 M16 的
/// PG 专属 pg_search 索引（SQLite user_version 不经过 9）；v10（M18，
/// spec §12.14）transcripts owner 列——与 SQLite 同号，两后端自此重新
/// 对齐（此前约束 PG ≥ SQLite 仍成立）；v11（M21，spec §12.17）
/// memory_edges 边表（无向边 canonical 存储序，与 SQLite 同号同构）；
/// v12（M44，spec Part C）project_team 归属表（TEXT 列与 SQLite 同形，
/// R-M44-5）；v13（M46-handoff，2026-11-24 合并落地）handoffs 交接单表
/// （跨用户会话交接通道，JSON 列 TEXT 与 SQLite 同形，`::jsonb` 转换仅
/// 出现在查询内——原预留号位本合并兑现）；v14（M46，spec 2026-11-24
/// 实体图谱）entities + entity_relations 两表（`current >= version`
/// 链式判定序贯推进）；v15（M48，spec §1）team_members + scope_meta
/// 两表（成员实体与共享 scope 档位，与 SQLite 同号同形）；v16（M50，
/// spec §2）user_tokens 多 token 表——users.token_hash 单列搬为首行
/// （label='migrated'）后 DROP COLUMN（PG 索引随列自动回收），与 SQLite
/// 同号同形（id 用 BIGSERIAL）；v17（M54，spec §1 SEC-1）user_tokens
/// 加 expires_at 到期列（TEXT RFC3339，NULL = 永久——`ADD COLUMN IF
/// NOT EXISTS` 幂等，纯加列存量行不动、零漂移；与 SQLite 同号同形，
/// 链后专段见 [`migrate`] 的 v17 段）；v18（M57，spec 2026-11-27
/// R-M57-3）entity_aliases 实体别名表（alias 存归一形态 + source 写者
/// 标记 + `UNIQUE(scope, alias)`，created_at TIMESTAMPTZ 沿 entities
/// 同款；别名与 canonical 名不相交的写入路径校验在 link_entity_alias，
/// 纯增量零回填）；v19（M64，spec 2026-11-27）webhooks 事件外发订阅表
/// （拉取游标调度器 R-M64-1：last_delivered_id 游标 + kinds JSONB +
/// secret 明文行存 R-M64-4——须送达接收方的 HMAC 共享密钥，纯增量
/// 零回填，与 SQLite 同号同形）；v20（M83，spec 2026-11-28 R-M83-2）
/// transcripts tombstone 列 `purged_at TIMESTAMPTZ`（NULL = 活行；与
/// SQLite 同号同义——content 置空 + 本列落清理时刻，行不物理删）；
/// v21（M85，spec 2026-11-28 R-M85-1）memories TTL 列
/// `expires_at TIMESTAMPTZ` + `idx_memories_ttl` 部分索引（与 SQLite
/// 同号同义）；v22（M86，spec 2026-11-28 A6/A3，A 组治理包）
/// transcripts 加 `untrusted BOOLEAN NOT NULL DEFAULT FALSE`（A6 外部
/// 上下文标记——encode 门 `NOT untrusted` 下推排除，读面照常）+
/// conflicts 矛盾裁决表（A3——本批只建表不接线，落表与裁决面归
/// T3/T4；时间列 TIMESTAMPTZ，与 SQLite 同号同义）；
/// v23（M91，spec 2026-11-29 §1.1）transcripts 段向量表
/// `transcript_vectors`（`transcript_id` 主键 FK transcripts ON DELETE
/// CASCADE + `embedding vector(dims)`，memory_vectors 同构 + HNSW
/// cosine 索引，超 2000 维不建索引顺序扫描兜底——段 KNN 走 `<=>` +
/// 迭代扫描）。纯建表零回填（段向量是可重建缓存）；`IF NOT EXISTS`
/// 幂等（迁移链步与自愈重放共用）。
/// v24（M91 T2，spec 2026-11-29 §1.2，**PG 专属**——SQLite 链的 24 是
/// 用户档案列（双后端独立计数，M83 先例——两链版本号各自演化，同号
/// 不同义），v9 先例：段 BM25 的 sqlite 形态恒走门面 tantivy
/// [`crate::index::TranscriptIndexer`]，无库内索引面）transcripts 段
/// pg_search BM25 索引 `idx_transcripts_bm25`（v9 memories 同构落段表，
/// 见 [`MIGRATE_V24`]）。
/// v25（Web UI 用户档案面，2026-12-01）users 加 `display_name TEXT` /
/// `email TEXT`（NULL = 未填；`ADD COLUMN IF NOT EXISTS` 天然幂等——
/// v17 user_tokens.expires_at 同款）。老库（≤24）经此步补列；新库
/// v8 建表已含（本步空转）。纯加列零回填。
/// v26（M96，spec 2026-12-01 §二，与 SQLite `migrate_v25` 语义等价）
/// memories 加 `trigger_at TIMESTAMPTZ` + `fired_at TIMESTAMPTZ` 两列
/// （prospective 到期触发——与 expires_at TTL 镜像语义：到点浮现 vs
/// 到点消失；fired_at = 触发记账，一次性去重键）+ 部分索引
/// `idx_memories_due`（`WHERE trigger_at IS NOT NULL AND fired_at IS
/// NULL`——只索引挂账未触发行，v21 idx_memories_ttl 同款）。
/// **双后端独立版本号 + 让号**（M83/M91 先例；M96 让号——本侧 25 已被
/// Web UI 用户档案面占用〔2026-12-02 合并时序〕，故 M96 落 26，sqlite 侧 25）。
pub const SCHEMA_VERSION: i64 = 26;

/// M20（R-M20-3）：serve 单写者守卫的 session advisory lock key。
/// 取值理由：高 48 位 = `"LINGTA"` ASCII（0x4C 49 4E 47 54 41）——应用
/// 指纹，与同库其他潜在 advisory lock 使用方（人工/运维脚本）错开；
/// 低 16 位 = `0x0014`（= 20，引入里程碑 M20），留低位供未来换代（改
/// key = 换锁语义 = 显式决策）。固定 magic 常量、非 DSN 派生——同库
/// 同 key 才构成单写者互斥，跨库天然隔离（R-M20-3 裁定）。pub：serve
/// 启动 info 行（advisory lock acquired）与本常量同源，防两处漂移。
pub const SERVE_GUARD_ADVISORY_KEY: i64 = 0x4C49_4E47_5441_0014;

/// M25（spec §12.21，R-M25-3）：守卫探活失败回调——收诊断文案。
/// 生产闭包由 serve 注入：`tracing::error!` + `std::process::exit(1)`
/// （fail-closed，宁可停服不可双写）；测试闭包 channel 发送（锁定判定
/// 逻辑而非 exit 本身）。
pub type GuardProbeFail = Arc<dyn Fn(&str) + Send + Sync>;

/// PG 形态 BM25 通道选择（M16，spec §12.12-5）：`[storage.postgres]
/// bm25_backend` 配置键的归一形态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bm25Backend {
    /// ParadeDB pg_search 引擎内置 BM25（缺省）：memories 数据与全文索引
    /// 同库；connect 预建扩展 + 代际校验（≥ 0.25）+ v9 索引 + 自愈。
    PgSearch,
    /// 本地 tantivy（逃生舱）：无法安装 pg_search 的环境沿用 M16 前现状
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
                 （可选 \"pg_search\" | \"tantivy\"，M16 spec §12.12-5）"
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

/// memories 表查询列（与 [`row_to_memory`] 的列名对应；M96 v25 起
/// `trigger_at`/`fired_at` 列尾——所有 memories SELECT 统一经
/// [`MEMORY_COLS`] 单点附带）。
const MEMORY_COLS: &str = "id, type, scope, title, body, confidence, status, tags, sources, \
                           created_at, modified_at, last_accessed_at, expires_at, \
                           trigger_at, fired_at";

/// v1 基础表（spec §5.1 的 PG 形态）：tags/sources 用 JSONB、ULID TEXT 主键、
/// 时间列 timestamptz；memory_versions.id 为内部 BIGSERIAL（不参与语义）。
/// 每条一个语句（sqlx 预编译协议单语句），幂等（IF NOT EXISTS）。
const MIGRATE_V1: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS memories (
      id          TEXT PRIMARY KEY,
      type        TEXT NOT NULL,
      scope       TEXT NOT NULL,
      title       TEXT,
      body        TEXT NOT NULL,
      confidence  DOUBLE PRECISION NOT NULL DEFAULT 0,
      status      TEXT NOT NULL,
      tags        JSONB NOT NULL DEFAULT '[]'::jsonb,
      sources     JSONB NOT NULL DEFAULT '[]'::jsonb,
      created_at  TIMESTAMPTZ NOT NULL,
      modified_at TIMESTAMPTZ NOT NULL,
      last_accessed_at TIMESTAMPTZ,
      expires_at TIMESTAMPTZ,
      trigger_at TIMESTAMPTZ,
      fired_at TIMESTAMPTZ
    )",
    "CREATE INDEX IF NOT EXISTS idx_memories_ttl ON memories (id) \
     WHERE expires_at IS NOT NULL",
    // M96（v26，与 MIGRATE_V26 同语句）：新建库在 v1 即持全形（v26 步
    // 幂等空转）；index 只索引挂账未触发行（到期触发扫描面）
    "CREATE INDEX IF NOT EXISTS idx_memories_due ON memories (trigger_at) \
     WHERE trigger_at IS NOT NULL AND fired_at IS NULL",
    "CREATE TABLE IF NOT EXISTS memory_versions (
      id BIGSERIAL PRIMARY KEY,
      memory_id TEXT NOT NULL REFERENCES memories(id),
      version_no BIGINT NOT NULL,
      snapshot TEXT NOT NULL,
      actor TEXT NOT NULL,
      reason TEXT,
      at TIMESTAMPTZ NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS transcripts (
      id TEXT PRIMARY KEY,
      machine TEXT, project TEXT, session_id TEXT,
      agent TEXT,
      content TEXT NOT NULL,
      at TIMESTAMPTZ NOT NULL,
      purged_at TIMESTAMPTZ
    )",
    "CREATE TABLE IF NOT EXISTS events (
      id TEXT PRIMARY KEY,
      kind TEXT, actor TEXT,
      payload JSONB,
      at TIMESTAMPTZ NOT NULL
    )",
];

/// v2（清偿 M1 FR-2，与 SQLite MIGRATE_V2 语义等价）：transcripts 按
/// (machine, session_id) 去重（保留 id 最大 = 最新一行）+ 唯一索引。
const MIGRATE_V2: &[&str] = &[
    "DELETE FROM transcripts WHERE id NOT IN (
      SELECT MAX(id) FROM transcripts GROUP BY machine, session_id
    )",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_transcripts_machine_session
      ON transcripts(machine, session_id)",
];

/// v3（M2-4）：dream 离线固化的键值水位表。
const MIGRATE_V3: &[&str] = &["CREATE TABLE IF NOT EXISTS dream_state (
      key   TEXT PRIMARY KEY,
      value TEXT
    )"];

/// v4（M2-9，pgvector 形态一次到位）：`embedding vector(<dims>)`——维度由
/// connect 固定（R-M3-6），插入不符维度 PG 直接拒绝。
fn migrate_v4_sql(dims: usize) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS memory_vectors (
      memory_id TEXT PRIMARY KEY REFERENCES memories(id),
      dim BIGINT NOT NULL,
      embedding vector({dims}) NOT NULL
    )"
    )
}

/// v5（M3-3）：KNN 余弦近邻的 HNSW 索引（vector_cosine_ops）——
/// `ORDER BY embedding <=> $1 LIMIT k` 由索引吃序。pgvector hnsw 索引
/// 上限 2000 维：超界不建索引（KNN 顺序扫描仍可用），避免 connect 的
/// 合法维度域（1..=16000）在迁移链中途炸库；`IF NOT EXISTS` 幂等。
fn migrate_v5_sqls(dims: usize) -> Vec<String> {
    if dims > 2000 {
        return Vec::new();
    }
    vec![
        "CREATE INDEX IF NOT EXISTS idx_memory_vectors_embedding_hnsw
      ON memory_vectors USING hnsw (embedding vector_cosine_ops)"
            .to_string(),
    ]
}

/// v6（M9-T2）：scope ACL 权限表——`(scope, "user")` 主键 + 角色 CHECK
/// 约束（与 SQLite MIGRATE_V6 同形；`user` 为 PG 保留字，列名带引号）。
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V6: &str = "CREATE TABLE IF NOT EXISTS scope_acl (
      scope TEXT NOT NULL,
      \"user\" TEXT NOT NULL,
      role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
      PRIMARY KEY (scope, \"user\")
    )";

/// v7（M13-TB，spec §12.9-2）：服务端生成物缓存表（L0 会话摘要的指纹
/// 缓存）——与 SQLite MIGRATE_V7 同形（updated_at 两后端同为 RFC3339
/// TEXT，字符串由实现侧生成，不用 timestamptz：行形状跨后端一致）。
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V7: &str = "CREATE TABLE IF NOT EXISTS gen_cache (
      cache_key   TEXT PRIMARY KEY,
      payload     TEXT NOT NULL,
      fingerprint TEXT NOT NULL,
      updated_at  TEXT NOT NULL
    )";

/// v8（M15，spec §12.11-1）：用户账号表——token 身份自配置迁库（`[auth]`
/// 段移除）。与 SQLite MIGRATE_V8 同形：`token_hash = sha256(token)` hex
/// 唯一索引（认证等值查表；明文 token 永不落库，R-M15-1）；时间列 TEXT
/// RFC3339（行形状跨后端一致）。`IF NOT EXISTS` 幂等。
const MIGRATE_V8: &str = "CREATE TABLE IF NOT EXISTS users (
      username     TEXT PRIMARY KEY,
      token_hash   TEXT NOT NULL UNIQUE,
      is_admin     BOOLEAN NOT NULL,
      display_name TEXT,
      email        TEXT,
      created_at   TEXT NOT NULL,
      disabled_at  TEXT
    )";

/// v9（M16，spec §12.12-3，PG 专属）：pg_search BM25 索引——memories
/// 数据与全文索引同库。分词 **pdb.jieba 缺省配置**（R-M16-5：search_mode
/// 开=复合词+子词并留、无 chinese_convert——保字节忠实，与 tantivy 侧
/// jieba-rs 同源词典）；`id::pdb.literal` 为 tiebreaker 保留下推位；
/// 过滤列一次配齐（paradedb 每表仅一个索引）。`IF NOT EXISTS` 幂等；
/// 已在 paradedb v0.27.0 容器实证（brief 逐字采用）。
const MIGRATE_V9: &str = "CREATE INDEX IF NOT EXISTS idx_memories_bm25 ON memories USING bm25 (
      (id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba),
      type, scope, status, created_at
    )";

/// v9 语句集（R-M16-1 裁定）：**仅 pg_search 模式执行 DDL；tantivy 逃生
/// 舱跳过 DDL 但 schema_migrations 照记 9**——模式与版本账解耦（逃生舱
/// 中途切换 pg_search 时由 connect 自愈兜底补建索引，见 [`migrate`]）。
fn migrate_v9_sqls(bm25: Bm25Backend) -> Vec<String> {
    match bm25 {
        Bm25Backend::PgSearch => vec![MIGRATE_V9.to_string()],
        Bm25Backend::Tantivy => Vec::new(),
    }
}

/// v10（M18，spec §12.14，与 SQLite `migrate_v10` 语义等价）：transcripts
/// 加 `owner TEXT NOT NULL DEFAULT 'default'`——PG 11+ 的 ADD COLUMN 带
/// DEFAULT 即元数据级回填存量行（裁定：单语句，无需 UPDATE）。列步非
/// 幂等（列在场即报错），由版本账守卫（迁移链整跑）或列探针守卫
/// （自愈重放，见 [`migrate`]）保证只在对的态上执行。
const MIGRATE_V10_COLUMN: &str =
    "ALTER TABLE transcripts ADD COLUMN owner TEXT NOT NULL DEFAULT 'default'";

/// v10 索引步（幂等，迁移链与自愈重放共用）：**唯一索引换代**——v2 的
/// `idx_transcripts_machine_session (machine, session_id)` 换为
/// `(owner, machine, session_id)`（owner 键扩展的库级不变量；owner 全
/// `'default'` 时与 v2 语义逐字节等价 = 零漂移）+ `(owner, at DESC)`
/// 查询索引（与 SQLite 同名同列）。
const MIGRATE_V10_INDEXES: &[&str] = &[
    "DROP INDEX IF EXISTS idx_transcripts_machine_session",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_transcripts_owner_machine_session
      ON transcripts(owner, machine, session_id)",
    "CREATE INDEX IF NOT EXISTS idx_transcripts_owner_at
      ON transcripts(owner, at DESC)",
];

/// v11（M21，spec §12.17，R-M21-1，与 SQLite `MIGRATE_V11` 语义等价）：
/// memory↔memory 无向边表——`(src_id, dst_id)` 主键（**canonical 存储
/// 序：字典序小者为 src**，`canonical_edge` 归一后写入，防双向重复）、
/// weight CHECK（`> 0 AND <= 1`，库级兜住 DAO 之外的直写）、
/// `idx_edges_dst` dst 侧索引（seed 双向命中走索引，PK 吃 src 侧）。
/// `created_at` TIMESTAMPTZ（读回经 [`Edge`] 归一 `DateTime<Utc>`，
/// 两后端语义等价）。纯增量表：缺省世界无边数据零查询变化（零漂移）。
/// `IF NOT EXISTS` 幂等（迁移链步与自愈重放共用，见 [`migrate`]）。
const MIGRATE_V11: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS memory_edges (
      src_id    TEXT NOT NULL,
      dst_id    TEXT NOT NULL,
      weight    DOUBLE PRECISION NOT NULL CHECK (weight > 0 AND weight <= 1),
      reason    TEXT NOT NULL DEFAULT '',
      created_at TIMESTAMPTZ NOT NULL,
      PRIMARY KEY (src_id, dst_id)
    )",
    "CREATE INDEX IF NOT EXISTS idx_edges_dst ON memory_edges(dst_id)",
];

/// v12（M44，spec Part C，与 SQLite `MIGRATE_V12` 语义等价）：项目→团队
/// 归属表——project slug 主键 + team 目标 scope 全形（校验在 serve 写入
/// 面收口）。时间列 TEXT RFC3339（与 SQLite 同形——行形状跨后端一致，
/// gen_cache/users 先例；不取 TIMESTAMPTZ 以保 modified_at 字典序比较
/// 的双后端同口径）。纯增量表：缺省世界无映射行，promote L2 全程零候选
/// （零漂移）。`IF NOT EXISTS` 幂等（迁移链步与自愈重放共用，见
/// [`migrate`]）。
const MIGRATE_V12: &[&str] = &["CREATE TABLE IF NOT EXISTS project_team (
      project     TEXT PRIMARY KEY,
      team        TEXT NOT NULL,
      created_at  TEXT NOT NULL,
      modified_at TEXT NOT NULL
    )"];

/// v13（M46，与 SQLite `MIGRATE_V13` 语义等价）：handoffs 交接单表——
/// 跨用户会话交接通道的底账（brief DDL 原文）：id 小写 ULID 主键、
/// from/to 两侧身份（machine/agent 可缺省）、四个 JSON 列
/// （note/docs/memory_snapshots/session_refs，缺省 `[]`——PG 侧 TEXT
/// 存，`::jsonb` 转换仅出现在查询内（`handoff_reachable`），与 SQLite
/// json_each 存取同形）、`parent_handoff_id` 自引用（续交链，悬空在
/// DAO 面拒绝，FK 作库级兜底）、status 与三时间戳（created_at 必落，
/// accepted_at/closed_at 终态封存）。收件箱/发件箱双索引
/// (`(to_user, status)` / `(from_user, status)`)：列表方向扫与放行查询
/// 的活跃单谓词都吃序。纯增量表：缺省世界无交接单，既有路径零查询变化
/// （零漂移）。`IF NOT EXISTS` 幂等（迁移链步与自愈重放共用，见
/// [`migrate`]）。
const MIGRATE_V13: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS handoffs (
      id TEXT PRIMARY KEY,
      from_user TEXT NOT NULL,
      from_machine TEXT,
      from_agent TEXT,
      to_user TEXT NOT NULL,
      to_machine TEXT,
      to_agent TEXT,
      note TEXT NOT NULL,
      docs TEXT NOT NULL DEFAULT '[]',
      memory_snapshots TEXT NOT NULL DEFAULT '[]',
      session_refs TEXT NOT NULL DEFAULT '[]',
      parent_handoff_id TEXT REFERENCES handoffs(id),
      status TEXT NOT NULL,
      created_at TEXT NOT NULL,
      accepted_at TEXT,
      closed_at TEXT
    )",
    "CREATE INDEX IF NOT EXISTS idx_handoffs_inbox  ON handoffs(to_user, status)",
    "CREATE INDEX IF NOT EXISTS idx_handoffs_outbox ON handoffs(from_user, status)",
];

/// v14（M46，spec 2026-11-24 实体图谱，与 SQLite `MIGRATE_V14` 语义
/// 等价）：实体-关系两表——`entities`（`(scope, name)` 唯一：
/// 规范化名幂等合并的库级不变量；name 存归一形态、type 可空）+
/// `entity_relations`（**有向**三元组：`(src_id, dst_id, predicate,
/// source_memory_id)` 主键——同源同谓同对幂等，**不做 canonical 方向
/// 折叠**〔与 memory_edges 有意相左：关系语义携带方向载荷，spec §2.1〕；
/// source_memory_id 溯源；scope 冗余列供邻接遍历逐步过滤）+
/// `idx_entity_relations_dst`（dst 侧索引——邻接双向发现走索引，PK 吃
/// src 侧）。`created_at` TIMESTAMPTZ（读回经 [`Entity`]/[`Relation`]
/// 归一 `DateTime<Utc>`，memory_edges 同口径）。纯增量表：缺省世界无
/// 实体数据零查询变化（零漂移）。`IF NOT EXISTS` 幂等（迁移链步与自愈
/// 重放共用，见 [`migrate`]）。
const MIGRATE_V14: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS entities (
      id         TEXT PRIMARY KEY,
      name       TEXT NOT NULL,
      scope      TEXT NOT NULL,
      type       TEXT,
      created_at TIMESTAMPTZ NOT NULL,
      UNIQUE (scope, name)
    )",
    "CREATE TABLE IF NOT EXISTS entity_relations (
      src_id           TEXT NOT NULL,
      dst_id           TEXT NOT NULL,
      predicate        TEXT NOT NULL,
      source_memory_id TEXT NOT NULL,
      scope            TEXT NOT NULL,
      created_at       TIMESTAMPTZ NOT NULL,
      PRIMARY KEY (src_id, dst_id, predicate, source_memory_id)
    )",
    "CREATE INDEX IF NOT EXISTS idx_entity_relations_dst ON entity_relations(dst_id)",
];

/// v15（M48，spec §1，与 SQLite `MIGRATE_V15` 语义等价）：成员实体 + 档位
/// 两表——`team_members`（`(team, "user")` 主键 + role CHECK 约束，
/// `idx_team_members_user` 供按成员侧反查）+ `scope_meta`（scope 主键 +
/// visibility CHECK 约束）。时间列 TEXT RFC3339（照 [`MIGRATE_V12`]
/// project_team 先例——行形状跨后端一致，SQLite 同列 TEXT 同形，两后端
/// `TeamMemberRow`/`ScopeMetaRow` 字段级同口径）。纯增量表：缺省世界
/// 空表态非 personal scope 恒 internal 可见 = 现状（零漂移）。`IF NOT
/// EXISTS` 幂等（迁移链步与自愈重放共用，见 [`migrate`]）。
const MIGRATE_V15: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS team_members (
      team        TEXT NOT NULL,
      \"user\"    TEXT NOT NULL,
      role        TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
      created_at  TEXT NOT NULL,
      modified_at TEXT NOT NULL,
      PRIMARY KEY (team, \"user\")
    )",
    "CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(\"user\")",
    "CREATE TABLE IF NOT EXISTS scope_meta (
      scope       TEXT PRIMARY KEY,
      visibility  TEXT NOT NULL CHECK (visibility IN ('private','internal')),
      note        TEXT,
      created_at  TEXT NOT NULL,
      modified_at TEXT NOT NULL
    )",
];

/// v16（M50，spec §2，与 SQLite `migrate_v16` 语义等价）：token 面外移
/// user_tokens 多 token 表——id `BIGSERIAL`（与 SQLite `INTEGER PRIMARY
/// KEY` 行为对齐：自增、吊销定向键）、username 外键、token_hash UNIQUE
/// （sha256 hex，明文永不落库，R-M15-1 沿袭）、label 人读用途面、
/// created_at TEXT RFC3339（行形状跨后端一致，v8 users 先例）。
/// `idx_user_tokens_username` 吃认证 JOIN 与按用户吊销的 username 侧序。
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V16_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS user_tokens (
      id         BIGSERIAL PRIMARY KEY,
      username   TEXT NOT NULL REFERENCES users(username),
      token_hash TEXT NOT NULL UNIQUE,
      label      TEXT NOT NULL,
      created_at TEXT NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_user_tokens_username ON user_tokens(username)",
];

/// v16 数据搬运步：users.token_hash 单列搬为 user_tokens 首行
/// （label='migrated'，created_at 沿用 users 行值）+ users 去列（PG 的
/// DROP COLUMN 自动回收列上索引/约束——含 v8 的 UNIQUE，无需先 DROP
/// INDEX；与 SQLite 的重建表路线语义等价）。**带态语句**：仅
/// [`migrate_v16_stmts`] 探针判定 users.token_hash 在场时纳入。
const MIGRATE_V16_DATA: &[&str] = &[
    "INSERT INTO user_tokens (username, token_hash, label, created_at)
     SELECT username, token_hash, 'migrated', created_at FROM users WHERE token_hash IS NOT NULL",
    "ALTER TABLE users DROP COLUMN token_hash",
];

/// v16 语句集（探针裁剪版——迁移链步与自愈重放共用，SQLite
/// [`migrate_v16`] 的 `column_exists` 守卫同工）：幂等 DDL 恒入；数据
/// 搬运步仅当 users.token_hash 在场（真 ≤v15 库）——列已删的重放面
/// （版本账回退用例把 ledger 抹回 <16 后重跑链；或 v16 已应用后的自愈
/// 重放）跳过，裸 SELECT 会炸且数据已搬过（令牌行不恢复，M10-TA4
/// 教义）；users 表缺席时前置 MIGRATE_V8 重放（CREATE TABLE 的 FK 目标
/// 必须在场——v8 自愈在链后此际未及补建；空表 0 行搬运，token_hash
/// 列由 DROP COLUMN 收走，收敛回 v16 形态）。
async fn migrate_v16_stmts(pool: &PgPool) -> anyhow::Result<Vec<String>> {
    let users_present: Option<String> = sqlx::query("SELECT to_regclass('users')::text")
        .fetch_one(pool)
        .await
        .context("check users presence (v16)")?
        .try_get(0)
        .context("check users presence (v16)")?;
    let mut stmts: Vec<String> = MIGRATE_V16_DDL.iter().map(|s| (*s).to_string()).collect();
    let users_present = users_present.is_some();
    if !users_present {
        stmts.insert(0, MIGRATE_V8.to_string());
    }
    if users_present {
        let has_col: Option<String> = sqlx::query(
            "SELECT attname FROM pg_attribute \
             WHERE attrelid = 'users'::regclass AND attname = 'token_hash' \
               AND attnum > 0 AND NOT attisdropped",
        )
        .fetch_optional(pool)
        .await
        .context("check users.token_hash presence (v16)")?
        .map(|r| r.try_get(0))
        .transpose()
        .context("check users.token_hash presence (v16)")?;
        if has_col.is_none() {
            return Ok(stmts);
        }
    }
    stmts.extend(MIGRATE_V16_DATA.iter().map(|s| (*s).to_string()));
    Ok(stmts)
}

/// v17（M54，spec §1 SEC-1，与 SQLite `migrate_v17` 语义等价）：
/// user_tokens 加 `expires_at TEXT`（NULL = 永久——R-M54-2 只做按次登录
/// 可选 TTL，不做服务端全局缺省；纯加列，存量行不动、零漂移）。值由
/// 签发面写入（RFC3339 UTC 串，与 created_at 同格式同精度）。PG 有
/// `ADD COLUMN IF NOT EXISTS` 天然幂等（迁移链步与自愈重放同语句）。
const MIGRATE_V17: &str = "ALTER TABLE user_tokens ADD COLUMN IF NOT EXISTS expires_at TEXT";

/// v18（M57 Part A，spec 2026-11-27 R-M57-3，与 SQLite `MIGRATE_V18`
/// 语义等价）：实体别名表——`(scope, alias)` 唯一（同 scope 同归一别名
/// 至多一行，跨 scope 同名是不同行——M18 scope 纪律）；`alias` 存归一
/// 形态（写入前 [`normalize_entity_name`]，与 canonical 名同口径）；
/// `canonical_id` 外键锚 entities（FK 目标在链序 v14 先建，链步与自愈
/// 重放两形态下均在场）；`source` 写者标记（provenance 惯例，v1 唯一
/// 写者 dream.entity）。**别名与 canonical 名不相交**由写入路径
/// （[`PgStore::link_entity_alias`]）校验，库层不设跨表约束。
/// `created_at` TIMESTAMPTZ（读面不消费——三法无 created_at 列回读，
/// 与 entities.created_at 同款仅备审计下钻）。纯增量表 + 零回填：缺省
/// 世界无别名数据零查询变化（零漂移）。`IF NOT EXISTS` 幂等（迁移链步
/// 与自愈重放共用，见 [`migrate`]）。
const MIGRATE_V18: &[&str] = &["CREATE TABLE IF NOT EXISTS entity_aliases (
      id           TEXT PRIMARY KEY,
      canonical_id TEXT NOT NULL REFERENCES entities(id),
      alias        TEXT NOT NULL,
      source       TEXT NOT NULL,
      scope        TEXT NOT NULL,
      created_at   TIMESTAMPTZ NOT NULL,
      UNIQUE (scope, alias)
    )"];

/// v19（M64 Part A，spec 2026-11-27，与 SQLite `MIGRATE_V19` 语义等价）：
/// webhooks 事件外发订阅表。`kinds` JSONB（空数组 = 订阅全部，条目
/// `prefix.*` 通配匹配在 serve 投递面）；`secret` 明文行存（R-M64-4：
/// HMAC 共享密钥须送达接收方，哈希即无法投递——脱敏边界在 serve 管理
/// 面）；`last_delivered_id` 投递游标（create 时 = 当时最大 event id）。
/// 纯增量表 + 零回填（零漂移）。`IF NOT EXISTS` 幂等（迁移链步与自愈
/// 重放共用）。
const MIGRATE_V19: &[&str] = &["CREATE TABLE IF NOT EXISTS webhooks (
      id                TEXT PRIMARY KEY,
      url               TEXT NOT NULL,
      secret            TEXT NOT NULL,
      kinds             JSONB NOT NULL DEFAULT '[]'::jsonb,
      enabled           BOOLEAN NOT NULL DEFAULT TRUE,
      last_delivered_id TEXT NOT NULL DEFAULT '',
      created_at        TIMESTAMPTZ NOT NULL
    )"];

/// v20（M83，spec 2026-11-28 R-M83-2，与 SQLite `migrate_v20` 语义等价）：
/// transcripts 加 tombstone 列 `purged_at TIMESTAMPTZ`（NULL = 活行；
/// 过期 = content 置空 + 本列落清理时刻，行不物理删——`lt:t:` 指针链
/// 不断）。纯加列零回填、幂等（`IF NOT EXISTS` 不适用列——列步由版本
/// 账守卫；自愈列探针重放见 [`migrate`]）。
const MIGRATE_V20_COLUMN: &str =
    "ALTER TABLE transcripts ADD COLUMN IF NOT EXISTS purged_at TIMESTAMPTZ";

/// v21（M85，spec 2026-11-28 R-M85-1，与 SQLite `migrate_v21` 语义等价）：
/// memories 加 TTL 列 `expires_at TIMESTAMPTZ`（NULL = 永续；读面动态
/// 隐身 R-M85-2——过期行从检索/列表隐身、`include_expired` 可见，数据
/// 不动可逆）+ TTL 部分索引（快审 F5：has_ttl 门 EXISTS 谓词 O(1)——
/// 无 TTL 世界零额外扫描）。幂等（列步由版本账守卫；自愈列探针重放
/// 见 [`migrate`]）。
const MIGRATE_V21: &[&str] = &[
    "ALTER TABLE memories ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ",
    "CREATE INDEX IF NOT EXISTS idx_memories_ttl ON memories (id) \
     WHERE expires_at IS NOT NULL",
];

/// v22（M86，spec 2026-11-28 A6/A3，与 SQLite `migrate_v22` 语义等价）：
/// transcripts 加 `untrusted BOOLEAN NOT NULL DEFAULT FALSE`（A6 外部
/// 上下文标记——encode 门 `NOT untrusted` 下推，读面照常；纯加列存量
/// 行不动、零回填）+ conflicts 矛盾裁决表（A3 裁决队列底座——本批
/// **只建表不接线**，落表与裁决面归 T3/T4；kind 两源枚举 + status 三态
/// CHECK 兜库级；时间列 TIMESTAMPTZ 沿 handoffs 同款，与 SQLite TEXT
/// 同号同义）。幂等（`IF NOT EXISTS`；列步由版本账守卫，自愈探针重放
/// 见 [`migrate`]）。
const MIGRATE_V22: &[&str] = &[
    "ALTER TABLE transcripts ADD COLUMN IF NOT EXISTS untrusted \
     BOOLEAN NOT NULL DEFAULT FALSE",
    "CREATE TABLE IF NOT EXISTS conflicts (
      id          TEXT PRIMARY KEY,
      owner       TEXT NOT NULL,
      kind        TEXT NOT NULL CHECK (kind IN ('on_write_suspect','audit_unverifiable')),
      left_id     TEXT NOT NULL,
      right_id    TEXT,
      status      TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','resolved','dismissed')),
      evidence    TEXT,
      resolution  TEXT,
      resolved_by TEXT,
      resolved_at TIMESTAMPTZ,
      created_at  TIMESTAMPTZ NOT NULL
    )",
];

/// v23（M91，spec 2026-11-29 §1.1，与 SQLite `migrate_v23` 语义等价）：
/// transcripts 段向量表（`transcript_id` 主键 **FK transcripts ON DELETE
/// CASCADE**——段行物理删连带出向量，无孤儿滞留；与 memory_vectors
/// 的裸 REFERENCES 不同形：段向量无「换段保向量」语义）+ HNSW cosine
/// 索引（`<=>` 距离吃序）。pgvector hnsw 索引上限 2000 维：超界只建表
/// 不建索引（KNN 顺序扫描仍可用，[`migrate_v5_sqls`] 同款守卫）。纯
/// 建表零回填（段向量是可重建缓存，ingest 索引联动回填兜底）；
/// `IF NOT EXISTS` 幂等（迁移链步与自愈重放共用）。
fn migrate_v23_sqls(dims: usize) -> Vec<String> {
    let table = format!(
        "CREATE TABLE IF NOT EXISTS transcript_vectors (
      transcript_id TEXT PRIMARY KEY REFERENCES transcripts(id) ON DELETE CASCADE,
      embedding vector({dims}) NOT NULL
    )"
    );
    if dims > 2000 {
        return vec![table];
    }
    vec![
        table,
        "CREATE INDEX IF NOT EXISTS idx_transcript_vectors_embedding_hnsw
      ON transcript_vectors USING hnsw (embedding vector_cosine_ops)"
            .to_string(),
    ]
}

/// v24（M91 T2，spec 2026-11-29 §1.2，PG 专属）：transcripts 段 pg_search
/// BM25 索引——段通道数据与全文索引同库（[`MIGRATE_V9`] memories 同构
/// 落段表）：`(id::pdb.literal)` 为 tiebreaker/`pdb.score(id)` 下推位、
/// `(content::pdb.jieba)` 全文（pdb.jieba 缺省配置，R-M16-5 同口径——
/// 与 tantivy 侧 jieba-rs 同源词典）、`owner`/`untrusted`/`session_id`
/// 过滤列一次配齐（paradedb 每表仅一个索引；守卫列 = 段检索 WHERE 的
/// 全部谓词列，R-M91-3/7）。写路径零改动：INSERT/UPDATE/DELETE 后索引
/// 即时可见（M16 容器实证同机制）。`IF NOT EXISTS` 幂等；本任务在
/// paradedb v0.27.0 容器直证（boolean 列入索引 + `NOT LIKE` 守卫拼法
/// 均被接受，docs/-p、untrusted、异主三排除命中集符合）。
const MIGRATE_V24: &str =
    "CREATE INDEX IF NOT EXISTS idx_transcripts_bm25 ON transcripts USING bm25 (
  (id::pdb.literal), (content::pdb.jieba),
  owner, untrusted, session_id
)";

/// v24 语句集（R-M16-1 同款裁定）：**仅 pg_search 模式执行 DDL；tantivy
/// 逃生舱跳过 DDL 但 schema_migrations 照记 24**——模式与版本账解耦
/// （逃生舱中途切换 pg_search 时由 [`migrate`] 的索引自愈兜底补建，
/// idx_memories_bm25 同款）。
fn migrate_v24_sqls(bm25: Bm25Backend) -> Vec<String> {
    match bm25 {
        Bm25Backend::PgSearch => vec![MIGRATE_V24.to_string()],
        Bm25Backend::Tantivy => Vec::new(),
    }
}

/// v26（M96，spec 2026-12-01 §二，与 SQLite `migrate_v25` 语义等价）：
/// memories 加 `trigger_at TIMESTAMPTZ`（RFC3339 到期触发——与 expires_at
/// 镜像：到点浮现 vs 到点消失）+ `fired_at TIMESTAMPTZ`（触发记账，一次性
/// 去重键）+ 部分索引 `idx_memories_due`（沿 v21 idx_memories_ttl 部分索引
/// 门先例——只索引挂账未触发行；到期触发扫描面 O(1) 门）。幂等
/// （`ADD COLUMN IF NOT EXISTS` / `CREATE INDEX IF NOT EXISTS`）、纯加列
/// 零回填、零行触变（零漂移）；列步由版本账守卫，自愈列探针重放见
/// [`migrate`]。**让号记档**：25 已被 Web UI 用户档案面占用（合并时序
/// 2026-12-02），M96 让至 26。
const MIGRATE_V26: &[&str] = &[
    "ALTER TABLE memories ADD COLUMN IF NOT EXISTS trigger_at TIMESTAMPTZ",
    "ALTER TABLE memories ADD COLUMN IF NOT EXISTS fired_at TIMESTAMPTZ",
    "CREATE INDEX IF NOT EXISTS idx_memories_due ON memories (trigger_at) \
     WHERE trigger_at IS NOT NULL AND fired_at IS NULL",
];


/// （M83，R-M83-3/4，M83 快审修复单点化）transcripts 保留候选谓词的
/// 共享 WHERE 段——purge 与 count 两语句**单点共用**（防「首轮预警计数
/// 与实际清理」语义漂移，对齐 SQLite `RETENTION_CANDIDATES` 的同款
/// 收口；$1 = cutoff）。两档豁免内嵌：dream 水位 `enc:o:<owner>`
/// （COALESCE 空串 = 无水位全豁免）；active 记忆 sources 的 `lt:t:`
/// 指针**双形态**（R-M91-18）：旧行 id 指针 + M91 内容寻址指针
/// `lt:t:<session_id>:<hash>`（前缀精确锚定 `lt:t:<session_id>:`，
/// 同 session 多段共享豁免——保守安全侧）——sources 是 JSONB，
/// LIKE 直打列上无 `jsonb ~~ text` 操作符，须经
/// `jsonb_array_elements_text` 元素级匹配（M51 先例；元素级精确 vs
/// sqlite 整列 LIKE 的形态微差见 sqlite 侧注——终审 Minor-1，语义
/// 同为「宁多留勿误清」）。
const RETENTION_CANDIDATES_WHERE: &str = "t.purged_at IS NULL AND t.at < $1
   AND t.id <= COALESCE(
     (SELECT s.value FROM dream_state s
      WHERE s.key = 'enc:o:' || t.owner),
     '')
   AND NOT EXISTS (
     SELECT 1 FROM memories m
     WHERE m.status = 'active'
       AND EXISTS (
         SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val)
         WHERE je.val LIKE 'lt:t:%'
           AND (je.val LIKE '%' || t.id || '%'
                OR je.val LIKE '%:' || t.session_id || ':%')
       )
   )";

/// 迁移步列表：`(版本, 语句集)`，按序逐版套用；每版一个事务
/// （DDL + INSERT INTO schema_migrations 同事务，中途崩溃可安全重跑）。
/// v9 语句集随 BM25 模式分叉（tantivy 逃生舱空集但仍记账，R-M16-1）；
/// v10（M18）transcripts owner——与 SQLite 同号；v11（M21）memory_edges
/// ——与 SQLite 同号同构；v12（M44）project_team——与 SQLite 同号同形；
/// v13（M46）handoffs——与 SQLite 同号同形；v14（M46）实体图谱两表
/// ——与 SQLite 同号同构；v15（M48）team_members + scope_meta——
/// 与 SQLite 同号同形。v16（M50）user_tokens 与 v17（M54）
/// user_tokens.expires_at **不在本表**：v16 带态语句集（数据搬运按
/// users.token_hash 探针裁剪），由 [`migrate_v16_stmts`] 在链后专段
/// 执行；v17 语句幂等但同样走链后专段（探针自愈面统一，[`MIGRATE_V17`]）
/// ——两者同持「每版一事务 + 记账」纪律。v18（M57）entity_aliases
/// ——与 SQLite 同号同构（纯建表无数据步，回链式登记）。
fn migration_steps(dims: usize, bm25: Bm25Backend) -> Vec<(i64, Vec<String>)> {
    let collect = |stmts: &[&str]| stmts.iter().map(|s| (*s).to_string()).collect();
    // v10 = 列步 + 索引步（常量拆分供自愈按列探针裁剪复用，同版整跑）
    let v10 = [MIGRATE_V10_COLUMN.to_string()]
        .into_iter()
        .chain(MIGRATE_V10_INDEXES.iter().map(|s| (*s).to_string()))
        .collect();
    vec![
        (1, collect(MIGRATE_V1)),
        (2, collect(MIGRATE_V2)),
        (3, collect(MIGRATE_V3)),
        (4, vec![migrate_v4_sql(dims)]),
        (5, migrate_v5_sqls(dims)),
        (6, vec![MIGRATE_V6.to_string()]),
        (7, vec![MIGRATE_V7.to_string()]),
        (8, vec![MIGRATE_V8.to_string()]),
        (9, migrate_v9_sqls(bm25)),
        (10, v10),
        (11, collect(MIGRATE_V11)),
        (12, collect(MIGRATE_V12)),
        (13, collect(MIGRATE_V13)),
        (14, collect(MIGRATE_V14)),
        (15, collect(MIGRATE_V15)),
        (18, collect(MIGRATE_V18)),
        (19, collect(MIGRATE_V19)),
        (20, vec![MIGRATE_V20_COLUMN.to_string()]),
        (21, MIGRATE_V21.iter().map(|s| (*s).to_string()).collect()),
        (22, MIGRATE_V22.iter().map(|s| (*s).to_string()).collect()),
        (23, migrate_v23_sqls(dims)),
        (24, migrate_v24_sqls(bm25)),
        // Web UI 用户档案面（2026-12-01）：users 两列。ADD COLUMN IF NOT
        // EXISTS 天然幂等（v17 同款——迁移链步与自愈重放同语句）；
        // 与 bm25 模式无关（恒执行）。
        (
            25,
            vec![
                "ALTER TABLE users ADD COLUMN IF NOT EXISTS display_name TEXT".to_string(),
                "ALTER TABLE users ADD COLUMN IF NOT EXISTS email TEXT".to_string(),
            ],
        ),
        (26, MIGRATE_V26.iter().map(|s| (*s).to_string()).collect()),
    ]
}

/// PG 底账（[`StoreBackend`] 实现）。`connect` 即迁移（extension 预检 +
/// schema_migrations 逐版推进）；PgPool 天然 Clone/共享，连接由池管理。
/// M20：connect 成功同时取 session 级 advisory lock（serve 单写者守卫，
/// 见 [`SERVE_GUARD_ADVISORY_KEY`]）——锁绑下方专用守卫连接，随句柄
/// 生命周期存续。M49（spec §2）：守卫语义降位为「一库一调度器持有者」
/// （role = all/worker）；unguarded 入口
/// （[`PgStore::connect_with_pool_unguarded`]）跳过取锁段（api 副本）。
#[derive(Clone)]
pub struct PgStore {
    pool: PgPool,
    /// M20 serve 单写者守卫：专用连接（`pool.acquire()` 长持，不参与
    /// 池化借还竞争——R-M20-1），其 PG 会话持有 session 级
    /// `pg_try_advisory_lock`。**Arc 共享**（preflight ①：PgStore Clone
    /// 克隆的是同一守卫句柄，不二次加锁、不破坏单写者唯一性）。占用
    /// 计入 pool 语义（preflight ②：max_pool 条连接中恒有 1 条为守卫，
    /// 业务可用 = max_pool - 1；README 部署节注记由 T2 承接）。最后
    /// 一个 PgStore 句柄（及探活任务，见 [`PgStore::spawn_guard_probe`]）
    /// drop → 守卫连接归还/关闭 → session 锁自动释放（连接纪律：不显式
    /// UNLOCK，全靠 session 生命周期）。M25：内裹 tokio Mutex——探活
    /// 周期任务经 `&mut *guard` 独占借用同连接跑自检（业务路径零触碰，
    /// 探活自身经 interval 天然串行；connect 时一次性取锁与首拍探针同
    /// 一互斥面）。M49（spec §2）：`Option` 化——None = 不持锁形态
    /// （api 角色 / 测试用，经 [`PgStore::connect_with_pool_unguarded`]
    /// 进入），守卫连接与锁的绑定语义不变。
    _guard: Option<Arc<tokio::sync::Mutex<PoolConnection<Postgres>>>>,
    /// M64 I-2 修复波：events 写序锁——单调 ULID 的 Mutex 只保**生成序**，
    /// 池上并发 INSERT 下「大 id 已提交、小 id 在飞」窗口会让游标读面
    /// 越过后漏投。本锁把「生成 + INSERT」封进同一 async 临界域（事件
    /// 写频率低，争用可忽略）。Arc 共享（Clone 同锁）。
    event_write_lock: Arc<tokio::sync::Mutex<()>>,
    /// 原始 DSN（pg_dump 快照用）。
    dsn: String,
    /// 向量维度（R-M3-6：connect 固定，v4 建表透传，upsert 校验）。
    dims: usize,
    /// BM25 通道（M16，spec §12.12-5）：pg_search 模式承担 BM25 检索
    ///（[`StoreBackend::bm25_native`] true）；tantivy 逃生舱回落门面
    /// 本地索引（行为 = M16 前现状）。
    bm25: Bm25Backend,
    /// M23（spec §12.19，R-M23-2）AGE 同步钩子槽：`graph_backend = "age"`
    /// 时 open 链注入 AgeGraph（[`PgStore::set_edge_sync`]），replace_edges
    /// 事务内提交前调用（表写与图写同生共死）；缺省 None = relational
    /// 零同步零开销（逐字节零漂移）。Arc<RwLock> 使 PgStore 各 Clone
    /// 共享同一槽位（与 `_guard` 同共享语义）。
    edge_sync: Arc<std::sync::RwLock<Option<Arc<dyn EdgeSyncHook>>>>,
}

impl PgStore {
    /// 连接 + 迁移（池上限缺省 4，测试路径）；BM25 通道显式指定（M16：
    /// 主路径 `pg_search` / 逃生舱 `tantivy`——serve 经
    /// [`PgStore::connect_with_pool`] 接 `[storage.postgres]` 两键）。
    pub async fn connect(dsn: &str, dims: usize, bm25: Bm25Backend) -> anyhow::Result<PgStore> {
        Self::connect_with_pool(dsn, dims, 4, bm25).await
    }

    /// 同 [`PgStore::connect`]，但显式指定连接池上限（M3-4：serve 的
    /// `[storage.postgres] max_pool` 接线；钳 ≥2——M20 起守卫连接计入
    /// pool 语义恒占 1 条，0/1 连接池无法服务任何业务查询）与 BM25 通道
    /// （M16：serve 的 `[storage.postgres] bm25_backend` 接线）。
    ///
    /// M20 语义：成功返回 = 已取得 serve 单写者 session advisory lock
    /// （先自愈后锁，R-M20-1）；锁被占 → Err（fail-fast，R-M20-2）。
    /// M49 起守卫语义 = 「一库一调度器持有者」（role = all/worker）：
    /// 第二持锁实例 fail-fast 照旧（M20）；api 副本走
    /// [`PgStore::connect_with_pool_unguarded`]。
    pub async fn connect_with_pool(
        dsn: &str,
        dims: usize,
        max_pool: u32,
        bm25: Bm25Backend,
    ) -> anyhow::Result<PgStore> {
        Self::connect_with_pool_inner(dsn, dims, max_pool, bm25, true).await
    }

    /// M49（spec §2）：unguarded 形态——跳过 advisory lock 取锁段，其余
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

    /// connect 族公共主体（M49：`take_guard` 只分岔守卫段——false 时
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
            "pg vector dims {dims} 越界（pgvector 支持 1..=16000，R-M3-6）"
        );
        let pool = PgPoolOptions::new()
            // M20：钳 ≥2（此前 ≥1）——守卫连接计入 pool 语义（preflight
            // ②），恒占 1 条；max_pool=1 时业务查询将无连接可借，钳到 2
            // 保「守卫 1 条 + 业务至少 1 条」最低可用形态
            .max_connections(max_pool.max(2))
            .connect(dsn)
            .await
            // Important-2（评审）：错误链只含脱敏 DSN——密码不随 anyhow 链
            // 进日志/告警（redact 保留 scheme/user/host/port/dbname 定位信息）
            .with_context(|| format!("connect postgres store at {}", redact_dsn(dsn)))?;
        // R-M3-3 extension 预检：预建则空转；服务端缺 pgvector → 明确报错。
        sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
            .execute(&pool)
            .await
            .context(
                "vector 扩展不可用（R-M3-3）：请在 PG 服务端安装 pgvector，\
                 并对该库授予 CREATE EXTENSION 权限或由 DBA 预建",
            )?;
        // M16（spec §12.12-1/5）pg_search 教义：缺省模式预建扩展（同 vector
        // 教义——失败 → 明确错误附三形态部署指引，不静默回退 tantivy）+
        // 代际门（R-M16-6：extversion < 0.25 的旧 API @@@+JSON 不支持，
        // 报错指引用新版，不为旧 API 写双路径）。tantivy 逃生舱不探测不建。
        if bm25 == Bm25Backend::PgSearch {
            sqlx::query("CREATE EXTENSION IF NOT EXISTS pg_search")
                .execute(&pool)
                .await
                .context(
                    "pg_search 扩展不可用（M16，spec §12.12-1）：部署三形态——\
                     ① paradedb/paradedb 官方镜像（自带 pg_search + pgvector）；\
                     ② 既有 PG 安装 deb/rpm/pgk 包（PG15+）并设置\
                     shared_preload_libraries = 'pg_search'（必需；pgvector 为\
                     pg_search 自身依赖）；③ 托管 PG 无法 preload 时设\
                     [storage.postgres] bm25_backend = \"tantivy\" 逃生舱\
                     （沿用本地 tantivy，行为 = M16 前现状）",
                )?;
            let ver: String =
                sqlx::query("SELECT extversion FROM pg_extension WHERE extname = 'pg_search'")
                    .fetch_one(&pool)
                    .await
                    .context("read pg_search extversion")?
                    .try_get(0)
                    .context("read pg_search extversion")?;
            anyhow::ensure!(
                extversion_at_least(&ver, 0, 25),
                "pg_search 版本过旧：extversion = {ver}，需 ≥ 0.25 的新 API 代际\
                 （USING bm25 索引 + |||/&&& 操作符 + pdb.score()；0.17 旧 API\
                 @@@+JSON 配置不支持——R-M16-6：不为旧 API 写双路径，请升级）"
            );
        }
        migrate(&pool, dims, bm25).await?;
        // M20（R-M20-1 顺序裁定：先自愈后锁——自愈是 migrate 内的只读
        // 诊断 + 修复，锁语义纯 serve 实例面）：自愈完成后、返回句柄前，
        // 从池取专用守卫连接执行 session 级 `pg_try_advisory_lock`。
        // 锁与守卫连接绑定（长持不借还，见结构体 guard 字段注记）；
        // false → fail-fast 明确报错（R-M20-2：不重试不自旋不静默）。
        // M49（spec §2）：`take_guard = false`（api 角色经
        // [`PgStore::connect_with_pool_unguarded`] 进入）整体跳过本段
        // ——不取锁不占守卫连接，同库可与持锁调度器并存。
        let guard = if take_guard {
            let mut guard = pool
                .acquire()
                .await
                .context("acquire serve guard connection (M20)")?;
            // M61（R-M61-1）：短窗口重试——半开连接残留（测试进程被杀后
            // colima 代理断开延迟，守卫锁滞留秒级自灭型）在容忍窗口内被
            // 吸收；R-M20-2 细化 = 「不无限等不自旋」保留：真双调度器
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
                .context("pg_try_advisory_lock 执行失败（M20 serve 守卫）")?;
            while !locked && attempts < 4 {
                tokio::time::sleep(interval).await;
                attempts += 1;
                locked = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                    .bind(SERVE_GUARD_ADVISORY_KEY)
                    .fetch_one(&mut *guard)
                    .await
                    .context("pg_try_advisory_lock 执行失败（M20 serve 守卫）")?;
            }
            if !locked {
                // 持锁方诊断（best-effort）：pg_stat_activity 可见性受角色权限
                // 限制，取不到不影响主错误文案（明确报错铁则优先）。
                // 库过滤（a.datname）：pg_locks 实例级视图，单容器三库矩阵
                // 下它库同键守卫行同样可见——不过滤会把非阻塞方的它库
                // 持锁会话误列进诊断文案。
                let holders = sqlx::query(
                    "SELECT a.pid, coalesce(a.client_addr::text, '?') \
                     FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
                     WHERE l.locktype = 'advisory' AND l.objsubid = 1 \
                   AND (l.classid::bigint << 32 | l.objid::bigint) = $1 \
                   AND a.datname = current_database()",
                )
                .bind(SERVE_GUARD_ADVISORY_KEY)
                .fetch_all(&mut *guard)
                .await
                .ok()
                .map(|rows| {
                    rows.iter()
                        .map(|r| {
                            // pg_locks.pid / pg_stat_activity.pid 列类型为 int4
                            // （i32）：以 i64 解码必失败被 unwrap_or 吞成 0，诊断
                            // 恒失真——回归锁见守卫测试的 pid 非 0 断言
                            let pid: i32 = r.try_get(0).unwrap_or(0);
                            let addr: String = r.try_get(1).unwrap_or_else(|_| "?".into());
                            format!("pid {pid}@{addr}")
                        })
                        .collect::<Vec<_>>()
                        .join("，")
                })
                .unwrap_or_default();
                let diag = if holders.is_empty() {
                    String::new()
                } else {
                    format!("；持锁会话 {holders}")
                };
                anyhow::bail!(
                    "serve 单写者守卫失败（M20；M49 起语义 = 一库一调度器持有者）：\
                     session advisory lock {SERVE_GUARD_ADVISORY_KEY:#x} 被占——另一\
                     调度器持有者（server.role = all/worker）已持有此库；api 副本\
                     不持锁可并存（server.role = \"api\"），如确需多调度器实例，\
                     请各自使用独立 PG 库{diag}（M61：{window_ms}ms 窗口内已重试\
                     {attempts} 次仍被占；R-M20-2：明确报错，不无限等不自旋）"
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
            edge_sync: Arc::new(std::sync::RwLock::new(None)),
            event_write_lock: Arc::new(tokio::sync::Mutex::new(())),
        })
    }

    /// M25（spec §12.21，R-M25-1/2/4）：spawn 守卫连接 split-brain 探活
    /// 任务。周期经**守卫连接自身**（`self._guard` Arc 同源——R-M25-4：
    /// 同连接探活才能发现 TCP 半开，借池连接探活测的是别的连接）跑锁
    /// 持有自检（M20 持锁诊断同款探针谓词）：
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
    /// `exit(1)` 不返回；测试闭包返回即止）。成功静默零日志（R-M25-2：
    /// 可观察面不变，仅 PG 侧每周期一条轻查询）。
    ///
    /// 周期用 `tokio::time::interval`（首拍立即——启动即验一次接线，
    /// 此后每 `secs` 一拍）；`secs = 0` → 不 spawn（serve
    /// `guard_probe_secs` 逃生舱，回 M20 行为），返回 `None`。M49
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
            // M49：不持锁形态（api 角色）无守卫可探——不 spawn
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
                    // 超时包裹（M25 T1 评审 Minor-1）：黑洞分区（包被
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
                        // 成功静默，零日志（R-M25-2）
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
                    "serve 单写者守卫 split-brain 探活失败（M25）：{cause}。\
                     session advisory lock {SERVE_GUARD_ADVISORY_KEY:#x} 的持有已\
                     不可证，本实例若继续服务将有双写（split-brain）风险——\
                     fail-closed 处置：记录本错误后进程立即退出（exit 1，宁可\
                     停服不可双写——M20 单写者保证的运行期延伸）。排查指引：\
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

    /// 测试置零（R-M3-7）：清全部数据表，RESTART IDENTITY CASCADE。
    /// M21：memory_edges 入列（边行是测试数据——不清会跨用例残留，
    /// edges_for 的去重边集断言会被污染）。M44：project_team 入列
    /// （归属映射行同属测试数据——不清会跨用例残留，list 的全量
    /// 断言会被污染）。M46：handoffs 入列（交接单行同属测试数据——
    /// 列表/放行断言同会跨用例残留）；entities / entity_relations 入列
    /// （实体与关系行同属测试数据——不清会跨用例残留，entities_for 的
    /// 全量与 relations_from_entities 的去重断言会被污染）。M48：
    /// team_members / scope_meta 入列（成员与档位行同属测试数据——不清
    /// 会跨用例残留，list_team_members/list_scope_meta 的全量断言会被
    /// 污染）。M50：user_tokens 入列（令牌行同属测试数据——不清会跨
    /// 用例残留，list_tokens 的全量与 UNIQUE 兜底断言会被污染；
    /// RESTART IDENTITY 同步归零 BIGSERIAL，issue_token 的 id 升序断言
    /// 不被上轮残号顶偏）。M57 Part A：entity_aliases 入列（别名行同属
    /// 测试数据——不清会跨用例残留，list_entity_aliases 的全量升序与
    /// 幂等不重复行断言会被污染）。M86：conflicts 入列（矛盾对行同属
    /// 测试数据——本批建表面先行入列，T3 落表后队列断言同理需要）。
    #[cfg(test)]
    pub(crate) async fn truncate_for_test(&self) -> anyhow::Result<()> {
        sqlx::query(
            "TRUNCATE memories, memory_versions, transcripts, events, dream_state, \
             memory_vectors, scope_acl, gen_cache, users, memory_edges, project_team, \
             handoffs, entities, entity_relations, team_members, scope_meta, user_tokens, \
             entity_aliases, conflicts, transcript_vectors RESTART IDENTITY CASCADE",
        )
        .execute(&self.pool)
        .await
        .context("truncate PG test tables")?;
        Ok(())
    }

    /// 列表实现（trait 两入口共用）：可见性谓词（Some 时）拼进 WHERE
    /// （M48 四通道，spec §2.2，与 SQLite 版同式同语义）——可见性参数 u=
    /// username、p= `personal:<username>`（本人库判主：精确命中两段，
    /// 或 `personal:<me>:` 冒号后继 = M32 三段项目子 scope 归首段 owner，
    /// spec §A1-2）。四通道：① 本人 personal 精确/子树；② 显式 ACL 行
    /// 精确命中（行 > 档位，R-M9-6）；③ 成员通道（team_members 子查询，
    /// scope 落在本人任一成员根子树）；④ 档位收紧（scope_meta private
    /// 反连接——`substr(scope, 1, 9) <> 'personal:'` 收紧 personal 豁免，
    /// 本人/显式行通道先判不受档位影响）；⑤ 其余可见（internal 兜底 =
    /// 现状）。personal 前缀匹配用 `substr(scope, 1, 9) <> 'personal:'`
    /// 等值比较（M10-B，与 SQLite 版同式）：统一 substr 等值使两后端谓词
    /// 文本逐字对齐（逐字节精确比较——与内存版 `strip_prefix` 同口径，
    /// 双后端语料测试锁定）；全程参数化（谓词零新绑定参数——两条 EXISTS
    /// 子查询全走可见性两参数），无注入面（preflight A1）；分页窗口在
    /// 过滤后的行集上取（分页精确，R-M10-1）。
    ///
    /// 子树匹配安全前提（M48；R-M48 审查裁定 fix-1）：③④ 的子树匹配用
    /// substr 字节序等值（根前缀等值 + 后随分隔符 `:` 单字符，与 personal
    /// 通道 M10-B 同口径）——根白名单 `_` 合法（valid_username 放行），若
    /// 走 LIKE 则 `_` 单字符通配会过匹配异团队根（fail-open 越权可见），
    /// substr 等值下通配符语义整体不适用；`%` 与冒号被白名单禁除
    ///（team_members.team / scope_meta.scope 写入面契约，serve 写入面收口；
    /// 行契约见 [`TeamMemberRow`] / [`ScopeMetaRow`]：均为两段根全形——档位
    /// 行的两段根形态同时保证 SQL 子树判定与内存版 `two_seg_root` 判定
    /// 同构，sqlite 侧同式）。personal 通道判主
    ///
    /// M11（R-M11-2）：scope 段可携带尾星前缀（`team:eng*`）——前缀段
    /// `substr(scope, 1, $n::int) = $m::text`（$n = 前缀字符窗宽、$m =
    /// 前缀；与 SQLite 版同式同口径）。
    /// M62（R-M62-4）：`type_`/`scope` 列表化——`type = ANY` 换
    /// `type IN ($a,…)`、scope 段列表 OR 括号组合（每段独立精确/前缀），
    /// 全参数化占位符；字段内 OR、跨字段 AND、None 不过滤、空列表 =
    /// 恒假子句。占位符弃用 M62 前的固定 $1..$11 + NULL 中性占位形态，
    /// 改为按子句出现顺序逐个编号（绑定序 = 编号序；可见性/时间参数按
    /// 编号多处复用——PG 扩展协议占位稠密性由顺序分配天然满足）。
    /// M86 A7：`not_type`/`not_scope` NOT 排除下推——`type NOT IN ($a,…)`
    /// 与 scope 段列表 OR 的否定外裹 `NOT (…)`（段语法与正面完全一致）；
    /// None/空列表 = 不排除（否定空集恒真，子句省略）。10 参（含 self）
    /// 见 trait 面 `list_memories_ranged` 的 allow 注记。
    #[allow(clippy::too_many_arguments)]
    async fn list_memories_inner(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        // scope 段逐段归一（M11 语法沿用；M62 列表化——任一段纯星 Invalid；
        // A7 not_scope 同归一）
        let sels: Option<Vec<ScopeSel>> = match scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        let not_sels: Option<Vec<ScopeSel>> = match not_scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        let mut n = 0usize;
        macro_rules! ph {
            () => {{
                n += 1;
                format!("${n}")
            }};
        }
        let mut parts: Vec<String> = Vec::new();
        // —— type IN 列表（M62）：空列表 = 空集（恒假），None = 不过滤 ——
        let type_strs: Vec<String> = type_
            .map(|ts| ts.iter().map(|t| t.as_str().to_string()).collect())
            .unwrap_or_default();
        match type_ {
            Some([]) => parts.push("false".to_string()),
            Some(_) => {
                let mut phs = Vec::with_capacity(type_strs.len());
                for _ in &type_strs {
                    phs.push(format!("{}::text", ph!()));
                }
                parts.push(format!("type IN ({})", phs.join(", ")));
            }
            None => {}
        }
        // —— A7 not_type NOT IN（M86）：空列表 = 否定空集恒真 → 子句
        //    省略（与正面空列表恒假互为镜像）——
        let not_type_strs: Vec<String> = not_type
            .filter(|ts| !ts.is_empty())
            .map(|ts| ts.iter().map(|t| t.as_str().to_string()).collect())
            .unwrap_or_default();
        if !not_type_strs.is_empty() {
            let mut phs = Vec::with_capacity(not_type_strs.len());
            for _ in &not_type_strs {
                phs.push(format!("{}::text", ph!()));
            }
            parts.push(format!("type NOT IN ({})", phs.join(", ")));
        }
        // —— status 等值（在场才有子句）——
        let status_v: Option<String> = status.map(|s| s.as_str().to_string());
        if status_v.is_some() {
            let p = ph!();
            parts.push(format!("status = {p}::text"));
        }
        // —— scope 段列表 OR（M62）：精确段 `scope = $n`、前缀段
        //    `substr(scope, 1, $w::int) = $p::text`（M11 同口径）——
        let mut scope_exact: Vec<String> = Vec::new();
        let mut scope_prefix: Vec<String> = Vec::new();
        let mut scope_win: Vec<i64> = Vec::new();
        match sels.as_deref() {
            Some([]) => parts.push("false".to_string()),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            let p = ph!();
                            frags.push(format!("scope = {p}::text"));
                            scope_exact.push(e.clone());
                        }
                        ScopeSel::Prefix(pfx) => {
                            let w = ph!();
                            let p = ph!();
                            frags.push(format!("substr(scope, 1, {w}::int) = {p}::text"));
                            scope_win.push(ScopeSel::prefix_window_chars(pfx));
                            scope_prefix.push(pfx.clone());
                        }
                    }
                }
                parts.push(format!("({})", frags.join(" OR ")));
            }
            None => {}
        }
        // —— TTL 谓词（M85，R-M85-2/4）：exclude_expired = true 时滤过期行
        //    （NULL = 永续恒过；TIMESTAMPTZ 原生时刻比较）。缺省 false =
        //    不过滤（dream/watch/gen 全量拉取面零漂移）——仅 REST 端点
        //    经查询参数显式开启。——
        let ttl_now: Option<DateTime<Utc>> = if exclude_expired {
            let p = ph!();
            parts.push(format!(
                "(expires_at IS NULL OR expires_at > {p}::timestamptz)"
            ));
            Some(Utc::now())
        } else {
            None
        };
        // —— A7 not_scope 否定外裹（M86）：段列表 OR 组合外裹 NOT (…)
        //    （段语法与正面完全一致——精确段等值 / 前缀段 substr 字符窗
        //    等值）；空列表 = 恒真省略 ——
        let mut not_scope_exact: Vec<String> = Vec::new();
        let mut not_scope_prefix: Vec<String> = Vec::new();
        let mut not_scope_win: Vec<i64> = Vec::new();
        if let Some(segs) = not_sels.as_deref().filter(|s| !s.is_empty()) {
            let mut frags = Vec::with_capacity(segs.len());
            for sel in segs {
                match sel {
                    ScopeSel::Exact(e) => {
                        let p = ph!();
                        frags.push(format!("scope = {p}::text"));
                        not_scope_exact.push(e.clone());
                    }
                    ScopeSel::Prefix(pfx) => {
                        let w = ph!();
                        let p = ph!();
                        frags.push(format!("substr(scope, 1, {w}::int) = {p}::text"));
                        not_scope_win.push(ScopeSel::prefix_window_chars(pfx));
                        not_scope_prefix.push(pfx.clone());
                    }
                }
            }
            parts.push(format!("NOT ({})", frags.join(" OR ")));
        }
        // —— 可见性谓词（M48 四通道；模板与 M62 前逐字同构，仅占位编号
        //    动态代入 u/p 两参数）——
        let (vis_part, user_v, personal_v) = match view {
            Some(v) => {
                let u = ph!();
                let p = ph!();
                (
                    format!(
                        " AND (scope = {p}::text \
                           OR (substr(scope, 1, length({p}::text)) = {p}::text \
                               AND substr(scope, length({p}::text) + 1, 1) = ':') \
                           OR scope IN (SELECT scope FROM scope_acl WHERE \"user\" = {u}::text) \
                           OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = {u}::text \
                                      AND (scope = t.team \
                                           OR (substr(scope, 1, length(t.team)) = t.team \
                                               AND substr(scope, length(t.team) + 1, 1) = ':'))) \
                           OR (substr(scope, 1, 9) <> 'personal:' \
                               AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private' \
                                               AND (memories.scope = m.scope \
                                                    OR (substr(memories.scope, 1, length(m.scope)) = m.scope \
                                                        AND substr(memories.scope, length(m.scope) + 1, 1) = ':')))))"
                    ),
                    Some(v.user.clone()),
                    Some(format!("personal:{}", v.user)),
                )
            }
            None => (String::new(), None, None),
        };
        // —— created_at 闭区间（M13；TIMESTAMPTZ 原生时刻比较；界在场
        //    才有子句）——
        let (since_v, until_v) = match range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        let mut time_part = String::new();
        if since_v.is_some() {
            let p = ph!();
            time_part.push_str(&format!(" AND created_at >= {p}::timestamptz"));
        }
        if until_v.is_some() {
            let p = ph!();
            time_part.push_str(&format!(" AND created_at <= {p}::timestamptz"));
        }
        // —— 分页窗口（恒在场）——
        let lim = ph!();
        let off = ph!();
        // vis/time 片段以 " AND" 起头：全空 = 无 WHERE；过滤栈空而谓词
        // 在场时以 `WHERE true` 承接（语义不变，纯承接形态）
        let tail = format!("{vis_part}{time_part}");
        let where_clause = if parts.is_empty() {
            if tail.is_empty() {
                String::new()
            } else {
                format!(" WHERE true{tail}")
            }
        } else {
            format!(" WHERE {}{tail}", parts.join(" AND "))
        };
        let sql = format!(
            "SELECT {MEMORY_COLS} FROM memories{where_clause}
                     ORDER BY modified_at DESC, id ASC LIMIT {lim} OFFSET {off}"
        );
        // 绑定序 = 占位编号序（type → not_type → status → scope 段 →
        // not_scope 段 → 可见性/时间；scope 段按段序：精确串池与前缀
        // (窗宽,串) 池按占位分配序交错展开）
        let mut q = sqlx::query(&sql);
        for s in &type_strs {
            q = q.bind(s.clone());
        }
        for s in &not_type_strs {
            q = q.bind(s.clone());
        }
        if let Some(sv) = &status_v {
            q = q.bind(sv.clone());
        }
        // scope 段绑定值按占位分配序展开（Exact → 串；Prefix → 窗宽+前缀）
        {
            let mut exact_i = 0usize;
            let mut pref_i = 0usize;
            if let Some(segs) = &sels {
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(_) => {
                            q = q.bind(scope_exact[exact_i].clone());
                            exact_i += 1;
                        }
                        ScopeSel::Prefix(_) => {
                            q = q.bind(scope_win[pref_i]).bind(scope_prefix[pref_i].clone());
                            pref_i += 1;
                        }
                    }
                }
            }
        }
        if let Some(tn) = ttl_now {
            q = q.bind(tn);
        }
        // A7 not_scope 段绑定（同上交错展开）
        {
            let mut exact_i = 0usize;
            let mut pref_i = 0usize;
            if let Some(segs) = not_sels.as_deref().filter(|s| !s.is_empty()) {
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(_) => {
                            q = q.bind(not_scope_exact[exact_i].clone());
                            exact_i += 1;
                        }
                        ScopeSel::Prefix(_) => {
                            q = q
                                .bind(not_scope_win[pref_i])
                                .bind(not_scope_prefix[pref_i].clone());
                            pref_i += 1;
                        }
                    }
                }
            }
        }
        if let (Some(uv), Some(pv)) = (&user_v, &personal_v) {
            q = q.bind(uv.clone()).bind(pv.clone());
        }
        if since_v.is_some() {
            q = q.bind(since_v);
        }
        if until_v.is_some() {
            q = q.bind(until_v);
        }
        let rows = q
            .bind(limit as i64)
            .bind(offset as i64)
            .fetch_all(&self.pool)
            .await
            .context("list memories")?;
        rows.iter().map(row_to_memory).collect()
    }
}

/// 逐版推进 schema_migrations：每版单事务（DDL + 版本记账），已应用跳过。
/// v9（M16）语句集随 BM25 模式分叉（tantivy 逃生舱空集但仍记账，R-M16-1）。
async fn migrate(pool: &PgPool, dims: usize, bm25: Bm25Backend) -> anyhow::Result<()> {
    sqlx::query("CREATE TABLE IF NOT EXISTS schema_migrations (version BIGINT PRIMARY KEY)")
        .execute(pool)
        .await
        .context("create schema_migrations")?;
    let current: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
        .fetch_one(pool)
        .await
        .context("read schema_migrations max version")?
        .try_get(0)
        .context("read schema_migrations max version")?;
    // 前向降级守卫（与 SQLite user_version 守卫同语义）：版本更高的库由更新
    // 版本的 LingTai 创建，拒绝降级连接且绝不回写版本号
    if current > SCHEMA_VERSION {
        anyhow::bail!(
            "库由更新版本的 LingTai 创建（schema_migrations 最大版本={current}），\
             当前程序仅支持 schema v{SCHEMA_VERSION}，拒绝降级连接；\
             请升级程序后再连接该库"
        );
    }
    for (version, stmts) in migration_steps(dims, bm25) {
        if current >= version {
            continue;
        }
        let mut tx = pool
            .begin()
            .await
            .with_context(|| format!("begin tx for migration v{version}"))?;
        for stmt in &stmts {
            sqlx::query(stmt)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("apply migration v{version}"))?;
        }
        // Minor-1（评审）：并发首次 connect 同跑迁移时，记账行已被对方提交
        // → 裸 INSERT 撞 PK 假失败；ON CONFLICT 空转（DDL 均幂等），双方都
        // 平静收敛到同一版本
        sqlx::query(
            "INSERT INTO schema_migrations (version) VALUES ($1) \
             ON CONFLICT (version) DO NOTHING",
        )
        .bind(version)
        .execute(&mut *tx)
        .await
        .with_context(|| format!("record migration v{version}"))?;
        tx.commit()
            .await
            .with_context(|| format!("commit migration v{version}"))?;
    }
    // M50（spec §2）：v16——token 面外移 user_tokens 多 token 表（带态
    // 语句集，故在链后专段执行；每版一事务 + 记账纪律与上方链同）。
    // 触发面三合一：① 正向链步（current < 16：真 ≤v15 库全量搬运去列，
    // 旧 token 迁移无感）；② 自愈——表缺失（DROP 后重启，令牌行不恢复
    // ——凭证数据自证不能，重发即恢复，M10-TA4 教义）；③ 自愈——users
    // 仍带 token_hash 列（v8 自愈重放 MIGRATE_V8 建出的 v8 形态 / 版本账
    // 回退用例的残态）→ 搬运收敛回 v16 形态。语句集按 [`migrate_v16_stmts`]
    // 探针裁剪（列已删的重放面跳过数据步，只跑幂等 DDL）。
    {
        let tokens_missing: Option<String> = sqlx::query("SELECT to_regclass('user_tokens')::text")
            .fetch_one(pool)
            .await
            .context("check user_tokens presence (v16)")?
            .try_get(0)
            .context("check user_tokens presence (v16)")?;
        let users_present: Option<String> = sqlx::query("SELECT to_regclass('users')::text")
            .fetch_one(pool)
            .await
            .context("check users presence (v16)")?
            .try_get(0)
            .context("check users presence (v16)")?;
        // users.token_hash 列探针仅在 users 在场时执行（审查 Important-1）：
        // `'users'::regclass` 在表缺席时**抛** relation does not exist
        // （`to_regclass` 才 NULL 安全）——无条件执行会击穿链后 v8 users
        // 自愈路径（连接在到达自愈前即报错），users 缺席态由触发条件里的
        // `users_present.is_none()` 兜住（migrate_v16_stmts 内前置 MIGRATE_V8
        // 重放收敛）。
        let users_v15_shape: Option<String> = if users_present.is_some() {
            sqlx::query(
                "SELECT attname FROM pg_attribute \
                 WHERE attrelid = 'users'::regclass AND attname = 'token_hash' \
                   AND attnum > 0 AND NOT attisdropped",
            )
            .fetch_optional(pool)
            .await
            .context("check users.token_hash presence (v16)")?
            .map(|r| r.try_get(0))
            .transpose()
            .context("check users.token_hash presence (v16)")?
        } else {
            None
        };
        if current < 16
            || tokens_missing.is_none()
            || users_present.is_none()
            || users_v15_shape.is_some()
        {
            if current >= 16 {
                tracing::info!(
                    "user_tokens 表缺失或 users 带 token_hash 列（schema_migrations \
                     已记 v16）：自愈重放 v16 收敛形态，既有令牌不恢复、重发即恢复（M50）"
                );
            }
            let stmts = migrate_v16_stmts(pool).await?;
            let mut tx = pool.begin().await.context("begin tx for migration v16")?;
            for stmt in &stmts {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("apply migration v16 (user_tokens)")?;
            }
            sqlx::query(
                "INSERT INTO schema_migrations (version) VALUES (16) \
                 ON CONFLICT (version) DO NOTHING",
            )
            .execute(&mut *tx)
            .await
            .context("record migration v16")?;
            tx.commit().await.context("commit migration v16")?;
        }
    }
    // M54（spec §1 SEC-1）：v17——user_tokens.expires_at TTL 列（NULL =
    // 永久）。沿 v16 的「链后专段」形态（M50 先例）：语句本身幂等
    //（`ADD COLUMN IF NOT EXISTS`），探针只为自愈判定与 info 日志面；
    // 每版一事务 + 记账纪律与链同。触发面二合一：① 正向链步
    //（current < 17）；② 自愈——current >= 17 但列缺失（DBA DROP COLUMN
    // 残态 / v16 自愈重放 MIGRATE_V16_DDL 建出的无列表形——两段序贯
    // 收敛，纯加列不触行）。探针在 v16 段之后跑：user_tokens 表缺席态
    // 已由上方 v16 段收敛（CREATE TABLE IF NOT EXISTS 先行），此处
    // `'user_tokens'::regclass` 不抛 relation does not exist（v16 段的
    // users 探针同注意面）。
    {
        let expires_missing: Option<String> = sqlx::query(
            "SELECT attname FROM pg_attribute \
             WHERE attrelid = 'user_tokens'::regclass AND attname = 'expires_at' \
               AND attnum > 0 AND NOT attisdropped",
        )
        .fetch_optional(pool)
        .await
        .context("check user_tokens.expires_at presence (v17)")?
        .map(|r| r.try_get(0))
        .transpose()
        .context("check user_tokens.expires_at presence (v17)")?;
        if current < 17 || expires_missing.is_none() {
            if current >= 17 {
                tracing::info!(
                    "user_tokens.expires_at 列缺失（schema_migrations 已记 v17）：\
                     自愈补列，行数据不动（M54）"
                );
            }
            let mut tx = pool.begin().await.context("begin tx for migration v17")?;
            sqlx::query(MIGRATE_V17)
                .execute(&mut *tx)
                .await
                .context("apply migration v17 (user_tokens.expires_at)")?;
            sqlx::query(
                "INSERT INTO schema_migrations (version) VALUES (17) \
                 ON CONFLICT (version) DO NOTHING",
            )
            .execute(&mut *tx)
            .await
            .context("record migration v17")?;
            tx.commit().await.context("commit migration v17")?;
        }
    }
    // M4-A1 向量表自愈（M3 终审 Minor-1）：`schema_migrations` 已记 v4/v5 但
    // `memory_vectors` 缺失（README「换模型重建向量表」路径 DROP 表后重启）
    // → info 日志 + 按当前 dims 补建空表与 HNSW 索引（原样重放 v4/v5 的
    // 幂等 DDL），随后的 `lingtai embed` 回填直接走通。只补表缺失：vector
    // 扩展缺失仍在上文 connect 预检处明确报错（R-M3-3 口径不变）。
    // M4-C（A 批递延 Minor-2）：补建 v4/v5 语句收进**单事务**——若 CREATE
    // TABLE 与 CREATE INDEX 之间被打断，下次 connect 的 presence 探测见表
    // 即跳过自愈，HNSW 将永不补建（正常迁移路径有版本账逐版兜底，无此问题）。
    if current >= 4 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('memory_vectors')::text")
            .fetch_one(pool)
            .await
            .context("check memory_vectors presence")?
            .try_get(0)
            .context("check memory_vectors presence")?;
        if present.is_none() {
            tracing::info!(
                dims,
                "memory_vectors 表缺失（schema_migrations 已记 v4+）：\
                 自愈补建空向量表，lingtai embed 可全量回填（M4-A1）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate memory_vectors")?;
            for (version, stmts) in migration_steps(dims, bm25)
                .into_iter()
                .filter(|(v, _)| (4..=5).contains(v))
            {
                for stmt in &stmts {
                    sqlx::query(stmt)
                        .execute(&mut *tx)
                        .await
                        .with_context(|| format!("self-heal recreate memory_vectors v{version}"))?;
                }
            }
            tx.commit()
                .await
                .context("commit self-heal recreate memory_vectors")?;
        }
    }
    // M10-TA4：scope_acl 自愈（照抄 M4-A1 向量表自愈先例）：
    // `schema_migrations` 已记 v6 但 `scope_acl` 缺失（DROP 后重启）→
    // info 日志 + 补建**空表**（MIGRATE_V6 幂等 DDL——单语句原子，无须
    // 事务包裹）。数据丢失不恢复（空表重建——教义同向量表），ACL DAO
    // 随即可用，行按需重配。
    if current >= 6 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('scope_acl')::text")
            .fetch_one(pool)
            .await
            .context("check scope_acl presence")?
            .try_get(0)
            .context("check scope_acl presence")?;
        if present.is_none() {
            tracing::info!(
                "scope_acl 表缺失（schema_migrations 已记 v6）：自愈补建空 ACL 表，\
                 既有授权行不恢复、按需重配（M10-TA4）"
            );
            sqlx::query(MIGRATE_V6)
                .execute(pool)
                .await
                .context("self-heal recreate scope_acl")?;
        }
    }
    // M13-TB：gen_cache 自愈（M10-TA4 教义）：`schema_migrations` 已记 v7
    // 但 `gen_cache` 缺失（DROP 后重启）→ info 日志 + 补建**空表**。行是
    // 缓存数据、丢失不恢复——下一请求指纹未命中即重算补齐（缓存语义，
    // 比 scope_acl 更轻：重算即自愈，无任何按需重配）。
    if current >= 7 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('gen_cache')::text")
            .fetch_one(pool)
            .await
            .context("check gen_cache presence")?
            .try_get(0)
            .context("check gen_cache presence")?;
        if present.is_none() {
            tracing::info!(
                "gen_cache 表缺失（schema_migrations 已记 v7）：自愈补建空缓存表，\
                 既有缓存行不恢复（纯缓存——下一请求重算补齐，M13-TB）"
            );
            sqlx::query(MIGRATE_V7)
                .execute(pool)
                .await
                .context("self-heal recreate gen_cache")?;
        }
    }
    // M15：users 自愈（M10-TA4 教义）：`schema_migrations` 已记 v8 但
    // `users` 缺失（DROP 后重启）→ info 日志 + 补建**空表**。账号行不恢复
    // （身份数据自证不能——空表后由 bootstrap 超管经 POST /api/users 重建，
    // README 迁移 runbook）；认证 DAO 随即可用。
    if current >= 8 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('users')::text")
            .fetch_one(pool)
            .await
            .context("check users presence")?
            .try_get(0)
            .context("check users presence")?;
        if present.is_none() {
            tracing::info!(
                "users 表缺失（schema_migrations 已记 v8）：自愈补建空账号表，\
                 既有账号不恢复、经 bootstrap 超管按需重建（M15）"
            );
            sqlx::query(MIGRATE_V8)
                .execute(pool)
                .await
                .context("self-heal recreate users")?;
        }
    }
    // M18：transcripts.owner 自愈（M10-TA4 教义）：`schema_migrations` 已记
    // v10 但 owner 列或 v10 索引缺失（DROP COLUMN / DROP INDEX 后重启）→
    // info 日志 + 重放 v10。触发面含索引单缺失（列在场、索引被 DBA DROP
    // ——owner 范围唯一索引是 upsert 键扩展的库级不变量硬依赖，静默缺失
    // 不可接受）。重放收进**单事务**（M4-C 先例逐字适用：若 ALTER 提交后、
    // CREATE UNIQUE INDEX 前中断，裸逐条 autocommit 会让后续 connect 的
    // 列探针见在场即跳过自愈，owner 侧索引永不重建）；语句按列探针裁剪
    // （ALTER 仅列缺失时执行，余句幂等）。列探测走
    // `'transcripts'::regclass`（search_path 解析，与上方 to_regclass
    // 邻款同口径——不写死 schema 名）。
    if current >= 10 {
        let owner_missing = sqlx::query(
            "SELECT attname FROM pg_attribute \
             WHERE attrelid = 'transcripts'::regclass AND attname = 'owner' \
               AND attnum > 0 AND NOT attisdropped",
        )
        .fetch_optional(pool)
        .await
        .context("check transcripts.owner presence")?
        .is_none();
        let v10_indexes: i64 = sqlx::query(
            "SELECT COUNT(*) FROM pg_indexes WHERE indexname IN \
             ('idx_transcripts_owner_machine_session', 'idx_transcripts_owner_at')",
        )
        .fetch_one(pool)
        .await
        .context("check transcripts v10 indexes presence")?
        .try_get(0)
        .context("check transcripts v10 indexes presence")?;
        if owner_missing || v10_indexes < 2 {
            tracing::info!(
                "transcripts owner 列或 v10 索引缺失（schema_migrations 已记 v10）：\
                 单事务自愈重放 v10 补齐（M18）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal transcripts owner (v10)")?;
            if owner_missing {
                sqlx::query(MIGRATE_V10_COLUMN)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal add transcripts.owner (v10)")?;
            }
            for stmt in MIGRATE_V10_INDEXES {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate transcripts owner indexes (v10)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal transcripts owner (v10)")?;
        }
    }
    // M21：memory_edges 自愈（M10-TA4 教义，表缺即补——brief 裁定）：
    // `schema_migrations` 已记 v11 但 `memory_edges` 缺失（DROP 后重启）
    // → info 日志 + **单事务**重放 v11（表 + 索引同事务提交——M4-C
    // 先例：分条 autocommit 中断会让下次 connect 的表探针见在场即跳过、
    // 索引永不补建）。边数据不恢复：link pass 幂等全换可重扫重建（表是
    // 结构，边是可再生产物）。
    if current >= 11 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('memory_edges')::text")
            .fetch_one(pool)
            .await
            .context("check memory_edges presence")?
            .try_get(0)
            .context("check memory_edges presence")?;
        if present.is_none() {
            tracing::info!(
                "memory_edges 表缺失（schema_migrations 已记 v11）：单事务自愈补建\
                 空边表，既有边不恢复、link pass 重扫可重建（M21）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate memory_edges (v11)")?;
            for stmt in MIGRATE_V11 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate memory_edges (v11)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate memory_edges (v11)")?;
        }
    }
    // M44：project_team 自愈（M10-TA4 教义）：`schema_migrations` 已记 v12
    // 但 `project_team` 缺失（DROP 后重启）→ info 日志 + 补建**空表**
    // （MIGRATE_V12 幂等 DDL——单语句原子，无须事务包裹，scope_acl 先例）。
    // 映射行不恢复：归属是配置数据、自证不能（空表后由管理面按需重配，
    // users 同教义）。
    if current >= 12 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('project_team')::text")
            .fetch_one(pool)
            .await
            .context("check project_team presence")?
            .try_get(0)
            .context("check project_team presence")?;
        if present.is_none() {
            tracing::info!(
                "project_team 表缺失（schema_migrations 已记 v12）：自愈补建空归属表，\
                 既有映射不恢复、按需重配（M44）"
            );
            sqlx::query(MIGRATE_V12[0])
                .execute(pool)
                .await
                .context("self-heal recreate project_team")?;
        }
    }
    // M46：handoffs 自愈（M10-TA4 教义）：`schema_migrations` 已记 v13
    // 但 `handoffs` 缺失（DROP 后重启——交接单表被误删或手工清理）→
    // info 日志 + **单事务**重放 v13（表 + 两索引同事务提交——M4-C
    // 先例逐字适用，M46 sqlite 侧同房式：分条 autocommit 中断会让下次
    // connect 的表探针见在场即跳过自愈，idx_handoffs_* 永搁）。交接单
    // 不恢复：活跃单丢失即放行失效——受赠人侧重新发起交接即可（表是
    // 结构，单是可再生产物，sqlite 自愈同教义）；handoffs DAO 随即可用。
    if current >= 13 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('handoffs')::text")
            .fetch_one(pool)
            .await
            .context("check handoffs presence")?
            .try_get(0)
            .context("check handoffs presence")?;
        if present.is_none() {
            tracing::info!(
                "handoffs 表缺失（schema_migrations 已记 v13）：单事务自愈补建\
                 空交接单表，既有交接单不恢复、按需重发（M46）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate handoffs (v13)")?;
            for stmt in MIGRATE_V13 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate handoffs (v13)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate handoffs (v13)")?;
        }
    }
    // M46：实体图谱两表自愈（M10-TA4 教义）：`schema_migrations` 已记
    // v14 但 entities / entity_relations 任一缺失（DROP 后重启）→ info
    // 日志 + **单事务**重放 v14（两表 + 索引同批——v11 memory_edges 同
    // 房式：分条 autocommit 中断会让表探针见在场即跳过、姊妹表/索引永不
    // 补建）。实体/关系数据不恢复：抽取产物可再生——entity pass 重扫
    // 重建（表是结构，三元组是可再生产物）。
    if current >= 14 {
        let entities: Option<String> = sqlx::query("SELECT to_regclass('entities')::text")
            .fetch_one(pool)
            .await
            .context("check entities presence")?
            .try_get(0)
            .context("check entities presence")?;
        let relations: Option<String> = sqlx::query("SELECT to_regclass('entity_relations')::text")
            .fetch_one(pool)
            .await
            .context("check entity_relations presence")?
            .try_get(0)
            .context("check entity_relations presence")?;
        if entities.is_none() || relations.is_none() {
            tracing::info!(
                "entities/entity_relations 表缺失（schema_migrations 已记 v14）：\
                 单事务自愈补建空表，既有实体/关系不恢复、entity pass 重扫可重建（M46）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate entity graph tables (v14)")?;
            for stmt in MIGRATE_V14 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate entity graph tables (v14)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate entity graph tables (v14)")?;
        }
    }
    // M48：team_members + scope_meta 自愈（M10-TA4 教义，v14 实体图谱同
    // 房式）：`schema_migrations` 已记 v15 但两表任一缺失（DROP 后重启）
    // → info 日志 + **单事务**重放 v15（两表 + 索引同批——分条 autocommit
    // 中断会让表探针见在场即跳过、姊妹表/索引永不补建，v13/v14 先例逐字
    // 适用）。数据不恢复（sqlite Step 4 同文案）：成员行丢失重授、档位行
    // 丢失回缺省 internal（向开放方向回退，语义安全，与 v8 空表重建
    // bootstrap 账号同族）；两 DAO 随即可用。
    if current >= 15 {
        let team_members: Option<String> = sqlx::query("SELECT to_regclass('team_members')::text")
            .fetch_one(pool)
            .await
            .context("check team_members presence")?
            .try_get(0)
            .context("check team_members presence")?;
        let scope_meta: Option<String> = sqlx::query("SELECT to_regclass('scope_meta')::text")
            .fetch_one(pool)
            .await
            .context("check scope_meta presence")?
            .try_get(0)
            .context("check scope_meta presence")?;
        if team_members.is_none() || scope_meta.is_none() {
            tracing::info!(
                "team_members/scope_meta 表缺失（schema_migrations 已记 v15）：\
                 单事务自愈补建空表，成员行丢失重授、档位行回缺省 internal（M48）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate v15 tables")?;
            for stmt in MIGRATE_V15 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate v15 tables")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate v15 tables")?;
        }
    }
    // M57 Part A：entity_aliases 自愈（M10-TA4 教义，v14 实体图谱同房式）：
    // `schema_migrations` 已记 v18 但 `entity_aliases` 缺失（DROP 后重启
    // ——误删或手工清理）→ info 日志 + **单事务**重放 v18（表同批——分条
    // autocommit 中断会让表探针见在场即跳过自愈，v13/v14/v15 先例逐字
    // 适用）。别名数据不恢复：dream.entity 消歧步可再生（表是结构，映射
    // 是可再生产物）；三法随即可用。段序在 v14 实体表自愈之后——
    // entities / entity_aliases 双 DROP 残态下 FK 目标先收敛。
    if current >= 18 {
        let aliases: Option<String> = sqlx::query("SELECT to_regclass('entity_aliases')::text")
            .fetch_one(pool)
            .await
            .context("check entity_aliases presence")?
            .try_get(0)
            .context("check entity_aliases presence")?;
        if aliases.is_none() {
            tracing::info!(
                "entity_aliases 表缺失（schema_migrations 已记 v18）：\
                 单事务自愈补建空别名表，既有别名不恢复、消歧步重扫可重建（M57）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate entity_aliases (v18)")?;
            for stmt in MIGRATE_V18 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate entity_aliases (v18)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate entity_aliases (v18)")?;
        }
    }
    // M64：webhooks 自愈（M10-TA4 教义，v18 同房式）：`schema_migrations`
    // 已记 v19 但 `webhooks` 缺失（DROP 后重启）→ info + 单事务重放 v19。
    // 订阅数据不恢复（接收方配置在用户侧，重新 POST 创建即恢复——表是
    // 结构，订阅行是用户侧配置）。
    if current >= 19 {
        let hooks: Option<String> = sqlx::query("SELECT to_regclass('webhooks')::text")
            .fetch_one(pool)
            .await
            .context("check webhooks presence")?
            .try_get(0)
            .context("check webhooks presence")?;
        if hooks.is_none() {
            tracing::info!(
                "webhooks 表缺失（schema_migrations 已记 v19）：\
                 单事务自愈补建空订阅表，既有订阅不恢复、重新创建即恢复（M64）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate webhooks (v19)")?;
            for stmt in MIGRATE_V19 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate webhooks (v19)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate webhooks (v19)")?;
        }
        // M83 自愈：v20 已记账但 purged_at 列缺失（DBA DROP COLUMN 残态）
        // → 单语句幂等补列（IF NOT EXISTS 空转无害，行数据不动——与 v17
        // TTL 列同族：纯结构自愈）。pg_attribute 探针只驱动日志，重放
        // 语句本身幂等。
        let has_purged: bool = sqlx::query_scalar(
            // M83 快审修复：to_regclass NULL 安全（v15/v18/v19 探针同式）
            // ——表整体缺席的极端残态（DBA DROP）不击穿连接，探针判
            // 无列走自愈、由自愈语句报出指向明确的错。
            "SELECT EXISTS (
               SELECT 1 FROM pg_attribute
               WHERE attrelid = to_regclass('transcripts') AND attname = 'purged_at')",
        )
        .fetch_one(pool)
        .await
        .context("check transcripts.purged_at presence")?;
        if !has_purged {
            tracing::info!(
                "transcripts.purged_at 列缺失（schema_migrations 已记 v20）：\
                 自愈补列，行数据不动（M83）"
            );
            sqlx::query(MIGRATE_V20_COLUMN)
                .execute(pool)
                .await
                .context("self-heal add transcripts.purged_at (v20)")?;
        }
        // M85 自愈：v21 已记账但 expires_at 列缺失（DBA DROP COLUMN 残态）
        // → 单语句幂等补列（与 v20 同族：纯结构自愈，行数据不动）。
        let has_exp: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM pg_attribute
               WHERE attrelid = to_regclass('memories') AND attname = 'expires_at')",
        )
        .fetch_one(pool)
        .await
        .context("check memories.expires_at presence")?;
        if !has_exp {
            tracing::info!(
                "memories.expires_at 列缺失（schema_migrations 已记 v21）：\
                 自愈补列，行数据不动（M85）"
            );
            for stmt in MIGRATE_V21 {
                sqlx::query(stmt)
                    .execute(pool)
                    .await
                    .context("self-heal memories TTL column/index (v21)")?;
            }
        }
        // M86 自愈：v22 已记账但 transcripts.untrusted 列缺失（DBA DROP
        // COLUMN 残态）或 conflicts 表缺失（DROP TABLE 残态）→ 单事务重放
        // v22（列步与建表同批提交——M4-C 先例：分句 autocommit 中断会让
        // 下次 connect 的探针见列在场即跳过、表永不补建；语句本身幂等，
        // 探针只驱动日志）。纯结构自愈，行数据不动（与 v20/v21 列自愈
        // 同族；conflicts 行是 T3 落表后的可再生审计面）。
        let has_untrusted: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM pg_attribute
               WHERE attrelid = to_regclass('transcripts') AND attname = 'untrusted')",
        )
        .fetch_one(pool)
        .await
        .context("check transcripts.untrusted presence")?;
        let conflicts_present: Option<String> =
            sqlx::query("SELECT to_regclass('conflicts')::text")
                .fetch_one(pool)
                .await
                .context("check conflicts presence")?
                .try_get(0)
                .context("check conflicts presence")?;
        if !has_untrusted || conflicts_present.is_none() {
            tracing::info!(
                "transcripts.untrusted 列或 conflicts 表缺失（schema_migrations 已记 v22）：\
                 单事务自愈重放 v22 补齐，行数据不动（M86）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal v22 (transcripts.untrusted + conflicts)")?;
            for stmt in MIGRATE_V22 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal v22 (transcripts.untrusted + conflicts)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal v22 (transcripts.untrusted + conflicts)")?;
        }
        // v23 自愈：scope_meta.note 列缺失（DBA DROP COLUMN 残态）→ 重放
        // M96 自愈：v26 已记账但 trigger_at/fired_at 任一列缺失（DBA DROP
        // COLUMN 残态；列在 idx_memories_due 的键位与 WHERE 里，PG 的 DROP
        // COLUMN 会连带回收该索引）→ 重放 MIGRATE_V26 补列补部分索引
        //（语句本身幂等，探针只驱动日志）。纯结构自愈，行数据不动（与
        // v21 TTL 列自愈同族：触发位随列去、补列恒 NULL = 回普通记忆）。
        let has_trigger: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM pg_attribute
               WHERE attrelid = to_regclass('memories') AND attname = 'trigger_at')",
        )
        .fetch_one(pool)
        .await
        .context("check memories.trigger_at presence")?;
        let has_fired: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM pg_attribute
               WHERE attrelid = to_regclass('memories') AND attname = 'fired_at')",
        )
        .fetch_one(pool)
        .await
        .context("check memories.fired_at presence")?;
        if !has_trigger || !has_fired {
            tracing::info!(
                "memories.trigger_at/fired_at 列缺失（schema_migrations 已记 v26）：\
                 自愈补列补 idx_memories_due，行数据不动（M96）"
            );
            for stmt in MIGRATE_V26 {
                sqlx::query(stmt)
                    .execute(pool)
                    .await
                    .context("self-heal memories prospective columns/index (v26)")?;
            }
        }
    }
    // M91 自愈（M10-TA4 教义，v18/v19 同房式）：`schema_migrations` 已记
    // v23 但 `transcript_vectors` 缺失（DROP 后重启）→ info + 单事务重放
    // v23（表 + 索引同批提交——分句 autocommit 中断会让下次 connect 的
    // 表探针见在场即跳过、索引永搁，M4-C 先例）。段向量不恢复（可重建
    // 缓存，ingest 索引联动重扫回填）；三法随即可用。
    if current >= 23 {
        let tv: Option<String> = sqlx::query("SELECT to_regclass('transcript_vectors')::text")
            .fetch_one(pool)
            .await
            .context("check transcript_vectors presence")?
            .try_get(0)
            .context("check transcript_vectors presence")?;
        if tv.is_none() {
            tracing::info!(
                "transcript_vectors 表缺失（schema_migrations 已记 v23）：\
                 单事务自愈补建空段向量表，既有段向量不恢复、索引联动可\
                 重扫回填（M91）"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate transcript_vectors (v23)")?;
            for stmt in migrate_v23_sqls(dims) {
                sqlx::query(&stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate transcript_vectors (v23)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate transcript_vectors (v23)")?;
        }
    }
    // （M50 user_tokens 的表缺失 / users v15 形态自愈在链后 v16 专段
    // 统一收口——见上方 migrate_v16_stmts 注释，不在此重复。）
    // M16（spec §12.12-5）自愈教义扩展：pg_search 模式 connect 时校验
    // `idx_memories_bm25` 存在（pg_indexes），缺失即 `CREATE INDEX IF NOT
    // EXISTS` 重建——索引为 BM25 通道硬依赖（缺失会使 bm25_search 全部
    // 炸 SQL 错误，静默缺失不可接受）。覆盖「账在索引缺」的三条路径：
    // tantivy 逃生舱记账后中途切 pg_search（v9 已记、DDL 当时跳过）、
    // DBA DROP INDEX 后重启、迁移与自愈间竞态。tantivy 逃生舱不探测。
    if bm25 == Bm25Backend::PgSearch {
        let present: Option<String> =
            sqlx::query("SELECT indexname FROM pg_indexes WHERE indexname = 'idx_memories_bm25'")
                .fetch_optional(pool)
                .await
                .context("check idx_memories_bm25 presence")?
                .map(|r| r.try_get::<String, _>(0))
                .transpose()
                .context("check idx_memories_bm25 presence")?;
        if present.is_none() {
            tracing::info!(
                "idx_memories_bm25 缺失（BM25 通道硬依赖）：自愈重建 pg_search \
                 索引（M16，spec §12.12-5）"
            );
            sqlx::query(MIGRATE_V9)
                .execute(pool)
                .await
                .context("self-heal recreate idx_memories_bm25")?;
        }
        // M91 T2：段索引自愈（idx_memories_bm25 同款三路径覆盖——逃生舱
        // 记账后中途切 pg_search、DBA DROP INDEX 后重启、迁移与自愈间
        // 竞态；缺失会使段内置 BM25 全部炸 SQL 错误，静默缺失不可接受）
        let t_present: Option<String> = sqlx::query(
            "SELECT indexname FROM pg_indexes WHERE indexname = 'idx_transcripts_bm25'",
        )
        .fetch_optional(pool)
        .await
        .context("check idx_transcripts_bm25 presence")?
        .map(|r| r.try_get::<String, _>(0))
        .transpose()
        .context("check idx_transcripts_bm25 presence")?;
        if t_present.is_none() {
            tracing::info!(
                "idx_transcripts_bm25 缺失（段 BM25 通道硬依赖）：自愈重建 \
                 pg_search 段索引（M91 T2）"
            );
            sqlx::query(MIGRATE_V24)
                .execute(pool)
                .await
                .context("self-heal recreate idx_transcripts_bm25")?;
        }
    }
    Ok(())
}

/// `pg_extension.extversion`（如 `0.27.0`）的代际判定：`(major, minor) ≥
/// (want_ma, want_mi)`（patch 位不参与——API 代际按 minor 断裂；`1.0` >
/// `0.25` 按 major 优先成立）。解析失败按不达标处理（版本串不可读 →
/// 无法证明达标，fail-closed——R-M16-6 代际门的判定源）。
fn extversion_at_least(ver: &str, want_ma: u32, want_mi: u32) -> bool {
    let mut parts = ver.split('.');
    match (
        parts.next().and_then(|p| p.parse::<u32>().ok()),
        parts.next().and_then(|p| p.parse::<u32>().ok()),
    ) {
        (Some(ma), Some(mi)) => (ma, mi) >= (want_ma, want_mi),
        _ => false,
    }
}

impl PgStore {
    /// （M56 Task 2，spec §2）`personal:<u>` 判主谓词（T1
    /// [`PgStore::export_user_data`] 与 T2 purge **共用本常量单点**——M4
    /// 修复：消除双份物理拷贝漂移面；与 SQLite 版**逐字对齐**——
    /// `$1::text` 绑 `personal:<username>` 全形，substr 字节序等值不走
    /// ILIKE）。多表复用（memories 子查询/直删、entities、
    /// entity_relations）；[`Self::purge_user_data`] 消费。
    const PERSONAL_PRED: &str = "(scope = $1::text
        OR (substr(scope, 1, length($1::text)) = $1::text
            AND substr(scope, length($1::text) + 1, 1) = ':'))";

    /// users 行 → [`UserRecord`]（M15；列序与各查询一致，RFC3339 TEXT 直读）。
    fn row_to_user(r: &sqlx::postgres::PgRow) -> anyhow::Result<UserRecord> {
        Ok(UserRecord {
            username: r.try_get(0).context("decode user username")?,
            is_admin: r.try_get(1).context("decode user is_admin")?,
            display_name: r.try_get(2).context("decode user display_name")?,
            email: r.try_get(3).context("decode user email")?,
            created_at: r.try_get(4).context("decode user created_at")?,
            disabled_at: r.try_get(5).context("decode user disabled_at")?,
        })
    }

    /// user_tokens 行 → [`TokenRecord`]（M50；列序与 [`PgStore`] 的
    /// list_tokens 一致，RFC3339 TEXT 直读；不含 token_hash——凭证机密
    /// 面不出 DAO）。M54（v17）起含 expires_at（NULL = 永久）。
    fn row_to_token(r: &sqlx::postgres::PgRow) -> anyhow::Result<TokenRecord> {
        Ok(TokenRecord {
            id: r.try_get(0).context("decode token id")?,
            label: r.try_get(1).context("decode token label")?,
            created_at: r.try_get(2).context("decode token created_at")?,
            expires_at: r.try_get(3).context("decode token expires_at")?,
        })
    }

    /// entities 行 → [`Entity`]（M46；列序与 [`PgStore::entities_for`] /
    /// UPSERT RETURNING 对应；created_at TIMESTAMPTZ 原生 `DateTime<Utc>`）。
    fn row_to_entity(r: &sqlx::postgres::PgRow) -> anyhow::Result<Entity> {
        Ok(Entity {
            id: r.try_get(0).context("decode entity id")?,
            name: r.try_get(1).context("decode entity name")?,
            scope: r.try_get(2).context("decode entity scope")?,
            type_: r.try_get(3).context("decode entity type")?,
            created_at: r.try_get(4).context("decode entity created_at")?,
        })
    }

    /// entity_relations 行 → [`Relation`]（M46；列序与
    /// [`PgStore::relations_from_entities`] 对应；created_at TIMESTAMPTZ
    /// 原生 `DateTime<Utc>`）。
    fn row_to_relation(r: &sqlx::postgres::PgRow) -> anyhow::Result<Relation> {
        Ok(Relation {
            src_id: r.try_get(0).context("decode relation src_id")?,
            dst_id: r.try_get(1).context("decode relation dst_id")?,
            predicate: r.try_get(2).context("decode relation predicate")?,
            source_memory_id: r.try_get(3).context("decode relation source_memory_id")?,
            scope: r.try_get(4).context("decode relation scope")?,
            created_at: r.try_get(5).context("decode relation created_at")?,
        })
    }

    /// M23（spec §12.19，R-M23-2）：注入 AGE 同步钩子（open 链
    /// `graph_backend = "age"` 分支——AgeGraph 的 [`EdgeSyncHook`] 实现挂入）。
    /// 此后 replace_edges 的事务内、提交前追加图同步（同一事务提交/回滚）。
    /// 所有 Clone 句柄共享同一槽位。
    pub fn set_edge_sync(&self, hook: Arc<dyn EdgeSyncHook>) {
        *self.edge_sync.write().expect("edge_sync lock poisoned") = Some(hook);
    }
}

#[async_trait::async_trait]
impl StoreBackend for PgStore {
    /// 新增记忆（先校验）：id/时间戳经 RETURNING 以库内归一值返回
    /// （timestamptz 微秒精度 → RFC3339 9 位定长，两后端字符串同形）。
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        m.validate()?;
        let now = Utc::now();
        let row = sqlx::query(&format!(
            "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
             sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, fired_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULL, $12, $13, $14)
             RETURNING {MEMORY_COLS}"
        ))
        .bind(new_ulid())
        .bind(m.type_.as_str())
        .bind(&m.scope)
        .bind(&m.title)
        .bind(&m.body)
        .bind(m.confidence)
        .bind(m.status.as_str())
        .bind(Json(m.tags.clone()))
        .bind(Json(m.sources.clone()))
        .bind(now)
        .bind(now)
        .bind(
            // M85（快审 F4）：入参经 Lingtai::add 单点归一（自产物解析
            // 必成）——防御性 ok() 仅在绕过门面的残态下落 NULL（永续），
            // 不静默换形态；与 sqlite 落库串同形（双后端铁则）。
            m.expires_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        // M96（v26）：trigger_at/fired_at 同款防御性绑定（写入面 wire
        // 恒经门面归一/校验；绕过残态落 NULL = 普通记忆，不静默换形态）
        .bind(
            m.trigger_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(
            m.fired_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .fetch_one(&self.pool)
        .await
        .context("insert memory")?;
        row_to_memory(&row)
    }

    /// 按 id 读取；命中时顺带刷新 last_accessed_at（UPDATE ... RETURNING
    /// 一步原子完成，返回值含刷新后的时间）。
    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let row = sqlx::query(&format!(
            "UPDATE memories SET last_accessed_at = $1 WHERE id = $2 RETURNING {MEMORY_COLS}"
        ))
        .bind(Utc::now())
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("touch and fetch memory")?;
        row.map(|r| row_to_memory(&r)).transpose()
    }

    /// 按 id 原样读取（不触 last_accessed_at——M9-T3 授权探查专用无副作用读；
    /// 与 sqlite 侧 `get_memory_quiet` 等价）。
    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let row = sqlx::query(&format!("SELECT {MEMORY_COLS} FROM memories WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .context("fetch memory (quiet)")?;
        row.map(|r| row_to_memory(&r)).transpose()
    }

    /// （M57 Part B）as-of 历史读（与 sqlite 侧逐语义等价）：快照 at 绑
    /// `DateTime<Utc>` 原生时刻比较——入参 at 已归一（REST 层
    /// normalize_bound 口径），sqlx µs 编码对**严格大于**下界是精确口径
    /// （PG 侧快照 at 恒 µs 对齐：µs 对齐行与 ns 精确比较同判，floor
    /// 绑定不放松界）。`at > $2 ORDER BY version_no LIMIT 1` 直取第一条
    /// 合格快照；无合格快照（或空链）→ 当前行（quiet 同款 SELECT）。
    /// 快照解析复用 [`parse_snapshot_full`]（跨后端逐字一致惯例）。
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        ensure_asof_input(id, at)?;
        let t = chrono::DateTime::parse_from_rfc3339(at)
            .with_context(|| format!("as-of at 参数解析失败：{at}"))?
            .with_timezone(&Utc);
        if let Some(r) = sqlx::query(
            "SELECT snapshot, version_no FROM memory_versions
             WHERE memory_id = $1 AND at > $2 ORDER BY version_no ASC LIMIT 1",
        )
        .bind(id)
        .bind(t)
        .fetch_optional(&self.pool)
        .await
        .context("fetch as-of version snapshot")?
        {
            let snap = r.try_get::<String, _>(0).context("decode as-of snapshot")?;
            let version_no = r.try_get::<i64, _>(1).context("decode as-of version_no")?;
            return parse_snapshot_full(&snap).map(|m| Some((m, Some(version_no))));
        }
        // 全部快照 at <= T（或空链）→ 当前行（quiet：get_memory_quiet 同款）
        let row = sqlx::query(&format!("SELECT {MEMORY_COLS} FROM memories WHERE id = $1"))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .context("fetch memory (as-of current)")?;
        row.map(|r| row_to_memory(&r).map(|m| (m, None)))
            .transpose()
    }

    /// 批量回写 last_accessed_at = now（M5-T1 检索命中路径的异步回写；
    /// 与 sqlite 侧 `IN (...)` 语义等价）。空切片空转；未命中 id 静默。
    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        sqlx::query("UPDATE memories SET last_accessed_at = now() WHERE id = ANY($1)")
            .bind(ids.to_vec())
            .execute(&self.pool)
            .await
            .context("touch accessed")?;
        Ok(())
    }

    /// 整体更新：同一事务内先 [`snapshot_old_version`]，再条件更新
    /// （archived 守卫下沉 WHERE 原子判定，零行受影响 → IllegalTransition，
    /// 事务随早退回滚——被拒写的版本快照一并撤销）。
    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        m.validate()?;
        let now = Utc::now();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for update_memory")?;
        snapshot_old_version(&mut tx, id, actor, reason, now).await?;
        let row = sqlx::query(&format!(
            "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
             confidence = $5, status = $6, tags = $7, sources = $8, modified_at = $9, \
             expires_at = $10, trigger_at = $11, fired_at = $12 \
             WHERE id = $13 AND NOT (status = 'archived' AND $6::text != 'archived') \
             RETURNING {MEMORY_COLS}"
        ))
        .bind(m.type_.as_str())
        .bind(&m.scope)
        .bind(&m.title)
        .bind(&m.body)
        .bind(m.confidence)
        .bind(m.status.as_str())
        .bind(Json(m.tags.clone()))
        .bind(Json(m.sources.clone()))
        .bind(now)
        // M85（快审 F1）：expires_at 随 edit 面可改（入参经 Lingtai 层
        // 归一——自产物解析必成，防御性 ok() 同 insert 口径）。
        .bind(
            m.expires_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        // M96（v26）：trigger_at/fired_at 随 edit 面携带（编辑面改
        // trigger_at / ack 归零的存储层落点；防御性绑定同款口径）
        .bind(
            m.trigger_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(
            m.fired_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc)),
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .context("guarded update memory")?;
        let updated = match row {
            // 行存在性已由 snapshot_old_version 先行判定（缺失 → NotFound），
            // 到这里 0 行命中只可能是守卫拦下
            Some(row) => row_to_memory(&row)?,
            None => {
                return Err(CoreError::IllegalTransition(illegal_archived_msg(
                    id,
                    m.status.as_str(),
                ))
                .into());
            }
        };
        tx.commit().await.context("commit update_memory")?;
        Ok(updated)
    }

    /// 仅改状态：同 [`StoreBackend::update_memory`] 的快照 + archived 守卫
    /// 下沉 WHERE（T-C4）。
    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let now = Utc::now();
        let mut tx = self.pool.begin().await.context("begin tx for set_status")?;
        snapshot_old_version(&mut tx, id, actor, reason, now).await?;
        let row = sqlx::query(&format!(
            "UPDATE memories SET status = $1, modified_at = $2 \
             WHERE id = $3 AND NOT (status = 'archived' AND $1::text != 'archived') \
             RETURNING {MEMORY_COLS}"
        ))
        .bind(status.as_str())
        .bind(now)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .context("guarded set memory status")?;
        let updated = match row {
            Some(row) => row_to_memory(&row)?,
            None => {
                return Err(CoreError::IllegalTransition(illegal_archived_msg(
                    id,
                    status.as_str(),
                ))
                .into());
            }
        };
        tx.commit().await.context("commit set_status")?;
        Ok(updated)
    }

    /// 列表查询：`ORDER BY modified_at DESC, id ASC`（timestamptz 排序），
    /// limit/offset 走 SQL 分页窗口；过滤参数 None 时不参与过滤。
    /// M62（R-M62-4）起 `type_`/`scope` 列表形（IN/OR-of-段，字段内 OR）。
    /// M86 A7：not_type/not_scope NOT 排除下推（语义见 trait 面注记）。
    async fn list_memories(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.list_memories_ranged(
            type_, status, scope, not_type, not_scope, None, None, false, limit, offset,
        )
        .await
    }

    /// 行级可见列表（M10-TA1，与 SQLite 侧同谓词同语义）：可见性谓词
    /// 下推进 WHERE（参数化；`personal:%` 固定字面量——无注入面），
    /// 分页窗口在过滤后行集上取（分页精确，R-M10-1 同裁定）。
    async fn list_memories_visible(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        view: &ScopeView,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.list_memories_ranged(
            type_,
            status,
            scope,
            not_type,
            not_scope,
            Some(view),
            None,
            false,
            limit,
            offset,
        )
        .await
    }

    /// 时间区间列表（M13，trait 面）：既有过滤栈与 created_at 闭区间的
    /// AND 组合下推进 WHERE（TIMESTAMPTZ 绑 `DateTime<Utc>` 原生时刻
    /// 比较——+08:00 与 Z 同一时刻同谓词，归一见 [`TimeRange`]）。
    /// M86 A7：not_type/not_scope NOT 排除同栈下推。
    async fn list_memories_ranged(
        &self,
        type_: Option<&[MemoryType]>,
        status: Option<&MemoryStatus>,
        scope: Option<&[String]>,
        not_type: Option<&[MemoryType]>,
        not_scope: Option<&[String]>,
        view: Option<&ScopeView>,
        range: Option<&TimeRange>,
        exclude_expired: bool,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        self.list_memories_inner(
            type_,
            status,
            scope,
            not_type,
            not_scope,
            view,
            range,
            exclude_expired,
            limit,
            offset,
        )
        .await
    }

    /// 版本链（version_no, actor, reason, at），按 version_no 升序。
    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        let rows = sqlx::query(
            "SELECT version_no, actor, reason, at FROM memory_versions
             WHERE memory_id = $1 ORDER BY version_no ASC",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .context("list versions")?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<i64, _>(0).context("decode version_no")?,
                    r.try_get::<String, _>(1).context("decode actor")?,
                    r.try_get::<Option<String>, _>(2).context("decode reason")?,
                    ts_str(&r.try_get::<DateTime<Utc>, _>(3).context("decode at")?),
                ))
            })
            .collect()
    }

    /// （M85，快审 F5）TTL 门：EXISTS 走 v21 部分索引（O(1)）。
    async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        let v: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM memories WHERE expires_at IS NOT NULL)",
        )
        .fetch_one(&self.pool)
        .await
        .context("check ttl memories presence")?;
        Ok(v)
    }

    // ---- M96（spec 2026-12-01）：prospective memory 四原语（与 SQLite 逐
    //      语义等价，dual_tests 参数化锁定） ----

    /// （M96 T2，spec §四）到期候选批：trait 契约见 sqlite 侧同名注记
    /// （TIMESTAMPTZ 原生时刻比较——now 经 [`crate::backend::parse_due_now`]
    /// 解析绑定；`status = 'active'` 字面量沿 stale_memories 形态；谓词
    /// 走 v25 部分索引 `idx_memories_due`）。
    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        let now = crate::backend::parse_due_now(now)?;
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE trigger_at IS NOT NULL AND fired_at IS NULL AND status = 'active'
               AND trigger_at <= $1
             ORDER BY trigger_at ASC, id ASC LIMIT $2"
        ))
        .bind(now)
        .bind(i64::from(batch))
        .fetch_all(&self.pool)
        .await
        .context("list due triggers")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// （M96 T2，spec §四/§五）fire 单事务：trait 契约见 sqlite 侧同名
    /// 注记（条件 UPDATE `RETURNING body, trigger_at, scope` 一步产出
    /// payload 字段——RETURNING 的 trigger_at 经 ts_str 归一，与 sqlite
    /// 侧 payload 归一化同形）。
    ///
    /// **R-M96-T2b（事件写序锁域）**：事务内 INSERT events 取
    /// [`Self::event_write_lock`] 罩「ULID 生成 → 事务提交」整窗
    /// （[`Self::append_event`] 同锁域）——池上并发 `append_event`
    /// 先提交可把拉取游标推过本事务未提交的 memory.due ULID → 永久
    /// 漏投（R-M64-8「ULID 生成须在序列化域内」机制语义：静态计数器
    /// 只保进程内**生成序**，不保跨连接的**提交序**——事务形态锁须
    /// 延伸到 commit 才闭合）。锁在 begin 前取、commit 后随作用域
    /// 释放；fire 持锁期间 append_event 只等本锁，无反向依赖，无死
    /// 序面。sqlite 侧单连接 Mutex 天然免疫（生成/INSERT/commit 同
    /// 串行域，见 sqlite 侧同名注记）。〔`purge_user_data` 的
    /// tombstone INSERT 仍是锁外同形窗口——M56 遗留，管理面低频
    /// 操作本期未收口，跟进池记档。〕
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = crate::backend::parse_due_now(now)?;
        // R-M96-T2b：锁域须罩「生成 → 提交」整窗（事务中途生成 ULID，
        // 提交在循环后——锁取在 begin 前、commit 后随 guard 释放）
        let _wl = self.event_write_lock.lock().await;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for fire due triggers")?;
        let mut fired = 0u64;
        for id in ids {
            let row = sqlx::query(
                "UPDATE memories SET fired_at = $2
                 WHERE id = $1 AND trigger_at IS NOT NULL AND fired_at IS NULL
                 RETURNING body, trigger_at, scope",
            )
            .bind(id)
            .bind(now)
            .fetch_optional(&mut *tx)
            .await
            .context("fire due trigger")?;
            let Some(row) = row else {
                continue; // 未命中：未知 id / 已触发 / 无 trigger——静默跳过
            };
            let body: String = row.try_get("body").context("decode fired body")?;
            let trigger_at: Option<String> = row
                .try_get::<Option<DateTime<Utc>>, _>("trigger_at")
                .context("decode fired trigger_at")?
                .map(|dt| ts_str(&dt));
            let scope: String = row.try_get("scope").context("decode fired scope")?;
            sqlx::query(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(monotonic_event_ulid())
            .bind(crate::backend::MEMORY_DUE_EVENT_KIND)
            .bind(crate::backend::PROSPECTIVE_ACTOR)
            .bind(Json(serde_json::json!({
                "memory_id": id,
                "body": body,
                "trigger_at": trigger_at,
                "scope": scope,
            })))
            .bind(Utc::now())
            .execute(&mut *tx)
            .await
            .context("insert memory.due event")?;
            fired += 1;
        }
        tx.commit().await.context("commit fire due triggers")?;
        Ok(fired)
    }

    /// （M96 T2，spec §六）ack 消费确认：trait 契约见 sqlite 侧同名注记
    /// （条件 UPDATE 行计数判命中；modified_at 刷新；不进版本链；事件
    /// actor = 入参——R-M96-T4b 消费确认记调用者身份）。事件写序锁同
    /// fire（R-M96-T2b：「生成 → 提交」整窗入
    /// [`Self::event_write_lock`] 域——ack 也是事务内 INSERT events
    /// 的路径，漏投窗口同形）。
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        // R-M96-T2b：锁取在 begin 前、commit 后随 guard 释放（同 fire）
        let _wl = self.event_write_lock.lock().await;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for ack trigger")?;
        let n = sqlx::query(
            "UPDATE memories SET trigger_at = NULL, fired_at = NULL, modified_at = $2
             WHERE id = $1 AND trigger_at IS NOT NULL",
        )
        .bind(id)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("ack trigger")?
        .rows_affected();
        if n > 0 {
            sqlx::query(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(monotonic_event_ulid())
            .bind(crate::backend::MEMORY_ACK_EVENT_KIND)
            .bind(actor)
            .bind(Json(serde_json::json!({ "memory_id": id })))
            .bind(Utc::now())
            .execute(&mut *tx)
            .await
            .context("insert memory.ack event")?;
        }
        tx.commit().await.context("commit ack trigger")?;
        Ok(n)
    }

    /// （M96 T2，spec §七）stats 两键：trait 契约见 sqlite 侧同名注记
    /// （单语句两标量子查询；cutoff = now − 24h 原生 TIMESTAMPTZ 比较）。
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        let now = crate::backend::parse_due_now(now)?;
        let cutoff = now - chrono::Duration::hours(24);
        let row = sqlx::query(
            "SELECT
               (SELECT COUNT(*) FROM memories WHERE trigger_at IS NOT NULL AND fired_at IS NULL),
               (SELECT COUNT(*) FROM memories WHERE fired_at IS NOT NULL AND fired_at > $1
                  AND trigger_at IS NOT NULL)",
        )
        .bind(cutoff)
        .fetch_one(&self.pool)
        .await
        .context("prospective stats")?;
        let pending: i64 = row.try_get(0).context("decode prospective pending")?;
        let fired: i64 = row.try_get(1).context("decode prospective fired_24h")?;
        Ok((
            u64::try_from(pending).context("pending 计数溢出")?,
            u64::try_from(fired).context("fired_24h 计数溢出")?,
        ))
    }

    /// （M96 T7，spec §六）到期目录批（消费面）：trait 契约见 sqlite 侧
    /// 同名注记（TIMESTAMPTZ 原生时刻比较——cutoff 绑 `DateTime<Utc>`；
    /// scope 段精确等值 / 前缀段 `substr(scope, 1, $w::int) = $p::text`
    /// 字符窗等值，与 [`PgStore::list_memories_inner`] 的段语法同口径；
    /// 绑定序 = 占位编号序——cutoff → scope 段 → limit）。
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let now = crate::backend::parse_due_now(now)?;
        // 饱和钳（T7 fix1 F-2）：PG TIMESTAMPTZ 下界 4713 BC 是最紧域
        //（窗口 >~2.1e11 秒 cutoff 越 encode 域 → Err）；chrono
        // Duration::seconds >9.22e15 panic 居后——钳 1e11（共用常量单源）
        let window = i64::try_from(window_secs).unwrap_or(crate::backend::MAX_DUE_WINDOW_SECS);
        let window = window.min(crate::backend::MAX_DUE_WINDOW_SECS);
        let cutoff = now - chrono::Duration::seconds(window);
        let sel = match scope {
            Some(s) => Some(crate::backend::ScopeSel::parse(s)?),
            None => None,
        };
        let mut sql = format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE fired_at IS NOT NULL AND trigger_at IS NOT NULL AND fired_at > $1::timestamptz"
        );
        // scope 段子句（占位编号随段形态递增；绑定值按编号序收集）
        let mut n = 1usize;
        let mut scope_exact: Option<String> = None;
        let mut scope_prefix: Option<(i64, String)> = None;
        match &sel {
            Some(crate::backend::ScopeSel::Exact(e)) => {
                n += 1;
                sql.push_str(&format!(" AND scope = ${n}::text"));
                scope_exact = Some(e.clone());
            }
            Some(crate::backend::ScopeSel::Prefix(pfx)) => {
                let w = n + 1;
                n += 2;
                sql.push_str(&format!(" AND substr(scope, 1, ${w}::int) = ${n}::text"));
                scope_prefix = Some((
                    crate::backend::ScopeSel::prefix_window_chars(pfx),
                    pfx.clone(),
                ));
            }
            None => {}
        }
        n += 1;
        sql.push_str(&format!(" ORDER BY fired_at ASC, id ASC LIMIT ${n}"));
        let mut q = sqlx::query(&sql).bind(cutoff);
        if let Some(e) = scope_exact {
            q = q.bind(e);
        }
        if let Some((w, pfx)) = scope_prefix {
            q = q.bind(w).bind(pfx);
        }
        let rows = q
            .bind(i64::from(limit))
            .fetch_all(&self.pool)
            .await
            .context("list fired triggers")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// 回滚到指定版本：先读目标快照（缺失 → NotFound），再快照当前行，
    /// 最后用快照整体覆盖（含 status 与 created_at，时间戳解析回写）。
    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
    ) -> anyhow::Result<Memory> {
        let now = Utc::now();
        let mut tx = self.pool.begin().await.context("begin tx for rollback")?;
        let snap = sqlx::query(
            "SELECT snapshot FROM memory_versions WHERE memory_id = $1 AND version_no = $2",
        )
        .bind(id)
        .bind(version_no)
        .fetch_optional(&mut *tx)
        .await
        .context("fetch version snapshot")?
        .map(|r| r.try_get::<String, _>(0))
        .transpose()
        .context("decode version snapshot")?;
        let snap =
            snap.ok_or_else(|| CoreError::NotFound(format!("memory {id} version {version_no}")))?;
        snapshot_old_version(
            &mut tx,
            id,
            actor,
            &format!("rollback to version {version_no}"),
            now,
        )
        .await?;
        let s: SnapshotRow = serde_json::from_str(&snap)
            .with_context(|| format!("parse version snapshot of memory {id} v{version_no}"))?;
        let created_at = DateTime::parse_from_rfc3339(&s.created_at)
            .with_context(|| format!("parse created_at of memory {id} v{version_no} snapshot"))?
            .with_timezone(&Utc);
        let row = sqlx::query(&format!(
            "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
             confidence = $5, status = $6, tags = $7, sources = $8, created_at = $9, \
             modified_at = $10 WHERE id = $11 RETURNING {MEMORY_COLS}"
        ))
        .bind(MemoryType::from_str(&s.r#type)?.as_str())
        .bind(&s.scope)
        .bind(&s.title)
        .bind(&s.body)
        .bind(s.confidence)
        .bind(MemoryStatus::from_str(&s.status)?.as_str())
        .bind(Json(s.tags))
        .bind(Json(s.sources))
        .bind(created_at)
        .bind(now)
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("rollback overwrite memory")?;
        let updated = row_to_memory(&row)?;
        tx.commit().await.context("commit rollback")?;
        Ok(updated)
    }

    /// （M51 R-M51-1）edit 提案——SQLite 版逐步等价：单事务校验链（读目标
    /// → active / 非提案行 → 合并 patch → validate → 单开提案 jsonb 精确
    /// 双前缀检查 → INSERT pending 提案行）。
    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        if patch.is_empty() {
            return Err(CoreError::Invalid(
                "proposal must change at least one of title/body/tags/confidence".into(),
            )
            .into());
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for propose_memory_edit")?;
        // 目标行首读带 FOR UPDATE：并发双提案在目标行上串行化（R-M51-5）
        let target = fetch_memory_tx_for_update(&mut tx, target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        if target.status != MemoryStatus::Active {
            return Err(CoreError::IllegalTransition(format!(
                "proposals target active memories, got {} (memory {target_id})",
                target.status.as_str()
            ))
            .into());
        }
        if is_proposal_memory(&target.sources) {
            return Err(CoreError::Invalid(format!(
                "cannot propose on a proposal row (memory {target_id})"
            ))
            .into());
        }
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        let open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
             WHERE je.val IN ($1, $2)))",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
        .fetch_one(&mut *tx)
        .await
        .context("check open proposal")?;
        if open {
            return Err(CoreError::Invalid(format!(
                "an open proposal already exists for memory {target_id}"
            ))
            .into());
        }
        let proposal = NewMemory {
            type_: target.type_.clone(),
            scope: target.scope.clone(),
            title: patch.title.clone().or_else(|| target.title.clone()),
            body: patch.body.clone().unwrap_or_else(|| target.body.clone()),
            confidence: patch.confidence.unwrap_or(target.confidence),
            status: MemoryStatus::Pending,
            tags: patch.tags.clone().unwrap_or_else(|| target.tags.clone()),
            sources: vec![edit_ptr],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        proposal.validate()?;
        let row = insert_memory_tx(&mut tx, &proposal).await?;
        tx.commit().await.context("commit propose_memory_edit")?;
        Ok(row)
    }

    /// （M51 R-M51-5）deprecate 提案——同 propose_memory_edit 的校验/互斥
    /// 链，type=feedback、title 合成、body=reason、
    /// sources=[lt:deprecate:<target>]。
    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for propose_memory_deprecation")?;
        // 目标行首读带 FOR UPDATE：并发双提案在目标行上串行化（R-M51-5）
        let target = fetch_memory_tx_for_update(&mut tx, target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        if target.status != MemoryStatus::Active {
            return Err(CoreError::IllegalTransition(format!(
                "proposals target active memories, got {} (memory {target_id})",
                target.status.as_str()
            ))
            .into());
        }
        if is_proposal_memory(&target.sources) {
            return Err(CoreError::Invalid(format!(
                "cannot propose on a proposal row (memory {target_id})"
            ))
            .into());
        }
        let dep_ptr = format!("{DEPRECATE_PROPOSAL_POINTER_PREFIX}{target_id}");
        let edit_ptr = format!("{EDIT_PROPOSAL_POINTER_PREFIX}{target_id}");
        let open: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val) \
             WHERE je.val IN ($1, $2)))",
        )
        .bind(&edit_ptr)
        .bind(&dep_ptr)
        .fetch_one(&mut *tx)
        .await
        .context("check open proposal")?;
        if open {
            return Err(CoreError::Invalid(format!(
                "an open proposal already exists for memory {target_id}"
            ))
            .into());
        }
        let label = target.title.as_deref().unwrap_or(target_id);
        let proposal = NewMemory {
            type_: MemoryType::Feedback,
            scope: target.scope.clone(),
            title: Some(format!("deprecation proposal: {label}")),
            body: reason.to_string(),
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: vec![],
            sources: vec![dep_ptr],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        proposal.validate()?;
        let row = insert_memory_tx(&mut tx, &proposal).await?;
        tx.commit()
            .await
            .context("commit propose_memory_deprecation")?;
        Ok(row)
    }

    /// （M51 R-M51-3/R-M51-4）批准 apply——SQLite 版逐步等价：单事务（提案
    /// pending 校验 → 指针解析 kind/target → 目标 archived 守卫 → edit：
    /// 快照 + 整体改写（sources 保目标自带，status 保持目标现状）/
    /// deprecate：快照 + 置 conflict → 提案行快照 + 归档（reason =
    /// "proposal applied"）→ 提交前统一重取目标行返回）。
    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let now = Utc::now();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for apply_memory_proposal")?;
        let proposal = fetch_memory_tx(&mut tx, proposal_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {proposal_id}")))?;
        if proposal.status != MemoryStatus::Pending {
            return Err(CoreError::IllegalTransition(format!(
                "proposal {proposal_id} is not pending (got {})",
                proposal.status.as_str()
            ))
            .into());
        }
        let (kind, target_id) = proposal_kind_of(&proposal.sources).ok_or_else(|| {
            anyhow::Error::new(CoreError::IllegalTransition(format!(
                "memory {proposal_id} carries no proposal pointer"
            )))
        })?;
        let target = fetch_memory_tx(&mut tx, &target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        // 目标 archived 守卫：提案批准只作用于未归档目标（归档行的唯一
        // 复活正门是 rollback_memory）；两分支 UPDATE 的 WHERE 守卫（T-C4
        // 形态）作纵深防御。
        if target.status == MemoryStatus::Archived {
            return Err(CoreError::IllegalTransition(format!(
                "proposals apply to active memories, got {} (memory {target_id})",
                target.status.as_str()
            ))
            .into());
        }
        match kind {
            ProposalKind::Edit => {
                // 先快照旧行再整体改写（版本链账目完整）；sources 保目标
                // 自带（不带提案指针），status 保持目标现状。
                snapshot_old_version(&mut tx, &target_id, actor, reason, now).await?;
                let n = sqlx::query(
                    "UPDATE memories SET type = $1, scope = $2, title = $3, body = $4, \
                     confidence = $5, status = $6, tags = $7, sources = $8, modified_at = $9 \
                     WHERE id = $10 AND NOT (status = 'archived' AND $6::text != 'archived')",
                )
                .bind(proposal.type_.as_str())
                .bind(&target.scope)
                .bind(&proposal.title)
                .bind(&proposal.body)
                .bind(proposal.confidence)
                .bind(target.status.as_str())
                .bind(Json(proposal.tags.clone()))
                .bind(Json(target.sources.clone()))
                .bind(now)
                .bind(&target_id)
                .execute(&mut *tx)
                .await
                .context("guarded apply edit")?
                .rows_affected();
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id,
                        target.status.as_str(),
                    ))
                    .into());
                }
            }
            ProposalKind::Deprecate => {
                snapshot_old_version(&mut tx, &target_id, actor, reason, now).await?;
                let n = sqlx::query(
                    "UPDATE memories SET status = 'conflict', modified_at = $1 \
                     WHERE id = $2 AND status != 'archived'",
                )
                .bind(now)
                .bind(&target_id)
                .execute(&mut *tx)
                .await
                .context("guarded apply deprecate")?
                .rows_affected();
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id, "conflict",
                    ))
                    .into());
                }
            }
        }
        // 提案行归档：先快照后改（版本链账目完整）。归档守卫判负 = 提案
        // 行已被并发事务应用归档（池化连接下 pending 前置校验与本次写之间
        // 的 TOCTOU）→ 与重放同口径拒绝。
        snapshot_old_version(&mut tx, proposal_id, actor, "proposal applied", now).await?;
        let n = sqlx::query(
            "UPDATE memories SET status = 'archived', modified_at = $1 \
             WHERE id = $2 AND status != 'archived'",
        )
        .bind(now)
        .bind(proposal_id)
        .execute(&mut *tx)
        .await
        .context("archive proposal row")?
        .rows_affected();
        if n == 0 {
            return Err(CoreError::IllegalTransition(format!(
                "proposal {proposal_id} is not pending (got archived)"
            ))
            .into());
        }
        let final_target = fetch_memory_tx(&mut tx, &target_id)
            .await?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        tx.commit().await.context("commit apply_memory_proposal")?;
        Ok(final_target)
    }

    /// 按 `(owner, machine, session_id)` 先删后插（同一事务，M18 起 upsert
    /// 键含 owner——owner 随 [`NewTranscript`] 携带，未鉴权 / 单 token 部署
    /// 恒 `"default"`）：同 owner 同会话只留最新一行，每次生成新 ULID。
    /// M14（spec §12.10-1）起为 [`Self::upsert_transcript_tristate`]
    /// 弃置 `replaced` 的薄壳。
    async fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
        Ok(self.upsert_transcript_tristate(t).await?.record)
    }

    /// （M14，spec §12.10-1）三态形态的 upsert：同事务内先取同
    /// (owner, machine, session_id) 旧行，再照旧 DELETE+INSERT，返回旧记录
    /// 与 [`ReplaceKind::classify`] 纯字节判定（无旧行 → `replaced = None`）。
    /// 写路径与既有 [`Self::upsert_transcript`] 逐字一致。
    async fn upsert_transcript_tristate(
        &self,
        t: &NewTranscript,
    ) -> anyhow::Result<TranscriptUpsert> {
        self.upsert_transcript_tristate_timed(t, None).await
    }

    /// （M35，devpipeline Task 2）时间保真形态：`at = Some(RFC3339)` →
    /// 事件时间落库（timestamptz 列，normalize 到 UTC）；`None` → 墙钟
    /// （既有行为零漂移）。at 非法 → 报错拒绝（fail-closed，不静默墙钟）。
    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        let at_dt = match at {
            Some(s) => chrono::DateTime::parse_from_rfc3339(s)
                .map_err(|e| anyhow::anyhow!("invalid transcript at {s:?}: {e}"))?
                .with_timezone(&Utc),
            None => Utc::now(),
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for upsert_transcript_tristate")?;
        let old = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id = $3",
        )
        .bind(&t.owner)
        .bind(&t.machine)
        .bind(&t.session_id)
        .fetch_optional(&mut *tx)
        .await
        .context("fetch replaced transcript")?
        .map(|r| row_to_transcript(&r))
        .transpose()?;
        sqlx::query(
            "DELETE FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id = $3",
        )
        .bind(&t.owner)
        .bind(&t.machine)
        .bind(&t.session_id)
        .execute(&mut *tx)
        .await
        .context("dedup transcripts by session")?;
        let row = sqlx::query(
            "INSERT INTO transcripts \
             (id, machine, project, session_id, agent, content, at, owner, untrusted)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             RETURNING id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted",
        )
        .bind(new_ulid())
        .bind(&t.machine)
        .bind(&t.project)
        .bind(&t.session_id)
        .bind(&t.agent)
        .bind(&t.content)
        .bind(at_dt)
        .bind(&t.owner)
        .bind(t.untrusted)
        .fetch_one(&mut *tx)
        .await
        .context("insert transcript")?;
        let rec = row_to_transcript(&row)?;
        tx.commit().await.context("commit upsert_transcript")?;
        let replaced = old.map(|o| {
            let kind = ReplaceKind::classify(&o.content, &t.content);
            (o, kind)
        });
        Ok(TranscriptUpsert {
            record: rec,
            replaced,
        })
    }

    /// 按 id 读取转录记录。
    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        let row = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("fetch transcript")?;
        row.map(|r| row_to_transcript(&r)).transpose()
    }

    /// （M91 T3）by ids 批量取段行：`= ANY($1)` 集合成员判定（语义同
    /// 动态 IN，单占位无拼接面），按 id 升序确定性返回；不在场 id 静默
    /// 缺席；空集不触库。**单行 decode 容错**（控制器裁定）：行转换
    /// Err（含 T1 占位段行 machine/session_id NULL——`row_to_transcript`
    /// 的非 Option 读面）warn + 跳过该行不炸检索；查询级失败原样上抛
    /// （与 sqlite 侧逐语义等价）。
    async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id = ANY($1) ORDER BY id ASC",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await
        .context("get transcripts by ids")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            match row_to_transcript(r) {
                Ok(t) => out.push(t),
                Err(e) => tracing::warn!(
                    error = %e,
                    "transcript row decode failed; skipped (M91 占位/坏行容错)"
                ),
            }
        }
        Ok(out)
    }

    /// （M91 T5，spec 2026-11-29 §1.2）段邻查：trait
    /// [`StoreBackend::transcript_neighbors`] 的 PG 实现——owner+
    /// machine 等值下推（主段身份锚定，fix-1 R-M91-10）+ 前缀收窄
    /// （LIKE + [`escape_like`] 按字面；PG LIKE 大小写敏感较 sqlite
    /// 更紧，key 精确等值在 Rust 侧收口后两后端结果集等价）→ w 闭窗
    /// 判定与数值升序同在 Rust 侧（两后端共用同一过滤/排序事实源）。
    /// tombstone 行缺席；单行 decode 容错 warn 跳过
    /// （[`PgStore::get_transcripts_by_ids`] 裁定同款）。
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let Some((key, w)) = crate::backend::parse_segment_session_id(seg_session_id) else {
            return Ok(Vec::new());
        };
        if adjacent == 0 {
            return Ok(Vec::new());
        }
        let pattern = format!("{}-w%", escape_like(key));
        let rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id LIKE $3 ESCAPE '\\'
               AND purged_at IS NULL",
        )
        .bind(owner.to_string())
        .bind(machine.to_string())
        .bind(pattern)
        .fetch_all(&self.pool)
        .await
        .context("list transcript segment neighbors")?;
        // w 闭窗 [w-adj, w+adj]（饱和防极端配置溢出）≠ 自身，按 w 数值升序
        let lo = w.saturating_sub(adjacent as u64);
        let hi = w.saturating_add(adjacent as u64);
        let mut picked: Vec<(u64, TranscriptRecord)> = Vec::new();
        for r in &rows {
            match row_to_transcript(r) {
                Ok(rec) => {
                    if let Some((k2, w2)) =
                        crate::backend::parse_segment_session_id(&rec.session_id)
                    {
                        if k2 == key && w2 != w && w2 >= lo && w2 <= hi {
                            picked.push((w2, rec));
                        }
                    }
                }
                Err(e) => tracing::warn!(
                    error = %e,
                    "transcript row decode failed; skipped (M91 邻查容错)"
                ),
            }
        }
        picked.sort_by_key(|(w2, _)| *w2);
        Ok(picked.into_iter().map(|(_, r)| r).collect())
    }

    /// （M14，R-M14-7；M18 起 owner 范围）按 `(owner, machine, session_id)`
    /// 取该 owner 会话最新行（owner 范围唯一索引保证至多一行；见 trait
    /// 方法文档）。
    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        let row = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1 AND machine = $2 AND session_id = $3",
        )
        .bind(owner)
        .bind(machine)
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .context("fetch latest transcript for session")?;
        row.map(|r| row_to_transcript(&r)).transpose()
    }

    /// 水位之后未处理的转录，按 id 升序、至多 `limit` 条。
    /// **M18（R-M18-3）：全局扫描跨 owner**——owner 过滤在 dream 侧。
    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        // M86 Minor-1：untrusted 谓词按调用面分流（encode false / 导出 true）
        let untrusted_pred = if include_untrusted {
            ""
        } else {
            " AND NOT untrusted"
        };
        let rows = sqlx::query(&format!(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE ($1::text IS NULL OR id > $1::text) AND purged_at IS NULL{untrusted_pred}
             ORDER BY id ASC LIMIT $2",
        ))
        .bind(after_id.map(str::to_string))
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("list unprocessed transcripts")?;
        rows.iter().map(row_to_transcript).collect()
    }

    /// （M18，R-M18-3）DISTINCT owner + 字典序升序（trait 文档：确定性
    /// 排序，dream 编码级逐 owner 扫描的驱动面）。
    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query("SELECT DISTINCT owner FROM transcripts ORDER BY owner ASC")
            .fetch_all(&self.pool)
            .await
            .context("list transcript owners")?;
        rows.iter()
            .map(|r| r.try_get("owner").context("decode transcripts.owner"))
            .collect()
    }

    /// （M83，spec 2026-11-28 R-M83-2..5）trait
    /// [`StoreBackend::purge_expired_transcripts`] 的 PG 实现：单语句
    /// UPDATE-IN-SELECT（候选谓词与 SQLite `RETENTION_CANDIDATES` 同语义
    /// ——两档豁免内嵌：dream 水位 `enc:o:<owner>` COALESCE 空串即全豁
    /// 免；active 记忆 sources 的 `lt:t:` 行 id 指针，sources 是 JSONB
    /// 须经 `jsonb_array_elements_text` 元素级匹配——LIKE 直打列上无
    /// `jsonb ~~ text` 操作符）。cutoff/now 绑 TIMESTAMPTZ（列型）；
    /// 受影响行数 = 返回值（幂等重跑恒 0）。M91 T6 起为
    /// [`PgStore::purge_expired_transcripts_ids`] 的 len 薄壳
    /// （`RETURNING t.id` 单语句原子产出——行数语义逐字节不变）。
    async fn purge_expired_transcripts(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        let n = self
            .purge_expired_transcripts_ids(retention_days, batch, now_rfc3339)
            .await?
            .len();
        Ok(n as u64)
    }

    /// （M91 T6）trait [`StoreBackend::purge_expired_transcripts_ids`]
    /// 的 PG 实现：同候选谓词的单语句 `UPDATE ... RETURNING t.id`（保留
    /// 清理联动按返回 id 集同步清段向量/段索引文档——PG 段向量 FK
    /// CASCADE 在物理删时自愈，本形态服务 tombstone 化路径）。返回顺序
    /// 不保证，消费方按集语义使用；幂等重跑恒空集。
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let cutoff_dt = chrono::DateTime::parse_from_rfc3339(&cutoff)
            .context("parse cutoff (M83)")?
            .with_timezone(&Utc);
        let now_dt = chrono::DateTime::parse_from_rfc3339(now_rfc3339)
            .context("parse now (M83)")?
            .with_timezone(&Utc);
        let rows = sqlx::query(&format!(
            "UPDATE transcripts SET content = '', purged_at = $2
             WHERE id IN (
               SELECT t.id FROM transcripts t
               WHERE {RETENTION_CANDIDATES_WHERE}
               ORDER BY t.at ASC, t.id ASC LIMIT $3
             )
             RETURNING id",
        ))
        .bind(cutoff_dt)
        .bind(now_dt)
        .bind(i64::from(batch))
        .fetch_all(&self.pool)
        .await
        .context("purge expired transcripts returning ids (M91)")?;
        rows.iter()
            .map(|r| r.try_get("id").context("decode purged transcript id"))
            .collect()
    }

    /// （M83，R-M83-8）首轮存量预警计数：同候选谓词 COUNT（无 LIMIT）。
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let cutoff_dt = chrono::DateTime::parse_from_rfc3339(&cutoff)
            .context("parse cutoff (M83)")?
            .with_timezone(&Utc);
        let n: i64 = sqlx::query_scalar(&format!(
            "SELECT count(*) FROM (
               SELECT t.id FROM transcripts t
               WHERE {RETENTION_CANDIDATES_WHERE}
             ) sub",
        ))
        .bind(cutoff_dt)
        .fetch_one(&self.pool)
        .await
        .context("count expired transcripts (M83)")?;
        u64::try_from(n).context("count 溢出")
    }

    /// （M93 T10，R-M93-5）trait
    /// [`StoreBackend::tombstone_transcript_sessions`] 的 PG 实现：与
    /// SQLite 版逐键 UPDATE 同语义（`purged_at IS NULL` 幂等门）；`now`
    /// /`purged_at` 绑 TIMESTAMPTZ（列型，同 M83 purge 面）。
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        if session_ids.is_empty() {
            return Ok(0);
        }
        let now_dt = chrono::DateTime::parse_from_rfc3339(now_rfc3339)
            .context("parse now (M93 T10)")?
            .with_timezone(&Utc);
        let mut n = 0u64;
        for sid in session_ids {
            n += sqlx::query(
                "UPDATE transcripts SET content = '', purged_at = $4
                 WHERE owner = $1 AND machine = $2 AND session_id = $3
                   AND purged_at IS NULL",
            )
            .bind(owner)
            .bind(machine)
            .bind(sid)
            .bind(now_dt)
            .execute(&self.pool)
            .await
            .context("tombstone transcript sessions (M93 T10)")?
            .rows_affected();
        }
        Ok(n)
    }

    /// （M56，spec §1）per-user 导出投影（trait 文档同语义）：memories =
    /// `personal:<username>` **全 status**；transcripts = owner 等值。判主
    /// 谓词与 SQLite 版**逐字对齐**（M48 personal 通道同式 substr 等值
    /// ——根前缀等值 + 后随分隔符 `:` 单字符，`personal:u1` 不误收
    /// `personal:u11`；不走 ILIKE——substr 等值逐字节精确，两后端谓词
    /// 文本同构，`length`/`substr` 均按字符与 SQLite 同口径）。排序同
    /// 既有列表确定性序；`at` 读回经 [`ts_str`] 归一成与 SQLite 同形的
    /// RFC3339 定长串（[`row_to_transcript`] 既有口径）。
    async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        let personal = format!("personal:{username}");
        // 判主谓词走 [`Self::PERSONAL_PRED`] 单点（M4 修复：purge 侧同常量
        // ——消除双份物理拷贝的漂移面）
        let memory_rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE {}
             ORDER BY modified_at DESC, id ASC",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .fetch_all(&self.pool)
        .await
        .context("export user memories")?;
        let memories = memory_rows
            .iter()
            .map(row_to_memory)
            .collect::<anyhow::Result<Vec<_>>>()?;
        let transcript_rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = $1::text
             ORDER BY at DESC, id ASC",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .context("export user transcripts")?;
        let transcripts = transcript_rows
            .iter()
            .map(row_to_transcript)
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(ExportBundle {
            memories,
            transcripts,
        })
    }

    /// （M56 Task 2，spec §2）per-user 分层抹除（trait 文档同语义）：
    /// 单事务（[`PgStore::delete_user_cascade`] 先例）依 FK 序物理删
    /// personal 子树（memory_versions → memory_vectors → memory_edges →
    /// memories → 图谱两表）+ `Full` 档 transcripts/handoffs + events/
    /// 幸存版本链匿名化 + tombstone。要点：
    ///
    /// - 子表 `IN (SELECT …)` 子查询形态（PG 无占位数上限）；
    ///   memory_vectors 是普通表（FK REFERENCES memories——NO ACTION，
    ///   向量行先删否则 memories 删除被拒）。
    /// - events 匿名化 UPDATE 单语句 CASE 形态：WHERE 两析取支（actor
    ///   等值 / 白名单 kind + payload.username 等值）各自保证至少一列
    ///   实际改值，rows_affected = **实际改写行数**——幂等重跑两支零
    ///   命中、计数恒 0（WHERE 刻意不含「actor 已是 purged 形态」支，
    ///   含之会把已改写行再计一遍）。payload 是 JSONB（恒合法 JSON），
    ///   `jsonb_typeof = 'object'` 守卫非对象行（数组/标量 `->>` 得
    ///   NULL 不命中，实测无错路径）；改写用 `jsonb_set`（只动
    ///   username 键，其余键原样）。
    /// - tombstone 同事务末落（[`EVENT_USER_PURGED`]），payload 十一键
    ///   counts 与返回值同源。
    /// - 缓存/游标族随 owner 清（终审小修 I-1/M-1，**两档均清**、行数不
    ///   计入 counts——tombstone 十一键保持 spec 冻结形态）：gen_cache 的
    ///   `l0:o=<u>:` 前缀族（L0 摘要 = LLM 派生个人内容）+ dream_state
    ///   per-owner 键（`enc:o:<u>` 精确 ∪ `:t:` 会话子键前缀 / `pf:o:<u>`
    ///   / `lk:o:<u>` / `ent:o:<u>` 精确）；非 per-owner 族与 pre-M18
    ///   遗留键不清（步内注释全列）。
    async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        let human_actor = format!("human:{username}");
        let purged = purged_actor(username);
        let personal = format!("personal:{username}");
        let kinds: Vec<String> = PURGE_PAYLOAD_KINDS.iter().map(|s| s.to_string()).collect();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for purge user data")?;
        // ① memory_versions（FK 子行先行——NO ACTION 外键下先删 memories
        //    会被拒；version 行随记忆集整链清）
        let versions = sqlx::query(&format!(
            "DELETE FROM memory_versions WHERE memory_id IN (
               SELECT id FROM memories WHERE {})",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .execute(&mut *tx)
        .await
        .context("purge: delete memory_versions")?
        .rows_affected();
        // ② 向量（普通表——IN 子查询即可；FK 要求先于 memories）
        let vectors = sqlx::query(&format!(
            "DELETE FROM memory_vectors WHERE memory_id IN (
               SELECT id FROM memories WHERE {})",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .execute(&mut *tx)
        .await
        .context("purge: delete memory_vectors")?
        .rows_affected();
        // ③ 边：触达个人记忆集即删（delete_edges_touching 的集形式）
        let edges = sqlx::query(&format!(
            "DELETE FROM memory_edges WHERE src_id IN (
               SELECT id FROM memories WHERE {})
               OR dst_id IN (
               SELECT id FROM memories WHERE {})",
            Self::PERSONAL_PRED,
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .execute(&mut *tx)
        .await
        .context("purge: delete touching edges")?
        .rows_affected();
        // ④ memories（判主直删——全 status 无过滤）
        let memories = sqlx::query(&format!(
            "DELETE FROM memories WHERE {}",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .execute(&mut *tx)
        .await
        .context("purge: delete memories")?
        .rows_affected();
        // ⑤ 图谱：别名→关系→实体（引用方先行：entity_aliases 对
        //    entities(id) 有 FK 无 CASCADE——不清别名会卡死 entities 的
        //    DELETE 使整个抹除事务失败，M89 快审 F1 根因修复）；判主同
        //    谓词（子树同删），共享 scope 不动（R-M56-5）
        let entity_aliases = sqlx::query(&format!(
            "DELETE FROM entity_aliases WHERE {}",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .execute(&mut *tx)
        .await
        .context("purge: delete entity_aliases")?
        .rows_affected();
        let entity_relations = sqlx::query(&format!(
            "DELETE FROM entity_relations WHERE {}",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .execute(&mut *tx)
        .await
        .context("purge: delete entity_relations")?
        .rows_affected();
        let entities = sqlx::query(&format!(
            "DELETE FROM entities WHERE {}",
            Self::PERSONAL_PRED
        ))
        .bind(&personal)
        .execute(&mut *tx)
        .await
        .context("purge: delete entities")?
        .rows_affected();
        // ⑥ Full 档增量：transcripts（owner 等值）+ handoffs（from/to
        //    双向归属全清）；Memories 档两表不动（R-M56-3）。
        //    R-M56-10：先置空幸存交接单对被抹除父单的引用（parent 是
        //    审计元数据，置空属悬空容忍家族——他人交接单不受 purge 牵连
        //    被 FK 卡死）；IN 子查询同事务取集；置空不计入 handoffs
        //    计数（只计 DELETE 行数）。
        let (transcripts, handoffs) = match scope {
            PurgeScope::Memories => (0u64, 0u64),
            PurgeScope::Full => {
                let t = sqlx::query("DELETE FROM transcripts WHERE owner = $1::text")
                    .bind(username)
                    .execute(&mut *tx)
                    .await
                    .context("purge: delete transcripts (full)")?
                    .rows_affected();
                sqlx::query(
                    "UPDATE handoffs SET parent_handoff_id = NULL
                     WHERE parent_handoff_id IN (
                       SELECT id FROM handoffs WHERE from_user = $1::text OR to_user = $1::text)",
                )
                .bind(username)
                .execute(&mut *tx)
                .await
                .context("purge: clear dangling parent handoff refs (R-M56-10)")?;
                let h = sqlx::query(
                    "DELETE FROM handoffs WHERE from_user = $1::text OR to_user = $1::text",
                )
                .bind(username)
                .execute(&mut *tx)
                .await
                .context("purge: delete handoffs (full)")?
                .rows_affected();
                (t, h)
            }
        };
        // ⑦ events 匿名化（两档恒做，幂等——单语句 CASE 形态见方法注；
        //    白名单 kind 集 = ANY($4) 参数绑定，与 SQLite 版字面 IN 同集）
        let events_anonymized = sqlx::query(
            "UPDATE events SET
               actor = CASE WHEN actor = $1::text THEN $2::text ELSE actor END,
               payload = CASE WHEN kind = ANY($4)
                                  AND jsonb_typeof(payload) = 'object'
                                  AND payload->>'username' = $3::text
                             THEN jsonb_set(payload, '{username}', to_jsonb($2::text))
                             ELSE payload END
             WHERE actor = $1::text
                OR (kind = ANY($4)
                    AND jsonb_typeof(payload) = 'object'
                    AND payload->>'username' = $3::text)",
        )
        .bind(&human_actor)
        .bind(&purged)
        .bind(username)
        .bind(&kinds)
        .execute(&mut *tx)
        .await
        .context("purge: anonymize events")?
        .rows_affected();
        // ⑧ 幸存版本链匿名化：actor=human:<u> 且所属记忆在场（共享
        //    scope 未删）——同款 purged 形态；已删版本①步清空、不重复计
        let surviving_versions_anonymized = sqlx::query(
            "UPDATE memory_versions SET actor = $2::text
             WHERE actor = $1::text
               AND EXISTS (SELECT 1 FROM memories
                           WHERE memories.id = memory_versions.memory_id)",
        )
        .bind(&human_actor)
        .bind(&purged)
        .execute(&mut *tx)
        .await
        .context("purge: anonymize surviving versions")?
        .rows_affected();
        // ⑨ gen_cache L0 摘要缓存（终审小修 I-1/M-1，两档均清——载荷是
        //    LLM 摘要派生个人内容，缓存未命中下次重算）：`l0:o=<u>:` 前
        //    缀族整清；substr 等值前缀谓词（PERSONAL_PRED 同形，不走
        //    LIKE——owner 含 %/_ 亦按字面，`l0:o=u1:` 不误收 `l0:o=u11:`）；
        //    行数不计入 PurgeCounts（缓存族，tombstone 十一键保持 spec
        //    冻结形态）
        sqlx::query(
            "DELETE FROM gen_cache
             WHERE substr(cache_key, 1, length($1::text)) = $1::text
               AND substr(cache_key, length($1::text) + 1, 1) = ':'",
        )
        .bind(format!("l0:o={username}"))
        .execute(&mut *tx)
        .await
        .context("purge: delete gen_cache l0 owner keys")?;
        // ⑩ dream_state per-owner 水位/游标键（终审小修 M-1，两档均清）：
        //    enc:o:<u>（行水位精确 ∪ `:t:<m>:<s>` 会话哈希水位冒号边界
        //    前缀——encode 只按 transcript owner 用户名运行，团队名无 enc
        //    键，冒号臂只收本人会话子键）∪ pf:o:<u> / lk:o:<u> /
        //    ent:o:<u>（profile/link/entity 三族现行形态均单键，精确等值
        //    ——不加冒号臂：防名为 "team" 的用户前缀误收 pf:o:team:<name>
        //    等团队命名空间键）。非 per-owner 族不清：decay_cursor 全局
        //    游标、pre-M18 遗留键（encode_watermark / enc:t:<m>:<s> /
        //    pf:<u>——R-M18-4 迁移「留痕不动」）及 ug:/nm:/mj:/pv:/gv:
        //    记忆 id 键族；行数同不计入 counts
        sqlx::query(
            "DELETE FROM dream_state
             WHERE key = $1::text
                OR (substr(key, 1, length($1::text)) = $1::text
                    AND substr(key, length($1::text) + 1, 1) = ':')
                OR key = $2::text OR key = $3::text OR key = $4::text",
        )
        .bind(format!("enc:o:{username}"))
        .bind(format!("pf:o:{username}"))
        .bind(format!("lk:o:{username}"))
        .bind(format!("ent:o:{username}"))
        .execute(&mut *tx)
        .await
        .context("purge: delete dream_state owner keys")?;
        // ⑪ tombstone：同事务末落（提交即自证「抹除发生过」）
        let counts = PurgeCounts {
            memories,
            versions,
            vectors,
            edges,
            entities,
            entity_relations,
            entity_aliases,
            transcripts,
            handoffs,
            events_anonymized,
            surviving_versions_anonymized,
        };
        let tombstone = serde_json::json!({
            "scope": scope.as_str(),
            "counts": {
                "memories": counts.memories,
                "versions": counts.versions,
                "vectors": counts.vectors,
                "edges": counts.edges,
                "entities": counts.entities,
                "entity_relations": counts.entity_relations,
                "entity_aliases": counts.entity_aliases,
                "transcripts": counts.transcripts,
                "handoffs": counts.handoffs,
                "events_anonymized": counts.events_anonymized,
                "surviving_versions_anonymized": counts.surviving_versions_anonymized,
            },
            "username_purged": purged,
        });
        sqlx::query(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(monotonic_event_ulid())
        .bind(EVENT_USER_PURGED)
        .bind(operator)
        .bind(Json(tombstone))
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("purge: insert tombstone")?;
        tx.commit().await.context("commit purge user data")?;
        Ok(counts)
    }

    /// 随机抽取 `n` 条 active 的 episodic 记忆（`ORDER BY RANDOM() LIMIT n`）。
    async fn random_active_episodic(&self, n: u32) -> anyhow::Result<Vec<Memory>> {
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type = $1 AND status = $2
             ORDER BY RANDOM() LIMIT $3"
        ))
        .bind(MemoryType::Episodic.as_str())
        .bind(MemoryStatus::Active.as_str())
        .bind(n as i64)
        .fetch_all(&self.pool)
        .await
        .context("random active episodic")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// 最近修改的 `limit` 条 active episodic 记忆（`ORDER BY modified_at
    /// DESC, id ASC`，与 SQLite 版同口径）。M5-T2 升级级扫描窗口。
    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type = $1 AND status = $2
             ORDER BY modified_at DESC, id ASC LIMIT $3"
        ))
        .bind(MemoryType::Episodic.as_str())
        .bind(MemoryStatus::Active.as_str())
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("recent active episodic")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// 衰减级（dream decay，M7）扫描窗口（M8-T3 起带 ULID 游标，R-M8-4）：
    /// 三衰减型 + active + 距上次访问超龄（NULL last_accessed 回落
    /// created_at；timestamptz 原生比较）+ id > after（None 从头扫）。
    /// user/feedback 在 SQL 层即排除（铁则：永不衰减）。排序 id ASC
    /// （ULID 字典序 = 时间序——游标分页键，跨轮分页稳定）。
    async fn stale_memories(
        &self,
        older_than_days: u64,
        after: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let cutoff = Utc::now() - chrono::TimeDelta::days(older_than_days as i64);
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type = ANY($1)
               AND status = 'active'
               AND ((last_accessed_at IS NOT NULL AND last_accessed_at < $2)
                    OR (last_accessed_at IS NULL AND created_at < $2))
               AND ($3::text IS NULL OR id > $3::text)
             ORDER BY id ASC LIMIT $4"
        ))
        .bind(vec!["episodic", "semantic", "procedural"])
        .bind(cutoff)
        .bind(after.map(str::to_string))
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("stale memories")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// confidence 直写（R-M7-1）：不落版本链快照、不刷 modified_at——
    /// 衰减级专用，值域 [0.0, 1.0]，未知 id → NotFound。
    async fn adjust_confidence(&self, id: &str, new_v: f64) -> anyhow::Result<Memory> {
        anyhow::ensure!(
            (0.0..=1.0).contains(&new_v),
            "confidence must be within [0.0, 1.0], got {new_v}"
        );
        let row = sqlx::query(&format!(
            "UPDATE memories SET confidence = $1 WHERE id = $2 RETURNING {MEMORY_COLS}"
        ))
        .bind(new_v)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("adjust confidence")?;
        row.map(|r| row_to_memory(&r))
            .transpose()?
            .ok_or_else(|| CoreError::NotFound(format!("memory {id}")).into())
    }

    /// 读取 dream 水位/状态键。
    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let value = sqlx::query("SELECT value FROM dream_state WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .context("get dream state")?
            .map(|r| r.try_get::<Option<String>, _>(0))
            .transpose()
            .context("decode dream state value")?;
        Ok(value.flatten())
    }

    /// 写 dream 水位/状态键（UPSERT：同 key 覆盖）。
    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO dream_state (key, value) VALUES ($1, $2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await
        .context("set dream state")?;
        Ok(())
    }

    // ---- M13-TB：L0 输入窗口 + gen_cache DAO（v7 表；与 SQLite 等价） ----

    /// L0 会话摘要输入窗口（M18 Task 4 起按 owner 过滤，R-M18-10）：该
    /// owner 的会话 `DISTINCT ON (owner, machine, session_id)` 组内取 `at`
    /// （同分 id）最大行，外层 `at DESC, id DESC` 定序取前 `limit` 条
    /// ——与 SQLite 的 WHERE + GROUP BY + MAX 裸列实现同一语义（WHERE
    /// owner 先行过滤，他人行不占窗口名额）。
    async fn recent_session_transcripts(
        &self,
        owner: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let rows = sqlx::query(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted FROM (
               SELECT DISTINCT ON (owner, machine, session_id)
                 id, machine, project, session_id, agent, content, at, owner, purged_at, untrusted
               FROM transcripts
               WHERE owner = $1 AND purged_at IS NULL
               ORDER BY owner, machine, session_id, at DESC, id DESC
             ) recent
             ORDER BY at DESC, id DESC LIMIT $2",
        )
        .bind(owner)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("recent session transcripts")?;
        rows.iter().map(row_to_transcript).collect()
    }

    /// （M53，spec §13）transcripts 列表/检索（trait 文档同语义）：
    /// PG 扩展协议要求占位稠密（引用 `$N` 即须供 ≥N 个绑定值，
    /// `list_memories_inner` 同注记）——SQL 恒引用 `$1..$9`，未用槽以
    /// `$n IS NULL` 中性子句占位（绑 NULL 恒真），绑定序恒按编号推。
    /// `query` 走 `ILIKE ... ESCAPE '\'`（ASCII 大小写不敏感，与 sqlite
    /// LIKE 口径对齐；`%`/`_`/`\` 经 [`escape_like`] 按字面——PG 的 `\`
    /// 缺省即转义符，显式 ESCAPE 使两后端同一语义）。时间界 TIMESTAMPTZ
    /// 原生时刻比较（[`TimeRange::since_dt`]/[`TimeRange::until_dt`]，
    /// `list_memories_inner` 同口径）；摘要投影 `substring(content from
    /// 1 for 200)` / `length(content)`（按字符）；`at` 读回经 [`ts_str`]
    /// 归一成与 SQLite 同形的 RFC3339 定长串。
    async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        // 空串 query 视同缺省（不参与过滤）
        let query_v: Option<String> = filter
            .query
            .as_deref()
            .filter(|q| !q.is_empty())
            .map(|q| format!("%{}%", escape_like(q)));
        let (since_v, until_v) = match &filter.range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        let rows = sqlx::query(
            "SELECT id, owner, machine, project, session_id, agent, at, \
             substring(content from 1 for 200), length(content), purged_at, untrusted
             FROM transcripts
             WHERE ($1::text IS NULL OR owner = $1::text)
               AND ($2::text IS NULL OR machine = $2::text)
               AND ($3::text IS NULL OR session_id = $3::text)
               AND ($4::text IS NULL OR project = $4::text)
               AND ($5::text IS NULL OR content ILIKE $5::text ESCAPE '\\')
               AND ($6::timestamptz IS NULL OR at >= $6::timestamptz)
               AND ($7::timestamptz IS NULL OR at <= $7::timestamptz)
               AND ($10::bool OR purged_at IS NULL)
             ORDER BY at DESC, id ASC LIMIT $8 OFFSET $9",
        )
        .bind(filter.owner.clone())
        .bind(filter.machine.clone())
        .bind(filter.session_id.clone())
        .bind(filter.project.clone())
        .bind(query_v)
        .bind(since_v)
        .bind(until_v)
        .bind(limit as i64)
        .bind(offset as i64)
        .bind(filter.include_purged)
        .fetch_all(&self.pool)
        .await
        .context("list transcripts")?;
        rows.iter()
            .map(|r| {
                Ok(TranscriptSummary {
                    id: r.try_get(0).context("decode transcripts.id")?,
                    owner: r.try_get(1).context("decode transcripts.owner")?,
                    machine: r.try_get(2).context("decode transcripts.machine")?,
                    project: r.try_get(3).context("decode transcripts.project")?,
                    session_id: r.try_get(4).context("decode transcripts.session_id")?,
                    agent: r.try_get(5).context("decode transcripts.agent")?,
                    at: ts_str(
                        &r.try_get::<DateTime<Utc>, _>(6)
                            .context("decode transcripts.at")?,
                    ),
                    excerpt: r.try_get(7).context("decode transcripts excerpt")?,
                    content_len: i64::from(
                        r.try_get::<i32, _>(8)
                            .context("decode transcripts content_len")?,
                    ),
                    purged_at: r
                        .try_get::<Option<DateTime<Utc>>, _>(9)
                        .context("decode transcripts.purged_at")?
                        .map(|dt| ts_str(&dt)),
                    untrusted: r
                        .try_get::<bool, _>(10)
                        .context("decode transcripts untrusted")?,
                })
            })
            .collect()
    }

    /// 读 `gen_cache` 行（缺行 None）。
    async fn get_gen_cache(&self, cache_key: &str) -> anyhow::Result<Option<GenCacheRow>> {
        let row = sqlx::query(
            "SELECT payload, fingerprint, updated_at FROM gen_cache WHERE cache_key = $1",
        )
        .bind(cache_key)
        .fetch_optional(&self.pool)
        .await
        .context("get gen cache")?;
        row.map(|r| {
            Ok(GenCacheRow {
                payload: r
                    .try_get::<String, _>(0)
                    .context("decode gen cache payload")?,
                fingerprint: r
                    .try_get::<String, _>(1)
                    .context("decode gen cache fingerprint")?,
                updated_at: r
                    .try_get::<String, _>(2)
                    .context("decode gen cache updated_at")?,
            })
        })
        .transpose()
    }

    /// `gen_cache` 行 UPSERT（同 key 整行覆盖；`updated_at` 在 Rust 侧生成
    /// RFC3339 定长纳秒串写入 TEXT 列——与 SQLite 实现同形）。
    async fn set_gen_cache(
        &self,
        cache_key: &str,
        payload: &str,
        fingerprint: &str,
    ) -> anyhow::Result<()> {
        sqlx::query(
            "INSERT INTO gen_cache (cache_key, payload, fingerprint, updated_at)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT(cache_key) DO UPDATE SET
               payload = excluded.payload,
               fingerprint = excluded.fingerprint,
               updated_at = excluded.updated_at",
        )
        .bind(cache_key)
        .bind(payload)
        .bind(fingerprint)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .execute(&self.pool)
        .await
        .context("set gen cache")?;
        Ok(())
    }

    /// 全部 ACL 行，按 `(scope, user)` 升序（M9-T2，与 SQLite 同形）。
    /// M9-T3（T2 递延补齐）：`COLLATE "C"`——PG 缺省排序随库 locale 走
    /// （中文 scope 在 ICU/libc 排序下与 SQLite BINARY 序不一致），
    /// 显式 C 序使两后端对同一行集给同一顺序（list wire 双后端等价）。
    async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        let rows = sqlx::query(
            "SELECT scope, \"user\", role FROM scope_acl \
             ORDER BY scope COLLATE \"C\" ASC, \"user\" COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list acl")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let scope: String = r.try_get(0).context("decode acl scope")?;
            let user: String = r.try_get(1).context("decode acl user")?;
            let role: String = r.try_get(2).context("decode acl role")?;
            // CHECK 约束保证取值合法；此处失败即库被绕过直写——明确报错
            let role = Role::from_str(&role)
                .map_err(|e| anyhow::anyhow!("scope_acl 行 ({scope},{user}) 角色非法：{e}"))?;
            out.push(AclRow { scope, user, role });
        }
        Ok(out)
    }

    /// ACL 行 UPSERT（M9-T2）：同 `(scope, user)` 覆盖 role；入参校验
    /// （空 scope/user、`Role::None` → Invalid）与 SQLite 同口径。
    async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        ensure_acl_input(scope, user, role).map_err(anyhow::Error::new)?;
        sqlx::query(
            "INSERT INTO scope_acl (scope, \"user\", role) VALUES ($1, $2, $3)
             ON CONFLICT (scope, \"user\") DO UPDATE SET role = excluded.role",
        )
        .bind(scope)
        .bind(user)
        .bind(role.as_str())
        .execute(&self.pool)
        .await
        .context("set acl")?;
        Ok(())
    }

    /// 删 ACL 行（M9-T2）；行不存在 → Ok 空转（幂等，与 SQLite 同口径）。
    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM scope_acl WHERE scope = $1 AND \"user\" = $2")
            .bind(scope)
            .bind(user)
            .execute(&self.pool)
            .await
            .context("delete acl")?;
        Ok(())
    }

    // ---- M44（spec Part C）：project_team DAO（与 SQLite 同形同口径） ----

    /// 全部归属行，按 `project` 升序（M44，与 SQLite 同形）。`COLLATE "C"`
    /// 显式字节序（`list_acl`/`list_users` 同先例——PG 缺省排序随库 locale
    /// 走，显式 C 序使两后端对同一行集给同一顺序）。
    async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        let rows = sqlx::query(
            "SELECT project, team, created_at, modified_at FROM project_team \
             ORDER BY project COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list project_team")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let project: String = r.try_get(0).context("decode project_team project")?;
            let team: String = r.try_get(1).context("decode project_team team")?;
            let created_at: String = r.try_get(2).context("decode project_team created_at")?;
            let modified_at: String = r.try_get(3).context("decode project_team modified_at")?;
            out.push(ProjectTeamRow {
                project,
                team,
                created_at,
                modified_at,
            });
        }
        Ok(out)
    }

    /// 归属行 UPSERT（M44）：同 `project` 覆盖 `team`；`created_at` 首插定、
    /// `modified_at` 每写刷新（时间串 Rust 侧生成纳秒定宽 RFC3339，与
    /// SQLite 同形——`set_gen_cache` 的 updated_at 同先例）。slug/scope
    /// 全形校验不在 DAO（serve 写入面收口，users 先例）。
    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        sqlx::query(
            "INSERT INTO project_team (project, team, created_at, modified_at)
             VALUES ($1, $2, $3, $3)
             ON CONFLICT (project) DO UPDATE SET
               team = excluded.team,
               modified_at = excluded.modified_at",
        )
        .bind(project)
        .bind(team)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("set project_team")?;
        Ok(())
    }

    /// 删归属行（M44）；行不存在 → Ok 空转（幂等，与 SQLite 同口径）。
    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM project_team WHERE project = $1")
            .bind(project)
            .execute(&self.pool)
            .await
            .context("delete project_team")?;
        Ok(())
    }

    // ---- M48（spec §1）：team_members + scope_meta DAO（与 SQLite 同形同口径） ----

    /// 全部成员行，按 `(team, "user")` 升序（M48，与 SQLite 同形）。
    /// `COLLATE "C"` 显式字节序（`list_acl`/`list_project_team` 同先例——
    /// PG 缺省排序随库 locale 走，显式 C 序使两后端对同一行集给同一顺序，
    /// 对齐 SQLite BINARY 序）。
    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let rows = sqlx::query(
            "SELECT team, \"user\", role, created_at, modified_at FROM team_members \
             ORDER BY team COLLATE \"C\" ASC, \"user\" COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list team members")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let team: String = r.try_get(0).context("decode team_members team")?;
            let user: String = r.try_get(1).context("decode team_members user")?;
            let role: String = r.try_get(2).context("decode team_members role")?;
            let created_at: String = r.try_get(3).context("decode team_members created_at")?;
            let modified_at: String = r.try_get(4).context("decode team_members modified_at")?;
            // CHECK 约束保证取值合法；此处失败即库被绕过直写——明确报错
            let role = Role::from_str(&role)
                .map_err(|e| anyhow::anyhow!("team_members 行 ({team},{user}) 角色非法：{e}"))?;
            out.push(TeamMemberRow {
                team,
                user,
                role,
                created_at,
                modified_at,
            });
        }
        Ok(out)
    }

    /// 成员行 UPSERT（M48）：同 `(team, "user")` 覆盖 role；`created_at`
    /// 首插定、`modified_at` 每写刷新（时间串 Rust 侧生成纳秒定宽
    /// RFC3339，与 SQLite 同形——`set_project_team` 同先例）。名单是授权
    /// 数据，写侧白名单校验不在 DAO（serve 写入面收口，users/project_team
    /// 先例）。
    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        sqlx::query(
            "INSERT INTO team_members (team, \"user\", role, created_at, modified_at)
             VALUES ($1, $2, $3, $4, $4)
             ON CONFLICT (team, \"user\") DO UPDATE SET
               role = excluded.role,
               modified_at = excluded.modified_at",
        )
        .bind(team)
        .bind(user)
        .bind(role.as_str())
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("upsert team member")?;
        Ok(())
    }

    /// 删成员行（M48）；行不存在 → Ok 空转（幂等，与 SQLite 同口径）。
    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM team_members WHERE team = $1 AND \"user\" = $2")
            .bind(team)
            .bind(user)
            .execute(&self.pool)
            .await
            .context("delete team member")?;
        Ok(())
    }

    /// 全部档位行，按 `scope` 升序（M48，与 SQLite 同形）。
    /// `COLLATE "C"` 显式字节序（`list_team_members` 同先例）。
    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let rows = sqlx::query(
            "SELECT scope, visibility, note, created_at, modified_at FROM scope_meta \
             ORDER BY scope COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list scope meta")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let scope: String = r.try_get(0).context("decode scope_meta scope")?;
            let visibility: String = r.try_get(1).context("decode scope_meta visibility")?;
            let note: Option<String> = r.try_get(2).context("decode scope_meta note")?;
            let created_at: String = r.try_get(3).context("decode scope_meta created_at")?;
            let modified_at: String = r.try_get(4).context("decode scope_meta modified_at")?;
            // CHECK 约束保证取值合法；此处失败即库被绕过直写——明确报错
            let visibility = Visibility::parse(&visibility)
                .map_err(|e| anyhow::anyhow!("scope_meta 行 ({scope}) 档位非法：{e}"))?;
            out.push(ScopeMetaRow {
                scope,
                visibility,
                note,
                created_at,
                modified_at,
            });
        }
        Ok(out)
    }

    /// 档位行 UPSERT（M48）：同 `scope` 覆盖 visibility；`created_at`
    /// 首插定、`modified_at` 每写刷新（`upsert_team_member` 同先例）。
    /// 天花板校验不在 DAO（serve 写入面收口，spec §4 三收口点）。
    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        sqlx::query(
            "INSERT INTO scope_meta (scope, visibility, note, created_at, modified_at)
             VALUES ($1, $2, $3, $4, $4)
             ON CONFLICT (scope) DO UPDATE SET
               visibility = excluded.visibility,
               note = excluded.note,
               modified_at = excluded.modified_at",
        )
        .bind(scope)
        .bind(visibility.as_str())
        .bind(note)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("upsert scope meta")?;
        Ok(())
    }

    /// 删档位行 = 回缺省 internal（M48）；行不存在 → Ok 空转（幂等，与
    /// SQLite 同口径）。
    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM scope_meta WHERE scope = $1")
            .bind(scope)
            .execute(&self.pool)
            .await
            .context("delete scope meta")?;
        Ok(())
    }

    // ---- M15（spec §12.11-3）：users DAO（与 SQLite 同形同口径） ----
    // ---- M50（spec §2，v16）：token 面迁 user_tokens，多 token DAO ----

    /// token_hash 等值查（认证路径，v16 起改 JOIN）：`user_tokens` 等值命中
    /// 后 JOIN `users` 取身份，`disabled_at IS NULL` 过滤——禁用即该用户
    /// **全部** token 齐失效（多 token 下语义自然升级）；M54（v17）起另加
    /// `(t.expires_at IS NULL OR t.expires_at > $2)` 过滤——过期即与未知
    /// token 同语义（None → REST 401，不新增变体）。「now」由 Rust 侧
    /// 现算 RFC3339 UTC 串**绑定传参**（不落 DB 时钟 `now()`——双后端
    /// 无时区/精度漂移面，TEXT 与 TEXT 同型比较）；与 created_at 同格式
    /// 同精度（固定 9 位纳秒定长），同格式 RFC3339 UTC 串的差异只落在
    /// 数字位，**字典序即时间序**——SQL 字符串比较即时间比较（`>` 严格：
    /// 到期瞬间不再放行；差异位均为数字，任何常规 collation 下数字序
    /// 一致）。未命中（含禁用/过期行）→ None。
    async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        let row = sqlx::query(
            "SELECT u.username, u.is_admin, u.display_name, u.email, u.created_at, u.disabled_at
               FROM user_tokens t JOIN users u ON u.username = t.username
              WHERE t.token_hash = $1 AND u.disabled_at IS NULL
                AND (t.expires_at IS NULL OR t.expires_at > $2)",
        )
        .bind(token_hash)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .fetch_optional(&self.pool)
        .await
        .context("find user by token hash")?;
        row.map(|r| Self::row_to_user(&r)).transpose()
    }

    /// 单个用户精确读（管理面前置查询）。
    async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        let row = sqlx::query(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users WHERE username = $1",
        )
        .bind(username)
        .fetch_optional(&self.pool)
        .await
        .context("get user")?;
        row.map(|r| Self::row_to_user(&r)).transpose()
    }

    /// 全部用户，username 升序（`COLLATE "C"`——list_acl 同先例，与
    /// SQLite BINARY 序跨后端同形）。
    async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        let rows = sqlx::query(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users \
             ORDER BY username COLLATE \"C\" ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list users")?;
        rows.iter().map(Self::row_to_user).collect()
    }

    /// 建用户 + 首枚令牌（v16 起 token 面在 user_tokens；单事务原子——
    /// 令牌 INSERT 撞 UNIQUE 时 users 行一并回滚）；username 主键 /
    /// token_hash 唯一索引兜底——重复由调用方前置 get_user 判 409，库级
    /// 约束为并发兜底。首枚 label="created"（区分迁移 "migrated" 与
    /// reset 行）。M54（spec §1 勘误）：`expires_at` Some = 首枚带 TTL
    /// （JIT 登录尊重 TTL——镜像 issue_token 形态），None = 永久（缺省
    /// 零漂移）。
    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for create user")?;
        sqlx::query(
            "INSERT INTO users (username, is_admin, created_at, disabled_at)
             VALUES ($1, $2, $3, NULL)",
        )
        .bind(username)
        .bind(is_admin)
        .bind(&now)
        .execute(&mut *tx)
        .await
        .context("insert user")?;
        sqlx::query(
            "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
             VALUES ($1, $2, 'created', $3, $4)",
        )
        .bind(username)
        .bind(token_hash)
        .bind(&now)
        .bind(expires_at)
        .execute(&mut *tx)
        .await
        .context("insert first user token")?;
        tx.commit().await.context("commit create user")?;
        Ok(())
    }

    /// 签发一枚令牌（M50；M54 增可选 TTL）：hash 入 user_tokens（明文
    /// 永不落库）；`expires_at` = RFC3339 UTC 到期串（None = 永久——
    /// 缺省零漂移，R-M54-2 按次登录可选；到期串由调用方用与 DAO 同源
    /// 的 RFC3339 工具现算，钳制与换算归 REST/CLI 层）；用户不存在 →
    /// NotFound（同事务先判）。返回新行 id（RETURNING）。
    ///
    /// 竞窗（终审 Task1-②，已知接受）：READ COMMITTED 下 COUNT→INSERT
    /// 之间可有并发删用户提交——失败以 username 外键 FK 违例响亮落面而
    /// 非 NotFound，重登即可自愈；与 sqlite 同锁无窗不等价是已知接受。
    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for issue token")?;
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM users WHERE username = $1")
            .bind(username)
            .fetch_one(&mut *tx)
            .await
            .context("check user exists for issue token")?
            .try_get(0)
            .context("check user exists for issue token")?;
        ensure_user_exists(n as usize, username)?;
        let id: i64 = sqlx::query(
            "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(username)
        .bind(token_hash)
        .bind(label)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .bind(expires_at)
        .fetch_one(&mut *tx)
        .await
        .context("insert user token")?
        .try_get(0)
        .context("decode user token id")?;
        tx.commit().await.context("commit issue token")?;
        Ok(id)
    }

    /// 用户令牌列表：id 升序（= 签发序，两后端同形）；`expires_at` 如实
    /// （Some = RFC3339 到期串 / None = 永久）；用户不存在 → 空集
    /// （404 归调用方前置 get_user）。
    async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        let rows = sqlx::query(
            "SELECT id, label, created_at, expires_at FROM user_tokens
              WHERE username = $1 ORDER BY id ASC",
        )
        .bind(username)
        .fetch_all(&self.pool)
        .await
        .context("list user tokens")?;
        rows.iter().map(Self::row_to_token).collect()
    }

    /// 吊销一枚令牌：username 定域（不可跨用户吊销）；返回删除行数
    /// （幂等：行不存在 → 0）。
    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        let res = sqlx::query("DELETE FROM user_tokens WHERE username = $1 AND id = $2")
            .bind(username)
            .bind(id)
            .execute(&self.pool)
            .await
            .context("revoke user token")?;
        Ok(res.rows_affected())
    }

    /// 吊销用户全部令牌：返回删除行数（无令牌 → 0）。
    async fn revoke_all_tokens(&self, username: &str) -> anyhow::Result<u64> {
        let res = sqlx::query("DELETE FROM user_tokens WHERE username = $1")
            .bind(username)
            .execute(&self.pool)
            .await
            .context("revoke all user tokens")?;
        Ok(res.rows_affected())
    }

    /// 重置 token（M50，R-M50-I2 替代 v15 单列 set_user_token_hash）：吊销
    /// 全部旧令牌 + 同事务签发一枚 label="reset" 新令牌（「重置 = 核弹」
    /// 心智在多 token 下保持）；用户不存在 → NotFound（404）。
    ///
    /// 竞窗（终审 Task1-②，已知接受）：READ COMMITTED 下 COUNT→INSERT
    /// 之间可有并发删用户提交——失败以 username 外键 FK 违例响亮落面而
    /// 非 NotFound，重登即可自愈；与 sqlite 同锁无窗不等价是已知接受。
    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for reset user token")?;
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM users WHERE username = $1")
            .bind(username)
            .fetch_one(&mut *tx)
            .await
            .context("check user exists for reset token")?
            .try_get(0)
            .context("check user exists for reset token")?;
        ensure_user_exists(n as usize, username)?;
        sqlx::query("DELETE FROM user_tokens WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("revoke all user tokens (reset)")?;
        sqlx::query(
            "INSERT INTO user_tokens (username, token_hash, label, created_at)
             VALUES ($1, $2, 'reset', $3)",
        )
        .bind(username)
        .bind(token_hash)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .execute(&mut *tx)
        .await
        .context("insert reset user token")?;
        tx.commit().await.context("commit reset user token")?;
        Ok(())
    }

    /// 升降超管位（M50）：单语句条件 UPDATE——降级需存在**其他**超管行
    /// （最后超管锁死，R-M15-4 同族；判定与写入同语句，rows_affected 判
    /// 定，[`PgStore::disable_user_guard_last_admin`] 同房式）；返回是否
    /// 生效（false = 锁死拒绝或行不存在——调用方以前置 get_user 区分
    /// 404 与 409）；升级恒放行。
    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE users SET is_admin = $2 WHERE username = $1
             AND ($2 OR (SELECT COUNT(*) FROM users WHERE is_admin AND username <> $1) > 0)",
        )
        .bind(username)
        .bind(is_admin)
        .execute(&self.pool)
        .await
        .context("set user admin guarded by last-admin lock")?;
        Ok(res.rows_affected() > 0)
    }

    /// 用户档案更新（v24）：逐字段独立（None = 不改；Some("") = 清空——
    /// COALESCE 形态）；行不存在 → Ok(false)（set_user_admin 同款）。
    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE users SET
               display_name = COALESCE($2, display_name),
               email = COALESCE($3, email)
             WHERE username = $1",
        )
        .bind(username)
        .bind(display_name)
        .bind(email)
        .execute(&self.pool)
        .await
        .context("update user profile")?;
        Ok(res.rows_affected() > 0)
    }

    /// 软禁用（true 落当前时间戳）/ 启用（false 置 NULL——Option 绑定）；
    /// 用户不存在 → NotFound。禁用即该用户全部 token 齐失效（认证 JOIN
    /// 过滤，v16 语义自然升级）。最后超管锁死保护在 serve 层前置判定
    /// （R-M15-4）。
    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        let ts = disabled.then(|| Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true));
        let res = sqlx::query("UPDATE users SET disabled_at = $2 WHERE username = $1")
            .bind(username)
            .bind(ts)
            .execute(&self.pool)
            .await
            .context("set user disabled")?;
        ensure_user_exists(res.rows_affected() as usize, username)
    }

    /// 物理删用户行 + 级联清理 user_tokens / scope_acl 同名行（单事务
    /// 原子；令牌行先行——FK 顺序保证）；返回 users 行删除数（0 = 不存在
    /// → 调用方转 NotFound）。
    async fn delete_user_cascade(&self, username: &str) -> anyhow::Result<u64> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for delete user cascade")?;
        sqlx::query("DELETE FROM user_tokens WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("cascade delete user_tokens rows for user")?;
        sqlx::query("DELETE FROM scope_acl WHERE \"user\" = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("cascade delete scope_acl rows for user")?;
        let res = sqlx::query("DELETE FROM users WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("delete user")?;
        tx.commit().await.context("commit delete user cascade")?;
        Ok(res.rows_affected())
    }

    /// `is_admin` 行数（最后超管锁死保护判定；bootstrap default 是配置身份
    /// 不入 users 表，不占此名额）。
    async fn count_admin_users(&self) -> anyhow::Result<u64> {
        let n: i64 = sqlx::query("SELECT COUNT(*) FROM users WHERE is_admin")
            .fetch_one(&self.pool)
            .await
            .context("count admin users")?
            .try_get(0)
            .context("count admin users")?;
        Ok(u64::try_from(n).context("admin count overflow")?)
    }

    /// 锁死保护单语句化（R-M15-4 审查裁定）：条件 UPDATE（判定与写入同
    /// 语句，rows_affected 判定；并发语义见 trait 文档）。
    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let res = sqlx::query(
            "UPDATE users SET disabled_at = $2 WHERE username = $1
             AND (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)",
        )
        .bind(username)
        .bind(Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
        .execute(&self.pool)
        .await
        .context("disable user guarded by last-admin lock")?;
        Ok(res.rows_affected() > 0)
    }

    /// 锁死保护版级联删除（R-M15-4；v16 起形态调整）：`FOR UPDATE` 行锁
    /// 前置判定 guard（行不存在 → false；锁死拒绝 → false）——v16 起
    /// user_tokens FK 要求**子行先行**（先删 users 行会被外键拒绝），
    /// 单语句条件删除不可行；行锁串行化同目标并发，跨行计数窗与
    /// disable 版同性质（trait 文档）。通过后同事务子行清理 + users 删。
    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for guarded delete user cascade")?;
        let ok: Option<bool> = sqlx::query(
            "SELECT (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)
               FROM users WHERE username = $1 FOR UPDATE",
        )
        .bind(username)
        .fetch_optional(&mut *tx)
        .await
        .context("lock user row for guarded delete user cascade")?
        .map(|r| r.try_get(0))
        .transpose()
        .context("lock user row for guarded delete user cascade")?;
        if !matches!(ok, Some(true)) {
            tx.commit()
                .await
                .context("commit guarded delete user cascade (no-op)")?;
            return Ok(false);
        }
        sqlx::query("DELETE FROM user_tokens WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("cascade delete user_tokens rows for user")?;
        sqlx::query("DELETE FROM scope_acl WHERE \"user\" = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("cascade delete scope_acl rows for user")?;
        sqlx::query("DELETE FROM users WHERE username = $1")
            .bind(username)
            .execute(&mut *tx)
            .await
            .context("delete user guarded by last-admin lock")?;
        tx.commit()
            .await
            .context("commit guarded delete user cascade")?;
        Ok(true)
    }

    // ---- M21（spec §12.17，R-M21-1/5/6）：memory_edges DAO（trait 面
    // docs 见 [`StoreBackend::edges_for`] 等三法；与 sqlite.rs 语义等价，
    // dual_tests 参数化锁定） ----

    /// 邻居边查询：递归 CTE 下推（`WITH RECURSIVE`，与 SQLite 同语法
    /// 交集——R-M21-6 双后端等价；seed 侧种子集 `= ANY($1)` 文本数组，
    /// 与 SQLite 的动态 IN 占位对应）。walk 递归项从走行边的**两侧端点**
    /// （`IN (w.a, w.b)`）接续扩展——canonical 存储序不保证种子端落 a
    /// 列，只从单侧展开会在「种子=字典序大端」时漏掉真正 1 跳邻居的挂边
    /// （T1 评审 Important-1；大端种子用例锁定）。hops 已归一 1..=2
    /// （u32 字面内插，无注入面）；空种子集不触库（零漂移）。TIMESTAMPTZ
    /// 读回原生 `DateTime<Utc>`。
    async fn edges_for(&self, ids: &[String], hops: u32) -> anyhow::Result<Vec<Edge>> {
        ensure_edge_hops(hops).map_err(anyhow::Error::new)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "WITH RECURSIVE seed(a, b) AS (
               SELECT src_id, dst_id FROM memory_edges
               WHERE src_id = ANY($1) OR dst_id = ANY($1)
             ), walk(a, b, depth) AS (
               SELECT a, b, 1 FROM seed
               UNION
               SELECT e.src_id, e.dst_id, w.depth + 1
               FROM memory_edges e JOIN walk w
                 ON e.src_id IN (w.a, w.b) OR e.dst_id IN (w.a, w.b)
               WHERE w.depth < {hops}
             )
             SELECT DISTINCT me.src_id, me.dst_id, me.weight, me.reason, me.created_at
             FROM walk JOIN memory_edges me ON me.src_id = walk.a AND me.dst_id = walk.b
             ORDER BY me.src_id, me.dst_id"
        );
        let rows = sqlx::query(&sql)
            .bind(ids.to_vec())
            .fetch_all(&self.pool)
            .await
            .context("edges_for (recursive walk)")?;
        rows.iter()
            .map(|r| {
                Ok(Edge {
                    src_id: r.try_get(0).context("decode edge src_id")?,
                    dst_id: r.try_get(1).context("decode edge dst_id")?,
                    weight: r.try_get(2).context("decode edge weight")?,
                    reason: r.try_get(3).context("decode edge reason")?,
                    created_at: r.try_get(4).context("decode edge created_at")?,
                })
            })
            .collect()
    }

    /// by ids 批量取记忆行（M23，图谱查询面节点元数据装配）：`= ANY($1)`
    /// 文本数组（[`PgStore::edges_for`] 种子集同构），按 id 升序确定性
    /// 返回；不在场的 id 静默缺席；空集不触库（零漂移口径）。
    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories WHERE id = ANY($1) ORDER BY id ASC"
        ))
        .bind(ids.to_vec())
        .fetch_all(&self.pool)
        .await
        .context("memories_by_ids")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// 同 src 边集全换：单事务内 scope 校验 → 按端点删旧（canonical 序下
    /// src 可能落在 dst 列）→ canonical 归一插入新集（幂等；校验不过整批
    /// 回滚）。并发注记（T1 评审 Minor-2）：READ COMMITTED 下 scope 预取
    /// 是逐语句快照、边表无 FK——并发物理删端点记忆理论上可穿窗留下悬
    /// 空边；现实风险≈0（全库无生产 DELETE 路径 + M20 serve 单写者守卫）。
    async fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> anyhow::Result<()> {
        ensure_edge_input(src_id, edges).map_err(anyhow::Error::new)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for replace_edges")?;
        // 端点 scope 预取（单条 ANY 查询防 N+1；与后续写入同事务提交，
        // 校验失败整批回滚——READ COMMITTED 逐语句快照的并发边界见方法注记）
        let mut endpoints: Vec<String> = Vec::with_capacity(edges.len() + 1);
        endpoints.push(src_id.to_string());
        endpoints.extend(edges.iter().map(|e| e.dst_id.clone()));
        let rows = sqlx::query("SELECT id, scope FROM memories WHERE id = ANY($1)")
            .bind(&endpoints)
            .fetch_all(&mut *tx)
            .await
            .context("fetch edge endpoint scopes")?;
        let mut scopes = std::collections::HashMap::with_capacity(endpoints.len());
        for r in &rows {
            let id: String = r.try_get(0).context("decode endpoint id")?;
            let scope: String = r.try_get(1).context("decode endpoint scope")?;
            scopes.insert(id, scope);
        }
        ensure_edge_scopes(src_id, edges, |id| scopes.get(id).cloned())
            .map_err(anyhow::Error::new)?;
        sqlx::query("DELETE FROM memory_edges WHERE src_id = $1 OR dst_id = $1")
            .bind(src_id)
            .execute(&mut *tx)
            .await
            .context("delete touching edges (replace_edges)")?;
        for e in edges {
            let (s, d) = canonical_edge(src_id, &e.dst_id);
            sqlx::query(
                "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at)
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(s)
            .bind(d)
            .bind(e.weight)
            .bind(&e.reason)
            .bind(Utc::now())
            .execute(&mut *tx)
            .await
            .context("insert edge (replace_edges)")?;
        }
        // M23（spec §12.19，R-M23-2）：AGE 模式下的图同步——提交前在同一
        // 事务连接上内嵌执行（表写与图写原子：钩子失败整批回滚，图不残留
        // 半写）。缺省（relational）槽位 None——零额外语句零漂移。锁守卫
        // 克隆后即释放（不跨 await 持锁，门面 embedder 同款纪律）。
        let hook = self
            .edge_sync
            .read()
            .expect("edge_sync lock poisoned")
            .clone();
        if let Some(hook) = hook {
            hook.after_replace_edges(&mut tx, src_id, edges)
                .await
                .context("AGE graph sync in replace_edges tx (M23)")?;
        }
        tx.commit().await.context("commit replace_edges")?;
        Ok(())
    }

    /// 删触达 `id` 的全部边（级联清理口，R-M21-5），返回删除行数。
    async fn delete_edges_touching(&self, id: &str) -> anyhow::Result<u64> {
        let res = sqlx::query("DELETE FROM memory_edges WHERE src_id = $1 OR dst_id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("delete edges touching memory")?;
        Ok(res.rows_affected())
    }

    // ---- M46（spec 2026-11-24 实体图谱）：entities / entity_relations
    // DAO（trait 面 docs 见 [`StoreBackend::upsert_entity`] 等四法；与
    // sqlite.rs 语义等价，dual_tests 参数化锁定） ----

    /// 实体 UPSERT（M46）：归一（[`normalize_entity_name`]）→ 校验 →
    /// 单语句 UPSERT + `RETURNING id`（conflict 分支返回**既有行 id**；
    /// type NULL 填充单调：既有 NULL 采纳新值、已有值不覆盖——
    /// `COALESCE(entities.type, EXCLUDED.type)`）。
    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        let name = normalize_entity_name(name);
        ensure_entity_input(&name, scope).map_err(anyhow::Error::new)?;
        let id: String = sqlx::query(
            "INSERT INTO entities (id, name, scope, type, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (scope, name)
               DO UPDATE SET type = COALESCE(entities.type, EXCLUDED.type)
             RETURNING id",
        )
        .bind(new_ulid())
        .bind(&name)
        .bind(scope)
        .bind(type_)
        .bind(Utc::now())
        .fetch_one(&self.pool)
        .await
        .context("upsert entity (M46)")?
        .try_get(0)
        .context("decode upserted entity id")?;
        Ok(id)
    }

    /// scope 内实体查询（M46）：`names = None` → 全量；`Some` → 归一后
    /// `= ANY($2)` 文本数组匹配（[`Self::edges_for`] 种子集同构；入参名
    /// 与写入同归一）；空名集 → 空集（不触库）。`name COLLATE "C"` 升序
    /// （与 SQLite BINARY 序对齐——`list_acl` 先例：PG 缺省排序随库
    /// locale 走，非 ASCII 名两后端会分歧），id 作确定性次序。
    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let rows = match names {
            None => sqlx::query(
                "SELECT id, name, scope, type, created_at FROM entities
                 WHERE scope = $1 ORDER BY name COLLATE \"C\" ASC, id ASC",
            )
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .context("entities_for (all)")?,
            Some([]) => return Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                sqlx::query(
                    "SELECT id, name, scope, type, created_at FROM entities
                     WHERE scope = $1 AND name = ANY($2)
                     ORDER BY name COLLATE \"C\" ASC, id ASC",
                )
                .bind(scope)
                .bind(normalized)
                .fetch_all(&self.pool)
                .await
                .context("entities_for (by names)")?
            }
        };
        rows.iter().map(PgStore::row_to_entity).collect()
    }

    /// by ids 批量取实体行（M93 T6，M89-F4）：`id = ANY($2)` 文本数组
    /// （[`PgStore::memories_by_ids`] 同构），按 id 升序确定性返回；不在场
    /// 的 id 静默缺席（含他 scope 行——M18 过滤下推）；空集不触库。
    async fn entities_by_ids(&self, scope: &str, ids: &[&str]) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id, name, scope, type, created_at FROM entities
             WHERE scope = $1 AND id = ANY($2)
             ORDER BY id ASC",
        )
        .bind(scope)
        .bind(ids.to_vec())
        .fetch_all(&self.pool)
        .await
        .context("entities_by_ids")?;
        rows.iter().map(PgStore::row_to_entity).collect()
    }

    /// 关系写入（M46）：单事务内三方 scope 校验（实体两端 + 溯源记忆——
    /// READ COMMITTED 逐语句快照的并发边界与 [`Self::replace_edges`]
    /// 同口径：全库无生产 DELETE 路径 + M20 serve 单写者守卫）→ INSERT
    /// ON CONFLICT 四元主键 DO NOTHING（同源同谓同对幂等——重复抽取
    /// 不重复建边）。校验不过整批回滚零写入。
    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        ensure_relation_input(src_id, dst_id, predicate).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for insert_relation")?;
        // 三方 scope 预取（实体单条 ANY 查询 + 记忆单点——与写入同事务，
        // 校验失败整批回滚）
        let e_rows = sqlx::query("SELECT id, scope FROM entities WHERE id = ANY($1)")
            .bind(vec![src_id.to_string(), dst_id.to_string()])
            .fetch_all(&mut *tx)
            .await
            .context("fetch relation endpoint entity scopes")?;
        let mut e_scopes = std::collections::HashMap::with_capacity(2);
        for r in &e_rows {
            let id: String = r.try_get(0).context("decode entity id")?;
            let s: String = r.try_get(1).context("decode entity scope")?;
            e_scopes.insert(id, s);
        }
        let m_scope: Option<String> = sqlx::query("SELECT scope FROM memories WHERE id = $1")
            .bind(source_memory_id)
            .fetch_optional(&mut *tx)
            .await
            .context("fetch source memory scope (insert_relation)")?
            .map(|r| r.try_get(0))
            .transpose()
            .context("decode source memory scope")?;
        ensure_relation_scopes(
            src_id,
            dst_id,
            source_memory_id,
            scope,
            |id| e_scopes.get(id).cloned(),
            |_| m_scope.clone(),
        )
        .map_err(anyhow::Error::new)?;
        sqlx::query(
            "INSERT INTO entity_relations
             (src_id, dst_id, predicate, source_memory_id, scope, created_at)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (src_id, dst_id, predicate, source_memory_id) DO NOTHING",
        )
        .bind(src_id)
        .bind(dst_id)
        .bind(predicate)
        .bind(source_memory_id)
        .bind(scope)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("insert relation (M46)")?;
        tx.commit().await.context("commit insert_relation")?;
        Ok(())
    }

    /// 实体邻接关系查询（M46）：递归 CTE 下推（[`Self::edges_for`] 同构
    /// ——seed `= ANY($1)` 双侧、walk 两侧端点扩展、`depth < hops` 钳制
    /// 终止、末端 JOIN 回表 DISTINCT 去重）。差异面：① scope 过滤**逐步
    /// 下推**（三处 `$2`——跨 scope 实体不可作中介，M18）；② 行负载含
    /// predicate / source_memory_id / scope，四元主键全列排序（predicate
    /// `COLLATE "C"`——id 列恒 ASCII 无歧义，谓词文本列按字节序与
    /// SQLite BINARY 对齐）；③ 有向行不折叠（邻接发现无向、返回保持
    /// 方向）。hops 已归一 1..=2（u32 字面内插，无注入面）；空种子集
    /// 不触库（零漂移）。TIMESTAMPTZ 读回原生 `DateTime<Utc>`。
    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>> {
        ensure_edge_hops(hops).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "WITH RECURSIVE seed(a, b) AS (
               SELECT src_id, dst_id FROM entity_relations
               WHERE scope = $2 AND (src_id = ANY($1) OR dst_id = ANY($1))
             ), walk(a, b, depth) AS (
               SELECT a, b, 1 FROM seed
               UNION
               SELECT e.src_id, e.dst_id, w.depth + 1
               FROM entity_relations e JOIN walk w
                 ON e.src_id IN (w.a, w.b) OR e.dst_id IN (w.a, w.b)
               WHERE e.scope = $2 AND w.depth < {hops}
             )
             SELECT * FROM (
               SELECT DISTINCT er.src_id, er.dst_id, er.predicate,
                 er.source_memory_id, er.scope, er.created_at
               FROM walk JOIN entity_relations er
                 ON er.src_id = walk.a AND er.dst_id = walk.b AND er.scope = $2
             ) sub
             ORDER BY sub.src_id, sub.dst_id, sub.predicate COLLATE \"C\",
               sub.source_memory_id"
        );
        let rows = sqlx::query(&sql)
            .bind(ids.to_vec())
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .context("relations_from_entities (recursive walk)")?;
        rows.iter().map(PgStore::row_to_relation).collect()
    }

    // ---- M57 Part A（spec 2026-11-27 R-M57-3）：entity_aliases 三法
    //（trait 面 docs 见 [`StoreBackend::link_entity_alias`] 等三法；与
    // sqlite.rs 语义等价，dual_tests 参数化锁定） ----

    /// 实体别名链接（M57 Part A）：归一（[`normalize_entity_name`]）→
    /// 校验 → **事务块**内四步（① canonical 存在性〔同 scope——M18〕
    /// ② alias 归一后不撞该 scope 任何 canonical 名〔含自身目标名〕
    /// ③ 幂等：同 (scope, alias) 同目标 no-op / 异目标 Invalid ④ INSERT
    /// ——校验不过整批回滚零写入；READ COMMITTED 逐语句快照的并发边界
    /// 与 [`Self::insert_relation`] 同口径：全库无生产 DELETE 路径 + M20
    /// serve 单写者守卫）。UNIQUE(scope, alias) 为库级兜底。
    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<()> {
        let alias = normalize_entity_name(alias);
        ensure_alias_input(canonical_id, &alias, scope, source).map_err(anyhow::Error::new)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for link_entity_alias")?;
        // ① canonical 存在性（同 scope）：缺行 / 跨 scope 均拒绝
        let canon_scope: Option<String> = sqlx::query("SELECT scope FROM entities WHERE id = $1")
            .bind(canonical_id)
            .fetch_optional(&mut *tx)
            .await
            .context("fetch canonical entity scope (link_entity_alias)")?
            .map(|r| r.try_get(0))
            .transpose()
            .context("decode canonical entity scope (link_entity_alias)")?;
        match canon_scope.as_deref() {
            None => {
                return Err(CoreError::Invalid(format!(
                    "canonical 实体 {canonical_id} 不存在（scope {scope}，M57 link_entity_alias）"
                ))
                .into());
            }
            Some(s) if s != scope => {
                return Err(CoreError::Invalid(format!(
                    "canonical 实体 {canonical_id} 属 scope {s}，与声明的 scope {scope} \
                     不一致（跨 scope 拒绝，M18 租户口径）"
                ))
                .into());
            }
            _ => {}
        }
        // ② alias 归一后不撞该 scope 任何 canonical 名（别名与 canonical 名
        // 不相交——别名指到两个实体的歧义消不掉；目标自身名在内，自指同拒）
        let clash: Option<String> =
            sqlx::query("SELECT id FROM entities WHERE scope = $1 AND name = $2")
                .bind(scope)
                .bind(&alias)
                .fetch_optional(&mut *tx)
                .await
                .context("check alias/canonical name collision (link_entity_alias)")?
                .map(|r| r.try_get(0))
                .transpose()
                .context("decode clash entity id (link_entity_alias)")?;
        if clash.is_some() {
            return Err(CoreError::Invalid(format!(
                "alias \"{alias}\" 归一后与 scope {scope} 既有 canonical 实体名相撞\
                 （R-M57-3：别名与 canonical 名不相交）"
            ))
            .into());
        }
        // ③ 幂等：同 (scope, alias) 已链同目标 → no-op；异目标 → Invalid
        let existing: Option<String> =
            sqlx::query("SELECT canonical_id FROM entity_aliases WHERE scope = $1 AND alias = $2")
                .bind(scope)
                .bind(&alias)
                .fetch_optional(&mut *tx)
                .await
                .context("check existing alias (link_entity_alias)")?
                .map(|r| r.try_get(0))
                .transpose()
                .context("decode existing alias target (link_entity_alias)")?;
        match existing.as_deref() {
            Some(c) if c == canonical_id => {
                tx.commit()
                    .await
                    .context("commit link_entity_alias (idempotent no-op)")?;
                return Ok(());
            }
            Some(c) => {
                return Err(CoreError::Invalid(format!(
                    "alias \"{alias}\" 已链到 canonical 实体 {c}，异目标重链拒绝\
                     （R-M57-3 幂等口径）"
                ))
                .into());
            }
            None => {}
        }
        // ④ INSERT（小写 ULID id 沿 entities 口径 + TIMESTAMPTZ now）
        sqlx::query(
            "INSERT INTO entity_aliases (id, canonical_id, alias, source, scope, created_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(new_ulid())
        .bind(canonical_id)
        .bind(&alias)
        .bind(source)
        .bind(scope)
        .bind(Utc::now())
        .execute(&mut *tx)
        .await
        .context("insert entity alias (M57)")?;
        tx.commit().await.context("commit link_entity_alias")?;
        Ok(())
    }

    /// 别名单点解析（M57 Part A）：入参归一后 `(scope, alias)` 单点查 →
    /// canonical_id；未命中 None。他 scope 别名不可见（M18）。
    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        let alias = normalize_entity_name(alias);
        ensure_alias_name(&alias).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let row =
            sqlx::query("SELECT canonical_id FROM entity_aliases WHERE scope = $1 AND alias = $2")
                .bind(scope)
                .bind(&alias)
                .fetch_optional(&self.pool)
                .await
                .context("resolve entity alias (M57)")?;
        row.map(|r| r.try_get(0))
            .transpose()
            .context("decode alias canonical_id")
    }

    /// scope 内别名清单（M57 Part A）：`names = None` → 全量；`Some` →
    /// 归一后 `= ANY($2)` 文本数组匹配（[`Self::entities_for`] 同构；入参
    /// 与写入同归一）；空名集 → 空集（不触库）。`alias COLLATE "C"` 升序
    /// （与 SQLite BINARY 序对齐——非 ASCII 别名两后端会分歧，
    /// `entities_for` 同先例），canonical_id 作确定性次序。
    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let rows = match names {
            None => sqlx::query(
                "SELECT alias, canonical_id FROM entity_aliases
                 WHERE scope = $1 ORDER BY alias COLLATE \"C\" ASC, canonical_id ASC",
            )
            .bind(scope)
            .fetch_all(&self.pool)
            .await
            .context("list entity aliases (all)")?,
            Some([]) => return Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                sqlx::query(
                    "SELECT alias, canonical_id FROM entity_aliases
                     WHERE scope = $1 AND alias = ANY($2)
                     ORDER BY alias COLLATE \"C\" ASC, canonical_id ASC",
                )
                .bind(scope)
                .bind(normalized)
                .fetch_all(&self.pool)
                .await
                .context("list entity aliases (by names)")?
            }
        };
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            out.push((
                r.try_get::<String, _>(0).context("decode alias")?,
                r.try_get::<String, _>(1)
                    .context("decode alias canonical_id")?,
            ));
        }
        Ok(out)
    }

    /// 向量行 UPSERT（同 memory_id 整行覆盖）。dim 与 vec 长度不符拒绝
    /// （与 SQLite 同口径）；dim 与 connect 固定 dims 不符明确报错
    /// （R-M3-6，建表 typmod 亦兜底）。vector 以 pgvector 文本形经
    /// `$3::text::vector` 绑定，免 pgvector-sqlx 特性依赖。
    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        anyhow::ensure!(
            dim == vec.len(),
            "vector dim {dim} != vec len {} for memory {memory_id}",
            vec.len()
        );
        anyhow::ensure!(
            dim == self.dims,
            "vector dim {dim} != configured dims {} (R-M3-6: dims fixed at connect) \
             for memory {memory_id}",
            self.dims
        );
        sqlx::query(
            "INSERT INTO memory_vectors (memory_id, dim, embedding)
             VALUES ($1, $2, $3::text::vector)
             ON CONFLICT (memory_id) DO UPDATE SET dim = excluded.dim, embedding = excluded.embedding",
        )
        .bind(memory_id)
        .bind(dim as i64)
        .bind(vec_to_pg_text(vec))
        .execute(&self.pool)
        .await
        .context("upsert vector")?;
        Ok(())
    }

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序；坏行（文本
    /// 解析失败或长度与 dim 不符）跳过——向量是可重建缓存，不阻断检索。
    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        let rows = sqlx::query(
            "SELECT memory_id, dim, embedding::text FROM memory_vectors
             ORDER BY memory_id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("get all vectors")?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.try_get(0).context("decode memory_id")?;
            let dim: i64 = r.try_get(1).context("decode dim")?;
            let text: String = r.try_get(2).context("decode embedding text")?;
            let Some(vec) = parse_vec_text(&text) else {
                continue; // 坏行：跳过，不阻断
            };
            if vec.len() != dim as usize {
                continue;
            }
            out.push((id, dim as usize, vec));
        }
        Ok(out)
    }

    /// 按 id 批量取向量行 `(id, vec)`（M45 T1）：`= ANY($1)` 文本数组
    /// （[`PgStore::memories_by_ids`] 同构），**按输入序**返回（重复 id
    /// 首现去重——输出面确定性，不依赖 ANY 返回序）；不在场的 id 与坏行
    /// （文本解析失败或长度与 dim 不符，与 [`PgStore::get_all_vectors`]
    /// 同坏行口径）静默缺席；空集不触库。
    async fn vectors_for(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Vec<f32>)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT memory_id, dim, embedding::text FROM memory_vectors
             WHERE memory_id = ANY($1)",
        )
        .bind(ids.to_vec())
        .fetch_all(&self.pool)
        .await
        .context("vectors_for")?;
        let mut by_id = std::collections::HashMap::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.try_get(0).context("decode memory_id")?;
            let dim: i64 = r.try_get(1).context("decode dim")?;
            let text: String = r.try_get(2).context("decode embedding text")?;
            let Some(vec) = parse_vec_text(&text) else {
                continue; // 坏行：跳过，不阻断
            };
            if vec.len() != dim as usize {
                continue;
            }
            by_id.insert(id, vec);
        }
        let mut seen = std::collections::HashSet::new();
        Ok(ids
            .iter()
            .filter(|id| seen.insert(id.as_str()))
            .filter_map(|id| by_id.get(id).map(|v| (id.clone(), v.clone())))
            .collect())
    }

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）。
    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT m.id FROM memories m
             LEFT JOIN memory_vectors mv ON mv.memory_id = m.id
             WHERE mv.memory_id IS NULL
             ORDER BY m.id ASC LIMIT $1",
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("memories without vector")?;
        rows.iter()
            .map(|r| r.try_get::<String, _>(0).context("decode id"))
            .collect()
    }

    /// KNN 余弦近邻（M3-3；R-M4-1 扩 filter）：`ORDER BY embedding <=> $1
    /// LIMIT k` 下推（HNSW 索引吃序；`<=>` = 余弦距离，score =
    /// 1 - distance）。零向量距离为 NaN（pgvector 口径）→ score 记 0.0
    /// （与内存版 cosine 零范数守卫同语义）；实测 pgvector 0.8.7 的 HNSW
    /// 索引扫描会丢弃 NaN 距离行（顺序扫描则返回、排末位）——良定义向量
    /// 的序与值不受影响，零向量行的取舍差异记入任务报告。随后按
    /// (score desc, id asc) 重排，保证与 SQLite 后端在良定义结果上逐条一致。
    ///
    /// pre-filter（R-M4-1 PG 轨）：type/scope/status 过滤下推进 KNN SQL
    /// （JOIN memories WHERE …）+ 事务内 `SET LOCAL hnsw.iterative_scan =
    /// strict_order`（pgvector 0.8 迭代扫描语义）——带过滤的 LIMIT 查询
    /// 由索引持续补给候选直至取满 k 条合格行，被过滤项不占用 k 个槽位
    /// （否则 HNSW 单轮候选集按 ef_search 截断，过滤后可能不足 k 甚至
    /// 清零）。返回**过滤后**的 top-k。
    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn_ranged(query_vec, k, filter, None).await
    }

    /// 带时间区间的 KNN（M13，trait 面）：区间下推进 KNN SQL（timestamptz
    /// 原生比较，迭代扫描语义不变）；range = None 时与 [`Self::knn`] 同
    /// 语义。
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            query_vec.len() == self.dims,
            "query vector dim {} != configured dims {} (R-M3-6: dims fixed at connect)",
            query_vec.len(),
            self.dims
        );
        if k == 0 || filter.statuses.is_empty() {
            return Ok(Vec::new()); // 空状态集 = 无可见行（conflict/archived 归一）
        }
        // M11（R-M11-2）：scope 段可带尾星前缀——前缀段换
        // `substr(m.scope, 1, $n::int) = $m::text`（字符窗 + 等值，与列表
        // SQL/SQLite 版同口径）；纯星经 ScopeSel::parse 拒绝（Invalid 上抛）。
        // M62（R-M62-4）：type IN（占位符数随列表）/ scope 段列表 OR 括号
        // 组合——字段内 OR、跨字段 AND、空列表 = 恒假子句（诚实 IN 空集）。
        let sels: Option<Vec<ScopeSel>> = match &filter.scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        // 动态 WHERE：$1 = 查询向量（text→vector），$2 = 状态集（text[]，
        // statuses 已保证非空），type/scope 按出现占位，LIMIT 收尾占位
        let mut sql = String::from(
            "SELECT v.memory_id, 1 - (v.embedding <=> $1::text::vector) AS score
             FROM memory_vectors v
             JOIN memories m ON m.id = v.memory_id
             WHERE m.status = ANY($2::text[])",
        );
        let mut idx = 3;
        let type_strs: Vec<String> = filter
            .type_
            .as_ref()
            .map(|ts| ts.iter().map(|t| t.as_str().to_string()).collect())
            .unwrap_or_default();
        match filter.type_.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(_) => {
                let phs: Vec<String> = type_strs
                    .iter()
                    .map(|_| {
                        let p = format!("${idx}::text");
                        idx += 1;
                        p
                    })
                    .collect();
                sql.push_str(&format!(" AND m.type IN ({})", phs.join(", ")));
            }
            None => {}
        }
        let mut scope_exact: Vec<String> = Vec::new();
        let mut scope_prefix: Vec<String> = Vec::new();
        let mut scope_win: Vec<i64> = Vec::new();
        match sels.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            frags.push(format!("m.scope = ${idx}"));
                            scope_exact.push(e.clone());
                            idx += 1;
                        }
                        ScopeSel::Prefix(pfx) => {
                            frags.push(format!("substr(m.scope, 1, ${idx}::int) = ${}", idx + 1));
                            scope_win.push(ScopeSel::prefix_window_chars(pfx));
                            scope_prefix.push(pfx.clone());
                            idx += 2;
                        }
                    }
                }
                sql.push_str(&format!(" AND ({})", frags.join(" OR ")));
            }
            None => {}
        }
        // M13（spec §12.9-1）：created_at 闭区间下推（timestamptz 原生时刻
        // 比较；双界在场收成单句 BETWEEN——闭区间语义 = >= 下界 AND <= 上界，
        // 迭代扫描补给语义不变：被时间谓词滤掉的行不占 k 槽位）
        let (since_v, until_v) = match range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        match (&since_v, &until_v) {
            (Some(_), Some(_)) => {
                sql.push_str(&format!(
                    " AND m.created_at BETWEEN ${} AND ${}",
                    idx,
                    idx + 1
                ));
                idx += 2;
            }
            (Some(_), None) => {
                sql.push_str(&format!(" AND m.created_at >= ${idx}"));
                idx += 1;
            }
            (None, Some(_)) => {
                sql.push_str(&format!(" AND m.created_at <= ${idx}"));
                idx += 1;
            }
            (None, None) => {}
        }
        sql.push_str(&format!(
            " ORDER BY v.embedding <=> $1::text::vector LIMIT ${idx}"
        ));
        let mut q = sqlx::query(&sql).bind(vec_to_pg_text(query_vec)).bind(
            filter
                .statuses
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
        );
        for s in &type_strs {
            q = q.bind(s.clone());
        }
        // scope 段绑定值按占位分配序展开（Exact → 串；Prefix → 窗宽+前缀）
        {
            let mut exact_i = 0usize;
            let mut pref_i = 0usize;
            if let Some(segs) = &sels {
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(_) => {
                            q = q.bind(scope_exact[exact_i].clone());
                            exact_i += 1;
                        }
                        ScopeSel::Prefix(_) => {
                            q = q.bind(scope_win[pref_i]).bind(scope_prefix[pref_i].clone());
                            pref_i += 1;
                        }
                    }
                }
            }
        }
        if since_v.is_some() {
            q = q.bind(since_v);
        }
        if until_v.is_some() {
            q = q.bind(until_v);
        }
        q = q.bind(k as i64);
        // 同一事务内 SET LOCAL：迭代扫描只作用于本查询，提交即还原
        // （池化连接不残留会话级 GUC；占位符形态在扩展 .so 尚未加载的
        // 连接上同样合法——custom GUC 占位值在真参数注册时生效）
        let mut tx = self.pool.begin().await.context("knn tx begin")?;
        sqlx::query("SET LOCAL hnsw.iterative_scan = strict_order")
            .execute(&mut *tx)
            .await
            .context("set hnsw.iterative_scan")?;
        let rows = q.fetch_all(&mut *tx).await.context("knn query")?;
        tx.commit().await.context("knn tx commit")?;
        let mut out: Vec<(String, f32)> = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.try_get(0).context("knn decode memory_id")?;
            let score: f64 = r.try_get(1).context("knn decode score")?;
            let score = if score.is_nan() { 0.0 } else { score };
            out.push((id, score as f32));
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        Ok(out)
    }

    // ---- M91 T1：transcripts 段向量三方法（语义见 trait 文档；与
    // memory_vectors 三法同构，占位段行语义见各方法注） ----

    /// 段向量行 UPSERT：embedding 长度与 connect 固定 dims 不符明确
    /// 报错（R-M3-6，建表 typmod 亦兜底）；vector 以 pgvector 文本形经
    /// `$2::text::vector` 绑定（免 pgvector-sqlx 特性依赖）。
    ///
    /// **占位段行**：transcripts 行缺席时先补最小占位行（machine/
    /// session_id NULL、content 空、at=now()、owner 走列缺省 'default'）
    /// ——本表 FK `REFERENCES transcripts(id)` 强制行在场（真实行在场
    /// 则 `ON CONFLICT DO NOTHING` 空转不覆写）；SQLite 侧同构补齐，
    /// 双后端等价。占位行随 [`PgStore::transcript_delete_vec`] 清理。
    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            embedding.len() == self.dims,
            "embedding dim {} != configured dims {} (R-M3-6: dims fixed at connect) \
             for transcript {transcript_id}",
            embedding.len(),
            self.dims
        );
        sqlx::query(
            "INSERT INTO transcripts (id, machine, session_id, content, at)
             VALUES ($1, NULL, NULL, '', now())
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(transcript_id)
        .execute(&self.pool)
        .await
        .context("insert placeholder transcript row")?;
        sqlx::query(
            "INSERT INTO transcript_vectors (transcript_id, embedding)
             VALUES ($1, $2::text::vector)
             ON CONFLICT (transcript_id) DO UPDATE
             SET embedding = excluded.embedding",
        )
        .bind(transcript_id)
        .bind(vec_to_pg_text(embedding))
        .execute(&self.pool)
        .await
        .context("upsert transcript vector")?;
        Ok(())
    }

    /// 批量删段向量行（`ids` 空集不触库，`= ANY($1)` 文本数组）；顺带
    /// 清理仍为占位形态的段行（machine/session_id NULL——真实段行不动，
    /// 占位行的生命周期封闭在 upsert/delete 对内；FK CASCADE 只在段行
    /// 物理删时连带，此处主动双删保持与 SQLite 侧同序同义）。
    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let ids = ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        sqlx::query("DELETE FROM transcript_vectors WHERE transcript_id = ANY($1)")
            .bind(&ids)
            .execute(&self.pool)
            .await
            .context("delete transcript vectors")?;
        sqlx::query(
            "DELETE FROM transcripts \
             WHERE id = ANY($1) AND machine IS NULL AND session_id IS NULL",
        )
        .bind(&ids)
        .execute(&self.pool)
        .await
        .context("delete placeholder transcript rows")?;
        Ok(())
    }

    /// transcripts 段 KNN 余弦近邻（M91 T1）：`ORDER BY embedding <=> $1
    /// LIMIT k` 下推 + `owner`/`at` 闭区间经 join transcripts 过滤（join
    /// 键 `t.id = v.transcript_id`，timestamptz 原生比较——R-M91-6 事件
    /// 时间取 `TranscriptRecord.at`）+ 事务内 `SET LOCAL
    /// hnsw.iterative_scan = strict_order`（被过滤段不占 k 槽位，
    /// [`PgStore::knn_ranged`] 同教义）。占位段行（machine/session_id
    /// NULL）无 owner/at 元数据 → 跳过两谓词；FK 保证段行恒在场（无
    /// sqlite 侧孤儿形态）。零向量距离 NaN → score 记 0.0；返回按
    /// (score desc, id asc) 重排（与 SQLite 侧逐条一致）。
    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            qvec.len() == self.dims,
            "query vector dim {} != configured dims {} (R-M3-6: dims fixed at connect)",
            qvec.len(),
            self.dims
        );
        if k == 0 {
            return Ok(Vec::new());
        }
        // 动态 WHERE：$1 = 查询向量（text→vector），$2 = owner；at 区间
        // 按出现占位（双界在场收成单句 BETWEEN——闭区间语义 = >= 下界
        // AND <= 上界，迭代扫描补给语义不变），LIMIT 收尾占位。
        let mut sql = String::from(
            "SELECT v.transcript_id, 1 - (v.embedding <=> $1::text::vector) AS score
             FROM transcript_vectors v
             JOIN transcripts t ON t.id = v.transcript_id
             WHERE (t.machine IS NULL AND t.session_id IS NULL)
                OR (t.owner = $2",
        );
        let (since_v, until_v) = match range {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        let mut idx = 3;
        match (&since_v, &until_v) {
            (Some(_), Some(_)) => {
                sql.push_str(&format!(" AND t.at BETWEEN ${idx} AND ${}", idx + 1));
                idx += 2;
            }
            (Some(_), None) => {
                sql.push_str(&format!(" AND t.at >= ${idx}"));
                idx += 1;
            }
            (None, Some(_)) => {
                sql.push_str(&format!(" AND t.at <= ${idx}"));
                idx += 1;
            }
            (None, None) => {}
        }
        sql.push_str(&format!(
            ") ORDER BY v.embedding <=> $1::text::vector LIMIT ${idx}"
        ));
        let mut q = sqlx::query(&sql)
            .bind(vec_to_pg_text(qvec))
            .bind(owner.to_string());
        if since_v.is_some() {
            q = q.bind(since_v);
        }
        if until_v.is_some() {
            q = q.bind(until_v);
        }
        q = q.bind(k as i64);
        // 同一事务内 SET LOCAL：迭代扫描只作用于本查询，提交即还原
        // （knn_ranged 同款）
        let mut tx = self.pool.begin().await.context("transcript knn tx begin")?;
        sqlx::query("SET LOCAL hnsw.iterative_scan = strict_order")
            .execute(&mut *tx)
            .await
            .context("set hnsw.iterative_scan (transcript knn)")?;
        let rows = q
            .fetch_all(&mut *tx)
            .await
            .context("transcript knn query")?;
        tx.commit().await.context("transcript knn tx commit")?;
        let mut out: Vec<(String, f32)> = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: String = r.try_get(0).context("transcript knn decode id")?;
            let score: f64 = r.try_get(1).context("transcript knn decode score")?;
            let score = if score.is_nan() { 0.0 } else { score };
            out.push((id, score as f32));
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        Ok(out)
    }

    /// （M91 T2）段引擎内置 BM25（pg_search 模式；tantivy 逃生舱 `None`
    /// 回落门面 [`crate::index::TranscriptIndexer`]）：`content ||| $1`
    /// **预分词数组**（OR 语义，[`crate::index::tokenize_transcript_query`]
    /// 产物——trait 口收原始查询串，token 化在后端侧经共享 jieba 单源
    /// 完成，规避 pg_search jieba 空格 token 污染，M16 同前提）+
    /// `pdb.score(id)` 排序下推（`(score DESC, id ASC)` tiebreak 由 Rust
    /// 侧稳定排序承担，[`PgStore::bm25_search`] 同款）。
    ///
    /// **R-M91-3/7 守卫**（与 [`crate::index::TranscriptIndexer::indexable`]
    /// 同一语义的 SQL 形态）：`untrusted = FALSE`（不可信段不进召回）+
    /// `session_id NOT LIKE '%-p%'`（docs 键域排除；占位段行 session_id
    /// NULL → 谓词 NULL 即排除，且 content 为空本就无命中；tombstone 行
    /// content 已置空同构不命中）。空 token / 零窗 → `Some(空)`（0 命中
    /// 短路，与 memories 通道同口径）。写路径零改动（v24 索引随
    /// INSERT 即时可见）。
    async fn transcript_bm25_native(
        &self,
        q: &str,
        owner: &str,
        limit: usize,
    ) -> Option<anyhow::Result<Vec<(String, f32)>>> {
        if self.bm25 != Bm25Backend::PgSearch {
            return None; // tantivy 逃生舱：回落门面本地段索引
        }
        let tokens = crate::index::tokenize_transcript_query(q);
        if tokens.is_empty() || limit == 0 {
            return Some(Ok(Vec::new()));
        }
        let rows = sqlx::query(
            "SELECT id, pdb.score(id) AS score FROM transcripts
             WHERE content ||| $1::text[]
               AND owner = $2
               AND untrusted = FALSE
               AND session_id NOT LIKE '%-p%'
             ORDER BY pdb.score(id) DESC
             LIMIT $3",
        )
        .bind(tokens)
        .bind(owner.to_string())
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("transcript bm25 search (pg_search)");
        let rows = match rows {
            Ok(r) => r,
            Err(e) => return Some(Err(e)),
        };
        let hits = rows
            .iter()
            .map(|r| {
                Ok::<_, anyhow::Error>((
                    r.try_get::<String, _>(0)
                        .context("transcript bm25 decode id")?,
                    r.try_get::<f32, _>(1)
                        .context("transcript bm25 decode score")?,
                ))
            })
            .collect::<anyhow::Result<Vec<_>>>();
        let mut hits = match hits {
            Ok(h) => h,
            Err(e) => return Some(Err(e)),
        };
        // 确定性 tiebreak（score DESC, id ASC）：score-only ORDER BY 走
        // TopKScanExecState，同分行的库内序不定——稳定排序补齐次序键
        hits.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        Some(Ok(hits))
    }

    /// sources 数组中存在以 `prefix` 开头元素的记忆 id（按 id 升序）。
    /// jsonb_array_elements_text 展开 + starts_with 前缀比较（无 LIKE
    /// 通配语义，与 SQLite 版 substr 比较同口径）。
    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let rows = sqlx::query(
            "SELECT DISTINCT m.id FROM memories m, jsonb_array_elements_text(m.sources) AS je(val)
             WHERE starts_with(je.val, $1::text)
             ORDER BY m.id ASC",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .context("memories by source")?;
        rows.iter()
            .map(|r| r.try_get::<String, _>(0).context("decode id"))
            .collect()
    }

    /// （M14，spec §12.10-2）sources 前缀命中的完整记忆行（按 id 升序）：
    /// 软失效联动的目标查询口。前缀比较沿用 [`Self::memories_by_source`]
    /// 的 `starts_with`（PG 文本前缀比较逐字节精确，参数化无注入面）；
    /// EXISTS 半连接免 DISTINCT。
    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        let rows = sqlx::query(&format!(
            "SELECT {MEMORY_COLS} FROM memories m
             WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(m.sources) AS je(val)
                           WHERE starts_with(je.val, $1::text))
             ORDER BY m.id ASC"
        ))
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .context("memories by source prefix")?;
        rows.iter().map(row_to_memory).collect()
    }

    /// 追加事件（payload 以 JSONB 落库），返回生成的 ULID id。
    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        // M64 R-M64-8 + I-2 修复波：单调 ULID 且生成与 INSERT 同临界域
        // （写序锁——池上并发的提交序 == 生成序，游标读面无越后窗口）
        let _wl = self.event_write_lock.lock().await;
        let id = monotonic_event_ulid();
        sqlx::query(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(&e.kind)
        .bind(&e.actor)
        .bind(Json(e.payload.clone()))
        .bind(Utc::now())
        .execute(&self.pool)
        .await
        .context("insert event")?;
        Ok(id)
    }

    /// 最近事件 (id, kind, actor, at)，按 at 降序（id 升序作确定性次序）。
    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        let rows =
            sqlx::query("SELECT id, kind, actor, at FROM events ORDER BY at DESC, id ASC LIMIT $1")
                .bind(limit as i64)
                .fetch_all(&self.pool)
                .await
                .context("list recent events")?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>(0).context("decode id")?,
                    r.try_get::<String, _>(1).context("decode kind")?,
                    r.try_get::<String, _>(2).context("decode actor")?,
                    ts_str(&r.try_get::<DateTime<Utc>, _>(3).context("decode at")?),
                ))
            })
            .collect()
    }

    /// `/api/stats` 计数聚合（M7-T2）：**单条语句**——标量子查询收拢三个
    /// COUNT 与两个 `jsonb_object_agg` pivot（分布 = GROUP BY 后聚成
    /// JSONB，空表聚合为 NULL，COALESCE 回 `'{}'`；`::text` 后与 SQLite
    /// 侧 `json_group_object` 产物走同一 Rust 解析归一，双后端等价）。
    async fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        let row = sqlx::query(
            "SELECT
               (SELECT COUNT(*) FROM memories)::BIGINT,
               COALESCE((SELECT jsonb_object_agg(k, n)
                         FROM (SELECT type AS k, COUNT(*)::BIGINT AS n
                               FROM memories GROUP BY type) t), '{}'::jsonb)::text,
               COALESCE((SELECT jsonb_object_agg(k, n)
                         FROM (SELECT status AS k, COUNT(*)::BIGINT AS n
                               FROM memories GROUP BY status) t), '{}'::jsonb)::text,
               (SELECT COUNT(*) FROM transcripts)::BIGINT,
               (SELECT COUNT(*) FROM memory_vectors)::BIGINT",
        )
        .fetch_one(&self.pool)
        .await
        .context("stats counts")?;
        let counts = |idx: usize, what: &str| -> anyhow::Result<u64> {
            let n: i64 = row.try_get(idx).with_context(|| format!("decode {what}"))?;
            u64::try_from(n).with_context(|| format!("{what} overflow"))
        };
        let dist = |idx: usize, what: &str| -> anyhow::Result<Vec<(String, u64)>> {
            let json: String = row
                .try_get(idx)
                .with_context(|| format!("decode {what} distribution json"))?;
            let map: std::collections::BTreeMap<String, u64> = serde_json::from_str(&json)
                .with_context(|| format!("decode {what} distribution json"))?;
            Ok(map.into_iter().collect())
        };
        Ok(StatsCounts {
            memories_total: counts(0, "memories count")?,
            memories_by_type: dist(1, "memories by_type")?,
            memories_by_status: dist(2, "memories by_status")?,
            transcripts: counts(3, "transcripts count")?,
            vectors: counts(4, "vectors count")?,
        })
    }

    /// `/api/stats` 的 dream 段回放（M7-T2）：`DISTINCT ON (kind)` 一条
    /// 语句取每个请求 kind 的最新 payload（次序 `kind, at DESC, id ASC`
    /// 同 `list_recent_events` 的确定性口径），按输入序组装。
    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        let rows = sqlx::query(
            "SELECT DISTINCT ON (kind) kind, payload::text FROM events
             WHERE kind = ANY($1)
             ORDER BY kind, at DESC, id ASC",
        )
        .bind(kinds)
        .fetch_all(&self.pool)
        .await
        .context("latest event payloads")?;
        let by_kind: std::collections::HashMap<String, Option<String>> = rows
            .iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>(0).context("decode kind")?,
                    r.try_get::<Option<String>, _>(1)
                        .context("decode payload")?,
                ))
            })
            .collect::<anyhow::Result<_>>()?;
        kinds
            .iter()
            .map(|kind| {
                let payload = match by_kind.get(kind) {
                    Some(Some(text)) => Some(
                        serde_json::from_str(text)
                            .with_context(|| format!("decode event payload for kind {kind}"))?,
                    ),
                    _ => None,
                };
                Ok((kind.clone(), payload))
            })
            .collect()
    }

    /// 按 kind 的最近事件（M30-T6）：完整事件行（payload JSONB → text →
    /// JSON 值，NULL 容忍为 `Value::Null`），`at DESC, id ASC` 确定性次序
    /// （同 `list_recent_events`），至多 `limit` 条；无该 kind 事件 → 空集。
    async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let rows = sqlx::query(
            "SELECT id, kind, actor, payload::text, at FROM events
             WHERE kind = $1 ORDER BY at DESC, id ASC LIMIT $2",
        )
        .bind(kind)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("list events by kind")?;
        rows.iter()
            .map(|r| {
                let id: String = r.try_get(0).context("decode id")?;
                let payload_text: Option<String> = r.try_get(3).context("decode payload")?;
                let payload = match payload_text {
                    Some(s) => serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind: r.try_get(1).context("decode kind")?,
                    actor: r.try_get(2).context("decode actor")?,
                    payload,
                    at: ts_str(&r.try_get::<DateTime<Utc>, _>(4).context("decode at")?),
                })
            })
            .collect()
    }

    /// M86 A4：dream runs 读取口（契约源 = backend.rs trait 文档；sqlite
    /// 同形）：前缀 `starts_with`（M74 先例）+ 可选 `payload->>'run_id'`
    /// 过滤（条件 bind 免 `$1::text` 空值定型，`list_conflicts` 同款）；
    /// `payload->>` 对无键 / 非对象 JSONB 恒 NULL → 过滤态不命中。
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let (filter, limit_k) = if run_id.is_some() {
            (" AND payload->>'run_id' = $1", 2)
        } else {
            ("", 1)
        };
        let sql = format!(
            "SELECT id, kind, actor, payload::text, at FROM events
             WHERE starts_with(kind, 'dream.'){filter}
             ORDER BY at DESC, id ASC LIMIT ${limit_k}"
        );
        let mut q = sqlx::query(&sql);
        if let Some(r) = run_id {
            q = q.bind(r);
        }
        q = q.bind(limit as i64);
        let rows = q
            .fetch_all(&self.pool)
            .await
            .context("list dream run events")?;
        rows.iter()
            .map(|r| {
                let id: String = r.try_get(0).context("decode id")?;
                let payload_text: Option<String> = r.try_get(3).context("decode payload")?;
                let payload = match payload_text {
                    Some(s) => serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind: r.try_get(1).context("decode kind")?,
                    actor: r.try_get(2).context("decode actor")?,
                    payload,
                    at: ts_str(&r.try_get::<DateTime<Utc>, _>(4).context("decode at")?),
                })
            })
            .collect()
    }

    // ---- M64：webhooks 六法（spec 2026-11-27，v19）——与 SQLite 逐语义
    // 等价（kinds JSONB ↔ TEXT JSON 串；enabled BOOLEAN ↔ INTEGER；行
    // 解码 kinds 损坏 fail-open 空集同款） ----

    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<crate::backend::WebhookRecord> {
        let id = new_ulid();
        let created_at = Utc::now();
        // 游标初值 = 当时最大 event id（ULID 时间序 DESC LIMIT 1；无历史 NULL）
        let cursor: Option<String> = sqlx::query("SELECT id FROM events ORDER BY id DESC LIMIT 1")
            .fetch_optional(&self.pool)
            .await
            .context("read max event id for webhook cursor")?
            .map(|r| r.try_get(0))
            .transpose()
            .context("decode max event id")?;
        sqlx::query(
            "INSERT INTO webhooks (id, url, secret, kinds, enabled, last_delivered_id, created_at)
             VALUES ($1, $2, $3, $4::jsonb, TRUE, $5, $6)",
        )
        .bind(&id)
        .bind(url)
        .bind(secret)
        .bind(serde_json::to_string(kinds).context("serialize webhook kinds")?)
        .bind(cursor.clone().unwrap_or_default())
        .bind(created_at)
        .execute(&self.pool)
        .await
        .context("insert webhook")?;
        Ok(crate::backend::WebhookRecord {
            id,
            url: url.to_string(),
            secret: secret.to_string(),
            kinds: kinds.to_vec(),
            enabled: true,
            last_delivered_id: cursor.unwrap_or_default(),
            created_at: ts_str(&created_at),
        })
    }

    async fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
        let rows = sqlx::query(
            "SELECT id, url, secret, kinds::text, enabled, last_delivered_id, created_at
             FROM webhooks ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .context("list webhooks")?;
        rows.iter().map(pg_webhook_row).collect()
    }

    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
        // 三段独立 UPDATE（None 跳过；参数化无拼接面）
        if let Some(u) = url {
            sqlx::query("UPDATE webhooks SET url = $2 WHERE id = $1")
                .bind(id)
                .bind(u)
                .execute(&self.pool)
                .await
                .context("update webhook url")?;
        }
        if let Some(k) = kinds {
            sqlx::query("UPDATE webhooks SET kinds = $2::jsonb WHERE id = $1")
                .bind(id)
                .bind(serde_json::to_string(k).context("serialize webhook kinds")?)
                .execute(&self.pool)
                .await
                .context("update webhook kinds")?;
        }
        if let Some(e) = enabled {
            sqlx::query("UPDATE webhooks SET enabled = $2 WHERE id = $1")
                .bind(id)
                .bind(e)
                .execute(&self.pool)
                .await
                .context("update webhook enabled")?;
        }
        let row = sqlx::query(
            "SELECT id, url, secret, kinds::text, enabled, last_delivered_id, created_at
             FROM webhooks WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("read updated webhook")?;
        row.map(|r| pg_webhook_row(&r)).transpose()
    }

    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        let res = sqlx::query("DELETE FROM webhooks WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .context("delete webhook")?;
        Ok(res.rows_affected() > 0)
    }

    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()> {
        sqlx::query("UPDATE webhooks SET last_delivered_id = $2 WHERE id = $1")
            .bind(id)
            .bind(last_delivered_id)
            .execute(&self.pool)
            .await
            .context("update webhook cursor")?;
        Ok(())
    }

    async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let rows = sqlx::query(
            "SELECT id, kind, actor, payload::text, at FROM events
             WHERE id > $1 ORDER BY id ASC LIMIT $2",
        )
        .bind(after_id)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await
        .context("list events since")?;
        rows.iter()
            .map(|r| {
                let id: String = r.try_get(0).context("decode id")?;
                let payload_text: Option<String> = r.try_get(3).context("decode payload")?;
                let payload = match payload_text {
                    Some(s) => serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for id {id}"))?,
                    None => serde_json::Value::Null,
                };
                Ok(crate::backend::Event {
                    id,
                    kind: r.try_get(1).context("decode kind")?,
                    actor: r.try_get(2).context("decode actor")?,
                    payload,
                    at: ts_str(&r.try_get::<DateTime<Utc>, _>(4).context("decode at")?),
                })
            })
            .collect()
    }

    /// M64 I-3 修复波：kv 删除（attempts 真清理；幂等）。
    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        sqlx::query("DELETE FROM dream_state WHERE key = $1")
            .bind(key)
            .execute(&self.pool)
            .await
            .context("delete dream_state")?;
        Ok(())
    }

    /// （M93 T10）trait [`StoreBackend::list_dream_state_prefix`] 的 PG
    /// 实现：`left(key, length($1)) = $1` 定长截取等值（left 按字符计数
    /// ——UTF-8 边界唯一性下与字节前缀等价，同 SQLite substr 口径，
    /// 不走 LIKE——键含文件路径，`%`/`_` 合法文件名）；value 列
    /// 理论可空（get 面容缺同源），NULL 视同空串（解析侧容缺跳过清理，
    /// 宁多留勿误清）。
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        let rows = sqlx::query(
            "SELECT key, COALESCE(value, '') FROM dream_state
             WHERE left(key, length($1)) = $1
             ORDER BY key ASC",
        )
        .bind(prefix)
        .fetch_all(&self.pool)
        .await
        .context("list dream_state by prefix (M93 T10)")?;
        rows.iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>("key")
                        .context("decode dream_state.key")?,
                    r.try_get::<String, _>(1)
                        .context("decode dream_state.value")?,
                ))
            })
            .collect()
    }

    /// 导出独立快照（R-M3-5；M6-B2 原子写，R-M6-2：临时名 + rename 两步）：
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
    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create snapshot dir {}", parent.display()))?;
            }
        }
        let tmp = crate::snapshot_tmp_path(dst);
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
    fn snapshot_suffix(&self) -> &'static str {
        ".dump"
    }

    /// PG 后端标识（M4-B3）：`x-lingtai-storage: postgres`。
    fn backend_name(&self) -> &'static str {
        "postgres"
    }

    /// M16（spec §12.12-2）：pg_search 模式承担 BM25；tantivy 逃生舱
    /// 回落门面本地索引（false）。
    fn bm25_native(&self) -> bool {
        self.bm25 == Bm25Backend::PgSearch
    }

    /// 引擎内置 BM25（M16，spec §12.12-4，实证定型的查询形状）：
    /// `title/body ||| $1::text[]`（**预分词数组**，OR 语义——底层
    /// match_array conjunction_mode:false；查询串直传会因 pg_search
    /// jieba 把空格本身作为 token 污染命中集）+ `pdb.score(id)` 排序
    /// 下推（TopKScanExecState；两列下推 0.27.0 不支持——确定性
    /// tiebreak `(score DESC, id ASC)` 由 Rust 侧稳定排序承担）。
    ///
    /// MemFilter 谓词与既有列表/knn 下推同款：status `= ANY`（复用
    /// [`MemFilter::knn_filter`] 可见状态集归一——conflict/archived 空
    /// 集 → 0 命中）、scope 精确等值 / 尾星前缀 `substr(scope,1,n)=p`
    /// （不用 LIKE——M10-B 教义）、type 等值、created_at 闭区间
    /// （timestamptz 原生时刻比较，since_dt 的 µs ceil 口径照旧）。
    /// 行级 ACL 与 knn 路径同款拼法——**不下推进本 SQL**（knn 亦无）：
    /// 融合后由门面内存可见谓词收口（M10-TA2）。tantivy 逃生舱返回
    /// `Ok(None)`（门面回落）。写路径零改动：INSERT/UPDATE/DELETE 后
    /// 索引即时可见（容器实证）。
    async fn bm25_search(
        &self,
        query_tokens: &[String],
        filter: &MemFilter,
        cap: usize,
    ) -> anyhow::Result<Option<Vec<SearchHit>>> {
        if self.bm25 != Bm25Backend::PgSearch {
            return Ok(None); // tantivy 逃生舱：回落门面本地索引
        }
        // 空 token 数组 / 空窗 = 0 命中（与 tantivy 空查询语义对齐——既有
        // 行为短路；cap 由调用侧 over-fetch 窗传入，恒 ≥1，防御性同判）
        if query_tokens.is_empty() || cap == 0 {
            return Ok(Some(Vec::new()));
        }
        // MemFilter → 可见状态集（复用 KnnFilter 转换）：conflict/archived
        // 归一为空集 = 无可见行
        let knn_filter = filter.knn_filter();
        if knn_filter.statuses.is_empty() {
            return Ok(Some(Vec::new()));
        }
        // scope 段逐段归一（M11 语法沿用——任一段纯星 → Invalid 上抛，与
        // tantivy/knn 同 400 语义；M62 列表化）
        let sels: Option<Vec<ScopeSel>> = match &filter.scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        // 动态 WHERE（knn_ranged 同款拼法）：$1 = token 数组（text[]），
        // $2 = 可见状态集（text[]，已保证非空），type/scope/时间按出现占位；
        // body 列随取（snippet 兜底——pg_search 无 tantivy 式高亮，正文前
        // 100 字纯文本与向量路命中 snippet 兜底同源）。
        // M62（R-M62-4）：type IN（占位符数随列表）/ scope 段列表 OR 括号
        // 组合——字段内 OR、跨字段 AND、空列表 = 恒假子句（诚实 IN 空集）
        let mut sql = String::from(
            "SELECT id, body, pdb.score(id) AS score FROM memories
             WHERE (title ||| $1::text[] OR body ||| $1::text[])
               AND status = ANY($2::text[])",
        );
        let mut idx = 3;
        let type_strs: Vec<String> = filter
            .type_
            .as_ref()
            .map(|ts| ts.iter().map(|t| t.as_str().to_string()).collect())
            .unwrap_or_default();
        match filter.type_.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(_) => {
                let phs: Vec<String> = type_strs
                    .iter()
                    .map(|_| {
                        let p = format!("${idx}::text");
                        idx += 1;
                        p
                    })
                    .collect();
                sql.push_str(&format!(" AND type IN ({})", phs.join(", ")));
            }
            None => {}
        }
        let mut scope_exact: Vec<String> = Vec::new();
        let mut scope_prefix: Vec<String> = Vec::new();
        let mut scope_win: Vec<i64> = Vec::new();
        match sels.as_deref() {
            Some([]) => sql.push_str(" AND false"),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            frags.push(format!("scope = ${idx}"));
                            scope_exact.push(e.clone());
                            idx += 1;
                        }
                        ScopeSel::Prefix(pfx) => {
                            frags.push(format!("substr(scope, 1, ${idx}::int) = ${}", idx + 1));
                            scope_win.push(ScopeSel::prefix_window_chars(pfx));
                            scope_prefix.push(pfx.clone());
                            idx += 2;
                        }
                    }
                }
                sql.push_str(&format!(" AND ({})", frags.join(" OR ")));
            }
            None => {}
        }
        // created_at 闭区间（TimeRange 归一形态 → timestamptz 原生时刻
        // 比较；双界在场收成单句 BETWEEN——语义 = >= 下界 AND <= 上界）
        let (since_v, until_v) = match filter.time.as_ref().filter(|t| !t.is_empty()) {
            Some(r) => (r.since_dt(), r.until_dt()),
            None => (None, None),
        };
        match (&since_v, &until_v) {
            (Some(_), Some(_)) => {
                sql.push_str(&format!(
                    " AND created_at BETWEEN ${} AND ${}",
                    idx,
                    idx + 1
                ));
                idx += 2;
            }
            (Some(_), None) => {
                sql.push_str(&format!(" AND created_at >= ${idx}"));
                idx += 1;
            }
            (None, Some(_)) => {
                sql.push_str(&format!(" AND created_at <= ${idx}"));
                idx += 1;
            }
            (None, None) => {}
        }
        // ORDER BY 只排 score（TopK 下推；两列 0.27.0 不支持——tiebreak
        // Rust 侧），LIMIT 收尾占位
        sql.push_str(" ORDER BY pdb.score(id) DESC");
        sql.push_str(&format!(" LIMIT ${idx}"));
        let mut q = sqlx::query(&sql).bind(query_tokens.to_vec()).bind(
            knn_filter
                .statuses
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>(),
        );
        for s in &type_strs {
            q = q.bind(s.clone());
        }
        // scope 段绑定值按占位分配序展开（Exact → 串；Prefix → 窗宽+前缀）
        {
            let mut exact_i = 0usize;
            let mut pref_i = 0usize;
            if let Some(segs) = &sels {
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(_) => {
                            q = q.bind(scope_exact[exact_i].clone());
                            exact_i += 1;
                        }
                        ScopeSel::Prefix(_) => {
                            q = q.bind(scope_win[pref_i]).bind(scope_prefix[pref_i].clone());
                            pref_i += 1;
                        }
                    }
                }
            }
        }
        if since_v.is_some() {
            q = q.bind(since_v);
        }
        if until_v.is_some() {
            q = q.bind(until_v);
        }
        q = q.bind(cap as i64);
        let rows = q
            .fetch_all(&self.pool)
            .await
            .context("bm25 search (pg_search)")?;
        let mut hits: Vec<SearchHit> = rows
            .iter()
            .map(|r| {
                Ok(SearchHit {
                    id: r.try_get::<String, _>(0).context("bm25 decode id")?,
                    snippet: crate::excerpt_plain(
                        &r.try_get::<String, _>(1).context("bm25 decode body")?,
                    ),
                    score: r.try_get::<f32, _>(2).context("bm25 decode score")?,
                    explain: None,
                    // M86 A2：引擎内置轨 SELECT 不带 sources——门面检索路
                    // 回填收口（与 tantivy 轨同口径，两轨行为等价）
                    sources: Vec::new(),
                })
            })
            .collect::<anyhow::Result<_>>()?;
        // 确定性 tiebreak（score DESC, id ASC）：score-only ORDER BY 走
        // TopKScanExecState，同分行的库内序不定——稳定排序补齐次序键
        hits.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(Some(hits))
    }

    // ---- M46：handoffs 交接单 DAO（v13 表；sqlite 同形，双后端等价） ----

    /// PG 建交接单（sqlite 同形）：服务端生成小写 ULID id 与 `created_at`
    /// （纳秒定宽 RFC3339），初态 `pending`。写入校验
    /// [`ensure_handoff_input`]（backend.rs 两后端共用）；`parent_handoff_id`
    /// 有值时目标行必须在场（悬空 → `Invalid`——先查后插，FK 约束作库级
    /// 兜底；交接单无删除口、parent 行不消失，检查后间隙仅理论存在）。
    async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        ensure_handoff_input(h)?;
        let id = new_ulid();
        let now = ts_str(&Utc::now());
        if let Some(pid) = &h.parent_handoff_id {
            let present = sqlx::query("SELECT 1 FROM handoffs WHERE id = $1")
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .context("check handoff parent presence")?;
            if present.is_none() {
                return Err(CoreError::Invalid(format!(
                    "handoff parent {pid} 不存在（parent 悬空拒绝）"
                ))
                .into());
            }
        }
        sqlx::query(
            "INSERT INTO handoffs (id, from_user, from_machine, from_agent, to_user, \
                 to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
                 parent_handoff_id, status, created_at, accepted_at, closed_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'pending', $13, NULL, NULL)",
        )
        .bind(&id)
        .bind(&h.from_user)
        .bind(&h.from_machine)
        .bind(&h.from_agent)
        .bind(&h.to_user)
        .bind(&h.to_machine)
        .bind(&h.to_agent)
        .bind(serde_json::to_string(&h.note)?)
        .bind(serde_json::to_string(&h.docs)?)
        .bind(serde_json::to_string(&h.memory_snapshots)?)
        .bind(serde_json::to_string(&h.session_refs)?)
        .bind(&h.parent_handoff_id)
        .bind(&now)
        .execute(&self.pool)
        .await
        .context("insert handoff")?;
        Ok(HandoffRecord {
            id,
            from_user: h.from_user.clone(),
            from_machine: h.from_machine.clone(),
            from_agent: h.from_agent.clone(),
            to_user: h.to_user.clone(),
            to_machine: h.to_machine.clone(),
            to_agent: h.to_agent.clone(),
            note: h.note.clone(),
            docs: h.docs.clone(),
            memory_snapshots: h.memory_snapshots.clone(),
            session_refs: h.session_refs.clone(),
            parent_handoff_id: h.parent_handoff_id.clone(),
            status: HandoffStatus::Pending,
            created_at: now,
            accepted_at: None,
            closed_at: None,
        })
    }

    /// PG 按 id 原样读交接单（sqlite 同形）：JSON 列解析失败 → 数据损坏
    /// `CoreError::Invalid`（tags/sources 先例——[`row_to_handoff`]）。
    async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        let row = sqlx::query(&format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("get handoff")?;
        row.map(|r| row_to_handoff(&r)).transpose()
    }

    /// PG 用户向交接单列表（sqlite 同形）：方向过滤（[`handoff_direction_sql`]
    /// ）+ 状态过滤（[`handoff_status_pg_sql`]），确定性排序
    /// `created_at DESC, id ASC`——`COLLATE "C"` 显式字节序（list_project_team
    /// 先例：PG 缺省排序随库 locale 走，显式 C 序使两后端对同一行集给同一
    /// 顺序，与 SQLite BINARY 同口径）。
    async fn list_handoffs(
        &self,
        user: &str,
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let dir_sql = handoff_direction_sql(direction)?;
        let status_sql = handoff_status_pg_sql(statuses, 2);
        let sql = format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE {dir_sql}{status_sql} \
             ORDER BY created_at COLLATE \"C\" DESC, id COLLATE \"C\" ASC"
        );
        let mut q = sqlx::query(&sql).bind(user);
        for s in statuses {
            q = q.bind(s.as_str());
        }
        let rows = q.fetch_all(&self.pool).await.context("list handoffs")?;
        rows.iter().map(row_to_handoff).collect()
    }

    /// PG 全量交接单列表（超管面，sqlite 同形）：无 user 过滤，状态过滤
    /// 与排序同 [`Self::list_handoffs`]。调用方（serve）负责超管鉴权。
    async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let status_sql = handoff_status_pg_sql(statuses, 1);
        // 状态过滤缺位时去掉前导 AND
        let where_sql = if status_sql.is_empty() {
            String::new()
        } else {
            format!(
                " WHERE{}",
                status_sql.strip_prefix(" AND").unwrap_or(&status_sql)
            )
        };
        let sql = format!(
            "SELECT {HANDOFF_COLS} FROM handoffs{where_sql} \
             ORDER BY created_at COLLATE \"C\" DESC, id COLLATE \"C\" ASC"
        );
        let mut q = sqlx::query(&sql);
        for s in statuses {
            q = q.bind(s.as_str());
        }
        let rows = q.fetch_all(&self.pool).await.context("list handoffs all")?;
        rows.iter().map(row_to_handoff).collect()
    }

    // ---- M86：conflicts 矛盾裁决表三法（v22 表；sqlite 同形，双后端
    // 等价——契约源 = backend.rs trait 文档） ----

    /// PG 落矛盾记录（sqlite 同形）：id（小写 ULID）与 `created_at`
    /// 服务端生成、status 恒 `open` 初态、终态三列 NULL（T4 裁决面）。
    /// 写入校验 [`ensure_conflict_input`]（两后端共用）；重复落表不合并。
    /// kind CHECK 兜库级（DAO 之外的直写拒收——v22 迁移批已锁）。
    async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        ensure_conflict_input(c)?;
        let id = new_ulid();
        // TIMESTAMPTZ 库内截断至微秒——bind 前先对齐，返回串与库内读回
        // 逐字节一致（纳秒形态在非对齐时钟的 Linux 上会致全字段等价
        // 断言必红；审查 N1）
        let now = Utc::now().round_subsecs(6);
        sqlx::query(
            "INSERT INTO conflicts (id, owner, kind, left_id, right_id, status, evidence, \
                 resolution, resolved_by, resolved_at, created_at)
             VALUES ($1, $2, $3, $4, $5, 'open', $6, NULL, NULL, NULL, $7)",
        )
        .bind(&id)
        .bind(&c.owner)
        .bind(c.kind.as_str())
        .bind(&c.left_id)
        .bind(&c.right_id)
        .bind(&c.evidence)
        .bind(now)
        .execute(&self.pool)
        .await
        .context("insert conflict")?;
        Ok(ConflictRecord {
            id,
            owner: c.owner.clone(),
            kind: c.kind,
            left_id: c.left_id.clone(),
            right_id: c.right_id.clone(),
            status: ConflictStatus::Open,
            evidence: c.evidence.clone(),
            resolution: None,
            resolved_by: None,
            resolved_at: None,
            created_at: ts_str(&now),
        })
    }

    /// PG 矛盾记录列表（sqlite 同形）：owner 过滤（None = 全量——门在
    /// serve 层）+ 状态过滤（空切片 = 不过滤）+ limit；确定性排序
    /// `created_at DESC, id ASC`——created_at 为 TIMESTAMPTZ（v22 DDL），
    /// 类型自带时序无 locale 面（与 sqlite TEXT 定长 RFC3339 的字典序
    /// 同为时间序）；id 为 TEXT，显式 `COLLATE "C"` 字节序（list_handoffs
    /// 同先例：PG 缺省排序随库 locale 走，显式 C 序使两后端对同一行集
    /// 给同一顺序，与 SQLite BINARY 同口径）。
    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        let (where_sql, limit_k) = conflict_list_sql(owner, statuses);
        let sql = format!(
            "SELECT {CONFLICT_COLS} FROM conflicts{where_sql} \
             ORDER BY created_at DESC, id COLLATE \"C\" ASC LIMIT ${limit_k}"
        );
        let mut q = sqlx::query(&sql);
        if let Some(o) = owner {
            q = q.bind(o);
        }
        for s in statuses {
            q = q.bind(s.as_str());
        }
        q = q.bind(limit as i64);
        let rows = q.fetch_all(&self.pool).await.context("list conflicts")?;
        rows.iter().map(row_to_conflict).collect()
    }

    /// PG 按 id 原样读矛盾记录（sqlite 同形）：kind/status 坏值 → 数据
    /// 损坏 `CoreError::Invalid`；未命中 → None。
    async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        let row = sqlx::query(&format!(
            "SELECT {CONFLICT_COLS} FROM conflicts WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .context("get conflict")?;
        row.map(|r| row_to_conflict(&r)).transpose()
    }

    /// PG 裁决矛盾记录（sqlite 同形，契约源 = backend.rs trait 文档）：
    /// 单事务——行 open 守卫 + 记忆态迁移（[`snapshot_old_version`] 的
    /// `FOR UPDATE` 快照 + 守卫 UPDATE）+ 行终态条件写入（`WHERE status
    /// = 'open'` 并发再裁原子拒；READ COMMITTED 下守卫判负 = 池化连接间
    /// 的 TOCTOU 被原子拦下）。resolved_at 为 TIMESTAMPTZ（v22 DDL），
    /// 终态行经库内读回归一（`ts_str`——与 created_at 同口径，无 bind/读
    /// 回往返漂移面）。
    async fn resolve_conflict(
        &self,
        id: &str,
        to: ConflictStatus,
        resolution: &str,
        actor: &str,
        abandon: &[String],
        restore: &[String],
        reason: &str,
    ) -> anyhow::Result<ConflictResolution> {
        if to == ConflictStatus::Open {
            return Err(anyhow::Error::new(CoreError::Invalid(
                "resolve_conflict 目标态不可为 open（调用方 bug）".to_string(),
            )));
        }
        let now = Utc::now();
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for resolve_conflict")?;
        let row = sqlx::query(&format!(
            "SELECT {CONFLICT_COLS} FROM conflicts WHERE id = $1"
        ))
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .context("read conflict for resolve")?
        .ok_or_else(|| CoreError::NotFound(format!("conflict {id}")))?;
        let row = row_to_conflict(&row)?;
        if row.status != ConflictStatus::Open {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已裁决终态（{}），不可再裁",
                row.status.as_str()
            ))));
        }
        let mut migrated: Vec<Memory> = Vec::new();
        // ② 被弃侧：Conflict/Active → 快照 + archived；其余态拒（409 形态二）
        for mid in abandon {
            let m = fetch_memory_tx(&mut tx, mid)
                .await?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            if !matches!(m.status, MemoryStatus::Conflict | MemoryStatus::Active) {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "conflict {id} 目标记忆态不符：memory {mid} 为 {}（须 conflict/active）",
                    m.status.as_str()
                ))));
            }
            snapshot_old_version(&mut tx, mid, actor, reason, now).await?;
            let n = sqlx::query(
                "UPDATE memories SET status = 'archived', modified_at = $1 \
                 WHERE id = $2 AND status IN ('conflict','active')",
            )
            .bind(now)
            .bind(mid)
            .execute(&mut *tx)
            .await
            .context("guarded abandon in resolve_conflict")?
            .rows_affected();
            if n == 0 {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "memory {mid} 已被并发变更，弃置未生效"
                ))));
            }
            migrated.push(
                fetch_memory_tx(&mut tx, mid)
                    .await?
                    .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?,
            );
        }
        // ③ 恢复侧：Conflict → 快照 + active；Active 幂等跳过；其余态拒
        for mid in restore {
            let m = fetch_memory_tx(&mut tx, mid)
                .await?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            match m.status {
                MemoryStatus::Active => migrated.push(m),
                MemoryStatus::Conflict => {
                    snapshot_old_version(&mut tx, mid, actor, reason, now).await?;
                    let n = sqlx::query(
                        "UPDATE memories SET status = 'active', modified_at = $1 \
                         WHERE id = $2 AND status = 'conflict'",
                    )
                    .bind(now)
                    .bind(mid)
                    .execute(&mut *tx)
                    .await
                    .context("guarded restore in resolve_conflict")?
                    .rows_affected();
                    if n == 0 {
                        return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                            "memory {mid} 已被并发变更，恢复未生效"
                        ))));
                    }
                    migrated.push(
                        fetch_memory_tx(&mut tx, mid)
                            .await?
                            .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?,
                    );
                }
                s => {
                    return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                        "conflict {id} 目标记忆态不符：memory {mid} 为 {}（须 conflict/active）",
                        s.as_str()
                    ))));
                }
            }
        }
        // ④ 行终态：open 条件写入（并发再裁原子拒）
        let n = sqlx::query(
            "UPDATE conflicts SET status = $1, resolution = $2, resolved_by = $3, \
             resolved_at = $4 WHERE id = $5 AND status = 'open'",
        )
        .bind(to.as_str())
        .bind(resolution)
        .bind(actor)
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await
        .context("guarded conflict resolve update")?
        .rows_affected();
        if n == 0 {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已被并发裁决，本次未生效"
            ))));
        }
        let final_row = sqlx::query(&format!(
            "SELECT {CONFLICT_COLS} FROM conflicts WHERE id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("read resolved conflict")?;
        let final_row = row_to_conflict(&final_row)?;
        tx.commit().await.context("commit resolve_conflict")?;
        Ok(ConflictResolution {
            conflict: final_row,
            migrated,
        })
    }

    /// PG 状态机转移（sqlite 同形）：先读现态（缺行 → `CoreError::NotFound`），
    /// 非法转移 → `CoreError::Invalid`（serve 转 409）；再条件 UPDATE
    /// （`WHERE status = 转移前值`）原子判定并发侧写，accepted 封
    /// accepted_at、done/cancelled 封 closed_at。`actor` 不落库（表无
    /// actor 列，审计面由 serve 的事件流决定）。
    async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let now = ts_str(&Utc::now());
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for set_handoff_status")?;
        let cur_s: String = sqlx::query("SELECT status FROM handoffs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .context("read handoff status")?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?
            .try_get(0)
            .context("decode handoff status")?;
        let cur = HandoffStatus::parse(&cur_s)
            .ok_or_else(|| CoreError::Invalid(format!("bad handoff status: {cur_s}")))?;
        if !handoff_transition_legal(cur, to) {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态机拒绝：{} → {} 非法转移\
                 （pending→accepted→done；pending/accepted→cancelled）",
                cur.as_str(),
                to.as_str()
            ))
            .into());
        }
        let n = sqlx::query(
            "UPDATE handoffs SET status = $2::text, \
               accepted_at = CASE WHEN $2::text = 'accepted' THEN $3::text ELSE accepted_at END, \
               closed_at = CASE WHEN $2::text IN ('done', 'cancelled') THEN $3::text \
                                ELSE closed_at END \
             WHERE id = $1::text AND status = $4::text",
        )
        .bind(id)
        .bind(to.as_str())
        .bind(&now)
        .bind(&cur_s)
        .execute(&mut *tx)
        .await
        .context("guarded handoff status update")?
        .rows_affected();
        if n == 0 {
            // 存在性已由前置 SELECT 判定——0 行命中只可能是并发改写拦下
            return Err(
                CoreError::Invalid(format!("handoff {id} 状态已并发变化，转移未生效")).into(),
            );
        }
        let row = sqlx::query(&format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("read updated handoff")?;
        let updated = row_to_handoff(&row)?;
        tx.commit().await.context("commit set_handoff_status")?;
        Ok(updated)
    }

    /// PG 重定向（sqlite 同形）：`new_to_user` 过 username 形态白名单
    /// （[`valid_username_shape`]，非法 → `Invalid`）；仅 pending/accepted
    /// 可改（终态 → `Invalid`，缺行 → `NotFound`）；改写 to_user 并清空
    /// to_machine/to_agent（原受赠人的机器/代理提示对新受赠人不再成立）。
    /// R-M46-4-2：`expect_status` 期望态 CAS——当前态 ≠ 期望态 → 预检 /
    /// 条件 UPDATE `AND status = expect` 0 行命中 → `Invalid`（serve 转
    /// 409，客户端重读重判）；PG READ COMMITTED 下预检与 UPDATE 间的
    /// 并发翻态由 WHERE 守卫拦下（EvalPlanQual 重评最新行版本）。
    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        if !valid_username_shape(new_to_user) {
            return Err(CoreError::Invalid(format!(
                "redirect 目标 username {new_to_user:?} 非法：须匹配白名单 \
                 ^[a-z0-9][a-z0-9_-]{{0,31}}$（小写字母/数字开头，可含连字符与下划线，至多 32 字符）"
            ))
            .into());
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .context("begin tx for redirect_handoff")?;
        let cur_s: String = sqlx::query("SELECT status FROM handoffs WHERE id = $1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .context("read handoff status")?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?
            .try_get(0)
            .context("decode handoff status")?;
        if cur_s != "pending" && cur_s != "accepted" {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 已终态（{cur_s}），不可 redirect（仅 pending/accepted）"
            ))
            .into());
        }
        if cur_s != expect_status.as_str() {
            // CAS 预检：期望态与当前态不符 = 读值已陈旧（并发翻态）
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化（期望 {}，实际 {cur_s}），redirect 未生效",
                expect_status.as_str()
            ))
            .into());
        }
        let n = sqlx::query(
            "UPDATE handoffs SET to_user = $2::text, to_machine = NULL, to_agent = NULL \
             WHERE id = $1::text AND status = $3::text",
        )
        .bind(id)
        .bind(new_to_user)
        .bind(expect_status.as_str())
        .execute(&mut *tx)
        .await
        .context("guarded handoff redirect")?
        .rows_affected();
        if n == 0 {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化，redirect 未生效"
            ))
            .into());
        }
        let row = sqlx::query(&format!(
            "SELECT {HANDOFF_COLS} FROM handoffs WHERE id = $1"
        ))
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .context("read redirected handoff")?;
        let updated = row_to_handoff(&row)?;
        tx.commit().await.context("commit redirect_handoff")?;
        Ok(updated)
    }

    /// PG 会话放行查询（Task 5 判权原语，sqlite 同形）：单条 EXISTS——
    /// 活跃单（pending/accepted）to_user/from_user 与入参对位且
    /// session_refs 某项 `{machine, session_id}` 命中。JSON 列 TEXT 存，
    /// `::jsonb` 转换仅在查询内（brief 给定的 `jsonb_array_elements` SQL
    /// ——sqlite json_each 的 PG 等价）。脏行防御（R-M46-3-2，与 sqlite
    /// 的 `je.type` 守卫对称）：`jsonb_typeof(je.value)='object'` 谓词
    /// 把非对象元素挡在 `->>` 提取之外；外层 CASE 守卫整列**非数组**
    /// 的脏行（`jsonb_array_elements` 原样会报 cannot extract——CASE 作
    /// 函数实参求值序确定，WHERE 项序不保证；非数组 → NULL 实参 → 空集
    /// → false）。
    async fn handoff_reachable(
        &self,
        to_user: &str,
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        let hit: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM handoffs h
               WHERE h.status IN ('pending', 'accepted')
                 AND h.to_user = $1 AND h.from_user = $2
                 AND EXISTS (SELECT 1 FROM jsonb_array_elements(
                               CASE WHEN jsonb_typeof(h.session_refs::jsonb) = 'array'
                                    THEN h.session_refs::jsonb END) je
                             WHERE jsonb_typeof(je.value) = 'object'
                               AND je->>'machine' = $3 AND je->>'session_id' = $4)
             )",
        )
        .bind(to_user)
        .bind(row_owner)
        .bind(machine)
        .bind(session_id)
        .fetch_one(&self.pool)
        .await
        .context("handoff_reachable")?;
        Ok(hit)
    }
}

/// handoffs 表查询列（顺序与 [`row_to_handoff`] 取列对应，sqlite
/// `HANDOFF_COLS` 同形）。
const HANDOFF_COLS: &str = "id, from_user, from_machine, from_agent, to_user, \
     to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
     parent_handoff_id, status, created_at, accepted_at, closed_at";

/// 行 → [`HandoffRecord`]（sqlite 同名 fn 同形）：四个 JSON TEXT 列解析
/// 失败 → 数据损坏 `CoreError::Invalid`（tags/sources 先例）；status 坏值
/// 同 `Invalid`。
fn row_to_handoff(r: &sqlx::postgres::PgRow) -> anyhow::Result<HandoffRecord> {
    let status_s: String = r.try_get(12).context("decode handoffs.status")?;
    let status = HandoffStatus::parse(&status_s)
        .ok_or_else(|| CoreError::Invalid(format!("bad handoff status: {status_s}")))?;
    let parse_json = |idx: usize, col: &'static str| -> anyhow::Result<serde_json::Value> {
        let s: String = r
            .try_get(idx)
            .with_context(|| format!("decode handoffs.{col}"))?;
        serde_json::from_str(&s)
            .map_err(|e| CoreError::Invalid(format!("bad {col} json: {e}")).into())
    };
    Ok(HandoffRecord {
        id: r.try_get(0).context("decode handoffs.id")?,
        from_user: r.try_get(1).context("decode handoffs.from_user")?,
        from_machine: r.try_get(2).context("decode handoffs.from_machine")?,
        from_agent: r.try_get(3).context("decode handoffs.from_agent")?,
        to_user: r.try_get(4).context("decode handoffs.to_user")?,
        to_machine: r.try_get(5).context("decode handoffs.to_machine")?,
        to_agent: r.try_get(6).context("decode handoffs.to_agent")?,
        note: parse_json(7, "note")?,
        docs: parse_json(8, "docs")?,
        memory_snapshots: parse_json(9, "memory_snapshots")?,
        session_refs: parse_json(10, "session_refs")?,
        parent_handoff_id: r.try_get(11).context("decode handoffs.parent_handoff_id")?,
        status,
        created_at: r.try_get(13).context("decode handoffs.created_at")?,
        accepted_at: r.try_get(14).context("decode handoffs.accepted_at")?,
        closed_at: r.try_get(15).context("decode handoffs.closed_at")?,
    })
}

/// 状态机转移合法性（M46，与 sqlite 侧同名 fn 逐字同形——契约源 =
/// backend.rs trait 文档）：`pending → accepted → done` 与
/// `pending/accepted → cancelled`；其余（含同态重复、终态再动）一律拒绝
/// （建单面/redirect 的终态判定同源）。
fn handoff_transition_legal(from: HandoffStatus, to: HandoffStatus) -> bool {
    matches!(
        (from, to),
        (HandoffStatus::Pending, HandoffStatus::Accepted)
            | (HandoffStatus::Accepted, HandoffStatus::Done)
            | (HandoffStatus::Pending, HandoffStatus::Cancelled)
            | (HandoffStatus::Accepted, HandoffStatus::Cancelled)
    )
}

/// 方向过滤片段（sqlite 同名 fn 同形）：`in`（收件箱）/ `out`（发件箱）/
/// `all`（两向并集）；其他值 → `CoreError::Invalid`（serve 面转 400）。
fn handoff_direction_sql(direction: &str) -> anyhow::Result<&'static str> {
    match direction {
        "in" => Ok("to_user = $1"),
        "out" => Ok("from_user = $1"),
        "all" => Ok("(to_user = $1 OR from_user = $1)"),
        other => Err(CoreError::Invalid(format!(
            "list_handoffs direction {other:?} 非法（in | out | all）"
        ))
        .into()),
    }
}

// ---- M86：conflicts 矛盾裁决表（v22 表；sqlite 同形，双后端等价） ----

/// conflicts 表查询列（顺序与 [`row_to_conflict`] 取列对应，sqlite
/// `CONFLICT_COLS` 同形）。
const CONFLICT_COLS: &str = "id, owner, kind, left_id, right_id, status, evidence, \
     resolution, resolved_by, resolved_at, created_at";

/// 行 → [`ConflictRecord`]（sqlite 同名 fn 同形）：kind/status 坏值（外部
/// 手工改库绕 CHECK 的理论残态）→ 数据损坏 `CoreError::Invalid`
/// （handoff status 先例）；created_at/resolved_at TIMESTAMPTZ 经
/// [`ts_str`] 归一为 RFC3339 UTC 定长串（与 SQLite TEXT 同形铁则）。
fn row_to_conflict(r: &sqlx::postgres::PgRow) -> anyhow::Result<ConflictRecord> {
    let kind_s: String = r.try_get(2).context("decode conflicts.kind")?;
    let kind = ConflictKind::parse(&kind_s)
        .ok_or_else(|| CoreError::Invalid(format!("bad conflict kind: {kind_s}")))?;
    let status_s: String = r.try_get(5).context("decode conflicts.status")?;
    let status = ConflictStatus::parse(&status_s)
        .ok_or_else(|| CoreError::Invalid(format!("bad conflict status: {status_s}")))?;
    let created: chrono::DateTime<chrono::Utc> =
        r.try_get(10).context("decode conflicts.created_at")?;
    let resolved_at: Option<chrono::DateTime<chrono::Utc>> =
        r.try_get(9).context("decode conflicts.resolved_at")?;
    Ok(ConflictRecord {
        id: r.try_get(0).context("decode conflicts.id")?,
        owner: r.try_get(1).context("decode conflicts.owner")?,
        kind,
        left_id: r.try_get(3).context("decode conflicts.left_id")?,
        right_id: r.try_get(4).context("decode conflicts.right_id")?,
        status,
        evidence: r.try_get(6).context("decode conflicts.evidence")?,
        resolution: r.try_get(7).context("decode conflicts.resolution")?,
        resolved_by: r.try_get(8).context("decode conflicts.resolved_by")?,
        resolved_at: resolved_at.map(|dt| ts_str(&dt)),
        created_at: ts_str(&created),
    })
}

/// conflicts 列表 WHERE 片段动态拼装（sqlite `list_conflicts` 同形，占位
/// 换 PG `$k`）：owner（恒占 $1，None = 通配）+ 状态集（空切片 = 不过滤
/// ）连续铺开；占位与绑定序严格同构（PG 扩展协议占位稠密要求，
/// [`handoff_status_pg_sql`] 同注记——值的绑定在调用方，本函数只产
/// 片段与下一个可用占位号）。LIMIT 恒占末位。
fn conflict_list_sql(owner: Option<&str>, statuses: &[ConflictStatus]) -> (String, usize) {
    let mut clauses: Vec<String> = Vec::new();
    let mut next = 1usize;
    if owner.is_some() {
        clauses.push(format!("owner = ${next}"));
        next += 1;
    }
    if !statuses.is_empty() {
        let placeholders = (0..statuses.len())
            .map(|i| format!("${}", next + i))
            .collect::<Vec<_>>()
            .join(", ");
        clauses.push(format!("status IN ({placeholders})"));
        next += statuses.len();
    }
    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (where_sql, next)
}

/// 状态过滤片段（sqlite `handoff_status_sql` 同形，占位换 PG `$k`）：
/// 编号占位从 `start` 起连续铺开（空切片 = 不过滤——返回空片段）；占位
/// 与绑定序严格同构（PG 扩展协议占位稠密要求，list_memories_inner 同注记）。
fn handoff_status_pg_sql(statuses: &[HandoffStatus], start: usize) -> String {
    if statuses.is_empty() {
        return String::new();
    }
    let placeholders = statuses
        .iter()
        .enumerate()
        .map(|(i, _)| format!("${}", start + i))
        .collect::<Vec<_>>()
        .join(", ");
    format!(" AND status IN ({placeholders})")
}

/// 事务内按 id 读取记忆行；不存在返回 None（M51 提案族复用）。
async fn fetch_memory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
) -> anyhow::Result<Option<Memory>> {
    let row = sqlx::query(&format!("SELECT {MEMORY_COLS} FROM memories WHERE id = $1"))
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .context("fetch memory in tx")?;
    row.map(|r| row_to_memory(&r)).transpose()
}

/// [`fetch_memory_tx`] 的带锁变体（`FOR UPDATE`，镜像
/// [`snapshot_old_version`] 的锁形态）：M51 propose 族对目标行的首读走
/// 此形态——PG READ COMMITTED 下若无锁，两并发 propose 可同过 EXISTS
/// 单开检查后各自 INSERT → 同目标双提案；行锁在 memory 行上串行化两
/// 写方，败者阻塞至胜者提交后 EXISTS 必判中，恰一胜一败且与交错顺序
/// 无关（R-M51-5「store 单事务校验原子拒后者」；SQLite 版由单连接
/// 互斥天然保证）。
async fn fetch_memory_tx_for_update(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
) -> anyhow::Result<Option<Memory>> {
    let row = sqlx::query(&format!(
        "SELECT {MEMORY_COLS} FROM memories WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("lock and fetch memory in tx")?;
    row.map(|r| row_to_memory(&r)).transpose()
}

/// 事务内 INSERT 一行记忆并返回带 id/时间戳的 Memory（M51 自 add_memory
/// 抽出供提案行复用；id 经 new_ulid 生成，时间戳经 RETURNING 以库内归一
/// 值返回——列与绑定同 add_memory 既有形态）。
/// M96 T2（T1 审查 Minor-1 顺偿）：列清单补 trigger_at/fired_at——与
/// `add_memory` / sqlite `insert_memory_row` 对齐（expires_at 一直在列，
/// 独缺两新列是不对称面）。当前提案调用方恒传 None（行为零漂移），
/// 补列消除未来调用方静默丢弃陷阱。
async fn insert_memory_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    m: &NewMemory,
) -> anyhow::Result<Memory> {
    let row = sqlx::query(&format!(
        "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
         sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, fired_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULL, $12, $13, $14)
         RETURNING {MEMORY_COLS}"
    ))
    .bind(new_ulid())
    .bind(m.type_.as_str())
    .bind(&m.scope)
    .bind(&m.title)
    .bind(&m.body)
    .bind(m.confidence)
    .bind(m.status.as_str())
    .bind(Json(m.tags.clone()))
    .bind(Json(m.sources.clone()))
    .bind(Utc::now())
    .bind(Utc::now())
    // M85（快审 F4）：入参经 Lingtai::add 单点归一（自产物解析必成）
    // ——防御性 ok() 仅在绕过门面的残态下落 NULL（永续），与 sqlite
    // 落库串同形（双后端铁则）。
    .bind(
        m.expires_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
    )
    // M96（v26）：trigger_at/fired_at 同款防御性绑定（写入面 wire
    // 恒经门面归一/校验；绕过残态落 NULL = 普通记忆，不静默换形态）
    .bind(
        m.trigger_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
    )
    .bind(
        m.fired_at
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc)),
    )
    .fetch_one(&mut **tx)
    .await
    .context("insert memory in tx")?;
    row_to_memory(&row)
}

/// 事务内把记忆旧行整体 JSON 快照写入 memory_versions（version_no = 既有
/// 最大 + 1）。行读取带 `FOR UPDATE`：写方在 memory 行上串行化，杜绝
/// 池化连接下 version_no 的并发双发（SQLite 版由单连接互斥天然保证）。
async fn snapshot_old_version(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    actor: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    let row = sqlx::query(&format!(
        "SELECT {MEMORY_COLS} FROM memories WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("lock and fetch memory for snapshot")?;
    let old = row
        .map(|r| row_to_memory(&r))
        .transpose()?
        .ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
    let version_no: i64 = sqlx::query(
        "SELECT COALESCE(MAX(version_no), 0) + 1 FROM memory_versions WHERE memory_id = $1",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .context("next version_no")?
    .try_get(0)
    .context("next version_no")?;
    sqlx::query(
        "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(id)
    .bind(version_no)
    .bind(memory_snapshot_json(&old)?)
    .bind(actor)
    .bind(reason)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("insert version snapshot")?;
    Ok(())
}

/// 行 → Memory（tags/sources 为 JSONB；type/status 坏值 → CoreError::Invalid，
/// 时间列 timestamptz → RFC3339 9 位定长字符串）。
fn row_to_memory(r: &sqlx::postgres::PgRow) -> anyhow::Result<Memory> {
    let type_s: String = r.try_get("type").context("decode memories.type")?;
    let status_s: String = r.try_get("status").context("decode memories.status")?;
    let tags: Vec<String> = r
        .try_get::<Json<Vec<String>>, _>("tags")
        .map_err(|e| CoreError::Invalid(format!("bad tags json: {e}")))?
        .0;
    let sources: Vec<String> = r
        .try_get::<Json<Vec<String>>, _>("sources")
        .map_err(|e| CoreError::Invalid(format!("bad sources json: {e}")))?
        .0;
    Ok(Memory {
        id: r.try_get("id").context("decode memories.id")?,
        type_: MemoryType::from_str(&type_s)?,
        scope: r.try_get("scope").context("decode memories.scope")?,
        title: r
            .try_get::<Option<String>, _>("title")
            .context("decode memories.title")?,
        body: r.try_get("body").context("decode memories.body")?,
        confidence: r
            .try_get("confidence")
            .context("decode memories.confidence")?,
        status: MemoryStatus::from_str(&status_s)?,
        tags,
        sources,
        created_at: ts_str(
            &r.try_get::<DateTime<Utc>, _>("created_at")
                .context("decode memories.created_at")?,
        ),
        modified_at: ts_str(
            &r.try_get::<DateTime<Utc>, _>("modified_at")
                .context("decode memories.modified_at")?,
        ),
        last_accessed_at: r
            .try_get::<Option<DateTime<Utc>>, _>("last_accessed_at")
            .context("decode memories.last_accessed_at")?
            .map(|dt| ts_str(&dt)),
        expires_at: r
            .try_get::<Option<DateTime<Utc>>, _>("expires_at")
            .context("decode memories.expires_at")?
            .map(|dt| ts_str(&dt)),
        trigger_at: r
            .try_get::<Option<DateTime<Utc>>, _>("trigger_at")
            .context("decode memories.trigger_at")?
            .map(|dt| ts_str(&dt)),
        fired_at: r
            .try_get::<Option<DateTime<Utc>>, _>("fired_at")
            .context("decode memories.fired_at")?
            .map(|dt| ts_str(&dt)),
    })
}

/// 行 → TranscriptRecord（owner 列 M18 v10 起所有 transcripts SELECT
/// 统一附带；M83 v20 起 purged_at、M86 v22 起 untrusted 再列尾）。
fn row_to_transcript(r: &sqlx::postgres::PgRow) -> anyhow::Result<TranscriptRecord> {
    Ok(TranscriptRecord {
        id: r.try_get("id").context("decode transcripts.id")?,
        at: ts_str(
            &r.try_get::<DateTime<Utc>, _>("at")
                .context("decode transcripts.at")?,
        ),
        owner: r.try_get("owner").context("decode transcripts.owner")?,
        machine: r.try_get("machine").context("decode transcripts.machine")?,
        project: r.try_get("project").context("decode transcripts.project")?,
        session_id: r
            .try_get("session_id")
            .context("decode transcripts.session_id")?,
        agent: r.try_get("agent").context("decode transcripts.agent")?,
        content: r.try_get("content").context("decode transcripts.content")?,
        purged_at: r
            .try_get::<Option<DateTime<Utc>>, _>("purged_at")
            .context("decode transcripts.purged_at")?
            .map(|dt| ts_str(&dt)),
        untrusted: r
            .try_get::<bool, _>("untrusted")
            .context("decode transcripts.untrusted")?,
    })
}

/// timestamptz → RFC3339 UTC 字符串（固定 9 位纳秒形式：PG 微秒精度补零，
/// 与 SQLite 侧同形——字符串定长，字典序 = 时间序）。
fn ts_str(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// webhooks 行解码（M64，模块级公共：list/update 共用；kinds JSONB
/// `::text` 读出后解析回 Vec，损坏 = 空集 fail-open——行由本 DAO 写入，
/// 损坏即外部手工改库，投递面退化为「订阅全部」可观测不炸调度器）。
fn pg_webhook_row(r: &sqlx::postgres::PgRow) -> anyhow::Result<crate::backend::WebhookRecord> {
    let kinds_text: Option<String> = r.try_get(3).context("decode webhook kinds")?;
    let kinds = kinds_text
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default();
    Ok(crate::backend::WebhookRecord {
        id: r.try_get(0).context("decode webhook id")?,
        url: r.try_get(1).context("decode webhook url")?,
        secret: r.try_get(2).context("decode webhook secret")?,
        kinds,
        enabled: r.try_get(4).context("decode webhook enabled")?,
        last_delivered_id: r.try_get(5).context("decode webhook cursor")?,
        created_at: ts_str(
            &r.try_get::<DateTime<Utc>, _>(6)
                .context("decode created_at")?,
        ),
    })
}

/// f32 切片 → pgvector 文本形 `'[0.1,0.2]'`。
fn vec_to_pg_text(vec: &[f32]) -> String {
    let mut s = String::with_capacity(vec.len() * 8 + 2);
    s.push('[');
    for (i, f) in vec.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&f.to_string());
    }
    s.push(']');
    s
}

/// pgvector 文本形 → f32 切片（坏文本返回 None，调用方跳行）。
fn parse_vec_text(s: &str) -> Option<Vec<f32>> {
    let t = s.trim().strip_prefix('[')?.strip_suffix(']')?;
    t.split(',').map(|p| p.trim().parse::<f32>().ok()).collect()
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
/// 修复单引号残片漏进 pg_dump argv；M6-B4 补齐双引号边界——libpq 两种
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
fn dsn_password(dsn: &str) -> Option<String> {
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
fn strip_dsn_password(dsn: &str) -> String {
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
/// 留残片）。
fn redact_dsn(dsn: &str) -> String {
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
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---- M23（spec §12.19）：Apache AGE 图谱查询面（[`crate::graph::AgeGraph`]
// 的 SQL 面——连接/探测/转义/cypher 语句构造；GraphBackend 语义层在
// crate::graph，两处共为本模块的查询/同步实现） ----

/// AGE 图名（T1 引导既定 `'lingtai'`；顶点 label `Memory` 属性
/// `{id,title,scope,type,status}`，边 label `RELATES` 属性 `{weight,reason}`）。
pub(crate) const AGE_GRAPH_NAME: &str = "lingtai";

/// AGE 图查询专用池上限（小：查询短平快，rebuild 串行；与 store 池独立
/// 计量——M20 守卫连接不在此池）。
const AGE_POOL_MAX: u32 = 2;

/// 边写 AGE 同步钩子（M23，spec §12.19，R-M23-2）：`graph_backend =
/// "age"` 时由 open 链注入（[`PgStore::set_edge_sync`]），在
/// [`StoreBackend::replace_edges`] 的事务连接上、提交前调用——**表写与
/// 图写同事务**（同库成立；AGE 图表与 memory_edges 同在 lingtai 库），
/// 钩子失败整批回滚（图不残留半写）。缺省不注入 = relational 零同步。
#[async_trait::async_trait]
pub trait EdgeSyncHook: Send + Sync {
    /// `edges` 为本批全换后的新边集（canonical 归一前的入参原样——
    /// 钩子内自行 [`canonical_edge`]）；空批 = 纯删形态。
    async fn after_replace_edges(
        &self,
        conn: &mut sqlx::PgConnection,
        src_id: &str,
        edges: &[NewEdge],
    ) -> anyhow::Result<()>;
}

/// openCypher 字符串字面量转义（M23，拼接通道的注入防线）：AGE 词法器
/// （ag_scanner.l 实测源）支持 `\" \' \/ \\ \b \f \n \r \t \uXXXX`——本
/// 转义器输出恰为其子集；NUL（\u0000 词法器拒绝）明确报错。openCypher
/// 文本无参数绑定通道（cypher `$$` 字面串不吃 SQL 参数；AGE v1.5 第三参
/// 须裸 Param 节点且 agtype 二进制编码 sqlx 不可产——T2 探针实测），故
/// 全部字符串值经本转义后拼接。
pub(crate) fn cypher_escape(s: &str) -> anyhow::Result<String> {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            // Critical-1（T2 评审）：`$` 必须转义——外层 SQL 以无标签
            // `$$...$$` 美元引用包 cypher 体，值里的裸 `$`（尤其 `$$`）
            // 会提前闭合引用、余文成为外层 SQL 记号（数据驱动的语句
            // 注入面：reason/title/scope 均为自由文本可达）。
            // `\uXXXX` 词法器还原（探针实证），SQL 文本不再出现裸 `$`。
            '$' => out.push_str("\\u0024"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            // Minor-5：NUL 真报错——AGE 词法器拒绝 `\u0000`（「Unicode
            // code point value 0000 is not allowed」，词法器源实证；
            // 此前文档称报错而实际输出 `\u0000`，自相矛盾，修正为真报错）
            '\0' => anyhow::bail!(
                "字符串含 NUL（U+0000）——openCypher 字面量不可表示（AGE 词法器拒绝 \\u0000），拒绝拼入 cypher"
            ),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    Ok(out)
}

/// 种子 id 集 → cypher `IN [...]` 字面列表（M23）：**校验后拼接**——id
/// 域为 ULID/字母数字（`[A-Za-z0-9_-]`，长 ≤128），任一不符明确报错
/// （fail-closed：外部输入进 cypher 文本的唯一通道，白名单校验使引号/
/// 反斜杠/美元引用在构造上不可达——比转义更强的注入防线）。
/// 种子 id 白名单判定（M23，R-M23-9）：id 域 ULID/字母数字口径
/// （`[A-Za-z0-9_-]`，长 ≤128）。白名单外的 seed 串**视同无匹配**（返回
/// 空集不报错——与 relational 等价：ULID 域外 id 在表内恒无行，edges_for
/// 绑定后自然空集；「无匹配即空集」是两实现统一的种子语义，seed 记忆
/// 存在性 404 由 T3 handler 判定，与图后端解耦）。白名单本身仍是注入
/// 防线：引号/反斜杠/`$` 在构造上不可达，拼接无需转义。
fn is_cypher_seed_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 白名单内 seed 集 → cypher `IN [...]` 字面列表（调用方先行过滤白名单
/// 外项——见 [`age_neighborhood`] 的 R-M23-9 空集语义）。
fn cypher_seed_id_list(ids: &[&str]) -> String {
    ids.iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// 顶点元数据（表侧行 → cypher 顶点 `SET` 子句体）：title 缺席置 null
///（清掉可能残留的旧值——SET 无条件覆写，重复写刷新元数据）；行缺席
///（悬空端点——写路径校验不可达的防御面）返回 None（不刷元数据，裸
/// 顶点拓扑在场，查询面经 `n.scope IS NOT NULL` 过滤不外泄）。
fn cypher_vertex_set_body(var: &str, meta: &crate::graph::VertexMeta) -> anyhow::Result<String> {
    let (title, scope, type_, status) = meta;
    let title = match title {
        Some(t) => format!("'{}'", cypher_escape(t)?),
        None => "null".to_string(),
    };
    Ok(format!(
        "{var}.title = {title}, {var}.scope = '{}', {var}.type = '{}', {var}.status = '{}'",
        cypher_escape(scope)?,
        cypher_escape(type_)?,
        cypher_escape(status)?,
    ))
}

/// **AGE rc0 语义防御（探针实测，两阶段顶点写）**：`MERGE ... SET` 的
/// SET 在「同语句内部分顶点为新建」形态下被**静默丢弃**（fresh+fresh
/// 恒落、exists+fresh 丢 fresh 侧——rc0 解析器缺陷），`ON CREATE SET` /
/// `ON MATCH SET` 则整体语法错误。可靠形态 = ① 裸 MERGE 确保在场 →
/// ② `MATCH (n:Memory {id}) SET ...`（MATCH 到的顶点 SET 恒落）。
/// 本函数发①：两端点（+可选边）裸 MERGE。
fn cypher_bare_merge(a: &str, b: &str, with_edge: bool) -> anyhow::Result<String> {
    let edge = if with_edge {
        " MERGE (a)-[r:RELATES]->(b)"
    } else {
        ""
    };
    Ok(format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
         MERGE (a:Memory {{id: '{}'}}) MERGE (b:Memory {{id: '{}'}}){edge} \
         $$) AS (v agtype)",
        cypher_escape(a)?,
        cypher_escape(b)?,
    ))
}

/// 两阶段顶点写的②：单顶点元数据刷新（meta None = 悬空端点防御跳过）。
fn cypher_set_vertex(
    id: &str,
    meta: Option<&crate::graph::VertexMeta>,
) -> anyhow::Result<Option<String>> {
    match meta {
        Some(m) => Ok(Some(format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (n:Memory {{id: '{}'}}) SET {} \
             $$) AS (v agtype)",
            cypher_escape(id)?,
            cypher_vertex_set_body("n", m)?,
        ))),
        None => Ok(None),
    }
}

/// AgeGraph 开链（M23，open 链 `graph_backend = "age"` 分支入口）：
/// ① 扩展预检（裸连接探 `pg_extension`）——缺席**明确报错**（R-M23-5：
/// 不静默回落 relational），文案含 CREATE EXTENSION 指引；
/// ② 专用池（after_connect 挂 `LOAD 'age'` + `search_path` 首位
/// ag_catalog——T1 探针：缺 LOAD → unhandled cypher(cstring)；缺
/// search_path → AGE 内部操作符解析失败；专用池隔离，store 会话名称
/// 解析零污染）；
/// ③ 图 `'lingtai'` 在场性（幂等 check-then-create；M20 单写者守卫下
/// 无并发竞态）。
pub(crate) async fn age_attach(dsn: &str) -> anyhow::Result<crate::graph::AgeGraph> {
    // ① 扩展预检：裸连接（不带 AGE 会话前置——扩展缺席时 LOAD 先炸，
    // 探针须在池建立前给出面向部署的明确文案）
    let mut probe = <sqlx::PgConnection as sqlx::Connection>::connect(dsn)
        .await
        .with_context(|| format!("connect AGE probe at {}", redact_dsn(dsn)))?;
    let present = sqlx::query("SELECT 1 FROM pg_extension WHERE extname = 'age'")
        .fetch_optional(&mut probe)
        .await
        .context("probe pg_extension for age")?;
    drop(probe);
    anyhow::ensure!(
        present.is_some(),
        "graph_backend = \"age\" 但库 {} 无 AGE 扩展（R-M23-5：不静默回落 relational）。\
         请由 DBA 预建：CREATE EXTENSION age;（Apache AGE，PG16 线——镜像 lingtai-age:pg16 \
         编译版或 apache/age 官方镜像；非超级用户会话另需 session_preload_libraries='age' \
         免逐会话 LOAD）；图 'lingtai' 将在就位后自动创建。\
         或改 [storage.postgres] graph_backend = \"relational\"（既有递归 CTE 行为，零功能损失）",
        redact_dsn(dsn)
    );
    // ② 专用池：每连接 AGE 会话前置
    let pool = PgPoolOptions::new()
        .max_connections(AGE_POOL_MAX)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("LOAD 'age'")
                    .execute(&mut *conn)
                    .await
                    .map_err(|e| {
                        sqlx::Error::InvalidArgument(format!(
                            "AGE 会话前置 LOAD 'age' 失败：{e}（非超级用户会话可能无 LOAD 权限——\
                             DBA 可设 session_preload_libraries = 'age' 免逐会话 LOAD）"
                        ))
                    })?;
                sqlx::query("SET search_path = ag_catalog, \"$user\", public")
                    .execute(&mut *conn)
                    .await?;
                Ok(())
            })
        })
        .connect(dsn)
        .await
        .with_context(|| format!("connect AGE graph pool at {}", redact_dsn(dsn)))?;
    // ③ 图在场性（幂等）
    let graphs: Vec<String> = sqlx::query("SELECT name FROM ag_catalog.ag_graph")
        .fetch_all(&pool)
        .await
        .context("list AGE graphs")?
        .iter()
        .map(|r| r.try_get::<String, _>(0).context("decode graph name"))
        .collect::<anyhow::Result<Vec<_>>>()?;
    if !graphs.iter().any(|g| g == AGE_GRAPH_NAME) {
        sqlx::query(&format!(
            "SELECT ag_catalog.create_graph('{AGE_GRAPH_NAME}')"
        ))
        .execute(&pool)
        .await
        .with_context(|| format!("create AGE graph '{AGE_GRAPH_NAME}'"))?;
    }
    Ok(crate::graph::AgeGraph::from_pool(pool))
}

/// 表侧顶点元数据批查（id → (title, scope, type, status)；不在场缺席）。
/// AGE 池/事务连接的 search_path 均含 public——业务表非限定名可解析。
async fn fetch_vertex_meta(
    exec: &mut sqlx::PgConnection,
    ids: &[String],
) -> anyhow::Result<std::collections::HashMap<String, crate::graph::VertexMeta>> {
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(map);
    }
    let rows =
        sqlx::query("SELECT id, title, scope, type, status FROM memories WHERE id = ANY($1)")
            .bind(ids.to_vec())
            .fetch_all(exec)
            .await
            .context("fetch vertex meta (memories by ids)")?;
    for r in &rows {
        map.insert(
            r.try_get::<String, _>(0).context("decode meta id")?,
            (
                r.try_get::<Option<String>, _>(1)
                    .context("decode meta title")?,
                r.try_get::<String, _>(2).context("decode meta scope")?,
                r.try_get::<String, _>(3).context("decode meta type")?,
                r.try_get::<String, _>(4).context("decode meta status")?,
            ),
        );
    }
    Ok(map)
}

/// AGE 邻域查询（M23，AgeGraph::graph_neighborhood 的 SQL 面；AGE 池上
/// 执行——会话前置已由 after_connect 挂载）。边集 = 无向变长路径
/// `*1..{hops}` UNWIND 展开去重（与 edges_for 递归 CTE 双端展开语义
/// 等价——等价性由双容器用例锁定）；节点集 = 边端点的图内顶点（scope
/// 属性在场过滤——悬空裸顶点不外泄，与 relational 侧元数据缺席剔除
/// 同口径）；装配经 [`crate::graph::assemble_subgraph`]（canonical 归一
/// + 确定性排序，两实现同构）。
pub(crate) async fn age_neighborhood(
    pool: &PgPool,
    seed: &[String],
    hops: u32,
) -> anyhow::Result<crate::graph::SubGraph> {
    use crate::graph::{GraphNode, SubGraph};
    // R-M23-9 种子语义：白名单外 seed 串视同无匹配（不报错——与 relational
    // 等价：ULID 域外 id 表内恒无行；seed 存在性 404 由 T3 handler 判定）。
    // 全部 seed 落白名单外 → 空集不触库（与空种子口径一致）。
    let valid_seeds: Vec<&str> = seed
        .iter()
        .map(|s| s.as_str())
        .filter(|s| is_cypher_seed_id(s))
        .collect();
    if valid_seeds.is_empty() {
        return Ok(SubGraph::default());
    }
    let seed_list = cypher_seed_id_list(&valid_seeds);
    // 边集（拓扑）：变长路径 + UNWIND 展开（DISTINCT 在 Rust 侧收口——
    // agtype 的 DISTINCT 文本渲染形态不稳定（多列 DISTINCT 下 JSON 带引
    // 号），探针实测，不用）
    let sql_edges = format!(
        "SELECT s::text, d::text, agtype_to_float8(w), r::text \
         FROM cypher('{AGE_GRAPH_NAME}', $$ \
           MATCH (a:Memory)-[rels:RELATES*1..{hops}]-(b:Memory) WHERE a.id IN [{seed_list}] \
           UNWIND rels AS e \
           RETURN startNode(e).id AS s, endNode(e).id AS d, e.weight AS w, e.reason AS r \
         $$) AS (s agtype, d agtype, w agtype, r agtype)"
    );
    let rows = sqlx::query(&sql_edges)
        .fetch_all(pool)
        .await
        .context("AGE neighborhood edges (cypher)")?;
    let mut raw: Vec<(String, String, f64, String)> = Vec::with_capacity(rows.len());
    let mut endpoint_ids: Vec<String> = Vec::with_capacity(rows.len() * 2);
    for r in &rows {
        let s: String = r.try_get(0).context("decode AGE edge src")?;
        let d: String = r.try_get(1).context("decode AGE edge dst")?;
        let w: f64 = r.try_get(2).context("decode AGE edge weight")?;
        let reason: Option<String> = r.try_get(3).context("decode AGE edge reason")?;
        raw.push((s.clone(), d.clone(), w, reason.unwrap_or_default()));
        endpoint_ids.push(s);
        endpoint_ids.push(d);
    }
    if raw.is_empty() {
        return Ok(SubGraph::default());
    }
    // Important-2（T2 评审裁定）：节点元数据**自表装配**——AGE 只供拓扑
    // （边端点 id 集），title/scope/type/status 实时读 memories 表
    // （update_memory/set_status 改表即刻反映，无「陈旧至重启」窗口；
    // only_scope 按现行 scope 判定）。图内顶点属性降为拓扑锚（sync/
    // rebuild 仍写无妨，读不依赖）。表缺席的端点（悬空防御面）自然缺席
    // ——assemble_subgraph 的 fail-closed 剔除与 relational 同口径。
    endpoint_ids.sort();
    endpoint_ids.dedup();
    let mut conn = pool
        .acquire()
        .await
        .context("acquire conn for AGE neighborhood meta (M23)")?;
    let meta_rows = fetch_vertex_meta(&mut conn, &endpoint_ids).await?;
    let meta: std::collections::HashMap<String, GraphNode> = meta_rows
        .into_iter()
        .map(|(id, (title, scope, type_, status))| {
            (
                id.clone(),
                GraphNode {
                    id,
                    title,
                    scope,
                    type_,
                    status,
                },
            )
        })
        .collect();
    Ok(crate::graph::assemble_subgraph(raw, &meta))
}

/// AGE 增量边同步（M23，AgeGraph::sync_edges 的 SQL 面；独立事务，幂等
/// MERGE upsert——canonical 方向定向，与全量 rebuild/写路径同步同构）。
pub(crate) async fn age_sync_edges(pool: &PgPool, batch: &[Edge]) -> anyhow::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut endpoints: Vec<String> = Vec::with_capacity(batch.len() * 2);
    for e in batch {
        endpoints.push(e.src_id.clone());
        endpoints.push(e.dst_id.clone());
    }
    endpoints.sort();
    endpoints.dedup();
    let mut tx = pool.begin().await.context("begin tx for AGE sync_edges")?;
    let meta = fetch_vertex_meta(&mut tx, &endpoints).await?;
    for e in batch {
        let (a, b) = canonical_edge(&e.src_id, &e.dst_id);
        // 两阶段写（rc0 语义防御，见 [`cypher_bare_merge`]）：裸 MERGE
        // 端点+边 → 逐顶点 MATCH SET 元数据 → MATCH 边 SET 属性
        let mut stmts = vec![cypher_bare_merge(&a, &b, true)?];
        if let Some(sql) = cypher_set_vertex(&a, meta.get(&a))? {
            stmts.push(sql);
        }
        if let Some(sql) = cypher_set_vertex(&b, meta.get(&b))? {
            stmts.push(sql);
        }
        for sql in stmts {
            sqlx::query(&sql)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("AGE sync_edges vertex phase ({a} → {b})"))?;
        }
        let set = format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (a:Memory {{id: '{}'}})-[r:RELATES]->(b:Memory {{id: '{}'}}) \
             SET r.weight = {:?}, r.reason = '{}' \
             $$) AS (v agtype)",
            cypher_escape(&a)?,
            cypher_escape(&b)?,
            e.weight,
            cypher_escape(&e.reason)?,
        );
        sqlx::query(&set)
            .execute(&mut *tx)
            .await
            .with_context(|| format!("AGE SET edge props ({} → {})", a, b))?;
    }
    tx.commit().await.context("commit AGE sync_edges")?;
    Ok(())
}

/// AGE 全量重建（M23，AgeGraph::rebuild_graph 的 SQL 面；单事务：清图 →
/// 表全量重灌 → 返回表内边数）。端点元数据缺席的边跳过（INNER JOIN，
/// fail-closed——与邻域装配的缺席剔除同口径）。
pub(crate) async fn age_rebuild(pool: &PgPool) -> anyhow::Result<u64> {
    let mut tx = pool.begin().await.context("begin tx for AGE rebuild")?;
    sqlx::query(&format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ MATCH (n) DETACH DELETE n $$) AS (v agtype)"
    ))
    .execute(&mut *tx)
    .await
    .context("AGE rebuild: DETACH DELETE all")?;
    let rows = sqlx::query(
        "SELECT e.src_id, e.dst_id, e.weight, e.reason, \
                ma.title, ma.scope, ma.type, ma.status, \
                mb.title, mb.scope, mb.type, mb.status \
         FROM memory_edges e \
         JOIN memories ma ON ma.id = e.src_id \
         JOIN memories mb ON mb.id = e.dst_id \
         ORDER BY e.src_id, e.dst_id",
    )
    .fetch_all(&mut *tx)
    .await
    .context("AGE rebuild: read memory_edges + endpoint meta")?;
    let n = rows.len();
    for r in &rows {
        let src: String = r.try_get(0).context("decode rebuild src")?;
        let dst: String = r.try_get(1).context("decode rebuild dst")?;
        let weight: f64 = r.try_get(2).context("decode rebuild weight")?;
        let reason: String = r.try_get(3).context("decode rebuild reason")?;
        let meta_a = (
            r.try_get::<Option<String>, _>(4)
                .context("decode rebuild title a")?,
            r.try_get::<String, _>(5)
                .context("decode rebuild scope a")?,
            r.try_get::<String, _>(6).context("decode rebuild type a")?,
            r.try_get::<String, _>(7)
                .context("decode rebuild status a")?,
        );
        let meta_b = (
            r.try_get::<Option<String>, _>(8)
                .context("decode rebuild title b")?,
            r.try_get::<String, _>(9)
                .context("decode rebuild scope b")?,
            r.try_get::<String, _>(10)
                .context("decode rebuild type b")?,
            r.try_get::<String, _>(11)
                .context("decode rebuild status b")?,
        );
        // 两阶段写（rc0 语义防御，见 [`cypher_bare_merge`]）：裸 MERGE
        // 端点 → 逐顶点 MATCH SET → MATCH 端点 CREATE 内联属性边（先清图
        // 边恒新建，内联属性是探针实证的可靠落属性形态）
        let mut stmts = vec![cypher_bare_merge(&src, &dst, false)?];
        if let Some(sql) = cypher_set_vertex(&src, Some(&meta_a))? {
            stmts.push(sql);
        }
        if let Some(sql) = cypher_set_vertex(&dst, Some(&meta_b))? {
            stmts.push(sql);
        }
        for sql in stmts {
            sqlx::query(&sql)
                .execute(&mut *tx)
                .await
                .with_context(|| format!("AGE rebuild vertex phase ({src} → {dst})"))?;
        }
        let sql = format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (a:Memory {{id: '{}'}}) MATCH (b:Memory {{id: '{}'}}) \
             CREATE (a)-[:RELATES {{weight: {weight:?}, reason: '{}'}}]->(b) \
             $$) AS (v agtype)",
            cypher_escape(&src)?,
            cypher_escape(&dst)?,
            cypher_escape(&reason)?,
        );
        sqlx::query(&sql)
            .execute(&mut *tx)
            .await
            .with_context(|| format!("AGE rebuild edge ({src} → {dst})"))?;
    }
    tx.commit().await.context("commit AGE rebuild")?;
    Ok(n as u64)
}

/// replace_edges 同事务图同步（M23，R-M23-2——AgeGraph 的 EdgeSyncHook
/// 实现在 store 事务连接上的 SQL 面）：AGE 会话前置 → 删种子触达边
/// （无向匹配，canonical 序下 src 可落在任一侧——与表侧 DELETE 同域）
/// → MERGE 端点顶点（元数据自表侧，同事务已写可见）+ CREATE 新边集
/// （canonical 方向）。失败 → replace_edges 整体回滚。会话残留口径
/// （Minor-7）：`SET LOCAL` 事务级、提交/回滚即还原（store 会话名称
/// 解析零残留）；`LOAD 'age'` 是**会话级残留**——AGE 库驻留该连接至
/// 归还/断开（首次后幂等空转；仅库装载，不改 store SQL 的名称解析）。
pub(crate) async fn age_sync_replace_edges(
    conn: &mut sqlx::PgConnection,
    src_id: &str,
    edges: &[NewEdge],
) -> anyhow::Result<()> {
    sqlx::query("LOAD 'age'")
        .execute(&mut *conn)
        .await
        .context("LOAD 'age'（AGE 图同步前置）")?;
    sqlx::query("SET LOCAL search_path = ag_catalog, \"$user\", public")
        .execute(&mut *conn)
        .await
        .context("SET LOCAL search_path（AGE 图同步前置）")?;
    let mut endpoints: Vec<String> = Vec::with_capacity(edges.len() + 1);
    endpoints.push(src_id.to_string());
    endpoints.extend(edges.iter().map(|e| e.dst_id.clone()));
    endpoints.sort();
    endpoints.dedup();
    let meta = fetch_vertex_meta(conn, &endpoints).await?;
    // 删种子触达边（空批 = 纯删形态——与 replace_edges 语义对齐）
    let del = format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
         MATCH (a:Memory {{id: '{}'}})-[r:RELATES]-(b) DELETE r \
         $$) AS (v agtype)",
        cypher_escape(src_id)?
    );
    sqlx::query(&del)
        .execute(&mut *conn)
        .await
        .with_context(|| format!("AGE delete touching edges of {src_id}"))?;
    for e in edges {
        let (a, b) = canonical_edge(src_id, &e.dst_id);
        // 两阶段写（rc0 语义防御，见 [`cypher_bare_merge`]）：裸 MERGE
        // 端点 → 逐顶点 MATCH SET → CREATE 内联属性边（删触达在前 → 新
        // 边恒新建，内联属性是探针实证的可靠落属性形态）
        let mut stmts = vec![cypher_bare_merge(&a, &b, false)?];
        if let Some(sql) = cypher_set_vertex(&a, meta.get(&a))? {
            stmts.push(sql);
        }
        if let Some(sql) = cypher_set_vertex(&b, meta.get(&b))? {
            stmts.push(sql);
        }
        for sql in stmts {
            sqlx::query(&sql)
                .execute(&mut *conn)
                .await
                .with_context(|| format!("AGE sync vertex phase ({a} → {b})"))?;
        }
        let sql = format!(
            "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ \
             MATCH (a:Memory {{id: '{}'}}) MATCH (b:Memory {{id: '{}'}}) \
             CREATE (a)-[:RELATES {{weight: {:?}, reason: '{}'}}]->(b) \
             $$) AS (v agtype)",
            cypher_escape(&a)?,
            cypher_escape(&b)?,
            e.weight,
            cypher_escape(&e.reason)?,
        );
        sqlx::query(&sql)
            .execute(&mut *conn)
            .await
            .with_context(|| format!("AGE sync edge ({a} → {b}) in replace_edges tx"))?;
    }
    Ok(())
}

/// 清空 AGE 图（测试夹具用；rebuild 自带清空——本口独立暴露供夹具）。
#[cfg(test)]
pub(crate) async fn age_wipe_graph(pool: &PgPool) -> anyhow::Result<()> {
    sqlx::query(&format!(
        "SELECT * FROM cypher('{AGE_GRAPH_NAME}', $$ MATCH (n) DETACH DELETE n $$) AS (v agtype)"
    ))
    .execute(pool)
    .await
    .context("AGE wipe graph (test fixture)")?;
    Ok(())
}

/// dual_tests 的 PG 测试串行锁复用（graph_tests 的 relational / AGE 夹具
/// 与 dual_tests 触达同一实例的测试库——统一同一把锁）。
#[cfg(test)]
pub(crate) fn tests_pg_guard() -> &'static tokio::sync::Mutex<()> {
    &dual_tests::PG_GUARD
}

/// M23 拼接通道纯函数单测（T2 评审 Critical-1 补测）：转义器对美元引用
/// /引号/反斜杠/控制字符/多字节码点的形态，与种子白名单域。
#[cfg(test)]
mod age_escape_tests {
    use super::*;

    #[test]
    fn cypher_escape_neutralizes_dollar_quote_breakout() {
        // $$：美元引用逃逸防线——转义后 SQL 文本不再出现裸 $
        let e = cypher_escape("a$$b$c").unwrap();
        assert!(!e.contains('$'), "裸 $ 不得透出：{e:?}");
        assert_eq!(e, "a\\u0024\\u0024b\\u0024c");
        // 混合攻击面：$$ + 引号 + 反斜杠同串
        let e = cypher_escape("x$$'; --\\").unwrap();
        assert!(!e.contains('$'), "{e:?}");
        assert_eq!(e, "x\\u0024\\u0024\\'; --\\\\");
    }

    #[test]
    fn cypher_escape_quotes_backslash_and_breakout_punct() {
        // 引号/双引号/反斜杠转义；外层 SQL 记号字符（-;}){} 与空白原样
        // （cypher 单引号串内无特殊义，转义器无须处理）
        assert_eq!(cypher_escape("'-;}\"\\").unwrap(), "\\'-;}\\\"\\\\");
        // 命名控制字符
        assert_eq!(
            cypher_escape("\n\r\t\u{8}\u{c}").unwrap(),
            "\\n\\r\\t\\b\\f"
        );
        // 未命名控制字符与 DEL：\uXXXX 四位十六进制
        assert_eq!(cypher_escape("\u{1}\u{7f}").unwrap(), "\\u0001\\u007f");
    }

    #[test]
    fn cypher_escape_multibyte_passthrough_and_nul_rejects() {
        // >128 码点原样透传（UTF-8 直达——PG 文本与 cypher 串皆原生）
        assert_eq!(cypher_escape("中文 Café").unwrap(), "中文 Café");
        // NUL：真报错（Minor-5——AGE 词法器拒绝 \u0000，不可表示）
        let err = cypher_escape("a\0b").unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("NUL"), "文案点名 NUL：{msg}");
    }

    #[test]
    fn cypher_seed_whitelist_domain() {
        // 白名单内：ULID 形 + 字母数字/_/-
        assert!(is_cypher_seed_id("01JD8WQ7YTR4SE6AVR72B79TR"));
        assert!(is_cypher_seed_id("abc_XYZ-001"));
        // 白名单外：$$（美元引用）、引号、反斜杠、空白、空串、超长
        assert!(!is_cypher_seed_id("a$$b"));
        assert!(!is_cypher_seed_id("a'b"));
        assert!(!is_cypher_seed_id("a\\b"));
        assert!(!is_cypher_seed_id("a b"));
        assert!(!is_cypher_seed_id(""));
        assert!(!is_cypher_seed_id(&"x".repeat(129)));
        // 列表拼接：白名单内项直拼（构造上无引号/反斜杠/$ 可达）
        assert_eq!(cypher_seed_id_list(&["a1", "b2"]), "'a1','b2'");
    }
}

// ---- M3-2：双后端参数化契约测试（同一断言集，sqlite + pg 都绿是本任务核心交付） ----

#[cfg(test)]
mod dual_tests {
    use super::*;
    use crate::Lingtai;
    use crate::model::legacy_transcript_source;
    use crate::sqlite::SqliteStore;
    use std::sync::Arc;

    /// PG 用例串行锁（R-M3-7 单测试库）：tokio Mutex 跨 await 持有，
    /// 所有触达 PG 测试库的测试先取锁再 TRUNCATE，杜绝并行互踩。
    /// （M23 起 pub(crate)：graph_tests 的 relational 夹具触达同一库，
    /// 经 [`tests_pg_guard`] 复用同一把锁。）
    ///
    /// 2026-11-25 单容器三库矩阵统一锁面：`PgStore::connect` 无条件取
    /// `SERVE_GUARD_ADVISORY_KEY`（M20 实例级单写者语义），而三套测试库
    /// （lingtai_tantivy / lingtai_test / lingtai_age）合住同一 PG 实例
    /// 后，`pg_locks` 计数跨库可见——pgsearch / AGE 套各自独立锁并发时，
    /// M20 守卫断言（`count == 1`，集群口径）被他库同 key 锁假红。故
    /// pgsearch 与 AGE 夹具一律改取本锁（[`tests_pg_guard`]），与 tantivy
    /// 套互相串行。
    pub(crate) static PG_GUARD: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// 双后端用例集：sqlite 恒在（临时目录隔离，可并行）；pg 仅当
    /// `LINGTAI_TEST_PG_DSN` 已设（未设 → skip-warn，默认路径零依赖 PG）。
    /// 宿主结构持有 TempDir 与串行锁守卫，活到测试结束。
    ///
    /// M16：本容器的既有 PG 夹具全部显式 `bm25_backend = "tantivy"`
    ///（逃生舱 = M16 前现状——该容器无 pg_search，既有断言不动应全绿）；
    /// pg_search 主路径用例走 [`pgsearch_only`]（单容器三库矩阵下 =
    /// `lingtai-pg17-all` @15436 的 lingtai_test 库，
    /// `LINGTAI_TEST_PGSEARCH_DSN` skip-if-missing 门）。
    struct Harness {
        _dir: tempfile::TempDir,
        // M66（修正 M61 R-M61-2 注释语义反）：struct 字段**按声明序** drop
        // （M61 原注释误用局部变量逆序规则）——cases（含 PG 池 = M20 守卫
        // 会话持有者）声明在 _pg_guard **之前**，drop 时池先关、guard 后放
        // （与 M65 PgCase 同向）：半开连接滞留窗口推出互斥区外，下一用例
        // 取锁时旧池连接已先行关闭。
        cases: Vec<(&'static str, Arc<dyn StoreBackend>)>,
        _pg_guard: Option<tokio::sync::MutexGuard<'static, ()>>,
    }

    async fn harness() -> Harness {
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

    /// PG 独有用例宿主（M65，R-M65-1）：字段序裁定 = store 在前、guard 在
    /// 后——struct 字段按声明序 drop，使 store（sqlx 池 = M20 守卫会话持有者）**先于**
    /// PG_GUARD 释放，半开连接滞后窗口（colima 转发断开延迟）结构上被推出
    /// 互斥区外（M61 Harness 字段序同手法；M62 终审 IMP-1 收口）。
    struct PgCase {
        store: PgStore,
        _guard: tokio::sync::MutexGuard<'static, ()>,
    }

    /// PG 独有用例的 setup：同上，但只返回 PG store + 串行锁守卫。
    async fn pg_only() -> Option<PgCase> {
        let dsn = std::env::var("LINGTAI_TEST_PG_DSN").ok()?;
        let g = PG_GUARD.lock().await;
        let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
        store.truncate_for_test().await.expect("truncate PG 测试表");
        Some(PgCase { store, _guard: g })
    }

    /// pg_search 主路径用例的 setup（M16，spec §12.12-7）：`LINGTAI_TEST_PGSEARCH_DSN`
    /// skip-if-missing 门（未设 → None，用例跳过 PG 侧断言）。连接固定
    /// `Bm25Backend::PgSearch`（缺省主路径）。串行锁取 [`PG_GUARD`]
    /// （与 tantivy 套同一把）——2026-11-25 单容器三库合并后 connect 所取
    /// M20 守卫 key 跨库可见，独立锁并发会令 M20 守卫断言假红。
    async fn pgsearch_only() -> Option<PgCase> {
        let dsn = std::env::var("LINGTAI_TEST_PGSEARCH_DSN").ok()?;
        let g = PG_GUARD.lock().await;
        let store = PgStore::connect(&dsn, 2, Bm25Backend::PgSearch)
            .await
            .expect("LINGTAI_TEST_PGSEARCH_DSN 已设但连接失败");
        store.truncate_for_test().await.expect("truncate PG 测试表");
        Some(PgCase { store, _guard: g })
    }

    /// pg_search 主路径连接的 **harness 窗口内** 形态（M62 R2 修复）：
    /// 调用方经 [`harness`] 已持 [`PG_GUARD`]（`Harness::_pg_guard` 在场）
    /// 时使用——本函数**不再取进程内锁**（同任务对 tokio Mutex 重入 =
    /// 自死锁，T1 遗留形态），改走 [`PgStore::connect_with_pool_unguarded`]
    /// （M49 api 副本形态：不取实例级 advisory lock，可与 harness 持锁
    /// store 同实例并存）。
    ///
    /// 根因背景（R2，三轮全量并发定锤）：M20 session advisory lock 键固定
    /// 且**实例级**（跨库互斥，「换库隔离」不成立）；且 `drop(PgStore)` 后
    /// 守卫会话经 sqlx 池**异步**关闭——锁释放滞后于 store 生命周期。T1 的
    /// 「pgsearch 先行段（自带锁）→ 释放 → harness 再取锁连接」结构每测
    /// 两次持锁生命周期，第二段连接常撞上第一段（或他测）滞后释放的守卫
    /// 会话 → M20 fail-fast 假红。收口：单测试单 PG_GUARD 窗口 + 单
    /// advisory lock 生命周期（harness store 独占持锁），pgsearch 段以
    /// unguarded 副本并存。
    async fn pgsearch_under_guard() -> Option<PgStore> {
        let dsn = std::env::var("LINGTAI_TEST_PGSEARCH_DSN").ok()?;
        let store = PgStore::connect_with_pool_unguarded(&dsn, 2, 4, Bm25Backend::PgSearch)
            .await
            .expect("LINGTAI_TEST_PGSEARCH_DSN 已设但连接失败");
        store.truncate_for_test().await.expect("truncate PG 测试表");
        Some(store)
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
        }
    }

    /// M85（R-M85-1..4，A1 记忆级 TTL）PG 等价测：与 sqlite
    /// `memory_ttl_semantics` 逐语义等价——TTL 过期行列表 exclude 面隐身 /
    /// 全量面可见、永续零漂移、get 带字段直取、归一落库（PG 绑
    /// TIMESTAMPTZ 经 parse 转换，RETURNING 归一串与 sqlite 同形）。
    #[tokio::test]
    async fn memory_ttl_semantics_pg() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M85 TTL PG 用例跳过");
            return;
        };
        let s = &case.store;
        let mut expired = nm("过期临时偏好");
        expired.expires_at =
            Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
        let mut live = nm("未到期临时偏好");
        live.expires_at =
            Some(crate::backend::normalize_expires_at("2099-01-01T00:00:00Z").unwrap());
        let forever = nm("永续记忆");
        let e = s.add_memory(&expired).await.unwrap();
        let l = s.add_memory(&live).await.unwrap();
        let f = s.add_memory(&forever).await.unwrap();
        // 归一同形（RETURNING ts_str 归一——两后端字符串同形铁则）
        assert_eq!(
            l.expires_at.as_deref(),
            Some("2099-01-01T00:00:00.000000000Z"),
            "PG 归一串与 sqlite 同形"
        );
        // get 单条带字段直取
        let got = s.get_memory(&e.id).await.unwrap().unwrap();
        assert_eq!(
            got.expires_at.as_deref(),
            Some("2020-01-01T00:00:00.000000000Z")
        );
        // 列表 exclude 面隐身 / 全量面可见
        let vis = s
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
            .await
            .unwrap();
        let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
        assert!(!ids.contains(&e.id.as_str()), "过期行 exclude 面隐身");
        assert!(ids.contains(&l.id.as_str()) && ids.contains(&f.id.as_str()));
        let all = s
            .list_memories_ranged(None, None, None, None, None, None, None, false, 100, 0)
            .await
            .unwrap();
        assert_eq!(all.len(), 3, "全量面不过滤");
    }

    /// M96（T2，spec §四/§六/§七）到期触发四原语——门（active-only 治理门
    /// /一次性去重）+ ack 归零幂等 + memory.due/memory.ack 事件成对落档 +
    /// stats 两键。双后端参数化（沿 M85 TTL 等价测试先例）。
    #[tokio::test]
    async fn prospective_primitives_roundtrip() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let now = "2026-12-01T00:00:00Z";
            let past = "2026-11-01T00:00:00Z";
            // ① active 挂账行 → list 命中
            let mut m_active = nm("到期提醒：和小王复盘");
            m_active.trigger_at = Some(past.into());
            m_active.status = MemoryStatus::Active;
            let m_active = b.add_memory(&m_active).await.unwrap();
            // ② pending 行不触发（治理门：REST 写入落 pending 待人审，
            // 审过翻 active 才进扫描面）
            let mut m_pending = nm("待审的到期提醒");
            m_pending.trigger_at = Some(past.into());
            b.add_memory(&m_pending).await.unwrap();
            // ③ 无 trigger 行不触发（零漂移）
            let m_plain = b.add_memory(&nm("普通记忆无触发")).await.unwrap();
            let due = b.list_due_triggers(now, 100).await.unwrap();
            assert_eq!(
                due.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                vec![m_active.id.clone()],
                "[{name}] 仅 active 挂账未触发行入候选"
            );
            // ④ fire：fired_at 落账 + memory.due 事件 + 二次 list 空（一次性）
            let n = b
                .fire_due_triggers(std::slice::from_ref(&m_active.id), now)
                .await
                .unwrap();
            assert_eq!(n, 1, "[{name}] fire 命中一行");
            assert!(
                b.list_due_triggers(now, 100).await.unwrap().is_empty(),
                "[{name}] fired_at 落账后不再进扫描面（一次性去重键）"
            );
            let fired_row = b.get_memory_quiet(&m_active.id).await.unwrap().unwrap();
            assert!(
                fired_row.fired_at.is_some(),
                "[{name}] fire 后 fired_at 可读回"
            );
            let evs = b.list_recent_events(10).await.unwrap();
            assert!(
                evs.iter()
                    .any(|(_, kind, ..)| kind == crate::backend::MEMORY_DUE_EVENT_KIND),
                "[{name}] memory.due 事件落档"
            );
            // ⑤ ack：两字段归零 + memory.ack 事件 + 幂等 no-op。
            // R-M96-T4b：事件 actor = 传入调用者（ack 是人机消费确认——
            // REST human:<user> / MCP 会话用户名或 "agent"）；fire 的
            // actor 恒 "prospective" 系统常量（系统行为，两口径分流）
            let n = b.ack_trigger(&m_active.id, "t2-acker").await.unwrap();
            assert_eq!(n, 1, "[{name}] ack 归零一行");
            let acked = b.get_memory_quiet(&m_active.id).await.unwrap().unwrap();
            assert!(
                acked.trigger_at.is_none() && acked.fired_at.is_none(),
                "[{name}] ack 双置 NULL（行保留普通记忆化）"
            );
            assert_eq!(
                b.ack_trigger(&m_active.id, "t2-acker").await.unwrap(),
                0,
                "[{name}] 重复 ack no-op"
            );
            assert_eq!(
                b.ack_trigger(&m_plain.id, "t2-acker").await.unwrap(),
                0,
                "[{name}] 无 trigger 行 ack no-op"
            );
            let evs = b.list_recent_events(10).await.unwrap();
            assert!(
                evs.iter()
                    .any(|(_, kind, ..)| kind == crate::backend::MEMORY_ACK_EVENT_KIND),
                "[{name}] memory.ack 事件落档（due→ack 成对可查）"
            );
            let ack_ev = evs
                .iter()
                .find(|(_, kind, ..)| kind == crate::backend::MEMORY_ACK_EVENT_KIND)
                .unwrap();
            assert_eq!(
                ack_ev.2, "t2-acker",
                "[{name}] ack 事件 actor=调用者（R-M96-T4b）"
            );
            let due_ev = evs
                .iter()
                .find(|(_, kind, ..)| kind == crate::backend::MEMORY_DUE_EVENT_KIND)
                .unwrap();
            assert_eq!(
                due_ev.2, "prospective",
                "[{name}] fire 事件 actor 恒系统常量（不随 ack 联动漂移）"
            );
            // ⑥ stats：pending=1（m_pending 治理门内挂账）+ fired_24h（重挂
            // 一条 fire 验证；已 ack 的 m_active 被 trigger_at IS NULL 天然排除）
            let mut m2 = nm("第二条到期提醒");
            m2.trigger_at = Some(past.into());
            m2.status = MemoryStatus::Active;
            let m2 = b.add_memory(&m2).await.unwrap();
            b.fire_due_triggers(std::slice::from_ref(&m2.id), now)
                .await
                .unwrap();
            let (pending, fired) = b.prospective_stats(now).await.unwrap();
            assert_eq!(pending, 1, "[{name}] 挂账未触发计数（pending 行也计）");
            assert_eq!(fired, 1, "[{name}] 24h 窗口已触发未 ack 计数");
        }
    }

    /// M96（T7，spec §六）到期目录原语（消费面）：窗口谓词（超窗出局）/
    /// ack 出局 / 挂账未触发行出局 / scope 段过滤（精确 + 尾星前缀）/
    /// fired_at 升序（最老先呈现——待办队列语义，扫描侧「最老先触发」
    /// 同构）/ limit 截断。双后端参数化（固定时钟——谓词边界不依赖墙钟，
    /// T2 roundtrip 同款形态）。
    #[tokio::test]
    async fn fired_due_listing_dual() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 固定时钟（2026-12-02T00:00:00Z）：fire 时刻相对它取偏移
            let now = "2026-12-02T00:00:00Z";
            let mk = |scope: &str, body: &str| {
                let mut m = nm(body);
                m.scope = scope.into();
                m.trigger_at = Some("2020-01-01T00:00:00Z".into());
                m.status = MemoryStatus::Active;
                m
            };
            let w1 = b
                .add_memory(&mk("personal:hjx", "两小时前触发的原语测行"))
                .await
                .unwrap();
            let w2 = b
                .add_memory(&mk("personal:hjx", "半小时前触发的原语测行"))
                .await
                .unwrap();
            let old = b
                .add_memory(&mk("personal:hjx", "超窗的原语测行"))
                .await
                .unwrap();
            let acked = b
                .add_memory(&mk("personal:hjx", "已确认的原语测行"))
                .await
                .unwrap();
            // 三段子 scope（尾星前缀段的命中面——personal:hjx* 应命中）
            let sub = b
                .add_memory(&mk("personal:hjx:proj", "三段子 scope 的原语测行"))
                .await
                .unwrap();
            let star_out = b
                .add_memory(&mk("personal:other", "前缀段外的原语测行"))
                .await
                .unwrap();
            // 挂账未触发对照（不 fire——fired_at IS NULL 出局键）
            let _unfired = b
                .add_memory(&mk("personal:hjx", "挂账未触发的原语测行"))
                .await
                .unwrap();
            for (id, at) in [
                (&w1.id, "2026-12-01T22:00:00Z"),
                (&w2.id, "2026-12-01T23:30:00Z"),
                (&old.id, "2026-11-30T23:00:00Z"),
                (&acked.id, "2026-12-01T23:00:00Z"),
                (&sub.id, "2026-12-01T21:00:00Z"),
                (&star_out.id, "2026-12-01T22:30:00Z"),
            ] {
                b.fire_due_triggers(std::slice::from_ref(id), at)
                    .await
                    .unwrap();
            }
            b.ack_trigger(&acked.id, "t7-dual-acker").await.unwrap();

            // ① 24h 窗口 + 精确段：恰 w1/w2 升序（unfired/acked/超窗出局）
            let got = b
                .list_fired_triggers(now, 86_400, Some("personal:hjx"), 100)
                .await
                .unwrap();
            assert_eq!(
                got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                vec![w1.id.clone(), w2.id.clone()],
                "[{name}] 窗口内精确段行升序（ack/超窗/未触发出局）"
            );

            // ② 窗口收窄（90 分钟）：w1（2h 前触发）出局
            let got = b
                .list_fired_triggers(now, 5_400, Some("personal:hjx"), 100)
                .await
                .unwrap();
            assert_eq!(
                got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                vec![w2.id.clone()],
                "[{name}] 超窗出局（fired_at > now-window）"
            );

            // ③ 尾星前缀段：三段子 scope 行入列（personal:hjx* 子树命中；
            //    前缀段外的 personal:other 不入）
            let got = b
                .list_fired_triggers(now, 86_400, Some("personal:hjx*"), 100)
                .await
                .unwrap();
            assert_eq!(
                got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                vec![sub.id.clone(), w1.id.clone(), w2.id.clone()],
                "[{name}] 前缀段子树命中升序"
            );

            // ④ 无 scope 全库 + 48h 窗口：old 入列（升序首位）+ limit 截断
            let got = b.list_fired_triggers(now, 172_800, None, 3).await.unwrap();
            assert_eq!(
                got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                vec![old.id.clone(), sub.id.clone(), w1.id.clone()],
                "[{name}] 全库升序取前三（limit 截断保最老）"
            );
            let got = b
                .list_fired_triggers(now, 172_800, None, 100)
                .await
                .unwrap();
            assert_eq!(
                got.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                vec![
                    old.id.clone(),
                    sub.id.clone(),
                    w1.id.clone(),
                    star_out.id.clone(),
                    w2.id.clone(),
                ],
                "[{name}] 全库升序全量（ack 出局键贯穿）"
            );
        }
    }

    /// M96（T7 fix1，F-2）窗口饱和钳：退化输入不 panic/不 Err——三重
    /// 险面（chrono `Duration::seconds` 在 >9.22e15 直接 panic / `DateTime`
    /// 减法安全域 ≈8.3e12 秒 / **PG TIMESTAMPTZ 下界 4713 BC（最紧，
    /// 窗口 >~2.1e11 秒 encode Err）**）由 [`crate::backend::
    /// MAX_DUE_WINDOW_SECS`] 钳 1e11 消除；钳后 cutoff 深过去 = 全量
    /// 窗口语义（命中观察）。双后端参数化（u64::MAX = try_from 失败臂；
    /// 9.3e15 = try_from 成功但超 Duration 域臂——审查实证的 panic 路径
    /// 各锁一臂；PG 臂由本测试实跑暴露 encode 域并驱动钳值收窄）。
    #[tokio::test]
    async fn fired_due_window_saturated_no_panic() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let now = "2026-12-02T00:00:00Z";
            let mut m = nm("饱和窗口钳测行");
            m.trigger_at = Some("2020-01-01T00:00:00Z".into());
            m.status = MemoryStatus::Active;
            let m = b.add_memory(&m).await.unwrap();
            b.fire_due_triggers(std::slice::from_ref(&m.id), "2026-12-01T00:00:00Z")
                .await
                .unwrap();
            for window in [u64::MAX, 9_300_000_000_000_000u64] {
                let got = b
                    .list_fired_triggers(now, window, Some("personal:hjx"), 100)
                    .await
                    .unwrap_or_else(|e| panic!("[{name}] window={window} 不应失败: {e}"));
                assert_eq!(got.len(), 1, "[{name}] 钳后全量窗口命中（window={window}）");
            }
        }
    }

    fn nt(session_id: &str, content: &str) -> NewTranscript {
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

    /// M18 Task 1：显式 owner 的转录夹具（nt 的 owner 参数化形态）。
    fn nt_owner(owner: &str, session_id: &str, content: &str) -> NewTranscript {
        NewTranscript {
            owner: owner.into(),
            ..nt(session_id, content)
        }
    }

    /// 快照/恢复工具可用性（缺省 PATH，可经 PG_DUMP_BIN/PG_RESTORE_BIN 覆盖）。
    fn dump_bin() -> String {
        std::env::var("PG_DUMP_BIN").unwrap_or_else(|_| "pg_dump".into())
    }

    fn tool_runs(bin: &str) -> bool {
        std::process::Command::new(bin)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    // ---- 基础读写（断言集移植自 sqlite.rs 单测，经 trait 面） ----

    #[tokio::test]
    async fn roundtrip_memory() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m = b.add_memory(&nm("会话中敲定 X 方案")).await.unwrap();
            assert_eq!(m.id.len(), 26, "[{name}] ULID");
            let got = b.get_memory(&m.id).await.unwrap().unwrap();
            assert_eq!(got.body, "会话中敲定 X 方案", "[{name}]");
            assert!(
                got.last_accessed_at.is_some(),
                "[{name}] get 应刷新 last_accessed_at"
            );
        }
    }

    /// M5-T1：批量回写命中时间双后端等价——只动传入 id、空切片空转、
    /// 未知 id 静默；时间戳 RFC3339 可解析且贴 now（1 天窗内）。
    /// 经 list_memories 读回（不经 get，避免其自带单条刷新污染观察）。
    #[tokio::test]
    async fn touch_accessed_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m1 = b.add_memory(&nm("回写甲")).await.unwrap();
            let m2 = b.add_memory(&nm("回写乙")).await.unwrap();
            let m3 = b.add_memory(&nm("不回写丙")).await.unwrap();

            // 空切片 → Ok 空转
            b.touch_accessed(&[]).await.unwrap();
            let mems = b
                .list_memories(None, None, None, None, None, 10, 0)
                .await
                .unwrap();
            assert!(
                mems.iter().all(|m| m.last_accessed_at.is_none()),
                "[{name}] 空切片不得回写任何行"
            );

            // 命中两条（含一条未知 id）：仅 m1/m2 落 last_accessed_at
            b.touch_accessed(&[m1.id.clone(), "01NOPE".into(), m2.id.clone()])
                .await
                .unwrap();
            let mems = b
                .list_memories(None, None, None, None, None, 10, 0)
                .await
                .unwrap();
            let accessed_of = |id: &str| {
                mems.iter()
                    .find(|m| m.id == id)
                    .unwrap()
                    .last_accessed_at
                    .clone()
            };
            assert!(accessed_of(&m3.id).is_none(), "[{name}] 未传入 id 不得回写");
            for id in [&m1.id, &m2.id] {
                let t = accessed_of(id)
                    .unwrap_or_else(|| panic!("[{name}] 传入 id {id} 应回写 last_accessed_at"));
                let t = chrono::DateTime::parse_from_rfc3339(&t)
                    .unwrap_or_else(|e| panic!("[{name}] 非 RFC3339：{t}（{e}）"));
                let delta = (Utc::now() - t.with_timezone(&Utc)).num_seconds().abs();
                assert!(delta < 86_400, "[{name}] 回写时间应贴 now（得 {delta}s）");
            }
        }
    }

    #[tokio::test]
    async fn update_writes_version_snapshot() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m = b.add_memory(&nm("v1")).await.unwrap();
            let mut upd = nm("v2");
            upd.body = "v2".into();
            let m2 = b
                .update_memory(&m.id, &upd, "human:hjx", "修正措辞")
                .await
                .unwrap();
            assert_eq!(m2.body, "v2", "[{name}]");
            assert_eq!(
                b.list_versions(&m.id).await.unwrap().len(),
                1,
                "[{name}] update 应落一条版本快照"
            );
        }
    }

    #[tokio::test]
    async fn transcript_upsert_and_get() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = b
                .upsert_transcript(&nt("s0", "[{\"role\":\"user\"}]"))
                .await
                .unwrap();
            assert_eq!(t.id.len(), 26, "[{name}]");
            let got = b.get_transcript(&t.id).await.unwrap().unwrap();
            assert_eq!(got.content, "[{\"role\":\"user\"}]", "[{name}]");
        }
    }

    // ---- transcripts 会话级 upsert ----

    #[tokio::test]
    async fn upsert_same_session_keeps_single_latest_row() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t1 = b.upsert_transcript(&nt("s1", "第一次全量")).await.unwrap();
            let t2 = b.upsert_transcript(&nt("s1", "第二次全量")).await.unwrap();
            assert_eq!(t1.id.len(), 26, "[{name}]");
            assert_ne!(t1.id, t2.id, "[{name}] 重传应生成新 ULID");
            let count = b
                .unprocessed_transcripts(None, u32::MAX, false)
                .await
                .unwrap()
                .len();
            assert_eq!(count, 1, "[{name}] 同 (machine, session_id) 只留一行");
            let got = b.get_transcript(&t2.id).await.unwrap().unwrap();
            assert_eq!(got.content, "第二次全量", "[{name}]");
            assert!(
                b.get_transcript(&t1.id).await.unwrap().is_none(),
                "[{name}] 旧行应被删除"
            );
        }
    }

    #[tokio::test]
    async fn upsert_different_sessions_coexist() {
        let h = harness().await;
        for (name, b) in &h.cases {
            b.upsert_transcript(&nt("s1", "a")).await.unwrap();
            b.upsert_transcript(&nt("s2", "b")).await.unwrap();
            let count = b
                .unprocessed_transcripts(None, u32::MAX, false)
                .await
                .unwrap()
                .len();
            assert_eq!(count, 2, "[{name}] 不同 session 各留一行");
        }
    }

    // ---- M14（spec §12.10-1）：替换三态双后端等价 ----

    /// 首次 None / 同内容 Unchanged / 恰含前缀 Growth / 差一字节与收缩
    /// Rewrite / 同 session 不同 machine 不构成替换——两后端逐 case 同判
    /// （判定纯字节，由 [`ReplaceKind::classify`] 单源承担，此处锁 DAO 面
    /// 的旧行读取与 (machine, session_id) 联合键）。
    #[tokio::test]
    async fn upsert_transcript_tristate_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 首次上传：replaced = None
            let first = b
                .upsert_transcript_tristate(&nt("s1", "内容甲"))
                .await
                .unwrap();
            assert!(first.replaced.is_none(), "[{name}] 首次上传");

            // 同内容 → Unchanged；旧记录 = 被删行本体（id/content/at 全同）
            let same = b
                .upsert_transcript_tristate(&nt("s1", "内容甲"))
                .await
                .unwrap();
            let (old, kind) = same.replaced.expect("[{name}] 重报必有旧行");
            assert_eq!(kind, ReplaceKind::Unchanged, "[{name}]");
            assert_eq!(old.id, first.record.id, "[{name}] 旧记录 id");
            assert_eq!(old.content, "内容甲", "[{name}] 旧记录 content");
            assert_eq!(old.at, first.record.at, "[{name}] 旧记录 at");
            assert_eq!(old.machine, "mac1", "[{name}] 旧记录 machine");

            // 恰含前缀 → Growth；差一字节 → Rewrite；收缩 → Rewrite
            let grown = b
                .upsert_transcript_tristate(&nt("s1", "内容甲+续写"))
                .await
                .unwrap();
            assert_eq!(
                grown.replaced.as_ref().unwrap().1,
                ReplaceKind::Growth,
                "[{name}] 恰含前缀"
            );
            let rewritten = b
                .upsert_transcript_tristate(&nt("s1", "内容甲+续些"))
                .await
                .unwrap();
            assert_eq!(
                rewritten.replaced.as_ref().unwrap().1,
                ReplaceKind::Rewrite,
                "[{name}] 末位差一字节（非追加）"
            );
            let shrunk = b
                .upsert_transcript_tristate(&nt("s1", "内容"))
                .await
                .unwrap();
            assert_eq!(
                shrunk.replaced.as_ref().unwrap().1,
                ReplaceKind::Rewrite,
                "[{name}] 收缩（回退）"
            );

            // 同 session 不同 machine：不构成替换
            let other_machine = NewTranscript {
                machine: "mac2".into(),
                ..nt("s1", "另一机器")
            };
            let other = b.upsert_transcript_tristate(&other_machine).await.unwrap();
            assert!(other.replaced.is_none(), "[{name}] 联合键含 machine");

            // M86（A6）：untrusted 位写读回显 + encode 门排除——两后端
            // 同断言（列尾投影与 NOT 谓词的等价面）
            let mut ext = nt("s-ext", "粘贴的外部网文");
            ext.untrusted = true;
            let ext_row = b.upsert_transcript_tristate(&ext).await.unwrap();
            assert!(ext_row.record.untrusted, "[{name}] upsert 回显 true 位");
            assert!(
                b.get_transcript(&ext_row.record.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .untrusted,
                "[{name}] 读面回 true 位"
            );
            let un = b.unprocessed_transcripts(None, 10, false).await.unwrap();
            assert!(
                un.iter().all(|t| !t.untrusted),
                "[{name}] 门排除 untrusted 行"
            );
            assert!(
                un.iter().any(|t| t.session_id == "s1"),
                "[{name}] 可信行照常进门"
            );
        }
    }

    // ---- M35（devpipeline Task 2）：时间保真 upsert 双后端等价 ----

    /// 显式 at（RFC3339，含非 UTC 偏移）→ 事件时间落库且两后端行形状
    /// 逐字节一致（UTC Z 形 Nanos——与墙钟行同款 normalize）；缺省 None
    /// → 墙钟（RFC3339 可解析即可，值本身不定）；非法 at → 双后端同拒。
    #[tokio::test]
    async fn upsert_transcript_timed_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let up = b
                .upsert_transcript_tristate_timed(
                    &nt("s-timed", "窗内消息拼接"),
                    Some("2026-11-15T10:10:05.016+08:00"),
                )
                .await
                .unwrap();
            assert_eq!(
                up.record.at, "2026-11-15T02:10:05.016000000Z",
                "[{name}] 显式 at 以事件时间落库（偏移输入 normalize 到 UTC Z）"
            );
            // 重捕获换 at：替换行 at 跟新值（upsert 语义对 at 同样成立）
            let up2 = b
                .upsert_transcript_tristate_timed(
                    &nt("s-timed", "改写"),
                    Some("2026-11-16T00:00:00Z"),
                )
                .await
                .unwrap();
            assert_eq!(
                up2.record.at, "2026-11-16T00:00:00.000000000Z",
                "[{name}] 替换行 at = 新事件时间"
            );
            // 缺省 None → 墙钟（既有路径零漂移）
            let wall = b
                .upsert_transcript_tristate_timed(&nt("s-timed-2", "内容"), None)
                .await
                .unwrap();
            assert!(
                chrono::DateTime::parse_from_rfc3339(&wall.record.at).is_ok(),
                "[{name}] None 走墙钟仍为 RFC3339：{}",
                wall.record.at
            );
            // 非法 at：fail-closed 拒绝（不静默墙钟）
            let err = b
                .upsert_transcript_tristate_timed(&nt("s-timed-3", "内容"), Some("not-a-time"))
                .await
                .unwrap_err();
            assert!(
                err.to_string().contains("at"),
                "[{name}] 错误应点名 at：{err:#}"
            );
        }
    }

    // ---- M14（spec §12.10-2）：memories_by_source_prefix 双后端等价 ----

    /// （M14，R-M14-7；M18 前 owner 恒 default）按 (owner, machine,
    /// session_id) 取会话最新行——两后端等价（audit 哈希门控对照的 DAO
    /// 底座：重捕获替换后返回的就是最新行，查无会话 → None）。
    #[tokio::test]
    async fn latest_transcript_for_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            assert!(
                b.latest_transcript_for("default", "mac1", "s-lt")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}] 查无会话 → None"
            );
            let first = b
                .upsert_transcript(&nt("s-lt", "第一次全量"))
                .await
                .unwrap();
            let got = b
                .latest_transcript_for("default", "mac1", "s-lt")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(got.id, first.id, "[{name}]");
            assert_eq!(got.content, "第一次全量", "[{name}]");
            assert_eq!(got.session_id, "s-lt", "[{name}]");

            // 重捕获（DELETE+INSERT）→ 最新行；联合键含 machine
            let second = b
                .upsert_transcript(&nt("s-lt", "第二次全量"))
                .await
                .unwrap();
            let got = b
                .latest_transcript_for("default", "mac1", "s-lt")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(got.id, second.id, "[{name}] 替换后即最新行");
            let other_machine = NewTranscript {
                machine: "mac2".into(),
                ..nt("s-lt", "另一机器")
            };
            b.upsert_transcript(&other_machine).await.unwrap();
            assert_eq!(
                b.latest_transcript_for("default", "mac1", "s-lt")
                    .await
                    .unwrap()
                    .unwrap()
                    .content,
                "第二次全量",
                "[{name}] 同 session 不同 machine 互不干扰"
            );
            assert_eq!(
                b.latest_transcript_for("default", "mac2", "s-lt")
                    .await
                    .unwrap()
                    .unwrap()
                    .content,
                "另一机器",
                "[{name}]"
            );
        }
    }

    // ---- M18 Task 1：owner 列（迁移 v10）+ owner 范围 upsert/latest 双后端等价 ----

    /// upsert 键含 owner：同 (machine, session_id) 不同 owner 两行共存；
    /// 同 owner 重传 → 单行新 ULID（只替换本人行，他人行不动）。
    #[tokio::test]
    async fn transcript_upsert_key_includes_owner() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let a1 = b
                .upsert_transcript(&nt_owner("alice", "s-own", "alice 全量"))
                .await
                .unwrap();
            let b1 = b
                .upsert_transcript(&nt_owner("bob", "s-own", "bob 全量"))
                .await
                .unwrap();
            let count = b
                .unprocessed_transcripts(None, u32::MAX, false)
                .await
                .unwrap()
                .len();
            assert_eq!(
                count, 2,
                "[{name}] 同 (machine, session_id) 不同 owner 两行共存"
            );
            assert_eq!(a1.owner, "alice", "[{name}] 落库记录携带 owner");
            assert_eq!(b1.owner, "bob", "[{name}]");

            // 同 owner 重传 → 单行新 id；他人行不受波及
            let a2 = b
                .upsert_transcript(&nt_owner("alice", "s-own", "alice 全量 v2"))
                .await
                .unwrap();
            let count = b
                .unprocessed_transcripts(None, u32::MAX, false)
                .await
                .unwrap()
                .len();
            assert_eq!(count, 2, "[{name}] 同 owner 重传只替换本人行");
            assert_ne!(a1.id, a2.id, "[{name}] 重传应生成新 ULID");
            assert!(
                b.get_transcript(&a1.id).await.unwrap().is_none(),
                "[{name}] alice 旧行被删"
            );
            assert!(
                b.get_transcript(&b1.id).await.unwrap().is_some(),
                "[{name}] bob 行不受 alice 重传影响"
            );
        }
    }

    /// latest_transcript_for 的 owner 范围：两 owner 同 machine+session 各
    /// 一行 → 按 owner 取对；他人查无 → None（双后端等价）。
    #[tokio::test]
    async fn latest_transcript_for_owner_scoped() {
        let h = harness().await;
        for (name, b) in &h.cases {
            b.upsert_transcript(&nt_owner("alice", "s-os", "alice 最新"))
                .await
                .unwrap();
            b.upsert_transcript(&nt_owner("bob", "s-os", "bob 最新"))
                .await
                .unwrap();
            let a = b
                .latest_transcript_for("alice", "mac1", "s-os")
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("[{name}] alice 行应在"));
            assert_eq!(a.owner, "alice", "[{name}]");
            assert_eq!(a.content, "alice 最新", "[{name}]");
            let bo = b
                .latest_transcript_for("bob", "mac1", "s-os")
                .await
                .unwrap()
                .unwrap_or_else(|| panic!("[{name}] bob 行应在"));
            assert_eq!(bo.owner, "bob", "[{name}]");
            assert_eq!(bo.content, "bob 最新", "[{name}]");
            assert!(
                b.latest_transcript_for("carol", "mac1", "s-os")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}] 他人（无行 owner）查无 → None"
            );
        }
    }

    /// 前缀命中返回完整行（含 status，按 id 升序）；数组任一元素命中即
    /// 入选；前缀比较逐字节精确（大小写宽容的误命中面在两后端同为空）。
    #[tokio::test]
    async fn memories_by_source_prefix_rows_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut m1 = nm("新格式命中");
            m1.sources = vec![
                "other:src".into(),
                format!("lt:t:mac1:s-1:{}", "ab".repeat(8)),
            ];
            let m1 = b.add_memory(&m1).await.unwrap();
            let mut m2 = nm("pending 之外的状态也要能读回");
            m2.status = MemoryStatus::Active;
            m2.sources = vec![format!("lt:t:mac1:s-1:{}", "cd".repeat(8))];
            let m2 = b.add_memory(&m2).await.unwrap();
            let mut m3 = nm("大小写近失");
            m3.sources = vec!["lt:t:mac1:S-1:deadbeefdeadbeef".into()];
            b.add_memory(&m3).await.unwrap();

            let rows = b.memories_by_source_prefix("lt:t:mac1:s-1:").await.unwrap();
            // M15 终审清偿：m1/m2 同毫秒创建时 ULID 随机部可逆序——期望先排序，
            // 断言的契约是"按 id 升序返回"而非"按插入序"（基线复跑 7/8 假失败）
            let mut want = vec![m1.id.clone(), m2.id.clone()];
            want.sort();
            assert_eq!(
                rows.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                want,
                "[{name}] 前缀命中按 id 升序，数组任一元素命中即入选"
            );
            let m2_row = rows.iter().find(|m| m.id == m2.id).expect("m2 必在命中集");
            assert_eq!(
                m2_row.status,
                MemoryStatus::Active,
                "[{name}] 整行含 status"
            );
            assert_eq!(m2_row.body, "pending 之外的状态也要能读回", "[{name}]");

            // 逐字节精确：大小写差异不命中（substr 等值 / starts_with 同口径）
            let mixed = b.memories_by_source_prefix("lt:t:mac1:S-1:").await.unwrap();
            assert_eq!(mixed.len(), 1, "[{name}] 大小写近失恰好命中自身键");
            assert_eq!(mixed[0].body, "大小写近失");

            // 与既有 id 口径同命中集
            assert_eq!(
                b.memories_by_source_prefix("lt:t:mac1:")
                    .await
                    .unwrap()
                    .iter()
                    .map(|m| m.id.clone())
                    .collect::<Vec<_>>(),
                b.memories_by_source("lt:t:mac1:").await.unwrap(),
                "[{name}] 与 memories_by_source 前缀语义一致"
            );
        }
    }

    // ---- M14（spec §12.10-2）：软失效联动门面（双后端等价） ----

    /// 门面经 [`Lingtai::open_with_backend`] 挂真实后端：记忆四状态
    /// （pending/active/conflict/archived）× 双查询格式（新格式前缀 /
    /// 旧格式精确）翻转矩阵——仅 pending/active → conflict；conflict 跳过
    /// 不堆版本链；archived 不动；无关会话/机器不受扰；事件审计一条。
    #[tokio::test]
    async fn invalidate_transcript_memories_matrix_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();

            // 被替换旧记录（M14 前存量形态：任意旧行）
            let first = b
                .upsert_transcript_tristate(&nt("s-1", "旧分支内容"))
                .await
                .unwrap();
            let old = first.record.clone();
            let legacy = legacy_transcript_source(&old);

            // 新格式前缀四状态 + 旧格式精确 pending + 无关前缀 active
            let mut pending = nm("新格式 pending 应失效");
            pending.sources = vec![format!("lt:t:mac1:s-1:{}", "aa".repeat(8))];
            let pending = b.add_memory(&pending).await.unwrap();
            let mut active = nm("新格式 active 应失效");
            active.status = MemoryStatus::Active;
            active.sources = vec![format!("lt:t:mac1:s-1:{}", "bb".repeat(8))];
            let active = b.add_memory(&active).await.unwrap();
            let mut conflict = nm("新格式 conflict 跳过");
            conflict.status = MemoryStatus::Conflict;
            conflict.sources = vec![format!("lt:t:mac1:s-1:{}", "cc".repeat(8))];
            let conflict = b.add_memory(&conflict).await.unwrap();
            let mut archived = nm("新格式 archived 不动");
            archived.status = MemoryStatus::Archived;
            archived.sources = vec![format!("lt:t:mac1:s-1:{}", "dd".repeat(8))];
            let archived = b.add_memory(&archived).await.unwrap();
            let mut legacy_pending = nm("旧格式精确 pending 应失效");
            legacy_pending.sources = vec![legacy.clone()];
            let legacy_pending = b.add_memory(&legacy_pending).await.unwrap();
            let mut other_session = nm("其它会话不受扰");
            other_session.status = MemoryStatus::Active;
            other_session.sources = vec![format!("lt:t:mac1:s-2:{}", "ee".repeat(8))];
            let other_session = b.add_memory(&other_session).await.unwrap();

            let n = lt.invalidate_transcript_memories(&old).await.unwrap();
            assert_eq!(n, 3, "[{name}] pending+active（新格式）+ 旧格式 pending");

            // 逐条断言终态与版本链
            async fn expect(
                b: &Arc<dyn StoreBackend>,
                lt: &Lingtai,
                name: &str,
                id: &str,
                status: MemoryStatus,
                versions: usize,
            ) {
                let m = b.get_memory_quiet(id).await.unwrap().unwrap();
                assert_eq!(m.status, status, "[{name}] {id} 终态");
                assert_eq!(
                    lt.versions_of(id).await.unwrap().len(),
                    versions,
                    "[{name}] {id} 版本链行数"
                );
            }
            expect(b, &lt, name, &pending.id, MemoryStatus::Conflict, 1).await;
            expect(b, &lt, name, &active.id, MemoryStatus::Conflict, 1).await;
            expect(b, &lt, name, &conflict.id, MemoryStatus::Conflict, 0).await;
            expect(b, &lt, name, &archived.id, MemoryStatus::Archived, 0).await;
            expect(b, &lt, name, &legacy_pending.id, MemoryStatus::Conflict, 1).await;
            expect(b, &lt, name, &other_session.id, MemoryStatus::Active, 0).await;

            // 失效快照的 reason/actor 按 R-M14-2
            let v = lt.versions_of(&pending.id).await.unwrap();
            assert_eq!(v[0].1, "capture", "[{name}] actor");
            assert_eq!(
                v[0].2.as_deref(),
                Some(
                    format!(
                        "transcript rewritten: session re-captured (machine={}, session={})",
                        "mac1", "s-1"
                    )
                    .as_str()
                ),
                "[{name}] reason"
            );

            // 事件审计一条（零漂移面之外的新增面；kind/actor/payload）
            let payloads = b
                .latest_event_payloads(&["memories.invalidated".to_string()])
                .await
                .unwrap();
            assert_eq!(payloads.len(), 1, "[{name}]");
            let payload = payloads[0].1.as_ref().expect("[{name}] payload 在场");
            assert_eq!(payload["machine"], "mac1", "[{name}]");
            assert_eq!(payload["session"], "s-1", "[{name}]");
            assert_eq!(payload["overflow"], 0, "[{name}] 无溢出");
            let ids = payload["memory_ids"].as_array().unwrap();
            assert_eq!(ids.len(), 3, "[{name}] 失效条目全列");
            for id in [&pending.id, &active.id, &legacy_pending.id] {
                assert!(
                    ids.iter().any(|v| v.as_str() == Some(id.as_str())),
                    "[{name}] {id} 在事件 payload"
                );
            }
        }
    }

    /// 幂等（R-M14-2）：连续两次联动重报，第二次返回 0、版本链行数不增、
    /// 不再落第二条事件；旧格式近失（差 id/差日期）不受扰——精确键语义。
    #[tokio::test]
    async fn invalidate_transcript_memories_idempotent_and_legacy_exact() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let first = b
                .upsert_transcript_tristate(&nt("s-1", "旧分支内容"))
                .await
                .unwrap();
            let old = first.record.clone();
            let legacy = legacy_transcript_source(&old);

            let mut m = nm("旧格式 pending");
            m.sources = vec![legacy.clone()];
            let m = b.add_memory(&m).await.unwrap();
            // 旧格式近失：同 machine 差 id / 差一位日期
            let mut near_id = nm("旧格式近失：差 id");
            near_id.sources = vec![format!(
                "lt:t:mac1:{}:{}",
                old.at.split('T').next().unwrap(),
                "01jdz0zzzzzzzzzzzzzzzzzzzz"
            )];
            let near_id = b.add_memory(&near_id).await.unwrap();
            let mut near_date = nm("旧格式近失：差日期");
            near_date.sources = vec![format!("lt:t:mac1:2026-01-01:{}", old.id)];
            let near_date = b.add_memory(&near_date).await.unwrap();

            let n1 = lt.invalidate_transcript_memories(&old).await.unwrap();
            let v1 = lt.versions_of(&m.id).await.unwrap().len();
            let n2 = lt.invalidate_transcript_memories(&old).await.unwrap();
            let v2 = lt.versions_of(&m.id).await.unwrap().len();
            assert_eq!((n1, n2), (1, 0), "[{name}] 第二次联动零命中");
            assert_eq!((v1, v2), (1, 1), "[{name}] 版本链不堆（幂等铁则）");
            assert_eq!(
                b.get_memory_quiet(&near_id.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                MemoryStatus::Pending,
                "[{name}] 旧格式近失（差 id）不受扰"
            );
            assert_eq!(
                b.get_memory_quiet(&near_date.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                MemoryStatus::Pending,
                "[{name}] 旧格式近失（差日期）不受扰"
            );

            // 事件恰一条（第二次幂等轮不落）
            let events = b.list_recent_events(10).await.unwrap();
            let count = events
                .iter()
                .filter(|(_, kind, _, _)| kind == "memories.invalidated")
                .count();
            assert_eq!(count, 1, "[{name}] 幂等轮不落第二条事件");
        }
    }
    /// （M83，spec 2026-11-28；与 sqlite.rs
    /// `purge_expired_transcripts_semantics` 逐断言等价——PG 独用宿主：
    /// at 直改需 sqlx〔harness 的 dyn trait 面〕无同步 conn 口）：
    /// 过期 tombstone 化 + active 引用豁免（**双形态 R-M91-18**：旧
    /// 行 id 指针 + 内容寻址 session_id 指针）+ 水位豁免 + 未到期不动 +
    /// 幂等 + list 过滤/unprocessed 排除 + count 同口径。
    #[tokio::test]
    async fn purge_expired_transcripts_semantics_pg() {
        let Some(c) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M83 保留清理 PG 用例跳过");
            return;
        };
        let b = &c.store;
        let mut ids = Vec::new();
        for (i, sess) in ["s-normal", "s-cc", "s-refd", "s-unenc", "s-recent"]
            .iter()
            .enumerate()
        {
            ids.push(
                b.upsert_transcript(&nt(sess, &format!("内容{i}")))
                    .await
                    .unwrap()
                    .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // at 直改（TIMESTAMPTZ）
        let old = "2026-10-19T00:00:00Z";
        let fresh = "2026-11-25T00:00:00Z";
        for (i, id) in ids.iter().enumerate() {
            let at = if i == 4 { fresh } else { old };
            sqlx::query("UPDATE transcripts SET at = $1::timestamptz WHERE id = $2")
                .bind(at)
                .bind(id)
                .execute(&b.pool)
                .await
                .unwrap();
        }
        // 水位 = 第三条 ids[2]（normal/cc/refd 已提炼；unenc/recent 未）
        b.set_dream_state("enc:o:default", &ids[2]).await.unwrap();
        // active 记忆引用第三条（旧行 id 指针）
        let mut m = nm("引用宿主");
        m.status = MemoryStatus::Active;
        m.scope = "personal:default".into();
        m.sources = vec![format!("lt:t:mac1:20261019:{}", ids[2])];
        b.add_memory(&m).await.unwrap();
        // active 记忆引用第二条（M91 内容寻址指针，R-M91-18 双形态豁免）
        let mut m_cc = nm("新代指针宿主");
        m_cc.status = MemoryStatus::Active;
        m_cc.scope = "personal:default".into();
        m_cc.sources = vec![format!("lt:t:mac1:s-cc:{}", "ab".repeat(8))];
        b.add_memory(&m_cc).await.unwrap();

        let now = "2026-11-28T12:00:00.000000000Z";
        assert_eq!(
            b.count_expired_transcripts(30, now).await.unwrap(),
            1,
            "预警口径：仅 normal 会清"
        );
        assert_eq!(b.purge_expired_transcripts(30, 100, now).await.unwrap(), 1);

        let purged = b.get_transcript(&ids[0]).await.unwrap().unwrap();
        assert_eq!(purged.content, "");
        assert!(purged.purged_at.is_some());
        assert_eq!(purged.machine, "mac1", "元数据留驻");
        for id in &ids[1..] {
            let row = b.get_transcript(id).await.unwrap().unwrap();
            assert!(row.purged_at.is_none(), "{id} 不应被清理");
        }
        // 幂等
        assert_eq!(b.purge_expired_transcripts(30, 100, now).await.unwrap(), 0);
        // list 默认滤 / include 可见
        let listed = b
            .list_transcripts(&TranscriptFilter::default(), 10, 0)
            .await
            .unwrap();
        assert_eq!(listed.len(), 4);
        assert!(listed.iter().all(|t| t.id != ids[0]));
        let f = TranscriptFilter {
            include_purged: true,
            ..TranscriptFilter::default()
        };
        let listed = b.list_transcripts(&f, 10, 0).await.unwrap();
        assert_eq!(listed.len(), 5);
        // unprocessed 排除 purged
        let un = b.unprocessed_transcripts(None, 100, false).await.unwrap();
        assert!(un.iter().all(|t| t.id != ids[0]));
    }

    /// （M91 T6；与 sqlite.rs `purge_expired_transcripts_ids_form` 逐断言
    /// 等价——PG 独用宿主）[`PgStore::purge_expired_transcripts_ids`]：
    /// `UPDATE ... RETURNING t.id` 单语句——同谓词同批次同豁免，返回实际
    /// tombstone 化行 id 集（保留清理的索引联动消费面）；行确已清；
    /// 幂等空集；u64 形态 = len（两形态逐调用等价）。
    #[tokio::test]
    async fn purge_expired_transcripts_ids_form_pg() {
        let Some(c) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M91 ids 形态 PG 用例跳过");
            return;
        };
        let b = &c.store;
        let mut ids = Vec::new();
        for (i, sess) in ["s-ids-a", "s-ids-b", "s-ids-new"].iter().enumerate() {
            ids.push(
                b.upsert_transcript(&nt(sess, &format!("内容{i}")))
                    .await
                    .unwrap()
                    .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // at 直改（TIMESTAMPTZ）：前两条过期、第三条未到期
        let old = "2026-10-19T00:00:00Z";
        let fresh = "2026-11-25T00:00:00Z";
        for (i, id) in ids.iter().enumerate() {
            let at = if i == 2 { fresh } else { old };
            sqlx::query("UPDATE transcripts SET at = $1::timestamptz WHERE id = $2")
                .bind(at)
                .bind(id)
                .execute(&b.pool)
                .await
                .unwrap();
        }
        // 水位 = 第二条（前两条已提炼；第三条未提炼豁免）
        b.set_dream_state("enc:o:default", &ids[1]).await.unwrap();

        let now = "2026-11-28T12:00:00.000000000Z";
        let purged = b.purge_expired_transcripts_ids(30, 100, now).await.unwrap();
        assert_eq!(purged.len(), 2, "仅前两条过期且无豁免：{purged:?}");
        assert!(
            purged.contains(&ids[0]) && purged.contains(&ids[1]),
            "{purged:?}"
        );
        assert!(!purged.contains(&ids[2]), "未到期不入 id 集：{purged:?}");
        for id in &purged {
            let row = b.get_transcript(id).await.unwrap().unwrap();
            assert_eq!(row.content, "", "{id} content 清空");
            assert!(row.purged_at.is_some(), "{id} purged_at 落时刻");
        }
        // 幂等空集；u64 形态 = len
        assert!(
            b.purge_expired_transcripts_ids(30, 100, now)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(b.purge_expired_transcripts(30, 100, now).await.unwrap(), 0);
    }

    /// （M91 T6，控制器裁定扩展 2 的 PG 同构对照）GDPR full 档段向量
    /// CASCADE 免疫面：`transcript_vectors` 对 transcripts(id) FK ON
    /// DELETE CASCADE——`purge_user_data(Full)` 物理删段行后向量行连带清
    /// （sqlite 臂 vec0 虚表无 FK 须显式 [`crate::Lingtai::
    /// deindex_transcript`]，PG 臂 CASCADE 自愈——本用例锁死该免疫面；
    /// tantivy 段文档是门面层清理，与后端正交，sqlite 臂
    /// `purge_full_cleans_transcript_vectors_and_segment_index` 锁）。
    #[tokio::test]
    async fn purge_user_data_full_cascades_transcript_vectors_pg() {
        let Some(c) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M91 GDPR 段向量 CASCADE PG 用例跳过");
            return;
        };
        let b = &c.store;
        let seg = |owner: &str, sess: &str| NewTranscript {
            owner: owner.into(),
            machine: "mac1".into(),
            project: "p".into(),
            session_id: sess.into(),
            agent: "claude-code".into(),
            content: "会话段正文".into(),
            untrusted: false,
        };
        let u1a = b.upsert_transcript(&seg("u1", "s-u1-a")).await.unwrap();
        let u1b = b.upsert_transcript(&seg("u1", "s-u1-b")).await.unwrap();
        let u2 = b.upsert_transcript(&seg("u2", "s-u2")).await.unwrap();
        for id in [&u1a.id, &u1b.id, &u2.id] {
            b.transcript_upsert_vec(id, &[0.9, 0.1]).await.unwrap();
        }
        let pool = b.pool.clone();
        let vecs = |pred: &'static str| {
            let q = format!(
                "SELECT COUNT(*) FROM transcript_vectors v \
                 JOIN transcripts t ON t.id = v.transcript_id WHERE {pred}"
            );
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(&q)
                    .fetch_one(&pool)
                    .await
                    .unwrap()
            }
        };
        assert_eq!(vecs("t.owner = 'u1'").await, 2, "前置：u1 两段向量行");

        b.purge_user_data("u1", PurgeScope::Full, "human:admin")
            .await
            .unwrap();

        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcripts WHERE owner = 'u1'")
            .fetch_one(&b.pool)
            .await
            .unwrap();
        assert_eq!(rows, 0, "u1 段行全清");
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM transcript_vectors")
            .fetch_one(&b.pool)
            .await
            .unwrap();
        assert_eq!(left, 1, "u1 向量行 CASCADE 清、u2 留驻");
        let row = b.get_transcript(&u2.id).await.unwrap().unwrap();
        assert_eq!(row.owner, "u2", "u2 段行不动");
    }

    #[tokio::test]

    async fn unprocessed_transcripts_scans_by_ulid_order() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // ULID 同毫秒内不保证字典序，插入间隔 2ms 确保时间戳递增
            let mut ids = Vec::new();
            for i in 0..3 {
                ids.push(
                    b.upsert_transcript(&nt(&format!("s{i}"), "内容"))
                        .await
                        .unwrap()
                        .id,
                );
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let sids: Vec<&str> = ids.iter().map(String::as_str).collect();

            let all = b.unprocessed_transcripts(None, 10, false).await.unwrap();
            assert_eq!(
                all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                sids,
                "[{name}] ULID 字典序 = 时间序"
            );

            let rest = b
                .unprocessed_transcripts(Some(sids[0]), 10, false)
                .await
                .unwrap();
            assert_eq!(
                rest.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                &sids[1..],
                "[{name}] 水位 = 第一条 → 剩余两条"
            );

            let one = b
                .unprocessed_transcripts(Some(sids[0]), 1, false)
                .await
                .unwrap();
            assert_eq!(one.len(), 1, "[{name}] limit 生效");
            assert_eq!(one[0].id, sids[1], "[{name}]");

            assert!(
                b.unprocessed_transcripts(Some(sids[2]), 10, false)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 水位 = 最后一条 → 空"
            );
        }
    }

    /// （M18，R-M18-3）`transcript_owners`：DISTINCT owner 去重 + 字典序
    /// 升序确定性排序（dream 编码级逐 owner 扫描的驱动面；排序口径见
    /// trait 文档——各自字典序，collation 差异无正确性影响）；
    /// 空表 → 空集。
    #[tokio::test]
    async fn transcript_owners_distinct_and_sorted() {
        let h = harness().await;
        for (name, b) in &h.cases {
            assert!(
                b.transcript_owners().await.unwrap().is_empty(),
                "[{name}] 空表 → 空集"
            );
            // 乱序插入（bob 先于 alice）+ bob 双会话：去重 + 字典序不依赖
            // 插入顺序与行数
            for (owner, session, content) in [
                ("bob", "s-1", "bob 会话一"),
                ("alice", "s-1", "alice 会话一"),
                ("bob", "s-2", "bob 会话二"),
                ("default", "s-1", "default 会话一"),
            ] {
                b.upsert_transcript(&nt_owner(owner, session, content))
                    .await
                    .unwrap();
            }
            assert_eq!(
                b.transcript_owners().await.unwrap(),
                vec![
                    "alice".to_string(),
                    "bob".to_string(),
                    "default".to_string()
                ],
                "[{name}] DISTINCT 去重 + owner 字典序升序"
            );
        }
    }

    // ---- sources 前缀判重 / 抽样 / 列表 ----

    #[tokio::test]
    async fn memories_by_source_matches_prefix_elements() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut m1 = nm("带来源的会话记忆");
            m1.sources = vec![
                "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
                "other:source".into(),
            ];
            let m1 = b.add_memory(&m1).await.unwrap();
            let mut m2 = nm("无关来源记忆");
            m2.sources = vec!["lt:file:notes/x.md".into()];
            b.add_memory(&m2).await.unwrap();
            let m3 = b.add_memory(&nm("无来源记忆")).await.unwrap();

            assert_eq!(
                b.memories_by_source("lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa")
                    .await
                    .unwrap(),
                vec![m1.id.clone()],
                "[{name}] 完整 source 精确命中"
            );
            assert_eq!(
                b.memories_by_source("lt:t:mac-1:2026-11-15").await.unwrap(),
                vec![m1.id.clone()],
                "[{name}] 前缀命中"
            );
            assert!(
                b.memories_by_source("01jdz0aaaaaaaaaaaaaaaaaaaaaa")
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 不匹配元素中段"
            );
            assert!(
                b.memories_by_source("lt:t:mac-1:2026-11-16")
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 不匹配其它日期"
            );
            assert!(
                b.memories_by_source(&format!("lt:t:mac-1:2026-11-15:{}", m3.id))
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 拼接 id 不构成命中"
            );
        }
    }

    #[tokio::test]
    async fn random_active_episodic_filters_type_status_and_limit() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut a1 = nm("active episodic 甲");
            a1.status = MemoryStatus::Active;
            let a1 = b.add_memory(&a1).await.unwrap();
            let mut a2 = nm("active episodic 乙");
            a2.status = MemoryStatus::Active;
            let a2 = b.add_memory(&a2).await.unwrap();
            b.add_memory(&nm("pending episodic（默认状态，不可抽中）"))
                .await
                .unwrap();
            let mut conflict = nm("conflict episodic");
            conflict.status = MemoryStatus::Conflict;
            b.add_memory(&conflict).await.unwrap();
            let mut sem = nm("active semantic 语义记忆至少十个字符");
            sem.type_ = MemoryType::Semantic;
            sem.status = MemoryStatus::Active;
            b.add_memory(&sem).await.unwrap();

            assert!(
                b.random_active_episodic(0).await.unwrap().is_empty(),
                "[{name}] n=0 → 空"
            );
            let one = b.random_active_episodic(1).await.unwrap();
            assert_eq!(one.len(), 1, "[{name}] LIMIT n 生效");
            let eligible = [a1.id.clone(), a2.id.clone()];
            assert!(eligible.contains(&one[0].id), "[{name}]");
            let all = b.random_active_episodic(10).await.unwrap();
            assert_eq!(
                all.len(),
                2,
                "[{name}] 只抽 active episodic（pending/conflict/semantic 排除）"
            );
            assert!(
                all.iter()
                    .all(|m| m.type_ == MemoryType::Episodic && m.status == MemoryStatus::Active),
                "[{name}]"
            );
            assert!(
                all.iter().any(|m| m.id == a1.id) && all.iter().any(|m| m.id == a2.id),
                "[{name}]"
            );
        }
    }

    /// M5-T2：升级级扫描窗口双后端等价——只收 active episodic、
    /// modified_at DESC（最近优先）、LIMIT 生效、0 → 空。
    #[tokio::test]
    async fn recent_active_episodic_orders_and_limits() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut a1 = nm("升级窗口甲");
            a1.status = MemoryStatus::Active;
            let a1 = b.add_memory(&a1).await.unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2)); // modified_at 严格递增
            let mut a2 = nm("升级窗口乙");
            a2.status = MemoryStatus::Active;
            let a2 = b.add_memory(&a2).await.unwrap();
            b.add_memory(&nm("pending episodic（默认状态，不进窗口）"))
                .await
                .unwrap();
            let mut conflict = nm("conflict episodic");
            conflict.status = MemoryStatus::Conflict;
            b.add_memory(&conflict).await.unwrap();
            let mut sem = nm("active semantic 语义记忆至少十个字符");
            sem.type_ = MemoryType::Semantic;
            sem.status = MemoryStatus::Active;
            b.add_memory(&sem).await.unwrap();

            assert!(
                b.recent_active_episodic(0).await.unwrap().is_empty(),
                "[{name}] limit=0 → 空"
            );
            let one = b.recent_active_episodic(1).await.unwrap();
            assert_eq!(one.len(), 1, "[{name}] LIMIT 生效");
            assert_eq!(one[0].id, a2.id, "[{name}] 最近修改者在前");
            let all = b.recent_active_episodic(10).await.unwrap();
            assert_eq!(
                all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                vec![a2.id.as_str(), a1.id.as_str()],
                "[{name}] 只收 active episodic，modified_at DESC"
            );
        }
    }

    /// 跨后端回拨一条记忆的时间戳：sqlite 案直写 RFC3339 字符串（与库内
    /// 同形），pg 案以第二连接绑 timestamptz。
    async fn backdate(
        b: &Arc<dyn StoreBackend>,
        dir: &std::path::Path,
        id: &str,
        created_days_ago: i64,
        accessed_days_ago: Option<i64>,
    ) {
        let created = Utc::now() - chrono::TimeDelta::days(created_days_ago);
        let accessed = accessed_days_ago.map(|d| Utc::now() - chrono::TimeDelta::days(d));
        match b.backend_name() {
            "sqlite" => {
                let conn = rusqlite::Connection::open(dir.join("lingtai.db")).unwrap();
                conn.execute(
                    "UPDATE memories SET created_at = ?1, last_accessed_at = ?2 WHERE id = ?3",
                    rusqlite::params![
                        created.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
                        accessed.map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)),
                        id
                    ],
                )
                .unwrap();
            }
            "postgres" => {
                let dsn = std::env::var("LINGTAI_TEST_PG_DSN").unwrap();
                let pool = sqlx::PgPool::connect(&dsn).await.unwrap();
                sqlx::query(
                    "UPDATE memories SET created_at = $1, last_accessed_at = $2 WHERE id = $3",
                )
                .bind(created)
                .bind(accessed)
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            }
            other => panic!("unknown backend {other}"),
        }
    }

    /// M7 衰减级窗口双后端等价：三型 + active + 超龄（last_accessed 优先、
    /// NULL 回落 created_at）才进窗口；user/feedback 排除；id ASC（M8-T3
    /// 游标分页键）；LIMIT 与 after 游标生效。
    #[tokio::test]
    async fn stale_memories_filters_types_statuses_age_and_orders() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut old_epis = nm("未访问超龄 episodic");
            old_epis.status = MemoryStatus::Active;
            let old_epis = b.add_memory(&old_epis).await.unwrap();
            let mut older_sem = nm("访问超龄更久的 semantic 正文够长");
            older_sem.type_ = MemoryType::Semantic;
            older_sem.status = MemoryStatus::Active;
            let older_sem = b.add_memory(&older_sem).await.unwrap();
            let mut old_proc = nm("超龄 procedural 正文同样够长");
            old_proc.type_ = MemoryType::Procedural;
            old_proc.status = MemoryStatus::Active;
            let old_proc = b.add_memory(&old_proc).await.unwrap();
            let mut old_user = nm("超龄 user 永不衰减的铁则正文");
            old_user.type_ = MemoryType::User;
            old_user.status = MemoryStatus::Active;
            let old_user = b.add_memory(&old_user).await.unwrap();

            backdate(b, h._dir.path(), &old_epis.id, 100, None).await;
            backdate(b, h._dir.path(), &older_sem.id, 150, Some(120)).await;
            backdate(b, h._dir.path(), &old_proc.id, 100, None).await;
            backdate(b, h._dir.path(), &old_user.id, 100, None).await;

            assert!(
                b.stale_memories(90, None, 0).await.unwrap().is_empty(),
                "[{name}] limit=0 → 空"
            );
            let one = b.stale_memories(90, None, 1).await.unwrap();
            assert_eq!(one.len(), 1, "[{name}] LIMIT 生效");
            let all = b.stale_memories(90, None, 100).await.unwrap();
            let mut window_ids = vec![
                older_sem.id.as_str(),
                old_epis.id.as_str(),
                old_proc.id.as_str(),
            ];
            window_ids.sort_unstable();
            assert_eq!(
                all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
                window_ids,
                "[{name}] 三型 + active + 超龄进窗口（user 排除），id ASC"
            );
            assert_eq!(
                one[0].id, window_ids[0],
                "[{name}] limit=1 取 id 升序首位（M8-T3 游标序）"
            );
            assert_eq!(
                b.stale_memories(90, Some(window_ids[0]), 100)
                    .await
                    .unwrap()
                    .iter()
                    .map(|m| m.id.as_str())
                    .collect::<Vec<_>>(),
                &window_ids[1..],
                "[{name}] after 游标之后 → 剩余两条"
            );
            assert!(
                b.stale_memories(90, Some(window_ids[2]), 100)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 游标越过窗口末条 → 空（扫尽）"
            );
            assert!(
                b.stale_memories(400, None, 100).await.unwrap().is_empty(),
                "[{name}] 无超 400 天者 → 空"
            );
        }
    }

    /// R-M7-1 confidence 直写双后端等价：值更新、不落版本链快照、不刷
    /// modified_at；未知 id → NotFound。
    #[tokio::test]
    async fn adjust_confidence_direct_writes_without_snapshot() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut m = nm("置信微调正文");
            m.status = MemoryStatus::Active;
            let m = b.add_memory(&m).await.unwrap();
            let modified_before = b
                .list_memories(None, None, None, None, None, 10, 0)
                .await
                .unwrap()
                .into_iter()
                .find(|x| x.id == m.id)
                .unwrap()
                .modified_at;

            let updated = b.adjust_confidence(&m.id, 0.42).await.unwrap();
            assert_eq!(updated.confidence, 0.42, "[{name}]");
            assert_eq!(
                updated.modified_at, modified_before,
                "[{name}] 不得刷 modified_at"
            );
            assert!(
                b.list_versions(&m.id).await.unwrap().is_empty(),
                "[{name}] 直写不进版本链（R-M7-1）"
            );
            assert!(
                b.adjust_confidence(&m.id, 1.5).await.is_err(),
                "[{name}] 越界值拒绝"
            );
            let err = b.adjust_confidence("01NOPE", 0.5).await.unwrap_err();
            assert!(err.to_string().contains("01NOPE"), "[{name}] {err}");
        }
    }

    /// M7-T2：`stats_counts` 单查询聚合双后端等价——空库全零；混合数据
    /// （四型四态记忆 / 会话去重后的 transcripts / 向量行）下结构与分布
    /// 逐字段一致（分布只含在场取值、key 升序——同一断言集跑两后端即
    /// 等价证明）。
    #[tokio::test]
    async fn stats_counts_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 空库：全零、分布空
            assert_eq!(
                b.stats_counts().await.unwrap(),
                crate::backend::StatsCounts::default(),
                "[{name}] 空库应全零"
            );

            // 混合数据：四型各一，状态流转出 pending/active/conflict/archived
            let m1 = b
                .add_memory(&nm("统计甲（pending episodic）"))
                .await
                .unwrap();
            let mut sem = nm("统计乙：semantic 正文超过十个字符");
            sem.type_ = MemoryType::Semantic;
            sem.status = MemoryStatus::Active;
            let m2 = b.add_memory(&sem).await.unwrap();
            let mut proc = nm("统计丙：procedural 正文超过十个字符");
            proc.type_ = MemoryType::Procedural;
            proc.status = MemoryStatus::Active;
            let m3 = b.add_memory(&proc).await.unwrap();
            b.set_status(&m3.id, MemoryStatus::Conflict, "dream", "audit: 统计")
                .await
                .unwrap();
            let mut fb = nm("统计丁（feedback）");
            fb.type_ = MemoryType::Feedback;
            fb.status = MemoryStatus::Active;
            let m4 = b.add_memory(&fb).await.unwrap();
            b.set_status(&m4.id, MemoryStatus::Archived, "human:t", "ui: 归档")
                .await
                .unwrap();

            // transcripts：两个 session 各一行（同 session 重传 upsert 去重）
            b.upsert_transcript(&nt("st-1", "第一次全量"))
                .await
                .unwrap();
            b.upsert_transcript(&nt("st-2", "另一会话")).await.unwrap();
            b.upsert_transcript(&nt("st-1", "第二次全量"))
                .await
                .unwrap();

            // 向量行 ×2（harness dims=2）
            b.upsert_vector(&m1.id, 2, &[0.1, 0.2]).await.unwrap();
            b.upsert_vector(&m2.id, 2, &[0.3, 0.4]).await.unwrap();

            assert_eq!(
                b.stats_counts().await.unwrap(),
                crate::backend::StatsCounts {
                    memories_total: 4,
                    memories_by_type: vec![
                        ("episodic".into(), 1),
                        ("feedback".into(), 1),
                        ("procedural".into(), 1),
                        ("semantic".into(), 1),
                    ],
                    memories_by_status: vec![
                        ("active".into(), 1),
                        ("archived".into(), 1),
                        ("conflict".into(), 1),
                        ("pending".into(), 1),
                    ],
                    transcripts: 2,
                    vectors: 2,
                },
                "[{name}] 计数与分布（key 升序、只含在场取值）"
            );
        }
    }

    /// M7-T2：`latest_event_payloads` dream 段回放双后端等价——同 kind 多条
    /// 取最新（次序同 `list_recent_events`：at DESC, id ASC）；未落过的
    /// kind → None；未请求的 kind 不出现；结果按输入序。
    #[tokio::test]
    async fn latest_event_payloads_latest_per_kind() {
        let h = harness().await;
        for (name, b) in &h.cases {
            b.append_event(&NewEvent {
                kind: "dream.encode".into(),
                actor: "dream".into(),
                payload: serde_json::json!({"memories_created": 1}),
            })
            .await
            .unwrap();
            // 隔 2ms 保证 at 严格递增（期望不依赖平手次序）
            std::thread::sleep(std::time::Duration::from_millis(2));
            b.append_event(&NewEvent {
                kind: "dream.encode".into(),
                actor: "dream".into(),
                payload: serde_json::json!({"memories_created": 2, "transcripts_scanned": 1}),
            })
            .await
            .unwrap();
            b.append_event(&NewEvent {
                kind: "dream.decay".into(),
                actor: "dream".into(),
                payload: serde_json::json!({"soft_decayed": 3, "hard_proposed": 0, "skipped_floor": 0}),
            })
            .await
            .unwrap();
            b.append_event(&NewEvent {
                kind: "hook".into(),
                actor: "claude-code".into(),
                payload: serde_json::json!({"x": 1}),
            })
            .await
            .unwrap();

            let kinds = vec![
                "dream.encode".to_string(),
                "dream.audit".to_string(),
                "dream.decay".to_string(),
            ];
            let out = b.latest_event_payloads(&kinds).await.unwrap();
            assert_eq!(
                out.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
                vec!["dream.encode", "dream.audit", "dream.decay"],
                "[{name}] 结果按输入序"
            );
            assert_eq!(
                out[0].1,
                Some(serde_json::json!({"memories_created": 2, "transcripts_scanned": 1})),
                "[{name}] 同 kind 多条取最新"
            );
            assert_eq!(out[1].1, None, "[{name}] 未落过的 kind → None");
            assert_eq!(
                out[2].1,
                Some(
                    serde_json::json!({"soft_decayed": 3, "hard_proposed": 0, "skipped_floor": 0})
                ),
                "[{name}]"
            );
            // 未请求的 kind（hook）不出现
            assert!(
                out.iter().all(|(k, _)| k != "hook"),
                "[{name}] 未请求的 kind 不得混入"
            );
        }
    }

    /// M30-T6：`list_events_by_kind` 双后端等价——kind 过滤（异 kind 不串）、
    /// 最近 N 条 `at DESC, id ASC` 倒序、limit 截断、payload 解码（sqlite
    /// TEXT / PG JSONB 两落库形态同 JSON 值）、at 归一 RFC3339 UTC 串、
    /// 无该 kind 空集。sqlite 侧另有同步单测（sqlite.rs events_list_by_kind_*）。
    #[tokio::test]
    async fn events_by_kind_filters_orders_and_decodes() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut ids = Vec::new();
            for i in 0..3 {
                ids.push(
                    b.append_event(&NewEvent {
                        kind: "memories.approved".into(),
                        actor: "dream".into(),
                        payload: serde_json::json!({
                            "memory_id": format!("01mem{i}"),
                            "pipeline": "encode",
                            "reason": "auto: encode",
                        }),
                    })
                    .await
                    .unwrap(),
                );
                b.append_event(&NewEvent {
                    kind: "dream.encode".into(),
                    actor: "dream".into(),
                    payload: serde_json::json!({"n": i}),
                })
                .await
                .unwrap();
            }
            // limit 截断 + kind 过滤 + 最近在前（at DESC；隔 2ms 保证 at
            // 严格递增——期望不依赖平手次序，沿 latest_event_payloads 用例手法）
            std::thread::sleep(std::time::Duration::from_millis(2));
            let evs = b.list_events_by_kind("memories.approved", 2).await.unwrap();
            assert_eq!(evs.len(), 2, "[{name}] limit 截断");
            assert_eq!(evs[0].id, ids[2], "[{name}] 最新（后插入）在前");
            assert_eq!(evs[1].id, ids[1], "[{name}] 次新在二");
            for e in &evs {
                assert_eq!(e.kind, "memories.approved", "[{name}] kind 过滤");
                assert_eq!(e.actor, "dream", "[{name}] actor");
                assert_eq!(e.payload["pipeline"], "encode", "[{name}] payload 解码");
                assert_eq!(e.payload["reason"], "auto: encode", "[{name}]");
                assert!(e.at.ends_with('Z'), "[{name}] at 归一 RFC3339 UTC 串");
            }
            // 全量（limit 高于在场数）+ 无该 kind 空集
            let all = b
                .list_events_by_kind("memories.approved", 10)
                .await
                .unwrap();
            assert_eq!(all.len(), 3, "[{name}] dream.encode 的 3 条不串入");
            assert!(
                b.list_events_by_kind("no.such.kind", 5)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 无该 kind → 空集"
            );
        }
    }

    /// M86 A4：`list_dream_run_events` 双后端等价——`dream.` 前缀过滤
    /// （异前缀 kind 不串）/ run_id 过滤（payload 键提取：sqlite
    /// json_extract / PG `->>`，无键与非对象 payload 行只在无过滤面
    /// 出现）/ `at DESC, id ASC` 倒序 / limit 截断 / 未知 run 空集。
    #[tokio::test]
    async fn dream_run_events_filter_order_limit_dual() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 语料（隔 2ms 保证 at 严格递增——期望不依赖平手次序）：
            // run-a 两条（先）→ legacy 无键一条 → run-b 一条（最新）；
            // 另一条非 dream kind 带 run-a（前缀过滤语料）
            let mk = |kind: &str, run: Option<&str>, marker: i64| {
                let mut payload = serde_json::json!({"marker": marker});
                if let Some(r) = run {
                    payload["run_id"] = serde_json::json!(r);
                }
                NewEvent {
                    kind: kind.into(),
                    actor: "dream".into(),
                    payload,
                }
            };
            let run_a = "01jdreamrunaaaaaaaaaaaaaaaa0";
            let run_b = "01jdreamrunbbbbbbbbbbbbbbbb0";
            for (kind, run, marker) in [
                ("dream.encode", Some(run_a), 1),
                ("dream.decay", Some(run_a), 2),
                ("dream.link", None, 3),
                ("dream.encode", Some(run_b), 4),
                ("memories.approved", Some(run_a), 5),
            ] {
                b.append_event(&mk(kind, run, marker)).await.unwrap();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let markers = |evs: &[crate::backend::Event]| {
                evs.iter()
                    .map(|e| e.payload["marker"].as_i64().unwrap())
                    .collect::<Vec<_>>()
            };
            // 无过滤：只 dream.* 四条、倒序（marker 4..1），legacy 无键行在场
            let all = b.list_dream_run_events(None, 10).await.unwrap();
            assert_eq!(markers(&all), vec![4, 3, 2, 1], "[{name}] 前缀过滤 + 倒序");
            assert_eq!(all[0].kind, "dream.encode", "[{name}] 行带 kind");
            assert_eq!(all[0].actor, "dream", "[{name}] 行带 actor");
            assert!(all[0].at.ends_with('Z'), "[{name}] at 归一 RFC3339 UTC 串");
            // run 过滤：只 run-a 的两条（倒序），legacy / run-b / 异 kind 不串
            let a = b.list_dream_run_events(Some(run_a), 10).await.unwrap();
            assert_eq!(markers(&a), vec![2, 1], "[{name}] run_id 过滤");
            // 未知 run → 空集
            assert!(
                b.list_dream_run_events(Some("01jnosuchrun00000000000000"), 10)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 未知 run → 空集"
            );
            // limit 截断（取最新 1 条）
            let one = b.list_dream_run_events(None, 1).await.unwrap();
            assert_eq!(markers(&one), vec![4], "[{name}] limit 截断");
        }
    }

    /// M86（A3，spec 2026-11-28）conflicts 三法双后端等价：insert（服务端
    /// 生成 id/created_at、初态 open、入参校验空白拒 Invalid）→ list
    /// （owner 过滤 / status 过滤 / limit / 全量、`created_at DESC, id ASC`
    /// 确定性序）→ get（命中同形 / 未命中 None）。行为面由 dream 两分支
    /// 集成测试（tests/audit_write.rs、tests/audit.rs）锁定；本用例锁
    /// DAO 语义两后端逐测试等价。
    #[tokio::test]
    async fn conflicts_dao_three_methods_dual() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 入参校验：空白 owner / 空白 left_id / 空白 right_id（N2，
            // T4 清偿——Some("") 与 None 不同义，显式空串拒收）→ Invalid
            for bad in [
                NewConflict {
                    owner: "   ".into(),
                    kind: ConflictKind::OnWriteSuspect,
                    left_id: "01l".into(),
                    right_id: None,
                    evidence: None,
                },
                NewConflict {
                    owner: "alice".into(),
                    kind: ConflictKind::AuditUnverifiable,
                    left_id: "".into(),
                    right_id: None,
                    evidence: None,
                },
                NewConflict {
                    owner: "alice".into(),
                    kind: ConflictKind::OnWriteSuspect,
                    left_id: "01l".into(),
                    right_id: Some("  ".into()),
                    evidence: None,
                },
            ] {
                let err = b.insert_conflict(&bad).await.unwrap_err();
                assert!(
                    err.to_string().to_lowercase().contains("invalid"),
                    "[{name}] 空白入参拒 Invalid：{err:#}"
                );
            }

            let a = b
                .insert_conflict(&NewConflict {
                    owner: "alice".into(),
                    kind: ConflictKind::OnWriteSuspect,
                    left_id: "01old".into(),
                    right_id: Some("01new".into()),
                    evidence: Some("旧条更可信，新条可疑".into()),
                })
                .await
                .unwrap();
            assert_eq!(a.status, ConflictStatus::Open, "[{name}] 初态 open");
            assert!(!a.id.is_empty(), "[{name}] 服务端生成 id");
            assert_eq!(a.resolution, None, "[{name}] 裁决面字段留空");
            assert_eq!(a.resolved_by, None, "[{name}]");
            assert_eq!(a.resolved_at, None, "[{name}]");
            assert!(
                a.created_at.ends_with('Z'),
                "[{name}] created_at 归一 RFC3339 UTC 串"
            );

            // 隔 2ms 保证 created_at 严格递增（events 用例同手法）
            std::thread::sleep(std::time::Duration::from_millis(2));
            let bb = b
                .insert_conflict(&NewConflict {
                    owner: "bob".into(),
                    kind: ConflictKind::AuditUnverifiable,
                    left_id: "01m".into(),
                    right_id: None,
                    evidence: None,
                })
                .await
                .unwrap();
            assert!(bb.created_at > a.created_at, "[{name}] 时间戳推进");

            // 全量：两行俱在、确定性序 created_at DESC（后插入在前）
            let all = b.list_conflicts(None, &[], 10).await.unwrap();
            assert_eq!(all.len(), 2, "[{name}] 全量");
            assert_eq!(all[0].id, bb.id, "[{name}] 最新在前（created_at DESC）");
            assert_eq!(all[1].id, a.id, "[{name}]");
            // list 读回与 insert 返回同形（逐字段等价）
            assert_eq!(&all[1], &a, "[{name}] list 与 insert 返回同形");
            assert_eq!(&all[0], &bb, "[{name}]");

            // owner 过滤：本人库可见 / 他人库不可见
            let mine = b.list_conflicts(Some("alice"), &[], 10).await.unwrap();
            assert_eq!(mine.len(), 1, "[{name}] owner 过滤");
            assert_eq!(mine[0].owner, "alice");
            assert!(
                b.list_conflicts(Some("carol"), &[], 10)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 他人 owner 零可见"
            );

            // status 过滤：open 全量 / 终态（resolved|dismissed）空集
            assert_eq!(
                b.list_conflicts(None, &[ConflictStatus::Open], 10)
                    .await
                    .unwrap()
                    .len(),
                2,
                "[{name}] open 过滤全量"
            );
            assert!(
                b.list_conflicts(
                    None,
                    &[ConflictStatus::Resolved, ConflictStatus::Dismissed],
                    10
                )
                .await
                .unwrap()
                .is_empty(),
                "[{name}] 终态过滤空集"
            );

            // limit 截断（最新在前——截掉旧行）
            let top1 = b.list_conflicts(None, &[], 1).await.unwrap();
            assert_eq!(top1.len(), 1, "[{name}] limit 截断");
            assert_eq!(top1[0].id, bb.id, "[{name}] 截窗保最新");

            // get：命中同形 / 未命中 None
            assert_eq!(
                b.get_conflict(&a.id).await.unwrap().as_ref(),
                Some(&a),
                "[{name}] get 命中同形"
            );
            assert!(
                b.get_conflict("01nonexistent").await.unwrap().is_none(),
                "[{name}] 未命中 None"
            );
        }
    }

    /// M86 T4：`resolve_conflict` 状态机双后端等价——四分支迁移（双侧
    /// confirm 弃置/恢复 + 单侧 confirm + dismiss）+ 版本链 reason + 两
    /// 形态拒绝（已裁决再裁 / 目标记忆态不符）+ to=Open 入参拒 + 无行
    /// NotFound。
    #[tokio::test]
    async fn conflicts_resolve_state_machine_dual() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 记忆对：old active + new conflict（dream 置 Conflict 同形）
            let old = b
                .add_memory(&NewMemory {
                    status: MemoryStatus::Active,
                    ..nm("旧条：X 方案")
                })
                .await
                .unwrap();
            let new = b
                .add_memory(&NewMemory {
                    status: MemoryStatus::Active,
                    ..nm("新条：Y 方案")
                })
                .await
                .unwrap();
            b.set_status(
                &new.id,
                MemoryStatus::Conflict,
                "dream",
                "audit_write: suspect",
            )
            .await
            .unwrap();
            let cf = b
                .insert_conflict(&NewConflict {
                    owner: "hjx".into(),
                    kind: ConflictKind::OnWriteSuspect,
                    left_id: old.id.clone(),
                    right_id: Some(new.id.clone()),
                    evidence: None,
                })
                .await
                .unwrap();

            // to=Open 入参（调用方 bug）→ Invalid
            let err = b
                .resolve_conflict(
                    &cf.id,
                    ConflictStatus::Open,
                    "keep x",
                    "human:hjx",
                    &[],
                    &[],
                    "r",
                )
                .await
                .unwrap_err();
            assert!(
                err.to_string().to_lowercase().contains("invalid"),
                "[{name}] to=Open 拒 Invalid：{err:#}"
            );

            // confirm-keep-left：right 归档 + 版本链 reason；old 保持 active
            let reason = format!("conflict resolved by human:hjx: keep {}", old.id);
            let out = b
                .resolve_conflict(
                    &cf.id,
                    ConflictStatus::Resolved,
                    &format!("keep {}", old.id),
                    "human:hjx",
                    std::slice::from_ref(&new.id),
                    std::slice::from_ref(&old.id),
                    &reason,
                )
                .await
                .unwrap();
            assert_eq!(out.conflict.status, ConflictStatus::Resolved, "[{name}]");
            assert_eq!(
                out.conflict.resolution.as_deref(),
                Some(format!("keep {}", old.id).as_str()),
                "[{name}]"
            );
            assert_eq!(
                out.conflict.resolved_by.as_deref(),
                Some("human:hjx"),
                "[{name}]"
            );
            assert!(out.conflict.resolved_at.is_some(), "[{name}]");
            assert_eq!(out.migrated.len(), 2, "[{name}] 迁移行集含双侧");
            assert_eq!(
                b.get_memory_quiet(&new.id).await.unwrap().unwrap().status,
                MemoryStatus::Archived,
                "[{name}] 被弃侧归档"
            );
            assert_eq!(
                b.get_memory_quiet(&old.id).await.unwrap().unwrap().status,
                MemoryStatus::Active,
                "[{name}] kept 侧保持 active"
            );
            let vs = b.list_versions(&new.id).await.unwrap();
            assert_eq!(
                vs.last().and_then(|(_, _, r, _)| r.clone()),
                Some(reason.clone()),
                "[{name}] 被弃侧版本链 reason：{vs:?}"
            );
            // kept 侧（active）幂等跳过：无版本快照
            assert!(
                b.list_versions(&old.id).await.unwrap().is_empty(),
                "[{name}] active 侧跳过不落快照"
            );

            // 已裁决再裁 → IllegalTransition（409 形态一）
            let err = b
                .resolve_conflict(
                    &cf.id,
                    ConflictStatus::Dismissed,
                    "dismiss false positive",
                    "human:hjx",
                    &[],
                    std::slice::from_ref(&old.id),
                    "r",
                )
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("illegal transition") || msg.contains("不可再裁"),
                "[{name}] 已裁决再裁拒 IllegalTransition：{msg}"
            );

            // 单侧 confirm：裁决对象即 left，恢复 active
            let m3 = b
                .add_memory(&NewMemory {
                    status: MemoryStatus::Active,
                    ..nm("孤证")
                })
                .await
                .unwrap();
            b.set_status(
                &m3.id,
                MemoryStatus::Conflict,
                "dream",
                "audit: unverifiable",
            )
            .await
            .unwrap();
            let cf2 = b
                .insert_conflict(&NewConflict {
                    owner: "hjx".into(),
                    kind: ConflictKind::AuditUnverifiable,
                    left_id: m3.id.clone(),
                    right_id: None,
                    evidence: None,
                })
                .await
                .unwrap();
            let out = b
                .resolve_conflict(
                    &cf2.id,
                    ConflictStatus::Resolved,
                    &format!("keep {}", m3.id),
                    "human:hjx",
                    &[],
                    std::slice::from_ref(&m3.id),
                    &format!("conflict resolved by human:hjx: keep {}", m3.id),
                )
                .await
                .unwrap();
            assert_eq!(out.conflict.status, ConflictStatus::Resolved, "[{name}]");
            assert_eq!(
                b.get_memory_quiet(&m3.id).await.unwrap().unwrap().status,
                MemoryStatus::Active,
                "[{name}] 单侧 confirm 恢复 active"
            );

            // dismiss：Conflict 侧恢复 active、active 侧跳过
            let old4 = b
                .add_memory(&NewMemory {
                    status: MemoryStatus::Active,
                    ..nm("dismiss 旧")
                })
                .await
                .unwrap();
            let new4 = b
                .add_memory(&NewMemory {
                    status: MemoryStatus::Active,
                    ..nm("dismiss 新")
                })
                .await
                .unwrap();
            b.set_status(
                &new4.id,
                MemoryStatus::Conflict,
                "dream",
                "audit_write: suspect",
            )
            .await
            .unwrap();
            let cf3 = b
                .insert_conflict(&NewConflict {
                    owner: "hjx".into(),
                    kind: ConflictKind::OnWriteSuspect,
                    left_id: old4.id.clone(),
                    right_id: Some(new4.id.clone()),
                    evidence: None,
                })
                .await
                .unwrap();
            let dismiss_reason = "conflict dismissed by human:hjx: false positive".to_string();
            let out = b
                .resolve_conflict(
                    &cf3.id,
                    ConflictStatus::Dismissed,
                    "dismiss false positive",
                    "human:hjx",
                    &[],
                    &[old4.id.clone(), new4.id.clone()],
                    &dismiss_reason,
                )
                .await
                .unwrap();
            assert_eq!(out.conflict.status, ConflictStatus::Dismissed, "[{name}]");
            assert_eq!(
                b.get_memory_quiet(&new4.id).await.unwrap().unwrap().status,
                MemoryStatus::Active,
                "[{name}] dismiss 恢复 Conflict 侧"
            );
            assert!(
                b.list_versions(&old4.id).await.unwrap().is_empty(),
                "[{name}] dismiss 的 active 侧不落快照"
            );
            let vs = b.list_versions(&new4.id).await.unwrap();
            assert_eq!(
                vs.last().and_then(|(_, _, r, _)| r.clone()),
                Some(dismiss_reason),
                "[{name}] dismiss 恢复快照 reason：{vs:?}"
            );

            // 目标记忆态不符（409 形态二）：被弃侧已被外部归档
            let old5 = b
                .add_memory(&NewMemory {
                    status: MemoryStatus::Active,
                    ..nm("外部归档")
                })
                .await
                .unwrap();
            b.set_status(&old5.id, MemoryStatus::Archived, "human:hjx", "external")
                .await
                .unwrap();
            let cf4 = b
                .insert_conflict(&NewConflict {
                    owner: "hjx".into(),
                    kind: ConflictKind::OnWriteSuspect,
                    left_id: old5.id.clone(),
                    right_id: Some(new4.id.clone()),
                    evidence: None,
                })
                .await
                .unwrap();
            let err = b
                .resolve_conflict(
                    &cf4.id,
                    ConflictStatus::Resolved,
                    "keep x",
                    "human:hjx",
                    std::slice::from_ref(&old5.id),
                    std::slice::from_ref(&new4.id),
                    "r",
                )
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("illegal transition") || msg.contains("目标记忆态不符"),
                "[{name}] 归档目标拒 IllegalTransition：{msg}"
            );

            // 无行 → NotFound
            let err = b
                .resolve_conflict(
                    "01nonexistent",
                    ConflictStatus::Dismissed,
                    "d",
                    "human:hjx",
                    &[],
                    &[],
                    "r",
                )
                .await
                .unwrap_err();
            assert!(
                err.to_string().to_lowercase().contains("not found"),
                "[{name}] 无行 NotFound：{err:#}"
            );
        }
    }

    #[tokio::test]
    async fn list_memories_orders_by_modified_desc() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let a = b.add_memory(&nm("first")).await.unwrap();
            let b2 = b.add_memory(&nm("second")).await.unwrap();
            let list = b
                .list_memories(
                    None,
                    None,
                    Some(&["personal:hjx".to_string()][..]),
                    None,
                    None,
                    10,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(list[0].id, b2.id, "[{name}] 新的在前");
            assert_eq!(list.len(), 2, "[{name}]");
            assert!(list.iter().any(|m| m.id == a.id), "[{name}]");
        }
    }

    #[tokio::test]
    async fn list_memories_filters_and_limits() {
        let h = harness().await;
        for (name, b) in &h.cases {
            b.add_memory(&NewMemory {
                type_: MemoryType::Semantic,
                scope: "team:eng".into(),
                title: None,
                body: "语义记忆正文至少十个字符".into(),
                confidence: 0.9,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
            })
            .await
            .unwrap();
            b.add_memory(&nm("episodic one")).await.unwrap();
            b.add_memory(&nm("episodic two")).await.unwrap();

            let sem = b
                .list_memories(
                    Some(std::slice::from_ref(&MemoryType::Semantic)),
                    Some(&MemoryStatus::Active),
                    Some(&["team:eng".to_string()][..]),
                    None,
                    None,
                    10,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(sem.len(), 1, "[{name}]");
            assert_eq!(sem[0].type_, MemoryType::Semantic, "[{name}]");

            let pending = b
                .list_memories(None, Some(&MemoryStatus::Pending), None, None, None, 10, 0)
                .await
                .unwrap();
            assert_eq!(pending.len(), 2, "[{name}]");
            assert!(
                pending.iter().all(|m| m.scope == "personal:hjx"),
                "[{name}]"
            );

            let limited = b
                .list_memories(None, None, None, None, None, 1, 0)
                .await
                .unwrap();
            assert_eq!(limited.len(), 1, "[{name}] SQL LIMIT 生效");
        }
    }

    // ---- 事件 ----

    #[tokio::test]
    async fn events_append_and_list() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let id = b
                .append_event(&NewEvent {
                    kind: "hook".into(),
                    actor: "claude-code".into(),
                    payload: serde_json::json!({"x": 1}),
                })
                .await
                .unwrap();
            assert_eq!(id.len(), 26, "[{name}]");
            let evs = b.list_recent_events(5).await.unwrap();
            assert_eq!(evs.len(), 1, "[{name}]");
            assert_eq!(evs[0].1, "hook", "[{name}]");
        }
    }

    // ---- 版本链 / 状态机 / 守卫 ----

    #[tokio::test]
    async fn set_status_snapshots_and_updates() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m = b.add_memory(&nm("v1")).await.unwrap();
            let m2 = b
                .set_status(&m.id, MemoryStatus::Active, "human:hjx", "确认无误")
                .await
                .unwrap();
            assert_eq!(m2.status, MemoryStatus::Active, "[{name}]");
            assert_eq!(m2.body, "v1", "[{name}] 只改状态，内容不动");
            assert_eq!(m2.created_at, m.created_at, "[{name}] created_at 不变");
            assert!(m2.modified_at >= m.modified_at, "[{name}] modified_at 刷新");
            assert_eq!(
                b.list_versions(&m.id).await.unwrap().len(),
                1,
                "[{name}] set_status 应落一条版本快照"
            );
        }
    }

    #[tokio::test]
    async fn missing_entities_return_none_or_err() {
        let h = harness().await;
        for (name, b) in &h.cases {
            assert!(b.get_memory("nope").await.unwrap().is_none(), "[{name}]");
            assert!(
                b.get_transcript("nope").await.unwrap().is_none(),
                "[{name}]"
            );
            assert!(
                b.update_memory("nope", &nm("v1"), "human:hjx", "r")
                    .await
                    .is_err(),
                "[{name}]"
            );
            assert!(
                b.set_status("nope", MemoryStatus::Active, "human:hjx", "r")
                    .await
                    .is_err(),
                "[{name}]"
            );
        }
    }

    /// T-C4（T6-M1 TOCTOU 收口）：archived 守卫在写点原子判定，被拒写连同
    /// 版本快照一并回滚；缺 id 的错误种类保持 NotFound。
    #[tokio::test]
    async fn update_and_set_status_guard_archived_atomically() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m = b.add_memory(&nm("v1")).await.unwrap();
            b.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档")
                .await
                .unwrap();

            // 稳态保持：整体更新携带的 status 与行一致（archived→archived）放行
            let mut same = nm("v2-archived");
            same.status = MemoryStatus::Archived;
            let m2 = b
                .update_memory(&m.id, &same, "human:hjx", "归档后改正文")
                .await
                .unwrap();
            assert_eq!(m2.status, MemoryStatus::Archived, "[{name}]");
            assert_eq!(m2.body, "v2-archived", "[{name}]");

            // 竞态本体：归档前 get 的过期合并值整体写回 → 原子拒绝，快照回滚
            let stale = nm("v3-stale-pending");
            let versions_before = b.list_versions(&m.id).await.unwrap().len();
            let err = b
                .update_memory(&m.id, &stale, "human:hjx", "edit via PATCH")
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_))
                ),
                "[{name}] 过期合并写应被 IllegalTransition 拒绝（得 {err}）"
            );
            let got = b.get_memory(&m.id).await.unwrap().unwrap();
            assert_eq!(
                got.status,
                MemoryStatus::Archived,
                "[{name}] 被拒写不得复活归档行"
            );
            assert_eq!(got.body, "v2-archived", "[{name}] 被拒写不得改动正文");
            assert_eq!(
                b.list_versions(&m.id).await.unwrap().len(),
                versions_before,
                "[{name}] 被拒写的版本快照随事务回滚"
            );

            // set_status 同守卫：archived→active 拒；archived→archived 幂等放行
            let err = b
                .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复活未遂")
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_))
                ),
                "[{name}]"
            );
            assert_eq!(
                b.get_memory(&m.id).await.unwrap().unwrap().status,
                MemoryStatus::Archived,
                "[{name}]"
            );
            b.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "幂等归档")
                .await
                .unwrap();

            // 缺 id 的错误种类保持 NotFound（api 层 404 语义的根）
            assert!(
                matches!(
                    b.update_memory("nope", &nm("x"), "human:hjx", "r")
                        .await
                        .unwrap_err()
                        .downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(_))
                ),
                "[{name}]"
            );
            assert!(
                matches!(
                    b.set_status("nope", MemoryStatus::Active, "human:hjx", "r")
                        .await
                        .unwrap_err()
                        .downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(_))
                ),
                "[{name}]"
            );
        }
    }

    // ---- M51 提案族（spec 2026-11-26 R-M51-1..6；与 sqlite 六用例逐断言等价）----

    fn patch_of(body: &str) -> ProposalPatch {
        ProposalPatch {
            title: None,
            body: Some(body.to_string()),
            tags: None,
            confidence: None,
        }
    }

    /// M51：active semantic 记忆夹具（提案目标行）。
    async fn active_memory(b: &dyn StoreBackend, scope: &str) -> Memory {
        b.add_memory(&NewMemory {
            type_: MemoryType::Semantic,
            scope: scope.into(),
            title: None,
            body: "原始正文至少十个字符以上".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap()
    }

    /// propose edit 成功形态：提案行 pending / 继承 type+scope+title /
    /// body 换新 / sources 恰一根 lt:edit: 指针；目标行零改动。
    #[tokio::test]
    async fn propose_edit_creates_pending_linked_row() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = b
                .add_memory(&NewMemory {
                    type_: MemoryType::Semantic,
                    scope: "personal:u1".into(),
                    title: Some("原题".into()),
                    body: "原始正文至少十个字符以上".into(),
                    confidence: 0.5,
                    status: MemoryStatus::Active,
                    tags: vec!["a".into()],
                    sources: vec![],
                    expires_at: None,
                    trigger_at: None,
                    fired_at: None,
                })
                .await
                .unwrap();
            let p = b
                .propose_memory_edit(&t.id, &patch_of("提案正文也至少十个字符"))
                .await
                .unwrap();
            assert_eq!(p.status, MemoryStatus::Pending, "[{name}]");
            assert_eq!(p.type_, MemoryType::Semantic, "[{name}]");
            assert_eq!(p.scope, "personal:u1", "[{name}]");
            assert_eq!(p.title.as_deref(), Some("原题"), "[{name}]");
            assert_eq!(p.body, "提案正文也至少十个字符", "[{name}]");
            assert_eq!(
                p.sources,
                vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
                "[{name}]"
            );
            let after = b.get_memory_quiet(&t.id).await.unwrap().unwrap();
            assert_eq!(
                after.body, "原始正文至少十个字符以上",
                "[{name}] 目标行评审期零改动"
            );
        }
    }

    /// 校验矩阵：缺目标 NotFound；目标非 active IllegalTransition；
    /// 目标是提案行 Invalid；全空 patch Invalid；单开提案互斥 Invalid
    ///（edit 与 deprecate 互斥同证）；semantic body <10 字符 Invalid。
    #[tokio::test]
    async fn propose_edit_validation_matrix() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = active_memory(b.as_ref(), "personal:u1").await;
            assert!(
                matches!(
                    b.propose_memory_edit("01NOPE", &patch_of("x 至少十个字符哦"))
                        .await,
                    Err(e) if matches!(e.downcast_ref::<CoreError>(),
                        Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
                ),
                "[{name}] 缺目标 NotFound"
            );
            let pend = b
                .add_memory(&NewMemory {
                    type_: MemoryType::Episodic,
                    scope: "personal:u1".into(),
                    title: None,
                    body: "待审行".into(),
                    confidence: 0.5,
                    status: MemoryStatus::Pending,
                    tags: vec![],
                    sources: vec![],
                    expires_at: None,
                    trigger_at: None,
                    fired_at: None,
                })
                .await
                .unwrap();
            assert!(
                matches!(
                    b.propose_memory_edit(&pend.id, &patch_of("x 至少十个字符哦"))
                        .await,
                    Err(e) if matches!(e.downcast_ref::<CoreError>(),
                        Some(CoreError::IllegalTransition(_)))
                ),
                "[{name}] 目标非 active 拒"
            );
            assert!(
                b.propose_memory_edit(&t.id, &ProposalPatch::default())
                    .await
                    .is_err(),
                "[{name}] 全空 patch 拒"
            );
            assert!(
                b.propose_memory_edit(&t.id, &patch_of("短")).await.is_err(),
                "[{name}] semantic <10 chars 拒"
            );
            let p1 = b
                .propose_memory_edit(&t.id, &patch_of("第一版提案正文十個字以上哦"))
                .await
                .unwrap();
            assert!(
                b.propose_memory_edit(&t.id, &patch_of("第二版提案正文十個字以上哦"))
                    .await
                    .is_err(),
                "[{name}] 单开提案互斥"
            );
            assert!(
                b.propose_memory_deprecation(&t.id, "也想废弃")
                    .await
                    .is_err(),
                "[{name}] deprecate 与 edit 同锁互斥"
            );
            // 驳回后可再提案
            b.set_status(&p1.id, MemoryStatus::Archived, "human:t", "驳回")
                .await
                .unwrap();
            assert!(
                b.propose_memory_edit(&t.id, &patch_of("驳回后新提案十个字以上"))
                    .await
                    .is_ok()
            );
        }
    }

    /// 目标 archived：propose 与 apply 双拒（IllegalTransition）。
    #[tokio::test]
    async fn archived_target_rejected_on_propose_and_apply() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = active_memory(b.as_ref(), "personal:u1").await;
            b.set_status(&t.id, MemoryStatus::Archived, "human:t", "归档")
                .await
                .unwrap();
            assert!(
                matches!(
                    b.propose_memory_edit(&t.id, &patch_of("对归档行提案十个字以上"))
                        .await,
                    Err(e) if matches!(e.downcast_ref::<CoreError>(),
                        Some(CoreError::IllegalTransition(_)))
                ),
                "[{name}] archived 目标 propose 拒"
            );
            // 先提案后归档 → apply 拒且提案行不动
            let t2 = active_memory(b.as_ref(), "personal:u1").await;
            let p = b
                .propose_memory_edit(&t2.id, &patch_of("先提案后归档十个字以上"))
                .await
                .unwrap();
            b.set_status(&t2.id, MemoryStatus::Archived, "human:t", "归档")
                .await
                .unwrap();
            assert!(
                matches!(
                    b.apply_memory_proposal(&p.id, "human:t", "批准").await,
                    Err(e) if matches!(e.downcast_ref::<CoreError>(),
                        Some(CoreError::IllegalTransition(_)))
                ),
                "[{name}] archived 目标 apply 拒"
            );
            assert_eq!(
                b.get_memory_quiet(&p.id).await.unwrap().unwrap().status,
                MemoryStatus::Pending,
                "[{name}] 提案行不动"
            );
        }
    }

    /// 提案行不可嵌套提案（目标 sources 含 lt:edit:/lt:deprecate: → Invalid）。
    #[tokio::test]
    async fn cannot_propose_on_proposal_row() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = active_memory(b.as_ref(), "personal:u1").await;
            let p = b
                .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
                .await
                .unwrap();
            assert!(
                b.propose_memory_edit(&p.id, &patch_of("对提案行提案十个字以上"))
                    .await
                    .is_err(),
                "[{name}]"
            );
            assert!(
                b.propose_memory_deprecation(&p.id, "对提案行废弃")
                    .await
                    .is_err(),
                "[{name}]"
            );
        }
    }

    /// R-M51-5 终审补强（PG 双连接并发）：两并发 propose 打同一 active
    /// 目标——目标行首读 FOR UPDATE 在行上串行化两写方，恰一胜一败，
    /// 且结果与交错顺序无关（败者阻塞至胜者提交后，EXISTS 单开检查必
    /// 判中 → Invalid "an open proposal already exists"）。tokio::join!
    /// 两事务并发持两条池内连接（connect 缺省 max=4，守卫占 1 余 3）
    /// 真实打到双连接；无 sleep、断言确定性结果。sqlite 侧由单连接互斥
    /// 天然串行，顺序双提案互斥已由 `propose_edit_validation_matrix`
    /// 覆盖，不重复建例。
    #[tokio::test]
    async fn propose_concurrent_dual_connection_single_winner() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，并发双提案用例跳过");
            return;
        };
        let store = &case.store;
        let t = active_memory(store, "personal:u1").await;
        // patch 先落局部：join! 臂内的 &临时 会 E0716（future 借用跨 await）
        let pa = patch_of("并发提案甲正文十个字以上");
        let pb = patch_of("并发提案乙正文十个字以上");
        let (ra, rb) = tokio::join!(
            store.propose_memory_edit(&t.id, &pa),
            store.propose_memory_edit(&t.id, &pb),
        );
        let (winner, loser) = match (ra, rb) {
            (Ok(w), Err(l)) => (w, l),
            (Err(l), Ok(w)) => (w, l),
            _ => panic!("并发双提案应恰一胜一败"),
        };
        // 胜者：pending 提案行，sources 恰一根 lt:edit: 指针
        assert_eq!(
            winner.status,
            MemoryStatus::Pending,
            "胜者为 pending 提案行"
        );
        assert_eq!(
            winner.sources,
            vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)],
            "胜者提案行指针指向目标"
        );
        // 败者：Invalid 且消息含单开互斥文案
        assert!(
            matches!(
                loser.downcast_ref::<CoreError>(),
                Some(CoreError::Invalid(_))
            ),
            "败者应 Invalid，实际：{loser:?}"
        );
        assert!(
            loser
                .to_string()
                .contains("an open proposal already exists"),
            "败者消息应含单开互斥文案，实际：{loser}"
        );
    }

    /// apply edit：目标行版本链 +1（reason=传参）、内容四字段落、sources
    /// 保目标自带（不带提案指针）、提案行归档且归档快照 reason="proposal applied"。
    #[tokio::test]
    async fn apply_edit_updates_target_and_archives_proposal() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = b
                .add_memory(&NewMemory {
                    type_: MemoryType::Semantic,
                    scope: "personal:u1".into(),
                    title: None,
                    body: "原始正文至少十个字符以上".into(),
                    confidence: 0.6,
                    status: MemoryStatus::Active,
                    tags: vec!["old".into()],
                    sources: vec!["lt:file:x.md".into()],
                    expires_at: None,
                    trigger_at: None,
                    fired_at: None,
                })
                .await
                .unwrap();
            let p = b
                .propose_memory_edit(
                    &t.id,
                    &ProposalPatch {
                        title: Some("新题".into()),
                        body: Some("提案正文也是十个字以上".into()),
                        tags: Some(vec!["new".into()]),
                        confidence: Some(0.9),
                    },
                )
                .await
                .unwrap();
            let updated = b
                .apply_memory_proposal(&p.id, "human:rev", crate::reasons::EDIT_PROPOSAL_APPLY)
                .await
                .unwrap();
            assert_eq!(updated.id, t.id, "[{name}]");
            assert_eq!(updated.status, MemoryStatus::Active, "[{name}]");
            assert_eq!(updated.body, "提案正文也是十个字以上", "[{name}]");
            assert_eq!(updated.title.as_deref(), Some("新题"), "[{name}]");
            assert_eq!(updated.tags, vec!["new".to_string()], "[{name}]");
            assert_eq!(updated.confidence, 0.9, "[{name}]");
            assert_eq!(
                updated.sources,
                vec!["lt:file:x.md".to_string()],
                "[{name}] sources 保目标自带"
            );
            let vs = b.list_versions(&t.id).await.unwrap();
            assert_eq!(vs.len(), 1, "[{name}]");
            assert_eq!(vs[0].1, "human:rev", "[{name}]");
            let pv = b.list_versions(&p.id).await.unwrap();
            assert_eq!(pv.len(), 1, "[{name}]");
            assert_eq!(
                pv[0].2.as_deref(),
                Some("proposal applied"),
                "[{name}] 提案行归档快照"
            );
            assert_eq!(
                b.get_memory_quiet(&p.id).await.unwrap().unwrap().status,
                MemoryStatus::Archived,
                "[{name}]"
            );
        }
    }

    /// apply deprecate：目标置 conflict（软失效）+ 提案行归档；目标内容不变。
    #[tokio::test]
    async fn apply_deprecate_sets_conflict() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = active_memory(b.as_ref(), "personal:u1").await;
            let p = b
                .propose_memory_deprecation(&t.id, "这条过时了：新版本已上线替代")
                .await
                .unwrap();
            assert_eq!(
                p.type_,
                MemoryType::Feedback,
                "[{name}] deprecate 提案 type=feedback"
            );
            assert!(p.body.contains("过时了"), "[{name}]");
            assert_eq!(
                p.sources,
                vec![format!("lt:deprecate:{}", t.id)],
                "[{name}]"
            );
            let updated = b
                .apply_memory_proposal(&p.id, "human:rev", crate::reasons::DEPRECATE_PROPOSAL_APPLY)
                .await
                .unwrap();
            assert_eq!(updated.status, MemoryStatus::Conflict, "[{name}]");
            assert_eq!(
                updated.body, "原始正文至少十个字符以上",
                "[{name}] 内容不变"
            );
            assert_eq!(
                b.get_memory_quiet(&p.id).await.unwrap().unwrap().status,
                MemoryStatus::Archived,
                "[{name}]"
            );
        }
    }

    /// apply 防御：提案行非 pending / 无指针行 / 目标缺失 → 拒。
    #[tokio::test]
    async fn apply_rejects_non_pending_pointerless_and_missing() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let t = active_memory(b.as_ref(), "personal:u1").await;
            assert!(
                matches!(
                    b.apply_memory_proposal(&t.id, "h", "r").await,
                    Err(e) if matches!(e.downcast_ref::<CoreError>(),
                        Some(CoreError::IllegalTransition(_)))
                ),
                "[{name}] 无指针普通行拒"
            );
            assert!(
                matches!(
                    b.apply_memory_proposal("01NOPE", "h", "r").await,
                    Err(e) if matches!(e.downcast_ref::<CoreError>(),
                        Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
                ),
                "[{name}] 提案缺失 NotFound"
            );
            let p = b
                .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
                .await
                .unwrap();
            b.apply_memory_proposal(&p.id, "h", "r").await.unwrap();
            assert!(
                matches!(
                    b.apply_memory_proposal(&p.id, "h", "r").await,
                    Err(e) if matches!(e.downcast_ref::<CoreError>(),
                        Some(CoreError::IllegalTransition(_)))
                ),
                "[{name}] 已归档提案重放拒"
            );
        }
    }

    #[tokio::test]
    async fn versions_and_rollback_restores() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m = b.add_memory(&nm("第一版正文：使用 pnpm")).await.unwrap();
            let v2 = nm("第二版正文：改用 bun");
            b.update_memory(&m.id, &v2, "human:hjx", "改写")
                .await
                .unwrap();
            b.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
                .await
                .unwrap();

            // 版本链升序 + actor/reason 原样；未知 id → 空
            let vs = b.list_versions(&m.id).await.unwrap();
            let nos: Vec<i64> = vs.iter().map(|(n, ..)| *n).collect();
            assert_eq!(nos, vec![1, 2], "[{name}]");
            assert_eq!(vs[0].1, "human:hjx", "[{name}]");
            assert_eq!(vs[0].2.as_deref(), Some("改写"), "[{name}]");
            assert_eq!(vs[1].1, "dream", "[{name}]");
            assert!(vs.iter().all(|(_, _, _, at)| !at.is_empty()), "[{name}]");
            assert!(
                b.list_versions("nope").await.unwrap().is_empty(),
                "[{name}]"
            );

            // rollback 到 v1：内容与状态整体还原、版本链 +1
            let restored = b.rollback_memory(&m.id, 1, "human:hjx").await.unwrap();
            assert_eq!(restored.body, "第一版正文：使用 pnpm", "[{name}]");
            assert_eq!(
                restored.status,
                MemoryStatus::Pending,
                "[{name}] 快照含原状态"
            );
            assert_eq!(
                b.list_versions(&m.id).await.unwrap().len(),
                3,
                "[{name}] rollback 前的当前行再快照一条"
            );

            // 回滚到不存在的版本 → NotFound（含版本号）
            let err = b.rollback_memory(&m.id, 99, "human:hjx").await.unwrap_err();
            assert!(err.to_string().contains("99"), "[{name}] {err:#}");
        }
    }

    /// （M57 Part B）as-of 历史读双后端等价：夹具同 sqlite 内联款
    /// （add → update 改 body → set_status 归档 → 稳态 update），黑盒以
    /// `list_versions` 带回的 at 原串为界（±1ns 派生归一串）——区间语义
    /// （快照 N = 第 N 次变更前状态：`at(vK) <= T < at(vK+1)` → v_{K+1}
    /// 快照）/ 边界（T == at(vK) → 严格大于 → v_{K+1}）/ version_no 配对 /
    /// quiet / 未知与空入参 / rollback 追加快照不打扰旧区间，两后端同判。
    /// 夹具各变更间小睡 2ms：保证链 at 严格递增（区间界前提，前置断言）。
    #[tokio::test]
    async fn get_memory_as_of_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let nap = || async { tokio::time::sleep(std::time::Duration::from_millis(2)).await };
            let m = b.add_memory(&nm("body-v1")).await.unwrap();
            nap().await;
            let m2 = b
                .update_memory(&m.id, &nm("body-v2"), "human:hjx", "第一次改写")
                .await
                .unwrap();
            nap().await;
            let m3 = b
                .set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档")
                .await
                .unwrap();
            let mut u4 = nm("body-v4");
            u4.status = MemoryStatus::Archived; // 稳态保持：archived→archived 放行
            nap().await;
            let m4 = b
                .update_memory(&m.id, &u4, "human:hjx", "归档后修正")
                .await
                .unwrap();

            let vs = b.list_versions(&m.id).await.unwrap();
            assert_eq!(vs.len(), 3, "[{name}] 三次变更应落三条快照");
            let at = |i: usize| vs[i].3.clone();
            // 前提：链 at 严格递增（夹具小睡保证；塌平则区间界失义）
            assert!(
                at(0) < at(1) && at(1) < at(2),
                "[{name}] 夹具 at 须严格递增：{:?}",
                [at(0), at(1), at(2)]
            );
            // 归一串 ±1ns 派生（与 at 原串同定宽形态）
            let ns = |s: &str, d: i64| {
                (DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
                    + chrono::TimeDelta::nanoseconds(d))
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
            };

            // 1) T < at(v1) → v1 初态（add 返回原样 12 字段）+ version_no=1
            let (got, vn) = b
                .get_memory_as_of(&m.id, &ns(&at(0), -1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vn, Some(1), "[{name}]");
            assert_eq!(got, m, "[{name}] T < at(v1) 应直取 v1 快照");

            // 2) at(v1) < T < at(v2) → v2 快照（第一次变更后、第二次前）
            let (got, vn) = b
                .get_memory_as_of(&m.id, &ns(&at(0), 1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vn, Some(2), "[{name}]");
            assert_eq!(got, m2, "[{name}] 区间 (at(v1), at(v2)) 应取 v2 快照");

            // 3) at(v2) < T < at(v3) → v3 快照（第二次变更后、第三次前）
            let (got, vn) = b
                .get_memory_as_of(&m.id, &ns(&at(1), 1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vn, Some(3), "[{name}]");
            assert_eq!(got, m3, "[{name}] 区间 (at(v2), at(v3)) 应取 v3 快照");

            // 4) T > at(末条) → 当前行（quiet 形态）+ version_no=None
            let (got, vn) = b
                .get_memory_as_of(&m.id, &ns(&at(2), 1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vn, None, "[{name}]");
            assert_eq!(
                got,
                b.get_memory_quiet(&m.id).await.unwrap().unwrap(),
                "[{name}] 当前行路径 = quiet 形态"
            );
            assert_eq!(got, m4, "[{name}]");

            // 5) 边界：T == at(vK) 原串 → v_{K+1}（严格大于语义，at 原串回查）
            let (got, vn) = b.get_memory_as_of(&m.id, &at(0)).await.unwrap().unwrap();
            assert_eq!(
                (vn, got == m2),
                (Some(2), true),
                "[{name}] T == at(v1) → v2"
            );
            let (got, vn) = b.get_memory_as_of(&m.id, &at(1)).await.unwrap().unwrap();
            assert_eq!(
                (vn, got == m3),
                (Some(3), true),
                "[{name}] T == at(v2) → v3"
            );
            let (got, vn) = b.get_memory_as_of(&m.id, &at(2)).await.unwrap().unwrap();
            assert_eq!(
                (vn, got == m4),
                (None, true),
                "[{name}] T == at(末条) → 当前行"
            );

            // 7) 未知 id → None；空 id / 空 at / 纯空白 → Invalid
            assert!(
                b.get_memory_as_of("nope", &at(0)).await.unwrap().is_none(),
                "[{name}] 未知 id → None"
            );
            for (id, t) in [("", at(0).clone()), (m.id.as_str(), String::new())] {
                let err = b.get_memory_as_of(id, &t).await.unwrap_err();
                assert!(
                    matches!(
                        err.downcast_ref::<crate::model::CoreError>(),
                        Some(crate::model::CoreError::Invalid(_))
                    ),
                    "[{name}] 空入参应 Invalid（得 {err}）"
                );
            }

            // 8) quiet：快照与当前行两路径都不触 last_accessed_at（touch 后比对）
            b.touch_accessed(std::slice::from_ref(&m.id)).await.unwrap();
            let before = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
            assert!(
                before.last_accessed_at.is_some(),
                "[{name}] 前置：已置已知值"
            );
            let _ = b.get_memory_as_of(&m.id, &at(0)).await.unwrap().unwrap(); // 快照路径
            let _ = b.get_memory_as_of(&m.id, &at(2)).await.unwrap().unwrap(); // 当前行路径
            let after = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
            assert_eq!(
                before.last_accessed_at, after.last_accessed_at,
                "[{name}] as-of 两路径均不得触 last_accessed_at"
            );

            // 6) rollback 追加快照不打扰旧区间：跨回滚 as-of 正确
            let pre_rollback = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
            nap().await;
            let restored = b.rollback_memory(&m.id, 1, "human:hjx").await.unwrap();
            assert_eq!(restored.body, "body-v1", "[{name}]");
            assert_eq!(
                b.list_versions(&m.id).await.unwrap().len(),
                4,
                "[{name}] rollback 前置态再快照一条"
            );
            let (got, vn) = b
                .get_memory_as_of(&m.id, &ns(&at(0), -1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vn, Some(1), "[{name}] 回滚后旧区间原样");
            assert_eq!(got, m, "[{name}]");
            // at(末条旧快照) 与 at(v4)=now 之间 → v4 快照（回滚前置态在链）
            let (got, vn) = b
                .get_memory_as_of(&m.id, &ns(&at(2), 1))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vn, Some(4), "[{name}] 回滚前置态应为 v4 快照");
            assert_eq!(got, pre_rollback, "[{name}] v4 快照 = 回滚前当前行");
            // T >= at(v4)（远未来）→ 回滚后当前行
            let (got, vn) = b
                .get_memory_as_of(&m.id, "2999-01-01T00:00:00.000000000Z")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(vn, None, "[{name}]");
            assert_eq!(got.body, "body-v1", "[{name}]");
            assert_eq!(
                got.status,
                MemoryStatus::Pending,
                "[{name}] 回滚还原 v1 状态"
            );
        }
    }

    // ---- dream_state / 向量 ----

    #[tokio::test]
    async fn dream_state_roundtrip() {
        let h = harness().await;
        for (name, b) in &h.cases {
            assert_eq!(
                b.get_dream_state("encode_watermark").await.unwrap(),
                None,
                "[{name}]"
            );
            b.set_dream_state("encode_watermark", "01jdz0aaaaaaaaaaaaaaaaaaaaaa")
                .await
                .unwrap();
            b.set_dream_state("encode_watermark", "01jdz0bbbbbbbbbbbbbbbbbbbbbb")
                .await
                .unwrap();
            assert_eq!(
                b.get_dream_state("encode_watermark")
                    .await
                    .unwrap()
                    .as_deref(),
                Some("01jdz0bbbbbbbbbbbbbbbbbbbbbb"),
                "[{name}] UPSERT 覆盖语义"
            );
            assert_eq!(
                b.get_dream_state("other_key").await.unwrap(),
                None,
                "[{name}]"
            );
        }
    }

    /// （M93 T10）`list_dream_state_prefix` 双后端等价：前缀命中 + key ASC
    /// 确定性序 + 前缀外不收；键含 `%`/`_`（合法文件名字符）不误配——
    /// substr/left 定长截取等值（按字符计数，两后端同口径），非 LIKE
    /// 通配域。
    #[tokio::test]
    async fn dream_state_prefix_listing_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            b.set_dream_state("ingest:docs:/r/b%25.md", "1:2;[]")
                .await
                .unwrap();
            b.set_dream_state("ingest:docs:/r/a.md", "3:4;[]")
                .await
                .unwrap();
            b.set_dream_state("ingest:claude-code:/r/a.jsonl", "5:6")
                .await
                .unwrap();
            let kvs = b.list_dream_state_prefix("ingest:docs:").await.unwrap();
            assert_eq!(
                kvs,
                vec![
                    ("ingest:docs:/r/a.md".to_string(), "3:4;[]".to_string()),
                    ("ingest:docs:/r/b%25.md".to_string(), "1:2;[]".to_string()),
                ],
                "[{name}] 前缀命中 + key ASC；% 键不吞前缀域、前缀外不收"
            );
            assert!(
                b.list_dream_state_prefix("ingest:none:")
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 无命中 = 空"
            );
            for (k, _) in &kvs {
                b.delete_dream_state(k).await.unwrap();
            }
            b.delete_dream_state("ingest:claude-code:/r/a.jsonl")
                .await
                .unwrap();
        }
    }

    /// （M93 T10，R-M93-5）`tombstone_transcript_sessions` 双后端等价：
    /// 按会话键精确清空（content=''、purged_at 落时刻、行/id/元数据留驻）
    /// ；幂等（IS NULL 门，重跑 0 且 purged_at 值稳定）；同会话键的他人
    /// owner 行与他 machine 行不误伤；不存在的会话键 = 0 非错误；空清单
    /// = 0。**M83 两档豁免不适用**（目标是调用方显式会话键非保留期候选
    /// ——被 active 记忆引用的行照清，SDD T10 设计分叉）。
    #[tokio::test]
    async fn tombstone_transcript_sessions_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let r1 = b
                .upsert_transcript_tristate(&nt("docs/a-w001", "甲文档全文"))
                .await
                .unwrap()
                .record;
            let r2 = b
                .upsert_transcript_tristate(&nt("docs/b-w001", "乙文档全文"))
                .await
                .unwrap()
                .record;
            // 同会话键他人 owner 行 + 同 owner 他 machine 行：键三元组
            // 精确匹配的负例
            let r_other_owner = b
                .upsert_transcript_tristate(&nt_owner("alice", "docs/a-w001", "他人行"))
                .await
                .unwrap()
                .record;
            let mut other_machine = nt("docs/a-w001", "他机行");
            other_machine.machine = "mac9".into();
            let r_other_machine = b
                .upsert_transcript_tristate(&other_machine)
                .await
                .unwrap()
                .record;
            // 被 active 记忆引用 r1（M83 被引用豁免的对照——本面不豁免）
            let mut m = nm("引用宿主");
            m.status = MemoryStatus::Active;
            m.sources = vec![format!("lt:t:mac1:20261130:{}", r1.id)];
            b.add_memory(&m).await.unwrap();

            assert_eq!(
                b.tombstone_transcript_sessions(
                    "default",
                    "mac1",
                    &[],
                    "2026-11-30T00:00:00.000000000Z"
                )
                .await
                .unwrap(),
                0,
                "[{name}] 空清单 = 0"
            );
            let n = b
                .tombstone_transcript_sessions(
                    "default",
                    "mac1",
                    &["docs/a-w001".to_string()],
                    "2026-11-30T00:00:00.000000000Z",
                )
                .await
                .unwrap();
            assert_eq!(n, 1, "[{name}] 精确命中一行");

            let t1 = b.get_transcript(&r1.id).await.unwrap().unwrap();
            assert_eq!(t1.content, "", "[{name}] content 清空");
            assert_eq!(
                t1.purged_at.as_deref(),
                Some("2026-11-30T00:00:00.000000000Z"),
                "[{name}] purged_at 落时刻（RFC3339 串回读）"
            );
            assert_eq!(t1.id, r1.id, "[{name}] 行与 id 留驻");
            assert_eq!(
                (t1.owner.as_str(), t1.machine.as_str()),
                ("default", "mac1")
            );
            // 负例：同键他人 owner / 同 owner 他 machine 不误伤
            let t_o = b.get_transcript(&r_other_owner.id).await.unwrap().unwrap();
            assert!(
                t_o.purged_at.is_none() && !t_o.content.is_empty(),
                "[{name}] 他人 owner 不误伤"
            );
            let t_m = b
                .get_transcript(&r_other_machine.id)
                .await
                .unwrap()
                .unwrap();
            assert!(
                t_m.purged_at.is_none() && !t_m.content.is_empty(),
                "[{name}] 他 machine 不误伤"
            );
            let t2 = b.get_transcript(&r2.id).await.unwrap().unwrap();
            assert!(
                t2.purged_at.is_none() && !t2.content.is_empty(),
                "[{name}]他会话不误伤"
            );

            // 幂等：IS NULL 门——重跑 0 且 purged_at 值稳定
            let n2 = b
                .tombstone_transcript_sessions(
                    "default",
                    "mac1",
                    &["docs/a-w001".to_string()],
                    "2026-12-01T00:00:00.000000000Z",
                )
                .await
                .unwrap();
            assert_eq!(n2, 0, "[{name}] 已 tombstone 行不再触达");
            assert_eq!(
                b.get_transcript(&r1.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .purged_at
                    .as_deref(),
                Some("2026-11-30T00:00:00.000000000Z"),
                "[{name}] purged_at 值稳定（不重写）"
            );
            // 不存在的会话键 = 0 非错误
            assert_eq!(
                b.tombstone_transcript_sessions(
                    "default",
                    "mac1",
                    &["docs/none-w001".to_string()],
                    "2026-11-30T00:00:00.000000000Z"
                )
                .await
                .unwrap(),
                0,
                "[{name}] 缺行 = 0"
            );
        }
    }

    // ---- M9-T2：scope_acl 双后端等价（迁移 v6 + DAO） ----

    /// ACL DAO 双后端等价：list 空 → set → UPSERT 覆盖 → list (scope,user)
    /// 升序 → delete 幂等（缺行 Ok）→ 非法入参 Invalid。
    #[tokio::test]
    async fn acl_roundtrip_equivalent_across_backends() {
        let h = harness().await;
        use crate::backend::{AclRow, Role};
        for (name, b) in &h.cases {
            assert!(
                b.list_acl().await.unwrap().is_empty(),
                "[{name}] 初始应无 ACL 行"
            );
            b.set_acl("team:eng", "alice", Role::Reader).await.unwrap();
            b.set_acl("team:eng", "bob", Role::Writer).await.unwrap();
            b.set_acl("personal:hjx", "carol", Role::Admin)
                .await
                .unwrap();
            // UPSERT：同 (scope,user) 覆盖 role
            b.set_acl("team:eng", "alice", Role::Admin).await.unwrap();
            assert_eq!(
                b.list_acl().await.unwrap(),
                vec![
                    AclRow {
                        scope: "personal:hjx".into(),
                        user: "carol".into(),
                        role: Role::Admin,
                    },
                    AclRow {
                        scope: "team:eng".into(),
                        user: "alice".into(),
                        role: Role::Admin,
                    },
                    AclRow {
                        scope: "team:eng".into(),
                        user: "bob".into(),
                        role: Role::Writer,
                    },
                ],
                "[{name}] list 按 (scope, user) 升序"
            );

            // delete 幂等：缺行 Ok 空转
            b.delete_acl("team:eng", "alice").await.unwrap();
            b.delete_acl("team:eng", "alice").await.unwrap();
            let rest = b.list_acl().await.unwrap();
            assert_eq!(rest.len(), 2, "[{name}]");
            assert!(!rest.iter().any(|r| r.user == "alice"), "[{name}]");

            // 非法入参：空 scope/user、Role::None → Invalid（与 sqlite 同口径）
            for (scope, user, role) in [
                ("", "alice", Role::Reader),
                ("team:eng", "", Role::Reader),
                ("team:eng", "bob", Role::None),
            ] {
                let err = b.set_acl(scope, user, role).await.unwrap_err();
                assert!(
                    matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                    "[{name}] set_acl({scope:?},{user:?},{role:?}) 应 Invalid：{err:#}"
                );
            }
        }
    }

    // ---- M48：team_members + scope_meta 双后端等价（迁移 v15 + DAO） ----

    /// 成员/档位 DAO 双后端等价（M48）：list 空 → upsert 两成员（覆盖一次）
    /// + 两档位 → list（team/scope 升序）→ delete ghost 幂等 → list 同形。
    /// 行集字段级相等断言（created_at/modified_at 两后端各自生成、按既有
    /// 等价测试惯例忽略——TEXT RFC3339 同形口径见 [`MIGRATE_V15`]）。
    #[tokio::test]
    async fn team_members_scope_meta_equivalent_across_backends() {
        let h = harness().await;
        use crate::backend::{Role, TeamMemberRow, Visibility};
        for (name, b) in &h.cases {
            assert!(
                b.list_team_members().await.unwrap().is_empty(),
                "[{name}] 初始应无成员行"
            );
            assert!(
                b.list_scope_meta().await.unwrap().is_empty(),
                "[{name}] 初始应无档位行"
            );

            // upsert 两成员（覆盖一次）+ 两档位
            b.upsert_team_member("team:alpha", "alice", Role::Reader)
                .await
                .unwrap();
            b.upsert_team_member("team:alpha", "bob", Role::Writer)
                .await
                .unwrap();
            b.upsert_team_member("team:alpha", "alice", Role::Admin)
                .await
                .unwrap(); // UPSERT：同 (team,user) 覆盖 role
            b.upsert_scope_meta("project:beta", Visibility::Internal, None)
                .await
                .unwrap();
            b.upsert_scope_meta("team:alpha", Visibility::Private, None)
                .await
                .unwrap();

            // list：team 升序 / scope 升序（两后端同形——PG COLLATE "C" vs
            // SQLite BINARY）；时间戳除外按惯例忽略
            let members = b.list_team_members().await.unwrap();
            let member_keys: Vec<(String, String, Role)> = members
                .iter()
                .map(|r: &TeamMemberRow| (r.team.clone(), r.user.clone(), r.role))
                .collect();
            assert_eq!(
                member_keys,
                vec![
                    ("team:alpha".into(), "alice".into(), Role::Admin),
                    ("team:alpha".into(), "bob".into(), Role::Writer),
                ],
                "[{name}] 成员行 (team, user, role) 升序 + 覆盖生效"
            );
            let scopes = b.list_scope_meta().await.unwrap();
            let scope_keys: Vec<(String, Visibility)> = scopes
                .iter()
                .map(|r| (r.scope.clone(), r.visibility))
                .collect();
            assert_eq!(
                scope_keys,
                vec![
                    ("project:beta".into(), Visibility::Internal),
                    ("team:alpha".into(), Visibility::Private),
                ],
                "[{name}] 档位行 (scope, visibility) 升序"
            );

            // delete 幂等：缺行 Ok 空转（ghost 行不存在）
            b.delete_team_member("team:ghost", "ghost").await.unwrap();
            b.delete_scope_meta("project:ghost").await.unwrap();
            let members2 = b.list_team_members().await.unwrap();
            assert_eq!(members2.len(), 2, "[{name}] ghost 删除不影响既有行");
            let scopes2 = b.list_scope_meta().await.unwrap();
            assert_eq!(scopes2.len(), 2, "[{name}] ghost 删除不影响既有行");

            // 真删一行 → list 收缩（字段级往返闭环）
            b.delete_team_member("team:alpha", "bob").await.unwrap();
            b.delete_scope_meta("project:beta").await.unwrap();
            let member_keys2: Vec<(String, String)> = b
                .list_team_members()
                .await
                .unwrap()
                .into_iter()
                .map(|r| (r.team, r.user))
                .collect();
            assert_eq!(
                member_keys2,
                vec![("team:alpha".to_string(), "alice".to_string())],
                "[{name}] 删后成员行收缩"
            );
            let scope_keys2: Vec<String> = b
                .list_scope_meta()
                .await
                .unwrap()
                .into_iter()
                .map(|r| r.scope)
                .collect();
            assert_eq!(
                scope_keys2,
                vec!["team:alpha".to_string()],
                "[{name}] 删后档位行收缩"
            );
        }
    }

    // ---- M48：行级可见谓词四通道 SQL 下推（两后端 list_memories_ranged） ----

    /// 单视图双表达取命中 id 集（升序返回，便于集合相等断言）：SQL 版
    /// [`StoreBackend::list_memories_ranged`]（谓词下推 WHERE）∪ 内存版
    /// [`Lingtai::hybrid_search_visible`]（融合后逐行 [`ScopeView::is_visible`]，
    /// 同 filter 同 limit）。
    async fn m48_visible_ids(
        b: &Arc<dyn StoreBackend>,
        lt: &Lingtai,
        view: &ScopeView,
    ) -> (Vec<String>, Vec<String>) {
        let mut sql_ids: Vec<String> = b
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                Some(view),
                None,
                false,
                100,
                0,
            )
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        sql_ids.sort();
        let mut mem_ids: Vec<String> = lt
            .hybrid_search_visible("甲锚", &MemFilter::default(), view, 100)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.id)
            .collect();
        mem_ids.sort();
        (sql_ids, mem_ids)
    }

    /// 行级可见谓词四通道双后端 × 双表达等价（M48，spec §2.2）：造数
    /// alice 三条记忆（personal:alice / team:eng:lingtai / project:x）+ bob
    /// 一条（personal:bob，全部含查询锚点「甲锚」），成员行 bob∈team:eng
    /// （reader）、档位行 project:x=private、显式 ACL 行 (project:x, carol,
    /// reader)——每库跑两遍（SQL 版 ∪ 内存版），四路命中 id 集合逐路相等：
    /// - alice 视图：{personal:alice, team:eng:lingtai}（非成员，project:x
    ///   被档位收紧；非成员共享根 internal 兜底照旧可见）；
    /// - bob 视图：{personal:bob, team:eng:lingtai}（成员子树开通道）；
    /// - carol 视图：{team:eng:lingtai, project:x}——brief 断言矩阵的
    ///   `{project:x}` 为「显式行开缝 private 库」的判别高亮：project:x 对
    ///   alice/bob 收紧、独 carol 经显式行可见（行 > 档位，R-M9-6）；完整
    ///   命中集还含非成员共享根的 internal 兜底行（spec §2.2 判定树 ⑤，
    ///   与 T3 内存谓词同构——档位只收紧 private 根子树，不开除其他共享行）；
    /// - 空快照视图（无成员无档位）= 共享 scope 全可见（零漂移对照，design
    ///   §2.4：三表空态 NOT EXISTS 恒真 = 现状 M32 二通道行为）。
    ///
    /// 视图快照由库内派生（与 serve 侧每请求快照同构，Task 5 接线目标）：
    /// ACL 全量（is_visible 内部按 r.user 过滤）、成员行按本人过滤（③ 通道
    /// 不查 user）、private 根 = 档位行两段根全形（[`two_seg_root`]）。
    #[tokio::test]
    async fn visible_predicate_m48_equivalent_across_backends_and_expressions() {
        let h = harness().await;
        use crate::backend::two_seg_root;
        for (name, b) in &h.cases {
            // 记忆面挂在 Lingtai 下（写入同时进底账与 tantivy 索引——内存
            // 检索路需要 BM25 候选；底账行与 SQL 路同一事实源）
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();

            // 造数（两库同序）：四条记忆全部含锚点
            let mut id_of = std::collections::HashMap::new();
            for (i, sc) in [
                "personal:alice",
                "team:eng:lingtai",
                "project:x",
                "personal:bob",
            ]
            .iter()
            .enumerate()
            {
                let mut m = nm(&format!("甲锚M48谓词正文编号{i:02}，内容互异"));
                m.scope = (*sc).to_string();
                m.status = MemoryStatus::Active;
                let mem = lt.add(m).await.unwrap();
                id_of.insert(*sc, mem.id);
            }
            let ids = |scopes: &[&str]| -> Vec<String> {
                let mut v: Vec<String> = scopes.iter().map(|s| id_of[*s].clone()).collect();
                v.sort();
                v
            };

            // 阶段一（零漂移对照）：成员/档位/ACL 三表全空——空快照视图下
            // 四路相等 = 共享 scope 全可见（他人 personal 照 M32 基线不可见，
            // 非 M48 收口面）；空表 NOT EXISTS 恒真，谓词不漂移
            let empty_view = ScopeView::new("dave", Vec::new(), Vec::new(), Vec::new());
            let (sql_d, mem_d) = m48_visible_ids(b, &lt, &empty_view).await;
            assert_eq!(
                sql_d, mem_d,
                "[{name}] 零漂移对照：SQL 版与内存版逐 id 相等"
            );
            assert_eq!(
                sql_d,
                ids(&["team:eng:lingtai", "project:x"]),
                "[{name}] 空表态 = 共享 scope 全可见（design §2.4 零漂移）"
            );

            // 阶段二：权限行三件（成员 / 档位 / 显式行）
            b.upsert_team_member("team:eng", "bob", Role::Reader)
                .await
                .unwrap();
            b.upsert_scope_meta("project:x", Visibility::Private, None)
                .await
                .unwrap();
            b.set_acl("project:x", "carol", Role::Reader).await.unwrap();

            // 三份视图快照（库内派生，同构 serve 侧取数方式）
            let acl = b.list_acl().await.unwrap();
            let members_of = |user: &str, rows: Vec<TeamMemberRow>| -> Vec<TeamMemberRow> {
                rows.into_iter().filter(|r| r.user == user).collect()
            };
            let all_members = b.list_team_members().await.unwrap();
            let alice_members = members_of("alice", all_members.clone());
            let bob_members = members_of("bob", all_members.clone());
            let carol_members = members_of("carol", all_members.clone());
            let dave_members = members_of("dave", all_members);
            let private_roots: Vec<String> = b
                .list_scope_meta()
                .await
                .unwrap()
                .into_iter()
                .filter(|r| r.visibility == Visibility::Private)
                .map(|r| two_seg_root(&r.scope))
                .collect();

            // alice 视图：本人库 + internal 兜底共享根；project:x 档位收紧
            let alice_view =
                ScopeView::new("alice", acl.clone(), alice_members, private_roots.clone());
            let (sql_a, mem_a) = m48_visible_ids(b, &lt, &alice_view).await;
            assert_eq!(sql_a, mem_a, "[{name}] alice 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_a,
                ids(&["personal:alice", "team:eng:lingtai"]),
                "[{name}] alice：project:x 收紧（非成员无通道开缝）"
            );

            // bob 视图：成员通道子树命中 team:eng:lingtai
            let bob_view = ScopeView::new("bob", acl.clone(), bob_members, private_roots.clone());
            let (sql_b, mem_b) = m48_visible_ids(b, &lt, &bob_view).await;
            assert_eq!(sql_b, mem_b, "[{name}] bob 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_b,
                ids(&["personal:bob", "team:eng:lingtai"]),
                "[{name}] bob：成员子树可见 + project:x 收紧"
            );

            // carol 视图：显式行开缝 private 库（行 > 档位）+ internal 兜底
            let carol_view =
                ScopeView::new("carol", acl.clone(), carol_members, private_roots.clone());
            let (sql_c, mem_c) = m48_visible_ids(b, &lt, &carol_view).await;
            assert_eq!(sql_c, mem_c, "[{name}] carol 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_c,
                ids(&["team:eng:lingtai", "project:x"]),
                "[{name}] carol：project:x 显式行开缝（alice/bob 不可见对照）"
            );

            // 无行用户（dave）在已播种档位库上：档位快照非空 → project:x
            // 收紧，SQL 子查询与内存快照同一答案（快照派生一致性延伸）
            let dave_view = ScopeView::new("dave", acl.clone(), dave_members, private_roots);
            let (sql_d2, mem_d2) = m48_visible_ids(b, &lt, &dave_view).await;
            assert_eq!(sql_d2, mem_d2, "[{name}] dave 视图：SQL 版与内存版相等");
            assert_eq!(
                sql_d2,
                ids(&["team:eng:lingtai"]),
                "[{name}] dave：project:x 经档位收紧（快照与库内子查询同判）"
            );
        }
    }

    /// 行级可见谓词 `_` 根隔离（M48 审查裁定，R-M48 fix-1）：成员根含 `_`
    ///（白名单合法——valid_username 放行）时，旧 LIKE 形态
    /// `scope LIKE t.team || ':%'` 的 `_` 单字符通配会**过匹配**异团队根
    ///（fail-open 越权可见）；substr 字节序等值形态通配符语义整体免疫
    ///（与 personal 通道 M10-B 同口径）。判别场景：成员 bob∈team:foo_bar；
    /// 异团队根 `team:fooXbar` 收紧 private（档位行）——**该档位行是判别
    /// 前提**：无档位行时 ⑤ internal 兜底本就令两行双可见，恰见断言在
    /// 新旧两形态恒假（修复指令草图「无档位行」按此修正，账见
    /// task-6-report fix-1 节）。断言：bob 视图 SQL 版
    ///（[`StoreBackend::list_memories_ranged`]）与内存版
    ///（[`Lingtai::hybrid_search_visible`]）命中恰 {team:foo_bar:x}，不含
    /// team:fooXbar:y——旧 LIKE 形态 SQL 侧过匹配 → RED，substr 形态
    /// GREEN 且两路同集合。
    #[tokio::test]
    async fn visible_predicate_underscore_root_isolation() {
        let h = harness().await;
        use crate::backend::two_seg_root;
        for (name, b) in &h.cases {
            // 记忆面挂在 Lingtai 下（写入同进底账与索引——内存检索路要
            // BM25 候选；锚点与 m48_visible_ids 的查询词对齐）
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();

            // 造数：两条记忆全含锚点，scope 落在相邻团队根（`_` 与相邻
            // 字符构成 LIKE 单字符通配的过匹配靶面）
            let mut id_of = std::collections::HashMap::new();
            for (i, sc) in ["team:foo_bar:x", "team:fooXbar:y"].iter().enumerate() {
                let mut m = nm(&format!("甲锚M48下划线根正文编号{i:02}"));
                m.scope = (*sc).to_string();
                m.status = MemoryStatus::Active;
                let mem = lt.add(m).await.unwrap();
                id_of.insert(*sc, mem.id);
            }

            // 权限行：成员 bob∈team:foo_bar（白名单合法的 `_` 根）+ 异团队
            // 根 private 收紧（判别前提，见本用例 doc）
            b.upsert_team_member("team:foo_bar", "bob", Role::Reader)
                .await
                .unwrap();
            b.upsert_scope_meta("team:fooXbar", Visibility::Private, None)
                .await
                .unwrap();

            // bob 视图快照（库内派生，同构 serve 侧每请求取数）
            let acl = b.list_acl().await.unwrap();
            let bob_members: Vec<TeamMemberRow> = b
                .list_team_members()
                .await
                .unwrap()
                .into_iter()
                .filter(|r| r.user == "bob")
                .collect();
            let private_roots: Vec<String> = b
                .list_scope_meta()
                .await
                .unwrap()
                .into_iter()
                .filter(|r| r.visibility == Visibility::Private)
                .map(|r| two_seg_root(&r.scope))
                .collect();
            let bob_view = ScopeView::new("bob", acl, bob_members, private_roots);

            let (sql_ids, mem_ids) = m48_visible_ids(b, &lt, &bob_view).await;
            let foo_bar_id = id_of["team:foo_bar:x"].clone();
            let foreign_id = id_of["team:fooXbar:y"].clone();
            assert_eq!(
                sql_ids, mem_ids,
                "[{name}] `_` 根隔离：SQL 版与内存版逐 id 相等"
            );
            assert_eq!(
                sql_ids,
                vec![foo_bar_id],
                "[{name}] bob 恰见本团队根行；异团队 private 行不可见"
            );
            assert!(
                !mem_ids.contains(&foreign_id),
                "[{name}] 异团队行必须不可见（LIKE `_` 通配过匹配 = fail-open）"
            );
        }
    }

    // ---- M15：users DAO 双后端等价（迁移 v8 + 认证过滤 + 级联清理） ----

    /// users DAO 双后端等价：create → find_by_token_hash（disabled 过滤）→
    /// list username 升序 → reset 旧 hash 失效 → disable/enable 往返 →
    /// count_admin → delete 级联清 scope_acl 同名行；缺用户 NotFound。
    #[tokio::test]
    async fn users_dao_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            use crate::backend::Role;
            assert!(
                b.list_users().await.unwrap().is_empty(),
                "[{name}] 初始应无用户"
            );
            b.create_user("alice", "hash-alice", false, None)
                .await
                .unwrap();
            b.create_user("root", "hash-root", true, None)
                .await
                .unwrap();

            // 认证查询：命中/未命中 + is_admin 语义
            let alice = b
                .find_user_by_token_hash("hash-alice")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(alice.username, "alice", "[{name}]");
            assert!(!alice.is_admin, "[{name}]");
            let root = b
                .find_user_by_token_hash("hash-root")
                .await
                .unwrap()
                .unwrap();
            assert!(root.is_admin, "[{name}]");
            assert!(
                b.find_user_by_token_hash("hash-nope")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}]"
            );

            // list：username 升序（两后端同形——PG COLLATE "C" vs SQLite BINARY）
            let users = b.list_users().await.unwrap();
            assert_eq!(
                users
                    .iter()
                    .map(|u| u.username.as_str())
                    .collect::<Vec<_>>(),
                vec!["alice", "root"],
                "[{name}] username 升序"
            );
            assert_eq!(b.count_admin_users().await.unwrap(), 1, "[{name}]");

            // 禁用 → 认证失效（disabled_at IS NULL 过滤）；get 管理面仍可见
            b.set_user_disabled("alice", true).await.unwrap();
            assert!(
                b.find_user_by_token_hash("hash-alice")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}] 禁用即凭证失效"
            );
            let got = b.get_user("alice").await.unwrap().unwrap();
            assert!(got.disabled_at.is_some(), "[{name}] get 可见禁用态");
            // enable 往返
            b.set_user_disabled("alice", false).await.unwrap();
            assert!(
                b.find_user_by_token_hash("hash-alice")
                    .await
                    .unwrap()
                    .is_some(),
                "[{name}] enable 恢复认证"
            );

            // reset：旧 hash 未命中、新 hash 命中（旧 token 即失效——M50 起
            // reset_user_token 吊销全部旧令牌 + 签发 label="reset" 新行）
            b.reset_user_token("alice", "hash-alice-2").await.unwrap();
            assert!(
                b.find_user_by_token_hash("hash-alice")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}] 旧 hash 失效"
            );
            assert!(
                b.find_user_by_token_hash("hash-alice-2")
                    .await
                    .unwrap()
                    .is_some(),
                "[{name}] 新 hash 生效"
            );

            // 缺用户：UPDATE → NotFound（两后端同口径，REST 404）
            for err in [
                b.reset_user_token("ghost", "h").await.unwrap_err(),
                b.set_user_disabled("ghost", true).await.unwrap_err(),
            ] {
                assert!(
                    matches!(
                        err.downcast_ref::<CoreError>(),
                        Some(CoreError::NotFound(_))
                    ),
                    "[{name}] 缺用户应 NotFound：{err:#}"
                );
            }

            // 级联清理：同名 user 的 scope_acl 行随删、他人行保留；memories 不动
            b.set_acl("team:eng", "alice", Role::Writer).await.unwrap();
            b.set_acl("team:ops", "bob", Role::Reader).await.unwrap();
            let m = b.add_memory(&nm("users 级联清理锚点")).await.unwrap();
            assert_eq!(b.delete_user_cascade("alice").await.unwrap(), 1, "[{name}]");
            let acl = b.list_acl().await.unwrap();
            assert!(
                !acl.iter().any(|r| r.user == "alice"),
                "[{name}] 同名行清理"
            );
            assert!(acl.iter().any(|r| r.user == "bob"), "[{name}] 他人行保留");
            assert!(
                b.get_user("alice").await.unwrap().is_none(),
                "[{name}] 物理删"
            );
            assert!(
                b.get_memory(&m.id).await.unwrap().is_some(),
                "[{name}] memories 软数据不动"
            );
            assert_eq!(b.count_admin_users().await.unwrap(), 1, "[{name}]");
        }
    }

    /// 最后超管锁死单语句化（R-M15-4 审查裁定）双后端等价：条件
    /// disable/delete 的 rows_affected 判定、非超管恒放行、计数含禁用行、
    /// guard 删除级联清理照走——与 sqlite 单测逐断言同口径。
    #[tokio::test]
    async fn users_lock_guard_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            use crate::backend::Role;
            // 缺行 → false（0 行；404 与锁死的区分归调用方前置 get_user）
            assert!(
                !b.disable_user_guard_last_admin("root").await.unwrap(),
                "[{name}] 缺行 disable 应 0 行"
            );
            assert!(
                !b.delete_user_cascade_guard_last_admin("root")
                    .await
                    .unwrap(),
                "[{name}] 缺行 delete 应 0 行"
            );

            b.create_user("root", "hash-root", true, None)
                .await
                .unwrap();
            b.create_user("alice", "hash-alice", false, None)
                .await
                .unwrap();
            b.set_acl("team:eng", "alice", Role::Writer).await.unwrap();
            // 唯一超管行：两动作均拒且无副作用
            assert!(
                !b.disable_user_guard_last_admin("root").await.unwrap(),
                "[{name}] 唯一超管禁用被拒"
            );
            assert!(
                b.get_user("root")
                    .await
                    .unwrap()
                    .unwrap()
                    .disabled_at
                    .is_none(),
                "[{name}] 拒绝无副作用"
            );
            assert!(
                !b.delete_user_cascade_guard_last_admin("root")
                    .await
                    .unwrap(),
                "[{name}] 唯一超管删除被拒"
            );
            assert!(b.get_user("root").await.unwrap().is_some(), "[{name}]");

            // 非超管恒放行；重复禁仍 true
            assert!(
                b.disable_user_guard_last_admin("alice").await.unwrap(),
                "[{name}] 非超管不受锁"
            );
            assert!(
                b.disable_user_guard_last_admin("alice").await.unwrap(),
                "[{name}] 重复禁仍放行"
            );

            // 第二超管在账：root 可禁、root2 可删；root 成唯一（已禁用）
            // 超管行后仍锁（计数含禁用行）
            b.create_user("root2", "hash-root2", true, None)
                .await
                .unwrap();
            assert!(
                b.disable_user_guard_last_admin("root").await.unwrap(),
                "[{name}] 第二超管在账可禁 root"
            );
            assert!(
                b.delete_user_cascade_guard_last_admin("root2")
                    .await
                    .unwrap(),
                "[{name}] root 在账可删 root2"
            );
            assert!(
                !b.disable_user_guard_last_admin("root").await.unwrap(),
                "[{name}] 唯一已禁用超管仍锁"
            );

            // guard 删除级联清理照走
            assert!(
                b.delete_user_cascade_guard_last_admin("alice")
                    .await
                    .unwrap(),
                "[{name}]"
            );
            assert!(
                !b.list_acl()
                    .await
                    .unwrap()
                    .iter()
                    .any(|r| r.user == "alice"),
                "[{name}] 同名 ACL 行级联清理"
            );
        }
    }

    // ---- M50（spec §2，v16）：user_tokens 多 token DAO 双后端等价 ----

    /// user_tokens DAO 双后端等价：issue/list（id 升序 = 签发序）/revoke
    /// （幂等、username 定域、互不踢）/reset（核弹 + label "reset"）/
    /// set_user_admin（锁死单语句条件判定）/disable 全 token 齐失效/
    /// delete 级联清令牌行；`TokenRecord` 无 hash 字段（编译期锁——
    /// 与 sqlite 单测逐断言同口径）。
    #[tokio::test]
    async fn user_tokens_dao_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // issue/list/revoke 往返 + 多 token 并存
            b.create_user("alice", "hash-created", false, None)
                .await
                .unwrap();
            assert!(
                matches!(
                    b.issue_token("ghost", "hash-x", "a", None)
                        .await
                        .unwrap_err()
                        .downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(_))
                ),
                "[{name}] 缺用户签发应 NotFound"
            );
            let id1 = b.issue_token("alice", "hash-a", "a", None).await.unwrap();
            let id2 = b.issue_token("alice", "hash-b", "b", None).await.unwrap();
            assert!(id2 > id1, "[{name}] 自增 id（升序 = 签发序）");
            let toks = b.list_tokens("alice").await.unwrap();
            assert_eq!(
                toks.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(),
                vec!["created", "a", "b"],
                "[{name}] 建号首枚 + 两枚追加，id 升序"
            );
            for hh in ["hash-created", "hash-a", "hash-b"] {
                assert_eq!(
                    b.find_user_by_token_hash(hh)
                        .await
                        .unwrap()
                        .unwrap()
                        .username,
                    "alice",
                    "[{name}] 多 token 并存认证各自命中（{hh}）"
                );
            }
            assert_eq!(b.revoke_token("alice", id1).await.unwrap(), 1, "[{name}]");
            assert!(
                b.find_user_by_token_hash("hash-a").await.unwrap().is_none(),
                "[{name}] 吊销即失效"
            );
            assert!(
                b.find_user_by_token_hash("hash-b").await.unwrap().is_some(),
                "[{name}] 另一枚照常（互不踢）"
            );
            assert_eq!(
                b.revoke_token("alice", id1).await.unwrap(),
                0,
                "[{name}] 幂等 0"
            );
            b.create_user("bob", "hash-bob", false, None).await.unwrap();
            assert_eq!(
                b.revoke_token("bob", id2).await.unwrap(),
                0,
                "[{name}] 跨用户吊销定向拒绝"
            );
            assert!(
                b.find_user_by_token_hash("hash-b").await.unwrap().is_some(),
                "[{name}]"
            );

            // reset 核弹：旧令牌全失效、新 hash 生效、单行 label "reset"
            b.reset_user_token("alice", "hash-new").await.unwrap();
            for hh in ["hash-created", "hash-b"] {
                assert!(
                    b.find_user_by_token_hash(hh).await.unwrap().is_none(),
                    "[{name}] reset 后旧 token 全失效（{hh}）"
                );
            }
            assert_eq!(
                b.find_user_by_token_hash("hash-new")
                    .await
                    .unwrap()
                    .unwrap()
                    .username,
                "alice",
                "[{name}] 新 hash 生效"
            );
            let toks = b.list_tokens("alice").await.unwrap();
            assert_eq!(toks.len(), 1, "[{name}] reset 后单行");
            assert_eq!(toks[0].label, "reset", "[{name}]");
            assert!(
                matches!(
                    b.reset_user_token("ghost", "h")
                        .await
                        .unwrap_err()
                        .downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(_))
                ),
                "[{name}] 缺用户 reset 应 NotFound"
            );
            assert!(
                b.issue_token("alice", "hash-bob", "dup", None)
                    .await
                    .is_err(),
                "[{name}] token_hash UNIQUE 拒绝重复"
            );

            // set_user_admin：唯一超管降级锁死 / 二号在账放行 / 升级恒放行
            b.create_user("root", "hash-root", true, None)
                .await
                .unwrap();
            assert!(
                !b.set_user_admin("root", false).await.unwrap(),
                "[{name}] 唯一超管降级被锁"
            );
            assert!(
                b.find_user_by_token_hash("hash-root")
                    .await
                    .unwrap()
                    .unwrap()
                    .is_admin,
                "[{name}] 拒绝即无副作用"
            );
            b.create_user("root2", "hash-root2", true, None)
                .await
                .unwrap();
            assert!(
                b.set_user_admin("root", false).await.unwrap(),
                "[{name}] 二号在账，降 root 放行"
            );
            assert!(
                !b.find_user_by_token_hash("hash-root")
                    .await
                    .unwrap()
                    .unwrap()
                    .is_admin,
                "[{name}] 降级生效（认证查询即见）"
            );
            assert!(
                b.set_user_admin("alice", true).await.unwrap(),
                "[{name}] 升级恒放行"
            );
            assert!(
                b.find_user_by_token_hash("hash-new")
                    .await
                    .unwrap()
                    .unwrap()
                    .is_admin,
                "[{name}]"
            );
            assert!(
                !b.set_user_admin("ghost", true).await.unwrap(),
                "[{name}] 缺行 0 行（false）"
            );

            // disable：该用户全部 token 齐失效（认证 JOIN 过滤）；行保留
            b.issue_token("alice", "hash-a2", "a", None).await.unwrap();
            b.set_user_disabled("alice", true).await.unwrap();
            for hh in ["hash-new", "hash-a2"] {
                assert!(
                    b.find_user_by_token_hash(hh).await.unwrap().is_none(),
                    "[{name}] 禁用即全部 token 失效（{hh}）"
                );
            }
            assert_eq!(
                b.list_tokens("alice").await.unwrap().len(),
                2,
                "[{name}] 令牌行保留（失效在认证面）"
            );

            // delete_user_cascade：user_tokens 行随删
            assert_eq!(b.delete_user_cascade("alice").await.unwrap(), 1, "[{name}]");
            assert!(
                b.list_tokens("alice").await.unwrap().is_empty(),
                "[{name}] 级联清理令牌行"
            );
            assert!(
                b.get_user("alice").await.unwrap().is_none(),
                "[{name}] 物理删"
            );
        }
    }

    /// M54（SEC-1，v17）：token TTL 双后端等价——带 TTL 签发（未到期照常 /
    /// 已过期 None = 401 语义 / 到期即失效 `>` 严格）；None 永久与建号首枚
    /// 不受影响；list 带 expires_at（Some 原样回读、None NULL）；reset 行
    /// 恒永久；create_user + TTL（spec §1 勘误：JIT 首枚同样尊重 TTL；
    /// 与 sqlite 单测逐断言同口径）。
    #[tokio::test]
    async fn user_tokens_ttl_equivalent_across_backends() {
        let rfc =
            |dt: chrono::DateTime<Utc>| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let h = harness().await;
        for (name, b) in &h.cases {
            let exp = rfc(Utc::now() + chrono::Duration::hours(1));
            b.create_user("alice", "hash-created", false, None)
                .await
                .unwrap();
            b.issue_token("alice", "hash-future", "f", Some(&exp))
                .await
                .unwrap();
            b.issue_token(
                "alice",
                "hash-past",
                "p",
                Some(&rfc(Utc::now() - chrono::Duration::seconds(1))),
            )
            .await
            .unwrap();
            b.issue_token("alice", "hash-now", "n", Some(&rfc(Utc::now())))
                .await
                .unwrap();
            b.issue_token("alice", "hash-forever", "x", None)
                .await
                .unwrap();

            assert_eq!(
                b.find_user_by_token_hash("hash-future")
                    .await
                    .unwrap()
                    .unwrap()
                    .username,
                "alice",
                "[{name}] 未到期照常认证"
            );
            assert!(
                b.find_user_by_token_hash("hash-past")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}] 已过期 = 未知 token 同语义（401）"
            );
            assert!(
                b.find_user_by_token_hash("hash-now")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}] 到期即失效（`>` 严格）"
            );
            assert!(
                b.find_user_by_token_hash("hash-forever")
                    .await
                    .unwrap()
                    .is_some(),
                "[{name}] 永久（NULL）不受影响"
            );
            assert!(
                b.find_user_by_token_hash("hash-created")
                    .await
                    .unwrap()
                    .is_some(),
                "[{name}] 建号首枚（create_user None）恒永久"
            );

            // list：expires_at 如实（Some 原样回读 / None NULL）
            let toks = b.list_tokens("alice").await.unwrap();
            assert_eq!(toks.len(), 5, "[{name}] 建号首枚 + 追加四枚");
            assert_eq!(toks[0].expires_at, None, "[{name}] 建号首枚恒 NULL");
            assert_eq!(
                toks[1].expires_at.as_deref(),
                Some(exp.as_str()),
                "[{name}] TTL 串原样回读"
            );
            assert_eq!(toks[4].expires_at, None, "[{name}] None 恒 NULL");

            // reset：换发行恒永久（零漂移）
            b.reset_user_token("alice", "hash-r").await.unwrap();
            let toks = b.list_tokens("alice").await.unwrap();
            assert_eq!(toks.len(), 1, "[{name}] reset 收口单行");
            assert_eq!(toks[0].label, "reset");
            assert_eq!(toks[0].expires_at, None, "[{name}] reset 行恒永久");
            assert!(
                b.find_user_by_token_hash("hash-r").await.unwrap().is_some(),
                "[{name}] reset 新枚可用"
            );

            // spec §1 勘误（协调器裁定 2026-11-26）：create_user 增
            // expires_at（镜像 issue_token）——JIT 建号首枚同样尊重 TTL。
            // Some：首枚带到期、未到期认证通过、过期（过去时串）→ None；
            // None：恒永久（与 sqlite 单测 user_tokens_create_user_respects_ttl
            // 逐断言同口径）
            b.create_user(
                "vera",
                "hash-jit-future",
                false,
                Some(&rfc(Utc::now() + chrono::Duration::hours(1))),
            )
            .await
            .unwrap();
            b.create_user(
                "walt",
                "hash-jit-past",
                false,
                Some(&rfc(Utc::now() - chrono::Duration::seconds(1))),
            )
            .await
            .unwrap();
            let toks = b.list_tokens("vera").await.unwrap();
            assert_eq!(toks.len(), 1, "[{name}] JIT 单枚");
            assert_eq!(toks[0].label, "created", "[{name}] 首枚 label 固定");
            assert!(
                toks[0].expires_at.is_some(),
                "[{name}] JIT + TTL 首枚应带到期"
            );
            assert!(
                b.find_user_by_token_hash("hash-jit-future")
                    .await
                    .unwrap()
                    .is_some(),
                "[{name}] JIT 未到期照常认证"
            );
            assert!(
                b.find_user_by_token_hash("hash-jit-past")
                    .await
                    .unwrap()
                    .is_none(),
                "[{name}] JIT 已过期 = 401 语义"
            );
            b.create_user("walt2", "hash-jit-forever", false, None)
                .await
                .unwrap();
            assert!(
                b.find_user_by_token_hash("hash-jit-forever")
                    .await
                    .unwrap()
                    .is_some(),
                "[{name}] create_user None 首枚恒永久（缺省零漂移）"
            );
        }
    }

    /// v15→v16 迁移无感（PG 臂，`LINGTAI_TEST_PG_DSN` 门控）：把共享测试库
    /// 手术回 v15 形态（补回 users.token_hash 可空列、DROP user_tokens、
    /// 抹掉版本账 16 行——正向链重入安全）后插 legacy 行，
    /// `PgStore::connect` 触发 v16 → 旧 token 照常认证（label="migrated"）；
    /// users.token_hash 列已删（pg_attribute 断言）；升级后签发/吊销照常；
    /// 收尾级联删 legacy 行不污染后续用例。
    #[tokio::test]
    async fn user_tokens_migration_v15_to_v16_pg() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，user_tokens v16 迁移 PG 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        // 手术连接（不取 M20 守卫——只做 DDL 手术；与正式 connect 串行于
        // PG_GUARD 之下，无并发面）
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&dsn)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
        // ① 回 v15 结构：user_tokens 可不存在（首次跑）/ 在场（重跑），
        // 版本账抹 16 后由正向链重放
        sqlx::query("DROP TABLE IF EXISTS user_tokens")
            .execute(&pool)
            .await
            .expect("drop user_tokens for v15 shape");
        let has_token_hash: Option<String> = sqlx::query(
            "SELECT attname FROM pg_attribute \
             WHERE attrelid = 'users'::regclass AND attname = 'token_hash' \
               AND attnum > 0 AND NOT attisdropped",
        )
        .fetch_optional(&pool)
        .await
        .expect("check users.token_hash presence")
        .map(|r| r.try_get(0))
        .transpose()
        .expect("check users.token_hash presence");
        if has_token_hash.is_none() {
            sqlx::query("ALTER TABLE users ADD COLUMN token_hash TEXT")
                .execute(&pool)
                .await
                .expect("re-add users.token_hash for v15 shape");
        }
        sqlx::query("DELETE FROM schema_migrations WHERE version >= 16")
            .execute(&pool)
            .await
            .expect("roll back schema_migrations to v15");
        // ② v15 形态数据：单 token_hash 列的一行（重跑先清残留）
        sqlx::query("DELETE FROM users WHERE username = 'legacy'")
            .execute(&pool)
            .await
            .expect("clean legacy row from previous run");
        sqlx::query(
            "INSERT INTO users (username, token_hash, is_admin, created_at, disabled_at)
             VALUES ('legacy', 'hash-legacy', false, '2026-01-01T00:00:00Z', NULL)",
        )
        .execute(&pool)
        .await
        .expect("insert v15-shape legacy user");
        pool.close().await;

        // ③ connect 触发 v16（版本账 15 → 正向链推进 16：DDL + 搬运 + 去列）
        let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("connect 应推进 v16 迁移");
        let u = store
            .find_user_by_token_hash("hash-legacy")
            .await
            .unwrap()
            .expect("旧 token 迁移后照常认证（无感）");
        assert_eq!(u.username, "legacy");
        assert!(!u.is_admin);
        let toks = store.list_tokens("legacy").await.unwrap();
        assert_eq!(toks.len(), 1, "单列搬为首行");
        assert_eq!(toks[0].label, "migrated", "迁移行 label 固定形态");
        // users.token_hash 列已删（pg_attribute 断言——PRAGMA table_info 的
        // PG 对应面）
        let gone: Option<String> = sqlx::query(
            "SELECT attname FROM pg_attribute \
             WHERE attrelid = 'users'::regclass AND attname = 'token_hash' \
               AND attnum > 0 AND NOT attisdropped",
        )
        .fetch_optional(&store.pool)
        .await
        .expect("check users.token_hash dropped")
        .map(|r| r.try_get(0))
        .transpose()
        .expect("check users.token_hash dropped");
        assert!(gone.is_none(), "users 已无 token_hash 列");
        // 升级后签发/吊销照常
        let id = store
            .issue_token("legacy", "hash-new", "a", None)
            .await
            .unwrap();
        assert_eq!(store.revoke_token("legacy", id).await.unwrap(), 1);
        assert!(
            store
                .find_user_by_token_hash("hash-legacy")
                .await
                .unwrap()
                .is_some()
        );
        // 收尾：清 legacy 行（令牌行级联同删），不污染后续用例
        assert_eq!(
            store.delete_user_cascade("legacy").await.unwrap(),
            1,
            "收尾清理 legacy"
        );
    }

    /// v16→v17 迁移无感（PG 臂，`LINGTAI_TEST_PG_DSN` 门控）：手术回 v16
    /// 形态（DROP expires_at 列、抹掉版本账 17 行——链后专段重入安全）+
    /// legacy 令牌行 → `PgStore::connect` 触发 v17 → 旧 token 照常认证、
    /// 存量行 expires_at 恒 NULL（永久）；升级后带 TTL 签发/过期过滤照常；
    /// 收尾级联删 legacy 行不污染后续用例。
    #[tokio::test]
    async fn user_tokens_migration_v16_to_v17_pg() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，user_tokens v17 迁移 PG 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        // 手术连接（不取 M20 守卫——只做 DDL 手术；与正式 connect 串行于
        // PG_GUARD 之下，无并发面）
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&dsn)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
        // ① 回 v16 结构：expires_at 可在场/缺席（首跑/重跑），版本账抹 17
        // 后由链后专段重放；user_tokens 表本身由前置测试形态保证在场
        //（harness/迁移用例共用同一测试库）
        sqlx::query("ALTER TABLE user_tokens DROP COLUMN IF EXISTS expires_at")
            .execute(&pool)
            .await
            .expect("drop expires_at for v16 shape");
        sqlx::query("DELETE FROM schema_migrations WHERE version >= 17")
            .execute(&pool)
            .await
            .expect("roll back schema_migrations to v16");
        // ② v16 形态数据：无 expires_at 列的令牌行（重跑先清残留）
        sqlx::query("DELETE FROM users WHERE username = 'legacy'")
            .execute(&pool)
            .await
            .expect("clean legacy row from previous run");
        sqlx::query(
            "INSERT INTO users (username, is_admin, created_at, disabled_at)
             VALUES ('legacy', false, '2026-01-01T00:00:00Z', NULL)",
        )
        .execute(&pool)
        .await
        .expect("insert legacy user");
        sqlx::query(
            "INSERT INTO user_tokens (username, token_hash, label, created_at)
             VALUES ('legacy', 'hash-legacy', 'migrated', '2026-01-01T00:00:00Z')",
        )
        .execute(&pool)
        .await
        .expect("insert v16-shape legacy token");
        pool.close().await;

        // ③ connect 触发 v17（版本账 16 → 链后专段推进 17：补列 + 记账）
        let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("connect 应推进 v17 迁移");
        let u = store
            .find_user_by_token_hash("hash-legacy")
            .await
            .unwrap()
            .expect("旧 token 迁移后照常认证（无感）");
        assert_eq!(u.username, "legacy");
        let toks = store.list_tokens("legacy").await.unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "migrated");
        assert_eq!(
            toks[0].expires_at, None,
            "存量行 expires_at 恒 NULL（永久）"
        );
        // 升级后带 TTL 签发/过期过滤照常
        let exp = (Utc::now() + chrono::Duration::hours(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let past = (Utc::now() - chrono::Duration::seconds(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        store
            .issue_token("legacy", "hash-ttl", "t", Some(&exp))
            .await
            .unwrap();
        store
            .issue_token("legacy", "hash-dead", "d", Some(&past))
            .await
            .unwrap();
        assert!(
            store
                .find_user_by_token_hash("hash-ttl")
                .await
                .unwrap()
                .is_some(),
            "升级后 TTL 签发照常（未到期）"
        );
        assert!(
            store
                .find_user_by_token_hash("hash-dead")
                .await
                .unwrap()
                .is_none(),
            "升级后过期过滤照常"
        );
        // 收尾：清 legacy 行（令牌行级联同删）
        assert_eq!(
            store.delete_user_cascade("legacy").await.unwrap(),
            1,
            "收尾清理 legacy"
        );
    }

    // ---- M21（spec §12.17）：memory_edges 三法双后端等价（迁移 v11 +
    // 递归 CTE；canonical 纯函数表测在 backend.rs） ----

    /// M21 测试夹具：scope 参数化的记忆夹具（nm 的 scope 变体——边两端
    /// scope 校验用例需要跨 scope 对照）。
    fn nm_scope(body: &str, scope: &str) -> NewMemory {
        NewMemory {
            scope: scope.into(),
            ..nm(body)
        }
    }

    /// M21 测试夹具：单条新边（reason 缺省规则降级口径 `rule:knn`）。
    fn new_edge(dst: &str, weight: f64) -> NewEdge {
        NewEdge {
            dst_id: dst.to_string(),
            weight,
            reason: "rule:knn".to_string(),
        }
    }

    /// ② replace_edges 写入 + edges_for(hops=1) 双向命中：canonical 存储
    /// 序（小者 src，与写入方向无关——从任一侧写都归一为同一行）；
    /// 查 src 侧或 dst 侧种子都命中同一条边（无向对称）；weight/reason
    /// 负载保真；created_at 贴 now；`(src_id, dst_id)` 升序确定性。
    #[tokio::test]
    async fn edges_roundtrip_canonical_and_bidirectional() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let a = b.add_memory(&nm("边锚甲")).await.unwrap();
            let c = b.add_memory(&nm("边锚乙")).await.unwrap();
            // 从（字典序）大侧写：canonical 归一后 src = 小者
            let (lo, hi) = if a.id < c.id {
                (&a.id, &c.id)
            } else {
                (&c.id, &a.id)
            };
            b.replace_edges(hi, &[new_edge(lo, 0.7)]).await.unwrap();
            let from_hi = b.edges_for(std::slice::from_ref(hi), 1).await.unwrap();
            assert_eq!(from_hi.len(), 1, "[{name}] 写侧 1 跳命中");
            assert_eq!(
                (from_hi[0].src_id.as_str(), from_hi[0].dst_id.as_str()),
                (lo.as_str(), hi.as_str()),
                "[{name}] canonical 序：小者为 src（与写入方向无关）"
            );
            // 反向种子（dst 侧）命中同一条边（无向对称）
            let from_lo = b.edges_for(std::slice::from_ref(lo), 1).await.unwrap();
            assert_eq!(from_lo, from_hi, "[{name}] 双向命中同一条边");
            // 负载保真
            assert_eq!(from_hi[0].weight, 0.7, "[{name}] weight 保真");
            assert_eq!(from_hi[0].reason, "rule:knn", "[{name}] reason 保真");
            let delta = (Utc::now() - from_hi[0].created_at).num_seconds().abs();
            assert!(delta < 86_400, "[{name}] created_at 贴 now（得 {delta}s）");
            // 反方向重写同一对：canonical 主键下不产第二行（防双向重复）
            b.replace_edges(lo, &[new_edge(hi, 0.8)]).await.unwrap();
            let both = b.edges_for(&[lo.clone(), hi.clone()], 1).await.unwrap();
            assert_eq!(both.len(), 1, "[{name}] 双向写不重复（canonical 主键）");
            assert_eq!(both[0].weight, 0.8, "[{name}] 重写覆盖 weight");
            // 空种子集 → 空集（不触库）
            assert!(b.edges_for(&[], 1).await.unwrap().is_empty(), "[{name}]");
        }
    }

    /// ③ replace_edges 幂等全换：同 src 二次写全换不留旧——含 canonical
    /// 序下旧行 src 落在对方列的形态（按端点删，非按 src 列删）；空批
    /// = 清空触达边。
    #[tokio::test]
    async fn edges_replace_full_swap_idempotent() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut ms = Vec::new();
            for i in 0..3 {
                ms.push(b.add_memory(&nm(&format!("全换锚{i}"))).await.unwrap());
            }
            let ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            let (lo, mid, hi) = (sorted[0], sorted[1], sorted[2]);
            // 从大侧写两条：两行 canonical src 都不是写侧端点（落在 lo/mid 列）
            b.replace_edges(hi, &[new_edge(lo, 0.5), new_edge(mid, 0.6)])
                .await
                .unwrap();
            assert_eq!(b.edges_for(&[hi.to_string()], 1).await.unwrap().len(), 2);
            // 全换：二次只写一条 → 另一条不留旧（端点删语义的锚定面）
            b.replace_edges(hi, &[new_edge(lo, 0.9)]).await.unwrap();
            let after = b.edges_for(&[hi.to_string()], 1).await.unwrap();
            assert_eq!(after.len(), 1, "[{name}] 全换不留旧（含 src 在对方列的行）");
            assert_eq!(after[0].src_id, lo, "[{name}] 幸存边端点正确");
            assert_eq!(after[0].dst_id, hi);
            assert_eq!(after[0].weight, 0.9, "[{name}] 新值生效");
            // 幂等：同参重跑结果一致（端点/weight/reason 逐字段；created_at
            // 是本次写入时刻，重写换新值——幂等指数据面结果一致）
            b.replace_edges(hi, &[new_edge(lo, 0.9)]).await.unwrap();
            let rerun = b.edges_for(&[hi.to_string()], 1).await.unwrap();
            assert_eq!(rerun.len(), 1, "[{name}] 重跑不增殖");
            assert_eq!(
                (
                    rerun[0].src_id.as_str(),
                    rerun[0].dst_id.as_str(),
                    rerun[0].weight,
                    rerun[0].reason.as_str()
                ),
                (
                    after[0].src_id.as_str(),
                    after[0].dst_id.as_str(),
                    after[0].weight,
                    after[0].reason.as_str()
                ),
                "[{name}] 重跑同结果（created_at 除外）"
            );
            // 空批 = 清空触达边（全换的空集形态）
            b.replace_edges(hi, &[]).await.unwrap();
            assert!(
                b.edges_for(&[lo.to_string(), hi.to_string()], 2)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空批清空触达边"
            );
        }
    }

    /// ④ 递归 CTE：hop=2 跨两跳取到、第三跳钳制排除；环（A-B-C-A 三角）
    /// 不死循环且去重边集正确；hop=1 与 hop=2 边界对照。
    #[tokio::test]
    async fn edges_for_two_hops_and_cycle_terminate() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 链 m1-m2-m3-m4：m1 的 1 跳 = (m1,m2)，2 跳 = +(m2,m3)，
            // (m3,m4) 三跳外被钳制排除。构造注意：replace_edges 是**触达端
            // 全换**（同 src 幂等全换的语义面），后写节点须带回边（无向
            // 语义——链经累积邻域形态逐节生长，link pass 重扫同构）
            let mut chain = Vec::new();
            for i in 0..4 {
                chain.push(b.add_memory(&nm(&format!("链锚{i}"))).await.unwrap());
            }
            let mut cids: Vec<&str> = chain.iter().map(|m| m.id.as_str()).collect();
            cids.sort_unstable();
            b.replace_edges(cids[0], &[new_edge(cids[1], 0.5)])
                .await
                .unwrap();
            b.replace_edges(cids[1], &[new_edge(cids[0], 0.5), new_edge(cids[2], 0.5)])
                .await
                .unwrap();
            b.replace_edges(cids[2], &[new_edge(cids[1], 0.5), new_edge(cids[3], 0.5)])
                .await
                .unwrap();
            let one = b.edges_for(&[cids[0].to_string()], 1).await.unwrap();
            assert_eq!(one.len(), 1, "[{name}] 1 跳只含种子边");
            assert_eq!(
                (one[0].src_id.as_str(), one[0].dst_id.as_str()),
                (cids[0], cids[1])
            );
            let two = b.edges_for(&[cids[0].to_string()], 2).await.unwrap();
            assert_eq!(two.len(), 2, "[{name}] 2 跳跨两跳取到 (m2,m3)");
            assert!(
                two.iter()
                    .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (cids[1], cids[2])),
                "[{name}] 2 跳含跨跳边"
            );
            assert!(
                !two.iter()
                    .any(|e| e.src_id == cids[3] || e.dst_id == cids[3]),
                "[{name}] 三跳外边被 2 跳钳制排除"
            );
            // 确定性排序（两后端同形）：(src_id, dst_id) 升序
            let mut ordered = two.clone();
            ordered.sort_by(|x, y| {
                (x.src_id.as_str(), x.dst_id.as_str()).cmp(&(y.src_id.as_str(), y.dst_id.as_str()))
            });
            assert_eq!(two, ordered, "[{name}] 返回已按 (src,dst) 升序");

            // 环 t1-t2-t3-t1（三角）：hops=2 终止（用例完成即不死循环的
            // 机器级证明）+ 去重边集恰三条（累积邻域构造，同上注记）
            let mut tri = Vec::new();
            for i in 0..3 {
                tri.push(b.add_memory(&nm(&format!("环锚{i}"))).await.unwrap());
            }
            let mut tids: Vec<&str> = tri.iter().map(|m| m.id.as_str()).collect();
            tids.sort_unstable();
            b.replace_edges(tids[0], &[new_edge(tids[1], 0.5), new_edge(tids[2], 0.5)])
                .await
                .unwrap();
            b.replace_edges(tids[1], &[new_edge(tids[0], 0.5), new_edge(tids[2], 0.5)])
                .await
                .unwrap();
            let cyc = b.edges_for(&[tids[0].to_string()], 2).await.unwrap();
            assert_eq!(cyc.len(), 3, "[{name}] 环不死循环且去重边集恰三条");
            let hop1 = b.edges_for(&[tids[0].to_string()], 1).await.unwrap();
            assert_eq!(hop1.len(), 2, "[{name}] 1 跳只含直接触达的两条");
        }
    }

    /// ④b（T1 评审 Important-1）：**种子为字典序大端**的 hop=2——
    /// canonical 存储序下种子边不保证种子端落在 a 列，递归扩展必须两侧
    /// 端点都走；只从 b 列端扩展会在「种子=大端」时漏掉真正的 1 跳邻居
    /// 挂边（链 hi-mid-lo 种子 {hi}：缺陷态只回直接边，漏 (mid,lo)）。
    /// 与 ④ 互补：④ 恒从小端播种（恰好掩盖本缺陷），本用例锁大端。
    #[tokio::test]
    async fn edges_for_two_hops_from_large_end_seed() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut ms = Vec::new();
            for i in 0..3 {
                ms.push(b.add_memory(&nm(&format!("大端链锚{i}"))).await.unwrap());
            }
            let mut ids: Vec<&str> = ms.iter().map(|m| m.id.as_str()).collect();
            ids.sort_unstable();
            let (lo, mid, hi) = (ids[0], ids[1], ids[2]);
            // 链 hi-mid-lo（单次全换构造，无共享端点后续覆盖）
            b.replace_edges(mid, &[new_edge(lo, 0.5), new_edge(hi, 0.5)])
                .await
                .unwrap();
            // 种子 = 大端 hi：1 跳只直接边；2 跳必须经 mid 取到 (mid,lo)
            let one = b.edges_for(&[hi.to_string()], 1).await.unwrap();
            assert_eq!(one.len(), 1, "[{name}] 大端种子 1 跳只直接边");
            assert_eq!((one[0].src_id.as_str(), one[0].dst_id.as_str()), (mid, hi));
            let two = b.edges_for(&[hi.to_string()], 2).await.unwrap();
            assert_eq!(two.len(), 2, "[{name}] 大端种子 2 跳完整（含对侧端展开）");
            assert!(
                two.iter()
                    .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (lo, mid)),
                "[{name}] 种子为大端时 2 跳边 (mid,lo) 不得漏（两侧端点扩展）"
            );
        }
    }

    /// ④c（T1 评审 Important-1 的环面）：大端种子 × 三角环——种子是环内
    /// 字典序最大节点时 hops=2 仍须收齐三条（缺陷态 1 跳邻居侧的两条边
    /// 全漏，只剩直接触达两条中的一条路径）。
    #[tokio::test]
    async fn edges_for_cycle_from_large_end_seed() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut tri = Vec::new();
            for i in 0..3 {
                tri.push(b.add_memory(&nm(&format!("大端环锚{i}"))).await.unwrap());
            }
            let mut tids: Vec<&str> = tri.iter().map(|m| m.id.as_str()).collect();
            tids.sort_unstable();
            let (lo, mid, hi) = (tids[0], tids[1], tids[2]);
            // 三角：单次全换构造（hi 的邻集 = {lo, mid}，一次写全）
            b.replace_edges(hi, &[new_edge(lo, 0.5), new_edge(mid, 0.5)])
                .await
                .unwrap();
            b.replace_edges(lo, &[new_edge(hi, 0.5), new_edge(mid, 0.5)])
                .await
                .unwrap();
            // 种子 = 大端 hi：1 跳 = 直接触达两条；2 跳 = 补 (lo,mid) 恰三条
            let one = b.edges_for(&[hi.to_string()], 1).await.unwrap();
            assert_eq!(one.len(), 2, "[{name}] 大端种子 1 跳两条直接边");
            let two = b.edges_for(&[hi.to_string()], 2).await.unwrap();
            assert_eq!(two.len(), 3, "[{name}] 大端种子 2 跳环补全（对侧端展开）");
            assert!(
                two.iter()
                    .any(|e| (e.src_id.as_str(), e.dst_id.as_str()) == (lo, mid)),
                "[{name}] 对边 (lo,mid) 不得漏"
            );
        }
    }

    /// ⑤ hops 域：0 / 3 / 99 明确报错（文案含 1..=2 域与实际值）；1/2
    /// 合法（合法路径由 ②③④ 覆盖）。
    #[tokio::test]
    async fn edges_for_rejects_hops_out_of_range() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let a = b.add_memory(&nm("hops 域锚")).await.unwrap();
            for bad in [0u32, 3, 99] {
                let err = match b.edges_for(std::slice::from_ref(&a.id), bad).await {
                    Ok(v) => panic!("[{name}] hops={bad} 必须报错（得 {v:?}）"),
                    Err(e) => e,
                };
                let msg = format!("{err:#}");
                assert!(msg.contains("1..=2"), "[{name}] hops={bad} 文案含域：{msg}");
                assert!(
                    msg.contains(&bad.to_string()),
                    "[{name}] 文案含实际值：{msg}"
                );
            }
        }
    }

    /// ⑥ 跨 scope 拒绝（R-M21-5 租户口径）：两端 scope 不一致 → 整体
    /// 拒绝零写入，**文案含两端 scope 值**；悬空端点（记忆不在场）拒绝；
    /// weight 越界（0 / >1）拒绝且文案含 (0,1] 统一口径——校验先于写入，
    /// 任一不过整批回滚（合法第一条 + 非法第二条混合批也不落第一条）。
    #[tokio::test]
    async fn edges_reject_cross_scope_and_bad_weight() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mine = b.add_memory(&nm("同域锚甲")).await.unwrap();
            let mine2 = b.add_memory(&nm("同域锚乙")).await.unwrap();
            let other = b.add_memory(&nm_scope("跨域锚", "team:eng")).await.unwrap();
            // 跨 scope：文案含两端 scope
            let err = b
                .replace_edges(&mine.id, &[new_edge(&other.id, 0.5)])
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("personal:hjx"),
                "[{name}] 文案含 src scope：{msg}"
            );
            assert!(msg.contains("team:eng"), "[{name}] 文案含 dst scope：{msg}");
            assert!(msg.contains("跨 scope"), "[{name}] 拒绝语义明确：{msg}");
            assert!(
                b.edges_for(&[mine.id.clone(), other.id.clone()], 2)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 拒绝后零写入"
            );
            // 悬空端点：dst 不在场
            let err = b
                .replace_edges(&mine.id, &[new_edge("01NOPE", 0.5)])
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("不存在"),
                "[{name}] 悬空 dst 拒绝"
            );
            // weight 越界：0 与 >1（统一文案含 (0,1]）
            for bad in [0.0f64, 1.5] {
                let err = b
                    .replace_edges(&mine.id, &[new_edge(&mine2.id, bad)])
                    .await
                    .unwrap_err();
                let msg = format!("{err:#}");
                assert!(
                    msg.contains("(0,1]"),
                    "[{name}] weight={bad} 文案含口径：{msg}"
                );
            }
            assert!(
                b.edges_for(std::slice::from_ref(&mine.id), 1)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 全部拒绝后仍零写入"
            );
            // 混合批 fail-fast：第一条合法 + 第二条跨域 → 整批拒绝（无半写）
            let err = b
                .replace_edges(
                    &mine.id,
                    &[new_edge(&mine2.id, 0.5), new_edge(&other.id, 0.5)],
                )
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("跨 scope"),
                "[{name}] 混合批整拒"
            );
            assert!(
                b.edges_for(&[mine.id.clone(), mine2.id.clone()], 1)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 混合批不留半写（单事务原子）"
            );
        }
    }

    // ---- M46（spec 2026-11-24 实体图谱）：四法双后端等价（迁移 v14；
    // normalize/ensure 纯函数表测在 backend.rs） ----

    /// M46 ② 实体 UPSERT 幂等 + 规范化合并：同 scope 同名（任意大小写
    /// 形态）→ 同一 id、单行（`entities` 行数经全量读锚定）；type NULL
    /// 填充单调（既有 NULL 采纳新值、已有值不覆盖）；created_at 首插定
    /// 贴 now；跨 scope 同名 = 不同实体行（M18）；`entities_for` 两形态
    /// （None 全量 / Some(names) 归一命中）+ scope 过滤 + `(name, id)`
    /// 升序 + 空名集空集；空入参拒绝（空名/空白 scope）。
    #[tokio::test]
    async fn entities_upsert_idempotent_and_normalized() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 幂等 + 大小写折叠：三种大小写形态 → 同一实体
            let id1 = b
                .upsert_entity("PostgreSQL", "personal:hjx", Some("technology"))
                .await
                .unwrap();
            let id2 = b
                .upsert_entity("postgresql", "personal:hjx", None)
                .await
                .unwrap();
            let id3 = b
                .upsert_entity("POSTGRESQL", "personal:hjx", Some("db"))
                .await
                .unwrap();
            assert_eq!(id1, id2, "[{name}] 规范化名幂等：同 scope 同名同 id");
            assert_eq!(id1, id3, "[{name}] 大小写折叠合并为同一实体");
            // 跨 scope 同名：不同实体行（M18）
            let other = b
                .upsert_entity("PostgreSQL", "team:eng", None)
                .await
                .unwrap();
            assert_ne!(id1, other, "[{name}] 跨 scope 同名是不同实体行");
            // 全量读：单行、存归一形态、type 首值保持
            let all = b.entities_for("personal:hjx", None).await.unwrap();
            assert_eq!(all.len(), 1, "[{name}] 幂等后单行");
            assert_eq!(all[0].id, id1);
            assert_eq!(all[0].name, "postgresql", "[{name}] 存储即归一形态");
            assert_eq!(
                all[0].type_.as_deref(),
                Some("technology"),
                "[{name}] type 首值保持（再次 upsert 不覆盖）"
            );
            assert_eq!(all[0].scope, "personal:hjx");
            // created_at 贴 now（首插时刻，幂等重放不刷新）
            let delta = (Utc::now() - all[0].created_at).num_seconds().abs();
            assert!(delta < 86_400, "[{name}] created_at 贴 now（得 {delta}s）");
            // NULL 填充：先无 type，后补采纳
            let z = b.upsert_entity("Zed", "personal:hjx", None).await.unwrap();
            b.upsert_entity("ZED", "personal:hjx", Some("editor"))
                .await
                .unwrap();
            let got = b
                .entities_for("personal:hjx", Some(&["zed".to_string()]))
                .await
                .unwrap();
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].id, z);
            assert_eq!(
                got[0].type_.as_deref(),
                Some("editor"),
                "[{name}] NULL type 填充采纳新值"
            );
            // 既有值不覆盖：PostgreSQL 三次 upsert 后仍是 technology
            let pg = b
                .entities_for("personal:hjx", Some(&["PostgreSQL".to_string()]))
                .await
                .unwrap();
            assert_eq!(pg.len(), 1, "[{name}] 查询入参名归一后命中");
            assert_eq!(pg[0].type_.as_deref(), Some("technology"));
            // Some(names) 多名命中 + (name, id) 升序（ASCII 名两后端同序）
            let two = b
                .entities_for(
                    "personal:hjx",
                    Some(&["POSTGRESQL".to_string(), "zed".to_string()]),
                )
                .await
                .unwrap();
            assert_eq!(two.len(), 2, "[{name}] 入参名归一后命中");
            assert_eq!(two[0].name, "postgresql", "[{name}] (name, id) 升序");
            assert_eq!(two[1].name, "zed");
            // 未命中空集；空名集空集（不触库）
            assert!(
                b.entities_for("personal:hjx", Some(&["nope".to_string()]))
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 未命中空集"
            );
            assert!(
                b.entities_for("personal:hjx", Some(&[]))
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空名集空集"
            );
            // scope 过滤：他 scope 实体不可见
            let team = b.entities_for("team:eng", None).await.unwrap();
            assert_eq!(team.len(), 1, "[{name}] scope 过滤：只见本 scope 实体");
            assert_eq!(team[0].id, other);
            // 空入参拒绝：空名/纯空白名（归一不动空白）与空白 scope
            for bad_name in ["", "  "] {
                let err = b
                    .upsert_entity(bad_name, "personal:hjx", None)
                    .await
                    .unwrap_err();
                assert!(
                    format!("{err:#}").contains("entity name"),
                    "[{name}] 空名拒绝：{err:#}"
                );
            }
            let err = b.upsert_entity("x", "  ", None).await.unwrap_err();
            assert!(
                format!("{err:#}").contains("scope"),
                "[{name}] 空 scope 拒绝：{err:#}"
            );
        }
    }

    /// M93 T6（M89-F4 跟进）：`entities_by_ids` 双后端等价——精取命中集与
    /// `entities_for` 全量读按 id 对齐**逐字段相等**（Entity 整体
    /// PartialEq 锚 id/name/scope/type_/created_at）；恰返命中者、id 升序
    /// 确定性；含不存在 id → 只返存在者；空 ids → 空集（不触库）；他
    /// scope 实体不可见（M18 scope 过滤下推）。
    #[tokio::test]
    async fn entities_by_ids_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let e1 = b
                .upsert_entity("甲", "personal:u1", Some("person"))
                .await
                .unwrap();
            let e2 = b.upsert_entity("乙", "personal:u1", None).await.unwrap();
            let e3 = b
                .upsert_entity("丙", "personal:u1", Some("technology"))
                .await
                .unwrap();
            // M18：他 scope 同名是不同行——不可经本 scope by ids 外泄
            let other = b.upsert_entity("甲", "team:t", None).await.unwrap();
            assert_ne!(e1, other, "[{name}] 跨 scope 同名不同行");

            // 精取 [e1, e3]：恰 2 条（不含 e2），与全量读逐字段相等
            let got = b
                .entities_by_ids("personal:u1", &[e1.as_str(), e3.as_str()])
                .await
                .unwrap();
            assert_eq!(got.len(), 2, "[{name}] 恰 2 条");
            let mut expect: Vec<Entity> = b.entities_for("personal:u1", None).await.unwrap();
            expect.retain(|e| e.id == e1 || e.id == e3);
            expect.sort_by(|a, c| a.id.cmp(&c.id));
            assert_eq!(
                got, expect,
                "[{name}] 字段逐项相等（id/name/scope/type_/created_at）"
            );
            // id 集等价 + 升序确定性（IN 返回序不可依赖，双后端同形下推）
            let mut want = vec![e1.clone(), e3.clone()];
            want.sort_unstable();
            assert_eq!(
                got.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
                want,
                "[{name}] id 集等价 + 升序"
            );

            // 含不存在 id → 只返存在者（缺席静默，fail-closed 由调用方处理）
            let partial = b
                .entities_by_ids("personal:u1", &[e2.as_str(), "01nope0nope0nope0nope0nope0"])
                .await
                .unwrap();
            assert_eq!(partial.len(), 1, "[{name}] 不存在 id 静默缺席");
            assert_eq!(partial[0].id, e2);
            assert_eq!(partial[0].type_.as_deref(), None, "[{name}] NULL type 保形");

            // 空 ids → 空集（不触库）；他 scope id → scope 过滤不外泄（M18）
            assert!(
                b.entities_by_ids("personal:u1", &[])
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空 ids 空集"
            );
            assert!(
                b.entities_by_ids("personal:u1", &[other.as_str()])
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 他 scope 实体不可见（M18）"
            );
        }
    }

    /// M46 ③ 关系写入幂等 + 有向不折叠 + 邻接遍历：同 (src, dst,
    /// predicate, source_memory_id) 重复不重建；同对不同谓词、同谓同对
    /// 不同溯源均为不同行（四元主键）；反向 (dst → src) 是不同事实（无
    /// canonical 折叠）；邻接发现无向（种子居宾语位命中入边）、返回行
    /// 保持有向；hops 1..=2 钳制；scope 过滤（walk 不借道他 scope）；
    /// 主键全列升序确定性。
    #[tokio::test]
    async fn relations_directed_idempotent_and_walk() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 链 alice —负责→ billing —迁移到→ cloud —依赖→ database（溯源 m1）
            let m1 = b.add_memory(&nm("三元组源甲")).await.unwrap();
            let a = b
                .upsert_entity("Alice", "personal:hjx", None)
                .await
                .unwrap();
            let bi = b
                .upsert_entity("Billing", "personal:hjx", None)
                .await
                .unwrap();
            let c = b
                .upsert_entity("Cloud", "personal:hjx", None)
                .await
                .unwrap();
            let d = b
                .upsert_entity("Database", "personal:hjx", None)
                .await
                .unwrap();
            b.insert_relation(&a, &bi, "负责", &m1.id, "personal:hjx")
                .await
                .unwrap();
            b.insert_relation(&bi, &c, "迁移到", &m1.id, "personal:hjx")
                .await
                .unwrap();
            b.insert_relation(&c, &d, "依赖", &m1.id, "personal:hjx")
                .await
                .unwrap();
            // 幂等：同四元重复 → 不重建
            b.insert_relation(&a, &bi, "负责", &m1.id, "personal:hjx")
                .await
                .unwrap();
            let one = b
                .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 1)
                .await
                .unwrap();
            assert_eq!(one.len(), 1, "[{name}] 同源同谓同对幂等（不重复建边）");
            assert_eq!(one[0].predicate, "负责");
            assert_eq!(one[0].source_memory_id, m1.id);
            assert_eq!(one[0].scope, "personal:hjx");
            // 同对不同谓词共存（四元主键含 predicate）
            b.insert_relation(&a, &bi, "维护", &m1.id, "personal:hjx")
                .await
                .unwrap();
            let one2 = b
                .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 1)
                .await
                .unwrap();
            assert_eq!(one2.len(), 2, "[{name}] 同对不同 predicate 共存");
            // hops=2：A 出发 = 直接 2 条 + 跨跳 (billing→cloud)；(cloud→
            // database) 三跳外被钳制排除
            let two = b
                .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 2)
                .await
                .unwrap();
            assert_eq!(two.len(), 3, "[{name}] 2 跳 = 直接 2 + 跨跳 1");
            assert!(
                two.iter()
                    .any(|r| r.src_id == bi && r.dst_id == c && r.predicate == "迁移到"),
                "[{name}] 2 跳跨两跳取到 (billing→cloud)"
            );
            assert!(
                !two.iter().any(|r| r.src_id == c && r.dst_id == d),
                "[{name}] 三跳外边被 2 跳钳制排除"
            );
            // 有向不折叠 + 邻接发现无向：写 (database→alice 被管理于)，
            // 种子 database 的 1 跳 = 出边 1 + 入边 (cloud→database) 1
            let m2 = b.add_memory(&nm("三元组源乙")).await.unwrap();
            b.insert_relation(&d, &a, "被管理于", &m2.id, "personal:hjx")
                .await
                .unwrap();
            let from_d = b
                .relations_from_entities("personal:hjx", std::slice::from_ref(&d), 1)
                .await
                .unwrap();
            assert_eq!(from_d.len(), 2, "[{name}] 邻接发现含入边（种子居宾语位）");
            assert!(
                from_d
                    .iter()
                    .any(|r| r.src_id == d && r.dst_id == a && r.predicate == "被管理于"),
                "[{name}] 出边行方向保持"
            );
            assert!(
                from_d.iter().any(|r| r.src_id == c && r.dst_id == d),
                "[{name}] 入边行方向保持（不折叠为反向）"
            );
            // 同谓同对不同溯源共存（溯源是主键一维）
            let m3 = b.add_memory(&nm("三元组源丙")).await.unwrap();
            b.insert_relation(&a, &bi, "负责", &m3.id, "personal:hjx")
                .await
                .unwrap();
            let one3 = b
                .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 1)
                .await
                .unwrap();
            // a 的 1 跳 = 出边三形态（负责/m1、维护/m1、负责/m3）+ 入边
            // （database→a 被管理于/m2——种子居宾语位同样命中）
            assert_eq!(
                one3.len(),
                4,
                "[{name}] 同谓同对不同溯源共存（出边 3 + 入边 1）"
            );
            assert!(
                one3.iter()
                    .any(|r| r.predicate == "负责" && r.source_memory_id == m3.id),
                "[{name}] 新溯源行在场"
            );
            // 确定性排序：主键全列 (src, dst, predicate, source) 升序
            //（「维护」<「负责」UTF-8 字节序——两后端 COLLATE "C" / BINARY
            // 同判；同谓词按溯源 id 升序）
            let mut sorted = one3.clone();
            sorted.sort_by(|x, y| {
                (&x.src_id, &x.dst_id, &x.predicate, &x.source_memory_id).cmp(&(
                    &y.src_id,
                    &y.dst_id,
                    &y.predicate,
                    &y.source_memory_id,
                ))
            });
            assert_eq!(one3, sorted, "[{name}] 返回已按主键全列升序");
            // scope 过滤：他 scope 关系不可见，walk 亦不借道他 scope 实体
            let m4 = b
                .add_memory(&nm_scope("他域三元组源", "team:eng"))
                .await
                .unwrap();
            let ta = b.upsert_entity("Alice", "team:eng", None).await.unwrap();
            let tb = b.upsert_entity("Billing", "team:eng", None).await.unwrap();
            b.insert_relation(&ta, &tb, "负责", &m4.id, "team:eng")
                .await
                .unwrap();
            let team = b
                .relations_from_entities("team:eng", std::slice::from_ref(&ta), 2)
                .await
                .unwrap();
            assert_eq!(team.len(), 1, "[{name}] 他 scope 只见自己域的关系");
            assert_eq!(team[0].source_memory_id, m4.id);
            let mine = b
                .relations_from_entities("personal:hjx", std::slice::from_ref(&a), 2)
                .await
                .unwrap();
            assert!(
                mine.iter().all(|r| r.scope == "personal:hjx"),
                "[{name}] personal 域查询不含 team 域关系（scope 过滤）"
            );
            // hops 域：0/3 拒绝（文案含 1..=2 域与实际值）；空种子集空集
            for bad in [0u32, 3, 99] {
                let err = b
                    .relations_from_entities("personal:hjx", std::slice::from_ref(&a), bad)
                    .await
                    .unwrap_err();
                let msg = format!("{err:#}");
                assert!(msg.contains("1..=2"), "[{name}] hops={bad} 文案含域：{msg}");
                assert!(
                    msg.contains(&bad.to_string()),
                    "[{name}] 文案含实际值：{msg}"
                );
            }
            assert!(
                b.relations_from_entities("personal:hjx", &[], 1)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空种子集空集（不触库）"
            );
        }
    }

    /// M46 ⑥ 关系写入校验（两后端同口径）：悬空端点（实体不在场）拒绝；
    /// 跨 scope 端点 / 跨 scope 溯源拒绝（文案含两侧 scope，M18 口径）；
    /// 溯源记忆不在场拒绝；空 predicate / 自环拒绝；拒绝后零写入。
    #[tokio::test]
    async fn relations_reject_cross_scope_dangling_and_bad_input() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m = b.add_memory(&nm("关系校验源")).await.unwrap();
            let e = b.upsert_entity("Mine", "personal:hjx", None).await.unwrap();
            let e2 = b
                .upsert_entity("Mine2", "personal:hjx", None)
                .await
                .unwrap();
            let other_e = b.upsert_entity("Theirs", "team:eng", None).await.unwrap();
            // 悬空 dst / src
            let err = b
                .insert_relation(&e, "01NOPE", "负责", &m.id, "personal:hjx")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("不存在"),
                "[{name}] 悬空 dst 拒绝：{err:#}"
            );
            let err = b
                .insert_relation("01NOPE", &e2, "负责", &m.id, "personal:hjx")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("不存在"),
                "[{name}] 悬空 src 拒绝：{err:#}"
            );
            // 跨 scope dst：文案含两端 scope
            let err = b
                .insert_relation(&e, &other_e, "负责", &m.id, "personal:hjx")
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("personal:hjx") && msg.contains("team:eng"),
                "[{name}] 文案含两端 scope：{msg}"
            );
            assert!(msg.contains("跨 scope"), "[{name}] 拒绝语义明确：{msg}");
            // 跨 scope 溯源：文案点名溯源面 + 两侧 scope
            let m_other = b
                .add_memory(&nm_scope("他域溯源", "team:eng"))
                .await
                .unwrap();
            let err = b
                .insert_relation(&e, &e2, "负责", &m_other.id, "personal:hjx")
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("溯源"), "[{name}] 溯源跨 scope 点名：{msg}");
            assert!(
                msg.contains("personal:hjx") && msg.contains("team:eng"),
                "[{name}] 文案含两侧 scope：{msg}"
            );
            // 溯源不在场
            let err = b
                .insert_relation(&e, &e2, "负责", "01NOPE", "personal:hjx")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("不存在"),
                "[{name}] 悬空溯源拒绝：{err:#}"
            );
            // 空 predicate / 自环
            let err = b
                .insert_relation(&e, &e2, "  ", &m.id, "personal:hjx")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("predicate"),
                "[{name}] 空 predicate 拒绝：{err:#}"
            );
            let err = b
                .insert_relation(&e, &e, "负责", &m.id, "personal:hjx")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("self-loop"),
                "[{name}] 自环拒绝：{err:#}"
            );
            // 拒绝后零写入（2 跳扫两端仍空）
            assert!(
                b.relations_from_entities("personal:hjx", &[e.clone(), e2.clone()], 2)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 全部拒绝后零写入"
            );
        }
    }

    // ---- M57 Part A（R-M57-3，spec 2026-11-27）：entity_aliases v18 三法
    // 双后端等价（迁移 + UNIQUE 兜底 + 消息面；归一/ensure 纯函数表测在
    // backend.rs） ----

    /// M57 Part A ① 三法语义（两后端等价）：link 五态——正常落表（alias
    /// 归一形态）/ 幂等同目标 no-op（不报错不重复行）/ 幂等异目标 Invalid /
    /// alias 归一后撞既有 canonical 名 Invalid（含自身目标名——自指同拒）/
    /// canonical 不存在（或跨 scope，M18）Invalid；resolve 三态——命中 /
    /// 未命中 None / 大小写入参归一命中；list 三态——None 全量
    /// `(alias, canonical_id)` 升序 / Some(names) 入参归一过滤 / 空名集
    /// 空集；空白入参四方法 Invalid（ensure 口径）。
    #[tokio::test]
    async fn entity_aliases_link_resolve_list_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // 夹具：三 canonical 实体（personal:hjx）+ 他 scope 对照一枚
            let pg = b
                .upsert_entity("PostgreSQL", "personal:hjx", None)
                .await
                .unwrap();
            let zed = b.upsert_entity("Zed", "personal:hjx", None).await.unwrap();
            let mine = b.upsert_entity("Mine", "personal:hjx", None).await.unwrap();
            let other = b.upsert_entity("PG", "team:eng", None).await.unwrap();

            // link 正常：alias 归一形态落表（大小写入参 → lowercase 行）；
            // 幂等同目标：no-op 不报错不重复行（不同大小写形态重链）
            b.link_entity_alias(&pg, "Postgres", "personal:hjx", "dream.entity")
                .await
                .unwrap();
            b.link_entity_alias(&pg, "POSTGRES", "personal:hjx", "dream.entity")
                .await
                .unwrap();
            // 多别名乱序链接（锚定 list 的确定性排序）
            b.link_entity_alias(&zed, "ZED-EDITOR", "personal:hjx", "dream.entity")
                .await
                .unwrap();
            b.link_entity_alias(&mine, "alias-of-mine", "personal:hjx", "dream.entity")
                .await
                .unwrap();

            // resolve：命中 → canonical_id；大小写入参归一命中；未命中 None
            assert_eq!(
                b.resolve_entity_alias("postgres", "personal:hjx")
                    .await
                    .unwrap()
                    .as_deref(),
                Some(pg.as_str()),
                "[{name}] resolve 命中"
            );
            assert_eq!(
                b.resolve_entity_alias("PostGres", "personal:hjx")
                    .await
                    .unwrap()
                    .as_deref(),
                Some(pg.as_str()),
                "[{name}] 大小写入参归一命中"
            );
            assert_eq!(
                b.resolve_entity_alias("nope", "personal:hjx")
                    .await
                    .unwrap(),
                None,
                "[{name}] 未命中 None"
            );
            // scope 隔离：别名只在声明 scope 可解析（他 scope 对照）
            assert_eq!(
                b.resolve_entity_alias("postgres", "team:eng")
                    .await
                    .unwrap(),
                None,
                "[{name}] 他 scope 不可解析（UNIQUE(scope, alias) 按 scope 隔离）"
            );

            // list None 全量：升序 (alias, canonical_id)、幂等不重复行
            let all = b.list_entity_aliases("personal:hjx", None).await.unwrap();
            assert_eq!(all.len(), 3, "[{name}] 幂等重链不重复行");
            assert_eq!(
                all,
                vec![
                    ("alias-of-mine".to_string(), mine.clone()),
                    ("postgres".to_string(), pg.clone()),
                    ("zed-editor".to_string(), zed.clone()),
                ],
                "[{name}] (alias, canonical_id) 升序确定性"
            );
            // list Some：入参归一命中 + 未命中缺席
            let got = b
                .list_entity_aliases(
                    "personal:hjx",
                    Some(&["PostGRES".to_string(), "nope".to_string()]),
                )
                .await
                .unwrap();
            assert_eq!(
                got,
                vec![("postgres".to_string(), pg.clone())],
                "[{name}] Some 过滤（入参归一）"
            );
            // list 空名集 → 空集；他 scope → 空集
            assert!(
                b.list_entity_aliases("personal:hjx", Some(&[]))
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空名集空集"
            );
            assert!(
                b.list_entity_aliases("team:eng", None)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] scope 过滤：只见本 scope 别名"
            );

            // link 幂等异目标 → Invalid（文案点名既有目标）
            let err = b
                .link_entity_alias(&zed, "postgres", "personal:hjx", "dream.entity")
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("已链") && msg.contains(&pg),
                "[{name}] 异目标重链拒绝（文案含既有目标）：{msg}"
            );
            // link alias 归一后 == 既有 canonical 名（他实体）→ Invalid
            let err = b
                .link_entity_alias(&pg, "ZED", "personal:hjx", "dream.entity")
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("canonical"),
                "[{name}] 撞既有 canonical 名拒绝：{msg}"
            );
            // link alias == 自身目标 canonical 名 → Invalid（自指无意义）
            let err = b
                .link_entity_alias(&pg, "PostgreSQL", "personal:hjx", "dream.entity")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("canonical"),
                "[{name}] 自指别名拒绝（撞自身 canonical 名同口径）：{err:#}"
            );
            // link canonical 不存在 → Invalid
            let err = b
                .link_entity_alias("01NOPE", "ghost-alias", "personal:hjx", "dream.entity")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("不存在"),
                "[{name}] canonical 不存在拒绝：{err:#}"
            );
            // link canonical 跨 scope → Invalid（M18：文案含两侧 scope）
            let err = b
                .link_entity_alias(&other, "cross-scope-alias", "personal:hjx", "dream.entity")
                .await
                .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("personal:hjx") && msg.contains("team:eng"),
                "[{name}] 跨 scope canonical 文案含两侧 scope：{msg}"
            );
            // 拒绝后零写入（行数不动 + 被拒名不可解析）
            assert_eq!(
                b.list_entity_aliases("personal:hjx", None)
                    .await
                    .unwrap()
                    .len(),
                3,
                "[{name}] 全部拒绝后零写入"
            );
            assert_eq!(
                b.resolve_entity_alias("ghost-alias", "personal:hjx")
                    .await
                    .unwrap(),
                None,
                "[{name}] 被拒别名不可解析"
            );

            // 空白入参四方法 → Invalid（ensure 口径）
            let err = b
                .link_entity_alias("  ", "x", "personal:hjx", "dream.entity")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("canonical"),
                "[{name}] 空 canonical_id 拒绝：{err:#}"
            );
            let err = b
                .link_entity_alias(&pg, "  ", "personal:hjx", "dream.entity")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("alias"),
                "[{name}] 空 alias 拒绝：{err:#}"
            );
            let err = b
                .link_entity_alias(&pg, "x", "  ", "dream.entity")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("scope"),
                "[{name}] 空 scope 拒绝：{err:#}"
            );
            let err = b
                .link_entity_alias(&pg, "x", "personal:hjx", "  ")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("source"),
                "[{name}] 空 source 拒绝：{err:#}"
            );
            let err = b
                .resolve_entity_alias("  ", "personal:hjx")
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("alias"),
                "[{name}] resolve 空 alias 拒绝：{err:#}"
            );
            let err = b.resolve_entity_alias("x", "  ").await.unwrap_err();
            assert!(
                format!("{err:#}").contains("scope"),
                "[{name}] resolve 空 scope 拒绝：{err:#}"
            );
            let err = b.list_entity_aliases("  ", None).await.unwrap_err();
            assert!(
                format!("{err:#}").contains("scope"),
                "[{name}] list 空 scope 拒绝：{err:#}"
            );
        }
    }

    /// M57 Part A ② PG 迁移面（sqlite 侧见 `entity_aliases_migration_v17_
    /// to_v18`）：回 v17 形态（版本账抹 18 + DROP 表）→ connect 链式推进
    /// v18 → schema_migrations 记 18、entity_aliases 在场、三法照常；
    /// `UNIQUE(scope, alias)` 库级兜底（绕过 DAO 直插重复 → 约束错，
    /// sqlite 侧 `entity_aliases_unique_constraint_db_backstop` 镜像）。
    #[tokio::test]
    async fn entity_aliases_migration_v17_to_v18_pg() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，entity_aliases v18 迁移 PG 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        // 手术连接（不取 M20 守卫——只做 DDL 手术；与正式 connect 串行于
        // PG_GUARD 之下，无并发面）
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&dsn)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
        // ① 回 v17 结构：表可在场/缺席（首跑/重跑），版本账抹 18 后由链重放
        sqlx::query("DROP TABLE IF EXISTS entity_aliases")
            .execute(&pool)
            .await
            .expect("drop entity_aliases for v17 shape");
        sqlx::query("DELETE FROM schema_migrations WHERE version >= 18")
            .execute(&pool)
            .await
            .expect("roll back schema_migrations to v17");
        pool.close().await;

        // ② connect 触发 v18（版本账 17 → 链式推进 18：建表 + 记账）
        let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("connect 应推进 v18 迁移");
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = 18")
                .fetch_one(&store.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "schema_migrations 应记 v18");
        let present: Option<String> = sqlx::query("SELECT to_regclass('entity_aliases')::text")
            .fetch_one(&store.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert!(present.is_some(), "entity_aliases 表应在场");

        // ③ 升级后三法照常 + UNIQUE(scope, alias) 库级兜底（直插重复 → 约束错）
        let e = store
            .upsert_entity("PostgreSQL", "personal:hjx", None)
            .await
            .unwrap();
        store
            .link_entity_alias(&e, "pg", "personal:hjx", "dream.entity")
            .await
            .unwrap();
        assert_eq!(
            store
                .resolve_entity_alias("PG", "personal:hjx")
                .await
                .unwrap()
                .as_deref(),
            Some(e.as_str()),
            "大小写入参归一命中（升级后照常）"
        );
        let dup = sqlx::query(
            "INSERT INTO entity_aliases (id, canonical_id, alias, source, scope, created_at)
             VALUES ('01DUPLICATE', $1, 'pg', 'raw-insert', 'personal:hjx', now())",
        )
        .bind(&e)
        .execute(&store.pool)
        .await;
        assert!(
            dup.is_err(),
            "直插重复 (scope, alias) 应撞 UNIQUE 约束（PG）"
        );
    }

    /// M64 PG 面镜像（sqlite 侧见 sqlite.rs `webhooks_crud_and_cursor_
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

    /// M64 ② PG 迁移面（sqlite 侧见 `webhooks_migration_v18_to_v19_and_
    /// self_heal`）：回 v18 形态（版本账抹 19 + DROP 表）→ connect 链式
    /// 推进 v19（建表 + 记账）；已记 v19 + DROP → reconnect 自愈补建。
    #[tokio::test]
    async fn webhooks_migration_v18_to_v19_and_self_heal_pg() {
        let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，webhooks v19 迁移 PG 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&dsn)
            .await
            .expect("LINGTAI_TEST_PG_DSN 已设但连接失败");
        sqlx::query("DROP TABLE IF EXISTS webhooks")
            .execute(&pool)
            .await
            .expect("drop webhooks for v18 shape");
        sqlx::query("DELETE FROM schema_migrations WHERE version >= 19")
            .execute(&pool)
            .await
            .expect("roll back schema_migrations to v18");
        pool.close().await;

        // connect 触发 v19（链式推进：建表 + 记账）
        let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("connect 应推进 v19 迁移");
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = 19")
                .fetch_one(&store.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "schema_migrations 应记 v19");
        let present: Option<String> = sqlx::query("SELECT to_regclass('webhooks')::text")
            .fetch_one(&store.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert!(present.is_some(), "webhooks 表应在场");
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

        // 自愈：已记 v19 + DROP → reconnect 补建空表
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

    /// ⑦（PG 面镜像，sqlite 侧见 sqlite.rs `edges_cascade_zero_residue_
    /// after_physical_delete`）：物理清理记忆后 `delete_edges_touching`
    /// 触联零残留——返回行数精确、无残留（pg 直查计数锚定）。物理删经
    /// SQL（DAO 无记忆删除口，pg_search 可见性用例同款形态）。
    #[tokio::test]
    async fn pg_edges_cascade_zero_residue_after_physical_delete() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，边级联零残留用例跳过");
            return;
        };
        let pgs = &case.store;
        let a = pgs.add_memory(&nm("pg 级联甲")).await.unwrap();
        let b = pgs.add_memory(&nm("pg 级联乙")).await.unwrap();
        let c = pgs.add_memory(&nm("pg 级联丙")).await.unwrap();
        let d = pgs.add_memory(&nm("pg 级联丁")).await.unwrap();
        // 累积邻域构造链 a-b-c-d（replace_edges 触达端全换——后写带回边，
        // B 恒居中，与 id 相对序无关）
        pgs.replace_edges(&b.id, &[new_edge(&a.id, 0.6), new_edge(&c.id, 0.5)])
            .await
            .unwrap();
        pgs.replace_edges(&c.id, &[new_edge(&b.id, 0.5), new_edge(&d.id, 0.4)])
            .await
            .unwrap();
        let count = || async {
            sqlx::query("SELECT COUNT(*) FROM memory_edges")
                .fetch_one(&pgs.pool)
                .await
                .unwrap()
                .try_get::<i64, _>(0)
                .unwrap()
        };
        assert_eq!(count().await, 3, "前置：三条边");
        // 物理清理 B（版本链先行清 FK）
        sqlx::query("DELETE FROM memory_versions WHERE memory_id = $1")
            .bind(&b.id)
            .execute(&pgs.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM memories WHERE id = $1")
            .bind(&b.id)
            .execute(&pgs.pool)
            .await
            .unwrap();
        // 级联清理口：B 触达两条
        let n = pgs.delete_edges_touching(&b.id).await.unwrap();
        assert_eq!(n, 2, "触达 B 的边恰两条被清");
        assert_eq!(count().await, 1, "仅存 (c,d) 边");
        let remain = pgs
            .edges_for(&[a.id.clone(), c.id.clone(), d.id.clone()], 2)
            .await
            .unwrap();
        assert_eq!(remain.len(), 1, "零残留");
        let (cs, cd) = canonical_edge(&c.id, &d.id);
        assert_eq!(
            (remain[0].src_id.as_str(), remain[0].dst_id.as_str()),
            (cs.as_str(), cd.as_str()),
            "幸存边为 (c,d)"
        );
        assert_eq!(pgs.delete_edges_touching(&b.id).await.unwrap(), 0, "幂等");
    }

    /// ⑧（PG 面镜像，sqlite 侧见 sqlite.rs `v11_self_heal_recreates_
    /// dropped_edges_table`）：`schema_migrations` 已记 v11 但表被 DROP →
    /// 重连单事务自愈补建（表 + 索引）；版本账不重记；补建后 DAO 可写。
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
        // 版本账不重记（v11 单行）
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = $1")
                .bind(11)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "自愈不得重记版本账");
        // 补建后 DAO 可写（空表形态）
        let x = s2.add_memory(&nm("pg 自愈甲")).await.unwrap();
        let y = s2.add_memory(&nm("pg 自愈乙")).await.unwrap();
        s2.replace_edges(&x.id, &[new_edge(&y.id, 0.5)])
            .await
            .unwrap();
        let got = s2.edges_for(std::slice::from_ref(&x.id), 1).await.unwrap();
        assert_eq!(got.len(), 1);
        let (cs, cd) = canonical_edge(&x.id, &y.id);
        assert_eq!(
            (got[0].src_id.as_str(), got[0].dst_id.as_str()),
            (cs.as_str(), cd.as_str())
        );
    }

    /// ⑨（M46，sqlite 侧见 sqlite.rs `handoff_v13_selfheal_rebuilds_empty_
    /// table` 的 PG 镜像）：`schema_migrations` 已记 v13 但 handoffs 被
    /// DROP → 重连单事务自愈补建（表 + 两索引同事务提交）；版本账不重记；
    /// 补建后 DAO 可写（建单初态 pending）。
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
        // 表 + 两索引同批在场（表探针口径与 migrate 自愈一致）
        let present: Option<String> = sqlx::query("SELECT to_regclass('handoffs')::text")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert!(present.is_some(), "自愈应补建 handoffs 表");
        let idx: i64 = sqlx::query(
            "SELECT COUNT(*) FROM pg_indexes WHERE indexname IN \
             ('idx_handoffs_inbox', 'idx_handoffs_outbox')",
        )
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
        assert_eq!(idx, 2, "两索引应同批补建");
        // 版本账不重记（v13 单行）
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = $1")
                .bind(13)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "自愈不得重记版本账");
        // 补建后 DAO 可写（空表形态）：建单初态 pending
        let h = s2
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: None,
                from_agent: None,
                to_user: "bob".into(),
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

    /// M46 ⑨（PG 面镜像，sqlite 侧见 sqlite.rs `v14_self_heal_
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
        // FK 序齐 DROP（M57 起 entity_aliases.canonical_id 外键锚 entities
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
        // 版本账不重记（v14 单行）
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = $1")
                .bind(14)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "自愈不得重记版本账");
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

    /// M48（PG 面镜像，sqlite 侧见 sqlite.rs `v15_team_members_scope_meta_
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
        sqlx::query("DROP TABLE team_members")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("DROP TABLE scope_meta")
            .execute(&s.pool)
            .await
            .unwrap();
        drop(s);
        let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        for obj in ["team_members", "scope_meta"] {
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
        let idx: i64 = sqlx::query(
            "SELECT COUNT(*) FROM pg_indexes WHERE indexname = 'idx_team_members_user'",
        )
        .fetch_one(&s2.pool)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
        assert_eq!(idx, 1, "自愈应补建 idx_team_members_user");
        // 版本账不重记（v15 单行）
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = $1")
                .bind(15)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "自愈不得重记版本账");
        // 补建后 DAO 可写（空表形态：成员 + 档位写入读回）
        s2.upsert_team_member("team:heal", "alice", Role::Admin)
            .await
            .unwrap();
        s2.upsert_scope_meta("team:heal", Visibility::Internal, None)
            .await
            .unwrap();
        let members = s2.list_team_members().await.unwrap();
        assert_eq!(members.len(), 1, "自愈补建后成员可写");
        assert_eq!(members[0].role, Role::Admin);
        let scopes = s2.list_scope_meta().await.unwrap();
        assert_eq!(scopes.len(), 1, "自愈补建后档位可写");
        assert_eq!(scopes[0].visibility, Visibility::Internal);
    }

    // ---- M13-TB：L0 输入窗口 + gen_cache DAO（双后端等价，迁移 v7） ----

    /// L0 输入窗口双后端等价：`(machine, session_id)` 去重语义（跨 machine
    /// 的同 session_id 是两个会话）、`at` 降序（最新在前）、limit 截断、
    /// 零 transcripts 空集。at 由 upsert 生成，插入间隔 2ms 保序。
    /// M18 Task 4：窗口按 owner 过滤（请求者本人最近 N；他人行不占名额）。
    #[tokio::test]
    async fn recent_session_transcripts_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            assert!(
                b.recent_session_transcripts("default", 10)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 零 transcripts 应空集"
            );
            let mut recs = Vec::new();
            for (machine, session) in [
                ("mac-1", "s-a"),
                ("mac-2", "s-a"),
                ("mac-1", "s-b"),
                ("mac-1", "s-c"),
            ] {
                let mut t = nt(session, "内容占位");
                t.machine = machine.into();
                recs.push(b.upsert_transcript(&t).await.unwrap());
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            // 全量：at 降序（最新在前），跨 machine 同 session_id 计两会话
            let all = b.recent_session_transcripts("default", 10).await.unwrap();
            let ids: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
            assert_eq!(ids.len(), 4, "[{name}] 四个 (machine, session) 组");
            assert_eq!(ids[0], recs[3].id, "[{name}] 最新在前");
            assert_eq!(ids[3], recs[0].id, "[{name}] 最旧在后");
            // at 序与返回序一致（降序）
            let ats: Vec<&str> = all.iter().map(|t| t.at.as_str()).collect();
            let mut sorted = ats.clone();
            sorted.sort_unstable();
            sorted.reverse();
            assert_eq!(ats, sorted, "[{name}] 返回序 = at 降序");
            // limit 截断：前 2 = 最新两会话
            let top2 = b.recent_session_transcripts("default", 2).await.unwrap();
            assert_eq!(
                top2.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                &ids[..2],
                "[{name}] limit 取最新前 N"
            );
            // M18 Task 4：owner 过滤——bob 两行（更新）不进 default 窗口、
            // 不占名额；bob 窗口只得本人会话（含同会话重捕获取最新）
            b.upsert_transcript(&nt_owner("bob", "s-b1", "bob 第一版"))
                .await
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(3));
            let bob2 = b
                .upsert_transcript(&nt_owner("bob", "s-b1", "bob 重捕获"))
                .await
                .unwrap();
            let def_win = b.recent_session_transcripts("default", 10).await.unwrap();
            assert_eq!(
                def_win.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                ids,
                "[{name}] default 窗口不含 bob 行、名额不被占"
            );
            let bob_win = b.recent_session_transcripts("bob", 10).await.unwrap();
            assert_eq!(
                bob_win.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
                &[bob2.id.as_str()],
                "[{name}] bob 窗口只含本人会话（重捕获取最新行）"
            );
            assert!(
                b.recent_session_transcripts("carol", 10)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 无本人行的 owner 空集"
            );
        }
    }

    // ---- M53：list_transcripts——过滤栈 + q 子串 + 时间窗 + 分页 + 摘要投影 ----

    /// （M53）全参转录夹具（nt 固定 default/mac1/p 三段不够过滤矩阵用）。
    fn nt_full(
        owner: &str,
        machine: &str,
        project: &str,
        session_id: &str,
        content: &str,
    ) -> NewTranscript {
        NewTranscript {
            owner: owner.into(),
            machine: machine.into(),
            project: project.into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: content.into(),
            untrusted: false,
        }
    }

    /// （M53，spec §13）list_transcripts 双后端等价：① 过滤矩阵（等值×4
    /// 单独与组合）；② q 子串（命中/不命中、ASCII 大小写不敏感、`%`/`_`/
    /// `\` 转义三态按字面）；③ 时间窗闭区间两界；④ 排序 at DESC + 同 at
    /// id ASC；⑤ 分页翻页完整性；⑥ 摘要投影（excerpt 前 200 字符 /
    /// content_len 字符数，中文按字符）；⑦ 空集。与 sqlite inline 同名
    /// 用例逐断言等价。
    #[tokio::test]
    async fn list_transcripts_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            // ⑦ 空集（空库）
            assert!(
                b.list_transcripts(&TranscriptFilter::default(), 10, 0)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空库 → 空 vec"
            );

            // at 全部显式（upsert_transcript_tristate_timed 时间可控）；
            // r2/r3 同 at 锁并列 id ASC 确定性
            let up = |t: NewTranscript, at: &'static str| async move {
                b.upsert_transcript_tristate_timed(&t, Some(at))
                    .await
                    .unwrap()
                    .record
            };
            let r1 = up(
                nt_full("default", "m1", "pA", "s1", "讨论 ABC 方案"),
                "2026-03-01T10:00:00Z",
            )
            .await;
            let r2 = up(
                nt_full("default", "m2", "pA", "s2", "进度 100% 完成"),
                "2026-03-02T10:00:00Z",
            )
            .await;
            let r3 = up(
                nt_full("default", "m1", "pB", "s3", "a_c 字面下划线"),
                "2026-03-02T10:00:00Z",
            )
            .await;
            let r4 = up(
                nt_full("bob", "m1", "pA", "s4", "bob 的私会话"),
                "2026-03-03T10:00:00Z",
            )
            .await;
            let r5 = up(
                nt_full("default", "m2", "pD", "s5", "纯度 100x 度量"),
                "2026-03-04T10:00:00Z",
            )
            .await;
            let r6 = up(
                nt_full("default", "m2", "pC", "s6", "abc 字面无下划线"),
                "2026-03-05T10:00:00Z",
            )
            .await;
            let r7 = up(
                nt_full("default", "m2", "pC", "s7", "路径 C:\\dir 文件"),
                "2026-03-06T10:00:00Z",
            )
            .await;
            let r8 = up(
                nt_full("default", "m2", "pC", "s8", "路径 C:dir 无反斜杠"),
                "2026-03-07T10:00:00Z",
            )
            .await;

            fn ids(rows: &[TranscriptSummary]) -> Vec<&str> {
                rows.iter().map(|r| r.id.as_str()).collect()
            }
            // async 闭包内借用参数的 future 不能逃出闭包框体——filter 按
            // 值捕获进 async move 块再取引用
            let call =
                |f: TranscriptFilter| async move { b.list_transcripts(&f, 50, 0).await.unwrap() };
            let flt = |owner: Option<&str>,
                       machine: Option<&str>,
                       session: Option<&str>,
                       project: Option<&str>,
                       query: Option<&str>| TranscriptFilter {
                owner: owner.map(Into::into),
                machine: machine.map(Into::into),
                session_id: session.map(Into::into),
                project: project.map(Into::into),
                query: query.map(Into::into),
                range: None,
                include_purged: false,
            };

            // ⑦ 空集：无命中 owner → 空 vec
            assert!(
                call(flt(Some("nobody"), None, None, None, None))
                    .await
                    .is_empty(),
                "[{name}] 无命中过滤 → 空集"
            );

            // ④ 排序：at DESC；r2/r3 同 at → id ASC（ULID 生成序不保证
            // 字典序，期望序按实际 id 排序算出）
            let mut tie = [r2.id.clone(), r3.id.clone()];
            tie.sort();
            let full = call(TranscriptFilter::default()).await;
            assert_eq!(
                ids(&full),
                vec![
                    r8.id.as_str(),
                    r7.id.as_str(),
                    r6.id.as_str(),
                    r5.id.as_str(),
                    r4.id.as_str(),
                    tie[0].as_str(),
                    tie[1].as_str(),
                    r1.id.as_str(),
                ],
                "[{name}] 全量 = at DESC，同 at 并列按 id ASC"
            );

            // ① 过滤矩阵：等值×4 单独与组合命中
            assert_eq!(
                ids(&call(flt(Some("bob"), None, None, None, None)).await),
                vec![r4.id.as_str()],
                "[{name}] owner 过滤"
            );
            assert_eq!(
                ids(&call(flt(None, Some("m1"), None, None, None)).await),
                vec![r4.id.as_str(), r3.id.as_str(), r1.id.as_str()],
                "[{name}] machine 过滤"
            );
            assert_eq!(
                ids(&call(flt(None, None, Some("s2"), None, None)).await),
                vec![r2.id.as_str()],
                "[{name}] session_id 过滤"
            );
            assert_eq!(
                ids(&call(flt(None, None, None, Some("pB"), None)).await),
                vec![r3.id.as_str()],
                "[{name}] project 过滤"
            );
            assert_eq!(
                ids(&call(flt(Some("default"), Some("m1"), None, None, None)).await),
                vec![r3.id.as_str(), r1.id.as_str()],
                "[{name}] owner+machine 组合"
            );

            // ② q 子串：命中 / 不命中 / ASCII 大小写不敏感（双向）
            assert_eq!(
                ids(&call(flt(None, None, None, None, Some("ABC"))).await),
                vec![r6.id.as_str(), r1.id.as_str()],
                "[{name}] q=ABC 命中 content ABC（r1）与 abc（r6）——大小写不敏感（at DESC 序）"
            );
            assert_eq!(
                ids(&call(flt(None, None, None, None, Some("abc"))).await),
                vec![r6.id.as_str(), r1.id.as_str()],
                "[{name}] q=abc 同上（反向：小写查大写）"
            );
            assert!(
                call(flt(None, None, None, None, Some("xyz")))
                    .await
                    .is_empty(),
                "[{name}] q 不命中 → 空集"
            );

            // ② 转义三态：`%` 按字面（q "100%" 只命中字面 "100%"，不当通配）
            assert_eq!(
                ids(&call(flt(None, None, None, None, Some("100%"))).await),
                vec![r2.id.as_str()],
                "[{name}] q=100% 命中字面 100%（r5 的 100x 不命中——% 非通配）"
            );
            // ② `_` 按字面（q "a_c" 只匹配字面 a_c，不匹配 abc）
            assert_eq!(
                ids(&call(flt(None, None, None, None, Some("a_c"))).await),
                vec![r3.id.as_str()],
                "[{name}] q=a_c 只命中字面 a_c（r6 的 abc 不命中——_ 非单字符通配）"
            );
            // ② `\` 按字面（q 含反斜杠命中字面 C:\dir；未被吞成转义符）
            assert_eq!(
                ids(&call(flt(None, None, None, None, Some("C:\\dir"))).await),
                vec![r7.id.as_str()],
                "[{name}] q=C:\\dir 命中字面反斜杠（r8 的 C:dir 不命中）"
            );

            // ③ 时间窗闭区间：at == since / at == until 均命中
            let win =
                TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), Some("2026-03-03T10:00:00Z"))
                    .unwrap()
                    .unwrap();
            let rows = call(TranscriptFilter {
                range: Some(win),
                include_purged: false,
                ..Default::default()
            })
            .await;
            assert_eq!(
                ids(&rows),
                vec![r4.id.as_str(), tie[0].as_str(), tie[1].as_str()],
                "[{name}] 闭区间：r2/r3（at == since）与 r4（at == until）均命中"
            );
            let since_only = TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), None)
                .unwrap()
                .unwrap();
            assert_eq!(
                ids(&call(TranscriptFilter {
                    range: Some(since_only),
                    include_purged: false,
                    ..Default::default()
                })
                .await)
                .len(),
                7,
                "[{name}] 仅下界：r1（at < since）排除，含 == since 的 r2/r3"
            );
            let until_only = TimeRange::parse_opt(None, Some("2026-03-01T10:00:00Z"))
                .unwrap()
                .unwrap();
            assert_eq!(
                ids(&call(TranscriptFilter {
                    range: Some(until_only),
                    include_purged: false,
                    ..Default::default()
                })
                .await),
                vec![r1.id.as_str()],
                "[{name}] 仅上界：只留 at <= until（r1 == until 命中）"
            );

            // ⑤ 分页：pC 三行（r8/r7/r6）limit 2 offset 0/2 翻页完整
            let page1 = call(flt(None, None, None, Some("pC"), None)).await;
            assert_eq!(page1.len(), 3, "[{name}] pC 共三行");
            let p1 = b
                .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 0)
                .await
                .unwrap();
            let p2 = b
                .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 2)
                .await
                .unwrap();
            assert_eq!(ids(&p1), &ids(&page1)[..2], "[{name}] 第一页 = 前两行");
            assert_eq!(ids(&p2), &ids(&page1)[2..], "[{name}] 第二页 = 余下一行");
            assert_eq!(p1.len() + p2.len(), 3, "[{name}] 翻页并集完整无重叠");
        }
    }

    /// （M53）摘要投影双后端等价：excerpt = 前 200 字符、content_len =
    /// 字符数（中文按字符非字节）；短内容原样。
    #[tokio::test]
    async fn list_transcripts_summary_projection_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let long_en = "x".repeat(300);
            let long_zh = "汉".repeat(300);
            // async 块按值捕获参数（借用逃出闭包框体不可编译）
            let up = |session: &'static str, content: String, at: &'static str| async move {
                let t = nt_full("default", "m1", "p", session, &content);
                b.upsert_transcript_tristate_timed(&t, Some(at))
                    .await
                    .unwrap()
            };
            up("s-en", long_en, "2026-03-01T00:00:00Z").await;
            up("s-zh", long_zh, "2026-03-02T00:00:00Z").await;
            up("s-short", "短内容".into(), "2026-03-03T00:00:00Z").await;
            // M86（A6）：untrusted 行的列表位投影（读面照常 + additive 位）
            let mut ext = nt_full("default", "m1", "p", "s-ext", "粘贴的外部网文");
            ext.untrusted = true;
            b.upsert_transcript_tristate_timed(&ext, Some("2026-03-04T00:00:00Z"))
                .await
                .unwrap();

            let rows = b
                .list_transcripts(&TranscriptFilter::default(), 10, 0)
                .await
                .unwrap();
            assert_eq!(rows.len(), 4, "[{name}] 四行");
            let by = |session: &str| {
                rows.iter()
                    .find(|r| r.session_id == session)
                    .unwrap_or_else(|| panic!("[{name}] 缺 {session} 行"))
            };
            let en = by("s-en");
            assert_eq!(
                en.excerpt,
                "x".repeat(200),
                "[{name}] ASCII excerpt = 前 200 字符"
            );
            assert_eq!(en.excerpt.len(), 200);
            assert_eq!(en.content_len, 300, "[{name}] content_len = 字符数");
            let zh = by("s-zh");
            assert_eq!(
                zh.excerpt,
                "汉".repeat(200),
                "[{name}] 中文 excerpt = 前 200 字符"
            );
            assert_eq!(zh.excerpt.chars().count(), 200, "[{name}] 中文按字符非字节");
            assert_eq!(
                zh.content_len, 300,
                "[{name}] 300 个汉字 content_len == 300"
            );
            let short = by("s-short");
            assert_eq!(short.excerpt, "短内容", "[{name}] 短内容 excerpt 原样");
            assert_eq!(short.content_len, 3, "[{name}] 短内容 content_len = 字符数");
            // M86（A6）：untrusted 位——untrusted 行 true、缺省行 false
            assert!(by("s-ext").untrusted, "[{name}] untrusted 行回 true 位");
            assert!(
                rows.iter().all(|r| !r.untrusted || r.session_id == "s-ext"),
                "[{name}] 其余行 false 位（缺省零漂移）"
            );
        }
    }

    // ---- M56 Task 1：export_user_data——per-user 导出投影 ----

    /// （M56 Task 1，spec §1/§6）导出投影双后端等价：personal 判主收
    /// **全 status**（四态各一）+ 冒号子树 5 行恰收；他人（u2 / 前缀
    /// 边界 u11——裸前缀会把 `personal:u11` 误收）与共享 scope
    /// （team:/project:）零混入；transcripts owner 等值恰一行；空用户
    /// 空 bundle。与 sqlite inline 同族用例逐断言等价。
    #[tokio::test]
    async fn export_user_data_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let mem = |body: &str, status: MemoryStatus, scope: &str| {
                let mut m = nm(body);
                m.status = status;
                m.scope = scope.into();
                m
            };
            let m_active = b
                .add_memory(&mem("u1 active", MemoryStatus::Active, "personal:u1"))
                .await
                .unwrap();
            let m_pending = b
                .add_memory(&mem("u1 pending", MemoryStatus::Pending, "personal:u1"))
                .await
                .unwrap();
            let m_conflict = b
                .add_memory(&mem("u1 conflict", MemoryStatus::Conflict, "personal:u1"))
                .await
                .unwrap();
            let m_archived = b
                .add_memory(&mem("u1 archived", MemoryStatus::Archived, "personal:u1"))
                .await
                .unwrap();
            let m_subtree = b
                .add_memory(&mem("u1 子树", MemoryStatus::Active, "personal:u1:proj"))
                .await
                .unwrap();
            b.add_memory(&mem("u2 私有", MemoryStatus::Active, "personal:u2"))
                .await
                .unwrap();
            b.add_memory(&mem("前缀边界他人", MemoryStatus::Active, "personal:u11"))
                .await
                .unwrap();
            b.add_memory(&mem("团队共享", MemoryStatus::Active, "team:eng"))
                .await
                .unwrap();
            b.add_memory(&mem("项目共享", MemoryStatus::Active, "project:lingtai"))
                .await
                .unwrap();
            b.upsert_transcript(&nt_owner("u1", "s-u1", "u1 会话内容"))
                .await
                .unwrap();
            b.upsert_transcript(&nt_owner("u2", "s-u2", "u2 会话内容"))
                .await
                .unwrap();

            let bundle = b.export_user_data("u1").await.unwrap();
            let mut got: Vec<&str> = bundle.memories.iter().map(|m| m.id.as_str()).collect();
            got.sort_unstable();
            let mut want = vec![
                m_active.id.as_str(),
                m_pending.id.as_str(),
                m_conflict.id.as_str(),
                m_archived.id.as_str(),
                m_subtree.id.as_str(),
            ];
            want.sort_unstable();
            assert_eq!(
                got, want,
                "[{name}] 恰收四态 + 子树 5 行（他人/共享/前缀边界零混入）"
            );
            assert!(
                bundle
                    .memories
                    .iter()
                    .all(|m| m.scope == "personal:u1" || m.scope == "personal:u1:proj"),
                "[{name}] 幸存行 scope 全在 personal:u1 根/子树"
            );
            for st in [
                MemoryStatus::Active,
                MemoryStatus::Pending,
                MemoryStatus::Conflict,
                MemoryStatus::Archived,
            ] {
                assert!(
                    bundle.memories.iter().any(|m| m.status == st),
                    "[{name}] 全 status 口径：{st:?} 在列"
                );
            }
            assert_eq!(
                bundle.transcripts.len(),
                1,
                "[{name}] transcripts 恰 owner=u1 一行"
            );
            assert_eq!(bundle.transcripts[0].owner, "u1", "[{name}]");
            assert_eq!(bundle.transcripts[0].content, "u1 会话内容", "[{name}]");

            let empty = b.export_user_data("nobody").await.unwrap();
            assert!(
                empty.memories.is_empty() && empty.transcripts.is_empty(),
                "[{name}] 空用户 = 空 bundle"
            );
        }
    }

    // ---- M56 Task 2：purge_user_data——分层抹除 + 匿名化 + tombstone ----

    /// M56 夹具：指定 scope/status 的记忆入参。
    fn purge_mem(body: &str, status: MemoryStatus, scope: &str) -> NewMemory {
        let mut m = nm(body);
        m.status = status;
        m.scope = scope.into();
        m
    }

    /// M56 夹具：给在场记忆追加一版快照（版本行 actor = 入参——update 的
    /// 快照语义：actor 是操作者）。
    async fn purge_version(b: &Arc<dyn StoreBackend>, id: &str, scope: &str, actor: &str) {
        let m = purge_mem("追加版本后的新行", MemoryStatus::Active, scope);
        b.update_memory(id, &m, actor, "m56-test").await.unwrap();
    }

    /// M56 夹具：最小交接单（note 四键齐形态、其余 JSON 列空数组、无父单）。
    fn purge_handoff(from: &str, to: &str) -> NewHandoff {
        NewHandoff {
            from_user: from.into(),
            from_machine: None,
            from_agent: None,
            to_user: to.into(),
            to_machine: None,
            to_agent: None,
            note: serde_json::json!({
                "state": "m56 测试交接",
                "decisions": [],
                "next_steps": [],
                "pitfalls": [],
            }),
            docs: serde_json::json!([]),
            memory_snapshots: serde_json::json!([]),
            session_refs: serde_json::json!([]),
            parent_handoff_id: None,
        }
    }

    /// （M56 Task 2，spec §2/§6）memories 档双后端等价：personal:<u1>
    /// 行/versions/vectors 零残留（FK 序验证）；触碰 u1 记忆的边零残留、
    /// 他人间边保留；图谱 personal 清（子树同删）、`team:t` 图谱与记忆
    /// 行数不变（R-M56-5 正面锁）；transcripts 不动（R-M56-3）；
    /// users/user_tokens 行不动（R-M56-8）；幸存共享记忆版本链匿名化；
    /// tombstone counts 与实删数一致、actor=operator；purge 后常规读写
    /// 不炸。与 sqlite inline 同族用例逐断言等价。
    #[tokio::test]
    async fn purge_user_data_memories_scope_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m1 = b
                .add_memory(&purge_mem("u1 主行", MemoryStatus::Active, "personal:u1"))
                .await
                .unwrap();
            let m2 = b
                .add_memory(&purge_mem("u1 次行", MemoryStatus::Active, "personal:u1"))
                .await
                .unwrap();
            let m3 = b
                .add_memory(&purge_mem(
                    "u1 子树冲突",
                    MemoryStatus::Conflict,
                    "personal:u1:proj",
                ))
                .await
                .unwrap();
            let m11 = b
                .add_memory(&purge_mem("u11 边界", MemoryStatus::Active, "personal:u11"))
                .await
                .unwrap();
            let m4 = b
                .add_memory(&purge_mem("u2 甲", MemoryStatus::Active, "personal:u2"))
                .await
                .unwrap();
            let m5 = b
                .add_memory(&purge_mem("u2 乙", MemoryStatus::Active, "personal:u2"))
                .await
                .unwrap();
            let t1 = b
                .add_memory(&purge_mem("团队一", MemoryStatus::Active, "team:t"))
                .await
                .unwrap();
            let t2 = b
                .add_memory(&purge_mem("团队二", MemoryStatus::Active, "team:t"))
                .await
                .unwrap();
            purge_version(b, &m1.id, "personal:u1", "human:u1").await;
            purge_version(b, &t1.id, "team:t", "human:u1").await;
            purge_version(b, &m4.id, "personal:u2", "human:u2").await;
            b.upsert_vector(&m1.id, 2, &[0.1, 0.9]).await.unwrap();
            b.upsert_vector(&m3.id, 2, &[0.2, 0.8]).await.unwrap();
            b.upsert_vector(&t1.id, 2, &[0.3, 0.7]).await.unwrap();
            b.replace_edges(&m1.id, &[new_edge(&m2.id, 0.5)])
                .await
                .unwrap();
            b.replace_edges(&m4.id, &[new_edge(&m5.id, 0.6)])
                .await
                .unwrap();
            b.replace_edges(&t1.id, &[new_edge(&t2.id, 0.7)])
                .await
                .unwrap();
            let e1 = b.upsert_entity("张三", "personal:u1", None).await.unwrap();
            let e2 = b.upsert_entity("李四", "personal:u1", None).await.unwrap();
            b.insert_relation(&e1, &e2, "协作", &m1.id, "personal:u1")
                .await
                .unwrap();
            // M89-b（T8）：purge 前在 u1 实体上挂一条别名——purge 后
            // counts.entity_aliases ≥1 即证明「别名→关系→实体」FK 删除序
            // 走过（M89 F1 修复前：entity_aliases 对 entities(id) 的 FK
            // 无 CASCADE，不清别名会卡死 entities 的 DELETE 使整个抹除
            // 事务 500；sqlite 侧 e2e 先例 tests/user_export_purge.rs
            // M89 F1 臂）
            b.link_entity_alias(&e1, "zhang-san", "personal:u1", "dream.entity")
                .await
                .unwrap();
            let e3 = b.upsert_entity("王五", "team:t", None).await.unwrap();
            let e4 = b.upsert_entity("赵六", "team:t", None).await.unwrap();
            b.insert_relation(&e3, &e4, "汇报", &t1.id, "team:t")
                .await
                .unwrap();
            b.upsert_transcript(&nt_owner("u1", "s-u1", "u1 会话"))
                .await
                .unwrap();
            b.upsert_transcript(&nt_owner("u2", "s-u2", "u2 会话"))
                .await
                .unwrap();
            b.append_event(&NewEvent {
                kind: "user.created".into(),
                actor: "human:u1".into(),
                payload: serde_json::json!({ "username": "u1" }),
            })
            .await
            .unwrap();
            b.append_event(&NewEvent {
                kind: "user.created".into(),
                actor: "human:admin".into(),
                payload: serde_json::json!({ "username": "u1", "is_admin": false }),
            })
            .await
            .unwrap();
            b.append_event(&NewEvent {
                kind: "memory.feedback".into(),
                actor: "human:u1".into(),
                payload: serde_json::json!({ "memory_id": t1.id, "signal": "adopted" }),
            })
            .await
            .unwrap();
            b.append_event(&NewEvent {
                kind: "user.created".into(),
                actor: "human:u2".into(),
                payload: serde_json::json!({ "username": "u2" }),
            })
            .await
            .unwrap();
            b.create_user("u1", &"a".repeat(64), false, None)
                .await
                .unwrap();
            b.create_user("u2", &"b".repeat(64), false, None)
                .await
                .unwrap();

            let counts = b
                .purge_user_data("u1", PurgeScope::Memories, "human:admin")
                .await
                .unwrap();
            assert_eq!(
                counts,
                PurgeCounts {
                    memories: 3,
                    versions: 1,
                    vectors: 2,
                    edges: 1,
                    entities: 2,
                    entity_relations: 1,
                    // M89-b（T8）：purge 前挂的别名行一并清——≥1 即 FK
                    // 删除序证明（修复前此形态卡死整个事务）
                    entity_aliases: 1,
                    transcripts: 0,
                    handoffs: 0,
                    events_anonymized: 3,
                    surviving_versions_anonymized: 1,
                },
                "[{name}] counts 与实删数一致（events 3 = actor 改写 2 + payload 键改写 1）"
            );

            let bundle = b.export_user_data("u1").await.unwrap();
            assert!(
                bundle.memories.is_empty(),
                "[{name}] personal:<u1> 记忆零残留"
            );
            assert_eq!(
                bundle.transcripts.len(),
                1,
                "[{name}] memories 档不动 transcripts"
            );
            assert_eq!(
                b.export_user_data("u2").await.unwrap().memories.len(),
                2,
                "[{name}] 他人记忆不动"
            );
            assert!(
                b.get_memory_quiet(&m11.id).await.unwrap().is_some(),
                "[{name}] 前缀边界 personal:u11 不误删"
            );
            assert!(b.get_memory_quiet(&t1.id).await.unwrap().is_some());
            assert!(b.get_memory_quiet(&t2.id).await.unwrap().is_some());
            assert!(b.list_versions(&m1.id).await.unwrap().is_empty());
            assert!(b.list_versions(&m2.id).await.unwrap().is_empty());
            assert!(b.list_versions(&m3.id).await.unwrap().is_empty());
            let tv = b.list_versions(&t1.id).await.unwrap();
            assert_eq!(tv.len(), 1);
            assert_eq!(
                tv[0].1, "human:purged:bb82030d",
                "[{name}] 幸存版本链 actor 匿名化"
            );
            assert_eq!(
                b.list_versions(&m4.id).await.unwrap()[0].1,
                "human:u2",
                "[{name}] 他人版本链不动"
            );
            let vids: Vec<String> = b
                .get_all_vectors()
                .await
                .unwrap()
                .into_iter()
                .map(|(id, _, _)| id)
                .collect();
            assert!(
                !vids.contains(&m1.id) && !vids.contains(&m3.id),
                "[{name}] u1 向量零残留"
            );
            assert!(vids.contains(&t1.id), "[{name}] team 向量保留");
            assert!(
                b.edges_for(&[m1.id.clone(), m2.id.clone()], 1)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 触达 u1 记忆的边零残留"
            );
            assert_eq!(
                b.edges_for(&[m4.id.clone(), m5.id.clone()], 1)
                    .await
                    .unwrap()
                    .len(),
                1,
                "[{name}] 他人间边保留"
            );
            assert_eq!(
                b.edges_for(&[t1.id.clone(), t2.id.clone()], 1)
                    .await
                    .unwrap()
                    .len(),
                1,
                "[{name}] team 边保留"
            );
            assert!(
                b.entities_for("personal:u1", None)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] personal 实体零残留"
            );
            assert!(
                b.relations_from_entities("personal:u1", &[e1.clone(), e2.clone()], 1)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] personal:<u1> entity_relations 零残留"
            );
            assert!(
                b.list_entity_aliases("personal:u1", None)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] personal:<u1> 别名零残留（M89-b：挂过别名的 purge 后清干净）"
            );
            assert_eq!(
                b.entities_for("team:t", None).await.unwrap().len(),
                2,
                "[{name}] team:t 实体不动"
            );
            assert_eq!(
                b.relations_from_entities("team:t", &[e3.clone(), e4.clone()], 1)
                    .await
                    .unwrap()
                    .len(),
                1,
                "[{name}] team:t 图谱不动"
            );
            let created = b.list_events_by_kind("user.created", 10).await.unwrap();
            let u1_rows: Vec<_> = created
                .iter()
                .filter(|e| {
                    e.payload.get("username").and_then(|v| v.as_str())
                        == Some("human:purged:bb82030d")
                })
                .collect();
            assert_eq!(
                u1_rows.len(),
                2,
                "[{name}] u1 的 user.created 两行 payload.username 均改 purged 形态"
            );
            assert!(
                u1_rows.iter().any(|e| e.actor == "human:purged:bb82030d"),
                "[{name}] actor=human:u1 行 actor 同改"
            );
            assert!(
                u1_rows.iter().any(|e| e.actor == "human:admin"),
                "[{name}] actor=human:admin 行 actor 不动（payload.username 键判主）"
            );
            let admin_row = u1_rows
                .iter()
                .find(|e| e.actor == "human:admin")
                .expect("[{name}] payload 带 is_admin 的行在场");
            assert_eq!(
                admin_row.payload.get("is_admin"),
                Some(&serde_json::json!(false)),
                "[{name}] 白名单改写只动 username 键（其余键原样）"
            );
            let fb = b.list_events_by_kind("memory.feedback", 10).await.unwrap();
            assert_eq!(fb.len(), 1);
            assert_eq!(fb[0].actor, "human:purged:bb82030d");
            assert_eq!(
                fb[0].payload.get("memory_id").and_then(|v| v.as_str()),
                Some(t1.id.as_str()),
                "[{name}] memory.feedback payload.memory_id 不动"
            );
            assert_eq!(
                created.iter().filter(|e| e.actor == "human:u2").count(),
                1,
                "[{name}] 他人事件不动"
            );
            let ts = b.list_events_by_kind("user.purged", 10).await.unwrap();
            assert_eq!(ts.len(), 1);
            assert_eq!(
                ts[0].actor, "human:admin",
                "[{name}] tombstone actor = 操作超管"
            );
            assert_eq!(
                ts[0].payload.get("scope"),
                Some(&serde_json::json!("memories"))
            );
            assert_eq!(
                ts[0].payload.get("username_purged"),
                Some(&serde_json::json!("human:purged:bb82030d"))
            );
            assert_eq!(
                ts[0].payload.get("counts"),
                Some(&serde_json::json!({
                    "memories": 3, "versions": 1, "vectors": 2, "edges": 1,
                    "entities": 2, "entity_relations": 1, "entity_aliases": 1,
                    "transcripts": 0, "handoffs": 0,
                    "events_anonymized": 3, "surviving_versions_anonymized": 1,
                })),
                "[{name}] tombstone counts 十一键与实删数一致"
            );
            // FK 序验证：purge 后常规读写不炸
            let _tid = b
                .issue_token("u2", &"e".repeat(64), "post-purge", None)
                .await
                .unwrap();
            let u = b
                .find_user_by_token_hash(&"e".repeat(64))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(u.username, "u2");
            let fresh = b
                .add_memory(&purge_mem("purge 后新写", MemoryStatus::Active, "team:t"))
                .await
                .unwrap();
            purge_version(b, &fresh.id, "team:t", "human:admin").await;
            assert_eq!(
                b.list_versions(&fresh.id).await.unwrap().len(),
                1,
                "[{name}] purge 后新写 + 版本快照照常"
            );
            assert!(
                b.get_user("u1").await.unwrap().is_some(),
                "[{name}] R-M56-8：users 行不动"
            );
            assert_eq!(
                b.list_tokens("u1").await.unwrap().len(),
                1,
                "[{name}] R-M56-8：user_tokens 行不动"
            );
            assert!(
                b.find_user_by_token_hash(&"a".repeat(64))
                    .await
                    .unwrap()
                    .is_some()
            );
        }
    }

    /// （M56 Task 2，spec §2/§6）full 档双后端等价：+transcripts 恰
    /// owner=u1 清（u2 不动）+handoffs 双向清（纯他人交接保留）；幂等
    /// 重跑全计数 0、tombstone 再落、已是 purged 形态不重算。与 sqlite
    /// inline 同族用例逐断言等价。
    #[tokio::test]
    async fn purge_user_data_full_scope_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            b.add_memory(&purge_mem("u1 唯一", MemoryStatus::Active, "personal:u1"))
                .await
                .unwrap();
            b.add_memory(&purge_mem("u2 私有", MemoryStatus::Active, "personal:u2"))
                .await
                .unwrap();
            let t1 = b
                .add_memory(&purge_mem("团队宿主", MemoryStatus::Active, "team:t"))
                .await
                .unwrap();
            purge_version(b, &t1.id, "team:t", "human:u1").await;
            b.upsert_transcript(&nt_owner("u1", "s-u1", "u1 会话"))
                .await
                .unwrap();
            b.upsert_transcript(&nt_owner("u2", "s-u2", "u2 会话"))
                .await
                .unwrap();
            let a1 = b.create_handoff(&purge_handoff("u1", "u2")).await.unwrap();
            b.create_handoff(&purge_handoff("u2", "u1")).await.unwrap();
            // R-M56-10：纯他人交接单 b 以被 u1 抹除的 a1 为父（parent 是
            // 审计元数据引用）→ purge 须置空 b 的父引用而非被 FK 卡死
            let mut b_new = purge_handoff("u2", "u3");
            b_new.parent_handoff_id = Some(a1.id.clone());
            let hb = b.create_handoff(&b_new).await.unwrap();
            b.append_event(&NewEvent {
                kind: "user.created".into(),
                actor: "human:u1".into(),
                payload: serde_json::json!({ "username": "u1" }),
            })
            .await
            .unwrap();
            b.create_user("u1", &"c".repeat(64), false, None)
                .await
                .unwrap();

            let counts = b
                .purge_user_data("u1", PurgeScope::Full, "human:admin")
                .await
                .unwrap();
            assert_eq!(
                counts,
                PurgeCounts {
                    memories: 1,
                    transcripts: 1,
                    handoffs: 2,
                    events_anonymized: 1,
                    surviving_versions_anonymized: 1,
                    ..PurgeCounts::default()
                },
                "[{name}] full 档 = memories 档全部 + transcripts + handoffs（双向）"
            );
            let bundle = b.export_user_data("u1").await.unwrap();
            assert!(
                bundle.memories.is_empty() && bundle.transcripts.is_empty(),
                "[{name}] full 档 u1 记忆与转录全清"
            );
            assert_eq!(
                b.export_user_data("u2").await.unwrap().transcripts.len(),
                1,
                "[{name}] u2 transcripts 不动"
            );
            let all = b.list_handoffs_all(&[]).await.unwrap();
            assert_eq!(all.len(), 1, "[{name}] 纯他人交接保留");
            assert_eq!(
                (all[0].from_user.as_str(), all[0].to_user.as_str()),
                ("u2", "u3")
            );
            assert_eq!(
                all[0].id, hb.id,
                "[{name}] 幸存交接单 = 引用了被抹除父单的 b（R-M56-10 场景）"
            );
            assert_eq!(
                all[0].parent_handoff_id, None,
                "[{name}] R-M56-10：幸存交接单的父引用置空（悬空容忍家族），purge 不被 FK 卡死"
            );
            assert!(
                b.list_handoffs("u1", "all", &[]).await.unwrap().is_empty(),
                "[{name}] u1 双向交接全清"
            );
            let created = b.list_events_by_kind("user.created", 10).await.unwrap();
            assert_eq!(
                (
                    created[0].actor.as_str(),
                    created[0].payload.get("username")
                ),
                (
                    "human:purged:bb82030d",
                    Some(&serde_json::json!("human:purged:bb82030d"))
                ),
                "[{name}] actor 与 payload.username 双改"
            );

            let again = b
                .purge_user_data("u1", PurgeScope::Full, "human:admin")
                .await
                .unwrap();
            assert_eq!(
                again,
                PurgeCounts::default(),
                "[{name}] 幂等重跑对空集操作 = 各计数全 0"
            );
            assert_eq!(
                b.list_events_by_kind("user.purged", 10)
                    .await
                    .unwrap()
                    .len(),
                2,
                "[{name}] 幂等重跑 tombstone 再落一条"
            );
            let created2 = b.list_events_by_kind("user.created", 10).await.unwrap();
            assert_eq!(
                created2[0].actor, "human:purged:bb82030d",
                "[{name}] 已是 purged 形态不重算（幂等重跑后值稳定）"
            );
            assert_eq!(
                created2[0].payload.get("username"),
                Some(&serde_json::json!("human:purged:bb82030d"))
            );
            assert!(
                b.get_user("u1").await.unwrap().is_some(),
                "[{name}] R-M56-8：users 行不动"
            );
            assert_eq!(
                b.list_tokens("u1").await.unwrap().len(),
                1,
                "[{name}] R-M56-8：user_tokens 行不动"
            );
        }
    }

    /// （M56 终审小修，I-1/M-1）purge 清 gen_cache L0 摘要缓存与
    /// dream_state per-owner 水位键（两档均清——L0 摘要与水位都随 owner
    /// 走，不分档）：u1 键族零残留（enc:o:<u> 精确 + `:t:` 会话子键 +
    /// pf/lk/ent:o:<u>）；他人（u2 / 前缀边界 u11）与团队命名空间
    /// （pf:o:team:eng 等）及非 per-owner 族（decay_cursor 全局游标）
    /// 保留；幂等重跑零残留照旧。与 sqlite inline 同族用例逐断言等价。
    #[tokio::test]
    async fn purge_user_data_clears_gen_cache_and_dream_state_owner_keys_equivalent_across_backends()
     {
        let h = harness().await;
        for (name, b) in &h.cases {
            async fn seed_u1(b: &Arc<dyn StoreBackend>) {
                b.set_gen_cache("l0:o=u1:s=0:l=0", r#"{"summary":"u1 摘要"}"#, "fp-1")
                    .await
                    .unwrap();
                b.set_gen_cache("l0:o=u1:s=8:l=15", r#"{"summary":"u1 摘要二"}"#, "fp-2")
                    .await
                    .unwrap();
                b.set_dream_state("enc:o:u1", "42").await.unwrap();
                b.set_dream_state("enc:o:u1:t:mac-1:s-9", "hash-u1")
                    .await
                    .unwrap();
                b.set_dream_state("pf:o:u1", "2026-01-01T00:00:00Z")
                    .await
                    .unwrap();
                b.set_dream_state("lk:o:u1", "wm-u1").await.unwrap();
                b.set_dream_state("ent:o:u1", "wm-u1").await.unwrap();
            }
            async fn assert_residue(b: &Arc<dyn StoreBackend>, name: &str, stage: &str) {
                assert!(
                    b.get_gen_cache("l0:o=u1:s=0:l=0").await.unwrap().is_none()
                        && b.get_gen_cache("l0:o=u1:s=8:l=15").await.unwrap().is_none(),
                    "[{name}] {stage}：u1 的 gen_cache L0 摘要键零残留"
                );
                for k in [
                    "enc:o:u1",
                    "enc:o:u1:t:mac-1:s-9",
                    "pf:o:u1",
                    "lk:o:u1",
                    "ent:o:u1",
                ] {
                    assert!(
                        b.get_dream_state(k).await.unwrap().is_none(),
                        "[{name}] {stage}：u1 的 dream_state 键 {k} 零残留"
                    );
                }
            }
            async fn assert_others(b: &Arc<dyn StoreBackend>, name: &str) {
                assert!(b.get_gen_cache("l0:o=u2:s=0:l=0").await.unwrap().is_some());
                assert!(
                    b.get_gen_cache("l0:o=u11:s=0:l=0").await.unwrap().is_some(),
                    "[{name}] 前缀边界 l0:o=u11 不误删"
                );
                for (k, v) in [
                    ("enc:o:u2", "7"),
                    ("pf:o:u2", "wm-u2"),
                    ("lk:o:u2", "wm-u2"),
                    ("ent:o:u2", "wm-u2"),
                    ("enc:o:u11", "9"),
                    ("pf:o:team:eng", "wm-team"),
                    ("lk:o:team:eng", "wm-team"),
                    ("ent:o:team:eng", "wm-team"),
                    ("decay_cursor", "01ABC"),
                ] {
                    assert_eq!(
                        b.get_dream_state(k).await.unwrap().as_deref(),
                        Some(v),
                        "[{name}] 他人/团队/非 per-owner 键 {k} 保留"
                    );
                }
            }
            seed_u1(b).await;
            b.set_gen_cache("l0:o=u11:s=0:l=0", r#"{"summary":"u11 摘要"}"#, "fp-3")
                .await
                .unwrap();
            b.set_gen_cache("l0:o=u2:s=0:l=0", r#"{"summary":"u2 摘要"}"#, "fp-4")
                .await
                .unwrap();
            b.set_dream_state("enc:o:u2", "7").await.unwrap();
            b.set_dream_state("pf:o:u2", "wm-u2").await.unwrap();
            b.set_dream_state("lk:o:u2", "wm-u2").await.unwrap();
            b.set_dream_state("ent:o:u2", "wm-u2").await.unwrap();
            b.set_dream_state("enc:o:u11", "9").await.unwrap();
            b.set_dream_state("pf:o:team:eng", "wm-team").await.unwrap();
            b.set_dream_state("lk:o:team:eng", "wm-team").await.unwrap();
            b.set_dream_state("ent:o:team:eng", "wm-team")
                .await
                .unwrap();
            b.set_dream_state("decay_cursor", "01ABC").await.unwrap();

            // memories 档即清（不分档）
            b.purge_user_data("u1", PurgeScope::Memories, "human:admin")
                .await
                .unwrap();
            assert_residue(b, name, "memories 档").await;
            assert_others(b, name).await;
            // full 档同清：重播种后再 purge 验证两档一致
            seed_u1(b).await;
            b.purge_user_data("u1", PurgeScope::Full, "human:admin")
                .await
                .unwrap();
            assert_residue(b, name, "full 档").await;
            assert_others(b, name).await;
            // 幂等重跑：零残留照旧、保留面不动
            b.purge_user_data("u1", PurgeScope::Memories, "human:admin")
                .await
                .unwrap();
            assert_residue(b, name, "幂等重跑").await;
            assert_others(b, name).await;
        }
    }

    /// gen_cache DAO 双后端等价：缺行 None → set → get 整行 → 同 key
    /// UPSERT 覆盖 → updated_at RFC3339 可解析。
    #[tokio::test]
    async fn gen_cache_roundtrip_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            assert!(
                b.get_gen_cache("l0:s=8:l=15").await.unwrap().is_none(),
                "[{name}] 缺行应 None"
            );
            b.set_gen_cache("l0:s=8:l=15", r#"{"summary":"摘要"}"#, "fp-1")
                .await
                .unwrap();
            let row = b.get_gen_cache("l0:s=8:l=15").await.unwrap().unwrap();
            assert_eq!(
                row.payload, r#"{"summary":"摘要"}"#,
                "[{name}] payload 原样"
            );
            assert_eq!(row.fingerprint, "fp-1", "[{name}] fingerprint");
            chrono::DateTime::parse_from_rfc3339(&row.updated_at)
                .unwrap_or_else(|e| panic!("[{name}] updated_at 应 RFC3339：{e}"));
            // 同 key UPSERT 覆盖（整行）
            b.set_gen_cache("l0:s=8:l=15", r#"{"summary":"新摘要"}"#, "fp-2")
                .await
                .unwrap();
            let row = b.get_gen_cache("l0:s=8:l=15").await.unwrap().unwrap();
            assert_eq!(
                row.payload, r#"{"summary":"新摘要"}"#,
                "[{name}] 覆盖 payload"
            );
            assert_eq!(row.fingerprint, "fp-2", "[{name}] 覆盖 fingerprint");
            // 其它 key 互不干扰
            assert!(
                b.get_gen_cache("l0:s=8:l=30").await.unwrap().is_none(),
                "[{name}] key 精确匹配"
            );
        }
    }

    // ---- M10-TA1：行级可见列表（SQL 谓词，双后端等价） ----

    /// 行级可见列表双后端等价（R-M10-1）：谓词 `(非 personal) ∪
    /// (personal:<me>) ∪ (显式 ACL 行)`；LIMIT/OFFSET 分页窗口在**过滤后**
    /// 的行集上取（分页精确）；SQL 谓词与 [`crate::backend::ScopeView`]
    /// 的内存版逐行一致；scope 参数与谓词正交组合。
    #[tokio::test]
    async fn list_memories_visible_equivalent_across_backends() {
        let h = harness().await;
        use crate::backend::ScopeView;
        for (name, b) in &h.cases {
            // alice 把自己的库显式分享给 bob（行覆盖 personal 默认私有）
            b.set_acl("personal:alice", "bob", Role::Reader)
                .await
                .unwrap();
            let scopes = [
                "personal:alice",
                "personal:alice",
                // M32: T1-I1 裁定锁（ACL 行不继承子树）：alice 把 base 库
                // 显式分享给 bob（上方 set_acl），她的**项目子 scope 行**
                // 不得因 base 行被连带可见——ACL 是显式授权面 fail-closed，
                // 自动继承会把 personal:alice 的授权静默扩散到未来所有
                // project 子树（授权面静默扩大更危险）；分享子树是显式动作
                // set_acl(personal:xxx:proj)
                "personal:alice:lingtai",
                "personal:bob",
                "personal:carol",
                // M32: 项目打标（spec §A1-2）——三段子 scope 随语料入集：
                // bob 的项目子树（bob 应可见）、carol 的项目子树（bob 不可见）
                "personal:bob:lingtai",
                "personal:carol:lingtai",
                // M32: T1 评审 Minor-1——前缀同名 owner 冒号定界：
                // personal:bob2 是独立 owner 的库而非 personal:bob 的
                // 子 scope，bob 不得因前缀相等误见
                "personal:bob2",
                "team:x",
                "team:ops",
            ];
            for (i, sc) in scopes.iter().enumerate() {
                let mut m = nm(&format!("可见谓词正文编号{i:02}：跨库过滤锚点"));
                m.scope = (*sc).to_string();
                b.add_memory(&m).await.unwrap();
            }

            // bob 视角：可见 = alice×2（显式行）+ 本人 + 本人项目子 scope
            // + team + global = 6 行；carol 的 personal（含其项目子树）无行
            // → 不可见
            let view = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
            let all = b
                .list_memories_visible(None, None, None, None, None, &view, 100, 0)
                .await
                .unwrap();
            let got: Vec<&str> = all.iter().map(|m| m.scope.as_str()).collect();
            assert_eq!(got.len(), 6, "[{name}] 可见行数（carol 及其子树过滤）");
            for s in [
                "personal:alice",
                "personal:bob",
                "personal:bob:lingtai",
                "team:x",
                "team:ops",
            ] {
                assert!(got.contains(&s), "[{name}] 应含 {s}");
            }
            assert!(
                !got.contains(&"personal:carol"),
                "[{name}] 无行他人 personal 不可见"
            );
            assert!(
                !got.contains(&"personal:carol:lingtai"),
                "[{name}] 无行他人项目子 scope 不可见"
            );
            // M32: T1-I1 锁定断言（R-M32-9）——bob 持 personal:alice base
            // 行 ACL（reader），alice 的项目子树行**仍不可见**：可见性谓词
            // 的 ACL 子查询按 scope 精确等值命中（内存版 r.scope == scope
            // 同口径），不沿子树继承——分享子树须显式 set_acl
            assert!(
                !got.contains(&"personal:alice:lingtai"),
                "[{name}] base ACL 行不继承子树（personal:alice:lingtai 不可见，分享子树须显式 set_acl）"
            );
            // M32: T1 评审 Minor-1——冒号定界锁（SQL 谓词与内存版同口径）：
            // personal:bob2 对 bob 不可见（子段须以 : 分隔，前缀相等不放宽）
            assert!(
                !got.contains(&"personal:bob2"),
                "[{name}] 前缀同名 owner（personal:bob2）不得误入 bob 可见集"
            );

            // 分页精确：limit/offset 窗口在过滤后的行集上取（三页拼回全量）
            let mut paged: Vec<String> = Vec::new();
            for off in [0u32, 2, 4, 6] {
                let page = b
                    .list_memories_visible(None, None, None, None, None, &view, 2, off)
                    .await
                    .unwrap();
                assert!(page.len() <= 2, "[{name}] 页宽不超 limit");
                paged.extend(page.into_iter().map(|m| m.id));
            }
            let full: Vec<String> = all.iter().map(|m| m.id.clone()).collect();
            assert_eq!(paged, full, "[{name}] 分页窗口 = 过滤后行集的连续切片");

            // SQL 谓词 vs 内存版逐行一致（R-M10-1 语义统一）
            let everything = b
                .list_memories(None, None, None, None, None, 100, 0)
                .await
                .unwrap();
            // M32: 语料入 personal:alice:lingtai（I1 裁定锁行）与
            // personal:bob2 → 全量 10 行（bob 可见集不变：alice 子树行被
            // base ACL 行的精确口径挡在外面）
            assert_eq!(everything.len(), 10, "[{name}] 全量（无过滤）");
            for m in &everything {
                assert_eq!(
                    all.iter().any(|v| v.id == m.id),
                    view.is_visible(&m.scope),
                    "[{name}] SQL 谓词与内存版对 scope {} 应一致",
                    m.scope
                );
            }

            // scope 参数与谓词正交组合（team 精确 + bob 可见）
            let team = b
                .list_memories_visible(
                    None,
                    None,
                    Some(&["team:x".to_string()][..]),
                    None,
                    None,
                    &view,
                    10,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(team.len(), 1, "[{name}] scope+谓词组合");

            // alice 视角（无 bob 行）：bob 的 personal（含项目子树）不可见，
            // 可见 = 本人×2 + 本人项目子 scope（M32 三段归首段 owner）+ team
            // + global = 5 行
            let alice_view =
                ScopeView::new("alice", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
            let a_all = b
                .list_memories_visible(None, None, None, None, None, &alice_view, 100, 0)
                .await
                .unwrap();
            assert_eq!(a_all.len(), 5, "[{name}] alice 视角可见行数");
            assert!(
                !a_all.iter().any(|m| m.scope == "personal:bob"),
                "[{name}] bob 的 personal 对 alice 不可见"
            );
            assert!(
                !a_all.iter().any(|m| m.scope == "personal:bob:lingtai"),
                "[{name}] bob 的项目子 scope 对 alice 不可见"
            );
            assert!(
                a_all.iter().any(|m| m.scope == "personal:alice:lingtai"),
                "[{name}] alice 的本人项目子 scope 可见（首段 owner 判主；与 bob 的 base ACL 不继承对照）"
            );

            // 状态过滤与谓词组合（nm 缺省 Pending；Active 集合下仅 team/global
            // 的 Active 播种……此处用 Pending 全量核对：10 行全 Pending）
            let pending = b
                .list_memories_visible(
                    None,
                    Some(&MemoryStatus::Pending),
                    None,
                    None,
                    None,
                    &view,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(pending.len(), 6, "[{name}] 状态+可见谓词组合");
        }
    }

    // ---- M11（R-M11-2）：scope 尾星前缀——列表/可见列表/knn 三面双后端等价 ----

    /// 前缀语料：team:eng 父+两子+兄弟 + personal:alice/bob + 向量（近邻
    /// 贴近查询的项在 team:ops、其余远查询）。scope 的模型校验字符集
    /// 收 ASCII（`NewMemory::validate`），字节窗=字符窗恒等；中文前缀的
    /// 字符窗语义由 [`crate::backend::ScopeSel::prefix_window_chars`]
    /// 单元测试锁定。
    async fn seed_prefix_corpus(b: &Arc<dyn StoreBackend>) {
        let scopes = [
            "team:eng",
            "team:eng:be",
            "team:eng:fe",
            "team:ops",
            "personal:alice",
            "personal:bob",
        ];
        for (i, sc) in scopes.iter().enumerate() {
            let mut m = nm(&format!("前缀等价正文编号{i:02}：跨后端锚点"));
            m.scope = (*sc).to_string();
            m.status = MemoryStatus::Active;
            let mem = b.add_memory(&m).await.unwrap();
            // team:ops 贴查询（会被前缀滤掉）、其余远查询（合格）
            let v: [f32; 2] = if *sc == "team:ops" {
                [0.9, 0.2]
            } else {
                [0.1, 0.99]
            };
            b.upsert_vector(&mem.id, 2, &v).await.unwrap();
        }
    }

    /// 双后端等价：`team:eng*` 列表命中父+子树；可见列表 + `personal:*`
    /// 前缀扩候选 + 行级逐行照判（bob 只见本人）；中文前缀 `团队:工程*`
    /// 命中子树（substr 字符窗语义）；knn 前缀滤近邻填充、召回子树合格；
    /// 纯星 Invalid。
    #[tokio::test]
    async fn scope_prefix_equivalent_across_backends() {
        let h = harness().await;
        use crate::backend::{KnnFilter, ScopeView};
        for (name, b) in &h.cases {
            seed_prefix_corpus(b).await;

            // 列表前缀：team:eng* = 父 + 两子（兄弟/中文/其他不命中）
            let got = b
                .list_memories(
                    None,
                    None,
                    Some(&["team:eng*".to_string()][..]),
                    None,
                    None,
                    100,
                    0,
                )
                .await
                .unwrap();
            let mut scopes: Vec<&str> = got.iter().map(|m| m.scope.as_str()).collect();
            scopes.sort_unstable();
            assert_eq!(
                scopes,
                vec!["team:eng", "team:eng:be", "team:eng:fe"],
                "[{name}] 列表前缀命中子树"
            );

            // 中文多字节前缀：scope 字符集校验收 ASCII，此处验证非法 scope
            // 造不进去（前缀路径不另开字符集口子）——多字节窗口语义由
            // ScopeSel::prefix_window_chars 单测锁定，不再在此重复。
            let mut bad = nm("非法 scope 正文");
            bad.scope = "团队:工程".to_string();
            let err = b.add_memory(&bad).await.unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "[{name}] 非 ASCII scope 应 Invalid：{err:#}"
            );

            // 精确（无星）零漂移
            let got = b
                .list_memories(
                    None,
                    None,
                    Some(&["team:eng".to_string()][..]),
                    None,
                    None,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(got.len(), 1, "[{name}] 无星精确等值");

            // 可见列表 + 前缀组合（preflight A2）：bob 视角 `personal:*`
            // ——前缀扩候选到 alice+bob，行级照判只见本人
            let view = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
            let got = b
                .list_memories_visible(
                    None,
                    None,
                    Some(&["personal:*".to_string()][..]),
                    None,
                    None,
                    &view,
                    100,
                    0,
                )
                .await
                .unwrap();
            let scopes: Vec<&str> = got.iter().map(|m| m.scope.as_str()).collect();
            assert_eq!(scopes, vec!["personal:bob"], "[{name}] 前缀+行级ACL组合");

            // knn 前缀：查询贴 team:ops（被滤），前缀 team:eng* 召回
            // team:eng 三条（合格子树）
            let f = KnnFilter {
                type_: None,
                scope: Some(vec!["team:eng*".into()]),
                statuses: vec![MemoryStatus::Active],
            };
            let hits = b.knn(&[0.9f32, 0.2], 5, &f).await.unwrap();
            let mut scopes: Vec<String> = Vec::new();
            for (id, _) in &hits {
                if let Some(m) = b.get_memory_quiet(id).await.unwrap() {
                    scopes.push(m.scope.clone());
                }
            }
            scopes.sort();
            scopes.dedup();
            assert_eq!(
                scopes,
                vec![
                    "team:eng".to_string(),
                    "team:eng:be".to_string(),
                    "team:eng:fe".to_string()
                ],
                "[{name}] knn 前缀候选同语义"
            );

            // 纯星 → Invalid（两后端同 400 语义）
            let err = b
                .list_memories(None, None, Some(&["*".to_string()][..]), None, None, 10, 0)
                .await
                .unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "[{name}] 纯星应 Invalid：{err:#}"
            );
            let err = b
                .knn(
                    &[0.9f32, 0.2],
                    3,
                    &KnnFilter {
                        type_: None,
                        scope: Some(vec!["*".into()]),
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "[{name}] knn 纯星应 Invalid：{err:#}"
            );
        }
    }

    // ---- M62（R-M62-4）：type/scope 多值——列表 SQL / knn / tantivy 三面双后端等价 ----

    /// 多值语料播种（两库同序，经门面写入同步进 tantivy 索引）：4 条记忆
    /// type/scope 交错——episodic/team:a、semantic/team:b:c、procedural/
    /// project:x、feedback/personal:hjx（全 Active、正文同含锚点词「连接」，
    /// created_at 行间 2ms 错开备用），逐条挂 2 维贴近查询的向量（knn 面
    /// 全候选可达）。scope 是跨后端可比键（两库各自生成 ULID），返回
    /// id → scope 映射。
    async fn seed_m62_corpus(lt: &Lingtai) -> std::collections::HashMap<String, String> {
        let plan = [
            (MemoryType::Episodic, "team:a"),
            (MemoryType::Semantic, "team:b:c"),
            (MemoryType::Procedural, "project:x"),
            (MemoryType::Feedback, "personal:hjx"),
        ];
        let mut id2scope = std::collections::HashMap::new();
        for (i, (t, sc)) in plan.iter().enumerate() {
            let mem = lt
                .add(m16m(
                    &format!("多值过滤连接正文编号{i:02}，内容互异"),
                    t.clone(),
                    MemoryStatus::Active,
                    sc,
                    None,
                ))
                .await
                .unwrap();
            lt.store
                .upsert_vector(&mem.id, 2, &[0.1, 0.99])
                .await
                .unwrap();
            id2scope.insert(mem.id, (*sc).to_string());
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        id2scope
    }

    /// 命中 id 集 → scope 键集（升序去重）——跨后端/跨面只比集合，
    /// 不比 BM25 分数与顺序（R-M16-3 集合级口径沿袭）。
    fn m62_scope_keys<I: IntoIterator<Item = String>>(
        id2scope: &std::collections::HashMap<String, String>,
        ids: I,
    ) -> Vec<String> {
        let mut v: Vec<String> = ids
            .into_iter()
            .map(|id| id2scope.get(&id).cloned().unwrap_or_default())
            .collect();
        v.sort();
        v.dedup();
        v
    }

    /// M62（R-M62-4）：type 多值 IN——字段内 OR（命中 = 两单值命中集之并，
    /// 不含列表外类型）；跨字段 AND 不变。等价三面：列表 SQL 直查（IN
    /// 下推）/ knn pre-filter / tantivy 逃生舱（harness 两 case 即 sqlite
    /// 全链路与 PG tantivy 逃生舱）；pg_search 主路径段在 harness 持
    /// [`PG_GUARD`] 窗口内以 unguarded 副本并存（R2 修复，单锁生命周期）。
    #[tokio::test]
    async fn search_type_multi_value_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let types_multi = [MemoryType::Episodic, MemoryType::Semantic];
            let expect = vec!["team:a".to_string(), "team:b:c".to_string()];

            // tantivy 面（无 embedder 的 hybrid = 纯 BM25 → 本地 tantivy
            // collector 的 OR-of-list）+ 单值零漂移锚（多值 = 两单值之并）
            for (types, want) in [
                (types_multi.to_vec(), expect.clone()),
                (vec![MemoryType::Episodic], vec!["team:a".to_string()]),
                (vec![MemoryType::Semantic], vec!["team:b:c".to_string()]),
            ] {
                let f = MemFilter {
                    type_: Some(types),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy type 过滤命中集"
                );
            }

            // 列表 SQL 直查面（type IN 下推，与 tantivy 同集合）
            let rows = b
                .list_memories(Some(&types_multi[..]), None, None, None, None, 100, 0)
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL type IN 命中集"
            );

            // knn pre-filter 面（KnnFilter type 集合成员）
            let hits = b
                .knn(
                    &[0.1f32, 0.99],
                    10,
                    &KnnFilter {
                        type_: Some(types_multi.to_vec()),
                        scope: None,
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.into_iter().map(|(id, _)| id)),
                expect,
                "[{name}] knn type 多值命中集"
            );
        }
        // pg_search 主路径（skip-if-missing）：同语料同过滤，命中集与
        // tantivy 面一致。R2 修复——harness 持 PG_GUARD 窗口内 unguarded
        // 副本连接（不二次取锁不自死锁、不取实例级 advisory lock，与持锁
        // harness store 同实例并存 = 单锁生命周期）；PG_DSN 未设的
        // pgsearch-only 形态本测试未持锁，回落自带锁的 pgsearch_only。
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                type_: Some(vec![MemoryType::Episodic, MemoryType::Semantic]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string(), "team:b:c".to_string()],
                "pg_search 主路径 type 多值命中集"
            );
        }
    }

    /// M62：scope 多段（一精确一尾星前缀）OR 等价——命中 = 精确段命中 ∪
    /// 前缀段命中（段间去重）；三面同测试一（pg_search 段 harness 窗口
    /// 内并存，R2 同因）。
    #[tokio::test]
    async fn search_scope_multi_segment_or_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            // [team:a, team:*]：精确段 {team:a} ∪ 前缀段 {team:a, team:b:c}
            // = {team:a, team:b:c}（team:a 双段命中只计一次）
            let segs_multi = vec!["team:a".to_string(), "team:*".to_string()];
            let expect = vec!["team:a".to_string(), "team:b:c".to_string()];

            // tantivy 面 + 单段零漂移锚（多段 = 两单段之并）
            for (segs, want) in [
                (segs_multi.clone(), expect.clone()),
                (vec!["team:a".to_string()], vec!["team:a".to_string()]),
                (
                    vec!["team:*".to_string()],
                    vec!["team:a".to_string(), "team:b:c".to_string()],
                ),
            ] {
                let f = MemFilter {
                    scope: Some(segs),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy scope 多段命中集"
                );
            }

            // 列表 SQL 直查面（OR-of-段 下推）
            let rows = b
                .list_memories(None, None, Some(&segs_multi[..]), None, None, 100, 0)
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL scope 多段命中集"
            );

            // knn pre-filter 面
            let hits = b
                .knn(
                    &[0.1f32, 0.99],
                    10,
                    &KnnFilter {
                        type_: None,
                        scope: Some(segs_multi.clone()),
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.into_iter().map(|(id, _)| id)),
                expect,
                "[{name}] knn scope 多段命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同测试一注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                scope: Some(vec!["team:a".to_string(), "team:*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string(), "team:b:c".to_string()],
                "pg_search 主路径 scope 多段命中集"
            );
        }
    }

    /// M62：type 多值 × scope 多段交叉 AND——命中 = 两字段各自并集的
    /// 交集：type=[episodic,semantic]（{team:a,team:b:c}）× scope=
    /// [team:a,project:*]（{team:a,project:x}）→ {team:a}。
    /// 三面同测试一（pg_search 段 harness 窗口内并存，R2 同因）。
    #[tokio::test]
    async fn search_type_and_scope_multi_value_cross_and() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let types_multi = [MemoryType::Episodic, MemoryType::Semantic];
            let segs_multi = vec!["team:a".to_string(), "project:*".to_string()];
            let expect = vec!["team:a".to_string()];

            // tantivy 面（字段内 OR × 跨字段 AND）
            let f = MemFilter {
                type_: Some(types_multi.to_vec()),
                scope: Some(segs_multi.clone()),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                expect,
                "[{name}] tantivy 交叉 AND 命中集"
            );

            // 列表 SQL 直查面
            let rows = b
                .list_memories(
                    Some(&types_multi[..]),
                    None,
                    Some(&segs_multi[..]),
                    None,
                    None,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL 交叉 AND 命中集"
            );

            // knn pre-filter 面
            let hits = b
                .knn(
                    &[0.1f32, 0.99],
                    10,
                    &KnnFilter {
                        type_: Some(types_multi.to_vec()),
                        scope: Some(segs_multi.clone()),
                        statuses: vec![MemoryStatus::Active],
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.into_iter().map(|(id, _)| id)),
                expect,
                "[{name}] knn 交叉 AND 命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同测试一注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                type_: Some(vec![MemoryType::Episodic, MemoryType::Semantic]),
                scope: Some(vec!["team:a".to_string(), "project:*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string()],
                "pg_search 主路径交叉 AND 命中集"
            );
        }
    }

    /// M62（T1 审查 minor-1 收口）：**空列表恒假锁测**——`MemFilter`/
    /// `KnnFilter` 携 `Some(vec![])`（type 或 scope）时三路（列表 SQL 直查
    /// / tantivy / knn）断言零命中，与 `None`（不过滤）的区分被测试锁定。
    /// 公开面（REST/MCP）解析层空段 400 不可达此形态（serve Task 2 起），
    /// 本测锁的是 core 契约本身（诚实 IN 空集语义）。pg_search 主路径段
    /// 在 harness 持 [`PG_GUARD`] 窗口内以 unguarded 副本并存（R2 修复，
    /// 同前三条 M62 测试）。
    #[tokio::test]
    async fn search_empty_list_filter_matches_nothing_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;

            // tantivy 面（无 embedder 的 hybrid = 纯 BM25 → collector 的
            // 空子句 BooleanQuery = 零命中）
            for (label, f) in [
                (
                    "type",
                    MemFilter {
                        type_: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
                (
                    "scope",
                    MemFilter {
                        scope: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
            ] {
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert!(hits.is_empty(), "[{name}] tantivy {label} 空列表恒假");
            }

            // 列表 SQL 直查面（sqlite `0` / pg `false` 恒假子句）
            for (label, types, scopes) in [
                ("type", Some(&[][..] as &[MemoryType]), None),
                ("scope", None, Some(&[][..] as &[String])),
            ] {
                let rows = b
                    .list_memories(types, None, scopes, None, None, 100, 0)
                    .await
                    .unwrap();
                assert!(rows.is_empty(), "[{name}] 列表 SQL {label} 空列表恒假");
            }

            // knn pre-filter 面
            for (label, kf) in [
                (
                    "type",
                    KnnFilter {
                        type_: Some(vec![]),
                        scope: None,
                        statuses: vec![MemoryStatus::Active],
                    },
                ),
                (
                    "scope",
                    KnnFilter {
                        type_: None,
                        scope: Some(vec![]),
                        statuses: vec![MemoryStatus::Active],
                    },
                ),
            ] {
                let hits = b.knn(&[0.1f32, 0.99], 10, &kf).await.unwrap();
                assert!(hits.is_empty(), "[{name}] knn {label} 空列表恒假");
            }
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同测试一注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;
            for (label, f) in [
                (
                    "type",
                    MemFilter {
                        type_: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
                (
                    "scope",
                    MemFilter {
                        scope: Some(vec![]),
                        ..MemFilter::default()
                    },
                ),
            ] {
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert!(hits.is_empty(), "pg_search 主路径 {label} 空列表恒假");
            }
        }
    }

    // ---- M86 A7（M62 复合过滤补排除）：not_type/not_scope 布尔 NOT——
    //      双后端等价（语料与集合级口径沿 M62 形态；knn 前置不扩展
    //      KnnFilter，向量候选经融合管线候选面后滤，故无 knn 直查段）----

    /// A7：not_type 排除——命中集 = 无 NOT 基线减去排除 type 的命中
    /// （排除后命中集缩）；`Some(vec![])` 否定空集 = 恒不排除（与正面
    /// 空列表恒假互为镜像的诚实语义锚）。三面沿 M62 形态：tantivy 面
    /// （无 embedder 的 hybrid = 纯 BM25）+ 列表 SQL 直查面（NOT IN
    /// 下推）；pg_search 主路径段在 harness 持 [`PG_GUARD`] 窗口内以
    /// unguarded 副本并存（R2 同因）。
    #[tokio::test]
    async fn search_not_type_exclusion_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let not_types = [MemoryType::Episodic];
            // 排除 episodic → {team:b:c, project:x, personal:hjx}
            let expect = vec![
                "personal:hjx".to_string(),
                "project:x".to_string(),
                "team:b:c".to_string(),
            ];

            // tantivy 面 + 否定空集恒不排除锚（= 无 NOT 基线全量 4 条）
            for (not_types, want) in [
                (Some(not_types.to_vec()), expect.clone()),
                (
                    None,
                    vec![
                        "personal:hjx".to_string(),
                        "project:x".to_string(),
                        "team:a".to_string(),
                        "team:b:c".to_string(),
                    ],
                ),
                (
                    Some(vec![]),
                    vec![
                        "personal:hjx".to_string(),
                        "project:x".to_string(),
                        "team:a".to_string(),
                        "team:b:c".to_string(),
                    ],
                ),
            ] {
                let f = MemFilter {
                    not_type: not_types.clone(),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy not_type 排除命中集（not_type={not_types:?}）"
                );
            }

            // 列表 SQL 直查面（type NOT IN 下推，与 tantivy 同集合）
            let rows = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    Some(&not_types[..]),
                    None,
                    None,
                    None,
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL type NOT IN 命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2：harness 窗口内 unguarded
        // 副本并存；pgsearch-only 形态回落自带锁——同 M62 注记）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                not_type: Some(vec![MemoryType::Episodic]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec![
                    "personal:hjx".to_string(),
                    "project:x".to_string(),
                    "team:b:c".to_string(),
                ],
                "pg_search 主路径 not_type 排除命中集"
            );
        }
    }

    /// A7：not_scope 段星排除——段语法与正面 scope 完全一致（尾星前缀
    /// 递归排除子树 / 精确段排除单点）；三面同测试一。
    #[tokio::test]
    async fn search_not_scope_star_segment_exclusion_equivalent_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            // 前缀段 team:* 排除整个 team 子树；精确段 personal:hjx 排除单点
            let star_segs = vec!["team:*".to_string()];
            let star_expect = vec!["personal:hjx".to_string(), "project:x".to_string()];
            let exact_segs = vec!["personal:hjx".to_string()];
            let exact_expect = vec![
                "project:x".to_string(),
                "team:a".to_string(),
                "team:b:c".to_string(),
            ];

            // tantivy 面
            for (segs, want) in [
                (star_segs.clone(), star_expect.clone()),
                (exact_segs.clone(), exact_expect.clone()),
            ] {
                let f = MemFilter {
                    not_scope: Some(segs),
                    ..MemFilter::default()
                };
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert_eq!(
                    m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                    want,
                    "[{name}] tantivy not_scope 段星排除命中集"
                );
            }

            // 列表 SQL 直查面（NOT (scope = ? OR substr(…) = ? …) 下推）
            let rows = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    Some(&star_segs[..]),
                    None,
                    None,
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                star_expect,
                "[{name}] 列表 SQL not_scope 前缀段排除命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2 同因）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                not_scope: Some(vec!["team:*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["personal:hjx".to_string(), "project:x".to_string(),],
                "pg_search 主路径 not_scope 段星排除命中集"
            );
        }
    }

    /// A7：正面 + 负面组合——NOT 与正面过滤跨字段 AND：type=[episodic,
    /// semantic]（{team:a,team:b:c}）× not_scope=[team:b*] → {team:a}；
    /// type=[episodic,semantic,procedural] × not_type=[procedural] →
    /// {team:a,team:b:c}（负面 type 排除不掉正面 type 未含的行——组合
    /// 是先正面后否定的交集语义）。三面同测试一。
    #[tokio::test]
    async fn search_positive_and_not_filters_combined_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let types_pos = [MemoryType::Episodic, MemoryType::Semantic];
            let not_scope_segs = vec!["team:b*".to_string()];
            let expect = vec!["team:a".to_string()];

            // tantivy 面（正面 type 字段内 OR × NOT 跨字段 AND）
            let f = MemFilter {
                type_: Some(types_pos.to_vec()),
                not_scope: Some(not_scope_segs.clone()),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                expect,
                "[{name}] tantivy 正面×NOT 组合命中集"
            );

            // 列表 SQL 直查面
            let rows = b
                .list_memories_ranged(
                    Some(&types_pos[..]),
                    None,
                    None,
                    None,
                    Some(&not_scope_segs[..]),
                    None,
                    None,
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, rows.into_iter().map(|m| m.id)),
                expect,
                "[{name}] 列表 SQL 正面×NOT 组合命中集"
            );

            // 正面 type 多值 × not_type（负面只作用于正面并集内）
            let f = MemFilter {
                type_: Some(vec![
                    MemoryType::Episodic,
                    MemoryType::Semantic,
                    MemoryType::Procedural,
                ]),
                not_type: Some(vec![MemoryType::Procedural]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string(), "team:b:c".to_string()],
                "[{name}] tantivy 正面 type × not_type 组合命中集"
            );
        }
        // pg_search 主路径（skip-if-missing，R2 同因）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let id2scope = seed_m62_corpus(&lt).await;
            let f = MemFilter {
                type_: Some(vec![MemoryType::Episodic, MemoryType::Semantic]),
                not_scope: Some(vec!["team:b*".to_string()]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert_eq!(
                m62_scope_keys(&id2scope, hits.iter().map(|h| h.id.clone())),
                vec!["team:a".to_string()],
                "pg_search 主路径正面×NOT 组合命中集"
            );
        }
    }

    /// A7：全排空结果——not_type 覆盖语料全部 type / not_scope 段覆盖
    /// 全部 scope 子树 → 两面（tantivy / 列表 SQL）皆空（spec 记档：
    /// 极端全排场景结果为空属预期语义）。三面同测试一（knn 面不扩展，
    /// 无 knn 段）。
    #[tokio::test]
    async fn search_not_filter_excluding_all_yields_empty_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;
            let all_types = [
                MemoryType::Episodic,
                MemoryType::Semantic,
                MemoryType::Procedural,
                MemoryType::Feedback,
            ];
            let all_scope_segs = vec![
                "team:*".to_string(),
                "project:*".to_string(),
                "personal:*".to_string(),
            ];

            // tantivy 面（两路全排形态）
            for (label, f) in [
                (
                    "not_type 全排",
                    MemFilter {
                        not_type: Some(all_types.to_vec()),
                        ..MemFilter::default()
                    },
                ),
                (
                    "not_scope 全排",
                    MemFilter {
                        not_scope: Some(all_scope_segs.clone()),
                        ..MemFilter::default()
                    },
                ),
            ] {
                let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
                assert!(hits.is_empty(), "[{name}] tantivy {label}应空结果");
            }

            // 列表 SQL 直查面
            for (label, not_types, not_scopes) in [
                ("not_type 全排", Some(&all_types[..] as &[MemoryType]), None),
                (
                    "not_scope 全排",
                    None,
                    Some(&all_scope_segs[..] as &[String]),
                ),
            ] {
                let rows = b
                    .list_memories_ranged(
                        None, None, None, not_types, not_scopes, None, None, false, 100, 0,
                    )
                    .await
                    .unwrap();
                assert!(rows.is_empty(), "[{name}] 列表 SQL {label}应空结果");
            }
        }
        // pg_search 主路径（skip-if-missing，R2 同因）
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            seed_m62_corpus(&lt).await;
            let f = MemFilter {
                not_type: Some(vec![
                    MemoryType::Episodic,
                    MemoryType::Semantic,
                    MemoryType::Procedural,
                    MemoryType::Feedback,
                ]),
                ..MemFilter::default()
            };
            let hits = lt.hybrid_search("连接", &f, 10).await.unwrap();
            assert!(hits.is_empty(), "pg_search 主路径 not_type 全排应空结果");
        }
    }

    // ---- M13（spec §12.9-1）：created_at 时间区间（双后端，trait 面） ----

    /// 时间语料播种（双后端同序）：按插入序落 5 条——a(team:eng:be/
    /// active)、b(team:ops/active)、c(personal:alice/active)、d
    /// (personal:bob/active)、e(team:eng:be/pending)；行间 sleep 2ms
    /// （PG µs 精度下确定性分隔），返回 (tag, id, created_at) 按插入序，
    /// 插入序 = created_at 严格升序作前置断言。
    async fn seed_time_corpus(b: &Arc<dyn StoreBackend>) -> Vec<(char, String, String)> {
        let plan = [
            ('a', "team:eng:be", MemoryStatus::Active),
            ('b', "team:ops", MemoryStatus::Active),
            ('c', "personal:alice", MemoryStatus::Active),
            ('d', "personal:bob", MemoryStatus::Active),
            ('e', "team:eng:be", MemoryStatus::Pending),
        ];
        let mut out = Vec::new();
        for (tag, sc, st) in plan {
            let mut m = nm(&format!("时间等价正文{tag}"));
            m.scope = sc.to_string();
            m.status = st;
            let mem = b.add_memory(&m).await.unwrap();
            out.push((tag, mem.id, mem.created_at));
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        for w in out.windows(2) {
            assert!(w[0].2 < w[1].2, "前置：插入序 = created_at 严格升序");
        }
        out
    }

    /// 双后端各按自身行取界（序数边界）：闭区间两端恰好命中、+08:00 与
    /// Z 同时刻同结果集、分页精确、与 scope 前缀/status/行级 ACL 的 AND
    /// 组合。严格同数据同参数的跨后端等价由
    /// [`time_range_strict_same_data_same_params`] 锁定。
    #[tokio::test]
    async fn time_range_closed_boundaries_combinations_across_backends() {
        use crate::backend::{ScopeView, TimeRange};
        let h = harness().await;
        for (name, b) in &h.cases {
            let seed = seed_time_corpus(b).await;
            let created_of = |tag: char| -> String {
                seed.iter().find(|(t, _, _)| *t == tag).unwrap().2.clone()
            };
            let tags_of = |ms: &[Memory]| -> Vec<char> {
                let mut v: Vec<char> = ms
                    .iter()
                    .map(|m| seed.iter().find(|(_, id, _)| *id == m.id).unwrap().0)
                    .collect();
                v.sort_unstable();
                v
            };

            // since = b 的 created_at：闭下界恰好命中 b（a 更早被剔）
            let r = TimeRange::parse_opt(Some(created_of('b').as_str()), None)
                .unwrap()
                .unwrap();
            let got = b
                .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 100, 0)
                .await
                .unwrap();
            assert_eq!(
                tags_of(&got),
                vec!['b', 'c', 'd', 'e'],
                "[{name}] since 闭下界恰好命中"
            );

            // until = b 的 created_at：闭上界恰好命中 b
            let r_until = TimeRange::parse_opt(None, Some(created_of('b').as_str()))
                .unwrap()
                .unwrap();
            let got = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&r_until),
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                tags_of(&got),
                vec!['a', 'b'],
                "[{name}] until 闭上界恰好命中"
            );

            // 跨时区等价：b 时刻的 +08:00 表达 → 同一结果集
            let cst = chrono::DateTime::parse_from_rfc3339(&created_of('b'))
                .unwrap()
                .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
            assert!(cst.ends_with("+08:00"), "[{name}] 前置：+08:00 形态");
            let r_cst = TimeRange::parse_opt(Some(cst.as_str()), None)
                .unwrap()
                .unwrap();
            let got_cst = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&r_cst),
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            let got_z = b
                .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 100, 0)
                .await
                .unwrap();
            assert_eq!(
                tags_of(&got_cst),
                tags_of(&got_z),
                "[{name}] +08:00 与 Z 同时刻同结果集"
            );

            // 分页精确：since=b 行集按 modified_at DESC = [e,d,c,b]，
            // limit=2 offset=1 → {c,d}
            let got = b
                .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 2, 1)
                .await
                .unwrap();
            assert_eq!(
                tags_of(&got),
                vec!['c', 'd'],
                "[{name}] 时间过滤下的分页窗口"
            );

            // 组合：scope 前缀 + since（team:eng* 子树内 ≥b 只剩 e）
            let got = b
                .list_memories_ranged(
                    None,
                    None,
                    Some(&["team:eng*".to_string()][..]),
                    None,
                    None,
                    None,
                    Some(&r),
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(tags_of(&got), vec!['e'], "[{name}] 前缀 + 时间 AND");
            // 组合：+ status=Active → e 是 pending → 空
            let got = b
                .list_memories_ranged(
                    None,
                    Some(&MemoryStatus::Active),
                    Some(&["team:eng*".to_string()][..]),
                    None,
                    None,
                    None,
                    Some(&r),
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert!(got.is_empty(), "[{name}] 前缀 + Active + 时间 AND");
            // 组合：行级 ACL（bob 视角）+ since → c(personal:alice) 不可见
            let view = ScopeView::new("bob", b.list_acl().await.unwrap(), Vec::new(), Vec::new());
            let got = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&view),
                    Some(&r),
                    false,
                    100,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                tags_of(&got),
                vec!['b', 'd', 'e'],
                "[{name}] 行级 ACL + 时间 AND"
            );
        }
    }

    /// **同数据同参数同结果集**（双后端等价的严格形态）：两库各播 4 行
    /// 后把 created_at/modified_at 钉到**同一定值序列**（直接 SQL，
    /// µs 对齐形态——PG TIMESTAMPTZ 精度；sqlite 读回同串），同一
    /// TimeRange 参数下断言**逐位相同**的结果序列（含 +08:00 形态参数
    /// 与 Z 形态参数同结果）。
    #[tokio::test]
    async fn time_range_strict_same_data_same_params() {
        use crate::backend::TimeRange;
        // 定值序列（µs 对齐；modified_at 同值 → 结果序由 id ASC 次序键定）
        let pins = [
            ('a', "2026-11-10T00:00:00.000000000Z"),
            ('b', "2026-11-11T12:00:00.000000000Z"),
            ('c', "2026-11-12T00:00:00.000000000Z"),
            ('d', "2026-11-13T00:00:00.000000000Z"),
        ];

        // sqlite：自建库（in-module 私有字段直访钉值）
        {
            let dir = tempfile::tempdir().unwrap();
            let s = SqliteStore::open_with_dims(&dir.path().join("l.db"), 2).unwrap();
            let mut ids: Vec<(char, String)> = Vec::new();
            for (tag, _) in pins {
                let mut m = nm(&format!("严格等价正文{tag}"));
                m.status = MemoryStatus::Active;
                let mem = s.add_memory(&m).unwrap();
                ids.push((tag, mem.id));
            }
            // 钉值走旁路连接（SqliteStore.inner 对 pg 模块私有；WAL 态
            // 多连接并发写合法，store 空闲无锁竞争）
            {
                let conn = rusqlite::Connection::open(dir.path().join("l.db")).unwrap();
                for (tag, ts) in pins.iter() {
                    let id = &ids.iter().find(|(t, _)| t == tag).unwrap().1;
                    conn.execute(
                        "UPDATE memories SET created_at = ?1, modified_at = ?1 WHERE id = ?2",
                        rusqlite::params![ts, id],
                    )
                    .unwrap();
                }
            }
            let b = std::sync::Arc::new(s) as std::sync::Arc<dyn StoreBackend>;
            // since=b until=c（闭区间）→ {b,c}，序 = id ASC = 插入序
            let r = TimeRange::parse_opt(
                Some("2026-11-11T12:00:00.000000000Z"),
                Some("2026-11-12T00:00:00.000000000Z"),
            )
            .unwrap()
            .unwrap();
            let got = b
                .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 10, 0)
                .await
                .unwrap();
            let seq: Vec<String> = got.iter().map(|m| m.id.clone()).collect();
            // 序 = modified_at DESC（钉值 c 晚于 b → c 在前）
            let expect: Vec<String> = ['c', 'b']
                .iter()
                .map(|t| ids.iter().find(|(g, _)| g == t).unwrap().1.clone())
                .collect();
            assert_eq!(seq, expect, "[sqlite] 闭区间 {{b..=c}} 逐位一致");
            // 读回钉值无损（sqlite 串形态原样；got[0] = c，DESC 序首位）
            assert_eq!(got[0].created_at, "2026-11-12T00:00:00.000000000Z");
        }

        // pg：pg_only（未设 DSN → 本用例跳过 PG 侧，sqlite 侧已断言）
        if let Some(case) = pg_only().await {
            let pg = &case.store;
            let mut ids: Vec<(char, String)> = Vec::new();
            for (tag, _) in pins {
                let mut m = nm(&format!("严格等价正文{tag}"));
                m.status = MemoryStatus::Active;
                let mem = pg.add_memory(&m).await.unwrap();
                ids.push((tag, mem.id));
            }
            for (tag, ts) in pins.iter() {
                let id = &ids.iter().find(|(t, _)| t == tag).unwrap().1;
                sqlx::query(
                    "UPDATE memories SET created_at = $1::timestamptz, modified_at = $1::timestamptz WHERE id = $2",
                )
                    .bind(ts)
                    .bind(id)
                    .execute(&pg.pool)
                    .await
                    .unwrap();
            }
            let b = std::sync::Arc::new(pg.clone()) as std::sync::Arc<dyn StoreBackend>;
            // 同参数（Z 形态）
            let r = TimeRange::parse_opt(
                Some("2026-11-11T12:00:00.000000000Z"),
                Some("2026-11-12T00:00:00.000000000Z"),
            )
            .unwrap()
            .unwrap();
            let got = b
                .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 10, 0)
                .await
                .unwrap();
            let seq: Vec<String> = got.iter().map(|m| m.id.clone()).collect();
            // 序 = modified_at DESC（钉值 c 晚于 b → c 在前；与 sqlite 同序）
            let expect: Vec<String> = ['c', 'b']
                .iter()
                .map(|t| ids.iter().find(|(g, _)| g == t).unwrap().1.clone())
                .collect();
            assert_eq!(seq, expect, "[pg] 闭区间 {{b..=c}} 逐位一致");
            // 同参数（+08:00 形态，b+8h=20:00+08:00）→ 同结果
            let r_cst = TimeRange::parse_opt(
                Some("2026-11-11T20:00:00.000000000+08:00"),
                Some("2026-11-12T08:00:00.000000000+08:00"),
            )
            .unwrap()
            .unwrap();
            let got_cst = b
                .list_memories_ranged(
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&r_cst),
                    false,
                    10,
                    0,
                )
                .await
                .unwrap();
            assert_eq!(
                got_cst.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                seq,
                "[pg] +08:00 与 Z 同时刻同结果集"
            );
            // 读回钉值（PG µs 精度 → 定宽纳秒串同值，µs 对齐无损；c 在 DESC 首）
            assert_eq!(got[0].created_at, "2026-11-12T00:00:00.000000000Z");
        }
    }

    /// R1（亚 µs 下界跨后端一致，fix 回合）：钉一行在整 µs（两后端同值
    /// 同向量），since = 行 + 789ns——sqlx 对 `DateTime` 的 floor 编码曾使
    /// PG 的 SQL 路误含该行（sqlite 字典序正确排除，PG 内部 knn（含）与
    /// BM25 retain（不含）也互不一致）；`since_dt` 的 µs 向上取整后列表
    /// 与 knn、两后端同判排除。对照组：since = 行原值（µs 对齐闭区间恰好
    /// 命中）、until = 行 - 789ns（floor 收紧上界与字典序同向，同排除）。
    async fn sub_us_checks(b: &Arc<dyn StoreBackend>, row_id: &str, name: &str) {
        use crate::backend::{KnnFilter, TimeRange};
        const PIN: &str = "2026-11-18T00:00:00.000000000Z";
        const SINCE_ABOVE: &str = "2026-11-18T00:00:00.000000789Z";
        const UNTIL_BELOW: &str = "2026-11-17T23:59:59.999999211Z";

        // 列表：since = 行 + 789ns → 空（R1 修复的分歧点）
        let r = TimeRange::parse_opt(Some(SINCE_ABOVE), None)
            .unwrap()
            .unwrap();
        let got = b
            .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 10, 0)
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] since=行+789ns 应排除：{got:?}");

        // +08:00 形态同判（归一同串 → 同一绑定值）
        let r = TimeRange::parse_opt(Some("2026-11-18T08:00:00.000000789+08:00"), None)
            .unwrap()
            .unwrap();
        let got = b
            .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 10, 0)
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] +08:00 形态同判排除");

        // 对照：since = 行原值（µs 对齐）→ 闭区间恰好命中
        let r = TimeRange::parse_opt(Some(PIN), None).unwrap().unwrap();
        let got = b
            .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 10, 0)
            .await
            .unwrap();
        assert_eq!(got.len(), 1, "[{name}] µs 对齐闭下界恰好命中");
        assert_eq!(got[0].id, row_id);

        // knn：since = 行 + 789ns → 空（SQL 下推路与列表同判）
        let f = KnnFilter::visible();
        let r = TimeRange::parse_opt(Some(SINCE_ABOVE), None)
            .unwrap()
            .unwrap();
        let hits = b
            .knn_ranged(&[0.1f32, 0.99], 1, &f, Some(&r))
            .await
            .unwrap();
        assert!(hits.is_empty(), "[{name}] knn 同判排除：{hits:?}");
        // 对照：since = 行原值 → 召回
        let r = TimeRange::parse_opt(Some(PIN), None).unwrap().unwrap();
        let hits = b
            .knn_ranged(&[0.1f32, 0.99], 1, &f, Some(&r))
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![row_id],
            "[{name}] µs 对齐闭下界 knn 命中"
        );

        // until = 行 - 789ns → 空（floor 收紧上界与字典序同向，
        // 两后端本就一致——不取整的对照组）
        let r = TimeRange::parse_opt(None, Some(UNTIL_BELOW))
            .unwrap()
            .unwrap();
        let got = b
            .list_memories_ranged(None, None, None, None, None, None, Some(&r), false, 10, 0)
            .await
            .unwrap();
        assert!(got.is_empty(), "[{name}] until=行-789ns 同判排除");
    }

    #[tokio::test]
    async fn time_range_sub_microsecond_since_consistent_across_backends() {
        // sqlite：自建库 + 旁路连接钉整 µs + 向量
        {
            let dir = tempfile::tempdir().unwrap();
            let s = SqliteStore::open_with_dims(&dir.path().join("l.db"), 2).unwrap();
            let mut m = nm("亚微秒等价正文甲");
            m.status = MemoryStatus::Active;
            let row = s.add_memory(&m).unwrap();
            let conn = rusqlite::Connection::open(dir.path().join("l.db")).unwrap();
            conn.execute(
                "UPDATE memories SET created_at = ?1, modified_at = ?1 WHERE id = ?2",
                rusqlite::params!["2026-11-18T00:00:00.000000000Z", row.id],
            )
            .unwrap();
            drop(conn);
            s.upsert_vector(&row.id, 2, &[0.1, 0.99]).unwrap();
            sub_us_checks(
                &(std::sync::Arc::new(s) as Arc<dyn StoreBackend>),
                &row.id,
                "sqlite",
            )
            .await;
        }
        // pg：pg_only + 同钉值同向量
        if let Some(case) = pg_only().await {
            let pg = &case.store;
            let mut m = nm("亚微秒等价正文甲");
            m.status = MemoryStatus::Active;
            let row = pg.add_memory(&m).await.unwrap();
            sqlx::query(
                "UPDATE memories SET created_at = $1::timestamptz, modified_at = $1::timestamptz WHERE id = $2",
            )
            .bind("2026-11-18T00:00:00.000000000Z")
            .bind(&row.id)
            .execute(&pg.pool)
            .await
            .unwrap();
            pg.upsert_vector(&row.id, 2, &[0.1, 0.99]).await.unwrap();
            sub_us_checks(
                &(std::sync::Arc::new(pg.clone()) as Arc<dyn StoreBackend>),
                &row.id,
                "pg",
            )
            .await;
        }
    }

    /// knn 时间过滤（双后端）：近邻填充早于 since、合格项晚于 since 且
    /// 向量更远——k=1 扩窗召回合格项（PG SQL 下推 BETWEEN 形 / sqlite
    /// 逐候选判定同语义）；until 早于一切 → 空；无区间零漂移。
    #[tokio::test]
    async fn time_range_knn_filters_across_backends() {
        use crate::backend::{KnnFilter, TimeRange};
        let h = harness().await;
        for (name, b) in &h.cases {
            let mut earliest = String::new();
            for i in 0..2 {
                let mut m = nm(&format!("knn 时间填充正文{i}"));
                m.status = MemoryStatus::Active;
                let mem = b.add_memory(&m).await.unwrap();
                if i == 0 {
                    earliest = mem.created_at.clone();
                }
                b.upsert_vector(&mem.id, 2, &[0.9, 0.2]).await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            let mut qual = nm("knn 时间合格正文：深夜运维");
            qual.status = MemoryStatus::Active;
            let qualified = b.add_memory(&qual).await.unwrap();
            b.upsert_vector(&qualified.id, 2, &[0.1, 0.99])
                .await
                .unwrap();

            let f = KnnFilter::visible();
            // since = 合格项 created_at：填充（更早）被剔，k=1 召回合格项
            let r = TimeRange::parse_opt(Some(qualified.created_at.as_str()), None)
                .unwrap()
                .unwrap();
            let hits = b.knn_ranged(&[0.9f32, 0.2], 1, &f, Some(&r)).await.unwrap();
            assert_eq!(
                hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
                vec![qualified.id.as_str()],
                "[{name}] 时间谓词剔填充、召回界内合格项"
            );

            // until = 最早行前 1 秒 → 空
            let before_all = (chrono::DateTime::parse_from_rfc3339(&earliest).unwrap()
                - chrono::TimeDelta::seconds(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
            let r = TimeRange::parse_opt(None, Some(before_all.as_str()))
                .unwrap()
                .unwrap();
            let hits = b.knn_ranged(&[0.9f32, 0.2], 3, &f, Some(&r)).await.unwrap();
            assert!(hits.is_empty(), "[{name}] 全行界外应空：{hits:?}");

            // 无区间零漂移：填充占前二，合格项不入 top-2
            let hits = b.knn(&[0.9f32, 0.2], 2, &f).await.unwrap();
            assert_eq!(hits.len(), 2, "[{name}]");
            assert!(
                !hits.iter().any(|(id, _)| *id == qualified.id),
                "[{name}] 无区间保持原语义"
            );
        }
    }

    /// M91 T1：transcripts 段向量三方法双后端等价——upsert 落段向量、
    /// KNN 余弦最近者居首（占位段行无 owner 元数据时任何 owner 可检，
    /// 见 [`StoreBackend::transcript_knn`] 的占位行语义）、delete 后无
    /// 命中。向量行以段 id 为主键整行覆盖（同 mem_vec 口径）。
    #[tokio::test]
    async fn transcript_knn_roundtrip_across_backends() {
        let h = harness().await;
        for (name, store) in h.cases {
            store
                .transcript_upsert_vec("seg-a", &[0.1, 0.9])
                .await
                .unwrap();
            store
                .transcript_upsert_vec("seg-b", &[0.9, 0.1])
                .await
                .unwrap();
            let hits = store
                .transcript_knn(&[0.15, 0.85], 2, "o1", None)
                .await
                .unwrap();
            assert!(hits.len() >= 2, "{name}");
            assert_eq!(hits[0].0, "seg-a", "{name}: 余弦最近者应居首");
            store
                .transcript_delete_vec(&["seg-a", "seg-b"])
                .await
                .unwrap();
            let after = store
                .transcript_knn(&[0.15, 0.85], 2, "o1", None)
                .await
                .unwrap();
            assert!(after.is_empty(), "{name}: 删除后应无命中");
        }
    }

    /// M91 T2：段内置 BM25 通道——sqlite / PG tantivy 逃生舱恒 `None`
    /// （回落门面 [`crate::index::TranscriptIndexer`]）；pg_search 主路径
    /// `Some` 且行为闭合：R-M91-3/7 守卫（untrusted 行、docs 键域 `-p`
    /// 分量行不命中）+ owner 过滤 + 查询预分词（多词 OR 命中）。
    #[tokio::test]
    async fn transcript_bm25_native_equivalent_across_backends() {
        let h = harness().await;
        for (name, store) in h.cases {
            // sqlite 臂走门面 tantivy（本用例只测 PG 内置通道存在性 + 行为）
            if let Some(r) = store.transcript_bm25_native("部署", "o1", 5).await {
                let hits = r.unwrap();
                assert!(hits.iter().all(|(id, _)| !id.is_empty()), "{name}");
            }
        }
        // pg_search 主路径（harness 窗口内 unguarded 副本，见形态注记）
        if let Some(pgs) = pgsearch_under_guard().await {
            let good = pgs
                .upsert_transcript_tristate(&nt_owner("o1", "s-w001", "部署采用了蓝绿发布策略"))
                .await
                .unwrap();
            let docs = pgs
                .upsert_transcript_tristate(&nt_owner(
                    "o1",
                    "docs-readme-p001-w001",
                    "部署文档的备份段落",
                ))
                .await
                .unwrap();
            let untrusted_rec = pgs
                .upsert_transcript_tristate(&NewTranscript {
                    untrusted: true,
                    ..nt_owner("o1", "s-w002", "不可信的部署笔记")
                })
                .await
                .unwrap();
            let other = pgs
                .upsert_transcript_tristate(&nt_owner("o2", "s-w003", "他人机器的部署会话"))
                .await
                .unwrap();
            let _quiet = pgs
                .upsert_transcript_tristate(&nt_owner("o1", "s-w004", "无关正文不命中"))
                .await
                .unwrap();
            let r = pgs.transcript_bm25_native("部署", "o1", 5).await;
            let hits = r.expect("pg_search 模式段内置 BM25 返回 Some").unwrap();
            let ids: Vec<&str> = hits.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(
                ids,
                vec![good.record.id.as_str()],
                "守卫三排除 + owner 过滤后恰命中可信本人段"
            );
            assert!(
                !ids.contains(&docs.record.id.as_str()),
                "R-M91-7 docs 键域排除"
            );
            assert!(
                !ids.contains(&untrusted_rec.record.id.as_str()),
                "R-M91-3 untrusted 排除"
            );
            assert!(
                !ids.contains(&other.record.id.as_str()),
                "owner 过滤排除他人段"
            );
            // 多词 OR：预分词数组任一词命中（蓝绿 / 发布 各自可检）
            let r = pgs.transcript_bm25_native("蓝绿 发布", "o1", 5).await;
            let hits = r.unwrap().unwrap();
            assert_eq!(hits.len(), 1, "多词 OR 命中同一段");
            // 空查询 → Some(空)（0 命中短路，与 memories 通道同口径）
            let r = pgs.transcript_bm25_native("  ", "o1", 5).await;
            assert!(r.unwrap().unwrap().is_empty(), "空查询 0 命中");
        } else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pg_search 段通道断言跳过");
        }
    }

    /// M91 T3：get_transcripts_by_ids 双后端等价——在场行命中、缺席 id
    /// 静默缺席（混合集只回在场行）、空集不触库；**占位段行**（T1 形态：
    /// machine/session_id NULL）行 decode 单行容错跳过不 Err（控制器
    /// 裁定：不让一条坏行炸检索）。
    #[tokio::test]
    async fn get_transcripts_by_ids_equivalent_across_backends() {
        let h = harness().await;
        for (name, store) in h.cases {
            let t = store
                .upsert_transcript(&nt_owner("o1", "s-w001", "蓝绿发布的段正文"))
                .await
                .unwrap();
            let got = store
                .get_transcripts_by_ids(std::slice::from_ref(&t.id))
                .await
                .unwrap();
            assert_eq!(got.len(), 1, "[{name}] 在场行命中");
            assert_eq!(
                (got[0].id.as_str(), got[0].session_id.as_str()),
                (t.id.as_str(), "s-w001")
            );
            // 缺席 id 静默缺席（fail-closed 由调用方处理）
            let mixed = store
                .get_transcripts_by_ids(&[t.id.clone(), "nope".into()])
                .await
                .unwrap();
            assert_eq!(mixed.len(), 1, "[{name}] 混合集只回在场行");
            // 空集不触库
            assert!(
                store.get_transcripts_by_ids(&[]).await.unwrap().is_empty(),
                "[{name}] 空集空转"
            );
            // 占位段行（knn 可命中但无元数据）：decode 容错跳过不 Err
            store
                .transcript_upsert_vec("ph-t3", &[0.1, 0.9])
                .await
                .unwrap();
            let rows = store
                .get_transcripts_by_ids(&["ph-t3".to_string()])
                .await
                .unwrap();
            assert!(rows.is_empty(), "[{name}] 占位段行应被容错跳过");
        }
    }

    /// M91 T5：transcript_neighbors 双后端等价——±w 闭窗按 **w 数值**升序
    /// （`-w2` < `-w10`，字典序不保数值序）、不含自身、窗界饱和；跨会话
    /// 键隔离 + 跨 owner/异 machine 同 session_id 锚定主段身份（fix-1
    /// R-M91-10：他组段不混出）；adjacent=0 / 非 ingest 段形态（无 `-w`
    /// 分量 / 末位非数字）→ 空不触库。
    #[tokio::test]
    async fn transcript_neighbors_equivalent_across_backends() {
        let h = harness().await;
        for (name, store) in h.cases {
            // 数值序锚：w2/w6/w10（字典序 "k-w10" < "k-w2" 与数值序相反）
            for (sid, content) in [("k-w2", "第二窗"), ("k-w6", "第六窗"), ("k-w10", "第十窗")]
            {
                store
                    .upsert_transcript(&nt_owner("o1", sid, content))
                    .await
                    .unwrap();
            }
            let n = store
                .transcript_neighbors("k-w6", "o1", "mac1", 4)
                .await
                .unwrap();
            let got: Vec<&str> = n.iter().map(|r| r.session_id.as_str()).collect();
            assert_eq!(got, vec!["k-w2", "k-w10"], "[{name}] ±4 窗按 w 数值升序");
            // 窗内无相邻段（键域唯一段）：空
            assert!(
                store
                    .transcript_neighbors("k-w2", "o1", "mac1", 1)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] ±1 窗无相邻段"
            );
            // adjacent = 0 / 非 ingest 段形态：空（不触库）
            assert!(
                store
                    .transcript_neighbors("k-w6", "o1", "mac1", 0)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] adjacent=0 空转"
            );
            for plain in ["plain", "x-wiki", "k-"] {
                assert!(
                    store
                        .transcript_neighbors(plain, "o1", "mac1", 2)
                        .await
                        .unwrap()
                        .is_empty(),
                    "[{name}] 非 {{key}}-w{{nnn}} 形态不扩（{plain}）"
                );
            }
            // 跨会话键隔离：他会话同窗号不混入
            store
                .upsert_transcript(&nt_owner("o1", "t-w5", "他会话第五窗"))
                .await
                .unwrap();
            let n = store
                .transcript_neighbors("k-w6", "o1", "mac1", 1)
                .await
                .unwrap();
            assert!(n.is_empty(), "[{name}] 跨会话不扩：{n:?}");
            // 同 owner 异 machine 不混入；异 machine 锚定取本机段
            store
                .upsert_transcript(&NewTranscript {
                    owner: "o1".into(),
                    machine: "mac2".into(),
                    ..nt("k-w7", "异机第七窗")
                })
                .await
                .unwrap();
            let n = store
                .transcript_neighbors("k-w6", "o1", "mac1", 1)
                .await
                .unwrap();
            assert!(n.is_empty(), "[{name}] 同 owner 异 machine 不混入：{n:?}");
            let n = store
                .transcript_neighbors("k-w6", "o1", "mac2", 1)
                .await
                .unwrap();
            let got: Vec<&str> = n.iter().map(|r| r.session_id.as_str()).collect();
            assert_eq!(got, vec!["k-w7"], "[{name}] 异 machine 锚定取本机段");
            // 跨 owner 同 session_id 碰撞（fix-1 R-M91-10）：锚定主段
            // (owner, machine)——dup-w002 双 owner 各一行，各自邻查只含
            // 本 owner 组段，他组不混出
            for (owner, sid) in [
                ("o1", "dup-w001"),
                ("o1", "dup-w002"),
                ("o2", "dup-w002"),
                ("o2", "dup-w003"),
            ] {
                store
                    .upsert_transcript(&nt_owner(owner, sid, "碰撞段"))
                    .await
                    .unwrap();
            }
            for (owner, expect) in [("o1", "dup-w001"), ("o2", "dup-w003")] {
                let n = store
                    .transcript_neighbors("dup-w002", owner, "mac1", 1)
                    .await
                    .unwrap();
                let got: Vec<&str> = n.iter().map(|r| r.session_id.as_str()).collect();
                let owners: Vec<&str> = n.iter().map(|r| r.owner.as_str()).collect();
                assert_eq!(got, vec![expect], "[{name}] {owner} 锚定取本组段：{n:?}");
                assert_eq!(owners, vec![owner], "[{name}] 他 owner 段不混出");
            }
        }
    }

    /// M91 T3：transcript_search 门面双后端等价——tantivy 面（sqlite /
    /// PG 逃生舱）缺省关零行为、开启后纯 BM25 路命中 + owner 隔离
    /// （无 embedder 形态 = 通道内降级铁则的门面面）；pg_search 主路径
    /// （skip-if-missing）native BM25 路同命中。
    #[tokio::test]
    async fn transcript_search_channel_gate_and_hits_across_backends() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
                .await
                .unwrap();
            let rec = lt
                .store
                .upsert_transcript(&nt_owner("o1", "s-w001", "部署采用了蓝绿发布策略"))
                .await
                .unwrap();
            lt.t_index.add(&rec).unwrap();
            // 缺省关：零行为（零漂移铁门）
            assert!(
                lt.transcript_search("蓝绿发布", "o1", 5, None)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 未启用应零行为"
            );
            lt.set_transcript_enabled(true);
            let hits = lt
                .transcript_search("蓝绿发布", "o1", 5, None)
                .await
                .unwrap();
            assert_eq!(hits.len(), 1, "[{name}] 开启后命中");
            assert_eq!(
                (hits[0].id.as_str(), hits[0].session_id.as_str()),
                (rec.id.as_str(), "s-w001")
            );
            assert!(
                hits[0].snippet.contains("蓝绿发布"),
                "[{name}] snippet 取正文前 200 字"
            );
            // owner 隔离
            assert!(
                lt.transcript_search("蓝绿发布", "o2", 5, None)
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] owner 隔离"
            );
        }
        // pg_search 主路径（skip-if-missing；harness 持锁窗口内 unguarded
        // 副本，R2 同因）：t_index 为内存占位不参与，native BM25 路承载
        let pgsearch: Option<(PgStore, Option<tokio::sync::MutexGuard<'static, ()>>)> =
            if h._pg_guard.is_some() {
                pgsearch_under_guard().await.map(|s| (s, None))
            } else {
                pgsearch_only().await.map(|c| (c.store, Some(c._guard)))
            };
        if let Some((pgs, _g)) = pgsearch {
            let dir = tempfile::tempdir().unwrap();
            let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs))
                .await
                .unwrap();
            let rec = lt
                .store
                .upsert_transcript(&nt_owner("o1", "s-w001", "部署采用了蓝绿发布策略"))
                .await
                .unwrap();
            lt.t_index.add(&rec).unwrap();
            lt.set_transcript_enabled(true);
            let hits = lt
                .transcript_search("蓝绿发布", "o1", 5, None)
                .await
                .unwrap();
            assert_eq!(hits.len(), 1, "pg_search 主路径 native BM25 命中");
            assert_eq!(
                (hits[0].id.as_str(), hits[0].session_id.as_str()),
                (rec.id.as_str(), "s-w001")
            );
        } else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pg_search 门面断言跳过");
        }
    }

    #[tokio::test]
    async fn vectors_roundtrip_upsert_and_missing_scan() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m1 = b.add_memory(&nm("连接池记忆正文")).await.unwrap();
            let m2 = b.add_memory(&nm("构建工具记忆正文")).await.unwrap();
            let m3 = b.add_memory(&nm("无向量记忆正文")).await.unwrap();

            // 初始：全部缺向量（按 id 升序）
            let missing = b.memories_without_vector(10).await.unwrap();
            assert_eq!(missing.len(), 3, "[{name}]");
            let mut sorted = missing.clone();
            sorted.sort();
            assert_eq!(missing, sorted, "[{name}] 缺向量扫描按 id 升序");

            b.upsert_vector(&m1.id, 2, &[0.99, 0.1]).await.unwrap();
            b.upsert_vector(&m2.id, 2, &[0.1, 0.99]).await.unwrap();

            let all = b.get_all_vectors().await.unwrap();
            assert_eq!(all.len(), 2, "[{name}]");
            for (id, dim, v) in &all {
                assert_eq!(*dim, 2, "[{name}]");
                if id == &m1.id {
                    assert_eq!(v, &vec![0.99, 0.1], "[{name}]");
                } else {
                    assert_eq!(id, &m2.id, "[{name}]");
                    assert_eq!(v, &vec![0.1, 0.99], "[{name}]");
                }
            }

            // upsert 覆盖（同 memory_id 整行覆盖）：同维度换值
            b.upsert_vector(&m1.id, 2, &[0.0, 0.5]).await.unwrap();
            let all = b.get_all_vectors().await.unwrap();
            assert_eq!(all.len(), 2, "[{name}] 覆盖不得新增行");
            let (_, dim, v) = all.iter().find(|(id, ..)| id == &m1.id).unwrap();
            assert_eq!(*dim, 2, "[{name}]");
            assert_eq!(v, &vec![0.0, 0.5], "[{name}]");

            // dim 与 vec 长度不符 → 拒绝（防写坏行）
            assert!(
                b.upsert_vector(&m3.id, 2, &[0.1]).await.is_err(),
                "[{name}] dim != vec.len 应拒绝"
            );

            // 缺向量扫描只剩 m3；limit=0 → 空
            assert_eq!(
                b.memories_without_vector(10).await.unwrap(),
                vec![m3.id.clone()],
                "[{name}]"
            );
            assert!(
                b.memories_without_vector(0).await.unwrap().is_empty(),
                "[{name}]"
            );
        }
    }

    /// M45 T1：`vectors_for` 批口语义（双后端同断言集）——按输入序返回
    /// 有向量行；无向量 id 静默缺席（R-M45-2，与 MMR 段「无向量候选
    /// 压尾」防御口径衔接）；空集不触库；重复 id 首现去重；与
    /// [`StoreBackend::get_all_vectors`] 同 id 向量**逐位一致**（等价
    /// 换读锁——MMR 段批口换全量读的零漂移前提）。
    #[tokio::test]
    async fn vectors_for_batch_input_order_and_equivalence() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m1 = b.add_memory(&nm("批口甲簇载荷正文")).await.unwrap();
            let m2 = b.add_memory(&nm("批口乙簇载荷正文")).await.unwrap();
            let m3 = b.add_memory(&nm("批口无向量正文")).await.unwrap();
            b.upsert_vector(&m1.id, 2, &[0.93969, 0.34202])
                .await
                .unwrap();
            b.upsert_vector(&m2.id, 2, &[0.81915, -0.57358])
                .await
                .unwrap();

            // 输入序返回 + 无向量 id（m3）静默缺席
            let got = b
                .vectors_for(&[m3.id.clone(), m1.id.clone(), m2.id.clone()])
                .await
                .unwrap();
            assert_eq!(
                got.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
                vec![m1.id.as_str(), m2.id.as_str()],
                "[{name}] 按输入序返回，无向量 id 静默缺席"
            );
            assert_eq!(got[0].1, vec![0.93969f32, 0.34202], "[{name}]");
            assert_eq!(got[1].1, vec![0.81915f32, -0.57358], "[{name}]");

            // 全缺 → 空；空集 → 空（不触库）
            assert!(
                b.vectors_for(std::slice::from_ref(&m3.id))
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 无向量 id 单查应空"
            );
            assert!(
                b.vectors_for(&[]).await.unwrap().is_empty(),
                "[{name}] 空集应空"
            );

            // 重复 id 按首现去重（确定性输出面）
            let dup = b
                .vectors_for(&[m1.id.clone(), m1.id.clone()])
                .await
                .unwrap();
            assert_eq!(dup.len(), 1, "[{name}] 重复 id 首现去重");

            // 交错重复 [A,B,A]：首现位次语义——A 首位、B 次位，第三 A
            // 去重不重复返回（双后端同断言）
            let il = b
                .vectors_for(&[m1.id.clone(), m2.id.clone(), m1.id.clone()])
                .await
                .unwrap();
            assert_eq!(
                il.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
                vec![m1.id.as_str(), m2.id.as_str()],
                "[{name}] 交错重复按首现位次去重（第三 A 不重复返回）"
            );

            // 与 get_all_vectors 同 id 向量逐位一致（to_bits 逐字节锁）
            let all = b.get_all_vectors().await.unwrap();
            let all_by_id: std::collections::HashMap<&str, &[f32]> = all
                .iter()
                .map(|(id, _, v)| (id.as_str(), v.as_slice()))
                .collect();
            assert_eq!(all.len(), 2, "[{name}] 夹具自检：全量读恰两行");
            for (id, v) in &got {
                let full = all_by_id
                    .get(id.as_str())
                    .unwrap_or_else(|| panic!("[{name}] {id} 应在全量读中"));
                assert_eq!(
                    v.iter().map(|f| f.to_bits()).collect::<Vec<_>>(),
                    full.iter().map(|f| f.to_bits()).collect::<Vec<_>>(),
                    "[{name}] 批口与全量读同 id 向量逐位一致（零漂移前提）"
                );
            }
        }
    }

    // ---- M3-T3：KNN 双后端参数化（同一断言集，sqlite-vec / pgvector 都绿） ----

    /// 已知向量集（近/远/正交/零，dim=2）+ 查询向量 [0.95, 0.15]：
    /// top-k 序与余弦值双后端一致（容差 1e-5）。零向量（余弦无定义）
    /// 与正交向量同记 0.0 分；同分尾部不比引擎原生序，断言集合相等。
    #[tokio::test]
    async fn knn_topk_order_and_scores_across_backends() {
        let h = harness().await;
        let query = [0.95f32, 0.15];
        for (name, b) in &h.cases {
            // 空库：空结果（不报错）
            assert!(
                b.knn(&query, 4, &KnnFilter::visible())
                    .await
                    .unwrap()
                    .is_empty(),
                "[{name}] 空库 KNN 应为空"
            );

            let near = b.add_memory(&nm("近邻：连接池正文")).await.unwrap();
            let far = b.add_memory(&nm("远邻：前端构建正文")).await.unwrap();
            let orth = b.add_memory(&nm("正交：饮食记录正文")).await.unwrap();
            let zero = b.add_memory(&nm("零向量：空转正文")).await.unwrap();
            let near_vec = [0.99f32, 0.1];
            let far_vec = [0.1f32, 0.99];
            let orth_vec = [-0.15f32, 0.95]; // 与查询点积 = 0 → 余弦 0
            b.upsert_vector(&near.id, 2, &near_vec).await.unwrap();
            b.upsert_vector(&far.id, 2, &far_vec).await.unwrap();
            b.upsert_vector(&orth.id, 2, &orth_vec).await.unwrap();
            b.upsert_vector(&zero.id, 2, &[0.0, 0.0]).await.unwrap();

            // 期望分值（与内存版 cosine 同式计算；零向量 → 0.0 守卫）
            let expect_near = crate::vector::cosine(&query, &near_vec);
            let expect_far = crate::vector::cosine(&query, &far_vec);
            assert!(expect_near > 0.99 && expect_far > 0.2 && expect_far < 0.3);

            let top = b.knn(&query, 4, &KnnFilter::visible()).await.unwrap();
            // 零向量行（余弦无定义）的返回是引擎语义分叉点：sqlite-vec
            // 返回该行（NULL 距离 → 0.0 分）；pgvector 的 HNSW 索引扫描
            // 丢弃 NaN 距离行（实测 pgvector 0.8.7，顺序扫描则返回）。
            // 良定义部分（近/远/正交）双后端序与值必须逐条一致。
            assert!(
                top.len() == 3 || top.len() == 4,
                "[{name}] k=4 返回 {:#?}",
                top
            );
            let ids: Vec<&str> = top.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(ids[0], near.id, "[{name}] 最近邻应排首位");
            assert_eq!(ids[1], far.id, "[{name}] 次近邻应排第二");
            // 尾部（正交 ≈0 分 + 可能的零向量 0.0 分）：同为 ≈0 分集合，
            // 断言集合与分值而非次序（引擎对零向量行的取舍不同）
            let tail: std::collections::HashSet<&str> = ids[2..].iter().copied().collect();
            let mut expect_tail = vec![orth.id.as_str()];
            if top.len() == 4 {
                expect_tail.push(zero.id.as_str());
            }
            assert_eq!(
                tail,
                expect_tail.into_iter().collect(),
                "[{name}] 尾部应为正交（+ sqlite 含零向量行）"
            );
            for (id, score) in &top {
                let expect = if id == &near.id {
                    expect_near
                } else if id == &far.id {
                    expect_far
                } else {
                    0.0 // 正交 ≈ 0、零向量 → 0.0（容差内一致）
                };
                assert!(
                    (score - expect).abs() <= 1e-5,
                    "[{name}] {id} score {score} 偏离期望 {expect}"
                );
            }

            // k=2：只取两近邻（严格正分，无同分边界，双后端逐条一致）
            let top2 = b.knn(&query, 2, &KnnFilter::visible()).await.unwrap();
            let ids2: Vec<&str> = top2.iter().map(|(id, _)| id.as_str()).collect();
            assert_eq!(
                ids2,
                vec![near.id.as_str(), far.id.as_str()],
                "[{name}] k=2"
            );
        }
    }

    /// 零查询向量（余弦无定义）：pgvector 返回 NaN 距离、sqlite-vec 返回
    /// NULL 距离——knn 统一映射为 0.0 分，双后端同语义。
    #[tokio::test]
    async fn knn_zero_query_vector_maps_to_zero_scores() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let m1 = b.add_memory(&nm("零查询命中一")).await.unwrap();
            let m2 = b.add_memory(&nm("零查询命中二")).await.unwrap();
            b.upsert_vector(&m1.id, 2, &[0.99, 0.1]).await.unwrap();
            b.upsert_vector(&m2.id, 2, &[0.1, 0.99]).await.unwrap();
            let top = b.knn(&[0.0, 0.0], 2, &KnnFilter::visible()).await.unwrap();
            assert_eq!(top.len(), 2, "[{name}] 零查询不丢行");
            for (id, score) in &top {
                assert!(
                    score.abs() <= 1e-5,
                    "[{name}] {id} 零查询应记 0.0 分，得 {score}"
                );
            }
        }
    }

    /// R-M3-6：查询向量维度与库内固定维度不符 → 明确报错（两后端同口径）。
    #[tokio::test]
    async fn knn_rejects_dim_mismatch() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let err = b
                .knn(&[0.1, 0.2, 0.3], 1, &KnnFilter::visible())
                .await
                .unwrap_err();
            assert!(
                format!("{err:#}").contains("dims"),
                "[{name}] R-M3-6 维度不符应明确报错：{err:#}"
            );
        }
    }

    /// R-M4-1 验收（knn 层，双后端同一断言集）：被过滤项占满 top-k 槽时，
    /// 两后端都能召回窗口外的合格项。35 条 scope=team:eng 的 pending 填充
    /// 项向量全部贴近查询、1 条 scope=personal:hjx 的 active 合格项向量远
    /// ——k=30 时无 pre-filter 的 top-30 槽全被填充项占用、过滤后清零；
    /// pre-filter 后（PG SQL 下推 / sqlite-vec over-fetch 扩窗）合格项
    /// 必须召回。附带 status 维度（35 条 pending 对 statuses=[active] 不可
    /// 见）与常规召回不受影响的对照。
    #[tokio::test]
    async fn knn_prefilter_recalls_qualified_beyond_filtered_topk() {
        let h = harness().await;
        for (name, b) in &h.cases {
            let query = [0.95f32, 0.15];
            // 35 条填充项：scope=team:eng、pending、向量贴近查询
            for i in 0..35 {
                let mut filler = nm(&format!("填充正文编号{i:02}：连接池与前端构建"));
                filler.scope = "team:eng".into();
                let m = b.add_memory(&filler).await.unwrap();
                b.upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
                    .await
                    .unwrap();
            }
            // 唯一合格项：scope=personal:hjx、active、向量远
            let mut qual = nm("合格正文：饮食与运动记录");
            qual.status = MemoryStatus::Active;
            qual.scope = "personal:hjx".into();
            let qualified = b.add_memory(&qual).await.unwrap();
            b.upsert_vector(&qualified.id, 2, &[0.1, 0.99])
                .await
                .unwrap();

            // scope 过滤（缺省可见集 active|pending）：合格项必须召回
            let f = KnnFilter {
                scope: Some(vec!["personal:hjx".into()]),
                ..KnnFilter::visible()
            };
            let hits = b.knn(&query, 30, &f).await.unwrap();
            assert_eq!(
                hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
                vec![qualified.id.as_str()],
                "[{name}] 过滤项占满 top-30 时窗口外合格项必须召回（R-M4-1）"
            );

            // status 维度：35 条 pending 填充项对 statuses=[active] 不可见
            let f = KnnFilter {
                statuses: vec![MemoryStatus::Active],
                ..KnnFilter::visible()
            };
            let hits = b.knn(&query, 30, &f).await.unwrap();
            assert_eq!(hits.len(), 1, "[{name}] pending 填充项不得经 KNN 浮现");
            assert_eq!(hits[0].0, qualified.id, "[{name}]");

            // 对照：过滤与目标集一致（scope=team:eng）→ top-30 照常取满
            let f = KnnFilter {
                scope: Some(vec!["team:eng".into()]),
                ..KnnFilter::visible()
            };
            let hits = b.knn(&query, 30, &f).await.unwrap();
            assert_eq!(hits.len(), 30, "[{name}] 目标集充足时 top-k 不缺");

            // 空状态集（conflict/archived 归一）→ 无行
            let f = KnnFilter::default();
            assert!(
                b.knn(&query, 30, &f).await.unwrap().is_empty(),
                "[{name}] 空状态集应零召回"
            );
        }
    }

    // ---- 快照（trait 契约：产物存在非空；恢复语义各后端独测） ----

    #[tokio::test]
    async fn snapshot_file_exists_nonempty() {
        let h = harness().await;
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("snap.out");
        for (name, b) in &h.cases {
            if *name == "pg" && !tool_runs(&dump_bin()) {
                eprintln!(
                    "skip-warn [pg]: pg_dump（{}）不可用，快照断言跳过；\
                     可 brew install libpq 并把 bin 加入 PATH 或设 PG_DUMP_BIN",
                    dump_bin()
                );
                continue;
            }
            b.add_memory(&nm("快照非空断言正文")).await.unwrap();
            b.snapshot_to(&dst).await.unwrap();
            let meta = std::fs::metadata(&dst).unwrap();
            assert!(meta.is_file() && meta.len() > 0, "[{name}] 快照应落盘非空");
        }
    }

    // ---- PG 独有：迁移双轨 / 维度 / pg_dump 恢复 ----

    /// schema_migrations 双轨等价：空库（drop schema 模拟）connect 建全链
    /// v1..v25 并逐版记账；重连幂等（版本不重跑、数据不动）。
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
            .expect("空库 connect 应建全链 v1..v25（v15 = team_members + scope_meta，M48；v16 = user_tokens 多 token 表，M50；v17 = user_tokens.expires_at TTL 列，M54；v18 = entity_aliases 实体别名表，M57；v19 = webhooks 订阅表，M64；v20 = transcripts.purged_at tombstone 列，M83；v21 = memories.expires_at TTL 列，M85；v22 = transcripts.untrusted 列 + conflicts 矛盾裁决表，M86；v23 = transcript_vectors 段向量表，M91；v24 = transcripts 段 pg_search 索引，M91 T2——tantivy 逃生舱跳过 DDL 但照记 24；v25 = memories.trigger_at/fired_at prospective 两列，M96）");
        let versions: Vec<i64> =
            sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(&s.pool)
                .await
                .unwrap()
                .iter()
                .map(|r| r.try_get::<i64, _>(0).unwrap())
                .collect();
        assert_eq!(
            versions,
            vec![
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
                24, 25
            ],
            "逐版记账（v7 = gen_cache；v8 = users；v9 = pg_search 索引——\
             tantivy 逃生舱跳过 DDL 但照记 9，R-M16-1；v10 = transcripts \
             owner 列，M18；v11 = memory_edges 边表，M21；v12 = project_team \
             归属表，M44；v13 = handoffs 交接单表，M46-handoff（2026-11-24 \
             合并落地）；v14 = 实体图谱两表，M46；v15 = team_members + \
             scope_meta，M48；v16 = user_tokens 多 token 表，M50；\
             v17 = user_tokens.expires_at TTL 列，M54；v18 = entity_aliases \
             实体别名表，M57；v19 = webhooks 订阅表，M64；v20 = \
             transcripts.purged_at tombstone 列，M83；v21 = memories.expires_at \
             TTL 列，M85；v22 = transcripts.untrusted 列 + conflicts 矛盾裁决表，\
             M86；v23 = transcript_vectors 段向量表，M91；v24 = transcripts 段 \
             pg_search 索引，M91 T2——tantivy 逃生舱跳过 DDL 但照记 24；\
             v25 = memories.trigger_at/fired_at prospective 两列，M96）"
        );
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
        let chk =
            sqlx::query("INSERT INTO scope_acl (scope, \"user\", role) VALUES ('x','y','owner')")
                .execute(&s2.pool)
                .await;
        let err = chk.expect_err("CHECK 约束应拒绝非法 role");
        assert!(
            err.to_string().contains("check"),
            "PG CHECK 约束应拒绝：{err}"
        );
    }

    /// M18 v10 迁移回填（sqlite.rs `migration_v10_backfills_default_owner`
    /// 的 PG 镜像）：手工构造 v9 形态库（撤 owner 列 + 撤 v10 版本账，
    /// DROP COLUMN 连带删 owner 侧索引）种一行存量 → 重连迁移 →
    /// `owner='default'`、版本账重记 10、owner 侧唯一索引重建。
    #[tokio::test]
    async fn pg_migration_v10_backfills_default_owner() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，v10 回填用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.unwrap();
        // v9 形态：撤列（自动删 owner 侧索引）+ 撤 v10 起版本账（v11 连带
        // ——版本账是线性链，留 11 会使 current 停在 11 而跳过 v10 重放；
        // v11 表已在场，重放走 IF NOT EXISTS 空转）+ 种一行
        sqlx::query("ALTER TABLE transcripts DROP COLUMN owner")
            .execute(&s.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM schema_migrations WHERE version >= $1")
            .bind(10)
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
        assert_eq!(owner, "default", "v10 迁移给存量行回填 owner='default'");
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = $1")
                .bind(10)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "v10 版本账重记");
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

    /// M18 T1 评审 Important-1/Minor-2：列在场但 v10 索引缺失（DBA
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
        s.upsert_transcript(&nt("s-heal", "自愈前的存量"))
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
        // 版本账不重记（v10 单行）
        let recorded: i64 =
            sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = $1")
                .bind(10)
                .fetch_one(&s2.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
        assert_eq!(recorded, 1, "自愈不得重记版本账");
        // 存量数据不动 + owner 范围 DAO 照常（重传替换为单行新 id）
        let again = s2
            .upsert_transcript(&nt("s-heal", "自愈后的重传"))
            .await
            .unwrap();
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
            .bind(SCHEMA_VERSION + 1)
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
        assert_eq!(max, SCHEMA_VERSION + 1, "拒开后不得改写 schema_migrations");
        sqlx::query("DELETE FROM schema_migrations WHERE version = $1")
            .bind(SCHEMA_VERSION + 1)
            .execute(&s.pool)
            .await
            .unwrap();
        assert!(msg.contains("拒绝降级"), "消息应说明拒绝降级：{msg}");
        assert!(
            msg.contains(&format!("{}", SCHEMA_VERSION + 1)),
            "应含库版本 {}：{msg}",
            SCHEMA_VERSION + 1
        );
        assert!(
            msg.contains(&format!("{SCHEMA_VERSION}")),
            "应含程序支持版本 {SCHEMA_VERSION}：{msg}"
        );
    }

    /// M20：serve 单写者守卫——connect 成功即持有 session 级
    /// advisory lock（专用守卫连接长存 PgStore，drop 即释放）。四断言：
    /// ①同 DSN 第二个 connect → 明确报错（含 key 十六进制与「多实例
    /// 各自独立库」指引，R-M20-2 fail-fast 不静默）；②守卫持有期间
    /// 业务查询照常（池可借还——守卫只占一连接，M20 池语义）；③Clone
    /// 共享守卫（preflight ①：Arc 守卫唯一，drop 原件后锁仍在，克隆
    /// 不二次加锁不破坏唯一性）；④drop 最后句柄 → session 锁随连接
    /// 释放 → 重连成功（bounded 轮询吸收池异步归还的毫秒级窗口——
    /// 生产路径无重试，R-M20-2；轮询仅测试侧确定性）。
    #[tokio::test]
    async fn pg_serve_guard_advisory_lock_single_writer() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M20 守卫用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.unwrap();

        // 前置实证：connect 成功 = 守卫 session 真持锁（pg_locks 可见，
        // i64 单参形态 classid:objid = key 高 32 位:低 32 位、objsubid = 1）。
        // 库过滤：pg_locks 为实例级视图——单容器三库矩阵（2026-11-24 起）
        // 下它库（pgsearch/AGE 夹具，各自独立互斥锁）同键守卫行同样可见，
        // 不过滤则并行跑用例时计数虚高（held=2 假红）；advisory 行的
        // database 列 = 取锁会话所在库 OID，按当前库收口。
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' \
             AND objsubid = 1 AND (classid::bigint << 32 | objid::bigint) = $1 \
             AND database = (SELECT oid FROM pg_database \
                             WHERE datname = current_database())",
        )
        .bind(SERVE_GUARD_ADVISORY_KEY)
        .fetch_one(&s.pool)
        .await
        .unwrap();
        assert_eq!(held, 1, "connect 成功即应持有 session advisory lock");

        // ② 守卫在持（max_pool=2 中 1 条为守卫）：两路并发业务查询仍可
        // 借还完成（余 1 条连接串行化，不死锁不失败）
        let anchor = nm("M20 守卫持有期间的并发写锚点");
        let (w, r) = tokio::join!(
            s.add_memory(&anchor),
            s.list_memories(None, None, None, None, None, 10, 0),
        );
        w.unwrap();
        assert_eq!(r.unwrap().len(), 1, "守卫持有期间池照常借还");

        // ① 同 DSN 第二实例：try-lock false → 明确报错（R-M20-2）
        let err = match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
            Ok(_) => panic!("第二实例必须被 advisory lock 拒绝（M20 单写者）"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(msg.contains("advisory lock"), "应点名 advisory lock：{msg}");
        assert!(
            msg.contains(&format!("{SERVE_GUARD_ADVISORY_KEY:#x}")),
            "应含守卫 key 十六进制 {SERVE_GUARD_ADVISORY_KEY:#x}：{msg}"
        );
        assert!(
            msg.contains("另一调度器持有者"),
            "应说明锁被另一调度器持有者持有（M49 降位语义）：{msg}"
        );
        assert!(
            msg.contains("api 副本"),
            "应说明 api 副本不持锁可并存（M49）：{msg}"
        );
        assert!(msg.contains("独立"), "应给多实例独立库指引：{msg}");
        // 持锁诊断回归锁：诊断在场时 pid 必为真实非 0 值（pg_locks.pid 列
        // 为 int4，以 i64 解码必失败被 unwrap_or 吞成 0——本测试环境的库
        // owner 可见 pg_stat_activity，holders 应在场；极端权限下诊断行
        // 整体缺席时不误伤）
        if let Some(i) = msg.find("持锁会话 pid ") {
            let digits: String = msg[i + "持锁会话 pid ".len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            let pid: i32 = digits.parse().unwrap_or(0);
            assert!(pid > 0, "持锁会话 pid 不得解码失真为 0：{msg}");
        }

        // ③ Clone 共享守卫：drop 原件后锁仍在（连接唯一，克隆不二次加锁）
        let s2 = s.clone();
        drop(s);
        match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
            Ok(_) => panic!("Clone 语义不得破坏守卫唯一性（drop 原件后锁应仍在）"),
            Err(e) => assert!(
                format!("{e:#}").contains("advisory lock"),
                "仍应报 advisory lock：{e:#}"
            ),
        }

        // ④ drop 最后句柄 → session 锁释放 → 重连成功（≤10s 轮询）
        drop(s2);
        let mut s3 = None;
        let mut last_err = String::new();
        for _ in 0..100 {
            match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
                Ok(store) => {
                    s3 = Some(store);
                    break;
                }
                Err(e) => {
                    last_err = format!("{e:#}");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
        let s3 = s3.unwrap_or_else(|| {
            panic!("drop 最后句柄后 10s 内应可重获守卫（session 锁应已释放）；last: {last_err}")
        });
        // 重获后守卫语义完整：新实例又持有——第五次 connect 仍被拒
        assert!(
            PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
                .await
                .is_err(),
            "重获守卫后单写者互斥应再次生效"
        );
        drop(s3);
    }

    /// M49（spec §2）：unguarded 连接不取守卫——同库可并存多个 unguarded
    /// 句柄，且不阻碍后续 guarded 连接取锁；guarded 第二实例照旧 fail-fast
    /// （M20 语义降位为「一库一调度器持有者」而非「一库一 serve」）。
    #[tokio::test]
    async fn pg_unguarded_connect_skips_advisory_lock() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，unguarded 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let a = PgStore::connect_with_pool_unguarded(&dsn, 2, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        let b = PgStore::connect_with_pool_unguarded(&dsn, 2, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        // 两路 unguarded 并存后 guarded 仍可取锁（unguarded 不持锁
        // 不占守卫连接——「不阻碍」实证）
        let g = PgStore::connect_with_pool(&dsn, 2, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        // guarded 仍互斥：第二个 guarded 失败（既有 M20 行为不回归）
        let g2 = PgStore::connect_with_pool(&dsn, 2, 2, Bm25Backend::Tantivy).await;
        assert!(g2.is_err(), "第二 guarded 必须 fail-fast（M20 不回归）");
        drop((a, b, g));
    }

    // ---- M25（spec §12.21）：守卫连接 split-brain 探活 ----

    /// 探活失败回调的测试收集形态（R-M25-3：生产闭包 error! + exit(1)
    /// 由 serve 注入——测试绑 channel 发送，锁定判定逻辑而非 exit 本身）。
    fn probe_rx() -> (GuardProbeFail, tokio::sync::mpsc::UnboundedReceiver<String>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (
            Arc::new(move |msg: &str| {
                let _ = tx.send(msg.to_string());
            }),
            rx,
        )
    }

    /// 守卫会话 pid（经池连接查 pg_locks×pg_stat_activity——M20 持锁
    /// 诊断 SQL 同款谓词 + 库过滤；pid 列 int4）。
    async fn guard_pid(s: &PgStore) -> i32 {
        sqlx::query_scalar(
            "SELECT a.pid FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid \
             WHERE l.locktype = 'advisory' AND l.objsubid = 1 \
             AND (l.classid::bigint << 32 | l.objid::bigint) = $1 \
             AND a.datname = current_database()",
        )
        .bind(SERVE_GUARD_ADVISORY_KEY)
        .fetch_one(&s.pool)
        .await
        .unwrap()
    }

    /// 守卫会话最近查询文本（pg_stat_activity.query：空闲会话显示最后
    /// 一条——「探针查询确经守卫连接自身发生」的观测面）。
    async fn guard_last_query(s: &PgStore, pid: i32) -> String {
        sqlx::query_scalar("SELECT query FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_optional(&s.pool)
            .await
            .unwrap()
            .unwrap_or_default()
    }

    /// M61（R-M61-1）：守卫获取短窗口重试——半开连接残留（测试进程被杀
    /// 后 colima 代理断开延迟，守卫锁滞留秒级自灭型）在容忍窗口内被
    /// 吸收；真双调度器冲突仍得明确报错（R-M20-2 细化：不无限等不自旋
    /// 保留——窗口缺省 2000ms，env `LINGTAI_TEST_GUARD_RETRY_WINDOW_MS`
    /// 注入仅供测试快跑）。瞬态臂：独立连接持锁 800ms 后释放，connect
    /// 应在窗口内成功（红态 = 既有实现立即 bail）。
    #[tokio::test]
    async fn pg_guard_retry_window_absorbs_transient_holder() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，守卫重试瞬态臂跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let holder = PgPoolOptions::new()
            .max_connections(1)
            .connect(&dsn)
            .await
            .unwrap();
        // 阻塞式 session 锁（连接绑定），800ms 后显式释放 + 池关闭
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(SERVE_GUARD_ADVISORY_KEY)
            .execute(&holder)
            .await
            .unwrap();
        let h2 = holder.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
                .bind(SERVE_GUARD_ADVISORY_KEY)
                .execute(&h2)
                .await;
            h2.close().await;
        });
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await;
        assert!(
            s.is_ok(),
            "瞬态持锁（800ms 自灭型）应在重试窗口内被吸收，实际：{:?}",
            s.err()
        );
    }

    /// M61（R-M61-1）超窗臂：窗口注入 400ms、持锁 1.5s（真冲突形态）→
    /// connect 仍 fail-fast 明确报错，文案含持锁诊断与重试注记。
    #[tokio::test]
    async fn pg_guard_retry_window_exhausted_still_fails_fast() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，守卫重试超窗臂跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        // edition 2024 起 set_var/remove_var 为 unsafe：set/remove 都在
        // PG_GUARD 临界区内（瞬态臂缺省窗口读不受泄漏——并行臂取锁时
        // env 已清理），无并发 env 竞态。
        unsafe { std::env::set_var("LINGTAI_TEST_GUARD_RETRY_WINDOW_MS", "400") };
        let holder = PgPoolOptions::new()
            .max_connections(1)
            .connect(&dsn)
            .await
            .unwrap();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(SERVE_GUARD_ADVISORY_KEY)
            .execute(&holder)
            .await
            .unwrap();
        let h2 = holder.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
                .bind(SERVE_GUARD_ADVISORY_KEY)
                .execute(&h2)
                .await;
            h2.close().await;
        });
        let err = match PgStore::connect(&dsn, 2, Bm25Backend::Tantivy).await {
            Err(e) => e,
            Ok(_) => panic!("超窗持锁应仍 fail-fast 报错"),
        };
        let msg = err.to_string();
        assert!(msg.contains("被占"), "文案含既有明确诊断：{msg}");
        assert!(msg.contains("已重试"), "文案含 M61 窗口耗尽重试注记：{msg}");
        unsafe { std::env::remove_var("LINGTAI_TEST_GUARD_RETRY_WINDOW_MS") };
    }

    /// M25 ①正常态：1s 周期跑三拍（tokio interval 首拍立即）零回调零
    /// 日志；正控制——探针查询确经守卫会话自身发生（R-M25-4：同连接
    /// 探活），防「零任务假绿」。
    #[tokio::test]
    async fn pg_guard_probe_healthy_cycles_silent() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M25 探活用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        let (cb, mut rx) = probe_rx();
        let probe = s
            .spawn_guard_probe(1, cb)
            .expect("secs>0 应 spawn 探活任务");
        // 三拍观测窗（t=0 首拍立即 / ≈1s / ≈2s），2.4s 收尾落在末拍后
        tokio::time::sleep(std::time::Duration::from_millis(2400)).await;
        let q = guard_last_query(&s, guard_pid(&s).await).await;
        assert!(
            q.contains("pg_locks") && q.contains("advisory"),
            "探针查询应经守卫会话自身发生（pg_stat_activity 最近查询：{q:?}）"
        );
        assert!(
            rx.try_recv().is_err(),
            "健康守卫三拍内零回调（探活不得误报 split-brain）"
        );
        // 测试自理任务生命周期（生产语义：任务随进程存续）
        probe.abort();
    }

    /// M25 ②掐断等价类（R-M25-3）：`pg_terminate_backend` 杀守卫会话
    /// （模拟 idle_session_timeout/NAT 静默掐断）→ 下一拍回调触发，
    /// 文案含 advisory/split-brain/失联与排查指引。
    #[tokio::test]
    async fn pg_guard_probe_terminated_backend_fires_fail_closed() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M25 探活用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        let (cb, mut rx) = probe_rx();
        let probe = s
            .spawn_guard_probe(1, cb)
            .expect("secs>0 应 spawn 探活任务");
        // 首拍健康通过（掐断前的阴性对照）
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(rx.try_recv().is_err(), "掐断前健康拍不得误报");
        let pid = guard_pid(&s).await;
        let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .fetch_one(&s.pool)
            .await
            .unwrap();
        assert!(killed, "守卫会话（pid {pid}）应被掐断");
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("掐断后下一拍（≤1s 周期）应触发 fail-closed 回调")
            .unwrap();
        assert!(msg.contains("advisory"), "文案应点名 advisory：{msg}");
        assert!(
            msg.contains("split-brain"),
            "文案应说明 split-brain 风险：{msg}"
        );
        assert!(msg.contains("失联"), "Err 分支应点名守卫连接失联：{msg}");
        assert!(
            msg.contains("idle_session_timeout"),
            "文案应含 idle_session_timeout 排查指引：{msg}"
        );
        probe.abort();
    }

    /// M25 ③锁丢失（连接活）独立路径：经守卫连接**自身会话**执行
    /// `pg_advisory_unlock`（同会话解锁合法——跨会话不可解 M20 已证，
    /// 故无需 mock SQL 层即可真构造「连接活但锁无」态）→ 下一拍查询
    /// 成功但零行 → 回调触发。文案点名「锁不在」——与②的「失联」Err
    /// 分支区分（Ok(None) 分支），R-M25-1 的两路判定各自有回归锁。
    #[tokio::test]
    async fn pg_guard_probe_lock_lost_with_live_connection_fires() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M25 探活用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        let (cb, mut rx) = probe_rx();
        let probe = s
            .spawn_guard_probe(1, cb)
            .expect("secs>0 应 spawn 探活任务");
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(rx.try_recv().is_err(), "解锁前健康拍不得误报");
        {
            // 独占借用守卫连接（探活任务的同一把锁——interval 拍间空闲，
            // 借用零竞争）：同会话解锁，构造连接活/锁无
            let mut guard = s
                ._guard
                .as_ref()
                .expect("guarded connect 应持守卫（本用例前置）")
                .lock()
                .await;
            let unlocked: bool = sqlx::query_scalar("SELECT pg_advisory_unlock($1)")
                .bind(SERVE_GUARD_ADVISORY_KEY)
                .fetch_one(&mut **guard)
                .await
                .unwrap();
            assert!(unlocked, "同会话 pg_advisory_unlock 应成功");
        }
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("锁丢失后下一拍应触发 fail-closed 回调")
            .unwrap();
        assert!(
            msg.contains("锁不在"),
            "Ok(None) 分支应点名锁不在（与②失联分支区分）：{msg}"
        );
        assert!(msg.contains("advisory"), "文案应点名 advisory：{msg}");
        assert!(
            msg.contains("split-brain"),
            "文案应说明 split-brain 风险：{msg}"
        );
        probe.abort();
    }

    /// M25 ④secs=0 逃生舱：结构断言（不 spawn——None）+ 行为断言
    /// （守卫会话零探针查询：pg_stat_activity 最近查询保持取锁语句）。
    #[tokio::test]
    async fn pg_guard_probe_disabled_spawns_nothing() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M25 探活用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        let (cb, mut rx) = probe_rx();
        assert!(
            s.spawn_guard_probe(0, cb).is_none(),
            "secs=0 不得 spawn 探活任务（guard_probe_secs 逃生舱）"
        );
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        let q = guard_last_query(&s, guard_pid(&s).await).await;
        assert!(
            q.contains("pg_try_advisory_lock"),
            "secs=0 守卫会话不得出现探针查询（最近查询应为取锁语句：{q:?}）"
        );
        assert!(rx.try_recv().is_err(), "零任务零回调");
    }

    /// 混合大小写 scope 两态（M10-B，A 递延必修）：模型门只放行小写
    /// `personal:`/`team:` 前缀，库内混合大小写行只能来自门外直写（历史
    /// 数据/旁路 SQL）——语料经直 UPDATE 种入。substr 等值谓词（PG 本就
    /// 逐字节）下 `Personal:alice` ≠ personal 前缀 → 对无行用户可见
    /// （非私有）；`personal:alice` 小写态照旧收口（本人/显式行外不可见）。
    /// 与 sqlite.rs 白盒版 + 内存版 `ScopeView` 三面同判。
    #[tokio::test]
    async fn pg_list_memories_visible_mixed_case_scope_is_not_personal() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，混合大小写用例跳过");
            return;
        };
        let s = &case.store;
        let mut lower = nm("大小写两态锚点：小写正门写入");
        lower.scope = "personal:alice".into();
        let lower = s.add_memory(&lower).await.unwrap();
        let mut mixed = nm("大小写两态锚点：混合大小写门外直写");
        mixed.scope = "team:x".into();
        let mixed = s.add_memory(&mixed).await.unwrap();
        sqlx::query("UPDATE memories SET scope = 'Personal:alice' WHERE id = $1")
            .bind(&mixed.id)
            .execute(&s.pool)
            .await
            .unwrap();

        let view = crate::backend::ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let vis = s
            .list_memories_visible(None, None, None, None, None, &view, 10, 0)
            .await
            .unwrap();
        let got: Vec<&str> = vis.iter().map(|m| m.scope.as_str()).collect();
        assert!(
            got.contains(&"Personal:alice"),
            "混合大小写 scope 非 personal 前缀应可见（got {got:?}）"
        );
        assert!(
            !got.contains(&"personal:alice"),
            "小写 personal:alice 无行不可见"
        );
        // SQL 谓词 vs 内存版逐行一致
        for m in &s
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap()
        {
            assert_eq!(
                vis.iter().any(|v| v.id == m.id),
                view.is_visible(&m.scope),
                "SQL 谓词与内存版对 scope {} 应一致",
                m.scope
            );
        }
        // 对照：小写态本人可见（alice 视角，无 ACL 行）
        let alice = crate::backend::ScopeView::new("alice", Vec::new(), Vec::new(), Vec::new());
        let a_vis = s
            .list_memories_visible(None, None, None, None, None, &alice, 10, 0)
            .await
            .unwrap();
        assert!(a_vis.iter().any(|m| m.id == lower.id), "本人 personal 可见");
    }

    /// R-M3-6：dims 在 connect 固定——upsert 携不同维度 → 明确报错
    /// （SQLite 版 dim 逐行可变是单文件实现细节，PG 侧由建表 typmod 收口）。
    #[tokio::test]
    async fn pg_upsert_vector_rejects_dim_mismatch() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，维度用例跳过");
            return;
        };
        let s = &case.store;
        let m = s.add_memory(&nm("维度不符拒绝写入的记忆")).await.unwrap();
        s.upsert_vector(&m.id, 2, &[0.5, 0.5]).await.unwrap();
        let err = s
            .upsert_vector(&m.id, 3, &[0.0, 0.5, 1.0])
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("dims"),
            "R-M3-6 维度不符应明确报错：{err:#}"
        );
    }

    /// M3-T3 v5：connect 建 HNSW 余弦索引（vector_cosine_ops；pgvector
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

    /// M4-A1（M3 终审 Minor-1）向量表自愈：`schema_migrations` 已记 v4/v5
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
            recorded, SCHEMA_VERSION,
            "前置：版本账已记 v{SCHEMA_VERSION}"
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
        let m = s2.add_memory(&nm("自愈后回填的记忆")).await.unwrap();
        s2.upsert_vector(&m.id, 2, &[0.7, 0.7]).await.unwrap();
        assert_eq!(s2.get_all_vectors().await.unwrap().len(), 1);
        assert!(
            s2.memories_without_vector(10).await.unwrap().is_empty(),
            "回填后缺向量扫描清零"
        );
        // heal→knn e2e（M4-C，A 批递延 Minor-1）：自愈表不止可写——回填后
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
        let versions: Vec<i64> =
            sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(&s2.pool)
                .await
                .unwrap()
                .iter()
                .map(|r| r.try_get::<i64, _>(0).unwrap())
                .collect();
        assert_eq!(
            versions,
            vec![
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
                24, 25
            ],
            "自愈不得改写版本账（v15 = team_members + scope_meta，M48；v16 = \
             user_tokens 多 token 表，M50；v17 = user_tokens.expires_at TTL \
             列，M54；v18 = entity_aliases 实体别名表，M57；v19 = webhooks 订阅表，M64；v20 = transcripts.purged_at tombstone 列，M83；v21 = memories.expires_at TTL 列，M85；v22 = transcripts.untrusted 列 + conflicts 矛盾裁决表，M86；v23 = transcript_vectors 段向量表，M91；v24 = transcripts 段 pg_search 索引，M91 T2——tantivy 逃生舱跳过 DDL 但照记 24；v25 = memories.trigger_at/fired_at prospective 两列，M96）"
        );
    }

    /// M10-TA4：scope_acl 自愈——`schema_migrations` 已记 v6 但表被 DROP
    /// → 重连须 info 日志 + 补建**空表**（数据丢失不恢复——同向量表教义，
    /// R-M10-4）；ACL DAO 随即可用；自愈不动版本账。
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
            recorded, SCHEMA_VERSION,
            "前置：版本账已记 v{SCHEMA_VERSION}"
        );
        // DROP 表（版本账不动——「表缺失但版本已记账」即自愈判定条件）
        sqlx::query("DROP TABLE scope_acl")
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
        let versions: Vec<i64> =
            sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(&s2.pool)
                .await
                .unwrap()
                .iter()
                .map(|r| r.try_get::<i64, _>(0).unwrap())
                .collect();
        assert_eq!(
            versions,
            vec![
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
                24, 25
            ],
            "自愈不得改写版本账（v15 = team_members + scope_meta，M48；v16 = \
             user_tokens 多 token 表，M50；v17 = user_tokens.expires_at TTL \
             列，M54；v18 = entity_aliases 实体别名表，M57；v19 = webhooks 订阅表，M64；v20 = transcripts.purged_at tombstone 列，M83；v21 = memories.expires_at TTL 列，M85；v22 = transcripts.untrusted 列 + conflicts 矛盾裁决表，M86；v23 = transcript_vectors 段向量表，M91；v24 = transcripts 段 pg_search 索引，M91 T2——tantivy 逃生舱跳过 DDL 但照记 24；v25 = memories.trigger_at/fired_at prospective 两列，M96）"
        );
    }

    /// M15+M50：users 自愈——PG 臂（审查 Important-1 覆盖用例，与 sqlite
    /// `open_self_heals_dropped_users` 同口径）：users/user_tokens 齐 DROP
    /// （v16 起 FK 要求先删子表）→ 重连**不得**在 `'users'::regclass` 列
    /// 探针上抛 relation does not exist，而是自愈收敛 v16 形态（v16 专段
    /// 前置 MIGRATE_V8 重放建 v8 形态空表 + 搬运步收走 token_hash 列）；
    /// 账号/令牌行不恢复（身份数据自证不能——空表后 bootstrap 重建，
    /// M10-TA4 教义）；DAO 随即可用；重连幂等；版本账不动。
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
        let versions: Vec<i64> =
            sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(&s3.pool)
                .await
                .unwrap()
                .iter()
                .map(|r| r.try_get::<i64, _>(0).unwrap())
                .collect();
        assert_eq!(
            versions,
            vec![
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
                24, 25
            ],
            "自愈不得改写版本账"
        );
    }

    /// M54（SEC-1，v17）：expires_at 列自愈——PG 臂（终审小修波 M-2，与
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
        let versions: Vec<i64> =
            sqlx::query("SELECT version FROM schema_migrations ORDER BY version")
                .fetch_all(&s2.pool)
                .await
                .unwrap()
                .iter()
                .map(|r| r.try_get::<i64, _>(0).unwrap())
                .collect();
        assert_eq!(
            versions,
            vec![
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23,
                24, 25
            ],
            "自愈不得改写版本账"
        );
        drop(s2);
    }

    /// M86（A6/A3）：v21 库升级到 v22 迁移路径（PG 臂，与 sqlite
    /// `untrusted_conflicts_v21_upgrade` 同口径）——拆除 v22 增量（DROP
    /// COLUMN + DROP TABLE + 删版本账 22 行）还原 M85 时代形态 → 重连走
    /// 迁移链：列+表出现、版本账推进 22、存量行 untrusted=FALSE（零回填
    /// 零漂移）、encode 门不误排旧行。
    #[tokio::test]
    async fn pg_untrusted_conflicts_v21_upgrade() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M86 v22 升级 PG 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        {
            let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
                .await
                .unwrap();
            s.truncate_for_test().await.expect("truncate PG 测试表");
            s.upsert_transcript(&nt("s-v21", "v21 时代的会话"))
                .await
                .unwrap();
            // 还原 v21 形态：拆 v22 增量 + 删版本账 22 行
            sqlx::query("ALTER TABLE transcripts DROP COLUMN untrusted")
                .execute(&s.pool)
                .await
                .unwrap();
            sqlx::query("DROP TABLE conflicts")
                .execute(&s.pool)
                .await
                .unwrap();
            sqlx::query("DELETE FROM schema_migrations WHERE version = 22")
                .execute(&s.pool)
                .await
                .unwrap();
        }
        // 重连：current=21 < 22 → 迁移链套用 v22（ALTER + CREATE + 记账）
        let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("v21 形态库重连应走 v22 迁移链而非报错");
        let max_ver: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(
            max_ver, SCHEMA_VERSION,
            "版本账推进至链头（v22 增量 + v23 段向量表 + v24 段 pg_search 索引均套用）"
        );
        // 存量行 FALSE（零回填）+ 门不误排（旧行照常进扫描窗）
        let un = s2.unprocessed_transcripts(None, 10, false).await.unwrap();
        assert_eq!(un.len(), 1, "旧行不进排除面（零漂移）");
        assert!(!un[0].untrusted);
        // conflicts 表在场 + CHECK 枚举兜库级（合法行落表 / 非法 kind 拒收）
        let n: i64 = sqlx::query("SELECT count(*) FROM conflicts")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(n, 0, "空表在位");
        sqlx::query(
            "INSERT INTO conflicts (id, owner, kind, left_id, created_at)
             VALUES ('01T', 'default', 'on_write_suspect', '01L', now())",
        )
        .execute(&s2.pool)
        .await
        .unwrap();
        let bad = sqlx::query(
            "INSERT INTO conflicts (id, owner, kind, left_id, created_at)
             VALUES ('01T2', 'default', 'bogus_kind', '01L', now())",
        )
        .execute(&s2.pool)
        .await;
        assert!(bad.is_err(), "kind CHECK 应拒非法枚举");
        drop(s2);
    }

    /// M86：v22 结构自愈（PG 臂，与 sqlite `untrusted_conflicts_self_heal`
    /// 同口径）——版本账已记 22 但列/表被 DROP（DBA 残态）→ 重连探针
    /// 单事务重放 v22 补齐；版本账不动、行数据不动。
    #[tokio::test]
    async fn pg_untrusted_conflicts_self_heal() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M86 v22 自愈 PG 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        {
            let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
                .await
                .unwrap();
            s.truncate_for_test().await.expect("truncate PG 测试表");
            s.upsert_transcript(&nt("s-heal", "自愈前的会话"))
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
        assert_eq!(max_ver, SCHEMA_VERSION, "自愈不动版本账");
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

    /// M93（T7，M85-c 跟进）：v21 结构自愈——memories TTL 面（PG 臂，v22
    /// 自愈同房式；sqlite 同语义臂记档未落——其自愈分支被 open 前置的
    /// 基线 DDL 部分索引遮蔽不可达，M93 T7 报告立案）：版本账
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
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M85 v21 自愈 PG 用例跳过");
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
        let ver_row =
            sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
                .fetch_one(&s2.pool)
                .await
                .unwrap();
        let max_ver: i64 = ver_row.try_get(0).unwrap();
        let rows: i64 = ver_row.try_get(1).unwrap();
        assert_eq!(max_ver, SCHEMA_VERSION, "自愈不动版本账（max）");
        assert_eq!(rows, SCHEMA_VERSION, "自愈不重复记账（行数 = 版本数）");
        // 既有行仍在且字段值不丢；TTL 位随列去、补列恒 NULL = 回永续
        let got = s2.get_memory(&ttl_id).await.unwrap().unwrap();
        assert_eq!(
            got.body, "自愈前的 TTL 记忆",
            "自愈不丢既有行（字段值不丢）"
        );
        assert_eq!(got.expires_at, None, "TTL 位随列去、补列恒 NULL = 回永续");
        // 自愈后新写 TTL 记忆照常：归一落库 + exclude 面语义完整
        let mut fresh = nm("自愈后的新 TTL 记忆");
        fresh.expires_at =
            Some(crate::backend::normalize_expires_at("2099-06-01T00:00:00Z").unwrap());
        let fr = s2.add_memory(&fresh).await.unwrap();
        assert_eq!(
            fr.expires_at.as_deref(),
            Some("2099-06-01T00:00:00.000000000Z"),
            "自愈后新写 TTL 归一照常"
        );
        let mut gone = nm("自愈后的已过期记忆");
        gone.expires_at =
            Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
        let g = s2.add_memory(&gone).await.unwrap();
        let vis = s2
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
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

    /// M96（v26）：v25 库升级到 v26 迁移路径（PG 臂，`pg_untrusted_
    /// conflicts_v21_upgrade` 同口径，与 sqlite `migrate_v24_adds_
    /// prospective_columns` 逐语义等价）——拆除 v25 增量（DROP INDEX +
    /// DROP COLUMN ×2 + 删版本账 25 行）还原 M91 时代形态 → 重连走迁移
    /// 链：两列出现、idx_memories_due 在场、版本账推进、存量行两字段
    /// NULL（零回填零漂移）、升级后能写挂账记忆并读回。
    #[tokio::test]
    async fn pg_prospective_v26_upgrade() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M96 v26 升级 PG 用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let old_id = {
            let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
                .await
                .unwrap();
            s.truncate_for_test().await.expect("truncate PG 测试表");
            let old = s.add_memory(&nm("v25 时代的普通记忆")).await.unwrap();
            // 还原 v25 形态：拆 v26 增量 + 删版本账 26 行（列在部分索引
            // 键位与 WHERE 里，拆序先 DROP INDEX 再 DROP COLUMN）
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
            sqlx::query("DELETE FROM schema_migrations WHERE version = 26")
                .execute(&s.pool)
                .await
                .unwrap();
            old.id
        };
        // 重连：current=25 < 26 → 迁移链套用 v26（ALTER ×2 + CREATE INDEX）
        let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .expect("v25 形态库重连应走 v26 迁移链而非报错");
        let max_ver: i64 = sqlx::query("SELECT COALESCE(MAX(version), 0) FROM schema_migrations")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert_eq!(max_ver, SCHEMA_VERSION, "版本账推进至链头");
        // 两列在场（pg_attribute 探针，与生产 migrate 同款）
        for col in ["trigger_at", "fired_at"] {
            let has: bool = sqlx::query_scalar(&format!(
                "SELECT EXISTS (SELECT 1 FROM pg_attribute \
                 WHERE attrelid = to_regclass('memories') AND attname = '{col}')"
            ))
            .fetch_one(&s2.pool)
            .await
            .unwrap();
            assert!(has, "v26 迁移补 memories.{col} 列");
        }
        // 部分索引在场
        let idx: Option<String> = sqlx::query("SELECT to_regclass('idx_memories_due')::text")
            .fetch_one(&s2.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
        assert!(idx.is_some(), "v25 迁移建 idx_memories_due 部分索引");
        // 存量行两字段 NULL（零回填零漂移）
        let got = s2.get_memory(&old_id).await.unwrap().unwrap();
        assert_eq!(got.trigger_at, None, "旧行 trigger_at NULL（零回填）");
        assert_eq!(got.fired_at, None, "旧行 fired_at NULL（零回填）");
        // 升级后能写挂账记忆并读回（TIMESTAMPTZ 绑定 → RETURNING 归一串）
        let mut due = nm("v25 升级后写入的挂账记忆");
        due.trigger_at = Some("2026-12-05T00:00:00Z".to_string());
        let d = s2.add_memory(&due).await.unwrap();
        assert_eq!(
            d.trigger_at.as_deref(),
            Some("2026-12-05T00:00:00.000000000Z"),
            "升级后 trigger_at 写入读回归一串（与 sqlite 同形）"
        );
        assert_eq!(d.fired_at, None, "写入面 fired_at 恒 None");
        drop(s2);
    }

    /// M96：v26 结构自愈（PG 臂，`pg_memories_ttl_self_heal` 同房式）——
    /// 版本账已记 26 但 trigger_at/fired_at 列与 idx_memories_due 被 DROP
    /// （DBA 残态）→ 重连探针重放 MIGRATE_V26 补列补索引；版本账不动、
    /// 行数据不动（触发位随列去、补列恒 NULL = 回普通记忆）。
    #[tokio::test]
    async fn pg_prospective_v26_self_heal() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，M96 v25 自愈 PG 用例跳过");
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
        let ver_row =
            sqlx::query("SELECT COALESCE(MAX(version), 0), count(*) FROM schema_migrations")
                .fetch_one(&s2.pool)
                .await
                .unwrap();
        let max_ver: i64 = ver_row.try_get(0).unwrap();
        let rows: i64 = ver_row.try_get(1).unwrap();
        assert_eq!(max_ver, SCHEMA_VERSION, "自愈不动版本账（max）");
        assert_eq!(rows, SCHEMA_VERSION, "自愈不重复记账（行数 = 版本数）");
        // 行数据不动（触发位随列去、补列恒 NULL）
        let got = s2.get_memory(&old_id).await.unwrap().unwrap();
        assert_eq!(got.trigger_at, None, "触发位随列去、补列恒 NULL");
        assert_eq!(got.fired_at, None);
        drop(s2);
    }

    /// M13-TB：gen_cache 自愈（M10-TA4 教义）——`schema_migrations` 已记
    /// v7 但表被 DROP → 重连补建**空表**（缓存行不恢复——下一请求指纹
    /// 未命中即重算补齐）；DAO 随即可用；版本账不动。
    #[tokio::test]
    async fn pg_self_heals_dropped_gen_cache() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，gen_cache 自愈用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        let s = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        s.truncate_for_test().await.expect("truncate PG 测试表");
        s.set_gen_cache("l0:s=8:l=15", r#"{"summary":"旧"}"#, "fp-old")
            .await
            .unwrap();
        assert!(
            s.get_gen_cache("l0:s=8:l=15").await.unwrap().is_some(),
            "前置：缓存行已落"
        );
        sqlx::query("DROP TABLE gen_cache")
            .execute(&s.pool)
            .await
            .unwrap();
        drop(s);

        let s2 = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        assert!(
            s2.get_gen_cache("l0:s=8:l=15").await.unwrap().is_none(),
            "自愈补建的是空表（缓存行不恢复）"
        );
        s2.set_gen_cache("l0:s=8:l=15", r#"{"summary":"新"}"#, "fp-new")
            .await
            .unwrap();
        assert_eq!(
            s2.get_gen_cache("l0:s=8:l=15")
                .await
                .unwrap()
                .unwrap()
                .fingerprint,
            "fp-new",
            "缓存 DAO 随即可用（重算即自愈）"
        );
    }

    /// R-M3-3：无 vector 扩展的库 connect → 明确报错（不静默降级）。
    /// 容器 lingtai_noext scratch 库 + 无权角色 lingtai_ro 实测
    /// （pgvector/pgvector 镜像内扩展文件常在，`lingtai` 超管能自行
    /// CREATE EXTENSION——真"不可用"场景须以无 CREATE 权限角色复现：
    /// `CREATE EXTENSION` → permission denied → connect 的 R-M3-3 报错）。
    #[tokio::test]
    async fn pg_connect_fails_without_vector_extension() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，扩展缺失用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        // 库名段 → lingtai_noext；凭据 → lingtai_ro（R-M3-7 测试环境预备：
        // 仅 CONNECT 权限角色，CREATE EXTENSION 必被服务端拒绝）
        let (base, creds_ok) = match dsn.rfind('/') {
            Some(i) => (
                format!("{}/lingtai_noext", &dsn[..i]),
                dsn.contains("lingtai:lingtai@"),
            ),
            None => panic!("LINGTAI_TEST_PG_DSN 非预期 URL 形：{dsn}"),
        };
        if !creds_ok {
            eprintln!(
                "skip-warn: LINGTAI_TEST_PG_DSN 凭据非 lingtai:lingtai，\
                       无权角色派生不出，扩展缺失用例跳过"
            );
            return;
        }
        let noext = base.replacen("lingtai:lingtai@", "lingtai_ro:lingtai_ro@", 1);
        let err = match PgStore::connect(&noext, 2, Bm25Backend::Tantivy).await {
            Ok(_) => panic!("无 vector 扩展（无权角色）的库必须 connect 报错"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("R-M3-3") && msg.contains("vector"),
            "扩展缺失应明确报错（R-M3-3）：{msg}"
        );
    }

    /// M16 F4（task-A review）：pg_search 扩展缺失分支的容器级锚定——
    /// 原 15432（pgvector 镜像：vector 在、pg_search 控制文件不存在）+
    /// 缺省 `Bm25Backend::PgSearch` connect → 三形态部署指引文案报错
    /// （不静默回退）。镜像 R-M3-3 vector 用例；错误发生在 migrate 之前，
    /// 不对共享库留任何副作用。
    ///
    /// 2026-11-24 布局修订（单容器三库 @15436）：环境守卫**前置到 connect
    /// 之前**——先经维护库（`postgres` 库）独立连接查 `pg_available_extensions`
    /// 再决定跳过。原实现 connect 成功后才查，在 pg_search 全局可用的实例
    /// （lingtai-pg17-all 三合一）上会以 PgSearch 模式完成整套迁移，把
    /// `idx_memories_bm25` 留在 tantivy 逃生舱库（lingtai_tantivy）里，
    /// 污染 `pgsearch_index_created_and_self_heals` 尾段的「逃生舱不建
    /// 索引」对照断言（实测假红）。前置探测不触业务库，跳过即零副作用。
    #[tokio::test]
    async fn pg_connect_fails_without_pg_search_extension() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，pg_search 缺失用例跳过");
            return;
        };
        let _g = PG_GUARD.lock().await;
        // 前置环境守卫：维护库连接探测 pg_search 可用性（不触业务库——
        // 单容器三库布局下 tantivy 库不容 PgSearch 模式 connect 副作用）。
        {
            let admin = match dsn.rfind('/') {
                Some(i) => format!("{}/postgres", &dsn[..i]),
                None => panic!("LINGTAI_TEST_PG_DSN 非预期 URL 形：{dsn}"),
            };
            if let Ok(pool) = sqlx::PgPool::connect(&admin).await {
                let has: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_available_extensions WHERE name = 'pg_search'",
                )
                .fetch_one(&pool)
                .await
                .unwrap_or(0);
                if has > 0 {
                    eprintln!(
                        "skip-warn: 测试服务端自带 pg_search（pg17-all 三合一布局），\
                         缺失分支不可复现且不做污染性 connect"
                    );
                    return;
                }
            }
        }
        let err = match PgStore::connect(&dsn, 2, Bm25Backend::PgSearch).await {
            Err(e) => e,
            Ok(_) => panic!("无 pg_search 扩展的库在缺省模式下必须 connect 报错"),
        };
        let msg = format!("{err:#}");
        assert!(
            msg.contains("pg_search 扩展不可用") && msg.contains("M16") && msg.contains("tantivy"),
            "pg_search 缺失应附三形态部署指引（含逃生舱）：{msg}"
        );
    }

    /// R-M3-5：pg_dump -Fc 产物非空；pg_restore 进 lingtai_test_restore
    /// 后读回快照前行（pg_dump/pg_restore 缺失 → skip-warn，两态皆合法）。
    #[tokio::test]
    async fn pg_snapshot_dump_and_restore() {
        let Some(dsn) = std::env::var("LINGTAI_TEST_PG_DSN").ok() else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，快照用例跳过");
            return;
        };
        let dump = dump_bin();
        let restore = std::env::var("PG_RESTORE_BIN").unwrap_or_else(|_| "pg_restore".into());
        if !tool_runs(&dump) || !tool_runs(&restore) {
            eprintln!(
                "skip-warn: {dump}/{restore} 不可用（本机未装 client 工具），\
                 快照恢复用例跳过"
            );
            return;
        }
        let _g = PG_GUARD.lock().await;
        let store = PgStore::connect(&dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        store.truncate_for_test().await.unwrap();
        store.add_memory(&nm("快照恢复记忆甲")).await.unwrap();
        store.add_memory(&nm("快照恢复记忆乙")).await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dump_path = dir.path().join("lingtai-test.dump");
        store.snapshot_to(&dump_path).await.unwrap();
        assert!(
            dump_path.is_file() && std::fs::metadata(&dump_path).unwrap().len() > 0,
            "dump 产物应落盘非空"
        );

        // scratch 库清零（重建 public + vector 扩展）后 pg_restore 读回
        let restore_dsn = std::env::var("LINGTAI_TEST_PG_RESTORE_DSN").unwrap_or_else(|_| {
            dsn.rsplit_once('/')
                .map(|(prefix, _)| format!("{prefix}/lingtai_test_restore"))
                .unwrap_or_else(|| dsn.clone())
        });
        {
            let pool = sqlx::PgPool::connect(&restore_dsn)
                .await
                .expect("lingtai_test_restore 库应已预建");
            sqlx::query("DROP SCHEMA public CASCADE")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("CREATE SCHEMA public")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        // 不用 --exit-on-error：client/server 版本错配时会话 SET 可被忽略
        // （如 PG18 客户端对 PG16 服务端的 transaction_timeout），是否真
        // 恢复成功以读回断言为准；非"ignored"类失败硬拒。
        // M6-B5：argv 口径对齐生产 snapshot_to——不传完整 DSN（密码走
        // PGPASSWORD env），测试子进程的 argv 同样不得对 ps 泄露凭据。
        let mut cmd = tokio::process::Command::new(&restore);
        cmd.arg("--dbname")
            .arg(strip_dsn_password(&restore_dsn))
            .arg("--no-owner")
            .arg("--no-privileges")
            .arg(&dump_path);
        if let Some(password) = dsn_password(&restore_dsn) {
            cmd.env("PGPASSWORD", password);
        }
        let out = cmd.output().await.unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        if !out.status.success() && !stderr.contains("errors ignored on restore") {
            panic!("pg_restore 失败：{stderr}");
        }
        let s2 = PgStore::connect(&restore_dsn, 2, Bm25Backend::Tantivy)
            .await
            .unwrap();
        let mems = s2
            .list_memories(None, None, None, None, None, 10, 0)
            .await
            .unwrap();
        assert_eq!(mems.len(), 2, "恢复库应读回快照前的两条记忆");
        assert!(
            mems.iter().any(|m| m.body == "快照恢复记忆甲"),
            "恢复内容应原样：{mems:?}"
        );
    }

    /// M3-4：门面注入 PG 后端——`Lingtai::snapshot` 产物名按后端取
    /// `.dump` 后缀（T2 Minor-2），落 `data_dir/backups/`（pg_dump 缺失 →
    /// skip-warn，两态皆合法）。
    #[tokio::test]
    async fn pg_facade_snapshot_names_dump_suffix() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，门面快照用例跳过");
            return;
        };
        let s = &case.store;
        if !tool_runs(&dump_bin()) {
            eprintln!(
                "skip-warn [pg]: pg_dump（{}）不可用，门面快照用例跳过",
                dump_bin()
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open_with_backend(dir.path(), Arc::new(s.clone()))
            .await
            .unwrap();
        let p = lt.snapshot().await.unwrap();
        assert!(
            p.starts_with(dir.path().join("backups")),
            "快照应落 data_dir/backups：{}",
            p.display()
        );
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("lingtai-") && name.ends_with(".dump"),
            "PG 后端快照应为 .dump 产物：{name}"
        );
        assert!(std::fs::metadata(&p).unwrap().len() > 0, "快照应落盘非空");
    }

    // ---- 评审修复轮 1：DSN 凭据不泄漏 ----

    /// Important-1：pg_dump 子进程 argv 不得含密码字面量（ps 全员可见渠道，
    /// 评审已实证抓取）——密码只经 PGPASSWORD env 传递。PG_DUMP_BIN 指向
    /// 捕获脚本实采子进程 argv+env 后断言（不真跑 pg_dump）。
    #[tokio::test]
    async fn pg_snapshot_dump_argv_hides_password() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，快照 argv 用例跳过");
            return;
        };
        let s = &case.store;
        // 合成带独特密码假值的 DSN（仅用于 snapshot_to 的 argv 拼装；
        // pool 字段复用已连句柄，DSN 本身不发起连接；guard 同样共享——
        // fake 不 connect，守卫语义不参与本用例）
        let fake = PgStore {
            pool: s.pool.clone(),
            _guard: s._guard.clone(),
            dsn: "postgres://lingtai:hunter2-secret@127.0.0.1:15432/lingtai_test".to_string(),
            dims: 2,
            bm25: Bm25Backend::Tantivy,
            edge_sync: Arc::new(std::sync::RwLock::new(None)),
            event_write_lock: s.event_write_lock.clone(),
        };
        let dir = tempfile::tempdir().unwrap();
        let argv_path = dir.path().join("capture.argv");
        let env_path = dir.path().join("capture.env");
        let script = dir.path().join("pg-dump-capture.sh");
        std::fs::write(
            &script,
            format!(
                // 捕获 argv/env 后按第 3 参（--file 临时名）落一个非空产物，
                // 供 M6-B2 原子写的 rename 步骤消费
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nenv > '{}'\n\
                 printf 'PGDUMP' > \"$3\"\nexit 0\n",
                argv_path.display(),
                env_path.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        // env 改动（unsafe：edition 2024 set_var/remove_var 需 unsafe）先还原
        // 再断言，panic 也不污染后续用例；PG_GUARD 已保证期间无并行读家
        let prev = std::env::var("PG_DUMP_BIN").ok();
        unsafe { std::env::set_var("PG_DUMP_BIN", &script) };
        let dst = dir.path().join("snap.dump");
        let result = fake.snapshot_to(&dst).await;
        match prev {
            Some(v) => unsafe { std::env::set_var("PG_DUMP_BIN", v) },
            None => unsafe { std::env::remove_var("PG_DUMP_BIN") },
        }
        result.unwrap();

        let argv = std::fs::read_to_string(&argv_path).unwrap();
        let envs = std::fs::read_to_string(&env_path).unwrap();
        assert!(
            !argv.contains("hunter2-secret"),
            "argv（ps 可见）不得含密码字面量：{argv}"
        );
        assert!(
            !argv.contains("postgres://lingtai:"),
            "argv 不得回退为完整 DSN：{argv}"
        );
        assert!(
            argv.contains("127.0.0.1") && argv.contains("lingtai_test"),
            "argv 应保留非敏感连接定位（host/库名）：{argv}"
        );
        let pgpassword = envs
            .lines()
            .find(|l| l.starts_with("PGPASSWORD="))
            .unwrap_or_else(|| panic!("密码应经 PGPASSWORD env 传递给 pg_dump：\n{envs}"));
        assert!(
            pgpassword.contains("hunter2-secret"),
            "PGPASSWORD 应承载原密码"
        );
    }

    /// M6-B2（R-M6-2）：pg_dump 失败（PG_DUMP_BIN 指向恒败脚本）→ 正式名
    /// **不存在**——半成品只可能以 `<正式名>.tmp` 形态残留（下一轮快照
    /// 覆盖 + 启动清扫），恢复侧只认正式名即天然安全。
    #[tokio::test]
    async fn pg_snapshot_failure_leaves_no_official_file() {
        let Some(case) = pg_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，pg 快照失败原子性用例跳过");
            return;
        };
        let s = &case.store;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("pg-dump-fail.sh");
        std::fs::write(&script, "#!/bin/sh\nexit 1\n").unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let prev = std::env::var("PG_DUMP_BIN").ok();
        unsafe { std::env::set_var("PG_DUMP_BIN", &script) };
        let dst = dir.path().join("snap.dump");
        let result = s.snapshot_to(&dst).await;
        match prev {
            Some(v) => unsafe { std::env::set_var("PG_DUMP_BIN", v) },
            None => unsafe { std::env::remove_var("PG_DUMP_BIN") },
        }
        assert!(result.is_err(), "恒败 pg_dump 应报错");
        assert!(
            !dst.exists(),
            "失败时正式名不得存在（原子性：半成品只在 .tmp）"
        );
    }

    /// Important-2：connect 失败的错误链不含 DSN 密码（redact 脱敏，保留
    /// host/port/db 定位信息）。对 RFC 2606 保留域（DNS 快速 NXDOMAIN，
    /// 不依赖测试库与网络端口）实测。
    #[tokio::test]
    async fn pg_connect_error_redacts_password() {
        let err = match PgStore::connect(
            "postgres://lingtai:hunter2-secret@lingtai-nx.invalid:5432/lingtai_test",
            2,
            Bm25Backend::Tantivy,
        )
        .await
        {
            Ok(_) => panic!(".invalid 域应解析失败"),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
        assert!(
            !msg.contains("hunter2-secret"),
            "错误链不得含密码字面量：{msg}"
        );
        assert!(msg.contains("***"), "脱敏占位应保留：{msg}");
        assert!(
            msg.contains("lingtai-nx.invalid") && msg.contains("lingtai_test"),
            "应保留 host/库名等定位信息：{msg}"
        );
    }

    /// DSN 凭据三函数的纯函数矩阵（URL/keyword/无密码/编码各形态）。
    #[test]
    fn dsn_credential_helpers_matrix() {
        // URL 形：密码 percent-decode，剥后 argv 形保 user@ 与 query 尾
        let dsn = "postgres://lingtai:p%40ss@h.example:5432/lingtai_test?sslmode=require";
        assert_eq!(dsn_password(dsn).as_deref(), Some("p@ss"));
        assert_eq!(
            strip_dsn_password(dsn),
            "postgres://lingtai@h.example:5432/lingtai_test?sslmode=require"
        );
        assert_eq!(
            redact_dsn(dsn),
            "postgres://lingtai:***@h.example:5432/lingtai_test?sslmode=require"
        );
        // URL 形无密码 / 无 userinfo：三函数均恒等（无物可泄）
        for dsn in [
            "postgres://lingtai@h.example:5432/lingtai_test",
            "postgres://h.example:5432/lingtai_test",
            "postgres://lingtai:@h.example/lingtai_test",
        ] {
            assert_eq!(dsn_password(dsn), None);
            assert_eq!(strip_dsn_password(dsn), dsn);
            assert_eq!(redact_dsn(dsn), dsn);
        }
        // keyword 形：取 token、剥 token、redact 截断（含空格引号值不留残片）
        let kw = "host=h.example port=5432 dbname=lingtai_test password=sekrit application_name=x";
        assert_eq!(dsn_password(kw).as_deref(), Some("sekrit"));
        assert_eq!(
            strip_dsn_password(kw),
            "host=h.example port=5432 dbname=lingtai_test application_name=x"
        );
        assert_eq!(
            redact_dsn("host=h password='a b c' dbname=d"),
            "host=h password=***"
        );
        // T2-Minor（M3-4 收编）：keyword 形引号含空格密码——token 按引号
        // 整体切分：strip 不在 argv 留残片、dsn_password 取到全值
        let kwq =
            "host=h.example port=5432 dbname=lingtai_test password='a b c' application_name=x";
        assert_eq!(dsn_password(kwq).as_deref(), Some("a b c"));
        assert_eq!(
            strip_dsn_password(kwq),
            "host=h.example port=5432 dbname=lingtai_test application_name=x"
        );
        assert_eq!(
            redact_dsn(kwq),
            "host=h.example port=5432 dbname=lingtai_test password=***"
        );
        // M6-B4（双引号边界）：libpq 双引号包裹值与单引号同权——整体切分
        // （strip 零残片）、取值去双引号包裹；外层单引号内的双引号是字面量
        let kwq2 =
            "host=h.example port=5432 dbname=lingtai_test password=\"a b c\" application_name=x";
        assert_eq!(dsn_password(kwq2).as_deref(), Some("a b c"));
        assert_eq!(
            strip_dsn_password(kwq2),
            "host=h.example port=5432 dbname=lingtai_test application_name=x",
            "双引号值不得按空白切碎留 argv 残片"
        );
        assert_eq!(
            redact_dsn(kwq2),
            "host=h.example port=5432 dbname=lingtai_test password=***"
        );
        let nested = "host=h.example password='a \"b\" c' dbname=lingtai_test";
        assert_eq!(
            dsn_password(nested).as_deref(),
            Some("a \"b\" c"),
            "外层单引号包裹期间双引号是字面量（不切换状态）"
        );
        assert_eq!(
            strip_dsn_password(nested),
            "host=h.example dbname=lingtai_test"
        );
        // 非 DSN 形（如纯 dbname）：恒等透传
        assert_eq!(dsn_password("lingtai_test"), None);
        assert_eq!(strip_dsn_password("lingtai_test"), "lingtai_test");
        assert_eq!(redact_dsn("lingtai_test"), "lingtai_test");
    }

    // ---- M16（spec §12.12-4/7）：pg_search 主路径（单容器三库矩阵下 =
    //      lingtai-pg17-all @15436 /lingtai_test，LINGTAI_TEST_PGSEARCH_DSN
    //      skip-if-missing 门） ----

    /// 语料行（过滤矩阵/命中集用）：字段全显式（不复用 `nm` 的缺省——
    /// 矩阵需要交错分布）。
    fn m16m(
        body: &str,
        type_: MemoryType,
        status: MemoryStatus,
        scope: &str,
        title: Option<&str>,
    ) -> NewMemory {
        NewMemory {
            type_,
            scope: scope.into(),
            title: title.map(str::to_string),
            body: body.into(),
            confidence: 0.6,
            status,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    /// 通道分叉基础矩阵（无需容器）：sqlite 恒 false + trait 默认 `None`；
    /// 15432（pgvector，无 pg_search）显式 tantivy → false + `None`；
    /// 15433（pg_search）→ true + `Some`。
    #[tokio::test]
    async fn bm25_native_flags_and_default_fallback() {
        // sqlite：恒 false；默认实现 Ok(None)（回落 tantivy 的语义源）
        let dir = tempfile::tempdir().unwrap();
        let sqlite = SqliteStore::open_with_dims(&dir.path().join("lingtai.db"), 2).unwrap();
        assert!(!sqlite.bm25_native(), "sqlite 恒本地 tantivy（M16 零变化）");
        assert!(
            sqlite
                .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
                .await
                .unwrap()
                .is_none(),
            "trait 默认实现返回 None（不覆写 = 回落）"
        );
        // 15432：tantivy 逃生舱 → false + None（= M16 前现状）
        if let Some(case) = pg_only().await {
            let pg = &case.store;
            assert!(!pg.bm25_native(), "tantivy 逃生舱不承担内置 BM25");
            assert!(
                pg.bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
                    .await
                    .unwrap()
                    .is_none(),
                "逃生舱 bm25_search → None（门面回落本地 tantivy）"
            );
        } else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，tantivy 逃生舱断言跳过");
        }
        // 15433：pg_search 主路径 → true + Some
        if let Some(case) = pgsearch_only().await {
            let pgs = &case.store;
            assert!(pgs.bm25_native(), "pg_search 模式承担内置 BM25");
            let hits = pgs
                .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
                .await
                .unwrap()
                .expect("pg_search 模式返回 Some");
            assert!(hits.is_empty(), "空库 0 命中（不报错）");
        } else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pgsearch 断言跳过");
        }
    }

    /// Bm25Backend::parse 矩阵（serve/cli 两入口同源收口的语义源）+ 版本
    /// 代际判定纯函数（R-M16-6）：未知值报错；0.25 边界（含）/0.24（不含）
    /// /1.x（major 优先）；垃圾串 fail-closed。
    #[test]
    fn bm25_backend_parse_and_extversion_matrix() {
        assert_eq!(
            Bm25Backend::parse("pg_search").unwrap(),
            Bm25Backend::PgSearch
        );
        assert_eq!(Bm25Backend::parse("tantivy").unwrap(), Bm25Backend::Tantivy);
        for bad in ["lucene", "", "PG_SEARCH", "pgsearch"] {
            let err = Bm25Backend::parse(bad).unwrap_err();
            assert!(
                format!("{err:#}").contains(bad),
                "未知取值错误应回显原值：{err:#}"
            );
        }
        assert_eq!(Bm25Backend::PgSearch.as_str(), "pg_search");
        assert_eq!(Bm25Backend::Tantivy.as_str(), "tantivy");
        // extversion 代际（≥ 0.25）
        assert!(extversion_at_least("0.27.0", 0, 25));
        assert!(extversion_at_least("0.25.0", 0, 25), "边界含");
        assert!(extversion_at_least("1.0.0", 0, 25), "major 优先");
        assert!(extversion_at_least("0.27", 0, 25), "两段式");
        assert!(!extversion_at_least("0.24.9", 0, 25));
        assert!(!extversion_at_least("0.17.2", 0, 25), "旧 API 代际");
        assert!(!extversion_at_least("garbage", 0, 25), "垃圾串 fail-closed");
    }

    /// **中文 OR 命中集合级断言**（spec §12.12-6，R-M16-3：跨后端只比
    /// 命中 id 集合，不比 BM25 分数/顺序）：同数据同查询，pg_search 与
    /// sqlite(tantivy) 的命中行一致（以 scope 为可比键——两库各自生成
    /// ULID）。语料（**全部用两侧 jieba 均独立成词的锚点**——pdb.jieba
    /// search_mode 保留复合词子词，复合词锚点（如「连接池」）会造成
    /// pg 侧子词命中而 tantivy 侧不命中的召回差，语义差异如实留给
    /// 报告记录）：A 只含「连接」、B 只含「耗尽」、C 双词并存（pending
    /// 也可见）、D conflict 不可见、E 无重叠——OR 语义由 A/B 各命中一
    /// 词佐证。
    #[tokio::test]
    async fn pgsearch_bm25_or_hit_set_matches_sqlite_tantivy() {
        let corpus = [
            ("team:eq-a", "服务连接失败的重试手册", MemoryStatus::Active),
            (
                "team:eq-b",
                "线程池耗尽告警的处理手册",
                MemoryStatus::Active,
            ),
            ("team:eq-c", "排查连接耗尽的运维手册", MemoryStatus::Pending),
            ("team:eq-d", "数据库冲突条目不可见", MemoryStatus::Conflict),
            ("team:eq-e", "前端样式主题配置指南", MemoryStatus::Active),
        ];
        // id → scope 可比键（两库各自生成 ULID，scope 是跨后端可比键）
        let scope_keys = |hits: &[SearchHit],
                          by_id: &std::collections::HashMap<String, String>|
         -> Vec<String> {
            let mut out: Vec<String> = hits
                .iter()
                .map(|h| by_id.get(&h.id).cloned().unwrap_or_default())
                .collect();
            out.sort();
            out
        };
        // sqlite（tantivy）
        let dir = tempfile::tempdir().unwrap();
        let lt_sqlite = Lingtai::open_with_dims(dir.path(), 2).unwrap();
        for (sc, body, st) in &corpus {
            lt_sqlite
                .add(m16m(body, MemoryType::Semantic, st.clone(), sc, None))
                .await
                .unwrap();
        }
        let sqlite_by_id: std::collections::HashMap<String, String> = lt_sqlite
            .store
            .list_memories(None, None, None, None, None, u32::MAX, 0)
            .await
            .unwrap()
            .into_iter()
            .map(|m| (m.id, m.scope))
            .collect();
        let sqlite_hits = lt_sqlite
            .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
            .await
            .unwrap();
        // pg（pg_search）
        if let Some(case) = pgsearch_only().await {
            let pgs = &case.store;
            let dir2 = tempfile::tempdir().unwrap();
            let lt_pg = Lingtai::open_with_backend(dir2.path(), Arc::new(pgs.clone()))
                .await
                .unwrap();
            for (sc, body, st) in &corpus {
                lt_pg
                    .add(m16m(body, MemoryType::Semantic, st.clone(), sc, None))
                    .await
                    .unwrap();
            }
            let pg_by_id: std::collections::HashMap<String, String> = lt_pg
                .store
                .list_memories(None, None, None, None, None, u32::MAX, 0)
                .await
                .unwrap()
                .into_iter()
                .map(|m| (m.id, m.scope))
                .collect();
            let pg_hits = lt_pg
                .hybrid_search("连接 耗尽", &MemFilter::default(), 10)
                .await
                .unwrap();
            assert_eq!(
                scope_keys(&sqlite_hits, &sqlite_by_id),
                scope_keys(&pg_hits, &pg_by_id),
                "同数据同查询：命中行集合跨后端等价（R-M16-3 集合级口径）"
            );
            // 双方都必须命中 a/b/c（OR 语义）且不含 d/e
            let got = scope_keys(&pg_hits, &pg_by_id);
            assert_eq!(
                got,
                vec![
                    "team:eq-a".to_string(),
                    "team:eq-b".into(),
                    "team:eq-c".into()
                ],
                "OR 命中 = {{a,b,c}}（conflict 不可见、无重叠不命中）"
            );
        } else {
            eprintln!(
                "skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，\
                 pg_search 跨后端命中集断言跳过（sqlite 侧断言如下仍跑）"
            );
            let got = scope_keys(&sqlite_hits, &sqlite_by_id);
            assert_eq!(
                got,
                vec![
                    "team:eq-a".to_string(),
                    "team:eq-b".into(),
                    "team:eq-c".into()
                ],
                "sqlite(tantivy) OR 命中 3 条（conflict 不可见、无重叠不命中）"
            );
        }
    }

    /// 过滤下推矩阵（trait 面直调 `bm25_search`）：status 归一（默认
    /// active|pending / 显式单态 / conflict 空集 0 命中）、scope 精确与
    /// 尾星前缀（substr 等值，非 LIKE）、type 等值、created_at 闭区间
    /// 两端恰好命中、纯星 Invalid。
    #[tokio::test]
    async fn pgsearch_bm25_filter_pushdown_matrix() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，过滤下推矩阵跳过");
            return;
        };
        let pgs = &case.store;
        // 插入序 = created_at 严格升序（行间 2ms，PG µs 精度确定性分隔）
        let s1 = pgs
            .add_memory(&m16m(
                "过滤矩阵正文连接耗尽甲",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                None,
            ))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let s2 = pgs
            .add_memory(&m16m(
                "过滤矩阵正文连接耗尽乙",
                MemoryType::Semantic,
                MemoryStatus::Pending,
                "team:eng:be",
                None,
            ))
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let s3 = pgs
            .add_memory(&m16m(
                "过滤矩阵正文连接耗尽丙",
                MemoryType::Procedural,
                MemoryStatus::Active,
                "team:ops",
                None,
            ))
            .await
            .unwrap();
        let s4 = pgs
            .add_memory(&m16m(
                "过滤矩阵正文连接耗尽丁",
                MemoryType::Semantic,
                MemoryStatus::Conflict,
                "personal:hjx",
                None,
            ))
            .await
            .unwrap();
        let _ = s4;
        let tokens = vec!["连接".to_string(), "耗尽".to_string()];
        async fn ids_of(pgs: &PgStore, tokens: &[String], f: &MemFilter) -> Vec<String> {
            let mut ids: Vec<String> = pgs
                .bm25_search(tokens, f, 20)
                .await
                .unwrap()
                .expect("pg_search Some")
                .into_iter()
                .map(|h| h.id)
                .collect();
            ids.sort();
            ids
        }
        let expect = |ms: &[&Memory]| -> Vec<String> {
            let mut v: Vec<String> = ms.iter().map(|m| m.id.clone()).collect();
            v.sort();
            v
        };

        // 默认：active|pending 可见（s4 conflict 不可见）
        assert_eq!(
            ids_of(pgs, &tokens, &MemFilter::default()).await,
            expect(&[&s1, &s2, &s3]),
            "默认过滤：conflict 不可见"
        );
        // status 显式
        let f = MemFilter {
            status: Some(MemoryStatus::Active),
            ..MemFilter::default()
        };
        assert_eq!(
            ids_of(pgs, &tokens, &f).await,
            expect(&[&s1, &s3]),
            "status=Active"
        );
        let f = MemFilter {
            status: Some(MemoryStatus::Pending),
            ..MemFilter::default()
        };
        assert_eq!(
            ids_of(pgs, &tokens, &f).await,
            expect(&[&s2]),
            "status=Pending"
        );
        let f = MemFilter {
            status: Some(MemoryStatus::Conflict),
            ..MemFilter::default()
        };
        assert!(
            ids_of(pgs, &tokens, &f).await.is_empty(),
            "conflict 空集 → 0 命中"
        );
        // scope 精确 / 前缀
        let f = MemFilter {
            scope: Some(vec!["team:eng".into()]),
            ..MemFilter::default()
        };
        assert_eq!(
            ids_of(pgs, &tokens, &f).await,
            expect(&[&s1]),
            "scope 精确等值"
        );
        let f = MemFilter {
            scope: Some(vec!["team:eng*".into()]),
            ..MemFilter::default()
        };
        assert_eq!(
            ids_of(pgs, &tokens, &f).await,
            expect(&[&s1, &s2]),
            "scope 前缀命中子树"
        );
        // type
        let f = MemFilter {
            type_: Some(vec![MemoryType::Procedural]),
            ..MemFilter::default()
        };
        assert_eq!(ids_of(pgs, &tokens, &f).await, expect(&[&s3]), "type 等值");
        // created_at 闭区间：两端恰好命中（since=s2 → {s2,s3}；until=s2 → {s1,s2}）
        let r = crate::backend::TimeRange::parse_opt(Some(s2.created_at.as_str()), None)
            .unwrap()
            .unwrap();
        let f = MemFilter {
            time: Some(r),
            ..MemFilter::default()
        };
        assert_eq!(
            ids_of(pgs, &tokens, &f).await,
            expect(&[&s2, &s3]),
            "since 闭下界恰好命中"
        );
        let r = crate::backend::TimeRange::parse_opt(None, Some(s2.created_at.as_str()))
            .unwrap()
            .unwrap();
        let f = MemFilter {
            time: Some(r),
            ..MemFilter::default()
        };
        assert_eq!(
            ids_of(pgs, &tokens, &f).await,
            expect(&[&s1, &s2]),
            "until 闭上界恰好命中"
        );
        // 纯星 → Invalid（与 tantivy/knn 同 400 语义）
        let f = MemFilter {
            scope: Some(vec!["*".into()]),
            ..MemFilter::default()
        };
        let err = pgs.bm25_search(&tokens, &f, 10).await.unwrap_err();
        assert!(
            err.downcast_ref::<CoreError>().is_some(),
            "纯星应 CoreError：{err:#}"
        );
    }

    /// M45（R-M45-1 旁锚）：pg_search 引擎通道的 token 传法**无独立 DSL
    /// 解析面**——`|||` 数组元素按字面 term 匹配（容器实证 15433：`连*`/
    /// `title:连接`/`"连接"` 均不解释不报错），M43 的 DSL 炸只存在于本地
    /// tantivy 严格解析口。本用例锁该字面量语义：DSL 语法字符承载 token
    /// 恒 Ok（空或字面命中），防未来换 `|||` 形态时引入解析面而回归。
    #[tokio::test]
    async fn pgsearch_bm25_dsl_bearing_tokens_never_error() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，DSL token 字面量锁跳过");
            return;
        };
        let pgs = &case.store;
        let anchor = pgs
            .add_memory(&m16m(
                "连接耗尽时的排查与重试手册",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                None,
            ))
            .await
            .unwrap();
        // M43 实证 DSL 炸样本的 token 形态（jieba 切分产物含独立标点与
        // 字段前缀词）——字面量语义下不炸：Ok(Some(空)) 或字面命中
        for tokens in [
            vec![":".to_string()],
            vec!["\"".to_string()],
            vec!["[".to_string()],
            vec!["personal:hjx".to_string()],
            vec!["error".to_string(), ":".to_string(), "连接".to_string()],
            vec!["AND".to_string()],
        ] {
            let hits = pgs
                .bm25_search(&tokens, &MemFilter::default(), 10)
                .await
                .unwrap_or_else(|e| {
                    panic!("pg_search 通道 DSL token 不得 Err：{tokens:?} -> {e:#}")
                })
                .expect("pg_search Some");
            assert!(
                hits.iter().all(|h| h.id == anchor.id),
                "字面量语义：至多命中字面锚点行：{tokens:?}"
            );
        }
        // 字面命中对照：混着独立 `:` token 的合法词仍按字面召回锚点行
        let hits = pgs
            .bm25_search(
                &["error".to_string(), ":".to_string(), "连接".to_string()],
                &MemFilter::default(),
                10,
            )
            .await
            .unwrap()
            .expect("pg_search Some");
        assert!(
            hits.iter().any(|h| h.id == anchor.id),
            "坏 token 不得拖垮字面合法词召回（`连接` 命中锚点行）"
        );
    }

    /// 空 token 数组 → `Some(vec![])`（0 命中短路，与 tantivy 空查询
    /// 语义对齐）；有行有词时非空对照。
    #[tokio::test]
    async fn pgsearch_bm25_empty_tokens_short_circuit() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，空 token 短路跳过");
            return;
        };
        let pgs = &case.store;
        pgs.add_memory(&m16m(
            "空token短路正文锚点连接",
            MemoryType::Semantic,
            MemoryStatus::Active,
            "team:eng",
            None,
        ))
        .await
        .unwrap();
        let hits = pgs
            .bm25_search(&[], &MemFilter::default(), 10)
            .await
            .unwrap()
            .expect("pg_search Some");
        assert!(hits.is_empty(), "空 token 数组 = 0 命中");
        // 查询串分词为空（纯空白）同款短路经门面 tokenize_query 承担，
        // 此处直锚 store 面：同词非空命中对照
        let hits = pgs
            .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
            .await
            .unwrap()
            .expect("pg_search Some");
        assert_eq!(hits.len(), 1, "非空 token 对照命中");
    }

    /// UPDATE（pending→active→conflict）与 DELETE 后即时可见（写路径
    /// 零改动——pg_search 索引随语句即时维护，容器实证的测试锚定）。
    #[tokio::test]
    async fn pgsearch_bm25_update_delete_immediate_visibility() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，UPDATE/DELETE 可见性跳过");
            return;
        };
        let pgs = &case.store;
        let m = pgs
            .add_memory(&m16m(
                "状态流转可见性正文锚点连接",
                MemoryType::Semantic,
                MemoryStatus::Pending,
                "team:eng",
                None,
            ))
            .await
            .unwrap();
        let tokens = vec!["连接".to_string()];
        let hit_ids = || async {
            pgs.bm25_search(&tokens, &MemFilter::default(), 10)
                .await
                .unwrap()
                .expect("pg_search Some")
                .into_iter()
                .map(|h| h.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(hit_ids().await, vec![m.id.clone()], "pending 默认可见");

        // pending → active：仍命中（UPDATE 后即时）
        pgs.set_status(&m.id, MemoryStatus::Active, "human:hjx", "批准")
            .await
            .unwrap();
        assert_eq!(hit_ids().await, vec![m.id.clone()], "active 后即时仍命中");

        // active → conflict：即时不可见
        pgs.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
            .await
            .unwrap();
        assert!(hit_ids().await.is_empty(), "conflict 后即时不可见");

        // 翻回 active：命中恢复
        pgs.set_status(&m.id, MemoryStatus::Active, "human:hjx", "复核恢复")
            .await
            .unwrap();
        assert_eq!(hit_ids().await, vec![m.id.clone()], "翻回 active 命中恢复");

        // DELETE（物理删，经 SQL——DAO 无删除口；先清版本链快照避免 FK）
        sqlx::query("DELETE FROM memory_versions WHERE memory_id = $1")
            .bind(&m.id)
            .execute(&pgs.pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM memories WHERE id = $1")
            .bind(&m.id)
            .execute(&pgs.pool)
            .await
            .unwrap();
        assert!(hit_ids().await.is_empty(), "DELETE 后即时消失");
    }

    /// Rust tiebreak 确定性（spec §12.12-4）：SQL 只排 score（TopK 下推），
    /// 同分行库内序不定——`(score DESC, id ASC)` 由 Rust 侧稳定排序承担。
    /// 三条完全同构正文（等长同词频 → BM25 精确同分）必须按 id 升序返回。
    #[tokio::test]
    async fn pgsearch_bm25_tiebreak_same_score_id_asc() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，tiebreak 确定性跳过");
            return;
        };
        let pgs = &case.store;
        let mut ids = Vec::new();
        for i in 0..3 {
            let m = pgs
                .add_memory(&m16m(
                    "同分判定正文完全一致锚点词组",
                    MemoryType::Semantic,
                    MemoryStatus::Active,
                    &format!("team:tie{i}"),
                    None,
                ))
                .await
                .unwrap();
            ids.push(m.id);
        }
        let mut sorted_ids = ids.clone();
        sorted_ids.sort();
        let hits = pgs
            .bm25_search(
                &["锚点".to_string(), "词组".to_string()],
                &MemFilter::default(),
                10,
            )
            .await
            .unwrap()
            .expect("pg_search Some");
        assert_eq!(hits.len(), 3, "三条同构正文全命中");
        // 同分锚定（等长同词频 → BM25 同分；f32 舍入容差）
        for w in hits.windows(2) {
            assert!(
                (w[0].score - w[1].score).abs() < 1e-5,
                "语料前提：同构正文应同分（{:?}）",
                hits.iter().map(|h| h.score).collect::<Vec<_>>()
            );
        }
        // tiebreak：同分 id 升序
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            sorted_ids,
            "同分必须按 id 升序（Rust 侧确定性 tiebreak）"
        );
        // 顺序断言仅同后端内（R-M16-3）：同库重复查询序稳定
        let again = pgs
            .bm25_search(
                &["锚点".to_string(), "词组".to_string()],
                &MemFilter::default(),
                10,
            )
            .await
            .unwrap()
            .expect("pg_search Some");
        assert_eq!(
            again.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            "同后端重复查询序稳定"
        );
    }

    /// title NULL 行：body 命中不受影响（`title ||| $1` 对 NULL 安全）；
    /// 仅 title 含词的查询不误伤 NULL 行。
    #[tokio::test]
    async fn pgsearch_bm25_null_title_rows() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，NULL title 行为跳过");
            return;
        };
        let pgs = &case.store;
        let null_title = pgs
            .add_memory(&m16m(
                "空标题正文包含连接锚点",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                None,
            ))
            .await
            .unwrap();
        let titled = pgs
            .add_memory(&m16m(
                "正文不含查询词的内容",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                // ASCII 锚点：两侧 jieba 均整词保留（中文复合词有子词召回差）
                Some("uniquetitle"),
            ))
            .await
            .unwrap();
        // body 词：NULL title 行照常命中（OR 右支 body 命中即真）
        let hits = pgs
            .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
            .await
            .unwrap()
            .expect("pg_search Some");
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![null_title.id.clone()],
            "NULL title 行经 body 命中"
        );
        // title 词：只命中 titled 行，NULL title 行不参与不报错
        let hits = pgs
            .bm25_search(&["uniquetitle".to_string()], &MemFilter::default(), 10)
            .await
            .unwrap()
            .expect("pg_search Some");
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![titled.id.clone()],
            "title 词只命中有标题行"
        );
    }

    /// connect 建索引 + 自愈（spec §12.12-5）：pg_search 模式 connect 后
    /// `idx_memories_bm25` 在场且版本账记 9；DROP INDEX 后重连自愈重建。
    /// 对照（15432，tantivy 逃生舱）：账照记 9 但不建索引、`bm25_native`
    /// false（R-M16-1 条件分叉）。
    #[tokio::test]
    async fn pgsearch_index_created_and_self_heals() {
        if let Ok(dsn) = std::env::var("LINGTAI_TEST_PGSEARCH_DSN") {
            let _g = PG_GUARD.lock().await;
            let s = PgStore::connect(&dsn, 2, Bm25Backend::PgSearch)
                .await
                .unwrap();
            s.truncate_for_test().await.unwrap();
            async fn has_idx(pool: &PgPool) -> bool {
                sqlx::query("SELECT 1 FROM pg_indexes WHERE indexname = 'idx_memories_bm25'")
                    .fetch_optional(pool)
                    .await
                    .unwrap()
                    .is_some()
            }
            assert!(
                has_idx(&s.pool).await,
                "pg_search 模式 connect 应建 idx_memories_bm25"
            );
            let v9: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = 9")
                .fetch_one(&s.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
            assert_eq!(v9, 1, "版本账记 9");

            // DROP INDEX → 重连自愈重建（索引为 BM25 通道硬依赖）
            sqlx::query("DROP INDEX idx_memories_bm25")
                .execute(&s.pool)
                .await
                .unwrap();
            drop(s);
            let s2 = PgStore::connect(&dsn, 2, Bm25Backend::PgSearch)
                .await
                .unwrap();
            assert!(
                has_idx(&s2.pool).await,
                "索引缺失时 connect 自愈重建（spec §12.12-5）"
            );
            // 自愈后检索通道可用（heal→search e2e）
            let m = s2
                .add_memory(&m16m(
                    "自愈后检索正文连接锚点",
                    MemoryType::Semantic,
                    MemoryStatus::Active,
                    "team:eng",
                    None,
                ))
                .await
                .unwrap();
            let hits = s2
                .bm25_search(&["连接".to_string()], &MemFilter::default(), 10)
                .await
                .unwrap()
                .expect("pg_search Some");
            assert_eq!(
                hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
                vec![m.id.clone()],
                "自愈索引上 BM25 命中"
            );
        }

        // 对照：15432 tantivy 逃生舱——账记 9 但不建索引
        if let Ok(dsn2) = std::env::var("LINGTAI_TEST_PG_DSN") {
            let _g = PG_GUARD.lock().await;
            let s = PgStore::connect(&dsn2, 2, Bm25Backend::Tantivy)
                .await
                .unwrap();
            let has: bool = sqlx::query(
                "SELECT EXISTS(SELECT 1 FROM pg_indexes WHERE indexname = 'idx_memories_bm25')",
            )
            .fetch_one(&s.pool)
            .await
            .unwrap()
            .try_get(0)
            .unwrap();
            assert!(!has, "tantivy 逃生舱不建 bm25 索引（不探测不建）");
            let v9: i64 = sqlx::query("SELECT COUNT(*) FROM schema_migrations WHERE version = 9")
                .fetch_one(&s.pool)
                .await
                .unwrap()
                .try_get(0)
                .unwrap();
            assert_eq!(v9, 1, "tantivy 逃生舱照记 v9（R-M16-1 条件分叉）");
        } else {
            eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，tantivy 逃生舱对照跳过");
        }
    }

    /// 门面 e2e（修项 6 + 分路接线）：pg_search 模式 `open_with_backend`
    /// 不建 tantivy 目录（in-RAM 占位、不写入——add 后 data_dir/index 不
    /// 存在）；hybrid（纯 BM25 路，无 embedder）经引擎通道命中；facade
    /// set_status 后即时不可见；同步 [`Lingtai::search`]（M1 契约，恒
    /// tantivy）在 pg_search 形态返回空（契约面文档化锚定）。
    #[tokio::test]
    async fn pgsearch_facade_search_via_engine_tantivy_untouched() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，门面 e2e 跳过");
            return;
        };
        let pgs = &case.store;
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs.clone()))
            .await
            .unwrap();
        assert!(
            !dir.path().join("index").exists(),
            "pg_search 模式不建 tantivy 索引目录（in-RAM 占位）"
        );
        let m = lt
            .add(m16m(
                "门面通道正文连接锚点",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                Some("门面通道标题"),
            ))
            .await
            .unwrap();
        assert!(
            !dir.path().join("index").exists(),
            "add 后 tantivy 目录仍不存在（写入门控）"
        );
        // hybrid（无 embedder → 纯 BM25 路）经 pg_search 通道命中
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![m.id.clone()],
            "hybrid 纯 BM25 路经 pg_search 命中"
        );
        assert!(!hits[0].snippet.is_empty(), "snippet 兜底非空（正文摘要）");
        // facade set_status → 引擎通道即时不可见
        lt.set_status(&m.id, MemoryStatus::Conflict, "dream", "audit: 矛盾")
            .await
            .unwrap();
        let hits = lt
            .hybrid_search("连接", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(hits.is_empty(), "conflict 后 hybrid 即时不可见");
        // M1 契约同步口恒 tantivy（pg_search 形态为空索引——返回空命中）
        let sync = lt.search("连接", &MemFilter::default(), 10).unwrap();
        assert!(
            sync.is_empty(),
            "同步 search（M1 契约）恒 tantivy：pg_search 形态空命中（文档化行为）"
        );
    }

    /// M17 组合测试：pg_search 主路径 × 查询改写——语料只含改写关键词、
    /// 与原查询**零词重叠**（未改写时不可见 = 前置对照），wiremock chat
    /// 回关键词 → `hybrid_search` 命中只能来自改写产物（BM25 引擎通道
    /// 吃到改写串；`open_with_backend` 先例见上）。语料/查询词对沿 core
    /// 侧 `query_rewrite_feeds_bm25_leg_only`（tantivy 通道已证零重叠）。
    #[tokio::test]
    async fn pgsearch_bm25_via_query_rewrite_hits() {
        let Some(case) = pgsearch_only().await else {
            eprintln!("skip-warn: LINGTAI_TEST_PGSEARCH_DSN 未设置，pg_search×改写组合测试跳过");
            return;
        };
        let pgs = &case.store;
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::new(pgs.clone()))
            .await
            .unwrap();
        let m = lt
            .add(m16m(
                "部署需要 keyword甲 与 keyword乙 两项前置工作",
                MemoryType::Semantic,
                MemoryStatus::Active,
                "team:eng",
                None,
            ))
            .await
            .unwrap();
        // 前置对照：改写器缺席 → 原查询零命中（零词重叠）
        let hits = lt
            .hybrid_search("生产环境怎么配参数", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert!(
            hits.is_empty(),
            "前置失败：原查询与语料存在词重叠，语料需换词"
        );
        // wiremock chat 恒回改写关键词 → 命中即证明改写产物驱动了
        // pg_search 通道的 BM25
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"choices": [{"message": {"content": "keyword甲 keyword乙"}}]}),
            ))
            .mount(&server)
            .await;
        lt.set_query_rewriter(Some(
            crate::llm::ChatClient::new(&crate::llm::ChatCfg {
                base_url: server.uri(),
                model: "test-model".into(),
                api_key: None,
                enable_thinking: None,
            })
            .unwrap(),
        ));
        let hits = lt
            .hybrid_search("生产环境怎么配参数", &MemFilter::default(), 10)
            .await
            .unwrap();
        assert_eq!(
            hits.iter().map(|h| h.id.clone()).collect::<Vec<_>>(),
            vec![m.id.clone()],
            "改写产物应经 pg_search 通道命中"
        );
    }
}
