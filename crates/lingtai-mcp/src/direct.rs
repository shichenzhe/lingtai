//! `DirectBackend`：serve 端直连 Lingtai 门面（lingtai-memory）的 [`MemoryBackend`] 实现。
//!
//! core 的 store 数据面经 async trait（阻塞池桥接在 SQLite 实现
//! 内部），本层直接 await；`search` 走 `Lingtai::hybrid_search`
//! （向量召回 + RRF + 条件 rerank；未配置 embedder 时门面内部等价
//! BM25，wire 不变）、`add` 成功后内联 await 嵌入（嵌入失败
//! 仅 warn，绝不阻断）。
//!
//! （spec §A4-2）：`source`（source_view）进程内回溯——记忆行经
//! `get_memory` 后逐 `lt:t:` 指针 `resolve_pointer`（两代指针分径在 core
//! 单点），行级 owner 门自查（T2 修复的同款门：direct 面无 HTTP 层守卫
//! 必须自带）。扩 `lt:e:` 簇指针：静默读按 id 取关联记忆行
//! （archived 亦可）聚合概要条目，不递归。
//! 记忆指针族扩 `lt:promote:`/`lt:generalize:`（L1 晋升件→
//! 个人库原件 / L2 泛化件→项目库原件），按 id 回表同径。
//! 单指针底账读失败折 kind=error entry 按指针隔离（一条坏
//! 指针不炸整聚合；direct 面无 HTTP 越权信号，Err 恒基础设施类）。

use std::sync::Arc;

use anyhow::Result;
use lingtai_identity::{AuthContext, ScopeGuard};
use lingtai_memory::Lingtai;
use lingtai_search::index::MemFilter;
use lingtai_store::backend::{Event, MemoryOrder, Role, ScopeView, SearchHit};
use lingtai_store::tpointer_store::resolve_pointer;
use lingtai_types::model::{
    CoreError, HandoffStatus, Memory, MemoryStatus, MemoryType, NewEvent, NewMemory, NewTranscript,
    ProposalPatch, reserved_pointer, reserved_pointer_msg,
};
use lingtai_types::pointer::PointerResolution;

use crate::{
    GraphHitDto, HANDOFF_ACTIVE, HandoffAcceptOutcome, HandoffBrief, HandoffDetail, MemIdentity,
    MemoryAddRequest, MemoryBackend, MemoryBrief, MemoryDto, MemorySearchResponse,
    NOTE_MEMORY_MISSING, NOTE_MISSING, SessionCaptureEvent, SourceEntry, SourceViewResponse,
    handoff_visible, memory_pointer_id, non_personal_note, owner_of_scope,
};

/// 直连 core 的后端。
///
/// 构造单点：[`DirectBackend::new`]（全参
/// ——serve `run()` 的 /mcp 生产接线形态）与 [`DirectBackend::with_defaults`]
/// （缺省便利——未配 `[dream] default_user` 的部署恒等形态，测试缺省点
/// 同值）。`default_scope`/`owner` 字段随之私有（外部仅 `lt` 可读——集成
/// 测试直查底账的既有用法）：字段增删不再波及数十处字面量手填，构造
/// 面收口到本 impl。
pub struct DirectBackend {
    /// core 门面（集成测试读 `b.lt.store` 直查底账——保持公开）。
    pub lt: Arc<Lingtai>,
    /// `memory_add` 未传 scope 时的回填缺省（serve 侧经 `dream_default_scope`
    /// 同源注入）。
    default_scope: String,
    /// direct 面缺省属主：身份门 [`Self::ensure_operator_scope`] 在无会话
    /// 身份时的回落属主，`search_as` 的 owner 锚同源取它；serve 侧按
    /// `[dream] default_user` 注入（与 `default_scope` 同键同源）。
    owner: String,
    /// 用户写入面自动审策略（governance auto_approve，serve 从
    /// `[governance]` 配置注入；None = 关——恒 pending 零漂移）。
    auto_review: Option<lingtai_memory::AutoReviewPolicy>,
    /// 写入面原子化抽取器（R4-D1：`memory_add` 长文本 → N 条原子事实，
    /// 拆分非覆盖全走 pending 门；serve 从 `[governance] extract_on_add`
    /// + `[llm.chat]` 双重闸注入；槽内 None = 关——原文单条直通零漂移）。
    ///
    /// 共享槽：模型接入设置保存后热刷新换新，飞行中的请求持旧值自然用完释放。
    extractor: ExtractorSlot,
    /// 置信度判定器（`[governance] judge_confidence` + `[llm.chat]` 注入；
    /// 槽内 None = 无判定——写入面置信度取缺省分）。客户端自报的
    /// `confidence` 恒不采信，见 [`Self::resolve_confidence`]。
    judge: JudgeSlot,
}

/// 写入面抽取器共享槽（serve 装配建槽注入；热刷新写槽）。
pub type ExtractorSlot =
    std::sync::Arc<std::sync::RwLock<Option<std::sync::Arc<crate::extract::AddExtractor>>>>;

/// 写入面置信度判定器共享槽（同 [`ExtractorSlot`]）。
pub type JudgeSlot =
    std::sync::Arc<std::sync::RwLock<Option<std::sync::Arc<dyn crate::judge::ConfidenceJudge>>>>;

