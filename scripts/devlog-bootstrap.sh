#!/usr/bin/env bash
# LingTai M35 devpipeline Task 2：devlog 自举落库 + dream 全链跑真。
# 输入 = convert_devlog 产出的 transcripts dataset JSON（时间保真 at），
# 逐段 capture 进真 serve（真 LLM：omlx bge-m3 嵌入 + Qwen3.6 编码），
# 等 dream 五级消化收敛，产出库快照目录（默认 /tmp/lingtai-devlog-pre）。
#
# 用法：
#   scripts/devlog-bootstrap.sh <dataset.json> [data_dir] [serve_port]
# 环境变量（缺省值均可跑）：
#   DEVLOG_LLM_URL    omlx 根，缺省 http://127.0.0.1:8002/v1
#   DEVLOG_LLM_KEY    omlx Bearer 密钥（缺省 hd123*pos——本机开发端点）
#   DEVLOG_CHAT_MODEL 编码/审计/升格/归并/画像 chat 模型，
#                     缺省 Qwen3.6-35B-A3B-4bit（brief 指定 Qwen3.6 +
#                     enable_thinking=false；慢机可换 qwen3.8-27b-4bit）
#   DEVLOG_TIMEOUT_SECS 收敛等待硬上限，缺省 14400（4h——全量 346 段
#                     × 串行 LLM 调用的保守上界；冒烟 1 段分钟级）
#   DEVLOG_POLL_SECS  收敛轮询间隔，缺省 15
#
# 时间保真链（本里程碑立项目标，不可妥协）：
#   dataset 的 at（窗首消息 timestamp）→ capture payload 可选 at 字段
#   （M35 Task 2 扩展，缺省墙钟零漂移）→ transcripts.at 事件时间 →
#   dream encode 的 lt:t: 指针 / T1 检索时间上下文。脚本落库后用 sqlite
#   直查核对 transcripts.at == dataset.at（失真即 FAIL，不静默放行）。
#
# 收敛判据（encode 水位不可直接观测，用双稳态代理）：
#   GET /api/stats 的 transcripts 计数 == 段数（全部落库）且
#   memories 总量连续 4 轮轮询不变（encode 不再产新行；audit/merge 只改
#   status 不改总量）——外加硬超时兜底。
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="$PWD/target/debug/lingtai"

DATASET=${1:?用法：scripts/devlog-bootstrap.sh <dataset.json> [data_dir] [serve_port]}
DATA_DIR=${2:-/tmp/lingtai-devlog-pre}
PORT=${3:-18460}

