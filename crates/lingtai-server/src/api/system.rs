//! 系统观测端点（R8-F/M118）：`GET /api/system/config`（超管门白名单
//! 脱敏视图）+ `GET /api/system/backup`（快照清单与最近成功时间）。
//! 深语义见 docs/api.md。

use std::sync::Arc;

use axum::Extension;
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::AppState;
use crate::auth::{AuthContext, system_management_denied};

/// system/config 白名单视图（R8-F）：run() 装填一次性提取，敏感值在
/// 类型层零进入（secrets 只存「已配置」布尔，显式结构非反射——脱敏
/// 白名单与编译期字段集同源，新增配置键须显式改本结构才可见）。
#[derive(Debug, Clone)]
pub struct SystemConfigView {
    pub llm_chat: bool,
    pub llm_chat_small: bool,
    pub llm_embedding: bool,
    pub llm_reranker: bool,
    pub llm_vision: bool,
    pub metrics_enabled: bool,
    /// 鉴权形态："oauth" | "ldap" | "token" | "off"。判定序 oauth、
    /// ldap、token、off；`ldap` 须 `[auth.ldap]` 与 `[server] auth_token`
    /// 同时在场（单配 ldap 在装配序报错，到不了这里）。由 run() 传入，
    /// tests 构造点显式给值。
    pub auth_mode: String,
    pub rate_limit_per_min: u64,
    pub transcript_retention_days: u32,
    pub governance_require_approval: Vec<String>,
    pub auto_approve_min_confidence: Option<f64>,
    pub backup_strategy: String,
    pub backup_interval_secs: u64,
    pub backup_keep: usize,
    pub ingest_roots_agents: usize,
    pub ingest_roots_total: usize,
    pub secrets: SecretsConfigured,
    /// 库内向量表维度（开库时定死；系统设置面的 embedding 维度上限）。
    pub vector_dims: usize,
    /// `[llm.*]` 生效值的脱敏视图（启动套用库内设置之后）——系统设置
    /// 面的「当前运行值」。形态见 `llm_settings::running_view`。
    pub llm_running: serde_json::Value,
}

/// 九类 secrets 的「已配置」布尔投影（值永不出视图）。
#[derive(Debug, Clone)]
pub struct SecretsConfigured {
    pub llm_chat_api_key: bool,
    pub llm_embedding_api_key: bool,
    pub llm_reranker_api_key: bool,
    pub llm_vision_api_key: bool,
    pub ldap_service_password: bool,
    pub postgres_dsn: bool,
    pub neo4j_password: bool,
    pub oauth_signing_key: bool,
    pub auth_token: bool,
}

impl Default for SystemConfigView {
    /// 缺省便捷值：`ServeConfig::default()` + auth_mode="token"——
    /// 手工构造 AppState 的测试/降级面统一缺省（生产 run() 恒 from_cfg
    /// 显式装填）。
    fn default() -> Self {
        Self::from_cfg(&crate::config::ServeConfig::default(), "token".into())
    }
}

impl SystemConfigView {
    /// 逐字段映射（Option 段 → 能力位 is_some；secrets → 内层值
    /// is_some / 非空）。`ServeConfig::default()` 可造全关测试值。
    pub fn from_cfg(cfg: &crate::config::ServeConfig, auth_mode: String) -> Self {
        Self {
            llm_chat: cfg.llm.chat.is_some(),
            llm_chat_small: cfg.llm.chat_small.is_some(),
            llm_embedding: cfg.llm.embedding.is_some(),
            llm_reranker: cfg.llm.reranker.is_some(),
            llm_vision: cfg.llm.vision.is_some(),
            metrics_enabled: cfg.server.metrics_enabled,
            auth_mode,
            rate_limit_per_min: cfg.server.rate_limit_per_min,
            transcript_retention_days: cfg.transcripts.retention_days,
            governance_require_approval: cfg.governance.require_approval.clone(),
            auto_approve_min_confidence: cfg.governance.auto_approve_min_confidence,
            backup_strategy: cfg.backup.strategy.clone(),
            backup_interval_secs: cfg.backup.interval_secs,
            backup_keep: cfg.backup.keep,
            ingest_roots_agents: cfg.ingest.agents.len(),
            ingest_roots_total: cfg.ingest.roots.values().map(Vec::len).sum(),
            vector_dims: crate::storage::embedding_dims(cfg),
            llm_running: crate::llm_settings::running_view(&cfg.llm),
            secrets: SecretsConfigured {
                llm_chat_api_key: cfg
                    .llm
                    .chat
                    .as_ref()
                    .and_then(|c| c.api_key.as_ref())
                    .is_some(),
                llm_embedding_api_key: cfg
                    .llm
                    .embedding
                    .as_ref()
                    .and_then(|c| c.api_key.as_ref())
                    .is_some(),
                llm_reranker_api_key: cfg
                    .llm
                    .reranker
                    .as_ref()
                    .and_then(|c| c.api_key.as_ref())
                    .is_some(),
                llm_vision_api_key: cfg
                    .llm
                    .vision
                    .as_ref()
                    .and_then(|c| c.api_key.as_ref())
                    .is_some(),
                ldap_service_password: cfg
                    .auth
                    .as_ref()
                    .and_then(|a| a.ldap.as_ref())
                    .and_then(|l| l.service_password.as_ref())
                    .is_some(),
                postgres_dsn: cfg.storage.postgres.dsn.is_some(),
                neo4j_password: cfg.storage.graph.neo4j.password.is_some(),
                oauth_signing_key: cfg
                    .auth
                    .as_ref()
                    .and_then(|a| a.oauth.as_ref())
                    .is_some_and(|o| !o.signing_key.is_empty()),
                auth_token: cfg.server.auth_token.is_some(),
            },
        }
    }
}

