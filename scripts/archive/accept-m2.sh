#!/usr/bin/env bash
#〔R-SCRPT-2 2026-11-25 用户裁定二轮精简：归档至 scripts/archive/（cargo e2e 覆盖充分面退出日常验证，内容零改动仅 cd 基准上移；复跑直接 bash 本路径）〕
# LingTai M2 验收：对应 spec §10 M2 标准（Task 11）。
# 四段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
#   1) T+1 管道      python3 假 LLM stub（R-M2-13）+ dream 调度（schedule_secs=1）：
#                    capture 一条 transcript → ≥2 轮调度后提炼为 active episodic
#                    （M30 自动批准生效，spec §B1），
#                    GET /api/memories?type=episodic&status=active 含 stub 固定 title
#                    且 sources 有 lt:t: 指针；events 含 memories.approved（M30）
#   2) 审核闭环      REST POST /status 造 conflict → /review 矛盾段含 →
#                    UI 表单 POST /ui/.../status 裁决 → 详情页 active
#                    （M30：encode 产物自动批准，不进 /review 待审段；
#                    REST 批准 pending→active 路径由段 3 的 save 语义规则覆盖）
#   3) gen 产物      CLI save 语义规则 + REST 批准 → lingtai gen --target agents-md
#                    → 文件含该条 title 与来源 id（gen 只收 semantic/procedural）
#   4) watch 同步    tempdir A 预写 memories/x.md → watch A（初始对齐 push）→
#                    watch B（初始对齐 pull，R-M2-14：不依赖 notify 事件）→ 文件一致
# 说明：serve 与 stub 用随机端口（空闲预检 + 冲突换端口重试，避免与固定端口的服务
#       撞车）；mktemp 数据目录，不触碰 ./data；watch 以固定时长截停（macOS 无 GNU
#       timeout(1)，脚本内置等价实现：起进程 → 睡 N 秒 → SIGTERM 回收）。
# §0 工具链门禁（T-C2）：fmt --check 与 clippy -D warnings 先于功能段跑——
#       风格/静态告警不清零，后面的功能验收没有意义（fails fast，信息带 §0）。
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN="$PWD/target/debug/lingtai"
WORK=$(mktemp -d)

