//! 嵌入向量回填：缺行补齐 + 掉队向量重算（[`SearchEngine::backfill_embeddings`]，
//! 体自 engine.rs 平移并扩到会话段）与强制重嵌
//! （[`SearchEngine::reembed_step`]）；共享引擎模块私有面。

use super::*;
use lingtai_types::model::CoreError;

/// 强制重嵌游标的阶段前缀：记忆 / 会话段。
const REEMBED_CURSOR_MEMORIES: &str = "m:";
const REEMBED_CURSOR_SEGMENTS: &str = "t:";

impl SearchEngine {
    /// 会话段的嵌入向量：嵌入 `content`（文档侧口径，无 query 前缀）；
    /// embedder 缺席 `Ok(None)`（向量路空转）。采集时的写入口
    /// （lingtai-memory 的 `LedgerHooks::embed_transcript`）与回填共用本口
    /// ——两处的嵌入文本形态不会漂移。
    pub async fn embed_transcript_text(&self, t: &TranscriptRecord) -> Result<Option<Vec<f32>>> {
        let Some(embedder) = self.embedder() else {
            return Ok(None);
        };
        let vec = embedder
            .0
            .embed(&[t.content.as_str()])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("embeddings response empty for transcript {}", t.id))?;
        Ok(Some(vec))
    }

    /// 会话段入向量：[`Self::embed_transcript_text`] → 段向量行（同段 id
    /// 整行覆盖）；embedder 缺席空转。**只写向量不写段文档**——文档在采集
    /// 时已入索引，而 `TranscriptIndexer::add` 是纯追加，再写一遍出重复文档。
    /// 只对在场的活段行写：嵌入期间段行被重采删除（换 id）或被清理时
    /// 不落任何行，返回 `false`（按旧 id 写会凭空造出占位行）。
    pub async fn embed_transcript_vec(&self, t: &TranscriptRecord) -> Result<bool> {
        if let Some(vec) = self.embed_transcript_text(t).await? {
            return self
                .store
                .transcripts()
                .transcript_upsert_vec_live(&t.id, &vec)
                .await;
        }
        Ok(false)
    }

    /// 补齐缺失向量、重算掉队向量：记忆缺行一次扫全（id 升序），掉队行按内容哈希扫出（没有哈希的
    /// 存量向量行来历不明，不在其中），逐条经 [`Self::embed_memory_written`]——写了才计数；会话段
    /// 按 `batch` 行一页顺着游标取全。幂等；单条失败计数后继续，失败行留给下次调用；embedder 为 `None` 时空转。
    pub async fn backfill_embeddings(&self, batch: usize) -> Result<BackfillReport> {
        let mut report = BackfillReport::default();
        if self.embedder.read().unwrap().is_none() {
            tracing::warn!("embed backfill: embedder not configured; nothing to do");
            return Ok(report);
        }
        let batch = batch.max(1);
        // 全量 id 扫描（与 get_all_vectors 同规模量级，README 注明上限）；
        // 逐批嵌入，避免失败行反复占住 SQL LIMIT 窗口
        let missing = self
            .store
            .memories()
            .memories_without_vector(i64::MAX as usize)
            .await?;
        for chunk in missing.chunks(batch) {
            for id in chunk {
                match self.embed_memory_written(id).await {
                    Ok(Some(true)) => report.embedded += 1,
                    // 嵌入期间行被改写：条件写跳过——行仍缺向量，留给下一轮
                    Ok(Some(false)) => {
                        report.skipped += 1;
                        tracing::debug!(memory_id = %id,
                            "embed backfill: memory row gone or changed while embedding; left for the next round");
                    }
                    // embedder 中途被摘掉：能力没了，不是「这一行被跳过」
                    Ok(None) => tracing::debug!(memory_id = %id,
                        "embed backfill: embedder removed while embedding; not counted"),
                    Err(e) => {
                        report.errors += 1;
                        tracing::warn!(memory_id = %id, error = %e,
                            "embed backfill: memory failed; stays missing until next backfill");
                    }
                }
            }
        }
        // 掉队的向量行：带哈希、哈希对不上当前内容（上一次重嵌读行之后行被改写，
        // 或嵌入失败之后内容又变了）。没有掉队行时零嵌入调用；重嵌期间行又被改写
        // 的（条件写跳过）留给后写者自己的重嵌或下一轮
        let stale = self
            .store
            .vectors()
            .stale_vector_ids(i64::MAX as usize)
            .await?;
        report.stale = stale.len();
        for id in &stale {
            match self.embed_memory_written(id).await {
                Ok(Some(true)) => report.embedded += 1,
                // 重算期间行又被改写：条件写跳过——留给后写者自己的重嵌或下一轮
                Ok(Some(false)) => {
                    report.skipped += 1;
                    tracing::debug!(memory_id = %id,
                        "embed backfill: stale memory row gone or changed while embedding; stays stale until next backfill");
                }
                // embedder 中途被摘掉：能力没了，不是「这一行被跳过」
                Ok(None) => tracing::debug!(memory_id = %id,
                    "embed backfill: embedder removed while embedding; not counted"),
                Err(e) => {
                    report.errors += 1;
                    tracing::warn!(memory_id = %id, error = %e,
                        "embed backfill: stale memory failed; stays stale until next backfill");
                }
            }
        }
        // 会话段同口径：只补可入索引且无向量的活行（守卫在扫描查询内单点
        // ——与 BM25 段通道同一语义），只写向量不写段文档。按页取：每页
        // 至多 `batch` 行**完整行**（正文在内——不整批进内存），顺着 id
        // 游标推进；失败的行保持缺失，靠游标越过而不是靠「退出缺行集」
        let mut after: Option<String> = None;
        loop {
            let page = self
                .store
                .transcripts()
                .transcripts_without_vector(after.as_deref(), batch)
                .await?;
            let full = page.len() == batch;
            for t in &page {
                // embedder 中途被摘掉：`embed_transcript_vec` 的空转（Ok(None) 折成
                // Ok(false)）与条件写跳过合流，分不开——须在循环里先判，停掉会话段
                // 且不计 skipped（剩余行留给下一轮），不然会被错计成跳过
                if self.embedder.read().unwrap().is_none() {
                    return Ok(report);
                }
                match self.embed_transcript_vec(t).await {
                    Ok(true) => report.segments_embedded += 1,
                    // 段行在嵌入期间被重采或清理：条件写跳过——不写，计入 skipped
                    Ok(false) => report.skipped += 1,
                    Err(e) => {
                        report.segment_errors += 1;
                        tracing::warn!(transcript_id = %t.id, error = %e,
                            "embed backfill: segment failed; stays missing until next backfill");
                    }
                }
            }
            if !full {
                break; // 不满页 = 已到尾
            }
            after = Some(page[page.len() - 1].id.clone());
        }
        Ok(report)
    }

    /// 强制重嵌一步：自 `cursor` 起用现行 embedder 重算（落库比对内容，写了才计数）并覆盖
    /// 至多 `batch` 条向量（先记忆后会话段，各按 id 升序）——换嵌入模型后库里已有向量
    /// 仍是旧模型算的，缺行回填管不到它们。一步有界，调用方拿返回的游标
    /// 续跑到 `None`：连接中断后从上次游标接着跑，不必从头。游标形态
    /// `m:<id>` / `t:<id>`（在该 id 之后继续），`None` 从头；畸形游标报
    /// Invalid（静默从头会把已处理的前缀再嵌一遍）。embedder 为 `None`
    /// 时 0/0 且游标 `None`（能力关闭不报错）。
    pub async fn reembed_step(&self, batch: usize, cursor: Option<&str>) -> Result<ReembedStep> {
        let mut report = BackfillReport::default();
        if self.embedder.read().unwrap().is_none() {
            tracing::warn!("embed reembed: embedder not configured; nothing to do");
            return Ok(ReembedStep {
                report,
                cursor: None,
            });
        }
        let batch = batch.max(1);
        let (phase, after) = parse_reembed_cursor(cursor)?;
        let segments_after: Option<&str>;
        if phase == ReembedPhase::Memories {
            let ids = self.store.memories().memory_ids_after(after, batch).await?;
            if !ids.is_empty() {
                for id in &ids {
                    match self.embed_memory_written(id).await {
                        Ok(Some(true)) => report.embedded += 1,
                        // 重嵌期间行被改写：条件写跳过——留给后写者自己的重嵌或下一轮回填
                        Ok(Some(false)) => {
                            report.skipped += 1;
                            tracing::debug!(memory_id = %id,
                                "embed reembed: memory row gone or changed while embedding; not counted, re-run if it stays on the old model");
                        }
                        // embedder 中途被摘掉：能力没了，不是「这一行被跳过」
                        Ok(None) => tracing::debug!(memory_id = %id,
                            "embed reembed: embedder removed while embedding; not counted"),
                        Err(e) => {
                            report.errors += 1;
                            tracing::warn!(memory_id = %id, error = %e,
                                "embed reembed: memory failed (old vector stays)");
                        }
                    }
                }
                return Ok(ReembedStep {
                    report,
                    cursor: Some(format!("{REEMBED_CURSOR_MEMORIES}{}", ids[ids.len() - 1])),
                });
            }
            // 记忆取尽 → 进入会话段（从头）
            segments_after = None;
        } else {
            segments_after = after;
        }
        let rows = self
            .store
            .transcripts()
            .unprocessed_transcripts(segments_after, batch as u32, true)
            .await?;
        for t in rows.iter().filter(|t| TranscriptIndexer::indexable(t)) {
            // embedder 中途被摘掉：与 backfill 的会话段同因（空转与条件写跳过合流回
            // `false`），先判后嵌——跳出本页，停下的行留在旧模型上，续跑时重算；
            // 游标照旧按整页计算
            if self.embedder.read().unwrap().is_none() {
                break;
            }
            match self.embed_transcript_vec(t).await {
                Ok(true) => report.segments_embedded += 1,
                // 段行在嵌入期间被重采或清理：条件写跳过——不写，计入 skipped
                Ok(false) => report.skipped += 1,
                Err(e) => {
                    report.segment_errors += 1;
                    tracing::warn!(transcript_id = %t.id, error = %e,
                        "embed reembed: segment failed (old vector stays)");
                }
            }
        }
        // 满页 → 游标落在页尾行（守卫跳过的行也可作游标——它只要求是活行
        // id）；不满页 → 已到尾
        let cursor = (rows.len() == batch)
            .then(|| format!("{REEMBED_CURSOR_SEGMENTS}{}", rows[rows.len() - 1].id));
        Ok(ReembedStep { report, cursor })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReembedPhase {
    Memories,
    Segments,
}

/// 强制重嵌游标解析：`m:<id>` / `t:<id>`（id 非空）；`None` 与空串 = 从头。
fn parse_reembed_cursor(cursor: Option<&str>) -> Result<(ReembedPhase, Option<&str>)> {
    let invalid = |raw: &str| {
        CoreError::Invalid(format!(
            "invalid embed-backfill cursor {raw:?} (expected m:<id> or t:<id>)"
        ))
    };
    let Some(raw) = cursor.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok((ReembedPhase::Memories, None));
    };
    let (phase, prefix) = if raw.starts_with(REEMBED_CURSOR_MEMORIES) {
        (ReembedPhase::Memories, REEMBED_CURSOR_MEMORIES)
    } else if raw.starts_with(REEMBED_CURSOR_SEGMENTS) {
        (ReembedPhase::Segments, REEMBED_CURSOR_SEGMENTS)
    } else {
        return Err(invalid(raw).into());
    };
    let id = &raw[prefix.len()..];
    if id.is_empty() {
        return Err(invalid(raw).into());
    }
    Ok((phase, Some(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 游标解析：`m:` / `t:` + 非空 id；None / 空串 / 纯空白 = 从头；
    /// 未知前缀、缺 id → Invalid（静默从头会让已处理的前缀被再嵌一遍）。
    #[test]
    fn reembed_cursor_parse_table() {
        assert_eq!(
            parse_reembed_cursor(None).unwrap(),
            (ReembedPhase::Memories, None)
        );
        for empty in ["", "  "] {
            assert_eq!(
                parse_reembed_cursor(Some(empty)).unwrap(),
                (ReembedPhase::Memories, None)
            );
        }
        assert_eq!(
            parse_reembed_cursor(Some("m:01A")).unwrap(),
            (ReembedPhase::Memories, Some("01A"))
        );
        assert_eq!(
            parse_reembed_cursor(Some(" t:01B ")).unwrap(),
            (ReembedPhase::Segments, Some("01B"))
        );
        for bad in ["x:1", "m:", "t:", "01A", "m01A"] {
            let err = parse_reembed_cursor(Some(bad)).unwrap_err();
            assert!(
                matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(_))),
                "{bad:?} 应是 Invalid：{err}"
            );
        }
    }
}
