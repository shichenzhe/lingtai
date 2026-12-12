# M91：transcripts 一等检索面（hybrid 索引 + 四机制 + 三臂消融）

> 2026-11-29。来源：AML Cycle 2 开源前三（Resurface 61.22 / mnemotree 60.81 / starwingMem 60.56）调研 + Zep/Graphiti、Letta 一手文档对照（依据全文见项目记忆 `lingtai-aml-cycle2-competitor-reading` 与本次会话记录）。开工走 SDD；领取后回标竞品调研底账。

## 0. 背景与定位

**业界共识（三路证据）**：原始层（episode / conversation / 原始轮）是一等可检索公民——Zep：episode = "the ground truth stream"，semantic + keyword + graph 三路混合可检索，全部提炼物 provenance 回溯 episode；Letta：conversation 原文检索 "Automatic — no agent curation needed"，官方明示 "Use archival for structured knowledge, conversation search for historical context"；AML 前三：原始轮/消息直进索引（starwingMem 全链零 LLM 拿 60.56）。

**灵台现状缺口**：transcripts 底账仅有 `lt:t:` 指针下钻（M53 LIKE 面是子串读面）——**检索面 100% 押注 dream 蒸馏产物**；且生产（蒸馏形态）与评测（原始轮直灌，`eval_datasets.rs` 外部装载 type 硬编码 episodic、title 恒 None）**形态分叉**，dream 提炼层的检索代价/增益零实证。

**本里程碑三合一**：① 架构对齐（transcripts 层升级为 hybrid 检索通道，Zep/Letta 双轨形态）；② 四项战术机制落地（AML 消融背书：日期标注 +2.4、框架标签 +3.8、邻居候选 +3.98、会话级两级排序）；③ 蒸馏水位对照（T/D/H 三臂——原「D 臂（dream 蒸馏臂）」实验与本线合流）。

## 1. 架构设计

### 1.1 transcripts 索引面（第三检索通道）

- **检索单位 = ingest 段**（`segment_session` 公共层产出：`-wNNN` 段 id、`at = win[0].ts_raw` 事件时间、`[U]/[A]` 拼接正文、24k chars 截断）。
- **索引**：段 content 进 tantivy（jieba，与 memory 面同栈）+ 向量（bge-m3 embed 段文本）。双后端等价：sqlite（tantivy + sqlite-vec）/ PG（pg_search + pgvector）。
- **写入联动**：transcripts upsert 后段同步进索引（增量）；`purged_at` 置位（M83）→ 段出索引（读面「已过期」语义不变）；`untrusted`（M86 A6）裁定见 R-M91-3；docs 键域（`-pNNN`，M74/M87）默认排除见 R-M91-7。
- **通道内独立融合**：transcript 通道自身 BM25 + 向量两路 RRF（k=60 同缺省）——**不与 memory 通道做跨层 RRF 融合**（跨层统一检索为 Zep 形态的深水区，递延，见 §6）。
- **事件时间通路**：`TranscriptRecord.at` 已支持显式事件时间（`upsert_transcript_tristate` M35 三态），ingest 通路核实透传（T1 任务项）——`event_date` 取 `at`，不另加列（R-M91-6）。

### 1.2 返回面包络（additive）

- REST `GET /api/search` additive 键 `transcript_hits?`；MCP `mem_search` 包络 `{hits, graph_hits?, transcript_hits?}`——R-M47-6 先例的直接延续，wire 冻结契约内。
- **分层排序**：`hits`（提炼层）在前，`transcript_hits`（原文证据层）在后；`transcript_hits` 独立 `top_k`（缺省 20）与 token 预算（缺省 16k，超预算从尾部裁——对齐 AML textual-v1 契约的裁剪语义）。上下文截断时先丢原文块。
- `TranscriptHitDto`：`id / session_id / at（事件时间）/ score / snippet / agent / project` + additive `adjacent?`（邻段，见 §1.3-3）。

### 1.3 四机制（additive 开关，缺省全关 = 零漂移铁则）

1. **会话级两级重排**（transcript 通道内）：会话得分 = 会话内融合分最高的 `min(5, 段数)` 段之和；每段再加 `session_weight / (60 + 会话排名)`。参数抄 starwingMem 部署值起步（`session_weight = 0.5`、k=60），消融定去留。session 归属取 `session_id` 原生字段（去 `-wNNN` 后缀的会话键）——**非指针回溯**。
2. **日期标注**：`TranscriptHitDto.at` 透出；渲染面（MCP snippet 与 eval QA 上下文构造）自然日期前缀 `[16 June 2023 (Friday)]` + 正文相对表达规则式标注 `yesterday [i.e. 21 February 2023]`——确定性规则，未知表达保持原文（M60 fail-open 精神）。
3. **邻段扩展**：additive 参数 `adjacent_w`（缺省 0 = 关）：命中段随附 ±w 相邻 `-wNNN` 段。**形态差注记**：灵台段粒度（30min/20msg 拼接）粗于 starwingMem 轮粒度，LoCoMo 单会话常单段——该机制验证力预期弱于业界读数，解释时带形态差说明。
4. **框架标签**：`transcript_hits` 渲染包裹 `<past_conversation index="k">…</past_conversation>`（防消费模型把历史证据当进行中对话——对 Claude Code 消费场景兼有注入防护红利）。

### 1.4 配置面

`[search]` 新键：`transcript_enabled`（缺省 **false**）、`session_weight`、`adjacent_w`、`transcript_top_k`、`transcript_budget_tokens`。`config.example.toml` 零生效键铁则（注释形态）。

