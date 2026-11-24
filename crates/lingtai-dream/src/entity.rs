//! 实体级（entity pass，M46，spec 2026-11-24 实体图谱，dream 序列
//! link 之后同轮）：水位驱动的**实体-关系图**生产——LLM 从新记忆抽
//! 三元组，规范化合并落库（Mem0 方式，lingtai 加溯源）。
//!
//! 一轮流程（逐 owner 同构，沿 M18 逐 owner 水位模式；link pass 形态
//! 参照——本 pass 输入是**记忆**不是 transcripts，owners 集 = memories
//! 中 `personal:` 前缀持有者经 [`crate::encode::owner_of_scope_str`]
//! 逆映射，[`DEFAULT_OWNER`] 恒等锚——见 link 模块文档的映射论证，
//! `ent:` 键族是本 pass 私有命名空间，无跨 pass 耦合、无旧键迁移）：
//!
//! 1. **扫描集** = 本人 scope、status=**active**、`created_at > 水位`的
//!    新记忆（brief 冻结「新 active 记忆」；`(created_at, id)` ASC 确定
//!    序）。**非 active 行（pending/conflict/archived）不是本 pass 的
//!    输入集**：既不屏障也不推进水位——pending 提议（promote/upgrade
//!    低置信产物）在本人水位之后转 active 时（created_at 仍 > 水位的
//!    尾部常见态）下一轮自然补扫；被更晚 active 行越过水位的转正行是
//!    接受边界（与「扫描后编辑内容不重抽」同族的一次性抽取语义，
//!    spec §2.2 从简起步；modified_at 域重触发递延）。
//! 2. **抽取**（逐记忆单调用）：title/body 恒脱敏（M11 安全默认——本
//!    pass 签名无 redact 开关，link 同款保守恒脱敏）+ 截断（title 120 /
//!    body 480）→ [`ENTITY_SYSTEM_PROMPT`]（约束：实体名规范化小写
//!    〔与 [`normalize_entity_name`] 口径一致〕、predicate ≤4 词短动词/
//!    介词短语、无关系输出空数组、每记忆实体数上限 8 防爆炸、实体限
//!    名词性独立对象〔字段名/参数名/状态值/锚点号/纯数值不抽〕、名须
//!    具体自含〔裸短缩写撞名泛化防治〕——后两则 M47 C-1 人审瑕疵反推）
//!    → 输出
//!    JSON 对象 `{"entities":[{"name","type"}],"relations":
//!    [{"src","predicate","dst"}]}`。
//! 3. **清洗**（M17/M21 纪律）：先 [`strip_code_fence`] 提取载荷（容忍
//!    围栏与前后闲聊），整体非 JSON 对象 → 该记忆 parse_fail 计数跳过；
//!    **逐条目**清洗（单条非法剔除不废整记忆）：实体名 trim + 归一 +
//!    超长截断（120 chars）、空名/超上限（8）/归一后重名剔除并计
//!    `skipped_invalid`；关系谓词 trim + 截断（64 chars）、空谓词/自环
//!    （src==dst 抽取伪影，T1 写入面同口径拒绝）/悬空端点（未在本记忆
//!    实体集内）剔除同计。**空数组 = 正常**（无关系不报错，计
//!    `no_relations` 可见性）。
//! 4. **合并落库**（T1 四法）：实体名集先 [`StoreBackend::entities_for`]
//!    探测既有行（created/merged 计数分账），逐条
//!    [`StoreBackend::upsert_entity`]（同 scope 同归一名幂等复用既有 id，
//!    type NULL 填充单调）；关系经端点名 → 实体 id 解析后
//!    [`StoreBackend::insert_relation`]（`(src_id, dst_id, predicate,
//!    source_memory_id)` 四元主键幂等——**同记忆重抽不重复建行**；计数
//!    面是写入调用数，幂等重落在表上零重复行）。scope = 记忆自身的
//!    scope（M18：跨 scope 同名是不同实体行）。方向不折叠（A→B 与 B→A
//!    是不同事实，spec §2.1）。
//! 5. **水位**（`ent:o:<owner>` 新键族，首扫全量）：值 = 本人 active 新
//!    集最大 created_at。**逐条失败不回退**（编码级纪律）：单记忆
//!    HTTP 4xx/5xx（`skipped_llm_error`）与坏 JSON（`skipped_parse_fail`）
//!    计数跳过、水位照常推进——毒记忆不得永久卡住整条记忆流；唯
//!    ChatClient 整轮不可达（连接错误含 DNS）→ `Err` 返回（水位不动，
//!    下轮重试同窗）。空新集 = 稳态安静（零 LLM 零事件零水位写）。
//! 6. **事件** `dream.entity` 逐 owner 一条（非全零轮才落；payload 带
//!    owner + 全计数，additive 键）。
//!
//! 降级铁则：`enabled = false` → 整体 skip（`skipped_reason =
//! "disabled"`，零写入零报错零 LLM——配置关是安静态不 warn，缺省 false
//! 的成本闸门：逐记忆 LLM 调用须显式开启）；chat 缺席 → 整体 skip
//! （`skipped_reason = "no chat"`，单次 warn 稳态安静——本 pass 无规则
//! 降级通道，抽取器缺席即无产物，promote 同款）。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use anyhow::Context as _;
use lingtai_core::Lingtai;
use lingtai_core::backend::normalize_entity_name;
use lingtai_core::llm::ChatClient;
use lingtai_core::model::{Memory, MemoryStatus, NewEvent};
use lingtai_core::redact::redact_text;

