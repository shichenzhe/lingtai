# 批 N 十四级：回滚落审计事件 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 记忆回滚（含归档行的「恢复」）落一条 `memories.rolled_back` 审计事件，在审计页、事件流、Webhook、MCP 订阅通知里留痕。

**Architecture:** 落点不在别处，就在领域层 `MemoryService::rollback`——回滚事务提交之后旁路落事件（提案事件同款：写失败仅告警），回滚之前用静读取取旧状态作 `from_status`（读不出就不回滚）。serve 组合根的审计白名单 / 种类目录 / 事件路由白名单与 MCP 的供给相关判定各加一项（Webhook 零改动）；审计页摘要给回滚类型加一个特化分支，状态名映射提成 `common.js` 的 `statusName()` 三处共用。payload 恰四键，`memory_id` 与既有键同名——`/api/events` 的投影键白名单与 MCP 的提取面不动。没有新端点、没有 DTO 扩形、`lingtai-store` 契约不动。

**Tech Stack:** Rust（axum / tokio / serde_json）、静态前端（原生 ES 模块 + `i18n.js` 字典）、Playwright 浏览器级套件（`scripts/ui-verify/`）。

**Spec:** `docs/specs/2026-12-22-rollback-audit-event.md`（设计与边界以它为准；本计划是它的实施论证）

## Global Constraints

- 事件 kind 常量单点：`crates/lingtai-memory/src/events.rs`；消费方一律引常量，不手抄字面量（落库断言里的期望线值除外）。
- payload 恰四键：`memory_id` / `version_no` / `from_status` / `to_status`；`EVENTS_PAYLOAD_ALLOW_KEYS` 与 `event_memory_ids` 不动。
- 审计是安全网非门闩：事件写失败仅告警；静读取出错则回滚不执行。
- 双后端等价：领域层用例在两后端矩阵里有一份（`crates/lingtai-memory/tests/pg_facade.rs`，`harness()` 在设了 PG 测试 DSN 时加 PG 臂）。
- 双语文案：`i18n.js` zh / en 两表同键新增；中文字典去占位符后不得含 ASCII 字母；字典死键守卫只认静态 `t("…")` 引用。
- 注释：rustdoc ≤3 行（是什么 + 非显然为什么）；不写里程碑编号考古注释。
- 每条重命令显式带 `CARGO_TARGET_DIR=/private/tmp/lt-n14-target`；git 一律 `git -C /private/tmp/lt-n14-wt`。PG 测试 DSN 只放本机不入库的文件，不进任何提交物。
- 门只在分支尖端跑一遍；合并（`--ff-only`）之后不重跑——合并树与分支尖端同树即采纳（仓库主人 2026-12-22 的指示）。
- 与用户交流、提交信息、文档、代码注释均用中文；技术术语与代码标识符保持原文。

---


### Task 1: 服务端——事件常量、领域层落库、四个消费面与测试

**Files:**
- Modify: `crates/lingtai-memory/src/events.rs`（常量 `EVENT_MEMORIES_ROLLED_BACK`）
- Create: `crates/lingtai-memory/tests/rollback_audit.rs`（领域层用例三条与三个夹具函数——新测试目标）
- Modify: `crates/lingtai-memory/src/service.rs`（import、`rollback` 落事件、`audit_event` 的告警文案）、`crates/lingtai-memory/src/facade.rs`（门面的 rustdoc 随动）
- Modify: `crates/lingtai-server/src/api/audit.rs`（`AUDIT_KINDS` 67）、`crates/lingtai-server/src/api/kind_catalog.rs`（目录项）、`crates/lingtai-server/src/api/events.rs`（`EVENTS_ROUTE_KINDS` 7 与注释）、`crates/lingtai-server/src/api/mod.rs`（注释一句）
- Modify: `crates/lingtai-mcp/src/lib.rs`（`is_supply_relevant_kind` 与两段 rustdoc）、`crates/lingtai-mcp/src/subscription.rs`（注释 4 行）
- Test: `crates/lingtai-memory/tests/rollback_audit.rs`、`crates/lingtai-memory/tests/pg_facade.rs`（双后端矩阵 +1）、`crates/lingtai-server/tests/serve.rs`（REST 四面 +1）、`crates/lingtai-server/tests/webhooks.rs`（订阅投递 +1；既有用例的两行注释随动）、`crates/lingtai-mcp/src/lib_tests.rs`（单元 +1）；`crates/lingtai-mcp/tests/rest.rs` 与 `crates/lingtai-server/tests/mcp_stateless.rs` 的注释随动

**Interfaces:**
- Produces: `lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK: &str`（值 `"memories.rolled_back"`——落库的线值；Task 3 前端的 `ROLLBACK_KIND` 与它同值，由 `static_ui` 守卫钉住）
- Produces: 回滚事件的 payload 键域 `{memory_id, version_no, from_status, to_status}`——`from_status` 是回滚事务之前静读取到的状态线值，`to_status` 是回滚后的状态；actor 取调用方原值
- Produces: `AUDIT_KINDS` 67 项、`EVENTS_ROUTE_KINDS` 7 项、`KIND_CATALOG` 新项（zh「记忆已回滚」/ en `Memory rolled back`，memories 域）、`is_supply_relevant_kind` 认五类
- Consumes: Task 2 的浏览器级夹具经 REST 建行 → active → archived → `rollback/2`（版本链的 v1 是建行时那一行，归档前的 active 快照是 v2）

- [ ] **Step 1: 声明常量、写领域层用例**（用例先行——这一步只加常量声明，行为未改）

**`crates/lingtai-memory/src/events.rs:23–26`（代码尖端 `0c885423`，逐字）**

```rust
/// 回滚的审计事件 kind：payload 带 memory_id / version_no（回滚到的
/// 版本）/ from_status / to_status——归档行恢复是 from_status 为 archived
/// 的那一支，不另开 kind。
pub const EVENT_MEMORIES_ROLLED_BACK: &str = "memories.rolled_back";
```

**`crates/lingtai-memory/tests/rollback_audit.rs:1–211`（代码尖端 `0c885423`，逐字）**

