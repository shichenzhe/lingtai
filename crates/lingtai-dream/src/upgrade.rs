//! 升级级（upgrade pass，brief）：跨场景 episodic → semantic 提议。
//!
//! 一轮流程（每轮开头先做**批准对账**：REST 批准端点保持
//! 纯状态翻转，批准后的联动归档收敛在此幂等对账，不走端点魔法）：
//!
//! 1. **对账**：扫 active 且 sources 含 `lt:e:` 指针的 semantic，逐指针取
//!    原件——承载行与原件**同 scope**（跨库指针是存量伪造行或聚类门前的
//!    历史提议，debug 级跳过）、仍 active 且 `type==episodic`（type 守卫：
//!    `lt:e:` 误指或
//!    类型被改的非 episodic 目标 warn 跳过不归档）则
//!    `set_status(Archived, "dream", "upgraded to <semantic_id>")`
//!    （门面调用，索引同步；旧行快照进版本链，可回滚）。
//!    本函数兼任同轮对账执行器（见 5）与**存量 pending 提议**（政策前
//!    落库）人工批准后的延迟对账口；已 archived/conflict 的原件不动——
//!    对账幂等，重入零副作用。
//! 2. **窗口**：[`StoreBackend::recent_active_episodic`]（无水位，每轮取
//!    最近 `scan` 条）；无 `lt:t:` 指针的 episodic 不参与升级（场景归属
//!    无从判定）；`lt:e:<id>` 已被同库记忆的 sources 引用者 skipped_dup
//!    （别库的引用——存量伪造行、跨库历史提议——不算）
//!    （提议同轮归档原件，原件退出 active 窗口天然不重提；人工驳回
//!    提议并翻回原件后指针仍在 sources——dup 滤除防重提，机器不覆盖
//!    人裁）。
//! 3. **聚类**（实现取简）：窗口成员**全部**有向量行 → 两两余弦
//!    超过 0.80 阈值即连边成连通簇（O(n²) 成对比较，n ≤ scan 窗口，后台
//!    轮次可接受）；任一缺向量（如未配置 embedding）→ 整批退化 BM25 交叉
//!    检索近似（互为批内 top-5 且分超低阈才连边——BM25 分值随语料漂移，
//!    阈值只作粗筛，等价与否由 LLM 兜底裁决）。**same-scope 聚类门**
//!    （same-scope 聚类根治跨租户成簇）：聚类按 scope 分桶——跨 scope
//!    （跨租户）成员永不成簇；断新增不溯往（存量 pending 历史 cross-scope
//!    提议不清理，人工批准面仍可处置）。
//! 4. **跨场景资格**：簇须跨 ≥2 个不同 session 的 transcript 指针（取每
//!    成员首个 `lt:t:` 指针解析 session；同 session 的相似簇是单场景
//!    重复，不升格——场景独立性）。
//! 5. **LLM 裁决** → upgrade=true：产出 semantic 提议（confidence 0.6
//!    遥测字段、scope=簇成员多数 scope——same-scope 聚类门后簇内恒同
//!    scope，多数裁定退化为直取该 scope；（spec §A1-2 升级侧）
//!    起继承簇成员的 **project 段**——成员带三段子 scope
//!    `personal:<owner>:<project>` 时提议落同 project 子 scope、多成员
//!    project 不一致取字典序最小（确定性）、全无则两段现状
//!    （[`proposal_scope`]）、sources=全部成员 `lt:e:<id>`）。
//!    **自动批准生效**（spec §B1，推翻「升级永不自动生效」）：
//!    提议直接 active + 逐条 `memories.approved` 审计事件（pipeline=
//!    "upgrade"）+ **同轮对账归档全部簇原件**（提议落库后重入 1 的幂等
//!    对账，报告 `reconciled_archived` 涵盖同轮即时归档）——「批准-归档
//!    绑定」铁则随批准自动化自然满足；人工面收窄至驳回（归档提议）与
//!    复活原件（回滚或恢复转移——归档行离开归档态的两个正门）。
//!
//! 失败分类沿编码级（encode.rs）：单簇失败（HTTP 4xx/5xx、JSON 解析/
//! 校验失败）→ 计数跳过；ChatClient 不可达（连接错误）→ 整轮 `Err`
//! （无水位，下轮重扫最近窗口）；`scan=0` → 全零报告（升级级整体关闭，
//! 含对账）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORIES_APPROVED;
use lingtai_search::index::MemFilter;
use lingtai_types::model::{Memory, MemoryStatus, MemoryType, NewEvent, NewMemory};
// 指针解析原语在 lingtai_types::pointer（入参 sources 切片）
use lingtai_search::vector::cosine;
use lingtai_types::pointer::transcript_id_of;

use crate::common::{is_unreachable, search_text, session_hint_of, strip_code_fence};

