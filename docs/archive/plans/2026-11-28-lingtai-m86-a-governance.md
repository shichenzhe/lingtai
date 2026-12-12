# M86 A 组治理包实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 落地 A 组治理五条——A7 NOT 检索 / A6 untrusted 隔离 / A3 冲突裁决面 / A4 dream run 审计 / A2 SearchHit sources，全 additive 零漂移。

**Architecture:** core 层 MemFilter/SearchHit/新 conflicts 表扩展 + serve 层四新路由与 capture 参数 + dream 层两分支落表与 run_id 注入。双后端（sqlite/pg）逐测试等价；MCP wire 零触碰。

**Tech Stack:** Rust workspace（edition 2024），axum，rusqlite/tokio-postgres。

**Spec:** `docs/archive/specs/2026-11-28-lingtai-m86-a-governance-design.md`（本计划从 spec 论证；冲突时以 spec 为准）

## Global Constraints

- 零漂移铁则：缺省无参数时搜索/capture/dream 行为逐字节不变；既有全量测试+验收脚本不改照绿。
- MCP wire 零触碰：八工具签名/参数/响应形状不变（A 组五条全 REST-only/core additive）。
- 双后端等价：SQLite 与 PG 逐测试同断言（既有 dual/PG 参数化测试形态）。
- `/api/stats` 冻结五键不动；`config.example.toml` 零生效键不动（本线无新配置键）。
- SCHEMA_VERSION：sqlite（`crates/lingtai-core/src/sqlite.rs:115`）与 pg（`crates/lingtai-core/src/pg.rs:90`）**双双** 20→21（v21 一批：untrusted 列 + conflicts 表）；迁移须带探针自愈（M57 先例）。**M85 撞号预警**：对线 TTL 线可能同升 v21，合并时后到者 rebase 改号。
- ULID/新 id 生成必须复用 lingtai-core 现有 id 生成函数并在序列化域内（R-M64-8 教训）。
- 语言：提交信息/文档/代码注释全中文，技术术语与代码标识符保持原文。
- 每个 `MemFilter { … }` / `SearchHit { … }` 字面量构造点由编译器逼改（无 Default 的先补 `Default` derive——additive 安全）。

---

### Task 1: A7 布尔 NOT 检索

**Files:**
- Modify: `crates/lingtai-core/src/index.rs:155-162`（MemFilter + Default）
- Modify: `crates/lingtai-core/src/sqlite.rs:1225,1292`（list_memories_visible/_ranged NOT 下推）
- Modify: `crates/lingtai-core/src/pg.rs:1051,2141-2172`（同）
- Modify: `crates/lingtai-core/src/lib.rs`（hybrid_search_inner 融合后 NOT 后滤 + 候选超采）
- Modify: `crates/lingtai-serve/src/api.rs:382-541`（not_type/not_scope 入参 + MemFilter 构造）
- Test: 既有 dual 过滤测试文件 + `crates/lingtai-serve/src/tests/`（search 系）

**Interfaces:**
- Produces: `MemFilter { …, pub not_type: Option<Vec<MemoryType>>, pub not_scope: Option<Vec<String>> }`（serde `default`）；REST query 参数 `not_type` / `not_scope`（多值逗号段，复用 `split_multi_param` 全规则：空段 400、>64 段 400、scope 纯星段沿正面规则）。
- 语义：`NOT (匹配任一排除值)`，与正面跨字段 AND；not_scope 段语法与正面 scope 一致（含段级星前缀）。

- [ ] 失败测试先行：core dual（not_type 排除后命中集缩、not_scope 段星排除、正面+负面组合、全排空结果）+ serve 400（空段/超段/not_scope 纯星段）
- [ ] 跑红
- [ ] 实现：MemFilter 字段 + Default derive + 双后端 SQL（sqlite `(scope = ? OR substr(…) = ? …)` 的否定外裹 `NOT (…)`；type NOT IN）+ 融合后后滤（knn 面不扩展 KnnFilter；候选超采记档倍率）
- [ ] 跑绿 + 既有全绿
- [ ] commit

### Task 2: v21 迁移批 + A6 untrusted 隔离

