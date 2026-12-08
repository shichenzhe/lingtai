//! lingtai-dream：L2 离线提炼十 pass。周期调度在 lingtai-server 的
//! dream_sched，同轮执行序的单点权威 = [`PASS_ORDER`]（cross_check 为
//! encode 内挂的 on-write 对账钩子，不占独立序位）。
//!
//! | pass | 函数 | 一行职责 | 水位键/幂等 | 模型路由 |
//! |------|------|----------|-------------|----------|
//! | encode | [`encode_pass`] | transcripts → active episodic 记忆（逐 owner，自动批准） | `enc:o:` 水位 + 内容寻址判重 | main（内挂钩子 cross_check 走 small） |
//! | audit | [`fn@audit_pass`] | 随机抽查 active episodic 对照底账三分支仲裁 | 无水位（每轮独立抽样） | small |
//! | upgrade | [`upgrade_pass`] | episodic → semantic 升格提炼 | `lt:e:` 指针 + `ug:` memo | main |
//! | merge | [`merge_pass`] | 语义等价对自动归并（早入者归档、后入者保留） | `nm:`/`mj:` memo（含代际水位） | small |
//! | profile | [`profile_pass`] | 逐 owner（∪ team）画像归纳 | `pf:o:` 水位 | main |
//! | decay | [`decay_pass`] | 置信度软衰减 + 硬提议入人审 | `decay_cursor` 游标 | 无 LLM（纯规则） |
//! | feedback | [`feedback::feedback_pass`] | 检索负反馈达阈 → conflict 隔离入人审队列 | `feedback_cursor` 游标 + status 过滤 | 无 LLM（纯规则） |
//! | link | [`link_pass`] | memory↔memory 无向边生产（规则候选 + LLM 确认） | `lk:o:` 水位（无 embedder 整体 skip） | small（chat 缺席降规则边） |
//! | entity | [`entity_pass`] | 三元组抽取 + 三级判同落实体图 | `ent:o:` 水位 + `ea:` memo | small |
//! | promote | [`promote_pass`] | L1 personal→project 晋升 + L2 project→team 泛化 | `pv:`/`gv:` memo + 三路防重 | small |
//!
//! 降级铁则、稳态安静与全量调参见 docs/architecture.md §7。

/// 提炼 pass 执行序（serve dream_sched 顺序 await 的单点权威；cross_check 为 encode 内挂不在序）
pub const PASS_ORDER: &[&str] = &[
    "encode", "audit", "upgrade", "merge", "profile", "decay", "feedback", "link", "entity",
    "promote", "quality",
];

/// dream 十 pass 的落库事件 kind（与 [`PASS_ORDER`] 十项按名一一对应，
/// 常量序=定义序非执行序）。值 = events 表 wire 契约，落库与消费面一律
/// 引常量勿手抄字面量；encode→decay 五件另被 serve `DREAM_EVENT_KINDS`
/// 回放白名单同源消费。
pub const EVENT_DREAM_ENCODE: &str = "dream.encode";
pub const EVENT_DREAM_AUDIT: &str = "dream.audit";
pub const EVENT_DREAM_UPGRADE: &str = "dream.upgrade";
pub const EVENT_DREAM_MERGE: &str = "dream.merge";
pub const EVENT_DREAM_DECAY: &str = "dream.decay";
pub const EVENT_DREAM_PROFILE: &str = "dream.profile";
pub const EVENT_DREAM_LINK: &str = "dream.link";
pub const EVENT_DREAM_ENTITY: &str = "dream.entity";
pub const EVENT_DREAM_FEEDBACK: &str = "dream.feedback";
pub const EVENT_DREAM_PROMOTE: &str = "dream.promote";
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

pub mod audit_pass;
pub mod common;
pub mod cross_check;
pub mod decay;
pub mod encode;
pub mod entity;
pub mod feedback;
pub mod link;
pub mod merge;
pub mod profile;
pub mod promote;
pub mod quality;
pub mod redact;
pub mod upgrade;

pub use audit_pass::{AUDIT_SYSTEM_PROMPT, AuditReport, audit_pass};
pub use cross_check::{CROSS_CHECK_SYSTEM_PROMPT, Outcome, Verdict, cross_check};
pub use decay::{
    DECAY_CURSOR_KEY, DecayReport, DecayThresholds, TypeDecayDays, decay_pass, decay_pass_typed,
};
pub use encode::{ENCODE_PROSPECTIVE_ADDENDUM, ENCODE_SYSTEM_PROMPT, EncodeReport, encode_pass};
pub use entity::{ENTITY_SYSTEM_PROMPT, EntityReport, entity_pass};
pub use link::{LINK_SYSTEM_PROMPT, LinkReport, link_pass};
pub use merge::{MERGE_SYSTEM_PROMPT, MergeReport, merge_pass};
pub use profile::{PROFILE_SYSTEM_PROMPT, ProfileReport, profile_pass};
pub use promote::{
    GENERALIZE_SYSTEM_PROMPT, L1Rep, L2Rep, PROMOTE_SYSTEM_PROMPT, PromoteReport, promote_pass,
};
pub use quality::{
    QUALITY_STRATA, QUALITY_SYSTEM_PROMPT, QualityReport, StratumCounters, quality_pass,
};
pub use upgrade::{UPGRADE_SYSTEM_PROMPT, UpgradeReport, upgrade_pass};

#[cfg(test)]
mod pass_order_tests {
    /// 变异锁：序本身即契约——防静默漂移（新增 pass 须同步此序与 dream_sched）
    #[test]
    fn pass_order_matches_sched_sequence() {
        assert_eq!(
            crate::PASS_ORDER,
            &[
                "encode", "audit", "upgrade", "merge", "profile", "decay", "feedback", "link",
                "entity", "promote", "quality",
            ]
        );
    }
}
