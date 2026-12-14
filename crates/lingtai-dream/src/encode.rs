//! 编码级（encode pass，brief）：水位驱动的 transcripts → 记忆提炼
//! （episodic 单型起家；后 LLM 自报 `type` 经 [`item_type`] 白名单
//! 直产 user/feedback——纯 AI 流水线 T3 入口，缺省/非法保守落 episodic）。
//!
//! 一轮流程（spec §12.14 起逐 owner）：owners 集 = transcripts 表
//! DISTINCT owner（[`StoreBackend::transcript_owners`]，确定性排序）→
//! 逐 owner 读本人水位 → [`Lingtai::store`] 的 `unprocessed_transcripts`
//! 扫一批（全局签名不动）→ 按 owner 过滤本人行 → 逐条
//! （content 截断 24k chars 后）调 LLM → 解析 JSON 数组 → 幂等判重入库
//! （**自动批准生效**：直接 active + 逐条 `memories.approved` 审计
//! 事件，spec §B1）→ 推进本人水位、落本人一条 `dream.encode` 事件
//! （payload 带 owner，additive 键）。store 数据面经 async trait
//! （`StoreBackend`）调用，阻塞池桥接在 SQLite 实现内部。失败分类
//! （brief 步骤 5）：
//! - 单条失败（HTTP 4xx/5xx 响应、JSON 解析失败、条目校验失败）→ 计数跳过，
//!   **水位仍推进**（坏条不重试；JSON 解析失败先同输入单次重试——
//!   v5 实证 parse-fail 为 temperature 0.2 概率性极早停，见 [`encode_owner`]
//!   内重试说明，重试仍败才落入本分类）；
//! - ChatClient 整轮不可达（连接错误，含 DNS）→ 返回 `Err`，**水位不动**，
//!   调度层 warn 后下一轮重试同一批。
//!
//! 幂等判重：入库前查 sources 含 `lt:t:<machine>:<session_id>:<hash16>`
//! 的既有条目（store 的 `memories_by_source_prefix`，命中过滤到本人 scope——
//! 判重范围裁定），命中 → `skipped_dup`。
//! source 内容寻址化（spec §12.10-3）（hash16 = content 的 FNV-1a 64），
//! 配合会话哈希水位——同会话重捕获同内容（Unchanged）整条 NOOP，不再因
//! 换行 id 跨不过判重而全量重编码。两档水位均按 owner 命名空间
//! ：行水位 `enc:o:<owner>`、会话哈希水位
//! `enc:o:<owner>:t:<machine>:<session_id>`——**旧全局键**
//! （`encode_watermark` / `enc:t:<machine>:<session_id>`）仅对 default
//! owner 做一次性迁移读取（新键缺而旧键在 → 沿用旧值并写新键，旧键留痕
//! 不动）；其他 owner 无水位从头扫。
//!
//! 归属（核心修复 + 归属评审 Important 1 落点保持）：具名
//! owner 的 episodic 落捕获者本人的 `personal:<owner>` 库（此前硬编码
//! default 用户的库——所有人 transcripts 混编进一个库的多用户缺陷由此
//! 收口）；owner=="default"（未鉴权 / 单 token 部署）的行落配置的
//! `personal:<default_user>`（改前行为保持，见 [`scope_of_owner`]）。
//! （spec §A1-2）产侧项目打标：LLM 判断出当前项目名（slug）时条目
//! 落三段子 scope `personal:<owner>:<project>`（[`parse_items`]），判断
//! 不出落两段 base（不虚构）。（spec Part E②）起判断
//! 不出时先退 transcript 行 project 列（hooks 上报目录名，[`parse_items`]
//! 的 `dir_project` 第三档）再落 base——空/非法列零漂移。
//! 每条新建记忆后台 `tokio::spawn` 嵌入
//! （不串行等嵌入；失败仅 warn，缺行由 `lingtai embed`
//! backfill 补齐）。每条候选记忆入库前过写入时校验
//! （[`crate::write_check`]：对照编码器刚看过的那一段原文裁决一次——
//! 有据照写，相反且给得出更正则换正文，相反无更正留 pending 人审），
//! 入库后挂横向对账钩子（[`crate::cross_check::cross_check`]）。
//! 两道检查共用 DreamCfg `audit_on_write`（缺省开），关时整体短路；
//! 检查失败放行，不阻断主路。
//!
//! prospective memory（主动性内生）起 system prompt 恒拼接
//! 增补段 [`ENCODE_PROSPECTIVE_ADDENDUM`] 与动态今日锚（[`today_anchor`]
//! ——「今天是 {date}（周X）。」，LLM 据此把「周五」类相对表述换算成
//! RFC3339 绝对时间；encode_prompt 覆盖时锚/增补恒在）；item 的
//! `trigger_at` 字段原样透传，消费面经 [`normalize_or_drop_trigger_at`]
//! fail-open（非法字段丢弃、**行保留**、`trigger_dropped` 计数不静默
//! ——宁可漏提醒不可错日期）。

use std::sync::Arc;

use crate::redact::redact_text;
use anyhow::Context as _;
use lingtai_llm::ChatClient;
use lingtai_memory::Lingtai;
use lingtai_types::model::{MemoryStatus, MemoryType, NewEvent, NewMemory, TranscriptRecord};

use crate::write_check::{
    Outcome as CheckOutcome, StreakBreaker, Verdict as CheckVerdict, write_check,
};
use lingtai_memory::events::{EVENT_MEMORIES_ADDED, EVENT_MEMORIES_APPROVED};
use lingtai_store::backend::normalize_trigger_at;

use crate::common::{is_unreachable, scope_of_owner, strip_code_fence};

