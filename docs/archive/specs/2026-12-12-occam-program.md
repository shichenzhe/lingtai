# 奥卡姆退役程序总账（2026-12-12）

**性质**：用户令「从第一性原理 + 奥卡姆剃刀看灵台哪些功能对当前 AI Agent 多余」，逐项判定后令「每个点，以 SDD 形式开工」。本文件记判据、逐项判定、拆批与顺序、跨批裁定、业界对标闸口的结论和各批状态。每批另有自己的 spec、实施 plan 与 `.superpowers/sdd/` 账本。本文件只回答「为什么这样拆、为什么这样裁」。

## 一、判据

Agent 的记忆问题只有一个：生成那一刻，上下文里有没有对的东西。一个功能要留下，至少改变四样之一：会话启动注入什么、`memory_search` 返回什么、`source_view` 能下钻到什么、`generate` 落盘的文件里有什么。

判定分三类：**真多余**（目的已被别的功能覆盖，或 Agent 不需要）；**未补齐**（目的成立，做了一半或放错了层）；**各半**。

## 二、逐项判定

| # | 项 | 判定 | 归批 |
|---|---|---|---|
| 1 | 记忆边图谱（`link` pass、`memory_edges`、AGE / Neo4j、`/app/graph`） | 真多余 | C |
| 2 | Skill 的三条通道 | 通道多余，目的不多余 | D |
| 3 | `lingtai local` 网关 | 多余，降为可选（已随批 D′ 收口：install 缺省直连、网关转 `--gateway` 可选） | D → D′ |
| 4 | `session_capture` 工具 | 真多余 | B |
| 5 | `decay` pass | 真多余 | A |
| 6 | `quality` pass | 真多余 | A |
| 7 | Agent 侧选 semantic / feedback 类型 | 负担多余，schema 不动 | H |
| 8 | `audit` pass | 未补齐：应改写入时校验一次 | F |
| 9 | `promote` pass | 未补齐：根因是 MCP 面团队权限 | G → H |
| 10 | `entity` pass | 未补齐：半成品，读数弱 | I |
| 11 | 到期提醒 | 未补齐：缺到点触达 Agent | E |
| 12 | `memory_edit` / `memory_deprecate` 审批门 | 未补齐：个人域门开度不对 | E |
| 13 | 交接单 | 未补齐——**已由交接单 Agent 消费面批次补齐并合入 main** | 不开工 |
| 14 | as-of 读取与业务时间 | 未补齐：系统时间读取已做、保留；业务时间（发生时间、有效期）未做 | J |
| 15 | 反馈信号 | 各半：只做了采集，不建议补 | B |
| 16 | `generate`、`pull`、L0 | 各半：个人域多余，团队域未补齐 | H |
| 17 | 平台面（集群、可见性层级、限流） | 判断不了，无负载测量 | 不开工 |

第 14 项原判「各半：系统时间版多余」，批 A spec 审阅时用户改裁为「补业务时间读取而不是删」，as-of 的 `?at=` 随之保留。

## 三、拆批与顺序

| 批 | 内容 | 排序理由 |
|---|---|---|
| A | decay、quality 退役 | 纯删除，不依赖别的批 |
| B | 反馈线退役，`session_capture` 摘除 | 动 MCP 工具名单与 `static/`，线协议变更一次做完 |
| C | 记忆边图谱退役 | 改动面最大，等 A 把退役做法跑顺 |
| D | Skill 通道取一，`lingtai local` 降可选 | 与未合入的 `fix-audit-batch2` 在 `skills_supply` 上重叠，排其后；读码后拆两段：Skill 一段先行，`lingtai local` 一段排在批 G 之后（批 D spec §六裁定 1）——后者已随批 D′ 收口（2026-12-15，install 缺省直连 `/mcp`、stdio 网关转 `--gateway` 可选，spec `2026-12-15-occam-dp-local-optional.md`） |
| E | edit / deprecate 个人域自动审，到期提醒的窗口与送达 | 都要行为门 |
| F | audit 改写入时校验 | 先量 encode 的编造率 |
| G | MCP 面团队权限 | 批 H 的根因，必须先行 |
| H | promote 降可选，generate 收缩，`pull` 与 L0 退役，类型写入意图 | 依赖 G——已收口（2026-12-16，spec `2026-12-15-occam-h-promote-generate-pull-l0.md`，停在合并确认点） |
| I | entity 读数做实 | 是评测不是代码 |
| J | 业务时间读取：一级 = 发生时间列 `occurred_at`（字段名由用户定）与时间过滤换轴；二级 = 有效期与「T 时刻为真」，视一级读数再定 | 新增功能，不属退役；as-of 的 `?at=` 去留并入此批设计 |

