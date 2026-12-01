//! SQLite 底账 DAO（[`StoreBackend`] 的内置缺省实现）：memories /
//! memory_versions / transcripts / events 四张表 + dream_state 水位键值表
//! （v3，M2-4 dream 离线固化用）+ mem_vec 向量缓存（v5，M3-3 起为
//! sqlite-vec vec0 虚拟表，余弦 KNN 由扩展下推；v4 时代的 memory_vectors
//! BLOB 表在 v5 迁移中无损搬入后删除）+ scope_acl 权限表（v6，M9-T2
//! 治理：`(scope, user)` 主键 + reader/writer/admin 角色）。
//!
//! 约定：`open` 即迁移（WAL + foreign_keys + `PRAGMA user_version` 逐版本
//! 推进，当前 = [`SCHEMA_VERSION`]）；ID 为小写 ULID；时间戳为 RFC3339 UTC
//! 字符串（固定纳秒 9 位，保证字符串序 = 时间序）；`update_memory` /
//! `set_status` 在同一事务内先落旧行快照再改写。
//!
//! 同步 DAO 保持原实现原样（crate 内可见，供 [`crate::Lingtai::open`]
//! 启动路径与单测直用）；对外数据面经 [`StoreBackend`] async trait 暴露，
//! 每个方法经 [`on_blocking_pool`] 桥到阻塞线程池——rusqlite 为阻塞
//! 调用，禁止直接在 async 上下文执行。

use std::path::Path;
use std::sync::Arc;

use anyhow::Context as _;
use rusqlite::{Connection, OptionalExtension, params};

use crate::backend::{
    AclRow, EVENT_USER_PURGED, Edge, Entity, ExportBundle, GenCacheRow, NewEdge,
    PURGE_PAYLOAD_KINDS, ProjectTeamRow, PurgeCounts, PurgeScope, Relation, ReplaceKind, Role,
    ScopeMetaRow, ScopeSel, ScopeView, StatsCounts, StoreBackend, TeamMemberRow, TimeRange,
    TokenRecord, TranscriptFilter, TranscriptSummary, TranscriptUpsert, UserRecord, VersionRow,
    Visibility, canonical_edge, ensure_acl_input, ensure_alias_input, ensure_alias_name,
    ensure_asof_input, ensure_conflict_input, ensure_edge_hops, ensure_edge_input,
    ensure_edge_scopes, ensure_entity_input, ensure_handoff_input, ensure_relation_input,
    ensure_relation_scopes, ensure_scope_input, ensure_user_exists, escape_like,
    normalize_entity_name, purged_actor, valid_username_shape,
};
use crate::model::{
    ConflictKind, ConflictRecord, ConflictResolution, ConflictStatus, CoreError,
    DEPRECATE_PROPOSAL_POINTER_PREFIX, EDIT_PROPOSAL_POINTER_PREFIX, HandoffRecord, HandoffStatus,
    Memory, MemoryStatus, MemoryType, NewConflict, NewEvent, NewHandoff, NewMemory, NewTranscript,
    ProposalKind, ProposalPatch, TranscriptRecord, is_proposal_memory, proposal_kind_of,
};

/// 建表 DDL（spec §5.1 原文）。注意：`idx_memories_ttl` / `idx_memories_due`
/// 两个部分索引**不在**本 DDL——R-M93-7（M93 T7b）把前者挪进 [`migrate_v21`]：
/// 本 DDL 在 open 的版本链/自愈判定之前无条件执行，部分索引的
/// `WHERE expires_at IS NOT NULL` 在列缺席时报 no such column，会把真·v20
/// 旧库升级与 DBA DROP COLUMN 残态自愈都拦死在迁移链之前（T7 发现的 M85
/// 真缺陷）；M96（v25）的 `idx_memories_due` WHERE 同涉两新列，同理挪进
/// [`migrate_v25`]。新建库由迁移链对应版本步建索引（`user_version=0`
/// 全链跑，列已由本 DDL 先建）。
const DDL: &str = "
CREATE TABLE IF NOT EXISTS memories (
  id          TEXT PRIMARY KEY,
  type        TEXT NOT NULL,
  scope       TEXT NOT NULL,
  title       TEXT,
  body        TEXT NOT NULL,
  confidence  REAL NOT NULL DEFAULT 0,
  status      TEXT NOT NULL,
  tags        TEXT NOT NULL DEFAULT '[]',
  sources     TEXT NOT NULL DEFAULT '[]',
  created_at  TEXT NOT NULL,
  modified_at TEXT NOT NULL,
  last_accessed_at TEXT,
  expires_at TEXT,
  trigger_at TEXT,
  fired_at TEXT
);
CREATE TABLE IF NOT EXISTS memory_versions (
  id INTEGER PRIMARY KEY,
  memory_id TEXT NOT NULL REFERENCES memories(id),
  version_no INTEGER NOT NULL,
  snapshot TEXT NOT NULL,
  actor TEXT NOT NULL,
  reason TEXT,
  at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS transcripts (
  id TEXT PRIMARY KEY,
  machine TEXT, project TEXT, session_id TEXT,
  agent TEXT,
  content TEXT NOT NULL,
  at TEXT NOT NULL,
  purged_at TEXT,
  untrusted INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS events (
  id TEXT PRIMARY KEY,
  kind TEXT, actor TEXT,
  payload TEXT,
  at TEXT NOT NULL
);
";

/// memories 表查询列（顺序与 [`row_to_memory`] 的索引对应；M85 v21 起
/// `expires_at` 列尾、M96 v25 起 `trigger_at`/`fired_at` 再列尾——所有
/// memories SELECT 统一经 [`MEMORY_COLS`] 单点附带，与 transcripts 的
/// owner/purged_at 列尾惯例同族）。
const MEMORY_COLS: &str = "id, type, scope, title, body, confidence, status, tags, sources, \
                           created_at, modified_at, last_accessed_at, expires_at, \
                           trigger_at, fired_at";

/// 当前 schema 版本（`PRAGMA user_version`）。v9 为 M16 的 PG 专属
/// pg_search 索引（SQLite 跳号、`user_version` 不经过 9）；v10（M18，
/// spec §12.14）transcripts owner 列——两后端版本号自此重新对齐为 10；
/// v11（M21，spec §12.17）memory_edges 边表（无向边 canonical 存储序，
/// R-M21-1）；v12（M44，spec Part C）project_team 归属表（项目 slug →
/// 团队 scope 映射，R-M44-5）；v13（M46-handoff，2026-11-24 合并落地）
/// handoffs 交接单表（跨用户会话交接通道，活跃单放行查询吃 (to_user,
/// status) / (from_user, status) 双索引——原预留号位本合并兑现）；v14
/// （M46，spec 2026-11-24 实体图谱）entities + entity_relations 两表
/// （沿 `version < N` 链式判定序贯推进）；v15（M48，spec 2026-11-25
/// 团队成员实体与 scope 可见性档位）team_members + scope_meta 两表
///（成员实体 `(team, user)` 主键 + 共享 scope 根开放度档位）；v16（M50，
/// spec §2 多 token 认证地基）user_tokens 多 token 表——users.token_hash
/// 单列搬为首行（label='migrated'）后去列（UNIQUE 内联约束不可 DROP
/// COLUMN，走重建表，见 [`migrate_v16`]），token 面自此外移、认证查表
/// 改 JOIN（旧 token 迁移无感）；v17（M54，spec §1 SEC-1 token TTL）
/// user_tokens 加 expires_at 到期列（TEXT RFC3339，NULL = 永久——纯加列
/// 存量行不动、零漂移；认证 JOIN 增 `(expires_at IS NULL OR
/// expires_at > now)` 过滤，见 [`SqliteStore::find_user_by_token_hash`]）；
/// v18（M57，spec 2026-11-27 R-M57-3）entity_aliases 实体别名表（alias
/// 存归一形态 + source 写者标记 + `UNIQUE(scope, alias)`——别名与
/// canonical 名不相交的写入路径校验在 link_entity_alias，纯增量零回填）；
/// v19（M64，spec 2026-11-27）webhooks 事件外发订阅表（拉取游标调度器
/// R-M64-1：last_delivered_id 游标 + kinds JSON 数组串 + secret 明文行存
/// R-M64-4——须送达接收方的 HMAC 共享密钥，纯增量零回填）；
/// v20（M83，spec 2026-11-28 R-M83-2）transcripts tombstone 列
/// `purged_at TEXT`（NULL = 活行；过期 = content 置空 + 本列落清理时刻，
/// 行不物理删——元数据留行保 `lt:t:` 指针链不断，纯加列零回填）；
/// v21（M85，spec 2026-11-28 R-M85-1，A1 记忆级 TTL）memories 加
/// `expires_at TEXT`（RFC3339 UTC 归一串，NULL = 永续；读面动态隐身
/// R-M85-2——`expires_at < now` 从检索/列表隐身、`include_expired`
/// 可见，数据不动可逆；纯加列零回填）；
/// v22（M86，spec 2026-11-28 A6/A3，A 组治理包）transcripts 加
/// `untrusted INTEGER NOT NULL DEFAULT 0`（A6 外部上下文标记——encode
/// 门 `untrusted = 0` 下推排除，读面/溯源照常）+ conflicts 矛盾裁决
/// 表（A3——本批**只建表不接线**，落表与裁决面归 T3/T4；kind/status
/// CHECK 枚举兜底 DAO 之外的直写）。纯加列/建表零回填。
/// v23（M91，spec 2026-11-29 §1.1）transcripts 段向量虚表
/// `transcript_vec`（sqlite-vec vec0，`transcript_id TEXT PRIMARY KEY,
/// embedding float[dims] distance_metric=cosine`——mem_vec 同构，dims
/// 经 [`resolve_vec_dims`] 同源解析）。纯建表零回填（段向量是可重建
/// 缓存，ingest 索引联动回填兜底）；`IF NOT EXISTS` 幂等（迁移链步与
/// 自愈重放共用）。
/// v24（M91 T2）**PG 专属**（pg_search 段 BM25 索引，v9 先例——SQLite
/// 链不记 24，段 BM25 的 sqlite 形态恒走门面 tantivy
/// [`crate::index::TranscriptIndexer`]，无库内索引面）。
/// v24（Web UI 用户档案面，2026-12-01）users 加 `display_name TEXT` /
/// `email TEXT`（NULL = 未填）。[`MIGRATE_V8`] 建表虽已含两列（新库
/// 直达），但 v16 重建 users 表（token_hash 搬迁去 user_tokens——SQLite
/// 不能 DROP UNIQUE 列被迫整表重建）的 `users_v16` 形态**不含**两列，
/// 全链迁移后列被吞——本步在链尾兜回（v20 的 column_exists 守卫同款，
/// 幂等：列在场即空转）。纯加列零回填。
/// v25（M96，spec 2026-12-01 §二，prospective memory）memories 加
/// `trigger_at TEXT` + `fired_at TEXT` 两列（到期触发——与 expires_at
/// TTL 镜像语义）+ 部分索引 `idx_memories_due`，与 PG `migrate_v26`
/// 语义等价（**双后端独立版本号**：M96 让号——sqlite v24/pg v25 已被
/// Web UI 用户档案面占用〔2026-12-02 合并时序〕，故本侧 25、PG 侧 26）。
pub const SCHEMA_VERSION: i64 = 25;

/// 缺省向量维度（R-M3-6：bge-m3 口径 1024）。sqlite-vec vec0 表按
/// open 时的 dims 建（[`SqliteStore::open_with_dims`]）；既有表的维度
/// 是事实源——以不同 dims 重开旧库时采用表内维度，读/回填路径不炸。
pub const DEFAULT_DIMS: usize = 1024;

/// v2 迁移（清偿 M1 裁定债 FR-2）：transcripts 按 (machine, session_id) 去重
/// （重复组保留 id 最大 = 最新一行）并建唯一索引，之后由
/// [`SqliteStore::upsert_transcript`] 保证同会话只留最新全量。可重复执行
/// （DELETE 空转 + `IF NOT EXISTS`），迁移中途崩溃后重跑无副作用。
const MIGRATE_V2: &str = "
BEGIN;
DELETE FROM transcripts WHERE id NOT IN (
  SELECT MAX(id) FROM transcripts GROUP BY machine, session_id
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_transcripts_machine_session
  ON transcripts(machine, session_id);
COMMIT;
";

/// v3 迁移（M2-4）：dream 离线固化的键值水位表。`IF NOT EXISTS` 幂等。
const MIGRATE_V3: &str = "
CREATE TABLE IF NOT EXISTS dream_state (
  key   TEXT PRIMARY KEY,
  value TEXT
);
";

/// v4 迁移（M2-9）：向量缓存表（memory_id → dim + f32 小端 BLOB）。
/// 向量与全文索引同为可重建缓存：删表重开后由 backfill 补齐。
/// `IF NOT EXISTS` 幂等。（v5 迁移把行搬进 sqlite-vec vec0 表后删本表；
/// 保留此步以维持 v0 库的完整迁移链。）
const MIGRATE_V4: &str = "
CREATE TABLE IF NOT EXISTS memory_vectors (
  memory_id TEXT PRIMARY KEY REFERENCES memories(id),
  dim INTEGER NOT NULL,
  vec  BLOB NOT NULL
);
";

/// v6 迁移（M9-T2）：scope ACL 权限表——`(scope, user)` 主键 + 角色
/// CHECK 约束（reader|writer|admin，库级兜住 DAO 之外的直写）。`user` 是
/// PG 保留字，列名带引号书写（两后端 DDL 同形）。`IF NOT EXISTS` 幂等。
const MIGRATE_V6: &str = "
CREATE TABLE IF NOT EXISTS scope_acl (
  scope TEXT NOT NULL,
  \"user\" TEXT NOT NULL,
  role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  PRIMARY KEY (scope, \"user\")
);
";

/// v7 迁移（M13-TB，spec §12.9-2）：服务端生成物缓存表——L0 会话摘要
/// `/api/l0` 的指纹缓存（payload = 响应载荷 JSON，fingerprint = 输入指纹，
/// 命中直接返回不触 LLM）。纯缓存语义：表缺失自愈重建空表、行丢失由
/// 下一请求重算补齐（M10 scope_acl 自愈同教义——表是结构，行是数据）。
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V7: &str = "
CREATE TABLE IF NOT EXISTS gen_cache (
  cache_key   TEXT PRIMARY KEY,
  payload     TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  updated_at  TEXT NOT NULL
);
";

/// v8 迁移（M15，spec §12.11-1）：用户账号表——token 身份自配置迁库
/// （`[auth]` 段移除）。`token_hash = sha256(token)` hex 唯一索引：高熵
/// token 的等值索引即安全查表（认证路径），**明文 token 永不落库**
/// （R-M15-1）；`disabled_at` 软禁用（NULL = 启用中）。时间列 TEXT
/// RFC3339（与 PG 同形——行形状跨后端一致，gen_cache 先例）。表缺失
/// 自愈重建**空表**（M10-TA4 教义：表是结构，行是数据——账号由管理员
/// 按需重建，README 迁移 runbook）。`IF NOT EXISTS` 幂等。两列
/// `display_name`/`email`（2026-12-01 用户档案面）新库由此直达；v16
/// 整表重建不含两列（吞列），由 [`migrate_v24`] 链尾兜回——老库升级
/// 与全链迁移后的最终形态一致。
const MIGRATE_V8: &str = "
CREATE TABLE IF NOT EXISTS users (
  username     TEXT PRIMARY KEY,
  token_hash   TEXT NOT NULL UNIQUE,
  is_admin     BOOLEAN NOT NULL,
  display_name TEXT,
  email        TEXT,
  created_at   TEXT NOT NULL,
  disabled_at  TEXT
);
";

/// v10 迁移（M18，spec §12.14，与 PG `MIGRATE_V10` 语义等价）：transcripts
/// 加 `owner TEXT NOT NULL DEFAULT 'default'`（ALTER 带 DEFAULT 即回填存量
/// 行——UPDATE 为防御性幂等空转，brief DDL 原文）+ **唯一索引换代**：v2 的
/// `idx_transcripts_machine_session (machine, session_id)` 换为
/// `(owner, machine, session_id)`——owner 键扩展的库级不变量（同 owner 同
/// 会话至多一行，两 owner 同会话共存；owner 全 `'default'` 时与 v2 语义
/// 逐字节等价 = 零漂移）+ `(owner, at DESC)` 查询索引（latest/owners 扫描
/// 吃序）。v9 为 PG 专属（见 [`SCHEMA_VERSION`] 注），SQLite 链 v8 直升
/// v10。[`migrate_v10`] 以列守卫替代裸 ALTER，崩溃重跑/自愈重放均安全。
fn migrate_v10(conn: &Connection) -> anyhow::Result<()> {
    let has_owner = column_exists(conn, "transcripts", "owner")?;
    conn.execute_batch("BEGIN")?;
    let inner = || -> anyhow::Result<()> {
        if !has_owner {
            conn.execute(
                "ALTER TABLE transcripts ADD COLUMN owner TEXT NOT NULL DEFAULT 'default'",
                [],
            )
            .context("add transcripts.owner (v10)")?;
        }
        // 防御（brief DDL）：ALTER 带 DEFAULT 已回填，本句幂等无害
        conn.execute(
            "UPDATE transcripts SET owner='default' WHERE owner IS NULL",
            [],
        )
        .context("backfill transcripts.owner (v10)")?;
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_transcripts_machine_session;
             CREATE UNIQUE INDEX IF NOT EXISTS idx_transcripts_owner_machine_session
               ON transcripts(owner, machine, session_id);
             CREATE INDEX IF NOT EXISTS idx_transcripts_owner_at
               ON transcripts(owner, at DESC);",
        )
        .context("swap transcripts unique index to owner scope (v10)")?;
        Ok(())
    };
    match inner() {
        Ok(()) => conn.execute_batch("COMMIT").context("commit v10 migration"),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// 表的某列是否存在（`PRAGMA table_info` 扫列名）：v10 的 ALTER 幂等
/// 重放守卫（迁移链步 + 自愈共用；表名/列名均为本文件静态串）。
fn column_exists(conn: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// v10 的两个 owner 侧索引是否任一缺失（sqlite_master 计数 < 2）：自愈
/// 触发面与 PG 同口径（列缺失**或**索引单缺失——owner 范围唯一索引是
/// upsert 键扩展的库级不变量硬依赖，M18 T1 评审 Important-1/Minor-2）。
fn v10_indexes_missing(conn: &Connection) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN \
         ('idx_transcripts_owner_machine_session', 'idx_transcripts_owner_at')",
        [],
        |r| r.get(0),
    )?;
    Ok(n < 2)
}

/// v11 迁移（M21，spec §12.17，R-M21-1，与 PG `MIGRATE_V11` 语义等价）：
/// memory↔memory 无向边表——`(src_id, dst_id)` 主键（**canonical 存储
/// 序：字典序小者为 src**，`canonical_edge` 归一后写入，防 A→B/B→A
/// 双向重复）、weight CHECK（`> 0 AND <= 1`，库级兜住 DAO 之外的
/// 直写）、`idx_edges_dst` dst 侧索引（seed 双向命中走索引，PK 吃
/// src 侧）。纯增量表：缺省世界无边数据，既有路径零查询变化（零漂移）。
/// `IF NOT EXISTS` 幂等（迁移链步与自愈重放共用）。
const MIGRATE_V11: &str = "
CREATE TABLE IF NOT EXISTS memory_edges (
  src_id    TEXT NOT NULL,
  dst_id    TEXT NOT NULL,
  weight    REAL NOT NULL CHECK (weight > 0 AND weight <= 1),
  reason    TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  PRIMARY KEY (src_id, dst_id)
);
CREATE INDEX IF NOT EXISTS idx_edges_dst ON memory_edges(dst_id);
";

/// v12 迁移（M44，spec Part C，与 PG `MIGRATE_V12` 语义等价）：项目→团队
/// 归属表——project slug 主键 + team 目标 scope 全形（校验在 serve 写入
/// 面收口）。纯增量表：缺省世界无映射行，promote L2 全程零候选（零漂移）。
/// `IF NOT EXISTS` 幂等（迁移链步与自愈重放共用）。
const MIGRATE_V12: &str = "
CREATE TABLE IF NOT EXISTS project_team (
  project     TEXT PRIMARY KEY,
  team        TEXT NOT NULL,
  created_at  TEXT NOT NULL,
  modified_at TEXT NOT NULL
);
";

/// v13 迁移（M46，与 PG `MIGRATE_V13` 语义等价）：handoffs 交接单表——
/// 跨用户会话交接通道的底账（brief DDL 原文）：id 小写 ULID 主键、
/// from/to 两侧身份（machine/agent 可缺省）、四个 JSON TEXT 列
/// （note/docs/memory_snapshots/session_refs，缺省 `[]`）、
/// `parent_handoff_id` 自引用（续交链，悬空在 DAO 面拒绝）、status 与
/// 三时间戳（created_at 必落，accepted_at/closed_at 终态封存）。
/// 收件箱/发件箱双索引（`(to_user, status)` / `(from_user, status)`）：
/// 列表方向扫与放行查询的活跃单谓词都吃序。纯增量表：缺省世界无交接
/// 单，既有路径零查询变化（零漂移）。`IF NOT EXISTS` 幂等（迁移链步与
/// 自愈重放共用）。
const MIGRATE_V13: &str = "
CREATE TABLE IF NOT EXISTS handoffs (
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
);
CREATE INDEX IF NOT EXISTS idx_handoffs_inbox  ON handoffs(to_user, status);
CREATE INDEX IF NOT EXISTS idx_handoffs_outbox ON handoffs(from_user, status);
";

/// v14 迁移（M46，spec 2026-11-24 实体图谱，与 PG `MIGRATE_V14` 语义
/// 等价）：实体-关系两表——`entities`（`(scope, name)` 唯一：
/// 规范化名幂等合并的库级不变量；name 存归一形态、type 可空）+
/// `entity_relations`（**有向**三元组：`(src_id, dst_id, predicate,
/// source_memory_id)` 主键——同源同谓同对幂等，**不做 canonical 方向
/// 折叠**〔与 memory_edges 有意相左：关系语义携带方向载荷，spec §2.1〕；
/// source_memory_id 溯源；scope 冗余列供邻接遍历逐步过滤）+
/// `idx_entity_relations_dst`（dst 侧索引——邻接双向发现走索引，PK 吃
/// src 侧）。纯增量表：缺省世界无实体数据，既有路径零查询变化（零漂移
/// ——entity pass 是唯一写者，T2 前无产者）。`IF NOT EXISTS` 幂等（迁移
/// 链步与自愈重放共用）。
const MIGRATE_V14: &str = "
CREATE TABLE IF NOT EXISTS entities (
  id          TEXT PRIMARY KEY,
  name        TEXT NOT NULL,
  scope       TEXT NOT NULL,
  type        TEXT,
  created_at  TEXT NOT NULL,
  UNIQUE (scope, name)
);
CREATE TABLE IF NOT EXISTS entity_relations (
  src_id           TEXT NOT NULL,
  dst_id           TEXT NOT NULL,
  predicate        TEXT NOT NULL,
  source_memory_id TEXT NOT NULL,
  scope            TEXT NOT NULL,
  created_at       TEXT NOT NULL,
  PRIMARY KEY (src_id, dst_id, predicate, source_memory_id)
);
CREATE INDEX IF NOT EXISTS idx_entity_relations_dst ON entity_relations(dst_id);
";

/// v15 迁移(M48,spec §1,与 PG `MIGRATE_V15` 语义等价):成员实体 +
/// 档位两表。纯增量:空表态非 personal scope 恒 internal 可见 = 现状
/// (零漂移)。`IF NOT EXISTS` 幂等(迁移链步与自愈重放共用)。
const MIGRATE_V15: &str = "
CREATE TABLE IF NOT EXISTS team_members (
  team       TEXT NOT NULL,
  \"user\"   TEXT NOT NULL,
  role       TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
  created_at TEXT NOT NULL,
  modified_at TEXT NOT NULL,
  PRIMARY KEY (team, \"user\")
);
CREATE INDEX IF NOT EXISTS idx_team_members_user ON team_members(\"user\");
CREATE TABLE IF NOT EXISTS scope_meta (
  scope       TEXT PRIMARY KEY,
  visibility  TEXT NOT NULL CHECK (visibility IN ('private','internal')),
  note        TEXT,
  created_at  TEXT NOT NULL,
  modified_at TEXT NOT NULL
);
";

/// v16 迁移（M50，spec §2，与 PG `MIGRATE_V16_DDL` 语义等价）：token 面
/// 外移 user_tokens 多 token 表——id 自增（吊销定向键）、username 外键、
/// token_hash UNIQUE（sha256 hex，明文永不落库，R-M15-1 沿袭）、label
/// 人读用途面、created_at RFC3339。`idx_user_tokens_username` 吃认证
/// JOIN 与按用户吊销的 username 侧序。`IF NOT EXISTS` 幂等（迁移链步
/// 与自愈重放共用）。
const MIGRATE_V16_DDL: &str = "
CREATE TABLE IF NOT EXISTS user_tokens (
  id         INTEGER PRIMARY KEY,
  username   TEXT NOT NULL REFERENCES users(username),
  token_hash TEXT NOT NULL UNIQUE,
  label      TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_user_tokens_username ON user_tokens(username);
";

/// v16 迁移步（`version < 16` 链式判定推进；自愈重放共用）：建表 + 索引
/// （[`MIGRATE_V16_DDL`]）+ **数据搬运**——users.token_hash 单列搬为
/// user_tokens 首行（label='migrated'，created_at 沿用 users 行值）+ users
/// 去列。去列走**重建表**（brief 的 `DROP COLUMN` 备选在 SQLite 不可行：
/// v8 的 token_hash 是内联 UNIQUE 约束列，`cannot drop UNIQUE column`，
/// 且其自动索引 sqlite_autoindex_* 不可显式 DROP INDEX）——序：stash 暂存
/// token 数据 → 重建 users（无 token_hash，此际 user_tokens 尚空、DROP
/// 旧行不触 FK）→ 从 stash 回填。搬运以 `column_exists(users, token_hash)`
/// 守卫：v16 已记账但表被 DROP 的自愈重放（M10-TA4 教义：表是结构，令牌
/// 行是凭证数据自证不能、不恢复）时 users 已无该列，守卫短路跳过搬运
/// （裸 SELECT token_hash 会炸）。单事务包裹（[`migrate_v10`] 同房式）。
fn migrate_v16(conn: &Connection) -> anyhow::Result<()> {
    let has_token_hash = column_exists(conn, "users", "token_hash")?;
    conn.execute_batch("BEGIN")?;
    let inner = || -> anyhow::Result<()> {
        conn.execute_batch(MIGRATE_V16_DDL)
            .context("create user_tokens (v16)")?;
        if has_token_hash {
            conn.execute_batch(
                "CREATE TABLE _m50_v16_stash AS
                   SELECT username, token_hash, created_at FROM users
                    WHERE token_hash IS NOT NULL;
                 CREATE TABLE users_v16 (
                   username    TEXT PRIMARY KEY,
                   is_admin    BOOLEAN NOT NULL,
                   created_at  TEXT NOT NULL,
                   disabled_at TEXT
                 );
                 INSERT INTO users_v16 (username, is_admin, created_at, disabled_at)
                   SELECT username, is_admin, created_at, disabled_at FROM users;
                 DROP TABLE users;
                 ALTER TABLE users_v16 RENAME TO users;
                 INSERT INTO user_tokens (username, token_hash, label, created_at)
                   SELECT username, token_hash, 'migrated', created_at
                     FROM _m50_v16_stash;
                 DROP TABLE _m50_v16_stash;",
            )
            .context("move users.token_hash into user_tokens (v16)")?;
        }
        Ok(())
    };
    match inner() {
        Ok(()) => conn.execute_batch("COMMIT").context("commit v16 migration"),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// v17 迁移（M54，spec §1 SEC-1，与 PG 链后专段语义等价）：user_tokens
/// 加 `expires_at TEXT`（NULL = 永久——R-M54-2 只做按次登录可选 TTL，
/// 不做服务端全局缺省；纯加列，存量行不动、零漂移）。值由签发面写入
/// （RFC3339 UTC 串，与 created_at 同格式同精度）。SQLite 无
/// `ADD COLUMN IF NOT EXISTS`，以 [`column_exists`] 守卫幂等（迁移链步
/// 与自愈重放共用，[`migrate_v16`] 的守卫同工）；单 ALTER 语句原子，
/// 无须事务包裹（MIGRATE_V2 同房式）。
fn migrate_v17(conn: &Connection) -> anyhow::Result<()> {
    if column_exists(conn, "user_tokens", "expires_at")? {
        return Ok(());
    }
    conn.execute("ALTER TABLE user_tokens ADD COLUMN expires_at TEXT", [])
        .context("add user_tokens.expires_at (v17)")?;
    Ok(())
}

/// v18 迁移（M57 Part A，spec 2026-11-27 R-M57-3，与 PG `MIGRATE_V18`
/// 语义等价）：实体别名表——`(scope, alias)` 唯一（同 scope 同归一别名
/// 至多一行，跨 scope 同名是不同行——M18 scope 纪律）；`alias` 存归一
/// 形态（写入前 [`normalize_entity_name`]，与 canonical 名同口径）；
/// `canonical_id` 外键锚 entities；`source` 写者标记（provenance 惯例，
/// v1 唯一写者 dream.entity；confidence 递延——判同保守二值无置信可记，
/// prompt 升级产置信后 additive 补列）。**别名与 canonical 名不相交**由
/// 写入路径（[`SqliteStore::link_entity_alias`]）校验，库层不设跨表约束。
/// 纯增量表 + 零回填：缺省世界无别名数据，既有路径零查询变化（零漂移）。
/// `IF NOT EXISTS` 幂等（迁移链步与自愈重放共用；单语句原子，无须事务
/// 包裹——v15 同房式）。
const MIGRATE_V18: &str = "
CREATE TABLE IF NOT EXISTS entity_aliases (
  id           TEXT PRIMARY KEY,
  canonical_id TEXT NOT NULL REFERENCES entities(id),
  alias        TEXT NOT NULL,
  source       TEXT NOT NULL,
  scope        TEXT NOT NULL,
  created_at   TEXT NOT NULL,
  UNIQUE (scope, alias)
);
";

/// v19 迁移（M64 Part A，spec 2026-11-27，与 PG `MIGRATE_V19` 语义等价）：
/// webhooks 事件外发订阅表。`kinds` 存 JSON 数组串（空数组 = 订阅全部；
/// `prefix.*` 通配匹配在 serve 投递面）；`secret` 明文行存（R-M64-4：HMAC
/// 共享密钥须送达接收方，哈希即无法投递——与 token_hash 凭证形态不同
/// 语义，脱敏边界在 serve 管理面）；`last_delivered_id` 投递游标（create
/// 时 = 当时最大 event id——新订阅从创建时刻起不回放历史）。纯增量表 +
/// 零回填：缺省世界无订阅，既有路径零查询变化（零漂移）。`IF NOT EXISTS`
/// 幂等（迁移链步与自愈重放共用；单语句原子，无须事务包裹——v18 同房式）。
const MIGRATE_V19: &str = "
CREATE TABLE IF NOT EXISTS webhooks (
  id                TEXT PRIMARY KEY,
  url               TEXT NOT NULL,
  secret            TEXT NOT NULL,
  kinds             TEXT NOT NULL DEFAULT '[]',
  enabled           INTEGER NOT NULL DEFAULT 1,
  last_delivered_id TEXT NOT NULL DEFAULT '',
  created_at        TEXT NOT NULL
);
";
/// v22 迁移的 conflicts 建表步（M86 A3，spec 2026-11-28，与 PG
/// `MIGRATE_V22` 建表语句语义等价）：矛盾裁决队列底座——`kind` 两源
/// 枚举（on_write_suspect = audit_write 新条嫌疑 / audit_unverifiable =
/// audit pass 不可验证）；`status` 三态（open → resolved/dismissed，
/// 单次裁决终态）；`left_id`/`right_id` 记矛盾对（on_write：左旧右新；
/// unverifiable：左 = 记忆 id，右 NULL）；`evidence` 存脱敏后的 LLM
/// 裁决理由摘要（redact 通道）；裁决人/时刻/结论留审计面。CHECK 枚举
/// 兜库级（DAO 之外的直写拒收）。纯增量表 + 零回填（本批只建表不接线，
/// 写入面归 T3）；`IF NOT EXISTS` 幂等（迁移链步与自愈重放共用；单语句
/// 原子，v18/v19 同房式无须事务包裹）。
const MIGRATE_V22_CONFLICTS: &str = "
CREATE TABLE IF NOT EXISTS conflicts (
  id          TEXT PRIMARY KEY,
  owner       TEXT NOT NULL,
  kind        TEXT NOT NULL CHECK (kind IN ('on_write_suspect','audit_unverifiable')),
  left_id     TEXT NOT NULL,
  right_id    TEXT,
  status      TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','resolved','dismissed')),
  evidence    TEXT,
  resolution  TEXT,
  resolved_by TEXT,
  resolved_at TEXT,
  created_at  TEXT NOT NULL
);
";

/// v20 迁移（M83，spec 2026-11-28 R-M83-2）：transcripts 加 tombstone 列
/// `purged_at TEXT`（NULL = 活行）。单语句原子、幂等（`ADD COLUMN` 缺列
/// 才执行——v10 的 column_exists 守卫同款；纯加列不触行，v18/v19 同房式
/// 无须事务包裹）。
fn migrate_v20(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "transcripts", "purged_at")? {
        conn.execute("ALTER TABLE transcripts ADD COLUMN purged_at TEXT", [])
            .context("add transcripts.purged_at (v20)")?;
    }
    Ok(())
}

/// v21 迁移（M85，spec 2026-11-28 R-M85-1）：memories 加 `expires_at TEXT`
/// （RFC3339 UTC 归一串，NULL = 永续）+ TTL 部分索引（快审 F5：检索面
/// TTL 门 `has_ttl_memories` 的 EXISTS 谓词走 `WHERE expires_at IS NOT
/// NULL` 部分索引 O(1)——无 TTL 世界零额外扫描）。R-M93-7（M93 T7b）：
/// 本函数是 idx_memories_ttl 的**唯一创建点**（基线 DDL 不再建——部分
/// 索引的 WHERE 在列缺席时报错，会把真·v20 旧库升级与 DBA 残态自愈拦死
/// 在迁移链之前）；索引步恒在 `ADD COLUMN` 之后（列在场才 CREATE，新建
/// 库 v0 全链跑时列已由 DDL 先建、ADD COLUMN 守卫空转）。与 v20 同房式：
/// 幂等（column_exists/IF NOT EXISTS 守卫）、纯加列不触行、零回填。
/// 与 PG `MIGRATE_V21` 语句序等价（ADD COLUMN IF NOT EXISTS → CREATE
/// INDEX IF NOT EXISTS）；满版本库「索引单缺失而列在场」两后端同口径
/// **不**自愈（PG 探针同为列单探——幂等损失无碍，索引由迁移/新建路径
/// 保证存在）。
fn migrate_v21(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "memories", "expires_at")? {
        conn.execute("ALTER TABLE memories ADD COLUMN expires_at TEXT", [])
            .context("add memories.expires_at (v21)")?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_memories_ttl ON memories (id) \
         WHERE expires_at IS NOT NULL",
        [],
    )
    .context("create idx_memories_ttl (v21)")?;
    Ok(())
}

/// v22 迁移（M86，spec 2026-11-28 A6/A3）：transcripts 加
/// `untrusted INTEGER NOT NULL DEFAULT 0`（外部上下文标记——encode 门
/// 下推排除，读面照常）+ 建 conflicts 矛盾裁决表（A3 裁决队列底座——
/// 本批只建表不接线，trait 法与落表归 T3/T4）。与 v20/v21 同房式：幂等
/// （column_exists / IF NOT EXISTS 守卫）、纯加列/建表不触行、零回填；
/// 建表单语句原子，无须事务包裹（v18/v19 同款）。
fn migrate_v22(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "transcripts", "untrusted")? {
        conn.execute(
            "ALTER TABLE transcripts ADD COLUMN untrusted INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .context("add transcripts.untrusted (v22)")?;
    }
    conn.execute_batch(MIGRATE_V22_CONFLICTS)
        .context("create conflicts table (v22)")?;
    Ok(())
}

/// v23 迁移（M91，spec 2026-11-29 §1.1，与 PG `migrate_v23_sqls` 语义
/// 等价）：transcripts 段向量虚表 `transcript_vec`（vec0，`transcript_id
/// TEXT PRIMARY KEY, embedding float[dims] distance_metric=cosine`——
/// [`migrate_v5`] 建 mem_vec 同构）。dims 经 [`resolve_vec_dims`] 同源
/// 解析（mem_vec 表内维度事实源优先——重开换 dims 时两向量表维度一致）；
/// 纯建表零回填（段向量是可重建缓存，ingest 索引联动回填兜底）；虚表
/// 无列守卫需要——`IF NOT EXISTS` 不存在即建（单语句原子，幂等守卫供
/// 迁移链步与自愈重放共用，v18/v19 同房式无须事务包裹）。
fn migrate_v23(conn: &Connection, open_dims: usize) -> anyhow::Result<()> {
    let dims = resolve_vec_dims(conn, open_dims)?;
    conn.execute_batch(&format!(
        "CREATE VIRTUAL TABLE IF NOT EXISTS transcript_vec USING vec0(\
         transcript_id TEXT PRIMARY KEY, embedding float[{dims}] distance_metric=cosine)"
    ))
    .context("create transcript_vec (vec0)")?;
    Ok(())
}

/// v24 迁移（Web UI 用户档案面，2026-12-01）：users 加 `display_name` /
/// `email` 两列——v16 整表重建吞列的链尾兜回（见 [`SCHEMA_VERSION`] 注）。
/// `column_exists` 守卫幂等（v20 同款）：新库（v8 建表已含两列）与
/// 已迁移库空转。纯加列零回填，无事务包裹必要（v18/v19/v20 加列同房式）。
fn migrate_v24(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "users", "display_name")? {
        conn.execute("ALTER TABLE users ADD COLUMN display_name TEXT", [])
            .context("add users.display_name (v24)")?;
    }
    if !column_exists(conn, "users", "email")? {
        conn.execute("ALTER TABLE users ADD COLUMN email TEXT", [])
            .context("add users.email (v24)")?;
    }
    Ok(())
}

/// v25 迁移（M96，spec 2026-12-01 §二，与 PG `migrate_v26` 语义等价）：
/// memories 加 `trigger_at TEXT`（RFC3339 到期触发——与 expires_at
/// 镜像：到点浮现 vs 到点消失）+ `fired_at TEXT`（触发记账，一次性
/// 去重键）+ 部分索引 `idx_memories_due`（沿 v21 has_ttl 部分索引门
/// 先例——只索引挂账未触发行）。幂等（column_exists/IF NOT EXISTS
/// 守卫）、纯加列零回填、零行触变（零漂移）。与 v20/v21 同房式无须
/// 事务包裹（ADD COLUMN 单语句原子；索引步恒在列步之后——列在场才
/// CREATE，新建库 v0 全链跑时列已由 DDL 先建、ADD COLUMN 守卫空转）。
fn migrate_v25(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "memories", "trigger_at")? {
        conn.execute("ALTER TABLE memories ADD COLUMN trigger_at TEXT", [])
            .context("add memories.trigger_at (v25)")?;
    }
    if !column_exists(conn, "memories", "fired_at")? {
        conn.execute("ALTER TABLE memories ADD COLUMN fired_at TEXT", [])
            .context("add memories.fired_at (v25)")?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_memories_due ON memories(trigger_at) \
         WHERE trigger_at IS NOT NULL AND fired_at IS NULL",
    )
    .context("create idx_memories_due (v25)")?;
    Ok(())
}

/// SQLite 底账（[`StoreBackend`] 实现）。单连接 + Mutex 串行化访问；
/// 句柄可廉价克隆（[`Arc`] 共享同一连接），trait 桥接以此把工作移进
/// 阻塞线程池。
#[derive(Clone)]
pub struct SqliteStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    conn: std::sync::Mutex<rusqlite::Connection>,
    /// 向量维度（R-M3-6）：open 时固定为 vec0 表实际维度（既有表优先于
    /// open 参数），upsert/knn 的维度校验以此为准。
    dims: usize,
}

/// 进程级一次性注册 sqlite-vec 自动扩展（crate 官方加载方式：静态链接
/// C 扩展 + `sqlite3_auto_extension`，之后本进程打开的每个连接都装载
/// vec0 模块）。R-M3-3：注册失败或探针失败 → open 明确报错，不静默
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
        "sqlite-vec 扩展注册失败（R-M3-3）：向量引擎不可用，拒绝打开库"
    );
    Ok(())
}

/// v5 迁移（M3-3）：向量缓存从 memory_vectors BLOB 表迁 sqlite-vec vec0
/// 虚拟表（`memory_id TEXT PRIMARY KEY, embedding float[dims]
/// distance_metric=cosine`，dims 取 [`resolve_vec_dims`] 事实源优先级）。
/// 维度匹配行无损搬入（NOT EXISTS 守卫：崩溃重跑只补缺失行——vec0 不
/// 支持 INSERT OR REPLACE/UPSERT）；维度不符行被弃（向量是可重建缓存，
/// embed 回填兜底）；迁移后删旧表（preflight 裁定）。单事务，可安全重跑。
fn migrate_v5(conn: &Connection, open_dims: usize) -> anyhow::Result<()> {
    let dims = resolve_vec_dims(conn, open_dims)?;
    let legacy_exists = table_exists(conn, "memory_vectors")?;
    conn.execute_batch("BEGIN")?;
    let inner = || -> anyhow::Result<()> {
        conn.execute_batch(&format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS mem_vec USING vec0(\
             memory_id TEXT PRIMARY KEY, embedding float[{dims}] distance_metric=cosine)"
        ))
        .context("create mem_vec (vec0)")?;
        if legacy_exists {
            conn.execute(
                &format!(
                    "INSERT INTO mem_vec (memory_id, embedding)
                     SELECT mv.memory_id, mv.vec FROM memory_vectors mv
                     WHERE mv.dim = {dims} AND length(mv.vec) = {bytes}
                       AND NOT EXISTS (
                         SELECT 1 FROM mem_vec v WHERE v.memory_id = mv.memory_id
                       )",
                    bytes = dims * 4,
                ),
                [],
            )
            .context("copy legacy vectors into mem_vec")?;
            conn.execute_batch("DROP TABLE IF EXISTS memory_vectors")
                .context("drop legacy memory_vectors")?;
        }
        Ok(())
    };
    match inner() {
        Ok(()) => conn.execute_batch("COMMIT").context("commit v5 migration"),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// 表是否存在于 sqlite_master。
fn table_exists(conn: &Connection, name: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// 向量维度事实源解析：既有 mem_vec 表（DDL 的 `float[N]`）优先——以
/// 不同 dims 重开旧库时采用表内维度，读/回填路径不因缺省 dims 楔死；
/// 无表但有旧 memory_vectors 行 → 行多数维度（并列取大者，异维行被弃）；
/// 两者皆无 → open dims（建新表）。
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
    if table_exists(conn, "memory_vectors")? {
        let mode: Option<i64> = conn
            .query_row(
                "SELECT dim FROM memory_vectors
                 GROUP BY dim ORDER BY count(*) DESC, dim DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(dim) = mode {
            return usize::try_from(dim).context("legacy vector dim 越界");
        }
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
    /// 打开（或创建）底账库：启用 WAL 与外键，建表（IF NOT EXISTS）后按
    /// `user_version` 逐版本迁移（v2：transcripts 会话级去重 + 唯一索引；
    /// v3：dream_state 键值水位表；v4：memory_vectors 向量缓存表；v5：
    /// 向量迁 sqlite-vec vec0 虚拟表；v6：scope_acl 权限表；v7：gen_cache
    /// 生成物缓存表；v8：users 用户账号表；v10：transcripts owner 列 +
    /// 唯一索引换代为 (owner, machine, session_id)——v9 为 PG 专属
    /// pg_search，SQLite 跳号；v11：memory_edges 边表（M21 无向边）；
    /// v12：project_team 归属表（M44 项目→团队映射）；v13：handoffs
    /// 交接单表（M46 跨用户会话交接通道）；v14：实体图谱两表 entities +
    /// entity_relations（M46 实体-关系图）；v15：team_members + scope_meta
    /// 两表（M48 成员实体与档位）；v16：user_tokens 多 token 表 + users
    /// 去 token_hash 列（M50 token 面外移，旧 token 迁移无感）；v17：
    /// user_tokens.expires_at 到期列（M54 SEC-1 token TTL，NULL = 永久）），
    /// 最后把版本推进到
    /// [`SCHEMA_VERSION`]。dims 取 [`DEFAULT_DIMS`]（1024）。
    pub fn open(path: &Path) -> anyhow::Result<SqliteStore> {
        Self::open_with_dims(path, DEFAULT_DIMS)
    }

    /// 同 [`SqliteStore::open`]，但显式指定向量维度（R-M3-6：vec0 表按
    /// 此建；M3-4 起由 serve 的 `[llm.embedding] dims` 接线，缺省
    /// [`DEFAULT_DIMS`]）。既有 vec0 表的维度优先于本参数。
    pub fn open_with_dims(path: &Path, dims: usize) -> anyhow::Result<SqliteStore> {
        // 先注册扩展再开连接（auto extension 只对之后打开的连接生效）
        register_sqlite_vec()?;
        let conn = Connection::open(path)
            .with_context(|| format!("open sqlite store at {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .context("set journal_mode=WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .context("set foreign_keys=ON")?;
        // sqlite-vec 探针（R-M3-3）：静态注册后仍以 vec_version() 实证
        // vec0 模块在位——失败即明确报错，不静默降内存余弦
        let _: String = conn
            .query_row("SELECT vec_version()", [], |r| r.get(0))
            .context("sqlite-vec 扩展不可用（R-M3-3）：vec_version 探针失败")?;
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .context("read user_version")?;
        // 前向降级守卫（T2-M1）：版本更高的库由更新版本的 LingTai 创建，
        // 旧程序既不认识其结构也不该跑旧迁移——明确报错拒绝降级打开
        // （两个版本号都写进消息；绝不静默回写 user_version）
        if version > SCHEMA_VERSION {
            anyhow::bail!(
                "库由更新版本的 LingTai 创建（user_version={version}），\
                 当前程序仅支持 schema v{SCHEMA_VERSION}，拒绝降级打开；\
                 请升级程序后再打开该库"
            );
        }
        conn.execute_batch(DDL).context("run migrations")?;
        if version < 2 {
            conn.execute_batch(MIGRATE_V2)
                .context("migrate to v2 (transcripts session dedup + unique index)")?;
        }
        if version < 3 {
            conn.execute_batch(MIGRATE_V3)
                .context("migrate to v3 (dream_state kv)")?;
        }
        if version < 4 {
            conn.execute_batch(MIGRATE_V4)
                .context("migrate to v4 (memory_vectors)")?;
        }
        if version < 5 {
            migrate_v5(&conn, dims).context("migrate to v5 (sqlite-vec vec0 mem_vec)")?;
        } else if !table_exists(&conn, "mem_vec")? {
            // M4-A1 向量表自愈（M3 终审 Minor-1）：`user_version=5` 已记账但
            // mem_vec 缺失（README「换模型重建向量表」路径 DROP 表后重启）
            // → info 日志 + 按当前 open dims 补建**空表**（复用 migrate_v5 的
            // 幂等建表），随后的 `lingtai embed` 回填直接走通。只补表缺失：
            // sqlite-vec 扩展缺失仍在上文注册/探针处明确报错（R-M3-3 不变）。
            tracing::info!(
                dims,
                "mem_vec 表缺失（user_version=5 已记账）：自愈补建空向量表，\
                 lingtai embed 可全量回填（M4-A1）"
            );
            migrate_v5(&conn, dims).context("self-heal recreate mem_vec (vec0)")?;
        }
        if version < 6 {
            conn.execute_batch(MIGRATE_V6)
                .context("migrate to v6 (scope_acl)")?;
        } else if !table_exists(&conn, "scope_acl")? {
            // M10-TA4：scope_acl 自愈（照抄 M4-A1 向量表自愈先例）：
            // `user_version=6` 已记账但表缺失（DROP 后重启——权限表被误删
            // 或手工清理）→ info 日志 + 补建**空表**（MIGRATE_V6 幂等 DDL）。
            // 数据丢失不恢复（空表重建——教义同向量表：表是结构，行是数据）；
            // ACL DAO 随即可用，行按需重配。
            tracing::info!(
                "scope_acl 表缺失（user_version=6 已记账）：自愈补建空 ACL 表，\
                 既有授权行不恢复、按需重配（M10-TA4）"
            );
            conn.execute_batch(MIGRATE_V6)
                .context("self-heal recreate scope_acl")?;
        }
        if version < 7 {
            conn.execute_batch(MIGRATE_V7)
                .context("migrate to v7 (gen_cache)")?;
        } else if !table_exists(&conn, "gen_cache")? {
            // M13-TB：gen_cache 自愈（M10-TA4 教义）：`user_version=7` 已记账
            // 但表缺失（DROP 后重启）→ info 日志 + 补建**空表**。行是缓存
            // 数据、丢失不恢复——下一请求指纹未命中即重算补齐（缓存语义，
            // 比 scope_acl 更轻：重算即自愈，无任何按需重配）。
            tracing::info!(
                "gen_cache 表缺失（user_version=7 已记账）：自愈补建空缓存表，\
                 既有缓存行不恢复（纯缓存——下一请求重算补齐，M13-TB）"
            );
            conn.execute_batch(MIGRATE_V7)
                .context("self-heal recreate gen_cache")?;
        }
        if version < 8 {
            conn.execute_batch(MIGRATE_V8)
                .context("migrate to v8 (users)")?;
        } else if !table_exists(&conn, "users")? {
            // M15：users 自愈（M10-TA4 教义）：`user_version=8` 已记账但表
            // 缺失（DROP 后重启）→ info 日志 + 补建**空表**。账号行不恢复
            // （身份数据自证不能——空表后由 bootstrap 超管经 POST /api/users
            // 重建，README 迁移 runbook）；认证 DAO 随即可用。
            tracing::info!(
                "users 表缺失（user_version=8 已记账）：自愈补建空账号表，\
                 既有账号不恢复、经 bootstrap 超管按需重建（M15）"
            );
            conn.execute_batch(MIGRATE_V8)
                .context("self-heal recreate users")?;
        }
        if version < 10 {
            // M18（spec §12.14）：transcripts owner 列 + 唯一索引换代
            // （v9 为 PG 专属 pg_search，SQLite 链 v8 直升 v10）
            migrate_v10(&conn).context("migrate to v10 (transcripts owner)")?;
        } else if !column_exists(&conn, "transcripts", "owner")? || v10_indexes_missing(&conn)? {
            // M18：transcripts v10 结构自愈（M10-TA4 教义）：`user_version=10`
            // 已记账但 owner 列缺失（SQLite 3.35+ DROP COLUMN，索引连带删）
            // **或** v10 索引单缺失（DBA DROP INDEX 后重启——owner 范围唯一
            // 索引是 upsert 键扩展的库级不变量硬依赖；触发面与 PG 同口径，
            // T1 评审 Important-1/Minor-2）→ info 日志 + 重放 v10（列守卫 +
            // IF NOT EXISTS 幂等，单事务见 [`migrate_v10`]）。
            tracing::info!(
                "transcripts owner 列或 v10 索引缺失（user_version=10 已记账）：\
                 自愈重放 v10 补齐（M18）"
            );
            migrate_v10(&conn).context("self-heal recreate transcripts.owner")?;
        }
        if version < 11 {
            // M21（spec §12.17）：memory_edges 边表（无向边 canonical 序）
            conn.execute_batch(MIGRATE_V11)
                .context("migrate to v11 (memory_edges)")?;
        } else if !table_exists(&conn, "memory_edges")? {
            // M21：memory_edges 自愈（M10-TA4 教义）：`user_version=11` 已
            // 记账但表缺失（DROP 后重启——边表被误删或手工清理）→ info
            // 日志 + 补建**空表**（MIGRATE_V11 幂等 DDL，表 + 索引同批）。
            // 边数据不恢复：link pass 幂等全换可重扫重建（表是结构，边是
            // 可再生产物）；edges DAO 随即可用。
            // 单事务包裹（T1 评审 Minor-1，[`migrate_v10`] 同房式）：
            // execute_batch 是逐句 autocommit——建表后建索引前中断会让
            // 下次 open 的表探针见在场即跳过自愈，idx_edges_dst 永搁。
            tracing::info!(
                "memory_edges 表缺失（user_version=11 已记账）：自愈补建空边表，\
                 既有边不恢复、link pass 重扫可重建（M21）"
            );
            conn.execute_batch("BEGIN")?;
            let heal = || -> anyhow::Result<()> {
                conn.execute_batch(MIGRATE_V11)
                    .context("self-heal recreate memory_edges (v11)")
            };
            match heal() {
                Ok(()) => conn
                    .execute_batch("COMMIT")
                    .context("commit self-heal recreate memory_edges (v11)")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }
        if version < 12 {
            // M44（spec Part C）：project_team 归属表（项目 slug → 团队 scope）
            conn.execute_batch(MIGRATE_V12)
                .context("migrate to v12 (project_team)")?;
        } else if !table_exists(&conn, "project_team")? {
            // M44 自愈（M10-TA4 教义）：表缺失 → info + 补建空表；映射行按需重配
            tracing::info!(
                "project_team 表缺失（user_version=12 已记账）：自愈补建空归属表，\
                 既有映射不恢复、按需重配（M44）"
            );
            conn.execute_batch(MIGRATE_V12)
                .context("self-heal recreate project_team")?;
        }
        if version < 13 {
            // M46：handoffs 交接单表（跨用户会话交接通道）。单事务包裹
            // （建表 + 两索引同事务——execute_batch 逐句 autocommit，中断
            // 会让索引搁浅，[`migrate_v10`] 同房式）
            conn.execute_batch("BEGIN")?;
            let mig = || -> anyhow::Result<()> {
                conn.execute_batch(MIGRATE_V13)
                    .context("migrate to v13 (handoffs)")
            };
            match mig() {
                Ok(()) => conn
                    .execute_batch("COMMIT")
                    .context("commit v13 migration (handoffs)")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        } else if !table_exists(&conn, "handoffs")? {
            // M46：handoffs 自愈（M10-TA4 教义）：`user_version=13` 已记账
            // 但表缺失（DROP 后重启——交接单表被误删或手工清理）→ info
            // 日志 + 补建**空表**（MIGRATE_V13 幂等 DDL，表 + 两索引同
            // 事务）。交接单不恢复：活跃单丢失即放行失效——受赠人侧重新
            // 发起交接即可（表是结构，单是可再生产物）；handoffs DAO 随
            // 即可用。单事务包裹（v11 自愈同房式，T1 评审 Minor-1：建表
            // 后建索引前中断会让下次 open 的表探针见在场即跳过自愈，
            // idx_handoffs_* 永搁）。
            tracing::info!(
                "handoffs 表缺失（user_version=13 已记账）：自愈补建空交接单表，\
                 既有交接单不恢复、按需重发（M46）"
            );
            conn.execute_batch("BEGIN")?;
            let heal = || -> anyhow::Result<()> {
                conn.execute_batch(MIGRATE_V13)
                    .context("self-heal recreate handoffs (v13)")
            };
            match heal() {
                Ok(()) => conn
                    .execute_batch("COMMIT")
                    .context("commit self-heal recreate handoffs (v13)")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }
        if version < 14 {
            // M46（spec 2026-11-24）：实体图谱两表（entities +
            // entity_relations）。单事务包裹（建表 + 索引同事务——
            // execute_batch 逐句 autocommit，中断会让索引搁浅，
            // [`migrate_v10`] 同房式）
            conn.execute_batch("BEGIN")?;
            let mig = || -> anyhow::Result<()> {
                conn.execute_batch(MIGRATE_V14)
                    .context("migrate to v14 (entities + entity_relations)")
            };
            match mig() {
                Ok(()) => conn
                    .execute_batch("COMMIT")
                    .context("commit v14 migration (entity graph)")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        } else if !table_exists(&conn, "entities")? || !table_exists(&conn, "entity_relations")? {
            // M46 自愈（M10-TA4 教义）：`user_version=14` 已记账但任一实体
            // 表缺失（DROP 后重启——误删或手工清理）→ info 日志 + **单事务**
            // 重放 v14（两表 + 索引同批提交——v11 memory_edges 同房式：分句
            // autocommit 中断会让表探针见在场即跳过、姊妹表/索引永不补建）。
            // 实体/关系数据不恢复：抽取产物可再生——entity pass 重扫重建
            //（表是结构，三元组是可再生产物）。
            tracing::info!(
                "entities/entity_relations 表缺失（user_version=14 已记账）：\
                 自愈补建空表，既有实体/关系不恢复、entity pass 重扫可重建（M46）"
            );
            conn.execute_batch("BEGIN")?;
            let heal = || -> anyhow::Result<()> {
                conn.execute_batch(MIGRATE_V14)
                    .context("self-heal recreate entity graph tables (v14)")
            };
            match heal() {
                Ok(()) => conn
                    .execute_batch("COMMIT")
                    .context("commit self-heal recreate entity graph tables (v14)")?,
                Err(e) => {
                    let _ = conn.execute_batch("ROLLBACK");
                    return Err(e);
                }
            }
        }
        if version < 15 {
            // M48(spec §1):team_members + scope_meta 两表
            conn.execute_batch(MIGRATE_V15)
                .context("migrate to v15 (team_members + scope_meta)")?;
        } else if !table_exists(&conn, "team_members")? || !table_exists(&conn, "scope_meta")? {
            // M48 自愈(M10-TA4 教义):表缺失 → info + 补建空表;成员行
            // 丢失重授、档位行丢失回缺省 internal(向开放方向回退,语义
            // 安全,与 v8 空表重建 bootstrap 账号同族)
            tracing::info!(
                "team_members/scope_meta 表缺失(user_version=15 已记账):\
                 自愈补建空表(M48)"
            );
            conn.execute_batch(MIGRATE_V15)
                .context("self-heal recreate v15 tables")?;
        }
        if version < 16 {
            // M50(spec §2):user_tokens 多 token 表——users.token_hash 搬为
            // 首行(label='migrated')后去列(重建表,DROP COLUMN 拒 UNIQUE 列)
            migrate_v16(&conn).context("migrate to v16 (user_tokens multi-token)")?;
        } else if !table_exists(&conn, "user_tokens")?
            || column_exists(&conn, "users", "token_hash")?
        {
            // M50 自愈(M10-TA4 教义):user_version=16 已记账但形态残缺——
            // user_tokens 表被 DROP,或 users 仍带 token_hash 列(v8 自愈
            // 重放 MIGRATE_V8 建出的 v8 形态;两探针都在 v8 自愈之后跑,
            // 组合序贯收敛)→ info + 重放 migrate_v16(内部 column_exists
            // 守卫:列在场走全量搬运,缺席只补建空表);令牌行不恢复(凭证
            // 数据自证不能——受影响用户重发 token 即恢复,与 v8 空表重建
            // 同族)
            tracing::info!(
                "user_tokens 表缺失或 users 带 token_hash 列(user_version=16 已记账):\
                 自愈重放 v16 收敛形态,既有令牌不恢复、重发即恢复(M50)"
            );
            migrate_v16(&conn).context("self-heal converge v16 shape")?;
        }
        if version < 17 {
            // M54(spec §1 SEC-1):user_tokens.expires_at TTL 列(NULL = 永久)
            migrate_v17(&conn).context("migrate to v17 (user_tokens.expires_at)")?;
        } else if !column_exists(&conn, "user_tokens", "expires_at")? {
            // M54 自愈(M10-TA4 教义):user_version=17 已记账但列缺失
            // (SQLite 3.35+ DROP COLUMN 残态 / v16 自愈重放建出的无列表形
            // ——两探针序贯收敛)→ info + 重放 v17 补列;纯加列不触行
            //(与 v16 表自愈的「令牌行不恢复」不同面:本自愈只补结构)
            tracing::info!(
                "user_tokens.expires_at 列缺失(user_version=17 已记账):\
                 自愈补列,行数据不动(M54)"
            );
            migrate_v17(&conn).context("self-heal add user_tokens.expires_at (v17)")?;
        }
        if version < 18 {
            // M57(spec 2026-11-27 R-M57-3):实体别名表(纯增量零回填;单语句
            // 原子,v15 同房式无须事务包裹)
            conn.execute_batch(MIGRATE_V18)
                .context("migrate to v18 (entity_aliases)")?;
        } else if !table_exists(&conn, "entity_aliases")? {
            // M57 自愈(M10-TA4 教义):user_version=18 已记账但表缺失(DROP 后
            // 重启——误删或手工清理)→ info + 补建**空表**(MIGRATE_V18 幂等
            // DDL)。别名数据不恢复:dream.entity 消歧步可再生(表是结构,映射
            // 是可再生产物);三法随即可用。
            tracing::info!(
                "entity_aliases 表缺失(user_version=18 已记账):\
                 自愈补建空别名表,既有别名不恢复、消歧步重扫可重建(M57)"
            );
            conn.execute_batch(MIGRATE_V18)
                .context("self-heal recreate entity_aliases (v18)")?;
        }
        if version < 19 {
            // M64(spec 2026-11-27):webhooks 事件外发订阅表(纯增量零回填;
            // 单语句原子,v18 同房式无须事务包裹)
            conn.execute_batch(MIGRATE_V19)
                .context("migrate to v19 (webhooks)")?;
        } else if !table_exists(&conn, "webhooks")? {
            // M64 自愈(M10-TA4 教义):user_version=19 已记账但表缺失(DROP 后
            // 重启)→ info + 补建空表(MIGRATE_V19 幂等 DDL)。订阅数据不恢复
            //(接收方配置在用户侧,重新 POST 创建即恢复——与 v18 别名自愈
            // 的「可再生」同族:表是结构,订阅行是用户侧配置)。
            tracing::info!(
                "webhooks 表缺失(user_version=19 已记账):\
                 自愈补建空订阅表,既有订阅不恢复、重新创建即恢复(M64)"
            );
            conn.execute_batch(MIGRATE_V19)
                .context("self-heal recreate webhooks (v19)")?;
        }
        if version < 20 {
            // M83(spec 2026-11-28 R-M83-2):transcripts tombstone 列(纯加列
            // 零回填;幂等守卫在 migrate_v20 内)
            migrate_v20(&conn).context("migrate to v20 (transcripts.purged_at)")?;
        } else if !column_exists(&conn, "transcripts", "purged_at")? {
            // M83 自愈(M10-TA4 教义):user_version=20 已记账但列缺失
            //(SQLite 3.35+ DROP COLUMN 残态)→ info + 补列(migrate_v20
            // 幂等)。纯结构自愈,行数据不动(与 v17 的 TTL 列自愈同族)。
            tracing::info!(
                "transcripts.purged_at 列缺失(user_version=20 已记账):\
                 自愈补列,行数据不动(M83)"
            );
            migrate_v20(&conn).context("self-heal add transcripts.purged_at (v20)")?;
        }
        if version < 21 {
            // M85(spec 2026-11-28 R-M85-1):memories TTL 列(纯加列零回填;
            // 幂等守卫在 migrate_v21 内)
            migrate_v21(&conn).context("migrate to v21 (memories.expires_at)")?;
        } else if !column_exists(&conn, "memories", "expires_at")? {
            // M85 自愈(M10-TA4 教义):user_version=21 已记账但列缺失
            //(DROP COLUMN 残态)→ info + 补列(migrate_v21 幂等)。
            tracing::info!(
                "memories.expires_at 列缺失(user_version=21 已记账):\
                 自愈补列,行数据不动(M85)"
            );
            migrate_v21(&conn).context("self-heal add memories.expires_at (v21)")?;
        }
        if version < 22 {
            // M86(spec 2026-11-28 A6/A3):transcripts untrusted 列 +
            // conflicts 表(纯加列/建表零回填;幂等守卫在 migrate_v22 内)
            migrate_v22(&conn).context("migrate to v22 (transcripts.untrusted + conflicts)")?;
        } else if !column_exists(&conn, "transcripts", "untrusted")?
            || !table_exists(&conn, "conflicts")?
        {
            // M86 自愈(M10-TA4 教义):user_version=22 已记账但列或表缺失
            //(DROP COLUMN/DROP TABLE 残态)→ info + 重放 v22(幂等守卫)。
            // 纯结构自愈,行数据不动(与 v17 TTL 列/v20 tombstone 列自愈
            // 同族;conflicts 行是 T3 落表后的可再生审计面)。
            tracing::info!(
                "transcripts.untrusted 列或 conflicts 表缺失(user_version=22 已记账):\
                 自愈重放 v22 补齐,行数据不动(M86)"
            );
            migrate_v22(&conn).context("self-heal v22 (transcripts.untrusted + conflicts)")?;
        }
        if version < 23 {
            // M91(spec 2026-11-29 §1.1):transcripts 段向量虚表(纯建表
            // 零回填;幂等守卫在 migrate_v23 内)
            migrate_v23(&conn, dims).context("migrate to v23 (transcript_vec)")?;
        } else if !table_exists(&conn, "transcript_vec")? {
            // M91 自愈(M10-TA4 教义,mem_vec v5 自愈同房式):
            // user_version=23 已记账但虚表缺失(DROP 后重启——「换模型重建
            // 向量表」路径同款)→ info + 按当前事实源 dims 补建**空表**
            //(复用 migrate_v23 的幂等建表)。段向量不恢复(可重建缓存,
            // ingest 索引联动重扫回填);三法随即可用。
            tracing::info!(
                "transcript_vec 表缺失(user_version=23 已记账):\
                 自愈补建空段向量表,索引联动可全量回填(M91)"
            );
            migrate_v23(&conn, dims).context("self-heal recreate transcript_vec (v23)")?;
        }
        if version < 24 {
            // Web UI 用户档案面（2026-12-01）：users 两列（v16 重建吞列
            // 兜回；纯加列零回填，幂等守卫在 migrate_v24 内）
            migrate_v24(&conn).context("migrate to v24 (users.display_name/email)")?;
        } else if !column_exists(&conn, "users", "display_name")?
            || !column_exists(&conn, "users", "email")?
        {
            // 自愈（M10-TA4 教义，v20 tombstone 列自愈同房式）：
            // user_version=24 已记账但列缺失（DROP COLUMN 残态）→ info +
            // 补列（migrate_v24 幂等）。
            tracing::info!(
                "users 档案列缺失（user_version=24 已记账）：\
                 自愈补列，行数据不动（2026-12-01 用户档案面）"
            );
            migrate_v24(&conn).context("self-heal add users.profile columns (v24)")?;
        }
        if version < 25 {
            // M96（spec 2026-12-01 §二）：memories prospective 两列（纯加列
            // 零回填；幂等守卫在 migrate_v25 内）
            migrate_v25(&conn).context("migrate to v25 (memories.trigger_at/fired_at)")?;
        } else if !column_exists(&conn, "memories", "trigger_at")?
            || !column_exists(&conn, "memories", "fired_at")?
        {
            // M96 自愈（M10-TA4 教义，v21 TTL 列同房式）：user_version=25
            // 已记账但任一列缺失（DROP COLUMN 残态）→ info + 重放 v25
            //（幂等守卫；列在部分索引 WHERE 里，须先 DROP INDEX 再 DROP
            // COLUMN 才会到达本残态——v21 自愈同注意面）。纯结构自愈，
            // 行数据不动。
            tracing::info!(
                "memories.trigger_at/fired_at 列缺失(user_version=25 已记账):\
                 自愈补列,行数据不动(M96)"
            );
            migrate_v25(&conn).context("self-heal v25 (memories.trigger_at/fired_at)")?;
        }
        // M-6 修复波：跨重启播种单调 ULID（DB max id 抬升静态——时钟回拨
        // 重启期间新 id 不低于存量，游标不悬空漏投）
        seed_monotonic_event_ulid_db(
            conn.query_row("SELECT max(id) FROM events", [], |r| {
                r.get::<_, Option<String>>(0)
            })
            .ok()
            .flatten()
            .as_deref(),
        );
        let dims = resolve_vec_dims(&conn, dims)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .context("set user_version")?;
        Ok(SqliteStore {
            inner: Arc::new(StoreInner {
                conn: std::sync::Mutex::new(conn),
                dims,
            }),
        })
    }

    /// 新增记忆（先校验），生成 ULID id 与 created_at/modified_at；last_accessed_at 置 NULL。
    pub(crate) fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        m.validate()?;
        let conn = self.inner.conn.lock().unwrap();
        insert_memory_row(&conn, m)
    }

    /// 按 id 读取记忆；命中时顺带刷新 last_accessed_at（返回值含刷新后的时间）。
    pub(crate) fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE memories SET last_accessed_at = ?1 WHERE id = ?2",
            params![now_rfc3339(), id],
        )?;
        if n == 0 {
            return Ok(None);
        }
        conn.query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .map(Some)
        .map_err(Into::into)
    }

    /// 按 id 原样读取（不触 last_accessed_at——M9-T3 授权探查专用无副作用读）。
    pub(crate) fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .optional()
        .map_err(Into::into)
    }

    /// 批量回写 last_accessed_at = now（M5-T1 检索命中路径的异步回写）。
    /// 空切片空转（不构造 `IN ()`）；未命中 id 静默（幂等，不构成错误）。
    pub(crate) fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!("UPDATE memories SET last_accessed_at = ? WHERE id IN ({placeholders})");
        let mut vals: Vec<String> = Vec::with_capacity(ids.len() + 1);
        vals.push(now_rfc3339());
        vals.extend(ids.iter().cloned());
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(&sql, rusqlite::params_from_iter(vals))?;
        Ok(())
    }

    /// 整体更新：同一事务内先把旧行快照写入 memory_versions（version_no 递增），再改写全部内容字段。
    ///
    /// TOCTOU 收口（T-C4，T6-M1）：archived 守卫下沉进 UPDATE 的 WHERE 原子
    /// 判定——行已归档而本次写会把状态带离 archived（调用方在 get 后被并发
    /// 归档的过期合并值）时拒绝；被拒写连同其版本快照随事务回滚，归档行
    /// 不被复活（复活的唯一正门是 [`SqliteStore::rollback_memory`]）。携带的
    /// status 与行一致（archived→archived）则照常放行，watch upsert 对已
    /// 归档文件条目的更新依赖此语义。
    pub(crate) fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        m.validate()?;
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        snapshot_old_version(&tx, id, actor, reason, &now)?;
        let n = tx.execute(
            "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, confidence = ?5, \
             status = ?6, tags = ?7, sources = ?8, modified_at = ?9, expires_at = ?10, \
             trigger_at = ?11, fired_at = ?12 \
             WHERE id = ?13 AND NOT (status = 'archived' AND ?6 != 'archived')",
            params![
                m.type_.as_str(),
                m.scope,
                m.title,
                m.body,
                m.confidence,
                m.status.as_str(),
                serde_json::to_string(&m.tags)?,
                serde_json::to_string(&m.sources)?,
                now,
                m.expires_at,
                m.trigger_at,
                m.fired_at,
                id
            ],
        )?;
        if n == 0 {
            // 行存在性已由 snapshot_old_version 先行判定（缺失 → NotFound），
            // 到这里 0 行命中只可能是守卫拦下
            return Err(
                CoreError::IllegalTransition(illegal_archived_msg(id, m.status.as_str())).into(),
            );
        }
        let updated =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        tx.commit()?;
        Ok(updated)
    }

    /// 仅改状态：同样先落旧行快照，再改 status 与 modified_at。
    ///
    /// archived 守卫同 [`SqliteStore::update_memory`] 下沉 WHERE（T-C4）：简化状态机
    /// "仅 archived→其他一律拒绝"在写点原子判定（复活走 rollback）。
    pub(crate) fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        snapshot_old_version(&tx, id, actor, reason, &now)?;
        let n = tx.execute(
            "UPDATE memories SET status = ?1, modified_at = ?2 \
             WHERE id = ?3 AND NOT (status = 'archived' AND ?1 != 'archived')",
            params![status.as_str(), now, id],
        )?;
        if n == 0 {
            return Err(
                CoreError::IllegalTransition(illegal_archived_msg(id, status.as_str())).into(),
            );
        }
        let updated =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        tx.commit()?;
        Ok(updated)
    }

    /// 列表查询（裁定 R2）：`ORDER BY modified_at DESC, id ASC`（确定性
    /// ——id 作并列次序键），limit 用 SQL LIMIT、offset 用 SQL OFFSET
    /// （分页窗口，T-B1 为 gen/watch 拉全量铺路；offset 缺省语义 = 0）；
    /// 过滤参数为 None 时不参与过滤。M86 A7：not_type/not_scope NOT
    /// 排除下推（语义见 trait 面 [`StoreBackend::list_memories`]）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list_memories(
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
    }

    /// 行级可见列表（M10-TA1）：语义同 [`SqliteStore::list_memories`] 加
    /// [`ScopeView`] 可见性谓词下推进 WHERE（分页窗口在过滤后行集上取）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list_memories_visible(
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
    }

    /// 列表实现（全入口共用：`list_memories` / `list_memories_visible` /
    /// trait `list_memories_ranged`）。
    ///
    /// 可见性谓词（view = Some 时）拼进 WHERE（M48 四通道，spec §2.2，
    /// 与内存版 [`ScopeView::is_visible`] 同语义）——可见性参数（编号 u=
    /// username、p= `personal:<username>`；本人库判主：精确命中两段，或
    /// `personal:<me>:` 冒号后继 = M32 三段项目子 scope 归首段 owner，
    /// spec §A1-2）。四通道：① 本人 personal 精确/子树；② 显式 ACL 行
    /// 精确命中（行 > 档位，R-M9-6）；③ 成员通道（team_members 子查询，
    /// scope 落在本人任一成员根子树）；④ 档位收紧（scope_meta private
    /// 反连接——`substr(scope, 1, 9) <> 'personal:'` 收紧 personal 豁免，
    /// 本人/显式行通道先判不受档位影响）；⑤ 其余可见（internal 兜底 =
    /// 现状）。
    ///
    /// 子树匹配安全前提（M48；R-M48 审查裁定 fix-1）：③④ 的子树匹配用
    /// substr 字节序等值（根前缀等值 + 后随分隔符 `:` 单字符，与 personal
    /// 通道 M10-B 同口径）——根白名单 `_` 合法（valid_username 放行），若
    /// 走 LIKE 则 `_` 单字符通配会过匹配异团队根（fail-open 越权可见），
    /// substr 等值下通配符语义整体不适用；`%` 与冒号被白名单禁除
    /// （team_members.team / scope_meta.scope 写入面契约，serve 写入面收口；
    /// 行契约见 [`TeamMemberRow`] / [`ScopeMetaRow`]：均为两段根全形——档位
    /// 行的两段根形态同时保证 SQL 子树判定与内存版 `two_seg_root` 判定
    /// 同构）。personal 通道判主
    /// 仍用 substr 等值比较（M10-B，A 递延必修）：SQLite 的 LIKE 对 ASCII
    /// 大小写不敏感，`NOT LIKE 'personal:%'` 会把 `Personal:alice` 等混合
    /// 大小写 scope 误判为私有过度收口；substr 等值在两后端同为逐字节
    /// 精确比较，双后端语料测试锁定。全程参数化（谓词零新绑定参数——
    /// 两条 EXISTS 子查询全走可见性两参数），无注入面（preflight A1）。
    ///
    /// M11（R-M11-2）：scope 段可携带尾星前缀语法（`team:eng*`）——前缀
    /// 段走 `substr(scope, 1, ?n) = ?m`（?n = 前缀字符窗宽、?m = 前缀；
    /// substr 取字符窗、等值按 BINARY 逐字节，与 [`ScopeSel::matches`]
    /// 同口径）；纯星（空前缀）经 [`ScopeSel::parse`] 拒绝（Invalid）。
    ///
    /// M62（R-M62-4）：`type_`/`scope` 列表化——`type IN (?,…)`（占位符
    /// 数随列表）与 `(scope = ? OR substr(…) = ? OR …)` 段列表 OR 组合，
    /// 全参数化占位符（无值拼接）；字段内列表 = OR、跨字段 = AND、
    /// `None` = 不过滤；空列表 = 诚实 IN 空集（恒假子句 `0`）。占位符
    /// 弃用 M62 前的固定 ?1..?11 + NULL 中性占位形态，改为按子句出现
    /// 顺序逐个编号（绑定序 = 编号序；可见性/时间参数按编号多处复用）。
    ///
    /// M13（spec §12.9-1）：`created_at` 闭区间（[`TimeRange`]，R-M13-1）
    /// 下推进 WHERE——TEXT 列按库内规范形态（定宽纳秒 + Z）字典序比较
    /// = 时间序，界值由 [`TimeRange`] 归一成同形态后传入（+08:00 与 Z
    /// 同时刻同谓词）；与既有过滤栈 AND 组合，分页窗口在全部谓词过滤后
    /// 的行集上取（分页精确，R-M10-1 同裁定）。range = None 时该谓词不
    /// 参与（零漂移）。
    /// M86 A7：`not_type`/`not_scope` NOT 排除下推——`type NOT IN (?,…)`
    /// 与 scope 段列表 OR 的否定外裹 `NOT (scope = ? OR substr(…) = ? …)`
    /// （段语法与正面完全一致：精确段等值 / 前缀段 substr 字符窗等值，
    /// 任一段纯星 Invalid 上抛）；None/空列表 = 不排除（否定空集恒真，
    /// 子句省略——与正面空列表恒假 `0` 互为镜像）。与全部既有谓词 AND
    /// 组合。10 参（含 self）见 trait 面同名方法的 allow 注记。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn list_memories_ranged(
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
        use rusqlite::types::Value as Sv;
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
        // 动态占位符：按子句出现顺序编号，绑定序 = 编号序（可见性/时间
        // 参数被 SQL 多处引用，按编号复用即同一绑定值）
        let mut n = 0usize;
        macro_rules! ph {
            () => {{
                n += 1;
                format!("?{n}")
            }};
        }
        let mut parts: Vec<String> = Vec::new();
        let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::new();
        // —— type IN 列表（M62）：空列表 = 空集（恒假），None = 不过滤 ——
        let type_vals: Vec<Sv> = type_
            .map(|ts| {
                ts.iter()
                    .map(|t| Sv::Text(t.as_str().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        match type_ {
            Some([]) => parts.push("0".to_string()),
            Some(_) => {
                let mut phs = Vec::with_capacity(type_vals.len());
                for _ in &type_vals {
                    phs.push(ph!());
                }
                parts.push(format!("type IN ({})", phs.join(", ")));
                binds.extend(type_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
            }
            None => {}
        }
        // —— A7 not_type NOT IN（M86）：空列表 = 否定空集恒真 → 子句
        //    省略（与正面空列表恒假互为镜像）——
        let not_type_vals: Vec<Sv> = not_type
            .filter(|ts| !ts.is_empty())
            .map(|ts| {
                ts.iter()
                    .map(|t| Sv::Text(t.as_str().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if !not_type_vals.is_empty() {
            let mut phs = Vec::with_capacity(not_type_vals.len());
            for _ in &not_type_vals {
                phs.push(ph!());
            }
            parts.push(format!("type NOT IN ({})", phs.join(", ")));
            binds.extend(not_type_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
        }
        // —— status 等值（在场才有子句）——
        let status_v: Option<String> = status.map(|s| s.as_str().to_string());
        if let Some(sv) = &status_v {
            let p = ph!();
            parts.push(format!("status = {p}"));
            binds.push(sv);
        }
        // —— scope 段列表 OR（M62）：精确段 `scope = ?`、前缀段
        //    `substr(scope, 1, ?窗宽) = ?前缀`（M11 同口径），括号组合 ——
        let mut scope_vals: Vec<Sv> = Vec::new();
        match sels.as_deref() {
            Some([]) => parts.push("0".to_string()),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            let p = ph!();
                            frags.push(format!("scope = {p}"));
                            scope_vals.push(Sv::Text(e.clone()));
                        }
                        ScopeSel::Prefix(pfx) => {
                            let w = ph!();
                            let p = ph!();
                            frags.push(format!("substr(scope, 1, {w}) = {p}"));
                            scope_vals.push(Sv::Integer(ScopeSel::prefix_window_chars(pfx)));
                            scope_vals.push(Sv::Text(pfx.clone()));
                        }
                    }
                }
                parts.push(format!("({})", frags.join(" OR ")));
                binds.extend(scope_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
            }
            None => {}
        }
        // —— TTL 谓词（M85，R-M85-2/4）：exclude_expired = true 时滤过期
        //    行（NULL = 永续恒过；TEXT 列归一串字典序 = 时间序直比，
        //    now 绑定与 created_at 同形）。缺省 false = 不过滤（既有
        //    dream/watch/gen 全量拉取面零漂移）——仅 REST 列表/检索
        //    端点经查询参数显式开启。——
        let now_v: Option<String> = if exclude_expired {
            let p = ph!();
            parts.push(format!("(expires_at IS NULL OR expires_at > {p})"));
            Some(now_rfc3339())
        } else {
            None
        };
        if let Some(nv) = &now_v {
            binds.push(nv as &dyn rusqlite::ToSql);
        }
        // —— A7 not_scope 否定外裹（M86）：段列表 OR 组合外裹 NOT (…)
        //    （段语法与正面完全一致——精确段 `scope = ?`、前缀段
        //    `substr(scope, 1, ?窗宽) = ?前缀`）；空列表 = 恒真省略 ——
        let mut not_scope_vals: Vec<Sv> = Vec::new();
        if let Some(segs) = not_sels.as_deref().filter(|s| !s.is_empty()) {
            let mut frags = Vec::with_capacity(segs.len());
            for sel in segs {
                match sel {
                    ScopeSel::Exact(e) => {
                        let p = ph!();
                        frags.push(format!("scope = {p}"));
                        not_scope_vals.push(Sv::Text(e.clone()));
                    }
                    ScopeSel::Prefix(pfx) => {
                        let w = ph!();
                        let p = ph!();
                        frags.push(format!("substr(scope, 1, {w}) = {p}"));
                        not_scope_vals.push(Sv::Integer(ScopeSel::prefix_window_chars(pfx)));
                        not_scope_vals.push(Sv::Text(pfx.clone()));
                    }
                }
            }
            parts.push(format!("NOT ({})", frags.join(" OR ")));
            binds.extend(not_scope_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
        }
        // —— 可见性谓词（M48 四通道；模板与 M62 前逐字同构，仅占位编号
        //    动态代入 u/p 两参数）——
        let (vis_part, user_v, personal_v) = match view {
            Some(v) => {
                let u = ph!();
                let p = ph!();
                (
                    format!(
                        " AND (scope = {p} \
                           OR (substr(scope, 1, length({p})) = {p} \
                               AND substr(scope, length({p}) + 1, 1) = ':') \
                           OR scope IN (SELECT scope FROM scope_acl WHERE \"user\" = {u}) \
                           OR EXISTS (SELECT 1 FROM team_members t WHERE t.\"user\" = {u} \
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
        if let (Some(uv), Some(pv)) = (&user_v, &personal_v) {
            binds.push(uv as &dyn rusqlite::ToSql);
            binds.push(pv as &dyn rusqlite::ToSql);
        }
        // —— created_at 闭区间（M13；在场才有子句）——
        let (since_v, until_v) = match range {
            Some(r) => (r.since.clone(), r.until.clone()),
            None => (None, None),
        };
        let mut time_part = String::new();
        if let Some(sv) = &since_v {
            let p = ph!();
            time_part.push_str(&format!(" AND created_at >= {p}"));
            binds.push(sv);
        }
        if let Some(uv) = &until_v {
            let p = ph!();
            time_part.push_str(&format!(" AND created_at <= {p}"));
            binds.push(uv);
        }
        // —— 分页窗口（恒在场）——
        let lim = ph!();
        let off = ph!();
        // vis/time 片段以 " AND" 起头：全空 = 无 WHERE；过滤栈空而谓词
        // 在场时以 `WHERE 1=1` 承接（语义不变，纯承接形态）
        let tail = format!("{vis_part}{time_part}");
        let where_clause = if parts.is_empty() {
            if tail.is_empty() {
                String::new()
            } else {
                format!(" WHERE 1=1{tail}")
            }
        } else {
            format!(" WHERE {}{tail}", parts.join(" AND "))
        };
        let sql = format!(
            "SELECT {MEMORY_COLS} FROM memories{where_clause}
             ORDER BY modified_at DESC, id ASC LIMIT {lim} OFFSET {off}"
        );
        binds.push(&limit);
        binds.push(&offset);
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(binds.as_slice(), row_to_memory)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// 版本链（version_no, actor, reason, at），按 version_no 升序；
    /// 该记忆尚无快照时返回空（不报 NotFound）。
    pub(crate) fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT version_no, actor, reason, at FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )?;
        let rows = stmt.query_map(params![id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// （M57 Part B）as-of 历史读（sync 内核）：`SELECT snapshot, at,
    /// version_no` 按 version_no 升序取链，第一条 `at > T` 的快照直取
    /// （严格大于：T == at(vK) → v_{K+1}；T < at(v1) → v1 初态）；全部
    /// `at <= T`（或空链）→ 当前行。RFC3339 纳秒定宽串：字典序 = 时间序
    /// （[`now_rfc3339`] 同口径），免解析。quiet 纪律：当前行路径内联
    /// [`SqliteStore::get_memory_quiet`] 的同款 SELECT（连接锁已持有，
    /// 不自调 async 包装口——`list_versions` 同款锁纪律）。
    pub(crate) fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        ensure_asof_input(id, at)?;
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT snapshot, at, version_no FROM memory_versions
             WHERE memory_id = ?1 ORDER BY version_no ASC",
        )?;
        let rows: Vec<(String, String, i64)> = {
            let mapped = stmt.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        };
        drop(stmt);
        // version_no 升序扫描，命中即最老合格快照（快照 N = 第 N 次变更前
        // 状态——at(vK) 时刻的第 K 次变更已发生，故取 v_{K+1}）
        for (snap, snap_at, version_no) in &rows {
            if snap_at.as_str() > at {
                return parse_snapshot_full(snap).map(|m| Some((m, Some(*version_no))));
            }
        }
        // 全部快照 at <= T（或空链）→ 当前行（quiet：内联同款 SELECT）
        conn.query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .optional()
        .map_err(Into::into)
        .map(|m| m.map(|mem| (mem, None)))
    }

    /// 回滚到指定版本：同一事务内先把当前行快照入版本链（version_no 续增，
    /// reason 注明回滚目标），再用该版本快照整体覆盖内容字段（含 status 与
    /// created_at；modified_at 刷新为当前时间）。版本不存在 → NotFound。
    pub(crate) fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
    ) -> anyhow::Result<Memory> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let snap: String = tx
            .query_row(
                "SELECT snapshot FROM memory_versions WHERE memory_id = ?1 AND version_no = ?2",
                params![id, version_no],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("memory {id} version {version_no}")))?;
        snapshot_old_version(
            &tx,
            id,
            actor,
            &format!("rollback to version {version_no}"),
            &now,
        )?;
        let s: SnapshotRow = serde_json::from_str(&snap)
            .with_context(|| format!("parse version snapshot of memory {id} v{version_no}"))?;
        tx.execute(
            "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, confidence = ?5, \
             status = ?6, tags = ?7, sources = ?8, created_at = ?9, modified_at = ?10 WHERE id = ?11",
            params![
                MemoryType::from_str(&s.r#type)?.as_str(),
                s.scope,
                s.title,
                s.body,
                s.confidence,
                MemoryStatus::from_str(&s.status)?.as_str(),
                serde_json::to_string(&s.tags)?,
                serde_json::to_string(&s.sources)?,
                s.created_at,
                now,
                id
            ],
        )?;
        let updated =
            fetch_memory(&tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
        tx.commit()?;
        Ok(updated)
    }

    /// （M51 R-M51-1）edit 提案：单事务——读目标 → 校验（active /
    /// 非提案行）→ 合并 patch 成提案 NewMemory（未传字段继承目标）→
    /// validate → 单开提案检查（json_each 精确等值双前缀）→ 插提案行。
    pub(crate) fn propose_memory_edit(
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
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let target = fetch_memory(&tx, target_id)?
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
        let open: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je WHERE je.value IN (?1, ?2)))",
            params![edit_ptr, dep_ptr],
            |r| r.get(0),
        )?;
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
        let row = insert_memory_row(&tx, &proposal)?;
        tx.commit()?;
        Ok(row)
    }

    /// （M51 R-M51-5）deprecate 提案：同 propose_memory_edit 的校验/互斥
    /// 链，type=feedback、title 合成、body=reason、
    /// sources=[lt:deprecate:<target>]。
    pub(crate) fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let target = fetch_memory(&tx, target_id)?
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
        let open: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM memories m WHERE m.status = 'pending' \
             AND EXISTS (SELECT 1 FROM json_each(m.sources) je WHERE je.value IN (?1, ?2)))",
            params![edit_ptr, dep_ptr],
            |r| r.get(0),
        )?;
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
        let row = insert_memory_row(&tx, &proposal)?;
        tx.commit()?;
        Ok(row)
    }

    /// （M51 R-M51-3/R-M51-4）批准 apply：单事务——提案 pending 校验 →
    /// 指针解析 kind/target → 目标 archived 守卫 → edit：快照 + 整体改写
    /// （sources 保目标自带，status 保持目标现状）/ deprecate：快照 + 置
    /// conflict → 提案行快照 + 归档（reason="proposal applied"）→ 提交前
    /// 统一重取目标行返回（两分支只落库，最简形态）。
    pub(crate) fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let proposal = fetch_memory(&tx, proposal_id)?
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
        let target = fetch_memory(&tx, &target_id)?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        // 目标 archived 守卫：提案批准只作用于未归档目标（归档行的唯一
        // 复活正门是 rollback_memory）；edit 的改写 UPDATE 同款守卫下沉
        // WHERE（T-C4 形态）作纵深防御。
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
                snapshot_old_version(&tx, &target_id, actor, reason, &now)?;
                let n = tx.execute(
                    "UPDATE memories SET type = ?1, scope = ?2, title = ?3, body = ?4, \
                     confidence = ?5, status = ?6, tags = ?7, sources = ?8, modified_at = ?9 \
                     WHERE id = ?10 AND NOT (status = 'archived' AND ?6 != 'archived')",
                    params![
                        proposal.type_.as_str(),
                        target.scope,
                        proposal.title,
                        proposal.body,
                        proposal.confidence,
                        target.status.as_str(),
                        serde_json::to_string(&proposal.tags)?,
                        serde_json::to_string(&target.sources)?,
                        now,
                        target_id
                    ],
                )?;
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id,
                        target.status.as_str(),
                    ))
                    .into());
                }
            }
            ProposalKind::Deprecate => {
                snapshot_old_version(&tx, &target_id, actor, reason, &now)?;
                let n = tx.execute(
                    "UPDATE memories SET status = 'conflict', modified_at = ?1 \
                     WHERE id = ?2 AND status != 'archived'",
                    params![now, target_id],
                )?;
                if n == 0 {
                    return Err(CoreError::IllegalTransition(illegal_archived_msg(
                        &target_id, "conflict",
                    ))
                    .into());
                }
            }
        }
        // 提案行归档：先快照后改（版本链账目完整）。连接互斥下归档守卫
        // 不会判负（提案行已在同事务校验 pending）。
        snapshot_old_version(&tx, proposal_id, actor, "proposal applied", &now)?;
        tx.execute(
            "UPDATE memories SET status = 'archived', modified_at = ?1 \
             WHERE id = ?2 AND status != 'archived'",
            params![now, proposal_id],
        )?;
        let final_target = fetch_memory(&tx, &target_id)?
            .ok_or_else(|| CoreError::NotFound(format!("memory {target_id}")))?;
        tx.commit()?;
        Ok(final_target)
    }

    /// 按 `(owner, machine, session_id)` 先删后插（同一事务，M18 起 upsert
    /// 键含 owner）：同 owner 同会话多次上传全量只留最新一行，且每次生成
    /// 新 ULID（不用 `INSERT OR REPLACE`——保持新 id 语义，T4 按 sources
    /// 中 transcript id 幂等判重，见裁定 R-M2-3）。capture 服务端去重的
    /// 写入点（防旧版 Stop hook / PreCompact 期间的重复上传）。
    ///
    /// M14（spec §12.10-1）起为 [`SqliteStore::upsert_transcript_tristate`]
    /// 弃置 `replaced` 的薄壳（既有调用面零漂移；at 恒墙钟——时间保真
    /// 走 tristate 本体的 `at` 参数，M35）。
    pub(crate) fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
        Ok(self.upsert_transcript_tristate(t, None)?.record)
    }

    /// （M14，spec §12.10-1）三态形态的 upsert：同事务内先取同
    /// (owner, machine, session_id) 旧行，再照旧 DELETE+INSERT，返回旧记录
    /// 与 [`ReplaceKind::classify`] 纯字节判定（无旧行——首次上传——
    /// `replaced = None`）。写路径与既有 [`SqliteStore::upsert_transcript`]
    /// 逐字一致（先删后插、每次新 ULID）。
    pub(crate) fn upsert_transcript_tristate(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        let id = new_ulid();
        // M35（devpipeline）：显式 at（RFC3339）→ normalize 成墙钟行同款
        // UTC Z 形（Nanos）；None = 服务端墙钟（既有行为零漂移）
        let at = match at {
            Some(s) => chrono::DateTime::parse_from_rfc3339(s)
                .map_err(|e| anyhow::anyhow!("invalid transcript at {s:?}: {e}"))?
                .with_timezone(&chrono::Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
            None => now_rfc3339(),
        };
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let old = tx
            .prepare(
                "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
                 untrusted
                 FROM transcripts
                 WHERE owner = ?1 AND machine = ?2 AND session_id = ?3",
            )?
            .query_row(params![t.owner, t.machine, t.session_id], row_to_transcript)
            .optional()?;
        tx.execute(
            "DELETE FROM transcripts
             WHERE owner = ?1 AND machine = ?2 AND session_id = ?3",
            params![t.owner, t.machine, t.session_id],
        )?;
        tx.execute(
            "INSERT INTO transcripts \
             (id, machine, project, session_id, agent, content, at, owner, untrusted)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                t.machine,
                t.project,
                t.session_id,
                t.agent,
                t.content,
                at,
                t.owner,
                t.untrusted
            ],
        )?;
        tx.commit()?;
        let record = TranscriptRecord {
            id,
            at,
            owner: t.owner.clone(),
            machine: t.machine.clone(),
            project: t.project.clone(),
            session_id: t.session_id.clone(),
            agent: t.agent.clone(),
            content: t.content.clone(),
            purged_at: None,
            untrusted: t.untrusted,
        };
        let replaced = old.map(|o| {
            let kind = ReplaceKind::classify(&o.content, &t.content);
            (o, kind)
        });
        Ok(TranscriptUpsert { record, replaced })
    }

    /// 按 id 读取转录记录。
    pub(crate) fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id = ?1",
            params![id],
            row_to_transcript,
        )
        .optional()
        .map_err(Into::into)
    }

    /// （M91 T3）by ids 批量取段行：动态 IN 占位
    /// （[`SqliteStore::memories_by_ids`] 同构），按 id 升序确定性返回；
    /// 不在场 id 静默缺席；空集不触库。**单行 decode 容错**（控制器
    /// 裁定）：行转换 Err（含 T1 占位段行 machine/session_id NULL——
    /// `row_to_transcript` 的非 Option 读面）warn + 跳过该行不炸检索；
    /// prepare 失败（查询级）原样上抛。
    pub(crate) fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts WHERE id IN ({placeholders}) ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(ids), row_to_transcript)?;
        let mut out = Vec::with_capacity(ids.len());
        for row in rows {
            match row {
                Ok(r) => out.push(r),
                Err(e) => tracing::warn!(
                    error = %e,
                    "transcript row decode failed; skipped (M91 占位/坏行容错)"
                ),
            }
        }
        Ok(out)
    }

    /// （M91 T5，spec 2026-11-29 §1.2）段邻查：trait
    /// [`StoreBackend::transcript_neighbors`] 的 SQLite 实现——owner+
    /// machine 等值下推（主段身份锚定，fix-1 R-M91-10）+ 前缀收窄
    /// （LIKE + [`escape_like`] 按字面）→ key 精确等值 + w 闭窗在
    /// Rust 侧收口（解析后数值域排序）。tombstone 行缺席；单行 decode
    /// 容错 warn 跳过（[`SqliteStore::get_transcripts_by_ids`] 裁定
    /// 同款）。
    pub(crate) fn transcript_neighbors(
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
        let conn = self.inner.conn.lock().unwrap();
        let pattern = format!("{}-w%", escape_like(key));
        let mut stmt = conn.prepare(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = ?1 AND machine = ?2 AND session_id LIKE ?3 ESCAPE '\\'
               AND purged_at IS NULL",
        )?;
        let rows = stmt.query_map(params![owner, machine, pattern], row_to_transcript)?;
        // w 闭窗 [w-adj, w+adj]（饱和防极端配置溢出）≠ 自身，按 w 数值升序
        let lo = w.saturating_sub(adjacent as u64);
        let hi = w.saturating_add(adjacent as u64);
        let mut picked: Vec<(u64, TranscriptRecord)> = Vec::new();
        for row in rows {
            match row {
                Ok(r) => {
                    if let Some((k2, w2)) = crate::backend::parse_segment_session_id(&r.session_id)
                    {
                        if k2 == key && w2 != w && w2 >= lo && w2 <= hi {
                            picked.push((w2, r));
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
    pub(crate) fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = ?1 AND machine = ?2 AND session_id = ?3",
            params![owner, machine, session_id],
            row_to_transcript,
        )
        .optional()
        .map_err(Into::into)
    }

    /// 水位之后未处理的转录，按 id（ULID 字典序 = 时间序）升序、至多 `limit` 条。
    /// `after_id` 为 None 时从头扫。M2-4 编码级（dream）的扫描入口。
    /// **M18（R-M18-3）：全局扫描跨 owner**——owner 过滤在 dream 侧。
    pub(crate) fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        // M86 Minor-1：untrusted 谓词按调用面分流（encode false / 导出 true）
        let untrusted_pred = if include_untrusted {
            ""
        } else {
            " AND untrusted = 0"
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE (?1 IS NULL OR id > ?1) AND purged_at IS NULL{untrusted_pred}
             ORDER BY id ASC LIMIT ?2",
        ))?;
        let rows = stmt.query_map(params![after_id, limit], row_to_transcript)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// （M18，R-M18-3）DISTINCT owner + 字典序升序（trait 文档：确定性
    /// 排序，dream 编码级逐 owner 扫描的驱动面）。
    pub(crate) fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT DISTINCT owner FROM transcripts ORDER BY owner ASC")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// （M83，spec 2026-11-28 R-M83-2..5）保留期候选谓词（两档豁免内嵌，
    /// [`SqliteStore::purge_expired_transcripts`] 与
    /// [`SqliteStore::count_expired_transcripts`] 共用单点）：
    /// - `purged_at IS NULL`：tombstone 行不再入候选（幂等）；
    /// - `at < ?cutoff`：保留期外（cutoff 归一 Z 纳秒串字典序直比）；
    /// - **dream 水位豁免**（R-M83-4）：`id <= COALESCE((SELECT value
    ///   FROM dream_state WHERE key='enc:o:'||owner), '')`——行 id 超
    ///   该 owner 行水位（或无水位 → COALESCE 空串，非空 ULID 恒 `>`
    ///   空串 → 谓词 false）即未提炼不清理；
    /// - **被引用豁免**（R-M83-3）：NOT EXISTS active 记忆 sources 含
    ///   `lt:t:` 指针，**双形态**（R-M91-18）：①旧行 id 指针
    ///   （LIKE 锚定：`%"lt:t:%<id>%`——26 位 ULID 与内容寻址 16 位
    ///   hex 域不同不误收）②M91 内容寻址指针
    ///   `lt:t:<machine>:<session_id>:<hash>`（LIKE 冒号双锚定：
    ///   `%:<session_id>:%`——session 前有 machine 层不可前缀锚定；
    ///   双冒号天然防 session 前缀包含误配〔`:conv-w01` 不会命中
    ///   `:conv-w012:`〕。同 session 多段共享豁免 = 粒度变粗，保守
    ///   安全侧。session_id 含 `_` 时 LIKE 单字符通配可宽一档误配，
    ///   同为保守侧，记档接受）。非 active 引用不豁免。
    ///   **双后端形态微差**（终审 Minor-1）：sqlite 整列 LIKE（sources
    ///   为 TEXT）理论上可跨 JSON 相邻元素边界误配（id 恰被切断分布在
    ///   两元素间）——后果 = 多豁免一行不清，**保守安全侧**；PG 侧
    ///   `RETENTION_CANDIDATES_WHERE` 走 `jsonb_array_elements_text`
    ///   元素级精确匹配。语义同为「宁多留勿误清」。
    const RETENTION_CANDIDATES: &str = "
      SELECT t.id FROM transcripts t
      WHERE t.purged_at IS NULL AND t.at < ?1
        AND t.id <= COALESCE(
          (SELECT s.value FROM dream_state s WHERE s.key = 'enc:o:' || t.owner),
          '')
        AND NOT EXISTS (
          SELECT 1 FROM memories m
          WHERE m.status = 'active'
            AND (m.sources LIKE '%\"lt:t:%' || t.id || '%'
                 OR m.sources LIKE '%:' || t.session_id || ':%')
        )";

    /// （M83）trait [`StoreBackend::purge_expired_transcripts`] 的 SQLite
    /// 实现：单语句 UPDATE-IN-SELECT（子查询 ORDER BY at,id + LIMIT batch
    /// 最老先清防长事务）；受影响行数 = 返回值（幂等重跑恒 0）。M91 T6
    /// 起为 [`SqliteStore::purge_expired_transcripts_ids`] 的 len 薄壳
    /// （`RETURNING id` 单语句原子产出 id 集——行数语义逐字节不变）。
    pub(crate) fn purge_expired_transcripts(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        let n = self
            .purge_expired_transcripts_ids(retention_days, batch, now_rfc3339)?
            .len();
        u64::try_from(n).context("purge 行数计数溢出")
    }

    /// （M91 T6）trait [`StoreBackend::purge_expired_transcripts_ids`] 的
    /// SQLite 实现：同候选谓词的单语句 `UPDATE ... RETURNING id`（SQLite
    /// 3.35+；谓词/序/批次与 u64 形态共用 [`Self::RETENTION_CANDIDATES`]
    /// 常量——两形态无分叉面），保留清理联动按返回 id 集同步清段向量/
    /// 段索引文档（[`crate::Lingtai::deindex_transcript`]）。返回顺序不
    /// 保证（IN 子查询序不外溢），消费方按集语义使用；幂等重跑恒空集。
    pub(crate) fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "UPDATE transcripts SET content = '', purged_at = ?2
                 WHERE id IN ({} ORDER BY t.at ASC, t.id ASC LIMIT ?3)
                 RETURNING id",
            Self::RETENTION_CANDIDATES
        ))?;
        let ids = stmt
            .query_map(params![cutoff, now_rfc3339, batch], |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("purge expired transcripts (M91 ids 形态 RETURNING 行回读)")?;
        Ok(ids)
    }

    /// （M83，R-M83-8）首轮存量预警计数：同候选谓词 COUNT（无 LIMIT——
    /// 预警报全量而非首批）。
    pub(crate) fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        let cutoff = crate::backend::retention_cutoff(now_rfc3339, retention_days)?;
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn
            .query_row(
                &format!("SELECT count(*) FROM ({})", Self::RETENTION_CANDIDATES),
                params![cutoff],
                |r| r.get(0),
            )
            .context("count expired transcripts (M83)")?;
        u64::try_from(n).context("count 溢出")
    }

    /// （M93 T10，R-M93-5）trait [`StoreBackend::tombstone_transcript_sessions`]
    /// 的 SQLite 实现：按 `(owner, machine, session_id)` 逐键 UPDATE
    /// （docs 孤儿清理是单文件数行的小批量面，非 M83 的批量保留清——
    /// 免 IN 占位符拼装）；`purged_at IS NULL` 门 = 幂等（已 tombstone 行
    /// 不重写、`purged_at` 值稳定）。行不存在（清理先于任何成功摄取的
    /// 竞态）= 0 受影响行，非错误。
    pub(crate) fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        if session_ids.is_empty() {
            return Ok(0);
        }
        let conn = self.inner.conn.lock().unwrap();
        let mut n = 0u64;
        for sid in session_ids {
            n += u64::try_from(
                conn.execute(
                    "UPDATE transcripts SET content = '', purged_at = ?4
                     WHERE owner = ?1 AND machine = ?2 AND session_id = ?3
                       AND purged_at IS NULL",
                    params![owner, machine, sid, now_rfc3339],
                )
                .context("tombstone transcript sessions (M93 T10)")?,
            )
            .context("tombstone 行数计数溢出")?;
        }
        Ok(n)
    }

    /// （M56，spec §1）per-user 导出投影（trait 文档同语义）：memories =
    /// `personal:<username>` **全 status**（不加 status 过滤）；transcripts
    /// = owner 等值。判主谓词与 M48 可见性 personal 通道同式（substr 字节
    /// 序等值——根前缀等值 + 后随分隔符 `:` 单字符，M10-B/M32：三段子
    /// scope 归首段 owner，`personal:u1` 不误收 `personal:u11`）——**不走
    /// LIKE**：根白名单 `_` 合法（单字符通配过匹配）且 SQLite LIKE 对
    /// ASCII 大小写不敏感（`personal:U1` 会被前缀误收），substr 等值下
    /// 两坑整体不适用（R-M48 审查裁定 fix-1 同裁定面）。全程参数化无
    /// 注入面。排序取既有列表确定性序（`modified_at DESC, id ASC` /
    /// `at DESC, id ASC`），导出可复现。
    pub(crate) fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        let personal = format!("personal:{username}");
        let conn = self.inner.conn.lock().unwrap();
        // 判主谓词走 [`Self::PERSONAL_PRED`] 单点（M4 修复：purge 侧同常量
        // ——消除双份物理拷贝的漂移面）
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE {}
             ORDER BY modified_at DESC, id ASC",
            Self::PERSONAL_PRED
        ))?;
        let memories = stmt
            .query_map(params![personal], row_to_memory)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = conn.prepare(
            "SELECT id, machine, project, session_id, agent, content, at, owner, purged_at, \
             untrusted
             FROM transcripts
             WHERE owner = ?1
             ORDER BY at DESC, id ASC",
        )?;
        let transcripts = stmt
            .query_map(params![username], row_to_transcript)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ExportBundle {
            memories,
            transcripts,
        })
    }

    /// （M56 Task 2，spec §2）`personal:<u>` 判主谓词（T1
    /// [`SqliteStore::export_user_data`] 与 T2 [`SqliteStore::purge_user_data`]
    /// **共用本常量单点**——M4 修复：消除双份物理拷贝漂移面；R-M56-9：
    /// 两段精确 ∪ 冒号后继子树——substr 字节序等值不走 LIKE，
    /// `personal:u1` 不误收 `personal:u11`；M32 三段子 scope 归首段
    /// owner）。`?1` 绑 `personal:<username>` 全形；多表复用（memories
    /// 子查询/直删、entities、entity_relations）。
    const PERSONAL_PRED: &str = "(scope = ?1
        OR (substr(scope, 1, length(?1)) = ?1
            AND substr(scope, length(?1) + 1, 1) = ':'))";

    /// （M56 Task 2，spec §2）per-user 分层抹除（trait 文档同语义）：
    /// 同锁单事务（[`SqliteStore::delete_user_cascade`] 先例）依 FK 序
    /// 物理删 personal 子树（memory_versions → mem_vec → memory_edges →
    /// memories → 图谱两表）+ `Full` 档 transcripts/handoffs + events/
    /// 幸存版本链匿名化 + tombstone。要点：
    ///
    /// - 子表用 `IN (SELECT … WHERE 判主谓词)` 子查询形态——免物化 id 集
    ///   也免 SQLITE_MAX_VARIABLE_NUMBER（999）动态占位上限；mem_vec 是
    ///   vec0 虚拟表，IN 子查询不在其约束下推保证域内，逐 id 等值删
    ///   （upsert 的 UPDATE 同形态），id 集先物化。
    /// - events 匿名化 UPDATE 单语句 CASE 形态：WHERE 两析取支（actor
    ///   等值 / 白名单 kind + payload.username 等值）各自保证至少一列
    ///   实际改值（purged ≠ 原值），故受影响行数 = **实际改写行数**，
    ///   幂等重跑两支零命中、计数恒 0——WHERE 刻意不含「actor 已是
    ///   purged 形态」支（含之会把已改写行再计一遍，破坏幂等计数）。
    ///   `json_valid`/`json_type` 守卫：payload 非 JSON/非对象/无该键
    ///   跳过（events.payload 由 append_event 恒写合法 JSON，守卫为
    ///   防御面）；SQLite AND 链短路求值，json_extract 不会在非法
    ///   JSON 上被调起。
    /// - tombstone 在同事务末落（[`EVENT_USER_PURGED`]），payload 十一键
    ///   counts 与返回值同源。
    /// - 缓存/游标族随 owner 清（终审小修 I-1/M-1，**两档均清**、行数不
    ///   计入 counts——tombstone 十一键保持 spec 冻结形态）：gen_cache 的
    ///   `l0:o=<u>:` 前缀族（L0 摘要 = LLM 派生个人内容）+ dream_state
    ///   per-owner 键（`enc:o:<u>` 精确 ∪ `:t:` 会话子键前缀 / `pf:o:<u>`
    ///   / `lk:o:<u>` / `ent:o:<u>` 精确）；非 per-owner 族与 pre-M18
    ///   遗留键不清（步内注释全列）。
    pub(crate) fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        let human_actor = format!("human:{username}");
        let purged = purged_actor(username);
        let personal = format!("personal:{username}");
        let cnt = |n: usize| -> anyhow::Result<u64> {
            u64::try_from(n).context("purge 行数计数溢出")
        };
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // ① memory_versions（FK 子行先行——NO ACTION 外键下先删 memories
        //    会被拒；version 行随记忆集整链清）
        let versions = tx
            .execute(
                &format!(
                    "DELETE FROM memory_versions WHERE memory_id IN (
                       SELECT id FROM memories WHERE {})",
                    Self::PERSONAL_PRED
                ),
                params![personal],
            )
            .context("purge: delete memory_versions")?;
        // ② 向量：mem_vec（vec0 虚拟表）逐 id 等值删——id 集同判主物化
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(&format!(
                "SELECT id FROM memories WHERE {}",
                Self::PERSONAL_PRED
            ))?;
            stmt.query_map(params![personal], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
                .context("purge: 定位 personal 记忆 id 集")?
        };
        let mut vectors = 0usize;
        for id in &ids {
            vectors += tx
                .execute("DELETE FROM mem_vec WHERE memory_id = ?1", params![id])
                .context("purge: delete vectors (mem_vec)")?;
        }
        // ③ 边：触达个人记忆集即删（delete_edges_touching 的集形式——
        //    src/dst 任一端命中；两集内互连边只删一次）
        let edges = tx
            .execute(
                &format!(
                    "DELETE FROM memory_edges WHERE src_id IN (
                       SELECT id FROM memories WHERE {})
                       OR dst_id IN (
                       SELECT id FROM memories WHERE {})",
                    Self::PERSONAL_PRED,
                    Self::PERSONAL_PRED
                ),
                params![personal],
            )
            .context("purge: delete touching edges")?;
        // ④ memories（判主直删——全 status 无过滤）
        let memories = tx
            .execute(
                &format!("DELETE FROM memories WHERE {}", Self::PERSONAL_PRED),
                params![personal],
            )
            .context("purge: delete memories")?;
        // ⑤ 图谱：别名→关系→实体（引用方先行：entity_aliases 对
        //    entities(id) 有 FK 无 CASCADE——不清别名会卡死 entities 的
        //    DELETE 使整个抹除事务失败，M89 快审 F1 根因修复）；判主同
        //    谓词（子树同删），共享 scope 不动（R-M56-5）
        let entity_aliases = tx
            .execute(
                &format!("DELETE FROM entity_aliases WHERE {}", Self::PERSONAL_PRED),
                params![personal],
            )
            .context("purge: delete entity_aliases")?;
        let entity_relations = tx
            .execute(
                &format!("DELETE FROM entity_relations WHERE {}", Self::PERSONAL_PRED),
                params![personal],
            )
            .context("purge: delete entity_relations")?;
        let entities = tx
            .execute(
                &format!("DELETE FROM entities WHERE {}", Self::PERSONAL_PRED),
                params![personal],
            )
            .context("purge: delete entities")?;
        // ⑥ Full 档增量：transcripts（owner 等值）+ handoffs（from/to
        //    双向归属全清）；Memories 档两表不动（R-M56-3）。
        //    R-M56-10：先置空幸存交接单对被抹除父单的引用（parent 是
        //    审计元数据，置空属悬空容忍家族——他人交接单不受 purge 牵连
        //    被 FK 卡死）；IN 子查询同事务取集（免动态占位上限）；置空
        //    不计入 handoffs 计数（只计 DELETE 行数）。
        let (transcripts, handoffs) = match scope {
            PurgeScope::Memories => (0usize, 0usize),
            PurgeScope::Full => {
                let t = tx
                    .execute(
                        "DELETE FROM transcripts WHERE owner = ?1",
                        params![username],
                    )
                    .context("purge: delete transcripts (full)")?;
                tx.execute(
                    "UPDATE handoffs SET parent_handoff_id = NULL
                     WHERE parent_handoff_id IN (
                       SELECT id FROM handoffs WHERE from_user = ?1 OR to_user = ?1)",
                    params![username],
                )
                .context("purge: clear dangling parent handoff refs (R-M56-10)")?;
                let h = tx
                    .execute(
                        "DELETE FROM handoffs WHERE from_user = ?1 OR to_user = ?1",
                        params![username],
                    )
                    .context("purge: delete handoffs (full)")?;
                (t, h)
            }
        };
        // ⑦ events 匿名化（两档恒做，幂等——单语句 CASE 形态见方法注）
        let kinds = PURGE_PAYLOAD_KINDS.join("', '");
        let events_anonymized = tx
            .execute(
                &format!(
                    "UPDATE events SET
                       actor = CASE WHEN actor = ?1 THEN ?2 ELSE actor END,
                       payload = CASE WHEN kind IN ('{kinds}')
                                          AND json_valid(payload)
                                          AND json_type(payload) = 'object'
                                          AND json_extract(payload, '$.username') = ?3
                                     THEN json_set(payload, '$.username', ?2)
                                     ELSE payload END
                     WHERE actor = ?1
                        OR (kind IN ('{kinds}')
                            AND json_valid(payload)
                            AND json_type(payload) = 'object'
                            AND json_extract(payload, '$.username') = ?3)"
                ),
                params![human_actor, purged, username],
            )
            .context("purge: anonymize events")?;
        // ⑧ 幸存版本链匿名化：actor=human:<u> 且所属记忆在场（共享
        //    scope 未删）——同款 purged 形态；已删版本①步清空、不重复计
        let surviving_versions_anonymized = tx
            .execute(
                "UPDATE memory_versions SET actor = ?2
                 WHERE actor = ?1
                   AND EXISTS (SELECT 1 FROM memories
                               WHERE memories.id = memory_versions.memory_id)",
                params![human_actor, purged],
            )
            .context("purge: anonymize surviving versions")?;
        // ⑨ gen_cache L0 摘要缓存（终审小修 I-1/M-1，两档均清——载荷是
        //    LLM 摘要派生个人内容，缓存未命中下次重算）：`l0:o=<u>:` 前
        //    缀族整清；substr 等值前缀谓词（PERSONAL_PRED 同形，不走
        //    LIKE——owner 含 %/_ 亦按字面，`l0:o=u1:` 不误收 `l0:o=u11:`）；
        //    行数不计入 PurgeCounts（缓存族，tombstone 十一键保持 spec
        //    冻结形态）
        tx.execute(
            "DELETE FROM gen_cache
             WHERE substr(cache_key, 1, length(?1)) = ?1
               AND substr(cache_key, length(?1) + 1, 1) = ':'",
            params![format!("l0:o={username}")],
        )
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
        tx.execute(
            "DELETE FROM dream_state
             WHERE key = ?1
                OR (substr(key, 1, length(?1)) = ?1
                    AND substr(key, length(?1) + 1, 1) = ':')
                OR key = ?2 OR key = ?3 OR key = ?4",
            params![
                format!("enc:o:{username}"),
                format!("pf:o:{username}"),
                format!("lk:o:{username}"),
                format!("ent:o:{username}")
            ],
        )
        .context("purge: delete dream_state owner keys")?;
        // ⑪ tombstone：同事务末落（提交即自证「抹除发生过」）
        let counts = PurgeCounts {
            memories: cnt(memories)?,
            versions: cnt(versions)?,
            vectors: cnt(vectors)?,
            edges: cnt(edges)?,
            entities: cnt(entities)?,
            entity_relations: cnt(entity_relations)?,
            entity_aliases: cnt(entity_aliases)?,
            transcripts: cnt(transcripts)?,
            handoffs: cnt(handoffs)?,
            events_anonymized: cnt(events_anonymized)?,
            surviving_versions_anonymized: cnt(surviving_versions_anonymized)?,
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
        tx.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                monotonic_event_ulid(),
                EVENT_USER_PURGED,
                operator,
                tombstone.to_string(),
                now_rfc3339()
            ],
        )
        .context("purge: insert tombstone")?;
        tx.commit().context("commit purge user data")?;
        Ok(counts)
    }

    /// 随机抽取 `n` 条 active 的 episodic 记忆（`ORDER BY RANDOM() LIMIT n`）。
    /// M2-5 纠错级（dream audit）的抽查入口：无水位语义，每轮独立抽样
    /// （同一条可被连续多轮命中；置 conflict 后自然退出抽样池）。
    pub(crate) fn random_active_episodic(&self, n: u32) -> anyhow::Result<Vec<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type = ?1 AND status = ?2
             ORDER BY RANDOM() LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![
                MemoryType::Episodic.as_str(),
                MemoryStatus::Active.as_str(),
                n
            ],
            row_to_memory,
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 最近修改的 `limit` 条 active episodic 记忆（`ORDER BY modified_at
    /// DESC, id ASC`，与 list_memories 同确定性排序）。M5-T2 升级级
    /// （dream upgrade）的扫描窗口：无水位、每轮取最近窗口。
    pub(crate) fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type = ?1 AND status = ?2
             ORDER BY modified_at DESC, id ASC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(
            params![
                MemoryType::Episodic.as_str(),
                MemoryStatus::Active.as_str(),
                limit
            ],
            row_to_memory,
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 衰减级（dream decay，M7）扫描窗口（M8-T3 起带 ULID 游标，R-M8-4）：
    /// 三衰减型 + active + 距上次访问超龄（NULL last_accessed 回落
    /// created_at——COALESCE 同语义）+ id > after（None 从头扫）。cutoff
    /// 与库内时间戳同形（RFC3339 定长纳秒串），字典序 = 时间序。
    /// user/feedback 在 SQL 层即排除（铁则：永不衰减）。排序 id ASC
    /// （ULID 字典序 = 时间序——游标分页键，跨轮分页稳定）。
    pub(crate) fn stale_memories(
        &self,
        older_than_days: u64,
        after: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let cutoff = (chrono::Utc::now() - chrono::TimeDelta::days(older_than_days as i64))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE type IN ('episodic', 'semantic', 'procedural')
               AND status = 'active'
               AND ((last_accessed_at IS NOT NULL AND last_accessed_at < ?1)
                    OR (last_accessed_at IS NULL AND created_at < ?1))
               AND (?2 IS NULL OR id > ?2)
             ORDER BY id ASC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![cutoff, after, limit], row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// confidence 直写（R-M7-1）：不落版本链快照、不刷 modified_at——
    /// 衰减级专用，值域 [0.0, 1.0]，未知 id → NotFound。
    pub(crate) fn adjust_confidence(&self, id: &str, new_v: f64) -> anyhow::Result<Memory> {
        anyhow::ensure!(
            (0.0..=1.0).contains(&new_v),
            "confidence must be within [0.0, 1.0], got {new_v}"
        );
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE memories SET confidence = ?1 WHERE id = ?2",
            params![new_v, id],
        )?;
        if n == 0 {
            return Err(CoreError::NotFound(format!("memory {id}")).into());
        }
        conn.query_row(
            &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
            params![id],
            row_to_memory,
        )
        .map_err(Into::into)
    }

    // ---- M96（spec 2026-12-01）：prospective memory 四原语（与 PG 逐语义
    //      等价，dual_tests 参数化锁定）----

    /// （M96 T2，spec §四）到期候选批：挂账未触发（trigger_at 非空且
    /// fired_at 空）× active（治理门：pending 行待审不触发）× 到点
    /// （`trigger_at <= now`——now 经 [`crate::backend::parse_due_now`]
    /// 归一 Z 纳秒定长串，TEXT 字典序即时间序；写入面归一已由 T4 收口
    /// 〔R-M96-T1a〕——[`crate::Lingtai::add`] 单点 + serve PATCH/upsert
    /// 编辑面两口，库内串恒为归一定长形态，同秒边界偏斜面仅余绕过门面
    /// 的残态）。`ORDER BY
    /// trigger_at, id`（最老先触发）取前 `batch` 条；谓词走 v25 部分索引
    /// `idx_memories_due`。
    pub(crate) fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        let now =
            crate::backend::parse_due_now(now)?.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE trigger_at IS NOT NULL AND fired_at IS NULL AND status = 'active'
               AND trigger_at <= ?1
             ORDER BY trigger_at ASC, id ASC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![now, batch], row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// （M96 T2，spec §四/§五）fire 单事务：逐 id 条件置 `fired_at = now`
    /// （挂账未触发才命中——一次性去重键；未知 id/已触发/无 trigger 静默
    /// 跳过不计）+ 同事务 INSERT events（`memory.due`，actor =
    /// `"prospective"`，payload `{memory_id, body, trigger_at, scope}`——
    /// webhook/listen 消费面要 body 呈现）。返回 fire 的行数。
    /// **不进版本链**（裁定与 [`SqliteStore::set_status`] 关键差异：
    /// fire 不改内容字段不改 status——trigger 生命周期不是内容状态机，
    /// 版本链只锁内容/状态变更；快照面触发位不随 rollback 还原，与 TTL
    /// 位随回滚归永续同口径）；不刷 modified_at（fire 不是编辑）。事件
    /// `at` 取真实落档时刻（append_event 同口径，非调用方业务 now——
    /// 回补扫描场景业务 now 在过去，落档时刻保事件流时序真实）。
    ///
    /// **R-M64-8 窗口天然免疫（R-M96-T2b 核实记档）**：ULID 生成、
    /// events INSERT、事务 commit 全在 `inner.conn` 单连接 Mutex 的
    /// 同一临界域内（[`SqliteStore::append_event`] 同锁）——单连接即
    /// 单事务流，无「大 id 已提交、小 id 在飞」的并发提交窗口，无需
    /// PG 侧 [`crate::pg::PgStore`] 那样的显式事件写序锁。
    pub(crate) fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now =
            crate::backend::parse_due_now(now)?.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut fired = 0usize;
        for id in ids {
            // 条件 UPDATE + RETURNING 一步产出 payload 字段（行不存在 /
            // 已触发 / 无 trigger → 零行 → 静默跳过）
            let row = tx
                .prepare(
                    "UPDATE memories SET fired_at = ?2
                     WHERE id = ?1 AND trigger_at IS NOT NULL AND fired_at IS NULL
                     RETURNING body, trigger_at, scope",
                )?
                .query_row(params![id, now], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .optional()?;
            let Some((body, trigger_at, scope)) = row else {
                continue;
            };
            // payload 的 trigger_at 归一（与 PG 读面 ts_str 归一同形——
            // 双后端 payload 字符串等价；未归一存量解析失败保原样，
            // payload 是呈现面不炸）
            let trigger_at = trigger_at.map(|t| {
                crate::backend::parse_due_now(&t)
                    .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true))
                    .unwrap_or(t)
            });
            tx.execute(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    monotonic_event_ulid(),
                    crate::backend::MEMORY_DUE_EVENT_KIND,
                    crate::backend::PROSPECTIVE_ACTOR,
                    serde_json::json!({
                        "memory_id": id,
                        "body": body,
                        "trigger_at": trigger_at,
                        "scope": scope,
                    })
                    .to_string(),
                    now_rfc3339()
                ],
            )?;
            fired += 1;
        }
        tx.commit()?;
        u64::try_from(fired).context("fire 行数计数溢出")
    }

    /// （M96 T2，spec §六）ack 消费确认：`trigger_at`/`fired_at` 双置
    /// NULL（行保留——普通记忆化，可检索，不再提醒）、刷新 modified_at，
    /// 同事务 INSERT events（`memory.ack`，payload `{memory_id}`——
    /// due→ack 成对可查；**actor = 入参**——R-M96-T4b 消费确认记调用者
    /// 身份，fire 的 actor 恒 `PROSPECTIVE_ACTOR` 系统常量分流）。幂等：
    /// 无 trigger 行 no-op 返回 0（重复 ack/迟到 ack 都安全）。同 fire
    /// 不进版本链（见 [`SqliteStore::fire_due_triggers`] 裁定注记）。
    pub(crate) fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let n = tx.execute(
            "UPDATE memories SET trigger_at = NULL, fired_at = NULL, modified_at = ?2
             WHERE id = ?1 AND trigger_at IS NOT NULL",
            params![id, now_rfc3339()],
        )?;
        if n > 0 {
            tx.execute(
                "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    monotonic_event_ulid(),
                    crate::backend::MEMORY_ACK_EVENT_KIND,
                    actor,
                    serde_json::json!({ "memory_id": id }).to_string(),
                    now_rfc3339()
                ],
            )?;
        }
        tx.commit()?;
        u64::try_from(n).context("ack 行数计数溢出")
    }

    /// （M96 T2，spec §七）stats 两键单语句：pending（挂账未触发，无
    /// 状态门——pending 行也计数，「配了没反应」排障面）+ fired_24h
    /// （24h 窗口内已触发未 ack——`trigger_at IS NOT NULL` 天然排除
    /// acked 行）。cutoff 由 now 归一减 24h（Z 纳秒定长，字典序直比）。
    pub(crate) fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        let now = crate::backend::parse_due_now(now)?;
        let cutoff =
            (now - chrono::Duration::hours(24)).to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let conn = self.inner.conn.lock().unwrap();
        let (pending, fired): (i64, i64) = conn.query_row(
            "SELECT
               (SELECT COUNT(*) FROM memories WHERE trigger_at IS NOT NULL AND fired_at IS NULL),
               (SELECT COUNT(*) FROM memories WHERE fired_at IS NOT NULL AND fired_at > ?1
                  AND trigger_at IS NOT NULL)",
            params![cutoff],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((
            u64::try_from(pending).context("pending 计数溢出")?,
            u64::try_from(fired).context("fired_24h 计数溢出")?,
        ))
    }

    /// （M96 T7，spec §六）到期目录批（消费面——trait 契约见
    /// [`StoreBackend::list_fired_triggers`]）：已触发未 ack × 窗口内，
    /// `ORDER BY fired_at ASC, id ASC`（最老先呈现）。scope 段语法
    /// （M11 尾星前缀——精确段 `scope = ?` / 前缀段 `substr(scope, 1, ?n)
    /// = ?p` 字符窗等值，与 [`SqliteStore::list_memories_ranged`] 同口径；
    /// 纯星经 [`crate::backend::ScopeSel::parse`] 拒绝）。窗口下界由
    /// [`crate::backend::parse_due_now`] 归一 now 减 window_secs（饱和钳
    /// [`crate::backend::MAX_DUE_WINDOW_SECS`]——退化输入不 panic）；TEXT
    /// 字典序 = 时间序（写入面归一已由 R-M96-T1a 收口）。
    pub(crate) fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let now = crate::backend::parse_due_now(now)?;
        // 饱和钳（T7 fix1 F-2）：chrono Duration::seconds 在 >9.22e15
        // panic、PG TIMESTAMPTZ 下界 4713 BC 更紧（>~2.1e11 encode Err）
        // ——钳 1e11（共用常量单源）
        let window = i64::try_from(window_secs).unwrap_or(crate::backend::MAX_DUE_WINDOW_SECS);
        let window = window.min(crate::backend::MAX_DUE_WINDOW_SECS);
        let cutoff = (now - chrono::Duration::seconds(window))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let sel = match scope {
            Some(s) => Some(crate::backend::ScopeSel::parse(s)?),
            None => None,
        };
        let conn = self.inner.conn.lock().unwrap();
        let mut sql = format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE fired_at IS NOT NULL AND trigger_at IS NOT NULL AND fired_at > ?1"
        );
        // 绑定引用须活在 query 之前——前缀窗宽提前声明（延迟初始化：
        // 仅前缀臂赋值并借用，不随 match 臂结束）
        let mut binds: Vec<&dyn rusqlite::ToSql> = vec![&cutoff];
        let prefix_window: i64;
        match &sel {
            Some(crate::backend::ScopeSel::Exact(e)) => {
                sql.push_str(" AND scope = ?2");
                binds.push(e);
            }
            Some(crate::backend::ScopeSel::Prefix(pfx)) => {
                sql.push_str(" AND substr(scope, 1, ?2) = ?3");
                prefix_window = crate::backend::ScopeSel::prefix_window_chars(pfx);
                binds.push(&prefix_window);
                binds.push(pfx);
            }
            None => {}
        }
        let limit = i64::from(limit);
        sql.push_str(&format!(
            " ORDER BY fired_at ASC, id ASC LIMIT ?{}",
            binds.len() + 1
        ));
        binds.push(&limit);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(binds.as_slice(), row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 读取 dream 水位/状态键（v3 `dream_state` 表）。
    pub(crate) fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT value FROM dream_state WHERE key = ?1",
            params![key],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// 写 dream 水位/状态键（UPSERT：同 key 覆盖）。
    pub(crate) fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO dream_state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---- M13-TB：L0 输入窗口 + gen_cache DAO（v7 表；与 PG 实现等价） ----

    /// L0 会话摘要输入窗口（M18 Task 4 起按 owner 过滤，R-M18-10）：该
    /// owner 的会话按 `(machine, session_id)` 去重（组内取 `at` 最大行
    /// ——SQLite 聚合查询裸列保证：MAX() 在场时裸列取自命中 MAX 的那一行；
    /// WHERE owner 先行过滤，他人行不占窗口名额）、`at` 降序（同分 id
    /// 降序）取前 `limit` 条。
    pub(crate) fn recent_session_transcripts(
        &self,
        owner: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, machine, project, session_id, agent, content, MAX(at) AS at, owner, \
             purged_at, untrusted
             FROM transcripts
             WHERE owner = ?1 AND purged_at IS NULL
             GROUP BY owner, machine, session_id
             ORDER BY at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![owner, limit], row_to_transcript)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// （M53，spec §13）transcripts 列表/检索（trait 文档同语义）：
    /// 动态 WHERE 拼接（在场谓词才进场，`list_handoffs` 同形态——占位
    /// 与绑定序严格同构）；摘要投影 SQL 侧完成（`substr(content, 1, 200)`
    /// / `length(content)` 按字符）。时间界 TEXT 列字典序（`at` 恒库内
    /// 归一形态，字典序 = 时间序，`list_memories_ranged` 同口径）。
    /// LIKE 对 ASCII 大小写不敏感（缺省 `case_sensitive_like` 关）。
    pub(crate) fn list_transcripts(
        &self,
        f: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut sql = String::from(
            "SELECT id, owner, machine, project, session_id, agent, at, \
             substr(content, 1, 200), length(content), purged_at, untrusted \
             FROM transcripts WHERE 1=1",
        );
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        fn eq(
            sql: &mut String,
            args: &mut Vec<Box<dyn rusqlite::ToSql>>,
            col: &str,
            v: &Option<String>,
        ) {
            if let Some(v) = v {
                sql.push_str(" AND ");
                sql.push_str(col);
                sql.push_str(" = ?");
                args.push(Box::new(v.clone()));
            }
        }
        eq(&mut sql, &mut args, "owner", &f.owner);
        eq(&mut sql, &mut args, "machine", &f.machine);
        eq(&mut sql, &mut args, "session_id", &f.session_id);
        eq(&mut sql, &mut args, "project", &f.project);
        // M83（R-M83-7）：tombstone 行默认缺席（列表是会话浏览面，purged
        // 行无信息量）；`include_purged` 显式开启才可见（治理巡检面）。
        if !f.include_purged {
            sql.push_str(" AND purged_at IS NULL");
        }
        // 空串 query 视同缺省（不参与过滤）
        if let Some(q) = f.query.as_deref().filter(|q| !q.is_empty()) {
            sql.push_str(" AND content LIKE ? ESCAPE '\\'");
            args.push(Box::new(format!("%{}%", escape_like(q))));
        }
        if let Some(r) = &f.range {
            if let Some(s) = &r.since {
                sql.push_str(" AND at >= ?");
                args.push(Box::new(s.clone()));
            }
            if let Some(u) = &r.until {
                sql.push_str(" AND at <= ?");
                args.push(Box::new(u.clone()));
            }
        }
        sql.push_str(" ORDER BY at DESC, id ASC LIMIT ? OFFSET ?");
        args.push(Box::new(limit));
        args.push(Box::new(offset));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(args.iter().map(|b| b.as_ref())),
            |r| {
                Ok(TranscriptSummary {
                    id: r.get(0)?,
                    owner: r.get(1)?,
                    machine: r.get(2)?,
                    project: r.get(3)?,
                    session_id: r.get(4)?,
                    agent: r.get(5)?,
                    at: r.get(6)?,
                    excerpt: r.get(7)?,
                    content_len: r.get(8)?,
                    purged_at: r.get(9)?,
                    // M86（A6）：INTEGER 0/1 → bool（列 NOT NULL DEFAULT 0）
                    untrusted: r.get::<_, i64>(10)? != 0,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 读 `gen_cache` 行（缺行 None）。
    pub(crate) fn get_gen_cache(&self, cache_key: &str) -> anyhow::Result<Option<GenCacheRow>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT payload, fingerprint, updated_at FROM gen_cache WHERE cache_key = ?1",
            params![cache_key],
            |r| {
                Ok(GenCacheRow {
                    payload: r.get(0)?,
                    fingerprint: r.get(1)?,
                    updated_at: r.get(2)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    /// `gen_cache` 行 UPSERT（同 key 整行覆盖；`updated_at` 写当前
    /// RFC3339 定长纳秒串，与 PG 实现同形）。
    pub(crate) fn set_gen_cache(
        &self,
        cache_key: &str,
        payload: &str,
        fingerprint: &str,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO gen_cache (cache_key, payload, fingerprint, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(cache_key) DO UPDATE SET
               payload = excluded.payload,
               fingerprint = excluded.fingerprint,
               updated_at = excluded.updated_at",
            params![cache_key, payload, fingerprint, now_rfc3339()],
        )?;
        Ok(())
    }

    // ---- M9-T2：scope_acl DAO（v6 表；与 PG 实现等价，双后端参数化测试） ----

    /// 全部 ACL 行，按 `(scope, user)` 升序（确定性，与 PG 同形）。
    pub(crate) fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT scope, \"user\", role FROM scope_acl ORDER BY scope ASC, \"user\" ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let role: String = r.get(2)?;
            Ok(AclRow {
                scope: r.get(0)?,
                user: r.get(1)?,
                role: Role::from_str(&role).map_err(|e| from_sql_conv(2, e))?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// ACL 行 UPSERT：同 `(scope, user)` 覆盖 role；入参校验
    /// （空 scope/user、`Role::None` → Invalid）先行。
    pub(crate) fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        ensure_acl_input(scope, user, role).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO scope_acl (scope, \"user\", role) VALUES (?1, ?2, ?3)
             ON CONFLICT(scope, \"user\") DO UPDATE SET role = excluded.role",
            params![scope, user, role.as_str()],
        )?;
        Ok(())
    }

    /// 删 ACL 行；行不存在 → Ok 空转（幂等）。
    pub(crate) fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM scope_acl WHERE scope = ?1 AND \"user\" = ?2",
            params![scope, user],
        )?;
        Ok(())
    }

    // ---- M44（spec Part C）：project_team DAO（v12 表；与 PG 实现等价，双后端参数化测试） ----

    /// 全部归属行，按 `project` 升序（确定性，与 PG 同形——BINARY 序）。
    pub(crate) fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT project, team, created_at, modified_at FROM project_team \
             ORDER BY project ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ProjectTeamRow {
                project: r.get(0)?,
                team: r.get(1)?,
                created_at: r.get(2)?,
                modified_at: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 归属行 UPSERT：同 `project` 覆盖 `team`；`created_at` 首插定、
    /// `modified_at` 每写刷新（纳秒定宽 RFC3339 串，与 PG 同形——
    /// `set_gen_cache` 的 updated_at 同语义）。slug/scope 全形校验不在
    /// DAO（serve 写入面收口，users 先例）。
    pub(crate) fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO project_team (project, team, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(project) DO UPDATE SET
               team = excluded.team,
               modified_at = excluded.modified_at",
            params![project, team, now_rfc3339()],
        )?;
        Ok(())
    }

    /// 删归属行；行不存在 → Ok 空转（幂等）。
    pub(crate) fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM project_team WHERE project = ?1",
            params![project],
        )?;
        Ok(())
    }

    // ---- M48(spec §1):team_members + scope_meta DAO(v15 表;与 PG 实现等价) ----

    /// 全部成员行,team 升序(确定性,与 PG 同形——BINARY 序)。
    pub(crate) fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT team, \"user\", role, created_at, modified_at FROM team_members \
             ORDER BY team ASC, \"user\" ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let role: String = r.get(2)?;
            Ok(TeamMemberRow {
                team: r.get(0)?,
                user: r.get(1)?,
                role: Role::from_str(&role).map_err(|e| from_sql_conv(2, e))?,
                created_at: r.get(3)?,
                modified_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 成员行 UPSERT:created_at 首插定、modified_at 每写刷新。
    pub(crate) fn upsert_team_member(
        &self,
        team: &str,
        user: &str,
        role: Role,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO team_members (team, \"user\", role, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(team, \"user\") DO UPDATE SET
               role = excluded.role,
               modified_at = excluded.modified_at",
            params![team, user, role.as_str(), now_rfc3339()],
        )?;
        Ok(())
    }

    /// 删成员行;行不存在 → Ok 空转(幂等)。
    pub(crate) fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM team_members WHERE team = ?1 AND \"user\" = ?2",
            params![team, user],
        )?;
        Ok(())
    }

    /// 全部档位行,scope 升序。
    pub(crate) fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT scope, visibility, note, created_at, modified_at FROM scope_meta \
             ORDER BY scope ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let visibility: String = r.get(1)?;
            Ok(ScopeMetaRow {
                scope: r.get(0)?,
                visibility: Visibility::parse(&visibility).map_err(|e| from_sql_conv(1, e))?,
                note: r.get(2)?,
                created_at: r.get(3)?,
                modified_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 档位行 UPSERT（visibility + note 全行覆盖）。
    pub(crate) fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO scope_meta (scope, visibility, note, created_at, modified_at)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(scope) DO UPDATE SET
               visibility = excluded.visibility,
               note = excluded.note,
               modified_at = excluded.modified_at",
            params![scope, visibility.as_str(), note, now_rfc3339()],
        )?;
        Ok(())
    }

    /// 删档位行(= 回缺省 internal);行不存在 → Ok 空转(幂等)。
    pub(crate) fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute("DELETE FROM scope_meta WHERE scope = ?1", params![scope])?;
        Ok(())
    }

    // ---- M15：users DAO（v8 表；与 PG 实现等价，双后端参数化测试） ----
    // ---- M50（spec §2，v16）：token 面迁 user_tokens，多 token DAO ----

    /// users 行 → [`UserRecord`]（列序与各查询一致）。
    fn row_to_user(r: &rusqlite::Row) -> rusqlite::Result<UserRecord> {
        Ok(UserRecord {
            username: r.get(0)?,
            is_admin: r.get(1)?,
            display_name: r.get(2)?,
            email: r.get(3)?,
            created_at: r.get(4)?,
            disabled_at: r.get(5)?,
        })
    }

    /// user_tokens 行 → [`TokenRecord`]（列序与 [`SqliteStore::list_tokens`]
    /// 一致；不含 token_hash——凭证机密面不出 DAO）。
    fn row_to_token(r: &rusqlite::Row) -> rusqlite::Result<TokenRecord> {
        Ok(TokenRecord {
            id: r.get(0)?,
            label: r.get(1)?,
            created_at: r.get(2)?,
            expires_at: r.get(3)?,
        })
    }

    /// token_hash 等值查（认证路径，v16 起改 JOIN）：`user_tokens` 等值命中
    /// 后 JOIN `users` 取身份，`disabled_at IS NULL` 过滤——禁用即该用户
    /// **全部** token 齐失效（多 token 下语义自然升级）；M54（v17）起另加
    /// `(t.expires_at IS NULL OR t.expires_at > ?2)` 过滤——过期即与未知
    /// token 同语义（None → REST 401，不新增变体）。「now」由 Rust 侧
    /// 现算 RFC3339 UTC 串**绑定传参**（不落 DB 时钟——双后端无时区/精度
    /// 漂移面）；与 created_at 同格式同精度（固定 9 位纳秒定长），同格式
    /// RFC3339 UTC 串的差异只落在数字位，**字典序即时间序**——SQL 字符串
    /// 比较即时间比较（`>` 严格：到期瞬间不再放行；SQLite BINARY 序 =
    /// 字节序）。未命中（含禁用/过期行）→ None。
    pub(crate) fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT u.username, u.is_admin, u.display_name, u.email, u.created_at, u.disabled_at
               FROM user_tokens t JOIN users u ON u.username = t.username
              WHERE t.token_hash = ?1 AND u.disabled_at IS NULL
                AND (t.expires_at IS NULL OR t.expires_at > ?2)",
        )?;
        let mut rows = stmt.query_map(params![token_hash, now_rfc3339()], Self::row_to_user)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    /// 单个用户精确读（管理面前置查询）。
    pub(crate) fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users WHERE username = ?1",
        )?;
        let mut rows = stmt.query_map(params![username], Self::row_to_user)?;
        match rows.next() {
            Some(r) => Ok(Some(r?)),
            None => Ok(None),
        }
    }

    /// 全部用户，username 升序（BINARY 序，与 PG COLLATE "C" 对齐）。
    pub(crate) fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT username, is_admin, display_name, email, created_at, disabled_at FROM users ORDER BY username ASC",
        )?;
        let rows = stmt.query_map([], Self::row_to_user)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 用户档案更新（v24）：逐字段独立（None = 不改；Some("") = 清空）；
    /// 返回是否有行（行不存在 Ok(false)，set_user_admin 同款）。
    pub(crate) fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "UPDATE users SET
               display_name = COALESCE(?2, display_name),
               email = COALESCE(?3, email)
             WHERE username = ?1",
            params![username, display_name, email],
        )?;
        Ok(n > 0)
    }

    /// 建用户 + 首枚令牌（v16 起 token 面在 user_tokens；username 主键 /
    /// token_hash 唯一索引兜底——重复由调用方前置 get_user 判 409，库级
    /// 约束为并发兜底）。单事务两步（令牌 INSERT 撞 UNIQUE 时 users 行
    /// 一并回滚——与 PG 同语义）；首枚 label="created"（区分迁移
    /// "migrated" 与 reset 行）。M54（spec §1 勘误）：`expires_at`
    /// Some = 首枚带 TTL（JIT 登录尊重 TTL——镜像 issue_token 形态），
    /// None = 永久（缺省零漂移）。
    pub(crate) fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute_batch("BEGIN")?;
        let inner = || -> anyhow::Result<()> {
            conn.execute(
                "INSERT INTO users (username, is_admin, created_at, disabled_at)
                 VALUES (?1, ?2, ?3, NULL)",
                params![username, is_admin, now_rfc3339()],
            )
            .context("insert user")?;
            conn.execute(
                "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
                 VALUES (?1, ?2, 'created', ?3, ?4)",
                params![username, token_hash, now_rfc3339(), expires_at],
            )
            .context("insert first user token")?;
            Ok(())
        };
        match inner() {
            Ok(()) => conn.execute_batch("COMMIT").context("commit create user"),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// 签发一枚令牌（M50；M54 增可选 TTL）：hash 入 user_tokens（明文
    /// 永不落库）；`expires_at` = RFC3339 UTC 到期串（None = 永久——
    /// 缺省零漂移，R-M54-2 按次登录可选；到期串由调用方用与本 DAO 同源
    /// 的 RFC3339 工具现算，钳制与换算归 REST/CLI 层）；用户不存在 →
    /// NotFound（同锁先判，无竞态窗）。返回新行 id。
    pub(crate) fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM users WHERE username = ?1",
            params![username],
            |r| r.get(0),
        )?;
        ensure_user_exists(n as usize, username)?;
        conn.execute(
            "INSERT INTO user_tokens (username, token_hash, label, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![username, token_hash, label, now_rfc3339(), expires_at],
        )
        .context("insert user token")?;
        Ok(conn.last_insert_rowid())
    }

    /// 用户令牌列表：id 升序（= 签发序，两后端同形）；`expires_at` 如实
    /// （Some = RFC3339 到期串 / None = 永久）；用户不存在 → 空集
    /// （404 归调用方前置 get_user）。
    pub(crate) fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, label, created_at, expires_at FROM user_tokens
              WHERE username = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![username], Self::row_to_token)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 吊销一枚令牌：username 定域（不可跨用户吊销）；返回删除行数
    /// （幂等：行不存在 → 0）。
    pub(crate) fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(
                "DELETE FROM user_tokens WHERE username = ?1 AND id = ?2",
                params![username, id],
            )
            .context("revoke user token")?;
        u64::try_from(n).context("token revoke count overflow")
    }

    /// 吊销用户全部令牌：返回删除行数（无令牌 → 0）。
    pub(crate) fn revoke_all_tokens(&self, username: &str) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(
                "DELETE FROM user_tokens WHERE username = ?1",
                params![username],
            )
            .context("revoke all user tokens")?;
        u64::try_from(n).context("tokens revoke count overflow")
    }

    /// 重置 token（M50，R-M50-I2 替代 v15 单列 set_user_token_hash）：吊销
    /// 全部旧令牌 + 同锁签发一枚 label="reset" 新令牌（「重置 = 核弹」
    /// 心智在多 token 下保持）；单事务（新令牌 INSERT 撞 UNIQUE 时旧令牌
    /// 不丢——与 PG 同语义，防半态锁死）；用户不存在 → NotFound。
    pub(crate) fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM users WHERE username = ?1",
            params![username],
            |r| r.get(0),
        )?;
        ensure_user_exists(n as usize, username)?;
        conn.execute_batch("BEGIN")?;
        let inner = || -> anyhow::Result<()> {
            conn.execute(
                "DELETE FROM user_tokens WHERE username = ?1",
                params![username],
            )
            .context("revoke all user tokens (reset)")?;
            conn.execute(
                "INSERT INTO user_tokens (username, token_hash, label, created_at)
                 VALUES (?1, ?2, 'reset', ?3)",
                params![username, token_hash, now_rfc3339()],
            )
            .context("insert reset user token")?;
            Ok(())
        };
        match inner() {
            Ok(()) => conn
                .execute_batch("COMMIT")
                .context("commit reset user token"),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// 升降超管位（M50）：单语句条件 UPDATE——降级需存在**其他**超管行
    /// （最后超管锁死，R-M15-4 同族；判定与写入同语句，rows_affected 判
    /// 定）；返回是否生效（false = 锁死拒绝或行不存在——调用方以前置
    /// get_user 区分 404 与 409）；升级恒放行。
    pub(crate) fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE users SET is_admin = ?2 WHERE username = ?1
                 AND (?2 OR (SELECT COUNT(*) FROM users WHERE is_admin AND username <> ?1) > 0)",
                params![username, is_admin],
            )
            .context("set user admin guarded by last-admin lock")?;
        Ok(n > 0)
    }

    /// 软禁用（true 落当前时间戳）/ 启用（false 置 NULL——Option 绑定，
    /// None 即 SQL NULL）；用户不存在 → NotFound。禁用即该用户全部 token
    /// 齐失效（认证 JOIN 过滤，v16 语义自然升级）。最后超管锁死保护在
    /// serve 层前置判定（R-M15-4）。
    pub(crate) fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        let ts = disabled.then(now_rfc3339);
        let n = self.update_users_row(
            "UPDATE users SET disabled_at = ?2 WHERE username = ?1",
            username,
            ts,
        )?;
        ensure_user_exists(n, username)
    }

    /// 物理删用户行 + 级联清理 user_tokens / scope_acl 同名行（同锁原子；
    /// 令牌行先行——FK 顺序保证）；返回 users 行删除数（0 = 不存在 →
    /// 调用方转 NotFound）。
    pub(crate) fn delete_user_cascade(&self, username: &str) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM user_tokens WHERE username = ?1",
            params![username],
        )
        .context("cascade delete user_tokens rows for user")?;
        conn.execute(
            "DELETE FROM scope_acl WHERE \"user\" = ?1",
            params![username],
        )
        .context("cascade delete scope_acl rows for user")?;
        let n = conn
            .execute("DELETE FROM users WHERE username = ?1", params![username])
            .context("delete user")?;
        u64::try_from(n).context("users delete count overflow")
    }

    /// `is_admin` 行数（最后超管锁死保护判定；bootstrap default 是配置身份
    /// 不入 users 表，不占此名额）。
    pub(crate) fn count_admin_users(&self) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE is_admin", [], |r| {
            r.get(0)
        })?;
        u64::try_from(n).context("admin count overflow")
    }

    /// 锁死保护单语句化（R-M15-4 审查裁定）：条件 UPDATE（判定与写入同
    /// 语句，rows_affected 判定；并发语义见 trait 文档）。
    pub(crate) fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(
                "UPDATE users SET disabled_at = ?2 WHERE username = ?1
                 AND (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1)",
                params![username, now_rfc3339()],
            )
            .context("disable user guarded by last-admin lock")?;
        Ok(n > 0)
    }

    /// 锁死保护版级联删除（R-M15-4；v16 起形态调整）：guard 谓词与
    /// disable 版同式**先判**（单连接互斥下无并发窗），通过后同锁子行
    /// 清理（user_tokens / scope_acl——FK 要求子行先行，先删 users 行
    /// 会被外键拒绝）+ users 删；行已消失 / 锁死拒绝 → false。
    pub(crate) fn delete_user_cascade_guard_last_admin(
        &self,
        username: &str,
    ) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let ok: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE username = ?1
               AND (NOT is_admin OR (SELECT COUNT(*) FROM users WHERE is_admin) > 1))",
            params![username],
            |r| r.get(0),
        )?;
        if !ok {
            return Ok(false);
        }
        conn.execute(
            "DELETE FROM user_tokens WHERE username = ?1",
            params![username],
        )
        .context("cascade delete user_tokens rows for user")?;
        conn.execute(
            "DELETE FROM scope_acl WHERE \"user\" = ?1",
            params![username],
        )
        .context("cascade delete scope_acl rows for user")?;
        let n = conn
            .execute("DELETE FROM users WHERE username = ?1", params![username])
            .context("delete user guarded by last-admin lock")?;
        Ok(n > 0)
    }

    /// users 行 UPDATE 的公共底座（返回受影响行数）。
    fn update_users_row<P: rusqlite::ToSql>(
        &self,
        sql: &str,
        username: &str,
        extra: P,
    ) -> anyhow::Result<usize> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute(sql, params![username, extra])
            .context("update users row")?;
        Ok(n)
    }

    // ---- M46：handoffs DAO（v13 表；与 PG 实现等价，双后端同形） ----

    /// handoffs 表查询列（顺序与 [`SqliteStore::row_to_handoff`] 对应）。
    const HANDOFF_COLS: &str = "id, from_user, from_machine, from_agent, to_user, \
         to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
         parent_handoff_id, status, created_at, accepted_at, closed_at";

    /// 行 → [`HandoffRecord`]：四个 JSON TEXT 列解析失败 → 数据损坏
    /// `CoreError::Invalid`（tags/sources 先例，[`from_sql_conv`] 包装）；
    /// status 坏值同 `Invalid`。
    fn row_to_handoff(r: &rusqlite::Row<'_>) -> rusqlite::Result<HandoffRecord> {
        let status_s: String = r.get(12)?;
        let status = HandoffStatus::parse(&status_s).ok_or_else(|| {
            from_sql_conv(
                12,
                CoreError::Invalid(format!("bad handoff status: {status_s}")),
            )
        })?;
        let parse_json =
            |idx: usize, col: &str, s: String| -> rusqlite::Result<serde_json::Value> {
                serde_json::from_str(&s).map_err(|e| {
                    from_sql_conv(idx, CoreError::Invalid(format!("bad {col} json: {e}")))
                })
            };
        let note_s: String = r.get(7)?;
        let docs_s: String = r.get(8)?;
        let snapshots_s: String = r.get(9)?;
        let refs_s: String = r.get(10)?;
        Ok(HandoffRecord {
            id: r.get(0)?,
            from_user: r.get(1)?,
            from_machine: r.get(2)?,
            from_agent: r.get(3)?,
            to_user: r.get(4)?,
            to_machine: r.get(5)?,
            to_agent: r.get(6)?,
            note: parse_json(7, "note", note_s)?,
            docs: parse_json(8, "docs", docs_s)?,
            memory_snapshots: parse_json(9, "memory_snapshots", snapshots_s)?,
            session_refs: parse_json(10, "session_refs", refs_s)?,
            parent_handoff_id: r.get(11)?,
            status,
            created_at: r.get(13)?,
            accepted_at: r.get(14)?,
            closed_at: r.get(15)?,
        })
    }

    /// 状态机转移合法性（M46）：`pending → accepted → done` 与
    /// `pending/accepted → cancelled`；其余（含同态重复、终态再动）
    /// 一律拒绝（建单面/redirect 的终态判定同源）。
    fn handoff_transition_legal(from: HandoffStatus, to: HandoffStatus) -> bool {
        matches!(
            (from, to),
            (HandoffStatus::Pending, HandoffStatus::Accepted)
                | (HandoffStatus::Accepted, HandoffStatus::Done)
                | (HandoffStatus::Pending, HandoffStatus::Cancelled)
                | (HandoffStatus::Accepted, HandoffStatus::Cancelled)
        )
    }

    /// 建交接单：服务端生成小写 ULID id 与 `created_at`（纳秒定宽
    /// RFC3339），初态 `pending`。写入校验 [`ensure_handoff_input`]；
    /// `parent_handoff_id` 有值时目标行必须在场（悬空 → `Invalid`——
    /// 同锁内先查后插，单连接 Mutex 串行无竞态窗口）。
    pub(crate) fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        ensure_handoff_input(h)?;
        let id = new_ulid();
        let now = now_rfc3339();
        let conn = self.inner.conn.lock().unwrap();
        if let Some(pid) = &h.parent_handoff_id {
            let present: Option<i64> = conn
                .query_row("SELECT 1 FROM handoffs WHERE id = ?1", params![pid], |r| {
                    r.get(0)
                })
                .optional()?;
            if present.is_none() {
                return Err(CoreError::Invalid(format!(
                    "handoff parent {pid} 不存在（parent 悬空拒绝）"
                ))
                .into());
            }
        }
        conn.execute(
            "INSERT INTO handoffs (id, from_user, from_machine, from_agent, to_user, \
                 to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
                 parent_handoff_id, status, created_at, accepted_at, closed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, 'pending', ?13, NULL, NULL)",
            params![
                id,
                h.from_user,
                h.from_machine,
                h.from_agent,
                h.to_user,
                h.to_machine,
                h.to_agent,
                serde_json::to_string(&h.note)?,
                serde_json::to_string(&h.docs)?,
                serde_json::to_string(&h.memory_snapshots)?,
                serde_json::to_string(&h.session_refs)?,
                h.parent_handoff_id,
                now,
            ],
        )?;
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

    /// 按 id 原样读（无副作用）；未命中 → None。
    pub(crate) fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            &format!("SELECT {} FROM handoffs WHERE id = ?1", Self::HANDOFF_COLS),
            params![id],
            Self::row_to_handoff,
        )
        .optional()
        .map_err(anyhow::Error::from)
    }

    /// 方向过滤片段：`in`（收件箱）/ `out`（发件箱）/ `all`（两向并集）；
    /// 其他值 → `CoreError::Invalid`（serve 面转 400）。
    fn handoff_direction_sql(direction: &str) -> anyhow::Result<&'static str> {
        match direction {
            "in" => Ok("to_user = ?1"),
            "out" => Ok("from_user = ?1"),
            "all" => Ok("(to_user = ?1 OR from_user = ?1)"),
            other => Err(CoreError::Invalid(format!(
                "list_handoffs direction {other:?} 非法（in | out | all）"
            ))
            .into()),
        }
    }

    /// 状态过滤片段：`?k` 编号占位从 `start` 起连续铺开（空切片 = 不过滤
    /// ——返回空片段）；占位与绑定序严格同构（[`rusqlite::params_from_iter`]）。
    fn handoff_status_sql(statuses: &[HandoffStatus], start: usize) -> String {
        if statuses.is_empty() {
            return String::new();
        }
        let placeholders = statuses
            .iter()
            .enumerate()
            .map(|(i, _)| format!("?{}", start + i))
            .collect::<Vec<_>>()
            .join(", ");
        format!(" AND status IN ({placeholders})")
    }

    /// 交接单列表（M46）：方向过滤（[`Self::handoff_direction_sql`]）+
    /// 状态过滤（[`Self::handoff_status_sql`]），确定性排序
    /// `created_at DESC, id ASC`（最新在前，`list_recent_events` 同先例）。
    pub(crate) fn list_handoffs(
        &self,
        user: &str,
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let dir_sql = Self::handoff_direction_sql(direction)?;
        let status_sql = Self::handoff_status_sql(statuses, 2);
        let sql = format!(
            "SELECT {} FROM handoffs WHERE {dir_sql}{status_sql} \
             ORDER BY created_at DESC, id ASC",
            Self::HANDOFF_COLS
        );
        let mut args = vec![user.to_string()];
        args.extend(statuses.iter().map(|s| s.as_str().to_string()));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), Self::row_to_handoff)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 全量列表（超管面）：无 user 过滤，状态过滤与排序同 [`Self::list_handoffs`]。
    pub(crate) fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let status_sql = Self::handoff_status_sql(statuses, 1);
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
            "SELECT {} FROM handoffs{where_sql} ORDER BY created_at DESC, id ASC",
            Self::HANDOFF_COLS
        );
        let args: Vec<String> = statuses.iter().map(|s| s.as_str().to_string()).collect();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), Self::row_to_handoff)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 状态机转移：先读现态（缺行 → `CoreError::NotFound`），非法转移 →
    /// `CoreError::Invalid`（serve 转 409）；再条件 UPDATE（`WHERE
    /// status = 转移前值`）原子判定并发侧写，accepted 封 accepted_at、
    /// done/cancelled 封 closed_at。`actor` 不落库（表无 actor 列，审计
    /// 面由 serve 的事件流决定）。
    pub(crate) fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        _actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let cur_s: String = tx
            .query_row(
                "SELECT status FROM handoffs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?;
        let cur = HandoffStatus::parse(&cur_s)
            .ok_or_else(|| CoreError::Invalid(format!("bad handoff status: {cur_s}")))?;
        if !Self::handoff_transition_legal(cur, to) {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态机拒绝：{} → {} 非法转移\
                 （pending→accepted→done；pending/accepted→cancelled）",
                cur.as_str(),
                to.as_str()
            ))
            .into());
        }
        let n = tx.execute(
            "UPDATE handoffs SET status = ?2,
               accepted_at = CASE WHEN ?2 = 'accepted' THEN ?3 ELSE accepted_at END,
               closed_at = CASE WHEN ?2 IN ('done', 'cancelled') THEN ?3 ELSE closed_at END
             WHERE id = ?1 AND status = ?4",
            params![id, to.as_str(), now, cur_s],
        )?;
        if n == 0 {
            // 存在性已由前置 SELECT 判定——0 行命中只可能是并发改写拦下
            return Err(
                CoreError::Invalid(format!("handoff {id} 状态已并发变化，转移未生效")).into(),
            );
        }
        let updated = tx.query_row(
            &format!("SELECT {} FROM handoffs WHERE id = ?1", Self::HANDOFF_COLS),
            params![id],
            Self::row_to_handoff,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// 重定向：`new_to_user` 过 username 形态白名单（非法 → `Invalid`）；
    /// 仅 pending/accepted 可改（终态 → `Invalid`，缺行 → `NotFound`）；
    /// 改写 to_user 并清空 to_machine/to_agent（原受赠人的机器/代理提示
    /// 对新受赠人不再成立）。R-M46-4-2：`expect_status` 期望态 CAS——
    /// 当前态 ≠ 期望态（并发 accept 翻态 / 并发改派）→ 条件 UPDATE
    /// `AND status = expect` 0 行命中 → `Invalid`（serve 转 409，客户端
    /// 重读重判）；终态判定先行（沿用"已终态不可 redirect"专项文案）。
    pub(crate) fn redirect_handoff(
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
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let cur_s: String = tx
            .query_row(
                "SELECT status FROM handoffs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| CoreError::NotFound(format!("handoff {id}")))?;
        if cur_s != "pending" && cur_s != "accepted" {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 已终态（{cur_s}），不可 redirect（仅 pending/accepted）"
            ))
            .into());
        }
        if cur_s != expect_status.as_str() {
            // CAS 预检：期望态与当前态不符 = 读值已陈旧（并发翻态）——
            // set_handoff_status 的并发语义同形（事务 + 连接锁下预检
            // 即终判；WHERE 守卫仍兜底防路径内漂移）
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化（期望 {}，实际 {cur_s}），redirect 未生效",
                expect_status.as_str()
            ))
            .into());
        }
        let n = tx.execute(
            "UPDATE handoffs SET to_user = ?2, to_machine = NULL, to_agent = NULL
             WHERE id = ?1 AND status = ?3",
            params![id, new_to_user, expect_status.as_str()],
        )?;
        if n == 0 {
            return Err(CoreError::Invalid(format!(
                "handoff {id} 状态已并发变化，redirect 未生效"
            ))
            .into());
        }
        let updated = tx.query_row(
            &format!("SELECT {} FROM handoffs WHERE id = ?1", Self::HANDOFF_COLS),
            params![id],
            Self::row_to_handoff,
        )?;
        tx.commit()?;
        Ok(updated)
    }

    /// 会话放行查询（Task 5 判权原语）：单条 EXISTS——活跃单
    /// （pending/accepted）to_user/from_user 与入参对位且
    /// session_refs 某项 `{machine, session_id}` 命中。脏行防御
    /// （R-M46-3-2，与 pg.rs 的 `jsonb_typeof` 谓词对称）：非对象元素
    /// 不参与命中——`je.type` 是 json_each 的元素类型列（免二次解析），
    /// CASE 作 json_extract 的**实参**求值序确定（WHERE 项序不保证；
    /// TEXT 标量元素的裸词值喂 json_extract 会 malformed JSON 报错，
    /// 实参级守卫使其恒 NULL 提取 → 不命中不报错）。整列非数组的脏行
    /// 由 json_each 自身逐值产出（标量/对象键值均非 'object' 元素），
    /// 同被守卫过滤。
    pub(crate) fn handoff_reachable(
        &self,
        to_user: &str,
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let hit: i64 = conn.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM handoffs h, json_each(h.session_refs) je
               WHERE h.status IN ('pending', 'accepted')
                 AND h.to_user = ?1 AND h.from_user = ?2
                 AND json_extract(CASE WHEN je.type = 'object' THEN je.value END,
                                  '$.machine') = ?3
                 AND json_extract(CASE WHEN je.type = 'object' THEN je.value END,
                                  '$.session_id') = ?4
             )",
            params![to_user, row_owner, machine, session_id],
            |r| r.get(0),
        )?;
        Ok(hit != 0)
    }

    // ---- M2-9→M3-3：向量缓存 DAO（v5 起落 sqlite-vec vec0 表 mem_vec） ----

    /// 向量行 UPSERT（同 memory_id 同维度整行覆盖）。dim 与 vec 长度不符
    /// 拒绝（防写坏行）；dim 与库内固定维度不符明确报错（R-M3-6，与 PG
    /// 同口径）。vec0 不支持 INSERT OR REPLACE / ON CONFLICT → UPDATE
    /// 命中 0 行再 INSERT（单连接 Mutex 串行，无竞态窗口）。BLOB = f32
    /// 小端字节序列（vec0 原生编码）。
    pub(crate) fn upsert_vector(
        &self,
        memory_id: &str,
        dim: usize,
        vec: &[f32],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            dim == vec.len(),
            "vector dim {dim} != vec len {} for memory {memory_id}",
            vec.len()
        );
        anyhow::ensure!(
            dim == self.inner.dims,
            "vector dim {dim} != store dims {} (R-M3-6: dims fixed at open) \
             for memory {memory_id}",
            self.inner.dims
        );
        let mut blob = Vec::with_capacity(dim * 4);
        for f in vec {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        let updated = conn
            .execute(
                "UPDATE mem_vec SET embedding = ?2 WHERE memory_id = ?1",
                params![memory_id, blob],
            )
            .context("update vector row")?;
        if updated == 0 {
            conn.execute(
                "INSERT INTO mem_vec (memory_id, embedding) VALUES (?1, ?2)",
                params![memory_id, blob],
            )
            .context("insert vector row")?;
        }
        Ok(())
    }

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序（确定性）。
    /// vec0 的 embedding 列读出为 f32 小端 BLOB；长度非 4 倍数的坏行跳过
    /// （向量是可重建缓存，不阻断检索）。
    pub(crate) fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT memory_id, embedding FROM mem_vec ORDER BY memory_id ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, blob) = row?;
            if blob.is_empty() || blob.len() % 4 != 0 {
                continue; // 坏行：跳过，不阻断
            }
            let vec: Vec<f32> = blob
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            out.push((id, vec.len(), vec));
        }
        Ok(out)
    }

    /// 按 id 批量取向量行 `(id, vec)`（M45 T1）：动态 IN 占位
    /// （[`SqliteStore::memories_by_ids`] 同构），**按输入序**返回（重复
    /// id 首现去重——输出面确定性，不依赖 IN 返回序）；不在场的 id 与
    /// 长度非 4 倍数的坏行静默缺席（与 [`SqliteStore::get_all_vectors`]
    /// 同解码路径，向量体逐位一致）；空集不触库。
    pub(crate) fn vectors_for(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Vec<f32>)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = std::collections::HashSet::new();
        let uniq: Vec<&String> = ids.iter().filter(|id| seen.insert(id.as_str())).collect();
        let placeholders = vec!["?"; uniq.len()].join(",");
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT memory_id, embedding FROM mem_vec WHERE memory_id IN ({placeholders})"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(uniq.iter().copied()), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        let mut by_id = std::collections::HashMap::with_capacity(uniq.len());
        for row in rows {
            let (id, blob) = row?;
            if blob.is_empty() || blob.len() % 4 != 0 {
                continue; // 坏行：跳过，不阻断
            }
            let vec: Vec<f32> = blob
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            by_id.insert(id, vec);
        }
        Ok(uniq
            .into_iter()
            .filter_map(|id| by_id.get(id.as_str()).map(|v| (id.clone(), v.clone())))
            .collect())
    }

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）——backfill 的扫描入口。
    pub(crate) fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT m.id FROM memories m
             LEFT JOIN mem_vec mv ON mv.memory_id = m.id
             WHERE mv.memory_id IS NULL
             ORDER BY m.id ASC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// KNN 余弦近邻（M3-3；R-M4-1 扩 filter）：vec0 `WHERE embedding
    /// MATCH ? AND k = ?` 下推（KNN 查询原生按距离升序返回）。查询向量以
    /// f32 小端 BLOB 绑定（与存储同编码，无文本精度环节）；
    /// distance_metric=cosine → distance = 余弦距离，score = 1 - distance。
    /// 零向量距离为 NULL（sqlite-vec 口径）→ score 记 0.0（与内存版
    /// cosine 零范数守卫同语义）；随后按 (score desc, id asc) 重排——引擎
    /// 原生序对 NULL 行的落点与 PG 的 NaN 排序不同，重排后双后端逐条一致。
    ///
    /// pre-filter（R-M4-1 sqlite 轨）：over-fetch 迭代扩窗 k→3k→9k——
    /// 每轮取窗口内原始近邻（按距离序），逐 id 经 memories 行判定
    /// [`KnnFilter`]；窗内合格数不足 k 且窗口未到 9k 上限即 3 倍扩窗
    /// 重取（窗口返回行数 < 窗口大小说明库内向量已取尽，也停）。
    /// 9k 窗内仍不足即真不足。返回**过滤后**的 top-k。
    pub(crate) fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        self.knn_ranged(query_vec, k, filter, None)
    }

    /// 带时间区间的 KNN（M13，spec §12.9-1）：`created_at` 闭区间并入
    /// 逐候选行判定（与 type/scope/status 同一 `stmt_check`，AND 语义）——
    /// 界外近邻不占 top-k 槽位，扩窗形状（k→3k→9k）与 R-M4-1/M10 同
    /// 教义。range = None 时与 [`SqliteStore::knn`] 逐字节同语义（零漂移）。
    pub(crate) fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            query_vec.len() == self.inner.dims,
            "query vector dim {} != store dims {} (R-M3-6: dims fixed at open)",
            query_vec.len(),
            self.inner.dims
        );
        if k == 0 || filter.statuses.is_empty() {
            return Ok(Vec::new()); // 空状态集 = 无可见行（conflict/archived 归一）
        }
        let mut blob = Vec::with_capacity(query_vec.len() * 4);
        for f in query_vec {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        // 过滤项判定：memories 行按 id 命中 type/scope/status/时间区间
        // （M62 前固定 SQL 形状 + NULL 短路；M62 起 type IN / scope 段
        // 列表 OR 的占位符数随列表伸缩——按子句出现顺序编号，绑定序 =
        // 编号序）；status IN 恒两槽——单状态集重复绑同一值（statuses
        // 已保证非空）。
        // M11（R-M11-2）：scope 段可带尾星前缀——前缀段换
        // `substr(scope, 1, ?n) = ?m`（字符窗 + BINARY 等值，与列表 SQL
        // 同口径）。纯星经 ScopeSel::parse 拒绝。
        // M13：时间区间界在场才有子句（None = 无谓词，与旧 NULL 短路
        // 同行为）。prepare_cached 按最终 SQL 串缓存：单值形态与 M62 前
        // 语义同构（仅编号伸缩），多值形态按列表伸缩。
        let status1 = filter.statuses[0].as_str();
        let status2 = filter
            .statuses
            .get(1)
            .unwrap_or(&filter.statuses[0])
            .as_str();
        let sels: Option<Vec<ScopeSel>> = match &filter.scope {
            Some(segs) => Some(
                segs.iter()
                    .map(|s| ScopeSel::parse(s))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        use rusqlite::types::Value as Sv;
        let mut n = 0usize;
        macro_rules! ph {
            () => {{
                n += 1;
                format!("?{n}")
            }};
        }
        let mut parts: Vec<String> = vec![format!("id = {}", ph!())];
        let type_vals: Vec<Sv> = filter
            .type_
            .as_ref()
            .map(|ts| {
                ts.iter()
                    .map(|t| Sv::Text(t.as_str().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        match filter.type_.as_deref() {
            None => {}
            Some([]) => parts.push("0".to_string()), // 空列表 = 空集（诚实 IN）
            Some(_) => {
                let mut phs = Vec::with_capacity(type_vals.len());
                for _ in &type_vals {
                    phs.push(ph!());
                }
                parts.push(format!("type IN ({})", phs.join(", ")));
            }
        }
        let mut scope_vals: Vec<Sv> = Vec::new();
        match sels.as_deref() {
            None => {}
            Some([]) => parts.push("0".to_string()),
            Some(segs) => {
                let mut frags = Vec::with_capacity(segs.len());
                for sel in segs {
                    match sel {
                        ScopeSel::Exact(e) => {
                            let p = ph!();
                            frags.push(format!("scope = {p}"));
                            scope_vals.push(Sv::Text(e.clone()));
                        }
                        ScopeSel::Prefix(pfx) => {
                            let w = ph!();
                            let p = ph!();
                            frags.push(format!("substr(scope, 1, {w}) = {p}"));
                            scope_vals.push(Sv::Integer(ScopeSel::prefix_window_chars(pfx)));
                            scope_vals.push(Sv::Text(pfx.clone()));
                        }
                    }
                }
                parts.push(format!("({})", frags.join(" OR ")));
            }
        }
        let s1 = ph!();
        let s2 = ph!();
        parts.push(format!("status IN ({s1}, {s2})"));
        let (since_v, until_v) = match range {
            Some(r) => (r.since.clone(), r.until.clone()),
            None => (None, None),
        };
        if since_v.is_some() {
            parts.push(format!("created_at >= {}", ph!()));
        }
        if until_v.is_some() {
            parts.push(format!("created_at <= {}", ph!()));
        }
        let check_sql = format!("SELECT 1 FROM memories WHERE {}", parts.join(" AND "));
        let mut stmt_check = conn
            .prepare_cached(&check_sql)
            .context("prepare knn filter check")?;
        let mut out: Vec<(String, f32)> = Vec::new();
        let mut window = k;
        let cap = 9usize.saturating_mul(k); // R-M4-1：k→3k→9k 上限
        loop {
            let mut stmt = conn
                .prepare(
                    "SELECT memory_id, distance FROM mem_vec WHERE embedding MATCH ?1 AND k = ?2",
                )
                .context("prepare knn")?;
            let rows = stmt
                .query_map(params![blob, window as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?))
                })
                .context("run knn")?;
            let mut raw = 0usize; // 窗口内原始行数（过滤前）
            out.clear();
            for row in rows {
                let (id, dist) = row?;
                raw += 1;
                // 逐行绑定：id 槽逐行换值，其余槽复用构造期 owned 池
                let mut binds: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(n);
                binds.push(&id);
                binds.extend(type_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
                binds.extend(scope_vals.iter().map(|v| v as &dyn rusqlite::ToSql));
                binds.push(&status1);
                binds.push(&status2);
                if let Some(sv) = &since_v {
                    binds.push(sv);
                }
                if let Some(uv) = &until_v {
                    binds.push(uv);
                }
                let pass = stmt_check.exists(binds.as_slice())?;
                if pass {
                    let score = match dist {
                        Some(d) => 1.0 - d,
                        None => 0.0, // 零向量：余弦无定义 → 0.0 分
                    };
                    let score = if score.is_nan() { 0.0 } else { score } as f32;
                    out.push((id, score));
                }
            }
            drop(stmt);
            // 合格数已够 / 库内向量取尽 / 到 9k 上限 → 停；否则 3 倍扩窗
            if out.len() >= k || raw < window || window >= cap {
                break;
            }
            window = window.saturating_mul(3);
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        out.truncate(k);
        Ok(out)
    }

    // ---- M91 T1：transcripts 段向量 DAO（vec0 虚表 transcript_vec） ----

    /// 段向量行 UPSERT（同段 id 整行覆盖，[`SqliteStore::upsert_vector`]
    /// 同口径）：embedding 长度与库内固定维度不符明确报错（R-M3-6）；
    /// vec0 不支持 INSERT OR REPLACE → UPDATE 命中 0 行再 INSERT（单连接
    /// Mutex 串行，无竞态窗口）。
    ///
    /// **占位段行**：transcripts 行缺席时先补最小占位行（machine/
    /// session_id NULL、content 空、at=now、owner 走列缺省 'default'——
    /// 真实行在场则 `INSERT OR IGNORE` 空转不覆写）。占位是「向量先于
    /// 段行落库」的直连 DAO 形态兜底（PG 侧 FK 强制同构，双后端等价）；
    /// 生产索引联动恒先落真实段行，占位分支不触发。占位行随
    /// [`SqliteStore::transcript_delete_vec`] 清理。
    pub(crate) fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            embedding.len() == self.inner.dims,
            "embedding dim {} != store dims {} (R-M3-6: dims fixed at open) \
             for transcript {transcript_id}",
            embedding.len(),
            self.inner.dims
        );
        let mut blob = Vec::with_capacity(embedding.len() * 4);
        for f in embedding {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO transcripts (id, machine, session_id, content, at)
             VALUES (?1, NULL, NULL, '', ?2)",
            params![transcript_id, now_rfc3339()],
        )
        .context("insert placeholder transcript row")?;
        let updated = conn
            .execute(
                "UPDATE transcript_vec SET embedding = ?2 WHERE transcript_id = ?1",
                params![transcript_id, blob],
            )
            .context("update transcript vector row")?;
        if updated == 0 {
            conn.execute(
                "INSERT INTO transcript_vec (transcript_id, embedding) VALUES (?1, ?2)",
                params![transcript_id, blob],
            )
            .context("insert transcript vector row")?;
        }
        Ok(())
    }

    /// 批量删段向量行（`ids` 空集不触库）；顺带清理仍为占位形态的段行
    /// （machine/session_id NULL——真实段行不动：purge/untrusted 联动只
    /// 出向量不出底账，占位行的生命周期封闭在 upsert/delete 对内）。
    /// vec0 逐 id 等值删（mem_vec purge 同款）。
    pub(crate) fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let conn = self.inner.conn.lock().unwrap();
        {
            let mut stmt = conn.prepare("DELETE FROM transcript_vec WHERE transcript_id = ?1")?;
            for id in ids {
                stmt.execute(params![id])
                    .context("delete transcript vector row")?;
            }
        }
        let mut stmt = conn.prepare(
            "DELETE FROM transcripts WHERE id = ?1 AND machine IS NULL AND session_id IS NULL",
        )?;
        for id in ids {
            stmt.execute(params![id])
                .context("delete placeholder transcript row")?;
        }
        Ok(())
    }

    /// transcripts 段 KNN 余弦近邻（M91 T1）：vec0 `WHERE embedding
    /// MATCH ? AND k = ?` 下推 + `owner`/`at` 闭区间经 join transcripts
    /// 逐行 `stmt_check` 判定（join 键 `transcripts.id = 段id`，与
    /// [`SqliteStore::knn_ranged`] 的 over-fetch 扩窗 k→3k→9k 同教义——
    /// 界外/异主段不占 top-k 槽位）。占位段行（machine/session_id NULL）
    /// 无 owner/at 元数据 → 跳过两谓词；段行缺席的孤儿向量不命中
    /// （fail-closed；DAO 面不产生孤儿，仅外力残态可达）。零向量距离
    /// NULL → score 0.0；返回按 (score desc, id asc) 重排后 truncate(k)。
    pub(crate) fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        anyhow::ensure!(
            qvec.len() == self.inner.dims,
            "query vector dim {} != store dims {} (R-M3-6: dims fixed at open)",
            qvec.len(),
            self.inner.dims
        );
        if k == 0 {
            return Ok(Vec::new());
        }
        let mut blob = Vec::with_capacity(qvec.len() * 4);
        for f in qvec {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        // 过滤判定：段行按 id 命中后——占位（machine/session NULL）直过，
        // 真实行按 owner 等值 + at 闭区间（界在场才有子句，None = 无谓词；
        // at 为 TEXT RFC3339 串比较，与 M13 时间区间同口径）。
        // prepare_cached 按最终 SQL 串缓存（四形态：无界/仅下/仅上/双界）。
        let (since_v, until_v) = match range {
            Some(r) => (r.since.clone(), r.until.clone()),
            None => (None, None),
        };
        let mut check_sql = String::from(
            "SELECT 1 FROM transcripts WHERE id = ?1 \
             AND ((machine IS NULL AND session_id IS NULL) OR (owner = ?2",
        );
        let mut n = 2usize;
        if since_v.is_some() {
            n += 1;
            check_sql.push_str(&format!(" AND at >= ?{n}"));
        }
        if until_v.is_some() {
            n += 1;
            check_sql.push_str(&format!(" AND at <= ?{n}"));
        }
        check_sql.push_str("))");
        let mut stmt_check = conn
            .prepare_cached(&check_sql)
            .context("prepare transcript knn filter check")?;
        let mut out: Vec<(String, f32)> = Vec::new();
        let mut window = k;
        let cap = 9usize.saturating_mul(k); // R-M4-1：k→3k→9k 上限
        loop {
            let mut stmt = conn
                .prepare(
                    "SELECT transcript_id, distance FROM transcript_vec \
                     WHERE embedding MATCH ?1 AND k = ?2",
                )
                .context("prepare transcript knn")?;
            let rows = stmt
                .query_map(params![blob, window as i64], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<f64>>(1)?))
                })
                .context("run transcript knn")?;
            let mut raw = 0usize; // 窗口内原始行数（过滤前）
            out.clear();
            for row in rows {
                let (id, dist) = row?;
                raw += 1;
                let pass = match (&since_v, &until_v) {
                    (Some(s), Some(u)) => stmt_check.exists(params![id, owner, s, u]),
                    (Some(s), None) => stmt_check.exists(params![id, owner, s]),
                    (None, Some(u)) => stmt_check.exists(params![id, owner, u]),
                    (None, None) => stmt_check.exists(params![id, owner]),
                }?;
                if pass {
                    let score = match dist {
                        Some(d) => 1.0 - d,
                        None => 0.0, // 零向量：余弦无定义 → 0.0 分
                    };
                    let score = if score.is_nan() { 0.0 } else { score } as f32;
                    out.push((id, score));
                }
            }
            drop(stmt);
            // 合格数已够 / 库内向量取尽 / 到 9k 上限 → 停；否则 3 倍扩窗
            if out.len() >= k || raw < window || window >= cap {
                break;
            }
            window = window.saturating_mul(3);
        }
        out.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(&b.0))
        });
        out.truncate(k);
        Ok(out)
    }

    /// sources 数组中存在以 `prefix` 开头元素的记忆 id 列表（按 id 升序）。
    /// M2-4 幂等判重（裁定 R-M2-3）：以完整 source
    /// `lt:t:<machine>:<date>:<transcript id>` 作 prefix 查是否已编码过。
    /// 用 `json_each` 展开数组 + `substr` 前缀比较（无 LIKE 通配语义，
    /// `_`/`%` 等机器名特殊字符不受影响）。
    pub(crate) fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT m.id FROM memories m, json_each(m.sources) je
             WHERE substr(je.value, 1, length(?1)) = ?1
             ORDER BY m.id ASC",
        )?;
        let rows = stmt.query_map(params![prefix], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// （M14，spec §12.10-2）sources 前缀命中的完整记忆行（按 id 升序）：
    /// 软失效联动的目标查询口。前缀比较沿用 [`SqliteStore::memories_by_source`]
    /// 的 substr 等值形态（取字符窗 + BINARY 逐字节等值——不用 LIKE：SQLite
    /// LIKE 对 ASCII 大小写不敏感，M10-B 教训）；EXISTS 半连接免 DISTINCT。
    pub(crate) fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories m
             WHERE EXISTS (SELECT 1 FROM json_each(m.sources) je
                           WHERE substr(je.value, 1, length(?1)) = ?1)
             ORDER BY m.id ASC"
        ))?;
        let rows = stmt.query_map(params![prefix], row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// by ids 批量取记忆行（M23，图谱查询面节点元数据装配）：动态 IN
    /// 占位（[`SqliteStore::edges_for`] 同构），按 id 升序确定性返回；
    /// 不在场的 id 静默缺席（fail-closed 由调用方处理）；空集不触库。
    pub(crate) fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories WHERE id IN ({placeholders}) ORDER BY id ASC"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(ids), row_to_memory)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---- M21（spec §12.17）：memory_edges DAO（trait 面 docs 见
    // [`StoreBackend::edges_for`] 等三法；与 pg.rs 语义等价，dual_tests
    // 参数化锁定） ----

    /// 邻居边查询：递归 CTE 下推（SQLite 3.8.3+ `WITH RECURSIVE`，与 PG
    /// 同语法交集——R-M21-6 双后端等价）。seed = 触达种子集的边
    /// （depth 1，两侧 `IN` 动态占位）；walk 递归项从走行边的**两侧端点**
    /// （`IN (w.a, w.b)`）接续扩展——canonical 存储序不保证种子端落 a
    /// 列，只从单侧展开会在「种子=字典序大端」时漏掉真正 1 跳邻居的挂边
    /// （T1 评审 Important-1；大端种子用例锁定）；`depth < hops` 钳制
    /// 终止（UNION 行级去重消环的重入行，环不死循环由深度上界保证）；
    /// 末端 JOIN 回 memory_edges 取边负载、DISTINCT 去重边集，
    /// `(src_id, dst_id)` 升序确定性返回。hops 已归一 1..=2（u32 字面
    /// 内插，无注入面）；空种子集不触库（零漂移）。
    pub(crate) fn edges_for(&self, ids: &[String], hops: u32) -> anyhow::Result<Vec<Edge>> {
        ensure_edge_hops(hops)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "WITH RECURSIVE seed(a, b) AS (
               SELECT src_id, dst_id FROM memory_edges
               WHERE src_id IN ({placeholders}) OR dst_id IN ({placeholders})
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
        // 绑定序：src 侧 IN 全量 + dst 侧 IN 全量（占位出现序）
        let mut bind: Vec<&str> = Vec::with_capacity(ids.len() * 2);
        bind.extend(ids.iter().map(String::as_str));
        bind.extend(ids.iter().map(String::as_str));
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_edge)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 同 src 边集全换：单事务内 scope 校验（[`ensure_edge_scopes`]，
    /// R-M21-5）→ 按端点删旧（canonical 序下 src 可能落在 dst 列）→
    /// canonical 归一插入新集（幂等：同参重跑同结果）。
    pub(crate) fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> anyhow::Result<()> {
        ensure_edge_input(src_id, edges)?;
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // 端点 scope 预取（单条 IN 查询防 N+1；与写入同事务提交，校验
        // 失败整批回滚。本连接 Mutex 串行化进程内并发；跨进程的写竞态
        // 由 SQLite 库级写锁兜底——与 PG 侧注记同口径的诚实边界）
        let mut endpoints: Vec<&str> = Vec::with_capacity(edges.len() + 1);
        endpoints.push(src_id);
        endpoints.extend(edges.iter().map(|e| e.dst_id.as_str()));
        let scopes = fetch_scope_map(&tx, &endpoints)?;
        ensure_edge_scopes(src_id, edges, |id| scopes.get(id).cloned())
            .map_err(anyhow::Error::new)?;
        tx.execute(
            "DELETE FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
            params![src_id],
        )
        .context("delete touching edges (replace_edges)")?;
        let now = now_rfc3339();
        for e in edges {
            let (s, d) = canonical_edge(src_id, &e.dst_id);
            tx.execute(
                "INSERT INTO memory_edges (src_id, dst_id, weight, reason, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![s, d, e.weight, e.reason, now],
            )
            .context("insert edge (replace_edges)")?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 删触达 `id` 的全部边（级联清理口，R-M21-5），返回删除行数。
    pub(crate) fn delete_edges_touching(&self, id: &str) -> anyhow::Result<u64> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM memory_edges WHERE src_id = ?1 OR dst_id = ?1",
            params![id],
        )?;
        u64::try_from(n).context("edges deleted count overflow")
    }

    // ---- M46（spec 2026-11-24）：实体图谱 DAO（trait 面 docs 见
    // [`StoreBackend::upsert_entity`] 等四法；与 pg.rs 语义等价，dual_tests
    // 参数化锁定） ----

    /// 实体 UPSERT：归一（[`normalize_entity_name`]）→ 校验 → INSERT
    /// ON CONFLICT (scope, name) DO UPDATE（type NULL 填充单调：既有
    /// NULL 采纳新值、已有值不覆盖）→ 同锁内回读 id（conflict 分支的
    /// 落库 id 是既有行 id——SELECT 是唯一诚实源；不用 RETURNING：须
    /// SQLite 3.35+，回读避免抬高下限）。
    pub(crate) fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        let name = normalize_entity_name(name);
        ensure_entity_input(&name, scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO entities (id, name, scope, type, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (scope, name)
               DO UPDATE SET type = COALESCE(entities.type, excluded.type)",
            params![new_ulid(), name, scope, type_, now_rfc3339()],
        )
        .context("upsert entity (M46)")?;
        conn.query_row(
            "SELECT id FROM entities WHERE scope = ?1 AND name = ?2",
            params![scope, name],
            |r| r.get(0),
        )
        .context("read back entity id (upsert_entity)")
    }

    /// scope 内实体查询：`names = None` → 全量；`Some` → 归一后动态 IN
    /// 匹配（入参名与写入同归一——防两侧漂移）；`(name, id)` 升序（BINARY
    /// 字节序，与 PG `COLLATE "C"` 对齐）；空名集 → 空集（不触库）。
    pub(crate) fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        match names {
            None => {
                let mut stmt = conn.prepare(
                    "SELECT id, name, scope, type, created_at FROM entities
                     WHERE scope = ?1 ORDER BY name ASC, id ASC",
                )?;
                let rows = stmt.query_map(params![scope], row_to_entity)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            Some([]) => Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                let placeholders = vec!["?"; normalized.len()].join(",");
                let sql = format!(
                    "SELECT id, name, scope, type, created_at FROM entities
                     WHERE scope = ? AND name IN ({placeholders})
                     ORDER BY name ASC, id ASC"
                );
                // 绑定序：scope + 归一名集（占位出现序）
                let mut bind: Vec<&str> = Vec::with_capacity(1 + normalized.len());
                bind.push(scope);
                bind.extend(normalized.iter().map(String::as_str));
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_entity)?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
        }
    }

    /// by ids 批量取实体行（M93 T6，M89-F4）：动态 IN 占位
    /// （[`SqliteStore::memories_by_ids`] 同构），按 id 升序确定性返回；
    /// 不在场的 id 静默缺席（含他 scope 行——M18 过滤下推）；空集不触库。
    /// 入参取 `&[String]`（trait 面 `&[&str]` 经桥接转持有——blocking
    /// pool 闭包 `'static` 界，`memories_by_ids` 桥接同款一次性转换）。
    pub(crate) fn entities_by_ids(
        &self,
        scope: &str,
        ids: &[String],
    ) -> anyhow::Result<Vec<Entity>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, name, scope, type, created_at FROM entities
             WHERE scope = ? AND id IN ({placeholders})
             ORDER BY id ASC"
        ))?;
        // 绑定序：scope + id 集（占位出现序）
        let bind = std::iter::once(scope).chain(ids.iter().map(String::as_str));
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_entity)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 关系写入：单事务内三方 scope 校验（实体两端 + 溯源记忆——与写入
    /// 同事务，校验失败整体回滚；本连接 Mutex 串行进程内并发，跨进程由
    /// SQLite 库级写锁兜底，[`Self::replace_edges`] 同口径的诚实边界）→
    /// INSERT OR IGNORE（四元主键幂等——重复抽取不重复建边）。
    pub(crate) fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        ensure_relation_input(src_id, dst_id, predicate).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let e_scopes = fetch_entity_scope_map(&tx, &[src_id, dst_id])?;
        let m_scope: Option<String> = tx
            .query_row(
                "SELECT scope FROM memories WHERE id = ?1",
                params![source_memory_id],
                |r| r.get(0),
            )
            .optional()
            .context("fetch source memory scope (insert_relation)")?;
        ensure_relation_scopes(
            src_id,
            dst_id,
            source_memory_id,
            scope,
            |id| e_scopes.get(id).cloned(),
            |_| m_scope.clone(),
        )
        .map_err(anyhow::Error::new)?;
        tx.execute(
            "INSERT OR IGNORE INTO entity_relations
             (src_id, dst_id, predicate, source_memory_id, scope, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                src_id,
                dst_id,
                predicate,
                source_memory_id,
                scope,
                now_rfc3339()
            ],
        )
        .context("insert relation (M46)")?;
        tx.commit()?;
        Ok(())
    }

    /// 实体邻接关系查询：递归 CTE 下推（[`Self::edges_for`] 同构——seed
    /// 双侧 IN 动态占位、walk 从走行边两侧端点扩展、`depth < hops` 钳制
    /// 终止、末端 JOIN 回表 DISTINCT 去重）。差异面：① scope 过滤**逐步
    /// 下推**（seed / walk / 末端三处 `scope = ?`——跨 scope 实体不可作
    /// 中介，M18）；② 行负载含 predicate / source_memory_id / scope
    /// （四元主键全列排序）；③ 有向行不折叠（邻接发现无向、返回保持
    /// 方向）。hops 已归一 1..=2（u32 字面内插，无注入面）；空种子集
    /// 不触库（零漂移）。
    pub(crate) fn relations_from_entities(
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
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "WITH RECURSIVE seed(a, b) AS (
               SELECT src_id, dst_id FROM entity_relations
               WHERE scope = ? AND (src_id IN ({placeholders}) OR dst_id IN ({placeholders}))
             ), walk(a, b, depth) AS (
               SELECT a, b, 1 FROM seed
               UNION
               SELECT e.src_id, e.dst_id, w.depth + 1
               FROM entity_relations e JOIN walk w
                 ON e.src_id IN (w.a, w.b) OR e.dst_id IN (w.a, w.b)
               WHERE e.scope = ? AND w.depth < {hops}
             )
             SELECT DISTINCT er.src_id, er.dst_id, er.predicate,
               er.source_memory_id, er.scope, er.created_at
             FROM walk JOIN entity_relations er
               ON er.src_id = walk.a AND er.dst_id = walk.b AND er.scope = ?
             ORDER BY er.src_id, er.dst_id, er.predicate, er.source_memory_id"
        );
        // 绑定序（占位出现序）：seed scope + src 侧 IN 全量 + dst 侧 IN
        // 全量 + walk scope + 末端 scope
        let mut bind: Vec<&str> = Vec::with_capacity(3 + ids.len() * 2);
        bind.push(scope);
        bind.extend(ids.iter().map(String::as_str));
        bind.extend(ids.iter().map(String::as_str));
        bind.push(scope);
        bind.push(scope);
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), row_to_relation)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---- M57 Part A（spec 2026-11-27 R-M57-3）：entity_aliases 三法；与
    // pg.rs 语义等价，dual_tests 参数化锁定 ----

    /// 实体别名链接：归一（[`normalize_entity_name`]）→ 校验 → 单事务四步
    ///（① canonical 存在性〔同 scope——M18〕② alias 归一后不撞该 scope
    /// 任何 canonical 名〔含自身目标名〕③ 幂等：同 (scope, alias) 同目标
    /// no-op / 异目标 Invalid ④ INSERT——校验不过零写入；本连接 Mutex
    /// 串行进程内并发，跨进程由 SQLite 库级写锁兜底，[`Self::insert_relation`]
    /// 同口径的诚实边界）。UNIQUE(scope, alias) 为库级兜底。
    pub(crate) fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<()> {
        let alias = normalize_entity_name(alias);
        ensure_alias_input(canonical_id, &alias, scope, source).map_err(anyhow::Error::new)?;
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        // ① canonical 存在性（同 scope）：缺行 / 跨 scope 均拒绝
        let canon_scope: Option<String> = tx
            .query_row(
                "SELECT scope FROM entities WHERE id = ?1",
                params![canonical_id],
                |r| r.get(0),
            )
            .optional()
            .context("fetch canonical entity scope (link_entity_alias)")?;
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
        let clash: Option<String> = tx
            .query_row(
                "SELECT id FROM entities WHERE scope = ?1 AND name = ?2",
                params![scope, alias],
                |r| r.get(0),
            )
            .optional()
            .context("check alias/canonical name collision (link_entity_alias)")?;
        if clash.is_some() {
            return Err(CoreError::Invalid(format!(
                "alias \"{alias}\" 归一后与 scope {scope} 既有 canonical 实体名相撞\
                 （R-M57-3：别名与 canonical 名不相交）"
            ))
            .into());
        }
        // ③ 幂等：同 (scope, alias) 已链同目标 → no-op；异目标 → Invalid
        let existing: Option<String> = tx
            .query_row(
                "SELECT canonical_id FROM entity_aliases WHERE scope = ?1 AND alias = ?2",
                params![scope, alias],
                |r| r.get(0),
            )
            .optional()
            .context("check existing alias (link_entity_alias)")?;
        match existing.as_deref() {
            Some(c) if c == canonical_id => {
                tx.commit()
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
        // ④ INSERT（小写 ULID id + RFC3339 时间戳，entities 同口径）
        tx.execute(
            "INSERT INTO entity_aliases (id, canonical_id, alias, source, scope, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                new_ulid(),
                canonical_id,
                alias,
                source,
                scope,
                now_rfc3339()
            ],
        )
        .context("insert entity alias (M57)")?;
        tx.commit().context("commit link_entity_alias")?;
        Ok(())
    }

    /// 别名单点解析：入参归一后 `(scope, alias)` 单点查 → canonical_id；
    /// 未命中 None。他 scope 别名不可见（M18）。
    pub(crate) fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        let alias = normalize_entity_name(alias);
        ensure_alias_name(&alias).map_err(anyhow::Error::new)?;
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT canonical_id FROM entity_aliases WHERE scope = ?1 AND alias = ?2",
            params![scope, alias],
            |r| r.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    /// scope 内别名清单：`names = None` → 全量；`Some` → 归一后动态 IN
    /// 匹配（入参与写入同归一）；`(alias, canonical_id)` 升序（BINARY
    /// 字节序，与 PG `COLLATE "C"` 对齐）；空名集 → 空集（不触库）。
    pub(crate) fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        ensure_scope_input(scope).map_err(anyhow::Error::new)?;
        let conn = self.inner.conn.lock().unwrap();
        match names {
            None => {
                let mut stmt = conn.prepare(
                    "SELECT alias, canonical_id FROM entity_aliases
                     WHERE scope = ?1 ORDER BY alias ASC, canonical_id ASC",
                )?;
                let rows = stmt.query_map(params![scope], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
            Some([]) => Ok(Vec::new()),
            Some(names) => {
                let normalized: Vec<String> =
                    names.iter().map(|n| normalize_entity_name(n)).collect();
                let placeholders = vec!["?"; normalized.len()].join(",");
                let sql = format!(
                    "SELECT alias, canonical_id FROM entity_aliases
                     WHERE scope = ? AND alias IN ({placeholders})
                     ORDER BY alias ASC, canonical_id ASC"
                );
                // 绑定序：scope + 归一名集（占位出现序）
                let mut bind: Vec<&str> = Vec::with_capacity(1 + normalized.len());
                bind.push(scope);
                bind.extend(normalized.iter().map(String::as_str));
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(bind), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }
        }
    }

    /// 追加事件（payload 序列化为 JSON 字符串），返回生成的 ULID id。
    pub(crate) fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        // M64 R-M64-8：单调 ULID——拉取游标语义要求 id 字典序 = 插入序。
        // id 生成在 conn 锁**内**（I-2 修复波：生成序 == 提交序——锁外生成
        // 时并发臂可在「大 id 已提交、小 id 在飞」窗口被读面越过后漏投）
        let conn = self.inner.conn.lock().unwrap();
        let id = monotonic_event_ulid();
        let at = now_rfc3339();
        conn.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, e.kind, e.actor, e.payload.to_string(), at],
        )?;
        Ok(id)
    }

    // ---- M64：webhooks 订阅表（spec 2026-11-27，v19）----

    /// 行解码（kinds JSON 串解析回 Vec；损坏串 = 空集 fail-open——行由
    /// 本 DAO 写入，损坏即外部手工改库，投递面退化为「订阅全部」可观测
    /// 不炸调度器）。
    fn webhook_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::backend::WebhookRecord> {
        let kinds_raw: String = r.get(3)?;
        let kinds = serde_json::from_str::<Vec<String>>(&kinds_raw).unwrap_or_default();
        Ok(crate::backend::WebhookRecord {
            id: r.get(0)?,
            url: r.get(1)?,
            secret: r.get(2)?,
            kinds,
            enabled: r.get::<_, i64>(4)? != 0,
            last_delivered_id: r.get(5)?,
            created_at: r.get(6)?,
        })
    }

    /// 建订阅（M64 R-M64-1）：游标初值 = 当时最大 event id（ULID 时间序，
    /// `ORDER BY id DESC LIMIT 1`；无历史 = 空串）——新订阅从创建时刻起
    /// 不回放历史。
    pub(crate) fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<crate::backend::WebhookRecord> {
        let id = new_ulid();
        let created_at = now_rfc3339();
        let kinds_json = serde_json::to_string(kinds).context("serialize webhook kinds")?;
        let conn = self.inner.conn.lock().unwrap();
        let cursor: Option<String> = conn
            .query_row("SELECT id FROM events ORDER BY id DESC LIMIT 1", [], |r| {
                r.get(0)
            })
            .ok();
        let last_delivered_id = cursor.clone().unwrap_or_default();
        conn.execute(
            "INSERT INTO webhooks (id, url, secret, kinds, enabled, last_delivered_id, created_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6)",
            params![id, url, secret, kinds_json, last_delivered_id, created_at],
        )
        .context("insert webhook")?;
        Ok(crate::backend::WebhookRecord {
            id,
            url: url.to_string(),
            secret: secret.to_string(),
            kinds: kinds.to_vec(),
            enabled: true,
            last_delivered_id,
            created_at,
        })
    }

    /// 全部订阅按 id 升序（含 disabled——管理面全量，调度器过滤 enabled）。
    pub(crate) fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, url, secret, kinds, enabled, last_delivered_id, created_at
                          FROM webhooks ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], Self::webhook_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 部分更新（None 字段不动；单连接锁内逐条 UPDATE，见空段即无操作）；
    /// 返回更新后完整行；行不存在 → None。
    pub(crate) fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        // M-10 修复波：三段 UPDATE 单事务（崩溃不留部分更新）
        conn.execute_batch("BEGIN")?;
        let result = (|| -> anyhow::Result<()> {
            if let Some(u) = url {
                conn.execute("UPDATE webhooks SET url = ?2 WHERE id = ?1", params![id, u])
                    .context("update webhook url")?;
            }
            if let Some(k) = kinds {
                let kj = serde_json::to_string(k).context("serialize webhook kinds")?;
                conn.execute(
                    "UPDATE webhooks SET kinds = ?2 WHERE id = ?1",
                    params![id, kj],
                )
                .context("update webhook kinds")?;
            }
            if let Some(e) = enabled {
                conn.execute(
                    "UPDATE webhooks SET enabled = ?2 WHERE id = ?1",
                    params![id, e as i64],
                )
                .context("update webhook enabled")?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => conn
                .execute_batch("COMMIT")
                .context("commit update webhook")?,
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        let updated = conn
            .query_row(
                "SELECT id, url, secret, kinds, enabled, last_delivered_id, created_at
                 FROM webhooks WHERE id = ?1",
                params![id],
                Self::webhook_row,
            )
            .ok();
        Ok(updated)
    }

    /// 删订阅：返回是否删除（false = 行不存在）。
    pub(crate) fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        let conn = self.inner.conn.lock().unwrap();
        let n = conn
            .execute("DELETE FROM webhooks WHERE id = ?1", params![id])
            .context("delete webhook")?;
        Ok(n > 0)
    }

    /// 推进投递游标（行不存在 = 并发删除，静默 Ok——投递面随下轮
    /// list_webhooks 收敛）。
    pub(crate) fn set_webhook_cursor(
        &self,
        id: &str,
        last_delivered_id: &str,
    ) -> anyhow::Result<()> {
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "UPDATE webhooks SET last_delivered_id = ?2 WHERE id = ?1",
            params![id, last_delivered_id],
        )
        .context("update webhook cursor")?;
        Ok(())
    }

    // ---- M86：conflicts 矛盾裁决表 DAO（v22 表；与 PG 实现等价，双后端
    // 同形——dual_tests 参数化锁定） ----

    /// conflicts 表查询列（顺序与 [`SqliteStore::row_to_conflict`] 对应，
    /// PG `CONFLICT_COLS` 同形）。
    const CONFLICT_COLS: &str = "id, owner, kind, left_id, right_id, status, evidence, \
         resolution, resolved_by, resolved_at, created_at";

    /// 行 → [`ConflictRecord`]：kind/status 坏值（外部手工改库绕 CHECK 的
    /// 理论残态）→ 数据损坏 `CoreError::Invalid`（handoff status 先例，
    /// [`from_sql_conv`] 包装）。
    fn row_to_conflict(r: &rusqlite::Row<'_>) -> rusqlite::Result<ConflictRecord> {
        let kind_s: String = r.get(2)?;
        let kind = ConflictKind::parse(&kind_s).ok_or_else(|| {
            from_sql_conv(
                2,
                CoreError::Invalid(format!("bad conflict kind: {kind_s}")),
            )
        })?;
        let status_s: String = r.get(5)?;
        let status = ConflictStatus::parse(&status_s).ok_or_else(|| {
            from_sql_conv(
                5,
                CoreError::Invalid(format!("bad conflict status: {status_s}")),
            )
        })?;
        Ok(ConflictRecord {
            id: r.get(0)?,
            owner: r.get(1)?,
            kind,
            left_id: r.get(3)?,
            right_id: r.get(4)?,
            status,
            evidence: r.get(6)?,
            resolution: r.get(7)?,
            resolved_by: r.get(8)?,
            resolved_at: r.get(9)?,
            created_at: r.get(10)?,
        })
    }

    /// 落矛盾记录（M86 A3，契约源 = backend.rs trait 文档）：id 生成在
    /// conn 锁内（R-M64-8 序化域纪律——conflicts 队列无 id 游标消费面
    /// 〔读序走 created_at DESC〕，锁内生成仅保持「生成序 == 提交序」
    /// 的一致性纪律，沿 append_event 同款）；status 恒 open 初态、终态
    /// 三列 NULL（resolved/dismissed 归 T4 裁决面）。写入校验
    /// [`ensure_conflict_input`]；**重复落表不合并**（保留全量审计轨迹）。
    pub(crate) fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        ensure_conflict_input(c)?;
        let conn = self.inner.conn.lock().unwrap();
        let id = new_ulid();
        let now = now_rfc3339();
        conn.execute(
            "INSERT INTO conflicts (id, owner, kind, left_id, right_id, status, evidence, \
                 resolution, resolved_by, resolved_at, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 'open', ?6, NULL, NULL, NULL, ?7)",
            params![
                id,
                c.owner,
                c.kind.as_str(),
                c.left_id,
                c.right_id,
                c.evidence,
                now
            ],
        )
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
            created_at: now,
        })
    }

    /// 矛盾记录列表（M86 A3，契约源 = backend.rs trait 文档）：owner
    /// 过滤（None = 全量——门在 serve 层，DAO 不判权限）+ 状态过滤
    /// （空切片 = 不过滤）+ limit；WHERE 片段动态拼装（占位从 ?1 起按
    /// 绑定序连续铺开，[`rusqlite::params_from_iter`] 同构——handoff
    /// 方向/状态双过滤的手法推广）；确定性排序 `created_at DESC, id ASC`。
    pub(crate) fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut sql = format!("SELECT {} FROM conflicts", Self::CONFLICT_COLS);
        // 异质参数（TEXT 过滤值 + INTEGER limit）——Value 形态统一承载，
        // limit 以真整数绑定（不依赖 SQLite 对 TEXT 占位的数值语境转换）
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        let mut clauses: Vec<String> = Vec::new();
        if let Some(o) = owner {
            clauses.push(format!("owner = ?{}", args.len() + 1));
            args.push(rusqlite::types::Value::from(o.to_string()));
        }
        if !statuses.is_empty() {
            let placeholders = (0..statuses.len())
                .map(|i| format!("?{}", args.len() + i + 1))
                .collect::<Vec<_>>()
                .join(", ");
            clauses.push(format!("status IN ({placeholders})"));
            args.extend(
                statuses
                    .iter()
                    .map(|s| rusqlite::types::Value::from(s.as_str().to_string())),
            );
        }
        if !clauses.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&clauses.join(" AND "));
        }
        sql.push_str(" ORDER BY created_at DESC, id ASC LIMIT ?");
        args.push(rusqlite::types::Value::from(limit as i64));
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), Self::row_to_conflict)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 按 id 原样读矛盾记录；未命中 → None。
    pub(crate) fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            &format!(
                "SELECT {} FROM conflicts WHERE id = ?1",
                Self::CONFLICT_COLS
            ),
            params![id],
            Self::row_to_conflict,
        )
        .optional()
        .map_err(anyhow::Error::from)
    }

    /// 裁决矛盾记录（M86 A3 T4，契约源 = backend.rs trait 文档）：单事务
    /// ——行 open 守卫 + 记忆态迁移（[`snapshot_old_version`] 快照 + 守卫
    /// UPDATE）+ 行终态条件写入（`apply_memory_proposal` 写链形态）。
    /// 连接互斥下条件 UPDATE 的 0 行臂是防御纵深（进程内无并发写面）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn resolve_conflict(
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
        let now = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let row = tx
            .query_row(
                &format!(
                    "SELECT {} FROM conflicts WHERE id = ?1",
                    Self::CONFLICT_COLS
                ),
                params![id],
                Self::row_to_conflict,
            )
            .optional()
            .map_err(anyhow::Error::from)?
            .ok_or_else(|| CoreError::NotFound(format!("conflict {id}")))?;
        if row.status != ConflictStatus::Open {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已裁决终态（{}），不可再裁",
                row.status.as_str()
            ))));
        }
        let mut migrated: Vec<Memory> = Vec::new();
        // ② 被弃侧：Conflict/Active → 快照 + archived；其余态拒（409 形态二）
        for mid in abandon {
            let m = fetch_memory(&tx, mid)?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            if !matches!(m.status, MemoryStatus::Conflict | MemoryStatus::Active) {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "conflict {id} 目标记忆态不符：memory {mid} 为 {}（须 conflict/active）",
                    m.status.as_str()
                ))));
            }
            snapshot_old_version(&tx, mid, actor, reason, &now)?;
            let n = tx.execute(
                "UPDATE memories SET status = 'archived', modified_at = ?1 \
                 WHERE id = ?2 AND status IN ('conflict','active')",
                params![now, mid],
            )?;
            if n == 0 {
                return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                    "memory {mid} 已被并发变更，弃置未生效"
                ))));
            }
            migrated.push(
                fetch_memory(&tx, mid)?
                    .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?,
            );
        }
        // ③ 恢复侧：Conflict → 快照 + active；Active 幂等跳过（不落无谓
        // 快照，当前行原样入返回集）；其余态拒
        for mid in restore {
            let m = fetch_memory(&tx, mid)?
                .ok_or_else(|| CoreError::NotFound(format!("memory {mid}")))?;
            match m.status {
                MemoryStatus::Active => migrated.push(m),
                MemoryStatus::Conflict => {
                    snapshot_old_version(&tx, mid, actor, reason, &now)?;
                    let n = tx.execute(
                        "UPDATE memories SET status = 'active', modified_at = ?1 \
                         WHERE id = ?2 AND status = 'conflict'",
                        params![now, mid],
                    )?;
                    if n == 0 {
                        return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                            "memory {mid} 已被并发变更，恢复未生效"
                        ))));
                    }
                    migrated.push(
                        fetch_memory(&tx, mid)?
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
        let n = tx.execute(
            "UPDATE conflicts SET status = ?1, resolution = ?2, resolved_by = ?3, \
             resolved_at = ?4 WHERE id = ?5 AND status = 'open'",
            params![to.as_str(), resolution, actor, now, id],
        )?;
        if n == 0 {
            return Err(anyhow::Error::new(CoreError::IllegalTransition(format!(
                "conflict {id} 已被并发裁决，本次未生效"
            ))));
        }
        let final_row = tx
            .query_row(
                &format!(
                    "SELECT {} FROM conflicts WHERE id = ?1",
                    Self::CONFLICT_COLS
                ),
                params![id],
                Self::row_to_conflict,
            )
            .map_err(anyhow::Error::from)?;
        tx.commit()?;
        Ok(ConflictResolution {
            conflict: final_row,
            migrated,
        })
    }

    /// 游标增量读事件（M64 投递面）：`id > after_id ORDER BY id ASC LIMIT n`
    /// ——ULID 时间有序走 PK 索引；空串 after_id = 从头。payload TEXT 解码
    /// 回 JSON 值（同 [`Self::list_events_by_kind`]；NULL 行 fail-open 空对象）。
    pub(crate) fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, actor, payload, at FROM events
             WHERE id > ?1 ORDER BY id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_id, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, actor, payload, at) = row?;
            let payload = payload
                .and_then(|p| serde_json::from_str(&p).ok())
                .unwrap_or(serde_json::Value::Null);
            out.push(crate::backend::Event {
                id,
                kind,
                actor,
                payload,
                at,
            });
        }
        Ok(out)
    }

    /// 最近事件，返回 (id, kind, actor, at)，按 at 降序（id 升序作确定性次序）。
    pub(crate) fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT id, kind, actor, at FROM events ORDER BY at DESC, id ASC LIMIT ?1")?;
        let rows = stmt.query_map(params![limit], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// 按 kind 的最近事件（M30-T6）：完整事件行（payload TEXT 解码回 JSON
    /// 值），`at DESC, id ASC` 确定性次序（同 [`Self::list_recent_events`]），
    /// 至多 `limit` 条；无该 kind 事件 → 空集。
    pub(crate) fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, actor, payload, at FROM events
             WHERE kind = ?1 ORDER BY at DESC, id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![kind, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, actor, payload, at) = row?;
            let payload = match payload {
                Some(s) => serde_json::from_str(&s)
                    .with_context(|| format!("decode event payload for id {id}"))?,
                None => serde_json::Value::Null,
            };
            out.push(crate::backend::Event {
                id,
                kind,
                actor,
                payload,
                at,
            });
        }
        Ok(out)
    }

    /// （M86 A4）dream runs 读取口（契约源 = backend.rs trait 文档）：
    /// `dream.` 前缀 + 可选 payload `run_id` 过滤（`?1 IS NULL` 短路
    /// 全前缀；`json_extract` 对无键 / 非 JSON 对象 / NULL payload 恒
    /// NULL → 过滤态不命中），`at DESC, id ASC`，至多 `limit` 条；
    /// payload 解码 fail-closed。前缀等值 `substr`（M74 先例，无 LIKE
    /// 大小写宽容）。
    pub(crate) fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, kind, actor, payload, at FROM events
             WHERE substr(kind, 1, 6) = 'dream.'
               AND (?1 IS NULL OR json_extract(payload, '$.run_id') = ?1)
             ORDER BY at DESC, id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![run_id, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, kind, actor, payload, at) = row?;
            let payload = match payload {
                Some(s) => serde_json::from_str(&s)
                    .with_context(|| format!("decode event payload for id {id}"))?,
                None => serde_json::Value::Null,
            };
            out.push(crate::backend::Event {
                id,
                kind,
                actor,
                payload,
                at,
            });
        }
        Ok(out)
    }

    /// `/api/stats` 计数聚合（M7-T2）：**单条语句**——标量子查询收拢三个
    /// COUNT 与两个 `json_group_object` 动态 pivot（分布 = GROUP BY 后
    /// 聚成 JSON 对象；空表聚合为 NULL，COALESCE 回 `'{}'`）。分布键序
    /// 由 [`count_pairs`] 在 Rust 侧归一为 key 升序。
    pub(crate) fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        let conn = self.inner.conn.lock().unwrap();
        let (total, by_type, by_status, transcripts, vectors): (i64, String, String, i64, i64) =
            conn.query_row(
                "SELECT
               (SELECT COUNT(*) FROM memories),
               (SELECT COALESCE(json_group_object(k, n), '{}')
                FROM (SELECT type AS k, COUNT(*) AS n FROM memories GROUP BY type)),
               (SELECT COALESCE(json_group_object(k, n), '{}')
                FROM (SELECT status AS k, COUNT(*) AS n FROM memories GROUP BY status)),
               (SELECT COUNT(*) FROM transcripts),
               (SELECT COUNT(*) FROM mem_vec)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )?;
        Ok(StatsCounts {
            memories_total: u64::try_from(total).context("memories count overflow")?,
            memories_by_type: count_pairs(&by_type)?,
            memories_by_status: count_pairs(&by_status)?,
            transcripts: u64::try_from(transcripts).context("transcripts count overflow")?,
            vectors: u64::try_from(vectors).context("vectors count overflow")?,
        })
    }

    /// `/api/stats` 的 dream 段回放（M7-T2）：逐 kind 取最新一条 payload
    /// （`at DESC, id ASC` 同 [`Self::list_recent_events`] 的确定性次序；
    /// kind 集由调用方给定且恒小，逐条 LIMIT 1 即原生且线性）。
    pub(crate) fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut out = Vec::with_capacity(kinds.len());
        for kind in kinds {
            let payload: Option<String> = conn
                .query_row(
                    "SELECT payload FROM events WHERE kind = ?1
                     ORDER BY at DESC, id ASC LIMIT 1",
                    params![kind],
                    |r| r.get(0),
                )
                .optional()?;
            let v = match payload {
                Some(s) => Some(
                    serde_json::from_str(&s)
                        .with_context(|| format!("decode event payload for kind {kind}"))?,
                ),
                None => None,
            };
            out.push((kind.clone(), v));
        }
        Ok(out)
    }

    /// 用 `VACUUM INTO` 导出独立快照（M6-B2 原子写，R-M6-2：临时名 +
    /// rename 两步）：先落 `<dst>.tmp` 再 rename 到 `dst`——强退/断电至多
    /// 留下 .tmp 残留（下一轮快照覆盖 + 启动清扫），正式名要么完整要么
    /// 不存在，恢复侧只认正式名。临时名已存在时先删除（`VACUUM INTO`
    /// 拒绝覆盖已存在文件）；父目录缺失时先创建；rename 同目录内原子
    /// 替换既有正式名。
    pub(crate) fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create snapshot dir {}", parent.display()))?;
            }
        }
        let tmp = crate::snapshot_tmp_path(dst);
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

/// async 数据面桥接：每个 trait 方法克隆句柄（廉价，Arc 共享连接）并把
/// 参数转为 owned 后移进阻塞线程池执行同步 DAO——语义与同步方法逐字
/// 相同（同一函数体），仅执行线程不同。
#[async_trait::async_trait]
impl StoreBackend for SqliteStore {
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        let store = self.clone();
        let m = m.clone();
        on_blocking_pool(move || store.add_memory(&m)).await
    }

    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_memory(&id)).await
    }

    async fn get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_memory_quiet(&id)).await
    }

    /// （M57 Part B）as-of 历史读（trait 面）：转发同步实现
    /// [`SqliteStore::get_memory_as_of`]（含当前行 quiet 语义契约）。
    async fn get_memory_as_of(
        &self,
        id: &str,
        at: &str,
    ) -> anyhow::Result<Option<(Memory, Option<i64>)>> {
        let store = self.clone();
        let id = id.to_string();
        let at = at.to_string();
        on_blocking_pool(move || store.get_memory_as_of(&id, &at)).await
    }

    async fn touch_accessed(&self, ids: &[String]) -> anyhow::Result<()> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.touch_accessed(&ids)).await
    }

    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let id = id.to_string();
        let m = m.clone();
        let actor = actor.to_string();
        let reason = reason.to_string();
        on_blocking_pool(move || store.update_memory(&id, &m, &actor, &reason)).await
    }

    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        let reason = reason.to_string();
        on_blocking_pool(move || store.set_status(&id, status, &actor, &reason)).await
    }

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
        StoreBackend::list_memories_ranged(
            self, type_, status, scope, not_type, not_scope, None, None, false, limit, offset,
        )
        .await
    }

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
        let store = self.clone();
        let type_ = type_.map(|t| t.to_vec());
        let status = status.cloned();
        let scope = scope.map(|s| s.to_vec());
        let not_type = not_type.map(|t| t.to_vec());
        let not_scope = not_scope.map(|s| s.to_vec());
        let view = view.clone();
        on_blocking_pool(move || {
            store.list_memories_visible(
                type_.as_deref(),
                status.as_ref(),
                scope.as_deref(),
                not_type.as_deref(),
                not_scope.as_deref(),
                &view,
                limit,
                offset,
            )
        })
        .await
    }

    /// 时间区间列表（M13，trait 面）：既有过滤栈与 created_at 闭区间的
    /// AND 组合下推进 WHERE（同步实现 [`SqliteStore::list_memories_ranged`]
    /// 的语义契约）；view/range 为 None 时对应谓词不参与；exclude_expired
    /// （M85，R-M85-2）true = 滤 TTL 过期行（缺省调用面传 false 零漂移）。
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
        let store = self.clone();
        let type_ = type_.map(|t| t.to_vec());
        let status = status.cloned();
        let scope = scope.map(|s| s.to_vec());
        let not_type = not_type.map(|t| t.to_vec());
        let not_scope = not_scope.map(|s| s.to_vec());
        let view = view.cloned();
        let range = range.cloned();
        on_blocking_pool(move || {
            store.list_memories_ranged(
                type_.as_deref(),
                status.as_ref(),
                scope.as_deref(),
                not_type.as_deref(),
                not_scope.as_deref(),
                view.as_ref(),
                range.as_ref(),
                exclude_expired,
                limit,
                offset,
            )
        })
        .await
    }

    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.list_versions(&id)).await
    }

    /// （M85，快审 F5）TTL 门：EXISTS 走 v21 部分索引（O(1)）。
    async fn has_ttl_memories(&self) -> anyhow::Result<bool> {
        let store = self.clone();
        on_blocking_pool(move || {
            store
                .inner
                .conn
                .lock()
                .unwrap()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM memories WHERE expires_at IS NOT NULL)",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .context("check ttl memories presence")
        })
        .await
    }

    // ---- M96 T2：prospective 四原语 trait 面（blocking 池桥接） ----

    /// （M96 T2）到期候选批（trait 契约见
    /// [`StoreBackend::list_due_triggers`]）。
    async fn list_due_triggers(&self, now: &str, batch: u32) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let now = now.to_string();
        on_blocking_pool(move || store.list_due_triggers(&now, batch)).await
    }

    /// （M96 T2）fire 单事务（trait 契约见
    /// [`StoreBackend::fire_due_triggers`]）。
    async fn fire_due_triggers(&self, ids: &[String], now: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let ids = ids.to_vec();
        let now = now.to_string();
        on_blocking_pool(move || store.fire_due_triggers(&ids, &now)).await
    }

    /// （M96 T2）ack 消费确认（trait 契约见 [`StoreBackend::ack_trigger`]）。
    async fn ack_trigger(&self, id: &str, actor: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.ack_trigger(&id, &actor)).await
    }

    /// （M96 T2）stats 两键（trait 契约见
    /// [`StoreBackend::prospective_stats`]）。
    async fn prospective_stats(&self, now: &str) -> anyhow::Result<(u64, u64)> {
        let store = self.clone();
        let now = now.to_string();
        on_blocking_pool(move || store.prospective_stats(&now)).await
    }

    /// （M96 T7）到期目录批（trait 契约见
    /// [`StoreBackend::list_fired_triggers`]）。
    async fn list_fired_triggers(
        &self,
        now: &str,
        window_secs: u64,
        scope: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let now = now.to_string();
        let scope = scope.map(str::to_string);
        on_blocking_pool(move || {
            store.list_fired_triggers(&now, window_secs, scope.as_deref(), limit)
        })
        .await
    }

    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.rollback_memory(&id, version_no, &actor)).await
    }

    async fn propose_memory_edit(
        &self,
        target_id: &str,
        patch: &ProposalPatch,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let target_id = target_id.to_string();
        let patch = patch.clone();
        on_blocking_pool(move || store.propose_memory_edit(&target_id, &patch)).await
    }

    async fn propose_memory_deprecation(
        &self,
        target_id: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let target_id = target_id.to_string();
        let reason = reason.to_string();
        on_blocking_pool(move || store.propose_memory_deprecation(&target_id, &reason)).await
    }

    async fn apply_memory_proposal(
        &self,
        proposal_id: &str,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory> {
        let store = self.clone();
        let proposal_id = proposal_id.to_string();
        let actor = actor.to_string();
        let reason = reason.to_string();
        on_blocking_pool(move || store.apply_memory_proposal(&proposal_id, &actor, &reason)).await
    }

    async fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
        let store = self.clone();
        let t = t.clone();
        on_blocking_pool(move || store.upsert_transcript(&t)).await
    }

    async fn upsert_transcript_tristate(
        &self,
        t: &NewTranscript,
    ) -> anyhow::Result<TranscriptUpsert> {
        self.upsert_transcript_tristate_timed(t, None).await
    }

    async fn upsert_transcript_tristate_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> anyhow::Result<TranscriptUpsert> {
        let store = self.clone();
        let t = t.clone();
        let at = at.map(str::to_string);
        on_blocking_pool(move || store.upsert_transcript_tristate(&t, at.as_deref())).await
    }

    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_transcript(&id)).await
    }

    async fn latest_transcript_for(
        &self,
        owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<Option<TranscriptRecord>> {
        let store = self.clone();
        let (owner, machine, session_id) = (
            owner.to_string(),
            machine.to_string(),
            session_id.to_string(),
        );
        on_blocking_pool(move || store.latest_transcript_for(&owner, &machine, &session_id)).await
    }

    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
        include_untrusted: bool,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let after_id = after_id.map(str::to_string);
        on_blocking_pool(move || {
            store.unprocessed_transcripts(after_id.as_deref(), limit, include_untrusted)
        })
        .await
    }

    async fn transcript_owners(&self) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        on_blocking_pool(move || store.transcript_owners()).await
    }

    /// （M83）trait [`StoreBackend::purge_expired_transcripts`] 桥接。
    async fn purge_expired_transcripts(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        let store = self.clone();
        let (days, batch, now) = (retention_days, batch, now_rfc3339.to_string());
        on_blocking_pool(move || store.purge_expired_transcripts(days, batch, &now)).await
    }

    /// （M91 T6）trait [`StoreBackend::purge_expired_transcripts_ids`] 桥接。
    async fn purge_expired_transcripts_ids(
        &self,
        retention_days: u32,
        batch: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let (days, batch, now) = (retention_days, batch, now_rfc3339.to_string());
        on_blocking_pool(move || store.purge_expired_transcripts_ids(days, batch, &now)).await
    }

    /// （M83）trait [`StoreBackend::count_expired_transcripts`] 桥接。
    async fn count_expired_transcripts(
        &self,
        retention_days: u32,
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        let store = self.clone();
        let (days, now) = (retention_days, now_rfc3339.to_string());
        on_blocking_pool(move || store.count_expired_transcripts(days, &now)).await
    }

    /// （M93 T10）trait [`StoreBackend::tombstone_transcript_sessions`]
    /// 桥接（R-M93-5：docs 摄取孤儿清理的行级清空面）。
    async fn tombstone_transcript_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<u64> {
        let store = self.clone();
        let (owner, machine) = (owner.to_string(), machine.to_string());
        let (sids, now) = (session_ids.to_vec(), now_rfc3339.to_string());
        on_blocking_pool(move || store.tombstone_transcript_sessions(&owner, &machine, &sids, &now))
            .await
    }

    /// （M56，spec §1）per-user 导出投影：同步实现
    /// [`SqliteStore::export_user_data`] 的语义契约（trait 文档同语义）。
    async fn export_user_data(&self, username: &str) -> anyhow::Result<ExportBundle> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.export_user_data(&username)).await
    }

    /// （M56，spec §2）分层抹除：同步实现
    /// [`SqliteStore::purge_user_data`] 的语义契约（trait 文档同语义）。
    async fn purge_user_data(
        &self,
        username: &str,
        scope: PurgeScope,
        operator: &str,
    ) -> anyhow::Result<PurgeCounts> {
        let store = self.clone();
        let username = username.to_string();
        let operator = operator.to_string();
        on_blocking_pool(move || store.purge_user_data(&username, scope, &operator)).await
    }

    async fn random_active_episodic(&self, n: u32) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        on_blocking_pool(move || store.random_active_episodic(n)).await
    }

    async fn recent_active_episodic(&self, limit: u32) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        on_blocking_pool(move || store.recent_active_episodic(limit)).await
    }

    async fn stale_memories(
        &self,
        older_than_days: u64,
        after: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let after = after.map(str::to_string);
        on_blocking_pool(move || store.stale_memories(older_than_days, after.as_deref(), limit))
            .await
    }

    async fn adjust_confidence(&self, id: &str, new_v: f64) -> anyhow::Result<Memory> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.adjust_confidence(&id, new_v)).await
    }

    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>> {
        let store = self.clone();
        let key = key.to_string();
        on_blocking_pool(move || store.get_dream_state(&key)).await
    }

    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let key = key.to_string();
        let value = value.to_string();
        on_blocking_pool(move || store.set_dream_state(&key, &value)).await
    }

    /// L0 输入窗口（M13-TB，trait 面；M18 Task 4 带 owner）：同步实现
    /// [`SqliteStore::recent_session_transcripts`] 的语义契约。
    async fn recent_session_transcripts(
        &self,
        owner: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let owner = owner.to_string();
        on_blocking_pool(move || store.recent_session_transcripts(&owner, limit)).await
    }

    /// （M53，spec §13）transcripts 列表/检索：同步实现
    /// [`SqliteStore::list_transcripts`] 的语义契约。
    async fn list_transcripts(
        &self,
        filter: &TranscriptFilter,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<TranscriptSummary>> {
        let store = self.clone();
        let filter = filter.clone();
        on_blocking_pool(move || store.list_transcripts(&filter, limit, offset)).await
    }

    async fn get_gen_cache(&self, cache_key: &str) -> anyhow::Result<Option<GenCacheRow>> {
        let store = self.clone();
        let cache_key = cache_key.to_string();
        on_blocking_pool(move || store.get_gen_cache(&cache_key)).await
    }

    async fn set_gen_cache(
        &self,
        cache_key: &str,
        payload: &str,
        fingerprint: &str,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let cache_key = cache_key.to_string();
        let payload = payload.to_string();
        let fingerprint = fingerprint.to_string();
        on_blocking_pool(move || store.set_gen_cache(&cache_key, &payload, &fingerprint)).await
    }

    async fn list_acl(&self) -> anyhow::Result<Vec<AclRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_acl()).await
    }

    async fn set_acl(&self, scope: &str, user: &str, role: Role) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.set_acl(&scope, &user, role)).await
    }

    async fn delete_acl(&self, scope: &str, user: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.delete_acl(&scope, &user)).await
    }

    // ---- M44（spec Part C）：project_team DAO trait 桥（阻塞池转发，同 ACL 先例） ----

    async fn list_project_team(&self) -> anyhow::Result<Vec<ProjectTeamRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_project_team()).await
    }

    async fn set_project_team(&self, project: &str, team: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let project = project.to_string();
        let team = team.to_string();
        on_blocking_pool(move || store.set_project_team(&project, &team)).await
    }

    async fn delete_project_team(&self, project: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let project = project.to_string();
        on_blocking_pool(move || store.delete_project_team(&project)).await
    }

    // ---- M48(spec §1):team_members + scope_meta DAO trait 桥(阻塞池转发,同 project_team 先例) ----

    async fn list_team_members(&self) -> anyhow::Result<Vec<TeamMemberRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_team_members()).await
    }

    async fn upsert_team_member(&self, team: &str, user: &str, role: Role) -> anyhow::Result<()> {
        let store = self.clone();
        let team = team.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.upsert_team_member(&team, &user, role)).await
    }

    async fn delete_team_member(&self, team: &str, user: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let team = team.to_string();
        let user = user.to_string();
        on_blocking_pool(move || store.delete_team_member(&team, &user)).await
    }

    async fn list_scope_meta(&self) -> anyhow::Result<Vec<ScopeMetaRow>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_scope_meta()).await
    }

    async fn upsert_scope_meta(
        &self,
        scope: &str,
        visibility: Visibility,
        note: Option<&str>,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        let note = note.map(str::to_string);
        on_blocking_pool(move || store.upsert_scope_meta(&scope, visibility, note.as_deref())).await
    }

    async fn delete_scope_meta(&self, scope: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let scope = scope.to_string();
        on_blocking_pool(move || store.delete_scope_meta(&scope)).await
    }

    // ---- M15：users DAO trait 桥（阻塞池转发，同 ACL 先例） ----

    async fn find_user_by_token_hash(
        &self,
        token_hash: &str,
    ) -> anyhow::Result<Option<UserRecord>> {
        let store = self.clone();
        let token_hash = token_hash.to_string();
        on_blocking_pool(move || store.find_user_by_token_hash(&token_hash)).await
    }

    async fn get_user(&self, username: &str) -> anyhow::Result<Option<UserRecord>> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.get_user(&username)).await
    }

    async fn list_users(&self) -> anyhow::Result<Vec<UserRecord>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_users()).await
    }

    async fn create_user(
        &self,
        username: &str,
        token_hash: &str,
        is_admin: bool,
        expires_at: Option<&str>,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let username = username.to_string();
        let token_hash = token_hash.to_string();
        let expires_at = expires_at.map(str::to_string);
        on_blocking_pool(move || {
            store.create_user(&username, &token_hash, is_admin, expires_at.as_deref())
        })
        .await
    }

    async fn issue_token(
        &self,
        username: &str,
        token_hash: &str,
        label: &str,
        expires_at: Option<&str>,
    ) -> anyhow::Result<i64> {
        let store = self.clone();
        let username = username.to_string();
        let token_hash = token_hash.to_string();
        let label = label.to_string();
        let expires_at = expires_at.map(str::to_string);
        on_blocking_pool(move || {
            store.issue_token(&username, &token_hash, &label, expires_at.as_deref())
        })
        .await
    }

    async fn list_tokens(&self, username: &str) -> anyhow::Result<Vec<TokenRecord>> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.list_tokens(&username)).await
    }

    async fn revoke_token(&self, username: &str, id: i64) -> anyhow::Result<u64> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.revoke_token(&username, id)).await
    }

    async fn revoke_all_tokens(&self, username: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.revoke_all_tokens(&username)).await
    }

    async fn reset_user_token(&self, username: &str, token_hash: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let username = username.to_string();
        let token_hash = token_hash.to_string();
        on_blocking_pool(move || store.reset_user_token(&username, &token_hash)).await
    }

    async fn set_user_admin(&self, username: &str, is_admin: bool) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.set_user_admin(&username, is_admin)).await
    }

    async fn update_user_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        email: Option<&str>,
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        let display_name = display_name.map(str::to_string);
        let email = email.map(str::to_string);
        on_blocking_pool(move || {
            store.update_user_profile(&username, display_name.as_deref(), email.as_deref())
        })
        .await
    }

    async fn set_user_disabled(&self, username: &str, disabled: bool) -> anyhow::Result<()> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.set_user_disabled(&username, disabled)).await
    }

    async fn delete_user_cascade(&self, username: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.delete_user_cascade(&username)).await
    }

    async fn count_admin_users(&self) -> anyhow::Result<u64> {
        let store = self.clone();
        on_blocking_pool(move || store.count_admin_users()).await
    }

    async fn disable_user_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.disable_user_guard_last_admin(&username)).await
    }

    async fn delete_user_cascade_guard_last_admin(&self, username: &str) -> anyhow::Result<bool> {
        let store = self.clone();
        let username = username.to_string();
        on_blocking_pool(move || store.delete_user_cascade_guard_last_admin(&username)).await
    }

    // ---- M46：handoffs DAO trait 桥（阻塞池转发，同 users 先例） ----

    async fn create_handoff(&self, h: &NewHandoff) -> anyhow::Result<HandoffRecord> {
        let store = self.clone();
        let h = h.clone();
        on_blocking_pool(move || store.create_handoff(&h)).await
    }

    async fn get_handoff(&self, id: &str) -> anyhow::Result<Option<HandoffRecord>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_handoff(&id)).await
    }

    async fn list_handoffs(
        &self,
        user: &str,
        direction: &str,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let store = self.clone();
        let user = user.to_string();
        let direction = direction.to_string();
        let statuses = statuses.to_vec();
        on_blocking_pool(move || store.list_handoffs(&user, &direction, &statuses)).await
    }

    async fn list_handoffs_all(
        &self,
        statuses: &[HandoffStatus],
    ) -> anyhow::Result<Vec<HandoffRecord>> {
        let store = self.clone();
        let statuses = statuses.to_vec();
        on_blocking_pool(move || store.list_handoffs_all(&statuses)).await
    }

    async fn set_handoff_status(
        &self,
        id: &str,
        to: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let store = self.clone();
        let id = id.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.set_handoff_status(&id, to, &actor)).await
    }

    async fn redirect_handoff(
        &self,
        id: &str,
        new_to_user: &str,
        expect_status: HandoffStatus,
        actor: &str,
    ) -> anyhow::Result<HandoffRecord> {
        let store = self.clone();
        let id = id.to_string();
        let new_to_user = new_to_user.to_string();
        let actor = actor.to_string();
        on_blocking_pool(move || store.redirect_handoff(&id, &new_to_user, expect_status, &actor))
            .await
    }

    async fn handoff_reachable(
        &self,
        to_user: &str,
        row_owner: &str,
        machine: &str,
        session_id: &str,
    ) -> anyhow::Result<bool> {
        let store = self.clone();
        let to_user = to_user.to_string();
        let row_owner = row_owner.to_string();
        let machine = machine.to_string();
        let session_id = session_id.to_string();
        on_blocking_pool(move || {
            store.handoff_reachable(&to_user, &row_owner, &machine, &session_id)
        })
        .await
    }

    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()> {
        let store = self.clone();
        let memory_id = memory_id.to_string();
        let vec = vec.to_vec();
        on_blocking_pool(move || store.upsert_vector(&memory_id, dim, &vec)).await
    }

    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        let store = self.clone();
        on_blocking_pool(move || store.get_all_vectors()).await
    }

    async fn vectors_for(&self, ids: &[String]) -> anyhow::Result<Vec<(String, Vec<f32>)>> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.vectors_for(&ids)).await
    }

    async fn knn(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        let store = self.clone();
        let query_vec = query_vec.to_vec();
        let filter = filter.clone();
        on_blocking_pool(move || store.knn(&query_vec, k, &filter)).await
    }

    /// 带时间区间的 KNN（M13，trait 面）：created_at 闭区间并入逐候选
    /// 行判定（同步实现 [`SqliteStore::knn_ranged`] 的语义契约）；
    /// range = None 时与 [`StoreBackend::knn`] 同语义。
    async fn knn_ranged(
        &self,
        query_vec: &[f32],
        k: usize,
        filter: &crate::backend::KnnFilter,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        let store = self.clone();
        let query_vec = query_vec.to_vec();
        let filter = filter.clone();
        let range = range.cloned();
        on_blocking_pool(move || store.knn_ranged(&query_vec, k, &filter, range.as_ref())).await
    }

    // ---- M91 T1：transcripts 段向量三方法（阻塞池转发，同向量 DAO 先例） ----

    async fn transcript_upsert_vec(
        &self,
        transcript_id: &str,
        embedding: &[f32],
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let transcript_id = transcript_id.to_string();
        let embedding = embedding.to_vec();
        on_blocking_pool(move || store.transcript_upsert_vec(&transcript_id, &embedding)).await
    }

    async fn transcript_delete_vec(&self, ids: &[&str]) -> anyhow::Result<()> {
        let store = self.clone();
        let ids = ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        on_blocking_pool(move || {
            store.transcript_delete_vec(&ids.iter().map(String::as_str).collect::<Vec<_>>())
        })
        .await
    }

    async fn transcript_knn(
        &self,
        qvec: &[f32],
        k: usize,
        owner: &str,
        range: Option<&TimeRange>,
    ) -> anyhow::Result<Vec<(String, f32)>> {
        let store = self.clone();
        let qvec = qvec.to_vec();
        let owner = owner.to_string();
        let range = range.cloned();
        on_blocking_pool(move || store.transcript_knn(&qvec, k, &owner, range.as_ref())).await
    }

    /// （M91 T3）段行批量回填（阻塞池转发，同 DAO 先例）。
    async fn get_transcripts_by_ids(
        &self,
        ids: &[String],
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.get_transcripts_by_ids(&ids)).await
    }

    /// （M91 T5）段邻查（阻塞池转发，同 DAO 先例）。
    async fn transcript_neighbors(
        &self,
        seg_session_id: &str,
        owner: &str,
        machine: &str,
        adjacent: usize,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let seg = seg_session_id.to_string();
        let owner = owner.to_string();
        let machine = machine.to_string();
        on_blocking_pool(move || store.transcript_neighbors(&seg, &owner, &machine, adjacent)).await
    }

    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        on_blocking_pool(move || store.memories_without_vector(limit)).await
    }

    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let prefix = prefix.to_string();
        on_blocking_pool(move || store.memories_by_source(&prefix)).await
    }

    async fn memories_by_source_prefix(&self, prefix: &str) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let prefix = prefix.to_string();
        on_blocking_pool(move || store.memories_by_source_prefix(&prefix)).await
    }

    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        let store = self.clone();
        let e = e.clone();
        on_blocking_pool(move || store.append_event(&e)).await
    }

    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_recent_events(limit)).await
    }

    async fn stats_counts(&self) -> anyhow::Result<StatsCounts> {
        let store = self.clone();
        on_blocking_pool(move || store.stats_counts()).await
    }

    async fn latest_event_payloads(
        &self,
        kinds: &[String],
    ) -> anyhow::Result<Vec<(String, Option<serde_json::Value>)>> {
        let store = self.clone();
        let kinds = kinds.to_vec();
        on_blocking_pool(move || store.latest_event_payloads(&kinds)).await
    }

    /// M30-T6：按 kind 的最近事件桥接（`/review` 观测段读取口）。
    async fn list_events_by_kind(
        &self,
        kind: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let store = self.clone();
        let kind = kind.to_string();
        on_blocking_pool(move || store.list_events_by_kind(&kind, limit)).await
    }

    /// M86 A4：dream runs 读取口桥接（`GET /api/dream/runs` 两路由）。
    async fn list_dream_run_events(
        &self,
        run_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let store = self.clone();
        let run_id = run_id.map(str::to_string);
        on_blocking_pool(move || store.list_dream_run_events(run_id.as_deref(), limit)).await
    }

    // ---- M64：webhooks 六法桥接（spec 2026-11-27，v19）----

    async fn create_webhook(
        &self,
        url: &str,
        secret: &str,
        kinds: &[String],
    ) -> anyhow::Result<crate::backend::WebhookRecord> {
        let store = self.clone();
        let url = url.to_string();
        let secret = secret.to_string();
        let kinds = kinds.to_vec();
        on_blocking_pool(move || store.create_webhook(&url, &secret, &kinds)).await
    }

    async fn list_webhooks(&self) -> anyhow::Result<Vec<crate::backend::WebhookRecord>> {
        let store = self.clone();
        on_blocking_pool(move || store.list_webhooks()).await
    }

    async fn update_webhook(
        &self,
        id: &str,
        url: Option<&str>,
        kinds: Option<&[String]>,
        enabled: Option<bool>,
    ) -> anyhow::Result<Option<crate::backend::WebhookRecord>> {
        let store = self.clone();
        let id = id.to_string();
        let url = url.map(str::to_string);
        let kinds = kinds.map(|k| k.to_vec());
        on_blocking_pool(move || {
            store.update_webhook(&id, url.as_deref(), kinds.as_deref(), enabled)
        })
        .await
    }

    async fn delete_webhook(&self, id: &str) -> anyhow::Result<bool> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.delete_webhook(&id)).await
    }

    async fn set_webhook_cursor(&self, id: &str, last_delivered_id: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let id = id.to_string();
        let cursor = last_delivered_id.to_string();
        on_blocking_pool(move || store.set_webhook_cursor(&id, &cursor)).await
    }

    // ---- M86：conflicts 矛盾裁决表三法桥接（v22 表） ----

    async fn insert_conflict(&self, c: &NewConflict) -> anyhow::Result<ConflictRecord> {
        let store = self.clone();
        let c = c.clone();
        on_blocking_pool(move || store.insert_conflict(&c)).await
    }

    async fn list_conflicts(
        &self,
        owner: Option<&str>,
        statuses: &[ConflictStatus],
        limit: u32,
    ) -> anyhow::Result<Vec<ConflictRecord>> {
        let store = self.clone();
        let owner = owner.map(str::to_string);
        let statuses = statuses.to_vec();
        on_blocking_pool(move || store.list_conflicts(owner.as_deref(), &statuses, limit)).await
    }

    async fn get_conflict(&self, id: &str) -> anyhow::Result<Option<ConflictRecord>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_conflict(&id)).await
    }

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
        let store = self.clone();
        let id = id.to_string();
        let resolution = resolution.to_string();
        let actor = actor.to_string();
        let abandon = abandon.to_vec();
        let restore = restore.to_vec();
        let reason = reason.to_string();
        on_blocking_pool(move || {
            store.resolve_conflict(&id, to, &resolution, &actor, &abandon, &restore, &reason)
        })
        .await
    }

    async fn list_events_since(
        &self,
        after_id: &str,
        limit: u32,
    ) -> anyhow::Result<Vec<crate::backend::Event>> {
        let store = self.clone();
        let after_id = after_id.to_string();
        on_blocking_pool(move || store.list_events_since(&after_id, limit)).await
    }

    async fn delete_dream_state(&self, key: &str) -> anyhow::Result<()> {
        let store = self.clone();
        let key = key.to_string();
        on_blocking_pool(move || {
            let conn = store.inner.conn.lock().unwrap();
            conn.execute("DELETE FROM dream_state WHERE key = ?1", params![key])?;
            Ok(())
        })
        .await
    }

    /// （M93 T10）trait [`StoreBackend::list_dream_state_prefix`] 桥接。
    async fn list_dream_state_prefix(&self, prefix: &str) -> anyhow::Result<Vec<(String, String)>> {
        let store = self.clone();
        let prefix = prefix.to_string();
        on_blocking_pool(move || {
            let conn = store.inner.conn.lock().unwrap();
            // 定长截取等值（substr 按字符计数，UTF-8 边界唯一性下与
            // 字节前缀等价）——不走 LIKE：键含文件路径，`%`/`_` 是合法
            // 文件名字符，通配域会误配
            let mut stmt = conn.prepare(
                "SELECT key, value FROM dream_state
                 WHERE substr(key, 1, length(?1)) = ?1
                 ORDER BY key ASC",
            )?;
            let rows = stmt
                .query_map(params![prefix], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
    }

    /// M23（spec §12.19）：by ids 批查桥接（图谱面节点元数据装配）。
    async fn memories_by_ids(&self, ids: &[String]) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.memories_by_ids(&ids)).await
    }

    // ---- M21（spec §12.17）：memory_edges 三法桥接 ----

    async fn edges_for(&self, ids: &[String], hops: u32) -> anyhow::Result<Vec<Edge>> {
        let store = self.clone();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.edges_for(&ids, hops)).await
    }
    async fn replace_edges(&self, src_id: &str, edges: &[NewEdge]) -> anyhow::Result<()> {
        let store = self.clone();
        let src_id = src_id.to_string();
        let edges = edges.to_vec();
        on_blocking_pool(move || store.replace_edges(&src_id, &edges)).await
    }

    async fn delete_edges_touching(&self, id: &str) -> anyhow::Result<u64> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.delete_edges_touching(&id)).await
    }

    // ---- M46（spec 2026-11-24）：实体图谱四法桥接 ----

    async fn upsert_entity(
        &self,
        name: &str,
        scope: &str,
        type_: Option<&str>,
    ) -> anyhow::Result<String> {
        let store = self.clone();
        let name = name.to_string();
        let scope = scope.to_string();
        let type_ = type_.map(str::to_string);
        on_blocking_pool(move || store.upsert_entity(&name, &scope, type_.as_deref())).await
    }

    async fn entities_for(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<Entity>> {
        let store = self.clone();
        let scope = scope.to_string();
        let names = names.map(<[String]>::to_vec);
        on_blocking_pool(move || store.entities_for(&scope, names.as_deref())).await
    }

    /// M93 T6（M89-F4）：by ids 批查桥接（实体邻域装配精取）。trait 面
    /// `&[&str]` 借用集在此转持有（blocking pool 闭包 `'static` 界——
    /// `memories_by_ids` 桥接 `ids.to_vec()` 同款一次性成本）。
    async fn entities_by_ids(&self, scope: &str, ids: &[&str]) -> anyhow::Result<Vec<Entity>> {
        let store = self.clone();
        let scope = scope.to_string();
        let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        on_blocking_pool(move || store.entities_by_ids(&scope, &ids)).await
    }

    async fn insert_relation(
        &self,
        src_id: &str,
        dst_id: &str,
        predicate: &str,
        source_memory_id: &str,
        scope: &str,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let src_id = src_id.to_string();
        let dst_id = dst_id.to_string();
        let predicate = predicate.to_string();
        let source_memory_id = source_memory_id.to_string();
        let scope = scope.to_string();
        on_blocking_pool(move || {
            store.insert_relation(&src_id, &dst_id, &predicate, &source_memory_id, &scope)
        })
        .await
    }

    async fn relations_from_entities(
        &self,
        scope: &str,
        ids: &[String],
        hops: u32,
    ) -> anyhow::Result<Vec<Relation>> {
        let store = self.clone();
        let scope = scope.to_string();
        let ids = ids.to_vec();
        on_blocking_pool(move || store.relations_from_entities(&scope, &ids, hops)).await
    }

    // ---- M57 Part A（spec 2026-11-27 R-M57-3）：entity_aliases 三法桥接 ----

    async fn link_entity_alias(
        &self,
        canonical_id: &str,
        alias: &str,
        scope: &str,
        source: &str,
    ) -> anyhow::Result<()> {
        let store = self.clone();
        let canonical_id = canonical_id.to_string();
        let alias = alias.to_string();
        let scope = scope.to_string();
        let source = source.to_string();
        on_blocking_pool(move || store.link_entity_alias(&canonical_id, &alias, &scope, &source))
            .await
    }

    async fn resolve_entity_alias(
        &self,
        alias: &str,
        scope: &str,
    ) -> anyhow::Result<Option<String>> {
        let store = self.clone();
        let alias = alias.to_string();
        let scope = scope.to_string();
        on_blocking_pool(move || store.resolve_entity_alias(&alias, &scope)).await
    }

    async fn list_entity_aliases(
        &self,
        scope: &str,
        names: Option<&[String]>,
    ) -> anyhow::Result<Vec<(String, String)>> {
        let store = self.clone();
        let scope = scope.to_string();
        let names = names.map(<[String]>::to_vec);
        on_blocking_pool(move || store.list_entity_aliases(&scope, names.as_deref())).await
    }

    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        let store = self.clone();
        let dst = dst.to_path_buf();
        on_blocking_pool(move || store.snapshot_to(&dst)).await
    }

    /// sqlite 后端标识（M4-B3；M4-C 起为编译期强制覆盖——trait 无默认）。
    fn backend_name(&self) -> &'static str {
        "sqlite"
    }

    /// sqlite 形态 BM25 恒本地 tantivy（M16，spec §12.12-2：SQLite 形态
    /// 零变化）；[`StoreBackend::bm25_search`] 用 trait 默认 `Ok(None)`
    ///（门面回落 [`crate::index::Indexer`]，行为逐字节现状）。
    fn bm25_native(&self) -> bool {
        false
    }
}

/// INSERT 一行记忆并返回带 id/时间戳的 Memory（M51 自 add_memory 抽出
/// 供提案行复用；调用方持锁形态自由——`&Connection` 对 `&Transaction`
/// 皆可，Transaction Deref 到 Connection）。写入列与返回值同 add_memory
/// 旧实现逐字节一致（零漂移）。
pub(crate) fn insert_memory_row(conn: &Connection, m: &NewMemory) -> anyhow::Result<Memory> {
    let id = new_ulid();
    let now = now_rfc3339();
    conn.execute(
        "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
         sources, created_at, modified_at, last_accessed_at, expires_at, trigger_at, fired_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, ?12, ?13, ?14)",
        params![
            id,
            m.type_.as_str(),
            m.scope,
            m.title,
            m.body,
            m.confidence,
            m.status.as_str(),
            serde_json::to_string(&m.tags)?,
            serde_json::to_string(&m.sources)?,
            now,
            now,
            m.expires_at,
            m.trigger_at,
            m.fired_at,
        ],
    )?;
    Ok(Memory {
        id,
        type_: m.type_.clone(),
        scope: m.scope.clone(),
        title: m.title.clone(),
        body: m.body.clone(),
        confidence: m.confidence,
        status: m.status.clone(),
        tags: m.tags.clone(),
        sources: m.sources.clone(),
        created_at: now.clone(),
        modified_at: now,
        last_accessed_at: None,
        expires_at: m.expires_at.clone(),
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
    })
}

/// 事务内读取指定记忆行；不存在返回 None。
fn fetch_memory(conn: &Connection, id: &str) -> anyhow::Result<Option<Memory>> {
    conn.query_row(
        &format!("SELECT {MEMORY_COLS} FROM memories WHERE id = ?1"),
        params![id],
        row_to_memory,
    )
    .optional()
    .map_err(Into::into)
}

/// memory_edges 行 → [`Edge`]（M21；列序与 [`SqliteStore::edges_for`] 的
/// SELECT 对应）。created_at TEXT RFC3339 → `DateTime<Utc>`：自产物解析
/// 必成，坏行按转换错误上抛不静默（fail-closed——边表被外部工具写脏时
/// 炸在读取处，明确报错铁则）。
fn row_to_edge(r: &rusqlite::Row<'_>) -> rusqlite::Result<Edge> {
    let created: String = r.get(4)?;
    let created_at = chrono::DateTime::parse_from_rfc3339(&created)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&chrono::Utc);
    Ok(Edge {
        src_id: r.get(0)?,
        dst_id: r.get(1)?,
        weight: r.get(2)?,
        reason: r.get(3)?,
        created_at,
    })
}

/// entities 行 → [`Entity`]（M46；列序与 [`SqliteStore::entities_for`] 的
/// SELECT 对应）。created_at TEXT RFC3339 → `DateTime<Utc>`：自产物解析
/// 必成，坏行按转换错误上抛不静默（fail-closed，[`row_to_edge`] 同口径）。
fn row_to_entity(r: &rusqlite::Row<'_>) -> rusqlite::Result<Entity> {
    let created: String = r.get(4)?;
    let created_at = chrono::DateTime::parse_from_rfc3339(&created)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&chrono::Utc);
    Ok(Entity {
        id: r.get(0)?,
        name: r.get(1)?,
        scope: r.get(2)?,
        type_: r.get(3)?,
        created_at,
    })
}

/// entity_relations 行 → [`Relation`]（M46；列序与
/// [`SqliteStore::relations_from_entities`] 的 SELECT 对应；created_at
/// 解析口径同 [`row_to_edge`]）。
fn row_to_relation(r: &rusqlite::Row<'_>) -> rusqlite::Result<Relation> {
    let created: String = r.get(5)?;
    let created_at = chrono::DateTime::parse_from_rfc3339(&created)
        .map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(e))
        })?
        .with_timezone(&chrono::Utc);
    Ok(Relation {
        src_id: r.get(0)?,
        dst_id: r.get(1)?,
        predicate: r.get(2)?,
        source_memory_id: r.get(3)?,
        scope: r.get(4)?,
        created_at,
    })
}

/// 批量预取实体 id → scope 映射（M46，[`SqliteStore::insert_relation`]
/// 的三方 scope 校验输入；[`fetch_scope_map`] 的 entities 版——单条 IN
/// 查询防 N+1）。空集空 map。
fn fetch_entity_scope_map(
    conn: &Connection,
    ids: &[&str],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let placeholders = vec!["?"; ids.len()].join(",");
    let sql = format!("SELECT id, scope FROM entities WHERE id IN ({placeholders})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    for row in rows {
        let (id, scope): (String, String) = row?;
        map.insert(id, scope);
    }
    Ok(map)
}

/// 批量预取 id → scope 映射（M21，[`SqliteStore::replace_edges`] 的端点
/// scope 校验输入；单条 `IN` 查询防 N+1）。空集空 map。
fn fetch_scope_map(
    conn: &Connection,
    ids: &[&str],
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let placeholders = vec!["?"; ids.len()].join(",");
    let sql = format!("SELECT id, scope FROM memories WHERE id IN ({placeholders})");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut map = std::collections::HashMap::with_capacity(ids.len());
    for row in rows {
        let (k, v) = row?;
        map.insert(k, v);
    }
    Ok(map)
}

/// 计数分布 JSON 对象（`{k: n}`，[`SqliteStore::stats_counts`] 的 pivot
/// 产物）→ `(k, n)` 序列，key 升序（BTreeMap 归一——与 PG 侧
/// `jsonb_object_agg` 产物同路解析，双后端等价）。
fn count_pairs(json: &str) -> anyhow::Result<Vec<(String, u64)>> {
    let map: std::collections::BTreeMap<String, u64> =
        serde_json::from_str(json).context("decode stats distribution json")?;
    Ok(map.into_iter().collect())
}

/// archived 守卫拒写消息（api 422 body 与既有 handler 文案同形，T-C4）。
/// pub(crate)：pg.rs 复用同一文案，保证跨后端 422 形状一致。
pub(crate) fn illegal_archived_msg(id: &str, target: &str) -> String {
    format!(
        "memory {id} is archived and cannot become {target}; \
         use rollback to a prior version instead"
    )
}

/// 事务内把记忆旧行整体 JSON 快照写入 memory_versions（version_no = 既有最大 + 1）。
fn snapshot_old_version(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    actor: &str,
    reason: &str,
    now: &str,
) -> anyhow::Result<()> {
    let old = fetch_memory(tx, id)?.ok_or_else(|| CoreError::NotFound(format!("memory {id}")))?;
    let version_no: i64 = tx.query_row(
        "SELECT COALESCE(MAX(version_no), 0) + 1 FROM memory_versions WHERE memory_id = ?1",
        params![id],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO memory_versions (memory_id, version_no, snapshot, actor, reason, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            id,
            version_no,
            memory_snapshot_json(&old)?,
            actor,
            reason,
            now
        ],
    )?;
    Ok(())
}

/// 旧行整体 JSON 快照（Memory 无 serde derive，手工构造）。
/// pub(crate)：pg.rs 复用——版本快照 JSON 形状跨后端逐字一致。
pub(crate) fn memory_snapshot_json(m: &Memory) -> anyhow::Result<String> {
    Ok(serde_json::json!({
        "id": m.id,
        "type": m.type_.as_str(),
        "scope": m.scope,
        "title": m.title,
        "body": m.body,
        "confidence": m.confidence,
        "status": m.status.as_str(),
        "tags": m.tags,
        "sources": m.sources,
        "created_at": m.created_at,
        "modified_at": m.modified_at,
        "last_accessed_at": m.last_accessed_at,
    })
    .to_string())
}

/// [`memory_snapshot_json`] 产物的读取形状（rollback 解析用；id/modified_at/
/// last_accessed_at 不参与覆盖，不在此列）。pub(crate)：pg.rs 复用同形解析。
#[derive(serde::Deserialize)]
pub(crate) struct SnapshotRow {
    pub(crate) r#type: String,
    pub(crate) scope: String,
    pub(crate) title: Option<String>,
    pub(crate) body: String,
    pub(crate) confidence: f64,
    pub(crate) status: String,
    pub(crate) tags: Vec<String>,
    pub(crate) sources: Vec<String>,
    pub(crate) created_at: String,
}

/// [`memory_snapshot_json`] 产物的全量读取（M57 as-of 读用）：rollback 的
/// [`SnapshotRow`] 只取 9 字段（id/modified_at/last_accessed_at 不参与
/// 覆盖），as-of 需 12 键全行——独立全解析。必填键缺失或类型不符 →
/// `Invalid`（防脏数据静默成空行）；title / last_accessed_at 为可空键
/// （null 容忍 → None）；tags / sources 缺席容忍为空 Vec。type/status 走
/// `from_str`（坏枚举串 → Invalid）。pub(crate)：pg.rs 复用——跨后端
/// 逐字一致惯例。
pub(crate) fn parse_snapshot_full(s: &str) -> anyhow::Result<Memory> {
    let v: serde_json::Value = serde_json::from_str(s).with_context(|| "快照 JSON 解析失败")?;
    let req = |k: &str| -> anyhow::Result<&str> {
        v.get(k).and_then(serde_json::Value::as_str).ok_or_else(|| {
            anyhow::Error::new(CoreError::Invalid(format!("快照缺必填键或非字符串：`{k}`")))
        })
    };
    Ok(Memory {
        id: req("id")?.to_string(),
        type_: MemoryType::from_str(req("type")?)?,
        scope: req("scope")?.to_string(),
        title: v
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        body: req("body")?.to_string(),
        confidence: v
            .get("confidence")
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| {
                anyhow::Error::new(CoreError::Invalid(
                    "快照缺必填键或非数值：`confidence`".to_string(),
                ))
            })?,
        status: MemoryStatus::from_str(req("status")?)?,
        tags: serde_json::from_value(v.get("tags").cloned().unwrap_or(serde_json::Value::Null))
            .unwrap_or_default(),
        sources: serde_json::from_value(
            v.get("sources").cloned().unwrap_or(serde_json::Value::Null),
        )
        .unwrap_or_default(),
        created_at: req("created_at")?.to_string(),
        modified_at: req("modified_at")?.to_string(),
        last_accessed_at: v
            .get("last_accessed_at")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        expires_at: None,
        // M96：快照 JSON 沿 M85 形态只携 12 键（expires_at 同款不随快照
        // 走）——trigger/fired 是「活」状态非版本化内容，rollback 不还原
        // （触发周期随回滚归零，与 TTL 位随回滚归永续同口径）。
        trigger_at: None,
        fired_at: None,
    })
}

/// 行 → Memory（tags/sources 列为 JSON 字符串；type/status 坏值映射为 CoreError::Invalid）。
fn row_to_memory(r: &rusqlite::Row<'_>) -> rusqlite::Result<Memory> {
    let type_s: String = r.get(1)?;
    let status_s: String = r.get(6)?;
    let tags_s: String = r.get(7)?;
    let sources_s: String = r.get(8)?;
    Ok(Memory {
        id: r.get(0)?,
        type_: MemoryType::from_str(&type_s).map_err(|e| from_sql_conv(1, e))?,
        scope: r.get(2)?,
        title: r.get(3)?,
        body: r.get(4)?,
        confidence: r.get(5)?,
        status: MemoryStatus::from_str(&status_s).map_err(|e| from_sql_conv(6, e))?,
        tags: serde_json::from_str(&tags_s)
            .map_err(|e| from_sql_conv(7, CoreError::Invalid(format!("bad tags json: {e}"))))?,
        sources: serde_json::from_str(&sources_s)
            .map_err(|e| from_sql_conv(8, CoreError::Invalid(format!("bad sources json: {e}"))))?,
        created_at: r.get(9)?,
        modified_at: r.get(10)?,
        last_accessed_at: r.get(11)?,
        expires_at: r.get(12)?,
        trigger_at: r.get(13)?,
        fired_at: r.get(14)?,
    })
}

/// 行 → TranscriptRecord（owner 位列尾，M18 v10 起所有 transcripts
/// SELECT 统一附带；M83 v20 起 purged_at、M86 v22 起 untrusted 再列尾）。
fn row_to_transcript(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptRecord> {
    Ok(TranscriptRecord {
        id: r.get(0)?,
        machine: r.get(1)?,
        project: r.get(2)?,
        session_id: r.get(3)?,
        agent: r.get(4)?,
        content: r.get(5)?,
        at: r.get(6)?,
        owner: r.get(7)?,
        purged_at: r.get(8)?,
        // M86：INTEGER 0/1 → bool（列 NOT NULL DEFAULT 0，无 NULL 面）
        untrusted: r.get::<_, i64>(9)? != 0,
    })
}

/// 把 CoreError 包成 rusqlite 行转换失败错误。
fn from_sql_conv(idx: usize, e: CoreError) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(e))
}

/// 小写 ULID。pub(crate)：pg.rs 复用同一 id 生成口径。
pub(crate) fn new_ulid() -> String {
    ulid::Ulid::new().to_string().to_lowercase()
}

/// events 专用单调 ULID（M64 R-M64-8）：进程级 Mutex 保 `id 字典序 =
/// 插入序`——普通 ULID 同毫秒随机尾部使字典序与插入序无关，拉取游标
/// （`WHERE id > cursor`）会**漏投**同毫秒 id 较小的后插事件（双后端
/// 测试实证）。临界区内 `candidate <= last`（同毫秒随机位偏小 / 时钟
/// 回拨两形态）→ `last + 1`（随机位溢出自然进位到时间位，时间位不
/// 回退）。serve 单写者（M20 守卫）下进程内单调即足够——游标读写闭环
/// 在同进程（调度器 tick）；CLI/测试直写为串行场景天然无并发。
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
fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;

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
        // dims=2：向量用例的最小维度（R-M3-6：dims 在 open 固定）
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
        }
    }

    #[test]
    fn tmp_store_drop_leaves_no_residue() {
        let s = tmp_store();
        s.add_memory(&nm("残留断言")).unwrap();
        let dir = s._dir.path().to_path_buf();
        let db = dir.join("lingtai.db");
        assert!(db.exists(), "前置：库与边车在目录内");
        drop(s);
        assert!(
            !dir.exists(),
            "TmpStore drop 应连带清除库文件与 -wal/-shm 边车（内联 NamedTempFile 路径会漏边车对）"
        );
    }

    #[test]
    fn roundtrip_memory() {
        let s = tmp_store();
        let m = s.add_memory(&nm("会话中敲定 X 方案")).unwrap();
        assert_eq!(m.id.len(), 26); // ULID
        let got = s.get_memory(&m.id).unwrap().unwrap();
        assert_eq!(got.body, "会话中敲定 X 方案");
        assert!(got.last_accessed_at.is_some());
    }

    /// M85（R-M85-1..4，A1 记忆级 TTL）语义总测：带 TTL 过期行从列表
    /// exclude_expired 面隐身 / include 面可见；永续行零漂移；get 单条
    /// 带字段直取（不滤）；归一工具合法/非法双臂；v21 列在基线 DDL
    /// （tmp_store 全新库 = DDL 路径）与迁移路径（低版本库升级）双验。
    #[tokio::test]
    async fn memory_ttl_semantics() {
        let s = tmp_store();
        let past = "2020-01-01T00:00:00Z"; // 已过期（任何现实 now 之前）
        let future = "2099-01-01T00:00:00Z";
        // 三行：过期 / 未到期 / 永续
        let mut expired = nm("过期临时偏好");
        expired.expires_at = Some(crate::backend::normalize_expires_at(past).unwrap());
        let mut live = nm("未到期临时偏好");
        live.expires_at = Some(crate::backend::normalize_expires_at(future).unwrap());
        let forever = nm("永续记忆");
        let e = s.add_memory(&expired).unwrap();
        let l = s.add_memory(&live).unwrap();
        let f = s.add_memory(&forever).unwrap();
        // 写入归一：+08:00 偏移归 UTC Z 定长串（与库内时间列同形）
        assert_eq!(
            l.expires_at.as_deref(),
            Some("2099-01-01T00:00:00.000000000Z"),
            "expires_at 落库归一 UTC Z 纳秒定长"
        );
        // get 单条：带字段直取（TTL = 检索不可见而非不存在）
        let got = s.get_memory(&e.id).unwrap().unwrap();
        assert_eq!(
            got.expires_at.as_deref(),
            Some("2020-01-01T00:00:00.000000000Z")
        );
        // 列表：exclude_expired=true（REST 缺省）→ 过期行隐身
        let vis = s
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
            .unwrap();
        let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
        assert!(!ids.contains(&e.id.as_str()), "过期行 exclude 面隐身");
        assert!(ids.contains(&l.id.as_str()) && ids.contains(&f.id.as_str()));
        // 列表：exclude_expired=false（dream/watch 全量面）→ 全可见（零漂移）
        let all = s
            .list_memories_ranged(None, None, None, None, None, None, None, false, 100, 0)
            .unwrap();
        assert_eq!(all.len(), 3, "全量面不过滤");
        // 归一工具非法臂：非 RFC3339 → Invalid（写入面 fail-fast 400）
        assert!(crate::backend::normalize_expires_at("not-a-time").is_err());
        assert!(
            crate::backend::normalize_expires_at("2099-01-01T00:00:00").is_err(),
            "无时区形态拒绝（与 since/until 同口径）"
        );
    }

    /// M85（R-M85-1）：v20 库升级到 v21 迁移路径——旧行 expires_at 全
    /// NULL（零回填），升级后 exclude 谓词恒过（行为零漂移）。
    #[tokio::test]
    async fn memory_ttl_v20_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lingtai.db");
        // 手建 v20 形态库：基线 DDL 建全表 → 手动降 user_version 到 20
        // 再重开走迁移链（migrate_v21 补列幂等守卫覆盖）。
        {
            let s = SqliteStore::open_with_dims(&path, 2).unwrap();
            s.add_memory(&nm("v20 时代记忆")).unwrap();
            let conn = s.inner.conn.lock().unwrap();
            conn.pragma_update(None, "user_version", 20).unwrap();
        }
        let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
        let ver: i64 = s2
            .inner
            .conn
            .lock()
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        // 链终值随 SCHEMA_VERSION 滚动（M96 v25 起 = 25——v20 库直升链尾，
        // 行为断言不受影响：旧行 expires_at 仍 NULL 恒过）
        assert_eq!(ver, 25, "重开升到链尾（Web UI 起 v24；M96 起 v25）");
        let all = s2
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
            .unwrap();
        assert_eq!(all.len(), 1, "旧行 NULL 恒过（零漂移）");
        assert!(all[0].expires_at.is_none());
    }

    /// M93（T7b，R-M93-7）：真·v20 旧库升级——既有
    /// `memory_ttl_v20_upgrade` 是「版本回拨」合成形态（schema 满建后仅拨
    /// user_version=20，expires_at 列从未真缺），从未覆盖真旧 schema。本
    /// 用例手建真 v20 形态（现基线建全表后拆除 v21/v22 全部增量：TTL 列 +
    /// 部分索引 + untrusted 列 + conflicts 表）+ `user_version=20` → 重开
    /// 走迁移链升级：升到链尾、idx_memories_ttl 在场（migrate_v21 建）、
    /// 既有行零漂移、能写带 TTL 记忆并读回。修复前红于基线 DDL 的
    /// `no such column: expires_at`（open 到不了迁移链——T7b 根因②）。
    #[tokio::test]
    async fn memories_ttl_true_v20_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&path, 2).unwrap();
            s.add_memory(&nm("v20 时代的永续记忆")).unwrap();
            let conn = s.inner.conn.lock().unwrap();
            // 还原真·v20 形态：v21 增量须先 DROP INDEX 再 DROP COLUMN
            //（列在部分索引 WHERE 里，sqlite 拒删且失败原子）+ v22 增量
            conn.execute_batch(
                "DROP INDEX idx_memories_ttl;
                 ALTER TABLE memories DROP COLUMN expires_at;
                 ALTER TABLE transcripts DROP COLUMN untrusted;
                 DROP TABLE conflicts;",
            )
            .unwrap();
            // 前置自证：真·v20 形态成立（列与索引真缺席——非版本回拨）
            assert!(
                !column_exists(&conn, "memories", "expires_at").unwrap(),
                "前置：真·v20 形态 expires_at 列缺席"
            );
            conn.pragma_update(None, "user_version", 20).unwrap();
        }
        // 重开：真·v20 旧库 → 迁移链升级（修复前死于基线 DDL）
        let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
        let conn = s2.inner.conn.lock().unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, SCHEMA_VERSION, "升级到链尾");
        let idx: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master
                 WHERE type = 'index' AND name = 'idx_memories_ttl'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1, "migrate_v21 建 idx_memories_ttl 部分索引");
        drop(conn);
        // 既有行零漂移：v20 旧行读面照常、expires_at NULL 恒过（零回填）
        let all = s2
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
            .unwrap();
        assert_eq!(all.len(), 1, "v20 旧行读面照常");
        assert!(
            all[0].expires_at.is_none(),
            "旧行 expires_at NULL（零回填）"
        );
        // 升级后能写带 TTL 记忆并读回（归一落库）
        let mut ttl = nm("v20 升级后写入的 TTL 记忆");
        ttl.expires_at =
            Some(crate::backend::normalize_expires_at("2099-01-01T00:00:00Z").unwrap());
        let t = s2.add_memory(&ttl).unwrap();
        let got = s2.get_memory(&t.id).unwrap().unwrap();
        assert_eq!(got.body, "v20 升级后写入的 TTL 记忆");
        assert_eq!(
            got.expires_at.as_deref(),
            Some("2099-01-01T00:00:00.000000000Z"),
            "升级后 TTL 写入归一照常"
        );
    }

    /// M93（T7，M85-c 跟进）：v21 结构自愈——memories TTL 面（与 pg
    /// `pg_memories_ttl_self_heal` 同口径，v22 自愈同房式）：
    /// `user_version` 已记账（=链尾）但 memories.expires_at 列与
    /// idx_memories_ttl 被 DROP（SQLite 3.35+ DROP COLUMN 残态；列在部分
    /// 索引的 WHERE 里，须**先 DROP INDEX 再 DROP COLUMN**——反序报
    /// "error in index … after drop column"）→ 重开自愈补列补部分索引
    /// （migrate_v21 幂等重放）；版本账不动、既有行不动（TTL 位随列去、
    /// 补列恒 NULL = 回永续）；自愈后新写 TTL 记忆照常（归一 + exclude
    /// 面语义完整）。
    #[tokio::test]
    async fn memories_ttl_self_heal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lingtai.db");
        let (forever_id, ttl_id) = {
            let s = SqliteStore::open_with_dims(&path, 2).unwrap();
            let forever = s.add_memory(&nm("自愈前的永续记忆")).unwrap();
            let mut ttl = nm("自愈前的 TTL 记忆");
            ttl.expires_at =
                Some(crate::backend::normalize_expires_at("2099-01-01T00:00:00Z").unwrap());
            let ttl_row = s.add_memory(&ttl).unwrap();
            let conn = s.inner.conn.lock().unwrap();
            // 环境核验（spec §T7 出口）：DROP COLUMN 需 sqlite ≥3.35
            //（rusqlite bundled 恒满足）；打印入档测试输出便于追溯
            let ver: String = conn
                .query_row("SELECT sqlite_version()", [], |r| r.get(0))
                .unwrap();
            eprintln!("info: sqlite {ver}（v21 自愈用例 DROP COLUMN 需 ≥3.35）");
            conn.execute_batch(
                "DROP INDEX idx_memories_ttl;
                 ALTER TABLE memories DROP COLUMN expires_at;",
            )
            .unwrap();
            // user_version 保持链尾（已记账残态——自愈面，非迁移面）。
            // 前置自证：残态成立（PRAGMA table_info 列真缺席——重开补回
            // 才可归因自愈分支）
            assert!(
                !column_exists(&conn, "memories", "expires_at").unwrap(),
                "前置：DROP 后 memories.expires_at 缺席"
            );
            (forever.id, ttl_row.id)
        };
        // 重开：列缺失但已记账 → migrate_v21 自愈补列补索引
        let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
        let conn = s2.inner.conn.lock().unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, SCHEMA_VERSION, "自愈不动版本账");
        assert!(
            column_exists(&conn, "memories", "expires_at").unwrap(),
            "自愈补回 memories.expires_at 列（PRAGMA table_info）"
        );
        let idx: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master
                 WHERE type = 'index' AND name = 'idx_memories_ttl'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1, "自愈补回 idx_memories_ttl 部分索引");
        drop(conn);
        // 既有行仍在且字段值不丢；TTL 位随列去、补列恒 NULL = 回永续
        let got = s2.get_memory(&ttl_id).unwrap().unwrap();
        assert_eq!(
            got.body, "自愈前的 TTL 记忆",
            "自愈不丢既有行（字段值不丢）"
        );
        assert_eq!(got.expires_at, None, "TTL 位随列去、补列恒 NULL = 回永续");
        // 自愈后新写 TTL 记忆照常：归一落库 + exclude 面语义完整
        let mut fresh = nm("自愈后的新 TTL 记忆");
        fresh.expires_at =
            Some(crate::backend::normalize_expires_at("2099-06-01T00:00:00Z").unwrap());
        let fr = s2.add_memory(&fresh).unwrap();
        assert_eq!(
            fr.expires_at.as_deref(),
            Some("2099-06-01T00:00:00.000000000Z"),
            "自愈后新写 TTL 归一照常"
        );
        let mut gone = nm("自愈后的已过期记忆");
        gone.expires_at =
            Some(crate::backend::normalize_expires_at("2020-01-01T00:00:00Z").unwrap());
        let g = s2.add_memory(&gone).unwrap();
        let vis = s2
            .list_memories_ranged(None, None, None, None, None, None, None, true, 100, 0)
            .unwrap();
        let ids: Vec<&str> = vis.iter().map(|m| m.id.as_str()).collect();
        assert!(
            ids.contains(&forever_id.as_str()) && ids.contains(&ttl_id.as_str()),
            "既有行 exclude 面照常可见（补列 NULL = 永续）"
        );
        assert!(ids.contains(&fr.id.as_str()), "新 TTL 行照常可见");
        assert!(!ids.contains(&g.id.as_str()), "新过期行 exclude 面隐身");
    }

    /// M93（T7b，R-M93-7）：满版本库索引在场断言——idx_memories_ttl
    /// 从基线 DDL 挪入 migrate_v21 后：新建库（`user_version=0` 全链跑，
    /// v21 步建索引）与满版本库重开（自愈探针只看列、不重放索引——已记
    /// 账库 open 不再重放该 CREATE，幂等损失无碍）都保有该部分索引。
    /// 锁「索引由迁移/新建路径保证存在」的库级不变量。
    #[tokio::test]
    async fn memories_ttl_index_present_fresh_and_full_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lingtai.db");
        let idx_count = |s: &SqliteStore| -> i64 {
            let conn = s.inner.conn.lock().unwrap();
            conn.query_row(
                "SELECT count(*) FROM sqlite_master
                 WHERE type = 'index' AND name = 'idx_memories_ttl'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let s = SqliteStore::open_with_dims(&path, 2).unwrap();
        assert_eq!(idx_count(&s), 1, "新建库（迁移链 v21 步）建部分索引");
        drop(s);
        let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
        assert_eq!(idx_count(&s2), 1, "满版本库重开索引仍在场（零漂移）");
    }

    /// v24 迁移（M96，spec §二）：memories 加 trigger_at/fired_at 两列
    /// （prospective 到期触发——与 expires_at TTL 镜像语义：到点浮现 vs
    /// 到点消失）+ 部分索引 idx_memories_due（只索引挂账未触发行）。
    /// 旧行两字段 NULL（零回填零漂移）；幂等守卫。
    #[test]
    fn migrate_v24_adds_prospective_columns() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
        // 先落一行「旧形态」记忆——列在场性 + 旧行零回填同验
        store.add_memory(&nm("v24 迁移断言前的旧行")).unwrap();
        let conn = store.inner.conn.lock().unwrap();
        // 两列在场且旧行 NULL
        let (t, f): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT trigger_at, fired_at FROM memories LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((t, f), (None, None), "旧行两字段 NULL（零回填）");
        // 部分索引在场（trigger_at 非空且未触发行才进索引）
        let idx: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' \
                 AND name='idx_memories_due'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1, "部分索引 idx_memories_due 必须在场");
    }

    /// M86（A6/A3）：v21 形态旧库升 v22 迁移路径——transcripts.untrusted
    /// 列与 conflicts 表出现、版本推进 22、存量行 untrusted=0（零回填
    /// 零漂移）、conflicts 的 kind/status CHECK 枚举兜库级。
    #[tokio::test]
    async fn untrusted_conflicts_v21_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lingtai.db");
        // 手建 v21 形态库：现基线建全表（含 v22 增量）→ 拆除 v22 增量
        // （DROP COLUMN + DROP TABLE）还原 M85 时代形态 → 降 user_version
        // 到 21，重开走迁移链（migrate_v22 真跑 ALTER + CREATE）。
        {
            let s = SqliteStore::open_with_dims(&path, 2).unwrap();
            s.upsert_transcript(&nt("s-v21", "v21 时代的会话")).unwrap();
            let conn = s.inner.conn.lock().unwrap();
            conn.execute_batch(
                "ALTER TABLE transcripts DROP COLUMN untrusted;
                 DROP TABLE conflicts;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 21).unwrap();
        }
        let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
        let conn = s2.inner.conn.lock().unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            ver, SCHEMA_VERSION,
            "重开升到链尾（v22 起逐版套用至当前链尾）"
        );
        // 列出现 + 存量行回填 0（零漂移：旧行不进 encode 排除面）
        let (flag,): (i64,) = conn
            .query_row("SELECT untrusted FROM transcripts", [], |r| {
                Ok((r.get(0)?,))
            })
            .unwrap();
        assert_eq!(flag, 0, "存量行 untrusted=0（零回填）");
        // 表出现 + CHECK 枚举兜底（DAO 之外直写拒收）
        assert!(
            table_exists(&conn, "conflicts").unwrap(),
            "conflicts 表已建"
        );
        assert!(
            conn.execute(
                "INSERT INTO conflicts (id, owner, kind, left_id, created_at)
                 VALUES ('01T', 'default', 'bogus_kind', '01L', '2026-01-01T00:00:00Z')",
                [],
            )
            .is_err(),
            "kind CHECK 应拒非法枚举"
        );
        assert!(
            conn.execute(
                "INSERT INTO conflicts (id, owner, kind, left_id, status, created_at)
                 VALUES ('01T', 'default', 'on_write_suspect', '01L', 'closed', \
                         '2026-01-01T00:00:00Z')",
                [],
            )
            .is_err(),
            "status CHECK 应拒非法枚举"
        );
        // 合法行落表无阻（本批只建表不接线——直写验证通道）
        conn.execute(
            "INSERT INTO conflicts (id, owner, kind, left_id, right_id, created_at)
             VALUES ('01T2', 'default', 'audit_unverifiable', '01L', NULL, \
                     '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();
        drop(conn);
        // 升级后行为零漂移：旧行读面照常（untrusted=false）
        let rows = s2.unprocessed_transcripts(None, 10, false).unwrap();
        assert_eq!(rows.len(), 1, "旧行不进排除面（零漂移）");
        assert!(!rows[0].untrusted);
    }

    /// M86：v22 结构自愈——`user_version=22` 已记账但 untrusted 列被
    /// DROP / conflicts 表被 DROP（DBA 残态）→ 重开自愈重放 v22 补齐
    /// （版本账不动，行数据不动）。
    #[tokio::test]
    async fn untrusted_conflicts_self_heal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&path, 2).unwrap();
            s.upsert_transcript(&nt("s-heal", "自愈前的会话")).unwrap();
            let conn = s.inner.conn.lock().unwrap();
            conn.execute_batch(
                "ALTER TABLE transcripts DROP COLUMN untrusted;
                 DROP TABLE conflicts;",
            )
            .unwrap();
            // user_version 保持链尾（已记账残态——自愈面，非迁移面）
        }
        let s2 = SqliteStore::open_with_dims(&path, 2).unwrap();
        let conn = s2.inner.conn.lock().unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, SCHEMA_VERSION, "自愈不动版本账");
        assert!(
            column_exists(&conn, "transcripts", "untrusted").unwrap(),
            "自愈补回 untrusted 列"
        );
        assert!(
            table_exists(&conn, "conflicts").unwrap(),
            "自愈补回 conflicts 表"
        );
        let (flag,): (i64,) = conn
            .query_row("SELECT untrusted FROM transcripts", [], |r| {
                Ok((r.get(0)?,))
            })
            .unwrap();
        assert_eq!(flag, 0, "自愈不触行数据");
    }

    /// M86（A6）：untrusted 行的隔离与读面——encode 门排除
    /// （unprocessed_transcripts 不回 untrusted 行）、单条/列表/溯源读面
    /// 照常、列表投影回 untrusted 位。
    #[tokio::test]
    async fn untrusted_gate_and_read_faces() {
        let s = tmp_store();
        let mut ext = nt("s-ext", "粘贴的外部网文长文");
        ext.untrusted = true;
        let ok = nt("s-ok", "正常会话");
        let t_ext = s.upsert_transcript(&ext).unwrap();
        let t_ok = s.upsert_transcript(&ok).unwrap();
        // encode 门：untrusted 行不进扫描窗
        let un = s.unprocessed_transcripts(None, 10, false).unwrap();
        assert_eq!(
            un.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            vec![t_ok.id.as_str()],
            "门只回可信行"
        );
        // 读面照常：单条 / 最新行 / upsert 回显位
        assert!(s.get_transcript(&t_ext.id).unwrap().unwrap().untrusted);
        assert!(
            s.latest_transcript_for("default", "mac1", "s-ext")
                .unwrap()
                .unwrap()
                .untrusted
        );
        assert!(!s.get_transcript(&t_ok.id).unwrap().unwrap().untrusted);
        // 列表投影回 untrusted 位（additive 键）
        let list = s
            .list_transcripts(&TranscriptFilter::default(), 10, 0)
            .unwrap();
        let by_id = |id: &str| list.iter().find(|r| r.id == id).unwrap();
        assert!(by_id(&t_ext.id).untrusted, "列表回 true 位");
        assert!(!by_id(&t_ok.id).untrusted, "可信行 false 位");
    }

    /// M5-T1：批量回写命中时间——只动传入 id、空切片空转、未知 id 静默。
    /// 经 list_memories 读回（不经 get，避免其自带单条刷新污染观察）。
    #[test]
    fn touch_accessed_sets_only_requested_ids() {
        let s = tmp_store();
        let m1 = s.add_memory(&nm("回写甲")).unwrap();
        let m2 = s.add_memory(&nm("回写乙")).unwrap();
        let m3 = s.add_memory(&nm("不回写丙")).unwrap();

        // 空切片 → Ok 空转（IN () 空列表不得构造非法 SQL）
        s.touch_accessed(&[]).unwrap();
        let mems = s
            .list_memories(None, None, None, None, None, 10, 0)
            .unwrap();
        assert!(mems.iter().all(|m| m.last_accessed_at.is_none()));

        // 命中两条（含一条未知 id）：仅 m1/m2 落 last_accessed_at，未知 id 静默
        s.touch_accessed(&[m1.id.clone(), "01NOPE".into(), m2.id.clone()])
            .unwrap();
        let mems = s
            .list_memories(None, None, None, None, None, 10, 0)
            .unwrap();
        let accessed_of = |id: &str| {
            mems.iter()
                .find(|m| m.id == id)
                .unwrap()
                .last_accessed_at
                .clone()
        };
        let (t1, t2) = (accessed_of(&m1.id), accessed_of(&m2.id));
        assert!(t1.is_some() && t2.is_some(), "传入 id 应回写");
        assert!(accessed_of(&m3.id).is_none(), "未传入 id 不得回写");
        // RFC3339 可解析（与 get 的单条刷新同形）
        assert!(chrono::DateTime::parse_from_rfc3339(&t1.unwrap()).is_ok());
        assert!(chrono::DateTime::parse_from_rfc3339(&t2.unwrap()).is_ok());
    }

    #[test]
    fn update_writes_version_snapshot() {
        let s = tmp_store();
        let m = s.add_memory(&nm("v1")).unwrap();
        let mut upd = nm("v2");
        upd.body = "v2".into();
        let m2 = s
            .update_memory(&m.id, &upd, "human:hjx", "修正措辞")
            .unwrap();
        assert_eq!(m2.body, "v2");
        let n: i64 = {
            let c = s.inner.conn.lock().unwrap();
            c.query_row(
                "SELECT count(*) FROM memory_versions WHERE memory_id=?1",
                [&m.id],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(n, 1);
    }

    #[test]
    fn transcript_upsert_and_get() {
        let s = tmp_store();
        let t = s
            .upsert_transcript(&NewTranscript {
                owner: "default".into(),
                machine: "mac1".into(),
                project: "p".into(),
                session_id: "s1".into(),
                agent: "claude-code".into(),
                content: "[{\"role\":\"user\"}]".into(),
                untrusted: false,
            })
            .unwrap();
        assert_eq!(t.id.len(), 26);
        let got = s.get_transcript(&t.id).unwrap().unwrap();
        assert_eq!(got.content, "[{\"role\":\"user\"}]");
    }

    // ---- M2-2：transcripts 按 (machine, session_id) upsert + 迁移 v2 ----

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

    /// 直查 transcripts 行数（测试断言用）。
    fn transcript_count(s: &SqliteStore) -> i64 {
        let c = s.inner.conn.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM transcripts", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn upsert_same_session_keeps_single_latest_row() {
        let s = tmp_store();
        let t1 = s.upsert_transcript(&nt("s1", "第一次全量")).unwrap();
        let t2 = s.upsert_transcript(&nt("s1", "第二次全量")).unwrap();
        assert_eq!(t1.id.len(), 26);
        assert_eq!(t2.id.len(), 26);
        assert_ne!(t1.id, t2.id, "重传应生成新 ULID");
        assert_eq!(transcript_count(&s), 1, "同 (machine, session_id) 只留一行");
        let got = s.get_transcript(&t2.id).unwrap().unwrap();
        assert_eq!(got.content, "第二次全量");
        assert!(s.get_transcript(&t1.id).unwrap().is_none(), "旧行应被删除");
    }

    #[test]
    fn upsert_different_sessions_coexist() {
        let s = tmp_store();
        s.upsert_transcript(&nt("s1", "a")).unwrap();
        s.upsert_transcript(&nt("s2", "b")).unwrap();
        assert_eq!(transcript_count(&s), 2, "不同 session 各留一行");
    }

    // ---- M18 Task 1：owner 列（迁移 v10）+ owner 范围 upsert/latest ----

    /// upsert 键含 owner：同 (machine, session_id) 不同 owner 两行共存；
    /// 同 owner 重传 → 单行新 ULID（只替换本人行，他人行不动）。
    #[test]
    fn transcript_upsert_key_includes_owner() {
        let s = tmp_store();
        let a1 = s
            .upsert_transcript(&nt_owner("alice", "s-own", "alice 全量"))
            .unwrap();
        let b1 = s
            .upsert_transcript(&nt_owner("bob", "s-own", "bob 全量"))
            .unwrap();
        assert_eq!(
            transcript_count(&s),
            2,
            "同 (machine, session_id) 不同 owner 两行共存"
        );
        assert_eq!(a1.owner, "alice", "落库记录携带 owner");
        assert_eq!(b1.owner, "bob");

        // 同 owner 重传 → 单行新 id；他人行不受波及
        let a2 = s
            .upsert_transcript(&nt_owner("alice", "s-own", "alice 全量 v2"))
            .unwrap();
        assert_eq!(transcript_count(&s), 2, "同 owner 重传只替换本人行");
        assert_ne!(a1.id, a2.id, "重传应生成新 ULID");
        assert!(
            s.get_transcript(&a1.id).unwrap().is_none(),
            "alice 旧行被删"
        );
        assert!(
            s.get_transcript(&b1.id).unwrap().is_some(),
            "bob 行不受 alice 重传影响"
        );
    }

    /// v10 迁移回填：手工构造 v9 前形态库（v8 记账、transcripts 无 owner
    /// 列——v9 为 PG 专属 pg_search，SQLite 链 v8 直升 v10）插一行存量 →
    /// 开库迁移后 `owner='default'`、版本推进到当前。
    #[test]
    fn migration_v10_backfills_default_owner() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let c = Connection::open(f.path()).unwrap();
            c.execute_batch(DDL).unwrap();
            c.execute(
                "INSERT INTO transcripts (id, machine, project, session_id, agent, content, at)
                 VALUES ('01jdz0m8ry4mq2xq5v2y8a9b1a', 'mac1', 'p', 's1', 'claude-code',
                         '旧存量全量', '2026-11-15T00:00:00.000000000Z')",
                [],
            )
            .unwrap();
            c.pragma_update(None, "user_version", 8).unwrap();
        }
        let s = SqliteStore::open(f.path()).unwrap();
        let owner: String = {
            let c = s.inner.conn.lock().unwrap();
            c.query_row(
                "SELECT owner FROM transcripts WHERE id = '01jdz0m8ry4mq2xq5v2y8a9b1a'",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(owner, "default", "v10 迁移给存量行回填 owner='default'");
        let version: i64 = {
            let c = s.inner.conn.lock().unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(version, SCHEMA_VERSION, "迁移后版本推进到当前");

        // 回填后的存量行走 owner 范围 DAO：default 口径可查（零漂移锚点）
        let got = s
            .latest_transcript_for("default", "mac1", "s1")
            .unwrap()
            .unwrap();
        assert_eq!(got.content, "旧存量全量");
        assert_eq!(got.owner, "default");
    }

    /// v10 结构自愈的索引单缺失面（M18 T1 评审 Important-1/Minor-2）：
    /// `user_version=10` 已记账、owner 列在场但 v10 两索引被 DROP →
    /// 重开自愈补齐两索引；版本不重拨、数据不动、owner 范围 DAO 照常。
    #[test]
    fn v10_self_heal_recreates_dropped_owner_indexes() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            s.upsert_transcript(&nt("s-heal", "自愈前的存量")).unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch(
                "DROP INDEX idx_transcripts_owner_machine_session;
                 DROP INDEX idx_transcripts_owner_at;",
            )
            .unwrap();
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "前置：版本账已记 v10");
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            for idx in [
                "idx_transcripts_owner_machine_session",
                "idx_transcripts_owner_at",
            ] {
                let n: i64 = c
                    .query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type='index' AND name = ?1",
                        params![idx],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(n, 1, "自愈应重建 {idx}");
            }
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 数据不动 + owner 范围 DAO 照常
        let got = s2
            .latest_transcript_for("default", "mac1", "s-heal")
            .unwrap()
            .unwrap();
        assert_eq!(got.content, "自愈前的存量");
    }

    // ---- M21（spec §12.17）：memory_edges（DAO 行为双后端等价由 pg.rs
    // dual_tests 参数化锁定；此处覆盖 sqlite 专属面：级联零残留 + 自愈） ----

    /// ⑦ 物理清理记忆后 edges 触联零残留：记忆行物理 DELETE（DAO 无删除
    /// 口——经 SQL，R-M21-5 级联挂点语义）后 `delete_edges_touching` 清
    /// 尽触达边，返回行数精确、无残留（_edges_count 直查锚定）。链构造
    /// 用累积邻域形态（replace_edges 触达端全换——后写节点带回边，链
    /// 逐节生长且 B 恒为中间节点，与 id 相对序无关）。
    #[test]
    fn edges_cascade_zero_residue_after_physical_delete() {
        let s = tmp_store();
        let a = s.add_memory(&nm("级联锚甲")).unwrap();
        let b = s.add_memory(&nm("级联锚乙")).unwrap();
        let c = s.add_memory(&nm("级联锚丙")).unwrap();
        let d = s.add_memory(&nm("级联锚丁")).unwrap();
        s.replace_edges(&b.id, &[new_edge(&a.id, 0.6), new_edge(&c.id, 0.5)])
            .unwrap();
        s.replace_edges(&c.id, &[new_edge(&b.id, 0.5), new_edge(&d.id, 0.4)])
            .unwrap();
        assert_eq!(
            _edges_count(&s),
            3,
            "前置：链 a-b-c-d 三条边（B 居中触达两条）"
        );
        // 物理清理 B（版本链先行清 FK，pg.rs bm25 可见性用例同款形态）
        {
            let conn = s.inner.conn.lock().unwrap();
            conn.execute(
                "DELETE FROM memory_versions WHERE memory_id = ?1",
                params![b.id],
            )
            .unwrap();
            conn.execute("DELETE FROM memories WHERE id = ?1", params![b.id])
                .unwrap();
        }
        // 级联清理口：B 触达 (a,b) 与 (b,c) 两条
        let n = s.delete_edges_touching(&b.id).unwrap();
        assert_eq!(n, 2, "触达 B 的边恰两条被清");
        assert_eq!(_edges_count(&s), 1, "仅存 (c,d) 边");
        let remain = s
            .edges_for(&[a.id.clone(), c.id.clone(), d.id.clone()], 2)
            .unwrap();
        assert_eq!(remain.len(), 1, "零残留：只剩不触 B 的边");
        let (cs, cd) = canonical_edge(&c.id, &d.id);
        assert_eq!(
            (remain[0].src_id.as_str(), remain[0].dst_id.as_str()),
            (cs.as_str(), cd.as_str()),
            "幸存边为 (c,d)"
        );
        // 幂等：重复清理 0 行
        assert_eq!(s.delete_edges_touching(&b.id).unwrap(), 0);
    }

    /// ⑧ 迁移自愈：`user_version=11` 已记账但 memory_edges 被 DROP →
    /// 重开补建（表 + idx_edges_dst 同批）；版本不重拨；补建后 DAO 可写
    /// （空表重建，既有边不恢复——教义同 scope_acl/gen_cache 先例）。
    #[test]
    fn v11_self_heal_recreates_dropped_edges_table() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let v: i64 = {
                let c = s.inner.conn.lock().unwrap();
                c.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .unwrap()
            };
            assert_eq!(v, SCHEMA_VERSION, "前置：新库直开即 v11");
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE memory_edges;").unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name IN \
                     ('memory_edges', 'idx_edges_dst')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 2, "自愈应补建表与索引");
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 补建后 DAO 可写可读（空表形态，canonical 序锚定）
        let x = s2.add_memory(&nm("自愈后锚甲")).unwrap();
        let y = s2.add_memory(&nm("自愈后锚乙")).unwrap();
        s2.replace_edges(&x.id, &[new_edge(&y.id, 0.5)]).unwrap();
        let got = s2.edges_for(std::slice::from_ref(&x.id), 1).unwrap();
        assert_eq!(got.len(), 1);
        let (cs, cd) = canonical_edge(&x.id, &y.id);
        assert_eq!(
            (got[0].src_id.as_str(), got[0].dst_id.as_str()),
            (cs.as_str(), cd.as_str())
        );
    }

    /// M46 ⑧ 迁移自愈：`user_version=14` 已记账但实体两表被 DROP →
    /// 重开单事务补建（两表 + idx_entity_relations_dst 同批）；版本不
    /// 重拨；补建后 DAO 可写（空表重建，既有实体/关系不恢复——教义同
    /// memory_edges：表是结构，抽取产物可重扫重建）。
    #[test]
    fn v14_self_heal_recreates_dropped_entity_tables() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let v: i64 = {
                let c = s.inner.conn.lock().unwrap();
                c.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .unwrap()
            };
            assert_eq!(v, SCHEMA_VERSION, "前置：新库直开即 v14");
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE entity_relations; DROP TABLE entities;")
                .unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name IN \
                     ('entities', 'entity_relations', 'idx_entity_relations_dst')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 3, "自愈应补建两表与索引");
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 补建后 DAO 可写可读（空表形态：实体幂等 + 关系 + 邻接读回）
        let m = s2.add_memory(&nm("自愈后实体源")).unwrap();
        let e = s2.upsert_entity("Healed", "personal:hjx", None).unwrap();
        let e2 = s2.upsert_entity("Entity", "personal:hjx", None).unwrap();
        s2.insert_relation(&e, &e2, "测试", &m.id, "personal:hjx")
            .unwrap();
        let got = s2
            .relations_from_entities("personal:hjx", std::slice::from_ref(&e), 1)
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(
            (got[0].src_id.as_str(), got[0].dst_id.as_str()),
            (e.as_str(), e2.as_str())
        );
    }

    /// M21 测试夹具：单条新边（reason 缺省规则降级口径）。
    fn new_edge(dst: &str, weight: f64) -> NewEdge {
        NewEdge {
            dst_id: dst.to_string(),
            weight,
            reason: "rule:knn".to_string(),
        }
    }

    /// M21 测试夹具：memory_edges 行数直查。
    fn _edges_count(s: &SqliteStore) -> i64 {
        let c = s.inner.conn.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM memory_edges", [], |r| r.get(0))
            .unwrap()
    }

    /// latest_transcript_for 的 owner 范围：两 owner 同 machine+session 各
    /// 一行 → 按 owner 取对；他人查无 → None。
    #[test]
    fn latest_transcript_for_owner_scoped() {
        let s = tmp_store();
        s.upsert_transcript(&nt_owner("alice", "s-os", "alice 最新"))
            .unwrap();
        s.upsert_transcript(&nt_owner("bob", "s-os", "bob 最新"))
            .unwrap();
        let a = s
            .latest_transcript_for("alice", "mac1", "s-os")
            .unwrap()
            .unwrap();
        assert_eq!(a.owner, "alice");
        assert_eq!(a.content, "alice 最新");
        let b = s
            .latest_transcript_for("bob", "mac1", "s-os")
            .unwrap()
            .unwrap();
        assert_eq!(b.owner, "bob");
        assert_eq!(b.content, "bob 最新");
        assert!(
            s.latest_transcript_for("carol", "mac1", "s-os")
                .unwrap()
                .is_none(),
            "他人（无行 owner）查无 → None"
        );
    }

    // ---- M14（spec §12.10-1）：替换三态判定（R-M14-1）----

    /// 首次上传 replaced=None；同内容 Unchanged（旧行原样返回）；恰含
    /// 前缀 Growth；差一字节/收缩 Rewrite；同 session 不同 machine 不构成
    /// 替换。旧行的 at/content 与库中被删行一致（判定输入是真实旧行）。
    #[test]
    fn upsert_transcript_tristate_classifies_replace() {
        let s = tmp_store();
        // 首次上传：无旧行
        let first = s
            .upsert_transcript_tristate(&nt("s1", "内容甲"), None)
            .unwrap();
        assert!(first.replaced.is_none(), "首次上传 replaced = None");
        assert_eq!(first.record.id.len(), 26);

        // 同内容重报 → Unchanged；返回的旧记录 = 被替换行本体
        let same = s
            .upsert_transcript_tristate(&nt("s1", "内容甲"), None)
            .unwrap();
        let (old, kind) = same.replaced.expect("同会话重报必有旧行");
        assert_eq!(kind, ReplaceKind::Unchanged);
        assert_eq!(old.id, first.record.id, "旧记录 id = 被删行");
        assert_eq!(old.content, "内容甲");
        assert_eq!(old.at, first.record.at, "旧记录 at = 被删行落库时刻");
        assert_eq!(old.machine, "mac1");

        // 恰含前缀（续写）→ Growth
        let grown = s
            .upsert_transcript_tristate(&nt("s1", "内容甲+续写"), None)
            .unwrap();
        assert_eq!(
            grown.replaced.as_ref().unwrap().1,
            ReplaceKind::Growth,
            "new.starts_with(old) = Growth"
        );

        // 差一字节（末位改写，非追加）→ Rewrite
        let rewritten = s
            .upsert_transcript_tristate(&nt("s1", "内容甲+续些"), None)
            .unwrap();
        assert_eq!(
            rewritten.replaced.as_ref().unwrap().1,
            ReplaceKind::Rewrite,
            "末位差一字节 = Rewrite（非前缀）"
        );

        // 收缩（回退）→ Rewrite（old 不再是 new 的前缀）
        let shrunk = s
            .upsert_transcript_tristate(&nt("s1", "内容"), None)
            .unwrap();
        assert_eq!(shrunk.replaced.as_ref().unwrap().1, ReplaceKind::Rewrite);

        // 同 session 不同 machine：另一行存在，不构成替换
        let other = s
            .upsert_transcript_tristate(
                &NewTranscript {
                    owner: "default".into(),
                    machine: "mac2".into(),
                    project: "p".into(),
                    session_id: "s1".into(),
                    agent: "claude-code".into(),
                    content: "另一机器同会话".into(),
                    untrusted: false,
                },
                None,
            )
            .unwrap();
        assert!(other.replaced.is_none(), "(machine, session_id) 联合判重");

        // 三态路径后库内仍只留最新一行
        let latest = s
            .upsert_transcript_tristate(&nt("s1", "终态"), None)
            .unwrap();
        assert_eq!(transcript_count(&s), 2, "mac1/s1 与 mac2/s1 各一行");
        let got = s.get_transcript(&latest.record.id).unwrap().unwrap();
        assert_eq!(got.content, "终态");
    }

    /// （M14，R-M14-7；M18 前 owner 恒 default）按 (owner, machine,
    /// session_id) 取该会话最新行：owner 范围唯一索引保证至多一行——
    /// 重捕获替换（DELETE+INSERT）后即最新行；查无会话 → None。audit
    /// 哈希门控对照（`latest_transcript_for` + content 哈希比对）的 DAO 底座。
    #[test]
    fn latest_transcript_for_returns_replaced_latest_row() {
        let s = tmp_store();
        assert!(
            s.latest_transcript_for("default", "mac1", "s1")
                .unwrap()
                .is_none(),
            "空库查无会话 → None"
        );

        let first = s.upsert_transcript(&nt("s1", "第一次全量")).unwrap();
        let got = s
            .latest_transcript_for("default", "mac1", "s1")
            .unwrap()
            .unwrap();
        assert_eq!(got.id, first.id);
        assert_eq!(got.content, "第一次全量");
        assert_eq!(got.session_id, "s1");

        // 重捕获（整体替换）→ 返回的就是最新行（旧 id 已删）
        let second = s.upsert_transcript(&nt("s1", "第二次全量")).unwrap();
        let got = s
            .latest_transcript_for("default", "mac1", "s1")
            .unwrap()
            .unwrap();
        assert_eq!(got.id, second.id);
        assert_eq!(got.content, "第二次全量");

        // 同 session 不同 machine：联合键互不干扰
        s.upsert_transcript(&NewTranscript {
            owner: "default".into(),
            machine: "mac2".into(),
            project: "p".into(),
            session_id: "s1".into(),
            agent: "claude-code".into(),
            content: "另一机器同会话".into(),
            untrusted: false,
        })
        .unwrap();
        assert_eq!(
            s.latest_transcript_for("default", "mac1", "s1")
                .unwrap()
                .unwrap()
                .content,
            "第二次全量"
        );
        assert_eq!(
            s.latest_transcript_for("default", "mac2", "s1")
                .unwrap()
                .unwrap()
                .content,
            "另一机器同会话"
        );
        assert!(
            s.latest_transcript_for("default", "mac1", "sX")
                .unwrap()
                .is_none()
        );
    }

    // ---- M53：list_transcripts——过滤栈 + q 子串 + 时间窗 + 分页 + 摘要投影 ----

    /// （M53）全参转录夹具（过滤矩阵用——owner/machine/project/session_id
    /// 全可控；nt 固定 default/mac1/p 三段不够用）。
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

    /// （M53，spec §13）list_transcripts 全断言组：① 过滤矩阵（等值×4 单独
    /// 与组合）；② q 子串（命中/不命中、ASCII 大小写不敏感、`%`/`_`/`\`
    /// 转义三态按字面）；③ 时间窗闭区间两界；④ 排序 at DESC + 同 at
    /// id ASC；⑤ 分页翻页完整性；⑦ 空集。与 PG dual_tests 的同名用例
    /// 逐断言等价。
    #[test]
    fn list_transcripts_filter_query_range_order_paging() {
        let s = tmp_store();
        // at 全部显式（时间可控）；r2/r3 同 at 锁并列 id ASC 确定性
        let up =
            |t: &NewTranscript, at: &str| s.upsert_transcript_tristate(t, Some(at)).unwrap().record;
        let r1 = up(
            &nt_full("default", "m1", "pA", "s1", "讨论 ABC 方案"),
            "2026-03-01T10:00:00Z",
        );
        let r2 = up(
            &nt_full("default", "m2", "pA", "s2", "进度 100% 完成"),
            "2026-03-02T10:00:00Z",
        );
        let r3 = up(
            &nt_full("default", "m1", "pB", "s3", "a_c 字面下划线"),
            "2026-03-02T10:00:00Z",
        );
        let r4 = up(
            &nt_full("bob", "m1", "pA", "s4", "bob 的私会话"),
            "2026-03-03T10:00:00Z",
        );
        let r5 = up(
            &nt_full("default", "m2", "pD", "s5", "纯度 100x 度量"),
            "2026-03-04T10:00:00Z",
        );
        let r6 = up(
            &nt_full("default", "m2", "pC", "s6", "abc 字面无下划线"),
            "2026-03-05T10:00:00Z",
        );
        let r7 = up(
            &nt_full("default", "m2", "pC", "s7", "路径 C:\\dir 文件"),
            "2026-03-06T10:00:00Z",
        );
        let r8 = up(
            &nt_full("default", "m2", "pC", "s8", "路径 C:dir 无反斜杠"),
            "2026-03-07T10:00:00Z",
        );

        fn ids(rows: &[TranscriptSummary]) -> Vec<&str> {
            rows.iter().map(|r| r.id.as_str()).collect()
        }
        let call = |f: &TranscriptFilter| s.list_transcripts(f, 50, 0).unwrap();
        let base = || TranscriptFilter::default();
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
            call(&flt(Some("nobody"), None, None, None, None)).is_empty(),
            "无命中过滤 → 空集"
        );

        // ④ 排序：at DESC；r2/r3 同 at → id ASC（并列确定性，ULID 生成
        // 序不保证字典序，期望序按实际 id 排序算出）
        let mut tie = [r2.id.clone(), r3.id.clone()];
        tie.sort();
        let full = call(&base());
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
            "全量 = at DESC，同 at 并列按 id ASC"
        );

        // ① 过滤矩阵：等值×4 单独与组合命中
        assert_eq!(
            ids(&call(&flt(Some("bob"), None, None, None, None))),
            vec![r4.id.as_str()],
            "owner 过滤"
        );
        assert_eq!(
            ids(&call(&flt(None, Some("m1"), None, None, None))),
            vec![r4.id.as_str(), r3.id.as_str(), r1.id.as_str()],
            "machine 过滤"
        );
        assert_eq!(
            ids(&call(&flt(None, None, Some("s2"), None, None))),
            vec![r2.id.as_str()],
            "session_id 过滤"
        );
        assert_eq!(
            ids(&call(&flt(None, None, None, Some("pB"), None))),
            vec![r3.id.as_str()],
            "project 过滤"
        );
        assert_eq!(
            ids(&call(&flt(Some("default"), Some("m1"), None, None, None))),
            vec![r3.id.as_str(), r1.id.as_str()],
            "owner+machine 组合"
        );

        // ② q 子串：命中 / 不命中 / ASCII 大小写不敏感（双向）
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("ABC")))),
            vec![r6.id.as_str(), r1.id.as_str()],
            "q=ABC 命中 content ABC（r1）与 abc（r6）——大小写不敏感（at DESC 序）"
        );
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("abc")))),
            vec![r6.id.as_str(), r1.id.as_str()],
            "q=abc 同上（反向：小写查大写）"
        );
        assert!(
            call(&flt(None, None, None, None, Some("xyz"))).is_empty(),
            "q 不命中 → 空集"
        );

        // ② 转义三态：`%` 按字面（q "100%" 只命中字面 "100%"，不当通配
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("100%")))),
            vec![r2.id.as_str()],
            "q=100% 命中字面 100%（r5 的 100x 不命中——% 非通配）"
        );
        // ② `_` 按字面（q "a_c" 只匹配字面 a_c，不匹配 abc）
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("a_c")))),
            vec![r3.id.as_str()],
            "q=a_c 只命中字面 a_c（r6 的 abc 不命中——_ 非单字符通配）"
        );
        // ② `\` 按字面（q 含反斜杠命中字面 C:\dir；未被吞成转义符）
        assert_eq!(
            ids(&call(&flt(None, None, None, None, Some("C:\\dir")))),
            vec![r7.id.as_str()],
            "q=C:\\dir 命中字面反斜杠（r8 的 C:dir 不命中）"
        );

        // ③ 时间窗闭区间：at == since / at == until 均命中
        let win = TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), Some("2026-03-03T10:00:00Z"))
            .unwrap()
            .unwrap();
        let rows = call(&TranscriptFilter {
            range: Some(win),
            include_purged: false,
            ..base()
        });
        assert_eq!(
            ids(&rows),
            vec![r4.id.as_str(), tie[0].as_str(), tie[1].as_str(),],
            "闭区间：r2/r3（at == since）与 r4（at == until）均命中"
        );
        let since_only = TimeRange::parse_opt(Some("2026-03-02T10:00:00Z"), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            ids(&call(&TranscriptFilter {
                range: Some(since_only),
                include_purged: false,
                ..base()
            }))
            .len(),
            7,
            "仅下界：r1（at < since）排除，含 == since 的 r2/r3"
        );
        let until_only = TimeRange::parse_opt(None, Some("2026-03-01T10:00:00Z"))
            .unwrap()
            .unwrap();
        assert_eq!(
            ids(&call(&TranscriptFilter {
                range: Some(until_only),
                include_purged: false,
                ..base()
            })),
            vec![r1.id.as_str()],
            "仅上界：只留 at <= until（r1 == until 命中）"
        );

        // ⑤ 分页：pC 三行（r8/r7/r6）limit 2 offset 0/2 翻页完整
        let page1 = call(&flt(None, None, None, Some("pC"), None));
        assert_eq!(page1.len(), 3, "pC 共三行");
        let p1 = s
            .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 0)
            .unwrap();
        let p2 = s
            .list_transcripts(&flt(None, None, None, Some("pC"), None), 2, 2)
            .unwrap();
        assert_eq!(ids(&p1), &ids(&page1)[..2], "第一页 = 前两行");
        assert_eq!(ids(&p2), &ids(&page1)[2..], "第二页 = 余下一行");
        assert_eq!(p1.len() + p2.len(), 3, "翻页并集完整无重叠");
    }

    /// （M53）摘要投影：content 不出库——excerpt = 前 200 字符、
    /// content_len = 字符数（中文按字符非字节）；短内容原样。
    #[test]
    fn list_transcripts_summary_projection() {
        let s = tmp_store();
        let long_en = "x".repeat(300);
        let long_zh = "汉".repeat(300);
        let up = |session: &str, content: &str, at: &str| {
            s.upsert_transcript_tristate(&nt_full("default", "m1", "p", session, content), Some(at))
                .unwrap()
        };
        up("s-en", &long_en, "2026-03-01T00:00:00Z");
        up("s-zh", &long_zh, "2026-03-02T00:00:00Z");
        up("s-short", "短内容", "2026-03-03T00:00:00Z");

        let rows = s
            .list_transcripts(&TranscriptFilter::default(), 10, 0)
            .unwrap();
        assert_eq!(rows.len(), 3);
        let by = |session: &str| {
            rows.iter()
                .find(|r| r.session_id == session)
                .unwrap_or_else(|| panic!("缺 {session} 行"))
        };
        let en = by("s-en");
        assert_eq!(en.excerpt, "x".repeat(200), "ASCII excerpt = 前 200 字符");
        assert_eq!(en.excerpt.len(), 200);
        assert_eq!(en.content_len, 300, "content_len = 字符数");
        let zh = by("s-zh");
        assert_eq!(zh.excerpt, "汉".repeat(200), "中文 excerpt = 前 200 字符");
        assert_eq!(zh.excerpt.chars().count(), 200, "中文按字符非字节");
        assert_eq!(zh.content_len, 300, "300 个汉字 content_len == 300");
        let short = by("s-short");
        assert_eq!(short.excerpt, "短内容", "短内容 excerpt 原样");
        assert_eq!(short.content_len, 3, "短内容 content_len = 字符数");
    }

    // ---- M56 Task 1：export_user_data——per-user 导出投影 ----

    /// （M56 Task 1，spec §1/§6）导出投影：personal 判主收**全 status**
    /// （active/pending/conflict/archived 四态各一）+ 冒号子树；他人
    /// （u2 / 前缀边界 u11——裸前缀会把 `personal:u11` 误收）与共享
    /// scope（team:/project:）零混入；transcripts owner 等值恰一行；
    /// 空用户空 bundle。与 pg.rs harness 同族用例逐断言等价。
    #[test]
    fn export_user_data_personal_all_statuses_and_owner_filter() {
        let s = tmp_store();
        // u1 四态 + 子树 scope（三段子 scope 归首段 owner，M32）
        let mem = |body: &str, status: MemoryStatus, scope: &str| {
            let mut m = nm(body);
            m.status = status;
            m.scope = scope.into();
            m
        };
        let m_active = s
            .add_memory(&mem("u1 active", MemoryStatus::Active, "personal:u1"))
            .unwrap();
        let m_pending = s
            .add_memory(&mem("u1 pending", MemoryStatus::Pending, "personal:u1"))
            .unwrap();
        let m_conflict = s
            .add_memory(&mem("u1 conflict", MemoryStatus::Conflict, "personal:u1"))
            .unwrap();
        let m_archived = s
            .add_memory(&mem("u1 archived", MemoryStatus::Archived, "personal:u1"))
            .unwrap();
        let m_subtree = s
            .add_memory(&mem("u1 子树", MemoryStatus::Active, "personal:u1:proj"))
            .unwrap();
        // 他人与共享：零混入面（u11 锁前缀-冒号边界）
        s.add_memory(&mem("u2 私有", MemoryStatus::Active, "personal:u2"))
            .unwrap();
        s.add_memory(&mem("前缀边界他人", MemoryStatus::Active, "personal:u11"))
            .unwrap();
        s.add_memory(&mem("团队共享", MemoryStatus::Active, "team:eng"))
            .unwrap();
        s.add_memory(&mem("项目共享", MemoryStatus::Active, "project:lingtai"))
            .unwrap();
        // transcripts：u1/u2 各一（owner 已区分 upsert 键，session 再显式区分）
        s.upsert_transcript(&nt_owner("u1", "s-u1", "u1 会话内容"))
            .unwrap();
        s.upsert_transcript(&nt_owner("u2", "s-u2", "u2 会话内容"))
            .unwrap();

        let bundle = s.export_user_data("u1").unwrap();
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
            "恰收四态 + 子树 5 行（他人/共享/前缀边界零混入）"
        );
        assert!(
            bundle
                .memories
                .iter()
                .all(|m| m.scope == "personal:u1" || m.scope == "personal:u1:proj"),
            "幸存行 scope 全在 personal:u1 根/子树"
        );
        for st in [
            MemoryStatus::Active,
            MemoryStatus::Pending,
            MemoryStatus::Conflict,
            MemoryStatus::Archived,
        ] {
            assert!(
                bundle.memories.iter().any(|m| m.status == st),
                "全 status 口径：{st:?} 在列（数据主体有权拿到全部）"
            );
        }
        assert_eq!(bundle.transcripts.len(), 1, "transcripts 恰 owner=u1 一行");
        assert_eq!(bundle.transcripts[0].owner, "u1");
        assert_eq!(bundle.transcripts[0].content, "u1 会话内容");

        // 空用户 → 空 bundle（用户存在性 404 在 serve 面，DAO 不判）
        let empty = s.export_user_data("nobody").unwrap();
        assert!(
            empty.memories.is_empty() && empty.transcripts.is_empty(),
            "空用户 = 空 bundle（两 vec 均空，不报错）"
        );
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
    fn purge_version(s: &SqliteStore, id: &str, scope: &str, actor: &str) {
        let m = purge_mem("追加版本后的新行", MemoryStatus::Active, scope);
        s.update_memory(id, &m, actor, "m56-test").unwrap();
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

    /// （M56 Task 2，spec §2/§6）memories 档：personal:<u1> 行/versions/
    /// vectors 零残留（FK 序验证）；触碰 u1 记忆的边零残留、他人间边保留；
    /// 图谱 personal 清（判主同谓词——子树同删）、`team:t` 图谱与记忆行数
    /// 不变（R-M56-5 正面锁）；transcripts 不动（R-M56-3 两档边界）；
    /// users/user_tokens 行不动（R-M56-8）；幸存共享记忆版本链匿名化；
    /// tombstone counts 与实删数一致、actor=operator；purge 后常规读写
    /// 不炸。与 pg.rs harness 同族用例逐断言等价。
    #[test]
    fn purge_user_data_memories_scope_fk_order_and_shared_intact() {
        let s = tmp_store();
        // u1：active 两条（边端点）+ 子树 conflict（M32 三段归首段
        // owner）——共 3 行；边两端 scope 须一致（R-M21-5），子树行不
        // 作边端点
        let m1 = s
            .add_memory(&purge_mem("u1 主行", MemoryStatus::Active, "personal:u1"))
            .unwrap();
        let m2 = s
            .add_memory(&purge_mem("u1 次行", MemoryStatus::Active, "personal:u1"))
            .unwrap();
        let m3 = s
            .add_memory(&purge_mem(
                "u1 子树冲突",
                MemoryStatus::Conflict,
                "personal:u1:proj",
            ))
            .unwrap();
        // 前缀边界他人：personal:u11 不误收（substr+冒号判主，R-M56-9）
        let m11 = s
            .add_memory(&purge_mem("u11 边界", MemoryStatus::Active, "personal:u11"))
            .unwrap();
        // u2 两条（他人间边端点）
        let m4 = s
            .add_memory(&purge_mem("u2 甲", MemoryStatus::Active, "personal:u2"))
            .unwrap();
        let m5 = s
            .add_memory(&purge_mem("u2 乙", MemoryStatus::Active, "personal:u2"))
            .unwrap();
        // team 两条（共享资产 + 幸存版本链宿主）
        let t1 = s
            .add_memory(&purge_mem("团队一", MemoryStatus::Active, "team:t"))
            .unwrap();
        let t2 = s
            .add_memory(&purge_mem("团队二", MemoryStatus::Active, "team:t"))
            .unwrap();
        // 版本链：u1 个人行 1 条（随删）+ team 幸存行 1 条（actor=human:u1
        // → 匿名化）+ u2 行 1 条（他人不动）
        purge_version(&s, &m1.id, "personal:u1", "human:u1");
        purge_version(&s, &t1.id, "team:t", "human:u1");
        purge_version(&s, &m4.id, "personal:u2", "human:u2");
        // 向量：u1 两条 + team 一条
        s.upsert_vector(&m1.id, 2, &[0.1, 0.9]).unwrap();
        s.upsert_vector(&m3.id, 2, &[0.2, 0.8]).unwrap();
        s.upsert_vector(&t1.id, 2, &[0.3, 0.7]).unwrap();
        // 边：u1 内 1 条（随删）+ u2 间 1 条（保留）+ team 1 条（保留）
        s.replace_edges(&m1.id, &[new_edge(&m2.id, 0.5)]).unwrap();
        s.replace_edges(&m4.id, &[new_edge(&m5.id, 0.6)]).unwrap();
        s.replace_edges(&t1.id, &[new_edge(&t2.id, 0.7)]).unwrap();
        // 图谱：personal:u1 两实体一关系（随删）+ team:t 两实体一关系（保留）
        let e1 = s.upsert_entity("张三", "personal:u1", None).unwrap();
        let e2 = s.upsert_entity("李四", "personal:u1", None).unwrap();
        s.insert_relation(&e1, &e2, "协作", &m1.id, "personal:u1")
            .unwrap();
        let e3 = s.upsert_entity("王五", "team:t", None).unwrap();
        let e4 = s.upsert_entity("赵六", "team:t", None).unwrap();
        s.insert_relation(&e3, &e4, "汇报", &t1.id, "team:t")
            .unwrap();
        // transcripts：u1/u2 各一（memories 档不动——R-M56-3）
        s.upsert_transcript(&nt_owner("u1", "s-u1", "u1 会话"))
            .unwrap();
        s.upsert_transcript(&nt_owner("u2", "s-u2", "u2 会话"))
            .unwrap();
        // events：user.created（actor=u1，actor+payload 双改）/ user.created
        // （actor=admin 但 payload.username=u1——payload 键判主的改写面）/
        // memory.feedback（payload.memory_id 不动）/ 他人事件（不动）
        s.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "username": "u1" }),
        })
        .unwrap();
        s.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:admin".into(),
            payload: serde_json::json!({ "username": "u1", "is_admin": false }),
        })
        .unwrap();
        s.append_event(&NewEvent {
            kind: "memory.feedback".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "memory_id": t1.id, "signal": "adopted" }),
        })
        .unwrap();
        s.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:u2".into(),
            payload: serde_json::json!({ "username": "u2" }),
        })
        .unwrap();
        // users/user_tokens 在场（R-M56-8：purge 不动）
        s.create_user("u1", &"a".repeat(64), false, None).unwrap();
        s.create_user("u2", &"b".repeat(64), false, None).unwrap();

        let counts = s
            .purge_user_data("u1", PurgeScope::Memories, "human:admin")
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
                entity_aliases: 0,
                transcripts: 0,
                handoffs: 0,
                events_anonymized: 3,
                surviving_versions_anonymized: 1,
            },
            "counts 与实删数一致（events 3 = actor 改写 2 + payload 键改写 1）"
        );

        // 残留：personal 子树零残留（含子树/冲突行）；u11/u2/team 不动
        let bundle = s.export_user_data("u1").unwrap();
        assert!(bundle.memories.is_empty(), "personal:<u1> 记忆零残留");
        assert_eq!(bundle.transcripts.len(), 1, "memories 档不动 transcripts");
        assert_eq!(
            s.export_user_data("u2").unwrap().memories.len(),
            2,
            "他人记忆不动"
        );
        assert!(
            s.get_memory_quiet(&m11.id).unwrap().is_some(),
            "前缀边界 personal:u11 不误删"
        );
        assert!(s.get_memory_quiet(&t1.id).unwrap().is_some());
        assert!(s.get_memory_quiet(&t2.id).unwrap().is_some());
        // 版本链：u1 行零残留；幸存行匿名化；他人不动
        assert!(s.list_versions(&m1.id).unwrap().is_empty());
        assert!(s.list_versions(&m2.id).unwrap().is_empty());
        assert!(s.list_versions(&m3.id).unwrap().is_empty());
        let tv = s.list_versions(&t1.id).unwrap();
        assert_eq!(tv.len(), 1);
        assert_eq!(
            tv[0].1, "human:purged:bb82030d",
            "幸存版本链 actor 匿名化（sha256(u1)[..8] = bb82030d）"
        );
        assert_eq!(
            s.list_versions(&m4.id).unwrap()[0].1,
            "human:u2",
            "他人版本链不动"
        );
        // 向量：u1 零残留、team 保留
        let vids: Vec<String> = s
            .get_all_vectors()
            .unwrap()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect();
        assert!(
            !vids.contains(&m1.id) && !vids.contains(&m3.id),
            "u1 向量零残留"
        );
        assert!(vids.contains(&t1.id), "team 向量保留");
        // 边：触达 u1 记忆零残留；他人/team 边保留
        assert!(
            s.edges_for(&[m1.id.clone(), m2.id.clone()], 1)
                .unwrap()
                .is_empty(),
            "触达 u1 记忆的边零残留"
        );
        assert_eq!(
            s.edges_for(&[m4.id.clone(), m5.id.clone()], 1)
                .unwrap()
                .len(),
            1,
            "他人间边保留"
        );
        assert_eq!(
            s.edges_for(&[t1.id.clone(), t2.id.clone()], 1)
                .unwrap()
                .len(),
            1,
            "team 边保留"
        );
        // 图谱：personal 清、team 不动（R-M56-5 正面锁）
        assert!(s.entities_for("personal:u1", None).unwrap().is_empty());
        assert!(
            s.relations_from_entities("personal:u1", &[e1.clone(), e2.clone()], 1)
                .unwrap()
                .is_empty(),
            "personal:<u1> entity_relations 零残留"
        );
        assert_eq!(s.entities_for("team:t", None).unwrap().len(), 2);
        assert_eq!(
            s.relations_from_entities("team:t", &[e3.clone(), e4.clone()], 1)
                .unwrap()
                .len(),
            1,
            "team:t 图谱不动"
        );
        // events 匿名化读回
        let created = s.list_events_by_kind("user.created", 10).unwrap();
        let u1_rows: Vec<_> = created
            .iter()
            .filter(|e| {
                e.payload.get("username").and_then(|v| v.as_str()) == Some("human:purged:bb82030d")
            })
            .collect();
        assert_eq!(
            u1_rows.len(),
            2,
            "u1 的 user.created 两行 payload.username 均改 purged 形态"
        );
        assert!(
            u1_rows.iter().any(|e| e.actor == "human:purged:bb82030d"),
            "actor=human:u1 行 actor 同改"
        );
        assert!(
            u1_rows.iter().any(|e| e.actor == "human:admin"),
            "actor=human:admin 行 actor 不动（payload.username 键判主）"
        );
        let admin_row = u1_rows
            .iter()
            .find(|e| e.actor == "human:admin")
            .expect("payload 带 is_admin 的行在场");
        assert_eq!(
            admin_row.payload.get("is_admin"),
            Some(&serde_json::json!(false)),
            "白名单改写只动 username 键（其余键原样）"
        );
        let fb = s.list_events_by_kind("memory.feedback", 10).unwrap();
        assert_eq!(fb.len(), 1);
        assert_eq!(fb[0].actor, "human:purged:bb82030d");
        assert_eq!(
            fb[0].payload.get("memory_id").and_then(|v| v.as_str()),
            Some(t1.id.as_str()),
            "memory.feedback payload.memory_id 不动（非白名单 kind）"
        );
        assert_eq!(
            created.iter().filter(|e| e.actor == "human:u2").count(),
            1,
            "他人事件不动"
        );
        // tombstone：counts 与返回值同源、actor=operator、hash 形态
        let ts = s.list_events_by_kind("user.purged", 10).unwrap();
        assert_eq!(ts.len(), 1);
        assert_eq!(ts[0].actor, "human:admin", "tombstone actor = 操作超管");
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
                "entities": 2, "entity_relations": 1, "entity_aliases": 0,
                "transcripts": 0, "handoffs": 0,
                "events_anonymized": 3, "surviving_versions_anonymized": 1,
            })),
            "tombstone counts 十一键与实删数一致（entity_aliases M89 增）"
        );
        // FK 序验证：purge 后常规读写不炸（issue_token/find_user_by_token_hash
        // 照常 + 新记忆/版本快照照常）
        let _tid = s
            .issue_token("u2", &"e".repeat(64), "post-purge", None)
            .unwrap();
        let u = s.find_user_by_token_hash(&"e".repeat(64)).unwrap().unwrap();
        assert_eq!(u.username, "u2");
        let fresh = s
            .add_memory(&purge_mem("purge 后新写", MemoryStatus::Active, "team:t"))
            .unwrap();
        purge_version(&s, &fresh.id, "team:t", "human:admin");
        assert_eq!(s.list_versions(&fresh.id).unwrap().len(), 1);
        // R-M56-8：u1 的 users/user_tokens 行原样
        assert!(s.get_user("u1").unwrap().is_some());
        assert_eq!(s.list_tokens("u1").unwrap().len(), 1);
        assert!(
            s.find_user_by_token_hash(&"a".repeat(64))
                .unwrap()
                .is_some()
        );
    }

    // ---- M83：transcripts 保留清理（tombstone 化 + 两档豁免）----

    /// 测试夹具：直改 transcripts.at（存储层墙钟不可注入，测试经直 SQL
    /// 写目标时刻——Z 纳秒归一形态与生产同形）。
    fn set_transcript_at(s: &SqliteStore, id: &str, at: &str) {
        let c = s.inner.conn.lock().unwrap();
        c.execute(
            "UPDATE transcripts SET at = ?1 WHERE id = ?2",
            rusqlite::params![at, id],
        )
        .unwrap();
    }

    /// （M83，R-M83-2..5/7）清理语义总测：过期行 tombstone 化（content
    /// 清空、元数据留驻、purged_at 落时刻）；被 active 记忆 `lt:t:` 指针
    /// 引用豁免（**双形态 R-M91-18**：旧行 id 指针 + M91 内容寻址
    /// session_id 指针——eval h 臂读数污染案的回归锁）；dream 水位未追
    /// 豁免；未到期不动；幂等重跑恒 0；list 默认滤 purged /
    /// include_purged 可见；unprocessed 排除。
    #[test]
    fn purge_expired_transcripts_semantics() {
        let s = tmp_store();
        // 造行序 = ULID 单调序：normal → cc → refd → unenc → recent
        // 造行序 = ULID 时序：2ms 间隔确保时间戳递增（同毫秒内字典序
        // 非确定——水位比较依赖 id 序 = 生成序，PG 版同款 sleep）
        let r_normal = s.upsert_transcript(&nt("s-normal", "正常过期")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let r_cc = s
            .upsert_transcript(&nt("s-cc", "新代指针引用豁免"))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let r_refd = s.upsert_transcript(&nt("s-refd", "被引用豁免")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let r_unenc = s.upsert_transcript(&nt("s-unenc", "未提炼豁免")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let r_recent = s.upsert_transcript(&nt("s-recent", "未到期")).unwrap();
        let old = "2026-10-19T00:00:00.000000000Z"; // now-40d（< cutoff）
        let fresh = "2026-11-25T00:00:00.000000000Z"; // now-3d（> cutoff）
        for (r, at) in [
            (&r_normal, old),
            (&r_cc, old),
            (&r_refd, old),
            (&r_unenc, old),
            (&r_recent, fresh),
        ] {
            set_transcript_at(&s, &r.id, at);
        }
        // 水位 = r_refd.id：normal/cc/refd 已提炼；unenc/recent 未提炼（豁免）
        s.set_dream_state("enc:o:default", &r_refd.id).unwrap();
        // active 记忆引用 r_refd（旧行 id 指针——LIKE 锚定可判定面）
        let mut m = purge_mem("引用宿主", MemoryStatus::Active, "personal:default");
        m.sources = vec![format!("lt:t:mac1:20261019:{}", r_refd.id)];
        s.add_memory(&m).unwrap();
        // active 记忆引用 r_cc（M91 内容寻址指针 `lt:t:<session_id>:<hash>`
        // ——R-M91-18 前该形态豁免失配段被清、指针回溯只剩 purged 占位）
        let mut m_cc = purge_mem("新代指针宿主", MemoryStatus::Active, "personal:default");
        m_cc.sources = vec![format!("lt:t:mac1:s-cc:{}", "ab".repeat(8))];
        s.add_memory(&m_cc).unwrap();

        let now = "2026-11-28T12:00:00.000000000Z";
        let n = s.purge_expired_transcripts(30, 100, now).unwrap();
        assert_eq!(n, 1, "仅 normal 过期且无豁免");

        let purged = s.get_transcript(&r_normal.id).unwrap().unwrap();
        assert_eq!(purged.content, "", "content 清空");
        assert!(purged.purged_at.is_some(), "purged_at 落时刻");
        assert_eq!(purged.machine, "mac1", "元数据留驻");
        assert_eq!(purged.owner, "default");
        for r in [&r_cc, &r_refd, &r_unenc, &r_recent] {
            let row = s.get_transcript(&r.id).unwrap().unwrap();
            assert!(row.purged_at.is_none(), "{} 不应被清理", r.id);
            assert!(!row.content.is_empty(), "{} 原文应保留", r.id);
        }
        // 幂等：tombstone 行不再入候选
        assert_eq!(s.purge_expired_transcripts(30, 100, now).unwrap(), 0);

        // list 默认滤 purged；include_purged 可见（摘要带 purged_at）
        let listed = s
            .list_transcripts(&TranscriptFilter::default(), 10, 0)
            .unwrap();
        assert_eq!(listed.len(), 4);
        assert!(listed.iter().all(|t| t.id != r_normal.id));
        let f = TranscriptFilter {
            include_purged: true,
            ..TranscriptFilter::default()
        };
        let listed = s.list_transcripts(&f, 10, 0).unwrap();
        assert_eq!(listed.len(), 5);
        assert!(
            listed
                .iter()
                .any(|t| t.id == r_normal.id && t.purged_at.is_some()),
            "include_purged 面应见 tombstone 行及 purged_at"
        );

        // unprocessed 排除 purged（dream 不再提炼过期行，R-M83-7）
        let un = s.unprocessed_transcripts(None, 100, false).unwrap();
        assert!(
            un.iter().all(|t| t.id != r_normal.id),
            "purged 行不得再入 encode 候选"
        );

        // count 与 purge 同口径（预警面）：此刻仅剩 0（已清）
        assert_eq!(s.count_expired_transcripts(30, now).unwrap(), 0);
    }

    /// （M83，R-M83-3/4 边界）非 active 引用不豁免（deprecated 记忆的
    /// 溯源断链可接受——占位仍在）；无水位 owner 全豁免（从未提炼）；
    /// count 与 purge 同口径；batch 分轮收敛。
    #[test]
    fn purge_expired_transcripts_exemptions_and_batching() {
        let s = tmp_store();
        // owner=bob 无水位：过期也不清（未提炼——水位豁免的 owner 维度）
        let r_bob = s
            .upsert_transcript(&nt_owner("bob", "s-bob", "他人未提炼"))
            .unwrap();
        // default 的过期行：被 archived（非 active）记忆引用（不豁免）
        let r_dep = s.upsert_transcript(&nt("s-dep", "非 active 引用")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let r_bare = s.upsert_transcript(&nt("s-bare", "无引用")).unwrap();
        let old = "2026-10-19T00:00:00.000000000Z";
        for r in [&r_bob, &r_dep, &r_bare] {
            set_transcript_at(&s, &r.id, old);
        }
        // 水位盖过 default 全部行（已提炼——排除水位豁免干扰）
        s.set_dream_state("enc:o:default", &r_bare.id).unwrap();
        let mut m = purge_mem("弃用引用", MemoryStatus::Archived, "personal:default");
        m.sources = vec![format!("lt:t:mac1:20261019:{}", r_dep.id)];
        s.add_memory(&m).unwrap();

        let now = "2026-11-28T12:00:00.000000000Z";
        // 预警口径：bob 豁免不计；dep/bare 各计 1
        assert_eq!(s.count_expired_transcripts(30, now).unwrap(), 2);
        // batch=1 分轮：两轮各清 1，第三轮 0（收敛）
        assert_eq!(s.purge_expired_transcripts(30, 1, now).unwrap(), 1);
        assert_eq!(s.purge_expired_transcripts(30, 1, now).unwrap(), 1);
        assert_eq!(s.purge_expired_transcripts(30, 1, now).unwrap(), 0);
        // bob 行未动（无水位全豁免）
        let row = s.get_transcript(&r_bob.id).unwrap().unwrap();
        assert!(row.purged_at.is_none() && !row.content.is_empty());
        // dep 被清（非 active 引用不豁免）
        let row = s.get_transcript(&r_dep.id).unwrap().unwrap();
        assert!(row.purged_at.is_some(), "archived（非 active）引用不豁免");
    }

    /// （M91 T6）[`SqliteStore::purge_expired_transcripts_ids`]：与 u64
    /// 形态同谓词同批次同豁免——返回实际 tombstone 化的行 id 集（保留
    /// 清理的索引联动消费面，[`crate::Lingtai::deindex_transcript`]）；
    /// 行确已清（content 空 + purged_at 落时刻）；幂等重跑空集；u64
    /// 形态 = len（两形态逐调用等价）。
    #[test]
    fn purge_expired_transcripts_ids_form() {
        let s = tmp_store();
        // 造行序 = ULID 单调序（2ms 间隔确保 id 序 = 生成序）
        let r1 = s.upsert_transcript(&nt("s-ids-a", "过期甲")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let r2 = s.upsert_transcript(&nt("s-ids-b", "过期乙")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let r_new = s.upsert_transcript(&nt("s-ids-new", "未到期")).unwrap();
        let old = "2026-10-19T00:00:00.000000000Z"; // now-40d（< cutoff）
        let fresh = "2026-11-25T00:00:00.000000000Z"; // now-3d（> cutoff）
        for (r, at) in [(&r1, old), (&r2, old), (&r_new, fresh)] {
            set_transcript_at(&s, &r.id, at);
        }
        // 水位 = r2.id：r1/r2 已提炼；r_new 未提炼（豁免）
        s.set_dream_state("enc:o:default", &r2.id).unwrap();

        let now = "2026-11-28T12:00:00.000000000Z";
        let ids = s.purge_expired_transcripts_ids(30, 100, now).unwrap();
        assert_eq!(ids.len(), 2, "仅 r1/r2 过期且无豁免：{ids:?}");
        assert!(ids.contains(&r1.id) && ids.contains(&r2.id), "{ids:?}");
        assert!(!ids.contains(&r_new.id), "未到期不入 id 集：{ids:?}");
        // 行确已 tombstone 化（ids 形态与 u64 形态共享同一条 UPDATE）
        for r in [&r1, &r2] {
            let row = s.get_transcript(&r.id).unwrap().unwrap();
            assert_eq!(row.content, "", "{} content 清空", r.id);
            assert!(row.purged_at.is_some(), "{} purged_at 落时刻", r.id);
        }
        // 幂等重跑空集；u64 形态 = len（两形态逐调用等价）
        assert!(
            s.purge_expired_transcripts_ids(30, 100, now)
                .unwrap()
                .is_empty()
        );
        assert_eq!(s.purge_expired_transcripts(30, 100, now).unwrap(), 0);
    }

    /// （M56 Task 2，spec §2/§6）full 档增量：transcripts 恰 owner=u1 清
    /// （u2 不动）+ handoffs 双向清（from/to=u1；纯他人交接保留）；幂等
    /// 重跑全计数 0、tombstone 再落、已是 purged 形态不重算（值稳定）。
    /// 与 pg.rs harness 同族用例逐断言等价。
    #[test]

    fn purge_user_data_full_scope_transcripts_handoffs_and_idempotent() {
        let s = tmp_store();
        let _m1 = s
            .add_memory(&purge_mem("u1 唯一", MemoryStatus::Active, "personal:u1"))
            .unwrap();
        s.add_memory(&purge_mem("u2 私有", MemoryStatus::Active, "personal:u2"))
            .unwrap();
        let t1 = s
            .add_memory(&purge_mem("团队宿主", MemoryStatus::Active, "team:t"))
            .unwrap();
        purge_version(&s, &t1.id, "team:t", "human:u1");
        s.upsert_transcript(&nt_owner("u1", "s-u1", "u1 会话"))
            .unwrap();
        s.upsert_transcript(&nt_owner("u2", "s-u2", "u2 会话"))
            .unwrap();
        let a1 = s.create_handoff(&purge_handoff("u1", "u2")).unwrap();
        s.create_handoff(&purge_handoff("u2", "u1")).unwrap();
        // R-M56-10：纯他人交接单 b 以被 u1 抹除的 a1 为父（parent 是审计
        // 元数据引用）→ purge 须置空 b 的父引用而非被 FK 卡死
        let mut b_new = purge_handoff("u2", "u3");
        b_new.parent_handoff_id = Some(a1.id.clone());
        let b = s.create_handoff(&b_new).unwrap();
        s.append_event(&NewEvent {
            kind: "user.created".into(),
            actor: "human:u1".into(),
            payload: serde_json::json!({ "username": "u1" }),
        })
        .unwrap();
        s.create_user("u1", &"c".repeat(64), false, None).unwrap();

        let counts = s
            .purge_user_data("u1", PurgeScope::Full, "human:admin")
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
            "full 档 = memories 档全部 + transcripts + handoffs（双向）"
        );
        let bundle = s.export_user_data("u1").unwrap();
        assert!(
            bundle.memories.is_empty() && bundle.transcripts.is_empty(),
            "full 档 u1 记忆与转录全清"
        );
        assert_eq!(
            s.export_user_data("u2").unwrap().transcripts.len(),
            1,
            "u2 transcripts 不动"
        );
        let all = s.list_handoffs_all(&[]).unwrap();
        assert_eq!(all.len(), 1, "纯他人交接保留");
        assert_eq!(
            (all[0].from_user.as_str(), all[0].to_user.as_str()),
            ("u2", "u3")
        );
        assert_eq!(
            all[0].id, b.id,
            "幸存交接单 = 引用了被抹除父单的 b（R-M56-10 场景）"
        );
        assert_eq!(
            all[0].parent_handoff_id, None,
            "R-M56-10：幸存交接单的父引用置空（悬空容忍家族），purge 不被 FK 卡死"
        );
        assert!(
            s.list_handoffs("u1", "all", &[]).unwrap().is_empty(),
            "u1 双向交接全清"
        );
        let created = s.list_events_by_kind("user.created", 10).unwrap();
        assert_eq!(
            (
                created[0].actor.as_str(),
                created[0].payload.get("username")
            ),
            (
                "human:purged:bb82030d",
                Some(&serde_json::json!("human:purged:bb82030d"))
            ),
            "actor 与 payload.username 双改"
        );

        // 幂等重跑：全计数 0、tombstone 再落一条、purged 形态不重算（值稳定）
        let again = s
            .purge_user_data("u1", PurgeScope::Full, "human:admin")
            .unwrap();
        assert_eq!(
            again,
            PurgeCounts::default(),
            "幂等重跑对空集操作 = 各计数全 0"
        );
        assert_eq!(
            s.list_events_by_kind("user.purged", 10).unwrap().len(),
            2,
            "幂等重跑 tombstone 再落一条"
        );
        let created2 = s.list_events_by_kind("user.created", 10).unwrap();
        assert_eq!(
            created2[0].actor, "human:purged:bb82030d",
            "已是 purged 形态不重算（幂等重跑后值稳定）"
        );
        assert_eq!(
            created2[0].payload.get("username"),
            Some(&serde_json::json!("human:purged:bb82030d"))
        );
        // R-M56-8：users/user_tokens 不动（重跑也不动）
        assert!(s.get_user("u1").unwrap().is_some());
        assert_eq!(s.list_tokens("u1").unwrap().len(), 1);
    }

    /// （M56 终审小修，I-1/M-1）purge 清 gen_cache L0 摘要缓存与
    /// dream_state per-owner 水位键（两档均清——L0 摘要与水位都随 owner
    /// 走，不分档）：u1 键族零残留（enc:o:<u> 精确 + `:t:` 会话子键 +
    /// pf/lk/ent:o:<u>）；他人（u2 / 前缀边界 u11）与团队命名空间
    /// （pf:o:team:eng 等）及非 per-owner 族（decay_cursor 全局游标）
    /// 保留；幂等重跑零残留照旧。与 pg.rs harness 同族用例逐断言等价。
    #[test]
    fn purge_user_data_clears_gen_cache_and_dream_state_owner_keys() {
        let s = tmp_store();
        // 预置：u1 键族（gen_cache 两参数行 + dream_state 四族五行）+
        // 他人 u2 / 前缀边界 u11 / 团队 / 全局游标
        let seed_u1 = || {
            s.set_gen_cache("l0:o=u1:s=0:l=0", r#"{"summary":"u1 摘要"}"#, "fp-1")
                .unwrap();
            s.set_gen_cache("l0:o=u1:s=8:l=15", r#"{"summary":"u1 摘要二"}"#, "fp-2")
                .unwrap();
            s.set_dream_state("enc:o:u1", "42").unwrap();
            s.set_dream_state("enc:o:u1:t:mac-1:s-9", "hash-u1")
                .unwrap();
            s.set_dream_state("pf:o:u1", "2026-01-01T00:00:00Z")
                .unwrap();
            s.set_dream_state("lk:o:u1", "wm-u1").unwrap();
            s.set_dream_state("ent:o:u1", "wm-u1").unwrap();
        };
        seed_u1();
        s.set_gen_cache("l0:o=u11:s=0:l=0", r#"{"summary":"u11 摘要"}"#, "fp-3")
            .unwrap();
        s.set_gen_cache("l0:o=u2:s=0:l=0", r#"{"summary":"u2 摘要"}"#, "fp-4")
            .unwrap();
        s.set_dream_state("enc:o:u2", "7").unwrap();
        s.set_dream_state("pf:o:u2", "wm-u2").unwrap();
        s.set_dream_state("lk:o:u2", "wm-u2").unwrap();
        s.set_dream_state("ent:o:u2", "wm-u2").unwrap();
        s.set_dream_state("enc:o:u11", "9").unwrap();
        s.set_dream_state("pf:o:team:eng", "wm-team").unwrap();
        s.set_dream_state("lk:o:team:eng", "wm-team").unwrap();
        s.set_dream_state("ent:o:team:eng", "wm-team").unwrap();
        s.set_dream_state("decay_cursor", "01ABC").unwrap();

        let assert_residue = |stage: &str| {
            assert!(
                s.get_gen_cache("l0:o=u1:s=0:l=0").unwrap().is_none()
                    && s.get_gen_cache("l0:o=u1:s=8:l=15").unwrap().is_none(),
                "{stage}：u1 的 gen_cache L0 摘要键零残留"
            );
            for k in [
                "enc:o:u1",
                "enc:o:u1:t:mac-1:s-9",
                "pf:o:u1",
                "lk:o:u1",
                "ent:o:u1",
            ] {
                assert!(
                    s.get_dream_state(k).unwrap().is_none(),
                    "{stage}：u1 的 dream_state 键 {k} 零残留"
                );
            }
        };
        let assert_others = || {
            assert!(s.get_gen_cache("l0:o=u2:s=0:l=0").unwrap().is_some());
            assert!(
                s.get_gen_cache("l0:o=u11:s=0:l=0").unwrap().is_some(),
                "前缀边界 l0:o=u11 不误删"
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
                    s.get_dream_state(k).unwrap().as_deref(),
                    Some(v),
                    "他人/团队/非 per-owner 键 {k} 保留"
                );
            }
        };

        // memories 档即清（不分档）
        s.purge_user_data("u1", PurgeScope::Memories, "human:admin")
            .unwrap();
        assert_residue("memories 档");
        assert_others();
        // full 档同清：重播种后再 purge 验证两档一致
        seed_u1();
        s.purge_user_data("u1", PurgeScope::Full, "human:admin")
            .unwrap();
        assert_residue("full 档");
        assert_others();
        // 幂等重跑：零残留照旧、保留面不动
        s.purge_user_data("u1", PurgeScope::Memories, "human:admin")
            .unwrap();
        assert_residue("幂等重跑");
        assert_others();
    }

    /// （M53）escape_like 单测：`%`/`_`/`\` 前加 `\`，其余（含中文）原样。
    #[test]
    fn escape_like_escapes_wildcards_and_backslash() {
        assert_eq!(escape_like("100%_x\\"), "100\\%\\_x\\\\");
        assert_eq!(escape_like("普通 abc"), "普通 abc");
        assert_eq!(escape_like(""), "");
    }

    /// （M14，spec §12.10-2）前缀查询返回完整行（含 status，按 id 升序）；
    /// 与既有 memories_by_source 同命中集；数组任一元素命中即整行入选。
    #[test]
    fn memories_by_source_prefix_returns_rows_with_status() {
        let s = tmp_store();
        let mut m1 = nm("新格式命中");
        m1.sources = vec![
            "other:src".into(),
            format!("lt:t:mac1:s-1:{}", "ab".repeat(8)),
        ];
        let m1 = s.add_memory(&m1).unwrap();
        let mut m2 = nm("旧格式精确命中");
        m2.sources = vec!["lt:t:mac1:2026-11-19:01jdexample0000000000000".into()];
        let m2 = s.add_memory(&m2).unwrap();
        let mut m3 = nm("无关来源");
        m3.sources = vec!["lt:t:mac2:s-1:deadbeefdeadbeef".into()];
        s.add_memory(&m3).unwrap();

        let rows = s
            .memories_by_source_prefix("lt:t:mac1:s-1:")
            .unwrap()
            .iter()
            .map(|m| m.id.clone())
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            vec![m1.id.clone()],
            "仅新格式前缀命中（含多元素数组）"
        );

        let rows = s
            .memories_by_source_prefix("lt:t:mac1:2026-11-19:01jdexample0000000000000")
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, m2.id);
        assert_eq!(rows[0].status, MemoryStatus::Pending, "返回整行含 status");
        assert_eq!(rows[0].body, "旧格式精确命中");

        // 与既有 id 口径同命中集（宽前缀下三行全中）
        let ids = s.memories_by_source_prefix("lt:t:").unwrap();
        assert_eq!(
            ids.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            s.memories_by_source("lt:t:").unwrap(),
            "前缀语义与 memories_by_source 一致"
        );
        assert_eq!(
            ids.len(),
            3,
            "lt:t: 宽前缀三行全中（machine 维度由查询键收窄）"
        );
    }

    #[test]
    fn migration_v2_dedups_transcripts_and_enforces_unique() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            // 手工构造 v1 库：同 (mac1, s1) 三行重复 + 同 session 不同 machine + 另一 session
            let c = Connection::open(f.path()).unwrap();
            c.execute_batch(DDL).unwrap();
            let ins = |id: &str, machine: &str, sid: &str| {
                c.execute(
                    "INSERT INTO transcripts (id, machine, project, session_id, agent, content, at)
                     VALUES (?1, ?2, 'p', ?3, 'claude-code', 'c', '2026-11-15T00:00:00.000000000Z')",
                    params![id, machine, sid],
                )
                .unwrap();
            };
            ins("01jdz0m8ry4mq2xq5v2y8a9b1a", "mac1", "s1");
            ins("01jdz0m8ry4mq2xq5v2y8a9b1b", "mac1", "s1");
            ins("01jdz0m8ry4mq2xq5v2y8a9b1c", "mac1", "s1");
            ins("01jdz0m8ry4mq2xq5v2y8a9b1d", "mac2", "s1"); // 同 session 不同 machine：非重复
            ins("01jdz0m8ry4mq2xq5v2y8a9b1e", "mac1", "s2");
            c.pragma_update(None, "user_version", 1).unwrap();
        }
        let s = SqliteStore::open(f.path()).unwrap();
        assert_eq!(
            transcript_count(&s),
            3,
            "三行重复只留一行，另两行无关行不动"
        );
        assert!(
            s.get_transcript("01jdz0m8ry4mq2xq5v2y8a9b1c")
                .unwrap()
                .is_some(),
            "保留 id 最大（最新）的重复行"
        );
        assert!(
            s.get_transcript("01jdz0m8ry4mq2xq5v2y8a9b1a")
                .unwrap()
                .is_none()
        );
        assert!(
            s.get_transcript("01jdz0m8ry4mq2xq5v2y8a9b1d")
                .unwrap()
                .is_some(),
            "不同 machine 的同 session 行不是重复"
        );
        // 唯一索引生效：绕过 upsert 直接 INSERT 冲突行 → 报错
        //（M18 v10 起唯一索引为 (owner, machine, session_id)；本行
        // 未指定 owner → DEFAULT 'default'，与既有 (default, mac1, s1)
        // 行冲突——v2 语义在 owner 恒 default 下逐字节保留）
        {
            let c = s.inner.conn.lock().unwrap();
            let r = c.execute(
                "INSERT INTO transcripts (id, machine, project, session_id, agent, content, at)
                 VALUES ('01jdz0zzzzzzzzzzzzzzzzzzzzzz', 'mac1', 'p', 's1', 'a', 'c',
                         '2026-11-15T00:00:00.000000000Z')",
                [],
            );
            let err = r.expect_err("唯一索引应拒绝 (owner, machine, session_id) 冲突行");
            assert!(err.to_string().contains("UNIQUE"), "意外错误：{err}");
        }
        // 迁移幂等：把版本回拨到 1 再 open（模拟迁移中途崩溃后重跑），DELETE/索引均空转
        drop(s);
        Connection::open(f.path())
            .unwrap()
            .pragma_update(None, "user_version", 1)
            .unwrap();
        let s2 = SqliteStore::open(f.path()).unwrap();
        assert_eq!(transcript_count(&s2), 3, "重跑迁移不得再删任何行");
        let version: i64 = {
            let c = s2.inner.conn.lock().unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(version, SCHEMA_VERSION);
    }

    // ---- M2-4：dream_state kv（迁移 v3）+ 水位扫描 + sources 前缀判重 ----

    #[test]
    fn dream_state_roundtrip_and_migration_v3() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let s = SqliteStore::open(f.path()).unwrap();
        assert_eq!(s.get_dream_state("encode_watermark").unwrap(), None);
        s.set_dream_state("encode_watermark", "01jdz0aaaaaaaaaaaaaaaaaaaaaa")
            .unwrap();
        // 覆盖写（UPSERT 语义）
        s.set_dream_state("encode_watermark", "01jdz0bbbbbbbbbbbbbbbbbbbbbb")
            .unwrap();
        assert_eq!(
            s.get_dream_state("encode_watermark").unwrap().as_deref(),
            Some("01jdz0bbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(s.get_dream_state("other_key").unwrap(), None);

        // 模拟 v2 旧库：删表 + 版本回拨 → 重开迁移建回 dream_state 并推进到 v3
        drop(s);
        {
            let c = Connection::open(f.path()).unwrap();
            c.execute_batch("DROP TABLE dream_state;").unwrap();
            c.pragma_update(None, "user_version", 2).unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        assert_eq!(s2.get_dream_state("encode_watermark").unwrap(), None);
        s2.set_dream_state("k", "v").unwrap();
        assert_eq!(s2.get_dream_state("k").unwrap().as_deref(), Some("v"));
        let version: i64 = {
            let c = s2.inner.conn.lock().unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(version, SCHEMA_VERSION, "v2 库重开应一路迁移到当前版本");
    }

    // ---- M9-T2：scope_acl（迁移 v6 + DAO + CHECK 约束） ----

    /// v6 迁移 + DAO 全链：open 建 scope_acl；set UPSERT 覆盖；list 按
    /// (scope, user) 升序确定性返回；delete 幂等（缺行 Ok 空转）；非法入参
    /// （空 scope/user、不可存储 Role::None）明确报错；v5 库重开迁移补表。
    #[test]
    fn acl_roundtrip_and_migration_v6() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let s = SqliteStore::open(f.path()).unwrap();
        // 迁移建表 + 版本记账
        {
            let c = s.inner.conn.lock().unwrap();
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='scope_acl'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "open 应建 scope_acl 表（迁移 v6）");
        }
        assert!(s.list_acl().unwrap().is_empty());

        s.set_acl("team:eng", "alice", crate::backend::Role::Reader)
            .unwrap();
        s.set_acl("team:eng", "bob", crate::backend::Role::Writer)
            .unwrap();
        s.set_acl("personal:hjx", "carol", crate::backend::Role::Admin)
            .unwrap();
        // UPSERT：同 (scope,user) 覆盖 role
        s.set_acl("team:eng", "alice", crate::backend::Role::Admin)
            .unwrap();
        assert_eq!(
            s.list_acl().unwrap(),
            vec![
                crate::backend::AclRow {
                    scope: "personal:hjx".into(),
                    user: "carol".into(),
                    role: crate::backend::Role::Admin,
                },
                crate::backend::AclRow {
                    scope: "team:eng".into(),
                    user: "alice".into(),
                    role: crate::backend::Role::Admin,
                },
                crate::backend::AclRow {
                    scope: "team:eng".into(),
                    user: "bob".into(),
                    role: crate::backend::Role::Writer,
                },
            ],
            "list 按 (scope, user) 升序，UPSERT 覆盖后 alice=Admin"
        );

        // delete 幂等：缺行 Ok 空转
        s.delete_acl("team:eng", "alice").unwrap();
        s.delete_acl("team:eng", "alice").unwrap();
        let rest = s.list_acl().unwrap();
        assert_eq!(rest.len(), 2);
        assert!(!rest.iter().any(|r| r.user == "alice"));

        // 非法入参：空 scope / 空 user / Role::None（不可存储）
        for (scope, user, role) in [
            ("", "alice", crate::backend::Role::Reader),
            ("  ", "alice", crate::backend::Role::Reader),
            ("team:eng", "", crate::backend::Role::Reader),
            ("team:eng", "bob", crate::backend::Role::None),
        ] {
            let err = s.set_acl(scope, user, role).unwrap_err();
            assert!(
                matches!(
                    err.downcast_ref::<crate::model::CoreError>(),
                    Some(crate::model::CoreError::Invalid(_))
                ),
                "set_acl({scope:?},{user:?},{role:?}) 应 Invalid：{err:#}"
            );
        }

        // CHECK 约束（库级兜底）：绕过 DAO 直插越权 role → 报错
        {
            let c = s.inner.conn.lock().unwrap();
            let r = c.execute(
                "INSERT INTO scope_acl (scope, \"user\", role) VALUES ('x','y','owner')",
                [],
            );
            let err = r.expect_err("CHECK 约束应拒绝非法 role");
            assert!(err.to_string().contains("CHECK"), "意外错误：{err}");
        }

        // v5 旧库迁移链：删表 + 版本回拨 → 重开补建空表并推进到当前版本
        drop(s);
        {
            let c = Connection::open(f.path()).unwrap();
            c.execute_batch("DROP TABLE scope_acl;").unwrap();
            c.pragma_update(None, "user_version", 5).unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        assert!(
            s2.list_acl().unwrap().is_empty(),
            "补建为空表（v6 无数据搬运）"
        );
        s2.set_acl("team:ops", "dave", crate::backend::Role::Reader)
            .unwrap();
        assert_eq!(s2.list_acl().unwrap().len(), 1);
        let version: i64 = {
            let c = s2.inner.conn.lock().unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(version, SCHEMA_VERSION, "v5 库重开应迁移到 v6");
    }

    // ---- M48(spec §1):team_members + scope_meta(v15 迁移 + DAO + 自愈) ----

    /// v15 迁移 + M48 DAO 全链（trait 对象走 async 桥——
    /// acl_roundtrip_and_migration_v6 同区同族）：成员 UPSERT 覆盖 +
    /// team/user 升序确定性 + 删除幂等；档位 UPSERT 覆盖 + 删除（回缺省
    /// internal）；`user_version=15` 已记账但表被 DROP → 重开自愈补建
    /// **空表**（档位行不恢复、成员表不受牵连——M10-TA4 教义）。
    #[tokio::test]
    async fn v15_team_members_scope_meta_roundtrip_and_selfheal() {
        let dir = tempfile::tempdir().unwrap();
        let lt: std::sync::Arc<dyn StoreBackend> =
            Arc::new(SqliteStore::open(&dir.path().join("t.sqlite")).unwrap());
        // 成员 UPSERT 覆盖 + 全量升序 + 删除幂等
        lt.upsert_team_member("team:eng", "bob", Role::Writer)
            .await
            .unwrap();
        lt.upsert_team_member("team:eng", "bob", Role::Admin)
            .await
            .unwrap();
        lt.upsert_team_member("team:eng", "alice", Role::Reader)
            .await
            .unwrap();
        let rows = lt.list_team_members().await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].user, "alice");
        assert_eq!(rows[1].role, Role::Admin);
        assert_ne!(rows[1].created_at, rows[1].modified_at); // 首插定 vs 每写刷新
        lt.delete_team_member("team:eng", "ghost").await.unwrap(); // 幂等空转
        // 档位 UPSERT 覆盖 + 删除（回缺省）
        lt.upsert_scope_meta("team:eng", Visibility::Private, None)
            .await
            .unwrap();
        lt.upsert_scope_meta("team:eng", Visibility::Internal, None)
            .await
            .unwrap();
        assert_eq!(
            lt.list_scope_meta().await.unwrap()[0].visibility,
            Visibility::Internal
        );
        lt.delete_scope_meta("team:eng").await.unwrap();
        assert!(lt.list_scope_meta().await.unwrap().is_empty());
        // 自愈：DROP 后重开补建空表
        lt.upsert_scope_meta("project:x", Visibility::Private, None)
            .await
            .unwrap();
        drop(lt);
        let path = dir.path().join("t.sqlite");
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute("DROP TABLE scope_meta", []).unwrap();
        drop(raw);
        let lt2: std::sync::Arc<dyn StoreBackend> = Arc::new(SqliteStore::open(&path).unwrap());
        assert!(lt2.list_scope_meta().await.unwrap().is_empty());
        assert_eq!(lt2.list_team_members().await.unwrap().len(), 2);
    }

    #[test]
    fn two_seg_root_three_forms() {
        assert_eq!(crate::backend::two_seg_root("team:eng:lingtai"), "team:eng");
        assert_eq!(crate::backend::two_seg_root("project:x"), "project:x");
        assert_eq!(crate::backend::two_seg_root("team:eng"), "team:eng");
    }

    /// M13-TB：gen_cache 迁移 v7 + 自愈 + 幂等重放——v6 库重开推进到 v7、
    /// DAO 可用；`user_version=7` 已记账但表被 DROP → 重开补建**空表**
    /// （缓存行不恢复，下一请求重算补齐）；再重开幂等（数据不动）。
    #[test]
    fn gen_cache_migration_v7_self_heal_and_idempotent_replay() {
        let f = tempfile::NamedTempFile::new().unwrap();
        // v6 旧库（open 已推进到当前版本——回拨制造"v6 库重开"前置态）
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.pragma_update(None, "user_version", 6).unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        s2.set_gen_cache("l0:s=8:l=15", r#"{"summary":"摘要"}"#, "fp-1")
            .unwrap();
        assert_eq!(
            s2.get_gen_cache("l0:s=8:l=15")
                .unwrap()
                .unwrap()
                .fingerprint,
            "fp-1",
            "迁移后 DAO 可用"
        );
        let version: i64 = {
            let c = s2.inner.conn.lock().unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(version, SCHEMA_VERSION, "v6 库重开应迁移到 v7");

        // 自愈：版本账已记 v7 但表被 DROP → 重开补建空表（行不恢复）
        drop(s2);
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE gen_cache;").unwrap();
        }
        let s3 = SqliteStore::open(f.path()).unwrap();
        assert!(
            s3.get_gen_cache("l0:s=8:l=15").unwrap().is_none(),
            "自愈补建的是空表（缓存行不恢复）"
        );
        s3.set_gen_cache("l0:s=8:l=15", r#"{"summary":"重算"}"#, "fp-2")
            .unwrap();

        // 幂等重放：再重开无副作用、数据不动
        drop(s3);
        let s4 = SqliteStore::open(f.path()).unwrap();
        assert_eq!(
            s4.get_gen_cache("l0:s=8:l=15")
                .unwrap()
                .unwrap()
                .fingerprint,
            "fp-2",
            "重开不得丢缓存行"
        );
    }

    /// M15：users 迁移 v8 + DAO 全链——open 建表；create/get/list（username
    /// 升序）；find_by_token_hash 的 **disabled_at IS NULL 过滤**（禁用即
    /// 凭证失效）；reset 换 hash 后旧 hash 未命中；disable/enable 往返；
    /// delete 级联清 scope_acl 同名行且 memories 不动；admin 计数；缺用户
    /// 的 UPDATE/DELETE → NotFound。跨后端等价断言见 pg.rs 参数化用例。
    #[test]
    fn users_migration_v8_and_dao_cycle() {
        let s = tmp_store();
        // 迁移建表 + 版本记账（user_version = SCHEMA_VERSION）
        {
            let conn = s.inner.conn.lock().unwrap();
            let n: i64 = conn
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='users'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "open 应建 users 表（迁移 v8）");
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION);
        }
        assert!(s.list_users().unwrap().is_empty());

        // 建号：普通 + 超管
        s.create_user("alice", "hash-alice", false, None).unwrap();
        s.create_user("root", "hash-root", true, None).unwrap();
        assert_eq!(s.count_admin_users().unwrap(), 1, "仅 root 是超管");

        // find_by_token_hash：命中 / 未命中
        let alice = s.find_user_by_token_hash("hash-alice").unwrap().unwrap();
        assert_eq!(alice.username, "alice");
        assert!(!alice.is_admin);
        assert!(alice.disabled_at.is_none());
        assert!(s.find_user_by_token_hash("hash-nope").unwrap().is_none());

        // list：username 升序确定性
        let users = s.list_users().unwrap();
        assert_eq!(
            users
                .iter()
                .map(|u| u.username.as_str())
                .collect::<Vec<_>>(),
            vec!["alice", "root"]
        );

        // 禁用：find 过滤（凭证失效），get 仍可见（管理面）
        s.set_user_disabled("alice", true).unwrap();
        assert!(
            s.find_user_by_token_hash("hash-alice").unwrap().is_none(),
            "禁用即认证失效（disabled_at IS NULL 过滤）"
        );
        let got = s.get_user("alice").unwrap().unwrap();
        assert!(got.disabled_at.is_some(), "get 可见禁用状态");
        // 启用往返：恢复认证
        s.set_user_disabled("alice", false).unwrap();
        assert!(s.find_user_by_token_hash("hash-alice").unwrap().is_some());
        assert!(
            s.get_user("alice").unwrap().unwrap().disabled_at.is_none(),
            "enable 置 NULL"
        );

        // reset：换 hash 后旧 hash 不再命中（旧 token 即失效——M50 起
        // reset_user_token 吊销全部旧令牌 + 签发 label="reset" 新行）
        s.reset_user_token("alice", "hash-alice-2").unwrap();
        assert!(s.find_user_by_token_hash("hash-alice").unwrap().is_none());
        assert!(s.find_user_by_token_hash("hash-alice-2").unwrap().is_some());

        // 缺用户：UPDATE / DELETE 均 NotFound（CoreError → REST 404）
        for err in [
            s.reset_user_token("ghost", "h").unwrap_err(),
            s.set_user_disabled("ghost", true).unwrap_err(),
        ] {
            assert!(
                matches!(
                    err.downcast_ref::<crate::model::CoreError>(),
                    Some(crate::model::CoreError::NotFound(_))
                ),
                "缺用户应 NotFound：{err:#}"
            );
        }
        assert_eq!(s.delete_user_cascade("ghost").unwrap(), 0, "缺行删除 0 行");

        // 级联清理：scope_acl 同名 user 行随删，memories 软数据不动
        s.set_acl("team:eng", "alice", crate::backend::Role::Writer)
            .unwrap();
        s.set_acl("team:ops", "bob", crate::backend::Role::Reader)
            .unwrap();
        let m = s.add_memory(&nm("级联清理锚点")).unwrap();
        assert_eq!(s.delete_user_cascade("alice").unwrap(), 1);
        let rest = s.list_acl().unwrap();
        assert!(
            !rest.iter().any(|r| r.user == "alice"),
            "alice 的 ACL 行被级联清理"
        );
        assert!(rest.iter().any(|r| r.user == "bob"), "他人 ACL 行不受扰");
        assert!(s.get_user("alice").unwrap().is_none(), "物理删（行不存在）");
        assert!(
            s.get_memory(&m.id).unwrap().is_some(),
            "memories 软数据不动（R-M15-5）"
        );

        // 唯一索引兜底：同 token_hash 二次入库被库级约束拒绝
        let dup = s.create_user("carol", "hash-root", false, None);
        assert!(dup.is_err(), "token_hash UNIQUE 应拒绝重复");
    }

    /// R-M15-4 单语句化（审查裁定）：锁死判定与 disable/delete 写入融进
    /// **同一条条件语句**（`... AND (NOT is_admin OR (SELECT count(*) FROM
    /// users WHERE is_admin) > 1)`，rows_affected 判定）——唯一超管行拒
    /// （false，无副作用）；第二超管在账即放行；非超管恒放行；guard 删除
    /// 的 scope_acl 级联清理照走；计数含已禁用的超管行（Task A 语义保持）。
    #[test]
    fn users_lock_guard_single_statement_semantics() {
        let s = tmp_store();
        // 目标缺行 → false（0 行；调用方以前置 get_user 区分 404 与锁死）
        assert!(!s.disable_user_guard_last_admin("root").unwrap());
        assert!(!s.delete_user_cascade_guard_last_admin("root").unwrap());

        s.create_user("root", "hash-root", true, None).unwrap();
        s.create_user("alice", "hash-alice", false, None).unwrap();
        s.set_acl("team:eng", "alice", crate::backend::Role::Writer)
            .unwrap();
        // 唯一超管行：disable / delete 均 false 且无副作用
        assert!(
            !s.disable_user_guard_last_admin("root").unwrap(),
            "唯一超管禁用被拒"
        );
        assert!(
            s.get_user("root").unwrap().unwrap().disabled_at.is_none(),
            "拒绝即无副作用"
        );
        assert!(
            !s.delete_user_cascade_guard_last_admin("root").unwrap(),
            "唯一超管删除被拒"
        );
        assert!(s.get_user("root").unwrap().is_some(), "行保留");

        // 非超管：恒放行（锁死只罩 is_admin 行）；重复禁仍 true（重落时间戳）
        assert!(s.disable_user_guard_last_admin("alice").unwrap());
        assert!(s.get_user("alice").unwrap().unwrap().disabled_at.is_some());
        assert!(s.disable_user_guard_last_admin("alice").unwrap());

        // 第二超管在账 → root 可禁；root 的 is_admin 行在账 → root2 可删；
        // 随后 root 成唯一（已禁用）超管行 → 仍锁（计数含禁用行）
        s.create_user("root2", "hash-root2", true, None).unwrap();
        assert!(
            s.disable_user_guard_last_admin("root").unwrap(),
            "第二超管在账，root 可禁"
        );
        assert!(
            s.delete_user_cascade_guard_last_admin("root2").unwrap(),
            "root 的 is_admin 行在账，root2 可删"
        );
        assert!(
            !s.disable_user_guard_last_admin("root").unwrap(),
            "唯一（已禁用）超管行仍锁"
        );
        assert!(
            !s.delete_user_cascade_guard_last_admin("root").unwrap(),
            "唯一（已禁用）超管行删仍拒"
        );

        // guard 删除的级联清理照走（alice 的 ACL 行随删——本测试唯一一行）
        assert!(s.delete_user_cascade_guard_last_admin("alice").unwrap());
        assert!(
            !s.list_acl().unwrap().iter().any(|r| r.user == "alice"),
            "同名 ACL 行级联清理"
        );
        assert!(s.get_user("alice").unwrap().is_none(), "物理删");
    }

    /// M15：users 自愈——`user_version=8` 已记账但表被 DROP → 重开 info
    /// 日志 + 补建**空表**（账号不恢复——bootstrap 超管按需重建，M10-TA4
    /// 教义同 scope_acl）；DAO 随即可用；重开幂等。（v16 起令牌行外键
    /// 引用 users——误删场景实际是两表齐 DROP：先 user_tokens 后 users，
    /// FK 才放行 DELETE TABLE；两表齐缺时 v8 自愈重放 MIGRATE_V8〔带
    /// token_hash 列〕、v16 自愈随后把 users 重建回 v16 形态并补
    /// user_tokens——组合收敛正确。）
    #[test]
    fn open_self_heals_dropped_users() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            s.create_user("alice", "hash-alice", false, None).unwrap();
            assert_eq!(s.list_users().unwrap().len(), 1, "前置：行已落");
            drop(s);
        }
        {
            let c = Connection::open(&db).unwrap();
            // v16 起 user_tokens FK 引用 users：先删子表再删父表
            c.execute_batch("DROP TABLE user_tokens; DROP TABLE users;")
                .unwrap();
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "前置：user_version 已记账（v8）");
        }
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert!(
            s2.list_users().unwrap().is_empty(),
            "自愈补建的是空表（账号不恢复）"
        );
        s2.create_user("bob", "hash-bob", false, None).unwrap();
        assert_eq!(s2.list_users().unwrap().len(), 1, "DAO 随即可用");
        drop(s2);
        let s3 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert_eq!(s3.list_users().unwrap().len(), 1, "重开幂等（行保留）");
        // v16 自愈组合收敛：users 重建回 v16 形态（无 token_hash 列）
        let conn = s3.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(users)").unwrap();
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        drop(stmt);
        drop(conn);
        assert!(
            !cols.contains(&"token_hash".to_string()),
            "v8 重放后 v16 自愈把 users 收敛回 v16 形态"
        );
    }

    // ---- M50（spec §2，v16）：user_tokens 多 token DAO + 迁移无感 ----

    /// M50：issue/list/revoke 往返 + 多 token 并存——建号自带首枚
    /// （label "created"）后另签两枚（"a"/"b"）；list id 升序（= 签发序）
    /// 且 `TokenRecord` 无 hash 字段（编译期即锁——结构体没有的字段无从
    /// 外泄）；多枚各自认证命中同 username；吊销单枚另一枚照常（互不踢）；
    /// 重复吊销幂等 0；username 定域（跨用户吊不动他人行）；缺用户签发
    /// NotFound。
    #[test]
    fn user_tokens_issue_list_revoke_roundtrip() {
        let s = tmp_store();
        s.create_user("alice", "hash-created", false, None).unwrap();
        // 缺用户签发 → NotFound（REST 404 同口径）
        assert!(matches!(
            s.issue_token("ghost", "hash-x", "a", None)
                .unwrap_err()
                .downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ));
        let id1 = s.issue_token("alice", "hash-a", "a", None).unwrap();
        let id2 = s.issue_token("alice", "hash-b", "b", None).unwrap();
        assert!(id2 > id1, "自增 id（升序 = 签发序）");

        // list：id 升序；TokenRecord 无 hash 字段是编译期事实
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(
            toks.iter().map(|t| t.label.as_str()).collect::<Vec<_>>(),
            vec!["created", "a", "b"],
            "建号首枚 + 两枚追加，id 升序"
        );
        assert!(toks.iter().all(|t| !t.created_at.is_empty()));

        // 多 token 并存：三枚各自认证命中同 username
        for h in ["hash-created", "hash-a", "hash-b"] {
            assert_eq!(
                s.find_user_by_token_hash(h).unwrap().unwrap().username,
                "alice",
                "多 token 并存认证各自命中（{h}）"
            );
        }
        assert!(s.find_user_by_token_hash("hash-nope").unwrap().is_none());

        // 吊销单枚：另一枚照常（互不踢）；重复吊销幂等 0
        assert_eq!(s.revoke_token("alice", id1).unwrap(), 1);
        assert!(s.find_user_by_token_hash("hash-a").unwrap().is_none());
        assert!(s.find_user_by_token_hash("hash-b").unwrap().is_some());
        assert_eq!(s.revoke_token("alice", id1).unwrap(), 0, "幂等空转");

        // username 定域：bob 名义吊不动 alice 的行
        s.create_user("bob", "hash-bob", false, None).unwrap();
        assert_eq!(s.revoke_token("bob", id2).unwrap(), 0, "跨用户吊销定向拒绝");
        assert!(s.find_user_by_token_hash("hash-b").unwrap().is_some());
    }

    /// M50：reset = 核弹——建号 + 追加两枚后 reset → 旧令牌全失效、新
    /// hash 命中；list 只剩 1 条 label="reset"；revoke_all 行数与幂等；
    /// 缺用户 reset NotFound；token_hash UNIQUE 库级兜底。
    #[test]
    fn user_tokens_reset_and_revoke_all() {
        let s = tmp_store();
        s.create_user("alice", "hash-0", false, None).unwrap();
        s.issue_token("alice", "hash-1", "a", None).unwrap();
        s.issue_token("alice", "hash-2", "b", None).unwrap();
        assert_eq!(s.list_tokens("alice").unwrap().len(), 3);

        s.reset_user_token("alice", "hash-new").unwrap();
        for h in ["hash-0", "hash-1", "hash-2"] {
            assert!(
                s.find_user_by_token_hash(h).unwrap().is_none(),
                "旧 token（{h}）reset 后全失效"
            );
        }
        assert_eq!(
            s.find_user_by_token_hash("hash-new")
                .unwrap()
                .unwrap()
                .username,
            "alice",
            "新 hash 生效"
        );
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 1, "reset 后单行");
        assert_eq!(toks[0].label, "reset");

        // revoke_all：行数返回 + 清空 + 幂等
        s.issue_token("alice", "hash-3", "c", None).unwrap();
        s.issue_token("alice", "hash-4", "d", None).unwrap();
        assert_eq!(
            s.revoke_all_tokens("alice").unwrap(),
            3,
            "reset 行 + 两枚追加"
        );
        assert!(s.list_tokens("alice").unwrap().is_empty());
        assert!(s.find_user_by_token_hash("hash-new").unwrap().is_none());
        assert_eq!(s.revoke_all_tokens("alice").unwrap(), 0, "幂等空转");

        // 缺用户 reset → NotFound（REST 404）
        assert!(matches!(
            s.reset_user_token("ghost", "h")
                .unwrap_err()
                .downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ));

        // UNIQUE 兜底：他人已占的 hash 二次签发被库级约束拒绝
        s.create_user("carol", "hash-carol", false, None).unwrap();
        assert!(
            s.issue_token("alice", "hash-carol", "dup", None).is_err(),
            "token_hash UNIQUE 应拒绝重复"
        );
    }

    /// M50：set_user_admin 升降级（单语句条件判定）+ disable 全 token 齐
    /// 失效 + delete_user_cascade 级联清令牌行。唯一超管降 false →
    /// Ok(false) 锁死；二号超管在账后降级放行；升级恒放行（认证查询即见
    /// is_admin）；缺行 false（404 归调用方前置 get_user）。
    #[test]
    fn user_tokens_admin_disable_and_delete_cascade() {
        let s = tmp_store();
        s.create_user("alice", "hash-alice", false, None).unwrap();
        s.create_user("root", "hash-root", true, None).unwrap();

        // 唯一超管降级锁死：root 是唯一 is_admin 行
        assert!(
            !s.set_user_admin("root", false).unwrap(),
            "唯一超管降级被锁"
        );
        assert!(
            s.find_user_by_token_hash("hash-root")
                .unwrap()
                .unwrap()
                .is_admin,
            "拒绝即无副作用"
        );

        // 二号超管在账 → 降一号放行
        s.create_user("root2", "hash-root2", true, None).unwrap();
        assert!(
            s.set_user_admin("root", false).unwrap(),
            "二号在账，降 root 放行"
        );
        assert!(
            !s.find_user_by_token_hash("hash-root")
                .unwrap()
                .unwrap()
                .is_admin,
            "降级生效（认证查询即见）"
        );

        // 升级恒放行；缺行 false
        assert!(s.set_user_admin("alice", true).unwrap(), "升级恒放行");
        assert!(
            s.find_user_by_token_hash("hash-alice")
                .unwrap()
                .unwrap()
                .is_admin
        );
        assert_eq!(s.count_admin_users().unwrap(), 2);
        assert!(
            !s.set_user_admin("ghost", true).unwrap(),
            "缺行 0 行（false）"
        );

        // disable：该用户全部 token 齐失效（认证 JOIN 过滤）；行保留
        s.issue_token("alice", "hash-a2", "a", None).unwrap();
        s.set_user_disabled("alice", true).unwrap();
        for h in ["hash-alice", "hash-a2"] {
            assert!(
                s.find_user_by_token_hash(h).unwrap().is_none(),
                "禁用即全部 token 失效（{h}）"
            );
        }
        assert_eq!(
            s.list_tokens("alice").unwrap().len(),
            2,
            "令牌行保留（失效在认证面）"
        );

        // delete_user_cascade：user_tokens 行随删
        assert_eq!(s.delete_user_cascade("alice").unwrap(), 1);
        assert!(s.list_tokens("alice").unwrap().is_empty(), "级联清理令牌行");
        assert!(s.get_user("alice").unwrap().is_none());
    }

    /// M50：v15→v16 迁移无感——手工构造 v15 形态库（执行 v15 止的全部
    /// 迁移 DDL——迁移常量/函数自取，users 含 token_hash 列与一行数据）
    /// → open 触发 v16 → 旧 token_hash 照常认证命中（label="migrated"）；
    /// users 表 token_hash 列已不存在（PRAGMA table_info 断言）；升级后
    /// 签发/吊销照常。
    #[test]
    fn user_tokens_migration_v15_to_v16_transparent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            register_sqlite_vec().unwrap();
            let c = Connection::open(&db).unwrap();
            c.pragma_update(None, "journal_mode", "WAL").unwrap();
            c.pragma_update(None, "foreign_keys", "ON").unwrap();
            let _: String = c
                .query_row("SELECT vec_version()", [], |r| r.get(0))
                .unwrap();
            // v15 止的完整迁移链（与 open 同序逐版推进，读迁移面自取）
            c.execute_batch(DDL).unwrap();
            c.execute_batch(MIGRATE_V2).unwrap();
            c.execute_batch(MIGRATE_V3).unwrap();
            c.execute_batch(MIGRATE_V4).unwrap();
            migrate_v5(&c, 2).unwrap();
            c.execute_batch(MIGRATE_V6).unwrap();
            c.execute_batch(MIGRATE_V7).unwrap();
            c.execute_batch(MIGRATE_V8).unwrap();
            migrate_v10(&c).unwrap();
            c.execute_batch(MIGRATE_V11).unwrap();
            c.execute_batch(MIGRATE_V12).unwrap();
            c.execute_batch(MIGRATE_V13).unwrap();
            c.execute_batch(MIGRATE_V14).unwrap();
            c.execute_batch(MIGRATE_V15).unwrap();
            c.pragma_update(None, "user_version", 15).unwrap();
            // v15 形态数据：单 token_hash 列的一行
            c.execute(
                "INSERT INTO users (username, token_hash, is_admin, created_at, disabled_at)
                 VALUES ('legacy', 'hash-legacy', 0, '2026-01-01T00:00:00Z', NULL)",
                [],
            )
            .unwrap();
        }
        // open 触发 v16：token_hash 搬 user_tokens 首行（label "migrated"）
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        {
            let conn = s.inner.conn.lock().unwrap();
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "版本推进到 v16");
            let mut stmt = conn.prepare("PRAGMA table_info(users)").unwrap();
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert!(
                !cols.contains(&"token_hash".to_string()),
                "users 已无 token_hash 列"
            );
            assert!(cols.contains(&"username".to_string()), "其余列保留");
        }
        // 旧 token 照常认证（无感）+ label="migrated"
        let u = s.find_user_by_token_hash("hash-legacy").unwrap().unwrap();
        assert_eq!(u.username, "legacy");
        assert!(!u.is_admin);
        let toks = s.list_tokens("legacy").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "migrated");
        // 升级后签发/吊销照常
        let id = s.issue_token("legacy", "hash-new", "a", None).unwrap();
        assert_eq!(s.revoke_token("legacy", id).unwrap(), 1);
        assert!(s.find_user_by_token_hash("hash-legacy").unwrap().is_some());
    }

    /// M50：user_tokens 自愈——`user_version=16` 已记账但表被 DROP → 重开
    /// info + 补建**空表**（令牌行不恢复——凭证数据自证不能，重发即恢复；
    /// users 行不动）；重放安全（users 已无 token_hash 列，守卫短路搬运）；
    /// DAO 随即可用。
    #[test]
    fn open_self_heals_dropped_user_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            s.create_user("alice", "hash-alice", false, None).unwrap();
            assert_eq!(s.list_tokens("alice").unwrap().len(), 1, "前置：令牌行已落");
            drop(s);
        }
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch("DROP TABLE user_tokens").unwrap();
        }
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert!(
            s2.list_tokens("alice").unwrap().is_empty(),
            "自愈补建空表（令牌行不恢复）"
        );
        assert_eq!(s2.list_users().unwrap().len(), 1, "users 行不受扰");
        assert!(
            s2.find_user_by_token_hash("hash-alice").unwrap().is_none(),
            "旧 hash 随令牌行丢失（重发即恢复）"
        );
        let id = s2.issue_token("alice", "hash-2", "a", None).unwrap();
        assert_eq!(s2.revoke_token("alice", id).unwrap(), 1, "DAO 随即可用");
    }

    // ---- M54（spec §1 SEC-1，v17）：user_tokens.expires_at TTL DAO ----

    /// M54：TTL 签发与认证过期过滤——未到期照常命中；已过期 → None（与
    /// 未知 token 同语义 = REST 401，不新增变体）；到期串 = 签发瞬间的
    /// now 时下一拍即失效（`>` 严格比较：find 现算的 now 恒严格晚于该串，
    /// 字符串序即时间序）；None（永久）与建号首枚恒不受影响。
    #[test]
    fn user_tokens_ttl_expiry_filter() {
        let rfc = |dt: chrono::DateTime<chrono::Utc>| {
            dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        let s = tmp_store();
        s.create_user("alice", "hash-created", false, None).unwrap();
        s.issue_token(
            "alice",
            "hash-future",
            "f",
            Some(&rfc(chrono::Utc::now() + chrono::Duration::hours(1))),
        )
        .unwrap();
        s.issue_token(
            "alice",
            "hash-past",
            "p",
            Some(&rfc(chrono::Utc::now() - chrono::Duration::seconds(1))),
        )
        .unwrap();
        s.issue_token("alice", "hash-now", "n", Some(&now_rfc3339()))
            .unwrap();
        s.issue_token("alice", "hash-forever", "x", None).unwrap();

        assert_eq!(
            s.find_user_by_token_hash("hash-future")
                .unwrap()
                .unwrap()
                .username,
            "alice",
            "未到期照常认证"
        );
        assert!(
            s.find_user_by_token_hash("hash-past").unwrap().is_none(),
            "已过期 = 未知 token 同语义（401，不新增变体）"
        );
        assert!(
            s.find_user_by_token_hash("hash-now").unwrap().is_none(),
            "到期即失效（`>` 严格：find 的 now 恒严格晚于到期串）"
        );
        assert!(
            s.find_user_by_token_hash("hash-forever").unwrap().is_some(),
            "永久（NULL）不受影响"
        );
        assert!(
            s.find_user_by_token_hash("hash-created").unwrap().is_some(),
            "建号首枚（create_user None）恒永久"
        );
    }

    /// M54（spec §1 勘误，协调器裁定 2026-11-26）：`create_user` 增
    /// `expires_at`（镜像 issue_token 形态）——JIT 建号首枚同样尊重
    /// TTL。Some：首枚行带到期（原样回读）、过期后认证 None（401 语义）；
    /// None：恒永久（缺省零漂移）。
    #[test]
    fn user_tokens_create_user_respects_ttl() {
        let rfc = |dt: chrono::DateTime<chrono::Utc>| {
            dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        let s = tmp_store();
        s.create_user(
            "vera",
            "hash-jit-ttl",
            false,
            Some(&rfc(chrono::Utc::now() + chrono::Duration::hours(1))),
        )
        .unwrap();
        s.create_user("walt", "hash-jit-forever", false, None)
            .unwrap();
        let toks = s.list_tokens("vera").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "created", "首枚 label 固定");
        assert!(
            toks[0].expires_at.is_some(),
            "JIT + TTL 首枚应带到期（spec §1 勘误）"
        );
        assert!(
            s.find_user_by_token_hash("hash-jit-ttl").unwrap().is_some(),
            "未到期照常认证"
        );
        // 时间伪造过期：直改行到期串为过去时（与 v17 过滤同一面）
        {
            let conn = s.inner.conn.lock().unwrap();
            conn.execute(
                "UPDATE user_tokens SET expires_at = '2000-01-01T00:00:00.000000000Z' \
                 WHERE username = 'vera'",
                [],
            )
            .unwrap();
        }
        assert!(
            s.find_user_by_token_hash("hash-jit-ttl").unwrap().is_none(),
            "过期后 = 未知 token 同语义（401）"
        );
        assert!(
            s.find_user_by_token_hash("hash-jit-forever")
                .unwrap()
                .is_some(),
            "create_user None 首枚恒永久（缺省零漂移）"
        );
    }

    /// M54：list_tokens 带 expires_at（Some 原样回读——RFC3339 串不重写；
    /// None 恒 NULL）；reset 行恒永久（「重置 = 核弹」换发不带 TTL，现状
    /// 零漂移）。
    #[test]
    fn user_tokens_ttl_list_and_reset_permanent() {
        let exp = (chrono::Utc::now() + chrono::Duration::hours(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let s = tmp_store();
        s.create_user("alice", "hash-0", false, None).unwrap();
        s.issue_token("alice", "hash-1", "a", Some(&exp)).unwrap();
        s.issue_token("alice", "hash-2", "b", None).unwrap();
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 3, "建号首枚 + 追加两枚");
        assert_eq!(toks[0].label, "created");
        assert_eq!(
            toks[0].expires_at, None,
            "建号首枚（create_user None）恒永久"
        );
        assert_eq!(
            toks[1].expires_at.as_deref(),
            Some(exp.as_str()),
            "TTL 串原样回读（不重写不重算）"
        );
        assert_eq!(toks[2].expires_at, None, "None 恒 NULL（永久）");

        // reset：吊销全部 + 换发 label="reset" 恒永久行
        s.reset_user_token("alice", "hash-r").unwrap();
        let toks = s.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "reset");
        assert_eq!(toks[0].expires_at, None, "reset 行恒永久（零漂移）");
        assert!(s.find_user_by_token_hash("hash-r").unwrap().is_some());
    }

    /// M54：v16→v17 迁移无感——手工构造 v16 形态库（v16 止迁移链 +
    /// user_version=16 + 一枚令牌行）→ open 触发 v17 → 版本推进、
    /// expires_at 列补上且**存量行恒 NULL**（旧 token 照常认证）；升级后
    /// 带 TTL 签发照常。跨后端等价断言见 pg.rs `user_tokens_migration_
    /// v16_to_v17_pg`。
    #[test]
    fn user_tokens_migration_v16_to_v17_transparent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            register_sqlite_vec().unwrap();
            let c = Connection::open(&db).unwrap();
            c.pragma_update(None, "journal_mode", "WAL").unwrap();
            c.pragma_update(None, "foreign_keys", "ON").unwrap();
            let _: String = c
                .query_row("SELECT vec_version()", [], |r| r.get(0))
                .unwrap();
            // v16 止的完整迁移链（与 open 同序逐版推进，读迁移面自取）
            c.execute_batch(DDL).unwrap();
            c.execute_batch(MIGRATE_V2).unwrap();
            c.execute_batch(MIGRATE_V3).unwrap();
            c.execute_batch(MIGRATE_V4).unwrap();
            migrate_v5(&c, 2).unwrap();
            c.execute_batch(MIGRATE_V6).unwrap();
            c.execute_batch(MIGRATE_V7).unwrap();
            c.execute_batch(MIGRATE_V8).unwrap();
            migrate_v10(&c).unwrap();
            c.execute_batch(MIGRATE_V11).unwrap();
            c.execute_batch(MIGRATE_V12).unwrap();
            c.execute_batch(MIGRATE_V13).unwrap();
            c.execute_batch(MIGRATE_V14).unwrap();
            c.execute_batch(MIGRATE_V15).unwrap();
            migrate_v16(&c).unwrap();
            c.pragma_update(None, "user_version", 16).unwrap();
            // v16 形态数据：user_tokens 一行（无 expires_at 列）
            c.execute(
                "INSERT INTO users (username, is_admin, created_at, disabled_at)
                 VALUES ('legacy', 0, '2026-01-01T00:00:00Z', NULL)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO user_tokens (username, token_hash, label, created_at)
                 VALUES ('legacy', 'hash-legacy', 'migrated', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        // open 触发 v17：纯加列（存量行不动、NULL = 永久）
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        {
            let conn = s.inner.conn.lock().unwrap();
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "版本推进到 v17");
            assert!(
                column_exists(&conn, "user_tokens", "expires_at").unwrap(),
                "v17 补 expires_at 列"
            );
        }
        // 旧 token 迁移无感 + 存量行恒 NULL
        let u = s.find_user_by_token_hash("hash-legacy").unwrap().unwrap();
        assert_eq!(u.username, "legacy");
        let toks = s.list_tokens("legacy").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].label, "migrated");
        assert_eq!(
            toks[0].expires_at, None,
            "存量行 expires_at 恒 NULL（永久）"
        );
        // 升级后带 TTL 签发照常
        let exp = (chrono::Utc::now() + chrono::Duration::hours(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        s.issue_token("legacy", "hash-ttl", "t", Some(&exp))
            .unwrap();
        assert!(s.find_user_by_token_hash("hash-ttl").unwrap().is_some());
    }

    /// M54：v17 自愈——`user_version=17` 已记账但 expires_at 列被 DROP →
    /// 重开 info + 补列（重放安全）；**行数据不动**（旧 token 照常认证，
    /// 补列恒 NULL = 永久——与 v16 表自愈的「令牌行不恢复」不同面：本自愈
    /// 只补结构、不触行）。
    #[test]
    fn open_self_heals_dropped_expires_at() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            s.create_user("alice", "hash-alice", false, None).unwrap();
            drop(s);
        }
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch("ALTER TABLE user_tokens DROP COLUMN expires_at")
                .unwrap();
        }
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert!(
            s2.find_user_by_token_hash("hash-alice").unwrap().is_some(),
            "自愈补列不丢行（旧 token 照常）"
        );
        let toks = s2.list_tokens("alice").unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].expires_at, None, "补列恒 NULL");
    }

    /// M57 Part A：v17→v18 迁移无感——手工构造 v17 形态库（v17 止迁移链 +
    /// user_version=17 + 一枚实体行）→ open 触发 v18 → 版本推进、
    /// entity_aliases 表补上；升级后三法照常（实体行不动，别名在空表上
    /// 全新生长）。新库直建含表由全部 tmp_store 用例隐式锁定（open 即
    /// 迁移到 SCHEMA_VERSION）。跨后端等价断言见 pg.rs
    /// `entity_aliases_migration_v17_to_v18_pg`。
    #[test]
    fn entity_aliases_migration_v17_to_v18() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            register_sqlite_vec().unwrap();
            let c = Connection::open(&db).unwrap();
            c.pragma_update(None, "journal_mode", "WAL").unwrap();
            c.pragma_update(None, "foreign_keys", "ON").unwrap();
            let _: String = c
                .query_row("SELECT vec_version()", [], |r| r.get(0))
                .unwrap();
            // v17 止的完整迁移链（与 open 同序逐版推进，读迁移面自取）
            c.execute_batch(DDL).unwrap();
            c.execute_batch(MIGRATE_V2).unwrap();
            c.execute_batch(MIGRATE_V3).unwrap();
            c.execute_batch(MIGRATE_V4).unwrap();
            migrate_v5(&c, 2).unwrap();
            c.execute_batch(MIGRATE_V6).unwrap();
            c.execute_batch(MIGRATE_V7).unwrap();
            c.execute_batch(MIGRATE_V8).unwrap();
            migrate_v10(&c).unwrap();
            c.execute_batch(MIGRATE_V11).unwrap();
            c.execute_batch(MIGRATE_V12).unwrap();
            c.execute_batch(MIGRATE_V13).unwrap();
            c.execute_batch(MIGRATE_V14).unwrap();
            c.execute_batch(MIGRATE_V15).unwrap();
            migrate_v16(&c).unwrap();
            migrate_v17(&c).unwrap();
            c.pragma_update(None, "user_version", 17).unwrap();
            // v17 形态数据：一枚实体行（无 entity_aliases 表）
            c.execute(
                "INSERT INTO entities (id, name, scope, type, created_at)
                 VALUES ('01ENTITYLEGACY', 'postgresql', 'personal:hjx', NULL,
                         '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        // open 触发 v18：纯建表（实体行不动、别名空表起步）
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        {
            let conn = s.inner.conn.lock().unwrap();
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "版本推进到 v18");
            assert!(
                table_exists(&conn, "entity_aliases").unwrap(),
                "v18 补 entity_aliases 表"
            );
        }
        // 既有实体行无感 + 升级后三法照常
        let all = s.entities_for("personal:hjx", None).unwrap();
        assert_eq!(all.len(), 1, "实体行迁移不动");
        assert_eq!(all[0].id, "01ENTITYLEGACY");
        assert_eq!(
            s.resolve_entity_alias("pg", "personal:hjx").unwrap(),
            None,
            "空别名表起步"
        );
        s.link_entity_alias("01ENTITYLEGACY", "PG", "personal:hjx", "dream.entity")
            .unwrap();
        assert_eq!(
            s.resolve_entity_alias("pg", "personal:hjx")
                .unwrap()
                .unwrap(),
            "01ENTITYLEGACY"
        );
    }

    /// M57 Part A：v18 自愈——`user_version=18` 已记账但 entity_aliases 被
    /// DROP → 重开 info + 补建**空表**（别名数据不恢复——dream.entity 消歧
    /// 步可再生，M10-TA4 教义：表是结构，映射是可再生产物）；版本不重拨；
    /// DAO 随即可用。
    #[test]
    fn open_self_heals_dropped_entity_aliases() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let v: i64 = {
                let c = s.inner.conn.lock().unwrap();
                c.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .unwrap()
            };
            assert_eq!(v, SCHEMA_VERSION, "前置：新库直开即 v18");
            let e = s.upsert_entity("Healed", "personal:hjx", None).unwrap();
            s.link_entity_alias(&e, "heal-alias", "personal:hjx", "dream.entity")
                .unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE entity_aliases").unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            assert!(
                table_exists(&c, "entity_aliases").unwrap(),
                "自愈应补建别名表"
            );
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 空表重建：既有别名不恢复（消歧步重扫可再生）；DAO 随即可用
        assert_eq!(
            s2.resolve_entity_alias("heal-alias", "personal:hjx")
                .unwrap(),
            None,
            "别名数据不恢复（表是结构，映射是可再生产物）"
        );
        let e = s2.upsert_entity("Healed", "personal:hjx", None).unwrap();
        s2.link_entity_alias(&e, "heal-alias", "personal:hjx", "dream.entity")
            .unwrap();
        assert_eq!(
            s2.resolve_entity_alias("heal-alias", "personal:hjx")
                .unwrap()
                .unwrap(),
            e
        );
    }

    /// M57 Part A：`UNIQUE(scope, alias)` 库级兜底——绕过 DAO 直插重复
    /// (scope, alias) → 约束错（sqlite 形态；PG 面见
    /// `entity_aliases_migration_v17_to_v18_pg` 的直插断言）。DAO 层的
    /// 幂等/异目标语义在 pg.rs dual_tests 参数化锁定。
    #[test]
    fn entity_aliases_unique_constraint_db_backstop() {
        let s = tmp_store();
        let e = s.upsert_entity("PostgreSQL", "personal:hjx", None).unwrap();
        s.link_entity_alias(&e, "pg", "personal:hjx", "dream.entity")
            .unwrap();
        let conn = s.inner.conn.lock().unwrap();
        let r = conn.execute(
            "INSERT INTO entity_aliases (id, canonical_id, alias, source, scope, created_at)
             VALUES ('01DUPLICATE', ?1, 'pg', 'raw-insert', 'personal:hjx',
                     '2026-01-01T00:00:00Z')",
            params![e],
        );
        assert!(r.is_err(), "直插重复 (scope, alias) 应撞 UNIQUE 约束");
    }

    // ---- M64：webhooks 订阅表（v19）----

    /// CRUD 全链 + 游标/增量读语义（sqlite 形态；PG 等价面见 pg.rs
    /// `webhooks_crud_and_events_since_pg`）：create 游标初值 = 当时最大
    /// event id（不回放历史）；list id 升序含 disabled；update 部分字段
    /// None 不动 + 不存在行 None；delete 幂等；list_events_since ULID
    /// 升序 + after_id 排他 + limit 截断。
    #[test]
    fn webhooks_crud_and_cursor_semantics() {
        let t = tmp_store();
        let s = &t.store;
        // 空库 create：游标空串、enabled、kinds 空
        let w0 = s
            .create_webhook("http://a.example/hook", "s0", &[])
            .unwrap();
        assert_eq!(w0.last_delivered_id, "");
        assert!(w0.enabled);
        assert!(w0.kinds.is_empty());
        // 追加两事件后再 create：游标 = 当时最大 event id
        let e1 = s
            .append_event(&NewEvent {
                kind: "handoff.created".into(),
                actor: "u1".into(),
                payload: serde_json::json!({"x": 1}),
            })
            .unwrap();
        let e2 = s
            .append_event(&NewEvent {
                kind: "memories.approved".into(),
                actor: "dream".into(),
                payload: serde_json::json!({}),
            })
            .unwrap();
        // M64 R-M64-8：单调 ULID——同毫秒连插两事件 id 严格递增（游标
        // `WHERE id > cursor` 语义的地基；普通 ULID 同毫秒字典序随机）
        assert!(e1 < e2, "append 序即 id 字典序（单调 ULID）");
        let w1 = s
            .create_webhook("http://b.example/hook", "s1", &["handoff.*".into()])
            .unwrap();
        assert_eq!(
            w1.last_delivered_id, e2,
            "游标初值 = 当时最大 event id（不回放历史）"
        );
        // list：全量含 disabled 行；行 id 是普通 ULID（随机尾部），序断言
        // 按 id 定位（不依赖创建序 = 字典序的运气）
        let all = s.list_webhooks().unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().all(|w| w.id == w0.id || w.id == w1.id));
        let got1 = all.iter().find(|w| w.id == w1.id).unwrap();
        assert_eq!(got1.kinds, vec!["handoff.*".to_string()]);
        // list 按 id 升序（确定性形态断言）
        assert!(all[0].id < all[1].id);
        // update：部分字段（None 不动）
        let upd = s
            .update_webhook(&w0.id, None, Some(&["memories.*".into()]), Some(false))
            .unwrap()
            .unwrap();
        assert_eq!(upd.url, "http://a.example/hook", "None 字段不动");
        assert_eq!(upd.kinds, vec!["memories.*".to_string()]);
        assert!(!upd.enabled);
        assert_eq!(upd.secret, "s0");
        // update 不存在行 → None
        assert!(
            s.update_webhook("01NOPE", Some("http://c.example"), None, None)
                .unwrap()
                .is_none()
        );
        // 游标推进 + list 回读（定位式——行 id 随机尾部不依赖序）
        s.set_webhook_cursor(&w1.id, &e2).unwrap();
        assert_eq!(
            s.list_webhooks()
                .unwrap()
                .iter()
                .find(|w| w.id == w1.id)
                .unwrap()
                .last_delivered_id,
            e2
        );
        // list_events_since：空 after 从头、ULID 升序、排他、limit
        let since = s.list_events_since("", 10).unwrap();
        assert_eq!(
            since.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec![e1.as_str(), e2.as_str()],
            "ULID 升序"
        );
        assert_eq!(since[0].payload["x"], 1, "payload 解码回 JSON 值");
        let after1 = s.list_events_since(&e1, 10).unwrap();
        assert_eq!(after1.len(), 1);
        assert_eq!(after1[0].id, e2);
        assert_eq!(s.list_events_since("", 1).unwrap().len(), 1, "limit 截断");
        // delete：true → 幂等 false
        assert!(s.delete_webhook(&w0.id).unwrap());
        assert!(!s.delete_webhook(&w0.id).unwrap(), "再删幂等 false");
        assert_eq!(s.list_webhooks().unwrap().len(), 1);
    }

    /// v18→v19 迁移：v18 库 open 建 webhooks 表；v19 已记账但表被 DROP →
    /// 自愈补建空表（版本不重拨；沿 entity_aliases 迁移/自愈同房式）。
    #[test]
    fn webhooks_migration_v18_to_v19_and_self_heal() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            register_sqlite_vec().unwrap();
            let c = Connection::open(&db).unwrap();
            c.pragma_update(None, "journal_mode", "WAL").unwrap();
            c.pragma_update(None, "foreign_keys", "ON").unwrap();
            let _: String = c
                .query_row("SELECT vec_version()", [], |r| r.get(0))
                .unwrap();
            // v18 止的完整迁移链（与 open 同序逐版推进）
            c.execute_batch(DDL).unwrap();
            c.execute_batch(MIGRATE_V2).unwrap();
            c.execute_batch(MIGRATE_V3).unwrap();
            c.execute_batch(MIGRATE_V4).unwrap();
            migrate_v5(&c, 2).unwrap();
            c.execute_batch(MIGRATE_V6).unwrap();
            c.execute_batch(MIGRATE_V7).unwrap();
            c.execute_batch(MIGRATE_V8).unwrap();
            migrate_v10(&c).unwrap();
            c.execute_batch(MIGRATE_V11).unwrap();
            c.execute_batch(MIGRATE_V12).unwrap();
            c.execute_batch(MIGRATE_V13).unwrap();
            c.execute_batch(MIGRATE_V14).unwrap();
            c.execute_batch(MIGRATE_V15).unwrap();
            migrate_v16(&c).unwrap();
            migrate_v17(&c).unwrap();
            c.execute_batch(MIGRATE_V18).unwrap();
            c.pragma_update(None, "user_version", 18).unwrap();
        }
        // open 触发 v19：纯建表（无订阅行起步）
        let s = SqliteStore::open_with_dims(&db, 2).unwrap();
        {
            let conn = s.inner.conn.lock().unwrap();
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION);
            assert!(table_exists(&conn, "webhooks").unwrap(), "v19 建表");
        }
        assert!(s.list_webhooks().unwrap().is_empty(), "零回填");
        // 自愈：v19 已记账 + DROP 后重开 → 补建空表、版本不重拨
        {
            let conn = s.inner.conn.lock().unwrap();
            conn.execute_batch("DROP TABLE webhooks").unwrap();
        }
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        {
            let conn = s2.inner.conn.lock().unwrap();
            assert!(table_exists(&conn, "webhooks").unwrap(), "自愈补建订阅表");
            let v: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 空表重建后 DAO 随即可用（订阅行不恢复——用户侧配置，重新创建即恢复）
        let w = s2
            .create_webhook("http://heal.example/h", "sec", &[])
            .unwrap();
        assert_eq!(s2.list_webhooks().unwrap().len(), 1);
        assert!(s2.delete_webhook(&w.id).unwrap());
    }

    /// M13-TB：L0 输入窗口（sqlite 侧）——at 降序、limit 截断、零库空集
    /// （跨 machine 与 PG 的等价断言见 pg.rs 参数化用例）。M18 Task 4：
    /// 窗口按 owner 过滤（请求者本人最近 N 会话）。
    #[test]
    fn recent_session_transcripts_orders_and_limits() {
        let s = tmp_store();
        assert!(
            s.recent_session_transcripts("default", 10)
                .unwrap()
                .is_empty()
        );
        let mut ids = Vec::new();
        for i in 0..3 {
            ids.push(
                s.upsert_transcript(&nt(&format!("s{i}"), "内容"))
                    .unwrap()
                    .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let all = s.recent_session_transcripts("default", 10).unwrap();
        let got: Vec<&str> = all.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(got, [ids[2].as_str(), ids[1].as_str(), ids[0].as_str()]);
        let top1 = s.recent_session_transcripts("default", 1).unwrap();
        assert_eq!(top1.len(), 1);
        assert_eq!(top1[0].id, ids[2], "limit 取最新前 N");

        // M18 Task 4：owner 过滤——bob 的窗口只有 bob 的会话（default 的
        // 行不占窗口名额），default 的窗口不含 bob 的行
        let bob = s
            .upsert_transcript(&nt_owner("bob", "s-bob", "bob 的内容"))
            .unwrap();
        let bob_win = s.recent_session_transcripts("bob", 10).unwrap();
        assert_eq!(
            bob_win.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            &[bob.id.as_str()],
            "bob 窗口只含本人会话"
        );
        let def_win = s.recent_session_transcripts("default", 10).unwrap();
        assert!(
            def_win.iter().all(|t| t.owner == "default"),
            "default 窗口不含 bob 的行"
        );
        assert_eq!(def_win.len(), 3, "窗口名额不被他人行占用");
        // 无行的 owner → 空集
        assert!(
            s.recent_session_transcripts("carol", 10)
                .unwrap()
                .is_empty(),
            "无本人行的 owner 空集"
        );
    }

    #[test]
    fn unprocessed_transcripts_scans_by_ulid_order() {
        let s = tmp_store();
        // ULID 同毫秒内不保证字典序，插入间隔 2ms 确保时间戳递增
        let mut ids = Vec::new();
        for i in 0..3 {
            ids.push(
                s.upsert_transcript(&nt(&format!("s{i}"), "内容"))
                    .unwrap()
                    .id,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let sids: Vec<&str> = ids.iter().map(String::as_str).collect();

        // 无水位：全量，按 id 升序
        let all = s.unprocessed_transcripts(None, 10, false).unwrap();
        assert_eq!(
            all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            sids,
            "ULID 字典序 = 时间序"
        );

        // 水位 = 第一条 → 剩余两条
        let rest = s.unprocessed_transcripts(Some(sids[0]), 10, false).unwrap();
        assert_eq!(
            rest.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            &sids[1..]
        );

        // limit 生效
        let one = s.unprocessed_transcripts(Some(sids[0]), 1, false).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, sids[1]);

        // 水位 = 最后一条 → 空
        assert!(
            s.unprocessed_transcripts(Some(sids[2]), 10, false)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn memories_by_source_matches_prefix_elements() {
        let s = tmp_store();
        let mut m1 = nm("带来源的会话记忆");
        m1.sources = vec![
            "lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            "other:source".into(),
        ];
        let m1 = s.add_memory(&m1).unwrap();
        let mut m2 = nm("无关来源记忆");
        m2.sources = vec!["lt:file:notes/x.md".into()];
        s.add_memory(&m2).unwrap();
        let m3 = s.add_memory(&nm("无来源记忆")).unwrap();

        // 完整 source 精确命中（R-M2-3 幂等判重路径）
        assert_eq!(
            s.memories_by_source("lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa")
                .unwrap(),
            vec![m1.id.clone()]
        );
        // 前缀命中（数组内元素以 prefix 开头）
        assert_eq!(
            s.memories_by_source("lt:t:mac-1:2026-11-15").unwrap(),
            vec![m1.id.clone()]
        );
        // 前缀不命中：只匹配元素开头，不匹配元素中段/其它行
        assert!(
            s.memories_by_source("01jdz0aaaaaaaaaaaaaaaaaaaaaa")
                .unwrap()
                .is_empty()
        );
        assert!(
            s.memories_by_source("lt:t:mac-1:2026-11-16")
                .unwrap()
                .is_empty()
        );
        assert!(
            s.memories_by_source(&format!("lt:t:mac-1:2026-11-15:{}", m3.id))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn random_active_episodic_filters_type_status_and_limit() {
        // M2-5 纠错级抽查入口：只抽 active episodic，LIMIT 生效，0 → 空
        let s = tmp_store();
        let mut a1 = nm("active episodic 甲");
        a1.status = MemoryStatus::Active;
        let a1 = s.add_memory(&a1).unwrap();
        let mut a2 = nm("active episodic 乙");
        a2.status = MemoryStatus::Active;
        let a2 = s.add_memory(&a2).unwrap();
        let _pending = s
            .add_memory(&nm("pending episodic（默认状态，不可抽中）"))
            .unwrap();
        let mut conflict = nm("conflict episodic");
        conflict.status = MemoryStatus::Conflict;
        s.add_memory(&conflict).unwrap();
        let mut sem = nm("active semantic 语义记忆至少十个字符");
        sem.type_ = MemoryType::Semantic;
        sem.status = MemoryStatus::Active;
        s.add_memory(&sem).unwrap();

        assert!(s.random_active_episodic(0).unwrap().is_empty(), "n=0 → 空");
        let one = s.random_active_episodic(1).unwrap();
        assert_eq!(one.len(), 1, "LIMIT n 生效");
        let eligible = [a1.id.clone(), a2.id.clone()];
        assert!(eligible.contains(&one[0].id));
        let all = s.random_active_episodic(10).unwrap();
        assert_eq!(
            all.len(),
            2,
            "只抽 active episodic（pending/conflict/semantic 排除）"
        );
        assert!(
            all.iter()
                .all(|m| m.type_ == MemoryType::Episodic && m.status == MemoryStatus::Active)
        );
        assert!(all.iter().any(|m| m.id == a1.id) && all.iter().any(|m| m.id == a2.id));
    }

    #[test]
    fn recent_active_episodic_orders_by_modified_desc_and_limits() {
        // M5-T2 升级级扫描窗口：只收 active episodic，modified_at DESC（最近
        // 优先）+ id ASC 确定性排序，LIMIT 生效，0 → 空
        let s = tmp_store();
        let mut a1 = nm("升级窗口甲");
        a1.status = MemoryStatus::Active;
        let a1 = s.add_memory(&a1).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2)); // 确保 modified_at 严格递增
        let mut a2 = nm("升级窗口乙");
        a2.status = MemoryStatus::Active;
        let a2 = s.add_memory(&a2).unwrap();
        s.add_memory(&nm("pending episodic（默认状态，不进窗口）"))
            .unwrap();
        let mut conflict = nm("conflict episodic");
        conflict.status = MemoryStatus::Conflict;
        s.add_memory(&conflict).unwrap();
        let mut sem = nm("active semantic 语义记忆至少十个字符");
        sem.type_ = MemoryType::Semantic;
        sem.status = MemoryStatus::Active;
        s.add_memory(&sem).unwrap();

        assert!(
            s.recent_active_episodic(0).unwrap().is_empty(),
            "limit=0 → 空"
        );
        let one = s.recent_active_episodic(1).unwrap();
        assert_eq!(one.len(), 1, "LIMIT 生效");
        assert_eq!(one[0].id, a2.id, "最近修改者在前");
        let all = s.recent_active_episodic(10).unwrap();
        assert_eq!(
            all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec![a2.id.as_str(), a1.id.as_str()],
            "只收 active episodic（pending/conflict/semantic 排除），modified_at DESC"
        );
    }

    /// M7 衰减级窗口：三型 + active + 超龄（last_accessed 优先、NULL 回落
    /// created_at）；user/feedback/pending/conflict/fresh 排除；id ASC
    /// （M8-T3 游标分页键）；LIMIT 与 after 游标生效。
    #[test]
    fn stale_memories_filters_types_statuses_age_and_orders() {
        let s = tmp_store();
        let mut old_epis = nm("未访问超龄 episodic（created 回落判龄）");
        old_epis.status = MemoryStatus::Active;
        let old_epis = s.add_memory(&old_epis).unwrap();
        let mut older_sem = nm("访问超龄更久的 semantic 正文够长");
        older_sem.type_ = MemoryType::Semantic;
        older_sem.status = MemoryStatus::Active;
        let older_sem = s.add_memory(&older_sem).unwrap();
        let mut old_proc = nm("超龄 procedural 正文同样够长");
        old_proc.type_ = MemoryType::Procedural;
        old_proc.status = MemoryStatus::Active;
        let old_proc = s.add_memory(&old_proc).unwrap();
        let mut old_user = nm("超龄 user（铁则：永不衰减）");
        old_user.type_ = MemoryType::User;
        old_user.status = MemoryStatus::Active;
        let old_user = s.add_memory(&old_user).unwrap();
        let mut old_fb = nm("超龄 feedback（铁则：永不衰减）");
        old_fb.type_ = MemoryType::Feedback;
        old_fb.status = MemoryStatus::Active;
        let old_fb = s.add_memory(&old_fb).unwrap();
        let mut old_pending = nm("超龄 pending（非 active 不进窗口）");
        old_pending.status = MemoryStatus::Active;
        let old_pending = s.add_memory(&old_pending).unwrap();
        let mut old_conflict = nm("超龄 conflict（非 active 不进窗口）");
        old_conflict.status = MemoryStatus::Active;
        let old_conflict = s.add_memory(&old_conflict).unwrap();
        let fresh = s.add_memory(&nm("新记忆不进窗口")).unwrap();

        // 回拨（模块内直写连接）：episodic/proc/user/fb/pending/conflict
        // created_at 100 天前且 last_accessed NULL；semantic last_accessed
        // 120 天前（更陈旧，应排首）；fresh 不动；pending/conflict 再翻状态
        let ts = |d: i64| {
            (chrono::Utc::now() - chrono::TimeDelta::days(d))
                .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
        };
        {
            let conn = s.inner.conn.lock().unwrap();
            for id in [
                &old_epis.id,
                &old_proc.id,
                &old_user.id,
                &old_fb.id,
                &old_pending.id,
                &old_conflict.id,
            ] {
                conn.execute(
                    "UPDATE memories SET created_at = ?1, last_accessed_at = NULL WHERE id = ?2",
                    params![ts(100), id],
                )
                .unwrap();
            }
            conn.execute(
                "UPDATE memories SET created_at = ?2, last_accessed_at = ?1 WHERE id = ?3",
                params![ts(120), ts(150), older_sem.id],
            )
            .unwrap();
        }
        s.set_status(&old_pending.id, MemoryStatus::Pending, "t", "seed")
            .unwrap();
        s.set_status(&old_conflict.id, MemoryStatus::Conflict, "t", "seed")
            .unwrap();

        assert!(
            s.stale_memories(90, None, 0).unwrap().is_empty(),
            "limit=0 → 空"
        );
        let one = s.stale_memories(90, None, 1).unwrap();
        assert_eq!(one.len(), 1, "LIMIT 生效");
        let all = s.stale_memories(90, None, 100).unwrap();
        // id ASC（ULID 字典序 = 时间序——M8-T3 游标分页键）
        let mut window_ids = vec![
            older_sem.id.as_str(),
            old_epis.id.as_str(),
            old_proc.id.as_str(),
        ];
        window_ids.sort_unstable();
        assert_eq!(
            all.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            window_ids,
            "三型 + active + 超龄才进窗口；id ASC 排序（游标分页键）"
        );
        assert_eq!(
            one[0].id, window_ids[0],
            "limit=1 取 id 升序首位（M8-T3 起按游标序而非陈旧度）"
        );
        // 游标分页（M8-T3）：after 之后扫，窗口按 id 推进
        let page2 = s.stale_memories(90, Some(window_ids[0]), 100).unwrap();
        assert_eq!(
            page2.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            &window_ids[1..],
            "after 游标之后 → 剩余两条"
        );
        assert!(
            s.stale_memories(90, Some(window_ids[2]), 100)
                .unwrap()
                .is_empty(),
            "游标越过窗口末条 → 空（扫尽）"
        );
        assert!(
            s.stale_memories(400, None, 100).unwrap().is_empty(),
            "无超 400 天者 → 空（窗口按龄过滤）"
        );
        // 排除项显式对照（铁则两型 + 非 active 两条 + 新记忆）
        let all = s.stale_memories(90, None, 100).unwrap();
        let ids: Vec<&str> = all.iter().map(|m| m.id.as_str()).collect();
        for excluded in [
            &old_user.id,
            &old_fb.id,
            &old_pending.id,
            &old_conflict.id,
            &fresh.id,
        ] {
            assert!(
                !ids.contains(&excluded.as_str()),
                "{excluded} 不得进衰减窗口"
            );
        }
    }

    /// R-M7-1 confidence 直写：不落版本链快照、不刷 modified_at；值域校验；
    /// 未知 id → NotFound。
    #[test]
    fn adjust_confidence_direct_writes_without_snapshot() {
        let s = tmp_store();
        let mut m = nm("置信微调正文");
        m.status = MemoryStatus::Active;
        let m = s.add_memory(&m).unwrap();
        let modified_before = s
            .list_memories(None, None, None, None, None, 10, 0)
            .unwrap()
            .into_iter()
            .find(|x| x.id == m.id)
            .unwrap()
            .modified_at;

        let updated = s.adjust_confidence(&m.id, 0.42).unwrap();
        assert_eq!(updated.confidence, 0.42);
        assert_eq!(updated.modified_at, modified_before, "不得刷 modified_at");
        assert!(
            s.list_versions(&m.id).unwrap().is_empty(),
            "直写不进版本链（R-M7-1）"
        );

        // 读回一致；再写一次幂等覆盖
        let got = s
            .list_memories(None, None, None, None, None, 10, 0)
            .unwrap()
            .into_iter()
            .find(|x| x.id == m.id)
            .unwrap();
        assert_eq!(got.confidence, 0.42);
        s.adjust_confidence(&m.id, 0.1).unwrap();
        assert_eq!(
            s.list_memories(None, None, None, None, None, 10, 0)
                .unwrap()
                .into_iter()
                .find(|x| x.id == m.id)
                .unwrap()
                .confidence,
            0.1
        );

        // 值域与存在性
        assert!(s.adjust_confidence(&m.id, 1.5).is_err(), "越界值拒绝");
        let err = s.adjust_confidence("01NOPE", 0.5).unwrap_err();
        assert!(err.to_string().contains("01NOPE"), "{err}");
    }

    #[test]
    fn list_memories_orders_by_modified_desc() {
        let s = tmp_store();
        let a = s.add_memory(&nm("first")).unwrap();
        let b = s.add_memory(&nm("second")).unwrap();
        let list = s
            .list_memories(
                None,
                None,
                Some(&["personal:hjx".to_string()][..]),
                None,
                None,
                10,
                0,
            )
            .unwrap();
        assert_eq!(list[0].id, b.id); // 新的在前
        assert_eq!(list.len(), 2);
        assert!(list.iter().any(|m| m.id == a.id)); // a 也在列表中
    }

    #[test]
    fn snapshot_restores() {
        let s = tmp_store();
        s.add_memory(&nm("one")).unwrap();
        s.add_memory(&nm("two")).unwrap();
        let snap = tempfile::NamedTempFile::new().unwrap();
        s.snapshot_to(snap.path()).unwrap();
        let s2 = SqliteStore::open(snap.path()).unwrap();
        assert_eq!(
            s2.list_memories(None, None, None, None, None, 10, 0)
                .unwrap()
                .len(),
            2
        );
    }

    /// M6-B2（R-M6-2）：成功路径不留 .tmp——两步落盘（临时名 + rename）
    /// 后正式名完整、临时名消失。
    #[test]
    fn snapshot_leaves_no_tmp_leftover() {
        let s = tmp_store();
        s.add_memory(&nm("原子快照")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("lingtai-20260101T000000.db");
        s.snapshot_to(&dst).unwrap();
        assert!(dst.is_file(), "正式名应完整落盘");
        assert!(
            !crate::snapshot_tmp_path(&dst).exists(),
            "rename 后不得残留 .tmp"
        );
    }

    /// M6-B2（R-M6-2）：写临时名阶段失败（临时路径被占为目录 →
    /// `VACUUM INTO` 拒绝）→ 正式名**不存在**——半成品只可能以 .tmp 形态
    /// 残留，恢复侧只认正式名即天然安全。
    #[test]
    fn snapshot_failure_leaves_no_official_file() {
        let s = tmp_store();
        s.add_memory(&nm("失败快照")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("lingtai-20260101T000000.db");
        std::fs::create_dir_all(crate::snapshot_tmp_path(&dst)).unwrap(); // 占住临时名
        assert!(s.snapshot_to(&dst).is_err(), "VACUUM INTO 目标被占应报错");
        assert!(!dst.exists(), "失败时正式名不得存在（原子性）");
    }

    #[test]
    fn events_append_and_list() {
        let s = tmp_store();
        let id = s
            .append_event(&NewEvent {
                kind: "hook".into(),
                actor: "claude-code".into(),
                payload: serde_json::json!({"x": 1}),
            })
            .unwrap();
        assert_eq!(id.len(), 26);
        let evs = s.list_recent_events(5).unwrap();
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].1, "hook");
    }

    /// M30-T6：`list_events_by_kind`——kind 过滤（异 kind 不串）、最近 N 条
    /// `at DESC` 倒序、limit 截断、payload TEXT 解码回 JSON 值、无该 kind
    /// 空集。PG 侧等价由 pg.rs dual_tests 的同款用例锁定。
    #[test]
    fn events_list_by_kind_filters_orders_and_decodes() {
        let s = tmp_store();
        let mut ids = Vec::new();
        for i in 0..3 {
            ids.push(
                s.append_event(&NewEvent {
                    kind: "memories.approved".into(),
                    actor: "dream".into(),
                    payload: serde_json::json!({
                        "memory_id": format!("01mem{i}"),
                        "pipeline": "encode",
                        "reason": "auto: encode",
                    }),
                })
                .unwrap(),
            );
            s.append_event(&NewEvent {
                kind: "dream.encode".into(),
                actor: "dream".into(),
                payload: serde_json::json!({"n": i}),
            })
            .unwrap();
        }
        // limit 截断 + kind 过滤 + 最近在前（at DESC——纳秒壁钟严格递增）
        let evs = s.list_events_by_kind("memories.approved", 2).unwrap();
        assert_eq!(evs.len(), 2, "limit 截断");
        assert_eq!(evs[0].id, ids[2], "最新（后插入）在前");
        assert_eq!(evs[1].id, ids[1], "次新在二");
        for e in &evs {
            assert_eq!(e.kind, "memories.approved", "kind 过滤（异 kind 不串）");
            assert_eq!(e.actor, "dream");
            assert_eq!(e.payload["pipeline"], "encode", "payload 解码回 JSON 值");
            assert_eq!(e.payload["reason"], "auto: encode");
            assert!(e.at.ends_with('Z'), "RFC3339 UTC 串形态");
        }
        // 全量（limit 高于在场数）+ 无该 kind 空集
        let all = s.list_events_by_kind("memories.approved", 10).unwrap();
        assert_eq!(all.len(), 3, "dream.encode 的 3 条不串入");
        assert!(
            s.list_events_by_kind("no.such.kind", 5).unwrap().is_empty(),
            "无该 kind → 空集"
        );
    }

    // 以下测试覆盖 Step 3 明确要求、但六个基础测试未触达的行为。

    #[test]
    fn open_rejects_future_schema_version() {
        // T-B3（T2-M1）前向降级守卫：user_version > SCHEMA_VERSION 的库由
        // 更新版本的 LingTai 创建——拒绝降级打开（明确报错含两个版本号），
        // 绝不静默跑旧迁移/回写版本号
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let c = s.inner.conn.lock().unwrap();
            c.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let err = match SqliteStore::open(f.path()) {
            Ok(_) => panic!(
                "未来版本库（user_version={}）必须拒绝降级打开",
                SCHEMA_VERSION + 1
            ),
            Err(e) => e,
        };
        let msg = format!("{err:#}");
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
        // 版本号不得被回写（库保持原样，升级程序回来仍能识别）
        let version: i64 = {
            let c = Connection::open(f.path()).unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(version, SCHEMA_VERSION + 1, "拒开后不得改写 user_version");
    }

    #[test]
    fn open_sets_pragmas_and_user_version() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let s = SqliteStore::open(f.path()).unwrap();
        let c = s.inner.conn.lock().unwrap();
        let user_version: i64 = c
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        let journal: String = c
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        let foreign_keys: i64 = c
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(user_version, SCHEMA_VERSION);
        assert_eq!(journal, "wal");
        assert_eq!(foreign_keys, 1);
    }

    #[test]
    fn set_status_snapshots_and_updates() {
        let s = tmp_store();
        let m = s.add_memory(&nm("v1")).unwrap();
        let m2 = s
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "确认无误")
            .unwrap();
        assert_eq!(m2.status, MemoryStatus::Active);
        assert_eq!(m2.body, "v1"); // 只改状态，内容不动
        assert_eq!(m2.created_at, m.created_at); // created_at 不变
        assert!(m2.modified_at >= m.modified_at); // modified_at 刷新
        let (n, snap): (i64, String) = {
            let c = s.inner.conn.lock().unwrap();
            c.query_row(
                "SELECT count(*), (SELECT snapshot FROM memory_versions WHERE memory_id = ?1 LIMIT 1) \
                 FROM memory_versions WHERE memory_id = ?1",
                [&m.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
        };
        assert_eq!(n, 1);
        assert!(snap.contains("\"body\":\"v1\"")); // 快照是旧行整体 JSON
    }

    #[test]
    fn missing_entities_return_none_or_err() {
        let s = tmp_store();
        assert!(s.get_memory("nope").unwrap().is_none());
        assert!(s.get_transcript("nope").unwrap().is_none());
        assert!(
            s.update_memory("nope", &nm("v1"), "human:hjx", "r")
                .is_err()
        );
        assert!(
            s.set_status("nope", MemoryStatus::Active, "human:hjx", "r")
                .is_err()
        );
    }

    /// T-C4（T6-M1 TOCTOU 收口）：archived 守卫下沉 store 层单事务条件更新。
    /// 不变式"不得把 archived 行改写为非 archived 状态"在 UPDATE 的 WHERE
    /// 里原子判定——调用方 get→act 之间被并发归档的过期合并写不再复活行，
    /// 且被拒写连同其版本快照一并回滚。
    #[test]
    fn update_and_set_status_guard_archived_atomically() {
        let s = tmp_store();
        let m = s.add_memory(&nm("v1")).unwrap();
        s.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档")
            .unwrap();

        // 稳态保持：整体更新携带的 status 与行一致（archived→archived）放行
        // （watch upsert 对已归档文件条目的更新依赖此语义）
        let mut same = nm("v2-archived");
        same.status = MemoryStatus::Archived;
        let m2 = s
            .update_memory(&m.id, &same, "human:hjx", "归档后改正文")
            .unwrap();
        assert_eq!(m2.status, MemoryStatus::Archived);
        assert_eq!(m2.body, "v2-archived");

        // 竞态本体：调用方在归档前 get 的过期合并值（status=pending）整体写
        // 回 → 条件更新原子拒绝，行保持 archived，版本链不为被拒写 +1
        let stale = nm("v3-stale-pending");
        let versions_before = s.list_versions(&m.id).unwrap().len();
        let err = s
            .update_memory(&m.id, &stale, "human:hjx", "edit via PATCH")
            .unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<CoreError>(),
                Some(CoreError::IllegalTransition(_))
            ),
            "过期合并写应被 IllegalTransition 拒绝（得 {err}）"
        );
        let got = s.get_memory(&m.id).unwrap().unwrap();
        assert_eq!(got.status, MemoryStatus::Archived, "被拒写不得复活归档行");
        assert_eq!(got.body, "v2-archived", "被拒写不得改动正文");
        assert_eq!(
            s.list_versions(&m.id).unwrap().len(),
            versions_before,
            "被拒写的版本快照随事务回滚"
        );

        // set_status 同守卫：archived→active 拒；archived→archived 幂等放行
        let err = s
            .set_status(&m.id, MemoryStatus::Active, "human:hjx", "复活未遂")
            .unwrap_err();
        assert!(matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::IllegalTransition(_))
        ));
        assert_eq!(
            s.get_memory(&m.id).unwrap().unwrap().status,
            MemoryStatus::Archived
        );
        s.set_status(&m.id, MemoryStatus::Archived, "human:hjx", "幂等归档")
            .unwrap();

        // 缺 id 的错误种类保持 NotFound（api 层 404 语义的根）
        assert!(matches!(
            s.update_memory("nope", &nm("x"), "human:hjx", "r")
                .unwrap_err()
                .downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ));
        assert!(matches!(
            s.set_status("nope", MemoryStatus::Active, "human:hjx", "r")
                .unwrap_err()
                .downcast_ref::<CoreError>(),
            Some(CoreError::NotFound(_))
        ));
    }

    /// `get_memory_quiet` 不触 `last_accessed_at`（M9-T3：授权探查专用
    /// 无副作用读——REST set_status/rollback/versions 的 scope 预取不得
    /// 污染 recency 信号；对照 `get_memory` 命中即刷新）。
    #[test]
    fn get_memory_quiet_does_not_touch_last_accessed() {
        let s = tmp_store();
        let m = s.add_memory(&nm("quiet read probe")).unwrap();
        // 白盒回拨一个早时间（NULL 与早值两态都验证：新行 last_accessed_at
        // 置 NULL，quiet 读后应保持 NULL）
        assert!(
            m.last_accessed_at.is_none(),
            "新行 last_accessed_at 应为 NULL"
        );
        let q = s.get_memory_quiet(&m.id).unwrap().unwrap();
        assert!(
            q.last_accessed_at.is_none(),
            "quiet 读不得置 last_accessed_at"
        );
        // 置早值后 quiet 读原样带回
        {
            let c = s.inner.conn.lock().unwrap();
            c.execute(
                "UPDATE memories SET last_accessed_at = '2020-01-01T00:00:00.000000000Z'",
                [],
            )
            .unwrap();
        }
        let q = s.get_memory_quiet(&m.id).unwrap().unwrap();
        assert_eq!(
            q.last_accessed_at.as_deref(),
            Some("2020-01-01T00:00:00.000000000Z"),
            "quiet 读原样带回早值"
        );
        // 对照：get_memory 命中即刷新（既有语义）
        let touched = s.get_memory(&m.id).unwrap().unwrap();
        assert!(
            touched.last_accessed_at.as_deref().unwrap_or("") > "2020-01-01",
            "get_memory 刷新 last_accessed_at"
        );
        // 未知 id：quiet 同 get 语义 None
        assert!(s.get_memory_quiet("nope").unwrap().is_none());
    }

    /// （M57 Part B）`get_memory_as_of` 定界与边界：夹具 add → update 改
    /// body → set_status 归档 → 稳态 update（archived→archived 放行），白盒
    /// 把三条快照的 at 回拨到定宽串定值——区间语义（快照 N = 第 N 次变更
    /// 前状态：`at(vK) <= T < at(vK+1)` → v_{K+1} 快照）/ 边界（T ==
    /// at(vK) 原串 → 严格大于 → v_{K+1}）/ version_no 配对 / quiet /
    /// 未知与空入参 / rollback 追加快照不打扰旧区间，逐项锁死。
    #[test]
    fn get_memory_as_of_intervals_and_boundaries() {
        let s = tmp_store();
        let m = s.add_memory(&nm("body-v1")).unwrap();
        let m2 = s
            .update_memory(&m.id, &nm("body-v2"), "human:hjx", "第一次改写")
            .unwrap();
        let m3 = s
            .set_status(&m.id, MemoryStatus::Archived, "human:hjx", "归档")
            .unwrap();
        let mut u4 = nm("body-v4");
        u4.status = MemoryStatus::Archived; // 稳态保持：archived→archived 放行
        let m4 = s
            .update_memory(&m.id, &u4, "human:hjx", "归档后修正")
            .unwrap();

        // 白盒回拨三条快照 at 到定值（区间边界确定化；定宽串同长度，
        // 字典序 = 时间序）
        let at1 = "2026-03-01T00:00:00.000000010Z";
        let at2 = "2026-03-01T00:00:00.000000020Z";
        let at3 = "2026-03-01T00:00:00.000000030Z";
        {
            let c = s.inner.conn.lock().unwrap();
            for (vn, at) in [(1i64, at1), (2, at2), (3, at3)] {
                c.execute(
                    "UPDATE memory_versions SET at = ?1 WHERE memory_id = ?2 AND version_no = ?3",
                    params![at, m.id, vn],
                )
                .unwrap();
            }
        }

        // 1) T < at(v1) → v1 初态（add 返回原样 12 字段）+ version_no=1
        let (got, vn) = s
            .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000005Z")
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(1));
        assert_eq!(got, m, "T < at(v1) 应直取 v1 快照（add 时形态）");

        // 2) at(v1) < T < at(v2) → v2 快照（第一次变更后、第二次前）
        let (got, vn) = s
            .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000015Z")
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(2));
        assert_eq!(got, m2, "区间 (at(v1), at(v2)) 应取 v2 快照");

        // 3) at(v2) < T < at(v3) → v3 快照（第二次变更后、第三次前）
        let (got, vn) = s
            .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000025Z")
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(3));
        assert_eq!(got, m3, "区间 (at(v2), at(v3)) 应取 v3 快照");

        // 4) T > at(末条) → 当前行（quiet 形态）+ version_no=None
        let (got, vn) = s
            .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000035Z")
            .unwrap()
            .unwrap();
        assert_eq!(vn, None);
        assert_eq!(got, s.get_memory_quiet(&m.id).unwrap().unwrap());
        assert_eq!(got, m4);

        // 5) 边界：T == at(vK) 原串 → v_{K+1}（严格大于语义，at 原串回查）
        let (got, vn) = s.get_memory_as_of(&m.id, at1).unwrap().unwrap();
        assert_eq!(vn, Some(2), "T == at(v1) → v2 形态");
        assert_eq!(got, m2);
        let (got, vn) = s.get_memory_as_of(&m.id, at2).unwrap().unwrap();
        assert_eq!(vn, Some(3), "T == at(v2) → v3 形态");
        assert_eq!(got, m3);
        let (got, vn) = s.get_memory_as_of(&m.id, at3).unwrap().unwrap();
        assert_eq!(vn, None, "T == at(末条) → 当前行（无 at > T 的快照）");
        assert_eq!(got, m4);

        // 7) 未知 id → None；空 id / 空 at / 纯空白 → Invalid
        assert!(s.get_memory_as_of("nope", at1).unwrap().is_none());
        for (id, at) in [("", at1), (&m.id, ""), ("  ", at1), (&m.id, "  ")] {
            let err = s.get_memory_as_of(id, at).unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "空入参应 Invalid（得 {err}）"
            );
        }

        // 8) quiet：快照与当前行两路径都不触 last_accessed_at（预置早值比对）
        {
            let c = s.inner.conn.lock().unwrap();
            c.execute(
                "UPDATE memories SET last_accessed_at = '2020-01-01T00:00:00.000000000Z' \
                 WHERE id = ?1",
                params![m.id],
            )
            .unwrap();
        }
        let _ = s.get_memory_as_of(&m.id, at1).unwrap().unwrap(); // 快照路径
        let _ = s.get_memory_as_of(&m.id, at3).unwrap().unwrap(); // 当前行路径
        let q = s.get_memory_quiet(&m.id).unwrap().unwrap();
        assert_eq!(
            q.last_accessed_at.as_deref(),
            Some("2020-01-01T00:00:00.000000000Z"),
            "as-of 两路径均不得触 last_accessed_at"
        );

        // 6) rollback 追加快照不打扰旧区间：跨回滚 as-of 正确
        // （v4 快照 = 回滚前当前行——quiet 步已置 last_accessed_at，以
        // 回滚前实读行为对照，不以 m4 对照）
        let pre_rollback = s.get_memory_quiet(&m.id).unwrap().unwrap();
        let restored = s.rollback_memory(&m.id, 1, "human:hjx").unwrap();
        assert_eq!(restored.body, "body-v1");
        let (got, vn) = s
            .get_memory_as_of(&m.id, "2026-03-01T00:00:00.000000005Z")
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(1), "回滚后旧区间原样（v1 定界不动）");
        assert_eq!(got, m);
        // at(v3) 与 at(v4)=now 之间 → v4 快照（回滚前置态在链）
        let (got, vn) = s
            .get_memory_as_of(&m.id, "2026-06-01T00:00:00.000000000Z")
            .unwrap()
            .unwrap();
        assert_eq!(vn, Some(4), "回滚前置态应为 v4 快照");
        assert_eq!(got, pre_rollback);
        // T >= at(v4)（远未来）→ 回滚后当前行
        let (got, vn) = s
            .get_memory_as_of(&m.id, "2999-01-01T00:00:00.000000000Z")
            .unwrap()
            .unwrap();
        assert_eq!(vn, None);
        assert_eq!(got.body, "body-v1");
        assert_eq!(got.status, MemoryStatus::Pending, "回滚还原 v1 状态");
    }

    /// （M57）`parse_snapshot_full`：`memory_snapshot_json` 产出的 12 键
    /// JSON → [`Memory`] 全字段往返（type/status 串 → enum；tags/sources
    /// Vec；可空键 null 容忍）；必填键缺失 / 坏枚举串 → Invalid。
    #[test]
    fn parse_snapshot_full_roundtrips_twelve_keys() {
        let m = Memory {
            id: "01jtest00000000000000000000".into(),
            type_: MemoryType::Semantic,
            scope: "team:eng".into(),
            title: Some("标题".into()),
            body: "语义记忆正文".into(),
            confidence: 0.875,
            status: MemoryStatus::Active,
            tags: vec!["a".into(), "b".into()],
            sources: vec!["lt:t:abc".into()],
            created_at: "2026-03-01T00:00:00.000000001Z".into(),
            modified_at: "2026-03-02T00:00:00.000000002Z".into(),
            last_accessed_at: Some("2026-03-03T00:00:00.000000003Z".into()),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        let got = parse_snapshot_full(&memory_snapshot_json(&m).unwrap()).unwrap();
        assert_eq!(got, m, "12 键全行往返");

        // 可空键 null 容忍（title / last_accessed_at → None）
        let mut bare = m.clone();
        bare.title = None;
        bare.last_accessed_at = None;
        let got = parse_snapshot_full(&memory_snapshot_json(&bare).unwrap()).unwrap();
        assert_eq!(got, bare, "可空键 null 容忍");

        // 必填键缺失 → Invalid（防脏数据静默成空行）
        let raw = memory_snapshot_json(&m).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let mut missing = v.as_object().unwrap().clone();
        missing.remove("body");
        let err = parse_snapshot_full(&serde_json::to_string(&missing).unwrap()).unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "缺必填键应 Invalid（得 {err}）"
        );
        // 坏枚举串 → Invalid（type/status 走 from_str）
        let mut bad_type = v.as_object().unwrap().clone();
        bad_type.insert("type".into(), serde_json::json!("nope"));
        let err = parse_snapshot_full(&serde_json::to_string(&bad_type).unwrap()).unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "坏 type 串应 Invalid（得 {err}）"
        );
        let mut bad_status = v.as_object().unwrap().clone();
        bad_status.insert("status".into(), serde_json::json!("nope"));
        let err = parse_snapshot_full(&serde_json::to_string(&bad_status).unwrap()).unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "坏 status 串应 Invalid（得 {err}）"
        );
    }

    #[test]
    fn list_memories_filters_and_limits() {
        let s = tmp_store();
        s.add_memory(&NewMemory {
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
        .unwrap();
        s.add_memory(&nm("episodic one")).unwrap();
        s.add_memory(&nm("episodic two")).unwrap();

        let sem = s
            .list_memories(
                Some(std::slice::from_ref(&MemoryType::Semantic)),
                Some(&MemoryStatus::Active),
                Some(&["team:eng".to_string()][..]),
                None,
                None,
                10,
                0,
            )
            .unwrap();
        assert_eq!(sem.len(), 1);
        assert_eq!(sem[0].type_, MemoryType::Semantic);

        let pending = s
            .list_memories(None, Some(&MemoryStatus::Pending), None, None, None, 10, 0)
            .unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().all(|m| m.scope == "personal:hjx"));

        let limited = s.list_memories(None, None, None, None, None, 1, 0).unwrap(); // SQL LIMIT 生效
        assert_eq!(limited.len(), 1);
    }

    // ---- M2-9→M3-3：向量缓存 DAO（v5 起落 sqlite-vec vec0 表） ----

    #[test]
    fn vectors_roundtrip_upsert_and_missing_scan() {
        let s = tmp_store();
        let m1 = s.add_memory(&nm("连接池记忆正文")).unwrap();
        let m2 = s.add_memory(&nm("构建工具记忆正文")).unwrap();
        let m3 = s.add_memory(&nm("无向量记忆正文")).unwrap();

        // 初始：全部缺向量（按 id 升序）
        let missing = s.memories_without_vector(10).unwrap();
        assert_eq!(missing.len(), 3);
        let mut sorted = missing.clone();
        sorted.sort();
        assert_eq!(missing, sorted, "缺向量扫描按 id 升序");

        s.upsert_vector(&m1.id, 2, &[0.99, 0.1]).unwrap();
        s.upsert_vector(&m2.id, 2, &[0.1, 0.99]).unwrap();

        let all = s.get_all_vectors().unwrap();
        assert_eq!(all.len(), 2);
        // vec0 读回 = f32 小端 BLOB 解码原值
        for (id, dim, v) in &all {
            assert_eq!(*dim, 2);
            if id == &m1.id {
                assert_eq!(v, &vec![0.99, 0.1]);
            } else {
                assert_eq!(id, &m2.id);
                assert_eq!(v, &vec![0.1, 0.99]);
            }
        }

        // upsert 覆盖（同 memory_id 同维度整行覆盖；vec0 不支持
        // INSERT OR REPLACE → UPDATE 命中 0 行再 INSERT，Mutex 串行无竞态）
        s.upsert_vector(&m1.id, 2, &[0.0, 0.5]).unwrap();
        let all = s.get_all_vectors().unwrap();
        assert_eq!(all.len(), 2, "覆盖不得新增行");
        let (_, dim, v) = all.iter().find(|(id, ..)| id == &m1.id).unwrap();
        assert_eq!(*dim, 2);
        assert_eq!(v, &vec![0.0, 0.5]);

        // dim 与 vec 长度不符 → 拒绝（防写坏行）
        assert!(s.upsert_vector(&m3.id, 2, &[0.1]).is_err());

        // R-M3-6（M3-3 起 SQLite 与 PG 同口径）：dim 与库内固定维度不符
        // → 明确报错（v4 时代"同 id 换维度整行覆盖"是单文件实现细节，
        // vec0 表维度固定后不再允许）
        let err = s.upsert_vector(&m3.id, 3, &[0.0, 0.5, 1.0]).unwrap_err();
        assert!(
            format!("{err:#}").contains("dims"),
            "R-M3-6 维度不符应明确报错：{err:#}"
        );

        // 缺向量扫描只剩 m3；limit=0 → 空
        assert_eq!(s.memories_without_vector(10).unwrap(), vec![m3.id.clone()]);
        assert!(s.memories_without_vector(0).unwrap().is_empty());
        let _ = m3;
    }

    /// M3-3 v5 迁移：memory_vectors BLOB 行 → sqlite-vec vec0 表数据无损；
    /// 维度不符行被弃（embed 回填兜底）；旧表删除；版本推进；幂等重开。
    /// 末段验证既有表维度优先：缺省 dims（1024）打开旧库采用表内维度，
    /// 读/回填路径不因缺省 dims 楔死（T4 配置接线前的升级兼容）。
    #[test]
    fn migration_v5_moves_blobs_to_vec0_lossless_and_idempotent() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let mk_blob = |v: &[f32]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
        // 构造 v4 旧库形：mem_vec 不存在、memory_vectors 存在（dim2 x2 + 混入 dim3 一行）
        let (m1_id, m2_id, m3_id) = {
            let s = SqliteStore::open_with_dims(f.path(), 2).unwrap();
            let m1 = s.add_memory(&nm("迁移无损：连接池正文")).unwrap();
            let m2 = s.add_memory(&nm("迁移无损：构建正文")).unwrap();
            let m3 = s.add_memory(&nm("维度不符被弃：正文")).unwrap();
            (m1.id, m2.id, m3.id)
        };
        {
            let c = Connection::open(f.path()).unwrap();
            c.execute_batch("DROP TABLE mem_vec;").unwrap();
            c.execute_batch(
                "CREATE TABLE memory_vectors (
                   memory_id TEXT PRIMARY KEY REFERENCES memories(id),
                   dim INTEGER NOT NULL,
                   vec BLOB NOT NULL
                 );",
            )
            .unwrap();
            c.execute(
                "INSERT INTO memory_vectors VALUES (?1, 2, ?2)",
                params![m1_id, mk_blob(&[0.99, 0.1])],
            )
            .unwrap();
            c.execute(
                "INSERT INTO memory_vectors VALUES (?1, 2, ?2)",
                params![m2_id, mk_blob(&[0.1, 0.99])],
            )
            .unwrap();
            c.execute(
                "INSERT INTO memory_vectors VALUES (?1, 3, ?2)",
                params![m3_id, mk_blob(&[0.1, 0.2, 0.3])],
            )
            .unwrap();
            c.pragma_update(None, "user_version", 4).unwrap();
        }

        let s2 = SqliteStore::open_with_dims(f.path(), 2).unwrap();
        // 数据无损：dim=2 两行进 vec0，值逐位相等
        let all = s2.get_all_vectors().unwrap();
        assert_eq!(all.len(), 2, "维度匹配的两行无损迁入");
        for (id, dim, v) in &all {
            assert_eq!(*dim, 2);
            if id == &m1_id {
                assert_eq!(v, &vec![0.99, 0.1]);
            } else {
                assert_eq!(id, &m2_id);
                assert_eq!(v, &vec![0.1, 0.99]);
            }
        }
        // 维度不符行被弃（vec0 表固定维度装不下）→ 该记忆回到缺向量扫描，
        // 由 embed 回填兜底（向量缓存教义）
        assert_eq!(
            s2.memories_without_vector(10).unwrap(),
            vec![m3_id.clone()],
            "维度不符行被弃后应出现在回填扫描"
        );
        {
            let c = s2.inner.conn.lock().unwrap();
            let legacy: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='memory_vectors'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(
                legacy, 0,
                "旧 memory_vectors 表应被删除（取迁移后删表裁定）"
            );
            let version: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, SCHEMA_VERSION, "迁移链一路推进到当前版本");
            let ddl: String = c
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name='mem_vec'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                ddl.contains("float[2]") && ddl.contains("distance_metric=cosine"),
                "vec0 表形态：{ddl}"
            );
        }

        // 幂等（崩溃重跑两形态）：
        // a) 旧表已删、版本回拨 → 重跑空转，数据不重不丢
        drop(s2);
        Connection::open(f.path())
            .unwrap()
            .pragma_update(None, "user_version", 4)
            .unwrap();
        let s3 = SqliteStore::open_with_dims(f.path(), 2).unwrap();
        assert_eq!(s3.get_all_vectors().unwrap().len(), 2, "重跑不得重复/丢失");
        // b) 迁移中途崩溃：部分行已搬、旧表还在、版本未推进 → NOT EXISTS
        //    守卫只补缺失行，旧表随后删除
        drop(s3);
        {
            let c = Connection::open(f.path()).unwrap();
            c.pragma_update(None, "user_version", 4).unwrap();
            c.execute_batch(
                "CREATE TABLE memory_vectors (
                   memory_id TEXT PRIMARY KEY REFERENCES memories(id),
                   dim INTEGER NOT NULL,
                   vec BLOB NOT NULL
                 );",
            )
            .unwrap();
            c.execute(
                "INSERT INTO memory_vectors VALUES (?1, 2, ?2)",
                params![m3_id, mk_blob(&[0.4, 0.6])],
            )
            .unwrap();
        }
        let s4 = SqliteStore::open_with_dims(f.path(), 2).unwrap();
        let all = s4.get_all_vectors().unwrap();
        assert_eq!(all.len(), 3, "只补缺失行，已迁行不重复");
        assert!(
            all.iter()
                .any(|(id, _, v)| id == &m3_id && v == &vec![0.4, 0.6])
        );

        // 既有表维度优先：缺省 dims（1024）打开同一库 → 采用表内维度 2，
        // 读路径与回填写入照常（升级库不被缺省 dims 楔死）
        drop(s4);
        let s5 = SqliteStore::open(f.path()).unwrap();
        assert_eq!(s5.get_all_vectors().unwrap().len(), 3);
        let m5 = s5.add_memory(&nm("缺省打开后的新记忆")).unwrap();
        s5.upsert_vector(&m5.id, 2, &[0.5, 0.5]).unwrap();
        assert_eq!(s5.get_all_vectors().unwrap().len(), 4);
        // 表内维度 2 已是事实源：1024 维写入仍明确报错（R-M3-6）
        let big = vec![0.1f32; 1024];
        assert!(
            s5.upsert_vector(&m5.id, 1024, &big).is_err(),
            "与表内维度不符的写入必须报错"
        );
    }

    /// M4-A1（M3 终审 Minor-1）向量表自愈：README「换模型重建向量表」路径
    /// 是 `user_version=5` 已记账但 `mem_vec` 被 DROP → 重开须 info 日志 +
    /// 按当前 open dims 补建**空表**（而非把 no such table 留给 embed 的
    /// 回填写入）；原记忆回到缺向量扫描，`lingtai embed` 直接可回填。
    #[test]
    fn open_self_heals_dropped_mem_vec() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        let m_id = {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            let m = s.add_memory(&nm("自愈前已有记忆")).unwrap();
            s.upsert_vector(&m.id, 2, &[0.6, 0.8]).unwrap();
            drop(s);
            m.id
        };
        // 换模型重建路径第一步：DROP 向量表（版本账不动——「表缺失但
        // 版本已记账」即自愈判定条件）
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch("DROP TABLE mem_vec").unwrap();
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(
                v, SCHEMA_VERSION,
                "前置：user_version 已记账（v5+，自愈判定条件）"
            );
        }
        // 换模型 = 换 dims 重开：自愈应按新 dims（3）补建空表，向量 DAO
        // 随即可用（旧代码在此之后的首次向量读写报 no such table）
        let s2 = SqliteStore::open_with_dims(&db, 3).unwrap();
        assert_eq!(
            s2.get_all_vectors().unwrap().len(),
            0,
            "补建的是空表（向量是可重建缓存，由 embed 回填）"
        );
        assert_eq!(
            s2.memories_without_vector(10).unwrap(),
            vec![m_id.clone()],
            "原记忆应回到缺向量扫描（embed 回填入口）"
        );
        // embed 回填写入路径直接走通，且表按新 dims 建
        s2.upsert_vector(&m_id, 3, &[0.1, 0.2, 0.3]).unwrap();
        assert_eq!(s2.get_all_vectors().unwrap().len(), 1);
        // heal→knn e2e（M4-C，A 批递延 Minor-1）：自愈表不止可写——回填后
        // KNN 即在自愈的 vec0 表上命中，完整还原「DROP → 重开 → embed →
        // 检索恢复向量路」的换模型重建链路（与 PG 侧同款断言）
        let hits = s2
            .knn(&[0.1, 0.2, 0.3], 1, &crate::backend::KnnFilter::visible())
            .unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![m_id.as_str()],
            "自愈补建的 vec0 表上 KNN 应命中回填向量（heal→embed→knn e2e）"
        );
        {
            let c = s2.inner.conn.lock().unwrap();
            let ddl: String = c
                .query_row(
                    "SELECT sql FROM sqlite_master WHERE name='mem_vec'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert!(
                ddl.contains("float[3]"),
                "自愈表应按 open dims（3）建：{ddl}"
            );
        }
    }

    /// M10-B（A 递延必修）：混合大小写 scope 两态。模型门只放行小写
    /// `personal:`/`team:` 前缀，库内混合大小写行只能来自门外直写（历史
    /// 数据/旁路 SQL）——语料经白盒 UPDATE 种入。SQLite 的 LIKE 对 ASCII
    /// 大小写不敏感，`NOT LIKE 'personal:%'` 会把 `Personal:alice` 误判
    /// 私有**过度收口**（对无行用户隐藏，与 PG / 内存版 `strip_prefix`
    /// 两面口径相悖）；substr 等值谓词下 `Personal:alice` ≠ personal
    /// 前缀 → 可见（非私有），`personal:alice` 小写态照旧收口（他人无行
    /// 不可见、本人可见）。与 pg.rs pg_only 版 + 内存版三面同判。
    #[test]
    fn list_memories_visible_mixed_case_scope_is_not_personal() {
        let s = tmp_store();
        let mut lower = nm("大小写两态锚点：小写正门写入");
        lower.scope = "personal:alice".into();
        let lower = s.add_memory(&lower).unwrap();
        let mut mixed = nm("大小写两态锚点：混合大小写门外直写");
        mixed.scope = "team:x".into();
        let mixed = s.add_memory(&mixed).unwrap();
        {
            let c = s.inner.conn.lock().unwrap();
            c.execute(
                "UPDATE memories SET scope = 'Personal:alice' WHERE id = ?1",
                [&mixed.id],
            )
            .unwrap();
        }

        let view = ScopeView::new("bob", Vec::new(), Vec::new(), Vec::new());
        let vis = s
            .list_memories_visible(None, None, None, None, None, &view, 10, 0)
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
        let alice = ScopeView::new("alice", Vec::new(), Vec::new(), Vec::new());
        let a_vis = s
            .list_memories_visible(None, None, None, None, None, &alice, 10, 0)
            .unwrap();
        assert!(a_vis.iter().any(|m| m.id == lower.id), "本人 personal 可见");
    }

    /// M10-TA4：scope_acl 自愈——`user_version=6` 已记账但表被 DROP →
    /// 重开须 info 日志 + 补建**空表**（数据丢失不恢复——同向量表教义，
    /// R-M10-4）；ACL DAO 随即可用；重开幂等。
    #[test]
    fn open_self_heals_dropped_scope_acl() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("lingtai.db");
        {
            let s = SqliteStore::open_with_dims(&db, 2).unwrap();
            s.set_acl("team:eng", "alice", Role::Reader).unwrap();
            assert_eq!(s.list_acl().unwrap().len(), 1, "前置：行已落");
            drop(s);
        }
        // DROP 表（版本账不动——「表缺失但版本已记账」即自愈判定条件）
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch("DROP TABLE scope_acl").unwrap();
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "前置：user_version 已记账（v6）");
        }
        // 重开：表缺失但已记账 → 自愈补建空表（而非把 no such table 留给
        // 首次 ACL 读写）
        let s2 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert!(
            s2.list_acl().unwrap().is_empty(),
            "自愈补建的是空表（行不恢复——教义同向量表）"
        );
        s2.set_acl("team:eng", "bob", Role::Writer).unwrap();
        assert_eq!(s2.list_acl().unwrap().len(), 1, "ACL DAO 随即可用");
        // 幂等：再开一次不报错、不丢已补建的行
        drop(s2);
        let s3 = SqliteStore::open_with_dims(&db, 2).unwrap();
        assert_eq!(s3.list_acl().unwrap().len(), 1, "重开幂等（行保留）");
    }

    /// M4-C（B 批递延）R-M4-1 sqlite 轨 9k 终止分支：k=1 时扩窗序列为
    /// 1→3→9（cap = 9k = 9）——数十条**全被过滤**的近邻把 9 窗填满时，
    /// 扩窗必须停在 9k 上限返回（窗内过滤后仍不足即真不足），不得越过
    /// 上限继续扩窗（无上限即潜在全库扫描）。对照：过滤项只占 2 个近邻
    /// 时 k=1 照常扩窗召回窗口外的合格项（终止分支不吞正常召回）。
    #[test]
    fn knn_9k_window_terminates_when_all_filtered() {
        let s = tmp_store();
        let query = [0.95f32, 0.15];

        // 40 条全滤行：scope=team:eng（对 personal:hjx 过滤不可见），向量
        // 全部贴近查询——占据距离序前 40 位
        for i in 0..40 {
            let mut filler = nm(&format!("全滤填充正文编号{i:02}：连接池主题"));
            filler.scope = "team:eng".into();
            let m = s.add_memory(&filler).unwrap();
            s.upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
                .unwrap();
        }
        // 唯一合格项：scope=personal:hjx、active，向量远（距离序约第 41 位）
        let mut qual = nm("合格正文：饮食与运动记录");
        qual.status = MemoryStatus::Active;
        let qualified = s.add_memory(&qual).unwrap();
        s.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();

        let f = crate::backend::KnnFilter {
            scope: Some(vec!["personal:hjx".into()]),
            ..crate::backend::KnnFilter::visible()
        };
        // k=1：1→3→9 三轮扩窗内全为过滤项 → 停在 9k 上限返回空集
        let hits = s.knn(&query, 1, &f).unwrap();
        assert!(
            hits.is_empty(),
            "9k 窗内全被过滤即真不足：应终止返回空集，实际 {hits:?}"
        );

        // 对照（独立库）：过滤项只占 2 个近邻、合格项在第 3 位——k=1 扩窗
        // 1→3 即召回窗口外合格项（终止分支不吞正常扩窗召回）
        let s2 = tmp_store();
        for i in 0..2 {
            let mut filler = nm(&format!("对照填充正文{i}"));
            filler.scope = "team:eng".into();
            let m = s2.add_memory(&filler).unwrap();
            s2.upsert_vector(&m.id, 2, &[0.9, 0.2 + i as f32 * 0.001])
                .unwrap();
        }
        let mut qual = nm("对照合格正文：深夜运维记录");
        qual.status = MemoryStatus::Active;
        let qualified = s2.add_memory(&qual).unwrap();
        s2.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();
        let hits = s2.knn(&query, 1, &f).unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![qualified.id.as_str()],
            "窗外合格项应经扩窗召回（对照：正常扩窗不受 9k 终止影响）"
        );
    }

    // ---- M11（R-M11-2）：scope 尾星前缀——列表/可见列表/knn 候选三面 ----

    /// 前缀语料播种：team:eng 父 + 两子 + team:ops 兄弟 + personal:alice +
    /// personal:bob（bob 视角用），返回 body→scope 对照表。
    fn seed_scopes(s: &SqliteStore) -> Vec<(&'static str, String)> {
        let plan = [
            ("父", "team:eng"),
            ("子后端", "team:eng:be"),
            ("子前端", "team:eng:fe"),
            ("兄弟", "team:ops"),
            ("他人", "personal:alice"),
            ("本人", "personal:bob"),
        ];
        plan.iter()
            .map(|(tag, sc)| {
                let mut m = nm(&format!("前缀列表正文{tag}"));
                m.scope = (*sc).into();
                m.status = MemoryStatus::Active;
                let mem = s.add_memory(&m).unwrap();
                ((*tag), mem.id)
            })
            .collect()
    }

    /// 列表前缀：`team:eng*` 命中父+子树、兄弟不命中；纯星 Invalid；
    /// 可见列表（行级 ACL 与前缀正交组合，preflight A2）：前缀扩候选、
    /// 逐行照判——bob 视角 `personal:*` 只见 personal:bob（alice 不可见）。
    #[test]
    fn list_scope_prefix_and_visible_combination() {
        let s = tmp_store();
        seed_scopes(&s);

        let ids_of = |ms: Vec<Memory>| -> usize { ms.len() };

        // 前缀：父 + 两子 = 3
        let got = s
            .list_memories(
                None,
                None,
                Some(&["team:eng*".to_string()][..]),
                None,
                None,
                100,
                0,
            )
            .unwrap();
        assert_eq!(ids_of(got), 3, "team:eng* = 父 + 子树");
        // 精确（无星）行为零漂移
        let got = s
            .list_memories(
                None,
                None,
                Some(&["team:eng".to_string()][..]),
                None,
                None,
                100,
                0,
            )
            .unwrap();
        assert_eq!(ids_of(got), 1);
        // 纯星 → Invalid
        let err = s
            .list_memories(None, None, Some(&["*".to_string()][..]), None, None, 100, 0)
            .unwrap_err();
        assert!(
            err.downcast_ref::<CoreError>().is_some(),
            "纯星应为 CoreError：{err:#}"
        );

        // 可见列表 + 前缀组合：bob 视角 `personal:*`——前缀扩候选到两条
        // personal，行级谓词逐行照判 → 只见 personal:bob
        let view = ScopeView::new("bob", vec![], Vec::new(), Vec::new());
        let got = s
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
            .unwrap();
        let scopes: Vec<&str> = got.iter().map(|m| m.scope.as_str()).collect();
        assert_eq!(scopes, vec!["personal:bob"], "前缀扩候选 + ACL 逐行照判");

        // bob 视角 `team:eng*`：非 personal 全可见（行级不收口）
        let got = s
            .list_memories_visible(
                None,
                None,
                Some(&["team:eng*".to_string()][..]),
                None,
                None,
                &view,
                100,
                0,
            )
            .unwrap();
        assert_eq!(ids_of(got), 3);
    }

    /// knn 候选前缀：近邻填充项在 team:ops、合格项在 team:eng:be（查询
    /// 贴近填充）——scope 前缀 `team:eng*` 下填充被滤、子树合格项召回。
    #[test]
    fn knn_scope_prefix_filters_candidates() {
        let s = tmp_store();
        for i in 0..2 {
            let mut filler = nm(&format!("knn 前缀填充正文{i}"));
            filler.scope = "team:ops".into();
            filler.status = MemoryStatus::Active;
            let m = s.add_memory(&filler).unwrap();
            s.upsert_vector(&m.id, 2, &[0.9, 0.2]).unwrap();
        }
        let mut qual = nm("knn 前缀合格正文：深夜运维");
        qual.scope = "team:eng:be".into();
        qual.status = MemoryStatus::Active;
        let qualified = s.add_memory(&qual).unwrap();
        s.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();

        let query = [0.9f32, 0.2];
        let f = crate::backend::KnnFilter {
            type_: None,
            scope: Some(vec!["team:eng*".into()]),
            statuses: vec![MemoryStatus::Active],
        };
        let hits = s.knn(&query, 3, &f).unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![qualified.id.as_str()],
            "前缀滤掉 team:ops 填充、召回 team:eng:be 合格项"
        );

        // 纯星 → Invalid（knn 面同 400 语义）
        let f = crate::backend::KnnFilter {
            type_: None,
            scope: Some(vec!["*".into()]),
            statuses: vec![MemoryStatus::Active],
        };
        assert!(s.knn(&query, 3, &f).is_err());
    }

    // ---- M13（spec §12.9-1）：created_at 时间区间（列表下推 + knn 候选过滤） ----

    /// 时间语料播种：按插入序落 5 条——甲(team:eng:be/active)、乙(team:ops/
    /// active)、丙(personal:alice/active)、丁(personal:bob/active)、戊
    /// (team:eng:be/pending)——返回 (tag, id, created_at) 按插入序；插入序 =
    /// created_at 严格升序作前置断言（now_rfc3339 纳秒分辨率 + 逐条 SQL
    /// 往返隔开）。
    fn seed_times(s: &SqliteStore) -> Vec<(&'static str, String, String)> {
        let plan = [
            ("a", "team:eng:be", MemoryStatus::Active),
            ("b", "team:ops", MemoryStatus::Active),
            ("c", "personal:alice", MemoryStatus::Active),
            ("d", "personal:bob", MemoryStatus::Active),
            ("e", "team:eng:be", MemoryStatus::Pending),
        ];
        let mut out = Vec::new();
        for (tag, sc, st) in plan {
            let mut m = nm(&format!("时间列表正文{tag}"));
            m.scope = sc.into();
            m.status = st;
            let mem = s.add_memory(&m).unwrap();
            out.push((tag, mem.id, mem.created_at));
        }
        for w in out.windows(2) {
            assert!(w[0].2 < w[1].2, "前置：插入序 = created_at 严格升序");
        }
        out
    }

    /// 闭区间边界（since/until = created_at 恰好命中）+ 跨时区等价
    /// （+08:00 与 Z 同时刻同结果集）+ 分页在时间过滤下精确（LIMIT/OFFSET
    /// 在谓词过滤后的行集上取，R-M10-1 同裁定）。
    #[test]
    fn list_time_range_closed_boundaries_pagination_and_tz_equivalence() {
        let s = tmp_store();
        let seed = seed_times(&s);
        let created_of =
            |tag: &str| -> String { seed.iter().find(|(t, _, _)| *t == tag).unwrap().2.clone() };
        let tags_of = |ms: &[Memory]| -> Vec<&str> {
            let mut v: Vec<&str> = ms
                .iter()
                .map(|m| seed.iter().find(|(_, id, _)| *id == m.id).unwrap().0)
                .collect();
            v.sort_unstable();
            v
        };
        let list = |r: &crate::backend::TimeRange, limit: u32, offset: u32| {
            s.list_memories_ranged(
                None,
                None,
                None,
                None,
                None,
                None,
                Some(r),
                false,
                limit,
                offset,
            )
            .unwrap()
        };

        // since = b的 created_at：闭区间下界恰好命中b（a更早被剔）
        let r = TimeRange::parse_opt(Some(created_of("b").as_str()), None)
            .unwrap()
            .unwrap();
        assert_eq!(tags_of(&list(&r, 100, 0)), vec!["b", "c", "d", "e"]);

        // until = b的 created_at：闭区间上界恰好命中b（之后全被剔）
        let r_until = TimeRange::parse_opt(None, Some(created_of("b").as_str()))
            .unwrap()
            .unwrap();
        assert_eq!(tags_of(&list(&r_until, 100, 0)), vec!["a", "b"]);

        // 双界夹bc
        let r_both = TimeRange::parse_opt(
            Some(created_of("b").as_str()),
            Some(created_of("c").as_str()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(tags_of(&list(&r_both, 100, 0)), vec!["b", "c"]);

        // 跨时区等价：b时刻改写成 +08:00 表达 → 同一结果集
        let cst_str = chrono::DateTime::parse_from_rfc3339(&created_of("b"))
            .unwrap()
            .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        assert!(cst_str.ends_with("+08:00"), "前置：已换算 +08:00 形态");
        let r_cst = TimeRange::parse_opt(Some(cst_str.as_str()), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            tags_of(&list(&r_cst, 100, 0)),
            tags_of(&list(&r, 100, 0)),
            "+08:00 与 Z 同时刻命中同一行集"
        );

        // 分页精确：since=b 的行集按 modified_at DESC = [e,d,c,b]，
        // limit=2 offset=1 → [d,c]（tags_of 按字节序归一为 [c,d]）
        let page = list(&r, 2, 1);
        let tags = tags_of(&page);
        assert_eq!(tags, vec!["c", "d"], "时间过滤后的分页窗口");

        // None 区间 = 原语义零漂移（全量 5 条）
        let got = s
            .list_memories_ranged(None, None, None, None, None, None, None, false, 100, 0)
            .unwrap();
        assert_eq!(got.len(), 5);
    }

    /// 时间区间与 scope 前缀 / status / 行级 ACL 的 AND 组合（与 M11/M10
    /// 过滤栈正交叠加）。
    #[test]
    fn list_time_range_combines_scope_status_and_acl() {
        let s = tmp_store();
        let seed = seed_times(&s);
        let created_of =
            |tag: &str| -> String { seed.iter().find(|(t, _, _)| *t == tag).unwrap().2.clone() };
        let tags_of = |ms: &[Memory]| -> Vec<&str> {
            let mut v: Vec<&str> = ms
                .iter()
                .map(|m| seed.iter().find(|(_, id, _)| *id == m.id).unwrap().0)
                .collect();
            v.sort_unstable();
            v
        };
        let r = TimeRange::parse_opt(Some(created_of("b").as_str()), None)
            .unwrap()
            .unwrap();

        // scope 前缀 + since：team:eng* 子树内 ≥b → 只剩e（a在界外）
        let got = s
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
            .unwrap();
        assert_eq!(tags_of(&got), vec!["e"]);

        // + status=Active：e是 pending → 空
        let got = s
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
            .unwrap();
        assert!(got.is_empty());

        // status=Pending + since：只e
        let got = s
            .list_memories_ranged(
                None,
                Some(&MemoryStatus::Pending),
                None,
                None,
                None,
                None,
                Some(&r),
                false,
                100,
                0,
            )
            .unwrap();
        assert_eq!(tags_of(&got), vec!["e"]);

        // 行级 ACL（bob 视角，无显式行）+ since：c(personal:alice)不可见
        let view = ScopeView::new("bob", vec![], Vec::new(), Vec::new());
        let got = s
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
            .unwrap();
        assert_eq!(tags_of(&got), vec!["b", "d", "e"]);
    }

    /// A7（M86）NOT 排除语料：4 条 type/scope 交错（与 M62 双后端语料
    /// 同构——episodic/team:a、semantic/team:b:c、procedural/project:x、
    /// feedback/personal:hjx，全 active），返回 (tag, id)。
    fn seed_not_filter(s: &SqliteStore) -> Vec<(&'static str, String)> {
        let plan = [
            ("a", MemoryType::Episodic, "team:a"),
            ("b", MemoryType::Semantic, "team:b:c"),
            ("c", MemoryType::Procedural, "project:x"),
            ("d", MemoryType::Feedback, "personal:hjx"),
        ];
        let mut out = Vec::new();
        for (tag, t, sc) in plan {
            let mut m = nm(&format!("NOT过滤正文{tag}，内容互异"));
            m.type_ = t;
            m.scope = sc.into();
            m.status = MemoryStatus::Active;
            let mem = s.add_memory(&m).unwrap();
            out.push((tag, mem.id));
        }
        out
    }

    /// A7（M86）：NOT 排除下推（sqlite 面）——`type NOT IN` / scope 段
    /// 列表 OR 的否定外裹 `NOT (…)`（前缀段 `substr(scope,1,窗宽)=前缀`
    /// 同正面口径）/ 与正面过滤跨字段 AND / 全排空结果 / 否定空列表
    /// 恒不排除 / not_scope 纯星段 Invalid（段语法沿正面规则）。
    #[test]
    fn list_not_filter_type_scope_and_combination() {
        let s = tmp_store();
        let seed = seed_not_filter(&s);
        let tags_of = |ms: &[Memory]| -> Vec<&str> {
            let mut v: Vec<&str> = ms
                .iter()
                .map(|m| seed.iter().find(|(_, id)| *id == m.id).unwrap().0)
                .collect();
            v.sort_unstable();
            v
        };
        let list = |types: Option<&[MemoryType]>,
                    scopes: Option<&[String]>,
                    not_types: Option<&[MemoryType]>,
                    not_scopes: Option<&[String]>| {
            s.list_memories_ranged(
                types, None, scopes, not_types, not_scopes, None, None, false, 100, 0,
            )
            .unwrap()
        };

        // not_type=[episodic] → 排除 a → {b,c,d}
        let got = list(None, None, Some(&[MemoryType::Episodic]), None);
        assert_eq!(tags_of(&got), vec!["b", "c", "d"], "type NOT IN 排除");

        // not_scope=[team:*] 前缀段 → 排除 team 子树 {a,b} → {c,d}
        let got = list(None, None, None, Some(&["team:*".to_string()][..]));
        assert_eq!(tags_of(&got), vec!["c", "d"], "scope NOT 前缀段排除");

        // not_scope 精确段 → 排除单点 b → {a,c,d}
        let got = list(None, None, None, Some(&["team:b:c".to_string()][..]));
        assert_eq!(tags_of(&got), vec!["a", "c", "d"], "scope NOT 精确段排除");

        // 正面 scope=[team:*] × not_scope=[team:b*] 跨字段 AND → {a}
        let got = list(
            None,
            Some(&["team:*".to_string()][..]),
            None,
            Some(&["team:b*".to_string()][..]),
        );
        assert_eq!(tags_of(&got), vec!["a"], "正面×NOT 跨字段 AND");

        // 全排（not_type 覆盖全部 / not_scope 覆盖全子树）→ 空
        let got = list(
            None,
            None,
            Some(&[
                MemoryType::Episodic,
                MemoryType::Semantic,
                MemoryType::Procedural,
                MemoryType::Feedback,
            ]),
            None,
        );
        assert!(got.is_empty(), "not_type 全排空结果");
        let got = list(
            None,
            None,
            None,
            Some(
                &[
                    "team:*".to_string(),
                    "project:*".to_string(),
                    "personal:*".to_string(),
                ][..],
            ),
        );
        assert!(got.is_empty(), "not_scope 全排空结果");

        // 否定空列表 = 恒不排除（与正面空列表恒假互为镜像）
        let got = list(None, None, Some(&[]), Some(&[]));
        assert_eq!(tags_of(&got).len(), 4, "否定空集恒不排除");

        // not_scope 纯星段 → Invalid（段语法沿正面规则上抛）
        let err = s
            .list_memories_ranged(
                None,
                None,
                None,
                None,
                Some(&["*".to_string()][..]),
                None,
                None,
                false,
                100,
                0,
            )
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "not_scope 纯星应 Invalid：{err:#}"
        );
    }

    /// knn 时间过滤：近邻填充项早于 since（界外）、合格项晚于 since 且向量
    /// 更远——k=1 扩窗内填充被时间谓词剔、合格项召回（over-fetch 形状与
    /// R-M4-1/M10 同教义）；until 早于一切行 → 空；无区间零漂移。
    #[test]
    fn knn_time_range_filters_candidates() {
        let s = tmp_store();
        let mut earliest = String::new();
        for i in 0..2 {
            let mut m = nm(&format!("knn 时间填充正文{i}"));
            m.status = MemoryStatus::Active;
            let mem = s.add_memory(&m).unwrap();
            if i == 0 {
                earliest = mem.created_at.clone();
            }
            s.upsert_vector(&mem.id, 2, &[0.9, 0.2]).unwrap();
        }
        let mut qual = nm("knn 时间合格正文：深夜运维");
        qual.status = MemoryStatus::Active;
        let qualified = s.add_memory(&qual).unwrap();
        s.upsert_vector(&qualified.id, 2, &[0.1, 0.99]).unwrap();

        let query = [0.9f32, 0.2];
        let f = crate::backend::KnnFilter::visible();
        // since = 合格项 created_at：填充项（更早）被剔，k=1 扩窗后召回合格项
        let r = TimeRange::parse_opt(Some(qualified.created_at.as_str()), None)
            .unwrap()
            .unwrap();
        let hits = s.knn_ranged(&query, 1, &f, Some(&r)).unwrap();
        assert_eq!(
            hits.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec![qualified.id.as_str()],
            "时间谓词剔填充、召回界内合格项"
        );

        // until = 最早行前 1 秒 → 空集
        let before_all = (chrono::DateTime::parse_from_rfc3339(&earliest).unwrap()
            - chrono::TimeDelta::seconds(1))
        .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let r = TimeRange::parse_opt(None, Some(before_all.as_str()))
            .unwrap()
            .unwrap();
        let hits = s.knn_ranged(&query, 3, &f, Some(&r)).unwrap();
        assert!(hits.is_empty(), "全行界外应空：{hits:?}");

        // 无区间零漂移：knn 原语义（填充占前二，合格项不入 top-2）
        let hits = s.knn(&query, 2, &f).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(!hits.iter().any(|(id, _)| *id == qualified.id));
    }

    // ---- M3-1：trait 对象收口烟囱（收口成立的证据，非新行为断言） ----

    /// 装箱为 `Arc<dyn StoreBackend>` 后经 dyn 派发 + 阻塞池桥接走通
    /// 写→读→条件更新→版本链全链路（语义断言与同步路径既有测试同款）。
    #[tokio::test]
    async fn backend_trait_object_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let backend: std::sync::Arc<dyn StoreBackend> =
            Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
        let m = backend.add_memory(&nm("trait 对象收口烟囱")).await.unwrap();
        assert_eq!(
            backend.get_memory(&m.id).await.unwrap().unwrap().body,
            "trait 对象收口烟囱"
        );
        let mut upd = nm("trait 对象更新");
        upd.body = "trait 对象更新".into();
        let m2 = backend
            .update_memory(&m.id, &upd, "human:hjx", "trait 烟囱")
            .await
            .unwrap();
        assert_eq!(m2.body, "trait 对象更新");
        let vs = backend.list_versions(&m.id).await.unwrap();
        assert_eq!(vs.len(), 1, "update 应落一条版本快照");
        // 独立句柄（Clone 共享同一连接）与原句柄看到同一数据
        let cloned: std::sync::Arc<dyn StoreBackend> = {
            // 经 Concrete 句柄克隆后再装箱，证明共享连接而非重开库
            let s = SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
            let shared = s.clone();
            drop(s);
            Arc::new(shared) as std::sync::Arc<dyn StoreBackend>
        };
        assert_eq!(
            cloned
                .list_memories(None, None, None, None, None, 10, 0)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    /// trait 面的转录 upsert 与快照导出（补齐上例未触达的方法组抽样）。
    #[tokio::test]
    async fn backend_trait_object_transcript_and_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let backend: std::sync::Arc<dyn StoreBackend> =
            Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
        let t = backend
            .upsert_transcript(&nt("s1", "trait 转录全量"))
            .await
            .unwrap();
        assert_eq!(t.id.len(), 26);
        assert_eq!(
            backend
                .get_transcript(&t.id)
                .await
                .unwrap()
                .unwrap()
                .content,
            "trait 转录全量"
        );
        let snap = dir.path().join("snap.db");
        backend.snapshot_to(&snap).await.unwrap();
        assert!(snap.is_file(), "快照文件应落盘");
    }

    // ---- M46（Task 1）：handoffs 交接单——v13 迁移 + CRUD 全链 + 自愈 + reachable ----

    /// M46 主链路：v13 迁移（经 [`crate::Lingtai::open`] 全链路建库）→
    /// 建单（服务端 ULID/created_at、pending 初态）→ accepted（封
    /// accepted_at）→ 同态重复转移拒绝（Invalid）→ 同工作位拒绝 →
    /// 同人跨机放行 → in/out 方向 + 活跃 status 过滤 → done 收权后活跃
    /// 过滤不含（并封 closed_at）。
    ///
    /// （brief 测试草稿的两处编译面适配：`Lingtai::open` 为同步构造，
    /// 不带 `.await`；CoreError 断言走 `downcast_ref` 先例——DAO 面为
    /// anyhow::Result，语义与草稿逐字一致。）
    #[tokio::test]
    async fn handoff_v13_migration_and_crud() {
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open(dir.path()).unwrap();
        // 建单：跨用户
        let h = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: Some("claude-code".into()),
                to_user: "bob".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"s","decisions":"d","next_steps":"n","pitfalls":"p"}),
                docs: serde_json::json!([{"name":"spec.md","path":"docs/spec.md","content":"# spec"}]),
                memory_snapshots: serde_json::json!([{"id":"01X","type":"semantic","title":"t","body":"b","src_scope":"personal:alice"}]),
                session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        assert_eq!(h.status, HandoffStatus::Pending);
        assert!(!h.id.is_empty());
        assert!(!h.created_at.is_empty());
        // 状态机
        let h2 = lt
            .store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        assert_eq!(h2.status, HandoffStatus::Accepted);
        assert!(h2.accepted_at.is_some());
        assert!(h2.closed_at.is_none(), "accepted 不封 closed_at");
        // 非法转移：pending 才能接受 → accepted→accepted 拒（Invalid）
        let err = lt
            .store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "同态重复转移应 Invalid：{err:#}"
        );
        // 同工作位 400（Invalid）
        let err = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "alice".into(),
                to_machine: Some("mac-1".into()),
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: None,
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "同工作位建单应 Invalid：{err:#}"
        );
        // 同人跨机合法（machine 不同）
        lt.store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "alice".into(),
                to_machine: Some("mac-2".into()),
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        // 列表方向 + status 过滤（alice 的 outbox 同时含同人跨机单——
        // brief 草稿预期 1 漏计了该单，正确实现下应为 2）
        let inbox = lt
            .store
            .list_handoffs(
                "bob",
                "in",
                &[HandoffStatus::Pending, HandoffStatus::Accepted],
            )
            .await
            .unwrap();
        assert_eq!(inbox.len(), 1);
        let out = lt
            .store
            .list_handoffs(
                "alice",
                "out",
                &[HandoffStatus::Pending, HandoffStatus::Accepted],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 2, "跨用户单 + 同人跨机单都在 alice 的 outbox");
        assert!(out.iter().any(|r| r.id == h.id));
        // done 收权后活跃过滤不含（并封 closed_at）
        let h3 = lt
            .store
            .set_handoff_status(&h.id, HandoffStatus::Done, "alice")
            .await
            .unwrap();
        assert_eq!(h3.status, HandoffStatus::Done);
        assert!(h3.closed_at.is_some());
        let inbox2 = lt
            .store
            .list_handoffs(
                "bob",
                "in",
                &[HandoffStatus::Pending, HandoffStatus::Accepted],
            )
            .await
            .unwrap();
        assert!(inbox2.is_empty());
    }

    /// M46 迁移自愈：`user_version=13` 已记账但 handoffs 被 DROP → 重开
    /// info 日志 + 补建（表 + 两索引同事务）；版本不重拨；补建后 DAO 可写
    /// （空表重建——教义同 memory_edges/scope_acl 先例）。
    #[tokio::test]
    async fn handoff_v13_selfheal_rebuilds_empty_table() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let v: i64 = {
                let c = s.inner.conn.lock().unwrap();
                c.query_row("PRAGMA user_version", [], |r| r.get(0))
                    .unwrap()
            };
            assert_eq!(v, SCHEMA_VERSION, "前置：新库直开即 v13");
            let c = s.inner.conn.lock().unwrap();
            c.execute_batch("DROP TABLE handoffs;").unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        {
            let c = s2.inner.conn.lock().unwrap();
            let n: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='handoffs'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "自愈应补建 handoffs 表");
            let idx: i64 = c
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN \
                     ('idx_handoffs_inbox', 'idx_handoffs_outbox')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(idx, 2, "两索引应同批补建");
            let rows: i64 = c
                .query_row("SELECT count(*) FROM handoffs", [], |r| r.get(0))
                .unwrap();
            assert_eq!(rows, 0, "空表重建（既有交接单不恢复）");
            let v: i64 = c
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(v, SCHEMA_VERSION, "自愈不得重拨版本");
        }
        // 补建后 DAO 可用（同步 DAO 直用——concrete store 上固有方法
        // 优先于 trait 方法，add_memory 自愈用例同形态）：建单初态 pending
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
            .unwrap();
        assert_eq!(h.status, HandoffStatus::Pending);
    }

    /// M46 放行查询（Task 5 消费）：活跃单（pending/accepted）+
    /// to_user/from_user/machine/session_id 四元全中 → true；任一不匹配
    /// 或单已终态（done 收权）→ false。
    #[tokio::test]
    async fn handoff_reachable_positive_and_negative_gates() {
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open(dir.path()).unwrap();
        let h = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "bob".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        // 活跃单 + 四元全中
        assert!(
            lt.store
                .handoff_reachable("bob", "alice", "mac-1", "abc")
                .await
                .unwrap()
        );
        // to_user 不匹配（非受赠人）
        assert!(
            !lt.store
                .handoff_reachable("carol", "alice", "mac-1", "abc")
                .await
                .unwrap()
        );
        // from_user 不匹配（row_owner 非发起人）
        assert!(
            !lt.store
                .handoff_reachable("bob", "carol", "mac-1", "abc")
                .await
                .unwrap()
        );
        // session_refs 三元不命中（machine / session_id 各自不中）
        assert!(
            !lt.store
                .handoff_reachable("bob", "alice", "mac-2", "abc")
                .await
                .unwrap()
        );
        assert!(
            !lt.store
                .handoff_reachable("bob", "alice", "mac-1", "xyz")
                .await
                .unwrap()
        );
        // done 收权后不再放行（状态机：pending→accepted→done 两步走）
        lt.store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        lt.store
            .set_handoff_status(&h.id, HandoffStatus::Done, "alice")
            .await
            .unwrap();
        assert!(
            !lt.store
                .handoff_reachable("bob", "alice", "mac-1", "abc")
                .await
                .unwrap()
        );
    }

    /// M46 补充面（Task 3/5/6 依赖的签名面）：parent 悬空拒绝 → parent
    /// 在场续交链合法 → get 往返（JSON 列完整）→ "all" 方向两向并集 →
    /// 超管全量（空切片 = 不过滤）→ redirect 改派（清 to_machine/agent）
    /// → cancelled 封 closed_at → 终态 redirect 拒 → username 白名单拒。
    #[tokio::test]
    async fn handoff_redirect_cancel_all_and_parent_guards() {
        let dir = tempfile::tempdir().unwrap();
        let lt = crate::Lingtai::open(dir.path()).unwrap();
        let h = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "alice".into(),
                from_machine: Some("mac-1".into()),
                from_agent: None,
                to_user: "bob".into(),
                to_machine: Some("mac-9".into()),
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([{"machine":"mac-1","session_id":"abc"}]),
                parent_handoff_id: None,
            })
            .await
            .unwrap();
        // parent 悬空拒绝
        let err = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "bob".into(),
                from_machine: None,
                from_agent: None,
                to_user: "carol".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: Some("ghost".into()),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "parent 悬空应 Invalid：{err:#}"
        );
        // parent 在场 → 续交链合法（bob 再交 carol）
        let child = lt
            .store
            .create_handoff(&NewHandoff {
                from_user: "bob".into(),
                from_machine: None,
                from_agent: None,
                to_user: "carol".into(),
                to_machine: None,
                to_agent: None,
                note: serde_json::json!({"state":"","decisions":"","next_steps":"","pitfalls":""}),
                docs: serde_json::json!([]),
                memory_snapshots: serde_json::json!([]),
                session_refs: serde_json::json!([]),
                parent_handoff_id: Some(h.id.clone()),
            })
            .await
            .unwrap();
        assert_eq!(child.parent_handoff_id.as_deref(), Some(h.id.as_str()));
        // get 往返：JSON 列完整
        let got = lt.store.get_handoff(&h.id).await.unwrap().unwrap();
        assert_eq!(got.note, h.note);
        assert_eq!(got.session_refs, h.session_refs);
        assert_eq!(got.to_machine.as_deref(), Some("mac-9"));
        // "all" 方向：bob 两向并集 = 收件箱 h + 发件箱 child
        let all = lt
            .store
            .list_handoffs("bob", "all", &[HandoffStatus::Pending])
            .await
            .unwrap();
        assert_eq!(all.len(), 2, "all = in ∪ out");
        // 超管全量：空切片 = 不过滤，两单都在
        let everything = lt.store.list_handoffs_all(&[]).await.unwrap();
        assert_eq!(everything.len(), 2);
        // redirect 改派：to_user 换新、to_machine/to_agent 清空（R-M46-4-2：
        // expect 态 CAS——serve 按"授权判定时所读状态"传期望态）
        let redirected = lt
            .store
            .redirect_handoff(&h.id, "carol", HandoffStatus::Pending, "bob")
            .await
            .unwrap();
        assert_eq!(redirected.to_user, "carol");
        assert_eq!(redirected.to_machine, None);
        assert_eq!(redirected.to_agent, None);
        assert!(
            lt.store
                .list_handoffs("carol", "in", &[HandoffStatus::Pending])
                .await
                .unwrap()
                .len()
                == 2,
            "carol 收件箱 = 改派单 + 续交单"
        );
        // cancelled：pending → cancelled 合法并封 closed_at
        let cancelled = lt
            .store
            .set_handoff_status(&child.id, HandoffStatus::Cancelled, "bob")
            .await
            .unwrap();
        assert_eq!(cancelled.status, HandoffStatus::Cancelled);
        assert!(cancelled.closed_at.is_some());
        assert!(
            cancelled.accepted_at.is_none(),
            "未接手撤单不留 accepted_at"
        );
        // 终态再动一律拒：cancelled → accepted / redirect 都 Invalid
        for to in [HandoffStatus::Accepted, HandoffStatus::Cancelled] {
            let err = lt
                .store
                .set_handoff_status(&child.id, to, "bob")
                .await
                .unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "终态 → {to:?} 应 Invalid：{err:#}"
            );
        }
        let err = lt
            .store
            .redirect_handoff(&child.id, "dave", HandoffStatus::Pending, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "终态 redirect 应 Invalid：{err:#}"
        );
        // R-M46-4-2 CAS 拒绝用例（并发语义模拟）：期望态与当前态不符 →
        // Invalid（0 行命中——serve 转 409，客户端重读重判）
        let err = lt
            .store
            .redirect_handoff(&h.id, "dave", HandoffStatus::Accepted, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "CAS 拒绝：期望 accepted 实际 pending 应 Invalid：{err:#}"
        );
        lt.store
            .set_handoff_status(&h.id, HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        let err = lt
            .store
            .redirect_handoff(&h.id, "dave", HandoffStatus::Pending, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "CAS 拒绝：期望 pending 实际 accepted（并发 accept 翻态后旧读值）\
             应 Invalid：{err:#}"
        );
        // CAS 命中：expect=accepted 与当前一致 → 改派成功
        let accepted_redirect = lt
            .store
            .redirect_handoff(&h.id, "dave", HandoffStatus::Accepted, "bob")
            .await
            .unwrap();
        assert_eq!(accepted_redirect.to_user, "dave");
        // redirect username 白名单（大写拒——同 serve auth::valid_username 口径）
        let err = lt
            .store
            .redirect_handoff(&h.id, "Carol", HandoffStatus::Accepted, "bob")
            .await
            .unwrap_err();
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
            "username 白名单外应 Invalid：{err:#}"
        );
    }

    /// M46 数据损坏显式化：note JSON 列被手工改坏 → 读面明确报错
    /// （解析失败映射 `CoreError::Invalid`——`from_sql_conv` 包装，
    /// 经 rusqlite FromSqlConversionFailure 上抛；错误链含定位信息）。
    #[tokio::test]
    async fn handoff_corrupt_note_json_fails_loudly() {
        let f = tempfile::NamedTempFile::new().unwrap();
        let s = SqliteStore::open(f.path()).unwrap();
        let h = s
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
            .unwrap();
        {
            let c = s.inner.conn.lock().unwrap();
            c.execute(
                "UPDATE handoffs SET note = '{bad json' WHERE id = ?1",
                params![h.id],
            )
            .unwrap();
        }
        let err = s.get_handoff(&h.id).unwrap_err();
        let chain = format!("{err:#}");
        assert!(
            chain.contains("bad note json"),
            "损坏 note 应显式报错（得 {chain}）"
        );
    }

    // ---- M51 提案族（spec 2026-11-26 R-M51-1..6）----

    fn patch_of(body: &str) -> ProposalPatch {
        ProposalPatch {
            title: None,
            body: Some(body.to_string()),
            tags: None,
            confidence: None,
        }
    }

    /// M51：active semantic 记忆夹具（提案目标行）。
    fn active_memory(s: &SqliteStore, scope: &str) -> Memory {
        s.add_memory(&NewMemory {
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
        .unwrap()
    }

    /// propose edit 成功形态：提案行 pending / 继承 type+scope+title /
    /// body 换新 / sources 恰一根 lt:edit: 指针；目标行零改动。
    #[test]
    fn propose_edit_creates_pending_linked_row() {
        let st = tmp_store();
        let t = st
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
            .unwrap();
        let p = st
            .propose_memory_edit(&t.id, &patch_of("提案正文也至少十个字符"))
            .unwrap();
        assert_eq!(p.status, MemoryStatus::Pending);
        assert_eq!(p.type_, MemoryType::Semantic);
        assert_eq!(p.scope, "personal:u1");
        assert_eq!(p.title.as_deref(), Some("原题"));
        assert_eq!(p.body, "提案正文也至少十个字符");
        assert_eq!(
            p.sources,
            vec![format!("{EDIT_PROPOSAL_POINTER_PREFIX}{}", t.id)]
        );
        let after = st.get_memory_quiet(&t.id).unwrap().unwrap();
        assert_eq!(after.body, "原始正文至少十个字符以上", "目标行评审期零改动");
    }

    /// 校验矩阵：缺目标 NotFound；目标非 active IllegalTransition；
    /// 目标是提案行 Invalid；全空 patch Invalid；单开提案互斥 Invalid
    ///（edit 与 deprecate 互斥同证）；semantic body <10 字符 Invalid。
    #[test]
    fn propose_edit_validation_matrix() {
        let st = tmp_store();
        let t = active_memory(&st, "personal:u1");
        assert!(
            matches!(
                st.propose_memory_edit("01NOPE", &patch_of("x 至少十个字符哦")),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
            ),
            "缺目标 NotFound"
        );
        let pend = st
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
            .unwrap();
        assert!(
            matches!(
                st.propose_memory_edit(&pend.id, &patch_of("x 至少十个字符哦")),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "目标非 active 拒"
        );
        assert!(
            st.propose_memory_edit(&t.id, &ProposalPatch::default())
                .is_err(),
            "全空 patch 拒"
        );
        assert!(
            st.propose_memory_edit(&t.id, &patch_of("短")).is_err(),
            "semantic <10 chars 拒"
        );
        let p1 = st
            .propose_memory_edit(&t.id, &patch_of("第一版提案正文十個字以上哦"))
            .unwrap();
        assert!(
            st.propose_memory_edit(&t.id, &patch_of("第二版提案正文十個字以上哦"))
                .is_err(),
            "单开提案互斥"
        );
        assert!(
            st.propose_memory_deprecation(&t.id, "也想废弃").is_err(),
            "deprecate 与 edit 同锁互斥"
        );
        // 驳回后可再提案
        st.set_status(&p1.id, MemoryStatus::Archived, "human:t", "驳回")
            .unwrap();
        assert!(
            st.propose_memory_edit(&t.id, &patch_of("驳回后新提案十个字以上"))
                .is_ok()
        );
    }

    /// 目标 archived：propose 与 apply 双拒（IllegalTransition）。
    #[test]
    fn archived_target_rejected_on_propose_and_apply() {
        let st = tmp_store();
        let t = active_memory(&st, "personal:u1");
        st.set_status(&t.id, MemoryStatus::Archived, "human:t", "归档")
            .unwrap();
        assert!(
            matches!(
                st.propose_memory_edit(&t.id, &patch_of("对归档行提案十个字以上")),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "archived 目标 propose 拒"
        );
        // 先提案后归档 → apply 拒且提案行不动
        let t2 = active_memory(&st, "personal:u1");
        let p = st
            .propose_memory_edit(&t2.id, &patch_of("先提案后归档十个字以上"))
            .unwrap();
        st.set_status(&t2.id, MemoryStatus::Archived, "human:t", "归档")
            .unwrap();
        assert!(
            matches!(
                st.apply_memory_proposal(&p.id, "human:t", "批准"),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "archived 目标 apply 拒"
        );
        assert_eq!(
            st.get_memory_quiet(&p.id).unwrap().unwrap().status,
            MemoryStatus::Pending,
            "提案行不动"
        );
    }

    /// 提案行不可嵌套提案（目标 sources 含 lt:edit:/lt:deprecate: → Invalid）。
    #[test]
    fn cannot_propose_on_proposal_row() {
        let st = tmp_store();
        let t = active_memory(&st, "personal:u1");
        let p = st
            .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
            .unwrap();
        assert!(
            st.propose_memory_edit(&p.id, &patch_of("对提案行提案十个字以上"))
                .is_err()
        );
        assert!(
            st.propose_memory_deprecation(&p.id, "对提案行废弃")
                .is_err()
        );
    }

    /// apply edit：目标行版本链 +1（reason=传参）、内容四字段落、sources
    /// 保目标自带（不带提案指针）、提案行归档且归档快照 reason="proposal applied"。
    #[test]
    fn apply_edit_updates_target_and_archives_proposal() {
        let st = tmp_store();
        let t = st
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
            .unwrap();
        let p = st
            .propose_memory_edit(
                &t.id,
                &ProposalPatch {
                    title: Some("新题".into()),
                    body: Some("提案正文也是十个字以上".into()),
                    tags: Some(vec!["new".into()]),
                    confidence: Some(0.9),
                },
            )
            .unwrap();
        let updated = st
            .apply_memory_proposal(&p.id, "human:rev", crate::reasons::EDIT_PROPOSAL_APPLY)
            .unwrap();
        assert_eq!(updated.id, t.id);
        assert_eq!(updated.status, MemoryStatus::Active);
        assert_eq!(updated.body, "提案正文也是十个字以上");
        assert_eq!(updated.title.as_deref(), Some("新题"));
        assert_eq!(updated.tags, vec!["new".to_string()]);
        assert_eq!(updated.confidence, 0.9);
        assert_eq!(
            updated.sources,
            vec!["lt:file:x.md".to_string()],
            "sources 保目标自带"
        );
        let vs = st.list_versions(&t.id).unwrap();
        assert_eq!(vs.len(), 1);
        assert_eq!(vs[0].1, "human:rev");
        let pv = st.list_versions(&p.id).unwrap();
        assert_eq!(pv.len(), 1);
        assert_eq!(
            pv[0].2.as_deref(),
            Some("proposal applied"),
            "提案行归档快照"
        );
        assert_eq!(
            st.get_memory_quiet(&p.id).unwrap().unwrap().status,
            MemoryStatus::Archived
        );
    }

    /// apply deprecate：目标置 conflict（软失效）+ 提案行归档；目标内容不变。
    #[test]
    fn apply_deprecate_sets_conflict() {
        let st = tmp_store();
        let t = active_memory(&st, "personal:u1");
        let p = st
            .propose_memory_deprecation(&t.id, "这条过时了：新版本已上线替代")
            .unwrap();
        assert_eq!(
            p.type_,
            MemoryType::Feedback,
            "deprecate 提案 type=feedback"
        );
        assert!(p.body.contains("过时了"));
        assert_eq!(p.sources, vec![format!("lt:deprecate:{}", t.id)]);
        let updated = st
            .apply_memory_proposal(&p.id, "human:rev", crate::reasons::DEPRECATE_PROPOSAL_APPLY)
            .unwrap();
        assert_eq!(updated.status, MemoryStatus::Conflict);
        assert_eq!(updated.body, "原始正文至少十个字符以上", "内容不变");
        assert_eq!(
            st.get_memory_quiet(&p.id).unwrap().unwrap().status,
            MemoryStatus::Archived
        );
    }

    /// apply 防御：提案行非 pending / 无指针行 / 目标缺失 → 拒。
    #[test]
    fn apply_rejects_non_pending_pointerless_and_missing() {
        let st = tmp_store();
        let t = active_memory(&st, "personal:u1");
        assert!(
            matches!(
                st.apply_memory_proposal(&t.id, "h", "r"),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "无指针普通行拒"
        );
        assert!(
            matches!(
                st.apply_memory_proposal("01NOPE", "h", "r"),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::NotFound(s)) if s == "memory 01NOPE")
            ),
            "提案缺失 NotFound"
        );
        let p = st
            .propose_memory_edit(&t.id, &patch_of("提案正文十个汉字以上哦"))
            .unwrap();
        st.apply_memory_proposal(&p.id, "h", "r").unwrap();
        assert!(
            matches!(
                st.apply_memory_proposal(&p.id, "h", "r"),
                Err(e) if matches!(e.downcast_ref::<CoreError>(),
                    Some(CoreError::IllegalTransition(_)))
            ),
            "已归档提案重放拒"
        );
    }
}