use crate::encode::{
    DEFAULT_OWNER, is_unreachable, owner_of_scope_str, scope_of_owner, strip_code_fence,
    truncate_chars,
};

/// 实体级 system prompt（中文常量；输出形状 spec §2.1 指定——实体/关系
/// 双数组 JSON 对象）。约束六则：实体名规范化小写（与
/// [`normalize_entity_name`] 口径一致）、predicate 短动词/介词短语
/// （≤4 词）、无关系输出空数组、每记忆实体数上限 8、实体限名词性独立
/// 对象（字段名/参数名/状态值/测试锚点号/纯数值不抽——M47 C-1 字段
/// 实体化防治）、实体名具体自含（裸短缩写撞名泛化防治——M47 C-1）。
pub const ENTITY_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的实体抽取器。给你一条记忆（标题与正文），从中抽取实体及实体间关系，供知识图谱使用。
实体是记忆里提到的具体名词：人、组织、项目、技术、模块、地点、决策主题等；实体名用规范化小写形式（如 PostgreSQL 记作 postgresql），不要用代词。
实体必须是名词性的概念、事物、人物、项目、技术这类独立对象，不是文本里的技术性记号：字段名、参数名、状态值（如 vec、pending）、测试锚点号（如 m2:175）、纯数值（如 365）一律不抽。
实体名要具体自含：脱离这条记忆也能辨识所指；避免 t2 这类多里程碑撞名的裸短缩写，优先用完整名或带上下文限定（如 M42 T2 记作 m42 t2，而不是裸 t2）。
关系谓词用不超过 4 个词的短动词或介词短语（如 使用、迁移到、负责、位于）。
只依据给出的记忆抽取，不得臆造；没有值得记录的关系就输出空数组，不要硬造。
每条记忆最多抽取 8 个实体，只取最重要的。
输出：仅一个 JSON 对象 {\"entities\": [{\"name\": \"postgresql\", \"type\": \"技术\"}], \"relations\": [{\"src\": \"lingtai\", \"predicate\": \"使用\", \"dst\": \"postgresql\"}]}，无其他文字。type 可省略，或用简短分类（人/组织/项目/技术/模块/地点/主题）。";

/// 单记忆抽取调用的 max_tokens（双数组小对象，远小于 link 批量块）。
const ENTITY_MAX_TOKENS: u32 = 2048;

/// 每记忆实体数上限（防爆炸：长记忆的实体瀑布——超限条目剔除计数）。
const MAX_ENTITIES_PER_MEMORY: usize = 8;

/// 实体名截断上限（chars，按字符边界——title 同额）。
const MAX_ENTITY_NAME_CHARS: usize = 120;

/// 实体 type 截断上限（受控短分类词）。
const MAX_TYPE_CHARS: usize = 40;

/// 关系谓词截断上限（prompt 约束 ≤4 词，清洗面硬上限防无界长文）。
const MAX_PREDICATE_CHARS: usize = 64;

/// 抽取输入（title/body）的截断上限（link 成员字段同额：120/480）。
const MAX_TITLE_CHARS: usize = 120;
const MAX_BODY_CHARS: usize = 480;

/// dream_state 水位键（M46，逐 owner 命名空间沿 M18 模式）：
/// `ent:o:<owner>` → 值 = 该 owner 处理窗内本人 **active** 记忆最大
/// created_at（首扫缺省 = 全量候选；无旧键迁移——本键族 entity pass
/// 私有）。
pub fn entity_memo_key(owner: &str) -> String {
    format!("ent:o:{owner}")
}

/// 实体级一轮报告（聚合 = 各 owner 之和；`skipped_reason` 仅整轮 skip
/// 态非 None——"disabled" / "no chat"）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntityReport {
    /// 本轮实际进入处理的 owner 数（owners 集大小）。
    pub owners: usize,
    /// 进入抽取处理的记忆条数（active 新集大小）。
    pub memories_scanned: u64,
    /// 新建实体行数（upsert 未命中既有 (scope, 归一名)）。
    pub entities_created: u64,
    /// 合并命中既有实体行数（幂等复用 id）。
    pub entities_merged: u64,
    /// 落图关系条数（写入调用数——四元主键幂等，重抽零重复行）。
    pub relations_created: u64,
    /// 清洗后零关系的记忆条数（空抽取 = 正常，非错误）。
    pub no_relations: u64,
    /// 单记忆 LLM 调用失败（HTTP 4xx/5xx）计数跳过。
    pub skipped_llm_error: u64,
    /// 单记忆输出不可解析（非 JSON 对象）计数跳过。
    pub skipped_parse_fail: u64,
    /// 清洗剔除的条目数（坏实体/坏关系/超上限/自环/悬空端点/归一重名）。
    pub skipped_invalid: u64,
    /// 整轮 skip 原因（"disabled" | "no chat"）；正常轮 None。
    pub skipped_reason: Option<String>,
}

