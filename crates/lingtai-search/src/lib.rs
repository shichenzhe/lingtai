//! 检索域 crate——BM25/向量索引（index）、派生索引的缓存目录（cache_directory）、
//! RRF/加权纯函数（vector）、时间标注原语（timeannot）与 SearchEngine/Tuning
//! 组装面（engine）。

pub mod cache_directory;
pub mod engine;
pub mod index;
pub mod timeannot;
pub mod tuning;
pub mod vector;