/// 编码级 system prompt（逐字常量，brief 指定；spec §A1-2 增补
/// 可选 `project` 字段指引——增补段之后勿改动措辞；评审第二刀
/// 增补输出形态澄清——Qwen3.6 实测被 project 指引诱发输出顶层
/// `{"project", "data"}` 包裹对象，prompt 侧预防 + parse 侧容错双管；
/// 增补 type 三值指引——encode 直产 user/feedback 型打通纯 AI 流水线
/// T3 入口，映射白名单见 [`item_type`]）。
pub const ENCODE_SYSTEM_PROMPT: &str = "你是 LingTai 灵台的记忆编码器。从一段编码 Agent 的会话流水（JSONL）中提炼值得长期记住的隐性经验。
只提炼：明确的决策与选型理由、新发现的长效约束/规则、踩坑与根因、用户表达的偏好、敲定的固定流程。
不要记录：易变事实（当前坐标/临时状态/文件当前内容）、寒暄、单次查询结果、可以从代码推导的信息。
输出：仅一个 JSON 数组（裸数组，不得包裹在任何对象里），无其他文字。每元素 {\"title\": \"简短标题(<=20字)\", \"body\": \"一两句完整陈述，剥离单次场景\", \"tags\": [\"主题\"], \"type\": \"episodic\"}。
若能从 transcript 判断当前项目名，输出 project 字段：短标识符（slug 形态，无空格无冒号，如 lingtai、mcp-gateway）；判断不出则省略该字段，不要虚构。project 是数组元素内的字段，不要输出顶层包裹对象（如 {\"project\": \"...\", \"data\": [...]}）。
type 字段取值指引：用户表达的偏好或稳定工作方式 → \"user\"；用户或流程给出的明确反馈结论 → \"feedback\"；其余（事件/决策/坑/约束）→ \"episodic\"；拿不准一律输出 \"episodic\"。
没有值得记的内容时输出 []。";

/// prospective memory encode 增补段（brief 步骤 3 全文逐字）：
/// 将来要做的事（约定/计划/待办）也值得记——会话中有明确将来的事时输出
/// 该条并附 `trigger_at`（RFC3339 UTC 绝对时间，依据今日锚换算）；换算
/// 不可靠时省略字段（只存记忆不挂提醒——**宁可漏提醒不可错日期**）。
/// 独立常量（沿增补先例）：[`ENCODE_SYSTEM_PROMPT`] 本体
/// 一字不动（「增补段之后勿改动措辞」冻结契约保持）——拼接见
/// [`prospective_system_prompt`]（覆盖 encode_prompt 时本段与今日锚恒在）。
pub const ENCODE_PROSPECTIVE_ADDENDUM: &str = r#"将来要做的事（约定/计划/待办）也是值得记的记忆：若会话中有明确将来的事
（如"周五记得和小王复盘"），输出该条并附 trigger_at 字段：RFC3339 UTC
绝对时间（依据上面的"今天是"锚换算）；相对时间无法可靠换算成绝对时间时
省略 trigger_at 字段（只存记忆，不挂提醒——宁可漏提醒不可错日期）。"#;

/// 脱敏认知增补段（system 面，b27/M106 回归）：redact 开启时随 system
/// prompt 尾部在场。M106c 实验链（SDD 账本）实证：单独本段无效（模型
/// 仍弃整段），但与 user 面说明 + 标记自解释三件齐时 D 组 3/3 救活
/// ——双路强化是必要成分，缺一即概率性翻车。三指引：标记=系统脱敏
/// 替换（凭据已被移除）；不复述/不虚构凭据；标记之外照常提炼勿弃整段。
pub const ENCODE_REDACT_AWARE_ADDENDUM: &str = r#"输入中形如 [REDACTED:xxx] 的标记是系统脱敏替换（凭据/密钥已被移除）：不要提炼或复述凭据本身，也不要虚构被替换的值；标记之外的其余事实（约束、流程、决策、踩坑等）照常提炼——不要因为段落里有脱敏标记就放弃整段。"#;

/// 脱敏认知说明（user 面，b27/M106b）：redact 开启且**该段实际含标记**
/// 时作为 user 消息头部前缀——指令贴数据（M106c 实验链：仅本前缀 0/3、
/// 与 system 增补段 + 标记自解释三件齐 3/3，见 [`ENCODE_REDACT_AWARE_ADDENDUM`]
/// 与 [`lingtai_dream::redact::redacted_marker`]）。仅含标记段前置，
/// 无标记段零成本零漂移。
pub const ENCODE_REDACT_NOTE: &str = "注意：下面会话中的 [REDACTED:xxx] 标记是系统脱敏替换（凭据已被移除）。请提炼标记之外的其余事实，不要因标记放弃整段。\n\n";

/// 今日锚行——`\n今天是 {YYYY-MM-DD}（周X）。`（X ∈ 中文周几
/// 「一二三四五六日」，周日 = 日）。日期/周几取入参 `now`（调用点传
/// [`chrono::Utc::now`]，encode 轮首单值——轮内一致）；LLM 依据该锚把
/// 「周五」类相对表述换算成 RFC3339 绝对时间（[`ENCODE_PROSPECTIVE_ADDENDUM`]
/// 指引）。
fn today_anchor(now: chrono::DateTime<chrono::Utc>) -> String {
    use chrono::Datelike as _;
    let w = match now.weekday() {
        chrono::Weekday::Mon => "一",
        chrono::Weekday::Tue => "二",
        chrono::Weekday::Wed => "三",
        chrono::Weekday::Thu => "四",
        chrono::Weekday::Fri => "五",
        chrono::Weekday::Sat => "六",
        chrono::Weekday::Sun => "日",
    };
    format!("\n今天是 {}（周{w}）。", now.format("%Y-%m-%d"))
}

/// 完整 encode system prompt = 基础段 + `\n` +
/// [`ENCODE_PROSPECTIVE_ADDENDUM`] +（`redact` 开启时 +
/// [`ENCODE_REDACT_AWARE_ADDENDUM`]）+ [`today_anchor`]（末位）。基础段 =
/// 生产常量 [`ENCODE_SYSTEM_PROMPT`] 或 encode_prompt 覆盖值（
/// 选择点，trim 后）——**覆盖的只是基础段，锚/增补恒在**（脱敏增补段
/// 仅 `redact = true` 在场；M106c 定稿三件套之一，单路无效双路 3/3）。
fn prospective_system_prompt(
    base: &str,
    now: chrono::DateTime<chrono::Utc>,
    redact: bool,
) -> String {
    let redact_aware = if redact {
        format!("\n{ENCODE_REDACT_AWARE_ADDENDUM}")
    } else {
        String::new()
    };
    format!(
        "{base}\n{ENCODE_PROSPECTIVE_ADDENDUM}{redact_aware}{}",
        today_anchor(now)
    )
}

/// 旧全局编码水位键（**遗留**，迁移源）：活跃键为
/// [`owner_watermark_key`] 的 `enc:o:<owner>`；本键仅在 default owner 新键
/// 缺失时被读取迁移（沿用旧值并写新键），此后不再写入（留痕无害）。
pub const WATERMARK_KEY: &str = "encode_watermark";

/// 共享层原语已迁 [`crate::common`]；此处 re-export 保持
/// `lingtai_dream::encode::{DEFAULT_OWNER, truncate_chars}` 跨 crate 路径
/// 兼容（serve api 模块/session_summary.rs/login.rs 三处消费零改）。
pub use crate::common::{DEFAULT_OWNER, truncate_chars};

/// dream_state 表中的编码级行水位键（按 owner 命名空间）：
/// `enc:o:<owner>` → 该 owner 已处理的最大 transcript 行 id（全局扫描的
/// 本人游标；不变式：值 X ⟹ 无未处理的本人行 id ≤ X）。
pub fn owner_watermark_key(owner: &str) -> String {
    format!("enc:o:{owner}")
}

/// dream_state 表中的编码级"最近已编码哈希"水位键（spec §12.10-3；
/// 按 owner 命名空间）：
/// `enc:o:<owner>:t:<machine>:<session_id>` → 该 owner 该会话最近一次
/// **成功编码**内容的 hash16（[`content_hash16`]）。同会话重捕获同内容
/// （Unchanged）→ 同哈希 → 整条 NOOP（skipped_dup 同类计数）；parse_fail/
/// llm_error 未编码成，不记（重捕获同内容可再试一次）。
pub fn encode_session_key(owner: &str, machine: &str, session_id: &str) -> String {
    format!("enc:o:{owner}:t:{machine}:{session_id}")
}

/// dream_state 表中的行级 fail 计数键（批 15b B2）：`enc:fail:<owner>:<rowid>`
/// → 该 transcript 行连续有损轮数（整体 parse 失败 / 部分坏条 / 部分 add
/// 失败均 +1）。达 [`ENCODE_FAIL_CAP`] 封顶推水位放弃；全成轮清零。
/// 锚行 id 而非会话哈希：重捕获换行 id 后从零计数（新行新机会）。
pub fn encode_fail_key(owner: &str, rowid: &str) -> String {
    format!("enc:fail:{owner}:{rowid}")
}

/// 行级 fail 计数封顶（批 15b B2 规则 3）：连续有损 ≥3 → 推水位放弃该
/// transcript（防坏输出永久阻塞队列反复烧 LLM），error 日志 + fail_capped
/// 计数。3 的量纲：parse-fail 单次重试机制（轮内两连败）+ 跨轮一机会，
/// 封顶前合计至多 4 次 LLM 调用/坏行。
pub const ENCODE_FAIL_CAP: u32 = 3;

/// content 的 FNV-1a 64 十六进制（16 位定宽小写；非安全边界——内容寻址
/// 判重用，与 serve l0 指纹 / 升级级 `ug:` 键同款确定性哈希族，跨进程/
/// 跨编译版本稳定）。
///
/// 本体挪位（spec §A4） [`lingtai_types::pointer::content_hash16`]
/// （serve/mcp 读端点共用，实现逐字不动；单测随原语同迁）——此处
/// re-export 保持 `lingtai_dream::encode::content_hash16` 路径兼容
/// （本文件判重键与 dream 集成测试照旧引用，最小改动形态）。
pub use lingtai_types::pointer::content_hash16;

/// 单条 transcript 送 LLM 前的 content 截断上限（chars，按字符边界）。
const MAX_CONTENT_CHARS: usize = 24_000;

/// parse-fail warn 携带的输出体前缀长度（chars，观测面补齐）：
/// 历史自举 10% parse fail 时 serve warn 无输出体，形态漂移细节无从
/// 确证——先落前 200 chars 收集实证样本，容错键名扩展递延到
/// 有样本后再定（盲改键名违反「先确认无坑再动」）。截断与主链 24k
/// 同走 [`truncate_chars`]（char_indices 边界安全，不劈多字节）。
const RAW_HEAD_CHARS: usize = 200;

/// 编码级 LLM 调用的 max_tokens（提炼输出上限，非截断输入）。
/// 真实开发语料长段（24k chars 输入）的 memory
/// 数组输出实测可达 ~9.4k chars（Qwen3.6 实验finish=length 截断→parse
/// fail 55%，首跑实测）；16384 下 finish=stop 合法 JSON。模拟语料
/// （LOCOMO 短段）从未触发此上限。
const ENCODE_MAX_TOKENS: u32 = 16_384;

/// 编码级一轮报告。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EncodeReport {
    pub transcripts_scanned: usize,
    pub memories_created: usize,
    pub skipped_parse_fail: usize,
    /// parse-fail 单次重试触发数（Task 2）：首次 parse Err 触发的
    /// complete+parse 重试计数——重试成功走正常入库路（不进任何 skipped
    /// 桶），仍败才计 `skipped_parse_fail`。证据链：v5 采集 6 条
    /// parse-fail 样本全部为 `[` 单字符极早停（temperature 0.2 概率性，
    /// 非输入确定性——12609 字符 fail 段重放 3/3 成功），重试是对症
    /// 修法；容错键名扩展判负（无样本支撑）。
    pub parse_retried: usize,
    pub skipped_llm_error: usize,
    pub skipped_dup: usize,
    /// 敏感信息脱敏命中数：LLM 输入侧（transcript
    /// content）+ 产出侧（memory title/body）两道网的总和；`redact = false`
    /// 时恒 0（直通）。并入 on-write 横向对账的输入/产出侧命中
    /// （[`crate::cross_check::cross_check`] 经 `redacted` 出参累计）。
    pub redacted: usize,
    /// prospective memory：item trigger_at 解析失败 fail-open
    /// 丢弃数（字段丢弃、**行保留**——宁可漏提醒不可错日期；不静默计数
    /// ——报告/dream.encode 事件 payload/调度日志三面可见）。
    pub trigger_dropped: usize,
    /// on-write 横向对账计数（additive；`audit_on_write=false` 时恒 0
    /// ——钩子整体短路零漂移）：裁决落定数（含 consistent/coexist/
    /// unverifiable/supersede/new_suspect——「对账过」口径）。
    pub on_write_checked: usize,
    /// supersede——旧条被新代旧归档数。
    pub on_write_superseded: usize,
    /// new_suspect——新条 conflict 进 /review 数。
    pub on_write_flagged: usize,
    /// 对账失败跳过数（LLM 4xx/5xx/不可达、解析失败、动作落库失败、
    /// 检索失败——钩子失败一律计数跳过不阻断 encode 主路）。
    pub on_write_errors: usize,
    /// 写入时校验计数（`audit_on_write=false` 时恒 0——校验整体短路）：
    /// 拿到有效判决的条数。
    pub check_checked: usize,
    /// 判相反且给得出更正——正文换成更正后入库数。
    pub check_corrected: usize,
    /// 判相反无更正——留 pending 人审数。
    pub check_pending: usize,
    /// 没拿到有效判决的条数（调用失败、输出不可解析、熔断期间未校验）
    /// ——这些条目照写 active。
    pub check_errors: usize,
    /// 输出数组中个别坏条（缺 body/字段类型错）跳过数——逐条容错
    /// （批 15b B2 洞②）：坏条不拖垮整批，好条照入库；有坏条 = 有损
    /// 轮 → fail 计数 +1 不推水位，下轮重扫重试。
    pub skipped_bad_item: usize,
    /// 单条 add 落库失败数（批 15b B2 洞③）：不再 `?` bail 整轮——
    /// warn 后继续落后续条目；有失败 = 有损轮 → fail 计数 +1。
    pub add_failed: usize,
    /// 行级 fail 计数达 3 封顶放弃的 transcript 数——推水位放弃
    /// （防坏 transcript 永久阻塞队列烧 LLM 钱）+ error 日志。
    pub fail_capped: usize,
    /// 有损轮重扫时同 source 已入库 body 命中的条目级判重跳过数
    /// （好条不重复入库；重采样 body 漂移的条目照入库由 merge 收敛）。
    pub skipped_dup_item: usize,
}

/// LLM 单条输出的元素形状（title/tags/project/type 可缺省；wire 的
/// "type" 键起反序列化并经 [`item_type`] 白名单映射——"user"/
/// "feedback" 放行直产，其余保守落 episodic）。
#[derive(serde::Deserialize)]
struct RawItem {
    #[serde(default)]
    title: Option<String>,
    body: String,
    #[serde(default)]
    tags: Vec<String>,
    /// （spec §A1-2）：LLM 从 transcript 判断的当前项目名（slug）；
    /// 合法性防呆见 [`valid_project`]（不合法按空处理，不落子 scope）。
    /// **Option 形**（T1 评审 Minor-3）：LLM 显式回 `"project": null` 时
    /// String 反序列化失败会拖垮整个 JSON 数组 → parse_fail + 水位推进 =
    /// 该 transcript 编码永久丢失；Option 化把 null 容忍为缺省。
    #[serde(default)]
    project: Option<String>,
    /// （纯 AI 流水线入口）：LLM 自报的记忆类型，白名单映射见
    /// [`item_type`]——"user"/"feedback" 放行；"semantic"/"procedural" 不
    /// 开放（升格/流程归纳是 upgrade/人工面语义，encode 直产会绕过升格
    /// 治理）；非法/缺失/null 保守落 episodic。Option 形同 project：显式
    /// null 容忍为缺省。
    #[serde(default, rename = "type")]
    type_: Option<String>,
    /// prospective memory：LLM 自报的将来事项触发时刻（RFC3339
    /// 绝对串）。**原样透传**——「解析后校验」分层（brief 步骤 3）：归一
    /// 与 fail-open 在 encode_owner 消费面的 [`normalize_or_drop_trigger_at`]
    /// （非法字段丢弃、行保留 + trigger_dropped 计数）。Option 形同
    /// project/type：显式 null 容忍为缺省。
    #[serde(default)]
    trigger_at: Option<String>,
}

/// （spec §A1-2）子 scope 项目段合法性：trim 后非空、不含 `:`
/// （不伪造第四段——scope 分段以 `:` 为界）、长度 ≤ 64 chars（slug 短
/// 标识符；防 LLM 长篇输出膨胀 scope）。不合法按空处理（落 base scope，
/// 不报错——prompt 已指引省略字段，此处对 LLM 输出防呆）。
fn valid_project(project: &str) -> Option<&str> {
    let p = project.trim();
    if p.is_empty() || p.contains(':') || p.chars().count() > 64 {
        None
    } else {
        Some(p)
    }
}

/// （纯 AI 流水线入口）：wire `type` 键 → 入库 [`MemoryType`] 的
/// 白名单映射：`"user"`（用户表达的偏好/稳定工作方式）→ User、
/// `"feedback"`（用户或流程给出的明确反馈结论）→ Feedback；**其余一切**
/// ——显式 `"episodic"`（照落原位）、`"semantic"`/`"procedural"`（不开放：
/// 升格/流程归纳是 upgrade/人工面语义，encode 直产会绕过升格治理）、
/// 大小写/空白不匹配、乱串、缺失——保守落 Episodic（零漂移：type 自报前
/// 行为不变）。精确匹配不 trim：宽容面只放宽到白名单两值，不放宽匹配
/// 规则（`" user"` 落 episodic 是保守方向）。
fn item_type(raw: Option<&str>) -> MemoryType {
    match raw {
        Some("user") => MemoryType::User,
        Some("feedback") => MemoryType::Feedback,
        _ => MemoryType::Episodic,
    }
}

/// （brief 步骤 3「解析后校验」）NewMemory.trigger_at 的 encode
/// 消费面钩子：经**归一单点** [`normalize_trigger_at`]（REST/MCP/dream
/// 写入面同一单点——不绕）——
/// - `Some(raw)` 合法（RFC3339，含偏移形态）→ 原位替换为 UTC Z 纳秒
///   定长串（[`Lingtai::add`] 的二次归一对自产物幂等），返回 false；
/// - `Some(raw)` 非法 → **置 None（字段丢弃）**并 warn（不静默），返回
///   true（调用方计 `trigger_dropped`——行保留，宁可漏提醒不可错日期）；
/// - `None` → 不动，返回 false（零漂移）。
fn normalize_or_drop_trigger_at(m: &mut NewMemory) -> bool {
    match m.trigger_at.take() {
        None => false,
        Some(raw) => match normalize_trigger_at(&raw) {
            Ok(normalized) => {
                m.trigger_at = Some(normalized);
                false
            }
            Err(e) => {
                tracing::warn!(error = %e, raw = %raw,
                    "dream encode: item trigger_at is not RFC3339; dropping field \
                     (fail-open; memory row kept)");
                true
            }
        },
    }
}

/// 单轮编码（逐 owner）：owners 集 = transcripts DISTINCT
/// owner（确定性排序）→ 逐 owner 扫一批 → 过滤本人行 → LLM 提炼 →
/// 幂等判重入库 → 推进本人水位。返回**聚合报告**（各 owner 计数之和，
/// 调度层口径不变）；事件按 owner 各落一条（payload 带 owner）。返回
/// `Err` 仅当整轮不可达（连接错误）或底账读写失败——水位不动。
/// `default_user`（归属评审 Important 1）：owner=="default"（未鉴权
/// / 单 token 部署）行的 episodic 落 `personal:<default_user>`（改前行为
/// 保持，[`scope_of_owner`]）；具名 owner 落 `personal:<owner>` 不受影响。
/// `redact`：true = LLM 输入侧（content，**先脱敏后截断**
/// ——preflight A1：脱敏标记不吃 24k 窗口预算）与产出侧（memory title/body）
/// 双重过滤，命中计入报告；false = 直通。
/// `audit_on_write`：true = 每条候选记忆入库前过写入时校验
/// （[`crate::write_check`]——对照源段原文），入库后同轮横向对账
/// （[`crate::cross_check::cross_check`]——同 scope 近邻矛盾发现）；
/// false = 两道检查整体短路。
/// `chat_audit`：两道写入时检查的独立 LLM 客户端位（小模型路由）
/// ——write_check 与 cross_check 的裁决打此客户端；`chat` 仍只管总结主路。
/// `encode_prompt`（选择点配套）：encode 级 system prompt 覆盖——
/// **None / 空白串 = 现行生产常量 [`ENCODE_SYSTEM_PROMPT`] 逐字零漂移**
/// （缺省铁则）；配置值 trim 后生效。消费动机是消融跑数 D/H 臂的域适配
/// prompt（生产 prompt 是编码 Agent 会话口径，对 LoCoMo 等日常生活语料
/// 结构性输出 `[]`——见 T8 报告发现一）：**方法学对照件非生产行为变更**，
/// 域适配 prompt 值只进跑数 EXTRA_TOML 与报告，不入 config.example 生效
/// 键。输出 JSON 数组契约（title/body/tags/project/type/trigger_at）不随
/// prompt 覆盖变化——parse 层（[`parse_items`]）不动，配了不兼容契约的
/// prompt 自负 parse_fail 计数（水位照推的既有失败分类）。
/// 选定基础段后恒拼接 [`ENCODE_PROSPECTIVE_ADDENDUM`] + 今日
/// 锚（[`prospective_system_prompt`]）——覆盖 encode_prompt 时锚/增补
/// 同样在场（覆盖的只是基础段）。
#[allow(clippy::too_many_arguments)] // 第 8 参（encode_prompt）——沿 encode_owner 位置参数先例
pub async fn encode_pass(
    lt: Arc<Lingtai>,
    chat: &ChatClient,
    chat_audit: &ChatClient,
    default_user: &str,
    batch: usize,
    redact: bool,
    audit_on_write: bool,
    encode_prompt: Option<&str>,
) -> anyhow::Result<EncodeReport> {
    // prompt 选择点——None/空白 → 生产常量（零漂移锚）；
    // 配置值 trim 后生效（toml 多行串首尾空白不侵入可比性）。
    // 选定基础段后恒拼接 prospective 增补段 + 动态今日锚
    // （[`prospective_system_prompt`]）——覆盖 encode_prompt 时锚/增补
    // 同样在场（覆盖的只是基础段；LLM 把「周五」类相对表述换算成
    // RFC3339 绝对时间需要「今天是」参照）。锚取轮首单值（轮内一致）。
    let base_prompt: &str = encode_prompt
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or(ENCODE_SYSTEM_PROMPT);
    let system_prompt = prospective_system_prompt(base_prompt, chrono::Utc::now(), redact);
    // 逐 owner 处理——owners 集来自 transcripts 行的 DISTINCT
    // owner。空 owner 行防御（NewTranscript 无校验面，DB 直写/上游缺陷
    // 可能落空串行）：空串派生 scope `personal:` 过不了 NewMemory 校验，
    // 会毒化整轮（lt.add 恒 Err）——剔除；剔除后无有效 owner 单次 warn
    // 后空转（缺省铁则风格）
    let owners: Vec<String> = lt
        .store
        .transcript_owners()
        .await?
        .into_iter()
        .filter(|o| !o.is_empty())
        .collect();
    if owners.is_empty() {
        warn_no_owners_once();
        return Ok(EncodeReport::default());
    }
    let limit = u32::try_from(batch.max(1)).unwrap_or(u32::MAX);
    // 异步嵌入任务的 spawn 句柄（每条 add 后 spawn 嵌入，
    // 批处理不串行等嵌入；显式 Handle spawn 与本函数解耦）
    let rt = tokio::runtime::Handle::current();

    // 写入时校验的连续失败熔断器：一轮一个、各 owner 共用——判别端点
    // 不可达是轮级属性，不该让每个 owner 各付一遍超时
    let mut check_breaker = StreakBreaker::default();
    let mut total = EncodeReport::default();
    for owner in &owners {
        let rep = encode_owner(
            &lt,
            chat,
            chat_audit,
            owner,
            default_user,
            limit,
            redact,
            audit_on_write,
            &system_prompt,
            &rt,
            &mut check_breaker,
        )
        .await?;
        total.transcripts_scanned += rep.transcripts_scanned;
        total.memories_created += rep.memories_created;
        total.skipped_parse_fail += rep.skipped_parse_fail;
        total.parse_retried += rep.parse_retried;
        total.skipped_llm_error += rep.skipped_llm_error;
        total.skipped_dup += rep.skipped_dup;
        total.redacted += rep.redacted;
        total.trigger_dropped += rep.trigger_dropped;
        total.on_write_checked += rep.on_write_checked;
        total.on_write_superseded += rep.on_write_superseded;
        total.on_write_flagged += rep.on_write_flagged;
        total.on_write_errors += rep.on_write_errors;
        total.check_checked += rep.check_checked;
        total.check_corrected += rep.check_corrected;
        total.check_pending += rep.check_pending;
        total.check_errors += rep.check_errors;
        total.skipped_bad_item += rep.skipped_bad_item;
        total.add_failed += rep.add_failed;
        total.fail_capped += rep.fail_capped;
        total.skipped_dup_item += rep.skipped_dup_item;
    }
    Ok(total)
}

/// 无有效 owner 的单次 warn（进程生命周期只提示一次，后续轮安静空转——
/// 与调度器"未配置 llm.chat"缺省铁则同风格；encode_pass 无跨轮状态，
/// 以进程级 AtomicBool 记"已提示"）。触发面：空库（无任何 transcripts）
/// 或 owners 全为空串（畸形行，见函数头防御）。
fn warn_no_owners_once() {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        tracing::warn!(
            "dream encode 空转：transcripts 表无有效 owner（空库或 owner 全空串）；\
             捕获入库后下一轮自动恢复（单次提示，不刷屏）"
        );
    }
}

