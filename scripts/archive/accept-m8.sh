#!/usr/bin/env bash
#〔R-SCRPT-2 2026-11-25 用户裁定二轮精简：归档至 scripts/archive/（cargo e2e 覆盖充分面退出日常验证，内容零改动仅 cd 基准上移；复跑直接 bash 本路径）〕
# LingTai M8 验收：Token 鉴权全链 + 衰减扫描水位（Task 4）。
# 四段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
# sqlite 单后端（沿 R-M5-8/R-M7 裁定口径：双后端等价已由 accept-m3 锁定，
# 不设 PG 段）。
#   1) 兼容        auth_token 缺省不写（M1 起现状）：m1 式核心链（CLI
#                  save/search/get + /api/index + UI 两页 200）+ /login 404
#                  （关态无新增路由）+ 启动日志无 auth enabled 行 + doctor
#                  鉴权探测行报"关闭"——现状零漂移。
#   2) 拒绝面      auth_token 开：/api GET 401（含 WWW-Authenticate: Bearer）、
#                  /api POST 401、POST /mcp 401、UI GET 302→/login、UI POST
#                  401；启动日志 auth enabled (token auth) 行在位。
#   3) 通过面      同一鉴权开 serve：?token= 换 cookie 流（302 回原路径
#                  token 剥离/其余参数保留/无尾随 ?，Set-Cookie 全属性
#                  HttpOnly+SameSite=Lax+Path=/）+ cookie 通道 UI 200 +
#                  Bearer/X-Lingtai-Token 双头 REST 通道 + UI 表单裁决 303；
#                  CLI LINGTAI_TOKEN env 全命令（save/search/gen/doctor）；
#                  无 token（空 env=不发送）→ 401 拒绝；doctor 鉴权探测行
#                  两态（带 token"已携带"/未带"开启但未配置"）。
#   4) 衰减水位    独立 serve（无 [llm.chat]，dream 1s 一轮，衰减 90/180）：
#                  REST 造 600 条 pending → sqlite3 白盒批量批准 + created_at
#                  回拨 91d（>soft 90 且 <hard 180：只软降 0.5→0.45、永不
#                  硬提议）→ dream 两轮消化：dream.decay 事件首条
#                  soft_decayed=500（每轮钳 500）+ 次条 soft_decayed=100
#                  （游标推进后恰好剩 100 = 水位分批推进的直接证据）+ 全量
#                  600 条 active 且 confidence ≤0.45。
# 说明：serve 随机端口（空闲预检 + 冲突换端口重试，沿 accept-m2/m5/m7），
#       mktemp 数据目录，不触碰 ./data；CLI 一律 --config 沙箱客户端配置
#       且 LINGTAI_URL= 置空（免受宿主机 env 与 ~/.lingtai/config.toml 影响）；
#       读侧断言走列表端点（不触 last_accessed_at 刷新，沿 accept-m7）。
# §0 工具链门禁（沿 accept-m2/m5/m7）：fmt --check 与 clippy -D warnings
#       先于功能段跑——风格/静态告警不清零，后面的功能验收没有意义。
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN="$PWD/target/debug/lingtai"
WORK=$(mktemp -d)

