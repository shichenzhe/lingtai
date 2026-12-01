# M96：prospective memory（到期触发记忆）设计 spec

> 2026-12-01。round3 backlog A2。用户裁定：消费面=事件面+hooks 同期；形态=方案 A
> （trigger_at 列 + 独立扫描循环 + 事件落档 + hooks 第三段注入）；
> NL 提取/stats/消费确认面入本期（2026-12-01 二次裁定），仅 cron 递延。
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
- **NL 提取（encode 管道，主动性内生）**：encode pass 的 prompt 增加一类产物——会话中
  表达的**将来要做的事/约定/计划**（「周五记得和小王复盘」）输出记忆行 + `trigger_at`
  绝对时间。时间锚：prompt 注入「今天是 YYYY-MM-DD 周X」（写入时一次性锚定，不涉检索
  语义——比 M60 查询侧解析简）；增补段对锚的指引措辞按**位置中立**口径为「依据
  『今天是』锚换算」（T6 审查裁定①记档：实际拼接形态是末位锚——基础段+\n+增补段+
  锚末行，锚是 system prompt 末行、紧邻 user 位；task-6 brief 增补段原文「依据上面的
  『今天是』锚」与末位锚字面不符，为 brief 内部不一致，实现常量
  `ENCODE_PROSPECTIVE_ADDENDUM` 按裁定逐字不回改）；**fail-open**：相对时间判不出
  绝对值时不挂 trigger，只存记忆正文（宁可漏提醒不可错日期）。encode 管道直
  active——产物自动进扫描面（dream 四管道的既有信任级）。
  已知边界（T6 审查 F-2 记档）：今日锚取 UTC（全系统时间纪律——trigger_at 恒 UTC Z
  存储，无 per-user 时区）；UTC+8 用户本地 00:00–08:00 时段的 encode 轮锚到前一日，
  「明天」类约定经锚换算可能偏移一天——产物是格式合法但偏移的 RFC3339，fail-open
  （只拦不可解析形态）拦不住。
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
  `list_due`：`fired_at IS NOT NULL AND fired_at > now - window AND trigger_at IS NOT NULL`
  （缺省窗口 24h；**已 ack 的行自动出局**——见下），渲染目录原文：
  `lingtai-<id>：<body 首行>（due <trigger_at>）`；空结果零输出。
- hooks：`session-start.sh` 在 skill 目录段后追加第三段（有 due 才输出）：
  `【LingTai 到期提醒】以下是已触发待处理的事项（过去 24h）：` + 目录 +
  `处理时可用 mem_get 取全文；完成后调用 mem_ack 摘除提醒。`
- **消费确认面（ack）**：REST `POST /api/memories/{id}/ack` + MCP `mem_ack`
  （十件套→十一件套）。语义：置 `trigger_at = NULL AND fired_at = NULL`——「这件事
  处理完了」，行本体保留（普通记忆化，可检索，不再提醒）。不加第三列：ack 即两字段
  归零，`index --due` 的查询条件天然排除。events 落 `memory.ack`（kind additive，
  payload `{memory_id}`——观测闭环：due→ack 成对可查）。**幂等**：对无 trigger 的行
  ack 是 no-op 200（不报错——重复 ack/迟到 ack 都安全）。
- MCP：通知走事件流；`mem_ack` 之外不加工具。
- ack 的鉴权/ACL：与 status 面（`POST /{id}/status`）同门——owner/超管（非 owner 403）。

## 七、stats 观测面

- `/api/stats` 顶层加 `prospective` 段（两键，不触碰 dream 五键冻结）：
  `pending`（挂账未触发：`trigger_at IS NOT NULL AND fired_at IS NULL`）+
  `fired_24h`（24h 窗口内已触发未 ack）。排障定位：「配了没反应」第一眼区分
  没进扫描面（pending 不动）还是 fire 了没消费（fired_24h 有数）。

## 八、明确递延（本期不做）

- cron 重复提醒（一次性先行；周期性事项是日历的领域）。
- due 行检索面加权/置顶（检索面零改动——排序面「加信号」六连负的家族战绩）。

## 九、冻结契约触碰面

- MCP wire：additive 可选键 + 新工具 `mem_ack`（M92 加 skill_list/skill_read 先例）。
- `/api/stats`：dream 段五键不触碰；顶层新段 `prospective`（additive）。
- `config.example.toml`：只注释。
- 零漂移：不写 trigger_at 的既有行为逐字节不变；缺省扫描循环无行零事件。

## 十、验收口径（TDD）

1. 迁移等价：sqlite/pg v22→v23（列存在/索引在场/旧行两字段 NULL）。
2. 写入：格式错 400；缺省 None；MCP additive wire。
3. 触发门：active-only（pending 不触发）；一次性（fired_at 去重）；过去时间立即触发。
4. 零漂移：无 trigger 行 = 零事件零行为（全量既有测试不改照绿）。
5. 事务性：fire = fired_at+events 单事务（中断不半触发）。
6. export/import 闭环（含 fired_at 状态）。
7. `index --due` 渲染 + 窗口过滤 + 空零输出。
8. hooks 脚本冒烟（有/无 due 两形态）。
9. events 路由白名单投影（memory.due/memory.ack 进、body 不出）。
10. NL 提取：encode prompt 带 prospective 类与时间锚；相对时间 fail-open（判不出
    绝对值不挂 trigger）；encode 产物直 active 进扫描面。
11. ack：两字段归零语义；`index --due` 出局；幂等 no-op；owner 门（非 owner 403）；
    `memory.ack` 事件落档；MCP `mem_ack` wire（direct+rest 两形态）。
12. stats：`prospective` 两键计数正确；dream 五键不动。
