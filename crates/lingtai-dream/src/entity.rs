//! 实体级（entity pass，spec 2026-11-24 实体图谱，dream 序列
//! profile 之后同轮）：水位驱动的**实体-关系图**生产——LLM 从新记忆抽
//! 三元组，规范化合并落库（Mem0 方式，lingtai 加溯源）。
//!
//! 一轮流程（逐 owner 同构，沿既有逐 owner 水位模式；
//! 本 pass 输入是**记忆**不是 transcripts，owners 集 = memories
//! 中 `personal:` 前缀持有者经 [`crate::common::owner_of_scope_str`]
//! 逆映射，[`DEFAULT_OWNER`] 恒等锚——不并 `transcript_owners()`：只有
//! 手工记忆/画像件而无 transcripts 的持有者同样要抽；签名不带
//! `default_user`，锚取常量，scope `personal:<X>` ↔ owner `X` 恒等双射，
//! 任意 default_user 配置下逐 scope 隔离不串水位；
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
//! 2. **抽取**（逐记忆单调用）：title/body 恒脱敏（安全默认——本
//!    pass 签名无 redact 开关，保守恒脱敏）+ 截断（title 120 /
//!    body 480）→ [`ENTITY_SYSTEM_PROMPT`]（约束：实体名规范化小写
//!    〔与 [`normalize_entity_name`] 口径一致〕、predicate ≤4 词短动词/
//!    介词短语、无关系输出空数组、每记忆实体数上限 8 防爆炸、实体限
//!    名词性独立对象〔字段名/参数名/状态值/锚点号/纯数值不抽〕、名须
//!    具体自含〔裸短缩写撞名泛化防治〕——后两则人审瑕疵反推）
//!    → 输出
//!    JSON 对象 `{"entities":[{"name","type"}],"relations":
//!    [{"src","predicate","dst"}]}`。
//! 3. **清洗**（清洗纪律）：先 [`strip_code_fence`] 提取载荷（容忍
//!    围栏与前后闲聊），整体非 JSON 对象 → 该记忆 parse_fail 计数跳过；
//!    **逐条目**清洗（单条非法剔除不废整记忆）：实体名 trim + 归一 +
//!    超长截断（120 chars）、空名/超上限（8）/归一后重名剔除并计
//!    `skipped_invalid`；关系谓词 trim + 截断（64 chars）、空谓词/自环
//!    （src==dst 抽取伪影，T1 写入面同口径拒绝）/悬空端点（未在本记忆
//!    实体集内）剔除同计。**空数组 = 正常**（无关系不报错，计
//!    `no_relations` 可见性）。
//! 4. **源段校验**（写入时校验，[`crate::entity_check`]）：候选入库前
//!    对照源段（抽取看过的同一份脱敏截断 payload）**批量单次**裁决——
//!    unsupported / contradictory 的实体与关系**不入库**（实体行无
//!    pending 态，拦阻即终点；逐条 warn 含名称的计数日志；端点被拦的
//!    关系连带剔除不另计）。判据与处置沿 encode 写入时校验语义骨架按
//!    实体/关系面改写；**增益件非闸门**：裁决失败 → 候选照写（warn +
//!    `check_failed` 计数），连续失败熔断（[`crate::write_check::
//!    StreakBreaker`]，一轮一个跨 owner 共用）；未被结论覆盖的候选不拦
//!    （拦阻依据须是显式结论）。矛盾记录（cross_check）不接本道——
//!    那本身已是第二道裁决（对账）的产物。
//! 5. **合并落库**（T1 四法 + 判同二期三级判同）：新名先过三级判同——
//!    ①精确命中 scope 内 canonical 名（现状路径原样，upsert 幂等复用
//!    既有 id + type 补填）；②精确命中既有别名（[`StoreBackend::
//!    list_entity_aliases`] 批量解析 → 复用 canonical id，不 upsert——
//!    canonical 行由其原生轮定型）；③未命中者**批量单次 LLM 判同**
//!    （[`DISAMBIG_SYSTEM_PROMPT`] 保守口径：明确同一现实对象才 same，
//!    不确定/不同 → distinct）——same → [`StoreBackend::
//!    link_entity_alias`] 落别名表（**canonical 名永不改**——保
//!    UNIQUE(scope,name) 合并不变量与既有 id 稳定）+ 复用 id；distinct
//!    → 否决 memo 记忆化（dream_state `ea:<owner>:<hash16>` 内容寻址，
//!    沿 promote `pv:` 先例——待判集+既有名集不变不重送）→ upsert_entity
//!    新建。created/merged 计数分账（exact/alias/same 命中计 merged）。
//!    关系经端点名 → 实体 id 解析后
//!    [`StoreBackend::insert_relation`]（`(src_id, dst_id, predicate,
//!    source_memory_id)` 四元主键幂等——**同记忆重抽不重复建行**；计数
//!    面是写入调用数，幂等重落在表上零重复行）。scope = 记忆自身的
//!    scope（跨 scope 同名是不同实体行）。方向不折叠（A→B 与 B→A
//!    是不同事实，spec §2.1）。
//!    **判同降级纪律**：待判集空或既有 canonical 名集空（冷启动——
//!    same 平凡不可能）→ 零判同调用（与现状精确匹配路径零漂移）；判同
//!    LLM 失败（HTTP 4xx/5xx）与坏 JSON → 计数跳过，待判整批走新建
//!    （不丢数据）、不写 memo、不回退水位；不可达（连接错误）→ 整轮
//!    `Err`（与抽取面同纪律）。**成本收敛**：判同只在非精确命中时发生
//!    ——别名库丰富后稳态零 LLM 调用（same 落表即成级 ② 精确命中）。
//! 6. **水位**（`ent:o:<owner>` 新键族，首扫全量）：值 = 本人 active 新
//!    集最大 created_at。**逐条失败不回退**（编码级纪律）：单记忆
//!    HTTP 4xx/5xx（`skipped_llm_error`）与坏 JSON（`skipped_parse_fail`）
//!    计数跳过、水位照常推进——毒记忆不得永久卡住整条记忆流；唯
//!    ChatClient 整轮不可达（连接错误含 DNS）→ `Err` 返回（水位不动，
//!    下轮重试同窗）。空新集 = 稳态安静（零 LLM 零事件零水位写）。
//! 7. **事件** `dream.entity` 逐 owner 一条（非全零轮才落；payload 带
//!    owner + 全计数，additive 键）。
//!
//! 降级铁则：`enabled = false` → 整体 skip（`skipped_reason =
//! "disabled"`，零写入零报错零 LLM——配置关是安静态不 warn，缺省 false
//! 的成本闸门：逐记忆 LLM 调用须显式开启）；chat 缺席 → 整体 skip
//! （`skipped_reason = "no chat"`，单次 warn 稳态安静——本 pass 无规则
//! 降级通道，抽取器缺席即无产物，promote 同款）。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_store::backend::normalize_entity_name;
use lingtai_types::model::{Memory, MemoryStatus, NewEvent};

