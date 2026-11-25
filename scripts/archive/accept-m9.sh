#!/usr/bin/env bash
#〔R-SCRPT-2 2026-11-25 用户裁定二轮精简：归档至 scripts/archive/（cargo e2e 覆盖充分面退出日常验证，内容零改动仅 cd 基准上移；复跑直接 bash 本路径）〕
# LingTai M9 验收：多用户治理全链（身份 + scope ACL + 直挂 /mcp 硬化）。
# 五段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
# sqlite 单后端（沿 R-M5-8/R-M7/R-M8 裁定口径：双后端等价已由 accept-m3
# 锁定，不设 PG 段）。
#   1) 兼容        单 token + 无 ACL（现状核心链）：CLI save/search/get +
#                  /api/index + UI 200 + 裁决/回滚全通（恒超管）+
#                  versions.actor=human:default + GET /api/acl 200（超管
#                  面开放）+ 直挂 /mcp initialize 200（单 token 不受硬化
#                  影响）——零漂移。
#   2) 身份与 ACL  bootstrap 超管起服 → POST /api/users 建号（alice 超管/
#                  bob / carol 普通，R-M15-6 修订）→ alice PUT 两行 ACL
#                  （team:x bob=writer / carol=reader）
#                  + 抛弃行 team:tmp dave=reader → GET 全量核对 → bob
#                  GET/PUT/DELETE /api/acl 三操作均 403（非超管）→ alice
#                  DELETE 抛弃行 → GET 复核（幂等删尽、team:x 行保留）。
#   3) 矩阵抽检    同一多 token serve：bob(writer@team:x) 显式 scope 写入
#                  201 + 编辑 200 + 裁决 403；carol(reader@team:x) 读通 +
#                  写 403；personal:bob 无行 → carol 单条读 403（私有默认）；
#                  直挂 /mcp bob initialize 403 / alice（超管）200（M9-T4
#                  硬化）；actor 审计 bob 编辑 → versions 尾条 human:bob。
#   4) 无鉴权模式  不配任何 token 起服：x-lingtai-actor 头仍生效（PATCH →
#                  versions 尾条记头值）+ ACL 面开放口径（GET /api/acl
#                  200，信任态不设防）+ 直挂 /mcp initialize 200（无鉴权
#                  不挂鉴权中间件，M8 前行为；M10-B 补断言锁定）——兼容。
#   5) examples    cargo test -p lingtai-cli --examples（M22 收编进门，
#                  spec §12.18 R-M22-3-③：M19 起验证必跑项；examples 为
#                  离线用例零 DSN 依赖——本 accept 无 PG 环境同样可跑）。
# 说明：serve 随机端口（空闲预检 + 冲突换端口重试，沿 accept-m2/m5/m7/m8），
#       mktemp 数据目录，不触碰 ./data；CLI 一律 --config 沙箱客户端配置
#       且 LINGTAI_URL= 置空（免受宿主机 env 与 ~/.lingtai/config.toml 影响）；
#       读侧断言走列表/versions 端点（不触 last_accessed_at 刷新）。
# §0 工具链门禁（沿 accept-m2/m5/m7/m8）：fmt --check 与 clippy -D warnings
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

# HTTP 状态码探针：$1=完整 curl 参数（-X/-H/-d 等），stdout=状态码
code_of() {
  curl -s -o /dev/null -w '%{http_code}' "$@"
}

cargo build -q -p lingtai-cli

command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（JSON 解析依赖）"; exit 1; }

# 固定 bootstrap token（字符集限白名单 [A-Za-z0-9-]：M8-T3 启动校验 +
# Set-Cookie 安全）。R-M15-6 修订（M15 账号入库）：alice/bob/carol 三角色
# 账号不再以 [auth] tokens 固定 token 预置（配置段已移除），改由 serve 启动
# 后以 bootstrap 超管经 POST /api/users 建号——token 服务端生成一次性取回
# （64 位 hex，天然合规）；username alice/bob/carol 走 M9 白名单
# ^[a-z0-9][a-z0-9_-]{0,31}$。段 2/3 的三角色断言原样保留。
TOKEN="m8accept-f45d2a9c81b6e07r"          # 段 1：单 token（= 超管 default）；段 2：bootstrap 建号通道

