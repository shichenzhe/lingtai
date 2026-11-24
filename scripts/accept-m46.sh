#!/usr/bin/env bash
# LingTai M46 验收：交接单（handoffs）端到端——跨用户全链 + 状态机/越权
# 对照 + 同人两例与 gen --machine 注入路由 + 零漂移对照（spec handoffs /
# §5，Task 1-6 已落的 REST/CLI 面）。五段全绿输出 ALL PASS、退出码 0；
# 任一失败立即 FAIL(段落) 退出，逐断言显式 PASS 计数、收尾输出总断言数。
# sqlite 单后端（沿 R-M5-8/R-M30 口径：双后端等价已由 core 等价套锁定，
# 不设 PG 段）；serve 子进程（tempdir + 随机端口 + trap 清理，照
# accept-m31）；无 LLM stub（l0 503 → gen 降级省段，正是零漂移素材）。
#   1) 起号         auth_token 起 bootstrap 超管 + POST /api/users 建
#                   alice/bob/carol（token 互异非空）；顺手落 carol 无单
#                   gen 基准（段 5 零漂移对照用——此刻全库无任何交接单）。
#   2) 跨用户全链   alice capture（mac-1/s1）→ 建单（note 四字段/docs
#                   快照/memory_snapshots/session_refs）→ bob 列表
#                   direction=in 见单（瘦身 DTO：docs_count/memory_count
#                   计数键、docs 全文缺席）→ bob accept → carol 读单 404
#                   → bob 下钻（行 id 直读 200 exact + lt:t: 指针径
#                   ?owner=alice 200——M46 解析后探针窄放行）→ alice done
#                   → 下钻双双 404（收权）+ 列表默认态收走 / status=done
#                   显式可见。
#   3) 状态机/越权  alice accept 403（可见但不持角色，与 404 分明）；
#                   pending 态 done 409；重复 accept 409；redirect
#                   old_to/new_to（另一张单：DTO 改派清空 to_machine/
#                   to_agent + 审计事件白盒直查 old_to/new_to，沿
#                   accept-m30 §5 events 直查手法）；decline reason 落
#                   详情 declined 键（单保持 pending）；C3 对照：alice
#                   建单引用 carol 会话 → bob 下钻 404（carol 本人 200
#                   正向对照——from_user 必须对位行主才放行，防洗白）。
#   4) 同人两例     machine 差异单合法（alice from_machine=mac-1
#                   to_machine=mac-2 → 201）+ 同工作位 400；gen
#                   --machine=mac-2 命中注入（AGENTS.md 含「发给我的活跃
#                   交接单」段 + 单据 id + from 工作位标注）/
#                   --machine=mac-1 不命中（grep 反断）/ 缺省命中
#                   （machine 维不限定恒匹配）。gen 于临时 cwd 跑缺省
#                   产出 AGENTS.md（不触碰仓库工作区）。
#   5) 零漂移对照   无单用户 carol gen 输出不含交接单小节（正则反断）
#                   + 与段 1 基准 diff 为空（交接单空集零追加铁则）。
# 指针形态沿 accept-m31：capture 恒 204 无体，行 id 经 sqlite 白盒直查，
# 新格式指针哈希 = FNV-1a 64（python 复算并以标准向量自证）。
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

PASS=0
pass() { PASS=$((PASS + 1)); echo "  PASS[$PASS] $1"; }
fail() { echo "FAIL($1): $2"; exit 1; }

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

cargo build -q -p lingtai-cli \
  || { echo "FAIL(准备): cargo build 失败"; exit 1; }

command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（JSON 造数 / 断言 / 白盒直查依赖）"; exit 1; }

# ---- 小工具（沿 accept-m31）：哈希 / URL 编码 / 白盒行 id / 造数 / 取回 ----

