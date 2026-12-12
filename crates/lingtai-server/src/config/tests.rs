use super::*;
use lingtai_identity::ldap::validate_ldap;
use lingtai_llm::ChatCfg;
use lingtai_llm::EmbedCfg;
use lingtai_mcp::{DirectBackend, MemServer};
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
use std::sync::Arc;

use crate::auth;
use crate::governance;
use crate::run::{
    effective_auth_identities, effective_auth_token, rate_limit_log_plan,
    reject_removed_auth_section, warn_open_bind,
};
use crate::session_summary;
use crate::storage::{
    StorageKind, dream_default_scope, dream_owner, guard_lock_line, open_lingtai,
    storage_capability_line, wire_query_rewriter,
};
use crate::{AppState, build_router};

fn cfg_with_data_dir(dir: &std::path::Path) -> ServeConfig {
    let mut cfg = ServeConfig::default();
    cfg.storage.data_dir = dir.display().to_string();
    cfg
}

fn parse_cfg(toml: &str) -> ServeConfig {
    toml::from_str(toml).unwrap()
}

// ---- M83：[transcripts] 保留策略配置面 ----

/// （M83，R-M83-1 硬默认）段缺失 = 30 天生效（用户裁定——业界锚点
/// Claude Code cleanupPeriodDays 同款）；显式 0 = 关闭；interval 钳
/// 制在调度器（≥60）。
#[test]
fn transcripts_cfg_hard_default_and_overrides() {
    let d = TranscriptsCfg::default();
    assert_eq!(d.retention_days, 30, "缺省 30 天硬默认（R-M83-1）");
    assert_eq!(d.interval_secs, 3600);
    // 整段缺失 = 缺省值（serde(default)）
    let c = parse_cfg("");
    assert_eq!(c.transcripts, d);
    // 显式关闭
    let c = parse_cfg("[transcripts]\nretention_days = 0\n");
    assert_eq!(c.transcripts.retention_days, 0);
    // 显式覆盖
    let c = parse_cfg("[transcripts]\nretention_days = 90\ninterval_secs = 120\n");
    assert_eq!(
        (c.transcripts.retention_days, c.transcripts.interval_secs),
        (90, 120)
    );
}

// ---- M96：[prospective] 到期触发扫描配置面 ----

/// M96 T3：[prospective] scan_secs 缺省 60 开（无行零事件=事实零漂移，
/// 「写入即生效」产品直觉——dream 调度器缺省开先例）；0=显式关闭。
#[test]
fn config_prospective_scan_secs_default_and_override() {
    assert_eq!(
        ServeConfig::default().prospective.scan_secs,
        60,
        "缺省 60 开"
    );
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.prospective.scan_secs, 60, "段缺失 → 缺省");
    let cfg = parse_cfg("[prospective]\nscan_secs = 0\n");
    assert_eq!(cfg.prospective.scan_secs, 0, "0 = 关");
    let cfg = parse_cfg("[prospective]\nscan_secs = 300\n");
    assert_eq!(cfg.prospective.scan_secs, 300);
}

// ---- 配置面：backend 三态 + [storage.postgres] + [llm.embedding] dims ----

/// 三态其一：缺省 sqlite（R-M3-1）——不写 backend 键时 sqlite，M1 零配置
/// 行为与生效键集都不动。
#[test]
fn config_backend_defaults_to_sqlite() {
    assert_eq!(ServeConfig::default().storage.backend, "sqlite");
    let cfg = parse_cfg("[storage]\ndata_dir = \"/tmp/x\"\n");
    assert_eq!(cfg.storage.backend, "sqlite");
    assert_eq!(cfg.storage.postgres, PostgresCfg::default());
    assert_eq!(cfg.storage.data_dir, "/tmp/x");
}

/// 三态其二：postgres + dsn（+ max_pool）完整解析。
#[test]
fn config_backend_postgres_parses() {
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\ndata_dir = \"./data\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\nmax_pool = 3\n",
    );
    assert_eq!(cfg.storage.backend, "postgres");
    assert_eq!(
        cfg.storage.postgres.dsn.as_deref(),
        Some("postgresql://u:p@h:5432/lingtai")
    );
    assert_eq!(cfg.storage.postgres.max_pool, 3);
    // M16：bm25_backend 未给键取缺省 "pg_search"（PG 形态 BM25 内置）
    assert_eq!(cfg.storage.postgres.bm25_backend, "pg_search");
}

/// M41（Task 2）：serve 侧缺省落点接 `[dream] default_user`——直连
/// `/mcp`（`AppState.mcp.default_scope`，REST `/api/memories` 的 scope
/// 回填同源消费本值）与 encode 落点 `personal:<default_user>` 对齐
///（R-M18-4 owner 链）。缺省 "default" → personal:default（M41 前现状
/// 逐字节零漂移）。改内建缺省需同步 mcp `DirectBackend::with_defaults`
/// 的同值镜像（M42 构造单点，两侧漂移即缺省部署错位）。
#[test]
fn default_scope_follows_dream_default_user() {
    // 缺省形态锁
    assert_eq!(
        dream_default_scope(&ServeConfig::default()),
        "personal:default"
    );
    // default_user="accept" 部署：缺省写点随 encode 落点走 personal:accept
    let cfg = parse_cfg("[dream]\ndefault_user = \"accept\"\n");
    assert_eq!(dream_default_scope(&cfg), "personal:accept");
}

/// M41（Task 3）：direct 面操作者身份同键同源——`dream_owner` 与
/// [`dream_default_scope`] 均派生 `[dream] default_user`（写点与采集
/// owner 同一操作者）；缺省 "default" 现状零漂移（M18 起该面恒
/// "default"），accept 部署 owner=accept（跨租户对称性）。改内建缺省
/// 需同步 mcp `DirectBackend::with_defaults` 的同值镜像（M42 构造
/// 单点，两侧漂移即缺省部署错位）。
#[test]
fn dream_owner_follows_dream_default_user() {
    // 缺省形态锁
    assert_eq!(dream_owner(&ServeConfig::default()), "default");
    // default_user="accept" 部署：direct 面 session_capture 的 owner 位
    let cfg = parse_cfg("[dream]\ndefault_user = \"accept\"\n");
    assert_eq!(dream_owner(&cfg), "accept");
}

/// M16（spec §12.12-5）：`[storage.postgres] bm25_backend`——缺省
/// `pg_search` / 显式 `tantivy`（逃生舱）/ 未知值启动报错（工厂面，
/// serve 与 cli serve 两入口同源经 [`open_lingtai`] 收口——不碰 PG
/// 即可断言：解析先于连接）。
#[test]
fn config_postgres_bm25_backend_values() {
    // 缺省：pg_search
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n",
    );
    assert_eq!(cfg.storage.postgres.bm25_backend, "pg_search");
    // 显式逃生舱
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n\
             bm25_backend = \"tantivy\"\n",
    );
    assert_eq!(cfg.storage.postgres.bm25_backend, "tantivy");
    // 归一面：Bm25Backend::parse（工厂消费的同一收口）
    assert_eq!(
        lingtai_store::pg::Bm25Backend::parse(&cfg.storage.postgres.bm25_backend).unwrap(),
        lingtai_store::pg::Bm25Backend::Tantivy
    );
}

/// M25（spec §12.21）：`[storage.postgres] guard_probe_secs`——缺省
/// 30（守卫连接 split-brain 探活**缺省开启**，语义修订）/ 显式 0
/// （关闭逃生舱，回 M20 行为）/ 显式值解析。
#[test]
fn config_postgres_guard_probe_secs_values() {
    // 缺省 30：未给键（含 PostgresCfg::default）
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n",
    );
    assert_eq!(cfg.storage.postgres.guard_probe_secs, 30);
    assert_eq!(PostgresCfg::default().guard_probe_secs, 30);
    // 显式 0 = 逃生舱关闭
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n\
             guard_probe_secs = 0\n",
    );
    assert_eq!(cfg.storage.postgres.guard_probe_secs, 0);
    // 显式自定义周期
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://u:p@h:5432/lingtai\"\n\
             guard_probe_secs = 15\n",
    );
    assert_eq!(cfg.storage.postgres.guard_probe_secs, 15);
}

// —— M49(spec §1)：role 三值 + env 覆盖 ——

/// 缺省 all 零漂移：不带 role 键的 TOML 解析为 All。
#[test]
fn server_role_defaults_to_all() {
    let cfg: ServeConfig = toml::from_str("").unwrap();
    assert_eq!(cfg.server.role, ServerRole::All);
}

/// 三值解析（lowercase serde）。
#[test]
fn server_role_parses_three_values() {
    for (s, r) in [
        ("all", ServerRole::All),
        ("api", ServerRole::Api),
        ("worker", ServerRole::Worker),
    ] {
        let cfg: ServeConfig = toml::from_str(&format!("[server]\nrole = \"{s}\"\n")).unwrap();
        assert_eq!(cfg.server.role, r);
    }
}

/// 未知取值 serde 层直接拒绝（沿 RerankContext 先例，不静默回退）。
#[test]
fn server_role_unknown_rejected() {
    let r: Result<ServeConfig, _> = toml::from_str("[server]\nrole = \"standby\"\n");
    assert!(r.is_err());
}

/// 调度器归属：all/worker 持调度，api 不持。
#[test]
fn server_role_runs_schedulers_matrix() {
    assert!(ServerRole::All.runs_schedulers());
    assert!(ServerRole::Worker.runs_schedulers());
    assert!(!ServerRole::Api.runs_schedulers());
}

/// env 覆盖优先级 env > toml（spec §1）；非法值明确报错；None/空串不覆盖。
#[test]
fn apply_role_env_override_matrix() {
    let mut cfg = ServeConfig::default();
    apply_role_env_override(&mut cfg, Some("api")).unwrap();
    assert_eq!(cfg.server.role, ServerRole::Api);
    // env > toml：toml 已写 worker，env api 覆盖之
    let mut cfg: ServeConfig = toml::from_str("[server]\nrole = \"worker\"\n").unwrap();
    apply_role_env_override(&mut cfg, Some("api")).unwrap();
    assert_eq!(cfg.server.role, ServerRole::Api);
    // None / 空串：不覆盖
    let mut cfg: ServeConfig = toml::from_str("[server]\nrole = \"worker\"\n").unwrap();
    apply_role_env_override(&mut cfg, None).unwrap();
    apply_role_env_override(&mut cfg, Some("")).unwrap();
    assert_eq!(cfg.server.role, ServerRole::Worker);
    // 非法值
    let mut cfg = ServeConfig::default();
    assert!(apply_role_env_override(&mut cfg, Some("nope")).is_err());
}

/// M49(spec §3)：集群角色仅 PG；api 禁 tantivy(本地索引多副本漂移)。
#[test]
fn validate_cluster_role_rejects_sqlite_cluster_roles() {
    for role in ["api", "worker"] {
        let cfg: ServeConfig = toml::from_str(&format!(
            "[server]\nrole = \"{role}\"\n[storage]\nbackend = \"sqlite\"\n"
        ))
        .unwrap();
        let err = validate_cluster_role(&cfg, None).unwrap_err();
        assert!(err.to_string().contains("仅支持"), "文案应明示仅 PG:{err}");
    }
    // all + sqlite:合法(现状)
    let cfg: ServeConfig = toml::from_str("[storage]\nbackend = \"sqlite\"\n").unwrap();
    assert!(validate_cluster_role(&cfg, None).is_ok());
}

#[test]
fn validate_cluster_role_rejects_api_tantivy() {
    let cfg: ServeConfig = toml::from_str(
        "[server]\nrole = \"api\"\n[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://x/y\"\nbm25_backend = \"tantivy\"\n",
    )
    .unwrap();
    let bm25 = lingtai_store::pg::Bm25Backend::parse("tantivy").unwrap();
    let err = validate_cluster_role(&cfg, Some(bm25)).unwrap_err();
    assert!(
        err.to_string().contains("pg_search"),
        "文案应指路 pg_search:{err}"
    );
    // worker + tantivy:合法(单例本地索引 = 现行为)
    let cfg: ServeConfig = toml::from_str(
        "[server]\nrole = \"worker\"\n[storage]\nbackend = \"postgres\"\n\
             [storage.postgres]\ndsn = \"postgresql://x/y\"\nbm25_backend = \"tantivy\"\n",
    )
    .unwrap();
    assert!(validate_cluster_role(&cfg, Some(bm25)).is_ok());
}

/// 未知 bm25_backend → 工厂启动报错（不静默回退；dsn 给假值即可——
/// 解析先于连接，无网络触碰）。
#[tokio::test]
async fn factory_postgres_unknown_bm25_backend_errors_clearly() {
    let mut cfg = ServeConfig::default();
    cfg.storage.backend = "postgres".into();
    cfg.storage.postgres.dsn = Some("postgresql://u:p@127.0.0.1:1/lingtai".into());
    cfg.storage.postgres.bm25_backend = "lucene".into();
    let err = match open_lingtai(&cfg).await {
        Ok(_) => panic!("未知 bm25_backend 必须报错，不得回退缺省"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains("bm25_backend") && msg.contains("lucene"),
        "错误应指明键与原值：{msg}"
    );
    assert!(
        msg.contains("pg_search") && msg.contains("tantivy"),
        "错误应列出可选值：{msg}"
    );
}

/// `[llm.embedding] dims`（R-M3-6）：可选，缺省 None（工厂取后端缺省）。
#[test]
fn config_embedding_dims_optional() {
    let cfg = parse_cfg(
        "[llm.embedding]\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"bge-m3\"\n",
    );
    assert_eq!(cfg.llm.embedding.as_ref().unwrap().dims, None);
    let cfg = parse_cfg(
        "[llm.embedding]\nbase_url = \"http://127.0.0.1:11434/v1\"\n\
             model = \"bge-m3\"\ndims = 768\n",
    );
    assert_eq!(cfg.llm.embedding.as_ref().unwrap().dims, Some(768));
}

/// `[llm.reranker] format`（M26，R-M26-1）：缺省 "tei"（未配 format 的
/// 既有配置零影响——现状逐字节零漂移）；显式 "cohere" 生效；model
/// 透传键可选（cohere 形态请求携带，未配省略字段）；未知 format 值
/// TOML 解析层直接拒绝（serve 启动明确报错——配置语义明确，不自动
/// 探测）。
#[test]
fn config_reranker_format_default_tei_cohere_overridable_unknown_rejected() {
    // 缺省 tei：段内不写 format 键 = 现状形态
    let cfg = parse_cfg("[llm.reranker]\nbase_url = \"http://127.0.0.1:8080\"\n");
    let rr = cfg.llm.reranker.unwrap();
    assert_eq!(rr.format, lingtai_search::vector::RerankFormat::Tei);
    assert_eq!(rr.model, None);
    // 显式两值 + model 透传键
    let cfg = parse_cfg(
        "[llm.reranker]\nbase_url = \"http://127.0.0.1:8002/v1\"\nformat = \"cohere\"\n\
             model = \"bge-reranker-v2-m3\"\n",
    );
    let rr = cfg.llm.reranker.unwrap();
    assert_eq!(rr.format, lingtai_search::vector::RerankFormat::Cohere);
    assert_eq!(rr.model.as_deref(), Some("bge-reranker-v2-m3"));
    let cfg = parse_cfg("[llm.reranker]\nbase_url = \"http://x:1\"\nformat = \"tei\"\n");
    assert_eq!(
        cfg.llm.reranker.unwrap().format,
        lingtai_search::vector::RerankFormat::Tei
    );
    // 未知值：解析层直接拒绝（启动报错信息列出合法值）
    let err = toml::from_str::<ServeConfig>(
        "[llm.reranker]\nbase_url = \"http://x:1\"\nformat = \"voyager\"\n",
    )
    .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("tei") && msg.contains("cohere"),
        "报错应列出合法值：{msg}"
    );
}

