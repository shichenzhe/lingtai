# 奥卡姆退役批 B：反馈线退役 + `session_capture` 摘除（2026-12-13）

**性质**：奥卡姆退役程序的第二批代码批（总账：[`2026-12-12-occam-program.md`](2026-12-12-occam-program.md)），纯删除：退役两条对当前 Agent 不产出的面——检索反馈线（采集 + 曝光日志 + 缺省关闭的隔离级 + 统计回流）与 MCP `session_capture` 工具。不动检索排序、不动任何 prompt、不动 REST `POST /api/capture`。**线协议变更一次做完**：MCP 工具 14 → 12、REST 路由条目减 2、`/api/stats` 去两个键、三个配置键删除。**实施计划**：`docs/superpowers/plans/2026-12-13-occam-b-feedback-retire.md`。本文件是记档位（范围、设计、涟漪清单、裁定；收口时把 SDD 账本的终态裁决段滚进 §八）。

> **规划时的事实面（2026-12-13，逐符号读码核实；行号不写，符号名为准）**：总账对第 15 项的原判是「只做了采集、消费没做」，读码后修正为**消费做了一半**——采集之外还有一条缺省关闭的 dream 反馈隔离级（`rejected_floor = 0` 整级关）、`/api/stats` 的 `feedback` 观测段与 `auto_review.feedback_rejected`、以及缺省开启的检索曝光日志（每次用户面检索写一条 `memory.exposed`）。本批的范围按读码结果定：整条线一起退。

## 一、判定依据

| 项 | 判定 | 读码依据 | 业界对标 |
|---|---|---|---|
| 反馈信号采集（MCP `memory_feedback`、REST `POST /api/feedback`、WebUI 检索页 👍/👎） | 真多余 | `adopted` 信号全仓无消费方；`rejected` 的唯一消费方是 dream 反馈隔离级，而该级缺省关，判据是「窗口内同一条记忆的 rejected 信号来自 ≥ `actors_floor` 个不同 actor」（缺省 2）——直连面 actor 恒为操作者或 `"agent"`，单用户部署永远凑不满两个 actor。检索排序不读任何反馈信号（`README` 的「信号回流排序」与代码不符）。`integrations/`、`scripts/` 零处教 Agent 调它 | 三家记忆产品都不设「相关性反馈」工具，纠错直接走改写与删除：Letta 的内置记忆工具集是插入 / 替换 / 补丁 / 重想（`memory_insert`、`memory_replace`、`memory_apply_patch`、`memory_rethink` 等，另加 archival 的 insert / search）；LangMem 是 `create_manage_memory_tool`（动作 create / update / delete）加一个 search 工具；mem0 的 `Memory` 类是 add / get / get_all / search / update / delete / delete_all / history / reset（`run_id` 只是会话归集维度）。本仓的对应物 `memory_edit` / `memory_deprecate` 已在场 |
| 检索曝光日志（`memory.exposed`，缺省开） | 真多余 | 全仓零消费方：没有聚合、没有去偏、没有学习器。唯一处置是 `[events_retention]` 缺省 30 天后清理——写了只为定期删。代价是每次检索多一次事件写 | 曝光日志是推荐系统「印象日志」的形态，只有在配有学习器（排序模型）时才有产出。本仓没有学习器；日后若要做检索相关性，成熟形态是带标注集的离线评测（本仓已有 `lingtai eval`），不是在线反馈采集 |
| dream 反馈隔离级 | 随反馈线退役 | 唯一输入是 `memory.feedback` 的 rejected 信号；信号停产后该级永远静默。缺省关（`rejected_floor = 0`）。批 A 已把 `[governance] auto_invalidate` 移交本批（R-A-8）——该键的唯一消费者是这一级 | 记忆产品对「多条来源互相矛盾」的处理在入库时做（矛盾检测 + 人工复核队列），没有「用户多次点踩后离线隔离」的形态 |
| MCP `session_capture` 工具 | 真多余 | 零接入物；`MemoryBackend` 契约已顶到 20 方法上限，它占两个（`capture`、`capture_with_owner`）。生产采集走 REST `POST /api/capture`（`lingtai session ingest`、ingest 调度、会话结束 hook）。它让模型自述会话——自述不是原文 | 会话原文由 harness 落盘（本仓 `lingtai-ingest` 的 Agent 适配器读的正是这些文件）；记忆产品的工具面是「写记忆」而不是「上传会话」：mem0 的 `add`、Letta 的 `archival_memory_insert`、LangMem 的 create 都由调用方把整理好的内容交给记忆层 |

对标来源档次：Letta（`letta/functions/function_sets/base.py`）、LangMem（`src/langmem/knowledge/tools.py`）、mem0（`mem0/memory/main.py`）三份为 2026-12-13 经 GitHub API 取到的仓库原文，**已核实**；「印象日志配学习器才有价值」「矛盾在入库时处理」是知识面，未逐产品核实。

