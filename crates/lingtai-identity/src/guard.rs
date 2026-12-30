//! scope 授权门：role_for 五层序纯函数 + ScopeGuard 三快照单请求判定
//! + 管理面权限门与 403 响应组装。

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::context::AuthContext;

/// 403 越权响应：已认证但身份对该 scope 不具所需角色。仅多用户模式
/// 可达——单 token 模式恒超管，无 403 面。响应体与 401 同形（REST
/// JSON 错误面）：`{"error": "forbidden for scope <scope> as <role-needed>"}`。
pub fn forbidden(scope: &str, role_needed: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(serde_json::json!({
            "error": format!("forbidden for scope {scope} as {role_needed}")
        })),
    )
        .into_response()
}

/// scope 角色判定（全矩阵五层序；执行面全 handler 消费）：
///
/// 1. **超管旁路**：`is_super` 恒 [`Role::Admin`]（任何 scope、任何 ACL
///    数据——显式行也不降权）；
/// 2. **显式行覆盖默认**：`(scope, auth.user)` 精确命中的 ACL 行直接生效
///    （提权/降权/跨 personal 分享皆可；行 > 成员 > 档位，显式行优先
///    保留）；
/// 3. **成员默认子树继承**：scope 落在本人任一成员根 `team:<name>` 子树
///    内（精确或冒号后继）→ 成员行角色——继承语义从成员关系来；
/// 4. **personal 判主**（spec §A1-2）：三段子 scope
///    `personal:<owner>:<project>` 归首段 owner——本人 admin、他人 None
///    （私有，口径不变）；
/// 5. **private 兜底 / internal reader**：两段根 ∈ private 根集合 →
///    None；其余共享 scope 已认证 Reader（internal 兜底 = 现状零漂移）。
///    private 兜底只作用非 personal——personal 私有由第 4 层判主，不叠
///    档位。
///
/// 纯函数（无 IO）：调用方先取三份快照（ACL / 本人成员行 / private 根
/// 集合——[`lingtai_store::backend::StoreBackend::list_acl`] /
/// [`lingtai_store::backend::StoreBackend::list_team_members`] /
/// [`lingtai_store::backend::StoreBackend::list_scope_meta`]）再判定；
/// 单 token 兼容态恒走 1（表空 + 超管全权 = 现状零漂移）。
///
/// 放置裁定：lingtai-identity——判定输入 [`AuthContext`] 是身份域产物，
/// 数据形态（[`Role`]/[`AclRow`]）在 lingtai-store；REST/UI 消费面经
/// serve 的 auth 模块 re-export 消费。
pub fn role_for(
    auth: &AuthContext,
    scope: &str,
    acl: &[lingtai_store::backend::AclRow],
    memberships: &[lingtai_store::backend::TeamMemberRow],
    private_roots: &[String],
) -> lingtai_store::backend::Role {
    use lingtai_store::backend::{Role, two_seg_root};
    if auth.is_super {
        return Role::Admin;
    }
    if let Some(row) = acl.iter().find(|r| r.scope == scope && r.user == auth.user) {
        return row.role;
    }
    // 成员默认（spec §2.1 第 3 层）：scope 落在本人任一成员根子树内
    // → 成员角色（子树继承；继承语义从成员关系来）
    if let Some(m) = memberships.iter().find(|m| {
        m.user == auth.user && (scope == m.team || scope.starts_with(&format!("{}:", m.team)))
    }) {
        return m.role;
    }
    // 三段子 scope personal:<owner>:<project> 归首段 owner
    // ——本人 admin、他人 None（口径不变，spec §A1-2）
    match scope
        .strip_prefix("personal:")
        .and_then(|rest| rest.split(':').next())
    {
        Some(user) if user == auth.user => Role::Admin,
        Some(_) => Role::None,
        // private 根兜底 None；其余共享 scope 已认证 reader
        // （internal 兜底 = 现状零漂移，spec §2.1 第 5 层）
        None => {
            if private_roots.iter().any(|r| *r == two_seg_root(scope)) {
                Role::None
            } else {
                Role::Reader
            }
        }
    }
}

