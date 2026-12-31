//! PG 迁移全链（单步全量基线 + 自愈）。镜像：`sqlite/migrations.rs`
use super::*;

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
      fired_at TIMESTAMPTZ,
      occurred_at TIMESTAMPTZ,
      pinned BOOLEAN NOT NULL DEFAULT FALSE
    )",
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
      owner TEXT NOT NULL DEFAULT 'default',
      purged_at TIMESTAMPTZ,
      untrusted BOOLEAN NOT NULL DEFAULT FALSE
    )",
    "CREATE TABLE IF NOT EXISTS events (
      id TEXT PRIMARY KEY,
      kind TEXT, actor TEXT,
      payload JSONB,
      at TIMESTAMPTZ NOT NULL
    )",
];

/// v3：dream 离线固化的键值水位表。
const MIGRATE_V3: &[&str] = &["CREATE TABLE IF NOT EXISTS dream_state (
      key   TEXT PRIMARY KEY,
      value TEXT
    )"];

/// v4（pgvector 形态一次到位）：`embedding vector(<dims>)`——维度由
/// connect 固定，插入不符维度 PG 直接拒绝。v32 起同建可空列 `content_hash`
/// （向量内容哈希；新库基线与缺表自愈都经此）。
fn migrate_v4_sql(dims: usize) -> String {
    format!(
        "CREATE TABLE IF NOT EXISTS memory_vectors (
      memory_id TEXT PRIMARY KEY REFERENCES memories(id),
      dim BIGINT NOT NULL,
      embedding vector({dims}) NOT NULL,
      content_hash TEXT
    )"
    )
}

/// v5：KNN 余弦近邻的 HNSW 索引（vector_cosine_ops）——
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

/// v6：scope ACL 权限表——`(scope, "user")` 主键 + 角色 CHECK
/// 约束（与 SQLite MIGRATE_V6 同形；`user` 为 PG 保留字，列名带引号）。
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V6: &str = "CREATE TABLE IF NOT EXISTS scope_acl (
      scope TEXT NOT NULL,
      \"user\" TEXT NOT NULL,
      role TEXT NOT NULL CHECK (role IN ('reader','writer','admin')),
      PRIMARY KEY (scope, \"user\")
    )";

/// v7：服务端生成物缓存表（原 L0 会话摘要的指纹缓存）——L0 已随批 H
/// 退役：表**停写不删**（与 SQLite MIGRATE_V7 同形，建表与迁移账原样
/// 保留让新库与旧库同形；updated_at 两后端同为 RFC3339
/// TEXT，字符串由实现侧生成，不用 timestamptz：行形状跨后端一致）。
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V7: &str = "CREATE TABLE IF NOT EXISTS gen_cache (
      cache_key   TEXT PRIMARY KEY,
      payload     TEXT NOT NULL,
      fingerprint TEXT NOT NULL,
      updated_at  TEXT NOT NULL
    )";

/// v8：用户账号表——token 身份自配置迁库（`[auth]`
/// 段移除）。与 SQLite MIGRATE_V8 同形：`token_hash = sha256(token)` hex
/// 唯一索引（认证等值查表；明文 token 永不落库）；时间列 TEXT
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

/// users 终态建表（2026-12-02 迁移截断）：基线直接建 v16 后形态——token
/// 身份在 user_tokens（MIGRATE_V16_DDL），users 本体**无 token_hash 列**
/// （v16 搬运后的终点）。与 [`MIGRATE_V8`]（v15 历史形态，v16 专段的前置
/// 重放依赖其带 token_hash）分立，防基线建出 v15 形态触发 v16 专段搬运
/// （语义虽收敛但记账混入 16/17 历史行）。
const USERS_TABLE_FINAL: &str = "CREATE TABLE IF NOT EXISTS users (
      username     TEXT PRIMARY KEY,
      is_admin     BOOLEAN NOT NULL,
      display_name TEXT,
      email        TEXT,
      created_at   TEXT NOT NULL,
      disabled_at  TEXT
    )";

/// v9（PG 专属）：pg_search BM25 索引——memories
/// 数据与全文索引同库。分词 **pdb.jieba 缺省配置**（search_mode
/// 开=复合词+子词并留、无 chinese_convert——保字节忠实，与 tantivy 侧
/// jieba-rs 同源词典）；`id::pdb.literal` 为 tiebreaker 保留下推位；
/// 过滤列一次配齐（paradedb 每表仅一个索引）。`IF NOT EXISTS` 幂等；
/// 已在 paradedb v0.27.0 容器实证（brief 逐字采用）。
const MIGRATE_V9: &str = "CREATE INDEX IF NOT EXISTS idx_memories_bm25 ON memories USING bm25 (
      (id::pdb.literal), (title::pdb.jieba), (body::pdb.jieba),
      type, scope, status, created_at
    )";

/// v9 语句集：**仅 pg_search 模式执行 DDL；tantivy 逃生
/// 舱跳过 DDL 但 schema_migrations 照记 9**——模式与版本账解耦（逃生舱
/// 中途切换 pg_search 时由 connect 自愈兜底补建索引，见 [`migrate`]）。
fn migrate_v9_sqls(bm25: Bm25Backend) -> Vec<String> {
    match bm25 {
        Bm25Backend::PgSearch => vec![MIGRATE_V9.to_string()],
        Bm25Backend::Tantivy => Vec::new(),
    }
}

/// v10（与 SQLite `migrate_v10` 语义等价）：transcripts
/// 加 `owner TEXT NOT NULL DEFAULT 'default'`——PG 11+ 的 ADD COLUMN 带
/// DEFAULT 即元数据级回填存量行（裁定：单语句，无需 UPDATE）。2026-12-02
/// 迁移截断起改幂等（`IF NOT EXISTS`）：历史版本链废除后本语句入新库
/// 基线的列归一段（旧形态表收敛），列探针守卫的自愈重放同句共用。
const MIGRATE_V10_COLUMN: &str =
    "ALTER TABLE transcripts ADD COLUMN IF NOT EXISTS owner TEXT NOT NULL DEFAULT 'default'";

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

