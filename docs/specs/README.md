# spec 在飞账本（活文档）

> **地位**：本目录只放**仍在修订中**的 spec / 账本——批次收口、存续事实滚进 docs/ 板块之后，下一次文档巡检会把它整体挪进 [`docs/archive/specs/`](../archive/specs/README.md)。现行事实源是 docs/ 板块与代码，本目录只回答「为什么」。

## 现存文件

| 文件 | 主题 | 状态 |
|---|---|---|
| `2026-12-11-legacy-baggage-fixes.md` | 历史包袱修复批 + 其后各收口批的记档位（裁定落地、模型设置热加载与跨进程传播等） | 仍在追加收口记档 |
| `2026-12-11-webui-management-console.md` | WebUI 管理控制台整批与 round10 欠账（含未清条目） | 仍有欠账条目 |
| `2026-12-12-code-audit-fixes.md` | docs 审计后代码侧问题的逐条复核裁定 + 速修批次记档 + 会话结束 hook 根治的落地记档 + 第五批登录失败限流与审计的记档 + 第六批登录限流遗留项与客户端地址取值的记档 + 第七批 BM25 大小写两后端对齐的记档（§十五）+ 第八批 SQLite 形态磁盘索引提交不再逐文件 fsync 的记档（§十六）（速修八批与 hook 根治都已合入本地 main，未推送；第七批在分支 `fix-bm25-case-fold` 上、第八批在叠于其上的 `fix-sqlite-index-commit` 上完成，按先七后八的顺序合入；安全三项的复核结论在 §九，各批的审查处置、读数与遗留裁定在 §十 ～ §十六） | 仍有欠账条目 |
| `2026-12-16-bench-k-compact-wake.md` | 批 K：压缩边界联动 dream（PreCompact 登记会话采集 `session flush --enqueue --compact`、capture 加法键 `compact`、serve 落 `wk:dream` 标记、dream 循环加可唤醒 tick 骨架；零新配置键） | 已合入本地 main（2026-12-17，随叠在其上的批 L 一起合入，合并提交 `aeda4b12`，未推送；代码尖端 `4f08a3d4`；行为门读数见 docs/testing.md §2.13，执行轨迹、改判与合入记档见 spec §八） |
| `2026-12-17-webui-pinned-toggle.md` | 批 N：WebUI 置顶开关 + 审核面置顶标记——列表页行内开关 + 只看置顶筛选、详情页开关与头 tag、审核面「置顶行 / 目标已置顶」标记（服务端 `proposal_target_pinned` 一个 additive 字段）；零 schema / 新路由 / 依赖 | 已收口，停在合并确认点（分支 `webui-pinned-toggle`，尖端 `40e7d44d`，未合并；门读数与执行轨迹见 spec §五） |
| `2026-12-17-export-zip-okf-tree.md` | 批 M：导出为压缩包（OKF 树形）——store 树渲染单点 + zip 装配、`GET /api/export?archive=zip`、per-user `format=zip`、前端导出形态单选；平铺 md / jsonl 缺省逐字节不变 | 已合入本地 main（2026-12-17，合并提交 `74707218`，未推送；门读数与执行轨迹见 spec §五） |
| `2026-12-16-bench-l-pinned-tier.md` | 批 L：置顶记忆档（`pinned` 一等字段、只认人的显式动作、dream 不自动归档、对置顶行的提案不自动应用、会话启动全文注入带预算；CLI `memory pin / unpin / pinned`；WebUI 开关拆批 N） | 已合入本地 main（2026-12-17，合并提交 `aeda4b12`，未推送；代码尖端 `56bd5827`；行为门读数见 docs/testing.md §2.14 / 中文 §2.13；执行轨迹、门与合入记档见 spec §十） |

## 约定

- 文件名前缀是落档日期，其后是批次标识（`lingtai-m<编号>-…` 对应里程碑编号，其余以批次名直接命名）。
- 批次收口时把 `.superpowers/sdd/<plan>/progress.md` 的终态裁决段滚动进对应账本（`.superpowers/` 不入库），并把存续事实滚进 docs/ 板块。
- 已收口的存量分两轮归档：85 份 spec / 设计文档与 8 份实施 plan 于 2026-12-12；奥卡姆程序 A–J（含批 J 一级 occurred_at 与批 J 清理批）、会话结束 hook、交接单两批共 17 份 spec 与全部 22 份后续实施 plan 于 2026-12-17（批 J 清理批合入后巡检）。
