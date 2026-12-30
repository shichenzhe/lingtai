//! 身份域 crate：请求身份上下文（AuthContext / MCP 工具层 MemIdentity）、
//! token 身份表（AuthIdentities 两源解析）、凭证原语（token 生成 /
//! sha256 哈希 / 恒时比较）、JWT HS256 验签原语与 scope 授权门（role_for
//! 五层序 + ScopeGuard 三快照判定）；鉴权中间件 auth_mw（九段判定 →
//! AuthStep 显式有序链）与放行路径表 PUBLIC_PATHS（挂载/放行同源）；
//! OAuth AS（授权码 + PKCE + JWT 签发 + 五端点组，端点状态面 OAuthCtx
//! 由组合根装配——子路由 `with_state` 装填）；LDAP 登录（login_core
//! 六步管道 + LdapVerifier/Ldap3Verifier/LdapCfg/validate_ldap +
//! username 白名单与建号校验归位，状态面 LoginCtx 由组合根装配）。
//! REST/UI 登录传输壳驻 serve（组合根侧）。
//!
//! 五形态鉴权叠加关系（后者依赖前者）：
//! ```text
//! 无鉴权      = 不挂中间件
//! bootstrap token = 静态单超管
//! users 表    = token sha256 哈希查库
//! LDAP        = login 管道 JIT 入 users 表
//! MCP OAuth   = JWT 第五通道（AS 判登录态依赖前三）
//! ```

pub mod context;
pub mod credentials;
pub mod guard;
pub mod identities;
pub mod jwt;
pub mod ldap;
pub mod login;
pub mod login_throttle;
pub mod middleware;
pub mod oauth;

pub use context::{AuthContext, MemIdentity};
pub use credentials::{constant_time_eq, generate_user_token, sha256_hex};
pub use guard::{
    Denial, ScopeGuard, acl_management_denied, audit_management_denied, export_management_denied,
    forbidden, is_privileged, project_management_denied, role_for, scope_meta_management_denied,
    system_management_denied, team_management_denied, user_management_denied,
    webhook_management_denied,
};
pub use identities::{AuthIdentities, SUPER_USER, valid_username};
pub use jwt::{b64url_decode, hmac_sha256, verify_jwt};
pub use middleware::{
    AuthChainCtx, AuthStep, PUBLIC_PATHS, PublicPath, StepOutcome, auth_mw, bearer_token,
    cookie_token, default_chain, found_redirect, inject_identity, public_path, set_auth_cookie,
    x_lingtai_token,
};

#[cfg(test)]
mod tests {
    /// 本 crate 不渲染 HTML：同意页迁入静态工作台后，服务端最后一处 HTML
    /// 拼接已摘线——identity 只出 JSON 与重定向。针逐段拼接，防守卫自身
    /// 的字面量命中自己。
    #[test]
    fn crate_renders_no_html() {
        let needles = [
            concat!("response::H", "tml"),
            concat!("H", "tml("),
            concat!("text/", "html"),
            concat!("<!do", "ctype"),
            concat!("<ht", "ml"),
        ];
        let mut stack = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut scanned = 0;
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("src 可读").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                scanned += 1;
                let src = std::fs::read_to_string(&path).expect("源文件应为 UTF-8");
                for needle in needles {
                    assert!(
                        !src.contains(needle),
                        "{} 仍在拼 HTML：{needle:?}",
                        path.display()
                    );
                }
            }
        }
        assert!(scanned >= 10, "扫描面异常：仅 {scanned} 个源文件");
    }
}
