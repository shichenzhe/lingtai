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
//!
//! M28（eval 提速）：①播种/异质化并发化（窗口 [`EVAL_CONCURRENCY`]，
//! ids 按请求序归位，打分循环保持串行——recency 回写时序是可比性前提）；
//! ②`--data-dir <PATH>` 预热库跨臂复用（seed-map 指纹判定，复用跳过
//! 播种/adopt/异质化三段——时间戳与 confidence 旋钮面不容重放；空库
//! 守卫拦崩溃残留）；③`--warmup-secs N` 边集收敛等待（`GET /api/graph`
//! 轮询，scope 与样本播种槽位对齐，见 [`warmup_converge`]）。
//!
//! M29（QA-judge 评测层）：`--qa-judge` 在检索打分之上加 LLM-as-judge
//! 读数（QA 上下文窗）：每查询检索 top-[`QA_CONTEXT_TOP`] 命中
//! 拼上下文 → chat 生成答案 → judge 严格输出 0/1 打分 → 报告 `qa_judge`
//! 块（score/n/judge_parse_fail/judge_model）。QA 链嵌在既有逐查询循环
//! 内（串行保持）；两类查询不进 QA 分母：HTTP 400 skip 与缺 answer
//! （LOCOMO 444 条 adversarial 类数据本性——按查询跳过 + stderr 计数，
//! 检索打分照常；**有效 answer 为 0** 才整体报错，见 [`ensure_qa_answers`]）。
//! chat 端点与 serve 同源：解析 [`LINGTAI_EVAL_EXTRA_TOML`] 字符串的
//! `[llm.chat]` 段（[`qa_chat_cfg`]；旗标开而 env/段缺失 → 明确报错）。
//! 旗标关 = 报告逐字节零漂移（键不出现）。数据集侧：queries 可带
//! `"answer"` 键（convert_bench 已透传 LOCOMO answer——含整数形态归一；
//! synth 套件无 answer）。
//!
//! M33（temporal 实验基建）：两件 temporal 读数面。①`--qa-context-date`
//!（缺省关 = 零漂移）：生成上下文每条检索命中前缀 `[YYYY-MM-DD] `——
//! M35 Task 1 起日期源 = **事件时间**：顺命中 sources 首个 `lt:t:` 指针
//! 经被测 serve 的 M31 REST 端点回溯 transcript `at` 的日期面（回溯同走
//! serve——与检索同源同 base 同鉴权，见 [`hit_event_dates`]；无指针 /
//! 回溯 missing / owner 反解失败 → 该条无前缀不猜日期 + stderr 一行
//! 计数 [`qa_context_date_skip_line`]——M33 判负根因即事件时间与
//! modified_at 行回写时间的两层错位）。②报告 `qa_judge.by_subset`
//! 按 subset 分层（LOCOMO 转换的 cat2 = temporal 类单列；无 subset 查询
//! 不进桶，见 [`SUBSET_DEFAULT`] 哨兵语义）——**R-M33-5：随 --qa-judge
//! 恒出**（qa 开即填，报告面 additive 键——base/rerank 臂无日期前缀也
//! 拿得到分层对照；两读数面解耦，日期前缀独归本旗标控；qa 关 =
//! qa_judge 键整体不出，by_subset 随之缺席）。
//!
//! M36（A3 分层检索路由终局证据实验）：`--qa-bootstrap-context`
//!（缺省关 = 零漂移——零新增 REST 调用、报告零新键）模拟 A3-1 消费层
//! 约定「会话启动先读高层，需要过程细节再全类型检索」：QA 链每查询在
//! 主检索后追加两路 type 过滤检索（`type=user` top-3 + `type=semantic`
//! top-3，同一查询文本，见 [`bootstrap_context_hits`]），按 id 去重后
//! **前置**于主路命中（[`merge_bootstrap_hits`]）——合并窗口进
//! [`qa_context`] 与 [`hit_event_dates`]（两者内部 take([`QA_CONTEXT_TOP`])
//! 取前 5：前置路挤占主路 top-5 是分层调用的真实效果，语义本意）；
//! 检索打分（r@k/MRR）走主路 hits 不动（生成侧实验面，与 M33 ctx 臂
//! 同构）；报告 `qa_judge` 块 additive 键 `bootstrap_context: true`
//!（旗标开才出现）。
//!
//! M37（收尾批，R-M37-3）：报告 `qa_judge.per_query` 逐查询分数数组
//! （元素 `{idx, subset, score}`——idx = dataset.queries 下标，与源
//! dataset 行对齐，事后分析 join 文本即可做 temporal 严格/顺序等任意
//! 拆分，不再只能读构成数字）；skip 查询（HTTP 400 语法类/缺 answer）
//! 不进数组，parse fail 按 0.0 记（与总分「非法输出按 0 计不剔分母」
//! 同口径）；qa 关 = qa_judge 键整体不出，per_query 随之缺席（零漂移）。
//! M38（体积面收窄，M37 终审 Info-1）：per_query 的「随 --qa-judge 恒出」
//! （R-M37-3）改 **opt-in**——仅 `--qa-judge --qa-per-query` 双开时出现
//! （LOCOMO n≈1297 时 per_query ~8k 行 pretty JSON 是报告体积面；键落地
//! 未满一天、零外部消费者，改 opt-in 向后兼容面最小——行为反转经用户
//! 裁定授权，缺省报告回到 M37 前形态）；收集链不动（恒收集），构造门按
//! 旗标置 Some/None + skip_serializing_if；单独给 --qa-per-query 而无
//! --qa-judge = 明确报错（R-M38-2：per_query 语义依赖 QA 链）。
//!
//! M58（公共基准直读接线，GAP-9）：`--dataset-format
//! auto|lingtai|locomo|longmemeval`（缺省 auto——读文件特征探测，对既有
//! lingtai wire 文件行为零漂移；探测/转换在 [`eval_datasets`]，装载分派
//! 见 [`load_external_dataset`]）；报告 additive 键 `dataset.format`
//!（suite 路径键不出现）。QA 链 answerer 生成切
//! `complete_with_usage`——usage 逐题累计进 `qa_judge.token_usage`
//!（judge 判分沿 complete 不计量）+ `qa_judge.judge_form`（恒
//! "strict_0_1"）；无 QA 旗标的报告逐字节不变（skip_serializing_if）。
//!
//! M91 T7（管线化播种，spec §2）：`--sow pipeline` 播种形态二选一——
//! 缺省 `memory` = 现行 MemSeed 直灌（REST add，逐字节零漂移）；
//! `pipeline` = 语料轮序列（`Dataset.memories` 保序即轮序）eval 侧直调
//! ingest 公共层切段（[`segment_with_indices`]——段↔轮下标映射进
//! [`PipelineSeed::covers`]）→ 逐段 `POST /api/transcripts`（显式
//! `at`，upsert 幂等）。打分换轨：ranked = `/api/search` additive
//! `transcript_hits` 的段 session_id，gold 判定 = covers[seg] ∩
//! case.gold 非空（不经 `lt:t:` 指针，spec §2.2 确定性）；QA 上下文
//! 在 hits 后并入 transcript 渲染 snippet。**三臂 = 同一 CLI 面 +
//! `LINGTAI_EVAL_EXTRA_TOML` 差异**（无新旗标组）：T 臂
//! `[search] transcript_enabled=true`（无 `[llm.chat]` → encode 不跑）、
//! D 臂缺省 + `[llm.chat]`、H 臂两者皆开；D/H 臂 encode 收敛 =
//! `--warmup-secs` 轮询 `/api/stats` dream.encode 段扫描数两间隔持平
//!（[`warmup_encode_converge`]，边集收敛同款语义）。评测专用语义记档：
//! 轮缺 `at`（synth/lingtai wire/LME 不可得）时切段时序 = 确定性合成
//!（固定基点 + 轮序递增分钟，[`PIPELINE_TS_BASE`]）——保证切段可跑且
//! 同数据集逐字节确定；`at` 串形态归一 RFC3339 后再上 POST（serve 门面
//! 严格 RFC3339 校验，瞬间值保真串形态归一）。
//!
//! M91 T8（R-M91-11）：D 臂 hits 打分闭环——spec §2.2 只定义了段 gold
//! （T/H 臂打分面），D 臂（通道关 + encode 蒸馏）的 hits gold 判定经
//! **指针回溯**：`MemoryDto.sources` 首 `lt:t:` 指针解析出段 session_id
//! → [`PipelineSeed::covers`] 判 gold 轮覆盖（确定性链条，不经 serve
//! 回表）；无指针/旧格式/段不在 covers 的 hit 按未命中占位（占名次不
//! 进 gold，如实计数）。打分轨按通道开关自动选择（eval 侧解析同一份
//! EXTRA_TOML 的 `[search] transcript_enabled`，[`eval_extra_transcript_channel`]）：
//! 开 = 段打分（T/H），关 = 指针回溯（D）；报告 additive `pipeline`
//! 溯源块（scoring/segments/回溯计数——13 臂消融账本的读数防混锚），
//! memory 臂键缺席零漂移。D/H 臂 QA 上下文 = hits 块（H 臂再并入
//! transcript 渲染 snippet 块——T7 形态不动）。
//!
//! M91 T8d（R-M91-17，QA 上下文段全文 join）：pipeline 臂 QA 上下文的
//! transcript 块不再消费 serve snippet——段是 20 轮拼接长文，snippet 的
//! 200 字符截断把证据砍到 ~1%（QA 读数灾难性低 0.067 vs 基线 0.4225 的
//! 根因）。改为按 hit 的 session_id 从 [`PipelineSeed::content_of`]（eval
//! 切段时已持有的段全文映射）就地 join 段全文，渲染在 eval 侧构造：解析
//! 同一份 EXTRA_TOML 的 `[search] transcript_render` 键
//! （[`eval_extra_transcript_render`]，[`eval_extra_transcript_channel`]
//! 同款先例），full/plain 均走 core [`TranscriptRender::render`] 同一
//! 函数（与 serve 面逐字一致，非重写）；总量预算
//! [`QA_TRANSCRIPT_CTX_BUDGET_TOKENS`]（chars/4 近似逐段累计，超限从尾
//! 裁段、首段保底——serve `transcript_budget_tokens` 同口径）。段不在
//! content_of（他库/预热库残留）→ 回退 serve snippet（证据不静默丢）；
//! memory 臂 seed 恒 None → snippet 原样中继，零漂移。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use lingtai_core::timeannot::TranscriptRender;
use lingtai_core::tpointer::{content_pointer_of, owner_of_scope, rfc3339_date_face};
use lingtai_ingest::extract::{IngestStats, RawMsg, segment_with_indices};
use lingtai_mcp::{
    MemoryAddRequest, MemoryBackend, MemoryDto, RestBackend, SearchError, TranscriptHitDto,
};

use super::eval_datasets;
use crate::cli::args::{EvalArgs, EvalDatasetFormat, SowMode};
use crate::cli::i18n::ctf;
use crate::output::formatter::format_table;

/// 跨 scope 播种槽（personal/team 混合，成员全局四槽轮转——保证每簇
/// 至少各落一个 team / personal scope，前缀顺带断言有料）。
const SCOPES: [&str; 4] = ["team:eng", "personal:eval", "team:qa", "personal:beta"];

/// 播种/异质化并发窗口（M28：串行 for-await 是 peer 会话三慢因之二；
/// 结果按请求序归位保 ids ↔ memories 映射，打分循环保持串行不动）。
const EVAL_CONCURRENCY: usize = 8;

/// seed-map 文件名（M28 --data-dir）：`<data_dir>/eval-seed-map.json`，
/// wire 形态见 [`SeedMap`]（语料数指纹 + 请求序 ids）。
const SEED_MAP_FILE: &str = "eval-seed-map.json";

/// warmup 边集采样数（M28 --warmup-secs）：ids 均匀取样。
const WARMUP_SAMPLES: usize = 8;

/// warmup 轮询间隔秒数。
const WARMUP_INTERVAL_SECS: u64 = 5;

/// warmup 收敛判据 = 读数连续两个间隔不变（M28 brief 测③语义：首次
/// 读数与其后一次复查相等不算收敛——防播种刚结束的伪稳定；「两轮
/// 不变」按两个间隔的持平解，边数变更即重置计数）。
const WARMUP_STABLE_INTERVALS: u32 = 2;

/// QA-judge（M29）生成上下文的检索命中条数。缺省 5 是本仓库有测量依据
/// 的裁定（检索融合窗加宽实测负收益）；Mem0 官方 benchmark 的 search 缺省
/// top_k=200（mem0_client.py 源码）——同口径对照臂经 `--qa-context-top`
/// 覆盖本常量。
const QA_CONTEXT_TOP: usize = 5;

/// QA 上下文 transcript 段全文预算（M91 T8d，R-M91-17）：chars/4 近似
/// 逐段累计，超预算从尾裁段（首段保底）——沿 serve `[search]
/// transcript_budget_tokens` 缺省 16_000 同口径（段全文渲染在 eval 侧
/// 本地构造，不经 serve 预算面，同值自持）。
const QA_TRANSCRIPT_CTX_BUDGET_TOKENS: usize = 16_000;

/// M36 `--qa-bootstrap-context` 每路 type 过滤检索的 top-N（A3-1「先读
/// 高层」的两路窗口：user + semantic 各 top-3，与主路 top-5 合并后窗口
/// 上限 11，去重后更少）。
const QA_BOOTSTRAP_TOP: usize = 3;

/// QA-judge 生成调用 max_tokens（简答口径；brief 精确值）。
const QA_GEN_MAX_TOKENS: u32 = 256;

/// judge 打分调用 max_tokens（输出严格 0/1 单字符，8 封顶防发挥）。
const JUDGE_MAX_TOKENS: u32 = 8;

/// QA-judge 进度行间隔（每 100 查询 eprintln 一行；串行链上量级提示）。
const QA_PROGRESS_EVERY: usize = 100;

/// QA-judge 生成的 system prompt（英文，brief 口径：仅凭上下文简答）。
const QA_SYSTEM_PROMPT: &str = "You are a question answering assistant. \
Answer the question using only the provided context. \
Reply with a short, direct answer only - no preamble, no explanation.";

/// judge 打分的 system prompt（英文，brief 口径：严格只输出 0 或 1）。
const JUDGE_SYSTEM_PROMPT: &str = "You are a strict grader. Given a question, \
the gold answer, and a candidate answer, output exactly one character: \
1 if the candidate answer is correct, 0 if it is wrong, partial, or empty. \
Output nothing else - no explanation, no punctuation.";