/// 升级级 system prompt（中文常量；输出形状 brief 指定，勿改动措辞）。
pub const UPGRADE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆升格器。给你一组来自不同会话的相似 episodic 记忆，判断它们是否在不同场景重复印证了同一条可长期复用的规则性经验。
只有跨场景重复出现才值得升格为 semantic：upgrade 取 true，并给出剥离单次场景的规则陈述；只在单一场景出现过时 upgrade 取 false。
输出：仅一个 JSON 对象 {\"upgrade\": true, \"title\": \"简短标题(<=20字)\", \"body\": \"一两句规则陈述，剥离单次场景\", \"tags\": [\"主题\"]}，无其他文字。";

/// 向量聚类相似边判据：余弦严格大于该阈值才连边。
const COSINE_THRESHOLD: f32 = 0.80;
/// BM25 退化路径（无向量）的互近邻参数：互为批内 top-N 且分超低阈才连边。
/// 阈值刻意取低——BM25 分值随语料规模/分词漂移，此处只作粗筛，等价与
/// 否由 LLM 兜底裁决。
const BM25_MUTUAL_TOP: usize = 5;
const BM25_MUTUAL_MIN_SCORE: f32 = 0.5;
/// 升级级单簇裁决的 max_tokens（一个裁决对象 + 标题/正文/标签）。
const UPGRADE_MAX_TOKENS: u32 = 1024;
/// 升级提议的固定 confidence（brief 指定 0.6）。（spec §B1）
/// 起为遥测字段——不做批准门，沿 0.6 标记升格产出置信档。
const PROPOSAL_CONFIDENCE: f64 = 0.6;
/// 对账归档 reason 前缀：`upgraded to <semantic_id>`（人工排查可 grep）。
const ARCHIVE_REASON_PREFIX: &str = "upgraded to ";
/// dream_state 升级级 false 簇的记忆键前缀：`ug:<簇成员 id 排序
/// 哈希>` → 值 = 剩余抑制轮数。LLM 判 false 的簇在成员集不变的后续
/// [`UPGRADE_FALSE_SUPPRESS_ROUNDS`] 轮内不重送（每轮递减，衰减到期重判
/// 一次并重新记账）；簇成员集变化（新增/归档）自然形成新键照常送裁。
const UPGRADE_FALSE_PREFIX: &str = "ug:";
/// false 簇的抑制轮数（N=10：模型/语料可能演进，衰减后允许重判一次）。
const UPGRADE_FALSE_SUPPRESS_ROUNDS: u64 = 10;

/// 升级级 false 簇的 dream_state 记忆键：成员 id 排序后以 `\n` 定界做
/// FNV-1a 64 哈希——跨进程/跨编译版本稳定（不依赖 std 哈希算法的不确定
/// 性），定界符防 id 拼接歧义。
pub fn upgrade_false_key(member_ids: &[&str]) -> String {
    let mut ids = member_ids.to_vec();
    ids.sort_unstable();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for id in ids {
        for b in id.bytes().chain(std::iter::once(b'\n')) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    format!("{UPGRADE_FALSE_PREFIX}{h:016x}")
}

/// 升级级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpgradeReport {
    /// 送 LLM 裁决的合格簇数（≥2 成员且跨 ≥2 session；单成员/同场景簇
    /// 不构成升级候选，不计入）。
    pub clusters_scanned: usize,
    pub proposals_created: usize,
    pub reconciled_archived: usize,
    pub skipped_dup: usize,
    pub skipped_llm_error: usize,
    pub skipped_parse_fail: usize,
    /// 敏感信息脱敏命中数：LLM 输入侧（簇成员
    /// title/body）+ 产出侧（提议 title/body）。
    pub redacted: usize,
}

/// LLM 裁决输出的形状（title/tags 可缺省；body 缺省容忍为空串——
/// upgrade=true 且 body 空/过短会落入校验失败，按解析失败计）。
#[derive(serde::Deserialize)]
struct RawProposal {
    upgrade: bool,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: String,
    #[serde(default)]
    tags: Vec<String>,
}

/// 单轮升级：对账 → 窗口聚类 → 跨场景资格 → LLM 裁决 → 自动批准生效的
/// active semantic 提议（+ 同轮对账归档簇原件，spec §B1）。返回
/// `Err` 仅当整轮不可达（连接错误）或底账读写失败——**无
/// 水位**（Err 后下一轮重扫最近窗口）。`scan=0` → 全零报告（升级级关闭，
/// 不对账、不落事件）。`redact`：true = 送 LLM 的簇成员
/// title/body 与产出的提议 title/body 双重过滤；false = 直通。
pub async fn upgrade_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    scan: usize,
    redact: bool,
) -> anyhow::Result<UpgradeReport> {
    let mut report = UpgradeReport::default();
    if scan == 0 {
        return Ok(report);
    }

    // 1. 批准对账：每轮开头幂等归档已批准 semantic 的原件
    report.reconciled_archived = reconcile_archived(&lt).await?;

    // 2. 窗口 + 参与资格滤除（无 lt:t: 指针不参与；已被同库 lt:e: 引用者 dup）
    let limit = u32::try_from(scan).unwrap_or(u32::MAX);
    let window = lt.store.recent_active_episodic(limit).await?;
    let mut candidates: Vec<Memory> = Vec::with_capacity(window.len());
    for m in &window {
        if transcript_id_of(&m.sources).is_none() {
            tracing::debug!(memory_id = %m.id,
                "dream upgrade: no transcript pointer behind sources; not eligible");
            continue;
        }
        if referenced_in_own_scope(&lt, m).await? {
            tracing::debug!(memory_id = %m.id,
                "dream upgrade: already referenced by a memory's sources in its own scope; skip");
            report.skipped_dup += 1;
            continue;
        }
        candidates.push(m.clone());
    }

    // 3. 聚类（向量余弦连通 / BM25 互近邻退化）
    let clusters = cluster_candidates(&lt, &candidates).await?;

    // 提议 semantic 的后台嵌入句柄（同 encode 级：add 后 spawn，
    // 批处理不串行等嵌入；失败仅 warn，缺行由 `lingtai embed` backfill 补齐）
    let rt = tokio::runtime::Handle::current();

    for cluster in &clusters {
        // 4. 跨场景资格：≥2 个不同 session 的 transcript 指针
        if !cross_scene(&lt, cluster).await? {
            tracing::debug!(members = ?cluster.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                "dream upgrade: cluster within a single scene; not eligible");
            continue;
        }
        // 成员集不变的簇在剩余抑制轮数内整簇
        // 剔除（不重送、不进计数、不落事件，每轮计数递减）；成员集变化
        // （新增/归档）自然形成新键照常送裁
        let ug_key = upgrade_false_key(&cluster.iter().map(|m| m.id.as_str()).collect::<Vec<_>>());
        if let Some(v) = lt.store.get_dream_state(&ug_key).await? {
            let remaining = v.trim().parse::<u64>().unwrap_or(0);
            if remaining > 0 {
                lt.store
                    .set_dream_state(&ug_key, &(remaining - 1).to_string())
                    .await?;
                tracing::debug!(key = %ug_key, remaining,
                    "dream upgrade: cluster memoized as upgrade=false; suppress this round");
                continue;
            }
        }
        report.clusters_scanned += 1;

        // 5. LLM 裁决（成员 title/body 足够判定等价；记忆正文有长度下限
        // 无上限，本层不截断——与 transcripts 的 24k 截断不同源）。
        // 输入侧脱敏：成员 title/body 送 LLM 前过滤
        let mut red_n = 0usize;
        let members_json: Vec<serde_json::Value> = cluster
            .iter()
            .map(|m| {
                let title = if redact {
                    m.title.as_deref().map(|t| {
                        let (out, n) = redact_text(t);
                        red_n += n;
                        out
                    })
                } else {
                    m.title.clone()
                };
                let body = if redact {
                    let (b, n) = redact_text(&m.body);
                    red_n += n;
                    b
                } else {
                    m.body.clone()
                };
                serde_json::json!({"title": title, "body": body})
            })
            .collect();
        report.redacted += red_n;
        let user = serde_json::json!({ "memories": members_json });
        let raw = match crate::common::complete_metered(
            chat,
            "upgrade",
            UPGRADE_SYSTEM_PROMPT,
            &user.to_string(),
            UPGRADE_MAX_TOKENS,
        )
        .await
        {
            Ok(raw) => raw,
            Err(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：Err 返回，调度层 warn 后下轮重扫窗口
                    anyhow::bail!(
                        "dream upgrade round aborted at cluster {:?}: chat unreachable: {e:#}",
                        cluster.iter().map(|m| m.id.clone()).collect::<Vec<_>>()
                    );
                }
                // HTTP 4xx/5xx 等该簇失败：计数跳过
                tracing::warn!(error = %e, "dream upgrade: chat call failed; skip cluster");
                report.skipped_llm_error += 1;
                continue;
            }
        };

        match build_proposal(cluster, &raw) {
            Ok(Some(mut m)) => {
                // 产出侧脱敏（双重过滤第二道网）：提议 title/body 入库前
                // 再过一遍（B 批①：标题同样可能回显凭据）
                if redact {
                    let (body, n) = redact_text(&m.body);
                    m.body = body;
                    report.redacted += n;
                    if let Some(t) = m.title.as_deref() {
                        let (title, n) = redact_text(t);
                        m.title = Some(title);
                        report.redacted += n;
                    }
                }
                let mem = lt.add(m).await?;
                // 自动批准审计事件（spec §B1）——升格提议直接 active
                // 生效，逐条照落 memories.approved（actor=dream，payload 带
                // pipeline/reason `auto:` 前缀，additive 区分人工批准；
                // 范式同 encode）。事件失败不阻断升级主链：warn 即可
                // （沿 dream 容错惯例，与 spawn 嵌入失败同款处置）
                if let Err(e) = lt
                    .append_event(NewEvent {
                        kind: EVENT_MEMORIES_APPROVED.to_string(),
                        actor: "dream".to_string(),
                        payload: serde_json::json!({
                            "memory_id": mem.id,
                            "pipeline": "upgrade",
                            "reason": "auto: upgrade",
                        }),
                    })
                    .await
                {
                    tracing::warn!(memory_id = %mem.id, error = %e,
                        "dream upgrade: append memories.approved failed; upgrade continues");
                }
                let lt_e = Arc::clone(&lt);
                let mid = mem.id.clone();
                rt.spawn(async move {
                    if let Err(e) = lt_e.embed_memory(&mid).await {
                        tracing::warn!(memory_id = %mid, error = %e,
                            "dream upgrade: spawned embed failed; backfill will cover");
                    }
                });
                tracing::debug!(semantic_id = %mem.id,
                    members = ?cluster.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
                    "dream upgrade: semantic proposal auto-approved (active)");
                report.proposals_created += 1;
            }
            // upgrade=false：LLM 判定不升格，本簇到此为止（已计入 scanned）
            // + 衰减记忆化：成员集不变则 N 轮内不重送
            Ok(None) => {
                lt.store
                    .set_dream_state(&ug_key, &UPGRADE_FALSE_SUPPRESS_ROUNDS.to_string())
                    .await?;
            }
            Err(e) => {
                tracing::warn!(error = %e,
                    "dream upgrade: LLM verdict not parseable or proposal invalid; skip cluster");
                report.skipped_parse_fail += 1;
            }
        }
    }

    // 同轮对账（spec §B1）——本轮提议即 active 生效，立即
    // 归档其指向的簇原件。复用 reconcile_archived 幂等全量扫描：轮首对账
    // 已清空全部到期项，此处重扫的增量恰为本轮新提议的原件（全量重扫与
    // 点对点归档行为等价，且天然容忍轮内并发改动、沿用 type 守卫
    // 与悬空指针处置）；存量 pending 提议不受影响（active 守卫跳过）。
    // 计数并入 reconciled_archived（报告涵盖同轮即时归档）
    if report.proposals_created > 0 {
        report.reconciled_archived += reconcile_archived(&lt).await?;
    }

    // 事件（空转轮不落；对账有动作的轮次照落）
    if report != UpgradeReport::default() {
        let payload = serde_json::json!({
            "clusters_scanned": report.clusters_scanned,
            "proposals_created": report.proposals_created,
            "reconciled_archived": report.reconciled_archived,
            "skipped_dup": report.skipped_dup,
            "skipped_llm_error": report.skipped_llm_error,
            "skipped_parse_fail": report.skipped_parse_fail,
            "redacted": report.redacted,
        });
        lt.append_event(NewEvent {
            kind: crate::EVENT_DREAM_UPGRADE.into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    }
    Ok(report)
}

/// 批准对账（幂等）：扫 active 且 sources 含 `lt:e:` 指针的
/// semantic，指针原件与承载行**同 scope**（跨库指针——存量伪造行、
/// 聚类门前的历史提议——不认）且仍 active、`type==episodic`（type 守卫：`lt:e:` 误指/
/// 类型被改的非 episodic 目标 warn 跳过——对账归档只针对 episodic 原件）
/// 则归档（reason `upgraded to <semantic_id>`，旧行自动快照进
/// memory_versions，可回滚）。（spec §B1 自动批准——推翻「升级永不自动生效」）
/// 起本函数身兼三职：① 轮首对账全部到期项（含**存量 pending 提议**——
/// 政策前落库，人工批准置 active 后由此延迟归档其原件；pending 非
/// active，守卫天然跳过、批准前原件不动）；② upgrade_pass 产出提议后
/// 的同轮对账重入（新提议的原件即时归档）；③ 人工批准面的兜底。原件
/// 已 archived/conflict/pending 或指针悬空 → 不动。全量拉一遍建
/// id→(status, type) 视图（个人规模；免去逐指针 get_memory 的 N 次往返
/// 与其 last_accessed_at 刷新副作用）。
async fn reconcile_archived(lt: &Lingtai) -> anyhow::Result<usize> {
    let all = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await?;
    let mut status_by_id: HashMap<String, (MemoryStatus, MemoryType, bool, String)> = all
        .iter()
        .map(|m| {
            (
                m.id.clone(),
                (m.status.clone(), m.type_.clone(), m.pinned, m.scope.clone()),
            )
        })
        .collect();
    let mut archived = 0usize;
    for sem in &all {
        if sem.type_ != MemoryType::Semantic || sem.status != MemoryStatus::Active {
            continue;
        }
        for src in &sem.sources {
            let Some(id) = src.strip_prefix("lt:e:").filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some((status, type_, pinned, target_scope)) = status_by_id.get(id) else {
                continue; // 指针悬空：幂等不动
            };
            if target_scope != &sem.scope {
                // 跨库指针（存量伪造行、聚类门前的历史提议）：归档只对同库
                // 原件生效。存量行稳态下每轮都会撞到——debug 级，不进告警面
                tracing::debug!(memory_id = %id, semantic_id = %sem.id,
                    target_scope = %target_scope, semantic_scope = %sem.scope,
                    "dream upgrade reconcile: lt:e: pointer crosses scope; skip archiving");
                continue;
            }
            if status != &MemoryStatus::Active {
                // 原件非 active（已归档/conflict/pending）：幂等不动
                continue;
            }
            if type_ != &MemoryType::Episodic {
                // lt:e: 误指 semantic 等非 episodic 目标
                // （或原件类型被改）→ warn 跳过不归档（归档语义只属
                // episodic 原件；归档一条 semantic 会丢失可独立复用规则）
                tracing::warn!(memory_id = %id, semantic_id = %sem.id,
                    type = %type_.as_str(),
                    "dream upgrade reconcile: lt:e: pointer target is not episodic; \
                     skip archiving");
                continue;
            }
            if *pinned {
                // 置顶原件是人定下的常驻记忆——不自动归档（处置同非 episodic 目标）。
                // 稳态下每个升级轮都会撞到：debug 级，不进告警面。
                tracing::debug!(memory_id = %id, semantic_id = %sem.id,
                    "dream upgrade reconcile: lt:e: pointer target is pinned; \
                     skip archiving");
                continue;
            }
            let reason = format!("{ARCHIVE_REASON_PREFIX}{}", sem.id);
            lt.set_status(id, MemoryStatus::Archived, "dream", &reason, None)
                .await?;
            status_by_id.insert(
                id.to_string(),
                (
                    MemoryStatus::Archived,
                    type_.clone(),
                    *pinned,
                    target_scope.clone(),
                ),
            );
            tracing::debug!(memory_id = %id, semantic_id = %sem.id,
                "dream upgrade reconcile: episodic original archived");
            archived += 1;
        }
    }
    Ok(archived)
}

/// `lt:e:<id>` 指针是否被**同库**行承载（参与资格判重）：跨库引用——
/// 存量伪造行、聚类门前的历史提议——不压制本库原件的升格资格；任意
/// 状态的承载行都算。
async fn referenced_in_own_scope(lt: &Lingtai, episodic: &Memory) -> anyhow::Result<bool> {
    Ok(lt
        .store
        .memories_by_source_prefix(&format!("lt:e:{}", episodic.id))
        .await?
        .iter()
        .any(|row| row.scope == episodic.scope))
}

/// 窗口聚类（实现取简）：
/// - **向量路径**：窗口成员全部有向量行 → 两两余弦 > [`COSINE_THRESHOLD`]
///   连通簇（O(n²) 成对比较，n = scan 窗口上限，后台轮次可接受；不做
///   混合聚类——任一缺向量即整批退化）；
/// - **BM25 退化路径**：每成员以 `title + 空行 + body` 为查询检索
///   active episodic，命中过滤回窗口成员、去掉自身后取前
///   [`BM25_MUTUAL_TOP`]，**互为** top-N 且分 > [`BM25_MUTUAL_MIN_SCORE`]
///   才连边（tantivy 序即分值降序，过滤后截前 N 保持 top-N 语义）。
///   查询语法解析失败的成员（正文含 `error:` 前缀/不成对引号等）按
///   孤立点单点跳过（warn），不上抛整轮。
/// - **same-scope 聚类门**（根治跨租户成簇）：候选生成层按
///   scope 分桶后桶内聚类——向量路径跨 scope 对不比较不连边，BM25 退化
///   top-N 只计同 scope 桶内命中（跨 scope 命中不占槽，与窗口外命中同
///   口径）；跨桶无边 → 连通分量（簇）组内恒同 scope，跨租户成员永不成
///   簇。单 scope 库（单用户部署）全对同 scope，逐字节不变。门在生成层
///   而非提议渲染层——渲染层过滤会让组残缺成假组。断新增不溯往：存量
///   pending 历史 cross-scope 提议不清理（人工批准面处置）。
///
/// 返回 ≥2 成员的连通簇（单成员无可印证对象，直接丢弃）；簇间按最早
/// 成员的窗口序、簇内按窗口序，结果确定。
async fn cluster_candidates(
    lt: &Lingtai,
    candidates: &[Memory],
) -> anyhow::Result<Vec<Vec<Memory>>> {
    let n = candidates.len();
    if n < 2 {
        return Ok(Vec::new());
    }

    let mut uf = UnionFind::new(n);
    let vectors = lt.store.get_all_vectors().await?;
    let vec_by_id: HashMap<&str, &[f32]> = vectors
        .iter()
        .map(|(id, _, v)| (id.as_str(), v.as_slice()))
        .collect();

    if candidates
        .iter()
        .all(|m| vec_by_id.contains_key(m.id.as_str()))
    {
        // 向量路径：全批有向量 → 余弦连通（same-scope 门：跨 scope 对不
        // 比较不连边——等价于先按 scope 分桶再桶内 all-pairs）
        for i in 0..n {
            for j in (i + 1)..n {
                if candidates[i].scope != candidates[j].scope {
                    continue; // same-scope 聚类门：跨租户成员永不成簇
                }
                let (a, b) = (
                    vec_by_id[candidates[i].id.as_str()],
                    vec_by_id[candidates[j].id.as_str()],
                );
                if cosine(a, b) > COSINE_THRESHOLD {
                    uf.union(i, j);
                }
            }
        }
    } else {
        // BM25 退化：互为批内 top-N 且分超低阈才连边
        let index_of: HashMap<&str, usize> = candidates
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.as_str(), i))
            .collect();
        let filter = MemFilter {
            type_: Some(vec![MemoryType::Episodic]),
            status: Some(MemoryStatus::Active),
            scope: None,
            not_type: None,
            not_scope: None,
            // dream 相似检索语义固化（无 tags 过滤面）
            tags: None,
            time: None,
            // （快审改口）：bm25_search 路径不消费 include_expired
            // （索引检索不载元数据——dream 面天然含过期行 = 治理全量，
            // 「提炼层长」共识；不设字段免误导），缺省 false 即本义。
            include_expired: false,
            // dream 相似检索 = 当前有效面（历史回看是检索 wire 的事）
            historical: false,
        };
        let mut tops: Vec<Vec<(usize, f32)>> = Vec::with_capacity(n);
        for m in candidates {
            // 检索量取全窗：先过滤回批内再截前 N，窗口外命中不占 top-N 槽。
            // 单成员查询 Err → 该成员按孤立点处理（空 top → 不进交叉对、
            // 独簇被丢弃），**不上抛整轮**——坏文本常驻最近窗口（无水位），
            // 上抛会让升级级每 tick 持续失败、提议全停（fix Important-1：
            // 单点跳过，非连接/底账错误不整轮 Err）。DSL 炸类
            // （`error:` 前缀/不成对引号等）已在 [`Lingtai::bm25_search`]
            // 入口 lenient 挽救根治，本 Err 路只剩真 IO/引擎错误。
            // 走 async 通道形态（pg_search 形态下同步契约口为空
            // tantivy——dream 的检索语义须路由引擎内置通道；sqlite/逃生舱
            // 下与同步口逐字节一致）
            let hits = match lt.bm25_search(&search_text(m), &filter, n).await {
                Ok(hits) => hits,
                Err(e) => {
                    tracing::warn!(memory_id = %m.id, error = %e,
                        "dream upgrade: bm25 fallback search failed on member text; \
                         treating member as isolated for this round");
                    tops.push(Vec::new());
                    continue;
                }
            };
            let mut top: Vec<(usize, f32)> = hits
                .into_iter()
                .filter(|h| h.id != m.id)
                .filter_map(|h| index_of.get(h.id.as_str()).map(|&j| (j, h.score)))
                // same-scope 聚类门：top-N 只计同 scope 桶内命中
                //（跨 scope 命中不占槽——与窗口外命中同口径，过滤在截断前）
                .filter(|&(j, _)| candidates[j].scope == m.scope)
                .take(BM25_MUTUAL_TOP)
                .collect();
            top.retain(|&(_, s)| s > BM25_MUTUAL_MIN_SCORE);
            tops.push(top);
        }
        // 互近邻：i 的 top 里有 j 且 j 的 top 里有 i（top 已按分值降序）
        for (i, top) in tops.iter().enumerate() {
            for &(j, _) in top {
                if i < j && tops[j].iter().any(|&(k, _)| k == i) {
                    uf.union(i, j);
                }
            }
        }
    }

    // 连通分量收集：union 恒把大根挂小根 → 根 = 簇内最早成员，升序扫即得
    // 确定的簇间/簇内窗口序
    let mut clusters: Vec<Vec<Memory>> = Vec::new();
    let mut cluster_of_root: HashMap<usize, usize> = HashMap::new();
    for (i, m) in candidates.iter().enumerate() {
        let r = uf.find(i);
        if r == i {
            cluster_of_root.insert(i, clusters.len());
            clusters.push(Vec::new());
        }
        let ci = cluster_of_root[&r];
        clusters[ci].push(m.clone());
    }
    clusters.retain(|c| c.len() >= 2);
    Ok(clusters)
}

