//! lingtai-core（批 13b T4 起）：路径 shim 集合——生产面（`Lingtai`
//! 门面）已迁 lingtai-memory::facade，本 crate 仅保既有路径可达，
//! T6 全量清退、T7 删除本体。

pub mod backend;
pub mod export;
pub mod graph;
pub mod index;
pub mod llm;
pub mod model;
pub mod pg;
// 事件常量单源在 lingtai-memory::events；shim 保 `lingtai_core::<常量>`
// 旧路径可达（值与历史逐字节不变，命名统一 EVENT_* 前缀）。
pub use lingtai_memory::events::*;
// AutoReviewPolicy（add_reviewed 策略面）已迁 lingtai-memory；shim 保
// `lingtai_core::AutoReviewPolicy` 路径。
pub use lingtai_memory::AutoReviewPolicy;
// 检索域（SearchEngine/SearchTuning 与检索产物类型）已迁 lingtai-search；
// shim 保 `lingtai_core::<名>` 旧路径可达（重构期过渡）。
pub use lingtai_search::engine::{
    BackfillReport, ExplainOutcome, RewriteProduct, SearchEngine, SearchTuning, TranscriptHit,
};
// 候选窗钳制常量（检索域不变量）：测试白盒引用 `crate::/
// super::BM25_WEIGHT_WINDOW_CAP` 路径保活（core 侧原为私有 const，此处
// 经 re-export 等值可达）。
pub use lingtai_search::engine::BM25_WEIGHT_WINDOW_CAP;
// 图谱消费面（GraphHit 族 + anchor）与图谱域服务（GraphService）已迁
// lingtai-graph；shim 保 `lingtai_core::<名>` 旧路径可达（重构期过渡）。
pub use lingtai_graph::{EntityNode, EntitySubGraph, GraphHit, GraphService, graph_hits_anchor};
pub use lingtai_types::reasons;
pub mod sqlite;
pub mod timeannot;
pub mod tpointer;
pub mod vector;

// backfill 报告（[`Lingtai::backfill_embeddings`] 的产物，
// REST `POST /api/admin/embed-backfill` 原样透出）。本体已迁
// lingtai-search::engine，此处经 crate 根 re-export 保路径（上方
// `pub use`）；类型注记见彼处。

// transcript 通道命中（M91 T3）本体已迁 lingtai-search::engine（crate
// 根 re-export 保 `lingtai_core::TranscriptHit` 路径——serve/MCP 两
// 消费面零改）；`adjacent` 邻段语义见彼处字段注。

// M60 改写双产物（BM25 关键词 + 时间档）的跨通道共享形态本体已迁
// lingtai-search::engine（crate 根 re-export 保
// `lingtai_core::RewriteProduct` 路径）。

// 批 13b T4 过渡：`Lingtai` 门面本体已迁 lingtai-memory::facade；
// 此处 re-export 保 core 内测试（T5 迁移前）与旧引用路径绿，T6 清退。
pub use lingtai_memory::Lingtai;
