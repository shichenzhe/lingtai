# M58 公共评测基准口径（LoCoMo/LongMemEval runner，GAP-9 第一步）

> 状态：设计档（2026-11-27 领取竞品差距清单 GAP-9；监督会话自领裁量——GAP-8 因「均需先过定位裁定」〔backlog 明示〕不宜工程自裁让位，GAP-9 无定位张力价值最高。裁定沿 backlog 落点线索 + eval 面探查实证〔含 convert_bench example 已预铺两数据集转换的仓库事实〕+ Mem0 memory-benchmarks 口径今日核实，按监督会话执行原则自裁，全部裁定记录于 §0）。
> 动机：评测数字已成该品类营销/可信度通货（Mem0 LoCoMo 91.6/LongMemEval 93.4、Supermemory SWE-ContextBench）；灵台 `lingtai eval` 工程等价物在但无公共基准对齐。双价值：对外可比数字 + 换嵌入模型/dream 改动时的回归护栏。**已知天花板（报告须诚实披露）**：A 组实证 bge-m3 下 gold 双路 top-100 不进——r@20 ≈ 0.716 是检索面硬上限，公共基准 answer 准确率被此封顶，Mem0 式 top-200 大窗已被本仓实验证明负收益救不了。

## 0. 范围与裁定

| 裁定 | 内容 | 否决项 |
|---|---|---|
| **R-M58-1 扩 eval 不建子命令** | 全部能力以 additive 旗标/键挂 `lingtai eval`（M29→M38 六 QA 旗标增量先例；serve 生命周期/REST 灌入/打分循环/QA judge 链整体复用；缺省路径字节不变） | 新子命令 `lingtai bench`（main.rs 子命令名是跨任务契约；重复 80% eval 机制） |
| **R-M58-2 官方 JSON 直读** | `--dataset-file` 语义扩展：新旗标 `--dataset-format auto\|lingtai\|locomo\|longmemeval`（缺省 auto——按 schema 特征探测：lingtai 有 `memories` 顶键 / locomo 有 `samples` / longmemeval 有 `question_type`）。**数据集不内置不下载**（用户自置官方 JSON——许可证〔LoCoMo 疑 CC BY-NC、LongMemEval 疑 CC BY 4.0，均未核实〕与体积；获取指引落文档：LoCoMo = github.com/snap-research/locomo `data/locomo10.json`，LongMemEval = HF `xiaowu0162/longmemeval-cleaned` oracle/s/m 变体 + HF_ENDPOINT 镜像提示——convert_bench 头注既有形态）。**既有 lingtai 格式零漂移**（`--dataset-format lingtai` 或 auto 命中即走现 `parse_dataset_file` 全套校验） | 内置数据集名+下载器（许可证/体积/网络依赖——eval 现缺省路径零网络全本地确定性铁则） |
| **R-M58-3 转换逻辑提库** | convert_bench example 的库逻辑（LoCoMo/LongMemEval → 灵台 Dataset 映射）提为 `crates/lingtai-cli/src/cli/commands/eval_datasets.rs`（与 eval.rs 平铺同级——命令模块现状即平铺）；**LongMemEval answer 补格**（converter 当时「零假数据原则」刻意不透传——M58 QA 链需要参考答案，补映射：官方 answer 字段 → query.answer；无 answer 题仍跳过如实计）；example 退化薄壳调用（保留入口兼容）。eval.rs 5393 行**不再增厚**（新逻辑全进 eval_datasets.rs） | 转换留 example（example 不可被库代码 import——eval 无法调用）；eval.rs 内嵌新分支（超厚文件再增厚） |
| **R-M58-4 judge 口径 v1 沿 M29 严格 0/1** | 不换 Mem0 数值分+0.5 阈值——灵台严格 0/1 与 Mem0 口径**数字不可直接比**，报告与文档如实声明（qa_judge 加 `judge_form: "strict_0_1"` 元数据键 additive）。上下文窗 `QA_CONTEXT_TOP=5` 沿用（扩窗负收益已实证——口径声明非简单补齐；多 cutoff 矩阵/top-200 递延） | 对齐 Mem0 数值分 judge（口径漂移+新校准面）；top-200 大窗（A 组证伪） |
| **R-M58-5 token 计量** | core `llm.rs` 加 `complete_with_usage(&self, system, user, max_tokens) -> Result<ChatCompletion>`（content + prompt_tokens/completion_tokens；**additive——既有 `complete` 零改动**，usage 字段缺失容错为 0）；eval answerer 切新方法，`qa_judge` 报告加 `token_usage {prompt, completion}` additive 键（逐题累计）——对齐 Mem0 最接近可复现口径（其仓内指标也只有 answerer 生成 token，judge/ingest token 不在仓内指标） | eval 侧自建 chat 调用（重复造轮）；judge/ingest token 也计（Mem0 自己都不计） |
| **R-M58-6 报告 additive 三键** | `EvalReport` 加：`dataset.format`（"lingtai"/"locomo"/"longmemeval"）、`qa_judge.judge_form`（"strict_0_1"）、`qa_judge.token_usage`——全 additive 缺省不出现（无 QA 旗标时报告字节不变，既有测试锁定形态延续） | 既有键语义变化 |
| **R-M58-7 阈值门不做** | 沿现状：失败条件全结构性（结构校验/配置缺失/空库守卫），公共基准**只报数不断言**（跨模型/跨配置跑分是回归护栏用途——阈值断言属使用方裁量） | baseline 阈值门（口径漂移即红——先让数字跑起来） |

