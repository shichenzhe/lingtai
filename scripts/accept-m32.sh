#!/usr/bin/env bash
# LingTai M32 验收：组织批——encode 产侧项目打标（spec 2026-11-21-memory-
# tier-alignment-and-autoapproval §A1-2 三段子 scope）+ 团队画像（§A2
# team owner 归纳）+ gen 项目分组冒烟（§A1-3）。
# 三段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
# sqlite 单后端（沿 R-M5-8/R-M7/R-M8/R-M9/R-M30/R-M31 裁定口径：双后端
# 等价已由 accept-m3 锁定，不设 PG 段）；dream 全参数吃缺省（schedule 1s /
# redact 开 / profile 开——验收的就是缺省政策）。
#   1) encode 打标   wiremock 假 chat 产 project 字段 → episodic 落三段子
#                   scope `personal:accept:lingtai`（sqlite 白盒直查）；
#                   无 project 产出 → 两段 base 零漂移对照；project 含冒号
#                   （"a:b"）→ valid_project 防呆落 base；尾星检索三面——
#                   精确 `scope=personal:accept:lingtai` 命中项目行、前缀
#                   子树 `scope=personal:accept*` 命中 base+项目两行、base
#                   精确等值 `scope=personal:accept` 不含项目行（精确 vs
#                   子树分层，R-M11-2）。
#   2) 团队画像      REST 造 team:eng 库 user + feedback 记忆（人工批准造
#                   数——画像管道本身零人工，M30 自动批准）→ dream 触发
#                   （wiremock profile LLM）→ 画像落 team:eng scope +
#                   `lt:profile:team:eng` 单键 + active + memories.approved
#                   事件（pipeline=profile）+ dream.profile 事件 owner 键
#                   `team:eng`（全库 dream.profile 事件 owner 恒 team:eng
#                   ——personal 无 user/feedback 素材轮静默，零漂移对照）。
#   3) gen 分组冒烟  REST 造两条 semantic（personal:accept:lingtai 项目段
#                   + personal:accept 无段）→ 批准 → `lingtai gen --target
#                   agents-md` CLI 子进程 → `## 项目：lingtai` 小节含项目
#                   条目、`## 规则（semantic）` 含无段条目且不含项目条目
#                   （A1-3 消费侧；渲染细节单测已锁，此处端到端冒烟）。
# 说明：serve 与假 LLM stub 沿 accept-m5/m30 手法（固定口 18454/18455
#       空闲时优先 + 随机兜底，mktemp 数据目录，不触碰 ./data）；encode/
#       profile 断言选主干不求全（畸形 project 防呆、隐私边界等单测已锁）；
#       子 scope 落库经 sqlite 白盒直查（行 scope 只在库内可验 REST 面同
#       形状）；stub 按 system prompt 分派（编码器按 transcript 内容锚点
#       产语料、画像归纳器/会话摘要器回固定文案、审计员 consistent /
#       升格器 false / 归并器 false——其余 dream 管道安静不干扰断言面）。
# §0 工具链门禁（沿 accept-m5/m9/m30）：fmt --check 与 clippy -D warnings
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
  || { echo "FAIL(准备): 缺 python3（假 LLM stub / 白盒直查 / JSON 造数依赖）"; exit 1; }

