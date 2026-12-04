//! M56 Task 4（spec §2/§4）：purge 编排薄层——serve 面的删除序单点。
//!
//! core [`StoreBackend::purge_user_data`]（单事务：FK 序物理删 + events/
//! 幸存版本链匿名化 + tombstone 自证）**不含索引面**；本模块在其成功后
//! 补 tantivy 文档清理（[`Indexer::delete_memory_documents`]，M56 T3 原语）：
//!
//! 1. **purge 前取 id 集**：`export_user_data` 的 memories 投影复用（一次
//!    查询两用——判主谓词与 purge 同式；purge 后行已删，id 集必须先取）；
//! 2. core `purge_user_data`（DB 面单事务，operator 注入 tombstone actor）；
//! 3. 索引清理：仅 sqlite+tantivy 形态（`bm25_native` 门控——PG pg_search
//!    的 BM25 索引行内联于表行，随 DELETE 自动失效，跳过 tantivy 调用，
//!    [`Lingtai::add`] 写路径同款判定）。失败仅 warn 不回滚不阻断：DB 已
//!    提交是事实源，索引是可重建缓存（残留由下次 open 全量重建 / 幂等
//!    重跑的同 id 集重删补偿）。
//!
//! 顺序（先 DB 后索引）与 T3 报告移交提示一致：反向（先索引后 DB）在 DB
//! 事务失败的形态下会留下「索引缺文档但行在场」的检索假阴性——比残留
//! （可补偿）更糟。
//!
//! **M91 T6（R-M91-4，控制器裁定 T1 审查 Important-1 收口）**：Full 档
//! transcripts 物理删的段索引/段向量联动同点收口——bundle 的 transcripts
//! 投影同一次查询两用（owner=u 全部行 id）；purge 后逐 id
//! [`Lingtai::deindex_transcript`]（sqlite 段向量行无 FK 必须显式删；PG
//! 段向量 FK CASCADE 已自愈、调用为空集 no-op；tantivy 段文档两后端同删）。
//! Memories 档 transcripts 不动（R-M56-3）——零联动。

use std::sync::Arc;

use lingtai_store::backend::{PurgeCounts, PurgeScope};

use crate::AppState;

/// per-user 分层抹除编排（DB purge → tantivy 索引清理 → 返回计数）。
/// 响应面（200 + counts JSON）与权限门在 api/users.rs 的路由处理器；tombstone
/// 由 core 事务末承担（operator 原样入 actor），serve 层不重复落。
pub(crate) async fn purge_and_reindex(
    st: &Arc<AppState>,
    username: &str,
    scope: PurgeScope,
    operator: &str,
) -> anyhow::Result<PurgeCounts> {
    // ① purge 前取 personal:<u> 的记忆 id 集（全 status）——purge 后行已
    // 删，事后无从取集；export_user_data 与 purge 判主同式，投影复用。
    // M91 T6：Full 档的段 id 集同取（transcripts 投影 = owner=u 全部行）。
    let bundle = st.lt.store.export_user_data(username).await?;
    let ids: Vec<String> = bundle.memories.iter().map(|m| m.id.clone()).collect();
    let seg_ids: Vec<String> = match scope {
        PurgeScope::Full => bundle.transcripts.iter().map(|t| t.id.clone()).collect(),
        PurgeScope::Memories => Vec::new(),
    };
    // ② core purge（单事务：FK 序清理 + 匿名化 + tombstone）
    let counts = st
        .lt
        .store
        .purge_user_data(username, scope, operator)
        .await?;
    // ③ tantivy 文档清理（空 id 集 no-op；pg_search 形态随表行删自动失效）
    if !st.lt.store.bm25_native() {
        if let Err(e) = st.lt.search.index_delete_memory_documents(&ids) {
            tracing::warn!(
                user = username,
                ids = ids.len(),
                error = %e,
                "purge 后 tantivy 索引清理失败（DB 已提交；索引是可重建缓存，残留由重建/幂等重删补偿）"
            );
        }
    }
    // ④ M91 T6：Full 档段出索引（段向量行 + tantivy 段文档；逐 id 失败仅
    // warn——与 ③ 同语义，幂等重跑同 id 集重删补偿）
    for id in &seg_ids {
        if let Err(e) = st.lt.deindex_transcript(id).await {
            tracing::warn!(
                user = username,
                transcript_id = %id,
                error = %e,
                "purge 后段索引清理失败（DB 已提交；索引是可重建缓存，残留由重建/幂等重删补偿）"
            );
        }
    }
    Ok(counts)
}