SRV=""
SERVE_N=0
cleanup() { # 杀尽子进程并回收（回收避免 bash 退出时打 Terminated 噪音），再清临时目录
  kill ${SRV:-} 2>/dev/null || true
  wait ${SRV:-} 2>/dev/null || true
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

# 就绪等待：GET 探活拿到任意 HTTP 响应即就绪（鉴权开时 401 也算——curl 无
# -f 时 HTTP 错误码不构成失败，连接层有响应即证明 serve 已监听）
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

# 轮询等待断言成立（dream 异步节奏，慢机留余量）：$1=段落名 $2=描述
# $3=判定函数名（退出 0 = 条件成立）；0.3s 间隔至多 55 次（≈16.5s）
wait_for() {
  local seg=$1 desc=$2 fn=$3 i
  for i in $(seq 55); do
    if "$fn"; then return 0; fi
    sleep 0.3
  done
  echo "FAIL($seg): ${desc}（≈16.5s 内未成立）"
  exit 1
}

# HTTP 状态码探针：$1=完整 curl 参数（-X/-H/-d 等），stdout=状态码
code_of() {
  curl -s -o /dev/null -w '%{http_code}' "$@"
}

cargo build -q -p lingtai-cli

command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（JSON 解析与时间回拨依赖）"; exit 1; }
command -v sqlite3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 sqlite3（段 4 白盒批量改库依赖）"; exit 1; }

# 固定 token（字符集限白名单 [A-Za-z0-9-]：M8-T3 启动校验 + Set-Cookie 安全）
TOKEN="m8accept-f45d2a9c81b6e07r"

# 通用 serve 启动：$1=toml 模板路径（__PORT__ 占位）；成功置 URL/SRV/LOG_CUR
start_serve() {
  local attempt port log
  for attempt in 1 2 3; do
    port=$(free_port) || { echo "FAIL(准备): 20 次随机端口均被占用"; exit 1; }
    URL="http://127.0.0.1:$port"
    SERVE_N=$((SERVE_N + 1))
    log="$WORK/serve$SERVE_N.log"
    LOG_CUR=$log
    sed "s|__PORT__|$port|" "$1" > "$WORK/serve.cur.toml"
    "$BIN" -l info serve --config "$WORK/serve.cur.toml" >"$log" 2>&1 & SRV=$!
    if wait_http "$URL/api/index" "$log"; then return 0; fi
    echo "（serve 第 $attempt 次未就绪（端口 $port 疑似冲突），换端口重试）" >&2
    kill "$SRV" 2>/dev/null || true
    wait "$SRV" 2>/dev/null || true
    SRV=""
  done
  echo "FAIL(准备): serve 3 次尝试均未就绪"; exit 1
}
stop_serve() { # 段落切换：杀当前 serve 并回收
  kill ${SRV:-} 2>/dev/null || true
  wait ${SRV:-} 2>/dev/null || true
  SRV=""
}

# 沙箱客户端配置生成：$1=文件路径（[client] 仅 server_url——token 一律走
# LINGTAI_TOKEN env，隔离宿主机 ~/.lingtai/config.toml 的既有 auth_token）
client_cfg() {
  cat > "$1" <<EOF
[client]
server_url = "$URL"
memory_dir = ""
EOF
}

# ============ 段 1：兼容（auth_token 缺省 = 现状零漂移）============
echo "== 1) 兼容（auth_token 缺省：m1 式核心链 + /login 404 + 日志无 auth 行）=="
cat > "$WORK/serve1.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
data_dir = "$WORK/data1"
EOF
start_serve "$WORK/serve1.toml.in"
LOG1=$LOG_CUR
client_cfg "$WORK/client1.toml"

# m1 式核心链：CLI save → search/get + /api/index + UI 两页 200（零改动行为）
ID1=$(LINGTAI_URL= "$BIN" --config "$WORK/client1.toml" save \
  "M8验收兼容链：灵台验收条目" --type episodic --scope personal:m8compat 2>"$WORK/save1.log" \
  | awk '{print $NF}') \
  || { echo "FAIL(1 兼容): save 未返回 ULID"; tail -5 "$WORK/save1.log" >&2; exit 1; }
[ -n "$ID1" ] || { echo "FAIL(1 兼容): save 未返回 ULID"; exit 1; }
LINGTAI_URL= "$BIN" --config "$WORK/client1.toml" search "灵台 验收" \
  | grep -q "$ID1" || { echo "FAIL(1 兼容): search 未命中"; exit 1; }
LINGTAI_URL= "$BIN" --config "$WORK/client1.toml" get "$ID1" \
  | grep -q "灵台验收条目" || { echo "FAIL(1 兼容): get 未读到正文"; exit 1; }
curl -s "$URL/api/index?scope=personal:m8compat" | grep -q "$ID1" \
  || { echo "FAIL(1 兼容): /api/index 未命中"; exit 1; }
curl -sf -o /dev/null "$URL/" || { echo "FAIL(1 兼容): UI 首页非 200"; exit 1; }
curl -sf -o /dev/null "$URL/memories/$ID1" \
  || { echo "FAIL(1 兼容): UI 详情页非 200"; exit 1; }
# /login 路由关态不存在（新增端点本身也是行为变化——关态不得出现）
C=$(code_of "$URL/login")
[ "$C" = "404" ] || { echo "FAIL(1 兼容): 关态 /login 应 404（得 $C）"; exit 1; }
# 启动日志无 auth enabled 行（关态不打，info 级日志下断言更严格）
if grep -q "auth enabled" "$LOG1"; then
  echo "FAIL(1 兼容): 关态启动日志出现了 auth enabled 行"; exit 1
fi
# doctor 鉴权探测行：关态服务报"关闭"
LINGTAI_URL= "$BIN" --config "$WORK/client1.toml" doctor >"$WORK/doc1.log" 2>&1 \
  || { echo "FAIL(1 兼容): doctor 非 0 退出"; tail -5 "$WORK/doc1.log" >&2; exit 1; }
grep -q "鉴权: 关闭（服务端未要求凭证）" "$WORK/doc1.log" \
  || { echo "FAIL(1 兼容): doctor 关态探测行不符"; cat "$WORK/doc1.log" >&2; exit 1; }
stop_serve
echo "  兼容全通：核心链零漂移 + /login 404 + 日志/doctor 关态口径 ✓"

# ============ 段 2 + 3：鉴权开（同一 serve：先拒绝面后通过面）============
cat > "$WORK/serve2.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"
auth_token = "$TOKEN"

[storage]
data_dir = "$WORK/data2"
EOF

echo "== 2) 拒绝面（无凭证：/api GET/POST 401、/mcp 401、UI GET 302→/login、UI POST 401）=="
start_serve "$WORK/serve2.toml.in"
LOG2=$LOG_CUR
grep -q "auth enabled (token auth)" "$LOG2" \
  || { echo "FAIL(2 拒绝面): 启动日志缺 auth enabled (token auth) 行"; exit 1; }

C=$(code_of "$URL/api/index")
[ "$C" = "401" ] || { echo "FAIL(2 拒绝面): /api GET 无凭证应 401（得 $C）"; exit 1; }
# 401 响应带标准质询头（REST 通道是 header，非浏览器引导）
curl -s -D - -o /dev/null "$URL/api/index" | tr -d '\r' | grep -qi '^www-authenticate: bearer' \
  || { echo "FAIL(2 拒绝面): /api 401 缺 WWW-Authenticate: Bearer 头"; exit 1; }
C=$(code_of -X POST "$URL/api/memories" -H 'content-type: application/json' \
  -d '{"type":"episodic","body":"x","scope":"personal:m8auth"}')
[ "$C" = "401" ] || { echo "FAIL(2 拒绝面): /api POST 无凭证应 401（得 $C）"; exit 1; }
C=$(code_of -X POST "$URL/mcp" -H 'content-type: application/json' \
  -H 'accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"acc","version":"0"}}}')
[ "$C" = "401" ] || { echo "FAIL(2 拒绝面): POST /mcp 无凭证应 401（得 $C）"; exit 1; }
# UI GET 无凭证：302 到 /login，且引导响应不下发 cookie
curl -s -D "$WORK/ui302.h" -o /dev/null "$URL/review"
C=$(code_of "$URL/review")
[ "$C" = "302" ] || { echo "FAIL(2 拒绝面): UI GET 无凭证应 302（得 $C）"; exit 1; }
tr -d '\r' < "$WORK/ui302.h" | grep -qiF 'location: /login' \
  || { echo "FAIL(2 拒绝面): UI GET 302 未指向 /login"; exit 1; }
if tr -d '\r' < "$WORK/ui302.h" | grep -qi '^set-cookie:'; then
  echo "FAIL(2 拒绝面): 引导响应不应下发 cookie"; exit 1
fi
# UI POST 无凭证（路由形状真实、id 为格式合法占位 ULID）：401（POST 永不 302 换 cookie）
C=$(code_of -X POST "$URL/ui/memories/01ABCDEFGHJKMNPQRSTVWXYZ01/status" \
  --data-urlencode 'status=active')
[ "$C" = "401" ] || { echo "FAIL(2 拒绝面): UI POST 无凭证应 401（得 $C）"; exit 1; }
echo "  拒绝面全通：两协议面 401 + UI 302 引导 + POST 恒拒 + 日志行 ✓"

echo "== 3) 通过面（?token= 换 cookie + cookie/双头通道 + UI 裁决 + CLI LINGTAI_TOKEN + doctor 两态）=="
# a) ?token= 换 cookie：302 回原路径（token 剥离、其余参数保留）+ Set-Cookie 全属性
curl -s -D "$WORK/ex1.h" -o /dev/null "$URL/review?q=m8&token=$TOKEN"
tr -d '\r' < "$WORK/ex1.h" | grep -qiF "location: /review?q=m8" \
  || { echo "FAIL(3 通过面): 交换后回跳未剥离 token/未保留其余参数"; cat "$WORK/ex1.h" >&2; exit 1; }
tr -d '\r' < "$WORK/ex1.h" | grep -qiF "set-cookie: lingtai_auth=$TOKEN; HttpOnly; SameSite=Lax; Path=/" \
  || { echo "FAIL(3 通过面): Set-Cookie 属性串不符（应含 HttpOnly/SameSite=Lax/Path=/）"; cat "$WORK/ex1.h" >&2; exit 1; }
# b) token-only 查询串：回跳无尾随 ?
curl -s -D "$WORK/ex2.h" -o /dev/null "$URL/stats?token=$TOKEN"
tr -d '\r' < "$WORK/ex2.h" | grep -qiF 'location: /stats' \
  || { echo "FAIL(3 通过面): token-only 回跳应无尾随 ?"; cat "$WORK/ex2.h" >&2; exit 1; }
# c) 换得的 cookie 过 UI；d) Bearer / X-Lingtai-Token 双头过 REST
curl -sf -o /dev/null -H "cookie: lingtai_auth=$TOKEN" "$URL/" \
  || { echo "FAIL(3 通过面): cookie 通道 UI 非 200"; exit 1; }
curl -sf -o /dev/null -H "authorization: Bearer $TOKEN" "$URL/api/index" \
  || { echo "FAIL(3 通过面): Bearer 通道 /api 非 2xx"; exit 1; }
curl -sf -o /dev/null -H "x-lingtai-token: $TOKEN" "$URL/api/index" \
  || { echo "FAIL(3 通过面): X-Lingtai-Token 通道 /api 非 2xx"; exit 1; }
# e) UI 表单裁决（cookie 通道 POST）：pending → active，303 回详情页
P_ID=$(curl -sf -X POST "$URL/api/memories" \
  -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"type":"episodic","title":"M8验收-裁决","body":"M8 token 验收 UI 表单裁决语料，锚点 m8auth。","scope":"personal:m8auth"}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])') \
  || { echo "FAIL(3 通过面): 造 pending 条失败"; exit 1; }
