#!/usr/bin/env bash
# LingTai 验收脚本公共骨架库（scripts/lib.sh）。
#
# 建立：R-SCRPT-1（2026-11-25 用户裁定「测试脚本合并去重精简」）——从
# accept-m3/m30/m31/m32/m44/m46 收编逐字一致（或参数化后行为等价）的
# 骨架函数；分歧面不收：cleanup（进程变量名与 PG 清理各脚本异构）、
# mcp_init/mcp_result/create_user（鉴权头差异 + 全局 URL/TOKEN 耦合）、
# rest_add/approve/id_by_anchor/capture 族（签名逐代演化）——均留在
# 各脚本本地定义。
#
# 房冻规约：本库被全部保留面 accept 脚本 source，修改它视同修改所有
# 验收脚本——须控制器显式授权并记 SDD 账本（修订处标记 R-XX-N）。
#
# 用法：accept 脚本 `cd "$(dirname "$0")/.."` 后 `source scripts/lib.sh`。
# 可调缺省（脚本头部设，调用点零改动）：
#   WAIT_HTTP_TRIES  wait_http 尝试次数（缺省 50 ×0.2s；m3 双后端用 100）
#   WAIT_FOR_TRIES   wait_for  尝试次数（缺省 55 ×0.3s；m44 晋升链用 100）

# 随机空闲端口（20 次 × 25000-44999 随机探测；连接被拒 rc=7 即空闲）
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

# 指定端口空闲则用之，否则随机换（$1=期望端口）
fixed_or_free() {
  local p=$1 rc
  set +e
  curl -s -o /dev/null --connect-timeout 1 --max-time 2 "http://127.0.0.1:$p/"
  rc=$?
  set -e
  if [ "$rc" -eq 7 ]; then echo "$p"; else free_port; fi
}

# 轮询 URL 至就绪（$1=URL $2=日志文件，超时打印尾部；$3 或 WAIT_HTTP_TRIES=次数）
wait_http() {
  local i t=${3:-${WAIT_HTTP_TRIES:-50}}
  for i in $(seq "$t"); do
    curl -s -o /dev/null --connect-timeout 1 "$1" && return 0
    sleep 0.2
  done
  echo "（$1 $((t / 5))s 内未就绪；日志尾部：）" >&2
  tail -5 "$2" >&2 2>/dev/null || true
  return 1
}

# 轮询判定函数至成立（$1=段落 $2=描述 $3=判定函数；$4 或 WAIT_FOR_TRIES=次数）
wait_for() {
  local seg=$1 desc=$2 fn=$3 i t=${4:-${WAIT_FOR_TRIES:-55}}
  for i in $(seq "$t"); do
    if "$fn"; then return 0; fi
    sleep 0.3
  done
  echo "FAIL($seg): ${desc}（$t 次×0.3s 内未成立）"
  exit 1
}

# FNV-1a 64 位十六进制（与 core tpointer::content_hash16 同算法——T 指针第三段）
hash16() {
  python3 -c '
import sys
h = 0xcbf29ce484222325
for b in sys.argv[1].encode("utf-8"):
    h ^= b
    h = (h * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
print(f"{h:016x}")' "$1"
}

urlencode() {
  python3 -c 'import urllib.parse, sys; print(urllib.parse.quote(sys.argv[1], safe=""))' "$1"
}

# GET 带/不带 Bearer（$1=url $2=outfile $3=token 可空 → stdout=HTTP code）
fetch() {
  if [ -n "${3:-}" ]; then
    curl -s -o "$2" -w '%{http_code}' -H "authorization: Bearer $3" "$1"
  else
    curl -s -o "$2" -w '%{http_code}' "$1"
  fi
}

# 显式断言计数（m46 起风格：PASS 计数递增；FAIL 带段落名退出）
pass() { PASS=$((PASS + 1)); echo "  PASS[$PASS] $1"; }
fail() { echo "FAIL($1): $2"; exit 1; }