# streamable-http initialize 请求体（与 accept-m8 同形）
MCP_INIT='{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"acc","version":"0"}}}'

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

# ============ 段 1：兼容（单 token + 无 ACL = 现状全权，零漂移）============
echo "== 1) 兼容（单 token 无 ACL：核心链 + 裁决/回滚 + actor=default + /mcp 照旧通）=="
cat > "$WORK/serve1.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"
auth_token = "$TOKEN"

[storage]
data_dir = "$WORK/data1"
EOF
start_serve "$WORK/serve1.toml.in"
LOG1=$LOG_CUR
grep -q "auth enabled (token auth)" "$LOG1" \
  || { echo "FAIL(1 兼容): 启动日志缺 auth enabled (token auth) 行"; exit 1; }
client_cfg "$WORK/client1.toml"

# m1 式核心链：CLI save → search/get + /api/index + UI 两页 200
ID1=$(LINGTAI_URL= LINGTAI_TOKEN=$TOKEN "$BIN" --config "$WORK/client1.toml" save \
  "M9验收兼容链：灵台验收条目" --type episodic --scope personal:m9compat 2>"$WORK/save1.log" \
  | awk '{print $NF}') \
  || { echo "FAIL(1 兼容): save 未返回 ULID"; tail -5 "$WORK/save1.log" >&2; exit 1; }
[ -n "$ID1" ] || { echo "FAIL(1 兼容): save 未返回 ULID"; exit 1; }
LINGTAI_URL= LINGTAI_TOKEN=$TOKEN "$BIN" --config "$WORK/client1.toml" search "灵台 验收" \
  | grep -q "$ID1" || { echo "FAIL(1 兼容): search 未命中"; exit 1; }
LINGTAI_URL= LINGTAI_TOKEN=$TOKEN "$BIN" --config "$WORK/client1.toml" get "$ID1" \
  | grep -q "灵台验收条目" || { echo "FAIL(1 兼容): get 未读到正文"; exit 1; }
curl -sf -H "authorization: Bearer $TOKEN" "$URL/api/index?scope=personal:m9compat" | grep -q "$ID1" \
  || { echo "FAIL(1 兼容): /api/index 未命中"; exit 1; }
curl -sf -o /dev/null -H "cookie: lingtai_auth=$TOKEN" "$URL/" \
  || { echo "FAIL(1 兼容): UI 首页非 200"; exit 1; }
curl -sf -o /dev/null -H "authorization: Bearer $TOKEN" "$URL/memories/$ID1" \
  || { echo "FAIL(1 兼容): UI 详情页非 200"; exit 1; }

# 恒超管：裁决 + 回滚全通（单 token 全权现状）
curl -sf -o /dev/null -X POST "$URL/api/memories/$ID1/status" \
  -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' -d '{"status":"active"}' \
  || { echo "FAIL(1 兼容): 单 token 裁决（status）非 2xx"; exit 1; }
curl -sf -o /dev/null -X POST "$URL/api/memories/$ID1/rollback/1" \
  -H "authorization: Bearer $TOKEN" \
  || { echo "FAIL(1 兼容): 单 token 回滚非 2xx"; exit 1; }
# actor 审计：versions 尾条记 human:default（token 身份，头被忽略）
LAST_ACTOR=$(curl -sf -H "authorization: Bearer $TOKEN" "$URL/api/memories/$ID1/versions" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)[-1]["actor"])') \
  || { echo "FAIL(1 兼容): versions 拉取失败"; exit 1; }