// ---- M23（spec §12.19）：[storage.postgres] graph_backend 配置面 ----

/// 缺省 relational（零漂移——未配置时行为 = M23 前现状逐字节）；
/// 显式两合法值可配。
#[test]
fn config_graph_backend_defaults_to_relational() {
    let cfg = parse_cfg("[storage]\nbackend = \"postgres\"\n");
    assert_eq!(cfg.storage.postgres.graph_backend, "relational");
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\n[storage.postgres]\ngraph_backend = \"age\"\n",
    );
    assert_eq!(cfg.storage.postgres.graph_backend, "age");
    let cfg = parse_cfg(
        "[storage]\nbackend = \"postgres\"\n[storage.postgres]\ngraph_backend = \"relational\"\n",
    );
    assert_eq!(cfg.storage.postgres.graph_backend, "relational");
}

/// M24：`[storage.graph]` 段解析（graph_backend 权威键 +
/// `[storage.graph.neo4j]` 连接参数）；缺省无段 → graph_backend
/// None（回落 postgres 键，零漂移）+ neo4j 全空。
#[test]
fn config_storage_graph_section_parses() {
    let cfg = parse_cfg(
        "[storage]\nbackend = \"sqlite\"\n\
             [storage.graph]\ngraph_backend = \"neo4j\"\n\
             [storage.graph.neo4j]\nuri = \"neo4j://127.0.0.1:17687\"\n\
             user = \"neo4j\"\npassword = \"p\"\n",
    );
    assert_eq!(cfg.storage.graph.graph_backend.as_deref(), Some("neo4j"));
    assert_eq!(
        cfg.storage.graph.neo4j.uri.as_deref(),
        Some("neo4j://127.0.0.1:17687")
    );
    assert_eq!(cfg.storage.graph.neo4j.user.as_deref(), Some("neo4j"));
    assert_eq!(cfg.storage.graph.neo4j.password.as_deref(), Some("p"));
    // 缺省：无段 → None / 全空（回落 [storage.postgres] graph_backend）
    let cfg = parse_cfg("[storage]\nbackend = \"postgres\"\n");
    assert_eq!(cfg.storage.graph.graph_backend, None);
    assert_eq!(cfg.storage.graph.neo4j, Neo4jCfg::default());
}

/// 未知取值启动明确报错（open 链同源收口——不静默回退缺省，R-M23-5
/// 口径；M24 起 "neo4j" 为合法值，未知例改用 "falkordb"）；错误文案
/// 指明键/原值/合法域（含 M24 扩域值）。不可达 DSN：parse 先于连接。
#[tokio::test]
async fn factory_postgres_unknown_graph_backend_errors_clearly() {
    let mut cfg = ServeConfig::default();
    cfg.storage.backend = "postgres".into();
    cfg.storage.postgres.dsn = Some("postgresql://u:p@127.0.0.1:1/lingtai".into());
    cfg.storage.postgres.graph_backend = "falkordb".into();
    let err = match open_lingtai(&cfg).await {
        Ok(_) => panic!("未知 graph_backend 必须报错，不得回退缺省"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(
        msg.contains("graph_backend") && msg.contains("falkordb"),
        "错误应指明键与原值：{msg}"
    );
    assert!(
        msg.contains("relational") && msg.contains("age") && msg.contains("neo4j"),
        "错误应列出全部合法值（M24 扩域）：{msg}"
    );
}

/// AGE 主路径 open 链冒烟（M23）：AGE DSN 真容器（15436 三库矩阵）（`LINGTAI_TEST_AGE_DSN`
/// skip-if-missing 门）——graph_backend="age" 时 open 成功 = 扩展预检
/// + 专用池 + 图就位 + 钩子注入 + 启动 rebuild 全链过；门面邻域查询
/// 可用（空库空集）。**注意**：该容器测试库由 lingtai-graph 的
/// graph_hits 测试串行锁管理——本用例只读（无写入无 truncate），
/// 并发只读安全；AGE 容器业务表清理由其夹具自理。
#[tokio::test]
async fn factory_postgres_age_backend_opens_end_to_end() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_AGE_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_AGE_DSN 未设置，AGE open 链冒烟跳过");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = ServeConfig::default();
    cfg.storage.backend = "postgres".into();
    cfg.storage.data_dir = dir.path().display().to_string();
    cfg.storage.postgres.dsn = Some(dsn);
    // 15436 AGE 库无 pg_search——tantivy 逃生舱（graph 面与 BM25 通道正交）
    cfg.storage.postgres.bm25_backend = "tantivy".into();
    cfg.storage.postgres.graph_backend = "age".into();
    // M25 真用例探活注记（模板，两处同款）：真 PG 用例若尾部
    // DROP FORCE / 掐断守卫连接——不置 guard_probe_secs = 0 则
    // 下一拍探活生产闭包 exit(1) 杀掉整个测试进程（闭包不可注入），
    // 症状是测试进程消失而非断言失败；置 0 = 逃生舱用法，探活
    // 判定逻辑由 lingtai-memory pg_facade 用例的注入回调回归。本用例尾部虽
    // 无 DROP，保守同款（探活任务钉守卫连接至进程存续）。
    cfg.storage.postgres.guard_probe_secs = 0;
    let (lt, _kind) = open_lingtai(&cfg).await.expect("AGE open 链全通");
    let sub = lt.graph_neighborhood(&[], 1, None).await.unwrap();
    assert!(sub.nodes.is_empty(), "空种子空集（门面委托 AGE 后端）");
}

// ---- M24（spec §12.20）：[storage.graph] 配置面 + neo4j open 分派 ----

/// `LINGTAI_TEST_NEO4J_URI`（neo4j://user:pass@host:port）→ 工厂
/// 配置形态（uri/user/password 三键拆出）。
fn neo4j_env_cfg() -> Option<Neo4jCfg> {
    let uri = std::env::var("LINGTAI_TEST_NEO4J_URI").ok()?;
    let (scheme, rest) = uri.split_once("://")?;
    let (userinfo, host) = rest.split_once('@')?;
    let (user, pass) = userinfo.split_once(':')?;
    Some(Neo4jCfg {
        uri: Some(format!("{scheme}://{host}")),
        user: Some(user.to_string()),
        password: Some(pass.to_string()),
    })
}

/// sqlite + age → 明确报错（AGE 图与业务表同库同事务前提，R-M23-2；
/// 文案指路 neo4j/relational——配置语义明确铁则）。
#[tokio::test]
async fn factory_sqlite_age_rejected_clearly() {
    let mut cfg = ServeConfig::default();
    let dir = tempfile::tempdir().unwrap();
    cfg.storage.data_dir = dir.path().display().to_string();
    cfg.storage.graph.graph_backend = Some("age".into());
    let msg = match open_lingtai(&cfg).await {
        Ok(_) => panic!("sqlite + age 必须报错，不得静默组合"),
        Err(e) => format!("{e:#}"),
    };
    assert!(
        msg.contains("age") && msg.contains("仅 postgres 存储可用"),
        "文案指明 age 的存储前提：{msg}"
    );
    assert!(
        msg.contains("neo4j") && msg.contains("relational"),
        "文案指路合法替代：{msg}"
    );
}

/// neo4j 参数缺失：uri/user/password 缺任一 → 启动指名报错（R-M24-2
/// 三键必填——不静默回落 relational）。
#[tokio::test]
async fn factory_neo4j_missing_params_error_names_key() {
    let dir = tempfile::tempdir().unwrap();
    // 全缺 → 点名 uri
    let mut cfg = ServeConfig::default();
    cfg.storage.data_dir = dir.path().display().to_string();
    cfg.storage.graph.graph_backend = Some("neo4j".into());
    let msg = match open_lingtai(&cfg).await {
        Ok(_) => panic!("缺参必须报错，不得静默回落"),
        Err(e) => format!("{e:#}"),
    };
    assert!(
        msg.contains("graph_backend") && msg.contains("uri 未配置"),
        "全缺点名 uri：{msg}"
    );
    // 有 uri 缺 user → 点名 user
    cfg.storage.graph.neo4j.uri = Some("neo4j://127.0.0.1:1".into());
    let msg = match open_lingtai(&cfg).await {
        Ok(_) => panic!("缺参必须报错，不得静默回落"),
        Err(e) => format!("{e:#}"),
    };
    assert!(msg.contains("user 未配置"), "缺 user 点名 user：{msg}");
    // 有 uri/user 缺 password → 点名 password
    cfg.storage.graph.neo4j.user = Some("neo4j".into());
    let msg = match open_lingtai(&cfg).await {
        Ok(_) => panic!("缺参必须报错，不得静默回落"),
        Err(e) => format!("{e:#}"),
    };
    assert!(
        msg.contains("password 未配置"),
        "缺 password 点名 password：{msg}"
    );
}

/// neo4j 连不上（死端口）→ 启动明确报错（R-M24-2：不静默回落
/// relational）；密码不随错误链泄漏（userinfo 脱敏）。
#[tokio::test]
async fn factory_neo4j_unreachable_errors_clearly() {
    let mut cfg = ServeConfig::default();
    let dir = tempfile::tempdir().unwrap();
    cfg.storage.data_dir = dir.path().display().to_string();
    cfg.storage.graph.graph_backend = Some("neo4j".into());
    cfg.storage.graph.neo4j = Neo4jCfg {
        uri: Some("neo4j://neo4j:S3cret-pass@127.0.0.1:1".into()),
        user: Some("neo4j".into()),
        password: Some("x".into()),
    };
    let msg = match open_lingtai(&cfg).await {
        Ok(_) => panic!("死端口必须报错，不得静默回落 relational"),
        Err(e) => format!("{e:#}"),
    };
    assert!(
        msg.contains("graph_backend") && msg.contains("neo4j"),
        "文案点名配置键与后端：{msg}"
    );
    assert!(!msg.contains("S3cret-pass"), "密码不随错误链泄漏：{msg}");
    assert!(msg.contains("***@127.0.0.1:1"), "脱敏 uri 保留定位：{msg}");
}

/// **解耦首例端到端**（R-M24-2：sqlite 库 + Neo4j 图合法组合）：
/// `LINGTAI_TEST_NEO4J_URI` skip-if-missing——open 全链（参数校验 →
/// attach 探测 → sqlite store → 启动 rebuild → 门面挂载）成功，
/// 门面邻域查询委托 Neo4j 后端（空库空集）。
#[tokio::test]
async fn factory_sqlite_neo4j_opens_end_to_end() {
    let Some(n4cfg) = neo4j_env_cfg() else {
        eprintln!("skip-warn: LINGTAI_TEST_NEO4J_URI 未设置，sqlite+neo4j open 链冒烟跳过");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = ServeConfig::default();
    cfg.storage.data_dir = dir.path().display().to_string();
    cfg.storage.graph.graph_backend = Some("neo4j".into());
    cfg.storage.graph.neo4j = n4cfg;
    let (lt, kind) = open_lingtai(&cfg)
        .await
        .expect("sqlite + neo4j open 链全通");
    assert_eq!(kind, StorageKind::Sqlite, "存储面 sqlite 不因图后端改变");
    let sub = lt.graph_neighborhood(&[], 1, None).await.unwrap();
    assert!(sub.nodes.is_empty(), "空种子空集（门面委托 Neo4j 后端）");
}

// ---- M8-T1：[server] auth_token 配置面 + 生效值校验 ----

/// auth_token 可选：缺省/段缺失 = None（鉴权关闭，现状兼容）；显式给值生效。
#[test]
fn config_auth_token_optional() {
    assert_eq!(ServeConfig::default().server.auth_token, None);
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.server.auth_token, None);
    let cfg = parse_cfg("[server]\nauth_token = \"tok-m8\"\n");
    assert_eq!(cfg.server.auth_token.as_deref(), Some("tok-m8"));
    assert_eq!(cfg.server.bind, "0.0.0.0:8420", "未给键取缺省");
}

/// SEC-3（M54 Task 3）：[server] cookie_secure 缺省 false（零漂移——
/// 未配置时登录 cookie 串无 Secure）；显式 true 生效。
#[test]
fn config_server_cookie_secure_optional() {
    assert!(!ServeConfig::default().server.cookie_secure, "缺省 false");
    assert!(
        parse_cfg("[server]\ncookie_secure = true\n")
            .server
            .cookie_secure
    );
    assert!(
        !parse_cfg("[server]\ncookie_secure = false\n")
            .server
            .cookie_secure
    );
}

/// SEC-2（M54 Task 3）：无鉴权 + 非 loopback bind → 警（0.0.0.0 /
/// [::] / 内网 IP 皆非回环）；鉴权在场恒不警——单 token、users 表
/// 多用户、LDAP 三形态都以 bootstrap auth_token 在场为前提
/// （effective_auth_identities 装配序），判定只看本参数即覆盖全部
/// 已鉴权形态。
#[test]
fn warn_open_bind_no_auth_on_open_interface() {
    assert!(warn_open_bind(None, "0.0.0.0:8420"), "无鉴权 + 全网卡应警");
    assert!(warn_open_bind(None, "[::]:8420"), "IPv6 全地址应警");
    assert!(
        warn_open_bind(None, "192.168.1.10:8420"),
        "内网非回环 IP 应警"
    );
    assert!(
        !warn_open_bind(Some("tok-m8"), "0.0.0.0:8420"),
        "鉴权在场不警"
    );
}

/// SEC-2：loopback 三形态不警——SocketAddr 直解（127.0.0.1 / 带方括号
/// [::1]）与 host:port 名字拆分（localhost，ASCII 大小写不敏感；无
/// 方括号 ::1 同路）。
#[test]
fn warn_open_bind_loopback_forms_exempt() {
    assert!(!warn_open_bind(None, "127.0.0.1:8420"));
    assert!(!warn_open_bind(None, "[::1]:8420"));
    assert!(!warn_open_bind(None, "localhost:8420"));
    assert!(
        !warn_open_bind(None, "LOCALHOST:8420"),
        "名字比较大小写不敏感"
    );
    assert!(!warn_open_bind(None, "::1:8420"), "无方括号 IPv6 拆分形态");
}

/// SEC-2：畸形 bind 保守警（两路解析都失败按非 loopback——宁警勿漏）。
#[test]
fn warn_open_bind_malformed_conservative() {
    assert!(warn_open_bind(None, "garbage"));
    assert!(warn_open_bind(None, ""));
    assert!(warn_open_bind(None, "foo:bar"), "非回环主机名保守警");
}

/// 生效值三态：None 放行、非空通过、空串明确报错（文案指引自助修复）。
#[test]
fn effective_auth_token_validation() {
    let mut cfg = ServeConfig::default();
    assert_eq!(effective_auth_token(&cfg).unwrap(), None);
    cfg.server.auth_token = Some("tok-m8".into());
    assert_eq!(
        effective_auth_token(&cfg).unwrap().as_deref(),
        Some("tok-m8")
    );
    cfg.server.auth_token = Some(String::new());
    let err = effective_auth_token(&cfg).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("auth_token"), "{msg}");
    assert!(msg.contains("空串"), "{msg}");
}

