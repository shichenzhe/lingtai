//! `lingtai eval` 子命令（M11 Task B，R-M11-4/5）：检索质量评测框架。
//!
//! 自起临时 serve（tempdir + 随机端口 + 子进程 spawn + 结束全清——accept
//! 脚本模式移植进 Rust；不污染真实库，CI 无 PG 走 sqlite 态），seeded
//! 确定性数据集（R-M11-5：同 seed 同数据，gold 由生成器构造）经 REST
//! 播种后逐查询打分，输出 recall@k / MRR——**词法子集与改写子集分列**：
//! 纯 BM25 态改写子集 recall ≈ 0 是设计性自检（R-M11-4：混合增益的
//! 零点），配置 `--embedding-*` 后改写子集的差值即混合增益。
//!
//! 数据集（`synth-zh-<N>`，N = 查询数，10..=1000）：
//! - **词法簇**：每簇 3 条成员共享一个**独占关键词**（+ 各自独立填充
//!   内容），gold = 簇成员 id 集；查询 = 关键词本身（词法命中路径，
//!   词法子集 recall 应高位）。
//! - **改写簇**：中文同义模板对（查询表述 vs 正文表述，**词法零重叠**——
//!   如「数据库连接池耗尽」vs「后台链接经常不够用，排队严重」），
//!   gold = 该簇 2 条成员；纯 BM25 下不可见（零点），向量召回下应
//!   浮现（增益）。
//! - **跨 scope 播种**（personal/team 四槽轮转）；评测收尾另做一次
//!   `team:*` 前缀检索的顺带断言（命中全部落 team 子树，R-M11-2 面）。
//!
//! stdout 是数据通道（表格 / JSON）；serve 日志落 tempdir 的 serve.log。
//!
//! M19：`--dataset-file <path>` 外部数据集（LOCOMO/LongMemEval 等公开
//! 基准对齐）——与 `--suite` 互斥（clap 层），schema 见
//! [`parse_dataset_file`]；映射进同一 [`Dataset`]（gold 的 memory id →
//! 语料下标），`--k`/`--json`/`--adopt`/`LINGTAI_EVAL_EXTRA_TOML`/嵌入
//! 注入对两条来源同样生效（评测管线复用）。报告 additive：`dataset`
//! 溯源块（source = "synth" | 文件路径）与 `probe_hits`（scope-prefix
//! sanity 拆信号——只断「有命中时无越界」，空命中是 n/a 信息位，见
//! [`scope_probe_verdict`]）。
//!
//! M19 final review（R-M19-6）：单查询 HTTP 400（tantivy 查询语法类——
//! 自然问句含 `10:30` 被按 `字段:值` 解析）降级为 **skip+计数**（与
//! 转换器「不造假」哲学同构：不虚构零分读数、也不整体中止无报告）——
//! `dataset.skipped_queries` 计数 + stderr 一行汇总，跳过项不进
//! recall/MRR 分母；仅 400 一类降级，连接错/5xx 仍硬失败（见
//! [`eval_body`] 打分循环）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lingtai_mcp::{AddMemoryRequest, MemoryBackend, RestBackend, SearchError};

use crate::output::formatter::format_table;

/// 跨 scope 播种槽（personal/team 混合，成员全局四槽轮转——保证每簇
/// 至少各落一个 team / personal scope，前缀顺带断言有料）。
const SCOPES: [&str; 4] = ["team:eng", "personal:eval", "team:qa", "personal:beta"];

/// 子集名（synth 生成器与外部数据集共用同一命名空间）：报告的
/// lexical / paraphrase 分列按子集名匹配，其余名仅计入 all；外部数据集
/// 的 subset 字段缺省 [`SUBSET_DEFAULT`]（单子集）。
const SUBSET_LEXICAL: &str = "lexical";
const SUBSET_PARAPHRASE: &str = "paraphrase";
const SUBSET_DEFAULT: &str = "all";

/// 词法簇独占关键词池（≥ suite 上限 1000 所需簇数；耗尽后带序号后缀保唯一）。
const LEX_TOPICS: &[&str] = &[
    "灰度发布",
    "连接池预热",
    "缓存击穿",
    "消息堆积",
    "索引失效",
    "死锁排查",
    "内存泄漏",
    "证书轮换",
    "接口限流",
    "服务熔断",
    "幂等去重",
    "背压控制",
    "热更新",
    "滚动升级",
    "数据迁移",
    "分库分表",
    "慢查询治理",
    "日志脱敏",
    "告警风暴",
    "容量规划",
    "混沌演练",
    "故障复盘",
    "链路追踪",
    "依赖隔离",
    "端口占用",
    "句柄泄漏",
    "僵尸进程",
    "时钟漂移",
    "字符编码",
    "时区换算",
    "重试风暴",
    "降级策略",
    "金丝雀发布",
    "流量染色",
    "影子库",
    "读写分离",
    "冷热分层",
    "归档清理",
    "抽样审计",
    "指纹去重",
];

/// 改写簇模板对（查询表述, 正文表述）——**词法零重叠**（逐对人工核对：
/// 查询侧 token 不出现在正文侧 / 填充句 / 备注编号任何一个；模板耗尽后
/// 查询侧带〔序号〕后缀保唯一，序号数字与正文里的两位补零编号不成
/// token 级相等）。
const PARA_TEMPLATES: &[(&str, &str)] = &[
    ("数据库连接池耗尽", "后台链接经常不够用，排队严重"),
    ("服务内存泄漏", "进程占用只增不减，最终被系统杀掉"),
    ("接口响应超时", "请求半天没有返回，前端一直转圈"),
    ("磁盘空间告警", "机器存储快满了，得腾出历史文件"),
    ("证书即将过期", "加密凭证再过几天就失效，尽快更换"),
    ("消息堆积", "队列里的任务越积越多，消费跟不上生产"),
    ("主从延迟", "副本跟随落后，读到的是旧数据"),
    ("索引失效", "查询没走上快路径，全表扫描很慢"),
    ("死锁", "两个事务互相等对方放手，谁也动不了"),
    ("缓存击穿", "热点键过期瞬间大量请求直接打到源头"),
    ("限流误伤", "正常调用也被挡在门外，配额给得太紧"),
    ("发版故障", "新的构建有问题，得切回旧的那个"),
    ("配置漂移", "各处参数不一致，实际值偏离基线"),
    ("日志刷屏", "输出太多调试内容，把关键线索淹没了"),
    ("权限误配", "有人看到了不该看的菜单，授权范围给大了"),
    ("重复触发", "同一个活跑了两遍，结果出现双份"),
    ("时区错乱", "时间戳换算差了八小时，报表对不上"),
    ("字段缺失", "上游少传一个必要值，下游解析直接失败"),
    ("慢查询拖垮大盘", "个别语句扫描行数巨大，整体因此变得迟缓"),
    ("心跳丢失", "节点之间联系中断，误判对方下线"),
    ("带宽打满", "出口流量到达上限，传输变得极慢"),
    ("重试产生重复记录", "失败后再补一次，又多出一条新数据"),
    ("热点数据压垮缓存", "个别键被访问得特别频繁，单点压力集中"),
    ("构建太慢", "编译一次要等很久，改一行等半天"),
];

/// 改写簇成员的独立填充句池（共享词刻意取工程俗语；与全部模板的查询
/// 侧零 token 交——改写簇 gold 的 BM25 不可见性由生成器构造保证）。
const FILLERS: &[&str] = &[
    "上线前要检查依赖版本",
    "变更需要双人复核",
    "压测报告要归档留存",
    "回滚预案必须提前演练",
    "值班表每周轮换一次",
    "环境变量集中管理",
    "巡检脚本定时执行",
    "知识文档同步更新",
    "例会同步进展情况",
    "工单流转要有凭据",
];

/// eval 子命令入口：数据集来源二选一（--dataset-file 外部文件 / 缺省
/// synth 套件；clap 已保证互斥与缺省零漂移）→ 校验参数 → 自建 tokio
/// Runtime 跑 [`run_eval`] → 表格 / JSON 输出（stdout 数据通道）。
/// 平参签名与 main.rs 的 clap 变体解构一一对应（8 参，见 allow）。
#[allow(clippy::too_many_arguments)]
pub fn execute(
    suite: String,
    dataset_file: Option<PathBuf>,
    ks: Vec<usize>,
    embedding_url: Option<String>,
    embedding_model: Option<String>,
    json: bool,
    seed: u64,
    adopt: u32,
) -> Result<()> {
    // --dataset-file 时跳过 gen_dataset（suite 定为 clap 缺省值，不解析）；
    // 都不给 → suite 缺省 synth-zh-100，与 M11 行为零漂移。报告溯源：
    // synth → suite 名 + seed；外部 → dataset.source = 路径、suite 置
    // "external"、seed 置 0（见 ReportOrigin）
    let (dataset, origin) = match &dataset_file {
        Some(path) => (
            parse_dataset_file(path)?,
            ReportOrigin::External {
                path: path.display().to_string(),
            },
        ),
        None => {
            let n = parse_suite(&suite)?;
            (
                gen_dataset(n, seed),
                ReportOrigin::Synth {
                    suite: suite.clone(),
                    seed,
                },
            )
        }
    };
    let embedding = match (&embedding_url, &embedding_model) {
        (Some(u), Some(m)) => Some((u.as_str(), m.as_str())),
        (None, None) => None,
        _ => bail!("--embedding-url 与 --embedding-model 必须成对给出（或都不给 = 纯 BM25 态）"),
    };
    let ks = normalize_ks(ks)?;
    let rt = tokio::runtime::Runtime::new()?;
    let report = rt.block_on(run_eval(&dataset, &origin, &ks, embedding, adopt))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_table(&report);
    }
    Ok(())
}

/// `synth-zh-<N>` 解析：N = 查询数，10..=1000（下限保证两子集均有簇，
/// 上限防误输巨值跑爆）。
fn parse_suite(suite: &str) -> Result<usize> {
    let n: usize = suite
        .strip_prefix("synth-zh-")
        .and_then(|s| s.parse().ok())
        .with_context(|| {
            format!("未知 suite {suite:?}（当前支持 synth-zh-<查询数>，如 synth-zh-100）")
        })?;
    if !(10..=1000).contains(&n) {
        bail!("suite 查询数须在 10..=1000：{suite:?}");
    }
    Ok(n)
}