/// v11（与 SQLite `MIGRATE_V11` 语义等价）：
/// memory↔memory 无向边表——`(src_id, dst_id)` 主键（**canonical 存储
/// 序：字典序小者为 src**，存量行按此序写入，防双向重复）、
/// weight CHECK（`> 0 AND <= 1`，库级兜住 DAO 之外的直写）、
/// `idx_edges_dst` dst 侧索引（存量表停写不删，索引随表保留）。
/// `created_at` TIMESTAMPTZ（两后端语义等价）。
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

/// v12（与 SQLite `MIGRATE_V12` 语义等价）：项目→团队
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

/// v13（与 SQLite `MIGRATE_V13` 语义等价）：handoffs 交接单表——
/// 跨用户会话交接通道的底账（brief DDL 原文）：id 小写 ULID 主键、
/// from/to 两侧身份（machine/agent 可缺省）、四个 JSON 列
/// （note/docs/memory_snapshots/session_refs，缺省 `[]`——PG 侧 TEXT
/// 存，`::jsonb` 转换仅出现在查询内（`handoff_reachable`），与 SQLite
/// json_each 存取同形）、`parent_handoff_id` 自引用（续交链，悬空在
/// DAO 面拒绝，FK 作库级兜底）、status 与三时间戳（created_at 必落，
/// accepted_at/closed_at 终态封存）。收件箱/发件箱/团队池三索引
/// (`(to_user, status)` / `(from_user, status)` / `(to_team, status)`)：
/// 列表方向扫与放行查询的活跃单谓词都吃序。池单形态：`to_user` 可空
/// （定向单恒有值——存量行为零漂移）、`to_team` 尾加池单定向团队列
/// （写入面在 v30 之后接线）。`IF NOT EXISTS` 幂等（迁移链步与自愈
/// 重放共用，见 [`migrate`]）。
const MIGRATE_V13: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS handoffs (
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
    )",
    "CREATE INDEX IF NOT EXISTS idx_handoffs_inbox  ON handoffs(to_user, status)",
    "CREATE INDEX IF NOT EXISTS idx_handoffs_outbox ON handoffs(from_user, status)",
    "CREATE INDEX IF NOT EXISTS idx_handoffs_team   ON handoffs(to_team, status)",
];

/// v14（与 SQLite `MIGRATE_V14` 语义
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

/// v15（与 SQLite `MIGRATE_V15` 语义等价）：成员实体 + 档位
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
      name        TEXT,
      note        TEXT,
      created_at  TEXT NOT NULL,
      modified_at TEXT NOT NULL
    )",
];

/// v16（与 SQLite `migrate_v16` 语义等价）：token 面外移
/// user_tokens 多 token 表——id `BIGSERIAL`（与 SQLite `INTEGER PRIMARY
/// KEY` 行为对齐：自增、吊销定向键）、username 外键、token_hash UNIQUE
/// （sha256 hex，明文永不落库）、label 人读用途面、
/// created_at TEXT RFC3339（行形状跨后端一致，v8 users 先例）。
/// `idx_user_tokens_username` 吃认证 JOIN 与按用户吊销的 username 侧序。
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V16_DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS user_tokens (
      id         BIGSERIAL PRIMARY KEY,
      username   TEXT NOT NULL REFERENCES users(username),
      token_hash TEXT NOT NULL UNIQUE,
      label      TEXT NOT NULL,
      created_at TEXT NOT NULL,
      expires_at TEXT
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
/// 重放）跳过，裸 SELECT 会炸且数据已搬过（令牌行不恢复——表是结构，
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

/// v17（与 SQLite `migrate_v17` 语义等价）：
/// user_tokens 加 `expires_at TEXT`（NULL = 永久——只做按次登录
/// 可选 TTL，不做服务端全局缺省；纯加列，存量行不动、零漂移）。值由
/// 签发面写入（RFC3339 UTC 串，与 created_at 同格式同精度）。PG 有
/// `ADD COLUMN IF NOT EXISTS` 天然幂等（迁移链步与自愈重放同语句）。
const MIGRATE_V17: &str = "ALTER TABLE user_tokens ADD COLUMN IF NOT EXISTS expires_at TEXT";

/// v18（与 SQLite `MIGRATE_V18`
/// 语义等价）：实体别名表——`(scope, alias)` 唯一（同 scope 同归一别名
/// 至多一行，跨 scope 同名是不同行——scope 纪律）；`alias` 存归一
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

/// v19（与 SQLite `MIGRATE_V19` 语义等价）：
/// webhooks 事件外发订阅表。`kinds` JSONB（空数组 = 订阅全部，条目
/// `prefix.*` 通配匹配在 serve 投递面）；`secret` 明文行存（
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

/// v20（与 SQLite `migrate_v20` 语义等价）：
/// transcripts 加 tombstone 列 `purged_at TIMESTAMPTZ`（NULL = 活行；
/// 过期 = content 置空 + 本列落清理时刻，行不物理删——`lt:t:` 指针链
/// 不断）。纯加列零回填、幂等（`IF NOT EXISTS` 不适用列——列步由版本
/// 账守卫；自愈列探针重放见 [`migrate`]）。
const MIGRATE_V20_COLUMN: &str =
    "ALTER TABLE transcripts ADD COLUMN IF NOT EXISTS purged_at TIMESTAMPTZ";

/// v21（与 SQLite `migrate_v21` 语义等价）：
/// memories 加 TTL 列 `expires_at TIMESTAMPTZ`（NULL = 永续；读面动态
/// 隐身——过期行从检索/列表隐身、`include_expired` 可见，数据
/// 不动可逆）+ TTL 部分索引（快审 F5：has_ttl 门 EXISTS 谓词 O(1)——
/// 无 TTL 世界零额外扫描）。幂等（列步由版本账守卫；自愈列探针重放
/// 见 [`migrate`]）。
const MIGRATE_V21: &[&str] = &[
    "ALTER TABLE memories ADD COLUMN IF NOT EXISTS expires_at TIMESTAMPTZ",
    "CREATE INDEX IF NOT EXISTS idx_memories_ttl ON memories (id) \
     WHERE expires_at IS NOT NULL",
];

/// v22（与 SQLite `migrate_v22` 语义等价）：
/// transcripts 加 `untrusted BOOLEAN NOT NULL DEFAULT FALSE`（A6 外部
/// 上下文标记——encode 门 `NOT untrusted` 下推，读面照常；纯加列存量
/// 行不动、零回填）+ conflicts 矛盾裁决表（A3 裁决队列底座——本批
/// **只建表不接线**，落表与裁决面归 T3/T4；kind 两源枚举 + status 三态
/// CHECK 兜库级；时间列 TIMESTAMPTZ 沿 handoffs 同款，与 SQLite TEXT
/// 同号同义）。幂等（`IF NOT EXISTS`；列步由版本账守卫，自愈探针重放
/// 见 [`migrate`]）。
const MIGRATE_V22_COLUMN: &str = "ALTER TABLE transcripts ADD COLUMN IF NOT EXISTS untrusted \
     BOOLEAN NOT NULL DEFAULT FALSE";
const MIGRATE_V22_CONFLICTS: &str = "CREATE TABLE IF NOT EXISTS conflicts (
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
    )";

