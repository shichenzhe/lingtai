//! 图谱域（实体面）：检索 graph_hits 管线（[`hits`]）与图谱域服务
//! （[`service::GraphService`]——实体图谱查询面参数与邻域装配）。记忆边
//! 图谱的查询后端适配层已退役；`memory_edges` 表停写不删。

pub mod hits;
pub mod service;

pub use hits::{EntityNode, EntitySubGraph, GraphHit, MIN_MATCH_CHARS, graph_hits_anchor};
pub use service::GraphService;
