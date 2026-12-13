//! 链接级（link pass，spec §12.17）：水位驱动的
//! memory↔memory 无向边生产——**两阶段**（候选纯规则 + LLM 确认降级链）。
//!
//! 一轮流程（逐 owner 同构，沿既有逐 owner 水位模式）：
//!
//! 1. **owners 集** = memories 中 `personal:` 前缀持有者经
//!    [`crate::common::owner_of_scope_str`] 逆映射（profile pass 同款先例
//!    ——链接级的输入是**记忆**不是 transcripts，故不并
//!    `transcript_owners()`；只有手工记忆/画像件而无 transcripts 的库
//!    持有者同样产边）。映射以 [`DEFAULT_OWNER`] 为锚：scope
//!    `personal:<X>` ↔ owner `X` 恒等双射——本 pass 签名（brief 冻结）
//!    不携带 `default_user`，而 `lk:` 水位键族是本 pass 私有命名空间
//!    （无跨 pass 耦合、无旧键迁移），恒等映射保证任意 default_user
//!    配置下逐 scope 隔离不串水位。
//! 2. **候选（纯规则，无 LLM）**：对水位后新记忆（本人 scope、任意状态、
//!    `created_at > 水位`）逐条 [`StoreBackend::knn`] top `top_n`（缺省
//!    8），取余弦 ≥ `sim_floor`（缺省 0.35）的本人 scope 可见
//!    （active|pending——conflict/archived 死行不成候选，「浮现
//!    由谓词把门」的产边侧对应物）邻居。候选必须便宜且确定。
//! 3. **确认（LLM 增强）**：`chat` 在场时候选对分块（≤24k chars/块）
//!    送 LLM 批判——prompt 给候选对 id+title+body（脱敏 + 截断），要求
//!    与候选序对位的 JSON 数组 `{"related","weight","reason"}`；**强校验
//!    清洗**（清洗纪律）：逐条目解析，非法值（缺 related/weight 越界
//!    (0,1]/类型错）剔除不整体失败——被剔条目与整块坏输出（HTTP 4xx/5xx
//!    /坏 JSON）的候选**降级规则边**（与 chat 缺席同链：候选是边的
//!    事实源，LLM 只精化 weight/reason）；ChatClient 整轮不可达（连接
//!    错误含 DNS）→ `Err` 返回（水位不动，下轮重试同窗）。
//! 4. **降级铁则**：chat 缺席 → 全部候选产规则边（weight 恒 0.5、reason
//!    恒 `rule:knn`，不报错）；embedder 缺席 → **pass 整体 skip**
//!    （无候选源；报告记 `skipped_reason = "no embedder"`，零写入零
//!    报错，单次 warn 不刷屏）；`top_n = 0` → 关闭链接级（全零报告零
//!    写入——水位不消费，重新启用不丢存量）。
//! 5. **写入**：确认/降级边经 [`canonical_edge`] 归一后
//!    [`StoreBackend::replace_edges`] 逐种子写——**触达端全换语义**
//!    （裁定①：canonical 序下 A 的边分散两列，DELETE 谓词
//!    src OR dst）：对种子 A 产边即 A 的邻居集整体重产；同轮多种子时
//!    后扫端点的判定覆盖先扫端（most-recent-scan wins，knn 不对称下的
//!    接受语义）。拒绝对不产边；零候选种子不触 replace（无邻居集可换，
//!    也不抹掉同轮对端已产的边）。跨 scope 候选（knn 已下推 scope，
//!    理论不出）按防御层跳过计数（warn）不报错。
//! 6. **水位（`lk:o:<owner>` 新键族，首扫全量）**：值 = 处理窗内本人记忆
//!    最大 created_at（RFC3339 定长串字典序即时间序，与既有水位一致）。
//!    **无向量屏障（既有纪律的 created_at 域适配）**：无向量的新
//!    记忆（encode 同 tick spawn 嵌入的竞态窗 / 待 backfill 行）是未处理
//!    行——水位只推到首个屏障**前**；屏障行与其后的行下一轮重扫（向量
//!    落库即补产边），不变式「水位 X ⟹ 无未处理本人记忆 created_at
//!    ≤ X」严格保持（无向量 = 未处理 ⟹ 恒 > 水位）。屏障消失前屏障后
//!    的已处理行每轮重扫（裁定的回退代价同款：正确性优先，
//!    个人规模可承受）；per-scope 扫描无跨 owner 行墙，「零本人行推窗
//!    尾」的饥饿面结构性不存在（空新集 = 稳态安静，水位不动）。
//! 7. **事件** `dream.link` 逐 owner 一条（非全零轮才落；payload 带
//!    owner + 四计数，additive 键——capture/append 既有形态）。stats
//!    聚合面零触碰（/api/stats dream 五键冻结）。

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_store::backend::{KnnFilter, NewEdge};
use lingtai_types::model::{Memory, MemoryStatus, NewEvent};

