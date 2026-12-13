//! 底账（transcripts）写入服务：ledger 面的领域实现（方法体自 Lingtai
//! 门面迁入，调用方仍经 Lingtai 方法面）。段索引轮换与段嵌入等跨域
//! 检索副作用经 [`crate::LedgerHooks`] 端口回调门面实现。

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use anyhow::Result;
use lingtai_store::Store;
use lingtai_store::backend::{ReplaceKind, TranscriptUpsert};
use lingtai_types::model::{
    CoreError, Memory, MemoryStatus, NewEvent, NewTranscript, TranscriptRecord,
};

use crate::events::{EVENT_MEMORIES_INVALIDATED, INVALIDATE_ACTOR, INVALIDATE_EVENT_IDS_MAX};
use crate::hooks::LedgerHooks;

/// 底账写入服务（原 Lingtai 门面 ledger 方法体迁入）：按调用从门面
/// 构造——store 为同一后端的窄视图族句柄，段索引/段嵌入等跨域副作用
/// 经 [`LedgerHooks`] 借用门面实现，软失效开关由门面持有（借引用）。
/// 无独立生命周期，零 Arc 回指。
pub struct LedgerService<'a> {
    store: Store,
    hooks: &'a dyn LedgerHooks,
    invalidate_on_rewrite: &'a AtomicBool,
}

impl<'a> LedgerService<'a> {
    /// 按调用构造（hooks 通常即门面自身——见 facade.rs 的 `impl LedgerHooks`）。
    pub fn new(
        store: Store,
        hooks: &'a dyn LedgerHooks,
        invalidate_on_rewrite: &'a AtomicBool,
    ) -> Self {
        Self {
            store,
            hooks,
            invalidate_on_rewrite,
        }
    }

    /// 会话回退的软失效联动：Rewrite 重捕获后把旧 source 记忆批量置
    /// conflict（不删除——版本链留完整快照可回滚）；已 conflict 跳过
    /// （幂等）、archived 不动；命中 > 0 落 `memories.invalidated`
    /// 审计事件一条（memory_ids 截断 + overflow 计数）。不含 Rewrite
    /// 判定与开关（三态由 store upsert 返回，开关联动在 capture）。
    pub async fn invalidate_transcript_memories(&self, old: &TranscriptRecord) -> Result<usize> {
        // 前缀查询（BTreeMap 按 id 去重并保 id 升序确定序）
        let prefix = format!("lt:t:{}:{}:", old.machine, old.session_id);
        // owner 归属过滤：default = 共享租户不滤（全量命中）；具名 owner
        // 仅本人 personal 库及其项目子树（跨租户指针命中跳过）
        let owner_scope = if old.owner == "default" {
            None
        } else {
            // personal:<owner> 与 dream 侧 common::scope_of_owner 的具名分支
            // 同一映射（本 crate 不 import dream，注释交叉引用防映射漂移）
            Some(format!("personal:{}", old.owner))
        };
        // 具名 owner 命中面 = base 精确 ∪ `base:` 前缀子树（三段
        // `personal:<owner>:<project>` 产物同属本人库树，与 dream encode
        // 判重扩段同款口径）——精确等值会漏软失效；default（None）
        // 不滤，全量命中
        let owner_subtree = owner_scope.as_deref().map(|s| format!("{s}:"));
        let in_owner_tree = |m: &Memory| {
            match (owner_scope.as_deref(), owner_subtree.as_deref()) {
                (None, _) => true,
                (Some(s), Some(sub)) => m.scope == s || m.scope.starts_with(sub),
                (Some(_), None) => false, // 不可达：subtree 随 owner_scope 派生
            }
        };
        let mut targets: BTreeMap<String, Memory> = BTreeMap::new();
        for m in self
            .store
            .memories()
            .memories_by_source_prefix(&prefix)
            .await?
        {
            if !in_owner_tree(&m) {
                continue;
            }
            targets.insert(m.id.clone(), m);
        }

        let reason = format!(
            "transcript rewritten: session re-captured (machine={}, session={})",
            old.machine, old.session_id
        );
        let mut invalidated: Vec<String> = Vec::new();
        for (id, m) in targets {
            match m.status {
                // 仅 pending/active 失效；conflict 跳过（幂等）、archived 不动
                MemoryStatus::Pending | MemoryStatus::Active => {
                    let mem = self
                        .store
                        .memories()
                        .set_status(&id, MemoryStatus::Conflict, INVALIDATE_ACTOR, &reason)
                        .await?;
                    self.hooks.sync_index(&mem);
                    invalidated.push(id);
                }
                MemoryStatus::Conflict | MemoryStatus::Archived => {}
            }
        }
        if invalidated.is_empty() {
            return Ok(0);
        }
        // 事件审计一条（payload 截断 + 溢出计数 + machine/session 标识）
        let listed = invalidated.len().min(INVALIDATE_EVENT_IDS_MAX);
        let payload = serde_json::json!({
            "machine": old.machine,
            "session": old.session_id,
            "memory_ids": invalidated[..listed],
            "overflow": invalidated.len() - listed,
        });
        self.store
            .events()
            .append_event(&NewEvent {
                kind: EVENT_MEMORIES_INVALIDATED.to_string(),
                actor: INVALIDATE_ACTOR.to_string(),
                payload,
            })
            .await?;
        Ok(invalidated.len())
    }

