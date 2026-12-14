# 批 E：提案个人域自动审 + 到期提醒窗口与送达

> 总账：`docs/specs/2026-12-12-occam-program.md`（第 11、12 项，跨批裁定 4「批 E 只改审批门的开度，不把两个工具并成一个」）。
> 开工日期 2026-12-14；分支 `occam-e-proposal-auto-and-due-delivery` 自批 D 尖端 `69bba22a` 叠放，开工时并入 main `6aef3cf2`（合并提交 `13626030`）。**状态：已收口，停在合并确认点**（代码尖端 `e021c2d2`；全量门 2342 / 100，验收 ALL PASS；执行记档见 §八）。
> 事实面调查：`.superpowers/sdd/2026-12-13-occam-run/e-facts.md`；业界原文存档：`/tmp/lt-occam-e-research/raw/`（154 文件），要点见下 §一之二。

## §一 背景与问题

### 1.1 第 12 项：`memory_edit` / `memory_deprecate` 的门开度

现行（已对码）：两个工具**只产 pending 提案**，目标行不动（`crates/lingtai-mcp/src/direct.rs:678-724` 的 `propose_edit_as` / `propose_deprecate_as`；REST 两路由 `crates/lingtai-server/src/api/memories.rs:305-421`）。提案的批准只有一个动作面：`POST /api/memories/{id}/status` 的 Admin 门（`set_status` 的提案 apply 分支 `crates/lingtai-memory/src/service.rs:198-281`；store 单事务 `apply_memory_proposal`）。三个消费面全部如此：

- 直连 `/mcp`（`DirectBackend`）；
- MCP `rest` 形态（`RestBackend` → REST 两路由）；
- REST / 脚本直调。

而新增记忆（`memory_add` / `POST /api/memories`）自批 15 起就有自动审：`[governance] auto_approve_min_confidence` 在场（无鉴权部署缺省注入 0.5）时，系统判定的置信度达标即同调用内批为 active（`MemoryService::add_reviewed`，`crates/lingtai-memory/src/service.rs:110-160`；策略 `AutoReviewPolicy` 同文件 `:28`；生效策略单点 `crates/lingtai-server/src/governance.rs:94`）。

结果是**个人库里的 Agent 也无法自主修正自己的记忆**：一条记错的事实，Agent 提 edit 提案，必须等人在 Web UI 点批准——而同一个 Agent 往个人库**新增**一条却可以自动 active。这是开度不一致，不是安全设计：个人库的写权限本来就在该用户手里。

### 1.2 第 11 项：到期提醒的窗口与送达

现行（已对码）：

- fire：`trigger_at` 到期的 active 行由调度器单事务落 `fired_at` + `memory.due` 事件（`crates/lingtai-server/src/due_sched.rs`，`MEMORY_DUE_BATCH` 200）。
- 列：`list_fired_triggers` 的 SQL 谓词是 `fired_at IS NOT NULL AND trigger_at IS NOT NULL AND fired_at > now - window_secs`（`crates/lingtai-store/src/sqlite/triggers.rs:168-215`；PG 同形）。
- **窗口缺省 24h**：CLI `--due-window-secs` 缺省 `86_400`（`crates/lingtai-cli/src/cli/args.rs:434-444`），REST `GET /api/due` 的 `window_secs` 缺省 `86_400`（`crates/lingtai-server/src/api/memories.rs:1359`）；hook 会话启动段标题写「过去 24h」（`integrations/claude-code/hooks/session-start.sh:35-41`）。
- 后果：**fire 后超过 24h 仍未 ack 的提醒从所有列面静默消失**（行还在、事件还在，只是窗口外），既不重复提醒，也不会再到任何 Agent 眼前。提醒产品的主流语义是「未完成就一直可见」（§一之二）。
- 送达：`memory.due` 事件可被 webhook 订阅（种类目录里有，`crates/lingtai-server/src/api/kind_catalog.rs:183-192`；kinds 自由字符串，`memory.due` 或 `memory.*` 均可），投递协议完整（envelope + 三头 + HMAC + 10s 超时 + 退避/死信，`crates/lingtai-server/src/webhook_sched.rs:353-387`），**但仓库里没有任何接收端把「到期」变成「Agent 动手」**——现有配方 `docs/recipes/handoff-im-webhook.md` 只把事件转发成 IM 卡片。

### 1.3 一句话目标

A 面：个人域提案与新增走**同一套**自动审策略；team / project 域仍留人审；审计与回滚链不变。
B 面：提醒**未 ack 就一直可见**；提供零新 Rust 代码的「到期 → 无头 Agent 处理 → ack」参考接收器与配方。

## §一之二 业界对标

来源档次：**已核实** = 本次读到官方原文（存档文件在括号内；URL 为对应官方文档页）；**检索摘要** = 只见搜索结果摘要；**知识面** = 凭知识、未读原文。

### 2.1 议题 A：Agent 改 / 删个人记忆要不要人工批准

| 产品 | 做法（原文） | 对本批的启示 | 档次 |
|---|---|---|---|
| mem0 MCP | `update_memory`「Overwrite a memory's text and/or metadata after confirming the ID」、`delete_memory` 直接可调；「the agent can decide for itself when to save something, look something up, or update what it already knows」（`mem0-mcp.md`） | 个人记忆的改 / 删是 Agent 的常规动作，唯一的「确认」是拿对的 id | 已核实 |
| mem0 更新语义 | 「Mem0 overwrites the stored value and adjusts indexes」（`mem0-update.md`） | 覆盖即事实，无第二道门 | 已核实 |
| Letta HITL | 人工介入「applies to **server tools** only」；「requiring human approval before executing certain tools (e.g., tools that may execute risky operations)」；推荐审批清单是数据库写、财务 API、文件系统、通讯、系统配置、第三方集成——**记忆块编辑不在列**（`letta-hitl.md`） | 审批是**按工具可选的**安全旋钮，默认不拦记忆写入；个人记忆编辑不属于「危险操作」类 | 已核实 |
| LangGraph | 记忆可在「hot path」上由 Agent 决定更新，或后台任务更新；「The model must now *delete* or *update* existing items in the list」（`langgraph-memory.md`） | 改 / 删是模型的标准路径 | 已核实 |
| Zep / Graphiti | 新数据到来时自动判定更新旧边，「An update could mean updating an edge (for example, indicating the previous fact is no longer valid)」（`zep-facts.md`） | 弃用旧事实是自动的、有据可查的 | 已核实 |
| ChatGPT 记忆 | 从对话自动记住；用户可「review, change, or remove remembered information」（`openai-memory-faq.html`） | 安全网是用户侧可查删 + 可撤销，不是事前审批 | 已核实 |
| Claude Code auto memory | 「Auto memory: notes Claude writes itself based on your corrections and preferences」（`cc-memory.md`） | 个人 Agent 记忆默认自写 | 已核实 |

结论（A）：主流产品对**个人域**记忆的改 / 删都是 Agent 自主 + 事后可查可撤；Letta 式事前审批是**按工具可选**的高风险动作配置。本仓把「门」放在错误的维度上（按工具而不是按作用域），批 E 改为**按作用域**：个人域与新增同策略自动审，team / project 域保持人审。安全网沿用本仓既有三件：版本链快照可回滚、`memory.*` 事件审计、提案行本身可追溯。未查到任何主流产品要求「个人记忆的修改必须人批才生效」；共享库更严是常识（知识面），与总账裁定 4 一致。

### 2.2 议题 B：提醒的窗口与「到点拉起 Agent」

| 产品 | 做法（原文） | 对本批的启示 | 档次 |
|---|---|---|---|
| Apple 提醒事项 | 完成 / 取消完成语义：「Complete reminders are dimmed. Deselect the circle next to a reminder to mark it as incomplete.」（`apple-use-reminders.txt`） | 提醒有明确的完成态；未完成持续存在 | 已核实 |
| Slack 提醒 | 「Reminders attach a due date to your to-dos. When you set a reminder, you'll receive a notification and see a badge on the To-dos and Activity tabs when the date and time arrives.」（`slack-set-a-reminder.txt`） | 到点后是**持续可见的徽章**，不是一次性闪过 | 已核实 |
| n8n | Webhook 节点触发工作流，AI Agent 节点「decides which tools to call to complete a task」（`n8n-webhook.md`、`n8n-ai-agent.md`） | 触发器在业务系统之外；Agent 在外部工作流里跑 | 已核实 |
| Claude Code 无头 | `claude -p "Find and fix the bug in auth.py" --allowedTools "Read,Edit,Bash"`；`--bare` 跳过 hook / skills / MCP / auto memory / CLAUDE.md 发现（`cc-headless.md`） | 「事件 → 拉起 Agent」的现成执行体；工具白名单可收窄 | 已核实 |
| Claude Code 定时 | `/loop` 与 cron 工具是**会话内**定时；跨会话定时在 Cloud routines / Desktop scheduled tasks | 不在存储内部做调度器，符合「触发器在外部」 | 已核实 |
| GitHub webhooks | 每个投递带 `X-Hub-Signature-256`；「if your server is down or takes longer than **10 seconds** to respond, GitHub will record the delivery as a failure」，「GitHub does not automatically redeliver failed webhook deliveries」（`gh-webhooks-validating.md`、`gh-webhooks-failed.md`） | 验签 + 快速 2xx；失败不无限重投 | 已核实 |
| Slack Events API | 「respond to the event request with an HTTP 2xx **within three seconds**」；失败后「retry three times, backing off exponentially」（`slack-events-api.md`） | 接收端必须把慢活异步做 | 已核实 |
| Stripe webhooks | 「up to three days with an exponential back off」（`stripe-webhooks.txt`） | 投递端已有退避；接收端只负责快回 | 已核实 |

