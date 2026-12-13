# 奥卡姆退役批 A：decay / quality 退役（2026-12-12）

**性质**：奥卡姆退役程序的第一批（总账：[`2026-12-12-occam-program.md`](2026-12-12-occam-program.md)），纯删除：退役两个对当前 Agent 不产出的面，不动检索路径、不动任何 prompt。**实施计划**：`docs/superpowers/plans/2026-12-12-occam-a-retire-inert.md`。本文件是记档位（范围、设计、涟漪清单、裁定；收口时把 SDD 账本的终态裁决段滚进 §八）。

> **范围变更（spec 审阅时）**：as-of 读取（`GET /api/memories/{id}?at=`）原在本批删除范围。用户审阅时改裁：不删，业务时间读取另立批 J（总账第 14 项由「各半」改判「未补齐」）。本批只剩 decay 与 quality。

> **规划时补记（2026-12-13，逐符号读码核实）**：涟漪清单补了六处初稿遗漏——`random_active_by_type`（只有 quality pass 调用的存储契约方法，随之一并退役）；`README.md` / `README.zh-CN.md` 的 pass 数措辞；`docs/testing.md` 的 dream 专测文件数；`redact.rs`、`cross_check.rs` 两处注释；`serve.rs` 统计回放用例的断言方向；配置测试里 `[dream.decay_type_days.episodic]` 的段清单项。

> **执行时补记（2026-12-13，SDD 执行中读码所得）**：涟漪清单之外又落地了这些——`crates/lingtai-server/src/run.rs` 的启动告警文案（原写「衰减级无 LLM 依赖，照常运行」）与 `tests/serve.rs` 的对应断言；`tests/serve.rs` 为 `dream.quality` 补一条存量事件造数（否则「恒 null」断言平凡为真）；`api/audit.rs`、`pg/triggers.rs`、`lingtai-dream/tests/{audit_pass,encode}.rs`、`lingtai-dream/Cargo.toml` 的注释口径；两个示例配置的实键随删除任务先行删掉；`docs/images/dream-passes*.svg` 两张流程图去掉 decay 节点、`docs/images/architecture-layers*.svg` 两张的 L2 标签改九 pass；`docs/configuration*.md` 的两处（反馈级条目的序数、未知键段里举例的子表）。调度器无 chat 时不设门（§3.4 的改判说明），`tests/dream_sched.rs` 的两个判据用例随之删除、`tests/hot_reload.rs` 新增一例走设置页保存路径的用例，dream 槽的类型、构造函数与 `spawn_dream_scheduler_with_chat_slot` 改为 pub、`llm_settings::attach_hot_for_test_with_dream` 新增；§3.4 的一处边界补记在 §七。

## 一、判定依据

| 项 | 判定 | 读码与读数依据 | 业界对标 |
|---|---|---|---|
| `decay` pass | 真多余 | 软档只写 `confidence`，而 `[search] confidence_weight` 缺省 0，检索排序不变；检索期时间加权（`recency_weight` 缺省 0.1，读 `last_accessed_at`）已承担「常用的靠前」。硬档把记忆置为 conflict（检索不可见、等人审），触发条件是 180 天未被读或命中且 `confidence` 被软档压到 0.2 以下——年度才用的知识会中。会话启动的索引注入按 `modified_at` 降序截断，不需要它回收 | 成熟产品的过期是 TTL（由写入方设，或平台给缺省值），没有按「多久没被访问」离线衰减的形态。Claude Code 的记忆文件明确排除在会话记录的保留期清理之外。本仓的 `expires_at` 是同一个位置，不在删除范围 |
| `quality` pass | 真多余 | 缺省关（`quality_sample = 0`）；纯读数零动作，产出只进 stats 的第六键；行为门里 stale 检出 0/2，判据本身不成立 | 没有产品做常驻抽样质检。对应物是按需体检：Claude Code 的 `/doctor prompt-audit` 只出报告，经用户同意才改。该能力若日后要做，归宿是 `lingtai doctor` 的按需子命令 |

对标来源档次：Claude Code 记忆文档、Graphiti README 为已核实原文；其余为检索摘要或知识面，见总账 §五。

