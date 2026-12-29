//! lingtai-memory：记忆域 crate——events 审计事件常量单源、MemoryService
//! 写入服务与 LedgerService 底账写入服务；跨域检索副作用经 WriteHooks /
//! LedgerHooks 端口；proposal_review 承载提案自动审的判定与装配件，
//! proposal_state 承载提案行「已应用」事实源与在席行的判定。

pub mod events;
pub mod facade;
pub mod hooks;
pub mod ledger;
pub mod proposal_review;
pub mod proposal_state;
pub mod service;

pub use facade::Lingtai;
pub use hooks::{LedgerHooks, WriteHooks};
pub use ledger::LedgerService;
pub use proposal_review::{
    DEFAULT_PROPOSAL_CONFIDENCE, ProposalGate, ProposalJudge, ProposalJudgeInput,
    ProposalReviewVerdict,
};
pub use proposal_state::{OpenProposal, chain_has_applied_snapshot, is_applied_snapshot};
pub use service::{AutoReviewPolicy, MemoryService};
