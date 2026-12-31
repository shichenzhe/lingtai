//! backend 事件/常量单源（due / ack / 回滚与恢复转移的审计 / purge 族与目录面批上限）。

/// 到期触发事件的 kind：fire 落账（fire_due_triggers 事务内 INSERT），webhook 拉取
/// 游标 / listen 订阅 / hooks 的共同消费信号。单源约定：serve 的 events 路由 kind
/// 白名单与 stats/调度面复用本常量、不手抄字面量；due / ack 一对经 lingtai-memory::events 再导出。
pub const EVENT_MEMORY_DUE: &str = "memory.due";
/// 消费确认事件的 kind：ack 归零事务内落档，与
/// [`EVENT_MEMORY_DUE`] 成对可查（due→ack 观测闭环）。
pub const EVENT_MEMORY_ACK: &str = "memory.ack";

/// 回滚的审计事件 kind：两后端 `rollback_memory` 在回滚事务内落档，payload
/// `{memory_id, version_no, from_status, to_status}`（整体覆盖内容的那一支；
/// 只翻状态位的恢复转移另落 [`EVENT_MEMORIES_RESTORED`]）；同经 lingtai-memory::events 再导出。
pub const EVENT_MEMORIES_ROLLED_BACK: &str = "memories.rolled_back";

/// 恢复转移的审计事件 kind：两后端 `restore_archived` 在恢复事务内落档，payload
/// `{memory_id, from_status, to_status}`（`from_status` 恒为 archived）；经 lingtai-memory::events 再导出。
pub const EVENT_MEMORIES_RESTORED: &str = "memories.restored";

/// 恢复转移写进版本链的快照 reason（归档行的恢复只翻状态位，这一条快照是它在链上唯一的留痕）。
pub const RESTORE_FROM_ARCHIVE_REASON: &str = "restore from archive";

/// fire 事件的 actor 身份：到期触发是 prospective 子系统的
/// 机器行为（沿 `"retention"` / `"capture"` 机身份惯例——非人工编辑）。
/// ack 事件**不走本常量**：消费确认是人机行为，actor 记
/// 调用者身份（`ack_trigger` 入参——REST `human:<user>` / MCP 会话
/// 用户名或 `"agent"`），「谁 ack 的」审计可辨。
pub(crate) const PROSPECTIVE_ACTOR: &str = "prospective";

/// 到期目录批上限（mcp `list_due` / serve `GET /api/due` 共用单源）：升序 + LIMIT，
/// 超限保最老——不限窗下积压的未 ack 行会占满列面，`lingtai due` 截断时出尾注提示。
/// 已知边界：行级可见视图是 LIMIT 之后的内存后滤，不可见行填满上限时可见行可能被截。
pub const DUE_CATALOG_LIMIT: u32 = 200;

/// 到期窗口秒数的饱和上界：三重险面中最紧的是
/// **PG TIMESTAMPTZ 下界 4713 BC**（cutoff 绑 `DateTime<Utc>`，窗口
/// 超约 2.1e11 秒越界 → encode Err）；chrono `Duration::seconds` 在
/// 超过 9.22e15 直接 panic、`DateTime` 减法安全域约 8.3e12 秒居后。钳
/// 1e11 秒（约 3170 年，cutoff 约公元前 1145 年——任何合法窗口语义下
/// 不可达），「退化输入不 panic/不 Err」不变量由两后端实现共用本常量
/// 保障。
pub const MAX_DUE_WINDOW_SECS: i64 = 100_000_000_000;

/// 调用面「不限时间窗」的取值：经 [`MAX_DUE_WINDOW_SECS`] 饱和钳后等价
/// 于全部已触发行——已触发未 ack 的提醒不因时间出局。
pub const DUE_WINDOW_UNBOUNDED: u64 = u64::MAX;

/// 版本链行：`(version_no, actor, reason, at, snapshot)`（reason 可空；
/// snapshot = 旧态全文 JSON——M111/R7-G 版本 diff 面 additive 扩形，
/// 历史四元组消费点编译期强制随动）。
pub type VersionRow = (i64, String, Option<String>, String, String);

/// 匿名化标识：`human:purged:<sha256(username) 前 8 hex>`
/// ——同人多事件同标识（确定性幂等）、不可逆、可区分（不同用户不同短
/// 哈希；8 hex = 32 bit 标识面，用途是可区分性非抗碰撞性）。
pub fn purged_actor(username: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(username.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("human:purged:{}", &hex[..8])
}

/// reason 类自由文本的抹除占位：哈希无意义（原文即数据），替换保结构
/// （GitHub ghost / GitLab redacted 同型）——events payload.$.reason 键与
/// memory_versions.reason 列随抹除改为本值。
pub const PURGE_REASON_PLACEHOLDER: &str = "purged";

/// events payload.username 白名单 kind 集：`user.*` 族审计事件（payload =
/// `{"username": <目标用户>, ...}`——用户名随抹除改为 [`purged_actor`] 形态、
/// `ip` 键删除、`reason` 键改 [`PURGE_REASON_PLACEHOLDER`]；无 username 键的
/// 跳过）；其余 kind 的 payload 只走 actor 列谓词的 $.actor/$.reason 面改动。
pub const PURGE_PAYLOAD_KINDS: [&str; 12] = [
    "user.created",
    "user.token_reset",
    "user.disabled",
    "user.enabled",
    "user.deleted",
    "user.role_changed",
    "user.token_revoked",
    "user.token_issued",
    "user.ldap_login",
    "user.login_failed",
    "user.login_code_issued",
    "user.login_code_used",
];

/// tombstone 事件 kind：purge 完成（事务提交前）落一条
/// 自证「抹除发生过」（GDPR 处理记录），payload 携 `{scope, counts 十一键,
/// username_purged}`、actor = 操作超管（调用方注入）。幂等重跑再落一条。
pub const EVENT_USER_PURGED: &str = "user.purged";

#[cfg(test)]
mod event_kind_locks {
    use super::{
        EVENT_MEMORIES_RESTORED, EVENT_MEMORIES_ROLLED_BACK, EVENT_MEMORY_ACK, EVENT_MEMORY_DUE,
        RESTORE_FROM_ARCHIVE_REASON,
    };

    /// 值锁：常量改名不改值——events 表存量与 webhook/listen/hooks
    /// 消费方按字面值匹配（wire 契约逐字节冻结）。
    #[test]
    fn due_ack_kind_values_frozen() {
        assert_eq!(EVENT_MEMORY_DUE, "memory.due");
        assert_eq!(EVENT_MEMORY_ACK, "memory.ack");
    }

    /// 值锁：改值即审计页摘要落回通用截断、订阅方按旧值收不到。
    #[test]
    fn rolled_back_kind_value_frozen() {
        assert_eq!(EVENT_MEMORIES_ROLLED_BACK, "memories.rolled_back");
    }

    /// 值锁：恢复转移的事件 kind 与快照 reason——两后端同值、文档与测试都引它。
    #[test]
    fn restored_kind_and_reason_values_frozen() {
        assert_eq!(EVENT_MEMORIES_RESTORED, "memories.restored");
        assert_eq!(RESTORE_FROM_ARCHIVE_REASON, "restore from archive");
    }
}