## 二、目标与非目标

**目标**

1. 删 `decay` pass 及其全部生产面。
2. 删 `quality` pass 及其全部生产面。
3. dream 由十一 pass 收到九个；`/api/stats` 的 dream 段六键保留、退役两键恒为 null；文档口径滚动。

**非目标**

- 不做数据迁移：已降过 `confidence` 的记忆、`decay_cursor`、旧的冲突行与事件原样留着。
- 不动 `last_accessed_at`、`touch_accessed`、检索期 recency 加权、`expires_at`。
- 不动 as-of 读取：`GET /api/memories/{id}?at=` 与 store 的 `get_memory_as_of` 保留现状，去留与业务时间读取一并设计（批 J）。
- 不动 `invalidation` 统计段及其界面——它是对事件的回溯扫描，历史数字仍然为真；批 B 退掉反馈线后整段只剩历史意义，届时一并处置。
- 不动 `[governance] auto_invalidate`——批 A 之后只剩 feedback 一个消费者，批 B 随反馈线退役。
- 不把 quality 移植到 `lingtai eval` 或 `lingtai doctor`。
- 不碰检索路径与任何 prompt。

## 三、设计

### 3.1 decay

**删除**：

- `crates/lingtai-dream/src/decay.rs` 整文件，含 `decay_pass` / `decay_pass_typed` / `DecayReport` / `DecayThresholds` / `TypeDecayDays` / `DECAY_CURSOR_KEY` 与判重辅助 `already_proposed`（仅 decay 调用）。
- `crates/lingtai-dream/src/lib.rs`：`mod decay`、`pub use decay::{…}`、`PASS_ORDER` 的 `"decay"`、模块头表格一行。`EVENT_DREAM_DECAY` 常量保留（§3.5）。
- 存储契约两个方法随唯一调用方一并删除：`StoreBackend::stale_memories` 与 `StoreBackend::adjust_confidence`，连同 sqlite / pg 两实现、两 `backend_bridge` 转发、`views.rs` 两个视图方法。
- 配置：`[dream] decay_soft_days` / `decay_hard_days` / `decay_type_days` 三键，`validate_decay_type_days`（`config.rs` 定义，`run.rs` 调用）。
- 调度：`dream_sched.rs` 的 decay 分派臂与两个天数参数。

**保留**：`touch_accessed` 与 `last_accessed_at`（检索命中回写；store 的非 quiet `get_memory` 刷新，`skill_read` 的 direct 形态走的也是它）；`invalidation` 统计段的 `by_decay` 回溯扫描与界面键 `stat.inval.by_decay`。

### 3.2 quality

**删除**：`crates/lingtai-dream/src/quality.rs` 整文件（`quality_pass`、`QUALITY_STRATA`、`QUALITY_SYSTEM_PROMPT` 等）；`lib.rs` 的 `mod quality`、`pub use quality::{…}`、`PASS_ORDER` 的 `"quality"`、表格一行；`[dream] quality_sample` 键；`dream_sched.rs` 的 quality 分派臂。`EVENT_DREAM_QUALITY` 保留（§3.5）。

**随唯一调用方退役的存储方法**：`StoreBackend::random_active_by_type`（按类型随机抽 active 记忆，仓内只有 quality pass 调用），连同 sqlite / pg 两实现、两 `backend_bridge` 转发、`views.rs` 视图方法、三处测试替身。`random_active_episodic` 另有 upgrade 调用，保留。

### 3.3 `/api/stats` 的 dream 段

六键与固定顺序不变：encode / audit / upgrade / merge / decay / quality。`DREAM_EVENT_KINDS`（六项回放白名单）拆成两组：四项仍从 events 回放取最新一条；`decay` 与 `quality` 不再回放，恒输出 null。不这样做的话，存量部署会把退役前最后一条历史报告永远显示在统计页上。

### 3.4 dream 调度器在无 `[llm.chat]` 时的行为

现状：tick 内 `chat_present` 为假时，看 decay 两个天数键——都为 0 不进循环，否则继续（decay 照跑）。两个键删除后**不设任何门**：循环照常启动，各级各走各的降级——