# ---- REST 小工具（$URL 全局；无鉴权 serve，owner 恒 default）----
rest_add() { # $1=type $2=title $3=body $4=scope → stdout=新条目 ULID（建为 pending）
  python3 - "$1" "$2" "$3" "$4" > "$WORK/add-req.json" <<'PY'
import json, sys
print(json.dumps({"type": sys.argv[1], "title": sys.argv[2], "body": sys.argv[3],
                  "scope": sys.argv[4], "tags": ["m32-accept"]}, ensure_ascii=False))
PY
  curl -sf -X POST "$URL/api/memories" -H 'content-type: application/json' \
    --data-binary @"$WORK/add-req.json" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'
}
approve() { # $1=id：pending→active（REST 纯状态翻转；造数用——画像管道本身零此环节）
  curl -sf -o /dev/null -X POST "$URL/api/memories/$1/status" \
    -H 'content-type: application/json' -d '{"status":"active"}'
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
# 检索 → stdout=命中 id 空格串（scope 支持尾星；查询经 --data-urlencode）
search_ids() { # $1=query $2=scope
  curl -s -G "$URL/api/search" --data-urlencode "q=$1" \
    --data-urlencode "scope=$2" --data-urlencode "limit=50" \
    | python3 -c '
import json, sys
try:
    hits = json.load(sys.stdin)["hits"]
except Exception:
    raise SystemExit(1)
print(" ".join(h["id"] for h in hits))'
}

# ---- 假 LLM stub（沿 accept-m5/m30 手法：python3 stdlib http.server）----
# 按 system prompt 分派（chat/completions 形状）：编码器按 transcript 内容
# 锚点产语料（m32proj 带合法 project "lingtai" / m32base 无 project /
# m32bad 带含冒号的非法 project——防呆路径）；画像归纳器回固定团队画像；
# 会话摘要器回固定单行（gen 的 L0 段）；审计员 consistent / 升格器 /
# 归并器回否决——其余 dream 管道安静，不干扰断言面。
echo "== 准备) 假 LLM stub + serve（dream 缺省参数，schedule 1s，default_user=accept）=="
cat > "$WORK/llm_stub.py" <<'PY'
import json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


def encode_items(user):
    # 各验收链锚点 → 固定回执；未含锚点的会话产出 []（不干扰断言面）。
    # 语料词汇刻意互斥（填充词不同款）：升级聚类 BM25 互近邻不在跨锚点
    # 对间连边（共享词 idf 被全窗拉塌，分阈不过——accept-m30 同款设计）。
    table = {
        # (title, body, project)：project 合法 → 三段子 scope；None → 两段 base
        "m32proj": ("M32项目打标条目",
                    "lingtai 项目库的编码直批正文一，锚点 m32proj。", "lingtai"),
        "m32base": ("M32无项目对照条目",
                    "判断不出项目的编码直批正文二，锚点 m32base。", None),
        # 含冒号的 project → valid_project 防呆拒收（落 base，不伪造第四段）
        "m32bad": ("M32畸形项目防呆条目",
                   "项目段非法的编码直批正文三，锚点 m32bad。", "a:b"),
    }
    for key, (title, body, project) in table.items():
        if key in user:
            item = {"title": title, "body": body, "tags": ["m32-accept"],
                    "type": "episodic"}
            if project is not None:
                item["project"] = project
            return json.dumps([item], ensure_ascii=False)
    return "[]"


PROFILE = json.dumps(
    {"profile": "M32 团队画像验收：eng 团队偏好以锚点语料驱动验收。", "tags": ["m32-accept"]},
    ensure_ascii=False)


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        try:
            req = json.loads(raw or b"{}")
            system = req["messages"][0]["content"]
        except Exception:
            system, user = "", ""
        else:
            try:
                user = req["messages"][1]["content"]
            except Exception:
                user = ""
        if "记忆编码器" in system:
            content = encode_items(user)
        elif "画像归纳器" in system:
            content = PROFILE
        elif "会话摘要器" in system:  # gen 的 L0 段（M13）
            content = "M32 验收会话摘要行：本轮覆盖组织批验收。"
        elif "记忆审计员" in system:
            content = json.dumps({"verdict": "consistent", "reason": "stub 固定一致"},
                                 ensure_ascii=False)
        elif "记忆升格器" in system:
            content = json.dumps({"upgrade": False}, ensure_ascii=False)
        elif "记忆归并器" in system:
            content = json.dumps({"equivalent": False, "reason": "stub 固定不等价"},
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

STUB_PORT=$(fixed_or_free 18455) \
  || { echo "FAIL(准备): 端口均被占用"; exit 1; }
python3 "$WORK/llm_stub.py" "$STUB_PORT" >"$WORK/stub.log" 2>&1 & STUB=$!
wait_http "http://127.0.0.1:$STUB_PORT/" "$WORK/stub.log" \
  || { echo "FAIL(准备): LLM stub 未就绪"; exit 1; }

# serve 配置：mktemp 数据目录 + dream 1s 一轮（沿 accept-m5/m30 手法）+
# default_user=accept（encode 落 personal:accept，与 REST 造数同库）+
# [dream] 其余全缺省（redact 开 / profile 开——验收的就是缺省政策）+
# [llm.chat] 指 stub。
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

SERVE_PORT=$(fixed_or_free 18454) \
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

# 触发面：三条 transcript（带 project 产出 / 无 project / 非法 project 防呆）
# R-M44-E2 修订（2026-11-24，M44 目录名 fallback——LLM 无/非法 project 时
# 回落 transcript 行 project 列）：capture 增 $3=project 列参数（缺省 lingtai），
# base/bad 臂传空串——保「无 project → 两段 base / 非法防呆 → base」锚点
# 意图不变（否则两臂经目录名 fallback 合法落三段，锚点失义）。修订授权 =
# spec `2026-11-23-lingtai-m44-project-promotion` Part E②（R-M10-5 程序）。
capture() { # $1=session 标识 $2=内容 $3=project 列（缺省 lingtai）
  local code
  code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
    -H 'content-type: application/json' \
    -d "{\"kind\":\"transcript\",\"payload\":{\"machine\":\"m32-accept\",\"project\":\"${3-lingtai}\",\"session_id\":\"m32-$1\",\"agent\":\"claude-code\",\"content\":\"$2\"}}")
  [ "$code" = "204" ] || { echo "FAIL(准备): capture $1 非 204（得 $code）"; exit 1; }
}

# ============ 段 1：encode 项目打标（三段子 scope 落库 + 尾星检索）============
echo "== 1) encode 打标（project → personal:accept:lingtai 子 scope + 尾星检索三面）=="
capture proj "会话流水：lingtai 项目的部署验收讨论。语料锚点 m32proj。"
capture base "会话流水：闲聊与临时查询，无从判断项目。语料锚点 m32base。" ""
capture bad "会话流水：讨论畸形防呆路径。语料锚点 m32bad。" ""

proj_active() { # m32proj 条目 active 在场（M30 自动批准——零人工直接 active）
  [ -n "$(id_by_anchor episodic active m32proj)" ]
}
wait_for "1 encode" "m32proj episodic 带项目打标直接 active" proj_active
base_active() {
  [ -n "$(id_by_anchor episodic active m32base)" ] \
    && [ -n "$(id_by_anchor episodic active m32bad)" ]
}
wait_for "1 encode" "m32base/m32bad 对照条目直接 active" base_active
PROJ_ID=$(id_by_anchor episodic active m32proj)
BASE_ID=$(id_by_anchor episodic active m32base)
BAD_ID=$(id_by_anchor episodic active m32bad)
[ -n "$PROJ_ID" ] && [ -n "$BASE_ID" ] && [ -n "$BAD_ID" ] \
  || { echo "FAIL(1 encode): 条目 id 反解失败（proj=$PROJ_ID base=$BASE_ID bad=$BAD_ID）"; exit 1; }

# 子 scope 落库白盒直查（行 scope 是落库语义的裁判面；REST 面同形状）：
# m32proj → personal:accept:lingtai 三段；m32base/m32bad → personal:accept
# 两段（无 project 零漂移 / 含冒号 project 防呆拒收）
python3 - "$WORK/data" <<'PY' || { echo "FAIL(1 encode): 子 scope 落库白盒直查不符"; exit 1; }
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
want = {
    "m32proj": ("personal:accept:lingtai", "合法 project → 三段子 scope"),
    "m32base": ("personal:accept", "无 project → 两段 base 零漂移"),
    "m32bad": ("personal:accept", "project 含冒号 → 防呆拒收落 base"),
}
for anchor, (scope, why) in want.items():
    rows = conn.execute(
        "SELECT scope, status, type, sources FROM memories WHERE body LIKE ?",
        (f"%{anchor}%",)).fetchall()
    assert len(rows) == 1, (anchor, rows)
    s, st, ty, srcs = rows[0]
    assert s == scope, f"{anchor} 应落 {scope}（{why}），得 {s}"
    assert st == "active" and ty == "episodic", (anchor, st, ty)
    assert any(x.startswith("lt:t:m32-accept:m32-") for x in json.loads(srcs)), (anchor, srcs)
PY

# 尾星检索三面（R-M11-2 精确 vs 前缀子树）：
# ① 精确子 scope 查询命中项目行；② 前缀子树 personal:accept* 命中 base +
# 项目两行（且不含越权行——carol 类无行场景由单测锁）；③ base 精确等值
# 不含项目行（分层：项目行不在 base 精确集）
GOT=$(search_ids "m32proj" "personal:accept:lingtai") \
  || { echo "FAIL(1 encode): 精确子 scope 检索请求失败"; exit 1; }
[ "$GOT" = "$PROJ_ID" ] \
  || { echo "FAIL(1 encode): 精确 scope=personal:accept:lingtai 应恰命中项目行（得『$GOT』）"; exit 1; }
GOT=$(search_ids "锚点" "personal:accept*") \
  || { echo "FAIL(1 encode): 尾星子树检索请求失败"; exit 1; }
# M32-T4 评审修：任一命中（bash | 为 OR）是弱断言——回归只返部分行仍绿；
# 改三行逐一包含（M30-T6 同款强化）
for _id in "$PROJ_ID" "$BASE_ID" "$BAD_ID"; do
  case " $GOT " in
    *" $_id "*) ;;
    *) echo "FAIL(1 encode): 尾星 personal:accept* 应命中 base+项目全部三行（缺 $_id，得『$GOT』）"; exit 1 ;;
  esac
