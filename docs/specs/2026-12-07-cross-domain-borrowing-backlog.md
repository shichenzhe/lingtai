# 跨域借鉴候选待办（2026-12-07 第一性原理盘点）

> 过程产出记录：跨域借鉴方向的候选 backlog 与业界证据分桶，供排期择条立项。
> 立项后以对应 spec / SDD 账本为准，本档不承载现行事实（冲突时以 docs/ 板块与代码为准）。

## 一、第一性原理定位

Agent 记忆系统的根本问题：把信息从「产生它的时刻」搬运到「需要它的时刻」——跨过时间与会话/机器两重边界，在上下文（注意力）预算稀缺约束下，让搬运信息的边际价值大于全链路成本（存储 + 检索 + 维护 + 污染风险）。

四条派生张力 → 各对应一组候选：

| 张力 | 对应候选 |
|---|---|
| 保真 vs 压缩 | 分层压实触发、rate-distortion pass 预算 |
| 可达性 vs 持久性 | 双强度/FSRS、MMR 打包、QPP 后半、干扰收益实证、type 分层衰减率 |
| 吸收 vs 污染 | taint 信任分层（untrusted 隔离已有，见 architecture.md §7.8） |
| 行为有效 vs 组装正确 | SPC 产出遥测、裁决回放集、记忆 bisect |

## 二、业界证据分桶（过滤规则）

标注约定：【共识】= 邻域行业公论/教科书级；【推断】= 基于文献判断、未逐产品核证。
元前提：AI agent memory 领域本身太年轻，无「成熟产品反证库」；最硬证据来自搜索/推荐/SRE/企业 KM 四邻域 + 本仓自有负读数（图路入排名 −19.4% MRR，architecture.md §7.6）。

### A 桶：真反证/工业界弃用级（不做或收窄）

| 项 | 反证 | 裁决 |
|---|---|---|
| QPP 预测器（融合分数分布预测检索质量） | 学术成熟（WIG/NQC）但生产检索系统几乎无部署记录；工业走事后行为信号路线（改写率/点击）【共识】 | 砍预测器；保留后半「低置信元信号返回 agent」（calibrated abstention 正面路线） |
| SPC 复杂形态（CUSUM/自动调参/多变量控制图） | AIOps 退潮教训：非平稳流量下 ML 异常检测 → 告警疲劳 → 被无视；业界退回简单阈值 + SLO burn-rate【共识】；dream 产出恰是强非平稳（新 owner/backlog 洪峰/调度变更） | 收窄为单计数器 EWMA + 固定阈值 + 告警事件，不自动调参 |

### B 桶：邻域有明确失败模式——方向保留、天真接法出局

| 项 | 已知失败模式 | 设计约束（绕开天真接法） |
|---|---|---|
| FSRS/用进废退（双强度模型） | 推荐系统退化反馈回路（越被检索越强→越被检索，popularity bias/富者愈富）；显式反馈稀疏（搜索/推荐公论：thumbs 信号量不足以撑学习）【共识】 | adopted 不直接乘上去：exploration、位置去偏、小权重起步；`feedback_net = adopted − rejected` 线性草案是安全低配形态 |
| 自动 adopted（检索即写/reconsolidation） | LLM 引用忠实性：引用 ≠ 使用，模型引用常是装饰性【现象共识，程度推断】 | 自动信号低权重入模，或先做位置先验去偏再入模 |
| 裁决回放集（判例遵循率回归门） | golden set 腐化（分布漂移后回放集失真）；teaching-to-the-test（prompt 过拟合回放集）【共识】；本体是 LLMOps 正面实践（promptfoo/LangSmith 类） | 滚动补充 + 留出集纪律必须写入 spec 才能开工 |
| MMR + knapsack 上下文打包 | 证据任务面条件性：宽召回益、pinpoint 损【共识】；lost-in-the-middle 表明位置安排比选择优化优先【共识】；RAG 主流栈提供但默认关【推断】 | 不默认开；按任务面分桶 A/B；位置安排（头尾优先）先于选择优化 |
| 记忆 bisect（as-of × eval 逐轮归因） | LLM-judge 方差可能淹没逐轮 delta（本仓 +3.2pp ≈ 0.94σ 自有警示） | 只信大幅跳变或多 seed 复跑，否则归因输出是自信的假箭头 |
| transactive memory / KM 面 | 企业 KM 墓场：只建沉淀面、无注意力面（推送/嵌入工作流）= ghost town【共识】；本仓 handoff「接收方无感知」边界（architecture.md §10）是同一签名 | 排最后，等 IM push / webhook 注意力面落地后再议 |

