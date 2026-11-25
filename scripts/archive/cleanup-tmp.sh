#!/usr/bin/env bash
#〔R-SCRPT-2 2026-11-25 用户裁定二轮精简：归档至 scripts/archive/（cargo e2e 覆盖充分面退出日常验证，内容零改动仅 cd 基准上移；复跑直接 bash 本路径）〕
# LingTai: 列出 / 清理 TMPDIR 与 /tmp 中的验收冒烟残留目录（M8-T3 建立；
# M8-T4 按 T3 评审 P2-1/P2-2/P3-3/P3-5 + Minor-1 硬化）。
#
# 背景：scripts/accept-m1/m2/m3/m5/m7 一律 mktemp -d + trap 自清，正常路径
# 零残留；但人工验收/评审冒烟常以 mktemp -d /tmp/lingtai-<特征>.XXXX 落盘，
# 中断（Ctrl-C / 断点调试）即残留。本脚本只认 lingtai- 前缀的真目录（不追
# 符号链接），扫描根 = TMPDIR 与 /tmp（按物理路径去重，两者指同一实体只扫
# 一次）。
#
# 硬化语义（M8-T4）：
#   - 删除只有两条显式通道，不存在盲扫全删：
#       a) 全量 + 计数锁：--yes --count N——删前重扫清单回显，实扫数 ≠ N
#          即整批拒删（防 dry-run 与删除之间列表漂移）；
#       b) 显式目标：--yes <path>...——只删所列路径（dry-run 挑好后精确执
#          行），任一路径不合法即整批拒删（fail-closed）。
#   - 龄保护：默认只处理 mtime ≥ 24h 前的目录（进行中的冒烟目录不动），
#     --any-age 覆盖。
#
# 人工执行，不在任何自动流程（验收脚本/CI）中调用：
#   scripts/cleanup-tmp.sh                        # dry-run：列出（仅 24h 前的）
#   scripts/cleanup-tmp.sh --any-age              # dry-run：不限龄列出
#   scripts/cleanup-tmp.sh --yes --count N [--any-age]   # 全量删（计数锁）
#   scripts/cleanup-tmp.sh --yes <path>... [--any-age]   # 只删所列路径
set -euo pipefail

# 用法独立于此处维护（不按头注行号截取——头注增删行不再弄破 usage）。
usage() {
  cat >&2 <<'EOF'
用法:
  cleanup-tmp.sh [--any-age]                      # dry-run：列出（默认仅 24h 前的）
  cleanup-tmp.sh --any-age                        # dry-run：不限龄列出
  cleanup-tmp.sh --yes --count N [--any-age]      # 全量删：删前回显清单，实扫数 ≠ N 整批拒删
  cleanup-tmp.sh --yes <path>... [--any-age]      # 显式删：只删所列（须为扫描根内 lingtai-*
                                                  #   真目录；龄校验同全量，任一不合法整批拒删）

说明: 扫描根 = TMPDIR 与 /tmp（物理路径去重）；符号链接不追；默认仅处理
      mtime ≥ 24h 前的目录（--any-age 覆盖）。退出码：0 成功 / 1 拒删 /
      2 用法错误。
EOF
  exit 2
}

# ---- 参数解析（bash 3.2 安全：无关联数组；"${1}" 引号包裹杜绝旧版全角
# ---- 字符贴变量名的 unbound variable 崩溃——Minor-1 的根因修复）----
MODE="list"     # list | yes
ANY_AGE=0
COUNT_LOCK=""
TARGETS=""      # 冒号分隔的显式目标（原样路径，逐一校验）

while [ $# -gt 0 ]; do
  case "$1" in
    --yes)     MODE="yes" ;;
    --any-age) ANY_AGE=1 ;;
    --count)
      [ $# -ge 2 ] || { echo "错误: --count 需要一个计数参数（如 --count 3）" >&2; exit 2; }
      COUNT_LOCK="$2"
      shift
      ;;
    -h|--help) usage ;;
    -*)        echo "未知参数: ${1}（支持 --yes / --count N / --any-age / -h）" >&2; usage ;;
    *)         TARGETS="$TARGETS:$1" ;;
  esac
  shift
done

if [ -n "$COUNT_LOCK" ]; then
  case "$COUNT_LOCK" in
    *[!0-9]*|'') echo "错误: --count 需要非负整数（得 ${COUNT_LOCK}）" >&2; exit 2 ;;
  esac
fi
[ -z "$TARGETS" ] || [ -z "$COUNT_LOCK" ] \
  || { echo "错误: 显式目标与 --count 计数锁互斥（二选一：挑路径删，或全量加锁删）" >&2; exit 2; }
if [ "$MODE" = "list" ] && [ -n "$TARGETS" ]; then
  echo "错误: 显式路径仅与 --yes 同用（dry-run 一律列全部）" >&2
  exit 2
fi
if [ "$MODE" = "yes" ] && [ -z "$TARGETS" ] && [ -z "$COUNT_LOCK" ]; then
  echo "错误: --yes 需要显式目标（--yes <path>...）或计数锁（--yes --count N）——不支持无锁盲删" >&2
  exit 2
fi

# ---- 扫描根：TMPDIR（缺省 /tmp）+ /tmp，物理路径去重 ----
roots=""
for r in "${TMPDIR:-/tmp}" /tmp; do
  [ -d "$r" ] || continue
  p=$(cd "$r" && pwd -P) || continue
  case ":$roots:" in
    *":$p:"*) ;; # 已收录
    *) roots="$roots:$p" ;;
  esac
