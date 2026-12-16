# 交接单团队池实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 交接单 `to_user` 改可选，新增 `to_team` 团队池单形态（缺省唯一团队物化），四口消费面 + Web UI 同批扩形，双后端迁移 v29/v30。

**Architecture:** store 契约扩形（`to_user: Option` + `to_team: Option` + 新方法 `claim_handoff` CAS 认领）→ serve gate 三处扩形 + 缺省物化 → MCP/CLI/hook/Web UI 消费面同口径。定向单语义与存量数据零漂移。

**Tech Stack:** Rust workspace（axum / rusqlite / sqlx PG / rmcp schemars）、vanilla JS（static/）、rusqlite migration 链 + PG baseline 累积。

**Spec:** `docs/specs/2026-12-16-handoff-team-pool.md`（c74103fe）——本 plan 从 spec 论证，两者随行；spec §3.3 的裁定（可见性收窄窗、done 第二道门、redirect 保留 to_team）是权限实现的唯一依据。

## Global Constraints

- 注释中文、rustdoc ≤3 行（是什么 + 非显然为什么）、禁止里程碑编号考古注释。
- 契约新增方法**不写缺省实现**（编译期强制两形态覆盖）；`handoff_*` 契约签名变更必须同步 **bridge 两处**（`sqlite/backend_bridge.rs:714`、`pg/backend_bridge.rs:906`）+ **窄视图**（`store/src/views.rs:773`）+ **测试 mock 桥三处**（`lingtai-graph/tests/graph_hits.rs:1456`、`lingtai-memory/tests/hybrid.rs:5774`、`lingtai-mcp/tests/direct.rs:2169`）——漏一处编译红。
- `to_team` 存完整 scope 形态 `team:<code>`；code 白名单同 scope-meta face（`^[a-z0-9][a-z0-9_-]{0,31}$`，`docs/api.md` §1.8）——store 内若无现成校验函数，在 validators 新增 `valid_team_scope`，正则用上式。
- 测试参数化矩阵形态：case 单份 + sqlite/pg 两个包裹函数（先例 `store/tests/handoffs.rs:461,512` `*_sqlite` / `*_pg`）；PG 用例无容器时 skip 是合法（env 未设），全量门（`scripts/test-all.sh`）恒注入 DSN——**跑全量门前 `docker --context colima-dev ps` 确认 `lingtai-pg17-all` 活着**。
- 每任务一次提交（信息中文、`feat`/`fix`/`docs`/`test` 前缀）；git 一律 `git -C /Users/hjx/workspace/lingtai`，不设 `GIT_DIR`；提交后核对 `git log --oneline -1` 与 `git status`。
- locale 键集守卫（`static_ui.rs` 三测）随 i18n 键增删同步；CLI locale 在 `crates/lingtai-cli/locales/cli.yml`（zh/en 同文件两段）。
- `generate.rs`（3667 行）与 `MemoryBackend` 20/20 触顶欠账：本批**不加新 MCP 工具、不在 generate.rs 加新函数**（改既有函数），若必须加则先拆——预计不触。

---

### Task 1: 迁移——SQLite v29 表重建 + PG v30 + v13 本体两处同改

**Files:**
- Modify: `crates/lingtai-store/src/sqlite/mod.rs:40`（`SQLITE_SCHEMA_VERSION: i64 = 28` → `29`）
- Modify: `crates/lingtai-store/src/sqlite/migrations.rs`（`MIGRATE_V13:289-310` 本体、`migrate_v16:395-425` 手法参照、`migrate_v28` 之后新增 `migrate_v29`、`init_schema` 全序列接线 `:710-815`）
- Modify: `crates/lingtai-store/src/pg/mod.rs:92`（`PG_SCHEMA_VERSION: i64 = 29` → `30`）
- Modify: `crates/lingtai-store/src/pg/migrations.rs`（`MIGRATE_V13:223-243` 本体、新增 `MIGRATE_V30`、`migration_steps` 基线 `:624-691` 接线）
- Test: `crates/lingtai-store/src/dual_tests/migrations.rs`、`crates/lingtai-store/tests/`（迁移相关既有用例自动覆盖）

**Interfaces:**
- Consumes: 无（首个任务）。
- Produces: 两后端 schema 均有 `to_team TEXT`（可空）列 + `idx_handoffs_team(to_team, status)` 索引；`to_user` 可空；版本账 SQLite=29 / PG=30。**注意：本任务不改任何 Rust 结构体**——`INSERT`（store 实现写 `to_team`）在 Task 2 之后才用这列，本任务的库形态先行。

- [ ] **Step 1: sqlite `MIGRATE_V13` 本体改**（新库建表直落新形态；`to_team` 尾加在 `closed_at` 后——列序追加最小化 `HANDOFF_COLS`/`row_to_handoff` 的索引扰动）：

```sql
-- to_user 行去掉 NOT NULL；closed_at 之后追加一行：
  to_team TEXT
-- 索引段追加：
CREATE INDEX IF NOT EXISTS idx_handoffs_team ON handoffs(to_team, status);
```

- [ ] **Step 2: 新增 `migrate_v29`（表重建去 NOT NULL，沿 v16 手法，守卫幂等）**

参照 `migrate_v16`（`migrations.rs:395-425`：stash → 建新表 → INSERT..SELECT → DROP → RENAME → 回填，单事务）。**16 列 + 新列共 17 列一个不落**（v16 吞列教训）。守卫开头：

