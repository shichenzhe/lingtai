# M64 Webhook 事件外发设计（T-3）

2026-11-27。用户三裁定（AskUserQuestion）：**拉取游标调度器**（零侵入、崩溃安全）+ **REST 动态管理面**（订阅进表不进配置）+ **周期重投 N 轮跳过**（at-least-once 简化版）。短设计用户批准开工。

## 1. 数据面（v19，表 18）

```sql
CREATE TABLE IF NOT EXISTS webhooks (
  id                TEXT PRIMARY KEY,      -- ULID
  url               TEXT NOT NULL,
  secret            TEXT NOT NULL,         -- 明文存（须送达接收方验签，非凭证哈希形态）
  kinds             TEXT NOT NULL,         -- JSON 数组串（pg 侧 JSONB）；空数组 = 订阅全部
  enabled           /* INTEGER / BOOLEAN */ NOT NULL DEFAULT 1,
  last_delivered_id TEXT NOT NULL DEFAULT '',
  created_at        /* TEXT / TIMESTAMPTZ */ NOT NULL
);
```

- 游标初值：create 时 = `SELECT id FROM events ORDER BY id DESC LIMIT 1`（无历史则 ''）——**新订阅从创建时刻起**，不回放历史。
- `list_events_since(after_id, limit)`：`WHERE id > after_id ORDER BY id ASC LIMIT n`——ULID 时间有序走 PK 索引，免新索引。同毫秒乱序可忽略（M1 起 id 即 ULID）。

## 2. core 新面（StoreBackend 六方法）

`create_webhook(url, secret, kinds: Vec<String>)` / `list_webhooks()` / `update_webhook(id, url?, kinds?, enabled?)` / `delete_webhook(id) -> bool` / `set_webhook_cursor(id, last_delivered_id)` / `list_events_since(after_id, limit) -> Vec<Event>`。`WebhookRecord { id, url, secret, kinds: Vec<String>, enabled, last_delivered_id, created_at }`（backend.rs）。

## 3. 管理面（REST +4 路由，45→49；门沿 users 族 `user_management_denied`）

- `POST /api/webhooks {url, kinds?, secret?}` → 201 全字段（secret 唯一一次可见）；url 须 http(s)；secret 缺省 32 字节 CSPRNG hex（`generate_user_token` 同款）；audit `webhook.created`（payload 不含 secret）。
- `GET /api/webhooks` → 列表 secret 脱敏（`secret_tail` 尾 4 位，R-M15-1 同精神）。
- `PATCH /api/webhooks/{id} {url?, kinds?, enabled?}` → 200 / 404；audit `webhook.updated`。
- `DELETE /api/webhooks/{id}` → 204 / 404；audit `webhook.deleted`。

## 4. 投递面（webhook_sched，runs_schedulers 门内，REST 建订阅即刻生效）

- tick：`list_webhooks()` → enabled → 每 sub `list_events_since(cursor, batch)` → kinds 匹配（空=全部；`prefix.*` 通配 + 精确）→ 逐条 POST。
- Envelope = Event 全字段 JSON；头 `X-Lingtai-Event` / `X-Lingtai-Delivery`(投递 ULID) / `X-Lingtai-Signature: sha256=<hmac_sha256_hex(secret, body)>` / `User-Agent: lingtai-webhook`。
- HMAC-SHA256 **手写**（ipad/opad 块 64，R-M8-2 不引依赖同精神；RFC 4231 向量锁）。
- 成功 = HTTP 2xx；超时 10s；**外部端点保留系统代理**（http.rs 划界）；serve reqwest dev-dep 提级生产。
- 失败：attempts 记 dream_state kv `webhook:att:{sub}:{event}`（+1）；< max_attempts → 游标停（**保序头阻塞**，该订阅本 tick 后续不投）；≥ max_attempts（缺省 5）→ 记 `webhook.skipped` 事件（webhook_id/url/event_id/kind/attempts）+ 删 kv + 游标推进过该条。
- 成功批末一次 `set_webhook_cursor`（最后成功 event id）。
- 稳态安静：零事件零投递不落 events（ingest 同口径）；零订阅 tick 首查即短路。

## 5. 配置（[webhook] 段，调度参数非订阅数据）

`WebhookCfg { interval_secs: 10, batch: 100, max_attempts: 5 }`（serde(default)+Default；interval 钳 ≥1）。落点：config.server.example.toml 生效段 + config.example.toml 注释示例（冻结契约合规路径——本地 example 生效键五键锁不动）。

## 6. 裁决链

- **R-M64-1** 拉取游标调度器（用户裁定）：不动 append_event 写点，崩溃安全（游标+attempts 全持久），延迟 = interval 秒级可接受。
- **R-M64-2** REST 动态管理面（用户裁定）：订阅进表动态增删即刻生效；Web UI 管理页递延（curl 够用，backlog 记）。
- **R-M64-3** 周期重投 + N 轮跳过（用户裁定）：at-least-once；毒丸不卡（跳过可观测）；指数退避递延（v1 周期等距）。
- **R-M64-4** secret 明文入库：与 token_hash 不同语义——secret 是**须送达接收方**的共享密钥（哈希即无法投递），管理面脱敏出门。库文件/PG 访问即服务沦陷面，secret 非增量风险。
- **R-M64-5** 保序头阻塞：乱序投递（并行）递延；游标语义干净（一条推进线）。
- **R-M64-6** HMAC 手写不引依赖；User-Agent/投递 ULID 头供接收方对账去重。
- **R-M64-7** 调度器恒 spawn（订阅动态，无配置开关）；零订阅 tick 短路——零漂移（不写库不落事件）。

## 7. 测试计划

core 双后端等价：v19 迁移（升级 + DROP 自愈）/ CRUD 六方法 / list_events_since 序与排他。serve：REST 四路由（门/校验/脱敏/audit）；wiremock 投递全套（HMAC 重算验证 / kinds 过滤 / 游标推进 / attempts 重投 / 跳过事件 / 头阻塞保序）；冻结面照绿（example 锁 / stats 五键）。

## 8. 递延（记 backlog）

Web UI 管理页；指数退避；乱序并行投递；订阅级死信禁用；事件回放（历史补投）。
