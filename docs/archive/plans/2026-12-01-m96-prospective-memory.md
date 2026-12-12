# M96：prospective memory（到期触发记忆）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 记忆条目挂 `trigger_at` 到期触发——serve 扫描循环 fire `memory.due` 事件，webhook/listen/hooks 三消费面 + `mem_ack` 确认闭环 + encode NL 提取主动性内生。

**Architecture:** memories 表 v24(sqlite)/v25(pg) 加 `trigger_at`/`fired_at` 两列（与 `expires_at` TTL 镜像语义——到点浮现 vs 到点消失）；serve 独立扫描循环（retention_sched 同构）；消费确认 = 两字段归零；encode prompt 增补 prospective 类 + 今日锚。

**Tech Stack:** Rust workspace 6 crates（core/serve/mcp/cli/dream 改动五处）；tokio interval 调度；rmcp 3.12 宏工具。

**Spec:** `docs/archive/specs/2026-12-01-lingtai-m96-prospective-memory-design.md`（用户两轮裁定后的终稿——冲突时以 spec 为准）

## Global Constraints

- **零漂移铁则**：不写 `trigger_at` 的既有行为逐字节不变；全量既有测试不改照绿。
- **双后端等价**：sqlite v23→v24 / pg v24→v25 各自 +1（M91 双后端独立版本号先例）；逐测试等价。
- **MCP wire**：additive 可选键 + 新工具 `mem_ack`（M92 加工具先例）；direct/rest 两形态同 schema。
- **`/api/stats` dream 段五键不触碰**；顶层新段 `prospective`（additive）。
- **`config.example.toml` 零生效键**：`[prospective]` 段只注释。
- **events 路由安全面**（M95 F-1）：`memory.due`/`memory.ack` 入 EVENTS_ROUTE_KINDS，payload 投影白名单加 `trigger_at`，**body 永不出路由**。
- **语言**：与用户交流、提交信息、文档、代码注释均中文；技术术语与代码标识符保持原文。
- **agent 身份常量**：fire 事件 actor 用 `"prospective"`（沿 `"retention"` 先例）。

---

### Task 1: core 数据模型 + v24/v25 迁移

**Files:**
- Modify: `crates/lingtai-core/src/model.rs`（NewMemory/Memory 两字段）
- Modify: `crates/lingtai-core/src/sqlite.rs`（migrate_v24 + SCHEMA_VERSION 23→24）
- Modify: `crates/lingtai-core/src/pg.rs`（migrate_v25 + SCHEMA_VERSION 24→25）

**Interfaces:**
- Produces: `NewMemory { ..., trigger_at: Option<String>, fired_at: Option<String> }`（`#[serde(default, skip_serializing_if = "Option::is_none")]`——wire additive）；`Memory` 同两字段（读面）。后续任务按此字段名消费。

- [ ] **Step 1: 写失败测试**（`crates/lingtai-core/src/sqlite.rs` tests 区，沿 v22 迁移测试先例）：

```rust
/// v24 迁移（M96，spec §二）：memories 加 trigger_at/fired_at 两列
/// （prospective 到期触发——与 expires_at TTL 镜像语义）+ 部分索引
/// idx_memories_due。旧行两字段 NULL（零漂移）；幂等守卫。
#[test]
fn migrate_v24_adds_prospective_columns() {
    let dir = tempdir();
    let store = SqliteStore::open(dir.path(), 0).unwrap();
    let conn = store.conn.lock().unwrap();
    // 两列在场且旧行 NULL
    let (t, f): (Option<String>, Option<String>) = conn
        .query_row("SELECT trigger_at, fired_at FROM memories LIMIT 1", [],
            |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!((t, f), (None, None));
    // 部分索引在场（trigger_at 非空且未触发行才进索引）
    let idx: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_memories_due'",
        [], |r| r.get(0)).unwrap();
    assert_eq!(idx, 1, "部分索引 idx_memories_due 必须在场");
}
```

- [ ] **Step 2: 跑测试确认失败**：`cargo test -p lingtai-core migrate_v24 --lib` → FAIL（列不存在）
- [ ] **Step 3: 实现 sqlite 侧**——`model.rs` 两结构加字段（`Default` impl 同步 `trigger_at: None, fired_at: None`）；`sqlite.rs`：

