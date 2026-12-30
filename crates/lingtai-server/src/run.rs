//! 运行面：`run()` 三段（prepare 配置归一/开库/身份表 → wire 能力注入/
//! AppState 组装 → serve_loop 六 spawn/bind/优雅退出）+ 优雅退出接线
//! 与启动装配助手。

use std::sync::Arc;

use anyhow::Context;
use lingtai_identity::ldap::validate_ldap;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_search::engine::SearchTuning;

use crate::auth;
use crate::backfill_sched;
use crate::backup;
use crate::config::{
    ServeConfig, apply_role_env_override, role_name, validate_dream_promote_floats,
    validate_llm_timeouts, validate_monitor_floats, validate_search_road_weights,
};
use crate::dream_sched;
use crate::due_sched;
use crate::events_retention_sched;
use crate::governance;
use crate::ingest_sched;
use crate::ldap;
use crate::monitor_sched;
use crate::oauth;
use crate::rate_limit;
use crate::retention_sched;
use crate::storage::{
    dream_default_scope, dream_owner, log_storage_capabilities, open_lingtai, wire_query_rewriter,
};
use crate::webhook_sched;
use crate::{AppState, build_router_with_identities};

/// 启动时打印 LLM 能力就绪/缺失：`info!` 就绪、`warn!` 关闭原因。
/// 降级铁则：配置缺失=能力关闭，不报错；dream（T4）/向量召回（T9）据此跳过。
pub fn log_llm_capabilities(cfg: &ServeConfig) {
    match &cfg.llm.chat {
        Some(c) => {
            tracing::info!(model = %c.model, base_url = %c.base_url, "llm.chat ready");
        }
        None => {
            tracing::warn!("dream LLM 四级将跳过：未配置 llm.chat")
        }
    }
    match &cfg.llm.embedding {
        Some(c) => {
            tracing::info!(model = %c.model, base_url = %c.base_url, "llm.embedding ready");
        }
        None => tracing::warn!("向量召回关闭：未配置 llm.embedding"),
    }
    match &cfg.llm.reranker {
        Some(c) => {
            tracing::info!(base_url = %c.base_url, "llm.reranker ready (TEI /rerank)");
        }
        None => tracing::warn!("精排关闭：未配置 llm.reranker（可选能力，不影响检索）"),
    }
}

/// 鉴权 token 生效值（`run()` 启动消费；含字符集校验）：
/// - `None` → `None`（关闭，不打日志——现状兼容）；
/// - `Some(非空)` → 字符集校验（见 [`valid_auth_token_charset`]）→
///   `Some(token)` + `info!` 一行 `"auth enabled (token auth)"`；
/// - `Some("")` → 明确报错（空串=配了却等于没配的最糟状态，不得静默
///   当关闭或当开启处理——中间件侧另有空串永不匹配的兜底）；
/// - `Some(含非法字符)` → 明确报错（T1 评审 Minor 1：分号会让 cookie 值
///   首处分号截断 → 登录静默失败；空格/控制字符/非 ASCII 走 Set-Cookie
///   构造 warn——配置错误不得静默，铁则）。
pub(crate) fn effective_auth_token(cfg: &ServeConfig) -> anyhow::Result<Option<String>> {
    match cfg.server.auth_token.as_deref() {
        None => Ok(None),
        Some("") => anyhow::bail!(
            "server.auth_token 为空串：开启鉴权请配置非空 token\
             （openssl rand -hex 32），或整键删除回到关闭态"
        ),
        Some(t) => {
            anyhow::ensure!(
                valid_auth_token_charset(t),
                "server.auth_token 含非法字符（允许：ASCII 字母数字与 -._~+/=）：\
                 分号会截断 cookie 值致登录静默失败，空格/控制字符/非 ASCII\
                 无法构造 Set-Cookie 头。请改用 openssl rand -hex 32 生成的 token"
            );
            tracing::info!("auth enabled (token auth)");
            Ok(Some(t.to_string()))
        }
    }
}

/// token 字符集白名单：ASCII 字母数字 + `-._~+/=`（URL/Cookie
/// 安全子集——`openssl rand -hex 32` / base64url 天然在列）。分号（cookie
/// 值定界符）、空格/控制字符/非 ASCII（HeaderValue 非法）、逗号/引号等
/// 一概拒绝，校验前移到启动（配置错误不得静默）。users 表的
/// token 由服务端生成（hex，天然合规）；本白名单只守 bootstrap 的
/// `[server] auth_token`。
fn valid_auth_token_charset(t: &str) -> bool {
    t.chars()
        .all(|c| c.is_ascii_alphanumeric() || "-._~+/=".contains(c))
}

/// SEC-2 无鉴权 + 非 loopback 启动警告判定（`run()` 启动
/// 消费；纯函数——单测友好，不抓真日志）：
/// - `auth_token = None`（鉴权关闭）**且** bind host ∉ {`127.0.0.1`、
///   `::1`、`localhost`} → `true`（该警）；
/// - `auth_token` 在场（`Some`，含空串——空串在 `run()` 装配序里已先
///   于本判定被 [`effective_auth_token`] 明确报错拦下）→ 恒 `false`：
///   单 token、users 表多用户、LDAP 三形态都以 bootstrap
///   `[server] auth_token` 在场为前提（[`effective_auth_identities`]
///   装配序），判定只看本参数即覆盖全部已鉴权形态，不多看别的键；
/// - bind host 解析：先 `SocketAddr` 直解（覆盖 `0.0.0.0:8420` /
///   `127.0.0.1:8420` 与带方括号的 `[::1]:8420`）；失败再按 `host:port`
///   字符串拆最后一段冒号（覆盖 `localhost:8420` 名字形态与无方括号
///   `::1:8420`——名字比较 ASCII 大小写不敏感）；两路都失败（畸形
///   bind，如缺端口/非 host:port 形态）按非 loopback 处理——保守方向
///   宁警勿漏（畸形 bind 随后会在 TcpListener 处报错退出，但配置
///   意图已不可信，警告先行不亏）。
pub(crate) fn warn_open_bind(auth_token: Option<&str>, bind: &str) -> bool {
    if auth_token.is_some() {
        return false;
    }
    let host_is_loopback = if let Ok(addr) = bind.parse::<std::net::SocketAddr>() {
        addr.ip().is_loopback()
    } else if let Some((host, _port)) = bind.rsplit_once(':') {
        host.eq_ignore_ascii_case("localhost") || host == "::1"
    } else {
        false
    };
    !host_is_loopback
}