C=$(code_of -X POST "$URL/ui/memories/$P_ID/status" \
  -H "cookie: lingtai_auth=$TOKEN" --data-urlencode 'status=active')
[ "$C" = "303" ] || { echo "FAIL(3 通过面): UI 表单裁决未 303（得 $C）"; exit 1; }
curl -s -H "cookie: lingtai_auth=$TOKEN" "$URL/memories/$P_ID" | grep -q "当前状态：active" \
  || { echo "FAIL(3 通过面): 详情页未显示 active"; exit 1; }

# f) CLI LINGTAI_TOKEN env 全命令（save/search/gen/doctor）；--config 沙箱 + env 置空隔离
client_cfg "$WORK/client2.toml"
CID=$(LINGTAI_URL= LINGTAI_TOKEN=$TOKEN "$BIN" --config "$WORK/client2.toml" save \
  "M8 验收 token 注入语义规则：验收脚本一律以 LINGTAI_TOKEN 注入凭证。" \
  --type semantic --title "M8验收-token规则" --scope personal:m8auth 2>"$WORK/save2.log" \
  | awk '{print $NF}') \
  || { echo "FAIL(3 通过面): 带 token save 失败"; tail -5 "$WORK/save2.log" >&2; exit 1; }
[ -n "$CID" ] || { echo "FAIL(3 通过面): 带 token save 未返回 ULID"; exit 1; }
LINGTAI_URL= LINGTAI_TOKEN=$TOKEN "$BIN" --config "$WORK/client2.toml" search "token 注入" \
  | grep -q "$CID" || { echo "FAIL(3 通过面): 带 token search 未命中"; exit 1; }