```rust
/// v24 迁移（M96，spec 2026-12-01 §二，与 PG `migrate_v25` 语义等价）：
/// memories 加 `trigger_at TEXT NULL`（RFC3339 到期触发——与 expires_at
/// 镜像：到点浮现 vs 到点消失）+ `fired_at TEXT NULL`（触发记账，一次性
/// 去重键）+ 部分索引 `idx_memories_due`（沿 v21 has_ttl 部分索引门
/// 先例——只索引挂账未触发行）。幂等（column_exists 守卫）、纯加列
/// 零回填、零行触变（零漂移）。
fn migrate_v24(conn: &Connection) -> anyhow::Result<()> {
    if !column_exists(conn, "memories", "trigger_at")? {
        conn.execute("ALTER TABLE memories ADD COLUMN trigger_at TEXT", [])
            .context("add memories.trigger_at (v24)")?;
    }
    if !column_exists(conn, "memories", "fired_at")? {
        conn.execute("ALTER TABLE memories ADD COLUMN fired_at TEXT", [])
            .context("add memories.fired_at (v24)")?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_memories_due ON memories(trigger_at) \
         WHERE trigger_at IS NOT NULL AND fired_at IS NULL",
    )
    .context("create idx_memories_due (v24)")?;
    Ok(())
}
```

  迁移链注册（沿 v23 挂点：migrate 链尾追加 `24 => migrate_v24(conn)?`）+ `SCHEMA_VERSION = 24`。**读写面**：`add_memory`/`update_memory` INSERT/UPDATE 列清单加两列；`row_to_memory` SELECT 列清单与映射加两字段（grep `expires_at` 在 sqlite.rs 的全部出现点，逐一对照加同位字段——M85 先例）。
- [ ] **Step 4: 跑测试过**：`cargo test -p lingtai-core migrate_v24 --lib` → PASS
- [ ] **Step 5: PG 对称**（`pg.rs`）：`migrate_v25`（ALTER TABLE ... ADD COLUMN IF NOT EXISTS ×2 + `CREATE INDEX IF NOT EXISTS idx_memories_due ON memories(trigger_at) WHERE trigger_at IS NOT NULL AND fired_at IS NULL`——部分索引 PG 原生支持）+ 链注册 + `SCHEMA_VERSION = 25`；读写面同 Step 3 对称（pg.rs 的 INSERT/SELECT/`expires_at` 对照点）。PG 等价测试（`dual_tests` 区，沿 M85 v21 先例）：迁移后列在场/旧行 NULL/索引在场。
- [ ] **Step 6: 全量回归**：`cargo test -p lingtai-core --lib` 全绿（既有测试零改动——若 `NewMemory` 字面量构造点报缺字段，一律 `..Default::default()` 或显式 None 补齐，不改断言）
- [ ] **Step 7: Commit**：`git commit -m "M96 T1：core 数据模型+迁移（trigger_at/fired_at 两列 v24/v25+部分索引）"`

---

### Task 2: core 后端原语（list/fire/ack/stats）+ export 闭环

**Files:**
- Modify: `crates/lingtai-core/src/backend.rs`（StoreBackend 四方法）
- Modify: `crates/lingtai-core/src/sqlite.rs` / `pg.rs`（双实现）
- Modify: `crates/lingtai-core/src/export.rs`（导出含两字段）
- Test: 同三文件的 tests 区

**Interfaces:**
- Consumes: Task 1 的两列。
- Produces（后续任务的消费契约，签名逐字）：

```rust
/// 到期候选批（M96 §四）：trigger_at <= now AND fired_at IS NULL AND
/// status='active'，ORDER BY trigger_at, id（最老先触发），batch 上限。
async fn list_due_triggers(&self, now: &str, batch: u32)
    -> anyhow::Result<Vec<Memory>>;

/// fire 单事务（M96 §四）：置 fired_at = now + INSERT events
/// （kind=MEMORY_DUE_EVENT_KIND，actor="prospective"，payload
/// {memory_id, body, trigger_at, scope}）。返回 fire 的行数。
async fn fire_due_triggers(&self, ids: &[String], now: &str)
    -> anyhow::Result<u64>;

/// ack（M96 §六）：trigger_at/fired_at 双置 NULL（行保留，普通记忆化）
/// + INSERT events（kind=MEMORY_ACK_EVENT_KIND，payload {memory_id}）。
/// 幂等：无 trigger 行 no-op 返回 0。
async fn ack_trigger(&self, id: &str) -> anyhow::Result<u64>;

/// stats prospective 两键（M96 §七）：(pending, fired_24h)。
async fn prospective_stats(&self, now: &str)
    -> anyhow::Result<(u64, u64)>;
```

  core 常量（backend.rs 顶部，沿 `INVALIDATE_EVENT_KIND` 先例）：`pub const MEMORY_DUE_EVENT_KIND: &str = "memory.due";` / `pub const MEMORY_ACK_EVENT_KIND: &str = "memory.ack";`