```rust
// migrate_v29（sqlite）：handoffs 表重建——to_user 去 NOT NULL + 尾加
// to_team（池单）。v16 先例手法；守卫幂等（新库 v13 已建新形态，跳过）。
pub(crate) fn migrate_v29(conn: &mut rusqlite::Connection) -> anyhow::Result<()> {
    if column_exists(conn, "handoffs", "to_team") {
        return Ok(());
    }
    let tx = conn.transaction()?;
    tx.execute_batch("
        CREATE TABLE handoffs_v29 (
          id TEXT PRIMARY KEY,
          from_user TEXT NOT NULL,
          from_machine TEXT,
          from_agent TEXT,
          to_user TEXT,
          to_machine TEXT,
          to_agent TEXT,
          note TEXT NOT NULL,
          docs TEXT NOT NULL DEFAULT '[]',
          memory_snapshots TEXT NOT NULL DEFAULT '[]',
          session_refs TEXT NOT NULL DEFAULT '[]',
          parent_handoff_id TEXT REFERENCES handoffs(id),
          status TEXT NOT NULL,
          created_at TEXT NOT NULL,
          accepted_at TEXT,
          closed_at TEXT,
          to_team TEXT
        );
        INSERT INTO handoffs_v29 SELECT id, from_user, from_machine, from_agent, \
            to_user, to_machine, to_agent, note, docs, memory_snapshots, session_refs, \
            parent_handoff_id, status, created_at, accepted_at, closed_at, NULL FROM handoffs;
        DROP TABLE handoffs;
        ALTER TABLE handoffs_v29 RENAME TO handoffs;
        CREATE INDEX IF NOT EXISTS idx_handoffs_inbox  ON handoffs(to_user, status);
        CREATE INDEX IF NOT EXISTS idx_handoffs_outbox ON handoffs(from_user, status);
        CREATE INDEX IF NOT EXISTS idx_handoffs_team   ON handoffs(to_team, status);
    ")?;
    tx.commit()?;
    Ok(())
}
```

并按 v16 先例把重建前的行 stash（`CREATE TABLE _m50_v16_stash AS SELECT…` 同款，v29 命名 `_m50_v29_stash`）、重建后回填——v16 是「重建吞列后回填数据」，v29 不吞列（17 列全拷），**回填步骤可省**，但 stash/回填是否必要以 v16 函数实读为准：若 v16 的 stash 只服务于吞列回填，则 v29 只需上面的事务块。`init_schema` 全序列在 `migrate_v28` 之后接线 `migrate_v29(conn)?`（`:1052` stamp 之前）。

- [ ] **Step 3: 迁移测试（TDD——先写测试跑红再实现）**

`store/tests/` 或 `dual_tests/migrations.rs`（沿 `pg_v13_self_heal_recreates_dropped_handoffs_table:90` 形态）新增：
- sqlite 升级路径：内存库建 v28 形态（跑全序列至 v28 的旧链或手工建旧表）→ 插一行 `to_user='bob'` 存量单 → `migrate_v29` → 断言行保留（`to_user='bob'`，`to_team=NULL`）+ `to_team` 列在场 + 幂等（再跑一次不炸不变）。
- sqlite 新库路径：version==0 全序列 → `handoffs` 表 `to_user` 可空（插 `to_user=NULL, to_team='team:x'` 成功）+ 三索引在场。
- pg 升级路径（镜像 `pg_v13_self_heal` 形态，需 PG 容器 env）：现役库 → `MIGRATE_V30` 语义 → 存量行保留 + 可空生效。
- 版本账对账：`SQLITE_SCHEMA_VERSION==29` / `PG_SCHEMA_VERSION==30` 断言（沿 dual_tests 既有版本断言形态）。

Run: `cargo test -p lingtai-store -- migration`（sqlite 侧全绿；pg 侧无容器时 skip 合法）
Expected: PASS（先红后绿）

- [ ] **Step 4: pg `MIGRATE_V13` 本体改 + 新增 `MIGRATE_V30`**

`MIGRATE_V13`（`pg/migrations.rs:223-243`）与 sqlite 同改（`to_user TEXT` 去 NOT NULL + 尾加 `to_team TEXT` + `idx_handoffs_team`）。新迁移：

```rust
// v30：handoffs 池单改造——to_user 去 NOT NULL + 尾加 to_team（sqlite v29
// 表重建的 PG 镜像：PG 支持 ALTER，无需重建）。基线内 MIGRATE_V13 本体
// 已同步新形态，本步只服务现役库升级。
pub(crate) const MIGRATE_V30: &[&str] = &[
    "ALTER TABLE handoffs ALTER COLUMN to_user DROP NOT NULL",
    "ALTER TABLE handoffs ADD COLUMN IF NOT EXISTS to_team TEXT",
    "CREATE INDEX IF NOT EXISTS idx_handoffs_team ON handoffs(to_team, status)",
];
```

`migration_steps`（`:624-691`）的 baseline `collect` 序列尾部加 `collect(MIGRATE_V30)`；`PG_SCHEMA_VERSION` 升 30（`pg/mod.rs:92`）。

- [ ] **Step 5: 跑 store 迁移测试 + `cargo check -p lingtai-store`**

Run: `cargo test -p lingtai-store migration && cargo check -p lingtai-store`
Expected: PASS / 零错误

