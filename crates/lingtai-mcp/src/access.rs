//! MCP 直连面的授权判定：角色取 REST 面同一套 [`ScopeGuard`]，按每个工具
//! 所需的最低角色判 scope 入口与按 id 取到的行。

use crate::err_data;
use lingtai_identity::ScopeGuard;
use lingtai_store::backend::{Role, ScopeSel};
use rmcp::ErrorData;

/// scope 入口。超管与无身份原样透传；普通用户没传 → `None`（缺省由调用方
/// 定：检索即跨库、可见性由行级谓词收口，新增落本人库）；传了 → 去首尾空白、
/// 校验段语法，再对尾星剥离后的段基判所需角色。返回交给后端的 scope。
pub(crate) fn authorize_scope(
    requested: Option<&str>,
    guard: &ScopeGuard,
    needed: Role,
) -> Result<Option<String>, ErrorData> {
    let Some(raw) = requested else {
        return Ok(None);
    };
    let Some(user) = guard.user().filter(|_| !guard.is_privileged()) else {
        return Ok(Some(raw.to_string()));
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ErrorData::invalid_params(
            "parameter `scope` must not be empty; omit it to disable the filter".to_string(),
            None,
        ));
    }
    let sel = ScopeSel::parse(raw).map_err(|e| err_data(e.into()))?;
    let base = match &sel {
        ScopeSel::Exact(s) => s.as_str(),
        ScopeSel::Prefix(p) => p.as_str(),
    };
    match guard.denied(base, needed) {
        None => Ok(Some(raw.to_string())),
        Some(_) => Err(ErrorData::invalid_params(
            format!(
                "身份无权：当前身份 {user} 对 scope {base} 没有 {} 权限",
                needed.as_str()
            ),
            None,
        )),
    }
}

/// 行级入口：对行的 scope 判所需角色（超管与无身份恒放行）。
pub(crate) fn authorize_row(
    guard: &ScopeGuard,
    id: &str,
    scope: &str,
    needed: Role,
) -> Result<(), ErrorData> {
    match guard.denied(scope, needed) {
        None => Ok(()),
        Some(_) => Err(ErrorData::invalid_params(
            format!(
                "身份无权：当前身份 {} 没有 scope {scope} 的 {} 权限，记忆 {id} 不可访问",
                guard.user().unwrap_or_default(),
                needed.as_str()
            ),
            None,
        )),
    }
}