/// k 列表归一：去重升序，越界值（1..=100 外）**滤除**（非钳制——越界 k
/// 丢弃不折边界），全滤空则报错。
fn normalize_ks(ks: Vec<usize>) -> Result<Vec<usize>> {
    if ks.is_empty() {
        bail!("--k 至少给一个值");
    }
    let mut ks = ks;
    ks.retain(|&k| (1..=100).contains(&k));
    ks.sort_unstable();
    ks.dedup();
    if ks.is_empty() {
        bail!("--k 的取值须在 1..=100");
    }
    Ok(ks)
}

// ---- 确定性数据集生成（R-M11-5） ----

/// SplitMix64：跨平台/跨版本的确定性 PRNG（无 rand 依赖；同 seed 同序列）。
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_add(0x9e37_79b9_7f4a_7c15))
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// `[0, n)` 均匀取整（模偏置对填充句选取无感知意义）。
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

/// 待播种记忆（gold 关系经各查询 `gold` 的下标保持）。type_ 固定字面量：
/// synth 生成器给 semantic/episodic；外部数据集恒 episodic（NewMemory 对
/// 其无 ≥10 字符下限——外部短正文不因选型误伤，且评测查询不带 type
/// 过滤，type 对指标惰性）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemSeed {
    type_: &'static str,
    title: Option<String>,
    body: String,
    /// 标签（synth 恒空；外部数据集透传 "tags?" 字段，缺省空）
    tags: Vec<String>,
}

/// 一条评测查询（gold = 语料下标集；synth 路径由生成器构造——
/// R-M11-5，外部数据集由 loader 从 memory id 映射）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct CaseSeed {
    query: String,
    /// 子集名：synth 恒 [`SUBSET_LEXICAL`]/[`SUBSET_PARAPHRASE`]；外部
    /// 数据集取 "subset?" 字段（缺省 [`SUBSET_DEFAULT`]）。
    subset: String,
    gold: Vec<usize>,
}

/// 数据集：语料 + 查询（synth 同 `(n, seed)` 逐字节确定；外部数据集同
/// 文件逐字节确定——加载即校验，非法数据不进管线）。`pub(crate)` 仅为
/// 匹配 [`parse_dataset_file`] 的可见性（字段仍私有，仅 eval 模块内构造）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dataset {
    memories: Vec<MemSeed>,
    cases: Vec<CaseSeed>,
}

/// 报告的数据集来源回填（M19 正式化）：synth → suite 名 + seed（既有
/// 语义零漂移）；外部文件 → `dataset.source` = 文件路径，`suite` 置
/// "external"（回归 synth 语义——suite 是 synth 套件名，外部数据集
/// 不是套件）、`seed` 置 0（外部文件逐字节确定，不适用 seed）。
/// `--json` 既有键全保留（suite/seed 位置不动，仅外部路径取值收编）。
enum ReportOrigin {
    Synth { suite: String, seed: u64 },
    External { path: String },
}

/// 数据集中实际出现的子集名（首见序去重——同数据集恒同列表，确定
/// 性）：synth 恒 `[lexical, paraphrase]`；外部数据集为其 subset 字段的
/// 实际取值序（缺省 all）。
fn subset_names(dataset: &Dataset) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    dataset
        .cases
        .iter()
        .filter(|c| seen.insert(c.subset.as_str()))
        .map(|c| c.subset.clone())
        .collect()
}

/// n 项按每桶至多 `per` 个分桶（桶大小和恰为 n，各桶 1..=per）。
fn split_sizes(n: usize, per: usize) -> Vec<usize> {
    let mut sizes = vec![per; n / per];
    if n % per > 0 {
        sizes.push(n % per);
    }
    sizes
}

/// 采纳注入目标（M17 `--adopt N`）：每查询 gold 集前 n 条（gold 是语料
/// 下标，取数据集既有固定顺序；n=0 → 空集）。确定性：同输入恒同输出；
/// 注入时经 `ids[i]` 映射成播种后的真实记忆 id 再逐条 GET。
fn adopt_targets(dataset: &Dataset, n: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    dataset
        .cases
        .iter()
        .flat_map(|c| c.gold.iter().take(n).copied())
        .collect()
}

/// 词法簇 c 的独占关键词（池耗尽后带序号后缀保唯一）。
fn lex_topic(c: usize) -> String {
    match LEX_TOPICS.get(c) {
        Some(t) => (*t).to_string(),
        None => format!("{}·{}", LEX_TOPICS[c % LEX_TOPICS.len()], c),
    }
}

/// 改写簇 c 的查询表述（模板耗尽后带〔序号〕后缀保唯一）。
fn para_query(c: usize) -> String {
    match PARA_TEMPLATES.get(c) {
        Some((q, _)) => (*q).to_string(),
        None => format!("{}〔{}〕", PARA_TEMPLATES[c % PARA_TEMPLATES.len()].0, c),
    }
}

/// 生成数据集：词法簇（3 成员 × 2 查询）+ 改写簇（2 成员 × 2 查询），
/// 查询配比 3:2（n_lex = n − 2n/5）；scope 在播种时按下标四槽轮转。
fn gen_dataset(n: usize, seed: u64) -> Dataset {
    let n_par = n * 2 / 5;
    let n_lex = n - n_par;
    let mut rng = Rng::new(seed);
    let mut memories: Vec<MemSeed> = Vec::new();
    let mut cases: Vec<CaseSeed> = Vec::new();

    // 词法簇：3 成员共享独占关键词 + 独立填充句；查询 = 关键词（及
    // 「关于…的记录」变体）
    for (c, qn) in split_sizes(n_lex, 2).into_iter().enumerate() {
        let topic = lex_topic(c);
        let mut members = Vec::with_capacity(3);
        for m in 0..3 {
            let filler = FILLERS[rng.below(FILLERS.len())];
            memories.push(MemSeed {
                type_: "semantic",
                title: Some(format!("{topic}手记{m:02}")),
                body: format!("{topic}的实践记录编号{m:02}：{filler}。"),
                tags: vec![],
            });
            members.push(memories.len() - 1);
        }
        for qi in 0..qn {
            // qi=1 变体带空格分块：tantivy QueryParser 对**单个 chunk** 的多
            // token 生成 phrase 查询（「关于X的记录」整块 phrase 会因「关于」
            // 不在任何语料而成零命中）；空格切成 OR 分块后是真实用户输入形态
            let query = if qi == 0 {
                topic.clone()
            } else {
                format!("关于 {topic} 的记录")
            };
            cases.push(CaseSeed {
                query,
                subset: SUBSET_LEXICAL.to_string(),
                gold: members.clone(),
            });
        }
    }

    // 改写簇：2 成员 = 模板正文表述 + 独立填充句；查询 = 模板查询表述
    // （及「遇到…」变体）——与 gold 正文词法零重叠（纯 BM25 零点）
    for (c, qn) in split_sizes(n_par, 2).into_iter().enumerate() {
        let (_, doc) = PARA_TEMPLATES[c % PARA_TEMPLATES.len()];
        let qtpl = para_query(c);
        let mut members = Vec::with_capacity(2);
        for m in 0..2 {
            let filler = FILLERS[rng.below(FILLERS.len())];
            memories.push(MemSeed {
                type_: "episodic",
                title: None,
                body: format!("{doc}。{filler}。备注{m:02}。"),
                tags: vec![],
            });
            members.push(memories.len() - 1);
        }
        for qi in 0..qn {
            let query = if qi == 0 {
                qtpl.clone()
            } else {
                format!("遇到{qtpl}")
            };
            cases.push(CaseSeed {
                query,
                subset: SUBSET_PARAPHRASE.to_string(),
                gold: members.clone(),
            });
        }
    }
    Dataset { memories, cases }
}

// ---- 外部数据集加载（M19 Task 1：--dataset-file，公开基准对齐） ----

/// loader 的文件 DTO（wire schema，serde 反序列化；未知字段忽略——前向
/// 兼容，转换脚本多出的元数据键不致炸）。顶层 memories/queries 与每条
/// gold 均为必填键：缺失由 serde 报错（带行列位置）。
#[derive(Debug, serde::Deserialize)]
struct DatasetFile {
    memories: Vec<MemoryEntry>,
    queries: Vec<QueryEntry>,
}

#[derive(Debug, serde::Deserialize)]
struct MemoryEntry {
    id: String,
    #[serde(default)]
    title: Option<String>,
    body: String,
    #[serde(default)]
    tags: Vec<String>,
}

#[derive(Debug, serde::Deserialize)]
struct QueryEntry {
    q: String,
    gold: Vec<String>,
    #[serde(default)]
    subset: Option<String>,
}

/// 解析外部数据集文件（纯函数）：`{"memories":[{"id","title?","body",
/// "tags?"}],"queries":[{"q","gold":[id],"subset?"}]}`。确定性校验（同
/// 文件同结果，非法数据不进管线）：
/// - 坏 JSON / 必填字段缺失 / 类型不符 → serde 错误带行列位置；
/// - memory id 重复 / 空白、body 空白 → 报错带 memories 下标；
/// - gold 引用悬空 / gold 空 / gold 内重复引用 → 报错带 queries 下标
///   与 id（空 gold 的 recall 分母为 0——NaN 毒化均值，先行拒绝）；
/// - q 空白、subset 显式空串 → 报错带 queries 下标。
///
/// 映射进既有 [`Dataset`]（勿造第二套）：gold 的 memory id → 语料下标
/// （与 gen_dataset 同形态）；subset 缺省 [`SUBSET_DEFAULT`]。body 走
/// 既有 NewMemory 校验（播种时经 REST add），title/tags 缺省 None/[]。
pub(crate) fn parse_dataset_file(path: &Path) -> Result<Dataset> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("读取数据集文件失败：{}", path.display()))?;
    let file: DatasetFile = serde_json::from_str(&raw)
        .with_context(|| format!("解析数据集文件失败（{}）", path.display()))?;

    if file.memories.is_empty() {
        bail!("数据集校验失败（{}）：memories 不得为空", path.display());
    }
    if file.queries.is_empty() {
        bail!("数据集校验失败（{}）：queries 不得为空", path.display());
    }

    // id → 语料下标索引；逐条先校验（带下标定位）再入库
    let mut index_of: HashMap<&str, usize> = HashMap::with_capacity(file.memories.len());
    for (i, m) in file.memories.iter().enumerate() {
        if m.id.trim().is_empty() {
            bail!(
                "数据集校验失败（{}）：memories[{i}].id 不得为空白",
                path.display()
            );
        }
        if let Some(&first) = index_of.get(m.id.as_str()) {
            bail!(
                "数据集校验失败（{}）：memories[{i}].id {:?} 与 memories[{first}] 重复",
                path.display(),
                m.id
            );
        }
        if m.body.trim().is_empty() {
            bail!(
                "数据集校验失败（{}）：memories[{i}].body 不得为空白",
                path.display()
            );
        }
        index_of.insert(m.id.as_str(), i);
    }

    let memories: Vec<MemSeed> = file
        .memories
        .iter()
        .map(|m| MemSeed {
            type_: "episodic",
            title: m.title.clone(),
            body: m.body.clone(),
            tags: m.tags.clone(),
        })
        .collect();

    let mut cases: Vec<CaseSeed> = Vec::with_capacity(file.queries.len());
    for (i, QueryEntry { q, gold, subset }) in file.queries.into_iter().enumerate() {
        if q.trim().is_empty() {
            bail!(
                "数据集校验失败（{}）：queries[{i}].q 不得为空白",
                path.display()
            );
        }
        if gold.is_empty() {
            bail!(
                "数据集校验失败（{}）：queries[{i}].gold 不得为空（无 gold 的查询对 recall/MRR 无意义）",
                path.display()
            );
        }
        let subset = match subset {
            Some(s) if s.trim().is_empty() => bail!(
                "数据集校验失败（{}）：queries[{i}].subset 显式给出时不得为空白",
                path.display()
            ),
            Some(s) => s,
            None => SUBSET_DEFAULT.to_string(),
        };
        // gold 的 memory id → 语料下标（保持文件顺序 = gen_dataset 的
        // gold 形态）；悬空 / 组内重复引用逐个定位报错
        let mut idxs = Vec::with_capacity(gold.len());
        let mut seen: HashSet<&str> = HashSet::with_capacity(gold.len());
        for id in &gold {
            match index_of.get(id.as_str()) {
                Some(&idx) => {
                    if !seen.insert(id.as_str()) {
                        bail!(
                            "数据集校验失败（{}）：queries[{i}].gold 重复引用 id {id:?}",
                            path.display()
                        );
                    }
                    idxs.push(idx);
                }
                None => bail!(
                    "数据集校验失败（{}）：queries[{i}].gold 引用未知 memory id {id:?}（memories 共 {} 条）",
                    path.display(),
                    index_of.len()
                ),
            }
        }
        cases.push(CaseSeed {
            query: q,
            subset,
            gold: idxs,
        });
    }
    Ok(Dataset { memories, cases })
}