- [ ] **Step 1: 写失败测试**（`dual_tests` 区，sqlite/pg 参数化跑同体，沿既有等价测试模式）：

```rust
/// M96 T2：到期触发四原语——门（active-only/一次性）+ ack 归零幂等 +
/// 事件成对落档 + stats 两键。沿 M85 TTL 原语等价测试先例。
async fn prospective_primitives_roundtrip(backend) {
    let now = "2026-12-01T00:00:00Z";
    let past = "2026-11-01T00:00:00Z";
    // ① active 挂账行 → list 命中
    let m_active = add(backend, NewMemory { trigger_at: Some(past.into()), status: Active, .. }).await;
    // ② pending 行不触发（治理门）
    let m_pending = add(backend, NewMemory { trigger_at: Some(past.into()), status: Pending, .. }).await;
    // ③ 无 trigger 行不触发（零漂移）
    let m_plain = add(backend, NewMemory::default()).await;
    let due = backend.list_due_triggers(now, 100).await.unwrap();
    assert_eq!(due.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), vec![m_active.id.clone()]);
    // ④ fire：fired_at 落账 + memory.due 事件 + 二次 list 空（一次性）
    let n = backend.fire_due_triggers(&[m_active.id.clone()], now).await.unwrap();
    assert_eq!(n, 1);
    assert!(backend.list_due_triggers(now, 100).await.unwrap().is_empty());
    let evs = backend.list_recent_events(10).await.unwrap();
    assert!(evs.iter().any(|(kind, ..)| kind == "memory.due"));
    // ⑤ ack：两字段归零 + memory.ack 事件 + 幂等 no-op
    let n = backend.ack_trigger(&m_active.id).await.unwrap();
    assert_eq!(n, 1);
    assert_eq!(backend.ack_trigger(&m_active.id).await.unwrap(), 0, "重复 ack no-op");
    assert_eq!(backend.ack_trigger(&m_plain.id).await.unwrap(), 0, "无 trigger 行 no-op");
    // ⑥ stats：pending=1（m_pending）+ fired_24h（重挂一条 fire 验证）
    let m2 = add(backend, NewMemory { trigger_at: Some(past.into()), status: Active, .. }).await;
    backend.fire_due_triggers(&[m2.id.clone()], now).await.unwrap();
    let (pending, fired) = backend.prospective_stats(now).await.unwrap();
    assert_eq!(pending, 1); assert_eq!(fired, 1);
}
```

- [ ] **Step 2: 跑测试确认失败**（方法未定义，编译错）
- [ ] **Step 3: 实现四方法**——sqlite 侧核心 SQL（fire 单事务沿 `set_status` 的事务模式）：

```sql
-- list_due_triggers
SELECT <全列> FROM memories
WHERE trigger_at IS NOT NULL AND fired_at IS NULL AND status = 'active'
  AND trigger_at <= ?1 ORDER BY trigger_at, id LIMIT ?2;
-- fire_due_triggers（单事务：事务内逐 id 置 fired_at + append_event）
UPDATE memories SET fired_at = ?2 WHERE id = ?1
  AND trigger_at IS NOT NULL AND fired_at IS NULL;
-- ack_trigger（单事务）
UPDATE memories SET trigger_at = NULL, fired_at = NULL,
  modified_at = ?now WHERE id = ?1 AND trigger_at IS NOT NULL;
-- prospective_stats
SELECT
  (SELECT COUNT(*) FROM memories WHERE trigger_at IS NOT NULL AND fired_at IS NULL),
  (SELECT COUNT(*) FROM memories WHERE fired_at IS NOT NULL AND fired_at > ?1
     AND trigger_at IS NOT NULL);
```

  events 落档复用既有 `append_event(&NewEvent { kind, actor, payload })`（retention_sched 同款）。pg.rs 对称（`$1/$2` 占位符 + `RETURNING` 或行计数判 fire 命中）。