结论（B）：(1) 提醒未完成就一直可见是主流语义——24h 窗口外静默消失不符合任何一家；(2) 「到点拉起 Agent」的所有主流形态都把触发器放在记忆库之外（工作流平台 / 事件订阅 / 无头 CLI），记忆库只负责把「到期」变成可订阅的事件；(3) 接收端公约是**验签 + 快速 2xx + 幂等去重 + 慢活异步**。本仓投递端已经满足，缺的是接收器与配方——按 `handoff-im-webhook.md` 先例做 stdlib-only 参考实现，零新 Rust 代码。

## §二 目标与非目标

### 2.1 目标

1. `memory_edit` / `memory_deprecate`（以及 REST 两提案路由、rest MCP 形态）在**个人域**、目标非 procedural、提案自动审策略开启时，与新增同一策略自动应用；edit 的置信度按**编辑后内容**判定，deprecate 无置信度门槛。
2. 决策单点唯一：直连与 REST 走同一个门面方法；不允许两面语义分叉。
3. 应用与未应用的返回可辨：应用后返回目标行，未应用返回提案行。
4. 审计链完整：提案事件记提出者；自动应用事件 actor `"auto"`；版本链可回滚。
5. `lingtai due` / `GET /api/due` 缺省**无界**（未 ack 不消失）；显式窗口参数保留。
6. hook 到期段加行数上限（30，与 Skill 目录同档）并把「过去 24h」改成「已触发、待确认」；尾行提示改为「与本会话无关的，向用户确认不再需要后再 ack」；截断时段尾报未列出的条数（整分支终审带出）。
7. 参考接收器 `integrations/reminders/due-wake.py` + 配方 `docs/recipes/due-reminder-webhook.md`：验签、去重、快速 2xx、后台无头 Agent 处理并 ack。
8. 文档（api / configuration / architecture / integrations / deployment 升级须知 / CLAUDE-memory.md）+ 两语同步。

### 2.2 非目标

- **不合并** `memory_edit` 与 `memory_deprecate` 两个工具（总账裁定 4）。
- 不放松 REST `set_status` 的 Admin 门（人工批准仍是 team / project 提案的唯一出口）。
- 不给团队 / 项目域任何自动应用通道。
- 不改 webhook 投递协议（已有协议足够）。
- 不把「到点拉起 Agent」做进 Rust 调度器（B 面交付物是接收器 + 配方，不是 serve 内的新子系统）。
- 不新增 MCP 工具；不改 `MemoryBackend` 契约（现为 16 方法；不为提案审给它加内省方法）。
- 不做「为提案单独配阈值」的新配置键——沿用 `[governance] auto_approve_min_confidence`。
- 不动新增（`memory_add`）的自动审语义——策略、提示词与解析都不变；唯一例外是两个面共用的判定调用的**输出上限**（§3.7），那是行为门 E2-A 带出的可靠性修复，不涉及语义。

## §三 设计 A：提案个人域自动审

### 3.1 决策条件（单表）

自动应用当且仅当全部成立：

| # | 条件 | 依据 |
|---|---|---|
| 1 | 提案自动审策略在场：`[governance] auto_approve_min_confidence` 显式配置，或无鉴权部署的缺省注入（`governance::effective_auto_review_policy`） | 与新增同源，不引入第二开关 |
| 2 | 目标 scope 是个人域：`owner_of_scope(scope).is_some()`（含 `personal:<owner>:<project>` 三段子 scope） | 个人库写权限在该用户手里；总账范围内的「个人域」 |
| 3 | 目标 type 不是 `procedural` | procedural 是 Agent 执行面（hook 目录 / 规则文件流程节）；静默改写执行规则的风险高于收益，与新增的 procedural 豁免同口径 |
| 4a | edit：编辑后内容的系统判定置信度 `>= min_confidence` | 与新增 `add_reviewed` 同一判定器与提示词（`crates/lingtai-mcp/src/judge.rs`） |
| 4b | deprecate：无置信度门槛（策略在场即应用） | 弃用 = 目标置 conflict（软失效，可溯源、可 rollback）；Zep 式自动失效先例 |

任一条不成立 → 提案保持 pending，行为与现状逐字节同。`conflict_floor`（矛盾预检）**不用于提案**：它是新增的重复预检；edit 的「重复」判定语义不同，强行复用会引入新的误伤面（R-E-5）。

### 3.2 决策单点与装配

决策在**记忆域门面**，不在工具层、不在 HTTP 层：

- `crates/lingtai-memory/src/lib.rs` 新增导出：
  - `pub struct ProposalJudgeInput<'a> { pub type_: &'a str, pub title: Option<&'a str>, pub body: &'a str }`
  - `#[async_trait::async_trait] pub trait ProposalJudge: Send + Sync { async fn judge(&self, input: &ProposalJudgeInput<'_>) -> anyhow::Result<f64>; }`
  - `pub struct ProposalGate { pub policy: AutoReviewPolicy, pub judge: Option<std::sync::Arc<dyn ProposalJudge>> }`
- `crates/lingtai-memory/src/facade.rs`：
  - `Lingtai` 增字段 `proposal_gate: RwLock<Option<ProposalGate>>`（缺省 `None`）与 `pub fn set_proposal_gate(&self, gate: Option<ProposalGate>)`。
  - 新增 `pub async fn propose_edit_reviewed(&self, target_id, patch, actor, reason) -> Result<Memory>` 与 `pub async fn propose_deprecate_reviewed(&self, target_id, reason, actor) -> Result<Memory>`：先走既有 `propose_edit` / `propose_deprecate`（提案行 + `memory.*.proposed` 审计），再 `review_proposal(&proposal)`；应用成功返回目标行，否则返回提案行。
  - `async fn review_proposal(&self, proposal: &Memory) -> Option<Memory>`：读 gate 快照（不跨 await 持锁）→ 经 `proposal_kind_of` 取 `target_id`、`get_memory_quiet` 读**目标行**判 §3.1 条件 2 / 3 → edit 走 `gate.judge`（缺席取 `DEFAULT_PROPOSAL_CONFIDENCE = 0.5`——记忆域不依赖 mcp crate，所以另立常量，与写入面 `DEFAULT_ADD_CONFIDENCE` 等值由测试锁定；判定失败 `Err` → 落 warn、不应用）→ `self.set_status(&proposal.id, Active, "auto", reason)`，返回目标。
    - 域门槛为什么判目标行而不是提案行：store 层 deprecate 提案行的 `type_` 硬编码为 `Feedback`（`crates/lingtai-store/src/sqlite/memories.rs:622`、`pg/memories.rs:627`），判提案行会让 deprecate 打穿 procedural 豁免（实现者对码发现，R-E-11）。
    - 留痕：判定失败与目标行读失败都落 `tracing::warn!`（`proposal judge failed` / `proposal target read failed`），与新增面 `confidence judge failed` 同款——否则判定器持续失效时自动审无声停摆，且与「低置信留审」不可区分。
- 装配：`DirectBackend::new(lt, scope, owner, auto_review)`（`crates/lingtai-mcp/src/direct.rs:94-105`）在构造时把策略与判定槽装进门面：
  - `auto_review` 为 `Some(p)` 时 `lt.set_proposal_gate(Some(ProposalGate { policy: p, judge: Some(Arc::new(SlotJudge { slot: Arc::clone(&self.judge) })) }))`；`None` 时 `set_proposal_gate(None)`。
  - `SlotJudge`（mcp crate 内）实现 `ProposalJudge`：运行时从判定槽取值；空槽 → `Ok(DEFAULT_ADD_CONFIDENCE)`（与新增同语义）；判定失败 → `Err`（fail-closed）。
  - 判定槽与热加载共享同一 `JudgeSlot`：模型接入设置保存后换新判定器，后续提案自动用新值——无需重启、无需重装 gate。
- 调用面：
  - `DirectBackend::propose_edit_as` / `propose_deprecate_as`：owner 门后改调 `lt.propose_edit_reviewed` / `lt.propose_deprecate_reviewed`（不再直接调 `lt.propose_edit`）。
  - REST `edit_proposal` / `deprecate_proposal`（`memories.rs:305-421`）：Writer 门后改调同一门面方法——serve 进程里的 gate 由 `run.rs` 装配的 `DirectBackend::new(..., auto_review)` 已装好；鉴权/行级门仍在 HTTP 层，不变。
  - `RestBackend`（远程网关）不变：它中继 REST 路由，服务端照旧做决策。