done
GOT=$(search_ids "m32proj" "personal:accept") \
  || { echo "FAIL(1 encode): base 精确检索请求失败"; exit 1; }
[ "$GOT" = "" ] \
  || { echo "FAIL(1 encode): base 精确等值不得含项目行（得『$GOT』）"; exit 1; }
echo "  encode 打标：三段子 scope 落库（白盒）+ 无 project 零漂移 + 防呆 + 尾星三面 ✓"

# ============ 段 2：团队画像（team:eng 库 → lt:profile:team:eng 画像 active）============
echo "== 2) 团队画像（team:eng user/feedback → 画像落 team scope + 事件 owner=team:eng）=="
# 造数：REST 建 + 人工批准（素材面造数；画像管道本身零人工——M30 自动批准）
T_U=$(rest_add user "M32团队画像素材-偏好" \
  "团队素材甲：eng 团队评审一律先看验收脚本，锚点 m32team。" "team:eng") \
  || { echo "FAIL(2 team 画像): 造 team user 素材失败"; exit 1; }
approve "$T_U" || { echo "FAIL(2 team 画像): team user 素材批准失败"; exit 1; }
T_F=$(rest_add feedback "M32团队画像素材-反馈" \
  "团队素材乙：eng 团队部署步骤要给完整命令，锚点 m32team。" "team:eng") \
  || { echo "FAIL(2 team 画像): 造 team feedback 素材失败"; exit 1; }
