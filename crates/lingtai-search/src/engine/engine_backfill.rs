//! 嵌入向量回填：缺行补齐 + 掉队向量重算（[`SearchEngine::backfill_embeddings`]，
//! 体自 engine.rs 平移并扩到会话段）与强制重嵌
//! （[`SearchEngine::reembed_step`]）；共享引擎模块私有面。编排面的两条进程内
//! 状态在此：毒行按轮退避（[`RowBackoff`] / [`backoff_rounds`] / [`is_content_rejection`]，
//! 账在 `SearchEngine::backoff`）与回填的单飞（`SearchEngine::backfill_guard`）。
//! 掉队扫描按现行 embedder 的指纹判——换模型后带指纹的向量行全部掉队、由这里重算；
//! 不挑内容的系统性失败（[`is_systemic_failure`]）本轮只试一行就短路，是这场全库重算的刹车；
//! 其余非「内容被拒」的失败整轮共用一个连续失败计数（[`ConsecutiveFailures`]），到阈值也刹。

use super::*;
use lingtai_types::model::CoreError;
use std::collections::HashSet;
use std::sync::Mutex;

/// 强制重嵌游标的阶段前缀：记忆 / 会话段。
const REEMBED_CURSOR_MEMORIES: &str = "m:";
const REEMBED_CURSOR_SEGMENTS: &str = "t:";

/// 退避跳轮数的封顶：`2^fails − 1` 自 fails = 6 起恒为它。63 轮 × 缺省 300 秒
/// 已是半天的量级——毒行到了这个地步该由人看，不是再拉长。
const BACKOFF_CAP_ROUNDS: u32 = 63;

/// 同一行连续失败不超过这么多次时照旧 `warn`，之后降到 `debug`（每轮一条
/// warn 正是退避要消的噪音；行有没有救回看报告里的 `embedded` / `errors`）。
const POISON_WARN_FAILS: u32 = 3;

/// 一轮回填里整轮共用的「连续失败」计数到了这个数就刹车：打一条 warn（带原因）、置
/// `aborted`、带着报告返回，余下的缺行 / 掉队扫描 / 会话段都不试、不记账（下一轮照常）。
/// 换模型会让掉队扫描列出全库——新端点回 5xx / 连接拒绝 / 挂住时，没有它每行各试一次、
/// 各一条 warn（挂住时每行等满超时，一轮 = 行数 × 超时，单飞锁期间不放、缺行与会话段的
/// 收敛全饿死）。内容被拒（[`is_content_rejection`]，按行退避的那些）不计入；一次成功清零。
const CONSECUTIVE_FAILURE_LIMIT: u32 = 5;

/// 整轮共用的连续失败计数（[`CONSECUTIVE_FAILURE_LIMIT`]）：不是内容被拒的失败加一、到
/// 阈值即刹车；一次成功清零。退避跳过的行不经它。
#[derive(Default)]
struct ConsecutiveFailures(u32);

impl ConsecutiveFailures {
    /// 记一次失败；`true` = 到阈值，该刹车了。
    fn failed(&mut self) -> bool {
        self.0 = self.0.saturating_add(1);
        self.0 >= CONSECUTIVE_FAILURE_LIMIT
    }

    /// 一次成功（写了 / 行变了没写 / embedder 被摘掉）：清零。
    fn reset(&mut self) {
        self.0 = 0;
    }
}

/// 毒行失败的日志：同一行连续失败 [`POISON_WARN_FAILS`] 次以内 `warn`，之后
/// 降到 `debug`。tracing 调用点的级别须是常量，只能两段各自选宏；`fails`
/// 作为字段一并记下。`$($field)*` 是 tracing 的字段表连同末尾的消息字面量。
macro_rules! poison_failure_log {
    ($fails:expr, $($field:tt)*) => {
        if $fails <= POISON_WARN_FAILS {
            tracing::warn!(fails = $fails, $($field)*);
        } else {
            tracing::debug!(fails = $fails, $($field)*);
        }
    };
}

/// 一行嵌入失败的账：`fails` 是连续失败次数（成功即清账），`skip_rounds`
/// 是接下来还要跳过的轮数（每轮减一，到 0 再试）。
pub(super) struct RowBackoff {
    fails: u32,
    skip_rounds: u32,
}