/// v23（与 SQLite `migrate_v23` 语义等价）：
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

/// v24（PG 专属）：transcripts 段 pg_search
/// BM25 索引——段通道数据与全文索引同库（[`MIGRATE_V9`] memories 同构
/// 落段表）：`(id::pdb.literal)` 为 tiebreaker/`pdb.score(id)` 下推位、
/// `(content::pdb.jieba)` 全文（pdb.jieba 缺省配置，同口径——
/// 与 tantivy 侧 jieba-rs 同源词典）、`owner`/`untrusted`/`session_id`
/// 过滤列一次配齐（paradedb 每表仅一个索引；守卫列 = 段检索 WHERE 的
/// 全部谓词列）。写路径零改动：INSERT/UPDATE/DELETE 后索引
/// 即时可见。`IF NOT EXISTS` 幂等；本任务在
/// paradedb v0.27.0 容器直证（boolean 列入索引 + `NOT LIKE` 守卫拼法
/// 均被接受，docs/-p、untrusted、异主三排除命中集符合）。
const MIGRATE_V24: &str =
    "CREATE INDEX IF NOT EXISTS idx_transcripts_bm25 ON transcripts USING bm25 (
  (id::pdb.literal), (content::pdb.jieba),
  owner, untrusted, session_id
)";

/// v24 语句集：**仅 pg_search 模式执行 DDL；tantivy
/// 逃生舱跳过 DDL 但 schema_migrations 照记 24**——模式与版本账解耦
/// （逃生舱中途切换 pg_search 时由 [`migrate`] 的索引自愈兜底补建，
/// idx_memories_bm25 同款）。
fn migrate_v24_sqls(bm25: Bm25Backend) -> Vec<String> {
    match bm25 {
        Bm25Backend::PgSearch => vec![MIGRATE_V24.to_string()],
        Bm25Backend::Tantivy => Vec::new(),
    }
}

/// v26（与 SQLite `migrate_v25` 语义等价）：
/// memories 加 `trigger_at TIMESTAMPTZ`（RFC3339 到期触发——与 expires_at
/// 镜像：到点浮现 vs 到点消失）+ `fired_at TIMESTAMPTZ`（触发记账，一次性
/// 去重键）+ 部分索引 `idx_memories_due`（沿 v21 idx_memories_ttl 部分索引
/// 门先例——只索引挂账未触发行；到期触发扫描面 O(1) 门）。幂等
/// （`ADD COLUMN IF NOT EXISTS` / `CREATE INDEX IF NOT EXISTS`）、纯加列
/// 零回填、零行触变（零漂移）；列步由版本账守卫，自愈列探针重放见
/// [`migrate`]。**让号**：25 已被 Web UI 用户档案面占用，本步落 26。
const MIGRATE_V26: &[&str] = &[
    "ALTER TABLE memories ADD COLUMN IF NOT EXISTS trigger_at TIMESTAMPTZ",
    "ALTER TABLE memories ADD COLUMN IF NOT EXISTS fired_at TIMESTAMPTZ",
    "CREATE INDEX IF NOT EXISTS idx_memories_due ON memories (trigger_at) \
     WHERE trigger_at IS NOT NULL AND fired_at IS NULL",
];

/// v27（与 SQLite `migrate_v26` 语义等价）：events 审计表补
/// `(kind, at)` 复合索引 `idx_events_kind_at`（spec
/// 2026-12-08-events-retention——分级保留 DELETE 的 kind 等值 + at
/// 范围谓词走索引）。幂等（`IF NOT EXISTS`）、纯加索引零行触变零回填。
/// **让号**：24/25/26 已被段 BM25 索引/用户档案/prospective 占用，
/// 本步落 27。
const MIGRATE_V27: &[&str] =
    &["CREATE INDEX IF NOT EXISTS idx_events_kind_at ON events (kind, at)"];

/// v28（与 SQLite `migrate_v27` 语义等价）：scope_meta 加 `name TEXT`——
/// 团队 / 项目 scope 的显示名（管理面维护，scope 人读标签的单源）。幂等
/// （`ADD COLUMN IF NOT EXISTS`）、纯加列零回填零行触变；自愈列探针重放
/// 见 [`migrate`]。
const MIGRATE_V28: &[&str] = &["ALTER TABLE scope_meta ADD COLUMN IF NOT EXISTS name TEXT"];

/// v29（与 SQLite `migrate_v28` 语义等价）：memories 加 `occurred_at TIMESTAMPTZ`
/// ——业务发生时间（NULL = 缺值，读出面回落 created_at）。幂等（`ADD COLUMN IF
/// NOT EXISTS`）、纯加列零回填；自愈列探针重放见 [`migrate`]。
const MIGRATE_V29: &[&str] =
    &["ALTER TABLE memories ADD COLUMN IF NOT EXISTS occurred_at TIMESTAMPTZ"];

/// v30（与 SQLite `migrate_v29` 语义等价）：handoffs 池单改造——to_user
/// 去 NOT NULL + 尾加 to_team（sqlite v29 表重建的 PG 镜像：PG 支持
/// ALTER，无需重建）。基线内 MIGRATE_V13 本体已同步新形态，本步只
/// 服务旧形态残态收敛（基线列归一段）；全部语句幂等、零回填零行触变。
const MIGRATE_V30: &[&str] = &[
    "ALTER TABLE handoffs ALTER COLUMN to_user DROP NOT NULL",
    "ALTER TABLE handoffs ADD COLUMN IF NOT EXISTS to_team TEXT",
    "CREATE INDEX IF NOT EXISTS idx_handoffs_team ON handoffs(to_team, status)",
];