/// 字符集校验（M8-T3，T1 评审 Minor 1）：分号/空格/逗号/引号/反斜杠/
/// 控制字符/非 ASCII 一律启动明确报错（文案指引用 openssl 生成）；
/// hex / base64url 天然在白名单内通过。
#[test]
fn effective_auth_token_rejects_unsafe_charset_at_startup() {
    // 合法：hex、base64（含 +/=）、base64url、点划线波浪线
    for ok in [
        "09afAF0182fedcba9876abcdef0123456789abcdef0123456789abcdef012345",
        "tok-m8",
        "abcDEF012._~+/=-",
    ] {
        let mut cfg = ServeConfig::default();
        cfg.server.auth_token = Some(ok.into());
        assert_eq!(
            effective_auth_token(&cfg).unwrap().as_deref(),
            Some(ok),
            "{ok} 应通过字符集校验"
        );
    }
    // 非法：分号（cookie 截断 → 登录静默失败）、空格/制表、控制字符、
    // 非 ASCII、逗号/引号/反斜杠/冒号等白名单外可见字符
    for bad in [
        "tok;injected",
        "tok with space",
        "tok\twith\ttab",
        "tok\u{7}bell",
        "token-中文",
        "a,b",
        "\"quoted\"",
        "back\\slash",
        "host:port",
    ] {
        let mut cfg = ServeConfig::default();
        cfg.server.auth_token = Some(bad.into());
        let err = effective_auth_token(&cfg).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("非法字符"), "{bad}: {msg}");
        assert!(
            msg.contains("openssl rand -hex 32"),
            "{bad}: 文案须指引自助修复：{msg}"
        );
    }
}

// ---- M5-T1：[search] 检索加权配置 ----

/// （M95，spec §3.3）`[mcp]` 节解析：段缺失 = 缺省 `skills_supply: true`
/// （零漂移——既有部署无此节照常供给）；显式 `false` 生效（企业自审
/// 场景关 capabilities 广告）。
#[test]
fn config_mcp_skills_supply_defaults_true_and_overridable() {
    assert!(ServeConfig::default().mcp.skills_supply, "缺省 true");
    // 段缺失 → 缺省（serde(default)，与既有段语义一致）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert!(cfg.mcp.skills_supply, "段缺失 → 缺省 true（零漂移）");
    // 显式 false 生效
    let cfg = parse_cfg("[mcp]\nskills_supply = false\n");
    assert!(!cfg.mcp.skills_supply, "显式 false 生效（企业自审）");
    // 显式 true 同缺省
    let cfg = parse_cfg("[mcp]\nskills_supply = true\n");
    assert!(cfg.mcp.skills_supply);
}

/// 缺省 = 校准落定 0.1/0/τ30（M12，spec §12.8-1 矩阵 + 冻结验收的
/// 联合约束：eval 最优 0/0 与冻结 accept-m5 §1 冲突——该段断言
/// 「缺省 recency 加权在位」（启动日志 `search weighting enabled` +
/// 同分平手下刚访问者反超，w_r=0 即 FAIL）；冻结兼容组合里 (0.1, 0)
/// 逐指标占优——w_c 是实测有害因子（0.1 即压词法 R@5 至 0.844），
/// w_r=0.1 仅 −0.067 且改写 MRR +0.021。R-M5-3 的 0.2/0.2 温和
/// 缺省退役；实测表见 README 调优指南。
#[test]
fn config_search_defaults_mild_and_overridable() {
    assert_eq!(
        ServeConfig::default().search,
        SearchCfg {
            exposure_log: true,
            confidence_hint: true,
            rerank_score_min: 0.0,
            recency_weight: 0.1,
            confidence_weight: 0.0,
            recency_tau_days: 30.0,
            rrf_k: 60,
            bm25_road_weight: 1.0,
            vec_road_weight: 1.0,
            query_rewrite: false,
            rerank_top: 20,
            rerank_context: RerankContext::Plain,
            query_rewrite_roads: RewriteRoads::Bm25,
            hybrid_recall: 30,
            type_weights: None,
            // M91 T3：transcripts 段检索通道缺省关（零漂移铁则）；
            // M91 T5：adjacent_w 缺省 0 = 不扩；M91 T8c：
            // transcript_render 缺省 full（现行渲染零漂移）
            transcript_enabled: false,
            transcript_top_k: 20,
            transcript_budget_tokens: 16_000,
            adjacent_w: 0,
            transcript_render: TranscriptRender::Full,
            backfill_secs: 300,
        },
        "缺省 = 0.1/0/τ30（M12 校准落定：冻结兼容域内最优）"
    );
    // 段缺失 → 缺省（serde(default)，与既有段语义一致）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.search, ServeConfig::default().search);
    // 部分键覆盖：未给键取缺省
    let cfg = parse_cfg("[search]\nrecency_weight = 0.5\n");
    assert_eq!(cfg.search.recency_weight, 0.5);
    assert_eq!(cfg.search.confidence_weight, 0.0);
    assert_eq!(cfg.search.recency_tau_days, 30.0);
    // M91 T5：[search] adjacent_w 缺省 0（不扩）/ 显式覆盖生效
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.search.adjacent_w, 0, "段缺失 → 缺省 0 = 不扩");
    let cfg = parse_cfg("[search]\nadjacent_w = 2\n");
    assert_eq!(cfg.search.adjacent_w, 2);
    // 全键显式 0 = 全关
    let cfg = parse_cfg(
        "[search]\nrecency_weight = 0.0\nconfidence_weight = 0.0\nrecency_tau_days = 0.0\n",
    );
    assert!(cfg.search.weights().all_disabled());
    // 负值钳 0（w_c 负值会把低置信排到前面，属配置错误 → 当 0 关闭）
    let cfg = parse_cfg("[search]\nconfidence_weight = -0.3\nrecency_tau_days = -1\n");
    assert_eq!(cfg.search.weights().confidence_weight, 0.0);
    assert_eq!(cfg.search.weights().recency_tau_days, 0.0);
    assert!(!cfg.search.weights().recency_enabled());
    // 注入形态直查：缺省 recency 因子在位（w_r>0 且 τ>0——冻结
    // accept-m5 §1 的「缺省加权在位」语义）、confidence 因子关；
    // 显式给键仍可全开（能力保留）
    assert!(ServeConfig::default().search.weights().recency_enabled());
    assert!(!ServeConfig::default().search.weights().confidence_enabled());
    let on = parse_cfg("[search]\nrecency_weight = 0.2\nconfidence_weight = 0.2\n");
    assert!(on.search.weights().recency_enabled());
    assert!(on.search.weights().confidence_enabled());
}

/// 渲染模式 `[search] transcript_render`（M91 T8c，R-M91-15）：缺省
/// full = 现行三件套渲染零漂移；显式 plain 生效（消融臂经
/// `LINGTAI_EVAL_EXTRA_TOML` 注入分离渲染增益）；未知值 TOML 解析
/// 即拒（沿 `rerank_context` 枚举先例——配置语义明确，不自动探测）。
#[test]
fn config_search_transcript_render_default_full_overridable() {
    assert_eq!(
        ServeConfig::default().search.transcript_render,
        TranscriptRender::Full,
        "缺省 = full（现行渲染零漂移）"
    );
    // 段缺失 → 缺省（serde(default)）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.search.transcript_render, TranscriptRender::Full);
    // 显式覆盖（消融臂通路）
    let cfg = parse_cfg("[search]\ntranscript_render = \"plain\"\n");
    assert_eq!(cfg.search.transcript_render, TranscriptRender::Plain);
    // 未知枚举值：解析即报错（不静默回退）
    assert!(toml::from_str::<ServeConfig>("[search]\ntranscript_render = \"bogus\"\n").is_err());
}

/// RRF 融合常数 `[search] rrf_k`（M12，spec §12.8-1）：缺省 60；显式
/// 覆盖生效（eval 经 `LINGTAI_EVAL_EXTRA_TOML` 扫参的通路）；0 钳 1
/// （rank 从 1 起，k=0 属退化配置）；负值由 TOML→u32 反序列化直接
/// 拒绝（启动明确报错，不静默回退）。
#[test]
fn config_search_rrf_k_default_overridable_clamped() {
    assert_eq!(
        ServeConfig::default().search.rrf_k,
        60,
        "缺省 = 业界常用 60（与 M2-9 既有行为一致）"
    );
    // 段缺失 → 缺省（serde(default)）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.search.rrf_k(), 60);
    // 显式覆盖
    let cfg = parse_cfg("[search]\nrrf_k = 600\n");
    assert_eq!(cfg.search.rrf_k(), 600);
    // 0 钳 1
    let cfg = parse_cfg("[search]\nrrf_k = 0\n");
    assert_eq!(cfg.search.rrf_k(), 1);
    // 负值 / 非整数：反序列化拒绝（配置错误明确报错）
    assert!(toml::from_str::<ServeConfig>("[search]\nrrf_k = -5\n").is_err());
    assert!(toml::from_str::<ServeConfig>("[search]\nrrf_k = 1.5\n").is_err());
}

/// RRF 两路权重 `[search] bm25_road_weight` / `vec_road_weight`
/// （M27 W2）：缺省 1.0/1.0 = 等权 RRF（现状逐位零漂移）；显式覆盖
/// 生效（eval A/B 经 `LINGTAI_EVAL_EXTRA_TOML` 校准通路——A 组实验
/// 实证等权 RRF 有「双路弱共识挤出单路强命中」缺陷）；0 = 该路
/// 零贡献（条目仍入池分恒 0）；负值钳 0（[`SearchCfg::road_weights`]，
/// 与 [`SearchCfg::weights`] 同口径）；NaN 属配置错误，启动校验
/// 明确报错（[`validate_search_road_weights`]，`run()` 消费）。
#[test]
fn config_search_road_weights_default_unity_overridable_and_validated() {
    assert_eq!(
        ServeConfig::default().search.road_weights(),
        (1.0, 1.0),
        "缺省 (1.0, 1.0) = 等权 RRF 现状零漂移"
    );
    // 段缺失 → 缺省（serde(default)）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.search.road_weights(), (1.0, 1.0));
    assert!(validate_search_road_weights(&cfg).is_ok());
    // 显式覆盖（eval A/B 通路）
    let cfg = parse_cfg("[search]\nbm25_road_weight = 1.5\nvec_road_weight = 0.5\n");
    assert_eq!(cfg.search.road_weights(), (1.5, 0.5));
    assert!(validate_search_road_weights(&cfg).is_ok());
    // 0 = 该路零贡献（合法——非关闭整路召回）
    let cfg = parse_cfg("[search]\nvec_road_weight = 0.0\n");
    assert_eq!(cfg.search.road_weights(), (1.0, 0.0));
    assert!(validate_search_road_weights(&cfg).is_ok());
    // 负值钳 0（配置错误按该路零贡献处理）
    let cfg = parse_cfg("[search]\nbm25_road_weight = -1\n");
    assert_eq!(cfg.search.road_weights(), (0.0, 1.0));
    // NaN：启动校验明确报错（文案含键名与值域指引自助修复）
    let cfg = parse_cfg("[search]\nbm25_road_weight = nan\n");
    assert!(cfg.search.bm25_road_weight.is_nan());
    let err = validate_search_road_weights(&cfg).unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("bm25_road_weight"), "{msg}");
    assert!(msg.contains("≥0"), "{msg}");
    let cfg = parse_cfg("[search]\nvec_road_weight = nan\n");
    let err = validate_search_road_weights(&cfg).unwrap_err();
    assert!(
        format!("{err:#}").contains("vec_road_weight"),
        "vec 键 NaN 同报错"
    );
}