# FNV-1a 64（16 位定宽小写 hex）——与 core content_hash16 同算法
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
# 收口到单行——同 (owner, machine, session) 恒恰一行）
row_id_of() { # $1=数据目录 $2=machine $3=session $4=owner → stdout=行 id
  python3 - "$1" "$2" "$3" "$4" <<'PY'
import sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute(
    "SELECT id FROM transcripts WHERE machine = ? AND session_id = ? AND owner = ?",
    (sys.argv[2], sys.argv[3], sys.argv[4])).fetchall()
print(rows[0][0] if len(rows) == 1 else "")
PY
}

# capture 造数（JSON 经 python 落盘再 --data-binary——中文/引号免地狱）
cap_json() { # $1=machine $2=session $3=content → $WORK/cap.json
  python3 - "$1" "$2" "$3" > "$WORK/cap.json" <<'PY'
import json, sys
print(json.dumps({"kind": "transcript", "payload": {
    "machine": sys.argv[1], "project": "lingtai", "session_id": sys.argv[2],
    "agent": "claude-code", "content": sys.argv[3]}}, ensure_ascii=False))
PY
}
capture() { # $1=machine $2=session $3=content $4=token $5=失败段落标签
  cap_json "$1" "$2" "$3"
  local code
  code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
    -H 'content-type: application/json' -H "authorization: Bearer $4" \
    --data-binary @"$WORK/cap.json")
  [ "$code" = "204" ] || { echo "FAIL($5): capture $1/$2 非 204（得 $code）"; exit 1; }
}

# GET 取回断言统一入口：body 落 outfile、stdout 回 HTTP code
fetch() { # $1=url $2=outfile $3=token → stdout=code
  curl -s -o "$2" -w '%{http_code}' -H "authorization: Bearer $3" "$1"
}
# POST JSON：body 落 $WORK/resp.json、stdout 回 HTTP code
post_json() { # $1=url $2=bodyfile $3=token → stdout=code
  curl -s -o "$WORK/resp.json" -w '%{http_code}' -X POST "$1" \
    -H "authorization: Bearer $3" -H 'content-type: application/json' \
    --data-binary @"$2"
}
# POST 无体动作（accept/done/cancel/redirect 空体）：body 落 $WORK/resp.json
post_action() { # $1=url $2=token → stdout=code
  curl -s -o "$WORK/resp.json" -w '%{http_code}' -X POST "$1" \
    -H "authorization: Bearer $2"
}

# 建单 body 造数（note 四键齐由缺省值覆盖；docs/memory_snapshots 空数组；
# $5=session_refs JSON 原文——C3 引用他人会话等形态直给）
mk_body() { # $1=outfile $2=to_user [$3=from_machine] [$4=to_machine] [$5=refs]
  python3 - "$1" "$2" "${3:-}" "${4:-}" "${5:-[]}" <<'PY'
import json, sys
out, to, fm, tm, refs = sys.argv[1:6]
body = {"to_user": to,
        "note": {"state": "M46 验收状态", "decisions": "M46 验收决定",
                 "next_steps": "M46 验收待办", "pitfalls": "M46 验收坑"},
        "docs": [], "memory_snapshots": [], "session_refs": json.loads(refs)}
if fm:
    body["from_machine"] = fm
if tm:
    body["to_machine"] = tm
with open(out, "w") as f:
    json.dump(body, f, ensure_ascii=False)
PY
}

# 建单并回 id（201 门 + id 解析收口）
create_handoff() { # $1=bodyfile $2=token $3=段落标签 → stdout=id
  local code
  code=$(post_json "$URL/api/handoffs" "$1" "$2")
  [ "$code" = "201" ] \
    || fail "$3" "建单应 201（得 $code：$(cat "$WORK/resp.json")）"
  python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["id"])' "$WORK/resp.json"
}