## 二、目标与非目标

**目标**

1. 删反馈信号采集面：MCP 工具 `memory_feedback`、REST `POST /api/feedback` 与 `GET /api/feedback/summary`、WebUI 检索页的 👍/👎。
2. 删曝光日志：门面 `record_exposure` / `set_exposure_log`、两处采集点、配置键 `[search] exposure_log`。
3. 删 dream 反馈隔离级：`feedback` pass、`[dream.feedback]` 段、`[governance] auto_invalidate`；dream 由九 pass 收到八个。
4. 删 MCP `session_capture` 工具；`MemoryBackend` 契约由 20 方法收到 16。
5. `/api/stats` 去 `feedback` 段与 `auto_review.feedback_rejected`；`invalidation.by_feedback` 保留作历史读数。
6. 存量只读面保留（三个事件常量、种类目录项、审计白名单项）。
7. 文档口径滚动（pass 数、工具数、路由数、特性速览）。

**非目标**

- 不动 REST `POST /api/capture`、`capture_event`、`SessionCaptureEvent`、`lingtai session ingest`、`lingtai-ingest`、`integrations/` 下的 hooks。
- 不动记忆**类型** `feedback`（episodic|semantic|procedural|feedback|user）与提案行（落库 `type=feedback`）——类型选择是批 H。
- 不动 `memory_edit` / `memory_deprecate`——它们是纠错通道，门开度是批 E。
- 不做数据迁移：存量 `memory.feedback` / `memory.exposed` / `dream.feedback` 事件、`feedback_cursor`、已被隔离的 conflict 行原样留着；这些 conflict 行仍可在审查页按现行流程裁决。
- 不动 `[events_retention]` 机制本身，不动 `invalidation` 段的其余键（`by_decay`、`by_audit`、`vetoed`）。
- 不碰检索排序与任何 prompt。
- 不给种类目录加 `retired` 标记（批 A 的欠账，仍不在本批）。

## 三、设计

### 3.1 反馈信号线

- **门面与服务**：删 `MemoryService::feedback` 与 `Lingtai::feedback`。
- **MCP**：删工具 `memory_feedback` 与参数结构 `MemoryFeedbackParams`；`MemoryBackend` 删 `feedback` / `feedback_as`（直连与 REST 两形态的实现随删，REST 形态即 `POST /api/feedback` 的转发）；`MemServer` 的 instructions 去掉「report feedback on memory hits (adopted/rejected)」；模块头注释的工具清单改十二件。
- **REST**：删 `crates/lingtai-server/src/feedback.rs` 整个模块与它在 `api/mod.rs` 里的 `routes()` 合并。`guard_of` / `actor_of` 保留（另有二十余处调用方），只改 rustdoc 里「feedback.rs 同消费」的措辞。
- **stats**：删 `feedback_segment`、常量 `FEEDBACK_SCAN` 与 `auto_review.feedback_rejected`。

### 3.2 曝光日志

- 删 `MemoryService::record_exposure`、`Lingtai::record_exposure`、`Lingtai::set_exposure_log` 与字段 `exposure_log`；采集点两处（REST `/api/search`、MCP `memory_search` 直连面）随删；`run.rs` 里读 `[search] exposure_log` 的那一行随删。
- 检索结果与排序不变：曝光是检索完成之后的事件写（失败只 warn），不参与打分。
- **`[events_retention]` 缺省白名单 `{"memory.exposed": 30}` 保留**：本批之后没有新写入，缺省项的唯一作用是把存量排空（升级后约 30 天内清完），排空后无害。结构体 rustdoc 改写为这一口径。

### 3.3 dream 反馈隔离级

- 删 `crates/lingtai-dream/src/feedback.rs`、`PASS_ORDER` 的 `feedback` 项（九 → 八）、调度器的 `"feedback"` 分派臂、`DreamLoop` 的 `auto_invalidate` 与 `feedback_cfg` 两个字段、`DreamFeedbackCfg` 与 `[dream.feedback]` 段、`[governance] auto_invalidate`。
- **循环存活**（批 A 的 R-A-10）：不改调度器的启动判据。批 B 之后循环里仍有链接级（纯规则）等无 LLM 的级，模型接入热加载的消费者不丢。
- `EVENT_DREAM_FEEDBACK` 常量保留（§3.5）。
- **`invalidation.by_feedback` 保留**：它扫 `memories.invalidated` 事件的 reason 前缀（字面量在 `api/dream.rs` 的 `invalidation_segment` 内，不依赖被删模块），是对历史事件的回溯，数字仍然为真——同批 A 对 `by_decay` 的处置。

### 3.4 `session_capture`