- LLM 五级（encode / audit / upgrade / merge / profile）因 chat 缺席静默跳过（启动单次 warn）。
- 反馈级是纯规则，照常运行。
- 链接级有嵌入器则降级产出规则边；没有则整级跳过（pass 内单次 warn）。
- 实体级与晋升级自 skip。

不设门的理由：模型接入设置的热加载以循环为消费者——设置页保存后槽位原地重建，下一轮即生效；不进循环会让零配置启动的部署在配好模型之后仍然不跑 dream。批 A 之前的缺省配置（decay 两个天数非 0）下，无 chat 部署的循环本就在跑。

> 规划时这一节写的是「无 chat 且无嵌入器则跳过本轮、不进循环」。执行复核发现两点不成立（反馈级并非无事可做；不进循环会让热加载失效），改判如上，由一例走设置页保存路径的测试锁定（`crates/lingtai-server/tests/hot_reload.rs`）。

给后续批次的约束：批 B 退役反馈线、批 C 退役链接级之后，无 chat 部署的 dream 循环会成为纯空转——届时也不得把调度器改回「无 chat 即不进循环」。循环存活是模型接入热加载的消费者；要省掉这个空转 tick，只能改成「首个 chat 配置到位后再起循环」并保住热加载路径。

### 3.5 事件种类目录与审计白名单：保留两项作历史只读

`EVENT_DREAM_DECAY` 与 `EVENT_DREAM_QUALITY` 常量、`kind_catalog.rs` 的两条目录项、`audit.rs` 的 `AUDIT_KINDS` 两项全部保留，只删生产者。理由：统计页的运行明细与审计页靠种类目录取标题，`kindTitle` 对目录外种类回退成原始键名；删掉目录项，存量部署的旧 dream 运行记录会显示成 `dream.decay`。审计白名单同理，删掉则旧事件失去按种类筛选的能力。

### 3.6 前端

- `static/js/stats.js`：`PASS_NAME` 去 `decay`；dream 卡的 `n / 5` 改 `n / 4`；摘要键表的 `decay` 行；`payloadErrCount` 里扫 `p.strata` 的分支（只服务 quality 的分层载荷）。
- `static/js/i18n.js`：`stat.pass.decay` 的 zh、en 两键。
- `stat.inval.by_decay` 两键不动（§二）。

### 3.7 配置键

三个实键加一个子表删除后，沿用已移除键的既有口径（`search.mmr_lambda`、`client.watch_scope` 同款）：配置文件里的残留行令 TOML 解析失败并报出键名，不设兼容期、不加开关。带这些键的存量配置升级时须手删。

## 四、涟漪清单

**生产代码**

| 文件 | 动作 |
|---|---|
| `crates/lingtai-dream/src/decay.rs`、`quality.rs` | 删 |
| `crates/lingtai-dream/src/lib.rs` | 模块声明、再导出、`PASS_ORDER`、头注释；两常量留 |
| `crates/lingtai-dream/src/feedback.rs`、`audit_pass.rs`、`link.rs`、`entity.rs`、`redact.rs`、`cross_check.rs` | 注释里「decay 同款」措辞 |
| `crates/lingtai-store/src/backend/trait_def.rs` | 删 `stale_memories`、`adjust_confidence`、`random_active_by_type`；注释两处 |
| `crates/lingtai-store/src/views.rs` | 删三个视图方法 |
| `crates/lingtai-store/src/sqlite/{memories.rs,backend_bridge.rs,compliance.rs}`、`pg/` 同名三件 | 删三个方法的实现与转发；`compliance.rs` 的 `decay_cursor` 注释 |
| `crates/lingtai-server/src/dream_sched.rs` | 两个分派臂、参数、无 chat 判据（§3.4）、注释 |
| `crates/lingtai-server/src/config.rs`、`run.rs` | 四个配置键、`validate_decay_type_days` |
| `crates/lingtai-server/src/governance.rs` | `auto_invalidate` 注释改为只剩 feedback |
| `crates/lingtai-server/src/api/mod.rs` | `DREAM_EVENT_KINDS` 拆分（§3.3） |
| `crates/lingtai-server/src/api/kind_catalog.rs`、`audit.rs` | 不改代码，注释标注两项已退役留作历史只读 |
| `crates/lingtai-server/static/js/stats.js`、`i18n.js` | §3.6 |