/// `[auth]` 段收窄后的启动报错（既有路径保持）：段出现而无
/// ldap 子段（唯一到达形态 = 空段——其余键 TOML 解析层已拒，
/// [`AuthSection`]）即拒——文案附迁移指引不弱化（显式破坏经用户批准
/// 在案，同类先例；不做自动导入：账号由 bootstrap 超管显式
/// 重建）。`[auth.ldap]` 在场 = 合法新形态，本检查放行（合法性归
/// [`validate_ldap`] 七条）；`[auth.oauth]` 单配（ldap 缺席）同为
/// 合法形态（T1 接线点 1——合法性归 [`oauth::validate_oauth`]）——仅
/// 两子段皆缺（真空段）保持报错路径不动。
pub(crate) fn reject_removed_auth_section(cfg: &ServeConfig) -> anyhow::Result<()> {
    if cfg
        .auth
        .as_ref()
        .is_some_and(|a| a.ldap.is_none() && a.oauth.is_none())
    {
        anyhow::bail!(
            "[auth] 配置段已移除（M15）：用户账号迁入数据库 users 表，由管理员统一创建\
             与分配权限。请先以 [server] auth_token 的 bootstrap 超管登录，经 \
             POST /api/users（或 UI /users 页）重建账号，然后删除配置中的 [auth] 段；\
             详见 README「安全」节的迁移指引"
        );
    }
    Ok(())
}

/// 身份源装配（`run()` 启动消费）：`[server] auth_token` = bootstrap
/// 超管（[`auth::SUPER_USER`]，常量时间比较照旧）+ users 表
/// DB 身份源（sha256 等值查）——
/// - `[auth]` 段出现而 ldap/oauth 两子段皆缺（真空段）→ **启动明确
///   报错**（[`reject_removed_auth_section`]；含迁移指引，
///   不做自动导入）；旧 tokens/admins 等键 TOML 解析层即拒（
///   旧键即拒）；单配 `[auth.oauth]` 是合法形态，放行；
/// - `[auth.ldap]` 在场 → [`validate_ldap`] 七条启动校验 + **鉴权须
///   开启**（登录态以身份表为前提，鉴权关闭即报错——与 oauth 同一条
///   配置错误不得静默的规则）；
/// - `[auth.oauth]` 在场 → [`oauth::validate_oauth`] 启动校验（
///   同位挂）+ **鉴权须开启**（oauth 授权流以登录态为前提，
///   鉴权关闭即报错——配置错误不得静默）；
/// - `auth_token = None` → `None`（鉴权关闭，现状兼容——无鉴权模式零漂移）；
/// - `auth_token = Some(非空)` → DB 双源形态；同 token 双源撞值（bootstrap
///   token 的 sha256 与某用户 token_hash 相同）→ **启动不炸**：warn 一行，
///   认证以 bootstrap 超管优先（2^256 理论不可达）；
/// - 开启态能力日志一行 `auth enabled (token auth)`（[`effective_auth_token`]）。
pub(crate) async fn effective_auth_identities(
    cfg: &ServeConfig,
    lt: &Arc<Lingtai>,
) -> anyhow::Result<Option<auth::AuthIdentities>> {
    reject_removed_auth_section(cfg)?;
    // [auth.ldap] 配置面校验七条（配置错误不得静默铁则）
    if let Some(ldap) = cfg.auth.as_ref().and_then(|a| a.ldap.as_ref()) {
        validate_ldap(ldap).map_err(anyhow::Error::msg)?;
    }
    // [auth.oauth] 启动校验（validate_ldap 同位挂——
    // signing_key ≥32 字节 / token_ttl_secs ≥60，Err 即启动失败）
    if let Some(oauth) = cfg.auth.as_ref().and_then(|a| a.oauth.as_ref()) {
        oauth::validate_oauth(oauth)?;
    }
    // 空串/字符集校验与单 token 能力日志行
    let bootstrap = effective_auth_token(cfg)?;
    if bootstrap.is_none() {
        // oauth 在场却鉴权关闭——authorize 的登录态判别
        // 无从谈起（无 bootstrap token = 无身份表，`/login` 面也不在），
        // 明确报错不静默（配置错误不得静默铁则）
        if cfg.auth.as_ref().is_some_and(|a| a.oauth.is_some()) {
            anyhow::bail!(
                "[auth.oauth] 需要鉴权开启：OAuth 授权流以登录态为前提\
                 （authorize 判登录 → 同意页发码）。请配置 [server] auth_token\
                 （bootstrap 超管，openssl rand -hex 32；LDAP 表单登录〔[auth.ldap]〕\
                 同样以该 token 在场为前提——可搭配使用供普通用户登录）后\
                 重启；不需要 OAuth 请删除 [auth.oauth] 段"
            );
        }
        // ldap 在场却鉴权关闭——同 OAuth：表单登录要在身份表里落
        // 账号、签发 token，没有 bootstrap token 就没有身份表
        if cfg.auth.as_ref().is_some_and(|a| a.ldap.is_some()) {
            anyhow::bail!(
                "[auth.ldap] 需要鉴权开启：LDAP 表单登录以身份表为前提（登录态 \
                 = users 表账号 + token，无 bootstrap token 即无身份表）。请配置 \
                 [server] auth_token（bootstrap 超管，openssl rand -hex 32）后重启；\
                 不需要 LDAP 请删除 [auth.ldap] 段"
            );
        }
        return Ok(None);
    }
    let bootstrap = bootstrap.expect("上方已判 None 分支返回");
    // 双源撞值探测（不炸：bootstrap 优先 + warn 指引 reset）
    let bootstrap_hash = auth::sha256_hex(&bootstrap);
    match lingtai_store::backend::StoreBackend::find_user_by_token_hash(&*lt.store, &bootstrap_hash)
        .await
    {
        Ok(Some(u)) => tracing::warn!(
            user = %u.username,
            "server.auth_token 与用户 {} 的 token 撞值（2^256 理论不可达）：\
             认证以 bootstrap 超管优先；建议 reset 该用户 token",
            u.username
        ),
        Ok(None) => {}
        Err(e) => tracing::warn!(
            error = %e,
            "users 表撞值探测失败（鉴权不受阻——bootstrap 通道独立于 users 表）"
        ),
    }
    Ok(Some(auth::AuthIdentities::db_backed(
        Some(bootstrap),
        Arc::clone(lt),
    )))
}

