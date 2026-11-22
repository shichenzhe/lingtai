#!/usr/bin/env bash
# LingTai M31 验收：T0 原文回溯——REST GET /api/transcripts/:id 双语义端点
# + MCP mem_source 五件套（spec 2026-11-21-memory-tier-alignment-and-autoapproval
# §A4 / 主 spec §12.27，R-M31-1..6）。
# 四段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
# sqlite 单后端（沿 R-M5-8/R-M7/R-M8/R-M9/R-M30 裁定口径：双后端等价已由
# accept-m3 锁定，不设 PG 段）；无 LLM stub（回溯面纯读路径，dream 管道
# 不参与）。T2/T3 已有 21+ 条单测覆盖——本脚本定位是端到端冒烟回归契约，
# 断言选主干不求全。
#   1) REST 双语义  造 transcript 行（stable / drift 两代重捕获 / long /
#                   huge）+ 旧/新两代指针 → 行 id 直读 exact / 新格式哈希
#                   匹配 exact / 旧格式行 id 指针 exact / 哈希不等 changed
#                   （当前内容 + pointer_hash）/ 无会话行 200+missing /
#                   旧格式已消亡行 id（upsert 换代后）200+missing 与行 id
#                   路径同 id 404 的分层对照 / 行 id 无行 404 / 指针缺
#                   owner 400（含空串）/ owner 非请求者 404（防探测）/
#                   max_chars 钳制（10 → 截断+truncated / 0 → 钳 1 /
#                   24k+ 内容缺省 24000 截断 / 999999 越顶钳 24000）。
#   2) MCP 冒烟     同 serve 直挂 /mcp（DirectBackend 进程内路径；沿
#                   accept-m1 的 streamable-http 三步流——accept-m30 无
#                   MCP 冒烟先例，本段按 m1 手法补齐）：tools/list 五件
#                   套在列；mem_get sources_readable true/false 两态
#                   （additive 键与 DTO 键共存）；mem_source 聚合三态
#                   （stable 指针 exact 回原文 / drift 指针 changed+note+
#                   pointer_hash / ghost 指针 missing+note）；未命中 → null。
#   3) 他人行 404   多用户 serve（[server] auth_token 起 bootstrap 超管 +
#                   POST /api/users 建 alice/bob，沿 accept-m9 手法）：bob
#                   采集本人行 → bob 本人直读 200 exact（正向对照）/
#                   alice 读 bob 行 404（与无行 404 同形文案——越权 ≠ 不
#                   存在，不区分不泄漏）/ alice 携 ?owner=bob 指针 404
#                   （防探测）/ alice 携本人 owner 解析 bob 会话指针 200
#                   missing（跨 owner 不串读、不泄漏原文）/ alice 旧格式
#                   指针指向 bob 行 404（T2 评审 Major-1 行级守卫的端到端
#                   钉死）+ bob 携同指针 200 exact 正向对照 / 未认证 401。
# 说明：serve 沿 accept-m30 手法（固定口 18452/18453 空闲时优先 + 随机
#       兜底，mktemp 数据目录，不触碰 ./data）；transcript 行 id 经 sqlite
#       白盒直查（accept-m30 §5 events 直查同款——capture 恒 204 无体，
#       行 id 只在库内）；新格式指针哈希 = FNV-1a 64（与 core tpointer
#       content_hash16 同算法，python 复算并以标准向量自证）。
# §0 工具链门禁（沿 accept-m5/m9/m30）：fmt --check 与 clippy -D warnings
#       先于功能段跑——风格/静态告警不清零，后面的功能验收没有意义。
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="$PWD/target/debug/lingtai"
WORK=$(mktemp -d)

SRV=""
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

# 固定口优先（被占则随机）：$1=首选端口 → stdout=可用端口
fixed_or_free() {
  local p=$1 rc
  set +e
  curl -s -o /dev/null --connect-timeout 1 --max-time 2 "http://127.0.0.1:$p/"
  rc=$?
  set -e
  if [ "$rc" -eq 7 ]; then echo "$p"; else free_port; fi
}

# 就绪等待：GET 探活拿到任意 HTTP 响应即就绪（200/401/302 均可）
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

command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（白盒行 id 直查 / JSON 造数 / 断言依赖）"; exit 1; }

# ---- 小工具：哈希 / URL 编码 / 白盒行 id / capture 造数 / 取回断言 ----