/// 读槽瞬像：读锁内 clone（不跨 await 持锁）。
pub(crate) fn slot_take<T: Clone>(slot: &std::sync::RwLock<Option<T>>) -> Option<T> {
    slot.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// 提案自动审的判定句柄：运行时读共享判定槽（模型接入热刷新换新后，
/// 后续提案自然用新值）；槽内无判定器答缺省分，判定失败连根因上抛
/// （门面留提案 pending 并落 warn）。
struct SlotJudge {
    slot: JudgeSlot,
}

#[async_trait::async_trait]
impl lingtai_memory::ProposalJudge for SlotJudge {
    async fn judge(&self, input: &lingtai_memory::ProposalJudgeInput<'_>) -> anyhow::Result<f64> {
        crate::judge::slot_judge(
            &self.slot,
            &crate::judge::JudgeInput {
                type_: input.type_,
                title: input.title,
                body: input.body,
            },
        )
        .await
    }
}

impl DirectBackend {
    /// 全参构造（serve 的 /mcp 直连落点：`default_scope` / `owner` 与
    /// `[dream] default_user` 同键注入，`auto_review` 取自动审策略，None =
    /// 关）。策略与判定槽同时装进门面的提案自动审闸，REST 与直连面共用。
    pub fn new(
        lt: Arc<Lingtai>,
        default_scope: impl Into<String>,
        owner: impl Into<String>,
        auto_review: Option<lingtai_memory::AutoReviewPolicy>,
    ) -> Self {
        let backend = Self {
            lt,
            default_scope: default_scope.into(),
            owner: owner.into(),
            auto_review,
            extractor: std::sync::Arc::new(std::sync::RwLock::new(None)),
            judge: std::sync::Arc::new(std::sync::RwLock::new(None)),
        };
        backend
            .lt
            .set_proposal_gate(backend.auto_review.clone().map(|policy| {
                lingtai_memory::ProposalGate {
                    policy,
                    judge: Some(std::sync::Arc::new(SlotJudge {
                        slot: std::sync::Arc::clone(&backend.judge),
                    })),
                }
            }));
        backend
    }

    /// builder：注入写入面置信度判定器（serve 组合根消费——缺省 None =
    /// 无判定零调用，既有调用点零改动）。
    pub fn with_judge(
        self,
        judge: Option<std::sync::Arc<dyn crate::judge::ConfidenceJudge>>,
    ) -> Self {
        *self.judge.write().unwrap_or_else(|e| e.into_inner()) = judge;
        self
    }

    /// 判定器槽句柄（serve 组合根收集进热刷新面用；builder 后值不变）。
    pub fn judge_slot(&self) -> JudgeSlot {
        std::sync::Arc::clone(&self.judge)
    }

    /// builder：注入写入面原子化抽取器（M102 R4-D1；serve 组合根
    /// `extract_on_add && [llm.chat]` 双重闸通过后调用——缺省 None =
    /// 关闭零漂移，既有调用点零改动）。
    pub fn with_extractor(
        self,
        extractor: Option<std::sync::Arc<crate::extract::AddExtractor>>,
    ) -> Self {
        *self.extractor.write().unwrap_or_else(|e| e.into_inner()) = extractor;
        self
    }

    /// 抽取器槽句柄（同 [`Self::judge_slot`]）。
    pub fn extractor_slot(&self) -> ExtractorSlot {
        std::sync::Arc::clone(&self.extractor)
    }

    /// 缺省便利构造：`default_scope="personal:default"` / `owner="default"`
    /// ——未配 `[dream] default_user` 的部署恒等形态（与 serve 缺省接线
    /// 同值零漂移）；测试缺省点用（字面量手填收口）。
    pub fn with_defaults(lt: Arc<Lingtai>) -> Self {
        Self::new(lt, "personal:default", "default", None)
    }

    /// owner 自查门（镜像 source_view T2 门）：personal:* 目标
    /// owner 段须等于 effective owner——M78起 `identity_owner`
    /// 在场时身份优先（非超管会话身份，工具层经 `*_as` 覆写传递——
    /// effective_owner = `identity_owner.unwrap_or(self.owner)`，F-1 缺口
    /// 闭合），缺省回落配置 owner（现状零漂移）；team/project 放行
    /// （trusted-operator——direct 面操作者身份来自部署配置/会话身份，
    /// 同源语义）。拒绝经 [`CoreError::Invalid`]（err_data 映射
    /// invalid_params——对 agent 是入参问题），不区分在场性不泄漏行
    /// 内容。
    fn ensure_operator_scope(
        &self,
        target_id: &str,
        scope: &str,
        identity_owner: Option<&str>,
    ) -> Result<()> {
        let effective_owner = identity_owner.unwrap_or(&self.owner);
        if let Some(scope_owner) = owner_of_scope(scope)
            && scope_owner != effective_owner
        {
            return Err(CoreError::Invalid(format!(
                "memory {target_id} is outside operator scope"
            ))
            .into());
        }
        Ok(())
    }

    /// 提案族（edit / deprecate）的取目标门：静默读 → not found → owner 自查门 → 响读
    /// → 按响读到的现 scope 复判（有权限的提案请求触目标行一次，行为不变；目标在
    /// 两次读之间被删，由门面自己的静默读答 not found）——被拒的请求不触目标行 recency。
    /// `guard = Some(非特权身份的授权门)` 时复判含角色门（#65：此前只复判 owner 门，
    /// 行迁 scope 的窄窗里直连落提案而 REST `row_for_write` 会拒）；None = 信任态
    /// 直过（超管/无身份——与工具层 `ensure_identity_row` 直过分支同源）。
    async fn gated_target(
        &self,
        target_id: &str,
        operator: Option<&str>,
        guard: Option<&ScopeGuard>,
    ) -> Result<()> {
        let target = self
            .lt
            .store
            .get_memory_quiet(target_id)
            .await?
            .ok_or_else(|| CoreError::Invalid(format!("memory {target_id} not found")))?;
        self.ensure_operator_scope(target_id, &target.scope, operator)?;
        if let Some(m) = self.lt.get(target_id).await? {
            // 门面的 propose 不带 operator 守卫：行在两次读之间被迁 scope 时，
            // 这里是直连提案路径上唯一会再判一次的地方（owner 门 + #65 的角色门）
            self.ensure_operator_scope(target_id, &m.scope, operator)?;
            if let Some(guard) = guard {
                crate::access::authorize_row(guard, target_id, &m.scope, Role::Writer)?;
            }
        }
        Ok(())
    }

    /// 抽取产物落库（R4-D1 主臂——调用方保证 `facts.len() >= 2`）：
    /// N 条逐条走 add_reviewed（恒 pending 门，auto-approve 照常生效），
    /// 每条 sources 追加同批锚 `extract-on-add:<8hex>`（同次反查键）；
    /// type 缺省回原 req.type_、tags 原值∪fact.tags 去重保序、
    /// confidence 逐条判定（判定器缺席取缺省 0.5；客户端自报值不采信）；trigger_at/expires_at 不继承
    /// （显式时间键绑定原文整体——逐条共享会误触发，裁决 R-M102-3）；
    /// occurred_at 继承请求值（讲的是同一件事的同一个时刻）。
    /// 返回首条 DTO + extracted_ids = 全部行 id。
    async fn add_extracted(
        &self,
        req: &MemoryAddRequest,
        fallback_type: MemoryType,
        facts: &[crate::extract::ExtractedFact],
    ) -> Result<MemoryDto> {
        let anchor = crate::extract::extract_batch_anchor();
        let scope = req
            .scope
            .clone()
            .unwrap_or_else(|| self.default_scope.clone());
        let mut ids = Vec::with_capacity(facts.len());
        let mut first: Option<lingtai_types::model::Memory> = None;
        for fact in facts {
            let mut tags = req.tags.clone();
            for t in &fact.tags {
                if !tags.contains(t) {
                    tags.push(t.clone());
                }
            }
            let mut sources = req.sources.clone();
            sources.push(anchor.clone());
            let fact_type = fact
                .type_
                .as_deref()
                .and_then(|s| MemoryType::from_str(s).ok())
                .unwrap_or_else(|| fallback_type.clone());
            let (confidence, judged) = self
                .resolve_confidence(fact_type.as_str(), fact.title.as_deref(), &fact.body)
                .await;
            let new = NewMemory {
                type_: fact_type,
                scope: scope.clone(),
                title: fact.title.clone(),
                body: fact.body.clone(),
                confidence,
                status: MemoryStatus::Pending,
                tags,
                sources,
                trigger_at: None,
                expires_at: None,
                fired_at: None,
                // 拆分出的每条继承请求值（讲的是同一件事的同一个时刻）
                occurred_at: req.occurred_at.clone(),
                pinned: None,
            };
            let m = self
                .lt
                .add_reviewed(new, self.auto_review_policy(judged))
                .await?;
            self.embed_memory_quiet(&m).await; // 嵌入失败 warn 不阻断（同现状单条臂）
            if first.is_none() {
                first = Some(m.clone());
            }
            ids.push(m.id);
        }
        let mut dto = to_dto(&first.expect("facts.len() >= 2 由调用方保证"));
        dto.extracted_ids = Some(ids);
        Ok(dto)
    }

    /// 写入面置信度：判定器在场取模型分，缺席取缺省分；判定失败置
    /// 已判位为假（调用方 fail-closed）。客户端自报的 confidence 不采信。
    async fn resolve_confidence(
        &self,
        type_: &str,
        title: Option<&str>,
        body: &str,
    ) -> (f64, bool) {
        match crate::judge::slot_judge(
            &self.judge,
            &crate::judge::JudgeInput { type_, title, body },
        )
        .await
        {
            Ok(score) => (score, true),
            Err(e) => {
                tracing::warn!(error = %e,
                    "confidence judge failed; memory keeps default confidence and stays pending \
                     (fail-closed)");
                (crate::judge::DEFAULT_ADD_CONFIDENCE, false)
            }
        }
    }

    /// 自动审策略取用：判定失败（`judged = false`）时置 None——记忆留
    /// pending 并落 `memories.added` 介入事件。
    fn auto_review_policy(&self, judged: bool) -> Option<&lingtai_memory::AutoReviewPolicy> {
        if judged {
            self.auto_review.as_ref()
        } else {
            None
        }
    }

    /// add 后内联 await 嵌入（失败仅 warn——save 永不因嵌入失败而失败，
    /// 缺向量行由 `lingtai embed` backfill 补齐）。
    async fn embed_memory_quiet(&self, m: &lingtai_types::model::Memory) {
        if let Err(e) = self.lt.embed_memory(&m.id).await {
            tracing::warn!(memory_id = %m.id, error = %e,
                "embed after add failed; vector row missing until next backfill");
        }
    }

    /// 调用者的所属团队（池单 gate 的成员资格判定单源）：花名册全量
    /// 过滤 user 列、team 升序去重——serve `my_teams_for` 同源语义（本面
    /// 不依赖 server crate，自带实现；DAO 不做权限判定）。每调用一次
    /// 查询可接受（交接单量级低）。
    async fn my_teams_of(&self, me: &str) -> Result<Vec<String>> {
        let mut teams: Vec<String> = self
            .lt
            .store
            .list_team_members()
            .await?
            .into_iter()
            .filter(|r| r.user == me)
            .map(|r| r.team)
            .collect();
        teams.sort();
        teams.dedup();
        Ok(teams)
    }

    /// 检索命中行的回填：逐 id 静默读（[`MemoryBackend::get_quiet`]），行不在场
    /// 跳过、顺序同命中序——回填不再对命中行多写一次访问时刻。
    async fn hit_dtos(&self, hits: &[SearchHit]) -> Result<Vec<MemoryDto>> {
        let mut out = Vec::with_capacity(hits.len());
        for hit in hits {
            if let Some(dto) = self.get_quiet(&hit.id).await? {
                out.push(dto);
            }
        }
        Ok(out)
    }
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
        created_at: m.created_at.clone(),
        occurred_at: m.occurred_at.clone(),
        expires_at: m.expires_at.clone(),
        // prospective 两读键投影（skip None——
        // 普通记忆 wire 形状零漂移；挂账行「何时到期」读回呈现）
        trigger_at: m.trigger_at.clone(),
        fired_at: m.fired_at.clone(),
        proposal_kind: lingtai_types::model::proposal_kind_of(&m.sources)
            .map(|(k, _)| k.as_str().to_string()),
        proposal_target: lingtai_types::model::proposal_kind_of(&m.sources).map(|(_, t)| t),
        // 提案目标置顶位仅 REST 面回填（列表与单条 GET；MCP 两形态同不带）
        proposal_target_pinned: None,
        viewer_role: None,
        proposal_applied: None,
        extracted_ids: None,
        pinned: m.pinned,
    }
}

