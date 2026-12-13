//! on-write 横向对账（spec 薄弱点②）：encode 每条新记忆入库后的
//! 矛盾发现触发式治理——补「新旧记忆矛盾」的治理空缺（现有覆盖面：
//! audit=纵向 vs 来源 transcript、merge=语义等价、upgrade=升格归并；
//! 横向矛盾面零覆盖，矛盾发现此前靠 audit 采样运气）。
//!
//! 形状复用三分支仲裁语义（[`fn@crate::audit_pass`] 的同族先例），对照
//! 对象不同：audit 纵向（记忆 vs 其来源原文），本模块横向（新记忆 vs
//! 同 scope 既有记忆）。单条流程（[`cross_check`]）：
//!
//! 1. **近邻检索**（T1 fix1：纯向量 knn——原 hybrid_search 路把新条
//!    body 原文当查询串，查询引擎 DSL 对 `personal:` 前缀 / `[` 范围
//!    语法等特殊字符敏感而炸，347 段全量自举 209 次
//!    `neighbor retrieval failed` 的根因；且矛盾对词面常不重叠
//!    （「改用 MySQL」vs「统一用 PostgreSQL」），BM25 贡献本为零、
//!    e2e 实证全靠向量路命中）：查询向量 = 新条 [`Lingtai::embed_text`]
//!    （title+空行+body——与库内存量向量同域）经 [`Lingtai::embed_query`]
//!    现场重嵌入，`store.knn` filter = 同 scope 精确 + 仅 Active
//!    （re-review Med：Pending 不参与对账——其向量会占满召回槽把真
//!    相关 Active 挤出 rank 窗，覆盖面回退；与回表防御口径对齐）
//!    召回 `N+1` 条后**剔除新条自身**
//!    （encode 的后台嵌入与对账并发，自身向量可能已落库——余弦恒 1.0
//!    必居榜首），余下截断到 [`CROSS_CHECK_NEIGHBORS`]；命中行回表取
//!    全文（knn 只给 id/余弦分）；无 embedder 部署（无 `[llm.embedding]`）
//!    → 无查询向量源，[`Outcome::Gated`] 返回（与 link 级「无 embedder
//!    整级 skip」同语义，单次 warn 可 grep）；嵌入调用失败 →
//!    [`Outcome::RetrievalError`]（检索前提失败，归既有分类）；
//! 2. **智能门**：top-1 余弦低于 [`SCORE_GATE`]（含无近邻）
//!    → 零 LLM 调用直接返回 [`Outcome::Gated`]（成本门 + 精度门，稳态
//!    安静不计数）；
//! 3. **LLM 对账**（[`CROSS_CHECK_SYSTEM_PROMPT`]）：新记忆 vs 近邻逐对，
//!    输出 JSON verdict + 一句依据 + 矛盾对象序号（[`parse_verdict`]，
//!    沿 audit 的裁决解析容错——围栏/闲聊包裹均可提取）；
//! 4. **动作**（安全语义——**不拒新**，capture 事实不被 LLM
//!    单方面否决）：
//!    - **supersede**（新代旧）：旧条 `set_status(Archived, "dream",
//!      "audit_write: superseded by <新条id>")`（软删可回滚）+
//!      `memories.approved` 事件（§B1 自动批准通道：actor=dream、
//!      pipeline=audit_on_write、reason 带 successor id；memory_id=旧条
//!      ——被治理对象，详情页版本历史即回滚导航）；新条不动；
//!      M105 强化判定面 = prompt 同槽教义 + 代码级时间倒挂硬守卫
//!      （[`supersede_time_blocked`]，StaleBench 两保守判据落地——
//!      语义见 docs/architecture.md 对账段）；
//!    - **new_suspect**（新疑）：新条照常在场但置 conflict 进 `/review`
//!      （安全阀保持人工可见；落款指向矛盾旧条——/review 的矛盾原因行）；
//!    - **consistent / coexist / unverifiable**：不动作（unverifiable 是
//!      横向对账的诚实不裁，conflict 状态保留给 new_suspect 与 audit 的
//!      unverifiable 兜底——与 audit 的 unverifiable→conflict 分工不同：
//!      纵向对账查无原文属证据链断裂，横向两造俱在只是裁不动，不动更安全）。
//!
//! 失败语义（与 audit 整轮 `Err` 的**有意差异**）：钩子挂在
//! encode 主路内（每条 add 成功后），整轮 `Err` 会丢 encode 产出——
//! 横向对账是增益件非正确性前置，故任何失败（LLM 4xx/5xx/**连接不可达**、
//! 解析失败、动作落库失败、检索失败）一律计数跳过
//! （`EncodeReport::on_write_errors`），encode 主路照常推进水位。audit
//! 的「不可达 → 整轮 Err」在本模块退化为单条 skip：不可达若发生在轮首，
//! encode 自身的 LLM 调用会先失败并保持水位（既有语义不受扰）。
//!
//! `audit_on_write = false`（DreamCfg 键，缺省 true——有意行为
//! 变更）时钩子在 encode 侧整体短路，encode 路径逐字节零漂移。
//!
//! 脱敏面：输入侧（新条与近邻的 title/body）+ 产出侧
//! （reason 只进调试日志）同过滤，命中经 `redacted` 出参计入 encode
//! 报告（与编码级同一报告面）。
//!
//! new_suspect 分支在置 Conflict 之外**追加**
//! 落 conflicts 矛盾裁决表行（kind=on_write_suspect、左旧右新、初态
//! open、evidence = reason 的 redact 通道产物）+ `conflicts.opened` 事件
//! （payload conflict_id/left/right/kind additive）——既有置 Conflict 行为
//! 不变；行/事件失败 warn 跳过（Outcome 不改分类，沿事件容错惯例）。
//! LLM 指不出矛盾对象（old None）时退单侧形态 left=新条、right=NULL
//! （right NULL = 裁决对象即 left，与 audit unverifiable 单侧同构）。

