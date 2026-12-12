# M52 在线反馈信号（检索质量闭环采集 + 使用分析下钻）

> 状态：设计档（2026-11-26 领取竞品差距清单 GAP-3；裁定沿清单落点线索 + 业界成熟方案，按监督会话执行原则「不逐项请示、先确认无坑再动」自裁，全部裁定记录于 §0。已实施（分支 m52-feedback-signals，2026-11-26））。
> 动机：业界反馈参与排序与 decay 是共识（Mem0 feedback 机制）；灵台检索质量闭环零用户信号——decay/merge/upgrade 全靠离线 heuristics，记忆质量演进开环。v1 只做**采集 + 下钻**（自有数据护栏），消费侧（decay 权重联动）二期。

## 0. 范围与裁定

| 裁定 | 内容 | 否决项 |
|---|---|---|
| **R-M52-1 信号=events 行** | kind 常量 `memory.feedback`，payload `{memory_id, signal, query?}`（query 可选透传检索上下文）；events 表 additive 零迁移——与 M50（users 表 v16）零撞面；写入走既有 `append_event` 管线 | 独立 feedback 表（迁移面 + 与审计流两张皮）；memories 行加计数列（写放大 + 与事件溯源哲学冲突） |
| **R-M52-2 二元信号** | `signal ∈ "adopted" \| "rejected"`（对齐清单「采纳/无用打分」的极简形态） | 打分制（1-5）/权重值（消费侧定型前预设刻度是猜）；零命中 query 信号（递延） |
| **R-M52-3 REST 采集端点** | `POST /api/feedback` body `{memory_id, signal, query?}`——memory 缺失 404；**门 = Reader-on-scope**（能读即可评：反馈是信号不是内容写；不做可见性校验会让越权探测 memory_id 存在性）→ `append_event`（actor=guard 身份，缺失回落 `x-lingtai-actor`）→ 200 `{"recorded": true}`；**非幂等**（信号流天然可重复，重发如实计票） | Writer 门（agent 只持 reader 也该能反馈）；去重/幂等键（丢重放信号价值） |
| **R-M52-4 MCP 第八件套** | `mem_feedback {memory_id, signal, query?}` additive 工具（M51 先例：新工具名不违 wire 冻结）；返回 `"ok"`（mem_capture 同款极简）；direct 面 owner 自查门（personal 异主拒，镜像 M51）；rest 面中继 POST /api/feedback | mem_search 返回带 feedback 回执键（读工具掺写副作用）；REST-only（agent 是最高频反馈源，够不着采集面等于没做） |
| **R-M52-5 下钻端点** | `GET /api/feedback/summary?scope=&since=&until=&limit=` → `{total, adopted, rejected, memories: [{memory_id, title?, scope, adopted, rejected, last_signal_at}]}`（排序：**净负优先**——`rejected − adopted` 差值降序，最需治理的记忆排前，同差按 last_signal_at 降序）；聚合 = 既有 kind 查询口（`list_events_by_kind`）拉取 + 内存 per-memory 聚合（at 窗过滤）；**`/api/stats` dream 段五键冻结不动**（新端点独立）；scope 过滤按记忆行 scope 前缀匹配（聚合时对记忆行回查） | SQL GROUP BY payload（超量级二期优化）；改 /api/stats 加键（冻结断言）；绝对值排序（强正反馈会挤掉问题记忆的头部位） |
| **R-M52-6 UI 后置** | v1 REST-only；`/feedback` 零 JS 页与 UI 视图递延 | 顺手做 UI（YAGNI——REST 面先验证信号价值） |
| **R-M52-7 消费侧递延** | dream decay/merge 读反馈权重的消费接口**本期不做**——spec 记占位：decay 输入面现吃 `last_accessed_at`/`confidence`，二期加 `feedback_net = adopted − rejected` 衰减因子；递延清单在 §6 | 本期联动（采集零数据时联动无意义，先攒数） |
| **R-M52-8 门与身份** | actor 随面（沿 R-M51-7 口径）：direct 恒 `"agent"`、REST = guard 身份 `human:<user>` 回落 `x-lingtai-actor`；审计 payload 只含 memory_id/signal/query 不含正文 | — |

**非目标（v1 明确不做）**：decay/merge 权重联动、零命中 query 信号、打分制、UI 页、feedback 删除/更正端点（信号流不更正——误发靠对冲信号抵消）、匿名化/聚合隐私面（自托管单租户语义）。

## 1. 信号模型

```
events 行：
  kind  = "memory.feedback"
  actor = "agent"（direct 面） | "human:<user>"（rest 面，无鉴权回落 x-lingtai-actor 值）
  payload = {"memory_id": "<ulid>", "signal": "adopted"|"rejected", "query": "<原查询，可选>"}
  at   = append_event 既有墙钟
```

- kind 常量收口 core 单点（`EVENT_MEMORY_FEEDBACK`，M51 四审计常量同位置续）。
- 归档/冲突/提案行均可被反馈（反馈针对检索呈现物——`mem_search` 只回 active，但 `graph_hits` 含 conflict 判断面；REST 门按条目可见性判，不按 status 判）。