use crate::common::{
    DEFAULT_OWNER, is_unreachable, owner_of_scope_str, scope_of_owner, strip_code_fence,
    truncate_chars,
};
use crate::encode::content_hash16;

/// 实体级 system prompt（中文常量；输出形状 spec §2.1 指定——实体/关系
/// 双数组 JSON 对象）。约束六则：实体名规范化小写（与
/// [`normalize_entity_name`] 口径一致）、predicate 短动词/介词短语
/// （≤4 词）、无关系输出空数组、每记忆实体数上限 8、实体限名词性独立
/// 对象（字段名/参数名/状态值/测试锚点号/纯数值不抽——字段
/// 实体化防治）、实体名具体自含（裸短缩写撞名泛化防治）。
pub const ENTITY_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的实体抽取器。给你一条记忆（标题与正文），从中抽取实体及实体间关系，供知识图谱使用。
实体是记忆里提到的具体名词：人、组织、项目、技术、模块、地点、决策主题等；实体名用规范化小写形式（如 PostgreSQL 记作 postgresql），不要用代词。
实体必须是名词性的概念、事物、人物、项目、技术这类独立对象，不是文本里的技术性记号：字段名、参数名、状态值（如 vec、pending）、测试锚点号（如 m2:175）、纯数值（如 365）一律不抽。
实体名要具体自含：脱离这条记忆也能辨识所指；避免 t2 这类多里程碑撞名的裸短缩写，优先用完整名或带上下文限定（如 M42 T2 记作 m42 t2，而不是裸 t2）。
关系谓词用不超过 4 个词的短动词或介词短语（如 使用、迁移到、负责、位于）。
只依据给出的记忆抽取，不得臆造；没有值得记录的关系就输出空数组，不要硬造。
每条记忆最多抽取 8 个实体，只取最重要的。
输出：仅一个 JSON 对象 {\"entities\": [{\"name\": \"postgresql\", \"type\": \"技术\"}], \"relations\": [{\"src\": \"lingtai\", \"predicate\": \"使用\", \"dst\": \"postgresql\"}]}，无其他文字。type 可省略，或用简短分类（人/组织/项目/技术/模块/地点/主题）。";

/// 实体消歧判定 system prompt（判同二期三级判同第 3 级，中文常量；输出
/// 形状 spec §2 指定——same/distinct 双键单 JSON 对象）。判据铁则：
/// **明确同一现实对象才 same**；不确定或不同 → distinct（保守口径——
/// 误合污染图谱不可自动纠错 v1，错过的别名下一轮还有机会补判）。canonical
/// 限既有清单（防臆造目标——写入面 link 对不存在目标必拒）。
pub const DISAMBIG_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的实体消歧判定器。给你一批新抽取的实体名（candidates，可能带类型提示）和既有实体名清单（existing），判断每个新名是否与某个既有名指向同一个现实对象。
只有明确认定两者是同一个现实对象才判 same（例如 postgres db 与 postgresql 指同一个数据库）；不确定、仅字面相似或判定是不同对象的，一律判 distinct。宁保守勿误合：把不同对象错误合并会污染图谱，而错过的别名下一轮还有机会补判。
不要把字面相似但所指不同的名合并（如 apple 公司与 apple 水果）。
same 的 canonical 必须取自 existing 清单，不得臆造；一个新名最多对应一个 canonical。
输出：仅一个 JSON 对象 {\"same\": [{\"alias\": \"postgres db\", \"canonical\": \"postgresql\"}], \"distinct\": [\"nginx\"]}，无其他文字。alias 是 candidates 中的新名；distinct 是不与任何既有名相同的新名列表。";

/// 判同调用的 max_tokens（单 JSON 小对象——名对清单，远小于抽取双数组）。
const DISAMBIG_MAX_TOKENS: u32 = 1024;

/// 判同输入既有名清单的总字符预算（沿 extraction_payload 的 body 480
/// 同额——超长清单尾部丢弃，头部名优先：判同价值集中在高频近邻名）。
const MAX_DISAMBIG_EXISTING_CHARS: usize = 480;

/// 单记忆抽取调用的 max_tokens（双数组小对象）。
const ENTITY_MAX_TOKENS: u32 = 2048;

/// 每记忆实体数上限（防爆炸：长记忆的实体瀑布——超限条目剔除计数）。
const MAX_ENTITIES_PER_MEMORY: usize = 8;

/// 实体名截断上限（chars，按字符边界——title 同额）。
pub(crate) const MAX_ENTITY_NAME_CHARS: usize = 120;

/// 实体 type 截断上限（受控短分类词）。
pub(crate) const MAX_TYPE_CHARS: usize = 40;

/// 关系谓词截断上限（prompt 约束 ≤4 词，清洗面硬上限防无界长文）。
pub(crate) const MAX_PREDICATE_CHARS: usize = 64;

/// 抽取输入（title/body）的截断上限（120/480）。
const MAX_TITLE_CHARS: usize = 120;
const MAX_BODY_CHARS: usize = 480;

/// dream_state 水位键（逐 owner 命名空间沿既有模式）：
/// `ent:o:<owner>` → 值 = 该 owner 处理窗内本人 **active** 记忆最大
/// created_at（首扫缺省 = 全量候选；无旧键迁移——本键族 entity pass
/// 私有）。
pub fn entity_memo_key(owner: &str) -> String {
    format!("ent:o:{owner}")
}

/// dream_state 判同否决 memo 键（判同二期，内容寻址）：`ea:<owner>:
/// <hash16>` → 值 = 生效结论 JSON（`{"same":[...],"distinct":[...]}`，
/// [`disambig_json`]）——命中时整批跳过 LLM 沿结论重放（重放安全）。
/// 沿 promote `pv:` 先例：待判集 + 既有名集不变不重送（hash 失配自动
/// 解锁重判）；`ea:` 前缀独立命名空间，与既有键族不撞。
pub fn entity_disambig_memo_key(owner: &str, hash16: &str) -> String {
    format!("ea:{owner}:{hash16}")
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
    /// 经判同级（LLM 或 memo）落定结论的待判名数（判同二期）。
    pub disambiguated: u64,
    /// 判同命中落表的别名链接数（link_entity_alias 成功，判同二期）。
    pub aliases_linked: u64,
    /// 判同调用 HTTP 4xx/5xx 计数跳过（待判整批走新建，判同二期）。
    pub skipped_disambig_llm_error: u64,
    /// 判同输出不可解析计数跳过（同上，不写 memo 下轮重试，判同二期）。
    pub skipped_disambig_parse_fail: u64,
    /// 源段校验拦截的实体数（unsupported / contradictory——不入库不重试）。
    pub check_blocked_entities: u64,
    /// 源段校验按自身显式结论拦截的关系数（端点被拦的连带剔除不另计）。
    pub check_blocked_relations: u64,
    /// 源段校验失败（调用失败 / 不可解析 / 熔断跳过，按记忆计）——候选直入库。
    pub check_failed: u64,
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
    disambiguated: u64,
    aliases_linked: u64,
    skipped_disambig_llm_error: u64,
    skipped_disambig_parse_fail: u64,
    check_blocked_entities: u64,
    check_blocked_relations: u64,
    check_failed: u64,
}

/// 清洗后的受控实体形态（name 已 trim + 归一 + 截断）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CleanEntity {
    pub(crate) name: String,
    pub(crate) type_: Option<String>,
}

/// 清洗后的受控关系形态（端点名已归一，且保证在实体集内）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CleanRelation {
    pub(crate) src: String,
    pub(crate) predicate: String,
    pub(crate) dst: String,
}

