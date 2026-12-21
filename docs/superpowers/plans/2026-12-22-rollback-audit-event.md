# 批 N 十四级：回滚落审计事件 实施计划（任务级骨架——在飞期间按此推进，收口时按盘上代码重生成完整版）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 记忆回滚（含归档行的「恢复」）落一条 `memories.rolled_back` 审计事件，在审计页、事件流、Webhook、MCP 订阅通知里留痕。

**Architecture:** 领域层 `MemoryService::rollback` 在回滚事务提交后旁路落事件（提案事件同款：失败仅 warn）；serve 组合根的审计白名单 / 种类目录 / 事件路由白名单与 MCP 的供给相关判定各加一项；审计页摘要加一个特化分支。payload 恰四键，`memory_id` 与既有键同名，投影键白名单与提取面不动。

**Tech Stack:** Rust（axum / tokio / serde_json）、静态前端（原生 ES 模块 + `i18n.js`）、浏览器级套件（Playwright）。

**Spec:** `docs/specs/2026-12-22-rollback-audit-event.md`

## Global Constraints

- 事件 kind 常量单点：`crates/lingtai-memory/src/events.rs`；消费方一律引常量，不手抄字面量（落库断言里的期望线值除外）。
- payload 恰四键：`memory_id` / `version_no` / `from_status` / `to_status`；`EVENTS_PAYLOAD_ALLOW_KEYS` 与 `event_memory_ids` 不动。
- 审计是安全网非门闩：事件写失败仅 warn；静读取出错则回滚不执行。
- 双语文案：`i18n.js` zh / en 两表同键新增；字典死键守卫只认静态 `t("…")` 引用。
- 注释：rustdoc ≤3 行（是什么 + 非显然为什么）；不写里程碑编号考古注释。
- 与用户交流、提交信息、文档、代码注释均用中文；技术术语与代码标识符保持原文。
- 每条重命令显式带 `CARGO_TARGET_DIR=/private/tmp/lt-n14-target`；git 一律 `git -C /private/tmp/lt-n14-wt`。

---

### Task 1: 服务端——事件常量、领域层落库、四个消费面与测试

**Files:**
- Modify: `crates/lingtai-memory/src/events.rs`（`EVENT_MEMORIES_ROLLED_BACK`）
- Modify: `crates/lingtai-memory/src/service.rs`（`rollback` 落事件；`audit_event` 的 warn 文案泛化）
- Modify: `crates/lingtai-memory/tests/proposals.rs`（领域层用例）
- Modify: `crates/lingtai-server/src/api/audit.rs`（`AUDIT_KINDS` 67）、`crates/lingtai-server/src/api/kind_catalog.rs`（目录项）、`crates/lingtai-server/src/api/events.rs`（`EVENTS_ROUTE_KINDS` 7）
- Modify: `crates/lingtai-server/tests/serve.rs`（REST 四面用例）、`crates/lingtai-server/tests/webhooks.rs`（订阅投递用例）
- Modify: `crates/lingtai-mcp/src/lib.rs`（`is_supply_relevant_kind` + 注释）、`crates/lingtai-mcp/src/subscription.rs`（注释）、`crates/lingtai-mcp/src/lib_tests.rs`（单元用例）

- [ ] **Step 1: 写红测试**（领域层 + REST 四面 + webhook + MCP 单元），在未改的实现上跑，落盘红证据
- [ ] **Step 2: 实现**——常量 → 领域层 → 白名单 / 目录 / 路由 → MCP
- [ ] **Step 3: 跑绿**（点名用例 → `cargo test -p lingtai-memory --test proposals` / `-p lingtai-server --test serve --test webhooks --test audit --test event_kinds` / `-p lingtai-mcp --lib`）
- [ ] **Step 4: fmt + clippy**
- [ ] **Step 5: Commit**（`feat: 批 N 十四级服务端——回滚落审计事件`）

### Task 2: 前端——状态名映射共用、审计页摘要、文案键与浏览器级断言

**Files:**
- Modify: `crates/lingtai-server/static/js/common.js`（`statusName()`）、`memory-detail.js` 与 `review.js`（改用共用映射）、`audit.js`（`briefOf` 回滚分支）、`i18n.js`（`audit.brief.rollback` 两语）
- Modify: `scripts/ui-verify/suite-console.cjs`（审计页两语断言）

- [ ] **Step 1: 写浏览器级红断言**，在未改的前端上跑（服务端已改），落盘红证据
- [ ] **Step 2: 实现**
- [ ] **Step 3: 跑绿**（`scripts/ui-verify.sh --form dev --suite console --bin /private/tmp/lt-n14-target/debug/lingtai`、`--suite pages`、`--test static_ui`、语法门）
- [ ] **Step 4: Commit**（`feat: 批 N 十四级前端——审计页的回滚摘要`）

### Task 3: 变异与门

- [ ] 变异核验（服务端 + 前端，逐条 killed 且杀点里有目标断言）
- [ ] 浏览器级全套（两形态三套件，`--build`）
- [ ] 全量门 `scripts/test-all.sh`
- [ ] accept-m3
- [ ] 审查链（任务审查 → 整分支终审 → 修复波次 → 定向复审）

### Task 4: 文档

- Modify: `docs/api.md` / `api.zh-CN.md`（回滚路由行、版本与回滚段、事件路由七类、审计白名单 67、订阅通知五类）
- Modify: `docs/architecture.md` / `architecture.zh-CN.md`（审计事件段、订阅通道五类）
- Modify: `docs/milestones.md` / `.zh-CN.md`、`docs/testing.md` / `.zh-CN.md`、`docs/specs/README.md`、规格 §六 与状态头