# gen 跑法：临时 cwd（缺省产出 ./AGENTS.md，不触碰仓库工作区）+
# LINGTAI_URL/LINGTAI_TOKEN env 注入服务端与身份（resolve_client env 优先链）
genrun() { # $1=目录 $2=token 其余=gen 附加旗标 → stdout/stderr 落 $WORK/gen.log
  local dir=$1 tok=$2
  shift 2
  mkdir -p "$dir"
  (cd "$dir" && LINGTAI_URL="$URL" LINGTAI_TOKEN="$tok" \
    "$BIN" gen --target agents-md "$@") >"$WORK/gen.log" 2>&1
}

# ============ 段 1：起号（serve 子进程 + bootstrap 超管 + 三用户）============
echo "== 1) 起号（serve 子进程 + bootstrap 超管 + 建 alice/bob/carol）=="

TOKEN="m46accept-3f7c19b5e2a4"
SERVE_PORT=$(free_port) || { echo "FAIL(1 起号): 端口分配失败"; exit 1; }
URL="http://127.0.0.1:$SERVE_PORT"
cat > "$WORK/serve.toml" <<EOF
[server]
bind = "127.0.0.1:$SERVE_PORT"
auth_token = "$TOKEN"

[storage]
data_dir = "$WORK/data"
EOF
"$BIN" -l info serve --config "$WORK/serve.toml" >"$WORK/serve.log" 2>&1 & SRV=$!
wait_http "$URL/api/index" "$WORK/serve.log" \
  || { echo "FAIL(1 起号): serve 未就绪"; exit 1; }
pass "serve 子进程就绪（127.0.0.1:${SERVE_PORT}，tempdir 数据目录）"

create_user() { # $1=username $2=is_admin → stdout=token（bootstrap 超管建号）
  curl -sf -X POST "$URL/api/users" \
    -H "authorization: Bearer $TOKEN" -H 'content-type: application/json' \
    -d "{\"username\":\"$1\",\"is_admin\":$2}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])'
}
TOK_ALICE=$(create_user alice false) || { echo "FAIL(1 起号): 建 alice 失败"; exit 1; }
TOK_BOB=$(create_user bob false) || { echo "FAIL(1 起号): 建 bob 失败"; exit 1; }
TOK_CAROL=$(create_user carol false) || { echo "FAIL(1 起号): 建 carol 失败"; exit 1; }
[ -n "$TOK_ALICE" ] && [ -n "$TOK_BOB" ] && [ -n "$TOK_CAROL" ] \
  && [ "$TOK_ALICE" != "$TOK_BOB" ] && [ "$TOK_ALICE" != "$TOK_CAROL" ] \
  && [ "$TOK_BOB" != "$TOK_CAROL" ] \
  || { echo "FAIL(1 起号): 三用户 token 缺失或串号"; exit 1; }
pass "bootstrap 超管建 alice/bob/carol（token 互异非空）"

# 段 5 零漂移基准：此刻全库无任何交接单/记忆——carol gen 产出留档
genrun "$WORK/gen-carol" "$TOK_CAROL" \
  || fail "1 起号" "carol 基准 gen 跑失败（$(tail -3 "$WORK/gen.log" 2>/dev/null)）"
cp "$WORK/gen-carol/AGENTS.md" "$WORK/gen-baseline.md"
pass "carol 无单 gen 基准落档（段 5 零漂移对照用）"

# ============ 段 2：跨用户全链（建单 → 列表 → accept → 下钻 → done 收权）============
echo "== 2) 跨用户全链（建单 → bob 列表见单 → accept → 下钻 → done 收权）=="

C_ALICE="M46 验收交接会话原文：主线任务收尾状态与待办清单，锚点 m46alice。"
capture mac-1 s1 "$C_ALICE" "$TOK_ALICE" "2 全链"
ALICE_ROW=$(row_id_of "$WORK/data" mac-1 s1 alice)
[ -n "$ALICE_ROW" ] || fail "2 全链" "alice 行 id 白盒反解失败"
pass "alice capture mac-1/s1（行 id 白盒反解）"

