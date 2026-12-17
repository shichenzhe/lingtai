# 批 J 挂账清理实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 落地批 J §七挂账六项 + 三条测试小项：检索排序确定性、TIME: 单侧窗、occurred_dt 两处、accept-m3 diff 参与、WebUI/CLI 发生时间显示、测试小项。

**Architecture:** 六个独立小改动的清理批；排序确定性是唯一的算法面改动（时效输入取整 + 平局 id 次键），其余是 prompt 句、store 层 fail-closed/截断、脚本 diff、DTO/前端列、测试钉。spec：`docs/specs/2026-12-16-occam-j-cleanup.md`。

**Tech Stack:** Rust workspace（edition 2024）、axum、原生 JS（static/）、bash（accept-m3）。

## Global Constraints

- 双后端等价铁则：store 契约行为变化（occurred_dt fail-closed/微秒钉）双形态矩阵用例随动；`lingtai-store` 契约不写缺省实现。
- 用户可见文案双语 + locales 键集守卫测试随动（mem.h.occurred 等新键）。
- rustdoc ≤3 行、无里程碑考古注释、注释中文。
- 排序确定性改动后，任何「命中序」依赖的既有读数与本批后不可比——testing 记档。
- 行为门预登记线不因读数挪动（spec §六）。

---

### Task 1: 检索排序确定性

**Files:**
- Modify: `crates/lingtai-search/src/engine.rs`（weight_parts 时间输入取整、:1519 排序次键）
- Modify: `crates/lingtai-search/src/engine/engine_stages.rs`（:328 now 取整调用点、:355 排序次键）
- Test: `crates/lingtai-search/src/vector.rs` 既有 guards 随动 + 跨进程探针（控制目录脚本，不进仓）

**Interfaces:**
- Produces: `weight_parts` 签名不变（内部取整）；两处 `sort_by` 加 `then_with` id 次键；行为不变面 = 单进程内同输入同序（原本就确定），变化面 = 跨进程平局。

- [ ] Step 1: `weight_parts` 内 `last_accessed_at` 解析成功后 `.trunc_subsecs(0)`；`engine.rs:328` 与纯 BM25 加权重排调用点的 `now` 同款取整（单点封装或两处 inline，取最小 diff）。
- [ ] Step 2: `engine_stages.rs:355` 排序加 `.then_with(|| a.0.cmp(&b.0))`（entries 元组 id 在 .0——以实际元组序为准核对）；`engine.rs:1519` 加 `.then_with(|| a.id.cmp(&b.id))`。
- [ ] Step 3: 单测：构造精确平局（同 RRF 分 × 不同 last_accessed_at 毫秒）断言 id 升序；跑 `cargo test -p lingtai-search`。
- [ ] Step 4: 跨进程探针（控制者直做）：同库副本两进程 × ≥200 查询（批 J B-1 仪器复用），混合形态逐条相等率 ≥95% 线；纯 BM25 报读数不设线。改前二进制对照臂同口径。
- [ ] Step 5: 提交 `feat(search): 检索排序确定性——时效输入取整秒、平局 id 次键`。

### Task 2: TIME: 单侧窗引导

**Files:**
- Modify: `crates/lingtai-search/src/engine.rs:46`（REWRITE prompt 次行协议句）
- Test: 既有改写用例随动（prompt 变更的文本断言若有）

- [ ] Step 1: prompt 补引导句（spec §3.2 原文）；编译 + `cargo test -p lingtai-search`。
- [ ] Step 2: 行为门（控制者）：14 例句真模型采样（改写端点代理 glm-5.4），形态符合 ≥10/14 线；读数进 journal。
- [ ] Step 3: 提交 `feat(search): 改写 TIME: 协议补单侧窗引导`。

### Task 3: occurred_dt fail-closed + 微秒钉