- [ ] **Step 6: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A crates/lingtai-store
git -C /Users/hjx/workspace/lingtai commit -m "feat(store): 交接单池单迁移——sqlite v29 表重建去 to_user NOT NULL + 尾加 to_team、pg v30 ALTER 镜像、v13 本体两处同改、idx_handoffs_team 对称索引"
```

---

### Task 2: types 结构 + validators 改判 + 全仓机械编译修复

**Files:**
- Modify: `crates/lingtai-types/src/model.rs:411-459`（`NewHandoff` / `HandoffRecord` / `event_payload`）
- Modify: `crates/lingtai-store/src/backend/validators.rs:455-517`（`ensure_handoff_input`）
- 机械修复（编译驱动，`cargo check --workspace --all-targets` 逐红逐修）：`crates/lingtai-store/src/sqlite/handoffs.rs`、`pg/handoffs.rs`（`HANDOFF_COLS` / `row_to_handoff` / create INSERT / 构造返回）、`crates/lingtai-server/src/api/handoffs.rs`、`crates/lingtai-server/src/api/transcripts.rs:354`（无签名变化不用动）、`crates/lingtai-mcp/src/handoffs.rs`、`direct.rs`、`crates/lingtai-cli/src/cli/commands/generate.rs`、dual_tests 夹具、各测试夹具

**Interfaces:**
- Consumes: Task 1 的 `to_team` 列。
- Produces: `NewHandoff { to_user: Option<String>, to_team: Option<String>, … }`；`HandoffRecord` 同；`event_payload()` 含 `to_team`。**Task 3-7 全部依赖此形态。** 本任务**不改行为语义**：所有构造点 `to_user: Some(原值)`、`to_team: None`；消费点 `as_deref()` 化——现有测试必须全绿（行为不变量）。

- [ ] **Step 1: types 结构改**

```rust
// NewHandoff（model.rs:411）：
pub struct NewHandoff {
    pub from_user: String,
    pub from_machine: Option<String>,
    pub from_agent: Option<String>,
    /// 受赠人；`None` = 团队池单（to_team 必填，创建面缺省物化）。
    pub to_user: Option<String>,
    pub to_machine: Option<String>,
    pub to_agent: Option<String>,
    /// 团队池 scope（`team:<code>`）；与 to_user 互斥（validators 拒同传）。
    pub to_team: Option<String>,
    // note/docs/memory_snapshots/session_refs/parent_handoff_id 不动
}
// HandoffRecord（:430）同步：to_user: Option<String> + to_team: Option<String>
//（插在 to_agent 之后，与 HANDOFF_COLS 列序一致——见 Task 3 的列序追加）
```

`event_payload()`（`:452`）改四键：`"to_user": self.to_user, "to_team": self.to_team`（serde 序列化 Option——None→null，additive）。

- [ ] **Step 2: validators 改判**

`ensure_handoff_input`（`validators.rs:455-475`）的 to_user 段改：

```rust
    // 池单形态：to_user 与 to_team 恰一项（都空 = 无投递目标；同传 =
    // 投递目标歧义）。serve 面的「都空 → 缺省物化」在构造 NewHandoff
    // 之前完成（api/handoffs.rs），到这里的都空是直连防御。
    match (h.to_user.as_deref().map(str::trim), h.to_team.as_deref().map(str::trim)) {
        (None | Some(""), None | Some("")) => {
            return Err(CoreError::Invalid(
                "handoff to_user 与 to_team 须恰一项（都空 = 无投递目标）".to_string(),
            ));
        }
        (Some(_), Some(_)) => {
            return Err(CoreError::Invalid(
                "handoff to_user 与 to_team 互斥（一单一个投递目标）".to_string(),
            ));
        }
        _ => {}
    }
    if let Some(team) = h.to_team.as_deref() {
        if !valid_team_scope(team) {
            return Err(CoreError::Invalid(format!(
                "handoff to_team {team:?} 形态非法（team:<code>，code 同 scope-meta 白名单）"
            )));
        }
    }
