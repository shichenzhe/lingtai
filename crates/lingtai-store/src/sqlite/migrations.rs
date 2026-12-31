//! SQLite 迁移全链（两态机）。镜像：`pg/migrations.rs`
use super::*;

/// 建表 DDL。注意：`idx_memories_ttl` / `idx_memories_due`
/// 两个部分索引**不在**本 DDL——本 DDL 在 open 的两段判定之前无条件
/// 执行，部分索引的 `WHERE expires_at IS NOT NULL` 在列缺席时报
/// no such column，会把 DBA DROP COLUMN 残态自愈拦死在自愈段之前，
/// 故分别挪进 [`migrate_v21`] / [`migrate_v25`]（后者的 WHERE 同涉
/// 两新列，同理）。新建库由初始化序列对应步建索引（`user_version=0`
/// 全序列跑，列已由本 DDL 先建）。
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
  fired_at TEXT,
  occurred_at TEXT,
  pinned INTEGER NOT NULL DEFAULT 0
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

/// 四通道可见性视图（视图化）：`v_scope_visible(owner, scope)` =
/// 「视角用户 owner 可见 scope 行」对的全集，行集按四通道枚举——
/// ① personal 本人：scope 去 `personal:` 前缀后的**全部冒号截断段**逐个
/// 作为 owner 枚举（递归按首个 `:` 截尾——`scope = p` 精确臂的 u = 尾
/// 段全形、子树臂的 u = 各截断层，与旧模板 `scope = {p} OR
/// substr(scope,…) = {p} AND …':'` 双臂逐点等价；substr 字节序等值不走
/// LIKE，`_` 通配误匹配面的安全前提不变）；② project ACL：scope_acl
/// 行直映 `(user, scope)` 对（精确命中，行 > 档位）；③ team 成员：
/// team_members × scope 列表按根等值/`:` 后继子树连接；④ 档位通道：
/// 非 `personal:` 前缀且未被 scope_meta private 覆盖的 scope——**owner
/// 无关** → owner 置 NULL 哨兵（查询侧 `v.owner = ?u OR v.owner IS NULL`
/// 即「对任意视角用户成立」）。视图不参数化（两引擎同限），owner 单参
/// 留在查询侧（[`crate::query_ir::build_memories_where`] 的可见性子句）；
/// 与 PG 版语义逐通道等价（首段截断递推形态不同：本侧 `instr` /
/// PG `position`，均为首个冒号定位）。视图引用四表（memories /
/// scope_acl / team_members / scope_meta）在初始化序列 v15 步后齐——
/// 执行点在序列后（见 [`SqliteStore::open_with_dims`]）。防语义漂移的锁 =
/// pg.rs dual_tests 的 `v_scope_visible_view_matches_inline_template`
/// （视图 vs 冻结旧模板同库同数据结果集一致）。
const VIEW_SCOPE_VISIBLE: &str = "
CREATE VIEW IF NOT EXISTS v_scope_visible AS
WITH RECURSIVE scope_list(scope) AS (
  SELECT DISTINCT scope FROM memories
), personal_owner(scope, owner) AS (
  SELECT scope, substr(scope, 10)
    FROM scope_list WHERE substr(scope, 1, 9) = 'personal:'
  UNION ALL
  SELECT p.scope, substr(p.owner, 1, instr(p.owner, ':') - 1)
    FROM personal_owner p WHERE instr(p.owner, ':') > 0
)
SELECT owner, scope FROM personal_owner
UNION
SELECT \"user\", scope FROM scope_acl
UNION
SELECT t.\"user\", s.scope
  FROM team_members t JOIN scope_list s
    ON (s.scope = t.team
        OR (substr(s.scope, 1, length(t.team)) = t.team
            AND substr(s.scope, length(t.team) + 1, 1) = ':'))
UNION
SELECT NULL, s.scope FROM scope_list s
 WHERE substr(s.scope, 1, 9) <> 'personal:'
   AND NOT EXISTS (SELECT 1 FROM scope_meta m WHERE m.visibility = 'private'
                     AND (s.scope = m.scope
                          OR (substr(s.scope, 1, length(m.scope)) = m.scope
                              AND substr(s.scope, length(m.scope) + 1, 1) = ':')))
";

/// v2 迁移：transcripts 按 (machine, session_id) 去重
/// （重复组保留 id 最大 = 最新一行）并建唯一索引，之后由
/// [`SqliteStore::upsert_transcript_tristate`] 保证同会话只留最新全量。可重复执行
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

/// v3 迁移：dream 离线固化的键值水位表。`IF NOT EXISTS` 幂等。
const MIGRATE_V3: &str = "
CREATE TABLE IF NOT EXISTS dream_state (
  key   TEXT PRIMARY KEY,
  value TEXT
);
";

/// v4 迁移：向量缓存表（memory_id → dim + f32 小端 BLOB）。
/// 向量与全文索引同为可重建缓存：删表重开后由 backfill 补齐。
/// v6 迁移：scope ACL 权限表——`(scope, user)` 主键 + 角色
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