- [ ] **Step 4: export 闭环**——`export.rs` 沿 `expires_at` 的导出/导入对照点加两字段（导出含、导入还原 fired_at 状态）；export 测试加断言（挂账行导出 JSON 含 trigger_at、fire 后导出含 fired_at）。
- [ ] **Step 5: 跑等价测试过 + 全量回归**：`cargo test -p lingtai-core --lib` 全绿
- [ ] **Step 6: Commit**：`git commit -m "M96 T2：core 四原语（list/fire/ack/stats）+export 闭环"`

---

### Task 3: serve 扫描调度器

**Files:**
- Create: `crates/lingtai-serve/src/due_sched.rs`
- Modify: `crates/lingtai-serve/src/lib.rs`（ProspectiveCfg + run() 挂点 + mod）
- Modify: `config.example.toml` / `config.server.example.toml`（`[prospective]` 注释段——零生效键）
- Test: `crates/lingtai-serve/src/lib.rs` tests 区（配置解析）+ `due_sched.rs` 单元测试

**Interfaces:**
- Consumes: Task 2 的 `list_due_triggers`/`fire_due_triggers`。
- Produces: `ProspectiveCfg { scan_secs: u64 }`（缺省 60；0=关）；`spawn_due_scheduler(state, &cfg) -> JoinHandle`；`MEMORY_DUE_BATCH = 200`（防长事务，沿 PURGE_BATCH=500 教义取小值——due 行天然稀疏）。

- [ ] **Step 1: 写失败测试**（lib.rs 配置测试区，沿 `config_search_mmr_lambda_default_off...` 模式）：

```rust
/// M96 T3：[prospective] scan_secs 缺省 60 开（无行零事件=事实零漂移，
/// 「写入即生效」产品直觉——dream 调度器缺省开先例）；0=显式关闭。
#[test]
fn config_prospective_scan_secs_default_and_override() {
    assert_eq!(ServeConfig::default().prospective.scan_secs, 60, "缺省 60 开");
    let cfg = parse_cfg("[server]\nbind = \"127.0.0.1:0\"\n");
    assert_eq!(cfg.prospective.scan_secs, 60, "段缺失 → 缺省");
    let cfg = parse_cfg("[prospective]\nscan_secs = 0\n");
    assert_eq!(cfg.prospective.scan_secs, 0, "0 = 关");
    let cfg = parse_cfg("[prospective]\nscan_secs = 300\n");
    assert_eq!(cfg.prospective.scan_secs, 300);
}
```

- [ ] **Step 2: 跑测试确认失败**（`prospective` 字段不存在）
- [ ] **Step 3: 实现**——`due_sched.rs` **逐段仿 `retention_sched.rs:1-132` 形态**（spawn 守卫 0=不进循环单 info / interval 钳 ≥30 / MissedTickBehavior::Skip / tick 失败 warn 下轮重试 / 稳态零行零事件零日志）。差异三点：①tick 体 = `list_due_triggers(now, MEMORY_DUE_BATCH)` → `fire_due_triggers(&ids, now)`（fire 内部落事件——不再额外 append）；②间隔钳 ≥30（due 是分钟级需求，比 retention 的 60 更细）；③首轮无存量预警（due 是正向提醒非删除，无需 warn——info 一行 started 即可）。
- `lib.rs`：`mod due_sched;` + `ProspectiveCfg`（`#[serde(default)]` 段结构）+ `run()` 挂点 `due_sched::spawn_due_scheduler(state.clone(), &cfg.prospective);`（`spawn_retention_scheduler` 相邻位）。
- `config.example.toml` 两文件加注释段：

```toml
# [prospective]
# scan_secs = 60           # 到期触发扫描间隔（M96：trigger_at 到期 fire
#                          # memory.due 事件；0 = 关闭）
```

- [ ] **Step 4: 跑测试过 + 零漂移冒烟**：`cargo test -p lingtai-serve --lib prospective` 过；`cargo test -p lingtai-serve --lib` 全绿（无 trigger 行零行为——既有测试无感知）
- [ ] **Step 5: Commit**：`git commit -m "M96 T3：serve 到期扫描调度器（retention 同构+零漂移缺省）"`

---