- 删工具与参数结构 `SessionCaptureParams`；`MemoryBackend` 删 `capture` / `capture_with_owner`（两形态的实现随删）。
- **`SessionCaptureEvent` 与自由函数 `capture_event` 保留**：前者是 REST `POST /api/capture` 的载荷类型，后者是入库单点（REST 与 `lingtai session ingest` 同经）。类型留在 lingtai-mcp 不搬——搬动只是涟漪，不带行为收益；只改 rustdoc 里对已删工具的提及。
- **`DirectBackend.owner` 保留**：身份门 `ensure_operator_scope`（`propose_edit_as` / `propose_deprecate_as` 与 `reminder_ack` 的 `ack` 三处调用方的属主判定）与 `search_as` 仍在用；`run.rs` 与 `storage.rs` 里「session_capture 的 transcript owner 位」的装配注释改写成剩余用途。

### 3.5 事件种类目录与审计白名单：保留三项作历史只读

`EVENT_MEMORY_FEEDBACK`、`EVENT_MEMORY_EXPOSED`（lingtai-memory）与 `EVENT_DREAM_FEEDBACK`（lingtai-dream）三个常量、`kind_catalog.rs` 的三条目录项、`audit.rs` 的 `AUDIT_KINDS` 三项全部保留，只删生产者；三个常量的 rustdoc 改为「已退役，仅供读取存量」。理由同批 A §3.5：统计页的运行明细与审计页靠种类目录取标题，目录外的种类会显示成原始键名，审计页也会失去按种类筛选旧事件的能力。

### 3.6 前端

- `static/js/search.js`：删 👍/👎 按钮、`postFeedback` 与它们的事件绑定（行内 `data-fb` 标记）。行导航的 `stopPropagation` 短路若另有用途则保留。
- `static/js/i18n.js`：删 `search.fb.useful` / `useless` / `done` / `err`、`stat.obs.feedback_rejected`、`stat.obs.feedback`、`stat.obs.quarantined` / `resolved_confirm` / `resolved_dismiss` / `rejected_queries` 的 zh、en 两键（实现时核实后四键无其它使用方）。`stat.type.feedback`、`search.type.feedback`、`mem.type.feedback` 等类型标签键不动。
- `static/js/stats.js`：删 `feedback_rejected` 行与「反馈信号」观测表；`by_feedback` 行不动。

### 3.7 配置键

三个键（`[dream.feedback]` 整段、`[search] exposure_log`、`[governance] auto_invalidate`）删除后，沿批 A §3.7 的口径：配置结构体带 `deny_unknown_fields`，残留行令 TOML 解析失败并报出键名，不设兼容期、不加开关。带这些键的存量配置升级时须手删。

## 四、涟漪清单

**生产代码**

| 文件 | 动作 |
|---|---|
| `crates/lingtai-memory/src/service.rs` | 删 `MemoryService::feedback`、`record_exposure` 及只服务它们的常量（`EXPOSED_HITS_MAX` 等）；`use` 列表随动 |
| `crates/lingtai-memory/src/facade.rs` | 删 `feedback`、`record_exposure`、`set_exposure_log` 与字段 `exposure_log` |
| `crates/lingtai-memory/src/events.rs` | 两常量留，rustdoc 标已退役 |
| `crates/lingtai-memory/src/ledger.rs` | 注释：采集入口列举里去掉 MCP `session_capture` |
| `crates/lingtai-dream/src/feedback.rs` | 删 |
| `crates/lingtai-dream/src/lib.rs` | `pub mod feedback`、`PASS_ORDER`、头注释的 pass 表；`EVENT_DREAM_FEEDBACK` 留并标已退役；两把锁测试改八项 |
| `crates/lingtai-dream/src/entity.rs`、`link.rs`、`tests/encode.rs` | 注释里键族列举的 `feedback_cursor`（存量键仍在库，改「历史遗留的」）与「九 pass 事件」措辞 |
| `crates/lingtai-mcp/src/lib.rs` | 删 `memory_feedback`、`session_capture` 两工具与 `MemoryFeedbackParams`、`SessionCaptureParams`；`MemoryBackend` 删四方法；`SessionCaptureEvent` rustdoc；模块头注释与 instructions |
| `crates/lingtai-mcp/src/direct.rs` | 删四方法实现与检索里的曝光采集点；`owner` 字段留 |
| `crates/lingtai-mcp/src/rest.rs` | 删四方法实现（含 `POST /api/feedback` 转发） |
| `crates/lingtai-mcp/src/subscription.rs` | 两处注释（feedback 事件不触发通知——白名单逻辑不变） |
| `crates/lingtai-server/src/feedback.rs` | 删 |
| `crates/lingtai-server/src/lib.rs`、`api/mod.rs` | 模块声明、`routes()` 合并、两处 rustdoc |
| `crates/lingtai-server/src/api/search.rs` | 曝光采集点与注释 |
| `crates/lingtai-server/src/api/dream.rs` | 删 `FEEDBACK_SCAN`、`feedback_segment`、`auto_review.feedback_rejected`、`stats()` 装配里的 `"feedback"`；rustdoc 的 pass 数 |
| `crates/lingtai-server/src/api/kind_catalog.rs`、`audit.rs` | 不改逻辑，注释标注三项已退役留作历史只读 |
| `crates/lingtai-server/src/config.rs` | 删 `DreamFeedbackCfg` 与 `DreamCfg.feedback`、`SearchCfg.exposure_log`、`GovernanceCfg.auto_invalidate`；`EventsRetentionCfg` rustdoc 改写 |
| `crates/lingtai-server/src/dream_sched.rs` | 分派臂、结构体两字段、捕获两变量、头注释与 `dream_tick` rustdoc 的 pass 数 |
| `crates/lingtai-server/src/governance.rs` | 删 `auto_invalidate` |
| `crates/lingtai-server/src/run.rs`、`storage.rs` | `set_exposure_log` 调用；`DirectBackend.owner` 与 `dream_owner` 的装配注释 |
| `crates/lingtai-server/Cargo.toml` | dev-dependency 说明注释里的 `session_capture` |
| `crates/lingtai-server/static/js/{search,stats,i18n}.js` | §3.6 |

