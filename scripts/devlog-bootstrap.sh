#!/usr/bin/env bash
# LingTai M35 devpipeline Task 2：devlog 自举落库 + dream 全链跑真。
# 输入 = Claude Code 会话 jsonl 目录（多 Agent 采集改造：`lingtai session
# ingest claude-code --path` 落库——切段/脱敏/时间保真 at 由 lingtai-ingest 公共层
# 施加；原 convert_devlog example 已退役），等 dream 五级消化收敛，产出库
# 快照目录（默认 /tmp/lingtai-devlog-pre）。
#
# 用法：
#   scripts/devlog-bootstrap.sh [--resume] <jsonl目录> [data_dir] [serve_port]
#   --resume 允许非空库目录续跑（超时截断后接着等）：encode 水位自然
#           推进——未扫段继续编码，已编码段重 import 判 exact 无害替换；
#           **注意 parse_fail 段的水位同样已推进、续跑不会重试**（encode
#           各失败分类均推水位）——重编失败段须换新目录整库重采。
# 环境变量（除 DEVLOG_LLM_KEY 必填外，缺省值均可跑）：
#   DEVLOG_LLM_URL    omlx 根，缺省 http://127.0.0.1:8002/v1
#   DEVLOG_LLM_KEY    omlx Bearer 密钥（**必填**——真实密钥不再内置缺省，
#                     M35 终审 F-4；缺失在探活前 FAIL 指路 export）
#   DEVLOG_CHAT_MODEL 编码/审计/升格/归并/画像 chat 模型，缺省
#                     qwen3.8-27b-4bit（非 thinking，无 enable_thinking 键
#                     ——模板不发送该键；模型名含 Qwen3.6/Thinking 时自动
#                     追加 enable_thinking = false）
#   DEVLOG_ENABLE_THINKING  auto|false|true，缺省 auto（按模型名判）；
#                     显式覆盖 enable_thinking 键的发送
#   DEVLOG_TIMEOUT_SECS 收敛等待硬上限，缺省 14400（4h；超时后可
#                     --resume 续跑）
#   DEVLOG_POLL_SECS  收敛轮询间隔，缺省 15
#
# 时间保真链（本里程碑立项目标，不可妥协）：
#   源 jsonl 窗首消息 timestamp → import payload 可选 at 字段（公共层
#   透传，缺省墙钟零漂移）→ transcripts.at 事件时间 → dream encode 的
#   lt:t: 指针 / T1 检索时间上下文。脚本落库后抽 3 段核对源文件确实存在
#   该 timestamp（失真即 FAIL，不静默放行）。
#
# 收敛判据（T2 评审 F1 根修——旧「memories 总量 4 轮不变」代理在
# link/audit 长相位静默期误判，实测 135s 杀 serve 仅消化 20/346）：
#   主门（白盒，与 at 保真硬门同款手法）：events 表 kind='dream.encode'
#   的 payload.transcripts_scanned **累计 == 总段数**——encode 只在
#   scanned>0 时落事件，累计即已消费段数（parse_fail/llm_error 也算
#   已消费：水位推进）；
#   次门：memories 总量连续 4 轮轮询不变（扫描尽但 audit/merge/profile
#   后处理仍在动的早收防护）。
#   **两门齐过**才算收敛；硬超时兜底（超时可 --resume 续跑）。
set -euo pipefail
cd "$(dirname "$0")/.."
BIN="$PWD/target/debug/lingtai"

RESUME=0
if [ "${1:-}" = "--resume" ]; then
  RESUME=1
  shift
fi
JSONL_DIR=${1:?用法：scripts/devlog-bootstrap.sh [--resume] <jsonl目录> [data_dir] [serve_port]}
DATA_DIR=${2:-/tmp/lingtai-devlog-pre}
PORT=${3:-18460}

