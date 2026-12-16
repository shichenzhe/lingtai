#!/usr/bin/env bash
# LingTai: PreCompact（上下文压缩前）注入记忆索引。
# 输出契约依据（2026-11 实查 code.claude.com/docs/en/hooks，§ PreCompact output；
# 措辞对齐 M8-T3）：PreCompact 不支持 hookSpecificOutput.additionalContext
# （官方文档该字段仅 SessionStart/SubagentStart/UserPromptSubmit/
# UserPromptExpansion/Pre*/PostToolUse/PostToolBatch/Stop/SubagentStop/
# PostModelSwitch 事件）；受支持的注入通道是——exit 0 且不阻塞时，stdout
# 纯文本整体作为压缩摘要（compaction summary）的 instructions（每 hook
# ≤10000 字符；超限时官方**保留前 10000 字符并追加截断标记**，并非丢弃）。
# 故沿用 session-start.sh 的纯文本 stdout 形态，不走 JSON（stdout 一旦以
# { 开头会被按 JSON 输出解析，字段被丢弃且不再进入压缩指令，等于注入失效）。
# 铁则（R-M7-4）：lingtai 缺失/失败静默退出 0，绝不阻塞压缩。
# 鉴权：走 CLI（lingtai memory view），导出 LINGTAI_TOKEN 即由 CLI 自动注入
# （env 优先于 [client] auth_token；缺省不发送——服务端鉴权关闭态无害）。
# 注入量上限自保（T3 递延小修）：官方超限语义 = 保留前 10k + 追加官方
# 截断标记——满额索引行均宽 70-85 字符，200 行可达 14-17k，直接交出去
# 会把索引尾部交给官方截断（标记措辞与切口位置都不可控）。双保险：先
# --max-lines 120 减行，再对成品按字符自截到 9500（留余量给官方计法
# 差异），并用自家截断标记一行告知 Agent 不完整（指令在头两行——任何
# 保前缀的截断下天然存活）。
input=$(cat)  # 读走 stdin hook JSON（压缩登记时原样转交）
command -v lingtai >/dev/null 2>&1 || exit 0
# 压缩边界登记采集：一段对话在此收口，原文此刻就该沉淀、提炼此刻就该跟上，
# 不等会话结束。只登记（毫秒级，不读会话文件、不碰网络），投递由脱离的后台
# 进程完成，见 session-end.sh；--compact 让投递的每一段带压缩标记，服务端
# 落库后唤醒 dream。失败绝不影响下面的索引注入与压缩。
printf '%s' "$input" | lingtai session flush --enqueue --compact >/dev/null 2>&1 || true
index=$(lingtai memory view --scope "personal:${LINGTAI_USER:-default}" --max-lines 120 2>/dev/null) || exit 0
[ -n "$index" ] || exit 0  # 索引为空不注入
out="【LingTai 记忆索引】以下为此前沉淀的记忆目录（episodic/semantic/procedural）。
生成压缩摘要时请保留这些记忆线索的引用；压缩后需要细节时调用 MCP 工具 memory_search / memory_get 深读。
$index"
# 9500 字符内自截（留余量给官方计法差异），截断标记一行告知 Agent 不完整
if [ "${#out}" -gt 9500 ]; then
  out="${out:0:9500}
…（索引超长已截断；完整目录用 memory_search / lingtai memory view 查看）"
fi
printf '%s\n' "$out"
exit 0
