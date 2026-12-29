//! dev-pipeline 基准 QA 对生成器（M35 Task 3，cargo example 形态，不进
//! CI 网络面——单测纯函数，LLM 调用只发生在真跑）：
//!
//! ```bash
//! cargo run -p lingtai-cli --example generate_devqa -- \
//!   /tmp/lingtai-devlog-v4/lingtai.db /tmp/devqa-seed.json \
//!   /tmp/devqa.json /tmp/devqa-seed-map.json
//! ```
//!
//! ## 双源
//!
//! 1. **seed 透传**：`/tmp/devqa-seed.json`（40 条手工台账/spec 事实，
//!    `[{q,answer,subset}]`）直接进 queries（q/answer/subset 原样）；
//!    M42 起先过**透传门**（R-M42-2 收紧：q 无 ASCII 冒号——tantivy
//!    `字段:值` 400 陷阱 + q/answer 脱敏复扫，命中即丢 + stderr 计数
//!    不静默——坏 seed 生成期即拦，不透传到 eval 撞 400）；gold 由
//!    **确定性词面匹配**从库内记忆定位（标识符 + CJK 二元组打分
//!    ——seed 事实源于本项目开发会话，语料记忆即其事实源；零命中的
//!    seed 丢弃 + stderr 计数，不挂悬空 gold）。
//! 2. **LLM 派生**：sqlite 直读库内记忆（owner=default 单库，无需 serve），
//!    按模板生成五类 QA：
//!    - **temporal**（目标 60）：记忆文本含明确时间表述 → 问「何时/哪天」，
//!      answer 取记忆文本中的时间表述；
//!    - **fact**（目标 100）：记忆内容事实问；
//!    - **cross-topic**（目标 40）：跨记忆主题关联（不同会话来源的两条
//!      记忆配对），gold = 两源记忆 id；
//!    - **profile**（目标 15，M36）：源 type ∈ {user,feedback} 的高层
//!      记忆 → 问用户偏好/工作方式/反馈结论（type 过滤扫描天然保证
//!      gold 限高层——type 路由的正向测试面）；
//!    - **knowledge**（目标 15，M36）：源 type = semantic 的高层记忆
//!      → 问项目知识/机制结论。
//!
//!    高层两 subset 源量少（库内 user+feedback+semantic 共 20 行）——
//!    目标 15 但**源尽即止**，缺口记 `SourceExhausted`（如实计数不注水）。
//!
//!    生成走 omlx Qwen3.6（OpenAI 兼容 `/v1/chat/completions`，
//!    enable_thinking=false，temperature 0.2 由 [`ChatClient`] 内建），
//!    每批 5 条记忆（cross 每批 2 对）请求一批 QA；LLM 失败/校验不过
//!    **跳过计数**不中断。
//!
//! ## gold 唯一可验证性 + 脱敏复核
//!
//! - 派生 QA 的 prompt 铁则：答案必须能且仅能从源记忆唯一推出；校验层
//!   再拦：q 含 answer（泄露）、q 含 ASCII 冒号（tantivy `字段:值` 400
//!   陷阱——R-M19-6 降级面，能在生成侧拦就不留给 eval）、temporal 类
//!   answer 无时间表述、重复 q。
//! - **脱敏复核**：所有派生输出（q+answer）过凭据形态正则组（与
//!   lingtai-ingest extract 同清单：omlx key / sk- / Bearer / DSN 密码 / PAT /
//!   AKIA / JWT）——语料虽经采集侧脱敏，派生层再扫一遍，命中即丢该对
//!   （不替换不过滤，宁少勿漏）。
//!
//! ## 输出形态（前置核实结论，见 task-3 报告）
//!
//! eval `--dataset-file` 的 loader **硬拒空 memories**（`memories 不得为
//! 空`），queries-only 数据集不支持；`--data-dir` 复用预热库必须有
//! `<data_dir>/eval-seed-map.json`（指纹 = memories 数与库 stats COUNT(*)
//! 双比对，无 map 时空库守卫拦非空库）。故本生成器输出：
//!
//! - `<out.json>`：M19 dataset 格式——`memories` = **全库只读镜像**
//!   （所有行含 archived，COUNT(*) 口径对齐指纹守卫；id/title/body/tags
//!   逐行透传），`queries` = seed + 派生（gold = 库内真实 id）；
//! - `<seed-map.json>`（可选第 4 参）：`{"memories": N, "ids": [...]}`
//!   与镜像同序——拷进评测 `--data-dir` 命名为 `eval-seed-map.json` 即
//!   复用（ids[i] ↔ memories[i]，gold 下标映射成立）。
//!
//! 库在 dream 收敛期间会漂（记忆数变化 → 指纹不符显式报错）：评测前先
//! 冻结库（停 serve / 拷目录），必要时对本冻结库重跑本生成器再生成伴生
//! 件——命令对同一 db 是确定性候选选择，可重放。
//!
//! ## 环境变量
//!
//! - `LINGTAI_DEVQA_CHAT_URL`（缺省 `http://127.0.0.1:8002/v1`）
//! - `LINGTAI_DEVQA_CHAT_MODEL`（缺省 `Qwen3.6-35B-A3B-4bit`）
//! - `LINGTAI_DEVQA_CHAT_KEY`（**必填**——真实端点密钥不内置缺省，M35
//!   终审 F-4；缺失即报错指路，同 devlog-bootstrap 的 DEVLOG_LLM_KEY）
//! - `LINGTAI_DEVQA_LIMIT=N`：小样本模式——五类派生目标各截到 N（seed
//!   照常全透传），抽检/冒烟用
//! - `LINGTAI_DEVQA_OFFLINE=1`：跳过 LLM 派生（只 seed 透传 + 镜像），
//!   无端点环境/CI 冒烟（此模式无需密钥）

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use lingtai_llm::{ChatCfg, ChatClient};
use regex::Regex;

// ---- 常量（目标配比：brief 精确值） ----

/// temporal 类派生目标数。
const TARGET_TEMPORAL: usize = 60;
/// fact 类派生目标数。
const TARGET_FACT: usize = 100;
/// cross-topic 类派生目标数。
const TARGET_CROSS: usize = 40;
/// profile 类派生目标数（M36 高层任务面；源尽即止——库内 user+feedback
/// 源量少于目标，如实计数缺口）。
const TARGET_PROFILE: usize = 15;
/// knowledge 类派生目标数（M36 高层任务面；源尽即止——库内 semantic
/// 源量少于目标）。
const TARGET_KNOWLEDGE: usize = 15;

/// 子集名（与 seed 文件/报告口径一致）。
const SUBSET_TEMPORAL: &str = "temporal";
const SUBSET_FACT: &str = "fact";
const SUBSET_CROSS: &str = "cross-topic";
/// M36 高层任务面：问用户偏好/工作方式/反馈结论（源 user+feedback）。
const SUBSET_PROFILE: &str = "profile";
/// M36 高层任务面：问项目知识/机制结论（源 semantic）。
const SUBSET_KNOWLEDGE: &str = "knowledge";

/// 派生候选的正文下限（太短的行问不出可验证问题）。
const MIN_BODY_CHARS: usize = 30;
/// 派生 answer 字符上限（简答口径；cross 两源要点放宽到 80）。
const MAX_ANSWER_CHARS: usize = 60;
/// cross-topic answer 上限（两源要点并置，略宽于单源简答）。
const MAX_CROSS_ANSWER_CHARS: usize = 80;
/// seed 词面匹配的 gold 条数上限（recall@k 分母别被词面泛匹配灌爆）。
const SEED_GOLD_CAP: usize = 4;
/// seed 词面匹配的最低分（低于此视为零命中 → 丢弃该 seed）。
const SEED_GOLD_MIN_SCORE: usize = 3;
/// 每批 LLM 请求的记忆条数（temporal/fact）。
const BATCH_MEMORIES: usize = 5;
/// 每批 LLM 请求的记忆对数（cross-topic）。
const BATCH_PAIRS: usize = 2;
/// 派生生成调用 max_tokens（一批 5 对 JSON 输出的预算）。
const GEN_MAX_TOKENS: u32 = 1024;
/// LLM 单批失败重试次数（一次；再失败计 skip 不中断）。
const LLM_RETRIES: usize = 1;

// ---- sqlite 只读镜像 ----

/// 库内一行记忆（镜像 + 派生候选共用视图）。`mem_type` = memories.type
/// 列（M36 高层 subset 的源过滤键；镜像输出不带——dataset wire 形态
/// 不动）。
#[derive(Debug, Clone)]
struct MemRow {
    id: String,
    status: String,
    mem_type: String,
    title: Option<String>,
    body: String,
    tags: Vec<String>,
    sources: Vec<String>,
}

impl MemRow {
    /// 检索可见性：conflict/archived 对任何查询不可见（R-M2-4）——派生
    /// 候选与 seed gold 只从可见行取，否则 gold 永不可命中。
    fn searchable(&self) -> bool {
        self.status == "active" || self.status == "pending"
    }

    /// 词面匹配/时间检测的文本面（title+body）。
    fn text(&self) -> String {
        match &self.title {
            Some(t) if !t.trim().is_empty() => format!("{t}\n{}", self.body),
            _ => self.body.clone(),
        }
    }

    /// 会话来源键：首个 `lt:t:` 指针去掉窗口后缀与哈希尾——cross-topic
    /// 配对按「不同会话」保证主题异源。
    fn session_key(&self) -> String {
        static WIN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
        let win = WIN.get_or_init(|| Regex::new(r"-w\d+$").unwrap());
        self.sources
            .iter()
            .find(|s| s.starts_with("lt:t:"))
            .and_then(|s| s.strip_prefix("lt:t:"))
            .map(|core| {
                let no_hash = core.rsplit_once(':').map_or(core, |(a, _)| a);
                win.replace(no_hash, "").into_owned()
            })
            .unwrap_or_default()
    }
}