**Files:**
- Modify: `crates/lingtai-store/src/pg/memories.rs:1195-1200`（occurred_dt）
- Modify: sqlite 侧对应写入（`crates/lingtai-store/src/sqlite/`——add/update 的 occurred_at 处理，直调/共享 IR 以读码为准）
- Test: `crates/lingtai-store/src/backend/tests.rs`（双后端矩阵用例）

- [ ] Step 1: `occurred_dt` 坏串返回 `CoreError::Invalid`（文案含输入摘要与 RFC3339 指引）；成功路径 `.trunc_subsecs(6)`。sqlite 侧同款（若有独立解析点）。
- [ ] Step 2: 矩阵用例：坏串两后端 Invalid；7 位小数输入两后端落库 6 位逐字节相等。
- [ ] Step 3: `cargo test -p lingtai-store`；提交 `feat(store): occurred_dt fail-closed 与跨后端微秒钉`。

### Task 4: accept-m3 diff 条件参与

**Files:**
- Modify: `scripts/accept-m3.sh`（eqdiff.py 块 :456-470）

- [ ] Step 1: `occurred_at` 移出 DROP；改为两库值相等保留、不等剔除 + 输出一行注记。播种显式 occurred_at 的行清单核实（T3/播种块）——无显式行则本项为「机制就绪」记档。
- [ ] Step 2: 真跑 `scripts/accept-m3.sh` ALL PASS（Task 3 微秒钉后显式行跨后端可等）。
- [ ] Step 3: 提交 `test: accept-m3 显式发生时间行参与两后端 diff`。

### Task 5: WebUI/CLI 发生时间显示

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（MemoryDto 加 `created_at: String`）
- Modify: `crates/lingtai-server/src/api/memories.rs`（DTO 组装点）
- Modify: `crates/lingtai-server/static/js/memories.js`（创建列修 + 发生列新增 + i18n）
- Modify: `crates/lingtai-server/static/js/i18n.js` 或 locales 键（mem.h.occurred 两语）
- Modify: `crates/lingtai-cli/src/cli/commands/memories/profile.rs:20`（modified_at → occurred_at）
- Modify: `crates/lingtai-memory/src/facade.rs` index_view（modified_at → occurred_at）
- Test: locales 键集守卫随动；`cargo test -p lingtai-server` DTO 组装用例

- [ ] Step 1: MemoryDto 加 created_at（skip 不需要——恒有值）；组装点两处（REST list 与 MCP 面同源单点）。
- [ ] Step 2: memories.js：`relAt(m.created_at)` 修创建列；新增发生列（无排序点击——服务端无 OccurredAt 序）；i18n 键 `mem.h.occurred` 两语；守卫测试更新。
- [ ] Step 3: profile.rs 与 index_view 日期换轴（occurred_at.split('T')——index_view 行格式与 label 语义不变，只换日期源；对应单测更新）。
- [ ] Step 4: `cargo test -p lingtai-server -p lingtai-cli -p lingtai-memory` + `scripts/ui-verify.sh`（static/ 动了，--build）。
- [ ] Step 5: 提交 `feat(web,cli): 记忆列表创建/发生两列与 view/profile 日期换轴`。

### Task 6: 三条测试小项

**Files:**
- Test: `crates/lingtai-server`（PATCH `occurred_at: ""` 400 钉用例）
- Test: `crates/lingtai-search` + pg_search 下推用例（NULL occurred_at 回落直接断言——先读码定回落语义）
- Test: 导出渲染键序断言（落点读码定）

- [ ] Step 1: 三用例逐个落（读码 → 断言 → 绿）；`cargo test` 相关 crate。
- [ ] Step 2: 提交 `test: 批 J 评审小项三用例——空串 400、NULL 回落、导出键序`。

### Task 7: 文档两语与收口

- [ ] api.md MemoryDto 键表 + architecture.md §6 排序确定性句 + testing 行为门读数两语；全量门 + 验收；spec §八收口记档；停合并确认点。