**不改逻辑、只核对的文件**：`crates/lingtai-store` 下 `trait_def.rs`、`sqlite/compliance.rs`、`pg/compliance.rs`、`sqlite/memories.rs`、`pg/memories.rs`、`query_ir.rs`——命中处是提案行 `type=feedback` 与 `feedback_cursor` 的注释或夹具，属存量与类型语义；`crates/lingtai-server/src/webhook_sched.rs` 的测试用 `"memory.feedback"` 作任意种类字面量；`crates/lingtai-mcp/src/extract.rs`、`crates/lingtai-search/src/vector.rs`、`crates/lingtai-cli` 下的 `encode_quality.rs` / `parsers.rs` / `pull.rs` / `examples/generate_devqa.rs` 命中的是记忆类型。

**测试**

| 文件 | 动作 |
|---|---|
| `crates/lingtai-server/tests/feedback.rs` | 删整文件；**删前**把 `search_thin_hits_carry_retrieval_hint`（检索低置信提示，行为仍在）迁到检索用例所在文件——先查仓内是否已有等价用例（`rephrase-or-graph`） |
| `crates/lingtai-server/tests/dream_feedback.rs`、`crates/lingtai-memory/tests/feedback.rs` | 删 |
| `crates/lingtai-mcp/tests/{smoke_stdio,direct,rest}.rs`、`src/lib_tests.rs` | 工具清单 14 → 12；删两工具的调用用例；借 `session_capture` 造数据的用例改走 REST `/api/capture` 或其它等价手段 |
| `crates/lingtai-server/src/config/tests.rs` | 键守卫段清单去掉 `[dream.feedback]` 与三个键；缺省值断言随动；`unknown_keys_are_rejected_in_every_section` 改为断言三个退役键报 `unknown field`；删「反馈隔离级配置面」一组 |
| `crates/lingtai-server/tests/{serve,mcp_identity,events_retention,audit,webhooks,user_export_purge,compliance,export_purge}.rs`、`crates/lingtai-store/src/dual_tests/{events,compliance,memories,stats_cache}.rs` | 引用随动：借 `memory_feedback` / `session_capture` / `/api/feedback` 做夹具的换成等价手段；断言反馈段或曝光事件的删或改向；其余处用的只是任意种类字面量 |
| `crates/lingtai-server/tests/static_ui.rs` | 删 `m114_feedback_ui_markers` |
| `crates/lingtai-cli/src/cli/commands/local.rs` | 网关测试借 `session_capture` 走 `/mcp` 的改用只读工具；「transcript owner 随 dream 缺省用户」那例随工具删除——实现时核对 `DirectBackend.owner` 的装配是否仍有用例覆盖，缺则补一例走 `search_as` 或 `propose_edit_as` |
| 新增 | 检索后 events 不新增 `memory.exposed`（门面级，替换原 `search_records_exposure_event` 的断言方向）；`/api/feedback` 两路由 404；`/api/stats` 无 `feedback` 段与 `auto_review.feedback_rejected`、`invalidation.by_feedback` 仍在 |

**配置与文档**

