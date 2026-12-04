//! warmup 收敛等待（图边集与 dream encode 扫描数两间隔轮询）。

use std::time::Duration;

use anyhow::{Context, Result, bail};
use lingtai_mcp::RestBackend;

use super::SCOPES;

/// warmup 边集采样数（M28 --warmup-secs）：ids 均匀取样。
const WARMUP_SAMPLES: usize = 8;

/// warmup 轮询间隔秒数。
const WARMUP_INTERVAL_SECS: u64 = 5;

/// warmup 收敛判据 = 读数连续两个间隔不变（M28 brief 测③语义：首次
/// 读数与其后一次复查相等不算收敛——防播种刚结束的伪稳定；「两轮
/// 不变」按两个间隔的持平解，边数变更即重置计数）。
const WARMUP_STABLE_INTERVALS: u32 = 2;

/// 单轮 warmup 读数：ids 均匀 [`WARMUP_SAMPLES`] 样本，逐个
/// `GET /api/graph?seed=<id>&hops=1&scope=<槽位>`（M23 端点；scope 与样本
/// 播种槽位对齐——播种 scope = `SCOPES[idx % 4]`，缺省无参查询会回退
/// `personal:default` 而四槽语料恒空读数，M28 T2 修复；无鉴权态 Reader 门
/// 恒放行，team 槽样本可读）。RestBackend 无 graph 面，fetch_vectors 同款
/// 直连形态——MCP crate 零触碰。
pub(super) async fn graph_edge_total(backend: &RestBackend, ids: &[String]) -> Result<u64> {
    let step = (ids.len() / WARMUP_SAMPLES).max(1);
    let mut total = 0u64;
    for (idx, id) in ids.iter().enumerate().step_by(step) {
        let mut url = backend.base.join("/api/graph").context("join /api/graph")?;
        url.query_pairs_mut()
            .append_pair("seed", id)
            .append_pair("hops", "1")
            .append_pair("scope", SCOPES[idx % SCOPES.len()]);
        let resp = lingtai_core::http::lingtai_client()
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .with_context(|| format!("GET /api/graph（seed {id}）"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("GET /api/graph failed: {status}: {body}");
        }
        let v: serde_json::Value = resp.json().await.context("decode /api/graph")?;
        total += v["edges"].as_array().map_or(0, |a| a.len() as u64);
    }
    Ok(total)
}

/// warmup stderr 摘要行（`warmup: edges=<total> waited=<secs>
/// (converged|timeout)`——stdout 是数据通道，进度语义走 stderr；格式经
/// [`warmup_summary_line`] 纯函数化供测试锁）。
pub(super) fn warmup_summary_line(edges: u64, waited: u64, converged: bool) -> String {
    format!(
        "warmup: edges={edges} waited={waited} ({})",
        if converged { "converged" } else { "timeout" }
    )
}

/// 边集收敛等待（M28 --warmup-secs）：播种/复用完成后、首查询前轮询
/// [`graph_edge_total`]；[`WARMUP_INTERVAL_SECS`] 间隔，读数连续
/// [`WARMUP_STABLE_INTERVALS`] 个间隔不变 = converged，budget 秒上限到
/// = timeout——两态都继续评测（等待是收敛性优化不是正确性前提）。
/// budget 上限只计 sleep 间隔的累计（waited），graph GET 往返耗时另计
/// （真 serve 8 样本一轮 ~百 ms 级，语义上不封顶总墙钟）。
/// 失败（连接错/非 2xx）硬失败：warmup 是对刚起 serve 的首次全端点健康
/// 检查，静默吞掉掩盖 serve 缺陷。
pub(super) async fn warmup_converge(
    backend: &RestBackend,
    ids: &[String],
    budget_secs: u64,
) -> Result<()> {
    let mut prev: Option<u64> = None;
    let mut stable_intervals = 0u32;
    let mut waited = 0u64;
    loop {
        let edges = graph_edge_total(backend, ids).await?;
        // 0 边不算「稳定」：link pass 产边前的空窗（LLM 确认大 payload 可
        // 达分钟级）被误判 converged 会跳过等待——「未开始」≠「已稳定」
        //（图路实验实测教训 2026-11-21：假收敛于 0 → 打分在无边库上跑）
        stable_intervals = match prev {
            Some(p) if p == edges && edges > 0 => stable_intervals + 1,
            _ => 0,
        };
        prev = Some(edges);
        if stable_intervals >= WARMUP_STABLE_INTERVALS {
            eprintln!("{}", warmup_summary_line(edges, waited, true));
            return Ok(());
        }
        if waited + WARMUP_INTERVAL_SECS > budget_secs {
            eprintln!("{}", warmup_summary_line(edges, waited, false));
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(WARMUP_INTERVAL_SECS)).await;
        waited += WARMUP_INTERVAL_SECS;
    }
}

/// `GET /api/dream/runs` 的 dream.encode 段扫描**累计**数（M91 T8，
/// R-M91-5 小样本实测发现后的判据换轨）：对全部 run 的 `dream.encode`
/// pass 求和 `payload.transcripts_scanned`——事件只在轮末落盘且零扫轮
/// 不落（encode.rs 的 `transcripts_scanned>0` 门），累计值在轮在飞期间
/// 恒小于真实进度 ⇒ 天然不伪收敛（旧 /api/stats 读数是**最近一轮**的
/// 扫描数，LLM 轮耗时秒~分钟级时「两间隔持平」会在飞轮期间伪收敛）。
/// 三态语义（沿 T7 fix-1 口径）：空 runs / 缺键 / 非数值 → `Some(0)`
///（encode 从未落事件是初态，不是读数失败）；读数面真失败（连接错 /
/// 非 2xx / 解码错）→ None（warmup 硬中断——健康检查口径）。
async fn dream_encode_scanned_cumulative(backend: &RestBackend) -> Option<u64> {
    let url = backend.base.join("/api/dream/runs?limit=100").ok()?;
    let resp = reqwest::get(url).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let runs: serde_json::Value = resp.json().await.ok()?;
    Some(
        runs.as_array()?
            .iter()
            .filter_map(|run| run.get("passes").and_then(|p| p.as_array()))
            .flat_map(|passes| passes.iter())
            .filter(|p| p.get("kind").and_then(|k| k.as_str()) == Some("dream.encode"))
            .map(|p| {
                p.get("payload")
                    .and_then(|pl| pl.get("transcripts_scanned"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
            })
            .sum(),
    )
}

/// pipeline 臂 encode 收敛等待（M91 T8 判据：**累计目标制**）——轮询
/// [`dream_encode_scanned_cumulative`] 至累计 ≥ `target_segments`（=
/// 管线播种段数；每段恰扫一次〔dup 跳过也计 scanned〕，事件轮末落盘 ⇒
/// 目标可达且轮在飞时不伪收敛）；`budget_secs` 越界 → timeout 返回 Ok
/// 继续评测（等待是收敛性优化不是正确性前提；读数失败 None 硬中断——
/// 对刚起 serve 的健康检查，[`warmup_converge`] 同口径）。T7 的
/// 「stats 读数两间隔持平」判据被本判据替换（实测伪收敛，见
/// [`dream_encode_scanned_cumulative`] 文档）。
pub(super) async fn warmup_encode_converge(
    backend: &RestBackend,
    budget_secs: u64,
    target_segments: usize,
) -> Result<()> {
    let target = u64::try_from(target_segments).unwrap_or(u64::MAX);
    let mut waited = 0u64;
    loop {
        let scanned = dream_encode_scanned_cumulative(backend)
            .await
            .context("读 /api/dream/runs dream.encode 累计扫描数失败（warmup）")?;
        if scanned >= target {
            eprintln!(
                "{}",
                warmup_encode_summary_line(scanned, target, waited, true)
            );
            return Ok(());
        }
        if waited + WARMUP_INTERVAL_SECS > budget_secs {
            eprintln!(
                "{}",
                warmup_encode_summary_line(scanned, target, waited, false)
            );
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(WARMUP_INTERVAL_SECS)).await;
        waited += WARMUP_INTERVAL_SECS;
    }
}

/// encode 收敛 stderr 摘要行（纯函数化供测试锁，[`warmup_summary_line`]
/// 同款先例——stdout 是数据通道，进度语义走 stderr）。
pub(super) fn warmup_encode_summary_line(
    scanned: u64,
    target: u64,
    waited: u64,
    converged: bool,
) -> String {
    format!(
        "warmup: encode-scanned={scanned}/{target} waited={waited} ({})",
        if converged { "converged" } else { "timeout" }
    )
}