# 建单 body（note 四字段 + docs 快照 + memory_snapshots + session_refs 全量形态）
python3 - > "$WORK/h1.json" <<'PY'
import json
print(json.dumps({
    "from_machine": "mac-1", "from_agent": "claude-code",
    "to_user": "bob",
    "note": {"state": "主线功能已实现，测试全绿待验收",
             "decisions": "存储口径统一 sqlite，PG 迁移留待下轮",
             "next_steps": "跑 accept-m46 全段后提交报告",
             "pitfalls": "双写窗口内不要动 schema"},
    "docs": [{"name": "runbook.md", "path": "docs/runbook.md",
              "content": "# 运行手册\n第一步先跑 doctor。"}],
    "memory_snapshots": [{"title": "验收要点", "body": "先跑 fmt 门禁再跑验收脚本"}],
    "session_refs": [{"machine": "mac-1", "session_id": "s1"}],
}, ensure_ascii=False))
PY
H1=$(create_handoff "$WORK/h1.json" "$TOK_ALICE" "2 全链")
python3 - "$WORK/resp.json" <<'PY' || fail "2 全链" "建单 DTO 形状不符（$(cat "$WORK/resp.json")）"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["from_user"] == "alice", "from_user 强制=请求者（body 不可声明）"
assert d["to_user"] == "bob" and d["status"] == "pending", d
assert d["from_machine"] == "mac-1" and d["from_agent"] == "claude-code", d
assert d["note"]["state"].startswith("主线"), d
assert d["docs"][0]["content"].startswith("# 运行手册"), d
assert d["memory_snapshots"][0]["title"] == "验收要点", d
assert d["session_refs"] == [{"machine": "mac-1", "session_id": "s1"}], d
assert d["accepted_at"] is None and d["closed_at"] is None, d
assert d["parent_handoff_id"] is None, d
PY
pass "alice 建单 201（from_user 强制=请求者 + 四 JSON 列往返 + 初态 pending）"

code=$(fetch "$URL/api/handoffs?direction=in&status=pending" "$WORK/lst.json" "$TOK_BOB")
[ "$code" = "200" ] || fail "2 全链" "bob 列表应 200（得 $code）"
H1="$H1" python3 - "$WORK/lst.json" <<'PY' || fail "2 全链" "bob 列表见单不符（$(cat "$WORK/lst.json")）"
import json, os, sys
rows = json.load(open(sys.argv[1]))
hit = [r for r in rows if r["id"] == os.environ["H1"]]
assert len(hit) == 1, rows
r = hit[0]
assert r["status"] == "pending" and r["to_user"] == "bob" and r["from_user"] == "alice", r
assert "docs" not in r and "memory_snapshots" not in r, "列表瘦身：全文键整体缺席"
assert r["docs_count"] == 1 and r["memory_count"] == 1, r
assert r["session_refs"] == [{"machine": "mac-1", "session_id": "s1"}], r
PY
pass "bob 列表 direction=in 见单（瘦身 DTO：docs_count/memory_count 计数键）"

code=$(post_action "$URL/api/handoffs/$H1/accept" "$TOK_BOB")
[ "$code" = "200" ] || fail "2 全链" "bob accept 应 200（得 $code）"
python3 - "$WORK/resp.json" <<'PY' || fail "2 全链" "accept 响应形状不符（$(cat "$WORK/resp.json")）"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "accepted" and d["accepted_at"], d
assert d["closed_at"] is None, d
PY
pass "bob accept（status=accepted + accepted_at 封戳）"

code=$(fetch "$URL/api/handoffs/$H1" "$WORK/resp.json" "$TOK_CAROL")
[ "$code" = "404" ] || fail "2 全链" "carol 读单应 404（得 $code）"
pass "carol GET 详情 404（非 from/to 与无行同义）"