SRV=""
STUB=""
WCH=""
cleanup() { # 杀尽子进程并回收（回收避免 bash 退出时打 Terminated 噪音），再清临时目录
  kill ${SRV:-} ${STUB:-} ${WCH:-} 2>/dev/null || true
  wait ${SRV:-} ${STUB:-} ${WCH:-} 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

echo "== 0) 工具链门禁（fmt --check + clippy -D warnings）=="
cargo fmt --all -- --check \
  || { echo "FAIL(0 工具链门禁): cargo fmt 有未格式化块（跑 cargo fmt --all 后重试）"; exit 1; }
cargo clippy --workspace --all-targets -- -D warnings \
  || { echo "FAIL(0 工具链门禁): clippy 存在告警（清零后重试）"; exit 1; }

# 随机挑一个空闲 TCP 端口：curl 探测，rc=7（连接被拒）= 无人监听 = 空闲
free_port() {
  local p rc
  for _ in $(seq 20); do
    p=$((RANDOM % 20000 + 25000))
    set +e
    curl -s -o /dev/null --connect-timeout 1 --max-time 2 "http://127.0.0.1:$p/"
    rc=$?
    set -e
    if [ "$rc" -eq 7 ]; then echo "$p"; return 0; fi
  done
  return 1
}

# 就绪等待：GET 探活拿到任意 HTTP 响应即就绪（serve 200 / stub 501 均可）
wait_http() { # $1=URL $2=日志文件（超时时打印尾部）
  local i
  for i in $(seq 50); do
    curl -s -o /dev/null --connect-timeout 1 "$1" && return 0
    sleep 0.2
  done
  echo "（$1 十秒内未就绪；日志尾部：）" >&2
  tail -5 "$2" >&2 2>/dev/null || true
  return 1
}

cargo build -q -p lingtai-cli

# ---- 假 LLM stub（Ruling R-M2-13：python3 stdlib threading http.server）----
# 回固定 [{title,body,tags,type:"episodic"}] JSON（chat/completions 形状），
# title 为固定可断言值；python3 缺失时本段 FAIL（目标环境 macOS/内网 Linux 均有）。
STUB_TITLE="灵台M2验收梦稿"

echo "== 1) T+1 管道（transcript → dream → active 记忆，M30 自动批准）=="
command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(1 T+1 管道): 缺 python3（R-M2-13 假 LLM stub 依赖）"; exit 1; }
cat > "$WORK/llm_stub.py" <<'PY'
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

CONTENT = json.dumps(
    [{"title": "灵台M2验收梦稿",
      "body": "验收环境统一走固定回执，四类工具读写同一个库。",
      "tags": ["m2-accept"], "type": "episodic"}],
    ensure_ascii=False)

class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length") or 0))
        body = json.dumps(
            {"choices": [{"message": {"role": "assistant", "content": CONTENT}}]},
            ensure_ascii=False).encode("utf-8")
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass

ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
PY

start_stub() { # 随机端口起 stub（冲突换端口，至多 3 次）
  local attempt p log
  for attempt in 1 2 3; do
    p=$(free_port) || { echo "FAIL(1 T+1 管道): 20 次随机端口均被占用"; exit 1; }
    log="$WORK/stub$attempt.log"
    python3 "$WORK/llm_stub.py" "$p" >"$log" 2>&1 & STUB=$!
    if wait_http "http://127.0.0.1:$p/" "$log"; then STUB_PORT=$p; return 0; fi
    echo "（stub 第 $attempt 次未就绪（端口 $p 疑似冲突），换端口重试）" >&2
    kill "$STUB" 2>/dev/null || true
    wait "$STUB" 2>/dev/null || true
    STUB=""
  done
  echo "FAIL(1 T+1 管道): LLM stub 3 次尝试均未就绪"; exit 1
}
start_stub

# serve 配置：mktemp 数据目录 + dream 1s 一轮（audit_sample=0：纠错级不掺和本段）
# + [llm.chat] 指向 stub（含 /v1 前缀，ChatClient 拼 /chat/completions）
cat > "$WORK/serve.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
data_dir = "$WORK/data"

[dream]
schedule_secs = 1
default_user = "accept"
audit_sample = 0

[llm.chat]
base_url = "http://127.0.0.1:$STUB_PORT/v1"
model = "stub-model"
EOF

start_serve() { # 随机端口起 serve（冲突换端口，至多 3 次）；成功置 PORT/URL
  local attempt log
  for attempt in 1 2 3; do
    PORT=$(free_port) || { echo "FAIL(准备): 20 次随机端口均被占用"; exit 1; }
    URL="http://127.0.0.1:$PORT"
    sed "s|__PORT__|$PORT|" "$WORK/serve.toml.in" > "$WORK/serve.toml"
    log="$WORK/serve$attempt.log"
    "$BIN" serve --config "$WORK/serve.toml" >"$log" 2>&1 & SRV=$!
    if wait_http "$URL/api/index" "$log"; then return 0; fi
    echo "（serve 第 $attempt 次未就绪（端口 $PORT 疑似冲突），换端口重试）" >&2
    kill "$SRV" 2>/dev/null || true
    wait "$SRV" 2>/dev/null || true
    SRV=""
  done
  echo "FAIL(准备): serve 3 次尝试均未就绪"; exit 1
}
start_serve

# 客户端配置（第 4 段 watch 用：固定 scope，免受宿主机 ~/.lingtai/config.toml 影响）
cat > "$WORK/client.toml" <<EOF
[client]
server_url = "$URL"
memory_dir = ""
watch_scope = "personal:accept"
EOF

# 会话归档一条 transcript（SessionEnd hook 的同一服务端路径：POST /api/capture，
# kind=transcript → transcripts 表按 (machine, session_id) upsert）
CAP_CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
  -H 'content-type: application/json' \
  -d '{"kind":"transcript","payload":{"machine":"m2-accept","project":"lingtai","session_id":"m2-accept-s1","agent":"claude-code","content":"会话流水：讨论 M2 验收。决策：验收脚本统一使用 mktemp 临时目录与随机端口。"}}')