| 文件 | 动作 |
|---|---|
| `config.example.toml`、`config.server.example.toml` | 删 `[dream.feedback]` 段、`auto_invalidate`、`exposure_log` 三处（含注释）；`[events_retention]` 缺省白名单的说明改写 |
| `CLAUDE.md` | 「MCP 工具十四件套」改十二（crate 表与文档权威序两处）；「九 pass」改八（两处）；「82 路由条目」与「57 pub 方法族」按实数核改 |
| `README.md`、`README.zh-CN.md` | 删「Retrieval feedback / 检索反馈」特性行（与代码不符的表述，不改写成别的说法）；pass 数 |
| `docs/architecture.md` ×2 | pass 表与执行序、调度、参数表、事件种类清单、反馈线小节、已知边界；文件树里的 `feedback.rs` 行 |
| `docs/api.md` ×2 | 路由表两行、MCP 工具表（十二件）、`/api/stats` 的 `feedback` 段与 `auto_review.feedback_rejected` 说明 |
| `docs/configuration.md` ×2 | 三个键的条目与已移除键清单、`[events_retention]` 缺省说明 |
| `docs/deployment.md` ×2、`docs/integrations.md` ×2 | 涉及行随动 |
| `docs/testing.md` ×2 | pass 数（dream 专测文件数不变，仍为 10）；历史反馈读数标「已退役」 |
| `docs/frozen-contracts.md` ×2 | 例外档案：工具 14 → 12、路由减 2、stats 两键删除 |
| `docs/recipes/llm-tiered-config.md` | pass 数 |
| `docs/images/dream-passes*.svg` ×2、`docs/images/architecture-layers*.svg` ×2 | 去 feedback 节点与连线；标签九 → 八 |
| `docs/milestones.md` ×2 | 历史条目不改写；本批条目在合并后的收口记档里加（那时才有落点提交号） |
| `docs/specs/README.md`、`docs/specs/2026-12-12-occam-program.md` | 登记本 spec 与状态 |

**不在清单内**：`integrations/`（已核零引用）、`scripts/`（`accept-m3.sh` 与 `ui-verify/` 命中的是记忆类型或不涉及）、`docs/archive/` 与 `docs/specs/` 的历史记档、`docs/superpowers/plans/` 的实施计划（过程记录）。

## 五、验证

- 全量门 `scripts/test-all.sh`（串行；与其它会话的全量排队，用私有 PG 测试库；跑前确认容器活着）。
- 改了 `static/`：另跑 `scripts/ui-verify.sh --build`，人工看检索页（无反馈按钮、行导航正常）与统计页（观测区无反馈行、失效摘要仍有 `by_feedback`）。
- 改了 REST 路由面：跑 `scripts/accept-m3.sh`。
- **行为门**（接线类变更）：
  - **G1 工具面与路由面**（无需模型）：stdio 与 streamable-http 两形态的 `tools/list` 恰为十二件；`tools/call memory_feedback` 与 `session_capture` 报未知工具；`POST /api/feedback`、`GET /api/feedback/summary` 返回 404；`/api/stats` 无 `feedback` 段与 `auto_review.feedback_rejected`、`invalidation.by_feedback` 在场；检索后 events 不新增 `memory.exposed`。
  - **G2 调用方核实**：`integrations/`、`scripts/`、`docs/integrations.md`、`docs/api.md` 对两个工具、两个路由零引用。
  - **G3 纠错通道**（真模型）：无头 `claude -p` 接十二件套，场景为「用户指出一条记忆已过时」，看 Agent 是否经 `memory_edit` 或 `memory_deprecate` 落提案。5 次采样，通过线：≥ 4 次落提案，且没有一次是因为找不到反馈工具而卡住。
- 终扫 grep 面（生产代码与现行文档应为零命中）：`memory_feedback`、`session_capture`、`SessionCaptureParams`、`MemoryFeedbackParams`、`capture_with_owner`、`record_exposure`、`set_exposure_log`、`exposure_log`、`FEEDBACK_CURSOR_KEY`、`FEEDBACK_REASON_PREFIX`、`DreamFeedbackCfg`、`auto_invalidate`、`rejected_floor`、`actors_floor`、`feedback_pass`、`feedback_segment`、`/api/feedback`、`search\.fb\.`、`postFeedback`、`九 pass|nine pass|9 pass`、`十四件|fourteen tools|14 个工具|14 tools`、`82 路由|82 route|102 个|102 method`。
  豁免位置（收口时补全，R-B-15）：历史记档（`docs/archive/`、`docs/specs/`、`docs/superpowers/plans/`、`docs/milestones*.md` 的历史行）；三个事件常量与目录项、`AUDIT_KINDS` 三项的历史只读说明；`/api/stats` 的 `invalidation.by_feedback` 与测试里作断言语料的 `"feedback quarantine: "` 前缀；记忆类型 `feedback` 的标签与权重；两个防复活锁测试（`crates/lingtai-server/tests/retired_feedback.rs`、`crates/lingtai-server/src/config/tests.rs` 的退役键用例）；配置文档的删除线行与已移除键清单、部署文档的升级须知、冻结契约的例外条目、testing 的记档句；被 `auto_invalidated` 子串误命中的现役汇总键。

## 六、裁定

