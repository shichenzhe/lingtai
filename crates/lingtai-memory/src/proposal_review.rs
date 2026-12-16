//! 提案自动审：个人域的 edit / deprecate 提案与新增记忆走同一套自动审
//! 策略。本模块是判定纯函数加判定端口与装配件；应用编排在门面
//! （[`crate::Lingtai::propose_edit_reviewed`]）。

use std::sync::Arc;

use lingtai_types::model::{Memory, MemoryType, ProposalKind};
use lingtai_types::pointer::owner_of_scope;

use crate::AutoReviewPolicy;

/// 无判定器时的置信度（与写入面新增的缺省分同值）。
pub const DEFAULT_PROPOSAL_CONFIDENCE: f64 = 0.5;

/// 待判内容——提案行即编辑后内容的全量快照（类型 / 标题 / 正文）。
#[derive(Debug, Clone, Copy)]
pub struct ProposalJudgeInput<'a> {
    pub type_: &'a str,
    pub title: Option<&'a str>,
    pub body: &'a str,
}

/// 置信度判定端口：装配方把写入面判定器包成句柄注入；Err = 判定失败
/// （调用方留提案 pending）。
#[async_trait::async_trait]
pub trait ProposalJudge: Send + Sync {
    async fn judge(&self, input: &ProposalJudgeInput<'_>) -> anyhow::Result<f64>;
}

/// 自动审装配件：生效策略 + 判定句柄（None = 无判定器，取缺省分）。
#[derive(Clone)]
pub struct ProposalGate {
    pub policy: AutoReviewPolicy,
    pub judge: Option<Arc<dyn ProposalJudge>>,
}

/// 一次判定的结论。
#[derive(Debug, PartialEq, Eq)]
pub enum ProposalReviewVerdict {
    /// 自动应用；携带的 reason 只作判定留痕，版本链落的是 apply 常量。
    Apply(String),
    /// 留 pending 交人工审批。
    KeepPending,
}

/// 域门槛：目标在个人域、非 procedural、未置顶——team / project 与
/// procedural 留人审，置顶是人定下的常驻内容。判目标行而非提案行：
/// deprecate 提案的 type 恒为 feedback，不承载目标的豁免。
pub fn in_auto_domain(target: &Memory) -> bool {
    owner_of_scope(&target.scope).is_some()
        && target.type_ != MemoryType::Procedural
        && !target.pinned
}

/// 终判（纯函数）：deprecate 不看置信度；edit 须判定分达阈值；
/// 判定失败（None）恒留 pending。
pub fn verdict(
    kind: ProposalKind,
    policy: &AutoReviewPolicy,
    confidence: Option<f64>,
) -> ProposalReviewVerdict {
    match (kind, confidence) {
        (ProposalKind::Deprecate, _) => ProposalReviewVerdict::Apply("auto:deprecate".to_string()),
        (ProposalKind::Edit, Some(c)) if c >= policy.min_confidence => {
            ProposalReviewVerdict::Apply(format!("auto:confidence>={}", policy.min_confidence))
        }
        _ => ProposalReviewVerdict::KeepPending,
    }
}
