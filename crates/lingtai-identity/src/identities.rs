//! token 身份表：静态 bootstrap 源与 users 表 DB 源的两源解析单点
//! （store 访问经 lingtai-store 窄视图）。

use lingtai_store::Store;

use crate::context::AuthContext;
use crate::credentials::{constant_time_eq, sha256_hex};

/// 单 token 快捷方式（`[server] auth_token`）映射的固定用户名：
/// 持该 token 即超管 "default"。
pub const SUPER_USER: &str = "default";

/// username 白名单（carried MUST）：`^[a-z0-9][a-z0-9_-]{0,31}$`
/// ——小写字母/数字开头，可含连字符与下划线，至多 32 字符。禁冒号
/// （scope 定界符 `personal:<user>` 的注入面）、空格/控制字符、大写、
/// 非 ASCII、点（token 白名单允许点，username 不允许——身份名与凭证
/// 字符集刻意分离）。`personal:<user>` scope 解析与 `human:<user>`
/// 审计消费前在此收口。
pub fn valid_username(u: &str) -> bool {
    let mut chars = u.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit() => {}
        _ => return false,
    }
    let mut len = 1usize;
    for c in chars {
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
            return false;
        }
        len += 1;
        if len > 32 {
            return false;
        }
    }
    true
}

/// token 身份表（中间件状态）：**两源**——静态表（bootstrap token）与
/// users 表 DB 身份源。静态表恒 ≤1 行（bootstrap `[server] auth_token`
/// → 超管 "default"；`[auth] tokens` 多用户静态表已随配置段移除而退役
/// ——多用户身份一律走 users 表）。空静态表且无 DB 源 = deny-all
/// （空 token 兜底语义沿用）。
#[derive(Clone)]
pub struct AuthIdentities {
    /// (token, username)，按 token 字典序定型（比较序不随构造漂移）。
    entries: Vec<(String, String)>,
    /// DB 身份源（users 表）：每请求 sha256 → 等值查（disabled 过滤）
    /// → `AuthContext{user, is_admin}`。None = 纯静态表形态（单 token
    /// 兼容路径——零 DB 依赖，行为零漂移）。
    store: Option<Store>,
    /// LDAP login 免鉴权放行位：`[auth.ldap]` 已配置 = true——生产由
    /// 组合根装配传入（ldap 段在场同源开），测试经
    /// [`Self::with_ldap_login`] 注入。false = 未配置（现状零漂移：
    /// 中间件对 `POST /api/auth/login` 出 404，能力不暴露）。
    pub ldap_login_open: bool,
    /// 登录 cookie Secure 位：`[server] cookie_secure = true` 时组合根
    /// 装配经 [`Self::with_cookie_secure`] 开——`?token=` 换发流（中间件
    /// 直读）与 `/login` 表单流（挂载面闭包经 [`Self::cookie_secure`]
    /// 捕获）同吃。缺省 false = cookie 串逐字节不变（零漂移）。
    pub cookie_secure: bool,
    /// JWT 验签密钥（第五通道）：`[auth.oauth]` 在场时由组合根装配面
    /// 填 `signing_key` 字节——**在场性 = oauth 在场性**（auth_mw 的
    /// Bearer JWT 判定与 `/mcp` 无凭证挑战头两处同源消费该语义）。
    /// None = oauth 未配（JWT 通道不激活，三段 Bearer 落回既有 401，
    /// 零漂移）。密钥值不进 Debug 输出（凭证卫生，同 entries 脱敏口径）。
    pub jwt_key: Option<Vec<u8>>,
}

/// 手写 Debug（凭证卫生）：token 值**不进 Debug 输出**（旧 derive
/// 会把静态表 token 整串打进测试失败信息）——只打枚数与形态概要。
impl std::fmt::Debug for AuthIdentities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthIdentities")
            .field(
                "entries",
                &format_args!("<{} 枚（token 值已脱敏）>", self.entries.len()),
            )
            .field("store", &self.store.is_some())
            .finish()
    }
}

impl AuthIdentities {
    /// 单 token 快捷形态：`[server] auth_token` → 超管
    /// [`SUPER_USER`]。空串入参 = 空表 deny-all（启动侧已对空串明确
    /// 报错；此处防御位沿用 `usable` 语义，绝不因空串放行）。
    pub fn single_super(token: String) -> Self {
        if token.is_empty() {
            return Self {
                entries: Vec::new(),
                store: None,
                ldap_login_open: false,
                cookie_secure: false,
                jwt_key: None,
            };
        }
        Self {
            entries: vec![(token, SUPER_USER.to_string())],
            store: None,
            ldap_login_open: false,
            cookie_secure: false,
            jwt_key: None,
        }
    }