| 编号 | 裁定 |
|---|---|
| R-B-1 | 退役即删，不留开关、不留别名（总账裁定 1） |
| R-B-2 | MCP 工具 14 → 12 与 REST 路由减 2 记 `docs/frozen-contracts.md` 例外档案；不设弃用期 |
| R-B-3 | `/api/stats` 的 `feedback` 段与 `auto_review.feedback_rejected` 删除，不留冻结读数：两者是 additive 段，前端按「缺则隐去」处理；留着是一张永远不再变化的表。`invalidation.by_feedback` 保留（历史读数仍为真，同批 A 的 `by_decay`） |
| R-B-4 | 三个事件常量、目录项、审计白名单项保留作历史只读 |
| R-B-5 | `[governance] auto_invalidate` 随反馈级删除（批 A 的 R-A-8 移交；唯一消费者是反馈级） |
| R-B-6 | `[events_retention]` 缺省白名单项 `memory.exposed` 保留至存量排空；不写一次性清理迁移——在审计底账上新增启动期删除路径，代价高于一行缺省 |
| R-B-7 | `SessionCaptureEvent` 与 `capture_event` 留在 lingtai-mcp，不搬 |
| R-B-8 | 存量数据不迁移；已被隔离的 conflict 行照现行流程裁决 |
| R-B-9 | dream 循环保持存活，调度器启动判据不动（批 A 的 R-A-10） |
| R-B-10 | README「反馈回流排序」的失实特性行删除，不改写成别的说法 |
| R-B-11 | 行为门 G3 用真模型跑 5 次采样（估 10 分钟、名义费用 1–3 美元）；用户 2026-12-13 已令「持续把所有待办做完」，开跑前在对话里报估时不等待确认 |
| R-B-12 | 合并与推送等用户发话；本批停在合并确认点（分支尖端过全量门与三道行为门） |

## 七、已知边界与欠账

**已知边界**

- 带三个已删键的存量配置升级时启动失败，错误报出键名。
- 存量事件与 `feedback_cursor` 留在库里；`memory.exposed` 存量由留存调度在约 30 天内清掉。自定义过 `[events_retention] retire_days` 的部署，缺省项被整表替换，存量不会被自动清（现状即如此）。
- webhook 订阅的种类选择器仍列着 `memory.feedback`、`memory.exposed`、`dream.feedback` 三个已退役种类（目录项为旧事件的标题而保留，R-B-4）——订阅它们不会报错，但永不再触发；处理方式仍是批 A 记下的 `retired` 标记（不在本批）。
- 缓存了旧工具清单的 MCP 客户端要重连才刷新。

**欠账候选（不并入本批）**

- **种类目录的 `retired` 标记**：与批 A 的同一条合并，触发条件不变。
- **检索相关性评测**：若日后出现「排序不合用户预期」的实际反馈，形态是给 `lingtai eval` 加标注集与排序指标，不是恢复在线反馈采集。
- **`[events_retention]` 缺省白名单的下一站**（终审提出）：唯一的缺省项 `memory.exposed: 30` 对应的种类已无写入，存量排空后它就是一个永久惰性项；现役高频事件（dream 的八个报告、`memories.approved` 等）缺省全部永久保留，「零配置单机库无界增长」的原始动因现在没有任何缺省项在管。触发条件：存量排空期（约一个发布周期）之后——删掉缺省项，或换成现行高频种类（先量各类事件的日写入量）。
- **已移除键的迁移提示**（终审提出）：三键残留即启动失败，报的是 serde 原文 ``unknown field `feedback` ``（带行号）；照旧样例复制配置的部署升级必撞。形态：`lingtai doctor` 或启动日志给一句指向配置文档「已移除键」清单的提示。
- **失效摘要两行的「历史」标注**：统计页的 `Feedback quarantine`（与批 A 的 `Decay`）计数不再变化，页面上没有「历史」字样。
- **`cargo doc` 存量 rustdoc 警告**（终审数得 115 条：memory 2 / mcp 23 / dream 36 / server 54）。
- **随归档会失效的路径**：本批在现行文档里新增四处指向 `docs/specs/2026-12-13-occam-b-feedback-retire.md` 的路径（architecture ×2、frozen-contracts ×2），批 J 有两处（testing ×2）；下次文档巡检把在飞账本挪进 `docs/archive/specs/` 时一并改。
- **存量失实两处**：`docs/integrations*.md` 引用的 `assets/arch.png` 不存在；`crates/lingtai-server/src/api/mod.rs` 仍写会话结束 hook「整文件不切段」（hook 批次后已是逐段）。

## 八、收口记档

## 八、收口记档（2026-12-14）

**执行形态**：SDD（实现者 → 任务级评审 → 整分支终审），分支 `occam-b-feedback-retire`，分支点 main `971c1052`（执行期间 main 未移动）。Task 0（工作树、私有测试库、基线）与 Task 8（全量门、验收、浏览器级验证、三道行为门、终扫、收口）由控制者执行；Task 1–5（代码）由 sonnet 实现者完成，Task 6–7（文档）由 opus 实现者完成，任务级评审者为 sonnet；整分支终审由两位 opus 并行（代码面、文档面）。