use crate::common::{
    DEFAULT_OWNER, is_unreachable, owner_of_scope_str, scope_of_owner, strip_code_fence,
    truncate_chars,
};

/// 链接级 system prompt（中文常量；输出形状 spec §12.17 指定——与候选
/// 序对位的 JSON 数组，逐元素 related/weight/reason）。
pub const LINK_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆关联器。给你一批候选记忆对（每对一条新记忆与它的近邻），判断两条记忆是否语义相关——相关即检索时值得互相带出。
确属相关取 related true，并给 0 到 1 之间（可取 1）的关联强度 weight 与一句话依据；不相关取 related false。
输出：仅一个 JSON 数组，每元素回显该候选对的 idx 并给判定：{\"idx\": 0, \"related\": true, \"weight\": 0.8, \"reason\": \"一句话依据\"}——idx 必须与输入候选对的 idx 一致，无 idx 的元素将被丢弃。无其他文字。";

/// 降级规则边的固定 reason（产边依据可审计——规则候选来源）。
const RULE_REASON: &str = "rule:knn";

/// 降级规则边的固定 weight。
const RULE_WEIGHT: f64 = 0.5;

/// 链接级单块确认调用的 max_tokens（数组输出上限，编码级同额）。
const LINK_MAX_TOKENS: u32 = 4096;

/// 单块 user payload 的字符预算（编码/画像级同额 24k）。
const MAX_CHUNK_CHARS: usize = 24_000;

/// 候选对成员字段的截断上限（chars，按字符边界）：title 120 / body 480
/// ——单对预算 ~1.2k chars，24k 块预算下每块数十对。
const MAX_TITLE_CHARS: usize = 120;
const MAX_BODY_CHARS: usize = 480;

/// LLM reason 落边的截断上限（防无界长文入边表）。
const MAX_REASON_CHARS: usize = 500;

/// LLM 确认边 reason 缺省（related=true 而 reason 空/缺失时的落款）。
const LLM_REASON_DEFAULT: &str = "llm:link";

/// dream_state 水位键（逐 owner 命名空间沿既有模式）：
/// `lk:o:<owner>` → 值 = 该 owner 处理窗内本人记忆最大 created_at
/// （首扫缺省 = 全量候选；无旧键迁移——本键族 link pass 私有）。
pub fn link_memo_key(owner: &str) -> String {
    format!("lk:o:{owner}")
}

/// 链接级一轮报告（聚合 = 各 owner 之和；`skipped_reason` 仅整轮 skip
/// 态非 None——"no embedder"）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinkReport {
    /// 本轮实际进入处理的 owner 数（owners 集大小）。
    pub owners: usize,
    /// 阶段一产出的候选对数（规则 knn、分阈与 scope 防御后）。
    pub candidates: u64,
    /// LLM 判相关并落边的对数。
    pub confirmed: u64,
    /// LLM 判不相关的对数（不产边）。
    pub rejected: u64,
    /// 降级规则边对数（chat 缺席 / 块失败 / 条目非法清洗剔除）。
    pub rule_fallback: u64,
    /// 整轮 skip 原因（目前唯一取值 "no embedder"）；正常轮 None。
    pub skipped_reason: Option<String>,
}

/// 单 owner 一轮的计数（聚合进 [`LinkReport`]）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct OwnerRep {
    candidates: u64,
    confirmed: u64,
    rejected: u64,
    rule_fallback: u64,
}

/// LLM 确认的单条判定（解析清洗后的受控形态）。
#[derive(Debug, Clone, PartialEq)]
enum Verdict {
    /// related=true 且 weight ∈ (0,1]：落 LLM weight/reason 边。
    Confirmed(f64, String),
    /// related=false：不产边。
    Rejected,
}

/// 一条候选对（种子 → 近邻，`score` = 余弦）。
struct Cand<'a> {
    seed: &'a Memory,
    neighbor: &'a Memory,
}