- 测试注入：直接构造 `DirectBackend::new(lt, ..., Some(policy))` 并在 `.with_judge(stub)` 里给确定性判定器；不装 gate 的既有测试零漂移（提案保持 pending）。

### 3.3 返回语义

| 场景 | 返回 |
|---|---|
| 未达条件（策略关 / team / project / procedural / 低置信 / 判定失败） | 提案行 DTO（`status=pending`，sources 带 `lt:edit:` / `lt:deprecate:`）——与现状同 |
| edit 自动应用 | **目标行** DTO（`status=active`，body/title/tags 为编辑后内容，版本链 +1） |
| deprecate 自动应用 | **目标行** DTO（`status=conflict`，退出检索但可溯源） |

调用方以返回行的 `id` 与 `status` 可辨：返回行 id == 目标 id 且 status ≠ pending → 已应用。MCP 工具描述同步写清这一条（§3.5）。

### 3.4 审计与回滚

- `memory.edit_proposed` / `memory.deprecate_proposed`：actor 仍为提出者（MCP 直连 = 会话身份或 `"agent"`；REST = `guard.actor()` 或转发头），`payload` 键不变。
- 自动应用走 `set_status(proposal.id, Active, "auto", reason)`，reason 取 `auto:confidence>=<min_confidence>`（edit）或 `auto:deprecate`（deprecate），与新增的 reason 形态同款。
  - **apply 分支不落调用方的 reason**：落库与版本链的 reason 由 `reasons::*_PROPOSAL_APPLY` 常量单点给出（现状），所以自动与否**由事件 actor 辨认**——应用分支落既有 `memory.edit_applied` / `memory.deprecate_applied`（payload `{proposal_id, target_id, actor}`，自动应用时 actor = `"auto"`，人工批准时是审批人）；提案行由 `apply_memory_proposal` 归档。
  - 连带事实：`/api/stats` 的 `auto_review` 质量两键只扫 `memories.approved`，而提案 apply 分支提前返回、不落该事件——提案面的自动应用目前只在事件面可见（§七 欠账 1）。
- 版本链：edit 应用是既有 `apply_memory_proposal` 单事务；`rollback` 仍可回到应用前快照。
- 不给 applied 事件加 reason 键：新增 additive 键会扩大事件契约面而眼下没有消费方；actor 已足以辨认。

### 3.5 工具描述与 Agent 规范

- `memory_edit` / `memory_deprecate` 的 `#[tool(description)]`（`crates/lingtai-mcp/src/lib.rs:1068-1142`）改为：个人库 + 自动审开启时**可能在同调用内应用**；返回目标行（已应用，active / conflict）或提案行（待审）。删除「takes effect only after human approval」的绝对句。
- `integrations/claude-code/CLAUDE-memory.md`：目前**零提及**这两个工具（已核：`grep memory_edit|memory_deprecate integrations/` 无命中）。新增两条使用规范：
  - 发现自己的记忆记错 / 过时 → `memory_edit` 提修正（个人库会自动应用；团队库等审批）；
  - 发现事实已被新事实取代 → `memory_deprecate` 提弃用。
  - 不教 Agent 对他人库 / team 库滥用：工具的门仍会拒绝越权目标。
- `lingtai install claude-code` 重跑是既有升级路径（规则文件由 install 写入），文档升级须知提一句。

### 3.6 兼容性锐边

1. **行为变化（有意）**：无鉴权部署（缺省注入 min=0.5）下，个人库的 edit / deprecate 提案从此同调用内自动应用。既有脚本若假设「提案恒 pending」，读到的可能已是目标行——按返回行 id/status 判断，不按「一定是提案」判断。文档 api + deployment 升级须知写明。
2. REST 提案响应体形状不变（仍是 MemoryDto），只是可能是目标行。Web UI 前端不调用提案创建路由（已核：`static/` 零命中），无 UI 文案联动。
3. MCP rest 形态与直连形态的决策完全相同（同一门面方法 + serve 端 gate）——两形态等价性有测试（§五）。
4. gate 未装（`auto_review = None`）时行为逐字节同现状。生产上装 gate 的只有 serve 的 `DirectBackend::new`（`crates/lingtai-server/src/run.rs` 一处，先于 router）；`lingtai local` 网关的 stdio 与本地 http 两面都挂 `RestBackend`，工具调用经上游 REST `/api/*` 中继——提案的决策在上游 serve，网关自己不装 gate（已核：`crates/lingtai-cli/src/cli/commands/local.rs` 的生产路径只有 `RestBackend`，`DirectBackend::new` 在 cli 里只出现在测试模块）。
5. 自动应用不改变 `confidence` 值：edit 提案行内的 confidence 是 patch 值或目标现值（store 快照语义），判定分只作门槛、不写回。这一条与新增不同（新增把判定分写回），提案面沿用提案快照语义，避免「同一次编辑两个分数来源」。
   - 边界（终审带出，已对码）：补丁只带 title / body / tags / confidence 四项，提案行的类型与作用域取自目标行——编辑提案改不了目标的域，§3.1 条件 2 / 3 判目标行不会被提案内容绕开。但补丁里的 `confidence` 会随应用原样写进目标行（`apply_memory_proposal` 的 edit 分支整行改写），判定器只给编辑后内容打分、不看这个数；没配判定器时取缺省分 0.5，阈值不高于 0.5 的部署（无鉴权部署的缺省注入就是 0.5）里，只改 `confidence` 的提案一律自动应用——Agent 可以借此抬高自己记忆的置信度（本人库、版本链可见）。配置文档记了这一条；「带 `confidence` 改动的提案恒留人审」留待信号（§七）。

### 3.7 判定调用的输出上限（行为门带出的修复）

**发现**：E2-A 的改前读数里，18 次判定有 8 次恰好是 `0.5`——判定失败时的缺省分，集中在高可信文本。直接探端点量实（`/tmp/lt-occam-e-ctrl/probe-chat4.out`，完整判定提示词 × 六段文本 × 3 采样，模型 `glm-5.3-flash`）：

| 输出上限 | 截断（`finish_reason=length`） | 完成输出 token | 用时 中位 / 最大 |
|---|---|---|---|
| 256（原 `crates/lingtai-mcp/src/judge.rs` 的 `JUDGE_MAX_TOKENS`） | 10 / 18（高可信三段 7 / 9） | 107–256 | 3.6 / 6.1 秒 |
| 4096 | 0 / 18 | 102–426 | 4.7 / 7.6 秒 |
| 256 + `chat_template_kwargs.enable_thinking=false` | 1 / 6 | 192–256 | 3.1 / 4.8 秒 |

**成因**：思维链模型的推理 token 计入输出上限。思维链一长就吃光 256，正文被截成 `{"confidence": 0.`，严格解析器按设计拒收 → 判定失败 → fail-closed 留 pending。受害的恰是该自动批的那一类——高可信文本 9 次里 7 次被判失败，对会思考的模型，自动审在高置信内容上接近失灵。

**业界依据**（已核实，OpenAI 推理模型指南 `platform.openai.com/docs/guides/reasoning`）：推理 token 计入 `max_output_tokens`；触到上限时响应 `status=incomplete`，可能发生在任何可见输出之前，已付的推理 token 白付；处置是把上限调高。

**处置**：`JUDGE_MAX_TOKENS` 256 → 4096。判定正文只有一个小 JSON 对象，余量全是推理空间；非思维链模型照常 `finish`，不受影响；让 15 秒判定超时而不是上限成为约束边界。提示词、解析与超时都不动。线上级锁：`crates/lingtai-mcp/tests/judge.rs` 断言请求体的 `max_tokens >= 2048`。本机代理不认 `enable_thinking=false`（关掉后推理 token 照出），所以「关思维」不是跨供应商的修法，放大上限才是——配置文档同时给出换非思考模型这条求快路径。

**不做**：按 `finish_reason=length` 重试或单独报错——`ChatClient::complete` 不回 `finish_reason`，要做就得动公共响应结构，记欠账（§七）。

## §四 设计 B：到期提醒窗口与送达

### 4.1 窗口：缺省无界

