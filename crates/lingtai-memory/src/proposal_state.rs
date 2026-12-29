//! 提案行的状态判定：「已应用」事实源（版本链上的保留 reason 快照）的逐行 / 整链
//! 判定，与单开互斥判负时对在席提案行的出路判定（提案入口文案与 REST 409 正文共用）。

use anyhow::Result;
use lingtai_store::Store;
use lingtai_store::backend::VersionRow;
use lingtai_types::reasons;

/// 一条版本快照是否为提案行的应用归档快照（reason 是保留 reason）——「已应用」
/// 事实源的逐行判定；REST 的 versions DTO 据此算结构化键 `proposal_applied`。
pub fn is_applied_snapshot(reason: Option<&str>) -> bool {
    reason == Some(reasons::PROPOSAL_ROW_ARCHIVED)
}

/// 提案行的版本链上有没有应用归档快照：看的是整条链、不是最新一条（应用之后的
/// 置顶 / 编辑 / 回滚各落一条新快照，按最新一条判会把它翻回「未应用」）。
pub fn chain_has_applied_snapshot(chain: &[VersionRow]) -> bool {
    chain
        .iter()
        .any(|(_, _, reason, _, _)| is_applied_snapshot(reason.as_deref()))
}

/// 目标的在席提案行与它是否已应用过（版本链上有保留 reason 快照）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenProposal {
    /// 在席提案行 id（pending、带指向目标的指针、与目标同 scope）。
    pub id: String,
    /// 这一行已应用过——被复活的已应用行仍占着目标的互斥位。
    pub applied: bool,
}

/// 单开互斥判负时的出路判定（服务层文案与 REST 409 正文共用的单点）：取目标的在席
/// 提案行并判它的链；无在席行（互斥判定与本次读之间被归档的窄竞态）→ None。
pub async fn open_proposal_on(store: &Store, target_id: &str) -> Result<Option<OpenProposal>> {
    let Some(id) = store.conflicts().open_proposal_for(target_id).await? else {
        return Ok(None);
    };
    let applied = chain_has_applied_snapshot(&store.compliance().list_versions(&id).await?);
    Ok(Some(OpenProposal { id, applied }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(reason: Option<&str>) -> VersionRow {
        (
            1,
            "human:a".into(),
            reason.map(str::to_string),
            "t".into(),
            "{}".into(),
        )
    }

    /// 逐行判定只认保留 reason：别的 reason / None 都不是应用归档快照。
    #[test]
    fn is_applied_snapshot_matches_only_the_reserved_reason() {
        assert!(is_applied_snapshot(Some(reasons::PROPOSAL_ROW_ARCHIVED)));
        assert!(!is_applied_snapshot(Some(reasons::EDIT_PROPOSAL_APPLY)));
        assert!(!is_applied_snapshot(Some("status change via REST")));
        assert!(!is_applied_snapshot(None));
    }

    /// 整链判定：应用快照不在最新一条也算（其后还有别的快照）；空链与无应用快照的链不算。
    #[test]
    fn chain_has_applied_snapshot_scans_the_whole_chain() {
        assert!(chain_has_applied_snapshot(&[
            row(Some(reasons::PROPOSAL_ROW_ARCHIVED)),
            row(Some("rollback to version 1")),
            row(Some("rejected by reviewer")),
        ]));
        assert!(!chain_has_applied_snapshot(&[
            row(Some("rejected by reviewer")),
            row(Some("rollback to version 1")),
        ]));
        assert!(!chain_has_applied_snapshot(&[]));
    }
}
