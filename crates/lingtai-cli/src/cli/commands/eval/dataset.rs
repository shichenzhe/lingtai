//! 合成套件生成（synth-zh-N：词法/改写双簇、确定性 Rng、四槽
//! scope 轮转）与外部数据集装载（wire schema 校验、三格式分派）。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::eval_datasets;
use super::turn_session_key;
use crate::cli::args::EvalDatasetFormat;

/// 跨 scope 播种槽（personal/team 混合，成员全局四槽轮转——保证每簇
/// 至少各落一个 team / personal scope，前缀顺带断言有料）。
pub(super) const SCOPES: [&str; 4] = ["team:eng", "personal:eval", "team:qa", "personal:beta"];

/// 子集名（synth 生成器与外部数据集共用同一命名空间）：报告的
/// lexical / paraphrase 分列按子集名匹配，其余名仅计入 all；外部数据集
/// 的 subset 字段缺省 [`SUBSET_DEFAULT`]（单子集）。
pub(super) const SUBSET_LEXICAL: &str = "lexical";

pub(super) const SUBSET_PARAPHRASE: &str = "paraphrase";

/// M58 起开 `pub(crate)`：eval_datasets 终映射的 subset 缺省与装载器
/// 共用同一哨兵（单一定义点，语义零改动）。
pub(crate) const SUBSET_DEFAULT: &str = "all";

/// 词法簇独占关键词池（≥ suite 上限 1000 所需簇数；耗尽后带序号后缀保唯一）。
pub(super) const LEX_TOPICS: &[&str] = &[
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
pub(super) const PARA_TEMPLATES: &[(&str, &str)] = &[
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

/// `synth-zh-<N>` 解析：N = 查询数，10..=1000（下限保证两子集均有簇，
/// 上限防误输巨值跑爆）。
pub(super) fn parse_suite(suite: &str) -> Result<usize> {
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

/// k 列表归一：去重升序，越界值（1..=1000 外）**滤除**（非钳制——越界 k
/// 丢弃不折边界），全滤空则报错。上限 1000：深召回读数（R@200+）与宽
/// QA 上下文臂（--k 抬检索 limit）需要（serve 检索面 limit 无上限钳）。
pub(super) fn normalize_ks(ks: Vec<usize>) -> Result<Vec<usize>> {
    if ks.is_empty() {
        bail!("--k 至少给一个值");
    }
    let mut ks = ks;
    ks.retain(|&k| (1..=1000).contains(&k));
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
/// 过滤，type 对指标惰性）。M58：可见性开 `pub(crate)` 供 eval_datasets
/// 终映射构造（字段语义零改动）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MemSeed {
    pub(crate) type_: &'static str,
    pub(crate) title: Option<String>,
    pub(crate) body: String,
    /// 标签（synth 恒空；外部数据集透传 "tags?" 字段，缺省空）
    pub(crate) tags: Vec<String>,
}

/// 一条评测查询（gold = 语料下标集；synth 路径由生成器构造——
/// R-M11-5，外部数据集由 loader 从 memory id 映射）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CaseSeed {
    pub(crate) query: String,
    /// 子集名：synth 恒 [`SUBSET_LEXICAL`]/[`SUBSET_PARAPHRASE`]；外部
    /// 数据集取 "subset?" 字段（缺省 [`SUBSET_DEFAULT`]）。
    pub(crate) subset: String,
    pub(crate) gold: Vec<usize>,
    /// 参考答案（M29 --qa-judge 判分锚）：外部数据集 "answer?" 字段
    /// 透传（convert_bench 已产，整数形态归一为字符串）；synth 恒 None
    /// （有效 answer 为 0 → 旗标开整体报错；外部部分缺失 → 按查询
    /// skip，见 [`qa_answer_of`]）。
    pub(crate) answer: Option<String>,
}

/// 数据集：语料 + 查询（synth 同 `(n, seed)` 逐字节确定；外部数据集同
/// 文件逐字节确定——加载即校验，非法数据不进管线）。`pub(crate)` 仅为
/// 匹配 [`parse_dataset_file`] 的可见性；M58 起字段一并开 `pub(crate)`
/// （eval_datasets 终映射构造——字段语义零改动）。
/// M91 T7 增 [`Dataset::turns`]（`--sow pipeline` 切段事实源；memory
/// 播种路径不消费——synth 恒空表，现行行为零漂移）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dataset {
    pub(crate) memories: Vec<MemSeed>,
    pub(crate) cases: Vec<CaseSeed>,
    /// 轮级 origin 侧车（与 `memories` 平行；**短于语料时尾部按缺省**：
    /// at None / 会话键 "eval"——synth 恒空表，[`qa_context`] 的 dates
    /// 短切片同款容错先例）。外部装载时填：`at` = 原始事件时间串
    /// （convert 透传 / wire `at?` 键），`key` = id 结构剥 `-sN-tM`
    /// 两段后缀的会话键（[`turn_session_key`]——LoCoMo 会话样本 /
    /// LME 实例各自成键，对齐生产 ingest「一会话一 session_key」，
    /// 会话级重排机制在评测臂上可测的前提）。
    pub(crate) turns: Vec<TurnSeed>,
}

/// [`Dataset::turns`] 元素（M91 T7）：一轮的切段 origin。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnSeed {
    /// 原始事件时间串（RFC3339 / 无时区日期时间 / 日期 / LME 斜杠形态
    /// `YYYY/MM/DD (Mon) HH:MM` 四态，eval 侧 [`parse_eval_ts`] 归一
    /// 解析；缺失 = 合成时序）。
    pub(crate) at: Option<String>,
    /// 会话键（切段分组 + 段 session_id 前缀）。
    pub(crate) key: String,
}

