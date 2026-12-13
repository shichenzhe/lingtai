#!/usr/bin/env bash
# LingTai: SessionEnd（会话真正结束）只登记，投递交给后台进程。
#
# hook 的缺省预算只有 1.5 秒：这里不读会话文件、不碰网络，只把 stdin 的
# hook JSON 原样交给 `lingtai session flush --enqueue`（毫秒级——往
# ~/.lingtai/spool/pending/ 写一条待发记录，起一个脱离本进程的投递进程后
# 即返回）。投递走与 `session ingest` 同一条路径：解析、脱敏、切段、逐段带
# 发生时间上送；瞬时失败退避重试，永久失败挪进 spool/failed/。服务端地址与
# 令牌由投递进程按 LINGTAI_URL / LINGTAI_TOKEN / ~/.lingtai/config.toml 解析。
# 排障：`lingtai session flush`（看队列）、`lingtai session flush --drain`
# （前台投递）。任何 `reason` 都登记；本脚本恒退出 0、零输出。
command -v lingtai >/dev/null 2>&1 || exit 0
lingtai session flush --enqueue >/dev/null 2>&1
exit 0
