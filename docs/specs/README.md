# LingTai 权威 spec（现行）

本目录自持 LingTai 的现行权威 spec（2026-11-25 起从仓库外迁入并纳入版本控制）。**历史演进已收敛**：全部里程碑（M1→M47）落地后，现行方案全景以仓库内 [architecture.md](../architecture.md) 为准（按架构面组织、与代码一致）；各里程碑的裁决史在本目录主 spec §12 修订账与 `.superpowers/sdd/<plan>/progress.md`（SDD 账本）。

## 现行 spec 清单（四件）

| 文件 | 主题 | 状态 |
|---|---|---|
| `2026-11-15-agent-memory-hub-design.md` | **主 spec**：M1-M29 记忆中枢主体设计 + §12 逐里程碑修订账（M30-M47 续记） | 已落地；现行方案以 docs/architecture.md 为全景，本文件为条款细节权威 |
| `2026-11-21-memory-tier-alignment-and-autoapproval.md` | T0-T3 记忆分层对齐 + 自动批准政策（M30-M32 批次权威） | 已履行关闭 |
| `2026-11-24-lingtai-m46-handoff-design.md` | 跨用户会话交接通道（handoffs 表 / 8 端点 / transcripts 窄放行 / gen 注入；实施期修正迁移号 v12→v13） | 已落地（2026-11-25 合并 main 0283fc7） |
| `2026-11-24-lingtai-m47-entity-graph-design.md` | 实体图谱（entities/entity_relations v14 + entity pass + mem_search 包络） | 已落地（2026-11-24 合并 main db538a7） |

## 已清理的历史文档

已实现吸收或被推翻的 spec（原 specs/archive/ 5 件）与 52 份已执行实施计划（plans/）已于 2026-11-25 按用户裁定清理，不再保留；其执行记录在 SDD 账本，行为面在 docs/ 板块与代码。历史会话如需追溯，git 历史与本目录主 spec §12 账为准。
