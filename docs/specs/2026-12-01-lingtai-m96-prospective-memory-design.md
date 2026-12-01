# M96：prospective memory（到期触发记忆）设计 spec

> 2026-12-01。round3 backlog A2。用户裁定：消费面=事件面+hooks 同期；形态=方案 A
> （trigger_at 列 + 独立扫描循环 + 事件落档 + hooks 第三段注入）。
> 冲突时以本文为准的实现裁决记 SDD 账本。

## 一、背景与动机

- **品类真空**：Mem0/Zep/Supermemory 全是回顾性记忆（答「过去发生了什么」），无 reminder 面
  （round3 调研 `trigger_at`/remind 全生态零命中）；完整形态只在个人 agent 品类 talorys。
- **灵台底座全在**：events additive 流（M30）/webhook 拉取游标投递（M64/M72）/M95 订阅通知/
  审批面（pending→active）。
- **与 TTL 的镜像语义**：`expires_at`（M85）到点=消失（负向生命周期）；
  `trigger_at` 到点=浮现（正向提醒）——补全时间维度的另一半。
- **使用闭环**：Agent 调 mem_add 存「12 月 5 号和小王复盘」挂 `trigger_at`；到期 serve 落
  `memory.due` 事件；下次 Agent 会话启动（SessionStart hook）看到「今日到期」——从被动
  应答变主动接续。

## 二、数据模型（v23）

- `memories` 表加两列（双后端等价迁移 v22→v23）：
  - `trigger_at TEXT NULL` — RFC3339 UTC；None = 普通记忆（零漂移）。
  - `fired_at TEXT NULL` — 触发记账；None = 未触发。**一次性语义的去重键**。
- 部分索引（沿 M85 `has_ttl` 部分索引门先例）：
  `CREATE INDEX idx_memories_due ON memories(trigger_at) WHERE trigger_at IS NOT NULL AND fired_at IS NULL`。
- `NewMemory` / `MemoryDto` 加 `Option<String>` 字段（wire additive，缺省 None）。

## 三、写入面

- REST `POST /api/memories`：additive 可选键 `trigger_at`（RFC3339 校验，格式错 400；
  **不校验「必须未来」**——过去时间合法 = 立即触发，是特性不是错误）。
- MCP `mem_add`：additive 可选键 `trigger_at`（MCP wire 稳定契约允许 additive 键）。
- 治理门：REST 落 pending——**pending 行不触发**（扫描条件含 status=active）；审批通过即入
  扫描面。dream 四管道直 active 的行同理。
- export/import：`trigger_at`/`fired_at` 进导出闭环（沿 M85 TTL 口径——导出含、导入还原）。
- 编辑面（mem_edit/`PATCH`）：允许改 `trigger_at`；改后 `fired_at` 重置为 None（新触发周期）。

## 四、调度面（serve 扫描循环）

- 独立 tokio 任务，间隔 `[prospective] scan_secs` **缺省 60，0 = 关**。
  缺省开的依据：无 trigger 行时零事件零可观测行为（事实零漂移），且「写入即生效」符合
  产品直觉（存了 trigger 无需再开配置）；dream 调度器缺省开是先例。
  `config.example.toml` 只注释形态（零生效键冻结）。
- 扫描（走部分索引）：`trigger_at <= now AND fired_at IS NULL AND status = 'active'`。
- fire 动作（单事务）：置 `fired_at = now` + INSERT events 行。**行本体不动**（不删除、
  不降级、检索面照常可检索）。
- 一次性：`fired_at` 非空不再触发。

## 五、事件面

- `kind = "memory.due"`（`Event.kind` 是自由字符串，零枚举改动）。
- payload 契约：`{memory_id, body, trigger_at, scope}`（webhook/listen 消费面要 body 呈现）。
- **安全面**：GET `/api/events` 的 M95 kind 白名单+payload 投影——`memory.due` 入白名单但
  payload 投影只放 `memory_id`/`trigger_at`（**不带 body**——events 路由是
  skills 订阅面，正文经 MCP `mem_get` 按需取，沿 M95 跨租户泄露教训）。
- webhook 拉取游标投递自动获得（events 同流，含完整 payload——webhook 是租户自配的
  出站面，与 events 路由的只读投影面不同信任级，沿 M64 口径）。

## 六、消费面

- CLI：`lingtai index --due [--due-window-secs N]`（直连 backend，沿 `--skills` 范式）——
  `list_due`：`fired_at IS NOT NULL AND fired_at > now - window`（缺省窗口 24h），
  渲染目录原文：`lingtai-<id>：<body 首行>（due <trigger_at>）`；空结果零输出。
- hooks：`session-start.sh` 在 skill 目录段后追加第三段（有 due 才输出）：
  `【LingTai 到期提醒】以下是已触发待处理的事项（过去 24h）：` + 目录 +
  `处理时可用 mem_get 取全文；完成后该条自动随窗口过期。`
- MCP：不加新工具（行本体经 `mem_search` 可检索；通知走事件流）。
- 消费确认面：**递延**——窗口自然过期即「消费」，不做已读标记（YAGNI）。

## 七、明确递延（本期不做）

- NL 提取：dream encode 自动从会话识别「周五要做 X」挂 trigger——写入端是 Agent 本身
  （调 mem_add 自己填结构化键，CLAUDE-memory.md 规范引导）。
- cron 重复提醒（一次性先行）。
- `/api/stats` prospective 段（事件流即观测面；有需要再加）。
- due 行检索面加权/置顶（检索面零改动——排序面「加信号」六连负的家族战绩）。

## 八、冻结契约触碰面

- MCP wire：additive 可选键（契约允许）。
- `/api/stats` dream 段五键：不触碰。
- `config.example.toml`：只注释。
- 零漂移：不写 trigger_at 的既有行为逐字节不变；缺省扫描循环无行零事件。

## 九、验收口径（TDD）

1. 迁移等价：sqlite/pg v22→v23（列存在/索引在场/旧行两字段 NULL）。
2. 写入：格式错 400；缺省 None；MCP additive wire。
3. 触发门：active-only（pending 不触发）；一次性（fired_at 去重）；过去时间立即触发。
4. 零漂移：无 trigger 行 = 零事件零行为（全量既有测试不改照绿）。
5. 事务性：fire = fired_at+events 单事务（中断不半触发）。
6. export/import 闭环（含 fired_at 状态）。
7. `index --due` 渲染 + 窗口过滤 + 空零输出。
8. hooks 脚本冒烟（有/无 due 两形态）。
9. events 路由白名单投影（memory.due 进、body 不出）。
