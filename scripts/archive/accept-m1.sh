#!/usr/bin/env bash
#〔R-SCRPT-2 2026-11-25 用户裁定二轮精简：归档至 scripts/archive/（cargo e2e 覆盖充分面退出日常验证，内容零改动仅 cd 基准上移；复跑直接 bash 本路径）〕
# LingTai M1 验收：对应 spec §10 M1 标准（Task 10）。
# 四段全绿输出 ALL PASS、退出码 0；任一失败立即退出且信息带段落名。
#   1) 双客户端共享        serve 起库 → A 机 save → A/B 机（不同 cwd）search + /api/index + UI 两页
#   2) MCP http (serve)    /mcp initialize → notifications/initialized → tools/call mem_search
#   3) 本地网关            lingtai local（stdio + 127.0.0.1:8421 http 反代），经反代同 MCP 流程
#   4) export + 备份恢复   export 出 <id>.md；最新快照覆盖 lingtai.db（清 WAL/SHM）重启后可读
# 说明：固定使用端口 18420/8421 与 mktemp 数据目录，不触碰 ./data。
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN="$PWD/target/debug/lingtai"
WORK=$(mktemp -d)
PORT=18420
URL="http://127.0.0.1:$PORT"
GW_PORT=8421
GW_URL="http://127.0.0.1:$GW_PORT"

# --- 端口预检（控制器注意事项 3：占用时报清晰错误）---
# exit 7 = 连接被拒（端口空闲）；其余（0 有响应 / 28 连上但无响应等）= 被占用
for p in "$PORT" "$GW_PORT"; do
  set +e
  curl -s -o /dev/null --connect-timeout 1 --max-time 2 "http://127.0.0.1:$p/"
  rc=$?
  set -e
  if [ "$rc" -ne 7 ]; then
    echo "FAIL(准备): 端口 $p 已被占用（本脚本固定使用 18420/8421），请先释放再跑验收"
    exit 1
  fi
done

# --- 配置：换端口与数据目录；备份间隔 300→2s（控制器注意事项 2：让第 4 段必有 post-save 快照）---
sed "s|8420|$PORT|; s|\./data|$WORK/data|; s/interval_secs = 300/interval_secs = 2/" \
  config.example.toml > "$WORK/config.toml"

cargo build -q -p lingtai-cli

SRV=""
GW=""
trap 'kill ${SRV:-} ${GW:-} 2>/dev/null' EXIT

wait_ready() { # $1=日志文件；就绪返回 0
  for _ in $(seq 50); do
    curl -s -o /dev/null "$URL/api/index" && return 0
    sleep 0.2
  done
  echo "FAIL(准备): serve 未在 10s 内就绪；日志尾部："
  tail -5 "$1" >&2
  return 1
}

# MCP streamable-http 三步流（rmcp 0.6.4 stateful 模式实测约定）：
#   POST 必须带 accept: application/json, text/event-stream（否则 406）；
#   initialize 响应头下发 mcp-session-id；不发 notifications/initialized 直接
#   tools/call 会被服务端关闭会话（202），故按协议补发初始化通知。
# 初始化响应体留在 $WORK/mcp-init.txt（调用方可 grep serverInfo）。
mcp_mem_search() { # $1=base URL；stdout=tools/call 响应体（SSE）
  local base=$1 sid
  sid=$(curl -s --max-time 10 -D - -o "$WORK/mcp-init.txt" -X POST "$base/mcp" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"acc","version":"0"}}}' \
    | awk 'tolower($1)=="mcp-session-id:"{print $2}' | tr -d '\r')
  [ -n "$sid" ] || return 1
  curl -s --max-time 10 -o /dev/null -X POST "$base/mcp" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -H "mcp-session-id: $sid" \
    -d '{"jsonrpc":"2.0","method":"notifications/initialized"}' || return 1
  curl -s --max-time 10 -X POST "$base/mcp" \
    -H 'content-type: application/json' \
    -H 'accept: application/json, text/event-stream' \
    -H "mcp-session-id: $sid" \
    -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"mem_search","arguments":{"query":"灵台 验收"}}}'
}

"$BIN" serve --config "$WORK/config.toml" >"$WORK/serve.log" 2>&1 & SRV=$!
wait_ready "$WORK/serve.log"

echo "== 1) 双客户端共享 =="
A_ID=$(LINGTAI_URL=$URL "$BIN" save "A机写入：灵台验收条目" --type episodic --scope personal:hjx | awk '{print $NF}')
[ -n "$A_ID" ] || { echo "FAIL(1 双客户端共享): save 未返回 ULID"; exit 1; }
LINGTAI_URL=$URL "$BIN" search "灵台 验收" --scope personal:hjx | grep -q "$A_ID" \
  || { echo "FAIL(1 双客户端共享): A 机 search 未命中"; exit 1; }