### C 桶：正面验证级（可放心做）

裁决回放本体（LLMOps prompt 回归已标准实践）、LSM 体积触发压实（数据库十年实践）、分层抽样审计（统计百年实践）、按类保管期限表（S3 lifecycle 同构）、events 分级保留（Kafka log compaction 同构）、硬负例 → embedding 微调（BGE 官方训练配方即用硬负例【共识】；附曝光偏差注：未检出条目永远拿不到信号）、taint 信任分层（安全工具常规）、干扰收益测量（纯度量无风险）、profile 预载预取（确定性收益，非投机预取——浏览器投机预取的轻微负面记录不适用此形态）。

沉默证据注：主流助手产品公开做法里看不到衰减/间隔重复路线，但这不构成反证（不做的理由可能只是工程优先级）。

## 三、优先级待办（本档的排期结论）

| 序 | 项 | 一句话 | 前置条件 | 状态 |
|---|---|---|---|---|
| 1 | SPC 收窄版（原 #4） | dream 产出计数器零产出规则 + 单 EWMA + 固定阈值 + 告警事件 | 无（纯消费侧，契约零变更） | 已落地（2026-12-07 批次，spec 2026-12-07-monitor-sched-design.md；server 568 测试全绿，test-all 待跑） |
| 2 | 裁决回放集（原 #2） | conflicts 四分支 + 审批事件 → prompt 改版回归门（判例遵循率） | 滚动补充 + 留出集纪律入 spec | 已落地（2026-12-08 批次，spec 2026-12-08-adjudication-replay-design.md；`lingtai eval --adjudicate-replay`，cli 377 + dream 310 测试全绿；真 LLM 读数待积累判例后跑） |
| 3 | 信号采集与去偏（原 #1+#12 合并） | 隐式 adopted 采集、位置去偏、低权重起步；FSRS 形态等信号存量读数 | 信号存量与去偏效果读数 | 采集半边已落地（2026-12-08 批次，spec 2026-12-08-exposure-signals-design.md：`memory.exposed` 曝光分母 + feedback rank/source 溯源键；服务端采集反转免 hook）；消费半边（FSRS/feedback_net）等存量读数 |
| 4 | QPP 后半（原 #9 降级） | 低置信元信号返回 agent（建议换问法/走 /api/graph） | — | 已落地（2026-12-08，spec 2026-12-08-confidence-hint-design.md：thin + rerank 分数门；no-consensus 经用户裁决出局，rerank_score_min 缺省 0.0=门关） |
| 5 | transactive/KM 面（原 #19） | 「谁知道什么」元记忆画像 | IM push 注意力面落地 | 搁置（前置 IM push 注意力面未落地，2026-12-08 记档搁置；业界惯例：只建沉淀面无注意力面 = ghost town，B 桶同款裁决；前置落地后重开） |
| 池 | MMR 打包（#5）/ 记忆 bisect（#3）/ 会话预取 / 硬负例微调闭环 / 干扰收益实证（已落地 2026-12-08，spec 2026-12-08-context-sweep-design.md：k-sweep 臂，真模型曲线后补） / taint 分层 / IRT 加权评测 / rate-distortion 预算 / type 分层衰减率 | 约束见 B/C 桶对应行 | — | 候选（events 压缩 + 按类期限表两项已落地 2026-12-08，spec 2026-12-08-events-retention-design.md：白名单制 + events.pruned 自审计；分层抽样审计已落地 2026-12-08，spec 2026-12-08-quality-audit-design.md：dream 第十一 pass 五层三布尔纯读数，缺省关） |

## 四、变更记档

- 2026-12-07：初版（第一性原理跨域盘点对话 → 用户裁决「按优先级记录待办，先做第一条」；A/B/C 分桶为当轮过滤结论，业界证据标注见 §二）。
- 2026-12-08：优先级表 1–4 项全数落地回标（monitor 门 / 裁决回放臂 / 曝光信号采集半边 / confidence hint，两次 --no-ff 合入 main）；第 5 项记档搁置（前置 IM push 未落地）。§三 定稿，迭代工单三件全部完成（工单档见 2026-12-08-cross-domain-iteration-directive.md）。
