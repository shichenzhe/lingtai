//! 存储后端契约（M3-1）：L0 事实源全部 DAO 的 async 收口。
//!
//! 方法签名逐字收口自原 store.rs（现 [`crate::sqlite::SqliteStore`]）的
//! pub 方法——本 trait 不改任何方法语义/参数/返回；SQLite 实现的 async
//! 桥接统一走阻塞池（spawn_blocking，见 sqlite.rs 的
//! [`on_blocking_pool`]），禁止在 async 上下文直接阻塞 rusqlite。
//!
//! 构造（`SqliteStore::open` / 后续 `PgStore::connect`）不进 trait：
//! 由门面工厂按配置选择实现（M3-4），本契约只收口打开后的数据面。

use std::path::Path;

use crate::model::{
    Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript, TranscriptRecord,
};

/// 版本链行：`(version_no, actor, reason, at)`（reason 可空）。
pub type VersionRow = (i64, String, Option<String>, String);

/// 存储后端（M3：SQLite 内置缺省 / PG 团队部署约定）。
///
/// 语义约定随方法逐字保留自 SQLite 版：ID 小写 ULID；时间戳 RFC3339 UTC
/// 字符串；`update_memory` / `set_status` 携 archived 条件守卫（TOCTOU
/// 收口，拒写连同版本快照同事务回滚）且快照随写在同一事务落版本链；
/// `list_memories` 按 `modified_at DESC, id ASC` 确定性排序。
#[async_trait::async_trait]
pub trait StoreBackend: Send + Sync {
    /// 新增记忆（先校验），生成 ULID id 与 created_at/modified_at；last_accessed_at 置 NULL。
    async fn add_memory(&self, m: &NewMemory) -> anyhow::Result<Memory>;

    /// 按 id 读取记忆；命中时顺带刷新 last_accessed_at（返回值含刷新后的时间）。
    async fn get_memory(&self, id: &str) -> anyhow::Result<Option<Memory>>;

    /// 整体更新：同一事务内先把旧行快照写入 memory_versions（version_no 递增），
    /// 再改写全部内容字段；archived 守卫下沉 UPDATE 的 WHERE 原子判定。
    async fn update_memory(
        &self,
        id: &str,
        m: &NewMemory,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// 仅改状态：同样先落旧行快照，再改 status 与 modified_at（archived
    /// 守卫同 update_memory 下沉 WHERE）。
    async fn set_status(
        &self,
        id: &str,
        status: MemoryStatus,
        actor: &str,
        reason: &str,
    ) -> anyhow::Result<Memory>;

    /// 列表查询：`ORDER BY modified_at DESC, id ASC`，limit/offset 走 SQL
    /// 分页窗口；三个过滤参数为 None 时不参与过滤。
    async fn list_memories(
        &self,
        type_: Option<&MemoryType>,
        status: Option<&MemoryStatus>,
        scope: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> anyhow::Result<Vec<Memory>>;

    /// 版本链（version_no, actor, reason, at），按 version_no 升序；
    /// 该记忆尚无快照时返回空（不报 NotFound）。
    async fn list_versions(&self, id: &str) -> anyhow::Result<Vec<VersionRow>>;

    /// 回滚到指定版本：同一事务内先把当前行快照入版本链，再用该版本快照
    /// 整体覆盖内容字段（含 status 与 created_at）。版本不存在 → NotFound。
    async fn rollback_memory(
        &self,
        id: &str,
        version_no: i64,
        actor: &str,
    ) -> anyhow::Result<Memory>;

    /// 追加转录记录，生成 ULID id 与 at。
    async fn append_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord>;

    /// 按 `(machine, session_id)` 先删后插（同一事务）：同会话多次上传全量
    /// 只留最新一行，且每次生成新 ULID。
    async fn upsert_transcript(&self, t: &NewTranscript) -> anyhow::Result<TranscriptRecord>;

    /// 按 id 读取转录记录。
    async fn get_transcript(&self, id: &str) -> anyhow::Result<Option<TranscriptRecord>>;

    /// 水位之后未处理的转录，按 id（ULID 字典序 = 时间序）升序、至多
    /// `limit` 条；`after_id` 为 None 时从头扫。
    async fn unprocessed_transcripts(
        &self,
        after_id: Option<&str>,
        limit: u32,
    ) -> anyhow::Result<Vec<TranscriptRecord>>;

    /// 随机抽取 `n` 条 active 的 episodic 记忆（`ORDER BY RANDOM() LIMIT n`）。
    async fn random_active_episodic(&self, n: u32) -> anyhow::Result<Vec<Memory>>;

    /// 读取 dream 水位/状态键。
    async fn get_dream_state(&self, key: &str) -> anyhow::Result<Option<String>>;

    /// 写 dream 水位/状态键（UPSERT：同 key 覆盖）。
    async fn set_dream_state(&self, key: &str, value: &str) -> anyhow::Result<()>;

    /// 向量行 UPSERT（同 memory_id 整行覆盖）；dim 与 vec 长度不符直接拒绝。
    async fn upsert_vector(&self, memory_id: &str, dim: usize, vec: &[f32]) -> anyhow::Result<()>;

    /// 全部向量行 `(memory_id, dim, vec)`，按 memory_id 升序；坏行跳过。
    async fn get_all_vectors(&self) -> anyhow::Result<Vec<(String, usize, Vec<f32>)>>;

    /// KNN 余弦近邻（M3-3）：`query_vec` 对库内向量取 top-k，返回
    /// `(memory_id, cosine_score)` 按 score 降序（同分 id 升序，确定性）。
    /// 由各后端原生向量引擎下推（PG：pgvector `<=>` + HNSW；SQLite：
    /// sqlite-vec vec0 虚拟表），替代内存全量余弦。查询维度与库内固定
    /// 维度不符 → 明确报错（R-M3-6）；零向量（余弦无定义）score 记 0.0
    /// （与 [`crate::vector::cosine`] 的零范数守卫同语义）。
    async fn knn(&self, query_vec: &[f32], k: usize) -> anyhow::Result<Vec<(String, f32)>>;

    /// 无向量行的记忆 id（按 id 升序、至多 `limit` 条）——backfill 的扫描入口。
    async fn memories_without_vector(&self, limit: usize) -> anyhow::Result<Vec<String>>;

    /// sources 数组中存在以 `prefix` 开头元素的记忆 id 列表（按 id 升序）。
    async fn memories_by_source(&self, prefix: &str) -> anyhow::Result<Vec<String>>;

    /// 追加事件（payload 序列化为 JSON 字符串），返回生成的 ULID id。
    async fn append_event(&self, e: &NewEvent) -> anyhow::Result<String>;

    /// 最近事件，返回 (id, kind, actor, at)，按 at 降序（id 升序作确定性次序）。
    async fn list_recent_events(
        &self,
        limit: u32,
    ) -> anyhow::Result<Vec<(String, String, String, String)>>;

    /// 导出独立快照到 `dst`（SQLite 为 `VACUUM INTO` 产物；PG 侧为
    /// pg_dump 产物，T2）；目标已存在时先删除，父目录缺失时先创建。
    async fn snapshot_to(&self, dst: &Path) -> anyhow::Result<()>;

    /// 快照产物文件后缀（含点；M3-4 / T2 Minor-2）：门面
    /// [`crate::Lingtai::snapshot`] 的命名与备份 prune 的过滤按后端取
    /// （sqlite `.db`、pg 的 pg_dump 自定义格式 `.dump`）。同步默认方法，
    /// 后端按自身快照产物形态覆盖。
    fn snapshot_suffix(&self) -> &'static str {
        ".db"
    }
}