批 J 的已知前提（读码与读数）：encode 的输出契约不抽发生时间，memories 表没有业务时间列；`since` / `until` 与查询改写的时间窗都作用在 `created_at`，对回填会话、导入记录和 upgrade 产物会错位；二级受取代检出率约束（StaleBench 同槽位判定召回约 0.33）；系统无用户时区，日期按 UTC 记。

## 四、跨批裁定

1. **退役即删**：不留别名、不加开关，沿用 `watch`、检索图第三路、`session_weight` 的先例。MCP 工具减少属破坏性变更，记进 `docs/frozen-contracts.md` 的例外档案。
2. **stats 的 dream 段六键保留**：退役的键恒为 null，前端隐藏已退役的段。
3. **批 C 连 `/app/graph` 页一起删**，不改成即时近邻；`memory_edges` 表停写不删。
4. **批 E 只改审批门的开度**，不把两个工具并成一个。
5. **到期提醒的送达做成 webhook 配方**（文档加参考脚本），不在记忆库里造调度器，也不默认自动拉起 Agent 会话。
6. **批 H 的 generate 只留 agents-md 与 claude-md**。
7. **不做**：entity 的覆盖面、交接单单人场景折回普通记忆、平台面。as-of 的业务时间读取原列不做，批 A spec 审阅时改裁为立批 J。
8. **批 B / C 之后调度器也不设门**：无 chat 部署的 dream 循环即使退成纯空转，也不改回「无 chat 即不进循环」——循环存活是模型接入热加载的消费者（批 A spec §3.4）。

合并与推送一律等用户发话。

## 五、业界对标闸口

每批设计呈报后，用户以「对比业界成熟同类产品，有没有误删」复核一次。做法：成熟产品的做法 → 本仓现状 → 差距 → 修正；读不到原文的产品事实标注来源档次（已核实 / 检索摘要 / 知识面），动手前重核。

批 A 的结论：decay、quality 不是误删。两处修正（decay 硬档会把长期未用的记忆置为 conflict；quality 的业界对应物是按需体检而非 eval）与新发现的差距（TTL 自动推断）记在批 A spec §一、§七。as-of 在 spec 审阅时改裁保留。

批 B 的结论：反馈线与 `session_capture` 不是误删。三处修正记在批 B spec §一：总账原判「只做了采集」不准，读码后是采集 + 曝光日志 + 缺省关闭的隔离级 + 统计回流，整条线一起退；README 的「反馈信号回流排序」与代码不符，随批删除；`[governance] auto_invalidate` 的唯一消费者是反馈级，随之删除。用户 2026-12-13 令「本任务做完后，持续把所有待办做完。如有疑问，参照业界主流产品方案进行」——此后各批的对标复核由执行方按本节做法完成并记档，不再逐批呈报。

批 D 的结论（读码与对标的全文在批 D spec §一之二、§六，产品事实均于 2026-12-14 读到官方原文）：通道 1（`generate skill-md` 落盘）不是误删——它与规则文件（`agents-md` / `claude-md` 的流程节，每条带全文）内容完全重合，且缺省只落 Claude Code 读的 `.claude/skills`；不补另外四家共同读取的 `.agents/skills` 落点，那等于把「第二份事实源」扩到四家，代价是流程多时规则文件比技能目录占上下文，记欠账候选。通道 2（`skill_list` / `skill_read`）不是误删——读全文与列目录两个作用已被 `memory_get` 与 hook 的 Skill 目录覆盖。通道 3（MCP Skills 扩展）缺省关——官方清单与客户端矩阵里只有 Claude Code（公测）与 OpenCode（实验开关）支持，Codex 标 planned、Cursor 与 Gemini CLI 未标支持，矩阵页原话「Extensions are always opt-in」，GitHub 官方服务器也自 v2.2.0 起 opt-in；与 hook 目录同时开还会让同一批技能在一次会话里列两遍，而每服务器 100 个的上限与加载分类器都不受本仓控制。Claude Code 之外四家失去「按需读全文」的原生技能形态，记为已知代价。`lingtai local` 降可选挪到批 G 之后另立一批：五个安装目标都原生支持远程 streamable HTTP MCP、凭证放置有公约，降可选成立，但多用户部署下普通用户经 MCP 触达 team / project 库今天只有网关这一条路，等批 G 补上团队权限后一次做完。