/// 单 owner 一轮的计数（聚合进 [`EntityReport`]）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct OwnerRep {
    memories_scanned: u64,
    entities_created: u64,
    entities_merged: u64,
    relations_created: u64,
    no_relations: u64,
    skipped_llm_error: u64,
    skipped_parse_fail: u64,
    skipped_invalid: u64,
}

/// 清洗后的受控实体形态（name 已 trim + 归一 + 截断）。
#[derive(Debug, Clone, PartialEq)]
struct CleanEntity {
    name: String,
    type_: Option<String>,
}

/// 清洗后的受控关系形态（端点名已归一，且保证在实体集内）。
#[derive(Debug, Clone, PartialEq)]
struct CleanRelation {
    src: String,
    predicate: String,
    dst: String,
}

/// 单轮实体抽取（M46，link 之后同轮）：owners 集各自「扫新 active →
/// LLM 抽三元组 → 清洗 → 规范化合并落图 → 推进本人水位并落本人事件」。
/// 返回**聚合报告**（各 owner 计数之和）；返回 `Err` 仅当 ChatClient 整轮
/// 不可达（连接错误——含尚未处理的后续 owner，水位不动，下轮重试）或
/// 底账读写失败。降级铁则：`enabled = false` 整体 skip（安静，零 LLM）；
/// chat 缺席整体 skip（单次 warn）。
pub async fn entity_pass(
    lt: Arc<Lingtai>,
    chat: Option<ChatClient>,
    enabled: bool,
) -> anyhow::Result<EntityReport> {
    let mut total = EntityReport::default();
    if !enabled {
        // 配置关（缺省态）：整体 skip——零写入零 LLM 零报错（安静，不
        // warn：显式关是合法稳态，audit_on_write=false 同款零噪音）
        total.skipped_reason = Some("disabled".into());
        return Ok(total);
    }
    let Some(chat) = chat else {
        // 降级铁则：无抽取器 → 整体 skip（本 pass 无规则降级通道）。
        // 稳态安静：单次 warn（进程生命周期），后续轮零日志零写入。
        warn_no_chat_once();
        total.skipped_reason = Some("no chat".into());
        return Ok(total);
    };

    // owners 集 + 记忆全量快照（个人规模全表拉取，link/profile 先例）：
    // owners = personal 持有者逆映射（恒等锚论证见 link 模块文档——实体
    // 图谱的输入是记忆不是 transcripts，不并 transcript_owners()）
    let mut owners: BTreeSet<String> = BTreeSet::new();
    let all = lt
        .store
        .list_memories(None, None, None, u32::MAX, 0)
        .await?;
    for m in &all {
        if let Some(owner) = owner_of_scope_str(&m.scope, DEFAULT_OWNER) {
            owners.insert(owner);
        }
    }

    for owner in &owners {
        let rep = entity_owner(&lt, &chat, owner, &all).await?;
        total.owners += 1;
        total.memories_scanned += rep.memories_scanned;
        total.entities_created += rep.entities_created;
        total.entities_merged += rep.entities_merged;
        total.relations_created += rep.relations_created;
        total.no_relations += rep.no_relations;
        total.skipped_llm_error += rep.skipped_llm_error;
        total.skipped_parse_fail += rep.skipped_parse_fail;
        total.skipped_invalid += rep.skipped_invalid;
    }
    Ok(total)
}