/// v7 迁移：服务端生成物缓存表——原 L0 会话摘要端点的指纹缓存
/// （L0 已随批 H 退役：表**停写不删**——建表与迁移账原样保留让新库与
/// 旧库同形，purge 级联的 owner 键清退仍对存量行生效；整表 DROP 记
/// 欠账）。`IF NOT EXISTS` 幂等。
const MIGRATE_V7: &str = "
CREATE TABLE IF NOT EXISTS gen_cache (
  cache_key   TEXT PRIMARY KEY,
  payload     TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  updated_at  TEXT NOT NULL
);
";

/// v8 迁移：用户账号表——token 身份自配置迁库
/// （`[auth]` 段移除）。`token_hash = sha256(token)` hex 唯一索引：高熵
/// token 的等值索引即安全查表（认证路径），**明文 token 永不落库**；
/// `disabled_at` 软禁用（NULL = 启用中）。时间列 TEXT
/// RFC3339（与 PG 同形——行形状跨后端一致，同 gen_cache）。表缺失
/// 自愈重建**空表**（表是结构，行是数据——账号由管理员
/// 按需重建，README 迁移 runbook）。`IF NOT EXISTS` 幂等。两列
/// `display_name`/`email`（用户档案面）新库由此直达；v16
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

/// v10 迁移（与 PG `MIGRATE_V10` 语义等价）：transcripts
/// 加 `owner TEXT NOT NULL DEFAULT 'default'`（ALTER 带 DEFAULT 即回填存量
/// 行——UPDATE 为防御性幂等空转）+ **唯一索引换代**：v2 的
/// `idx_transcripts_machine_session (machine, session_id)` 换为
/// `(owner, machine, session_id)`——owner 键扩展的库级不变量（同 owner 同
/// 会话至多一行，两 owner 同会话共存；owner 全 `'default'` 时与 v2 语义
/// 逐字节等价 = 零漂移）+ `(owner, at DESC)` 查询索引（latest/owners 扫描
/// 吃序）。v9 为 PG 专属（见 [`SQLITE_SCHEMA_VERSION`] 注），SQLite 链 v8 直升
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
pub(super) fn column_exists(conn: &Connection, table: &str, column: &str) -> anyhow::Result<bool> {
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
/// upsert 键扩展的库级不变量硬依赖）。
fn v10_indexes_missing(conn: &Connection) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='index' AND name IN \
         ('idx_transcripts_owner_machine_session', 'idx_transcripts_owner_at')",
        [],
        |r| r.get(0),
    )?;
    Ok(n < 2)
}

/// v11 迁移（与 PG `MIGRATE_V11` 语义等价）：
/// memory↔memory 无向边表——`(src_id, dst_id)` 主键（**canonical 存储
/// 序：字典序小者为 src**，存量行按此序写入，防 A→B/B→A
/// 双向重复）、weight CHECK（`> 0 AND <= 1`，库级兜住 DAO 之外的
/// 直写）、`idx_edges_dst` dst 侧索引（存量表停写不删，索引随表
/// 保留）。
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

/// v12 迁移（与 PG `MIGRATE_V12` 语义等价）：项目→团队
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

/// v13 迁移（与 PG `MIGRATE_V13` 语义等价）：handoffs 交接单表——
/// 跨用户会话交接通道的底账：id 小写 ULID 主键、
/// from/to 两侧身份（machine/agent 可缺省）、四个 JSON TEXT 列
/// （note/docs/memory_snapshots/session_refs，缺省 `[]`）、
/// `parent_handoff_id` 自引用（续交链，悬空在 DAO 面拒绝）、status 与
/// 三时间戳（created_at 必落，accepted_at/closed_at 终态封存）。
/// 收件箱/发件箱/团队池三索引（`(to_user, status)` /
/// `(from_user, status)` / `(to_team, status)`）：列表方向扫与放行查询
/// 的活跃单谓词都吃序。池单形态：`to_user` 可空（定向单恒有值——存量
/// 行为零漂移）、`to_team` 尾加池单定向团队列（写入面在 v29 之后接线）。
/// `IF NOT EXISTS` 幂等（迁移链步与自愈重放共用）。
const MIGRATE_V13: &str = "
CREATE TABLE IF NOT EXISTS handoffs (
  id TEXT PRIMARY KEY,
  from_user TEXT NOT NULL,
  from_machine TEXT,
  from_agent TEXT,
  to_user TEXT,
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
  closed_at TEXT,
  to_team TEXT
);
CREATE INDEX IF NOT EXISTS idx_handoffs_inbox  ON handoffs(to_user, status);
CREATE INDEX IF NOT EXISTS idx_handoffs_outbox ON handoffs(from_user, status);
CREATE INDEX IF NOT EXISTS idx_handoffs_team   ON handoffs(to_team, status);
";