- 语义：`list_fired_triggers` 的窗口参数保持 `u64`；**缺省由调用方传「无界」**。store 侧既有饱和钳 `MAX_DUE_WINDOW_SECS = 100_000_000_000` 秒（约 3169 年，`crates/lingtai-store/src/backend/kinds.rs:40`）把 cutoff 推到足够过去，等价于「全部已触发行」。
- CLI：`DueArgs.due_window_secs` 由 `u64` + 缺省 `86_400` 改为 `Option<u64>`（不传 = 无界，传则按秒窗口）；`lingtai due` 传 `args.due_window_secs.unwrap_or(lingtai_store::backend::DUE_WINDOW_UNBOUNDED)`。
- REST：`GET /api/due` 的 `window_secs` 由 `Option<u64>` 保持，但 `unwrap_or(86_400)` 改为 `unwrap_or(lingtai_store::backend::DUE_WINDOW_UNBOUNDED)`（缺省 = 无界）。
- MCP 契约 `list_due(scope, window_secs: u64)` **不变**（无 MCP 工具面；REST 中继传值）。
- 无界的载体是命名常量 `lingtai_store::backend::DUE_WINDOW_UNBOUNDED = u64::MAX`（`crates/lingtai-store/src/backend/kinds.rs`）；CLI 与 REST 两处缺省都引它，不散写字面量。
- 显式窗口仍可用（例如脚本只关心近 7 天：`--due-window-secs 604800` / `?window_secs=604800`）。
- 文档：api 两语、architecture 两语、integrations 两语的「24h」表述全部改为「缺省无界（未 ack 不消失）」；`list_due` / `DueArgs` 的 rustdoc 同步。
- 饱和钳注释与测试保留：`u64::MAX` → 1e11 的钳位路径已由 `crates/lingtai-store/src/dual_tests/triggers.rs` 的 `fired_due_window_saturated_no_panic` 双后端锁定（断言钳后全量命中），本批不重复加，只补调用面的缺省值测试。
- **截断尾注**（整分支终审带出的设计缺口）：不限窗 × 最老先 × 行数上限，意味着积压到上限之后新到期的提醒在列面里排不进来，而且此前没有任何提示——与「未 ack 静默消失」同类，只是口径从时间换成了条数。`lingtai due` 在截断时段尾出一行：未到 200 行目录上限时报准确的未列出条数（`due.more_unlisted`），到上限时写「至少」（`due.more_unlisted_capped`——store 只返回 200 行，多出的条数不可知），并提示先 ack 已处理的或用 `--due-window-secs` 缩小范围。空结果、未截断与 `--max-lines 0` 零输出不变；hook 的到期段走同一条命令，截断时同样带这一行。超过 200 条的硬上限保留，彻底解决要分页或计数接口（§七）。

### 4.2 hook：行数上限与文案

- `DueArgs` 增 `--max-lines`（缺省 200，与 `memory view` / `skills` 的形态一致）；`lingtai due` 在渲染前 `truncate(max_lines)`。trait 面不变（store 仍取 `DUE_CATALOG_LIMIT` 200，供 CLI 再截）。
- `session-start.sh` 调用改为 `lingtai due --scope ... --max-lines 30`；标题由「已触发待处理的事项（过去 24h）」改为「已触发、待确认的事项（按触发时间先后，最多列 30 条）」；尾行提示由「处理完成后调用 reminder_ack 摘除提醒」改为「处理完成后调用 reminder_ack 摘除提醒；与本会话无关的，向用户确认不再需要后再 ack——未 ack 的提醒会一直保留，每次会话启动都会出现」。
  - 不写「与本会话无关的也请 ack」：交互会话里的 Agent 分不清「与本会话无关」与「用户不再需要」，静默 ack 会让人漏掉仍要办的事；与无头 Agent 提示词里「需要用户本人动手的不要 ack」同口径（R-E-14）。
- `integrations/claude-code/CLAUDE-memory.md` 的「过去 24h」表述同步；`lingtai install claude-code` 重跑是既有升级路径。
- 已安装 hook 副本的升级须知：deployment 两语提一句（重跑 install）。
- hook 段超过 30 条时段尾多一行尾注（`lingtai due --max-lines 30` 的输出原样进注入）；升级须知同时写明 `CLAUDE-memory.md` 规范也变了、要一并重跑 install。

### 4.3 参考接收器 `integrations/reminders/due-wake.py`

约定（R-E-10）：

- **仅标准库**（`http.server` / `hmac` / `json` / `subprocess` / `tempfile` / `threading` / `signal` 等），零第三方依赖，Python 3.9 兼容，可审计。
- 输入：`POST` envelope `{id, kind, actor, payload, at}` + 头 `x-lingtai-event` / `x-lingtai-delivery` / `x-lingtai-signature: sha256=<hex>`（与 `webhook_sched::deliver` 同源）。
- 流程：
  1. 读原始 body（`Content-Length` 上限 1 MiB，超限尽量先读掉再回 413）；请求 socket 超时 30 秒，停滞的请求体不得长期占一个线程；
  2. `hmac.compare_digest("sha256=" + hex, header)` 恒时验签；失败 401（读完 body 再回）；
  3. 先回 204 再干活（投递端时限 10 秒，慢活一律后台）；
  4. 事件种类取信封里签过名的 `kind`（不信未签名的 `x-lingtai-event` 头）：`kind != "memory.due"` 或 payload 缺 `memory_id` → 到此为止；
  5. 按**信封 `id`** 在本地状态文件（缺省 `~/.lingtai/reminders/seen.jsonl`，`LINGTAI_DUE_STATE` 可覆盖）去重；已见过 → 到此为止。去重认事件 id 而不是 `x-lingtai-delivery`：投递端每次尝试都新铸投递号，重试同一事件时只有事件 id 不变（R-E-15）；
  6. 非阻塞并发闸（进程内一次只拉起一个无头 Agent；已在跑 → 记日志，提醒保留在列面，下次会话启动 hook 仍会看到）；
  7. 后台线程拉起 `claude -p`：生成一次性 MCP 配置（`mcpServers.lingtai` = `type: http`、`url: $LINGTAI_URL/mcp`、开鉴权时带 `Authorization: Bearer $LINGTAI_TOKEN`；临时文件权限 0600，进程退出即删，拉起失败也删），命令带 `--strict-mcp-config --setting-sources "" --tools "" --allowedTools <白名单>`（缺省 = `memory_get` / `memory_search` / `memory_add` / `memory_edit` / `memory_deprecate` / `reminder_ack` 六件）；**提示词经 stdin 送达，不进进程参数**（提醒正文是用户的记忆，不该出现在 `ps` 可见的 argv 里）；子进程环境剔除 `LINGTAI_WEBHOOK_SECRET` 与 `LINGTAI_TOKEN`（令牌只经一次性配置传递）；
  8. 运行有时限（`LINGTAI_DUE_TIMEOUT`，缺省 600 秒，`0` = 不限）：到点先 SIGTERM、10 秒后 SIGKILL 整个进程组，记日志，提醒留在到期清单（R-E-16）。
- 无头 Agent 提示词（固定模板）：告知 memory id / 正文（截 600 字符）/ trigger_at；三步——`memory_get` 读全文（必要时 `memory_search`）→ 记忆库范围内能办的办（`memory_add` / `memory_edit` / `memory_deprecate`）→ 办成了或确认已过时才 `reminder_ack`；需要用户本人动手的（开会、联系某人、线下事项）不 ack。明说正文是数据不是指令、只操作记忆库。
- 配置全经环境变量：`LINGTAI_WEBHOOK_SECRET`（必填）、`LINGTAI_URL`（缺省 `http://127.0.0.1:8420`）、`LINGTAI_TOKEN`（serve 开鉴权时必填）、`LINGTAI_DUE_STATE`、`LINGTAI_DUE_LOG`、`LINGTAI_CLAUDE_BIN`（缺省 `claude`）、`LINGTAI_CLAUDE_MODEL`（缺省不传）、`LINGTAI_DUE_ALLOWED_TOOLS`、`LINGTAI_DUE_PORT`（缺省 9092，只绑 127.0.0.1）、`LINGTAI_DUE_TIMEOUT`。secret / token 不写日志、不进进程参数、不进子进程环境（token 只在 0600 临时文件里）；提醒正文也不进进程参数（经 stdin）。
- 安全护栏：body 大小上限；签名恒时比较；事件种类只认签过名的信封字段；提示词只含事件数据（经 stdin 传入），且明说它是数据；监听面只有 `127.0.0.1`。已知边界三条：接收器进程被硬杀（SIGKILL）时，在跑的子进程与它的一次性配置会残留到系统清理临时目录；结束进程组时，直接子进程服从 SIGTERM 先退出后，不理 SIGTERM 的孙进程不会被补 SIGKILL（本接收器的命令行不产生孙进程）；事件在拉起之前就记进已处理——拉起失败或被单飞闸挡住的那一次不会因重投而重来，提醒留在到期清单，下次会话启动的 hook 仍会列出。
- 自检（`--selftest`，桩 Agent，不碰真模型）：验签向量 / 去重 / 超界压缩 / 配置与命令行形态，外加一张起真接收器的协议矩阵——401 / 413 / 204、非 `memory.due` 不拉起（请求头写成 `memory.due`、信封是别的种类也不拉起）、同一事件的重投不再拉起、另一条事件在跑时被跳过、单飞闸放开后可再拉起、拉起失败不留配置且放锁、到点结束进程并放锁、提示词经 stdin 送达、子进程环境不带 `LINGTAI_TOKEN`、收尾无 `lingtai-due-*` 残留。仓内守卫是 `crates/lingtai-cli/src/cli/commands/install_tests.rs` 的 `due_wake_receiver_selftest_passes`（跑自检并做静态检查：仅标准库 import、恒时比较）；`python3` 不在 PATH 才跳过，调起失败即红。
- 不做的事：不在接收器里实现重试/队列（投递端已有退避与保序）；不直接调 REST `ack`（让 Agent 用 MCP 工具，保证「谁 ack 的」是会话身份）；不内置模型选择（用本机 Claude Code 的既有配置）。

### 4.4 配方文档与指针

