#!/usr/bin/env bash
# LingTai M44 验收：晋升级 promote_pass（L1 personal→project 晋升 + L2
# project→team 泛化，spec 2026-11-23-lingtai-m44-project-promotion Part C，
# R-M44-2/3/4/6/7）+ 管理面三件（/api/acl、/api/project-team、/project-team
# UI）+ mem_source 记忆指针族 + gen agents-md 项目共享段（Part D-1）。
# 六段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
# sqlite 单后端（沿 R-M5-8/R-M7/R-M8/R-M9/R-M30/R-M31 裁定口径：双后端
# 等价已由 accept-m3 锁定，不设 PG 段）。
#   1) 授权面       bootstrap 超管（[server] auth_token）建号 alice（writer
#                   候选）/ carol（reader 对照）→ /api/acl 建行
#                   project:lingtai alice=writer、carol=reader →
#                   /api/project-team PUT lingtai→team:eng（200 + DTO 回读
#                   + 列表回读）→ /project-team UI 页 200 且行在场。
#   2) L1 三臂     alice 三条 semantic（正常 / M44LOW 低置信 / M44NO 否决）
#                   + carol 一条（reader 对照），经 REST 直灌 personal 子库
#                   （造数通道裁定：brief 步 3 的 transcript 驱动臂由控制方
#                   授权替换为直接 REST 造数 + 管理员批准——确定性前置态同
#                   形，机制面已由 cargo 测试锁定）→ dream 1s 一轮：
#                   正常 → project:lingtai active 晋升件（sources
#                   lt:promote:<原件id>、scope/type 逐字沿原件、原件双活
#                   不动 R-M44-3）+ memories.approved pipeline=promote；
#                   M44LOW → 同形 pending 提议（进人审队列）；M44NO → 无
#                   晋升件 + pv: 否决 memo（后续轮持续缺席）；carol →
#                   skipped_not_member（reader 不晋，R-M44-2）。
#   3) L2 泛化     第二项目库等价记忆（project:mcp-gateway 直灌同文件——
#                   哈希嵌入下同文 = 同向量 = 余弦 1.0 入等价簇）+ 孤儿项目
#                   project:orphan（无映射对照）→ dream 次轮：team:eng
#                   active 泛化件 sources 恰两条 lt:generalize:（晋升件 +
#                   等价件，R-M44-4/6——等价簇成员零写入豁免）+ approved
#                   pipeline=generalize；mcp-gateway/orphan →
#                   no_team_mapping；team 库全集恰一行（孤儿不落 team）。
#   4) events      sqlite 白盒直查（accept-m30 §5 手法）：dream.promote
#                   计数面（l1 四桶 + l2 两桶 + owners 恰 {alice}——carol
#                   不送判）+ memories.approved 双 pipeline（actor=dream、
#                   auto: 前缀）+ project.team.set 审计事件。
#   5) MCP 冒烟    /mcp 直挂（accept-m31 三步流手法 + bearer）：mem_source
#                   晋升件 → lt:promote: 指针回溯个人库原件（kind=memory、
#                   id/status 对位）；泛化件 → 恰两条 lt:generalize: 指针
#                   回溯两原件；mem_get 晋升件正常。
#   6) gen 消费    lingtai gen --target agents-md --project lingtai（env
#                   注入 LINGTAI_URL/LINGTAI_TOKEN 指运行中 serve）→ 产物
#                   含「项目共享规则：lingtai」节且晋升件条目在节内。
# 说明：serve 与假 LLM stub 沿 accept-m5/m30 手法（固定口 18456/18457
#       空闲时优先、随机兜底，mktemp 数据目录，不触碰 ./data）；dream
#       schedule_secs=1 驱动、[dream] 晋升级五键全缺省（promote 开 /
#       scan 500 / L1 阈 0.7 / L2 阈 0.8 / dedup 0.6——验收的就是缺省
#       政策）；stub 按 system prompt 分派九面回执（编码器/审计员/升格
#       器/归并器/画像归纳器/关联器/对账员全回良性缺省防串扰——本脚本
#       造数不经 encode、无 transcripts；晋升判定器按记忆正文锚点回
#       worth/confidence 三态：M44NO→false、M44LOW→0.3、缺省→0.9；泛化
#       判定器同形三态：M44GNO→false、M44GLOW→0.3、缺省→0.9）；
#       [llm.embedding] 指 stub 的 /v1/embeddings——sha256 链式确定性
#       1024 维向量（同文同向量、异文近正交：晋升查重门与 L2 等价簇的
#       确定性前提）。
# §0 工具链门禁（沿 accept-m5/m9/m30/m31）：fmt --check 与 clippy
#       -D warnings 先于功能段跑——风格/静态告警不清零，后面的功能验收
#       没有意义。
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
# $3=判定函数名（退出 0 = 条件成立）；0.3s 间隔至多 100 次（≈30s）——
# L2 泛化需 L1 晋升件次轮入窗（两轮 ≥2s）+ 后台嵌入落向量，留足余量。
wait_for() {
  local seg=$1 desc=$2 fn=$3 i
  for i in $(seq 100); do
    if "$fn"; then return 0; fi
    sleep 0.3
  done
  echo "FAIL($seg): ${desc}（≈30s 内未成立）"
  exit 1
}