/// 单轮链接）：owners 集各自「扫新 → knn 候选 → LLM 确认或
/// 降级 → 逐种子全换写边 → 推进本人水位并落本人事件」。返回**聚合报告**
/// （各 owner 计数之和）；返回 `Err` 仅当 ChatClient 整轮不可达（连接
/// 错误——含尚未处理的后续 owner，水位不动，下轮重试同窗）或底账读写
/// 失败。降级铁则：`top_n = 0` 关闭链接级（全零报告零写入）；无 embedder
/// 整体 skip（`skipped_reason = "no embedder"`，零写入零报错）；chat
/// 缺席候选全部降级规则边（weight 恒 0.5、reason 恒 `rule:knn`）。
pub async fn link_pass(
    lt: Arc<Lingtai>,
    chat: Option<ChatClient>,
    top_n: usize,
    sim_floor: f64,
) -> anyhow::Result<LinkReport> {
    let mut total = LinkReport::default();
    if top_n == 0 {
        // 0 = 关闭链接级（audit_sample=0 同语义）：不消费水位——重新
        // 启用后从上次水位续扫，不丢存量
        return Ok(total);
    }
    if !lt.has_embedder() {
        // 降级铁则：无 embedder = 无候选源 → 整体 skip。
        // 稳态安静：单次 warn（进程生命周期），后续轮零日志零写入。
        warn_no_embedder_once();
        total.skipped_reason = Some("no embedder".into());
        return Ok(total);
    }

    // owners 集 + 全量记忆/向量快照（个人规模全表拉取，profile/merge
    // 先例）：owners = personal 持有者逆映射（映射锚见模块文档）
    let mut owners: BTreeSet<String> = BTreeSet::new();
    let mut mem_by_id: HashMap<String, Memory> = HashMap::new();
    for m in lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await?
    {
        if let Some(owner) = owner_of_scope_str(&m.scope, DEFAULT_OWNER) {
            owners.insert(owner);
        }
        mem_by_id.insert(m.id.clone(), m);
    }
    let vectors = lt.store.get_all_vectors().await?;
    let vec_by_id: HashMap<&str, &[f32]> = vectors
        .iter()
        .map(|(id, _, v)| (id.as_str(), v.as_slice()))
        .collect();

    for owner in &owners {
        let rep = link_owner(
            &lt,
            chat.as_ref(),
            owner,
            top_n,
            sim_floor,
            &mem_by_id,
            &vec_by_id,
        )
        .await?;
        total.owners += 1;
        total.candidates += rep.candidates;
        total.confirmed += rep.confirmed;
        total.rejected += rep.rejected;
        total.rule_fallback += rep.rule_fallback;
    }
    Ok(total)
}

/// 无 embedder 的单次 warn（进程生命周期只提示一次，与 encode 的
/// warn_no_owners_once 同风格——稳态不刷屏）。
fn warn_no_embedder_once() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            "dream link 空转：未配置 llm.embedding（无候选源，整体 skip；\
             单次提示，配置后下一轮自动生效）"
        );
    }
}

/// 候选接受判定（纯函数，防御层单测锚点）：邻居与种子同 scope 才成候选
/// ——knn 已带 scope 下推（理论不出跨 scope），本判定是写入前的第二道
/// 防线（租户口径）。
fn candidate_in_scope(seed: &Memory, neighbor: &Memory) -> bool {
    seed.scope == neighbor.scope
}