## 2. eval 管线化播种与三臂消融

### 2.1 管线化播种（替代现行 MemSeed 直灌——此语料族专用，不硬造第 14 家 adapter）

LoCoMo/LongMemEval 原始对话 → eval 侧直调 `segment_session` 公共层切段（**切段时记录段内轮集合**，gold 判定用）→ 经 additive REST 写端点（R-M91-4）upsert transcripts（显式 `at = ts_raw`）→ 三臂各自配置检索通道与 encode。

| 臂 | transcripts 通道 | encode 蒸馏 | 业界对应 | 主问题 |
|---|---|---|---|---|
| **T** | 开 | **不触发**（省 LLM） | AML 三家（原始直检索） | 四机制消融的载体 |
| **D** | 关 | 跑（现行生产行为） | Mem0 路线 | 蒸馏水位（vs T 臂直接对照） |
| **H** | 开 | 跑 | Zep/Letta 双轨 | 双轨形态下机制交互 |

encode 触发（D/H 臂）：`[llm.chat]` 本地 Qwen，serve dream 调度或 eval 显式触发；**小样本（1 会话）时长预估先行**（R-M91-5），全量开跑前出成本读数。

### 2.2 gold 判定（新评分模式）

段↔轮覆盖：段命中 ⟺ gold 轮 ∈ 该段记录的轮集合（确定性，**不经 `lt:t:` 指针**）。指标：R@5/R@20/MRR + QA（strict 0/1 同 judge）+ 对症分层（cat2-时序 / 多跳 / multi-session——四机制各自的靶子）。

### 2.3 消融矩阵

- **LoCoMo**：T 臂 6 跑（基线 / 四机制各一 / 全开）+ H 臂 2 跑（基线 / 全开）+ D 臂 1 跑（基线，即现行行为同 run 校准）= 9 跑。
- **LongMemEval**：4 跑（T 基线 / T 全开 / H 基线 / D 基线）。
- 每臂独立 `cp -r` 库副本（铁律）；全部读数入档 `docs/testing.md`（M84 模式）。
- **成功标准**：任一机制 QA +2pp 或对症分层 +5pp → 转缺省评估；T vs D 读数差 = 蒸馏水位裁定（回答「dream 提炼层值多少检索分」，入档并在 architecture 文档回填结论）。

## 3. 裁决链

- **R-M91-1**：transcripts 直建索引通道（Zep episode / Letta conversation 同构）。encode verbatim 模式否决——业界无此形态，且治理拧巴（verbatim 段过不过 audit/merge/decay、M30「dream 自动批准 vs REST 待审」分界被模糊）。
- **R-M91-2**：服务端瀑布（提炼层命中不足再查原文层）否决——「信息够不够」判定准则不可靠（starwingMem 同场景 LLM 充分性判定假阴性 72%/64% 判负的一手证据）；且高置信不完整的 silent miss 恰不触发降级，漏的正是目标场景。采纳**并列 + 分层排序 + 独立预算**；agent 侧按需下钻走既有指针族（`mem_search` → `mem_source`，MemGPT/ReFind 脉络）——服务端分层返回与 agent 侧下钻记为互补双层按需机制。
- **R-M91-3**：`untrusted` 段默认**不进** transcript 索引（M86 语义「隔离提炼不隔离读取」针对 M53 LIKE 读面；transcript_hits 直接进 agent 上下文消费，严于读面），配置可开。
- **R-M91-4**：transcripts 写端点 additive（`POST /api/transcripts`）——eval 全生产路径原则；顺带补齐 transcripts REST 写面（现状写入口仅 ingest 通路）。
- **R-M91-5**：D/H 臂 encode 蒸馏成本小样本预估先行，读数落 spec 账本后再全量。
- **R-M91-6**：`event_date` 取 `TranscriptRecord.at`（M35 显式事件时间通路），不另加列。
- **R-M91-7**：docs 摄取键域（`-pNNN`）默认排除出 transcript 索引——守住「记忆底账 ≠ RAG 知识库」定位边界（gap backlog GAP-6 张力面的延续裁定），配置可开。

## 4. 边界与零漂移

- `transcript_enabled` 缺省 false：既有全部行为零漂移（MCP wire 与 REST 返回均为 additive 面）；全部既有测试 + `accept-m3` 照绿是门槛。
- 双后端逐测试等价（sqlite / PG）。
- 与 M83 联动：purged 段出索引；与 M86 联动：untrusted 见 R-M91-3；与 M53 关系：LIKE 读面保留（治理/巡检用途），hybrid 索引面为新增消费面。
- 生产索引规模注记：会话段量级可控；docs 键域默认排除后不引入文档索引成本（R-M91-7）。

## 5. 验收

- 单测：段索引写入/出索引联动、通道内 RRF、会话项、日期渲染与相对时间标注、邻段扩展、包络序列化（双后端等价）。
- e2e：`accept-m3` 扩展或新验收脚本——管线化播种三臂冒烟（T 通道可检索 / D 现行不变 / H 双轨并列）。
- 消融读数表入档 `docs/testing.md`；architecture / api / configuration / testing 四板块滚动更新。

## 6. 递延池

- 跨层统一融合检索（Zep 式单 API 混合 episode/entity——灵台对应 hits/transcript_hits/graph_hits 三包络合一）；transcript_hits 的 MCP 消费规范文档（integrations 滚动）；H-cascade 瀑布对照臂（R-M91-2 否决项的读数复核，仅在读数强烈暗示时重开）；会话重排参数调参（本线只验 starwingMem 部署值）。