/// `[server] trusted_proxies` 生效值（`run()` 启动消费）：逐项解析成
/// 网段，任一项写错即启动报错并指名原值——受信网段写错等于把限流键
/// 交给任何人伪造，不得静默忽略。
pub(crate) fn effective_trusted_proxies(
    cfg: &ServeConfig,
) -> anyhow::Result<Vec<rate_limit::Cidr>> {
    cfg.server
        .trusted_proxies
        .iter()
        .map(|raw| {
            rate_limit::Cidr::parse(raw).map_err(|e| {
                anyhow::anyhow!(
                    "server.trusted_proxies 项 {raw:?} 非法：{e}（写法：CIDR 如 10.0.0.0/8，或单个地址如 127.0.0.1）"
                )
            })
        })
        .collect()
}

/// 限流启动日志的分流表：返回 (打 per-token enabled, 打 anon enabled,
/// 打「鉴权关闭」warn)。anon 窗包在鉴权中间件外层、只在鉴权开启时
/// 挂载；per-token 窗对无凭证请求直通——鉴权关闭时按配置键打
/// 「enabled」与实际挂载面不符。
pub(crate) fn rate_limit_log_plan(
    per_min: u64,
    anon_per_min: u64,
    auth_on: bool,
) -> (bool, bool, bool) {
    let any = per_min > 0 || anon_per_min > 0;
    (
        any && auth_on && per_min > 0,
        any && auth_on && anon_per_min > 0,
        any && !auth_on,
    )
}

/// 限流器装配 + 启动日志（`run` 消费）：任一窗 > 0 即构造双限流栈
/// ——挂载面不随鉴权形态变；日志按 [`rate_limit_log_plan`] 分流；
/// `trusted_proxies` 随栈走（anon 窗取客户端地址的消费面）。
pub(crate) fn build_rate_limiter(
    per_min: u64,
    anon_per_min: u64,
    auth_on: bool,
    trusted_proxies: Vec<rate_limit::Cidr>,
) -> Option<Arc<rate_limit::RateLimitStack>> {
    let (log_per_token, log_anon, warn_auth_off) =
        rate_limit_log_plan(per_min, anon_per_min, auth_on);
    if per_min == 0 && anon_per_min == 0 {
        return None;
    }
    let per_token = (per_min > 0).then(|| {
        if log_per_token {
            tracing::info!(per_min, "rate limit enabled (per-token fixed window)");
        }
        Arc::new(rate_limit::RateLimiter::new(per_min))
    });
    let anon = (anon_per_min > 0).then(|| {
        if log_anon {
            tracing::info!(
                per_min = anon_per_min,
                "rate limit enabled (anon per-IP fixed window)"
            );
        }
        Arc::new(rate_limit::RateLimiter::new(anon_per_min))
    });
    if warn_auth_off {
        tracing::warn!(
            "rate limit keys set but auth is off: the anon per-IP window is not mounted \
             (it wraps the auth middleware) and the per-token window only counts requests \
             that present a credential; set [server] auth_token to enforce, or remove \
             rate_limit_per_min / rate_limit_anon_per_min"
        );
    }
    Some(Arc::new(
        rate_limit::RateLimitStack::new(per_token, anon).with_trusted_proxies(trusted_proxies),
    ))
}

/// 启动服务：按 `[storage]` 工厂开门面（缺省 sqlite / postgres 显式，
/// ）→ 组装 router → `axum::serve`；后台 `tokio::spawn` 备份循环与
/// dream 调度器（未配置 llm.chat 时 LLM 四级单次 warn 后跳过，循环照常
/// 运行——entity / promote 在 pass 内自跳过，热加载需要循环在场）。
/// 优雅退出：SIGINT/SIGTERM → 停止接入新请求、在途请求排空
/// （`SHUTDOWN_DRAIN_SECS` 超时后放弃等待强退——runtime 收尾切断连接）；
/// 排空成功后再等在途的检索回写归零至多 `SHUTDOWN_TOUCH_WAIT_SECS`（超时
/// 只 warn），排空超时则不等（强退路径不再拖长停机），然后 `run` 返回，
/// 进程以退出码 0 结束。停机期内（排空 + 等回写）第二个 SIGINT/SIGTERM
/// → warn + 立即退出（见 [`shutdown_sequence`]——冻结验收脚本只发一次
/// 信号，不受影响）。
pub async fn run(cfg: ServeConfig) -> anyhow::Result<()> {
    let Prepared {
        cfg,
        lt,
        identities,
        governance,
    } = prepare(cfg).await?;
    let (state, identities, cfg, write_slots) = wire(cfg, lt, identities, governance)?;
    // 热刷新面装配（模型接入设置保存后即时生效）：dream/ingest 槽在此
    // 建、serve_loop 的 with_slot spawn 收同一句柄（非调度角色槽无
    // 消费者 = 哑槽无害）
    let dream_slot: dream_sched::DreamChatsSlot = std::sync::Arc::new(std::sync::RwLock::new(
        dream_sched::DreamChats::build(&cfg.llm),
    ));
    let vision_slot = ingest_sched::vision_slot_of(cfg.llm.vision.as_ref());
    crate::llm_settings::HotAttach {
        gov: cfg.governance.clone(),
        query_rewrite: cfg.search.query_rewrite,
        write: write_slots,
        dream: std::sync::Arc::clone(&dream_slot),
        vision: std::sync::Arc::clone(&vision_slot),
        lt: state.lt.clone(),
        effective0: cfg.llm.clone(),
    }
    .attach();
    // 跨进程传播循环：所有角色都跑（api 副本不跑调度器，但持有检索/
    // 生成/写入面槽位）——保存只刷新处理请求的进程，其余副本最迟一个
    // 周期追上库内文档
    crate::llm_settings::spawn_propagation();
    serve_loop(cfg, state, identities, dream_slot, vision_slot).await
}