// ---- 指标（recall@k / MRR，两子集分列） ----

/// 单 k 的 recall 值（JSON 形状 {"k": 5, "recall": 1.0}）。
#[derive(Debug, Clone, serde::Serialize)]
struct KRecall {
    k: usize,
    recall: f64,
}

/// 一个子集的指标。
#[derive(Debug, Clone, serde::Serialize)]
struct SubsetMetrics {
    n: usize,
    recall_by_k: Vec<KRecall>,
    mrr: f64,
}

/// 打完分的单条查询（ranked 为检索返回序的 id 列表）。
struct ScoredCase {
    subset: String,
    gold: Vec<String>,
    ranked: Vec<String>,
}

/// 子集指标：recall@k = |gold ∩ top-k| / |gold| 的均值；MRR = 首个 gold
/// 命中名次倒数的均值（缺席计 0）。
fn subset_metrics(cases: &[ScoredCase], ks: &[usize]) -> SubsetMetrics {
    let n = cases.len();
    let recall_by_k = ks
        .iter()
        .map(|&k| {
            let sum: f64 = cases
                .iter()
                .map(|c| {
                    let hit = c
                        .ranked
                        .iter()
                        .take(k)
                        .filter(|id| c.gold.contains(id))
                        .count();
                    hit as f64 / c.gold.len() as f64
                })
                .sum();
            KRecall {
                k,
                recall: if n > 0 { sum / n as f64 } else { 0.0 },
            }
        })
        .collect();
    let mrr_sum: f64 = cases
        .iter()
        .map(|c| {
            c.ranked
                .iter()
                .position(|id| c.gold.contains(id))
                .map(|p| 1.0 / (p + 1) as f64)
                .unwrap_or(0.0)
        })
        .sum();
    SubsetMetrics {
        n,
        recall_by_k,
        mrr: if n > 0 { mrr_sum / n as f64 } else { 0.0 },
    }
}

/// 评测报告（JSON 输出形状；`mode` = "bm25" | "embedding"，`vectors` =
/// 播种后库里向量行数——embedding 态下为 0 说明嵌入端点未生效，读数
/// 无混合增益意义）。M19 additive：`dataset` 溯源块与 `probe_hits`
/// （既有键全保留；外部路径 `suite` 置 "external"、`seed` 置 0——
/// 文件路径 / 不适用语义收编进 `dataset.source`）。
#[derive(Debug, serde::Serialize)]
struct EvalReport {
    suite: String,
    seed: u64,
    /// 采纳注入条数/查询（M17 `--adopt N`；0 = 未开启）
    adopt: u32,
    mode: String,
    queries: usize,
    corpus: usize,
    vectors: u64,
    k: Vec<usize>,
    subsets: Subsets,
    scope_prefix_ok: bool,
    /// scope-prefix 探针命中数（0 = 空命中，展示层标 n/a——M19 拆信号）
    probe_hits: usize,
    dataset: DatasetInfo,
}

/// 数据集溯源块（M19 additive）：`source` = "synth"（`--suite` 生成）
/// 或外部文件路径（`--dataset-file`）；`subsets` = 实际出现的子集名
/// （首见序去重，见 [`subset_names`]）。`skipped_queries`（M19 final
/// review R-M19-6）= 查询语法类（HTTP 400）跳过的查询数——跳过项不进
/// recall/MRR 分母；synth 查询恒安全，该字段恒 0。
#[derive(Debug, serde::Serialize)]
struct DatasetInfo {
    source: String,
    memories: usize,
    queries: usize,
    subsets: Vec<String>,
    skipped_queries: u32,
}

#[derive(Debug, serde::Serialize)]
struct Subsets {
    lexical: SubsetMetrics,
    paraphrase: SubsetMetrics,
    all: SubsetMetrics,
}

// ---- 临时 serve（accept 脚本模式移植：tempdir + 随机端口 + 全清） ----

/// 空闲端口取号（bind :0 → 取号 → 释放；racy 窗口对单进程评测可接受）。
fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}

