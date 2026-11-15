//! `RestBackend`：把 [`MemoryBackend`] 映射到 lingtai-serve 的 `/api` REST 端点。
//!
//! CLI（save/search/get/index）与 local 网关共用这一层：所有 URL 只在本模块拼接
//! （`base` 是 serve 根地址）。错误约定：`get` 的 404 → `Ok(None)`；
//! 其余非 2xx（含 5xx）→ `Err`，消息携带上游状态码与响应体。

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;

use crate::{AddMemoryRequest, CaptureEvent, MemoryBackend, MemoryDto};

/// REST 后端：`base` 指向 lingtai-serve 根（如 `http://127.0.0.1:8420`）。
pub struct RestBackend {
    pub base: reqwest::Url,
}

/// `/api/search` 的响应形状（serve 端固定 `{"hits": [...]}`）。
#[derive(serde::Deserialize)]
struct SearchResponse {
    hits: Vec<MemoryDto>,
}

/// 每次调用新建短生命周期客户端（M1 CLI 用量下无须连接池配置）。
fn client() -> reqwest::Client {
    reqwest::Client::new()
}

/// 失败响应读出 (状态码, 响应体)，供错误消息透出上游细节。
async fn read_err(r: reqwest::Response) -> (StatusCode, String) {
    let status = r.status();
    let body = r.text().await.unwrap_or_default();
    (status, body)
}

/// path 段百分号编码（仅字母数字与 `-_` 原样保留）。
/// id 是路径段而非 URL 模板：`?`（截成查询串）、`/` 与 `..`（越出
/// /api/memories/）、`%`（被二次解码）等必须转义，避免改变请求路径。
/// 不用 `Url::path_segments_mut`：它对 `.`/`..` 段是静默丢弃而非编码。
fn encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl RestBackend {
    /// 全文检索（带 limit；trait 版 [`MemoryBackend::search`] 固定 20）。
    /// GET `/api/search?q=&type=&scope=&limit=`。
    pub async fn search_with_limit(
        &self,
        query: &str,
        type_: Option<&str>,
        scope: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MemoryDto>> {
        let mut url = self.base.join("/api/search").context("join /api/search")?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("q", query);
            if let Some(t) = type_ {
                q.append_pair("type", t);
            }
            if let Some(s) = scope {
                q.append_pair("scope", s);
            }
            q.append_pair("limit", &limit.max(1).to_string());
        }
        let resp = client().get(url).send().await.context("GET /api/search")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/search failed: {status}: {body}");
        }
        let parsed = resp
            .json::<SearchResponse>()
            .await
            .context("decode /api/search response")?;
        Ok(parsed.hits)
    }

    /// scope 索引视图（MEMORY.md 列表文本）。GET `/api/index?scope=&max_lines=`。
    pub async fn index_view(&self, scope: Option<&str>, max_lines: usize) -> Result<String> {
        let mut url = self.base.join("/api/index").context("join /api/index")?;
        {
            let mut q = url.query_pairs_mut();
            if let Some(s) = scope {
                q.append_pair("scope", s);
            }
            q.append_pair("max_lines", &max_lines.max(1).to_string());
        }
        let resp = client().get(url).send().await.context("GET /api/index")?;
        if !resp.status().is_success() {
            let (status, body) = read_err(resp).await;
            bail!("GET /api/index failed: {status}: {body}");
        }
        resp.text().await.context("read /api/index body")
    }
}

#[async_trait::async_trait]
impl MemoryBackend for RestBackend {
    async fn search(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
    ) -> Result<Vec<MemoryDto>> {
        self.search_with_limit(query, type_.as_deref(), scope.as_deref(), 20)
            .await
    }

    async fn get(&self, id: &str) -> Result<Option<MemoryDto>> {
        let url = self
            .base
            .join(&format!("/api/memories/{}", encode_path_segment(id)))
            .with_context(|| format!("join /api/memories/{id}"))?;
        let resp = client()
            .get(url)
            .send()
            .await
            .with_context(|| format!("GET /api/memories/{id}"))?;
        match resp.status() {
            StatusCode::NOT_FOUND => Ok(None),
            s if !s.is_success() => {
                let (_, body) = read_err(resp).await;
                bail!("GET /api/memories/{id} failed: {s}: {body}");
            }
            _ => {
                let dto = resp
                    .json::<MemoryDto>()
                    .await
                    .with_context(|| format!("decode /api/memories/{id} response"))?;
                Ok(Some(dto))
            }
        }
    }

    async fn add(&self, req: AddMemoryRequest) -> Result<MemoryDto> {
        let url = self
            .base
            .join("/api/memories")
            .context("join /api/memories")?;
        let resp = client()
            .post(url)
            .json(&req)
            .send()
            .await
            .context("POST /api/memories")?;
        let status = resp.status();
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("POST /api/memories failed: {status}: {body}");
        }
        let dto = resp
            .json::<MemoryDto>()
            .await
            .context("decode POST /api/memories response")?;
        Ok(dto)
    }

    async fn capture(&self, ev: CaptureEvent) -> Result<()> {
        let url = self
            .base
            .join("/api/capture")
            .context("join /api/capture")?;
        let resp = client()
            .post(url)
            .json(&ev)
            .send()
            .await
            .context("POST /api/capture")?;
        let status = resp.status();
        if !status.is_success() {
            let (_, body) = read_err(resp).await;
            bail!("POST /api/capture failed: {status}: {body}");
        }
        Ok(())
    }
}
