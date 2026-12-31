//! lingtai-server：axum REST（`/api`）+ 只读 UI（`/`、`/memories/{id}`）
//! + MCP streamable-http 挂载（`/mcp`，rmcp `StreamableHttpService`）
//! + 快照备份循环
//! + Token 鉴权中间件（`[server] auth_token` 配置时全端点鉴权，
//!   缺省关闭零旁路，见 [`auth`]；身份源迁库——bootstrap 超管 +
//!   users 表（sha256 等值查）双源，`[auth]` 配置段曾整体移除（出现即启动
//!   报错），后由 `[auth.ldap]` 复活为窄结构（
//!   仅允许 ldap 子键——空段仍走报错，未知键解析层即拒；配置面见
//!   [`AuthSection`]/[`LdapCfg`]，认证逻辑后续 task 接线），通过即注入
//!   [`auth::AuthContext`], 403 语义见 [`auth::forbidden`]）。
//!
//! 日志初始化（tracing_subscriber）在 CLI 侧完成，本 crate 只发事件不 init。

pub mod api;
pub mod auth;
pub mod backfill_sched;
pub mod backup;
pub mod dream_sched;
pub mod due_sched;
pub mod events_retention_sched;
pub mod governance;
pub mod i18n;
pub mod ingest_sched;
pub mod llm_settings;
pub mod login;
pub mod oauth;
pub mod purge;
pub mod rate_limit;
pub mod retention_sched;
pub mod ui;
pub mod webhook_sched;
pub mod webhooks;

// rust-i18n `t!` 宏展开引用 crate 根的 `_rust_i18n_t!`/`
// _rust_i18n_try_translate`，而两者由 `i18n!` 生成于调用点（crate::i18n）
// ——根部再导出闭环。
pub(crate) use i18n::_rust_i18n_t;
pub(crate) use i18n::_rust_i18n_try_translate;

mod config;
pub mod metrics;
pub mod monitor_sched;
mod run;
mod sched;
mod storage;

use std::sync::Arc;

use lingtai_mcp::MemServer;
use lingtai_memory::Lingtai;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

pub use config::{
    AuthSection, BackupCfg, DreamCfg, EntityGraphCfg, EventsRetentionCfg, IngestCfg, LlmCfg,
    McpCfg, MonitorCfg, PostgresCfg, ProspectiveCfg, RerankContext, RewriteRoads, SearchCfg,
    ServeConfig, ServerCfg, ServerRole, StorageCfg, TranscriptsCfg, TypeWeightsCfg, WebhookCfg,
    ingest_cfg_roots, role_name, validate_llm_timeouts, validate_monitor_floats,
};
pub use lingtai_identity::ldap::{self, LdapCfg};
pub use lingtai_identity::login_throttle;
pub use run::{log_llm_capabilities, run};
pub use storage::{StorageKind, log_storage_capabilities, open_lingtai};

/// 组装态：core 门面 + MCP 工具服务器（DirectBackend 直连）+ 写入门禁
/// （`[governance] require_approval` 编译后的匹配器；缺省空门 =
/// 恒 false 直通，见 [`governance`]）+ LDAP 验证器（
/// `[auth.ldap]` 装配产物，认证管道消费，见
/// [`ldap`]）。
pub struct AppState {
    pub lt: Arc<Lingtai>,
    pub mcp: MemServer,
    pub governance: governance::GovernanceGate,
    /// LDAP 身份源配置快照（`None` = `[auth.ldap]` 未配，
    /// 现状零漂移）。生产由 `run()` 从 `ServeConfig` 装填。
    pub ldap: Option<LdapCfg>,
    /// LDAP 验证器（生产 = [`ldap::Ldap3Verifier`]，`run()`
    /// 构造；测试注入口子——Task 4 认证管道单测填
    /// [`ldap::MockVerifier`]）。`None` = 未配 `[auth.ldap]`。
    pub ldap_verifier: Option<Arc<dyn ldap::LdapVerifier>>,
    /// 双限流器挂载栈：`rate_limit_per_min` / `rate_limit_anon_per_min`
    /// 任一 `> 0` 时 `run()` 装配；`None` = 双关——api `/api/*` 与
    /// `/mcp` 两面都不挂限流层（零头零行为，零漂移铁则）。见
    /// [`rate_limit`]。
    pub rate_limiter: Option<Arc<rate_limit::RateLimitStack>>,
    /// 认证失败节流器：进程内恒有实例；审计中间件仅在
    /// 鉴权开启时挂载（`auth_fail_audit_mw`，auth_mw 外层）。stats
    /// `auth.invalid_token_5m` 直读面。登录失败限流的运行态也挂在它
    /// 下面（`run()` 装配，配了 `[auth.ldap]` 才有）。
    pub auth_fail: Arc<rate_limit::AuthFailThrottle>,
    /// OAuth 运行态：`[auth.oauth]` 在场时 `run()` 装配
    /// （配置快照 + 身份表共享 + 授权码内存态，见 [`oauth::OAuthState`]）；
    /// `None` = 段缺席——AS 端点组整体不挂载（零漂移）。
    pub oauth: Option<Arc<oauth::OAuthState>>,
    /// `/metrics` 装配态（M98）：`[server] metrics_enabled`（缺省 true）
    /// 时 `run()` 调 [`metrics::install`] 装填（路由随之挂载）；`None` =
    /// 路由不挂载（404 形态）。
    pub metrics: Option<metrics::MetricsState>,
    /// 系统配置白名单视图（R8-F/M118）：`run()` 从 `ServeConfig`
    /// 一次性装填（`GET /api/system/config` 消费，见
    /// [`api::system::SystemConfigView`]——secrets 只存已配置布尔）。
    pub system_config: api::system::SystemConfigView,
}

