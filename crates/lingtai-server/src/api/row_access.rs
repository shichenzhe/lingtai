//! 记忆 DTO 的两个随行键（单条读与列表读共用）：`viewer_role`——请求者对该行 scope
//! 的有效角色，按请求的 guard 快照算（前端据此出 / 不出动作按钮，不复制角色判定）；
//! `proposal_applied`——归档提案行是否已应用，按版本链判（列表页的终态标注）。

use lingtai_mcp::MemoryDto;
use lingtai_memory::Lingtai;
use lingtai_types::model::{Memory, MemoryStatus, proposal_kind_of};

use crate::auth::ScopeGuard;

/// 角色位：每行都出（`reader` / `writer` / `admin`——与判权同一份 `role_for`，无鉴权
/// 信任态恒 admin）。
pub(super) fn set_viewer_role(dto: &mut MemoryDto, scope: &str, guard: &ScopeGuard) {
    dto.viewer_role = Some(guard.effective_role(scope).as_str().to_string());
}

/// 已应用位：只对「归档 × 带提案指针」的行读一次版本链（每页这种行通常只有几条，
/// 不开批量读）；其余行不出键。判法是 `chain_has_applied_snapshot` 单点。
pub(super) async fn set_proposal_applied(
    dto: &mut MemoryDto,
    m: &Memory,
    lt: &Lingtai,
) -> anyhow::Result<()> {
    if m.status != MemoryStatus::Archived || proposal_kind_of(&m.sources).is_none() {
        return Ok(());
    }
    dto.proposal_applied = Some(lingtai_memory::chain_has_applied_snapshot(
        &lt.versions_of(&m.id).await?,
    ));
    Ok(())
}