[ "$LAST_ACTOR" = "human:default" ] \
  || { echo "FAIL(1 兼容): versions 尾条 actor 应 human:default（得 $LAST_ACTOR）"; exit 1; }
# ACL 管理面对超管开放：GET 200（空表）
curl -sf -H "authorization: Bearer $TOKEN" "$URL/api/acl" | grep -q '^\[\]' \
  || { echo "FAIL(1 兼容): 单 token GET /api/acl 应 200 且空表"; exit 1; }
# 直挂 /mcp initialize：单 token 恒超管 → 200（M9-T4 硬化不影响本模式）
C=$(code_of -X POST "$URL/mcp" \
  -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -H 'accept: application/json, text/event-stream' -d "$MCP_INIT")
[ "$C" = "200" ] || { echo "FAIL(1 兼容): 单 token 直挂 /mcp 应 200（得 $C）"; exit 1; }
# 无 token 仍 401（token 门在位）
C=$(code_of "$URL/api/index")
[ "$C" = "401" ] || { echo "FAIL(1 兼容): 无 token /api 应 401（得 $C）"; exit 1; }
stop_serve
echo "  兼容全通：核心链 + 裁决/回滚 + actor=default + /acl 200 + /mcp 200 + 401 门 ✓"

# ============ 段 2 + 3：多用户 serve（DB 建号三角色 → ACL 管理 → 矩阵抽检）============
# R-M15-6 修订（M15 账号入库）：serve2 不再配 [auth] tokens/admins（配置段
# 已移除——出现即启动报错），改配 [server] auth_token 起 bootstrap 超管，
# 建号走 POST /api/users；段 3 的三角色矩阵断言原样不动。
cat > "$WORK/serve2.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"
auth_token = "$TOKEN"

[storage]
data_dir = "$WORK/data2"
EOF

echo "== 2) 身份与 ACL 管理（alice 超管 PUT/GET/DELETE 通；bob 非超管三操作 403）=="
start_serve "$WORK/serve2.toml.in"
LOG2=$LOG_CUR
grep -q "auth enabled (token auth)" "$LOG2" \
  || { echo "FAIL(2 ACL 管理): 启动日志缺 auth enabled 行"; exit 1; }

# R-M15-6 修订（M15 账号入库）：三角色经 bootstrap 超管建号（is_admin 区分
# 超管/普通），token 服务端生成一次性取回——后续断言沿用三变量名原样消费。
create_user() { # $1=username $2=is_admin → stdout=token
  curl -sf -X POST "$URL/api/users" \
    -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
    -d "{\"username\":\"$1\",\"is_admin\":$2}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])'
}
TOK_ALICE=$(create_user alice true) \
  || { echo "FAIL(2 ACL 管理): bootstrap 建 alice 超管失败"; exit 1; }
TOK_BOB=$(create_user bob false) \
  || { echo "FAIL(2 ACL 管理): bootstrap 建 bob 失败"; exit 1; }
TOK_CAROL=$(create_user carol false) \
  || { echo "FAIL(2 ACL 管理): bootstrap 建 carol 失败"; exit 1; }
