//! 归并级（merge pass，brief；政策改版 spec §B1）：等价记忆对
//! 自动归并——早入者归档、后入者保留。
//!
//! 一轮流程（spec §12.2-2。自动批准推翻「等价 → conflict 人工
//! 裁决提议」旧政策：归档原件属**软删**——archived + 版本链可回滚、不
//! 物理丢数据，归自动执行，不算 DELETE 类）：
//!
//! 1. **窗口**：最近 `scan` 条 active 记忆（`list_memories`，全类型全
//!    scope——归并不限于 episodic，semantic 等批准后类型同样可重复）。
//!    conflict/archived/pending 非 active 天然不参与——状态过滤是幂等
//!    机制的一半：被本级归档的早入者下一轮自动退出窗口，悬挂期间同对
//!    不会重复归档。
//! 2. **分组 + 近邻对**：同 scope 同 type 才可能等价，组内取近邻——有
//!    向量行的成员走既有 [`StoreBackend::knn`]（k=3，brief 指定；带
//!    `KnnFilter` 下推本组 type/scope + active，pre-filter），
//!    命中过滤回组内、去自身后取前 3 成对；无向量行的成员退化 BM25
//!    交叉检索近似（以 `title+空行+body` 为查询，实现取简：单向成对
//!    即入集——与 knn 路径同为单向，去重对集吸收双向重复，不设分阈
//!    ——BM25 分值随语料漂移，等价与否由 LLM 兜底裁决）。查询语法解析
//!    失败的成员（正文含 `word:` 前缀/不成对引号等）按孤立点单点跳过
//!    （warn），不上抛整轮（T2 fix Important-1 同模式）。
//!    近邻对集随后过两道记忆化滤除（送 LLM 前，被剔除的对不计数不落
//!    事件——稳态零重送、零事件堆积）：
//!    - **翻案防重判滤除**（[`filter_rejected`]，fix Important-1；
//!      判重锚迁移）：早入者版本链中已存在
//!      `merge: superseded by <该晚者id>` 快照的对 = 该对已自动归并过
//!      且被人工翻案（早入者翻回 active = "误判"裁决；archived→active
//!      有两条正门——回滚（内容回退）与恢复转移（只翻状态位），通用状态
//!      路径拒绝 archived 直接翻转；两者都刷 modified_at、版本链照落
//!      human 落款，对本滤除同效）；存量兼容：晚入
//!      者版本链中存在旧前缀 `merge candidate: ~<该早者id>` 快照（迁移
//!      前提议且人工否决）的存量对同样剔除——人工已裁的对不重复归档。
//!      翻案状态记忆进 dream_state（`mj:` 键，值 = `<代数>:<成员
//!      modified_at 水位>`）；成员未再编辑 → 整对剔除；任一成员**后来
//!      被编辑**（水位推进且代数未变）→ 解锁重判——被翻案不是永久抑制
//!      ，但翻案翻转自身不构成编辑、再次归并推进代数照旧抑制
//!      （重归档环不得复活）。`mj:` 的解锁分支不预写记忆，刷新延迟到
//!      LLM 裁决落点（`Ok(false)` 连同 `nm:` 刷新、`Ok(true)` 由
//!      代数推进自愈、失败不写——瞬时失败不得吞掉编辑解锁）。
//!      **<1 tick 吸收边界**：翻案后、下一次 merge 检测前落在窗口内的
//!      成员编辑会被首次检测按当时水位一次性吸收（保守抑制到下一次
//!      成员写入——一次性、可由再编辑恢复，不漏判也不误判）。
//!    - **近而未等价滤除**（[`filter_near_missed`]）：上轮 LLM 判
//!      `equivalent=false` 的对记忆进 dream_state（`nm:` 键，值 = 成员
//!      modified_at 水位）；任一成员被编辑（水位推进）即过期重判，否则
//!      整对剔除——事件仅在"新对/过期对"时落。
//! 3. **LLM 裁决** `{"equivalent": bool, "reason": "..."}` 逐对进行：
//!    - **equivalent=true**（政策——merge 等价即并，spec §B1）：
//!      早入者（created_at 较早；并列取 id 小者，结果确定）
//!      `set_status(Archived, "dream", "merge: superseded by <晚者id>")`
//!      （门面调用，索引同步——archived 即时对检索不可见；旧行
//!      快照进版本链，软删可回滚），后入者**不动**（保留侧保持 active，
//!      B1 后 encode 产 active）。自动动作的全部可观测面 = `dream.merge`
//!      事件的 `merged` 计数 + 版本链快照（不产 `memories.approved`
//!      事件——既定裁定）。同一成员在本轮多个等价对中只归档一次（避免
//!      重复版本快照），后续对幂等跳过。
//!    - **equivalent=false**（近邻但不等价）：near_miss——只计数 +
//!      `dream.merge` 事件 payload 记对（早者/晚者 id + LLM 依据）+
//!      `nm:` 记忆化，不动状态，供人工翻。
//!
//! 失败分类沿编码级（encode.rs）：单对失败（HTTP 4xx/5xx、JSON 解析
//! 失败）→ 计数跳过；ChatClient 不可达（连接错误）→ 整轮 `Err`
//! （无水位，下轮重扫最近窗口）；`scan=0` → 全零报告（归并级整体
//! 关闭）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_search::index::MemFilter;
use lingtai_store::backend::KnnFilter;
use lingtai_types::model::{Memory, MemoryStatus, NewEvent};