/// 单 owner 一轮编码（[`encode_pass`] 的逐 owner 内核）：本人水位读取
/// （含 default 的旧键迁移）→ 全局扫描一批 → **按 owner 过滤
/// 本人行**（跨 owner 行不处理）→ 逐条 LLM 提炼 → 幂等判重入库 →
/// 推进本人水位 + 落本人事件。
///
/// 水位推进（铁则）：本人水位只推进**本人已处理的最大行 id**——
/// 混窗内更高的跨 owner 行不得推高本人水位。唯一例外见函数尾：本窗
/// **零本人行**时游标推进到窗尾（窗内无本人行 → 不跳过任何本人行，
/// 不变式保持；不推进则本人新行会被高频 owner 的行墙挡在窗外——batch
/// 窗被他人行占满时本人行永远不落窗内，语义性饿死）。纯游标推进：
/// 不落事件、不计报告（稳态安静）。
/// 写入时校验的熔断器刚打开时告警一次（之后本轮余下条目静默跳过）。
fn warn_breaker_open(opened: bool, transcript_id: &str, owner: &str) {
    if opened {
        tracing::warn!(
            transcript_id,
            owner,
            "dream encode: write check breaker open; the rest of this round is written without checking"
        );
    }
}

#[allow(clippy::too_many_arguments)] // 第 8–11 参（audit_on_write/chat_audit/system_prompt/check_breaker）——参数面沿既有位置风格
async fn encode_owner(
    lt: &Arc<Lingtai>,
    chat: &ChatClient,
    chat_audit: &ChatClient,
    owner: &str,
    default_user: &str,
    limit: u32,
    redact: bool,
    audit_on_write: bool,
    system_prompt: &str,
    rt: &tokio::runtime::Handle,
    check_breaker: &mut StreakBreaker,
) -> anyhow::Result<EncodeReport> {
    let mut report = EncodeReport::default();
    let wm_key = owner_watermark_key(owner);
    // 行水位读取 + default 迁移：新键缺而旧全局键在 → 沿用
    // 旧值并写新键（旧键不动，留痕无害）；其他 owner 无水位从头扫
    let mut wm = lt.store.get_dream_state(&wm_key).await?;
    if wm.is_none()
        && owner == DEFAULT_OWNER
        && let Some(old) = lt.store.get_dream_state(WATERMARK_KEY).await?
    {
        lt.store.set_dream_state(&wm_key, &old).await?;
        wm = Some(old);
    }
    // 全局扫描（store 经 async trait，阻塞池在实现内部）
    let transcripts = lt
        .store
        .unprocessed_transcripts(wm.as_deref(), limit, false)
        .await?;
    // 全局扫描跨 owner——只取本人行；跨 owner 行不处理，其行 id
    // 也不得推高本人水位（推进规则见函数尾）
    let own: Vec<&TranscriptRecord> = transcripts.iter().filter(|t| t.owner == owner).collect();
    report.transcripts_scanned = own.len();

    // 归属（核心修复 + 归属评审 Important 1）：具名 owner 落本人库；
    // owner=="default"（未鉴权/单 token 部署）落配置的 personal:<default_user>
    // （改前行为保持，见 [`scope_of_owner`]）
    let scope = scope_of_owner(owner, default_user);
    // 本人最后一条已处理 transcript 的 id（本轮结束写回水位；各失败分类
    // 均推进，唯独整轮不可达提前 bail 时不会走到写回）。
    let mut last_processed: Option<&str> = None;

    for t in own {
        let hash = content_hash16(&t.content);
        let source = transcript_source(t);
        let enc_key = encode_session_key(owner, &t.machine, &t.session_id);
        // 会话哈希水位读取（原 default 旧全局键迁移读已于 2026-12-02 迁移
        // 截断后移除——旧库被最低版本拒绝门拦截，旧键不可达）
        let enc_val = lt.store.get_dream_state(&enc_key).await?;
        // 同哈希水位跳过（spec §12.10-3）：该会话最近已编码内容与
        // 当前逐字节相同（重捕获 Unchanged 等，行 id 已换）→ 整条 NOOP
        if enc_val.as_deref() == Some(hash.as_str()) {
            tracing::debug!(transcript_id = %t.id, owner, "dream encode: same content hash; skip");
            report.skipped_dup += 1;
            last_processed = Some(t.id.as_str());
            continue;
        }
        // 幂等判重（双保险）：该 content 寻址 source 已产出过记忆
        // → 跳过并推进；命中时回补哈希水位（水位缺失/被清而记忆在场的
        // 存量收敛路径）。命中过滤到**本人 scope 子树**（判重范围裁定；
        // spec §A1-2 扩段）：同 (machine, session) 两 owner 字节相同
        // 内容时 source 逐字节相同，无 scope 过滤会令第二 owner 误
        // `skipped_dup` 拿不到记忆——判重与落库同映射（[`scope_of_owner`]）；
        // project 打标后本人产物可能落 `base:<project>` 三段子 scope，仅比
        // base 两段会漏判重（重扫同 transcript 新建重复条目），故命中面 =
        // base 精确 ∪ `base:` 前缀子树；跨 owner 子树仍互不命中。default =
        // 共享租户，本人子树内全量命中语义不变。
        //
        // 行级 fail 计数在途（批 15b B2）：命中但 fail>0 = 上轮部分成功
        // 有损失——**不整条 skip**（否则损失条目静默永久丢失，洞③ 收口），
        // 改走主链重试（好条经条目级 body 判重 skip，见入库循环）。
        let subtree_prefix = format!("{scope}:");
        let fail_key = encode_fail_key(owner, &t.id);
        let fail_n: u32 = lt
            .store
            .get_dream_state(&fail_key)
            .await?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let existing = lt.store.memories_by_source_prefix(&source).await?;
        let dup = existing
            .iter()
            .any(|m| m.scope == scope || m.scope.starts_with(&subtree_prefix));
        if dup && fail_n == 0 {
            lt.store.set_dream_state(&enc_key, &hash).await?;
            tracing::debug!(transcript_id = %t.id, owner, "dream encode: duplicate transcript; skip");
            report.skipped_dup += 1;
            last_processed = Some(t.id.as_str());
            continue;
        }

        // 输入侧脱敏：先 redact 后截断（A1 裁定——脱敏标记不吃
        // 24k 窗口预算：先截断后脱敏会让替换标记占窗、可见内容失真）
        let (content_red, n_red) = if redact {
            redact_text(&t.content)
        } else {
            (t.content.clone(), 0)
        };
        report.redacted += n_red;
        let content = truncate_chars(&content_red, MAX_CONTENT_CHARS);
        // 脱敏认知说明随段条件前置（M106c 三件套之一——与 system
        // 增补段、标记自解释齐备才稳（单路实证 0/3）；仅含标记段前置，
        // 无标记段零成本零漂移）
        let content = if redact && content.contains("[REDACTED:") {
            format!("{ENCODE_REDACT_NOTE}{content}")
        } else {
            content.to_string()
        };
        // system prompt 经选择点注入（缺省=生产常量逐字）
        let raw = match crate::common::complete_metered(
            chat,
            "encode",
            system_prompt,
            &content,
            ENCODE_MAX_TOKENS,
        )
        .await
        {
            Ok(raw) => raw,
            Err(e) => {
                if is_unreachable(&e) {
                    // 整轮不可达：水位不动，调度层 warn 后下轮重试同一批
                    anyhow::bail!(
                        "dream encode round aborted at transcript {}: chat unreachable: {e:#}",
                        t.id
                    );
                }
                // HTTP 4xx/5xx 等该条失败：跳过坏条，水位仍推进
                tracing::warn!(transcript_id = %t.id, owner, error = %e,
                    "dream encode: chat call failed; skip transcript (watermark advances)");
                report.skipped_llm_error += 1;
                last_processed = Some(t.id.as_str());
                continue;
            }
        };

        // parse-fail 单次重试。首次 parse Err → 同输入重试
        // 一次 complete+parse（v5 采集实证：6 条 parse-fail 样本全部为
        // `[` 单字符极早停——temperature 0.2 概率性而非输入确定性，
        // 12609 字符 fail 段重放 3/3 成功；容错键名扩展判负——无样本
        // 支撑，不盲改键名）。重试成功 → 走下方正常入库路（会话哈希
        // 水位照推）；重试仍 Err → 行级 fail 计数 +1 不推水位（批 15b
        // B2 改语义），封顶放弃。不动面：llm_error（complete Err）不
        // 重试（两分类语义不动）；空数组是合法成功不触发重试。
        let (items, parse_bad) = match parse_items(
            &raw,
            &scope,
            &source,
            valid_project(&t.project),
            &t.at,
        ) {
            Ok(v) => v,
            Err(first) => {
                report.parse_retried += 1;
                // warn 字段结构不动，只加 attempt 区分首次/
                // 重试（首次失败即记——重试救回的条目也留观测痕）
                tracing::warn!(transcript_id = %t.id, owner, error = %first, attempt = 1,
                    raw_head = %truncate_chars(&raw, RAW_HEAD_CHARS),
                    "dream encode: LLM output not a valid memory array; retrying once");
                let raw = match chat
                    .complete(system_prompt, &content, ENCODE_MAX_TOKENS)
                    .await
                {
                    Ok(raw) => raw,
                    Err(e) => {
                        if is_unreachable(&e) {
                            // 整轮不可达：水位不动，调度层 warn 后下轮重试
                            // 同一批（与首次调用同判据——不可达是轮级属性）
                            anyhow::bail!(
                                "dream encode round aborted at transcript {}: chat unreachable: {e:#}",
                                t.id
                            );
                        }
                        // 重试调用本身 HTTP 4xx/5xx：按 llm_error 分类计数
                        // 跳过推进（终局失败是调用错误而非输出坏——不重试
                        // 重试）
                        tracing::warn!(transcript_id = %t.id, owner, error = %e,
                            "dream encode: chat call failed on parse retry; skip transcript \
                             (watermark advances)");
                        report.skipped_llm_error += 1;
                        last_processed = Some(t.id.as_str());
                        continue;
                    }
                };
                match parse_items(&raw, &scope, &source, valid_project(&t.project), &t.at) {
                    Ok(v) => v,
                    Err(e) => {
                        // raw_head 是脱敏链下游的观测——
                        // encode 输入 transcript 已过 serve redact（缺省
                        // true），此处落的是脱敏后文本；redact=false 部署的
                        // 日志暴露属部署方裁定。前 200 chars 与主链 24k 同走
                        // truncate_chars（char_indices 边界安全）。
                        // 行级 fail 计数（批 15b B2 洞①收口）：不再无条件
                        // 推水位——计数 +1 不推，下轮重扫再试；达
                        // [`ENCODE_FAIL_CAP`] 封顶推水位放弃（error 日志）。
                        tracing::warn!(transcript_id = %t.id, owner, error = %e, attempt = 2,
                            raw_head = %truncate_chars(&raw, RAW_HEAD_CHARS),
                            "dream encode: LLM output not a valid memory array; \
                             fail count +1 (watermark holds)");
                        report.skipped_parse_fail += 1;
                        let n = fail_n + 1;
                        if n >= ENCODE_FAIL_CAP {
                            lt.store.set_dream_state(&enc_key, &hash).await?;
                            lt.store.delete_dream_state(&fail_key).await?;
                            tracing::error!(transcript_id = %t.id, owner, fails = n,
                                "dream encode: row fail cap reached; abandon transcript");
                            report.fail_capped += 1;
                            last_processed = Some(t.id.as_str());
                        } else {
                            lt.store.set_dream_state(&fail_key, &n.to_string()).await?;
                        }
                        continue;
                    }
                }
            }
        };
        // 正常入库路（首过成功与重试成功共用；空数组合法成功同途）。
        // 行级容错（批 15b B2）：条目级 body 判重（有损重扫轮好条不
        // 重复入库）+ add 失败不 bail（坏条计数继续）；轮末按
        // 全成 / 有损 / 封顶 三态收水位。
        {
            let mut created = 0usize;
            let mut add_failed = 0usize;
            for mut m in items {
                // prospective memory trigger_at fail-open：LLM 附带
                // 的触发时刻经归一单点校验——非法（非 RFC3339）字段丢弃、
                // **行保留**（宁可漏提醒不可错日期），计数不静默；合法值
                // 归一为 UTC Z 纳秒定长串（Lingtai::add 的二次归一幂等）。
                if normalize_or_drop_trigger_at(&mut m) {
                    report.trigger_dropped += 1;
                }
                // 产出侧脱敏（双重过滤第二道网）：LLM 回显/补全的
                // 凭据（截断边界半截 token 等）入库前再过一遍——
                // title 与 body 两道（B 批①：标题同样可能回显凭据）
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
                // 条目级判重（有损重扫轮）：同 source 已入库 body 逐字节
                // 相同 = 上轮落成的好条 → skip 不重复入库（重采样 body
                // 漂移的条目照入库，重复由 merge pass 收敛——宁可重试
                // 不可丢失的方向安全面）。scope 过滤与 transcript 级判重
                // 同面：跨 owner 同 source 同 body 的合法条目不误杀
                if existing.iter().any(|e| {
                    e.body == m.body && (e.scope == scope || e.scope.starts_with(&subtree_prefix))
                }) {
                    report.skipped_dup_item += 1;
                    continue;
                }
                // 写入时校验（纵向）：入库前对照编码器刚看过的这一段原文
                // 裁决一次（[`crate::write_check`]）。有据照写；相反且
                // 给得出更正 → 正文换成更正；相反无更正 → 留 pending
                // 人审；不可证不拦（测量里这一判的误拦率高，照写）。
                // `audit_on_write=false` 整体短路；校验失败放行（增益件
                // 非正确性前置），连续失败熔断后本轮余下条目不再校验。
                // 四个计数在 add 成功后才入账——只记落库的记忆。
                let mut held = None;
                let mut tally = [0usize; 4];
                if audit_on_write {
                    if !check_breaker.allows() {
                        tally[3] = 1;
                    } else {
                        match write_check(
                            chat_audit,
                            m.title.as_deref(),
                            &m.body,
                            &content,
                            redact,
                            &mut report.redacted,
                        )
                        .await
                        {
                            CheckOutcome::Decided {
                                verdict,
                                reason,
                                correction,
                            } => {
                                warn_breaker_open(check_breaker.record(true), t.id.as_str(), owner);
                                tally[0] = 1;
                                match verdict {
                                    CheckVerdict::Consistent | CheckVerdict::Coexist => {}
                                    CheckVerdict::Unverifiable => {
                                        tracing::debug!(transcript_id = %t.id, owner, reason = %reason,
                                            "dream encode: write check unverifiable; written as drafted");
                                    }
                                    CheckVerdict::Contradictory
                                        if !correction.trim().is_empty() =>
                                    {
                                        // 标题不带：原题可能同错，更正自含事实。
                                        // 触发时刻一并摘掉——更正是另一句陈述，
                                        // 草稿的提醒时刻对它未必成立
                                        m.body = correction;
                                        m.title = None;
                                        if m.trigger_at.take().is_some() {
                                            report.trigger_dropped += 1;
                                        }
                                        tally[1] = 1;
                                    }
                                    verdict => {
                                        m.status = MemoryStatus::Pending;
                                        held = Some((verdict, reason));
                                        tally[2] = 1;
                                    }
                                }
                            }
                            CheckOutcome::Failed { error } => {
                                tracing::warn!(transcript_id = %t.id, owner, error = %error,
                                    "dream encode: write check failed; memory written as drafted");
                                let opened = check_breaker.record(false);
                                warn_breaker_open(opened, t.id.as_str(), owner);
                                tally[3] = 1;
                            }
                        }
                    }
                }
                // 换了更正的条目再判一次重：更正恰与同 source 已入库的某条
                // 正文相同时（有损重扫轮，编码器把记对的事实写反、判别器
                // 纠回原样）不重复入库
                if tally[1] == 1
                    && existing.iter().any(|e| {
                        e.body == m.body
                            && (e.scope == scope || e.scope.starts_with(&subtree_prefix))
                    })
                {
                    report.skipped_dup_item += 1;
                    continue;
                }
                let mem = match lt.add(m).await {
                    Ok(mem) => mem,
                    Err(e) => {
                        // add 失败不 bail（批 15b B2 洞③）：计数继续落
                        // 后续条目；本轮有损 → fail 计数 +1 不推水位
                        tracing::warn!(transcript_id = %t.id, owner, error = %e,
                            "dream encode: add failed for item; continue with rest");
                        add_failed += 1;
                        continue;
                    }
                };
                created += 1;
                report.check_checked += tally[0];
                report.check_corrected += tally[1];
                report.check_pending += tally[2];
                report.check_errors += tally[3];
                if let Some((verdict, reason)) = held {
                    // 留 pending：落 memories.added（等人审信号），到此
                    // 为止——不落 approved、不嵌入、不做横向对账。事件
                    // 失败不阻断 encode 主链（warn 即可）
                    if let Err(e) = lt
                        .append_event(NewEvent {
                            kind: EVENT_MEMORIES_ADDED.to_string(),
                            actor: "dream".to_string(),
                            payload: serde_json::json!({
                                "memory_id": mem.id,
                                "scope": mem.scope,
                            }),
                        })
                        .await
                    {
                        tracing::warn!(memory_id = %mem.id, error = %e,
                            "dream encode: append memories.added failed; encode continues");
                    }
                    tracing::debug!(memory_id = %mem.id, transcript_id = %t.id, owner,
                        verdict = format!("{verdict:?}"), reason = %reason,
                        "dream encode: memory held pending by write check");
                    continue;
                }
                // 自动批准审计事件（spec §B1）——每条新记忆逐条照落
                // memories.approved（actor=dream，payload 带 pipeline/
                // reason `auto:` 前缀，additive 区分人工批准）。事件失败
                // 不阻断 encode 主链：warn 即可（沿 dream 容错惯例，与
                // spawn 嵌入失败同款处置）
                if let Err(e) = lt
                    .append_event(NewEvent {
                        kind: EVENT_MEMORIES_APPROVED.to_string(),
                        actor: "dream".to_string(),
                        payload: serde_json::json!({
                            "memory_id": mem.id,
                            "pipeline": "encode",
                            "reason": "auto: encode",
                        }),
                    })
                    .await
                {
                    tracing::warn!(memory_id = %mem.id, error = %e,
                        "dream encode: append memories.approved failed; encode continues");
                }
                // spawn 后台嵌入（fire-and-forget）——
                // embedder 未配置时空转；失败仅 warn，缺行由
                // `lingtai embed` backfill 补齐
                let lt_e = Arc::clone(lt);
                let mid = mem.id.clone();
                rt.spawn(async move {
                    if let Err(e) = lt_e.embed_memory(&mid).await {
                        tracing::warn!(memory_id = %mid, error = %e,
                            "dream encode: spawned embed failed; backfill will cover");
                    }
                });
                tracing::debug!(memory_id = %mem.id, transcript_id = %t.id, owner,
                    mem_type = mem.type_.as_str(),
                    "dream encode: memory created");
                // （spec 薄弱点②）：on-write 横向对账——每条新记忆
                // 入库后对照同 scope 既有记忆找矛盾（近邻检索 + 智能门 +
                // LLM 裁决 + supersede/new_suspect 动作，见
                // [`crate::cross_check`]）。`audit_on_write=false` 整体短路
                // （encode 路径逐字节零漂移）；钩子失败一律计数跳过不阻断
                // encode 主路（增益件非正确性前置，语义见 cross_check
                // 模块文档）
                if audit_on_write {
                    match crate::cross_check::cross_check(
                        lt,
                        chat_audit,
                        &mem,
                        owner,
                        redact,
                        true,
                        &mut report.redacted,
                    )
                    .await
                    {
                        crate::cross_check::Outcome::Decided(v) => {
                            report.on_write_checked += 1;
                            match v {
                                crate::cross_check::Verdict::SupersedeOld { .. } => {
                                    report.on_write_superseded += 1;
                                }
                                crate::cross_check::Verdict::NewSuspect { .. } => {
                                    report.on_write_flagged += 1;
                                }
                                _ => {}
                            }
                        }
                        crate::cross_check::Outcome::Gated => {}
                        _ => report.on_write_errors += 1,
                    }
                }
            }
            report.memories_created += created;
            report.skipped_bad_item += parse_bad;
            report.add_failed += add_failed;
            let lost = parse_bad + add_failed;
            if lost == 0 {
                // 全成（含空数组产出）：推进该会话"最近已编码"哈希水位
                // ——下次同内容（换行 id 的重捕获）在此整条 NOOP；清
                // 行级 fail 计数（有损史收敛）
                lt.store.set_dream_state(&enc_key, &hash).await?;
                if fail_n > 0 {
                    lt.store.delete_dream_state(&fail_key).await?;
                }
                last_processed = Some(t.id.as_str());
            } else {
                // 有损轮：fail 计数 +1、不推行水位不写哈希水位——下轮
                // 重扫同 transcript（好条 body 判重 skip，损失条目重试）；
                // 达封顶推水位放弃（防坏 transcript 永久阻塞队列烧 LLM）
                let n = fail_n + 1;
                if n >= ENCODE_FAIL_CAP {
                    lt.store.set_dream_state(&enc_key, &hash).await?;
                    lt.store.delete_dream_state(&fail_key).await?;
                    tracing::error!(transcript_id = %t.id, owner, fails = n,
                        lost,
                        "dream encode: row fail cap reached; abandon transcript");
                    report.fail_capped += 1;
                    last_processed = Some(t.id.as_str());
                } else {
                    lt.store.set_dream_state(&fail_key, &n.to_string()).await?;
                }
            }
        }
    }

    if report.transcripts_scanned > 0 {
        if let Some(id) = last_processed {
            // 只推进本人已处理的最大行 id
            lt.store.set_dream_state(&wm_key, id).await?;
        }
        let payload = serde_json::json!({
            "owner": owner,
            "transcripts_scanned": report.transcripts_scanned,
            "memories_created": report.memories_created,
            "skipped_parse_fail": report.skipped_parse_fail,
            "parse_retried": report.parse_retried,
            "skipped_llm_error": report.skipped_llm_error,
            "skipped_dup": report.skipped_dup,
            "redacted": report.redacted,
            // trigger_at fail-open 丢弃计数（additive）
            "trigger_dropped": report.trigger_dropped,
            // on-write 横向对账计数（additive；关态恒 0）
            "on_write_checked": report.on_write_checked,
            "on_write_superseded": report.on_write_superseded,
            "on_write_flagged": report.on_write_flagged,
            "on_write_errors": report.on_write_errors,
            // 写入时校验计数（additive；关态恒 0）
            "check_checked": report.check_checked,
            "check_corrected": report.check_corrected,
            "check_pending": report.check_pending,
            "check_errors": report.check_errors,
            // 行级 fail 计数三键（批 15b B2，additive）
            "skipped_bad_item": report.skipped_bad_item,
            "add_failed": report.add_failed,
            "fail_capped": report.fail_capped,
            "skipped_dup_item": report.skipped_dup_item,
        });
        // 事件 append 非阻断（批 15b B2 洞④）：失败 warn 继续——`?` bail
        // 会令调度层日志 "watermark unchanged" 与实际状态相反
        if let Err(e) = lt
            .append_event(NewEvent {
                kind: crate::EVENT_DREAM_ENCODE.into(),
                actor: "dream".into(),
                payload,
            })
            .await
        {
            tracing::warn!(owner, error = %e,
                "dream encode: append dream.encode event failed; encode round complete");
        }
    } else if let Some(last) = transcripts.last() {
        // 本窗零本人行：游标推进到窗尾（防饥饿，见函数文档）。稳态安静：
        // 不落事件、不计报告。
        lt.store.set_dream_state(&wm_key, &last.id).await?;
    }
    Ok(report)
}