# FNV-1a 64（16 位定宽小写 hex）——与 core tpointer::content_hash16 同算法
# （自证：foobar → 85944171f73967e8，core 单测同向量）
hash16() {
  python3 -c '
import sys
h = 0xcbf29ce484222325
for b in sys.argv[1].encode("utf-8"):
    h ^= b
    h = (h * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
print(f"{h:016x}")' "$1"
}
[ "$(hash16 foobar)" = "85944171f73967e8" ] \
  || { echo "FAIL(准备): hash16 与 core content_hash16 算法不符（自证向量失败）"; exit 1; }

# 指针串整体 URL 编码（`:` → %3A——指针进路径段的家法）
urlencode() {
  python3 -c 'import urllib.parse, sys; print(urllib.parse.quote(sys.argv[1], safe=""))' "$1"
}

# transcript 行 id 白盒直查（capture 恒 204 无体，行 id 只在库内；owner 过滤
# 收口到单行——upsert 后同 (owner, machine, session) 恒恰一行）
row_id_of() { # $1=数据目录 $2=machine $3=session $4=owner → stdout=行 id（空=无行/多行）
  python3 - "$1" "$2" "$3" "$4" <<'PY'
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute(
    "SELECT id FROM transcripts WHERE machine = ? AND session_id = ? AND owner = ?",
    (sys.argv[2], sys.argv[3], sys.argv[4])).fetchall()
print(rows[0][0] if len(rows) == 1 else "")
PY
}

# capture 造数（JSON 经 python 落盘再 --data-binary——中文/长文免引号地狱）
cap_json() { # $1=machine $2=session $3=content → $WORK/cap.json
  python3 - "$1" "$2" "$3" > "$WORK/cap.json" <<'PY'
import json, sys
print(json.dumps({"kind": "transcript", "payload": {
    "machine": sys.argv[1], "project": "lingtai", "session_id": sys.argv[2],
    "agent": "claude-code", "content": sys.argv[3]}}, ensure_ascii=False))
PY
}
capture() { # $1=machine $2=session $3=content [$4=bearer token] → 非 204 即 FAIL
  cap_json "$1" "$2" "$3"
  local code
  if [ "$#" -ge 4 ] && [ -n "$4" ]; then
    code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
      -H 'content-type: application/json' -H "authorization: Bearer $4" \
      --data-binary @"$WORK/cap.json")
  else
    code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
      -H 'content-type: application/json' --data-binary @"$WORK/cap.json")
  fi
  [ "$code" = "204" ] || { echo "FAIL(准备): capture $2 非 204（得 $code）"; exit 1; }
}

# 取回断言统一入口：body 落 outfile、stdout 回 HTTP code（token 可空）
fetch() { # $1=url $2=outfile $3=token(可空) → stdout=code
  if [ -n "${3:-}" ]; then
    curl -s -o "$2" -w '%{http_code}' -H "authorization: Bearer $3" "$1"
  else
    curl -s -o "$2" -w '%{http_code}' "$1"
  fi
}

# ============ 准备：无鉴权 serve A（owner 恒 default，主战场）============
cat > "$WORK/serve-a.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
data_dir = "$WORK/data"
EOF

SERVE_PORT=$(fixed_or_free 18452) \
  || { echo "FAIL(准备): 端口均被占用"; exit 1; }
URL="http://127.0.0.1:$SERVE_PORT"
sed "s|__PORT__|$SERVE_PORT|" "$WORK/serve-a.toml.in" > "$WORK/serve-a.toml"
"$BIN" -l info serve --config "$WORK/serve-a.toml" >"$WORK/serve-a.log" 2>&1 & SRV=$!
wait_http "$URL/api/index" "$WORK/serve-a.log" \
  || { echo "FAIL(准备): serve A 未就绪"; exit 1; }

# ---- 语料（锚点互斥防串扰；drift 两代制造哈希漂移，huge 钉缺省 24k 上限）----
MACHINE=m31acc
C_STABLE="M31 验收稳定会话原文：部署前必须跑 lingtai export 校验，锚点 m31stable。"
C_DRIFT_V1="M31 验收漂移会话第一代原文：旧口径统一用 npm，锚点 m31drift。"
C_DRIFT_V2="M31 验收漂移会话第二代原文：新口径已改为 pnpm 并记录迁移理由，锚点 m31drift。"
C_BOB="M31 多用户验收：bob 的私有会话原文，锚点 m31bob。"
C_LONG=$(python3 -c 'print("长" * 30, end="")')
C_HUGE=$(python3 -c 'print("巨" * 24010, end="")')