/// 子集名（synth 生成器与外部数据集共用同一命名空间）：报告的
/// lexical / paraphrase 分列按子集名匹配，其余名仅计入 all；外部数据集
/// 的 subset 字段缺省 [`SUBSET_DEFAULT`]（单子集）。
const SUBSET_LEXICAL: &str = "lexical";
const SUBSET_PARAPHRASE: &str = "paraphrase";
/// M58 起开 `pub(crate)`：eval_datasets 终映射的 subset 缺省与装载器
/// 共用同一哨兵（单一定义点，语义零改动）。
pub(crate) const SUBSET_DEFAULT: &str = "all";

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
pub fn execute(args: EvalArgs) -> Result<()> {
    let EvalArgs {
        suite,
        dataset_file,
        dataset_format,
        k: ks,
        embedding_url,
        embedding_model,
        json,
        seed,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa_judge,
        qa_context_date,
        qa_bootstrap_context,
        qa_per_query,
        qa_context_top,
        qa_transcript_ctx_budget,
        sow,
    } = args;
    // M38 R-M38-2 旗标依赖声明：per_query 是 QA 链逐查询 judge 分数，
    // 无 --qa-judge 单独给 = 配置性错误早失败（先于数据集解析/起 serve/
    // 读 env；文案与 --embedding-* 成对校验同族）
    if qa_per_query && !qa_judge {
        bail!("--qa-per-query 需要 --qa-judge（per_query 是 QA 链逐查询分数）");
    }
    // --qa-context-top 同族依赖声明：单独给（无 --qa-judge）早失败
    if qa_context_top.is_some() && !qa_judge {
        bail!("--qa-context-top 需要 --qa-judge（只动 QA 生成上下文窗口）");
    }
    // --qa-transcript-ctx-budget 同族依赖声明（M91 AML 契约对照臂）
    if qa_transcript_ctx_budget.is_some() && !qa_judge {
        bail!("--qa-transcript-ctx-budget 需要 --qa-judge（只动 QA 生成上下文预算）");
    }
    // --dataset-file 时跳过 gen_dataset（suite 定为 clap 缺省值，不解析）；
    // 都不给 → suite 缺省 synth-zh-100，与 M11 行为零漂移。报告溯源：
    // synth → suite 名 + seed；外部 → dataset.source = 路径、suite 置
    // "external"、seed 置 0（见 ReportOrigin）。M58 --dataset-format：
    // 装载走 [`load_external_dataset`] 分派（auto 探测 / 显式直载），
    // 格式串随 origin 进报告 dataset.format
    let (dataset, origin) = match &dataset_file {
        Some(path) => {
            let (ds, format) = load_external_dataset(path, dataset_format)?;
            (
                ds,
                ReportOrigin::External {
                    path: path.display().to_string(),
                    format: Some(format),
                },
            )
        }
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
    // QA-judge 接线（M29 --qa-judge）：answer 前置守卫先于 chat 配置
    // （数据面问题先报——有效 answer 为 0 的报错不被 env 缺失的报错
    // 遮蔽）；chat 配置与 serve 同源（LINGTAI_EVAL_EXTRA_TOML 的
    // [llm.chat] 段，见 [`qa_chat_cfg`]）——在起 serve 前构造，
    // 配置性失败早失败。
    let qa = if qa_judge {
        ensure_qa_answers(&dataset)?;
        let extra = std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default();
        let cfg = qa_chat_cfg(&extra)?;
        // 宽上下文臂的超时放宽：200 条证据块的生成时长可远超缺省 60s
        // （lme haystack 单条更长，实测 60s 截断）；--qa-context-top > 50
        // 时挂 300s，缺省 5 不受影响（零漂移）；宽预算臂（
        // --qa-transcript-ctx-budget 超缺省）同理放宽——117k 级预填
        // 实测可超缺省 60s
        let ctx_top = qa_context_top.unwrap_or(QA_CONTEXT_TOP);
        let ctx_budget = qa_transcript_ctx_budget.unwrap_or(QA_TRANSCRIPT_CTX_BUDGET_TOKENS);
        let client = if ctx_top > 50 || ctx_budget > QA_TRANSCRIPT_CTX_BUDGET_TOKENS {
            lingtai_core::llm::ChatClient::new(&cfg)
                .and_then(|c| c.with_timeout_secs(300))
                .context("构造 QA-judge chat 客户端（宽上下文 300s 超时）失败")?
        } else {
            // M92 顺偿 main 3f44c95 带入的 fmt 债（不修则本分支 fmt 门红；
            // M91 在飞线同文件，合并时此 hunk 小冲突手工并）
            lingtai_core::llm::ChatClient::new(&cfg).context("构造 QA-judge chat 客户端失败")?
        };
        Some(QaChat {
            client,
            judge_model: cfg.model,
            // M33 --qa-context-date：随 QA 链携带（qa 关时旗标闲置无效）
            context_date: qa_context_date,
            // M36 --qa-bootstrap-context：同族随 QA 链携带（qa 关时闲置）
            bootstrap_context: qa_bootstrap_context,
            // M38 --qa-per-query：同族随 QA 链携带（qa 关路径到不了——
            // R-M38-2 依赖校验已拦；构造门按它置 per_query Some/None）
            per_query: qa_per_query,
            // --qa-context-top：缺省 QA_CONTEXT_TOP（零漂移），对照臂覆盖
            context_top: qa_context_top.unwrap_or(QA_CONTEXT_TOP),
            // --qa-transcript-ctx-budget：缺省 16k（零漂移），宽预算
            // 对照臂（AML 契约）覆盖
            transcript_ctx_budget: qa_transcript_ctx_budget
                .unwrap_or(QA_TRANSCRIPT_CTX_BUDGET_TOKENS),
            // M91 T8d（R-M91-17）：QA 上下文段全文渲染模式——同一份
            // EXTRA_TOML 的 [search] transcript_render（serve 侧同串
            // 同键），full/plain 与被测 serve 逐字一致
            transcript_render: eval_extra_transcript_render(&extra),
        })
    } else {
        None
    };
    let rt = tokio::runtime::Runtime::new()?;
    // M91 T8（R-M91-11）：pipeline 臂打分轨自动选择——EXTRA_TOML 的
    // `[search] transcript_enabled`（serve 侧同字符串同键控制通道）eval
    // 侧解析：true = 段打分（T/H 臂），false/缺席 = 蒸馏 hits 指针回溯
    // （D 臂）。memory 臂不消费（eval_body_sow 侧按 sow 分支守卫）。
    let transcript_channel_on = sow == SowMode::Pipeline
        && eval_extra_transcript_channel(
            &std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default(),
        );
    let report = rt.block_on(run_eval(
        &dataset,
        &origin,
        &ks,
        embedding,
        adopt,
        data_dir.as_deref(),
        warmup_secs,
        pg_dsn.as_deref(),
        qa.as_ref(),
        sow,
        transcript_channel_on,
    ))?;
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

/// k 列表归一：去重升序，越界值（1..=1000 外）**滤除**（非钳制——越界 k
/// 丢弃不折边界），全滤空则报错。上限 1000：深召回读数（R@200+）与宽
/// QA 上下文臂（--k 抬检索 limit）需要（serve 检索面 limit 无上限钳）。
fn normalize_ks(ks: Vec<usize>) -> Result<Vec<usize>> {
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

/// 报告的数据集来源回填（M19 正式化）：synth → suite 名 + seed（既有
/// 语义零漂移）；外部文件 → `dataset.source` = 文件路径，`suite` 置
/// "external"（回归 synth 语义——suite 是 synth 套件名，外部数据集
/// 不是套件）、`seed` 置 0（外部文件逐字节确定，不适用 seed）。
/// `--json` 既有键全保留（suite/seed 位置不动，仅外部路径取值收编）。
enum ReportOrigin {
    Synth {
        suite: String,
        seed: u64,
    },
    /// format（M58 `--dataset-format` / auto 探测产物）：装载格式串 →
    /// 报告 `dataset.format` 溯源键；Option 仅为测试直调路径留缺省面
    /// （None → 键不出现，与既有断言零漂移）。
    External {
        path: String,
        format: Option<String>,
    },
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
fn load_external_dataset(path: &Path, format: EvalDatasetFormat) -> Result<(Dataset, String)> {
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
    /// QA-judge 读数（M29 `--qa-judge`）：旗标关 = None → 键不出现
    /// （缺省报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    qa_judge: Option<QaJudgeMetrics>,
    /// pipeline 臂溯源块（M91 T8，R-M91-11）：`--sow pipeline` 才出现
    /// （memory 臂 None → 键不出现，缺省报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pipeline: Option<PipelineInfo>,
}

/// pipeline 臂溯源块（M91 T8，R-M91-11）：13 臂消融账本的读数防混锚——
/// 同一份报告落盘后须能自证来自哪条打分轨。`scoring` = "segments"
/// （transcript 通道开：T/H 臂——ranked = transcript_hits 段 id）|
/// "pointers"（通道关：D 臂——蒸馏 hits 经 `lt:t:` 指针回溯，
/// [`pipeline_pointer_ranked`]）；`segments` = 管线播种段数；
/// `pointer_resolved` / `pointer_unresolved` = 指针回溯命中 / 占位计数
/// （segments 轨恒 0/0——回溯面未启用）；`transcript_ctx_budget`
/// （`--qa-transcript-ctx-budget` 宽预算对照臂的读数防混——非缺省
/// 预算才出键，缺省 =16_000 臂键缺席零漂移）。
#[derive(Debug, serde::Serialize)]
struct PipelineInfo {
    scoring: &'static str,
    segments: usize,
    pointer_resolved: usize,
    pointer_unresolved: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    transcript_ctx_budget: Option<usize>,
}

/// 数据集溯源块（M19 additive）：`source` = "synth"（`--suite` 生成）
/// 或外部文件路径（`--dataset-file`）；`subsets` = 实际出现的子集名
/// （首见序去重，见 [`subset_names`]）。`skipped_queries`（M19 final
/// review R-M19-6）= 查询语法类（HTTP 400）跳过的查询数——跳过项不进
/// recall/MRR 分母；synth 查询恒安全，该字段恒 0。
#[derive(Debug, serde::Serialize)]
struct DatasetInfo {
    source: String,
    /// 装载格式（M58 `--dataset-format` / auto 探测产物）："lingtai" /
    /// "locomo" / "longmemeval"——dataset-file 路径恒有值；suite 路径无
    /// 文件语义 → None 键不出现（skip 缺省；由 run 层按 ReportOrigin
    /// 回填，eval_body 本身无格式上下文恒置 None）
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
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

// ---- M29：QA-judge 链（--qa-judge：检索 top-k → chat 生成 → judge 0/1） ----

/// QA-judge 指标块（报告顶层 `qa_judge` 键；旗标关 = [`Option::is_none`]
/// → 键不出现，缺省报告逐字节零漂移）。`n` = 进 QA 链的查询数（HTTP 400
/// skip、缺 answer 与生成空 content〔重试一次后仍空，M91 T8e〕的查询
/// 不进分母）；`judge_parse_fail` = judge 输出非
/// 严格 "0"/"1" 的次数（该查询按 0 计，不剔分母）；`judge_model` =
/// 生成/judge 共用 chat 端点的模型名（读数溯源）。
#[derive(Debug, serde::Serialize)]
struct QaJudgeMetrics {
    score: f64,
    n: usize,
    judge_parse_fail: u32,
    judge_model: String,
    /// 逐查询分数明细（M37，R-M37-3；M38 改 opt-in）：仅
    /// `--qa-judge --qa-per-query` 双开时 Some（收集链恒收集不动——构造
    /// 门按旗标置 Some/None，见 M38 体积面收窄；LOCOMO n≈1297 时 ~8k
    /// 行 pretty JSON）；长度 = `n`（进 QA 链查询数——HTTP 400 skip、
    /// 缺 answer 与生成空 content 跳过〔M91 T8e〕不进，parse fail 进且
    /// score=0.0）；仅 --qa-judge / qa
    /// 关 = None → 键不出现（qa 关时随 qa_judge 键整体缺席，缺省报告
    /// 逐字节零漂移，回到 M37 前形态）。
    #[serde(skip_serializing_if = "Option::is_none")]
    per_query: Option<Vec<PerQueryScore>>,
    /// per-subset 分层（M33，R-M33-5）：键 = 查询 subset 名（LOCOMO
    /// 转换的 cat2 = temporal 类单列）；无 subset 查询（缺省
    /// [`SUBSET_DEFAULT`] 哨兵）不进桶；**随 --qa-judge 恒出**（qa 开
    /// 即填——报告面 additive 键，不挂 --qa-context-date；qa 关 =
    /// [`Option::is_none`]，随 qa_judge 键整体缺席，缺省报告逐字节
    /// 零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    by_subset: Option<BTreeMap<String, SubsetQa>>,
    /// M36 `--qa-bootstrap-context` 溯源键：开 = QA 生成上下文由两路
    /// type 过滤前置命中（user/semantic top-3，去重前置于主路 top-5）
    /// 拼装（A3-1 消费层分层模拟，见 [`bootstrap_context_hits`]）；
    /// 旗标关 = [`Option::is_none`] → 键不出现（报告逐字节零漂移）。
    #[serde(skip_serializing_if = "Option::is_none")]
    bootstrap_context: Option<bool>,
    /// M58 判分形态溯源：恒 "strict_0_1"（judge 严格 0/1 打分口径——qa
    /// 开即出；后续引入其他判分形态时在此区分）；qa 关 = 随 qa_judge 键
    /// 整体缺席。
    #[serde(skip_serializing_if = "Option::is_none")]
    judge_form: Option<&'static str>,
    /// M58 answerer token 计量：生成调用（complete_with_usage）逐题累计
    /// 的 usage——judge 的 8-token 判分调用沿 complete 不计量（口径对齐
    /// Mem0 memory-benchmarks 的 answerer 生成 token 面）；qa 关 = 随
    /// qa_judge 键整体缺席。
    #[serde(skip_serializing_if = "Option::is_none")]
    token_usage: Option<TokenUsage>,
}

/// M58 `qa_judge.token_usage` 块：answerer 生成调用的 usage 逐题累计
/// （prompt/completion 两计数，u64）。
#[derive(Debug, serde::Serialize, PartialEq)]
struct TokenUsage {
    prompt_tokens: u64,
    completion_tokens: u64,
}

/// QA 子集读数（M33 `by_subset` 桶）：`score` = 桶内 judge 均值、
/// `n` = 桶内查询数。
#[derive(Debug, serde::Serialize)]
struct SubsetQa {
    score: f64,
    n: usize,
}

/// 逐查询 QA 分数（M37 `per_query` 数组元素，R-M37-3）：`idx` =
/// dataset.queries 下标（与源 dataset 行对齐——400-skip 的下标缺席，
/// 事后 join 按 idx 对齐文本做任意拆分）；`subset` = 查询 subset 名
/// （无 subset = [`SUBSET_DEFAULT`] 哨兵**原样记录**——by_subset 桶不
/// 收，本数组照记，分母与总分 `n` 同口径）；`score` = 该查询 judge 分
/// （parse fail 按 0.0 记——与总分「非法输出按 0 计不剔分母」同口径）。
#[derive(Debug, serde::Serialize)]
struct PerQueryScore {
    idx: usize,
    subset: String,
    score: f64,
}

/// QA-judge 的 chat 上下文：生成与判分共用一个端点（[`QaChat`] 由
/// [`execute`] 从 `LINGTAI_EVAL_EXTRA_TOML` 构造注入；测试直接构造指向
/// wiremock——env 注入在 libtest 并行下是竞态键，见 R2 教训注释）。
struct QaChat {
    client: lingtai_core::llm::ChatClient,
    /// 报告溯源用模型名（ChatCfg.model 的快照）。
    judge_model: String,
    /// M33 `--qa-context-date`：开 = 生成上下文每条命中前缀
    /// `[YYYY-MM-DD] `（M35 起日期源 = 事件时间——[`hit_event_dates`]
    /// 回溯 transcript `at`；by_subset 分层不挂此旗标——R-M33-5 起随
    /// --qa-judge 恒出）；关 = 前缀零漂移（零回溯调用）。
    context_date: bool,
    /// M36 `--qa-bootstrap-context`：开 = QA 生成上下文前置两路 type
    /// 过滤命中（A3-1 消费层分层模拟，[`bootstrap_context_hits`] /
    /// [`merge_bootstrap_hits`]）；关 = 上下文 = 主路命中原样（零新增
    /// REST 调用，零漂移）。
    bootstrap_context: bool,
    /// M38 `--qa-per-query`：开 = 报告 `qa_judge.per_query` 逐查询分数
    /// 数组出场（收集链恒收集，构造门按本旗标置 Some/None——体积面
    /// opt-in，缺省报告回到 M37 前形态）；关 = 无 per_query 键。
    per_query: bool,
    /// `--qa-context-top N`（口径对照臂）：QA 生成上下文窗口条数。
    /// 缺省 [`QA_CONTEXT_TOP`]（=5）——本仓库有测量依据的裁定；Mem0
    /// 官方 benchmark 的 search 缺省 top_k=200（mem0_client.py 源码），
    /// 对照臂经 `--qa-context-top 200` 覆盖。只动 QA 上下文与日期回溯
    /// 窗，检索打分（r@k/MRR）不受影响。
    context_top: usize,
    /// QA 上下文 transcript 段全文渲染模式（M91 T8d，R-M91-17）：
    /// EXTRA_TOML `[search] transcript_render` 的 eval 侧视图
    /// （[`eval_extra_transcript_render`]——与 serve 同串同键，渲染天然
    /// 同 mode）；只消费在 pipeline 臂 QA 上下文的段全文构造
    /// （[`qa_context_transcripts`]），memory 臂 transcript_hits 恒空
    /// 不消费。随 QA 链携带（消费面唯一在 QA 上下文构造，env 读取只在
    /// 生产 [`execute`]）。
    transcript_render: TranscriptRender,
    /// `--qa-transcript-ctx-budget`（M91 AML 契约对照臂）：QA 上下文
    /// transcript 段全文预算 tokens（chars/4 近似累计尾裁）。缺省
    /// [`QA_TRANSCRIPT_CTX_BUDGET_TOKENS`]（=16_000，R-M91-17 口径）
    /// ——零漂移；宽预算对照臂覆盖（AML 契约 top_k=100+117k 的段
    /// 形态等价——40 段全文 ≈ 112k tokens）。只动 QA 上下文窗，
    /// 检索打分（r@k/MRR）不受影响。
    transcript_ctx_budget: usize,
}

/// `LINGTAI_EVAL_EXTRA_TOML` 字符串 → QA 链 chat 配置（控制者裁定：
/// **与 serve 同一份 EXTRA_TOML**，eval 进程内 toml 解析取 `[llm.chat]`
/// 段——零新 env；serve_toml 已把同一字符串追加给 serve，chat 配置天然
/// 与被测 serve 一致）。纯函数注入字符串（env 读取只在生产 execute）。
/// 无内容 / 无 chat 段 → 明确报错（文案带 env 名与 `[llm.chat]` 指引）；
/// 未知节忽略（EXTRA_TOML 可同时含 `[search]` 等 serve 段）。
fn qa_chat_cfg(extra: &str) -> Result<lingtai_core::llm::ChatCfg> {
    if extra.trim().is_empty() {
        bail!(
            "--qa-judge 需要 chat 端点：环境变量 LINGTAI_EVAL_EXTRA_TOML 未设置或为空\
             ——请设为含 [llm.chat] 段（base_url/model[/api_key/enable_thinking]）\
             的 TOML 字符串（与 serve 注入同一份，如 [llm.chat] 段配 OpenAI 兼容端点）"
        );
    }
    /// EXTRA_TOML 的 eval 侧视图：只取 `[llm.chat]`（其余节忽略——serde
    /// 缺省放行，与 serve 侧 ServeConfig 对同一字符串的宽容度一致）。
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraToml {
        llm: EvalExtraLlm,
    }
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraLlm {
        chat: Option<lingtai_core::llm::ChatCfg>,
    }
    let parsed: EvalExtraToml = toml::from_str(extra)
        .with_context(|| "解析 LINGTAI_EVAL_EXTRA_TOML 失败（--qa-judge 读 [llm.chat] 段）")?;
    parsed.llm.chat.ok_or_else(|| {
        anyhow!(
            "LINGTAI_EVAL_EXTRA_TOML 未含 [llm.chat] 段——--qa-judge 的生成与判分\
             需要 chat 端点，请在该环境变量的 TOML 里补 [llm.chat]（base_url/model）"
        )
    })
}

/// 单查询的有效参考答案（非空白 Some；None/空白 = 无 answer——LOCOMO
/// 原始 444 条 adversarial 类 qa 无 answer 属数据本性，QA 链按查询 skip）。
fn qa_answer_of(c: &CaseSeed) -> Option<&str> {
    c.answer.as_deref().filter(|a| !a.trim().is_empty())
}

/// `--qa-judge` 前置守卫（M29 T1 fix 语义）：**有效 answer 为 0** 才拒
/// （synth 全缺 / 外部数据集恰好全无 answer——QA 读数无意义，在播种前
/// 拦截不跑评测）；**部分缺失放行**——缺 answer 的查询在打分循环内跳过
/// QA 链（不进 QA 分母，检索打分照常）+ stderr 计数行 [`qa_skip_line`]。
fn ensure_qa_answers(dataset: &Dataset) -> Result<()> {
    let valid = dataset
        .cases
        .iter()
        .filter(|c| qa_answer_of(c).is_some())
        .count();
    if valid == 0 {
        bail!(
            "--qa-judge 需要数据集 queries 的 answer 字段（参考答案），但 0/{} 条有效\
             ——synth 套件不产 answer；全量缺失时 QA 读数无意义（外部基准经 \
             convert_bench 转换，LOCOMO answer 已透传；adversarial 类无 answer \
             属数据本性，部分缺失走按查询 skip 不拦截）",
            dataset.cases.len()
        );
    }
    Ok(())
}

/// 缺 answer 查询的 QA skip 计数行（stderr 汇总——stdout 是数据通道；
/// 纯函数化供测试锁，skip_summary_line 同款先例）。
fn qa_skip_line(n: usize) -> String {
    format!("qa-judge: {n} queries skipped (no answer)")
}

/// judge 输出解析：trim 后严格 "1" 记 1 分、"0" 记 0 分，其它按 0 计且
/// 返回 `false`（调用方 judge_parse_fail += 1）——宽解析（"1."、"yes"）
/// 会把模型发挥当读数，宁计 fail 不猜分。
fn parse_judge(out: &str) -> (f64, bool) {
    match out.trim() {
        "1" => (1.0, true),
        "0" => (0.0, true),
        _ => (0.0, false),
    }
}

/// QA 生成的上下文：检索 hits 前 [`QA_CONTEXT_TOP`] 条的 title+body
/// 拼接（title 缺省仅 body；条间 `---` 分隔——LLM 可读的证据块）。
/// M33 `with_date`（`--qa-context-date`；M35 日期源事件时间化）：开时
/// 每条证据块前缀 `[YYYY-MM-DD] `——`dates` 与命中窗口平行（M35 起由
/// [`hit_event_dates`] 顺 `lt:t:` 指针回溯 transcript `at` 产出；None =
/// 该条无前缀，不猜日期）；关 = 前缀零漂移（`dates` 不参与）。
fn qa_context(hits: &[MemoryDto], with_date: bool, dates: &[Option<String>], top: usize) -> String {
    hits.iter()
        .take(top)
        .enumerate()
        .map(|(i, h)| {
            let text = match h.title.as_deref() {
                Some(t) if !t.trim().is_empty() => format!("{t}\n{}", h.body),
                _ => h.body.clone(),
            };
            // 旗标关 = dates 整体不参与（调用方传空切片，零漂移）；开时按
            // 位取（短于窗口的尾部按 None = 无前缀）
            let date = if with_date {
                dates.get(i).and_then(Option::as_deref)
            } else {
                None
            };
            match date {
                Some(d) => format!("[{d}] {text}"),
                None => text,
            }
        })
        .collect::<Vec<_>>()
        .join("\n---\n")
}

/// M35 Task 1（`--qa-context-date` 日期源事件时间化）：QA 上下文窗口
/// （[`QA_CONTEXT_TOP`]）内逐命中顺 sources 首个 `lt:t:` 指针回溯
/// transcript 的事件时间（`at` 日期面，[`rfc3339_date_face`] 形状门）。
/// 回溯通道选型：eval 检索走 serve（[`RestBackend`]）——回溯同走 serve
/// 的 M31 REST 端点（[`RestBackend::transcript_at`]）最同源（同 base 同
/// 鉴权同 wire 契约）；性能预算 QA_CONTEXT_TOP=5 × ~1300 查询 ≈ 6500 次
/// ms 级 REST 调用可接受，`cache` 以 (owner, 指针) 为键跨查询去重（同一
/// 会话指针在多查询命中集重复出现是常态；eval 打分期只读，回溯幂等）。
/// 三态 → 该条 None（不猜日期）：无 `lt:t:` 指针 / owner 反解失败
/// （team 等非个人 scope，[`owner_of_scope`]）/ 回溯 missing（含端点
/// 404——owner 门与他人行同义）。传输错 / 5xx / 解码漂移 → `Err` 硬
/// 失败（与检索 400 降级面的其余失败同口径：eval 自起 serve，静默吞掉
/// 反而掩盖回归）。
async fn hit_event_dates(
    backend: &RestBackend,
    hits: &[MemoryDto],
    cache: &mut HashMap<(String, String), Option<String>>,
    top: usize,
) -> Result<Vec<Option<String>>> {
    let mut out = Vec::with_capacity(hits.len().min(top));
    for h in hits.iter().take(top) {
        let date = match h.sources.iter().find(|s| s.starts_with("lt:t:")) {
            None => None,
            Some(ptr) => match owner_of_scope(&h.scope) {
                None => None,
                Some(owner) => match cache.get(&(owner.to_string(), ptr.clone())) {
                    Some(cached) => cached.clone(),
                    None => {
                        let at = backend.transcript_at(ptr, owner).await.with_context(|| {
                            format!("qa-context-date 回溯失败（memory {}）", h.id)
                        })?;
                        let d = at
                            .as_deref()
                            .and_then(rfc3339_date_face)
                            .map(str::to_string);
                        cache.insert((owner.to_string(), ptr.clone()), d.clone());
                        d
                    }
                },
            },
        };
        out.push(date);
    }
    Ok(out)
}

/// 无事件日期命中的 stderr 汇总行（M35 Task 1）：无指针 / 回溯 missing /
/// owner 反解失败的命中计数——不猜日期也不静默（stdout 是数据通道；
/// 纯函数化供测试锁，[`qa_skip_line`] 同款先例）。
fn qa_context_date_skip_line(n: usize) -> String {
    format!("qa-context-date: {n} hits without event date")
}

/// M36 `--qa-bootstrap-context` 的两路前置检索（A3-1 消费层分层模拟）：
/// 同一查询文本先读高层——`type=user` top-[`QA_BOOTSTRAP_TOP`] 与
/// `type=semantic` top-[`QA_BOOTSTRAP_TOP`]（用户画像/机制结论在前，
/// 会话过程细节按需才全类型检索的约定）。两路串行（user → semantic）
/// 保请求序确定。失败硬中断：主路同查询已成功，此路失败 = 被测 serve
/// 缺陷（与 QA 链 chat 失败同口径——eval 自起 serve，静默吞掉反而掩盖
/// 回归）；只进 QA 生成链，不进检索打分 hits（与 M33 ctx 臂同构的
/// 生成侧实验面）。
async fn bootstrap_context_hits(backend: &RestBackend, query: &str) -> Result<Vec<MemoryDto>> {
    let user = backend
        .search_with_limit(query, Some("user"), None, QA_BOOTSTRAP_TOP)
        .await
        .with_context(|| format!("qa-bootstrap-context user 路检索失败（query {query:?}）"))?;
    let semantic = backend
        .search_with_limit(query, Some("semantic"), None, QA_BOOTSTRAP_TOP)
        .await
        .with_context(|| format!("qa-bootstrap-context semantic 路检索失败（query {query:?}）"))?;
    Ok(user.into_iter().chain(semantic).collect())
}

/// M36 合并语义（纯函数供测试锁）：前置路命中（user 路 + semantic 路，
/// [`bootstrap_context_hits`] 的串联序）按 id 去重后**前置于**主路命中
/// ——重叠 id 保先到（user 位次 > semantic 位次 > 主路位次，主路里的
/// 重叠项删除）。合并窗口进 [`qa_context`] / [`hit_event_dates`]，两者
/// 内部 take([`QA_CONTEXT_TOP`]) 取前 5：前置路挤占主路 top-5 是 A3-1
/// 分层调用的真实效果（高层挤占情景），语义本意；检索打分（ranked）
/// 不经此函数——主路 hits 原样进 ScoredCase（生成侧实验面与打分面
/// 解耦）。
fn merge_bootstrap_hits(bootstrap: &[MemoryDto], main: &[MemoryDto]) -> Vec<MemoryDto> {
    let mut seen: HashSet<&str> = HashSet::with_capacity(bootstrap.len() + main.len());
    let mut out = Vec::with_capacity(bootstrap.len() + main.len());
    for h in bootstrap.iter().chain(main.iter()) {
        if seen.insert(h.id.as_str()) {
            out.push(h.clone());
        }
    }
    out
}

/// QA 生成的 user 消息（上下文 + 问题）。
fn qa_gen_user(context: &str, question: &str) -> String {
    format!("Context:\n{context}\n\nQuestion: {question}\nAnswer:")
}

/// judge 的 user 消息（问题 + gold + 生成答案 → 严格 0/1）。
fn judge_user(question: &str, gold: &str, candidate: &str) -> String {
    format!(
        "Question: {question}\nGold answer: {gold}\nCandidate answer: {candidate}\n\
         Is the candidate answer correct? Output 1 or 0:"
    )
}

/// QA 生成空 content 错误判别（M91 T8e）：lingtai-core 对 thinking 模型
/// 正文留空的 bail 文案锚（`response has empty content`——core 侧字符串
/// bail 无类型面，eval 侧按文案判别；生产面零改动）。
fn is_empty_content_err(e: &anyhow::Error) -> bool {
    e.to_string().contains("response has empty content")
}

/// QA 生成空 content 重试提示行（M91 T8e，stderr；纯函数化供测试锁，
/// adopt_skip_note 同款先例）：单问重试的可见性——静默重试会掩盖端点
/// 系统性空正文（每问都触发 = 配置问题而非偶发，读数面应能看见）。
fn qa_gen_retry_note(query: &str) -> String {
    format!("note: qa-judge gen empty content, retrying once (query {query:?})")
}

/// QA 生成空 content 跳过计数行（M91 T8e，stderr 汇总；纯函数化供测试
/// 锁，qa_skip_line 同款先例）：重试一次后仍空正文的查询数——该问不
/// 进 QA 分母，不静默缩分母。
fn qa_gen_empty_skip_line(n: usize) -> String {
    format!("qa-judge: {n} queries skipped (empty content after retry)")
}

/// QA 生成调用 + 空 content 单问重试（M91 T8e，d-prod 实测：特定 query
/// 稳定触发 omlx thinking 空正文——fail-fast 一次即崩整评测，两次跑数
/// 同位置挂）。空 content → 原样重试 1 次（同 prompt 同参数）：重试
/// 成功照常返回；重试仍空 → `Ok(None)`（该问跳过 QA 链——调用方计数
/// 汇总、报告 n 减一，检索打分照常，不炸整评测）。非空 content 失败
///（连接错 / 5xx / decode）原样上抛——配置性/自身缺陷性失败不静默记
/// 0 分毒化读数，既有硬中断口径不变。
async fn qa_generate(
    client: &lingtai_core::llm::ChatClient,
    ctx: &str,
    query: &str,
) -> Result<Option<lingtai_core::llm::ChatCompletion>> {
    let user = qa_gen_user(ctx, query);
    let completion = match client
        .complete_with_usage(QA_SYSTEM_PROMPT, &user, QA_GEN_MAX_TOKENS)
        .await
    {
        Ok(c) => c,
        Err(e) if is_empty_content_err(&e) => {
            eprintln!("{}", qa_gen_retry_note(query));
            match client
                .complete_with_usage(QA_SYSTEM_PROMPT, &user, QA_GEN_MAX_TOKENS)
                .await
            {
                Ok(c) => c,
                // 重试仍空 → 该问跳过（调用方计数，不 Err）
                Err(e2) if is_empty_content_err(&e2) => return Ok(None),
                Err(e2) => return Err(e2),
            }
        }
        Err(e) => return Err(e),
    };
    Ok(Some(completion))
}

/// QA-judge 进度行（每 [`QA_PROGRESS_EVERY`] 查询 eprintln；stdout 是
/// 数据通道，进度走 stderr——纯函数化供测试锁，warmup_summary_line
/// 同款先例）。
fn qa_progress_line(done: usize, total: usize) -> String {
    format!("qa-judge: {done}/{total} done")
}

/// QA 上下文收窄提示行（`--k` 最大值 < [`QA_CONTEXT_TOP`] 时上下文 =
/// 前 max_k 命中——spec §12.25 的读数可比性注记，stderr）。
fn qa_context_narrowed_note(max_k: usize) -> String {
    format!("note: --k max < 5 → QA context narrowed to {max_k} hits")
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

/// 临时 serve 配置（缺省 sqlite 态；`--embedding-*` 成对给出时注入
/// `[llm.embedding]`——dims 缺省 1024（bge-m3 口径）；dream 无 chat
/// 天然不跑，备份/调度间隔放大到不干扰评测）。**调优逃生舱**：环境变量
/// `LINGTAI_EVAL_EXTRA_TOML` 非空时原样追加进临时配置（如注入改写过的
/// `[search]` 加权段做开/关 A/B——CLI flag 面按 plan 冻结，配置实验走
/// env；坏 TOML 由 serve 启动失败暴露，就绪超时错误带日志尾部）。
/// recency 段的 A/B 需配 `--adopt N`（gold 采纳注入访问历史）方有差异
/// 可读。
///
/// **PG 形态（`--pg-dsn`，2026-11-25）**：`pg_dsn` 给出时 storage 段换
/// postgres（dsn 原样透传、`max_pool = 2`——M20 起守卫连接恒占 1 条，
/// 业务可用 = max_pool − 1 = 1，评测串行打分足够；`bm25_backend` 不写 =
/// 缺省 pg_search 主路径——逃生舱臂可经 `LINGTAI_EVAL_EXTRA_TOML` 注入
/// `[storage.postgres]` 覆盖？**否**——TOML 后写覆盖表级键，但 dsn 是
/// 本函数先写，extra 的同表键会整表替换导致 dsn 丢失——故 extra 里不
/// 要放 `[storage.postgres]` 段，逃生舱臂暂不经 extra 配置）。data_dir
/// 仍写（postgres 后端不消费，仅供 serve 内部日志/快照路径落临时态）。
fn serve_toml(
    data_dir: &std::path::Path,
    port: u16,
    embedding: Option<(&str, &str)>,
    pg_dsn: Option<&str>,
) -> String {
    let storage = match pg_dsn {
        None => format!(
            "[storage]\nbackend = \"sqlite\"\ndata_dir = {}\n",
            toml_str(&data_dir.display().to_string())
        ),
        Some(dsn) => format!(
            "[storage]\nbackend = \"postgres\"\ndata_dir = {}\n\n\
             [storage.postgres]\ndsn = {}\nmax_pool = 2\n",
            toml_str(&data_dir.display().to_string()),
            toml_str(dsn)
        ),
    };
    let mut s = format!(
        "[server]\nbind = \"127.0.0.1:{port}\"\n\n{storage}\n\
         [backup]\nstrategy = \"snapshot\"\ninterval_secs = 86400\nkeep = 2\n"
    );
    // EXTRA 里的 [llm.embedding] 段全量接管时参数段让位（GAP-9 二轮修）：
    // 文本拼接下重复表头是 TOML 非法（duplicate key），而 EXTRA 面可携带
    // dims/query_prefix 等参数面没有的键——两源并给时以 EXTRA 为准。
    let extra = std::env::var("LINGTAI_EVAL_EXTRA_TOML").unwrap_or_default();
    let extra_owns_embedding = extra.contains("[llm.embedding]");
    if let Some((url, model)) = embedding {
        if !extra_owns_embedding {
            s.push_str(&format!(
                "\n[llm.embedding]\nbase_url = {}\nmodel = {}\n",
                toml_str(url),
                toml_str(model)
            ));
        }
    }
    if !extra.trim().is_empty() {
        s.push_str(&format!("\n{extra}\n"));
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

/// 评测本体（serve 已就绪）：播种/复用 → 采纳注入（--adopt）→ 语料
/// 异质化 → warmup 收敛等待（--warmup-secs）→ 逐查询打分 → 指标 +
/// 顺带断言。`source` = dataset.source（synth | 外部文件路径）。
///
/// M28 `--data-dir`：给出且含可解析 seed-map 时复用预热库——**跳过播种
/// /adopt/异质化三段**（时间戳与 confidence 是 recency/confidence A/B 的
/// 旋钮面，复用库上重放会漂移；ids 读自 seed-map）；首跑播种后写
/// seed-map。M28 `--warmup-secs > 0`：播种/复用完成后、首查询前轮询
/// /api/graph 边集至收敛或上限（见 [`warmup_converge`]）。
///
/// M29 `qa`（`--qa-judge`）：QA-judge 链的 chat 上下文；Some 时先过
/// [`ensure_qa_answers`] 前置守卫（**有效 answer 为 0** 不跑评测——
/// 零播种零检索），再在既有逐查询循环内串行追加 生成→judge 两步
/// （缺 answer 查询按查询跳过，见循环内注释）。
///
/// M91 T7 起 eval 本体在 [`eval_body_sow`]（播种形态参数化）；本口是
/// `SowMode::Memory` 的薄包装——既有调用面（测试/直调）签名与行为零
/// 漂移（缺省 `--sow memory` 的现行路径）。生产链走 `eval_body_sow`
///（run_eval_with_bin 携真实 sow），非测试构建无调用面故豁免 dead_code。
#[cfg_attr(not(test), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
async fn eval_body(
    backend: &RestBackend,
    dataset: &Dataset,
    source: &str,
    ks: &[usize],
    mode: &str,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
) -> Result<EvalReport> {
    eval_body_sow(
        backend,
        dataset,
        source,
        ks,
        mode,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa,
        SowMode::Memory,
        // memory 臂不消费通道旗标（打分恒 ids 映射）——占位 false
        false,
    )
    .await
}

/// [`eval_body`] 的播种形态参数化形态（M91 T7）：`sow = Pipeline` 时
/// 播种/打分/QA 三面换轨（见函数体内 M91 注释）；`Memory` 与既有行为
/// 逐字节一致（既有测试/直调路径走 [`eval_body`] 薄包装，零漂移由
/// 构造保证）。`transcript_channel_on`（M91 T8，R-M91-11）= EXTRA_TOML
/// `[search] transcript_enabled` 的 eval 侧视图（[`execute`] 解析注入，
/// [`eval_extra_transcript_channel`]）：pipeline 臂打分轨自动选择——
/// true = 段打分（T/H 臂）、false = 蒸馏 hits 指针回溯（D 臂）；memory
/// 臂不消费。
#[allow(clippy::too_many_arguments)]
async fn eval_body_sow(
    backend: &RestBackend,
    dataset: &Dataset,
    source: &str,
    ks: &[usize],
    mode: &str,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
    sow: SowMode,
    transcript_channel_on: bool,
) -> Result<EvalReport> {
    // QA-judge 前置守卫（M29）：有效 answer 为 0 才拒（不进管线——
    // execute 层同款早失败，此处兜底测试/直调路径）；部分缺失放行，
    // 缺 answer 查询在循环内按查询跳过 QA 链
    if qa.is_some() {
        ensure_qa_answers(dataset)?;
    }
    // PG 形态空库守卫（--pg-dsn，2026-11-25）：评测库必须**空库起步**——
    // PG 的持久性由库天然承载（无 sqlite --data-dir 的 seed-map 文件
    // 机制），复用判定退化为「非空即拒」：ids 播种序无法从非空库恢复
    // （gold 映射依赖请求序），非空重播会叠加语料错位打分。多臂对比
    // = 每臂独立 database（CREATE DATABASE lingtai_eval_arm1/arm2 …），
    // 与 sqlite 的 cp -r 副本铁律同语义（recency 回写互污）。stats
    // 不可读时放行（守卫尽力而为，真 serve 恒有 /api/stats）。
    // M91 T7：pipeline 臂的污染面是 transcripts（段直写不打 memory 行）
    // ——memory 面读数恒 0 会让守卫静默空转，段计数一并门。
    if pg_dsn.is_some() {
        if let Some(n) = memory_count(backend).await {
            if n > 0 {
                bail!(
                    "PG 评测库非空（{n} 条记忆）——评测需空库起步：多臂对比每臂独立\
                     database（DROP/CREATE 或换新库名），共享库会叠加语料且 recency\
                     回写互污（同 sqlite 的 cp -r 铁律）"
                );
            }
        }
        if sow == SowMode::Pipeline {
            if let Some(n) = transcript_count(backend).await {
                if n > 0 {
                    bail!(
                        "PG 评测库非空（{n} 条 transcripts 段）——--sow pipeline 需空库\
                         起步：换新 database 重跑（段 upsert 键域按数据集会话键变化，\
                         换数据集重播会残留旧段污染检索面）"
                    );
                }
            }
        }
    }
    // 播种分派（M91 T7 --sow）：pipeline = 管线化播种（切段 → POST
    // /api/transcripts 段直写，[`pipeline_seed`]）——段播种无 pending
    // 语义，`--adopt`（memory 的访问历史注入）与 seed-map 复用面
    // （memory 播种专属：ids 指纹 + confidence/recency 旋钮）一并跳过，
    // 给出显式提示而非静默忽略；memory = 既有播种/复用分派零改动
    //（M28 --data-dir。播种（scope 四槽轮转；add 内联嵌入——embedding
    // 态下向量即时就位；外部数据集的 title/tags 透传，type 恒按数据集，
    // 走既有 NewMemory 校验）并发化（窗口 [`EVAL_CONCURRENCY`]），ids
    // 按请求序归位）。
    let ids: Vec<String>;
    let pipe: Option<PipelineSeed> = match sow {
        SowMode::Pipeline => {
            if adopt > 0 {
                // fix-1 Minor-2：pipeline 语境专用文案（fresh run 无效——
                // 非复用库路的数据时序问题，是播种形态不兼容）
                eprintln!("{}", adopt_pipeline_note(adopt));
            }
            if data_dir.is_some() {
                eprintln!(
                    "note: --data-dir seed-map reuse is memory-sow only; \
                     pipeline re-sows via transcript upsert (idempotent)"
                );
            }
            // memory ids 在本臂无语义（打分走段 gold），占位空表——
            // 确定性初始化（后续消费面均按 sow 分支守卫）
            ids = Vec::new();
            Some(pipeline_seed(backend, dataset, source).await?)
        }
        SowMode::Memory => {
            ids = match data_dir.and_then(load_seed_map) {
                Some(map) => {
                    // 指纹防错位（M28 T2 修复）：map.memories 是建库数据集的语料数
                    // 指纹——与当前数据集不符 = 换过 --suite/--seed/--dataset-file 而
                    // 目录没换，重播会叠加语料、沿用会错位打分，都拒
                    if map.memories != dataset.memories.len() {
                        bail!(
                            "eval-seed-map.json 指纹不符：预热库由 {} 条 memories 的数据集构建，\
                     当前数据集 {} 条——请用同数据集（--suite/--seed/--dataset-file 与首跑\
                     一致）或删目录重建",
                            map.memories,
                            dataset.memories.len()
                        );
                    }
                    // 库实况校验（M28 T2 评审 I-2）：map 在而库不在/变小 = 删库留
                    // map 或库损坏——复用会拿空库打全零报告，拒（stats 不可读时
                    // 跳过，与空库守卫同款尽力而为）
                    if let Some(n) = memory_count(backend).await {
                        if n as usize != map.memories {
                            bail!(
                                "库实况与 seed-map 不符：目录含 {n} 条记忆，seed-map 记录 {} 条\
                         ——库文件缺失/损坏？请删目录重建",
                                map.memories
                            );
                        }
                    }
                    eprintln!(
                        "reusing prebuilt store at {} ({} memories)",
                        data_dir
                            .map(|p| p.display().to_string())
                            .unwrap_or_default(),
                        map.ids.len()
                    );
                    // adopt 注入只在播种路有意义（M28 T2 评审 M-1）：复用库的时间戳
                    // 是 A/B 旋钮面，重放即污染——给出显式提示而非静默忽略
                    if adopt > 0 {
                        eprintln!("{}", adopt_skip_note(adopt));
                    }
                    map.ids
                }
                None => {
                    // 空库守卫（M28 T2 修复）：--data-dir 复用判定未命中而库非空 =
                    // 首跑崩溃残留（seed-map 末写）或 map 格式不符——重播会叠加语料，
                    // 拒并给重建指引。仅 --data-dir 路径（缺省临时库恒新，零漂移）；
                    // stats 不可读时放行（守卫尽力而为，真 serve 恒有 /api/stats）。
                    if data_dir.is_some() {
                        if let Some(n) = memory_count(backend).await {
                            if n > 0 {
                                bail!(
                                    "目录已含 {n} 条记忆——首跑崩溃残留？（seed-map 未写或格式不符）\
                             请删目录重建或换空目录"
                                );
                            }
                        }
                    }
                    let ids = seed_store(backend, dataset).await?;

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
                    // M28 并发化（每条内部保持 PATCH → GET 顺序）。
                    heterogenize_corpus(backend, &ids).await?;

                    if let Some(dir) = data_dir {
                        save_seed_map(dir, &ids)?;
                    }
                    ids
                }
            };
            None
        }
    };

    // warmup 收敛等待（M28 --warmup-secs）：复用/播种两路径之后、首查询前。
    // M91 T7：pipeline 臂换 encode 收敛（dream.encode 段扫描数两间隔持平
    //——D/H 臂 encode 蒸馏的等待面；memory 臂沿边集收敛零改动）
    if warmup_secs > 0 {
        match sow {
            SowMode::Pipeline => {
                let target = pipe.as_ref().map(|p| p.segments.len()).unwrap_or(0);
                warmup_encode_converge(backend, warmup_secs, target).await?
            }
            SowMode::Memory => warmup_converge(backend, &ids, warmup_secs).await?,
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
    // QA 上下文口径提示（M29 review Minor①）：--k 最大值 < QA_CONTEXT_TOP
    // 时生成上下文只剩 max_k 条命中——缩水不静默（沿用 adopt_skip_note 的
    // note: 英文一行 stderr 先例；格式经 qa_context_narrowed_note 供测试
    // 锁）。M36 T2 fix（评审 Low-2）：--qa-bootstrap-context 开时不出——
    // 合并窗口口径本就变了（前置路可补足 top-5，「只剩 max_k 条」不再
    // 成立）；门条件只收窄触发面，旗标关路径零漂移
    if qa.is_some_and(|c| !c.bootstrap_context) && max_k < QA_CONTEXT_TOP {
        eprintln!("{}", qa_context_narrowed_note(max_k));
    }
    let mut scored: Vec<ScoredCase> = Vec::with_capacity(dataset.cases.len());
    let mut skipped_idx: Vec<usize> = Vec::new();
    // QA-judge 累计器（M29）：qa=None 时全零不动（零漂移）；qa_no_answer
    // = 缺 answer 查询数（T1 fix：skip 计数，不进 QA 分母）
    let mut qa_sum = 0.0f64;
    let mut qa_n = 0usize;
    let mut qa_fail = 0u32;
    let mut qa_no_answer = 0usize;
    // M91 T8e：QA 生成空 content 重试后仍空的跳过计数（该问不进 QA
    // 分母——报告 n 相应减一；stderr 汇总行在循环后；fail-fast 崩整
    // 评测的跑数阻断修复）
    let mut qa_gen_empty = 0usize;
    // M58：answerer 生成的 usage 逐题累计（complete_with_usage；judge 沿
    // complete 不计量）——qa=None 时零累计不动（零漂移）
    let mut qa_prompt_tokens = 0u64;
    let mut qa_completion_tokens = 0u64;
    // M33（R-M33-5）：per-subset QA 分桶累计器（(sum, n)）——随 qa 恒出
    //（--qa-judge 开即 Some：分层是报告面 additive 键，base/rerank 臂无
    // 日期前缀也拿得到 cat2 对照；日期前缀才归 --qa-context-date 控）
    let mut qa_by_subset: Option<BTreeMap<String, (f64, usize)>> = qa.map(|_| BTreeMap::new());
    // M37（R-M37-3）：逐查询 QA 分数收集（与 by_subset 聚合同点——QA
    // 循环内逐查询 push；qa=None 时零 push，不进报告）
    let mut qa_per_query: Vec<PerQueryScore> = Vec::new();
    // M35 Task 1：qa-context-date 的回溯缓存（(owner, 指针) → at 日期面）
    // 与无事件日期命中计数（旗标关恒 0 = 零回溯零输出，零漂移）
    let mut qa_date_cache: HashMap<(String, String), Option<String>> = HashMap::new();
    let mut qa_date_missing = 0usize;
    // M91 T7：transcript 通道命中累计（pipeline 臂的通道可观测信号——
    // 冒烟/消融跑数「通道非空」读数面，循环后 stderr 汇总行；memory 臂
    // 恒 0 不出，零漂移）
    let mut pipeline_hits = 0usize;
    // M91 T8（R-M91-11）：D 臂指针回溯计数（resolved = 指针解析且段在
    // covers；total = hits 总数）——循环后 stderr 汇总 + 报告溯源块；
    // 段打分轨（通道开）恒 0/0
    let mut pointer_resolved = 0usize;
    let mut pointer_total = 0usize;
    for (i, c) in dataset.cases.iter().enumerate() {
        // M91 T7：pipeline 臂取数换 `/api/search` 完整响应（hits +
        // additive transcript_hits 两键一并；ranked = transcript_hits 段
        // session_id）；memory 臂沿 [`search_with_limit_graded`]（丢弃
        // transcript_hits——serve 端即使经 EXTRA_TOML 开了通道也不进
        // memory 打分，现行行为零漂移）。400 降级 / 其余硬失败两臂同口径。
        let (hits, transcript_hits): (Vec<MemoryDto>, Vec<TranscriptHitDto>) = match sow {
            SowMode::Pipeline => {
                match backend
                    .search_hits_transcripts_graded(&c.query, None, None, max_k)
                    .await
                {
                    Ok(pair) => pair,
                    Err(SearchError::Http { status, .. })
                        if status == reqwest::StatusCode::BAD_REQUEST =>
                    {
                        skipped_idx.push(i);
                        continue;
                    }
                    Err(e) => {
                        return Err(anyhow::Error::from(e)
                            .context(format!("检索失败（query {:?}）", c.query)));
                    }
                }
            }
            SowMode::Memory => {
                match backend
                    .search_with_limit_graded(&c.query, None, None, max_k)
                    .await
                {
                    Ok(h) => (h, Vec::new()),
                    Err(SearchError::Http { status, .. })
                        if status == reqwest::StatusCode::BAD_REQUEST =>
                    {
                        skipped_idx.push(i);
                        continue;
                    }
                    Err(e) => {
                        return Err(anyhow::Error::from(e)
                            .context(format!("检索失败（query {:?}）", c.query)));
                    }
                }
            }
        };
        pipeline_hits += transcript_hits.len();
        // QA-judge 链（M29 --qa-judge）：嵌在逐查询循环内**串行**执行
        // （与打分循环同序——recency 回写时序不受 QA 流量扰动）。两类
        // 查询不进 QA 分母：①HTTP 400 skip（上方 continue）；②缺 answer
        //（数据本性，T1 fix——跳过 QA 链但检索打分照常，循环后计数行）。
        // 生成 = 检索 top-5 上下文 + 问题；judge = 问题/gold/生成答案 →
        // 严格 0/1。chat 调用失败硬中断（配置性失败不该静默记 0 分毒化
        // 读数）。
        if let Some(chat) = qa {
            if let Some(gold) = qa_answer_of(c) {
                // M36 --qa-bootstrap-context（A3-1 消费层分层模拟）：开时
                // 主检索后追加两路 type 过滤检索（user/semantic 各 top-3），
                // 按 id 去重后前置于主路命中——QA 上下文与日期回溯窗都吃
                // 合并后窗口（内部 take(QA_CONTEXT_TOP) 取前 5：前置路
                // 挤占主路 top-5 是分层调用的真实效果，语义本意；日期窗
                // 对合并窗口前 5 计算保持与上下文窗一致）；检索打分
                // ranked 仍走主路 hits（生成侧实验面与打分面解耦）；
                // 旗标关 = window 即主路 hits 切片（零新增 REST 调用，
                // 零漂移）
                let merged = if chat.bootstrap_context {
                    let boot = bootstrap_context_hits(backend, &c.query).await?;
                    Some(merge_bootstrap_hits(&boot, &hits))
                } else {
                    None
                };
                let window: &[MemoryDto] = merged.as_deref().unwrap_or(&hits);
                // M35 Task 1：日期源事件时间化——context_date 开时逐命中
                // 回溯 lt:t: 指针的 transcript at（无日期各态计数汇总行在
                // 循环后；旗标关零回溯调用零漂移）
                let dates = if chat.context_date {
                    let ds = hit_event_dates(backend, window, &mut qa_date_cache, chat.context_top)
                        .await?;
                    qa_date_missing += ds.iter().filter(|d| d.is_none()).count();
                    ds
                } else {
                    Vec::new()
                };
                // M91 T7：QA 上下文在 hits 窗后并入 transcript 块（原文
                // 证据层与提炼层并列，R-M91-2 消费面形态）。**T8d
                // （R-M91-17）起 pipeline 臂正文换段全文**：按 hit 的
                // session_id 从 PipelineSeed::content_of join（serve
                // snippet 的 200 字符截断不再进上下文），渲染 eval 侧
                // 构造（render 与 serve 同 EXTRA_TOML 同 mode，逐字一致）
                // + 预算尾裁；memory 臂 pipe 恒 None → snippet 原样
                // 中继（transcript_hits 恒空，路径不可达，零漂移）。
                let mem_ctx = qa_context(window, chat.context_date, &dates, chat.context_top);
                let tr_ctx = qa_context_transcripts(
                    &transcript_hits,
                    chat.context_top,
                    pipe.as_ref(),
                    chat.transcript_render,
                    chrono::Utc::now(),
                    chat.transcript_ctx_budget,
                );
                let ctx = match (mem_ctx.is_empty(), tr_ctx.is_empty()) {
                    (true, true) => String::new(),
                    (true, false) => tr_ctx,
                    (false, true) => mem_ctx,
                    (false, false) => format!("{mem_ctx}\n---\n{tr_ctx}"),
                };
                // M58 answerer 计量：生成切 complete_with_usage（judge 沿
                // complete——8-token 判分不进计量口径）；usage 逐题累计进
                // 报告 qa_judge.token_usage。M91 T8e：生成经
                // [`qa_generate`]（空 content 单问重试一次；重试仍空 →
                // 该问跳过 QA 链——qa_gen_empty 计数、检索打分照常，
                // 不炸整评测；非空 content 失败仍硬中断）
                if let Some(completion) = qa_generate(&chat.client, &ctx, &c.query)
                    .await
                    .with_context(|| format!("QA 生成失败（query {:?}）", c.query))?
                {
                    qa_prompt_tokens += completion.prompt_tokens;
                    qa_completion_tokens += completion.completion_tokens;
                    let generated = completion.content;
                    let verdict = chat
                        .client
                        .complete(
                            JUDGE_SYSTEM_PROMPT,
                            &judge_user(&c.query, gold, &generated),
                            JUDGE_MAX_TOKENS,
                        )
                        .await
                        .with_context(|| format!("judge 打分失败（query {:?}）", c.query))?;
                    let (s, parsed) = parse_judge(&verdict);
                    qa_sum += s;
                    qa_n += 1;
                    if !parsed {
                        qa_fail += 1;
                    }
                    // M37 per_query（R-M37-3）：与 by_subset 同点收集——idx =
                    // dataset.queries 下标（400-skip 在上方 continue，下标
                    // 缺席；parse fail 的 s 本就是 0.0——与总分同口径）；
                    // subset 原样记录（哨兵不滤——分母与 n 同口径，事后
                    // join 自行按 subset 值拆）
                    qa_per_query.push(PerQueryScore {
                        idx: i,
                        subset: c.subset.clone(),
                        score: s,
                    });
                    // M33 by_subset 分桶（R-M33-5：随 qa 恒出）；无 subset 查询
                    //（外部数据集缺省 = SUBSET_DEFAULT 哨兵）不进桶——总分母
                    // 照常含（分层是切面，不是替代读数）
                    if let Some(buckets) = qa_by_subset.as_mut() {
                        if c.subset != SUBSET_DEFAULT {
                            let e = buckets.entry(c.subset.clone()).or_insert((0.0, 0usize));
                            e.0 += s;
                            e.1 += 1;
                        }
                    }
                    if qa_n % QA_PROGRESS_EVERY == 0 {
                        eprintln!("{}", qa_progress_line(qa_n, dataset.cases.len()));
                    }
                } else {
                    // 重试后仍空 content：跳过该问 QA 链（judge 不调用、
                    // usage 不累计、n/per_query/by_subset 均不含）——循环后
                    // stderr 计数行；下方检索打分照常执行
                    qa_gen_empty += 1;
                }
            } else {
                qa_no_answer += 1;
            }
        }
        // M91 T7 打分换轨：pipeline 臂 gold = covers 相交段集
        // （[`pipeline_gold_segments`] 预映——subset_metrics 公式零改动
        // 复用，spec §2.2 确定性不经 `lt:t:` 指针）；ranked 按**通道
        // 开关自动选轨**（M91 T8，R-M91-11）：通道开（T/H 臂）=
        // transcript_hits 段 session_id（原文层检索读数）；通道关（D 臂）
        // = 蒸馏 hits 的 `lt:t:` 指针回溯（[`pipeline_pointer_ranked`]——
        // 蒸馏水位读数；无指针/他库段按未命中占位）。memory 臂沿 ids
        // 映射（现行零漂移）
        let (gold, ranked): (Vec<String>, Vec<String>) = match sow {
            SowMode::Pipeline => {
                let seed = pipe
                    .as_ref()
                    .expect("pipeline 臂恒持 PipelineSeed（播种分派同臂构造）");
                let gold_segs = pipeline_gold_segments(seed, &c.gold);
                if transcript_channel_on {
                    (
                        gold_segs,
                        transcript_hits
                            .iter()
                            .map(|h| h.session_id.clone())
                            .collect(),
                    )
                } else {
                    let ranked = pipeline_pointer_ranked(seed, &hits);
                    pointer_resolved += ranked
                        .iter()
                        .filter(|s| seed.covers.contains_key(*s))
                        .count();
                    pointer_total += hits.len();
                    (gold_segs, ranked)
                }
            }
            SowMode::Memory => (
                c.gold.iter().map(|&gi| ids[gi].clone()).collect(),
                hits.into_iter().map(|h| h.id).collect(),
            ),
        };
        scored.push(ScoredCase {
            subset: c.subset.clone(),
            gold,
            ranked,
        });
    }
    if !skipped_idx.is_empty() {
        eprintln!(
            "{}",
            skip_summary_line(skipped_idx.len(), &dataset.cases[skipped_idx[0]].query)
        );
    }
    // 缺 answer 的 QA skip 计数（M29 T1 fix）：检索打分照常，仅 QA 链
    // 按查询跳过——stderr 一行，不静默缩分母
    if qa.is_some() && qa_no_answer > 0 {
        eprintln!("{}", qa_skip_line(qa_no_answer));
    }
    // QA 生成空 content 跳过计数（M91 T8e）：重试一次后仍空正文的查询
    // 数——该问不进 QA 分母（报告 n 减一），不炸整评测；stderr 一行，
    // 不静默缩分母（qa_gen_empty_skip_line）
    if qa.is_some() && qa_gen_empty > 0 {
        eprintln!("{}", qa_gen_empty_skip_line(qa_gen_empty));
    }
    // 无事件日期命中的汇总（M35 Task 1）：--qa-context-date 开时无指针 /
    // 回溯 missing / owner 反解失败的命中计数——不猜日期也不静默（旗标
    // 关恒 0 不出，零漂移）
    if qa_date_missing > 0 {
        eprintln!("{}", qa_context_date_skip_line(qa_date_missing));
    }
    // transcript 通道命中汇总（M91 T7）：pipeline 臂的「通道非空」可观测
    // 信号（recall 数字之外的冒烟/消融读数面）；memory 臂恒 0 不出
    if sow == SowMode::Pipeline {
        eprintln!("{}", pipeline_hits_line(pipeline_hits, dataset.cases.len()));
    }
    // 指针回溯汇总（M91 T8，R-M91-11）：D 形态（pipeline + 通道关）的
    // 回溯命中/占位计数——「回溯非空 + 占位可见」不静默（段打分轨恒
    // 0/0 不出；memory 臂不属 pipeline 不出）
    if sow == SowMode::Pipeline && !transcript_channel_on {
        eprintln!(
            "{}",
            pipeline_pointer_line(
                pointer_resolved,
                pointer_total - pointer_resolved,
                dataset.cases.len()
            )
        );
    }

    // 顺带断言（R-M11-2 面）：任一词法查询 + `team:*` 前缀 → 命中全部
    // 落 team 子树（synth 路径语料四槽轮转保证非空，断言含非空）；
    // 外部数据集无 lexical 子集时探针退用首条**未跳过**查询（400 语法类
    // 查询重放必再 400——不能作探针，否则误报 FAIL），只断「有命中时无
    // 越界」——空命中是 n/a 信息而非 FAIL（M19 拆信号，probe_hits 记
    // 命中数）。M91 T7：pipeline 臂无 memory 语料（段不打 scope），探针
    // 无从断言 → 直呈 (true, 0)，展示层 n/a（空命中 ≠ 越界泄漏）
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
    let (scope_prefix_ok, probe_hits) = match (probe, sow) {
        (_, SowMode::Pipeline) => (true, 0),
        (Some(c), SowMode::Memory) => match backend
            .search_with_limit(&c.query, None, Some("team:*"), 20)
            .await
        {
            Ok(hits) => {
                let scopes: Vec<&str> = hits.iter().map(|h| h.scope.as_str()).collect();
                scope_probe_verdict(lexical_probe.is_some(), &scopes)
            }
            Err(_) => (false, 0),
        },
        (None, SowMode::Memory) => (true, 0),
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
            // M58：格式溯源由 run 层按 ReportOrigin 回填（本层无格式上下文；
            // suite 与直调路径保持 None → 键不出现，缺省报告零漂移）
            format: None,
            memories: dataset.memories.len(),
            queries: dataset.cases.len(),
            subsets: subset_names(dataset),
            skipped_queries: skipped_idx.len() as u32,
        },
        // QA-judge 读数（M29）：旗标关 → None → 键不出现；n=0（qa 开而
        // 全部查询 skip/缺 answer）不除零，score 0.0 + n=0 如实呈现。
        // by_subset（M33 R-M33-5）：随 --qa-judge 恒出（qa 开即 Some——
        // 空桶 Some({}) 如实呈现，开而无 subset 查询是数据事实）。
        // per_query（M37 R-M37-3；M38 改 opt-in）：仅 --qa-judge
        // --qa-per-query 双开才 Some（收集链恒收集不动——门在构造/
        // 序列化侧，Vec 移入 Option 零拷贝）；仅 --qa-judge = None →
        // 键不出现（报告回到 M37 前形态）。
        // bootstrap_context（M36）：旗标开才 Some(true)——additive 溯源
        // 键，关 = 键不出现（报告逐字节零漂移）
        qa_judge: qa.map(|chat| QaJudgeMetrics {
            score: if qa_n > 0 { qa_sum / qa_n as f64 } else { 0.0 },
            n: qa_n,
            judge_parse_fail: qa_fail,
            judge_model: chat.judge_model.clone(),
            per_query: chat.per_query.then_some(qa_per_query),
            by_subset: qa_by_subset.map(|buckets| {
                buckets
                    .into_iter()
                    .map(|(name, (sum, n))| {
                        (
                            name,
                            SubsetQa {
                                score: if n > 0 { sum / n as f64 } else { 0.0 },
                                n,
                            },
                        )
                    })
                    .collect()
            }),
            bootstrap_context: chat.bootstrap_context.then_some(true),
            // M58 两 additive 键：judge_form 恒 strict_0_1（qa 开即出——
            // 判分形态溯源）；token_usage = answerer 生成累计（judge 判分
            // 沿 complete 不计量）
            judge_form: qa.map(|_| "strict_0_1"),
            token_usage: qa.map(|_| TokenUsage {
                prompt_tokens: qa_prompt_tokens,
                completion_tokens: qa_completion_tokens,
            }),
        }),
        // pipeline（M91 T8，R-M91-11）：pipeline 臂的打分轨/段数/回溯
        // 计数溯源块——13 臂消融账本的读数防混锚（memory 臂 None →
        // 键不出现，缺省报告逐字节零漂移）
        pipeline: match sow {
            SowMode::Memory => None,
            SowMode::Pipeline => Some(PipelineInfo {
                scoring: if transcript_channel_on {
                    "segments"
                } else {
                    "pointers"
                },
                segments: pipe.as_ref().map(|p| p.segments.len()).unwrap_or(0),
                pointer_resolved,
                pointer_unresolved: pointer_total - pointer_resolved,
                // M91 AML 契约对照臂：宽预算才出键（缺省 16_000 臂键
                // 缺席——报告形态零漂移）
                transcript_ctx_budget: qa
                    .map(|q| q.transcript_ctx_budget)
                    .filter(|b| *b != QA_TRANSCRIPT_CTX_BUDGET_TOKENS),
            }),
        },
    })
}

// ---- M28：并发播种 / 异质化、seed-map、warmup 收敛 ----

/// RestBackend 的浅拷贝（spawn 任务需 'static；base/token 均廉价克隆）。
fn shallow_backend(b: &RestBackend) -> RestBackend {
    RestBackend {
        base: b.base.clone(),
        auth_token: b.auth_token.clone(),
    }
}

/// 并发播种（M28）：`buffer_unordered(8)` 语义经 tokio JoinSet 落地
/// （窗口 [`EVAL_CONCURRENCY`]，仓库无 futures 直依赖）；每个任务带
/// 请求下标返回 `(i, id)`，**按请求序归位**——ids[i] ↔ dataset.memories[i]
/// 是 gold 打分的事实源，完成序乱序不得泄漏（测④锁）。失败 fail-fast：
/// 任一 add 失败即返回（JoinSet drop 时在飞任务全部中止，等价串行版的
/// 首错即止）。
async fn seed_store(backend: &RestBackend, dataset: &Dataset) -> Result<Vec<String>> {
    let n = dataset.memories.len();
    let mut ids: Vec<String> = vec![String::new(); n];
    let mut set: tokio::task::JoinSet<anyhow::Result<(usize, String)>> =
        tokio::task::JoinSet::new();
    let mut spawned = 0usize;
    let mut joined = 0usize;
    while joined < n {
        while spawned < n && set.len() < EVAL_CONCURRENCY {
            let b = shallow_backend(backend);
            let m = &dataset.memories[spawned];
            let req = MemoryAddRequest {
                type_: m.type_.to_string(),
                body: m.body.clone(),
                title: m.title.clone(),
                scope: Some(SCOPES[spawned % SCOPES.len()].to_string()),
                tags: m.tags.clone(),
                sources: vec![],
                expires_at: None,
                trigger_at: None,
                confidence: None,
            };
            let idx = spawned;
            set.spawn(async move {
                let dto = b.add(req).await.context("播种失败（POST /api/memories）")?;
                Ok((idx, dto.id))
            });
            spawned += 1;
        }
        let (idx, id) = set.join_next().await.expect("窗口循环保证在飞任务非空")??;
        ids[idx] = id;
        joined += 1;
    }
    Ok(ids)
}

/// 语料异质化（M28 并发化，语义与原串行段一致）：按槽位 PATCH confidence
/// 0.4..0.9 + 每第 3 条 GET 刷 last_accessed_at；每条内部保持 PATCH → GET
/// 顺序（读时间戳晚于置信度落定）。无结果需归位，仅 fail-fast。
async fn heterogenize_corpus(backend: &RestBackend, ids: &[String]) -> Result<()> {
    let n = ids.len();
    let mut set: tokio::task::JoinSet<anyhow::Result<()>> = tokio::task::JoinSet::new();
    let mut spawned = 0usize;
    let mut joined = 0usize;
    while joined < n {
        while spawned < n && set.len() < EVAL_CONCURRENCY {
            let b = shallow_backend(backend);
            let id = ids[spawned].clone();
            let confidence = 0.4 + (spawned % 6) as f64 * 0.1;
            let touch = spawned % 3 == 0;
            set.spawn(async move {
                patch_confidence(&b, &id, confidence).await?;
                if touch {
                    b.get(&id)
                        .await
                        .with_context(|| format!("触发读取失败（id {id}）"))?;
                }
                Ok(())
            });
            spawned += 1;
        }
        set.join_next().await.expect("窗口循环保证在飞任务非空")??;
        joined += 1;
    }
    Ok(())
}

/// seed-map 路径：`<data_dir>/eval-seed-map.json`。
fn seed_map_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SEED_MAP_FILE)
}

/// seed-map wire 形态（M28 T2 修复：`{"memories": <N>, "ids": [...]}`，
/// 取代初版裸 `Vec<String>`）：`memories` = 建库数据集的语料数**指纹位**
/// （复用时与当前数据集比对，不符即拒——同长度异 seed 的错位打分防不了
/// 长度、指纹至少把「换数据集」类误用拦成显式报错）；`ids` = 播种请求序
/// （与 dataset.memories 下标一一对应）。
#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct SeedMap {
    memories: usize,
    ids: Vec<String>,
}

/// 读 seed-map：存在、可解析且内部一致（ids.len() == memories）→ 复用
/// 判定通过（其余形态——不存在/坏 JSON/不一致——一律走播种路，由空库
/// 守卫拦截「库已非空」的残留场景）。
fn load_seed_map(data_dir: &Path) -> Option<SeedMap> {
    let raw = std::fs::read_to_string(seed_map_path(data_dir)).ok()?;
    let map: SeedMap = serde_json::from_str(&raw).ok()?;
    (map.ids.len() == map.memories).then_some(map)
}

/// 写 seed-map（目录不存在先建——与 run() 的 create_dir_all 幂等一致）。
fn save_seed_map(data_dir: &Path, ids: &[String]) -> Result<()> {
    let p = seed_map_path(data_dir);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建 seed-map 目录失败（{}）", parent.display()))?;
    }
    let map = SeedMap {
        memories: ids.len(),
        ids: ids.to_vec(),
    };
    let body = serde_json::to_string_pretty(&map).context("序列化 seed-map 失败")?;
    std::fs::write(&p, body).with_context(|| format!("写 seed-map 失败（{}）", p.display()))
}

/// `GET /api/stats` 的 memories 总数（空库守卫/库实况校验读数；无鉴权
/// 临时 serve 直读，fetch_vectors 同款直连形态。失败/无键 → None = 校验
/// 放行）。
async fn memory_count(backend: &RestBackend) -> Option<u64> {
    let url = backend.base.join("/api/stats").ok()?;
    let resp = reqwest::get(url).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: serde_json::Value = resp.json().await.ok()?;
    v["memories"]["total"].as_u64()
}

/// `GET /api/stats` 的 transcripts 计数（M91 T7：pipeline 臂的空库守卫
/// 读数——memories.total 对段直写库恒 0，守卫若只看 memory 面即静默空转；
/// memory_count 同款尽力而为形态）。
async fn transcript_count(backend: &RestBackend) -> Option<u64> {
    let url = backend.base.join("/api/stats").ok()?;
    let resp = reqwest::get(url).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: serde_json::Value = resp.json().await.ok()?;
    v["transcripts"].as_u64()
}

/// 复用路跳过 adopt 注入的 stderr 提示（M28 T2 评审 M-1）：格式经纯函数
/// 供测试锁（eprintln 走 libtest 捕获不可断）。
fn adopt_skip_note(adopt: u32) -> String {
    format!("note: --adopt {adopt} skipped on prebuilt store (adoption needs fresh run)")
}

/// `--sow pipeline` 跳过 --adopt 的 stderr 提示（M91 T7 fix-1 Minor-2）：
/// 与复用库路不同因——adopt 是 memory 播种的 gold GET 访问历史注入面，
/// 段播种无 pending/gold-id 语义，**换 fresh run 同样无效**（复用库路的
/// "needs fresh run" 文案在本语境误导）；纯函数化供测试锁。
fn adopt_pipeline_note(adopt: u32) -> String {
    format!("note: --adopt {adopt} skipped on --sow pipeline (adoption is memory-sow only)")
}

/// 单轮 warmup 读数：ids 均匀 [`WARMUP_SAMPLES`] 样本，逐个
/// `GET /api/graph?seed=<id>&hops=1&scope=<槽位>`（M23 端点；scope 与样本
/// 播种槽位对齐——播种 scope = `SCOPES[idx % 4]`，缺省无参查询会回退
/// `personal:default` 而四槽语料恒空读数，M28 T2 修复；无鉴权态 Reader 门
/// 恒放行，team 槽样本可读）。RestBackend 无 graph 面，fetch_vectors 同款
/// 直连形态——MCP crate 零触碰。
async fn graph_edge_total(backend: &RestBackend, ids: &[String]) -> Result<u64> {
    let step = (ids.len() / WARMUP_SAMPLES).max(1);
    let mut total = 0u64;
    for (idx, id) in ids.iter().enumerate().step_by(step) {
        let mut url = backend.base.join("/api/graph").context("join /api/graph")?;
        url.query_pairs_mut()
            .append_pair("seed", id)
            .append_pair("hops", "1")
            .append_pair("scope", SCOPES[idx % SCOPES.len()]);
        let resp = lingtai_core::http::lingtai_client()
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .with_context(|| format!("GET /api/graph（seed {id}）"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("GET /api/graph failed: {status}: {body}");
        }
        let v: serde_json::Value = resp.json().await.context("decode /api/graph")?;
        total += v["edges"].as_array().map_or(0, |a| a.len() as u64);
    }
    Ok(total)
}

/// warmup stderr 摘要行（`warmup: edges=<total> waited=<secs>
/// (converged|timeout)`——stdout 是数据通道，进度语义走 stderr；格式经
/// [`warmup_summary_line`] 纯函数化供测试锁）。
fn warmup_summary_line(edges: u64, waited: u64, converged: bool) -> String {
    format!(
        "warmup: edges={edges} waited={waited} ({})",
        if converged { "converged" } else { "timeout" }
    )
}

/// 边集收敛等待（M28 --warmup-secs）：播种/复用完成后、首查询前轮询
/// [`graph_edge_total`]；[`WARMUP_INTERVAL_SECS`] 间隔，读数连续
/// [`WARMUP_STABLE_INTERVALS`] 个间隔不变 = converged，budget 秒上限到
/// = timeout——两态都继续评测（等待是收敛性优化不是正确性前提）。
/// budget 上限只计 sleep 间隔的累计（waited），graph GET 往返耗时另计
/// （真 serve 8 样本一轮 ~百 ms 级，语义上不封顶总墙钟）。
/// 失败（连接错/非 2xx）硬失败：warmup 是对刚起 serve 的首次全端点健康
/// 检查，静默吞掉掩盖 serve 缺陷。
async fn warmup_converge(backend: &RestBackend, ids: &[String], budget_secs: u64) -> Result<()> {
    let mut prev: Option<u64> = None;
    let mut stable_intervals = 0u32;
    let mut waited = 0u64;
    loop {
        let edges = graph_edge_total(backend, ids).await?;
        // 0 边不算「稳定」：link pass 产边前的空窗（LLM 确认大 payload 可
        // 达分钟级）被误判 converged 会跳过等待——「未开始」≠「已稳定」
        //（图路实验实测教训 2026-11-21：假收敛于 0 → 打分在无边库上跑）
        stable_intervals = match prev {
            Some(p) if p == edges && edges > 0 => stable_intervals + 1,
            _ => 0,
        };
        prev = Some(edges);
        if stable_intervals >= WARMUP_STABLE_INTERVALS {
            eprintln!("{}", warmup_summary_line(edges, waited, true));
            return Ok(());
        }
        if waited + WARMUP_INTERVAL_SECS > budget_secs {
            eprintln!("{}", warmup_summary_line(edges, waited, false));
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(WARMUP_INTERVAL_SECS)).await;
        waited += WARMUP_INTERVAL_SECS;
    }
}

/// `PATCH /api/memories/{id}`：仅改 confidence（语料异质化——标题/正文
/// 不动，不触发重嵌）。
async fn patch_confidence(backend: &RestBackend, id: &str, confidence: f64) -> Result<()> {
    let url = backend
        .base
        .join(&format!("/api/memories/{id}"))
        .with_context(|| format!("join /api/memories/{id}"))?;
    let resp = lingtai_core::http::lingtai_client()
        .build()
        .unwrap()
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

// ---- M91 T7（--sow pipeline）：管线化播种（切段 → POST /api/transcripts） ----

/// 管线化播种缺 `at` 轮的合成时序基点（synth / wire 缺键 / LME 不可得）：
/// 基点 + 全局轮序递增分钟（[`pipeline_turn_ts`]）——同数据集逐字节
/// 确定（评测专用语义，模块头记档）；递增分钟 < 30min 窗 → 条数窗（20
/// 条）切段，synth 冒烟的可跑性由它保证。
fn pipeline_ts_base() -> chrono::DateTime<chrono::Utc> {
    use chrono::TimeZone as _;
    chrono::Utc
        .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
        .single()
        .expect("常量日期合法")
}

/// 星期词判定（[`parse_lme_slash_ts`] 裸星期词段的剥除词表）：chrono
/// `%a`/`%A` 可解析词表的小写全集——三字缩写 + 全称，大小写不敏感。
fn is_weekday_word(w: &str) -> bool {
    const WEEKDAYS: [&str; 14] = [
        "mon",
        "monday",
        "tue",
        "tuesday",
        "wed",
        "wednesday",
        "thu",
        "thursday",
        "fri",
        "friday",
        "sat",
        "saturday",
        "sun",
        "sunday",
    ];
    WEEKDAYS.contains(&w.to_ascii_lowercase().as_str())
}

/// LME 会话级 haystack_date 的斜杠形态归一（M91 T8e，d-prod 跑数实测
/// `2023/04/10 (Mon) 17:50`——原三态解析缺失该形态，pipeline 播种
/// 切段轮[0] 即确定性崩）：星期段容错剥除（两形态：括号段 ` (Mon) `
/// 整段剥——内容不校验，缩写/全称/大小写变体皆过；日期与时刻之间的
/// 裸星期词按 [`is_weekday_word`] 词表剥）后，`YYYY/MM/DD HH:MM` /
/// `YYYY/MM/DD`（无时刻 → 当日 00:00，date-only 同口径）两态解析；
/// chrono 数字段宽容单/双位月日时分。剥错/余下不匹配 → None
/// （fail-closed，确定性不变）。
fn parse_lme_slash_ts(s: &str) -> Option<chrono::NaiveDateTime> {
    // 括号星期段剥除（首个 ` (` 到其后首个 `)` 整段；未闭合 → None）
    let no_paren = match s.find(" (") {
        Some(open) => {
            let rest = &s[open + 2..];
            let close = rest.find(')')?;
            format!("{} {}", &s[..open], rest[close + 1..].trim_start())
        }
        None => s.to_string(),
    };
    // 空白规整 + 裸星期词剥除（恰好「日期 星期词 时刻」三段且中段命中
    // 词表；其余形态原样——垃圾中段落到后续解析失败，不误伤）
    let tokens: Vec<&str> = no_paren.split_whitespace().collect();
    let no_weekday = match tokens.as_slice() {
        [date, wd, time] if is_weekday_word(wd) => format!("{date} {time}"),
        _ => tokens.join(" "),
    };
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(&no_weekday, "%Y/%m/%d %H:%M") {
        return Some(dt);
    }
    chrono::NaiveDate::parse_from_str(&no_weekday, "%Y/%m/%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
}

/// 轮事件时间归一解析（评测侧专用宽容面，四态）：RFC3339（带 offset）
/// 直取；无时区日期时间（LOCOMO 原始轮 timestamp 的实测形态）按 UTC；
/// LME 斜杠形态（会话级 haystack_date 的 `2023/04/10 (Mon) 17:50`——
/// [`parse_lme_slash_ts`] 星期段容错剥除）按 UTC；date-only（LME
/// haystack_dates 的 `2024-01-02` 形态）当日 00:00Z。皆败 → None
///（调用方确定性报错，不静默造值）。
fn parse_eval_ts(s: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&chrono::Utc));
    }
    if let Ok(n) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(n.and_utc());
    }
    if let Some(n) = parse_lme_slash_ts(s) {
        return Some(n.and_utc());
    }
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|n| n.and_utc())
}

/// 单轮切段时序：`at` 在场 → 归一解析（`ts_raw` = **归一 RFC3339 串**——
/// serve 门面严格 RFC3339 校验，原始无时区形态直上 POST 会 400；瞬间值
/// 保真、串形态归一）；缺失 → 合成（基点 + 全局轮序递增分钟）。不可
/// 解析 → 确定性报错（带轮下标与原串，fail-closed）。
fn pipeline_turn_ts(i: usize, at: Option<&str>) -> Result<(chrono::DateTime<chrono::Utc>, String)> {
    match at {
        Some(a) => {
            let ts = parse_eval_ts(a).ok_or_else(|| {
                anyhow!(
                    "轮[{i}] 事件时间不可解析：{a:?}（RFC3339 / 无时区日期时间 / LME \
                     斜杠形态 `YYYY/MM/DD (Mon) HH:MM` / 日期 四态均不匹配）"
                )
            })?;
            Ok((ts, ts.to_rfc3339()))
        }
        None => {
            let ts = pipeline_ts_base() + chrono::Duration::minutes(i as i64);
            Ok((ts, ts.to_rfc3339()))
        }
    }
}

/// convert 产物 id（`<conv>-s<n>-t<m>`，LoCoMo 会话样本 / LME 实例）→
/// 会话键：剥 `-t<m>` 与 `-s<n>` 两段数字后缀（两段不齐 = 非该 id 契约
/// ——synth / lingtai wire 任意 id）→ 单会话兜底键 "eval"。会话键是段
/// session_id 前缀的会话分组面（剥 `-wNNN` 后缀；对齐
/// 生产 ingest「一会话文件一 session_key」的切段粒度）。
pub(crate) fn turn_session_key(id: &str) -> String {
    fn strip_num_suffix(s: &str, tag: char) -> Option<&str> {
        let (head, tail) = s.rsplit_once(&format!("-{tag}"))?;
        (!tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit())).then_some(head)
    }
    strip_num_suffix(id, 't')
        .and_then(|mid| strip_num_suffix(mid, 's'))
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "eval".to_string())
}