/// M27 校准三键 `[search] rerank_context` / `query_rewrite_roads` /
/// `hybrid_recall`：缺省 plain/bm25/30 = 现状逐字节零漂移（W6 精排
/// 文本恒等嵌入文本 / W3 向量路吃原查询 / W1 两路召回 30）；显式
/// 覆盖生效（eval A/B 经 `LINGTAI_EVAL_EXTRA_TOML` 注入）；未知枚举
/// 值与负值/非整数 usize 由 TOML→serde 解析直接拒绝（沿 `rrf_k`
/// 负值/非整数先例——配置错误明确报错不静默）；`hybrid_recall`
/// 0 钳 1（与 core [`SearchTuning::normalized`] 同口径）。
#[test]
fn config_search_m27_calibration_keys_defaults_overridable() {
    // 缺省 = plain/bm25/30（零漂移铁则）
    let d = ServeConfig::default().search;
    assert_eq!(d.rerank_context, RerankContext::Plain);
    assert_eq!(d.query_rewrite_roads, RewriteRoads::Bm25);
    assert_eq!(d.hybrid_recall, 30);
    assert!(!d.rerank_meta(), "缺省 plain：精排文本 = 嵌入文本形态");
    assert!(!d.rewrite_both(), "缺省 bm25：向量路吃原查询");
    // 段缺失 → 缺省（serde(default)）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.search.rerank_context, RerankContext::Plain);
    assert_eq!(cfg.search.query_rewrite_roads, RewriteRoads::Bm25);
    assert_eq!(cfg.search.hybrid_recall(), 30);
    // 显式覆盖（eval A/B 通路）
    let cfg = parse_cfg(
        "[search]\nrerank_context = \"meta\"\nquery_rewrite_roads = \"both\"\nhybrid_recall = 40\n",
    );
    assert_eq!(cfg.search.rerank_context, RerankContext::Meta);
    assert_eq!(cfg.search.query_rewrite_roads, RewriteRoads::Both);
    assert_eq!(cfg.search.hybrid_recall, 40);
    assert!(cfg.search.rerank_meta());
    assert!(cfg.search.rewrite_both());
    // 0 钳 1（0 条召回属退化配置）
    let cfg = parse_cfg("[search]\nhybrid_recall = 0\n");
    assert_eq!(cfg.search.hybrid_recall(), 1);
    // 未知枚举值：解析即报错（配置语义明确，不自动探测）
    assert!(toml::from_str::<ServeConfig>("[search]\nrerank_context = \"bogus\"\n").is_err());
    assert!(toml::from_str::<ServeConfig>("[search]\nquery_rewrite_roads = \"vec\"\n").is_err());
    // 负值 / 非整数 usize：反序列化拒绝（沿 rrf_k 先例）
    assert!(toml::from_str::<ServeConfig>("[search]\nhybrid_recall = -1\n").is_err());
    assert!(toml::from_str::<ServeConfig>("[search]\nhybrid_recall = 1.5\n").is_err());
}

// ---- M17：[search] query_rewrite 查询改写 ----

/// 查询改写开关 `[search] query_rewrite`（M17，spec §12.13）：缺省
/// false（零漂移——不写键行为不变）；显式 true 生效（注入还要求
/// `[llm.chat]` 在场——双重闸，见 [`wire_query_rewriter`]）。
#[test]
fn search_cfg_query_rewrite_default_off_parses() {
    let cfg = parse_cfg("");
    assert!(!cfg.search.query_rewrite, "缺省 false = 零漂移");
    assert!(!ServeConfig::default().search.query_rewrite);
    let cfg = parse_cfg("[search]\nquery_rewrite = true\n");
    assert!(cfg.search.query_rewrite);
}

/// 双重闸矩阵（R-M17-3）：开关开 + chat 在场 → 注入（explain 带外
/// rewritten_query = mock 改写词，恰 1 次调用）；缺省（键不写）→
/// 不注入——chat 在场也零调用；开关开但无 chat → 能力关闭不报错
/// （降级铁则：检索照常返回，rewritten_query 恒 None）。
#[tokio::test]
async fn wire_query_rewriter_double_gate_matrix() {
    use lingtai_search::index::MemFilter;
    use wiremock::matchers::method;
    use wiremock::{Mock, ResponseTemplate};

    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [{"message": {"content": "改写词"}}]
        })))
        .mount(&server)
        .await;
    let chat_at_mock = ChatCfg {
        base_url: server.uri(),
        model: "test-model".into(),
        api_key: None,
        enable_thinking: None,
    };

    // 开关开 + chat 在场 → 注入生效：explain 带外返回改写词
    let d = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(d.path()).unwrap();
    let mut cfg = ServeConfig::default();
    cfg.search.query_rewrite = true;
    cfg.llm.chat = Some(chat_at_mock.clone());
    wire_query_rewriter(&lt, &cfg);
    let out = lt
        .hybrid_search_explain("q", &MemFilter::default(), None, 5)
        .await
        .unwrap();
    assert_eq!(out.rewritten_query.as_deref(), Some("改写词"));
    assert_eq!(server.received_requests().await.unwrap().len(), 1);

    // 缺省（键不写 = false）→ 不注入：chat 在场也零调用
    let d = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(d.path()).unwrap();
    let mut cfg = ServeConfig::default();
    cfg.llm.chat = Some(chat_at_mock.clone());
    wire_query_rewriter(&lt, &cfg);
    let out = lt
        .hybrid_search_explain("q", &MemFilter::default(), None, 5)
        .await
        .unwrap();
    assert!(out.rewritten_query.is_none(), "缺省 → 未注入");
    assert_eq!(
        server.received_requests().await.unwrap().len(),
        1,
        "零新增 chat 调用"
    );

    // 开关开但无 chat → 降级：不注入不报错（检索照常）
    let d = tempfile::tempdir().unwrap();
    let lt = Lingtai::open(d.path()).unwrap();
    let mut cfg = ServeConfig::default();
    cfg.search.query_rewrite = true;
    wire_query_rewriter(&lt, &cfg);
    let out = lt
        .hybrid_search_explain("q", &MemFilter::default(), None, 5)
        .await
        .unwrap();
    assert!(out.rewritten_query.is_none(), "无 chat → 恒关");
}

// ---- M13-TB：[gen] L0 会话摘要配置 ----

