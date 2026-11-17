#!/usr/bin/env bash
# LingTai: PreCompact（上下文压缩前）注入记忆索引。
# 输出契约依据（2026-11 实查 code.claude.com/docs/en/hooks，§ PreCompact output）：
#   PreCompact 不支持 hookSpecificOutput.additionalContext（官方文档该字段仅
#   SessionStart/SubagentStart/UserPromptSubmit/UserPromptExpansion/Pre*/PostToolUse/
#   PostToolBatch/Stop/SubagentStop/PostModelSwitch 事件）；受支持的注入通道是——
#   exit 0 且不阻塞时，stdout 纯文本整体作为压缩摘要（compaction summary）的
#   instructions（每 hook ≤10000 字符，超出截断）。故沿用 session-start.sh 的
#   纯文本 stdout 形态，不走 JSON（stdout 一旦以 { 开头会被按 JSON 输出解析，
#   字段被丢弃且不再进入压缩指令，等于注入失效）。
# 铁则（R-M7-4）：lingtai 缺失/失败静默退出 0，绝不阻塞压缩。
input=$(cat)  # 读走 stdin hook JSON（trigger/custom_instructions 等，本脚本不解析）
command -v lingtai >/dev/null 2>&1 || exit 0
index=$(lingtai index --scope "personal:${LINGTAI_USER:-default}" --max-lines 200 2>/dev/null) || exit 0
[ -n "$index" ] || exit 0  # 索引为空不注入
echo "【LingTai 记忆索引】以下为此前沉淀的记忆目录（episodic/semantic/procedural）。"
echo "生成压缩摘要时请保留这些记忆线索的引用；压缩后需要细节时调用 MCP 工具 mem_search / mem_get 深读。"
printf '%s\n' "$index"
exit 0
