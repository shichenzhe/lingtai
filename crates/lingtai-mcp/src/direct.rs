//! `DirectBackend`：serve 端直连 lingtai-core 的 [`MemoryBackend`] 实现。
//!
//! core 的同步调用（sqlite 底账 + tantivy 索引）一律经
//! `tokio::task::spawn_blocking` 包裹，避免阻塞 async 运行时；
//! `search` 走 `Lingtai::hybrid_search`（M2-9：向量召回 + RRF + 条件
//! rerank；未配置 embedder 时门面内部等价 BM25，wire 不变）、
//! `add` 成功后内联 await 嵌入（M2-9 R-M2-7：嵌入失败仅 warn，绝不阻断）。

use std::sync::Arc;

use anyhow::Result;
use lingtai_core::Lingtai;
use lingtai_core::index::MemFilter;
use lingtai_core::model::{
    CoreError, Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript,
};

use crate::{AddMemoryRequest, CaptureEvent, MemoryBackend, MemoryDto};

/// 直连 core 的后端。
pub struct DirectBackend {
    pub lt: Arc<Lingtai>,
    pub default_scope: String,
}

fn to_dto(m: &Memory) -> MemoryDto {
    MemoryDto {
        id: m.id.clone(),
        type_: m.type_.as_str().to_string(),
        scope: m.scope.clone(),
        title: m.title.clone(),
        body: m.body.clone(),
        confidence: m.confidence,
        status: m.status.as_str().to_string(),
        tags: m.tags.clone(),
        sources: m.sources.clone(),
        modified_at: m.modified_at.clone(),
    }
}

/// `mem_capture` kind="transcript" 时的 payload 形状；缺字段在反序列化处报 Invalid。
#[derive(Debug, serde::Deserialize)]
struct TranscriptPayload {
    machine: String,
    project: String,
    session_id: String,
    agent: String,
    content: String,
}

#[async_trait::async_trait]
impl MemoryBackend for DirectBackend {
    async fn search(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
    ) -> Result<Vec<MemoryDto>> {
        let type_ = type_.map(|t| MemoryType::from_str(&t)).transpose()?;
        let filter = MemFilter {
            type_,
            status: None,
            scope,
        };
        // M2-9：mem_search 切 hybrid（向量召回 + RRF + 条件 rerank；未配置
        // embedder 时等价 BM25）。门面内部的同步短调用按 brief 约定内联。
        let hits = self.lt.hybrid_search(query, &filter, 20).await?;
        // 命中后逐 id 经 get 回填 Dto（顺带刷新 last_accessed_at）
        let mut out = Vec::with_capacity(hits.len());
        for hit in hits {
            if let Some(dto) = self.get(&hit.id).await? {
                out.push(dto);
            }
        }
        Ok(out)
    }

    async fn get(&self, id: &str) -> Result<Option<MemoryDto>> {
        let id = id.to_string();
        let lt = Arc::clone(&self.lt);
        let m = tokio::task::spawn_blocking(move || lt.get(&id)).await??;
        Ok(m.as_ref().map(to_dto))
    }

    async fn add(&self, req: AddMemoryRequest) -> Result<MemoryDto> {
        let new = NewMemory {
            type_: MemoryType::from_str(&req.type_)?,
            scope: req.scope.unwrap_or_else(|| self.default_scope.clone()),
            title: req.title,
            body: req.body,
            confidence: 0.5,
            status: MemoryStatus::Pending,
            tags: req.tags,
            sources: req.sources,
        };
        let lt = Arc::clone(&self.lt);
        let m = tokio::task::spawn_blocking(move || lt.add(new)).await??;
        // R-M2-7 落点：add 成功后内联 await 嵌入（REST save 与 MCP mem_add
        // 同经此处，单点覆盖）；失败仅 warn——save 永不因嵌入失败而失败
        // （缺向量行由 `lingtai embed` backfill 补齐）。
        if let Err(e) = self.lt.embed_memory(&m.id).await {
            tracing::warn!(memory_id = %m.id, error = %e,
                "embed after add failed; vector row missing until next backfill");
        }
        Ok(to_dto(&m))
    }

    async fn capture(&self, ev: CaptureEvent) -> Result<()> {
        let lt = Arc::clone(&self.lt);
        if ev.kind == "transcript" {
            let t: TranscriptPayload = serde_json::from_value(ev.payload).map_err(|e| {
                CoreError::Invalid(format!("transcript payload missing/invalid fields: {e}"))
            })?;
            let nt = NewTranscript {
                machine: t.machine,
                project: t.project,
                session_id: t.session_id,
                agent: t.agent,
                content: t.content,
            };
            // 服务端去重（M2-2）：同 (machine, session_id) 重传全量只留最新一行
            tokio::task::spawn_blocking(move || lt.store.upsert_transcript(&nt)).await??;
        } else {
            let ne = NewEvent {
                kind: ev.kind,
                actor: "agent".into(),
                payload: ev.payload,
            };
            tokio::task::spawn_blocking(move || lt.store.append_event(&ne)).await??;
        }
        Ok(())
    }
}
