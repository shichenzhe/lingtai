# M51 Agent 自编辑记忆（MCP 七件套：mem_edit / mem_deprecate 过门禁提案）

> 状态：设计档（2026-11-26 领取竞品差距清单 GAP-2；裁定沿清单落点线索 + 业界成熟方案，按监督会话执行原则「不逐项请示、先确认无坑再动」自裁，全部裁定记录于 §0，可回溯推翻）。已实施（分支 m51-agent-self-edit，2026-11-26）。
> 动机：业界自编辑记忆已成共识能力（Claude memory tool 六命令 / Letta self-editing / mem0 MCP update-delete）；灵台 MCP 面 add-only——Agent 只能堆积不能整理，记忆质量演进缺 Agent 视角信号。灵台差异点 = 自编辑**过门禁**（提案 → 人审 → 生效），别家无等价物。

## 0. 范围与裁定

| 裁定 | 内容 | 否决项 |
|---|---|---|
| **R-M51-1 提案行模型** | mem_edit/mem_deprecate **不改目标行**——创建独立 pending 提案行（全内容快照），目标行评审期照常检索服务（pending 不进检索是既有不变量，提案行自身同样不可检索，天然成立） | 「原行改写 + 置 pending」——检索服务中断（active 记忆评审期消失）；驳回语义扭曲（应回滚旧内容而非归档整条，人工两步易错） |
| **R-M51-2 指针族第五/六前缀** | 提案行 sources 携 `lt:edit:<目标id>` / `lt:deprecate:<目标id>`——沿 `lt:promote:`/`lt:generalize:` 联结先例；`memory_pointer_id`/`has_drilldown_pointer` 扩族；mem_source 对提案行回溯即得目标原件（provenance 免费获得） | 控制流 tag（kind 判定双事实源）；schema 加列（迁移面） |
| **R-M51-3 批准流单点收口** | 人批 pending→active 时 core 门面 `set_status` 检测提案行 → `store.apply_memory_proposal` **单事务** apply（目标行快照+改写 / 置 conflict + 提案行归档）后返回目标行；**驳回（→archived）零特判天然正确**（提案行归档、目标不动）。REST 与 UI 两路同经门面——人类评审面**零新增** | 独立 approve 端点（人类要区分两种批准按钮）；set_status handler 内联 apply（UI 路径漏掉） |
| **R-M51-4 deprecate 落 conflict** | 批准语义「过时勿信但可追溯」——与 Rewrite 软失效置 conflict 同款先例；archived 语义留给驳回 + rollback 面 | 批准落 archived（复活走 rollback 过重，且丢「可追溯失效」语义） |
| **R-M51-5 单开提案** | 每目标同时至多一条 open（status=pending）提案，edit/deprecate 不分——「一条一条过」评审纪律；并发双提案由 store 单事务校验原子拒后者 | 多开提案并行评审（陈旧全量快照互相覆盖、评审负担） |
| **R-M51-6 零 schema 迁移** | 提案行 = 既有 memories 表、指针 = sources 列、conflict = 既有状态——不动 schema，与 M50 的 v16 users 表迁移零撞车（并行线安全） | 提案独立表 / 目标行加 proposed_* 列 |
| **R-M51-7 门与身份** | direct 面：`personal:*` 目标 owner 段须等于配置 owner（镜像 mem_source T2 自查门），team/project 放行（trusted-operator 教义）；rest 面：新端点走既有 Writer-on-scope 守卫；**裁决权不变** = 按条目 scope Admin（M9-T3）；提案 actor 随面：direct 恒 `"agent"`（R-M18-1 actor 位不动），rest 面 = guard 身份 `human:<user>`（token 即人的身份，agent 经 local gateway 是人的委托——审计口径诚实于传输身份）；apply 版本链 actor = 裁决人 `human:<user>` | 提案 actor 全面恒 agent（rest 面无法区分真人脚本与 gateway 委托，不如如实记传输身份）；direct 面加 HTTP 式 ACL（该面无 AuthContext 是既有现状） |
| **R-M51-8 v1 范围收口** | mem_edit 可改 body/title/tags/confidence（对齐 REST PATCH 四字段）；type 不可改（递延）；目标 status 限 active（pending/conflict/archived 拒）；reason：仅 mem_deprecate 必填（提案 body 兼审计 payload）——mem_edit 无独立 reason 落点（audit reason 用面缺省常量，沿 T6-M3 实义默认口径） | mem_edit 改 type（身份漂移）；提案作用于非 active 行（pending 行已在评审、conflict 行归 dream audit pass 管） |

