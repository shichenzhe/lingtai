#!/usr/bin/env bash
#〔R-SCRPT-2 2026-11-25 用户裁定二轮精简：归档至 scripts/archive/（cargo e2e 覆盖充分面退出日常验证，内容零改动仅 cd 基准上移；复跑直接 bash 本路径）〕
# LingTai M7 验收：dream 衰减级 + /api/stats 统计 + PreCompact 注入（Task 4）。
# 三段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
# sqlite 单后端即可（沿 R-M5-8 裁定口径：双后端等价已由 accept-m3 锁定，
# 不设 PG 段）。
#   1) 衰减级        serve 无 [llm.chat]（衰减级纯规则无 LLM，调度器每
#                    tick 只跑 decay）+ [dream] 两级全开（90/180 缺省值）
#                    + schedule_secs=1。造三条超龄数据（REST 建 pending/0.5
#                    → 批准 → PATCH 调置信 → sqlite3 直改时间戳回拨——WAL
#                    库外部短写，busy_timeout 保护）：
#                    老低置信 episodic（conf 0.15、回拨 320d>hard）→ 软降
#                    0.135 且 <0.2 → 同轮硬提议 conflict（版本链 reason
#                    "decay candidate: <n>d unaccessed, confidence <0.2"）；
#                    老中置信 semantic（conf 0.5、回拨 91d：>soft 90 且
#                    <hard 180）→ 每轮 ×0.9 数值下降（0.5→0.45→…，地板
#                    0.1 钳制）但永不 hard（91<180）；
#                    老 user 型（conf 0.5、回拨 320d）→ 铁则不动（窗口在
#                    SQL 层即排除 user/feedback）。
#                    断言后重跑幂等：dream 再空转数轮，(id,status) 全集
#                    逐位不变（confidence 允许继续软降——不进快照，T1 报告
#                    concern 3 口径）。
#   2) stats         混合数据（六条四态 + 一条 transcript capture + 25 条
#                    probe 事件）→ GET /api/stats 全形状断言（顶层恰五键、
#                    memories 恰三键、by_type/by_status 计数与 total 及彼此
#                    一致、transcripts/vectors 计数、dream 恰五级——encode/
#                    audit/upgrade/merge 恒 null（无 chat 未落）+ decay 非
#                    null 且至少含报告三键、明细键存在时形状正确（段 1
#                    动作落库；R-M10-5 明细常态附带后断言透明修订——原
#                    "恰三键"为 controller 门禁惯例冻结件）、events_tail 恰
#                    20 条截断、每项恰 {kind,actor,at} 三键、最新在前）→
#                    UI /stats 200 含顶部导航链接与计数。
#   3) precompact    样例 stdin 喂 precompact.sh（R-M7-7 契约换轨后断言**纯
#                    文本**：stdout 含索引条目与两句指令行、无
#                    additionalContext 字样、不以 { 开头——JSON 形态即注入
#                    失效）；PATH 无 lingtai → exit 0 零输出（铁则 R-M7-4）；
#                    scope 索引为空 → 零输出；可执行位在位。
# 说明：serve 随机端口（空闲预检 + 冲突换端口重试，沿 accept-m2/m5）、
#       mktemp 数据目录不触碰 ./data、trap 全清零残留。全程读侧断言走
#       GET /api/memories 列表端点（不触 last_accessed_at 刷新——若用单条
#       GET 轮询会每 0.3s 把判龄刷回 0 天，decay tick 永不命中窗口）。
# §0 工具链门禁（沿 accept-m2/m5）：fmt --check 与 clippy -D warnings
#       先于功能段跑——风格/静态告警不清零，后面的功能验收没有意义。
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN="$PWD/target/debug/lingtai"
WORK=$(mktemp -d)
DB="$WORK/data/lingtai.db"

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

# 就绪等待：GET 探活拿到任意 HTTP 响应即就绪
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
# $3=判定函数名（退出 0 = 条件成立）；0.3s 间隔至多 55 次（≈16.5s），
# schedule_secs=1 下正常 1-2 轮内成立。
wait_for() {
  local seg=$1 desc=$2 fn=$3 i
  for i in $(seq 55); do
    if "$fn"; then return 0; fi
    sleep 0.3
  done
  echo "FAIL($seg): ${desc}（≈16.5s 内未成立）"
  exit 1
}