/// REST `POST /api/capture` 的 kind="transcript" payload 形状；缺字段在反序列化处报 Invalid。
#[derive(Debug, serde::Deserialize)]
struct TranscriptPayload {
    machine: String,
    project: String,
    session_id: String,
    agent: String,
    content: String,
    /// （devpipeline Task 2）可选事件时间（RFC3339）——自举回填路径的
    /// 时间保真透传（窗首消息 timestamp；transcripts.at 是检索时间上下文与
    /// `lt:t:` 指针日期面的事实源，不得取墙钟）。缺键 = None = 服务端墙钟
    /// （既有调用面 wire 形状与行为零漂移）；非法值由门面单点拒绝。
    ///
    /// 信任边界（T2 评审 F3）：at 是**只有客户端知道的事实**（事件发生的
    /// 时刻服务端无从得知——墙钟只知捕获时刻），与 content 同级信任锚：
    /// 能写 content 的调用方本就能写任意正文，at 不扩大攻击面；当前部署
    /// 形态 = 单用户 localhost 自举（capture 门 = 本人 personal writer
    /// ），client == owner，无伪造动机面。**多租户开放前应钳制**
    /// （如拒绝远未来 at 防时间线投毒——近过去允许，历史回填是本特性的
    /// 存在理由）——递延记档。
    #[serde(default)]
    at: Option<String>,
    /// （spec 2026-11-28）外部上下文标记（additive 键）：true =
    /// 不可信会话（粘贴的网文/他源材料）——行照常落库（`lt:t:` 溯源与
    /// 读面不受影响），encode 门下推排除（不进提炼——污染隔离在源头）。
    /// 缺键 = false（既有调用面 wire 形状与行为零漂移）。REST `/api/capture`
    /// 共经本 payload 形状（payload 本就是自由 JSON，可选键 additive）。
    #[serde(default)]
    untrusted: bool,
}