```rust
//! 回滚落审计事件（规格 2026-12-22-rollback-audit-event §四-1）：门面
//! `rollback` 之后 `memories.rolled_back` 恰落一条——actor 取调用方原值、
//! payload 恰四键；回滚失败不落；回滚前的读不触访问时刻。
use lingtai_memory::Lingtai;
use lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK;
use lingtai_types::model::*;

fn tempdir() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

async fn active(lt: &Lingtai) -> Memory {
    lt.add(NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:default".into(),
        title: None,
        body: "回滚审计事件的夹具正文，长度足够".into(),
        confidence: 0.5,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    })
    .await
    .unwrap()
}

async fn rolled_back_events(lt: &Lingtai) -> Vec<lingtai_store::backend::Event> {
    lt.store
        .list_events_by_kind(EVENT_MEMORIES_ROLLED_BACK, 10)
        .await
        .unwrap()
}

/// 归档行恢复（archived → active）与非归档态的回滚（conflict → active）
/// 各落一条：`from_status` 取回滚前的实时状态，`to_status` 取回滚后的。
#[tokio::test]
async fn rollback_emits_one_rolled_back_event_with_four_keys() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = active(&lt).await;
    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .unwrap();

    // 恢复：回滚到 v1（归档前的 active 快照）
    let out = lt.rollback(&m.id, 1, "human:bob").await.unwrap();
    assert_eq!(out.status, MemoryStatus::Active);
    let evs = rolled_back_events(&lt).await;
    assert_eq!(evs.len(), 1, "回滚恰落一条事件（实得 {}）", evs.len());
    assert_eq!(evs[0].actor, "human:bob", "actor 取调用方原值");
    assert_eq!(
        evs[0].payload,
        serde_json::json!({
            "memory_id": m.id,
            "version_no": 1,
            "from_status": "archived",
            "to_status": "active",
        }),
        "payload 恰四键"
    );
    assert_eq!(
        evs[0].payload.as_object().map(|o| o.len()),
        Some(4),
        "payload 不带 diff / actor 等别的键：{}",
        evs[0].payload
    );

    // → conflict 再回滚（v1 快照仍是归档前的 active 行）：from 取回滚前的
    // 实时状态，不是写死的「归档」
    lt.set_status(&m.id, MemoryStatus::Conflict, "human:alice", "发现矛盾")
        .await
        .unwrap();
    lt.rollback(&m.id, 1, "human:carol").await.unwrap();
    let evs = rolled_back_events(&lt).await;
    assert_eq!(evs.len(), 2, "两次回滚两条事件（实得 {}）", evs.len());
    let second = evs
        .iter()
        .find(|e| e.actor == "human:carol")
        .expect("第二次回滚的事件");
    assert_eq!(
        second.payload,
        serde_json::json!({
            "memory_id": m.id,
            "version_no": 1,
            "from_status": "conflict",
            "to_status": "active",
        }),
        "from_status 取回滚前的实时状态"
    );
    assert_eq!(
        evs.iter().filter(|e| e.actor == "human:bob").count(),
        1,
        "两次回滚各一条、actor 各记各的"
    );
}

/// 回滚失败（版本不存在）不落事件；回滚前的读不触访问时刻。
#[tokio::test]
async fn failed_rollback_leaves_no_event_and_the_prior_read_spares_recency() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    let m = active(&lt).await;
    let err = lt.rollback(&m.id, 7, "human:bob").await.unwrap_err();
    assert!(
        format!("{err:#}").contains("version 7"),
        "版本不存在应 NotFound：{err:#}"
    );
    assert!(rolled_back_events(&lt).await.is_empty(), "回滚失败不落事件");

    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .unwrap();
    let before = lt.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    assert_eq!(before.last_accessed_at, None, "夹具前提：还没被访问过");
    lt.rollback(&m.id, 1, "human:bob").await.unwrap();
    let after = lt.store.get_memory_quiet(&m.id).await.unwrap().unwrap();
    assert_eq!(
        after.last_accessed_at, before.last_accessed_at,
        "回滚前的读不触访问时刻（维护性读）"
    );
    assert_eq!(rolled_back_events(&lt).await.len(), 1);
}

/// 两个方向都落事件、都不补状态事件：归档行回滚到建行时的待审快照
/// （archived → pending）、再回到 active 快照（pending → active）、再回到
/// 归档态快照（active → archived，去激活方向）——`memories.approved` /
/// `memories.invalidated` 的条数在三次回滚前后不变（回滚不是新批准，
/// 也不是否决）。
#[tokio::test]
async fn rollback_toward_pending_and_archived_snapshots_emits_no_status_events() {
    let dir = tempdir();
    let lt = Lingtai::open(dir.path()).unwrap();
    let seed = NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:default".into(),
        title: None,
        body: "两个方向的回滚事件夹具正文，长度足够".into(),
        confidence: 0.5,
        status: MemoryStatus::Pending,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    };
    let m = lt.add(seed).await.unwrap();
    // v1 = 建行时的 pending 行、v2 = active 行
    lt.set_status(&m.id, MemoryStatus::Active, "human:alice", "批准")
        .await
        .unwrap();
    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .unwrap();
    async fn status_events(lt: &Lingtai, kind: &str) -> usize {
        lt.store.list_events_by_kind(kind, 10).await.unwrap().len()
    }
    let (approved, invalidated) = (
        status_events(&lt, lingtai_memory::events::EVENT_MEMORIES_APPROVED).await,
        status_events(&lt, lingtai_memory::events::EVENT_MEMORIES_INVALIDATED).await,
    );
    assert_eq!(
        (approved, invalidated),
        (1, 1),
        "夹具前提：两次状态翻转各一条"
    );

    for (version_no, to) in [
        (1, MemoryStatus::Pending),
        (2, MemoryStatus::Active),
        (3, MemoryStatus::Archived),
    ] {
        let out = lt.rollback(&m.id, version_no, "human:bob").await.unwrap();
        assert_eq!(out.status, to, "回滚到 v{version_no} 后的状态");
    }
    let evs = rolled_back_events(&lt).await;
    assert_eq!(evs.len(), 3, "三次回滚三条事件（实得 {}）", evs.len());
    for version_no in 1..=3 {
        let ev = evs
            .iter()
            .find(|e| e.payload["version_no"] == version_no)
            .unwrap_or_else(|| panic!("缺回滚到 v{version_no} 的事件：{evs:?}"));
        let (from, to) = match version_no {
            1 => ("archived", "pending"),
            2 => ("pending", "active"),
            _ => ("active", "archived"),
        };
        assert_eq!(
            ev.payload["from_status"], from,
            "v{version_no} 的 from_status"
        );
        assert_eq!(ev.payload["to_status"], to, "v{version_no} 的 to_status");
        assert_eq!(ev.actor, "human:bob");
    }
    assert_eq!(
        status_events(&lt, lingtai_memory::events::EVENT_MEMORIES_APPROVED).await,
        approved,
        "回到 active 快照不补 memories.approved"
    );
    assert_eq!(
        status_events(&lt, lingtai_memory::events::EVENT_MEMORIES_INVALIDATED).await,
        invalidated,
        "回到归档态快照不补 memories.invalidated"
    );
}
```

- [ ] **Step 2: 跑红**（在只加了常量声明、行为未改的实现上；落盘 `red-2-memory.out`）

```bash
cd /private/tmp/lt-n14-wt && CARGO_TARGET_DIR=/private/tmp/lt-n14-target cargo test -q --no-fail-fast -p lingtai-memory --test rollback_audit
```
Expected: 0 passed; 2 failed——`rollback_emits_one_rolled_back_event_with_four_keys` 红「assertion `left == right` failed: 回滚恰落一条事件（实得 0）；left: 0；right: 1」；`failed_rollback_leaves_no_event_and_the_prior_read_spares_recency` 红在末尾的事件计数「assertion `left == right` failed；left: 0；right: 1」。第三条用例 `rollback_toward_pending_and_archived_snapshots_emits_no_status_events` 写在整分支终审之后（实现已在），没有单独的红证据——判别力由变异 `S-M13` 给。

- [ ] **Step 3: 实现——领域层落库**

**`crates/lingtai-memory/src/service.rs:18–22`（代码尖端 `0c885423`，逐字）**

```rust
use crate::events::{
    EVENT_CONFLICT_RESOLVED, EVENT_MEMORIES_ADDED, EVENT_MEMORIES_APPROVED,
    EVENT_MEMORIES_INVALIDATED, EVENT_MEMORIES_ROLLED_BACK, EVENT_MEMORY_DEPRECATE_APPLIED,
    EVENT_MEMORY_DEPRECATE_PROPOSED, EVENT_MEMORY_EDIT_APPLIED, EVENT_MEMORY_EDIT_PROPOSED,
};
```

**`crates/lingtai-memory/src/service.rs:325–348`（代码尖端 `0c885423`，逐字）**