use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_store::backend::KnnFilter;
use lingtai_store::tpointer_store::resolve_pointer;
use lingtai_types::model::{ConflictKind, Memory, MemoryStatus, NewConflict, NewEvent};
use lingtai_types::pointer::{PointerResolution, owner_of_scope, rfc3339_date_face};

use lingtai_memory::events::{EVENT_CONFLICT_OPENED, EVENT_MEMORIES_APPROVED};

use crate::common::strip_code_fence;

/// 横向对账 system prompt（沿 [`crate::audit_pass::AUDIT_SYSTEM_PROMPT`] 的
/// 形状改造：对象 = 新记忆 vs 同库近邻逐对，输出 JSON verdict + 理由 +
/// 矛盾对象序号）。
pub const CROSS_CHECK_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆对账员。一条新记忆刚入库，给你这条新记忆和从同库检出的若干条既有记忆，判断新旧之间是否存在事实矛盾（同一主题上陈述相反或互斥，而非等价重复或视角差异）。
verdict 取值：consistent（既有记忆与新记忆不冲突）/ coexist（相关但皆真：视角或时间尺度不同，不构成矛盾）/ supersede（同槽取代：同一主体同一属性的新值替换旧值，新记忆正确而既有记忆陈述的是被替换的过时值）/ new_suspect（新记忆可疑：与更可信的既有记忆矛盾）/ unverifiable（依据不足无法判定）。
supersede 有两条硬约束：(a) 同主体同槽位——只适用于同一实体的同一属性上旧值被新值替换（如「X 的雇主从 A 换成 B」）；同一主体但不同属性（如雇主 vs 职位）不构成取代，相关则 coexist。(b) 时间先后——每条记忆附 event_date（事实发生时间的日期面，可能为 null）：旧条 event_date 晚于新条时不得判 supersede；任一侧为 null 时不得以时间作判据，须凭文本中明确的被替换证据。
supersede 时必须附 old 字段：被取代的既有记忆的序号（neighbors 数组的 1 起序号）；new_suspect 时可附 old 字段指明矛盾对象。
输出：仅一个 JSON 对象 {\"verdict\": \"...\", \"reason\": \"一句话依据\", \"old\": 序号（supersede 必附，new_suspect 可附，其余省略）}，无其他文字。";

/// 近邻检索条数 N（plan Task 1：N=5 常量起步——对账 prompt 的 neighbors
/// 数组上限；检索 limit = N+1，新条自身剔除后仍可满 N）。
pub const CROSS_CHECK_NEIGHBORS: usize = 5;

/// 智能门阈值（T1 fix1 换域）：top-1 近邻余弦低于此值（含无
/// 近邻）→ 零 LLM 调用。
///
/// 分数域论证（缺省值报告论证的常量锚）：knn 检索路（T1 fix1 起）的
/// top-1 分是**余弦相似度**（[-1,1] 域）——与 link 级 `sim_floor`
/// （「语义相关成边」门槛，serve 缺省 0.35）**同值同域**：
/// 对账门语义 =「语义相关才值得 LLM 看矛盾」，与成边门槛同一判据。
/// 门松方向安全：门放行多花的是一次 LLM 调用，是否矛盾由 LLM 终裁
/// 兜底（误放行不产动作）；门紧方向的代价才是漏检（矛盾对零覆盖）
/// ——故不另立值，直接复用已校准的松侧门槛。余弦域内语义相关对
/// （近平行向量）≳ 0.9、无关对（近正交）≈ 0，0.35 居中偏松即所求。
/// 后续按真实流量标定微调。
const SCORE_GATE: f32 = 0.35;

/// 单次对账裁决的 max_tokens（一个 verdict 对象 + 一句依据，与 audit
/// 同额）。
const CROSS_CHECK_MAX_TOKENS: u32 = 1024;

/// 状态翻转落款（[`Lingtai::set_status`] 含索引同步）的 reason 前缀
/// （人工排查可 grep；LLM 依据不进版本链——落款即判重锚惯例）。
const REASON_PREFIX: &str = "audit_write: ";

/// 对账裁决（plan Task 1 接口形状；动作语义见模块文档）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// 既有记忆与新记忆不冲突——不动。
    Consistent,
    /// 相关但皆真（视角/时间尺度不同）——双 active 不动。
    Coexist,
    /// 新代旧：旧条陈述过时或有误——archived + `memories.approved`
    /// 事件（pipeline=audit_on_write）。
    SupersedeOld { old_id: String },
    /// 新疑：新条可疑——conflict 进 /review（plan 形状为裸 NewSuspect，
    /// 此处 additive 携带矛盾旧条 id 供 /review 落款导航，LLM 指不出
    /// 则 None）。
    NewSuspect { old_id: Option<String> },
    /// 依据不足无法判定——不动作（诚实不裁）。
    Unverifiable,
}

