//! session 命令组：底账域（transcripts 会话采集导入；会话结束 hook 的
//! 待发队列与后台投递）。

pub mod flush;
pub mod ingest;
pub mod purge_legacy_hook_rows;