```rust
    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1），
    /// 成功后同步索引并旁路落 `memories.rolled_back` 审计事件（回滚前的状态
    /// 取自事务之前的静读取；失败语义与并发窗口见 docs/architecture.md）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
        let before = self.store.memories().get_memory_quiet(id).await?;
        let mem = self
            .store
            .memories()
            .rollback_memory(id, version_no, actor)
            .await?;
        self.hooks.sync_index(&mem);
        self.audit_event(
            EVENT_MEMORIES_ROLLED_BACK,
            actor,
            serde_json::json!({
                "memory_id": mem.id,
                "version_no": version_no,
                "from_status": before.as_ref().map(|m| m.status.as_str()),
                "to_status": mem.status.as_str(),
            }),
        )
        .await;
        Ok(mem)
    }
```

`audit_event` 的告警文案泛化（提案之外的事件也走它）：

```
            tracing::warn!(kind = %kind, error = %e, "audit event write failed");
```

**`crates/lingtai-memory/src/facade.rs:267–270`（代码尖端 `0c885423`，逐字）**

```rust
    /// 回滚到指定版本：store 用快照整体覆盖（当前行先再快照，版本链 +1），
    /// 成功后同步索引并旁路落 `memories.rolled_back` 审计事件（深语义见
    /// docs/architecture.md 的归档行一条）。
    pub async fn rollback(&self, id: &str, version_no: i64, actor: &str) -> Result<Memory> {
```

- [ ] **Step 4: 实现——四个消费面**（Webhook 零改动：目录项自动进订阅选项，`memories.*` 通配与精确订阅都可达）

**`crates/lingtai-server/src/api/audit.rs:26–31`（代码尖端 `0c885423`，逐字）**

```rust
pub(super) const AUDIT_KINDS: [&str; 67] = [
    // memories 域（lingtai-memory::events 常量单源）
    lingtai_memory::events::EVENT_MEMORIES_ADDED,
    lingtai_memory::events::EVENT_MEMORIES_APPROVED,
    lingtai_memory::events::EVENT_MEMORIES_INVALIDATED,
    lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
```

**`crates/lingtai-server/src/api/kind_catalog.rs:147–154`（代码尖端 `0c885423`，逐字）**

```rust
        zh: "记忆已失效",
        en: "Memories invalidated",
    },
    EventKindInfo {
        kind: lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
        zh: "记忆已回滚",
        en: "Memory rolled back",
    },
```

**`crates/lingtai-server/src/api/events.rs:15–25`（代码尖端 `0c885423`，逐字）**

```rust
/// （终审 F-1）events 路由 kind 白名单：记忆变更五类
/// （dream 自动批准 / rewrite 联动失效 / 两提案 apply / 回滚）+ due/ack
/// 两类（到期触发与消费确认——spec §五：hooks/listen/webhook 三消费面
/// 共用的事件流；常量单源 `lingtai_memory::events`——due/ack 一对经其
/// `pub use` 再导出同 face，勿手抄字符串）。其余 kind（feedback /
/// 提案 proposed / webhook 审计 / conflicts.opened 等）不出路由——
/// authed 恒可读的路由面只放记忆变更行。
const EVENTS_ROUTE_KINDS: [&str; 7] = [
    lingtai_memory::events::EVENT_MEMORIES_APPROVED,
    lingtai_memory::events::EVENT_MEMORIES_INVALIDATED,
    lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
```

同文件 handler 的 rustdoc 与组合根路由表的一句注释随动：

```
/// kind（[`EVENTS_ROUTE_KINDS`]——五类 + due/ack 两类），payload
        // （O-4 裁定）事件游标读——仅记忆变更五类 kind，payload 投影
```

**`crates/lingtai-mcp/src/lib.rs:590–602`（代码尖端 `0c885423`，逐字）**

```rust
/// 供给相关 kind 判定单点：记忆变更五类——dream 自动批准 / rewrite 联动失效 /
/// 两提案 apply / 回滚（回滚改内容也改可见性）。常量单点在 `lingtai-memory::events`，
/// serve 的 events 路由白名单同集；检索反馈等非内容事件不入集（见 docs/api.md 订阅通知节）。
fn is_supply_relevant_kind(kind: &str) -> bool {
    matches!(
        kind,
        lingtai_memory::events::EVENT_MEMORIES_APPROVED
            | lingtai_memory::events::EVENT_MEMORIES_INVALIDATED
            | lingtai_memory::events::EVENT_MEMORY_EDIT_APPLIED
            | lingtai_memory::events::EVENT_MEMORY_DEPRECATE_APPLIED
            | lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK
    )
}
```

`event_memory_ids` 的 rustdoc 压到三行内、去掉考古编号（提取面本身不动）：

**`crates/lingtai-mcp/src/lib.rs:573–576`（代码尖端 `0c885423`，逐字）**

```rust
/// 事件 payload 的记忆 id 提取面：`memory_id` ∪ `target_id` ∪ `memory_ids[]`
/// （复数数组逐个；键域以落库点为准，宽容提取——缺键跳过、非串值不取）；单事件
/// 多 id → 多个 skill URI。各 kind 的 payload 形态见 docs/api.md 订阅通知一节。
fn event_memory_ids(payload: &serde_json::Value) -> Vec<String> {
```

`crates/lingtai-mcp/src/subscription.rs` 的「四 kind」改「五 kind」（4 行，只动计数词）：

```
///   不读身份的话任何 authed 客户端都收全域五 kind 通知，跨租户
/// - 提取面限五 kind（终审 Minor-4：非内容事件的
                // 批内提取：提取面限五 kind（Minor-4
                // （extracted 非空才 fetch——无五 kind 提取的批零 fetch
```

既有测试里同一处计数的注释随动（`crates/lingtai-mcp/tests/rest.rs`、`crates/lingtai-server/tests/mcp_stateless.rs`、`crates/lingtai-server/tests/webhooks.rs`；断言不动）：

```
/// `next` 才是原始扫描位——两页 mock（页 1 = 3 条非供给相关 kind 行 + next =
/// 页尾 id〔原始扫描位，**不在** rows 内〕；页 2 = 1 条供给相关 kind 行 +
    // 页 2：after=原始扫描位 → 1 条供给相关 kind 行 + next = 该行 id（原始批尾
    // 即本行——供给相关 kind 行不被滤，scan = 行 id）
    // 页 2：从原始扫描位续读 → 供给相关 kind 行 + scan = 行 id
    assert_eq!(rows[0].kind, "memories.approved", "页 2 为供给相关 kind 行");
    //    供给相关五类之一；payload 对齐 core 落库真实形状 {memory_id, pipeline,
/// 供给相关 kind 的事件照发（跨租户可见性泄露面）。
/// 输入）+ 一条白名单内 kind 的事件 → 路由只见白名单内 kind 行，且 payload 无白名单外
    // kind 白名单：feedback 行不出路由，恰白名单内一条
```

- [ ] **Step 5: 写消费面用例**（MCP 单元；双后端矩阵；REST 四面；Webhook 投递）

**`crates/lingtai-mcp/src/lib_tests.rs:18–39`（代码尖端 `0c885423`，逐字）**