cargo build -q -p lingtai-cli

command -v python3 >/dev/null 2>&1 \
  || { echo "FAIL(准备): 缺 python3（假 LLM stub / events 直查 / JSON 造数依赖）"; exit 1; }

# ---- 假 LLM stub（沿 accept-m5/m30 手法：python3 stdlib threading http.server）----
# POST 路径分派两协议：/v1/embeddings（OpenAI 兼容嵌入——sha256 链式确定
# 性 1024 维向量：同文同向量、异文近正交）与其余（chat/completions——按
# system prompt 分派九面）。锚点分派保证各验收臂互不串扰；非本脚本驱动
# 的 dream 面（编码/审计/升格/归并/画像/关联/对账）一律回良性缺省——
# 造数不经 encode、无 transcripts，其余面回「无动作」verdict 防止 M30
# 既有管道误吞 M44 验收条目。
echo "== 准备) 假 LLM stub（chat 九面 + embeddings 确定性向量）+ serve（dream 1s 一轮，晋升级五键缺省）=="
cat > "$WORK/llm_stub.py" <<'PY'
import hashlib
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DIMS = 1024


def embed_vec(text):
    # sha256 链式展开 1024 字节 → 1024 维 [-1,1) 向量：确定性（同文同向量）、
    # 雪崩性（异文近正交——晋升查重门与 L2 等价簇的确定性前提）
    out = bytearray()
    h = hashlib.sha256(text.encode("utf-8")).digest()
    out += h
    while len(out) < DIMS:
        h = hashlib.sha256(h).digest()
        out += h
    return [(b - 128) / 128.0 for b in out[:DIMS]]


def promote_judge(user):
    # L1 判定器（记忆正文锚点三态）：M44NO → 不值得；M44LOW → 低置信；
    # 缺省 → 高置信（≥ L1 阈 0.7 → active）
    if "M44NO" in user:
        return json.dumps(
            {"worth_sharing": False, "confidence": 0.2, "reason": "stub 否决：单人临时经验"},
            ensure_ascii=False)
    if "M44LOW" in user:
        return json.dumps(
            {"worth_sharing": True, "confidence": 0.3, "reason": "stub 低置信：尚不确定"},
            ensure_ascii=False)
    return json.dumps(
        {"worth_sharing": True, "confidence": 0.9, "reason": "stub 高置信：跨成员通用"},
        ensure_ascii=False)


def generalize_judge(user):
    # L2 判定器（同形三态）：M44GNO → 不泛化；M44GLOW → 低置信；缺省 →
    # 高置信（≥ L2 阈 0.8 → active）
    if "M44GNO" in user:
        return json.dumps(
            {"org_level": False, "confidence": 0.2, "reason": "stub 仅单项目适用"},
            ensure_ascii=False)
    if "M44GLOW" in user:
        return json.dumps(
            {"org_level": True, "confidence": 0.3, "reason": "stub 低置信：尚不确定"},
            ensure_ascii=False)
    return json.dumps(
        {"org_level": True, "confidence": 0.9, "reason": "stub 组织级通用"},
        ensure_ascii=False)


def link_verdict(user):
    # 关联器：候选对全不相关（输出数组与输入对数同长——形状可解析，
    # 零产边干扰；解析失败退 [] 亦只触发规则边降级，无记忆写入）
    try:
        pairs = json.loads(user)
        n = len(pairs) if isinstance(pairs, list) else 0
    except Exception:
        n = 0
    return json.dumps(
        [{"related": False, "weight": 0.0, "reason": "stub 不相关"} for _ in range(n)],
        ensure_ascii=False)


PROFILE = json.dumps(
    {"profile": "M44 验收画像（不应被触发——造数无 user/feedback 型）。", "tags": ["m44-accept"]},
    ensure_ascii=False)