/// 只读打开库并镜像全部记忆行（单条 SELECT = 单快照，dream 并发写期间
/// 读数自洽；ORDER BY id 确定性次序 = 镜像/seed-map/gold 映射的公共序）。
fn load_memories(db: &Path) -> Result<Vec<MemRow>> {
    let uri = format!("file:{}?mode=ro", db.display());
    let conn = rusqlite::Connection::open_with_flags(
        uri,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("只读打开库失败：{}", db.display()))?;
    let mut stmt = conn
        .prepare("SELECT id, status, title, body, tags, sources, type FROM memories ORDER BY id")
        .context("预编译 memories 镜像查询失败")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(MemRow {
                id: r.get(0)?,
                status: r.get(1)?,
                title: r.get(2)?,
                body: r.get(3)?,
                tags: parse_json_strings(r.get::<_, String>(4)?.as_str()),
                sources: parse_json_strings(r.get::<_, String>(5)?.as_str()),
                mem_type: r.get(6)?,
            })
        })
        .context("执行 memories 镜像查询失败")?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.context("读记忆行失败")?);
    }
    if out.is_empty() {
        bail!("库 {} 的 memories 表为空——不是有效语料库", db.display());
    }
    Ok(out)
}

/// JSON 字符串数组列 → Vec<String>（坏 JSON 容错为空——镜像不因列格式
/// 漂移炸掉，tags 缺省语义与 loader 一致）。
fn parse_json_strings(raw: &str) -> Vec<String> {
    serde_json::from_str(raw).unwrap_or_default()
}

// ---- 输出 DTO（M19 dataset wire 形态） ----

/// dataset 的 memories 行（`{"id","title?","body","tags?"}`，缺键由
/// loader 缺省——title None 序列化省略，tags 恒给）。
#[derive(Debug, serde::Serialize, Clone)]
struct MemoryOut {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    body: String,
    tags: Vec<String>,
}

/// dataset 的 queries 行（字段序即任务书口径 `{"q","gold","answer",
/// "subset"}`）。
#[derive(Debug, serde::Serialize, Clone, PartialEq)]
struct QueryOut {
    q: String,
    gold: Vec<String>,
    answer: Option<String>,
    subset: String,
}

/// dataset 顶层。
#[derive(Debug, serde::Serialize)]
struct DatasetOut {
    memories: Vec<MemoryOut>,
    queries: Vec<QueryOut>,
}

/// 伴生 seed-map（拷进评测 --data-dir 改名 eval-seed-map.json；wire 形态
/// = eval 的 `{"memories": N, "ids": [...]}`，ids 与镜像同序）。
#[derive(Debug, serde::Serialize)]
struct SeedMapOut {
    memories: usize,
    ids: Vec<String>,
}

/// 子集配比计数（首见序，报告/自检用）。
fn subset_counts(queries: &[QueryOut]) -> Vec<(String, usize)> {
    let mut order: Vec<String> = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for q in queries {
        if !counts.contains_key(&q.subset) {
            order.push(q.subset.clone());
        }
        *counts.entry(q.subset.clone()).or_insert(0) += 1;
    }
    order
        .into_iter()
        .map(|name| {
            let n = counts[&name];
            (name, n)
        })
        .collect()
}

// ---- 脱敏复核（检测面；规则清单与 lingtai-ingest extract 对齐） ----

/// 派生输出的凭据形态检测（**只检测不替换**——生成器不修数据，命中即
/// 丢该对计数；语料采集侧已 scrub 过一遍，这里是复核层）。
fn redact_hit(text: &str) -> Option<&'static str> {
    static RULES: std::sync::OnceLock<Vec<(&'static str, Regex)>> = std::sync::OnceLock::new();
    let rules = RULES.get_or_init(|| {
        let patterns: &[(&'static str, &str)] = &[
            ("omlx-key", r"hd123\*pos"),
            ("api-key", r"\bsk-[A-Za-z0-9_\-]+"),
            ("bearer", r"(?i)bearer\s+[A-Za-z0-9_\-\.*+/=]{8,}"),
            (
                "dsn-password",
                r"(?i)\b(?:postgres|postgresql)://[^/\s:@]*:[^@\s]+@",
            ),
            ("github-pat", r"gh[pousr]_[A-Za-z0-9]{20,}"),
            ("slack-token", r"xox[baprs]-[A-Za-z0-9\-]{10,}"),
            ("gitlab-pat", r"glpat-[A-Za-z0-9_\-]{20,}"),
            ("google-key", r"AIza[0-9A-Za-z_\-]{30,}"),
            ("aws-akid", r"AKIA[0-9A-Z]{16}"),
            (
                "jwt",
                r"eyJ[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+\.[A-Za-z0-9_\-]+",
            ),
        ];
        patterns
            .iter()
            .map(|(name, pat)| (*name, Regex::new(pat).expect("内置脱敏正则恒合法")))
            .collect()
    });
    rules
        .iter()
        .find(|(_, rx)| rx.is_match(text))
        .map(|(name, _)| *name)
}

// ---- 时间语义检测 ----

/// 剥离地址:端口 / URL / IPv4 形态（`127.0.0.1:8002`、`localhost:8421/mcp`
/// ——host 部分含字母或点才匹配，`18:30` 纯数字时间不受影响）：这些形态
/// 的 `数字:数字` 段会被时间正则误读成「时:分」，temporal 候选池与
/// temporal answer 校验都要在剥离后的文本上做（小样本实测教训：端点类
/// 记忆被误判 temporal，模型顺着问出了「什么端点」）。
fn strip_addr_ports(text: &str) -> String {
    static RX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(r"[A-Za-z0-9_.\-]*[A-Za-z.][A-Za-z0-9_.\-]*:\d+(/\S*)?").unwrap()
    });
    rx.replace_all(text, "").into_owned()
}

/// 文本是否含明确时间表述（temporal 候选筛选 + temporal answer 校验；
/// 地址:端口形态先经 [`strip_addr_ports`] 剥离）：ISO 日期 / 中文月日 /
/// 时:分 / N点 / 星期周几 / 相对时间词。
fn has_time_expr(text: &str) -> bool {
    static RX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let rx = RX.get_or_init(|| {
        // 注意：raw string 不支持 `\` 续行（字面反斜杠进模式），保持单行
        Regex::new(
            r"\d{4}-\d{1,2}-\d{1,2}|\d{1,2}月\d{1,2}日|\d{1,2}[:：]\d{2}|[0-9一二两三四五六七八九十]+点|周[一二三四五六日天]|星期[一二三四五六日天]|昨天|今天|明天|前天|当天|当日|本周|上周|下周|次日|当晚|凌晨|上午|中午|下午|傍晚|晚上|深夜|\d+\s*(天|小时|分钟|周|日)前",
        )
        .unwrap()
    });
    rx.is_match(&strip_addr_ports(text))
}

/// 文本是否含**顺序/里程碑**时间语义（temporal 候选的扩池口径）：本项目
/// 蒸馏记忆的正文几乎不带显式日期（实测严格时间表述仅 ~8 条——时间面
/// 落在 transcripts 指针而非蒸馏正文），时间轴事实主要形如里程碑序
/// （M30 推翻了 X / M12 起改为 Y）与先后表述（先 A 随后 B）。seed 自带
/// 的 temporal 五条里里程碑序问题占四条——「哪个阶段/先后」属本语料的
/// 时间语义，与「何时/哪天」同入 temporal 类（口径记入 task-3 报告）。
/// 文本中的**里程碑记号**提取（M\d{1,2}，双侧边界：左侧是字母/数字则
/// 不是记号——「BM25」的 M25 不算；右侧紧跟字母/数字也不是——「M356」
/// 不含 M35。rust regex 无 look-around，边界在代码里判）。
fn milestone_tokens(text: &str) -> Vec<String> {
    static RX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let rx = RX.get_or_init(|| Regex::new(r"M\d{1,2}").unwrap());
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for m in rx.find_iter(text) {
        let start = m.start();
        let end = m.end();
        // 左边界：字母/数字（含全角？全角字母数字不在 ASCII 类——
        // is_ascii_alphanumeric 只拦 ASCII 侧，BM25/M356 类足够）
        let left_bad = start > 0 && bytes[start - 1].is_ascii_alphanumeric();
        let right_bad = bytes.get(end).is_some_and(|b| b.is_ascii_alphanumeric());
        if !left_bad && !right_bad {
            out.push(m.as_str().to_string());
        }
    }
    out
}

/// 文本是否含**顺序/里程碑**时间语义（temporal 候选的扩池口径）：本项目
/// 蒸馏记忆的正文几乎不带显式日期（实测严格时间表述仅 ~8 条——时间面
/// 落在 transcripts 指针而非蒸馏正文），时间轴事实主要形如里程碑序
/// （M30 推翻了 X / M12 起改为 Y）与先后表述（先 A 随后 B）。seed 自带
/// 的 temporal 五条里里程碑序问题占四条——「哪个阶段/先后」属本语料的
/// 时间语义，与「何时/哪天」同入 temporal 类（口径记入 task-3 报告）。
/// 里程碑记号经 [`milestone_tokens`] 的边界提取（「BM25」不命中——
/// T3 评审 L-1：无左边界时 BM25 命中 M25 是顺序池混入路径）。
fn has_order_expr(text: &str) -> bool {
    static RX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let rx = RX.get_or_init(|| {
        Regex::new(r"第[0-9一二三四五六七八九十]+[步轮阶段]|之[前后]|先[于做是]|随后|接着|最终|推翻|取代|里程碑").unwrap()
    });
    rx.is_match(text) || !milestone_tokens(text).is_empty()
}

/// 派生 q 的 tantivy 语法陷阱检测：ASCII 冒号（`10:30`/`lt:t:` 按
/// `字段:值` 解析）、半角括号/引号/`^~{}`（QueryParser 保留符号）——
/// 命中即 HTTP 400 skip（R-M19-6 降级面），能在生成侧拦就不留给 eval
///（端到端冒烟实测：4 条 skip 里 3 条是派生 q 带半角括号）。全角
/// 「：（）」不触发，无碍中文问句。
fn q_syntax_trap(q: &str) -> bool {
    q.chars()
        .any(|c| matches!(c, ':' | '(' | ')' | '"' | '^' | '~' | '{' | '}'))
}

// ---- seed 透传 + 词面 gold 匹配 ----

/// seed 文件行（`{q,answer,subset}`）。
#[derive(Debug, serde::Deserialize, Clone)]
struct SeedQ {
    q: String,
    answer: String,
    subset: String,
}

/// seed gold 词面匹配的 token 面：ASCII 标识符（≥2 字符，含 `:`/`_`/`.`
/// 连接形如 lt:t:/HYBRID_RECALL/M30/0.4274）+ CJK 二元组（问题措辞的
/// 词面信号）。
#[derive(Debug, Default)]
struct QTokens {
    ascii: Vec<String>,
    bigrams: Vec<String>,
}

/// ASCII 标识符停用词（英文功能词无区分度）。
const ASCII_STOP: &[&str] = &[
    "the", "of", "and", "to", "in", "is", "a", "an", "for", "on", "with", "how", "what", "when",
    "was", "are", "be", "by", "or", "as", "at", "it",
];