**提交序列**（相对分支点）：`5cdd2aa5` spec 与登记 → `c9e37ca4` 计划 → `8e845ac7` 计划预检修正 → `ff1a2f4a` 反馈隔离级 → `db85c638` 曝光日志 → `4ab6658e` rustdoc 收成三行 → `a1499b0d` 摘除 `session_capture` → `1bd44684` `run()` 级接线锚 → `5d500098` 反馈信号线 → `b5d715dc` 评审收尾 → `eb6a53fc` WebUI → `76a6671d` 文档上半 → `cc2a57a9` 评审收尾 → `c01fabab` 文档下半 → `db616306` 评审收尾 → `cded1574` 评审收尾 → `618837f7` 整分支终审收尾 → 收口记档（本节所在提交）。

**执行中的改判**（编号接 §六）：

1. **Task 3 的属主观察面撤回原裁**（R-B-13）。先裁「手工装配 `DirectBackend` 的用例足够」，任务级评审指出 `run.rs` 里 `owner: dream_owner(&cfg)` 那行实参因此失去唯一的真 `run()` 级行为锚（被删的两例 serve 级用例是「删行必红」的 e2e 锚，替代例是同形复刻）。撤回，补两例真起服用例（`run_wiring_direct_owner_follows_dream_default_user` / `run_wiring_direct_owner_defaults_to_default`），并做变异核验。代价：多一轮修复与定向复审。
2. **文档里的路由数与处理器数按接口文档口径做减法**（R-B-14）。计划让实现者「数路由表」，行模式计数得 0；`docs/api.md` §1 自带口径（82 / 102，来由含 `feedback.rs` 2 / 2），做减法得 **80 / 100**。终审的文档面评审者另写括号配对脚本独立复算成立。
3. **终扫豁免清单扩位**（R-B-15）：`config/tests.rs` 的退役键拒绝用例两行（测试体必然出现键名）；`tests/serve.rs` 里作 `invalidation.by_feedback` 断言语料的 `"feedback quarantine: "` 字面量；`docs/deployment*.md` 的升级须知（不点名键名对运维无用）；`docs/milestones*.md` 的历史行；被 `auto_invalidated` 子串误命中的现役汇总键。§五 的终扫面已同步。
4. **批前存量漂移不在本批修**（R-B-16）：`config/tests.rs` 三处键数注释、`docs/architecture*.md` 目录树里 `events.rs` 的事件 kind 计数，都是批前已有的失实——前者记入下面的顺带发现，后者因本批评审查及而去数字（见下一条）。
5. **会漂的计数去数字而不重写**（R-B-17）：`CLAUDE.md` 的「57 pub 方法族」与目录树的 kind 计数都已漂过（后者因交接单批次加了 `handoff.accepted` 没同步），改成不带数字的表述。
6. **接口文档 §1.3 保留节号、正文改写为退役记档**（R-B-18）：删节重编号会断掉 architecture / configuration / deployment / recipes 与 `api/audit.rs` 注释里的一批跨文件引用。
7. **一两行级的评审小项由控制者落笔、交终审复核**（R-B-19）：Task 4 / 5 / 6 / 7 的 Minor 与 Task 7 的一条 Important（过时的「第十一件工具」序数）都是文案级，不另派修复与定向复审。
8. **存量曝光事件的排空时长改「约 30 天」**（R-B-20）：留存调度首个 tick 立即、之后每 86400 秒一轮，删除判据是严格早于 30 天——紧贴升级时刻写入的行要到第 31 天那一轮才删。规格书两处与六处文档同步。
9. **计划笔误五处**：Task 1 / 2 的终扫「零命中」预期把新加的退役锁用例也算进去；Task 3 的测试过滤器名（实际 `tools_list_and_roundtrip_over_duplex`）与 `cargo test -p lingtai-cli --lib`（该 crate 只有 bin，用 `--bin lingtai`）；Task 7 的路由计数法。均在派单时由控制者纠正，未造成返工。

**评审轨迹**：Task 1–7 的任务级评审全部过审——Task 1 Minor 3、Task 2 Minor 2、Task 3 **Needs fixes**（Important 1，见改判 1）→ 修复第 1 轮后定向复审三条全部解决、Task 4 Minor 4、Task 5 Minor 1、Task 6 Minor 3、Task 7 Important 1 + Minor 2（皆文案级）。整分支终审（`971c1052..cded1574`，两位 opus 并行）：代码面「可合并」，Critical 0 / Important 0 / Minor 10；文档面「修复后可合并」，Critical 0 / Important 2 / Minor 11。一次修复派单落地 24 条注释与文案级小项（含补一条 MCP 侧的退役锁：`tools/call` 两个已摘工具名报未知工具），定向复审结论「全部解决」——24 条逐条落对、无越界、无返工项。不做：既有注释里原有的里程碑编号（不属新写）、`dream-passes*.svg` 第二行连线的 252px 空档（几何正确，纯观感）。

**读数**：

