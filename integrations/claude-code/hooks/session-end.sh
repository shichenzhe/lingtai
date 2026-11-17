#!/usr/bin/env bash
# LingTai: SessionEnd（会话真正结束）归档 transcripts 底账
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
curl -s -m 5 -X POST "${LINGTAI_URL:-http://127.0.0.1:8420}/api/capture" \
  -H 'content-type: application/json' "${auth_headers[@]}" -d "$payload" >/dev/null || true
exit 0