/// 失败 `fails` 次之后跳过的轮数：1 / 3 / 7 / 15 / 31 / 63（`2^fails − 1`），
/// 封顶 [`BACKOFF_CAP_ROUNDS`]；`fails = 0` 为 0。
fn backoff_rounds(fails: u32) -> u32 {
    // 移位量钳 6：2^6 − 1 恰是封顶，也防 fails 很大时溢出
    ((1u32 << fails.min(6)) - 1).min(BACKOFF_CAP_ROUNDS)
}

/// 嵌入失败是不是「这份内容被端点拒」——只有确定性的、这一份输入特有的失败才按轮
/// 退避：恰是 400 / 413 / 422 三类。其余 4xx（鉴权 401 / 403、路径或模型不对 404、
/// 方法不对 405、超时 408、限流 429 ……）、一切 5xx、链路错误、空响应 / 索引不合法、
/// 维度守卫、库写失败都不挑内容：端点恢复后的下一轮就该全部重试，不记账。
fn is_content_rejection(e: &anyhow::Error) -> bool {
    match e.downcast_ref::<lingtai_llm::HttpStatusError>() {
        Some(h) => matches!(h.status.as_u16(), 400 | 413 | 422),
        None => false,
    }
}

/// 嵌入失败是不是「系统性」的——与这一行的内容无关、对每一行都会同样失败：向量维度与
/// 库内不符（换了个维度不同的模型）、鉴权不对 401 / 403、路径或模型不对 404、限流 429。
/// 回填试到这样一种失败就不再往下试：换模型会让掉队扫描列出全库，没有这道刹车时每轮
/// 对全库各调一次嵌入、再各失败一次。5xx / 408 / 链路错误 / 其它失败可能挑内容，照旧逐行。
fn is_systemic_failure(e: &anyhow::Error) -> bool {
    if e.downcast_ref::<lingtai_store::backend::VectorDimMismatch>()
        .is_some()
    {
        return true;
    }
    match e.downcast_ref::<lingtai_llm::HttpStatusError>() {
        Some(h) => matches!(h.status.as_u16(), 401 | 403 | 404 | 429),
        None => false,
    }
}

/// 一轮回填里的退避账（账在 `SearchEngine::backoff`，这里只按行包三步：查账 /
/// 记失败 / 清账）。本轮碰过的键记进 `touched`，轮末据此剪掉没再见到的行。
struct RoundBackoff<'a> {
    map: &'a Mutex<HashMap<String, RowBackoff>>,
    touched: HashSet<String>,
}

impl RoundBackoff<'_> {
    /// 这一行本轮是否跳过：在退避中就把剩余跳轮数减一；在账上但轮数已到 0
    /// 的记为碰过、不跳。不在账上的不碰。
    fn skips(&mut self, key: &str) -> bool {
        let mut map = self.map.lock().unwrap();
        match map.get_mut(key) {
            Some(b) if b.skip_rounds > 0 => {
                b.skip_rounds -= 1;
                self.touched.insert(key.to_string());
                true
            }
            Some(_) => {
                self.touched.insert(key.to_string());
                false
            }
            None => false,
        }
    }

    /// 嵌入失败：连续失败加一、按它定跳轮数；返回新的连续失败次数（定日志级别）。
    fn record_failure(&mut self, key: &str) -> u32 {
        let mut map = self.map.lock().unwrap();
        let b = map.entry(key.to_string()).or_insert(RowBackoff {
            fails: 0,
            skip_rounds: 0,
        });
        b.fails = b.fails.saturating_add(1);
        b.skip_rounds = backoff_rounds(b.fails);
        self.touched.insert(key.to_string());
        b.fails
    }

    /// 嵌入成功（写了 / 条件写跳过 / 行没了都算）：清账。
    fn clear(&mut self, key: &str) {
        self.map.lock().unwrap().remove(key);
        self.touched.remove(key);
    }

    /// 轮末：本轮没再见到的键删掉（行删了或修好了，账不涨）。
    fn prune(&self) {
        self.map
            .lock()
            .unwrap()
            .retain(|k, _| self.touched.contains(k));
    }
}

