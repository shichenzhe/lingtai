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
curl -s -m 5 -X POST "${LINGTAI_URL:-http://127.0.0.1:8420}/api/capture" \
  -H 'content-type: application/json' -d "$payload" >/dev/null || true
exit 0