/// ACL 管理权限门（v1 简化——**仅超管**可管 ACL；scope-admin 管 ACL 留
/// 完整版）。无鉴权模式（无身份注入）= 信任态放行（与既有端点同口径）；
/// 鉴权模式非超管 → 403（[`forbidden`] 形状）。
pub fn acl_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "acl")
}

/// 用户账号管理权限门（**仅超管**可管 users——同
/// [`acl_management_denied`] 的 v1 简化口径）。无鉴权模式 = 信任态放行；
/// 鉴权模式非超管 → 403。
pub fn user_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "users")
}

/// 团队成员管理权限门（**仅超管**可管 team_members 名单——名单是授权
/// 数据，决定 team:<name> 子树的可见主体；同 [`acl_management_denied`]
/// 的 v1 简化口径）。无鉴权模式 = 信任态放行；鉴权模式非超管 → 403
/// （face="teams"）。
pub fn team_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "teams")
}

/// scope_meta 档位管理权限门（**仅超管**可设共享 scope 根档位——档位
/// 决定共享子树的可见面，天花板四收口的写入面；同
/// [`acl_management_denied`] 的 v1 简化口径）。无鉴权模式 = 信任态放行；
/// 鉴权模式非超管 → 403（face="scope-meta"）。
pub fn scope_meta_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "scope-meta")
}

/// 项目实体管理权限门（**仅超管**可管项目——项目的档位与归属决定
/// `project:<slug>` 子树的可见面，同 [`acl_management_denied`] 的 v1
/// 简化口径）。无鉴权模式 = 信任态放行；鉴权模式非超管 → 403
/// （face="projects"）。
pub fn project_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "projects")
}

/// 审计浏览权限门（R8-C/M115）：治理呈现面全量 payload 的读门
/// ——**仅超管**可读（Langfuse audit log 同态）；无鉴权模式 = 信任态
/// 放行；其余 403（face="audit"）。
pub fn audit_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "audit")
}

/// 系统观测权限门（R8-F/M118）：`/api/system/*` 配置脱敏视图与
/// 备份快照清单的读门——**仅超管**可读（敏感面：配置拓扑虽经白名单
/// 投影，泄漏面仍按超管口径收口）；无鉴权模式 = 信任态放行；其余
/// 403（face="system"）。
pub fn system_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "system")
}

/// Webhook 订阅管理权限门（**仅超管**可管订阅——订阅是出站投递的授权数据，
/// 同 [`acl_management_denied`] 的 v1 简化口径）。无鉴权模式 = 信任态放行；
/// 鉴权模式非超管 → 403（face="webhooks"）。
pub fn webhook_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "webhooks")
}

/// 库级导出下载权限门（**仅超管**可下载全库导出）。无鉴权模式 = 信任态
/// 放行；鉴权模式非超管 → 403（face="export"）。
pub fn export_management_denied(auth: Option<&AuthContext>) -> Option<Response> {
    management_denied(auth, "export")
}

/// 管理面权限门公共底座：无身份（无鉴权信任态）放行；超管放行；其余 403
/// （`{"error":"forbidden for scope <面> as admin"}`——与 scope ACL 的
/// 403 形状同源）。
fn management_denied(auth: Option<&AuthContext>, face: &str) -> Option<Response> {
    if is_privileged(auth) {
        None
    } else {
        Some(forbidden(face, "admin"))
    }
}

/// 信任态判定（管理面与底账跨用户读写面共用的口径）：无身份（无鉴权
/// 信任态）或超管 → true；普通用户 → false。
pub fn is_privileged(auth: Option<&AuthContext>) -> bool {
    auth.is_none_or(|ctx| ctx.is_super)
}