```rust
    /// 供给相关判定含回滚：回滚改内容也改可见性（恢复 = 回到可检索面），
    /// 与其余四类同进 listen 通知；payload 的 memory_id 在提取键域内。
    #[test]
    fn rolled_back_is_supply_relevant_and_yields_its_memory_id() {
        assert!(is_supply_relevant_kind(
            lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK
        ));
        let payload = serde_json::json!({
            "memory_id": "m1",
            "version_no": 1,
            "from_status": "archived",
            "to_status": "active",
        });
        assert_eq!(event_memory_ids(&payload), vec!["m1".to_string()]);
        // 判定仍是闭集：待审信号与检索反馈不在集内
        assert!(!is_supply_relevant_kind(
            lingtai_memory::events::EVENT_MEMORIES_ADDED
        ));
        assert!(!is_supply_relevant_kind(
            lingtai_memory::events::EVENT_MEMORY_FEEDBACK
        ));
    }
```

**`crates/lingtai-memory/tests/pg_facade.rs:1994–2062`（代码尖端 `0c885423`，逐字）**

```rust
/// 回滚落审计事件（规格 2026-12-22-rollback-audit-event §四-1）两后端同形：
/// 归档行回到建行时的待审快照、再回到 active 快照、再回到归档态快照——
/// 每次恰落一条 `memories.rolled_back`（actor 与 payload 四键一致），
/// `memories.approved` / `memories.invalidated` 的条数在三次回滚前后不变。
#[tokio::test]
async fn rollback_event_shape_is_equivalent_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();
        let m = b
            .add_memory(&nm("回滚事件形态的夹具正文，长度足够"))
            .await
            .unwrap();
        // v1 = 建行时的 pending 行、v2 = active 行
        lt.set_status(&m.id, MemoryStatus::Active, "human:alice", "批准")
            .await
            .unwrap();
        lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
            .await
            .unwrap();
        async fn count(b: &Arc<dyn StoreBackend>, kind: &str) -> usize {
            b.list_events_by_kind(kind, 10).await.unwrap().len()
        }
        for kind in ["memories.approved", "memories.invalidated"] {
            assert_eq!(count(b, kind).await, 1, "[{name}] 夹具前提：{kind} 一条");
        }

        for version_no in 1..=3 {
            lt.rollback(&m.id, version_no, "human:bob").await.unwrap();
        }
        let row = b.get_memory_quiet(&m.id).await.unwrap().unwrap();
        assert_eq!(
            row.status,
            MemoryStatus::Archived,
            "[{name}] 末态是归档态快照"
        );
        let evs = b
            .list_events_by_kind("memories.rolled_back", 10)
            .await
            .unwrap();
        assert_eq!(evs.len(), 3, "[{name}] 三次回滚三条事件");
        for version_no in 1..=3 {
            let ev = evs
                .iter()
                .find(|e| e.payload["version_no"] == version_no)
                .unwrap_or_else(|| panic!("[{name}] 缺回滚到 v{version_no} 的事件"));
            let (from, to) = match version_no {
                1 => ("archived", "pending"),
                2 => ("pending", "active"),
                _ => ("active", "archived"),
            };
            assert_eq!(ev.actor, "human:bob", "[{name}] v{version_no} 的 actor");
            assert_eq!(
                ev.payload,
                serde_json::json!({
                    "memory_id": m.id, "version_no": version_no,
                    "from_status": from, "to_status": to,
                }),
                "[{name}] v{version_no} 的 payload 四键"
            );
        }
        for kind in ["memories.approved", "memories.invalidated"] {
            assert_eq!(count(b, kind).await, 1, "[{name}] 回滚不补 {kind}");
        }
    }
}
```

**`crates/lingtai-server/tests/serve.rs:7120–7208`（代码尖端 `0c885423`，逐字）**

```rust
/// 回滚落的 `memories.rolled_back` 事件在四个读面可达——
/// 审计浏览给全量 payload、事件路由只出 id 键（版本号与状态不出路由面）、
/// 种类目录有两语标题、审计白名单回显。
#[tokio::test]
async fn rollback_event_reaches_audit_events_route_and_kind_catalog() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));
    let id = add_memory_id(
        &app,
        r#"{"type":"episodic","body":"回滚审计事件的夹具正文内容"}"#,
    )
    .await;
    // → active → archived（v1 = 建行时的 pending 行，v2 = 归档前的 active 快照）
    for st in ["active", "archived"] {
        let resp = req_json(
            &app,
            "POST",
            &format!("/api/memories/{id}/status"),
            &format!(r#"{{"status":"{st}"}}"#),
            None,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK, "→ {st}");
    }
    let resp = req_json(
        &app,
        "POST",
        &format!("/api/memories/{id}/rollback/2"),
        "",
        Some("human:reviewer"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "回滚成功");
    let full = serde_json::json!({
        "memory_id": id,
        "version_no": 2,
        "from_status": "archived",
        "to_status": "active",
    });

    // 审计浏览：全量 payload 四键 + actor；kinds 回显含回滚 kind
    let resp = get(&app, "/api/audit?kind=memories.rolled_back").await;
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "回滚 kind 在审计白名单里（不是 400）"
    );
    let v = json_body(resp).await;
    let evs = v["events"].as_array().expect("events 数组");
    assert_eq!(evs.len(), 1, "恰一条回滚事件：{v}");
    assert_eq!(evs[0]["kind"], serde_json::json!("memories.rolled_back"));
    assert_eq!(evs[0]["actor"], serde_json::json!("human:reviewer"));
    assert_eq!(evs[0]["payload"], full, "审计页给全量 payload");
    assert!(
        v["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|k| k == "memories.rolled_back"),
        "审计白名单回显含回滚 kind：{}",
        v["kinds"]
    );

    // 事件路由：出回滚 kind；payload 只剩 memory_id
    let v = json_body(get(&app, "/api/events").await).await;
    let ev = v["events"]
        .as_array()
        .expect("events 数组")
        .iter()
        .find(|e| e["kind"] == "memories.rolled_back")
        .expect("事件路由出回滚事件");
    assert_eq!(
        ev["payload"],
        serde_json::json!({ "memory_id": id }),
        "路由面只出 id 键——版本号与状态不出"
    );

    // 种类目录：memories 域 + 两语标题
    let v = json_body(get(&app, "/api/events/kinds").await).await;
    let k = v["kinds"]
        .as_array()
        .expect("kinds 数组")
        .iter()
        .find(|k| k["kind"] == "memories.rolled_back")
        .expect("目录含回滚 kind");
    assert_eq!(k["domain"], serde_json::json!("memories"));
    assert_eq!(k["zh"], serde_json::json!("记忆已回滚"));
    assert_eq!(k["en"], serde_json::json!("Memory rolled back"));
}
```

**`crates/lingtai-server/tests/webhooks.rs:756–820`（代码尖端 `0c885423`，逐字）**