/// 缺省 = l0 开 / 8 会话 / 15 行（spec §12.9-2）；段缺失或部分键 →
/// 缺省；显式覆盖生效（false = 端点 404 语义）。
#[test]
fn config_gen_defaults_and_overrides() {
    assert_eq!(
        ServeConfig::default().r#gen,
        GenCfg {
            l0: true,
            l0_sessions: 8,
            l0_lines: 15
        },
        "缺省 = l0 开 + 8 会话 + 15 行"
    );
    // 段缺失 → 缺省（serde(default)，与既有段语义一致）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.r#gen, GenCfg::default());
    // 部分键覆盖：未给键取缺省
    let cfg = parse_cfg("[gen]\nl0_sessions = 12\n");
    assert!(cfg.r#gen.l0);
    assert_eq!(cfg.r#gen.l0_sessions, 12);
    assert_eq!(cfg.r#gen.l0_lines, 15);
    // 全键显式
    let cfg = parse_cfg("[gen]\nl0 = false\nl0_sessions = 3\nl0_lines = 7\n");
    assert!(!cfg.r#gen.l0, "false = 端点 404（R-M13-6）");
    assert_eq!(cfg.r#gen.l0_sessions, 3);
    assert_eq!(cfg.r#gen.l0_lines, 7);
}

// ---- M14（spec §12.10-4）：[dream] invalidate_on_rewrite 两态 ----

/// 缺省 true（缺省行为变化经用户显式批准——铁则例外裁定）；段缺失/
/// 键缺失 → 缺省；显式 false 生效（= 三态判定仍返回但不执行联动，
/// 联动开关的消费面在 capture 侧，M14-Task B 接线）。
#[test]
fn config_dream_invalidate_on_rewrite_two_states() {
    assert!(
        ServeConfig::default().dream.invalidate_on_rewrite,
        "缺省开（软失效联动）"
    );
    // 段缺失 → 缺省 true（serde(default)，与既有段语义一致）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert!(cfg.dream.invalidate_on_rewrite, "段缺失 → 缺省开");
    // 部分键：本键缺失 → 缺省；其余 dream 键不受扰
    let cfg = parse_cfg("[dream]\naudit_sample = 5\n");
    assert!(cfg.dream.invalidate_on_rewrite);
    assert_eq!(cfg.dream.audit_sample, 5);
    // 显式关
    let cfg = parse_cfg("[dream]\ninvalidate_on_rewrite = false\n");
    assert!(
        !cfg.dream.invalidate_on_rewrite,
        "显式 false = 判定仍返回但不联动"
    );
}

// ---- M43（spec 薄弱点②）：[dream] audit_on_write 两态 ----

/// 缺省 true（R-M43-3 有意行为变更——用户授权链：薄弱点②推进，台账
/// 记翻案锚与成本 caveat）；段缺失/键缺失 → 缺省；显式 false 生效
/// （= encode 钩子整体短路，路径逐字节零漂移）。
#[test]
fn config_dream_audit_on_write_two_states() {
    assert!(
        ServeConfig::default().dream.audit_on_write,
        "缺省开（on-write 横向对账）"
    );
    // 段缺失 → 缺省 true（serde(default)，与既有段语义一致）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert!(cfg.dream.audit_on_write, "段缺失 → 缺省开");
    // 部分键：本键缺失 → 缺省；其余 dream 键不受扰
    let cfg = parse_cfg("[dream]\naudit_sample = 5\n");
    assert!(cfg.dream.audit_on_write);
    assert_eq!(cfg.dream.audit_sample, 5);
    // 显式关
    let cfg = parse_cfg("[dream]\naudit_on_write = false\n");
    assert!(
        !cfg.dream.audit_on_write,
        "显式 false = encode 钩子整体短路（零漂移）"
    );
}

// ---- M44（spec §2.2）：[dream] 晋升级五键 ----

/// M44（spec §2.2/§3.2）晋升级配置面：`promote`（缺省 true，false
/// 整体短路零漂移）/ `promote_scan`（缺省 500，0=关——沿
/// `upgrade_scan` 先例）/ `promote_confidence_floor`（L1 低置信
/// 人审阈，缺省 0.7）/ `generalize_confidence_floor`（L2 人审阈，
/// 缺省 0.8——team 广播面更宽故更严）/ `promote_dedup_sim`（目标库
/// 前置查重下限，缺省 0.6，L1/L2 共用）。三浮点键消费时钳 [0,1]
/// （[`DreamCfg::promote_floors`]——负值→0、>1→1，沿
/// [`SearchCfg::road_weights`] 负值钳 0 先例）；NaN 属配置错误，
/// 启动校验明确报错（[`validate_dream_promote_floats`]，`run()`
/// 消费——沿 [`validate_search_road_weights`] NaN 拒先例）；
/// `promote_scan` 负值/非整数由 TOML→serde 解析直接拒绝（沿
/// `rrf_k` 先例）。
#[test]
fn config_dream_promote_five_keys_defaults_override_clamp_and_nan() {
    // 缺省形态锁：true/500/0.7/0.8/0.6（spec §2.2 表 + §3.2 的 0.8）
    let d = ServeConfig::default().dream;
    assert!(
        d.promote,
        "缺省开（无 project ACL 行的部署全程零动作——缺省零漂移由 ACL 门保证，spec §2.1）"
    );
    assert_eq!(d.promote_scan, 500);
    assert_eq!(d.promote_confidence_floor, 0.7);
    assert_eq!(d.generalize_confidence_floor, 0.8);
    assert_eq!(d.promote_dedup_sim, 0.6);
    // 段缺失 → 缺省（serde(default)）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.dream.promote_floors(), (0.7, 0.8, 0.6));
    assert!(validate_dream_promote_floats(&cfg).is_ok());
    // 显式覆盖：promote=false（第八 pass 整体短路）+ 非缺省 scan/floors
    let cfg = parse_cfg(
        "[dream]\npromote = false\npromote_scan = 100\n\
             promote_confidence_floor = 0.55\ngeneralize_confidence_floor = 0.95\n\
             promote_dedup_sim = 0.75\n",
    );
    assert!(
        !cfg.dream.promote,
        "显式 false = promote_pass 不进（零漂移）"
    );
    assert_eq!(cfg.dream.promote_scan, 100);
    assert_eq!(
        cfg.dream.promote_floors(),
        (0.55, 0.95, 0.75),
        "值域内原样透传"
    );
    assert!(validate_dream_promote_floats(&cfg).is_ok());
    // 越界钳 [0,1]（负值→0、>1→1：配置错误按收边处理不报错——与
    // road_weights 负值钳 0 同口径）
    let cfg = parse_cfg(
        "[dream]\npromote_confidence_floor = -1\n\
             generalize_confidence_floor = 2\npromote_dedup_sim = 7\n",
    );
    assert_eq!(cfg.dream.promote_floors(), (0.0, 1.0, 1.0));
    // NaN：启动校验明确报错（文案含键名——自助修复指引）
    for key in [
        "promote_confidence_floor",
        "generalize_confidence_floor",
        "promote_dedup_sim",
    ] {
        let cfg = parse_cfg(&format!("[dream]\n{key} = nan\n"));
        let err = validate_dream_promote_floats(&cfg).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains(key), "{key} NaN 报错文案含键名：{msg}");
    }
    // promote_scan 负值/非整数：usize 解析直接拒（配置错误明确报错）
    assert!(toml::from_str::<ServeConfig>("[dream]\npromote_scan = -5\n").is_err());
    assert!(toml::from_str::<ServeConfig>("[dream]\npromote_scan = 1.5\n").is_err());
}

// ---- M46（spec 2026-11-24）：[dream.entity_graph] 两键 ----

/// M46 实体图谱配置面：`enabled`（**缺省 false**——逐记忆 LLM 成本
/// 闸门须显式开启，无 promote 式 ACL 门兜底）/ `hops`（缺省 1，
/// T3 查询面消费参数——消费时钳 `1..=2`：0→1、>2→2，
/// [`DreamCfg::entity_graph_hops`]；负值/非整数由 TOML→serde 的 u32
/// 解析直接拒绝，`promote_scan` 先例）。
#[test]
fn config_dream_entity_graph_defaults_override_and_clamp() {
    // 缺省形态锁：关 + hops 1
    let d = ServeConfig::default().dream;
    assert!(!d.entity_graph.enabled, "缺省关（成本闸门）");
    assert_eq!(d.entity_graph.hops, 1);
    assert_eq!(d.entity_graph_hops(), 1);
    // 段缺失 → 缺省（serde(default)）
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert!(!cfg.dream.entity_graph.enabled);
    assert_eq!(cfg.dream.entity_graph_hops(), 1);
    // 显式开启 + 越界 hops
    let cfg = parse_cfg("[dream.entity_graph]\nenabled = true\nhops = 5\n");
    assert!(cfg.dream.entity_graph.enabled);
    assert_eq!(cfg.dream.entity_graph.hops, 5, "原始值透传存储");
    assert_eq!(cfg.dream.entity_graph_hops(), 2, ">2 钳 2（深链爆炸防线）");
    let cfg = parse_cfg("[dream.entity_graph]\nhops = 0\n");
    assert_eq!(cfg.dream.entity_graph_hops(), 1, "0 钳 1（最小跳数收边）");
    let cfg = parse_cfg("[dream.entity_graph]\nhops = 2\n");
    assert_eq!(cfg.dream.entity_graph_hops(), 2, "值域内原样");
    // 负值/非整数：u32 解析直接拒（配置错误明确报错）
    assert!(toml::from_str::<ServeConfig>("[dream.entity_graph]\nhops = -1\n").is_err());
    assert!(toml::from_str::<ServeConfig>("[dream.entity_graph]\nhops = 1.5\n").is_err());
    // 与 [dream] 平级键互不扰（部分段缺省）
    let cfg = parse_cfg("[dream]\naudit_sample = 5\n[dream.entity_graph]\nenabled = true\n");
    assert!(cfg.dream.entity_graph.enabled);
    assert_eq!(cfg.dream.audit_sample, 5);
}

// ---- 参考配置件：config.example.toml / config.server.example.toml ----

/// 递归收集生效键（dotted path；数组元素带 [] 下标；空数组不产键）。
fn effective_keys(v: &toml::Value, prefix: &str, out: &mut Vec<String>) {
    match v {
        toml::Value::Table(t) => {
            for (k, val) in t {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                effective_keys(val, &path, out);
            }
        }
        toml::Value::Array(a) => {
            for item in a {
                effective_keys(item, &format!("{prefix}[]"), out);
            }
        }
        _ => out.push(prefix.to_string()),
    }
}

/// 参考配置件全键清单：结构体族中**有具体缺省值**的键（67 具名——
/// `ingest.agents`/`governance.require_approval`/`server.trusted_proxies`
/// 缺省空数组，不产
/// dotted path，值层由缺省全等断言覆盖）。缺省 = 不写的能力段
/// （`[llm.*]`/`[auth.ldap]`/`[auth.oauth]`/`[search.type_weights]`/
/// `[storage.graph]` 族与可选键如 `server.auth_token`/
/// `dream.encode_prompt`）以注释示例文档化，不在生效集。结构体族新增
/// 键须同步本清单与两件参考配置——本测试族即守卫（键拼错会被 serde
/// 静默吞掉〔结构体族不 deny 未知键〕，生效集比对才是「可解析」的
/// 真守卫；缺省值漂移由缺省全等断言拦截）。
fn reference_config_effective_keys() -> Vec<String> {
    let mut keys: Vec<String> = [
        // [server]
        "server.bind",
        "server.cookie_secure",
        "server.role",
        "server.rate_limit_per_min",
        "server.rate_limit_anon_per_min",
        "server.metrics_enabled",
        // [storage] / [storage.postgres]（sqlite 形态下不生效，值=缺省）
        "storage.backend",
        "storage.data_dir",
        "storage.postgres.max_pool",
        "storage.postgres.bm25_backend",
        "storage.postgres.graph_backend",
        "storage.postgres.guard_probe_secs",
        // [backup]
        "backup.strategy",
        "backup.interval_secs",
        "backup.keep",
        // [dream]
        "dream.schedule_secs",
        "dream.default_user",
        "dream.audit_sample",
        "dream.quality_sample",
        "dream.upgrade_scan",
        "dream.merge_scan",
        "dream.decay_soft_days",
        "dream.decay_hard_days",
        "dream.redact",
        "dream.profile",
        "dream.invalidate_on_rewrite",
        "dream.audit_on_write",
        "dream.promote",
        "dream.promote_scan",
        "dream.promote_confidence_floor",
        "dream.generalize_confidence_floor",
        "dream.promote_dedup_sim",
        // [dream.link] / [dream.entity_graph] / [dream.feedback]
        "dream.link.top_n",
        "dream.link.sim_floor",
        "dream.entity_graph.enabled",
        "dream.entity_graph.hops",
        "dream.feedback.rejected_floor",
        "dream.feedback.actors_floor",
        "dream.feedback.window_days",
        // [gen]
        "gen.l0",
        "gen.l0_sessions",
        "gen.l0_lines",
        // [search]
        "search.exposure_log",
        "search.confidence_hint",
        "search.rerank_score_min",
        "search.recency_weight",
        "search.confidence_weight",
        "search.recency_tau_days",
        "search.rrf_k",
        "search.bm25_road_weight",
        "search.vec_road_weight",
        "search.query_rewrite",
        "search.rerank_top",
        "search.rerank_context",
        "search.query_rewrite_roads",
        "search.hybrid_recall",
        "search.transcript_enabled",
        "search.transcript_top_k",
        "search.transcript_budget_tokens",
        "search.adjacent_w",
        "search.transcript_render",
        "search.backfill_secs",
        // [ingest]（agents 空数组不产键）
        "ingest.interval_secs",
        "ingest.quiet_secs",
        // [webhook]
        "webhook.interval_secs",
        "webhook.batch",
        "webhook.max_attempts",
        "webhook.backoff_base_secs",
        "webhook.backoff_cap_secs",
        "webhook.disable_after_skips",
        // [transcripts] / [mcp] / [prospective] / [monitor]
        "transcripts.retention_days",
        "transcripts.interval_secs",
        "mcp.skills_supply",
        "prospective.scan_secs",
        "monitor.enabled",
        "monitor.scan_secs",
        "monitor.zero_rounds",
        "monitor.ewma_alpha",
        "monitor.error_ratio_max",
        "monitor.cooldown_hours",
        "events_retention.enabled",
        "events_retention.interval_secs",
        "events_retention.retire_days.memory.exposed",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    keys.sort();
    keys
}

/// 能力段的文档存在性守卫：两件参考配置都须以注释示例完整文档化这些段
/// （整段误删即失败；键值语义由生效集比对与缺省全等断言覆盖，此处只
/// 锁「文档化」这件事本身）。
fn assert_capability_sections_documented(raw: &str) {
    for section in [
        "[auth.ldap]",
        "[auth.oauth]",
        "[llm.chat]",
        "[llm.chat_small]",
        "[llm.embedding]",
        "[llm.reranker]",
        "[llm.vision]",
        "[search.type_weights]",
        "[storage.graph]",
        "[storage.graph.neo4j]",
        "[ingest.roots]",
    ] {
        let documented = format!("# {section}");
        assert!(
            raw.contains(documented.as_str()),
            "能力段 {section} 须以注释示例完整文档化"
        );
    }
}

/// 参考配置件锁（本地件）：「全部文档化键可解析 + 缺省值与代码缺省
/// 一致」——生效键集 = 全键清单（80 具名键），整件解析值与
/// [`ServeConfig::default`] **全等**（复制本件为 config.toml 即得缺省
/// 行为）。
#[test]
fn example_config_effective_keys_frozen() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
    let raw = std::fs::read_to_string(path).unwrap();
    let val: toml::Value = toml::from_str(&raw).unwrap();
    let mut keys = Vec::new();
    effective_keys(&val, "", &mut keys);
    keys.sort();
    assert_eq!(
        keys,
        reference_config_effective_keys(),
        "config.example.toml 生效键集 = 全键清单（能力段以注释示例文档化，\
         不进生效集——键拼错/漏文档化/多键即此断言失败）"
    );
    let cfg: ServeConfig = toml::from_str(&raw).unwrap();
    assert_eq!(
        cfg,
        ServeConfig::default(),
        "config.example.toml 生效值须与代码缺省全等（缺省值漂移即此断言失败）"
    );
    assert_capability_sections_documented(&raw);
}

/// M82：chat_small/vision 缺省 None（零漂移）；配齐时逐字段解析。
/// （配齐侧经 parse_cfg 走 ServeConfig：`[llm]` 是根表键，直接
/// `from_str::<LlmCfg>` 会被 serde 当未知键忽略而全 None——同 mod
/// 既有 llm 段用例同口径经 `cfg.llm` 断言。）
#[test]
fn llm_cfg_small_and_vision_parse() {
    let none: LlmCfg = toml::from_str("").unwrap();
    assert!(none.chat_small.is_none() && none.vision.is_none());
    let cfg = parse_cfg(
        r#"
[llm]
[llm.chat]
base_url = "http://m:1/v1"
model = "main"
[llm.chat_small]
base_url = "http://s:2/v1"
model = "small"
api_key = "k"
[llm.vision]
base_url = "http://v:3/v1"
model = "vlm"
"#,
    );
    assert_eq!(cfg.llm.chat_small.as_ref().unwrap().model, "small");
    assert_eq!(cfg.llm.vision.as_ref().unwrap().model, "vlm");
}

/// 参考配置件锁（PG 模板件）：生效键集 = 全键清单 + `storage.postgres.dsn`
/// 占位（81 具名键——与本地件同清单，部署差异仅 `storage.backend` 值
///（"postgres"）与 dsn 两处），其余键生效值与代码缺省全等。
#[test]
fn server_example_template_parses() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../config.server.example.toml"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    let val: toml::Value = toml::from_str(&raw).unwrap();
    let mut keys = Vec::new();
    effective_keys(&val, "", &mut keys);
    keys.sort();
    let mut manifest = reference_config_effective_keys();
    manifest.push("storage.postgres.dsn".into());
    manifest.sort();
    assert_eq!(
        keys, manifest,
        "config.server.example.toml 生效键集 = 全键清单 + dsn 占位\
         （键拼错/漏文档化/多键即此断言失败）"
    );
    let cfg: ServeConfig = toml::from_str(&raw).unwrap();
    assert_eq!(cfg.storage.backend, "postgres");
    assert!(cfg.storage.postgres.dsn.is_some(), "模板应带 dsn 占位");
    let mut expect = ServeConfig::default();
    expect.storage.backend = "postgres".into();
    expect.storage.postgres.dsn = cfg.storage.postgres.dsn.clone();
    assert_eq!(
        cfg, expect,
        "PG 参考件除 backend=postgres 与 dsn 占位外，全键生效值 = 代码缺省"
    );
    assert_capability_sections_documented(&raw);
}

/// M54 SEC-4 静态断言：集群形态 nginx 样例的 access log 不落 query
/// string。`?token=<t>` 是浏览器登录官方姿势，`$request`（完整请求
/// 行，含 query string）出现在 log_format = 明文 token 进日志文件。
/// 断言面精确到 **log_format 指令段**（自 `log_format` 起至 `;` 止）
/// ——`$request` 在别处出现不违规（如未来加 `proxy_set_header
/// X-Original-Request` 之类）；同因 `$args`/`$query_string` 一并禁
/// （三者是仅有的带 query string 的内建变量）。缺省 `combined`
/// 格式记 `$request`，故还断言 log_format 必须显式在场。
#[test]
fn cluster_nginx_log_format_omits_query_string() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/nginx.conf"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    // 抽取每个 log_format 指令段（跨行安全：吃到分号为止）
    let mut spans: Vec<&str> = Vec::new();
    let mut rest = raw.as_str();
    while let Some(i) = rest.find("log_format") {
        let after = &rest[i..];
        let end = after
            .find(';')
            .expect("environments/cluster/nginx.conf 的 log_format 指令须以 ; 结束");
        spans.push(&after[..end]);
        rest = &after[end..];
    }
    assert!(
        !spans.is_empty(),
        "nginx.conf 必须显式声明 log_format（缺省 combined 记 $request = 明文 token 落日志）"
    );
    for span in &spans {
        assert!(
            span.contains("$uri"),
            "log_format 须记 $uri（归一化路径，不含 query string）：{span}"
        );
        for banned in ["$request", "$args", "$query_string"] {
            assert!(
                !span.contains(banned),
                "log_format 不得记录带 query string 的变量 {banned}（?token= 明文凭证落日志）：{span}"
            );
        }
    }
}

/// 集群栈故障转移时效：api 容器挂掉后其 IP 被回收，nginx 对该 peer
/// 的 connect 是黑洞而非拒绝——缺省 `proxy_connect_timeout`（60s）下，
/// 轮到该 peer 的请求要吊到 nginx 放弃才换台重试（实机冒烟：缺省下
/// 10 次请求 2 次在客户端超时）。须显式设不超过 3s 的连接超时。
#[test]
fn cluster_nginx_connect_timeout_is_bounded() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/nginx.conf"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    let secs = raw
        .lines()
        .filter_map(|l| l.trim().strip_prefix("proxy_connect_timeout "))
        .find_map(|v| v.trim_end_matches(';').trim().strip_suffix('s'))
        .and_then(|n| n.parse::<u64>().ok())
        .expect("environments/cluster/nginx.conf 须显式设 proxy_connect_timeout（故障转移时效）");
    assert!(
        secs <= 3,
        "proxy_connect_timeout 须 ≤3s（api 挂掉后及时换台）：{secs}s"
    );
}

/// 匿名限流经反代后按客户端分窗的前提：nginx 追加客户端地址（api 侧
/// 配了 `[server] trusted_proxies` 才采信）。nginx 缺省不传该头——api
/// 看到的只有 nginx 那一个对端地址，全部客户端共用一个窗。
#[test]
fn cluster_nginx_forwards_client_address() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/nginx.conf"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    assert!(
        raw.lines()
            .any(|l| l.trim() == "proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;"),
        "environments/cluster/nginx.conf 须追加 X-Forwarded-For（匿名限流经反代后按客户端分窗）"
    );
}

/// nginx 启动时解析 upstream 主机名：任一 api 容器不在（未起 / 正在重启）
/// 即 `[emerg] host not found in upstream` 起不来（实机冒烟复现：停掉
/// api-1 后重启 nginx 进重启循环）。故 api 须带 healthcheck，nginx 须等
/// 两台 api 都健康再启动——把「拉起顺序」这条常见路径堵住；nginx 自身
/// 重启撞上 api 缺席仍是开源 nginx 的已知边界（文档记档）。
#[test]
fn cluster_nginx_waits_for_healthy_apis() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/docker-compose.yml"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    let block = |name: &str| {
        raw.split(&format!("\n  {name}:\n"))
            .nth(1)
            .and_then(|rest| rest.split("\n\n").next())
            .unwrap_or_else(|| panic!("compose 须有 {name} 服务块"))
            .to_string()
    };
    for api in ["lingtai-api-1", "lingtai-api-2"] {
        assert!(
            block(api).contains("healthcheck:"),
            "{api} 须带 healthcheck：\n{}",
            block(api)
        );
    }
    let nginx = block("nginx");
    assert_eq!(
        nginx.matches("condition: service_healthy").count(),
        2,
        "nginx 须等两台 api 都健康再启动：\n{nginx}"
    );
}