/// prepare 段产物（段间传递面：归一后配置 + 开库门面 + 身份表 +
/// 写入门禁）。
struct Prepared {
    cfg: ServeConfig,
    lt: Arc<Lingtai>,
    identities: Option<auth::AuthIdentities>,
    governance: governance::GovernanceGate,
}

/// 启动段一：配置归一（role env 覆盖/备份策略检查）→ 能力日志 →
/// 开库工厂 → 无鉴权警告 → 身份表装配 → 写入门禁构建。
async fn prepare(mut cfg: ServeConfig) -> anyhow::Result<Prepared> {
    apply_role_env_override(&mut cfg, std::env::var("LINGTAI_ROLE").ok().as_deref())?;
    if cfg.backup.strategy != "snapshot" {
        tracing::warn!(
            strategy = %cfg.backup.strategy,
            "unknown backup strategy; M1 supports only \"snapshot\""
        );
    }
    let (lt, kind) = open_lingtai(&cfg).await?;
    // 库内模型接入设置叠加到 [llm.*]（文件是基线）——必须在任何 LLM
    // 消费点建客户端之前；随后打能力日志反映生效配置
    crate::llm_settings::init_and_apply(&mut cfg, &lt).await;
    log_llm_capabilities(&cfg);
    // 守卫日志行按角色分派（api 无守卫行）
    log_storage_capabilities(kind, cfg.server.role);
    // Token 鉴权：开 → 能力日志一行（info）；关 → 不打
    // （现状兼容）；空串 = 配置错误，明确报错退出；[auth] 段出现（已
    // 移除）→ 报错附迁移指引；开启态 = bootstrap 超管 + users 表双源
    let identities = effective_auth_identities(&cfg, &lt).await?;
    // SEC-2：无鉴权 + 非 loopback bind → 启动 warn 一行
    //（内网信任期定位说明 + 指路配置键与部署文档）。挂在 identities
    // 装配之后、listener bind 之前：配置级警告（与上方「auth enabled」
    // 能力日志同一装配面），bind 后续失败也能让运维看到该配置形态的
    // 安全提示。缺省 bind 0.0.0.0 + 无鉴权会警——这是 SEC-2 的有意
    // 行为（spec §5：全网卡无鉴权本就该警），不属漂移。
    if warn_open_bind(cfg.server.auth_token.as_deref(), &cfg.server.bind) {
        tracing::warn!(
            bind = %cfg.server.bind,
            "无鉴权且监听非回环地址：任何可达本机网络者均可读写全部记忆。\
             无鉴权形态按内网信任期定位（仅在可信内网使用）；如需暴露给\
             不可信网络，请配置 [server] auth_token（openssl rand -hex 32）\
             或将 bind 改为回环地址，详见 docs/deployment.md"
        );
    }
    // 写入门禁（spec §12.8-3）：条目解析失败的配置错误启动明确报错；
    // 空门 = 现状直通（零漂移），不开日志
    let governance = governance::GovernanceGate::build(&cfg.governance)?;
    if !cfg.governance.require_approval.is_empty() {
        tracing::info!(
            patterns = ?cfg.governance.require_approval,
            "governance require_approval enabled: gated new writes land pending for review"
        );
    }
    Ok(Prepared {
        cfg,
        lt,
        identities,
        governance,
    })
}