curl -sf -o /dev/null -X POST "$URL/api/memories/$CID/status" \
  -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' -d '{"status":"active"}' \
  || { echo "FAIL(3 通过面): 语义规则批准失败"; exit 1; }
LINGTAI_URL= LINGTAI_TOKEN=$TOKEN "$BIN" --config "$WORK/client2.toml" gen \
  --target agents-md --out "$WORK/AGENTS.md" >"$WORK/gen.log" 2>&1 \
  || { echo "FAIL(3 通过面): 带 token gen 失败"; tail -5 "$WORK/gen.log" >&2; exit 1; }
grep -q "M8验收-token规则" "$WORK/AGENTS.md" \
  || { echo "FAIL(3 通过面): gen 产物缺该条 title"; exit 1; }
grep -q "来源: $CID" "$WORK/AGENTS.md" \
  || { echo "FAIL(3 通过面): gen 产物缺来源 id"; exit 1; }
LINGTAI_URL= LINGTAI_TOKEN=$TOKEN "$BIN" --config "$WORK/client2.toml" doctor >"$WORK/doc2.log" 2>&1 \
  || { echo "FAIL(3 通过面): 带 token doctor 非 0 退出"; tail -5 "$WORK/doc2.log" >&2; exit 1; }
grep -q "鉴权: 已携带 token" "$WORK/doc2.log" \
  || { echo "FAIL(3 通过面): doctor 带 token 探测行不符"; cat "$WORK/doc2.log" >&2; exit 1; }