def chat_content(system, user):
    if "记忆编码器" in system:
        return "[]"  # 无 transcripts 造数——encode 面不驱动
    if "记忆审计员" in system:
        return json.dumps({"verdict": "consistent", "reason": "stub 一致"}, ensure_ascii=False)
    if "记忆升格器" in system:
        return json.dumps({"upgrade": False}, ensure_ascii=False)
    if "记忆归并器" in system:
        return json.dumps({"equivalent": False, "reason": "stub 非等价"}, ensure_ascii=False)
    if "画像归纳器" in system:
        return PROFILE
    if "记忆关联器" in system:
        return link_verdict(user)
    if "记忆对账员" in system:
        return json.dumps({"verdict": "consistent", "reason": "stub 无冲突"}, ensure_ascii=False)
    if "项目晋升判定器" in system:
        return promote_judge(user)
    if "组织级泛化判定器" in system:
        return generalize_judge(user)
    return "[]"


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("content-length") or 0))
        try:
            req = json.loads(raw or b"{}")
        except Exception:
            req = {}
        if self.path.endswith("/embeddings"):
            inputs = req.get("input") or []
            if isinstance(inputs, str):
                inputs = [inputs]
            body = json.dumps(
                {"data": [
                    {"index": i, "embedding": embed_vec(t)} for i, t in enumerate(inputs)
                ]}).encode("utf-8")
        else:
            try:
                system = req["messages"][0]["content"]
                user = req["messages"][1]["content"]
            except Exception:
                system, user = "", ""
            content = chat_content(system, user)
            body = json.dumps(
                {"choices": [
                    {"message": {"role": "assistant", "content": content}}
                ]},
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

STUB_PORT=$(fixed_or_free 18457) \
  || { echo "FAIL(准备): 端口均被占用"; exit 1; }
python3 "$WORK/llm_stub.py" "$STUB_PORT" >"$WORK/stub.log" 2>&1 & STUB=$!
wait_http "http://127.0.0.1:$STUB_PORT/" "$WORK/stub.log" \
  || { echo "FAIL(准备): LLM stub 未就绪"; exit 1; }

# serve 配置：mktemp 数据目录 + bootstrap 超管（auth_token）+ dream 1s 一轮
# （晋升级五键全缺省）+ chat/embedding 双指 stub（嵌入 dims=1024 显式钉死，
# 与 stub 输出同维——维度守卫前提）。
TOKEN="m44accept-9c41e7b2a8d3"
cat > "$WORK/serve.toml.in" <<EOF
[server]
bind = "127.0.0.1:__PORT__"
auth_token = "$TOKEN"

[storage]
data_dir = "$WORK/data"

[dream]
schedule_secs = 1

[llm.chat]
base_url = "http://127.0.0.1:$STUB_PORT/v1"
model = "stub-model"

[llm.embedding]
base_url = "http://127.0.0.1:$STUB_PORT/v1"
model = "stub-embed"
dims = 1024
EOF

SERVE_PORT=$(fixed_or_free 18456) \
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

# ---- REST 小工具（$URL/$TOKEN 全局；管理员 bearer 恒备）----
auth_header() { printf 'authorization: Bearer %s' "$TOKEN"; }

create_user() { # $1=username → stdout=token（bootstrap 超管建号，非管理员）
  curl -sf -X POST "$URL/api/users" \
    -H "$(auth_header)" -H 'content-type: application/json' \
    -d "{\"username\":\"$1\",\"is_admin\":false}" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])'
}

# 造数（JSON 经 python 落盘再 --data-binary——中文免引号地狱；建为
# pending/0.5，随后管理员批准——确定性前置态）
seed() { # $1=scope $2=title $3=body → stdout=新条目 ULID
  SCOPE="$1" TITLE="$2" BODY="$3" python3 - > "$WORK/seed.json" <<'PY'
import json, os
print(json.dumps({
    "type": "semantic", "title": os.environ["TITLE"], "body": os.environ["BODY"],
    "scope": os.environ["SCOPE"], "tags": ["m44-accept"]}, ensure_ascii=False))
PY
  curl -sf -X POST "$URL/api/memories" \
    -H "$(auth_header)" -H 'content-type: application/json' \
    --data-binary @"$WORK/seed.json" \
    | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])'
}
approve() { # $1=id：pending→active（裁决 = admin，bootstrap 超管过）
  curl -sf -o /dev/null -X POST "$URL/api/memories/$1/status" \
    -H "$(auth_header)" -H 'content-type: application/json' \
    -d '{"status":"active"}'
}