for t in "$TOK_ALICE" "$TOK_BOB" "$TOK_CAROL"; do
  [ ${#t} -eq 64 ] || { echo "FAIL(2 ACL 管理): 建号 token 应为 64 位 hex（得 ${#t} 位）"; exit 1; }
done

# alice 落三行 ACL（team:x 两角色 + team:tmp 抛弃行）
curl -sf -X PUT "$URL/api/acl/team:x" -H "authorization: Bearer $TOK_ALICE" \
  -H 'content-type: application/json' -d '{"user":"bob","role":"writer"}' >/dev/null \
  || { echo "FAIL(2 ACL 管理): alice PUT bob=writer 失败"; exit 1; }
curl -sf -X PUT "$URL/api/acl/team:x" -H "authorization: Bearer $TOK_ALICE" \
  -H 'content-type: application/json' -d '{"user":"carol","role":"reader"}' >/dev/null \
  || { echo "FAIL(2 ACL 管理): alice PUT carol=reader 失败"; exit 1; }
curl -sf -X PUT "$URL/api/acl/team:tmp" -H "authorization: Bearer $TOK_ALICE" \
  -H 'content-type: application/json' -d '{"user":"dave","role":"reader"}' >/dev/null \
  || { echo "FAIL(2 ACL 管理): alice PUT dave=reader（抛弃行）失败"; exit 1; }
# GET 全量核对（三行俱在；AclDto 字段序 scope,user,role）
curl -sf -H "authorization: Bearer $TOK_ALICE" "$URL/api/acl" -o "$WORK/acl1.json" \
  || { echo "FAIL(2 ACL 管理): alice GET /api/acl 失败"; exit 1; }
grep -q '{"scope":"team:x","user":"bob","role":"writer"}' "$WORK/acl1.json" \
  || { echo "FAIL(2 ACL 管理): 列表缺 bob=writer@team:x（得 $(cat "$WORK/acl1.json")）"; exit 1; }
grep -q '{"scope":"team:x","user":"carol","role":"reader"}' "$WORK/acl1.json" \
  || { echo "FAIL(2 ACL 管理): 列表缺 carol=reader@team:x"; exit 1; }
grep -q '{"scope":"team:tmp","user":"dave","role":"reader"}' "$WORK/acl1.json" \
  || { echo "FAIL(2 ACL 管理): 列表缺 dave=reader@team:tmp"; exit 1; }

# bob（非超管）管理面三操作均 403
C=$(code_of -H "authorization: Bearer $TOK_BOB" "$URL/api/acl")
[ "$C" = "403" ] || { echo "FAIL(2 ACL 管理): bob GET /api/acl 应 403（得 $C）"; exit 1; }
C=$(code_of -X PUT "$URL/api/acl/team:y" -H "authorization: Bearer $TOK_BOB" \
  -H 'content-type: application/json' -d '{"user":"bob","role":"admin"}')
[ "$C" = "403" ] || { echo "FAIL(2 ACL 管理): bob PUT /api/acl 应 403（得 $C）"; exit 1; }
C=$(code_of -X DELETE "$URL/api/acl/team:x?user=bob" -H "authorization: Bearer $TOK_BOB")
[ "$C" = "403" ] || { echo "FAIL(2 ACL 管理): bob DELETE /api/acl 应 403（得 $C）"; exit 1; }

# alice 删抛弃行（204 幂等）→ 列表复核：team:tmp 消失、team:x 两行保留
C=$(code_of -X DELETE "$URL/api/acl/team:tmp?user=dave" -H "authorization: Bearer $TOK_ALICE")
[ "$C" = "204" ] || { echo "FAIL(2 ACL 管理): alice DELETE 应 204（得 $C）"; exit 1; }
C=$(code_of -X DELETE "$URL/api/acl/team:tmp?user=dave" -H "authorization: Bearer $TOK_ALICE")
[ "$C" = "204" ] || { echo "FAIL(2 ACL 管理): DELETE 幂等应再 204（得 $C）"; exit 1; }
curl -sf -H "authorization: Bearer $TOK_ALICE" "$URL/api/acl" -o "$WORK/acl2.json" \
  || { echo "FAIL(2 ACL 管理): alice 复核 GET 失败"; exit 1; }
if grep -q 'team:tmp' "$WORK/acl2.json"; then
  echo "FAIL(2 ACL 管理): team:tmp 行应已删尽"; exit 1
fi
grep -q '"user":"bob","role":"writer"' "$WORK/acl2.json" \
  || { echo "FAIL(2 ACL 管理): 复核缺 bob=writer（矩阵抽检依赖）"; exit 1; }
grep -q '"user":"carol","role":"reader"' "$WORK/acl2.json" \
  || { echo "FAIL(2 ACL 管理): 复核缺 carol=reader"; exit 1; }
echo "  ACL 管理全通：超管增改删 + 列表核对 + 非超管三操作 403 + 幂等删 ✓"

echo "== 3) 矩阵抽检（writer 写通裁决 403 / reader 读通写 403 / personal 私有 / /mcp 硬化 / actor）=="
# bob(writer@team:x)：显式 scope 写入 201 + 编辑 200（actor=human:bob）
ID_TEAM=$(curl -sf -X POST "$URL/api/memories" -H "authorization: Bearer $TOK_BOB" \
  -H 'content-type: application/json' \
  -d '{"type":"semantic","body":"M9 矩阵抽检 writer 写入，锚点 m9matrix。","scope":"team:x"}' \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["scope"]=="team:x", d; print(d["id"])') \
  || { echo "FAIL(3 矩阵): bob 写 team:x 失败或 scope 非 team:x"; exit 1; }
curl -sf -X PATCH "$URL/api/memories/$ID_TEAM" -H "authorization: Bearer $TOK_BOB" \
  -H 'content-type: application/json' -H 'x-lingtai-actor: human:mallory' \
  -d '{"title":"M9矩阵-writer编辑"}' >/dev/null \
  || { echo "FAIL(3 矩阵): bob 编辑 team:x 失败"; exit 1; }
# bob 裁决 403（writer < admin）
C=$(code_of -X POST "$URL/api/memories/$ID_TEAM/status" \
  -H "authorization: Bearer $TOK_BOB" -H 'content-type: application/json' -d '{"status":"archived"}')
[ "$C" = "403" ] || { echo "FAIL(3 矩阵): bob 裁决应 403（得 $C）"; exit 1; }

# carol(reader@team:x)：读通（列表含 bob 条目）+ 写 403
curl -sf -H "authorization: Bearer $TOK_CAROL" "$URL/api/memories?scope=team:x" | grep -q "$ID_TEAM" \
  || { echo "FAIL(3 矩阵): carol 读 team:x 未命中 bob 条目"; exit 1; }
C=$(code_of -X POST "$URL/api/memories" -H "authorization: Bearer $TOK_CAROL" \
  -H 'content-type: application/json' \
  -d '{"type":"semantic","body":"reader 越权写","scope":"team:x"}')
[ "$C" = "403" ] || { echo "FAIL(3 矩阵): carol 写 team:x 应 403（得 $C）"; exit 1; }

# personal:bob 无行 → 私有默认：bob 本人写通、carol 单条读 403
ID_OWN=$(curl -sf -X POST "$URL/api/memories" -H "authorization: Bearer $TOK_BOB" \
  -H 'content-type: application/json' \
  -d '{"type":"episodic","body":"bob 个人库条目","scope":"personal:bob"}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])') \
  || { echo "FAIL(3 矩阵): bob 写 personal:bob 失败"; exit 1; }
C=$(code_of -H "authorization: Bearer $TOK_CAROL" "$URL/api/memories/$ID_OWN")
[ "$C" = "403" ] || { echo "FAIL(3 矩阵): carol 读 personal:bob 应 403（得 $C）"; exit 1; }

# 直挂 /mcp（M9-T4 硬化）：bob initialize 403 / alice（超管）200
C=$(code_of -X POST "$URL/mcp" -H "authorization: Bearer $TOK_BOB" \
  -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
  -d "$MCP_INIT")
[ "$C" = "403" ] || { echo "FAIL(3 矩阵): bob 直挂 /mcp 应 403（得 $C）"; exit 1; }
C=$(code_of -X POST "$URL/mcp" -H "authorization: Bearer $TOK_ALICE" \
  -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
  -d "$MCP_INIT")
[ "$C" = "200" ] || { echo "FAIL(3 矩阵): 超管直挂 /mcp 应 200（得 $C）"; exit 1; }

# actor 审计：bob 的编辑（带伪造头）→ versions 尾条 actor=human:bob（头被忽略）
LAST_ACTOR=$(curl -sf -H "authorization: Bearer $TOK_ALICE" "$URL/api/memories/$ID_TEAM/versions" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)[-1]["actor"])') \
  || { echo "FAIL(3 矩阵): versions 拉取失败"; exit 1; }
[ "$LAST_ACTOR" = "human:bob" ] \
  || { echo "FAIL(3 矩阵): versions 尾条 actor 应 human:bob（得 $LAST_ACTOR——伪造头未被忽略？）"; exit 1; }
stop_serve
echo "  矩阵抽检全通：writer 写/裁决 + reader 读/写 + personal 私有 + /mcp 403/200 + actor ✓"

# ============ 段 4：无鉴权模式（x-lingtai-actor 兼容 + ACL 面开放）============
echo "== 4) 无鉴权模式（x-lingtai-actor 头仍生效 + GET /api/acl 开放 200）=="
cat > "$WORK/serve3.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
data_dir = "$WORK/data3"
EOF
start_serve "$WORK/serve3.toml.in"

# 造一条 → PATCH 带 x-lingtai-actor 头 → versions 尾条记头值（M8 前行为）
ID3=$(curl -sf -X POST "$URL/api/memories" -H 'content-type: application/json' \
  -d '{"type":"semantic","body":"M9 无鉴权兼容条目，锚点 m9noauth。","scope":"personal:m9noauth"}' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])') \
  || { echo "FAIL(4 无鉴权): 造数失败"; exit 1; }
curl -sf -X PATCH "$URL/api/memories/$ID3" -H 'content-type: application/json' \
  -H 'x-lingtai-actor: human:m9hdr' -d '{"title":"无鉴权带头编辑"}' >/dev/null \
  || { echo "FAIL(4 无鉴权): PATCH 失败"; exit 1; }
LAST_ACTOR=$(curl -sf "$URL/api/memories/$ID3/versions" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)[-1]["actor"])') \
  || { echo "FAIL(4 无鉴权): versions 拉取失败"; exit 1; }
