#!/usr/bin/env bash
# LingTai M30 验收：四管道自动批准 + audit 三分支仲裁 + /review 观测面
# （spec 2026-11-21-memory-tier-alignment-and-autoapproval Part B，R-M30-1..12）。
# 五段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
# sqlite 单后端（沿 R-M5-8/R-M7/R-M8/R-M9 裁定口径：双后端等价已由
# accept-m3 锁定，不设 PG 段）。
#   1) encode 直批   stub 编码器按 transcript 锚点回执 → episodic 产出零
#                    人工直接 active（无 REST 批准调用）+ memories.approved
#                    事件（pipeline=encode、reason `auto: encode`）。
#   2) upgrade 直批  两 session 同文语料（锚点 m30up）→ 聚类 + stub 判
#                    upgrade → semantic 提议直接 active（conf 0.6、sources
#                    lt:e: 指针）+ 同轮对账归档两原件（`upgraded to <id>`）
#                    + memories.approved（pipeline=upgrade）。
#   3) merge 等价并  两条近同义 semantic（锚点 m30merge、REST 建后人工
#                    批准——merge 管道本身零人工）→ stub 判 equivalent →
#                    早入者 C 自动归档（`merge: superseded by D`、版本链
#                    可回滚）、后入者 D 保持 active、dream.merge 事件
#                    merged=1。
#   4) audit 三分支  ①contradictory+correction → 新条 active（沿旧条
#                    type/scope/sources）+ 旧条归档（`audit: superseded by
#                    <新id>`）+ memories.approved（pipeline=audit）；②无
#                    correction → 旧条归档（`audit: contradicted, no
#                    successor`）不产新条；④unverifiable → conflict 进
#                    /review 矛盾段（`audit: unverifiable, needs human
#                    review`）。
#   5) /review 观测  profile 归纳直接 active（lt:profile: 指针）后断言：
#                    页含「自动批准（dream）」段且逐行列出四 pipeline 的
#                    approved 事件（memory_id 行链）；队列构成收窄（B3）——
#                    pending 段空（四管道零人工）、矛盾段恰一条 unverifiable
#                    （无 merge/encode 产出混入）；events 直查 memories.
#                    approved 全 pipeline 覆盖 + `auto:` 前缀 + dream.merge
#                    merged 计数。
# 说明：serve 与假 LLM stub 沿 accept-m5 手法（随机端口为主、固定口
#       18450/18451 空闲时优先），mktemp 数据目录，不触碰 ./data；dream
#       schedule_secs=1 驱动；[dream] 全参数吃缺省（audit_sample=20 /
#       upgrade_scan / merge_scan / profile 开 / decay 90/180——验收的
#       就是缺省政策）；stub 按 system prompt 分派五种回执（编码器按
#       transcript 锚点产语料、审计员按记忆正文锚点回四值 verdict、
#       升格器只在簇载荷含 m30up 时判 true、归并器按双正文 m30merge
#       锚点判等价、画像归纳器回固定画像）。
# §0 工具链门禁（沿 accept-m5/m9）：fmt --check 与 clippy -D warnings
#       先于功能段跑——风格/静态告警不清零，后面的功能验收没有意义。
set -euo pipefail
cd "$(dirname "$0")/.."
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

