//! events 表审计事件 kind 常量单源：沿 events 表既有 `<域>.<动作>`
//! 命名风格（dream.encode / memories.approved / … / transcript）。
//! 消费方（serve 路由白名单 / mcp listen / dream 落库 / 测试断言）一律
//! 引用本模块常量，勿手抄字符串字面量（memory.due/ack 一对与回滚、恢复转移的审计
//! memories.rolled_back / memories.restored 定义在 lingtai-store::backend，经 `pub use` 再导出——本模块是消费单点
//! 入口，定义源仍在 store）。

/// 事务内落库的事件 kind：到期触发/消费确认一对（due fire 落账 / ack 归零
/// 落档）与回滚 / 恢复转移的审计——定义在 lingtai-store::backend（与落库写入方同源），
/// 此处再导出为事件 kind 消费单一入口（值逐字节冻结）。
pub use lingtai_store::backend::{
    EVENT_MEMORIES_RESTORED, EVENT_MEMORIES_ROLLED_BACK, EVENT_MEMORY_ACK, EVENT_MEMORY_DUE,
};

/// rewrite 软失效联动的审计事件 kind：payload 带 machine/session 标识与
/// 截断的 memory_ids + overflow 计数。
pub const EVENT_MEMORIES_INVALIDATED: &str = "memories.invalidated";
/// dream 侧（encode / upgrade / profile / promote 与 on-write 横向对账）
/// 自动批准时照落的审计事件 kind：payload 带 pipeline / reason（`auto:`
/// 前缀）/ memory_id。
pub const EVENT_MEMORIES_APPROVED: &str = "memories.approved";
/// 用户写入面自动审后**仍 pending** 的人审介入信号事件 kind：payload 带
/// memory_id/scope——added 是「等人审」信号非入库流水，自动批不落。
pub const EVENT_MEMORIES_ADDED: &str = "memories.added";
/// 状态转移面越权被拒的留痕事件 kind（#62/#85；serve REST 转移族五端点
/// 403 时落）：payload 带 memory_id/action/scope/needed。审计旁路（落库
/// 失败仅 warn），被拒请求不改任何记忆行。
pub const EVENT_MEMORIES_STATUS_DENIED: &str = "memories.status_denied";

// ---- 提案审计事件 kind（单点收口；serve/dream 不另行定义）----
/// 记忆编辑提案落档的审计事件 kind。
pub const EVENT_MEMORY_EDIT_PROPOSED: &str = "memory.edit_proposed";
/// 记忆编辑提案经人批 apply（单事务置状态）的审计事件 kind。
pub const EVENT_MEMORY_EDIT_APPLIED: &str = "memory.edit_applied";
/// 记忆弃用提案落档的审计事件 kind。
pub const EVENT_MEMORY_DEPRECATE_PROPOSED: &str = "memory.deprecate_proposed";
/// 记忆弃用提案经人批 apply（单事务置状态）的审计事件 kind。
pub const EVENT_MEMORY_DEPRECATE_APPLIED: &str = "memory.deprecate_applied";
/// 检索反馈信号事件 kind——已退役，仅供读取存量（目录项与审计白名单
/// 在用）；payload 带 memory_id / signal / query / rank / source。
pub const EVENT_MEMORY_FEEDBACK: &str = "memory.feedback";
/// 检索曝光事件 kind——已退役，仅供读取存量（目录项与留存白名单在用）；
/// payload 带 query 与 hits [{memory_id, rank}]（截 20 + overflow）。
pub const EVENT_MEMORY_EXPOSED: &str = "memory.exposed";
/// 矛盾记录落表（conflicts 行追加）时照落的事件 kind：payload 带
/// conflict_id/left/right/kind（right 单侧形态显式 null）。
pub const EVENT_CONFLICT_OPENED: &str = "conflicts.opened";
/// 矛盾裁决终态事件 kind（门面 `Lingtai::resolve_conflict` 单点落）：
/// payload 带 conflict_id/action/keep/actor；失败仅 warn 不炸响应。
pub const EVENT_CONFLICT_RESOLVED: &str = "conflicts.resolved";
/// dream 产出遥测门告警事件 kind（monitor 调度器单点落）：payload 带
/// rule（encode_zero_yield / encode_llm_error_ewma / encode_check_error_ewma）
/// 与触发读数；actor = "monitor"。
pub const EVENT_MONITOR_ALERT: &str = "monitor.alert";
/// events 分级保留自审计事件 kind（events_retention 调度器单点落，
/// spec 2026-12-08-events-retention）：payload 带 kind/deleted/before；
/// 仅本轮删除数 > 0 才落（稳态安静）；actor = "retention"。
pub const EVENT_EVENTS_PRUNED: &str = "events.pruned";
/// events 分级保留调度器的系统身份（沿 human:/dream/monitor 惯例）。
pub const RETENTION_ACTOR: &str = "retention";

/// 联动失效的系统身份：沿 human:/dream/sync: 惯例的 actor 常量——
/// 重捕获是 capture 子系统的机器行为，非人工编辑。
pub const INVALIDATE_ACTOR: &str = "capture";
/// 审计事件 payload 中 memory_ids 的截断上限（防大失效面撑爆 payload；
/// 溢出条数以 `overflow` 计数字段补全信息量）。
pub const INVALIDATE_EVENT_IDS_MAX: usize = 100;

/// 交接单接手（serve REST 动作面与 MCP direct 面共用的 kind 单点）。
pub const EVENT_HANDOFF_ACCEPTED: &str = "handoff.accepted";