/// 簇是否跨 ≥2 个不同 session（场景独立性）：取每成员首个 `lt:t:` 指针
/// 解析 transcript 的 session_id（encode 产物每条恰一个指针，实现取简
/// 不聚合多指针）。指针悬空视作该成员无场景证据。（spec §12.10-3）
/// 起新格式 source 内容寻址（`lt:t:<machine>:<session_id>:<hash16>`）：
/// session 直取指针段（[`session_hint_of`]——回表只能拿到该会话最新行，
/// session 归属无需回表）；旧格式仍按 id 回表。
async fn cross_scene(lt: &Lingtai, cluster: &[Memory]) -> anyhow::Result<bool> {
    let mut sessions: HashSet<String> = HashSet::new();
    for m in cluster {
        if let Some(session) = session_hint_of(m) {
            sessions.insert(session);
            continue;
        }
        let Some(id) = transcript_id_of(&m.sources) else {
            continue;
        };
        if let Some(t) = lt.store.get_transcript(&id).await? {
            sessions.insert(t.session_id);
        }
    }
    Ok(sessions.len() >= 2)
}

/// 解析 LLM 裁决并构造提议：`upgrade=false` → `Ok(None)`（本簇不升格）；
/// 坏 JSON / `upgrade=true` 但校验失败（semantic body ≥10 字等，与编码级
/// "条目校验失败按解析失败计"同口径）→ `Err`（skipped_parse_fail）。
fn build_proposal(cluster: &[Memory], raw: &str) -> anyhow::Result<Option<NewMemory>> {
    let p: RawProposal = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not an upgrade verdict JSON object")?;
    if !p.upgrade {
        return Ok(None);
    }
    let m = NewMemory {
        type_: MemoryType::Semantic,
        // （spec §A1-2 升级侧）：提议 scope 继承簇成员 project 段
        scope: proposal_scope(cluster),
        title: p
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        body: p.body.trim().to_string(),
        confidence: PROPOSAL_CONFIDENCE,
        // 政策——upgrade 自动生效（spec §B1）
        status: MemoryStatus::Active,
        tags: p.tags,
        sources: cluster.iter().map(|m| format!("lt:e:{}", m.id)).collect(),
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        // 发生时间 = 簇成员最早的一个（读出面恒有值，定宽串字典序 = 时间序）
        occurred_at: cluster
            .iter()
            .map(|m| m.occurred_at.as_str())
            .min()
            .map(str::to_string),
        pinned: None,
    };
    m.validate()
        .context("LLM upgrade proposal failed validation")?;
    Ok(Some(m))
}