code=$(fetch "$URL/api/transcripts/$ALICE_ROW" "$WORK/tr.json" "$TOK_BOB")
[ "$code" = "200" ] || fail "2 全链" "bob 行 id 直读 alice transcript 应 200（得 $code）"
C_ALICE="$C_ALICE" python3 - "$WORK/tr.json" <<'PY' || fail "2 全链" "行 id 直读形状不符（$(cat "$WORK/tr.json")）"
import json, os, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "exact" and d["owner"] == "alice", d
assert d["machine"] == "mac-1" and d["session_id"] == "s1", d
assert d["content"] == os.environ["C_ALICE"], d
PY
pass "bob 行 id 直读 alice transcript 200 exact（活跃单窄放行）"

# 指针径（新格式 = FNV-1a 64 内容哈希，accept-m31 同款白名单自证）
PTR_ALICE="lt:t:mac-1:s1:$(hash16 "$C_ALICE")"
ENC_ALICE=$(urlencode "$PTR_ALICE")
code=$(fetch "$URL/api/transcripts/$ENC_ALICE?owner=alice" "$WORK/tr2.json" "$TOK_BOB")
[ "$code" = "200" ] || fail "2 全链" "bob 指针径应 200（得 $code）"
C_ALICE="$C_ALICE" python3 - "$WORK/tr2.json" <<'PY' || fail "2 全链" "指针径形状不符（$(cat "$WORK/tr2.json")）"
import json, os, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "exact" and d["content"] == os.environ["C_ALICE"], d
assert d["owner"] == "alice", d
PY
pass "bob 指针径 ?owner=alice 200 exact（M46 解析后探针窄放行）"

code=$(post_action "$URL/api/handoffs/$H1/done" "$TOK_ALICE")
[ "$code" = "200" ] || fail "2 全链" "alice done 应 200（得 $code）"
python3 - "$WORK/resp.json" <<'PY' || fail "2 全链" "done 响应形状不符（$(cat "$WORK/resp.json")）"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "done" and d["closed_at"], d
assert d["accepted_at"], d
PY
pass "alice done（status=done + closed_at 封戳）"

code=$(fetch "$URL/api/handoffs?direction=in" "$WORK/lst2.json" "$TOK_BOB")
[ "$code" = "200" ] || fail "2 全链" "bob 默认列表应 200（得 $code）"
H1="$H1" python3 - "$WORK/lst2.json" <<'PY' || fail "2 全链" "默认列表应收走 done 单（$(cat "$WORK/lst2.json")）"
import json, os, sys
rows = json.load(open(sys.argv[1]))
assert not [r for r in rows if r["id"] == os.environ["H1"]], "done 单不入默认在手段"
PY
code=$(fetch "$URL/api/handoffs?direction=in&status=done" "$WORK/lst3.json" "$TOK_BOB")
[ "$code" = "200" ] || fail "2 全链" "bob status=done 列表应 200（得 $code）"
H1="$H1" python3 - "$WORK/lst3.json" <<'PY' || fail "2 全链" "status=done 显式态应可见（$(cat "$WORK/lst3.json")）"
import json, os, sys
rows = json.load(open(sys.argv[1]))
hit = [r for r in rows if r["id"] == os.environ["H1"]]
assert len(hit) == 1 and hit[0]["status"] == "done", rows
PY
pass "列表默认态收走 done 单、status=done 显式态可见"

code=$(fetch "$URL/api/transcripts/$ALICE_ROW" "$WORK/tr3.json" "$TOK_BOB")
[ "$code" = "404" ] || fail "2 全链" "done 后 bob 行 id 直读应 404（得 $code）"
code=$(fetch "$URL/api/transcripts/$ENC_ALICE?owner=alice" "$WORK/tr4.json" "$TOK_BOB")
[ "$code" = "404" ] || fail "2 全链" "done 后 bob 指针径应 404（得 $code）"
pass "done 收权：行 id 径与指针径双双 404"

# ============ 段 3：状态机/越权对照（403/409 + redirect/decline + C3）============
echo "== 3) 状态机/越权对照（alice accept 403 / 重复 accept 409 / redirect / decline / C3）=="

