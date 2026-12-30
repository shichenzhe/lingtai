//! 客户端侧「拉全量 active 记忆」公共件：`lingtai memory import` 的
//! upsert-by-source 对账用——只走 REST（`GET /api/memories`，
//! `limit=200&offset=` 逐页拉到短页），绝不直连 Store。

use anyhow::{Context, Result};
use lingtai_mcp::MemoryDto;

/// 列表单页上限（与 generate 的 LIST_LIMIT 同口径）。
pub(crate) const LIST_LIMIT: usize = 200;
/// 翻页轮数上限：对忽略 offset 的旧/异常服务端封顶 32 轮即停 + warn
/// ——同页重复更早拦截（见 [`list_all_active`]）。
pub(crate) const MAX_PAGES: usize = 32;

async fn list_active(
    client: &reqwest::Client,
    base: &reqwest::Url,
    scope: Option<&str>,
    offset: usize,
) -> Result<Vec<MemoryDto>> {
    let mut url = base.join("/api/memories").context("join /api/memories")?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("status", "active");
        // scope=None：参数整个不传 → 服务端跨全部 scope（行级可见谓词收口）
        if let Some(s) = scope {
            q.append_pair("scope", s);
        }
        q.append_pair("limit", &LIST_LIMIT.to_string());
        q.append_pair("offset", &offset.to_string());
    }
    let resp = client
        .get(url)
        .send()
        .await
        .context("GET /api/memories（status=active）")?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        anyhow::bail!("GET /api/memories failed (status=active): {status}: {body}");
    }
    resp.json().await.context("decode /api/memories response")
}