done

# 龄判定：find -mtime +0 = mtime 严格超一个 24h 周期（BSD/GNU 语义一致）；
# --any-age 跳过判定。进行中的冒烟目录（<24h）默认不动。
is_stale() { # $1=目录；过龄 → 0
  if [ "$ANY_AGE" = 1 ]; then return 0; fi
  [ -n "$(find "$1" -maxdepth 0 -mtime +0 2>/dev/null)" ]
}

# ---- 删除清单收集（平行索引数组 + 计数器 n；set -u 下空数组元素展开用
# ${arr[@]+"${arr[@]}"} 守卫——bash <4.4 空数组直接展开会爆 unbound）----
paths=()
sizes=()
n=0
skipped_young=0

add_path() { # $1=已过全部校验的目录
  paths=("${paths[@]+"${paths[@]}"}" "$1")
  sizes=("${sizes[@]+"${sizes[@]}"}" "$(du -sh "$1" 2>/dev/null | cut -f1)")
  n=$((n + 1))
}

# 全量收集（dry-run 与 --yes --count 共用同一扫描）
scan_all() {
  local root d
  local old_ifs=$IFS
  IFS=:
  for root in $roots; do
    [ -n "$root" ] || continue
    for d in "$root"/lingtai-*/; do
      [ -d "$d" ] || continue     # glob 无匹配原样展开 → 跳过
      [ -L "${d%/}" ] && continue # 符号链接不追（防越界删除）
      if ! is_stale "${d%/}"; then
        skipped_young=$((skipped_young + 1))
        continue
      fi
      add_path "${d%/}"
    done
  done
  IFS=$old_ifs
}

# 显式目标校验：任一路径不合法 → 整批拒删（fail-closed，exit 1 零删除）
fail_target() { # $1=路径 $2=原因
  echo "错误: 拒删 ${1}——${2}；本次未删除任何目录。" >&2
  exit 1
}

check_explicit() {
  local t p base root ok old_ifs
  local ifs_backup=$IFS
  IFS=:
  for t in $TARGETS; do
    [ -n "$t" ] || continue
    [ -d "$t" ] || fail_target "$t" "不存在或不是目录"
    [ ! -L "$t" ] || fail_target "$t" "是符号链接（不追链接，防越界删除）"
    p=$(cd "$t" 2>/dev/null && pwd -P) || fail_target "$t" "无法解析物理路径"
    base=$(basename "$p")
    case "$base" in
      lingtai-*) ;;
      *) fail_target "$p" "目录名不带 lingtai- 前缀（只清验收冒烟残留）" ;;
    esac
    ok=0
    old_ifs=$IFS
    IFS=:
    for root in $roots; do
      [ -n "$root" ] || continue
      if [ "$(dirname "$p")" = "$root" ]; then ok=1; break; fi
    done
    IFS=$old_ifs
    [ "$ok" = 1 ] || fail_target "$p" "不在扫描根（TMPDIR 与 /tmp）内"
    is_stale "$p" || fail_target "$p" "mtime 距今不足 24h（龄保护；确认是残留后加 --any-age）"
    add_path "$p"
  done
  IFS=$ifs_backup
}

if [ -n "$TARGETS" ]; then
  check_explicit
else
  scan_all
fi

total_size() {
  [ "$n" -gt 0 ] || { echo "0B"; return 0; }
  du -sch "${paths[@]+"${paths[@]}"}" 2>/dev/null | tail -1 | cut -f1
}

# ---- dry-run：列出即止 ----
if [ "$MODE" = "list" ]; then
  i=0
  while [ "$i" -lt "$n" ]; do
    printf '%s\t%s\n' "${sizes[$i]}" "${paths[$i]}"
    i=$((i + 1))
  done
  if [ "$n" -eq 0 ]; then
    if [ "$ANY_AGE" = 1 ]; then
      echo "无 lingtai-* 残留目录。"
    else
      echo "无 mtime ≥24h 的 lingtai-* 残留目录。"
    fi
  else
    echo "dry-run：以上 ${n} 个目录（共 $(total_size)）未删除。"
    echo "确认后执行：全量 scripts/cleanup-tmp.sh --yes --count ${n}；或挑路径 scripts/cleanup-tmp.sh --yes <path>..."
  fi
  if [ "$skipped_young" -gt 0 ]; then
    echo "（另有 ${skipped_young} 个 mtime <24h 的新目录被龄保护跳过——确认非进行中的冒烟后加 --any-age）"
  fi
  exit 0
fi

# ---- --yes：删前清单回显 → 计数锁 → 删除 ----
echo "删前清单（${n} 个，共 $(total_size)）："
i=0
while [ "$i" -lt "$n" ]; do
  echo "  将删除  ${sizes[$i]}  ${paths[$i]}"
  i=$((i + 1))
done
if [ -n "$COUNT_LOCK" ] && [ "$n" -ne "$COUNT_LOCK" ]; then
  echo "错误: 计数锁不符——dry-run 后清单已漂移（期望 --count ${COUNT_LOCK}，实扫 ${n}）；拒删，未删除任何目录。" >&2
  exit 1
fi
i=0
while [ "$i" -lt "$n" ]; do
  rm -rf "${paths[$i]}"
  i=$((i + 1))
done
echo "已删除 ${n} 个 lingtai-* 残留目录。"
