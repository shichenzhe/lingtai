//! dream 调度器：周期触发编码级
//! [`lingtai_dream::encode_pass`]、纠错级 [`fn@lingtai_dream::audit_pass`]、
//! 升级级 [`lingtai_dream::upgrade_pass`]、归并级
//! [`lingtai_dream::merge_pass`]、画像级 [`lingtai_dream::profile_pass`]、
//! 衰减级 [`lingtai_dream::decay_pass`]、反馈级
//! [`lingtai_dream::feedback::feedback_pass`]、链接级
//! [`lingtai_dream::link_pass`]、实体级 [`lingtai_dream::entity_pass`]
//!（spec 2026-11-24 实体图谱——水位后新 active 记忆的 LLM 三元组
//! 抽取 + 规范化合并落 entities/entity_relations；enabled 缺省关）与
//! 晋升级 [`lingtai_dream::promote_pass`]
//!（第八位——L1 personal→project 晋升 + L2 project→team 泛化；
//! encode → audit → upgrade → merge → profile → decay → feedback →
//! link → entity → promote 同轮先后执行，序单点权威 =
//! [`lingtai_dream::PASS_ORDER`]（R-B7-F1 批 12 T5：分派面表驱动
//! 消费该表——零硬编码调用序，dream 改序 serve 自动跟随）；另
//! encode 每条新记忆入库后
//! 挂 on-write 横向对账钩子——`audit_on_write` 缺省开，encode_pass 内逐条
//! 调用，计数并入 encode 轮日志/事件；audit 无水位、每轮独立抽查
//! `audit_sample` 条；upgrade 无水位、每轮取最近 `upgrade_scan` 条
//! active episodic 窗口；merge 无水位、每轮取最近 `merge_scan` 条
//! active 记忆窗口；profile 逐 owner、以 dream_state
//! `pf:o:<owner>` 输入水位稳态跳过（输入未动零重送）；decay 纯规则无 LLM、按 dream_state
//! `decay_cursor` 水位每轮钳 500 条扫超龄窗口（批满推进、扫尽回卷，
//!））。
//!
//! 稳态安静：merge 的 near_miss 对（`nm:`）与被否决对（`mj:`）、
//! upgrade 的 false 簇（`ug:`）均记忆化进 dream_state——成员未变的轮次
//! 整对/整簇剔除，全零报告不落事件、不出 info 日志，零重送 LLM。衰减级
//! 与画像级同口径：地板短路纯计数与被否决硬提议跳过的稳态轮不落事件；
//! 画像输入水位未动的轮次整级安静跳过。晋升级同口径：全零轮（无候选/
//! `promote_scan = 0`）与 skip 态不出 info 日志。
//!
//! 降级铁则：未配置 `llm.chat`（或配置非法）→ LLM 五级（encode/audit/
//! upgrade/merge/profile）跳过；**衰减级无 LLM 依赖、照常运行**——
//! 仅当无 chat 且衰减级两参全 0 时调度器才起一次 warn 后直接返回（进程生命
//! 周期内配置不变，不进入循环，绝不刷屏）。链接级（第七位）与衰减
//! 级同为无 chat 也照跑的 pass：chat 缺席降级纯规则边（weight 0.5），
//! embedder 缺席整体 skip（pass 内单次 warn，稳态安静）。实体级
//! 与晋升级同口径：`enabled = false`（缺省）或 chat 缺席均 pass 内部
//! 自 skip（`skipped_reason = "disabled"` / `"no chat"`，skip 态不出
//! info 日志，稳态安静）；接线在 `if let Some(chat)` 门外（link 之后），
//! 开关自持。晋升级
//! （第八位）在 chat 缺席时 pass 内部自 skip（`skipped_reason =
//! "no chat"`，单次 warn——不出 info 日志，稳态安静）；promote 接线在
//! `if let Some(chat)` 门外（entity 之后），开关自持。轮失败
//! （ChatClient 整轮不可达）→ warn，encode 水位不动，下一 tick 重试同一批；
//! audit/upgrade/merge 无状态，下轮重新独立抽样/重扫窗口；profile 输入
//! 水位只在归纳落定后推进（失败轮下轮重试同输入）；decay 游标
//! （decay_cursor）同 encode 口径不动，重试同批；promote 无状态
//! （防重走指针 + memo），失败轮下轮重扫同一窗口。

use std::sync::Arc;

use lingtai_llm::ChatClient;

use crate::sched;
use crate::{AppState, DreamFeedbackCfg, ServeConfig};

/// 每 tick 的编码批量（水位扫描 limit）。
pub const ENCODE_BATCH: usize = 20;

/// dream 双客户端。路由表（对齐 Graphiti 口径）：
/// small = audit/cross_check/entity/link/merge/promote（判别/抽取）；
/// main = encode 总结/upgrade 纠错/profile 画像（生成记忆正文）。
#[derive(Clone)]
pub(crate) struct DreamChats {
    pub(crate) main: Option<Arc<ChatClient>>,
    pub(crate) small: Option<Arc<ChatClient>>,
}

/// dream 双客户端共享槽（spawn 建槽；模型接入设置保存后热刷新按新
/// 配置重建——tick 轮首读瞬像，飞行中的轮持旧值跑完）。
pub(crate) type DreamChatsSlot = std::sync::Arc<std::sync::RwLock<DreamChats>>;

/// 槽瞬像（读锁内 clone，不跨 await 持锁）。
fn chats_now(slot: &DreamChatsSlot) -> DreamChats {
    slot.read().unwrap_or_else(|e| e.into_inner()).clone()
}