# 造数序：drift v1 先落库取行 id（v2 upsert 换代后 v1 行消亡——两代指针与
# 分层语义的素材）；stable/long/huge 各一次落库。
capture "$MACHINE" stable "$C_STABLE"
capture "$MACHINE" drift "$C_DRIFT_V1"
DRIFT_V1_ID=$(row_id_of "$WORK/data" "$MACHINE" drift default)
[ -n "$DRIFT_V1_ID" ] || { echo "FAIL(准备): drift v1 行 id 白盒反解失败"; exit 1; }
capture "$MACHINE" drift "$C_DRIFT_V2"
DRIFT_V2_ID=$(row_id_of "$WORK/data" "$MACHINE" drift default)
[ -n "$DRIFT_V2_ID" ] && [ "$DRIFT_V2_ID" != "$DRIFT_V1_ID" ] \
  || { echo "FAIL(准备): drift v2 行 id 反解失败或未换代（v1=$DRIFT_V1_ID v2=$DRIFT_V2_ID）"; exit 1; }
capture "$MACHINE" long "$C_LONG"
capture "$MACHINE" huge "$C_HUGE"
STABLE_ID=$(row_id_of "$WORK/data" "$MACHINE" stable default)
LONG_ID=$(row_id_of "$WORK/data" "$MACHINE" long default)
HUGE_ID=$(row_id_of "$WORK/data" "$MACHINE" huge default)
[ -n "$STABLE_ID" ] && [ -n "$LONG_ID" ] && [ -n "$HUGE_ID" ] \
  || { echo "FAIL(准备): stable/long/huge 行 id 白盒反解失败"; exit 1; }

# 两代指针（新格式哈希 = 内容 FNV-1a 64；旧格式末段 = 行 id）
H_STABLE=$(hash16 "$C_STABLE")
H_DRIFT_V1=$(hash16 "$C_DRIFT_V1")
H_BOB=$(hash16 "$C_BOB")
PTR_STABLE="lt:t:$MACHINE:stable:$H_STABLE"
PTR_DRIFT="lt:t:$MACHINE:drift:$H_DRIFT_V1"
PTR_GHOST="lt:t:$MACHINE:ghost:$(hash16 '从未落库的幽灵会话')"
PTR_LEGACY="lt:t:$MACHINE:2026-11-22:$STABLE_ID"
PTR_LEGACY_DEAD="lt:t:$MACHINE:2026-11-22:$DRIFT_V1_ID"
ENC_STABLE=$(urlencode "$PTR_STABLE")
ENC_DRIFT=$(urlencode "$PTR_DRIFT")
ENC_GHOST=$(urlencode "$PTR_GHOST")
ENC_LEGACY=$(urlencode "$PTR_LEGACY")
ENC_LEGACY_DEAD=$(urlencode "$PTR_LEGACY_DEAD")

# ============ 段 1：REST 双语义（无鉴权租户 default）============
echo "== 1) REST GET /api/transcripts/:id 双语义（行 id / 两代指针 / missing 分层 / 400 / 钳制）=="

# 1a 行 id 直读 exact：全键实值、无 pointer_hash 键
code=$(fetch "$URL/api/transcripts/$STABLE_ID" "$WORK/r1a.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): 行 id 直读应 200（得 $code）"; exit 1; }
C="$C_STABLE" ID="$STABLE_ID" python3 - "$WORK/r1a.json" <<'PY' || { echo "FAIL(1 REST): 行 id 直读 exact 形状不符（$(cat "$WORK/r1a.json")）"; exit 1; }
import json, os, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "exact", d
assert d["id"] == os.environ["ID"], d
assert d["owner"] == "default", d
assert d["machine"] == "m31acc" and d["session_id"] == "stable", d
assert d["project"] == "lingtai" and d["agent"] == "claude-code" and d["at"], d
assert d["content"] == os.environ["C"], d
assert d["truncated"] is False, d
assert "pointer_hash" not in d, "exact 响应不得带 pointer_hash 键"
PY
echo "  行 id 直读 exact（全键 + 无 pointer_hash）✓"

# 1b 新格式哈希匹配 exact（指针 URL 编码 + ?owner=）
code=$(fetch "$URL/api/transcripts/$ENC_STABLE?owner=default" "$WORK/r1b.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): 新格式哈希匹配应 200（得 $code）"; exit 1; }
C="$C_STABLE" python3 - "$WORK/r1b.json" <<'PY' || { echo "FAIL(1 REST): 新格式 exact 形状不符（$(cat "$WORK/r1b.json")）"; exit 1; }
import json, os, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "exact" and d["content"] == os.environ["C"], d
assert "pointer_hash" not in d, d
PY

