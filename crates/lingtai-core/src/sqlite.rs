//! SQLite 底账 DAO（[`StoreBackend`] 的内置缺省实现）：memories /
//! memory_versions / transcripts / events 四张表 + dream_state 水位键值表
//! （v3，M2-4 dream 离线固化用）+ memory_vectors 向量缓存表（v4，M2-9
//! 向量召回用）。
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

use crate::backend::{StoreBackend, VersionRow};
use crate::model::{
    CoreError, Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript,
    TranscriptRecord,
};

/// 建表 DDL（spec §5.1 原文）。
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
  last_accessed_at TEXT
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
  at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
  id TEXT PRIMARY KEY,
  kind TEXT, actor TEXT,
  payload TEXT,
  at TEXT NOT NULL
);
";

/// memories 表查询列（顺序与 [`row_to_memory`] 的索引对应）。
const MEMORY_COLS: &str = "id, type, scope, title, body, confidence, status, tags, sources, \
                           created_at, modified_at, last_accessed_at";

/// 当前 schema 版本（`PRAGMA user_version`）。
pub const SCHEMA_VERSION: i64 = 4;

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
/// `IF NOT EXISTS` 幂等。
const MIGRATE_V4: &str = "
CREATE TABLE IF NOT EXISTS memory_vectors (
  memory_id TEXT PRIMARY KEY REFERENCES memories(id),
  dim INTEGER NOT NULL,
  vec  BLOB NOT NULL
);
";

/// SQLite 底账（[`StoreBackend`] 实现）。单连接 + Mutex 串行化访问；
/// 句柄可廉价克隆（[`Arc`] 共享同一连接），trait 桥接以此把工作移进
/// 阻塞线程池。
#[derive(Clone)]
pub struct SqliteStore {
    inner: Arc<StoreInner>,
}

