# 批 N 十三级：归档行的恢复入口 + 提案行终态标注 + 提案应用的审计位 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 归档行的详情页主操作从「启用」（必答 422 的死路）改为「恢复」（回滚到归档前最后一版），归档的提案行标注「已应用 / 未应用」（已应用是终局、不提供恢复），提案应用的审计事件带上知情位与调用方 reason、审计页摘要把治理位前置。

**Architecture:** 纯前端三处（`common.js` 的提案 tag 共享函数、`memory-detail.js` 的恢复入口与终态标注、`audit.js` 的摘要）+ 服务端两处 additive（`lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED` 常量与两后端 apply 尾段改用它；`MemoryService::set_status_with_expectation` 的应用事件 payload 加两个键）与一处写面守卫（同方法的通用路径拒绝保留 reason——它成了「已应用」的事实源，只许 apply 事务写）。没有新端点、没有 DTO 扩形；「已应用」的事实源是提案行版本链里是否有一条应用归档快照（不是最新一条——已应用的提案行之后被置顶 / 编辑会落新快照）。

**Tech Stack:** Rust（axum / rusqlite / sqlx）、静态前端（原生 ES 模块 + `i18n.js` 字典）、Playwright 浏览器级套件（`scripts/ui-verify/`）。

**Spec:** `docs/specs/2026-12-21-archive-restore-proposal-audit.md`（设计与边界以它为准；本计划是它的实施论证）

## Global Constraints

- 事件 wire 对订阅方只 additive：应用事件只加键不删不改；`/api/events` 的 id 键投影不动（经它取数的 MCP rest 网关看不到新键），webhook 投原始 payload、新键以 additive 形式到达。
- 没有新端点、没有 DTO 扩形；「恢复」发既有的 `POST /api/memories/{id}/rollback/{version_no}`。
- `lingtai-store` 契约不动；两后端的提案行归档快照 reason 取同一个 types 常量，值与存量字面量逐字一致（`"proposal applied"`——存量版本链可读）。
- `"proposal applied"` 是保留 reason：状态裁决的通用路径带上它即 `Invalid`（单条 400、批量逐条 `invalid`），只许 apply 事务写。
- 用户可见文案双语（`i18n.js` zh / en 两表成对），键集守卫（两表相等、各自无重复、与 `t()` 引用双向相等）随动；退役键两表同删。
- rustdoc ≤ 3 行；测试测行为不测私有细节；文本守卫按计数不按截取。
- `i18n.js` 存量超 2000 行硬上限（2080 行）——本批只加必要键，拆表是独立重构。
- 提交落在本批分支（`git -C /private/tmp/lt-n13-wt`），不设 `GIT_DIR`；每次提交后核对分支、父提交与 status。

---

（任务级骨架在飞期间以规格 §二 / §四 为准；收口时按盘上代码重新生成本文件的完整版——代码块逐字抽取、读数从落盘文件读出，与批 N 十二级同口径。）