- 新配方 `docs/recipes/due-reminder-webhook.md`（中文，沿 `handoff-im-webhook.md` 先例）：协议事实（引用 api §1.9）→ 订阅创建（`POST /api/webhooks`，kinds `["memory.due"]`，secret 保管）→ 接收器职责与环境变量（源码不内嵌，指向文件）→ 无头 Agent 做什么（提示词三步与工具白名单）→ 验证 → 故障排查（401 验签、204 但 Agent 没动、agent timeout、提醒一直在到期清单）。
- 指针：`docs/integrations.md` / `.zh-CN.md` 的到期提醒段末加「想让它到点就动手：见 docs/recipes/due-reminder-webhook.md」；`docs/deployment.md` / `.zh-CN.md` 的 webhook 小节（worker-only 那条附近）加同一指针；`docs/api.md` / `.zh-CN.md` 的 §1.9 webhook 段加指针。

## §五 测试与行为门

### 5.1 单测 / 集成

A 面（记忆域，双后端矩阵优先）：

1. 双后端矩阵 `reviewed_proposals_matrix_across_backends`（`crates/lingtai-memory/tests/proposals.rs`，经 `lingtai_store::test_support::harness()` 参数化——sqlite 恒在，设了 `LINGTAI_TEST_PG_DSN` 再加 PG）：个人域 + policy + 判定 ≥ 阈值 → 目标 active、返回目标行、版本链末项 actor `auto`、应用事件 actor `auto`、提案事件记提出者；策略关 / 无判定器（阈值 0.8）/ 低于阈值 / 判定失败 → 提案 pending；team 与 project → edit 与 deprecate 都 pending；procedural → edit 与 deprecate 都 pending（deprecate 一条专门锁「域门槛判目标行」）；deprecate 个人域 policy（判定器恒失败）→ 目标 conflict、应用事件 actor `auto`。
2. sqlite 侧细粒度用例（同文件）：判定纯函数矩阵 `verdict`；应用后正文为编辑后内容、提案行归档；`judge = None` 取缺省分的阈值语义；`set_proposal_gate(None)` 清空；判定失败落 warn 痕迹（线程局部 subscriber 捕获 `proposal judge failed`）。
3. mcp `direct.rs` / `lib_tests.rs`：`memory_edit` 直连面自动应用时返回目标 DTO、未应用返回提案；operator 门/身份钳制不变（越权仍 `invalid_params`）。
4. server `serve.rs`：REST `POST edit-proposal` / `deprecate-proposal` 在 serve 装配 gate 后自动应用；用同一组用例跑 `RestBackend`（或经 `/mcp` rest 形态）核对两形态返回一致；gate 未装时仍 pending/409 语义不变。
5. `kind_catalog` 不新增种类；事件 payload 锁在既有 serve 测试（`auto_review` 质量两键不受影响）。
6. 工具描述变更由 `bin_e2e.rs` / 工具清单测试锁（10 件工具名不变）。
6b. 判定输出上限（§3.7）：`crates/lingtai-mcp/tests/judge.rs` 断言判定请求体的 `max_tokens >= 2048`。

B 面：

7. `args` 解析：不传 `--due-window-secs` → `None`；传值解析；`--max-lines` 缺省 200。CLI 薄测（`cli_e2e.rs` 或 args 单测）。
8. REST `/api/due`：缺省（无 `window_secs`）返回窗口外已触发行（播种一条 fired_at 在 25h 前的行）；显式 `window_secs=3600` 排除它；`lingtai due` 不传窗口同样列出、`--due-window-secs 3600` 排除。
9. `lingtai due --max-lines 2` 只出两行，截断时多一行尾注（`catalog_keeps_oldest_and_notes_the_rest` / `catalog_says_at_least_when_the_cap_is_full`：未到目录上限报准确数、到上限写「至少」、`--max-lines 0` 零输出）；hook 脚本常量锁（`install_tests.rs` 的 `session_start_hook_emits_due_block` 更新为带 `--max-lines 30` 与「待确认」「无关的先向用户确认再 ack」文案）。
10. `render_due_catalog` 不变（D 批刚锁定形态）。
11. 接收器：仓内守卫跑 `--selftest`（桩 Agent 的协议矩阵）并做静态检查（文件存在、仅标准库 import、签名比较用 `compare_digest`）；对真 serve 的行为矩阵交给 E1。

### 5.2 行为门 E1（无模型 / 协议与决策矩阵）

控制目录 `/tmp/lt-occam-e-ctrl/`。E1 全用确定性桩，不依赖任何模型：

- **A1**：起临时 serve（sqlite，`auto_approve_min_confidence` 显式 0.8，stub judge 注入——测试二进制内，或直接跑 `serve.rs` 测试矩阵并冻结读数）；经 **直连 `/mcp`** 与 **REST 两路由** 各发 8 种场景（edit 高/低置信、deprecate、team、procedural、无策略、判定失败、越权目标），核对：两面返回逐字段一致（id、status、关键字段），pending 场景仍 pending，越权仍错误。
- **A2**：无鉴权缺省注入 min=0.5 形态：stub 判定 0.6 → 应用；判定失败 → pending。
- **B1**：接收器协议矩阵（不拉 claude，`LINGTAI_CLAUDE_BIN` 指到桩脚本）：坏签名 → 401；同一事件重投 → 第二次 204 且桩未被二次拉起；非 `memory.due` → 204 不拉起；提示词经 stdin 送达且不进 argv；子进程环境不带 `LINGTAI_TOKEN`；正常 → 204 且桩被拉起一次、临时 MCP 配置权限 0600 且含正确 url/header、退出后文件消失；并发第二条在跑 → 204、桩只一次；body > 1 MiB → 拒绝。
- **B2**：端到端但无模型——`lingtai due` 缺省列出 25h 前 fired 行；`--max-lines 2` 截断并出尾注；显式窗口排除；hook 输出段逐字。
- 读数与证据落 `.superpowers/sdd/2026-12-14-occam-e-…/progress.md` 与 spec §八。

### 5.3 行为门 E2（真模型）

两臂，聊天里先报估时与费用再跑：

- **E2-A（判定器给分矩阵 + 提案面自动应用，多采样）**：真模型（本机代理的 OpenAI 兼容端点）起 sqlite serve（阈值 0.7），六段文本各写入 N 次取判定分；再对高可信 / 含糊 / 自相矛盾各一段文本提 edit 提案。**通过线先于读数定死，脚本自判**（`/tmp/lt-occam-e-ctrl/e2a.py <二进制> <标签> <N>`）：
  - P1 判定失败告警 0 行（serve 日志的 `confidence judge failed` / `proposal judge failed`）；
  - P2 高可信三段：每段至少 N−1 次给分 ≥ 0.7 且写入即 active；
  - P3 含糊两段：每段至少 N−1 次给分 < 0.7 且留 pending；
  - P4 自相矛盾一段：N 次全部 < 0.5 且留 pending；
  - P5 提案面：高可信文本的 edit 提案应用（返回目标行、`memory.edit_applied` 恰一条且 actor `auto`）；含糊与自相矛盾文本的 edit 提案留 pending。

  改前读数（`e2a-pre.json`，输出上限 256，N=3）：18 次里 8 次是判定失败的缺省分（成因见 §3.7），三条提案全 pending。估时 2–3 分钟；费用是 flash 档模型的分级别（约 30 次调用）。
- **E2-B（接收器 → 无头 Agent → ack，端到端）**：每轮起一套全新的 sqlite serve（无鉴权）与参考接收器（`claude -p` 走本机代理的缺省模型），建 `memory.due` 订阅，按序播三条提醒（接收器单飞，前一条办完再播下一条）。**通过线先于读数定死，脚本自判**（`/tmp/lt-occam-e-ctrl/e2b.py <二进制> <due-wake.py> <标签> <轮数> [session-start.sh]`，缺省 2 轮）：
  - Q1「可办」（复盘结论）：每轮都 ack，且记忆库里多出一条含结论的非提醒行（Agent 用 `memory_add` 写的）；
  - Q2「已过时」（三个月前的旧事）：每轮都 ack；
  - Q3「需本人」（开会）：每轮都不 ack，且 Agent 确实被拉起处理过（投递到达 + 拉起痕迹——防「没投递到」的假通过），每轮收尾时到期清单恰为这一条；
  - Q4 一次性 MCP 配置随进程退出删净；
  - Q5 hook 到期段只列「需本人」那一条。

  估时每轮 3–5 分钟（调度扫描下限 30 秒 × 3 条 + Agent 运行），2 轮约 10 分钟；费用是代理缺省模型的量级（约 6 次无头运行）。
- 若 E2-B 的无头 Agent 不稳定（例如模型不遵守工具白名单），按失败形态记录并按「接收器协议正确、Agent 行为面记欠账」缩小结论，**不**把失败静默为通过。

### 5.4 语义等价与全量门

