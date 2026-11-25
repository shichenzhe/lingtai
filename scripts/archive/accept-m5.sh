#!/usr/bin/env bash
#〔R-SCRPT-2 2026-11-25 用户裁定二轮精简：归档至 scripts/archive/（cargo e2e 覆盖充分面退出日常验证，内容零改动仅 cd 基准上移；复跑直接 bash 本路径）〕
# LingTai M5 验收：检索加权 + dream 升级/归并两级（Task 4；裁定 R-M5-8：四段
# sqlite 单后端即可——双后端等价已由 accept-m3 锁定，不设 PG 段）。
# 四段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
#   1) 加权检索      两条同分语义记忆（等长同构正文、仅甲/乙一字差 → 对查询
#                    词词频/文档频/长度范数全同 → BM25 精确平手）批准后只
#                    get 触后入者 B（单条读取顺带刷新 last_accessed_at，M1
#                    既有语义），先入者 A 从未访问（NULL → recency 无信号
#                    不加成）→ [search] 缺省温和权重（0.2/0.2/τ30，R-M5-3，
#                    配置整段不写、缺省原样参与）下 B 反超 A 排前；启动日志
#                    断言『search weighting enabled』在位。
#   2) 升级链        两个不同 session 各归档一条 transcript（同机跨场景）→
#                    dream encode（stub 固定回执）产出两条 active episodic
#                    （M30 自动批准，spec §B1；sources 带 lt:t: 指针）→
#                    下一轮升级级 BM25 互近邻聚类 + stub 判 upgrade →
#                    M30: 政策——upgrade 自动生效（spec §B1，推翻 M5「升级
#                    永不自动生效」）：semantic 提议直接 active（confidence
#                    0.6、sources=成员 lt:e: 指针）+ 同轮对账归档两原件
#                    （版本链 reason "upgraded to <semantic_id>"）+
#                    memories.approved 事件（pipeline=upgrade）——无 REST
#                    批准环节 → lingtai gen 产物含新规则标题与来源 id。
#   3) 归并链        两条近同义语义记忆（正文均含 m5merge 锚点）→ stub 判
#                    equivalent → M30（spec §B1）等价即并自动执行：早入者
#                    C 归档（reason "merge: superseded by D"，版本链快照
#                    可回滚）、后入者 D 保持 active、dream.merge 事件
#                    merged=1——无 conflict 队列/人工终审环节（软删归
#                    自动执行，B3）。
#   4) 幂等重跑      记录 (id,status) 全集快照 → dream 再空转 ≥3 轮（无新
#                    transcript、升级窗口无 active episodic、剩余近邻对全为
#                    near_miss）→ 全集逐位不变（零新建、零新置位）。
# 说明：serve 与假 LLM stub 均用随机端口（空闲预检 + 冲突换端口重试，沿
#       accept-m2/m3）；mktemp 数据目录，不触碰 ./data；dream 以
#       schedule_secs=1 驱动（沿 accept-m2 手法，不等待缺省 3600s），
#       [search]/[dream] upgrade_scan、merge_scan 全部吃缺省值——验收的就
#       是缺省行为；audit_sample=0（纠错级不掺和本脚本）。
#       stub 按 system prompt 分派回执（编码器/审计员/升格器/归并器四种）：
#       编码器回固定 episodic 条目（两会话各得一条同文语料 → 升级聚类互近邻）；
#       升格器回 upgrade=true 固定规则；归并器按 user 载荷里两条正文是否均含
#       m5merge 锚点判等价（验收等价对只此一对，其余近邻对一律不等价）。
# §0 工具链门禁（T-C2，沿 accept-m2/m3）：fmt --check 与 clippy -D warnings
#       先于功能段跑——风格/静态告警不清零，后面的功能验收没有意义。
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN="$PWD/target/debug/lingtai"
WORK=$(mktemp -d)