# 列表 → python 过滤（$1=query 串；env ANCHOR/FILTER 由调用方注入）
list_memories() { # $1=query → stdout=JSON 数组
  curl -s "$URL/api/memories?$1" -H "$(auth_header)"
}
# 按 body 锚点找唯一条目 id（找不到/多条 → 空串）
id_by_anchor() { # $1=query $2=锚点
  list_memories "$1" | ANCHOR="$2" python3 -c '
import json, os, sys
try:
    d = json.load(sys.stdin)
except Exception:
    raise SystemExit
hits = [m for m in d if os.environ["ANCHOR"] in m.get("body", "")]
print(hits[0]["id"] if len(hits) == 1 else "")'
}

# ============ 段 1：授权面（建号 / ACL / project-team / UI 页）============
echo "== 1) 授权面（alice=writer / carol=reader / lingtai→team:eng / UI 页）=="
TOK_ALICE=$(create_user alice) \
  || { echo "FAIL(1 授权): 建 alice 失败"; exit 1; }
TOK_CAROL=$(create_user carol) \
  || { echo "FAIL(1 授权): 建 carol 失败"; exit 1; }
# ACL 两行：PUT 200 + DTO 回读（scope/user/role）
curl -sf -X PUT "$URL/api/acl/project:lingtai" -H "$(auth_header)" \
  -H 'content-type: application/json' -d '{"user":"alice","role":"writer"}' \
  -o "$WORK/acl1.json" \
  || { echo "FAIL(1 授权): alice=writer 建行失败"; exit 1; }
grep -q '"scope":"project:lingtai","user":"alice","role":"writer"' "$WORK/acl1.json" \
  || { echo "FAIL(1 授权): alice ACL 回读不符（$(cat "$WORK/acl1.json")）"; exit 1; }
curl -sf -X PUT "$URL/api/acl/project:lingtai" -H "$(auth_header)" \
  -H 'content-type: application/json' -d '{"user":"carol","role":"reader"}' \
  -o "$WORK/acl2.json" \
  || { echo "FAIL(1 授权): carol=reader 建行失败"; exit 1; }
grep -q '"scope":"project:lingtai","user":"carol","role":"reader"' "$WORK/acl2.json" \
  || { echo "FAIL(1 授权): carol ACL 回读不符（$(cat "$WORK/acl2.json")）"; exit 1; }
# project_team：PUT 200 + DTO 回读 + 列表回读
curl -sf -X PUT "$URL/api/project-team/lingtai" -H "$(auth_header)" \
  -H 'content-type: application/json' -d '{"team":"team:eng"}' \
  -o "$WORK/pt-put.json" \
  || { echo "FAIL(1 授权): lingtai→team:eng 建映射失败"; exit 1; }
grep -q '"project":"lingtai","team":"team:eng"' "$WORK/pt-put.json" \
  || { echo "FAIL(1 授权): project_team 回读不符（$(cat "$WORK/pt-put.json")）"; exit 1; }
# 归属列表回读：应恰一行 lingtai→team:eng
curl -sf "$URL/api/project-team" -H "$(auth_header)" -o "$WORK/pt-list.json" \
  || { echo "FAIL(1 授权): GET /api/project-team 失败"; exit 1; }
python3 - "$WORK/pt-list.json" <<'PY' \
  || { echo "FAIL(1 授权): 归属列表应恰一行 lingtai→team:eng（$(cat "$WORK/pt-list.json")）"; exit 1; }
import json, sys
rows = json.load(open(sys.argv[1]))
assert [(r["project"], r["team"]) for r in rows] == [("lingtai", "team:eng")], rows
PY
# UI 页：200 + 行在场（bearer 过鉴权门——超管可视）
code=$(curl -s -o "$WORK/pt.html" -w '%{http_code}' -H "$(auth_header)" "$URL/project-team")
[ "$code" = "200" ] \
  || { echo "FAIL(1 授权): /project-team 应 200（得 $code）"; exit 1; }
grep -q '<td>lingtai</td><td>team:eng</td>' "$WORK/pt.html" \
  || { echo "FAIL(1 授权): /project-team 页缺 lingtai→team:eng 行"; exit 1; }
echo "  授权面：ACL 两行 + 映射一行（DTO/列表回读）+ UI 页行在场 ✓"