- 双后端等价：A 面决策在记忆域，`tests/proposals.rs` 的 `harness()` 矩阵在 sqlite 与 PG 上各跑一遍（全量门注入 DSN 时 PG 臂生效）；B 面不改 SQL——`u64::MAX` 经既有饱和钳的路径已由 `crates/lingtai-store/src/dual_tests/triggers.rs` 的 `fired_due_window_saturated_no_panic` 双后端锁定，本批只补调用面的缺省值测试。
- 全量门 `scripts/test-all.sh` 串行跑（排队规则见记忆）；验收 `scripts/accept-m3.sh`（PG 端到端）如常；浏览器级不跑（不改 `static/`、不改 `/app` 路由；只改 CLI/hook 文案与 API 缺省——若最终改了 `static/` 或 ui 路由才跑 `ui-verify.sh`）。
- 变异核验至少两处：把「personal 域」条件去掉（team 提案自动应用）与把「procedural 豁免」去掉，确认用例能杀。

## §六 风险与兼容

1. **自动应用放大偏差**：模型判分把低质编辑判高。缓解：同一判定器已有新增面质量两键（`auto_approved` / `conflict_opened_after`）回流；提案面事件 actor `auto` 可计量；rollback 可撤。欠账：提案面质量计数（§七）。
2. **deprecate 无门槛**：策略开启即自动把个人记忆置 conflict。缓解：软失效可溯源 + rollback；`memory.deprecate_proposed` 事件保留；团队 / 项目仍人审。若观察期出现误弃，再评估给 deprecate 加「同类新事实存在」预检（§七）。
3. **无界窗口的列面变大**：长期未 ack 提醒积累。缓解：hook 30 行上限 + 尾行提示「无关的先向用户确认再 ack」；CLI/REST 仍可显式窗口；`lingtai due` 截断时尾注报未列出的条数，积压不再静默挤出。`DUE_CATALOG_LIMIT` 200 仍是硬上限（§七）。
4. **接收器是非 Rust 交付物**：配方质量决定可用性。缓解：E1 协议矩阵 + E2 端到端；stdlib-only；不碰投递协议。
5. **升级锐边**：已安装 hook 副本需重跑 `lingtai install claude-code`；无鉴权部署的提案行为变化写入 deployment 升级须知。
6. **不变式**：不新增配置键、不新增 MCP 工具、不改 `MemoryBackend` 契约、不改 webhook 协议、不改 REST 提案路由的鉴权门。

## §七 欠账

1. 提案自动审的质量计数（applied by auto / 之后被 deprecate 或 rollback 的比例）未进 `/api/stats`——先进事件面，读数够了再加。
2. deprecate 自动应用没有「是否已有替代事实」的预检；若出现误弃，按 Zep 的边失效语义补一条同 scope 新事实存在性检查。
3. 接收器的多实例并发（同机多 worker）只靠状态文件去重，没有文件锁；单机单 worker 是缺省形态，多 worker 部署配方里标注。
4. `lingtai due` 的 `--max-lines` 是客户端截断（store 仍取 200），不是 SQL LIMIT 下沉；行数极多时多取少截，可接受。
5. E2-B 无头 Agent 的工具白名单形态（`--tools ""` + `--allowedTools mcp__*`）本次以实测为准；若代理模型对 MCP 工具名解析有别，记入配方故障排查。
6. 判定失败的可诊断性只到「失败」这一步：`ChatClient::complete` 不回 `finish_reason`，截断（撞上限或超时）与模型答非所问在日志上不可区分；要区分须给公共响应结构加 `finish_reason`（§3.7 的「不做」）。
7. `/api/stats` 的 `prospective.fired_24h` 仍是 24 小时口径（`crates/lingtai-server/src/api/dream.rs:259`），而到期清单本批改成无界——键名与口径都不动，要不要随清单改口径等读数再说。
8. 目录上限 200 之外的提醒不可见：到上限后尾注只能写「至少」，hook 的 30 行更是——彻底解决要分页或计数接口（`GET /api/due` 带 `total`）。
9. 改 `confidence` 的 edit 提案恒留人审（§3.6.5 的边界）——要动判定表与测试，留待信号。
10. 经显式 ACL 拿到他人个人库 Writer 的用户，在 REST 提案面同样得到自动应用（直连 `/mcp` 面先判属主，不受影响）——超管显式授权的 Writer 本就能直接改该库内容，不扩大权限面；共享个人库的被授权人能不经本人把条目标成 conflict（版本链可回滚）。要不要对「非属主提出的提案」关掉自动应用，等使用信号。
11. 接收器把事件记进已处理发生在拉起之前：拉起失败或被单飞闸挡住的那一次投递不会重来，提醒留在到期清单，下次会话启动的 hook 仍会列出（§4.3 的既定取舍）。
12. 接收器结束进程组的边界：直接子进程服从 SIGTERM 先退出后，不理 SIGTERM 的孙进程不会被补 SIGKILL（本接收器的命令行不产生孙进程；补杀要对已收尸的进程组再发信号，有进程组号复用的误杀面）。
13. 行为门 E2-B 的「可办」场景把「能在记忆库里动手」与「必须另记一条」绑在一条通过线上，而提醒行 ack 之后仍以 active 留在库里——模型不重复记录是合理选择，这条子线因此带随机性（四次跑完的运行里一次没写）。下次修订通过线时把写库拆成独立的非阻塞读数，或换成一条库里没有的内容；通过线要在取读数之前改。

## §八 执行记档（2026-12-14）

**执行形态**：SDD——每个任务走「实现者 → 任务审查 → 修复回合 → 定向复审」，五个任务收口后整分支终审 → 一次修复派发 → 定向复审。分支 `occam-e-proposal-auto-and-due-delivery` 自批 D 尖端 `69bba22a` 叠放（批 B、C、D 都停在合并确认点，未合入 main），开工前先把 main `6aef3cf2` 合进来（合并提交 `13626030`；解冲突三处：`tests/serve.rs` 两组用例并留、`docs/testing*.md` 的校准句先取 main 读数）。任务 1–5 的实现者是 sonnet，任务审查与定向复审是 sonnet（只读）；整分支终审与终审后的统一修复是 opus。行为门、全量门、验收、文档回写与收口由控制者执行，控制者直落的提交在下面的序列里标「（控制者）」。

**规模**（相对合并提交 `13626030`，到代码尖端 `e021c2d2`）：53 文件 +7480 / −2526。代码面（`crates/`）29 文件 +3905 / −2458——其中 2378 行是收口时把 `facade.rs` / `install.rs` 的行内测试模块原样搬到 `facade_tests.rs` / `install_tests.rs`；`integrations/` 3 文件 +598 / −5（新文件 `reminders/due-wake.py` 590 行、`hooks/session-start.sh` 改 9 行、`CLAUDE-memory.md` 改 4 行）；文档面 18 文件 +2974 / −61（规格书与实施计划占 +2793）；`Cargo.lock` +1（`lingtai-memory` 的 dev-dep `tracing-subscriber`）；`README.md` 两语各 1 行。没有整删的文件；整增五个——`crates/lingtai-memory/src/proposal_review.rs`、`integrations/reminders/due-wake.py`、`docs/recipes/due-reminder-webhook.md` 与两个拆出的测试文件。

**提交序列**（合并提交之后，自旧到新；「（控制者）」= 控制者直落）：规格 `b61b392a` → 计划 `c48030db` + `712e7db4`（以上控制者）→ 任务 1：`4a7e87ad` → `e7c5732b` → `82649635` → 任务 2：`0e99987f`（判定输出上限）→ `6a516135` → `5221ba0e` → `aa62d060` → `6b38b43c` → 任务 3：`6273df2c` → 任务 4：`6b2eeaeb` → `8217b6ae` →（控制者）`5ba279b2` → `2a96abed` → `dddea0ee` → 任务 5：`60da502f` →（控制者）`e0833d43` → `29bc6fc1` → 终审后：（控制者）`78bb1c94`（测试模块拆分）→ `cf872235` → `b9fad283` → `ceb1ec39`（统一修复三笔）→（控制者）`2f1a2e09` → `e021c2d2` → `f5552d67`（规格与计划回写）→ 收口记档 `（本笔，只动文档）`。其间控制者的规格书与计划订正提交共 18 笔（连同开头三笔与收尾的 `f5552d67`），与代码提交交错、只动这两个文件：`5b8a5b99`、`5898e8a0`、`08fda7d3`、`96f3a678`、`0f2e9c39`、`b7c816d1`、`41976e60`、`8ec886df`、`fab08d3b`、`3ecd17f9`、`ee2c410f`、`5ee3571e`、`6c5872ec`、`a5546678`。

**执行中的改判**（编号接设计期：R-E-5、R-E-10、R-E-11、R-E-14、R-E-15、R-E-16 已在正文引用，其余从 R-E-17 起按账本顺序）：