/// capture 本体（actor 参数化）：REST `/api/capture`（有身份模式
/// 记 `human:<user>`，无鉴权态沿用 "agent"）的采集落点——现存的唯一
/// 采集路径（MCP 面无采集工具）。
///
/// - `kind="transcript"` → payload 须含 machine/project/session_id/agent/
///   content，按 (owner, machine, session_id) upsert（服务端去重，
///   upsert 键含 owner）；（spec §12.10 接线）走
///   [`Lingtai::capture_transcript`] 单点——三态判定 + Rewrite 且开关开时
///   旧 source 记忆软失效联动（联动按 owner 归属过滤，见门面文档；
///   开关随 `Lingtai` 门面走：serve 启动按 `[dream] invalidate_on_rewrite`
///   注入，缺省 true，direct 面同语义）；
///   payload 可选 `at`（RFC3339）= 事件时间
///   透传（自举回填时间保真；缺省墙钟零漂移——见 [`TranscriptPayload`]
///   与 [`Lingtai::capture_transcript_timed`]）；
///   `owner`（spec §12.14）是**显式入参**（不反解 actor
///   字符串——两概念正交）：REST 面的裁定在调用方——特权请求（超管 /
///   无鉴权信任态）显式声明的 `owner` 才被采信，其余恒落请求身份
///   （未鉴权 `"default"`）；本函数不认 payload 的 owner 字段
///   （[`TranscriptPayload`] 反序列化丢弃）；
/// - 其余 kind → 落 events，actor 取入参（kind 不在本函数校验：采集入口
///   在 serve 的 REST handler，服务端自有的事件域在那里拒）。
pub async fn capture_event(
    lt: &Lingtai,
    ev: SessionCaptureEvent,
    actor: &str,
    owner: &str,
) -> Result<()> {
    if ev.kind == "transcript" {
        let t: TranscriptPayload = serde_json::from_value(ev.payload).map_err(|e| {
            CoreError::Invalid(format!("transcript payload missing/invalid fields: {e}"))
        })?;
        // 可选事件时间先取出（部分移动前借用收口）
        let at = t.at.clone();
        let nt = NewTranscript {
            // owner 只取调用方身份解析结果（显式入参）；
            // 空串由门面 capture_transcript 单点拒绝
            owner: owner.to_string(),
            machine: t.machine,
            project: t.project,
            session_id: t.session_id,
            agent: t.agent,
            content: t.content,
            // 外部上下文标记透传（缺省 false 零漂移）
            untrusted: t.untrusted,
        };
        // 服务端去重 + Rewrite 时旧 source 记忆软失效联动
        lt.capture_transcript_timed(&nt, at.as_deref()).await?;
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
    ) -> Result<MemorySearchResponse> {
        // DRY 委托 [`Self::search_as`] 的 None 形态（配置 owner
        // 现状语义单点收口在 search_as 覆写，两法不异化——
        // propose_edit → propose_edit_as 同款先例；时间键 M99
        // 仅 memory_search 工具面，search 面 None 不过滤零漂移）
        self.search_as(query, type_, scope, None, None, None, None, None)
            .await
    }

    /// direct 面覆写：双通道检索——memories（hybrid）+
    /// transcripts（transcript_search）两独立上下文块。**单次 LLM 改写
    /// 双消费**（控制器裁定「双改写调用收口」）：
    /// [`Lingtai::hybrid_search_outcome`] 带外产出改写产物，喂
    /// transcript 通道的 `pre_rewrite`——同一次 memory_search 不出现第二次
    /// rewrite LLM 调用。`owner` = transcript 通道检索锚（`Some(会话
    /// 用户名)` 工具层会话身份 / `None` 配置 trusted-operator）；
    /// top_k 取门面独立槽（`transcript_top_k`，不与 memories 的 20 共享
    /// ——spec §1.2）；disabled 门在门面内收口（恒空 → 键缺席）。
    /// `since`/`until`（M99）：raw 串经 [`TimeRange::parse_opt`] 归一
    /// 进 MemFilter.time——非法/空串 → invalid_params（与 REST 同名
    /// 参数 400 语义同源；MCP wire 冻结就此解冻）。
    #[allow(clippy::too_many_arguments)]
    async fn search_as(
        &self,
        query: &str,
        type_: Option<String>,
        scope: Option<String>,
        owner: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
        as_of: Option<&str>,
        view: Option<&ScopeView>,
    ) -> Result<MemorySearchResponse> {
        let type_ = type_.map(|t| MemoryType::from_str(&t)).transpose()?;
        // wire 折叠单点（G2 历史回看通道）：as_of 与 since/until 互斥 +
        // 时间效果折叠 time.until + 状态效果 historical——与 REST
        // handler 同用 [`MemFilter::with_as_of`]（错误语义同源）。
        let flt = MemFilter::with_as_of(since, until, as_of).map_err(|e| {
            anyhow::Error::new(CoreError::Invalid(format!(
                "parameter since/until/as_of invalid: {e}"
            )))
        })?;
        let historical = flt.historical;
        // MemFilter type_/scope 列表化——MCP wire 冻结单值，
        // 构造点机械 vec 化（vec![单值] 与旧单值同语义，行为零漂移）。
        // graph_hits 锚定仍吃原始 scope 参数（单值 raw 串）。
        let filter = MemFilter {
            type_: type_.map(|t| vec![t]),
            status: None,
            scope: scope.clone().map(|s| vec![s]),
            // MCP wire 冻结——memory_search 不加 not 参数（REST-only，
            // 沿 explain 先例），恒 None
            not_type: None,
            not_scope: None,
            // tags MCP wire 冻结（REST-only，M99 裁决——R4-B2 backlog
            // 原文 REST 面；not_* 同口径），恒 None
            tags: None,
            // M99 解冻：since/until additive 时间键（非法 → 上方
            // invalid_params；均 None = 不过滤零漂移）；G2：as_of 折叠产物
            time: flt.time,
            // TTL 过期行检索面缺省隐身（false——与 REST
            // /api/search 缺省同口径；wire 不加开关键，治理面走 REST）
            include_expired: false,
            historical,
        };
        // memory_search 切 hybrid（向量召回 + RRF + 条件 rerank；未配置
        // embedder 时等价 BM25）。门面内部的同步短调用按 brief 约定内联。
        // 取数口换 [`Lingtai::hybrid_search_outcome`]——同管线
        // 同行为（view = 工具层授权门给出的行级视图 / explain=false），仅多带出
        // 改写产物供双通道共享。
        let outcome = self
            .lt
            .hybrid_search_outcome(query, &filter, view, 20)
            .await?;
        let hits = outcome.hits;
        // 命中后逐 id 静默读回填 Dto（命中行的访问时刻只由引擎的命中回写写——
        // 与 REST `/api/search` 的 `hit_rows` 同口径；读权门在检索的行级视图里）
        let out = self.hit_dtos(&hits).await?;
        // （spec 2026-11-24）graph_hits additive 块——scope 锚定
        // （精确 personal，[`lingtai_graph::graph_hits_anchor`] 单点，与
        // REST `/api/search` 同口径）→ 门面 `search_graph_hits`（enabled
        // 门 + personal 门 + hops 在门面内收口；配置槽 serve 启动注入，
        // 本面不持副本）。独立上下文块，不融合不重排。
        let graph_hits: Vec<GraphHitDto> = match lingtai_graph::graph_hits_anchor(scope.as_deref())
        {
            Some(scope) => match self
                .lt
                .search_graph_hits(query, &scope, self.lt.entity_graph_hops())
                .await
            {
                Ok(gh) => gh.iter().map(GraphHitDto::from).collect(),
                // 存储抖动只丢块（None）不上
                // 抛——工具不因独立上下文块的存储错而整错（主检索
                // 照常）；warn 可 grep 计数（`{e:#}` 因果链，与 REST
                // /api/search 同文——单点 grep 双面）
                Err(e) => {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "graph_hits block dropped on storage error (M47 A-1 fail-open); search continues"
                    );
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        // （spec 2026-11-29 §1.2）transcript_hits additive 块——
        // transcripts 段检索独立上下文块（原文证据层，不融合不重排
        // ）。改写产物双消费（上取 outcome）；owner = 会话身份，
        // 无身份时回落配置 trusted-operator；渲染走 timeannot 单点
        // （`transcript_hit_dtos`——与 REST 面同源；按
        // `transcript_render` 配置槽分派 full/plain）。存储错 fail-open
        // 丢块（独立块的抖动不拖垮主检索，warn 单点
        // grep 双面同文）。
        let pre_rewrite: Option<lingtai_search::engine::RewriteProduct> = outcome
            .rewritten_query
            .clone()
            .map(|kw| (kw, outcome.rewritten_time.clone()));
        let effective_owner = owner.unwrap_or(&self.owner);
        let transcript_hits = match self
            .lt
            .transcript_search(
                query,
                effective_owner,
                self.lt.transcript_top_k(),
                pre_rewrite.as_ref(),
            )
            .await
        {
            Ok(th) => {
                crate::transcript_hit_dtos(&th, chrono::Utc::now(), self.lt.transcript_render())
            }
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    "transcript_hits block dropped on storage error (M91 fail-open); search continues"
                );
                Vec::new()
            }
        };
        // 空 → None（键缺席实例与 outputSchema 的
        // 非 required 声明一致（Option 形态，见 MemorySearchResponse 注）
        Ok(MemorySearchResponse {
            hits: out,
            graph_hits: (!graph_hits.is_empty()).then_some(graph_hits),
            transcript_hits: (!transcript_hits.is_empty()).then_some(transcript_hits),
            retrieval: outcome.hint,
        })
    }

    async fn get(&self, id: &str) -> Result<Option<MemoryDto>> {
        let m = self.lt.get(id).await?;
        Ok(m.as_ref().map(to_dto))
    }

    async fn get_quiet(&self, id: &str) -> Result<Option<MemoryDto>> {
        Ok(self
            .lt
            .store
            .get_memory_quiet(id)
            .await?
            .as_ref()
            .map(to_dto))
    }

    /// 与 serve REST 列表端点同口径（`list_memories_ranged` 全参形态，`view` =
    /// 工具层授权门给出的行级视图，range 恒 None）；exclude_expired=true：
    /// skill 语义 = 可用能力，TTL 过期即不可用（与目录面缺省隐身互为镜像）。
    async fn list_skills(
        &self,
        scope: Option<&str>,
        limit: u32,
        view: Option<&ScopeView>,
    ) -> Result<Vec<MemoryDto>> {
        let scope_list: Option<Vec<String>> = scope.map(|s| vec![s.to_string()]);
        let mems = self
            .lt
            .store
            .list_memories_ranged(
                Some(&[MemoryType::Procedural]),
                Some(&MemoryStatus::Active),
                scope_list.as_deref(),
                None,
                None,
                None,
                view,
                None,
                true,
                None,
                MemoryOrder::ModifiedAtDesc,
                limit,
                0,
            )
            .await?;
        Ok(mems.iter().map(to_dto).collect())
    }

    /// （spec §六）到期目录：core [`StoreBackend::
    /// list_fired_triggers`] 直取（窗口/ack/排序谓词在存储层单点；now
    /// 服务端墙钟——due_sched tick 同形态；批上限 [`DUE_CATALOG_LIMIT`]
    /// 单源）。scope 段语法透传（None = 全库——可见性执法在 serve
    /// reader 门，本面无 HTTP 层守卫的直连形态同 list_skills 现状）。
    async fn list_due(&self, scope: Option<&str>, window_secs: u64) -> Result<Vec<MemoryDto>> {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true);
        let mems = self
            .lt
            .store
            .list_fired_triggers(
                &now,
                window_secs,
                scope,
                lingtai_store::backend::DUE_CATALOG_LIMIT,
            )
            .await?;
        Ok(mems.iter().map(to_dto).collect())
    }

    async fn scope_guard(&self, identity: Option<&MemIdentity>) -> Result<ScopeGuard> {
        let auth = identity.map(|m| AuthContext {
            user: m.user.clone(),
            is_super: m.is_super,
        });
        Ok(
            ScopeGuard::for_identity(lingtai_store::Store::from_arc(self.lt.store.clone()), auth)
                .await?,
        )
    }

    async fn add(&self, req: MemoryAddRequest) -> Result<MemoryDto> {
        // expires_at 归一收口在 Lingtai::add
        // 单点（core 层——direct/rest/dream/未来 import 全调用方统一
        // 覆盖，双后端落库串同形铁则）；本面仅透传原始键。
        // trigger_at 同款——归一在 Lingtai::add
        // 单点，本面透传原始键（非法形态 Invalid → REST 400/MCP 工具错）。
        // 抽取分支（M102 R4-D1）：extractor 在场 + body 达阈 → LLM 拆分；
        // 产物 ≥2 条走 add_extracted（拆分非覆盖）；0/1 条（拆分无意义）
        // 与 LLM 失败（fail-open）均落原文单条现状路径。req 字段借用作
        // 式：type_ 已解析、其余在两臂各取所需（原文臂 move req 全字段）。
        // 保留指针（lt: 命名空间）在入口拒：REST save 与 MCP direct 形态都经
        // 这里，先于抽取与置信度判定——被拒的请求不花模型调用；领域咽口只守
        // 提案两族，其余族由这里的入口守
        if let Some(entry) = reserved_pointer(&req.sources) {
            return Err(CoreError::Invalid(reserved_pointer_msg(entry)).into());
        }
        let type_ = MemoryType::from_str(&req.type_)?;
        let ex = slot_take(&self.extractor);
        if let Some(ex) = ex
            && ex.should_extract(&req.body)
        {
            match ex.extract(&req.body).await {
                Ok(facts) if facts.len() >= 2 => {
                    return self.add_extracted(&req, type_, &facts).await;
                }
                Ok(_) => {}
                Err(e) => tracing::warn!(error = %e,
                        "extract_on_add failed; fallback to raw single entry (fail-open)"),
            }
        }
        let scope = req.scope.unwrap_or_else(|| self.default_scope.clone());
        let (confidence, judged) = self
            .resolve_confidence(type_.as_str(), req.title.as_deref(), &req.body)
            .await;
        let new = NewMemory {
            type_,
            scope,
            title: req.title,
            body: req.body,
            confidence,
            status: MemoryStatus::Pending,
            tags: req.tags,
            sources: req.sources,
            trigger_at: req.trigger_at,
            expires_at: req.expires_at,
            // 写入面恒 None（wire 不暴露——fire 由存储层扫描循环独占落账）
            fired_at: None,
            occurred_at: req.occurred_at,
            pinned: None,
        };
        // 用户写入面自动审（governance auto_approve）：policy 注入时走
        // add_reviewed 单点（过阈值自动批+approved 审计；否则留 pending
        // +added 介入事件）；None = add 直通零漂移。置信度来自
        // resolve_confidence（客户端自报值不采信）；判定失败时 policy
        // 置 None（fail-closed）。
        let m = self
            .lt
            .add_reviewed(new, self.auto_review_policy(judged))
            .await?;
        // add 成功后内联 await 嵌入（REST save 与 MCP memory_add
        // 同经此处，单点覆盖）；失败仅 warn——save 永不因嵌入失败而失败
        // （缺向量行由 `lingtai embed` backfill 补齐）。
        self.embed_memory_quiet(&m).await;
        Ok(to_dto(&m))
    }

    /// edit 提案：门面 reviewed 单点（本人库且自动审开启时同调用内应用
    /// 并返回目标行，否则返回 pending 提案行）。DRY 委托
    /// [`Self::propose_edit_as`] 的 `None` 形态（配置 owner 现状、信任态）。
    async fn propose_edit(&self, target_id: &str, patch: ProposalPatch) -> Result<MemoryDto> {
        self.propose_edit_as(target_id, patch, None, None).await
    }

    /// 身份感知 edit 提案：静默读 → not found → owner 自查门（`operator`
    /// 在场按会话身份判，缺省按配置 owner）→ 响读（[`Self::gated_target`]，
    /// `guard` 在场时按现 scope 复判角色门——#65）→ 门面 reviewed 单点；
    /// actor 记 operator 或 "agent"。
    async fn propose_edit_as(
        &self,
        target_id: &str,
        patch: ProposalPatch,
        operator: Option<&str>,
        guard: Option<&ScopeGuard>,
    ) -> Result<MemoryDto> {
        self.gated_target(target_id, operator, guard).await?;
        // actor 身份联动——operator 在场记会话用户名（提案审计可追），
        // 缺省 "agent"
        let m = self
            .lt
            .propose_edit_reviewed(
                target_id,
                &patch,
                operator.unwrap_or("agent"),
                "edit proposal via MCP",
            )
            .await?;
        Ok(to_dto(&m))
    }

    /// deprecate 提案：门序同 [`Self::propose_edit`]，reason 兼提案 body；
    /// DRY 委托 [`Self::propose_deprecate_as`] 的 `None` 形态。
    async fn propose_deprecate(&self, target_id: &str, reason: &str) -> Result<MemoryDto> {
        self.propose_deprecate_as(target_id, reason, None, None)
            .await
    }

    /// 身份感知 deprecate 提案：门序与 operator 语义同
    /// [`Self::propose_edit_as`]（个人域自动审不看置信度）。
    async fn propose_deprecate_as(
        &self,
        target_id: &str,
        reason: &str,
        operator: Option<&str>,
        guard: Option<&ScopeGuard>,
    ) -> Result<MemoryDto> {
        self.gated_target(target_id, operator, guard).await?;
        let m = self
            .lt
            .propose_deprecate_reviewed(target_id, reason, operator.unwrap_or("agent"))
            .await?;
        Ok(to_dto(&m))
    }

    /// （spec §六）ack 消费确认：门序同提案族（取目标 →
    /// not found → owner 门 [`Self::ensure_operator_scope`]）→ store
    /// [`StoreBackend::ack_trigger`] 单事务（双字段归零 + `memory.ack`
    /// 事件，actor = `operator.unwrap_or("agent")`——联动同款，
    /// 「谁 ack 的」审计可辨；fire 的 actor 恒 "prospective"
    /// 系统常量，两口径分流）。**未知 id → Invalid not found**
    /// （memory_deprecate 既有口径——ack_trigger 对未知 id 静默 0，区分由
    /// 本预取收口；幂等 no-op 只对行在场成立）。预取走
    /// `get_memory_quiet`（无副作用读——REST ack 路由同款：ack 是消费
    /// 确认非检索，不触 last_accessed_at 加权不变量）。
    async fn ack(&self, id: &str, operator: Option<&str>) -> Result<u64> {
        let target = self.lt.store.get_memory_quiet(id).await?;
        let target = target.ok_or_else(|| CoreError::Invalid(format!("memory {id} not found")))?;
        self.ensure_operator_scope(id, &target.scope, operator)?;
        self.lt
            .store
            .ack_trigger(id, operator.unwrap_or("agent"))
            .await
    }

    /// 交接单目录：超管 / 信任态全量，非超管按会话身份收窄（存储层
    /// 单点）——in 收件箱含发给本人的与本人所属团队池的活跃单（out 不
    /// 含池单支，all 全含）。无身份 = 信任态，me 恒 `DEFAULT_OWNER`
    /// ——与 REST 无鉴权分支同值，**不是**配置 owner（`[dream]
    /// default_user` 不参与判定）。
    async fn handoff_list(
        &self,
        direction: &str,
        me: Option<&str>,
        is_super: bool,
    ) -> Result<Vec<HandoffBrief>> {
        let user = me.unwrap_or(lingtai_types::DEFAULT_OWNER);
        let rows = if is_super {
            self.lt.store.list_handoffs_all(&HANDOFF_ACTIVE).await?
        } else {
            let my_teams = self.my_teams_of(user).await?;
            self.lt
                .store
                .list_handoffs(user, &my_teams, direction, &HANDOFF_ACTIVE)
                .await?
        };
        Ok(rows.iter().map(HandoffBrief::of_record).collect())
    }

    /// 交接单详情；信任态 me 口径同 [`Self::handoff_list`]。可见性门叠
    /// 池单团队支（活跃池单对目标团队成员可见；超管短路不查花名册——
    /// 门里 is_super 先中，池单支永不需要）。
    async fn handoff_get(
        &self,
        id: &str,
        me: Option<&str>,
        is_super: bool,
    ) -> Result<Option<HandoffDetail>> {
        let user = me.unwrap_or(lingtai_types::DEFAULT_OWNER);
        let my_teams = if is_super {
            Vec::new()
        } else {
            self.my_teams_of(user).await?
        };
        Ok(self
            .lt
            .store
            .get_handoff(id)
            .await?
            .filter(|rec| handoff_visible(rec, user, is_super, &my_teams))
            .as_ref()
            .map(HandoffDetail::of_record))
    }

    /// 接手：可见性门 → 受赠人/池单成员角色门 → 幂等短路（已是
    /// accepted）→ store CAS 认领 → `handoff.accepted` 审计旁路（REST
    /// 同规则：失败仅 warn，主写已提交）。信任态 me 口径同
    /// [`Self::handoff_list`]。角色门 = `to==me ∨ (to_user 缺 ∧ to_team
    /// ∈ me 的真花名册)`——**超管不豁免也不剥夺**（沿 recipient-only
    /// 只禁「接他人定向单」；恰是目标团队成员的超管接池单 → 成功，
    /// REST `7298ceea` 惰性补查的 direct 等价：角色门恒用现查花名册，
    /// 天然覆盖）。认领统一走 [`StoreBackend::claim_handoff`]（池单
    /// 物化 to_user、定向单 claimer==原受赠人等值改写；并发认领只有
    /// 一人成功）。
    async fn handoff_accept(
        &self,
        id: &str,
        me: Option<&str>,
        is_super: bool,
    ) -> Result<HandoffAcceptOutcome> {
        let user = me.unwrap_or(lingtai_types::DEFAULT_OWNER);
        let my_teams = self.my_teams_of(user).await?;
        let rec = self
            .lt
            .store
            .get_handoff(id)
            .await?
            .filter(|rec| handoff_visible(rec, user, is_super, &my_teams))
            .ok_or_else(|| CoreError::Invalid(format!("handoff {id} not found")))?;
        let can_claim = rec.to_user.as_deref() == Some(user)
            || (rec.to_user.is_none()
                && rec
                    .to_team
                    .as_deref()
                    .is_some_and(|t| my_teams.iter().any(|x| x == t)));
        if !can_claim {
            return Err(CoreError::Invalid(format!(
                "handoff {id}: accept is recipient-only (to_user) or a team-pool member (to_team)"
            ))
            .into());
        }
        if rec.status == HandoffStatus::Accepted {
            return Ok(HandoffAcceptOutcome {
                status: rec.status.as_str().to_string(),
                already: true,
            });
        }
        let actor = me
            .map(|u| format!("human:{u}"))
            .unwrap_or_else(|| "human:anonymous".to_string());
        let updated = self.lt.store.claim_handoff(id, user, &actor).await?;
        let e = NewEvent {
            kind: lingtai_memory::events::EVENT_HANDOFF_ACCEPTED.to_string(),
            actor: actor.clone(),
            payload: updated.event_payload(),
        };
        if let Err(err) =
            lingtai_store::backend::StoreBackend::append_event(&*self.lt.store, &e).await
        {
            tracing::warn!(
                kind = e.kind.as_str(),
                error = %err,
                "handoff 审计事件落库失败（主操作已提交）"
            );
        }
        Ok(HandoffAcceptOutcome {
            status: updated.status.as_str().to_string(),
            already: false,
        })
    }

    /// 事件游标增量读：core `list_events_since` 直通（webhook
    /// 投递面同一原语）——`None` 归一空串（该原语空串 = 从头，trait 文档
    /// 同口径）。core 原语全 kind 无过滤 → scan 位恒 =
    /// rows 批尾（与旧行为逐字节同）。
    async fn list_events_since(
        &self,
        after: Option<&str>,
        limit: u32,
    ) -> Result<(Vec<Event>, Option<String>)> {
        let rows = self
            .lt
            .store
            .list_events_since(after.unwrap_or(""), limit)
            .await?;
        let scan = rows.last().map(|e| e.id.clone());
        Ok((rows, scan))
    }

    /// （spec §A4-2；扩 lt:e:；扩 lt:promote:/lt:generalize:；
    /// 毒指针隔离）source_view 进程内解析：`get_memory` → 逐指针分径
    /// ——`lt:t:` 走 [`resolve_pointer`]（两代指针分径在 core 单点）；
    /// 记忆指针族（`lt:e:`/`lt:promote:`/`lt:generalize:`——三前缀
    /// ）走静默读按 id 取关联记忆行（不触该行 recency；语义原样延展：
    /// archived 亦可——溯源语义；不递归——概要；scope
    /// 无关——记忆行无 owner 分区，与 lt:t: 的 owner 门不同构）；无行 →
    /// missing + note。
    ///
    /// **lt:t: 行级门自查**（T2 修复的同款门，direct 面无 HTTP 层守卫必须
    /// 自带）：Exact/Changed 的在场行 owner 必须 == 记忆 scope 反解
    /// owner——resolve_pointer 的旧格式/残形回落按行 id 回表不做 owner
    /// 过滤（T1 audit 级合同），不过 → missing 且与解析无行**同文案**
    /// （不区分在场性、不泄漏内容——T2 的 404 统一口径在 direct 面的
    /// 同构）。team 等非个人 scope 无 owner（递延）→ missing +
    /// 说明文案，不出回表查询。非 `lt:t:`/记忆指针族（`lt:e:`/
    /// `lt:promote:`/`lt:generalize:`）source 不进聚合。
    ///
    /// **M41毒指针隔离**：两分径的底账读失败（resolve_pointer
    /// / get_memory_quiet 透传的 store Err——进程内回溯的「基础设施失败」）折
    /// kind=error entry 按指针隔离，不炸整聚合。direct 面无 Infra/Fatal
    /// 二分面：无 HTTP 越权信号（行级门在上折 missing），`Err` 恒基础设施
    /// 类（resolve_pointer 契约：Err 仅当底账读失败）。
    async fn source(&self, id: &str) -> Result<Option<SourceViewResponse>> {
        let Some(m) = self.lt.get(id).await? else {
            return Ok(None);
        };
        let owner = owner_of_scope(&m.scope);
        let mut sources = Vec::with_capacity(m.sources.len());
        for ptr in m.sources.iter() {
            let entry = if ptr.starts_with("lt:t:") {
                match owner {
                    Some(owner) => match resolve_pointer(&*self.lt.store, ptr, owner).await {
                        Ok(PointerResolution::Exact(row)) if row.owner == owner => {
                            // tombstone 行 → purged 占位
                            //（指针链有效、原文已清——与 missing 分层）
                            if let Some(p) = &row.purged_at {
                                SourceEntry::purged(ptr, p)
                            } else {
                                SourceEntry::exact(ptr, &row.content, false)
                            }
                        }
                        Ok(PointerResolution::Changed {
                            current,
                            pointer_hash,
                        }) if current.owner == owner => {
                            // Changed 分支同样可能命中 tombstone 当前行
                            if let Some(p) = &current.purged_at {
                                SourceEntry::purged(ptr, p)
                            } else {
                                SourceEntry::changed(ptr, &current.content, false, pointer_hash)
                            }
                        }
                        // 行级门拦截（他人 owner 行）：与解析无行同 note——
                        // 不区分不泄漏（越权 ≠ 不存在）
                        Ok(PointerResolution::Exact(_) | PointerResolution::Changed { .. }) => {
                            SourceEntry::missing(ptr, NOTE_MISSING)
                        }
                        Ok(PointerResolution::Missing) => SourceEntry::missing(ptr, NOTE_MISSING),
                        // 底账读失败 = 进程内回溯的基础设施失败 →
                        // error entry 按指针隔离（Err 恒基础设施类——
                        // resolve_pointer 契约，无越权信号面）；{e:#}
                        // 全链透传（T1 评审 Med——rusqlite 根因进 entry）
                        Err(e) => SourceEntry::trace_error(ptr, &format!("{e:#}")),
                    },
                    None => SourceEntry::missing(ptr, non_personal_note(&m.scope)),
                }
            } else if let Some(tid) = memory_pointer_id(ptr) {
                // lt:e: 簇指针——空 id 残形被 filter 拦下、走下方
                // continue 跳过不进聚合（dream reconcile 同款跳过口径，
                // 非条目也非查询）。静默读同样不管 status（archived 放行），
                // 无需额外改动。
                // 族扩 lt:promote:/lt:generalize:（L1 晋升件
                // →个人库原件 / L2 泛化件→项目库原件）——按 id 回表同径
                // 同语义，三前缀共用本分径链（剥离收口 lib
                // memory_pointer_id 单点）。
                match self.lt.store.get_memory_quiet(tid).await {
                    Ok(Some(row)) => SourceEntry::memory(ptr, &to_dto(&row)),
                    Ok(None) => SourceEntry::memory_missing(ptr, NOTE_MEMORY_MISSING),
                    // 底账读失败 → error entry 按指针隔离（同上，
                    // {e:#} 全链透传）
                    Err(e) => SourceEntry::trace_error(ptr, &format!("{e:#}")),
                }
            } else {
                continue;
            };
            sources.push(entry);
        }
        Ok(Some(SourceViewResponse {
            memory: MemoryBrief {
                id: m.id.clone(),
                title: m.title.clone(),
                type_: m.type_.as_str().to_string(),
                scope: m.scope.clone(),
            },
            sources,
        }))
    }
}

