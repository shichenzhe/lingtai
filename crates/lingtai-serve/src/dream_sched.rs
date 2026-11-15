//! dream 调度器（M2-4/M2-5）：周期触发编码级 [`lingtai_dream::encode_pass`]
//! 与纠错级 [`lingtai_dream::audit_pass`]（encode 后同轮执行，audit 无水位、
//! 每轮独立抽查 `audit_sample` 条）。
//!
//! 降级铁则：未配置 `llm.chat`（或配置非法）→ 起一次 warn 后调度器直接
//! 返回（进程生命周期内配置不变，不进入循环，绝不刷屏）。轮失败
//! （ChatClient 整轮不可达）→ warn，encode 水位不动，下一 tick 重试同一批；
//! audit 无状态，下轮重新独立抽样。

use std::sync::Arc;
use std::time::Duration;

use lingtai_core::llm::ChatClient;

use crate::{AppState, ServeConfig};

/// 每 tick 的编码批量（水位扫描 limit）。
pub const ENCODE_BATCH: usize = 20;

/// 启动 dream 调度循环（`tokio::spawn`，返回句柄便于测试 abort）。
/// `schedule_secs` 钳 ≥1；首个 tick 立即触发（interval 语义），之后每
/// `schedule_secs` 一轮（encode → audit 同轮）。无 `llm.chat` 时不 spawn。
pub fn spawn_dream_scheduler(state: AppState, cfg: &ServeConfig) -> tokio::task::JoinHandle<()> {
    let lt = Arc::clone(&state.lt);
    let default_user = cfg.dream.default_user.clone();
    let audit_sample = cfg.dream.audit_sample;
    let schedule_secs = cfg.dream.schedule_secs.max(1);
    // 配置在进程生命周期内不变：客户端建一次复用；建不出来按"能力关闭"处理
    let chat: Option<Arc<ChatClient>> = cfg.llm.chat.as_ref().and_then(|c| {
        match ChatClient::new(c) {
            Ok(client) => Some(Arc::new(client)),
            Err(e) => {
                tracing::warn!(error = %e, "dream 关闭：llm.chat 配置无效（单次提示，不进入循环）");
                None
            }
        }
    });
    tokio::spawn(async move {
        let Some(chat) = chat else {
            tracing::warn!(
                schedule_secs,
                "dream encode 跳过：未配置 llm.chat（单次提示；配置后重启生效）"
            );
            return;
        };
        tracing::info!(
            schedule_secs,
            default_user = %default_user,
            audit_sample,
            "dream scheduler started"
        );
        let mut ticker = tokio::time::interval(Duration::from_secs(schedule_secs));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip); // 慢轮不补跑
        loop {
            ticker.tick().await;
            match lingtai_dream::encode_pass(Arc::clone(&lt), &chat, &default_user, ENCODE_BATCH)
                .await
            {
                Ok(rep) if rep.transcripts_scanned > 0 => tracing::info!(
                    transcripts_scanned = rep.transcripts_scanned,
                    memories_created = rep.memories_created,
                    skipped_parse_fail = rep.skipped_parse_fail,
                    skipped_llm_error = rep.skipped_llm_error,
                    skipped_dup = rep.skipped_dup,
                    "dream encode pass done"
                ),
                Ok(_) => {} // 水位之后无新 transcript：安静
                Err(e) => tracing::warn!(
                    error = %e,
                    "dream encode pass failed; watermark unchanged; retry next tick"
                ),
            }
            // 纠错级：编码后同轮抽查（audit_sample=0 时 audit_pass 直接空转返回）
            match lingtai_dream::audit_pass(Arc::clone(&lt), &chat, audit_sample).await {
                // conflicts ⊆ checked：各桶之和 > 0 ⟺ 本轮实际抽到过样本
                Ok(rep) if sample_touched(rep) => tracing::info!(
                    checked = rep.checked,
                    conflicts = rep.conflicts,
                    skipped_no_transcript = rep.skipped_no_transcript,
                    skipped_parse_fail = rep.skipped_parse_fail,
                    errors = rep.errors,
                    "dream audit pass done"
                ),
                Ok(_) => {} // 抽不到 active episodic 样本（或 audit_sample=0）：安静
                Err(e) => tracing::warn!(
                    error = %e,
                    "dream audit pass failed; stateless — resample next tick"
                ),
            }
        }
    })
}

/// 纠错级本轮是否实际抽到过样本（任一计数桶非零；conflicts ⊆ checked 不单列）。
fn sample_touched(rep: lingtai_dream::AuditReport) -> bool {
    rep.checked > 0 || rep.skipped_no_transcript > 0 || rep.skipped_parse_fail > 0 || rep.errors > 0
}
