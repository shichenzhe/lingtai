# 到期提醒 webhook → 无头 Agent 处理配方

配方针向：订阅 lingtai 的 `memory.due` 事件流，接收端验签、去重后拉起
`claude -p` 无头 Agent 处理到期提醒并按结果 ack。零 lingtai 新代码——
只消费现行投递协议（[docs/api.zh-CN.md](../api.zh-CN.md) §1.9 webhooks）。

## 1. 协议事实（现行，本配方只消费）

- 订阅：`POST /api/webhooks {url, kinds?, secret?}`（仅超管）——显式给出
  secret 须 ≥16 字符，省略则服务端生成 32 字节 hex，且仅在 201 响应中
  全量出现**一次**（之后的列表/更新只回尾 4 位）；kinds 条目是事件 kind 或 `prefix.*` 通配；
- 投递：每个事件一次 `POST <url>`，带 JSON 信封 `{id, kind, actor,
  payload, at}` 与头 `x-lingtai-event`（kind）/ `x-lingtai-delivery`
  （每次投递尝试新铸一枚——重试会换号，不能当去重键）/
  `x-lingtai-signature: sha256=<HMAC-SHA256(secret, 原始请求体)>`；
  任一 2xx 即成功，单次超时 10s；at-least-once——非 2xx / 超时按
  指数退避重试（单订阅队头阻塞保序），重试耗尽落一条
  `webhook.skipped` 事件并跳过，连续跳过达阈值会自动禁用订阅；
- `memory.due` 事件：serve 的到期扫描调度器在 `trigger_at` 到点的
  active 行上落档——payload 形状 `{memory_id, body, trigger_at, scope}`，
  actor 恒为系统常量 `prospective`。

## 2. 挂到 lingtai

```bash
curl -X POST http://127.0.0.1:8420/api/webhooks \
  -H "Authorization: Bearer <超管 token>" \
  -H "content-type: application/json" \
  -d '{"url":"http://127.0.0.1:9092/","kinds":["memory.due"]}'
# 201 响应里的 secret 全量仅此一次可见——当场保存，它就是接收器的
# LINGTAI_WEBHOOK_SECRET
```

投递循环跑在 serve 进程的后台 worker 上：订阅 `url` 由 serve 所在主机
发起连接——serve 在容器或远程主机时，`url` 里的 `127.0.0.1` 指向的是
serve 侧的回环，不是接收器所在的机器。

## 3. 接收器

参考实现：[integrations/reminders/due-wake.py](../../integrations/reminders/due-wake.py)
（仅 Python 标准库的单文件；`python3 integrations/reminders/due-wake.py
--selftest` 可跑内建协议自检）。职责：

- **验签**：`x-lingtai-signature` 恒时比较，缺失/异形/篡改一律 401；事件种类取信封里签过名的 `kind`，不信未签名的请求头；
- **去重**：按信封里的**事件 id** 幂等——投递端重试同一事件时会换新的
  投递号，不变的只有事件 id（状态文件一行一个事件 id，超界自动压缩；
  要让同一事件重跑，删掉状态文件里对应那一行）；
- **快速 204**：验签通过先回包再干活——投递端时限 10s，慢活一律后台；
- **单飞闸**：进程内一次只跑一个无头 Agent；Agent 在跑时到达的第二条
  跳过（提醒留在到期清单，下次会话启动的 hook 仍会列出）；
- **后台无头 Agent**：一次性 MCP 配置写临时目录（0600，进程退出即删，
  拉起失败也删；访问令牌只在配置头里），子进程环境剔除
  `LINGTAI_WEBHOOK_SECRET` 与 `LINGTAI_TOKEN`，提示词经 stdin 传入、不进
  进程参数；超过 `LINGTAI_DUE_TIMEOUT` 结束它的整个
  进程组（提醒留在到期清单）。接收器进程被硬杀（SIGKILL）时，在跑的
  子进程与它的一次性配置会残留到系统清理临时目录。