/// 管线化播种产物（M91 T7）：段集 + 段↔轮覆盖 + 段事件时间——打分侧
/// gold 判定（[`pipeline_gold_segments`]）的单一事实源。
pub(crate) struct PipelineSeed {
    /// 段 session_id（`<会话键>-wNNN`，播种请求序：会话键首见序 × 窗序）。
    pub segments: Vec<String>,
    /// 段 session_id → 语料轮下标集（`Dataset.memories` 下标；
    /// [`segment_with_indices`] 窗内成员的事实体）。
    pub covers: HashMap<String, Vec<usize>>,
    /// 段 session_id → 事件时间（POST 的 `at`，归一 RFC3339）。
    /// **T8 消费面核查记档（R-M91-11 顺带项，T7 Minor-1「只写不读」）**：
    /// 指针回溯打分（[`pipeline_pointer_ranked`]）只消费段 session_id
    /// （covers 键域），时刻不参与；QA 日期面（`--qa-context-date`）沿
    /// M35 的 serve 回溯单源不改道——本地 at_of 捷径会让该旗标语义随
    /// sow 臂分叉（memory 臂走 REST、pipeline 臂走本地映射），消融账本
    /// 的可比性受损；报告溯源块取计数不取时刻。保留为管线播种的事实
    /// 数据（段级时序分层读数等未来消费面就绪即用，不删）。
    pub at_of: HashMap<String, String>,
    /// 段 session_id → 段全文（M91 T8d，R-M91-17：QA 上下文段全文 join
    /// 的单一事实源——eval 切段时已持有全部段 content，按 hit 的
    /// session_id 就地取全文，不再消费 serve snippet 的 200 字符截断面；
    /// 与 `at`/covers 同为播种时刻的事实数据，无 serve 回表依赖）。
    pub content_of: HashMap<String, String>,
}