/// v14 迁移（与 PG `MIGRATE_V14` 语义
/// 等价）：实体-关系两表——`entities`（`(scope, name)` 唯一：
/// 规范化名幂等合并的库级不变量；name 存归一形态、type 可空）+
/// `entity_relations`（**有向**三元组：`(src_id, dst_id, predicate,
/// source_memory_id)` 主键——同源同谓同对幂等，**不做 canonical 方向
/// 折叠**〔与 memory_edges 有意相左：关系语义携带方向载荷〕；
/// source_memory_id 溯源；scope 冗余列供邻接遍历逐步过滤）+
/// `idx_entity_relations_dst`（dst 侧索引——邻接双向发现走索引，PK 吃
/// src 侧）。纯增量表：缺省世界无实体数据，既有路径零查询变化（零漂移
/// ——entity pass 是唯一写者）。`IF NOT EXISTS` 幂等（迁移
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

/// v15 迁移(与 PG `MIGRATE_V15` 语义等价):成员实体 +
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
  name        TEXT,
  note        TEXT,
  created_at  TEXT NOT NULL,
  modified_at TEXT NOT NULL
);
";

/// v16 迁移（与 PG `MIGRATE_V16_DDL` 语义等价）：token 面
/// 外移 user_tokens 多 token 表——id 自增（吊销定向键）、username 外键、
/// token_hash UNIQUE（sha256 hex，明文永不落库）、label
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

/// v16 迁移步（新库初始化序列步；自愈重放共用）：建表 + 索引
/// （[`MIGRATE_V16_DDL`]）+ **数据搬运**——users.token_hash 单列搬为
/// user_tokens 首行（label='migrated'，created_at 沿用 users 行值）+ users
/// 去列。去列走**重建表**（`DROP COLUMN` 备选在 SQLite 不可行：
/// v8 的 token_hash 是内联 UNIQUE 约束列，`cannot drop UNIQUE column`，
/// 且其自动索引 sqlite_autoindex_* 不可显式 DROP INDEX）——序：stash 暂存
/// token 数据 → 重建 users（无 token_hash，此际 user_tokens 尚空、DROP
/// 旧行不触 FK）→ 从 stash 回填。搬运以 `column_exists(users, token_hash)`
/// 守卫：v16 已记账但表被 DROP 的自愈重放（表是结构，令牌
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

/// v17 迁移（与 PG 链后专段语义等价）：user_tokens
/// 加 `expires_at TEXT`（NULL = 永久——只做按次登录可选 TTL，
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

/// v18 迁移（与 PG `MIGRATE_V18`
/// 语义等价）：实体别名表——`(scope, alias)` 唯一（同 scope 同归一别名
/// 至多一行，跨 scope 同名是不同行——scope 纪律）；`alias` 存归一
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

/// v19 迁移（与 PG `MIGRATE_V19` 语义等价）：
/// webhooks 事件外发订阅表。`kinds` 存 JSON 数组串（空数组 = 订阅全部；
/// `prefix.*` 通配匹配在 serve 投递面）；`secret` 明文行存（HMAC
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
/// v22 迁移的 conflicts 建表步（与 PG
/// `MIGRATE_V22` 建表语句语义等价）：矛盾裁决队列底座——`kind` 两源
/// 枚举（on_write_suspect = cross_check 新条嫌疑 / audit_unverifiable =
/// 抽查 pass 的不可验证；该 pass 已退役，此类不再产生）；`status` 三态
/// （open → resolved/dismissed，单次裁决终态）；`left_id`/`right_id` 记
/// 矛盾对（on_write：左旧右新；unverifiable：左 = 记忆 id，右 NULL）；
/// `evidence` 存脱敏后的 LLM 裁决理由摘要（redact 通道）；裁决人/时刻/
/// 结论留审计面。CHECK 枚举兜库级（DAO 之外的直写拒收）。纯增量表 +
/// 零回填；`IF NOT EXISTS` 幂等（迁移链步与自愈重放共用；单语句原子，
/// v18/v19 同房式无须事务包裹）。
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

/// v20 迁移：transcripts 加 tombstone 列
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

/// v21 迁移：memories 加 `expires_at TEXT`
/// （RFC3339 UTC 归一串，NULL = 永续）+ TTL 部分索引（检索面
/// TTL 门 `has_ttl_memories` 的 EXISTS 谓词走 `WHERE expires_at IS NOT
/// NULL` 部分索引 O(1)——无 TTL 世界零额外扫描）。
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

/// v22 迁移：transcripts 加
/// `untrusted INTEGER NOT NULL DEFAULT 0`（外部上下文标记——encode 门
/// 下推排除，读面照常）+ 建 conflicts 矛盾裁决表（裁决队列底座）。与 v20/v21 同房式：幂等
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

/// v23 迁移（与 PG `migrate_v23_sqls` 语义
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

/// v24 迁移（Web UI 用户档案面）：users 加 `display_name` /
/// `email` 两列——v16 整表重建吞列的链尾兜回（见 [`SQLITE_SCHEMA_VERSION`] 注）。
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

/// v25 迁移（与 PG `migrate_v26` 语义等价）：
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