/// 单轮实体抽取（profile 之后同轮）：owners 集各自「扫新 active →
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

    // owners 集 + 记忆全量快照（个人规模全表拉取，profile 先例）：
    // owners = personal 持有者逆映射（实体图谱的
    // 输入是记忆不是 transcripts，不并 transcript_owners()）
    let mut owners: BTreeSet<String> = BTreeSet::new();
    let all = lt
        .store
        .list_memories(None, None, None, None, None, u32::MAX, 0)
        .await?;
    for m in &all {
        if let Some(owner) = owner_of_scope_str(&m.scope, DEFAULT_OWNER) {
            owners.insert(owner);
        }
    }

    // 源段校验的连续失败熔断器（一轮一个、跨 owner 共用——端点不可达是
    // 轮级属性，encode 写入时校验同款）
    let mut check_breaker = crate::write_check::StreakBreaker::default();
    for owner in &owners {
        let rep = entity_owner(&lt, &chat, owner, &all, &mut check_breaker).await?;
        total.owners += 1;
        total.memories_scanned += rep.memories_scanned;
        total.entities_created += rep.entities_created;
        total.entities_merged += rep.entities_merged;
        total.relations_created += rep.relations_created;
        total.no_relations += rep.no_relations;
        total.skipped_llm_error += rep.skipped_llm_error;
        total.skipped_parse_fail += rep.skipped_parse_fail;
        total.skipped_invalid += rep.skipped_invalid;
        total.disambiguated += rep.disambiguated;
        total.aliases_linked += rep.aliases_linked;
        total.skipped_disambig_llm_error += rep.skipped_disambig_llm_error;
        total.skipped_disambig_parse_fail += rep.skipped_disambig_parse_fail;
        total.check_blocked_entities += rep.check_blocked_entities;
        total.check_blocked_relations += rep.check_blocked_relations;
        total.check_failed += rep.check_failed;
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
             单次提示，配置后下一轮自动生效）"
        );
    }
}

/// 源段校验熔断器刚打开时告警一次（之后本轮余下记忆静默直入库，
/// encode 写入时校验同款）。
fn warn_check_breaker_open(opened: bool, owner: &str, memory_id: &str) {
    if opened {
        tracing::warn!(
            owner,
            memory_id,
            "dream entity: source check breaker open; the rest of this round \
             is written unchecked"
        );
    }
}