# H2：alice→bob（状态机对照素材，极简 body——空数组列合法）
mk_body "$WORK/h2.json" bob
H2=$(create_handoff "$WORK/h2.json" "$TOK_ALICE" "3 状态机")
code=$(post_action "$URL/api/handoffs/$H2/accept" "$TOK_ALICE")
[ "$code" = "403" ] || fail "3 状态机" "alice（from）accept 应 403（得 $code）"
grep -q "仅受赠人" "$WORK/resp.json" \
  || fail "3 状态机" "403 文案应指明仅受赠人（$(cat "$WORK/resp.json")）"
pass "alice accept 403（已认证且可见但不持角色，与 404 分明）"

code=$(post_action "$URL/api/handoffs/$H2/done" "$TOK_BOB")
[ "$code" = "409" ] || fail "3 状态机" "pending 态 done 应 409（得 $code）"
pass "pending 态 done 409（状态机拒，不走 400 通用表）"

code=$(post_action "$URL/api/handoffs/$H2/accept" "$TOK_BOB")
[ "$code" = "200" ] || fail "3 状态机" "bob accept 应 200（得 $code）"
code=$(post_action "$URL/api/handoffs/$H2/accept" "$TOK_BOB")
[ "$code" = "409" ] || fail "3 状态机" "重复 accept 应 409（得 $code）"
pass "bob accept 200 → 重复 accept 409（仅 pending 可接手一次）"

# H3：alice→bob（redirect 素材）——改派到 carol 后即撤单（收走 carol 收件箱）
mk_body "$WORK/h3.json" bob "" "" '[{"machine": "mac-9", "session_id": "s9"}]'
H3=$(create_handoff "$WORK/h3.json" "$TOK_ALICE" "3 状态机")
python3 - > "$WORK/rd.json" <<'PY'
import json
print(json.dumps({"to_user": "carol"}, ensure_ascii=False))
PY
code=$(post_json "$URL/api/handoffs/$H3/redirect" "$WORK/rd.json" "$TOK_ALICE")
[ "$code" = "200" ] || fail "3 状态机" "pending 态 from redirect 应 200（得 $code：$(cat "$WORK/resp.json")）"
python3 - "$WORK/resp.json" <<'PY' || fail "3 状态机" "redirect DTO 不符（$(cat "$WORK/resp.json")）"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["to_user"] == "carol", d
assert d["to_machine"] is None and d["to_agent"] is None, "改派须清空原受赠人工作位"
assert d["status"] == "pending", "改派不改状态"
PY
pass "redirect old_to=bob → new_to=carol（DTO 改派 + to_machine/to_agent 清空）"

python3 - "$WORK/data" "$H3" <<'PY' || fail "3 状态机" "redirected 审计事件 old_to/new_to 不符"
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute("SELECT payload FROM events WHERE kind = 'handoff.redirected'").fetchall()
hit = [json.loads(p) for (p,) in rows if json.loads(p).get("id") == sys.argv[2]]
assert hit, "handoff.redirected 事件缺"
d = hit[-1]
assert d.get("old_to") == "bob" and d.get("new_to") == "carol", d
assert d.get("from_user") == "alice" and d.get("to_user") == "carol", d
PY
pass "审计 handoff.redirected：old_to=bob / new_to=carol（events 白盒直查）"

code=$(post_action "$URL/api/handoffs/$H3/cancel" "$TOK_ALICE")
[ "$code" = "200" ] || fail "3 状态机" "alice cancel H3 应 200（得 $code）"
python3 - "$WORK/resp.json" <<'PY' || fail "3 状态机" "cancel 响应不符（$(cat "$WORK/resp.json")）"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "cancelled" and d["closed_at"], d
PY
pass "alice cancel H3 → cancelled（收走 carol 收件箱在手段，段 5 前置）"