/// 启动段二：能力注入（向量/精排/调参/实体图查询面/改写器/软失效
/// 联动）→ AppState 组装（direct 后端/ldap 验证器/限流/oauth/会话
/// 摘要）。配置按值穿段带回（三元组传递面，报备形态）。
fn wire(
    cfg: ServeConfig,
    lt: Arc<Lingtai>,
    identities: Option<auth::AuthIdentities>,
    governance: governance::GovernanceGate,
) -> anyhow::Result<(
    AppState,
    Option<auth::AuthIdentities>,
    ServeConfig,
    crate::llm_settings::WriteSlots,
)> {
    // 向量召回 / 精排：按配置注入门面（storage 单源——启动装配与模型
    // 接入热刷新共用）。降级铁则：段缺失=能力关闭；配置非法（如坏
    // URL）按能力关闭处理（单次 warn，不阻断启动）。
    crate::storage::apply_embedder_reranker(&lt, &cfg.llm);
    // 检索调参一次赋值（原 13 个 set_* 的收敛）：字段值逐项对照原 setter
    // 实参——加权（校准缺省 0.1/0/τ30）/ type 路由（
    // 缺省 identity 全 1 零漂移）/ RRF 常数 k（缺省 60）/ RRF 两路
    // 权重（缺省等权 (1.0, 1.0)——负值钳 0、NaN 由
    // validate_search_road_weights 启动拦截）/ 精排窗（缺省 20）/ 精排
    // 文本上下文（缺省 plain）/ 改写双路（缺省 bm25）/
    // 召回窗（缺省 30——A 组实证扩窗双臂负收益）/ transcripts
    // 段通道四键 + 邻段窗（缺省关/20/16_000/0/full——
    // 零漂移铁则）。钳制在 core [`SearchTuning::normalized`] 单点。
    let type_weights = cfg.search.type_weights();
    let weights = cfg.search.weights();
    let tuning = SearchTuning {
        search_weights: cfg.search.weights(),
        type_weights,
        rrf_k: cfg.search.rrf_k(),
        road_weights: cfg.search.road_weights(),
        rerank_top: cfg.search.rerank_top(),
        rerank_meta: cfg.search.rerank_meta(),
        rewrite_both: cfg.search.rewrite_both(),
        hybrid_recall: cfg.search.hybrid_recall(),
        transcript_enabled: cfg.search.transcript_enabled,
        transcript_top_k: cfg.search.transcript_top_k,
        transcript_budget_tokens: cfg.search.transcript_budget_tokens,
        adjacent_w: cfg.search.adjacent_w,
        transcript_render: cfg.search.transcript_render,
        confidence_hint: cfg.search.confidence_hint,
        rerank_score_min: cfg.search.rerank_score_min,
    };
    lt.apply_search_tuning(tuning);
    if !type_weights.is_identity() {
        tracing::info!(
            episodic = type_weights.episodic,
            semantic = type_weights.semantic,
            procedural = type_weights.procedural,
            feedback = type_weights.feedback,
            user = type_weights.user,
            "search type routing enabled (M36): fused scores scaled per memory type before rerank"
        );
    }
    if cfg.search.transcript_enabled {
        tracing::info!(
            top_k = cfg.search.transcript_top_k,
            budget_tokens = cfg.search.transcript_budget_tokens,
            adjacent_w = cfg.search.adjacent_w,
            render = ?cfg.search.transcript_render,
            "transcript search channel enabled (M91): hybrid segment search"
        );
    }
    // 检索图路已废弃（A/B 判负 MRR -19.4%
    // 且与权重无关）——[search] graph_weight / edge_weight_floor 两键
    // 随之移除；配置结构体拒未知键，残留两键在配置解析层即报错指名。
    // RRF 两路权重：NaN 属配置错误，启动明确报错（负值不拦——
    // 钳 0 = 该路零贡献，语义明确）
    validate_search_road_weights(&cfg)?;
    // 实体图谱查询面（spec 2026-11-24）：`[dream.entity_graph]`
    // 的消费侧注入（enabled 门 + hops——与产图侧 T2 同键同源，钳后
    // 形态经 [`DreamCfg::entity_graph_hops`]）。REST `/api/search` 与
    // MCP memory_search 两面同读门面槽 [`Lingtai::set_entity_graph_query`]
    // （配置单点，不各自持副本）；缺省关 = graph_hits 键恒不出现
    // （两 wire 零漂移）。
    lt.set_entity_graph_query(
        cfg.dream.entity_graph.enabled,
        cfg.dream.entity_graph_hops(),
    );
    if cfg.dream.entity_graph.enabled {
        tracing::info!(
            hops = cfg.dream.entity_graph_hops(),
            "entity graph hits enabled (M47): entity-anchored searches append graph_hits block (independent context, no fusion/rerank)"
        );
    }
    // 查询改写（[search] query_rewrite）：双重闸——开关开且 [llm.chat]
    // 在场才注入；chat 缺失单次 warn（配置意图未满足，能力关闭不报错）。
    wire_query_rewriter(&lt, &cfg);
    // （spec §12.10-4）Rewrite 软失效联动开关注入 core 门面——capture
    // 面（REST /api/capture）同经 Lingtai::capture_transcript 消费；
    // 缺省 true（零注入即缺省开）
    lt.set_invalidate_on_rewrite(cfg.dream.invalidate_on_rewrite);
    if !cfg.dream.invalidate_on_rewrite {
        tracing::info!(
            "M14 rewrite soft-invalidation disabled ([dream] invalidate_on_rewrite = false): \
             Rewrite re-captures classify but do not invalidate session memories"
        );
    }
    // 晋升级三浮点键（[dream] promote_confidence_floor /
    // generalize_confidence_floor / promote_dedup_sim）：NaN 启动校验拦截
    //（配置错误不得静默）；越界由消费点钳 [0,1]（dream_sched 启动捕获经
    // [`DreamCfg::promote_floors`]）
    validate_dream_promote_floats(&cfg)?;
    // [monitor] 两浮点键（ewma_alpha / error_ratio_max）同形态启动校验
    //（spec 2026-12-07-monitor-sched；NaN/越界不得静默进遥测门）
    validate_monitor_floats(&cfg)?;
    // [llm.*] timeout_secs：0 启动即拦（构造点的 Err 会被吞成「能力
    // 关闭」，静默降级不可接受——配置错误响亮红）
    validate_llm_timeouts(&cfg)?;
    if weights.all_disabled() {
        tracing::warn!("[search] 加权全 0：recency/confidence 因子关闭（原始 RRF/BM25 序）");
    } else {
        tracing::info!(
            recency_weight = weights.recency_weight,
            confidence_weight = weights.confidence_weight,
            recency_tau_days = weights.recency_tau_days,
            rrf_k = cfg.search.rrf_k(),
            "search weighting enabled (M5-T1)"
        );
    }
    // 缺省落点接 [dream] default_user（dream_default_scope
    // ——直连 /mcp 与 REST /api/memories 回填同源，与 encode 落点对齐；
    // 缺省 "default" → personal:default 现状零漂移）
    let default_scope = dream_default_scope(&cfg);
    // direct 面缺省属主——身份门的回落属主（`propose_edit_as` /
    // `propose_deprecate_as` 在无会话身份时回落到它；transcript 检索
    // 通道的 owner 锚同源），接同键 [dream] default_user（与
    // default_scope 同源单真相：写点 personal:<default_user> 与缺省
    // 属主 <default_user> 必属同一操作者）；缺省 "default" 现状
    // 零漂移。构造走
    // DirectBackend::new 显式全参（终审 F-3 构造收口）；auto_review 按
    // [governance] auto_approve 构建，无鉴权形态缺省注入 min=0.5
    // （R-B15-2，显式配置优先）。
    let auth_enabled = identities.is_some();
    let auto_review =
        crate::governance::effective_auto_review_policy(&cfg.governance, auth_enabled);
    if let Some(p) = &auto_review
        && cfg.governance.auto_approve_min_confidence.is_none()
    {
        tracing::info!(
            min_confidence = p.min_confidence,
            "auth disabled: auto-approve default on（[governance] auto_approve_min_confidence 可覆盖）"
        );
    }
    let direct = DirectBackend::new(
        Arc::clone(&lt),
        default_scope.clone(),
        dream_owner(&cfg),
        auto_review,
    )
    .with_extractor(crate::storage::extractor_on_add(&cfg))
    .with_judge(crate::storage::judge_on_add(&cfg));
    // 写入面双槽句柄（热刷新面持有同一条 Arc——保存后重建 extractor/
    // judge 原地生效）
    let write_slots: crate::llm_settings::WriteSlots =
        (direct.extractor_slot(), direct.judge_slot());
    let backend = Arc::new(direct);
    // [auth.ldap] 验证器装配——配置已过 validate_ldap 七条
    //（effective_auth_identities 于上方先行，未过即启动报错），这里
    // 构造生产 ldap3 验证器挂 AppState（Task 4 认证管道消费；测试经
    // ldap_verifier 字段注入 Mock）。未配段 = 双 None，现状零漂移。
    let (ldap_cfg, ldap_verifier) = match cfg.auth.as_ref().and_then(|a| a.ldap.as_ref()) {
        Some(ldap) => (
            Some(ldap.clone()),
            Some(Arc::new(ldap::Ldap3Verifier::new(ldap)?) as Arc<dyn ldap::LdapVerifier>),
        ),
        None => (None, None),
    };
    // ldap 已配置 → 身份表开 login 免鉴权放行位（中间件
    // 据此放行 POST /api/auth/login 与 POST /login；未配置恒关——
    // /api/auth/login 中间件面 404，零漂移）。管道本体在 login.rs。
    // 限流器装配要鉴权开启位来分流启动日志（identities 在下面被
    // move，先取）
    let auth_on = identities.is_some();
    let identities = match (identities, ldap_cfg.is_some()) {
        (Some(ids), true) => Some(ids.with_ldap_login()),
        (ids, _) => ids,
    };
    // [server] cookie_secure = true → 登录 cookie
    // 追加 `; Secure`（`?token=` 换发流与 `/login` 表单流同吃——单一
    // choke point `auth::set_auth_cookie`，配置随身份表走）。缺省
    // false = cookie 串逐字节不变（零漂移）。
    let identities = identities.map(|ids| ids.with_cookie_secure(cfg.server.cookie_secure));
    // [server] rate_limit_per_min / rate_limit_anon_per_min 任一 > 0 →
    // 构造双限流器挂载栈挂 AppState（api /api/* 与 /mcp 两面中间件
    // 消费，per-token 与 anon-IP 分流在中间件内做）；双 0 = None——
    // 两面都不挂层，零头零行为（零漂移铁则）。启动日志在装配函数里
    // 按 [`rate_limit_log_plan`] 分流。
    // 受信代理网段：匿名限流与登录失败限流的取址共用同一份
    let trusted_proxies = effective_trusted_proxies(&cfg)?;
    let rate_limiter = build_rate_limiter(
        cfg.server.rate_limit_per_min,
        cfg.server.rate_limit_anon_per_min,
        auth_on,
        trusted_proxies.clone(),
    );
    // 认证失败节流器：恒有实例（审计中间件挂载与否由
    // identities 决定，stats auth 段恒直读）。登录失败限流挂在它上面：
    // 策略取 `[auth.ldap]` 的三个 `login_*` 键（没配 LDAP 就没有登录面，
    // 策略不参与）；启动日志如实报两个阈值，0 即该维度关。
    let login_policy = ldap_cfg
        .as_ref()
        .map(|ldap| ldap.login_throttle_policy())
        .unwrap_or_default();
    if ldap_cfg.is_some() {
        tracing::info!(
            per_account = login_policy.max_per_account,
            per_address = login_policy.max_per_ip,
            window_secs = login_policy.window.as_secs(),
            "login failure throttle (0 = that dimension off; failed logins are audited either way)"
        );
    }
    let auth_fail = Arc::new(
        rate_limit::AuthFailThrottle::new().with_login_throttle(login_policy, trusted_proxies),
    );
    // [auth.oauth] 在场 → OAuthState 运行态挂 AppState（端点
    // 组装在 build_router_with_identities 按 oauth 在场性并入）。身份表
    // 经 clone 后 Arc 化共享：AuthIdentities 是浅 Clone（store/Lingtai
    // 与 bootstrap 表随 clone 共享），authorize 的登录态判别与 auth_mw
    // 挂载实例行为等价；此处取终态（with_ldap_login/with_cookie_secure
    // 之后的 shaping 全量同源）。鉴权关闭 + oauth 在场的组合已在
    // effective_auth_identities 明确报错——这里 identities 必在场。
    let oauth_state = cfg
        .auth
        .as_ref()
        .and_then(|a| a.oauth.as_ref())
        .map(|oauth_cfg| {
            tracing::info!(
                token_ttl_secs = oauth_cfg.token_ttl_secs,
                "oauth AS enabled (M73): well-known x2 + /oauth/register + /oauth/authorize + /oauth/token + /api/oauth/consent mounted"
            );
            Arc::new(oauth::OAuthState::new(
                oauth_cfg.clone(),
                Arc::new(
                    identities
                        .clone()
                        .expect("鉴权关闭 + oauth 在场已在装配序报错"),
                ),
            ))
        });
    // 系统观测视图装填（R8-F/M118）：auth_mode 判定序 oauth > ldap >
    // token > off——oauth 段在场即鉴权开（互锁保证，不需 token 包裹）；
    // ldap 包进 token 在场判定（ldap-only + auth_token 缺席已在
    // effective_auth_identities 报错，到不了这里——token 位在场
    // 即鉴权开）；token 位直接读 cfg——空串已在 prepare 段被
    // effective_auth_token 拒，到达此处 Some 即有效。
    let auth_mode = if cfg.auth.as_ref().and_then(|a| a.oauth.as_ref()).is_some() {
        "oauth"
    } else if cfg.server.auth_token.is_some()
        && cfg.auth.as_ref().and_then(|a| a.ldap.as_ref()).is_some()
    {
        "ldap"
    } else if cfg.server.auth_token.is_some() {
        "token"
    } else {
        "off"
    }
    .to_string();
    let state = AppState {
        lt,
        governance,
        mcp: MemServer {
            backend,
            default_scope,
            skills_supply: cfg.mcp.skills_supply,
        },
        ldap: ldap_cfg,
        ldap_verifier,
        rate_limiter,
        auth_fail,
        oauth: oauth_state,
        metrics: if cfg.server.metrics_enabled {
            Some(crate::metrics::install())
        } else {
            None
        },
        system_config: crate::api::system::SystemConfigView::from_cfg(&cfg, auth_mode),
    };
    Ok((state, identities, cfg, write_slots))
}

