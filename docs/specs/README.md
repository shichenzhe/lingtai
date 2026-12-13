# spec 在飞账本（活文档）

> **地位**：本目录只放**仍在修订中**的 spec / 账本——批次收口、存续事实滚进 docs/ 板块之后，下一次文档巡检会把它整体挪进 [`docs/archive/specs/`](../archive/specs/README.md)。现行事实源是 docs/ 板块与代码，本目录只回答「为什么」。

## 现存文件

| 文件 | 主题 | 状态 |
|---|---|---|
| `2026-12-11-legacy-baggage-fixes.md` | 历史包袱修复批 + 其后各收口批的记档位（裁定落地、模型设置热加载与跨进程传播等） | 仍在追加收口记档 |
| `2026-12-11-webui-management-console.md` | WebUI 管理控制台整批与 round10 欠账（含未清条目） | 仍有欠账条目 |
| `2026-12-12-code-audit-fixes.md` | docs 审计后代码侧问题的逐条复核裁定 + 速修批次记档（第一批已合入 main；第二批十三条在分支 `fix-audit-batch2` 收口；会话结束 hook 整文件上送的根治须先出设计、第三批镜像与反代待开） | 仍有欠账条目 |
| `2026-12-12-handoff-agent-consumption.md` | 交接单 Agent 消费面（note 数组形态修复 + `lingtai handoff inbox` + session-start 注入 + MCP `handoff_list` / `handoff_get` / `handoff_accept`） | 已收口 |

## 约定

- 文件名前缀是落档日期，其后是批次标识（`lingtai-m<编号>-…` 对应里程碑编号，其余以批次名直接命名）。
- 批次收口时把 `.superpowers/sdd/<plan>/progress.md` 的终态裁决段滚动进对应账本（`.superpowers/` 不入库），并把存续事实滚进 docs/ 板块。
- 已收口的存量（85 份 spec / 设计文档与 8 份实施 plan）已于 2026-12-12 归档到 `docs/archive/`。