# B 机 = 不同工作目录的另一客户端（绝对路径调用二进制，等价 brief 的 OLDPWD 方案）
(cd "$WORK" && LINGTAI_URL=$URL "$BIN" search "灵台 验收" | grep -q "$A_ID") \
  || { echo "FAIL(1 双客户端共享): B 机客户端（另一 cwd）search 未命中"; exit 1; }
LINGTAI_URL=$URL "$BIN" get "$A_ID" | grep -q "灵台验收条目" \
  || { echo "FAIL(1 双客户端共享): get 未读到正文"; exit 1; }
curl -s "$URL/api/index?scope=personal:hjx" | grep -q "$A_ID" \
  || { echo "FAIL(1 双客户端共享): /api/index 未命中"; exit 1; }
# UI 两页 200（人工清单第 3 项的本机实测依据）
curl -sf -o /dev/null "$URL/" \
  || { echo "FAIL(1 双客户端共享): UI 首页非 200"; exit 1; }
curl -sf -o /dev/null "$URL/memories/$A_ID" \
  || { echo "FAIL(1 双客户端共享): UI 详情页非 200"; exit 1; }

echo "== 2) MCP http (serve) =="
MCP=$(mcp_mem_search "$URL") || { echo "FAIL(2 MCP http): initialize/initialized 流程失败"; exit 1; }
grep -q lingtai "$WORK/mcp-init.txt" \
  || { echo "FAIL(2 MCP http): initialize 结果缺 serverInfo lingtai"; exit 1; }
echo "$MCP" | grep -q "$A_ID" \
  || { echo "FAIL(2 MCP http): mem_search 未命中"; exit 1; }

echo "== 3) 本地网关 =="
# stdin 用管道喂住（stdio MCP 会话随 stdin EOF 退出，不能接 /dev/null）
sleep 60 | LINGTAI_URL=$URL "$BIN" local >"$WORK/gw.log" 2>&1 & GW=$!
GW_READY=0
for _ in $(seq 50); do
  if curl -s -o /dev/null --connect-timeout 1 "$GW_URL/"; then GW_READY=1; break; fi
  sleep 0.2
done
[ "$GW_READY" = 1 ] || { echo "FAIL(3 本地网关): 网关未在 10s 内监听 $GW_PORT；日志尾部："; tail -5 "$WORK/gw.log" >&2; exit 1; }
GWMCP=$(mcp_mem_search "$GW_URL") || { echo "FAIL(3 本地网关): 经反代的 MCP 流程失败"; exit 1; }
echo "$GWMCP" | grep -q "$A_ID" \
  || { echo "FAIL(3 本地网关): mem_search 经反代未命中"; exit 1; }
kill "$GW" 2>/dev/null
GW=""

echo "== 4) export + 备份恢复 =="
"$BIN" export --data-dir "$WORK/data" --out "$WORK/export" >"$WORK/export.log" 2>&1 \
  || { echo "FAIL(4 export+备份恢复): export 失败"; tail -5 "$WORK/export.log" >&2; exit 1; }
[ -f "$WORK/export/personal/hjx/memories/$A_ID.md" ] \
  || { echo "FAIL(4 export+备份恢复): 导出缺 personal/hjx/memories/$A_ID.md"; exit 1; }
sleep 3 # interval=2s：多等一个快照周期，确保存在 post-save 快照
# 取最新快照（tail）：启动瞬间还会产生一份 pre-save 快照，head -1 恢复会丢新写入
SNAP=$(ls "$WORK/data/backups/lingtai-"*.db 2>/dev/null | sort | tail -1)
[ -n "$SNAP" ] || { echo "FAIL(4 export+备份恢复): backups/ 无快照"; exit 1; }
OLD_SRV=$SRV
kill "$OLD_SRV" 2>/dev/null
SRV=""
wait "$OLD_SRV" 2>/dev/null || true # 等 serve 退出并回收（SIGTERM 退出码 143 属预期）
# WAL/SHM 残留会与恢复出的库不匹配，先删再覆盖（控制器注意事项）
rm -f "$WORK/data/lingtai.db-wal" "$WORK/data/lingtai.db-shm"
cp "$SNAP" "$WORK/data/lingtai.db"
"$BIN" serve --config "$WORK/config.toml" >"$WORK/serve2.log" 2>&1 & SRV=$!
wait_ready "$WORK/serve2.log"
curl -s "$URL/api/memories/$A_ID" | grep -q "灵台验收条目" \
  || { echo "FAIL(4 export+备份恢复): 恢复库中缺验收条目 $A_ID"; exit 1; }

echo "ALL PASS"