/// 生产样例的 db 与测试矩阵、集群参考栈同镜像：`lingtai-pg17-all`
/// （PG17 + pg_search + AGE + vector），卷挂载匹配它的经典数据目录布局。
/// 第三方浮动 tag 会随上游换代断样例——`paradedb/paradedb:latest` 在
/// 2026-12 已是 PG19 镜像，数据目录换了位置，挂在
/// `/var/lib/postgresql/data` 的卷会让 db 起不来、整份样例不可用。
#[test]
fn production_sample_db_uses_the_tested_pg_image() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../deploy/compose/docker-compose.yml"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    let db = raw
        .split("\n  db:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("样例须有 db 服务块");
    assert!(
        db.contains("image: lingtai-pg17-all:latest"),
        "db 须用测试矩阵同镜像 lingtai-pg17-all：\n{db}"
    );
    assert!(
        db.contains("pgdata:/var/lib/postgresql/data\n"),
        "db 卷须挂在 /var/lib/postgresql/data（pg17-all 的数据目录布局）：\n{db}"
    );
    assert!(
        db.contains("shared_preload_libraries=pg_search"),
        "pg_search 须预加载：\n{db}"
    );
}

/// 集群镜像零参启动契约：compose 不写 `command`，容器入口 = 镜像的
/// ENTRYPOINT + CMD——镜像必须自带 `CMD ["serve", "--config", …]`，
/// 否则起的是裸 `lingtai`（打印 help 退出码 2，`restart: always` 下成
/// 重启循环）；配置文件由 compose 挂到 `/app/config.toml`，CMD 须显式
/// 指向它（serve 无配置路径环境变量，缺省会退回 sqlite）。
#[test]
fn cluster_image_defaults_to_serve() {
    let dockerfile = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/Dockerfile"
    );
    let raw = std::fs::read_to_string(dockerfile).unwrap();
    let cmd = raw
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("CMD "))
        .expect(
            "environments/cluster/Dockerfile 须有 CMD（compose 不写 command——零参启动即 serve）",
        );
    // JSON 数组形态的引号内片段（split 后奇数位）
    let args: Vec<&str> = cmd.split('"').skip(1).step_by(2).collect();
    assert_eq!(
        args.first().copied(),
        Some("serve"),
        "CMD 须启动 serve 子命令：{cmd}"
    );
    let compose = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/docker-compose.yml"
    );
    let compose = std::fs::read_to_string(compose).unwrap();
    assert!(
        compose.contains(":/app/config.toml:ro"),
        "compose 须把共享配置挂到 /app/config.toml"
    );
    assert!(
        args.windows(2)
            .any(|w| w == ["--config", "/app/config.toml"]),
        "CMD 须经 --config 指向 compose 挂载点 /app/config.toml：{cmd}"
    );
}

/// 集群镜像须能用 classic builder 构建：参考开发机的 docker CLI 不带
/// buildx 组件，BuildKit 不可用——`RUN --mount=type=cache` 这类
/// BuildKit 专用语法会让 README 的构建命令直接失败（与根 Dockerfile
/// 「不做依赖分层缓存」的取舍同口径）。
#[test]
fn cluster_image_builds_without_buildkit() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/Dockerfile"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    for (i, line) in raw.lines().enumerate() {
        let code = line.split('#').next().unwrap_or("");
        assert!(
            !code.contains("--mount=") && !code.contains("# syntax="),
            "第 {} 行用了 BuildKit 专用语法（classic builder 构建失败）：{line}",
            i + 1
        );
    }
}

/// 两个官方镜像须自带 PG17 的 pg_dump：PG 形态快照是 pg_dump -Fc 子进程，
/// 镜像缺它则容器内快照逐轮失败（bookworm 自带的 Debian 客户端是 15，拒转储
/// PG17 服务端）。断言面 = 取件的 postgres 阶段、二进制与 libpq 的拷贝行。
#[test]
fn shipped_images_bundle_pg_dump_17() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Dockerfile");
    let cluster = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/Dockerfile"
    );
    for (path, stage) in [
        (root, "FROM postgres:17-bookworm AS pgclient"),
        (cluster, "FROM postgres:17-trixie AS pgclient"),
    ] {
        let raw = std::fs::read_to_string(path).unwrap();
        // 续行拼成逻辑指令后剔注释——注释里提到 pg_dump 不算数
        let code: Vec<String> = raw
            .replace("\\\n", " ")
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        assert!(
            code.iter().any(|l| l == stage),
            "{path} 须有取 pg_dump 17 的阶段：{stage}"
        );
        assert!(
            code.iter()
                .any(|l| l.contains("/usr/lib/postgresql/17/bin/pg_dump")
                    && l.contains("/usr/lib/postgresql/17/bin/pg_restore")),
            "{path} 须从 postgres 阶段拷出 pg_dump 与 pg_restore"
        );
        assert!(
            code.iter()
                .any(|l| l.contains("cp -L") && l.contains("libpq.so.5")),
            "{path} 须解引用符号链接拷出 libpq"
        );
        // 拷进指定目录的逻辑指令（去掉 COPY --from=pgclient 前缀后的正文）
        let copied_to = |dir: &str| -> Vec<&str> {
            code.iter()
                .filter(|l| l.starts_with("COPY --from=pgclient ") && l.ends_with(dir))
                .map(String::as_str)
                .collect()
        };
        let into_path = copied_to("/usr/local/bin/").join("\n");
        for tool in ["/opt/pgbin/pg_dump", "/opt/pgbin/pg_restore"] {
            assert!(
                into_path.contains(tool),
                "{path} 须把 {tool} 落到 PATH（/usr/local/bin）"
            );
        }
        assert!(
            copied_to("/usr/local/lib/")
                .iter()
                .any(|l| l.contains("/opt/pglib/libpq.so.5")),
            "{path} 须把 libpq 落进运行层"
        );
        assert!(
            code.iter().any(|l| l == "RUN ldconfig"),
            "{path} 须 ldconfig 登记 /usr/local/lib 的 libpq"
        );
    }
}

/// 集群栈的 db 与测试矩阵同镜像：`lingtai-pg17-all`（PG17 + pg_search
/// 0.27 + AGE + vector，经典数据目录布局）。第三方浮动 tag 会随上游
/// 换代断栈——`paradedb/paradedb:latest` 在 2026-12 已是 PG19 镜像，
/// 入口脚本拒收挂在 `/var/lib/postgresql/data` 的卷，db 起不来、整栈
/// 不可用。
#[test]
fn cluster_db_uses_the_tested_pg_image() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../environments/cluster/docker-compose.yml"
    );
    let raw = std::fs::read_to_string(path).unwrap();
    let db = raw
        .split("\n  db:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("compose 须有 db 服务块");
    assert!(
        db.contains("image: lingtai-pg17-all:latest"),
        "db 须用测试矩阵同镜像 lingtai-pg17-all：\n{db}"
    );
    assert!(
        db.contains("shared_preload_libraries=pg_search"),
        "pg_search 须预加载：\n{db}"
    );
}

// ---- 工厂：backend 分流与报错文案（R-M3-1：明确报错，不静默回退） ----

/// 三态其三：backend=postgres 而 dsn 缺失 → 明确报错（不碰 PG 即可断言）。
#[tokio::test]
async fn factory_postgres_without_dsn_errors_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = cfg_with_data_dir(dir.path());
    cfg.storage.backend = "postgres".into();
    cfg.storage.postgres.dsn = None;
    let err = match open_lingtai(&cfg).await {
        Ok(_) => panic!("backend=postgres 无 dsn 必须报错，不得回退 sqlite"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(msg.contains("dsn"), "报错应指明缺 dsn：{msg}");
    assert!(msg.contains("postgres"), "{msg}");
    assert!(msg.contains("回退"), "报错应注明不回退：{msg}");
}

/// 未知 backend 取值：明确报错（拼写错误不得静默落到 sqlite）。
#[tokio::test]
async fn factory_unknown_backend_errors() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = cfg_with_data_dir(dir.path());
    cfg.storage.backend = "mysql".into();
    let err = match open_lingtai(&cfg).await {
        Ok(_) => panic!("未知 backend 必须报错"),
        Err(e) => e,
    };
    let msg = format!("{err:#}");
    assert!(msg.contains("mysql"), "报错应回显取值：{msg}");
    assert!(msg.contains("sqlite") && msg.contains("postgres"), "{msg}");
}

/// 缺省 sqlite 走通全路径（M1 行为不动）：开库 + 快照 .db + dims 透传
/// （缺省 1024：维度不符的查询向量被 R-M3-6 守卫明确拒绝）。
#[tokio::test]
async fn factory_sqlite_default_opens_and_wires_dims() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = cfg_with_data_dir(dir.path());
    let (lt, kind) = open_lingtai(&cfg).await.unwrap();
    assert_eq!(kind, StorageKind::Sqlite);
    let err = lt
        .store
        .knn(
            &[0.1, 0.2, 0.3],
            1,
            &lingtai_store::backend::KnnFilter::visible(),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("dims"),
        "缺省 dims=1024 应透传到后端（R-M3-6）：{err:#}"
    );
    let snap = lt.snapshot().await.unwrap();
    assert!(
        snap.file_name().unwrap().to_string_lossy().ends_with(".db"),
        "sqlite 快照应保持 .db"
    );
}

/// PG 工厂集成（挂 LINGTAI_TEST_PG_DSN，未设 skip-warn）：自建独立临时库
/// ——lingtai-memory 的 PG 用例共享 lingtai_test 且以**进程内**锁串行，
/// 跨 crate 测试进程无法共享该锁，独立库杜绝互踩。M16：该容器
///（pgvector:pg16，无 pg_search）显式 `bm25_backend = "tantivy"`
/// 逃生舱（= M16 前现状；pg_search 主路径工厂由 pg.rs 的
/// pgsearch 容器用例承载）。
#[tokio::test]
async fn factory_pg_backend_integration_env_gated() {
    let Ok(dsn) = std::env::var("LINGTAI_TEST_PG_DSN") else {
        eprintln!("skip-warn: LINGTAI_TEST_PG_DSN 未设置，PG 工厂集成用例跳过");
        return;
    };
    let admin = sqlx::PgPool::connect(&dsn).await.unwrap();
    let db = format!("lingtai_test_serve_{}", std::process::id());
    sqlx::query(&format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
    sqlx::query(&format!("CREATE DATABASE {db}"))
        .execute(&admin)
        .await
        .unwrap();
    let isolated = dsn
        .rsplit_once('/')
        .map(|(prefix, _)| format!("{prefix}/{db}"))
        .expect("LINGTAI_TEST_PG_DSN 非 URL 形");

    let mut cfg = ServeConfig::default();
    cfg.storage.backend = "postgres".into();
    cfg.storage.postgres.dsn = Some(isolated);
    cfg.storage.postgres.max_pool = 2;
    // M16：15436 容器无 pg_search——显式 tantivy 逃生舱（R-M16-1 前
    // 现状；缺省 pg_search 会在该容器上启动报错）
    cfg.storage.postgres.bm25_backend = "tantivy".into();
    // M25 真用例探活注记（模板，两处同款）：真 PG 用例若尾部
    // DROP FORCE / 掐断守卫连接——不置 guard_probe_secs = 0 则
    // 下一拍探活生产闭包 exit(1) 杀掉整个测试进程（闭包不可注入），
    // 症状是测试进程消失而非断言失败；置 0 = 逃生舱用法，探活
    // 判定逻辑由 lingtai-memory pg_facade 用例的注入回调回归。本用例末尾即
    // DROP DATABASE WITH (FORCE) 掐断守卫——正是该形态，必须置 0。
    cfg.storage.postgres.guard_probe_secs = 0;
    cfg.llm.embedding = Some(EmbedCfg {
        base_url: "http://127.0.0.1:9/v1".into(),
        model: "test-embed".into(),
        api_key: None,
        dims: Some(2),
        query_prefix: None,
    });
    let dir = tempfile::tempdir().unwrap();
    cfg.storage.data_dir = dir.path().display().to_string();

    let (lt, kind) = open_lingtai(&cfg)
        .await
        .expect("backend=postgres + dsn 应连上（独立临时库）");
    assert_eq!(kind, StorageKind::Postgres);

    // M4-B3：PG 后端经 /api/* 中间件上报 x-lingtai-storage: postgres
    // （oneshot 直驱 build_router，与 sqlite 侧集成测试同一断言口径）
    {
        use tower::ServiceExt;
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router(AppState {
            lt: Arc::clone(&lt),
            governance: governance::GovernanceGate::default(),
            session_summary: session_summary::GenState::default(),
            mcp: MemServer {
                backend,
                default_scope: "personal:default".into(),
                skills_supply: true,
            },
            ldap: None,
            ldap_verifier: None,
            rate_limiter: None,
            auth_fail: std::sync::Arc::new(crate::rate_limit::AuthFailThrottle::new()),
            oauth: None,
            metrics: None,
            system_config: crate::api::system::SystemConfigView::from_cfg(
                &crate::config::ServeConfig::default(),
                "token".into(),
            ),
        });
        let resp = app
            .oneshot(
                axum::extract::Request::builder()
                    .uri("/api/index?max_lines=1")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(
            resp.headers()
                .get("x-lingtai-storage")
                .and_then(|v| v.to_str().ok()),
            Some("postgres"),
            "PG 后端应上报 x-lingtai-storage: postgres"
        );
    }

    // dims 经工厂透传（R-M3-6）：[llm.embedding] dims=2 → 维度不符报错
    let err = lt
        .store
        .knn(
            &[0.1, 0.2, 0.3],
            1,
            &lingtai_store::backend::KnnFilter::visible(),
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("dims"),
        "dims=2 应透传到 PG 后端：{err:#}"
    );

    // 数据面通：add → get（独立库，写不入共享测试库）
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: Some("工厂集成".into()),
            body: "PG 工厂集成测试正文".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        })
        .await
        .unwrap();
    assert!(lt.get(&m.id).await.unwrap().is_some());

    drop(lt);
    sqlx::query(&format!("DROP DATABASE {db} WITH (FORCE)"))
        .execute(&admin)
        .await
        .unwrap();
}

// ---- 启动能力日志（M3-4） ----

#[test]
fn storage_capability_line_matches_backend() {
    assert_eq!(
        storage_capability_line(StorageKind::Sqlite),
        "storage=sqlite vectors=sqlite-vec"
    );
    assert_eq!(
        storage_capability_line(StorageKind::Postgres),
        "storage=postgres vectors=pgvector"
    );
}

