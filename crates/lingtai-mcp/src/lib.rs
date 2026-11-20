//! lingtai-mcp：`MemoryBackend` 后端契约 + MCP 工具服务器（rmcp）。
//!
//! - [`MemoryBackend`] 是跨边界记忆契约：`DirectBackend`（direct.rs）直连 lingtai-core；
//!   `RestBackend`（rest.rs）基于同一 trait 走 lingtai-serve 的 HTTP API。
//! - [`MemServer`] 用 rmcp 把四个固定工具（`mem_search`/`mem_get`/`mem_add`/`mem_capture`）
//!   暴露为 MCP 工具；工具名与参数名是跨任务契约，禁止变更。
//! - 工具错误一律返回 `Err`（JSON-RPC error），不允许 panic；输入反序列化失败由
//!   rmcp 层转 `invalid_params`。

pub mod direct;
pub mod rest;

pub use direct::{DirectBackend, capture_event};
pub use rest::{RestBackend, SearchError, auth_headers};

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{ErrorData, Implementation, ServerCapabilities, ServerInfo};
use rmcp::{Json, ServerHandler, tool, tool_handler, tool_router};

/// 记忆 DTO：`core::Memory` 的纯字符串投影，跨 backend 边界的稳定形状。
/// wire 键统一 `type`（Rust 字段名保留 `type_`，serde rename）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct MemoryDto {
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub scope: String,
    pub title: Option<String>,
    pub body: String,
    pub confidence: f64,
    pub status: String,
    pub tags: Vec<String>,
    pub sources: Vec<String>,
    pub modified_at: String,
}

/// 新增记忆请求（`mem_add` 工具与 `MemoryBackend::add` 的入参契约）。
/// wire 键统一 `type`（REST `POST /api/memories` 的 JSON 键；Rust 字段名保留 `type_`）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AddMemoryRequest {
    #[serde(rename = "type")]
    pub type_: String,
    pub body: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
}

/// 采集事件（`mem_capture` 工具与 `MemoryBackend::capture` 的入参契约）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CaptureEvent {
    pub kind: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// 记忆后端契约。
#[async_trait::async_trait]
pub trait MemoryBackend: Send + Sync {
    async fn search(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
    ) -> anyhow::Result<Vec<MemoryDto>>;
    async fn get(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>;
    async fn add(&self, req: AddMemoryRequest) -> anyhow::Result<MemoryDto>;
    async fn capture(&self, ev: CaptureEvent) -> anyhow::Result<()>;
}

/// anyhow 错误 → MCP 错误：core 的校验错误（CoreError::Invalid）映射为 invalid_params
/// （多为调用方输入问题），其余按 internal_error 透出消息。
fn err_data(e: anyhow::Error) -> ErrorData {
    match e.downcast_ref::<lingtai_core::model::CoreError>() {
        Some(lingtai_core::model::CoreError::Invalid(msg)) => {
            ErrorData::invalid_params(msg.clone(), None)
        }
        _ => ErrorData::internal_error(e.to_string(), None),
    }
}

/// MCP 工具服务器：把 [`MemoryBackend`] 暴露为四个固定工具。
/// 默认 scope 由 `default_scope` 字段承担（mem_add 未传 scope 时在此回填）。
pub struct MemServer {
    pub backend: std::sync::Arc<dyn MemoryBackend>,
    pub default_scope: String,
}

impl MemServer {
    pub fn new(
        backend: std::sync::Arc<dyn MemoryBackend>,
        default_scope: impl Into<String>,
    ) -> Self {
        Self {
            backend,
            default_scope: default_scope.into(),
        }
    }
}

// ---- 工具入参 schema（参数名即跨任务契约） ----

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemSearchParams {
    query: String,
    /// 记忆类型（wire 参数名 `type`，与 mem_add 一致；Rust 字段名保留 `type_`）。
    #[serde(default, rename = "type")]
    type_: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemGetParams {
    id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemAddParams {
    /// 记忆类型（wire 参数名 `type`，与 mem_search 一致）。
    #[serde(rename = "type")]
    r#type: String,
    body: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    sources: Option<Vec<String>>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct MemCaptureParams {
    kind: String,
    #[serde(default)]
    payload: Option<serde_json::Value>,
}

#[tool_router(router = tool_router)]
impl MemServer {
    /// 全文检索记忆（BM25 + 中文分词），至多 20 条，可按 type/scope 过滤。
    #[tool(
        name = "mem_search",
        description = "Full-text search over memories (BM25 + Chinese tokenization). Optional type (episodic|semantic|procedural|feedback|user) and scope filters. Returns up to 20 memories."
    )]
    async fn mem_search(
        &self,
        params: Parameters<MemSearchParams>,
    ) -> Result<Json<Vec<MemoryDto>>, ErrorData> {
        let p = params.0;
        self.backend
            .search(&p.query, p.type_, p.scope)
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 按 id 读取单条记忆；未命中返回 null。
    #[tool(
        name = "mem_get",
        description = "Get a memory by id. Returns null when not found."
    )]
    async fn mem_get(
        &self,
        params: Parameters<MemGetParams>,
    ) -> Result<Json<Option<MemoryDto>>, ErrorData> {
        self.backend
            .get(&params.0.id)
            .await
            .map(Json)
            .map_err(err_data)
    }

    /// 新增记忆：status=pending、confidence=0.5；scope 缺省用服务器默认 scope。
    #[tool(
        name = "mem_add",
        description = "Add a memory. type is one of episodic|semantic|procedural|feedback|user; semantic/procedural bodies need >=10 chars. Returns the created memory (status=pending)."
    )]
    async fn mem_add(
        &self,
        params: Parameters<MemAddParams>,
    ) -> Result<Json<MemoryDto>, ErrorData> {
        let p = params.0;
        let req = AddMemoryRequest {
            type_: p.r#type,
            body: p.body,
            title: p.title,
            scope: p.scope.or_else(|| Some(self.default_scope.clone())),
            tags: p.tags.unwrap_or_default(),
            sources: p.sources.unwrap_or_default(),
        };
        self.backend.add(req).await.map(Json).map_err(err_data)
    }

    /// 采集事件；kind="transcript" 时 payload 须含 machine/project/session_id/agent/content。
    #[tool(
        name = "mem_capture",
        description = "Capture an event or transcript. kind=\"transcript\" requires payload {machine, project, session_id, agent, content}; any other kind stores payload as an event. Returns \"ok\"."
    )]
    async fn mem_capture(&self, params: Parameters<MemCaptureParams>) -> Result<String, ErrorData> {
        let p = params.0;
        let ev = CaptureEvent {
            kind: p.kind,
            payload: p.payload.unwrap_or(serde_json::Value::Null),
        };
        self.backend
            .capture(ev)
            .await
            .map(|_| "ok".to_string())
            .map_err(err_data)
    }
}

#[tool_handler(router = Self::tool_router())]
impl ServerHandler for MemServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            protocol_version: Default::default(),
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            server_info: Implementation {
                name: "lingtai".into(),
                title: None,
                version: env!("CARGO_PKG_VERSION").into(),
                icons: None,
                website_url: None,
            },
            instructions: Some(
                "LingTai memory server: search, get, add memories and capture events.".into(),
            ),
        }
    }
}