/// v31（与 SQLite `migrate_v30` 语义等价）：memories 加 `pinned BOOLEAN NOT NULL
/// DEFAULT FALSE`——置顶位。幂等（`ADD COLUMN IF NOT EXISTS`）、纯加列零回填，
/// 存量行取缺省 FALSE；自愈列探针重放见 [`migrate`]。
const MIGRATE_V31: &[&str] =
    &["ALTER TABLE memories ADD COLUMN IF NOT EXISTS pinned BOOLEAN NOT NULL DEFAULT FALSE"];

/// v32（与 SQLite `migrate_v31` 语义等价）：`memory_vectors` 加可空列 `content_hash`
/// ——向量行的内容哈希。幂等（`ADD COLUMN IF NOT EXISTS`）、纯加列零回填，存量行取
/// NULL = 来历不明（回填不动）；自愈列探针重放见 [`migrate`]。
const MIGRATE_V32: &[&str] =
    &["ALTER TABLE memory_vectors ADD COLUMN IF NOT EXISTS content_hash TEXT"];

/// v33（#20 一次性登录码；与 SQLite `migrate_v32` 语义等价）：`login_codes`
/// 表——码只存 sha256（明文不出库）、`used_at` 非空即焚（一次性）、
/// `expires_at` TIMESTAMPTZ（原时刻比较）；哈希等值查走部分索引（未用行
/// 才可兑换）。幂等（`CREATE TABLE IF NOT EXISTS` / `CREATE INDEX IF NOT
/// EXISTS`——自愈探针重放同源）。
const MIGRATE_V33: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS login_codes (
      id TEXT PRIMARY KEY,
      code_hash TEXT NOT NULL UNIQUE,
      username TEXT NOT NULL,
      cookie_value TEXT NOT NULL,
      path_prefix TEXT NOT NULL,
      expires_at TIMESTAMPTZ NOT NULL,
      used_at TIMESTAMPTZ,
      created_at TIMESTAMPTZ NOT NULL
    )",
    "CREATE INDEX IF NOT EXISTS idx_login_codes_open ON login_codes(code_hash) WHERE used_at IS NULL",
];