### Task 4: REST 面（add 键/ack 路由/events 白名单/stats 段）

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（AddMemoryRequest 加 trigger_at——serve 复用此结构）
- Modify: `crates/lingtai-serve/src/api.rs`（add 校验 + `POST /api/memories/{id}/ack` + EVENTS_ROUTE_KINDS 扩 + stats 段）
- Test: `crates/lingtai-serve/tests/`（集成测试文件沿既有 e2e 模式）或 api.rs tests 区

**Interfaces:**
- Consumes: Task 1 wire 字段 + Task 2 四原语 + `get_memory_quiet`（ack 的 owner 门预取——不触 last_accessed）。
- Produces: `POST /api/memories/{id}/ack` → 200 `{acked: n}`（幂等 0 也 200）；`GET /api/stats` 顶层 `prospective: {pending, fired_24h}` 段。

- [ ] **Step 1: 写失败测试**（api.rs tests 区，沿 set_status 的 handler 测试模式）：

```rust
/// M96 T4：REST 面——trigger_at additive 键（格式错 400/缺省零漂移）
/// + ack 路由（owner 门 403/归零语义/幂等）+ stats prospective 段。
#[tokio::test]
async fn rest_prospective_add_ack_stats() {
    // ① add 带 trigger_at（过去时间合法=立即触发特性）+ 事件不含 body 的路由投影
    // ② add trigger_at="not-a-date" → 400
    // ③ add 不带 trigger_at → 行两字段 None（零漂移）
    // ④ ack：owner 归零（get 后 trigger_at/fired_at 双 None）+ memory.ack 事件
    //    + 非 owner 403 + 未知 id 404 + 重复 ack 200 {acked:0}
    // ⑤ GET /api/stats → dream 五键原样 + prospective {pending, fired_24h} 在场
    // ⑥ GET /api/events → memory.due/memory.ack 在 kind 白名单内可见，
    //    payload 投影只含 memory_id/trigger_at（body/target_id 不出）
}
```

  （实现者按既有 handler 测试的真实断言风格展开为完整代码——上面六点是覆盖清单，每点至少一条断言。）
- [ ] **Step 2: 跑测试确认失败**
- [ ] **Step 3: 实现**：
  - `AddMemoryRequest` 加 `#[serde(default, skip_serializing_if = "Option::is_none")] pub trigger_at: Option<String>`（confidence 键相邻位）。
  - add handler：`trigger_at` 在场时 RFC3339 解析（`chrono::DateTime::parse_from_rfc3339`）失败 → 400（错误文案含键名与格式指引，沿 M85 expires_at 校验先例——**grep `expires_at` 在 api.rs 的校验点对齐同款**）；透传 `NewMemory.trigger_at`（fired_at 恒 None——wire 不暴露）。
  - ack 路由：`get_memory_quiet` 预取 → 404/owner 门（403，沿 set_status 的门形态）→ `ack_trigger(id)` → `Json({acked: n})`；路由注册在 status 路由相邻位（api.md 路由计数 59→60）。
  - `EVENTS_ROUTE_KINDS: [&str; 4]` → `[&str; 6]`（加两常量）；`EVENTS_PAYLOAD_ALLOW_KEYS: [&str; 3]` → `[&str; 4]`（加 `"trigger_at"`）。
  - stats handler：`prospective_stats(now)` → 顶层 `prospective` 段（dream 五键不动——测试断言锁定）。
- [ ] **Step 4: 跑测试过 + 全量**：`cargo test -p lingtai-serve --lib` 全绿
- [ ] **Step 5: Commit**：`git commit -m "M96 T4：REST 面（trigger_at 键/ack 路由/events 白名单扩/stats 段）"`

---

### Task 5: MCP 面（mem_add 键 + mem_ack 十一件套）

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（mem_add 消费 trigger_at + mem_ack 工具 + direct/rest 两形态）
- Test: `crates/lingtai-mcp` 既有 wire 测试区

**Interfaces:**
- Consumes: Task 4 的 AddMemoryRequest.trigger_at + Task 2 的 `ack_trigger`。
- Produces: 工具 `mem_ack`——入参 `{id}`，返回 `{acked: n}`（n=0 幂等）；工具清单十→十一件套。