/// 启动段三：后台任务 spawn（角色门）→ router 组装 → bind → 优雅
/// 退出（排空窗口/超时强退/第二击）。
async fn serve_loop(
    cfg: ServeConfig,
    state: AppState,
    identities: Option<auth::AuthIdentities>,
    dream_slot: dream_sched::DreamChatsSlot,
    vision_slot: ingest_sched::VisionSlot,
) -> anyhow::Result<()> {
    // 三调度器归调度器持有者(all/worker)；api 副本零后台
    // 任务(真·无状态,dream/ingest/backup 全收口 worker)
    if cfg.server.role.runs_schedulers() {
        dream_sched::spawn_dream_scheduler_with_chat_slot(state.clone(), &cfg, dream_slot);
        ingest_sched::spawn_ingest_scheduler_with_slot(state.clone(), &cfg, vision_slot);
        // webhook 投递调度器同块（订阅动态增删——恒 spawn，零订阅
        // tick 首查短路）
        webhook_sched::spawn_webhook_scheduler(state.clone(), &cfg);
        // transcripts 保留清理调度器同块（retention_days=0 在
        // spawn 内自短路；硬默认 30 天生效）
        retention_sched::spawn_retention_scheduler(
            state.clone(),
            &cfg.transcripts,
            &cfg.dream.default_user,
        );
        // prospective 到期触发扫描调度器同块（scan_secs=0 在
        // spawn 内自短路；缺省 60 开——无到期行零事件零日志）
        due_sched::spawn_due_scheduler(state.clone(), &cfg.prospective);
        // dream 产出遥测门同块（spec 2026-12-07-monitor-sched：纯消费
        // events 表 encode 事件，零产出签名 + 编码调用错误率 EWMA +
        // 写入时校验失败率 EWMA →
        // monitor.alert；enabled=false/scan_secs=0 在 spawn 内自短路）
        monitor_sched::spawn_monitor_scheduler(state.clone(), &cfg.monitor);
        // events 分级保留调度器同块（spec 2026-12-08-events-retention：
        // 白名单 kind 窗口外清理 + events.pruned 自审计；enabled=false
        // 在 spawn 内自短路；缺省白名单 memory.exposed 30d 开）
        events_retention_sched::spawn_events_retention_scheduler(
            state.clone(),
            &cfg.events_retention,
        );
        // 嵌入回填调度器同块（backfill_secs=0 在 spawn 内自短路；
        // 缺省 300 开——embedder 未配置空转、无缺行、无掉队行零嵌入调用）
        backfill_sched::spawn_backfill_scheduler(state.clone(), cfg.search.backfill_secs);
        // backup 循环同归本块：lt clone 只在跑调度器时发生（api 路径不
        // clone）——spawn 必须在 state 移入 build_router 之前，故从原
        // listener bind 之后上移至此。
        tokio::spawn(backup::backup_loop(
            Arc::clone(&state.lt),
            cfg.backup.interval_secs,
            cfg.backup.keep,
        ));
    }
    // 退出前等在途回写用的门面句柄：state 下面整体移入 build_router，先
    // 留一份（所有角色都留——api 副本同样接检索请求、同样回写）。
    let drain_lt = Arc::clone(&state.lt);
    let app = build_router_with_identities(state, identities);

    let listener = tokio::net::TcpListener::bind(&cfg.server.bind)
        .await
        .with_context(|| format!("bind {}", cfg.server.bind))?;
    tracing::info!(
        addr = %cfg.server.bind,
        data_dir = %cfg.storage.data_dir,
        role = role_name(cfg.server.role),
        "lingtai-server listening (REST /api, UI /, MCP /mcp)"
    );
    // 启动提示：优雅退出语义一行（-l info 起可见）
    tracing::info!(
        drain_secs = SHUTDOWN_DRAIN_SECS,
        touch_wait_secs = SHUTDOWN_TOUCH_WAIT_SECS,
        "graceful shutdown armed: SIGINT/SIGTERM 停止接入新请求，在途请求排空（超时强退），\
         排空后等在途的检索回写至多 {} 秒（排空超时则不等）；停机期内第二信号立即退出",
        SHUTDOWN_TOUCH_WAIT_SECS
    );
    // 优雅退出接线：信号经 watch 广播给两方——axum 的
    // graceful shutdown 触发器（停 accept、排空在途）与 run() 自己的
    // 排空窗口计时。**超时只罩信号后的排空段**，不罩正常服务期（首版
    // 误把 timeout 套在整个 serve future 上：无信号也会在 10s 处被当
    // 排空超时强退——验收脚本段 C 的 serve 活不到断言就死，已修）。
    // 停机期内（排空 + 等回写两段）第二个信号 → warn 一句 + 立即退出。
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(shutdown_sequence(shutdown_tx));
    let shutdown_seen = shutdown_rx.clone();
    // axum 的 WithGracefulShutdown 是 IntoFuture：先转 Future 再 pin，
    // 才能在 select 与排空超时两处以 &mut 复用同一 future。
    // into_make_service_with_connect_info：注入 ConnectInfo<SocketAddr>
    // extension（anon IP 限流的 peer addr 数据源，M101 C5；additive——
    // 路由零变化，既有 handler 不读该 extension 零影响）
    let mut server = std::pin::pin!(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(flag_when(shutdown_rx))
        .into_future()
    );
    let drained = tokio::select! {
        // serve 自行结束（未收信号：listener 报错等罕见路径）
        res = &mut server => Some(res),
        // 信号到达 → 排空窗口开始
        _ = flag_when(shutdown_seen) => None,
    };
    // 排空是否在窗口内完成（serve 自行结束 / 排空成功 → true；排空超时 →
    // false）：只有 true 才往下等回写
    let drained_in_time = match drained {
        Some(res) => {
            res.context("axum serve")?;
            true
        }
        None => {
            let drain = std::time::Duration::from_secs(SHUTDOWN_DRAIN_SECS);
            match tokio::time::timeout(drain, &mut server).await {
                Ok(res) => {
                    res.context("axum serve")?;
                    true
                }
                Err(_) => {
                    tracing::warn!(
                        drain_secs = SHUTDOWN_DRAIN_SECS,
                        "graceful shutdown 超时：在途请求未排空，强制退出（连接被切断）"
                    );
                    tracing::warn!(
                        "排空超时，在途的检索回写不等：随进程退出丢弃（last_accessed_at 可能陈旧，检索不受影响）"
                    );
                    false
                }
            }
        }
    };
    // HTTP 排空之后再等一拍在途的检索回写：命中回写是 fire-and-forget 的
    // spawn，此前随进程退出即丢（last_accessed_at 留陈旧）；至多等
    // SHUTDOWN_TOUCH_WAIT_SECS，超时只 warn——回写本就是尽力而为。排空
    // 超时（强退路径）不等：最坏停机时长仍是 SHUTDOWN_DRAIN_SECS。
    if drained_in_time
        && !drain_lt
            .search
            .wait_touches(std::time::Duration::from_secs(SHUTDOWN_TOUCH_WAIT_SECS))
            .await
    {
        tracing::warn!(
            wait_secs = SHUTDOWN_TOUCH_WAIT_SECS,
            "在途的检索回写未在时限内归零，放弃等待（last_accessed_at 可能陈旧，检索不受影响）"
        );
    }
    tracing::info!("lingtai-server stopped");
    Ok(())
}