/// 段 gold 集（打分侧单点）：covers[seg] ∩ gold 非空的全部段——预映成
/// [`ScoredCase::gold`] 形态后 [`subset_metrics`] 公式零改动复用
///（recall = |gold ∩ top-k| / |gold|，MRR = 首个 gold 段名次倒数）。
/// 每轮必属一段 → gold 非空（空 gold 的 recall 0 分母病理不出现）。
fn pipeline_gold_segments(seed: &PipelineSeed, gold: &[usize]) -> Vec<String> {
    seed.covers
        .iter()
        .filter(|(_, cover)| cover.iter().any(|g| gold.contains(g)))
        .map(|(seg, _)| seg.clone())
        .collect()
}

/// D 臂指针回溯（M91 T8，R-M91-11）：蒸馏 memory hit 的 sources 首
/// `lt:t:` 指针（新格式 `lt:t:<machine>:<session_id>:<hash16>` 三段直取
/// ——[`content_pointer_of`] 单指针语义，与 source_view/audit 同源；encode
/// 恒单指针，多指针时首指针胜）解析出段 session_id，经
/// [`PipelineSeed::covers`] 判可达：指针段在 covers → 该段进 ranked；
/// **无指针 / 旧格式 / 段不在 covers**（他库指针、轮换出局的段）→
/// **未命中占位**（可解析给指针串原样、不可解析给 memory id——两者恒
/// 异于段 id `<key>-wNNN` 形态）：占 ranked 名次不进 gold——检索面确实
/// 返回了这条，名次与 MRR 如实压低，不静默缩表（「按未命中计，如实
/// 计数不入 gold」）。确定性链条：eval 侧自有 covers 映射，不经 serve
/// 回表（spec §2.2 同精神——gold 判定零网络依赖）。
fn pipeline_pointer_ranked(seed: &PipelineSeed, hits: &[MemoryDto]) -> Vec<String> {
    hits.iter()
        .map(|h| match content_pointer_of(&h.sources) {
            Some((_, session, _)) if seed.covers.contains_key(session) => session.to_string(),
            _ => h
                .sources
                .iter()
                .find(|s| s.starts_with("lt:t:"))
                .cloned()
                .unwrap_or_else(|| h.id.clone()),
        })
        .collect()
}

/// 指针回溯汇总行（M91 T8，D 臂 stderr）：resolved = 指针解析且段在
/// covers 的 hit 数；unresolved = 无指针/旧格式/他库段占位数——「回溯
/// 非空 + 占位可见」的可观测信号（与 [`pipeline_hits_line`] 同族）。
fn pipeline_pointer_line(resolved: usize, unresolved: usize, queries: usize) -> String {
    format!(
        "pipeline: pointer backtrack {resolved} resolved, {unresolved} unresolved over {queries} queries"
    )
}

/// `LINGTAI_EVAL_EXTRA_TOML` 的通道视图（M91 T8，R-M91-11）：只取
/// `[search] transcript_enabled`——serve 侧同字符串同键控制检索通道，
/// eval 侧据此自动选打分轨（true = 段打分〔T/H 臂，ranked =
/// transcript_hits 段 id〕；false/缺席 = 指针回溯打分〔D 臂〕）。纯函数
/// 注入字符串（env 读取只在生产 [`execute`]——R2 教训：libtest 并行下
/// 本键的进程内读是竞态面）；未知节/他键容忍（serde 缺省放行，
/// [`qa_chat_cfg`] 的 EvalExtraToml 视图同款先例）；坏 TOML → false
///（serve 侧同串解析会硬失败，eval 侧不重复报错）。
fn eval_extra_transcript_channel(extra: &str) -> bool {
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraSearch {
        transcript_enabled: bool,
    }
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraTomlSearchView {
        search: EvalExtraSearch,
    }
    toml::from_str::<EvalExtraTomlSearchView>(extra)
        .map(|v| v.search.transcript_enabled)
        .unwrap_or(false)
}

/// `LINGTAI_EVAL_EXTRA_TOML` 的渲染视图（M91 T8d，R-M91-17）：只取
/// `[search] transcript_render`——serve 侧同字符串同键控制 snippet 渲染
/// 模式，eval 侧据此分派 QA 上下文段全文的渲染（full = 三件套 / plain =
/// 裸全文；[`eval_extra_transcript_channel`] 同款先例——纯函数注入字符
/// 串，env 读取只在生产 [`execute`]）。缺席/坏 TOML → [`TranscriptRender::Full`]
/// 缺省（serve 侧同串解析未知值会硬失败，eval 侧不重复报错——容忍口径
/// 与通道视图一致）。
fn eval_extra_transcript_render(extra: &str) -> TranscriptRender {
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraSearch {
        transcript_render: Option<TranscriptRender>,
    }
    #[derive(Debug, Default, serde::Deserialize)]
    #[serde(default)]
    struct EvalExtraTomlSearchView {
        search: EvalExtraSearch,
    }
    toml::from_str::<EvalExtraTomlSearchView>(extra)
        .ok()
        .and_then(|v| v.search.transcript_render)
        .unwrap_or_default()
}

/// 管线化播种（`--sow pipeline`）：语料轮序列（`Dataset.memories` 保序
/// 即轮序——convert 产物 OutMemory 序列的 eval 侧重放，spec §2.1）→
/// 按会话键分组（[`turn_session_key`]，全局分组防同键多组撞 `-wNNN`）→
/// 逐组 [`segment_with_indices`] 切段（covers = 窗内轮下标）→ 逐段
/// `POST /api/transcripts`（machine = "eval" 常量 / project = dataset
/// 溯源串 / agent = "eval" / 显式 `at`——owner 由服务端身份面强制，
/// 评测临时 serve = "default"）。upsert 键 = (owner, machine,
/// session_id) → 重跑同键幂等（Unchanged NOOP）；顺序 POST（确定性；
/// 段量 = 语料/窗规模，ms 级 REST 面可接受）。
async fn pipeline_seed(
    backend: &RestBackend,
    dataset: &Dataset,
    source: &str,
) -> Result<PipelineSeed> {
    // 轮序列 → RawMsg（user = body 以 "[U]" 起头判；ts 归一/合成——
    // origin 侧车短于语料时尾部按缺省）
    let mut msgs: Vec<RawMsg> = Vec::with_capacity(dataset.memories.len());
    let mut keys: Vec<String> = Vec::with_capacity(dataset.memories.len());
    for (i, m) in dataset.memories.iter().enumerate() {
        let origin = dataset.turns.get(i);
        let (ts, ts_raw) = pipeline_turn_ts(i, origin.and_then(|o| o.at.as_deref()))?;
        let key = origin
            .map(|o| o.key.clone())
            .unwrap_or_else(|| "eval".to_string());
        msgs.push(RawMsg {
            user: m.body.starts_with("[U]"),
            ts,
            ts_raw,
            text: m.body.clone(),
        });
        keys.push(key);
    }
    // 会话键分组（首见序登记——确定性分组遍历序）
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, key) in keys.iter().enumerate() {
        if !groups.contains_key(key.as_str()) {
            order.push(key.clone());
        }
        groups.entry(key.as_str()).or_default().push(i);
    }
    // 逐组切段（组内子序列切段：RawMsg 引用原序列切片）
    let mut st = IngestStats::default();
    let mut seed = PipelineSeed {
        segments: Vec::new(),
        covers: HashMap::new(),
        at_of: HashMap::new(),
        content_of: HashMap::new(),
    };
    for key in &order {
        let idxs = &groups[key.as_str()];
        let group_msgs: Vec<RawMsg> = idxs.iter().map(|&i| msgs[i].clone()).collect();
        for (seg, cover) in segment_with_indices("eval", source, key, group_msgs, &mut st) {
            // covers 的轮下标回映全局语料下标（组内子序列 → 全局）
            let cover_global: Vec<usize> = cover.iter().map(|&c| idxs[c]).collect();
            seed.at_of.insert(seg.session_id.clone(), seg.at.clone());
            // R-M91-17：段全文随播种留存（QA 上下文 join 面——POST 的
            // content 同值，切段产物单源）
            seed.content_of
                .insert(seg.session_id.clone(), seg.content.clone());
            seed.covers.insert(seg.session_id.clone(), cover_global);
            seed.segments.push(seg.session_id.clone());
            post_transcript_segment(backend, &seg.session_id, source, &seg.content, &seg.at)
                .await?;
        }
    }
    eprintln!(
        "pipeline sow: {} turns -> {} segments ({} sessions)",
        dataset.memories.len(),
        seed.segments.len(),
        order.len()
    );
    Ok(seed)
}