use crate::common::{is_unreachable, search_text, strip_code_fence};

/// 归并级 system prompt（中文常量；输出形状 brief 指定，勿改动措辞）。
pub const MERGE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆归并器。给你两条同作用域同类型的记忆，判断它们是否为语义等价的重复条目——陈述的是同一条经验，保留其一即可。
只是相近但各有价值（互补细节、不同侧面）时 equivalent 取 false；确属重复条目时取 true。
输出：仅一个 JSON 对象 {\"equivalent\": true, \"reason\": \"一句话依据\"}，无其他文字。";

/// 每位成员取的近邻个数（brief 指定 knn(3)）。
const NEIGHBOR_K: usize = 3;
/// 归并级单对裁决的 max_tokens（一个裁决对象 + 一句依据）。
const MERGE_MAX_TOKENS: u32 = 1024;
/// 等价对自动归档早入者的 reason 前缀（spec §B1）：
/// `merge: superseded by <晚者id>`——晚者 id 即保留件；前缀即人工可
/// grep 的幂等落款，也是判重锚：早入者版本链存在该落款 = 此对
/// 已自动归并过（人工翻案翻回 active 后重扫不重复归档）。
const MERGE_SUPERSEDED_PREFIX: &str = "merge: superseded by ";
/// 存量兼容前缀（判重锚迁移）：迁移前等价对置 conflict 的落款
/// `merge candidate: ~<早者id>`——晚入者版本链存在该落款的存量对 =
/// 曾提议且人工已否决（翻回 active），照旧剔除、不触发自动归档
/// （人工已裁的存量对不动）。
const MERGE_REASON_PREFIX: &str = "merge candidate: ~";

/// dream_state 近而未等价对的记忆键：`nm:<早者id>:<晚者id>` →
/// 值 = 裁决时的成员 modified_at 水位（见 [`pair_watermark`]）。任一成员
/// 后来被编辑（水位推进）即过期重判——稳态零重送 LLM、零事件堆积。
pub fn near_miss_key(earlier: &str, later: &str) -> String {
    format!("nm:{earlier}:{later}")
}

/// dream_state 被翻案对的记忆键（解锁语义，随判重锚迁移）：`mj:<早者
/// id>:<晚者id>` → 值 = `<代数>:<成员 modified_at 水位>`。代数 = 该对在
/// 版本链中的判重落款条数（早入者链 `merge: superseded by` 落款 +
/// 晚入者链存量 `merge candidate` 落款，每翻案一次归并一次 +1）；任一成员
/// 后来被编辑（水位推进）且代数未变 → 解锁重判；代数推进（新一次归并）
/// → 刷新记忆照旧抑制——翻案翻转自身刷新的 modified_at 不构成解锁。
pub fn rejected_key(earlier: &str, later: &str) -> String {
    format!("mj:{earlier}:{later}")
}

/// 对成员 modified_at 水位：取较晚者。store 全路径（add/update/set_status/
/// rollback/restore_archived）统一走 RFC3339 纳秒定长格式（`now_rfc3339` 口径），字符串
/// 字典序即时间序——任一成员被写（编辑/翻状态都刷 modified_at）水位即
/// 严格推进，"内容变了才重判"。
fn pair_watermark(earlier: &Memory, later: &Memory) -> String {
    std::cmp::max(&earlier.modified_at, &later.modified_at).clone()
}

/// 版本链中 reason == `<prefix><对侧成员id>` 的落款条数——双判重锚
/// 共用（spec §B1 判重锚迁移）：早入者链 [`MERGE_SUPERSEDED_PREFIX`] +
/// <晚者id>（该对累计自动归并次数，人工每翻案一次可再 +1）；晚入者链
/// [`MERGE_REASON_PREFIX`] + <早者id>（迁移前人工否决的存量对，兼容
/// 计数——存在即人工已裁，不触发自动归档）。
fn chain_marker_count(
    chain: &[lingtai_store::backend::VersionRow],
    prefix: &str,
    pair_id: &str,
) -> u64 {
    chain
        .iter()
        .filter(|(_, _, reason, _, _)| {
            reason.as_deref().and_then(|r| r.strip_prefix(prefix)) == Some(pair_id)
        })
        .count() as u64
}

/// 解析 `mj:` 记忆值 `<否决代数>:<水位>`（代数在前、首个 `:` 分隔——
/// RFC3339 里的 `:` 不影响）。畸形值（手工改动/历史格式）按 None 处，
/// 调用方退化为"首次检测"（刷新记忆并抑制，保守不重提）。
fn parse_rejected_memo(v: &str) -> Option<(u64, String)> {
    let (n, wm) = v.split_once(':')?;
    Some((n.trim().parse().ok()?, wm.to_string()))
}

/// 归并级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// 送 LLM 裁决的去重近邻对数。
    pub pairs_scanned: usize,
    /// 自动归档的早入者成员数（政策——merge 等价即并，spec §B1；
    /// 同一成员本轮多对只计一次。原 `conflicts_flagged` 更名 `merged`，
    /// dream.merge 事件 payload 键同步）。
    pub merged: usize,
    /// 近邻但 LLM 判不等价的对数（不动状态，事件 payload 记对）。
    pub near_misses: usize,
    pub skipped_llm_error: usize,
    pub skipped_parse_fail: usize,
    /// 敏感信息脱敏命中数：LLM 输入侧（对成员
    /// title/body）与产出侧（near_miss 事件 payload 的 reason 字符串，
    /// B 批②）的总和——裁决输出不产 memory body。
    pub redacted: usize,
}