**Files:**
- Modify: `crates/lingtai-core/src/sqlite.rs:67-75,115`（DDL 注释列 + SCHEMA_VERSION 21 + migrate_v21 + 探针自愈）
- Modify: `crates/lingtai-core/src/pg.rs:90,173-181,1239`（同：ALTER + CREATE conflicts + 迁移阶梯）
- Modify: `crates/lingtai-core/src/model.rs`（NewTranscript.untrusted: bool，serde default）
- Modify: `crates/lingtai-core/src/backend.rs:1459-1499`（upsert 链带列 + unprocessed_transcripts 加 `AND untrusted = 0`）
- Modify: `crates/lingtai-serve/src/api.rs:1279-1292`（/api/capture 参数 untrusted: Option<bool>）
- Modify: transcripts 列表投影构造点（`crates/lingtai-serve/src/tests/transcripts_list.rs` 对应 serve 投影源）回 untrusted 位
- Test: 迁移/隔离 dual + serve

**Interfaces:**
- Produces: transcripts 列 `untrusted INTEGER/BOOLEAN NOT NULL DEFAULT 0`；表 `conflicts(id TEXT PRIMARY KEY, owner TEXT NOT NULL, kind TEXT NOT NULL CHECK(in('on_write_suspect','audit_unverifiable')), left_id TEXT NOT NULL, right_id TEXT NULL, status TEXT NOT NULL DEFAULT 'open' CHECK(in('open','resolved','dismissed')), evidence TEXT NULL, resolution TEXT NULL, resolved_by TEXT NULL, resolved_at TEXT NULL, created_at TEXT NOT NULL)`；REST capture additive 参数 `untrusted`；`lt:t:` 解析与 transcripts 读面对 untrusted 行照常。

- [ ] 失败测试先行：v17 形态旧库升 v21（列+表出现/版本推进）、探针 DROP 自愈、untrusted 播种会话跑 encode_pass 断言零产出（水位不动）、capture 参数写读回显
- [ ] 跑红
- [ ] 实现（conflicts 表本任务只建表不接线——trait 法归 T3）
- [ ] 跑绿
- [ ] commit

### Task 3: A3 落表逻辑（dream 两分支）

**Files:**
- Modify: `crates/lingtai-core/src/backend.rs`（trait +3 法：`insert_conflict` / `list_conflicts(owner/status/limit)` / `get_conflict(id)`；sqlite/pg 实现）
- Modify: `crates/lingtai-dream/src/audit_write.rs:331-347`（NewSuspect 分支落行+事件）
- Modify: `crates/lingtai-dream/src/audit.rs`（Unverifiable 分支落行+事件）
- Modify: `crates/lingtai-core/src/lib.rs:116` 一带（`pub const CONFLICT_OPENED_EVENT_KIND: &str = "conflicts.opened";`）
- Test: dream 两分支 dual

**Interfaces:**
- Produces: 事件 kind `conflicts.opened`（payload `conflict_id/left/right/kind` additive）；conflicts 行 id 复用 core 现有 id 生成；evidence 经 redact 通道后入表（脱敏摘要）；既有置 Conflict 行为不变（纯追加）。

- [ ] 失败测试先行：stub LLM 走 NewSuspect → conflicts 行（kind/on_write_suspect/left=旧/right=新/status open）+ 事件键断言；Unverifiable → 行（right NULL）+ 事件；非触发分支零落行
- [ ] 跑红
- [ ] 实现
- [ ] 跑绿
- [ ] commit

### Task 4: A3 REST 审阅队列 + 裁决终态

**Files:**
- Modify: `crates/lingtai-serve/src/api.rs`（route +2 + handler：`GET /api/conflicts`、`POST /api/conflicts/:id/resolve`）+ `crates/lingtai-serve/src/auth.rs`（门沿 M53 形态：超管全量/本人库/他人 403）
- Modify: `crates/lingtai-core/src/backend.rs`（trait +1 法 `resolve_conflict`——事务内：行→resolved + 记忆态迁移）
- Modify: `crates/lingtai-core/src/lib.rs`（`CONFLICT_RESOLVED_EVENT_KIND` + 门面裁决方法：被弃侧 archived（reason=`conflict resolved by <actor>: keep <kept_id>`，版本链可回滚）+ kept/dismiss 侧 Conflict→active）
- Test: `crates/lingtai-serve/src/tests/`（conflicts 系）