# ============ 段 2：造数（直接 REST 灌库 + 管理员批准——控制方授权替换 transcript 臂）============
echo "== 2) 造数（alice 三臂 + carol 对照 + mcp-gateway 等价件 + orphan 孤儿件）=="
TITLE_OK="M44验收-连接池处置规则"
BODY_OK="M44 验收正文：数据库连接池耗尽时先扩上限再排查泄漏，项目内任何成员都该知道，锚点 m44ok。"
BODY_LOW="M44 验收正文：发布窗口的回滚演练需双人复核后方可执行，锚点 m44low，标记 M44LOW。"
BODY_NO="M44 验收正文：本人的一次性调试猜测，不值得进共享库，锚点 m44no，标记 M44NO。"
BODY_CAROL="M44 验收正文：carol 的读者对照记忆，读者不晋升，锚点 m44carol。"
BODY_ORPHAN="M44 验收正文：孤儿项目无团队映射，不应产生 team 产出，锚点 m44orphan。"
ALICE_OK=$(seed "personal:alice:lingtai" "$TITLE_OK" "$BODY_OK") \
  || { echo "FAIL(2 造数): alice 正常件失败"; exit 1; }
ALICE_LOW=$(seed "personal:alice:lingtai" "M44验收-低置信候选" "$BODY_LOW") \
  || { echo "FAIL(2 造数): alice 低置信件失败"; exit 1; }
ALICE_NO=$(seed "personal:alice:lingtai" "M44验收-否决候选" "$BODY_NO") \
  || { echo "FAIL(2 造数): alice 否决件失败"; exit 1; }
CAROL_MEM=$(seed "personal:carol:lingtai" "M44验收-读者对照" "$BODY_CAROL") \
  || { echo "FAIL(2 造数): carol 对照件失败"; exit 1; }
# L2 等价簇素材：同 title+body（哈希嵌入下同向量——与 L1 晋升件余弦 1.0）
GW_MEM=$(seed "project:mcp-gateway" "$TITLE_OK" "$BODY_OK") \
  || { echo "FAIL(2 造数): mcp-gateway 等价件失败"; exit 1; }
ORPHAN_MEM=$(seed "project:orphan" "M44验收-孤儿项目件" "$BODY_ORPHAN") \
  || { echo "FAIL(2 造数): orphan 孤儿件失败"; exit 1; }
for ID in "$ALICE_OK" "$ALICE_LOW" "$ALICE_NO" "$CAROL_MEM" "$GW_MEM" "$ORPHAN_MEM"; do
  approve "$ID" || { echo "FAIL(2 造数): 批准 $ID 失败"; exit 1; }
done
echo "  造数：六件 active（alice×3 / carol×1 / mcp-gateway×1 / orphan×1）✓"

# ============ 段 3：L1 三臂 + reader 对照（dream 1s 一轮驱动）============
echo "== 3) L1 晋升三臂（active / pending / 否决 memo）+ carol reader 不晋 =="
promoted_active() { # (a) 正常件 → project:lingtai active 晋升件在位
  [ -n "$(id_by_anchor "scope=project:lingtai&status=active&limit=200" m44ok)" ]
}
wait_for "3 L1" "alice 正常件晋升 project:lingtai active" promoted_active
PROM_ID=$(id_by_anchor "scope=project:lingtai&status=active&limit=200" m44ok)
curl -sf "$URL/api/memories/$PROM_ID" -H "$(auth_header)" \
  | PROM_ID="$PROM_ID" ALICE_OK="$ALICE_OK" python3 -c '
import json, os, sys
m = json.load(sys.stdin)
assert m["id"] == os.environ["PROM_ID"], m
assert m["scope"] == "project:lingtai", m
assert m["type"] == "semantic", "type 沿原件逐字复制"
assert m["status"] == "active", m
assert m["sources"] == ["lt:promote:" + os.environ["ALICE_OK"]], m' \
  || { echo "FAIL(3 L1): 晋升件字段不符（scope/type/sources）"; exit 1; }
# 双活铁则（R-M44-3）：原件原位 active 不动
curl -sf "$URL/api/memories/$ALICE_OK" -H "$(auth_header)" \
  | python3 -c '
import json, sys
m = json.load(sys.stdin)
assert m["status"] == "active" and m["scope"] == "personal:alice:lingtai", m' \
  || { echo "FAIL(3 L1): 原件双活被破坏（应原位 active）"; exit 1; }
echo "  (a) 正常件晋升 active（lt:promote: 指针 + 原件双活）✓"

pending_proposed() { # (b) M44LOW → pending 提议在位（管理员可见）
  [ -n "$(id_by_anchor "scope=project:lingtai&status=pending&limit=200" m44low)" ]
}
wait_for "3 L1" "M44LOW 低置信 → project:lingtai pending 提议" pending_proposed
LOW_PROM=$(id_by_anchor "scope=project:lingtai&status=pending&limit=200" m44low)
curl -sf "$URL/api/memories/$LOW_PROM" -H "$(auth_header)" \
  | ALICE_LOW="$ALICE_LOW" python3 -c '