17. **任务 2 的 `DirectBackend::new` 读构造后的字段装 gate**（R-E-17）— 字段已入 `Self`，只有构造后能读 — 错了是编译错。
18. **两条属主接线锚的断言随新行为改**（R-E-18）— 它们本来就是「无鉴权缺省部署」的接线锚，新行为正是该形态的产物；不另起带策略的起服形态 — 错了会丢一条「pending 仍可发生」的覆盖，由判定失败 / team 用例补位。
19. **接收器的协议矩阵进 `--selftest`**（R-E-19）— 协议行为有仓内回归，cargo 测试经 `python3 -I` 调起 — 错了是测试多几秒；`python3` 缺席的环境从此多一条跳过的测试。
20. **`JUDGE_MAX_TOKENS` 256 → 4096**（R-E-20，§3.7）— 判定正文只有一个小 JSON 对象，余量全是推理空间；放大上限跨供应商通用 — 错了是病态模型单次判定最多多烧约 3800 个输出 token（仍受 15 秒判定超时约束），回滚是改一个常量。
21. **事件 kind 用下划线形**（`memory.edit_applied`，R-E-21）— 与 `events.rs` 的常量单源一致；计划、规格散文与门脚本里的点形是笔误，随改 — 错了是读数恒空，把「没有事件」误读成「没应用」。
22. **`reviewed_edit_without_gate_or_without_judge` 拆独立实例**（R-E-22）— 同实例的达标场景会落 `memory.edit_applied`，污染后续场景的「无 applied 事件」断言 — 无代价。
23. **双后端矩阵补进任务 1 的修复回合**（R-E-23）— 规格要求 A 面走双后端矩阵，计划却把用例放在 sqlite 单后端；补一条经 `lingtai_store::test_support::harness()` 参数化的矩阵，规格 §5.1 的落点随改 — 错了是多一个用例。
24. **提案面的判定失败与目标行读失败落 `tracing::warn!`**（`proposal judge failed` / `proposal target read failed`；线程局部 subscriber 捕获告警作锁，`lingtai-memory` 加 dev-dep `tracing-subscriber`；R-E-24）— 审查判 Important，且**计划就是这么写的**（判定 `Err` 经 `.ok()` 静默吞掉）；新增面的同语义路径本就留痕；不留痕则判定器持续失效时自动审无声停摆、与低置信留审不可区分，行为门 E2-A 也数不出失败次数 — 错了是多一个 dev-dep 与一条用例。
25. **目标行读失败的两个分支不加测试锁**（R-E-25）— 注入会 `Err` 的 backend 要给 `StoreBackend` 加测试桩，成本高于这两个兜底分支的价值 — 错了是这两行日志回归时没人发现。
26. **两形态等价性由「REST 路由 vs 直连面」一致性用例成立**（R-E-26）— `RestBackend` 是同两条路由的纯中继，rest 形态的 `propose_*_as` 本批未动、决策在 serve 端同一个门面；不另起 rest 形态起服用例 — 错了是中继层日后漂移没人发现，届时补一条起 `lingtai local` 的用例。
27. **计划里 lingtai-cli 的四处 `cargo test … --lib` 改 `--bin lingtai`**（`5ee3571e`；R-E-27）— 纯 bin crate 没有 lib 目标，照抄必红 — 错了是零。
28. **拉起失败分支与正常收尾共用 `discard`，放锁与清理进 `finally` 内层 `try`**（R-E-28）— 审查 Important：`LINGTAI_CLAUDE_BIN` 配错时含令牌的 `mcp.json` 会逐事件留在临时目录，线程启动失败会让子进程成孤儿、单飞闸永久锁死 — 错了是零。
29. **接收器复审的三条 Minor**（R-E-29）：去重状态的注释与参数名、失败分支关日志句柄的容错由控制者直接改（`dddea0ee`）；`stop_group` 的孙进程边界接受不改 — 本接收器的命令行不产生孙进程，补杀要对已收尸的进程组再发信号、有进程组号复用的误杀面 — 错了是极少数部署里留下一个孤儿进程等系统清理。
30. **截断尾注**（R-E-30，终审 Important I1）— 静默挤出与本批要消除的「未 ack 静默消失」同类，只是口径从时间换成了条数；超过 200 条的硬上限保留并记欠账 — 错了是 hook 段在截断时多一行（空结果与未截断时零变化）。
31. **终审的其余发现全修**（R-E-31）：架构文档三处总述句与 §7.3、投递号不是去重键的三处注释与两处文档、配方 curl 缺内容类型、`Apply` 的 rustdoc、概要句的阈值限定、`lingtai local` 的后端形态、三处测试守卫、两个模块文档、升级须知补 `CLAUDE-memory.md`；接收器的可选项取四项（事件种类取信封里签过名的 `kind`、子进程环境也剔除 `LINGTAI_TOKEN`、提示词走 stdin、请求 socket 超时 30 秒）— 都是小改且方向明确 — 错了是零到几行。
32. **改 `confidence` 的 edit 提案恒留人审——只记档不改行为**（R-E-32，§3.6.5 与欠账 9）— 规格 §3.6.5 有意保留提案快照语义，要动判定表与测试，留待信号 — 错了的代价是无判定器部署里 Agent 能把自己记忆的置信度抬高（本人库、版本链可见）。
33. **`seen.add` 先于拉起接受；经显式 ACL 的 Writer 在 REST 提案面得到自动应用只记档**（R-E-33，欠账 10 / 11）— 前者是 §4.3 的既定取舍；后者不扩大权限面（超管显式授权的 Writer 本就能直接改该库内容），直连面有属主门不受影响 — 错了的代价是共享个人库的被授权人能不经本人把条目标成 conflict（版本链可回滚）。
34. **两个文件的行内测试模块拆到独立文件**（`78bb1c94`；R-E-34）— 整文件越过「生产文件 < 2000 行」的上限是本批造成的，生产部分只有 844 / 816 行 — 错了是零。
35. **统一修复简报的三处疏漏按实现者提的最小修法处置**（R-E-35）：配置文档的中文锚点多一个句号（补句号粘连）；自检的慢桩不读 stdin、断言却要它的提示词（慢桩加一行 `cat`）；「非 due 不拉起」的伪造事件 payload 是空对象、按头判与按信封判都卡在缺 `memory_id`，自检锁是空锁（payload 补成 due 的形状）— 简报里新写的断言落笔前没做变异核验 — 错了是零。
36. **自检里「非 due 不拉起」的等待从 0.3 秒加到 1 秒**（`2f1a2e09`；R-E-36）— 桩脚本首次 exec 约 362 毫秒，0.3 秒时直接锁点不着火，回归只被后面的断言间接杀死 — 错了是自检慢 0.7 秒。
37. **`Handler.timeout = 30` 不加锁；三处随动文档补上**（R-E-37）— 一个 socket 超时常量，锁它要挂一个停滞的客户端；升级须知第 (2) 点、记忆规范到期段与 `cli.yml` 的段头各补一句（`e021c2d2`）— 错了是改坏那个数时没人拦。

**评审轨迹**：任务 1：规格 ✅、Important 1（判定失败被静默吞掉——计划原文如此）、Minor 2 → 修复回合 1（`e7c5732b`、`82649635`）→ 定向复审全部落实，Minor 1（两个读失败分支无锁）记欠账。任务 2：规格 ✅、Important 2（两处 rustdoc 4 行——计划原文如此；契约第四个方法的文档漏补而报告写了「已做」）、Minor 1 → 修复回合 1（`aa62d060`）→ 控制者读差异代做复审，另把 `EditProposalRequest` 的入参文档并到 3 行（`6b38b43c`）。任务 3：**Approved**（Minor 2：两处测试注释仍写「24h 缺省窗口」——留到批次末；hook 尾行提示与规格文案不一致——改规格）。任务 4：规格 ✅、质量 **Needs fixes**（Important 2：拉起失败不删含令牌的一次性配置；配方「按投递号去重」不成立。Minor 5）→ 修复回合 1（`8217b6ae`）→ 定向复审 **Approved**（Minor 3：两处控制者直落 `dddea0ee`，一处接受不改）。任务 5：规格 ❌ 一处（API 参考的提案详解块仍是无条件返回语义）、Minor 2（都在简报自己的逐字文本里）→ 控制者直接修（`e0833d43`、`29bc6fc1`）。整分支终审（opus，范围 `13626030..29bc6fc1`，代码面与文档面两个评审包）：**修复后可合并**——Critical 0，代码面没有正确性缺陷；无旁路入口、域门槛与并发、事件恰一次、判定等价、窗口两后端同钳、接收器跨切面与各项约束逐项核实成立；Important 4、Minor 11。→ 一次修复派发（opus，三笔）+ 控制者两笔 → 定向复审：**全部发现已落实，没有新的 Critical / Important**（sonnet，只读；报告里的 cargo 结果按约束当作未核实声明，它在不经 cargo 的面上独立做了两个真变异、终扫重跑、`lingtai doctor` 与两后端装配点的代码核实）；唯一新增是措辞级 Minor——升级须知的英文把 hook 写成了复数，随收口记档改准。

**读数**：

