# archive——过程产出记录（已冻结）

> **地位**：历史档案，**不是现行事实源**。2026-12-12 文档同步巡检时整体归档：存续的事实、设计裁定与未收口挂账已滚进 docs/ 板块（以代码为准），逐项裁决史在 `.superpowers/sdd/<plan>/progress.md`（SDD 账本，不入库）。新文档不要引用本目录作为权威；文件内容是落档当时的原文，不再更新。

## 目录

| 子目录 | 内容 | 规模 |
|---|---|---|
| [specs/](specs/README.md) | 设计 / 计划 / backlog / 记档文档，文件名前缀是落档日期（`lingtai-m<编号>-…` 对应里程碑编号，其余以批次名命名）；首批五件与清理史见其 README | 85 份 |
| `plans/` | SDD 批次的逐任务实施计划：M48 / M49 / M73 / M76 / M86-a / M90 / M96 / M97 | 8 份 |

## 怎么用

- **查一条设计为什么这样定**：先看 docs/architecture.md（深语义）与 docs/milestones.md（里程碑 → 提交 / spec 索引），再按日期或里程碑编号到 `specs/` 找原文。
- **只有这里有的内容**：竞品差距与内部 backlog 各轮（2026-11-26 backlog、round2–round6）里仍未领取的条目，原文与逐项理由只在这些文档里；哪些仍未收口以 docs/architecture.md §10 的汇总为准。
- **引用方式**：路径写 `docs/archive/specs/<文件名>`。

## 生命周期

在飞的 spec 与账本住 [`docs/specs/`](../specs/README.md)（现存清单见其 README，不在这里数份数），实施 plan 落 `docs/superpowers/plans/`。批次收口时把 progress.md 的终态裁决段滚进该批次的账本，并把存续事实滚进 docs/ 板块；下一次文档巡检把已收口的批次整体挪进本目录。