| 验证 | 结果 |
|---|---|
| 全量门 `scripts/test-all.sh`（代码尖端 `cc2a57a9`） | ALL PASS，2337 过 / 0 失败 / 0 忽略（100 个测试目标），609 秒；PG 三路零 skip |
| 全量门（终审修复后的尖端 `618837f7`） | ALL PASS，2337 过 / 0 失败 / 0 忽略（100 个测试目标），641 秒；PG 三路零 skip |
| 与分支点的对账 | main `971c1052` 是 2362 / 101：测试函数净减 25（删 33、增 8）= 2362 − 2337；目标 101 − 3（删三个测试文件）+ 2（增两个）= 100 |
| 验收 `scripts/accept-m3.sh`（`c01fabab` 与终审修复后的 `618837f7` 各一遍） | ALL PASS，PG 段启用、含灾备冒烟、无 SKIP |
| 浏览器级 `scripts/ui-verify.sh --build`（`c01fabab` 与终审修复后的 `618837f7` 各一遍） | 627 / 627（源码树形态与发布形态替身各一遍）；套件脚本本批未改 |
| 人工看页面（临时 sqlite 实例 + 无头浏览器截图） | 检索页命中行无「有用 / 无用」按钮、行导航与分页正常；统计页「自动失效质量」保留「Feedback quarantine」行（插一条历史失效事件后显示 1），观测区四卡无反馈观测表，自动审卡无「反馈否决」行；管道表四行与 main 相同 |
| 终扫（§五 检索面） | 代码面仅 `tests/retired_feedback.rs` 与 `config/tests.rs` 的退役锁两处有意命中；`scripts/`、`integrations/`、配置样例、README、CLAUDE.md 零命中；现行文档的命中全在豁免位置 |
| 行为门 G1（工具面与路由面，无模型） | 改前二进制作阳性对照 17 / 17，改后 17 / 17：两形态 `tools/list` 恰十二件、两件已摘工具报未知工具、两条退役路由 404 且空响应体、`/api/stats` 键形、三种检索入口后 events 不新增 `memory.exposed` |
| 行为门 G2（调用方核实） | `integrations/`、`scripts/`、两份接入与接口文档对两个工具、两条路由零引用 |
| 行为门 G3（纠错通道，真模型，各 5 次采样） | 改前臂（十四件套）5 / 5 落提案，其中 2 次先用过 `memory_feedback`；改后臂（十二件套）**5 / 5** 经 `memory_edit` 或 `memory_deprecate` 落提案、无一次因找不到反馈工具而卡住；名义费用 $0.99 / $0.62 |

G1 的仪器先用改前二进制过阳性对照再读改后读数：第一版把「`POST /api/feedback` 返回 404」当退役证据，而该路由对不存在的记忆本来就答 404——改成「建一条真记忆、要求 404 且响应体为空」，并把检索入口从 REST 一路补到 `/mcp` 与本地网关的 `memory_search`。

**环境备注**：第一次全量门红在 `ldap_login_container_e2e`（401）。工作树在 `/private/tmp` 下，colima 虚拟机看不到这个路径，LDAP 测试容器的引导文件被挂成空目录，服务账号不存在；改从主检出的编排文件起容器（起前核过与工作树逐字节相同）后同一二进制单跑通过。与本批改动无关，`environments/ldap/README.md`「在工作树里起」早有记载。

**顺带发现（批前已有，不在本批）**：

- `crates/lingtai-server/src/config/tests.rs` 三处键数注释漂移。
- MCP `memory_add` 的直连路径绕过 operator 门，显式 scope 可落他人域（存量行为；批 G「MCP 面团队权限」处理）。
- `kind_catalog.rs` 的 `memory` 域标签仍是「提案与反馈 / Proposals & feedback」（该域还装着两个已退役种类的存量事件）。
- 统计页「Memories added · last 30 days」不计 REST 写入的记忆（改动前后二进制的 `daily.added` 都是全零）。
- G3 的采样里 Agent 抱怨「弃用是人工审批制，批准前仍 active」——批 E「edit / deprecate 个人域自动审」的佐证。
- `crates/lingtai-server/src/config/tests.rs` 的「80 / 81 具名键」注释（终审实测两份样例各 79 个生效键）。
- 复核终审时纠正评审的一处数字：`cli.yml` 顶层键守卫断言的是 83（评审写 82），`ui.yml` 守卫是 31（文档原写 32）——字典分布句里的三个键数因此一并去数字（R-B-17 的同类裁定）。

**停在合并确认点**（R-B-12）：分支尖端是 `618837f7` 之上的收口记档提交（只动文档），未合入 main、未推送。

**最终尖端复跑**：收口记档提交 `ec990bae` 上的 `scripts/test-all.sh`：ALL PASS，2337 过 / 0 失败 / 0 忽略（100 个测试目标），473 秒；PG 三路与 LDAP 零 skip。与 `618837f7` 上的读数相同——其间只有文档提交（本补记同样只改这一行）。