cargo build -q -p lingtai-cli

command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（时间回拨与 JSON 断言依赖）"; exit 1; }
command -v sqlite3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 sqlite3（超龄数据时间回拨依赖）"; exit 1; }

# ---- REST 小工具（$URL 为全局；scope 固定 personal:accept，免受缺省回填影响）----
rest_add() { # $1=type $2=title $3=body → stdout=新条目 ULID（建为 pending/0.5）
  curl -sf -X POST "$URL/api/memories" -H 'content-type: application/json' \
    -d "{\"type\":\"$1\",\"title\":\"$2\",\"body\":\"$3\",\"scope\":\"personal:accept\",\"tags\":[\"m7-accept\"]}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'
}
approve() { # $1=id：pending→active（REST 纯状态翻转）
  curl -sf -o /dev/null -X POST "$URL/api/memories/$1/status" \
    -H 'content-type: application/json' -d '{"status":"active"}'
}
# 读侧一律走列表端点（不触 last_accessed_at——单条 GET 会把判龄刷回 0 天，
# 轮询之下 decay tick 永不命中衰减窗口，见脚本头注释）
mem_field() { # $1=id $2=字段名 → stdout=字段值（解析失败输出空串，不炸 set -e）
  curl -s "$URL/api/memories?limit=1000" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
    print(next(m[sys.argv[2]] for m in d if m["id"] == sys.argv[1]))
except Exception:
    print("")' "$1" "$2"
}
status_of() { mem_field "$1" status; }
conf_of() { mem_field "$1" confidence; }
backdate() { # $1=id $2=天数：把 created_at 回拨并清 last_accessed_at（判龄回落
  # created_at；WAL 库外部短写，.timeout 防 serve 写锁冲突——dot 命令不产生
  # 结果行，与 PRAGMA 返回值不同）。更新行数非 1 即失败（id 不存在/库路径
  # 错都在此暴露）。
  local ts n
  ts=$(python3 -c 'import datetime,sys;print((datetime.datetime.now(datetime.timezone.utc)-datetime.timedelta(days=int(sys.argv[1]))).strftime("%Y-%m-%dT00:00:00.000000000Z"))' "$2")
  n=$(sqlite3 "$DB" -cmd ".timeout 5000" "UPDATE memories SET created_at='$ts', last_accessed_at=NULL WHERE id='$1'; SELECT changes();")
  [ "$n" = "1" ] || { echo "FAIL(1 衰减): 回拨 $1 未命中恰一行（changes=${n}）"; exit 1; }
}

echo "== 准备) serve（随机端口，无 [llm.chat]——衰减级纯规则照跑）=="
# serve 配置：mktemp 数据目录 + dream 1s 一轮（沿 accept-m2 手法）+
# 衰减两级全开（90/180 显式写出 = 验收的就是 M7 两级语义；audit_sample=0
# 纠错级不掺和——无 chat 时四级本就不跑，调度器每 tick 只跑 decay）。
cat > "$WORK/serve.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
data_dir = "$WORK/data"

[dream]
schedule_secs = 1
default_user = "accept"
audit_sample = 0
decay_soft_days = 90
decay_hard_days = 180
EOF

start_serve() { # 随机端口起 serve（冲突换端口，至多 3 次）；成功置 URL
  local attempt log port
  for attempt in 1 2 3; do
    port=$(free_port) || { echo "FAIL(准备): 20 次随机端口均被占用"; exit 1; }
    URL="http://127.0.0.1:$port"
    sed "s|__PORT__|$port|" "$WORK/serve.toml.in" > "$WORK/serve.toml"
    log="$WORK/serve$attempt.log"
    "$BIN" -l info serve --config "$WORK/serve.toml" >"$log" 2>&1 & SRV=$!
    if wait_http "$URL/api/index" "$log"; then return 0; fi
    echo "（serve 第 $attempt 次未就绪（端口 $port 疑似冲突），换端口重试）" >&2
    kill "$SRV" 2>/dev/null || true
    wait "$SRV" 2>/dev/null || true
    SRV=""
  done
  echo "FAIL(准备): serve 3 次尝试均未就绪"; exit 1
}
start_serve

