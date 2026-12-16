//! warmup 收敛等待（dream encode 累计扫描数轮询——只对管线臂生效）。

use std::time::Duration;

use anyhow::{Context, Result};
use lingtai_mcp::RestBackend;

/// warmup 轮询间隔秒数。
const WARMUP_INTERVAL_SECS: u64 = 5;

/// `GET /api/dream/runs` 的 dream.encode 段扫描**累计**数
/// 判据（小样本实测后换轨）：对全部 run 的 `dream.encode`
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

/// pipeline 臂 encode 收敛等待（判据：**累计目标制**）——轮询
/// [`dream_encode_scanned_cumulative`] 至累计 ≥ `target_segments`（=
/// 管线播种段数；每段恰扫一次〔dup 跳过也计 scanned〕，事件轮末落盘 ⇒
/// 目标可达且轮在飞时不伪收敛）；`budget_secs` 越界 → timeout 返回 Ok
/// 继续评测（等待是收敛性优化不是正确性前提；读数失败 None 硬中断——
/// 对刚起 serve 的健康检查）。T7 的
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

/// encode 收敛 stderr 摘要行（纯函数化供测试锁——stdout 是数据通道，
/// 进度语义走 stderr）。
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