- [ ] **Step 1: 写失败测试**（沿 M92 skill_list wire 测试模式）：①mem_add 带 trigger_at 落库可见；②mem_ack 归零+幂等+未知 id null/错误口径（**对齐 mem_deprecate 对未知 id 的既有口径**——同款不泄存在性）；③direct 与 rest 两形态同 schema。
- [ ] **Step 2: 跑测试确认失败**
- [ ] **Step 3: 实现**——`#[tool(name = "mem_ack")]` 宏注册（skill_list 相邻位）；description（英文，沿 M92 文案风格）：`"Acknowledge a due reminder — clears its trigger so it stops appearing in due lists and events. The memory row itself is kept (searchable, ordinary). Input id is the memory id from mem_search / due listings. Returns {acked: n}; n=0 when the row has no pending trigger (idempotent re-ack)."`；direct 形态直调 `Lingtai`（`ack_trigger`）+ owner 门（**沿 mem_deprecate 的 MemIdentity 钳制模式**——非 owner 拒）；rest 形态转发 `POST /api/memories/{id}/ack`。mem_add 的 trigger_at 透传（direct 填 NewMemory / rest 转发键）。
- [ ] **Step 4: 跑测试过 + 全量**：`cargo test -p lingtai-mcp` 全绿
- [ ] **Step 5: Commit**：`git commit -m "M96 T5：MCP mem_ack 十一件套+mem_add trigger_at additive 键"`

---

### Task 6: encode NL 提取（主动性内生）

**Files:**
- Modify: `crates/lingtai-dream/src/encode.rs`（prompt 增补段 + 动态今日锚 + item 解析 trigger_at fail-open）
- Test: `crates/lingtai-dream` 既有 encode 测试区

**Interfaces:**
- Consumes: Task 1 的 `NewMemory.trigger_at`。
- Produces: encode item 可选 `trigger_at` 字段（RFC3339 绝对时间）；今日锚 = system prompt 动态追加 `\n今天是 {YYYY-MM-DD}（周X）。`（**不改 ENCODE_SYSTEM_PROMPT 常量本体**——调用点 `format!("{ENCODE_SYSTEM_PROMPT}\n今天是 {today}。")` 拼接，用户覆盖 encode_prompt 时同样追加锚）。

- [ ] **Step 1: 写失败测试**（mock LLM 沿 encode 既有测试模式）：①mock 返回含 `{"title": "...", "body": "...", "type": "episodic", "trigger_at": "2026-12-05T00:00:00Z"}` → 落库行 trigger_at 在场；②mock 返回 `trigger_at: "周五"`（非 RFC3339）→ **fail-open：字段丢弃、行保留**（宁可漏提醒不可错日期）；③mock 无 trigger_at → 零漂移；④system prompt 实际发送串含今日锚行。
- [ ] **Step 2: 跑测试确认失败**
- [ ] **Step 3: 实现**：
  - prompt 增补段（追加在 ENCODE_SYSTEM_PROMPT 之后的独立常量 `ENCODE_PROSPECTIVE_ADDENDUM`——沿 M32/M35/M39 增补先例，原常量勿动）：

```
将来要做的事（约定/计划/待办）也是值得记的记忆：若会话中有明确将来的事
（如"周五记得和小王复盘"），输出该条并附 trigger_at 字段：RFC3339 UTC
绝对时间（依据上面的"今天是"锚换算）；相对时间无法可靠换算成绝对时间时
省略 trigger_at 字段（只存记忆，不挂提醒——宁可漏提醒不可错日期）。
```

  - item 结构加 `trigger_at: Option<String>`（serde default）；解析后 RFC3339 校验失败 → 置 None + 计数 `trigger_dropped`（stderr/日志可见，不静默）。
  - 落库透传（encode 产物直 active——已有信任级，自动进扫描面）。
- [ ] **Step 4: 跑测试过 + 全量**：`cargo test -p lingtai-dream` 全绿
- [ ] **Step 5: Commit**：`git commit -m "M96 T6：encode NL 提取（prospective 类+今日锚+fail-open）"`

---

### Task 7: CLI index --due + hooks 第三段

**Files:**
- Modify: `crates/lingtai-cli/src/cli/args.rs`（`--due` / `--due-window-secs`）
- Modify: `crates/lingtai-cli/src/cli/commands/index.rs`（due 分支）
- Modify: `crates/lingtai-mcp/src/lib.rs`（`list_due` + `render_due_catalog`——MemoryBackend 面，index 消费）
- Modify: `integrations/claude-code/hooks/session-start.sh`（第三段）
- Test: index.rs/mcp 既有测试区

