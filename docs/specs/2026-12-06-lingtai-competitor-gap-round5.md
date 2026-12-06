# 灵台竞品差距第五轮 backlog（2026-12-06）

**性质**：round4 全收官（b17–b22 落地 / b23 裁定关闭）之后的增量侦察轮。本轮扫描面：Mem0（Lucid Dreams/OM1）、Zep/Graphiti、Letta、**MemU**（NevaMind，新玩家）、**Cognee / Cognee Eval**（2026 新基准）、Supermemory、MCP memory server 生态、记忆安全/投毒研究面。逐项对照前四轮回标复核——**已裁决项不重复立项**。

**本轮两条主线判断**：

1. 业界共识已从「向量库存记忆」转向「治理与可信」：LoCoMo 被社区公认粗糙（各框架自报数字互不可比——MemU 声称 92.09%、Cognee 自评 ~90%、Mem0 ~87% 全是各说各话），**第三方可复现基准（Cognee Eval）成为 2026 的新可比口径**。这正对上 round4 R4-A2-③ 遗留的「公开基准真实读数待回填」。
2. 记忆投毒（memory poisoning）成为独立研究热点：经文档/邮件/网页内容注入的持久记忆操纵 + 防御方向（HITL checkpoints / anomaly detection / provenance / signing）。**灵台治理面（pending 门/矛盾对账/审计/provenance 指针族/scope ACL）在业界已属领先，但零叙事曝光**——防御矩阵的每一行灵台都有对应物，却没有任何文档把它们讲成「投毒防御」。

---

## 一、防误报复核剔除（勿重复立项）

| 外部动态 | 对照灵台现状 | 处置 |
|---|---|---|
| MemU 文件式/三层记忆（Resource/Item/Category + router 导航） | 灵台呈现面已覆盖同构物：M55 skill-md 导出、M88 claude-md 双向回注、M92/M95 skills 直读、M101 记忆浏览页；MemU 自托管形态 = Python 3.13+ / PG+pgvector，与灵台 PG 形态同构无独有面 | **不立项**。MemU 的「proactive context loading / next_step_query」见 §二 R5-C |
| Mem0 Lucid Dreams（OM1 自发精炼/自编辑记忆，2025-05 论文） | 灵台 dream 十一 pass 即同名同哲学的更完整实现（+矛盾审计/软失效/置信门槛治理面，mem0 无此层）；round3 §八 A5「只 ADD 不覆盖」哲学共识已对照过 | **不立项**（能力面无缺口） |
| LoCoMo 基准缺陷论 / 各框架自报数字互不可比 | M84 六类分层读数 + round4 R4-A2 宽松 judge 对照臂已消化「口径」半边；「第三方可比口径」半边 → R5-A | 拆两半：口径面已收口，可比面立项 R5-A |
| 多智能体信任评分框架（arXiv 2025，MCP/A2A 生态 reputation systems） | A2A 多智能体协调不在灵台限界内（灵台是记忆中枢，非 agent 编排器）；单 agent 侧的信任分级 round3 A4 已落地 | **不立项**（限界外） |
| Supermemory 云盘连接器（Google Drive/OneDrive） | 个人知识库消费域，非 Agent 工程记忆中枢定位；灵台 ingest 13 家适配器面向工程会话/文档 | **记档不立项**（域偏题；日后真有需求随 ingest 适配器家族扩展） |
| Bilinc | 两轮搜索查无此牌（疑拼写讹误） | 剔除 |
| Letta filesystem / MemOS 邻接工具 | 与 MemU 同趋势（文件式呈现），同上不立项 | 不立项 |
| MCP 官方 memory server（JSONL 知识图谱参考实现） | 能力面远低于灵台（无检索融合/无治理/无审计）；M47 图谱消费形态已覆盖其场景 | 不立项 |

---

## 二、真差距候选总表

### R5-A：Cognee Eval 第三方可比口径（对上 R4-A2-③ 遗留）