**非目标（v1 明确不做）**：数据集下载器/缓存；嵌入模型选型（GAP-9 第二步——天花板本质路径，独立线）；Mem0 式 web UI 逐题比对；BEAM runner；多 cutoff 矩阵（top-k 200 窗）；judge 数值分口径；跨系统数字直接对比表。

## 1. 实现面

### datasets 模块（eval_datasets.rs 新文件）

```rust
/// （M58）公共评测数据集 → 灵台 Dataset 的转换与装载（从 convert_bench
/// example 提库——example 不可被库代码 import；eval.rs 5393 行不再增厚）。
/// 三格式：lingtai（既有 schema，走 parse_dataset_file 零漂移）/ locomo
/// （snap-research locomo10.json：session 轮次→memory、QA→query、gold=
/// evidence dia_ids、category 子集归类沿 convert_bench 保守命名）/
/// longmemeval（HF longmemeval-cleaned：haystack_sessions→memory、gold
/// turn 级 has_answer→answer_session_ids、六类 question_type 子集、
/// **answer 补格映射**〔converter 零假数据时期刻意不透传，M58 QA 链需要〕）。
pub fn detect_dataset_format(json: &serde_json::Value) -> Result<DatasetFormat>;
pub fn load_dataset_file(path: &Path, format: DatasetFormat) -> Result<Dataset>;
```

- 探测特征：顶键 `memories`→lingtai / `samples`→locomo / `question_type`（数组首元素）→longmemeval；无特征命中 → Invalid（文案列三格式与获取指引）。显式 `--dataset-format` 跳过探测。
- LoCoMo/LongMemEval 映射规则**逐字沿 convert_bench 既有实现**（id 方案/subset 归类/gold 优先级/跳过计数），仅补 LongMemEval answer 一格。
- 测试从 example 搬迁 + 补探测/answer 格用例。

### eval 接线

- `--dataset-format`（clap ValueEnum 四值，缺省 auto；`--suite` 冲突关系沿 `--dataset-file` 既有）。
- 装载分支：`parse_dataset_file` 前按 format 分派（lingtai → 既有函数原样；locomo/longmemeval → eval_datasets::load）。
- answerer 切 `complete_with_usage`（qa 生成路径；judge 沿 `complete`——8 token 判分不值得计量）；usage 逐题累计进 `QaJudgeMetrics.token_usage`。

### core llm.rs

```rust
pub struct ChatCompletion { pub content: String, pub prompt_tokens: u64, pub completion_tokens: u64 }
/// complete 的 usage 携带形态（M58 token 计量）——既有 complete 零改动；
/// usage 字段缺失容错 0（非 OpenAI 兼容端不炸）。
pub async fn complete_with_usage(&self, system: &str, user: &str, max_tokens: u32) -> Result<ChatCompletion>;
```

## 2. 零漂移与已知边界

- 既有 `--suite`/`--dataset-file`（lingtai 格式）/全部 QA 旗标行为与报告键零变化；缺省路径零网络全本地确定性铁则延续（官方 JSON 用户自置）。路由/MCP/子命令计数全不变（eval 旗标 additive）。
- 已知边界（文档如实记）：① **嵌入天花板**——bge-m3 r@20≈0.716 检索硬上限（A 组实证 gold 双路 top-100 不进），公共基准 answer 准确率被封顶，换嵌入模型是本质路径（递延第二步）；② judge 口径差——严格 0/1 vs Mem0 数值分+0.5 阈值，跨系统数字不可直接比；③ QA_CONTEXT_TOP=5 vs Mem0 top-200（扩窗负收益实证）；④ LongMemEval 无 answer 题跳过如实计（不造参考答案）；⑤ 许可证未核实——数据集获取指引附「自查许可」提示。

## 3. 测试计划

| 层 | 用例 |
|---|---|
| datasets 模块 | 三格式探测（特征命中/显式跳过/无特征 Invalid）；locomo 映射搬迁回归（既有断言照绿）；longmemeval answer 补格（有 answer 映射/无 answer 跳过计数）；gold 悬空/空守卫沿既有 |
| eval 接线 | `--dataset-format lingtai` 与缺省 auto 等价（既有 dataset-file 测试照绿=零漂移）；format 键入报告（三值）；无 QA 旗标报告字节不变；token_usage 键缺省不出现/在场累计正确 |
| llm.rs | complete_with_usage 解析（usage 在场抽取/缺失容错 0）；complete 零改动回归 |
| 回归 | test-all rc=0 + accept-m3 照绿 |

## 4. 文档滚动

docs/testing.md + .zh-CN.md（评测节：公共基准口径——两数据集获取指引/运行命令样例/judge 口径声明〔严格 0/1 与 Mem0 不可比〕/天花板披露/许可证自查提示）；docs/api.md + .zh-CN.md（CLI 表 eval 行补 --dataset-format 旗标）；architecture.md 双语（远期候选「更强嵌入模型」句挂上 GAP-9 第二步联动语）。README/configuration/frozen-contracts 不涉。

## 5. 实现面预估

T1（core llm.rs complete_with_usage + 测试）；T2（eval_datasets.rs 提库 + answer 补格 + 探测 + 测试搬迁，example 薄壳化）；T3（eval 接线：旗标/装载分支/token 计量/报告三键 + 测试）；T4（文档滚动）；T5（全量回归 + 终审）。

## 6. 递延清单

嵌入模型选型（GAP-9 第二步——天花板本质路径，与 runner 读数联动决策）；数据集下载器/缓存；web UI 逐题比对；BEAM runner；多 cutoff 矩阵；judge 数值分口径；judge/ingest token 计量；跨系统对比表；许可证核实（随获取指引提示自查）。