/// 优雅退出窗口：SIGINT/SIGTERM 后在途请求的排空时限——超时即
/// 放弃等待（在途连接被 runtime 收尾切断），防单条悬挂请求拖死停机；
/// 也是停机的最坏时长（排空超时后不再等回写）。
const SHUTDOWN_DRAIN_SECS: u64 = 10;

/// 排空成功之后等在途检索回写（命中回写 spawn）归零的时限：超时即放弃
/// 等待（此后仍在途的回写随进程退出丢弃），停机不被回写拖长。
const SHUTDOWN_TOUCH_WAIT_SECS: u64 = 2;

/// watch 置位（true）即 resolve；供 graceful-shutdown 触发器与排空计时
/// 两方共享同一信号事件（各持一个 clone）。
async fn flag_when(mut rx: tokio::sync::watch::Receiver<bool>) {
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
}

/// 信号两段接线：首个 SIGINT/SIGTERM → watch 置位
/// （axum 停 accept + run() 开始排空计时，在途请求继续服务至完成）；
/// **停机期内第二个** SIGINT/SIGTERM（排空或等回写两段都算）→ warn 一句
/// 并立即退出——第二击 = 操作者不愿再等停机。退出码 0（与排空超时强退
/// 同口径，"停止"语义统一，systemd/脚本的成功判定不受影响）。同一对
/// 已注册信号流贯穿两段等待，无重装丢号窗口。
///
/// Windows 移植：无 unix 信号流，
/// 以 `tokio::signal::ctrl_c`（Ctrl+C；Ctrl+Break 未接——保持系统缺省
/// 强杀，类比 unix 侧不接 SIGQUIT）等价两段口径——首击置 watch 排空、
/// 停机期第二击立即退出；unix 路径代码生成零漂移。
async fn shutdown_sequence(shutdown_tx: tokio::sync::watch::Sender<bool>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigint = signal(SignalKind::interrupt()).expect("install SIGINT handler");
        let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
        tokio::select! {
            _ = sigint.recv() => tracing::info!("received SIGINT, draining in-flight requests"),
            _ = sigterm.recv() => tracing::info!("received SIGTERM, draining in-flight requests"),
        }
        let _ = shutdown_tx.send(true);
        tokio::select! {
            _ = sigint.recv() => {}
            _ = sigterm.recv() => {}
        }
        tracing::warn!(
            "second SIGINT/SIGTERM during shutdown (drain or touch wait); exiting immediately (in-flight connections cut)"
        );
        std::process::exit(0);
    }
    #[cfg(windows)]
    {
        use tokio::signal::ctrl_c;
        if ctrl_c().await.is_ok() {
            tracing::info!("received Ctrl+C, draining in-flight requests");
        } else {
            // 安装失败（Err）实际路径：跳过首击日志直接走二段等价退出——
            // 补响亮度，控制流不变（审查 Minor-3）。
            tracing::error!("ctrl_c handler install failed; drain signaling degraded");
        }
        let _ = shutdown_tx.send(true);
        let _ = ctrl_c().await;
        tracing::warn!(
            "second Ctrl+C during shutdown (drain or touch wait); exiting immediately (in-flight connections cut)"
        );
        std::process::exit(0);
    }
}