    /// **生产形态**：bootstrap token（恒超管 "default"，常量时间比较
    /// 照旧）+ users 表 DB 身份源（sha256 等值查）。两源同 token 撞值
    /// 时认证以 bootstrap 优先（组合根启动侧探测并 warn——2^256 理论
    /// 不可达）。
    ///
    /// （`[auth] tokens` 多用户静态表构造 `multi` 已随夹具迁移退役
    /// ——多用户身份唯一供给路径是 `POST /api/users` 建号。）
    pub fn db_backed(bootstrap: Option<String>, store: Store) -> Self {
        let mut ids = bootstrap.map_or_else(
            || Self {
                entries: Vec::new(),
                store: None,
                ldap_login_open: false,
                cookie_secure: false,
                jwt_key: None,
            },
            Self::single_super,
        );
        ids.store = Some(store);
        ids
    }

    /// 开 LDAP login 免鉴权放行位（链式）：`[auth.ldap]` 在场时组合根
    /// 装配调用（测试同源注入）——中间件据此放行 POST
    /// `/api/auth/login` 与 POST `/login`。缺省关（未配置 = 现状零漂移）。
    pub fn with_ldap_login(mut self) -> Self {
        self.ldap_login_open = true;
        self
    }

    /// 开登录 cookie Secure 位（链式）：`[server] cookie_secure = true`
    /// 时组合根装配调用（测试经装配面同源注入）。缺省关（cookie 串不含
    /// Secure，零漂移）。
    pub fn with_cookie_secure(mut self, secure: bool) -> Self {
        self.cookie_secure = secure;
        self
    }

    /// 登录 cookie Secure 位读数：挂载面为 `/login` 表单流取值——表单
    /// handler 的状态面是 `AppState`，而 cookie 配置单源在本身份表
    /// （`?token=` 换发流由中间件直读同字段）。
    pub fn cookie_secure(&self) -> bool {
        self.cookie_secure
    }

    /// 静态表解析（bootstrap）：**全表比较完**才出结论（恒时纪律——
    /// 不提前退出，比较次数只随表长变化，不泄露命中的是哪枚 token）。
    /// 空表恒 None；命中恒超管（静态表现仅 bootstrap 行——多用户的
    /// 超管语义在 users 表 `is_admin`）。
    fn resolve_static(&self, presented: &str) -> Option<AuthContext> {
        let mut matched: Option<&str> = None;
        for (token, user) in &self.entries {
            // 比较恒先算（命中后继续比完余表——`hit` 变量不短路）
            let hit = constant_time_eq(presented.as_bytes(), token.as_bytes());
            if hit && matched.is_none() {
                matched = Some(user.as_str());
            }
        }
        matched.map(|user| AuthContext {
            user: user.to_string(),
            is_super: true,
        })
    }

    /// 呈递 token → 身份（两源）：① 静态表（bootstrap）恒时全表比较
    /// ——bootstrap 命中即超管 "default"（双源撞值时优先，见
    /// [`AuthIdentities::db_backed`]）；② 未命中且带 DB 身份源 →
    /// `sha256(token)` 对 users 表等值查（`disabled_at IS NULL` 过滤
    /// ——禁用即凭证失效；高熵 token 的哈希等值查表即安全查表）。
    /// 读库失败 **fail-closed**（按未命中处理 → 401，error 日志留痕）。
    ///
    /// 空 token 早退：空/非空不是秘密（长度本就折叠进恒时比较的累加
    /// 器，同口径纪律），且空串不可能命中任何源——早退省掉无凭证请求
    /// 三通道各一次的 `sha256("")` users 表等值探测；非空 token 的比较
    /// 路径不变，不损恒时纪律。
    pub async fn resolve(&self, presented: &str) -> Option<AuthContext> {
        if presented.is_empty() {
            return None;
        }
        if let Some(ctx) = self.resolve_static(presented) {
            return Some(ctx);
        }
        let store = self.store.as_ref()?;
        let hash = sha256_hex(presented);
        match store.users().find_user_by_token_hash(&hash).await {
            Ok(Some(u)) => Some(AuthContext {
                user: u.username,
                is_super: u.is_admin,
            }),
            Ok(None) => None,
            Err(e) => {
                tracing::error!(error = %e, "users 表认证查询失败：fail-closed 按未命中处理");
                None
            }
        }
    }