impl Clone for AppState {
    fn clone(&self) -> Self {
        Self {
            lt: Arc::clone(&self.lt),
            mcp: MemServer {
                backend: Arc::clone(&self.mcp.backend),
                default_scope: self.mcp.default_scope.clone(),
                skills_supply: self.mcp.skills_supply,
            },
            governance: self.governance.clone(),
            ldap: self.ldap.clone(),
            ldap_verifier: self.ldap_verifier.clone(),
            rate_limiter: self.rate_limiter.clone(),
            auth_fail: Arc::clone(&self.auth_fail),
            oauth: self.oauth.clone(),
            metrics: self.metrics.clone(),
            system_config: self.system_config.clone(),
        }
    }
}

/// （spec O-6 零漂移）：rmcp 3.12 起 streamable-http 服务入口
/// 无条件校验 Host（`validate_dns_rebinding_headers`）——**缺 Host 头
/// 且 URI 无 authority 的请求直接 400**（0.6.4 无此校验，行为是 Host
/// 无关）。真 HTTP（hyper 恒合成 Host）不受影响，但 axum `oneshot`
/// 形态（测试 `req()` 助手）不带 Host——挂本中间件给无 Host 请求补
/// `Host: 127.0.0.1`，恢复 0.6.4 的接受语义（serve 面已
/// `disable_allowed_hosts`，补值仅过 rmcp 的解析闸；wire 不可见）。
async fn mcp_fill_missing_host(
    mut req: axum::http::Request<axum::body::Body>,
) -> axum::http::Request<axum::body::Body> {
    if req.headers().get(axum::http::header::HOST).is_none() && req.uri().authority().is_none() {
        req.headers_mut().insert(
            axum::http::header::HOST,
            axum::http::HeaderValue::from_static("127.0.0.1"),
        );
    }
    req
}

/// 组装完整 router：REST + UI + `/mcp`（streamable http）。
///
/// 鉴权关闭便捷入口（现状=无鉴权行为）：见 [`build_router_with_auth`]。
pub fn build_router(state: AppState) -> axum::Router {
    build_router_with_auth(state, None)
}

/// 组装带 Token 鉴权的完整 router（内部走身份表——单
/// token 映射超管 "default"，外部语义与原单 token 形态逐字节一致）。
///
/// - `auth_token = None`：**不挂鉴权中间件**——与现状逐字节一致
///   （零旁路开销；`/login` 只有说明页，见 [`auth::login_disabled_page`]）；
/// - `Some(token)`：`/login` 提示页（公开、零数据）入路由 + 鉴权中间件
///   挂在最外层（layer 在所有路由注册**之后**添加=最外层，请求先进
///   鉴权再进既有 `/api/*` storage 头层/处理器/UI/`/mcp` 的
///   `route_service` 挂载——`route_service` 先注册后加 layer 即被覆盖）。
pub fn build_router_with_auth(state: AppState, auth_token: Option<String>) -> axum::Router {
    build_router_with_identities(state, auth_token.map(auth::AuthIdentities::single_super))
}