# 1c 旧格式行 id 指针 exact（末段 ULID 回表，同走前缀分径）
code=$(fetch "$URL/api/transcripts/$ENC_LEGACY?owner=default" "$WORK/r1c.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): 旧格式指针应 200（得 $code）"; exit 1; }
C="$C_STABLE" python3 - "$WORK/r1c.json" <<'PY' || { echo "FAIL(1 REST): 旧格式 exact 形状不符（$(cat "$WORK/r1c.json")）"; exit 1; }
import json, os, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "exact" and d["content"] == os.environ["C"], d
assert "pointer_hash" not in d, d
PY
echo "  两代指针 exact（新格式哈希门控 / 旧格式行 id 回表）✓"

# 1d 哈希不等 changed：当前内容 + pointer_hash（指针旧哈希），不静默对照
code=$(fetch "$URL/api/transcripts/$ENC_DRIFT?owner=default" "$WORK/r1d.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): 哈希不等应 200（得 $code）"; exit 1; }
C="$C_DRIFT_V2" ID="$DRIFT_V2_ID" H="$H_DRIFT_V1" python3 - "$WORK/r1d.json" <<'PY' || { echo "FAIL(1 REST): changed 形状不符（$(cat "$WORK/r1d.json")）"; exit 1; }
import json, os, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "changed", d
assert d["content"] == os.environ["C"], "changed 应回当前最新行内容"
assert d["id"] == os.environ["ID"], "changed 应回 v2 新行 id"
assert d["pointer_hash"] == os.environ["H"], "changed 应附指针旧哈希"
PY
echo "  哈希不等 changed（当前内容 + v2 行 id + pointer_hash=旧哈希）✓"

# 1e 无会话行 200+missing（端点可达、内容缺席——与 404 分层，R-M31-3）
code=$(fetch "$URL/api/transcripts/$ENC_GHOST?owner=default" "$WORK/r1e.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): 无会话行指针应 200（得 $code）"; exit 1; }
python3 - "$WORK/r1e.json" <<'PY' || { echo "FAIL(1 REST): missing 形状不符（$(cat "$WORK/r1e.json")）"; exit 1; }
import json, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "missing", d
for k in ("id", "owner", "machine", "project", "session_id", "agent", "at", "content"):
    assert d[k] is None, f"missing 的 {k} 应为 null"
assert d["truncated"] is False, d
assert "pointer_hash" not in d, d
PY

# 1f 分层对照：旧格式指针指向已消亡行（upsert 换代）→ 200 missing；
# 同一行 id 走行 id 路径 → 404（资源身份不存在——两路径语义分层）
code=$(fetch "$URL/api/transcripts/$ENC_LEGACY_DEAD?owner=default" "$WORK/r1f.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): 已消亡行旧格式指针应 200 missing（得 $code）"; exit 1; }
grep -q '"status":"missing"' "$WORK/r1f.json" \
  || { echo "FAIL(1 REST): 已消亡行旧格式指针应 missing（得 $(cat "$WORK/r1f.json")）"; exit 1; }
code=$(fetch "$URL/api/transcripts/$DRIFT_V1_ID" "$WORK/r1f2.json")
[ "$code" = "404" ] || { echo "FAIL(1 REST): 已消亡行 id 直读应 404（得 $code）"; exit 1; }
code=$(fetch "$URL/api/transcripts/01ZZZZZZZZZZZZZZZZZZZZZZZZ" "$WORK/r1f3.json")
[ "$code" = "404" ] || { echo "FAIL(1 REST): 无行 id 应 404（得 $code）"; exit 1; }
grep -q '"error":"transcript 01ZZZZZZZZZZZZZZZZZZZZZZZZ not found"' "$WORK/r1f3.json" \
  || { echo "FAIL(1 REST): 404 文案不符（得 $(cat "$WORK/r1f3.json")）"; exit 1; }
echo "  missing 分层（指针无行 200+missing / 行 id 无行 404 同 id 分径对照）✓"

# 1g 指针缺 owner → 400（含空串）；owner 非请求者 → 404（防探测）
code=$(fetch "$URL/api/transcripts/$ENC_STABLE" "$WORK/r1g.json")
[ "$code" = "400" ] || { echo "FAIL(1 REST): 指针缺 owner 应 400（得 $code）"; exit 1; }
grep -q 'owner' "$WORK/r1g.json" && grep -q 'lt:t:' "$WORK/r1g.json" \
  || { echo "FAIL(1 REST): 400 文案应含 owner 与 lt:t: 指引（得 $(cat "$WORK/r1g.json")）"; exit 1; }
