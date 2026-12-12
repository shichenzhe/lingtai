# M72：webhook 事件回放（M64 余递延）设计 spec

- **日期**：2026-11-28；**领取**：M64 §8 余递延「事件回放」（监督会话；禁用通知外发递延——灵台无邮件/IM 通道且 webhook.disabled 审计已在）
- **基点**：main f686b20；**量级**：小（一端点+门+校验+测试）
- **业界参照**：GitHub "Redeliver"（重发既有投递——需投递记录表，M64 未存递延）；本形态取**游标回拨**（新订阅/故障后补历史——复用既有调度器零新投递逻辑）

## §0 裁定表（R-M72-N）

| # | 裁定 | 依据/成本 |
|---|---|---|
| R-M72-1 | `POST /api/webhooks/{id}/replay`，body `{after?: String}`——`after` = events 表既有 ULID（回拨到该事件**之后**重投）；**缺省 = 回拨到最早（全量回放）**；`after` 不存在（events 查无）→ 400 | 游标回拨复用调度器（set_webhook_cursor 一调用）；ULID 单调时序（R-M64-8 红利）天然可比 |
| R-M72-2 | 禁用订阅拒绝 replay（409 + 错误体言明先 PATCH enabled=true）；管理门沿 webhooks.rs 既有（超管）；404 语义沿既有面 | 禁用态回放与死信裁定矛盾 |
| R-M72-3 | 重投即 at-least-once 重复（接收方按 `X-Lingtai-Delivery`/`X-Lingtai-Event` 去重——M64 信封既有头，文档言明）；回放同样吃退避/死信（M69 语义全继承） | 零新投递语义 |
| R-M72-4 | 计数滚动：路由 47→48（`/api/webhooks/{id}/replay`）；api.md 双语补行；since=RFC3339 时间形态递延（客户端可自行换算 ULID） | 递延面记档 |

## §1 问题
新订阅游标初值 = 建订阅时刻（M64），此前的历史事件不可达；故障窗口漏投无法补。需要管理面回放。

## §2 方案
- webhooks.rs 加第五路由 `post(replay)`：门/404 沿既有 → enabled 校验（禁用 409）→ `after` 校验（缺省 ""；存在性经 `list_events_since`/既有 events 查验——ULID 存在性最简判法：`get` 单事件方法若有则用，否则 list_events_since(after,1) 非空即可判「after 存在或 after 之后有事件」——**实现按实况择最小**，语义=非法 after 400）→ `set_webhook_cursor(id, after)` → 200 `{replayed_from: after, note: "调度器下个 tick 起补投"}`。
- 审计：`webhook.replayed` 事件（payload: webhook_id/url/after）——沿 M64 审计族。
- 文档：api.md/api.zh-CN.md `/api/webhooks` 段补 replay 行（双语）。

## §3 测试
1. `after` 缺省回拨最早 → 下一 tick 补投历史（假端点收满）。
2. 指定 `after` → 只补其后。
3. 非法 after（不存在 ULID）400；禁用订阅 409；非管理门 403（沿既有门测试形态）。
4. 审计 `webhook.replayed` payload 断言。

## §4 不做
单事件 redeliver（需投递记录表——递延）；since=RFC3339；CLI 面；迁移零新增；MCP 零变化。
