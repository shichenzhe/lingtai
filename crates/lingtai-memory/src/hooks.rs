//! 跨域检索副作用端口：记忆写路径体内实际调用的检索面原语最小集。
//! core 门面实现之（转发自有部件）；检索域独立后由 SearchEngine 接棒。

use anyhow::Result;
use async_trait::async_trait;
use lingtai_store::backend::{MemFilter, SearchHit};
use lingtai_types::model::Memory;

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