```rust
/// 回滚落的 `memories.rolled_back` 事件经 `memories.*` 通配订阅
/// 投递——信封 kind 与 payload 四键都是原始值（不做 `/api/events` 的 id 键
/// 投影）。行与归档都在建订阅之前：投递面只该收到回滚这一条。
#[tokio::test]
async fn rollback_event_is_delivered_with_full_payload() {
    use lingtai_types::model::{MemoryStatus, MemoryType, NewMemory};

    let dir = DataDir::new();
    let (app, st, lt) = replay_app(dir.path());
    let m = lt
        .add(NewMemory {
            type_: MemoryType::Semantic,
            scope: "personal:default".into(),
            title: None,
            body: "回滚经订阅投递的夹具正文，长度足够".into(),
            confidence: 0.5,
            status: MemoryStatus::Active,
            tags: vec![],
            sources: vec![],
            expires_at: None,
            trigger_at: None,
            fired_at: None,
            occurred_at: None,
            pinned: None,
        })
        .await
        .unwrap();
    lt.set_status(&m.id, MemoryStatus::Archived, "human:alice", "人工归档")
        .await
        .unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    create_sub(&app, &server.uri()).await;

    lt.rollback(&m.id, 1, "human:bob").await.unwrap();
    let client = no_proxy_client();
    tick(&st, &client, &replay_cfg(), 1000).await.unwrap();

    let reqs = server.received_requests().await.unwrap();
    assert_eq!(reqs.len(), 1, "订阅之后的回滚事件恰一条");
    let body: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
    assert_eq!(body["kind"], serde_json::json!("memories.rolled_back"));
    assert_eq!(body["actor"], serde_json::json!("human:bob"));
    assert_eq!(
        body["payload"],
        serde_json::json!({
            "memory_id": m.id,
            "version_no": 1,
            "from_status": "archived",
            "to_status": "active",
        }),
        "接收方拿到原始 payload（四键）"
    );
    assert_eq!(
        reqs[0]
            .headers
            .get("x-lingtai-event")
            .map(|v| v.to_str().unwrap()),
        Some("memories.rolled_back"),
        "事件头是回滚 kind"
    );
}
```

- [ ] **Step 6: 跑绿**（最终形态上的读数；PG 臂矩阵要带 PG 环境——`set -a; source <本机不入库的 pg.env>; set +a`）

```bash
cd /private/tmp/lt-n14-wt && CARGO_TARGET_DIR=/private/tmp/lt-n14-target cargo test -q --no-fail-fast -p lingtai-memory --test rollback_audit && CARGO_TARGET_DIR=/private/tmp/lt-n14-target cargo test -q --no-fail-fast -p lingtai-memory --test pg_facade rollback_event_shape
cd /private/tmp/lt-n14-wt && CARGO_TARGET_DIR=/private/tmp/lt-n14-target cargo test -q --no-fail-fast -p lingtai-server --test event_kinds --test audit --test serve --test static_ui --test webhooks && CARGO_TARGET_DIR=/private/tmp/lt-n14-target cargo test -q --no-fail-fast -p lingtai-mcp --lib
```
Expected: 领域层 3 passed；双后端矩阵 1 passed（SQLite 与 PG 两臂，无 skip-warn）；server 侧依次 2 passed、1 passed、105 passed、44 passed、11 passed（`event_kinds` / `audit` / `serve` / `static_ui` / `webhooks`）；MCP 单元 70 passed。

- [ ] **Step 7: fmt + clippy**

```bash
cd /private/tmp/lt-n14-wt && cargo fmt --all -- --check && CARGO_TARGET_DIR=/private/tmp/lt-n14-target cargo clippy --workspace --all-targets -- -D warnings
```
Expected: fmt 无输出；clippy Finished `dev` profile [unoptimized + debuginfo] target(s) in 8.10s、无 warning。

- [ ] **Step 8: Commit**（`feat: 批 N 十四级服务端——回滚落审计事件` 是 `f6bebd2f`〔含 `audit_event` 的告警文案泛化〕；静态守卫与事件路由注释、三处测试注释的计数措辞随动是 `95ed51b4`；`rollback` 的 rustdoc 压回三行是 `0a5b6e63`〔任务审查修复〕；终审补的两条用例〔去激活方向、双后端矩阵〕、门面 rustdoc、MCP rustdoc 与两处测试说明去批次号在 `0c885423`）

```bash
git -C /private/tmp/lt-n14-wt add crates/lingtai-memory crates/lingtai-server/src crates/lingtai-server/tests crates/lingtai-mcp
git -C /private/tmp/lt-n14-wt commit -m "feat: 批 N 十四级服务端——回滚落审计事件"
```


### Task 2: 浏览器级套件（测试先行）

**Files:**
- Modify: `scripts/ui-verify/suite-console.cjs`（末尾新增「审计摘要的回滚分支」段）
- Modify: `crates/lingtai-server/tests/static_ui.rs`（守卫 `audit_rollback_brief_follows_the_rolled_back_kind`）

**Interfaces:**
- Consumes: Task 1 的事件（夹具经 REST 建行 → active → archived → `rollback/2`，再从 `GET /api/audit?kind=memories.rolled_back` 取回那条事件的 id）；审计页 DOM 契约：`#toolbar select[name="kind"]`、`#toolbar button[type="submit"]`、`tr[data-x="<事件 id>"]`（类型列第 2 格的 `span`、摘要列第 4 格与其中 `code` 的文本）；语言切换 cookie `lt-lang`（筛选状态不进 URL——切语言后重新选类型、查询）
- Produces: 控制台套件 164 条断言（基线 158；本批净增 6——新段 5 条断言调用 + 新开页面自带的 1 条「控制台无报错 / 无 4xx-5xx」）；页面套件 197 条不变

- [ ] **Step 1: 控制台套件——审计摘要的回滚分支段**（等待都是软等待——条件不成立落在断言上，不让套件异常中止；防御断言用 route 改写审计应答喂入 `from_status = "constructor"`）

**`scripts/ui-verify/suite-console.cjs:2276–2354`（代码尖端 `0c885423`，逐字）**

