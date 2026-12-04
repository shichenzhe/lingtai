//! 跨域检索副作用端口：记忆/底账写路径体内实际调用的检索面原语最小集。
//! Lingtai 门面实现之（转发自有部件，见 facade.rs）；检索原语在 lingtai-search。

use anyhow::Result;
use async_trait::async_trait;
use lingtai_store::backend::{MemFilter, SearchHit};
use lingtai_types::model::{Memory, TranscriptRecord};

/// 记忆写路径的跨域端口（新增/变更的索引同步、向量写、矛盾预检检索）。
#[async_trait]
pub trait WriteHooks: Send + Sync {
    /// BM25 索引新增写（add 路径原语；bm25_native 门控与失败告警在调用方）。
    fn index_add(&self, mem: &Memory) -> Result<()>;
    /// BM25 索引单条同步（变更路径；门控与失败告警内置实现侧，fire-and-forget）。
    fn sync_index(&self, mem: &Memory);
    /// 记忆向量写（标题+正文嵌入；embedder 缺席空转 Ok(())）。
    async fn embed_memory(&self, id: &str) -> Result<()>;
    /// BM25 检索（矛盾预检消费；检索不可用由调用方 fail-open 裁量）。
    async fn bm25_search(&self, q: &str, f: &MemFilter, limit: usize) -> Result<Vec<SearchHit>>;
}

/// 底账（transcripts）写路径的跨域端口：段索引守卫/写入/删除与段嵌入
/// （原语级，bm25_native 门控在服务体内经 store 视图自有）；软失效联动
/// 的记忆索引同步复用超trait [`WriteHooks::sync_index`]。
#[async_trait]
pub trait LedgerHooks: WriteHooks {
    /// 段可索引守卫：untrusted / docs 键域（`session_id` 含 `-p` 分量）
    /// 段不进检索召回（隔离面与 encode 门同位但语义独立）。
    fn transcript_indexable(&self, t: &TranscriptRecord) -> bool;
    /// 段正文嵌入（embedder 快照读；缺席 → None = 向量路空转，空响应
    /// → Err——错误文本由实现侧单点）。
    async fn embed_transcript(&self, t: &TranscriptRecord) -> Result<Option<Vec<f32>>>;
    /// tantivy 段文档写（守卫内置实现侧；失败由调用方 warn 降级）。
    fn transcript_index_add(&self, t: &TranscriptRecord) -> Result<()>;
    /// tantivy 段文档删（best-effort，签名无 Result——可重建缓存）。
    fn transcript_index_delete(&self, ids: &[&str]);
}