LLM_URL=${DEVLOG_LLM_URL:-http://127.0.0.1:8002/v1}
LLM_KEY=${DEVLOG_LLM_KEY:-REQUIRED-set-DEVLOG_LLM_KEY}
CHAT_MODEL=${DEVLOG_CHAT_MODEL:-qwen3.8-27b-4bit}
EMBED_MODEL=${DEVLOG_EMBED_MODEL:-bge-m3-mlx-8bit}
TIMEOUT_SECS=${DEVLOG_TIMEOUT_SECS:-14400}
POLL_SECS=${DEVLOG_POLL_SECS:-15}
# 注：project 口径随多 Agent 采集统一为"源目录名"（lingtai-ingest 公共层），
# 原 DEVLOG_PROJECT 覆盖键退役。

command -v jq >/dev/null 2>&1 || { echo "FAIL: 缺 jq"; exit 1; }
command -v sqlite3 >/dev/null 2>&1 || { echo "FAIL: 缺 sqlite3"; exit 1; }
[ -x "$BIN" ] || { echo "FAIL: 缺 ${BIN}（先 cargo build -p lingtai-cli）"; exit 1; }
[ -d "$JSONL_DIR" ] || { echo "FAIL: jsonl 目录不存在：$JSONL_DIR"; exit 1; }

# 预检：dry-run 拿段数（多 Agent 采集入口；stderr 另有详细 stats）
DRY=$("$BIN" session ingest claude-code --path "$JSONL_DIR" --dry-run 2>/dev/null) \
  || { echo "FAIL: dry-run 预检失败（上输出）"; exit 1; }
N=$(printf '%s\n' "$DRY" | grep -o '| 段 [0-9]* |' | grep -o '[0-9]*' | head -1)
[ -n "$N" ] && [ "$N" -gt 0 ] || { echo "FAIL: 段数为 0（目录非 Claude Code 会话 jsonl？）：$JSONL_DIR"; exit 1; }
echo "== devlog bootstrap：$N 段 -> ${DATA_DIR}（chat=$CHAT_MODEL embed=${EMBED_MODEL} resume=${RESUME}）=="

# ---- 前置：真 LLM 端点探活（fail-fast，不进到一半才发现没模型）----
if [ "$LLM_KEY" = "REQUIRED-set-DEVLOG_LLM_KEY" ]; then
  echo "FAIL: DEVLOG_LLM_KEY 未设置（真实端点密钥不再内置缺省，M35 终审 F-4）——export DEVLOG_LLM_KEY=<omlx 端点密钥> 后重跑"
  exit 1
fi
code=$(curl -s -o /dev/null -w '%{http_code}' --connect-timeout 3 \
  -H "Authorization: Bearer $LLM_KEY" "$LLM_URL/models")
[ "$code" = "200" ] || { echo "FAIL: omlx 端点不可用（$LLM_URL/models 得 ${code}；密钥经 DEVLOG_LLM_KEY 提供）"; exit 1; }

# ---- 数据目录：缺省要求空起点（残留库会让段计数/收敛判据失真）；
# --resume 显式放行（续跑语义见文件头）----
if [ "$RESUME" -eq 0 ] && [ -e "$DATA_DIR/lingtai.db" ]; then
  echo "FAIL: $DATA_DIR 已有库（lingtai.db 在）——自举要求空目录；续跑加 --resume，重采换目录"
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

# enable_thinking 键发送策略（F2）：缺省 qwen3.8 非 thinking——不发送该键
# （请求形状零漂移）；thinking 系模型（模型名含 Qwen3.6/Thinking）自动
# 追加 enable_thinking = false；DEVLOG_ENABLE_THINKING 显式覆盖。
THINKING_LINE=""
case "${DEVLOG_ENABLE_THINKING:-auto}" in
  auto)
    case "$CHAT_MODEL" in
      *Qwen3.6* | *Thinking*) THINKING_LINE=$'\nenable_thinking = false' ;;
    esac
    ;;
  false) THINKING_LINE=$'\nenable_thinking = false' ;;
  true) THINKING_LINE=$'\nenable_thinking = true' ;;
  *) { echo "FAIL: DEVLOG_ENABLE_THINKING 取值 auto|false|true"; exit 1; } ;;