[ "$LAST_ACTOR" = "human:m9hdr" ] \
  || { echo "FAIL(4 无鉴权): versions 尾条 actor 应 human:m9hdr（得 $LAST_ACTOR）"; exit 1; }
# ACL 面开放口径：无鉴权（信任态）GET /api/acl 200（不设防——README 口径断言）
C=$(code_of "$URL/api/acl")
[ "$C" = "200" ] || { echo "FAIL(4 无鉴权): GET /api/acl 应开放 200（得 $C）"; exit 1; }
# 直挂 /mcp initialize：无鉴权不挂鉴权中间件 → 200（M10-B 终审实证行为
# 锁定——与段 3 多 token 模式的 bob 403 / alice 200 对照成全矩阵）
C=$(code_of -X POST "$URL/mcp" \
  -H 'content-type: application/json' -H 'accept: application/json, text/event-stream' \
  -d "$MCP_INIT")
[ "$C" = "200" ] || { echo "FAIL(4 无鉴权): POST /mcp 应 200（得 $C）"; exit 1; }
stop_serve
echo "  无鉴权全通：actor 头生效 + ACL 面开放 200 + /mcp 200 ✓"

# ============ 段 5：examples 收编（M22，spec §12.18 R-M22-3-③）============
# cargo test -p lingtai-cli --examples（M19 起验证必跑项进门）：examples
# 自带单测（convert_bench 离线转换），零 DSN/网络依赖——accept 环境（无
# PG）可直接跑；任一失败即 FAIL。
echo "== 5) examples 测试（cargo test -p lingtai-cli --examples，M22 收编）=="
cargo test -q -p lingtai-cli --examples \
  || { echo "FAIL(5 examples): cargo test -p lingtai-cli --examples 未全绿"; exit 1; }
echo "  examples 全绿：convert_bench 离线用例（零 DSN 依赖，无 PG 可跑）✓"

echo "ALL PASS"