    /// 一次性登录码兑换（#20 换发流，段① 消费）：码行（未用未过期——
    /// store 条件 UPDATE 单赢）→ 换发三件套（user / cookie 值 / cookie
    /// Path 限定）。未命中 / 已用 / 过期 / 无 DB 身份源 → None（三态对
    /// 调用方同形——不泄漏存在性）；store 读失败 fail-closed 按 None
    /// （认证面同款纪律）。兑换成功顺手落 `user.login_code_used` 审计
    /// （warn 旁路——主操作已提交）。禁用用户的老码在段② cookie 兑换时
    /// 自然失权（token 解析过滤 disabled），此处不再判。
    pub async fn consume_login_code(
        &self,
        code: &str,
    ) -> Option<lingtai_store::backend::LoginCodeRow> {
        if code.is_empty() {
            return None;
        }
        let store = self.store.as_ref()?;
        let row = match store.login_codes().consume_login_code(code).await {
            Ok(Some(row)) => row,
            Ok(None) => return None,
            Err(e) => {
                tracing::error!(error = %e, "login_codes 兑换查询失败：fail-closed 按未命中处理");
                return None;
            }
        };
        let e = lingtai_types::model::NewEvent {
            kind: crate::login::USER_EVENT_LOGIN_CODE_USED.into(),
            actor: format!("human:{}", row.user),
            payload: serde_json::json!({ "username": row.user }),
        };
        if let Err(err) = store.events().append_event(&e).await {
            tracing::warn!(error = %err, "login_code_used 审计落库失败（兑换已提交）");
        }
        Some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 三用户 DB 身份源夹具（替代旧 `multi` 静态表）：alice/bob 普通行
    /// 与 root（is_admin）行直落 users 表——单元测试没有 router 面，
    /// DAO 即生产写入面（集成面的 `create_user_via_api` 走 HTTP 同链路）。
    async fn m9_ids() -> AuthIdentities {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::from_arc(std::sync::Arc::new(
            lingtai_store::sqlite::SqliteStore::open(&dir.path().join("ids.db")).unwrap(),
        ));
        std::mem::forget(dir); // sqlite 连接存活期覆盖目录
        for (name, token, is_admin) in [
            ("alice", "tok-alice", false),
            ("bob", "tok-bob", false),
            ("root", "tok-root", true),
        ] {
            store
                .users()
                .create_user(name, &sha256_hex(token), is_admin, None)
                .await
                .unwrap();
        }
        AuthIdentities::db_backed(None, store)
    }

    /// 多 token 各自解析出用户；is_admin 行 → 超管；未知/空/前缀 → None。
    /// （身份源 = users 表；空串断言同时锁定 resolve 的空 token 早退。）
    #[tokio::test]
    async fn identities_resolve_user_and_super_flag() {
        let ids = m9_ids().await;
        // 普通 token → 对应用户，非超管
        assert_eq!(
            ids.resolve("tok-alice").await,
            Some(AuthContext {
                user: "alice".into(),
                is_super: false
            })
        );
        assert_eq!(
            ids.resolve("tok-bob").await,
            Some(AuthContext {
                user: "bob".into(),
                is_super: false
            })
        );
        // is_admin 行 → 超管
        assert_eq!(
            ids.resolve("tok-root").await,
            Some(AuthContext {
                user: "root".into(),
                is_super: true
            })
        );
        // 未配置 token / 空串 / 前缀截断 / 末位追加 → None
        assert_eq!(ids.resolve("tok-carol").await, None);
        assert_eq!(ids.resolve("").await, None);
        assert_eq!(ids.resolve("tok-alic").await, None);
        assert_eq!(ids.resolve("tok-aliceX").await, None);
    }

    /// 单 token 快捷方式（`[server] auth_token`）：映射超管 "default"；
    /// 空串入参 = 空表 deny-all（启动侧已报错，防御位）。
    #[tokio::test]
    async fn single_super_maps_default_and_empty_denies_all() {
        let ids = AuthIdentities::single_super("tok-m8".into());
        assert_eq!(
            ids.resolve("tok-m8").await,
            Some(AuthContext {
                user: "default".into(),
                is_super: true
            })
        );
        assert_eq!(ids.resolve("tok-m9").await, None);
        // 空串兜底（`usable` 语义延续：绝不因空串放行）
        let ids = AuthIdentities::single_super(String::new());
        assert_eq!(ids.resolve("").await, None);
        assert_eq!(ids.resolve("x").await, None);
    }

    /// 空 token 早退：即便 users 表存在 token_hash 恰为 `sha256("")`
    /// 的行（生产不可达——token 服务端生成恒 64 hex；此处 DAO 直造最坏
    /// 态），空呈递也必须 None——早退把「空 token 永不认证」收成与库
    /// 内容无关的不变量，顺带省掉无凭证请求的 DB 探测。
    #[tokio::test]
    async fn empty_presented_token_never_authenticates_even_against_crafted_hash_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::from_arc(std::sync::Arc::new(
            lingtai_store::sqlite::SqliteStore::open(&dir.path().join("empty.db")).unwrap(),
        ));
        std::mem::forget(dir); // sqlite 连接存活期覆盖目录
        store
            .users()
            .create_user("empty-hash", &sha256_hex(""), false, None)
            .await
            .unwrap();
        let ids = AuthIdentities::db_backed(None, store);
        assert_eq!(ids.resolve("").await, None, "空呈递恒拒（早退，不触库）");
        // 非空呈递照常走 DB 路（早退只收空串分支，比较路径不变）
        assert_eq!(ids.resolve("x").await, None);
    }
}