/// 拉全量条目：`limit=200&offset=` 逐页拉到**短页**——单页截断会漏掉
/// 第 201 条以后的条目。整数倍满页时多拉一次空页收尾，正确性不受影响。
///
/// 双保险防无限翻页（对忽略 offset 的旧/异常服务端）：① 同页重复——
/// 服务端原样吐回同一页时，本页首条 id 与上页相同即 warn 停止（不
/// extend 重复项）；② 轮数封顶——每页互异且恒满页时判重不触发，拉满
/// [`MAX_PAGES`] 轮即 warn 停止。两态均 warn 留痕后**停止翻页**
/// （不重试、不补拉——服务端分页行为异常须人工排查）。
pub(crate) async fn list_all_active(
    client: &reqwest::Client,
    base: &reqwest::Url,
    scope: Option<&str>,
) -> Result<Vec<MemoryDto>> {
    let mut entries = Vec::new();
    let mut offset = 0usize;
    let mut prev_first: Option<String> = None;
    for _round in 0..MAX_PAGES {
        let page = list_active(client, base, scope, offset).await?;
        if let Some(first) = page.first() {
            if prev_first.as_deref() == Some(first.id.as_str()) {
                tracing::warn!(first_id = %first.id, offset,
                    "list: 服务端疑似忽略 offset（同页重复），停止翻页防无限循环");
                return Ok(entries);
            }
            prev_first = Some(first.id.clone());
        }
        let full_page = page.len() >= LIST_LIMIT;
        offset += page.len();
        entries.extend(page);
        if !full_page {
            return Ok(entries);
        }
    }
    tracing::warn!(
        rounds = MAX_PAGES,
        offset,
        "list: 翻页轮数达上限 {MAX_PAGES} 即停（服务端数据量异常或忽略 offset）"
    );
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_mcp::{DirectBackend, MemServer};
    use lingtai_memory::Lingtai;
    use lingtai_server::{AppState, build_router};
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
    use std::sync::Arc;
    use std::time::Duration;

    /// 单请求整体超时（测试 HTTP 客户端用）。
    const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

    /// 测试目录守卫：serve 任务持有 `Arc<Lingtai>` 常驻，TempDir 的一次性
    /// remove_dir_all 撞上在途读就静默失败（实测 macOS ENOTEMPTY，整目录
    /// 漏进 TMPDIR）。drop 改为小步重试清理（与 lingtai-server 集成测试
    /// 同款）。
    struct DataDir {
        inner: Option<tempfile::TempDir>,
    }

    impl DataDir {
        fn new() -> DataDir {
            DataDir {
                inner: Some(tempfile::tempdir().unwrap()),
            }
        }

        fn path(&self) -> &std::path::Path {
            self.inner.as_ref().unwrap().path()
        }
    }

    impl Drop for DataDir {
        fn drop(&mut self) {
            let p = self.inner.take().unwrap().keep();
            for attempt in 0..40 {
                match std::fs::remove_dir_all(&p) {
                    Ok(()) => return,
                    Err(e) if attempt == 39 => {
                        eprintln!("DataDir 清理 40 次重试后仍失败（{e}）：{p:?}")
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(25)),
                }
            }
        }
    }

    /// 测试 HTTP 客户端：显式 `.no_proxy()`——本模块 serve 全部是本机
    /// 127.0.0.1:0 临时端口，回环直连才是正路；缺省构建会走 reqwest 的
    /// 系统代理发现（macOS SystemConfiguration，Clash 等设了系统代理即
    /// 命中），进程首个 client 构建实测 13-15s 同步阻塞。
    fn http() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .no_proxy()
            .build()
            .unwrap()
    }

    /// 起真 listener serve（生产路径走 reqwest 真实 HTTP）于 127.0.0.1:0。
    async fn spawn_serve(lt: Arc<Lingtai>) -> reqwest::Url {
        let backend = Arc::new(DirectBackend::with_defaults(Arc::clone(&lt)));
        let app = build_router(AppState {
            system_config: Default::default(),
            lt,
            governance: lingtai_server::governance::GovernanceGate::default(),
            mcp: MemServer {
                backend,
                default_scope: "personal:default".into(),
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

    /// 最小合法 Dto（id 由调用方指定，仅用于翻页/判重逻辑）。
    fn dto(id: &str) -> MemoryDto {
        MemoryDto {
            id: id.into(),
            type_: "episodic".into(),
            scope: "personal:hjx".into(),
            title: None,
            body: format!("body of {id}"),
            confidence: 0.5,
            status: "active".into(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-01-01T00:00:00Z".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            occurred_at: "2026-01-01T00:00:00Z".into(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            proposal_kind: None,
            proposal_target: None,
            proposal_target_pinned: None,
            viewer_role: None,
            proposal_applied: None,
            extracted_ids: None,
            pinned: false,
        }
    }

    /// 起「忽略 offset 的旧/异常服务端」于 127.0.0.1:0：
    /// `mode = "repeat"` 无论 offset 原样吐回同一整页；`mode = "endless"`
    /// 按 offset 生成互异整页（同页判重永不触发，专测轮数封顶）。
    async fn spawn_degenerate_list_server(mode: &'static str) -> reqwest::Url {
        let app = axum::Router::new().route(
            "/api/memories",
            axum::routing::get(
                move |q: axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                    let offset = q
                        .get("offset")
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    let page: Vec<MemoryDto> = match mode {
                        "repeat" => (0..LIST_LIMIT).map(|i| dto(&format!("dup-{i:04}"))).collect(),
                        _ => (0..LIST_LIMIT)
                            .map(|i| dto(&format!("cap-{offset:08}-{i:04}")))
                            .collect(),
                    };
                    axum::Json(page)
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        reqwest::Url::parse(&format!("http://{addr}")).unwrap()
    }

    const SCOPE: &str = "personal:hjx";

    /// 忽略 offset 且原样吐回同一整页的服务端 → 同页重复即停：恰拉一页，
    /// 重复项不混入，绝不允许无限翻页（无封顶的旧实现会在此永不返回）。
    #[tokio::test]
    async fn list_all_stops_on_same_page_repeat() {
        let base = spawn_degenerate_list_server("repeat").await;
        let entries = tokio::time::timeout(
            Duration::from_secs(10),
            list_all_active(&http(), &base, Some(SCOPE)),
        )
        .await
        .expect("同页重复必须有限返回，不得无限翻页")
        .unwrap();
        assert_eq!(entries.len(), LIST_LIMIT, "判停后恰一页，无重复项混入");
        assert!(
            entries.iter().all(|m| m.id.starts_with("dup-")),
            "应保留首页条目：{:?}..",
            entries.first().map(|m| &m.id)
        );
    }

    /// 每页互异且恒满页的服务端（判重不触发）→ 轮数封顶兜底：至多
    /// 32 轮 × 200 条即停（无封顶的旧实现会在此永不返回）。
    #[tokio::test]
    async fn list_all_caps_rounds_against_endless_full_pages() {
        let base = spawn_degenerate_list_server("endless").await;
        let entries = tokio::time::timeout(
            Duration::from_secs(10),
            list_all_active(&http(), &base, Some(SCOPE)),
        )
        .await
        .expect("恒满页也必须封顶返回，不得无限翻页")
        .unwrap();
        assert_eq!(
            entries.len(),
            32 * LIST_LIMIT,
            "封顶 32 轮即停（{} 条），实际 {}",
            32 * LIST_LIMIT,
            entries.len()
        );
        // 拉到的页序完整：offset 0..=31 每页首条都在
        for page in 0..32 {
            assert!(
                entries
                    .iter()
                    .any(|m| m.id == format!("cap-{:08}-0000", page * LIST_LIMIT)),
                "第 {page} 页首条应已拉到"
            );
        }
    }

    /// scope=None 不带 scope 参数 → 跨全部 scope 返回（personal + team
    /// 都回）；Some(x) 按 scope 过滤。
    #[tokio::test]
    async fn list_all_active_none_scope_spans_all_scopes() {
        let data = DataDir::new();
        let lt = Arc::new(Lingtai::open(data.path()).unwrap());
        let base = spawn_serve(Arc::clone(&lt)).await;
        for scope in ["personal:hjx", "team:eng"] {
            lt.add(NewMemory {
                type_: MemoryType::Semantic,
                scope: scope.into(),
                title: Some("t".into()),
                // semantic body 须 ≥10 字符
                body: "b".repeat(10),
                confidence: 0.6,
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
        let client = http();
        let all = list_all_active(&client, &base, None).await.unwrap();
        assert_eq!(all.len(), 2, "无 scope 应跨 personal+team 全量");
        let one = list_all_active(&client, &base, Some(SCOPE)).await.unwrap();
        assert_eq!(one.len(), 1, "Some(scope) 仍按 scope 过滤");
    }
}