    /// capture 写入面的 transcript 落库单点：三态 upsert + Rewrite 软失效
    /// 联动 + 段索引轮换（REST `/api/capture` 与 MCP `session_capture` 同经
    /// 此方法，两面行为一致）。Unchanged / Growth 如实判定但无副作用。
    pub async fn capture_transcript(&self, t: &NewTranscript) -> Result<TranscriptUpsert> {
        self.capture_transcript_timed(t, None).await
    }

    /// [`Self::capture_transcript`] 的时间保真形态：`at = Some(RFC3339)`
    /// 时以**事件时间**落库（自举回填路径——transcripts.at 是检索时间
    /// 上下文与 `lt:t:` 指针日期面的事实源，回填取墙钟会污染整条时间
    /// 线）；`at` 解析失败 fail-fast 报 Invalid（不静默回落墙钟——错位
    /// 时间一旦落库不可事后区分）；`None` 时与既有口逐字节一致
    /// （服务端墙钟）。
    pub async fn capture_transcript_timed(
        &self,
        t: &NewTranscript,
        at: Option<&str>,
    ) -> Result<TranscriptUpsert> {
        if t.owner.trim().is_empty() {
            return Err(CoreError::Invalid(
                "transcript owner must not be empty; fill it from identity resolution".into(),
            )
            .into());
        }
        if let Some(a) = at
            && chrono::DateTime::parse_from_rfc3339(a).is_err()
        {
            return Err(CoreError::Invalid(format!(
                "transcript at must be RFC3339, got {a:?} \
                     (event-time fidelity: reject instead of wall-clock fallback)"
            ))
            .into());
        }
        let up = self
            .store
            .transcripts()
            .upsert_transcript_tristate_timed(t, at)
            .await?;
        if let Some((old, ReplaceKind::Rewrite)) = &up.replaced
            && self
                .invalidate_on_rewrite
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            let n = self.invalidate_transcript_memories(old).await?;
            tracing::info!(
                machine = %old.machine,
                session = %old.session_id,
                invalidated = n,
                "capture: transcript rewritten; session memories soft-invalidated"
            );
        }
        // 写路径索引联动——单点收口在 capture（REST /api/capture、MCP
        // session_capture、ingest 调度、POST /api/transcripts 全部经此，等价
        // 单点）。upsert 是 DELETE+INSERT 每次生成新 ULID：旧行
        // （Unchanged/Growth/Rewrite 三态皆然）物理删除后，其段向量行
        // （sqlite 无 FK 不自愈）与 tantivy 段文档（进程内漂移，重启
        // rebuild 才收敛）都会以孤儿形态持续命中检索——先出索引再入新
        // 行。失败仅 warn 不阻断（向量/索引是可重建缓存，底账已提交是
        // 事实源——记忆面 sync_index 同哲学）。
        if let Some((old, _)) = &up.replaced
            && let Err(e) = self.deindex_transcript(&old.id).await
        {
            tracing::warn!(
                transcript_id = %old.id,
                error = %e,
                "capture: rotated-out segment deindex failed (rebuildable cache)"
            );
        }
        if let Err(e) = self.index_transcript(&up.record).await {
            tracing::warn!(
                transcript_id = %up.record.id,
                error = %e,
                "capture: segment index failed (rebuildable cache)"
            );
        }
        Ok(up)
    }

    /// 段入索引：embed content → 段向量行 + tantivy 段文档（可索引守卫
    /// 内置——untrusted / PDF 分块键（`…-pNNN`）段向量与文档**双跳过**：段向量
    /// 行同样会被召回，不能只挡文档；embedder 缺席 = 向量路空转）。
    /// 嵌入/向量写失败上抛（调用方 warn 降级）；段文档写失败仅 warn
    /// （可重建缓存；pg_search 形态整段跳过）。
    pub async fn index_transcript(&self, t: &TranscriptRecord) -> anyhow::Result<()> {
        if !self.hooks.transcript_indexable(t) {
            return Ok(());
        }
        if let Some(vec) = self.hooks.embed_transcript(t).await? {
            // 活行条件写：嵌入调用期间段行被并发重采删除时不建占位行
            self.store
                .transcripts()
                .transcript_upsert_vec_live(&t.id, &vec)
                .await?;
        }
        if !self.store.vectors().bm25_native()
            && let Err(e) = self.hooks.transcript_index_add(t)
        {
            tracing::warn!(
                transcript_id = %t.id,
                error = %e,
                "segment index doc add failed; index is a cache and will be rebuilt on next open"
            );
        }
        Ok(())
    }

    /// 段出索引：删段向量行 + 删 tantivy 段文档（capture 轮换旧行 /
    /// 保留清理 / GDPR 抹除三联动点的公共原语；PG 段向量 FK CASCADE
    /// 下删除为空集 no-op——显式调用保持两后端同序同义）。向量删除
    /// 失败上抛（调用方 warn 降级）；段文档删除 best-effort。
    pub async fn deindex_transcript(&self, id: &str) -> anyhow::Result<()> {
        self.deindex_transcripts(&[id]).await
    }

    /// 批量形态（多段同批出索引）；语义同 [`Self::deindex_transcript`]。
    pub async fn deindex_transcripts(&self, ids: &[&str]) -> anyhow::Result<()> {
        self.store.transcripts().transcript_delete_vec(ids).await?;
        self.hooks.transcript_index_delete(ids);
        Ok(())
    }

    /// 按会话键 tombstone 段行，并同步摘掉它们的段向量行与段索引文档。
    /// 索引联动在这里收口：只 tombstone 不摘索引，已清空的段会继续占段
    /// 检索两路的名额。摘索引失败只告警不回滚（底账 tombstone 是事实源）。
    pub async fn tombstone_sessions(
        &self,
        owner: &str,
        machine: &str,
        session_ids: &[String],
        now_rfc3339: &str,
    ) -> anyhow::Result<Vec<String>> {
        let ids = self
            .store
            .transcripts()
            .tombstone_transcript_sessions(owner, machine, session_ids, now_rfc3339)
            .await?;
        let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
        if let Err(e) = self.deindex_transcripts(&refs).await {
            tracing::warn!(
                error = %e,
                tombstoned = ids.len(),
                "tombstone 段的索引联动失败（段向量行无自愈面）"
            );
        }
        Ok(ids)
    }
}
