# handoff webhook → 飞书/Slack IM 卡片配方（M103 · R4-E3）

配方针向：订阅 lingtai webhook 事件流，消费端验签后转发飞书/Slack IM 卡片。
零 lingtai 新代码——消费现行投递协议（[docs/api.md](../api.md) §1.9 webhooks）。

## 1. 协议事实（现行，本配方只消费）

- 订阅：`POST /api/webhooks`（super admin）——`url` + `secret`（HMAC 共享
  密钥；显式给出时至少 16 字符否则 400，省略则服务端生成——201 响应里
  全量返回且仅此一次可见，之后的列表/更新只回尾 4 位）+ kinds 过滤
  （省略/空数组 = 订阅全部事件）；投递指针可 `/replay` 回卷；
- 投递：POST JSON envelope `{id, kind, actor, payload, at}` + 三头
  `x-lingtai-event` / `x-lingtai-delivery` / `x-lingtai-signature: sha256=<hex>`
  （HMAC-SHA256(secret, raw body)，手写 ipad/opad 标准实现）；单次投递
  10s 超时，HTTP 2xx = 成功；非 2xx / 超时 = 失败，按指数退避重试，单事件
  累计至多 `max_attempts` 次（缺省 5，耗尽落 `webhook.skipped` 并跳过该
  条），重试期间该订阅的后续事件排队不投（保序）；
- 语义：at-least-once + 指针推进（filtered kinds 亦推进）——接收端按
  envelope `id`（`x-lingtai-delivery` 头区分重投）幂等去重；kinds 每条
  精确匹配，`<prefix>.*` 形为前缀通配（前缀之后必须是点——`memories.*` 不吃
  `memories2.x`；点后任意后缀，含多层点）。

## 2. 接收器（stdlib-only 单文件 Python）

```python
#!/usr/bin/env python3
"""lingtai webhook 接收器：验签 → 飞书/Slack 卡片转发。
仅标准库（http.server / hmac / json）——零第三方依赖可审计。
用法：LINGTAI_WEBHOOK_SECRET=<secret> LINGTAI_IM=<feishu|slack>
      LINGTAI_IM_URL=< Incoming Webhook 地址 > python3 lingtai-im-relay.py
"""
import hmac, hashlib, json, os
from http.server import HTTPServer, BaseHTTPRequestHandler
from urllib.request import Request, urlopen

SECRET = os.environ["LINGTAI_WEBHOOK_SECRET"].encode()
IM = os.environ["LINGTAI_IM"]          # feishu | slack
IM_URL = os.environ["LINGTAI_IM_URL"]

def verify(sig: str, body: bytes) -> bool:
    want = "sha256=" + hmac.new(SECRET, body, hashlib.sha256).hexdigest()
    return hmac.compare_digest(sig, want)          # 恒时比较防时序侧信道

def to_feishu(ev: dict) -> dict:
    pl = ev.get("payload") or {}
    mid = pl.get("memory_id") or pl.get("target_id") or "-"
    return {"msg_type": "interactive", "card": {"header": {"title": {
        "tag": "plain_text", "content": f"lingtai {ev.get('kind', '?')}"},
        "template": "blue"},
        "elements": [{"tag": "div", "text": {"tag": "lark_md",
        "content": f"**memory**: `{mid}`\nactor: {ev.get('actor', '-')}"}}]}}

def to_slack(ev: dict) -> dict:
    pl = ev.get("payload") or {}
    mid = pl.get("memory_id") or pl.get("target_id") or "-"
    return {"text": f"lingtai *{ev.get('kind', '?')}* — `{mid}` "
                    f"(actor: {ev.get('actor', '-')})"}

class H(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        sig = self.headers.get("x-lingtai-signature", "")
        if not verify(sig, body):
            self.send_response(401); self.end_headers(); return
        ev = json.loads(body)
        payload = to_feishu(ev) if IM == "feishu" else to_slack(ev)
        req = Request(IM_URL, data=json.dumps(payload).encode(),
                      headers={"Content-Type": "application/json"})
        urlopen(req, timeout=10)
        self.send_response(204); self.end_headers()
    def log_message(self, *a): pass                # 静默默认 stderr 噪声

HTTPServer(("127.0.0.1", 9091), H).serve_forever()
```

## 3. 挂到 lingtai

```bash
LINGTAI_WEBHOOK_SECRET=<订阅时下发的 secret> \
LINGTAI_IM=feishu LINGTAI_IM_URL=https://open.feishu.cn/open-apis/bot/v2/hook/<token> \
python3 lingtai-im-relay.py   # 监听 127.0.0.1:9091
# 订阅（super admin token；secret 显式给出须 ≥16 字符，省略则由服务端
# 生成并在 201 响应里返回这一次）：
curl -X POST http://<host>:8420/api/webhooks -H "Authorization: Bearer <token>" -H "content-type: application/json" \
  -d '{"url":"http://127.0.0.1:9091/hook","secret":"<secret>","kinds":["memories.approved","memories.invalidated"]}'
```

## 边界注记

- 接收器与 lingtai 同机时 url 用 `127.0.0.1`；跨机部署接收器须挂 TLS 反代
  （secret 只防伪造不防窃听——body 明文含 memory_id 级元数据，不含正文）；
- at-least-once：envelope `id` 幂等（IM 端天然合并刷屏，无需复杂去重）；
- 样例只转发 `memories.approved` / `memories.invalidated` 两 kinds——
  全量白名单见 [docs/api.md](../api.md) §1.9；重放历史经 `/api/webhooks/{id}/replay`。