**测试**

| 文件 | 动作 |
|---|---|
| `crates/lingtai-dream/tests/decay.rs`、`quality.rs` | 删 |
| `crates/lingtai-store/src/sqlite/tests/queries.rs`、`src/dual_tests/memories.rs` | 删 `stale_memories_filters_types_statuses_age_and_orders`、`adjust_confidence_direct_writes_without_snapshot` 两例的两后端各一份；`src/dual_tests/memories.rs` 另删 `random_active_by_type_filters_type_status_and_limit` |
| `crates/lingtai-server/tests/dream_sched.rs` | 删 decay 例（含 `dream_scheduler_runs_decay_without_chat`），新增一例走设置页保存路径的热加载用例（§3.4；规划时的两个判据例已随调度器门删除）；quality 引用随动 |
| `crates/lingtai-server/src/config/tests.rs` | 键守卫段清单与缺省值断言；删 `decay_type_days_whitelist`；`unknown_keys_are_rejected_in_every_section` 的段清单去掉 `[dream.decay_type_days.episodic]`，改为断言四个退役键报 `unknown field` |
| `crates/lingtai-server/tests/dream_runs.rs`、`prospective.rs`、`serve.rs`、`crates/lingtai-cli/tests/bin_e2e.rs` | 引用随动；`serve.rs` 的 `stats_endpoint_counts_dream_replay_and_tail` 保留造数里的 `dream.decay` 事件，断言改成「退役键不回放、恒 null」 |
| `crates/lingtai-store/src/sqlite/tests/export_purge.rs`、`src/dual_tests/compliance.rs`、`src/dual_tests/events.rs` | 引用随动；前两处夹具里的全局游标键名由 `decay_cursor` 改 `feedback_cursor`（`events.rs` 用事件种类字符串作通用夹具，不动） |
| `crates/lingtai-memory/tests/hybrid.rs`、`crates/lingtai-mcp/tests/direct.rs`、`crates/lingtai-graph/tests/graph_hits.rs` | 三处 mock 桥删三个方法的转发 |
| `crates/lingtai-server/src/api/mod.rs`、`crates/lingtai-dream/src/lib.rs` | stats 六键守卫改「六键恒在、两键恒 null」；`PASS_ORDER` 两把锁改九项 |

**配置与文档**

| 文件 | 动作 |
|---|---|
| `config.example.toml`、`config.server.example.toml` | 三个实键、`decay_type_days` 注释示例、`auto_invalidate` 注释 |
| `CLAUDE.md` | 「十一 pass」两处改九个 |
| `docs/architecture.md` ×2、`docs/api.md` ×2、`docs/configuration.md` ×2 | §7.4 pass 表与调度、stats 六键说明、键表、§16 降级表两行与已移除键清单、as-of 边界里 decay 直写一条 |
| `docs/frozen-contracts.md` ×2 | 六键契约条目加注：两键自本批起恒 null、不再回放 |
| `docs/testing.md` ×2 | quality 行为门读数保留为历史，标注 pass 已退役；dream 专测文件数 12 → 10、pass 数 |
| `docs/milestones.md` ×2 | 历史条目不改写；本批条目在合并后的收口记档里加（那时才有落点提交号） |
| `README.md`、`README.zh-CN.md` | 特性速览与文档地图里的 pass 数（eleven / 十一 → nine / 九） |
| `docs/recipes/llm-tiered-config.md` | pass 数 |
| `docs/specs/README.md` | 登记总账与本 spec |

**不在清单内**：`integrations/`、`scripts/`（含 `scripts/ui-verify/`，已核无对统计页衰减标签与 `n / 5` 计数的断言）、as-of 的存储方法与测试族、`docs/specs/2026-12-12-code-audit-fixes.md`（历史记档）、`crates/lingtai-server/src/api/dream.rs` 的 `invalidation` 段、`crates/lingtai-cli` 下的 `encode_quality` 评测模块（名字相近，与本批无关）。

