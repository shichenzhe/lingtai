#!/usr/bin/env bash
# Web UI 浏览器级行为验证（可选工具链，不进 test-all.sh）：真 serve 进程 +
# 无头 Chromium 走关键路径，源码树形态与发布形态替身各跑一遍。
# 用法与前置见 docs/testing.md §4.3。
#
#   scripts/ui-verify.sh [--form dev|shipped|both] [--suite pages|oauth|console|all]
#                        [--bin <二进制>] [--build] [--keep]
#                        [--scene <id>…] [--only <正则>…] [--only-file <文件>…] [--list] [--audit]
#
# 退出码：0 全过 / 1 有失败项 / 2 脚本自身异常（含用法错、索引缺失或过期、
# 选中却没跑到）/ 3 前置缺失（跳过，不算失败）。
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# playwright-core 解析顺序：PLAYWRIGHT_NODE_PATH → npm 全局目录 → 常见全局目录
# （本仓前端零构建链，不引入 package.json——工具链按机器自行安装）
NODE_PATH="${PLAYWRIGHT_NODE_PATH:-}"
if [ -z "$NODE_PATH" ] && command -v npm >/dev/null 2>&1; then
  NODE_PATH="$(npm root -g 2>/dev/null || true)"
fi
for d in /opt/homebrew/lib/node_modules /usr/local/lib/node_modules /usr/lib/node_modules; do
  [ -d "$d" ] && NODE_PATH="${NODE_PATH:+$NODE_PATH:}$d"
done
export NODE_PATH
exec node "$ROOT/scripts/ui-verify/run.cjs" --root "$ROOT" "$@"