impl DreamChats {
    /// small 缺省/无效 → `main.clone()`（零漂移：不配时判别 pass 打主
    /// 端点，与既有行为一致）；两字段同 Some 同 None（无主模型 = 无
    /// dream）。
    pub(crate) fn build(llm: &crate::LlmCfg) -> Self {
        let main: Option<Arc<ChatClient>> = llm.chat.as_ref().and_then(|c| {
            match ChatClient::new(c) {
                Ok(client) => Some(Arc::new(client)),
                Err(e) => {
                    tracing::warn!(error = %e, "dream 关闭：llm.chat 配置无效（单次提示，不进入循环）");
                    None
                }
            }
        });
        // small：缺省/无效 → 主模型 clone（零漂移：不配时判别 pass
        // 打主端点，与既有行为一致）
        let small = match (&main, llm.chat_small.as_ref()) {
            (Some(m), Some(c)) => match ChatClient::new(c) {
                Ok(s) => {
                    tracing::info!(
                        model = %c.model, base_url = %c.base_url,
                        "dream chat_small ready（判别/抽取六 pass 走小模型）"
                    );
                    Some(Arc::new(s))
                }
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "chat_small 配置无效，判别 pass 回落主模型（单次提示）"
                    );
                    Some(Arc::clone(m))
                }
            },
            (Some(m), None) => Some(Arc::clone(m)),
            (None, _) => None,
        };
        Self { main, small }
    }
}

/// dream 调度循环轮状态（原 spawn 体内局部捕获面 → 骨架轮参数）：每轮
/// clone 一份进 `dream_tick`，解构回 owned 局部变量——与原循环体的变量
/// 形态逐字节同形（行为零漂移）。
#[derive(Clone)]
struct DreamLoop {
    lt: Arc<lingtai_memory::Lingtai>,
    chats: DreamChatsSlot,
    default_user: String,
    audit_sample: usize,
    audit_auto_confidence: Option<f64>,
    audit_on_write: bool,
    upgrade_scan: usize,
    merge_scan: usize,
    decay_soft_days: u64,
    decay_hard_days: u64,
    decay_type_days: std::collections::BTreeMap<String, lingtai_dream::TypeDecayDays>,
    auto_invalidate: bool,
    feedback_cfg: DreamFeedbackCfg,
    redact: bool,
    profile: bool,
    encode_prompt: Option<String>,
    link_top_n: usize,
    link_sim_floor: f64,
    entity_graph_enabled: bool,
    promote: bool,
    promote_scan: usize,
    promote_confidence_floor: f64,
    generalize_confidence_floor: f64,
    generalize_require_approval: bool,
    promote_dedup_sim: f64,
    quality_sample: usize,
}

/// 启动 dream 调度循环（`tokio::spawn`，返回句柄便于测试 abort）。
/// `schedule_secs = 0` = **关闭调度**（单次 info 后不
/// spawn 循环——此前 `.max(1)` 把 0 钳成 1 秒一 tick，「关 dream」的
/// 控制意图静默失败；评测冻结库用 0 即真冻结）；非 0 值钳 ≥1；首个
/// tick 立即触发（interval 语义），之后每 `schedule_secs` 一轮
/// （encode → audit → upgrade → merge → profile → decay → feedback →
/// link → entity → promote 同轮）。
/// 无 `llm.chat` 时只跑衰减级（两级全 0 则整体不 spawn——单次 warn）。
pub fn spawn_dream_scheduler(state: AppState, cfg: &ServeConfig) -> tokio::task::JoinHandle<()> {
    let slot: DreamChatsSlot =
        std::sync::Arc::new(std::sync::RwLock::new(DreamChats::build(&cfg.llm)));
    spawn_dream_scheduler_with_chat_slot(state, cfg, slot)
}

