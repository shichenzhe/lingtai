# M69：webhook 指数退避 + 死信自动禁用 设计 spec

- **日期**：2026-11-27
- **领取**：M64 递延项（§8 清单中「指数退避 + 订阅级死信禁用」可靠性对）；监督会话自领
- **基点**：main 9da929f
- **量级**：中小（kv 两键 + 调度决策 + 禁用流 + 配置两键 + 测试）
- **业界参照**：Stripe（指数退避+自动禁用邮件）/ GitHub webhooks（连续失败自动禁用）——阈值与封顶取保守惯例

## §0 裁定表（R-M69-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M69-1 | **指数退避**：投递失败时写 dream_state kv `webhook:next:{sub}:{event}` = now + min(base * 2^(attempts-1), cap)；tick 扫到事件且 next > now → 本 tick 跳过（**游标仍停——保序头阻塞不变**）；`base = backoff_base_secs`（缺省 10，钳 ≥1）/`cap = backoff_cap_secs`（缺省 3600）；成功/跳过（≥max）时删 next 键 | 等距重投改指数——接收方喘息；kv 持久崩溃安全（沿 R-M64-1）；旧数据/键缺席 → 立即可试（零漂移兼容） |
| R-M69-2 | **死信自动禁用**：dream_state kv `webhook:dead:{sub}` 计连续 skip（每次 ≥max_attempts 跳过 +1；**任一成功投递清零**）；≥ `disable_after_skips`（缺省 3；**0 = 关自动禁用**）→ 订阅 `enabled=false` + 审计事件 `webhook.disabled`（payload: webhook_id/url/consecutive_skips/threshold）+ 删 dead 键 | Stripe/GitHub 惯例；禁用可观测可恢复（PATCH enabled=true 重启即清零重新计数） |
| R-M69-3 | **不动**：游标语义/保序/跳过流程（webhook.skipped）/HMAC/信封/管理 REST 面——全部沿 M64 现状 | 最小增量；R-M64-5/7 冻结面不碰 |
| R-M69-4 | 配置 additive：`[webhook] backoff_base_secs`/`backoff_cap_secs`/`disable_after_skips` 三键（serde(default)+Default；server example 生效段+本地 example 注释沿 M64 五键先例） | 缺省即启用退避与禁用（安全默认——业界标准形态）；旧配置兼容（serde default） |
| R-M69-5 | 递延：乱序并行投递、事件回放、Web UI 管理页、禁用通知外发（邮件/IM）——维持 M64 §8 清单余项 | 本期只收可靠性对 |

## §1 问题

M64 等距重投（每 tick 10s 一发）对持续故障端点是轰炸（5 次 40s 内打完）；且死订阅（URL 永久失效）永远半死不活——每事件烧满 5 次尝试后 skip，下一事件再来，无自动止损。

## §2 方案

### 调度决策变化（webhook_sched tick 内）

```
对每 sub 每事件（kinds 匹配后）：
  next = get kv webhook:next:{sub}:{event}
  if next 在场 && next > now → 本 tick 跳过该事件（游标停，不加 attempts）→ 继续同 sub 后续？否——保序：停
  尝试投递：
    成功 → 删 att/next 两键 + dead 清零 + （批末）游标推进
    失败 → attempts+1
      < max → 写 next = now + backoff(attempts)（游标停）
      ≥ max → webhook.skipped 事件 + dead+1
        dead ≥ threshold(>0) → enabled=false + webhook.disabled 事件 + 删 dead/att/next + （游标推进过该条——sub 已禁用，下 tick 不再扫）
```

退避函数：`backoff(a) = min(base * 2^(a-1), cap)`（a=attempts 新值；1→base, 2→2b, 3→4b…）。

### 改动面

| 文件 | 改动 |
|---|---|
| `crates/lingtai-serve/src/webhook_sched.rs`（M64 实现落点——以实况为准） | 调度决策（next 判定/退避写/成功清零/死信禁用流） |
| `crates/lingtai-core`（dream_state kv 读写既有门面复用） | 无新方法（kv 键名约定在 sched 侧） |
| `WebhookCfg` + 两 example + configuration 文档 | 三配置键 |
| 测试 | 见 §3 |

## §3 测试设计

1. **退避节奏**（sched 测试，沿 M64 webhook_sched.rs 测试形态+可注入时钟若在）：失败后第二 tick 不重试（next 在场）、next 过期后重试、成功清 next、attempts 与 next 独立（attempts 不因跳 tick 增长）。
2. **退避曲线**：base/cap 钳制断言（2^n 封顶 3600）。
3. **死信禁用**：连续 skip 达阈值 → enabled=false + webhook.disabled 事件 payload 断言 + dead 键清理；中间任一成功 → 清零；`disable_after_skips=0` → 永不禁用；PATCH enabled=true 重启后重新计数。
4. **零漂移**：既有 webhook 测试不改照绿（缺省参数下行为变化仅退避节奏——**注意**：缺省即启用退避，既有等距重投断言若假设「失败后下一 tick 即重试」会红——此类断言属行为契约变更面，允许**随裁定更新断言**（R-M69-1 缺省启用是刻意行为升级），账本记列。

## §4 边界与不做

R-M69-3/5 全不做；迁移零新增（kv 复用 dream_state）；REST/MCP/CLI 计数零变化。

## §5 风险

| 风险 | 处置 |
|---|---|
| 缺省启用退避改变 M64 既有测试预期 | §3.4 言明属裁定内行为升级；断言更新列账本 |
| kv 键累积（next 键残留） | 成功/skip/禁用三路径均删；与 att 键同生命周期 |
| 指数溢出（attempts 大） | 2^(a-1) 用 saturating_mul/checked——cap 前封顶 |