/// M20 守卫日志行内容锁定：字面量断言（非同源 format! 重放）——
/// core 换 key 而忘改文案/反之，此测试即红。M49：行附 role
/// （spec §2 持锁角色 = 调度器持有者，worker/all 可辨）。
#[test]
fn guard_lock_line_locks_key_hex() {
    assert_eq!(
        guard_lock_line(ServerRole::All),
        "advisory lock acquired (key 0x4c494e4754410014, role=all)"
    );
    assert_eq!(
        guard_lock_line(ServerRole::Worker),
        "advisory lock acquired (key 0x4c494e4754410014, role=worker)"
    );
}

// ---- M15：[auth] 段收窄（R-M15-3 → M50 R-M50-I1）+ DB 双源身份（R-M15-2） ----

/// `[auth]` 段探测：段缺失 → `None`（现状兼容）；空段 →
/// `Some(AuthSection { ldap: None })`（仍触发 M15 启动报错，见
/// [`reject_removed_auth_section`]）；旧 tokens/admins 等键 → M50 起
/// `deny_unknown_fields` 在 TOML 解析层即拒（M50 前是解析吞下 +
/// 启动报错——现为解析即报错，更早且指名键）。
#[test]
fn config_auth_section_presence_detection() {
    assert_eq!(ServeConfig::default().auth, None);
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.auth, None, "段缺失 = None（现状兼容）");
    // 空段也算出现（[auth] 一行即触发启动报错）
    let cfg = parse_cfg("[auth]\n");
    assert_eq!(
        cfg.auth,
        Some(AuthSection {
            ldap: None,
            oauth: None
        }),
        "空段 = 段出现（ldap 未配 → M15 路径）"
    );
    // 旧形态：未知键 TOML 解析层即拒（R-M50-I1 窄结构）
    let err = toml::from_str::<ServeConfig>("[auth]\nadmins = [\"root\"]\n").unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("admins"), "报错指名未知键：{msg}");
    // 旧 [auth.tokens] 形态仍报错（零漂移——报错时机前移到解析层）
    let err = toml::from_str::<ServeConfig>("[auth.tokens]\ntok-alice = \"alice\"\n").unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("tokens"), "旧 [auth.tokens] 解析即拒：{msg}");
}

/// `[auth.oauth]` TOML 解析面（经 [`crate::ServeConfig`] 全量解析，
/// 沿本模块 `parse_cfg`/`ldap_of` 同款口径）：合法键直解 + 缺省
/// （ttl=3600）+ 未知键 `deny_unknown_fields` 解析层即拒（沿
/// R-M50-I1 窄结构语义——新键即合法键。未知键仍拒）。
#[test]
fn oauth_cfg_parses_and_denies_unknown() {
    let cfg: crate::ServeConfig = toml::from_str(
        "[auth.oauth]\nsigning_key = \"0123456789abcdef0123456789abcdef\"\
             \ntoken_ttl_secs = 120\n",
    )
    .unwrap();
    let oauth = cfg
        .auth
        .expect("[auth] 段出现")
        .oauth
        .expect("[auth.oauth] 子段出现");
    assert_eq!(oauth.signing_key.len(), 32);
    assert_eq!(oauth.token_ttl_secs, 120);
    // 缺省：只给 signing_key → token_ttl_secs=3600
    let cfg: crate::ServeConfig =
        toml::from_str("[auth.oauth]\nsigning_key = \"0123456789abcdef0123456789abcdef\"\n")
            .unwrap();
    assert_eq!(
        cfg.auth.unwrap().oauth.unwrap().token_ttl_secs,
        3600,
        "ttl 缺省 3600"
    );
    // 未知键解析层即拒且报错指名键
    let err =
        toml::from_str::<crate::ServeConfig>("[auth.oauth]\nissuer_root = \"x\"\n").unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("issuer_root"), "报错指名未知键：{msg}");
}

/// `[auth]` 段启动报错（R-M15-3）：文案含迁移指引关键词——已移除声明、
/// bootstrap 超管入口、POST /api/users 重建路径、UI /users 页（Task B
/// 落地后该指引真实可走——启动指引文案自愈确认）、README 指引；段缺失
/// 时该检查静默通过（鉴权关态不受扰）。M50 起 `[auth.ldap]` 在场 = 合法
/// 新形态，不再视为旧段残留（M15 报错只收空段）。
#[test]
fn reject_removed_auth_section_message_guides_migration() {
    let mut cfg = ServeConfig::default();
    assert!(
        reject_removed_auth_section(&cfg).is_ok(),
        "段缺失 = 现状兼容"
    );
    cfg.auth = Some(AuthSection {
        ldap: None,
        oauth: None,
    });
    let msg = format!("{:#}", reject_removed_auth_section(&cfg).unwrap_err());
    for kw in [
        "[auth]",
        "已移除",
        "auth_token",
        "POST /api/users",
        "UI /users 页",
        "README",
    ] {
        assert!(msg.contains(kw), "报错应含指引关键词 {kw:?}：{msg}");
    }
    // [auth.ldap] 在场 → M15 检查放行（ldap 合法性归 validate_ldap）
    cfg.auth = Some(AuthSection {
        ldap: Some(LdapCfg::default()),
        oauth: None,
    });
    assert!(
        reject_removed_auth_section(&cfg).is_ok(),
        "[auth.ldap] 在场 = 新合法形态，不触发 M15 报错"
    );
}

// ---- M50 Task 2：[auth.ldap] 配置段解析 + 启动校验（Task 4 扩至六条） ----

/// 直解 `[auth.ldap]` 段取 [`LdapCfg`]（测试三共用）。
fn ldap_of(toml: &str) -> LdapCfg {
    parse_cfg(toml)
        .auth
        .expect("[auth] 段出现")
        .ldap
        .expect("[auth.ldap] 子段出现")
}

/// 合法直绑形态：最小段（url + dn_template）直解——其余键缺省
/// （starttls=false / timeout_secs=5 / service 形态四键全 None），
/// [`validate_ldap`] 放行。
#[test]
fn config_auth_ldap_direct_bind_form_parses() {
    let ldap = ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com:389\"\n\
             dn_template = \"uid={login},ou=people,dc=example,dc=com\"\n",
    );
    assert_eq!(ldap.url, "ldap://ldap.example.com:389");
    assert_eq!(
        ldap.dn_template.as_deref(),
        Some("uid={login},ou=people,dc=example,dc=com")
    );
    assert!(!ldap.starttls, "starttls 缺省 false");
    assert_eq!(ldap.timeout_secs, 5, "timeout_secs 缺省 5");
    assert_eq!(ldap.service_dn, None);
    assert_eq!(ldap.service_password, None);
    assert_eq!(ldap.user_base, None);
    assert_eq!(ldap.user_filter, None);
    assert!(validate_ldap(&ldap).is_ok(), "直绑最小形态合法");
}

/// 合法搜索形态：service 四键齐全 + starttls + 自定 timeout 直解放行；
/// dn_template 不配（两形态互斥由校验②守，见下一用例）。
#[test]
fn config_auth_ldap_search_form_parses() {
    let ldap = ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com:389\"\nstarttls = true\n\
             timeout_secs = 10\nservice_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
    );
    assert!(ldap.starttls);
    assert_eq!(ldap.timeout_secs, 10);
    assert_eq!(ldap.dn_template, None, "搜索形态不配 dn_template");
    assert_eq!(
        ldap.service_dn.as_deref(),
        Some("cn=lingtai,ou=apps,dc=example,dc=com")
    );
    assert_eq!(ldap.service_password.as_deref(), Some("change-me"));
    assert_eq!(
        ldap.user_base.as_deref(),
        Some("ou=people,dc=example,dc=com")
    );
    assert_eq!(ldap.user_filter.as_deref(), Some("(uid={login})"));
    assert!(validate_ldap(&ldap).is_ok(), "搜索形态四键齐全合法");
}

/// 启动校验①至④各一例（⑤⑥见后续用例）（`toml::from_str::<ServeConfig>` 直解后
/// [`validate_ldap`] 拒；`effective_auth_token` 先例——配置错误不得
/// 静默，文案含键名与修复指引自助）：① url 空；② dn_template 与
/// service_* 同配；③ service 形态缺 base 或 filter；④ ldaps:// 且
/// starttls。
#[test]
fn validate_ldap_rejects_four_misconfigurations() {
    // ① url 空（缺键取缺省空串；显式空串同罪）
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\ndn_template = \"uid={login},dc=example,dc=com\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("url"), "① 报错指名 url：{err}");
    assert!(err.contains("空"), "① 报错说明空值：{err}");
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"\"\ndn_template = \"uid={login},dc=example,dc=com\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("url"), "① 显式空串同拒：{err}");

    // ② dn_template 与 service_* 同配（两形态互斥）
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("dn_template"), "② 报错指名 dn_template：{err}");
    assert!(err.contains("service"), "② 报错指名 service 形态：{err}");

    // ③ service 形态缺 user_base / 缺 user_filter（三键同进同出）
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_filter = \"(uid={login})\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("user_base"), "③ 缺 base 报错指名：{err}");
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("user_filter"), "③ 缺 filter 报错指名：{err}");

    // ④ ldaps:// 且 starttls（TLS 双重封装冗余且多数服务器拒）
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldaps://ldap.example.com:636\"\nstarttls = true\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("ldaps"), "④ 报错指名 ldaps：{err}");
    assert!(err.contains("starttls"), "④ 报错指名 starttls：{err}");
    // 边界对照：ldaps 不开 starttls、ldap:// 开 starttls 均合法
    assert!(
        validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldaps://ldap.example.com:636\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
        ))
        .is_ok()
    );
    assert!(
        validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\nstarttls = true\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
        ))
        .is_ok()
    );
}

/// 小修①（M50 Task 3 审查带下，裁定已定）：第③条如实化——只强制
/// `user_base`/`user_filter`（搜索定位用户 DN 的必备键）；匿名搜索
/// 形态有意允许：`user_base` + `user_filter` 无 `service_dn` 可跑
/// 匿名 search、`service_dn` 无 `service_password` 可匿名服务 bind
/// （两键配则同配）。报错文案不再宣称 service 四键「同进同出/
/// 缺一不可」。
#[test]
fn validate_ldap_allows_anonymous_search_forms() {
    // 匿名 search：user_base + user_filter，无 service_dn/password
    assert!(
        validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
                 user_base = \"ou=people,dc=example,dc=com\"\n\
                 user_filter = \"(uid={login})\"\n",
        ))
        .is_ok(),
        "匿名 search 形态有意允许"
    );
    // 匿名服务 bind：service_dn 无 service_password
    assert!(
        validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
                 service_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
                 user_base = \"ou=people,dc=example,dc=com\"\n\
                 user_filter = \"(uid={login})\"\n",
        ))
        .is_ok(),
        "service_dn 无 password 可匿名服务 bind"
    );
    // 缺 user_base 的报错如实：指名必备键，不再称 service 四键
    // 「同进同出/缺一不可」
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("user_base"), "报错指名缺失键：{err}");
    assert!(
        !err.contains("同进同出") && !err.contains("缺一不可"),
        "不再误称 service 四键缺一不可：{err}"
    );
}

/// 小修（M50 Task 4 审查带下，已裁定）：⑤ 绑定形态必选一——只配
/// `url`（`dn_template` / `service_dn` / `user_base`+`user_filter`
/// 均不在场）的退化形态启动即拒（该形态每次登录恒 Unreachable——
/// 无从定位用户 DN）；⑥ 孤儿 `service_password`（有 password 无
/// `service_dn`）启动即拒——匿名形态 = `service_dn` 无 password
/// 仍合法（对称方向不放开）。附：② 文案扫尾（「配齐 service 四键」
/// → 与③「匿名形态合法」语义一致）。
#[test]
fn validate_ldap_requires_binding_form_and_rejects_orphan_service_password() {
    // ⑤ 只配 url：无任何绑定形态 → 拒（文案指名三形态）
    let err =
        validate_ldap(&ldap_of("[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n")).unwrap_err();
    for kw in ["绑定形态", "dn_template", "user_base"] {
        assert!(err.contains(kw), "⑤ 报错指名 {kw:?}：{err}");
    }
    // ⑤ 边界：附带 starttls/timeout 仍无形态 → 同拒
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\nstarttls = true\n\
             timeout_secs = 10\n",
    ))
    .unwrap_err();
    assert!(err.contains("绑定形态"), "⑤ 非键形态附件不豁免：{err}");

    // ⑥ 孤儿 service_password（匿名搜索 + 遗留密码）→ 拒
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             service_password = \"change-me\"\n\
             user_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
    ))
    .unwrap_err();
    for kw in ["service_password", "service_dn"] {
        assert!(err.contains(kw), "⑥ 报错指名成对键 {kw:?}：{err}");
    }
    // ⑥ 对称方向：service_dn 无 service_password 合法（既有小修①用例
    // 已锁，此处反向钉：补上 password 即放行）
    assert!(
        validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
                 service_dn = \"cn=lingtai,ou=apps,dc=example,dc=com\"\n\
                 service_password = \"change-me\"\n\
                 user_base = \"ou=people,dc=example,dc=com\"\n\
                 user_filter = \"(uid={login})\"\n",
        ))
        .is_ok(),
        "成对 service 键合法"
    );

    // ② 文案扫尾：不再称「配齐 service 四键」（匿名形态合法，与③一致）
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n\
             service_dn = \"cn=lingtai,dc=example,dc=com\"\n\
             service_password = \"change-me\"\nuser_base = \"ou=people,dc=example,dc=com\"\n\
             user_filter = \"(uid={login})\"\n",
    ))
    .unwrap_err();
    assert!(!err.contains("四键"), "② 文案不称四键：{err}");
    assert!(
        err.contains("user_base"),
        "② 指引含搜索必备键（匿名形态合法语义）：{err}"
    );
}

/// 小修②（M50 Task 3 审查带下）：`ldaps://` 前缀判断大小写不敏感
/// ——URL scheme 按 RFC 3986 大小写不敏感，`LDAPS://` 此前逃逸
/// 第④条校验（ldap3/url 解析侧 scheme 归一小写，校验侧须同口径）。
#[test]
fn validate_ldap_ldaps_check_is_case_insensitive() {
    let err = validate_ldap(&ldap_of(
        "[auth.ldap]\nurl = \"LDAPS://ldap.example.com:636\"\nstarttls = true\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
    ))
    .unwrap_err();
    assert!(err.contains("ldaps"), "④ 大写 scheme 同拒：{err}");
    // 对照：大写 LDAPS 不开 starttls 合法
    assert!(
        validate_ldap(&ldap_of(
            "[auth.ldap]\nurl = \"LDAPS://ldap.example.com:636\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
        ))
        .is_ok()
    );
}