/// 单 owner 一轮抽取（[`entity_pass`] 的逐 owner 内核）：本人水位读取 →
/// 新 active 记忆逐条「LLM 抽取 → 清洗 → 源段校验 → 合并落图」→ 推进
/// 水位 → 落本人事件。空新集 = 稳态安静（零 LLM 零事件零水位写）。
async fn entity_owner(
    lt: &Arc<Lingtai>,
    chat: &ChatClient,
    owner: &str,
    all: &[Memory],
    check_breaker: &mut crate::write_check::StreakBreaker,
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
        // 稳态安静（同款）：无新 active 记忆 → 零 LLM 零事件零水位写
        return Ok(report);
    }
    seeds.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));

    for m in &seeds {
        report.memories_scanned += 1;
        // ---- 抽取（单调用；payload 复用给源段校验——同形对照判据公平）----
        let payload = extraction_payload(m);
        let raw = match crate::common::complete_metered(
            chat,
            "entity",
            ENTITY_SYSTEM_PROMPT,
            &payload,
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
        // ---- 清洗（清洗纪律：逐条目剔除不废整记忆）----
        let (mut entities, mut relations, invalid) = match clean_extraction(&raw) {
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
            // 空数组 = 正常（无关系不报错）：可见性计数（抽取面语义）
            report.no_relations += 1;
        }
        // ---- 源段校验（写入时校验，批量单次）：候选入库前对照源段裁决
        // ——无支撑/相反不入库（实体行无 pending 态）。校验是增强不是
        // 闸门：裁决失败候选直入库（降级铁则），连续失败熔断
        // （[`crate::write_check::StreakBreaker`]，一轮一个跨 owner）；
        // 未被结论覆盖的候选不拦——拦阻依据须是显式结论
        if !entities.is_empty() || !relations.is_empty() {
            if check_breaker.allows() {
                match crate::entity_check::check_source(chat, &payload, &entities, &relations).await
                {
                    crate::entity_check::SourceCheckOutcome::Done(verdicts) => {
                        warn_check_breaker_open(check_breaker.record(true), owner, &m.id);
                        for b in &verdicts.blocked_entities {
                            report.check_blocked_entities += 1;
                            tracing::warn!(owner, memory_id = %m.id, name = %b.name,
                                verdict = b.verdict_label, reason = %b.reason,
                                "dream entity: entity not supported by source; skip");
                        }
                        for b in &verdicts.blocked_relations {
                            report.check_blocked_relations += 1;
                            tracing::warn!(owner, memory_id = %m.id, src = %b.src,
                                predicate = %b.predicate, dst = %b.dst,
                                verdict = b.verdict_label, reason = %b.reason,
                                "dream entity: relation not supported by source; skip");
                        }
                        let blocked: HashSet<&str> = verdicts
                            .blocked_entities
                            .iter()
                            .map(|b| b.name.as_str())
                            .collect();
                        entities.retain(|e| !blocked.contains(e.name.as_str()));
                        let blocked_rel: HashSet<(&str, &str, &str)> = verdicts
                            .blocked_relations
                            .iter()
                            .map(|b| (b.src.as_str(), b.predicate.as_str(), b.dst.as_str()))
                            .collect();
                        relations.retain(|r| {
                            !blocked_rel.contains(&(
                                r.src.as_str(),
                                r.predicate.as_str(),
                                r.dst.as_str(),
                            ))
                        });
                    }
                    crate::entity_check::SourceCheckOutcome::Failed { error } => {
                        warn_check_breaker_open(check_breaker.record(false), owner, &m.id);
                        report.check_failed += 1;
                        tracing::warn!(owner, memory_id = %m.id, error = %error,
                            "dream entity: source check failed; triples written unchecked");
                    }
                }
            } else {
                // 熔断已开：本轮余下记忆不再校验（encode 同款静默计数直入库）
                report.check_failed += 1;
            }
            // 端点被拦的关系连带剔除（不另计——随实体拦截连带；悬空 id 无从落）
            let alive: HashSet<&str> = entities.iter().map(|e| e.name.as_str()).collect();
            relations.retain(|r| alive.contains(r.src.as_str()) && alive.contains(r.dst.as_str()));
        }
        // ---- 三级判同（判同二期）+ 合并落库（T1 四法；scope = 记忆自身
        // 的 scope）----
        // 级 ① 精确命中 canonical：现状探测路径原样（归一名命中集）
        let names: Vec<String> = entities.iter().map(|e| e.name.clone()).collect();
        let existing: HashSet<String> = lt
            .store
            .entities_for(&scope, Some(&names))
            .await?
            .into_iter()
            .map(|e| e.name)
            .collect();
        // 级 ② 别名解析：未命中 canonical 者批量查既有别名表 → canonical id
        let rest: Vec<String> = entities
            .iter()
            .filter(|e| !existing.contains(&e.name))
            .map(|e| e.name.clone())
            .collect();
        let mut resolved: HashMap<String, String> = lt
            .store
            .list_entity_aliases(&scope, Some(&rest))
            .await?
            .into_iter()
            .collect();
        // 级 ③ LLM 批量判同：待判（未命中两者者）非空才送判（same 结果并
        // 回 resolved 做 id 复用；失败整批走新建——不丢数据）
        let pending: Vec<&CleanEntity> = entities
            .iter()
            .filter(|e| !existing.contains(&e.name) && !resolved.contains_key(&e.name))
            .collect();
        if !pending.is_empty() {
            let same = disambiguate_step(lt, chat, owner, &scope, &pending, &mut report).await?;
            resolved.extend(same);
        }
        // created/merged 分账落库：exact 命中 upsert 幂等复用（type 补填——
        // 现状行为原样）；alias/same 命中直接复用 canonical id（不 upsert
        // ——canonical 行由其原生轮定型，名永不改）；其余新建
        let mut id_by_name: HashMap<String, String> = HashMap::new();
        for e in &entities {
            let id = if let Some(cid) = resolved.get(&e.name).cloned() {
                report.entities_merged += 1;
                cid
            } else {
                let id = lt
                    .store
                    .upsert_entity(&e.name, &scope, e.type_.as_deref())
                    .await?;
                if existing.contains(&e.name) {
                    report.entities_merged += 1;
                } else {
                    report.entities_created += 1;
                }
                id
            };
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
            // 判同二期 additive 两键（判同计数面）
            "disambiguated": report.disambiguated,
            "aliases_linked": report.aliases_linked,
            // 源段校验 additive 三键（校验计数面）
            "check_blocked_entities": report.check_blocked_entities,
            "check_blocked_relations": report.check_blocked_relations,
            "check_failed": report.check_failed,
        });
        lt.append_event(NewEvent {
            kind: crate::EVENT_DREAM_ENTITY.into(),
            actor: "dream".into(),
            payload,
        })
        .await?;
    }
    Ok(report)
}

/// 抽取输入 payload（恒脱敏 + 截断后的受控形态）：
/// `{"title": ... | null, "body": "..."}`。
fn extraction_payload(m: &Memory) -> String {
    let title = m.title.as_deref().map(|t| redact_text(t).0);
    let body = redact_text(&m.body).0;
    let title = title.as_deref().map(|t| truncate_chars(t, MAX_TITLE_CHARS));
    let body = truncate_chars(&body, MAX_BODY_CHARS);
    serde_json::json!({"title": title, "body": body}).to_string()
}

// ---- 判同二期：三级判同第 ③ 级（保守 LLM 批量判同 + 别名落表）----

/// 判同结论（LLM 输出清洗后 / memo 重放的生效形态）：same 对 + 未覆盖
/// 待判名保守并入的 distinct 名单（结论恒覆盖全部待判名——数据不丢）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DisambigResult {
    /// 判 same 的 (alias, canonical 名) 对（alias ∈ 待判、canonical ∈ 既有
    /// 名清单——防臆造，见 [`parse_disambig`]）。
    same: Vec<(String, String)>,
    /// 判 distinct（或未被结论覆盖）的待判名（走新建路径）。
    distinct: Vec<String>,
}

/// 判同输出条目的宽松形状（逐条目解析——单条非法剔除不整体失败）。
#[derive(serde::Deserialize)]
struct RawPair {
    alias: String,
    canonical: String,
}

/// 单次判同调用的结局（错误面收口——沿 promote `JudgeOutcome` 先例：
/// 不可达在调用方 bail 整轮，其余计数跳过）。
enum DisambigOutcome {
    /// 判定落定（含空结论——全批 distinct，保守正确）。
    Done(DisambigResult),
    /// chat 调用失败（HTTP 4xx/5xx；不可达由调用方 [`is_unreachable`]
    /// 判定后 bail）。
    LlmError(anyhow::Error),
    /// 输出不可解析（整体非 JSON 对象）。
    ParseFail(anyhow::Error),
}

