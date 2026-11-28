# 测试与评测（testing）

中文 | [English](testing.md)

> **定位**：本文件是 LingTai 测试与评测面的权威文档——检索质量评测（`lingtai eval`）、全量测试口径、验收脚本体系（两轮脚本精简后布局）、测试容器矩阵与环境陷阱。配置键参考见 [configuration.md](configuration.md)；验收脚本冻结规约的条款本体见 [frozen-contracts.md](frozen-contracts.md)。

## 1. 检索质量评测（`lingtai eval`）

- 自起**临时 serve**（tempdir + 随机端口 + 子进程，退出全清）跑确定性数据集 `synth-zh-100`（seed 固定）：词法簇（共享关键词）+ 改写簇（同义表述、词法零重叠），配比 **词法:改写 = 3:2**，跨 scope 播种。指标：recall@k（--k）与 MRR，**分列词法/改写子集**——改写子集差值 = 混合增益；纯 BM25 态改写子集 recall≈0 是框架自检。
- **外部基准**：`--dataset-file <path>`（与 `--suite` 互斥）加载单 JSON 数据集 `{memories, queries}`——确定性校验（重复 id / 悬空 gold / 空 gold / 坏 JSON 带定位报错）；报告 additive `dataset` 溯源块；scope-prefix sanity 拆信号（外部集探针零命中报 n/a 不误报）。转换脚本 = `cargo run -p lingtai-cli --example convert_bench`（LOCOMO/LongMemEval → loader schema；M58 起转换逻辑提库至 crate 内模块 `src/cli/commands/eval_datasets.rs`，example 退化为薄壳，单测随 `cargo test -p lingtai-cli` 常规进门——不再有 `--examples` 特例）。
- 注入面：`--embedding-url/--embedding-model`、`LINGTAI_EVAL_EXTRA_TOML` 注入任意配置段（A/B 权重/rrf_k/type_weights 的官方途径）、`--json` 机读、`--seed/--adopt`。
- **执行效率**：①`--data-dir <PATH>` 预热库跨臂复用（目录含 `eval-seed-map.json` 语料指纹；双守卫明确报错；**铁律：多臂每臂 `cp -r` 副本**——检索命中触 `touch_accessed` 回写，共路径互污 recency 底账）②`--warmup-secs <N>` 图边集收敛等待（8 样本轮询 `/api/graph`，连续两间隔三读数持平 = converged；配 `[llm.chat]` 让 link pass 产边后才有意义）③播种/异质化并发 8，**打分保持串行**——recency 回写时序是跨臂可比性前提。LLM 臂提速另见 `[llm.chat] enable_thinking`。
- **QA-judge**：`--qa-judge` 在检索打分之上加 LLM-as-judge 读数（业界 Mem0/Zep QA 口径）——每查询检索 top-5 命中作上下文 → chat 生成简答 → judge 严格 0/1（非法输出按 0 计 + `judge_parse_fail` 计数不剔分母）→ 报告 additive `qa_judge{score,n,judge_parse_fail,judge_model}` 块（旗标关 = 键不出现）。QA 链嵌在逐查询循环内串行执行；两类查询不进 QA 分母——HTTP 400 语法类 skip 与缺 answer。数据集 queries 可带 `answer`（参考答案）；chat 配置与 serve 同源（eval 进程内解析 `LINGTAI_EVAL_EXTRA_TOML` 的 `[llm.chat]` 段）。**同模型局限**：生成器与 judge 共用同一端点（自评偏差已知，`judge_model` 键留溯源）。
- opt-in 细化旗标（均仅 `--qa-judge` 开时生效，缺省关 = 零漂移）：`--qa-context-date`（生成上下文日期前缀——日期源 = 命中 sources 首个 `lt:t:` 指针回溯 transcript at，无指针不猜日期）、`--qa-bootstrap-context`（QA 上下文分层前置——主检索后追加 type=user/semantic 两路 top-3 模拟会话启动分层读取；检索打分不受影响）、`--qa-per-query`（报告加 per_query 数组——需与 --qa-judge 同给）。
- 这是检索校准缺省与后续调参的实证基座（读数口径与日期标注如上；历史全量实测读数台账见 `.superpowers/sdd/` 账本与 `docs/specs/` 主 spec §12——过程产出记录）。
- **检索图路 A/B 判负（2026-11-25）**：v4 devlog 冻结库（1342 记忆、8565 link 边、混合形态带嵌入、219 条 LLM 派生查询）上 `graph_weight=0.1` 与 `0.3` 均**劣于关闭**：MRR 0.8531→0.6880/0.6888（-19.4%）、r@5 0.9725→0.9450——与权重无关 = 第三路 RRF 本身污染排序（link 边是「同主题」弱共识非「同 gold」等价；其联想价值已被基线 r@20 召回并集 0.99 覆盖）。与 A 组召回窗扩大判负同失败模式（弱共识挤强命中）。检索图路同日**移除**；graph_hits 块刻意在排序之外消费图——正是本判负的设计教训。伴随记档两坑：图路只在完整混合形态生效（纯 BM25 降级路在图路段之前 early-return）；devqa 数据集跨库再生复用须核对 corpus∩library id 重叠（`--resume` 再消化会整体换 ULID）。
- **实体图谱 QA 对照（上图路判负的反向读数）**：同一 `--qa-judge` 口径，devqa 数据集两臂（218 条查询；实体库 2978 实体 / 2695 关系）——对照臂（检索 top-5 正文作上下文）0.5275 vs 图谱臂（同 hits + `graph_hits` 三元组文本进上下文）0.5596——**+3.2pp（相对 +6.1%）**；`graph_hits` 覆盖 211/218 条（96.3%）。两读数并置：检索图路（已废止）把图放进排序（RRF 第三路）测得 -19.4% MRR；实体图谱把图放在排序之外（独立上下文块）QA 测得 +3.2pp——「图的价值在排序外消费」。统计诚实：n=218，点估计为正不构成强显著（+7 题 ≈ 0.94σ）；生成与判分同模型（上文同模型局限）；强化路径（多 seed / 异模型 judge / 分 subset 归因）待做。