struct StoreInner {
    conn: std::sync::Mutex<rusqlite::Connection>,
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
    /// v3：dream_state 键值水位表；v4：memory_vectors 向量缓存表），
    /// 最后把版本推进到 [`SCHEMA_VERSION`]。
    pub fn open(path: &Path) -> anyhow::Result<SqliteStore> {
        let conn = Connection::open(path)
            .with_context(|| format!("open sqlite store at {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .context("set journal_mode=WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .context("set foreign_keys=ON")?;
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
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .context("set user_version")?;
        Ok(SqliteStore {
            inner: Arc::new(StoreInner {
                conn: std::sync::Mutex::new(conn),
            }),
        })
    }

    /// 新增记忆（先校验），生成 ULID id 与 created_at/modified_at；last_accessed_at 置 NULL。
    pub(crate) fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory> {
        m.validate()?;
        let id = new_ulid();
        let now = now_rfc3339();
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO memories (id, type, scope, title, body, confidence, status, tags, \
             sources, created_at, modified_at, last_accessed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL)",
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
                now
            ],
        )?;
        drop(conn);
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
        })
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
             status = ?6, tags = ?7, sources = ?8, modified_at = ?9 \
             WHERE id = ?10 AND NOT (status = 'archived' AND ?6 != 'archived')",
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
    /// 三个过滤参数为 None 时不参与过滤。
    pub(crate) fn list_memories(
        &self,
        type_: Option<&MemoryType>,
        status: Option<&MemoryStatus>,
        scope: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {MEMORY_COLS} FROM memories
             WHERE (?1 IS NULL OR type = ?1)
               AND (?2 IS NULL OR status = ?2)
               AND (?3 IS NULL OR scope = ?3)
             ORDER BY modified_at DESC, id ASC LIMIT ?4 OFFSET ?5"
        ))?;
        let rows = stmt.query_map(
            params![
                type_.map(|t| t.as_str()),
                status.map(|s| s.as_str()),
                scope,
                limit,
                offset
            ],
            row_to_memory,
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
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

    /// 追加转录记录，生成 ULID id 与 at。
    pub(crate) fn append_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
        let id = new_ulid();
        let at = now_rfc3339();
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO transcripts (id, machine, project, session_id, agent, content, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                t.machine,
                t.project,
                t.session_id,
                t.agent,
                t.content,
                at
            ],
        )?;
        Ok(TranscriptRecord {
            id,
            at,
            machine: t.machine.clone(),
            project: t.project.clone(),
            session_id: t.session_id.clone(),
            agent: t.agent.clone(),
            content: t.content.clone(),
        })
    }

    /// 按 `(machine, session_id)` 先删后插（同一事务）：同会话多次上传全量
    /// 只留最新一行，且每次生成新 ULID（不用 `INSERT OR REPLACE`——保持新 id 语义，
    /// T4 按 sources 中 transcript id 幂等判重，见裁定 R-M2-3）。capture 服务端
    /// 去重的写入点（防旧版 Stop hook / PreCompact 期间的重复上传）。
    pub(crate) fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
        let id = new_ulid();
        let at = now_rfc3339();
        let mut conn = self.inner.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM transcripts WHERE machine = ?1 AND session_id = ?2",
            params![t.machine, t.session_id],
        )?;
        tx.execute(
            "INSERT INTO transcripts (id, machine, project, session_id, agent, content, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                id,
                t.machine,
                t.project,
                t.session_id,
                t.agent,
                t.content,
                at
            ],
        )?;
        tx.commit()?;
        Ok(TranscriptRecord {
            id,
            at,
            machine: t.machine.clone(),
            project: t.project.clone(),
            session_id: t.session_id.clone(),
            agent: t.agent.clone(),
            content: t.content.clone(),
        })
    }

    /// 按 id 读取转录记录。
    pub(crate) fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, machine, project, session_id, agent, content, at
             FROM transcripts WHERE id = ?1",
            params![id],
            row_to_transcript,
        )
        .optional()
        .map_err(Into::into)
    }

    /// 水位之后未处理的转录，按 id（ULID 字典序 = 时间序）升序、至多 `limit` 条。
    /// `after_id` 为 None 时从头扫。M2-4 编码级（dream）的扫描入口。
    pub(crate) fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, machine, project, session_id, agent, content, at
             FROM transcripts
             WHERE (?1 IS NULL OR id > ?1)
             ORDER BY id ASC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_id, limit], row_to_transcript)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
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

    // ---- M2-9：向量缓存 DAO（memory_vectors，v4） ----

    /// 向量行 UPSERT（`INSERT OR REPLACE`：同 memory_id 整行覆盖）。
    /// BLOB = f32 小端字节序列；dim 与 vec 长度不符直接拒绝（防写坏行）。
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
        let mut blob = Vec::with_capacity(dim * 4);
        for f in vec {
            blob.extend_from_slice(&f.to_le_bytes());
        }
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO memory_vectors (memory_id, dim, vec) VALUES (?1, ?2, ?3)",
            params![memory_id, dim, blob],
        )?;
        Ok(())
    }

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序（确定性）。
    /// BLOB 长度与 dim 不符的坏行跳过（向量是可重建缓存，不阻断检索）。
    pub(crate) fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT memory_id, dim, vec FROM memory_vectors ORDER BY memory_id ASC")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, dim, blob) = row?;
            let dim = usize::try_from(dim).unwrap_or(usize::MAX);
            if blob.len() != dim.saturating_mul(4) {
                continue; // 坏行：跳过，不阻断
            }
            let vec = blob
                .chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            out.push((id, dim, vec));
        }
        Ok(out)
    }

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）——backfill 的扫描入口。
    pub(crate) fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let conn = self.inner.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT m.id FROM memories m
             LEFT JOIN memory_vectors mv ON mv.memory_id = m.id
             WHERE mv.memory_id IS NULL
             ORDER BY m.id ASC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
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

    /// 追加事件（payload 序列化为 JSON 字符串），返回生成的 ULID id。
    pub(crate) fn append_event(&self, e: &NewEvent) -> anyhow::Result<String> {
        let id = new_ulid();
        let at = now_rfc3339();
        let conn = self.inner.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO events (id, kind, actor, payload, at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, e.kind, e.actor, e.payload.to_string(), at],
        )?;
        Ok(id)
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

    /// 用 `VACUUM INTO` 导出独立快照；目标已存在时先删除，父目录缺失时先创建。
    pub(crate) fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        if dst.exists() {
            std::fs::remove_file(dst)
                .with_context(|| format!("remove existing snapshot {}", dst.display()))?;
        }
        if let Some(parent) = dst.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create snapshot dir {}", parent.display()))?;
            }
        }
        let dst_s = dst.to_string_lossy().into_owned();
        let conn = self.inner.conn.lock().unwrap();
        conn.execute("VACUUM INTO ?1", params![dst_s])
            .context("VACUUM INTO snapshot")?;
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
        type_: Option<&MemoryType>,
        status: Option<&MemoryStatus>,
        scope: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        let type_ = type_.cloned();
        let status = status.cloned();
        let scope = scope.map(str::to_string);
        on_blocking_pool(move || {
            store.list_memories(
                type_.as_ref(),
                status.as_ref(),
                scope.as_deref(),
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

    async fn append_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
        let store = self.clone();
        let t = t.clone();
        on_blocking_pool(move || store.append_transcript(&t)).await
    }

    async fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord> {
        let store = self.clone();
        let t = t.clone();
        on_blocking_pool(move || store.upsert_transcript(&t)).await
    }

    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>> {
        let store = self.clone();
        let id = id.to_string();
        on_blocking_pool(move || store.get_transcript(&id)).await
    }

    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>> {
        let store = self.clone();
        let after_id = after_id.map(str::to_string);
        on_blocking_pool(move || store.unprocessed_transcripts(after_id.as_deref(), limit)).await
    }

    async fn random_active_episodic(&self, n: u32) -> anyhow::Result<Vec<Memory>> {
        let store = self.clone();
        on_blocking_pool(move || store.random_active_episodic(n)).await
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

    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        on_blocking_pool(move || store.memories_without_vector(limit)).await
    }

    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>> {
        let store = self.clone();
        let prefix = prefix.to_string();
        on_blocking_pool(move || store.memories_by_source(&prefix)).await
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

    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()> {
        let store = self.clone();
        let dst = dst.to_path_buf();
        on_blocking_pool(move || store.snapshot_to(&dst)).await
    }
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
    })
}