code=$(fetch "$URL/api/transcripts/$ENC_STABLE?owner=" "$WORK/r1g2.json")
[ "$code" = "400" ] || { echo "FAIL(1 REST): 空 owner 应 400（得 $code）"; exit 1; }
code=$(fetch "$URL/api/transcripts/$ENC_STABLE?owner=alice" "$WORK/r1g3.json")
[ "$code" = "404" ] || { echo "FAIL(1 REST): owner 非请求者应 404 防探测（得 $code）"; exit 1; }
echo "  owner 门（缺/空 400 + 他人 owner 404 防探测）✓"

# 1h max_chars 钳制：10 → 截断+truncated / 0 → 钳 1 / 缺省 24000 / 越顶钳 24000
code=$(fetch "$URL/api/transcripts/$LONG_ID?max_chars=10" "$WORK/r1h1.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): max_chars=10 应 200（得 $code）"; exit 1; }
python3 - "$WORK/r1h1.json" <<'PY' || { echo "FAIL(1 REST): max_chars=10 截断形状不符（$(cat "$WORK/r1h1.json")）"; exit 1; }
import json, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "exact", d
assert d["content"] == "长" * 10, d
assert d["truncated"] is True, d
PY
code=$(fetch "$URL/api/transcripts/$LONG_ID?max_chars=0" "$WORK/r1h2.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): max_chars=0 应 200（得 $code）"; exit 1; }
python3 - "$WORK/r1h2.json" <<'PY' || { echo "FAIL(1 REST): max_chars=0 应钳 1（$(cat "$WORK/r1h2.json")）"; exit 1; }
import json, sys
d = json.load(open(sys.argv[1]))
assert d["content"] == "长", d
assert d["truncated"] is True, d
PY
code=$(fetch "$URL/api/transcripts/$HUGE_ID" "$WORK/r1h3.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): huge 缺省应 200（得 $code）"; exit 1; }
python3 - "$WORK/r1h3.json" <<'PY' || { echo "FAIL(1 REST): 缺省 24k 钳制不符（$(cat "$WORK/r1h3.json")）"; exit 1; }
import json, sys
d = json.load(open(sys.argv[1]))
assert len(d["content"]) == 24000, len(d["content"])
assert d["truncated"] is True, d
PY
code=$(fetch "$URL/api/transcripts/$HUGE_ID?max_chars=999999" "$WORK/r1h4.json")
[ "$code" = "200" ] || { echo "FAIL(1 REST): max_chars 越顶应 200（得 $code）"; exit 1; }
python3 - "$WORK/r1h4.json" <<'PY' || { echo "FAIL(1 REST): max_chars 越顶钳 24000 不符（$(cat "$WORK/r1h4.json")）"; exit 1; }
import json, sys
d = json.load(open(sys.argv[1]))
assert len(d["content"]) == 24000, len(d["content"])
assert d["truncated"] is True, d
PY
echo "  max_chars 钳制（10 截断 / 0→1 / 缺省 24000 / 越顶钳 24000，truncated 如实）✓"

# ============ 段 2：MCP 冒烟（serve A 直挂 /mcp，DirectBackend 进程内路径）============
echo "== 2) MCP 冒烟（tools/list 五件套 + mem_get sources_readable + mem_source 三态聚合）=="

# 指针记忆（stable exact / drift changed / ghost missing 三态素材）+ 无指针对照记忆
python3 - > "$WORK/mem-req.json" <<PY
import json
print(json.dumps({
    "type": "episodic", "title": "M31 验收指针记忆",
    "body": "带三态可回溯指针的验收记忆正文",
    "scope": "personal:default", "tags": ["m31-accept"],
    "sources": ["$PTR_STABLE", "$PTR_DRIFT", "$PTR_GHOST"]}, ensure_ascii=False))
PY
code=$(curl -s -o "$WORK/mem-ptr.json" -w '%{http_code}' -X POST "$URL/api/memories" \
  -H 'content-type: application/json' --data-binary @"$WORK/mem-req.json")
[ "$code" = "201" ] || { echo "FAIL(2 MCP): 造指针记忆非 201（得 $code：$(cat "$WORK/mem-ptr.json")）"; exit 1; }
M_PTR=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$WORK/mem-ptr.json")
code=$(curl -s -o "$WORK/mem-plain.json" -w '%{http_code}' -X POST "$URL/api/memories" \
  -H 'content-type: application/json' \
  -d '{"type":"episodic","title":"M31 验收无指针记忆","body":"无指针对照正文","scope":"personal:default","tags":["m31-accept"]}')
[ "$code" = "201" ] || { echo "FAIL(2 MCP): 造对照记忆非 201（得 $code）"; exit 1; }
M_PLAIN=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$WORK/mem-plain.json")