**非目标（v1 明确不做）**：提案自动过期归档、批量提案、提案间合并/diff 视图（UI 增强）、MCP 面提案状态专查工具（mem_get 提案行 id 已可得 status）、GAP-3 反馈信号联动、edit 提案部分字段 diff 应用（提案恒全量快照）。

## 1. 提案行形态

提案 = 一条普通记忆行，kind 由 sources 指针前缀唯一判定：

| | edit 提案 | deprecate 提案 |
|---|---|---|
| type | 继承目标 | `feedback`（元提案非内容工件） |
| scope | 继承目标 | 继承目标 |
| title | 继承目标（未传时） | `deprecation proposal: <目标title或id>`（合成一行人读标签） |
| body | 提案全文（必传，validate 同 NewMemory：非空、semantic/procedural ≥10 字符） | reason 全文（必填必传） |
| tags / confidence | 未传字段继承目标现值（对齐 PATCH merge 语义）；tags/confidence 均可覆盖 | `[]` / `0.5` |
| status | `pending` | `pending` |
| sources | `["lt:edit:<目标id>"]` | `["lt:deprecate:<目标id>"]` |

- 提案行创建即落 pending → 进 UI/REST 既有 pending 评审队列，不可检索（Active 过滤既有）。
- mem_get/mem_source 对提案行照常可用：agent 可回查提案 status 跟踪审批结果；mem_source(proposal_id) 经新前缀回溯目标原件。
- 目标行全程零改动直至批准。

## 2. store 层（StoreBackend +3 方法，双后端等价）

```rust
/// 提案内容字段（全 Option；至少一项 Some 由 store 校验）。
pub struct ProposalPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub tags: Option<Vec<String>>,
    pub confidence: Option<f64>,
}

/// 提案创建是纯 INSERT（无版本快照）——无 actor/reason 落点，
/// 审计事件在 core 门面（§3）补记。
async fn propose_memory_edit(&self, target_id: &str, patch: &ProposalPatch) -> anyhow::Result<Memory>;

async fn propose_memory_deprecation(&self, target_id: &str, reason: &str) -> anyhow::Result<Memory>;

async fn apply_memory_proposal(&self, proposal_id: &str,
    actor: &str, reason: &str) -> anyhow::Result<Memory>;       // 返回更新后的目标行
```

**propose_\* 语义**（单事务）：
1. `get_memory_quiet(target_id)`——缺 → `NotFound`；
2. 校验：目标 status ≠ Active → `IllegalTransition`（archived 沿 set_status 守卫同族 422 语义）；目标 sources 含 `lt:edit:`/`lt:deprecate:` → `Invalid`（提案不可嵌套提案）；
3. 合并校验：patch 全 None → `Invalid`（至少一项内容字段）；patch 合并到目标现值（未传字段继承——对齐 PATCH merge 语义）成提案 `NewMemory` → `NewMemory::validate`（body 非空、scope 形态、confidence 域、semantic/procedural ≥10 字符）；
4. 单开提案检查：`json_each(sources)` 精确查询 open 提案（存储先例 sqlite.rs:2564/2580；PG jsonb 对应实现）——命中 → `Invalid("an open proposal already exists for <id>")`；
5. 组装提案行（§1 表）插入，返回。

**apply_memory_proposal 语义**（单事务，版本链账目完整）：
1. 读提案行——缺 → `NotFound`；status ≠ Pending → `IllegalTransition`；
2. sources 前缀解析 kind 与 target_id（无指针或双前缀脏数据 → `IllegalTransition`，防御口径）；
3. 读目标行——缺 → `NotFound`；archived → `IllegalTransition`（提案行不动，评审人可见后自行驳回）；
4. kind=edit：目标行先快照入版本链（version_no 递增），再 update 全内容字段（archived 条件守卫下沉 WHERE 原子判定，沿 update_memory 既有语义）；reason = 调用方传参（门面传 `reasons::EDIT_PROPOSAL_APPLY`）；
5. kind=deprecate：目标行先快照，再置 `conflict` + modified_at（沿 set_status 既有语义）；reason = `reasons::DEPRECATE_PROPOSAL_APPLY`；
6. 提案行置 archived（先快照后改，快照 actor = 裁决人、reason = `"proposal applied"`）；
7. 返回更新后的目标行。

**reasons.rs 登记**（沿 M4-C2 收口惯例）：
- `EDIT_PROPOSAL_APPLY: &str = "edit proposal apply"` —— `edit` 前缀 → `is_edit_reason` = true（内容编辑类，UI 矛盾原因展示正确跳过）；
- `DEPRECATE_PROPOSAL_APPLY: &str = "deprecate proposal apply"` —— 非 edit/watch 前缀 → 非编辑类（状态翻转语义，UI 照常展示）；
- 常量测试 `constants_match_wire_literals` 扩两行。