/// 模型能力位（chat / chat_small / embedding / reranker / vision）与密钥位
/// （chat / embedding / reranker / vision）：运行态在场取运行态——设置面
/// 保存即生效，启动快照会过期；未装配热刷新面的形态回落启动快照。
fn llm_live_flags(
    live: Option<&crate::config::LlmCfg>,
    v: &SystemConfigView,
) -> ([bool; 5], [bool; 4]) {
    let Some(l) = live else {
        return (
            [
                v.llm_chat,
                v.llm_chat_small,
                v.llm_embedding,
                v.llm_reranker,
                v.llm_vision,
            ],
            [
                v.secrets.llm_chat_api_key,
                v.secrets.llm_embedding_api_key,
                v.secrets.llm_reranker_api_key,
                v.secrets.llm_vision_api_key,
            ],
        );
    };
    (
        [
            l.chat.is_some(),
            l.chat_small.is_some(),
            l.embedding.is_some(),
            l.reranker.is_some(),
            l.vision.is_some(),
        ],
        [
            l.chat.as_ref().and_then(|c| c.api_key.as_deref()).is_some(),
            l.embedding
                .as_ref()
                .and_then(|c| c.api_key.as_deref())
                .is_some(),
            l.reranker
                .as_ref()
                .and_then(|c| c.api_key.as_deref())
                .is_some(),
            l.vision
                .as_ref()
                .and_then(|c| c.api_key.as_deref())
                .is_some(),
        ],
    )
}

/// `GET /api/system/config`：超管门的配置白名单包络（六组：capability /
/// auth / runtime / governance / backup / ingest——包络形态 M118 一次
/// 定死，前端按实渲染）。无鉴权模式 = 信任态放行。
pub(super) async fn system_config_get(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = system_management_denied(auth.as_deref()) {
        return denied;
    }
    let v = &st.system_config;
    let s = &v.secrets;
    let (cap, key) = llm_live_flags(crate::llm_settings::effective_llm().as_ref(), v);
    (
        StatusCode::OK,
        Json(json!({
            "capability": {
                "llm_chat": cap[0],
                "llm_chat_small": cap[1],
                "llm_embedding": cap[2],
                "llm_reranker": cap[3],
                "llm_vision": cap[4],
                "metrics_enabled": v.metrics_enabled,
            },
            "auth": {
                "mode": v.auth_mode,
                "secrets": {
                    "llm_chat_api_key": key[0],
                    "llm_embedding_api_key": key[1],
                    "llm_reranker_api_key": key[2],
                    "llm_vision_api_key": key[3],
                    "ldap_service_password": s.ldap_service_password,
                    "postgres_dsn": s.postgres_dsn,
                    "neo4j_password": s.neo4j_password,
                    "oauth_signing_key": s.oauth_signing_key,
                    "auth_token": s.auth_token,
                },
            },
            "runtime": {
                "rate_limit_per_min": v.rate_limit_per_min,
                "transcript_retention_days": v.transcript_retention_days,
            },
            "governance": {
                "require_approval": v.governance_require_approval,
                "auto_approve_min_confidence": v.auto_approve_min_confidence,
            },
            "backup": {
                "strategy": v.backup_strategy,
                "interval_secs": v.backup_interval_secs,
                "keep": v.backup_keep,
            },
            "ingest": {
                "roots_agents": v.ingest_roots_agents,
                "roots_total": v.ingest_roots_total,
            },
        })),
    )
        .into_response()
}

/// `GET /api/system/backup`：`<data_dir>/backups` 快照清单（正式名
/// `lingtai-*.db|.dump`，`.tmp` 中间产物不进——backup.rs prune 同款
/// 语义）；文件名含 UTC 时间戳，字典序倒序即新→旧；`latest_success`
/// = 最新快照 mtime（RFC3339 Z 秒精度；无快照 null——零新事件 kind）。
/// 目录缺席 / 读失败 → 空清单（观测面降级不 500）。
pub(super) async fn system_backup_get(
    State(st): State<Arc<AppState>>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    if let Some(denied) = system_management_denied(auth.as_deref()) {
        return denied;
    }
    let dir = st.lt.data_dir().join("backups");
    let mut snaps: Vec<(String, u64, String)> = match std::fs::read_dir(&dir) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                if !(name.starts_with("lingtai-")
                    && (name.ends_with(".db") || name.ends_with(".dump")))
                {
                    return None;
                }
                let meta = e.metadata().ok()?;
                if !meta.is_file() {
                    return None;
                }
                let modified = chrono::DateTime::<chrono::Utc>::from(meta.modified().ok()?)
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                Some((name, meta.len(), modified))
            })
            .collect(),
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "system backup 清单读目录失败");
            Vec::new()
        }
    };
    // 文件名字典序倒序 = 新→旧（文件名含 UTC %Y%m%dT%H%M%S）
    snaps.sort_by(|a, b| b.0.cmp(&a.0));
    let latest = snaps.first().map(|(_, _, m)| m.clone());
    (
        StatusCode::OK,
        Json(json!({
            "snapshots": snaps.iter().map(|(name, size, modified)| json!({
                "name": name, "size_bytes": size, "modified": modified,
            })).collect::<Vec<_>>(),
            "keep": st.system_config.backup_keep,
            "latest_success": latest,
        })),
    )
        .into_response()
}