# streamable-http 三步流（accept-m1 手法）：initialize（取 session id）→
# notifications/initialized → 逐 tools/call / tools/list
MCP_SID=""
mcp_init() {
  MCP_SID=$(curl -s --max-time 10 -D - -o "$WORK/mcp-init.txt" -X POST "$URL/mcp" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"acc","version":"0"}}}' \
    | awk 'tolower($1)=="mcp-session-id:"{print $2}' | tr -d '\r')
  [ -n "$MCP_SID" ] || return 1
  curl -s -o /dev/null -X POST "$URL/mcp" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -H "mcp-session-id: $MCP_SID" \
    -d '{"jsonrpc":"2.0","method":"notifications/initialized"}'
}
# 单次请求 → stdout=该请求的 result（SSE data 行解析取末个；id 恒 2——
# 每请求独立 POST，无并发在途）
mcp_result() { # $1=method $2=params-json
  curl -s --max-time 15 -X POST "$URL/mcp" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -H "mcp-session-id: $MCP_SID" \
    -d "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"$1\",\"params\":$2}" \
  | python3 -c '
import json, sys
results = []
for line in sys.stdin:
    if line.startswith("data:"):
        try:
            msg = json.loads(line[5:].strip())
        except Exception:
            continue
        if isinstance(msg, dict) and "result" in msg:
            results.append(msg["result"])
if not results:
    raise SystemExit(1)
print(json.dumps(results[-1], ensure_ascii=False))'
}
mcp_init || { echo "FAIL(2 MCP): /mcp initialize 三步流失败"; exit 1; }

# tools/list：五件套在列（M31 第五件 mem_source，跨任务契约）
TOOLS=$(mcp_result tools/list '{}') \
  || { echo "FAIL(2 MCP): tools/list 失败"; exit 1; }
echo "$TOOLS" | python3 -c '
import json, sys
names = sorted(t["name"] for t in json.load(sys.stdin)["tools"])
assert names == ["mem_add", "mem_capture", "mem_get", "mem_search", "mem_source"], names' \
  || { echo "FAIL(2 MCP): tools/list 应五件套含 mem_source（得 $TOOLS）"; exit 1; }
echo "  tools/list 五件套（mem_source 在列）✓"

# mem_get：sources_readable 两态（additive 键与 DTO 键 flatten 共存）
GOT=$(mcp_result tools/call "{\"name\":\"mem_get\",\"arguments\":{\"id\":\"$M_PTR\"}}") \
  || { echo "FAIL(2 MCP): mem_get 指针记忆调用失败"; exit 1; }
echo "$GOT" | ID="$M_PTR" SRC="$PTR_STABLE" python3 -c '
import json, os, sys
r = json.load(sys.stdin)
v = r["structuredContent"]
assert v["id"] == os.environ["ID"], v
assert v["sources_readable"] is True, v
assert os.environ["SRC"] in v["sources"], v
assert v["status"] == "pending" and v["body"], "DTO 原键与新键共存"' \
  || { echo "FAIL(2 MCP): mem_get sources_readable=true 形状不符（$GOT）"; exit 1; }
GOT=$(mcp_result tools/call "{\"name\":\"mem_get\",\"arguments\":{\"id\":\"$M_PLAIN\"}}") \
  || { echo "FAIL(2 MCP): mem_get 对照记忆调用失败"; exit 1; }
echo "$GOT" | python3 -c '
import json, sys
v = json.load(sys.stdin)["structuredContent"]
assert v["sources_readable"] is False, v' \
  || { echo "FAIL(2 MCP): mem_get sources_readable=false 形状不符（$GOT）"; exit 1; }
echo "  mem_get sources_readable 两态（true/false，与 DTO 键共存）✓"

# mem_source：三态聚合（exact 原文 / changed 当前+旧哈希+note / missing+note）
SRC=$(mcp_result tools/call "{\"name\":\"mem_source\",\"arguments\":{\"id\":\"$M_PTR\"}}") \
  || { echo "FAIL(2 MCP): mem_source 调用失败"; exit 1; }
echo "$SRC" | C_STABLE="$C_STABLE" C_V2="$C_DRIFT_V2" H="$H_DRIFT_V1" \
  P_STABLE="$PTR_STABLE" P_DRIFT="$PTR_DRIFT" P_GHOST="$PTR_GHOST" ID="$M_PTR" \
  python3 -c '
