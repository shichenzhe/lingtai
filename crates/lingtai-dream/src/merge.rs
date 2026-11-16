//! 归并级（merge pass，brief M5-T3）：等价记忆对 → conflict 人工裁决提议。
//!
//! 一轮流程（spec §12.2-2，裁定 R-M5-2：**零新实体**，复用 conflict 流）：
//!
//! 1. **窗口**：最近 `scan` 条 active 记忆（`list_memories`，全类型全
//!    scope——归并不限于 episodic，semantic 等批准后类型同样可重复）。
//!    conflict/audit 已置位者（conflict/archived/pending）非 active 天然
//!    不参与——状态过滤是幂等机制的一半：被本级置 conflict 的成员下一轮
//!    自动退出窗口，悬挂期间同对不会重复置位。
//! 2. **分组 + 近邻对**：同 scope 同 type 才可能等价，组内取近邻——有
//!    向量行的成员走既有 [`StoreBackend::knn`]（k=3，brief 指定；带
//!    `KnnFilter` 下推本组 type/scope + active，R-M4-1 pre-filter），
//!    命中过滤回组内、去自身后取前 3 成对；无向量行的成员退化 BM25
//!    交叉检索近似（以 `title+空行+body` 为查询，实现取简：单向成对
//!    即入集——与 knn 路径同为单向，去重对集吸收双向重复，不设分阈
//!    ——BM25 分值随语料漂移，等价与否由 LLM 兜底裁决）。查询语法解析
//!    失败的成员（正文含 `word:` 前缀/不成对引号等）按孤立点单点跳过
//!    （warn），不上抛整轮（T2 fix Important-1 同模式）。
//!    近邻对集随后过**人工否决滤除**（[`filter_rejected`]，fix
//!    Important-1）：后入者版本链中已存在 `merge candidate: ~<该早者id>`
//!    快照的对 = 该对曾提议且人工已否决（翻回 active）→ 整对剔除，
//!    不送 LLM、不计数、不落事件——幂等机制的另一半（否则人工否决
//!    刷 modified_at 把被否决者浮回窗口顶，同一内容每轮重送重判，
//!    人工无限复读，终审语义失效）。早者不同（历史 reason 指向别的
//!    id）= 新对，照常送裁。
//! 3. **LLM 裁决** `{"equivalent": bool, "reason": "..."}` 逐对进行：
//!    - **equivalent=true**：后入者（created_at 较晚；并列取 id 大者，
//!      结果确定）`set_status(Conflict, "dream", "merge candidate: ~<早者id>")`
//!      （门面调用，索引同步 R-M2-4；旧行快照进版本链，UI `/review`
//!      冲突段即见，人工终审）。**dream 绝不自动归档**——裁决权在人。
//!      同一成员在本轮多个等价对中只置位一次（避免重复版本快照），
//!      后续对幂等跳过。
//!    - **equivalent=false**（近邻但不等价）：near_miss——只计数 +
//!      `dream.merge` 事件 payload 记对（早者/晚者 id + LLM 依据），
//!      不动状态，供人工翻。
//!
//! 失败分类沿编码级（encode.rs）：单对失败（HTTP 4xx/5xx、JSON 解析
//! 失败）→ 计数跳过；ChatClient 不可达（连接错误）→ 整轮 `Err`
//! （无水位，下轮重扫最近窗口）；`scan=0` → 全零报告（归并级整体
//! 关闭，与 `audit_sample=0` 同语义）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::Lingtai;
use lingtai_core::backend::KnnFilter;
use lingtai_core::index::MemFilter;
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{Memory, MemoryStatus, NewEvent};

use crate::encode::{is_unreachable, search_text, strip_code_fence};