/// CJK 二元组停用词（疑问/功能词组合无区分度）。
const BIGRAM_STOP: &[&str] = &[
    "的是", "多少", "什么", "几个", "如何", "哪一", "何时", "哪天", "为什", "是否", "以及", "共有",
    "几种", "哪两", "哪些", "哪件", "几条", "几件", "一个", "这个",
];

/// 提取问题+答案的词面 token（ASCII 小写化匹配；CJK 二元组滑窗）。
fn q_tokens(q: &str, answer: &str) -> QTokens {
    static ASCII_RX: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let rx = ASCII_RX
        .get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_:.\-/]{1,}|\d[\d.\-]{2,}").unwrap());
    let mut ascii: Vec<String> = Vec::new();
    for text in [q, answer] {
        for m in rx.find_iter(text) {
            let t = m
                .as_str()
                .trim_matches(|c: char| c == '.' || c == '-' || c == '/' || c == ':')
                .to_lowercase();
            if t.len() >= 2 && !ASCII_STOP.contains(&t.as_str()) && !ascii.contains(&t) {
                ascii.push(t);
            }
        }
    }
    // CJK 二元组只从问题取（答案常是短泛词——「30」/「五件」无词面价值）
    let mut bigrams: Vec<String> = Vec::new();
    let chars: Vec<char> = q.chars().collect();
    for pair in chars.windows(2) {
        if pair.iter().all(|c| is_cjk(*c)) {
            let b: String = pair.iter().collect();
            if !BIGRAM_STOP.contains(&b.as_str()) && !bigrams.contains(&b) {
                bigrams.push(b);
            }
        }
    }
    QTokens { ascii, bigrams }
}

fn is_cjk(c: char) -> bool {
    ('\u{4e00}'..='\u{9fff}').contains(&c)
}

/// 词面打分：标识符命中 +3（区分度主信号），二元组命中 +1。
fn token_score(text_lower: &str, tok: &QTokens) -> usize {
    let mut score = 0;
    for a in &tok.ascii {
        if text_lower.contains(a.as_str()) {
            score += 3;
        }
    }
    for b in &tok.bigrams {
        if text_lower.contains(b.as_str()) {
            score += 1;
        }
    }
    score
}

/// seed 的库内 gold 定位：可见行打分，取分数 ≥ max(下限, 最佳分一半)
/// 的行（分数降序、id 升序，截 [`SEED_GOLD_CAP`]）；零命中 → 空集（调用
/// 方丢弃该 seed 并计数）。
fn seed_gold(seed: &SeedQ, rows: &[MemRow]) -> Vec<String> {
    let tok = q_tokens(&seed.q, &seed.answer);
    let mut scored: Vec<(usize, &MemRow)> = rows
        .iter()
        .filter(|r| r.searchable() && r.body.chars().count() >= MIN_BODY_CHARS)
        .map(|r| (token_score(&r.text().to_lowercase(), &tok), r))
        .filter(|(s, _)| *s >= SEED_GOLD_MIN_SCORE)
        .collect();
    if scored.is_empty() {
        return Vec::new();
    }
    let best = scored.iter().map(|(s, _)| *s).max().unwrap();
    scored.retain(|(s, _)| s * 2 >= best);
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    scored
        .into_iter()
        .take(SEED_GOLD_CAP)
        .map(|(_, r)| r.id.clone())
        .collect()
}

/// seed 透传门的拦截分类（stderr 文案与 [`SeedStats`] 计数键，M42 Task 4）。
#[derive(Debug, PartialEq)]
enum SeedReject {
    /// q 含 ASCII 冒号——tantivy `字段:值` 解析陷阱（eval 侧 HTTP 400 的
    /// 确定来源，R-M19-6；派生面同款拦截见 [`Skip::SyntaxTrap`]——seed
    /// 透传原先绕过，R-M42-2 收紧后生成期即拦）。
    Syntax,
    /// q/answer 命中凭据形态（附规则名，与派生 `redact:{name}` 同款溯源
    /// ——语料采集侧 scrub 是第一道，这里是 seed 手工台账的复核道）。
    Redact(&'static str),
}

impl SeedReject {
    fn key(&self) -> String {
        match self {
            SeedReject::Syntax => "syntax".to_string(),
            SeedReject::Redact(name) => format!("redact:{name}"),
        }
    }
}

/// seed 透传统计（三类丢弃面各自计数——与派生 skip 同款不静默）。
#[derive(Debug, Default, PartialEq)]
struct SeedStats {
    kept: usize,
    no_gold: usize,
    syntax: usize,
    redact: usize,
}

/// seed 单条的透传门（R-M42-2 收紧面）：① q 含 ASCII 冒号 → [`SeedReject::Syntax`]
/// ② q/answer 命中凭据正则（[`redact_hit`] 同清单）→ [`SeedReject::Redact`]。
/// 窄于派生校验 [`validate_derived`]：只拦确定 400 面（ASCII 冒号）与凭据
/// 面，半角括号/引号等 QueryParser 保留符号不拦——seed 是手工台账，措辞
/// 形态比 LLM 输出可控；全角「：」不触发，无碍中文问句。
fn seed_reject(seed: &SeedQ) -> Option<SeedReject> {
    if seed.q.contains(':') {
        return Some(SeedReject::Syntax);
    }
    redact_hit(&seed.q)
        .or_else(|| redact_hit(&seed.answer))
        .map(SeedReject::Redact)
}

/// seed 透传主路径（M42 Task 4 起 = 校验 + 定位两道门）：每条先过
/// [`seed_reject`]（命中即丢 + stderr 逐条计数，不静默——坏 seed 生成期
/// 即拦，不透传到 eval 撞 400）；过门的再走词面 gold 定位（零命中丢弃 +
/// 计数，M35 的 39/40 kept 口径不变——新门是**额外**拦截面）。kept 条目
/// q/answer/subset 原样透传。
fn seed_queries(seeds: &[SeedQ], rows: &[MemRow]) -> (Vec<QueryOut>, SeedStats) {
    let mut out = Vec::new();
    let mut st = SeedStats::default();
    for s in seeds {
        // 前 40 字的截断形态（stderr 报告面——长问题不刷屏，前缀可 grep）
        let head: String = s.q.chars().take(40).collect();
        if let Some(reason) = seed_reject(s) {
            match reason {
                SeedReject::Syntax => st.syntax += 1,
                SeedReject::Redact(_) => st.redact += 1,
            }
            eprintln!("seed skipped ({}): {head}", reason.key());
            continue;
        }
        let gold = seed_gold(s, rows);
        if gold.is_empty() {
            st.no_gold += 1;
            eprintln!("seed dropped (no corpus gold): {head}");
            continue;
        }
        st.kept += 1;
        out.push(QueryOut {
            q: s.q.clone(),
            gold,
            answer: Some(s.answer.clone()),
            subset: s.subset.clone(),
        });
    }
    (out, st)
}

// ---- 派生候选选择（确定性：无随机源，可对同库重放） ----

/// 均匀取样 n 项（保序；n ≥ 池长则原样返回）——候选池大于目标时拉开
/// 时间/来源覆盖面。
fn stride_sample<T: Clone>(pool: Vec<T>, n: usize) -> Vec<T> {
    if pool.len() <= n {
        return pool;
    }
    let step = pool.len() as f64 / n as f64;
    (0..n)
        .map(|i| pool[(i as f64 * step) as usize].clone())
        .collect()
}

/// 正文 token 集（cross 配对的主题重叠度分母）。
fn body_token_set(row: &MemRow) -> HashSet<String> {
    let lower = row.text().to_lowercase();
    let tok = q_tokens(&lower, "");
    let mut set: HashSet<String> = tok.ascii.into_iter().collect();
    set.extend(tok.bigrams);
    set
}

/// cross-topic 配对：候选按 id 序，partner 从半个池之外找**不同会话**且
/// 词面 Jaccard < 0.34（主题异源）的第一条；找不到就跳过该候选。
fn cross_pairs(rows: &[MemRow], want: usize) -> Vec<(MemRow, MemRow)> {
    let pool: Vec<&MemRow> = rows
        .iter()
        .filter(|r| r.searchable() && r.body.chars().count() >= MIN_BODY_CHARS)
        .collect();
    let sets: Vec<HashSet<String>> = pool.iter().map(|r| body_token_set(r)).collect();
    let mut pairs = Vec::with_capacity(want);
    for i in 0..pool.len() {
        if pairs.len() >= want {
            break;
        }
        let a = pool[i];
        let sk = a.session_key();
        for j in (i + pool.len() / 2)..pool.len() {
            let b = pool[j];
            if b.session_key() == sk {
                continue;
            }
            let inter = sets[i].intersection(&sets[j]).count();
            let union = sets[i]
                .len()
                .saturating_add(sets[j].len())
                .saturating_sub(inter);
            if union > 0 && (inter as f64 / union as f64) < 0.34 {
                pairs.push((a.clone(), b.clone()));
                break;
            }
        }
    }
    pairs
}

// ---- M36 高层任务面 subset（profile/knowledge） ----

/// 高层 subset 的源 type 集：profile 问用户本人（user+feedback 源），
/// knowledge 问项目知识（semantic 源）；其余 subset 返回 None（不走
/// type 过滤路径——既有三 subset 的候选池零漂移）。
fn subset_source_types(subset: &str) -> Option<&'static [&'static str]> {
    match subset {
        SUBSET_PROFILE => Some(&["user", "feedback"]),
        SUBSET_KNOWLEDGE => Some(&["semantic"]),
        _ => None,
    }
}

/// 高层 subset 的派生候选池：`status='active' AND type IN (...)`（brief
/// 口径——同语句后过滤实现：type 列随镜像 SELECT 一次读入，单快照语义
/// 不变；比既有 searchable() 更严，pending 也不进）+ 正文下限同既有。
/// gold = 源 id——type 过滤天然保证 gold 限高层行（M35 发现 gold 面全
/// episodic，type 路由的正向测试需要 gold 在高层）。
fn typed_pool(rows: &[MemRow], subset: &str) -> Vec<MemRow> {
    let Some(types) = subset_source_types(subset) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|r| {
            r.status == "active"
                && types.contains(&r.mem_type.as_str())
                && r.body.chars().count() >= MIN_BODY_CHARS
        })
        .cloned()
        .collect()
}

// ---- LLM 派生 ----