LLM_URL=${DEVLOG_LLM_URL:-http://127.0.0.1:8002/v1}
LLM_KEY=${DEVLOG_LLM_KEY:-hd123*pos}
CHAT_MODEL=${DEVLOG_CHAT_MODEL:-Qwen3.6-35B-A3B-4bit}
EMBED_MODEL=${DEVLOG_EMBED_MODEL:-bge-m3-mlx-8bit}
TIMEOUT_SECS=${DEVLOG_TIMEOUT_SECS:-14400}
POLL_SECS=${DEVLOG_POLL_SECS:-15}
PROJECT=${DEVLOG_PROJECT:-shu-yuanshen}

command -v jq >/dev/null 2>&1 || { echo "FAIL: 缺 jq"; exit 1; }
command -v sqlite3 >/dev/null 2>&1 || { echo "FAIL: 缺 sqlite3"; exit 1; }
[ -x "$BIN" ] || { echo "FAIL: 缺 ${BIN}（先 cargo build -p lingtai-cli）"; exit 1; }
[ -f "$DATASET" ] || { echo "FAIL: dataset 不存在：$DATASET"; exit 1; }

N=$(jq 'length' "$DATASET")
[ "$N" -gt 0 ] || { echo "FAIL: dataset 为空"; exit 1; }
echo "== devlog bootstrap：$N 段 -> ${DATA_DIR}（chat=$CHAT_MODEL embed=${EMBED_MODEL}）=="

# ---- 前置：真 LLM 端点探活（fail-fast，不进到一半才发现没模型）----
code=$(curl -s -o /dev/null -w '%{http_code}' --connect-timeout 3 \
  -H "Authorization: Bearer $LLM_KEY" "$LLM_URL/models")
[ "$code" = "200" ] || { echo "FAIL: omlx 端点不可用（$LLM_URL/models 得 ${code}）"; exit 1; }

# ---- 数据目录：自举库要求空起点（残留库会让段计数/收敛判据失真）----
if [ -e "$DATA_DIR/lingtai.db" ]; then
  echo "FAIL: $DATA_DIR 已有库（lingtai.db 在）——自举要求空目录，请换目录或清理"
  exit 1
fi
mkdir -p "$DATA_DIR"

# ---- serve 配置：真 LLM + dream 全链开（schedule 5s；不设 default_user——
# owner=default → personal:default 对齐链〔T1 评审确认的 default owner 链〕；
# 其余缺省 redact=true 沿安全默认）----
SRV=""
cleanup() {
  kill ${SRV:-} 2>/dev/null || true
  wait ${SRV:-} 2>/dev/null || true
}
trap cleanup EXIT

cat > "$DATA_DIR/serve.toml" <<EOF
[server]
bind = "127.0.0.1:$PORT"

[storage]
data_dir = "$DATA_DIR"

[llm.chat]
base_url = "$LLM_URL"
model = "$CHAT_MODEL"
api_key = "$LLM_KEY"
enable_thinking = false

[llm.embedding]
base_url = "$LLM_URL"
model = "$EMBED_MODEL"
api_key = "$LLM_KEY"
dims = 1024

[dream]
schedule_secs = 5
audit_sample = 2
upgrade_scan = 10
merge_scan = 10
profile = true
EOF

URL="http://127.0.0.1:$PORT"
"$BIN" -l info serve --config "$DATA_DIR/serve.toml" >"$DATA_DIR/serve.log" 2>&1 & SRV=$!
for _ in $(seq 50); do
  curl -s -o /dev/null --connect-timeout 1 "$URL/api/index" && break
  sleep 0.2
done
curl -s -o /dev/null --connect-timeout 1 "$URL/api/index" \
  || { echo "FAIL: serve 未就绪（日志尾部：）"; tail -5 "$DATA_DIR/serve.log"; exit 1; }

# ---- 逐段 capture（payload.at = 窗首消息 timestamp，时间保真透传）----
echo "== capture $N 段（at 保真）=="
for i in $(seq 0 $((N - 1))); do
  payload=$(jq -c --arg project "$PROJECT" --argjson i "$i" \
    '.[$i] | {kind:"transcript",
      payload:{machine:.machine, project:$project, session_id:.session_id,
               agent:"claude-code", content:.content, at:.at}}' \
    "$DATASET")
  http=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$URL/api/capture" \
    -H 'content-type: application/json' -d "$payload")
  [ "$http" = "204" ] || {
    echo "FAIL: capture 第 $i 段非 204（得 ${http}）：$(echo "$payload" | head -c 200)"
    exit 1
  }
  # 进度：每 20 段一行
  [ $(( (i + 1) % 20 )) -eq 0 ] && echo "  captured $((i + 1))/$N"
done
echo "  captured $N/$N"

# ---- 时间保真核对（立项目标）：transcripts.at == dataset.at（秒面对齐：
# 库侧 normalize 为 UTC Z 纳秒形、dataset 原串毫秒——两 face 取
# "YYYY-MM-DDTHH:MM:SS" 前缀比对；语料 timestamp 全为 UTC Z 形）----
echo "== 核对 transcripts.at 保真 =="
sqlite3 "$DATA_DIR/lingtai.db" \
  'SELECT session_id || " " || substr(at, 1, 19) FROM transcripts ORDER BY session_id' \
  > "$DATA_DIR/at_db.txt"
jq -r '.[] | .session_id + " " + (.at | sub("\\.[0-9]+"; "") | sub("Z$"; ""))' \
  "$DATASET" > "$DATA_DIR/at_want.txt"
if ! diff -q "$DATA_DIR/at_want.txt" "$DATA_DIR/at_db.txt" >/dev/null; then
  echo "FAIL: transcripts.at 与 dataset.at 不一致（时间失真）——diff："
  diff "$DATA_DIR/at_want.txt" "$DATA_DIR/at_db.txt" | head -20
  exit 1
fi
echo "  $N 段 at 全数保真（秒面对齐）"

# ---- dream 收敛等待（双稳态代理 + 硬超时）----
echo "== 等 dream 消化（transcripts=$N 且 memories 连续 4 轮 $POLL_SECS s 不变；上限 ${TIMEOUT_SECS}s）=="
start=$(date +%s)
stable=0
last_mem=-1
while :; do
  now=$(date +%s)
  if [ $((now - start)) -ge "$TIMEOUT_SECS" ]; then
    echo "WARN: 收敛超时（${TIMEOUT_SECS}s）——库快照按当前状态收下（serve 日志见 $DATA_DIR/serve.log）"
    break
  fi
  stats=$(curl -s "$URL/api/stats")
  tr=$(echo "$stats" | jq '.transcripts')
  mem=$(echo "$stats" | jq '.memories.total')
  if [ "$tr" = "$N" ] && [ "$mem" = "$last_mem" ]; then
    stable=$((stable + 1))
  else
    stable=0
  fi
  last_mem=$mem
  echo "  [$((now - start))s] transcripts=$tr/$N memories=$mem stable=$stable/4"
  [ "$stable" -ge 4 ] && break
  sleep "$POLL_SECS"
done

# ---- 收尾报告（库快照即 ${DATA_DIR}；serve 停止保快照静默）----
stats=$(curl -s "$URL/api/stats")
echo "== 库快照：$DATA_DIR =="
echo "transcripts: $(echo "$stats" | jq '.transcripts')"
echo "memories:    $(echo "$stats" | jq -c '.memories')"
echo "vectors:     $(echo "$stats" | jq '.vectors')"
echo "dream.encode 最近报告: $(echo "$stats" | jq -c '.dream.encode // "null"')"
echo "ALL DONE（serve 已停；快照目录含 lingtai.db + serve.log + serve.toml）"