/// 单条对账的结局（encode 侧据此计数；无 `Err` 变体——钩子失败一律
/// 计数跳过，见模块文档的失败语义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// 裁决落定且动作已执行（consistent/coexist/unverifiable 亦属
    /// 「对账过」——计 `on_write_checked`）。
    Decided(Verdict),
    /// 无近邻、top-1 余弦低于智能门、或无 embedder 部署（无查询向量源
    /// ——T1 fix1）——零 LLM 调用（稳态安静，不计数）。
    Gated,
    /// LLM 调用失败（HTTP 4xx/5xx/连接不可达）——计数跳过。
    LlmError,
    /// 裁决输出不可解析（坏 JSON / 未知 verdict / old 序号越界或缺席）
    /// ——计数跳过。
    ParseFail,
    /// 动作落库失败（archived/conflict 置位）——计数跳过（双方保持
    /// 原状态，warn 留 grep 痕）。
    ActionError,
    /// 近邻检索/回表失败（底账或索引读失败）——计数跳过。
    RetrievalError,
}

/// 无 embedder 的单次 warn（进程生命周期只提示一次，与 link 级
/// `warn_no_embedder_once` 同风格——稳态不刷屏，可 grep）。
fn warn_no_embedder_once() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            "dream audit_write 空转：未配置 llm.embedding（无对账近邻检索源，\
             逐条 Gated；单次提示，配置后下一轮自动生效）"
        );
    }
}

/// 回放判定的结局（eval adjudicate-replay 消费面）：与 [`Outcome`]
/// 的差异 = 无动作层变体（回放只判不落库）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairJudge {
    /// 裁决落定（old 序号已解析到近邻 id——单近邻形态即 old 入参）。
    Decided(Verdict),
    /// LLM 调用失败（网络/端点）——调用方按基础设施故障排除分母。
    LlmError,
    /// 输出不可解析——调用方计 miss（输出形态劣化是行为回归信号）。
    ParseFail,
}

/// 单对回放判定（spec 2026-12-08-adjudication-replay R-2）：与生产
/// [`cross_check`] 同 system prompt / user 组装 / 解析路径，零落库零
/// 事件；时间倒挂与来源不对称守卫属动作层策略，不适用（回放测判定层）。
pub async fn judge_pair(
    lt: &Lingtai,
    chat: &ChatClient,
    new: &Memory,
    old: &Memory,
    redact: bool,
) -> PairJudge {
    let new_event_date = event_date_of(lt, new).await;
    let old_event_date = event_date_of(lt, old).await;
    let mut rn = 0usize;
    let user = serde_json::json!({
        "new_memory": {
            "title": redact_opt(&new.title, redact, &mut rn),
            "body": redact_str(&new.body, redact, &mut rn),
            "type": new.type_.as_str(),
            "event_date": &new_event_date,
        },
        "neighbors": [{
            "index": 1,
            "title": redact_opt(&old.title, redact, &mut rn),
            "body": redact_str(&old.body, redact, &mut rn),
            "type": old.type_.as_str(),
            "created_at": old.created_at,
            "event_date": &old_event_date,
        }],
    });
    let raw = match crate::common::complete_metered(
        chat,
        "cross_check",
        CROSS_CHECK_SYSTEM_PROMPT,
        &user.to_string(),
        CROSS_CHECK_MAX_TOKENS,
    )
    .await
    {
        Ok(raw) => raw,
        Err(_) => return PairJudge::LlmError,
    };
    match parse_verdict(&raw, std::slice::from_ref(old)) {
        Ok(p) => PairJudge::Decided(p.verdict),
        Err(_) => PairJudge::ParseFail,
    }
}

