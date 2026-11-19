//! `DirectBackend`：serve 端直连 lingtai-core 的 [`MemoryBackend`] 实现。
//!
//! M3-1 起 core 的 store 数据面经 async trait（阻塞池桥接在 SQLite 实现
//! 内部），本层直接 await；`search` 走 `Lingtai::hybrid_search`
//! （M2-9：向量召回 + RRF + 条件 rerank；未配置 embedder 时门面内部等价
//! BM25，wire 不变）、`add` 成功后内联 await 嵌入（M2-9 R-M2-7：嵌入失败
//! 仅 warn，绝不阻断）。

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

/// capture 本体（M9-T3 起 actor 参数化）：REST `/api/capture`（有身份模式
/// 记 `human:<user>`，无鉴权态沿用 "agent"）与 [`DirectBackend::capture`]
/// （MCP mem_capture，actor 固定 "agent"）共用同一分流与校验——行为零漂移。
///
/// - `kind="transcript"` → payload 须含 machine/project/session_id/agent/
///   content，按 (owner, machine, session_id) upsert（M2-2 服务端去重，
///   M18 起 upsert 键含 owner）；M14（spec §12.10，Task B 接线）起走
///   [`Lingtai::capture_transcript`] 单点——三态判定 + Rewrite 且开关开时
///   旧 source 记忆软失效联动（M18：联动按 owner 归属过滤，见门面文档；
///   开关随 `Lingtai` 门面走：serve 启动按 `[dream] invalidate_on_rewrite`
///   注入，缺省 true，direct 面同语义）；
///   `owner`（M18，spec §12.14，R-M18-1）是**显式入参**（不反解 actor
///   字符串——两概念正交）：REST 面传呈递 token 解析出的用户名（未鉴权
///   `"default"`），MCP direct 面恒 `"default"`（该面无身份传播）；
///   payload 携带的外来 owner 字段被 [`TranscriptPayload`] 反序列化
///   天然忽略（客户端不可声明租户）；
/// - 其余 kind → 落 events，actor 取入参。
pub async fn capture_event(lt: &Lingtai, ev: CaptureEvent, actor: &str, owner: &str) -> Result<()> {
    if ev.kind == "transcript" {
        let t: TranscriptPayload = serde_json::from_value(ev.payload).map_err(|e| {
            CoreError::Invalid(format!("transcript payload missing/invalid fields: {e}"))
        })?;
        let nt = NewTranscript {
            // M18（R-M18-1）：owner 只取调用方身份解析结果（显式入参）；
            // 空串由门面 capture_transcript 单点拒绝
            owner: owner.to_string(),
            machine: t.machine,
            project: t.project,
            session_id: t.session_id,
            agent: t.agent,
            content: t.content,
        };
        // 服务端去重（M2-2）+ M14 软失效联动（Rewrite 时，capture 两面同径）
        lt.capture_transcript(&nt).await?;
    } else {
        let ne = NewEvent {
            kind: ev.kind,
            actor: actor.to_string(),
            payload: ev.payload,
        };
        lt.store.append_event(&ne).await?;
    }
    Ok(())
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
            // MCP wire 冻结（M13，沿 explain 的 REST-only 先例）：
            // mem_search 不加时间参数，恒 None
            time: None,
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
        let m = self.lt.get(id).await?;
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
        let m = self.lt.add(new).await?;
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
        // MCP mem_capture 面（/mcp 直连）：actor 沿 "agent"（M1 起现状）；
        // owner 恒 "default"（M18）——工具调用不携带 AuthContext（鉴权门
        // 在 HTTP 层，身份不进 MCP 会话），与未鉴权部署同口径（R-M18-2）。
        capture_event(&self.lt, ev, "agent", "default").await
    }
}