# g) 无 token（空 env = 不发送）：CLI 被 401 拒绝
set +e
OUT=$(LINGTAI_URL= LINGTAI_TOKEN= "$BIN" --config "$WORK/client2.toml" save \
  "无 token 应被拒" --scope personal:m8auth 2>&1)
RC=$?
set -e
[ "$RC" -ne 0 ] || { echo "FAIL(3 通过面): 无 token save 不应成功"; exit 1; }
echo "$OUT" | grep -q "401" \
  || { echo "FAIL(3 通过面): 无 token save 失败输出缺 401（得：$OUT）"; exit 1; }
# h) doctor 无 token：对鉴权开服务报"开启但未配置"
set +e
OUT=$(LINGTAI_URL= LINGTAI_TOKEN= "$BIN" --config "$WORK/client2.toml" doctor 2>&1)
RC=$?
set -e
echo "$OUT" | grep -q "服务端鉴权开启，本机未配置 token" \
  || { echo "FAIL(3 通过面): doctor 无 token 探测行不符（rc=$RC）"; echo "$OUT" >&2; exit 1; }
stop_serve
echo "  通过面全通：交换流全属性 + 三通道 + 表单裁决 + CLI 四命令 + 无 token 拒 + doctor 两态 ✓"

# ============ 段 4：衰减水位（600 条两轮消化 + 分批推进证据）============
echo "== 4) 衰减水位（600 条超龄 → 两轮 500+100 全消化 + 水位推进）=="
cat > "$WORK/serve3.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
data_dir = "$WORK/data3"

[dream]
schedule_secs = 1
default_user = "accept"
audit_sample = 0
decay_soft_days = 90
decay_hard_days = 180
EOF
start_serve "$WORK/serve3.toml.in"
DB3="$WORK/data3/lingtai.db"

# 造 600 条 pending（REST add 固定 pending/0.5）；pending 不在衰减窗口，
# 造数期间 dream 每秒空转零事件
for i in $(seq 600); do
  curl -sf -o /dev/null -X POST "$URL/api/memories" -H 'content-type: application/json' \
    -d "{\"type\":\"episodic\",\"title\":\"M8验收-水位批量-$i\",\"body\":\"M8 衰减水位验收批量条目 $i/600，锚点 m8cursor。\",\"scope\":\"personal:m8decay\",\"tags\":[\"m8-accept\"]}" \
    || { echo "FAIL(4 衰减水位): 第 $i 条造数失败"; exit 1; }
  if [ $((i % 200)) -eq 0 ]; then echo "  已造 $i/600"; fi