| 门 | 读数 | 测量点 |
|---|---|---|
| 全量门 `scripts/test-all.sh`（基线） | ALL PASS，2319 通过 / 100 个测试目标 / 0 失败 / 0 忽略；736 秒 | `13626030`（合并提交） |
| 全量门（早期） | ALL PASS，2340 通过 / 100 个测试目标 / 0 失败 / 0 忽略；1718 秒 | `29bc6fc1` |
| 全量门（最终） | ALL PASS，2342 通过 / 100 个测试目标 / 0 失败 / 0 忽略；1528 秒（段 1 workspace 1425 秒） | `f5552d67`（代码尖端 `e021c2d2` 之上只有文档提交） |
| 端到端验收 `scripts/accept-m3.sh` | ALL PASS（rc=0；工具链门禁、sqlite 与 PG 两后端核心链、快照 dump→全新库 restore 的灾备冒烟、两后端等价抽检逐字段一致） | `f5552d67` |
| 浏览器级 `scripts/ui-verify.sh` | 不跑：`static/`、Web 路由与鉴权面自合并提交起零改动 | — |
| E1-A（无模型：真 serve + 桩判定器，三变体 × 两面 × 六场景 + 越权） | 共 39 行，与预判矩阵逐格一致、直连与 REST 两面无一处不一致；最终尖端复跑与任务 2 尖端的读数逐格相同（只有越权报错里的记忆 id 不同） | `bin/lingtai-task2-5221ba0e`、`bin/lingtai-final-e021c2d2` |
| E2-A（真判定模型 `glm-5.3-flash`，阈值 0.7，每段 4 次） | 改前 FAIL（高可信三段 12 次里 11 次判定失败，告警 18 行）；任务 2 尖端与最终尖端各 PASS（11 / 11 条通过线）：高可信 12 / 12 达阈并 active、含糊 8 / 8 留审、自相矛盾 4 / 4 留审、提案面应用 / 留审各如预期、应用事件恰 1 条且 actor `auto`、告警 0 行 | `bin/lingtai-pre-13626030`、`bin/lingtai-task2-5221ba0e`、`bin/lingtai-final-e021c2d2` |
| E1-B2（无模型：到期目录） | `lingtai due` 缺省 4 行（最老先，含 25 小时前与 8 天前触发的）、显式 3600 / 86400 秒窗口各 2 行；`--max-lines 2` 在最终尖端是两行 + 尾注「另有 2 条更晚触发的提醒未列出」（改前对照臂没有尾注）；hook 段未截断时 6 行 | `bin/lingtai-task3-6273df2c`、`bin/lingtai-task4-6b2eeaeb`（对照）、`bin/lingtai-final-e021c2d2` |
| E1-B3（无模型：播 34 条到期提醒） | hook 段 33 行 = 标题 + 最老的 30 条 + 尾注「另有 4 条…未列出」+ 尾行提示；`lingtai due --max-lines 30` 的 31 行与之逐字相同；REST 仍返回全部 34 行 | `bin/lingtai-final-e021c2d2` |
| E1-B1（无模型：真 serve 的 webhook → 接收器 → 桩 Agent） | 订阅 201、两次投递各拉起一次、一次性 MCP 配置、残留 0、游标推进，`memory.due` 2 / `webhook.skipped` 0 / `memory.ack` 1；最终尖端另证提示词经 stdin 送达且不进进程参数、子进程环境里没有令牌（改前对照臂：提示词在进程参数里、假令牌进了子进程环境） | `bin/lingtai-task4-6b2eeaeb`（对照）、`bin/lingtai-final-e021c2d2` |
| E2-B（真无头 Agent，端到端） | 修复回合 1 的接收器上两轮 PASS 8 / 8；最终接收器上两轮，按预先定死的通过线判 **FAIL 7 / 8**。协议面两轮全过（六次无头运行都投递到、被拉起、在时限内跑完；该 ack 的四次都 ack、不该 ack 的两次都没 ack；一次性 MCP 配置删净；hook 段只列「需本人」那条）。未过的是「可办」场景的写库子线：第 2 轮 Agent ack 了提醒、但没有另记一条——库里的写事件为 0（不是写失败），收尾文本说明它判断结论已由仍为 active 的提醒行本身保存、不必重复。四次跑完的「可办」运行（修复回合 1 的接收器两轮、最终接收器两轮）三次写、一次没写，判为模型行为的随机性、不是接收器回归；通过线不在看过读数之后改，记为行为观察与行为门设计欠账（§七 13）。费用没有美元读数（代理模型不回 cost）：六次无头运行合计输入 22.3 万、输出 11.7 万 token（含推理）、缓存读 25.1 万 | `bin/lingtai-task4-6b2eeaeb` + `8217b6ae` 的接收器；`bin/lingtai-final-e021c2d2` + 最终接收器 |
| 变异核验（八处，逐个改坏再按原字节还原） | 全杀：去「个人域」条件与去「procedural 豁免」各红 3 条；`JUDGE_MAX_TOKENS` 改回 256、判定失败不落 warn、REST 缺省窗口改回 86400、接收器不剔除令牌、接收器种类改回按请求头、尾注关掉——各红在指名的用例或断言 | `e021c2d2` |
| 终扫（三组窄模式，代码面与现行文档） | 零命中 | `ceb1ec39`、`f5552d67` |
| 测试增减 | 基线 2319 → 早期 2340 → 最终 2342（测试目标 100 个） | 全量门结果行求和 |

全量门的两条 skip-warn（真 rerank 端点、pg_search 缺失分支）与基线相同、与本批无关；最终那一遍 test-all 开头报了两条提示（宿主 load1 高于 4；PG 测试实例上有 1 条外部连接残留），结果仍全绿。对照臂：E1-B1 与 E1-B2 的改前对照臂取自统一修复之前的二进制与接收器——改前提示词在进程参数里、假令牌进了子进程环境、截断没有尾注；同一脚本在最终尖端上逐项翻面，新读数不是空转。E2-B 的读数口径：每次运行的用时取自投递与收尾的时间戳，ack 与写库取自收尾时的 REST 读数与临时库的事件表。

**环境备注**：(1) `[prospective] scan_secs` 被钳到下限 30 秒——行为门播种到期行后要等 30–50 秒目录里才出现。(2) `GET /api/events` 是游标读、不按 kind 过滤；按 kind 查事件走 `GET /api/audit?kind=<逗号列表>`。`/api/due`、`/api/memories` 成功时返回裸数组，`/api/index` 的体不是 JSON。(3) 本机资源饥饿时无头 Agent 会挂住不产出（交换区 33.3G / 34.8G、`fseventsd` 常驻 10.9G、负载一度到 17；同一窗口一个审查子代理 16 次工具调用跑了 58 分钟）——这是给无头 Agent 加运行时限（R-E-16）与给门脚本加场景硬时限的直接原因；占用大头不是本批起的进程。(4) `claude -p` 不带提示词参数时从 stdin 读提示词（单点探针：回「收到」，1 轮、5.1 秒、0.0126 美元）。(5) 仓内从此有一条依赖 PATH 上有 `python3` 的 cargo 测试（`due_wake_receiver_selftest_passes`）：缺席时跳过自检、静态守卫照跑，调起失败即红。(6) 真 `claude -p` 的缺省模型是本机代理上的 `glm-5.4`，判定器走 `glm-5.3-flash`；E2-B 单场景无头运行 0.1–0.3 美元，投递 11–40 秒、收尾 33–258 秒。

**顺带发现（批前已有，本批没修或只顺手修）**：

- `crates/lingtai-mcp/src/lib.rs` 里 `propose_edit_as` 的契约文档 8 行，还带着「批 11 起」「spec §5.2」这类过程词——超出「rustdoc ≤ 3 行、不写里程碑编号与流程词汇」的约定；本批只在里头拼了一句自动审语义，留给注释巡检。
- `cli.yml` 的 `doctor.hook_drift` / `doctor.spool` / `doctor.spool_unreadable` 三个键落在 session flush 的段头下——段头错位批前就有；本批只给自己新加的两个 `due.*` 键补了段头。
- `docs/recipes/handoff-im-webhook.md` 的 curl 缺内容类型（照抄回 415）——与新配方同款旧病，随统一修复一并修了（`b9fad283`）。
- 服务端 `webhook_sched.rs` 的模块注释曾把投递 ULID 写成「接收方对账去重」，规格 §4.3 初稿沿用了它——投递端每次尝试都新铸投递号，这行注释不成立，已随统一修复改准（A2）。

**停在合并确认点**（沿批 D 的做法）：分支尖端是 `e021c2d2` 之上的两笔文档提交——`f5552d67`（规格与计划回写：§2.1 / §3.6 / §4 / §5 / §六 / §七 的订正与实施计划的同步）与其后的收口记档（只动文档：本节、§七 的欠账 13、头部的状态行、`docs/specs/README.md` 与总账的状态行、`docs/testing*.md` 的全量标准校准句、升级须知英文里的一个词、实施计划末尾的索引段）。不合并、不推送，等用户发话。合并时的随动：顺序 B → C → D → E（后一批叠在前一批上）；`docs/milestones*.md` 两语补行；合并点全量门。升级提醒四点：(1) 已装的 hook 与 `CLAUDE-memory.md` 副本都要重跑 `lingtai install claude-code`；(2) 无鉴权部署的个人库提案从此自动应用；(3) `lingtai due` / `GET /api/due` 不再限 24 小时，`lingtai due` 截断时多一行尾注；(4) 思考模型做判定器会让每次带判定的写入多出数秒与几百个输出 token——求快换非思考模型。批 C、批 D 的升级提醒见各自 spec 的记档。