## 五、验证

- 全量门 `scripts/test-all.sh`（串行；跑前确认容器活着）。
- 改了 `static/`：另跑 `scripts/ui-verify.sh --build`，人工看统计页 dream 卡与运行明细。
- 行为门不适用：本批不改任何 prompt、不改检索可见性；唯一的接线变更是 §3.4 的调度判据，由一例走设置页保存路径的热加载用例锁定。
- 终扫 grep 面（生产代码与现行文档应为零命中，历史记档与事件常量除外）：`decay|Decay|衰减`、`quality_sample|quality_pass|QUALITY_`、`random_active_by_type`、`stale_memories|adjust_confidence`、`十一 pass|十一级|eleven pass|eleven-pass|11 pass`（含 `docs/images/`）。

## 六、裁定

| 编号 | 裁定 |
|---|---|
| R-A-1 | 退役即删，不留开关（总账裁定 1） |
| R-A-2 | stats dream 段六键保留、退役两键恒 null；退役后不再从 events 回放这两类 |
| R-A-3 | `dream.decay`、`dream.quality` 的常量、目录项、审计白名单保留作历史只读 |
| R-A-4 | quality 不移植到 eval 或 doctor；`lingtai doctor` 按需体检列为欠账候选 |
| R-A-5 | 存量数据不迁移 |
| R-A-6 | 无 chat 时调度器不设门：循环照常启动，各级各走各的降级（§3.4；规划时的「看 has_embedder」已于执行中改判） |
| R-A-7 | as-of 读取保留，移出本批；业务时间读取另立批 J，`?at=` 的去留在批 J 一并设计 |
| R-A-8 | `invalidation` 段与 `auto_invalidate` 留给批 B |
| R-A-9 | 历史读数与历史账本不改写，只加「已退役」标注 |
| R-A-10 | 批 B / C 之后调度器也不设门：循环存活是模型接入热加载的消费者（§3.4 末段、总账裁定 8） |

## 七、已知边界与欠账

**已知边界**

- 带三个已删键（`decay_soft_days`、`decay_hard_days`、`quality_sample`）或 `decay_type_days` 子表的存量配置升级时启动失败，错误报出键名。
- 已被 decay 置为 conflict 的存量行留在审查队列，按现状裁决；已被软档压低 `confidence` 的存量行不回升（缺省权重下不影响排序，按 `confidence` 排序列表时会偏低）。
- 历史 `dream.quality` 事件仍出现在 stats 的 tail 里，但其分层载荷的错误计数不再被前端扫描。
- 无 chat 的部署每 `schedule_secs` 仍有一个空转 tick（LLM 五级静默跳过，反馈级与链接级各走各的降级），开销可忽略；换来的是设置页配好模型后不用重启。
- webhook 订阅的种类选择器仍列着 `dream.decay`、`dream.quality` 两个已退役种类（目录项为旧事件的标题而保留，R-A-3）——订阅它们不会报错，但永不再触发；处理方式是给目录项加 `retired` 标记让选择器置灰（additive，不在本批）。
- `[governance] auto_invalidate = true` 的分支（反馈级 Archived 直通）没有测试覆盖：批 A 删掉了仓内唯一置 true 的用例（测的是 decay），现存唯一消费者是反馈级——留给批 B（随反馈线退役；若批 B 改裁保留，先补这一例）。

**欠账候选（不并入本批，各记触发条件）**

- **TTL 自动推断**：Vertex AI Memory Bank 的记忆缺省 30 天过期（检索摘要）；本仓 `expires_at` 只有显式写入才设，encode 从不推断，dream 产出全是永久的。触发条件：评测或真实使用中出现「时效性事实未被取代而长期留存」的实例。
- **`lingtai doctor` 按需体检**：对标 Claude Code 的 `/doctor prompt-audit`。触发条件：review 队列或评测显示陈旧记忆成为实际问题。

业务时间读取不在欠账里，它是批 J。

## 八、收口记档（2026-12-13）