/// LLM 单批输出的一条 QA（id 为批内编号，映射回源记忆）。
#[derive(Debug, serde::Deserialize, Clone)]
struct LlmQa {
    id: serde_json::Value,
    q: String,
    answer: String,
}

/// LLM 输出里的 id 归一：数字原取；字符串先整串 parse，再退化取串内
/// 首段数字（模型偶发回「第1对」「对 2」等形态——小样本实测 4 例）。
fn llm_id_to_idx(v: &serde_json::Value) -> Option<usize> {
    match v {
        serde_json::Value::Number(n) => n.as_u64().map(|n| n as usize),
        serde_json::Value::String(s) => {
            if let Ok(n) = s.trim().parse::<usize>() {
                return Some(n);
            }
            static D: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
            let d = D.get_or_init(|| Regex::new(r"\d+").unwrap());
            d.find(s).and_then(|m| m.as_str().parse::<usize>().ok())
        }
        _ => None,
    }
}

/// LLM 输出解析：剥 markdown 围栏、截取首个 `[` 到末个 `]` 的 JSON 数组
/// （模型偶发前后缀文本——宽进严出：解析成功后的校验层把关）。
fn parse_llm_qas(raw: &str) -> Result<Vec<LlmQa>> {
    let mut t = raw.trim();
    if let Some(rest) = t.strip_prefix("```") {
        t = rest.trim_start_matches("json").trim();
        if let Some(rest) = t.strip_suffix("```") {
            t = rest.trim();
        }
    }
    let start = t.find('[').context("LLM 输出无 JSON 数组")?;
    let end = t.rfind(']').context("LLM 输出 JSON 数组未闭合")?;
    let arr = serde_json::from_str::<Vec<LlmQa>>(&t[start..=end]).with_context(|| {
        format!(
            "LLM 输出 JSON 解析失败：{}",
            &t[start..end.min(start + 200)]
        )
    })?;
    Ok(arr)
}

