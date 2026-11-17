#!/usr/bin/env bash
# LingTai: 列出 / 清理 TMPDIR 与 /tmp 中的验收冒烟残留目录（M8-T3）。
#
# 背景：scripts/accept-m1/m2/m3/m5/m7 一律 mktemp -d + trap 自清，正常
# 路径零残留；但人工验收/评审冒烟常以 mktemp -d /tmp/lingtai-<特征>.XXXX
# 落盘，中断（Ctrl-C / 断点调试）即残留（如 lingtai-m8t2-smoke.*、
# lingtai-b7-red-target、lingtai-review-m8.*）。本脚本只认 lingtai- 前缀的
# 真目录（不追符号链接），默认 dry-run 仅列出；--yes 才真删。
#
# 人工执行，不在任何自动流程（验收脚本/CI）中调用：
#   scripts/cleanup-tmp.sh          # dry-run：列出残留（大小 + 路径）
#   scripts/cleanup-tmp.sh --yes    # 删除列出的残留目录
set -euo pipefail

usage() {
  sed -n '2,12p' "$0" | sed 's/^# \{0,1\}//'
  exit 2
}

[ $# -le 1 ] || usage
mode="${1:-}"
case "$mode" in
  ""|--yes) ;;
  -h|--help) usage ;;
  *) echo "未知参数: $mode（仅支持 --yes）" >&2; usage ;;
esac

# 扫描根：TMPDIR（缺省 /tmp）+ /tmp（macOS 人工冒烟惯例落点）。按物理
# 路径去重（TMPDIR 与 /tmp 指同一实体时只扫一次）。
roots=""
for r in "${TMPDIR:-/tmp}" /tmp; do
  [ -d "$r" ] || continue
  p=$(cd "$r" && pwd -P) || continue
  case ":$roots:" in
    *":$p:"*) ;; # 已收录
    *) roots="$roots:$p" ;;
  esac
done

n=0
old_ifs=$IFS
IFS=:
for root in $roots; do
  [ -n "$root" ] || continue
  for d in "$root"/lingtai-*/; do
    [ -d "$d" ] || continue     # glob 无匹配原样展开 → 跳过
    [ -L "${d%/}" ] && continue # 符号链接不追（防越界删除）
    n=$((n + 1))
    size=$(du -sh "${d%/}" 2>/dev/null | cut -f1)
    printf '%s\t%s\n' "$size" "${d%/}"
    if [ "$mode" = "--yes" ]; then
      rm -rf "${d%/}"
    fi
  done
done
IFS=$old_ifs

if [ "$n" -eq 0 ]; then
  echo "无 lingtai-* 残留目录。"
elif [ "$mode" = "--yes" ]; then
  echo "已删除 ${n} 个 lingtai-* 残留目录。"
else
  echo "dry-run：以上 ${n} 个目录未删除（含 accept-m1/m5/m7/m8 各阶段验收与人工冒烟特征）；确认后加 --yes 执行。"
fi