| 维度 | 内容 |
|---|---|
| 业界事实 | [Cognee Eval](https://github.com/topoteretes/cognee-eval)（[cognee](https://github.com/topoteretes/cognee) 团队，2026）：15 个 agent 记忆框架 × 12 指标（correctness/F1/hallucination/latency/token 成本），LoCoMo+LongMemEval 数据面，**同构 reasoning agent 隔离记忆效应**，LLM-as-judge（GPT-4o-mini，DeepEval harness）+ **docker 化可复现 + 公开 judge prompts/原始结果/agent logs**。社区将其视为 LoCoMo 之后的首个可比口径 |
| 灵台现状 | M58 自建 harness 直读 LoCoMo/LongMemEval（数字与业界 leaderboard 不可比——README 已自认）；R4-A2-③ 真实读数**待回填 testing.md §2.1**（round4 记档遗留） |
| 差距实质 | 不是能力差距，是**信任面差距**：灵台读数是自建 harness 自证；Cognee Eval 是唯一带公开 judge prompts 与原始结果的第三方 harness |
| 接入形态（**裁定点 R5-A-1**） | 甲：**零代码对照表**——testing.md §2.1 引用业界公开读数作业界对照列（与 R4-A2-③ 回填合并一次做，零风险）；乙：**外围 adapter**——Python adapter 经 REST 播种+检索把灵台接进其 harness 作第 16 个框架（放 eval 外围目录，不进 Rust workspace；需先侦察其 harness 的 framework 接口 + GPT-4o-mini judge 预算）；丙：不做。**乙方案需用户裁定预算与外围目录归属**。**M104 落地时修正**：GitHub API 核实 `topoteretes/cognee-eval` **不存在**（repo 404 + org 全 15 仓库列表查无对应物，2026-12-06）——搜索面讹传；Cognee 真实公开面 = 主仓库 `evals/` 目录两份自评报告（LoCoMo ~91% / BEAM 0.79，工件全公开但仍是自评）。**乙方案前提坍塌，终结记档**；甲落地为「业界公开读数对照」小节（testing.md §2.1），并披露「第三方同构 harness 查无对应物」核查结论 |
| 风险 | 甲零风险；乙中风险（Python 生态外部依赖 + judge 预算 + harness 接口未侦察——仓库抓取本轮网络失败，接入前须补侦察） |

### R5-B：记忆投毒防御叙事面（零代码，快兑现）

| 维度 | 内容 |
|---|---|
| 业界事实 | 2025 末研究热点（Frost & Sullivan 等综述）：经文档/邮件/网页注入的持久记忆投毒是 agent 长期记忆的独立攻击面；共识防御方向 = **human-in-the-loop checkpoints / anomaly detection over memory writes / provenance verification / cryptographic signing** |
| 灵台现状 | 治理面业界领先但零叙事：pending 门（HITL）+ on-write 矛盾对账（M43）+ auto_review 置信门槛 + 否决回路（M101）+ events 审计 + provenance 指针族（lt:t:/lt:e:）+ scope ACL + serve 唯一写入点——**投毒防御矩阵四行（HITL/异常检测/来源/完整性）前三行灵台全有对应物，第四行（signing）无** |
| 落点 | docs/architecture.md 安全章扩「记忆投毒防御矩阵」小节（威胁 × 灵台对应机制对照表）+ README 特性速览一行 + integrations.md ingest 面一段（采集通道的不可信内容如何被 pending 门拦截）；**零代码** |
| 相邻裁定点 R5-B-1 | 「signing」行是否补薄实现（如 events 链哈希锚或记忆条 HMAC 选项）——**倾向不立项**：威胁模型上「攻击者能改库」时应用层签名密钥同库可窃，真解法属 KMS/外部密钥域（M71 静态加密同款裁定逻辑——文档兜底收口） |
| 风险 | 零（纯文档） |

### R5-C：主动式检索薄层（可选，价值存疑）

| 维度 | 内容 |
|---|---|
| 业界事实 | [MemU](https://github.com/NevaMind-AI/memU)（NevaMind，Apache 2.0）：24/7 主动式 agent 记忆——proactive context loading（RAG 快路 + LLM 深路双模）+ `next_step_query` 预测下一步查询 + 意图预载；LoCoMo 自报 92.09% |
| 灵台现状 | 相邻面已有：query rewriting（M17/M60）、prospective memory 定时触发（M96）、MMR 多样性（M44）；无「检索结果反推 next_step_query」形态 |
| 判断 | 该形态为 always-on 消费 chatbot 设计（邮件管理/推荐/交易监控场景）；灵台定位**工程团队记忆中枢**，消费方是 IDE/CLI agent 拉取式检索。「下一步查什么」应由 agent 自身规划，记忆中枢代规划越权。**倾向记档不立项**；若日后灵台支持 always-on 场景再回来领 |

---

## 三、与既有 pending 的并线

- **R4-A2-③ 真实读数回填**（round4 记档遗留）→ 与 R5-A 甲方案同一次做（同一张表：自建读数 + 宽松口径 + Cognee Eval 业界对照列）。**M104 收口**：对照列半边落地（testing.md §2.1 业界公开读数对照小节）；跑次半边亦于同日回填（b24 收官后用户指令「继续」→ 环境补齐：omlx bge-m3-mlx-8bit @8002 + snap-research/locomo 浅克隆 → LoCoMo 混合臂重跑——search P50/P95 **38.4/46.1 ms**（n=1650，同跑检索读数复现 2026-11-28 臂 ≤0.1pp），首行落 testing.md 延迟表；**R4-A2-③ 两半边全收口**）。
- round3 §八 E3 已裁定关闭，无并线。
- main 领先 origin 55+ commits 未推送——推送时机由用户定，不在本轮批次内。

---

## 四、批次草案（供裁定）

| 批 | 主题 | 条目 | 理由 |
|---|---|---|---|
| b24（M104）✅ 已落地 | 记忆安全叙事 + 公开口径对照 | R5-B 全部 + R5-A 甲（testing.md §2.1 业界公开读数对照小节，含 cognee-eval 存在性勘误与 R4-A2-③ 对照列半边收口） | 两项都是零代码文档面，一批收口；顺手清偿 round4 遗留。spec：2026-12-06-lingtai-m104-memory-security-narrative-design.md |
| b25（M105，可选）**裁定终结** | Cognee Eval adapter 接入 | R5-A 乙 | **前提坍塌（M104 落地时核实）**：cognee-eval harness 查无对应物（GitHub API 404），无 harness 可接入——终结记档，本轮终结于 b24 |

**M 编号**：从 M104 起（M103 已占用）。

---

## 五、本轮侦察来源

- [MemU（NevaMind-AI/memU）](https://github.com/NevaMind-AI/memU) / [memu.pro](https://www.memu.pro)——README 直读核实
- [Cognee](https://github.com/topoteretes/cognee) / ~~[cognee-eval](https://github.com/topoteretes/cognee-eval)~~——**勘误（M104 落地时 GitHub API 核实）**：cognee-eval 仓库不存在（搜索面讹传）；真实公开面 = cognee 主仓库 `evals/` 目录（LoCoMo ~91% 与 BEAM 0.79 两份自评报告，工件公开）。**终审补核实（同日）**：公网搜索 "Cognee Eval"/"cognee-eval" 亦零索引痕迹——讹传源头为侦察搜索面自身的误生成（非改名/删除残留），**AI 侦察的二手转述必须源头核实后才能进 docs**
- [Supermemory](https://github.com/supermemoryai/supermemory) / [supermemory.ai](https://supermemory.ai)
- Mem0 Lucid Dreams / OpenMemory——[mem0.ai](https://mem0.ai/blog) 搜索面
- 记忆投毒研究面——2025 末 arXiv/综述搜索面（Frost & Sullivan 等）
