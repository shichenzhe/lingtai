#!/usr/bin/env bash
# LingTai: 注入记忆索引视图（≤200 行目录，细节由 Agent 经 MCP 按需深读）
# M8 鉴权：走 CLI（lingtai index），导出 LINGTAI_TOKEN 即由 CLI 自动注入
# （env 优先于 ~/.lingtai/config.toml 的 [client] auth_token；缺省不发送）
command -v lingtai >/dev/null 2>&1 || exit 0
echo "【LingTai 记忆索引】以下为此前沉淀的记忆目录（episodic/semantic/procedural）。"
echo "需要详情时调用 MCP 工具 mem_search / mem_get；用户要求记住某条时调用 mem_add。"
lingtai index --scope "personal:${LINGTAI_USER:-default}" --max-lines 200 2>/dev/null || exit 0