/// 单条新记忆的横向对账（encode 钩子入口；直接可用作测试/工具面）。
/// `redact`：true = 送 LLM 的新旧 title/body 与产出 reason 先
/// 脱敏，命中数经 `redacted` 出参累计（调用方并入 encode 报告）；false
/// = 直通。永不返回 `Err`——失败分类见 [`Outcome`]（encode 主路优先）。
/// `owner`：新记忆归属 owner（conflicts 裁决行的队列门键）——
/// encode/promote 调用方从上下文传入（encode = 该 transcript 的 owner；
/// promote L1 = 源记忆 owner、L2 泛化相 team scope 无个人归属传
/// DEFAULT_OWNER——跨上下文反解不可靠，显式传入是唯一准确源）。
pub async fn cross_check(
    lt: &Lingtai,
    chat: &ChatClient,
    new: &Memory,
    owner: &str,
    redact: bool,
    new_is_dream: bool,
    redacted: &mut usize,
) -> Outcome {
    // 1. 近邻检索（T1 fix1：纯向量 knn）：查询向量 = 新条嵌入文本
    //    （与库内存量向量同域）现场重嵌入；knn 过滤同 scope 精确 +
    //    active（re-review Med：仅 Active 参与对账——filter 收 Pending
    //    会让 Pending 向量占满召回槽把真相关 Active 挤出 rank 窗，
    //    覆盖面回退；回表防御口径同此对齐）
    let qvec = match lt.embed_query(&Lingtai::embed_text(new)).await {
        Ok(Some(v)) => v,
        Ok(None) => {
            // 无 embedder 部署 = 无查询向量源：Gated（与 link 级「无
            // embedder 整级 skip」同语义；单次 warn 可 grep）
            warn_no_embedder_once();
            return Outcome::Gated;
        }
        Err(e) => {
            // 嵌入失败 = 检索前提失败（归既有分类）
            tracing::warn!(memory_id = %new.id, error = format!("{e:#}"),
                "dream audit_write: query embedding failed; skip cross-check");
            return Outcome::RetrievalError;
        }
    };
    let knn_filter = KnnFilter {
        type_: None,
        scope: Some(vec![new.scope.clone()]),
        statuses: vec![MemoryStatus::Active],
    };
    let hits = match lt
        .store
        .knn(&qvec, CROSS_CHECK_NEIGHBORS + 1, &knn_filter)
        .await
    {
        Ok(h) => h,
        Err(e) => {
            tracing::warn!(memory_id = %new.id, error = %e,
                "dream audit_write: neighbor retrieval failed; skip cross-check");
            return Outcome::RetrievalError;
        }
    };
    // 剔除新条自身（encode 的后台嵌入与对账并发，自身向量可能已落库
    // ——余弦恒 1.0 必居榜首），截断到 N
    let mut hits: Vec<_> = hits.into_iter().filter(|(id, _)| id != &new.id).collect();
    hits.truncate(CROSS_CHECK_NEIGHBORS);
    // 2. 智能门（含无近邻）：top-1 余弦不足 → 零 LLM 调用
    if hits.first().is_none_or(|(_, score)| *score < SCORE_GATE) {
        tracing::debug!(memory_id = %new.id, "dream audit_write: below similarity gate; skip");
        return Outcome::Gated;
    }
    // 命中行回表取全文（knn 只给 id/余弦分；行缺/状态漂移防御性丢弃）
    let mut neighbors: Vec<Memory> = Vec::with_capacity(hits.len());
    for (id, _) in &hits {
        match lt.store.get_memory(id).await {
            Ok(Some(m)) if m.status == MemoryStatus::Active => neighbors.push(m),
            Ok(_) => {
                tracing::debug!(memory_id = %id,
                    "dream audit_write: neighbor vanished before fetch; drop");
            }
            Err(e) => {
                tracing::warn!(memory_id = %new.id, neighbor_id = %id, error = %e,
                    "dream audit_write: neighbor fetch failed; skip cross-check");
                return Outcome::RetrievalError;
            }
        }
    }
    if neighbors.is_empty() {
        return Outcome::Gated;
    }

    // 事件时间日期面（M105）：新旧条与近邻逐条回溯 sources 首个 lt:t:
    // 指针——供 prompt 判据（event_date）与 supersede 硬时间守卫双面
    // 使用；None = 未知（守卫放行）
    let new_event_date = event_date_of(lt, new).await;
    let mut neighbor_dates = Vec::with_capacity(neighbors.len());
    for m in &neighbors {
        neighbor_dates.push(event_date_of(lt, m).await);
    }

    // 输入侧脱敏：新条与近邻的 title/body 送 LLM 前过滤
    let mut rn = 0usize;
    let new_title = redact_opt(&new.title, redact, &mut rn);
    let new_body = redact_str(&new.body, redact, &mut rn);
    let neighbor_payload: Vec<serde_json::Value> = neighbors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            serde_json::json!({
                "index": i + 1,
                "title": redact_opt(&m.title, redact, &mut rn),
                "body": redact_str(&m.body, redact, &mut rn),
                "type": m.type_.as_str(),
                "created_at": m.created_at,
                "event_date": &neighbor_dates[i],
            })
        })
        .collect();
    *redacted += rn;
    let user = serde_json::json!({
        "new_memory": {
            "title": new_title,
            "body": new_body,
            "type": new.type_.as_str(),
            "event_date": &new_event_date,
        },
        "neighbors": neighbor_payload,
    });
    let raw = match crate::common::complete_metered(
        chat,
        "cross_check",
        CROSS_CHECK_SYSTEM_PROMPT,
        &user.to_string(),
        CROSS_CHECK_MAX_TOKENS,
    )
    .await
    {
        Ok(raw) => raw,
        Err(e) => {
            // 含连接不可达：单条 skip 不 Err（encode 主路优先——与 audit
            // 整轮 Err 的差异锚，见模块文档）
            tracing::warn!(memory_id = %new.id, error = %e,
                "dream audit_write: chat call failed; skip cross-check (encode continues)");
            return Outcome::LlmError;
        }
    };
    let parsed = match parse_verdict(&raw, &neighbors) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(memory_id = %new.id, error = %e,
                "dream audit_write: LLM verdict not parseable; skip cross-check");
            return Outcome::ParseFail;
        }
    };
    // 产出侧脱敏（沿袭 B 批②）：reason 只进调试日志，同样过滤
    let (llm_reason, r2) = if redact {
        redact_text(&parsed.reason)
    } else {
        (parsed.reason.clone(), 0)
    };
    *redacted += r2;

    match &parsed.verdict {
        Verdict::SupersedeOld { old_id } => {
            // 时间倒挂硬守卫（M105）：旧条事件日期晚于新条 → 取代不成立
            // （取代要求旧事实早于新事实）——降级 NewSuspect 人审，旧条
            // 不动。单方向硬拦：只拦双在场且可证明倒挂，缺失/正序/同时
            // 放行（沿既有判定——precision 上抬不付 recall 断崖）
            let old_date = neighbors
                .iter()
                .position(|m| m.id == *old_id)
                .and_then(|i| neighbor_dates.get(i))
                .and_then(|d| d.as_deref());
            if supersede_time_blocked(old_date, new_event_date.as_deref()) {
                let evidence = format!(
                    "{llm_reason} [downgraded: old event date {} is not earlier \
                     than new event date {}; supersession requires the old fact \
                     to precede the new one]",
                    old_date.unwrap_or("unknown"),
                    new_event_date.as_deref().unwrap_or("unknown")
                );
                return act_new_suspect(lt, new, owner, &evidence, Some(old_id.clone())).await;
            }
            // 来源不对称门（批 15 B1）：dream 新条不得直接淘汰人写/人审
            // 旧条——降级为 NewSuspect 动作（新条 conflict 进人审，旧条
            // 不动）。旧条 dream 判据 = sources 指针前缀（伪造 `lt:` 前缀
            // 只会让伪造者自己的旧条失去保护，无提权面）；读旧条失败
            // fail-safe 降人审（权限/对账面不因存储读失败走归档）。
            let asymmetric = if new_is_dream {
                match lt.store.get_memory_quiet(old_id).await {
                    Ok(Some(o)) => !is_dream_sourced(&o.sources),
                    Ok(None) => false, // 旧条已不在——旧径走 set_status 自然 NotFound
                    Err(_) => true,    // 读失败 fail-safe：人审
                }
            } else {
                false
            };
            if asymmetric {
                let evidence = format!(
                    "{llm_reason} [downgraded: supersede of human-curated old \
                     by dream new requires human review]"
                );
                return act_new_suspect(lt, new, owner, &evidence, Some(old_id.clone())).await;
            }
            // 新代旧：旧条版本链快照后归档（软删可回滚），落款指向新条
            let reason = format!("{REASON_PREFIX}superseded by {}", new.id);
            if let Err(e) = lt
                .set_status(old_id, MemoryStatus::Archived, "dream", &reason)
                .await
            {
                tracing::warn!(memory_id = %new.id, old_id = %old_id, error = %e,
                    "dream audit_write: archive of superseded old failed; skip \
                     (both stay active)");
                return Outcome::ActionError;
            }
            // §B1 自动批准审计事件：memory_id=旧条（被治理对象——
            // 详情页版本历史即回滚导航），reason 带 successor id。事件
            // 失败不阻断（沿 dream 容错惯例）
            if let Err(e) = lt
                .append_event(NewEvent {
                    kind: EVENT_MEMORIES_APPROVED.to_string(),
                    actor: "dream".to_string(),
                    payload: serde_json::json!({
                        "memory_id": old_id,
                        "pipeline": "audit_on_write",
                        "reason": format!("auto: superseded by {}", new.id),
                    }),
                })
                .await
            {
                tracing::warn!(memory_id = %old_id, error = %e,
                    "dream audit_write: append memories.approved failed; \
                     cross-check continues");
            }
            tracing::debug!(memory_id = %new.id, old_id = %old_id, llm_reason = %llm_reason,
                "dream audit_write: supersede; old archived");
        }
        Verdict::NewSuspect { old_id } => {
            // 新疑：新条 conflict 进 /review（不拒新——条目在场，人工
            // 裁决安全阀），落款指向矛盾旧条
            return act_new_suspect(lt, new, owner, &llm_reason, old_id.clone()).await;
        }
        Verdict::Consistent | Verdict::Coexist | Verdict::Unverifiable => {
            tracing::debug!(memory_id = %new.id, verdict = ?parsed.verdict,
                llm_reason = %llm_reason,
                "dream audit_write: no action verdict");
        }
    }
    Outcome::Decided(parsed.verdict)
}

