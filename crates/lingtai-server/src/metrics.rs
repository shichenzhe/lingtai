//! M98 可观测性:Prometheus 指标面——recorder 安装、`GET /metrics`
//! 端点、HTTP 计数/延迟中间件。采集 = 进程内(metrics 全局 recorder),
//! 重启清零(Prometheus 约定,抓取端 `rate()` 处理 reset);指标族七件
//! 见 spec 2026-12-06-lingtai-m98-observability §4(R4-A1-4)。

use std::sync::{Arc, OnceLock};

use axum::extract::{MatchedPath, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};

use crate::AppState;

/// `/metrics` 响应 Content-Type(Prometheus 文本格式)。
const METRICS_CONTENT_TYPE: &str = "text/plain; version=0.0.4; charset=utf-8";

/// `/metrics` 装配态:渲染句柄。`Some` = `metrics_enabled` 装配产物
/// (路由挂载);`None` = 不挂载(404 形态)——AppState 直持。
#[derive(Clone)]
pub struct MetricsState {
    pub(crate) handle: PrometheusHandle,
}

/// 安装全局 recorder 并返回渲染句柄。进程唯一安装点(重复调用返回
/// 首次句柄——serve 与测试双入口幂等);recorder 安装失败(重复安装)
/// 静默——registry 仍被首次句柄持有,宏记录不重复。
///
/// 走 `build_recorder()`(纯 recorder,零 exporter)而非 `build()`:
/// 后者缺省绑 127.0.0.1:9299 起 HTTP exporter,与 serve 自身的
/// `/metrics` 端点重复且多进程并发(测试矩阵)会端口冲突。渲染走
/// `handle.render()`,upkeep 自管(5s 周期 `run_upkeep`,与 crate
/// 内建缺省同频——idle 指标随 recency 过期清理);唯一调用点在
/// `run()` 的 tokio runtime 内,spawn 恒可行。
pub fn install() -> MetricsState {
    static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
    let handle = HANDLE.get_or_init(|| {
        let recorder = PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        let _ = metrics::set_global_recorder(recorder);
        let upkeep = handle.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                upkeep.run_upkeep();
            }
        });
        handle
    });
    MetricsState {
        handle: handle.clone(),
    }
}

/// `GET /metrics`:Prometheus 文本渲染。authenticated 门与 `/api/stats`
/// 同款(auth 中间件在内侧统一早退);本 handler 的 `None` 臂对不可达
/// ——路由挂载与装配态同源,双保险形态。
pub async fn handler(State(st): State<Arc<AppState>>) -> Response {
    match &st.metrics {
        Some(m) => (
            [(header::CONTENT_TYPE, METRICS_CONTENT_TYPE)],
            m.handle.render(),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// HTTP 计数/延迟层(最外层挂载——含 401/404 全量观测)。route 标签 =
/// 路由模板(防基数爆炸;未匹配 = `unmatched`);`/mcp` 单值 `mcp`。
pub async fn metrics_mw(req: Request, next: Next) -> Response {
    let start = std::time::Instant::now();
    let method = req.method().as_str().to_owned();
    // route 标签自 **request** extensions 读 MatchedPath:Router::layer 逐
    // route 包裹,注入发生在路由匹配后、本层之前——next.run 前恒可读;
    // response extensions 不承接 request 扩展(404 fallback 无匹配亦然)
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(|m| m.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".to_owned());
    let res = next.run(req).await;
    let status = res.status().as_str().to_owned();
    metrics::histogram!("lingtai_http_request_duration_seconds", "route" => route.clone())
        .record(start.elapsed().as_secs_f64());
    metrics::counter!(
        "lingtai_http_requests_total",
        "method" => method,
        "route" => route,
        "status" => status
    )
    .increment(1);
    res
}
