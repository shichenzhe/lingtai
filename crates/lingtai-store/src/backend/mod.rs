//! 存储后端契约：L0 事实源全部 DAO 的 async 收口；附带契约共享的
//! 纯助手（时间/到期/scope 归一、检索契约类型、快照临时名）。
//! SQLite 实现的 async 桥接统一走阻塞池（见 sqlite.rs `on_blocking_pool`）。

use std::path::Path;

use jieba_rs::Jieba;

use lingtai_types::model::{
    ConflictRecord, ConflictStatus, CoreError, HandoffRecord, HandoffStatus, Memory, MemoryStatus,
    MemoryType, NewConflict, NewEvent, NewHandoff, NewMemory, NewTranscript, ProposalPatch,
    TranscriptRecord,
};

/// 查询选择器与时间区间归一已迁 lingtai-types；此处保路径兼容
/// （重构期过渡 shim，同 model.rs 先例）。
pub use lingtai_types::query::{ScopeSel, TimeRange, normalize_bound};

mod kinds;
mod rows;
mod search_contract;
mod trait_def;
mod validators;

#[cfg(test)]
mod tests;

pub use kinds::*;
pub use rows::*;
pub use search_contract::*;
pub use trait_def::*;
pub use validators::*;

pub(crate) use kinds::PROSPECTIVE_ACTOR;
pub(crate) use search_contract::snapshot_tmp_path;
pub(crate) use validators::{
    ensure_acl_input, ensure_alias_input, ensure_alias_name, ensure_asof_input,
    ensure_conflict_input, ensure_edge_hops, ensure_edge_input, ensure_edge_scopes,
    ensure_entity_input, ensure_handoff_input, ensure_relation_input, ensure_relation_scopes,
    ensure_scope_input, ensure_user_exists, parse_due_now, parse_segment_session_id,
    retention_cutoff, valid_username_shape,
};