import json, os, sys
r = json.load(sys.stdin)
assert not r.get("isError"), r
v = r["structuredContent"]
mem = v["memory"]
assert mem["id"] == os.environ["ID"], v
assert mem["type"] == "episodic" and mem["scope"] == "personal:default", v
srcs = {s["pointer"]: s for s in v["sources"]}
assert len(srcs) == 3, v
e = srcs[os.environ["P_STABLE"]]
assert e["status"] == "exact" and e["content"] == os.environ["C_STABLE"], e
assert e["truncated"] is False and "note" not in e and "pointer_hash" not in e, e
e = srcs[os.environ["P_DRIFT"]]
assert e["status"] == "changed" and e["content"] == os.environ["C_V2"], e
assert e["pointer_hash"] == os.environ["H"], e
assert "已非编码时原文" in e["note"], e
e = srcs[os.environ["P_GHOST"]]
assert e["status"] == "missing" and "content" not in e, e
assert "不在库中" in e["note"], e' \
  || { echo "FAIL(2 MCP): mem_source 三态聚合不符（$SRC）"; exit 1; }

# mem_source 未命中 → null（与 mem_get 同契约：structuredContent 缺席、
# 正文 "null"）
SRC=$(mcp_result tools/call '{"name":"mem_source","arguments":{"id":"no-such-id"}}') \
  || { echo "FAIL(2 MCP): mem_source 未命中调用失败"; exit 1; }
echo "$SRC" | python3 -c '
import json, sys
r = json.load(sys.stdin)
assert not r.get("isError"), r
assert r.get("structuredContent") is None, r
texts = [c.get("text", "") for c in r.get("content", [])]
assert texts in ([], ["null"]), texts' \
  || { echo "FAIL(2 MCP): mem_source 未命中应 null（$SRC）"; exit 1; }
echo "  mem_source 三态聚合（exact/changed+note/missing+note）+ 未命中 null ✓"

# ============ 段 3：多用户 owner 门（他人行 404 / 防探测 / 行级守卫）============
echo "== 3) 多用户 owner 门（他人行 404 / 防探测 404 / 跨 owner missing / 行级守卫 / 401）=="

# 换 serve：A 停、B 起（auth_token 起 bootstrap 超管 → 建 alice/bob）
kill "$SRV" 2>/dev/null || true
wait "$SRV" 2>/dev/null || true
SRV=""
TOKEN="m31accept-4e19c07ab2d3"
cat > "$WORK/serve-b.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"
auth_token = "$TOKEN"

[storage]
data_dir = "$WORK/data2"
EOF
SERVE_PORT=$(fixed_or_free 18453) \
  || { echo "FAIL(3 owner 门): 端口均被占用"; exit 1; }
URL="http://127.0.0.1:$SERVE_PORT"
sed "s|__PORT__|$SERVE_PORT|" "$WORK/serve-b.toml.in" > "$WORK/serve-b.toml"
"$BIN" -l info serve --config "$WORK/serve-b.toml" >"$WORK/serve-b.log" 2>&1 & SRV=$!
wait_http "$URL/api/index" "$WORK/serve-b.log" \
  || { echo "FAIL(3 owner 门): serve B 未就绪"; exit 1; }

create_user() { # $1=username $2=is_admin → stdout=token（bootstrap 超管建号）
  curl -sf -X POST "$URL/api/users" \
    -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
    -d "{\"username\":\"$1\",\"is_admin\":$2}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])'
}
TOK_ALICE=$(create_user alice false) \
  || { echo "FAIL(3 owner 门): 建 alice 失败"; exit 1; }
TOK_BOB=$(create_user bob false) \
  || { echo "FAIL(3 owner 门): 建 bob 失败"; exit 1; }

# bob 采集本人行（owner=bob）；alice 全程不产 transcript 行
MB=m31bob
capture "$MB" sbob "$C_BOB" "$TOK_BOB"
BOB_ROW=$(row_id_of "$WORK/data2" "$MB" sbob bob)
[ -n "$BOB_ROW" ] || { echo "FAIL(3 owner 门): bob 行 id 白盒反解失败"; exit 1; }
PTR_BOB="lt:t:$MB:sbob:$H_BOB"
PTR_BOB_LEGACY="lt:t:$MB:2026-11-22:$BOB_ROW"
ENC_PTR_BOB=$(urlencode "$PTR_BOB")
ENC_BOB_LEGACY=$(urlencode "$PTR_BOB_LEGACY")

# 未认证 401（已认证全局门）
code=$(fetch "$URL/api/transcripts/$BOB_ROW" "$WORK/r3-0.json")
[ "$code" = "401" ] || { echo "FAIL(3 owner 门): 未认证应 401（得 $code）"; exit 1; }