# ============ 段 1：衰减级（软降数值 + 硬提议 + user 铁则 + 幂等重跑）============
echo "== 1) 衰减级（低置信→conflict / 中置信→confidence 下降 / user 型不动）=="
# 三条语料：低置信 episodic（PATCH 调 0.15——REST add 固定 0.5 无置信参）、
# 中置信 semantic（保 0.5）、user 型（铁则组）。回拨先 PATCH 后改时间戳
# （顺序反了会被 decay 先降几轮覆盖 0.15 目标值）。
LOW_ID=$(rest_add episodic "M7验收-衰减硬提议" \
  "M7 衰减验收低置信语料：长期无人访问的旧排查记录，锚点 m7decay。") \
  || { echo "FAIL(1 衰减): 造低置信 episodic 失败"; exit 1; }
approve "$LOW_ID" || { echo "FAIL(1 衰减): 低置信条批准失败"; exit 1; }
curl -sf -o /dev/null -X PATCH "$URL/api/memories/$LOW_ID" \
  -H 'content-type: application/json' -d '{"confidence": 0.15}' \
  || { echo "FAIL(1 衰减): PATCH 低置信条 confidence=0.15 失败"; exit 1; }
MID_ID=$(rest_add semantic "M7验收-衰减软降" \
  "M7 衰减验收中置信语料：超软窗口未超硬窗口的规则记忆，锚点 m7decay。") \
  || { echo "FAIL(1 衰减): 造中置信 semantic 失败"; exit 1; }
approve "$MID_ID" || { echo "FAIL(1 衰减): 中置信条批准失败"; exit 1; }
USR_ID=$(rest_add user "M7验收-user型不衰减" \
  "M7 衰减验收 user 型语料：用户长期偏好铁则永不衰减，锚点 m7decay。") \
  || { echo "FAIL(1 衰减): 造 user 型失败"; exit 1; }
approve "$USR_ID" || { echo "FAIL(1 衰减): user 型批准失败"; exit 1; }

# 回拨：低置信/user 320d（> hard 180）；中置信 91d（> soft 90 且 < hard 180
# ——只软降、永不硬提议，两级窗口区分度即此）
backdate "$LOW_ID" 320 || { echo "FAIL(1 衰减): 回拨低置信条失败"; exit 1; }
backdate "$MID_ID" 91 || { echo "FAIL(1 衰减): 回拨中置信条失败"; exit 1; }
backdate "$USR_ID" 320 || { echo "FAIL(1 衰减): 回拨 user 条失败"; exit 1; }

# 硬提议：低置信条一轮即 conflict（0.15×0.9=0.135<0.2 且 320d>180）
low_conflicted() { [ "$(status_of "$LOW_ID")" = "conflict" ]; }
wait_for "1 衰减" "低置信 episodic 被硬提议置 conflict" low_conflicted
curl -s "$URL/api/memories/$LOW_ID/versions" \
  | grep -qE 'decay candidate: [0-9]+d unaccessed, confidence <0\.2' \
  || { echo "FAIL(1 衰减): 低置信条版本链缺『decay candidate: <n>d unaccessed, confidence <0.2』reason"; exit 1; }

# 软降：中置信条每轮 ×0.9（0.5→0.45→…，地板 0.1 钳制）——数值下降且落点
# 恒在 [0.1, 0.45]（91d<180 永不 hard，状态保持 active）
mid_decayed() {
  local c s
  c=$(conf_of "$MID_ID"); s=$(status_of "$MID_ID")
  python3 -c 'import sys;c=float(sys.argv[1]);sys.exit(0 if 0.1<=c<=0.45 else 1)' "${c:-x}" \
    && [ "$s" = "active" ]
}
wait_for "1 衰减" "中置信 semantic confidence 数值下降（0.1≤c≤0.45 且 active）" mid_decayed
# 定格：单条 GET 顺带刷新 last_accessed_at（M1 既有语义）→ 该条判龄归零、
# 退出软级窗口——confidence 停在当前落点，dream 进入稳态零动作零事件
# （否则它会逐轮 ×0.9 约 16 轮到地板，期间每轮落一条 dream.decay 事件，
# 打破段 2 的 events_tail 首项与计数稳定）。
curl -sf -o /dev/null "$URL/api/memories/$MID_ID" \
  || { echo "FAIL(1 衰减): 定格中置信条（GET 刷 last_accessed_at）失败"; exit 1; }