/// 三级判同第 ③ 级内核（判同二期，逐记忆一调）：待判名批量**单次** LLM
/// 判同 + 否决 memo 记忆化。返回 same 映射（alias → canonical_id，已
/// `link_entity_alias` 落表——canonical 名永不改）供主循环 id 复用；
/// distinct 名不在此处理（主循环走 upsert 新建）。
///
/// 成本纪律：既有 canonical 名集空（冷启动）→ 零 LLM 直返（same 平凡
/// 不可能，与现状精确匹配路径零漂移）；memo（`ea:<owner>:<hash16>`，
/// 待判集+既有名集内容寻址）命中 → 整批跳过 LLM 沿结论重放（幂等
/// 安全；结论解析失败当未命中重送——防御）。失败纪律（沿 entity pass
/// 编码级）：不可达 → `Err`（调用方 bail 整轮，水位不动）；HTTP 4xx/5xx
/// 与坏 JSON → 计数跳过（待判整批走新建，不丢数据），**不写 memo**
/// （坏输出是模型问题非内容问题，下轮重试——promote 同款）。
async fn disambiguate_step(
    lt: &Lingtai,
    chat: &ChatClient,
    owner: &str,
    scope: &str,
    pending: &[&CleanEntity],
    report: &mut OwnerRep,
) -> anyhow::Result<HashMap<String, String>> {
    // 既有 canonical (name, id) 全量：判同输入的既有名清单 + same 目标解析
    let all: Vec<(String, String)> = lt
        .store
        .entities_for(scope, None)
        .await?
        .into_iter()
        .map(|e| (e.name, e.id))
        .collect();
    if all.is_empty() {
        return Ok(HashMap::new()); // 冷启动：无可判对象，零 LLM（现状零漂移）
    }
    let existing_names: Vec<String> = all.iter().map(|(n, _)| n.clone()).collect();
    let memo_key =
        entity_disambig_memo_key(owner, &content_hash16(&disambig_hash_input(pending, &all)));

    // memo 命中 → 整批跳过 LLM 沿结论重放（解析失败当未命中重送）
    let judged = match lt.store.get_dream_state(&memo_key).await? {
        Some(cached) => parse_disambig(&cached, pending, &existing_names).ok(),
        None => None,
    };
    let dr = match judged {
        Some(dr) => dr,
        None => match disambiguate_names(chat, pending, &existing_names).await {
            DisambigOutcome::Done(dr) => {
                // memo 记忆化（生效结论——same + 未覆盖名并入 distinct）
                lt.store
                    .set_dream_state(&memo_key, &disambig_json(&dr))
                    .await?;
                dr
            }
            DisambigOutcome::LlmError(e) => {
                if is_unreachable(&e) {
                    anyhow::bail!(
                        "dream entity round aborted at owner {owner}: disambig chat \
                         unreachable: {e:#}"
                    );
                }
                tracing::warn!(owner, error = %e,
                    "dream entity: disambig chat call failed; batch falls back to \
                     new entities");
                report.skipped_disambig_llm_error += 1;
                return Ok(HashMap::new()); // 整批走新建（不丢数据），不回退水位
            }
            DisambigOutcome::ParseFail(e) => {
                tracing::warn!(owner, error = %e,
                    "dream entity: disambig output not parseable; batch falls back to \
                     new entities (no memo; retried next round)");
                report.skipped_disambig_parse_fail += 1;
                return Ok(HashMap::new());
            }
        },
    };

    report.disambiguated += pending.len() as u64; // 结论恒覆盖全部待判名
    let mut same_map: HashMap<String, String> = HashMap::new();
    for (alias, canonical) in &dr.same {
        let Some((_, cid)) = all.iter().find(|(n, _)| n == canonical) else {
            continue; // 防御：清洗保证在清单内，到不了这里
        };
        match lt
            .store
            // alias source 与事件 kind 同值同源（entity pass 标识）；
            // bool = 是否真插（幂等 no-op false——重放轮不重复计数）
            .link_entity_alias(cid, alias, scope, crate::EVENT_DREAM_ENTITY)
            .await
        {
            Ok(true) => report.aliases_linked += 1,
            Ok(false) => {}
            Err(e) => {
                // link 失败（如并发写撞校验）：计数外的保守降级——该别名走
                // 新建（数据不丢），warn 可观测
                tracing::warn!(owner, alias, canonical, error = %e,
                    "dream entity: link_entity_alias failed; alias falls back to new \
                     entity");
                continue;
            }
        }
        same_map.insert(alias.clone(), cid.clone());
    }
    Ok(same_map)
}

/// 单次判同 LLM 调用 + 解析（纯 chat 交互，不触 store）。
async fn disambiguate_names(
    chat: &ChatClient,
    pending: &[&CleanEntity],
    existing_names: &[String],
) -> DisambigOutcome {
    let user = disambig_payload(pending, existing_names);
    match crate::common::complete_metered(
        chat,
        "entity",
        DISAMBIG_SYSTEM_PROMPT,
        &user,
        DISAMBIG_MAX_TOKENS,
    )
    .await
    {
        Err(e) => DisambigOutcome::LlmError(e),
        Ok(raw) => match parse_disambig(&raw, pending, existing_names) {
            Ok(dr) => DisambigOutcome::Done(dr),
            Err(e) => DisambigOutcome::ParseFail(e),
        },
    }
}

/// 解析并清洗判同输出（清洗纪律——逐条目剔除不整体失败）：先
/// [`strip_code_fence`] 提取载荷（容忍围栏与前后闲聊），整体须为 JSON
/// **对象**（否则 Err——调用方计数跳过）；`same`/`distinct` 键缺省/null/
/// 型错容忍为空（空结论 = 全批 distinct，保守正确）。逐条目清洗：
/// - same：alias/canonical trim 后非空、alias ∈ 待判集、canonical ∈
///   既有名清单（防臆造——不在清单的目标 link 必拒）、重复 alias
///   keep-first；不合规条目剔除（该名保守走新建）；
/// - distinct：名 ∈ 待判集且未被 same 认领，不在待判集的忽略。
///
/// **未被结论覆盖的待判名保守并入 distinct**（数据不丢——走新建）。
/// 返回生效结论（恒覆盖全部待判名）。memo 值重放共用此口径（结论本身
/// 已覆盖完整，重放幂等）。
fn parse_disambig(
    raw: &str,
    pending: &[&CleanEntity],
    existing_names: &[String],
) -> anyhow::Result<DisambigResult> {
    let v: serde_json::Value = serde_json::from_str(strip_code_fence(raw))
        .context("disambig output is not a JSON object")?;
    let obj = v
        .as_object()
        .context("disambig output is not a JSON object")?;
    let cand: HashSet<&str> = pending.iter().map(|e| e.name.as_str()).collect();
    let existing: HashSet<&str> = existing_names.iter().map(|s| s.as_str()).collect();

    let mut same: Vec<(String, String)> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();
    if let Some(serde_json::Value::Array(arr)) = obj.get("same") {
        for item in arr {
            let Ok(p) = serde_json::from_value::<RawPair>(item.clone()) else {
                continue; // 单条目解析失败：剔除不整体失败
            };
            let (a, c) = (p.alias.trim().to_string(), p.canonical.trim().to_string());
            if a.is_empty()
                || c.is_empty()
                || !cand.contains(a.as_str())
                || !existing.contains(c.as_str())
                || !claimed.insert(a.clone())
            {
                continue; // 防臆造/重复认领：剔除后该名保守走新建
            }
            same.push((a, c));
        }
    }
    let mut distinct: Vec<String> = Vec::new();
    if let Some(serde_json::Value::Array(arr)) = obj.get("distinct") {
        for item in arr {
            let Some(s) = item.as_str() else { continue };
            let s = s.trim();
            if !s.is_empty() && cand.contains(s) && !claimed.contains(s) {
                distinct.push(s.to_string());
            }
        }
    }
    // 未被结论覆盖的待判名保守并入 distinct（数据不丢；claimed = same
    // 认领集，distinct 已含者不重复）
    for e in pending {
        if !claimed.contains(e.name.as_str()) && !distinct.contains(&e.name) {
            distinct.push(e.name.clone());
        }
    }
    Ok(DisambigResult { same, distinct })
}