/// 越权事实：scope + 所需角色——REST 面 [`Denial::rest`] JSON 403，
/// UI 面由消费方以同源数据组 HTML 403 页（同判不同皮）。
pub struct Denial {
    /// 被拒的目标 scope（403 体/页回显）。
    pub scope: String,
    /// 该操作所需的最低角色。
    pub needed: lingtai_store::backend::Role,
}

impl Denial {
    /// REST 403 响应（`{"error": "forbidden for scope <s> as <role>"}`）。
    pub fn rest(&self) -> Response {
        forbidden(&self.scope, self.needed.as_str())
    }
}

/// 单请求授权门：构造时取**一次**三份快照（ACL 全量 + 本人成员行 +
/// private 根集合），请求内逐 scope 判定复用同一快照（upsert 等多
/// scope 检查不重复拉表）；超管跳过快照（[`role_for`] 恒 admin，省
/// IO——单 token 兼容态零额外开销）。
///
/// 快照口径（审查移交硬要求）：成员行**按请求者本人过滤**——
/// [`lingtai_store::backend::ScopeView::is_visible`] 的成员通道不查
/// user，快照必须已是本人行，否则普通用户会经他人成员根越权可见；
/// private 根集合取 `visibility == Private` 行的 scope（两段根全形，
/// 写侧契约收口）。
///
/// 判定语义全部委托 [`role_for`]（五层序全矩阵）；无鉴权模式（无身份
/// 注入，`identities = None`）恒放行——现状零漂移。actor 审计：
/// [`ScopeGuard::actor`] 有身份返回 `human:<user>`，无鉴权态返回 None
/// 由调用方回退既有来源（`x-lingtai-actor` 头 / UI 表单字段 / 固定
/// actor）。
pub struct ScopeGuard {
    auth: Option<AuthContext>,
    acl: Vec<lingtai_store::backend::AclRow>,
    /// 本人成员行快照：成员默认子树继承输入——按请求者过滤后的行。
    memberships: Vec<lingtai_store::backend::TeamMemberRow>,
    /// private 根集合快照：档位收紧输入（两段根全形）。
    private_roots: Vec<String>,
}

impl ScopeGuard {
    /// 无鉴权信任态（无身份注入）：一切 [`ScopeGuard::denied`] 判定放行。
    pub fn trusted() -> Self {
        Self {
            auth: None,
            acl: Vec::new(),
            memberships: Vec::new(),
            private_roots: Vec::new(),
        }
    }

    /// 从请求身份构造：`auth = None`（无鉴权）→ 信任态；超管 → 空快照
    /// （恒旁路）；普通用户 → 取三份快照一次（list_acl + list_team_members
    /// 按本人过滤 + list_scope_meta 过滤 private——与既有 list_acl 快照
    /// 复用模式同构）。store 访问经 lingtai-store 窄视图（acl 视图）。
    pub async fn for_identity(
        store: lingtai_store::Store,
        auth: Option<AuthContext>,
    ) -> anyhow::Result<Self> {
        use lingtai_store::backend::Visibility;
        match auth {
            None => Ok(Self::trusted()),
            Some(ctx) if ctx.is_super => Ok(Self {
                auth: Some(ctx),
                acl: Vec::new(),
                memberships: Vec::new(),
                private_roots: Vec::new(),
            }),
            Some(ctx) => {
                // 三快照一次取值；成员行按本人过滤（硬要求——
                // is_visible 成员通道不查 user，过滤必须在快照构造收口）
                let acl = store.acl().list_acl().await?;
                let memberships = store
                    .acl()
                    .list_team_members()
                    .await?
                    .into_iter()
                    .filter(|m| m.user == ctx.user)
                    .collect();
                let private_roots = store
                    .acl()
                    .list_scope_meta()
                    .await?
                    .into_iter()
                    .filter(|r| r.visibility == Visibility::Private)
                    .map(|r| r.scope)
                    .collect();
                Ok(Self {
                    auth: Some(ctx),
                    acl,
                    memberships,
                    private_roots,
                })
            }
        }
    }