esac

cat > "$DATA_DIR/serve.toml" <<EOF
[server]
bind = "127.0.0.1:$PORT"

[storage]
data_dir = "$DATA_DIR"

[llm.chat]
base_url = "$LLM_URL"
model = "$CHAT_MODEL"
api_key = "$LLM_KEY"$THINKING_LINE

[llm.embedding]
base_url = "$LLM_URL"
model = "$EMBED_MODEL"
api_key = "$LLM_KEY"
dims = 1024

[dream]
schedule_secs = 5
audit_sample = ${DEVLOG_AUDIT_SAMPLE:-2}
upgrade_scan = ${DEVLOG_UPGRADE_SCAN:-10}
merge_scan = ${DEVLOG_MERGE_SCAN:-10}
profile = true
EOF

URL="http://127.0.0.1:$PORT"
"$BIN" -l info serve --config "$DATA_DIR/serve.toml" >>"$DATA_DIR/serve.log" 2>&1 & SRV=$!
for _ in $(seq 50); do
  curl -s -o /dev/null --connect-timeout 1 "$URL/api/index" && break
  sleep 0.2
done
curl -s -o /dev/null --connect-timeout 1 "$URL/api/index" \
  || { echo "FAIL: serve 未就绪（日志尾部：）"; tail -5 "$DATA_DIR/serve.log"; exit 1; }

# 收敛目标基线（F1）：本次 capture 前的 encode 累计已消费数。resume 场景
# 重捕获的行拿新 ULID（> 旧水位）会被再扫一遍（Unchanged → skipped_dup），
# 故目标是 base + N（fresh 跑 base=0 即 N），不是绝对 N。
BASE_SCANNED=$(sqlite3 "$DATA_DIR/lingtai.db" \
  "SELECT COALESCE(sum(json_extract(payload,'\$.transcripts_scanned')),0) FROM events WHERE kind='dream.encode'")
TARGET=$((BASE_SCANNED + N))

# ---- 落库（多 Agent 采集入口：切段/脱敏/at 保真归 lingtai-ingest 公共层；
# REST /api/capture 与 Claude Code session-end hook 同端点同语义）----
echo "== lingtai session ingest：$N 段（at 保真）=="
"$BIN" session ingest claude-code --path "$JSONL_DIR" \
  || { echo "FAIL: lingtai session ingest 失败（serve 日志尾部：）"; tail -5 "$DATA_DIR/serve.log"; exit 1; }
# 落库行数核对：transcripts 行数 == dry-run 段数（fresh 跑）
ROWS=$(sqlite3 "$DATA_DIR/lingtai.db" 'SELECT count(*) FROM transcripts')
[ "$ROWS" -eq "$N" ] \
  || { echo "FAIL: 落库 $ROWS 段 != 预检 $N 段（重放 exact 替换不应增减行）"; exit 1; }
echo "  imported $ROWS/$N 段"

# ---- 时间保真核对（立项目标）：抽 3 段——库侧 (session_id, at 秒面) 的
# 窗首 timestamp 必须真实存在于源 jsonl（事件时间非墙钟的源侧证据；秒面
# 前缀 grep——源 timestamp 毫秒形、库侧纳秒 normalize，前缀对齐）----
echo "== 核对 transcripts.at 保真（抽 3 段对源）=="
sqlite3 "$DATA_DIR/lingtai.db" \
  'SELECT session_id || " " || substr(at, 1, 19) FROM transcripts ORDER BY session_id LIMIT 3' \
  | while IFS=' ' read -r sid at; do
    stem=${sid%-w*}
    f="$JSONL_DIR/${stem}.jsonl"
    [ -f "$f" ] || { echo "FAIL: 源文件缺席：$f"; exit 1; }
    grep -q "\"timestamp\":\"${at}" "$f" \
      || { echo "FAIL: $sid 的 at ${at} 不存在于源 ${stem}.jsonl（时间失真）"; exit 1; }
    echo "  $sid at=${at} ✓"
  done