环境变量（与源文件 docstring 一致）：

| 变量 | 说明 |
|---|---|
| `LINGTAI_WEBHOOK_SECRET` | 订阅的 HMAC 共享密钥（必填，缺省拒启动） |
| `LINGTAI_URL` | serve 基地址（缺省 `http://127.0.0.1:8420`） |
| `LINGTAI_TOKEN` | serve 开鉴权时的访问令牌 |
| `LINGTAI_DUE_STATE` | 去重状态文件（缺省 `~/.lingtai/reminders/seen.jsonl`） |
| `LINGTAI_DUE_LOG` | 无头 Agent 的输出日志（缺省 `~/.lingtai/reminders/agent.log`） |
| `LINGTAI_CLAUDE_BIN` | 无头 Agent 可执行文件（缺省 `claude`） |
| `LINGTAI_CLAUDE_MODEL` | 传给无头 Agent 的 `--model`（缺省不传） |
| `LINGTAI_DUE_ALLOWED_TOOLS` | 逗号分隔的工具白名单（缺省 = 记忆库六件） |
| `LINGTAI_DUE_PORT` | 监听端口（缺省 9092，只绑 127.0.0.1） |
| `LINGTAI_DUE_TIMEOUT` | 无头 Agent 运行时限（秒；缺省 600，0 = 不限） |

```bash
LINGTAI_WEBHOOK_SECRET=<订阅时下发的 secret> \
LINGTAI_URL=http://127.0.0.1:8420 LINGTAI_TOKEN=<访问令牌> \
python3 integrations/reminders/due-wake.py   # 监听 127.0.0.1:9092
```

## 4. 无头 Agent 做什么

提示词给三步：读全文（`memory_get`，必要时 `memory_search` 找相关
记忆）→ 在记忆库范围内能办的就办（`memory_add` 补充记录、
`memory_edit` / `memory_deprecate` 修正或弃用相关记忆）→ 办成了、或
确认提醒的事已过时不再适用，才 `reminder_ack` 摘除。需要用户本人
动手的（开会、联系某人、线下事项）**不 ack**——它会留在到期清单，
用户下次开会话时看得到。

工具白名单缺省是记忆库六件（`memory_get` / `memory_search` /
`memory_add` / `memory_edit` / `memory_deprecate` / `reminder_ack`，
经 `--strict-mcp-config` + `--tools ""` 不带任何本机工具）。要放宽经
`LINGTAI_DUE_ALLOWED_TOOLS` 逗号列出；提醒正文是用户此前写入的
**数据**，放宽白名单等于让数据触发有副作用的动作——慎重。

## 5. 验证

```bash
curl http://127.0.0.1:9092/healthz    # 回 ok
```

一条提醒到期后：看 `~/.lingtai/reminders/agent.log`（无头 Agent 的
完整输出）；`GET /api/audit?kind=memory.ack` 出现对应事件（按 kind
查事件走审计接口——`/api/events` 是游标读、不按 kind 过滤）；
`lingtai due` 不再列出该条。

## 6. 故障排查

- **401**：接收器的 `LINGTAI_WEBHOOK_SECRET` 与订阅不一致，或中间层
  （反代等）改写了请求体——签名对的是原始字节；
- **204 但 Agent 没动**：看 `~/.lingtai/reminders/agent.log`；`claude`
  不在 PATH 时设 `LINGTAI_CLAUDE_BIN` 指到可执行文件。拉起本身失败
  （可执行文件路径错等）的报错在接收器自己的 stderr，不在 agent.log；
- **agent timeout**：无头 Agent 超过 `LINGTAI_DUE_TIMEOUT` 被结束——
  模型慢或工具调用多时调大它；提醒仍在到期清单，下次会话启动会再列出；
- **提醒一直在到期清单**：需要用户本人办的事不 ack 属预期；Agent
  在跑时到达的第二条被跳过，下次会话启动的 hook 仍会列出。