    /// 请求者对 scope 的有效角色——与 [`Self::denied`] 同一份快照、同一个
    /// [`role_for`]（读面随行下发的角色位据此算，前端不复制判定）；无鉴权
    /// 信任态恒 Admin（与 `denied` 的恒放行同口径）。
    pub fn effective_role(&self, scope: &str) -> lingtai_store::backend::Role {
        let Some(ctx) = self.auth.as_ref() else {
            return lingtai_store::backend::Role::Admin;
        };
        role_for(
            ctx,
            scope,
            &self.acl,
            &self.memberships,
            &self.private_roots,
        )
    }

    /// 判定：角色不足 → [`Denial`]（Some）；足够或无鉴权态 → None。
    /// 所需角色按 [`lingtai_store::backend::Role`] 偏序（None < Reader
    /// < Writer < Admin）以 `>=` 比较。
    pub fn denied(&self, scope: &str, needed: lingtai_store::backend::Role) -> Option<Denial> {
        self.auth.as_ref()?; // 无鉴权态恒放行
        if self.effective_role(scope) >= needed {
            None
        } else {
            Some(Denial {
                scope: scope.to_string(),
                needed,
            })
        }
    }

    /// 审计 actor：有身份 → `human:<user>`（真实身份以 token 解析为准
    /// ——`x-lingtai-actor` 头/UI 表单字段在身份模式下不可用，防伪造）；
    /// 无鉴权态 → None（调用方回退既有显示名来源）。
    pub fn actor(&self) -> Option<String> {
        self.auth.as_ref().map(|c| format!("human:{}", c.user))
    }

    /// 信任态（无鉴权）或超管——跨用户读写底账的放行口径，与
    /// [`is_privileged`] 同源。
    pub fn is_privileged(&self) -> bool {
        is_privileged(self.auth.as_ref())
    }

    /// 身份用户名（无鉴权态 None）——capture/embed-backfill 等无 scope
    /// 参数的系统级写以 `personal:<user>` 为门（裁定见 README 治理节）。
    pub fn user(&self) -> Option<&str> {
        self.auth.as_ref().map(|c| c.user.as_str())
    }

    /// 无 scope 参数请求的生效落点：有身份 → 本人 `personal:<user>`
    /// （「无 scope = 本人的库」——save/upsert/index 免配 `--scope` 即落
    /// 本人库；单 token 身份恰为 "default" → personal:default，行为
    /// 不变）；无鉴权态 → None（调用方沿用服务器缺省
    /// `personal:default`/配置值——现状零漂移）。
    pub fn personal_default(&self) -> Option<String> {
        self.auth.as_ref().map(|c| format!("personal:{}", c.user))
    }