/// 无 chat 的单次 warn（进程生命周期只提示一次，promote 同款——稳态
/// 不刷屏）。
fn warn_no_chat_once() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            "dream entity 空转：未配置 llm.chat（三元组抽取器缺席，整体 skip；\
             单次提示，配置后重启生效）"
        );
    }
}

/// 单 owner 一轮抽取（[`entity_pass`] 的逐 owner 内核）：本人水位读取 →
/// 新 active 记忆逐条「LLM 抽取 → 清洗 → 合并落图」→ 推进水位 → 落本人
/// 事件。空新集 = 稳态安静（零 LLM 零事件零水位写）。
async fn entity_owner(
    lt: &Arc<Lingtai>,
    chat: &ChatClient,
    owner: &str,
    all: &[Memory],
) -> anyhow::Result<OwnerRep> {
    let mut report = OwnerRep::default();
    let scope = scope_of_owner(owner, DEFAULT_OWNER);
    let wm_key = entity_memo_key(owner);
    let wm = lt.store.get_dream_state(&wm_key).await?;

    // 新记忆 = 本人 scope、active、created_at > 水位（非 active 行不是
    // 输入集——见模块文档第 1 条的补扫/边界语义）；(created_at, id)
    // ASC 确定序
    let mut seeds: Vec<&Memory> = all
        .iter()
        .filter(|m| {
            m.scope == scope
                && m.status == MemoryStatus::Active
                && wm.as_deref().is_none_or(|w| m.created_at.as_str() > w)
        })
        .collect();
    if seeds.is_empty() {
        // 稳态安静（M6 同款）：无新 active 记忆 → 零 LLM 零事件零水位写
        return Ok(report);
    }
    seeds.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));

    for m in &seeds {
        report.memories_scanned += 1;
        // ---- 抽取（单调用）----
        let raw = match chat
            .complete(
                ENTITY_SYSTEM_PROMPT,
                &extraction_payload(m),
                ENTITY_MAX_TOKENS,
            )
            .await
        {
            Ok(raw) => raw,
            Err(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：水位不动（尚未写回），下轮重试同窗
                    anyhow::bail!(
                        "dream entity round aborted at owner {owner}: chat unreachable: {e:#}"
                    );
                }
                // HTTP 4xx/5xx：单记忆失败计数跳过（不阻断 pass、不回退
                // 水位——编码级纪律，毒记忆不卡流）
                tracing::warn!(owner, memory_id = %m.id, error = %e,
                    "dream entity: chat call failed; skip memory");
                report.skipped_llm_error += 1;
                continue;
            }
        };
        // ---- 清洗（M17 纪律：逐条目剔除不废整记忆）----
        let (entities, relations, invalid) = match clean_extraction(&raw) {
            Ok(x) => x,
            Err(e) => {
                tracing::warn!(owner, memory_id = %m.id, error = %e,
                    "dream entity: LLM output not parseable; skip memory");
                report.skipped_parse_fail += 1;
                continue;
            }
        };
        report.skipped_invalid += invalid;
        if relations.is_empty() {
            // 空数组 = 正常（无关系不报错）：可见性计数
            report.no_relations += 1;
        }
        // ---- 合并落库（T1 四法；scope = 记忆自身的 scope）----
        // created/merged 分账：先探测既有行（归一名命中集）
        let names: Vec<String> = entities.iter().map(|e| e.name.clone()).collect();
        let existing: HashSet<String> = lt
            .store
            .entities_for(&scope, Some(&names))
            .await?
            .into_iter()
            .map(|e| e.name)
            .collect();
        let mut id_by_name: HashMap<String, String> = HashMap::new();
        for e in &entities {
            let id = lt
                .store
                .upsert_entity(&e.name, &scope, e.type_.as_deref())
                .await?;
            if existing.contains(&e.name) {
                report.entities_merged += 1;
            } else {
                report.entities_created += 1;
            }
            id_by_name.entry(e.name.clone()).or_insert(id);
        }
        for r in &relations {
            let (src, dst) = (
                &id_by_name[&r.src],
                &id_by_name[&r.dst], // 清洗保证端点在实体集内
            );
            lt.store
                .insert_relation(src, dst, &r.predicate, &m.id, &scope)
                .await?;
            report.relations_created += 1;
        }
        tracing::debug!(memory_id = %m.id, owner,
            entities = entities.len(), relations = relations.len(),
            "dream entity: triples landed");
    }

    // ---- 水位推进：本人 active 新集最大 created_at ----
    // 逐条失败不回退（编码级纪律）：失败记忆本轮已消费，不重试
    let w_prime = seeds.iter().map(|s| s.created_at.as_str()).max();
    if let Some(w) = w_prime {
        lt.store.set_dream_state(&wm_key, w).await?;
    }

    // ---- 事件（非全零轮才落，逐 owner additive）----
    if report != OwnerRep::default() {
        let payload = serde_json::json!({
            "owner": owner,
            "memories_scanned": report.memories_scanned,
            "entities_created": report.entities_created,
            "entities_merged": report.entities_merged,
            "relations_created": report.relations_created,
            "no_relations": report.no_relations,
            "skipped_llm_error": report.skipped_llm_error,
            "skipped_parse_fail": report.skipped_parse_fail,
            "skipped_invalid": report.skipped_invalid,
        });
        lt.store
            .append_event(&NewEvent {
                kind: "dream.entity".into(),
                actor: "dream".into(),
                payload,
            })
            .await?;
    }
    Ok(report)
}