# bob 本人正向对照：行 id 直读 200 exact
code=$(fetch "$URL/api/transcripts/$BOB_ROW" "$WORK/r3-1.json" "$TOK_BOB")
[ "$code" = "200" ] || { echo "FAIL(3 owner 门): bob 本人行应 200（得 $code）"; exit 1; }
C="$C_BOB" python3 - "$WORK/r3-1.json" <<'PY' || { echo "FAIL(3 owner 门): bob 本人 exact 形状不符（$(cat "$WORK/r3-1.json")）"; exit 1; }
import json, os, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "exact" and d["owner"] == "bob", d
assert d["content"] == os.environ["C"], d
PY
echo "  bob 本人直读 200 exact（正向对照）✓"

# alice 读 bob 行 404，与无行 404 同形文案（越权 ≠ 不存在，不区分不泄漏）
code=$(fetch "$URL/api/transcripts/$BOB_ROW" "$WORK/r3-2.json" "$TOK_ALICE")
[ "$code" = "404" ] || { echo "FAIL(3 owner 门): alice 读 bob 行应 404（得 $code）"; exit 1; }
code=$(fetch "$URL/api/transcripts/01ZZZZZZZZZZZZZZZZZZZZZZZZ" "$WORK/r3-3.json" "$TOK_ALICE")
[ "$code" = "404" ] || { echo "FAIL(3 owner 门): alice 无行 id 应 404（得 $code）"; exit 1; }
python3 - "$WORK/r3-2.json" "$WORK/r3-3.json" <<'PY' || { echo "FAIL(3 owner 门): 他人行与无行 404 应同形文案（$(cat "$WORK/r3-2.json") vs $(cat "$WORK/r3-3.json")）"; exit 1; }
import json, re, sys
a = json.load(open(sys.argv[1]))["error"]
b = json.load(open(sys.argv[2]))["error"]
# 同形：`transcript <请求 id> not found`——两案 id 不同但模板一致，且不含
# 任何行存在性/归属差异的信号（不区分不泄漏：越权 ≠ 不存在）
pat = re.compile(r"^transcript \S+ not found$")
assert pat.match(a) and pat.match(b), (a, b)
PY
echo "  他人行 404 与无行同形文案（防探测不区分）✓"

# alice 携 ?owner=bob → 404（防探测）；携本人 owner 解析 bob 会话 → 200 missing
code=$(fetch "$URL/api/transcripts/$ENC_PTR_BOB?owner=bob" "$WORK/r3-4.json" "$TOK_ALICE")
[ "$code" = "404" ] || { echo "FAIL(3 owner 门): alice 携他人 owner 应 404（得 $code）"; exit 1; }
code=$(fetch "$URL/api/transcripts/$ENC_PTR_BOB?owner=alice" "$WORK/r3-5.json" "$TOK_ALICE")
[ "$code" = "200" ] || { echo "FAIL(3 owner 门): alice 本人 owner 解析应 200（得 $code）"; exit 1; }
grep -q '"status":"missing"' "$WORK/r3-5.json" \
  || { echo "FAIL(3 owner 门): 跨 owner 会话指针应 missing 不串读（得 $(cat "$WORK/r3-5.json")）"; exit 1; }
if grep -q "$C_BOB" "$WORK/r3-5.json"; then
  echo "FAIL(3 owner 门): missing 响应不得泄漏 bob 原文"; exit 1
fi

# 行级守卫（T2 评审 Major-1 端到端）：alice 旧格式指针指向 bob 行 → 404；
# bob 携同指针 → 200 exact 正向对照
code=$(fetch "$URL/api/transcripts/$ENC_BOB_LEGACY?owner=alice" "$WORK/r3-6.json" "$TOK_ALICE")
[ "$code" = "404" ] || { echo "FAIL(3 owner 门): alice 旧格式指针指向 bob 行应 404（得 $code）"; exit 1; }
if grep -q "$C_BOB" "$WORK/r3-6.json"; then
  echo "FAIL(3 owner 门): 404 响应不得泄漏 bob 原文"; exit 1
fi
code=$(fetch "$URL/api/transcripts/$ENC_BOB_LEGACY?owner=bob" "$WORK/r3-7.json" "$TOK_BOB")
[ "$code" = "200" ] || { echo "FAIL(3 owner 门): bob 携旧格式指针应 200（得 $code）"; exit 1; }
grep -q '"status":"exact"' "$WORK/r3-7.json" \
  || { echo "FAIL(3 owner 门): bob 旧格式指针应 exact（得 $(cat "$WORK/r3-7.json")）"; exit 1; }
echo "  owner 门全通（防探测 404 / 跨 owner missing 不泄漏 / 行级守卫 404+正向对照 / 401）✓"

echo "ALL PASS"
