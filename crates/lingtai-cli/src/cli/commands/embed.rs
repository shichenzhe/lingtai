//! embed 子命令：向量嵌入回填。CLI 是远程消费方——REST 调 serve 的
//! `POST /api/admin/embed-backfill`（服务端持有 embedder），
//! stdout 一行摘要（数据通道；日志走 stderr）。
//!
//! 服务端定位与凭证同 doctor/generate 链：`resolve_client`
//! （`LINGTAI_URL` / `LINGTAI_TOKEN` env > `~/.lingtai/config.toml` >
//! 默认/不发送；鉴权头随请求注入）。

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::cli::args::EmbedArgs;
use crate::cli::i18n::ctf;
use crate::config::settings::resolve_client;

/// 回填单请求整体超时：批量嵌入在服务端逐条执行（每条 LLM 调用），
/// 放宽到 10 分钟。
const HTTP_TIMEOUT: Duration = Duration::from_secs(600);

/// 端点响应形状：`{"embedded": n, "errors": m}`。
#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct BackfillReportDto {
    pub embedded: usize,
    pub errors: usize,
}

/// embed 子命令入口：解析服务端地址后走 [`run`]，stdout 打一行摘要。
pub fn execute(args: EmbedArgs) -> Result<()> {
    let EmbedArgs { batch, config } = args;
    let client = resolve_client(config.as_deref())?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    let rt = tokio::runtime::Runtime::new()?;
    let rep = rt.block_on(run(batch, &base, auth.as_deref()))?;
    println!(
        "{}",
        ctf(
            "embed.done",
            &[
                ("n", &rep.embedded.to_string()),
                ("m", &rep.errors.to_string())
            ]
        )
    );
    Ok(())
}

/// POST `/api/admin/embed-backfill?batch=`（execute 与测试共用；`base` 为
/// serve 根；`auth` 为可选鉴权 token——经 default_headers 注入）。
pub(crate) async fn run(
    batch: usize,
    base: &reqwest::Url,
    auth: Option<&str>,
) -> Result<BackfillReportDto> {
    let mut url = base
        .join("/api/admin/embed-backfill")
        .context("join /api/admin/embed-backfill")?;
    url.set_query(Some(&format!("batch={}", batch.max(1))));
    let http = lingtai_llm::http::lingtai_client()
        .timeout(HTTP_TIMEOUT)
        .default_headers(lingtai_mcp::auth_headers(auth))
        .build()
        .context("构造 HTTP 客户端失败")?;
    let resp = http
        .post(url)
        .send()
        .await
        .context("POST /api/admin/embed-backfill")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("POST /api/admin/embed-backfill failed: {status}: {body}");
    }
    resp.json()
        .await
        .context("decode /api/admin/embed-backfill response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_llm::EmbedCfg;
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_search::vector::Embedder;
    use lingtai_server::{AppState, build_router};
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
    use serde_json::json;
    use std::sync::Arc;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 起真 listener serve（embed 生产路径走 reqwest 真实 HTTP；doctor/generate 同款
    /// 先例）于 127.0.0.1:0，返回根地址。库内预播 3 条无向量记忆并挂假 embedder。
    async fn spawn_serve_with_embedder(lt: Arc<lingtai_memory::Lingtai>) -> reqwest::Url {
        let backend = Arc::new(DirectBackend::new(
            Arc::clone(&lt),
            "personal:hjx",
            "default",
            None,
        ));
        let app = build_router(AppState {
            system_config: Default::default(),
            lt,
            governance: lingtai_server::governance::GovernanceGate::default(),
            session_summary: lingtai_server::session_summary::GenState::default(),
            mcp: MemServer {
                backend,
                default_scope: "personal:hjx".into(),
                skills_supply: true,
            },
            ldap: None,
            ldap_verifier: None,
            rate_limiter: None,
            auth_fail: std::sync::Arc::new(lingtai_server::rate_limit::AuthFailThrottle::new()),
            oauth: None,
            metrics: None,
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        reqwest::Url::parse(&format!("http://{addr}")).unwrap()
    }

    #[tokio::test]
    async fn embed_backfills_via_real_serve_and_is_idempotent() {
        let data = tempfile::tempdir().unwrap();
        // dims=2：嵌入 mock 为 2 维（R-M3-6：vec0 表维度 open 时固定）
        let lt = Arc::new(lingtai_memory::Lingtai::open_with_dims(data.path(), 2).unwrap());
        for i in 0..3 {
            lt.add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: Some(format!("回填标题{i}")),
                body: format!("回填正文编号 {i}，内容各不相同"),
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
        }
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data": [{"index": 0, "embedding": [0.1, 0.2]}]})),
            )
            .mount(&server)
            .await;
        lt.set_embedder(Some(
            Embedder::new(&EmbedCfg {
                base_url: server.uri(),
                model: "test-embed-model".into(),
                api_key: None,
                dims: None,
                query_prefix: None,
            })
            .unwrap(),
        ));

        let base = spawn_serve_with_embedder(Arc::clone(&lt)).await;
        let rep = run(32, &base, None).await.unwrap();
        assert_eq!(
            rep,
            BackfillReportDto {
                embedded: 3,
                errors: 0
            }
        );
        assert_eq!(lt.store.get_all_vectors().await.unwrap().len(), 3);

        // 幂等：再跑 → embedded=0；batch 参数传递（query 上可见批语义不破坏）
        let rep2 = run(2, &base, None).await.unwrap();
        assert_eq!(
            rep2,
            BackfillReportDto {
                embedded: 0,
                errors: 0
            }
        );
    }

    #[tokio::test]
    async fn unreachable_serve_is_an_error() {
        // 先占一个随机端口再释放：该端口无人监听，连接必被拒
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let base = reqwest::Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
        assert!(run(32, &base, None).await.is_err());
    }
}