/// 组装带多用户 token 身份的完整 router。
///
/// - `identities = None`：**不挂鉴权中间件**——与 [`build_router`] 同一
///   现状直通（`/login` 只有说明页，[`auth::login_disabled_page`]）；
/// - `Some(身份表)`：`/login` 提示页入路由 + 鉴权中间件最外层挂载，
///   校验通过即注入 [`auth::AuthContext`]（user/is_super）进 request
///   extensions——T2/T3 的 scope ACL 判定与 actor 审计消费。
pub fn build_router_with_identities(
    state: AppState,
    identities: Option<auth::AuthIdentities>,
) -> axum::Router {
    let st = Arc::new(state);
    // 限流器在场性快照——api `/api/*` 尾层与下方 `/mcp`
    // 同层两处消费；None（缺省 0）= 两面都不挂层（零漂移）
    let rate_limiter = st.rate_limiter.clone();
    // MCP：每会话一个 MemServer 实例（backend 共享同一 Arc）
    let mcp = {
        let backend = Arc::clone(&st.mcp.backend);
        let default_scope = st.mcp.default_scope.clone();
        // skills 供给开关随 MemServer 快照（bool Copy——闭包 move st
        // 前先取值，与 backend/default_scope 两 clone 同法）
        let skills_supply = st.mcp.skills_supply;
        StreamableHttpService::new(
            move || {
                Ok(MemServer {
                    backend: Arc::clone(&backend),
                    default_scope: default_scope.clone(),
                    skills_supply,
                })
            },
            // rmcp 3.12 起缺省 allowed_hosts=[localhost,127.0.0.1,::1]
            // （DNS rebinding 防护）——serve 绑 0.0.0.0 且反代经容器网/局域网
            // 访问，Host 校验会拒非 loopback Host；显式 disable 保零漂移。
            // sse_retry=None 关掉 3.12 新增的 SSE priming 事件（空 `data: `
            // + retry 提示；0.6.4 从不发送——SSE 首个 data 行恒 JSON-RPC
            // 响应，既有 wire 测试逐行解析锁此形状）。会话层 per-request 流
            // 的 priming 由 LocalSessionManager 自带 SessionConfig.sse_retry
            // 控制（非 tower config）——一并关。
            {
                let mut session_manager = LocalSessionManager::default();
                session_manager.session_config.sse_retry = None;
                Arc::new(session_manager)
            },
            StreamableHttpServerConfig::default()
                .disable_allowed_hosts()
                .with_sse_retry(None),
        )
    };
    // /mcp 同层覆盖——独立子 router 挂层再并入（UI 面
    // 不入限流；HTTP 层 429 是传输防护，MCP wire 零变化）；None 态
    // 短路不挂
    let mcp_router = match rate_limiter.clone() {
        Some(rl) => axum::Router::<Arc<AppState>>::new()
            .route_service("/mcp", mcp)
            .layer(axum::middleware::map_request(mcp_fill_missing_host))
            .layer(axum::middleware::from_fn_with_state(
                rl,
                rate_limit::rate_limit_mw,
            )),
        None => axum::Router::<Arc<AppState>>::new()
            .route_service("/mcp", mcp)
            .layer(axum::middleware::map_request(mcp_fill_missing_host)),
    };
    // oauth 端点组独立子 router +
    // 自挂 rate_limit_mw（from_fn_with_state(rl, ...) 与 /api、
    // /mcp 面同款）后 merge 进主 router——限流覆盖语义与 /api 面一致
    //（register 是无认证开放注册面，spec §5 风险表明示靠限流窗兜），
    // 不动 api/mod.rs 的 router 构造。oauth 缺席（None）＝空子 router，
    // 零路由零漂移；路由路径字面量与 auth_mw 放行表同源
    //（PUBLIC_PATHS 单一权威，经 `auth::public_path` 取径——挂载与
    // 放行两处不会漂移；路由不在场时判定落空无害，404 由 router
    // 自然出；例外一处——同意页展示信息 `/api/oauth/consent` 须登录，
    // 字面量直挂不进放行表）。端点组内芯在 lingtai-identity::oauth（handler 状态面
    // = 其 OAuthCtx——store 窄视图 + 运行态同实例共享），子路由自持
    // 状态经 `with_state` 装填（泛型返回并入主 router，状态面不依赖
    // AppState）。
    let oauth_router = if st.oauth.is_some() {
        let ctx = oauth::ctx(&st);
        let routes = axum::Router::<lingtai_identity::oauth::OAuthCtx>::new()
            .route(
                auth::public_path("/.well-known/oauth-authorization-server"),
                axum::routing::get(oauth::well_known_as),
            )
            .route(
                auth::public_path("/.well-known/oauth-protected-resource"),
                axum::routing::get(oauth::well_known_rs),
            )
            .route(
                auth::public_path("/oauth/register"),
                axum::routing::post(oauth::register),
            )
            .route(
                auth::public_path("/oauth/token"),
                axum::routing::post(oauth::token),
            )
            .route(
                auth::public_path("/oauth/authorize"),
                axum::routing::get(oauth::authorize_get).post(oauth::authorize_post),
            )
            // 同意页展示信息：须登录——不进 PUBLIC_PATHS，`/api` 前缀的匿名
            // 401 由鉴权中间件出；仅随 oauth 端点组挂载（缺席即 404）
            .route(
                "/api/oauth/consent",
                axum::routing::get(oauth::consent_info),
            );
        match rate_limiter.clone() {
            Some(rl) => routes
                .layer(axum::middleware::from_fn_with_state(
                    rl,
                    rate_limit::rate_limit_mw,
                ))
                .with_state(ctx),
            None => routes.with_state(ctx),
        }
    } else {
        axum::Router::new()
    };
    let router = api::router(rate_limiter.clone())
        // /api/* 统一注入只读响应头 x-lingtai-storage
        // （sqlite|postgres，doctor 后端探测）；只挂 api 子路由——UI 与
        // /mcp 不带，只增不改向后兼容
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&st),
            api::storage_header_mw,
        ))
        .merge(oauth_router)
        .merge(ui::router())
        .merge(mcp_router)
        // M98：/metrics 挂载在 auth layer **之前**——axum 的 layer 只
        // 覆盖此前已注册路由，注册在后即逃逸鉴权（无凭据直达 handler
        // 而非 401）。鉴权开时与 /api/* 同款 Bearer 挑战；关闭态由
        // handler 的 None 臂 404。
        .route("/metrics", axum::routing::get(crate::metrics::handler));
    match identities {
        Some(mut ids) => {
            // oauth 在场 → JWT 验签密钥随身份表走（**装配面
            // 唯一填充点**——jwt_key 在场性 = oauth 在场性，auth_mw 第五
            // 通道与 /mcp 无凭证挑战头同源消费该位）。run() 装配序里
            // OAuthState 内嵌的身份表 clone 发生在本填充之前（不含
            // jwt_key）——该副本只服务 authorize 登录态判别（resolve
            // 面，无 JWT 语义），行为等价不受影响。
            if let Some(oa) = st.oauth.as_ref() {
                ids.jwt_key = Some(oa.cfg.signing_key.clone().into_bytes());
            }
            // cookie_secure 随身份表走（`run()` 装配，
            // 测试经 `with_cookie_secure` 同源注入）——/login 表单流经
            // [`auth::login_route`] 闭包捕获（表单 handler 状态面是
            // AppState，cookie 配置单源在身份表；换发流由中间件直读）
            let cookie_secure = ids.cookie_secure();
            router
                // GET 条件渲染（未配置 = 静态提示页逐字节零漂移 / 配置 =
                // 表单）+ POST 表单壳（管道在 crate::login；未配置态
                // handler 恒 404——与 /api/auth/login 同口径）；路径与
                // auth_mw 放行表同源（PUBLIC_PATHS 单一权威）
                .route(
                    auth::public_path("/login"),
                    auth::login_route(cookie_secure),
                )
                // 中间件 = lingtai-identity auth_mw（九段判定→AuthStep
                // 有序链）；state 经适配壳 identity_core 转交 identity 内芯
                .layer(axum::middleware::from_fn_with_state(
                    ids.identity_core(),
                    auth::auth_mw,
                ))
                // 认证失败审计（M101 C5）：auth_mw **外层**（后 layer =
                // 先进本层）——带凭据 401 经节流器落 user.login_failed；
                // state = (门面, 节流器) tuple。鉴权关闭（None 分支）
                // 不挂——无认证面即无失败可审计
                .layer(axum::middleware::from_fn_with_state(
                    (Arc::clone(&st.lt), Arc::clone(&st.auth_fail)),
                    rate_limit::auth_fail_audit_mw,
                ))
                // anon per-IP 限流（M101 C5）：auth_mw 更外层——无凭据
                // 请求在认证层即 401，防爆破须更早拦截；仅罩程序化前缀
                //（/api /mcp /oauth /.well-known，UI 静态面透传）；
                // stack 与内层 per-token 面共享（anon_throttled 计数
                // 同源）；None（双关）恒挂层纯透传零漂移
                .layer(axum::middleware::from_fn_with_state(
                    rate_limiter.clone(),
                    rate_limit::anon_limit_mw,
                ))
        }
        None => router
            // 鉴权关闭的 /login 说明页（200、零数据；见 [`auth::login_disabled_page`]）：
            // 路由径与 token / LDAP 形态的 login_route 同源（PUBLIC_PATHS 单一权威）——
            // 该形态没有鉴权中间件，说明页替代 404，别让人以为部署坏了
            .route(
                auth::public_path("/login"),
                axum::routing::get(|| async { auth::login_disabled_page() }),
            ),
    }
    // HTTP 计数/延迟层最后添加 = 最外层——含 401/404 全量观测
    //（auth 层在内侧短路返回的响应仍经本层计数），route 标签自
    // request extensions 读 MatchedPath（Router::layer 逐 route 包裹，
    // 注入先于本层——路由模板防基数爆炸）。
    .layer(axum::middleware::from_fn(crate::metrics::metrics_mw))
    .with_state(st)
}