/// 四通道可见性视图（与 SQLite 版 [`crate::sqlite`] 的
/// `VIEW_SCOPE_VISIBLE` 逐通道语义等价）：`v_scope_visible(owner, scope)`
/// = 「视角用户 owner 可见 scope 行」对的全集——① personal 本人：scope
/// 去 `personal:` 前缀后的**全部冒号截断段**递归枚举为 owner（递推按首个
/// `:` 截尾——与旧模板 `scope = {p} OR (substr… = {p} AND … ':')` 双臂
/// 逐点等价；PG 首冒号定位用 `position`，SQLite 用 `instr`，方言差异不
/// 进查询侧）；② project ACL：scope_acl 行直映；③ team 成员：根等值/
/// `:` 后继子树连接；④ 档位通道：非 personal 前缀且未被 scope_meta
/// private 覆盖——owner 无关 → NULL 哨兵（查询侧 `v.owner = $u OR
/// v.owner IS NULL`）。视图不参数化，owner 单参留在查询侧
/// （[`crate::query_ir::build_memories_where`]）。`CREATE OR REPLACE` 幂等
/// （基线步与自愈段共用同一常量）。防语义漂移的锁 = dual_tests 的
/// `v_scope_visible_view_matches_inline_template`。
const VIEW_SCOPE_VISIBLE: &str = "
CREATE OR REPLACE VIEW v_scope_visible AS
WITH RECURSIVE scope_list(scope) AS (
  SELECT DISTINCT scope FROM memories
), personal_owner(scope, owner) AS (
  SELECT scope, substr(scope, 10)
    FROM scope_list WHERE substr(scope, 1, 9) = 'personal:'
  UNION ALL
  SELECT p.scope, substr(p.owner, 1, position(':' in p.owner) - 1)
    FROM personal_owner p WHERE position(':' in p.owner) > 0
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

/// 迁移步列表：`(版本, 语句集)`，按序逐版套用；每版一个事务
/// （DDL + INSERT INTO schema_migrations 同事务，中途崩溃可安全重跑）。
/// v9 语句集随 BM25 模式分叉（tantivy 逃生舱空集但仍记账）；
/// v10 transcripts owner / v11 memory_edges / v12 project_team /
/// v13 handoffs / v14 实体图谱两表 / v15 team_members + scope_meta
/// ——均与 SQLite 同号同构。v16 user_tokens 与 v17
/// user_tokens.expires_at **不在本表**：v16 带态语句集（数据搬运按
/// users.token_hash 探针裁剪），由 [`migrate_v16_stmts`] 在链后专段
/// 执行；v17 语句幂等但同样走链后专段（探针自愈面统一，[`MIGRATE_V17`]）
/// ——两者同持「每版一事务 + 记账」纪律。v18 entity_aliases
/// ——与 SQLite 同号同构（纯建表无数据步，回链式登记）。
/// 新库基线（未发版迁移截断裁定重写）：历史 27 步
/// 版本链（v2-v26）废除，新库 = **单步全量基线** + 记账直接落
/// [`PG_SCHEMA_VERSION`]；旧版本库（0 < current < PG_SCHEMA_VERSION）由
/// [`migrate`] 的最低版本拒绝门拦截（SQLite 侧同款）。
///
/// 基线的组装纪律：各历史版本语句集本就按「最终形态」维护（MIGRATE_V1
/// 含 v20/v21/v26 的列与索引、MIGRATE_V8 含 v25 档案列），基线按依赖序
/// 收全部**建表/建索引**语句（全部 IF NOT EXISTS 幂等）；**不入基线**：
/// ① 数据搬运步（v2 transcripts 去重、v16 token 搬家——新库无旧数据
/// 可搬）；② 换代中间态（v10 旧索引 DROP——新名直建）；③ 纯加列步
/// （v10 owner / v17 expires_at / v20 purged_at / v22 untrusted /
/// v25 / v26——列已并入对应表的建表全形：transcripts（v1）、user_tokens
/// （v16 DDL）、memories（v1）、users（v8））。被自愈段引用的加列语句
/// 常量保留（服务现役库的 DROP COLUMN 残态运维场景——表是结构）。
fn migration_steps(dims: usize, bm25: Bm25Backend) -> Vec<(i64, Vec<String>)> {
    let collect =
        |stmts: &[&str]| -> Vec<String> { stmts.iter().map(|s| (*s).to_string()).collect() };
    let mut baseline: Vec<String> = Vec::new();
    // —— 表（依赖序：FK 目标先建）——
    baseline.extend(collect(MIGRATE_V1)); // memories/versions/transcripts/events 全形（含 v10/v20/v21/v22/v26 列 + 换代索引）
    baseline.extend(collect(MIGRATE_V3)); // dream_state
    baseline.push(migrate_v4_sql(dims)); // memory_vectors（dims 参数化）
    baseline.push(MIGRATE_V6.to_string()); // scope_acl
    baseline.push(MIGRATE_V7.to_string()); // gen_cache
    baseline.push(USERS_TABLE_FINAL.to_string()); // users 终态（v16 后形态，含 v25 档案列）
    baseline.extend(collect(MIGRATE_V11)); // memory_edges + idx_dst
    baseline.extend(collect(MIGRATE_V12)); // project_team
    // handoffs 表全形（池单形态，v30 批起含 to_team）；idx_handoffs_*
    // 不在此建——旧形态表须先经列归一段（MIGRATE_V30）补列，索引后置
    // 到索引段（本段建索引会撞「column to_team does not exist」）
    baseline.push(MIGRATE_V13[0].to_string());
    baseline.extend(collect(MIGRATE_V14)); // entities + entity_relations + idx
    baseline.extend(collect(MIGRATE_V15)); // team_members + idx + scope_meta
    baseline.extend(collect(MIGRATE_V16_DDL)); // user_tokens 全形（含 v17 expires_at）
    baseline.extend(collect(MIGRATE_V18)); // entity_aliases
    baseline.extend(collect(MIGRATE_V19)); // webhooks
    baseline.push(MIGRATE_V22_CONFLICTS.to_string()); // conflicts（v22 建表部分）
    baseline.extend(migrate_v23_sqls(dims)); // transcript_vectors + hnsw（dims≤2000）
    // —— 模式/维度条件索引 ——
    baseline.extend(migrate_v5_sqls(dims)); // mem_vec HNSW（dims≤2000）
    baseline.extend(migrate_v9_sqls(bm25)); // memories bm25（仅 pg_search）
    baseline.extend(migrate_v24_sqls(bm25)); // transcripts bm25（仅 pg_search）
    // —— 列归一段（旧形态表收敛）——`CREATE TABLE IF NOT EXISTS` 对已在
    // 场的旧形态表整表 skip（列不补），后续索引/查询引用其列即炸；本段
    // 用全幂等 `ADD COLUMN IF NOT EXISTS` 把任何历史中间态收敛到全形
    // （新库空转；自愈类测试构造的 drop 列残态重连即补齐——旧版本链
    // 「任意中间态收敛」性质的基线版）。
    baseline.push(MIGRATE_V10_COLUMN.to_string()); // transcripts.owner
    baseline.push(MIGRATE_V17.to_string()); // user_tokens.expires_at
    baseline.push(MIGRATE_V20_COLUMN.to_string()); // transcripts.purged_at
    baseline.extend(collect(MIGRATE_V21)); // memories.expires_at + idx_ttl
    baseline.push(MIGRATE_V22_COLUMN.to_string()); // transcripts.untrusted
    baseline.push("ALTER TABLE users ADD COLUMN IF NOT EXISTS display_name TEXT".to_string());
    baseline.push("ALTER TABLE users ADD COLUMN IF NOT EXISTS email TEXT".to_string());
    baseline.extend(collect(MIGRATE_V26)); // memories.trigger_at/fired_at + idx_due
    baseline.extend(collect(MIGRATE_V27)); // events idx_events_kind_at
    baseline.extend(collect(MIGRATE_V28)); // scope_meta.name
    baseline.extend(collect(MIGRATE_V29)); // memories.occurred_at
    baseline.extend(collect(MIGRATE_V30)); // handoffs to_user 可空 + to_team 池位列 + idx_team
    baseline.extend(collect(MIGRATE_V31)); // memories.pinned
    baseline.extend(collect(MIGRATE_V32)); // memory_vectors.content_hash
    baseline.extend(collect(MIGRATE_V33)); // login_codes（#20 一次性登录码）
    // —— 索引段（列归一之后——索引引用的列此时必在：旧形态表先补列
    // 再建索引；v1 内不置任何索引，全部索引集中于此，旧版本链的
    // MIGRATE_V10_INDEXES 换代终态两条 + v1 原两条 memories 部分索引）。
    baseline.push(
        "CREATE UNIQUE INDEX IF NOT EXISTS idx_transcripts_owner_machine_session \
      ON transcripts(owner, machine, session_id)"
            .to_string(),
    );
    baseline.push(
        "CREATE INDEX IF NOT EXISTS idx_transcripts_owner_at \
      ON transcripts(owner, at DESC)"
            .to_string(),
    );
    baseline.push(
        "CREATE INDEX IF NOT EXISTS idx_memories_ttl ON memories (id) \
     WHERE expires_at IS NOT NULL"
            .to_string(),
    );
    baseline.push(
        "CREATE INDEX IF NOT EXISTS idx_memories_due ON memories (trigger_at) \
     WHERE trigger_at IS NOT NULL AND fired_at IS NULL"
            .to_string(),
    );
    // handoffs 三索引（表段的 MIGRATE_V13[0] 只建表——此时 to_team 必已
    // 由列归一段补齐，含 idx_handoffs_team 池单支谓词索引）
    baseline.extend(collect(&MIGRATE_V13[1..]));
    // —— 视图段（依赖表全在场后）——批 3：四通道可见性视图（生产谓词
    // 单源，[`VIEW_SCOPE_VISIBLE`]；自愈段同常量，`CREATE OR REPLACE`
    // 幂等重放零漂移）
    baseline.push(VIEW_SCOPE_VISIBLE.to_string());
    vec![(PG_SCHEMA_VERSION, baseline)]
}

/// 逐版推进 schema_migrations：每版单事务（DDL + 版本记账），已应用跳过。
/// v9 语句集随 BM25 模式分叉（tantivy 逃生舱空集但仍记账）。
pub(super) async fn migrate(pool: &PgPool, dims: usize, bm25: Bm25Backend) -> anyhow::Result<()> {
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
    if current > PG_SCHEMA_VERSION {
        anyhow::bail!(
            "库由更新版本的 LingTai 创建（schema_migrations 最大版本={current}），\
             当前程序仅支持 schema v{PG_SCHEMA_VERSION}，拒绝降级连接；\
             请升级程序后再连接该库"
        );
    }
    // 最低版本拒绝门（2026-12-02 用户裁定「未发版迁移截断」）：历史版本
    // 链（v2-v26）已废除为单步全量基线，0 < current < PG_SCHEMA_VERSION 的
    // 旧库不再支持升级——与上方前向守卫对称，两方向都明确报错、绝不
    // 静默回写版本账（项目未发过版本，无外部存量库兼容义务）
    if current > 0 && current < PG_SCHEMA_VERSION {
        anyhow::bail!(
            "库 schema 版本过旧（schema_migrations 最大版本={current}，\
             本程序支持 v{PG_SCHEMA_VERSION}）：历史迁移链已于未发版期废除\
             （2026-12-02），不再支持旧库升级；请重建库，或换用保留旧链的\
             历史版本程序迁移后再升级"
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
    // v16——token 面外移 user_tokens 多 token 表（带态
    // 语句集，故在链后专段执行；每版一事务 + 记账纪律与上方链同）。
    // 触发面三合一：① 正向链步（current < 16：真 ≤v15 库全量搬运去列，
    // 旧 token 迁移无感）；② 自愈——表缺失（DROP 后重启，令牌行不恢复
    // ——凭证数据自证不能，重发即恢复——表是结构，凭证是数据）；③ 自愈——users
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
        // 2026-12-02 迁移截断：去掉「正向链步」触发（current < 16——历史
        // 版本链已废，且 current 是基线循环前的快照，新库基线套用后恒 0
        // 会误触发），只留结构探针（token 面残态自愈——表缺失 / users
        // v15 形态〔token_hash 在场〕）。
        if tokens_missing.is_none() || users_present.is_none() || users_v15_shape.is_some() {
            if current >= 16 {
                tracing::info!(
                    "user_tokens 表缺失或 users 带 token_hash 列（schema_migrations \
                     已记 v16）：自愈重放 v16 收敛形态，既有令牌不恢复、重发即恢复"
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
            // 2026-12-02 迁移截断：自愈不再记账（版本账只反映基线单行
            // PG_SCHEMA_VERSION；自愈是纯结构修复的运维面，与迁移历史解耦）
            tx.commit().await.context("commit migration v16")?;
        }
    }
    // v17——user_tokens.expires_at TTL 列（NULL =
    // 永久）。沿 v16 的「链后专段」形态：语句本身幂等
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
        // 2026-12-02 迁移截断：同 v16 段——去掉 current < 17 正向链步触发
        //（快照值在新库基线套用后恒 0 会误触发），只留列探针自愈。
        if expires_missing.is_none() {
            if current >= 17 {
                tracing::info!(
                    "user_tokens.expires_at 列缺失（schema_migrations 已记 v17）：\
                     自愈补列，行数据不动"
                );
            }
            let mut tx = pool.begin().await.context("begin tx for migration v17")?;
            sqlx::query(MIGRATE_V17)
                .execute(&mut *tx)
                .await
                .context("apply migration v17 (user_tokens.expires_at)")?;
            // 2026-12-02 迁移截断：自愈不再记账（同 v16 段——版本账只反映
            // 基线，自愈是纯结构修复）
            tx.commit().await.context("commit migration v17")?;
        }
    }
    // 向量表自愈：`schema_migrations` 已记 v4/v5 但
    // `memory_vectors` 缺失（README「换模型重建向量表」路径 DROP 表后重启）
    // → info 日志 + 按当前 dims 补建空表与 HNSW 索引（原样重放 v4/v5 的
    // 幂等 DDL），随后的 `lingtai embed` 回填直接走通。只补表缺失：vector
    // 扩展缺失仍在上文 connect 预检处明确报错（口径不变）。
    // 补建 v4/v5 语句收进**单事务**——若 CREATE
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
                 自愈补建空向量表，lingtai embed 可全量回填"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal recreate memory_vectors")?;
            // 2026-12-02 迁移截断：migration_steps 已并为单步基线（无 v4/v5
            // 表项可过滤），此处直接调语句函数（原 v4/v5 步骤的 DDL）
            let mut v45 = vec![migrate_v4_sql(dims)];
            v45.extend(migrate_v5_sqls(dims));
            for stmt in &v45 {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal recreate memory_vectors (v4/v5 DDL)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal recreate memory_vectors")?;
        }
    }
    // scope_acl 自愈：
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
                 既有授权行不恢复、按需重配"
            );
            sqlx::query(MIGRATE_V6)
                .execute(pool)
                .await
                .context("self-heal recreate scope_acl")?;
        }
    }
    // gen_cache（v7）自愈已随 L0 退役移除（批 H）：表停写不删，缺表不再
    // 补建——purge 级联对该表按「表在场才清」的存量形态运行（新库基线
    // 仍建空表）。
    // users 自愈：`schema_migrations` 已记 v8 但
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
                 既有账号不恢复、经 bootstrap 超管按需重建"
            );
            sqlx::query(MIGRATE_V8)
                .execute(pool)
                .await
                .context("self-heal recreate users")?;
        }
    }
    // transcripts.owner 自愈：`schema_migrations` 已记
    // v10 但 owner 列或 v10 索引缺失（DROP COLUMN / DROP INDEX 后重启）→
    // info 日志 + 重放 v10。触发面含索引单缺失（列在场、索引被 DBA DROP
    // ——owner 范围唯一索引是 upsert 键扩展的库级不变量硬依赖，静默缺失
    // 不可接受）。重放收进**单事务**（同款守卫：若 ALTER 提交后、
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
                 单事务自愈重放 v10 补齐"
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
    // memory_edges 自愈（表缺即补）：
    // `schema_migrations` 已记 v11 但 `memory_edges` 缺失（DROP 后重启）
    // → info 日志 + **单事务**重放 v11（表 + 索引同事务提交——
    // 分条 autocommit 中断会让下次 connect 的表探针见在场即跳过、
    // 索引永不补建）。边数据不恢复（表是结构，记忆边图谱已退役、
    // 不再有新写入）。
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
                 空边表，既有边不恢复（记忆边图谱已退役，不再有新写入）"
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
    // project_team 自愈：`schema_migrations` 已记 v12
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
                 既有映射不恢复、按需重配"
            );
            sqlx::query(MIGRATE_V12[0])
                .execute(pool)
                .await
                .context("self-heal recreate project_team")?;
        }
    }
    // handoffs 自愈：`schema_migrations` 已记 v13
    // 但 `handoffs` 缺失（DROP 后重启——交接单表被误删或手工清理）→
    // info 日志 + **单事务**重放 v13（表 + 两索引同事务提交——
    // 同款事务守卫（sqlite 侧同房式）：分条 autocommit 中断会让下次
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
                 空交接单表，既有交接单不恢复、按需重发"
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
    // 实体图谱两表自愈：`schema_migrations` 已记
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
                 单事务自愈补建空表，既有实体/关系不恢复、entity pass 重扫可重建"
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
    // team_members + scope_meta 自愈（v14 实体图谱同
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
                 单事务自愈补建空表，成员行丢失重授、档位行回缺省 internal"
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
    // entity_aliases 自愈（v14 实体图谱同房式）：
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
                 单事务自愈补建空别名表，既有别名不恢复、消歧步重扫可重建"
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
    // webhooks 自愈（v18 同房式）：`schema_migrations`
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
                 单事务自愈补建空订阅表，既有订阅不恢复、重新创建即恢复"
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
        // v20 自愈：已记账但 purged_at 列缺失（DBA DROP COLUMN 残态）
        // → 单语句幂等补列（IF NOT EXISTS 空转无害，行数据不动——与 v17
        // TTL 列同族：纯结构自愈）。pg_attribute 探针只驱动日志，重放
        // 语句本身幂等。
        let has_purged: bool = sqlx::query_scalar(
            // to_regclass NULL 安全（v15/v18/v19 探针同式）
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
                 自愈补列，行数据不动"
            );
            sqlx::query(MIGRATE_V20_COLUMN)
                .execute(pool)
                .await
                .context("self-heal add transcripts.purged_at (v20)")?;
        }
        // v21 自愈：已记账但 expires_at 列缺失（DBA DROP COLUMN 残态）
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
                 自愈补列，行数据不动"
            );
            for stmt in MIGRATE_V21 {
                sqlx::query(stmt)
                    .execute(pool)
                    .await
                    .context("self-heal memories TTL column/index (v21)")?;
            }
        }
        // v22 自愈：已记账但 transcripts.untrusted 列缺失（DBA DROP
        // COLUMN 残态）或 conflicts 表缺失（DROP TABLE 残态）→ 单事务重放
        // v22（列步与建表同批提交——分句 autocommit 中断会让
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
                 单事务自愈重放 v22 补齐，行数据不动"
            );
            let mut tx = pool
                .begin()
                .await
                .context("begin tx for self-heal v22 (transcripts.untrusted + conflicts)")?;
            for stmt in [MIGRATE_V22_COLUMN, MIGRATE_V22_CONFLICTS] {
                sqlx::query(stmt)
                    .execute(&mut *tx)
                    .await
                    .context("self-heal v22 (transcripts.untrusted + conflicts)")?;
            }
            tx.commit()
                .await
                .context("commit self-heal v22 (transcripts.untrusted + conflicts)")?;
        }
        // v28 自愈：scope_meta.name 列缺失（DBA DROP COLUMN 残态）→ 重放
        // MIGRATE_V28 补列（语句本身幂等，探针只驱动日志）；显示名不恢复
        // （界面回落代码段，管理面可重填）。纯结构自愈，行数据不动。
        if current >= 28 {
            let has_name: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM pg_attribute
                   WHERE attrelid = to_regclass('scope_meta') AND attname = 'name')",
            )
            .fetch_one(pool)
            .await
            .context("check scope_meta.name presence")?;
            if !has_name {
                tracing::info!(
                    "scope_meta.name 列缺失（schema_migrations 已记 v28）：\
                     自愈补列，行数据不动"
                );
                for stmt in MIGRATE_V28 {
                    sqlx::query(stmt)
                        .execute(pool)
                        .await
                        .context("self-heal scope_meta.name (v28)")?;
                }
            }
        }
        // v29 自愈：已记账但 memories.occurred_at 缺列（DBA DROP COLUMN 残态）
        // → 重放 MIGRATE_V29 补列（语句幂等，探针只驱动日志）；补列恒 NULL
        // = 发生时间回落创建时间。纯结构自愈，行数据不动。
        if current >= 29 {
            let has_occurred: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM pg_attribute
                   WHERE attrelid = to_regclass('memories') AND attname = 'occurred_at')",
            )
            .fetch_one(pool)
            .await
            .context("check memories.occurred_at presence")?;
            if !has_occurred {
                tracing::info!(
                    "memories.occurred_at 列缺失（schema_migrations 已记 v29）：\
                     自愈补列，行数据不动"
                );
                for stmt in MIGRATE_V29 {
                    sqlx::query(stmt)
                        .execute(pool)
                        .await
                        .context("self-heal memories.occurred_at (v29)")?;
                }
            }
        }
        // v30 自愈：已记账但 handoffs.to_team 缺列（DBA DROP COLUMN 残态）
        // → 单事务重放 MIGRATE_V30 补列补索引（v22 同房式：列步与索引
        // 同批提交——分句 autocommit 中断会让下次 connect 的探针见列在场
        // 即跳过、索引永不补建；语句本身幂等，探针只驱动日志）。纯结构
        // 自愈，行数据不动（补列恒 NULL）。
        if current >= 30 {
            let has_to_team: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM pg_attribute
                   WHERE attrelid = to_regclass('handoffs') AND attname = 'to_team')",
            )
            .fetch_one(pool)
            .await
            .context("check handoffs.to_team presence")?;
            if !has_to_team {
                tracing::info!(
                    "handoffs.to_team 列缺失（schema_migrations 已记 v30）：\
                     单事务自愈重放 v30 补齐，行数据不动"
                );
                let mut tx = pool
                    .begin()
                    .await
                    .context("begin tx for self-heal v30 (handoffs pool)")?;
                for stmt in MIGRATE_V30 {
                    sqlx::query(stmt)
                        .execute(&mut *tx)
                        .await
                        .context("self-heal handoffs pool (v30)")?;
                }
                tx.commit()
                    .await
                    .context("commit self-heal handoffs pool (v30)")?;
            }
        }
        // v31 自愈：已记账但 memories.pinned 缺列（DBA DROP COLUMN 残态）
        // → 重放 MIGRATE_V31 补列（语句幂等，探针只驱动日志）；补列取缺省
        // FALSE。纯结构自愈，行数据不动。
        if current >= 31 {
            let has_pinned: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM pg_attribute
                   WHERE attrelid = to_regclass('memories') AND attname = 'pinned')",
            )
            .fetch_one(pool)
            .await
            .context("check memories.pinned presence")?;
            if !has_pinned {
                tracing::info!(
                    "memories.pinned 列缺失（schema_migrations 已记 v31）：\
                     自愈补列，行数据不动"
                );
                for stmt in MIGRATE_V31 {
                    sqlx::query(stmt)
                        .execute(pool)
                        .await
                        .context("self-heal memories.pinned (v31)")?;
                }
            }
        }
        // v32 自愈：已记账但 memory_vectors.content_hash 缺列（DBA DROP COLUMN
        // 残态）→ 重放 MIGRATE_V32 补列（语句幂等，探针只驱动日志）；补列全
        // NULL = 存量向量行来历不明（回填不动）。纯结构自愈，行数据不动。
        if current >= 32 {
            let has_hash: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM pg_attribute
                   WHERE attrelid = to_regclass('memory_vectors') AND attname = 'content_hash')",
            )
            .fetch_one(pool)
            .await
            .context("check memory_vectors.content_hash presence")?;
            if !has_hash {
                tracing::info!(
                    "memory_vectors.content_hash 列缺失（schema_migrations 已记 v32）：\
                     自愈补列，行数据不动"
                );
                for stmt in MIGRATE_V32 {
                    sqlx::query(stmt)
                        .execute(pool)
                        .await
                        .context("self-heal memory_vectors.content_hash (v32)")?;
                }
            }
        }
        // v33 自愈：已记账但 login_codes 缺表（DBA DROP TABLE 残态）→ 重放
        // MIGRATE_V33 补建空表；存量一次性码不恢复（码失效即失效——一次性
        // 凭证没有「恢复」语义）。纯结构自愈。
        if current >= 33 {
            let has_codes: bool = sqlx::query_scalar(
                "SELECT EXISTS (
                   SELECT 1 FROM pg_attribute
                   WHERE attrelid = to_regclass('login_codes') AND attname = 'code_hash')",
            )
            .fetch_one(pool)
            .await
            .context("check login_codes presence")?;
            if !has_codes {
                tracing::info!(
                    "login_codes 表缺失（schema_migrations 已记 v33）：自愈补建空表，\
                     存量码不恢复（一次性码失效即失效）"
                );
                for stmt in MIGRATE_V33 {
                    sqlx::query(stmt)
                        .execute(pool)
                        .await
                        .context("self-heal login_codes (v33)")?;
                }
            }
        }
        // v26 自愈：已记账但 trigger_at/fired_at 任一列缺失（DBA DROP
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
                 自愈补列补 idx_memories_due，行数据不动"
            );
            for stmt in MIGRATE_V26 {
                sqlx::query(stmt)
                    .execute(pool)
                    .await
                    .context("self-heal memories prospective columns/index (v26)")?;
            }
        }
    }
    // 段向量自愈（v18/v19 同房式）：`schema_migrations` 已记
    // v23 但 `transcript_vectors` 缺失（DROP 后重启）→ info + 单事务重放
    // v23（表 + 索引同批提交——分句 autocommit 中断会让下次 connect 的
    // 表探针见在场即跳过、索引永搁，同 v11 事务守卫）。段向量不恢复（可重建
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
                 重扫回填"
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
    // v_scope_visible 可见性视图自愈（
    // 视图形态）：视图缺失（DROP VIEW 后重连）→ `CREATE OR REPLACE VIEW`
    // 补建（视图不携数据，重建零损失——比空表自愈更轻）。依赖四表以
    // `current >= 15` 门（team_members/scope_meta = 最年轻依赖，v15）。
    // 现役库（基线已记账）与新库（基线套用即含）都由本段兜底 DROP 残态。
    if current >= 15 {
        let present: Option<String> = sqlx::query("SELECT to_regclass('v_scope_visible')::text")
            .fetch_one(pool)
            .await
            .context("check v_scope_visible presence")?
            .try_get(0)
            .context("check v_scope_visible presence")?;
        if present.is_none() {
            tracing::info!(
                "v_scope_visible 视图缺失（schema_migrations 已记基线）：\
                 自愈补建可见性视图（批 3 视图化）"
            );
            sqlx::query(VIEW_SCOPE_VISIBLE)
                .execute(pool)
                .await
                .context("self-heal recreate v_scope_visible")?;
        }
    }
    // （user_tokens 的表缺失 / users v15 形态自愈在链后 v16 专段
    // 统一收口——见上方 migrate_v16_stmts 注释，不在此重复。）
    // 自愈教义扩展：pg_search 模式 connect 时校验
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
                 索引"
            );
            sqlx::query(MIGRATE_V9)
                .execute(pool)
                .await
                .context("self-heal recreate idx_memories_bm25")?;
        }
        // 段索引自愈（idx_memories_bm25 同款三路径覆盖——逃生舱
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
                 pg_search 段索引"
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
/// 无法证明达标，fail-closed——代际门的判定源）。
pub(crate) fn extversion_at_least(ver: &str, want_ma: u32, want_mi: u32) -> bool {
    let mut parts = ver.split('.');
    match (
        parts.next().and_then(|p| p.parse::<u32>().ok()),
        parts.next().and_then(|p| p.parse::<u32>().ok()),
    ) {
        (Some(ma), Some(mi)) => (ma, mi) >= (want_ma, want_mi),
        _ => false,
    }
}