/// v26 迁移：events 审计表补 `(kind, at)` 复合索引 `idx_events_kind_at`
/// （spec 2026-12-08-events-retention——分级保留 DELETE 的 kind 等值 +
/// at 范围谓词走索引，免全表扫）。沿 v21 房式：`IF NOT EXISTS` 幂等、
/// 索引唯一创建点在迁移步（基线 DDL 不建）、纯加索引零行触变零回填，
/// 单语句原子无须事务包裹。与 PG `MIGRATE_V27` 语义等价；满版本库
/// 「索引单缺失」不自愈（v21 同口径——索引由迁移/新建路径保证存在）。
fn migrate_v26(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_events_kind_at ON events(kind, at)")
        .context("create idx_events_kind_at (v26)")?;
    Ok(())
}

/// v27 迁移（与 PG `MIGRATE_V28` 语义等价）：scope_meta 加 `name TEXT`
/// ——团队 / 项目 scope 的显示名（管理面维护，scope 人读标签的单源）。
/// `column_exists` 守卫幂等（v24 同款）：新库建表已含该列，空转；纯加列
/// 零回填，单语句原子无须事务包裹。
fn migrate_v27(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "scope_meta", "name")? {
        conn.execute("ALTER TABLE scope_meta ADD COLUMN name TEXT", [])
            .context("add scope_meta.name (v27)")?;
    }
    Ok(())
}

/// v28 迁移（与 PG `MIGRATE_V29` 语义等价）：memories 加 `occurred_at TEXT`
/// ——业务发生时间（NULL = 缺值，读出面回落 created_at）。`column_exists` 守卫
/// 幂等（v27 同款）：新库建表已含该列，空转；纯加列零回填，单语句原子。
fn migrate_v28(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "memories", "occurred_at")? {
        conn.execute("ALTER TABLE memories ADD COLUMN occurred_at TEXT", [])
            .context("add memories.occurred_at (v28)")?;
    }
    Ok(())
}

/// v29 迁移（与 PG `MIGRATE_V30` 语义等价）：handoffs 表重建——to_user
/// 去 NOT NULL + 尾加 to_team 池位列 + idx_handoffs_team。16 存量列全拷
/// （不吞列，故无 v16 式 stash）；守卫幂等（新库 v13 已建新形态，跳过）。
pub(super) fn migrate_v29(conn: &Connection) -> anyhow::Result<()> {
    if column_exists(conn, "handoffs", "to_team")? {
        return Ok(());
    }
    // FK 面差异（v16 重建无此问题：users_v16 无 FK、user_tokens 时为空表）：
    // handoffs 自引用 FK 下，连接恒 foreign_keys=ON（open_with_dims 固定），
    // DROP 旧表的隐式 DELETE 会撞新表在拷行的外键——按 SQLite 官方表重建
    // 配方在**事务外**关 FK（事务内该 PRAGMA 是 no-op），重建后
    // foreign_key_check 自证再还开（成败两路都还开，open 失败即中止无残留）。
    conn.execute_batch("PRAGMA foreign_keys = OFF")
        .context("disable foreign_keys for handoffs rebuild (v29)")?;
    let inner = || -> anyhow::Result<()> {
        conn.execute_batch(
            "CREATE TABLE handoffs_v29 (
              id TEXT PRIMARY KEY,
              from_user TEXT NOT NULL,
              from_machine TEXT,
              from_agent TEXT,
              to_user TEXT,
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
              closed_at TEXT,
              to_team TEXT
            );
            INSERT INTO handoffs_v29 SELECT id, from_user, from_machine, from_agent, \
                to_user, to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
                parent_handoff_id, status, created_at, accepted_at, closed_at, NULL FROM handoffs;
            DROP TABLE handoffs;
            ALTER TABLE handoffs_v29 RENAME TO handoffs;
            CREATE INDEX IF NOT EXISTS idx_handoffs_inbox  ON handoffs(to_user, status);
            CREATE INDEX IF NOT EXISTS idx_handoffs_outbox ON handoffs(from_user, status);
            CREATE INDEX IF NOT EXISTS idx_handoffs_team   ON handoffs(to_team, status);",
        )
        .context("rebuild handoffs (v29)")?;
        // 官方配方的收尾自证：续交链经全拷应完整过检（违例即中止回滚）
        let bad: i64 = conn
            .query_row(
                "SELECT count(*) FROM pragma_foreign_key_check('handoffs')",
                [],
                |r| r.get(0),
            )
            .context("foreign_key_check after handoffs rebuild (v29)")?;
        anyhow::ensure!(bad == 0, "handoffs 重建后外键自检未过（{bad} 行违例）");
        Ok(())
    };
    // BEGIN 失败也走还开 FK 的公共尾（早退 `?` 会把连接留在 FK 关闭态）
    let result = match conn.execute_batch("BEGIN").context("begin v29 migration") {
        Ok(()) => match inner() {
            Ok(()) => conn.execute_batch("COMMIT").context("commit v29 migration"),
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        },
        Err(e) => Err(e),
    };
    conn.execute_batch("PRAGMA foreign_keys = ON")
        .context("re-enable foreign_keys after handoffs rebuild (v29)")?;
    result
}