# 固定口优先（被占则随机）：$1=首选端口 → stdout=可用端口
fixed_or_free() {
  local p=$1 rc
  set +e
  curl -s -o /dev/null --connect-timeout 1 --max-time 2 "http://127.0.0.1:$p/"
  rc=$?
  set -e
  if [ "$rc" -eq 7 ]; then echo "$p"; else free_port; fi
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

command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（假 LLM stub / events 直查依赖）"; exit 1; }

# ---- REST 小工具（$URL 全局；scope 固定 personal:accept，default_user 同名映射）----
rest_add() { # $1=type $2=title $3=body → stdout=新条目 ULID（建为 pending/0.5）
  curl -sf -X POST "$URL/api/memories" -H 'content-type: application/json' \
    -d "{\"type\":\"$1\",\"title\":\"$2\",\"body\":\"$3\",\"scope\":\"personal:accept\",\"tags\":[\"m30-accept\"]}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'
}
approve() { # $1=id：pending→active（REST 纯状态翻转；merge 链造数用——四管道本身零此环节）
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
# 列表 → 按 body 含锚点的首条 id（找不到输出空串）
id_by_anchor() { # $1=type $2=status $3=锚点
  curl -s "$URL/api/memories?type=$1&status=$2&limit=200" | ANCHOR="$3" python3 -c '
import json, os, sys
try:
    d = json.load(sys.stdin)
except Exception:
    raise SystemExit
hits = [m for m in d if os.environ["ANCHOR"] in m.get("body", "")]
print(hits[0]["id"] if len(hits) == 1 else "")'
}

# ---- 假 LLM stub（沿 accept-m5 手法：python3 stdlib threading http.server）----
# 按 system prompt 分派五种回执（chat/completions 形状）。锚点分派保证
# 五路验收条目互不串扰：编码器按 transcript 内容锚点产语料；审计员按记忆
# body 锚点回四值 verdict（contradictory+correction / contradictory /
# unverifiable / 默认 consistent）；升格器只在簇载荷含 m30up 时 upgrade=true；
# 归并器按两条正文均含 m30merge 判等价；画像归纳器回固定画像。
echo "== 准备) 假 LLM stub + serve（dream 全参数缺省，schedule 1s）=="
cat > "$WORK/llm_stub.py" <<'PY'
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def encode_items(user):
    # 各验收链锚点 → 固定回执；未含锚点的会话产出 []（不干扰断言面）。
    # 语料词汇刻意互斥（填充词不同款）：升级聚类 BM25 互近邻只在 m30up
    # 同文双子间连边（跨锚点共享词的 idf 被全窗拉塌，分阈 0.5 不过）。
    table = {
        "m30up": ("M30升级链语料", "数据库连接池耗尽时先扩上限再排查泄漏，锚点 m30up。"),
        "m30enc": ("M30编码直批条目", "本条记忆无需任何人工动作即已生效，锚点 m30enc。"),
        "m30corr": ("M30审计新代旧条目", "依赖管理口径与本仓库流水相矛盾，锚点 m30corr。"),
        "m30contra": ("M30审计作废条目", "部署脚本说法有误且无修正可提取，锚点 m30contra。"),
        "m30unv": ("M30审计不可核证条目", "归档策略依据在流水中找不到，锚点 m30unv。"),
    }
    for key, (title, body) in table.items():
        if key in user:
            return json.dumps(
                [{"title": title, "body": body, "tags": ["m30-accept"], "type": "episodic"}],
                ensure_ascii=False)
    return "[]"


def audit_verdict(user):
    # 记忆 body 锚点 → 四值 verdict（分支①/②/④各一条，其余默认一致）
    try:
        body = (json.loads(user).get("memory") or {}).get("body", "")
    except Exception:
        body = ""
    if "m30corr" in body:
        return json.dumps(
            {"verdict": "contradictory", "reason": "流水显示统一用 npm",
             "correction": "M30 审计修正正文：流水证实本仓库统一用 npm 管理依赖，锚点 m30fixed。"},
            ensure_ascii=False)
    if "m30contra" in body:
        return json.dumps(
            {"verdict": "contradictory", "reason": "流水显示陈述有误且无修正可提取"},
            ensure_ascii=False)
    if "m30unv" in body:
        return json.dumps({"verdict": "unverifiable", "reason": "流水中找不到依据"},
                          ensure_ascii=False)
    return json.dumps({"verdict": "consistent", "reason": "stub 固定一致"}, ensure_ascii=False)


def upgrade_verdict(user):
    # 全员 m30up 同文簇才判 true（确定性失败模式：混簇不升格，不误吞
    # 直批/审计条目）；其余簇（含跨锚点混簇）一律 false
    try:
        members = json.loads(user).get("memories") or []
        if members and all("m30up" in (m.get("body") or "") for m in members):
            return json.dumps(
                {"upgrade": True, "title": "M30升级验收规则",
                 "body": "跨场景重复印证的连接池排查经验应升格为语义规则长期复用。",
                 "tags": ["m30-accept"]},
                ensure_ascii=False)
    except Exception:
        pass
    return json.dumps({"upgrade": False}, ensure_ascii=False)


def merge_verdict(user):
    try:
        u = json.loads(user)
        a = (u.get("a") or {}).get("body", "")
        b = (u.get("b") or {}).get("body", "")
        if "m30merge" in a and "m30merge" in b:
            return json.dumps(
                {"equivalent": True, "reason": "两条正文均为 m30merge 等价锚点语料"},
                ensure_ascii=False)
    except Exception:
        pass
    return json.dumps({"equivalent": False, "reason": "近邻但非验收等价对"},
                      ensure_ascii=False)


PROFILE = json.dumps(
    {"profile": "M30 验收画像：偏好以锚点语料驱动验收，重视可回滚与事件可回放。", "tags": ["m30-accept"]},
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
        if "记忆编码器" in system:
            content = encode_items(user)
        elif "记忆审计员" in system:
            content = audit_verdict(user)
        elif "记忆升格器" in system:
            content = upgrade_verdict(user)
        elif "记忆归并器" in system:
            content = merge_verdict(user)
        elif "画像归纳器" in system:
            content = PROFILE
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

STUB_PORT=$(fixed_or_free 18451) \
  || { echo "FAIL(准备): 端口均被占用"; exit 1; }
python3 "$WORK/llm_stub.py" "$STUB_PORT" >"$WORK/stub.log" 2>&1 & STUB=$!
wait_http "http://127.0.0.1:$STUB_PORT/" "$WORK/stub.log" \
  || { echo "FAIL(准备): LLM stub 未就绪"; exit 1; }

# serve 配置：mktemp 数据目录 + dream 1s 一轮（沿 accept-m5 手法）+
# default_user=accept（encode 落 personal:accept 与 REST 造数同库）+
# [dream] 其余全缺省（audit_sample=20 / upgrade_scan / merge_scan /
# profile 开 / decay 90/180——验收的就是缺省政策）+ [llm.chat] 指 stub。
cat > "$WORK/serve.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"

[storage]
data_dir = "$WORK/data"

[dream]
schedule_secs = 1
default_user = "accept"

[llm.chat]
base_url = "http://127.0.0.1:$STUB_PORT/v1"
model = "stub-model"
EOF

SERVE_PORT=$(fixed_or_free 18450) \
  || { echo "FAIL(准备): 端口均被占用"; exit 1; }
URL="http://127.0.0.1:$SERVE_PORT"
sed "s|__PORT__|$SERVE_PORT|" "$WORK/serve.toml.in" > "$WORK/serve.toml"
"$BIN" -l info serve --config "$WORK/serve.toml" >"$WORK/serve.log" 2>&1 & SRV=$!
wait_http "$URL/api/index" "$WORK/serve.log" \
  || { echo "FAIL(准备): serve 未就绪"; exit 1; }
for i in $(seq 15); do
  grep -q "dream scheduler started" "$WORK/serve.log" && break
  sleep 0.2
done
grep -q "dream scheduler started" "$WORK/serve.log" \
  || { echo "FAIL(准备): 启动日志缺『dream scheduler started』"; tail -8 "$WORK/serve.log" >&2; exit 1; }

# 五路触发面：六条 transcript（升级链两条同文 + 直批/新代旧/作废/不可核证各一）
capture() { # $1=session 标识 $2=内容
  local code
  code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
    -H 'content-type: application/json' \
    -d "{\"kind\":\"transcript\",\"payload\":{\"machine\":\"m30-accept\",\"project\":\"lingtai\",\"session_id\":\"m30-$1\",\"agent\":\"claude-code\",\"content\":\"$2\"}}")
  [ "$code" = "204" ] || { echo "FAIL(准备): capture $1 非 204（得 $code）"; exit 1; }
}
capture up1 "会话流水：讨论 M30 升级链验收。语料锚点 m30up，升级链同文。"
capture up2 "会话流水：讨论 M30 升级链验收（另一场景）。语料锚点 m30up，升级链同文。"
capture enc "会话流水：讨论 M30 编码直批验收。语料锚点 m30enc。"
capture corr "会话流水：讨论依赖管理，流水证实统一用 npm。语料锚点 m30corr。"
capture contra "会话流水：讨论部署口径，流水与本条记忆相反。语料锚点 m30contra。"
capture unv "会话流水：讨论归档策略，流水中无本条依据。语料锚点 m30unv。"

# ============ 段 1：encode 自动批准（产出零人工直接 active）============
echo "== 1) encode 自动批准（episodic 直接 active + memories.approved）=="
enc_active() { # m30enc 条目 active 在场（无任何 REST 批准调用）
  [ -n "$(id_by_anchor episodic active m30enc)" ]
}
wait_for "1 encode" "m30enc episodic 零人工直接 active" enc_active
ENC_ID=$(id_by_anchor episodic active m30enc)
[ -n "$ENC_ID" ] || { echo "FAIL(1 encode): m30enc 条目 id 反解失败"; exit 1; }
curl -sf "$URL/api/memories/$ENC_ID" | python3 -c '
import json, sys
m = json.load(sys.stdin)
assert m.get("status") == "active", m.get("status")
assert m.get("type") == "episodic"
assert any(s.startswith("lt:t:m30-accept:m30-enc:") for s in m.get("sources", [])), \
    "encode 产物缺新格式 lt:t 指针"' \
  || { echo "FAIL(1 encode): 条目字段不符（status/sources）"; exit 1; }
echo "  encode 直批：episodic 零人工 active（lt:t: 指针）✓"

# ============ 段 2：upgrade 自动批准（提议 active + 同轮归档原件）============
echo "== 2) upgrade 自动批准（semantic 提议直接 active + 同轮对账归档）=="
upgrade_active() { # active semantic（stub 升格标题 + lt:e: 来源指针）在位
  local n
  n=$(curl -s "$URL/api/memories?type=semantic&status=active" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    print(0); raise SystemExit
print(sum(1 for m in d if m.get("title") == "M30升级验收规则"
          and any(s.startswith("lt:e:") for s in m.get("sources", []))))')
  [ "$n" -ge 1 ]
}
wait_for "2 upgrade" "升级级自动批准产出 active semantic 提议" upgrade_active
IDS=$(curl -s "$URL/api/memories?type=semantic&status=active" | python3 -c '
import json, sys
d = json.load(sys.stdin)
hits = [m for m in d if m.get("title") == "M30升级验收规则"]
if len(hits) != 1:
    print(""); raise SystemExit
m = hits[0]
srcs = sorted(m.get("sources", []))
ok = m.get("confidence") == 0.6 and len(srcs) == 2 and \
    all(s.startswith("lt:e:") for s in srcs)
print(" ".join([m["id"]] + [s[len("lt:e:"):] for s in srcs]) if ok else "")')
set -- $IDS
[ "$#" -eq 3 ] \
  || { echo "FAIL(2 upgrade): 提议字段不符（应恰一枚 conf 0.6 + 两条 lt:e: 原件指针；得 $#: ${IDS}）"; exit 1; }
UP_ID=$1; UP_E1=$2; UP_E2=$3
originals_archived() { # 两原件（m30up 双子）均同轮对账归档
  [ "$(status_of "$UP_E1")" = "archived" ] && [ "$(status_of "$UP_E2")" = "archived" ]
}
wait_for "2 upgrade" "同轮对账归档两 episodic 原件" originals_archived
for E in "$UP_E1" "$UP_E2"; do
  curl -s "$URL/api/memories/$E/versions" | grep -q "upgraded to $UP_ID" \
    || { echo "FAIL(2 upgrade): 原件 $E 版本链缺『upgraded to ${UP_ID}』落款"; exit 1; }
done
echo "  upgrade 直批：semantic active（conf 0.6 + lt:e:）+ 同轮归档 + 落款 ✓"

# ============ 段 3：merge 等价即并（早者自动归档、后者保留）============
echo "== 3) merge 等价即并（早者 C 自动归档 superseded by D、D 保持 active）=="
C_ID=$(rest_add semantic "M30验收-归并等价对" \
  "M30 归并验收等价对甲：同一条规则重复录入保留其一即可，锚点 m30merge。") \
  || { echo "FAIL(3 merge): 造等价对早者 C 失败"; exit 1; }
approve "$C_ID" || { echo "FAIL(3 merge): C 批准失败"; exit 1; }
D_ID=$(rest_add semantic "M30验收-归并等价对" \
  "M30 归并验收等价对乙：同一条规则重复录入保留其一即可，锚点 m30merge。") \
  || { echo "FAIL(3 merge): 造等价对后入者 D 失败"; exit 1; }
approve "$D_ID" || { echo "FAIL(3 merge): D 批准失败"; exit 1; }
merge_archived() { # 早者 C 被归并级自动归档（后入者 D 保留 active）
  [ "$(status_of "$C_ID")" = "archived" ]
}
wait_for "3 merge" "归并级把早者 C 自动归档" merge_archived
[ "$(status_of "$D_ID")" = "active" ] \
  || { echo "FAIL(3 merge): 后入者 D 应保持 active（得 $(status_of "$D_ID")）"; exit 1; }
curl -s "$URL/api/memories/$C_ID/versions" | grep -q "merge: superseded by $D_ID" \
  || { echo "FAIL(3 merge): C 版本链缺『merge: superseded by ${D_ID}』落款"; exit 1; }
echo "  merge 等价并：早者 C 归档（superseded by ${D_ID}）+ D 保持 active ✓"

# ============ 段 4：audit 三分支仲裁（新代旧 / 作废 / 不可核证兜底）============
echo "== 4) audit 三分支（①correction 新代旧 ②作废 ④unverifiable 兜底）=="
# ① contradictory + correction：新条 active（沿旧条 lt:t 指针）+ 旧条归档
corr_new_active() { # m30fixed 修正新条 active 在场
  [ -n "$(id_by_anchor episodic active m30fixed)" ]
}
wait_for "4 audit" "分支① correction 落新条 active" corr_new_active
FIX_ID=$(id_by_anchor episodic active m30fixed)
curl -sf "$URL/api/memories/$FIX_ID" | FIX_ID="$FIX_ID" python3 -c '
import json, sys
m = json.load(sys.stdin)
assert m.get("status") == "active", m.get("status")
assert m.get("type") == "episodic"
assert any(s.startswith("lt:t:m30-accept:m30-corr:") for s in m.get("sources", [])), \
    "修正新条应沿旧条 lt:t 指针"' \
  || { echo "FAIL(4 audit): 分支①新条字段不符"; exit 1; }
corr_old_gone() { # 旧条（m30corr）已归档且落款指向新条
  [ "$(status_of "$(id_by_anchor episodic archived m30corr)")" = "archived" ]
}
wait_for "4 audit" "分支①旧条归档（superseded by）" corr_old_gone
CORR_OLD=$(id_by_anchor episodic archived m30corr)
curl -s "$URL/api/memories/$CORR_OLD/versions" | grep -q "audit: superseded by $FIX_ID" \
  || { echo "FAIL(4 audit): 分支①旧条缺『audit: superseded by ${FIX_ID}』落款"; exit 1; }
# ② contradictory 无 correction：作废旧条、不产新条
contra_archived() {
  [ "$(status_of "$(id_by_anchor episodic archived m30contra)")" = "archived" ]
}
wait_for "4 audit" "分支②旧条作废归档（no successor）" contra_archived
CONTRA_ID=$(id_by_anchor episodic archived m30contra)
curl -s "$URL/api/memories/$CONTRA_ID/versions" | grep -q "audit: contradicted, no successor" \
  || { echo "FAIL(4 audit): 分支②缺『contradicted, no successor』落款"; exit 1; }
n_contra=$(curl -s "$URL/api/memories?type=episodic&limit=500" | python3 -c '
import json, sys
print(sum(1 for m in json.load(sys.stdin) if "m30contra" in m.get("body", "")))')
[ "$n_contra" = "1" ] \
  || { echo "FAIL(4 audit): 分支②不产新条（m30contra 全库应恰 1 条，得 $n_contra）"; exit 1; }
# ④ unverifiable：conflict 兜底进 /review（B2-3 安全阀）
unv_conflict() {
  [ "$(status_of "$(id_by_anchor episodic conflict m30unv)")" = "conflict" ]
}
wait_for "4 audit" "分支④unverifiable 置 conflict" unv_conflict
UNV_ID=$(id_by_anchor episodic conflict m30unv)
curl -s "$URL/api/memories/$UNV_ID/versions" | grep -q "audit: unverifiable, needs human review" \
  || { echo "FAIL(4 audit): 分支④缺『unverifiable, needs human review』落款"; exit 1; }
echo "  audit 三分支：①新代旧（${FIX_ID}）②作废（no successor）④兜底 conflict ✓"

# ============ 段 5：profile 直批 + /review 观测面 + events 直查 ============
echo "== 5) profile 直批 + /review 自动批准段 + 队列构成 + events 回放 =="
# profile 输入（user 型，REST 建后人工批准——造数；profile 管道本身零人工）
P_IN=$(rest_add user "M30验收-画像素材" \
  "M30 画像素材：偏好以锚点语料驱动验收。") \
  || { echo "FAIL(5 观测): 造画像素材失败"; exit 1; }
approve "$P_IN" || { echo "FAIL(5 观测): 画像素材批准失败"; exit 1; }
profile_active() { # 画像件 active 在场（lt:profile:accept 单键 upsert）
  local n
  n=$(curl -s "$URL/api/memories?type=user&status=active" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    print(0); raise SystemExit
print(sum(1 for m in d if "lt:profile:accept" in m.get("sources", [])
          and "M30 验收画像" in m.get("body", "")))')
  [ "$n" -ge 1 ]
}
wait_for "5 观测" "profile 归纳直接 active（lt:profile:accept）" profile_active
PROF_ID=$(curl -s "$URL/api/memories?type=user&status=active" | python3 -c '
import json, sys
d = json.load(sys.stdin)
hits = [m for m in d if "lt:profile:accept" in m.get("sources", [])]
print(hits[0]["id"] if len(hits) == 1 else "")')
[ -n "$PROF_ID" ] || { echo "FAIL(5 观测): 画像件 id 反解失败（应恰一条）"; exit 1; }
echo "  profile 直批：画像件 active（lt:profile:accept）✓"

# (d) /review 页：自动批准段在位且逐行列出 approved 事件（行链详情页）
curl -sf "$URL/review" -o "$WORK/review.html" \
  || { echo "FAIL(5 观测): /review 非 200"; exit 1; }
grep -q "自动批准（dream）" "$WORK/review.html" \
  || { echo "FAIL(5 观测): /review 缺『自动批准（dream）』段头"; exit 1; }
for row in "encode · auto: encode" "upgrade · auto: upgrade" "profile · auto: profile" "audit · auto: audit"; do
  grep -q "$row" "$WORK/review.html" \
    || { echo "FAIL(5 观测): 自动批准段缺事件行『${row}』"; exit 1; }
done
grep -q "href=\"/memories/$ENC_ID\"" "$WORK/review.html" \
  || { echo "FAIL(5 观测): 自动批准段缺 encode 产物行链（${ENC_ID}）"; exit 1; }
grep -q "href=\"/memories/$PROF_ID\"" "$WORK/review.html" \
  || { echo "FAIL(5 观测): 自动批准段缺画像件行链（${PROF_ID}）"; exit 1; }
# (e) 队列构成收窄（B3 降级断言）：矛盾段仅 unverifiable 类（恰一行矛盾
# 原因，落款 audit: unverifiable）——merge/encode/upgrade 产出不得混入；
# pending 段空（四管道零人工后无未裁 REST 行——本脚本 REST 造数全已批准）。
n_conflict_rows=$(grep -c "矛盾原因：" "$WORK/review.html" || true)
[ "$n_conflict_rows" = "1" ] \
  || { echo "FAIL(5 观测): 矛盾段应恰一条（unverifiable），得 ${n_conflict_rows} 行"; exit 1; }
grep -q "audit: unverifiable, needs human review" "$WORK/review.html" \
  || { echo "FAIL(5 观测): 矛盾段缺 unverifiable 落款"; exit 1; }
if grep -q "M30升级链语料\|M30升级验收规则\|M30编码直批条目\|merge: superseded by" "$WORK/review.html"; then
  echo "FAIL(5 观测): 矛盾/待审段混入 merge/encode/upgrade 类产出（B3 队列构成被打破）"; exit 1
fi
grep -q "暂无待审核记忆。" "$WORK/review.html" \
  || { echo "FAIL(5 观测): pending 段应空（四管道零人工）"; exit 1; }
echo "  /review 观测：自动批准段四 pipeline 事件行 + 队列构成（矛盾恰 1 条 unverifiable、pending 空）✓"

# events 直查（serve 走 sqlite：$WORK/data/lingtai.db，python3 stdlib）：
# memories.approved 覆盖 encode/upgrade/profile/audit 四 pipeline、
# memory_id/reason（`auto:` 前缀）字段齐、merge 不产 approved（R-M30-10
# 补充口径——merge 自动归档旧条、不产新批准）；dream.merge merged=1
# （归档先落、事件后落的间隙——沿 accept-m5 T3 评审竞态收口，轮询断言）。
approved_events_ok() {
  python3 - "$WORK/data" "$ENC_ID" "$UP_ID" "$PROF_ID" "$FIX_ID" <<'PY'
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute(
    "SELECT payload FROM events WHERE kind = 'memories.approved'").fetchall()
want = {"encode": sys.argv[2], "upgrade": sys.argv[3],
        "profile": sys.argv[4], "audit": sys.argv[5]}
by_pipeline = {}
for (p,) in rows:
    d = json.loads(p)
    by_pipeline.setdefault(d.get("pipeline"), set()).add(d.get("memory_id"))
for pipeline, mid in want.items():
    if mid not in by_pipeline.get(pipeline, set()):
        raise SystemExit(1)
raise SystemExit(0)
PY
}
wait_for "5 观测" "memories.approved 覆盖四 pipeline（encode/upgrade/profile/audit）" approved_events_ok
merge_event_landed() { # dream.merge merged 计数之和恰 1（本脚本只此一对等价对）
  python3 - "$WORK/data" <<'PY'
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute("SELECT payload FROM events WHERE kind = 'dream.merge'").fetchall()
merged = sum(json.loads(r[0]).get("merged", 0) for r in rows)
raise SystemExit(0 if merged == 1 else 1)
PY
}
wait_for "5 观测" "dream.merge 事件 merged 计数落地（归档先落、事件后落的间隙）" merge_event_landed
python3 - "$WORK/data" <<'PY' || { echo "FAIL(5 观测): memories.approved payload 字段/前缀不符"; exit 1; }
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
rows = conn.execute(
    "SELECT actor, payload FROM events WHERE kind = 'memories.approved'").fetchall()
assert rows, "memories.approved 事件缺"
pipelines = set()
for actor, p in rows:
    d = json.loads(p)
    assert actor == "dream", actor
    assert d.get("memory_id") and d.get("pipeline"), d
    assert str(d.get("reason", "")).startswith("auto: "), d
    pipelines.add(d.get("pipeline"))
# R-M30-10：merge 自动归档不产新批准——pipeline 全集不得越出四管道
# （merge 若误产 approved 事件，此断言先于三段行为断言明确 FAIL）
assert pipelines <= {"encode", "upgrade", "profile", "audit"}, sorted(pipelines)
PY
echo "  events 回放：四 pipeline approved（actor=dream、auto: 前缀）+ dream.merge merged=1 ✓"

echo "ALL PASS"