    /// 行级可见性视图（三快照直传）：**普通用户** → 其 user + 本请求已取
    /// 的三快照（ACL / 本人成员行 / private 根集合——复用同一份，与
    /// [`ScopeGuard::denied`] 判定同源同快照，不重复拉表）；**超管 →
    /// None**（谓词=全可见，与 [`role_for`] 的超管旁路同口径）；
    /// **无鉴权态 → None**（现状零漂移）。消费方：跨库列表的 SQL 谓词
    /// 版（`list_memories_ranged` 传 view）与跨库检索的融合后内存谓词版
    /// （`hybrid_search_visible`）——语义一致。
    pub fn scope_view(&self) -> Option<lingtai_store::backend::ScopeView> {
        let ctx = self.auth.as_ref()?;
        if ctx.is_super {
            return None;
        }
        // 成员/档位通道输入 = 构造时按本人过滤的成员行快照与 private
        // 根集合（接真：不重复拉表）
        Some(lingtai_store::backend::ScopeView::new(
            ctx.user.clone(),
            self.acl.clone(),
            self.memberships.clone(),
            self.private_roots.clone(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 403 语义（响应体形状；矩阵执行在消费面） ----

    #[tokio::test]
    async fn forbidden_response_shape() {
        let resp = forbidden("personal:bob", "writer");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"error": "forbidden for scope personal:bob as writer"})
        );
    }

    // ---- role_for 全矩阵 ----

    use lingtai_store::backend::{AclRow, Role};

    fn ctx(user: &str, is_super: bool) -> AuthContext {
        AuthContext {
            user: user.into(),
            is_super,
        }
    }

    fn row(scope: &str, user: &str, role: Role) -> AclRow {
        AclRow {
            scope: scope.into(),
            user: user.into(),
            role,
        }
    }

    /// role_for 全矩阵：超管恒 admin（显式行也不降权）；显式行覆盖默认；
    /// 无行默认——personal:<user> 仅本人 admin 其余 None；team:*（及其余
    /// 非 personal 前缀共享 scope）已认证 reader。
    #[test]
    fn role_for_full_matrix() {
        let empty: Vec<AclRow> = vec![];

        // 超管旁路：任何 scope、任何 ACL 数据恒 admin
        for scope in ["personal:alice", "personal:bob", "team:eng", "global:x"] {
            assert_eq!(
                role_for(&ctx("root", true), scope, &empty, &[], &[]),
                Role::Admin,
                "超管对 {scope} 恒 admin（无行）"
            );
        }
        assert_eq!(
            role_for(
                &ctx("root", true),
                "personal:root",
                &[row("personal:root", "root", Role::Reader)],
                &[],
                &[]
            ),
            Role::Admin,
            "超管旁路显式行（不被降权）"
        );

        // personal 无行：仅本人 admin，其余 None（私有）
        assert_eq!(
            role_for(&ctx("alice", false), "personal:alice", &empty, &[], &[]),
            Role::Admin
        );
        assert_eq!(
            role_for(&ctx("bob", false), "personal:alice", &empty, &[], &[]),
            Role::None,
            "他人 personal scope 无行 → 无任何权限"
        );

        // 项目打标（spec §A1-2）——三段子 scope personal:<owner>:<project>
        // 归首段 owner：本人 admin、他人 None（两段语义沿首段自然保持）
        assert_eq!(
            role_for(
                &ctx("alice", false),
                "personal:alice:lingtai",
                &empty,
                &[],
                &[]
            ),
            Role::Admin,
            "本人项目子 scope → admin（首段 == 本人）"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "personal:alice:lingtai",
                &empty,
                &[],
                &[]
            ),
            Role::None,
            "他人项目子 scope 无行 → None"
        );

        // team 无行：已认证 reader
        assert_eq!(
            role_for(&ctx("bob", false), "team:eng", &empty, &[], &[]),
            Role::Reader
        );
        // 非 personal 前缀的其余共享 scope 同 team 口径（已认证 reader）
        assert_eq!(
            role_for(&ctx("bob", false), "global:x", &empty, &[], &[]),
            Role::Reader
        );

        // 显式行覆盖默认（三向）：提权 / 降权 / 跨 personal 授权
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[row("team:eng", "bob", Role::Writer)],
                &[],
                &[]
            ),
            Role::Writer,
            "team 提权 writer"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[row("team:eng", "bob", Role::Admin)],
                &[],
                &[]
            ),
            Role::Admin,
            "team 提权 admin"
        );
        assert_eq!(
            role_for(
                &ctx("alice", false),
                "personal:alice",
                &[row("personal:alice", "alice", Role::Reader)],
                &[],
                &[]
            ),
            Role::Reader,
            "显式行可降权本人（覆盖 personal 默认 admin）"
        );
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "personal:alice",
                &[row("personal:alice", "bob", Role::Reader)],
                &[],
                &[]
            ),
            Role::Reader,
            "personal scope 可显式分享（默认 None 被行覆盖）"
        );

        // 行只对 (scope, user) 精确命中生效：他人行/他 scope 行不影响
        assert_eq!(
            role_for(
                &ctx("bob", false),
                "team:eng",
                &[
                    row("team:ops", "bob", Role::Admin),
                    row("team:eng", "alice", Role::Admin),
                ],
                &[],
                &[]
            ),
            Role::Reader,
            "非本 (scope,user) 的行不参与判定"
        );

        // 角色序（执行面以 >= 判定）：None < Reader < Writer < Admin
        assert!(Role::None < Role::Reader);
        assert!(Role::Reader < Role::Writer);
        assert!(Role::Writer < Role::Admin);
    }

    /// 单 token 快捷方式的 "default" 用户：personal:default 本人 admin、
    /// 其余 personal 无权——但该模式恒超管，实际走旁路。
    #[tokio::test]
    async fn role_for_single_token_default_user() {
        const TOKEN: &str = "sekret-token-m8";
        let ids = crate::AuthIdentities::single_super(TOKEN.into());
        let ctx = ids.resolve(TOKEN).await.unwrap();
        assert!(ctx.is_super);
        assert_eq!(
            role_for(&ctx, "personal:default", &[], &[], &[]),
            Role::Admin
        );
    }

    /// 有效角色与 denied 同一份快照、同一个 role_for：成员 Writer 对成员根子树是
    /// Writer（writer 面放、admin 面拒）；本人的 personal 行 Admin、他人的 None；
    /// 无鉴权信任态恒 Admin 且恒放行；超管恒 Admin。
    #[test]
    fn effective_role_shares_the_denied_snapshot() {
        let guard = ScopeGuard {
            auth: Some(ctx("carol", false)),
            acl: Vec::new(),
            memberships: vec![lingtai_store::backend::TeamMemberRow {
                team: "team:eng".into(),
                user: "carol".into(),
                role: Role::Writer,
                created_at: String::new(),
                modified_at: String::new(),
            }],
            private_roots: Vec::new(),
        };
        assert_eq!(guard.effective_role("team:eng"), Role::Writer);
        assert_eq!(guard.effective_role("team:eng:lingtai"), Role::Writer);
        assert!(guard.denied("team:eng", Role::Writer).is_none());
        assert_eq!(
            guard.denied("team:eng", Role::Admin).map(|d| d.needed),
            Some(Role::Admin)
        );
        assert_eq!(guard.effective_role("personal:carol"), Role::Admin);
        assert_eq!(guard.effective_role("personal:alice"), Role::None);
        assert!(guard.denied("personal:alice", Role::Reader).is_some());

        let trusted = ScopeGuard::trusted();
        assert_eq!(trusted.effective_role("personal:alice"), Role::Admin);
        assert!(trusted.denied("personal:alice", Role::Admin).is_none());

        let super_ = ScopeGuard {
            auth: Some(ctx("root", true)),
            acl: Vec::new(),
            memberships: Vec::new(),
            private_roots: Vec::new(),
        };
        assert_eq!(super_.effective_role("personal:alice"), Role::Admin);
        assert!(super_.denied("team:eng", Role::Admin).is_none());
    }

    /// webhooks / export 两个管理面各答自己的面名（此前借用 users 族的门、正文写成了
    /// users）；超管与信任态放行。
    #[tokio::test]
    async fn webhook_and_export_management_gates_name_their_own_face() {
        async fn body_of(resp: Response) -> serde_json::Value {
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        }
        let pleb = ctx("bob", false);
        let resp = webhook_management_denied(Some(&pleb)).expect("普通用户 403");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            body_of(resp).await,
            serde_json::json!({"error": "forbidden for scope webhooks as admin"})
        );
        let resp = export_management_denied(Some(&pleb)).expect("普通用户 403");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            body_of(resp).await,
            serde_json::json!({"error": "forbidden for scope export as admin"})
        );
        let root = ctx("root", true);
        assert!(webhook_management_denied(Some(&root)).is_none(), "超管放行");
        assert!(export_management_denied(Some(&root)).is_none(), "超管放行");
        assert!(
            webhook_management_denied(None).is_none(),
            "无鉴权信任态放行"
        );
        assert!(export_management_denied(None).is_none(), "无鉴权信任态放行");
    }
}