/// v30 迁移（与 PG `MIGRATE_V31` 语义等价）：memories 加 `pinned INTEGER NOT NULL
/// DEFAULT 0`——置顶位。`column_exists` 守卫幂等：新库建表已含该列，空转；
/// 纯加列，存量行取缺省 0。
fn migrate_v30(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "memories", "pinned")? {
        conn.execute(
            "ALTER TABLE memories ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            [],
        )
        .context("add memories.pinned (v30)")?;
    }
    Ok(())
}

/// v31 迁移（与 PG `MIGRATE_V32` 语义等价）：建 `mem_vec_hash`——向量行的内容哈希
/// （主键 + 外键级联删；单独成表，vec0 虚表加不了列）。`table_exists` 守卫幂等；自愈
/// 补建的是空表，既有向量行一律按「来历不明」处理（回填不动）。
fn migrate_v31(conn: &Connection) -> anyhow::Result<()> {
    if !table_exists(conn, "mem_vec_hash")? {
        conn.execute_batch(
            "CREATE TABLE mem_vec_hash (
      memory_id TEXT PRIMARY KEY REFERENCES memories(id) ON DELETE CASCADE,
      content_hash TEXT NOT NULL
    )",
        )
        .context("create mem_vec_hash (v31)")?;
    }
    Ok(())
}

/// v32（#20 一次性登录码）：`login_codes` 表——码只存 sha256（明文不出库）、
/// `used_at` 非空即焚（一次性）、`expires_at` 字典序即时间序（RFC3339 UTC
/// 定形，同域既有约定）；哈希等值查走部分索引（未用行才可兑换）。
fn migrate_v32(conn: &Connection) -> anyhow::Result<()> {
    if !table_exists(conn, "login_codes")? {
        conn.execute_batch(
            "CREATE TABLE login_codes (
      id TEXT PRIMARY KEY,
      code_hash TEXT NOT NULL UNIQUE,
      username TEXT NOT NULL,
      cookie_value TEXT NOT NULL,
      path_prefix TEXT NOT NULL,
      expires_at TEXT NOT NULL,
      used_at TEXT,
      created_at TEXT NOT NULL
    );
    CREATE INDEX idx_login_codes_open ON login_codes(code_hash) WHERE used_at IS NULL;",
        )
        .context("create login_codes (v32)")?;
    }
    Ok(())
}