/// 归并级 system prompt（中文常量；输出形状 brief M5-T3 指定，勿改动措辞）。
pub const MERGE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆归并器。给你两条同作用域同类型的记忆，判断它们是否为语义等价的重复条目——陈述的是同一条经验，保留其一即可。
只是相近但各有价值（互补细节、不同侧面）时 equivalent 取 false；确属重复条目时取 true。
输出：仅一个 JSON 对象 {\"equivalent\": true, \"reason\": \"一句话依据\"}，无其他文字。";

/// 每位成员取的近邻个数（brief 指定 knn(3)）。
const NEIGHBOR_K: usize = 3;
/// 归并级单对裁决的 max_tokens（一个裁决对象 + 一句依据，与纠错级同额）。
const MERGE_MAX_TOKENS: u32 = 1024;
/// 等价对置 conflict 的 reason 前缀（裁定 R-M5-2）：`merge candidate: ~<早者id>`
/// ——`~` 即"近似于"，早者 id 是建议保留件；前缀即人工可 grep 的幂等落款。
const MERGE_REASON_PREFIX: &str = "merge candidate: ~";

/// 归并级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// 送 LLM 裁决的去重近邻对数。
    pub pairs_scanned: usize,
    /// 置为 conflict（merge candidate）的成员数（同一成员本轮多对只计一次）。
    pub conflicts_flagged: usize,
    /// 近邻但 LLM 判不等价的对数（不动状态，事件 payload 记对）。
    pub near_misses: usize,
    pub skipped_llm_error: usize,
    pub skipped_parse_fail: usize,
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

/// 单轮归并：窗口分组 → knn/BM25 近邻对 → 逐对 LLM 裁决 → 等价对后入者
/// 置 conflict（人工终审）。返回 `Err` 仅当整轮不可达（连接错误）或底账
/// 读写失败——**无水位**（Err 后下一轮重扫最近窗口）。`scan=0` → 全零
/// 报告（归并级整体关闭，不落事件）。
pub async fn merge_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    scan: usize,
) -> anyhow::Result<MergeReport> {
    let mut report = MergeReport::default();
    if scan == 0 {
        return Ok(report);
    }

    // 1. 窗口：最近 scan 条 active 记忆（conflict/audit 置位者非 active，
    //    天然不参与——状态过滤是幂等机制的一半，另一半见 filter_rejected）
    let limit = u32::try_from(scan).unwrap_or(u32::MAX);
    let window = lt
        .store
        .list_memories(None, Some(&MemoryStatus::Active), None, limit, 0)
        .await?;

    // 2. 同 scope 同 type 分组 → knn(3)/BM25 近邻对（去重、序确定）→
    //    人工否决过的同对剔除（fix Important-1：不送 LLM、不计数）
    let pairs = neighbor_pairs(&lt, &window).await?;
    let pairs = filter_rejected(&lt, pairs).await?;

    // 3. 逐对 LLM 裁决
    let mut near_miss_pairs: Vec<serde_json::Value> = Vec::new();
    // 本轮已置 conflict 的成员（同一成员出现在多个等价对的晚侧时只置位
    // 一次，避免重复版本快照——置位后状态即 conflict，下一轮窗口自然排除）
    let mut flagged: HashSet<String> = HashSet::new();
    for (earlier, later) in &pairs {
        report.pairs_scanned += 1;
        // 成员 title/body 足够判定等价；a=先入者、b=后入者（序仅影响呈现）
        let user = serde_json::json!({
            "a": {"title": earlier.title, "body": earlier.body},
            "b": {"title": later.title, "body": later.body},
        });
        let raw = match chat
            .complete(MERGE_SYSTEM_PROMPT, &user.to_string(), MERGE_MAX_TOKENS)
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
                if flagged.contains(&later.id) {
                    tracing::debug!(memory_id = %later.id,
                        "dream merge: later member already flagged this round; idempotent skip");
                    continue;
                }
                let reason = format!("{MERGE_REASON_PREFIX}{}", earlier.id);
                // 门面 set_status（R-M2-4）：store 落定后同步索引，conflict
                // 即时对检索不可见；旧行快照进版本链，/review 冲突段附
                // reason 供人工终审
                lt.set_status(&later.id, MemoryStatus::Conflict, "dream", &reason)
                    .await?;
                flagged.insert(later.id.clone());
                tracing::debug!(memory_id = %later.id, keep = %earlier.id,
                    "dream merge: equivalent pair; later member flagged for review");
                report.conflicts_flagged += 1;
            }
            Ok(v) => {
                // 近邻但不等价：不动状态，事件 payload 记对供人工翻
                report.near_misses += 1;
                near_miss_pairs.push(serde_json::json!({
                    "a": earlier.id,
                    "b": later.id,
                    "reason": v.reason,
                }));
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
            "conflicts_flagged": report.conflicts_flagged,
            "near_misses": report.near_misses,
            "skipped_llm_error": report.skipped_llm_error,
            "skipped_parse_fail": report.skipped_parse_fail,
            "near_miss_pairs": near_miss_pairs,
        });
        lt.store
            .append_event(&NewEvent {
                kind: "dream.merge".into(),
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
///   active，R-M4-1——被过滤项不占槽位），命中过滤回组内、去自身后取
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
/// 整轮 Err"上抛，与 encode/audit 同口径。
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
            type_: Some(type_.clone()),
            scope: Some(scope.clone()),
            statuses: vec![MemoryStatus::Active],
        };
        let mem_filter = MemFilter {
            type_: Some(type_),
            status: Some(MemoryStatus::Active),
            scope: Some(scope.clone()),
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
                // BM25 退化：检索量取组大小（先过滤回组内再截前 K）
                match lt.search(&search_text(m), &mem_filter, members.len()) {
                    Ok(hits) => hits
                        .into_iter()
                        .filter(|h| h.id != m.id && by_id.contains_key(h.id.as_str()))
                        .take(NEIGHBOR_K)
                        .map(|h| h.id)
                        .collect(),
                    Err(e) => {
                        // 坏查询文本成员单点孤立（warn），不上抛整轮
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

/// 人工否决过的同对不重提（fix Important-1）：等价对置位后人工经
/// `/review` 把后入者翻回 active（"误判"裁决）时，`set_status` 刷新
/// modified_at → 被否决者浮回 `modified_at DESC` 窗口顶，而其文本/
/// 向量未变 → 同一近邻对每轮重现、同一内容反复送 LLM 重判等价、反复
/// 置 conflict——人工无限复读，终审语义失效。
///
/// 链式读法落 brief 幂等条目：后入者版本链（[`Lingtai::versions_of`]，
/// 与 UI 回滚同源）中已存在 reason == `merge candidate: ~<早者id>` 的
/// 快照 = **该对**曾提议且此后被人工翻回（仍在 active 窗口 = 否决而非
/// 采纳）→ 整对从候选集剔除：不送 LLM、不进任何 [`MergeReport`] 计数
/// （五字段冻结）、不落事件，warn 一行含对双方 id。早者不同（历史
/// reason 指向别的 id）= 新对，照常送裁。每后入者一条版本链一次取全，
/// 对内查集合。
async fn filter_rejected(
    lt: &Lingtai,
    pairs: Vec<(Memory, Memory)>,
) -> anyhow::Result<Vec<(Memory, Memory)>> {
    // 后入者 id → 该后入者已被提议过的早者 id 集（历史 reason 前缀剥出）
    let mut rejected_by: HashMap<String, HashSet<String>> = HashMap::new();
    for (_, later) in &pairs {
        if rejected_by.contains_key(&later.id) {
            continue;
        }
        let mut earlier_ids = HashSet::new();
        for (_, _, reason, _) in lt.versions_of(&later.id).await? {
            if let Some(id) = reason
                .as_deref()
                .and_then(|r| r.strip_prefix(MERGE_REASON_PREFIX))
            {
                earlier_ids.insert(id.to_string());
            }
        }
        rejected_by.insert(later.id.clone(), earlier_ids);
    }
    let mut out = Vec::with_capacity(pairs.len());
    for (earlier, later) in pairs {
        if rejected_by
            .get(&later.id)
            .is_some_and(|ids| ids.contains(&earlier.id))
        {
            tracing::warn!(earlier = %earlier.id, later = %later.id,
                "dream merge: pair already proposed and human-rejected; skip re-proposal");
            continue;
        }
        out.push((earlier, later));
    }
    Ok(out)
}

/// 对内定先后：created_at 较晚者为后入者（等价时的置 conflict 侧）；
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
    use lingtai_core::model::MemoryType;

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
}
