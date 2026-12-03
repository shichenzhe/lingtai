#!/usr/bin/env bash
# LingTai: 注入记忆索引视图（≤200 行目录，细节由 Agent 经 MCP 按需深读）
# M8 鉴权：走 CLI（lingtai index），导出 LINGTAI_TOKEN 即由 CLI 自动注入
# （env 优先于 ~/.lingtai/config.toml 的 [client] auth_token；缺省不发送）
command -v lingtai >/dev/null 2>&1 || exit 0
echo "【LingTai 记忆索引】以下为此前沉淀的记忆目录（episodic/semantic/procedural）。"
echo "需要详情时调用 MCP 工具 memory_search / memory_get；用户要求记住某条时调用 memory_add。"
lingtai index --scope "personal:${LINGTAI_USER:-default}" --max-lines 200 2>/dev/null || exit 0
# M92：skill 目录注入（成熟模式第三件——会话启动推送，agent 不会自发发现
# 发现工具）：active procedural 记忆的 skill 投影目录，与 .claude/skills 落盘
# 同源但库内直读（改即生效）；截 30 行控注入体积，完整目录/全文走 MCP。
skill_catalog="$(lingtai index --skills --scope "personal:${LINGTAI_USER:-default}" --max-lines 30 2>/dev/null || true)"
if [ -n "$skill_catalog" ]; then
  echo ""
  echo "【LingTai Skill 目录】以下为可复用技能（active procedural 记忆投影，执行任务前可对照选用）："
  echo "$skill_catalog"
  echo "读全文调用 MCP 工具 skill_read（name 用上行 lingtai-<id>）；列完整目录用 skill_list。"
fi
# M96：到期提醒注入（有才输出——hook 契约零噪音）
due_list="$(lingtai index --due --scope "personal:${LINGTAI_USER:-default}" 2>/dev/null || true)"
if [ -n "$due_list" ]; then
  echo ""
  echo "【LingTai 到期提醒】以下是已触发待处理的事项（过去 24h）："
  echo "$due_list"
  echo "详情用 memory_get；处理完成后调用 reminder_ack 摘除提醒。"
fi
exit 0
