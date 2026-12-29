//! embed 子命令：向量嵌入回填。CLI 是远程消费方——REST 调 serve 的
//! `POST /api/admin/embed-backfill`（服务端持有 embedder），
//! stdout 一行摘要（数据通道；日志走 stderr）。缺省补缺向量的行、重算掉队的行；
//! `--force` 强制重嵌全库（换嵌入模型后存量向量仍是旧模型算的）——
//! 逐步调用、游标续跑到服务端答 `cursor = null`。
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

/// 端点响应形状：`{embedded, errors, stale, skipped, segments_embedded,
/// segment_errors, cursor}`；除前两键外旧版服务端可能不带（`serde(default)`
/// 按 0 / None 补齐；只解码，摘要行不透出后几个计数）。
#[derive(Debug, Deserialize, PartialEq, Eq, Default, Clone)]
pub struct BackfillReportDto {
    pub embedded: usize,
    pub errors: usize,
    #[serde(default)]
    pub stale: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub segments_embedded: usize,
    #[serde(default)]
    pub segment_errors: usize,
    /// 强制重嵌下一步的游标；`None` = 已到尾。旧版服务端答不出这个键，
    /// 缺省成 `None` 会被读成「一步就跑完」——`post` 对 `force` 先验键在场。
    #[serde(default)]
    pub cursor: Option<String>,
}

/// embed 子命令入口：解析服务端地址后走 [`run`]，stdout 打一行摘要。
pub fn execute(args: EmbedArgs) -> Result<()> {
    let EmbedArgs {
        batch,
        force,
        cursor,
        config,
    } = args;
    let client = resolve_client(config.as_deref())?;
    let base = reqwest::Url::parse(&client.server_url)
        .map_err(|e| anyhow::anyhow!("invalid server_url {:?}: {e}", client.server_url))?;
    let auth = client.effective_auth_token().map(str::to_string);
    let rt = tokio::runtime::Runtime::new()?;
    let summary = if force {
        let (total, steps) =
            rt.block_on(run_force(batch, &base, auth.as_deref(), cursor.as_deref()))?;
        ctf(
            "embed.force_done",
            &[
                ("n", &total.embedded.to_string()),
                ("s", &total.segments_embedded.to_string()),
                ("m", &(total.errors + total.segment_errors).to_string()),
                ("k", &steps.to_string()),
            ],
        )
    } else {
        let rep = rt.block_on(run(batch, &base, auth.as_deref()))?;
        ctf(
            "embed.done",
            &[
                ("n", &rep.embedded.to_string()),
                ("s", &rep.segments_embedded.to_string()),
                ("m", &(rep.errors + rep.segment_errors).to_string()),
            ],
        )
    };
    println!("{summary}");
    Ok(())
}

/// 强制重嵌的客户端驱动：自 `start` 游标起（`None` 从头）逐步调
/// `force=true`，把上一步返回的游标原样回传，直到服务端答
/// `cursor = null`；各步计数累加，返回 (合计, 步数)。每步有界（至多
/// `batch` 次嵌入）——连接超时只丢当前步。每步结束把下一游标打到
/// stderr；某步失败时报错里带续跑点（失败这一步的起点），`--cursor`
/// 接着跑，不必从头（本步内已嵌的行会再嵌一遍，幂等）。
pub(crate) async fn run_force(
    batch: usize,
    base: &reqwest::Url,
    auth: Option<&str>,
    start: Option<&str>,
) -> Result<(BackfillReportDto, usize)> {
    let mut total = BackfillReportDto::default();
    let mut cursor: Option<String> = start.map(str::to_string);
    let mut steps = 0usize;
    loop {
        let step = match post(batch, base, auth, true, cursor.as_deref()).await {
            Ok(step) => step,
            Err(e) => {
                return Err(match cursor.as_deref() {
                    Some(c) => e.context(ctf("embed.force_resume", &[("c", c)])),
                    None => e.context(ctf("embed.force_resume_head", &[])),
                });
            }
        };
        steps += 1;
        total.embedded += step.embedded;
        total.errors += step.errors;
        total.segments_embedded += step.segments_embedded;
        total.segment_errors += step.segment_errors;
        match step.cursor {
            None => return Ok((total, steps)),
            Some(next) => {
                // 服务端游标恒前进；不前进只可能是两端版本不一致，明确报错
                // 而不是无限重嵌同一段
                anyhow::ensure!(
                    cursor.as_deref() != Some(next.as_str()),
                    "server returned a non-advancing embed-backfill cursor: {next}"
                );
                eprintln!(
                    "{}",
                    ctf(
                        "embed.force_step",
                        &[("k", &steps.to_string()), ("c", &next)]
                    )
                );
                cursor = Some(next);
            }
        }
    }
}

/// POST `/api/admin/embed-backfill?batch=`（execute 与测试共用；`base` 为
/// serve 根；`auth` 为可选鉴权 token——经 default_headers 注入）。
pub(crate) async fn run(
    batch: usize,
    base: &reqwest::Url,
    auth: Option<&str>,
) -> Result<BackfillReportDto> {
    post(batch, base, auth, false, None).await
}