# H4：alice→bob（decline 素材）——拒收是表态不改状态
mk_body "$WORK/h4.json" bob
H4=$(create_handoff "$WORK/h4.json" "$TOK_ALICE" "3 状态机")
python3 - > "$WORK/dc.json" <<'PY'
import json
print(json.dumps({"reason": "正在休假，下周才能接手，先转他人"}, ensure_ascii=False))
PY
code=$(post_json "$URL/api/handoffs/$H4/decline" "$WORK/dc.json" "$TOK_BOB")
[ "$code" = "200" ] || fail "3 状态机" "bob decline 应 200（得 $code）"
python3 - "$WORK/resp.json" <<'PY' || fail "3 状态机" "decline 响应不符（$(cat "$WORK/resp.json")）"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["status"] == "pending", "拒收不改状态"
PY
code=$(fetch "$URL/api/handoffs/$H4" "$WORK/d4.json" "$TOK_ALICE")
[ "$code" = "200" ] || fail "3 状态机" "alice 读 H4 详情应 200（得 $code）"
python3 - "$WORK/d4.json" <<'PY' || fail "3 状态机" "declined 键不符（$(cat "$WORK/d4.json")）"
import json, sys
d = json.load(open(sys.argv[1]))
assert d["declined"], "详情应带 declined additive 键"
assert d["declined"]["reason"] == "正在休假，下周才能接手，先转他人", d["declined"]
assert d["declined"]["at"], "declined.at 应为事件时间（非空）"
PY
pass "decline reason 落详情 declined 键（reason 往返 + at 封戳 + 单保持 pending）"

# C3 对照：alice 建单引用 carol 的会话 → bob 下钻 404（from_user 必须对位行主）
C_CAROL="M46 验收 C3 对照：carol 的私有会话原文，锚点 m46carol。"
capture mac-3 c1 "$C_CAROL" "$TOK_CAROL" "3 状态机"
CAROL_ROW=$(row_id_of "$WORK/data" mac-3 c1 carol)
[ -n "$CAROL_ROW" ] || fail "3 状态机" "carol 行 id 白盒反解失败"
code=$(fetch "$URL/api/transcripts/$CAROL_ROW" "$WORK/trc.json" "$TOK_CAROL")
[ "$code" = "200" ] || fail "3 状态机" "carol 本人行正向对照应 200（得 $code）"
mk_body "$WORK/h6.json" bob "" "" '[{"machine": "mac-3", "session_id": "c1"}]'
H6=$(create_handoff "$WORK/h6.json" "$TOK_ALICE" "3 状态机")
code=$(fetch "$URL/api/transcripts/$CAROL_ROW" "$WORK/trc2.json" "$TOK_BOB")
[ "$code" = "404" ] || fail "3 状态机" "C3：bob 借单下钻 carol 行应 404（得 $code）"
PTR_CAROL="lt:t:mac-3:c1:$(hash16 "$C_CAROL")"
ENC_CAROL=$(urlencode "$PTR_CAROL")
code=$(fetch "$URL/api/transcripts/$ENC_CAROL?owner=carol" "$WORK/trc3.json" "$TOK_BOB")
[ "$code" = "404" ] || fail "3 状态机" "C3：bob 指针径下钻 carol 行应 404（得 $code）"
pass "C3 对照：alice 建单引用 carol 会话，bob 下钻 404（行 id 径 + 指针径，carol 本人 200 正向对照）"

# ============ 段 4：同人两例（跨机合法 / 同工作位 400）+ gen 注入路由 ============
echo "== 4) 同人两例（machine 差异单合法 + 同工作位 400）+ gen 注入路由 =="

mk_body "$WORK/h5.json" alice mac-1 mac-2
H5=$(create_handoff "$WORK/h5.json" "$TOK_ALICE" "4 同人")
pass "同人跨机单合法（alice from_machine=mac-1 to_machine=mac-2 → 201）"

