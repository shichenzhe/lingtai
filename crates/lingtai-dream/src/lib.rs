//! lingtai-dream：L2 离线提炼六 pass。周期调度在 lingtai-server 的
//! dream_sched，同轮执行序的单点权威 = [`PASS_ORDER`]（写入时检查为
//! 内挂不在序——encode 内挂两道：纵向校验 [`write_check`] 与横向对账
//! cross_check；entity 内挂一道源段校验 [`entity_check`]）。
//!
//! | pass | 函数 | 一行职责 | 水位键/幂等 | 模型路由 |
//! |------|------|----------|-------------|----------|
//! | encode | [`encode_pass`] | transcripts → active episodic 记忆（逐 owner，入库前逐条写入时校验，自动批准） | `enc:o:` 水位 + 内容寻址判重 | main（内挂两道写入时检查走 small） |
//! | upgrade | [`upgrade_pass`] | episodic → semantic 升格提炼 | `lt:e:` 指针 + `ug:` memo | main |
//! | merge | [`merge_pass`] | 语义等价对自动归并（早入者归档、后入者保留） | `nm:`/`mj:` memo（含代际水位） | small |
//! | profile | [`profile_pass`] | 逐 owner（∪ team）画像归纳 | `pf:o:` 水位 | main |
//! | entity | [`entity_pass`] | 三元组抽取 + 源段校验 + 三级判同落实体图 | `ent:o:` 水位 + `ea:` memo | small |
//! | promote | [`promote_pass`] | L1 personal→project 晋升 + L2 project→team 泛化 | `pv:`/`gv:` memo + 三路防重 | small |
//!
//! 降级铁则、稳态安静与全量调参见 docs/architecture.md §7。

/// 提炼 pass 执行序（serve dream_sched 顺序 await 的单点权威；写入时
/// 检查为内挂不在序——encode 两道、entity 一道源段校验）
pub const PASS_ORDER: &[&str] = &["encode", "upgrade", "merge", "profile", "entity", "promote"];

/// 压缩边界唤醒标记的 dream_state 键：serve 的 capture 在带 `compact` 标记
/// 的采集落库后写入，dream 调度循环取走即开一轮——采集与提炼可以不在同一
/// 进程，标记走库；前缀不是 owner 命名空间。用户数据抹除不碰它。
pub const WAKE_KEY: &str = "wk:dream";

/// dream pass 的落库事件 kind（值 = events 表 wire 契约，落库与消费面一律
/// 引常量勿手抄字面量；常量序 = 定义序非执行序）。AUDIT / DECAY / FEEDBACK /
/// LINK / QUALITY 五个 pass 已退役，常量留给存量事件与只读目录。
pub const EVENT_DREAM_ENCODE: &str = "dream.encode";
// pass 已退役：常量留给存量事件与只读目录
pub const EVENT_DREAM_AUDIT: &str = "dream.audit";
pub const EVENT_DREAM_UPGRADE: &str = "dream.upgrade";
pub const EVENT_DREAM_MERGE: &str = "dream.merge";
// pass 已退役：常量留给存量事件与只读目录
pub const EVENT_DREAM_DECAY: &str = "dream.decay";
pub const EVENT_DREAM_PROFILE: &str = "dream.profile";
// pass 已退役：常量留给存量事件与只读目录
pub const EVENT_DREAM_LINK: &str = "dream.link";
pub const EVENT_DREAM_ENTITY: &str = "dream.entity";
// pass 已退役：常量留给存量事件与只读目录
pub const EVENT_DREAM_FEEDBACK: &str = "dream.feedback";
pub const EVENT_DREAM_PROMOTE: &str = "dream.promote";
// pass 已退役：常量留给存量事件与只读目录
pub const EVENT_DREAM_QUALITY: &str = "dream.quality";

#[cfg(test)]
mod event_kind_locks {
    use crate::{
        EVENT_DREAM_AUDIT, EVENT_DREAM_DECAY, EVENT_DREAM_ENCODE, EVENT_DREAM_ENTITY,
        EVENT_DREAM_FEEDBACK, EVENT_DREAM_LINK, EVENT_DREAM_MERGE, EVENT_DREAM_PROFILE,
        EVENT_DREAM_PROMOTE, EVENT_DREAM_QUALITY, EVENT_DREAM_UPGRADE,
    };

    /// 值锁：字面量常量化不改值——events 表存量与 serve 回放/聚合
    /// 消费方按字面值匹配（wire 契约逐字节冻结）。
    #[test]
    fn dream_pass_kind_values_frozen() {
        assert_eq!(EVENT_DREAM_ENCODE, "dream.encode");
        assert_eq!(EVENT_DREAM_AUDIT, "dream.audit");
        assert_eq!(EVENT_DREAM_UPGRADE, "dream.upgrade");
        assert_eq!(EVENT_DREAM_MERGE, "dream.merge");
        assert_eq!(EVENT_DREAM_DECAY, "dream.decay");
    }

    /// 值锁（补件五族）：profile/link/entity/feedback/promote 同款
    /// wire 契约逐字节冻结——EVENT_DREAM_ENTITY 兼任 alias source 值。
    #[test]
    fn dream_late_pass_kind_values_frozen() {
        assert_eq!(EVENT_DREAM_PROFILE, "dream.profile");
        assert_eq!(EVENT_DREAM_LINK, "dream.link");
        assert_eq!(EVENT_DREAM_ENTITY, "dream.entity");
        assert_eq!(EVENT_DREAM_FEEDBACK, "dream.feedback");
        assert_eq!(EVENT_DREAM_PROMOTE, "dream.promote");
        assert_eq!(EVENT_DREAM_QUALITY, "dream.quality");
    }
}

pub mod common;
pub mod cross_check;
pub mod encode;
pub mod entity;
pub mod entity_check;
pub mod merge;
pub mod profile;
pub mod promote;
pub mod redact;
pub mod upgrade;
pub mod write_check;

pub use cross_check::{CROSS_CHECK_SYSTEM_PROMPT, Outcome, Verdict, cross_check};
pub use encode::{ENCODE_PROSPECTIVE_ADDENDUM, ENCODE_SYSTEM_PROMPT, EncodeReport, encode_pass};
pub use entity::{ENTITY_SYSTEM_PROMPT, EntityReport, entity_pass};
pub use entity_check::ENTITY_CHECK_SYSTEM_PROMPT;
pub use merge::{MERGE_SYSTEM_PROMPT, MergeReport, merge_pass};
pub use profile::{PROFILE_SYSTEM_PROMPT, ProfileReport, profile_pass};
pub use promote::{
    GENERALIZE_SYSTEM_PROMPT, L1Rep, L2Rep, PROMOTE_SYSTEM_PROMPT, PromoteReport, promote_pass,
};
pub use upgrade::{UPGRADE_SYSTEM_PROMPT, UpgradeReport, upgrade_pass};
pub use write_check::{CHECK_SYSTEM_PROMPT, write_check};

#[cfg(test)]
mod pass_order_tests {
    /// 变异锁：序本身即契约——防静默漂移（新增 pass 须同步此序与 dream_sched）
    #[test]
    fn pass_order_matches_sched_sequence() {
        assert_eq!(
            crate::PASS_ORDER,
            &["encode", "upgrade", "merge", "profile", "entity", "promote"]
        );
    }
}