/// 端点调用（`run` 与 [`run_force`] 共用）：`force` 时带 `force=true`
/// 与游标。
async fn post(
    batch: usize,
    base: &reqwest::Url,
    auth: Option<&str>,
    force: bool,
    cursor: Option<&str>,
) -> Result<BackfillReportDto> {
    let mut url = base
        .join("/api/admin/embed-backfill")
        .context("join /api/admin/embed-backfill")?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("batch", &batch.max(1).to_string());
        if force {
            query.append_pair("force", "true");
            if let Some(c) = cursor {
                query.append_pair("cursor", c);
            }
        }
    }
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
    let value: serde_json::Value = resp
        .json()
        .await
        .context("decode /api/admin/embed-backfill response")?;
    // 旧版服务端忽略 force、响应里没有 cursor 键——一步就答 null 会被当成
    // 「已完成」。键在场才算支持（值可为 null = 已到尾）
    if force && value.get("cursor").is_none() {
        anyhow::bail!(
            "POST /api/admin/embed-backfill: server does not support forced re-embed \
             (no `cursor` key in the response) — upgrade serve"
        );
    }
    serde_json::from_value(value).context("decode /api/admin/embed-backfill response")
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
                occurred_at: None,
                pinned: None,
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
                timeout_secs: None,
            })
            .unwrap(),
        ));

        let base = spawn_serve_with_embedder(Arc::clone(&lt)).await;
        let rep = run(32, &base, None).await.unwrap();
        assert_eq!(
            rep,
            BackfillReportDto {
                embedded: 3,
                ..Default::default()
            }
        );
        assert_eq!(lt.store.get_all_vectors().await.unwrap().len(), 3);

        // 幂等：再跑 → embedded=0；batch 参数传递（query 上可见批语义不破坏）
        let rep2 = run(2, &base, None).await.unwrap();
        assert_eq!(rep2, BackfillReportDto::default());
    }

    /// 强制重嵌（`lingtai embed --force`）：客户端逐步调 `force=true`，把
    /// 上一步返回的游标原样回传，直到服务端答 `cursor = null`；计数累加，
    /// 每行恰好重嵌一次。
    #[tokio::test]
    async fn embed_force_walks_cursor_until_null() {
        let data = tempfile::tempdir().unwrap();
        let lt = Arc::new(lingtai_memory::Lingtai::open_with_dims(data.path(), 2).unwrap());
        for i in 0..3 {
            lt.add(NewMemory {
                type_: MemoryType::Episodic,
                scope: "personal:hjx".into(),
                title: Some(format!("强制重嵌标题{i}")),
                body: format!("强制重嵌正文编号 {i}，内容各不相同"),
                confidence: 0.8,
                status: MemoryStatus::Active,
                tags: vec![],
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                fired_at: None,
                occurred_at: None,
                pinned: None,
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
                timeout_secs: None,
            })
            .unwrap(),
        ));
        let base = spawn_serve_with_embedder(Arc::clone(&lt)).await;

        // 记忆向量只来自回填——先让全库都有向量
        run(32, &base, None).await.unwrap();
        let before = server.received_requests().await.unwrap().len();

        let (total, steps) = run_force(2, &base, None, None).await.unwrap();
        assert_eq!(total.embedded, 3);
        assert_eq!(total.errors, 0);
        assert_eq!(total.cursor, None, "最后一步服务端答 null");
        // batch=2：记忆两步（2 + 1）+ 会话段空库收尾一步
        assert_eq!(steps, 3);
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            before + 3,
            "每行恰好重嵌一次"
        );
    }

    /// 旧版服务端不认 `force`（响应里没有 `cursor` 键）：必须明确报错——
    /// 不能「跑一步就报强制重嵌完成」的假成功。
    #[tokio::test]
    async fn embed_force_rejects_server_without_cursor_key() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/admin/embed-backfill"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"embedded": 1, "errors": 0})),
            )
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let err = run_force(32, &base, None, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("cursor"), "{err}");
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "只调一次即报错"
        );
    }

    /// 中断后可续跑：从 `--cursor` 给的游标开始；某步失败时报错里带续跑要
    /// 用的游标（失败这一步的起点）。
    #[tokio::test]
    async fn embed_force_resumes_from_cursor_and_reports_resume_point() {
        use wiremock::matchers::query_param;
        let server = MockServer::start().await;
        // 第一步（起点 t:01AAA）答下一游标 m:02BBB；其后的请求 500
        Mock::given(method("POST"))
            .and(path("/api/admin/embed-backfill"))
            .and(query_param("cursor", "t:01AAA"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"embedded": 1, "errors": 0, "cursor": "m:02BBB"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/admin/embed-backfill"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let base = reqwest::Url::parse(&server.uri()).unwrap();
        let err = run_force(32, &base, None, Some("t:01AAA"))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("--cursor m:02BBB"), "{err}");
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 2, "第一步成功、第二步失败即停");
        assert!(
            reqs[1].url.query().unwrap().contains("cursor=m%3A02BBB"),
            "第二步带着第一步返回的游标"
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