**Interfaces:**
- Produces: `GET /api/conflicts?status=open|resolved|all&limit=`（缺省 open，limit 钳沿列表惯例）；`POST /api/conflicts/:id/resolve` body `{action: confirm|dismiss, keep?: left|right}`——confirm 双侧必带 keep；unverifiable 单侧 confirm=恢复 active；事件 `conflicts.resolved`（payload `conflict_id/action/keep/actor`）；409：已 resolved、目标态不符（非 Conflict 且非 active）；actor 记 REST 身份（`human:<user>` 口径沿 M80）。

- [ ] 失败测试先行：队列三态过滤+owner 门三态、裁决四分支（confirm-keep-left/keep-right/dismiss/单侧 confirm）状态机与版本链 reason、409 两形态、事件键
- [ ] 跑红
- [ ] 实现
- [ ] 跑绿
- [ ] commit

### Task 5: A4 run_id 贯穿 + dream runs 只读路由

**Files:**
- Modify: `crates/lingtai-core/src/lib.rs`（Lingtai struct + `run_context: Arc<RwLock<Option<String>>>` + set/clear；append_event 单点注入 `run_id`——**实现首步先验证十 pass 事件是否均走门面单点**，非单点则 fallback 十处显式传参并记档）
- Modify: `crates/lingtai-serve/src/dream_sched.rs:114`（轮首 set ULID/轮尾 clear）
- Modify: `crates/lingtai-core/src/backend.rs`（trait +1 法 `list_events_by_kinds(kinds, limit)` 含 payload——或沿既有 events 查询面扩展，实现定夺）
- Modify: `crates/lingtai-serve/src/api.rs`（route +2：`GET /api/dream/runs?limit=`、`GET /api/dream/runs/:id`）
- Test: core + serve

**Interfaces:**
- Produces: 十 pass 事件 payload additive 键 `run_id`（scheduler 轮内非空；CLI `lingtai dream` 直跑与历史事件无键）；`GET /api/dream/runs` 每行 `{run_id, started_at, passes: [{kind, at, 摘要}]}`（倒序，无 run_id 事件省略并记档 legacy 桶决策）；`GET /api/dream/runs/:id` 全 payload；`/api/stats` 冻结五键不动。

- [ ] 失败测试先行：run_context set 后 append_event payload 带 run_id/clear 后不带；跑 encode 一轮（stub）事件带同 run_id；runs 聚合路由（两 run 各自聚合/未知 id 404/limit 钳）
- [ ] 跑红
- [ ] 实现
- [ ] 跑绿
- [ ] commit

### Task 6: A2 SearchHit.sources + 消费面核验

**Files:**
- Modify: `crates/lingtai-core/src/index.rs:86-93`（+`pub sources: Vec<String>`，serde default + skip 空）
- Modify: `crates/lingtai-core/src/lib.rs:1975`（组装点 `m.sources.clone()`）
- Modify: `docs/archive/specs/2026-11-28-lingtai-competitor-gap-round2.md`（§二防误报复核表补一行：消费面 MemoryDto 已含 sources）
- Test: core（填充+serde）

**Interfaces:**
- Produces: SearchHit 序列化 additive（空 skip）；REST 非 explain 路与 MCP 面维持 MemoryDto 现状零改动；explain 面核验（`?explain=1` 响应若含 SearchHit 原生键则 sources 直接可见——补测试锁定）；graph_hits 面记档现状。

- [ ] 失败测试先行：播种带 sources 记忆检索断言 hit.sources 回指针；serde 空数组不出现键；explain 面可见性
- [ ] 跑红
- [ ] 实现 + backlog 补行
- [ ] 跑绿
- [ ] commit

### Task 7: docs 双语滚动 + backlog 回标

**Files:**
- Modify: `docs/api.md` + `docs/api.zh-CN.md`（路由基数核现值 +4、capture 参数、事件 +2、NOT 参数）
- Modify: `docs/architecture.md` + `.zh-CN.md`（治理面：conflicts 裁决流/untrusted 隔离/run_id）
- Modify: `README.md` + `README.zh-CN.md`（特性速览一条 bullet）
- Modify: `docs/archive/specs/2026-11-28-lingtai-competitor-gap-round2.md`（A2/A3/A4/A6/A7 状态列回标 M86）
- 核验: `docs/configuration.md`（capture 是请求参数非配置键——预期零触，核后记档）

- [ ] 全库路由计数滚动核（M73 七处先例——grep 旧计数）
- [ ] 双语六文件滚动
- [ ] commit