# user 铁则：数轮扫描后仍 active 且 confidence 恒 0.5（从未被写）
sleep 3.5 # schedule_secs=1 → ≥3 轮衰减窗口重扫
[ "$(status_of "$USR_ID")" = "active" ] \
  || { echo "FAIL(1 衰减): user 型被置 $(status_of "$USR_ID")（铁则被破）"; exit 1; }
[ "$(conf_of "$USR_ID")" = "0.5" ] \
  || { echo "FAIL(1 衰减): user 型 confidence 漂移（得 $(conf_of "$USR_ID")，应恒 0.5）"; exit 1; }
[ "$(status_of "$MID_ID")" = "active" ] \
  || { echo "FAIL(1 衰减): 中置信条（91d<180）不应被硬提议（得 $(status_of "$MID_ID")）"; exit 1; }

# 幂等重跑：(id,status) 全集快照 → dream 再空转 ≥3 轮 → 逐位不变
# （conflict 置位退出 active 窗口不重置；中置信条 confidence 允许继续软降
# ——不进快照，T1 报告 concern 3 口径）
snapshot_state() { # 全库 (id,status) 对按 id 升序一行一条 → stdout
  curl -s "$URL/api/memories?limit=1000" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    raise SystemExit(1)
for m in sorted(d, key=lambda m: m["id"]):
    print(m["id"], m["status"])'
}
SNAP1=$(snapshot_state) \
  || { echo "FAIL(1 衰减): 快照一拉取失败"; exit 1; }
sleep 3.5
SNAP2=$(snapshot_state) \
  || { echo "FAIL(1 衰减): 快照二拉取失败"; exit 1; }
if [ "$SNAP1" != "$SNAP2" ]; then
  echo "FAIL(1 衰减): dream 重跑后状态集漂移（零新建/零新置位被打破）："
  diff <(printf '%s\n' "$SNAP1") <(printf '%s\n' "$SNAP2") || true
  exit 1
fi
echo "  衰减级全通：conflict 提议（reason 前缀）+ 软降数值 + user 铁则 + 幂等重跑 ✓"

# ============ 段 2：/api/stats 形状 + UI 统计页 ============
echo "== 2) stats（端点全形状 + 计数一致 + UI 页）=="
# 混合数据补齐（段 1 已有 conflict/active×2）：pending×2（add 不批准）、
# archived×1（批准→归档）→ 六条四态五型；一条 transcript capture（无 chat
# 不消费，transcripts 计数稳定）；25 条 probe 事件（非 transcript kind 照旧
# 追加 events 表）撑过 events_tail 的 20 条截断线。
P1_ID=$(rest_add episodic "M7验收-stats-pending-壹" "M7 stats 验收待审一，锚点 m7stats。") \
  || { echo "FAIL(2 stats): 造 pending episodic 失败"; exit 1; }
P2_ID=$(rest_add semantic "M7验收-stats-pending-贰" "M7 stats 验收待审二，锚点 m7stats。") \
  || { echo "FAIL(2 stats): 造 pending semantic 失败"; exit 1; }
A1_ID=$(rest_add procedural "M7验收-stats-archived" "M7 stats 验收归档条，锚点 m7stats。") \
  || { echo "FAIL(2 stats): 造 procedural 失败"; exit 1; }
approve "$A1_ID" || { echo "FAIL(2 stats): procedural 批准失败"; exit 1; }
curl -sf -o /dev/null -X POST "$URL/api/memories/$A1_ID/status" \
  -H 'content-type: application/json' -d '{"status":"archived"}' \
  || { echo "FAIL(2 stats): procedural 归档失败"; exit 1; }
CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
  -H 'content-type: application/json' \
  -d '{"kind":"transcript","payload":{"machine":"m7-accept","project":"lingtai","session_id":"m7-accept-s1","agent":"claude-code","content":"会话流水：M7 stats 验收。"}}')