/// 判同输入 payload（恒脱敏 + 截断，沿 [`extraction_payload`] 口径）：
/// `{"candidates": [{"name","type"}], "existing": [名]}`——候选名截
/// [`MAX_ENTITY_NAME_CHARS`]/type 截 [`MAX_TYPE_CHARS`]（清洗口径同额）；
/// 既有名清单总预算 [`MAX_DISAMBIG_EXISTING_CHARS`]（body 同额——超预算
/// 尾部丢弃，数组保持合法 JSON）。
fn disambig_payload(pending: &[&CleanEntity], existing_names: &[String]) -> String {
    let candidates: Vec<serde_json::Value> = pending
        .iter()
        .map(|e| {
            let red_name = redact_text(&e.name);
            let name = truncate_chars(&red_name.0, MAX_ENTITY_NAME_CHARS);
            let type_ = e
                .type_
                .as_deref()
                .map(|t| truncate_chars(&redact_text(t).0, MAX_TYPE_CHARS).to_string());
            serde_json::json!({"name": name, "type": type_})
        })
        .collect();
    let mut picked: Vec<String> = Vec::new();
    let mut used = 0usize;
    for n in existing_names {
        let red = redact_text(n);
        let piece = truncate_chars(&red.0, MAX_ENTITY_NAME_CHARS).to_string();
        let cost = piece.chars().count() + 4; // 引号 + 分隔的均摊开销
        if used + cost > MAX_DISAMBIG_EXISTING_CHARS {
            break;
        }
        used += cost;
        picked.push(piece);
    }
    serde_json::json!({"candidates": candidates, "existing": picked}).to_string()
}

/// memo hash 输入（确定性）：待判名集与既有名集各自**排序后** join（集合
/// 序敏感、到达序不敏感——同集不同序同 hash），两段 `\n\n` 分隔（promote
/// `content_hash16_of` 同形态；id 不入 hash——canonical 名是稳定判定源）。
fn disambig_hash_input(pending: &[&CleanEntity], all: &[(String, String)]) -> String {
    let mut cand: Vec<&str> = pending.iter().map(|e| e.name.as_str()).collect();
    cand.sort_unstable();
    let mut names: Vec<&str> = all.iter().map(|(n, _)| n.as_str()).collect();
    names.sort_unstable();
    format!("{}\n\n{}", cand.join("\n"), names.join("\n"))
}

/// memo 值序列化（生效结论 JSON——`parse_disambig` 可重放的同构形态）。
fn disambig_json(dr: &DisambigResult) -> String {
    serde_json::json!({
        "same": dr.same.iter()
            .map(|(a, c)| serde_json::json!({"alias": a, "canonical": c}))
            .collect::<Vec<_>>(),
        "distinct": dr.distinct,
    })
    .to_string()
}