```javascript
  // ---- 审计摘要的回滚分支：回滚落的 memories.rolled_back 在审计页有本地化标题，
  // 摘要是记忆的短 id 加回滚到的版本号与状态变化（两语）；状态名认不得的线值
  // 回落原样（不落原型链） ----
  {
    const title = "审计摘要 · 回滚";
    const r = await api("/api/memories", {
      method: "POST",
      body: JSON.stringify({ type: "semantic", title, body: `${title} 的正文，用于浏览器级验证。`, scope: "team:demo" }),
    });
    if (r.status >= 300) throw new Error("seed failed " + r.status + " " + r.text);
    const rid = r.json.id;
    // → active → archived（v1 = 建行时的 pending 行，v2 = 归档前的 active 快照）→ 回滚 /2
    // 恢复：恰一条回滚事件
    for (const [st, body] of [["active", {}], ["archived", { reason: "人工归档，用于浏览器级验证" }]]) {
      const x = await api(`/api/memories/${rid}/status`, { method: "POST", body: JSON.stringify({ status: st, ...body }) });
      if (x.status >= 300) throw new Error("status seed failed " + x.status + " " + x.text);
    }
    const rb = await api(`/api/memories/${rid}/rollback/2`, { method: "POST" });
    if (rb.status >= 300) throw new Error("rollback seed failed " + rb.status + " " + rb.text);
    const audit = (await api("/api/audit?kind=memories.rolled_back&limit=200")).json;
    const ev = (audit.events ?? []).find((e) => e.payload?.memory_id === rid);
    if (!ev) throw new Error("rolled_back event missing " + JSON.stringify(audit).slice(0, 300));

    const page = await openApp("console-audit-rollback", "/app/audit", "#toolbar");
    const eventually = (fn, arg, ms = 10000) =>
      page.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
    const short = rid.slice(0, 12);
    // 选类型、查询、读那一行：类型列（第 2 列）与摘要列（第 4 列）的文本与短 id
    const queryAndRead = async () => {
      await page.selectOption('#toolbar select[name="kind"]', "memories.rolled_back");
      await page.click('#toolbar button[type="submit"]');
      const shown = await eventually((id) => !!document.querySelector(`tr[data-x="${id}"]`), ev.id);
      const row = await page.evaluate((x) => {
        const tr = document.querySelector(`tr[data-x="${x}"]`);
        if (!tr) return { row: false };
        return {
          row: true,
          kind: (tr.querySelector("td:nth-child(2) span")?.textContent ?? "").trim(),
          brief: (tr.querySelector("td:nth-child(4)")?.textContent ?? "").trim(),
          code: [...tr.querySelectorAll("td:nth-child(4) code")].map((c) => c.textContent.trim()),
        };
      }, ev.id);
      return { shown, ...row };
    };
    const zh = await queryAndRead();
    check("审计摘要：回滚事件的类型列是「记忆已回滚」",
      zh.shown && zh.kind === "记忆已回滚", JSON.stringify(zh));
    check("审计摘要：回滚事件的摘要以记忆的短 id 开头、点名回滚到的版本号与「禁用 → 启用」",
      zh.shown && zh.code.join() === short && zh.brief === `${short} 回滚到第 2 版：禁用 → 启用`, JSON.stringify(zh));
    // 英文：切语言 cookie 后重开页面（筛选状态不进 URL——重新选类型、查询）
    await page.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
    await page.reload();
    await page.waitForSelector("#toolbar");
    const en = await queryAndRead();
    check("审计摘要（en）：回滚事件的类型列是「Memory rolled back」",
      en.shown && en.kind === "Memory rolled back", JSON.stringify(en));
    check("审计摘要（en）：摘要以短 id 开头、点名版本号与「Archived → Active」",
      en.shown && en.code.join() === short && en.brief === `${short} Rolled back to v2: Archived → Active`, JSON.stringify(en));
    // 防御：状态名认不得的线值回落原样——把审计应答里的 from_status 改写成原型链上的
    // 键 constructor 再查；对照是上面同一条事件的真实线值 Archived（对象查表会把这种
    // 键取成函数、摘要里露出函数源码）
    await page.route(/\/api\/audit\?/, async (route) => {
      const resp = await route.fetch();
      const body = await resp.json();
      for (const e of body.events ?? []) {
        if (e.payload && e.payload.memory_id === rid) e.payload.from_status = "constructor";
      }
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    });
    await page.click('#toolbar button[type="submit"]');
    const oddShown = await eventually((id) => {
      const td = document.querySelector(`tr[data-x="${id}"] td:nth-child(4)`);
      return !!td && (td.textContent ?? "").includes("constructor") && !(td.textContent ?? "").includes("function");
    }, ev.id);
    const odd = await page.evaluate((x) => (document.querySelector(`tr[data-x="${x}"] td:nth-child(4)`)?.textContent ?? "").trim(), ev.id);
    check("审计摘要：状态名认不得的线值回落原样——改写成 constructor 的 from_status 显示线值本身，不出函数源码",
      oddShown && odd === `${short} Rolled back to v2: constructor → Active`, odd);
    await page.context().close();
  }
```

- [ ] **Step 2: 在未改的前端上跑红**（Task 1 已改；`--bin` 指向本批缓存的二进制）

```bash
cd /private/tmp/lt-n14-wt && scripts/ui-verify.sh --form dev --suite console --bin /private/tmp/lt-n14-target/debug/lingtai
```
Expected: 161 / 163 passed、rc=1（`ui-console-red-1.out`）——「审计摘要：回滚事件的摘要点名回滚到的版本号与「禁用 → 启用」」与「审计摘要（en）：摘要点名版本号与「Archived → Active」」两条摘要断言红在通用 JSON 截断上（读数里摘要列是 `{"from_status":"archived","memory_id":"01mad…`）；两条类型列断言在旧前端上绿（类型标题由 `/api/events/kinds` 目录驱动、不依赖前端改动，判别力由服务端变异 `S-M9` / `S-M15` 给）。

- [ ] **Step 3: 静态守卫**（写在实现之后——随控制者自查一笔；红证据不计，判别力由变异 `S-M12` / `F-M8` 给）

**`crates/lingtai-server/tests/static_ui.rs:2157–2198`（代码尖端 `0c885423`，逐字）**

```rust
/// 审计页回滚摘要的前后端线值同源：前端判回滚事件的 kind 线值须与
/// `lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK` 逐字一致；摘要走共享的
/// 状态名映射、文案键两表都在；详情页与审核页不再各留一份状态名映射。
#[test]
fn audit_rollback_brief_follows_the_rolled_back_kind() {
    let audit = std::fs::read_to_string("static/js/audit.js").expect("audit.js readable");
    let marker = "const ROLLBACK_KIND = ";
    let at = audit
        .find(marker)
        .unwrap_or_else(|| panic!("audit.js 缺 {marker:?}"));
    let rest = &audit[at..];
    let start = rest.find('"').expect("标记后应有双引号串") + 1;
    let front = &rest[start..start + rest[start..].find('"').expect("串未闭合")];
    assert_eq!(
        front,
        lingtai_memory::events::EVENT_MEMORIES_ROLLED_BACK,
        "前端判回滚事件的 kind 线值须与事件常量逐字一致"
    );
    assert_eq!(
        front, "memories.rolled_back",
        "落库的事件线值——改值即审计页摘要落回通用截断、订阅方按旧值收不到"
    );
    assert!(
        audit.contains("t(\"audit.brief.rollback\", {")
            && audit.contains("statusName(p.from_status)")
            && audit.contains("statusName(p.to_status)"),
        "回滚摘要应取文案键 audit.brief.rollback，状态名走共享映射：{audit}"
    );
    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert_eq!(
        i18n.matches("\"audit.brief.rollback\":").count(),
        2,
        "文案键 audit.brief.rollback 两表各一条"
    );
    for f in ["static/js/memory-detail.js", "static/js/review.js"] {
        let s = std::fs::read_to_string(f).unwrap_or_else(|e| panic!("{f} readable: {e}"));
        assert!(
            !s.contains("const STATUS_NAME"),
            "{f} 不再各留一份状态名映射（用 common.js 的 statusName）"
        );
    }
}
```

- [ ] **Step 4: Commit**（`test: 批 N 十四级浏览器级断言——审计页回滚摘要的两语四条` 是 `b0505f1a`；守卫是 `95ed51b4`；终审修复改了四条断言的名字与期望〔摘要以短 id 开头〕并加防御断言，在 `0c885423`）

```bash
git -C /private/tmp/lt-n14-wt add scripts/ui-verify/suite-console.cjs crates/lingtai-server/tests/static_ui.rs
git -C /private/tmp/lt-n14-wt commit -m "test: 批 N 十四级浏览器级断言——审计页回滚摘要的两语四条"
```


### Task 3: 前端实现——共享状态名、审计页摘要、文案键两语

**Files:**
- Modify: `crates/lingtai-server/static/js/common.js`（`statusName()`）、`crates/lingtai-server/static/js/memory-detail.js` 与 `crates/lingtai-server/static/js/review.js`（改用共享映射——各删一份 `STATUS_NAME`）
- Modify: `crates/lingtai-server/static/js/audit.js`（文件头注释、import、`briefOf` 的回滚分支与模块级 `short`）
- Modify: `crates/lingtai-server/static/js/i18n.js`（`audit.brief.rollback` 两语各一条）

**Interfaces:**
- Produces: `statusName(status)`（`crates/lingtai-server/static/js/common.js` 导出；纯文本：启用 / 待审 / 矛盾 / 禁用——认不得的值回落线值、缺值回落空串；返回值由调用方决定转不转义）
- Consumes: Task 1 的 kind 线值（`ROLLBACK_KIND` 与事件常量同值，Task 2 Step 3 的守卫钉住）；事件 payload 的 `memory_id` / `version_no` / `from_status` / `to_status`
- Consumes: Task 2 的断言名与期望文案（`t()` 的插值不转义——短 id 不走插值，模板整体 `esc` 一次）

