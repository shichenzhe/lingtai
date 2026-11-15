//! lingtai-serve：axum REST（`/api`）+ 只读 UI（`/`、`/memories/{id}`）
//! + MCP streamable-http 挂载（`/mcp`，rmcp `StreamableHttpService`）
//! + 快照备份循环。
//!
//! 日志初始化（tracing_subscriber）在 CLI 侧完成，本 crate 只发事件不 init。

pub mod api;
pub mod backup;
pub mod dream_sched;
pub mod ui;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use lingtai_core::Lingtai;
use lingtai_core::llm::{ChatCfg, EmbedCfg, RerankerCfg};
use lingtai_core::vector::{Embedder, Reranker};
use lingtai_mcp::{DirectBackend, MemServer};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

/// 服务配置（TOML 反序列化；全部字段可缺省，见 [`ServeConfig::default`]）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct ServeConfig {
    pub server: ServerCfg,
    pub storage: StorageCfg,
    pub backup: BackupCfg,
    pub llm: LlmCfg,
    pub dream: DreamCfg,
}

/// LLM 能力配置（M2 起可选；降级铁则：段缺失=能力关闭，不报错）。
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct LlmCfg {
    pub chat: Option<ChatCfg>,
    pub embedding: Option<EmbedCfg>,
    /// 精排（M2-9，TEI `/rerank` 形状）；仅配置该段时启用。
    pub reranker: Option<RerankerCfg>,
}

/// dream 离线固化配置（`[dream]`，M2-4 起可选）。编码级接
/// `schedule_secs`/`default_user`；纠错级（M2-5）接 `audit_sample`
/// （每轮 encode 后同轮随机抽查的 active episodic 条数，0 = 关闭）。
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct DreamCfg {
    /// 调度间隔（秒）；钳 ≥1。
    pub schedule_secs: u64,
    /// 无归属 transcript 编码出的记忆的默认 scope 用户（`personal:<user>`）。
    pub default_user: String,
    /// 纠错级每轮随机抽查条数（无水位，每轮独立抽样；0 = 关闭纠错级）。
    pub audit_sample: usize,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct ServerCfg {
    pub bind: String,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct StorageCfg {
    pub data_dir: String,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(default)]
pub struct BackupCfg {
    /// M1 仅支持 `"snapshot"`。
    pub strategy: String,
    pub interval_secs: u64,
    pub keep: usize,
}

impl Default for ServerCfg {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0:8420".into(),
        }
    }
}

impl Default for StorageCfg {
    fn default() -> Self {
        Self {
            data_dir: "./data".into(),
        }
    }
}

impl Default for BackupCfg {
    fn default() -> Self {
        Self {
            strategy: "snapshot".into(),
            interval_secs: 300,
            keep: 24,
        }
    }
}

impl Default for DreamCfg {
    fn default() -> Self {
        Self {
            schedule_secs: 3600,
            default_user: "default".into(),
            audit_sample: 20,
        }
    }
}

/// 组装态：core 门面 + MCP 工具服务器（DirectBackend 直连）。
pub struct AppState {
    pub lt: Arc<Lingtai>,
    pub mcp: MemServer,
}

impl Clone for AppState {
    fn clone(&self) -> Self {
        Self {
            lt: Arc::clone(&self.lt),
            mcp: MemServer {
                backend: Arc::clone(&self.mcp.backend),
                default_scope: self.mcp.default_scope.clone(),
            },
        }
    }
}

/// 组装完整 router：REST + UI + `/mcp`（streamable http）。
pub fn build_router(state: AppState) -> axum::Router {
    // MCP：每会话一个 MemServer 实例（backend 共享同一 Arc）
    let mcp = {
        let backend = Arc::clone(&state.mcp.backend);
        let default_scope = state.mcp.default_scope.clone();
        StreamableHttpService::new(
            move || {
                Ok(MemServer {
                    backend: Arc::clone(&backend),
                    default_scope: default_scope.clone(),
                })
            },
            Arc::new(LocalSessionManager::default()),
            StreamableHttpServerConfig::default(),
        )
    };
    api::router()
        .merge(ui::router())
        .route_service("/mcp", mcp)
        .with_state(Arc::new(state))
}

/// 启动时打印 LLM 能力就绪/缺失（M2）：`info!` 就绪、`warn!` 关闭原因。
/// 降级铁则：配置缺失=能力关闭，不报错；dream（T4）/向量召回（T9）据此跳过。
pub fn log_llm_capabilities(cfg: &ServeConfig) {
    match &cfg.llm.chat {
        Some(c) => {
            tracing::info!(model = %c.model, base_url = %c.base_url, "llm.chat ready");
        }
        None => tracing::warn!("dream 将跳过：未配置 llm.chat"),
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

/// 启动服务：打开数据目录 → 组装 router → `axum::serve`；
/// 后台 `tokio::spawn` 备份循环与 dream 调度器（未配置 llm.chat 时
/// dream 单次 warn 后跳过）。优雅退出省略（M1）。
pub async fn run(cfg: ServeConfig) -> anyhow::Result<()> {
    if cfg.backup.strategy != "snapshot" {
        tracing::warn!(
            strategy = %cfg.backup.strategy,
            "unknown backup strategy; M1 supports only \"snapshot\""
        );
    }
    log_llm_capabilities(&cfg);
    let data_dir = PathBuf::from(&cfg.storage.data_dir);
    let lt = Arc::new(
        Lingtai::open(&data_dir)
            .with_context(|| format!("open lingtai data dir {}", data_dir.display()))?,
    );
    // 向量召回 / 精排（M2-9）：按配置注入门面。降级铁则：段缺失=能力关闭；
    // 配置非法（如坏 URL）按能力关闭处理（单次 warn，不阻断启动）。
    // 向量召回 / 精排（M2-9）：按配置注入门面。降级铁则：段缺失=能力关闭；
    // 配置非法（如坏 URL）按能力关闭处理（单次 warn，不阻断启动）。
    if let Some(c) = &cfg.llm.embedding {
        match Embedder::new(c) {
            Ok(e) => lt.set_embedder(Some(e)),
            Err(e) => tracing::warn!(error = %e, "向量召回关闭：llm.embedding 配置无效"),
        }
    }
    if let Some(c) = &cfg.llm.reranker {
        match Reranker::new(&c.base_url, c.api_key.clone()) {
            Ok(r) => lt.set_reranker(Some(r)),
            Err(e) => tracing::warn!(error = %e, "精排关闭：llm.reranker 配置无效"),
        }
    }
    let default_scope = "personal:default".to_string();
    let backend = Arc::new(DirectBackend {
        lt: Arc::clone(&lt),
        default_scope: default_scope.clone(),
    });
    let state = AppState {
        lt,
        mcp: MemServer {
            backend,
            default_scope,
        },
    };
    let lt_for_backup = Arc::clone(&state.lt);
    dream_sched::spawn_dream_scheduler(state.clone(), &cfg);
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&cfg.server.bind)
        .await
        .with_context(|| format!("bind {}", cfg.server.bind))?;
    tracing::info!(
        addr = %cfg.server.bind,
        data_dir = %cfg.storage.data_dir,
        "lingtai-serve listening (REST /api, UI /, MCP /mcp)"
    );
    tokio::spawn(backup::backup_loop(
        lt_for_backup,
        cfg.backup.interval_secs,
        cfg.backup.keep,
    ));
    axum::serve(listener, app).await.context("axum serve")?;
    Ok(())
}