/// dream 产物指针前缀族（旧条侧判据）：encode（lt:t:）/upgrade
/// 蒸馏（lt:e:）/profile/promote/generalize。伪造前缀只会让伪造者
/// 自己的旧条失去不对称保护（被对称处理），无提权面。
fn is_dream_sourced(sources: &[String]) -> bool {
    const PREFIXES: [&str; 5] = [
        "lt:t:",
        "lt:e:",
        "lt:profile:",
        "lt:promote:",
        "lt:generalize:",
    ];
    sources
        .iter()
        .any(|s| PREFIXES.iter().any(|p| s.starts_with(p)))
}

/// supersede 的硬时间守卫（M105，StaleBench earlier-year 过滤的产品化
/// 等价）：仅当新旧事件日期**双在场**且旧晚于新（YYYY-MM-DD 字典序 =
/// 时间序，形状门保证同形）→ true 拦截。单方向硬拦——缺失/正序/同时
/// 放行（只拦可证明倒挂：precision 上抬不付 recall 断崖）。
fn supersede_time_blocked(old_date: Option<&str>, new_date: Option<&str>) -> bool {
    matches!((old_date, new_date), (Some(o), Some(n)) if o > n)
}

/// 记忆的事件时间日期面（M105）：sources 首个 `lt:t:` 指针经
/// [`resolve_pointer`] 回溯 transcript 行 `at` 的日期面。降级口径沿
/// search rerank 日期源：无指针 / scope 反解不出 owner / Missing（含
/// 残形指针）/ 回读失败 → `None` 不回落行时间（语义诚实；回读失败
/// warn 留 grep，不阻断对账）。
async fn event_date_of(lt: &Lingtai, m: &Memory) -> Option<String> {
    let pointer = m.sources.iter().find(|s| s.starts_with("lt:t:"))?;
    let owner = owner_of_scope(&m.scope)?;
    match resolve_pointer(&*lt.store, pointer, owner).await {
        Ok(PointerResolution::Exact(row)) | Ok(PointerResolution::Changed { current: row, .. }) => {
            rfc3339_date_face(&row.at).map(str::to_string)
        }
        Ok(PointerResolution::Missing) => None,
        Err(e) => {
            tracing::warn!(memory_id = %m.id, error = %e,
                "dream audit_write: event date resolve failed; treat as unknown");
            None
        }
    }
}