/// 簇成员多数 scope（并列取窗口序先出现者——窗口排序确定，结果确定）。
/// same-scope 聚类门根治跨租户成簇后，`cluster_candidates`
/// 产出的簇组内恒同 scope——本裁定在升级链路上退化为直取该 scope；
/// 保留多数实现作为 `build_proposal` 的确定性兜底（门在候选生成层，
/// 本函数自身不设防，直调仍按多数裁定）。
fn majority_scope(cluster: &[Memory]) -> String {
    // (scope → (count, first_idx))
    let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
    for (i, m) in cluster.iter().enumerate() {
        counts.entry(m.scope.as_str()).or_insert((0, i)).0 += 1;
    }
    counts
        .into_iter()
        // count 大者胜；并列 first_idx 小者胜（窗口序先出现）
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then_with(|| b.1.1.cmp(&a.1.1)))
        .map(|(s, _)| s.to_string())
        .expect("cluster has at least one member")
}

/// （spec §A1-2 升级侧）提议 scope 构造——继承簇成员的
/// **project 段**。spec 字面「upgrade prompt 判 project」不可执行：upgrade
/// 的输入是记忆簇（成员 title/body）而非 transcript 上下文，LLM 无从判
/// 项目——继承簇成员（episodic 原件）scope 的第三段（`split(':').nth(2)`，
/// 与 encode 产侧 [`crate::encode`] 的三段约定同一抽取口径）语义干净：
/// - 任一成员带 project 段 → 提议落同 project 子 scope；多成员 project
///   不一致取**字典序最小**（确定性——同簇裁决结果不随成员序/迭代序漂移；
///   same-scope 聚类门后 `cluster_candidates` 产出的簇内恒同 scope，
///   不一致仅直调可构造，本分支与 [`majority_scope`] 同款不设防确定性
///   兜底）。base 取多数 scope 的前两段（owner 段）；
/// - 成员全无 project 段 → 沿现状两段（[`majority_scope`] 直取，零漂移）。
fn proposal_scope(cluster: &[Memory]) -> String {
    let majority = majority_scope(cluster);
    // project 候选：成员 scope 第三段（空段视作无——`personal:hjx:` 的尾段
    // 不构成 project）
    let mut projects: Vec<&str> = cluster
        .iter()
        .filter_map(|m| m.scope.split(':').nth(2))
        .filter(|p| !p.is_empty())
        .collect();
    if projects.is_empty() {
        return majority;
    }
    // 字典序最小（确定性；sort_unstable 对 &str 无稳定性顾虑——取最小值
    // 与重复无关）
    projects.sort_unstable();
    // base = 多数 scope 的前两段（owner 段），与选定 project 拼回三段。
    // 畸形 4+ 段输入（REST 可直接构造 `personal:a:p:x`，encode 永不产出——
    // valid_project 拒含冒号的 project 段，产侧至多三段）在此截断到两段
    // base 再拼回三段：防御路径，第四段及以后静默丢弃（4+ 段无既有语义，
    // 与 gen 的 nth(2) 取段、反解的首段口径同为「按三段约定收窄」）。
    // 交互：提议与 4+ 段原件不同 scope，批准对账 / 判重的精确相等两头都
    // 不过——原件不被归档、同簇每轮重提。窄边缘，处置等裁定——见规格
    // `2026-12-19-lt-consumer-scope-guard` §七 第 7 条。
    let base = majority.split(':').take(2).collect::<Vec<_>>().join(":");
    format!("{base}:{}", projects[0])
}