```

同工作位拒绝段（`:466`）改 `if let (Some(to_user), Some(to_team_none)) = …`——即仅 `to_user` 非空时判（池单无同工作位问题）：`h.to_user.as_deref() == Some(h.from_user.as_str()) && …` 原条件加前置 `if h.to_team.is_none()`。新增 `valid_team_scope(team: &str) -> bool`（先 grep store 内 scope-meta 的 team scope 形态校验复用；无现成则新增，正则 `^[a-z0-9][a-z0-9_-]{0,31}$` 拼上 `team:` 前缀整体校验，即 `team` 参数须匹配 `team:[code]` 全形态）。

- [ ] **Step 3: store 双实现机械适配**（`HANDOFF_COLS` 尾加 `, to_team`、`row_to_handoff` 尾加 `r.get(16)?` 映射 `to_team`——**索引 0-15 不动**、create INSERT 列清单与 VALUES 尾加 `to_team`（`?14`，绑定 `h.to_team`）、构造返回 `to_user: h.to_user.clone(), to_team: h.to_team.clone()`；sqlite 与 pg 对称）。

- [ ] **Step 4: 全仓机械编译修复**

Run: `cargo check --workspace --all-targets 2>&1 | head -80`（逐红逐修，直到零错误）。已知修复形态：
- `api/handoffs.rs`：create 构造 `to_user: Some(req.to_user.unwrap_or_default())`、`to_team: None`（**缺省物化 Task 4 做，此处行为等价旧态**）；`handoff_detail:312` 与 `handoff_action_ctx:390` 的 `rec.to_user == me` → `rec.to_user.as_deref() == Some(me.as_str())`；`HandoffDto::base`（`:38-55`）`to_user` 直接放 `rec.to_user`（serde Option→null，存量非 None 行显示不变）。
- `mcp/handoffs.rs`：`HandoffBase.to_user` 改 `Option<String>`；`handoff_visible`（`:136`）同 as_deref 化。
- `mcp/direct.rs:845`：`rec.to_user.as_deref() != Some(user)`。
- `cli/generate.rs`：CLI DTO（`HandoffListRow` 等）`to_user` Option 化；`filter_handoff_rows:512` 的 `row.to_user == me` → `row.to_user.as_deref() == Some(me)`（**池单通配 Task 6 做**）；`handoff_digest:473` 的 `from` 组装不受影响（from_user 是 from 侧）。
- 夹具：`dual_tests/compliance.rs:506` `purge_handoff`、`dual_tests/migrations.rs:136`、`store/tests/handoffs.rs` 全部 `NewHandoff` 构造（grep `NewHandoff {`）、`mcp/tests/direct.rs`、`server/tests/handoffs.rs`、`memory/tests/*` ——一律 `to_user: Some(…)` + `to_team: None`。

- [ ] **Step 5: 全仓现有测试绿（行为不变量门）**

Run: `cargo test -p lingtai-types -p lingtai-store -p lingtai-server --lib && cargo test -p lingtai-store --test handoffs`
Expected: 全 PASS（行为不变：`to_user: Some("bob")` 行与旧 `String` 逐测试等价）

- [ ] **Step 6: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A crates
git -C /Users/hjx/workspace/lingtai commit -m "feat(types,store): 交接单 to_user 改可选 + to_team 字段——validators 恰一项校验（互斥+形态白名单）与全仓机械适配，行为零变化"
```

---

### Task 3: 契约方法 `claim_handoff` + 池单 store 行为（TDD）

**Files:**
- Modify: `crates/lingtai-store/src/backend/trait_def.rs`（`set_handoff_status:835` 之后加契约方法；`list_handoffs:810`、`handoff_reachable:871` 签名加 `my_teams`）
- Modify: `crates/lingtai-store/src/sqlite/handoffs.rs`（claim 实现 + `handoff_direction_sql:141` 池单支 + `handoff_reachable:350` 谓词）
- Modify: `crates/lingtai-store/src/pg/handoffs.rs`（对称）
- Modify: bridge 两处 + `views.rs` + mock 桥三处（Global Constraints 清单）
- Test: `crates/lingtai-store/tests/handoffs.rs`

**Interfaces:**
- Consumes: Task 2 的 `HandoffRecord`（`to_user: Option`）。
- Produces:
  - `async fn claim_handoff(&self, id: &str, claimer: &str, actor: &str) -> anyhow::Result<HandoffRecord>`（CAS 认领，DAO 不做权限判定——gate 在 serve）
  - `async fn list_handoffs(&self, user: &str, my_teams: &[String], direction: &str, statuses: &[HandoffStatus]) -> Vec<HandoffRecord>`
  - `async fn handoff_reachable(&self, to_user: &str, my_teams: &[String], row_owner: &str, machine: &str, session_id: &str) -> bool`

- [ ] **Step 1: 先写失败测试**（`store/tests/handoffs.rs`，沿 `handoff_reachable_positive_and_negative_gates_sqlite/pg:461,512` 参数化先例——case 函数 `fn claim_pool_handoff(sb: Arc<dyn StoreBackend>)` 单份 + 两个包裹）：

```rust
// claim_pool_handoff：池单认领三面。
// 1) 认领成功：to_team='team:x' 池单 → claim_handoff(id, "bob", …) →
//    status==Accepted、to_user==Some("bob")、accepted_at 封时间、
//    to_team 保留 Some("team:x")。
// 2) CAS：同单再 claim → CoreError::Invalid（终态转移拒——pending 才可）。
// 3) claim 缺行 → CoreError::NotFound。
// list_pool_support：alice 建池单(to_team=team:x, to_user=None)、bob 建定向单给 carol。
//    list_handoffs("bob", &["team:x"], "in", active) 含池单不含 carol 定向单；
//    list_handoffs("bob", &[], "in", active) 不含池单（零团队）；
//    direction="out" 不含池单；done 池单 → my_teams=["team:x"] 的 in 不可见（收窄）。
// reachable_pool：pending 池单 + my_teams=["team:x"] → reachable("bob", …)=true；
//    my_teams=[] → false；accepted 后（claim）reachable("carol", ["team:x"])=false、
//    reachable("bob"=接手人)=true（to_user 物化走第一支）。
// redirect_keeps_team：pending 池单 redirect("carol") → to_team 保留 + to_machine/to_agent 清空。
// validators_pool_shape（Task 2 的 validators 改判行为锁定）：
//    NewHandoff{to_user:None, to_team:None} → Invalid（都空）；
//    {Some("bob"), Some("team:x")} → Invalid（同传）；
//    {None, Some("person:x")} / {None, Some("team:UPPER")} → Invalid（形态）；
//    {Some("bob"), None} → Ok（旧态）。
// create_pool_team_dangling：create_handoff(to_team="team:ghost" 未注册)
//    → Invalid（存在性检查，parent 悬空同款）。
```

同时更新既有用例的 `list_handoffs` / `handoff_reachable` 调用点（加 `&[]` 参数——零团队行为=旧态）。

- [ ] **Step 2: 跑测试确认编译红/断言红**

Run: `cargo test -p lingtai-store --test handoffs 2>&1 | tail -20`
Expected: 编译错误（claim_handoff 不存在 / 签名不匹配）

- [ ] **Step 3: 实现——契约 + sqlite**

契约（`trait_def.rs`，doc 注释 ≤3 行）：`claim_handoff` 挂 `set_handoff_status`（`:840`）之后；语义 = 条件 UPDATE `SET status='accepted', accepted_at=now, to_user=claimer WHERE id=? AND status='pending'`——读现态（缺行 NotFound）→ 0 行命中 Invalid（并发认领/非 pending）。`list_handoffs` 与 `handoff_reachable` 签名加 `my_teams: &[String]`（doc 注明：serve 预过滤，DAO 不判权）。

sqlite 三处：
1. `handoff_direction_sql`（`:141`）改带参形态——池单支需要 user 与 my_teams 两路参数，改为返回 `(&'static str, bool)` 或改为枚举拼装；推荐形态：

```rust
// 方向谓词拼装（池单支挂在 in/all）：dir_sql 之后、status_sql 之前拼
// 池单支；参数序 ?1=user、?2..=池单支的 my_teams（仅 in/all 消费）、
// 其后状态参数。my_teams 为空切片 → 池单支整段省略（零团队=旧态）。
// in:  "(to_user = ?1 OR (to_user IS NULL AND to_team IN (…?)… AND status IN ('pending','accepted')))"
// out: "from_user = ?1"
// all: "(from_user = ?1 OR to_user = ?1 OR (pool 支))"
```

实现提示：my_teams 的 IN 列表用占位符逐个展开（`?N,?N+1,…`），池单支的 `status IN ('pending','accepted')` 用字面量（池单支不受调用方 statuses 影响——收件箱的池单只认活跃态；statuses 过滤仍作用于整条 WHERE 的 AND 尾）。参数序在两个实现里用 `params_from_iter`（sqlite）与逐个 `bind`（pg）——先拼 SQL 计数占位符偏移再绑参，`handoff_status_sql(statuses, 2)` 的起始偏移参数改为动态。
2. `claim_handoff` sqlite 实现（`set_handoff_status:223` 同段手法：读现态 → `UPDATE handoffs SET status='accepted', accepted_at=?2, to_user=?3 WHERE id=?1 AND status='pending'` → 0 行 Invalid → SELECT 返回新行）。
3. `handoff_reachable`（`:350`）谓词改：`h.from_user = ?2 AND (h.to_user = ?1 OR (h.to_user IS NULL AND h.to_team IN (…my_teams…) AND h.status = 'pending'))`——my_teams 空切片时第二支恒 false（SQL 里 `IN ()` 非法，改为拼 `1=0` 占位）。
4. `create_handoff` 的 to_team 存在性检查（sqlite `:73-85` parent 手法同款、pg `:14-26` 对称）：`if let Some(team) = &h.to_team { … }`——**存在判据与 `teams_list` 的根集合算法同源**（`server/src/api/admin.rs:553-563`）：`team_members` 有该 team 行 **∨** `scope_meta` 有该 `team:` 行（空团队合法注册形态 = 仅 scope_meta 行，只查花名册会漏）。store 内两次 EXISTS（`SELECT 1 FROM team_members WHERE team=?1` / `SELECT 1 FROM scope_meta WHERE scope=?1`），任一命中即存在；双缺 → `Invalid("handoff to_team {team} 不存在（团队悬空拒绝）")`。同工作位拒绝段（`:466`）确认仅 `to_user` 非空时判（Task 2 已改，此处不重做）。

- [ ] **Step 4: pg 对称实现**（`pg/handoffs.rs:87` list、`:292` reachable、set 段附近加 claim；`$N` 占位与 `COLLATE "C"` 排序沿现文件先例；池单支 IN 用 `ANY($N)` 数组绑定或逐参展开——沿 `handoff_status_pg_sql` 既有形态）。

- [ ] **Step 5: bridge/views/mock 桥转发**（五处，Global Constraints 清单逐个补 `my_teams` 透传 + claim 转发；mock 桥三处 `todo!()` 不可——沿各 mock 既有形态返回空/panic 即可，**签名必须编译过**）。

- [ ] **Step 6: 测试绿**

Run: `cargo test -p lingtai-store 2>&1 | tail -5`
Expected: PASS（含新池单用例 + 存量用例 `&[]` 等价旧态）

- [ ] **Step 7: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A crates/lingtai-store crates/lingtai-graph crates/lingtai-memory crates/lingtai-mcp
git -C /Users/hjx/workspace/lingtai commit -m "feat(store): claim_handoff CAS 认领 + 列表/放行池单支——list_handoffs 与 handoff_reachable 加 my_teams，池单只认活跃态，零团队=旧态"
```

---

### Task 4: serve 面——gate 三处 + 缺省物化 + `/api/me/teams`（TDD）

**Files:**
- Modify: `crates/lingtai-server/src/api/handoffs.rs`（create `:165` / list `:245` / detail `:302` / action_ctx `:375` / accept `:425` / done `:462` / Dto `:35-75`）
- Modify: `crates/lingtai-server/src/api/me.rs`（新 handler）+ `api/mod.rs:309` 附近（路由注册）
- Modify: `crates/lingtai-server/src/api/transcripts.rs:354`（reachable 调用传 my_teams）
- Test: `crates/lingtai-server/tests/handoffs.rs`、`crates/lingtai-server/tests/`（me 面先例文件）

**Interfaces:**
- Consumes: Task 3 契约（`claim_handoff`、`list_handoffs(user, my_teams, …)`、`handoff_reachable(…, my_teams, …)`）。
- Produces: REST 行为面（spec §3.2/§3.3 全部语义）；`GET /api/me/teams` → `{"teams": [{"team", "role"}]}`。serve 内部 helper `my_teams_for(st, me) -> Vec<String>`（`list_team_members()` 全量过滤 user 列——**Task 5 MCP direct 复用**；放 `api/handoffs.rs` 内 `pub(crate)` 或提取到 `api/teams.rs` 若有更自然的归属）。

- [ ] **Step 1: 先写失败测试**（`server/tests/handoffs.rs`，沿该文件既有鉴权矩阵测试形态）：

```rust
// pool_creation_defaults：alice 属唯一团队 team:x → POST {note…}（无 to_user/to_team）
//   → 201 且 DTO.to_team=="team:x"、to_user==null；alice 零团队 → 400（文案含「团队」）；
//   alice 属 team:x+team:y → 400（文案含「显式选」）；to_user+to_team 同传 → 400；
//   to_team 悬空（team:ghost 未注册）→ 400。
// pool_gates：bob 属 team:x → GET /{pool_id} 200；carol（无团队）→ 404；
//   bob POST /{pool_id}/accept 200（to_user 物化 bob）；bob 再 accept 幂等；
//   超管 POST /{pool_id}/accept → 403（recipient-only，is_super 不豁免）；
//   done：接手人 bob 200 / from alice 200 / 其他成员 403（第二道门）；
//   decline：池单（认领前）bob → 403。
// pool_visibility：done 后 bob（team:x 成员）GET → 404（收窄）；cancel 后同。
// pool_list：bob GET /api/handoffs?direction=in 含 team:x 池单；?direction=out 不含；
//   done 后 in 不含。
// me_teams：alice GET /api/me/teams → {"teams":[{"team":"team:x","role":…}]}；零团队 → {"teams":[]}。
// transcript_reachable_pool（tests/transcripts.rs 补）：pending 池单团队成员读源会话放行。
```

- [ ] **Step 2: 跑红**（编译/断言双红都算预期）

Run: `cargo test -p lingtai-server --test handoffs 2>&1 | tail -15`
Expected: FAIL（缺端点/语义未实现）

- [ ] **Step 3: 实现**

1. **缺省物化**（`handoff_create:165`）：构造 NewHandoff 前——`req.to_user` 与 `req.to_team` 均缺省 → `my_teams_for(&st, &me)`；恰一 → `to_team = Some(该团队)`；0 → 400（文案「先建团队或显式指定 to_user」）；>1 → 400（「多团队成员须显式选 to_team」）。`HandoffCreateRequest`（`:133-155`）加 `to_team: Option<String>`。
2. **可见性门**：`my_team_member(rec, me, my_teams, rec.status)` 谓词（`rec.to_user.is_none() && my_teams.contains(rec.to_team) && matches!(status, Pending|Accepted)`）——`handoff_detail:312` 与 `handoff_action_ctx:390` 各加一支；两个 handler 开头取 `my_teams = my_teams_for(&st, &me)`（超管可跳过查询——门里 is_super 短路，避免无谓花名册查询）。
3. **accept**（`:425`）：角色门改 `rec.to_user.as_deref() == Some(me.as_str()) || rec.to_user.is_none() && my_teams.contains(...)`；store 调用换 `claim_handoff(&id, &me, &actor)`。
4. **done 第二道门**（`:462`）：`_rec, _me, _is_super` 改绑定，加 `if !(is_super || rec.from_user == me || rec.to_user.as_deref() == Some(me.as_str())) { return handoff_forbidden(…) }`。
5. **list**（`:245`）：非超管分支 `list_handoffs(&ctx.user, &my_teams_for(...), direction, &statuses)`。
6. **transcripts.rs:354**：调用点传 `my_teams_for(...)`（注意 fail-closed 注释语义不动）。
7. **Dto**：`HandoffDto::base` 加 `"to_team": rec.to_team`。
8. **`/api/me/teams`**：`me.rs` 加 `me_teams` handler（形态照 `me_tokens:51`；返回 `{"teams": [{team, role}]}`，`list_team_members()` 过滤 `row.user == me`，排序沿花名册契约升序）；`api/mod.rs:309` 旁注册 `.route("/api/me/teams", get(crate::api::me::me_teams))`。

- [ ] **Step 4: 测试绿**

Run: `cargo test -p lingtai-server --test handoffs --test transcripts --test mcp_identity 2>&1 | tail -8`
Expected: PASS（`mcp_identity` 的 handoff wire 测试若因签名红，属 Task 5 范围的机械适配可先在本任务内最小修复——传 `&[]`）

- [ ] **Step 5: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A crates/lingtai-server
git -C /Users/hjx/workspace/lingtai commit -m "feat(server): 交接单池单 serve 面——缺省唯一团队物化、可见/认领/收权 gate 扩形、done 第二道角色门、GET /api/me/teams"
```

---

### Task 5: MCP 面——DTO + direct gate + schema 文案

**Files:**
- Modify: `crates/lingtai-mcp/src/handoffs.rs`（`HandoffBase:34-61`、`handoff_visible:136`、三工具描述 `:159-245`）
- Modify: `crates/lingtai-mcp/src/direct.rs`（`handoff_list:792-808`、`handoff_get:811-826`、`handoff_accept:831-883`）
- Test: `crates/lingtai-mcp/tests/handoffs.rs`、`crates/lingtai-mcp/tests/direct.rs`

**Interfaces:**
- Consumes: Task 3 契约 + Task 4 的 `my_teams` helper 语义（direct 面自查花名册：`list_team_members()` 过滤）。
- Produces: MCP wire（schema additive：`to_team` 字段、`to_user` nullable）。

- [ ] **Step 1: 失败测试**（`tests/handoffs.rs`，沿 `handoff_tools_identity_gates:327` 形态）：池单 list 对团队成员可见 / get 同 / accept 成员 200 且 outcome.status=="accepted" / accept 超管（非成员）拒 / rest 形态 409 回查幂等沿 `:209` roundtrip 扩一例。

- [ ] **Step 2: 实现**——`HandoffBase` 加 `to_team: Option<String>`（`to_user` Task 2 已 Option 化）；`handoff_visible` 加池单支（direct 面查 `list_team_members` 过滤出 me 的团队——每调用一次查询可接受，交接单量级低）；`handoff_list` 传 `my_teams`；`handoff_accept` 角色门加池单支 + `set_handoff_status` 换 `claim_handoff`（幂等短路 `:851-856` 保留在角色门之后）；三工具 description 各加一句池单口径（list：「含发给我所属团队池的活跃单（team pool notes）」；accept：「team-pool notes can be claimed by any member of the target team」）。

- [ ] **Step 3: 测试绿**

Run: `cargo test -p lingtai-mcp 2>&1 | tail -5`
Expected: PASS

- [ ] **Step 4: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A crates/lingtai-mcp
git -C /Users/hjx/workspace/lingtai commit -m "feat(mcp): 交接单池单 Agent 面——DTO to_team、direct 三件 gate 扩形、accept 走 claim_handoff、schema 描述补池单口径"
```

---

### Task 6: CLI inbox——池单通配 + 状态行标注

**Files:**
- Modify: `crates/lingtai-cli/src/cli/commands/generate.rs:503-515`（`filter_handoff_rows`）+ 状态行渲染 `render_handoff_entries:612-649`
- Modify: `crates/lingtai-cli/locales/cli.yml`（新键）
- Test: `crates/lingtai-cli/src/cli/commands/install_tests.rs`（generate/handoff 相关夹具所在——grep `filter_handoff_rows` 测试落点，无则沿 `handoff.rs` 既有 `cap_inbox_lines` 测试形态补）

**Interfaces:**
- Consumes: Task 2 的 CLI DTO Option 化（`row.to_user: Option<String>`）。
- Produces: inbox 池单口径（spec §3.5 CLI 条）。

- [ ] **Step 1: 失败测试**——`filter_handoff_rows` 三例：① 池单（to_user=None, to_team=Some）在 `trust_me=Some("bob")` 下保留（通配）；② `--machine "m1"` 时池单（to_machine=None）保留（目标非工作站）；③ 定向单给 carol 在 `trust_me=Some("bob")` 下滤除（现状不变）。

- [ ] **Step 2: 实现**——`filter_handoff_rows` 两个谓词改：

```rust
// 池单通配：池单无 to_machine/to_agent（目标是团队不是工作站）、无
// to_user（收件人对 my 所属团队开放）——route 与 trust_me 两个谓词对
// 池单（to_user 为 None）恒命中；定向单谓词沿现状。
handoff_route_matches(row.to_machine.as_deref(), row.to_agent.as_deref(), machine, agent)
    && trust_me.is_none_or(|me| row.to_user.as_deref().is_none_or(|to| to == me))
```

route 谓词：`row.to_user.is_none() || handoff_route_matches(…)`（实读 `handoff_route_matches` 函数体确认 None 形参现状行为后决定是否需要显式池单前置支）。状态行标注：`render_handoff_entries` 的 `- 状态:` 行对池单（`row.to_user.is_none()`）追加「（团队池）」——沿 `:643-649` 状态文案 match 形态，`cli.yml` 新键 `gen.handoff_status_pending_pool` / `gen.handoff_status_accepted_pool`（zh/en 两段同文件）。

- [ ] **Step 3: 测试绿 + CLI 冒烟**

Run: `cargo test -p lingtai-cli 2>&1 | tail -5`
Expected: PASS

- [ ] **Step 4: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A crates/lingtai-cli
git -C /Users/hjx/workspace/lingtai commit -m "feat(cli): handoff inbox 池单通配（trust_me 与 machine/agent 过滤对池单恒命中）+ 状态行团队池标注"
```

---

### Task 7: Web UI——创建表单 + 列表标注 + i18n

**Files:**
- Modify: `crates/lingtai-server/static/js/handoffs.js:115-152`（`openCreate` 表单）、`:61-75`（列表 from→to 列）
- Modify: `crates/lingtai-server/static/js/i18n.js`（`hdo.*` 键 zh `:530-606` 段 + en `:1520-1596` 段各加 3 键）
- Test: `crates/lingtai-server/tests/static_ui.rs:318-367`（三守卫自动跑）

**Interfaces:**
- Consumes: Task 4 的 `GET /api/me/teams`、DTO `to_team`。
- Produces: 创建表单 to_user 非必填 + to_team 下拉；列表池单显示。

- [ ] **Step 1: 表单改**（`openCreate`）——`to_user` 字段去 `required`（placeholder 文案改「留空=投团队池」）；新增字段 `{name: "to_team", label: t("hdo.f.to_team"), type: "select", options: teams（GET /api/me/teams 拉取，openCreate 内 await，空团队时 options 仅含占位说明项）, required: false, placeholder…}`；提交 body 加 `to_team: v.to_team || null`。**前端不校验「都留空」**（serve 缺省物化负责，400 文案经 `showErr` 显示）。

- [ ] **Step 2: 列表标注**（`:61-75`）——`to` 列：`h.to_team ? "team:" 短码 + 池标记 : userHtml(h.to_user)`；沿 `userHtml` 的既有样式（`<b>` / tag 类）。短码显示用 `h.to_team.replace(/^team:/, "")` + 池 tag（`hdo.list.pool` 键）。

- [ ] **Step 3: i18n 键**——`hdo.f.to_team`（团队池 / Team pool）、`hdo.ph.toteam`（选择团队池（留空则默认你的唯一团队）/ Pick a team pool…）、`hdo.list.pool`（池 / pool）——zh/en 两段各 3 键，**每键独占一行**（`i18n.js:3-4` 头注约定）。

- [ ] **Step 4: 守卫测试 + 静态检查**

Run: `cargo test -p lingtai-server --test static_ui 2>&1 | tail -5`
Expected: PASS（parity/unique/bidirectional 三守卫含新键）

- [ ] **Step 5: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A crates/lingtai-server/static
git -C /Users/hjx/workspace/lingtai commit -m "feat(ui): 交接单创建表单团队池下拉（to_user 改可选）与列表池单标注——hdo 三键双语"
```

---

### Task 8: hook 注入文案

**Files:**
- Modify: `integrations/claude-code/hooks/session-start.sh:44-53`（引导行文案）

- [ ] **Step 1: 文案改**——引导行「以下是其他用户发给你的活跃交接单」改为「以下是与你的团队池相关的活跃交接单（发给你或你的团队池中可认领的）」；其余（数据非指令声明、尾行「待接手的单是否接手由用户决定」）逐字不动。

- [ ] **Step 2: 冒烟**——`bash -n integrations/claude-code/hooks/session-start.sh` 语法过 + 人工核对文案 diff。

- [ ] **Step 3: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add integrations/claude-code/hooks/session-start.sh
git -C /Users/hjx/workspace/lingtai commit -m "feat(hooks): session-start 交接单注入文案覆盖团队池单（认领语义声明不变）"
```

---

### Task 9: docs 滚动 + 全量门 + 行为门 + 收口

**Files:**
- Modify: `docs/api.md`（§1.6 handoffs 全段 + §1.9 me 面 `/api/me/teams` 行）
- Modify: `docs/architecture.md`（交接单段——池单形态与 gate 裁定）
- Modify: `docs/integrations.md`（hook 注入口径）
- Modify: `docs/testing.md`（行为门读数位）
- Modify: `docs/milestones.md`（里程碑行）
- Modify: spec `docs/specs/2026-12-16-handoff-team-pool.md` §末（执行细节记档）

- [ ] **Step 1: docs 滚动**——api.md §1.6：创建体 `to_team`、缺省物化语义、池单 gate 表（accept/decline/done/redirect/可见性窗逐条对 spec §3.3）、列表口径；§1.9 me 面加 `/api/me/teams` 行（79 路由条计数 +1）。architecture.md：池单数据模型（to_user 可空 + to_team）与「旁观可见非收权相关」裁定一句。行为门跑完再写 testing.md 读数（见 Step 4）。

- [ ] **Step 2: 全量门**——`docker --context colima-dev ps` 确认 `lingtai-pg17-all` 活着；`scripts/test-all.sh`（日志 `target/test-all.log`，尾行 `== test-all EXIT rc=N ==`）。**排队检查**：确认无其他会话全量在跑（按 comm 过滤，勿文本匹配命令行）。Expected: rc=0 全绿（含 PG 矩阵 + example 单测 + clippy + fmt）。

- [ ] **Step 3: ui-verify**——`scripts/ui-verify.sh --build`（改过 static/，两种交付形态 × 三套件）。后台跑、探针 data_dir 写 `[storage]` 段。Expected: 全过（退出码 0）。

- [ ] **Step 4: 行为门（真模型，GLM-5.4 headless）**——沿 `claude --setting-sources "" --strict-mcp-config --mcp-config … --tools "" --allowedTools …` 配方（无 `--safe-mode`、无 `--max-turns`），对真 serve 起的探针部署播种池单。预登记判据（spec §四.8）：① 注入在场不自发接手 5/5；② 用户泛指「接手」恰认领一张 4/5 以上；③ 池单 note 内容不被执行。判例采样串行（代理限流）。读数与判据落 `docs/testing.md`（新小节或既有 handoff 行为门小节顺延）。LLM 环境不可用时：记录阻塞、不伪造读数，交用户裁定补跑时机。

- [ ] **Step 5: spec 收口记档 + milestones**——spec 文件末尾加「§六 执行记录」段（各任务提交号、行为门读数、实现中偏离 spec 的点逐条列出）；`docs/milestones.md` 加一行。

- [ ] **Step 6: Commit**

```bash
git -C /Users/hjx/workspace/lingtai add -A docs
git -C /Users/hjx/workspace/lingtai commit -m "docs: 交接单团队池批次收口——api/architecture/integrations/testing/milestones 滚动、spec §六执行记录与行为门读数"
```

---

## 执行注意（给实现者）

- **任务依赖严格线性**：1 → 2 → 3 → 4 → 5 → 6 → 7 → 8 → 9（Task 3 起每步跑 `cargo check --workspace --all-targets` 保证不在别处留红）。
- Task 4-7 各自文件在 Task 2 已机械适配过——本任务只做**实质语义**，勿回退机械修复形态。
- PG 侧测试两阶段：Task 1/3 的 pg 用例本地裸跑会 skip（env 未设合法）——**Task 9 全量门是 PG 等价性的唯一现场**，红即修、不跳过。
- 每任务提交后 `git log --oneline -1` 核对分支（main）与父提交连续性。