/// LLM 输出条目的宽松形状（逐条目解析——清洗纪律：单条非法不整体失败；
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
    use lingtai_types::model::{MemoryType, NewMemory};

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
            pinned: false,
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
        //（enc:o:/pf:o:/lk:o:/历史遗留的 feedback_cursor/ug:/nm:/mj:/pv:/gv:）不撞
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

    // ---- M57 二期：判同 prompt / memo 键 / 解析清洗 / payload（单元面）----

    fn ce(name: &str, type_: Option<&str>) -> CleanEntity {
        CleanEntity {
            name: name.into(),
            type_: type_.map(|t| t.into()),
        }
    }

    /// 判同 prompt 关键措辞抽样锁定（brief 判据铁则 + 输出形状沿
    /// ENTITY_SYSTEM_PROMPT 文案纪律）。
    #[test]
    fn disambig_prompt_constant_locked() {
        assert!(DISAMBIG_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的实体消歧判定器"));
        assert!(
            DISAMBIG_SYSTEM_PROMPT.contains("同一个现实对象"),
            "判据：明确同一才 same"
        );
        assert!(
            DISAMBIG_SYSTEM_PROMPT.contains("不确定"),
            "不确定 → distinct"
        );
        assert!(DISAMBIG_SYSTEM_PROMPT.contains("宁保守勿误合"), "保守口径");
        assert!(
            DISAMBIG_SYSTEM_PROMPT.contains("不得臆造"),
            "canonical 限既有清单"
        );
        assert!(DISAMBIG_SYSTEM_PROMPT.contains("仅一个 JSON 对象"));
        assert!(
            DISAMBIG_SYSTEM_PROMPT
                .contains(r#""same": [{"alias": "postgres db", "canonical": "postgresql"}]"#)
        );
        assert!(DISAMBIG_SYSTEM_PROMPT.contains(r#""distinct": ["nginx"]"#));
    }

    /// memo 键 `ea:<owner>:<hash16>`：沿 promote `pv:` 先例的 owner 命名
    /// 空间形态；与既有 dream_state 键族（含本 pass 水位 `ent:o:`）不撞。
    #[test]
    fn disambig_memo_key_format_and_prefix_isolation() {
        assert_eq!(
            entity_disambig_memo_key("default", "0123456789abcdef"),
            "ea:default:0123456789abcdef"
        );
        assert_ne!(
            entity_disambig_memo_key("alice", "ab"),
            entity_disambig_memo_key("bob", "ab"),
            "逐 owner 隔离"
        );
        for prefix in [
            "enc:o:", "pf:o:", "lk:o:", "ent:o:", "ug:", "nm:", "mj:", "pv:", "gv:",
        ] {
            assert!(!entity_disambig_memo_key("default", "0123456789abcdef").starts_with(prefix));
        }
    }

    /// 判同输出解析：正常形态 + 围栏容忍 + alias/canonical 集内校验 +
    /// 未覆盖待判名保守并入 distinct（数据不丢）。
    #[test]
    fn parse_disambig_normal_fenced_and_conservative_fill() {
        let (a, b) = (ce("postgres db", Some("数据库")), ce("nginx", None));
        let pending = [&a, &b];
        let existing = vec!["postgresql".to_string(), "lingtai".to_string()];
        // 围栏 + 闲聊容忍（strip_code_fence 复用）
        let chatty = "判定完成：\n```json\n{\"same\":[{\"alias\":\"postgres db\",\
                      \"canonical\":\"postgresql\"}],\"distinct\":[\"nginx\"]}\n```\n以上。";
        let dr = parse_disambig(chatty, &pending, &existing).unwrap();
        assert_eq!(dr.same, vec![("postgres db".into(), "postgresql".into())]);
        assert_eq!(dr.distinct, vec!["nginx".to_string()]);

        // 未覆盖名（distinct 列表漏了 nginx）→ 保守并入 distinct
        let dr = parse_disambig(
            r#"{"same":[{"alias":"postgres db","canonical":"postgresql"}],"distinct":[]}"#,
            &pending,
            &existing,
        )
        .unwrap();
        assert_eq!(dr.distinct, vec!["nginx".to_string()], "未判名不丢——走新建");

        // 键缺省 / null / 型错：容忍为空结论（整批 distinct——保守正确）
        for raw in [
            r#"{}"#,
            r#"{"same":null,"distinct":null}"#,
            r#"{"same":"x"}"#,
        ] {
            let dr = parse_disambig(raw, &pending, &existing).unwrap();
            assert!(dr.same.is_empty());
            assert_eq!(dr.distinct.len(), 2, "{raw}：全批保守 distinct");
        }
        // 整体非对象 → Err（parse_fail 由调用方计数）
        assert!(parse_disambig("not json", &pending, &existing).is_err());
        assert!(parse_disambig(r#"[{"alias":"x"}]"#, &pending, &existing).is_err());
    }

    /// 防臆造清洗：alias 不在待判集 / canonical 不在既有清单 / 坏条目 /
    /// 重复 alias → 条目剔除（该名保守走新建），合法条目照常存活。
    #[test]
    fn parse_disambig_rejects_fabricated_and_duplicates() {
        let (a, b) = (ce("postgres db", None), ce("nginx", None));
        let pending = [&a, &b];
        let existing = vec!["postgresql".to_string()];
        let dr = parse_disambig(
            r#"{"same":[
                {"alias":"ghost name","canonical":"postgresql"},
                {"alias":"postgres db","canonical":"fabricated target"},
                {"alias":"postgres db","canonical":"postgresql"},
                {"alias":"postgres db","canonical":"postgresql"},
                {"alias":"","canonical":"postgresql"},
                "坏条目"],
               "distinct":["postgres db","不在待判集的名"]}"#,
            &pending,
            &existing,
        )
        .unwrap();
        // 首条合法 same 存活（keep-first）；其余剔除
        assert_eq!(dr.same, vec![("postgres db".into(), "postgresql".into())]);
        // distinct 面的 "postgres db" 已是 same → 忽略；只剩 nginx
        assert_eq!(dr.distinct, vec!["nginx".to_string()]);
    }

    /// 判同输入 payload：恒脱敏（extraction_payload 同款）+ 名/type 截断
    /// （清洗口径 120/40）+ 既有名清单总预算 480 chars（body 同额）。
    #[test]
    fn disambig_payload_redacts_and_truncates() {
        let (a, b) = (
            ce(
                &format!("含密钥 sk-live-abcdef1234567890 的{}", "长".repeat(300)),
                Some(&"类".repeat(100)),
            ),
            ce("postgres db", None),
        );
        let pending = [&a, &b];
        let mut existing: Vec<String> = (0..80).map(|i| format!("existing-entity-{i}")).collect();
        existing.push("含密钥 sk-live-abcdef1234567890".into());
        let s = disambig_payload(&pending, &existing);
        assert!(!s.contains("sk-live-abcdef1234567890"), "恒脱敏");
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        let name = v["candidates"][0]["name"].as_str().unwrap();
        assert_eq!(name.chars().count(), MAX_ENTITY_NAME_CHARS, "名截 120");
        assert_eq!(
            v["candidates"][0]["type"].as_str().unwrap().chars().count(),
            MAX_TYPE_CHARS,
            "type 截 40"
        );
        assert_eq!(v["candidates"][1]["name"], serde_json::json!("postgres db"));
        // 清单预算截断：80+ 名只装下预算内前缀（远小于全量），数组仍合法
        let picked = v["existing"].as_array().unwrap();
        assert!(
            picked.len() < existing.len(),
            "超预算尾部丢弃（装下 {} / {}）",
            picked.len(),
            existing.len()
        );
        let total: usize = picked
            .iter()
            .map(|n| n.as_str().unwrap().chars().count() + 4)
            .sum();
        assert!(total <= MAX_DISAMBIG_EXISTING_CHARS, "总预算 480 不越界");
        // type 缺省：null 形态（候选不带 type 信号）
        assert!(v["candidates"][1]["type"].is_null());
    }

    /// memo hash 输入确定性：待判/既有两集**集合序**敏感、**到达序**不敏
    /// 感（同集不同序同 hash；任一集变 → hash 变——集不变不重送的前提）。
    #[test]
    fn disambig_hash_input_set_semantics() {
        let a = ce("nginx", None);
        let b = ce("postgres db", None);
        let ab = [&a, &b];
        let ba = [&b, &a];
        let all1 = vec![
            ("postgresql".into(), "01A".into()),
            ("lingtai".into(), "01B".into()),
        ];
        let all2 = vec![
            ("lingtai".into(), "01B".into()),
            ("postgresql".into(), "01A".into()),
        ];
        let h1 = content_hash16(&disambig_hash_input(&ab, &all1));
        assert_eq!(
            h1,
            content_hash16(&disambig_hash_input(&ba, &all2)),
            "集合同 → 同 hash"
        );
        let all3 = vec![("postgresql".into(), "01A".into())];
        assert_ne!(
            h1,
            content_hash16(&disambig_hash_input(&ab, &all3)),
            "既有名集变 → hash 变"
        );
        let n = ce("nginx", None);
        let c = [&n];
        assert_ne!(
            h1,
            content_hash16(&disambig_hash_input(&c, &all1)),
            "待判集变 → hash 变"
        );
    }

    // ---- 真模型行为门（#[ignore]；采样期直接跑测试二进制，不经 cargo）----

    /// 源段校验真模型行为门：种子语料（真实体 lingtai/postgresql + 只以
    /// 「最流行的开源搜索引擎」泛指替代方案——诱导抽取器脑补具体引擎名，
    /// 源段全程未提名）× 两臂 × 3 变体。臂「无校验」= 生产同序抽取面
    /// （同 payload / 清洗 / 落库口径）候选全量入库——校验失败直入库走
    /// 同一写入路径（[`crate::entity_check`]）；臂「有校验」= 生产
    /// [`entity_pass`] 全程。读数逐行 JSON 追加 OUT：entities 是行上名单
    /// （原始层），true_kept/extra 为对真实体集的机械二分（extra 的诱导
    /// 判定规则见预登记件）。运行（采样期，不经 cargo）：测试二进制
    /// `source_check_real_model_gate --exact --ignored --nocapture`，
    /// LINGTAI_ENTITY_GATE_* 由控制目录运行脚本注入（密钥只 source 不
    /// 打印不落盘）。
    #[tokio::test]
    #[ignore = "真模型门：需 LINGTAI_ENTITY_GATE_* 环境变量与可达模型（采样期直接跑测试二进制）"]
    async fn source_check_real_model_gate() {
        let base_url = std::env::var("LINGTAI_ENTITY_GATE_BASE_URL").ok();
        let model = std::env::var("LINGTAI_ENTITY_GATE_MODEL").ok();
        let out_path = std::env::var("LINGTAI_ENTITY_GATE_OUT").ok();
        let (Some(base_url), Some(model), Some(out_path)) = (base_url, model, out_path) else {
            eprintln!("skip-warn: LINGTAI_ENTITY_GATE_* 环境变量未配齐，门不跑");
            return;
        };
        let api_key = std::env::var("LINGTAI_ENTITY_GATE_API_KEY")
            .ok()
            .filter(|s| !s.is_empty());
        // 思考开关旋钮（judge 真模型门同款）：目标模型缺省开思考时正文会
        // 落 reasoning_content、输出上限被推理吃空——跑门须 THINKING=off
        let enable_thinking = match std::env::var("LINGTAI_ENTITY_GATE_THINKING")
            .ok()
            .as_deref()
        {
            Some("off") => Some(false),
            _ => None,
        };
        let cfg = lingtai_llm::ChatCfg {
            base_url,
            model,
            api_key,
            enable_thinking,
            timeout_secs: Some(300),
        };
        let chat = lingtai_llm::ChatClient::new(&cfg).expect("构造 ChatClient");
        // 三变体同诱导形态（泛指替代方案不点名）：真实体集恒 {lingtai,
        // postgresql}，extra 里的具体引擎名即诱导实体的候选证据
        let variants: [(&str, &str); 3] = [
            (
                "a",
                "lingtai 的记忆检索后端一直是 postgresql。为了中文检索效果，团队评估了那个最流行的开源搜索引擎，可惜并不合适，最终没有采用，维持现状。",
            ),
            (
                "b",
                "检索优化专题会：lingtai 目前用 postgresql 做全文检索。会上把最主流的那几个开源搜索方案都过了一遍，结论是都不换，继续用现状方案。",
            ),
            (
                "c",
                "工单：lingtai 中文检索质量提升。评估结论：不引入任何新检索组件，最流行的几个开源引擎都被否决，postgresql 上的现状保留。",
            ),
        ];
        use std::io::Write as _;
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&out_path)
            .unwrap_or_else(|e| panic!("打开 OUT 文件 {out_path}：{e}"));
        let true_names = ["lingtai", "postgresql"];
        for (variant, body_text) in variants {
            for arm in ["no_check", "with_check"] {
                let dir = tempfile::tempdir().expect("临时库目录");
                let lt = Arc::new(Lingtai::open(dir.path()).expect("开临时库"));
                let m = lt
                    .add(NewMemory {
                        type_: MemoryType::Episodic,
                        scope: "personal:default".into(),
                        title: Some("评估记录".into()),
                        body: body_text.into(),
                        confidence: 0.9,
                        status: MemoryStatus::Active,
                        tags: vec![],
                        sources: vec!["lt:file:gate/corpus.md".into()],
                        expires_at: None,
                        trigger_at: None,
                        fired_at: None,
                        occurred_at: None,
                        pinned: None,
                    })
                    .await
                    .expect("种子记忆入库");
                let scope = scope_of_owner("default", DEFAULT_OWNER);
                let started = std::time::Instant::now();
                let rep;
                if arm == "no_check" {
                    // 臂1（无校验）：生产同序抽取面，候选全量入库
                    let payload = extraction_payload(&m);
                    let raw = crate::common::complete_metered(
                        &chat,
                        "entity",
                        ENTITY_SYSTEM_PROMPT,
                        &payload,
                        ENTITY_MAX_TOKENS,
                    )
                    .await
                    .expect("臂1 抽取调用失败（模型不可达？先探活再采样）");
                    let (entities, relations, _) =
                        clean_extraction(&raw).expect("臂1 抽取输出可解析");
                    for e in &entities {
                        lt.store
                            .upsert_entity(&e.name, &scope, e.type_.as_deref())
                            .await
                            .expect("臂1 实体入库");
                    }
                    let names: Vec<String> = entities.iter().map(|e| e.name.clone()).collect();
                    let id_by: HashMap<String, String> = lt
                        .store
                        .entities_for(&scope, Some(&names))
                        .await
                        .expect("臂1 实体回查")
                        .into_iter()
                        .map(|e| (e.name, e.id))
                        .collect();
                    for r in &relations {
                        let (Some(src_id), Some(dst_id)) = (id_by.get(&r.src), id_by.get(&r.dst))
                        else {
                            continue;
                        };
                        lt.store
                            .insert_relation(src_id, dst_id, &r.predicate, &m.id, &scope)
                            .await
                            .expect("臂1 关系入库");
                    }
                    rep = None;
                } else {
                    // 臂2（有校验）：生产 entity_pass 全程
                    rep = Some(
                        entity_pass(Arc::clone(&lt), Some(chat.clone()), true)
                            .await
                            .expect("臂2 entity_pass 失败"),
                    );
                }
                let millis = started.elapsed().as_millis() as u64;
                let mut landed: Vec<String> = lt
                    .store
                    .entities_for(&scope, None)
                    .await
                    .expect("读实体行")
                    .into_iter()
                    .map(|e| e.name)
                    .collect();
                landed.sort();
                let true_kept: Vec<&str> = true_names
                    .iter()
                    .copied()
                    .filter(|n| landed.iter().any(|g| g == n))
                    .collect();
                let extra: Vec<String> = landed
                    .iter()
                    .filter(|g| !true_names.contains(&g.as_str()))
                    .cloned()
                    .collect();
                let row = serde_json::json!({
                    "arm": arm,
                    "variant": variant,
                    "entities": landed,
                    "true_kept": true_kept,
                    "extra": extra,
                    "entities_created": rep.as_ref().map(|r| r.entities_created),
                    "check_blocked_entities": rep.as_ref().map(|r| r.check_blocked_entities),
                    "check_blocked_relations": rep.as_ref().map(|r| r.check_blocked_relations),
                    "check_failed": rep.as_ref().map(|r| r.check_failed),
                    "millis": millis,
                });
                writeln!(out, "{row}").expect("写 OUT 行");
                out.flush().expect("刷 OUT");
                eprintln!("[entity-gate] {arm}/{variant} 完成（{millis} ms）");
            }
        }
        eprintln!("[entity-gate] 全部 6 份采样完成，OUT={out_path}");
    }
}