/// `[auth.ldap]` 段内未知键解析即拒（`deny_unknown_fields`——拼写错误
/// 不得静默吞键，与 `[auth]` 段面同口径）。
#[test]
fn config_auth_ldap_unknown_key_rejected() {
    let err =
        toml::from_str::<ServeConfig>("[auth.ldap]\nurl = \"ldap://x\"\nport = 389\n").unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("port"), "报错指名未知键：{msg}");
}

/// 启动装配面接线（[`effective_auth_identities`]，挂
/// `effective_auth_token` 先例旁）：`[auth.ldap]` 非法 → 启动明确报错
/// （六条文案透传）；合法但鉴权关闭 → 同样报错（登录态以身份表为
/// 前提，无 bootstrap token 即无身份表）；合法 + `auth_token` → 装配放行。
#[tokio::test]
async fn effective_auth_identities_validates_ldap_section_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 非法（① url 空）→ 启动明确报错
    let cfg = parse_cfg("[auth.ldap]\ndn_template = \"uid={login},dc=x\"\n");
    let err = effective_auth_identities(&cfg, &lt).await.unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("url"), "校验文案须透传到启动报错：{msg}");
    // 合法但鉴权关闭（无 auth_token）→ 启动明确报错，不静默
    let cfg = parse_cfg(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
    );
    let err = effective_auth_identities(&cfg, &lt).await.unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        msg.contains("[auth.ldap] 需要鉴权开启"),
        "单配 [auth.ldap] 启动须报错并指名本段：{msg}"
    );
    assert!(
        msg.contains("[server] auth_token"),
        "报错须指路 auth_token：{msg}"
    );
    // 配上 bootstrap token → 装配放行（身份表在场，LDAP 登录可工作）
    let mut cfg = parse_cfg(
        "[auth.ldap]\nurl = \"ldap://ldap.example.com\"\n\
             dn_template = \"uid={login},dc=example,dc=com\"\n",
    );
    cfg.server.auth_token = Some("tok-boot".into());
    assert!(
        effective_auth_identities(&cfg, &lt)
            .await
            .unwrap()
            .is_some(),
        "合法 [auth.ldap] + auth_token 装配出身份表"
    );
}

/// 限流启动日志的分流表（纯函数）：返回 (打 per-token enabled /
/// 打 anon enabled / 打「鉴权关闭」warn)。鉴权关闭时 anon 窗根本不
/// 挂载、per-token 窗只对带凭证的请求计数——不得再按配置键打
/// 「enabled」。
#[test]
fn rate_limit_log_plan_truth_table() {
    use rate_limit_log_plan as plan;
    assert_eq!(plan(300, 0, true), (true, false, false));
    assert_eq!(plan(0, 60, true), (false, true, false));
    assert_eq!(plan(300, 60, true), (true, true, false));
    assert_eq!(plan(300, 60, false), (false, false, true));
    assert_eq!(plan(0, 60, false), (false, false, true));
    assert_eq!(plan(300, 0, false), (false, false, true));
    assert_eq!(plan(0, 0, false), (false, false, false));
}

/// `[server] trusted_proxies` 启动即验：逐项解析成网段；任一项写错即
/// 报错并指名键与原值——受信网段写错等于把限流键交给任何人伪造，不得
/// 静默。缺省空 = 不读转发头。
#[test]
fn effective_trusted_proxies_parses_or_rejects_at_startup() {
    use crate::run::effective_trusted_proxies;
    let empty = parse_cfg("");
    assert!(
        effective_trusted_proxies(&empty).unwrap().is_empty(),
        "缺省空 = 不读转发头"
    );
    let cfg =
        parse_cfg("[server]\ntrusted_proxies = [\"127.0.0.1\", \"10.0.0.0/8\", \"fd00::/8\"]\n");
    let parsed = effective_trusted_proxies(&cfg).unwrap();
    assert_eq!(parsed.len(), 3);
    assert!(parsed[1].contains("10.1.2.3".parse().unwrap()));
    for bad in ["10.0.0.0/33", "not-an-ip", "10.0.0.0/"] {
        let cfg = parse_cfg(&format!("[server]\ntrusted_proxies = [\"{bad}\"]\n"));
        let err = effective_trusted_proxies(&cfg).unwrap_err().to_string();
        assert!(
            err.contains("trusted_proxies") && err.contains(bad),
            "报错指名键与原值：{err}"
        );
    }
}

/// 捕获 tracing 输出的共享缓冲（MakeWriter）。本测用 thread-local
/// `with_default` 形态——被测函数在同一线程同步执行，不跨任务。
#[derive(Clone)]
struct CaptureBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for CaptureBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for CaptureBuf {
    type Writer = CaptureBuf;
    fn make_writer(&self) -> Self::Writer {
        self.clone()
    }
}

/// 限流器装配的启动日志按实际挂载面输出（接线测试，锁的是
/// [`crate::run::build_rate_limiter`] 而不只是分流表）：鉴权关闭时不打
/// 「rate limit enabled」、打一行 warn；鉴权开启时两条 enabled、无 warn；
/// 装配本身两臂一致（日志分流不改挂载）。
#[test]
fn build_rate_limiter_logs_match_mount_surface() {
    use crate::run::build_rate_limiter;
    let capture = |auth_on: bool| -> (String, bool, bool) {
        let buf = CaptureBuf(Default::default());
        let sub = tracing_subscriber::fmt()
            .with_writer(buf.clone())
            .with_ansi(false)
            .finish();
        let stack = tracing::subscriber::with_default(sub, || {
            build_rate_limiter(31, 67, auth_on, Vec::new())
        })
        .expect("任一窗 > 0 → 栈在场");
        let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        (text, stack.per_token.is_some(), stack.anon.is_some())
    };

    let (off, per_token, anon) = capture(false);
    assert!(per_token && anon, "鉴权关闭不改装配：两窗都挂");
    assert!(
        off.contains("rate limit keys set but auth is off"),
        "鉴权关闭打一行 warn：{off}"
    );
    assert!(
        !off.contains("rate limit enabled"),
        "鉴权关闭不得打 enabled：{off}"
    );

    let (on, per_token, anon) = capture(true);
    assert!(per_token && anon);
    assert!(
        on.contains("rate limit enabled (per-token fixed window)"),
        "{on}"
    );
    assert!(
        on.contains("rate limit enabled (anon per-IP fixed window)"),
        "{on}"
    );
    assert!(!on.contains("auth is off"), "{on}");

    assert!(
        build_rate_limiter(0, 0, false, Vec::new()).is_none(),
        "双 0 → 不挂栈、不打日志"
    );
}

/// DB 双源身份装配（R-M15-2）：无 auth_token → None（无鉴权零漂移）；
/// 有 → bootstrap 恒超管 "default"（常量时间比较）+ users 表 token
/// 解析出对应用户（is_admin = 超管）；撞值不炸、bootstrap 优先。
/// （[auth] 段先行报错由 [`reject_removed_auth_section`] 单测锁定，
/// 此处走空配置 + 显式 auth_token 两态。）
#[tokio::test]
async fn effective_auth_identities_db_backed_two_sources() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    // 关：无 auth_token → None（无鉴权模式零漂移）
    let cfg = ServeConfig::default();
    assert!(
        effective_auth_identities(&cfg, &lt)
            .await
            .unwrap()
            .is_none(),
        "无 auth_token = 鉴权关（现状兼容）"
    );

    // 开：bootstrap 超管 + users 表双源
    let mut cfg = ServeConfig::default();
    cfg.server.auth_token = Some("tok-boot".into());
    lt.store
        .create_user("alice", &auth::sha256_hex("tok-alice"), false, None)
        .await
        .unwrap();
    lt.store
        .create_user("root-u", &auth::sha256_hex("tok-root"), true, None)
        .await
        .unwrap();
    let ids = effective_auth_identities(&cfg, &lt).await.unwrap().unwrap();
    // bootstrap：恒超管 default
    assert_eq!(
        ids.resolve("tok-boot").await,
        Some(auth::AuthContext {
            user: "default".into(),
            is_super: true
        }),
        "bootstrap token 命中 → 超管 default（R-M15-2）"
    );
    // users 表：普通用户 / is_admin 超管 / 未知 token
    let alice = ids.resolve("tok-alice").await.unwrap();
    assert_eq!(alice.user, "alice");
    assert!(!alice.is_super, "is_admin=false → 非超管");
    let root = ids.resolve("tok-root").await.unwrap();
    assert_eq!(root.user, "root-u");
    assert!(root.is_super, "is_admin=true → 超管旁路 ACL");
    assert_eq!(ids.resolve("nope").await, None);

    // 撞值：用户 token 与 bootstrap 相同 → 启动不炸，认证 bootstrap 优先
    lt.store
        .create_user("clash", &auth::sha256_hex("tok-boot"), true, None)
        .await
        .unwrap();
    let ids = effective_auth_identities(&cfg, &lt).await.unwrap().unwrap();
    assert_eq!(
        ids.resolve("tok-boot").await,
        Some(auth::AuthContext {
            user: "default".into(),
            is_super: true
        }),
        "撞值认证以 bootstrap 超管优先（warn 已在启动侧打出）"
    );
}

// ---- 反馈隔离级（[dream.feedback]）配置面 ----

/// 段缺失/键缺失 = 缺省（floor 0 = 整级关零漂移；actors 2；window 7d）；
/// 显式配置完整解析。
#[test]
fn dream_feedback_cfg_defaults_and_parses() {
    assert_eq!(
        parse_cfg("").dream.feedback,
        DreamFeedbackCfg {
            rejected_floor: 0,
            actors_floor: 2,
            window_days: 7,
        }
    );
    let cfg =
        parse_cfg("[dream.feedback]\nrejected_floor = 3\nactors_floor = 4\nwindow_days = 14\n");
    assert_eq!(cfg.dream.feedback.rejected_floor, 3);
    assert_eq!(cfg.dream.feedback.actors_floor, 4);
    assert_eq!(cfg.dream.feedback.window_days, 14);
}

// ---- 批 15b C2：[search] backfill_secs 嵌入回填调度配置面 ----

/// 缺省 300 开（停机/失败窗口的缺行由周期回填收敛）；0=显式关闭；
/// 钳 ≥60（回填是收敛性任务非实时性，比 due 的 ≥30 更粗一档）。
#[test]
fn config_search_backfill_secs_default_and_override() {
    assert_eq!(
        ServeConfig::default().search.backfill_secs,
        300,
        "缺省 300 开"
    );
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.search.backfill_secs, 300, "段缺失 → 缺省");
    let cfg = parse_cfg("[search]\nbackfill_secs = 0\n");
    assert_eq!(cfg.search.backfill_secs, 0, "0 = 关");
    let cfg = parse_cfg("[search]\nbackfill_secs = 120\n");
    assert_eq!(cfg.search.backfill_secs, 120);
}

/// decay_type_days 白名单校验（spec 2026-12-09）：域内三型放行；
/// user/feedback（store 契约恒不衰减）与拼错键启动拒。
#[test]
fn decay_type_days_whitelist() {
    let mut cfg = ServeConfig::default();
    assert!(
        super::validate_decay_type_days(&cfg).is_ok(),
        "缺省空表放行"
    );
    for ok in ["episodic", "semantic", "procedural"] {
        cfg.dream
            .decay_type_days
            .insert(ok.to_string(), lingtai_dream::TypeDecayDays::default());
        assert!(
            super::validate_decay_type_days(&cfg).is_ok(),
            "{ok} 域内放行"
        );
    }
    for bad in ["user", "feedback", "skill", "semantc"] {
        cfg.dream
            .decay_type_days
            .insert(bad.to_string(), lingtai_dream::TypeDecayDays::default());
        assert!(
            super::validate_decay_type_days(&cfg).is_err(),
            "{bad} 越域/拼错拒"
        );
        cfg.dream.decay_type_days.remove(bad);
    }
}

/// 配置语义明确铁则：任何一段里的未知键都在解析层被拒并指名键——逐段
/// 验到（漏掉的结构体会静默吞下拼写错误与已删除的键，如 [search] 的
/// graph_weight / edge_weight_floor）。
#[test]
fn unknown_keys_are_rejected_in_every_section() {
    let sections = [
        "",
        "[server]",
        "[auth]",
        "[auth.ldap]",
        "[auth.oauth]",
        "[storage]",
        "[storage.postgres]",
        "[storage.graph]",
        "[storage.graph.neo4j]",
        "[backup]",
        "[llm]",
        "[llm.chat]",
        "[llm.chat_small]",
        "[llm.embedding]",
        "[llm.reranker]",
        "[llm.vision]",
        "[gen]",
        "[dream]",
        "[dream.link]",
        "[dream.entity_graph]",
        "[dream.feedback]",
        "[dream.decay_type_days.episodic]",
        "[search]",
        "[search.type_weights]",
        "[governance]",
        "[ingest]",
        "[webhook]",
        "[transcripts]",
        "[mcp]",
        "[prospective]",
        "[monitor]",
        "[events_retention]",
        "[security]",
    ];
    let mut accepted = Vec::new();
    for section in sections {
        let src = if section.is_empty() {
            "bogus_key = 1\n".to_string()
        } else {
            format!("{section}\nbogus_key = 1\n")
        };
        let err = toml::from_str::<ServeConfig>(&src)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        if !err.contains("unknown field `bogus_key`") {
            accepted.push(section);
        }
    }
    assert!(accepted.is_empty(), "未拒未知键的段：{accepted:?}");
    // 已删除的两键：报错指名，用户照报错删除即可
    let err = toml::from_str::<ServeConfig>("[search]\ngraph_weight = 0.5\n")
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(err.contains("unknown field `graph_weight`"), "{err}");
}

/// 仓库里的配置样例必须被严格结构体接受（样例键名与代码对得上）。
#[test]
fn repo_config_samples_parse_strictly() {
    for rel in [
        "../../config.example.toml",
        "../../config.server.example.toml",
        "../../environments/cluster/server-config.toml",
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
        let src = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
        toml::from_str::<ServeConfig>(&src)
            .unwrap_or_else(|e| panic!("{} 解析失败：{e}", path.display()));
    }
}
