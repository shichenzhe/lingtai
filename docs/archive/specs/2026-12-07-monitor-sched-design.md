# monitor 调度器设计（dream 产出遥测门，SPC 收窄版）

> 2026-12-07 批次 spec。来源：跨域借鉴待办第 1 项（docs/archive/specs/2026-12-07-cross-domain-borrowing-backlog.md §三）。
> 裁决链与实现进度见 `.superpowers/sdd/2026-12-07-monitor-sched/`。

## 一、背景与目标

M106 教训（docs/archive/specs/2026-12-07-30day-retrospective.md §二）：encode 行为断裂
（有输入零产出）四门全绿直进 main，merge + eval 复跑后才暴露。四门验组装正确，
不验产出有效——缺一道**产出遥测门**。

目标：纯消费 events 表的 `dream.encode` 事件，两固定阈值规则评估，
越界落 `monitor.alert` 告警事件 + warn 日志。**A 桶裁决铁则：单 EWMA +
固定阈值，无自动调参、无多变量控制图**（复杂异常检测 → 告警疲劳，
业界 AIOps 退潮教训）。

## 二、事实基线（落笔前已核码）

| 断言 | 证据 |
|---|---|
| encode 事件载荷键 owner/transcripts_scanned/memories_created/skipped_llm_error/skipped_dup | crates/lingtai-dream/src/encode.rs:861-879 |
| M106 签名 = scanned>0 && created==0 && llm_error==0（LLM「成功」返回空产出） | 复盘档 §二 + encode 空输出视作成功推水位 |
| 事件读口 `list_events_by_kind(kind, limit)` 返回完整 Event 行，序 at DESC id ASC | lingtai-store/src/backend/trait_def.rs:775 |
| event id 单调（monotonic_event_ulid：字典序 = 插入序） | sqlite/events.rs append_event 注释 |
| 事件写单点 `Lingtai::append_event` | lingtai-memory/src/facade.rs:327 |
| webhook 扇出 kind_matches 容未知 kind（空订阅 = 全部） | server/src/webhook_sched.rs:306-315 |
| 调度器骨架 + 最小样例 | server/src/sched.rs；due_sched.rs |
| 浮点键启动校验先例 | config.rs `validate_dream_promote_floats` |

## 三、设计

### 规则

- **Rule A 零产出（per-owner，行为有效性面）**：按 owner 最近连续
  `zero_rounds`（缺省 2）轮满足 `transcripts_scanned>0 && memories_created==0
  && skipped_dup<transcripts_scanned`（全 dup 轮为良性重复捕获，排除）→ 告警。
  阈值与 24h 冷却是误报阀门（良性空产出：纯工具噪声会话）。
- **Rule B 单 EWMA（全局，LLM 端健康面）**：每 encode 事件比率 =
  `skipped_llm_error / transcripts_scanned`，最近 20 条（ oldest→newest 折叠，
  α 缺省 0.3）EWMA > `error_ratio_max`（缺省 0.8）且样本 ≥3 → 告警。

### 告警出口

`append_event(kind="monitor.alert", actor="monitor")`，payload 带
rule/owner(A)/rounds(A)/读数 或 value/threshold/window/alpha(B)；
tracing warn 一行。同 `(rule, owner)`（B 用 `*`）冷却 `cooldown_hours`
（缺省 24；进程内存 HashMap，重启重置 = 至多重复一条，记档接受）。
**稳态安静**：无越界零事件零日志（due/retention 同口径）。
webhook 订阅方（空 kinds 或 `monitor.*`）自动收到，扇出面零改动。

### 配置 `[monitor]`（整段可缺省 = 缺省开）

| 键 | 缺省 | 语义 |
|---|---|---|
| enabled | true | false = 不 spawn |
| scan_secs | 600 | 评估间隔；钳 ≥60；0 = 显式关 |
| zero_rounds | 2 | Rule A 连续轮阈值 |
| ewma_alpha | 0.3 | Rule B 平滑系数；(0,1] 启动校验 |
| error_ratio_max | 0.8 | Rule B 上限；[0,1] 启动校验 |
| cooldown_hours | 24 | 同键告警冷却 |

NaN/±inf 启动校验拒（`validate_monitor_floats`，dream 浮点键同形态）。

### 装配

- 新文件 `crates/lingtai-server/src/monitor_sched.rs`（sched.rs 骨架第六件，
  due_sched 同形态）；run.rs 调度器持有者块 spawn。
- 事件常量 `EVENT_MONITOR_ALERT` 落 lingtai-memory/src/events.rs（消费单点
  入口约定）；`EVENT_DREAM_ENCODE` 沿 lingtai-dream 现有常量。
- **顺序免疫**：契约序 at DESC id ASC 在 at 平局时组内旧→新，「最近」语义
  会倒置；客户端按 id 重排 desc（id 单调 = 插入序）。

## 四、非目标（本批不做）

store 契约/schema/stats 五键/locales/UI 零改动（monitor.alert 经 events_tail
天然可见）；不做 CUSUM/自动阈值；不做 stats additive 段；不进 dream 轮内联
（dream 挂掉时监控才要报警，内联 = 同归于尽）。

## 五、测试与验收

- 纯函数单测：零产出判定四分支（含全 dup 排除）、streak 归零（最新轮有产出
  即断）、EWMA 手算值与 20 条窗截断、冷却 ready/stamp、间隔钳 ≥60。
- 集成测试（sqlite）：合成 encode 事件 → `monitor_round` → 断言告警落表/
  冷却去重/良性轮不告警/EWMA 触发；`MonitorCfg` 缺省解析与浮点校验拒。
- 门禁：`cargo test -p lingtai-server` + clippy + fmt（本批零 store 行为
  变更，双后端矩阵不新增臂）。

## 六、变更记档

- 2026-12-07：初版（对话设计批准：两规则 + 固定阈值缺省值 + spec/SDD 流程）。
- 2026-12-07：落地终态（裁决链 R-1..R-6 与门禁读数见
  `.superpowers/sdd/2026-12-07-monitor-sched/progress.md`；server 568 测试
  全绿 + clippy/fmt 干净；全量 test-all 待用户裁决跑次）。