import json, os, sys
m = json.load(sys.stdin)
assert m["status"] == "pending", m
assert m["scope"] == "project:lingtai", m
assert m["sources"] == ["lt:promote:" + os.environ["ALICE_LOW"]], m' \
  || { echo "FAIL(3 L1): 低置信提议字段不符（pending/lt:promote:）"; exit 1; }
echo "  (b) M44LOW → pending 提议（进人审队列）✓"

# (c) M44NO：全库 project:lingtai 无此正文行（否决 memo——本轮缺席）
m44no_absent() {
  [ -z "$(id_by_anchor "scope=project:lingtai&limit=200" m44no)" ]
}
wait_for "3 L1" "M44NO 否决 → project:lingtai 无行" m44no_absent
# (d) carol：reader 不晋——晋升指针全集不含 carol 原件；正文锚点亦缺席
curl -s "$URL/api/memories?limit=500" -H "$(auth_header)" \
  | CAROL_MEM="$CAROL_MEM" python3 -c '
import json, os, sys
d = json.load(sys.stdin)
ptr = "lt:promote:" + os.environ["CAROL_MEM"]
assert not any(ptr in m.get("sources", []) for m in d), "carol 原件被晋升（reader 越权）"
assert not any("m44carol" in m.get("body", "") and m["scope"] == "project:lingtai" for m in d), \
    "carol 正文出现在 project:lingtai"'
echo "  (c/d) M44NO 无行 + carol reader 不晋 ✓"

# ============ 段 4：L2 泛化（等价簇两指针 + 孤儿 no_team_mapping）============
echo "== 4) L2 泛化（team:eng active + 双 lt:generalize: 指针 + 孤儿不落 team）=="
team_generalized() { # (e) team:eng active 泛化件在位（同正文锚点）
  [ -n "$(id_by_anchor "scope=team:eng&status=active&limit=200" m44ok)" ]
}
wait_for "4 L2" "晋升件泛化 team:eng active" team_generalized
TEAM_ID=$(id_by_anchor "scope=team:eng&status=active&limit=200" m44ok)
curl -sf "$URL/api/memories/$TEAM_ID" -H "$(auth_header)" \
  | TEAM_ID="$TEAM_ID" PROM_ID="$PROM_ID" GW_MEM="$GW_MEM" python3 -c '
import json, os, sys
m = json.load(sys.stdin)
assert m["id"] == os.environ["TEAM_ID"], m
assert m["scope"] == "team:eng" and m["type"] == "semantic" and m["status"] == "active", m
srcs = sorted(m["sources"])
assert srcs == sorted([
    "lt:generalize:" + os.environ["PROM_ID"],
    "lt:generalize:" + os.environ["GW_MEM"]]), m
assert "m44ok" in m["body"], m' \
  || { echo "FAIL(4 L2): 泛化件字段不符（scope/sources 应恰两条 lt:generalize:）"; exit 1; }
# (f) team 库全集恰一行；orphan 原件不被任何 lt:generalize: 指针引用
curl -s "$URL/api/memories?limit=500" -H "$(auth_header)" \
  | TEAM_ID="$TEAM_ID" ORPHAN_MEM="$ORPHAN_MEM" python3 -c '
import json, os, sys
d = json.load(sys.stdin)
teams = [m for m in d if m["scope"].startswith("team:")]
assert [m["id"] for m in teams] == [os.environ["TEAM_ID"]], \
    "team 库应恰一行 team:eng（孤儿/他项不得落 team）"
ptr = "lt:generalize:" + os.environ["ORPHAN_MEM"]
assert not any(ptr in m.get("sources", []) for m in d), "orphan 原件被泛化指针引用"
assert any(m["scope"] == "project:orphan" and m["status"] == "active" for m in d), \
    "orphan 原件应原位保留（双活）"' \
  || { echo "FAIL(4 L2): team 库构成不符"; exit 1; }
# 等价簇成员零写入（R-M44-6 豁免）：mcp-gateway 原件不标不归并，仍 active
curl -sf "$URL/api/memories/$GW_MEM" -H "$(auth_header)" \
  | python3 -c '
import json, sys
m = json.load(sys.stdin)
assert m["status"] == "active" and m["scope"] == "project:mcp-gateway", m' \
  || { echo "FAIL(4 L2): 等价簇成员被触达（应零写入原位 active）"; exit 1; }