- [ ] **Step 1: 实现——`common.js` 的 `statusName()`**（用 `switch` 而不是对象查表：对象查表对 `constructor` 一类原型链上的键取到的是函数，不回落）

**`crates/lingtai-server/static/js/common.js:609–620`（代码尖端 `0c885423`，逐字）**

```javascript
/* ---------- 记忆状态名（纯文本）：详情页 / 审核页 / 审计页共用 ---------- */
// 认不得的状态值回落线值（线值是服务端枚举，审计摘要里原样可见）；用 switch
// 而不是对象查表——对象查表对 constructor 一类原型链上的键取到的是函数，不回落
export function statusName(status) {
  switch (status) {
    case "active": return t("mem.status.active");
    case "pending": return t("mem.status.pending");
    case "conflict": return t("mem.status.conflict");
    case "archived": return t("mem.status.archived");
    default: return String(status ?? "");
  }
}
```

- [ ] **Step 2: 实现——`audit.js`**（文件头注释一行、import、`briefOf` 的回滚分支；应用摘要分支里的 `short` 提到模块级共用）

**`crates/lingtai-server/static/js/audit.js:3–4`（代码尖端 `0c885423`，逐字）**

```javascript
// 两个提案应用类型的摘要把治理位（目标置顶位、知情位）前置；回滚类型
// 显示回滚到的版本号与状态变化。
```

```
import { $, api, esc, init, relAt, actorTitle, kindGroups, kindTitle, loadKindCatalog, statusName } from "./common.js";
```

**`crates/lingtai-server/static/js/audit.js:36–60`（代码尖端 `0c885423`，逐字）**

```javascript
// 行摘要：两个应用类型前置治理位——目标置顶位、知情位（带键的批准 → 知情确认；
// 没带键 → 无知情确认；载荷里没有这个键的存量事件不出），再是提案与目标的短
// id；回滚类型是记忆的短 id 加回滚到的版本与状态变化；其余类型照旧走通用
// 截断。返回 HTML（载荷里的值都经 esc）
const APPLIED_KINDS = new Set(["memory.edit_applied", "memory.deprecate_applied"]);
const ROLLBACK_KIND = "memories.rolled_back";
const short = (v) => `<code>${esc(String(v ?? "").slice(0, 12))}</code>`;
const briefOf = (e) => {
  const p = e.payload && typeof e.payload === "object" && !Array.isArray(e.payload) ? e.payload : {};
  // 回滚：「01abcdefghij 回滚到第 2 版：禁用 → 启用」；载荷缺版本号（不会出现的
  // 形态）出问号。短 id 不走文案插值——t() 的插值不转义
  if (e.kind === ROLLBACK_KIND) {
    return `${short(p.memory_id)} ${esc(t("audit.brief.rollback", {
      version: p.version_no ?? "?", from: statusName(p.from_status), to: statusName(p.to_status),
    }))}`;
  }
  if (!APPLIED_KINDS.has(e.kind)) return esc(brief(p));
  const bits = [];
  if (p.target_pinned === true) bits.push(`<span class="lt-tag gold">${t("audit.brief.pinned")}</span>`);
  const informed = p.expected_target_pinned;
  if (informed === true || informed === false) bits.push(`<span class="lt-tag green">${t("audit.brief.informed")}</span>`);
  else if (informed === null) bits.push(`<span class="lt-tag default">${t("audit.brief.uninformed")}</span>`);
  bits.push(t("audit.brief.applied", { proposal: short(p.proposal_id), target: short(p.target_id) }));
  return bits.join(" ");
};
```

- [ ] **Step 3: 实现——`memory-detail.js` 与 `review.js`**（各删一份局部 `STATUS_NAME`；`setStatus` 的回落分支改成先 `statusName` 再 `esc`）

```
import { $, api, esc, fmtAt, init, message, confirmAction, busy, modalForm, relAt, loadScopeNames, scopeHtml, actorTitle, isLiveProposal, proposalApproval, proposalTag, statusName, targetPinnedTag, PROPOSAL_APPLIED_REASON, proposalEndTag } from "./common.js";
import { $, api, esc, fmtAt, init, message, confirmAction, busy, loadScopeNames, scopeHtml, isLiveProposal, proposalApproval, proposalTag, pinnedTag, targetPinnedTag, statusName } from "./common.js";
```

**`crates/lingtai-server/static/js/memory-detail.js:347–354`（代码尖端 `0c885423`，逐字）**

```javascript
// 状态名插值（受控文案；快照缺 status 时回落空串。正文统一由 confirmAction
// 转义——这里再转一次会显示成实体原文）
const statusVars = (from, to, v) => ({
  status: statusName(from),
  from: statusName(from),
  to: statusName(to),
  v,
});
```

```
  }[status] ?? { title: t("mem.st.fallback.title"), body: t("mem.st.fallback.body", { status: esc(statusName(status)) }), okText: t("common.ok") };
    <span class="k" style="margin-left:12px">${t("rev.cmp.status")}</span><span>${esc(statusName(m.status))}</span></div>
```

- [ ] **Step 4: 实现——文案键两语**（中文字典去占位符后不得含 ASCII 字母——初版「回滚到 v{version}」被 `dict_does_not_mix_languages` 抓红，改成详情页恢复确认同款的「第 N 版」）

```
    "audit.brief.rollback": "回滚到第 {version} 版：{from} → {to}",
    "audit.brief.rollback": "Rolled back to v{version}: {from} → {to}",
```

- [ ] **Step 5: 跑绿**（源码树形态；读数是最终形态上的——含整分支终审修复；页面套件全绿也是 `statusName()` 提取的回归证据）

```bash
cd /private/tmp/lt-n14-wt && scripts/ui-verify.sh --form dev --suite console --bin /private/tmp/lt-n14-target/debug/lingtai && scripts/ui-verify.sh --form dev --suite pages --bin /private/tmp/lt-n14-target/debug/lingtai
```
Expected: 控制台套件 164 / 164（`ui-console-fix-2.out`）；页面套件 197 / 197（`ui-pages-fix-2.out`）；两次 rc=0。

- [ ] **Step 6: 静态守卫与 lint**

```bash
cd /private/tmp/lt-n14-wt && CARGO_TARGET_DIR=/private/tmp/lt-n14-target cargo test -q --no-fail-fast -p lingtai-server --test static_ui && cargo fmt --all -- --check
```
Expected: 44 passed（`static-ui-4.out`）；fmt 无输出。

- [ ] **Step 7: Commit**（`feat: 批 N 十四级前端——审计页的回滚摘要` 是 `6446982e`；终审修复——摘要以短 id 开头、`statusName()` 改 `switch` 与防御断言——在 `0c885423`）

```bash
git -C /private/tmp/lt-n14-wt add crates/lingtai-server/static scripts/ui-verify/suite-console.cjs
git -C /private/tmp/lt-n14-wt commit -m "feat: 批 N 十四级前端——审计页的回滚摘要"
```


### Task 4: 门与变异（读数由脚本从落盘文件读出；口径与逐条表见规格 §六）