## 3. core 门面（Lingtai）

- `Lingtai::propose_edit(target_id, &ProposalPatch, actor, reason)` / `Lingtai::propose_deprecate(target_id, reason, actor)`：调 store propose_* + 审计事件（§3.1）；审计写失败仅 warn 不炸响应（提案已持久，如实返回；失败可 grep 计数）。
- **`Lingtai::set_status` 头部分支（批准流单点，R-M51-3）**：`get_memory_quiet(id)` → 若 pending 且 sources 含提案前缀且 target == Active → `apply_memory_proposal(id, actor, reason)`（签名/返回类型不变——返回目标行，REST/UI 调用方零改动无感）；否则走既有 `store.set_status`。pending→conflict/archived 等非批准转换对提案行走既有路径（合法转换照旧）。
- **重嵌（R-M2-7 对称落点）**：apply 分支若为 edit kind，成功后内联 `embed_memory(目标id)`，失败仅 warn（vector 行 stale 至下次 backfill，沿 add/PATCH 同款铁则）；deprecate 置 conflict 不重嵌（内容未变）。人类经 UI/REST 批准同过此门面——重嵌覆盖两路。

### 3.1 审计事件（events 表 additive，kind 常量收口 core 单点）

| kind | 时机 | payload |
|---|---|---|
| `memory.edit_proposed` | propose_edit 成功 | `{proposal_id, target_id, actor, reason?}` |
| `memory.deprecate_proposed` | propose_deprecate 成功 | `{proposal_id, target_id, actor, reason}` |
| `memory.edit_applied` | apply kind=edit 成功 | `{proposal_id, target_id, actor}` |
| `memory.deprecate_applied` | apply kind=deprecate 成功 | `{proposal_id, target_id, actor}` |

payload 只含 id/身份/reason，不含记忆正文（沿「审计 payload 只含 username」最小化惯例）。驳回不落事件（提案行版本链快照已含 actor/reason，不双记）。

## 4. MCP 面（五件套 → 七件套，additive）

### 4.1 wire（新工具名属 additive 面，MCP wire 冻结不违）

```jsonc
// mem_edit 入参：至少一项内容字段，否则 invalid_params
//（edit 提案的「理由」即提案内容本身，无独立 reason 落点——审计 reason 用面缺省常量）
{ "id": "...", "body"?: "...", "title"?: "...", "tags"?: [...], "confidence"?: 0.0-1.0 }
// mem_deprecate 入参：reason 必填（即提案行 body，同时进审计 payload）
{ "id": "...", "reason": "..." }
// 两工具返回：提案行 MemoryDto（status=pending，sources 携新前缀指针）
```

- `MemServer` +2 `#[tool]` 方法（`mem_edit`/`mem_deprecate`），入参 struct `MemEditParams`/`MemDeprecateParams`（wire 参数名即契约，`type` 保留字先例照旧）；outputSchema 由 rmcp 自动生成（既有机制）；`instructions` 字符串同步七件套口径。
- 既有五工具 wire 字节不动。

### 4.2 MemoryBackend trait +2 方法，双形态实现

```rust
async fn propose_edit(&self, target_id: &str, patch: ProposalPatch) -> anyhow::Result<MemoryDto>;
async fn propose_deprecate(&self, target_id: &str, reason: &str) -> anyhow::Result<MemoryDto>;
```

（`ProposalPatch` 即 §2 store 层类型，core 定义、mcp 复用——不另造第二形态。）

- **DirectBackend**：owner 自查门（`personal:*` 目标 owner 段 ≠ self.owner → `CoreError::Invalid("memory <id> is outside operator scope")`，err_data 映射 invalid_params——对 agent 是参数选择问题；目标缺 id → `Invalid("memory <id> not found")` 同映射）；team/project 放行；过门后调 `lt.propose_edit`/`lt.propose_deprecate`（actor 恒 `"agent"`，audit reason：edit 用缺省 `"edit proposal via MCP"`、deprecate 即入参 reason）。
- **RestBackend**：纯中继 `POST /api/memories/{id}/edit-proposal` / `/deprecate-proposal`（沿 add 的转发模式：join URL → POST JSON → 非 2xx bail 消息带 status+body → 解码 MemoryDto）。

### 4.3 指针族扩族（lingtai-mcp/src/lib.rs）

