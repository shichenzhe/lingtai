#!/usr/bin/env bash
# LingTai: SessionEnd（会话真正结束）归档 transcripts 底账
#
# 批 15 C3 outbox 待发队列：serve 宕机/超时窗口的归档不再静默丢失——
# 失败原子落 ~/.lingtai/outbox/，下个会话结束（及本次启动）先重放
# 积压（2xx 删文件，失败留下轮；上限 50 条超限丢最旧并告警到 stderr）。
# 手工验收：起 mock 端点→停服→结束会话→验 outbox 落盘→起服→再结束
# 会话→验文件被重放删除且 /api/capture 收到两条。
command -v lingtai >/dev/null 2>&1 || exit 0
input=$(cat)
tp=$(printf '%s' "$input" | sed -n 's/.*"transcript_path"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
sid=$(printf '%s' "$input" | sed -n 's/.*"session_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
[ -f "$tp" ] || exit 0
project=$(basename "${PWD}")
payload=$(jq -n --arg m "$(hostname -s)" --arg p "$project" --arg s "${sid:-unknown}" \
  --arg a "claude-code" --rawfile c "$tp" \
  '{kind:"transcript", payload:{machine:$m, project:$p, session_id:$s, agent:$a, content:$c}}')
# M8 鉴权：本脚本直连 curl（不经 CLI），须显式带凭证——serve 开启
# [server] auth_token 时导出 LINGTAI_TOKEN 即自动携带；缺省/纯空白则不注入
# （服务端鉴权关闭态无害）。判空带 trim（M8-T3，与 Rust 侧
# effective_auth_token 的 trim 语义对齐：纯空白 env 视为未配置，不拼
# 空白值头）。
tok="${LINGTAI_TOKEN:-}"
tok="${tok#"${tok%%[![:space:]]*}"}"   # 去前导空白
tok="${tok%"${tok##*[![:space:]]}"}"   # 去尾随空白
auth_headers=()
[ -n "$tok" ] && auth_headers=(-H "X-Lingtai-Token: ${tok}")

url="${LINGTAI_URL:-http://127.0.0.1:8420}/api/capture"
outbox="${HOME}/.lingtai/outbox"
mkdir -p "$outbox" 2>/dev/null || true

# 单文件投递：2xx = 成功；curl 失败/非 2xx = 失败（供重放判定）
deliver_file() {
  local code
  code=$(curl -s -o /dev/null -w '%{http_code}' -m 5 -X POST "$url" \
    -H 'content-type: application/json' "${auth_headers[@]}" \
    -d @"$1" 2>/dev/null)
  [ "$code" -ge 200 ] 2>/dev/null && [ "$code" -lt 300 ] 2>/dev/null
}

# 重放积压（启动先行）：成功删文件、失败留下轮；上限 50 丢最旧
replay_outbox() {
  [ -d "$outbox" ] || return 0
  local files
  files=$(ls -t "$outbox"/session-end-*.json 2>/dev/null) || return 0
  local count
  count=$(printf '%s\n' "$files" | grep -c . || true)
  if [ "$count" -gt 50 ]; then
    printf '%s\n' "$files" | tail -n +51 | while IFS= read -r old; do
      rm -f "$old"
    done
    echo "[lingtai outbox] over 50 entries; dropped oldest" >&2
  fi
  for f in "$outbox"/session-end-*.json; do
    [ -f "$f" ] || continue
    if deliver_file "$f"; then
      rm -f "$f"
    fi
  done
}

replay_outbox

code=$(curl -s -o /dev/null -w '%{http_code}' -m 5 -X POST "$url" \
  -H 'content-type: application/json' "${auth_headers[@]}" \
  -d "$payload" 2>/dev/null)
if [ "$code" -ge 200 ] 2>/dev/null && [ "$code" -lt 300 ] 2>/dev/null; then
  exit 0
fi
# 投递失败：原子落 outbox（临时名 + mv——要么完整要么不存在）
tmpf=$(mktemp "$outbox/.tmp-XXXXXX" 2>/dev/null) || exit 0
printf '%s' "$payload" > "$tmpf" && \
  mv "$tmpf" "$outbox/session-end-$(date +%s)-$$.json" 2>/dev/null || rm -f "$tmpf"
exit 0