done

# 白盒批量：批准（pending→active）+ created_at 回拨 91d + 清 last_accessed_at
# （判龄回落 created_at；>soft 90 只软降 0.5→0.45，<hard 180 永不硬提议；
# WAL 库外部短写，.timeout 防 serve 写锁冲突，沿 accept-m7 手法）
TS=$(python3 -c 'import datetime;print((datetime.datetime.now(datetime.timezone.utc)-datetime.timedelta(days=91)).strftime("%Y-%m-%dT00:00:00.000000000Z"))')
N=$(sqlite3 "$DB3" -cmd ".timeout 5000" \
  "UPDATE memories SET status='active', created_at='$TS', last_accessed_at=NULL WHERE scope='personal:m8decay' AND status='pending'; SELECT changes();")
[ "$N" = "600" ] \
  || { echo "FAIL(4 衰减水位): 白盒批量改库未命中恰 600 行（changes=$N）"; exit 1; }

# 等 dream 两轮：≥2 条 dream.decay 事件落库（轮 1 soft=500、轮 2 soft=100）
decay_events_ge2() {
  [ "$(sqlite3 "$DB3" -cmd ".timeout 5000" \
    "SELECT count(*) FROM events WHERE kind='dream.decay';")" -ge 2 ]
}
wait_for "4 衰减水位" "dream.decay 事件 ≥2 条（两轮消化落库）" decay_events_ge2

# 水位推进直接证据：事件序列首条 soft_decayed=500（每轮钳 500）、次条
# soft_decayed=100（游标推进后恰好剩 100）。若无钳制/水位，一轮全扫只会
# 落一条 soft_decayed=600——500+100 两段即分批推进的黑盒证据（rowid 序）
FIRST=$(sqlite3 "$DB3" "SELECT payload FROM events WHERE kind='dream.decay' ORDER BY rowid ASC LIMIT 1;")
SECOND=$(sqlite3 "$DB3" "SELECT payload FROM events WHERE kind='dream.decay' ORDER BY rowid ASC LIMIT 1 OFFSET 1;")
echo "$FIRST" | grep -q '"soft_decayed":500' \
  || { echo "FAIL(4 衰减水位): 首条事件 soft_decayed 应 500（得 $FIRST）"; exit 1; }
echo "$SECOND" | grep -q '"soft_decayed":100' \
  || { echo "FAIL(4 衰减水位): 次条事件 soft_decayed 应 100（得 $SECOND）"; exit 1; }

# 全量消化：600 条全部 active（91d<180 无硬提议）且 confidence ≤0.45
# （0.5×0.9；等待期间后续纪元可能继续降，只设上界）；列表端点读侧不触
# last_accessed_at 刷新（沿 accept-m7）
curl -s "$URL/api/memories?scope=personal:m8decay&limit=1000" -o "$WORK/m8decay.json" \
  || { echo "FAIL(4 衰减水位): 列表拉取失败"; exit 1; }
python3 - "$WORK/m8decay.json" <<'PY'
import json, sys
with open(sys.argv[1]) as f:
    d = json.load(f)
def die(msg):
    print(f"FAIL(4 衰减水位): {msg}")
    raise SystemExit(1)
if len(d) != 600:
    die(f"应见 600 条（得 {len(d)}）")
bad_status = [m["id"] for m in d if m["status"] != "active"]
if bad_status:
    die(f"出现非 active（91d<180 不应硬提议）：{bad_status[:3]}")
worst = max(m["confidence"] for m in d)
if worst > 0.45:
    die(f"存在未被软降的条目（confidence 最大 {worst} > 0.45——两轮未全消化）")
PY
stop_serve
echo "  衰减水位全通：两轮 500+100 分批消化 + 600 条全降 ≤0.45 + 全 active ✓"

echo "ALL PASS"