- [ ] **Step 1: 变异核验**——29 条（前端 12、服务端 17）全部 killed，每条 killed 的杀点里都有它的目标断言（`mut_expect.py` 交叉断言；在代码尖端 `0c885423` 上从基线起跑——首轮的仪器故障、服务端批的重跑与定向复审之后补的两条取证变异见规格 §六）
- [ ] **Step 2: 浏览器级全套（两形态三套件，`--build`）**——841 / 841（253 秒；源码树形态·页面套件 197、源码树形态·OAuth 授权流套件 59、源码树形态·管理控制台套件 164、发布形态替身·沙箱自检 1、发布形态替身·页面套件 197、发布形态替身·OAuth 授权流套件 59、发布形态替身·管理控制台套件 164）。改过 `static/`，源码树形态与发布形态替身各跑一遍。
- [ ] **Step 3: 全量门**——ALL PASS，2525 / 0 / 102（533 秒；四段 513 + 19 + 0 + 1）；起跑瞬间宿主 load1 读数 6.09；测试目标数 101 → 102，较上一校准（2517）净增 8 例——lingtai-memory 新测试目标 `tests/rollback_audit.rs` 三例、`tests/pg_facade.rs` 的双后端矩阵用例 `rollback_event_shape_is_equivalent_across_backends`、lingtai-server 集成用例 `rollback_event_reaches_audit_events_route_and_kind_catalog` 与 `rollback_event_is_delivered_with_full_payload`、lingtai-mcp 单元用例 `rolled_back_is_supply_relevant_and_yields_its_memory_id`、`static_ui` 守卫 `audit_rollback_brief_follows_the_rolled_back_kind`。
- [ ] **Step 4: accept-m3**——ALL PASS；有一处按脚本设计的 SKIP——宿主无 pg_dump / pg_restore，PG 段的快照与灾备冒烟断言跳过（脚本启动时已核对 warn，不算失败；psql 由脚本自动落容器垫片）；其余全过——段 A（sqlite 核心链）、段 B（PG 核心链，独立库 `lingtai_accept_<pid>`、收尾已清）、段 C（两后端等价抽检：4 条逐字段一致、scope 集合与 transcript 通道 session_id 集合一致）。
- [ ] **Step 5: 审查链**——控制者自查（任务审查之前）读码补审计页回滚摘要的前后端 kind 线值同源守卫（`static_ui` 43 → 44），事件路由注释与三处测试注释里残留的「四类 / 四 kind」计数措辞随动 → `95ed51b4`；任务审查（sonnet，只读）Approved with comments（0 Critical / 0 Important / 3 Minor；另记两处规格措辞与实现的出入，随修复波次订正）→ `0a5b6e63`；整分支终审（opus，只读）Approved with comments（0 Critical / 1 Important〔存量缺口：采集面不校验事件 kind——不在本批修，记 §七 首位〕/ 15 Minor）→ `0c885423`；定向复审（opus，只读）Addressed with residuals——终审 16 条全部处置到位（ADDRESSED 13 / RECORDED 3 / NOT ADDRESSED 0 / DISAGREE 0），修复 diff 没有 Critical / Important，残留 8 条 Minor：六条是记档措辞与指针精度，走纯文档笔 → `71e5a3e2`；两条是变异判别力的落点（`S-M14` 的杀点不在终审点名的那条断言上、`S-M13` 的 `pgmem` 判据证不到 PG 臂），补 `S-M16` / `S-M17` 两条取证变异（见上）。源码零改动——三道门在 `71e5a3e2` 上读（代码同 `0c885423`）。


### Task 5: 文档

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（回滚路由行与「版本与回滚」段写明落 `memories.rolled_back`；审计白名单 67、事件路由七类、订阅通知五类；订正「回滚本身不落审计事件」一句）
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（状态事件段加回滚一句、归档行条目订正、订阅通道五类、已知边界加「事件 kind 的命名空间对采集面开放」一句）
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`（控制台套件清单句加回滚摘要；全量校准句）
- Modify: `docs/milestones.md`、`docs/milestones.zh-CN.md`（本批行）
- Modify: `docs/specs/README.md`（索引行状态）、`docs/specs/2026-12-22-rollback-audit-event.md`（§六 与状态头）
- Modify: `docs/superpowers/plans/2026-12-22-rollback-audit-event.md`（本文件——按盘上代码重生成的完整版）
- Modify: `CLAUDE.md`（关键结构决策里的回滚事件一句）

- [ ] **Step 1: 逐处对码后改写**（现文落笔前核过；文档普查不按列截断输出——截断会漏掉行尾匹配；读数不手抄）
- [ ] **Step 2: Commit**（`docs: 批 N 十四级文档（一）——api / architecture 两语随动` 是 `451b0c05`；里程碑两语行、测试文档两语、规格索引状态与 `CLAUDE.md` 一句是 `docs: 批 N 十四级文档（二）`；规格 §六 与本文件是 `docs: 批 N 十四级收口`〔后两笔的提交号写不进本文件——本文件在收口那一笔里生成〕）

```bash
git -C /private/tmp/lt-n14-wt add docs CLAUDE.md
git -C /private/tmp/lt-n14-wt commit -m "docs: 批 N 十四级文档——api / architecture / testing / milestones 两语随动、规格 §六 与索引"
```

## 自检（落笔时）

- 规格 §二 九条 ↔ 任务：第 1 条（新事件 kind）Task 1 Step 1 / Step 4；第 2 条（落点不变、静读取）Task 1 Step 3；第 3 条（payload 恰四键）Task 1 Step 3 与 Step 1 的用例；第 4 条（「恢复」不另开 kind）Task 1 Step 1 第一条用例（归档行恢复那一支）与 Task 2 Step 1；第 5 条（不补落 approved / invalidated）Task 1 Step 1 第三条用例与 Step 5 的矩阵用例；第 6 条（消费面随动）Task 1 Step 4；第 7 条（失败语义）Task 1 Step 3；第 8 条（前端）Task 3 Step 1–3 与 Task 2 Step 1 / Step 3；第 9 条（文案键两语）Task 3 Step 4。
- 规格 §四 验收七条 ↔ 任务：1 领域层 Task 1 Step 1 / Step 5；2 REST 面 Task 1 Step 5；3 Webhook Task 1 Step 5；4 MCP Task 1 Step 5；5 前端 Task 2 Step 1；6 变异 Task 4 Step 1；7 门 Task 4 Step 2–4。
- 占位扫描：本文件的代码块都是从代码尖端 `0c885423` 按标记逐字抽取的（28 个片段，行号与首尾行由生成器断言）；读数都从落盘文件读出。
- 接口一致：`ROLLBACK_KIND`（audit.js）== `EVENT_MEMORIES_ROLLED_BACK`（events.rs），由 `audit_rollback_brief_follows_the_rolled_back_kind` 钉住；`statusName()` 的三处调用（audit.js / memory-detail.js / review.js）都从 `common.js` import，前两个存量文件不再各留 `STATUS_NAME`；`briefOf(e)` 的调用点没有变；变异清单 29 条与预期表逐条一致（`mut_expect.py` 断言；定向复审之后补的 `S-M16` / `S-M17` 在同一代码尖端上补跑、判决累计）。
- 如实记档：第三条领域层用例、双后端矩阵用例、静态守卫与防御断言写在实现之后，没有落盘的红证据——判别力分别由变异 `S-M13`、`S-M17`（只动 PG 侧的一条，杀在矩阵用例的 PG 臂；`S-M13` 的 `pgmem` 判据红在 SQLite 臂）、`S-M12` / `F-M8`、`F-M9` / `F-M10` 给（规格 §六）。