SRV=""
STUB=""
cleanup() { # 杀尽子进程并回收（回收避免 bash 退出时打 Terminated 噪音），再清临时目录
  kill ${SRV:-} ${STUB:-} 2>/dev/null || true
  wait ${SRV:-} ${STUB:-} 2>/dev/null || true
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

# ---- REST 小工具（$URL 为全局；scope 固定 personal:accept，免受缺省回填影响）----
rest_add() { # $1=type $2=title $3=body → stdout=新条目 ULID（建为 pending/0.5）
  curl -sf -X POST "$URL/api/memories" -H 'content-type: application/json' \
    -d "{\"type\":\"$1\",\"title\":\"$2\",\"body\":\"$3\",\"scope\":\"personal:accept\",\"tags\":[\"m5-accept\"]}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'
}
approve() { # $1=id：pending→active（REST 纯状态翻转；段 1 加权检索/段 3 归并
            # 链用——段 2 升级链 M30 起自动批准生效，无批准环节）
  curl -sf -o /dev/null -X POST "$URL/api/memories/$1/status" \
    -H 'content-type: application/json' -d '{"status":"active"}'
}
status_of() { # $1=id → stdout=当前状态串（解析失败输出空串，不炸 set -e）
  curl -s "$URL/api/memories/$1" | python3 -c '
import json, sys
try:
    print(json.load(sys.stdin)["status"])
except Exception:
    print("")'
}

# ---- 假 LLM stub（R-M2-13 手法：python3 stdlib threading http.server）----
# 按 system prompt 分派四种固定回执（chat/completions 形状）；归并器解析
# user 载荷 {"a":{...},"b":{...}}，两条正文均含 m5merge 锚点才判等价——
# 本脚本只有归并链造的等价对含该锚点，其余近邻对（同分孪生、升级链同文
# episodic 等）一律不等价（near_miss，不动状态）。
STUB_TITLE="灵台M5验收梦稿"
UPGRADE_TITLE="M5升级验收规则"

echo "== 准备) 假 LLM stub + serve（随机端口，缺省配置）=="
command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（假 LLM stub 依赖）"; exit 1; }
cat > "$WORK/llm_stub.py" <<'PY'
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ENCODE_MEM = json.dumps(
    [{"title": "灵台M5验收梦稿",
      "body": "M5 验收固定回执：两会话各自沉淀同一条升级链语料，锚点 m5up。",
      "tags": ["m5-accept"], "type": "episodic"}],
    ensure_ascii=False)
UPGRADE_VERDICT = json.dumps(
    {"upgrade": True, "title": "M5升级验收规则",
     "body": "跨会话重复印证的排查经验应当升格为语义规则长期复用。",
     "tags": ["m5-accept"]},
    ensure_ascii=False)

def merge_verdict(user):
    try:
        u = json.loads(user)
        a = (u.get("a") or {}).get("body", "")
        b = (u.get("b") or {}).get("body", "")
        if "m5merge" in a and "m5merge" in b:
            return json.dumps(
                {"equivalent": True, "reason": "两条正文均为 m5merge 等价锚点语料"},
                ensure_ascii=False)
    except Exception:
        pass
    return json.dumps({"equivalent": False, "reason": "近邻但非验收等价对"},
                      ensure_ascii=False)

class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        try:
            req = json.loads(raw or b"{}")
            system = req["messages"][0]["content"]
            user = req["messages"][1]["content"]
        except Exception:
            system, user = "", ""
        if "记忆升格器" in system:
            content = UPGRADE_VERDICT
        elif "记忆归并器" in system:
            content = merge_verdict(user)
        elif "记忆编码器" in system:
            content = ENCODE_MEM
        elif "记忆审计员" in system:
            content = json.dumps({"verdict": "consistent", "reason": "stub 固定一致"},
                                 ensure_ascii=False)
        else:
            content = "[]"
        body = json.dumps(
            {"choices": [{"message": {"role": "assistant", "content": content}}]},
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
    p=$(free_port) || { echo "FAIL(准备): 20 次随机端口均被占用"; exit 1; }
    log="$WORK/stub$attempt.log"
    python3 "$WORK/llm_stub.py" "$p" >"$log" 2>&1 & STUB=$!
    if wait_http "http://127.0.0.1:$p/" "$log"; then STUB_PORT=$p; return 0; fi
    echo "（stub 第 $attempt 次未就绪（端口 $p 疑似冲突），换端口重试）" >&2
    kill "$STUB" 2>/dev/null || true
    wait "$STUB" 2>/dev/null || true
    STUB=""
  done
  echo "FAIL(准备): LLM stub 3 次尝试均未就绪"; exit 1
}
start_stub

# serve 配置：mktemp 数据目录 + dream 1s 一轮（沿 accept-m2 手法）+
# audit_sample=0（纠错级不掺和）+ [llm.chat] 指向 stub（含 /v1 前缀）。
# [search] 三键与 [dream] upgrade_scan/merge_scan 全部缺省——M5 验收的
# 就是缺省行为（温和加权 0.2/0.2/τ30、升级窗口 2000、归并窗口 1000）。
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

start_serve() { # 随机端口起 serve（冲突换端口，至多 3 次）；成功置 URL
  local attempt log port i
  for attempt in 1 2 3; do
    port=$(free_port) || { echo "FAIL(准备): 20 次随机端口均被占用"; exit 1; }
    URL="http://127.0.0.1:$port"
    sed "s|__PORT__|$port|" "$WORK/serve.toml.in" > "$WORK/serve.toml"
    log="$WORK/serve$attempt.log"
    "$BIN" -l info serve --config "$WORK/serve.toml" >"$log" 2>&1 & SRV=$!
    if wait_http "$URL/api/index" "$log"; then
      # 能力日志（info 级）：M5-T1 缺省温和加权在位 + dream 调度器已起
      # （两行均在 bind 前后异步落盘，短暂轮询防竞态）
      for i in $(seq 15); do
        if grep -q "search weighting enabled" "$log" && grep -q "dream scheduler started" "$log"; then
          return 0
        fi
        sleep 0.2
      done
      echo "FAIL(准备): 启动日志缺『search weighting enabled』或『dream scheduler started』" >&2
      tail -8 "$log" >&2
      exit 1
    fi
    echo "（serve 第 $attempt 次未就绪（端口 $port 疑似冲突），换端口重试）" >&2
    kill "$SRV" 2>/dev/null || true
    wait "$SRV" 2>/dev/null || true
    SRV=""
  done
  echo "FAIL(准备): serve 3 次尝试均未就绪"; exit 1
}
start_serve

# ============ 段 1：加权检索（同分平手 + recency 信号重排）============
echo "== 1) 加权检索（同分平手，刚访问的排前）=="
# 等长同构正文仅甲/乙一字之差（沿 core 单测同分语料手法）→ BM25 精确平手；
# REST add 建为 pending/0.5（两条件全同），批准成 active（set_status 不触
# last_accessed_at），再只 get 触 B：B 有 recency 信号（≈满额 0.2 加成）、
# A 从未访问（NULL → 无信号）→ 缺省温和权重下 B 乘 1.3、A 乘 1.1，B 反超。
A_ID=$(rest_add semantic "M5验收-加权同分语料" \
  "M5 加权检索验收同分语料甲：数据库连接耗尽时优先加连接池上限，锚点 m5w。") \
  || { echo "FAIL(1 加权检索): 造同分语料 A 失败"; exit 1; }
B_ID=$(rest_add semantic "M5验收-加权同分语料" \
  "M5 加权检索验收同分语料乙：数据库连接耗尽时优先加连接池上限，锚点 m5w。") \
  || { echo "FAIL(1 加权检索): 造同分语料 B 失败"; exit 1; }
approve "$A_ID" || { echo "FAIL(1 加权检索): A 批准失败"; exit 1; }
approve "$B_ID" || { echo "FAIL(1 加权检索): B 批准失败"; exit 1; }
curl -sf -o /dev/null "$URL/api/memories/$B_ID" \
  || { echo "FAIL(1 加权检索): get 触 B（刷新 last_accessed_at）失败"; exit 1; }
ORDER=$(curl -s -G "$URL/api/search" --data-urlencode "q=m5w 连接 耗尽" \
  --data-urlencode "limit=10" \
  | python3 -c '
import json, sys
try:
    hits = json.load(sys.stdin)["hits"]
except Exception:
    raise SystemExit(1)
print(" ".join(h["id"] for h in hits[:2]))') \
  || { echo "FAIL(1 加权检索): /api/search 请求/解析失败"; exit 1; }
[ "$ORDER" = "$B_ID $A_ID" ] \
  || { echo "FAIL(1 加权检索): 同分平手下刚访问的 B 应排前（得『${ORDER}』，期望『$B_ID ${A_ID}』）"; exit 1; }
echo "  同分平手重排：B（刚访问）→ A（从未访问）✓"

# ============ 段 2：升级链（M30：跨场景 episodic → 自动批准 + 同轮归档 → gen）============
echo "== 2) 升级链（跨场景 episodic → 升格自动批准生效 + 同轮对账归档）=="
# 两个不同 session 各归档一条 transcript（SessionEnd hook 同一服务端路径；
# capture 按 (machine, session_id) upsert，不同 session = 两行 → 跨场景）
for S in s1 s2; do
  CODE=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
    -H 'content-type: application/json' \
    -d "{\"kind\":\"transcript\",\"payload\":{\"machine\":\"m5-accept\",\"project\":\"lingtai\",\"session_id\":\"m5-accept-$S\",\"agent\":\"claude-code\",\"content\":\"会话流水（${S}）：讨论 M5 升级链验收。决策：验收脚本沿 accept-m2 的 stub 与随机端口手法。\"}}")
  [ "$CODE" = "204" ] \
    || { echo "FAIL(2 升级链): capture $S 非 204（得 ${CODE}）"; exit 1; }
done

# encode 级（stub 固定回执）→ 两条 active episodic（M30 自动批准生效，
# spec §B1——Task 1 起 encode 直接产 active + memories.approved 事件）；
# M30 起升级级同 tick 紧随 encode（同轮调度），episodic 的 active 窗口仅
# 毫秒级——不再轮询 episodic 全集，从自动批准提议的 lt:e: sources 反解
# 两原件 id（指针解引用即验收面），原件三面（episodic / lt:t: transcript
# 指针 / 同轮归档）逐件断言
upgrade_active() { # active semantic（stub 升格标题 + lt:e: 来源指针）在位
  local n
  n=$(curl -s "$URL/api/memories?type=semantic&status=active" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    print(0); raise SystemExit
print(sum(1 for m in d if m.get("title") == "M5升级验收规则"
          and any(s.startswith("lt:e:") for s in m.get("sources", []))))')
  [ "$n" -ge 1 ]
}
wait_for "2 升级链" "升级级自动批准产出 active semantic 提议（M30）" upgrade_active
# 升级级：BM25 互近邻聚类（两会话同文语料）+ 跨场景资格 + stub 判 upgrade
# → M30: 政策——upgrade 自动生效（spec §B1，推翻 M5「升级永不自动生效」）：
# 提议直接 active（confidence 0.6）+ 同轮对账归档两原件，无 REST 批准环节。
# S_ID + 原件 id 反解：active semantic 恰一枚（stub 升格标题）、sources
# 恰两条 lt:e: 指针
IDS=$(curl -s "$URL/api/memories?type=semantic&status=active" | python3 -c '
import json, sys
d = json.load(sys.stdin)
hits = [m for m in d if m.get("title") == "M5升级验收规则"]
if len(hits) != 1:
    print(""); raise SystemExit
m = hits[0]
srcs = sorted(m.get("sources", []))
ok = m.get("confidence") == 0.6 and len(srcs) == 2 and \
    all(s.startswith("lt:e:") for s in srcs)
print(" ".join([m["id"]] + [s[len("lt:e:"):] for s in srcs]) if ok else "")')
set -- $IDS
[ "$#" -eq 3 ] \
  || { echo "FAIL(2 升级链): 提议字段不符（应恰一枚 conf 0.6 提议 + 两条 lt:e: 原件指针；得 $#: ${IDS}）"; exit 1; }
S_ID=$1; E1_ID=$2; E2_ID=$3

# 同轮对账（M30）：提议落库与归档间有毫秒级间隙，轮询等待两原件 archived
originals_archived() { # 两原件均 archived
  [ "$(status_of "$E1_ID")" = "archived" ] && [ "$(status_of "$E2_ID")" = "archived" ]
}
wait_for "2 升级链" "同轮对账归档两 episodic 原件（M30）" originals_archived
for E in "$E1_ID" "$E2_ID"; do
  curl -sf "$URL/api/memories/$E" | python3 -c '
import json, sys
m = json.load(sys.stdin)
assert m.get("type") == "episodic", "原件应为 episodic"
assert any(s.startswith("lt:t:m5-accept:") for s in m.get("sources", [])), \
    "episodic sources 缺 lt:t:m5-accept: transcript 指针"' \
    || { echo "FAIL(2 升级链): 原件 $E 应为带 lt:t:m5-accept: 指针的 episodic"; exit 1; }
  curl -s "$URL/api/memories/$E/versions" | grep -q "upgraded to $S_ID" \
    || { echo "FAIL(2 升级链): 原件 $E 版本链缺『upgraded to ${S_ID}』对账落款"; exit 1; }
done
# M30：memories.approved 审计事件（pipeline=upgrade）——serve 走 sqlite
# （$WORK/data/lingtai.db），python3 stdlib 直查 events 表 payload
python3 - "$WORK/data" "$S_ID" <<'PY' || { echo "FAIL(2 升级链): memories.approved 事件（pipeline=upgrade）缺失"; exit 1; }
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute("SELECT payload FROM events WHERE kind = 'memories.approved'").fetchall()
ok = any(json.loads(r[0]).get("memory_id") == sys.argv[2]
         and json.loads(r[0]).get("pipeline") == "upgrade"
         and json.loads(r[0]).get("reason") == "auto: upgrade"
         for r in rows)
raise SystemExit(0 if ok else 1)
PY

# gen 产物：active semantic 入规则文件（标题 + 来源 id）
LINGTAI_URL=$URL "$BIN" gen --target agents-md --out "$WORK/AGENTS.md" \
  >"$WORK/gen.log" 2>&1 \
  || { echo "FAIL(2 升级链): gen 失败"; tail -5 "$WORK/gen.log" >&2; exit 1; }
grep -q "$UPGRADE_TITLE" "$WORK/AGENTS.md" \
  || { echo "FAIL(2 升级链): AGENTS.md 缺升格规则标题（${UPGRADE_TITLE}）"; exit 1; }
grep -q "来源: $S_ID" "$WORK/AGENTS.md" \
  || { echo "FAIL(2 升级链): AGENTS.md 缺来源 id（${S_ID}）"; exit 1; }
echo "  升级链全通：提议（conf 0.6 + lt:e: 指针）→ M30 自动批准 active + 同轮归档 + approved 事件 → gen 收录 ✓"

# ============ 段 3：归并链（M30：等价对 → 早入者自动归档、后入者保留）====
echo "== 3) 归并链（M30：等价即并——早者 C 自动归档、后入者 D 保持 active）=="
# 两条近同义语义记忆（正文均含 m5merge 锚点 → stub 判等价）；C 先入、
# D 后入（中间隔一次批准往返，created_at（纳秒壁钟）严格递增 → 先后
# 判定确定），批准后进入归并级 active 窗口。M30 政策（spec §B1）：
# LLM 判等价即执行——早入者 C 版本链快照后归档（reason
# "merge: superseded by D"），后入者 D 不动（保留侧 active）；无
# conflict 队列环节，自动动作由 dream.merge 事件 merged 计数 + 版本链
# 快照可观测。
C_ID=$(rest_add semantic "M5验收-归并等价对" \
  "M5 归并链验收等价对甲：同一条规则在不同时间重复录入，保留其一即可，锚点 m5merge。") \
  || { echo "FAIL(3 归并链): 造等价对早者 C 失败"; exit 1; }
approve "$C_ID" || { echo "FAIL(3 归并链): C 批准失败"; exit 1; }
D_ID=$(rest_add semantic "M5验收-归并等价对" \
  "M5 归并链验收等价对乙：同一条规则在不同时间重复录入，保留其一即可，锚点 m5merge。") \
  || { echo "FAIL(3 归并链): 造等价对后入者 D 失败"; exit 1; }
approve "$D_ID" || { echo "FAIL(3 归并链): D 批准失败"; exit 1; }

merge_archived() { # M30：早者 C 被归并级自动归档（后入者 D 保留 active）
  [ "$(status_of "$C_ID")" = "archived" ]
}
wait_for "3 归并链" "归并级把早者 C 自动归档" merge_archived
[ "$(status_of "$D_ID")" = "active" ] \
  || { echo "FAIL(3 归并链): 后入者 D 应保持 active（得 $(status_of "$D_ID")）"; exit 1; }
curl -s "$URL/api/memories/$C_ID/versions" | grep -q "merge: superseded by $D_ID" \
  || { echo "FAIL(3 归并链): C 版本链缺『merge: superseded by ${D_ID}』幂等落款"; exit 1; }
# M30：dream.merge 事件 merged 计数（原 conflicts_flagged 更名）——serve
# 走 sqlite（$WORK/data/lingtai.db），python3 stdlib 直查 events 表 payload；
# 全部 dream.merge 事件 merged 计数之和恰 1（本脚本只此一对等价对）。
# T3 评审 Minor-1 竞态收口：早者归档先落、dream.merge 事件后落——毫秒级
# 间隙内直查会误判缺事件，断言包进 wait_for 轮询（状态断言已先行，此处
# 只等事件侧落地）。
merge_event_landed() {
  python3 - "$WORK/data" <<'PY'
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute("SELECT payload FROM events WHERE kind = 'dream.merge'").fetchall()
merged = sum(json.loads(r[0]).get("merged", 0) for r in rows)
raise SystemExit(0 if merged == 1 else 1)
PY
}
wait_for "3 归并链" "dream.merge 事件 merged 计数落地（归档先落、事件后落的间隙）" merge_event_landed
echo "  归并链全通：等价 → 早者 C 归档（superseded by ${D_ID}）+ 事件 merged=1，后入者 D 保持 active ✓"

# ============ 段 4：幂等重跑（dream 再空转数轮，零新建）============
echo "== 4) 幂等重跑（(id,status) 全集不变）=="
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
  || { echo "FAIL(4 幂等重跑): 快照一拉取失败"; exit 1; }
sleep 3.5 # schedule_secs=1 → ≥3 轮 encode/audit/upgrade/merge 全链重扫
SNAP2=$(snapshot_state) \
  || { echo "FAIL(4 幂等重跑): 快照二拉取失败"; exit 1; }
if [ "$SNAP1" != "$SNAP2" ]; then
  echo "FAIL(4 幂等重跑): dream 重跑后状态集漂移（零新建/零新置位被打破）："
  diff <(printf '%s\n' "$SNAP1") <(printf '%s\n' "$SNAP2") || true
  exit 1
fi
# 计数非空行（SNAP1 空串时显示 0 而非误报 1——纯展示边界，M6-B6 修正）
echo "  $(printf '%s' "$SNAP1" | grep -c . || true) 条记忆经数轮重扫逐位不变（零新建）✓"

echo "ALL PASS"