/// 抽取输入 payload（恒脱敏 + 截断后的受控形态；link 成员字段同款）：
/// `{"title": ... | null, "body": "..."}`。
fn extraction_payload(m: &Memory) -> String {
    let title = m.title.as_deref().map(|t| redact_text(t).0);
    let body = redact_text(&m.body).0;
    let title = title.as_deref().map(|t| truncate_chars(t, MAX_TITLE_CHARS));
    let body = truncate_chars(&body, MAX_BODY_CHARS);
    serde_json::json!({"title": title, "body": body}).to_string()
}

/// LLM 输出条目的宽松形状（逐条目解析——M17 纪律：单条非法不整体失败；
/// type 可缺省/为 null）。
#[derive(serde::Deserialize)]
struct RawEntity {
    name: String,
    #[serde(default, rename = "type")]
    type_: Option<String>,
}

#[derive(serde::Deserialize)]
struct RawRelation {
    src: String,
    predicate: String,
    dst: String,
}

/// 解析并清洗 LLM 抽取输出：先提取 JSON 载荷切片（复用编码级
/// [`strip_code_fence`]——容忍围栏与前后闲聊），整体须为 JSON **对象**
/// （否则 Err——调用方 parse_fail 计数跳过该记忆）；`entities`/
/// `relations` 两键缺省容忍为空（空数组 = 正常），键在而型错（非数组）
/// 计一条 invalid。逐条目清洗（剔除计数不整体失败）：
/// - 实体：名 trim → [`normalize_entity_name`] 归一 → 超长截断
///   （120 chars）；空名 / 超每记忆上限（8，取先来者）/ 归一后重名
///   （keep-first）剔除；type trim + 截断（40 chars），空 → None；
/// - 关系：谓词 trim + 截断（64 chars）、端点名同实体口径归一；空谓词 /
///   空端点 / 自环（src == dst）/ 悬空端点（未在本记忆实体集内——含
///   被上限剔除的实体）剔除。
///
/// 返回 `(实体集, 关系集, 剔除计数)`。
fn clean_extraction(raw: &str) -> anyhow::Result<(Vec<CleanEntity>, Vec<CleanRelation>, u64)> {
    let v: serde_json::Value = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a JSON object of entity extraction")?;
    let obj = v
        .as_object()
        .context("LLM output is not a JSON object of entity extraction")?;
    let mut invalid = 0u64;

    // ---- 实体（keep-first 去重 + 上限）----
    let mut entities: Vec<CleanEntity> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    match obj.get("entities") {
        None => {}
        Some(serde_json::Value::Array(arr)) => {
            for item in arr {
                let Ok(re) = serde_json::from_value::<RawEntity>(item.clone()) else {
                    invalid += 1; // 单条目解析失败：剔除不整体失败
                    continue;
                };
                let name = truncate_chars(
                    &normalize_entity_name(re.name.trim()),
                    MAX_ENTITY_NAME_CHARS,
                )
                .to_string();
                if name.is_empty() {
                    invalid += 1; // 空名实体无合并意义（T1 写入面同口径）
                    continue;
                }
                if entities.len() >= MAX_ENTITIES_PER_MEMORY {
                    invalid += 1; // 上限防爆炸
                    continue;
                }
                if !seen.insert(name.clone()) {
                    invalid += 1; // 归一后重名（PostgreSQL/postgresql）：keep-first
                    continue;
                }
                let type_ = re
                    .type_
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .map(|t| truncate_chars(&t, MAX_TYPE_CHARS).to_string());
                entities.push(CleanEntity { name, type_ });
            }
        }
        Some(_) => invalid += 1, // 键在而型错：计一条 invalid 不废整记忆
    }

    // ---- 关系（端点须在本记忆实体集内）----
    let names: HashSet<&str> = entities.iter().map(|e| e.name.as_str()).collect();
    let norm_endpoint = |s: &str| {
        truncate_chars(&normalize_entity_name(s.trim()), MAX_ENTITY_NAME_CHARS).to_string()
    };
    let mut relations: Vec<CleanRelation> = Vec::new();
    match obj.get("relations") {
        None => {}
        Some(serde_json::Value::Array(arr)) => {
            for item in arr {
                let Ok(rr) = serde_json::from_value::<RawRelation>(item.clone()) else {
                    invalid += 1;
                    continue;
                };
                let src = norm_endpoint(&rr.src);
                let dst = norm_endpoint(&rr.dst);
                let predicate =
                    truncate_chars(rr.predicate.trim(), MAX_PREDICATE_CHARS).to_string();
                if predicate.is_empty()
                    || src.is_empty()
                    || dst.is_empty()
                    || src == dst // 自环：抽取伪影（T1 写入面拒绝同口径）
                    || !names.contains(src.as_str())
                    || !names.contains(dst.as_str())
                {
                    invalid += 1; // 悬空/自环/空谓词剔除
                    continue;
                }
                relations.push(CleanRelation {
                    src,
                    predicate,
                    dst,
                });
            }
        }
        Some(_) => invalid += 1,
    }
    Ok((entities, relations, invalid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lingtai_core::model::MemoryType;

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
        }
    }

    #[test]
    fn system_prompt_constant_locked() {
        // 常量关键措辞抽样锁定（brief 四约束 + M47 C-1 两防线 + 输出形状）
        assert!(ENTITY_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的实体抽取器"));
        assert!(
            ENTITY_SYSTEM_PROMPT.contains("规范化小写"),
            "实体名归一口径"
        );
        assert!(ENTITY_SYSTEM_PROMPT.contains("不超过 4 个词"), "短谓词约束");
        assert!(ENTITY_SYSTEM_PROMPT.contains("空数组"), "无关系不硬造");
        assert!(
            ENTITY_SYSTEM_PROMPT.contains("最多抽取 8 个实体"),
            "防爆上限"
        );
        // M47 C-1 防线一：字段实体化——名词性独立对象排除技术性记号
        //（人审反推：vec/pending/m2:175/365 被当实体抽）
        assert!(ENTITY_SYSTEM_PROMPT.contains("名词性"), "实体须名词性对象");
        assert!(ENTITY_SYSTEM_PROMPT.contains("字段名"), "字段名不抽");
        assert!(ENTITY_SYSTEM_PROMPT.contains("参数名"), "参数名不抽");
        assert!(ENTITY_SYSTEM_PROMPT.contains("状态值"), "状态值不抽");
        assert!(ENTITY_SYSTEM_PROMPT.contains("m2:175"), "锚点号示例锁定");
        assert!(ENTITY_SYSTEM_PROMPT.contains("纯数值"), "数值类排除");
        assert!(ENTITY_SYSTEM_PROMPT.contains("365"), "数值示例锁定");
        // M47 C-1 防线二：撞名泛化——名须具体自含，裸短缩写让位带限定全名
        //（人审反推：t2 跨里程碑撞名合并）
        assert!(ENTITY_SYSTEM_PROMPT.contains("具体自含"), "自含性约束");
        assert!(ENTITY_SYSTEM_PROMPT.contains("裸短缩写"), "短缩写排除");
        assert!(ENTITY_SYSTEM_PROMPT.contains("m42 t2"), "带限定名示例锁定");
        assert!(ENTITY_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(
            ENTITY_SYSTEM_PROMPT
                .contains(r#""entities": [{"name": "postgresql", "type": "技术"}]"#)
        );
        assert!(ENTITY_SYSTEM_PROMPT.contains(
            r#""relations": [{"src": "lingtai", "predicate": "使用", "dst": "postgresql"}]"#
        ));
    }

    #[test]
    fn memo_key_format_owner_namespaced() {
        // M18 逐 owner 模式：ent:o:<owner>；与既有键族
        //（enc:o:/pf:o:/lk:o:/decay_cursor/ug:/nm:/mj:/pv:/gv:）不撞
        assert_eq!(entity_memo_key("default"), "ent:o:default");
        assert_eq!(entity_memo_key("alice"), "ent:o:alice");
        assert_ne!(entity_memo_key("alice"), entity_memo_key("bob"));
        for prefix in [
            "enc:o:", "pf:o:", "lk:o:", "ug:", "nm:", "mj:", "pv:", "gv:",
        ] {
            assert!(!entity_memo_key("default").starts_with(prefix));
        }
    }

    #[test]
    fn clean_extraction_normalizes_names_and_accepts_empty() {
        // 大小写归一（normalize_entity_name 口径）+ type trim
        let (ents, rels, invalid) = clean_extraction(
            r#"{"entities":[{"name":" LingTai ","type":" 项目 "},{"name":"PostgreSQL","type":"技术"}],
                "relations":[{"src":"lingtai","predicate":"使用","dst":"postgresql"}]}"#,
        )
        .unwrap();
        assert_eq!(invalid, 0);
        assert_eq!(
            ents,
            vec![
                CleanEntity {
                    name: "lingtai".into(),
                    type_: Some("项目".into())
                },
                CleanEntity {
                    name: "postgresql".into(),
                    type_: Some("技术".into())
                },
            ]
        );
        assert_eq!(
            rels,
            vec![CleanRelation {
                src: "lingtai".into(),
                predicate: "使用".into(),
                dst: "postgresql".into(),
            }]
        );
        // 端点名同口径归一（模型输出大小写不稳）
        let (_, rels, _) = clean_extraction(
            r#"{"entities":[{"name":"lingtai"},{"name":"postgresql"}],
                "relations":[{"src":"Lingtai","predicate":"使用","dst":"PostGresQL"}]}"#,
        )
        .unwrap();
        assert_eq!(rels[0].src, "lingtai");
        assert_eq!(rels[0].dst, "postgresql");
        // 空数组 = 正常（不报错）：双键缺省容忍为空
        let (e, r, i) = clean_extraction(r#"{"entities":[],"relations":[]}"#).unwrap();
        assert_eq!((e.len(), r.len(), i), (0, 0, 0));
        let (e, r, i) = clean_extraction("{}").unwrap();
        assert_eq!((e.len(), r.len(), i), (0, 0, 0), "键缺省容忍");
    }

    /// M17 清洗纪律：非法值剔除不整体失败——超上限/归一重名/空名/坏类型/
    /// 自环/悬空端点/空谓词各剔各的，合法条目照常存活。
    #[test]
    fn clean_extraction_cleans_invalid_entries_not_whole_output() {
        let mut ents = String::new();
        for i in 0..10 {
            ents.push_str(&format!(r#"{{"name":"e{i}"}},"#));
        }
        // PostgreSQL 在前（占首槽，归一名 postgresql）；同名小写形态随后
        // → 归一重名剔除；e7..e9 超上限剔除（8 槽：postgresql + e0..e6）
        let raw = format!(
            r#"{{"entities":[{{"name":"PostgreSQL"}}, {{"name":"postgresql"}}, {}, {{"name":"   "}}, {{"name":42}}],
                "relations":[{{"src":"e0","predicate":"使用","dst":"PostgreSQL"}},
                             {{"src":"e0","predicate":"使用","dst":"e1"}},
                             {{"src":"e0","predicate":"","dst":"e1"}},
                             {{"src":"e0","predicate":"自指","dst":"e0"}},
                             {{"src":"e0","predicate":"悬空","dst":"ghost"}},
                             {{"src":"e9","predicate":"被上限剔","dst":"e8"}}]}}"#,
            ents.trim_end_matches(',')
        );
        let (entities, relations, invalid) = clean_extraction(&raw).unwrap();
        assert_eq!(entities.len(), 8, "上限 8：postgresql + e0..e6 入选");
        assert_eq!(entities[0].name, "postgresql");
        assert_eq!(
            entities[1..]
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["e0", "e1", "e2", "e3", "e4", "e5", "e6"]
        );
        // e0→postgresql（端点归一命中）与 e0→e1 存活；空谓词/自环/悬空/
        // 被上限剔端点剔除
        assert_eq!(relations.len(), 2, "合法关系存活");
        assert_eq!(
            relations[0],
            CleanRelation {
                src: "e0".into(),
                predicate: "使用".into(),
                dst: "postgresql".into(),
            }
        );
        // 计数：归一重名 1 + 上限 3（e7/e8/e9）+ 空名 1 + 坏类型 1
        // + 空谓词 1 + 自环 1 + 悬空 1 + 被上限剔端点 1 = 10
        assert_eq!(invalid, 10, "剔除逐条计数");
    }

    #[test]
    fn clean_extraction_truncates_long_fields() {
        let long_name = "长".repeat(300);
        let long_pred = "谓".repeat(200);
        let long_type = "类".repeat(100);
        let raw = format!(
            r#"{{"entities":[{{"name":"{long_name}","type":"{long_type}"}}],
                "relations":[{{"src":"{long_name}","predicate":"{long_pred}","dst":"{long_name}"}}]}}"#
        );
        let (entities, _, _) = clean_extraction(&raw).unwrap();
        assert_eq!(
            entities[0].name.chars().count(),
            MAX_ENTITY_NAME_CHARS,
            "名截 120"
        );
        assert_eq!(
            entities[0].type_.as_ref().unwrap().chars().count(),
            MAX_TYPE_CHARS,
            "type 截 40"
        );
        let raw = format!(
            r#"{{"entities":[{{"name":"a"}},{{"name":"b"}}],
                "relations":[{{"src":"a","predicate":"{long_pred}","dst":"b"}}]}}"#
        );
        let (_, relations, _) = clean_extraction(&raw).unwrap();
        assert_eq!(
            relations[0].predicate.chars().count(),
            MAX_PREDICATE_CHARS,
            "谓词截 64"
        );
    }

    #[test]
    fn clean_extraction_accepts_fenced_and_chitchat_rejects_non_object() {
        // 围栏 + 前后闲聊（复用编码级首尾定界提取）
        let chatty =
            "抽取完成：\n```json\n{\"entities\":[{\"name\":\"x\"}],\"relations\":[]}\n```\n以上。";
        let (e, r, i) = clean_extraction(chatty).unwrap();
        assert_eq!((e.len(), r.len(), i), (1, 0, 0));
        // 整体非对象（编码级数组形状 / 纯文本）→ Err（parse_fail 由调用方计数）
        assert!(clean_extraction(r#"[{"name":"x"}]"#).is_err());
        assert!(clean_extraction("not json").is_err());
        // 键在而型错：计 invalid 不废整记忆
        let (e, _, i) = clean_extraction(r#"{"entities":"none","relations":[]}"#).unwrap();
        assert_eq!((e.len(), i), (0, 1));
    }

    #[test]
    fn payload_redacts_and_truncates_member_text() {
        let mut m = mem("01a", "personal:x", "2026-11-20T00:00:00.000000000Z");
        m.title = Some("含密钥 sk-live-abcdef1234567890 的标题".into());
        m.body = "长".repeat(1_000);
        let s = extraction_payload(&m);
        assert!(!s.contains("sk-live-abcdef1234567890"), "title 脱敏");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(
            v["body"].as_str().unwrap().chars().count(),
            MAX_BODY_CHARS,
            "body 截 480 chars"
        );
        // 无 title 的记忆：null 形态（与既有请求体一致）
        m.title = None;
        let v: serde_json::Value = serde_json::from_str(&extraction_payload(&m)).unwrap();
        assert!(v["title"].is_null());
    }
}