- `memory_pointer_id`：三前缀族（`lt:e:`/`lt:promote:`/`lt:generalize:`）扩至五族（+`lt:edit:`/`lt:deprecate:`）；空 id 残形/近前缀 typo → None 既有口径逐族照测。
- `has_drilldown_pointer`：任一新前缀在场 → true（`sources_readable` 提示与 mem_source 回溯范围同判定，既有不变量）。
- mem_source 聚合对新前缀按 kind=memory entry 回表（archived 亦可——R-M34-2 既有口径），提案→目标 provenance 链路免费成立。

## 5. REST 面（35 → 37 路由）

| 端点 | 门 | 语义 |
|---|---|---|
| `POST /api/memories/{id}/edit-proposal` | Writer-on-目标scope（沿 PATCH get→denied 顺序） | body `{body?, title?, tags?, confidence?}`（至少一项内容字段）→ `lt.propose_edit` → 200 提案 Dto |
| `POST /api/memories/{id}/deprecate-proposal` | 同上 | body `{reason}`（必填）→ `lt.propose_deprecate` → 200 提案 Dto |

- actor = `guard.actor()`，缺失回落 `x-lingtai-actor` 头（沿 PATCH 既有）；reason 缺省 `"edit proposal via REST"` / `"deprecation proposal via REST"`。
- 错误映射照 serve 既有 `error_response` 映射表实况（api.rs:202-206）：NotFound→404、IllegalTransition→422、Invalid→400。
- 批准/驳回**不加新端点**：既有 `POST /api/memories/{id}/status`（Admin 门不变）与 UI 状态按钮经门面分支自动获得 apply 语义。

## 6. 零漂移与已知边界

- 既有五 MCP 工具 wire、35 路由行为、`/api/stats` 五键冻结、检索/decay/merge/upgrade/promote/entity/rewrite 联动**全部不动**；全部既有测试 + `scripts/accept-m3.sh` 不改照绿是门槛。
- Rewrite 软失效联动只碰 `lt:t:` 指针源记忆——提案行无 `lt:t:`，天然不受波及。
- dream 十 pass 只吃 active——提案行对 decay/merge/entity 的可见性与一切 pending 行同既有口径，零特判。
- 已知边界（如实记）：① direct 面 team/project 目标提案放行（trusted-operator 教义，批准门在 Admin）；② 长期 pending 提案滞留评审队列（人可驳回清队，无自动过期）；③ rest 面 local gateway 场景提案 actor 记 `human:<token-user>`（token 即委托人身份——R-M51-7 裁定的审计口径，direct/rest 两面对称成立）。

## 7. 测试计划

| 层 | 用例 |
|---|---|
| store 等价（sqlite inline + pg 真库） | propose 校验矩阵（缺目标 404 / 非 active 422 / 提案嵌套 422 / 单开互斥 422 / 成功形态逐字段）；apply edit（版本链 +1、内容落、提案归档快照）/ apply deprecate（置 conflict）/ 驳回零副作用；目标 archived 双拒（propose/apply）；并发双提案原子拒后者 |
| reasons | 新常量 wire 字面量 + `is_edit_reason` 判定两向 |
| 门面 | set_status 分支路由三态（提案+active→apply / 提案+archived→plain / 非提案→plain）；审计事件四 kind 落库与 payload 形态；edit apply 触发 embed、deprecate 不触发 |
| MCP | direct owner 门（personal 异主拒 / team 放行 / personal 本主放行）；`memory_pointer_id`/`has_drilldown_pointer` 五族扩测（含 typo/空 id 残形）；direct/rest 同 schema（既有同构测试家族扩两工具）；tools/list 七件；smoke_stdio 两新工具 wire 形态 |
| REST | Writer 门 403 / 缺 id 404 / 单开 422；`POST status` 批准→apply 端到端（返回目标行）、驳回→目标不动；UI `ui_set_status` 批准同径 |
| 回归 | test-all.sh 全量（四段 rc=0）+ accept-m3 照绿 |

## 8. 文档滚动

docs/api.md（37 路由 + MCP 七件套表 + 两新端点）；docs/architecture.md（L3 行七件套、指针族六前缀、提案流一段）；CLAUDE.md（lingtai-mcp 行）；docs/integrations.md（Claude Code 记忆规范补两工具用法）；docs/testing.md（等价矩阵补提案族）；竞品清单 GAP-2 回标（已落）。frozen-contracts.md 不触及（无冻结条款涉入）。

## 9. 递延清单

mem_edit 改 type；提案自动过期；批量提案；提案 diff UI 视图；MCP 提案状态专查工具；GAP-3 反馈信号与提案采纳率联动；edit 提案字段级 diff 应用。