[ "$CODE" = "204" ] \
  || { echo "FAIL(2 stats): transcript capture 非 204（得 ${CODE}）"; exit 1; }
for i in $(seq 25); do
  CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
    -H 'content-type: application/json' \
    -d "{\"kind\":\"probe\",\"payload\":{\"i\":$i}}")
  [ "$CODE" = "204" ] || { echo "FAIL(2 stats): probe capture $i 非 204（得 ${CODE}）"; exit 1; }
done

# 全形状断言：顶层恰五键；memories 恰三键且 total/by_type/by_status 计数
# 一致；transcripts=1 / vectors=0（无 embedder）；dream 恰五级——四级 null
# （无 chat 从未落事件）+ decay 非 null 且至少含报告三键、可选明细键存在
# 时形状正确（段 1 动作落库；R-M10-5 明细常态附带的透明修订）；events_tail
# 恰 20（25+ 条事件截断）、每项恰 {kind,actor,at}、最新在前（首项 probe）。
curl -sf "$URL/api/stats" -o "$WORK/stats.json" \
  || { echo "FAIL(2 stats): GET /api/stats 非 200"; exit 1; }
python3 - "$WORK/stats.json" <<'PY'
import json, sys
with open(sys.argv[1]) as f:
    d = json.load(f)
def die(msg):
    print(f"FAIL(2 stats): {msg}")
    raise SystemExit(1)
if set(d) != {"memories", "transcripts", "vectors", "dream", "events_tail"}:
    die(f"顶层键集不符（得 {sorted(d)}）")
m = d["memories"]
if set(m) != {"total", "by_type", "by_status"}:
    die(f"memories 键集不符（得 {sorted(m)}）")
if m["by_type"] != {"episodic": 2, "procedural": 1, "semantic": 2, "user": 1}:
    die(f"by_type 分布不符（得 {m['by_type']}）")
if m["by_status"] != {"active": 2, "archived": 1, "conflict": 1, "pending": 2}:
    die(f"by_status 分布不符（得 {m['by_status']}）")
if m["total"] != 6 or sum(m["by_type"].values()) != 6 or sum(m["by_status"].values()) != 6:
    die(f"计数不一致：total={m['total']} Σby_type={sum(m['by_type'].values())} Σby_status={sum(m['by_status'].values())}")
if d["transcripts"] != 1:
    die(f"transcripts 应 1（得 {d['transcripts']}）")
if d["vectors"] != 0:
    die(f"vectors 应 0——无 embedder（得 {d['vectors']}）")
dr = d["dream"]
if set(dr) != {"encode", "audit", "upgrade", "merge", "decay"}:
    die(f"dream 键集不符（得 {sorted(dr)}）")
for lvl in ("encode", "audit", "upgrade", "merge"):
    if dr[lvl] is not None:
        die(f"dream.{lvl} 应 null——无 chat 从未落事件（得 {dr[lvl]}）")
if not isinstance(dr["decay"], dict) or not {"soft_decayed", "hard_proposed", "skipped_floor"} <= set(dr["decay"]):
    die(f"dream.decay 应为段 1 落库报告且含报告三键（得 {dr['decay']}）")
for k in ("soft_decayed_ids", "hard_proposed_ids"):
    if k in dr["decay"]:
        v = dr["decay"][k]
        if not isinstance(v, list) or len(v) > 100 or not all(isinstance(x, str) for x in v):
            die(f"dream.decay.{k} 形状不符（应截断 100 的 memory_id 列表；得 {v!r}）")
    om = dr["decay"].get(f"{k}_omitted")
    if om is not None and (not isinstance(om, int) or isinstance(om, bool) or om < 0):
        die(f"dream.decay.{k}_omitted 形状不符（应非负溢出计数；得 {om!r}）")
tail = d["events_tail"]
if len(tail) != 20:
    die(f"events_tail 应恰 20（25+ 条事件截断；得 {len(tail)}）")
for i, e in enumerate(tail):
    if set(e) != {"kind", "actor", "at"}:
        die(f"events_tail[{i}] 键集不符（得 {sorted(e)}）")
if tail[0]["kind"] != "probe":
    die(f"events_tail 最新在前被破（首项 kind 得 {tail[0]['kind']}，应 probe）")
PY