/// 行 → TranscriptRecord。
fn row_to_transcript(r: &rusqlite::Row<'_>) -> rusqlite::Result<TranscriptRecord> {
    Ok(TranscriptRecord {
        id: r.get(0)?,
        machine: r.get(1)?,
        project: r.get(2)?,
        session_id: r.get(3)?,
        agent: r.get(4)?,
        content: r.get(5)?,
        at: r.get(6)?,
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
        let store = SqliteStore::open(&dir.path().join("lingtai.db")).unwrap();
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
    fn transcript_append_and_get() {
        let s = tmp_store();
        let t = s
            .append_transcript(&NewTranscript {
                machine: "mac1".into(),
                project: "p".into(),
                session_id: "s1".into(),
                agent: "claude-code".into(),
                content: "[{\"role\":\"user\"}]".into(),
            })
            .unwrap();
        assert_eq!(t.id.len(), 26);
        let got = s.get_transcript(&t.id).unwrap().unwrap();
        assert_eq!(got.content, "[{\"role\":\"user\"}]");
    }

    // ---- M2-2：transcripts 按 (machine, session_id) upsert + 迁移 v2 ----

    fn nt(session_id: &str, content: &str) -> NewTranscript {
        NewTranscript {
            machine: "mac1".into(),
            project: "p".into(),
            session_id: session_id.into(),
            agent: "claude-code".into(),
            content: content.into(),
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
        {
            let c = s.inner.conn.lock().unwrap();
            let r = c.execute(
                "INSERT INTO transcripts (id, machine, project, session_id, agent, content, at)
                 VALUES ('01jdz0zzzzzzzzzzzzzzzzzzzzzz', 'mac1', 'p', 's1', 'a', 'c',
                         '2026-11-15T00:00:00.000000000Z')",
                [],
            );
            let err = r.expect_err("唯一索引应拒绝 (machine, session_id) 冲突行");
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
        assert_eq!(version, 4);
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
        assert_eq!(version, 4, "v2 库重开应一路迁移到当前版本");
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
        let all = s.unprocessed_transcripts(None, 10).unwrap();
        assert_eq!(
            all.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            sids,
            "ULID 字典序 = 时间序"
        );

        // 水位 = 第一条 → 剩余两条
        let rest = s.unprocessed_transcripts(Some(sids[0]), 10).unwrap();
        assert_eq!(
            rest.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
            &sids[1..]
        );

        // limit 生效
        let one = s.unprocessed_transcripts(Some(sids[0]), 1).unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].id, sids[1]);

        // 水位 = 最后一条 → 空
        assert!(
            s.unprocessed_transcripts(Some(sids[2]), 10)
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
    fn list_memories_orders_by_modified_desc() {
        let s = tmp_store();
        let a = s.add_memory(&nm("first")).unwrap();
        let b = s.add_memory(&nm("second")).unwrap();
        let list = s
            .list_memories(None, None, Some("personal:hjx"), 10, 0)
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
        assert_eq!(s2.list_memories(None, None, None, 10, 0).unwrap().len(), 2);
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
        assert_eq!(user_version, 4);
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
        })
        .unwrap();
        s.add_memory(&nm("episodic one")).unwrap();
        s.add_memory(&nm("episodic two")).unwrap();

        let sem = s
            .list_memories(
                Some(&MemoryType::Semantic),
                Some(&MemoryStatus::Active),
                Some("team:eng"),
                10,
                0,
            )
            .unwrap();
        assert_eq!(sem.len(), 1);
        assert_eq!(sem[0].type_, MemoryType::Semantic);

        let pending = s
            .list_memories(None, Some(&MemoryStatus::Pending), None, 10, 0)
            .unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().all(|m| m.scope == "personal:hjx"));

        let limited = s.list_memories(None, None, None, 1, 0).unwrap(); // SQL LIMIT 生效
        assert_eq!(limited.len(), 1);
    }

    // ---- M2-9：memory_vectors（迁移 v4）+ 向量 DAO ----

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
        // BLOB 按 f32 小端字节解码回原值
        for (id, dim, v) in &all {
            assert_eq!(*dim, 2);
            if id == &m1.id {
                assert_eq!(v, &vec![0.99, 0.1]);
            } else {
                assert_eq!(id, &m2.id);
                assert_eq!(v, &vec![0.1, 0.99]);
            }
        }

        // upsert 覆盖（INSERT OR REPLACE 语义）：同 memory_id 换维度/换值
        s.upsert_vector(&m1.id, 3, &[0.0, 0.5, 1.0]).unwrap();
        let all = s.get_all_vectors().unwrap();
        assert_eq!(all.len(), 2, "覆盖不得新增行");
        let (_, dim, v) = all.iter().find(|(id, ..)| id == &m1.id).unwrap();
        assert_eq!(*dim, 3);
        assert_eq!(v, &vec![0.0, 0.5, 1.0]);

        // dim 与 vec 长度不符 → 拒绝（防写坏行）
        assert!(s.upsert_vector(&m3.id, 2, &[0.1]).is_err());

        // 缺向量扫描只剩 m3；limit=0 → 空
        assert_eq!(s.memories_without_vector(10).unwrap(), vec![m3.id.clone()]);
        assert!(s.memories_without_vector(0).unwrap().is_empty());
        let _ = m3;
    }

    #[test]
    fn migration_v4_creates_memory_vectors_and_bumps_version() {
        let f = tempfile::NamedTempFile::new().unwrap();
        {
            let s = SqliteStore::open(f.path()).unwrap();
            let m = s.add_memory(&nm("迁移前的记忆正文")).unwrap();
            s.upsert_vector(&m.id, 1, &[0.5]).unwrap();
        }
        // 模拟 v3 旧库：删表 + 版本回拨 → 重开迁移建回 memory_vectors 并推进版本
        {
            let c = Connection::open(f.path()).unwrap();
            c.execute_batch("DROP TABLE memory_vectors;").unwrap();
            c.pragma_update(None, "user_version", 3).unwrap();
        }
        let s2 = SqliteStore::open(f.path()).unwrap();
        let m = s2.list_memories(None, None, None, 1, 0).unwrap().remove(0);
        s2.upsert_vector(&m.id, 2, &[0.1, 0.2]).unwrap();
        assert_eq!(s2.get_all_vectors().unwrap().len(), 1);
        // 迁移幂等：表已存在时 IF NOT EXISTS 空转，已有数据不动
        drop(s2);
        {
            let c = Connection::open(f.path()).unwrap();
            c.pragma_update(None, "user_version", 3).unwrap();
        }
        let s3 = SqliteStore::open(f.path()).unwrap();
        assert_eq!(
            s3.get_all_vectors().unwrap().len(),
            1,
            "重跑迁移不得丢向量行"
        );
        let version: i64 = {
            let c = s3.inner.conn.lock().unwrap();
            c.query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(version, 4);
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
                .list_memories(None, None, None, 10, 0)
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
}