/// v5（迁移截断后瘦身）：建 sqlite-vec vec0 虚拟表
/// `mem_vec`（`memory_id TEXT PRIMARY KEY, embedding float[dims]
/// distance_metric=cosine`，dims 取 [`resolve_vec_dims`] 事实源优先级）。
/// 原「从 memory_vectors BLOB 表无损搬运 + 删旧表」段已移除——legacy 表
/// 随 v4 步骤一并废除（新库直建 vec0；旧库被最低版本拒绝门拦截）。单事务。
fn migrate_v5(conn: &Connection, open_dims: usize) -> anyhow::Result<()> {
    let dims = resolve_vec_dims(conn, open_dims)?;
    conn.execute_batch("BEGIN")?;
    let inner = || -> anyhow::Result<()> {
        conn.execute_batch(&format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS mem_vec USING vec0(\
             memory_id TEXT PRIMARY KEY, embedding float[{dims}] distance_metric=cosine)"
        ))
        .context("create mem_vec (vec0)")?;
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
pub(super) fn table_exists(conn: &Connection, name: &str) -> anyhow::Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

impl SqliteStore {
    /// open 壳的迁移段入口：版本读取 + 两道拒绝门 + 基线 DDL +
    /// 两态机（新库折叠全序列 / 现役库结构自愈）+ 单调 ULID 播种 +
    /// v_scope_visible + 维度解析 + user_version 盖章；返回解析后维度。
    // 段体自 open_with_dims 逐字节平移：conn 形参由值转引用后段内 `&conn`
    // 串为自动强转形态（clippy needless_borrow），零体变换优先故整段豁免。
    #[allow(clippy::needless_borrow)]
    pub(crate) fn init_schema(conn: &Connection, dims: usize) -> anyhow::Result<usize> {
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .context("read user_version")?;
        // 前向降级守卫：版本更高的库由更新版本的 LingTai 创建，
        // 旧程序既不认识其结构也不该跑旧迁移——明确报错拒绝降级打开
        // （两个版本号都写进消息；绝不静默回写 user_version）
        if version > SQLITE_SCHEMA_VERSION {
            anyhow::bail!(
                "库由更新版本的 LingTai 创建（user_version={version}），\
                 当前程序仅支持 schema v{SQLITE_SCHEMA_VERSION}，拒绝降级打开；\
                 请升级程序后再打开该库"
            );
        }
        // 最低版本拒绝门（未发版迁移截断裁定，与 PG 侧
        // migrate 的拒绝门对称）：0 < version < SQLITE_SCHEMA_VERSION 的旧库拒绝
        // 打开——历史中间态库不再支持升级；新库（version=0）走 DDL 全形 +
        // 幂等初始化序列，现役库（=SQLITE_SCHEMA_VERSION）走结构自愈分支。
        // 绝不静默把旧库盖上当前版本号（链尾盖章只对已知两态可达）。
        if version > 0 && version < SQLITE_SCHEMA_VERSION {
            anyhow::bail!(
                "库 schema 版本过旧（user_version={version}，本程序支持\
                 v{SQLITE_SCHEMA_VERSION}）：历史中间态库不再支持升级（未发版\
                 迁移截断）；请重建库，或换用保留旧链的历史版本程序\
                 迁移后再升级"
            );
        }
        // 两段式（迁移折叠，与 PG「单基线 + 自愈」形态对齐）：
        // 两道拒绝门之后仅剩两态可达——version==0（新库）与
        // version==SQLITE_SCHEMA_VERSION（现役库）。基线 DDL 两态共享
        // （IF NOT EXISTS 幂等，恒在段判定之前执行——部分索引不进 DDL 的
        // 原因见 [`DDL`] 注）。
        conn.execute_batch(DDL).context("run migrations")?;
        if version == 0 {
            // 新库：幂等初始化全序列（原版本链各 `version < N` 门对新库恒真，
            // 折叠 = 死门删除；步骤语句与执行序不变，各步语义见对应
            // migrate_vN/MIGRATE_VN 文档注。v9 为 PG 专属跳号，v8 后直达 v10）
            conn.execute_batch(MIGRATE_V2)
                .context("migrate to v2 (transcripts session dedup + unique index)")?;
            conn.execute_batch(MIGRATE_V3)
                .context("migrate to v3 (dream_state kv)")?;
            migrate_v5(&conn, dims).context("migrate to v5 (sqlite-vec vec0 mem_vec)")?;
            conn.execute_batch(MIGRATE_V6)
                .context("migrate to v6 (scope_acl)")?;
            conn.execute_batch(MIGRATE_V7)
                .context("migrate to v7 (gen_cache)")?;
            conn.execute_batch(MIGRATE_V8)
                .context("migrate to v8 (users)")?;
            migrate_v10(&conn).context("migrate to v10 (transcripts owner)")?;
            conn.execute_batch(MIGRATE_V11)
                .context("migrate to v11 (memory_edges)")?;
            conn.execute_batch(MIGRATE_V12)
                .context("migrate to v12 (project_team)")?;
            // v13/v14：建表 + 索引须同事务——execute_batch 逐句 autocommit，
            // 中断会让下次 open 的表探针见在场即跳过自愈、索引永搁
            // （[`migrate_v10`] 同房式）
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
            conn.execute_batch(MIGRATE_V15)
                .context("migrate to v15 (team_members + scope_meta)")?;
            migrate_v16(&conn).context("migrate to v16 (user_tokens multi-token)")?;
            migrate_v17(&conn).context("migrate to v17 (user_tokens.expires_at)")?;
            conn.execute_batch(MIGRATE_V18)
                .context("migrate to v18 (entity_aliases)")?;
            conn.execute_batch(MIGRATE_V19)
                .context("migrate to v19 (webhooks)")?;
            migrate_v20(&conn).context("migrate to v20 (transcripts.purged_at)")?;
            migrate_v21(&conn).context("migrate to v21 (memories.expires_at)")?;
            migrate_v22(&conn).context("migrate to v22 (transcripts.untrusted + conflicts)")?;
            migrate_v23(&conn, dims).context("migrate to v23 (transcript_vec)")?;
            migrate_v24(&conn).context("migrate to v24 (users.display_name/email)")?;
            migrate_v25(&conn).context("migrate to v25 (memories.trigger_at/fired_at)")?;
            migrate_v26(&conn).context("migrate to v26 (idx_events_kind_at)")?;
            migrate_v27(&conn).context("migrate to v27 (scope_meta.name)")?;
            migrate_v28(&conn).context("migrate to v28 (memories.occurred_at)")?;
            migrate_v29(&conn).context("migrate to v29 (handoffs pool)")?;
            migrate_v30(&conn).context("migrate to v30 (memories.pinned)")?;
            migrate_v31(&conn).context("migrate to v31 (mem_vec_hash)")?;
            migrate_v32(&conn).context("migrate to v32 (login_codes)")?;
        } else {
            // 现役库（version==SQLITE_SCHEMA_VERSION）结构自愈：结构探针
            // 序贯幂等修复（缺表补表/缺列补列/缺索引补索引，探针序 = 原版本
            // 序——前段补建的表是后段探针/语句的依赖，如 v8 补建 users 后
            // v16/v17/v24 的列探针才可判）；行数据不恢复（表是结构，行是
            // 数据——各面「不恢复后如何再生」的深语义统一在
            // docs/architecture.md §3.2 自愈教义）。日志文案里的
            // 「user_version=N 已记账」指引入该结构的版本号（现役态已越过 N）。
            if !table_exists(&conn, "mem_vec")? {
                tracing::info!(
                    dims,
                    "mem_vec 表缺失（user_version=5 已记账）：自愈补建空向量表，\
                     lingtai embed 可全量回填"
                );
                migrate_v5(&conn, dims).context("self-heal recreate mem_vec (vec0)")?;
                // 向量表整体重建 = 全库向量都没了：哈希行一并清掉，全库回到「来历不明」
                // （与 PG 重建空表同态；否则哈希行与向量行的一一对应要等下次回填才恢复）
                if table_exists(&conn, "mem_vec_hash")? {
                    conn.execute_batch("DELETE FROM mem_vec_hash")
                        .context("clear vector hashes with the rebuilt mem_vec")?;
                }
            }
            if !table_exists(&conn, "scope_acl")? {
                tracing::info!(
                    "scope_acl 表缺失（user_version=6 已记账）：自愈补建空 ACL 表，\
                     既有授权行不恢复、按需重配"
                );
                conn.execute_batch(MIGRATE_V6)
                    .context("self-heal recreate scope_acl")?;
            }
            // gen_cache（v7）自愈已随 L0 退役移除（批 H）：表停写不删，
            // 缺表不再补建——purge 级联对该表按「表在场才清」的存量形态
            // 运行（新库基线仍建空表）。
            if !table_exists(&conn, "users")? {
                tracing::info!(
                    "users 表缺失（user_version=8 已记账）：自愈补建空账号表，\
                     既有账号不恢复、经 bootstrap 超管按需重建"
                );
                conn.execute_batch(MIGRATE_V8)
                    .context("self-heal recreate users")?;
            }
            // v10 触发面含索引单缺失（列在场、索引被 DBA DROP——owner 范围
            // 唯一索引是 upsert 键扩展的库级不变量硬依赖，与 PG 同口径，
            // T1 评审 Important-1/Minor-2）
            if !column_exists(&conn, "transcripts", "owner")? || v10_indexes_missing(&conn)? {
                tracing::info!(
                    "transcripts owner 列或 v10 索引缺失（user_version=10 已记账）：\
                     自愈重放 v10 补齐"
                );
                migrate_v10(&conn).context("self-heal recreate transcripts.owner")?;
            }
            // v11/v13/v14 自愈收进单事务：分句 autocommit 中断会让下次 open
            // 的表探针见在场即跳过、姊妹表/索引永不补建
            if !table_exists(&conn, "memory_edges")? {
                tracing::info!(
                    "memory_edges 表缺失（user_version=11 已记账）：自愈补建空边表，\
                     既有边不恢复（记忆边图谱已退役，不再有新写入）"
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
            if !table_exists(&conn, "project_team")? {
                tracing::info!(
                    "project_team 表缺失（user_version=12 已记账）：自愈补建空归属表，\
                     既有映射不恢复、按需重配"
                );
                conn.execute_batch(MIGRATE_V12)
                    .context("self-heal recreate project_team")?;
            }
            if !table_exists(&conn, "handoffs")? {
                tracing::info!(
                    "handoffs 表缺失（user_version=13 已记账）：自愈补建空交接单表，\
                     既有交接单不恢复、按需重发"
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
            if !table_exists(&conn, "entities")? || !table_exists(&conn, "entity_relations")? {
                tracing::info!(
                    "entities/entity_relations 表缺失（user_version=14 已记账）：\
                     自愈补建空表，既有实体/关系不恢复、entity pass 重扫可重建"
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
            if !table_exists(&conn, "team_members")? || !table_exists(&conn, "scope_meta")? {
                tracing::info!(
                    "team_members/scope_meta 表缺失(user_version=15 已记账):\
                     自愈补建空表"
                );
                conn.execute_batch(MIGRATE_V15)
                    .context("self-heal recreate v15 tables")?;
            }
            // v16 触发面二合一：user_tokens 表缺失，或 users 仍带 token_hash
            // 列（v8 自愈重放建出的 v8 形态；重放 migrate_v16 内部
            // column_exists 守卫裁剪——列在场走全量搬运，缺席只补建空表）
            if !table_exists(&conn, "user_tokens")? || column_exists(&conn, "users", "token_hash")?
            {
                tracing::info!(
                    "user_tokens 表缺失或 users 带 token_hash 列(user_version=16 已记账):\
                     自愈重放 v16 收敛形态,既有令牌不恢复、重发即恢复"
                );
                migrate_v16(&conn).context("self-heal converge v16 shape")?;
            }
            if !column_exists(&conn, "user_tokens", "expires_at")? {
                tracing::info!(
                    "user_tokens.expires_at 列缺失(user_version=17 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v17(&conn).context("self-heal add user_tokens.expires_at (v17)")?;
            }
            if !table_exists(&conn, "entity_aliases")? {
                tracing::info!(
                    "entity_aliases 表缺失(user_version=18 已记账):\
                     自愈补建空别名表,既有别名不恢复、消歧步重扫可重建"
                );
                conn.execute_batch(MIGRATE_V18)
                    .context("self-heal recreate entity_aliases (v18)")?;
            }
            if !table_exists(&conn, "webhooks")? {
                tracing::info!(
                    "webhooks 表缺失(user_version=19 已记账):\
                     自愈补建空订阅表,既有订阅不恢复、重新创建即恢复"
                );
                conn.execute_batch(MIGRATE_V19)
                    .context("self-heal recreate webhooks (v19)")?;
            }
            if !column_exists(&conn, "transcripts", "purged_at")? {
                tracing::info!(
                    "transcripts.purged_at 列缺失(user_version=20 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v20(&conn).context("self-heal add transcripts.purged_at (v20)")?;
            }
            if !column_exists(&conn, "memories", "expires_at")? {
                tracing::info!(
                    "memories.expires_at 列缺失(user_version=21 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v21(&conn).context("self-heal add memories.expires_at (v21)")?;
            }
            if !column_exists(&conn, "transcripts", "untrusted")?
                || !table_exists(&conn, "conflicts")?
            {
                tracing::info!(
                    "transcripts.untrusted 列或 conflicts 表缺失(user_version=22 已记账):\
                     自愈重放 v22 补齐,行数据不动"
                );
                migrate_v22(&conn).context("self-heal v22 (transcripts.untrusted + conflicts)")?;
            }
            if !table_exists(&conn, "transcript_vec")? {
                tracing::info!(
                    "transcript_vec 表缺失(user_version=23 已记账):\
                     自愈补建空段向量表,索引联动可全量回填"
                );
                migrate_v23(&conn, dims).context("self-heal recreate transcript_vec (v23)")?;
            }
            if !column_exists(&conn, "users", "display_name")?
                || !column_exists(&conn, "users", "email")?
            {
                tracing::info!(
                    "users 档案列缺失（user_version=24 已记账）：\
                     自愈补列，行数据不动（2026-12-01 用户档案面）"
                );
                migrate_v24(&conn).context("self-heal add users.profile columns (v24)")?;
            }
            // v25/v21 列在部分索引 WHERE 里，须先 DROP INDEX 再 DROP COLUMN
            // 才会到达本残态
            if !column_exists(&conn, "memories", "trigger_at")?
                || !column_exists(&conn, "memories", "fired_at")?
            {
                tracing::info!(
                    "memories.trigger_at/fired_at 列缺失(user_version=25 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v25(&conn).context("self-heal v25 (memories.trigger_at/fired_at)")?;
            }
            if !column_exists(&conn, "scope_meta", "name")? {
                tracing::info!(
                    "scope_meta.name 列缺失(user_version=27 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v27(&conn).context("self-heal v27 (scope_meta.name)")?;
            }
            if !column_exists(&conn, "memories", "occurred_at")? {
                tracing::info!(
                    "memories.occurred_at 列缺失(user_version=28 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v28(&conn).context("self-heal v28 (memories.occurred_at)")?;
            }
            // v29 触发面：已记账但 handoffs.to_team 缺列（DBA DROP COLUMN
            // 残态；DROP 须先拆 idx_handoffs_team）→ 重放 v29 表重建收敛
            // 新形态（v16「重放收敛形态」同房式；行数据全拷不丢）
            if !column_exists(&conn, "handoffs", "to_team")? {
                tracing::info!(
                    "handoffs.to_team 列缺失(user_version=29 已记账):\
                     自愈重放 v29 重建表,行数据不动"
                );
                migrate_v29(&conn).context("self-heal v29 (handoffs pool)")?;
            }
            if !column_exists(&conn, "memories", "pinned")? {
                tracing::info!(
                    "memories.pinned 列缺失(user_version=30 已记账):\
                     自愈补列,行数据不动"
                );
                migrate_v30(&conn).context("self-heal v30 (memories.pinned)")?;
            }
            // v31 向量哈希面：已记账但 mem_vec_hash 缺表（DBA DROP TABLE 残态）
            // → 重放 v31 补建空表；既有向量行自此按「来历不明」处理（回填
            // 不动，`lingtai embed --force` 全库重记）
            if !table_exists(&conn, "mem_vec_hash")? {
                tracing::info!(
                    "mem_vec_hash 表缺失（user_version=31 已记账）：自愈补建空哈希表，\
                     既有向量行按来历不明处理"
                );
                migrate_v31(&conn).context("self-heal v31 (mem_vec_hash)")?;
            }
            if !table_exists(&conn, "login_codes")? {
                tracing::info!(
                    "login_codes 表缺失（user_version=32 已记账）：自愈补建空表，\
                     存量码不恢复（一次性码失效即失效）"
                );
                migrate_v32(&conn).context("self-heal v32 (login_codes)")?;
            }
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
        // 批 3（restructure）：v_scope_visible 四通道可见性视图（生产谓词
        // 单源，见 [`VIEW_SCOPE_VISIBLE`]）。**不占版本号**（v25 形态内纯
        // 增量结构——视图不携数据，`IF NOT EXISTS` 幂等补建即自愈，旧库
        // 现役态重开即得）；执行点在两段共享尾（新库全序列跑完、四依赖表
        // 齐；现役库 =v25 自愈后）——两路都走本句，单一放置点。
        conn.execute_batch(VIEW_SCOPE_VISIBLE)
            .context("create v_scope_visible view")?;
        let dims = resolve_vec_dims(&conn, dims)?;
        conn.pragma_update(None, "user_version", SQLITE_SCHEMA_VERSION)
            .context("set user_version")?;
        Ok(dims)
    }
}