mk_body "$WORK/h5b.json" alice mac-1 mac-1
code=$(post_json "$URL/api/handoffs" "$WORK/h5b.json" "$TOK_ALICE")
[ "$code" = "400" ] || fail "4 同人" "同工作位建单应 400（得 $code）"
grep -q "同工作位" "$WORK/resp.json" \
  || fail "4 同人" "400 文案应指明同工作位拒绝（$(cat "$WORK/resp.json")）"
pass "同工作位 400（from==to 且 machine 未明确换新）"

# gen --machine=mac-2：to_machine=mac-2 命中 → 注入段 + 单据 id + from 标注
if genrun "$WORK/gen-mac2" "$TOK_ALICE" --machine=mac-2 \
  && [ -f "$WORK/gen-mac2/AGENTS.md" ]; then :; else
  fail "4 同人" "gen --machine=mac-2 跑失败（$(tail -3 "$WORK/gen.log" 2>/dev/null)）"
fi
pass "gen --machine=mac-2 跑通，产出缺省文件 AGENTS.md"
grep -q "发给我的活跃交接单" "$WORK/gen-mac2/AGENTS.md" \
  || fail "4 同人" "gen --machine=mac-2 应命中注入交接单段"
grep -q "单据: $H5" "$WORK/gen-mac2/AGENTS.md" \
  || fail "4 同人" "注入段应含 H5 单据 id"
grep -q "### alice@mac-1" "$WORK/gen-mac2/AGENTS.md" \
  || fail "4 同人" "注入段应含 from 工作位标注 alice@mac-1"
pass "gen --machine=mac-2 命中注入（交接单段 + 单据 id + from 标注）"

# gen --machine=mac-1：to_machine=mac-2 ≠ mac-1 → 不命中（grep 反断）
if genrun "$WORK/gen-mac1" "$TOK_ALICE" --machine=mac-1 \
  && [ -f "$WORK/gen-mac1/AGENTS.md" ]; then :; else
  fail "4 同人" "gen --machine=mac-1 跑失败（$(tail -3 "$WORK/gen.log" 2>/dev/null)）"
fi
if grep -q "发给我的活跃交接单" "$WORK/gen-mac1/AGENTS.md"; then
  fail "4 同人" "gen --machine=mac-1 不得命中（to_machine=mac-2 ≠ mac-1）"
fi
pass "gen --machine=mac-1 不命中（grep 反断：无交接单小节）"

# gen 缺省：machine 维不限定（None 恒匹配）→ 命中
genrun "$WORK/gen-def" "$TOK_ALICE" \
  || fail "4 同人" "gen 缺省跑失败（$(tail -3 "$WORK/gen.log" 2>/dev/null)）"
grep -q "发给我的活跃交接单" "$WORK/gen-def/AGENTS.md" \
  || fail "4 同人" "gen 缺省（不限定路由）应命中注入"
pass "gen 缺省命中（machine 维不限定恒匹配）"

# ============ 段 5：零漂移对照（无单用户 gen 不含交接单小节）============
echo "== 5) 零漂移对照（carol 无活跃单：正则反断 + 基准 diff 为空）=="

genrun "$WORK/gen-carol" "$TOK_CAROL" \
  || fail "5 零漂移" "carol gen 跑失败（$(tail -3 "$WORK/gen.log" 2>/dev/null)）"
if grep -q "发给我的活跃交接单" "$WORK/gen-carol/AGENTS.md"; then
  fail "5 零漂移" "无单用户 gen 输出不得含交接单小节"
fi
pass "正则反断：carol（无活跃单）gen 输出不含「发给我的活跃交接单」"

if ! diff -u "$WORK/gen-baseline.md" "$WORK/gen-carol/AGENTS.md" >"$WORK/gen.diff"; then
  fail "5 零漂移" "carol gen 与段 1 基准漂移（$(head -10 "$WORK/gen.diff")）"
fi
pass "基准 diff 为空：交接单空集零追加（缺省零漂移铁则）"

echo "ALL PASS（5 段 / $PASS 断言全绿）"