**Interfaces:**
- Consumes: Task 2 `list_due_triggers`（经 Lingtai 封装）。
- Produces: `lingtai index --due [--due-window-secs N]` → 目录原文行 `lingtai-<id>：<body 首行>（due <trigger_at>）`；空结果零输出（hook 契约）。

- [ ] **Step 1: 写失败测试**：①`render_due_catalog` 渲染格式（含 due 时间戳、截首行）；②空 Vec → 空串；③window 过滤（fired_at 超 24h 出局、ack 后出局——trigger_at IS NULL）。
- [ ] **Step 2: 跑测试确认失败**
- [ ] **Step 3: 实现**——`list_due(scope, window_secs)`（SQL：`fired_at IS NOT NULL AND fired_at > now-window AND trigger_at IS NOT NULL`，scope 门沿 list_skills 的钳制形态）；`render_due_catalog(&[Memory]) -> String`；index.rs 加 `due`/`due_window_secs` 参数分支（`--skills` 分支相邻，原文直出同契约）；session-start.sh 追加第三段：

```bash
# M96：到期提醒注入（有才输出——hook 契约零噪音）
due_list="$(lingtai index --due --scope "personal:${LINGTAI_USER:-default}" 2>/dev/null || true)"
if [ -n "$due_list" ]; then
  echo ""
  echo "【LingTai 到期提醒】以下是已触发待处理的事项（过去 24h）："
  echo "$due_list"
  echo "详情用 mem_get；处理完成后调用 mem_ack 摘除提醒。"
fi
```

- [ ] **Step 4: 跑测试过 + hooks 冒烟**（bash 语法 `bash -n` + 手工空库跑零输出）
- [ ] **Step 5: Commit**：`git commit -m "M96 T7：index --due+session-start 第三段注入"`

---

### Task 8: docs 滚动 + 收尾全量

**Files:**
- Modify: `docs/api.md` + `docs/api.zh-CN.md`（路由 59→60 + mem_ack 十一件套 + trigger_at 键 + events 白名单两 kind）
- Modify: `docs/configuration.md` + 对应中文版（`[prospective]` 段）
- Modify: `docs/architecture.md` + 对应中文版（数据模型两列 + 调度器第五个 + 十一件套——沿「dream 十一 pass」计数口径同步各处）
- Modify: `docs/integrations.md` + 对应中文版（hooks 第三段）
- Modify: `integrations/claude-code/CLAUDE-memory.md`（mem_ack 规范引导——「用户交代的将来事项挂 trigger_at；到期处理完调 mem_ack」）
- Modify: `README.md` 双语特性速览（prospective memory 一条——如果特性面列表有此粒度）

- [ ] **Step 1: 全量验证**：`scripts/test-all.sh`（后台 2h 时限先例）尾行 `== test-all EXIT rc=0 ==`；`bash -n` hooks 脚本
- [ ] **Step 2: docs 双语滚动**（§锚互验+数字一致性——测试数/路由数/工具数三处计数同步；中文版同构）
- [ ] **Step 3: Commit**：`git commit -m "M96 T8：docs 双语滚动+全量收口"`

---

## Self-Review 记录

- **Spec 覆盖**：§二→T1；§三→T1/T4/T5/T6；§四→T3；§五→T2/T4；§六→T7/T5；§七 stats→T2/T4；§九验收 12 条→T1(1,4)/T2(3,4,5,6)/T4(2,9,12)/T5(11)/T6(10)/T7(7,8)——全覆盖。
- **类型一致性**：`trigger_at`/`fired_at` 字段名、`ack_trigger`/`list_due_triggers`/`fire_due_triggers`/`prospective_stats` 签名跨任务一致；`MEMORY_DUE_EVENT_KIND`/`MEMORY_ACK_EVENT_KIND` 常量名一致。
- **占位扫描**：无 TBD/TODO；T4 Step 1 的测试体是「覆盖清单+断言要点」形态（实现者按既有 handler 测试风格展开——所指模式真实存在：set_status 测试）。
- **任务间依赖**：T1→T2→(T3,T4)→T5；T6/T7 依赖 T1/T2；T8 最后。T3 与 T4 可并行（不同文件面），T6/T7 可并行。
