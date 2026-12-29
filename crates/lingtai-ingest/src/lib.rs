//! 多 Agent session 采集公共层（spec 2026-11-23 §5.1/§5.3）：adapter 框架
//! + 公共抽取（切段/脱敏/session_id/at 时间保真）。**无落库职责**——CLI
//!   侧走 REST `/api/capture`，serve 侧（ingest_sched）走
//!   `Lingtai::capture_transcript_timed`，本 crate 只产 [`extract::IngestSegment`]。
//!
//! 口径（spec §5.3）：
//! - 30min 时间窗 / 20 条消息窗先到者切；
//! - `session_id = <session_key>-w<NNN>`（保多窗段独立成行，防 upsert 互吃）；
//! - `at` = 窗首消息 RFC3339 原串（时间保真铁则，绝不用墙钟）；
//! - content = `[U] `/`[A] ` 角色前缀换行拼接，段内 24k chars 字符边界截断；
//! - 脱敏必过滤无开关（[`extract::Redactor`] 十二规则 + 命中计数）；
//! - `machine` 由调用方统一 [`extract::machine_name`]（`hostname -s`——
//!   修正 convert_devlog 曾错填 agent 名的旧口径）。

pub mod adapter;
pub mod adapters;
pub mod extract;
pub mod vision;

/// 采集域的三个事件 kind（线值）：serve 的 `[ingest]` 调度器落 `ingest.scan`；
/// 三者都登记在 serve 的事件种类目录里、Webhooks 可订阅——改名即破坏订阅
/// 与审计筛选。定义在这个两端都依赖的 crate 里，落库点与目录同引一处。
pub const INGEST_EVENT_SCAN: &str = "ingest.scan";
pub const INGEST_EVENT_IMAGES: &str = "ingest.images";
pub const INGEST_EVENT_SUMMARY: &str = "ingest.summary";

#[cfg(test)]
mod tests {
    use super::*;

    /// 三个线值钉死：订阅方与审计筛选按字面量匹配，目录也按它登记。
    #[test]
    fn ingest_event_kinds_keep_their_wire_values() {
        assert_eq!(INGEST_EVENT_SCAN, "ingest.scan");
        assert_eq!(INGEST_EVENT_IMAGES, "ingest.images");
        assert_eq!(INGEST_EVENT_SUMMARY, "ingest.summary");
    }
}