/// 极简并查集（union 恒把大根挂小根 → 根 = 连通分量最小索引，簇序确定）。
struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            // 路径减半：足够（窗口 ≤ scan，无需按秩）
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        if ra < rb {
            self.parent[rb] = ra;
        } else {
            self.parent[ra] = rb;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(scope: &str, id: &str) -> Memory {
        Memory {
            id: id.into(),
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: Some("t".into()),
            body: "正文内容".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:t:mac-1:2026-11-15:01jdz0aaaaaaaaaaaaaaaaaaaaaa".into()],
            created_at: "2026-11-15T00:00:00.000000000Z".into(),
            modified_at: "2026-11-15T00:00:00.000000000Z".into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: "2026-11-15T00:00:00.000000000Z".into(),
            pinned: false,
        }
    }

    #[test]
    fn system_prompt_constant_locked() {
        // 常量关键措辞抽样锁定（输出形状 brief 指定）
        assert!(UPGRADE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆升格器"));
        assert!(UPGRADE_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(UPGRADE_SYSTEM_PROMPT.contains(r#""upgrade": true"#));
        assert!(UPGRADE_SYSTEM_PROMPT.contains("剥离单次场景"));
        assert!(UPGRADE_SYSTEM_PROMPT.contains(r#""tags": ["主题"]"#));
    }

    #[test]
    fn build_proposal_accepts_true_and_constructs_sources() {
        let cluster = vec![mem("personal:hjx", "01a"), mem("personal:hjx", "01b")];
        let m = build_proposal(
            &cluster,
            r#"{"upgrade":true,"title":"连接池规则","body":"数据库连接耗尽时部署 pgbouncer 缓解。","tags":["运维"]}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(m.type_, MemoryType::Semantic);
        // M30: 政策——upgrade 自动生效（spec §B1，推翻 M5）
        assert_eq!(m.status, MemoryStatus::Active);
        assert_eq!(m.confidence, 0.6);
        assert_eq!(m.scope, "personal:hjx");
        assert_eq!(m.title.as_deref(), Some("连接池规则"));
        assert_eq!(
            m.sources,
            vec!["lt:e:01a".to_string(), "lt:e:01b".to_string()]
        );
        assert!(m.validate().is_ok());

        // 围栏 + 前后闲聊（复用编码级提取法）同样解析
        let fenced = build_proposal(
            &cluster,
            "结论：\n```json\n{\"upgrade\":true,\"body\":\"规则正文足够十个字符以上。\"}\n```\n完毕。",
        )
        .unwrap()
        .unwrap();
        assert_eq!(fenced.title, None);
        assert!(fenced.tags.is_empty());

        // upgrade=false → Ok(None)
        assert!(
            build_proposal(&cluster, r#"{"upgrade":false}"#)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn build_proposal_rejects_bad_json_and_short_body() {
        let cluster = vec![mem("personal:hjx", "01a"), mem("personal:hjx", "01b")];
        let e = build_proposal(&cluster, "not json").unwrap_err();
        assert!(
            e.to_string().contains("not an upgrade verdict JSON object"),
            "{e:#}"
        );
        // upgrade=true 但 body 过短（semantic ≥10 字校验）→ 解析失败计
        let e = build_proposal(&cluster, r#"{"upgrade":true,"body":"太短"}"#).unwrap_err();
        assert!(e.to_string().contains("validation"), "{e:#}");
        // 缺 upgrade 键（畸形输出）→ 解析失败
        assert!(build_proposal(&cluster, r#"{"title":"x"}"#).is_err());
    }

    /// 发生时间取簇成员最早的一个（升格产物 = 多条场景记忆的去场景
    /// 结论，讲的是最早那次起就成立的事）。
    #[test]
    fn build_proposal_occurred_at_takes_earliest_member() {
        let mut cluster = vec![
            mem("personal:hjx", "01a"),
            mem("personal:hjx", "01b"),
            mem("personal:hjx", "01c"),
        ];
        cluster[0].occurred_at = "2026-05-02T00:00:00.000000000Z".into();
        cluster[1].occurred_at = "2026-05-01T00:00:00.000000000Z".into();
        cluster[2].occurred_at = "2026-05-03T00:00:00.000000000Z".into();
        let m = build_proposal(
            &cluster,
            r#"{"upgrade":true,"body":"数据库连接耗尽时部署 pgbouncer 缓解。"}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            m.occurred_at.as_deref(),
            Some("2026-05-01T00:00:00.000000000Z"),
            "取簇内最早"
        );
    }

    #[test]
    fn majority_scope_takes_majority_then_first_seen() {
        let cluster = vec![
            mem("personal:hjx", "01a"),
            mem("team:eng", "01b"),
            mem("personal:hjx", "01c"),
        ];
        assert_eq!(majority_scope(&cluster), "personal:hjx");

        // 并列（2:2）→ 窗口序先出现者
        let tie = vec![
            mem("team:eng", "01a"),
            mem("personal:hjx", "01b"),
            mem("team:eng", "01c"),
            mem("personal:hjx", "01d"),
        ];
        assert_eq!(majority_scope(&tie), "team:eng");
    }

    /// （M32，spec §A1-2 升级侧 / R-M32-3）簇成员带子 scope → 提议继承：
    /// `personal:<owner>:<project>` 簇的 semantic 提议落同 project 三段子
    /// scope（不丢 project 段回落两段）。
    #[test]
    fn build_proposal_inherits_cluster_project_sub_scope() {
        let cluster = vec![
            mem("personal:hjx:lingtai", "01a"),
            mem("personal:hjx:lingtai", "01b"),
        ];
        let m = build_proposal(
            &cluster,
            r#"{"upgrade":true,"title":"连接池规则","body":"数据库连接耗尽时部署 pgbouncer 连接池中间件缓解。"}"#,
        )
        .unwrap()
        .unwrap();
        // M32: upgrade 继承簇成员 project 段（R-M32-3——upgrade 输入是记忆
        // 簇非 transcript 上下文，spec 字面「upgrade prompt 判 project」不可
        // 执行，继承语义干净）
        assert_eq!(m.scope, "personal:hjx:lingtai");
    }

    /// （M32）混合 project → 字典序最小（确定性）：同簇成员 project 不一致
    /// （仅直调可构造——M22 same-scope 聚类门后 `cluster_candidates` 产出的
    /// 簇内恒同 scope；本规则是 `build_proposal` 的确定性兜底，与
    /// `majority_scope` 同款不设防）时提议落字典序最小的 project 子 scope，
    /// 结果与成员序无关。
    #[test]
    fn build_proposal_mixed_projects_takes_lexicographic_min() {
        let verdict =
            r#"{"upgrade":true,"body":"数据库连接耗尽时部署 pgbouncer 连接池中间件缓解。"}"#;
        let forward = vec![
            mem("personal:hjx:beta", "01a"),
            mem("personal:hjx:alpha", "01b"),
            mem("personal:hjx", "01c"),
        ];
        // M32: 混合 project 取字典序最小（alpha < beta）
        let a = build_proposal(&forward, verdict).unwrap().unwrap();
        assert_eq!(a.scope, "personal:hjx:alpha");

        // 确定性：与成员（窗口）序无关——字典序最小不随输入序漂移
        let mut reversed = forward.clone();
        reversed.reverse();
        let b = build_proposal(&reversed, verdict).unwrap().unwrap();
        assert_eq!(b.scope, "personal:hjx:alpha");
    }

    /// （M32）成员全无 project 段 → 沿现状两段（多数 scope，M22 门后退化为
    /// 直取；零漂移——存量部署与既有测试行为不变）。
    #[test]
    fn build_proposal_without_project_keeps_two_segment_scope() {
        let cluster = vec![mem("personal:hjx", "01a"), mem("personal:hjx", "01b")];
        let m = build_proposal(
            &cluster,
            r#"{"upgrade":true,"body":"数据库连接耗尽时部署 pgbouncer 连接池中间件缓解。"}"#,
        )
        .unwrap()
        .unwrap();
        // M32: 无 project 段零漂移（两段现状）
        assert_eq!(m.scope, "personal:hjx");
    }

    #[test]
    fn union_find_roots_at_smallest_index() {
        let mut uf = UnionFind::new(5);
        uf.union(3, 4);
        uf.union(0, 3);
        uf.union(1, 2);
        assert_eq!(uf.find(4), 0, "大根挂小根 → 根 = 分量最小索引");
        assert_eq!(uf.find(3), 0);
        assert_eq!(uf.find(2), 1);
        assert_eq!(uf.find(1), 1);
        assert_eq!(uf.find(0), 0);
    }

    #[test]
    fn upgrade_false_key_is_member_set_hash() {
        // 成员集决定键：与传入序无关（内部排序）、增删成员即换键
        let k1 = upgrade_false_key(&["01b", "01a"]);
        assert_eq!(upgrade_false_key(&["01a", "01b"]), k1);
        assert!(k1.starts_with("ug:"));
        assert_ne!(upgrade_false_key(&["01a", "01b", "01c"]), k1);
        assert_ne!(upgrade_false_key(&["01a"]), k1);
        // 同一成员集跨调用稳定（FNV-1a 定参，不随进程/编译版本漂移）
        assert_eq!(upgrade_false_key(&["01a", "01b"]), k1);
    }
}