**执行形态**：SDD（实现者 → 任务级评审 → 整分支终审），分支 `occam-a-retire-inert`。Task 0–5 照计划执行；Task 6（全量门、浏览器级验证、终扫）由控制者执行；**Task 7 为执行中追加**，承载下面第 1 条改判。

**提交序列**（相对 main）：`e432e8f8` 文档落档 → `c4ab5cf8` decay 退役 → `609023a9` + `2b0f99f1` quality 退役 → `cca45970` stats 两键恒 null → `68c47c74` 注释口径 → `5c79dc37` + `2c113ddc` 文档滚动 → `a69e8ebd` 调度器不设门 → `db64e9d7` 批 J spec 补记 → `7ef6344c` 合并 main（六处冲突逐处处置）→ `0297417f` 终审清理。

**执行中的改判**（均已落回上文正文）：

1. **§3.4：无 chat 时调度器不设门**（Task 7，`a69e8ebd`）。规划时写的是「无 chat 且无嵌入器则不进循环」，执行复核发现两点不成立：反馈级是纯规则，并非无事可做；不进循环会让「设置页保存模型接入即生效」失去消费者。改判后无 chat 部署的行为与批 A 之前的缺省配置一致。
2. 两个示例配置里的退役实键随删除任务先行删掉（原排在文档任务）：键被拒之后，样例守卫测试 `repo_config_samples_parse_strictly` 会红。
3. 已退役键的守卫测试把断言收紧到键名：只断言 `unknown field` 的话，报错指错键也能过。
4. 调度器跳过路径的测试补 `task.await`：只判 `is_finished()` 的话，任务 panic 收场也假绿。
5. stats「退役两键恒 null」的断言补一条存量 `dream.quality` 事件造数并做变异核验：没有造数时断言平凡为真。
6. 规划时漏掉的涟漪（文首「执行时补记」）：承重的是 `crates/lingtai-server/src/run.rs` 的启动告警文案（`tests/serve.rs` 有断言）与四张 SVG（两张流程图去掉 decay 节点并重排、两张分层图的 L2 标签改九 pass）。

**评审轨迹**：七个任务的任务级评审全部过审（Task 2、Task 5 各一轮修复）。整分支终审 Critical 0 / Important 0 / Minor 12：8 条在 `0297417f` 收掉并经定向复审确认（零配置启动时四处单次告警与调度器提示矛盾、「无 dream」口径、降级表两行同触发条件、本文件两处口径、给批 B / C 的调度器约束、三个仅供集成测试的 `pub` 符号的标注、§七两条已知边界、过时序数），其余 4 条见下面的挂账。

**读数**（均在合并 main 之后的树 `7ef6344c` 上）：

| 验证 | 结果 |
|---|---|
| 全量门 `scripts/test-all.sh` | ALL PASS，2244 过 / 0 失败 |
| 浏览器级 `scripts/ui-verify.sh --build` | 627 / 627（源码树形态与发布形态替身 × 页面 / OAuth / 管理控制台三套件） |
| 统计页 dream 卡（真实 serve + 无头浏览器；存量 decay / quality 事件比四级报告更新） | 卡片 `4 / 4`，管道表只有四级，退役两键恒 null |

`0297417f` 之后只有字符串字面量、注释与文档的改动（收口记档 `7549f0ab`、批 J 文档 `225fe7a7`）；尖端 `225fe7a7` 上的全量门 ALL PASS，2244 过 / 0 失败。**合入本地 main：`55e99968`**（合并点与分支尖端的树一致；未推送）。

**挂账（不在本批）**：

- 反馈级 `auto_invalidate = true` 分支零测试覆盖、`crates/lingtai-server/tests/prospective.rs` 里带「five keys」的旧函数名——批 B 退役反馈线时一并处置（§七）。
- `crates/lingtai-dream/src/lib.rs` 两条退役常量上同文的行内注释：两常量不相邻，逐处标注说得通，不动。
- webhook 种类选择器里的两个退役种类：目录项加 `retired` 标记让选择器置灰，additive，另行安排（§七）。
- 批 J 的实施计划以本批合入后的 main 为基线，锚点在合入前对齐到本分支尖端。
