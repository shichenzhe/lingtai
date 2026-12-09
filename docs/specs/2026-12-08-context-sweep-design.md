# 干扰收益实证设计（QA 上下文 k-sweep 臂，跨域池内项）

> 2026-12-08 批次 spec。来源：跨域池内「干扰收益实证」（B 桶约束：宽召回
> 益 vs pinpoint 损任务面条件性 + lost-in-the-middle——位置安排先于选择
> 优化；本项为其供数）。裁决链见 `.superpowers/sdd/2026-12-08-context-sweep/`。

## 一、设计裁决

- **R-1（变量隔离）**：同一检索命中集（确定性），只变「进上下文条数」
  take(k)——逐查询 QA 块内嵌 k 遍历，零重检索；gen/judge 逐 k 逐题
  重跑（判分 0/1 复用）。
- **R-2（入口）**：`--qa-context-sweep 1,3,5,10`（逗号列表 free-form；
  requires qa_judge；与 --qa-context-top conflicts；缺席 = 现行为零漂移）。
- **R-3（报告）**：`qa_judge.context_sweep` additive 段（旗标关 None
  skip）：per-k `{k, accuracy, n, delta_vs_first}`——delta 基线 = 首值
  （最小 k；干扰净效应 = 相对最小上下文的增益曲线；非单调 = 干扰在场
  的直接证据）。
- **R-4（行为门）**：本体即真模型读数（gen+judge 需 [llm.chat]）——本机
  无配置：代码 + 部署侧跑次手册记档（quality audit 先例）。

## 二、测试与验收

sweep 值解析/互斥校验；delta 纯函数矩阵（单调/峰值/首值基线/零分母）；
报告 additive 键在场/缺席两态；clippy/fmt/test-all。

## 三、变更记档

- 2026-12-08：初版（用户裁决三项拍板：逗号列表 / additive 段 / vs 首值）。

## 四、落地记档（2026-12-08）

- 落点：`--qa-context-sweep`（value_delimiter 逗号表，clap 层
  requires=qa_judge / conflicts=qa_context_top，execute 层空表/含 0
  防御门）；QA 块内嵌 k 遍历（`sweep_vals` 缺省单值 = 原行为零漂移；
  主链 score/per_query/by_subset/进度行只反映首值基线，token_usage 计
  全量诚实）；报告 `qa_judge.context_sweep` additive 段（skip-None）。
- 复核两断言落定：QA 链确在逐查询循环内（hits 就地复用，零重检索）✓；
  报告 additive 面 = QaJudgeMetrics Option 字段 + skip_serializing ✓。
- 门禁：sweep 纯函数 2 例（单调劣化/中段峰/零分母）+ cli 361 /
  clippy 0 / fmt 净；全量 test-all ALL PASS rc=0（3296s，skip-warn 12
  处设计内）。
- 行为门（R-4）：真模型读数后补——部署侧跑次：
  `LINGTAI_EVAL_EXTRA_TOML`（含 [llm.chat]）+ `lingtai eval --qa-judge
  --qa-context-sweep 1,3,5,10`，读报告 context_sweep 段曲线。

## 五、行为门读数补记（2026-12-09，真模型曲线收口）

- 环境：omlx @127.0.0.1:8002 Qwen3.6-35B-A3B-4bit（enable_thinking =
  false）；LOCOMO cat2 时序题 60 题子集（gold 会话邻域 688 条记忆做
  检索干扰面），纯 BM25（无 embedding/rerank），n=54。
- 曲线：k=1 0.1296 → k=3 0.1296（Δ0）→ k=5 0.1667（**+3.7pp**，恰越
  3.2pp 噪声带）→ k=10 0.1667（平台，无回撤）。3:12 全程。
- 解读：宽上下文**有益后饱和**形态（+3.7pp 单跑读数，多 seed 可
  确证）；**无干扰回撤证据**——本数据面不支持装 MMR 去重门（MMR
  出池状态维持，B 桶「无读数不装门」边界现在有了读数支撑：读数
  本身说「别装」）。绝对 accuracy 低是 BM25+小模型简答的正常基线。
- 复跑：`LINGTAI_EVAL_EXTRA_TOML="[llm.chat]…" lingtai eval
  --dataset-file <lme 子集> --k 5 --qa-judge --qa-context-sweep 1,3,5,10 --json`。