### 1.1 公共基准口径（LoCoMo / LongMemEval 直读，M58）

- **直读接线**：`--dataset-file <官方JSON>` + `--dataset-format auto|lingtai|locomo|longmemeval`（缺省 auto 按 schema 特征探测：lingtai = 顶键 `memories` / locomo = 顶键 `samples`〔HF 包装形态〕或顶层数组元素含 `conversation` / longmemeval = 数组元素含 `question_type`〔或 `question_id`〕；无特征命中报错并附三格式与获取指引——显式指定跳过探测）。既有 lingtai 格式零漂移（auto 命中或显式 `lingtai` 即走原 parse_dataset_file 全套校验）。LongMemEval 的 `answer` 补格透传（QA judge 链的参考答案锚；无 answer 题不跳过如实计——gold 缺失才是跳过因）。报告 additive 键：`dataset.format`（"lingtai"/"locomo"/"longmemeval"）、`qa_judge.judge_form`（恒 `"strict_0_1"`）、`qa_judge.token_usage`（answerer 逐题累计 prompt/completion——judge 判分不计量）。
- **获取指引（数据集不内置不下载——缺省路径零网络全本地确定性铁则；许可证使用前自查）**：LoCoMo（ACL 2024）= github.com/snap-research/locomo 的 `data/locomo10.json`；LongMemEval（ICLR 2025）= HF `xiaowu0162/longmemeval-cleaned`（oracle/s/m 三变体，建议 `longmemeval_oracle.json` 起步）；HF 直连不可达设 `HF_ENDPOINT=https://hf-mirror.com` 走镜像。许可证**均未核实**（LoCoMo 疑 CC BY-NC、LongMemEval 疑 CC BY 4.0）——使用前自行核查官方仓库/数据卡，本仓不分发不背书。
- **运行样例**：`lingtai eval --dataset-file locomo10.json --k 5,20 --json --embedding-url <url> --embedding-model bge-m3`；QA 面沿既有旗标与注入（`--qa-judge`〔+细化旗标〕+ `LINGTAI_EVAL_EXTRA_TOML` 注入 `[llm.chat]` 段——参考答案判分锚即上文 answer 补格）。
- **judge 口径声明（跨系统数字不可直接比）**：灵台 QA judge 是严格 0/1（报告 `qa_judge.judge_form: "strict_0_1"` 键自证）；Mem0 memory-benchmarks 是数值分 ≥0.5 计对——两口径数字**不可直接比**。QA 上下文窗灵台 top-5 vs Mem0 top-200：扩窗负收益已本仓 A 组实验实证（弱共识挤强命中）——窗宽差异是实测裁定非缺陷。
- **天花板披露（如实）**：bge-m3 下 r@20 ≈ 0.716 是检索面硬上限（A 组实证 gold 双路 top-100 都进不了——见 architecture.md §12 远期候选「更强嵌入模型」），公共基准 answer 准确率被此封顶；嵌入模型选型是 GAP-9 第二步（本质路径——M58 runner 已落地，读数直接联动选型）。
- **嵌入选型首读数（GAP-9 第二步，2026-11-27，devqa-m43 258 查询 × 1325 语料 A/B；同 judge 同 chat，嵌入唯一变量）**：bge-m3（现行）R@5/R@20/MRR/QA = 0.8359/0.9416/0.7918/0.7471 对 Qwen3-Embedding-0.6B-8bit = 0.7720/0.8729/0.7477/0.7276——候选双召回档负 6-7pp（分层：cross-topic 候选反超 +10pp，但 profile −26.7pp / temporal −7.7pp 拖垮整体）。**裁定：bge-m3 留任默认（读数背书）。**重要口径 caveat：Qwen3-Embedding 是 instruction-aware 模型（query 侧需 `Instruct: … Query: …` 前缀才满发挥）——灵台 Embedder 调用面裸 query 直调，本读数量的是 0.6B 的**欠优用法**而非其上限；公平重测需 per-model instruction 前缀调用面（**已落 M67 `query_prefix`**，同数据集带前缀臂 C：0.7964/0.9030/0.7541/0.7432——前缀较裸 query 臂 B 回升 +2.4/+3.0pp 召回，但仍全面落后 bge-m3 约 4pp；分层 B→C：cross-topic 0.55→0.60、profile 0.60→0.667、temporal 0.662→0.692）。**终局裁定：本负载（中文技术记忆语料）bge-m3 留任默认——0.6B 档满血仍负；A 组「gold 双路 top-100 不进」天花板的剩余路径 = 8B 档（4096 维，维度迁移 + 推理慢，增幅存疑）或领域微调嵌入。**
- **嵌入选型二轮——8B 档（GAP-9 第二轮，2026-11-28，devqa-v4 219 查询 × 1342 语料 A′/D′ 双臂重跑；同 judge 同 chat，嵌入唯一变量）**：原 m43 数据集 /tmp 已失，devqa-v4.json 是记忆预备案的正规替代（同生成器族）——**两臂内部可比，但与一轮 m43 读数不可跨集直接比**。Qwen3-Embedding-8B-4bit-DWQ 满血（官方 `Instruct: … Query: ` 前缀 + dims=4096）：R@5/R@20/MRR/QA = 0.9220/0.9817/0.8375/0.8349 对 bge-m3 基线 0.9312/0.9702/0.8388/0.8394——全面持平，8B 唯一领先档 R@20（+1.1pp 深召回），消费主面 R@5（−0.9pp）与端到端 QA（−0.5pp）均微落后；temporal −5pp（0.847 对 0.898）。**裁定：8B 档（4096 维迁移 + 推理慢数倍 + 4bit 量化）在本负载不构成换模理由——与一轮合并（0.6B 满血负 4pp），bge-m3 留任在 Qwen3 嵌入族全线终局坐实；天花板剩余路径仅领域微调嵌入。**随线工装修复：`serve_toml` 在 `LINGTAI_EVAL_EXTRA_TOML` 自带 `[llm.embedding]` 段时参数段让位（此前文本拼接成 duplicate-key TOML 解析错——EXTRA 面是 `dims`/`query_prefix` 的唯一通道）。