/// [`spawn_dream_scheduler`] 的槽注入形态（serve 组合根用：槽句柄同时
/// 收集进模型接入热刷新面；其余调用面走旧签名——行为零漂移）。
pub(crate) fn spawn_dream_scheduler_with_chat_slot(
    state: AppState,
    cfg: &ServeConfig,
    chats: DreamChatsSlot,
) -> tokio::task::JoinHandle<()> {
    // 0 = off：返回 trivial 任务保 JoinHandle 签名（同
    // 下文「两级全 0」分支的返回值手法——单次日志后即完成，测试 abort
    // 已完成任务是 no-op）。置于 ChatClient 构建之前：调度整体关闭时
    // 不再评估/告警 chat 配置。
    if cfg.dream.schedule_secs == 0 {
        return tokio::spawn(async {
            tracing::info!("dream 调度关闭：schedule_secs = 0（不进入循环；配置后重启生效）");
        });
    }
    let lt = Arc::clone(&state.lt);
    let default_user = cfg.dream.default_user.clone();
    let audit_sample = cfg.dream.audit_sample;
    // audit contradictory 置信门槛（M101 A5-2，None = 关零漂移）
    let audit_auto_confidence = cfg.governance.audit_auto_confidence;
    let audit_on_write = cfg.dream.audit_on_write;
    let upgrade_scan = cfg.dream.upgrade_scan;
    let merge_scan = cfg.dream.merge_scan;
    let decay_soft_days = cfg.dream.decay_soft_days;
    let decay_hard_days = cfg.dream.decay_hard_days;
    // type 分层衰减覆盖表（spec 2026-12-09：缺省空 = 全局两键零漂移）
    let decay_type_days = cfg.dream.decay_type_days.clone();
    // 软失效全自动（M101 A5-1，governance 段——spawn 外捕获同款纪律）
    let auto_invalidate = cfg.governance.auto_invalidate;
    // 反馈隔离级三键 spawn 外捕获（cfg 是借用，块内直引即逃逸——decay
    // 同款纪律）
    let feedback_cfg = cfg.dream.feedback.clone();
    let redact = cfg.dream.redact;
    let profile = cfg.dream.profile;
    // encode system prompt 覆盖——None 透传 = 生产
    // 常量零漂移（选择点在 encode_pass 内）；仅记布尔进启动日志（值本身
    // 不落日志——跑数臂溯源锚）
    let encode_prompt = cfg.dream.encode_prompt.clone();
    let encode_prompt_configured = encode_prompt.is_some();
    let link_top_n = cfg.dream.link.top_n;
    let link_sim_floor = cfg.dream.link.sim_floor;
    // 实体图谱两键——enabled 缺省关（逐记忆
    // LLM 成本闸门）；hops 为 T3 查询面参数（此处接线 + 启动日志可见，
    // 钳 1..=2）
    let entity_graph_enabled = cfg.dream.entity_graph.enabled;
    let entity_graph_hops = cfg.dream.entity_graph_hops();
    // 晋升级五键——三浮点钳 [0,1]（NaN 由 run() 启动
    // 校验拦截，road_weights 先例）
    let promote = cfg.dream.promote;
    let promote_scan = cfg.dream.promote_scan;
    let (promote_confidence_floor, generalize_confidence_floor, promote_dedup_sim) =
        cfg.dream.promote_floors();
    let generalize_require_approval = cfg.dream.generalize_require_approval;
    // 质量分层审计配额（第十一位 pass；0 = 整级关——纯 LLM 成本闸门，
    // entity_graph 缺省关同款）
    let quality_sample = cfg.dream.quality_sample;
    // 0 已在函数首分流为 off；此钳制对非 0 值仅防御性保留（u64 无分数
    // 值，实际恒原样——零漂移）
    let schedule_secs = cfg.dream.schedule_secs.max(1);
    // 客户端槽化：热刷新按新配置重建槽（轮首读瞬像）；建不出来按
    // "能力关闭"处理（判别/抽取面走 chat_small，缺省/无效 fallback
    // 主模型同一 Arc 实例，零漂移）
    // 启动 info 日志字段（additive）：chat_small 是否显式配置
    let chat_small_configured = cfg.llm.chat_small.is_some();
    sched::spawn_tick_loop(
        "dream",
        schedule_secs,
        "dream scheduler: tick 外层失败（不可达——pass 级错误已在轮内逐臂消化，不外抛）",
        move || {
            // 槽瞬像判主模型在场（build 恒等式：small 与 main 同 Some 同
            // None，无主模型 = 双 None）——warn 分支与原逻辑逐字同形
            let chat_present = chats_now(&chats).main.is_some();
            if !chat_present {
                if decay_soft_days == 0 && decay_hard_days == 0 {
                    tracing::warn!(
                        schedule_secs,
                        "dream 跳过：未配置 llm.chat 且衰减级关闭（单次提示；配置后保存模型接入设置即生效）"
                    );
                    return None;
                }
                tracing::warn!(
                    schedule_secs,
                    "dream LLM 五级跳过：未配置 llm.chat；衰减级无 LLM 依赖、照常运行\
                     （单次提示；配置后保存模型接入设置即生效）"
                );
            }
            tracing::info!(
                    schedule_secs,
                    default_user = %default_user,
                    audit_sample,
            audit_auto_confidence,
                    audit_on_write,
                    upgrade_scan,
                    merge_scan,
                    decay_soft_days,
                    decay_hard_days,
                    redact,
                    profile,
                    link_top_n,
                    link_sim_floor,
                    entity_graph_enabled,
                    entity_graph_hops,
                    promote,
                    promote_scan,
                    promote_confidence_floor,
                    generalize_confidence_floor,
                    promote_dedup_sim,
                    quality_sample,
                    // 判别小模型是否显式配置（additive；在场即六 pass
                    // 走 chat_small，缺省 fallback 主模型）
                    chat_small = chat_small_configured,
                    // encode prompt 覆盖是否配置（additive）
                    //（消融 D/H 域适配臂的 serve.log 溯源锚；值不落日志）
                    encode_prompt = encode_prompt_configured,
                    "dream scheduler started"
                );
            Some(DreamLoop {
                lt,
                chats,
                default_user,
                audit_sample,
                audit_auto_confidence,
                audit_on_write,
                upgrade_scan,
                merge_scan,
                decay_soft_days,
                decay_hard_days,
                decay_type_days,
                auto_invalidate,
                feedback_cfg,
                redact,
                profile,
                encode_prompt,
                link_top_n,
                link_sim_floor,
                entity_graph_enabled,
                promote,
                promote_scan,
                promote_confidence_floor,
                generalize_confidence_floor,
                generalize_require_approval,
                promote_dedup_sim,
                quality_sample,
            })
        },
        |st: &mut DreamLoop, _first: bool| sched::boxed(dream_tick(st.clone())),
    )
}