#[cfg(test)]
mod ctor_tests {
    use super::*;

    /// M42：缺省便利钉死两键值——serve 未配 `[dream] default_user` 的部署
    /// 恒等形态（值漂移会令测试缺省点与生产缺省接线分叉）。
    #[test]
    fn with_defaults_pins_default_scope_and_owner() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let b = DirectBackend::with_defaults(lt);
        assert_eq!(b.default_scope, "personal:default");
        assert_eq!(b.owner, "default");
    }
}

#[cfg(test)]
mod hit_dtos_tests {
    use super::DirectBackend;
    use lingtai_memory::Lingtai;
    use lingtai_store::backend::SearchHit;
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};
    use std::sync::Arc;

    fn seed(body: &str) -> NewMemory {
        NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:hjx".into(),
            title: None,
            body: body.into(),
            confidence: 0.6,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        }
    }

    /// 回填是静默读：不经引擎、直接喂命中——取行后两行的 `last_accessed_at`
    /// 仍为空（访问时刻只由引擎的命中回写写）；不在场的行跳过、顺序同命中序。
    #[tokio::test]
    async fn hit_dtos_backfill_is_a_quiet_read() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
        let ra = lt.add(seed("连接经常耗尽的问题排查汇总")).await.unwrap();
        let rb = lt.add(seed("另一条只用来验顺序的记忆正文")).await.unwrap();
        let backend = DirectBackend::with_defaults(Arc::clone(&lt));
        for id in [&ra.id, &rb.id] {
            let row = lt.store.get_memory_quiet(id).await.unwrap().unwrap();
            assert_eq!(
                row.last_accessed_at, None,
                "夹具自证：回填之前访问时刻为空：{id}"
            );
        }
        let hit = |id: &str| SearchHit {
            id: id.to_string(),
            score: 0.0,
            snippet: String::new(),
            explain: None,
            sources: vec![],
        };
        let hits = vec![
            hit("01missing0000000000000000000"),
            hit(&ra.id),
            hit(&rb.id),
        ];

        let out = backend.hit_dtos(&hits).await.unwrap();
        assert_eq!(
            out.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            vec![ra.id.as_str(), rb.id.as_str()],
            "不在场的行跳过，顺序同命中序"
        );
        // 全部不在场 → 空集（索引里还挂着、底账已抹掉的命中不炸请求）
        assert!(
            backend
                .hit_dtos(&[hit("01missing0000000000000000000")])
                .await
                .unwrap()
                .is_empty(),
            "全部不在场 → 空集"
        );
        for id in [&ra.id, &rb.id] {
            let fresh = lt.store.get_memory_quiet(id).await.unwrap().unwrap();
            assert_eq!(fresh.last_accessed_at, None, "回填不写访问时刻：{id}");
        }
    }

    /// 检索回填经 `hit_dtos`：`search_as` 恰经 `self.hit_dtos(&hits)` 回填一次（逐调用位守卫，与
    /// REST 面 `api/search.rs` 的同款断言对称），且生产段里三种响读拼写（`.get(` / `::get(` / `get_memory(`）
    /// 恰是已知的三处 `self.lt.get(`，另一个写者 `touch_accessed(` 零出现（只属于引擎的命中回写）。
    #[test]
    fn search_as_backfill_goes_through_hit_dtos() {
        let src = include_str!("direct.rs");
        assert_eq!(
            src.matches("\n#[cfg(test)]\n").count(),
            2,
            "两个测试模块都在文件尾——生产段中间插 cfg(test) 项会让它之后的生产代码脱检"
        );
        let handler_src = src.split("\n#[cfg(test)]\n").next().unwrap();
        // 按生产段计数、不截取函数体：响读挪进辅助函数、落在原始字符串之后都躲得过截取，躲不过
        // 计数。新增一处响读要先过目（哪一类访问、为什么算一次访问）再改这里的数；注释里也别写
        // 这些拼写，与读记忆无关的同名取值（如映射的同步 get）会误红——出现时改写成不落在计数上的调用。
        for (pat, want) in [
            (".get(", 3),
            ("::get(", 0),
            ("get_memory(", 0),
            ("touch_accessed(", 0),
        ] {
            assert_eq!(
                handler_src.matches(pat).count(),
                want,
                "生产段的 {pat} 出现次数变了（应为 {want}）——检索路径上命中行的访问时刻只由引擎的命中回写写，回填只经 hit_dtos（静默读）"
            );
        }
        assert_eq!(
            handler_src.matches("self.hit_dtos(&hits)").count(),
            1,
            "search_as 恰经 hit_dtos 回填一次"
        );
    }
}