/// 单 owner 一轮链接（[`link_pass`] 的逐 owner 内核）：本人水位读取 →
/// 新记忆（任意状态、created_at > 水位）扫候选 → LLM 确认或降级 →
/// 逐种子 replace_edges 全换写 → 屏障规则推进水位 → 落本人事件。
/// 空新集 = 稳态安静（零候选零事件零 LLM，水位不动）。
async fn link_owner(
    lt: &Arc<Lingtai>,
    chat: Option<&ChatClient>,
    owner: &str,
    top_n: usize,
    sim_floor: f64,
    mem_by_id: &HashMap<String, Memory>,
    vec_by_id: &HashMap<&str, &[f32]>,
) -> anyhow::Result<OwnerRep> {
    let mut report = OwnerRep::default();
    let scope = scope_of_owner(owner, DEFAULT_OWNER);
    let wm_key = link_memo_key(owner);
    let wm = lt.store.get_dream_state(&wm_key).await?;

    // 新记忆 = 本人 scope、任意状态（水位不变式覆盖全部行——conflict/
    // pending 也是「已处理」）、created_at > 水位；created_at ASC + id
    // 确定序（水位推进与写入顺序确定）
    let mut seeds: Vec<&Memory> = mem_by_id
        .values()
        .filter(|m| m.scope == scope && wm.as_deref().is_none_or(|w| m.created_at.as_str() > w))
        .collect();
    if seeds.is_empty() {
        // 稳态安静（同款）：无新记忆 → 零重送零事件；per-scope 扫描无
        // 跨 owner 行墙，无「零本人行推窗尾」饥饿面（既有纪律的
        // 域适配结论，见模块文档）
        return Ok(report);
    }
    seeds.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));

    // ---- 阶段一：候选（纯规则，无 LLM）----
    let knn_filter = KnnFilter {
        type_: None,
        scope: Some(vec![scope.clone()]),
        statuses: vec![MemoryStatus::Active, MemoryStatus::Pending],
    };
    let mut cands: Vec<Cand<'_>> = Vec::new();
    for seed in &seeds {
        let Some(v) = vec_by_id.get(seed.id.as_str()) else {
            // 无向量（嵌入竞态窗 / 待 backfill）：本轮不产候选——水位屏障
            // 保证 created_at > 水位，向量落库后下一轮补扫（见尾部的
            // 屏障推进规则）
            tracing::debug!(memory_id = %seed.id, owner,
                "dream link: seed has no vector yet; retried next round");
            continue;
        };
        // k = top_n + 1（自身命中占一槽，knn 过滤后语义同 pre-filter——被过滤
        // 项不占槽位）；命中按 score 降序
        for (id, score) in lt.store.knn(v, top_n + 1, &knn_filter).await? {
            if id == seed.id {
                continue;
            }
            if f64::from(score) < sim_floor {
                break; // 降序：首个低于分阈即可停
            }
            let Some(neighbor) = mem_by_id.get(&id) else {
                continue; // knn 过滤后不在本人行集 = 异常库态，防御跳过
            };
            if !candidate_in_scope(seed, neighbor) {
                // 跨 scope 防御层：knn 已下推 scope，理论不出——跳过计数
                // （warn）不报错（报错面留给写入路径）
                tracing::warn!(seed = %seed.id, neighbor = %id,
                    "dream link: cross-scope candidate skipped (defensive; knn scope pushdown leaked?)");
                continue;
            }
            cands.push(Cand { seed, neighbor });
        }
    }
    report.candidates = cands.len() as u64;

    // ---- 阶段二：确认（LLM 在场）或降级（规则边）----
    // 每候选的判定缺省降级（chat 缺席恒走此；块失败/条目非法清洗剔除同）
    let mut verdicts: Vec<Option<Verdict>> = vec![None; cands.len()];
    if let Some(chat) = chat {
        for (start, end, payload) in chunk_payloads(&cands) {
            match crate::common::complete_metered(
                chat,
                "link",
                LINK_SYSTEM_PROMPT,
                &payload,
                LINK_MAX_TOKENS,
            )
            .await
            {
                Ok(raw) => match parse_verdicts(&raw, cands.len()) {
                    Ok(vs) => {
                        for (idx, v) in vs {
                            verdicts[idx] = v;
                        }
                    }
                    Err(e) => {
                        // 整块坏输出：块内候选降级规则边（候选是边的事实源）
                        tracing::warn!(owner, start, end, error = %e,
                            "dream link: LLM output not parseable; chunk degrades to rule edges");
                    }
                },
                Err(e) => {
                    if is_unreachable(&e) {
                        // 整轮不可达：水位不动（尚未写回），下轮重试同窗
                        anyhow::bail!(
                            "dream link round aborted at owner {owner}: chat unreachable: {e:#}"
                        );
                    }
                    // HTTP 4xx/5xx：块级失败 → 降级规则边（不整体失败）
                    tracing::warn!(owner, start, end, error = %e,
                        "dream link: chat call failed; chunk degrades to rule edges");
                }
            }
        }
    }
    // 计数（confirmed/rejected/fallback 三分候选全集）
    for v in &verdicts {
        match v {
            Some(Verdict::Confirmed(..)) => report.confirmed += 1,
            Some(Verdict::Rejected) => report.rejected += 1,
            None => report.rule_fallback += 1,
        }
    }

    // ---- 写入：逐种子触达端全换（canonical 归一在 replace_edges 内）----
    // 种子序（created_at ASC）确定 → 同轮多种子的 most-recent-scan wins
    // 语义确定（后扫端点覆盖先扫端，裁定①推论）
    let mut by_seed: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, c) in cands.iter().enumerate() {
        by_seed.entry(c.seed.id.as_str()).or_default().push(i);
    }
    for seed in &seeds {
        let Some(idxs) = by_seed.get(seed.id.as_str()) else {
            continue; // 零候选：无邻居集可换，不抹同轮对端已产的边
        };
        let edges: Vec<NewEdge> = idxs
            .iter()
            .filter_map(|i| match &verdicts[*i] {
                Some(Verdict::Confirmed(w, r)) => Some(NewEdge {
                    dst_id: cands[*i].neighbor.id.clone(),
                    weight: *w,
                    reason: r.clone(),
                }),
                Some(Verdict::Rejected) => None, // 拒绝对不产边
                None => Some(NewEdge {
                    dst_id: cands[*i].neighbor.id.clone(),
                    weight: RULE_WEIGHT,
                    reason: RULE_REASON.to_string(),
                }),
            })
            .collect();
        // 门面口收口——表写后分派跨服务图镜像（neo4j 配置时）；
        // 镜像槽 None 时纯表写直通（无镜像行为等价）；AGE 模式图同步
        // 在 store 事务内嵌（本口镜像段空转），两路互斥由 open 链保证
        lt.replace_edges(&seed.id, &edges).await?;
        tracing::debug!(memory_id = %seed.id, owner, edges = edges.len(),
            "dream link: neighbor set replaced");
    }

    // ---- 水位推进（无向量屏障规则）----
    // 屏障 = 首个无向量新记忆的 created_at；水位只推到屏障前（屏障行与其
    // 后的行保持 > 水位，下一轮重扫；向量落库即屏障消失）。无屏障时推到
    // 处理窗内本人记忆最大 created_at。不变式见模块文档第 6 条。
    let barrier = seeds
        .iter()
        .filter(|s| !vec_by_id.contains_key(s.id.as_str()))
        .map(|s| s.created_at.as_str())
        .min();
    let w_prime = seeds
        .iter()
        .filter(|s| {
            vec_by_id.contains_key(s.id.as_str())
                && barrier.is_none_or(|b| s.created_at.as_str() < b)
        })
        .map(|s| s.created_at.as_str())
        .max();
    if let Some(w) = w_prime {
        lt.store.set_dream_state(&wm_key, w).await?;
    }

    // ---- 事件（非全零轮才落，逐 owner additive）----
    if report != OwnerRep::default() {
        let payload = serde_json::json!({
            "owner": owner,
            "candidates": report.candidates,
            "confirmed": report.confirmed,
            "rejected": report.rejected,
            "rule_fallback": report.rule_fallback,
        });
        lt.append_event(NewEvent {
            kind: crate::EVENT_DREAM_LINK.into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    }
    Ok(report)
}

/// 候选对分块（`MAX_CHUNK_CHARS` 预算贪心装箱）：返回
/// `(start, end, payload)` 三元组序列——payload 为
/// `{"candidates":[{"a":{"id","title","body"},"b":{…}}, …]}`（块内序 =
/// 候选序 = 种子 created_at ASC × knn 分降序，确定）。成员 title/body
/// 先脱敏（安全默认——本 pass 签名无 redact 开关，保守恒脱敏）后
/// 截断（`MAX_TITLE_CHARS`/`MAX_BODY_CHARS`）。空候选返回空序列；单条
/// 超预算的候选自成一块（不丢——脱敏+字段截断后单对 ≤ ~1k chars，
/// 正常不达）。
fn chunk_payloads(cands: &[Cand<'_>]) -> Vec<(usize, usize, String)> {
    const WRAP_OVERHEAD: usize = 18; // {"candidates":[]} 骨架 + 保险余量
    let budget = MAX_CHUNK_CHARS.saturating_sub(WRAP_OVERHEAD);
    // 序列化缓存（pair_json 只算一次——脱敏/截断是纯函数，幂等）
    let items: Vec<String> = cands
        .iter()
        .enumerate()
        .map(|(i, c)| pair_json(c, i))
        .collect();
    let sizes: Vec<usize> = items.iter().map(|s| s.chars().count()).collect();

    let mut out = Vec::new();
    let mut start = 0usize;
    let mut used = 0usize; // 块内已装元素 + 逗号累计
    for i in 0..cands.len() {
        let sep = usize::from(i > start);
        if i > start && used + sep + sizes[i] > budget {
            out.push((start, i, wrap_payload(&items[start..i])));
            start = i;
            used = 0;
        }
        used += usize::from(i > start) + sizes[i];
    }
    if start < cands.len() {
        out.push((start, cands.len(), wrap_payload(&items[start..])));
    }
    out
}

/// 单候选对的 JSON 文本（脱敏 + 截断后的受控形态；`idx` = 候选全局
/// 序——判定对位键，verdict 必须回显才应用，批 15 B3 消位置对位）。
fn pair_json(c: &Cand<'_>, idx: usize) -> String {
    let member = |m: &Memory| {
        let (title, body) = redact_member(m);
        let title = title.as_deref().map(|t| truncate_chars(t, MAX_TITLE_CHARS));
        let body = truncate_chars(&body, MAX_BODY_CHARS);
        serde_json::json!({"id": m.id, "title": title, "body": body}).to_string()
    };
    format!(
        "{{\"idx\":{},\"a\":{},\"b\":{}}}",
        idx,
        member(c.seed),
        member(c.neighbor)
    )
}

/// 成员 title/body 脱敏（安全默认：redact_text 恒过——本 pass 签名
/// 无 redact 开关，保守恒脱敏；title 保持 Option 形态——None 序列化为
/// null，与既有请求体一致）。
fn redact_member(m: &Memory) -> (Option<String>, String) {
    let title = m.title.as_deref().map(|t| redact_text(t).0);
    let body = redact_text(&m.body).0;
    (title, body)
}

/// 块 payload 组装（骨架 + 元素逗号连接；元素已序列化缓存）。
fn wrap_payload(items: &[String]) -> String {
    format!("{{\"candidates\":[{}]}}", items.join(","))
}

/// LLM 输出条目的宽松形状（逐条目解析——清洗纪律：单条非法不整体失败；
/// related 必为 bool、weight/reason 可缺省由清洗判定）。
#[derive(serde::Deserialize)]
struct RawVerdict {
    related: bool,
    /// 候选全局序回显（对位键）：缺失/越界 → 该条丢弃（宁不建边不错
    /// 建边）。
    #[serde(default)]
    idx: Option<usize>,
    #[serde(default)]
    weight: Option<f64>,
    #[serde(default)]
    reason: Option<String>,
}

/// 解析并清洗 LLM 确认输出：先提取 JSON 载荷切片（复用编码级
/// [`strip_code_fence`]——容忍围栏与前后闲聊），再**逐条目**反序列化
/// （`Vec<serde_json::Value>` 先行——单条类型错/缺键剔除该条不废整块）：
/// - `related=false` → [`Verdict::Rejected`]（weight/reason 忽略）；
/// - `related=true` 且 weight ∈ (0,1] → [`Verdict::Confirmed`]（reason
///   trim/截断，空缺省 `llm:link`）；
/// - `related=true` 而 weight 缺失/越界/NaN → None（非法条目，调用方
///   降级规则边——剔除不整体失败）；
/// - 输出条目多于/少于候选数：多余丢弃（take `expect`），缺失尾条 →
///   None（降级）。
///
/// 整体不是 JSON 数组 → Err（调用方整块降级 + warn）。
fn parse_verdicts(raw: &str, expect: usize) -> anyhow::Result<Vec<(usize, Option<Verdict>)>> {
    let arr: Vec<serde_json::Value> = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a JSON array of link verdicts")?;
    let mut out = Vec::new();
    let mut unanchored = 0usize;
    for v in arr {
        let rv = match serde_json::from_value::<RawVerdict>(v) {
            Ok(rv) => rv,
            Err(_) => {
                unanchored += 1; // 单条目解析失败：剔除不整体失败
                continue;
            }
        };
        let idx = match rv.idx {
            Some(i) if i < expect => i,
            _ => {
                unanchored += 1; // 缺/越界锚：丢弃（宁不建边不错建边）
                continue;
            }
        };
        let verdict = if !rv.related {
            Some(Verdict::Rejected)
        } else {
            match rv.weight {
                Some(w) if w > 0.0 && w <= 1.0 => Some(Verdict::Confirmed(
                    w,
                    rv.reason
                        .map(|r| truncate_chars(r.trim(), MAX_REASON_CHARS).to_string())
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| LLM_REASON_DEFAULT.to_string()),
                )),
                _ => None, // weight 缺失/越界：非法条目剔除（该候选降级）
            }
        };
        out.push((idx, verdict));
    }
    if unanchored > 0 {
        tracing::warn!(
            unanchored,
            expect,
            "dream link: verdicts without valid idx dropped (positional alignment retired)"
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_types::model::MemoryType;

    fn mem(id: &str, scope: &str, created_at: &str) -> Memory {
        Memory {
            id: id.into(),
            type_: MemoryType::Episodic,
            scope: scope.into(),
            title: Some("t".into()),
            body: "正文".into(),
            confidence: 0.8,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            created_at: created_at.into(),
            modified_at: created_at.into(),
            last_accessed_at: None,
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: created_at.into(),
        }
    }

    fn cand<'a>(seed: &'a Memory, neighbor: &'a Memory) -> Cand<'a> {
        Cand { seed, neighbor }
    }

    #[test]
    fn system_prompt_constant_locked() {
        // 常量关键措辞抽样锁定（输出形状 spec §12.17 指定）
        assert!(LINK_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆关联器"));
        assert!(LINK_SYSTEM_PROMPT.contains("语义相关"));
        assert!(LINK_SYSTEM_PROMPT.contains("idx 必须与输入候选对的 idx 一致"));
        assert!(LINK_SYSTEM_PROMPT.contains("仅一个 JSON 数组"));
        assert!(
            LINK_SYSTEM_PROMPT
                .contains(r#"{"idx": 0, "related": true, "weight": 0.8, "reason": "一句话依据"}"#)
        );
    }

    #[test]
    fn memo_key_format_owner_namespaced() {
        // M18 逐 owner 模式：lk:o:<owner>；与既有键族（enc:o:/pf:o:/历史遗留的 feedback_cursor）不撞
        assert_eq!(link_memo_key("default"), "lk:o:default");
        assert_eq!(link_memo_key("alice"), "lk:o:alice");
        assert_ne!(link_memo_key("alice"), link_memo_key("bob"));
    }

    /// ⑦ 跨 scope 候选防御层：同 scope 放行、跨 scope 拒绝（knn 下推 scope
    /// 后理论不出的第二道防线，R-M21-5）。
    #[test]
    fn candidate_in_scope_defensive_gate() {
        let a = mem("01a", "personal:alice", "2026-11-20T00:00:00.000000000Z");
        let b = mem("01b", "personal:alice", "2026-11-20T00:00:01.000000000Z");
        let c = mem("01c", "personal:bob", "2026-11-20T00:00:02.000000000Z");
        let t = mem("01d", "team:eng", "2026-11-20T00:00:03.000000000Z");
        assert!(candidate_in_scope(&a, &b));
        assert!(!candidate_in_scope(&a, &c), "跨 personal 拒绝");
        assert!(!candidate_in_scope(&a, &t), "personal→team 拒绝");
    }

    #[test]
    fn parse_verdicts_accepts_bare_fenced_and_chitchat() {
        let vs = parse_verdicts(
            r#"[{"idx":0,"related":true,"weight":0.8,"reason":"同主题"},
                {"idx":1,"related":false,"reason":"无关"}]"#,
            2,
        )
        .unwrap();
        assert_eq!(vs[0], (0, Some(Verdict::Confirmed(0.8, "同主题".into()))));
        assert_eq!(vs[1], (1, Some(Verdict::Rejected)));
        // 围栏 + 前后闲聊（复用编码级首尾定界提取）
        let chatty =
            "判定完成：\n```json\n[{\"idx\":0,\"related\":true,\"weight\":1}]\n```\n以上。";
        let vs = parse_verdicts(chatty, 1).unwrap();
        assert_eq!(
            vs[0],
            (0, Some(Verdict::Confirmed(1.0, LLM_REASON_DEFAULT.into()))),
            "reason 缺省容忍为 llm:link"
        );
    }

    /// M17 清洗纪律：非法值剔除不整体失败——单条类型错/缺键/weight 越界
    /// 剔除该条（None → 降级），不废整块合法条目。
    #[test]
    fn parse_verdicts_cleans_invalid_entries_not_whole_block() {
        let raw = r#"[
            {"idx":0,"related":true,"weight":0.7,"reason":"合法确认"},
            {"idx":1,"related":true,"weight":1.5,"reason":"weight 越界"},
            {"idx":2,"related":true,"weight":0.0,"reason":"weight 非正"},
            {"idx":3,"related":true,"reason":"缺 weight"},
            {"idx":4,"related":true,"weight":0.9},
            {"idx":5,"related":"yes","weight":0.9},
            {"idx":6,"weight":0.9},
            {"idx":7,"related":false,"weight":99,"reason":"拒绝行 weight 忽略"}
        ]"#;
        let vs = parse_verdicts(raw, 8).unwrap();
        assert_eq!(vs[0], (0, Some(Verdict::Confirmed(0.7, "合法确认".into()))));
        assert_eq!(vs[1], (1, None), "weight > 1 剔除（该候选降级）");
        assert_eq!(vs[2], (2, None), "weight ≤ 0 剔除");
        assert_eq!(vs[3], (3, None), "缺 weight 剔除");
        assert_eq!(
            vs[4],
            (4, Some(Verdict::Confirmed(0.9, LLM_REASON_DEFAULT.into())))
        );
        // idx=5（related 类型错）/idx=6（缺 related）：整条反序列化失败
        // → 无锚丢弃（序列中无该 idx 条目——与 weight 类非法的 (idx, None)
        // 降级不同：后者锚在、verdict 无效）
        assert!(!vs.iter().any(|(i, _)| *i == 5), "related 类型错整条丢弃");
        assert!(!vs.iter().any(|(i, _)| *i == 6), "缺 related 整条丢弃");
        assert_eq!(
            vs[5],
            (7, Some(Verdict::Rejected)),
            "拒绝行 weight 非法可忽略"
        );
    }

    /// 批 15 B3 锚定纪律：乱序按 idx 应用；缺 idx / 越界 idx / 未知
    /// idx 条目丢弃（宁不建边不错建边）；位置对位退役。
    #[test]
    fn parse_verdicts_idx_anchored_out_of_order_and_unanchored_dropped() {
        // 乱序：idx=1 在前 idx=0 在后——按 idx 锚定不按位置
        let vs = parse_verdicts(
            r#"[{"idx":1,"related":true,"weight":0.9,"reason":"次条"},
                {"idx":0,"related":false,"reason":"首条"}]"#,
            2,
        )
        .unwrap();
        assert_eq!(vs[0], (1, Some(Verdict::Confirmed(0.9, "次条".into()))));
        assert_eq!(vs[1], (0, Some(Verdict::Rejected)));
        // 缺 idx / 越界 idx：全丢弃
        let vs = parse_verdicts(
            r#"[{"related":true,"weight":0.9},
                {"idx":9,"related":true,"weight":0.8},
                {"idx":0,"related":false}]"#,
            2,
        )
        .unwrap();
        assert_eq!(vs, vec![(0, Some(Verdict::Rejected))], "仅锚定条目存活");
        // 旧形态（无 idx 整体）→ 空结果（全丢弃，调用方降级规则边）
        let vs = parse_verdicts(
            r#"[{"related":false},{"related":false},{"related":false}]"#,
            2,
        )
        .unwrap();
        assert!(vs.is_empty(), "无 idx 的旧形态整体丢弃");
        // 零条目输出：空 vec；整体非数组 → Err
        let vs = parse_verdicts(r#"[]"#, 2).unwrap();
        assert!(vs.is_empty());
        assert!(parse_verdicts(r#"{"related":true}"#, 1).is_err());
        assert!(parse_verdicts("not json", 1).is_err());
    }

    #[test]
    fn reason_truncated_and_trimmed() {
        let long_reason = "长".repeat(600);
        let vs = parse_verdicts(
            &format!(r#"[{{"idx":0,"related":true,"weight":0.5,"reason":"  {long_reason}  "}}]"#),
            1,
        )
        .unwrap();
        match vs[0] {
            (0, Some(Verdict::Confirmed(_, ref r))) => {
                assert_eq!(r.chars().count(), MAX_REASON_CHARS, "reason 截断 500 chars");
            }
            ref other => panic!("应确认为边：{other:?}"),
        }
    }

    #[test]
    fn chunk_payloads_respect_budget_and_split_deterministically() {
        let mut mems = Vec::new();
        for i in 0..40 {
            let mut m = mem(
                &format!("m{i:02}"),
                "personal:x",
                "2026-11-20T00:00:00.000000000Z",
            );
            m.body = "长正文填充预算，每对序列化约千字符。".repeat(32); // ~480 截断上限
            mems.push(m);
        }
        // 配对 0→1..39：每对 ~1k chars（body 截断后），40 对远超 24k → 必分块
        let cands: Vec<Cand<'_>> = mems[1..].iter().map(|n| cand(&mems[0], n)).collect();
        let chunks = chunk_payloads(&cands);
        assert!(chunks.len() >= 2, "40 对长正文必分多块");
        // 块拼回全集：区间连续无缝、无重、覆盖 [0, len)
        let mut cursor = 0usize;
        for (s, e, payload) in &chunks {
            assert_eq!(*s, cursor, "区间连续");
            assert!(s < e);
            assert!(payload.chars().count() <= MAX_CHUNK_CHARS, "块预算 ≤ 24k");
            assert!(payload.starts_with("{\"candidates\":["));
            cursor = *e;
        }
        assert_eq!(cursor, cands.len());
        // 单超长对自成一块（不丢）
        let big = mem("big", "personal:x", "2026-11-20T00:00:00.000000000Z");
        let mut long_mem = mem("long", "personal:x", "2026-11-20T00:00:00.000000000Z");
        long_mem.body = "长".repeat(30_000);
        let one = vec![cand(&big, &long_mem)];
        let chunks = chunk_payloads(&one);
        assert_eq!(chunks.len(), 1, "单超长对不丢块");
        assert_eq!(chunks[0].0, 0);
        assert_eq!(chunks[0].1, 1);
    }

    #[test]
    fn pair_json_redacts_and_truncates_member_text() {
        let mut seed = mem("01a", "personal:x", "2026-11-20T00:00:00.000000000Z");
        seed.title = Some("含密钥 sk-live-abcdef1234567890 的标题".into());
        seed.body = "长".repeat(1_000);
        let neighbor = mem("01b", "personal:x", "2026-11-20T00:00:01.000000000Z");
        let s = pair_json(&cand(&seed, &neighbor), 0);
        assert!(!s.contains("sk-live-abcdef1234567890"), "title 脱敏");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(
            v["a"]["body"].as_str().unwrap().chars().count(),
            MAX_BODY_CHARS,
            "body 截断 480 chars"
        );
        assert_eq!(v["a"]["id"], serde_json::json!("01a"), "id 明文（对位键）");
    }

    /// 降级规则边常量形状锁定（R-M21-2：weight 恒 0.5、reason 恒 rule:knn）。
    #[test]
    fn rule_edge_constants_locked() {
        assert_eq!(RULE_REASON, "rule:knn");
        assert!((RULE_WEIGHT - 0.5).abs() < f64::EPSILON);
    }
}