/// dream 单轮 tick：轮首生成 run_id 并 set run 上下文、十 pass 同轮
/// 序执行（R-B7-F1 批 12 T5：分派序表驱动——`lingtai_dream::PASS_ORDER`
/// 为 serve 真消费单点、chat 双 Some 门门内化五臂各自判定）、轮尾
/// clear（run_id 与十 pass 语义注释随臂原文平移）；pass 级错误逐臂
/// warn 消化在轮内——恒 Ok，不外抛到循环层。
async fn dream_tick(st: DreamLoop) -> anyhow::Result<()> {
    // 轮首槽瞬像：本轮整轮持有（热刷新换槽不打断进行中的轮——下一轮
    // 取新值）；chat_main/chat_small 与原轮体 owned 局部同形，后续零漂移
    let DreamChats {
        main: chat_main,
        small: chat_small,
    } = chats_now(&st.chats);
    let DreamLoop {
        lt,
        chats: _,
        default_user,
        audit_sample,
        audit_auto_confidence,
        audit_on_write,
        upgrade_scan,
        merge_scan,
        decay_soft_days,
        decay_hard_days,
        decay_type_days,
        auto_invalidate,
        feedback_cfg,
        redact,
        profile,
        encode_prompt,
        link_top_n,
        link_sim_floor,
        entity_graph_enabled,
        promote,
        promote_scan,
        promote_confidence_floor,
        generalize_confidence_floor,
        generalize_require_approval,
        promote_dedup_sim,
        quality_sample,
    } = st;
    // 轮首生成 run_id（小写 ULID）并 set run 上下文——
    // 整轮 encode→…→promote 经 Lingtai::append_event 门面写入的
    // 事件（dream.* 报告 + conflicts.opened / memories.approved
    // 等 pass 内事件）自动附同 run_id，`GET /api/dream/runs` 按
    // 键聚合成 run 行；轮尾 clear（见循环尾）。
    let run_id = ulid::Ulid::new().to_string().to_lowercase();
    lt.set_dream_run_context(&run_id);
    // R-B7-F1（批 12 T5）：十 pass 调用序表驱动——分派序单点权威 =
    // lingtai_dream::PASS_ORDER（本循环即其 serve 真消费单点，dream 改
    // 序 serve 自动跟随；互锁 = dream 侧镜像锁 + dispatch_lock 记录
    // 钩子测试断言分派序恒等 + 面外名不可达哨（末臂））。chat 双
    // Some 门门内化：原外层 if-let 整门包住 LLM 五级（encode/audit/
    // upgrade/merge/profile），现降为五臂各自同式判定——chat_main/
    // chat_small 为轮内 owned 局部、不随 pass 变化，五次判定与原
    // 一次判定行为等价（chat 缺席 = LLM 五级安静跳过，原门语义保
    // 形）；门外套跑五级（decay/feedback/link/entity/promote）无门，
    // 各自内部 skip 语义原样；安静分支与 Err 文案逐臂保形。
    // 门恒等式：DreamChats 恒 small 与 main 同 Some 同 None
    //（缺省/无效已 fallback 主模型 clone）——双参门与原单参门行为
    // 恒等；门内 small = 判别/抽取客户端（判别面路由表）
    for &pass in lingtai_dream::PASS_ORDER {
        let pass_start = std::time::Instant::now();
        match pass {
            "encode" => {
                // 编码级（逐 owner）：owners 集 = transcripts DISTINCT
                // owner；各 owner 各自水位（enc:o:<owner>）扫描推进；
                // owner="default" 行的产物落 personal:<default_user>
                //（落点保持）
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                if let (Some(chat), Some(small)) = (chat_main.as_ref(), chat_small.as_ref()) {
                    match lingtai_dream::encode_pass(
                        Arc::clone(&lt),
                        chat,
                        // audit_on_write 钩子走 chat_small
                        //（判别面）；缺省/无效态与 chat 同 Arc 实例——零漂移
                        small,
                        &default_user,
                        ENCODE_BATCH,
                        redact,
                        audit_on_write,
                        // 域适配 prompt 覆盖——None =
                        // 生产常量逐字零漂移（选择点在 encode_pass 内）
                        encode_prompt.as_deref(),
                    )
                    .await
                    {
                        Ok(rep) if rep.transcripts_scanned > 0 => tracing::info!(
                            transcripts_scanned = rep.transcripts_scanned,
                            memories_created = rep.memories_created,
                            skipped_parse_fail = rep.skipped_parse_fail,
                            skipped_llm_error = rep.skipped_llm_error,
                            skipped_dup = rep.skipped_dup,
                            // trigger_at fail-open 丢弃计数（additive）
                            trigger_dropped = rep.trigger_dropped,
                            // 单次 parse 重试的调度层观测
                            //——字段 additive，既有字段与消息串不动
                            parse_retried = rep.parse_retried,
                            // on-write 横向对账计数（additive；关态恒 0）
                            on_write_checked = rep.on_write_checked,
                            on_write_superseded = rep.on_write_superseded,
                            on_write_flagged = rep.on_write_flagged,
                            on_write_errors = rep.on_write_errors,
                            "dream encode pass done"
                        ),
                        Ok(_) => {} // 水位之后无新 transcript：安静
                        Err(e) => tracing::warn!(
                            error = %e,
                            "dream encode pass failed; watermark unchanged; retry next tick"
                        ),
                    }
                }
            }
            "audit" => {
                // 纠错级：编码后同轮抽查（audit_sample=0 时 audit_pass 直接空转返回）
                // 判别面走 chat_small
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                if let (Some(_chat), Some(small)) = (chat_main.as_ref(), chat_small.as_ref()) {
                    match lingtai_dream::audit_pass(
                        Arc::clone(&lt),
                        small,
                        &default_user,
                        audit_sample,
                        redact,
                        audit_auto_confidence,
                    )
                    .await
                    {
                        // 政策——audit 三分支仲裁（spec §B2）：superseded/
                        // coexist/unverifiable ⊆ checked——各桶之和 > 0 ⟺ 本轮
                        // 实际抽到过样本
                        Ok(rep) if sample_touched(rep) => tracing::info!(
                            checked = rep.checked,
                            superseded = rep.superseded,
                            coexist = rep.coexist,
                            unverifiable = rep.unverifiable,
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
            }
            "upgrade" => {
                // 升级级：纠错后同轮（对账 → 窗口聚类 → 自动批准提议 +
                // 同轮归档原件，spec §B1；upgrade_scan=0 时
                // upgrade_pass 直接全零返回）
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                if let (Some(chat), Some(_small)) = (chat_main.as_ref(), chat_small.as_ref()) {
                    match lingtai_dream::upgrade_pass(Arc::clone(&lt), chat, upgrade_scan, redact)
                        .await
                    {
                        Ok(rep) if upgrade_touched(rep) => tracing::info!(
                            clusters_scanned = rep.clusters_scanned,
                            proposals_created = rep.proposals_created,
                            reconciled_archived = rep.reconciled_archived,
                            skipped_dup = rep.skipped_dup,
                            skipped_llm_error = rep.skipped_llm_error,
                            skipped_parse_fail = rep.skipped_parse_fail,
                            "dream upgrade pass done"
                        ),
                        Ok(_) => {} // 窗口无可升格簇（或 upgrade_scan=0）：安静
                        Err(e) => tracing::warn!(
                            error = %e,
                            "dream upgrade pass failed; stateless — rescan next tick"
                        ),
                    }
                }
            }
            "merge" => {
                // 归并级：升级后同轮（近邻对 → LLM 等价裁决 → 政策
                // spec §B1：等价即并——早入者自动归档、后入者保留；
                // merge_scan=0 时 merge_pass 直接全零返回）
                // 等价裁决（判别面）走 chat_small
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                if let (Some(_chat), Some(small)) = (chat_main.as_ref(), chat_small.as_ref()) {
                    match lingtai_dream::merge_pass(Arc::clone(&lt), small, merge_scan, redact)
                        .await
                    {
                        Ok(rep) if merge_touched(rep) => tracing::info!(
                            pairs_scanned = rep.pairs_scanned,
                            merged = rep.merged, // 原 conflicts_flagged 更名（自动归并计数）
                            near_misses = rep.near_misses,
                            skipped_llm_error = rep.skipped_llm_error,
                            skipped_parse_fail = rep.skipped_parse_fail,
                            "dream merge pass done"
                        ),
                        Ok(_) => {} // 窗口无近邻对（或 merge_scan=0）：安静
                        Err(e) => tracing::warn!(
                            error = %e,
                            "dream merge pass failed; stateless — rescan next tick"
                        ),
                    }
                }
            }
            "profile" => {
                // 画像级（第六级；逐 owner）：归并后
                // 同轮——owners 集各自聚合 `scope_of_owner(owner)` 库的
                // user/feedback active 记忆归纳画像（profile=false 跳过；
                // 输入水位未动的稳态轮 pass 内部安静返回全零报告）
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                if let (Some(chat), Some(_small)) = (chat_main.as_ref(), chat_small.as_ref())
                    && profile
                {
                    match lingtai_dream::profile_pass(Arc::clone(&lt), chat, &default_user, redact)
                        .await
                    {
                        Ok(rep) if rep != lingtai_dream::ProfileReport::default() => {
                            tracing::info!(
                                memories_scanned = rep.memories_scanned,
                                created = rep.created,
                                updated = rep.updated,
                                skipped_unchanged = rep.skipped_unchanged,
                                skipped_llm_error = rep.skipped_llm_error,
                                skipped_parse_fail = rep.skipped_parse_fail,
                                "dream profile pass done"
                            )
                        }
                        Ok(_) => {} // 无素材/输入未动的稳态轮：安静
                        Err(e) => tracing::warn!(
                            error = %e,
                            "dream profile pass failed; stateless — redistill next tick"
                        ),
                    }
                }
            }
            "decay" => {
                // 衰减级：merge 后同轮（纯规则无 LLM——未配置 chat 也照跑，
                // 与 LLM 五级的跳过逻辑区分；两参全 0 时 decay_pass 直接全零返回）
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                match lingtai_dream::decay_pass_typed(
                    Arc::clone(&lt),
                    lingtai_dream::DecayThresholds {
                        global: lingtai_dream::TypeDecayDays {
                            soft_days: decay_soft_days,
                            hard_days: decay_hard_days,
                        },
                        per_type: decay_type_days.clone(),
                    },
                    auto_invalidate,
                )
                .await
                {
                    Ok(rep) if decay_touched(rep) => tracing::info!(
                        soft_decayed = rep.soft_decayed,
                        hard_proposed = rep.hard_proposed,
                        skipped_floor = rep.skipped_floor,
                        "dream decay pass done"
                    ),
                    Ok(_) => {} // 无超龄记忆 / 地板短路稳态 / 两参全 0：安静
                    Err(e) => tracing::warn!(
                        error = %e,
                        "dream decay pass failed; cursor unchanged; retry same batch next tick"
                    ),
                }
            }
            "feedback" => {
                // 反馈隔离级（第 11 pass）：decay 后同轮（纯规则无 LLM——与
                // decay 同类；rejected_floor=0 缺省关时 feedback_pass 直接全零
                // 返回，零成本）。消费端负反馈达阈 → conflict 隔离入
                // 人审队列（详见 lingtai_dream::feedback 模块注）。
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                {
                    let fb = lingtai_dream::feedback::FeedbackCfg {
                        rejected_floor: feedback_cfg.rejected_floor,
                        actors_floor: feedback_cfg.actors_floor,
                        window_days: feedback_cfg.window_days,
                        default_user: default_user.clone(),
                        auto_invalidate,
                    };
                    match lingtai_dream::feedback::feedback_pass(Arc::clone(&lt), &fb).await {
                        Ok(rep) if rep.quarantined > 0 => tracing::info!(
                            scanned = rep.scanned,
                            quarantined = rep.quarantined,
                            "dream feedback pass done"
                        ),
                        Ok(_) => {} // 无达阈信号 / 整级关：安静
                        Err(e) => tracing::warn!(
                            error = %e,
                            "dream feedback pass failed; cursor unchanged; retry same batch next tick"
                        ),
                    }
                }
            }
            "link" => {
                // 链接级（第七位）：decay 之后收尾（产边消费的是已编码稳定
                // 记忆集，不与 encode 竞争同轮新行；spec §12.17）。无 chat 也照跑
                //（降级纯规则边）；无 embedder 整体 skip（pass 内单次 warn）；
                // 稳态轮（水位后无新记忆）/ skip 态安静（skipped_reason 不出日志）
                // LLM 判别走 chat_small（缺省 = 主模型同一
                // Arc，行为零漂移）
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                match lingtai_dream::link_pass(
                    Arc::clone(&lt),
                    chat_small.as_ref().map(|c| (**c).clone()),
                    link_top_n,
                    link_sim_floor,
                )
                .await
                {
                    Ok(rep) if link_touched(&rep) => tracing::info!(
                        owners = rep.owners,
                        candidates = rep.candidates,
                        confirmed = rep.confirmed,
                        rejected = rep.rejected,
                        rule_fallback = rep.rule_fallback,
                        "dream link pass done"
                    ),
                    Ok(_) => {} // 稳态（无新记忆）/ skip（no embedder）/ top_n=0：安静
                    Err(e) => tracing::warn!(
                        error = %e,
                        "dream link pass failed; watermark unchanged; retry same window next tick"
                    ),
                }
            }
            "entity" => {
                // 实体级（spec 2026-11-24 实体图谱）：link 之后同轮——
                // 水位后新 active 记忆的 LLM 三元组抽取 + 规范化合并落
                // entities/entity_relations（消费 T1 四法）。置于
                // `if let Some(chat)` 门外——enabled=false / chat 缺席均 pass
                // 内部自 skip（skipped_reason="disabled"/"no chat"，零写入零
                // 报错不出 info 日志——稳态安静，promote 同款）；缺省关 =
                // 逐记忆 LLM 成本闸门须显式开启。稳态轮（水位后无新 active
                // 记忆）安静。
                // 三元组抽取（判别面）走 chat_small
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                match lingtai_dream::entity_pass(
                    Arc::clone(&lt),
                    chat_small.as_ref().map(|c| (**c).clone()),
                    entity_graph_enabled,
                )
                .await
                {
                    Ok(rep) if entity_touched(&rep) => tracing::info!(
                        owners = rep.owners,
                        memories_scanned = rep.memories_scanned,
                        entities_created = rep.entities_created,
                        entities_merged = rep.entities_merged,
                        relations_created = rep.relations_created,
                        no_relations = rep.no_relations,
                        skipped_llm_error = rep.skipped_llm_error,
                        skipped_parse_fail = rep.skipped_parse_fail,
                        skipped_invalid = rep.skipped_invalid,
                        "dream entity pass done"
                    ),
                    Ok(_) => {} // 稳态（无新 active 记忆）/ skip（disabled/no chat）：安静
                    Err(e) => tracing::warn!(
                        error = %e,
                        "dream entity pass failed; watermark unchanged; retry same window next tick"
                    ),
                }
            }
            "promote" => {
                // 晋升级（第八位，spec §2.1）：link/entity 之后收尾（晋升/泛化消费
                // 的是已编码稳定记忆集；原件双活不动）。置于
                // `if let Some(chat)` 门外——chat 缺席 pass 内部自 skip
                //（skipped_reason="no chat"，零写入零报错不出 info 日志——
                // 稳态安静）；promote=false / promote_scan=0 / 无候选轮安静。
                // 晋升资格判别走 chat_small
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                if promote {
                    match lingtai_dream::promote_pass(
                        Arc::clone(&lt),
                        chat_small.as_ref().map(|c| (**c).clone()),
                        promote_scan,
                        promote_confidence_floor,
                        generalize_confidence_floor,
                        promote_dedup_sim,
                        redact,
                        generalize_require_approval,
                    )
                    .await
                    {
                        Ok(rep) if promote_touched(&rep) => tracing::info!(
                            l1_promoted = rep.l1.promoted,
                            l1_pending = rep.l1.pending_proposed,
                            l1_declined = rep.l1.declined,
                            l1_deduped = rep.l1.deduped,
                            l2_generalized = rep.l2.generalized,
                            l2_pending = rep.l2.pending_proposed,
                            l2_no_team_mapping = rep.l2.no_team_mapping,
                            "dream promote pass done"
                        ),
                        Ok(_) => {} // 稳态（无候选）/ skip（no chat）/ promote_scan=0：安静
                        Err(e) => tracing::warn!(
                            error = %e,
                            "dream promote pass failed; stateless — rescan next tick"
                        ),
                    }
                }
            }
            "quality" => {
                // 质量分层审计（第十一位，spec 2026-12-08-quality-audit）：
                // promote 收尾后同轮（纯读数不消费其他 pass 产物，尾位 =
                // 对读数面延迟最小）；五层抽样三布尔评估 → dream.quality
                // 聚合事件（有样本才落）。判别面走 chat_small；
                // quality_sample=0 时 quality_pass 直接空转返回。
                #[cfg(test)]
                dispatch_lock::note_dispatched(pass);
                if let (Some(_chat), Some(small)) = (chat_main.as_ref(), chat_small.as_ref()) {
                    match lingtai_dream::quality_pass(
                        Arc::clone(&lt),
                        small,
                        quality_sample,
                        redact,
                    )
                    .await
                    {
                        Ok(rep) if rep.total_sampled() > 0 => tracing::info!(
                            sampled = rep.total_sampled(),
                            stale = rep.strata.iter().map(|(_, c)| c.stale).sum::<usize>(),
                            misleading =
                                rep.strata.iter().map(|(_, c)| c.misleading).sum::<usize>(),
                            trivial = rep.strata.iter().map(|(_, c)| c.trivial).sum::<usize>(),
                            "dream quality pass done"
                        ),
                        Ok(_) => {} // 无样本（或 quality_sample=0）：安静
                        Err(e) => tracing::warn!(
                            error = %e,
                            "dream quality pass failed; stateless — resample next tick"
                        ),
                    }
                }
            }
            // 分派面外名（dream 加/改 pass 未同步 serve 分派臂）
            // ——互锁哨：宁可 tick 任务死也不静默漂移（R-B7-F1 缺口
            // 本体：调度序漂移必须可见）
            _ => unreachable!(
                "dream 分派面外 pass：{pass}（PASS_ORDER 与 serve 分派臂失锁——dream 加/改 pass 须同步 serve 臂与 dispatch_lock 互锁测试）"
            ),
        }
        // M98:pass 耗时直方图(含安静/跳过臂——每轮每 pass 都有观测,
        // 空转值近 0 如实呈现)
        metrics::histogram!("lingtai_dream_pass_duration_seconds", "pass" => pass)
            .record(pass_start.elapsed().as_secs_f64());
    }
    // 轮尾清 run 上下文——tick 间隙与调度器外（REST/MCP
    // 用户面、login/ingest 等）无 run 语义；下一 tick 生成新
    // run_id（轮与轮天然隔离）。CLI 直跑路径不经本调度器，恒为
    // 缺省 None（无 run 键，与历史事件同态）。
    lt.clear_dream_run_context();
    Ok(())
}

/// 纠错级本轮是否实际抽到过样本（任一计数桶非零；三分支计数
/// superseded/coexist/unverifiable ⊆ checked 不单列；
/// skipped_non_personal同属"抽到但跳过"的桶）。
fn sample_touched(rep: lingtai_dream::AuditReport) -> bool {
    rep.checked > 0
        || rep.skipped_no_transcript > 0
        || rep.skipped_non_personal > 0
        || rep.skipped_parse_fail > 0
        || rep.errors > 0
}

/// 升级级本轮是否实际做过事（任一计数桶非零：扫过簇/产过提议/对账归档过/
/// 跳过过 dup 或坏簇）。
fn upgrade_touched(rep: lingtai_dream::UpgradeReport) -> bool {
    rep.clusters_scanned > 0
        || rep.proposals_created > 0
        || rep.reconciled_archived > 0
        || rep.skipped_dup > 0
        || rep.skipped_llm_error > 0
        || rep.skipped_parse_fail > 0
}

/// 归并级本轮是否实际做过事（任一计数桶非零：扫过对/自动归并过（
/// 更名 merged）/记过近邻未中/跳过过坏对）。
fn merge_touched(rep: lingtai_dream::MergeReport) -> bool {
    rep.pairs_scanned > 0
        || rep.merged > 0
        || rep.near_misses > 0
        || rep.skipped_llm_error > 0
        || rep.skipped_parse_fail > 0
}

/// 衰减级本轮是否实际做过事：有软降或硬提议才算（skipped_floor 纯计数
/// 不算——常驻窗口的地板条不得让每 tick 出 info 日志/落事件，稳态安静）。
fn decay_touched(rep: lingtai_dream::DecayReport) -> bool {
    rep.soft_decayed > 0 || rep.hard_proposed > 0
}

/// 链接级本轮是否实际做过事：有候选对才算（candidates > 0 ⟺
/// confirmed/rejected/rule_fallback 任一 > 0——三分候选全集）；skip 态
/// （no embedder）与稳态轮（水位后无新记忆）不出 info 日志（稳态安静，
/// 事件侧同判定——pass 内部非全零轮才落 dream.link）。
fn link_touched(rep: &lingtai_dream::LinkReport) -> bool {
    rep.candidates > 0
}

/// 实体级本轮是否实际做过事：扫到过记忆才算（memories_scanned
/// 非零 ⟺ 其余计数桶必有非零——每条被扫记忆必落入 created/merged/
/// no_relations/skipped_* 之一）；skip 态（disabled / no chat）与稳态轮
/// （水位后无新 active 记忆）不出 info 日志（稳态安静，事件侧同判定
/// ——pass 内部非全零轮才落 dream.entity）。
fn entity_touched(rep: &lingtai_dream::EntityReport) -> bool {
    rep.memories_scanned > 0
}

/// 晋升级本轮是否实际做过事：l1/l2 任一动作计数桶非零才算
/// （含守卫前候选、资格门/查重/指针跳过与 failed-LLM 轮的
/// skipped_llm_error/skipped_parse_fail——可见性优先）；skip 态
/// （no chat）与全零稳态轮不出 info 日志（稳态安静，事件侧 pass 内部
/// 同判定——非全零轮才落 dream.promote）。
fn promote_touched(rep: &lingtai_dream::PromoteReport) -> bool {
    let l1 = &rep.l1;
    let l2 = &rep.l2;
    l1.candidates > 0
        || l1.promoted > 0
        || l1.pending_proposed > 0
        || l1.declined > 0
        || l1.deduped > 0
        || l1.skipped_not_member > 0
        || l1.skipped_promoted > 0
        || l1.skipped_llm_error > 0
        || l1.skipped_parse_fail > 0
        || l2.candidates > 0
        || l2.generalized > 0
        || l2.pending_proposed > 0
        || l2.declined > 0
        || l2.deduped > 0
        || l2.no_team_mapping > 0
        || l2.skipped_promoted > 0
        || l2.skipped_llm_error > 0
        || l2.skipped_parse_fail > 0
}

#[cfg(test)]
mod tests {
    use super::{entity_touched, promote_touched};
    use lingtai_dream::{EntityReport, L1Rep, L2Rep, PromoteReport};

    /// M46 实体级 touched 判定：全零报告与 skip 态（disabled / no chat
    /// ——pass 内部自跳过）不出 info 日志（稳态安静，M6 同口径）。
    #[test]
    fn entity_touched_zero_and_skip_stay_quiet() {
        assert!(!entity_touched(&EntityReport::default()));
        for reason in ["disabled", "no chat"] {
            assert!(!entity_touched(&EntityReport {
                skipped_reason: Some(reason.into()),
                ..EntityReport::default()
            }));
        }
    }

    /// memories_scanned > 0 即 touched（每条被扫记忆必落入 created/
    /// merged/no_relations/skipped_* 之一——单谓词覆盖全计数面）。
    #[test]
    fn entity_touched_scanned_memories_fire() {
        assert!(entity_touched(&EntityReport {
            memories_scanned: 1,
            ..EntityReport::default()
        }));
    }

    /// M44 晋升级 touched 判定：全零报告与 skip 态（no chat——pass 内部
    /// 自跳过）不出 info 日志（稳态安静，M6 同口径）。
    #[test]
    fn promote_touched_zero_and_skip_stay_quiet() {
        assert!(!promote_touched(&PromoteReport::default()));
        assert!(!promote_touched(&PromoteReport {
            skipped_reason: Some("no chat".into()),
            ..PromoteReport::default()
        }));
    }

    /// L1 单桶非零即 touched（九桶：candidates/promoted/pending_proposed/
    /// declined/deduped/skipped_not_member/skipped_promoted/
    /// skipped_llm_error/skipped_parse_fail——failed-LLM 轮也可见）。
    #[test]
    fn promote_touched_any_l1_counter_fires() {
        fn l1_touched(set: impl FnOnce(&mut L1Rep)) -> bool {
            let mut l1 = L1Rep::default();
            set(&mut l1);
            promote_touched(&PromoteReport {
                l1,
                ..PromoteReport::default()
            })
        }
        assert!(l1_touched(|r| r.candidates += 1));
        assert!(l1_touched(|r| r.promoted += 1));
        assert!(l1_touched(|r| r.pending_proposed += 1));
        assert!(l1_touched(|r| r.declined += 1));
        assert!(l1_touched(|r| r.deduped += 1));
        assert!(l1_touched(|r| r.skipped_not_member += 1));
        assert!(l1_touched(|r| r.skipped_promoted += 1));
        assert!(l1_touched(|r| r.skipped_llm_error += 1));
        assert!(l1_touched(|r| r.skipped_parse_fail += 1));
    }

    /// L2 单桶非零即 touched（九桶：candidates/generalized/
    /// pending_proposed/declined/deduped/no_team_mapping/skipped_promoted/
    /// skipped_llm_error/skipped_parse_fail）。
    #[test]
    fn promote_touched_any_l2_counter_fires() {
        fn l2_touched(set: impl FnOnce(&mut L2Rep)) -> bool {
            let mut l2 = L2Rep::default();
            set(&mut l2);
            promote_touched(&PromoteReport {
                l2,
                ..PromoteReport::default()
            })
        }
        assert!(l2_touched(|r| r.candidates += 1));
        assert!(l2_touched(|r| r.generalized += 1));
        assert!(l2_touched(|r| r.pending_proposed += 1));
        assert!(l2_touched(|r| r.declined += 1));
        assert!(l2_touched(|r| r.deduped += 1));
        assert!(l2_touched(|r| r.no_team_mapping += 1));
        assert!(l2_touched(|r| r.skipped_promoted += 1));
        assert!(l2_touched(|r| r.skipped_llm_error += 1));
        assert!(l2_touched(|r| r.skipped_parse_fail += 1));
    }
}

#[cfg(test)]
mod m82_tests {
    use super::*;
    use lingtai_llm::ChatCfg;

    fn cfg(model: Option<&str>) -> crate::ServeConfig {
        let mut c = crate::ServeConfig::default();
        if let Some(m) = model {
            c.llm.chat = Some(ChatCfg {
                base_url: "http://127.0.0.1:9/v1".into(),
                model: m.into(),
                api_key: None,
                enable_thinking: None,
            });
        }
        c
    }

    /// R-M82-2：缺省无 chat_small → small = main（同 Arc 指针）。
    #[test]
    fn dream_chats_fallback_to_main_when_small_absent() {
        let c = cfg(Some("main"));
        let dc = DreamChats::build(&c.llm);
        assert!(dc.main.is_some() && dc.small.is_some());
        let (m, s) = (dc.main.unwrap(), dc.small.unwrap());
        assert!(Arc::ptr_eq(&m, &s), "缺省 small 应 fallback 主模型同一实例");
    }

    /// 配置 chat_small → 两客户端独立（不同 base_url 可证）。
    #[test]
    fn dream_chats_independent_when_small_configured() {
        let mut c = cfg(Some("main"));
        c.llm.chat_small = Some(ChatCfg {
            base_url: "http://127.0.0.1:8/v1".into(),
            model: "small".into(),
            api_key: None,
            enable_thinking: None,
        });
        let dc = DreamChats::build(&c.llm);
        assert!(!Arc::ptr_eq(&dc.main.unwrap(), &dc.small.unwrap()));
    }

    /// chat_small 配置无效（坏 URL）→ fallback 主模型 + 不 panic。
    #[test]
    fn dream_chats_invalid_small_falls_back() {
        let mut c = cfg(Some("main"));
        c.llm.chat_small = Some(ChatCfg {
            base_url: "::::bad url".into(),
            model: "small".into(),
            api_key: None,
            enable_thinking: None,
        });
        let dc = DreamChats::build(&c.llm);
        assert!(Arc::ptr_eq(&dc.main.unwrap(), &dc.small.unwrap()));
    }

    /// 无主模型 → 双 None（无 dream 语义不变）。
    #[test]
    fn dream_chats_none_when_no_main() {
        let dc = DreamChats::build(&cfg(None).llm);
        assert!(dc.main.is_none() && dc.small.is_none());
    }
}

#[cfg(test)]
mod dispatch_lock {
    use std::cell::RefCell;

    // dream_tick 十臂实际分派名序（note_dispatched 逐臂写入）——
    // dispatch_lock_tests 断言与 PASS_ORDER 恒等（R-B7-F1 互锁面）
    thread_local! {
        pub(super) static DISPATCH_SEQ: RefCell<Vec<&'static str>> =
            const { RefCell::new(Vec::new()) };
    }

    /// 分派臂入口记录钩子（dream_tick 分派臂内 cfg(test) 语句调用
    /// ——release 态语句整体消除，生产零足迹）。
    pub(super) fn note_dispatched(pass: &'static str) {
        DISPATCH_SEQ.with(|seq| seq.borrow_mut().push(pass));
    }
}

#[cfg(test)]
mod dispatch_lock_tests {
    use super::{DreamLoop, dream_tick};
    use std::sync::Arc;

    /// R-B7-F1 互锁：serve 分派面序 == `lingtai_dream::PASS_ORDER`——
    /// dream_tick 表驱动循环十臂记录序逐位恒等（空库 + 无 chat 的
    /// 安静轮：LLM 五级臂门内静默跳过、纯规则级零素材安静，十臂全
    /// 入臂即记录完整）。回退硬编码序（无记录）/ 臂缺失（名缺席）
    /// 即红；dream 侧改序本测试随 PASS_ORDER 动态跟随。
    #[tokio::test]
    async fn dream_dispatch_sequence_locked_to_pass_order() {
        let dir = tempfile::tempdir().unwrap();
        let lt = Arc::new(
            lingtai_memory::Lingtai::open_with_dims(
                dir.path(),
                lingtai_store::sqlite::DEFAULT_DIMS,
            )
            .unwrap(),
        );
        // 安静轮参数面：chat 双 None（LLM 五级门静默跳过）+ 扫描/
        // 开关全零（decay 两参 0 整级关、feedback floor 0 关、link
        // top_n 0 关、entity disabled、promote=false、profile=
        // false）——十臂逐名入臂即返回，零事件零写入零 LLM。
        let st = DreamLoop {
            lt: Arc::clone(&lt),
            chats: std::sync::Arc::new(std::sync::RwLock::new(super::DreamChats {
                main: None,
                small: None,
            })),
            default_user: "default".into(),
            audit_sample: 0,
            audit_on_write: true,
            upgrade_scan: 0,
            merge_scan: 0,
            decay_soft_days: 0,
            decay_hard_days: 0,
            decay_type_days: Default::default(),
            feedback_cfg: crate::DreamFeedbackCfg::default(),
            redact: true,
            profile: false,
            encode_prompt: None,
            link_top_n: 0,
            link_sim_floor: 0.35,
            entity_graph_enabled: false,
            promote: false,
            promote_scan: 0,
            promote_confidence_floor: 0.0,
            generalize_confidence_floor: 0.0,
            generalize_require_approval: false,
            promote_dedup_sim: 0.0,
            quality_sample: 0,
            auto_invalidate: false,
            audit_auto_confidence: None,
        };
        super::dispatch_lock::DISPATCH_SEQ.with(|seq| seq.borrow_mut().clear());
        dream_tick(st).await.unwrap();
        let recorded = super::dispatch_lock::DISPATCH_SEQ.with(|seq| seq.borrow().clone());
        assert_eq!(
            recorded,
            lingtai_dream::PASS_ORDER.to_vec(),
            "R-B7-F1：serve 分派序须与 PASS_ORDER 逐位恒等（记录：{recorded:?}）"
        );
    }
}