approve "$T_F" || { echo "FAIL(2 team 画像): team feedback 素材批准失败"; exit 1; }

team_profile_active() { # team:eng 库内 lt:profile:team:eng 单键画像 active 在场
  local n
  n=$(curl -s "$URL/api/memories?type=user&status=active&scope=team:eng&limit=200" | python3 -c '
import json, sys
try:
    d = json.load(sys.stdin)
except Exception:
    print(0); raise SystemExit
print(sum(1 for m in d if "lt:profile:team:eng" in m.get("sources", [])
          and "M32 团队画像验收" in m.get("body", "")))')
  [ "$n" -ge 1 ]
}
wait_for "2 team 画像" "team:eng 画像落库直接 active（lt:profile:team:eng 单键）" team_profile_active

# REST 面形状：画像恰一条、scope=team:eng、active、sources 单键
curl -s "$URL/api/memories?type=user&status=active&scope=team:eng&limit=200" \
  | python3 -c '
import json, sys
d = json.load(sys.stdin)
hits = [m for m in d if "lt:profile:team:eng" in m.get("sources", [])]
assert len(hits) == 1, f"team:eng 画像应恰一条，得 {len(hits)}"
m = hits[0]
assert m["scope"] == "team:eng", m["scope"]
assert m["status"] == "active", m["status"]
assert m["sources"] == ["lt:profile:team:eng"], m["sources"]
assert m["body"] == "M32 团队画像验收：eng 团队偏好以锚点语料驱动验收。", m["body"]' \
  || { echo "FAIL(2 team 画像): 画像 REST 形状不符（scope/sources/status/body）"; exit 1; }

# 白盒事件回放：dream.profile 事件 owner 键 team:eng（全库恒 team:eng——
# personal 无 user/feedback 素材轮静默不落事件，零漂移对照）+ source 键 +
# created=1 首轮在场；memories.approved 事件 pipeline=profile 指向画像件。
# 事件后落的间隙（accept-m30 dream.merge 同款——add 先提交、事件追加是
# 其后的独立事务）：先轮询最小谓词，再跑全量断言（此时确定性通过）
team_events_landed() {
  python3 - "$WORK/data" >/dev/null 2>&1 <<'PY' || return 1
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
prof = conn.execute("SELECT id FROM memories WHERE sources LIKE ?",
                    ('%"lt:profile:team:eng"%',)).fetchall()
if len(prof) != 1:
    raise SystemExit(1)
rows = [json.loads(p) for (p,) in conn.execute(
    "SELECT payload FROM events WHERE kind = 'dream.profile'").fetchall()]
appr = [json.loads(p) for (p,) in conn.execute(
    "SELECT payload FROM events WHERE kind = 'memories.approved'").fetchall()]
ok = any(r.get("owner") == "team:eng" and r.get("source") == "lt:profile:team:eng"
         for r in rows) and any(
    a.get("pipeline") == "profile" and a.get("memory_id") == prof[0][0] for a in appr)
raise SystemExit(0 if ok else 1)
PY
}
wait_for "2 team 画像" "dream.profile（owner=team:eng）+ memories.approved（pipeline=profile）事件落地" team_events_landed
python3 - "$WORK/data" <<'PY' || { echo "FAIL(2 team 画像): 事件白盒回放不符（dream.profile owner / memories.approved）"; exit 1; }
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
prof = conn.execute(
    "SELECT id FROM memories WHERE sources LIKE ?",
    ('%"lt:profile:team:eng"%',)).fetchall()
assert len(prof) == 1, prof
prof_id = prof[0][0]
rows = [json.loads(p) for (p,) in conn.execute(
    "SELECT payload FROM events WHERE kind = 'dream.profile'").fetchall()]
assert rows, "dream.profile 事件缺"
owners = {r.get("owner") for r in rows}
assert owners == {"team:eng"}, f"dream.profile owner 键应恒 team:eng（personal 无素材轮静默），得 {owners}"
assert any(r.get("created") == 1 and r.get("source") == "lt:profile:team:eng"
           for r in rows), rows
appr = [json.loads(p) for (p,) in conn.execute(
    "SELECT payload FROM events WHERE kind = 'memories.approved'").fetchall()]
assert any(a.get("pipeline") == "profile" and a.get("memory_id") == prof_id
           for a in appr), "memories.approved 缺 pipeline=profile 且指向画像件的行"
PY
echo "  团队画像：team:eng 落库 active（单键）+ 事件 owner=team:eng + approved（pipeline=profile）✓"

# ============ 段 3：gen 项目分组冒烟（agents-md 的 ## 项目： 小节）============
echo "== 3) gen 分组（semantic 项目小节 + 无段条目留规则节）=="
G_P=$(rest_add semantic "M32项目分组规则" \
  "项目子 scope 的语义规则正文，锚点 m32genproj。" "personal:accept:lingtai") \
  || { echo "FAIL(3 gen 分组): 造项目段 semantic 失败"; exit 1; }
approve "$G_P" || { echo "FAIL(3 gen 分组): 项目段 semantic 批准失败"; exit 1; }
G_B=$(rest_add semantic "M32通用分组规则" \
  "无项目段的语义规则正文，锚点 m32genbase。" "personal:accept") \
  || { echo "FAIL(3 gen 分组): 造无段 semantic 失败"; exit 1; }
approve "$G_B" || { echo "FAIL(3 gen 分组): 无段 semantic 批准失败"; exit 1; }

# CLI 子进程（纯 REST 消费方；LINGTAI_URL 定位本验收 serve）：
LINGTAI_URL="$URL" "$BIN" gen --target agents-md --out "$WORK/AGENTS.md" \
  || { echo "FAIL(3 gen 分组): lingtai gen 退出非 0"; exit 1; }
python3 - "$WORK/AGENTS.md" <<'PY' || { echo "FAIL(3 gen 分组): AGENTS.md 分组形状不符（项目小节 / 规则节归属）"; exit 1; }
import sys
md = open(sys.argv[1], encoding="utf-8").read()
# 按 `## ` 节标题切块：项目条目必须在 `## 项目：lingtai` 小节内，
# 无段条目必须在 `## 规则（semantic）` 节内且不得混入项目条目
sections = {}
current = None
for line in md.splitlines():
    if line.startswith("## "):
        current = line[3:].strip()
        sections.setdefault(current, [])
    elif current is not None:
        sections[current].append(line)
body = {k: "\n".join(v) for k, v in sections.items()}
assert "项目：lingtai" in sections, f"缺『## 项目：lingtai』小节（节集：{sorted(sections)}）"
assert "M32项目分组规则" in body["项目：lingtai"], "项目小节应含项目段条目"
assert "锚点 m32genproj" in body["项目：lingtai"], "项目小节应含项目条目正文"
assert "M32通用分组规则" in body.get("规则（semantic）", ""), "规则节应含无段条目"
assert "M32项目分组规则" not in body.get("规则（semantic）", ""), "项目条目不得留在规则节"
assert "## 流程（procedural）" in md, "流程节恒渲染（空节占位惯例）"
PY
echo "  gen 分组：## 项目：lingtai 小节 + 无段条目留规则节 ✓"

echo "ALL PASS"