/// `POST /api/transcripts`（M91 T6 端点，R-M91-4）：machine = "eval"
/// 常量 / project = dataset 溯源串 / agent = "eval" / 显式 `at`（归一
/// RFC3339——serve 门面 fail-closed 校验）。RestBackend 无 transcript
/// 写面（MCP 工具族只读），沿 [`patch_confidence`] 的直连先例；非 2xx
/// 硬失败（eval 自起 serve，静默吞掉反而掩盖回归）。
async fn post_transcript_segment(
    backend: &RestBackend,
    session_id: &str,
    project: &str,
    content: &str,
    at: &str,
) -> Result<()> {
    let url = backend
        .base
        .join("/api/transcripts")
        .context("join /api/transcripts")?;
    let resp = lingtai_core::http::lingtai_client()
        .build()
        .unwrap()
        .post(url)
        .json(&serde_json::json!({
            "machine": "eval",
            "project": project,
            "session_id": session_id,
            "agent": "eval",
            "content": content,
            "at": at,
        }))
        .send()
        .await
        .with_context(|| format!("POST /api/transcripts（session {session_id}）"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("POST /api/transcripts failed: {status}: {body}（session {session_id}）");
    }
    Ok(())
}

/// `GET /api/dream/runs` 的 dream.encode 段扫描**累计**数（M91 T8，
/// R-M91-5 小样本实测发现后的判据换轨）：对全部 run 的 `dream.encode`
/// pass 求和 `payload.transcripts_scanned`——事件只在轮末落盘且零扫轮
/// 不落（encode.rs 的 `transcripts_scanned>0` 门），累计值在轮在飞期间
/// 恒小于真实进度 ⇒ 天然不伪收敛（旧 /api/stats 读数是**最近一轮**的
/// 扫描数，LLM 轮耗时秒~分钟级时「两间隔持平」会在飞轮期间伪收敛）。
/// 三态语义（沿 T7 fix-1 口径）：空 runs / 缺键 / 非数值 → `Some(0)`
///（encode 从未落事件是初态，不是读数失败）；读数面真失败（连接错 /
/// 非 2xx / 解码错）→ None（warmup 硬中断——健康检查口径）。
async fn dream_encode_scanned_cumulative(backend: &RestBackend) -> Option<u64> {
    let url = backend.base.join("/api/dream/runs?limit=100").ok()?;
    let resp = reqwest::get(url).await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let runs: serde_json::Value = resp.json().await.ok()?;
    Some(
        runs.as_array()?
            .iter()
            .filter_map(|run| run.get("passes").and_then(|p| p.as_array()))
            .flat_map(|passes| passes.iter())
            .filter(|p| p.get("kind").and_then(|k| k.as_str()) == Some("dream.encode"))
            .map(|p| {
                p.get("payload")
                    .and_then(|pl| pl.get("transcripts_scanned"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0)
            })
            .sum(),
    )
}

/// pipeline 臂 encode 收敛等待（M91 T8 判据：**累计目标制**）——轮询
/// [`dream_encode_scanned_cumulative`] 至累计 ≥ `target_segments`（=
/// 管线播种段数；每段恰扫一次〔dup 跳过也计 scanned〕，事件轮末落盘 ⇒
/// 目标可达且轮在飞时不伪收敛）；`budget_secs` 越界 → timeout 返回 Ok
/// 继续评测（等待是收敛性优化不是正确性前提；读数失败 None 硬中断——
/// 对刚起 serve 的健康检查，[`warmup_converge`] 同口径）。T7 的
/// 「stats 读数两间隔持平」判据被本判据替换（实测伪收敛，见
/// [`dream_encode_scanned_cumulative`] 文档）。
async fn warmup_encode_converge(
    backend: &RestBackend,
    budget_secs: u64,
    target_segments: usize,
) -> Result<()> {
    let target = u64::try_from(target_segments).unwrap_or(u64::MAX);
    let mut waited = 0u64;
    loop {
        let scanned = dream_encode_scanned_cumulative(backend)
            .await
            .context("读 /api/dream/runs dream.encode 累计扫描数失败（warmup）")?;
        if scanned >= target {
            eprintln!(
                "{}",
                warmup_encode_summary_line(scanned, target, waited, true)
            );
            return Ok(());
        }
        if waited + WARMUP_INTERVAL_SECS > budget_secs {
            eprintln!(
                "{}",
                warmup_encode_summary_line(scanned, target, waited, false)
            );
            return Ok(());
        }
        tokio::time::sleep(Duration::from_secs(WARMUP_INTERVAL_SECS)).await;
        waited += WARMUP_INTERVAL_SECS;
    }
}

/// encode 收敛 stderr 摘要行（纯函数化供测试锁，[`warmup_summary_line`]
/// 同款先例——stdout 是数据通道，进度语义走 stderr）。
fn warmup_encode_summary_line(scanned: u64, target: u64, waited: u64, converged: bool) -> String {
    format!(
        "warmup: encode-scanned={scanned}/{target} waited={waited} ({})",
        if converged { "converged" } else { "timeout" }
    )
}

/// 管线化播种臂的 transcript 通道命中汇总行（stderr；冒烟/消融跑数的
/// 「通道非空」读数面——recall 数字之外的可观测信号；纯函数化供测试锁）。
fn pipeline_hits_line(hits: usize, queries: usize) -> String {
    format!("pipeline: transcript channel {hits} hits over {queries} queries")
}

/// QA 上下文的 transcript 块（M91 T7；T8d 重构，R-M91-17）：取前 `top`
/// 条命中，**排在 hits 后**（原文证据层与提炼层并列，R-M91-2 的消费面
/// 形态）；空集 → 空串（memory 播种路径不调用，零漂移）。
///
/// 段正文来源（T8d 起）：`seed` 给出（pipeline 臂）且 hit 的 session_id
/// 在 [`PipelineSeed::content_of`] → **段全文**（eval 切段时已持有——
/// serve snippet 的 200 字符截断面不再进 QA 上下文：段是 20 轮拼接长文，
/// 截断把证据砍到 ~1% 是 QA 读数灾难性低的根因）；渲染在 eval 侧构造——
/// `render` full/plain 均走 core [`TranscriptRender::render`] 同一函数
/// （serve 面逐字一致，`at` = hit 自带 RFC3339 原值、`anchor` = 构造时刻），
/// 模式解析自同一份 EXTRA_TOML 的 `[search] transcript_render`
/// （[`eval_extra_transcript_render`]——与 serve 配置天然同 mode）。段
/// 不在 content_of（他库/预热库残留）或 `seed` 缺席（memory 臂）→ 回退
/// serve snippet 原样中继（证据不静默丢；memory 臂 transcript_hits 恒空，
/// 路径不可达仅为防御面）。
///
/// 预算（`budget_tokens`）：chars/4 近似逐段累计，超预算**从尾裁段**
/// （首段保底——serve `transcript_budget_tokens` 同口径；生产传
/// [`QA_TRANSCRIPT_CTX_BUDGET_TOKENS`]，注入化供测试锁尾裁语义）。
fn qa_context_transcripts(
    transcripts: &[TranscriptHitDto],
    top: usize,
    seed: Option<&PipelineSeed>,
    render: TranscriptRender,
    anchor: chrono::DateTime<chrono::Utc>,
    budget_tokens: usize,
) -> String {
    let mut blocks: Vec<String> = Vec::new();
    let mut used = 0usize;
    for (i, t) in transcripts.iter().take(top).enumerate() {
        let block = match seed.and_then(|s| s.content_of.get(&t.session_id)) {
            Some(content) => render.render(i + 1, &t.at, content, anchor),
            None => t.snippet.clone(),
        };
        used += block.chars().count().div_ceil(4);
        if used > budget_tokens && i > 0 {
            break;
        }
        blocks.push(block);
    }
    blocks.join("\n---\n")
}

/// 全流程：起临时 serve → 评测 → 全清（含失败路径；tempdir 随 work drop）。
/// 数据集由调用方构造（synth [`gen_dataset`] / 外部 [`parse_dataset_file`]
/// 二选一，M19）；`origin` 回填报告溯源（suite/seed/dataset.source，
/// 见 [`ReportOrigin`]）。serve 子进程 = 自身二进制（生产路径零漂移）；
/// 测试注入见 [`run_eval_with_bin`]。`data_dir`（M28 --data-dir）给出时
/// 作为 serve 数据目录（跨臂复用预热库，跑完不删）；`warmup_secs` 见
/// [`warmup_converge`]；`qa`（M29 --qa-judge）见 [`eval_body`]。
#[allow(clippy::too_many_arguments)]
async fn run_eval(
    dataset: &Dataset,
    origin: &ReportOrigin,
    ks: &[usize],
    embedding: Option<(&str, &str)>,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
    sow: SowMode,
    transcript_channel_on: bool,
) -> Result<EvalReport> {
    let bin: PathBuf = std::env::current_exe().context("定位 lingtai 二进制")?;
    run_eval_with_bin(
        &bin,
        dataset,
        origin,
        ks,
        embedding,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa,
        sow,
        transcript_channel_on,
    )
    .await
}

/// [`run_eval`] 的二进制注入形态（M19 Task 2）：serve 子进程路径由调用方
/// 给出——生产走 [`run_eval`]（current_exe）；单元测试内 current_exe 是
/// libtest 壳非 CLI，注入真二进制以复用同一评测全流程。
#[allow(clippy::too_many_arguments)]
async fn run_eval_with_bin(
    bin: &Path,
    dataset: &Dataset,
    origin: &ReportOrigin,
    ks: &[usize],
    embedding: Option<(&str, &str)>,
    adopt: u32,
    data_dir: Option<&Path>,
    warmup_secs: u64,
    pg_dsn: Option<&str>,
    qa: Option<&QaChat>,
    sow: SowMode,
    transcript_channel_on: bool,
) -> Result<EvalReport> {
    let work = tempfile::tempdir()?;
    // M28 --data-dir 分派：给出时数据目录 = 该路径（不存在先建；跑完不删
    // ——cfg/log 仍走临时 work 照删，仅持久库不删）；缺省 work/data 临时
    // 态随 work 全清（零漂移）。**PG 形态（--pg-dsn，2026-11-25）**：库
    // 即 DSN 所指（持久性由 PG 库天然承载），serve 数据目录用临时态——
    // 评测库的生命周期与 sqlite --data-dir 不同，复用语义见 eval_body 的
    // PG 空库守卫（每臂独立 database）。
    let data_root = match (&data_dir, &pg_dsn) {
        (Some(p), _) => {
            std::fs::create_dir_all(p)
                .with_context(|| format!("创建 --data-dir 失败（{}）", p.display()))?;
            p.to_path_buf()
        }
        (None, Some(_)) => work.path().join("data"),
        (None, None) => work.path().join("data"),
    };
    let port = free_port()?;
    let cfg_path = work.path().join("eval-serve.toml");
    let log_path = work.path().join("serve.log");
    std::fs::write(&cfg_path, serve_toml(&data_root, port, embedding, pg_dsn))?;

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
        ReportOrigin::External { path, .. } => path.as_str(),
    };
    let res = eval_body_sow(
        &backend,
        dataset,
        source,
        ks,
        &mode,
        adopt,
        data_dir,
        warmup_secs,
        pg_dsn,
        qa,
        sow,
        transcript_channel_on,
    )
    .await;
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
    // M58：dataset.format 溯源键回填（装载格式串；suite 路径 None 键不
    // 出现）——与 suite/seed 同点的 ReportOrigin 回填面
    if let ReportOrigin::External { format, .. } = origin {
        report.dataset.format = format.clone();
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
        println!("{}", ctf("eval.note_no_vectors", &[]));
    }
    // R-M19-6：跳过计数对表格读者可见（明细示例行在 stderr；JSON 走
    // dataset.skipped_queries）
    if report.dataset.skipped_queries > 0 {
        println!(
            "{}",
            ctf(
                "eval.note_skipped",
                &[("n", &report.dataset.skipped_queries.to_string())]
            )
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
    // M29：QA-judge 读数行（旗标关不打印——表格输出零漂移）
    if let Some(q) = &report.qa_judge {
        println!(
            "qa-judge: score {:.3} | n {} | judge_parse_fail {} | judge {}",
            q.score, q.n, q.judge_parse_fail, q.judge_model
        );
    }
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
        assert!(normalize_ks(vec![0, 1001]).is_err(), "越界值全滤后为空");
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
        let bare = serve_toml(Path::new("/tmp/x y/data"), 18420, None, None);
        assert!(bare.contains("bind = \"127.0.0.1:18420\""));
        assert!(bare.contains("backend = \"sqlite\""));
        assert!(!bare.contains("[llm.embedding]"), "缺省纯 BM25 态");
        let emb = serve_toml(
            Path::new("/tmp/d"),
            1,
            Some(("http://127.0.0.1:9999/v1", "bge-m3")),
            None,
        );
        assert!(emb.contains("[llm.embedding]"));
        assert!(emb.contains("base_url = \"http://127.0.0.1:9999/v1\""));
        assert!(emb.contains("model = \"bge-m3\""));
    }

    /// PG 形态（--pg-dsn，2026-11-25）：storage 段切 postgres、dsn 原样
    /// 透传、max_pool=2（守卫占 1 业务 1）、bm25_backend 不写 = 缺省
    /// pg_search 主路径；sqlite 形态逐字节不受影响（同参 None 走旧路）。
    #[test]
    fn serve_toml_pg_shape() {
        use std::path::Path;
        let pg = serve_toml(
            Path::new("/tmp/d"),
            2,
            None,
            Some("postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval"),
        );
        assert!(pg.contains("backend = \"postgres\""), "PG 后端");
        assert!(pg.contains("dsn = \"postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval\""));
        assert!(pg.contains("max_pool = 2"), "守卫 1 + 业务 1");
        assert!(!pg.contains("bm25_backend"), "不写 = 缺省 pg_search 主路径");
        // 互斥由 clap conflicts_with 保证；此处校验 sqlite 缺省位未受染
        let still_sqlite = serve_toml(Path::new("/tmp/d"), 3, None, None);
        assert!(still_sqlite.contains("backend = \"sqlite\""));
        assert!(!still_sqlite.contains("[storage.postgres]"));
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
        let s = serve_toml(Path::new("/tmp/d"), 2, None, None);
        assert!(
            s.contains("[search]\nrecency_weight = 0"),
            "env 段原样追加：{s}"
        );
        // 未设 → 不追加
        unsafe { std::env::remove_var("LINGTAI_EVAL_EXTRA_TOML") };
        let bare = serve_toml(Path::new("/tmp/d"), 3, None, None);
        assert_eq!(bare.matches("[search]").count(), 0);
        // 纯空白 → 不追加
        unsafe { std::env::set_var("LINGTAI_EVAL_EXTRA_TOML", "   ") };
        let blank = serve_toml(Path::new("/tmp/d"), 4, None, None);
        assert_eq!(blank.matches("[search]").count(), 0, "纯空白不追加");
        // GAP-9 二轮（M74 段）：EXTRA 含 [llm.embedding] 时参数段让位——
        // 文本拼接下重复表头是 TOML 非法（duplicate key），EXTRA 面携带
        // dims/query_prefix 等参数面没有的键，须由 EXTRA 全量接管。
        unsafe {
            std::env::set_var(
                "LINGTAI_EVAL_EXTRA_TOML",
                "[llm.embedding]\nbase_url = \"http://127.0.0.1:8002/v1\"\nmodel = \"q8b\"\ndims = 4096\nquery_prefix = \"Instruct: x\\nQuery: \"\n",
            )
        };
        let extra_wins = serve_toml(
            Path::new("/tmp/d"),
            5,
            Some(("http://127.0.0.1:9999/v1", "bge-m3")),
            None,
        );
        assert_eq!(
            extra_wins.matches("[llm.embedding]").count(),
            1,
            "EXTRA 已给 embedding 段时参数段不重复生成"
        );
        assert!(
            !extra_wins.contains("base_url = \"http://127.0.0.1:9999/v1\""),
            "参数段（url 形态）让位"
        );
        assert!(extra_wins.contains("dims = 4096"), "EXTRA 段完整保留");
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

        use crate::cli::args::{Cli, Command, EvalArgs};
        // 缺省 0（零漂移：不注入 = 现行为）
        let cli = Cli::try_parse_from(["lingtai", "eval"]).unwrap();
        match cli.command {
            Command::Eval(EvalArgs { adopt, .. }) => assert_eq!(adopt, 0),
            other => panic!("应解析为 Eval，实际 {other:?}"),
        }
        // 显式 --adopt 3 → 3
        let cli = Cli::try_parse_from(["lingtai", "eval", "--adopt", "3"]).unwrap();
        match cli.command {
            Command::Eval(EvalArgs { adopt, .. }) => assert_eq!(adopt, 3),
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
            // M91 T7：wire 装载恒产轮 origin 侧车——id 非 convert 契约
            //（"m1" 等无 -sN-tM 后缀）→ 会话键全兜底 "eval"、at 缺键 None
            turns: vec![
                TurnSeed {
                    at: None,
                    key: "eval".to_string(),
                },
                TurnSeed {
                    at: None,
                    key: "eval".to_string(),
                },
                TurnSeed {
                    at: None,
                    key: "eval".to_string(),
                },
            ],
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
                    answer: None,
                },
                CaseSeed {
                    query: "diary".to_string(),
                    subset: "all".to_string(),
                    gold: vec![1],
                    answer: None,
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

    /// M91 T7：lingtai wire 的 `memories[].at?` 键 → `turns` 旁路（convert
    /// 产物经 convert_bench 落盘后回读管线化的入口；缺键 = None 零漂移）；
    /// 会话键 = id 剥 `-sN-tM` 两段后缀（非契约 id → "eval" 兜底）。
    #[test]
    fn dataset_file_loader_passes_turn_at_into_turns() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(
            &dir,
            "at.json",
            r#"{
          "memories": [
            {"id": "conv-a-s1-t1", "body": "b1", "at": "2024-04-20T00:12:00"},
            {"id": "m2", "body": "b2"}
          ],
          "queries": [{"q": "x", "gold": ["conv-a-s1-t1"]}]
        }"#,
        );
        let ds = parse_dataset_file(&p).unwrap();
        assert_eq!(ds.turns[0].at.as_deref(), Some("2024-04-20T00:12:00"));
        assert_eq!(ds.turns[0].key, "conv-a");
        assert_eq!(ds.turns[1].at, None, "缺 at 键 = None（零漂移）");
        assert_eq!(ds.turns[1].key, "eval", "非 convert 契约 id → 兜底键");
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
            turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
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
                    answer: None,
                },
                CaseSeed {
                    query: "q2".to_string(),
                    subset: "cat2".to_string(),
                    gold: vec![0],
                    answer: None,
                },
                CaseSeed {
                    query: "q3".to_string(),
                    subset: "multi-hop".to_string(),
                    gold: vec![0],
                    answer: None,
                },
                CaseSeed {
                    query: "q4".to_string(),
                    subset: "all".to_string(),
                    gold: vec![0],
                    answer: None,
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
                    format: None,
                },
                &[1, 3],
                None,
                0,
                None,
                0,
                None,
                None,
                SowMode::Memory,
                false, // M91 T8：通道旗标（memory 臂不消费）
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
                    format: None,
                },
                &[1, 3],
                None,
                0,
                None,
                0,
                None,
                None,
                SowMode::Memory,
                false, // M91 T8：通道旗标（memory 臂不消费）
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

    // ---- M28 Task 2：预热库复用 / warmup 收敛 / 并发播种（wiremock 假 serve） ----

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use wiremock::matchers::{method, path, path_regex, query_param};
    use wiremock::{Mock, MockServer, Request as MockRequest, ResponseTemplate};

    /// 唯一临时子目录（std::env::temp_dir() 下；Drop 清理——断言 panic
    /// 同样不泄漏）。与 tempfile::tempdir 的差别：路径在 run 前不存在、
    /// 由被测代码 create_dir_all（--data-dir「不存在先建」语义的测面）。
    struct TempSubdir(std::path::PathBuf);

    impl TempSubdir {
        fn new(tag: &str) -> Self {
            let uniq = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "lingtai-eval-m28-{tag}-{}-{uniq}",
                std::process::id()
            )))
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempSubdir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// body → 可区分 id（echo hash 锁：mock 按请求体回 id，ids[i] ↔
    /// memories[i] 的归位由请求体内容证明——测①/④共用）。
    fn echo_id(body: &str) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        body.hash(&mut h);
        format!("id-{:016x}", h.finish())
    }

    /// 请求体 → body 字段（POST /api/memories 的 JSON）。
    fn body_of(req: &MockRequest) -> String {
        req.body_json::<serde_json::Value>()
            .ok()
            .and_then(|v| v["body"].as_str().map(str::to_string))
            .unwrap_or_default()
    }

    /// MemoryDto 全字段 mock 形状（RestBackend::add/get/search 反序列化所需；
    /// scope 取 team 槽——scope-prefix 探针不误报 FAIL）。
    fn dto_json(id: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "type": "episodic",
            "scope": "team:eng",
            "title": null,
            "body": "mock body",
            "confidence": 0.5,
            "status": "active",
            "tags": [],
            "sources": [],
            "modified_at": "2026-11-21T00:00:00Z"
        })
    }

    /// M35 --qa-context-date 的回溯通道 mock：GET /api/transcripts/{指针}
    /// 回 exact + 给定 `at`（路径按 RestBackend 的段编码形态挂——`:` 等
    /// 非保留字符必须百分号编码，编码即请求形状锁）。
    async fn mount_transcript_at_for(server: &MockServer, pointer: &str, at: &str) {
        let mut enc = String::with_capacity(pointer.len());
        for b in pointer.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_') {
                enc.push(b as char);
            } else {
                enc.push_str(&format!("%{b:02X}"));
            }
        }
        Mock::given(method("GET"))
            .and(path(format!("/api/transcripts/{enc}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "exact",
                "id": "01JDR",
                "owner": "default",
                "at": at,
                "content": "会话原文",
                "truncated": false
            })))
            .mount(server)
            .await;
    }

    /// 生成调用的 user prompt（chat_calls 的第偶数项——串行链每查询
    /// gen→judge 交替）。
    async fn gen_users(server: &MockServer) -> Vec<String> {
        chat_calls(server)
            .await
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 2 == 0)
            .map(|(_, r)| {
                r.body_json::<serde_json::Value>().unwrap()["messages"][1]["content"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    /// eval 全端点假 serve：POST add（echo id）+ PATCH + GET + search
    /// （固定命中集）+ stats。stats 的 `memories.total` 是**状态读数** =
    /// 初始存量（`memory_total`——空库守卫/库实况校验的测面）+ 本 serve
    /// 已受理的 POST add 数——首跑播种后读数随库增长，复用跑读到与
    /// seed-map 指纹一致的实况（静态读数会同时满足不了守卫要 0 与复用
    /// 校验要 N）。graph 端点按用例另挂（测③/⑤）。
    async fn mount_eval_surface(
        server: &MockServer,
        hits: Vec<serde_json::Value>,
        memory_total: u64,
    ) {
        let store = Arc::new(AtomicUsize::new(memory_total as usize));
        Mock::given(method("POST"))
            .and(path("/api/memories"))
            .respond_with({
                let store = Arc::clone(&store);
                move |req: &MockRequest| {
                    store.fetch_add(1, Ordering::SeqCst);
                    ResponseTemplate::new(200).set_body_json(dto_json(&echo_id(&body_of(req))))
                }
            })
            .mount(server)
            .await;
        Mock::given(method("PATCH"))
            .and(path_regex(r"^/api/memories/[^/]+$"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "ok": true })),
            )
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/memories/[^/]+$"))
            .respond_with(|_: &MockRequest| {
                ResponseTemplate::new(200).set_body_json(dto_json("mock-get"))
            })
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "hits": hits })),
            )
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with({
                let store = Arc::clone(&store);
                move |_: &MockRequest| {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "vectors": 0,
                        "memories": { "total": store.load(Ordering::SeqCst) }
                    }))
                }
            })
            .mount(server)
            .await;
    }

    /// /api/graph 有状态 mock：请求计数 / `samples_per_round` = 轮次，
    /// 每轮各样本响应的 edges 数组长度 = `edges_of(round)`。
    async fn mount_graph_rounds<F>(server: &MockServer, samples_per_round: usize, edges_of: F)
    where
        F: Fn(usize) -> usize + Send + Sync + 'static,
    {
        let counter = Arc::new(AtomicUsize::new(0));
        let edges_of = Arc::new(edges_of);
        Mock::given(method("GET"))
            .and(path("/api/graph"))
            .respond_with(move |_: &MockRequest| {
                let round = counter.fetch_add(1, Ordering::SeqCst) / samples_per_round;
                let n = edges_of(round);
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "nodes": [],
                    "edges": (0..n).map(|_| serde_json::json!({})).collect::<Vec<_>>()
                }))
            })
            .mount(server)
            .await;
    }

    /// 计数（method + path 精确匹配）。
    fn count_requests(reqs: &[MockRequest], method_: &str, path_: &str) -> usize {
        reqs.iter()
            .filter(|r| r.method.as_str() == method_ && r.url.path() == path_)
            .count()
    }

    fn mock_backend(server: &MockServer) -> RestBackend {
        RestBackend {
            base: reqwest::Url::parse(&server.uri()).unwrap(),
            auth_token: None,
        }
    }

    /// n 条互异 body 的小数据集（gold 下标 [0,1] / [2]；hits 全量回时
    /// recall@5 = 1.0 可精确断言）。
    fn dataset_n(n: usize) -> Dataset {
        Dataset {
            turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
            memories: (0..n)
                .map(|i| MemSeed {
                    type_: "episodic",
                    title: None,
                    body: format!(
                        "m28-body-{i:03}：唯一正文编号 {i:03}，echo id 与乱序归位锁的请求体证据。"
                    ),
                    tags: vec![],
                })
                .collect(),
            cases: vec![
                CaseSeed {
                    query: "m28-body".to_string(),
                    subset: SUBSET_DEFAULT.to_string(),
                    gold: vec![0, 1],
                    answer: None,
                },
                CaseSeed {
                    query: "唯一正文编号".to_string(),
                    subset: SUBSET_DEFAULT.to_string(),
                    gold: vec![2],
                    answer: None,
                },
            ],
        }
    }

    /// PG 空库守卫（--pg-dsn，2026-11-25）：pg_dsn 给出且库非空
    /// （/api/stats memories.total > 0）→ 明确报错（多臂每库独立语义），
    /// 不播种不异质化零 POST——与 sqlite --data-dir 的空库守卫同族。
    #[test]
    fn pg_dsn_nonempty_store_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_n(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 3).await; // stats 非零 = 非空库
            let err = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                Some("postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_eval"),
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(
                msg.contains("PG 评测库非空") && msg.contains("3 条记忆"),
                "空库守卫文案：{msg}"
            );
        });
    }

    /// 测①（M28 --data-dir）：临时目录首跑 = 全量播种（POST 数 = 语料数），
    /// 并写 eval-seed-map.json；同目录二跑 = 零新增 POST/PATCH（复用跳过
    /// 播种/adopt/异质化三段）、GET /api/search 照常到达（打分不受影响），
    /// 且二跑使用的 ids 与 seed-map 逐位一致（hits=echo ids 下 recall@5
    /// = 1.0——gold 用 map ids 打分，错位即 0）。
    #[test]
    fn data_dir_reuse_skips_seeding() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_n(6);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            let backend = mock_backend(&server);
            let dir = TempSubdir::new("reuse");

            // 首跑：POST = 语料数；seed-map 落盘且内容 = 请求序 ids
            eval_body(
                &backend,
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap();
            let reqs = server.received_requests().await.unwrap();
            let posts1 = count_requests(&reqs, "POST", "/api/memories");
            let patch1 = reqs.iter().filter(|r| r.method.as_str() == "PATCH").count();
            assert_eq!(posts1, ds.memories.len(), "首跑全量播种");
            assert_eq!(patch1, ds.memories.len(), "异质化 PATCH 每条一次（复用前）");
            let map_path = dir.path().join("eval-seed-map.json");
            let map: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&map_path).unwrap()).unwrap();
            assert_eq!(map["memories"], ds.memories.len(), "指纹位 = 语料数");
            let ids = map["ids"].as_array().unwrap();
            for (i, id) in ids.iter().enumerate() {
                assert_eq!(
                    id,
                    &serde_json::json!(echo_id(&ds.memories[i].body)),
                    "map.ids[{i}] ↔ memories[{i}]"
                );
            }

            // 二跑：零新增 POST/PATCH（复用），search 照常（每跑 = 查询 2 + 探针 1）；
            // adopt=2 顺带覆盖 M-1 接线：复用路跳过注入只打提示（gold GET 不发）
            let report = eval_body(
                &backend,
                &ds,
                "synth",
                &[5],
                "bm25",
                2,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap();
            let reqs2 = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs2, "POST", "/api/memories"),
                posts1,
                "复用零播种"
            );
            assert_eq!(
                reqs2
                    .iter()
                    .filter(|r| r.method.as_str() == "PATCH")
                    .count(),
                patch1,
                "复用跳过异质化"
            );
            assert_eq!(
                count_requests(&reqs2, "GET", "/api/search"),
                2 * (ds.cases.len() + 1),
                "两跑各 = 查询数 + scope 探针 1（打分照常）"
            );
            // ids 与 seed-map 逐位一致：hits = 数据集 echo ids，gold 走 map ids
            // ——错位则 top-k 命中为空、recall 0（此处锁 1.0）
            let r5 = report
                .subsets
                .all
                .recall_by_k
                .iter()
                .find(|r| r.k == 5)
                .unwrap();
            assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
            assert_eq!(report.dataset.skipped_queries, 0);
        });
    }

    /// 测②（M28）：--data-dir 新路径（目录不存在——先建）跑完 →
    /// `<PATH>/eval-seed-map.json` 在，wire 形态 `{"memories": N, "ids":
    /// [...]}`（指纹 + 请求序 ids，M28 T2 修复格式）。
    #[test]
    fn seed_map_written_after_fresh_run() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_n(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            let dir = TempSubdir::new("seedmap");
            assert!(!dir.path().exists(), "新路径：目录由 eval 先建");

            eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap();

            let map_path = dir.path().join("eval-seed-map.json");
            let map: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&map_path).unwrap()).unwrap();
            assert_eq!(map["memories"], ds.memories.len(), "指纹位 = 语料数");
            let ids = map["ids"].as_array().unwrap();
            assert_eq!(ids.len(), ds.memories.len());
            for (i, id) in ids.iter().enumerate() {
                assert_eq!(
                    id,
                    &serde_json::json!(echo_id(&ds.memories[i].body)),
                    "ids 保序落盘"
                );
            }
        });
    }

    /// 测③（M28 --warmup-secs）：graph 前两轮 10 边、第三轮起 12 → 首查询
    /// 在 12 稳定两个间隔后开始（5 轮 × 8 样本 = 40 GET，10/10/12/12/12——
    /// 若首两轮 10==10 即收敛则只有 16 GET，锁死「防首读伪稳定」语义）；
    /// 边数每轮变化的 mock + 小 budget → timeout 后打分照常。时钟暂停
    /// （start_paused）让 5s 间隔在测试墙钟内瞬时推进。
    #[test]
    fn warmup_converges_on_stable_edges() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let ds = dataset_n(16);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();

            // 收敛路径：10,10,12,12,12 → 第 5 轮（第二个持平间隔）收敛
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits.clone(), 0).await;
            mount_graph_rounds(&server, 8, |round| if round < 2 { 10 } else { 12 }).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                30,
                None,
                None,
            )
            .await
            .unwrap();
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, "GET", "/api/graph"),
                5 * 8,
                "5 轮 × 8 样本（r3 首 12，r4/r5 持平两间隔才收敛）"
            );
            let first_search = reqs
                .iter()
                .position(|r| r.method.as_str() == "GET" && r.url.path() == "/api/search")
                .unwrap();
            let last_graph = reqs
                .iter()
                .rposition(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
                .unwrap();
            assert!(last_graph < first_search, "warmup 全部轮询在首查询前");
            // 打分不受 warmup 影响（hits = echo ids → 1.0）
            let r5 = report
                .subsets
                .all
                .recall_by_k
                .iter()
                .find(|r| r.k == 5)
                .unwrap();
            assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
            // stderr 摘要行格式（eprintln 走 libtest 捕获——构造函数锁文本）
            assert_eq!(
                warmup_summary_line(96, 20, true),
                "warmup: edges=96 waited=20 (converged)"
            );
            assert_eq!(
                warmup_summary_line(96, 10, false),
                "warmup: edges=96 waited=10 (timeout)"
            );

            // 超时路径：边数每轮 +1 永不稳定，budget 11 → r1/r2/r3（0/5/10s）
            // 后下一轮越界即 timeout，查询照常开跑
            let server2 = MockServer::start().await;
            mount_eval_surface(&server2, hits, 0).await;
            mount_graph_rounds(&server2, 8, |round| 10 + round).await;
            let report2 = eval_body(
                &mock_backend(&server2),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                11,
                None,
                None,
            )
            .await
            .unwrap();
            let reqs2 = server2.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs2, "GET", "/api/graph"),
                3 * 8,
                "budget 11：r1(0s)/r2(5s)/r3(10s) 后 10+5>11 → timeout"
            );
            let first_search2 = reqs2
                .iter()
                .position(|r| r.method.as_str() == "GET" && r.url.path() == "/api/search")
                .unwrap();
            let last_graph2 = reqs2
                .iter()
                .rposition(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
                .unwrap();
            assert!(last_graph2 < first_search2, "timeout 后查询才开跑");
            assert_eq!(report2.dataset.skipped_queries, 0, "timeout 不中断评测");
        });
    }

    /// 图路实验教训（2026-11-21）：0 边是「产边未开始」不是「稳定」——
    /// LLM 确认大 payload 可达分钟级，若 0 被判 converged 会假收敛跳过
    /// 等待（打分跑在无边库上）。恒 0 + budget 12 → 走满 timeout 路径。
    #[test]
    fn warmup_zero_edges_never_converges() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let ds = dataset_n(16);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_graph_rounds(&server, 8, |_round| 0).await; // 恒 0 边
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                12, // budget：r0/r1 各睡 5s 后 r2 判 10+5>12 → timeout
                None,
                None,
            )
            .await
            .unwrap();
            assert!(report.queries > 0, "timeout 路径照常评测");
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, "GET", "/api/graph"),
                3 * 8,
                "恒 0 不收敛：3 轮 × 8 样本后 budget 到顶走 timeout"
            );
        });
    }

    /// 测④（M28 并发播种）：add 端点按请求体回可区分 id（echo hash）且
    /// 响应延迟随 body 编号交错（350/450/550/650ms——完成序 ≠ 请求序）→
    /// 并发跑后 ids[i] = echo(memories[i].body) 逐位对应（乱序归位锁）。
    /// 「并发真的发生」用**到达时间戳**证明（墙钟断言在并行测试负载下
    /// 抖动，实测翻车）：所有响应延迟 ≥ 350ms ⇒ 串行客户端下一请求必在
    /// 上一响应完成后才发出（相邻到达间隔 ≥ 350ms——硬下界），首请求
    /// 350ms 窗口内的到达数恒为 1；8 窗口并发下前 8 个到达在 ms 级挤进
    /// 该窗口。断言 ≥ 5：两侧各留数量级余量，负载不敏感。
    #[test]
    fn concurrent_seeding_preserves_order() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let server = MockServer::start().await;
            let arrivals = Arc::new(std::sync::Mutex::new(Vec::<std::time::Instant>::new()));
            let seen = Arc::clone(&arrivals);
            Mock::given(method("POST"))
                .and(path("/api/memories"))
                .respond_with(move |req: &MockRequest| {
                    let body = body_of(req);
                    seen.lock().unwrap().push(std::time::Instant::now());
                    // body 首段 "m28-body-<idx>：…" → idx → 交错大延迟
                    let idx: u64 = body
                        .split('：')
                        .next()
                        .and_then(|seg| seg.rsplit('-').next().and_then(|s| s.parse().ok()))
                        .unwrap_or(0);
                    ResponseTemplate::new(200)
                        .set_body_json(dto_json(&echo_id(&body)))
                        .set_delay(Duration::from_millis(350 + (idx % 4) * 100))
                })
                .mount(&server)
                .await;
            let ds = dataset_n(16);
            let backend = mock_backend(&server);

            let ids = seed_store(&backend, &ds).await.unwrap();

            assert_eq!(ids.len(), ds.memories.len());
            for (i, id) in ids.iter().enumerate() {
                assert_eq!(
                    id,
                    &echo_id(&ds.memories[i].body),
                    "ids[{i}] ↔ memories[{i}]（乱序归位锁）"
                );
            }
            // 并发实据：首请求到达后 350ms（最小响应延迟）内的到达数。
            // 串行恒 1（下一请求须等上一响应 ≥350ms）；8 窗口应接近 8。
            let arrivals = arrivals.lock().unwrap();
            let t0 = arrivals[0];
            let within: Vec<_> = arrivals
                .iter()
                .filter(|t| t.duration_since(t0) < Duration::from_millis(350))
                .collect();
            assert!(
                within.len() >= 5,
                "首响应完成前应有 ≥5 请求在飞（实际 {}：串行回归恒 1）",
                within.len()
            );
        });
    }

    /// 测⑤（M28 T2 修复：warmup scope 对齐）：graph_edge_total 的每个样本
    /// 请求带 `scope` 参数且与该样本的播种槽位对齐（播种 scope =
    /// `SCOPES[idx % 4]`——缺省无参查询回退 personal:default，四槽语料恒
    /// 空读数）。16 ids → step 2 → 样本位 0,2,…,14 → 期望 scope 逐位核对，
    /// 另锁 hops=1 在参。
    #[test]
    fn warmup_graph_queries_carry_seeded_scope() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/graph"))
                .respond_with(|_: &MockRequest| {
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "nodes": [],
                        "edges": [serde_json::json!({}), serde_json::json!({})]
                    }))
                })
                .mount(&server)
                .await;
            let ids: Vec<String> = (0..16).map(|i| format!("seed-id-{i:02}")).collect();
            let total = graph_edge_total(&mock_backend(&server), &ids)
                .await
                .unwrap();
            assert_eq!(total, 2 * 8, "8 样本 × 2 边");

            let reqs = server.received_requests().await.unwrap();
            let graph_reqs: Vec<_> = reqs
                .iter()
                .filter(|r| r.method.as_str() == "GET" && r.url.path() == "/api/graph")
                .collect();
            assert_eq!(graph_reqs.len(), 8, "16 ids 均匀 8 样本（step 2）");
            let seed_at = |s: &str| -> usize {
                s.strip_prefix("seed-id-")
                    .and_then(|n| n.parse().ok())
                    .expect("seed 形态 seed-id-<idx>")
            };
            for r in &graph_reqs {
                let pairs: Vec<(String, String)> = r
                    .url
                    .query_pairs()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect();
                let get = |k: &str| pairs.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
                let seed = get("seed").expect("seed 参数在");
                let scope = get("scope").expect("scope 参数在（槽位对齐）");
                assert_eq!(get("hops").as_deref(), Some("1"));
                let idx = seed_at(&seed);
                assert_eq!(
                    scope,
                    SCOPES[idx % SCOPES.len()],
                    "样本（ids[{idx}]）的 scope 须与其播种槽位一致"
                );
            }
        });
    }

    /// 测⑥（M28 T2 修复：seed-map 指纹）：map 的 memories 指纹与当前数据集
    /// 语料数不符 → 明确报错（文案含两数字与重建指引），不播种不覆盖。
    #[test]
    fn seed_map_fingerprint_mismatch_errors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_n(6);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            let dir = TempSubdir::new("fingerprint");
            // 伪 map：内部一致（16 ids ↔ memories 16）但与数据集（6）不符
            let foreign_ids: Vec<String> = (0..16).map(|i| format!("foreign-{i}")).collect();
            std::fs::create_dir_all(dir.path()).unwrap();
            std::fs::write(
                dir.path().join("eval-seed-map.json"),
                serde_json::to_string_pretty(&serde_json::json!({
                    "memories": foreign_ids.len(),
                    "ids": foreign_ids,
                }))
                .unwrap(),
            )
            .unwrap();

            let err = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("16") && msg.contains("6"), "两数字：{msg}");
            assert!(msg.contains("同数据集"), "指引：{msg}");
            assert!(msg.contains("删目录重建"), "指引：{msg}");
            // 未播种（指纹不符在空库守卫与播种之前拦截）
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, "POST", "/api/memories"),
                0,
                "指纹不符不得播种"
            );
        });
    }

    /// 测⑦（M28 T2 修复：空库守卫）：--data-dir 复用判定未命中而库非空
    /// （首跑崩溃残留 / map 格式不符）→ 明确报错退出，零播种（防语料叠加）。
    #[test]
    fn non_empty_dir_seeding_guard_errors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_n(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 13).await; // stats：库已含 13 条
            let dir = TempSubdir::new("guard");

            let err = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("13 条记忆"), "带残留计数：{msg}");
            assert!(
                msg.contains("删目录重建") || msg.contains("换空目录"),
                "指引：{msg}"
            );
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, "POST", "/api/memories"),
                0,
                "非空目录不得播种（防叠加语料）"
            );
        });
    }

    /// 测⑧（M28 T2 评审 I-2：库实况校验）：seed-map 指纹通过而库实况
    /// 不符（删库留 map / 库损坏——stats 读数 ≠ map.memories）→ 明确报错
    /// （文案含两数字 + 库缺失/损坏指引），不进打分（防空库全零报告）。
    #[test]
    fn reuse_store_count_mismatch_errors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_n(6);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            // stats 初始存量 2 ≠ map 记录的 6（库被删/缩小后残留 map）
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 2).await;
            let dir = TempSubdir::new("count-mismatch");
            std::fs::create_dir_all(dir.path()).unwrap();
            std::fs::write(
                dir.path().join("eval-seed-map.json"),
                serde_json::to_string_pretty(&serde_json::json!({
                    "memories": 6,
                    "ids": (0..6).map(|i| format!("residual-{i}")).collect::<Vec<_>>(),
                }))
                .unwrap(),
            )
            .unwrap();

            let err = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                Some(dir.path()),
                0,
                None,
                None,
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("2 条记忆"), "库实况数字：{msg}");
            assert!(msg.contains("6 条"), "map 记录数字：{msg}");
            assert!(msg.contains("库文件缺失/损坏"), "指引：{msg}");
            assert!(msg.contains("删目录重建"), "指引：{msg}");
            // 未进打分（报错在 reuse 行与查询之前）
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, "GET", "/api/search"),
                0,
                "库实况不符不得开跑打分"
            );
        });
    }

    /// M-1（复用路 --adopt 跳过提示）：格式锁（eprintln 走 libtest 捕获，
    /// 纯函数断言——warmup_summary_line 同款先例）。
    #[test]
    fn adopt_skip_note_format() {
        assert_eq!(
            adopt_skip_note(3),
            "note: --adopt 3 skipped on prebuilt store (adoption needs fresh run)"
        );
    }

    // ---- M29 Task 1：QA-judge 链（--qa-judge；检索 top-k → chat 生成 → judge 0/1） ----

    /// QA 数据集：dataset_n + 全量 answer（QA 链判分锚）。
    fn dataset_with_answers(n: usize) -> Dataset {
        let mut ds = dataset_n(n);
        for (i, c) in ds.cases.iter_mut().enumerate() {
            c.answer = Some(format!("gold-answer-{i}"));
        }
        ds
    }

    /// QA-judge 的 chat mock（POST /chat/completions）：按 system prompt 分派
    /// ——生成调用（QA_SYSTEM_PROMPT）回 `gen_out`；judge 调用
    /// （JUDGE_SYSTEM_PROMPT）按到达序回 `judge_outs`（串行打分循环保证
    /// 每查询 gen→judge 交替；序列耗尽重复末项）；其它 system → 400
    /// （形状锁：生成/judge 必须用既定 prompt 常量）。
    async fn mount_chat_qa(server: &MockServer, gen_out: &str, judge_outs: Vec<String>) {
        let gen_out = gen_out.to_string();
        let judge_outs = Arc::new(judge_outs);
        let judge_idx = Arc::new(AtomicUsize::new(0));
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(move |req: &MockRequest| {
                let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
                let system = v["messages"][0]["content"].as_str().unwrap_or("");
                let out = if system == QA_SYSTEM_PROMPT {
                    gen_out.clone()
                } else if system == JUDGE_SYSTEM_PROMPT {
                    let i = judge_idx.fetch_add(1, Ordering::SeqCst);
                    judge_outs
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| judge_outs.last().cloned().unwrap_or_default())
                } else {
                    return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": out}}]
                }))
            })
            .mount(server)
            .await;
    }

    /// [`mount_chat_qa`] 的生成序列形态（M91 T8e）：生成调用（每次
    /// 重试各计一次）按到达序回 `gen_outs`（序列耗尽重复末项）；judge
    /// 恒回 `judge_out`。空串生成 = thinking 空正文（content 留空 →
    /// complete_with_usage bail 空 content 错）。
    async fn mount_chat_qa_gen_seq(server: &MockServer, gen_outs: Vec<String>, judge_out: &str) {
        let gen_outs = Arc::new(gen_outs);
        let judge_out = judge_out.to_string();
        let gen_idx = Arc::new(AtomicUsize::new(0));
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(move |req: &MockRequest| {
                let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
                let system = v["messages"][0]["content"].as_str().unwrap_or("");
                let out = if system == QA_SYSTEM_PROMPT {
                    let i = gen_idx.fetch_add(1, Ordering::SeqCst);
                    gen_outs
                        .get(i)
                        .cloned()
                        .unwrap_or_else(|| gen_outs.last().cloned().unwrap_or_default())
                } else if system == JUDGE_SYSTEM_PROMPT {
                    judge_out.clone()
                } else {
                    return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": out}}]
                }))
            })
            .mount(server)
            .await;
    }

    /// 测试用 QA chat 上下文（端点 = mock server；judge_model 进报告断言）。
    fn qa_chat(server: &MockServer) -> QaChat {
        qa_chat_opts(server, false, false, false)
    }

    /// [`qa_chat`] 的 M33/M36/M38 旋钮形态：`context_date` =
    /// `--qa-context-date` 旗标（开 = 上下文日期前缀；by_subset 分层不受
    /// 它控——R-M33-5）、`bootstrap` = `--qa-bootstrap-context` 旗标
    /// （开 = 两路 type 过滤前置命中拼装生成上下文——M36 A3-1 消费层
    /// 分层模拟）、`per_query` = `--qa-per-query` 旗标（开 = 报告出
    /// per_query 数组——M38 opt-in 构造门）。
    fn qa_chat_opts(
        server: &MockServer,
        context_date: bool,
        bootstrap: bool,
        per_query: bool,
    ) -> QaChat {
        let cfg = lingtai_core::llm::ChatCfg {
            base_url: server.uri(),
            model: "mock-judge-model".to_string(),
            api_key: None,
            enable_thinking: None,
        };
        QaChat {
            client: lingtai_core::llm::ChatClient::new(&cfg).unwrap(),
            judge_model: cfg.model.clone(),
            context_date,
            bootstrap_context: bootstrap,
            per_query,
            context_top: QA_CONTEXT_TOP,
            // M91 T8d：测试缺省 full（plain 臂用例就地覆盖本字段）
            transcript_render: TranscriptRender::Full,
            // M91 AML 契约臂：测试缺省 16k（宽预算用例就地覆盖本字段）
            transcript_ctx_budget: QA_TRANSCRIPT_CTX_BUDGET_TOKENS,
        }
    }

    /// 已收请求里的 chat 调用（生成 + judge）。
    async fn chat_calls(server: &MockServer) -> Vec<MockRequest> {
        server
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/chat/completions")
            .collect()
    }

    /// 测②（M29 --qa-judge 正常态）：chat mock 生成 "ans"、judge 恒回 "1" →
    /// score=1.0、n=查询数、judge_parse_fail=0、judge_model 正确、报告含
    /// qa_judge 键；请求形状锁：每查询 gen(max_tokens 256) → judge(8) 串行
    /// 交替，gen user 含查询与检索上下文，judge user 含 gold answer 与生成
    /// 答案；检索指标不受 QA 链影响。
    #[test]
    fn qa_judge_scores_normal() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let qa = qa_chat(&server);
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa),
            )
            .await
            .unwrap();
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert!((q.score - 1.0).abs() < 1e-9, "judge 恒 1 → 满分：{q:?}");
            assert_eq!(q.n, ds.cases.len(), "n = 查询数（无 skip）");
            assert_eq!(q.judge_parse_fail, 0);
            assert_eq!(q.judge_model, "mock-judge-model");
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"qa_judge\""), "报告含 qa_judge 键");
            // 请求形状：串行循环 → 每查询 gen(256)/judge(8) 交替
            let chats = chat_calls(&server).await;
            assert_eq!(chats.len(), 2 * ds.cases.len(), "每查询生成 + 判分两次");
            for (i, r) in chats.iter().enumerate() {
                let v: serde_json::Value = r.body_json().expect("chat body JSON");
                let system = v["messages"][0]["content"].as_str().unwrap();
                let user = v["messages"][1]["content"].as_str().unwrap();
                if i % 2 == 0 {
                    assert_eq!(system, QA_SYSTEM_PROMPT, "生成调用 prompt 锚");
                    assert_eq!(
                        v["max_tokens"],
                        serde_json::json!(QA_GEN_MAX_TOKENS),
                        "生成 max_tokens 256"
                    );
                    assert!(
                        user.contains(&ds.cases[i / 2].query),
                        "生成 user 含查询：{user}"
                    );
                    assert!(user.contains("mock body"), "生成 user 含检索上下文正文");
                } else {
                    assert_eq!(system, JUDGE_SYSTEM_PROMPT, "judge 调用 prompt 锚");
                    assert_eq!(
                        v["max_tokens"],
                        serde_json::json!(JUDGE_MAX_TOKENS),
                        "judge max_tokens 8"
                    );
                    let gold = ds.cases[i / 2].answer.as_deref().unwrap();
                    assert!(user.contains(gold), "judge user 含 gold answer：{user}");
                    assert!(user.contains("ans"), "judge user 含生成答案：{user}");
                }
            }
            // 检索指标不受 QA 链影响（hits = echo ids → recall@5 = 1.0）
            let r5 = report
                .subsets
                .all
                .recall_by_k
                .iter()
                .find(|r| r.k == 5)
                .unwrap();
            assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
        });
    }

    /// 测③（M29 judge 非法输出）：首查询 judge 回 "1"、次查询回 "垃圾" →
    /// 非法项按 0 计 + judge_parse_fail=1，score = 0.5（n 仍 = 查询数，
    /// 非法不剔分母）。
    #[test]
    fn qa_judge_parse_fail_counts_zero() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string(), "垃圾".to_string()]).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)),
            )
            .await
            .unwrap();
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.n, 2);
            assert_eq!(q.judge_parse_fail, 1, "非法输出计数不静默");
            assert!(
                (q.score - 0.5).abs() < 1e-9,
                "1 分 + 0 分（非法按 0）：{q:?}"
            );
        });
    }

    /// 测③b（M91 T8e QA 生成空 content 单问重试/跳过）：mock 生成到达序
    /// 空→好（问 1 重试成功）、空→空（问 2 重试仍空），judge 恒 "1" →
    /// 问 1 重试成功进分母（judge 收到重试后的正文）；问 2 两次全空 →
    /// 跳过（无 Err 不炸整评测、n 减一、无该问 judge 调用、usage 不
    /// 累计空重试）；每问至多一次重试；两汇总行格式锁；检索打分照常。
    #[test]
    fn qa_gen_empty_content_retry_and_skip() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4); // 2 查询
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            // 生成到达序：问 1 空 → 重试好；问 2 空 → 重试仍空（跳过）
            mount_chat_qa_gen_seq(
                &server,
                vec![
                    String::new(),
                    "ans".to_string(),
                    String::new(),
                    String::new(),
                ],
                "1",
            )
            .await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)),
            )
            .await
            .unwrap(); // 两次全空不炸整评测（原 fail-fast 崩点）
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.n, 1, "跳过问不进 QA 分母（n 减一）：{q:?}");
            assert_eq!(q.judge_parse_fail, 0);
            assert!((q.score - 1.0).abs() < 1e-9, "进分母问照常判分：{q:?}");
            // 请求形状：gen(空)+gen(ans)+judge | gen(空)+gen(空)——每问
            // 至多一次重试，跳过问无 judge 调用（无第三次重试）
            let chats = chat_calls(&server).await;
            let systems: Vec<String> = chats
                .iter()
                .map(|r| {
                    let v: serde_json::Value = r.body_json().expect("chat body JSON");
                    v["messages"][0]["content"].as_str().unwrap().to_string()
                })
                .collect();
            assert_eq!(
                systems,
                vec![
                    QA_SYSTEM_PROMPT.to_string(),
                    QA_SYSTEM_PROMPT.to_string(),
                    JUDGE_SYSTEM_PROMPT.to_string(),
                    QA_SYSTEM_PROMPT.to_string(),
                    QA_SYSTEM_PROMPT.to_string(),
                ],
                "重试一次封顶；跳过问无 judge 调用"
            );
            // judge 收到的是问 1 重试后的正文（空首答不进判分）
            let judge_body: serde_json::Value = chats[2].body_json().expect("judge body JSON");
            assert!(
                judge_body["messages"][1]["content"]
                    .as_str()
                    .unwrap()
                    .contains("ans"),
                "judge user 含重试后的生成答案"
            );
            // 检索指标不受 QA 链影响（两问都照常打分；hits = echo ids）
            let r5 = report
                .subsets
                .all
                .recall_by_k
                .iter()
                .find(|r| r.k == 5)
                .unwrap();
            assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
            // 两汇总行格式锁（重试提示 / 跳过计数）
            assert_eq!(
                qa_gen_retry_note("唯一正文编号"),
                "note: qa-judge gen empty content, retrying once (query \"唯一正文编号\")"
            );
            assert_eq!(
                qa_gen_empty_skip_line(2),
                "qa-judge: 2 queries skipped (empty content after retry)"
            );
        });
    }

    /// 测④（M29 前置校验）：数据集 queries 无 answer + --qa-judge 开 →
    /// 明确报错（文案含 "answer"），评测不跑（零播种零检索）。
    #[test]
    fn qa_judge_without_answer_errors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_n(4); // 无 answer（synth 形态同）
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            let err = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)),
            )
            .await
            .unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("answer"), "文案含 answer 字样：{msg}");
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, "POST", "/api/memories"),
                0,
                "校验失败不得播种"
            );
            assert_eq!(
                count_requests(&reqs, "GET", "/api/search"),
                0,
                "校验失败不得进打分"
            );
        });
    }

    /// M29 T1 fix（缺 answer 的 QA 跳过语义）：LOCOMO 原始 444 条 qa 无
    /// answer（adversarial 类数据本性）——部分缺失时缺 answer 查询跳过
    /// QA 链（不进 QA 分母、chat 零调用），检索打分照常（两查询都进
    /// recall 分母）；有 answer 查询照常生成/判分。
    #[test]
    fn qa_judge_partial_no_answer_skips_qa_not_retrieval() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let mut ds = dataset_n(4); // 2 查询
            ds.cases[0].answer = Some("gold-0".to_string());
            // cases[1] 无 answer → QA 链跳过
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)),
            )
            .await
            .unwrap();
            // QA 只跑 cases[0]：n=1、满分、零 parse fail
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.n, 1, "缺 answer 查询不进 QA 分母：{q:?}");
            assert!((q.score - 1.0).abs() < 1e-9);
            assert_eq!(q.judge_parse_fail, 0);
            // 检索打分两查询照常（echo ids → all.n=2、recall@5=1.0）
            assert_eq!(report.subsets.all.n, 2, "检索打分不受 QA skip 影响");
            let r5 = report
                .subsets
                .all
                .recall_by_k
                .iter()
                .find(|r| r.k == 5)
                .unwrap();
            assert!((r5.recall - 1.0).abs() < 1e-9, "实际 {}", r5.recall);
            // chat 只发生在有 answer 的查询：1 × (gen + judge)
            assert_eq!(
                chat_calls(&server).await.len(),
                2,
                "缺 answer 查询零 chat 调用"
            );
            // skip 计数行格式（stderr；libtest 捕获不可断，构造函数锁）
            assert_eq!(qa_skip_line(1), "qa-judge: 1 queries skipped (no answer)");
        });
    }

    /// 零漂移锁（M29）：旗标关（qa=None）→ 报告 JSON 逐字节不含 qa_judge
    /// 键（serde skip_serializing_if）。
    #[test]
    fn qa_judge_flag_off_report_json_has_no_key() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                None,
            )
            .await
            .unwrap();
            assert!(report.qa_judge.is_none());
            let json = serde_json::to_string(&report).unwrap();
            assert!(!json.contains("qa_judge"), "缺省报告零漂移：{json}");
            // M37 per_query 同锁：键在 qa_judge 块内，块不在键不在
            assert!(
                !json.contains("per_query"),
                "per_query 随 qa_judge 缺席：{json}"
            );
        });
    }

    /// chat 配置解析（控制者裁定：LINGTAI_EVAL_EXTRA_TOML 同源 [llm.chat]）：
    /// 缺 env 内容 / 无 chat 段 → 报错文案含 LINGTAI_EVAL_EXTRA_TOML 与
    /// [llm.chat] 指引；合法段全键解析且未知节忽略；坏 TOML 报错。
    /// 纯函数注入字符串（不写 LINGTAI_EVAL_EXTRA_TOML env——R2 竞态教训）。
    #[test]
    fn qa_chat_cfg_guidance_and_parse() {
        for bad in ["", "   ", "[search]\nrrf_k = 60\n"] {
            let err = qa_chat_cfg(bad).unwrap_err();
            let msg = format!("{err:#}");
            assert!(msg.contains("LINGTAI_EVAL_EXTRA_TOML"), "指 env：{msg}");
            assert!(msg.contains("[llm.chat]"), "指配置段：{msg}");
        }
        let cfg = qa_chat_cfg(
            "[llm.chat]\nbase_url = \"http://127.0.0.1:8000/v1\"\nmodel = \"qwen3-32b\"\n\
             api_key = \"sk-x\"\nenable_thinking = false\n\n[search]\nrrf_k = 60\n",
        )
        .unwrap();
        assert_eq!(cfg.base_url, "http://127.0.0.1:8000/v1");
        assert_eq!(cfg.model, "qwen3-32b");
        assert_eq!(cfg.api_key.as_deref(), Some("sk-x"));
        assert_eq!(cfg.enable_thinking, Some(false), "思考模式透传");
        assert!(qa_chat_cfg("[llm.chat\nbroken").is_err(), "坏 TOML 报错");
    }

    /// answer 前置守卫 + judge 解析三态 + 上下文拼接 + 进度行格式的纯函数锁。
    #[test]
    fn qa_pure_helpers_locks() {
        // ensure_qa_answers（M29 T1 fix 语义）：有效 answer 为 0 才拒
        //（全缺/全空白）；部分缺失放行（缺 answer 查询走按查询 skip，
        // 见 qa_judge_partial_no_answer_skips_qa_not_retrieval）
        let mut ds = dataset_n(4); // 恒 2 查询
        let err = ensure_qa_answers(&ds).unwrap_err();
        assert!(format!("{err:#}").contains("answer"));
        for c in &mut ds.cases {
            c.answer = Some("a".to_string());
        }
        assert!(ensure_qa_answers(&ds).is_ok());
        ds.cases[0].answer = Some("  ".to_string());
        assert!(
            ensure_qa_answers(&ds).is_ok(),
            "部分空白放行（skip 语义）——另一查询仍有效"
        );
        ds.cases[1].answer = None;
        assert!(
            ensure_qa_answers(&ds).is_err(),
            "空白 + 缺失 = 0 条有效仍拒"
        );
        for c in &mut ds.cases {
            c.answer = None;
        }
        assert!(ensure_qa_answers(&ds).is_err(), "全缺仍拒（synth 形态）");

        // skip 计数行格式（eprintln 走 libtest 捕获，构造函数锁）
        assert_eq!(qa_skip_line(3), "qa-judge: 3 queries skipped (no answer)");

        // 上下文收窄提示行格式（--k max < 5 时；spec §12.25 注记）
        assert_eq!(
            qa_context_narrowed_note(3),
            "note: --k max < 5 → QA context narrowed to 3 hits"
        );

        // parse_judge 三态：严格 "0"/"1"（trim 后），其余按 0 + fail
        assert_eq!(parse_judge("1"), (1.0, true));
        assert_eq!(parse_judge(" 0\n"), (0.0, true));
        assert_eq!(parse_judge("垃圾"), (0.0, false));
        assert_eq!(parse_judge("1."), (0.0, false));
        assert_eq!(parse_judge("maybe correct"), (0.0, false));

        // qa_context：前 QA_CONTEXT_TOP 条 title+body 拼接（title 缺省仅 body）
        let mk = |id: &str, title: Option<&str>, body: &str| MemoryDto {
            id: id.to_string(),
            type_: "episodic".to_string(),
            scope: "team:eng".to_string(),
            title: title.map(str::to_string),
            body: body.to_string(),
            confidence: 0.5,
            status: "active".to_string(),
            tags: vec![],
            sources: vec![],
            modified_at: "2026-11-21T00:00:00Z".to_string(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        };
        let two = vec![mk("a", Some("T"), "B1"), mk("b", None, "B2")];
        assert_eq!(
            qa_context(&two, false, &[], QA_CONTEXT_TOP),
            "T\nB1\n---\nB2"
        );
        let seven: Vec<_> = (0..7)
            .map(|i| mk("x", None, &format!("body-{i}")))
            .collect();
        let ctx = qa_context(&seven, false, &[], QA_CONTEXT_TOP);
        for i in 0..QA_CONTEXT_TOP {
            assert!(ctx.contains(&format!("body-{i}")), "top-5 内：{ctx}");
        }
        assert!(!ctx.contains("body-5"), "第 6 条不进上下文：{ctx}");
        assert!(!ctx.contains("body-6"), "第 7 条不进上下文：{ctx}");

        // M33/M35 --qa-context-date：每条证据块前缀 [YYYY-MM-DD]（M35 起
        // 日期源 = 事件时间回溯结果，dates 与命中窗口平行——title 条前缀
        // 在整个 title+body 块之前；None = 该条无前缀不猜日期）
        let ds = |a: Option<&str>, b: Option<&str>| [a.map(str::to_string), b.map(str::to_string)];
        assert_eq!(
            qa_context(
                &two,
                true,
                &ds(Some("2026-03-15"), Some("2026-03-16")),
                QA_CONTEXT_TOP
            ),
            "[2026-03-15] T\nB1\n---\n[2026-03-16] B2",
            "逐命中独立日期前缀"
        );
        assert_eq!(
            qa_context(&two, true, &ds(None, Some("2026-03-16")), QA_CONTEXT_TOP),
            "T\nB1\n---\n[2026-03-16] B2",
            "无日期命中不加前缀（不猜日期）"
        );
        // 旗标关：dates 不参与（零漂移）
        assert_eq!(
            qa_context(&two, false, &ds(Some("2026-03-15"), None), QA_CONTEXT_TOP),
            "T\nB1\n---\nB2"
        );

        // M35 汇总行格式（eprintln 走 libtest 捕获，构造函数锁）
        assert_eq!(
            qa_context_date_skip_line(3),
            "qa-context-date: 3 hits without event date"
        );

        // 进度行格式（eprintln 走 libtest 捕获，构造函数锁）
        assert_eq!(qa_progress_line(100, 250), "qa-judge: 100/250 done");
    }

    // ---- M33 Task 1：--qa-context-date（QA 上下文日期前缀）+ by_subset 分层 ----

    /// 测①（R-M33-5：分层随 --qa-judge 恒出、日期仍旗标控）：context_date
    /// 关 + --qa-judge 开 → 生成调用捕获的 user prompt 无 `[YYYY-MM-DD]`
    /// 日期前缀（hits 明明带 modified_at），而 by_subset **在**（分层是
    /// qa_judge 报告面的 additive 键，不挂日期旗标——base/rerank 臂无
    /// 日期前缀也拿得到 cat2 分层对照）。零漂移锁 = qa 关时 qa_judge 键
    /// 整体不出的 M29 缺省报告断言（不受本测影响）。
    #[test]
    fn qa_context_date_off_no_prefix_but_by_subset_present() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let mut ds = dataset_with_answers(4);
            // 首查询挂 cat2 子集（分层桶有实料可断；次查询仍无 subset 哨兵）
            ds.cases[0].subset = "cat2".to_string();
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)), // context_date 关（缺省）
            )
            .await
            .unwrap();
            // 生成 user 无日期前缀：hits 的 modified_at（2026-11-21）不出现
            for (i, r) in chat_calls(&server).await.iter().enumerate() {
                if i % 2 == 0 {
                    let v: serde_json::Value = r.body_json().expect("chat body JSON");
                    let user = v["messages"][1]["content"].as_str().unwrap();
                    assert!(!user.contains("2026-11-21"), "旗标关不得有日期：{user}");
                    assert!(!user.contains('['), "旗标关上下文无前缀语法：{user}");
                }
            }
            // M35 零漂移锁：旗标关不得发回溯请求（--qa-context-date 独占
            // 回溯通道开关）
            let reqs = server.received_requests().await.unwrap();
            assert!(
                reqs.iter()
                    .all(|r| !r.url.path().starts_with("/api/transcripts/")),
                "旗标关零回溯调用"
            );
            // 报告：qa_judge 在且 by_subset 在（R-M33-5：分层随 --qa-judge
            // 恒出）——cat2 桶 1.0/1，无 subset 查询不进桶
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
            let cat2 = by.get("cat2").expect("cat2 桶（旗标关也在）");
            assert!((cat2.score - 1.0).abs() < 1e-9, "cat2 score：{cat2:?}");
            assert_eq!(cat2.n, 1);
            assert!(
                !by.contains_key(SUBSET_DEFAULT),
                "无 subset 查询不进桶：{by:?}"
            );
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"qa_judge\""), "qa_judge 键在：{json}");
            assert!(json.contains("\"by_subset\""), "by_subset 键在：{json}");
        });
    }

    /// 测②（M33 旗标开；M35 日期源事件时间化）：生成 user 每条命中前缀
    /// `[YYYY-MM-DD] `——日期取各命中 `lt:t:` 指针回溯的 transcript `at`
    /// 日期面（逐命中独立；modified_at 统一放在不同日期 2026-11-21——
    /// 其不出现即证前缀不来自行回写时间）；by_subset 按 subset 分桶累计
    /// （cat2 两查询判 1/0 → score 0.5、n 2；cat1 一查询 → 1.0/1）；无
    /// subset 查询（外部缺省 = SUBSET_DEFAULT 哨兵）不进桶但进总分母。
    #[test]
    fn qa_context_date_on_prefixes_and_by_subset() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            // 4 语料 / 4 查询：cat2 ×2、cat1 ×1、无 subset ×1（全带 answer）
            let ds = Dataset {
                turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
                memories: (0..4)
                    .map(|i| MemSeed {
                        type_: "episodic",
                        title: None,
                        body: format!("m33-body-{i:03}：temporal 语料编号 {i:03}。"),
                        tags: vec![],
                    })
                    .collect(),
                cases: vec![
                    CaseSeed {
                        query: "m33 查询 cat2 甲".to_string(),
                        subset: "cat2".to_string(),
                        gold: vec![0],
                        answer: Some("g0".to_string()),
                    },
                    CaseSeed {
                        query: "m33 查询 cat2 乙".to_string(),
                        subset: "cat2".to_string(),
                        gold: vec![1],
                        answer: Some("g1".to_string()),
                    },
                    CaseSeed {
                        query: "m33 查询 cat1".to_string(),
                        subset: "cat1".to_string(),
                        gold: vec![2],
                        answer: Some("g2".to_string()),
                    },
                    CaseSeed {
                        query: "m33 查询 无subset".to_string(),
                        subset: SUBSET_DEFAULT.to_string(), // 外部缺省哨兵 = 无 subset
                        gold: vec![3],
                        answer: Some("g3".to_string()),
                    },
                ],
            };
            // M35：命中带互异 lt:t: 指针 + personal scope（owner 反解可达）；
            // modified_at 统一放 2026-11-21（与事件时间不同——不出现即证
            // 日期源已切换）
            let hash_of = |i: usize| match i {
                0 | 2 => "aaaaaaaaaaaaaaaa",
                1 => "bbbbbbbbbbbbbbbb",
                _ => "cccccccccccccccc",
            };
            let hits: Vec<_> = ds
                .memories
                .iter()
                .enumerate()
                .map(|(i, m)| {
                    let mut v = dto_json(&echo_id(&m.body));
                    v["scope"] = serde_json::json!("personal:default");
                    v["sources"] = serde_json::json!([format!("lt:t:mac:s-1:{}", hash_of(i))]);
                    v["modified_at"] = serde_json::json!("2026-11-21T00:00:00Z");
                    v
                })
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            // 回溯 mock：三指针 → 互异 at（事件时间三日期）
            mount_transcript_at_for(
                &server,
                "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
                "2026-03-15T09:00:00Z",
            )
            .await;
            mount_transcript_at_for(
                &server,
                "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
                "2026-03-16T10:30:00Z",
            )
            .await;
            mount_transcript_at_for(
                &server,
                "lt:t:mac:s-1:cccccccccccccccc",
                "2026-03-17T23:59:59Z",
            )
            .await;
            // judge 按查询序（串行链）：cat2甲=1、cat2乙=0、cat1=1、无subset=1
            mount_chat_qa(
                &server,
                "ans",
                vec![
                    "1".to_string(),
                    "0".to_string(),
                    "1".to_string(),
                    "1".to_string(),
                ],
            )
            .await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "external",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, true, false, false)), // M33 旗标开
            )
            .await
            .unwrap();
            // 总分母含无 subset 查询：(1+0+1+1)/4 = 0.75
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.n, 4);
            assert!((q.score - 0.75).abs() < 1e-9, "总分母含 nosub：{q:?}");
            // by_subset：cat2 0.5/2、cat1 1.0/1；无 SUBSET_DEFAULT 桶
            let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
            assert_eq!(by.len(), 2, "只 cat2/cat1 两桶：{by:?}");
            let cat2 = by.get("cat2").expect("cat2 桶");
            assert!((cat2.score - 0.5).abs() < 1e-9, "cat2 score：{cat2:?}");
            assert_eq!(cat2.n, 2);
            let cat1 = by.get("cat1").expect("cat1 桶");
            assert!((cat1.score - 1.0).abs() < 1e-9, "cat1 score：{cat1:?}");
            assert_eq!(cat1.n, 1);
            assert!(
                !by.contains_key(SUBSET_DEFAULT),
                "无 subset 查询不进桶：{by:?}"
            );
            // 报告 JSON 含 by_subset 键与桶名
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"by_subset\""), "by_subset 键在：{json}");
            assert!(json.contains("\"cat2\""), "桶名进 JSON：{json}");
            // 生成 user：每条命中前缀 [YYYY-MM-DD] + 体文（三事件日期各自
            // 出现）；modified_at 日期（2026-11-21）不出现——日期源是事件时间
            for u in gen_users(&server).await {
                assert!(u.contains("[2026-03-15] mock body"), "前缀+体文：{u}");
                assert!(u.contains("[2026-03-16] mock body"), "逐命中日期：{u}");
                assert!(u.contains("[2026-03-17] mock body"), "逐命中日期：{u}");
                assert!(!u.contains("2026-11-21"), "行回写时间不得进前缀：{u}");
            }
        });
    }

    // ---- M35 Task 1：--qa-context-date 日期源事件时间化（回溯三态） ----

    /// 测①（M35 回溯成功 → 事件时间）：命中带 `lt:t:` 指针 + personal
    /// scope、回溯端点回 exact + at → 生成 user 的证据块前缀 = at 日期面
    /// （modified_at 日期不出现——两层时间错位的修正面）。
    #[test]
    fn qa_context_date_uses_transcript_event_time() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| {
                    let mut v = dto_json(&echo_id(&m.body));
                    v["scope"] = serde_json::json!("personal:default");
                    v["sources"] = serde_json::json!(["lt:t:mac:s-1:aaaaaaaaaaaaaaaa"]);
                    v
                })
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_transcript_at_for(
                &server,
                "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
                "2026-03-15T09:00:00Z",
            )
            .await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            eval_body(
                &mock_backend(&server),
                &ds,
                "external",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, true, false, false)),
            )
            .await
            .unwrap();
            let users = gen_users(&server).await;
            assert!(!users.is_empty(), "QA 链应有生成调用");
            for u in &users {
                assert!(u.contains("[2026-03-15] mock body"), "事件时间前缀：{u}");
                assert!(!u.contains("2026-11-21"), "modified_at 日期不得出现：{u}");
            }
        });
    }

    /// 测②（M35 无指针 → 无前缀）：sources 无 `lt:t:` 指针 → 不回表
    /// （/api/transcripts 零请求）、无前缀（不猜日期、不回落 modified_at）。
    #[test]
    fn qa_context_date_without_pointer_no_prefix() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| {
                    let mut v = dto_json(&echo_id(&m.body));
                    v["sources"] = serde_json::json!(["lt:file:x.md"]);
                    v
                })
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            eval_body(
                &mock_backend(&server),
                &ds,
                "external",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, true, false, false)),
            )
            .await
            .unwrap();
            for u in gen_users(&server).await {
                assert!(!u.contains('['), "无指针命中不加前缀：{u}");
                assert!(!u.contains("2026-11-21"), "不回落 modified_at：{u}");
            }
            let reqs = server.received_requests().await.unwrap();
            assert!(
                reqs.iter()
                    .all(|r| !r.url.path().starts_with("/api/transcripts/")),
                "无指针不得发回溯请求（owner 反解失败同款零请求）"
            );
        });
    }

    /// 测③（M35 回溯 missing → 无前缀）：指针在场但端点回 missing（会话
    /// 无行）→ 无前缀（不猜日期、不回落 modified_at）。
    #[test]
    fn qa_context_date_missing_transcript_no_prefix() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| {
                    let mut v = dto_json(&echo_id(&m.body));
                    v["scope"] = serde_json::json!("personal:default");
                    v["sources"] = serde_json::json!(["lt:t:mac:s-1:aaaaaaaaaaaaaaaa"]);
                    v
                })
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            // 回溯端点恒回 200 + status=missing（内容键缺席）
            Mock::given(method("GET"))
                .and(path_regex(r"^/api/transcripts/"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(serde_json::json!({"status": "missing"})),
                )
                .mount(&server)
                .await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            eval_body(
                &mock_backend(&server),
                &ds,
                "external",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, true, false, false)),
            )
            .await
            .unwrap();
            for u in gen_users(&server).await {
                assert!(!u.contains('['), "missing 指针不加前缀：{u}");
                assert!(!u.contains("2026-11-21"), "不回落 modified_at：{u}");
            }
        });
    }

    // ---- M36 Task 2：--qa-bootstrap-context（A3-1 消费层分层模拟） ----

    /// M36 测试 dto：id + type + body 可指定（上下文顺序 / type 过滤面的
    /// 断言锚——[`dto_json`] 的 body 恒 "mock body" 不可区分）。
    fn dto_typed(id: &str, type_: &str, body: &str) -> serde_json::Value {
        let mut v = dto_json(id);
        v["type"] = serde_json::json!(type_);
        v["body"] = serde_json::json!(body);
        v
    }

    /// [`dto_typed`] 的 Rust 形态（合并语义纯函数测试直接喂 MemoryDto）。
    fn dto_of(id: &str, body: &str) -> MemoryDto {
        serde_json::from_value(dto_typed(id, "episodic", body)).unwrap()
    }

    /// M36 组合路径测试 dto：[`dto_typed`] + personal scope + `lt:t:` 指针
    ///（--qa-context-date 回溯可达——事件日期前缀的断言锚）。
    fn dto_with_pointer(id: &str, type_: &str, body: &str, ptr: &str) -> serde_json::Value {
        let mut v = dto_typed(id, type_, body);
        v["scope"] = serde_json::json!("personal:default");
        v["sources"] = serde_json::json!([ptr]);
        v
    }

    /// M36 /api/search 的 type 分派 mock（`with_priority(1)` 盖过
    /// [`mount_eval_surface`] 的通用 search mock——wiremock 同优先级先挂
    /// 者胜）：`type=user` → user 命中集、`type=semantic` → semantic 命中
    /// 集、无 type 参数 → main 命中集（主路）。
    async fn mount_search_by_type(
        server: &MockServer,
        main: Vec<serde_json::Value>,
        user: Vec<serde_json::Value>,
        semantic: Vec<serde_json::Value>,
    ) {
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .respond_with(move |req: &MockRequest| {
                let q = req.url.query().unwrap_or_default();
                let hits = if q.contains("type=user") {
                    &user
                } else if q.contains("type=semantic") {
                    &semantic
                } else {
                    &main
                };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "hits": hits }))
            })
            // priority 1 盖过 mount_eval_surface 的通用 search mock
            //（wiremock 同优先级先挂者胜，with_priority 挂在 Mock 上）
            .with_priority(1)
            .mount(server)
            .await;
    }

    /// /api/search 请求里指定 type 参数的计数（type 过滤调用面的形状锁）。
    fn count_search_with_type(reqs: &[MockRequest], type_: &str) -> usize {
        reqs.iter()
            .filter(|r| {
                r.method.as_str() == "GET"
                    && r.url.path() == "/api/search"
                    && r.url
                        .query()
                        .unwrap_or_default()
                        .contains(&format!("type={type_}"))
            })
            .count()
    }

    /// 测①（M36 旗标开）：每 QA 查询主检索后追加两路 type 过滤检索
    /// （type=user / type=semantic 各一次、limit=3——wire 形状锁）；前置
    /// 命中按 id 去重（user 路位次保留，semantic 路与主路的重叠 id 删）
    /// 后**前置于**主路命中进 QA 上下文（顺序锁：user 路 → semantic 路 →
    /// 主路）；检索打分不受前置路影响（ranked = 主路序——merged 序若
    /// 泄漏进打分，MRR 从 2/3 掉到 0.35，可判别）；报告
    /// qa_judge.bootstrap_context = true。
    #[test]
    fn qa_bootstrap_context_on_prepends_and_dedups() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            // 4 语料（echo ids E0..E3）/ 2 查询（gold [0,1] / [2]，全带
            // answer → 都进 QA 链）
            let ds = dataset_with_answers(4);
            let (e0, e1, e2) = (
                echo_id(&ds.memories[0].body),
                echo_id(&ds.memories[1].body),
                echo_id(&ds.memories[2].body),
            );
            // 主路：E0/E1/E2（body 可区分——只有 ids 进打分，进上下文的
            // 是 dto body）；user 路：boot-user-A + E0（与主路重叠）；
            // semantic 路：boot-sem-C + E0（再重叠——路间去重面）。
            // 合并窗 = [boot-user-A, E0(user 路 body), boot-sem-C, E1, E2]
            let main = vec![
                dto_typed(&e0, "episodic", "main-body-0"),
                dto_typed(&e1, "episodic", "main-body-1"),
                dto_typed(&e2, "episodic", "main-body-2"),
            ];
            let user = vec![
                dto_typed("boot-user-A", "user", "user 高层画像 A"),
                dto_typed(&e0, "user", "E0 用户层复述"),
            ];
            let semantic = vec![
                dto_typed("boot-sem-C", "semantic", "semantic 机制结论 C"),
                dto_typed(&e0, "semantic", "E0 语义层复述"),
            ];
            let server = MockServer::start().await;
            mount_eval_surface(&server, main.clone(), 0).await;
            mount_search_by_type(&server, main, user, semantic).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, false, true, false)), // M36 旗标开
            )
            .await
            .unwrap();
            // 请求形状：两查询各发 user / semantic 路一次（limit=3）；
            // 无 type 的主路检索 = 查询 2 + scope 探针 1
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(count_search_with_type(&reqs, "user"), 2, "user 路/查询一次");
            assert_eq!(
                count_search_with_type(&reqs, "semantic"),
                2,
                "semantic 路/查询一次"
            );
            for r in reqs.iter().filter(|r| {
                r.method.as_str() == "GET"
                    && r.url.path() == "/api/search"
                    && r.url.query().unwrap_or_default().contains("type=")
            }) {
                assert!(
                    r.url.query().unwrap_or_default().contains("limit=3"),
                    "前置路 top-3：{:?}",
                    r.url.query()
                );
            }
            assert_eq!(
                reqs.iter()
                    .filter(|r| {
                        r.method.as_str() == "GET"
                            && r.url.path() == "/api/search"
                            && !r.url.query().unwrap_or_default().contains("type=")
                    })
                    .count(),
                ds.cases.len() + 1,
                "主路检索照常 = 查询数 + scope 探针"
            );
            // 上下文顺序 + 去重：user 路 → E0（user 路 body——重叠 id 保
            // 前置位）→ semantic 路 → 主路剩余（E0 主路位删除 →
            // main-body-0 不出现；路间重复 → 语义层复述不出现）
            let users = gen_users(&server).await;
            assert_eq!(users.len(), ds.cases.len(), "每 QA 查询一次生成调用");
            for u in &users {
                let pos = |needle: &str| {
                    u.find(needle)
                        .unwrap_or_else(|| panic!("{needle} 不在：{u}"))
                };
                assert!(
                    pos("user 高层画像 A") < pos("E0 用户层复述"),
                    "user 路在前：{u}"
                );
                assert!(
                    pos("E0 用户层复述") < pos("semantic 机制结论 C"),
                    "semantic 路次之：{u}"
                );
                assert!(
                    pos("semantic 机制结论 C") < pos("main-body-1"),
                    "主路剩余垫后：{u}"
                );
                assert_eq!(
                    u.matches("E0 用户层复述").count(),
                    1,
                    "重叠 id 只保前置位一份：{u}"
                );
                assert!(!u.contains("main-body-0"), "主路重叠位删除：{u}");
                assert!(!u.contains("E0 语义层复述"), "路间重复去重：{u}");
            }
            // 检索打分不受影响：ranked = 主路 [E0,E1,E2]——q1 首位 gold
            // （MRR 1.0）、q2 gold 第 3 位（1/3）→ all MRR = 2/3；若合并窗
            // 泄漏进 ranked，首 gold 位移（0.5 / 0.2 → 均值 0.35）即露馅
            let all = &report.subsets.all;
            assert!(
                (all.mrr - 2.0 / 3.0).abs() < 1e-9,
                "主路序打分：{}",
                all.mrr
            );
            let r5 = all.recall_by_k.iter().find(|r| r.k == 5).unwrap();
            assert!((r5.recall - 1.0).abs() < 1e-9, "recall 照常：{}", r5.recall);
            // 报告键：qa_judge.bootstrap_context = true（additive，旗标开才出）
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.bootstrap_context, Some(true));
            assert_eq!(q.n, ds.cases.len(), "QA 分母照常");
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"bootstrap_context\""), "键进 JSON：{json}");
        });
    }

    /// 测②（M36 旗标关 = 零漂移）：--qa-judge 开而 bootstrap 关 → 零
    /// type 过滤检索调用（/api/search 无一带 type 参数）、报告无
    /// bootstrap_context 键（additive 键只在旗标开出现）。
    #[test]
    fn qa_bootstrap_context_off_zero_new_calls_or_keys() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)), // bootstrap 关（缺省）
            )
            .await
            .unwrap();
            let reqs = server.received_requests().await.unwrap();
            assert!(
                count_search_with_type(&reqs, "user") == 0
                    && count_search_with_type(&reqs, "semantic") == 0,
                "旗标关零 type 过滤调用"
            );
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert!(q.bootstrap_context.is_none(), "旗标关无 additive 键");
            let json = serde_json::to_string(&report).unwrap();
            assert!(!json.contains("bootstrap_context"), "报告零新键：{json}");
        });
    }

    /// 测①′（M36 T2 fix Low-1：组合路径）：--qa-bootstrap-context 与
    /// --qa-context-date 同开——日期回溯窗吃**合并后**窗口：前置路命中
    ///（带 `lt:t:` 指针）也拿事件日期前缀（回溯窗若退回主路窗口，前置
    /// 路命中不在主路 → 前缀整体消失——本测即红，防接线回退）；主路
    /// 命中（无指针）无前缀；两路 type 过滤调用在组合下照发。
    #[test]
    fn qa_bootstrap_context_combined_with_context_date() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4); // 2 查询全带 answer
            // 主路：echo-id 命中、无指针 → 无日期前缀（前缀只可能来自前置路）
            let main: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            // 前置路：互异指针（personal scope 可回溯）+ 互异事件日期
            let user = vec![dto_with_pointer(
                "boot-user-A",
                "user",
                "user 高层画像 A",
                "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
            )];
            let semantic = vec![dto_with_pointer(
                "boot-sem-C",
                "semantic",
                "semantic 机制结论 C",
                "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
            )];
            let server = MockServer::start().await;
            mount_eval_surface(&server, main.clone(), 0).await;
            mount_search_by_type(&server, main, user, semantic).await;
            mount_transcript_at_for(
                &server,
                "lt:t:mac:s-1:aaaaaaaaaaaaaaaa",
                "2026-03-15T09:00:00Z",
            )
            .await;
            mount_transcript_at_for(
                &server,
                "lt:t:mac:s-1:bbbbbbbbbbbbbbbb",
                "2026-03-16T10:30:00Z",
            )
            .await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat_opts(&server, true, true, false)), // 两旗标同开
            )
            .await
            .unwrap();
            // 组合不挤掉 bootstrap 面：两路 type 过滤调用照发（每查询一次）
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_search_with_type(&reqs, "user"),
                ds.cases.len(),
                "user 路在组合下照发"
            );
            assert_eq!(
                count_search_with_type(&reqs, "semantic"),
                ds.cases.len(),
                "semantic 路在组合下照发"
            );
            // 合并窗口上的日期前缀：前置路命中带 [事件日期] 前缀（日期窗
            // 吃合并窗口的直接证据）；主路命中（无指针）无前缀、不回落
            // modified_at
            let users = gen_users(&server).await;
            assert_eq!(users.len(), ds.cases.len(), "每 QA 查询一次生成调用");
            for u in &users {
                assert!(
                    u.contains("[2026-03-15] user 高层画像 A"),
                    "user 路命中的日期前缀：{u}"
                );
                assert!(
                    u.contains("[2026-03-16] semantic 机制结论 C"),
                    "semantic 路命中的日期前缀：{u}"
                );
                assert!(
                    u.find("user 高层画像 A") < u.find("mock body"),
                    "前置路命中在主路命中前：{u}"
                );
                assert!(!u.contains("] mock body"), "无指针主路不加前缀：{u}");
                assert!(!u.contains("2026-11-21"), "不回落 modified_at：{u}");
            }
            // 报告两读数面共存：bootstrap_context 键在场（context_date 无
            // 独立报告键——by_subset 恒出不受两旗标控）
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.bootstrap_context, Some(true));
        });
    }

    /// 测③（M36 合并语义纯函数锁）：前置路内部去重保先到（user 位次在
    /// semantic 前——同 id 异 body 时保 user 路的那份）；主路重叠 id 删除
    /// （前置位优先）；无重叠时前置于主路原样衔接。
    #[test]
    fn merge_bootstrap_hits_dedup_and_prepend() {
        let a = dto_of("a", "A");
        let b_user = dto_of("b", "B-user");
        let b_sem = dto_of("b", "B-sem");
        let c = dto_of("c", "C");
        let b_main = dto_of("b", "B-main");
        let d = dto_of("d", "D");
        let merged = merge_bootstrap_hits(
            &[a.clone(), b_user.clone(), b_sem, c.clone()],
            &[b_main, d.clone()],
        );
        let ids: Vec<&str> = merged.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c", "d"], "去重 + 前置 + 主路衔接");
        assert_eq!(merged[1].body, "B-user", "重叠 id 保留先到（user 路位次）");
        // 空前置路 = 主路原样（旗标开的空命中退化面）
        let only_main = merge_bootstrap_hits(&[], &[a, c]);
        assert_eq!(only_main.len(), 2);
    }

    // ---- M37 Task 2：qa_judge.per_query 逐查询分数（R-M37-3；M38 改 opt-in） ----

    /// 测①（M37 R-M37-3；M38 起改双开形态）：--qa-judge --qa-per-query
    /// 双开 → 报告含 per_query 数组——长度 = n（进 QA 链查询数）；HTTP
    /// 400 skip 的 idx 缺席（idx = dataset.queries 下标，事后 join 按它
    /// 对齐源 dataset 行）；parse fail 条目 score=0.0（与总分「非法输出
    /// 按 0 计不剔分母」同口径）；subset 值与 by_subset 键一致（无
    /// subset = SUBSET_DEFAULT 哨兵原样记录——by_subset 桶不收，本数组
    /// 照记，分母与总分 n 同口径）；JSON 字段形状 idx/subset/score。
    /// 旗标关 = 无键由 qa_judge_flag_off_report_json_has_no_key 锁；
    /// 仅 --qa-judge（per_query 缺省关）无键由
    /// qa_per_query_opt_in_off_report_json_has_no_key 锁（M38）。
    #[test]
    fn qa_per_query_scores_in_report() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            // 4 查询：idx0 cat2 判 1；idx1 cat2 检索 400 → skip（下标缺席）；
            // idx2 cat1 judge 回 "垃圾" → parse fail 按 0 计；idx3 无 subset
            // （哨兵）判 0
            let ds = Dataset {
                turns: Vec::new(), // M91 T7：测试数据集无轮 origin（全兜底）
                memories: (0..4)
                    .map(|i| MemSeed {
                        type_: "episodic",
                        title: None,
                        body: format!("m37-body-{i:03}：per-query 分数语料编号 {i:03}。"),
                        tags: vec![],
                    })
                    .collect(),
                cases: vec![
                    CaseSeed {
                        query: "m37 查询 cat2 甲".to_string(),
                        subset: "cat2".to_string(),
                        gold: vec![0],
                        answer: Some("g0".to_string()),
                    },
                    CaseSeed {
                        query: "m37 查询 cat2 乙 10:30".to_string(),
                        subset: "cat2".to_string(),
                        gold: vec![1],
                        answer: Some("g1".to_string()),
                    },
                    CaseSeed {
                        query: "m37 查询 cat1".to_string(),
                        subset: "cat1".to_string(),
                        gold: vec![2],
                        answer: Some("g2".to_string()),
                    },
                    CaseSeed {
                        query: "m37 查询 无subset".to_string(),
                        subset: SUBSET_DEFAULT.to_string(), // 无 subset 哨兵
                        gold: vec![3],
                        answer: Some("g3".to_string()),
                    },
                ],
            };
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            // idx1 检索 400（查询语法类 skip 面）：query_param 精确匹配 +
            // with_priority(1) 盖过 mount_eval_surface 的通用 search mock
            //（mount_search_by_type 同款手法）
            Mock::given(method("GET"))
                .and(path("/api/search"))
                .and(query_param("q", &ds.cases[1].query))
                .respond_with(ResponseTemplate::new(400).set_body_string("query syntax"))
                .with_priority(1)
                .mount(&server)
                .await;
            // judge 按进链序（串行链）：idx0=1、idx2=垃圾（parse fail）、
            // idx3=0
            mount_chat_qa(
                &server,
                "ans",
                vec!["1".to_string(), "垃圾".to_string(), "0".to_string()],
            )
            .await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "external",
                &[5],
                "bm25",
                0,
                None,
                0,
                // M38 双开形态：--qa-judge --qa-per-query（per_query 旋钮开）
                None,
                Some(&qa_chat_opts(&server, false, false, true)),
            )
            .await
            .unwrap();
            // 进链 3 查询（400-skip 不进分母）
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.n, 3);
            // 长度 = n；idx 序 = 进链序（dataset 行序），400-skip 的 1 缺席
            let pq = q.per_query.as_ref().expect("双开 → per_query 在场");
            assert_eq!(pq.len(), q.n, "per_query 长度 = 进链查询数：{pq:?}");
            let idxs: Vec<usize> = pq.iter().map(|e| e.idx).collect();
            assert_eq!(idxs, vec![0, 2, 3], "400-skip 的 idx 缺席：{pq:?}");
            assert_eq!(report.dataset.skipped_queries, 1);
            // 数值与 subset：idx0 判 1 / idx2 parse fail 按 0 / idx3 判 0
            assert_eq!(pq[0].subset, "cat2");
            assert!((pq[0].score - 1.0).abs() < 1e-9, "idx0 满分：{pq:?}");
            assert_eq!(pq[1].subset, "cat1");
            assert_eq!(pq[1].score, 0.0, "parse fail 条目 score=0.0：{pq:?}");
            assert_eq!(q.judge_parse_fail, 1);
            assert_eq!(
                pq[2].subset, SUBSET_DEFAULT,
                "无 subset 哨兵原样记录：{pq:?}"
            );
            assert_eq!(pq[2].score, 0.0);
            // subset 值与 by_subset 键一致（哨兵不进桶但有实键必有桶）
            let by = q.by_subset.as_ref().expect("by_subset 随 --qa-judge 恒出");
            for e in pq {
                if e.subset != SUBSET_DEFAULT {
                    assert!(by.contains_key(&e.subset), "{} 应有桶：{by:?}", e.subset);
                }
            }
            assert!(!by.contains_key(SUBSET_DEFAULT), "哨兵不进桶：{by:?}");
            // JSON 形状：per_query 数组，元素恰 idx/subset/score 三字段
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"per_query\""), "per_query 键在：{json}");
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            let arr = v["qa_judge"]["per_query"].as_array().expect("数组形态");
            assert_eq!(arr.len(), 3);
            for e in arr {
                let mut keys: Vec<&str> = e
                    .as_object()
                    .expect("对象元素")
                    .keys()
                    .map(|k| k.as_str())
                    .collect();
                keys.sort_unstable();
                assert_eq!(keys, vec!["idx", "score", "subset"], "字段形状：{e}");
                assert!(e["idx"].is_u64(), "idx 数值型：{e}");
                assert!(e["subset"].is_string(), "subset 字符串：{e}");
                assert!(e["score"].is_number(), "score 数值型：{e}");
            }
        });
    }

    /// 测②（M38 opt-in 锁）：仅 --qa-judge（--qa-per-query 缺省关）→
    /// 报告含 qa_judge 块但 **无 per_query 键**（收集链恒收集，构造门置
    /// None + skip_serializing_if——体积面收窄的目的态，报告回到 M37 前
    /// 形态）；其余 qa_judge 读数（score/n/by_subset）不受影响。
    #[test]
    fn qa_per_query_opt_in_off_report_json_has_no_key() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)), // 仅 --qa-judge（per_query 旋钮缺省关）
            )
            .await
            .unwrap();
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert!(
                q.per_query.is_none(),
                "仅 --qa-judge → per_query None：{q:?}"
            );
            assert_eq!(q.n, ds.cases.len(), "其余 QA 读数不受影响");
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"qa_judge\""), "qa_judge 块在：{json}");
            assert!(
                !json.contains("\"per_query\""),
                "仅 --qa-judge 无 per_query 键：{json}"
            );
        });
    }

    /// 测③（M38 R-M38-2 旗标依赖锁）：仅 --qa-per-query（无 --qa-judge）
    /// → execute 明确报错（per_query 语义依赖 QA 链——错误文案带旗标与
    /// 原因指引，与 --embedding-* 成对校验同族）；execute 顶层校验早
    /// 失败——不解析数据集、不起 serve、不读 env。
    #[test]
    fn qa_per_query_without_qa_judge_errors() {
        let err = execute(EvalArgs {
            suite: "synth-zh-100".to_string(),
            dataset_file: None,
            dataset_format: EvalDatasetFormat::Auto,
            k: vec![5, 20],
            embedding_url: None,
            embedding_model: None,
            json: false,
            seed: 42,
            adopt: 0,
            data_dir: None,
            warmup_secs: 0,
            pg_dsn: None,    // --pg-dsn 未给（sqlite 形态）
            qa_judge: false, // --qa-judge 关
            qa_context_date: false,
            qa_bootstrap_context: false,
            qa_per_query: true,             // 仅 --qa-per-query
            qa_context_top: None,           // --qa-context-top 未给
            qa_transcript_ctx_budget: None, // --qa-transcript-ctx-budget 未给
            sow: SowMode::Memory,
        })
        .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.contains("--qa-per-query 需要 --qa-judge"),
            "旗标依赖文案：{msg}"
        );
        assert!(
            msg.contains("per_query 是 QA 链逐查询分数"),
            "带原因指引：{msg}"
        );
    }

    // ---- M58 Task 3：--dataset-format 接线（装载分支 / 报告 additive 三键 / answerer 计量） ----

    /// LOCOMO 官方数组形态最小样本（eval_datasets 测试同款口径缩样：
    /// 1 会话 2 轮含 1 空白轮 → 1 memory；2 QA 分属 category 1/2 →
    /// subset multi-hop / cat2；evidence 引用 D1:1；answer 透传）。
    const M58_LOCOMO_MINI: &str = r#"[
      {
        "sample_id": "conv-m58",
        "conversation": {
          "session_1": [
            {"speaker": "Janet", "dia_id": "D1:1", "text": "The stained glass lampshade sold."},
            {"speaker": "Peter", "dia_id": "D1:2", "text": "   "}
          ],
          "session_1_date_time": "2:00 pm on 3 March, 2024"
        },
        "qa": [
          {"question": "What sold?", "answer": "lampshade", "evidence": ["D1:1"], "category": 1},
          {"question": "Who spoke first?", "answer": "Janet", "evidence": ["D1:1"], "category": 2}
        ]
      }
    ]"#;

    /// LongMemEval 最小样本（单实例：轮级 has_answer gold + M58 answer
    /// 补格透传）。
    const M58_LME_MINI: &str = r#"[
      {
        "question_id": "q_1",
        "question_type": "multi-session",
        "question": "What did I cook?",
        "answer": "risotto",
        "haystack_session_ids": [3],
        "haystack_dates": ["2024-01-02"],
        "haystack_sessions": [
          [{"role": "user", "content": "I made mushroom risotto tonight.", "has_answer": true}]
        ],
        "answer_session_ids": []
      }
    ]"#;

    /// 旗标解析（M58）：四值 ValueEnum；缺省 auto（不传 = 旧行为零漂移）；
    /// 非法值 clap 拒绝；--dataset-format 须与 --dataset-file 同给（格式
    /// 属 dataset-file 面语义——无文件单给即配置性错误）；--suite 互斥经
    /// requires 传导（--dataset-file 与 --suite 的既有互斥不动）。
    #[test]
    fn eval_dataset_format_flag_parses_and_requires_dataset_file() {
        use clap::Parser;

        use crate::cli::args::{Cli, Command, EvalArgs};
        // 缺省 auto：--dataset-file 单给不传格式 = 探测路径
        let cli =
            Cli::try_parse_from(["lingtai", "eval", "--dataset-file", "/tmp/ds.json"]).unwrap();
        match cli.command {
            Command::Eval(EvalArgs { dataset_format, .. }) => {
                assert_eq!(dataset_format, EvalDatasetFormat::Auto)
            }
            other => panic!("应解析为 Eval，实际 {other:?}"),
        }
        // 四值逐一解析
        for (s, expect) in [
            ("auto", EvalDatasetFormat::Auto),
            ("lingtai", EvalDatasetFormat::Lingtai),
            ("locomo", EvalDatasetFormat::Locomo),
            ("longmemeval", EvalDatasetFormat::LongMemEval),
        ] {
            let cli = Cli::try_parse_from([
                "lingtai",
                "eval",
                "--dataset-file",
                "/tmp/ds.json",
                "--dataset-format",
                s,
            ])
            .unwrap();
            match cli.command {
                Command::Eval(EvalArgs { dataset_format, .. }) => {
                    assert_eq!(dataset_format, expect, "--dataset-format {s}")
                }
                other => panic!("应解析为 Eval，实际 {other:?}"),
            }
        }
        // 非法值 → clap 拒绝（ValueEnum 列举合法值）
        assert!(
            Cli::try_parse_from([
                "lingtai",
                "eval",
                "--dataset-file",
                "/tmp/ds.json",
                "--dataset-format",
                "mystery"
            ])
            .is_err()
        );
        // 无 --dataset-file 单给 --dataset-format → 报错
        assert!(Cli::try_parse_from(["lingtai", "eval", "--dataset-format", "locomo"]).is_err());
        // 与 --suite 同给（无文件）→ 同样报错（requires 未满足）
        assert!(
            Cli::try_parse_from([
                "lingtai",
                "eval",
                "--suite",
                "synth-zh-10",
                "--dataset-format",
                "locomo"
            ])
            .is_err()
        );
    }

    /// 断言 1：--dataset-format lingtai 与缺省 auto 对同一 lingtai 文件等价
    /// ——显式 = load_dataset_file(Lingtai) 委托 parse_dataset_file 原路径；
    /// auto = 探测顶键 memories 命中后同路。既有 dataset_file 测试不改照绿
    /// 是另一半零漂移证据。
    #[test]
    fn dataset_format_lingtai_explicit_equals_auto_equals_legacy() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(&dir, "lingtai.json", BENCH_DATASET_FIXTURE);
        let legacy = parse_dataset_file(&p).unwrap();
        let (via_auto, fmt_auto) = load_external_dataset(&p, EvalDatasetFormat::Auto).unwrap();
        let (via_explicit, fmt_explicit) =
            load_external_dataset(&p, EvalDatasetFormat::Lingtai).unwrap();
        assert_eq!(via_auto, legacy, "auto 探测命中 lingtai → 同结果");
        assert_eq!(via_explicit, legacy, "显式 lingtai → 同结果（零漂移）");
        assert_eq!(fmt_auto, "lingtai");
        assert_eq!(fmt_explicit, "lingtai");
    }

    /// 断言 3：auto 探测（不传 format）命中 locomo / longmemeval——官方
    /// 数组特征识别 + 装载产物形态（查询数 / gold 折算 / subset / answer）。
    #[test]
    fn dataset_format_auto_detects_locomo_and_longmemeval() {
        let dir = tempfile::tempdir().unwrap();
        let p_loc = fixture(&dir, "locomo.json", M58_LOCOMO_MINI);
        let (ds_loc, fmt_loc) = load_external_dataset(&p_loc, EvalDatasetFormat::Auto).unwrap();
        assert_eq!(fmt_loc, "locomo");
        // 空白轮剔除：2 轮中 1 轮空白 → 1 memory
        assert_eq!(ds_loc.memories.len(), 1);
        assert_eq!(ds_loc.cases.len(), 2);
        assert_eq!(ds_loc.cases[0].gold, vec![0], "evidence D1:1 → 语料下标 0");
        assert_eq!(ds_loc.cases[0].subset, "multi-hop");
        assert_eq!(ds_loc.cases[1].subset, "cat2");
        assert_eq!(ds_loc.cases[0].answer.as_deref(), Some("lampshade"));

        let p_lme = fixture(&dir, "lme.json", M58_LME_MINI);
        let (ds_lme, fmt_lme) = load_external_dataset(&p_lme, EvalDatasetFormat::Auto).unwrap();
        assert_eq!(fmt_lme, "longmemeval");
        assert_eq!(ds_lme.memories.len(), 1);
        assert_eq!(ds_lme.cases.len(), 1);
        // 轮级 has_answer → gold 恰该轮；answer 补格透传
        assert_eq!(ds_lme.cases[0].gold, vec![0]);
        assert_eq!(ds_lme.cases[0].answer.as_deref(), Some("risotto"));
        assert_eq!(ds_lme.cases[0].subset, "multi-session");
    }

    /// 断言 7：显式格式与文件实况不符（lingtai 文件传 locomo）→ 报错含
    /// 指引（convert 解析失败路径的文案兜底——数据源指引在转换器文案里）。
    #[test]
    fn dataset_format_explicit_mismatch_errors_with_guidance() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(&dir, "lingtai.json", BENCH_DATASET_FIXTURE);
        let err = load_external_dataset(&p, EvalDatasetFormat::Locomo).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("LOCOMO"), "转换器语境化报错：{msg}");
        assert!(msg.contains("数据源"), "带数据源指引：{msg}");
    }

    /// 断言 2：--dataset-format locomo 小样本 → 报告 dataset.format ==
    /// "locomo" + 查询数 / gold 断言（沿 Task 2 测试同款小样本口径）。
    /// e2e：装载 → 临时 serve 播种打分全流程 → 溯源键落地。
    #[test]
    fn locomo_dataset_reports_format_key_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(&dir, "locomo.json", M58_LOCOMO_MINI);
        let (dataset, fmt) = load_external_dataset(&p, EvalDatasetFormat::Locomo).unwrap();
        assert_eq!(fmt, "locomo");
        assert_eq!(
            dataset
                .cases
                .iter()
                .map(|c| c.gold.clone())
                .collect::<Vec<_>>(),
            vec![vec![0], vec![0]]
        );
        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(run_eval_with_bin(
                &cli_exe(),
                &dataset,
                &ReportOrigin::External {
                    path: p.display().to_string(),
                    format: Some(fmt.clone()),
                },
                &[5],
                None,
                0,
                None,
                0,
                None,
                None,
                SowMode::Memory,
                false, // M91 T8：通道旗标（memory 臂不消费）
            ))
            .unwrap();
        assert_eq!(report.dataset.format.as_deref(), Some("locomo"));
        assert_eq!(report.dataset.memories, 1, "空白轮剔除后 1 条语料");
        assert_eq!(report.dataset.queries, 2);
        assert_eq!(
            report.dataset.subsets,
            vec!["multi-hop".to_string(), "cat2".to_string()],
            "category 1/2 → subset 名（首见序）"
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            json.contains("\"format\":\"locomo\""),
            "dataset.format 键在场：{json}"
        );
    }

    /// 断言 4（dataset-file 半）：lingtai 文件 → format == "lingtai"。
    /// suite 半（键不出现）由 m58_report_additive_keys_absent_without_flags 锁。
    #[test]
    fn lingtai_dataset_reports_format_key_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let p = fixture(&dir, "bench-fixture.json", BENCH_DATASET_FIXTURE);
        let dataset = parse_dataset_file(&p).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let report = rt
            .block_on(run_eval_with_bin(
                &cli_exe(),
                &dataset,
                &ReportOrigin::External {
                    path: p.display().to_string(),
                    format: Some("lingtai".to_string()),
                },
                &[3],
                None,
                0,
                None,
                0,
                None,
                None,
                SowMode::Memory,
                false, // M91 T8：通道旗标（memory 臂不消费）
            ))
            .unwrap();
        assert_eq!(report.dataset.format.as_deref(), Some("lingtai"));
        let json = serde_json::to_string(&report).unwrap();
        assert!(
            json.contains("\"format\":\"lingtai\""),
            "dataset.format 键在场：{json}"
        );
    }

    /// 断言 4（suite 半）+ 断言 5（无 QA 半）：无 --dataset-file（synth
    /// 路径）且无 QA 旗标 → 报告 JSON 无 format / qa_judge / token_usage /
    /// judge_form 键——缺省报告逐字节不变（skip_serializing_if 铁则，
    /// qa_judge_flag_off_report_json_has_no_key 锁的 M58 延续面）。
    #[test]
    fn m58_report_additive_keys_absent_without_flags() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4);
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                None,
            )
            .await
            .unwrap();
            assert!(report.dataset.format.is_none(), "suite 路径无格式语义");
            let json = serde_json::to_string(&report).unwrap();
            assert!(!json.contains("\"format\""), "format 键不出现：{json}");
            assert!(!json.contains("qa_judge"), "qa_judge 键不出现：{json}");
            assert!(
                !json.contains("token_usage"),
                "token_usage 键不出现：{json}"
            );
            assert!(!json.contains("judge_form"), "judge_form 键不出现：{json}");
        });
    }

    /// QA 计量 mock（M58）：mount_chat_qa 的 usage 携带形态——生成与 judge
    /// 响应各带固定 usage；judge 响应带 usage 但判分调用沿 complete 不读
    /// （反证「judge 不计量」：若误计会污染累计值）。
    async fn mount_chat_qa_with_usage(
        server: &MockServer,
        gen_out: &str,
        judge_out: &str,
        gen_usage: (u64, u64),
        judge_usage: (u64, u64),
    ) {
        let gen_out = gen_out.to_string();
        let judge_out = judge_out.to_string();
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .respond_with(move |req: &MockRequest| {
                let v: serde_json::Value = req.body_json().unwrap_or(serde_json::Value::Null);
                let system = v["messages"][0]["content"].as_str().unwrap_or("");
                let (out, usage) = if system == QA_SYSTEM_PROMPT {
                    (gen_out.clone(), gen_usage)
                } else if system == JUDGE_SYSTEM_PROMPT {
                    (judge_out.clone(), judge_usage)
                } else {
                    return ResponseTemplate::new(400).set_body_string("unexpected system prompt");
                };
                let (pt, ct) = usage;
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [{"message": {"role": "assistant", "content": out}}],
                    "usage": {"prompt_tokens": pt, "completion_tokens": ct}
                }))
            })
            .mount(server)
            .await;
    }

    /// 断言 5（--qa-judge 半）+ 断言 6：--qa-judge → token_usage 在场且与
    /// mock 记的 usage 累计一致（2 查询 × 生成 usage (11,4) = (22,8)；judge
    /// 响应虽带 (2,1) 但判分不计量——若误计会得 (26,10)）；judge_form 恒
    /// "strict_0_1"。
    #[test]
    fn qa_judge_token_usage_accumulates_and_judge_form_constant() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4); // 2 查询
            let hits: Vec<_> = ds
                .memories
                .iter()
                .map(|m| dto_json(&echo_id(&m.body)))
                .collect();
            let server = MockServer::start().await;
            mount_eval_surface(&server, hits, 0).await;
            mount_chat_qa_with_usage(&server, "ans", "1", (11, 4), (2, 1)).await;
            let report = eval_body(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)),
            )
            .await
            .unwrap();
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.n, 2, "两查询都进 QA 链");
            assert_eq!(
                q.token_usage.as_ref(),
                Some(&TokenUsage {
                    prompt_tokens: 22,
                    completion_tokens: 8
                }),
                "生成 usage 逐题累计（2 × (11,4)）；judge 的 (2,1) 不计：{q:?}"
            );
            assert_eq!(q.judge_form, Some("strict_0_1"));
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"token_usage\""), "token_usage 键在：{json}");
            // M91 T8：memory 臂报告零新键（pipeline 溯源块缺席——零漂移）
            assert!(
                !json.contains("\"pipeline\""),
                "memory 臂无 pipeline 键：{json}"
            );
            assert!(
                json.contains("\"judge_form\":\"strict_0_1\""),
                "judge_form 键恒 strict_0_1：{json}"
            );
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            let tu = &v["qa_judge"]["token_usage"];
            assert_eq!(tu["prompt_tokens"], serde_json::json!(22));
            assert_eq!(tu["completion_tokens"], serde_json::json!(8));
        });
    }

    // ---- M91 T7：管线化播种（--sow pipeline；段↔轮 gold + 三臂 EXTRA_TOML） ----

    /// brief Step 1（段↔轮覆盖与 gold 判定纯逻辑）：covers 映射段 → 覆盖的
    /// 语料轮下标集；gold 判定 = covers[seg] ∩ case.gold 非空（生产消费面
    /// 同逻辑见 [`pipeline_gold_segments`]）。
    #[test]
    fn pipeline_covers_map_and_segment_gold() {
        // 三轮语料切段为两段（窗口参数在测试里用小值——segment_session 常量不可注入时
        // 由 PipelineSeed 构造方暴露 covers 计算辅助：flush 段时记录窗口内下标）
        let ps = PipelineSeed {
            segments: vec!["k-w001".into(), "k-w002".into()],
            covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
            at_of: HashMap::new(),
            content_of: HashMap::new(),
        };
        let hit = |seg: &str, gold: &[usize]| {
            ps.covers
                .get(seg)
                .map(|c| c.iter().any(|g| gold.contains(g)))
                .unwrap_or(false)
        };
        assert!(hit("k-w001", &[1])); // gold 轮 1 被段 1 覆盖
        assert!(!hit("k-w002", &[1]));
    }

    /// M91 T7 纯函数面锁：`parse_eval_ts` 四态 + 垃圾串；`turn_session_key`
    /// 的 convert id 契约/非契约两态；encode 收敛与通道命中两汇总行；
    /// `qa_context_transcripts` 窗口截取；`pipeline_gold_segments` 相交。
    #[test]
    fn pipeline_pure_helpers_locks() {
        // parse_eval_ts 四态：RFC3339 带 offset / 无时区日期时间 / date-only
        let with_tz = parse_eval_ts("2026-06-01T08:00:00+08:00").unwrap();
        assert_eq!(with_tz.to_rfc3339(), "2026-06-01T00:00:00+00:00");
        let naive = parse_eval_ts("2024-04-20T00:12:00").unwrap();
        assert_eq!(naive.to_rfc3339(), "2024-04-20T00:12:00+00:00");
        let with_frac = parse_eval_ts("2023-09-21T00:00:00.000123").unwrap();
        assert_eq!(with_frac.to_rfc3339(), "2023-09-21T00:00:00.000123+00:00");
        let date_only = parse_eval_ts("2024-01-02").unwrap();
        assert_eq!(date_only.to_rfc3339(), "2024-01-02T00:00:00+00:00");
        assert!(parse_eval_ts("not-a-timestamp").is_none());
        assert!(parse_eval_ts("").is_none());
        // LME 斜杠形态（T8e 第四态，d-prod 跑数实测形态）：括号星期
        //（缩写/全称/小写——内容不校验）、无星期段、单数字月日、裸星期
        // 词、无时刻 date-only 同口径、括号未闭合 fail-closed
        let lme = parse_eval_ts("2023/04/10 (Mon) 17:50").unwrap();
        assert_eq!(lme.to_rfc3339(), "2023-04-10T17:50:00+00:00");
        let lme_full_wd = parse_eval_ts("2023/04/10 (monday) 17:50").unwrap();
        assert_eq!(lme_full_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
        let lme_no_wd = parse_eval_ts("2023/04/10 17:50").unwrap();
        assert_eq!(lme_no_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
        let lme_1dig = parse_eval_ts("2023/4/2 (Tue) 9:05").unwrap();
        assert_eq!(lme_1dig.to_rfc3339(), "2023-04-02T09:05:00+00:00");
        let lme_bare_wd = parse_eval_ts("2023/04/10 monday 17:50").unwrap();
        assert_eq!(lme_bare_wd.to_rfc3339(), "2023-04-10T17:50:00+00:00");
        let lme_date = parse_eval_ts("2023/04/10").unwrap();
        assert_eq!(lme_date.to_rfc3339(), "2023-04-10T00:00:00+00:00");
        assert!(
            parse_eval_ts("2023/04/10 (Mon 17:50").is_none(),
            "括号未闭合不匹配"
        );
        assert!(
            parse_eval_ts("2023/04/10 foo 17:50").is_none(),
            "裸星期词位是非星期词不匹配（fail-closed）"
        );
        // 播种轮 at 直通：实测形态切段归一 RFC3339（d-prod 崩点的
        // 端到端最小面——pipeline_turn_ts 不再报「不可解析」）
        let (_, raw_lme) = pipeline_turn_ts(0, Some("2023/04/10 (Mon) 17:50")).unwrap();
        assert_eq!(raw_lme, "2023-04-10T17:50:00+00:00");
        // turn_session_key：convert id 契约剥两段后缀；非契约兜底 "eval"
        assert_eq!(turn_session_key("conv-42-s1-t1"), "conv-42");
        assert_eq!(turn_session_key("conv-42-s10-t12"), "conv-42");
        assert_eq!(turn_session_key("q_1-s3-t1"), "q_1");
        assert_eq!(turn_session_key("m1"), "eval");
        assert_eq!(turn_session_key("m28-body-003"), "eval");
        assert_eq!(
            turn_session_key("got-t2"),
            "eval",
            "只有 -t 无 -s 两段不齐 → 兜底"
        );
        // 合成基点 + 递增分钟（缺 at 的确定性时序——20 条窗切段的输入面）
        let (ts0, raw0) = pipeline_turn_ts(0, None).unwrap();
        assert_eq!(raw0, "2026-01-01T00:00:00+00:00");
        let (ts20, raw20) = pipeline_turn_ts(20, None).unwrap();
        assert_eq!(raw20, "2026-01-01T00:20:00+00:00");
        assert_eq!((ts20 - ts0).num_minutes(), 20);
        // 缺 at 时 20 轮内不开时间窗（<30min）——条数窗切段的语义前提
        assert!((ts20 - ts0).num_minutes() < 30);
        // 在场 at：归一 RFC3339（瞬间保真，串形态归一）
        let (_, raw_naive) = pipeline_turn_ts(7, Some("2024-04-20T00:12:00")).unwrap();
        assert_eq!(raw_naive, "2024-04-20T00:12:00+00:00");
        // 垃圾 at → 确定性报错（fail-closed，带轮下标）
        let err = pipeline_turn_ts(3, Some("garbage"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("轮[3]"), "{err}");
        // 两汇总行格式
        assert_eq!(
            warmup_encode_summary_line(21, 21, 30, true),
            "warmup: encode-scanned=21/21 waited=30 (converged)"
        );
        assert_eq!(
            warmup_encode_summary_line(13, 21, 25, false),
            "warmup: encode-scanned=13/21 waited=25 (timeout)"
        );
        assert_eq!(
            pipeline_hits_line(12, 30),
            "pipeline: transcript channel 12 hits over 30 queries"
        );
        // fix-1 Minor-2：pipeline 语境的 adopt 跳过文案（fresh run 无效——
        // 播种形态不兼容，非复用库路的数据时序问题）
        assert_eq!(
            adopt_pipeline_note(2),
            "note: --adopt 2 skipped on --sow pipeline (adoption is memory-sow only)"
        );
        // qa_context_transcripts：top 截取 + --- 拼接（seed 缺席 = 回退
        // serve snippet 原样中继——memory 臂路径形态，R-M91-17 零漂移面）
        let mk_thit = |s: &str| TranscriptHitDto {
            id: format!("01J{s}"),
            session_id: format!("k-w00{s}"),
            score: 1.0,
            at: "2026-06-01T08:00:00Z".to_string(),
            agent: "eval".to_string(),
            project: "synth".to_string(),
            snippet: format!(
                "<past_conversation index=\"{s}\">[1 June 2026] 段{s}</past_conversation>"
            ),
            adjacent: Vec::new(),
        };
        let anchor = chrono::DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let thits = vec![mk_thit("1"), mk_thit("2"), mk_thit("3")];
        let ctx = qa_context_transcripts(&thits, 2, None, TranscriptRender::Full, anchor, 16_000);
        assert!(
            ctx.contains("段1") && ctx.contains("段2") && !ctx.contains("段3"),
            "{ctx}"
        );
        assert_eq!(ctx.matches("\n---\n").count(), 1);
        assert!(
            qa_context_transcripts(&[], 5, None, TranscriptRender::Full, anchor, 16_000).is_empty()
        );
        // M91 AML 契约臂（--qa-transcript-ctx-budget）：预算行为锁——
        // 三段各 ~17 token（chars/4 div_ceil，mk_thit 字面量），预算 20 →
        // 首段后尾裁（matches=0）、预算 40 → 两段（matches=1）、1 段保底
        // （预算再小首段不丢）；宽预算值本身走 CLI 透传（qa_chat_opts
        // 构造面缺省 16k 零漂移 + args 断言 None）
        let one = qa_context_transcripts(&thits, 3, None, TranscriptRender::Full, anchor, 20);
        assert_eq!(one.matches("\n---\n").count(), 0, "{one}");
        assert!(!one.is_empty(), "首段保底——超预算也保首段");
        let two = qa_context_transcripts(&thits, 3, None, TranscriptRender::Full, anchor, 40);
        assert_eq!(two.matches("\n---\n").count(), 1, "{two}");
        assert!(!two.contains("段3"), "预算 40 恰两段：{two}");
        // pipeline_gold_segments：相交判定 + 不相交段不进 gold
        let ps = PipelineSeed {
            segments: vec!["k-w001".into(), "k-w002".into()],
            covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
            at_of: HashMap::new(),
            content_of: HashMap::new(),
        };
        // gold 段集 = 相交段全体（HashMap 迭代序不定——集合语义断言；
        // 顺序对 subset_metrics 无意义：命中判定是成员测试）
        let mut both = pipeline_gold_segments(&ps, &[1, 2]);
        both.sort();
        assert_eq!(both, vec!["k-w001", "k-w002"]);
        let only2: Vec<String> = pipeline_gold_segments(&ps, &[2]);
        assert_eq!(only2, vec!["k-w002"]);
        assert!(
            pipeline_gold_segments(&ps, &[9]).is_empty(),
            "无覆盖轮 → 空 gold（数据集守卫保证不出现）"
        );
    }

    /// M91 T7：n 轮管线数据集（turns 空表 = synth 形态——合成时序 +
    /// "eval" 单会话兜底键；两查询 gold 首尾轮）。
    fn pipeline_dataset(n: usize) -> Dataset {
        Dataset {
            memories: (0..n)
                .map(|i| MemSeed {
                    type_: "episodic",
                    title: None,
                    body: format!("pipeline-body-{i:03} 唯一正文编号 {i:03}。"),
                    tags: vec![],
                })
                .collect(),
            cases: vec![
                CaseSeed {
                    query: "pipeline-body".to_string(),
                    subset: SUBSET_DEFAULT.to_string(),
                    gold: vec![0],
                    answer: None,
                },
                CaseSeed {
                    query: "唯一正文编号".to_string(),
                    subset: SUBSET_DEFAULT.to_string(),
                    gold: vec![n - 1],
                    answer: None,
                },
            ],
            turns: Vec::new(),
        }
    }

    /// transcript_hits 的 wire 形状（`TranscriptHitDto` 反序列化所需——
    /// snippet 即 serve 渲染产物原样中继）。
    fn thit_json(session_id: &str, snippet: &str) -> serde_json::Value {
        serde_json::json!({
            "id": format!("01J{session_id}"),
            "session_id": session_id,
            "score": 1.0,
            "at": "2026-06-01T08:00:00Z",
            "agent": "eval",
            "project": "synth",
            "snippet": snippet,
        })
    }

    /// M91 T7：pipeline 臂假 serve——POST /api/transcripts（200 回执）+
    /// /api/search（hits 空 + transcript_hits 固定序）+ /api/stats。
    async fn mount_pipeline_surface(server: &MockServer, transcript_hits: Vec<serde_json::Value>) {
        Mock::given(method("POST"))
            .and(path("/api/transcripts"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "exact", "id": "01JX", "owner": "default",
                "machine": "eval", "project": "synth", "session_id": "x",
                "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
                "content": "c", "truncated": false
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "hits": [],
                "transcript_hits": transcript_hits
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/stats"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "vectors": 0, "memories": { "total": 0 } })),
            )
            .mount(server)
            .await;
    }

    /// M91 T7：PG 空库守卫的 pipeline 面——memories.total 恒 0（段直写
    /// 不打 memory 行）但 transcripts 段残留 > 0 → 拒（换数据集重播的
    /// 旧段污染面；memory 面守卫对 pipeline 静默空转的补门）。
    #[test]
    fn pg_dsn_pipeline_rejects_nonempty_transcripts() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = pipeline_dataset(4);
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/stats"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "vectors": 0,
                    "memories": { "total": 0 },
                    "transcripts": 3
                })))
                .mount(&server)
                .await;
            let err = eval_body_sow(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                Some("postgres://x/y"),
                None,
                SowMode::Pipeline,
                false, // D 形态（守卫先于打分，值无关——通道未配）
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(err.contains("3 条 transcripts 段"), "{err}");
            assert!(err.contains("--sow pipeline"), "{err}");
            // 零 POST（守卫先于播种拦截）
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(count_requests(&reqs, "POST", "/api/transcripts"), 0);
        });
    }

    /// M91 T8（R-M91-5 小样本实测发现）：warmup encode 收敛判据换
    /// **累计目标制**——T7 的「/api/stats 读数两间隔持平」在真 LLM 轮下
    /// 伪收敛：stats 的 `dream.encode.transcripts_scanned` 是**最近一轮**
    /// 的扫描数（latest_event_payloads 语义，轮结束才落事件），LLM 轮
    /// 耗时秒~分钟级时在飞轮期间读数恒为上一轮值 → 持平即伪收敛（实测
    /// 21 段语料在 13/5 两处伪收敛，打分面对空蒸馏库）。新判据：GET
    /// /api/dream/runs 全量累计 `transcripts_scanned` ≥ 播种段数——每段
    /// 恰扫一次（dup 跳过也计入），事件轮末落盘 ⇒ 轮在飞时累计 < 目标，
    /// 确定性不伪收敛。状态 mock：累计 0,0,13,21 → 第 4 轮询收敛。
    #[test]
    fn warmup_encode_converge_reaches_target() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        rt.block_on(async {
            let server = MockServer::start().await;
            let counter = Arc::new(AtomicUsize::new(0));
            Mock::given(method("GET"))
                .and(path("/api/dream/runs"))
                .respond_with(move |_: &MockRequest| {
                    let n = counter.fetch_add(1, Ordering::SeqCst);
                    let cumulative = [0u64, 0, 13, 21][n.min(3)];
                    ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                        "run_id": "r1",
                        "started_at": "2026-01-01T00:00:00Z",
                        "ended_at": "2026-01-01T00:00:05Z",
                        "pass_count": 1,
                        "passes": [
                            {"kind": "dream.encode", "at": "2026-01-01T00:00:05Z",
                             "payload": {"transcripts_scanned": cumulative}}
                        ]
                    }]))
                })
                .mount(&server)
                .await;
            warmup_encode_converge(&mock_backend(&server), 30, 21)
                .await
                .expect("累计 0,0,13,21 → 第 4 轮询达目标收敛");
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(
                count_requests(&reqs, "GET", "/api/dream/runs"),
                4,
                "累计 0,0,13（在飞轮，旧判据此处伪收敛）、21 达标"
            );
        });
    }

    /// M91 T8：累计读数面容错——空 runs（encode 从未落事件，T 臂形态）
    /// → 累计 0 不炸；多 run 多 pass（含非 encode kind 与缺键 payload）
    /// 只累计 dream.encode 的 transcripts_scanned；budget 0 → 首轮询即
    /// timeout 继续评测（等待是收敛性优化不是正确性前提）。
    #[test]
    fn warmup_encode_converge_empty_runs_and_timeout_continue() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/dream/runs"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                .mount(&server)
                .await;
            warmup_encode_converge(&mock_backend(&server), 0, 21)
                .await
                .expect("空 runs → 累计 0 < 21，timeout 是继续语义（非错误）");
            let reqs = server.received_requests().await.unwrap();
            assert_eq!(count_requests(&reqs, "GET", "/api/dream/runs"), 1);
        });
    }

    /// M91 T8：读数面真失败（非 2xx）仍硬中断（健康检查口径沿 T7 fix-1
    /// 不放宽）——累计制只换判据不换失败语义。
    #[test]
    fn warmup_encode_converge_http_failure_still_hard_fails() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/dream/runs"))
                .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
                .mount(&server)
                .await;
            let err = warmup_encode_converge(&mock_backend(&server), 30, 21)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("dream/runs"), "{err}");
        });
    }

    /// M91 T7 主闭环：管线化播种（25 轮 → 20 条窗切两段：w001=轮 0-19 /
    /// w002=轮 20-24）→ 逐段 POST /api/transcripts（machine/agent="eval"、
    /// project=source、显式 at=归一窗锚）→ 打分走 transcript_hits（ranked
    /// 段 session_id，gold=covers 相交段集）→ recall/MRR 精确断言；
    /// memory 通道（POST /api/memories / PATCH）零调用（seed_store 跳过）。
    #[test]
    fn pipeline_sow_posts_segments_and_scores_via_transcript_hits() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = pipeline_dataset(25);
            // ranked = [w001, w002]：q1（gold 轮 0 → w001）首位命中；
            // q2（gold 轮 24 → w002）第二位命中 → MRR = (1.0 + 0.5) / 2
            let server = MockServer::start().await;
            mount_pipeline_surface(
                &server,
                vec![
                    thit_json(
                        "eval-w001",
                        "<past_conversation index=\"1\">[1 June 2026] 段一</past_conversation>",
                    ),
                    thit_json(
                        "eval-w002",
                        "<past_conversation index=\"2\">[1 June 2026] 段二</past_conversation>",
                    ),
                ],
            )
            .await;
            let report = eval_body_sow(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                None,
                SowMode::Pipeline,
                true, // T 形态：mock 回 transcript_hits = 通道开（段打分轨）
            )
            .await
            .unwrap();
            // 播种面：恰两段直写，键域/归一 at 逐项锁（合成时序基点 +
            // 窗锚：w001 锚 = 轮 0、w002 锚 = 轮 20）
            let reqs = server.received_requests().await.unwrap();
            let posts: Vec<&MockRequest> = reqs
                .iter()
                .filter(|r| r.method.as_str() == "POST" && r.url.path() == "/api/transcripts")
                .collect();
            assert_eq!(posts.len(), 2, "25 轮 → 20 条窗切两段");
            let body_of_post = |i: usize| posts[i].body_json::<serde_json::Value>().unwrap();
            let b0 = body_of_post(0);
            assert_eq!(b0["session_id"], "eval-w001");
            assert_eq!(b0["machine"], "eval");
            assert_eq!(b0["agent"], "eval");
            assert_eq!(b0["project"], "synth");
            assert_eq!(b0["at"], "2026-01-01T00:00:00+00:00");
            assert!(
                b0["content"]
                    .as_str()
                    .unwrap()
                    .starts_with("[A] pipeline-body-000"),
                "段 content = 轮正文逐条 [A] 前缀拼接：{}",
                b0["content"]
            );
            let b1 = body_of_post(1);
            assert_eq!(b1["session_id"], "eval-w002");
            assert_eq!(
                b1["at"], "2026-01-01T00:20:00+00:00",
                "w002 窗锚 = 轮 20 ts"
            );
            // memory 播种面零调用（--adopt / seed_store / 异质化全跳过）
            assert_eq!(count_requests(&reqs, "POST", "/api/memories"), 0);
            assert!(
                reqs.iter()
                    .all(|r| r.method.as_str() != "PATCH"
                        || !r.url.path().starts_with("/api/memories")),
                "异质化 PATCH 零调用"
            );
            // 打分面：ranked = transcript_hits 段 session_id；gold = covers 相交
            assert_eq!(report.queries, 2);
            assert_eq!(report.corpus, 25);
            let all = &report.subsets.all;
            assert_eq!(all.n, 2);
            assert!((all.recall_by_k[0].recall - 1.0).abs() < 1e-9, "{all:?}");
            assert!(
                (all.mrr - 0.75).abs() < 1e-9,
                "MRR = (1.0 + 0.5)/2：{all:?}"
            );
            // M91 T8：通道开 → 段打分轨溯源块（segments + 回溯计数恒 0/0）
            let p = report.pipeline.as_ref().expect("pipeline 溯源块应在");
            assert_eq!(p.scoring, "segments");
            assert_eq!(p.segments, 2);
            assert_eq!(p.pointer_resolved, 0);
            assert_eq!(p.pointer_unresolved, 0);
            // M91 AML 契约臂：缺省预算（16k）→ 键缺席（报告形态零漂移）
            assert_eq!(p.transcript_ctx_budget, None);
            // 探针 n/a（pipeline 无 memory 语料——空命中 ≠ 越界）
            assert!(report.scope_prefix_ok);
            assert_eq!(report.probe_hits, 0);
        });
    }

    /// M91 T7/T8d：QA 上下文在 hits 后并入 transcript 段全文（R-M91-17：
    /// 按 hit 的 session_id 从 PipelineSeed::content_of join——serve
    /// snippet 的 200 字符截断面退役）——生成 prompt 里 memory 块在前、
    /// 段全文块在后（eval 侧 Full 渲染：框架标签 + hit `at` 的自然日期
    /// 前缀）；判分链照常（judge 1 → score 1.0）。
    #[test]
    fn pipeline_qa_context_appends_transcript_fulltext_after_hits() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4); // 2 查询（answer 齐）
            let server = MockServer::start().await;
            // search：hits + transcript_hits 并出（自挂面——mount_eval_surface
            // 的 search 无 transcript_hits 键，本用例需要双通道并出形态）。
            // snippet 是 serve 200 截断面的替身——R-M91-17 后不再进上下文
            Mock::given(method("GET"))
                .and(path("/api/search"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "hits": [dto_json("mem-hit-1"), dto_json("mem-hit-2")],
                    "transcript_hits": [
                        thit_json("eval-w001", "<past_conversation index=\"1\">[1 June 2026] 原文证据段</past_conversation>")
                    ]
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/api/transcripts"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "status": "exact", "id": "01JX", "owner": "default",
                    "machine": "eval", "project": "synth", "session_id": "x",
                    "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
                    "content": "c", "truncated": false
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/stats"))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({ "vectors": 0, "memories": { "total": 0 } }),
                ))
                .mount(&server)
                .await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body_sow(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)),
                SowMode::Pipeline,
                true,  // H 形态：hits + transcript_hits 并出（通道开）
            )
            .await
            .unwrap();
            let q = report.qa_judge.as_ref().expect("qa_judge 块应在");
            assert_eq!(q.n, 2);
            assert!((q.score - 1.0).abs() < 1e-9);
            // 生成 prompt：memory 块在前、transcript 段全文块在后
            //（4 轮语料单窗一段 → eval-w001 全文 = 轮正文拼接）
            let users = gen_users(&server).await;
            assert_eq!(users.len(), 2);
            for u in &users {
                let mem_pos = u.find("mock body").expect("memory 命中块在前");
                let tr_pos = u
                    .find("m28-body-000")
                    .expect("transcript 段全文块并入（播种段首轮正文）");
                assert!(mem_pos < tr_pos, "hits 后接段全文：{u}");
                assert!(
                    u.contains("m28-body-003"),
                    "段全文完整（末轮正文在场——非 serve 200 截断面）：{u}"
                );
                assert!(
                    u.contains("<past_conversation index=\"1\">[1 June 2026 (Monday)]"),
                    "eval 侧 Full 渲染（框架标签 + hit at 自然日期前缀）：{u}"
                );
                assert!(
                    !u.contains("原文证据段"),
                    "serve snippet 不再中继（R-M91-17 退役）：{u}"
                );
            }
        });
    }

    // ---- M91 T8d（R-M91-17）：QA 上下文段全文 join + eval 侧渲染 + 预算尾裁 ----

    /// T8d 纯函数面锁：①content_of 命中 → 段全文进上下文（>200 字符
    /// 不截断——serve snippet 退役）②render full/plain 两态（full =
    /// 框架标签 + 自然日期前缀 + 相对标注——core 同一函数；plain = 裸
    /// 全文三剥）③预算尾裁（chars/4 累计超限从尾裁段、首段保底）
    /// ④段不在 content_of / seed 缺席 → serve snippet 回退原样中继
    /// （memory 臂零漂移面）⑤`eval_extra_transcript_render` 解析态。
    #[test]
    fn pipeline_qa_context_fulltext_join_locks() {
        let anchor = chrono::DateTime::parse_from_rfc3339("2026-11-29T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        // 段全文 > 200 字符（段是 20 轮拼接长文——R-M91-17 的病理面）
        let long_tail = "z".repeat(260);
        let full_seg = format!("we discussed this yesterday. {long_tail}");
        let ps = PipelineSeed {
            segments: vec!["k-w001".into(), "k-w002".into()],
            covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
            at_of: HashMap::new(),
            content_of: HashMap::from([
                ("k-w001".into(), full_seg.clone()),
                ("k-w002".into(), "second turn body".to_string()),
            ]),
        };
        let mk = |seg: &str| TranscriptHitDto {
            id: format!("01J{seg}"),
            session_id: seg.to_string(),
            score: 1.0,
            at: "2026-06-01T08:00:00Z".to_string(),
            agent: "eval".to_string(),
            project: "synth".to_string(),
            snippet: format!(
                "<past_conversation index=\"1\">[1 June 2026] {seg} serve 截断面</past_conversation>"
            ),
            adjacent: Vec::new(),
        };
        let hits = vec![mk("k-w001"), mk("k-w002")];
        // ①②full 态：全文（260 字符尾巴在场）+ 框架标签 + hit at 的
        // 自然日期前缀 + 相对标注（yesterday → [i.e. 28 November 2026]，
        // anchor 同款语义）
        let ctx =
            qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Full, anchor, 16_000);
        assert!(ctx.contains(&long_tail), "段全文不截断：{ctx}");
        assert!(!ctx.contains("serve 截断面"), "serve snippet 退役：{ctx}");
        assert!(
            ctx.starts_with(
                "<past_conversation index=\"1\">[1 June 2026 (Monday)] we discussed this \
                 yesterday [i.e. 28 November 2026]."
            ),
            "full 渲染 = core 三件套同串：{ctx}"
        );
        assert!(
            ctx.contains("<past_conversation index=\"2\">"),
            "序号 1 起递增：{ctx}"
        );
        // ②plain 态：裸全文三剥（无标签/无日期前缀/无相对标注）
        let ctx =
            qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 16_000);
        assert!(ctx.starts_with(&full_seg), "plain = 裸段全文：{ctx}");
        assert!(!ctx.contains("<past_conversation"), "无框架标签：{ctx}");
        assert!(!ctx.contains("[i.e."), "无相对标注：{ctx}");
        assert!(ctx.contains("\n---\n") && ctx.contains("second turn body"));
        // ③预算尾裁：首段 288 chars = 72 token、次段 16 chars = 4 token
        //——预算 20 下首段已超 → 首段保底，尾段出局（serve 同口径）
        let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 20);
        assert!(
            ctx.contains(&long_tail) && !ctx.contains("second turn body"),
            "{ctx}"
        );
        // 预算 90：首段 68 + 次段 17/4=5 → 两段全容（不误裁）
        let ctx = qa_context_transcripts(&hits, 5, Some(&ps), TranscriptRender::Plain, anchor, 90);
        assert!(ctx.contains("second turn body"), "预算内不裁：{ctx}");
        // ④回退面：段不在 content_of（他库/预热库残留）→ serve snippet
        // 原样中继（证据不静默丢）；seed 缺席（memory 臂）→ 全回退
        let stray = vec![mk("other-w001"), mk("k-w001")];
        let ctx =
            qa_context_transcripts(&stray, 5, Some(&ps), TranscriptRender::Full, anchor, 16_000);
        assert!(
            ctx.contains("other-w001 serve 截断面"),
            "未知段回退 snippet：{ctx}"
        );
        assert!(ctx.contains(&long_tail), "已知段仍走全文：{ctx}");
        let ctx = qa_context_transcripts(&hits, 5, None, TranscriptRender::Full, anchor, 16_000);
        assert!(
            ctx.contains("k-w001 serve 截断面") && ctx.contains("k-w002 serve 截断面"),
            "seed 缺席 = snippet 原样中继（memory 臂零漂移）：{ctx}"
        );
        // ⑤render 解析：缺席 → full 缺省；plain 键；坏 TOML → full
        //（容忍口径同通道视图）；他节共存
        assert_eq!(
            eval_extra_transcript_render("[search]\ntranscript_enabled = true\n"),
            TranscriptRender::Full
        );
        assert_eq!(
            eval_extra_transcript_render("[search]\ntranscript_render = \"plain\"\n"),
            TranscriptRender::Plain
        );
        assert_eq!(
            eval_extra_transcript_render("[search]\ntranscript_render = \"bogus\"\n"),
            TranscriptRender::Full,
            "未知值容忍回缺省（serve 侧同串会硬拒绝）"
        );
        assert_eq!(
            eval_extra_transcript_render("not toml {{{"),
            TranscriptRender::Full
        );
        assert_eq!(
            eval_extra_transcript_render(
                "[search]\ntranscript_render = \"plain\"\n\n[llm.chat]\nmodel = \"q\"\n"
            ),
            TranscriptRender::Plain,
            "他节共存容忍"
        );
    }

    // ---- M91 T8（R-M91-11）：D 臂 hits 指针回溯 gold + 打分轨自动选择 ----

    /// 测试用蒸馏 hit（sources 可空/带指针——指针回溯面的断言锚）。
    fn distilled_hit(id: &str, sources: &[&str]) -> MemoryDto {
        MemoryDto {
            id: id.to_string(),
            type_: "episodic".to_string(),
            scope: "personal:default".to_string(),
            title: None,
            body: "蒸馏正文".to_string(),
            confidence: 0.5,
            status: "active".to_string(),
            tags: vec![],
            sources: sources.iter().map(|s| s.to_string()).collect(),
            modified_at: "2026-01-01T00:00:00Z".to_string(),
            expires_at: None,
            trigger_at: None,
            fired_at: None,
        }
    }

    /// M91 T8（R-M91-11）纯函数面：指针回溯四态（covers 命中 / 指针缺席 /
    /// 多指针首指针胜 / 旧格式与他库段按未命中占位）+ 通道开关 EXTRA_TOML
    /// 解析三态 + 回溯汇总行格式。
    #[test]
    fn pipeline_pointer_backtrack_locks() {
        let ps = PipelineSeed {
            segments: vec!["k-w001".into(), "k-w002".into()],
            covers: HashMap::from([("k-w001".into(), vec![0, 1]), ("k-w002".into(), vec![2])]),
            at_of: HashMap::new(),
            content_of: HashMap::new(),
        };
        // covers 命中：新格式三段直取 session_id，名次保序
        let ranked = pipeline_pointer_ranked(
            &ps,
            &[
                distilled_hit("01JA", &["lt:t:eval:k-w002:0123456789abcdef"]),
                distilled_hit("01JB", &["lt:t:eval:k-w001:ffffffffffffffff"]),
            ],
        );
        assert_eq!(ranked, vec!["k-w002".to_string(), "k-w001".to_string()]);
        // 指针缺席：无 lt:t: → memory id 占位（占名次不进 gold）
        let ranked = pipeline_pointer_ranked(
            &ps,
            &[
                distilled_hit("01JC", &[]),
                distilled_hit("01JD", &["lt:t:eval:k-w001:0123456789abcdef"]),
            ],
        );
        assert_eq!(ranked, vec!["01JC".to_string(), "k-w001".to_string()]);
        // 多指针：首个 lt:t: 胜（单指针语义——tpointer first_lt_t 同源，
        // encode 恒单指针；后位指针不参与判定）
        let ranked = pipeline_pointer_ranked(
            &ps,
            &[distilled_hit(
                "01JE",
                &[
                    "lt:t:eval:k-w002:0123456789abcdef",
                    "lt:t:eval:k-w001:ffffffffffffffff",
                ],
            )],
        );
        assert_eq!(ranked, vec!["k-w002".to_string()]);
        // 旧格式（末段 26 位 ULID 非 hash16）→ 指针串原样占位
        let old = "lt:t:eval:2026-11-01:01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let ranked = pipeline_pointer_ranked(&ps, &[distilled_hit("01JF", &[old])]);
        assert_eq!(ranked, vec![old.to_string()]);
        // 段不在 covers（他库/轮换段指针）→ 指针串占位
        let unknown = "lt:t:eval:k-w999:0123456789abcdef";
        let ranked = pipeline_pointer_ranked(&ps, &[distilled_hit("01JG", &[unknown])]);
        assert_eq!(ranked, vec![unknown.to_string()]);
        // 通道开关解析：EXTRA 缺席 / 无 [search] / 键 false / 键 true /
        // 他键共存容忍（与 [llm.chat] 同串）
        assert!(!eval_extra_transcript_channel(""));
        assert!(!eval_extra_transcript_channel(
            "[llm.chat]\nbase_url = \"http://x/v1\"\nmodel = \"q\"\n"
        ));
        assert!(!eval_extra_transcript_channel(
            "[search]\ntranscript_enabled = false\n"
        ));
        assert!(eval_extra_transcript_channel(
            "[search]\ntranscript_enabled = true\n"
        ));
        assert!(!eval_extra_transcript_channel(
            "[search]\nrecency_weight = 0\n"
        ));
        assert!(eval_extra_transcript_channel(
            "[search]\ntranscript_enabled = true\ntranscript_top_k = 30\n\n[llm.chat]\nmodel = \"q\"\n"
        ));
        // 回溯汇总行格式
        assert_eq!(
            pipeline_pointer_line(4, 2, 2),
            "pipeline: pointer backtrack 4 resolved, 2 unresolved over 2 queries"
        );
    }

    /// M91 T8（R-M91-11）主链：D 形态（pipeline + 通道关——EXTRA 无
    /// `[search]` 段）打分换指针回溯——蒸馏 hits 的 `lt:t:` 指针 → 段
    /// session_id，gold 仍 covers 相交段集；无指针 hit 占名次（MRR 如实
    /// 压低：q2 gold 段第 3 位 → MRR = (1.0 + 1/3)/2）；报告 pipeline
    /// 溯源块 scoring="pointers" + 回溯计数；QA 上下文纯 hits 块（D 臂
    /// 形态——无 transcript snippet）。
    #[test]
    fn pipeline_channel_off_scores_via_pointer_backtrack() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let ds = dataset_with_answers(4); // 2 查询（answer 齐——QA 链同步锁 D 形态）
            let server = MockServer::start().await;
            // search：hits（两指针命中 + 一无指针占位）+ 无 transcript_hits 键
            //（通道关 = serve 不返回该键——D 臂真形态）
            let ptr_hit = |id: &str, seg: &str| {
                let mut v = dto_json(id);
                v["sources"] = serde_json::json!([format!("lt:t:eval:{seg}:0123456789abcdef")]);
                v
            };
            Mock::given(method("GET"))
                .and(path("/api/search"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "hits": [
                        ptr_hit("m1", "eval-w001"),
                        dto_json("m2"),
                        ptr_hit("m3", "eval-w002")
                    ]
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/api/transcripts"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "status": "exact", "id": "01JX", "owner": "default",
                    "machine": "eval", "project": "synth", "session_id": "x",
                    "agent": "eval", "at": "2026-01-01T00:00:00+00:00",
                    "content": "c", "truncated": false
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/stats"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(
                        serde_json::json!({ "vectors": 0, "memories": { "total": 0 } }),
                    ),
                )
                .mount(&server)
                .await;
            mount_chat_qa(&server, "ans", vec!["1".to_string()]).await;
            let report = eval_body_sow(
                &mock_backend(&server),
                &ds,
                "synth",
                &[5],
                "bm25",
                0,
                None,
                0,
                None,
                Some(&qa_chat(&server)),
                SowMode::Pipeline,
                false,
            )
            .await
            .unwrap();
            // 打分面：ranked = [w001, m2 占位, w002]；4 轮单段全覆盖 →
            // 两查询 gold 段均为 w001，首位命中 MRR 1.0、占位不影响 top-5
            // 召回（recall 1.0）
            let all = &report.subsets.all;
            assert_eq!(all.n, 2);
            assert!((all.recall_by_k[0].recall - 1.0).abs() < 1e-9, "{all:?}");
            assert!((all.mrr - 1.0).abs() < 1e-9, "{all:?}");
            // 报告溯源块：pointers 轨 + 段数 + 逐查询回溯计数（4 轮单段
            // w001 → m1 指针命中；m2 无指针、m3 指向不在 covers 的 w002
            // 均占位——2 查询 × 1 命中 / 2 占位）
            let p = report.pipeline.as_ref().expect("pipeline 溯源块应在");
            assert_eq!(p.scoring, "pointers");
            assert_eq!(p.segments, 1, "4 轮语料（< 20 条窗）→ 单段");
            assert_eq!(p.pointer_resolved, 2);
            assert_eq!(p.pointer_unresolved, 4);
            let json = serde_json::to_string(&report).unwrap();
            assert!(json.contains("\"scoring\":\"pointers\""), "{json}");
            // QA 上下文 D 形态：纯 hits 块（无 transcript snippet 块）
            let users = gen_users(&server).await;
            assert_eq!(users.len(), 2);
            for u in &users {
                assert!(u.contains("mock body"), "蒸馏 hits 进上下文：{u}");
                assert!(
                    !u.contains("<past_conversation"),
                    "通道关 → 无 transcript 渲染块：{u}"
                );
            }
        });
    }
}