## 2. REST 面（37→39 路由）

| 端点 | 门 | 语义 |
|---|---|---|
| `POST /api/feedback` | Reader-on-条目scope（沿既有 guard.denied(Role::Reader) 门序：get→404→reader 403） | `{memory_id, signal, query?}`；signal 非法枚举 → CoreError::Invalid → 400；缺 memory_id/signal（serde 层）→ 400；成功 200 `{"recorded": true}` |
| `GET /api/feedback/summary` | 超管/无鉴权全量；普通用户按行级 ScopeView 过滤记忆行（复用 §4.2 谓词先例——聚合只统计可见记忆） | 查询参数 `scope?`（前缀过滤）/`since?`/`until?`（RFC3339 闭区间，TimeRange 既有）/`limit?`（per-memory 截断，缺省 50 上限 500）；响应 §0 R-5 形态 |

- 拉取口径：`list_events_by_kind("memory.feedback", FETCH_CAP)`——FETCH_CAP=10000 常量（量级护栏）；at 窗过滤在内存；per-memory 聚合后按排序截断 limit。
- scope/可见性过滤：聚合出的 memory_id 集合经 `memories_by_ids` 回查（既有 M23 口）取 scope/title，再按 scope 前缀 + ScopeView 过滤后计票（不可见记忆的信号不计入——防侧信道）。

## 3. MCP 面（七件套→八件套，additive）

```jsonc
// mem_feedback 入参
{ "memory_id": "...", "signal": "adopted"|"rejected", "query"?: "..." }
// 返回 "ok"
```

- `MemoryBackend` trait +1 方法 `feedback(&self, req: FeedbackRequest) -> anyhow::Result<()>`：
  - **DirectBackend**：目标 `lt.get(memory_id)`——缺失 → `Invalid("memory <id> not found")`（invalid_params）；owner 自查门（personal:* owner 段 ≠ self.owner → 拒；team/project 放行）；`lt.feedback(...)`（门面，下）。
  - **RestBackend**：中继 POST /api/feedback（沿 M51 转发模式）。
- `MemServer` +1 `#[tool] mem_feedback`；instructions 同步八件套口径；既有七工具字节不动。

## 4. core 门面

- `Lingtai::feedback(&self, memory_id: &str, signal: &str, query: Option<&str>, actor: &str) -> Result<()>`：
  1. signal 枚举校验（`"adopted"|"rejected"`，否 → `CoreError::Invalid`）；
  2. `get_memory_quiet(memory_id)` 缺失 → NotFound（调用面 REST 已先 404，此处兜底）；
  3. `append_event(EVENT_MEMORY_FEEDBACK, actor, payload)`（失败如实 Err——采集失败应可见，与 M51 审计 warn-not-fail 不同：反馈是本操作主目的，非旁路安全网）；
  4. 返回 Ok(())。
- 常量：`pub const EVENT_MEMORY_FEEDBACK: &str = "memory.feedback";`（M51 四常量旁续）。

## 5. 零漂移与已知边界

- 既有七工具 wire、37 路由行为、`/api/stats` 五键、检索/decay/merge 全部不动；既有测试 + accept-m3 照绿是门槛。
- 已知边界（如实记）：① FETCH_CAP=10000 内拉全量内存聚合——超量级（万级以上反馈事件）时旧信号出窗截断，SQL GROUP BY 二期；② 反馈不去重不更正（误发靠对冲）；③ summary 的 scope 过滤按记忆行回查（记忆被物理删除后其历史信号从聚合消失——memories 行不物理删除的既有语义下无实害）；④ query 明文落 payload（自托管审计流同表——与 transcripts 明文同边界）。

## 6. 测试计划

| 层 | 用例 |
|---|---|
| core 门面 | 枚举校验（非法 signal 400 形态）/缺目标 NotFound/事件落库形态（kind+payload 四键+actor）双后端等价 |
| REST | 200 recorded / 缺 memory 404 / 非枚举 400 / reader 门 403（受限用户）/ 无鉴权回落 x-lingtai-actor / summary 聚合正确性（多记忆多信号计票+排序+窗过滤+scope 过滤+limit 截断+可见性过滤不计入） |
| MCP | mem_feedback wire 往返（ok）/ signal 枚举错误路径 / direct owner 门三态 / rest 中继（wiremock 锁 URL/方法/体）/ tools/list 八件 / smoke_stdio |
| 回归 | test-all rc=0 + accept-m3 照绿 |

## 7. 文档滚动

docs/api.md（39 路由 + 两新端点小节 + MCP 八件套表）；docs/architecture.md（L3 行八件套 + 反馈信号流一段）；CLAUDE.md（lingtai-mcp 行）；docs/integrations.md（记忆规范补 mem_feedback 用法——agent 判断采纳/无用即报）；docs/testing.md（等价矩阵补反馈族）；backlog 回标（已落）。

## 8. 递延清单

decay/merge 反馈权重联动（`feedback_net` 衰减因子接口占位）；零命中 query 信号；打分制；`/feedback` UI 页；SQL 聚合与时间窗索引；feedback 事件保留策略（TTL 归档）。