echo "  (e/f) team:eng 泛化件（双指针）+ 孤儿 no_team_mapping + 等价件零触达 ✓"

# （c 续）第二、三轮持续缺席：memo 生效的跨轮稳定性（再等 ≥2 轮后复查）
sleep 2.5
m44no_absent \
  || { echo "FAIL(3 L1): M44NO 在后续 dream 轮次出现晋升行（否决 memo 失效）"; exit 1; }
echo "  (c 续) M44NO 跨轮持续缺席（pv: memo 生效）✓"

# ============ 段 5：events 白盒直查（sqlite——accept-m30 §5 手法）============
echo "== 5) events 回放（dream.promote 计数面 + approved 双 pipeline + 审计）=="
events_ok() {
  python3 - "$WORK/data" "$PROM_ID" "$TEAM_ID" "$ALICE_OK" <<'PY'
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1] + "/lingtai.db")
# dream.promote：l1 四桶 + l2 两桶累计 + owners 恰 {alice}（carol reader 不送判）
rows = conn.execute("SELECT payload FROM events WHERE kind = 'dream.promote'").fetchall()
assert rows, "dream.promote 事件缺"
l1, l2, owners = {}, {}, set()
for (p,) in rows:
    d = json.loads(p)
    owners.update(d.get("owners") or [])
    for k, v in (d.get("l1") or {}).items():
        l1[k] = l1.get(k, 0) + v
    for k, v in (d.get("l2") or {}).items():
        l2[k] = l2.get(k, 0) + v
assert l1.get("promoted", 0) >= 1, l1
assert l1.get("pending_proposed", 0) >= 1, l1
assert l1.get("declined", 0) >= 1, l1
assert l1.get("skipped_not_member", 0) >= 1, l1
assert l2.get("generalized", 0) >= 1, l2
assert l2.get("no_team_mapping", 0) >= 2, l2
assert owners == {"alice"}, owners
# memories.approved：promote/generalize 双 pipeline（actor=dream、auto: 前缀）
rows = conn.execute(
    "SELECT actor, payload FROM events WHERE kind = 'memories.approved'").fetchall()
pipes = {}
for actor, p in rows:
    d = json.loads(p)
    assert actor == "dream", actor
    assert str(d.get("reason", "")).startswith("auto: "), d
    assert d.get("memory_id") and d.get("pipeline"), d
    pipes.setdefault(d["pipeline"], set()).add(d["memory_id"])
assert pipes.get("promote") == {sys.argv[2]}, pipes.get("promote")
assert pipes.get("generalize") == {sys.argv[3]}, pipes.get("generalize")
# project.team.set 审计事件（REST PUT 面）
rows = conn.execute(
    "SELECT payload FROM events WHERE kind = 'project.team.set'").fetchall()
assert any(
    json.loads(p[0]).get("project") == "lingtai"
    and json.loads(p[0]).get("team") == "team:eng"
    for p in rows), rows
PY
}
wait_for "5 events" "dream.promote/approved/project.team.set 事件面落地" events_ok
echo "  events：l1 四桶 + l2 两桶 + owners={alice} + 双 pipeline approved + 审计事件 ✓"