/// LLM 裁决输出的形状（reason 缺省容忍为空串）。
#[derive(serde::Deserialize)]
struct RawVerdict {
    equivalent: bool,
    #[serde(default)]
    reason: String,
}

/// 解析后的裁决。
#[derive(Debug)]
struct Verdict {
    equivalent: bool,
    reason: String,
}

/// 单轮归并：窗口分组 → knn/BM25 近邻对 → 逐对 LLM 裁决 → 等价对早入者
/// 自动归档（政策——merge 等价即并，spec §B1；后入者保留）。
/// 返回 `Err` 仅当整轮不可达（连接错误）或底账读写失败——**无水位**
/// （Err 后下一轮重扫最近窗口）。`scan=0` → 全零报告（归并级整体关闭，
/// 不落事件）。`redact`：true = 送 LLM 的对成员
/// title/body 先脱敏；near_miss 事件 payload 的 reason 字符串同过滤
/// （B 批②；裁决输出不产 body）；false = 直通。
pub async fn merge_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    scan: usize,
    redact: bool,
) -> anyhow::Result<MergeReport> {
    let mut report = MergeReport::default();
    if scan == 0 {
        return Ok(report);
    }

    // 1. 窗口：最近 scan 条 active 记忆（conflict/archived 置位者非
    //    active，天然不参与——状态过滤是幂等机制的一半，另一半见
    //    filter_rejected：被归档的早入者被人工翻回 active 时按落款剔除）
    let limit = u32::try_from(scan).unwrap_or(u32::MAX);
    let window = lt
        .store
        .list_memories(
            None,
            Some(&MemoryStatus::Active),
            None,
            None,
            None,
            limit,
            0,
        )
        .await?;

    // 2. 同 scope 同 type 分组 → knn(3)/BM25 近邻对（去重、序确定）→
    //    人工翻案/存量否决过的同对剔除（fix Important-1 解锁
    //    语义，判重锚）→ 近而未等价对剔除（记忆化）——两道
    //    滤除均"不送 LLM、不计数"
    let pairs = neighbor_pairs(&lt, &window).await?;
    let (pairs, rejected_markers) = filter_rejected(&lt, pairs).await?;
    let pairs = filter_near_missed(&lt, pairs).await?;

    // 3. 逐对 LLM 裁决
    let mut near_miss_pairs: Vec<serde_json::Value> = Vec::new();
    // 本轮已自动归档的早入者成员（同一成员出现在多个等价对的早侧时只
    // 归档一次，避免重复版本快照——归档后状态即 archived，下一轮窗口
    // 自然排除）
    let mut archived: HashSet<String> = HashSet::new();
    for (earlier, later) in &pairs {
        // 置顶的早入者不自动归档——整对跳过：不送 LLM、不计数（被挡下的对每轮
        // 都会重新进窗口，计数会让稳态每轮落一条零动作事件）。
        if earlier.pinned {
            tracing::debug!(memory_id = %earlier.id, keep = %later.id,
                "dream merge: earlier member is pinned; pair skipped");
            continue;
        }
        report.pairs_scanned += 1;
        // 成员 title/body 足够判定等价；a=先入者、b=后入者（序仅影响呈现）。
        // 输入侧脱敏：对成员 title/body 送 LLM 前过滤（title 保持
        // Option 形态——None 序列化为 null，与既有请求体一致）
        let red_one = |m: &Memory| -> (Option<String>, String, usize) {
            if !redact {
                return (m.title.clone(), m.body.clone(), 0);
            }
            let mut n = 0usize;
            let title = m.title.as_deref().map(|t| {
                let (out, c) = redact_text(t);
                n += c;
                out
            });
            let (body, c) = redact_text(&m.body);
            n += c;
            (title, body, n)
        };
        let (a_title, a_body, n_a) = red_one(earlier);
        let (b_title, b_body, n_b) = red_one(later);
        report.redacted += n_a + n_b;
        let user = serde_json::json!({
            "a": {"title": a_title, "body": a_body},
            "b": {"title": b_title, "body": b_body},
        });
        let raw = match crate::common::complete_metered(
            chat,
            "merge",
            MERGE_SYSTEM_PROMPT,
            &user.to_string(),
            MERGE_MAX_TOKENS,
        )
        .await
        {
            Ok(raw) => raw,
            Err(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：Err 返回，调度层 warn 后下轮重扫窗口
                    anyhow::bail!(
                        "dream merge round aborted at pair {}~{}: chat unreachable: {e:#}",
                        earlier.id,
                        later.id
                    );
                }
                // HTTP 4xx/5xx 等该对失败：计数跳过
                tracing::warn!(earlier = %earlier.id, later = %later.id, error = %e,
                    "dream merge: chat call failed; skip pair");
                report.skipped_llm_error += 1;
                continue;
            }
        };

        match parse_verdict(&raw) {
            Ok(v) if v.equivalent => {
                // 政策——merge 等价即并（spec §B1）：早入者版本链
                // 快照后自动归档（软删可回滚），后入者不动（保留侧保持
                // active）
                if archived.contains(&earlier.id) {
                    tracing::debug!(memory_id = %earlier.id,
                        "dream merge: earlier member already merged this round; idempotent skip");
                    continue;
                }
                let reason = format!("{MERGE_SUPERSEDED_PREFIX}{}", later.id);
                // 门面 set_status：store 落定后同步索引，archived
                // 即时对检索不可见；旧行快照进版本链可回滚，reason 落款即
                // 翻案防重判的判重锚
                lt.set_status(&earlier.id, MemoryStatus::Archived, "dream", &reason, None)
                    .await?;
                archived.insert(earlier.id.clone());
                tracing::debug!(memory_id = %earlier.id, keep = %later.id,
                    "dream merge: equivalent pair; earlier member archived (superseded)");
                report.merged += 1;
            }
            Ok(v) => {
                // 近邻但不等价：不动状态，事件 payload 记对供人工翻；记忆化
                // 水位——成员未再编辑的后续轮次整对剔除不重送。
                // reason 字符串脱敏（B 批②）：LLM 依据可能回显凭据，
                // 落事件 payload 前过滤（关态直通零计数）
                report.near_misses += 1;
                let (reason, n) = if redact {
                    redact_text(&v.reason)
                } else {
                    (v.reason, 0)
                };
                report.redacted += n;
                near_miss_pairs.push(serde_json::json!({
                    "a": earlier.id,
                    "b": later.id,
                    "reason": reason,
                }));
                lt.store
                    .set_dream_state(
                        &near_miss_key(&earlier.id, &later.id),
                        &pair_watermark(earlier, later),
                    )
                    .await?;
                // mj: 记忆刷新延迟到裁决落点（A2 递延）：解锁重判的
                // 原翻案对在此连同 nm: 一起刷新——预写会被该轮 LLM 瞬时
                // 失败吞掉一次编辑解锁；Ok(true) 由代数推进自愈、失败不写
                if let Some(&markers) = rejected_markers.get(&rejected_key(&earlier.id, &later.id))
                {
                    lt.store
                        .set_dream_state(
                            &rejected_key(&earlier.id, &later.id),
                            &format!("{markers}:{}", pair_watermark(earlier, later)),
                        )
                        .await?;
                }
            }
            Err(e) => {
                tracing::warn!(error = %e,
                    "dream merge: LLM verdict not parseable; skip pair");
                report.skipped_parse_fail += 1;
            }
        }
    }

    // 事件（空转轮不落）
    if report != MergeReport::default() {
        let payload = serde_json::json!({
            "pairs_scanned": report.pairs_scanned,
            // 政策——merge 等价即并（spec §B1），自动归并计数
            //（原 `conflicts_flagged` 更名 `merged`）
            "merged": report.merged,
            "near_misses": report.near_misses,
            "skipped_llm_error": report.skipped_llm_error,
            "skipped_parse_fail": report.skipped_parse_fail,
            "redacted": report.redacted,
            "near_miss_pairs": near_miss_pairs,
        });
        lt.append_event(NewEvent {
            kind: crate::EVENT_DREAM_MERGE.into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    }
    Ok(report)
}

/// 窗口按 (type, scope) 分组并产出近邻对集。
///
/// 分组保持窗口首见序、组内保持窗口序；对集按无序 id 对去重，每对定
/// （先入者, 后入者）后按 (早者 id, 晚者 id) 升序输出——结果确定。
///
/// 近邻来源（实现取简，组内逐成员）：
/// - **向量路径**：成员有向量行 → [`StoreBackend::knn`]（k =
///   [`NEIGHBOR_K`]+1，自身命中占一槽；`KnnFilter` 下推本组 type/scope +
///   active——被过滤项不占槽位），命中过滤回组内、去自身后取
///   前 [`NEIGHBOR_K`]；
/// - **BM25 退化**：成员无向量行（未配置 embedding 的常态）→ 以
///   [`search_text`]（title+空行+body）为查询同步 BM25 检索，命中过滤回
///   组内、去自身后取前 [`NEIGHBOR_K`]。不设分阈、单向成对即入集（与
///   knn 路径同为单向，去重对集吸收双向重复）——BM25 分值随语料漂移，
///   等价与否由 LLM 兜底裁决。查询语法解析失败的成员（正文含 `word:`
///   前缀/不成对引号等）按孤立点处理（空近邻 → 不进任何对），**不上抛
///   整轮**——坏文本常驻最近窗口（无水位），上抛会让归并级每 tick 持续
///   失败（T2 fix Important-1 同模式）。
///
/// 非查询类 store 读失败（`knn`/`get_all_vectors`）仍按"底账读写失败 →
/// 整轮 Err"上抛，与 encode 同口径。
async fn neighbor_pairs(lt: &Lingtai, window: &[Memory]) -> anyhow::Result<Vec<(Memory, Memory)>> {
    // 分组：(type_str, scope) 键 → 组序按窗口首见、组内按窗口序（确定）
    let mut groups: Vec<((String, String), Vec<&Memory>)> = Vec::new();
    let mut group_idx: HashMap<(String, String), usize> = HashMap::new();
    for m in window {
        let key = (m.type_.as_str().to_string(), m.scope.clone());
        let i = *group_idx.entry(key.clone()).or_insert_with(|| {
            groups.push((key, Vec::new()));
            groups.len() - 1
        });
        groups[i].1.push(m);
    }

    // 向量行一次取全（个人规模；与升级级同模式）
    let vectors = lt.store.get_all_vectors().await?;
    let vec_by_id: HashMap<&str, &[f32]> = vectors
        .iter()
        .map(|(id, _, v)| (id.as_str(), v.as_slice()))
        .collect();

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut pairs: Vec<(Memory, Memory)> = Vec::new();
    for ((_, scope), members) in &groups {
        if members.len() < 2 {
            continue; // 单成员组无可配对
        }
        let type_ = members[0].type_.clone();
        let by_id: HashMap<&str, &Memory> = members.iter().map(|m| (m.id.as_str(), *m)).collect();
        let knn_filter = KnnFilter {
            type_: Some(vec![type_.clone()]),
            scope: Some(vec![scope.clone()]),
            statuses: vec![MemoryStatus::Active],
        };
        let mem_filter = MemFilter {
            type_: Some(vec![type_]),
            status: Some(MemoryStatus::Active),
            scope: Some(vec![scope.clone()]),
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

        for m in members {
            // 该成员的至多 NEIGHBOR_K 个组内近邻 id（knn 与 BM25 语义同构：
            // 引擎已按 type/scope/active 过滤，此处再收窄回本组窗口成员）
            let neighbors: Vec<String> = if let Some(v) = vec_by_id.get(m.id.as_str()) {
                // 向量路径：k+1（自身占一槽）→ 过滤回组内、去自身、截 K
                lt.store
                    .knn(v, NEIGHBOR_K + 1, &knn_filter)
                    .await?
                    .into_iter()
                    .filter(|(id, _)| id != &m.id && by_id.contains_key(id.as_str()))
                    .take(NEIGHBOR_K)
                    .map(|(id, _)| id)
                    .collect()
            } else {
                // BM25 退化：检索量取组大小（先过滤回组内再截前 K）。
                // 走 async 通道形态（pg_search 形态下同步契约口为
                // 空 tantivy；sqlite/逃生舱下与同步口逐字节一致）
                match lt
                    .bm25_search(&search_text(m), &mem_filter, members.len())
                    .await
                {
                    Ok(hits) => hits
                        .into_iter()
                        .filter(|h| h.id != m.id && by_id.contains_key(h.id.as_str()))
                        .take(NEIGHBOR_K)
                        .map(|h| h.id)
                        .collect(),
                    Err(e) => {
                        // 坏查询文本成员单点孤立（warn），不上抛整轮。
                        // DSL 炸类已在 [`Lingtai::bm25_search`] 入口
                        // lenient 挽救根治，本 Err 路只剩真 IO/引擎错误。
                        tracing::warn!(memory_id = %m.id, error = %e,
                                "dream merge: bm25 fallback search failed on member text; \
                                 treating member as isolated for this round");
                        Vec::new()
                    }
                }
            };
            for n in neighbors {
                let other = by_id[n.as_str()];
                let ((earlier, later), key) = ordered_pair(m, other);
                if seen.insert(key) {
                    pairs.push((earlier.clone(), later.clone()));
                }
            }
        }
    }
    pairs.sort_by(|a, b| (&a.0.id, &a.1.id).cmp(&(&b.0.id, &b.1.id)));
    Ok(pairs)
}

/// 人工翻案过的同对不重归档（fix Important-1；补解锁语义；
/// 判重锚迁移，spec §B1）：等价对自动归档后人工把早入者翻回 active
/// （"误判"翻案——archived→active 有两条正门：回滚（内容回退）与恢复
/// 转移（只翻状态位），REST 状态机拒绝 archived 直接翻转；两者都刷
/// modified_at、同效）时，被翻案者浮回
/// `modified_at DESC` 窗口顶，而其文本/向量未变 → 同一近邻对每轮重现、
/// 同一内容反复送 LLM 重判等价、反复归档——人工无限复读。
///
/// 链式读法落 brief 幂等条目（判重锚）：早入者版本链（[`Lingtai::
/// versions_of`]，与 UI 回滚同源）中已存在 reason == `merge: superseded
/// by <晚者id>` 的快照 = **该对**已自动归并且此后被人工翻回（仍在
/// active 窗口 = 翻案而非采纳）→ 抑制重归档：不送 LLM、不进任何
/// [`MergeReport`] 计数（六字段冻结）、不落事件，warn 一行含对双方 id。
/// 晚者不同（历史 reason 指向别的 id）= 新对，照常送裁。**存量兼容**：
/// 晚入者版本链中存在旧前缀 `merge candidate: ~<早者id>` 快照（迁移前
/// 提议 conflict 且人工翻回的否决对）同样剔除——人工已裁的存量对不动。
/// 每成员一条版本链一次取全（早/晚两侧），对内查集合。
///
/// **解锁语义（锚迁移后保留）**：翻案状态记忆进
/// dream_state `mj:` 键（值 = `<代数>:<成员 modified_at 水位>`，代数 =
/// 版本链中该对的双锚落款条数）。任一成员**后来被编辑**（水位推过
/// 记忆）且代数未变 → 解锁重判——修复"later 编辑不解锁"的字面语义
/// （被翻案不是永久抑制）；代数推进（解锁重判后又被归又被翻）→ 刷新
/// 记忆照旧抑制——翻案翻转自身刷新的 modified_at 不构成解锁，重归档
/// 环不得复活。
///
/// **记忆刷新时机（A2 递延 Minor）**：解锁分支**不预写** `mj:`
/// ——刷新延迟到 LLM 裁决落点（`Ok(false)` 连同 `nm:` 一起刷新；
/// `Ok(true)` 由代数推进自愈；失败/不可达不写）。预写会把"解锁"提前
/// 记为"已重判"，该轮 LLM 瞬时失败（5xx/坏 JSON/整轮 Err）即吞掉本次
/// 编辑解锁——下轮记忆新鲜直接抑制，重判机会要等到下一次成员写入。
/// 返回值随附"被解锁重判的原翻案对 → 代数"表，供裁决落点刷新用。
async fn filter_rejected(
    lt: &Lingtai,
    pairs: Vec<(Memory, Memory)>,
) -> anyhow::Result<(Vec<(Memory, Memory)>, HashMap<String, u64>)> {
    // 成员 id → 版本链（判重锚迁移：早入者链查 superseded 落款、
    // 晚入者链查存量 merge candidate 落款——两侧一次取全）
    let mut chains: HashMap<String, Vec<lingtai_store::backend::VersionRow>> = HashMap::new();
    for (earlier, later) in &pairs {
        for id in [&earlier.id, &later.id] {
            if !chains.contains_key(id) {
                chains.insert(id.clone(), lt.versions_of(id).await?);
            }
        }
    }
    let mut out = Vec::with_capacity(pairs.len());
    // 解锁重判的原翻案对（mj: 键 → 代数）——裁决落点刷新 mj: 用
    let mut unlocked_rejected: HashMap<String, u64> = HashMap::new();
    for (earlier, later) in pairs {
        let (Some(e_chain), Some(l_chain)) = (chains.get(&earlier.id), chains.get(&later.id))
        else {
            out.push((earlier, later));
            continue;
        };
        // 该对的判重代数（双锚）：≥1 即人工已裁（翻案或存量否决）
        let markers = chain_marker_count(e_chain, MERGE_SUPERSEDED_PREFIX, &later.id)
            + chain_marker_count(l_chain, MERGE_REASON_PREFIX, &earlier.id);
        if markers == 0 {
            out.push((earlier, later));
            continue;
        }
        // 记忆化：<代数, 水位>。新鲜（代数未变且水位未推进）→ 直接抑制
        // 不写库
        let key = rejected_key(&earlier.id, &later.id);
        let watermark = pair_watermark(&earlier, &later);
        let stored = lt
            .store
            .get_dream_state(&key)
            .await?
            .and_then(|v| parse_rejected_memo(&v));
        if stored
            .as_ref()
            .is_some_and(|(c, w)| *c == markers && w >= &watermark)
        {
            tracing::warn!(earlier = %earlier.id, later = %later.id,
                "dream merge: pair already merged and human-flipped; skip re-merge");
            continue;
        }
        if stored.is_some_and(|(c, _)| c == markers) {
            // 代数未变而水位推过记忆：成员被编辑（编辑刷 modified_at）→
            // 解锁重判；**不预写 mj:**（刷新延迟到裁决落点，瞬时失败不得
            // 吞掉本次编辑解锁——递延；翻案翻转自身已随代数检测排除在外）
            tracing::debug!(earlier = %earlier.id, later = %later.id,
                "dream merge: flipped pair unlocked by member edit; re-judge");
            unlocked_rejected.insert(key, markers);
            out.push((earlier, later));
        } else {
            // 首次检测或新一次归并（代数推进）：版本链/翻案均已是 durable
            // 库态、无待落点裁决——立即刷新记忆，照旧抑制
            lt.store
                .set_dream_state(&key, &format!("{markers}:{watermark}"))
                .await?;
            tracing::warn!(earlier = %earlier.id, later = %later.id,
                "dream merge: pair already merged and human-flipped; skip re-merge");
        }
    }
    Ok((out, unlocked_rejected))
}

/// 近而未等价对的记忆化滤除：上轮 LLM 判 `equivalent=false` 的对
/// 已落 dream_state `nm:` 键（值 = 裁决时的成员 modified_at 水位）；成员
/// 未再编辑（水位未推进）→ 整对剔除——不送 LLM、不进计数、不落事件，
/// 稳态零重送零堆积。任一成员被编辑（水位推过记忆）即过期，照常送裁
/// 重判。失败对（llm_error/parse_fail）不落记忆，下轮自然重试。
async fn filter_near_missed(
    lt: &Lingtai,
    pairs: Vec<(Memory, Memory)>,
) -> anyhow::Result<Vec<(Memory, Memory)>> {
    let mut out = Vec::with_capacity(pairs.len());
    for (earlier, later) in pairs {
        let key = near_miss_key(&earlier.id, &later.id);
        if let Some(recorded) = lt.store.get_dream_state(&key).await?
            && recorded >= pair_watermark(&earlier, &later)
        {
            tracing::debug!(earlier = %earlier.id, later = %later.id,
                    "dream merge: near-miss pair memoized (members unmodified); skip");
            continue;
        }
        out.push((earlier, later));
    }
    Ok(out)
}

/// 对内定先后：created_at 较晚者为后入者（等价时的保留侧——归档
/// 动作在早入者）；
/// 并列取 id 大者（RFC3339 定长字符串字典序即时间序——store 的
/// now_rfc3339 口径；ULID 同毫秒内不保证字典序，此处仅作确定性并列
/// 打破）。返回 ((先入者, 后入者), 无序 id 对去重键)。
fn ordered_pair<'a>(x: &'a Memory, y: &'a Memory) -> ((&'a Memory, &'a Memory), (String, String)) {
    let (earlier, later) = if (&x.created_at, &x.id) <= (&y.created_at, &y.id) {
        (x, y)
    } else {
        (y, x)
    };
    let key = if earlier.id <= later.id {
        (earlier.id.clone(), later.id.clone())
    } else {
        (later.id.clone(), earlier.id.clone())
    };
    ((earlier, later), key)
}

/// 解析裁决 JSON：先提取 JSON 载荷切片（复用编码级 [`strip_code_fence`]，
/// 容忍围栏与前后闲聊文本），再反序列化；坏 JSON / 缺 `equivalent` 键 /
/// 类型错均为解析失败（skipped_parse_fail，不误伤记忆也不误报等价）。
fn parse_verdict(raw: &str) -> anyhow::Result<Verdict> {
    let v: RawVerdict = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not an equivalence verdict JSON object")?;
    Ok(Verdict {
        equivalent: v.equivalent,
        reason: v.reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_types::model::MemoryType;

    fn mem(id: &str, created_at: &str) -> Memory {
        Memory {
            id: id.into(),
            type_: MemoryType::Episodic,
            scope: "personal:hjx".into(),
            title: Some("t".into()),
            body: "正文内容".into(),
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
            pinned: false,
        }
    }

    #[test]
    fn system_prompt_constant_locked() {
        // 常量关键措辞抽样锁定（输出形状 brief 指定）
        assert!(MERGE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆归并器"));
        assert!(MERGE_SYSTEM_PROMPT.contains("同作用域同类型"));
        assert!(MERGE_SYSTEM_PROMPT.contains("equivalent 取 false"));
        assert!(MERGE_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(MERGE_SYSTEM_PROMPT.contains(r#"{"equivalent": true, "reason": "一句话依据"}"#));
    }

    #[test]
    fn parse_verdict_accepts_bare_fenced_and_defaulted_reason() {
        let v = parse_verdict(r#"{"equivalent":true,"reason":"两条均陈述同一规则"}"#).unwrap();
        assert!(v.equivalent);
        assert_eq!(v.reason, "两条均陈述同一规则");
        // ```json 围栏 + 尾随 ```：正常解析
        let fenced =
            parse_verdict("```json\n{\"equivalent\":false,\"reason\":\"细节互补\"}\n```").unwrap();
        assert!(!fenced.equivalent);
        // 无语言标注围栏 + 前后空白 + reason 缺省（容忍为空串）
        let bare = parse_verdict("  ```\n{\"equivalent\":false}\n```  ").unwrap();
        assert!(!bare.equivalent);
        assert_eq!(bare.reason, "");
    }

    #[test]
    fn parse_verdict_tolerates_chitchat_around_fenced_object() {
        // verdict JSON 前后夹闲聊文本 + 围栏 → 首 { 到末 } 切片提取后正常解析
        let chatty = "比对完成，结论：\n```json\n{\"equivalent\":true,\"reason\":\"陈述同一条经验\"}\n```\n如需复核请查看原文。";
        let v = parse_verdict(chatty).unwrap();
        assert!(v.equivalent);

        // 无围栏、纯前后闲聊
        let bare = "结论：{\"equivalent\":false} 完毕。";
        assert!(!parse_verdict(bare).unwrap().equivalent);
    }

    #[test]
    fn parse_verdict_rejects_bad_json_and_missing_or_typed_field() {
        let e = parse_verdict("not json").unwrap_err();
        assert!(
            e.to_string()
                .contains("not an equivalence verdict JSON object"),
            "{e:#}"
        );
        // 缺 equivalent 键（畸形输出）→ 解析失败
        assert!(parse_verdict(r#"{"reason":"x"}"#).is_err());
        // equivalent 非布尔（类型错）同样解析失败
        assert!(parse_verdict(r#"{"equivalent":"true"}"#).is_err());
        assert!(parse_verdict(r#"{"equivalent":1}"#).is_err());
        // 编码级输出形状（JSON 数组）在归并级是坏输出
        assert!(parse_verdict(r#"[{"body":"..."}]"#).is_err());
    }

    #[test]
    fn ordered_pair_picks_later_created_and_breaks_ties_by_id() {
        let a = mem("01a", "2026-11-15T00:00:00.000000000Z");
        let b = mem("01b", "2026-11-16T00:00:00.000000000Z");
        // created_at 较晚者为后入者，与传入序无关
        let ((e, l), key) = ordered_pair(&a, &b);
        assert_eq!((e.id.as_str(), l.id.as_str()), ("01a", "01b"));
        assert_eq!(key, ("01a".into(), "01b".into()));
        let ((e, l), _) = ordered_pair(&b, &a);
        assert_eq!((e.id.as_str(), l.id.as_str()), ("01a", "01b"));

        // created_at 并列 → id 大者为后入者（确定性并列打破）
        let c = mem("01c", "2026-11-15T00:00:00.000000000Z");
        let d = mem("01d", "2026-11-15T00:00:00.000000000Z");
        let ((e, l), _) = ordered_pair(&d, &c);
        assert_eq!((e.id.as_str(), l.id.as_str()), ("01c", "01d"));

        // 去重键恒为无序 (min_id, max_id)
        let (_, key) = ordered_pair(&b, &a);
        assert_eq!(key, ("01a".into(), "01b".into()));
    }

    #[test]
    fn dream_state_keys_and_watermark_formats() {
        // nm:/mj: 键 = 前缀 + 早者 + 晚者（与事件 payload 的 a/b 同序口径）
        assert_eq!(near_miss_key("01a", "01b"), "nm:01a:01b");
        assert_eq!(rejected_key("01a", "01b"), "mj:01a:01b");
        // 水位 = 成员 modified_at 较晚者（RFC3339 定长字典序即时间序）
        let a = mem("01a", "2026-11-15T00:00:00.000000000Z");
        let mut b = mem("01b", "2026-11-14T00:00:00.000000000Z");
        b.modified_at = "2026-11-17T00:00:00.000000000Z".into();
        assert_eq!(pair_watermark(&a, &b), "2026-11-17T00:00:00.000000000Z");
        assert_eq!(pair_watermark(&b, &a), "2026-11-17T00:00:00.000000000Z");
    }

    #[test]
    fn rejected_memo_parse_and_chain_marker_count() {
        // 代数在前、首个 `:` 分隔（RFC3339 里的 `:` 不影响解析）
        assert_eq!(
            parse_rejected_memo("2:2026-11-16T23:38:54.225599000Z"),
            Some((2, "2026-11-16T23:38:54.225599000Z".to_string()))
        );
        assert_eq!(parse_rejected_memo("1:none"), Some((1, "none".to_string())));
        // 畸形值（无分隔/代数非数字）→ None（调用方按首次检测保守抑制）
        assert_eq!(parse_rejected_memo("2026-11-16T23:38:54Z"), None);
        assert_eq!(parse_rejected_memo("x:wm"), None);

        // M30 判重锚（spec §B1）双前缀锁定：新锚早入者链 superseded 落款 +
        // 存量锚晚入者链旧 merge candidate 落款
        assert_eq!(MERGE_SUPERSEDED_PREFIX, "merge: superseded by ");
        assert_eq!(MERGE_REASON_PREFIX, "merge candidate: ~");

        // 代数 = 早入者链中指向该晚者的 superseded 落款条数（VersionRow =
        // version_no/actor/reason/at/snapshot）——同对两次落款 = 两代归并
        // （翻案后再归并各 +1）
        let e_chain: Vec<lingtai_store::backend::VersionRow> = vec![
            (
                1,
                "dream".into(),
                Some("merge: superseded by 01b".into()),
                "t1".into(),
                String::new(),
            ),
            (
                2,
                "human:ui".into(),
                Some("翻案".into()),
                "t2".into(),
                String::new(),
            ),
            (
                3,
                "dream".into(),
                Some("merge: superseded by 01b".into()),
                "t3".into(),
                String::new(),
            ),
            (
                4,
                "dream".into(),
                Some("merge: superseded by 01z".into()),
                "t4".into(),
                String::new(),
            ),
        ];
        assert_eq!(
            chain_marker_count(&e_chain, MERGE_SUPERSEDED_PREFIX, "01b"),
            2,
            "同对两次落款 = 两代归并"
        );
        assert_eq!(
            chain_marker_count(&e_chain, MERGE_SUPERSEDED_PREFIX, "01z"),
            1,
            "指向别的晚者不计入本对"
        );
        assert_eq!(
            chain_marker_count(&e_chain, MERGE_SUPERSEDED_PREFIX, "01c"),
            0,
            "无落款 = 未曾归并"
        );

        // 存量兼容：晚入者链旧前缀落款（M30 前人工否决对）照常识别
        let l_chain: Vec<lingtai_store::backend::VersionRow> = vec![
            (
                1,
                "dream".into(),
                Some("merge candidate: ~01a".into()),
                "t1".into(),
                String::new(),
            ),
            (
                2,
                "human".into(),
                Some("误判".into()),
                "t2".into(),
                String::new(),
            ),
        ];
        assert_eq!(
            chain_marker_count(&l_chain, MERGE_REASON_PREFIX, "01a"),
            1,
            "存量旧落款兼容识别"
        );
        assert_eq!(
            chain_marker_count(&l_chain, MERGE_REASON_PREFIX, "01z"),
            0,
            "指向别的早者不计入"
        );

        // 两前缀互不误命中（superseded 落款不会被存量锚数到，反之亦然）
        assert_eq!(chain_marker_count(&e_chain, MERGE_REASON_PREFIX, "01b"), 0);
        assert_eq!(
            chain_marker_count(&l_chain, MERGE_SUPERSEDED_PREFIX, "01a"),
            0
        );
    }
}