/// transcript 的记忆来源标识（内容寻址，spec §12.10-3）：
/// `lt:t:<machine>:<session_id>:<hash16>`（hash16 = content 的
/// [`content_hash16`]）——判重键不再含行 id（重捕获换 id 跨不过判重的
/// 缺口由此收口）。旧格式存量产物的软失效迁移读已随 2026-12-02
/// 迁移截断移除（旧库被拒绝门拦截不可达）。
fn transcript_source(t: &TranscriptRecord) -> String {
    format!(
        "lt:t:{}:{}:{}",
        t.machine,
        t.session_id,
        content_hash16(&t.content)
    )
}

/// 解析 LLM 输出为待入库记忆列表：先提取 JSON 载荷切片（[`strip_code_fence`]：
/// 容忍 markdown 围栏与前后闲聊文本——vLLM/本地模型常把有效 JSON 包在
/// ```json ... ``` 里甚至夹闲聊，直接解析会落入 parse_fail 且水位推进 =
/// 该 transcript 编码永久丢失），再按
/// JSON 数组反序列化，逐条构造 `NewMemory` 并校验（body 空/越界等构造
/// 失败按整条解析失败计）。空数组（"没有值得记的内容"）返回空列表。
///
/// （spec §A1-2）子 scope 约定：条目带合法 `project`（[`valid_project`]）
/// → 落库 scope = `format!("{base}:{project}")`（三段
/// `personal:<owner>:<project>`，base 为 [`scope_of_owner`] 产物）；
/// 无/非法 project → base 两段零漂移（`NewMemory::validate` 的
/// split_once 校验天然放行三段）。
///
/// 双形态容错：除裸数组（契约形态）外接受顶层
/// `{"project"?: string, "data": [...]}` 包裹对象——Qwen3.6 实测漂移
/// 形态（project 指引诱发模型把 project 提到顶层包裹，v3 重放 55%
/// parse_fail 的根因）。unwrap `data` 为数组体；顶层 `project` 仅当合法
/// slug 时作为**缺省**应用到未自带（合法）project 的元素——元素级优先。
/// 无 `data` 键 / `data` 非数组的对象**仍报错**（静默吞错形态会连真正的
/// 坏输出一起吞成空列表——parse_fail 的可观测性是水位推进语义的前提）。
///
/// （纯 AI 流水线入口）：元素 `type` 键经 [`item_type`] 白名单
/// 映射——user/feedback 直产对应型（status 沿用自动批准的 Active），
/// 非法/缺失保守落 episodic（type 自报前行为零漂移）。
///
/// （spec Part E②）目录名 fallback ②：`dir_project`（调用点
/// 传 transcript 行 project 列——hooks 上报的目录名 `basename $PWD`，经
/// [`valid_project`] 防呆，非法按 None 处理）作为第三档缺省插入项目
/// 缺省链：元素级 → 顶层包裹 → **dir_project** → base 两段。LLM 判断
/// 不出项目（prompt 指引省略不虚构）而目录名在场时，条目仍落三段子
/// scope；dir_project 缺省/非法 → base 两段零漂移——空/非法 project 列
/// 的 transcript 行为与泛化前逐字节一致（缺省铁则）。系统 prompt
/// （[`ENCODE_SYSTEM_PROMPT`]）冻结不动：目录名不进 prompt，parse 层
/// 消费（不改 LLM 契约）。
///
/// prospective memory：元素 `trigger_at`（RFC3339 绝对串，
/// [`ENCODE_PROSPECTIVE_ADDENDUM`] 指引）原样透传进 NewMemory——
/// 「解析后校验」分层（brief 步骤 3）：归一与 fail-open（非法字段丢弃、
/// 行保留、计数）在 encode_owner 消费面（[`normalize_or_drop_trigger_at`]）。
///
/// 逐条容错（批 15b B2 洞②）：数组体内**逐条**反序列化与校验——坏条
/// （缺 body/字段类型错/validate 失败）跳过并计入返回的坏条数，好条
/// 照常构造（沿 entity.rs 逐条容错模式；改前 `Vec<RawItem>` 整体
/// all-or-nothing——1 条坏 9 条好陪葬）。顶层既非数组亦非包裹对象仍
/// 整体 Err（结构坏走 parse-fail 重试路径，与条目级坏分流）。空数组
/// （合法成功）与全坏（bad>0 且零好条）都走 Ok 返回——有损与否由
/// 调用方按 bad 数裁决水位。
///
/// 返回 `(好条目, 坏条数)`。每条的发生时间取会话段的 `at`（事件时间，
/// 调用点传 transcript 行的原值；归一在写入门面——不经 LLM）。
#[allow(clippy::type_complexity)]
fn parse_items(
    raw: &str,
    scope: &str,
    source: &str,
    dir_project: Option<&str>,
    at: &str,
) -> anyhow::Result<(Vec<NewMemory>, usize)> {
    let v: serde_json::Value = serde_json::from_str(strip_code_fence(raw))
        .context("LLM output is not a JSON array of memory items")?;
    // 数组体先取裸 Value 列表（数组/包裹两形态），条目构造逐条容错
    let (raw_values, wrapped_project): (Vec<serde_json::Value>, Option<&str>) = if v.is_array() {
        (v.as_array().unwrap().clone(), None)
    } else if let serde_json::Value::Object(map) = &v {
        let data = map.get("data").context(
            "LLM output is a JSON object without a \"data\" array \
             (wrapped shape must be {\"project\"?, \"data\": [...]})",
        )?;
        let values = data
            .as_array()
            .context("LLM output \"data\" is not a JSON array of memory items")?
            .clone();
        // 顶层 project 防呆同元素级（valid_project：trim/无冒号/≤64），
        // 非法忽略不落段
        let wp = map
            .get("project")
            .and_then(serde_json::Value::as_str)
            .and_then(valid_project);
        (values, wp)
    } else {
        anyhow::bail!("LLM output is neither a JSON array nor a wrapped {{\"data\"}} object");
    };
    let mut out = Vec::with_capacity(raw_values.len());
    let mut bad = 0usize;
    for (i, rv) in raw_values.into_iter().enumerate() {
        let it: RawItem = match serde_json::from_value(rv) {
            Ok(it) => it,
            Err(e) => {
                bad += 1;
                tracing::warn!(item = i, error = %e,
                    "dream encode: bad memory item skipped (row-level tolerance)");
                continue;
            }
        };
        let title = it
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        // 项目打标（spec §A1-2）——合法 project 拼 base 成三段子 scope
        // （null/缺省/非法同落 base 两段：Option 化后 null 容忍为缺省）；
        // 元素级合法 project 优先，退顶层包裹合法 project，
        // 再退 base（元素级非法不可用时不丢信息——用得上就用顶层缺省）；
        // ②（spec Part E②）目录名第三档：两档 LLM 打标均
        // 缺时退 dir_project（transcript 行 project 列）。调用点虽已过
        // valid_project，直调面（测试/工具）可能传未防呆值——此处再过
        // 一道同款防呆（幂等），非法按 None 落 base 不伪造段
        let item_scope = match it
            .project
            .as_deref()
            .and_then(valid_project)
            .or(wrapped_project)
            .or(dir_project.and_then(valid_project))
        {
            Some(p) => format!("{scope}:{p}"),
            None => scope.to_string(),
        };
        let m = NewMemory {
            // LLM 自报 type 白名单映射（user/feedback 放行，其余
            // 保守 episodic）——type 自报前恒 Episodic
            type_: item_type(it.type_.as_deref()),
            scope: item_scope,
            title,
            body: it.body.trim().to_string(),
            confidence: 0.5,
            // 政策——encode 产出直接 active（spec §B1），不再落 pending 人审
            status: MemoryStatus::Active,
            tags: it.tags,
            sources: vec![source.to_string()],
            expires_at: None,
            // wire 值原样透传——「解析后校验」分层（归一与
            // fail-open 在 encode_owner 消费面，见 [`normalize_or_drop_trigger_at`]）
            trigger_at: it.trigger_at,
            fired_at: None,
            occurred_at: Some(at.to_string()),
        };
        if let Err(e) = m.validate() {
            // 逐条容错：validate 失败按坏条跳过计（不再拖垮整批）
            bad += 1;
            tracing::warn!(item = i, error = %e,
                "dream encode: memory item failed validation; skipped");
            continue;
        }
        out.push(m);
    }
    Ok((out, bad))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用会话事件时间（库内规范形态：UTC Z 纳秒定宽串）。
    const AT: &str = "2024-03-12T01:00:00.000000000Z";

    #[test]
    fn system_prompt_constant_locked() {
        // 常量逐字在位（brief 全文）；关键措辞抽样锁定
        assert!(ENCODE_SYSTEM_PROMPT.starts_with("你是 LingTai 灵台的记忆编码器"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("仅一个 JSON 数组"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("没有值得记的内容时输出 []"));
        // M32: 项目打标（spec §A1-2）——prompt 增可选 project 字段指引
        assert!(ENCODE_SYSTEM_PROMPT.contains("project"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("slug"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("不要虚构"));
        // M35 第二刀：输出形态澄清——元素内字段 + 禁顶层包裹 + 裸数组强化
        assert!(ENCODE_SYSTEM_PROMPT.contains("不要输出顶层包裹对象"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("裸数组"));
        assert!(ENCODE_SYSTEM_PROMPT.contains("不得包裹在任何对象里"));
    }

    /// M39（纯 AI 流水线 T3 入口）：prompt 增补段含 type 三值指引——
    /// "user"/"feedback"/"episodic" 三值字面 + 「拿不准一律 episodic」
    /// 保守句在位（指引放增补段，输出格式行的既有句式不动）。
    #[test]
    fn system_prompt_contains_type_value_guidance() {
        for v in ["\"user\"", "\"feedback\"", "\"episodic\""] {
            assert!(ENCODE_SYSTEM_PROMPT.contains(v), "type 指引应含 {v} 字面");
        }
        assert!(ENCODE_SYSTEM_PROMPT.contains("拿不准"), "保守缺省句在位");
    }

    // ---- M96（T6，prospective memory）：增补段 + 今日锚 ----

    /// （M96 T6）增补段常量逐字在位（brief 全文，关键措辞抽样锁定）；
    /// 基础常量 [`ENCODE_SYSTEM_PROMPT`] 本体零漂移——trigger_at 指引与
    /// 今日锚都不进基础常量（「增补段之后勿改动措辞」冻结契约保持，
    /// 增补走独立常量 [`ENCODE_PROSPECTIVE_ADDENDUM`]，锚动态拼接）。
    #[test]
    fn system_prompt_prospective_addendum_locked() {
        assert!(ENCODE_PROSPECTIVE_ADDENDUM.starts_with("将来要做的事"));
        for phrase in [
            "trigger_at 字段",
            "RFC3339 UTC",
            "省略 trigger_at 字段",
            "宁可漏提醒不可错日期",
        ] {
            assert!(
                ENCODE_PROSPECTIVE_ADDENDUM.contains(phrase),
                "增补段应含「{phrase}」"
            );
        }
        assert!(
            !ENCODE_SYSTEM_PROMPT.contains("trigger_at"),
            "基础常量本体零漂移：trigger_at 指引只在增补段"
        );
        assert!(
            !ENCODE_SYSTEM_PROMPT.contains("今天是"),
            "今日锚不进常量（调用点动态拼接）"
        );
    }

    /// （M96 T6）今日锚行形状：`\n今天是 {YYYY-MM-DD}（周X）。`——周几
    /// 中文「一二三四五六日」（周日 = 日）。固定日期锁映射（含周日/周一
    /// 边界；运行日动态值的形状由集成测试锁）。
    #[test]
    fn today_anchor_formats_date_and_cn_weekday() {
        use chrono::TimeZone as _;
        let wed = chrono::Utc.with_ymd_and_hms(2026, 12, 2, 3, 0, 0).unwrap();
        assert_eq!(today_anchor(wed), "\n今天是 2026-12-02（周三）。");
        let sat = chrono::Utc.with_ymd_and_hms(2026, 12, 5, 3, 0, 0).unwrap();
        assert_eq!(today_anchor(sat), "\n今天是 2026-12-05（周六）。");
        let sun = chrono::Utc.with_ymd_and_hms(2026, 12, 6, 3, 0, 0).unwrap();
        assert_eq!(
            today_anchor(sun),
            "\n今天是 2026-12-06（周日）。",
            "周日 = 日（映射边界）"
        );
        let mon = chrono::Utc.with_ymd_and_hms(2026, 12, 7, 3, 0, 0).unwrap();
        assert_eq!(
            today_anchor(mon),
            "\n今天是 2026-12-07（周一）。",
            "周一 = 一（映射边界）"
        );
    }

    /// （M96 T6；M106c 定稿三参——system 增补段回归双路）完整拼接形态：
    /// 基础段（生产常量 / encode_prompt 覆盖值——M91 R-M91-13 选择点产物）
    /// 拼 `\n` 与增补段、（redact 开启时脱敏增补段）与今日锚（末位）。
    /// **覆盖的只是基础段，锚/增补恒在**；redact=false 与 M106 前
    /// prompt 逐字节同。
    #[test]
    fn prospective_system_prompt_appends_addendum_and_anchor() {
        use chrono::TimeZone as _;
        let now = chrono::Utc.with_ymd_and_hms(2026, 12, 2, 3, 0, 0).unwrap();
        // redact=true：脱敏增补段在 prospective 之后、锚之前
        assert_eq!(
            prospective_system_prompt(ENCODE_SYSTEM_PROMPT, now, true),
            format!(
                "{ENCODE_SYSTEM_PROMPT}\n{ENCODE_PROSPECTIVE_ADDENDUM}\n{ENCODE_REDACT_AWARE_ADDENDUM}\
                 \n今天是 2026-12-02（周三）。"
            )
        );
        // redact=false：与 M106 前逐字节同（无脱敏段——加法式门，存量零漂移）
        assert_eq!(
            prospective_system_prompt(ENCODE_SYSTEM_PROMPT, now, false),
            format!(
                "{ENCODE_SYSTEM_PROMPT}\n{ENCODE_PROSPECTIVE_ADDENDUM}\
                 \n今天是 2026-12-02（周三）。"
            )
        );
        // 覆盖基础段：锚/增补同样追加（不随覆盖消失）；脱敏段随 redact 门
        let custom = "你是个人事实提炼器（域适配口径）。输出仅一个 JSON 数组。";
        let sys = prospective_system_prompt(custom, now, true);
        assert!(sys.starts_with(custom), "覆盖值逐字为前缀（基础段）");
        assert!(sys.contains(ENCODE_PROSPECTIVE_ADDENDUM), "增补段恒在");
        assert!(
            sys.contains(ENCODE_REDACT_AWARE_ADDENDUM),
            "脱敏增补段随 redact=true 在场"
        );
        assert!(
            sys.ends_with("今天是 2026-12-02（周三）。"),
            "锚恒在（末位）"
        );
        let sys_off = prospective_system_prompt(custom, now, false);
        assert!(
            !sys_off.contains(ENCODE_REDACT_AWARE_ADDENDUM),
            "redact=false 覆盖路径同样无脱敏段"
        );
        assert!(
            sys_off.ends_with("今天是 2026-12-02（周三）。"),
            "redact=false 锚仍恒在"
        );
    }

    #[test]
    fn parse_items_accepts_optional_fields_and_empty_array() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        let (none, bad) = parse_items("[]", scope, source, None, AT).unwrap();
        assert!(none.is_empty());
        assert_eq!(bad, 0);
        let (one, bad) =
            parse_items(r#"[{"body":"统一用 pnpm。"}]"#, scope, source, None, AT).unwrap();
        assert_eq!(bad, 0);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].title, None);
        assert!(one[0].tags.is_empty());
        assert_eq!(one[0].type_, MemoryType::Episodic);
        // M30（spec §B1，T1 评审 Minor-1 便宜锁）：encode 产出直接 active
        assert_eq!(one[0].status, MemoryStatus::Active);
        assert_eq!(one[0].sources, vec![source]);
    }

    /// 发生时间取会话段的事件时间（`at` 原样进 `occurred_at`——归一在
    /// 写入门面；不经 LLM）。
    #[test]
    fn parse_items_takes_occurred_at_from_session_at() {
        let (items, bad) = parse_items(
            r#"[{"body":"统一用 pnpm。"},{"body":"tantivy 锁冲突先停旧实例。"}]"#,
            "personal:hjx",
            "lt:t:mac-1:2026-11-15:01jd",
            None,
            AT,
        )
        .unwrap();
        assert_eq!(bad, 0);
        assert!(items.iter().all(|m| m.occurred_at.as_deref() == Some(AT)));
    }

    #[test]
    fn parse_items_tolerates_code_fenced_json() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        // ```json 围栏 + 尾随 ```：正常解析入库
        let fenced =
            "```json\n[{\"title\":\"选型\",\"body\":\"统一用 pnpm。\",\"tags\":[\"工程\"]}]\n```";
        let (items, bad) = parse_items(fenced, scope, source, None, AT).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(bad, 0);
        assert_eq!(items[0].title.as_deref(), Some("选型"));
        // 无语言标注的围栏 + 前后空白
        assert!(
            parse_items("  ```\n[]\n```  ", scope, source, None, AT)
                .unwrap()
                .0
                .is_empty()
        );
        // 缺尾栏（截断输出）：剥前导行后照常解析
        assert_eq!(
            parse_items("```json\n[{\"body\":\"内容。\"}]", scope, source, None, AT)
                .unwrap()
                .0
                .len(),
            1
        );
        // 只有围栏头无内容 → 仍是解析失败（坏输出分类不变）
        assert!(parse_items("```json", scope, source, None, AT).is_err());
    }

    #[test]
    fn parse_items_tolerates_chitchat_around_json() {
        // T4-M1 递延：围栏/JSON 前后夹闲聊文本（vLLM/本地模型常见）——
        // 首 [ 到末 ] 切片提取后仍能入库，而不是 parse_fail + 水位推进
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        let chatty = "好的，以下是提炼出的记忆：\n```json\n[{\"title\":\"闲聊\",\"body\":\"围栏前后有闲聊文本也要能入库。\"}]\n```\n希望对你有帮助。";
        let (items, bad) = parse_items(chatty, scope, source, None, AT).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(bad, 0);
        assert_eq!(items[0].title.as_deref(), Some("闲聊"));

        // 无围栏、纯前后闲聊同样提取
        let chatty2 = "提炼结果如下：[{\"body\":\"裸 JSON 前后带闲聊文本。\"}] 以上。";
        assert_eq!(
            parse_items(chatty2, scope, source, None, AT)
                .unwrap()
                .0
                .len(),
            1
        );

        // 纯闲聊无任何 JSON 定界符 → 仍是解析失败（坏输出分类不变）
        assert!(parse_items("这段输出里没有任何 JSON 载荷", scope, source, None, AT).is_err());
    }

    #[test]
    fn parse_items_rejects_bad_json_and_counts_bad_items() {
        let e = parse_items("not json", "personal:hjx", "s", None, AT).unwrap_err();
        assert!(e.to_string().contains("not a JSON array"), "{e:#}");
        // 逐条容错（批 15b B2）：空 body 校验失败按坏条跳过计——不再
        // 拖垮整批
        let (items, bad) =
            parse_items(r#"[{"body":"   "}]"#, "personal:hjx", "s", None, AT).unwrap();
        assert!(items.is_empty());
        assert_eq!(bad, 1, "validate 失败计坏条");
        // 坏条不丢好条：缺 body 坏条 + 好条共存
        let (items, bad) = parse_items(
            r#"[{"title":"坏"},{"body":"好条。"}]"#,
            "personal:hjx",
            "s",
            None,
            AT,
        )
        .unwrap();
        assert_eq!(items.len(), 1, "好条照常构造");
        assert_eq!(bad, 1);
    }

    // ---- M35（T2 评审第二刀）：包裹 {project,data} 形态容错 ----

    /// Qwen3.6 实测漂移形态：顶层 `{"project": ..., "data": [...]}` 包裹
    /// 对象（M32 project 指引诱发模型把 project 提到顶层）——unwrap data
    /// 为数组体；顶层 project（合法 slug 时）作**缺省**应用到未自带
    /// project 的元素；顶层非法 project 忽略（不伪造）；空包裹数组 =
    /// 合法的"没有值得记"。
    #[test]
    fn parse_items_unwraps_wrapped_project_data_shape() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        let raw = r#"{"project": "lingtai", "data": [{"title": "选型", "body": "统一用 pnpm。"}]}"#;
        let (items, bad) = parse_items(raw, scope, source, None, AT).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(bad, 0);
        assert_eq!(
            items[0].scope, "personal:hjx:lingtai",
            "顶层合法 project 作缺省应用"
        );
        // 顶层非法 project（含冒号 → 伪造第四段）→ 忽略，元素落 base
        let raw_bad = r#"{"project": "a:b", "data": [{"body": "内容。"}]}"#;
        let (items, _) = parse_items(raw_bad, scope, source, None, AT).unwrap();
        assert_eq!(
            items[0].scope, "personal:hjx",
            "顶层非法 project 忽略不落段"
        );
        // 空包裹数组 = 合法的"没有值得记"
        assert!(
            parse_items(
                r#"{"project": "lingtai", "data": []}"#,
                scope,
                source,
                None,
                AT
            )
            .unwrap()
            .0
            .is_empty()
        );
    }

    /// 元素级 project 优先于顶层缺省；无（合法）project 的元素吃顶层缺省。
    #[test]
    fn parse_items_element_project_overrides_wrapped_default() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        let raw = r#"{"project": "lingtai", "data": [
            {"body": "元素级打标。", "project": "mcp-gateway"},
            {"body": "无元素级，吃顶层缺省。"},
            {"body": "元素级非法（含冒号），退顶层缺省。", "project": "x:y"}
        ]}"#;
        let (items, _) = parse_items(raw, scope, source, None, AT).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].scope, "personal:hjx:mcp-gateway", "元素级优先");
        assert_eq!(items[1].scope, "personal:hjx:lingtai", "无元素级吃顶层缺省");
        assert_eq!(
            items[2].scope, "personal:hjx:lingtai",
            "元素级非法不可用 → 退顶层合法缺省（保信息不落 base）"
        );
    }

    /// 无 data 键的对象 / data 非数组 / 非对象非数组 → 仍 fail（不静默吞
    /// ——静默吞错形态会连真正的坏输出一起吞成空列表，parse_fail 的
    /// 可观测性是水位推进语义的前提）。
    #[test]
    fn parse_items_object_without_data_array_still_fails() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:2026-11-15:01jd";
        assert!(
            parse_items(r#"{"project": "lingtai"}"#, scope, source, None, AT).is_err(),
            "无 data 键"
        );
        assert!(
            parse_items(r#"{"items": [{"body": "x"}]}"#, scope, source, None, AT).is_err(),
            "别的键名不认"
        );
        assert!(
            parse_items(r#"{"data": "not-an-array"}"#, scope, source, None, AT).is_err(),
            "data 非数组"
        );
        assert!(
            parse_items(r#""bare string""#, scope, source, None, AT).is_err(),
            "裸字符串"
        );
        assert!(
            parse_items("42", scope, source, None, AT).is_err(),
            "裸数字"
        );
    }

    /// （M32，spec §A1-2）project 产出 → 三段子 scope
    /// `personal:<owner>:<project>`：base 与合法 project 以 `:` 拼接；
    /// 首尾空白 trim 后生效。
    #[test]
    fn parse_items_appends_valid_project_to_sub_scope() {
        let base = "personal:hjx";
        let source = "lt:t:mac-1:s-1:01jd";
        // M32: 项目打标（spec §A1-2）
        let (items, _) = parse_items(
            r#"[{"body":"统一用 pnpm。","project":"lingtai"}]"#,
            base,
            source,
            None,
            AT,
        )
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].scope, "personal:hjx:lingtai",
            "project 非空合法 → base:project 三段子 scope"
        );
        // 首尾空白 trim 后仍生效（slug 形态归一）
        let (items, _) = parse_items(
            r#"[{"body":"统一用 pnpm。","project":"  lingtai  "}]"#,
            base,
            source,
            None,
            AT,
        )
        .unwrap();
        assert_eq!(items[0].scope, "personal:hjx:lingtai");
    }

    /// （M32，spec §A1-2）无 project 字段 / 空串 → 两段 base scope 零漂移
    /// （存量部署与既有集成测试行为不变）。
    #[test]
    fn parse_items_without_project_keeps_base_scope() {
        let base = "personal:hjx";
        let source = "lt:t:mac-1:s-1:01jd";
        for raw in [
            r#"[{"body":"统一用 pnpm。"}]"#,
            r#"[{"body":"统一用 pnpm。","project":""}]"#,
        ] {
            let (items, _) = parse_items(raw, base, source, None, AT).unwrap();
            // M32: 项目打标（spec §A1-2）
            assert_eq!(items[0].scope, base, "无/空 project → 两段 base 不漂移");
        }
    }

    /// （M32 防呆）LLM 输出非法 project（含冒号/纯空白/超长 >64 chars）→
    /// 按空处理落 base scope：不报错（水位照推）、不虚构子 scope。
    #[test]
    fn parse_items_invalid_project_falls_back_to_base_scope() {
        let base = "personal:hjx";
        let source = "lt:t:mac-1:s-1:01jd";
        let overlong = "p".repeat(65);
        let overlong_raw = format!(r#"[{{"body":"统一用 pnpm。","project":"{overlong}"}}]"#);
        for (raw, why) in [
            (
                r#"[{"body":"统一用 pnpm。","project":"a:b"}]"#,
                "含冒号会伪造第四段",
            ),
            (overlong_raw.as_str(), "超长 >64 chars"),
            (r#"[{"body":"统一用 pnpm。","project":"   "}]"#, "纯空白"),
        ] {
            let (items, _) = parse_items(raw, base, source, None, AT).unwrap();
            // M32: 项目打标（spec §A1-2）
            assert_eq!(items[0].scope, base, "非法 project（{why}）按空处理");
        }
        // 64 chars 边界恰好放行（≤64 含边界）
        let edge = "p".repeat(64);
        let edge_raw = format!(r#"[{{"body":"统一用 pnpm。","project":"{edge}"}}]"#);
        let (items, _) = parse_items(&edge_raw, base, source, None, AT).unwrap();
        assert_eq!(items[0].scope, format!("{base}:{edge}"));
    }

    /// （M32，T1 评审 Minor-3 回归）LLM 显式输出 `"project": null` → 容忍
    /// 为缺省（落 base 两段），不得因 String 反序列化失败拖垮整个 JSON
    /// 数组 → parse_fail + 水位推进 = 该 transcript 编码永久丢失。
    #[test]
    fn parse_items_tolerates_explicit_null_project() {
        let base = "personal:hjx";
        let source = "lt:t:mac-1:s-1:01jd";
        let (items, _) = parse_items(
            r#"[{"body":"统一用 pnpm。","project":null}]"#,
            base,
            source,
            None,
            AT,
        )
        .unwrap();
        // M32: null project 容忍（Option 化）——不丢条、不落子 scope
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].scope, base);
        // null 与其它条目混排同样整批容忍
        let (items, _) = parse_items(
            r#"[{"body":"统一用 pnpm。","project":null},{"body":"统一用 pnpm。","project":"lingtai"}]"#,
            base,
            source,
            None,
            AT,
        )
        .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].scope, base);
        assert_eq!(items[1].scope, "personal:hjx:lingtai");
    }

    // ---- M39：encode 直产 user/feedback 型（type 白名单 + 缺省 episodic）----

    /// （M39）type 白名单映射纯函数锁：`"user"`→User、`"feedback"`→Feedback，
    /// 其余一切——显式 `"episodic"`（照落原位）、`"semantic"`/`"procedural"`
    /// （不开放：升格/流程归纳是 upgrade/人工面语义，encode 直产会绕过
    /// 升格治理）、大小写/空白不匹配、乱串、缺失——保守落 Episodic
    /// （零漂移：pre-M39 行为不变）。
    #[test]
    fn item_type_whitelist_maps_and_defaults_to_episodic() {
        assert_eq!(item_type(Some("user")), MemoryType::User);
        assert_eq!(item_type(Some("feedback")), MemoryType::Feedback);
        for raw in [
            Some("episodic"),
            Some("semantic"),
            Some("procedural"),
            Some("User"),
            Some(" user"),
            Some("乱串"),
            None,
        ] {
            assert_eq!(
                item_type(raw),
                MemoryType::Episodic,
                "非白名单值 {raw:?} 必须保守落 episodic"
            );
        }
    }

    /// （M39）wire `type` 键经白名单映射入库：user/feedback 放行对应型，
    /// "episodic" 照落原位；status 沿用 M30 Active（R-M39-4：扩型不新开
    /// 批准通道）。
    #[test]
    fn parse_items_maps_wire_type_to_user_and_feedback() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:s-1:01jd";
        let (items, _) = parse_items(
            r#"[
            {"body":"用户表达偏好：统一用 pnpm。","type":"user"},
            {"body":"用户反馈：周报太长，要精简。","type":"feedback"},
            {"body":"tantivy 索引被旧实例占用会报锁冲突。","type":"episodic"}
        ]"#,
            scope,
            source,
            None,
            AT,
        )
        .unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].type_, MemoryType::User);
        assert_eq!(items[1].type_, MemoryType::Feedback);
        assert_eq!(items[2].type_, MemoryType::Episodic);
        // R-M39-4：扩型沿用 M30 自动批准通道——status 不因 type 变化
        assert_eq!(items[0].status, MemoryStatus::Active);
        assert_eq!(items[1].status, MemoryStatus::Active);
    }

    /// （M39）非法值（"semantic"/"procedural"/乱串）/ 缺失 / 显式 null →
    /// 全部保守落 episodic（现状锁的显式面；既有测试不改全过是辅证）。
    #[test]
    fn parse_items_illegal_or_missing_type_falls_back_to_episodic() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:s-1:01jd";
        for raw in [
            r#"[{"body":"统一用 pnpm。","type":"semantic"}]"#,
            r#"[{"body":"统一用 pnpm。","type":"procedural"}]"#,
            r#"[{"body":"统一用 pnpm。","type":"乱串"}]"#,
            r#"[{"body":"统一用 pnpm。"}]"#,
            r#"[{"body":"统一用 pnpm。","type":null}]"#,
        ] {
            let (items, _) = parse_items(raw, scope, source, None, AT).unwrap();
            assert_eq!(
                items[0].type_,
                MemoryType::Episodic,
                "非法/缺失 type 必须保守落 episodic：{raw}"
            );
        }
    }

    // ---- M44（spec Part E②，R-M44-E2）：目录名 fallback ②（parse 层消费）----

    /// （M44 Task 8，spec Part E②）目录名 fallback 链：LLM 静默（无
    /// project 字段）而 `dir_project` 在场 → 三段子 scope；元素级优先；
    /// `dir_project` 非法（valid_project 不过）或 None → base 两段
    /// （零漂移锚——空/非法 project 列的 transcript 行为与改前一致）。
    #[test]
    fn parse_items_dir_project_fallback_applies_when_llm_silent() {
        let (items, _) = parse_items(
            r#"[{"body": "PG 备份须 pg_dump -Fc"}]"#,
            "personal:alice",
            "s",
            Some("lingtai"),
            AT,
        )
        .unwrap();
        assert_eq!(items[0].scope, "personal:alice:lingtai");
    }

    #[test]
    fn parse_items_dir_project_ignored_when_llm_wins() {
        let (items, _) = parse_items(
            r#"[{"body": "x", "project": "mcp-gateway"}]"#,
            "personal:alice",
            "s",
            Some("lingtai"),
            AT,
        )
        .unwrap();
        assert_eq!(items[0].scope, "personal:alice:mcp-gateway"); // 元素级优先
    }

    #[test]
    fn parse_items_dir_project_invalid_falls_to_base() {
        assert_eq!(
            parse_items(
                r#"[{"body":"x"}]"#,
                "personal:alice",
                "s",
                Some("bad:slug"),
                AT
            )
            .unwrap()
            .0[0]
                .scope,
            "personal:alice"
        );
        assert_eq!(
            parse_items(r#"[{"body":"x"}]"#, "personal:alice", "s", None, AT)
                .unwrap()
                .0[0]
                .scope,
            "personal:alice" // 既有测试 3 参改 4 参后 None 恒 base——零漂移锚
        );
    }

    // ---- M96（T6，prospective memory）：trigger_at wire 字段 + fail-open ----

    /// （M96 T6）wire `trigger_at` 字段接收：Option 形——缺失/显式 null
    /// 容忍为缺省（沿 M32 project null 先例，null 不拖垮整批反序列化）；
    /// 值**原样透传**（「解析后校验」分层，brief 步骤 3：归一/fail-open
    /// 在 encode_owner 消费面的 [`normalize_or_drop_trigger_at`]）。
    #[test]
    fn parse_items_accepts_trigger_at_wire_field() {
        let scope = "personal:hjx";
        let source = "lt:t:mac-1:s-1:01jd";
        let (items, _) = parse_items(
            r#"[{"body":"周五记得和小王复盘。","trigger_at":"2026-12-05T00:00:00Z"}]"#,
            scope,
            source,
            None,
            AT,
        )
        .unwrap();
        assert_eq!(
            items[0].trigger_at.as_deref(),
            Some("2026-12-05T00:00:00Z"),
            "wire 值原样透传（归一在消费面）"
        );
        let (items, _) = parse_items(
            r#"[{"body":"周五记得和小王复盘。","trigger_at":null}]"#,
            scope,
            source,
            None,
            AT,
        )
        .unwrap();
        assert_eq!(items[0].trigger_at, None, "显式 null 容忍为缺省");
        let (items, _) =
            parse_items(r#"[{"body":"普通记忆。"}]"#, scope, source, None, AT).unwrap();
        assert_eq!(items[0].trigger_at, None, "缺失零漂移");
    }

    /// （M96 T6）消费面归一/fail-open 钩子：合法 RFC3339（含偏移形态）→
    /// 归一单点产物原位替换（UTC Z 纳秒定长串）；非法（"周五"）→ 置
    /// None 回 true（trigger_dropped 计数方——行保留由调用方保证）；缺省
    /// → 不动回 false。
    #[test]
    fn normalize_or_drop_trigger_at_normalizes_or_fails_open() {
        let item = || NewMemory {
            type_: MemoryType::Episodic,
            scope: "personal:hjx".to_string(),
            title: Some("复盘".to_string()),
            body: "周五记得和小王复盘。".to_string(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec!["lt:t:mac-1:s-1:01jd".to_string()],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
        };
        // 合法 Z 形态 → 纳秒定长串
        let mut m = item();
        m.trigger_at = Some("2026-12-05T00:00:00Z".to_string());
        assert!(!normalize_or_drop_trigger_at(&mut m));
        assert_eq!(
            m.trigger_at.as_deref(),
            Some("2026-12-05T00:00:00.000000000Z"),
            "经归一单点（normalize_trigger_at）"
        );
        // 合法偏移形态 → UTC 归一
        let mut m = item();
        m.trigger_at = Some("2026-12-04T09:30:00+08:00".to_string());
        assert!(!normalize_or_drop_trigger_at(&mut m));
        assert_eq!(
            m.trigger_at.as_deref(),
            Some("2026-12-04T01:30:00.000000000Z"),
            "偏移形态转 UTC Z 纳秒定长串"
        );
        // 非法（非 RFC3339）→ 字段丢弃回 true
        let mut m = item();
        m.trigger_at = Some("周五".to_string());
        assert!(
            normalize_or_drop_trigger_at(&mut m),
            "非法 → true（trigger_dropped 计数方）"
        );
        assert_eq!(m.trigger_at, None, "fail-open：字段丢弃（置 None）");
        // 缺省 → 不动回 false（零漂移）
        let mut m = item();
        assert!(!normalize_or_drop_trigger_at(&mut m));
        assert_eq!(m.trigger_at, None);
    }

    /// M37 T3：raw_head 截断常量在 200 chars 处的 UTF-8 边界锁——
    /// 250 字中文串截后恰 200 字符且是原串字节前缀（截点必在字符边界，
    /// 不劈多字节）；混排串（199 ASCII + 中文尾巴）验证边界按字符而非
    /// 字节计（字节 200 处会劈开汉字）；ASCII 恰 200；短串原样。
    #[test]
    fn raw_head_truncation_locks_utf8_boundary_at_200() {
        // 纯中文 250 字（每字 3 bytes，总 750 bytes）：200 chars 边界
        // 在字节 600 处——恰为整字边界
        let cjk = "记".repeat(250);
        let head = truncate_chars(&cjk, RAW_HEAD_CHARS);
        assert_eq!(head.chars().count(), 200);
        assert!(cjk.starts_with(head), "head 必须是原串字节前缀");
        assert!(cjk.is_char_boundary(head.len()), "不得劈开多字节字符");
        assert_eq!(head.len(), 600);

        // 混排：199 ASCII 后接中文——第 200 字符是一个完整汉字（3 bytes），
        // 截断点在 199+3=202 字节处，而非字节 200 处（那会劈半个汉字）
        let mixed = format!("{}忆梦境编码", "a".repeat(199));
        let head = truncate_chars(&mixed, RAW_HEAD_CHARS);
        assert_eq!(head.chars().count(), 200);
        assert!(mixed.is_char_boundary(head.len()), "混排截点不劈多字节");
        assert_eq!(head.len(), 202, "第 200 字符取整汉字而非字节劈半");
        assert!(head.ends_with('忆'));

        // ASCII 恰 200：无多字节，字节数即字符数
        let ascii = "x".repeat(250);
        assert_eq!(truncate_chars(&ascii, RAW_HEAD_CHARS).len(), 200);

        // 短串（≤200 字符）原样返回
        let short = "短串原样";
        assert_eq!(truncate_chars(short, RAW_HEAD_CHARS), short);
    }

    /// （M14，R-M14-4）source 内容寻址：`lt:t:<machine>:<session_id>:<hash16>`
    /// ——不含行 id（重捕获换 id 不再改判重键），date 段退役。
    #[test]
    fn transcript_source_is_content_addressed() {
        let t = TranscriptRecord {
            id: "01jdz0aaaaaaaaaaaaaaaaaaaaaa".into(),
            at: "2026-11-15T08:00:00.000000000Z".into(),
            owner: "default".into(),
            machine: "mac-1".into(),
            project: "p".into(),
            session_id: "s".into(),
            agent: "claude-code".into(),
            content: "c".into(),
            purged_at: None,
            untrusted: false,
        };
        assert_eq!(
            transcript_source(&t),
            format!("lt:t:mac-1:s:{}", content_hash16("c")),
            "新格式 = machine:session_id:content 哈希，与行 id/at 无关"
        );
        // 同内容同 session 换行 id（重捕获）→ 判重键不变
        let t2 = TranscriptRecord {
            id: "01jdz0zzzzzzzzzzzzzzzzzzzz".into(),
            at: "2026-11-19T09:00:00.000000000Z".into(),
            ..t.clone()
        };
        assert_eq!(transcript_source(&t), transcript_source(&t2));
    }

    /// （M18，R-M18-4）dream_state 两档水位键的 owner 命名空间形状：
    /// 行水位 `enc:o:<owner>`；会话哈希水位 `enc:o:<owner>:t:<m>:<s>`
    /// ——owner 维度隔离（不同 owner 同 machine+session 互不串水位）。
    #[test]
    fn encode_watermark_keys_are_owner_namespaced() {
        assert_eq!(owner_watermark_key("alice"), "enc:o:alice");
        assert_eq!(owner_watermark_key("default"), "enc:o:default");
        assert_eq!(
            encode_session_key("alice", "mac-1", "s-9"),
            "enc:o:alice:t:mac-1:s-9"
        );
        assert_ne!(
            encode_session_key("alice", "mac-1", "s-9"),
            encode_session_key("bob", "mac-1", "s-9"),
            "同 machine+session 跨 owner 不得共享会话哈希水位"
        );
        assert_ne!(
            encode_session_key("alice", "mac-1", "s-9"),
            encode_session_key("alice", "mac-2", "s-9"),
            "machine 维度隔离（M14 语义保留）"
        );
    }
}