/// NewSuspect 动作单点（NewSuspect 裁决与 supersede 不对称降级共用）：
/// 新条置 conflict 进 /review + conflicts 行 + conflicts.opened 事件
/// ——矛盾对左旧右新；old None 退单侧 left=新条。行/事件失败 warn 跳过
/// （队列缺席可 grep 收尸，不折损安全阀）。
async fn act_new_suspect(
    lt: &Lingtai,
    new: &Memory,
    owner: &str,
    evidence: &str,
    old_id: Option<String>,
) -> Outcome {
    let reason = match old_id.as_deref() {
        Some(o) => format!("{REASON_PREFIX}suspect contradiction vs {o}"),
        None => format!("{REASON_PREFIX}suspected contradiction, needs human review"),
    };
    if let Err(e) = lt
        .set_status(&new.id, MemoryStatus::Conflict, "dream", &reason)
        .await
    {
        tracing::warn!(memory_id = %new.id, error = %e,
            "dream audit_write: conflict flag of suspect new failed; skip");
        return Outcome::ActionError;
    }
    let (left_id, right_id) = match old_id.as_deref() {
        Some(o) => (o.to_string(), Some(new.id.clone())),
        None => (new.id.clone(), None),
    };
    match lt
        .store
        .insert_conflict(&NewConflict {
            owner: owner.to_string(),
            kind: ConflictKind::OnWriteSuspect,
            left_id,
            right_id,
            evidence: Some(evidence.to_string()),
        })
        .await
    {
        Ok(row) => {
            if let Err(e) = lt
                .append_event(NewEvent {
                    kind: EVENT_CONFLICT_OPENED.to_string(),
                    actor: "dream".to_string(),
                    payload: serde_json::json!({
                        "conflict_id": row.id,
                        "left": row.left_id,
                        "right": row.right_id,
                        "kind": row.kind.as_str(),
                    }),
                })
                .await
            {
                tracing::warn!(memory_id = %new.id, conflict_id = %row.id,
                    error = %e,
                    "dream audit_write: append conflicts.opened failed; \
                     cross-check continues");
            }
        }
        Err(e) => {
            tracing::warn!(memory_id = %new.id, error = %e,
                "dream audit_write: insert conflict row failed; \
                 cross-check continues");
        }
    }
    tracing::debug!(memory_id = %new.id, evidence = %evidence,
        "dream audit_write: new suspect; flagged conflict for human review");
    Outcome::Decided(Verdict::NewSuspect { old_id })
}

/// LLM 裁决输出的形状（reason/old 缺省容忍：reason 空串、old None——
/// supersede 缺 old 由 [`parse_verdict`] 判失败）。
#[derive(serde::Deserialize)]
struct RawVerdict {
    verdict: String,
    #[serde(default)]
    reason: String,
    /// 矛盾对象序号（1 起）：数字或字符串形态都收（LLM 常回 `"2"` 形），
    /// 显式 null 容忍为缺省。
    #[serde(default)]
    old: Option<serde_json::Value>,
}

/// 解析后的裁决（verdict 已解析到近邻 id；reason 仅进日志）。
#[derive(Debug)]
struct ParsedVerdict {
    verdict: Verdict,
    reason: String,
}