## 2. 全量测试口径

- **全量口径（2026-11-24 实跑）**：1085 个测试通过 / 41 suites（cargo test --workspace --all-targets；含 PG 真库参数化等价）。标准入口 `scripts/test-all.sh` 四段：① workspace 测试（`--all-targets`——plain `cargo test` 不执行 example 单测，早期教训）② `-p lingtai-cli --examples` 独立段 ③ clippy -D warnings ④ fmt --check；日志 tee `target/test-all.log`，尾行 `== test-all EXIT rc=N ==` 完成标记（SIGINT/SIGTERM 也打标记后退出——日志尾无 EXIT 行 = 进程被静默终止，须排查而不是当成功）；fail-fast 带段名。关键性质：双后端逐测试等价、恒等式锁定（explain/recall）、行为级断言（wiremock 请求体/计数、库行级、版本链行数、逐字节输出比对）。
- **提案族等价（M51）**：PG 真库参数化等价矩阵同载提案族——propose 校验链（缺目标 / 目标非 active / 提案嵌套提案 / 单开提案互斥 / 成功形态逐字段）、apply 单事务（edit：版本链快照+全量改写+提案归档；deprecate：目标置 conflict）、驳回零副作用、目标 archived 双拒（propose 与 apply 均拒）。
- **反馈族测试（M52）**：core 门面（枚举校验 / 缺目标 NotFound / 事件行形态——kind、payload 三键含 query 缺省 null、actor）+ serve 路由族（采集门与错误码矩阵、reader 门 403、无鉴权 actor 回落 `x-lingtai-actor`、summary 聚合正确性：计票 / 净负排序 / 时间窗 / scope 前缀 / limit 截断 / 可见性过滤）+ MCP wire（tools/list 第八件在列、direct 面 owner 门三态带事件回读、rest 中继 wiremock 契约锁定）；事件写入本身走既有双后端 `append_event` 公共路径——无新 SQL 面。
- **transcripts 检索族测试（M53）**：store 层上双后端等价矩阵（sqlite inline `list_transcripts_filter_query_range_order_paging` / `list_transcripts_summary_projection` + PG 参数化同名断言组——等值×4 过滤矩阵单独与组合、q 子串命中/不命中含 `%`/`_`/`\` 字面转义与 ASCII 大小写不敏感、时间窗闭区间两界、`at DESC, id ASC` 并列确定性、limit/offset 翻页窗口完整性、摘要投影 excerpt 200 截断/字符数口径含中文、空集）+ serve 路由族 `tests/transcripts_list.rs`（九例：超管全量列表+过滤栈、无鉴权全量+owner 入参可用、q 大小写不敏感+% 字面、普通用户 owner 硬门入参无视、空串参数与非法 RFC3339 → 400、limit 钳 1/100+offset 窗口、裸数组摘要投影不出 content、既有 {id} 行 id 下钻零回归）。
- **as-of 族测试（M57 Part B）**：store 层上双后端等价矩阵（sqlite inline `get_memory_as_of_intervals_and_boundaries` + PG 参数化 `get_memory_as_of_equivalent_across_backends`——定界矩阵：`T < at(v1)` → v1 初态 / 区间内 → 对应快照 / `at ≥` 末条快照 → 当前行 / `T == at(vK)` 严格大于边界 → vK 之后形态 / 跨回滚链（回滚本身也是变更——as-of 跨回滚正确）/ 未知 id → None / 空 at → Invalid）+ `tests/serve.rs` serve 路由族（三区间 + T 等于末条快照边界且 `as_of_version` 为 JSON null、`as_of` 回显归一 UTC 串含 `+08:00` 偏移形态归一、无 at 与未知查询参 → 双键不出现——零漂移、空串/坏格式/缺时区 → 400、未知 id → 404、reader 门按命中形态 scope 判、quiet 断言——`last_accessed_at` 不动而缺省 GET 仍喂 recency）。
- **别名/消歧族测试（M57 Part A）**：v18 迁移双后端（手工构造 v17 形态库升级无感——版本推进表补上、探针丢表自愈、`UNIQUE(scope, alias)` 库级兜底）；store 三方法等价矩阵（同目标重链幂等 no-op / 异目标链 → Invalid / 别名撞任何既有 canonical 名 → Invalid / resolve + list 的 names 过滤与全量两形态）；`lingtai-dream` 的 entity pass 三级判同族（别名精确命中复用 canonical id 不新建行、LLM same 落别名且 canonical 名不变 + 事件 additive 计数键 + 判同输入恒脱敏、distinct 否决 → 新建 + `ea:` memo 经水位回拨重扫零 LLM 调用实证、判同失败计数跳过且水位照常推进）；`lingtai-core` 查询侧解析族（别名命中解析进种子且 `graph_hits` wire 不变、MIN_MATCH_CHARS 长度门对别名与 canonical 名同口径、别名拉取失败 **fail-open**——只丢扩展候选不丢搜索主路）。

## 3. 验收脚本体系（两轮脚本精简后布局）

- 里程碑验收（端到端锁行为，冻结规约条款本体见 [frozen-contracts.md](frozen-contracts.md)）：**活跃验收面收口至 accept-m3 单脚本 + 公共骨架 lib.sh；archive/ 下归档 11 个验收脚本 + cleanup-tmp.sh（两轮脚本精简裁定，2026-11-25）**。
- **活跃面**——`scripts/accept-m3.sh`（双后端存储抽象 serve 端到端，挂 `LINGTAI_ACCEPT_PG_DSN` 指向 15436，段 B 含灾备冒烟——PG serve 面是 cargo e2e 唯一补不上的缺口：cargo 的 serve e2e 全是 sqlite、`dual_tests` 只到 store 层）+ 公共骨架 `scripts/lib.sh`（free_port/wait_http/wait_for/hash16/urlencode/fetch/pass/fail；超时次数经 `WAIT_HTTP_TRIES`/`WAIT_FOR_TRIES` 调，调用点零改动）+ `test-all.sh`（全量四段）+ `devlog-bootstrap.sh`（自举链）。
- **归档面**——`scripts/archive/` 下 11 个验收脚本（accept-m1〔基线契约，永冻结身份保留〕/m2/m5/m7/m8/m9/m30/m31/m32/m44/m46——内容零改动，头部有精简裁定标记，复跑直接 bash 路径）与 cleanup-tmp.sh（残留清理）。归档面的 cargo 覆盖：dream 十 pass 专测 13 文件、mcp wire 三件（direct/rest/smoke_stdio）、`tests/{handoffs,project_team}.rs`、cli real-serve e2e（auth_tests/doctor/embed/pull/watch/local 系列；集群角色拆分新增 `bin_e2e.rs` 集群双进程用例 `cluster_roles_two_process_e2e`——同库 api+worker：并存、api 写入落库、第二 worker fail-fast、worker 停后 api 独立存活；依赖 PG 容器，容器未起 skip-warn 降级）；**已知缺口** = 全链串联视角（真 serve+调度器+stub LLM 的 bash 端到端，如 /review 观测 e2e、管理面 UI）退出日常验证面——见 frozen-contracts.md 条款 1 脚本精简条。

## 4. 测试容器矩阵与环境陷阱

- **测试环境**（开发机，2026-11-24 起**单容器三库矩阵** + Neo4j）：colima dev profile 上 `lingtai-pg17-all` @127.0.0.1:15436 一个 PG17 三合一实例（age 1.7.0 + pg_search 0.27.0 + vector 0.8.7，compose 定义 `environments/pg17-all/`）以 database 隔离承载三路 PG 测试矩阵（`lingtai_test` pg_search 主路径 / `lingtai_tantivy` 逃生舱夹具 / `lingtai_age` AGE 图）+ 实例级引导（`lingtai_ro` 仅 CONNECT 角色 / `lingtai_noext` / `lingtai_test_restore` 库，容器重建后重做）+ Neo4j 容器 @17687（独立容器，承载三图实现等价矩阵）+ `LINGTAI_ACCEPT_PG_DSN`（验收，指向 15436）；PATH 前置 `/opt/homebrew/opt/libpq/bin`；机器级步骤在项目记忆 lingtai-pg-test-env。此前 15432/15433/15434 三容器布局已退役。
- PG/图引擎真库测试依赖容器（colima dev profile），**DSN 缺省值已内置于 test-all.sh**：`LINGTAI_TEST_PG_DSN`→`/lingtai_tantivy`（tantivy 逃生舱路径）、`LINGTAI_TEST_PGSEARCH_DSN`→`/lingtai_test`（pg_search 主路径）、`LINGTAI_TEST_AGE_DSN`→`/lingtai_age`（AGE 图引擎，库上已 `CREATE EXTENSION age` + `create_graph('lingtai')`）；`LINGTAI_TEST_NEO4J_URI`@17687。
- **陷阱**（改动与排查前先核对）：
  - 容器未起时 PG/图用例**静默降级**（skip-warn 只跑 sqlite，测试数不变）——全绿 ≠ 双后端真跑了。跑前 `docker --context colima-dev ps` 确认容器活着。
  - 全量测试跨进程共享 PG 测试库会互 truncate 制造假失败——**全量应排队执行，勿并行**。
  - plain `cargo test --workspace` 不执行 example 单测（只编译；早期教训）——全量口径必须 `--all-targets`。
  - `LINGTAI_TEST_PG_RESTORE_DSN` 勿配只读用户（快照 restore 用例会 42501 红）。
  - lingtai-cli watch daemon deadline 两例为负载敏感用例（高压偶发超时台账在案）。
  - serve 多用户夹具全部走 DB 建号（生产同链路）。

## 5. SDD 流程

- **SDD 流程**（superpowers:subagent-driven-development）：每任务实现者→审查者→修复回合（≤5）→整分支终审；裁决链全部记 `.superpowers/sdd/<plan>/progress.md`——本文件任何条目的"为什么"都在那里。