impl SearchEngine {
    /// 清空毒行退避账：人的显式动作（REST 非 force 的手动回填先调它）与换 embedder
    /// （[`Self::set_embedder`]）——旧模型 / 旧端点对某一行下的「毒」结论对新配置
    /// 不作数，下一回全部重试。调度器那条路不调它。
    pub fn reset_backoff(&self) {
        self.backoff.lock().unwrap().clear();
    }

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
    /// 存量向量行来历不明，不在其中；哈希带现行 embedder 的指纹——换了模型，带指纹的行全部
    /// 掉队、这一轮重算完），逐条经 [`Self::embed_memory_written`]——写了才计数；会话段
    /// 按 `batch` 行一页顺着游标取全。幂等；单条失败计数后继续，失败行留给下次调用；embedder 为 `None` 时空转。
    /// 内容被端点拒的毒行（[`is_content_rejection`]）按轮退避（[`RowBackoff`]）：失败一次跳
    /// 1 轮、两次 3 轮……成功即清账，轮末把本轮没再见到的行从账上删掉；端点 / 链路 / 守卫类
    /// 失败不挑内容，不记账、每轮照旧重试——其中的系统性失败（[`is_systemic_failure`]）本轮
    /// 只试一行：计一次 `errors`、打一条 warn 就带着报告返回；其余的整轮共用一个连续失败
    /// 计数（[`CONSECUTIVE_FAILURE_LIMIT`]），到了也带着报告返回（一条 warn）——两条早退都置
    /// `aborted`，余下的缺行 / 掉队扫描 / 会话段都不试也不记账（中途返回不剪账），下一轮照常。
    /// `reembed_step` 不走这份账也不短路。进程内单飞：另一条回填 / 强制重嵌在飞时立即返回
    /// `busy`（计数全 0），不排队。
    pub async fn backfill_embeddings(&self, batch: usize) -> Result<BackfillReport> {
        // 单飞：拿不到锁就是「另一次回填在跑」——攥着它直到函数体结束
        let Ok(_single_flight) = self.backfill_guard.try_lock() else {
            return Ok(BackfillReport {
                busy: true,
                ..Default::default()
            });
        };
        let mut report = BackfillReport::default();
        // 整轮共用的连续失败计数（三个循环共用：一次成功清零）
        let mut consecutive = ConsecutiveFailures::default();
        // 指纹只取一次：整轮按同一份判掉队
        let model_fp = {
            let guard = self.embedder.read().unwrap();
            match guard.as_ref() {
                Some(e) => e.0.fingerprint(),
                None => {
                    tracing::warn!("embed backfill: embedder not configured; nothing to do");
                    return Ok(report);
                }
            }
        };
        let mut backoff = RoundBackoff {
            map: &self.backoff,
            touched: HashSet::new(),
        };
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
                if backoff.skips(id) {
                    report.backoff += 1;
                    continue;
                }
                match self.embed_memory_written(id).await {
                    Ok(Some(true)) => {
                        report.embedded += 1;
                        backoff.clear(id);
                        consecutive.reset();
                    }
                    // 嵌入期间行被改写：条件写跳过——行仍缺向量，留给下一轮
                    Ok(Some(false)) => {
                        report.skipped += 1;
                        backoff.clear(id);
                        consecutive.reset();
                        tracing::debug!(memory_id = %id,
                            "embed backfill: memory row gone or changed while embedding; left for the next round");
                    }
                    // embedder 中途被摘掉：能力没了，不是「这一行被跳过」
                    Ok(None) => {
                        consecutive.reset();
                        tracing::debug!(memory_id = %id, "embed backfill: embedder removed while embedding; not counted")
                    }
                    Err(e) => {
                        report.errors += 1;
                        // 系统性失败：本轮到此为止，余下的行不试、不记账（下一轮照常）
                        if is_systemic_failure(&e) {
                            tracing::warn!(memory_id = %id, error = %e,
                                "embed backfill: systemic failure; the rest of this round is not \
                                 tried (dims mismatch / auth / wrong path / rate limited)");
                            report.aborted = true;
                            return Ok(report);
                        }
                        if is_content_rejection(&e) {
                            let fails = backoff.record_failure(id);
                            poison_failure_log!(fails, memory_id = %id, error = %e,
                                "embed backfill: memory failed; stays missing until next backfill");
                        } else if consecutive.failed() {
                            // 连续失败刹车：本轮到此为止，余下的行不试、不记账（下一轮照常）
                            tracing::warn!(memory_id = %id, error = %e,
                                "embed backfill: {CONSECUTIVE_FAILURE_LIMIT} consecutive failures this \
                                 round; the rest of this round is not tried (the endpoint is failing \
                                 on every row)");
                            report.aborted = true;
                            return Ok(report);
                        } else {
                            tracing::warn!(memory_id = %id, error = %e,
                                "embed backfill: memory failed; stays missing until next backfill");
                        }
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
            .stale_vector_ids(i64::MAX as usize, &model_fp)
            .await?;
        report.stale = stale.len();
        for id in &stale {
            if backoff.skips(id) {
                report.backoff += 1;
                continue;
            }
            match self.embed_memory_written(id).await {
                Ok(Some(true)) => {
                    report.embedded += 1;
                    backoff.clear(id);
                    consecutive.reset();
                }
                // 重算期间行又被改写：条件写跳过——留给后写者自己的重嵌或下一轮
                Ok(Some(false)) => {
                    report.skipped += 1;
                    backoff.clear(id);
                    consecutive.reset();
                    tracing::debug!(memory_id = %id,
                        "embed backfill: stale memory row gone or changed while embedding; stays stale until next backfill");
                }
                // embedder 中途被摘掉：能力没了，不是「这一行被跳过」
                Ok(None) => {
                    consecutive.reset();
                    tracing::debug!(memory_id = %id, "embed backfill: embedder removed while embedding; not counted")
                }
                Err(e) => {
                    report.errors += 1;
                    // 系统性失败：本轮到此为止（掉队行已按指纹列出，`stale` 如实计数）
                    if is_systemic_failure(&e) {
                        tracing::warn!(memory_id = %id, error = %e,
                            "embed backfill: systemic failure; the rest of this round is not \
                             tried (dims mismatch / auth / wrong path / rate limited)");
                        report.aborted = true;
                        return Ok(report);
                    }
                    if is_content_rejection(&e) {
                        let fails = backoff.record_failure(id);
                        poison_failure_log!(fails, memory_id = %id, error = %e,
                            "embed backfill: stale memory failed; stays stale until next backfill");
                    } else if consecutive.failed() {
                        // 连续失败刹车（掉队行已按指纹列出，`stale` 如实计数）
                        tracing::warn!(memory_id = %id, error = %e,
                            "embed backfill: {CONSECUTIVE_FAILURE_LIMIT} consecutive failures this \
                             round; the rest of this round is not tried (the endpoint is failing \
                             on every row)");
                        report.aborted = true;
                        return Ok(report);
                    } else {
                        // 端点 / 链路 / 守卫类失败不挑内容：不记账、每轮照旧重试、每轮 warn
                        tracing::warn!(memory_id = %id, error = %e,
                            "embed backfill: stale memory failed; stays stale until next backfill");
                    }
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
                if backoff.skips(&t.id) {
                    report.backoff += 1;
                    continue;
                }
                match self.embed_transcript_vec(t).await {
                    Ok(true) => {
                        report.segments_embedded += 1;
                        backoff.clear(&t.id);
                        consecutive.reset();
                    }
                    // 段行在嵌入期间被重采或清理：条件写跳过——不写，计入 skipped
                    Ok(false) => {
                        report.skipped += 1;
                        backoff.clear(&t.id);
                        consecutive.reset();
                    }
                    Err(e) => {
                        report.segment_errors += 1;
                        // 系统性失败：本轮到此为止，余下的段不试、不记账
                        if is_systemic_failure(&e) {
                            tracing::warn!(transcript_id = %t.id, error = %e,
                                "embed backfill: systemic failure; the rest of this round is not \
                                 tried (dims mismatch / auth / wrong path / rate limited)");
                            report.aborted = true;
                            return Ok(report);
                        }
                        if is_content_rejection(&e) {
                            let fails = backoff.record_failure(&t.id);
                            poison_failure_log!(fails, transcript_id = %t.id, error = %e,
                                "embed backfill: segment failed; stays missing until next backfill");
                        } else if consecutive.failed() {
                            // 连续失败刹车：本轮到此为止，余下的段不试、不记账
                            tracing::warn!(transcript_id = %t.id, error = %e,
                                "embed backfill: {CONSECUTIVE_FAILURE_LIMIT} consecutive failures this \
                                 round; the rest of this round is not tried (the endpoint is failing \
                                 on every row)");
                            report.aborted = true;
                            return Ok(report);
                        } else {
                            // 端点 / 链路 / 守卫类失败不挑内容：不记账、每轮照旧重试、每轮 warn
                            tracing::warn!(transcript_id = %t.id, error = %e,
                                "embed backfill: segment failed; stays missing until next backfill");
                        }
                    }
                }
            }
            if !full {
                break; // 不满页 = 已到尾
            }
            after = Some(page[page.len() - 1].id.clone());
        }
        // 整轮扫完才剪账：中途因 embedder 被摘掉退出的那轮不算（没扫到的行不能当「没再见到」）
        backoff.prune();
        Ok(report)
    }

    /// 强制重嵌一步：自 `cursor` 起用现行 embedder 重算（落库比对内容，写了才计数）并覆盖
    /// 至多 `batch` 条向量（先记忆后会话段，各按 id 升序）——换嵌入模型后，带指纹的记忆向量
    /// 由缺行回填按指纹掉队自动重算，管不到的是升级前的存量记忆向量（旧算法的哈希）与会话段
    /// （没有哈希）：它们靠这里。一步有界，调用方拿返回的游标
    /// 续跑到 `None`：连接中断后从上次游标接着跑，不必从头。游标形态
    /// `m:<id>` / `t:<id>`（在该 id 之后继续），`None` 从头；畸形游标报
    /// Invalid（静默从头会把已处理的前缀再嵌一遍）。embedder 为 `None`
    /// 时 0/0 且游标 `None`（能力关闭不报错）。用户的显式动作：不退避、不读
    /// 不写毒行账；与缺行回填共用单飞锁——另一次回填在飞时答 `busy` 且游标原样回传。
    pub async fn reembed_step(&self, batch: usize, cursor: Option<&str>) -> Result<ReembedStep> {
        let Ok(_single_flight) = self.backfill_guard.try_lock() else {
            return Ok(ReembedStep {
                report: BackfillReport {
                    busy: true,
                    ..Default::default()
                },
                cursor: cursor.map(str::to_string),
            });
        };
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

    /// 连续失败计数：前 [`CONSECUTIVE_FAILURE_LIMIT`] − 1 次不到阈值、第 [`CONSECUTIVE_FAILURE_LIMIT`]
    /// 次到；一次成功清零后重新数；不会溢出（饱和加）。
    #[test]
    fn consecutive_failures_table() {
        let mut c = ConsecutiveFailures::default();
        for i in 1..CONSECUTIVE_FAILURE_LIMIT {
            assert!(!c.failed(), "第 {i} 次失败不到阈值");
        }
        assert!(c.failed(), "第 {CONSECUTIVE_FAILURE_LIMIT} 次失败到阈值");
        assert!(
            c.failed(),
            "到阈值之后仍到（没有清零就不再往下试，这里只锁语义）"
        );
        c.reset();
        for i in 1..CONSECUTIVE_FAILURE_LIMIT {
            assert!(!c.failed(), "清零后第 {i} 次失败不到阈值");
        }
        let mut big = ConsecutiveFailures(u32::MAX);
        assert!(big.failed(), "饱和加不溢出");
    }

    /// 只有「内容被端点拒」才记账：恰是 400 / 413 / 422 三类；别的 4xx（鉴权 401 / 403、
    /// 404、405、408、415、429）、一切 5xx、非 HTTP 状态类的失败都不是。
    #[test]
    fn is_content_rejection_table() {
        let http = |code: u16| {
            anyhow::Error::new(lingtai_llm::HttpStatusError {
                what: "embeddings failed",
                status: reqwest::StatusCode::from_u16(code).unwrap(),
                body: String::new(),
            })
        };
        for code in [400, 413, 422] {
            assert!(is_content_rejection(&http(code)), "{code} 应是内容被拒");
        }
        for code in [401, 403, 404, 405, 408, 415, 429, 500, 502, 503, 504] {
            assert!(
                !is_content_rejection(&http(code)),
                "{code} 不挑内容：不记账"
            );
        }
        for e in [
            anyhow::anyhow!("embeddings response empty for memory x"),
            anyhow::anyhow!("POST http://x/embeddings: connection refused"),
        ] {
            assert!(!is_content_rejection(&e), "{e} 不是 HTTP 状态类失败");
        }
        // 经 `.context` 包一层仍认得（anyhow 的 downcast 穿过 context 层）
        let wrapped = http(400).context("embed memory");
        assert!(is_content_rejection(&wrapped));
    }

    /// 系统性失败 = 维度与库内不符（类型化的 `VectorDimMismatch`）、鉴权 401 / 403、路径或模型
    /// 不对 404、限流 429；内容被拒的 400 / 413 / 422、405 / 408 / 415、一切 5xx、空响应、
    /// 链路错误、「dim 与 vec 长度不符」的字符串错都不是（可能挑内容，照旧逐行）。
    #[test]
    fn is_systemic_failure_table() {
        let http = |code: u16| {
            anyhow::Error::new(lingtai_llm::HttpStatusError {
                what: "embeddings failed",
                status: reqwest::StatusCode::from_u16(code).unwrap(),
                body: String::new(),
            })
        };
        let dims = || {
            anyhow::Error::new(lingtai_store::backend::VectorDimMismatch {
                dim: 3,
                store_dims: 2,
            })
        };
        for code in [401, 403, 404, 429] {
            assert!(is_systemic_failure(&http(code)), "{code} 应是系统性失败");
        }
        for code in [400, 413, 422, 405, 408, 415, 500, 502, 503, 504] {
            assert!(
                !is_systemic_failure(&http(code)),
                "{code} 不短路：可能挑内容"
            );
        }
        assert!(is_systemic_failure(&dims()));
        assert!(
            is_systemic_failure(&dims().context("upsert vector if content")),
            "经 .context 包一层仍认得"
        );
        assert_eq!(
            dims().to_string(),
            "vector dim 3 != store dims 2 (dims fixed at open)",
            "Display 带两个维度"
        );
        for e in [
            anyhow::anyhow!("embeddings response empty for memory x"),
            anyhow::anyhow!("POST http://x/embeddings: connection refused"),
            anyhow::anyhow!("vector dim 3 != vec len 2 for memory x"),
        ] {
            assert!(!is_systemic_failure(&e), "{e} 不是系统性失败");
        }
        // 两个判定互斥：内容被拒的三类不是系统性失败，系统性的四类不是内容被拒
        for code in [400, 413, 422] {
            assert!(!is_systemic_failure(&http(code)));
        }
        for code in [401, 403, 404, 429] {
            assert!(!is_content_rejection(&http(code)));
        }
    }

    /// 退避跳轮数：第 1 次失败跳 1 轮、第 2 次 3 轮、第 3 次 7 轮……（`2^fails − 1`），
    /// 自第 6 次起封顶 63；很大的失败次数不溢出、仍是 63。
    #[test]
    fn backoff_rounds_table() {
        assert_eq!((1u32 << 6) - 1, BACKOFF_CAP_ROUNDS, "封顶常量 = 2^6 − 1");
        assert_eq!(backoff_rounds(0), 0);
        assert_eq!(backoff_rounds(1), 1);
        assert_eq!(backoff_rounds(2), 3);
        assert_eq!(backoff_rounds(3), 7);
        assert_eq!(backoff_rounds(4), 15);
        assert_eq!(backoff_rounds(5), 31);
        assert_eq!(backoff_rounds(6), 63);
        assert_eq!(backoff_rounds(7), 63);
        assert_eq!(backoff_rounds(100), 63);
        assert_eq!(backoff_rounds(u32::MAX), 63);
    }

    /// 退避账的三步 + 轮末剪账：失败记账并定跳轮数、跳轮递减到 0 再试、成功
    /// 清账、本轮没再见到的键删掉（行删了或修好了）。
    #[test]
    fn round_backoff_records_skips_clears_and_prunes() {
        let map = Mutex::new(HashMap::new());
        let fresh = || RoundBackoff {
            map: &map,
            touched: HashSet::new(),
        };
        // 第一轮：a 失败两次 → 跳 3 轮；gone 失败一次 → 跳 1 轮；不在账上的 b 不跳
        let mut round = fresh();
        assert!(!round.skips("b"));
        assert_eq!(round.record_failure("a"), 1);
        assert_eq!(round.record_failure("a"), 2);
        assert_eq!(round.record_failure("gone"), 1);
        round.prune();
        assert_eq!(map.lock().unwrap().len(), 2, "碰过的两行留账");

        // 第二轮：a 跳满 3 轮后不跳（记为碰过）；gone 跳它那 1 轮
        let mut round = fresh();
        assert!(round.skips("a"));
        assert!(round.skips("a"));
        assert!(round.skips("a"));
        assert!(!round.skips("a"), "轮数用尽：记为碰过、不跳");
        assert!(round.skips("gone"));
        round.prune();
        {
            let map = map.lock().unwrap();
            assert_eq!((map["a"].fails, map["a"].skip_rounds), (2, 0));
            assert_eq!((map["gone"].fails, map["gone"].skip_rounds), (1, 0));
        }

        // 第三轮：两行都没再见到（行删了或修好了）→ 剪掉，账不涨
        let round = fresh();
        round.prune();
        assert!(map.lock().unwrap().is_empty(), "没再见到的键删掉");

        // 成功清账
        let mut round = fresh();
        round.record_failure("c");
        round.clear("c");
        assert!(map.lock().unwrap().is_empty());
    }
}