# ============ 段 6：MCP 冒烟（/mcp 直挂——accept-m31 三步流 + bearer）============
echo "== 6) MCP mem_source 记忆指针族（lt:promote:/lt:generalize: 回溯原件）=="
# streamable-http 三步流（accept-m31 手法）：initialize（取 session id）→
# notifications/initialized → 逐 tools/call（鉴权面：bearer——/mcp 超管专用）
MCP_SID=""
mcp_init() {
  MCP_SID=$(curl -s --max-time 10 -D - -o "$WORK/mcp-init.txt" -X POST "$URL/mcp" \
    -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"acc","version":"0"}}}' \
    | awk 'tolower($1)=="mcp-session-id:"{print $2}' | tr -d '\r')
  [ -n "$MCP_SID" ] || return 1
  curl -s -o /dev/null -X POST "$URL/mcp" \
    -H "authorization: Bearer $TOKEN" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -H "mcp-session-id: $MCP_SID" \
    -d '{"jsonrpc":"2.0","method":"notifications/initialized"}'
}
mcp_result() { # $1=method $2=params-json → stdout=该请求的 result
  curl -s --max-time 15 -X POST "$URL/mcp" \
    -H "authorization: Bearer $TOKEN" \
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
mcp_init || { echo "FAIL(6 MCP): /mcp initialize 三步流失败"; exit 1; }

# mem_source 晋升件：lt:promote: 指针回溯个人库原件（kind=memory、id/status 对位）
SRC=$(mcp_result tools/call "{\"name\":\"mem_source\",\"arguments\":{\"id\":\"$PROM_ID\"}}") \
  || { echo "FAIL(6 MCP): mem_source 晋升件调用失败"; exit 1; }
echo "$SRC" | PROM_ID="$PROM_ID" ALICE_OK="$ALICE_OK" python3 -c '
import json, os, sys
r = json.load(sys.stdin)
assert not r.get("isError"), r
v = r["structuredContent"]
assert v["memory"]["id"] == os.environ["PROM_ID"], v
assert v["memory"]["scope"] == "project:lingtai", v
srcs = v["sources"]
assert len(srcs) == 1, srcs
e = srcs[0]
assert e["kind"] == "memory", e
assert e["pointer"] == "lt:promote:" + os.environ["ALICE_OK"], e
assert e["id"] == os.environ["ALICE_OK"], e
assert e["status"] == "active", e
assert e["excerpt"], e' \
  || { echo "FAIL(6 MCP): mem_source 晋升件回溯不符（$SRC）"; exit 1; }
# mem_source 泛化件：恰两条 lt:generalize: 指针回溯两原件
SRC=$(mcp_result tools/call "{\"name\":\"mem_source\",\"arguments\":{\"id\":\"$TEAM_ID\"}}") \
  || { echo "FAIL(6 MCP): mem_source 泛化件调用失败"; exit 1; }
echo "$SRC" | TEAM_ID="$TEAM_ID" PROM_ID="$PROM_ID" GW_MEM="$GW_MEM" python3 -c '
import json, os, sys
r = json.load(sys.stdin)
assert not r.get("isError"), r
v = r["structuredContent"]
assert v["memory"]["id"] == os.environ["TEAM_ID"], v
by_ptr = {e["pointer"]: e for e in v["sources"]}
assert len(by_ptr) == 2, v
for ptr, oid in [("lt:generalize:" + os.environ["PROM_ID"], os.environ["PROM_ID"]),
                 ("lt:generalize:" + os.environ["GW_MEM"], os.environ["GW_MEM"])]:
    e = by_ptr[ptr]
    assert e["kind"] == "memory" and e["id"] == oid and e["status"] == "active", e' \
  || { echo "FAIL(6 MCP): mem_source 泛化件回溯不符（$SRC）"; exit 1; }
# mem_get 晋升件正常（DTO 键 + 指针在列）
GOT=$(mcp_result tools/call "{\"name\":\"mem_get\",\"arguments\":{\"id\":\"$PROM_ID\"}}") \
  || { echo "FAIL(6 MCP): mem_get 调用失败"; exit 1; }
echo "$GOT" | PROM_ID="$PROM_ID" ALICE_OK="$ALICE_OK" python3 -c '
import json, os, sys
v = json.load(sys.stdin)["structuredContent"]
assert v["id"] == os.environ["PROM_ID"] and v["status"] == "active", v
assert "lt:promote:" + os.environ["ALICE_OK"] in v["sources"], v' \
  || { echo "FAIL(6 MCP): mem_get 晋升件不符（$GOT）"; exit 1; }
echo "  mem_source 双面前溯（lt:promote:/lt:generalize: → 原件）+ mem_get ✓"

# ============ 段 7：gen agents-md 项目共享段（Part D-1 消费面）============
echo "== 7) gen agents-md 项目共享段（--project lingtai → 「项目共享规则：lingtai」）=="
LINGTAI_URL="$URL" LINGTAI_TOKEN="$TOKEN" "$BIN" gen --target agents-md \
  --out "$WORK/AGENTS.md" --project lingtai \
  || { echo "FAIL(7 gen): gen agents-md 退出非 0"; exit 1; }
grep -q "项目共享规则：lingtai" "$WORK/AGENTS.md" \
  || { echo "FAIL(7 gen): 产物缺「项目共享规则：lingtai」节"; exit 1; }
python3 - "$WORK/AGENTS.md" "$TITLE_OK" <<'PY' \
  || { echo "FAIL(7 gen): 项目共享节内缺晋升件条目（$TITLE_OK）"; exit 1; }
import sys
md = open(sys.argv[1], encoding="utf-8").read()
head = md.find("项目共享规则：lingtai")
assert head >= 0, md
assert sys.argv[2] in md[head:], "晋升件条目应落在项目共享节内"
PY
echo "  gen agents-md：项目共享节在位且含晋升件条目 ✓"

echo "ALL PASS"