[ "$CAP_CODE" = "204" ] \
  || { echo "FAIL(1 T+1 管道): capture 非 204（得 $CAP_CODE）"; exit 1; }
sleep 3 # schedule_secs=1：≥2 轮调度后 stub 必已回执入库
# M30（spec §B1）：encode 产出自动批准生效——列表断言 active 态（原 pending）
ACT=$(curl -s "$URL/api/memories?type=episodic&status=active")
printf '%s' "$ACT" | grep -q "$STUB_TITLE" \
  || { echo "FAIL(1 T+1 管道): active episodic 列表缺 stub 固定 title"; exit 1; }
printf '%s' "$ACT" | grep -q 'lt:t:' \
  || { echo "FAIL(1 T+1 管道): 记忆 sources 缺 lt:t: transcript 指针"; exit 1; }
D_ID=$(printf '%s' "$ACT" | python3 -c '
import json, sys
data = json.load(sys.stdin)
hits = [m["id"] for m in data if m.get("title") == "灵台M2验收梦稿"]
print(hits[0] if hits else "")')
[ -n "$D_ID" ] \
  || { echo "FAIL(1 T+1 管道): 未从列表解析出该条 ULID"; exit 1; }

# M30（spec §B1）：自动批准审计——events 里 memories.approved 在场
#（curl /api/stats 的 events_tail 观测面，m7 脚本同款用法）
curl -sf "$URL/api/stats" -o "$WORK/stats.json" \
  || { echo "FAIL(1 T+1 管道): GET /api/stats 非 200"; exit 1; }
python3 - "$WORK/stats.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
def die(msg):
    print(f"FAIL(1 T+1 管道): {msg}")
    raise SystemExit(1)
tail = d.get("events_tail") or []
if not any(e.get("kind") == "memories.approved" and e.get("actor") == "dream" for e in tail):
    die(f"events_tail 缺 memories.approved（actor=dream；得 {tail}）")
PY

# M30：approved 事件 payload 断言——pipeline=encode / reason=auto: encode /
# memory_id 指向新条（python3 stdlib 直查 events 表，m8 脚本 sqlite 直查同款）
python3 - "$WORK/data/lingtai.db" "$D_ID" <<'PY'
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
rows = conn.execute(
    "SELECT payload FROM events WHERE kind = 'memories.approved'").fetchall()
found = [json.loads(r[0]) for r in rows]
def die(msg):
    print(f"FAIL(1 T+1 管道): {msg}")
    raise SystemExit(1)
if not any(p.get("pipeline") == "encode"
           and p.get("reason") == "auto: encode"
           and p.get("memory_id") == sys.argv[2] for p in found):
    die(f"memories.approved payload 不符（得 {found}）")
PY

echo "== 2) 审核闭环（REST 造 conflict / UI 裁决）=="
# M30（spec §B1/B3）：encode 产物自动批准（active）——不进 /review 待审段；
# REST 批准（pending→active）路径由段 3 的 save 语义规则覆盖（save 仍落 pending）。
# M30-T6 修订（R-M30-5 队列语义 + spec §B4 观测面）：断言从全页 grep 收窄为
# 待审段切片——T6 起 /review 增「自动批准（dream）」观测段（memories.
# approved 回放），encode 直批条目的 id **合法出现**在该段行链；「不进待审段」
# 的断言意图不变。
if curl -s "$URL/review" | python3 -c "
import sys
page = sys.stdin.read()
seg = page.split('待审核（pending）', 1)[-1].split('矛盾待裁决（conflict）', 1)[0]
raise SystemExit(0 if '$D_ID' in seg else 1)"; then
  echo "FAIL(2 审核闭环): M30 自动批准后 /review 待审段仍含其 id"; exit 1
fi
curl -sf -o /dev/null -X POST "$URL/api/memories/$D_ID/status" \
  -H 'content-type: application/json' \
  -d '{"status":"conflict","reason":"m2 验收：人工标记矛盾"}' \
  || { echo "FAIL(2 审核闭环): REST 造 conflict（active→conflict）失败"; exit 1; }
curl -s "$URL/review" | grep -q "$D_ID" \
  || { echo "FAIL(2 审核闭环): conflict 后 /review 矛盾段未含其 id"; exit 1; }
# UI 裁决（表单 status=active；PRG：成功应 303 回详情）
UI_CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/ui/memories/$D_ID/status" \
  --data-urlencode 'status=active' --data-urlencode 'actor=human:accept')
[ "$UI_CODE" = "303" ] \
  || { echo "FAIL(2 审核闭环): UI 裁决表单未 303（得 $UI_CODE）"; exit 1; }
curl -s "$URL/memories/$D_ID" | grep -q '当前状态：active' \
  || { echo "FAIL(2 审核闭环): 详情页未显示 active"; exit 1; }

echo "== 3) gen 产物（AGENTS.md 含标题与来源 id）=="
# gen 只收 active 的 semantic/procedural（T8 契约），故本段另播一条语义规则并批准
G_ID=$(LINGTAI_URL=$URL "$BIN" save \
  "M2 验收语义规则：验收脚本一律使用 mktemp 临时目录，绝不触碰运行数据目录。" \
  --type semantic --title "M2验收-语义规则" --scope personal:accept 2>"$WORK/save.log" \
  | awk '{print $NF}') \
  || { echo "FAIL(3 gen 产物): save 语义规则失败"; tail -5 "$WORK/save.log" >&2; exit 1; }
[ -n "$G_ID" ] || { echo "FAIL(3 gen 产物): save 未返回 ULID"; exit 1; }
curl -sf -o /dev/null -X POST "$URL/api/memories/$G_ID/status" \
  -H 'content-type: application/json' -d '{"status":"active"}' \
  || { echo "FAIL(3 gen 产物): 语义规则批准失败"; exit 1; }
LINGTAI_URL=$URL "$BIN" gen --target agents-md --out "$WORK/AGENTS.md" \
  >"$WORK/gen.log" 2>&1 \
  || { echo "FAIL(3 gen 产物): gen 失败"; tail -5 "$WORK/gen.log" >&2; exit 1; }
grep -q "M2验收-语义规则" "$WORK/AGENTS.md" \
  || { echo "FAIL(3 gen 产物): AGENTS.md 缺该条 title"; exit 1; }
grep -q "来源: $G_ID" "$WORK/AGENTS.md" \
  || { echo "FAIL(3 gen 产物): AGENTS.md 缺来源 id（$G_ID）"; exit 1; }

echo "== 4) watch 同步（A 初始对齐 push → B 初始对齐 pull）=="
run_watch() { # $1=同步目录 $2=秒数：先写文件再启动（R-M2-14），固定时长后截停
  local log="$WORK/watch-$(basename "$1").log"
  LINGTAI_URL= "$BIN" --config "$WORK/client.toml" watch --dir "$1" >"$log" 2>&1 & WCH=$!
  sleep "$2"
  kill "$WCH" 2>/dev/null || true
  wait "$WCH" 2>/dev/null || true
  WCH=""
}
WA="$WORK/memA"
WB="$WORK/memB"
mkdir -p "$WA/memories" "$WB"
printf '# M2 验收同步\n\nA 机写入的 auto memory 正文；watch 初始对齐 push 到 serve。\n' \
  > "$WA/memories/x.md"
run_watch "$WA" 5 # 初始对齐：先 pull（空）后 push（x.md 落库）
curl -s "$URL/api/memories?status=active&scope=personal:accept" | grep -q 'lt:file:memories/x.md' \
  || { echo "FAIL(4 watch 同步): A 侧初始对齐未 push 到服务端"; tail -5 "$WORK/watch-memA.log" >&2; exit 1; }
run_watch "$WB" 5 # 初始对齐：pull 把服务端条目写回 B
[ -f "$WB/memories/x.md" ] \
  || { echo "FAIL(4 watch 同步): B 侧未拉到 memories/x.md"; tail -5 "$WORK/watch-memB.log" >&2; exit 1; }
cmp -s "$WA/memories/x.md" "$WB/memories/x.md" \
  || { echo "FAIL(4 watch 同步): A/B 两侧文件内容不一致"; exit 1; }

echo "ALL PASS"