/// 派生 QA 的校验失败原因（skip 计数的键）。
#[derive(Debug, PartialEq)]
enum Skip {
    LlmError,
    ParseFail,
    UnknownId,
    Empty,
    Duplicate,
    AnswerLeak,
    SyntaxTrap,
    NotTemporal,
    /// order 模式 answer 的里程碑记号不在源记忆文本在场（T3 评审 M-1：
    /// LLM 编造 M 号——实测「BM25→M1」「精确值断言→M18」均不在 gold
    /// 正文；temporal 是 M35 headline 指标，编造号 3% 噪底不可留）。
    UngroundedMilestone,
    /// 候选源耗尽的缺口（M36 高层 subset：库内 user+feedback+semantic
    /// 共 20 行源，目标 15 常打不满——**源尽即止**，缺口如实计数不注水）。
    SourceExhausted,
    TooLong,
    Redact(&'static str),
}

impl Skip {
    fn key(&self) -> String {
        match self {
            Skip::Redact(name) => format!("redact:{name}"),
            other => format!("{other:?}"),
        }
    }
}

/// 派生 QA 校验（gold 唯一可验证性的生成侧把关）：非空、q 不含 answer、
/// q 无 ASCII 冒号、temporal 类 answer 含时间/顺序表述（order_mode 分径）、
/// answer 长度、去重、脱敏复核。
fn validate_derived(
    subset: &str,
    order_mode: bool,
    q: &str,
    answer: &str,
    source_text: &str,
    seen: &HashSet<String>,
) -> Result<(), Skip> {
    if q.trim().is_empty() || answer.trim().is_empty() {
        return Err(Skip::Empty);
    }
    if q.contains(answer.trim()) {
        return Err(Skip::AnswerLeak);
    }
    if q_syntax_trap(q) {
        return Err(Skip::SyntaxTrap);
    }
    if subset == SUBSET_TEMPORAL {
        if order_mode {
            if !has_order_expr(answer) {
                return Err(Skip::NotTemporal);
            }
            // T3 评审 M-1：里程碑接地校验——answer 的每个 M 记号必须在
            // 源记忆 title+body 在场（两侧都走边界提取：源里「BM25」的
            // M25 不算在场，answer 里编造的 M 号直接拦）
            let source_ms: HashSet<String> = milestone_tokens(source_text).into_iter().collect();
            if milestone_tokens(answer)
                .iter()
                .any(|m| !source_ms.contains(m.as_str()))
            {
                return Err(Skip::UngroundedMilestone);
            }
        } else if !has_time_expr(answer) {
            return Err(Skip::NotTemporal);
        }
    }
    let cap = if subset == SUBSET_CROSS {
        MAX_CROSS_ANSWER_CHARS
    } else {
        MAX_ANSWER_CHARS
    };
    if answer.chars().count() > cap {
        return Err(Skip::TooLong);
    }
    if seen.contains(q.trim()) {
        return Err(Skip::Duplicate);
    }
    if let Some(name) = redact_hit(q).or_else(|| redact_hit(answer)) {
        return Err(Skip::Redact(name));
    }
    Ok(())
}

/// LLM 派生的系统提示（三类共用骨架：只输出 JSON 数组、答案唯一可从源
/// 记忆推出、问题不带答案不带冒号）。
const DERIVE_SYSTEM: &str = "你是记忆检索评测数据集的构造器。根据给定的记忆文本生成中文问答对，严格遵守：\
1. 每个问题的答案必须能且仅能从对应那条记忆中唯一确定，不得需要其它背景；\
2. answer 是简短答案（40 字以内），来自记忆原文或可由原文直接推出，绝不编造；\
3. 问题里不得包含答案本身，不得出现半角冒号「:」、半角括号「()」、引号或时刻串（如 10:30）；\
4. 只输出 JSON 数组（不要 markdown 代码块、不要解释），每项形如 \
{\"id\": <记忆编号>, \"q\": \"问题\", \"answer\": \"答案\"}。";

/// 批内单条记忆的呈现（编号 + title + body 截断——送 LLM 的上下文预算）。
fn memory_brief(idx: usize, row: &MemRow) -> String {
    let body: String = row.body.chars().take(1200).collect();
    match &row.title {
        Some(t) if !t.trim().is_empty() => format!("[{idx}]（{t}）{body}"),
        _ => format!("[{idx}] {body}"),
    }
}

/// cross 配对里单条记忆的呈现（甲/乙标签已承担区分，**不带** `[N]` 编号
/// 前缀——全量实测教训：`[0]` 前缀诱导模型按记忆编号回 id，86 例越界）。
fn plain_brief(row: &MemRow) -> String {
    let body: String = row.body.chars().take(1200).collect();
    match &row.title {
        Some(t) if !t.trim().is_empty() => format!("（{t}）{body}"),
        _ => body,
    }
}

/// 派生任务提示的文案分支（纯函数——单测锁分支文案）：temporal 双模式 /
/// fact 既有三分支零漂移；M36 增 profile（用户偏好/工作方式/反馈结论）与
/// knowledge（项目知识/机制结论）两高层分支。
fn derive_task(subset: &str, order_mode: bool, listing: &str) -> String {
    if subset == SUBSET_TEMPORAL && !order_mode {
        format!(
            "针对下面每条记忆生成一个**时间类**问题：问句必须以「何时/哪一天/哪天/几点/\
             先做了什么再做了什么」为疑问核心，禁止问端点地址、参数取值等非时间事实；\
             answer 必须取该记忆文本中明确出现的时间表述（原样或等价简写）：\n\n{listing}"
        )
    } else if subset == SUBSET_TEMPORAL {
        format!(
            "针对下面每条记忆生成一个**时间/顺序类**问题：问句必须以「发生在哪个里程碑/\
             哪个阶段/先做了什么再做什么/在什么之前还是之后」为疑问核心，禁止问非时间\
             事实；answer 取该记忆文本中明确出现的里程碑号（如 M12）、阶段名或先后\
             表述：\n\n{listing}"
        )
    } else if subset == SUBSET_PROFILE {
        format!(
            "下面每条记忆都是关于用户本人的高层记忆。基于每条记忆生成一个问用户偏好、\
             工作方式或反馈结论的问题（如用户习惯用什么工具、偏好怎样的交流或汇报方式、\
             对某类事项给过什么要求或裁定），answer 为该记忆文本中的简短答案：\n\n{listing}"
        )
    } else if subset == SUBSET_KNOWLEDGE {
        format!(
            "下面每条记忆都是沉淀的项目知识（semantic 高层记忆）。基于每条记忆生成一个\
             问项目知识或机制结论的问题（如某机制如何运作、某原则或结论是什么、为什么\
             这样裁定），answer 为该记忆文本中的简短答案：\n\n{listing}"
        )
    } else {
        format!(
            "针对下面每条记忆生成一个事实类问题（问记忆中的关键事实：做法/结论/机制/\
             数字/关系），answer 为该事实的简短答案：\n\n{listing}"
        )
    }
}

/// 一批派生调用（temporal 双模式 / fact）：送 BATCH_MEMORIES 条候选，收
/// id→QA（附带越界/无法识别编号的条数——计 UnknownId skip，不静默）。
/// temporal 的 `order_mode`：候选是顺序/里程碑语义（问阶段/先后）而非
/// 显式时间表述（问何时/几点）——见 [`has_order_expr`] 的扩池口径。
async fn derive_memory_batch(
    client: &ChatClient,
    subset: &str,
    order_mode: bool,
    batch: &[MemRow],
) -> Result<(Vec<(String, String, String, String)>, usize), Skip> {
    let listing = batch
        .iter()
        .enumerate()
        .map(|(i, r)| memory_brief(i + 1, r))
        .collect::<Vec<_>>()
        .join("\n\n");
    let task = derive_task(subset, order_mode, &listing);
    let raw = call_with_retry(client, &task)
        .await
        .map_err(|_| Skip::LlmError)?;
    let qas = parse_llm_qas(&raw).map_err(|_| Skip::ParseFail)?;
    let mut out = Vec::new();
    let mut unknown = 0usize;
    for qa in qas {
        let Some(i) = llm_id_to_idx(&qa.id) else {
            unknown += 1;
            continue;
        };
        if i == 0 || i > batch.len() {
            unknown += 1;
            continue;
        }
        out.push((
            batch[i - 1].id.clone(),
            qa.q,
            qa.answer,
            batch[i - 1].text(),
        ));
    }
    Ok((out, unknown))
}

/// 一批 cross-topic 派生调用：送 BATCH_PAIRS 对（甲/乙），收 id→QA
///（附带越界/无法识别编号的条数——计 UnknownId skip）。
async fn derive_cross_batch(
    client: &ChatClient,
    batch: &[(MemRow, MemRow)],
) -> Result<(Vec<(Vec<String>, String, String, String)>, usize), Skip> {
    let listing = batch
        .iter()
        .enumerate()
        .map(|(i, (a, b))| {
            format!(
                "第{}对：\n甲：{}\n\n乙：{}",
                i + 1,
                plain_brief(a),
                plain_brief(b)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let task = format!(
        "下面是若干对来自不同工作主题的记忆。针对每对生成一个跨主题关联问题：\
         问题需要同时用到两条记忆的信息才能回答（如两者在同一事项上的异同、\
         关联或互补），answer 简短包含两源要点（50 字以内）。\
         输出的 id 填对序号（第1对填 1，第2对填 2）：\n\n{listing}"
    );
    let raw = call_with_retry(client, &task)
        .await
        .map_err(|_| Skip::LlmError)?;
    let qas = parse_llm_qas(&raw).map_err(|_| Skip::ParseFail)?;
    let mut out = Vec::new();
    let mut unknown = 0usize;
    for qa in qas {
        let Some(i) = llm_id_to_idx(&qa.id) else {
            unknown += 1;
            continue;
        };
        if i == 0 || i > batch.len() {
            unknown += 1;
            continue;
        }
        let (a, b) = &batch[i - 1];
        out.push((
            vec![a.id.clone(), b.id.clone()],
            qa.q,
            qa.answer,
            format!("{}\n{}", a.text(), b.text()),
        ));
    }
    Ok((out, unknown))
}

/// 单次 chat 调用 + 一次重试（瞬时网络/限流；再失败由调用方计 skip）。
async fn call_with_retry(client: &ChatClient, task: &str) -> Result<String> {
    let mut last = None;
    for _ in 0..=LLM_RETRIES {
        match client.complete(DERIVE_SYSTEM, task, GEN_MAX_TOKENS).await {
            Ok(s) => return Ok(s),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap())
}

/// 派生统计（skip 按原因计数，stderr 汇总）。
#[derive(Default)]
struct DeriveStats {
    kept: usize,
    skips: BTreeMap<String, usize>,
    calls: usize,
}

impl DeriveStats {
    fn skip(&mut self, reason: Skip) {
        *self.skips.entry(reason.key()).or_insert(0) += 1;
    }

    /// 源尽即止的缺口记账（M36 高层 subset 专用：kept < target 的差额
    /// 记 [`Skip::SourceExhausted`]，达标不记——不与逐条 skip 混淆，
    /// 差额是「源没了」不是「生成坏了」）。
    fn record_source_exhaustion(&mut self, kept: usize, target: usize) {
        if kept < target {
            *self.skips.entry(Skip::SourceExhausted.key()).or_insert(0) += target - kept;
        }
    }
}

/// 密钥占位符（M35 终审 F-4）：真实端点密钥不再内置缺省——env 缺席时
/// 走占位符，派生前置检查报错指路。
const DEVQA_KEY_PLACEHOLDER: &str = "REQUIRED-set-LINGTAI_DEVQA_CHAT_KEY";

/// 占位密钥即报错（派生路径前置检查；None = 无鉴权端点，放行）。
fn ensure_real_key(key: Option<&str>) -> Result<()> {
    if key == Some(DEVQA_KEY_PLACEHOLDER) {
        bail!(
            "LINGTAI_DEVQA_CHAT_KEY 未设置（真实端点密钥不再内置缺省，M35 终审 F4）：\
             export LINGTAI_DEVQA_CHAT_KEY=<omlx 端点密钥> 后重跑；\
             或 LINGTAI_DEVQA_OFFLINE=1 只跑 seed 透传"
        );
    }
    Ok(())
}

/// chat 配置（env 覆盖；密钥无内置缺省——占位符由 [`ensure_real_key`]
/// 在派生前拦截，同 devlog-bootstrap 的 DEVLOG_LLM_KEY 口径）。
fn chat_cfg_from_env() -> ChatCfg {
    let env_or = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    ChatCfg {
        base_url: env_or("LINGTAI_DEVQA_CHAT_URL", "http://127.0.0.1:8002/v1"),
        model: env_or("LINGTAI_DEVQA_CHAT_MODEL", "Qwen3.6-35B-A3B-4bit"),
        api_key: Some(env_or("LINGTAI_DEVQA_CHAT_KEY", DEVQA_KEY_PLACEHOLDER)),
        enable_thinking: Some(false),
        timeout_secs: None,
    }
}

// ---- main ----

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 || args.len() > 5 {
        bail!(
            "用法：cargo run -p lingtai-cli --example generate_devqa -- \
             <lingtai.db> <seed.json> <out.json> [seed-map.json]（口径见文件头注释）"
        );
    }
    let offline = std::env::var("LINGTAI_DEVQA_OFFLINE").ok().as_deref() == Some("1");
    let limit = std::env::var("LINGTAI_DEVQA_LIMIT")
        .ok()
        .and_then(|s| s.parse::<usize>().ok());
    let (t_temporal, t_fact, t_cross, t_profile, t_knowledge) = match limit {
        Some(n) => (
            n.min(TARGET_TEMPORAL),
            n.min(TARGET_FACT),
            n.min(TARGET_CROSS),
            n.min(TARGET_PROFILE),
            n.min(TARGET_KNOWLEDGE),
        ),
        None => (
            TARGET_TEMPORAL,
            TARGET_FACT,
            TARGET_CROSS,
            TARGET_PROFILE,
            TARGET_KNOWLEDGE,
        ),
    };

    let rows = load_memories(Path::new(&args[1]))?;
    eprintln!(
        "loaded {} memories (active {} / archived-or-conflict {}) from {}",
        rows.len(),
        rows.iter().filter(|r| r.status == "active").count(),
        rows.iter().filter(|r| !r.searchable()).count(),
        args[1]
    );

    // queries 顺序：seed 透传在前（可溯），派生按 temporal/fact/cross 追加
    let mut queries: Vec<QueryOut> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // ---- seed 透传（M42 Task 4 起：语法/脱敏门 + 词面 gold 两道）----
    let seed_raw = std::fs::read_to_string(&args[2])
        .with_context(|| format!("读取 seed 文件失败：{}", args[2]))?;
    let seeds: Vec<SeedQ> = serde_json::from_str(&seed_raw)
        .with_context(|| format!("解析 seed 文件失败（{}）", args[2]))?;
    let (seed_qs, seed_stats) = seed_queries(&seeds, &rows);
    for q in &seed_qs {
        seen.insert(q.q.trim().to_string());
    }
    queries.extend(seed_qs);

    // ---- LLM 派生 ----
    let mut temporal_stats = DeriveStats::default();
    let mut fact_stats = DeriveStats::default();
    let mut cross_stats = DeriveStats::default();
    let mut profile_stats = DeriveStats::default();
    let mut knowledge_stats = DeriveStats::default();
    if !offline && (t_temporal > 0 || t_fact > 0 || t_cross > 0 || t_profile > 0 || t_knowledge > 0)
    {
        let cfg = chat_cfg_from_env();
        ensure_real_key(cfg.api_key.as_deref())?;
        let client = ChatClient::new(&cfg).context("构造派生 chat 客户端失败")?;
        let rt = tokio::runtime::Runtime::new()?;
        rt.block_on(async {
            // temporal 候选双池：严格时间表述（问何时/几点）优先，缺口由
            // 顺序/里程碑语义池补（问哪个阶段/先后——蒸馏正文几乎不带显式
            // 日期，见 has_order_expr 口径注记）。各自 2× 目标余量 stride。
            let candidates: Vec<MemRow> = rows
                .iter()
                .filter(|r| r.searchable() && r.body.chars().count() >= MIN_BODY_CHARS)
                .cloned()
                .collect();
            let strict_pool: Vec<MemRow> = candidates
                .iter()
                .filter(|r| has_time_expr(&r.text()))
                .cloned()
                .collect();
            let order_pool: Vec<MemRow> = candidates
                .iter()
                .filter(|r| !has_time_expr(&r.text()) && has_order_expr(&r.text()))
                .cloned()
                .collect();
            eprintln!(
                "temporal pools: strict {} / order-semantic {}",
                strict_pool.len(),
                order_pool.len()
            );
            let kept_strict = derive_memory_kind(
                &client,
                SUBSET_TEMPORAL,
                false,
                stride_sample(strict_pool, t_temporal * 2),
                t_temporal,
                &mut queries,
                &mut seen,
                &mut temporal_stats,
            )
            .await;
            if kept_strict < t_temporal {
                derive_memory_kind(
                    &client,
                    SUBSET_TEMPORAL,
                    true,
                    stride_sample(order_pool, (t_temporal - kept_strict) * 2),
                    t_temporal - kept_strict,
                    &mut queries,
                    &mut seen,
                    &mut temporal_stats,
                )
                .await;
            }

            let fact_pool: Vec<MemRow> = rows
                .iter()
                .filter(|r| r.searchable() && r.body.chars().count() >= MIN_BODY_CHARS)
                .cloned()
                .collect();
            derive_memory_kind(
                &client,
                SUBSET_FACT,
                false,
                stride_sample(fact_pool, t_fact * 2),
                t_fact,
                &mut queries,
                &mut seen,
                &mut fact_stats,
            )
            .await;

            let pairs = cross_pairs(&rows, t_cross * 2);
            derive_cross_kind(
                &client,
                pairs,
                t_cross,
                &mut queries,
                &mut seen,
                &mut cross_stats,
            )
            .await;

            // M36 高层任务面：profile（user+feedback 源）/ knowledge
            //（semantic 源）——type 过滤池天然保证 gold 限高层（M35 发现
            // gold 面全 episodic，type 路由的正向测试需要 gold 在高层）。
            // 源量少（池 < 2× 目标）不 stride 采样——源尽即止，每个源都
            // 进批；缺口记 SourceExhausted 如实计数不注水。
            let profile_pool = typed_pool(&rows, SUBSET_PROFILE);
            let knowledge_pool = typed_pool(&rows, SUBSET_KNOWLEDGE);
            eprintln!(
                "high-tier pools: profile {} (user+feedback active) / knowledge {} (semantic active)",
                profile_pool.len(),
                knowledge_pool.len()
            );
            let kept_profile = derive_memory_kind(
                &client,
                SUBSET_PROFILE,
                false,
                profile_pool,
                t_profile,
                &mut queries,
                &mut seen,
                &mut profile_stats,
            )
            .await;
            profile_stats.record_source_exhaustion(kept_profile, t_profile);
            let kept_knowledge = derive_memory_kind(
                &client,
                SUBSET_KNOWLEDGE,
                false,
                knowledge_pool,
                t_knowledge,
                &mut queries,
                &mut seen,
                &mut knowledge_stats,
            )
            .await;
            knowledge_stats.record_source_exhaustion(kept_knowledge, t_knowledge);
        });
    }

    // ---- 输出 ----
    let dataset = DatasetOut {
        memories: rows
            .iter()
            .map(|r| MemoryOut {
                id: r.id.clone(),
                title: r.title.clone(),
                body: r.body.clone(),
                tags: r.tags.clone(),
            })
            .collect(),
        queries: queries.clone(),
    };
    let out = serde_json::to_string_pretty(&dataset)? + "\n";
    std::fs::write(&args[3], out).with_context(|| format!("写入 {}", args[3]))?;
    if args.len() == 5 {
        let map = SeedMapOut {
            memories: rows.len(),
            ids: rows.iter().map(|r| r.id.clone()).collect(),
        };
        let m = serde_json::to_string_pretty(&map)? + "\n";
        std::fs::write(&args[4], m).with_context(|| format!("写入 {}", args[4]))?;
        eprintln!(
            "seed-map: {} memories — 拷进评测 --data-dir 改名 eval-seed-map.json",
            rows.len()
        );
    }

    // ---- stderr 汇总（stdout 不占——数据通道纪律） ----
    eprintln!(
        "seed: {}/{} kept (dropped: no-gold {}, syntax {}, redact {})",
        seed_stats.kept,
        seeds.len(),
        seed_stats.no_gold,
        seed_stats.syntax,
        seed_stats.redact
    );
    for (name, st) in [
        (SUBSET_TEMPORAL, &temporal_stats),
        (SUBSET_FACT, &fact_stats),
        (SUBSET_CROSS, &cross_stats),
        (SUBSET_PROFILE, &profile_stats),
        (SUBSET_KNOWLEDGE, &knowledge_stats),
    ] {
        let skips = st
            .skips
            .iter()
            .map(|(k, n)| format!("{k}={n}"))
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!(
            "derive {name}: kept {} calls {} {}",
            st.kept, st.calls, skips
        );
    }
    eprintln!("subsets: {:?}", subset_counts(&queries));
    eprintln!(
        "written {} ({} memories / {} queries)",
        args[3],
        rows.len(),
        queries.len()
    );
    Ok(())
}

/// temporal/fact 派生主循环：按批请求直到达标或候选耗尽（返回 kept——
/// temporal 双池接力时缺口交给顺序语义池补）。
#[allow(clippy::too_many_arguments)]
async fn derive_memory_kind(
    client: &ChatClient,
    subset: &str,
    order_mode: bool,
    pool: Vec<MemRow>,
    target: usize,
    queries: &mut Vec<QueryOut>,
    seen: &mut HashSet<String>,
    stats: &mut DeriveStats,
) -> usize {
    let mut kept = 0usize;
    for batch in pool.chunks(BATCH_MEMORIES) {
        if kept >= target {
            break;
        }
        stats.calls += 1;
        let (qas, unknown) = match derive_memory_batch(client, subset, order_mode, batch).await {
            Ok(q) => q,
            Err(skip) => {
                stats.skip(skip);
                continue;
            }
        };
        for _ in 0..unknown {
            stats.skip(Skip::UnknownId);
        }
        for (gold_id, q, answer, source_text) in qas {
            match validate_derived(subset, order_mode, &q, &answer, &source_text, seen) {
                Ok(()) => {
                    seen.insert(q.trim().to_string());
                    queries.push(QueryOut {
                        q,
                        gold: vec![gold_id],
                        answer: Some(answer),
                        subset: subset.to_string(),
                    });
                    kept += 1;
                    if kept >= target {
                        break;
                    }
                }
                Err(reason) => stats.skip(reason),
            }
        }
        let mode = if subset == SUBSET_TEMPORAL && order_mode {
            "（order）"
        } else {
            ""
        };
        eprintln!(
            "derive {subset}{mode}: {kept}/{target} (call {})",
            stats.calls
        );
    }
    stats.kept += kept;
    kept
}

/// cross-topic 派生主循环。
async fn derive_cross_kind(
    client: &ChatClient,
    pairs: Vec<(MemRow, MemRow)>,
    target: usize,
    queries: &mut Vec<QueryOut>,
    seen: &mut HashSet<String>,
    stats: &mut DeriveStats,
) {
    let mut kept = 0usize;
    for batch in pairs.chunks(BATCH_PAIRS) {
        if kept >= target {
            break;
        }
        stats.calls += 1;
        let (qas, unknown) = match derive_cross_batch(client, batch).await {
            Ok(q) => q,
            Err(skip) => {
                stats.skip(skip);
                continue;
            }
        };
        for _ in 0..unknown {
            stats.skip(Skip::UnknownId);
        }
        for (gold, q, answer, source_text) in qas {
            match validate_derived(SUBSET_CROSS, false, &q, &answer, &source_text, seen) {
                Ok(()) => {
                    seen.insert(q.trim().to_string());
                    queries.push(QueryOut {
                        q,
                        gold,
                        answer: Some(answer),
                        subset: SUBSET_CROSS.to_string(),
                    });
                    kept += 1;
                    if kept >= target {
                        break;
                    }
                }
                Err(reason) => stats.skip(reason),
            }
        }
        eprintln!("derive cross-topic: {kept}/{target} (call {})", stats.calls);
    }
    stats.kept = kept;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, status: &str, title: Option<&str>, body: &str) -> MemRow {
        MemRow {
            id: id.to_string(),
            status: status.to_string(),
            // 语料现实缺省（1342 行里 1322 行 episodic）；type 相关测试用
            // trow 显式给值
            mem_type: "episodic".to_string(),
            title: title.map(str::to_string),
            body: body.to_string(),
            tags: vec![],
            sources: vec![],
        }
    }

    // ---- 脱敏复核 ----

    #[test]
    fn redact_detects_credential_shapes() {
        assert_eq!(redact_hit("端点密钥 hd123*pos 泄漏"), Some("omlx-key"));
        assert_eq!(redact_hit("key sk-abc123def456ghi"), Some("api-key"));
        assert_eq!(redact_hit("Bearer AbCdEfGh12345678"), Some("bearer"));
        assert_eq!(
            redact_hit("postgresql://lingtai:secretpw@127.0.0.1:15436/db"),
            Some("dsn-password")
        );
        assert_eq!(redact_hit("AKIAIOSFODNN7EXAMPLE"), Some("aws-akid"));
        assert_eq!(redact_hit("eyJhbGciOi.eyJzdWIi.SflKxwRJ"), Some("jwt"));
        assert_eq!(redact_hit("普通工程文本，无凭据 2026-11-22"), None);
    }

    // ---- 密钥占位符（M35 终审 F-4：真实端点密钥不再内置缺省） ----

    #[test]
    fn placeholder_key_rejected_with_env_guidance() {
        let err = ensure_real_key(Some(DEVQA_KEY_PLACEHOLDER))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("LINGTAI_DEVQA_CHAT_KEY"),
            "报错须指路设置 env：{err}"
        );
        assert!(ensure_real_key(Some("real-key")).is_ok(), "真实密钥放行");
        assert!(
            ensure_real_key(None).is_ok(),
            "无鉴权端点（api_key 缺席）放行"
        );
    }

    // ---- 时间语义 ----

    #[test]
    fn time_expr_detection() {
        assert!(has_time_expr("2026-11-21 批准了四层 spec"));
        assert!(has_time_expr("11月15日上线"));
        assert!(has_time_expr("凌晨两点部署"));
        assert!(has_time_expr("上周完成 M30 评审"));
        assert!(has_time_expr("周三例会同步"));
        assert!(has_time_expr("18:30 收敛"));
        assert!(has_time_expr("18：30 收敛（全角冒号也是时间）"));
        assert!(!has_time_expr("普通的架构事实，没有时间"));
        // 地址:端口 / URL 不是时间（小样本实测教训：端点形态误判 temporal）
        assert!(!has_time_expr(
            "OpenAI 兼容端点（http://127.0.0.1:8002/v1）"
        ));
        assert!(!has_time_expr("监听 127.0.0.1:8421/mcp 的双传输网关"));
        assert!(!has_time_expr("连 postgres@localhost:15436 建库"));
    }

    #[test]
    fn q_syntax_trap_only_ascii_forms() {
        assert!(q_syntax_trap("lt:t: 指针怎么解析"));
        assert!(q_syntax_trap("10:30 发生了什么"));
        assert!(q_syntax_trap("W6 (meta) 臂不进缺省的决定"));
        assert!(q_syntax_trap("Known issues (M2) 唯一条目"));
        assert!(!q_syntax_trap("何时完成的？全角「：（）」不算"));
    }

    #[test]
    fn order_expr_detection_for_temporal_widening() {
        // 蒸馏正文的时间轴事实主要形态（扩池口径，见 has_order_expr 注记）
        assert!(has_order_expr("M30 推翻了升级永不自动生效的裁定"));
        assert!(has_order_expr("自 M12 起改为双写落账"));
        assert!(has_order_expr("先做基线再上 rerank，最终两者合臂"));
        assert!(has_order_expr("这是该项目最重要的里程碑之一"));
        // 普通事实文本不含时间语义
        assert!(!has_order_expr("hybrid_recall 缺省值为 30，上限钳制 200"));
        // temporal order 模式的 answer 校验形态
        assert!(has_order_expr("M12"));
        assert!(has_order_expr("在 M30 之后"));
        assert!(!has_order_expr("三十条记忆"));
    }

    /// T3 评审 L-1：M 记号双侧边界——「BM25」不命中 M25（无左边界时是
    /// 顺序池混入路径：BM25 基线类记忆被误判 temporal 候选）。
    #[test]
    fn milestone_tokens_left_right_boundaries() {
        assert!(!has_order_expr("BM25 召回基线为 0.4274"), "BM25 不含 M25");
        assert!(!has_order_expr("M356 之类的长号不截断成短号"), "右边界");
        assert_eq!(milestone_tokens("BM25→M1 混合检索"), vec!["M1".to_string()]);
        assert_eq!(
            milestone_tokens("M30 推翻，M11 起生效"),
            vec!["M30".to_string(), "M11".to_string()]
        );
        assert_eq!(
            milestone_tokens("BM25 与 M356 都不算"),
            Vec::<String>::new()
        );
        assert_eq!(milestone_tokens("无记号文本"), Vec::<String>::new());
    }

    /// T3 评审 M-1：order 模式 answer 的里程碑记号必须在源记忆文本在场
    ///（实测 2 条编造：「BM25→M1」「精确值断言→M18」均不在 gold 正文）。
    #[test]
    fn validate_derived_rejects_ungrounded_milestone() {
        let seen = HashSet::new();
        // 在场：通过
        assert!(
            validate_derived(
                SUBSET_TEMPORAL,
                true,
                "双写落账从哪个里程碑开始？",
                "M12",
                "标题：双写演进\n自 M12 起改为双写落账",
                &seen
            )
            .is_ok()
        );
        // 编造：源里只有 M30，answer 说 M18
        assert_eq!(
            validate_derived(
                SUBSET_TEMPORAL,
                true,
                "精确值断言始于哪个里程碑？",
                "M18",
                "M30 推翻了升级永不自动生效的裁定",
                &seen
            ),
            Err(Skip::UngroundedMilestone)
        );
        // 源里的 BM25 不构成 M25 在场（边界提取双侧一致）
        assert_eq!(
            validate_derived(
                SUBSET_TEMPORAL,
                true,
                "哪个里程碑引入了混合检索？",
                "M25",
                "BM25 召回基线为 0.4274，混合检索后提升",
                &seen
            ),
            Err(Skip::UngroundedMilestone)
        );
    }

    // ---- seed 透传 + gold 匹配 ----

    #[test]
    fn seed_gold_scores_and_thresholds() {
        let rows = vec![
            row(
                "m1",
                "active",
                Some("Hybrid Recall 缺省"),
                "hybrid_recall 缺省值为 30，经 A 组实证背书，上限钳制 200。",
            ),
            row(
                "m2",
                "active",
                Some("又一处缺省值记载"),
                "hybrid_recall 缺省 30，有过滤分支时 CAP 200。",
            ),
            row("m3", "active", None, "完全无关的正文：备份策略快照。"),
            row(
                "m4",
                "archived",
                Some("archived 的同事实行"),
                "hybrid_recall 缺省值为 30（已归档，检索不可见）。",
            ),
        ];
        let seed = SeedQ {
            q: "LingTai 检索的 HYBRID_RECALL 缺省值是多少？".to_string(),
            answer: "30".to_string(),
            subset: "fact".to_string(),
        };
        let gold = seed_gold(&seed, &rows);
        // 命中 m1/m2、不含 archived m4、不含无关 m3
        assert!(gold.contains(&"m1".to_string()));
        assert!(gold.contains(&"m2".to_string()));
        assert!(!gold.contains(&"m3".to_string()));
        assert!(!gold.contains(&"m4".to_string()), "archived 不进 gold");
    }

    #[test]
    fn seed_gold_empty_when_no_match() {
        let rows = vec![row("m1", "active", None, "无关正文")];
        let seed = SeedQ {
            q: "完全无关的问题？".to_string(),
            answer: "某答案".to_string(),
            subset: "fact".to_string(),
        };
        assert!(seed_gold(&seed, &rows).is_empty());
    }

    // ---- M42 Task 4：seed 透传校验（R-M42-2 收紧面）----

    /// 语法门：q 含 ASCII 冒号的 seed 拦 + 计数（tantivy `字段:值` 解析
    /// 陷阱——收紧前透传会在 eval 撞 HTTP 400，收紧后生成期即拦）；好
    /// seed 照常透传（q/answer/subset 原样 + gold 词面定位照常）。
    #[test]
    fn seed_queries_rejects_colon_seed_and_passes_good() {
        let rows = vec![row(
            "m1",
            "active",
            Some("Hybrid Recall 缺省"),
            "hybrid_recall 缺省值为 30，经 A 组实证背书，上限钳制 200。",
        )];
        let seeds = vec![
            SeedQ {
                q: "lt:t: 指针由哪几段构成？".to_string(),
                answer: "机器与日期与会话".to_string(),
                subset: "fact".to_string(),
            },
            SeedQ {
                q: "hybrid_recall 的缺省值是多少？".to_string(),
                answer: "30".to_string(),
                subset: "fact".to_string(),
            },
        ];
        let (qs, st) = seed_queries(&seeds, &rows);
        assert_eq!(
            st,
            SeedStats {
                kept: 1,
                no_gold: 0,
                syntax: 1,
                redact: 0
            }
        );
        assert_eq!(qs.len(), 1, "坏 seed 拦下、好 seed 照常透传");
        assert_eq!(qs[0].q, "hybrid_recall 的缺省值是多少？");
        assert_eq!(qs[0].answer.as_deref(), Some("30"));
        assert_eq!(qs[0].subset, "fact");
        assert!(!qs[0].gold.is_empty(), "gold 词面定位照常（非空）");
    }

    /// 脱敏门：凭据进 answer（omlx key）或 q（sk- 形态 API key——不带
    /// 冒号，隔离语法门单测 redact 面）的 seed 都拦 + 计数——派生输出
    /// 同款复扫面，seed 手工台账的复核道。（q 含 DSN 密码的形态必含
    /// 冒号，先撞语法门——同样被拦，计数归 syntax。）
    #[test]
    fn seed_queries_rejects_credential_seed_in_answer_or_q() {
        let rows = vec![row(
            "m1",
            "active",
            None,
            "推理端点与鉴权管理的事实记载：密钥轮换、配置与告警渠道。",
        )];
        let seeds = vec![
            SeedQ {
                q: "omlx 端点的密钥是什么？".to_string(),
                answer: "hd123*pos".to_string(),
                subset: "fact".to_string(),
            },
            SeedQ {
                q: "密钥 sk-abc123def456ghi 是哪个服务的？".to_string(),
                answer: "某推理服务".to_string(),
                subset: "fact".to_string(),
            },
        ];
        let (qs, st) = seed_queries(&seeds, &rows);
        assert_eq!(st.redact, 2, "answer 与 q 两侧的凭据都拦");
        assert_eq!(st.kept, 0);
        assert!(qs.is_empty());
    }

    /// 门序与既有语义：syntax 门在 gold 定位之前（坏形态 seed 计入拦截
    /// 面，不误记 no-gold）；过门的好形态 seed 零命中仍走既有丢弃语义
    ///（M35 的 39/40 kept 口径不变——新校验是**额外**拦截面）。
    #[test]
    fn seed_queries_gate_precedes_gold_and_no_gold_semantics_kept() {
        let rows = vec![row(
            "m1",
            "active",
            None,
            "另一码事的备份归档素材，与提问毫无交集。",
        )];
        let seeds = vec![
            SeedQ {
                q: "含冒号但库内零命中: 的问题？".to_string(),
                answer: "某答案".to_string(),
                subset: "fact".to_string(),
            },
            SeedQ {
                q: "完全无关的好问题？".to_string(),
                answer: "某答案".to_string(),
                subset: "fact".to_string(),
            },
        ];
        let (qs, st) = seed_queries(&seeds, &rows);
        assert_eq!(st.syntax, 1, "冒号门先行——零命中不稀释拦截面计数");
        assert_eq!(st.no_gold, 1, "好形态零命中仍走既有丢弃语义");
        assert!(qs.is_empty());
    }

    // ---- 输出格式 ----

    #[test]
    fn dataset_wire_shape() {
        let rows = vec![
            row(
                "m1",
                "active",
                Some("标题甲"),
                "正文甲足够长用来问事实问题。",
            ),
            row("m2", "archived", None, "正文乙：归档行也在镜像里。"),
        ];
        let dataset = DatasetOut {
            memories: rows
                .iter()
                .map(|r| MemoryOut {
                    id: r.id.clone(),
                    title: r.title.clone(),
                    body: r.body.clone(),
                    tags: r.tags.clone(),
                })
                .collect(),
            queries: vec![QueryOut {
                q: "问句？".to_string(),
                gold: vec!["m1".to_string()],
                answer: Some("答案".to_string()),
                subset: "fact".to_string(),
            }],
        };
        let v: serde_json::Value = serde_json::to_value(&dataset).unwrap();
        let mems = v["memories"].as_array().unwrap();
        assert_eq!(mems.len(), 2, "镜像含 archived 行（COUNT(*) 口径）");
        assert_eq!(mems[0]["id"], "m1");
        assert_eq!(mems[0]["title"], "标题甲");
        assert_eq!(mems[1]["title"], serde_json::Value::Null, "无 title 键");
        let q = &v["queries"][0];
        for key in ["q", "gold", "answer", "subset"] {
            assert!(q.get(key).is_some(), "queries 键 {key} 在场");
        }
        assert_eq!(q["gold"].as_array().unwrap().len(), 1);
        // gold 引用可解析（loader 的悬空 gold 拒绝面对齐）
        let ids: HashSet<&str> = mems.iter().map(|m| m["id"].as_str().unwrap()).collect();
        for g in q["gold"].as_array().unwrap() {
            assert!(ids.contains(g.as_str().unwrap()), "gold 悬空：{g}");
        }
    }

    #[test]
    fn seed_map_wire_matches_mirror_order() {
        let rows = vec![row("b", "active", None, "x"), row("a", "active", None, "y")];
        let map = SeedMapOut {
            memories: rows.len(),
            ids: rows.iter().map(|r| r.id.clone()).collect(),
        };
        let v: serde_json::Value = serde_json::to_value(&map).unwrap();
        assert_eq!(v["memories"], 2);
        assert_eq!(v["ids"].as_array().unwrap().len(), 2);
        assert_eq!(
            v["ids"][0], "b",
            "与镜像同序（load_memories 的 ORDER BY id 由调用方保证）"
        );
    }

    // ---- subset 配比计数 ----

    #[test]
    fn subset_counts_first_seen_order() {
        let qs: Vec<QueryOut> = ["fact", "temporal", "fact", "cross-topic", "fact"]
            .iter()
            .map(|s| QueryOut {
                q: format!("q{s}"),
                gold: vec!["m".to_string()],
                answer: Some("a".to_string()),
                subset: s.to_string(),
            })
            .collect();
        assert_eq!(
            subset_counts(&qs),
            vec![
                ("fact".to_string(), 3),
                ("temporal".to_string(), 1),
                ("cross-topic".to_string(), 1),
            ]
        );
    }

    // ---- LLM 输出解析 ----

    #[test]
    fn llm_id_flexible_forms() {
        assert_eq!(llm_id_to_idx(&serde_json::json!(2)), Some(2));
        assert_eq!(llm_id_to_idx(&serde_json::json!("3")), Some(3));
        assert_eq!(llm_id_to_idx(&serde_json::json!("第1对")), Some(1));
        assert_eq!(llm_id_to_idx(&serde_json::json!("对 2")), Some(2));
        assert_eq!(llm_id_to_idx(&serde_json::json!("甲")), None);
        assert_eq!(llm_id_to_idx(&serde_json::json!(null)), None);
    }

    #[test]
    fn parse_llm_qas_tolerates_fences_and_prose() {
        let plain = r#"[{"id":1,"q":"何时批准？","answer":"2026-11-21"}]"#;
        assert_eq!(parse_llm_qas(plain).unwrap().len(), 1);
        let fenced = "```json\n[{\"id\":\"2\",\"q\":\"几件工具？\",\"answer\":\"五件\"}]\n```";
        let got = parse_llm_qas(fenced).unwrap();
        assert_eq!(got[0].q, "几件工具？");
        let prose = r#"好的，以下是生成的问答对：
[{"id":1,"q":"Q1","answer":"A1"},{"id":2,"q":"Q2","answer":"A2"}]
希望符合要求。"#;
        assert_eq!(parse_llm_qas(prose).unwrap().len(), 2);
        assert!(parse_llm_qas("完全不是 JSON").is_err());
        assert!(
            parse_llm_qas(r#"好了 [{\"id\":1,\"q\":\"Q\""#).is_err(),
            "数组未闭合"
        );
    }

    // ---- 派生校验 ----

    #[test]
    fn validate_derived_rejects_each_skip_class() {
        let mut seen = HashSet::new();
        seen.insert("已存在的问题？".to_string());
        // 正常通过
        assert!(
            validate_derived(SUBSET_FACT, false, "缺省值是多少？", "30", "源文", &seen).is_ok()
        );
        // 空
        assert_eq!(
            validate_derived(SUBSET_FACT, false, "  ", "30", "源文", &seen),
            Err(Skip::Empty)
        );
        // 答案泄露进问题
        assert_eq!(
            validate_derived(SUBSET_FACT, false, "缺省值是 30 吗？", "30", "源文", &seen),
            Err(Skip::AnswerLeak)
        );
        // tantivy 语法陷阱（ASCII 冒号）
        assert_eq!(
            validate_derived(
                SUBSET_FACT,
                false,
                "lt:t: 指针什么含义？",
                "transcript 指针",
                "源文",
                &seen
            ),
            Err(Skip::SyntaxTrap)
        );
        // temporal 类 answer 无时间表述
        assert_eq!(
            validate_derived(
                SUBSET_TEMPORAL,
                false,
                "何时批准的？",
                "上个迭代",
                "源文",
                &seen
            ),
            Err(Skip::NotTemporal)
        );
        assert!(
            validate_derived(
                SUBSET_TEMPORAL,
                false,
                "何时批准的？",
                "2026-11-21",
                "源文",
                &seen
            )
            .is_ok()
        );
        // 过长
        assert_eq!(
            validate_derived(
                SUBSET_FACT,
                false,
                "问？",
                &"长".repeat(MAX_ANSWER_CHARS + 1),
                "源文",
                &seen
            ),
            Err(Skip::TooLong)
        );
        // 重复
        assert_eq!(
            validate_derived(SUBSET_FACT, false, "已存在的问题？", "x", "源文", &seen),
            Err(Skip::Duplicate)
        );
        // 脱敏
        assert_eq!(
            validate_derived(
                SUBSET_FACT,
                false,
                "密钥是什么？",
                "hd123*pos",
                "源文",
                &seen
            ),
            Err(Skip::Redact("omlx-key"))
        );
    }

    // ---- 候选选择 ----

    #[test]
    fn stride_sample_spreads_and_passthrough() {
        let pool: Vec<usize> = (0..100).collect();
        let got = stride_sample(pool.clone(), 10);
        assert_eq!(got.len(), 10);
        assert_eq!(got[0], 0, "保序且从头覆盖");
        assert!(got.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(stride_sample(pool.clone(), 200), pool, "池小原样返回");
    }

    #[test]
    fn cross_pairs_require_distinct_sessions() {
        // 正文 ≥ MIN_BODY_CHARS（候选池过滤面），否则池空配不出对
        let mk = |id: &str, sess: &str, body: &str| MemRow {
            sources: vec![format!("lt:t:claude-code:{sess}-w001:ab12")],
            ..row(id, "active", None, body)
        };
        let rows = vec![
            mk(
                "a",
                "sess-1",
                "数据库连接池治理的实践记录：压测显示并发余量不足，扩容并调大池上限。",
            ),
            mk(
                "b",
                "sess-1",
                "同会话另一条：连接池参数调优后，排队时长显著下降，压测结论归档。",
            ),
            mk(
                "c",
                "sess-2",
                "前端组件库的图标规范与命名约定：统一尺寸栅格与导出流程，减少视觉漂移。",
            ),
            mk(
                "d",
                "sess-2",
                "图标库版本升级注意事项：废弃图标清单先行公告，迁移脚本配套发布。",
            ),
        ];
        let pairs = cross_pairs(&rows, 4);
        assert!(!pairs.is_empty());
        for (a, b) in &pairs {
            assert_ne!(a.session_key(), b.session_key(), "跨会话才配对");
        }
    }

    #[test]
    fn session_key_strips_window_and_hash() {
        let r = row("m", "active", None, "x");
        let r = MemRow {
            sources: vec![
                "lt:t:claude-code:015b050c-0480-41f6-9a8e-ff4cd8da57c2-w007:310107b7".to_string(),
            ],
            ..r
        };
        assert_eq!(
            r.session_key(),
            "claude-code:015b050c-0480-41f6-9a8e-ff4cd8da57c2"
        );
    }

    // ---- M36：高层任务面 subset（profile/knowledge） ----

    /// 带 type 的行构造（M36：MemRow 增 mem_type 列）。
    fn trow(id: &str, status: &str, mtype: &str, body: &str) -> MemRow {
        MemRow {
            mem_type: mtype.to_string(),
            ..row(id, status, None, body)
        }
    }

    /// 源 type 过滤：user/feedback → profile；semantic → knowledge；
    /// episodic/procedural 不进两 subset；非 active 不进（brief 口径
    /// `status='active' AND type IN (...)`——比既有 searchable() 严）；
    /// 正文下限同既有候选池。
    #[test]
    fn typed_pool_filters_by_source_type_and_status() {
        let long = "用户在长任务中要求频繁的进度汇报，偏好短而具体的回复带关键数字。";
        let rows = vec![
            trow("u1", "active", "user", long),
            trow("f1", "active", "feedback", long),
            trow("s1", "active", "semantic", long),
            trow("e1", "active", "episodic", long),
            trow("p1", "active", "procedural", long),
            trow("u2", "pending", "user", long),
            trow("f2", "archived", "feedback", long),
            trow("u3", "active", "user", "太短"),
        ];
        let profile = typed_pool(&rows, SUBSET_PROFILE);
        assert_eq!(
            profile.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
            vec!["u1", "f1"],
            "profile 池 = user+feedback 且仅 active"
        );
        let knowledge = typed_pool(&rows, SUBSET_KNOWLEDGE);
        assert_eq!(
            knowledge.iter().map(|r| r.id.clone()).collect::<Vec<_>>(),
            vec!["s1"],
            "knowledge 池 = semantic 且仅 active"
        );
        // 既有 subset 不走 type 过滤路径（候选池另有 searchable() 路径）
        assert!(typed_pool(&rows, SUBSET_FACT).is_empty());
    }

    /// 派生模板文案分支：profile 问用户偏好/工作方式/反馈结论，knowledge
    /// 问项目知识/机制结论；既有三分支文案零漂移（回归锚）。
    #[test]
    fn derive_task_prompt_branches_for_high_tier() {
        let listing = "[1]（标题）记忆正文";
        let p = derive_task(SUBSET_PROFILE, false, listing);
        assert!(
            p.contains("用户偏好") && p.contains("工作方式") && p.contains("反馈"),
            "profile 模板三要素：{p}"
        );
        assert!(p.contains(listing), "任务体带记忆清单");
        let k = derive_task(SUBSET_KNOWLEDGE, false, listing);
        assert!(
            k.contains("项目知识") && k.contains("机制"),
            "knowledge 模板两要素：{k}"
        );
        assert!(derive_task(SUBSET_FACT, false, listing).contains("事实类"));
        assert!(derive_task(SUBSET_TEMPORAL, false, listing).contains("何时"));
        assert!(derive_task(SUBSET_TEMPORAL, true, listing).contains("里程碑"));
    }

    /// 源尽即止计数：缺口记 SourceExhausted（如实计数不注水），达标不记。
    #[test]
    fn source_exhaustion_counts_shortfall_only() {
        let mut st = DeriveStats::default();
        st.record_source_exhaustion(8, 15);
        assert_eq!(st.skips.get("SourceExhausted"), Some(&7));
        st.record_source_exhaustion(15, 15);
        assert_eq!(st.skips.get("SourceExhausted"), Some(&7), "达标后不再累计");
        let mut full = DeriveStats::default();
        full.record_source_exhaustion(15, 15);
        assert!(
            !full.skips.contains_key("SourceExhausted"),
            "达标即无 SourceExhausted 条目"
        );
    }

    /// 校验层复用：profile/knowledge 走既有通用路径（单源 60 上限 /
    /// tantivy 陷阱拦截 / 正常通过面）。
    #[test]
    fn validate_derived_generic_path_for_high_tier() {
        let seen = HashSet::new();
        assert!(
            validate_derived(
                SUBSET_PROFILE,
                false,
                "用户偏好用什么代理跑 Bash 命令？",
                "rtk 代理",
                "源文",
                &seen
            )
            .is_ok()
        );
        assert_eq!(
            validate_derived(
                SUBSET_KNOWLEDGE,
                false,
                "问？",
                &"长".repeat(MAX_ANSWER_CHARS + 1),
                "源文",
                &seen
            ),
            Err(Skip::TooLong)
        );
        assert_eq!(
            validate_derived(
                SUBSET_PROFILE,
                false,
                "lt:t: 指针什么含义？",
                "transcript 指针",
                "源文",
                &seen
            ),
            Err(Skip::SyntaxTrap)
        );
    }
}
