# spec 过程产出记录（历史档案）

> **地位（2026-11-25 起重定义）**：本目录文档是**过程中的产出记录**（历史档案），**不再是现行事实源**——现行方案全景以仓库内 [architecture.md](../architecture.md) 等 docs/ 板块为准（以代码为准），使用面以 [README](../../README.md) 为入口，重构期的契约面与凭价值存续的设计裁定在 [frozen-contracts.md](../frozen-contracts.md)，逐项裁决史在 `.superpowers/sdd/<plan>/progress.md`（SDD 账本）。新文档不再引用本目录作为权威。

## 规模与命名

截至 2026-12-12，本目录共 88 份设计/计划文档（另有本 README；最新一份是 2026-12-12 的交接单 Agent 消费面批次记档——实施中，收口后滚入终态裁决）。文件名前缀是落档日期，其后是批次标识（`lingtai-m<编号>-…` 对应里程碑编号，其余以批次名直接命名）；每个编号对应的主题与落点见 [milestones.md](../milestones.md) 的逐条索引，批次的优先级与回标状态以各 backlog 文档为准。

## 首批存档（五件，2026-11-25 重定义时点）

| 文件 | 主题 | 时期 |
|---|---|---|
| `2026-11-15-agent-memory-hub-design.md` | **主 spec**：M1-M29 记忆中枢主体设计 + §12 逐里程碑修订账（M30-M47 续记） | M1-M29 设计期 |
| `2026-11-21-memory-tier-alignment-and-autoapproval.md` | T0-T3 记忆分层对齐 + 自动批准政策 | M30-M32 批次 |
| `2026-11-24-lingtai-m46-handoff-design.md` | 跨用户会话交接通道（实施期修正迁移号 v12→v13） | M46（2026-11-25 合并 main 0283fc7） |
| `2026-11-24-lingtai-m47-entity-graph-design.md` | 实体图谱（v14 + entity pass + mem_search 包络） | M47（2026-11-24 合并 main db538a7） |
| `2026-11-25-lingtai-m48-team-visibility-design.md` | 团队成员实体 + scope 可见性档位（v15 + scope_meta + GitLab 天花板） | M48（2026-11-25 实施完成，分支 m48-team-visibility） |

## 已清理的历史文档

已实现吸收或被推翻的 spec（原 specs/archive/ 5 件）与 52 份已执行实施计划（plans/）已于 2026-11-25 按用户裁定清理，不再保留；其执行记录在 SDD 账本，行为面在 docs/ 板块与代码。历史会话如需追溯，git 历史与本目录为准。