## 六、各批状态

| 批 | spec | plan | 状态 |
|---|---|---|---|
| A | `2026-12-12-occam-a-retire-inert.md` | `docs/superpowers/plans/2026-12-12-occam-a-retire-inert.md` | 已合入本地 main（55e99968，未推送）；收口记档见批 A spec §八 |
| J | `2026-12-13-occam-j-occurred-at.md` | `docs/superpowers/plans/2026-12-13-occam-j-occurred-at.md` | 一级已合入本地 main（68146600，未推送）；读数见 docs/testing.md §2.6，收口记档见批 J spec §八。二级（有效期与失效边）未开工，触发条件见批 J spec §七 |
| B | `2026-12-13-occam-b-feedback-retire.md` | `docs/superpowers/plans/2026-12-13-occam-b-feedback-retire.md` | 已收口，停在合并确认点（分支 `occam-b-feedback-retire`，未合入 main；全量门 2337 / 100，行为门 G1 17 / 17、G3 5 / 5；收口记档见批 B spec §八） |
| C | `2026-12-14-occam-c-memory-graph-retire.md` | `docs/superpowers/plans/2026-12-14-occam-c-memory-graph-retire.md` | 已收口，停在合并确认点（分支 `occam-c-memory-graph-retire` 自批 B 尖端 `2f093343` 线性叠放，未合入 main；全量门 2275 / 98，行为门 C1 24 / 24、C2 通过；收口记档见批 C spec §八） |
| D | `2026-12-14-occam-d-skill-channels.md` | `docs/superpowers/plans/2026-12-14-occam-d-skill-channels.md` | 已收口，停在合并确认点（分支 `occam-d-skill-local` 自批 C 尖端 `2947fb14` 线性叠放、开工前并入 main `c95e3d94`，未合入 main；全量门 2305 / 99，行为门 D1 28 / 28、D2 6 / 6；收口记档见批 D spec §八） |
| E | `2026-12-14-occam-e-proposal-auto-and-due-delivery.md` | `docs/superpowers/plans/2026-12-14-occam-e-proposal-auto-and-due-delivery.md` | 已收口，停在合并确认点（分支 `occam-e-proposal-auto-and-due-delivery` 自批 D 尖端叠放、开工前并入 main `6aef3cf2`，未合入 main；全量门 2342 / 100，验收 ALL PASS，行为门 E1 四项全过、E2-A 通过、E2-B 协议面全过（「可办」场景的写库子线四次里一次未过，记观察）；收口记档见 spec §八） |
| F | `2026-12-15-occam-f-write-time-check.md` | `docs/superpowers/plans/2026-12-15-occam-f-write-time-check.md` | 已收口，停在合并确认点（分支 `occam-f-audit-write-time` 自批 E 尖端 `244ed87c` 线性叠放，未合入 main；全量门 2337 / 100，验收 ALL PASS，浏览器级 599 / 599，行为门 F-B-1 两遍都通过（复判 276 条拦 3、257 条拦 1）；F-B-2 两遍都按字面不过线——第一遍的判分回空正文是仪器缺陷，第二遍仪器干净、precision 开 − 关 −4.91 个百分点（线 2），差来自一次运行的产出条数，待用户裁定；F-B-3 只记读数；收口记档见批 F spec §八） |
| G | `2026-12-15-occam-g-mcp-team-access.md` | `docs/superpowers/plans/2026-12-15-occam-g-mcp-team-access.md` | 已收口，停在合并确认点（分支尖端 `dff5b365` + 收口记档一笔，未合入 main；全量门 2349 / 101 / 0、验收 ALL PASS、G1 / G2 / G3 全过、整分支终审「可以合并」；细节见 spec §八） |
| H | `2026-12-15-occam-h-promote-generate-pull-l0.md` | `docs/superpowers/plans/2026-12-15-occam-h-promote-generate-pull-l0.md` | 进行中（分支 `occam-h-promote-generate-pull-l0` 自批 D′ 尖端 `4d805d3c` 线性叠放；代码四任务已提交至 `202bbd1a`，文档随动已落，验证门未跑；执行记档见 spec §八） |
| I | 待写 | 待写 | 未开工 |