/// 数据集中实际出现的子集名（首见序去重——同数据集恒同列表，确定
/// 性）：synth 恒 `[lexical, paraphrase]`；外部数据集为其 subset 字段的
/// 实际取值序（缺省 all）。
pub(super) fn subset_names(dataset: &Dataset) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    dataset
        .cases
        .iter()
        .filter(|c| seen.insert(c.subset.as_str()))
        .map(|c| c.subset.clone())
        .collect()
}

/// n 项按每桶至多 `per` 个分桶（桶大小和恰为 n，各桶 1..=per）。
pub(super) fn split_sizes(n: usize, per: usize) -> Vec<usize> {
    let mut sizes = vec![per; n / per];
    if n % per > 0 {
        sizes.push(n % per);
    }
    sizes
}

/// 采纳注入目标（M17 `--adopt N`）：每查询 gold 集前 n 条（gold 是语料
/// 下标，取数据集既有固定顺序；n=0 → 空集）。确定性：同输入恒同输出；
/// 注入时经 `ids[i]` 映射成播种后的真实记忆 id 再逐条 GET。
pub(super) fn adopt_targets(dataset: &Dataset, n: usize) -> Vec<usize> {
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
pub(super) fn gen_dataset(n: usize, seed: u64) -> Dataset {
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
                answer: None,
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
                answer: None,
            });
        }
    }
    Dataset {
        // synth 无轮 origin（无对话轮 ts / 无会话结构）——空表即「全兜底」
        turns: Vec::new(),
        memories,
        cases,
    }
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
    /// 轮级事件时间原串（M91 T7，`--sow pipeline` 消费；convert 产物经
    /// convert_bench 落盘的 `at?` 键回读）。缺键 = None（memory 播种
    /// 路径不消费，零漂移）。
    #[serde(default)]
    at: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct QueryEntry {
    q: String,
    gold: Vec<String>,
    #[serde(default)]
    subset: Option<String>,
    /// 参考答案（M29 --qa-judge 判分锚；可选向后兼容——缺键 = 无 QA 读数）
    #[serde(default)]
    answer: Option<String>,
}

/// 解析外部数据集文件（纯函数）：`{"memories":[{"id","title?","body",
/// "tags?"}],"queries":[{"q","gold":[id],"subset"?,"answer"?}]}`。确定性校验（同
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
    // M91 T7：轮级 origin 旁路（at 原串 + id 结构会话键；MemSeed 不动——
    // memory 播种路径零感知）
    let turns: Vec<TurnSeed> = file
        .memories
        .iter()
        .map(|m| TurnSeed {
            at: m.at.clone(),
            key: turn_session_key(&m.id),
        })
        .collect();

    let mut cases: Vec<CaseSeed> = Vec::with_capacity(file.queries.len());
    for (
        i,
        QueryEntry {
            q,
            gold,
            subset,
            answer,
        },
    ) in file.queries.into_iter().enumerate()
    {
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
            answer,
        });
    }
    Ok(Dataset {
        turns,
        memories,
        cases,
    })
}

/// M58 `--dataset-format` 装载分派（纯函数，供测试直锁）：Auto = 读文件
/// 为 serde_json::Value → [`eval_datasets::detect_dataset_format`] 按特征
/// 探测 → 按探测产物装载；显式格式直接装载（与文件实况不符时由转换器
/// 解析失败路径确定性报错——文案自带数据源指引）。返回 `(Dataset,
/// 格式串)`——格式串（"lingtai"/"locomo"/"longmemeval"）进报告
/// `dataset.format` 溯源键。探测与装载各读一次文件（小文件面，保
/// detect/load 单一职责零改动）。
pub(super) fn load_external_dataset(
    path: &Path,
    format: EvalDatasetFormat,
) -> Result<(Dataset, String)> {
    let fmt = match format {
        EvalDatasetFormat::Auto => {
            let raw = std::fs::read_to_string(path)
                .with_context(|| format!("读取数据集文件失败：{}", path.display()))?;
            let v: serde_json::Value = serde_json::from_str(&raw)
                .with_context(|| format!("解析数据集文件失败（{}）", path.display()))?;
            eval_datasets::detect_dataset_format(&v)?
        }
        f => f.into(),
    };
    let label = fmt.as_str().to_string();
    Ok((eval_datasets::load_dataset_file(path, fmt)?, label))
}

// ---- 指标（recall@k / MRR，两子集分列） ----