/// TOML 字符串字面量转义（路径含反斜杠/引号时保形）。
fn toml_str(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 临时 serve 配置（sqlite 态；`--embedding-*` 成对给出时注入
/// `[llm.embedding]`——dims 缺省 1024（bge-m3 口径）；dream 无 chat
/// 天然不跑，备份/调度间隔放大到不干扰评测）。**调优逃生舱**：环境变量
/// `LINGTAI_EVAL_EXTRA_TOML` 非空时原样追加进临时配置（如注入改写过的
/// `[search]` 加权段做开/关 A/B——CLI flag 面按 plan 冻结，配置实验走
/// env；坏 TOML 由 serve 启动失败暴露，就绪超时错误带日志尾部）。
/// recency 段的 A/B 需配 `--adopt N`（gold 采纳注入访问历史）方有差异
/// 可读。
fn serve_toml(data_dir: &std::path::Path, port: u16, embedding: Option<(&str, &str)>) -> String {
    let mut s = format!(
        "[server]\nbind = \"127.0.0.1:{port}\"\n\n[storage]\nbackend = \"sqlite\"\ndata_dir = {}\n\n\
         [backup]\nstrategy = \"snapshot\"\ninterval_secs = 86400\nkeep = 2\n",
        toml_str(&data_dir.display().to_string())
    );
    if let Some((url, model)) = embedding {
        s.push_str(&format!(
            "\n[llm.embedding]\nbase_url = {}\nmodel = {}\n",
            toml_str(url),
            toml_str(model)
        ));
    }
    if let Ok(extra) = std::env::var("LINGTAI_EVAL_EXTRA_TOML") {
        if !extra.trim().is_empty() {
            s.push_str(&format!("\n{extra}\n"));
        }
    }
    s
}

/// 优雅关停子进程：SIGTERM → 限时等待（serve 优雅退出码 0）；超时兜底
/// SIGKILL + reap（`kill_on_drop` 已设，panic/早退路径同样零残留）。
async fn shutdown_child(child: &mut tokio::process::Child) {
    if let Some(pid) = child.id() {
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
    if tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}

/// serve.log 尾部（失败诊断用）。
fn log_tail(path: &std::path::Path) -> String {
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = raw.lines().collect();
    let start = lines.len().saturating_sub(8);
    lines[start..].join("\n")
}

/// 就绪探测：`/api/index` 200（60s 上限）。
async fn wait_ready(backend: &RestBackend) -> Result<()> {
    for _ in 0..120 {
        if backend.index_view(None, 1).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    bail!("临时 serve 60s 内未就绪")
}

// ---- 评测本体（serve 已就绪） ----

/// scope-prefix 探针判定（M19 拆信号）：断言语义收敛为「有命中时无
/// 越界」（命中全部落 team 子树）；synth 路径（`require_nonempty`——
/// 有 lexical 子集，语料四槽轮转保证 team 槽有成员）另断非空。空命中
/// 在外部路径 ≠ 越界泄漏，降为信息位（返回 `(ok, probe_hits)`，
/// probe_hits=0 由展示层标 n/a，不再误报 FAIL）。
fn scope_probe_verdict(require_nonempty: bool, hit_scopes: &[&str]) -> (bool, usize) {
    let all_team = hit_scopes.iter().all(|s| s.starts_with("team:"));
    (
        all_team && !(require_nonempty && hit_scopes.is_empty()),
        hit_scopes.len(),
    )
}

/// scope-prefix sanity 的展示态：FAIL（判定败）> n/a（空命中——无可
/// 断言的越界）> OK（有命中且全落 team 子树）。
fn scope_prefix_state(ok: bool, probe_hits: usize) -> &'static str {
    if !ok {
        "FAIL"
    } else if probe_hits == 0 {
        "n/a"
    } else {
        "OK"
    }
}

/// stderr 的 skip 汇总行（R-M19-6）：`skipped N queries (HTTP 400,
/// syntax-class; e.g. "…")`——首条示例按 char 截断（多字节问句不 panic；
/// stdout 是数据通道，汇总行只走 stderr）。
fn skip_summary_line(count: usize, first_example: &str) -> String {
    const MAX_CHARS: usize = 60;
    let example = if first_example.chars().count() <= MAX_CHARS {
        first_example.to_string()
    } else {
        let mut s: String = first_example.chars().take(MAX_CHARS).collect();
        s.push('…');
        s
    };
    format!("skipped {count} queries (HTTP 400, syntax-class; e.g. \"{example}\")")
}

/// 评测本体（serve 已就绪）：播种 → 采纳注入（--adopt）→ 逐查询打分 →
/// 指标 + 顺带断言。`source` = dataset.source（synth | 外部文件路径）。
async fn eval_body(
    backend: &RestBackend,
    dataset: &Dataset,
    source: &str,
    ks: &[usize],
    mode: &str,
    adopt: u32,
) -> Result<EvalReport> {
    // 播种（scope 四槽轮转；add 内联嵌入——embedding 态下向量即时就位；
    // 外部数据集的 title/tags 透传，type 恒 episodic，走既有 NewMemory 校验）
    let mut ids: Vec<String> = Vec::with_capacity(dataset.memories.len());
    for (i, m) in dataset.memories.iter().enumerate() {
        let dto = backend
            .add(AddMemoryRequest {
                type_: m.type_.to_string(),
                body: m.body.clone(),
                title: m.title.clone(),
                scope: Some(SCOPES[i % SCOPES.len()].to_string()),
                tags: m.tags.clone(),
                sources: vec![],
            })
            .await
            .context("播种失败（POST /api/memories）")?;
        ids.push(dto.id);
    }

    // 采纳注入（M17 --adopt N）：种子完成之后、第一条评测查询之前——对每
    // 查询 gold 集前 N 条发 GET 触服务端 last_accessed_at（get 底账语义），
    // 给 gold 注入人工行为历史，使 LINGTAI_EVAL_EXTRA_TOML 注入的
    // `[search]` recency 旋钮首次可在有访问记录的数据上 A/B。失败仅跳过
    // 不中断（度量轨，非正确性路径）；N=0 → 零注入（现状零漂移）。
    let targets = adopt_targets(dataset, adopt as usize);
    for &i in &targets {
        let _ = backend.get(&ids[i]).await;
    }
    if !targets.is_empty() {
        eprintln!(
            "adoption injected: {} items (gold 前 {} 条/查询)",
            targets.len(),
            adopt
        );
    }

    // 语料异质化（调参信号）：REST add 的 confidence 恒 0.5、无访问历史
    // ——全同置信 + 零 recency 下加权因子是数学 no-op，`[search]` 开/关
    // 的 A/B 读不出差异。按槽位确定性打散：confidence 0.4..0.9（PATCH），
    // 每第 3 条触发一次读取（get 刷 last_accessed_at = recency 信号）。
    for (i, id) in ids.iter().enumerate() {
        patch_confidence(backend, id, 0.4 + (i % 6) as f64 * 0.1).await?;
        if i % 3 == 0 {
            backend
                .get(id)
                .await
                .with_context(|| format!("触发读取失败（id {id}）"))?;
        }
    }

    // 逐查询打分（limit = max k；返回序即排名）。单查询 HTTP 400（tantivy
    // QueryParser 把自然问句里的 `10:30` 按 `字段:值` 解析等**查询语法类**
    // 失败，serve 端 400——见 error_response 的 is_query_syntax_error 分派）
    // 降级为 skip+计数（R-M19-6 终审裁定）——与转换器「不造假」哲学同构：
    // 不虚构零分读数、也不整体中止无报告；跳过项记 `dataset.skipped_queries`
    // + stderr 一行汇总（首条示例），不进 recall/MRR 分母。降级面最小：
    // **仅 400 一类**——连接错 / 5xx 等其余失败仍硬中断（eval 自起
    // serve，5xx = 自身缺陷，静默吞掉反而掩盖回归）。
    let max_k = *ks.last().unwrap();
    let mut scored: Vec<ScoredCase> = Vec::with_capacity(dataset.cases.len());
    let mut skipped_idx: Vec<usize> = Vec::new();
    for (i, c) in dataset.cases.iter().enumerate() {
        let hits = match backend
            .search_with_limit_graded(&c.query, None, None, max_k)
            .await
        {
            Ok(hits) => hits,
            Err(SearchError::Http { status, .. }) if status == reqwest::StatusCode::BAD_REQUEST => {
                skipped_idx.push(i);
                continue;
            }
            Err(e) => {
                return Err(
                    anyhow::Error::from(e).context(format!("检索失败（query {:?}）", c.query))
                );
            }
        };
        scored.push(ScoredCase {
            subset: c.subset.clone(),
            gold: c.gold.iter().map(|&gi| ids[gi].clone()).collect(),
            ranked: hits.into_iter().map(|h| h.id).collect(),
        });
    }
    if !skipped_idx.is_empty() {
        eprintln!(
            "{}",
            skip_summary_line(skipped_idx.len(), &dataset.cases[skipped_idx[0]].query)
        );
    }

    // 顺带断言（R-M11-2 面）：任一词法查询 + `team:*` 前缀 → 命中全部
    // 落 team 子树（synth 路径语料四槽轮转保证非空，断言含非空）；
    // 外部数据集无 lexical 子集时探针退用首条**未跳过**查询（400 语法类
    // 查询重放必再 400——不能作探针，否则误报 FAIL），只断「有命中时无
    // 越界」——空命中是 n/a 信息而非 FAIL（M19 拆信号，probe_hits 记
    // 命中数）
    let not_skipped = |i: usize| !skipped_idx.contains(&i);
    let lexical_probe = dataset
        .cases
        .iter()
        .enumerate()
        .find(|(i, c)| c.subset == SUBSET_LEXICAL && not_skipped(*i))
        .map(|(_, c)| c);
    let probe = lexical_probe.or_else(|| {
        dataset
            .cases
            .iter()
            .enumerate()
            .find(|(i, _)| not_skipped(*i))
            .map(|(_, c)| c)
    });
    let (scope_prefix_ok, probe_hits) = match probe {
        Some(c) => match backend
            .search_with_limit(&c.query, None, Some("team:*"), 20)
            .await
        {
            Ok(hits) => {
                let scopes: Vec<&str> = hits.iter().map(|h| h.scope.as_str()).collect();
                scope_probe_verdict(lexical_probe.is_some(), &scopes)
            }
            Err(_) => (false, 0),
        },
        None => (true, 0),
    };

    // 向量行数（embedding 态读数有效性的旁证）
    let vectors = fetch_vectors(backend).await;

    // 两子集分列 + 全量（R-M11-4：改写子集 = 混合增益的度量面；分列按
    // 子集名匹配——外部数据集的自定义子集名仅计入 all）
    let to_owned = |v: Vec<&ScoredCase>| -> Vec<ScoredCase> {
        v.into_iter()
            .map(|c| ScoredCase {
                subset: c.subset.clone(),
                gold: c.gold.clone(),
                ranked: c.ranked.clone(),
            })
            .collect()
    };
    let lexical = to_owned(
        scored
            .iter()
            .filter(|c| c.subset == SUBSET_LEXICAL)
            .collect(),
    );
    let paraphrase = to_owned(
        scored
            .iter()
            .filter(|c| c.subset == SUBSET_PARAPHRASE)
            .collect(),
    );
    let all = to_owned(scored.iter().collect());

    Ok(EvalReport {
        suite: String::new(), // 调用方回填（ReportOrigin）
        seed: 0,
        adopt,
        mode: mode.to_string(),
        queries: dataset.cases.len(),
        corpus: dataset.memories.len(),
        vectors,
        k: ks.to_vec(),
        subsets: Subsets {
            lexical: subset_metrics(&lexical, ks),
            paraphrase: subset_metrics(&paraphrase, ks),
            all: subset_metrics(&all, ks),
        },
        scope_prefix_ok,
        probe_hits,
        dataset: DatasetInfo {
            source: source.to_string(),
            memories: dataset.memories.len(),
            queries: dataset.cases.len(),
            subsets: subset_names(dataset),
            skipped_queries: skipped_idx.len() as u32,
        },
    })
}

/// `PATCH /api/memories/{id}`：仅改 confidence（语料异质化——标题/正文
/// 不动，不触发重嵌）。
async fn patch_confidence(backend: &RestBackend, id: &str, confidence: f64) -> Result<()> {
    let url = backend
        .base
        .join(&format!("/api/memories/{id}"))
        .with_context(|| format!("join /api/memories/{id}"))?;
    let resp = reqwest::Client::new()
        .patch(url)
        .json(&serde_json::json!({ "confidence": confidence }))
        .send()
        .await
        .with_context(|| format!("PATCH /api/memories/{id}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("PATCH /api/memories/{id} failed: {status}: {body}");
    }
    Ok(())
}

/// `GET /api/stats` 的 vectors 计数（无鉴权临时 serve 直读；失败计 0）。
async fn fetch_vectors(backend: &RestBackend) -> u64 {
    let Ok(url) = backend.base.join("/api/stats") else {
        return 0;
    };
    match reqwest::get(url).await {
        Ok(resp) if resp.status().is_success() => resp
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|v| v["vectors"].as_u64())
            .unwrap_or(0),
        _ => 0,
    }
}

/// 全流程：起临时 serve → 评测 → 全清（含失败路径；tempdir 随 work drop）。
/// 数据集由调用方构造（synth [`gen_dataset`] / 外部 [`parse_dataset_file`]
/// 二选一，M19）；`origin` 回填报告溯源（suite/seed/dataset.source，
/// 见 [`ReportOrigin`]）。serve 子进程 = 自身二进制（生产路径零漂移）；
/// 测试注入见 [`run_eval_with_bin`]。
async fn run_eval(
    dataset: &Dataset,
    origin: &ReportOrigin,
    ks: &[usize],
    embedding: Option<(&str, &str)>,
    adopt: u32,
) -> Result<EvalReport> {
    let bin: PathBuf = std::env::current_exe().context("定位 lingtai 二进制")?;
    run_eval_with_bin(&bin, dataset, origin, ks, embedding, adopt).await
}

/// [`run_eval`] 的二进制注入形态（M19 Task 2）：serve 子进程路径由调用方
/// 给出——生产走 [`run_eval`]（current_exe）；单元测试内 current_exe 是
/// libtest 壳非 CLI，注入真二进制以复用同一评测全流程。
async fn run_eval_with_bin(
    bin: &Path,
    dataset: &Dataset,
    origin: &ReportOrigin,
    ks: &[usize],
    embedding: Option<(&str, &str)>,
    adopt: u32,
) -> Result<EvalReport> {
    let work = tempfile::tempdir()?;
    let port = free_port()?;
    let cfg_path = work.path().join("eval-serve.toml");
    let log_path = work.path().join("serve.log");
    std::fs::write(
        &cfg_path,
        serve_toml(&work.path().join("data"), port, embedding),
    )?;

    let mut child = tokio::process::Command::new(bin)
        .args(["serve", "--config"])
        .arg(&cfg_path)
        .stderr(std::fs::File::create(&log_path)?)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("spawn 临时 serve（{} serve --config …）", bin.display()))?;

    let base =
        reqwest::Url::parse(&format!("http://127.0.0.1:{port}")).context("拼临时 serve 基地址")?;
    let backend = RestBackend {
        base,
        auth_token: None,
    };
    if let Err(e) = wait_ready(&backend).await {
        shutdown_child(&mut child).await;
        bail!(
            "临时 serve 未就绪：{e:#}\nserve.log 尾部：\n{}",
            log_tail(&log_path)
        );
    }
    let mode = match embedding {
        Some((_, m)) => format!("embedding({m})"),
        None => "bm25".to_string(),
    };
    let source = match origin {
        ReportOrigin::Synth { .. } => "synth",
        ReportOrigin::External { path } => path.as_str(),
    };
    let res = eval_body(&backend, dataset, source, ks, &mode, adopt).await;
    shutdown_child(&mut child).await;
    let mut report = res?;
    match origin {
        ReportOrigin::Synth { suite, seed } => {
            report.suite = suite.clone();
            report.seed = *seed;
        }
        ReportOrigin::External { .. } => {
            report.suite = "external".to_string();
            report.seed = 0;
        }
    }
    Ok(report)
}

// ---- 表格输出 ----

fn print_table(report: &EvalReport) {
    println!(
        "suite {} | seed {} | mode {} | queries {} | corpus {} | vectors {} | dataset {}",
        report.suite,
        report.seed,
        report.mode,
        report.queries,
        report.corpus,
        report.vectors,
        report.dataset.source
    );
    if report.vectors == 0 && report.mode != "bm25" {
        println!(
            "# 注意：embedding 态但向量行数为 0——嵌入端点可能未生效，改写子集读数无混合增益意义"
        );
    }
    // R-M19-6：跳过计数对表格读者可见（明细示例行在 stderr；JSON 走
    // dataset.skipped_queries）
    if report.dataset.skipped_queries > 0 {
        println!(
            "# 注意：{} 条查询被跳过（HTTP 400 查询语法类，不进指标分母；见 stderr 汇总行与 dataset.skipped_queries）",
            report.dataset.skipped_queries
        );
    }
    let kcols: Vec<String> = report.k.iter().map(|k| format!("R@{k}")).collect();
    let mut headers: Vec<&str> = vec!["SUBSET", "N"];
    headers.extend(kcols.iter().map(String::as_str));
    headers.push("MRR");
    let row_of = |name: &str, m: &SubsetMetrics| -> Vec<String> {
        let mut r = vec![name.to_string(), m.n.to_string()];
        for kr in &m.recall_by_k {
            r.push(format!("{:.3}", kr.recall));
        }
        r.push(format!("{:.3}", m.mrr));
        r
    };
    let rows = vec![
        row_of("lexical", &report.subsets.lexical),
        row_of("paraphrase", &report.subsets.paraphrase),
        row_of("all", &report.subsets.all),
    ];
    println!("{}", format_table(&headers, &rows));
    // M19 拆信号：n/a = 探针零命中（空命中 ≠ 越界泄漏，无从断言）；
    // synth 路径四槽轮转保证有命中，正常读数不会出现 n/a
    println!(
        "scope-prefix sanity: {} (probe hits: {})",
        scope_prefix_state(report.scope_prefix_ok, report.probe_hits),
        report.probe_hits
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suite_parsing_bounds_and_errors() {
        assert_eq!(parse_suite("synth-zh-10").unwrap(), 10);
        assert_eq!(parse_suite("synth-zh-100").unwrap(), 100);
        assert!(parse_suite("synth-zh-9").is_err(), "下界 10");
        assert!(parse_suite("synth-zh-1001").is_err(), "上界 1000");
        assert!(parse_suite("synth-en-10").is_err());
        assert!(parse_suite("bogus").is_err());
    }

    #[test]
    fn ks_normalized_dedup_sorted_and_clamped() {
        assert_eq!(normalize_ks(vec![20, 5, 5]).unwrap(), vec![5, 20]);
        assert_eq!(normalize_ks(vec![5]).unwrap(), vec![5]);
        assert!(normalize_ks(vec![]).is_err());
        assert!(normalize_ks(vec![0, 101]).is_err(), "越界值全滤后为空");
    }

    #[test]
    fn split_sizes_sum_exact() {
        assert_eq!(split_sizes(6, 2), vec![2, 2, 2]);
        assert_eq!(split_sizes(7, 2), vec![2, 2, 2, 1]);
        assert_eq!(split_sizes(1, 2), vec![1]);
        assert!(split_sizes(0, 2).is_empty());
    }

    #[test]
    fn dataset_deterministic_same_seed_and_differs_across_seeds() {
        let a = gen_dataset(10, 7);
        let b = gen_dataset(10, 7);
        let queries: Vec<_> = a.cases.iter().map(|c| c.query.clone()).collect();
        let bodies: Vec<_> = a.memories.iter().map(|m| m.body.clone()).collect();
        assert_eq!(
            b.cases.iter().map(|c| c.query.clone()).collect::<Vec<_>>(),
            queries,
            "同 seed 同查询"
        );
        assert_eq!(
            b.memories
                .iter()
                .map(|m| m.body.clone())
                .collect::<Vec<_>>(),
            bodies,
            "同 seed 同语料"
        );
        assert_eq!(
            b.cases.iter().map(|c| c.gold.clone()).collect::<Vec<_>>(),
            a.cases.iter().map(|c| c.gold.clone()).collect::<Vec<_>>(),
            "同 seed 同 gold"
        );
        let c = gen_dataset(10, 8);
        let bodies_c: Vec<_> = c.memories.iter().map(|m| m.body.clone()).collect();
        assert_ne!(bodies, bodies_c, "异 seed 填充句应不同（确定性 ≠ 常量）");
    }

    #[test]
    fn dataset_shape_and_mix_for_suite_10() {
        let d = gen_dataset(10, 42);
        assert_eq!(d.cases.len(), 10);
        // 3:2 配比：词法 6（3 簇 × 2 查询）、改写 4（2 簇 × 2 查询）
        assert_eq!(
            d.cases
                .iter()
                .filter(|c| c.subset == SUBSET_LEXICAL)
                .count(),
            6
        );
        assert_eq!(
            d.cases
                .iter()
                .filter(|c| c.subset == SUBSET_PARAPHRASE)
                .count(),
            4
        );
        // 语料：词法 3 簇 × 3 + 改写 2 簇 × 2 = 13
        assert_eq!(d.memories.len(), 13);
        // gold：词法 3 成员、改写 2 成员；gold 下标在界内
        for c in &d.cases {
            let expect = match c.subset.as_str() {
                SUBSET_LEXICAL => 3,
                _ => 2,
            };
            assert_eq!(c.gold.len(), expect, "{:?}", c.query);
            assert!(c.gold.iter().all(|&i| i < d.memories.len()));
        }
        // 词法簇：查询词出现在全部 gold 正文（词法命中构造）
        for c in d.cases.iter().filter(|c| c.subset == SUBSET_LEXICAL) {
            let kw = lex_kw_of(&c.query);
            for &g in &c.gold {
                assert!(d.memories[g].body.contains(&kw), "gold 须含关键词");
            }
        }
        // 改写簇：查询与 gold 正文零字符级关键词重叠的抽样铁证（模板对）
        for c in d.cases.iter().filter(|c| c.subset == SUBSET_PARAPHRASE) {
            let q = strip_para_query(&c.query);
            for &g in &c.gold {
                let doc = &d.memories[g].body;
                let tpl = PARA_TEMPLATES
                    .iter()
                    .find(|(qt, _)| *qt == q)
                    .expect("suite=10 走原模板");
                assert!(!doc.contains(tpl.0), "正文不得含查询表述原文");
            }
        }
    }

    /// 词法查询取关键词（qi=0 即本体；qi=1 「关于 X 的记录」剥壳）。
    fn lex_kw_of(q: &str) -> String {
        let parts: Vec<&str> = q.split_whitespace().collect();
        if parts.len() == 3 && parts[0] == "关于" && parts[2] == "的记录" {
            parts[1].to_string()
        } else {
            q.to_string()
        }
    }

    /// 改写查询剥「遇到」前缀 / 〔序号〕后缀（suite=10 无后缀）。
    fn strip_para_query(q: &str) -> String {
        let base = q.strip_prefix("遇到").unwrap_or(q);
        match base.find('〔') {
            Some(i) => base[..i].to_string(),
            None => base.to_string(),
        }
    }

    #[test]
    fn metrics_math_exact() {
        let mk = |subset: &str, gold: &[&str], ranked: &[&str]| ScoredCase {
            subset: subset.to_string(),
            gold: gold.iter().map(|s| s.to_string()).collect(),
            ranked: ranked.iter().map(|s| s.to_string()).collect(),
        };
        let cases = vec![
            // gold 3 中 2 于 top5（2/3）；首个 gold 名次 2 → 1/2
            mk("lexical", &["a", "b", "c"], &["x", "a", "y", "b", "z"]),
            // gold 全缺席 → recall 0 / MRR 0
            mk("lexical", &["a"], &["x", "y"]),
        ];
        let m = subset_metrics(&cases, &[5, 1]);
        assert_eq!(m.n, 2);
        let r5 = m.recall_by_k.iter().find(|r| r.k == 5).unwrap();
        assert!((r5.recall - (2.0 / 3.0 + 0.0) / 2.0).abs() < 1e-9);
        let r1 = m.recall_by_k.iter().find(|r| r.k == 1).unwrap();
        assert!((r1.recall - 0.0).abs() < 1e-9, "top1 无 gold");
        assert!((m.mrr - (0.5 + 0.0) / 2.0).abs() < 1e-9);
        // 空子集不 panic，读数 0
        let empty = subset_metrics(&[], &[5]);
        assert_eq!(empty.n, 0);
        assert_eq!(empty.mrr, 0.0);
    }

    #[test]
    fn serve_toml_shape_with_and_without_embedding() {
        use std::path::Path;
        let bare = serve_toml(Path::new("/tmp/x y/data"), 18420, None);
        assert!(bare.contains("bind = \"127.0.0.1:18420\""));
        assert!(bare.contains("backend = \"sqlite\""));
        assert!(!bare.contains("[llm.embedding]"), "缺省纯 BM25 态");
        let emb = serve_toml(
            Path::new("/tmp/d"),
            1,
            Some(("http://127.0.0.1:9999/v1", "bge-m3")),
        );
        assert!(emb.contains("[llm.embedding]"));
        assert!(emb.contains("base_url = \"http://127.0.0.1:9999/v1\""));
        assert!(emb.contains("model = \"bge-m3\""));
    }

    #[test]
    fn serve_toml_extra_env_escape_hatch() {
        use std::path::Path;
        // env 卫生（M12 文档批）：守卫捕获进入时的值，Drop 兜底还原——
        // 断言失败（panic 展开）同样不污染进程 env。本用例独占
        // LINGTAI_EVAL_EXTRA_TOML（serve_toml 只读此键）——R2 教训：
        // libtest 默认并行下同键双写是竞态，守卫 panic 语义用例
        // （env_restore_guard_survives_panic）因此改用独立探针键，
        // 后续新增用例对本键写与敏感读（读值参与断言）均不得
        // ——要读先接管守卫或改用探针键
        let _guard = EnvRestore::new("LINGTAI_EVAL_EXTRA_TOML");
        unsafe { std::env::set_var("LINGTAI_EVAL_EXTRA_TOML", "[search]\nrecency_weight = 0\n") };
        let s = serve_toml(Path::new("/tmp/d"), 2, None);
        assert!(
            s.contains("[search]\nrecency_weight = 0"),
            "env 段原样追加：{s}"
        );
        // 未设 → 不追加
        unsafe { std::env::remove_var("LINGTAI_EVAL_EXTRA_TOML") };
        let bare = serve_toml(Path::new("/tmp/d"), 3, None);
        assert_eq!(bare.matches("[search]").count(), 0);
        // 纯空白 → 不追加
        unsafe { std::env::set_var("LINGTAI_EVAL_EXTRA_TOML", "   ") };
        let blank = serve_toml(Path::new("/tmp/d"), 4, None);
        assert_eq!(blank.matches("[search]").count(), 0, "纯空白不追加");
    }

    /// 守卫的 panic 语义（M12）：用例中途断言炸掉（catch_unwind 模拟），
    /// Drop 仍把 env 还原到进入时的值——此前手工 restore 在 panic 路径
    /// 会丢先前值，污染同进程后续用例。**键无关**（测的是 EnvRestore
    /// 守卫本身，非 escape_hatch 语义）——R2 起：用独立探针键，不碰
    /// LINGTAI_EVAL_EXTRA_TOML（libtest 默认并行下同键双写竞态，
    /// 复审实测并行 20/20 败、串行 2/2 过）。
    #[test]
    fn env_restore_guard_survives_panic() {
        const KEY: &str = "LINGTAI_TEST_ENV_RESTORE_PROBE";
        let prev = std::env::var(KEY).ok();
        unsafe { std::env::set_var(KEY, "outside-value") };
        let boomed = std::panic::catch_unwind(|| {
            let _g = EnvRestore::new(KEY);
            unsafe { std::env::set_var(KEY, "in-test") };
            panic!("模拟断言失败");
        });
        assert!(boomed.is_err(), "内部应已 panic");
        assert_eq!(
            std::env::var(KEY).ok().as_deref(),
            Some("outside-value"),
            "panic 展开后 env 应还原到守卫捕获值"
        );
        // 还原进程进入本用例前的原值
        match prev {
            Some(s) => unsafe { std::env::set_var(KEY, s) },
            None => unsafe { std::env::remove_var(KEY) },
        }
    }

    /// env 键的 panic 安全还原守卫：`new` 捕获当前值，Drop 时恢复。
    /// （edition 2024 的 set_var/remove_var 需 unsafe——测试进程内独占键
    /// 上使用，见各用例注释。）
    struct EnvRestore {
        key: &'static str,
        prev: Option<String>,
    }

    impl EnvRestore {
        fn new(key: &'static str) -> Self {
            Self {
                key,
                prev: std::env::var(key).ok(),
            }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            match self.prev.clone() {
                Some(s) => unsafe { std::env::set_var(self.key, s) },
                None => unsafe { std::env::remove_var(self.key) },
            }
        }
    }

    #[test]
    fn para_templates_are_unique() {
        let qs: std::collections::HashSet<&str> = PARA_TEMPLATES.iter().map(|(q, _)| *q).collect();
        assert_eq!(qs.len(), PARA_TEMPLATES.len(), "模板查询侧须唯一");
        let lex: std::collections::HashSet<&str> = LEX_TOPICS.iter().copied().collect();
        assert_eq!(lex.len(), LEX_TOPICS.len(), "词法关键词须唯一");
    }

    #[test]
    fn adopt_args_parse_and_default_zero() {
        use clap::Parser;

        use crate::cli::args::{Cli, Command};
        // 缺省 0（零漂移：不注入 = 现行为）
        let cli = Cli::try_parse_from(["lingtai", "eval"]).unwrap();
        match cli.command {
            Command::Eval { adopt, .. } => assert_eq!(adopt, 0),
            other => panic!("应解析为 Eval，实际 {other:?}"),
        }
        // 显式 --adopt 3 → 3
        let cli = Cli::try_parse_from(["lingtai", "eval", "--adopt", "3"]).unwrap();
        match cli.command {
            Command::Eval { adopt, .. } => assert_eq!(adopt, 3),
            other => panic!("应解析为 Eval，实际 {other:?}"),
        }
        // 负值 / 非数值 / 缺值 → clap u32 拒绝
        assert!(Cli::try_parse_from(["lingtai", "eval", "--adopt", "-1"]).is_err());
        assert!(Cli::try_parse_from(["lingtai", "eval", "--adopt", "abc"]).is_err());
        assert!(Cli::try_parse_from(["lingtai", "eval", "--adopt"]).is_err());
    }

    #[test]
    fn adopt_injection_touches_gold_prefix_deterministically() {
        // suite=10：6 词法查询（gold 3 条）+ 4 改写查询（gold 2 条）
        let d = gen_dataset(10, 42);
        // n=0 → 零集（--adopt 缺省零漂移）
        assert!(adopt_targets(&d, 0).is_empty());
        // n=1 → 每查询 gold 首 1 条：恰 10 项 = 各查询 gold[0]（数据集固定顺序）
        let t1 = adopt_targets(&d, 1);
        assert_eq!(t1.len(), 10);
        assert_eq!(
            t1,
            d.cases.iter().map(|c| c.gold[0]).collect::<Vec<_>>(),
            "n=1 应取各查询 gold 首条"
        );
        // n=2 → 每查询贡献其 gold 前 2 条（全部查询 gold ≥ 2）：20 项，
        // 段落序 = 查询序（flat 展开保持数据集固定顺序）
        let t2 = adopt_targets(&d, 2);
        assert_eq!(t2.len(), 20);
        for (i, c) in d.cases.iter().enumerate() {
            assert_eq!(&t2[2 * i..2 * i + 2], &c.gold[..2], "查询 {i} 的 gold 前缀");
        }
        // gold 不足 n 条 → 取全部：n=5 时 6×3 + 4×2 = 26，下标在界内
        let t5 = adopt_targets(&d, 5);
        assert_eq!(t5.len(), 26);
        assert!(t5.iter().all(|&i| i < d.memories.len()));
        // 确定性：同输入两次调用恒等
        assert_eq!(adopt_targets(&d, 2), t2);
        assert_eq!(adopt_targets(&d, 5), t5);
    }

    // ---- 外部数据集加载器（M19 Task 1：--dataset-file → parse_dataset_file） ----

    /// 写临时 fixture 文件（唯一名），返回路径。
    fn fixture(dir: &tempfile::TempDir, name: &str, content: &str) -> std::path::PathBuf {
        let p = dir.path().join(name);
        std::fs::write(&p, content).unwrap();
        p
    }

    /// 解析 fixture 应失败，返回完整错误链文本（context: cause）。
    fn err_chain(dir: &tempfile::TempDir, name: &str, content: &str) -> String {
        let p = fixture(dir, name, content);
        let err = parse_dataset_file(&p).unwrap_err();
        format!("{err:#}")
    }

    /// 合法 fixture：title/tags/subset 可选字段缺省映射 + gold id → 语料
    /// 下标；同文件两次解析恒等（确定性）。
    #[test]
    fn dataset_file_loader_maps_legal_fixture() {
        let dir = tempfile::tempdir().unwrap();
        let legal = r#"{
          "memories": [
            {"id": "m1", "title": "Pool exhaustion", "body": "The backend connections often run out and requests queue up badly.", "tags": ["infra", "db"]},
            {"id": "m2", "body": "short diary"},
            {"id": "m3", "title": null, "body": "third body text"}
          ],
          "queries": [
            {"q": "connection pool exhausted", "gold": ["m1", "m3"], "subset": "hard"},
            {"q": "diary", "gold": ["m2"]}
          ]
        }"#;
        let p = fixture(&dir, "legal.json", legal);
        let expected = Dataset {
            memories: vec![
                MemSeed {
                    type_: "episodic",
                    title: Some("Pool exhaustion".to_string()),
                    body: "The backend connections often run out and requests queue up badly."
                        .to_string(),
                    tags: vec!["infra".to_string(), "db".to_string()],
                },
                MemSeed {
                    type_: "episodic",
                    title: None,
                    body: "short diary".to_string(),
                    tags: vec![],
                },
                MemSeed {
                    type_: "episodic",
                    title: None,
                    body: "third body text".to_string(),
                    tags: vec![],
                },
            ],
            cases: vec![
                CaseSeed {
                    query: "connection pool exhausted".to_string(),
                    subset: "hard".to_string(),
                    gold: vec![0, 2],
                },
                CaseSeed {
                    query: "diary".to_string(),
                    subset: "all".to_string(),
                    gold: vec![1],
                },
            ],
        };
        assert_eq!(parse_dataset_file(&p).unwrap(), expected);
        assert_eq!(
            parse_dataset_file(&p).unwrap(),
            expected,
            "同文件两次解析恒等"
        );
    }

    #[test]
    fn dataset_file_loader_rejects_duplicate_memory_ids() {
        let dir = tempfile::tempdir().unwrap();
        let msg = err_chain(
            &dir,
            "dup.json",
            r#"{"memories":[{"id":"m1","body":"a"},{"id":"m2","body":"b"},{"id":"m1","body":"c"}],
                "queries":[{"q":"x","gold":["m1"]}]}"#,
        );
        assert!(msg.contains("memories[2]"), "带重复处索引定位：{msg}");
        assert!(msg.contains("memories[0]"), "带首见索引定位：{msg}");
        assert!(msg.contains("m1"), "带重复 id：{msg}");
    }

    #[test]
    fn dataset_file_loader_rejects_dangling_gold() {
        let dir = tempfile::tempdir().unwrap();
        let msg = err_chain(
            &dir,
            "dangling.json",
            r#"{"memories":[{"id":"m1","body":"a"}],
                "queries":[{"q":"x","gold":["m1"]},{"q":"y","gold":["m9","m1"]}]}"#,
        );
        assert!(msg.contains("queries[1]"), "带查询索引定位：{msg}");
        assert!(msg.contains("m9"), "带悬空 id：{msg}");
        // gold 内重复引用同一 id 同样确定性报错
        let msg = err_chain(
            &dir,
            "dup-gold.json",
            r#"{"memories":[{"id":"m1","body":"a"}],
                "queries":[{"q":"x","gold":["m1","m1"]}]}"#,
        );
        assert!(msg.contains("queries[0].gold"), "gold 内重复引用：{msg}");
    }

    #[test]
    fn dataset_file_loader_rejects_bad_json_with_position() {
        let dir = tempfile::tempdir().unwrap();
        // 截断 JSON → serde 带行列位置
        let msg = err_chain(
            &dir,
            "trunc.json",
            r#"{"memories": [{"id": "a", "body": "x"}"#,
        );
        assert!(msg.contains("line"), "带行定位：{msg}");
        assert!(msg.contains("column"), "带列定位：{msg}");
        // 完全非法
        let msg = err_chain(&dir, "garbage.json", "not json at all");
        assert!(msg.contains("line 1"), "带行定位：{msg}");
        // 文件不存在 → 读取失败带路径
        let err = parse_dataset_file(std::path::Path::new("/nonexistent/lingtai-eval-ds.json"))
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("/nonexistent/lingtai-eval-ds.json"),
            "带路径：{msg}"
        );
    }

    #[test]
    fn dataset_file_loader_rejects_missing_required_fields() {
        let dir = tempfile::tempdir().unwrap();
        // memory 缺 body / 缺 id → serde 必填字段错误
        let msg = err_chain(
            &dir,
            "no-body.json",
            r#"{"memories":[{"id":"m1"}],"queries":[{"q":"x","gold":["m1"]}]}"#,
        );
        assert!(msg.contains("missing field `body`"), "缺 body：{msg}");
        let msg = err_chain(
            &dir,
            "no-id.json",
            r#"{"memories":[{"body":"b"}],"queries":[{"q":"x","gold":[]}]}"#,
        );
        assert!(msg.contains("missing field `id`"), "缺 id：{msg}");
        // 顶层缺 queries 键 → serde 报缺字段（位置 = 对象收尾）
        let msg = err_chain(
            &dir,
            "no-queries.json",
            r#"{"memories":[{"id":"m1","body":"b"}]}"#,
        );
        assert!(msg.contains("missing field `queries`"), "缺 queries：{msg}");
        // gold 键缺失 → 必填
        let msg = err_chain(
            &dir,
            "no-gold.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"x"}]}"#,
        );
        assert!(msg.contains("missing field `gold`"), "缺 gold：{msg}");
    }

    /// 退化取值（空数组 / 空白串）逐项确定性报错——空 gold 会使 recall
    /// 分母为 0（NaN 毒化均值），空 memories/queries 无评测意义。
    #[test]
    fn dataset_file_loader_rejects_degenerate_values() {
        let dir = tempfile::tempdir().unwrap();
        let msg = err_chain(
            &dir,
            "empty-mem.json",
            r#"{"memories":[],"queries":[{"q":"x","gold":["m1"]}]}"#,
        );
        assert!(msg.contains("memories"), "空 memories：{msg}");
        let msg = err_chain(
            &dir,
            "empty-q.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[]}"#,
        );
        assert!(msg.contains("queries"), "空 queries：{msg}");
        let msg = err_chain(
            &dir,
            "empty-gold.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"x","gold":[]}]}"#,
        );
        assert!(msg.contains("queries[0].gold"), "空 gold：{msg}");
        // 空白 id / 空白 body / 空白 q / 空串 subset
        let msg = err_chain(
            &dir,
            "blank-id.json",
            r#"{"memories":[{"id":"  ","body":"b"}],"queries":[{"q":"x","gold":[" "]}]}"#,
        );
        assert!(msg.contains("memories[0].id"), "空白 id：{msg}");
        let msg = err_chain(
            &dir,
            "blank-body.json",
            r#"{"memories":[{"id":"m1","body":"  "}],"queries":[{"q":"x","gold":["m1"]}]}"#,
        );
        assert!(msg.contains("memories[0].body"), "空白 body：{msg}");
        let msg = err_chain(
            &dir,
            "blank-q.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"","gold":["m1"]}]}"#,
        );
        assert!(msg.contains("queries[0].q"), "空白 q：{msg}");
        let msg = err_chain(
            &dir,
            "blank-subset.json",
            r#"{"memories":[{"id":"m1","body":"b"}],"queries":[{"q":"x","gold":["m1"],"subset":""}]}"#,
        );
        assert!(msg.contains("queries[0].subset"), "空串 subset：{msg}");
    }

    // ---- M19 Task 2：公开基准 fixture（转换脚本输出的最小形态） ----

    /// 内嵌 fixture：`examples/convert_bench.rs`（LOCOMO 形态）输出的最小
    /// 样本——2 会话 × 3 轮 = 6 memory、4 query（multi-hop 跨会话 gold ×2 +
    /// 单会话 gold ×2，subset = LOCOMO category 名）。**英文且查询词仅在
    /// gold 正文出现**（小写逐字）：纯 BM25 下 top-k 恒为 gold（含 gold 的
    /// 文档必被 OR 词项命中、其余文档零词项命中不进结果），recall/MRR 可
    /// 精确断言（索引 jieba 分词无 LowerCaser——大小写敏感，查询词全取
    /// 正文中小写形态）。
    const BENCH_DATASET_FIXTURE: &str = r#"{
      "memories": [
        {"id": "conv-42-s1-t1", "body": "[2:00 pm on 3 March, 2024] Janet: I finally finished the stained glass lampshade for the community art fair.", "tags": ["locomo", "session-1"]},
        {"id": "conv-42-s1-t2", "body": "[2:00 pm on 3 March, 2024] Peter: Congratulations! The greenhouse tomatoes are ripening early this spring.", "tags": ["locomo", "session-1"]},
        {"id": "conv-42-s1-t3", "body": "[2:00 pm on 3 March, 2024] Janet: The pottery class at the kiln studio starts Thursday evening.", "tags": ["locomo", "session-1"]},
        {"id": "conv-42-s2-t1", "body": "[10:00 am on 20 April, 2024] Peter: We won the regatta! The sailing club trophy is ours.", "tags": ["locomo", "session-2"]},
        {"id": "conv-42-s2-t2", "body": "[10:00 am on 20 April, 2024] Janet: Remember the stained glass lampshade? It sold at the art fair for ninety dollars.", "tags": ["locomo", "session-2"]},
        {"id": "conv-42-s2-t3", "body": "[10:00 am on 20 April, 2024] Peter: The greenhouse tomatoes won first prize at the county show.", "tags": ["locomo", "session-2"]}
      ],
      "queries": [
        {"q": "stained glass lampshade", "gold": ["conv-42-s1-t1", "conv-42-s2-t2"], "subset": "multi-hop"},
        {"q": "pottery class kiln", "gold": ["conv-42-s1-t3"], "subset": "cat2"},
        {"q": "sailing regatta trophy", "gold": ["conv-42-s2-t1"], "subset": "cat3"},
        {"q": "greenhouse tomatoes", "gold": ["conv-42-s1-t2", "conv-42-s2-t3"], "subset": "multi-hop"}
      ]
    }"#;

    /// fixture 文件 → loader：形态与映射（跨会话 gold 下标 / subset 透传 /
    /// tags 透传），为 e2e 用例的前置断言。
    #[test]
    fn bench_fixture_maps_through_dataset_loader() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(&dir, "bench-fixture.json", BENCH_DATASET_FIXTURE);
        let d = parse_dataset_file(&p).unwrap();
        assert_eq!(d.memories.len(), 6);
        assert_eq!(d.cases.len(), 4);
        // id 形态（转换脚本 <conv>-s<session>-t<turn>）+ tags 透传
        assert_eq!(d.memories[0].tags, vec!["locomo", "session-1"]);
        assert!(
            d.memories[0]
                .body
                .starts_with("[2:00 pm on 3 March, 2024] Janet:")
        );
        // 跨会话 gold：q1 = m0（session 1）+ m4（session 2）；q4 = m1 + m5
        assert_eq!(d.cases[0].gold, vec![0, 4], "跨会话 gold（multi-hop）");
        assert_eq!(d.cases[3].gold, vec![1, 5], "跨会话 gold（multi-hop）");
        // 单会话 gold
        assert_eq!(d.cases[1].gold, vec![2]);
        assert_eq!(d.cases[2].gold, vec![3]);
        // subset 透传（LOCOMO category 名；非 lexical/paraphrase 名仅计入 all）
        let subsets: Vec<&str> = d.cases.iter().map(|c| c.subset.as_str()).collect();
        assert_eq!(subsets, vec!["multi-hop", "cat2", "cat3", "multi-hop"]);
    }

    /// 单元测试内定位真 CLI 二进制：`current_exe` 是测试壳
    /// （target/{debug,release}/deps/lingtai-<hash>），真二进制在其上级
    /// 目录（cargo 布局；`CARGO_BIN_EXE_*` 仅集成测试可见）。不存在 =
    /// 以完整 `cargo test -p lingtai-cli` 跑（集成测试目标连带构建真二进制）。
    fn cli_exe() -> std::path::PathBuf {
        let exe = std::env::current_exe().expect("current_exe");
        let bin = exe
            .parent()
            .and_then(std::path::Path::parent)
            .expect("测试壳位于 deps/ 下两级")
            .join("lingtai");
        assert!(
            bin.exists(),
            "未找到真 CLI 二进制 {}（用完整 cargo test -p lingtai-cli 跑，勿 --bin 缩围）",
            bin.display()
        );
        bin
    }

    // ---- M19 Task 3：sanity 拆信号 + dataset 溯源块 ----

    /// scope-prefix 探针判定拆信号（M19）：断言语义收敛为「有命中时无
    /// 越界」；synth 路径（require_nonempty）保持非空断言（四槽轮转
    /// 保证 team 槽有成员）；外部路径空命中不再误报 FAIL（n/a 信息位
    /// 由 probe_hits=0 表达）。
    #[test]
    fn scope_probe_verdict_split_signal() {
        // synth 语义（require_nonempty）：空命中 = FAIL（回归面）
        assert_eq!(scope_probe_verdict(true, &[]), (false, 0));
        // synth：有命中且全落 team 子树 → OK
        assert_eq!(
            scope_probe_verdict(true, &["team:eng", "team:qa"]),
            (true, 2)
        );
        // 越界命中两路径同判 FAIL（有命中时无越界是共同下限）
        assert_eq!(
            scope_probe_verdict(true, &["team:eng", "personal:x"]),
            (false, 2)
        );
        // 外部语义：空命中 ≠ 越界泄漏 → 不 FAIL，probe_hits=0 记信息
        assert_eq!(scope_probe_verdict(false, &[]), (true, 0));
        // 外部：有命中无越界 → OK
        assert_eq!(scope_probe_verdict(false, &["team:eng"]), (true, 1));
        // 外部：越界 → FAIL
        assert_eq!(scope_probe_verdict(false, &["personal:x"]), (false, 1));
    }

    /// 展示态三值：FAIL（判定败）> n/a（空命中，无可断言的越界）
    /// > OK（有命中且全落 team 子树）。
    #[test]
    fn scope_prefix_state_three_way_display() {
        assert_eq!(scope_prefix_state(false, 0), "FAIL");
        assert_eq!(scope_prefix_state(false, 3), "FAIL");
        assert_eq!(scope_prefix_state(true, 0), "n/a");
        assert_eq!(scope_prefix_state(true, 2), "OK");
    }

    /// dataset.subsets = 实际出现的子集名（首见序去重，确定性）。
    #[test]
    fn dataset_subsets_first_occurrence_dedup() {
        // synth：词法簇在前改写簇在后 → 恒 [lexical, paraphrase]
        let d = gen_dataset(10, 42);
        assert_eq!(subset_names(&d), vec!["lexical", "paraphrase"]);
        // 外部形态：自定义子集首见序，重复名不再现，缺省 all 兜底
        let ext = Dataset {
            memories: vec![MemSeed {
                type_: "episodic",
                title: None,
                body: "b".to_string(),
                tags: vec![],
            }],
            cases: vec![
                CaseSeed {
                    query: "q1".to_string(),
                    subset: "multi-hop".to_string(),
                    gold: vec![0],
                },
                CaseSeed {
                    query: "q2".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![0],
                },
                CaseSeed {
                    query: "q3".to_string(),
                    subset: "multi-hop".to_string(),
                    gold: vec![0],
                },
                CaseSeed {
                    query: "q4".to_string(),
                    subset: "all".to_string(),
                    gold: vec![0],
                },
            ],
        };
        assert_eq!(subset_names(&ext), vec!["multi-hop", "cat2", "all"]);
    }

    /// 端到端（M19 Task 2）：fixture 文件 → parse_dataset_file → 临时
    /// serve 种入 → recall 计算通路 → 英文 BM25 命中。查询词仅在 gold
    /// 正文出现 ⇒ 纯 BM25 下结果集恰为 gold 集：all recall@3 = 1.0、
    /// recall@1 = (0.5+1+1+0.5)/4 = 0.75、MRR = 1.0（top1 恒 gold）。
    #[test]
    fn bench_fixture_end_to_end_temp_serve_bm25_hits() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(&dir, "bench-fixture.json", BENCH_DATASET_FIXTURE);
        let dataset = parse_dataset_file(&p).unwrap();
        let label = p.display().to_string();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(run_eval_with_bin(
                &cli_exe(),
                &dataset,
                &ReportOrigin::External {
                    path: label.clone(),
                },
                &[1, 3],
                None,
                0,
            ))
            .unwrap();
        // M19 正式化：外部路径 suite 置 "external"（回归 synth 语义——
        // suite 是 synth 套件名）、seed 置 0；文件路径收编进 dataset.source
        assert_eq!(report.suite, "external", "外部数据集 suite 占位");
        assert_eq!(report.seed, 0, "外部数据集不适用 seed");
        assert_eq!(report.dataset.source, label, "dataset.source = 文件路径");
        assert_eq!(report.dataset.memories, 6);
        assert_eq!(report.dataset.queries, 4);
        assert_eq!(
            report.dataset.subsets,
            vec![
                "multi-hop".to_string(),
                "cat2".to_string(),
                "cat3".to_string()
            ],
            "subsets = 实际出现的子集名（首见序去重）"
        );
        assert_eq!(report.mode, "bm25");
        assert_eq!(report.corpus, 6);
        assert_eq!(report.queries, 4);
        assert_eq!(report.vectors, 0);
        // 非法子集名（multi-hop/cat2/cat3）不计入 lexical/paraphrase，仅 all
        assert_eq!(report.subsets.lexical.n, 0);
        assert_eq!(report.subsets.paraphrase.n, 0);
        assert_eq!(report.subsets.all.n, 4);
        let r1 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 1)
            .unwrap();
        assert!(
            (r1.recall - 0.75).abs() < 1e-9,
            "recall@1（实际 {}）",
            r1.recall
        );
        let r3 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 3)
            .unwrap();
        assert!(
            (r3.recall - 1.0).abs() < 1e-9,
            "英文 BM25 应全命中（实际 {}）",
            r3.recall
        );
        assert!(
            (report.subsets.all.mrr - 1.0).abs() < 1e-9,
            "top1 恒 gold（实际 {}）",
            report.subsets.all.mrr
        );
        assert!(
            report.scope_prefix_ok,
            "team:* 前缀顺带断言（有命中无越界）"
        );
        assert_eq!(
            report.probe_hits, 2,
            "探针 = 首条查询，gold 恰落 team 槽 ×2"
        );
        // R-M19-6 零漂移面：无冒号语法类查询 → 零跳过
        assert_eq!(report.dataset.skipped_queries, 0);
    }

    // ---- M19 final review R-M19-6：单查询 400 skip+计数 ----

    /// 汇总行格式：计数 + 首条示例按 char 截断（多字节问句不 panic）。
    #[test]
    fn skip_summary_line_format_and_truncation() {
        let line = skip_summary_line(3, "What is the standup time at 10:30?");
        assert_eq!(
            line,
            "skipped 3 queries (HTTP 400, syntax-class; e.g. \"What is the standup time at 10:30?\")"
        );
        // 超长示例截断到 60 chars + 省略号（char 边界——中文多字节安全）
        let line = skip_summary_line(1, &"问题".repeat(80));
        let shown = line
            .split("e.g. \"")
            .nth(1)
            .and_then(|s| s.strip_suffix("\")"))
            .expect("汇总行形状");
        assert_eq!(shown.chars().count(), 61, "60 chars + 省略号");
        assert!(shown.ends_with('…'));
        assert!(line.starts_with("skipped 1 queries (HTTP 400, syntax-class;"));
    }

    /// 单查询 400 降级（R-M19-6 终审裁定，终审实测复现的形态）：自然
    /// 英语问句含 `10:30` 时 tantivy QueryParser 按 `字段:值` 解析 →
    /// `GET /api/search` 400。裁定落 **skip+计数** 而非纯文档——单查询
    /// 400 不再整体退出（修复前 eval_body 无部分报告硬中断），与转换器
    /// 「不造假」哲学同构；仅 400 降级（连接错/5xx 仍硬失败——降级面
    /// 最小）。冒号问句放**首位**，顺带覆盖探针选择：探针须退用首条
    /// **未跳过**查询（400 重放必再 400，否则误报 FAIL）。
    ///
    /// 英文 BM25 确定性沿用 bench fixture 口径：查询词仅在 gold 正文
    /// 出现（小写逐字）→ 未跳过查询 top-k 恒为 gold，recall/MRR 可
    /// 精确断言（1.0）。
    const COLON_TIME_FIXTURE: &str = r#"{
      "memories": [
        {"id": "conv-9-s1-t1", "body": "[9:00 am on 5 May, 2024] Ada: the sourdough starter finally doubled overnight.", "tags": ["locomo", "session-1"]},
        {"id": "conv-9-s1-t2", "body": "[9:00 am on 5 May, 2024] Ben: the harbor ferry departed late because of fog.", "tags": ["locomo", "session-1"]},
        {"id": "conv-9-s1-t3", "body": "[9:00 am on 5 May, 2024] Ada: the balcony tomatoes need watering every morning.", "tags": ["locomo", "session-1"]}
      ],
      "queries": [
        {"q": "What time did the ferry leave at 10:30 in the morning", "gold": ["conv-9-s1-t2"]},
        {"q": "sourdough starter", "gold": ["conv-9-s1-t1"]},
        {"q": "balcony tomatoes", "gold": ["conv-9-s1-t3"]}
      ]
    }"#;

    /// e2e：含冒号时间问句的 fixture → eval 完整跑完 + skipped_queries=1
    /// + 其余查询指标正常（跳过项不进 recall/MRR 分母）。
    #[test]
    fn colon_time_query_skipped_with_counter_rest_scored() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(&dir, "colon-time.json", COLON_TIME_FIXTURE);
        let dataset = parse_dataset_file(&p).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        // 修复前：首条查询 400 → run_eval 整体 Err（无部分报告）。
        // 修复后：完整跑完，报告可断言。
        let report = rt
            .block_on(run_eval_with_bin(
                &cli_exe(),
                &dataset,
                &ReportOrigin::External {
                    path: p.display().to_string(),
                },
                &[1, 3],
                None,
                0,
            ))
            .unwrap();
        // skip+计数：恰 1 条（首条冒号问句），queries 口径仍为数据集总数
        assert_eq!(report.dataset.skipped_queries, 1);
        assert_eq!(report.queries, 3, "queries = 数据集总数（含跳过）");
        assert_eq!(report.dataset.queries, 3);
        // 跳过项不进分母：all.n = 2（q2/q3 照常打分），非 3
        assert_eq!(report.subsets.all.n, 2, "跳过项不进 recall/MRR 分母");
        // 其余查询指标正常：查询词仅在 gold 正文 → top1 恒 gold
        let r1 = report
            .subsets
            .all
            .recall_by_k
            .iter()
            .find(|r| r.k == 1)
            .unwrap();
        assert!((r1.recall - 1.0).abs() < 1e-9, "实际 {}", r1.recall);
        assert!(
            (report.subsets.all.mrr - 1.0).abs() < 1e-9,
            "实际 {}",
            report.subsets.all.mrr
        );
        // 探针退用首条未跳过查询（q2 "sourdough starter"，gold 落
        // team:eng 槽）——冒号问句不再把探针打成误报 FAIL
        assert!(report.scope_prefix_ok, "探针应跳过 400 查询仍取到正常读数");
        assert!(report.probe_hits >= 1, "探针在未跳过查询上应有命中");
    }
}
