//! 版本链 reason 常量与编辑类判定。
//!
//! `Lingtai::update` / `set_status` 调用点的 reason 字面量收口于本模块：
//! serve 的 UI 与 REST 写路径从这儿取常量；"该 reason 是否编辑类快照"
//! 的判定（[`is_edit_reason`]）也以本模块的前缀集为唯一事实源——新增
//! 编辑类写入路径只需在此登记常量并沿用前缀，UI 的矛盾原因展示
//! （跳过编辑快照）不再依赖逐处"知会清单"。
//!
//! 非编辑类 reason（状态翻转 `ui: …` / `audit: …`、缺省
//! `status change via REST`、rollback 快照 `rollback to version N`）
//! 不在本模块收口：它们不参与编辑类判定，各写路径就地字面量即可。

/// 编辑类 reason 的公共前缀（`edit …` 家族）。
const EDIT_PREFIX: &str = "edit";

/// UI 编辑表单（`POST /ui/memories/{id}/edit`）落版本链的 reason。
pub const EDIT_VIA_UI: &str = "edit via UI";

/// REST PATCH（`PATCH /api/memories/{id}`）落版本链的 reason。
pub const EDIT_VIA_PATCH: &str = "edit via PATCH";

/// watch 文件同步 upsert（`POST /api/memories/upsert-by-source` 的 update
/// 分支）落版本链的 reason 前缀：`watch upsert (file mtime <mtime>)`。
pub const WATCH_UPSERT_PREFIX: &str = "watch upsert";

/// watch 文件同步 upsert 的完整 reason（mtime 透传溯源）。
pub fn watch_upsert(mtime: f64) -> String {
    format!("{WATCH_UPSERT_PREFIX} (file mtime {mtime})")
}

/// edit 提案批准 apply 落版本链的 reason——`edit` 前缀 →
/// [`is_edit_reason`] 判编辑类（UI 矛盾原因展示正确跳过）。
pub const EDIT_PROPOSAL_APPLY: &str = "edit proposal apply";

/// deprecate 提案批准置 conflict 落版本链的 reason——非
/// edit/watch 前缀，状态翻转语义照常展示。
pub const DEPRECATE_PROPOSAL_APPLY: &str = "deprecate proposal apply";

/// 提案被应用后、提案行归档快照落版本链的 reason（两后端 apply 事务
/// 同值）——非 edit/watch 前缀，不属编辑类；Web UI 详情页据它判提案行「已应用」。
pub const PROPOSAL_ROW_ARCHIVED: &str = "proposal applied";

/// 保留 reason 被拒时的文案（协议层英文；reason 原样带入）。
pub fn reserved_reason_msg(reason: &str) -> String {
    format!("reason is reserved for the proposal apply transaction: {reason}")
}

/// 版本链 reason 是否为**内容编辑类**快照（不携带状态语义）——UI 审核
/// 展示用（矛盾原因向前跳过编辑快照）。前缀集即本模块登记的
/// 编辑类 reason 全集：`EDIT_VIA_UI` / `EDIT_VIA_PATCH`（`edit` 前缀）
/// 与 `watch_upsert(…)`；状态翻转与 rollback 快照不在此列。提案
/// apply 同归属：[`EDIT_PROPOSAL_APPLY`] 沿 `edit` 前缀判编辑类；
/// [`DEPRECATE_PROPOSAL_APPLY`] 无 edit/watch 前缀，不属编辑类。
pub fn is_edit_reason(reason: &str) -> bool {
    reason.starts_with(EDIT_PREFIX) || reason.starts_with(WATCH_UPSERT_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 常量与历史库内既有字面量逐字一致（收口不得改值——存量版本链可读）。
    #[test]
    fn constants_match_wire_literals() {
        assert_eq!(EDIT_VIA_UI, "edit via UI");
        assert_eq!(EDIT_VIA_PATCH, "edit via PATCH");
        assert_eq!(WATCH_UPSERT_PREFIX, "watch upsert");
        assert_eq!(
            watch_upsert(1763000000.5),
            "watch upsert (file mtime 1763000000.5)"
        );
    }

    /// 判定：编辑类前缀全真；状态翻转 / audit / rollback / 缺省 / 空串全假。
    #[test]
    fn is_edit_reason_prefix_set() {
        for r in [
            EDIT_VIA_UI,
            EDIT_VIA_PATCH,
            &watch_upsert(123.0),
            "watch upsert (file mtime 9)",
        ] {
            assert!(is_edit_reason(r), "{r:?} 应判编辑类");
        }
        for r in [
            "ui: 批准",
            "audit: 矛盾",
            "rollback to version 2",
            "status change via REST",
            "批准",
            "",
        ] {
            assert!(!is_edit_reason(r), "{r:?} 应判非编辑类");
        }
    }

    /// M51：提案 apply reason 两常量 wire 字面量 + 判定归属
    ///（edit 前缀 → 编辑类；deprecate → 非编辑类状态语义）。
    #[test]
    fn m51_proposal_apply_constants() {
        assert_eq!(EDIT_PROPOSAL_APPLY, "edit proposal apply");
        assert_eq!(DEPRECATE_PROPOSAL_APPLY, "deprecate proposal apply");
        assert!(
            is_edit_reason(EDIT_PROPOSAL_APPLY),
            "edit 提案 apply 判编辑类"
        );
        assert!(
            !is_edit_reason(DEPRECATE_PROPOSAL_APPLY),
            "deprecate apply 是状态翻转非编辑类"
        );
    }

    /// 提案行归档快照 reason 的 wire 字面量（存量版本链可读）+ 判定归属
    ///（非编辑类——是状态翻转）。
    /// + 判定归属（非编辑类）。
    #[test]
    fn proposal_row_archived_constant() {
        assert_eq!(PROPOSAL_ROW_ARCHIVED, "proposal applied");
        assert!(
            !is_edit_reason(PROPOSAL_ROW_ARCHIVED),
            "提案行归档是状态翻转非编辑类"
        );
    }
}