/// 解析裁决 JSON：先提取 JSON 载荷切片（复用 [`strip_code_fence`]——
/// 容忍围栏与前后闲聊），再校验 verdict 取值与 old 序号（1 起、须落在
/// 近邻面内——supersede 缺 old / 序号越界均为解析失败，不误伤记忆也
/// 不误裁）。
fn parse_verdict(raw: &str, neighbors: &[Memory]) -> anyhow::Result<ParsedVerdict> {
    let v: RawVerdict = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a cross-check verdict JSON object")?;
    let resolve = |old: Option<&serde_json::Value>| -> anyhow::Result<Option<String>> {
        old.map(|j| {
            let idx = j
                .as_u64()
                .or_else(|| j.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
                .context("old field is not a neighbor index")? as usize;
            let m = neighbors
                .get(
                    idx.checked_sub(1)
                        .context("old index is 1-based; 0 is out of range")?,
                )
                .context("old index out of neighbors range")?;
            Ok(m.id.clone())
        })
        .transpose()
    };
    let verdict = match v.verdict.as_str() {
        "consistent" => Verdict::Consistent,
        "coexist" => Verdict::Coexist,
        "supersede" => Verdict::SupersedeOld {
            old_id: resolve(v.old.as_ref())?.context("supersede verdict requires the old field")?,
        },
        "new_suspect" => Verdict::NewSuspect {
            old_id: resolve(v.old.as_ref())?,
        },
        "unverifiable" => Verdict::Unverifiable,
        other => anyhow::bail!("unknown verdict: {other:?}"),
    };
    Ok(ParsedVerdict {
        verdict,
        reason: v.reason,
    })
}

/// 输入侧脱敏的可选标题形态（None 序列化为 null，与 audit 请求体一致）。
fn redact_opt(s: &Option<String>, redact: bool, n: &mut usize) -> Option<String> {
    match (redact, s) {
        (true, Some(t)) => {
            let (out, k) = redact_text(t);
            *n += k;
            Some(out)
        }
        (_, v) => v.clone(),
    }
}

/// 输入侧脱敏的正文形态。
fn redact_str(s: &str, redact: bool, n: &mut usize) -> String {
    if redact {
        let (out, k) = redact_text(s);
        *n += k;
        out
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_types::model::MemoryType;

    fn mem(id: &str, body: &str) -> Memory {
        Memory {
            id: id.into(),
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("t".into()),
            body: body.into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: "2026-11-15T00:00:00.000000000Z".into(),
            modified_at: "2026-11-15T00:00:00.000000000Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: "2026-11-15T00:00:00.000000000Z".into(),
        }
    }

    #[test]
    fn system_prompt_constant_locked() {
        // 常量在位（沿 audit prompt 形状改造）；关键措辞抽样锁定
        assert!(CROSS_CHECK_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆对账员"));
        assert!(CROSS_CHECK_SYSTEM_PROMPT.contains("consistent（既有记忆与新记忆不冲突）"));
        assert!(
            CROSS_CHECK_SYSTEM_PROMPT
                .contains("coexist（相关但皆真：视角或时间尺度不同，不构成矛盾）")
        );
        assert!(
            CROSS_CHECK_SYSTEM_PROMPT
                .contains("supersede（同槽取代：同一主体同一属性的新值替换旧值，新记忆正确而既有记忆陈述的是被替换的过时值）")
        );
        assert!(
            CROSS_CHECK_SYSTEM_PROMPT.contains("new_suspect（新记忆可疑：与更可信的既有记忆矛盾）")
        );
        assert!(CROSS_CHECK_SYSTEM_PROMPT.contains("unverifiable（依据不足无法判定）"));
        // M105 同槽教义与 event_date 判据在位（prompt 即判定本体）
        assert!(CROSS_CHECK_SYSTEM_PROMPT.contains("同主体同槽位"));
        assert!(CROSS_CHECK_SYSTEM_PROMPT.contains("event_date"));
        assert!(CROSS_CHECK_SYSTEM_PROMPT.contains("neighbors 数组的 1 起序号"));
        assert!(CROSS_CHECK_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(CROSS_CHECK_SYSTEM_PROMPT.contains(
            r#"{"verdict": "...", "reason": "一句话依据", "old": 序号（supersede 必附，new_suspect 可附，其余省略）}"#
        ));
    }

    /// 智能门缺省值的分数域锚（「缺省值报告论证」的可执行面；
    /// T1 fix1 换域后）：knn 检索路的 top-1 分是**余弦相似度**——0.35
    /// 与 link 级 `sim_floor`（「语义相关成边」门槛，serve
    /// 缺省 0.35）同值同域；域内锚：语义相关对（近平行向量）远在门上、
    /// 无关对（近正交向量）远在门下。N=5 起步（plan 指定）。
    #[test]
    fn score_gate_is_cosine_domain_link_sim_floor_value() {
        assert_eq!(
            SCORE_GATE, 0.35,
            "与 link 级 sim_floor 同值同域（校准的语义相关门槛）"
        );
        let related = lingtai_search::vector::cosine(&[0.95, 0.15], &[0.99, 0.1]);
        let unrelated = lingtai_search::vector::cosine(&[0.95, 0.15], &[0.1, 0.99]);
        assert!(related > SCORE_GATE, "语义相关对（cos={related:.4}）须过门");
        assert!(unrelated < SCORE_GATE, "无关对（cos={unrelated:.4}）须被拦");
        assert_eq!(CROSS_CHECK_NEIGHBORS, 5, "N=5 常量起步（plan Task 1）");
    }

    /// old 序号解析：数字与字符串形态都收、1 起映射到近邻 id。
    #[test]
    fn parse_verdict_resolves_old_index_to_neighbor_id() {
        let neighbors = vec![mem("01a", "旧一"), mem("01b", "旧二")];
        let v = parse_verdict(
            r#"{"verdict":"supersede","reason":"矛盾","old":2}"#,
            &neighbors,
        )
        .unwrap();
        assert_eq!(
            v.verdict,
            Verdict::SupersedeOld {
                old_id: "01b".into()
            }
        );
        // 字符串形态（LLM 常见回 `"2"`）
        let v = parse_verdict(
            r#"{"verdict":"new_suspect","reason":"可疑","old":"1"}"#,
            &neighbors,
        )
        .unwrap();
        assert_eq!(
            v.verdict,
            Verdict::NewSuspect {
                old_id: Some("01a".into())
            }
        );
        // new_suspect 缺 old / 显式 null → None（安全阀不依赖该字段）
        for raw in [
            r#"{"verdict":"new_suspect","reason":"可疑"}"#,
            r#"{"verdict":"new_suspect","reason":"可疑","old":null}"#,
        ] {
            assert_eq!(
                parse_verdict(raw, &neighbors).unwrap().verdict,
                Verdict::NewSuspect { old_id: None },
                "new_suspect 缺 old 容忍：{raw}"
            );
        }
    }

    #[test]
    fn parse_verdict_accepts_bare_fenced_and_chitchat() {
        let neighbors = vec![mem("01a", "旧")];
        let v = parse_verdict(r#"{"verdict":"consistent","reason":"无冲突"}"#, &neighbors).unwrap();
        assert_eq!(v.verdict, Verdict::Consistent);
        // ```json 围栏 + 尾随 ```
        let fenced = parse_verdict(
            "```json\n{\"verdict\":\"coexist\",\"reason\":\"皆真\"}\n```",
            &neighbors,
        )
        .unwrap();
        assert_eq!(fenced.verdict, Verdict::Coexist);
        // 围栏前后夹闲聊（提取法共用）
        let chatty = "裁决如下：\n```json\n{\"verdict\":\"unverifiable\",\"reason\":\"不足\"}\n```\n请复核。";
        assert_eq!(
            parse_verdict(chatty, &neighbors).unwrap().verdict,
            Verdict::Unverifiable
        );
        // reason 缺省容忍为空串
        assert_eq!(
            parse_verdict(r#"{"verdict":"consistent"}"#, &neighbors)
                .unwrap()
                .reason,
            ""
        );
    }

    /// 坏输出分类：坏 JSON / 未知 verdict / supersede 缺 old / 序号越界
    /// （0 与超界）/ old 非法形态——均为解析失败（不误伤记忆也不误裁）。
    #[test]
    fn parse_verdict_rejects_bad_output_shapes() {
        let neighbors = vec![mem("01a", "旧")];
        let e = parse_verdict("not json", &neighbors).unwrap_err();
        assert!(e.to_string().contains("not a cross-check verdict"), "{e:#}");
        let e = parse_verdict(r#"{"verdict":"bogus"}"#, &neighbors).unwrap_err();
        assert!(e.to_string().contains("unknown verdict"), "{e:#}");
        let e = parse_verdict(r#"{"verdict":"supersede","reason":"r"}"#, &neighbors).unwrap_err();
        assert!(e.to_string().contains("requires the old field"), "{e:#}");
        for raw in [
            r#"{"verdict":"supersede","old":0}"#,
            r#"{"verdict":"supersede","old":2}"#,
            r#"{"verdict":"supersede","old":"x"}"#,
        ] {
            assert!(
                parse_verdict(raw, &neighbors).is_err(),
                "越界/非法 old 序号按解析失败计：{raw}"
            );
        }
        // verdict 非字符串（类型错）同样解析失败
        assert!(parse_verdict(r#"{"verdict":1}"#, &neighbors).is_err());
    }

    /// M105 硬时间守卫三分支：仅「双在场且旧晚于新」拦——缺失/正序/
    /// 同时放行（单方向硬拦，recall 不付断崖）。
    #[test]
    fn supersede_time_blocked_only_on_provable_inversion() {
        assert!(
            supersede_time_blocked(Some("2025-06-01"), Some("2024-01-01")),
            "倒挂（旧晚于新）拦"
        );
        assert!(
            !supersede_time_blocked(Some("2024-01-01"), Some("2025-06-01")),
            "正序（旧早于新）放"
        );
        assert!(
            !supersede_time_blocked(Some("2024-01-01"), Some("2024-01-01")),
            "同时放"
        );
        assert!(
            !supersede_time_blocked(None, Some("2024-01-01")),
            "旧缺失放"
        );
        assert!(
            !supersede_time_blocked(Some("2025-06-01"), None),
            "新缺失放"
        );
        assert!(!supersede_time_blocked(None, None), "双缺失放");
    }
}