echo "  抽样保真核对通过"

# ---- dream 收敛等待（F1 根修：白盒水位主门 + 总量稳态次门 + 硬超时）----
# 主门：dream.encode 事件累计 transcripts_scanned >= base+N（sqlite 白盒
# 直查，与 at 保真硬门同款手法——encode 只在 scanned>0 落事件，累计即
# 已消费段数；base 见上方基线注释，fresh 跑即 N）；次门：memories 总量
# 连续 4 轮不变（纯 resume 的全 skipped_dup 轮 memories 不动——主门保
# 住"扫完"语义，次门防 fresh 跑扫描尽但 audit/merge/profile 后处理仍在
# 动的早收）。两门齐过才算收敛。
echo "== 等 dream 消化（主门 encode 累计 scanned >= ${TARGET}〔base=$BASE_SCANNED+N〕；次门 memories 连续 4 轮 $POLL_SECS s 不变；上限 ${TIMEOUT_SECS}s）=="
start=$(date +%s)
stable=0
last_mem=-1
while :; do
  now=$(date +%s)
  if [ $((now - start)) -ge "$TIMEOUT_SECS" ]; then
    echo "WARN: 收敛超时（${TIMEOUT_SECS}s）——库快照按当前状态收下；续跑：scripts/devlog-bootstrap.sh --resume $JSONL_DIR $DATA_DIR ${PORT}（日志见 $DATA_DIR/serve.log）"
    break
  fi
  stats=$(curl -s "$URL/api/stats")
  mem=$(echo "$stats" | jq '.memories.total')
  scanned=$(sqlite3 "$DATA_DIR/lingtai.db" \
    "SELECT COALESCE(sum(json_extract(payload,'\$.transcripts_scanned')),0) FROM events WHERE kind='dream.encode'")
  if [ "$scanned" -ge "$TARGET" ] && [ "$mem" = "$last_mem" ]; then
    stable=$((stable + 1))
  else
    stable=0
  fi
  last_mem=$mem
  echo "  [$((now - start))s] encode_scanned=$scanned/$TARGET memories=$mem stable=$stable/4"
  if [ "$scanned" -ge "$TARGET" ] && [ "$stable" -ge 4 ]; then
    break
  fi
  sleep "$POLL_SECS"
done

# ---- 收尾报告（库快照即 ${DATA_DIR}；serve 停止保快照静默）----
stats=$(curl -s "$URL/api/stats")
echo "== 库快照：$DATA_DIR =="
echo "transcripts: $(echo "$stats" | jq '.transcripts')"
echo "memories:    $(echo "$stats" | jq -c '.memories')"
echo "vectors:     $(echo "$stats" | jq '.vectors')"
echo "encode 累计已消费段数: $(sqlite3 "$DATA_DIR/lingtai.db" \
  "SELECT COALESCE(sum(json_extract(payload,'\$.transcripts_scanned')),0) FROM events WHERE kind='dream.encode'")（目标 $TARGET = base $BASE_SCANNED + ${N}）"
echo "encode 累计 parse_fail（永久跳过段）: $(sqlite3 "$DATA_DIR/lingtai.db" \
  "SELECT COALESCE(sum(json_extract(payload,'\$.skipped_parse_fail')),0) FROM events WHERE kind='dream.encode'")"
echo "dream.encode 最近报告: $(echo "$stats" | jq -c '.dream.encode // "null"')"
echo "ALL DONE（serve 已停；快照目录含 lingtai.db + serve.log + serve.toml）"