# UI 统计页：200 + 顶部导航链接 + 计数在页
UICODE=$(curl -s -o "$WORK/stats.html" -w '%{http_code}' "$URL/stats")
[ "$UICODE" = "200" ] || { echo "FAIL(2 stats): UI /stats 非 200（得 ${UICODE}）"; exit 1; }
grep -qF '<a href="/stats">统计</a>' "$WORK/stats.html" \
  || { echo "FAIL(2 stats): UI /stats 缺顶部导航链接"; exit 1; }
grep -q "总览" "$WORK/stats.html" \
  || { echo "FAIL(2 stats): UI /stats 缺总览计数段"; exit 1; }
echo "  stats 全通：五键全形状 + 计数一致 + dream 回放 + tail 截 20 + UI 页 ✓"

# ============ 段 3：precompact.sh（R-M7-7 纯文本契约三态）============
echo "== 3) precompact（纯文本索引注入 + 铁则静默 + 可执行位）=="
HOOK="$PWD/integrations/claude-code/hooks/precompact.sh"
SAMPLE='{"session_id":"m7-accept","hook_event_name":"PreCompact","trigger":"manual","custom_instructions":null}'
[ -x "$HOOK" ] || { echo "FAIL(3 precompact): 脚本缺可执行位"; exit 1; }
# a) 有 lingtai + 有索引：纯文本输出（R-M7-7 换轨后契约——非 additionalContext
# JSON）：含两句指令行与索引条目；任何行不以 { 开头（{ 开头即被按 JSON 解析
# 丢弃，注入失效）；无 additionalContext 字样
set +e
OUT=$(echo "$SAMPLE" | PATH="$PWD/target/debug:$PATH" LINGTAI_URL="$URL" LINGTAI_USER=accept bash "$HOOK")
RC=$?
set -e
[ "$RC" -eq 0 ] || { echo "FAIL(3 precompact): 有索引态退出码非 0（得 ${RC}）"; exit 1; }
echo "$OUT" | grep -q "LingTai 记忆索引" \
  || { echo "FAIL(3 precompact): 输出缺索引标题行"; exit 1; }
echo "$OUT" | grep -q "生成压缩摘要时请保留这些记忆线索的引用" \
  || { echo "FAIL(3 precompact): 输出缺指令行（保留记忆线索）"; exit 1; }
echo "$OUT" | grep -q "mem_search / mem_get" \
  || { echo "FAIL(3 precompact): 输出缺指令行（深读工具）"; exit 1; }
echo "$OUT" | grep -q "memories/" \
  || { echo "FAIL(3 precompact): 输出缺索引条目（memories/ 行）"; exit 1; }
if echo "$OUT" | grep -q '^{'; then
  echo "FAIL(3 precompact): 输出含 { 开头的行——会被按 JSON 解析丢弃，注入失效"; exit 1
fi
if echo "$OUT" | grep -q "additionalContext"; then
  echo "FAIL(3 precompact): 输出含 additionalContext 字样（R-M7-7 已换轨纯文本）"; exit 1
fi
# b) PATH 无 lingtai：铁则静默 exit 0 零输出
set +e
N=$(echo "$SAMPLE" | env -i PATH=/usr/bin:/bin bash "$HOOK" | wc -c | tr -d ' ')
RC=$?
set -e
[ "$RC" -eq 0 ] && [ "$N" -eq 0 ] \
  || { echo "FAIL(3 precompact): PATH 无 lingtai 应静默 exit 0 零输出（rc=${RC}, ${N} 字节）"; exit 1; }
# c) scope 索引为空：不注入（零输出）
set +e
N=$(echo "$SAMPLE" | PATH="$PWD/target/debug:$PATH" LINGTAI_URL="$URL" LINGTAI_USER=ghost-empty bash "$HOOK" | wc -c | tr -d ' ')
RC=$?
set -e
[ "$RC" -eq 0 ] && [ "$N" -eq 0 ] \
  || { echo "FAIL(3 precompact): 空索引 scope 应零输出（rc=${RC}, ${N} 字节）"; exit 1; }
echo "  precompact 全通：纯文本索引+指令、无 JSON/additionalContext、铁则两态静默、可执行位 ✓"

echo "ALL PASS"
