# 判权先于副作用的收尾 + recency 卫生 实施计划（批 N 八级）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把批 N 六级留下的「先取行、后判权」欠账收掉（MCP 工具层五处、REST 三条写面），并把四类「不是用户访问、却算了一次访问」的维护性读改成静默读（重嵌含回填、审阅队列快照、dream 横向对账的近邻回表、图谱命中的溯源回表）。

**Architecture:** `MemoryBackend` 加静默读口 `get_quiet`（直连走存储层 `get_memory_quiet`，网关委托 `get`）；工具层与 REST 写面统一成「静默读 → 判权 → 响读 → 按现 scope 复判」——有权限的请求照旧触一次 recency，被拒的请求一次都不触；四个维护性读口换成 `get_memory_quiet`。wire 零变化。

**Tech Stack:** Rust 2024（axum / rmcp / async-trait），SQLite 与 PG 双后端（wiremock 桩 embedder、`lingtai_store::test_support::harness`）。

**Spec:** `docs/specs/2026-12-19-authz-before-side-effects.md`

## Global Constraints

- 行号取自基线 main `9b9309e1`，落笔前逐一核过；对不上以盘面为准并在报告里点出。
- wire 零变化：不改路由、状态码、应答体、MCP 工具 schema 与工具描述字符串（`#[tool(description = …)]` 一字不动）、存储契约签名。
- 有权限的请求行为不变：判过的路径上必须保留那次响读（`memory_get`、`source_view` 的持有行与放行条目、`memory_edit` / `memory_deprecate` 的目标行、REST PATCH 与两条提案路由的目标行各触一次）；`reminder_ack` 两形态都不触。
- 被拒的请求不触任何行的 `last_accessed_at`——每个新用例都用静默读 `get_memory_quiet` 取 `last_accessed_at` 断言（助手自身不触）。
- 触存储语义的新用例按两后端矩阵写（memory crate 的用例走 `harness()`）；MCP / server / dream / graph 的用例沿各自既有夹具。
- `MemoryBackend` 新方法不写缺省实现（编译期强制两形态覆盖）。
- rustdoc ≤ 3 行（是什么 + 非显然为什么）；注释里不写批次名（要写时间就写日期）；不写里程碑编号。
- 生产文件 < 2000 行：`crates/lingtai-mcp/src/lib_tests.rs` 已 2032 行，新用例不进它。
- 测试测行为不测私有细节；依赖 id 先后的相邻落库隔 2ms。
- 提交信息用中文；每次提交后核对分支、父提交与 status。
- 跑 cargo 一律在批次工作树 `/private/tmp/lt-n8-wt`，带 `CARGO_TARGET_DIR=/private/tmp/lt-n8-target`；PG 臂由控制者带 DSN 复核（实现者本地没有 DSN，pg 臂 skip-warn 属正常）。

---

### Task 1: MCP 工具层——后端契约加静默读口，五处取行改「静默读 → 判权 → 响读」

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（`MemoryBackend::get_quiet` 声明，加在 `get` 之后；新私有函数 `needs_row_gate`；`ensure_identity_row`；`memory_get`；`source_view` 的下钻循环抽成 `touch_pointees`）
- Modify: `crates/lingtai-mcp/src/direct.rs`（`get_quiet` 实现；新助手 `gated_target`；`propose_edit_as` / `propose_deprecate_as` 的取行段换成一次调用）
- Modify: `crates/lingtai-mcp/src/rest.rs`（`get_quiet` 实现——委托 `get`）
- Test: `crates/lingtai-mcp/src/access_tests.rs`（8 条 → 11 条）、`crates/lingtai-mcp/tests/direct.rs`（49 条 → 50 条）、`crates/lingtai-mcp/tests/rest.rs`（48 条 → 49 条）

**Interfaces:**
- Consumes: 既有 `StoreBackend::get_memory_quiet(&self, id: &str) -> anyhow::Result<Option<Memory>>`；`to_dto`（`direct.rs` 既有）；`MemIdentity { user, is_super }`；`IdentityPart(pub Option<MemIdentity>)`；`authorize_row(guard, id, scope, needed)`；`ScopeGuard::is_privileged()`；`permitted_pointees(guard, entries) -> Result<Vec<String>, ErrorData>`；`has_drilldown_pointer`。
- Produces: `MemoryBackend::get_quiet(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>`（pub trait 方法，无缺省实现；两形态各一份实现）。

- [ ] **Step 1: 写红测**（两条单元 + 一条集成，都不引用新接口——改前是断言红，不是编译错）

`crates/lingtai-mcp/src/access_tests.rs` 文件末尾追加助手与两条用例：

```rust
/// 行的最近访问时刻（静默读，自身不触 recency）。
async fn last_accessed(lt: &Lingtai, id: &str) -> Option<String> {
    lt.store
        .get_memory_quiet(id)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at
}

/// `memory_get` 先判权后响读：普通用户读他人行被拒且不触该行 recency；读本人行
/// 照常返回并触（有读权的取行算一次访问）；超管读他人行照常并触（现状）；不在场
/// 回 null。
#[tokio::test]
async fn memory_get_authorizes_before_touching_recency() {
    let (srv, lt, _dir) = server().await;
    let bob = id("bob", false);
    let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。").await;
    let bob_mem = seed(&lt, "personal:bob", "bob 自己的记忆原文。").await;
    assert_eq!(
        last_accessed(&lt, &alice_mem.id).await,
        None,
        "夹具自证：起初未触 recency"
    );

    // 他人行：拒绝，且不触
    assert_denied(
        srv.memory_get(get(&alice_mem.id), bob.clone()).await,
        "读他人行",
        "reader",
    );
    assert_eq!(
        last_accessed(&lt, &alice_mem.id).await,
        None,
        "被拒的取行不触该行 last_accessed_at"
    );

    // 本人行：照常返回，触
    let got = srv
        .memory_get(get(&bob_mem.id), bob)
        .await
        .unwrap()
        .0
        .unwrap();
    assert_eq!(got.memory.id, bob_mem.id);
    assert!(
        last_accessed(&lt, &bob_mem.id).await.is_some(),
        "有读权的取行触 recency"
    );

    // 超管：现状自由，响读并触
    let root = id("root", true);
    let got = srv
        .memory_get(get(&alice_mem.id), root)
        .await
        .unwrap()
        .0
        .unwrap();
    assert_eq!(got.memory.id, alice_mem.id);
    assert!(
        last_accessed(&lt, &alice_mem.id).await.is_some(),
        "超管响读触 recency（现状）"
    );

    // 不在场：null
    let got = srv
        .memory_get(get("01NOSUCHMEMORY00000000"), id("bob", false))
        .await
        .unwrap()
        .0;
    assert!(got.is_none(), "不在场 → null");
}

/// 持有行预检先判权后取行：普通用户对他人行调 `memory_edit` / `memory_deprecate` /
/// `reminder_ack` / `source_view` 一律被拒，且不触该行 recency；对本人行——提案照常
/// 落、目标行触一次（有写权的编辑是对目标的一次访问，行为不变），`reminder_ack`
/// 不触（与 REST ack 同口径）。
#[tokio::test]
async fn holding_row_precheck_authorizes_before_touching_recency() {
    let (srv, lt, _dir) = server().await;
    let bob = id("bob", false);
    let alice_mem = seed(&lt, "personal:alice", "alice 的记忆原文。").await;
    assert_denied(
        srv.memory_edit(edit(&alice_mem.id), bob.clone()).await,
        "改他人行",
        "writer",
    );
    assert_denied(
        srv.memory_deprecate(deprecate(&alice_mem.id), bob.clone()).await,
        "废弃他人行",
        "writer",
    );
    assert_denied(
        srv.reminder_ack(ack(&alice_mem.id), bob.clone()).await,
        "确认他人提醒",
        "admin",
    );
    assert_denied(
        srv.source_view(
            Parameters(SourceViewParams {
                id: alice_mem.id.clone(),
            }),
            bob.clone(),
        )
        .await,
        "回溯他人行",
        "reader",
    );
    assert_eq!(
        last_accessed(&lt, &alice_mem.id).await,
        None,
        "四个工具被拒后持有行仍未触 last_accessed_at"
    );

    // 本人行：提案照常落（pending 提案行），目标行触一次
    let bob_mem = seed(&lt, "personal:bob", "bob 自己的记忆原文。").await;
    let prop = srv
        .memory_edit(edit(&bob_mem.id), bob.clone())
        .await
        .unwrap()
        .0;
    assert_eq!(prop.status, "pending", "本人行提案照常落");
    assert!(
        last_accessed(&lt, &bob_mem.id).await.is_some(),
        "有写权的提案请求触目标行一次（行为不变）"
    );

    // 本人已触发的提醒行：ack 照常，目标行不触
    let due = seed_due_fired(&lt, "personal:bob", "bob 的一条到期提醒。").await;
    let acked = srv.reminder_ack(ack(&due.id), bob).await.unwrap().0;
    assert_eq!(acked.acked, 1, "ack 照常");
    assert_eq!(
        last_accessed(&lt, &due.id).await,
        None,
        "reminder_ack 不触目标行（与 REST ack 同口径）"
    );
}
```

`crates/lingtai-mcp/tests/direct.rs` 文件末尾追加（`NewMemory` 文件里已经导入过——`:171` 有一行 `use lingtai_types::model::{MemoryStatus as St, MemoryType as Ty, NewMemory};`，不要再加，加了是 E0252）：

```rust
/// 直连形态的提案门序：静默读 → not found → owner 门 → 响读。被 owner 门拒的
/// 提案请求（操作者身份不是目标库的主人）不触目标行 recency；判过的请求照常落
/// 提案、目标行触一次（行为不变）。
#[tokio::test]
async fn propose_as_owner_gate_rejection_does_not_touch_target() {
    let dir = tempfile::tempdir().unwrap();
    let lt = Arc::new(Lingtai::open(dir.path()).unwrap());
    let b = DirectBackend::new(lt.clone(), "personal:default", "default", None);
    let active = |scope: &str, body: &str| NewMemory {
        scope: scope.to_string(),
        body: body.to_string(),
        status: MemoryStatus::Active,
        ..Default::default()
    };
    let patch = || ProposalPatch {
        title: None,
        body: Some("改写后的正文。".into()),
        tags: None,
        confidence: None,
    };
    let target = lt
        .add(active("personal:alice", "alice 的一条现役记忆，正文长度足够。"))
        .await
        .unwrap();
    let err = b
        .propose_edit_as(&target.id, patch(), Some("bob"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("outside operator scope"), "{err:#}");
    let err = b
        .propose_deprecate_as(&target.id, "bob 的废弃理由。", Some("bob"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("outside operator scope"), "{err:#}");
    assert_eq!(
        lt.store
            .get_memory_quiet(&target.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "被 owner 门拒的提案请求不触目标行 last_accessed_at"
    );

    // 判过的请求：提案照常落（pending），目标行触一次——两条提案各用一行
    // （单开互斥：同一目标不能同时挂两条提案）
    let own_edit = lt
        .add(active("personal:bob", "bob 的一条现役记忆，正文长度足够。"))
        .await
        .unwrap();
    let prop = b
        .propose_edit_as(&own_edit.id, patch(), Some("bob"))
        .await
        .unwrap();
    assert_eq!(prop.status, "pending", "本人行提案照常落");
    assert!(
        lt.store
            .get_memory_quiet(&own_edit.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
            .is_some(),
        "有权限的提案请求触目标行一次（行为不变）"
    );
    let own_deprecate = lt
        .add(active("personal:bob", "bob 的另一条现役记忆，正文足够。"))
        .await
        .unwrap();
    let prop = b
        .propose_deprecate_as(&own_deprecate.id, "bob 的废弃理由。", Some("bob"))
        .await
        .unwrap();
    assert_eq!(prop.status, "pending", "本人行废弃提案照常落");
}
```

- [ ] **Step 2: 跑红测**——改前是断言红

Run: `cargo test -p lingtai-mcp --lib -- access_tests::memory_get_authorizes_before_touching_recency access_tests::holding_row_precheck_authorizes_before_touching_recency`
Expected: 2 failed。红点：`memory_get…` 红在「被拒的取行不触该行 last_accessed_at」（`left: Some(...)` / `right: None`）；`holding_row…` 红在「四个工具被拒后持有行仍未触 last_accessed_at」。

Run: `cargo test -p lingtai-mcp --test direct -- propose_as_owner_gate_rejection_does_not_touch_target`
Expected: 1 failed，红在「被 owner 门拒的提案请求不触目标行 last_accessed_at」。

- [ ] **Step 3: 实现**

`crates/lingtai-mcp/src/lib.rs`：

(3a) `MemoryBackend` 的 `async fn get(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>;`（`:375`）之后加（无缺省实现）：

```rust
    /// 按 id 静默读（不触 `last_accessed_at`）——工具层授权探查专用：先静默读判权、
    /// 通过后才响读。直连形态走 `get_memory_quiet`，网关形态委托 [`Self::get`]
    /// （授权在 serve 的 REST 面）；行不在场 → `Ok(None)`。
    async fn get_quiet(&self, id: &str) -> anyhow::Result<Option<MemoryDto>>;
```

(3b) `ensure_identity_row`（`:699-715`，含 rustdoc）整个替换为下面两个函数（第二个是 `source_view` 下钻循环抽出来的助手，放同一处）：

```rust
    /// 目标/持有行的角色预检（行级门共用）：普通用户先经 backend 静默读取行、对行
    /// 所在 scope 判所需角色——被拒的请求不触该行 recency；判过的请求由后续操作
    /// 自己的取行触（`reminder_ack` 不触，与 REST ack 同口径）。超管与无身份直过。
    async fn ensure_identity_row(
        &self,
        guard: &ScopeGuard,
        id: &str,
        needed: Role,
    ) -> Result<(), ErrorData> {
        if guard.is_privileged() {
            return Ok(());
        }
        if let Some(row) = self.backend.get_quiet(id).await.map_err(err_data)? {
            authorize_row(guard, id, &row.scope, needed)?;
        }
        Ok(())
    }

    /// `source_view` 放行条目的下钻响读：只承担副作用（下钻算被指向行一次访问），
    /// 失败降级 warn、不炸已聚合成功的调用（检索命中回写同款）。
    async fn touch_pointees(&self, ids: &[String]) {
        for id in ids {
            if let Err(e) = self.backend.get(id).await {
                tracing::warn!(memory_id = %id, error = %format!("{e:#}"),
                    "source_view drill-down touch failed; response returned, pointed row left untouched");
            }
        }
    }
```

(3c) `impl MemServer` 的右花括号之后、`permitted_pointees` 的 rustdoc 之前加：

```rust
/// 工具层身份是否需要行级判权：非超管的会话身份；无身份（无鉴权的直连形态与
/// 网关形态）与超管不需要——授权门对它们恒放行，与 [`ScopeGuard::is_privileged`] 同源。
fn needs_row_gate(identity: &IdentityPart) -> bool {
    identity.0.as_ref().is_some_and(|m| !m.is_super)
}
```

(3d) `source_view` 里这段（`:974-980`）

```rust
            // 记忆指针族条目先全判读权、后逐行响读（防 sources 手工植入他人
            // 指针后经聚合下钻泄漏）：按条目自带的 scope 判——下钻算被指向行
            // 一次访问，被拒的请求不触任何被指向行
            for tid in permitted_pointees(&guard, &r.sources)? {
                self.backend.get(&tid).await.map_err(err_data)?;
            }
```

替换为：

```rust
            // 记忆指针族条目先全判读权、后逐行响读（防 sources 手工植入他人
            // 指针后经聚合下钻泄漏）：按条目自带的 scope 判——下钻算被指向行
            // 一次访问，被拒的请求不触任何被指向行；这一次读只承担副作用，
            // 失败降级 warn、不炸已聚合成功的调用
            let permitted = permitted_pointees(&guard, &r.sources)?;
            self.touch_pointees(&permitted).await;
```

(3e) `memory_get` 的函数体（`:918-930`，从 `let got = self.backend.get(&params.0.id)…` 到函数结尾）替换为：

```rust
        let MemoryGetParams { id } = params.0;
        // 行级读权门：非特权身份先静默读判权，通过后才响读（有读权的取行算一次
        // 访问——行为不变）；超管与无身份直接响读（现状）。行不在场 → Ok(None)
        // （授权门不改变 not-found 契约，也不为其取快照）。
        let guard = if needs_row_gate(&identity) {
            match self.backend.get_quiet(&id).await.map_err(err_data)? {
                None => return Ok(Json(None)),
                Some(row) => {
                    let guard = self.access(&identity).await?;
                    authorize_row(&guard, &id, &row.scope, Role::Reader)?;
                    Some(guard)
                }
            }
        } else {
            None
        };
        let got = self.backend.get(&id).await.map_err(err_data)?;
        // 静默读与响读之间行被迁 scope：按响读到的现 scope 复判
        if let (Some(guard), Some(memory)) = (&guard, &got) {
            authorize_row(guard, &id, &memory.scope, Role::Reader)?;
        }
        Ok(Json(got.map(|memory| MemoryGetResponse {
            sources_readable: has_drilldown_pointer(&memory.sources),
            memory,
        })))
```

`memory_get` 的 rustdoc 末行「持有行须有读权（行不在场回 null；rest 面由 serve reader ACL 承担）。」改成「持有行须有读权——先静默读判权、通过后才响读（行不在场回 null；rest 面由 serve reader ACL 承担）。」；`#[tool(description = …)]` 一字不动。

`crates/lingtai-mcp/src/direct.rs`：

(3f) `impl MemoryBackend for DirectBackend` 的 `get`（`:607-611`）之后加：

```rust
    async fn get_quiet(&self, id: &str) -> Result<Option<MemoryDto>> {
        Ok(self
            .lt
            .store
            .get_memory_quiet(id)
            .await?
            .as_ref()
            .map(to_dto))
    }
```

(3g) `propose_edit_as`（`:751-776`）与 `propose_deprecate_as`（`:778-799`）开头的取行段——两处逐字相同的这六行

```rust
        let target = self.lt.get(target_id).await?;
        let target =
            target.ok_or_else(|| CoreError::Invalid(format!("memory {target_id} not found")))?;
        self.ensure_operator_scope(target_id, &target.scope, operator)?;
```

都换成对新助手的一次调用：

```rust
        self.gated_target(target_id, operator).await?;
```

助手加在固有实现块 `impl DirectBackend` 里 `ensure_operator_scope` 之后（`:204` 之后，与 owner 门同块；`propose_edit` 一族在 `impl MemoryBackend for DirectBackend` 块里——放那儿会报「不是 trait 的成员」）：

```rust
    /// 提案族（edit / deprecate）的取目标门：静默读 → not found → owner 自查门 → 响读
    /// （有权限的提案请求触目标行一次，行为不变；目标在两次读之间被删，由门面自己的
    /// 静默读答 not found）——被 owner 门拒的请求不触目标行 recency。
    async fn gated_target(&self, target_id: &str, operator: Option<&str>) -> Result<()> {
        let target = self
            .lt
            .store
            .get_memory_quiet(target_id)
            .await?
            .ok_or_else(|| CoreError::Invalid(format!("memory {target_id} not found")))?;
        self.ensure_operator_scope(target_id, &target.scope, operator)?;
        let _ = self.lt.get(target_id).await?;
        Ok(())
    }
```

`propose_edit_as` 的 rustdoc 三行

```rust
    /// 身份感知 edit 提案：取目标 → not found → owner 自查门（`operator`
    /// 在场按会话身份判，缺省按配置 owner）→ 门面 reviewed 单点；actor
    /// 记 operator 或 "agent"。
```

改成：

```rust
    /// 身份感知 edit 提案：静默读 → not found → owner 自查门（`operator`
    /// 在场按会话身份判，缺省按配置 owner）→ 响读（[`Self::gated_target`]）
    /// → 门面 reviewed 单点；actor 记 operator 或 "agent"。
```

（`propose_deprecate_as` 的 rustdoc 写的是「门序与 operator 语义同 [`Self::propose_edit_as`]」，不用动。）

`crates/lingtai-mcp/src/rest.rs`：`impl MemoryBackend for RestBackend` 的 `get`（`:767-771`）之后加：

```rust
    async fn get_quiet(&self, id: &str) -> Result<Option<MemoryDto>> {
        // 网关形态的授权在 serve 的 REST 面（单条 GET 缺省分支先判权后响读），
        // 工具层对它没有身份——委托 get 即是「先判权」
        self.get(id).await
    }
```

- [ ] **Step 4: 随实现落的用例**（引用新接口，改前是编译错——所以不进红测步骤）

`crates/lingtai-mcp/src/access_tests.rs` 末尾追加：

```rust
/// `source_view` 放行后的下钻响读只承担副作用：读失败降级 warn、不炸调用——
/// 后端对被指向行答 500 时，下钻照常走完（打到了端点）且不上抛。
#[tokio::test]
async fn source_view_pointee_touch_failure_degrades_to_warn() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01POISONED0000000000000"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .expect(1)
        .mount(&server)
        .await;
    let srv = MemServer::new(
        Arc::new(RestBackend {
            base: reqwest::Url::parse(&server.uri()).unwrap(),
            auth_token: None,
            timeout: None,
        }),
        "personal:default",
    );
    srv.touch_pointees(&["01POISONED0000000000000".to_string()])
        .await;
    server.verify().await;
}
```

（`RestBackend` 是 crate 根的 `pub use`，`use super::*;` 已带进；`wiremock` 是既有 dev-dependency、`reqwest` 是既有 dependency。）

`crates/lingtai-mcp/tests/rest.rs` 在 `rest_backend_get_404_is_none` 之后追加：

```rust
/// 静默读口在网关形态委托单条 GET（授权在 serve 的 REST 面）：同一条请求、
/// 同样的 404 → None 约定。
#[tokio::test]
async fn rest_backend_get_quiet_relays_single_get() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01ARZQUIET000000000000"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(dto_json("01ARZQUIET000000000000")),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/memories/01NOPE2"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(serde_json::json!({"error": "memory 01NOPE2 not found"})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let b = RestBackend {
        base: reqwest::Url::parse(&server.uri()).unwrap(),
        auth_token: None,
        timeout: None,
    };
    assert_eq!(
        b.get_quiet("01ARZQUIET000000000000").await.unwrap().unwrap().id,
        "01ARZQUIET000000000000"
    );
    assert!(b.get_quiet("01NOPE2").await.unwrap().is_none());
    server.verify().await;
}
```

- [ ] **Step 5: 转绿**

Run: `cargo test -p lingtai-mcp`
Expected: 全绿——lib：`access_tests::` 11 条（原 8 + 新 3）、`lib_tests::` 既有全绿；`tests/direct.rs` 50 条；`tests/rest.rs` 49 条。报告里写出改前 / 改后的真实命中数（`cargo test -p lingtai-mcp -- --list | grep -c ': test'`）。

- [ ] **Step 6: 格式与 lint**

Run: `cargo fmt --all && cargo clippy -p lingtai-mcp --all-targets -- -D warnings`
Expected: clippy 零告警；fmt 之后的形态即最终形态。

- [ ] **Step 7: 提交**（提交信息用中文，正文写清：契约加静默读口、五处改序、`reminder_ack` 两形态对齐、下钻读失败降级；wire 零变化）
---

### Task 2: REST 三条写面改序 + 审阅队列快照静默读

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs`（新助手 `row_for_write` / `write_not_found`；`patch_memory` / `edit_proposal` / `deprecate_proposal` 的取行段）
- Modify: `crates/lingtai-server/src/api/conflicts.rs`（`side_memory` 静默读 + 两处 rustdoc）
- Test: `crates/lingtai-server/tests/proposals.rs`（20 条 → 21 条）、`crates/lingtai-server/tests/conflicts.rs`（10 条 → 11 条）

**Interfaces:**
- Consumes: 既有 `ScopeGuard::denied(&scope, Role) -> Option<Denial>`、`Denial::rest() -> Response`、`guard_of(&st, auth) -> Result<ScopeGuard, Response>`、`error_response(anyhow::Error) -> Response`、`CoreError::NotFound`、`Lingtai::get`（响读）、`store.get_memory_quiet`。
- Produces: `memories.rs` 私有助手 `row_for_write(lt, guard, id) -> Result<Memory, Response>`。

- [ ] **Step 1: 写红测**

`crates/lingtai-server/tests/proposals.rs` 文件末尾追加（`NewMemory` / `MemoryStatus` / `Lingtai` / `StatusCode` / `last_accessed` 都已在文件里）：

```rust
/// 三条写面（PATCH / edit-proposal / deprecate-proposal）的取行序：静默读 → 缺 id
/// 404 → 判 Writer 403 → 通过后才响读。无写权的请求 403 且不触该行
/// `last_accessed_at`；有写权照常 200 并触；不在场 404。
#[tokio::test]
async fn write_faces_authorize_before_touching_recency() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let bob = create_user(&app, BOOTSTRAP, "bob").await;
    // 三条路由各用一行（单开互斥：同一目标不能同时挂两条提案）；经存储层
    // 直种：last_accessed_at 起初为空
    let seed = |body: &str| NewMemory {
        body: body.into(),
        status: MemoryStatus::Active,
        ..Default::default()
    };
    let t_patch = lt
        .store
        .add_memory(&seed("PATCH 的目标记忆，长度足够通过校验"))
        .await
        .unwrap()
        .id;
    let t_edit = lt
        .store
        .add_memory(&seed("编辑提案的目标记忆，长度足够通过校验"))
        .await
        .unwrap()
        .id;
    let t_deprecate = lt
        .store
        .add_memory(&seed("废弃提案的目标记忆，长度足够通过校验"))
        .await
        .unwrap()
        .id;
    let faces: [(&str, &str, String, &str); 3] = [
        (
            "PATCH",
            "PATCH",
            format!("/api/memories/{t_patch}"),
            r#"{"pinned":true}"#,
        ),
        (
            "edit-proposal",
            "POST",
            format!("/api/memories/{t_edit}/edit-proposal"),
            r#"{"body":"改写后的记忆正文"}"#,
        ),
        (
            "deprecate-proposal",
            "POST",
            format!("/api/memories/{t_deprecate}/deprecate-proposal"),
            r#"{"reason":"内容已过时"}"#,
        ),
    ];
    let targets = [
        ("PATCH", &t_patch),
        ("edit-proposal", &t_edit),
        ("deprecate-proposal", &t_deprecate),
    ];
    for (ctx, id) in &targets {
        assert_eq!(
            last_accessed(&lt, id).await,
            None,
            "夹具自证：{ctx} 的目标行起初未触 recency"
        );
    }

    // bob 对 personal:default 无写权：三条都是 403，且不触 recency
    for (ctx, method, uri, body) in &faces {
        let resp = bearer(&app, &bob, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{ctx}：无写权 → 403");
    }
    for (ctx, id) in &targets {
        assert_eq!(
            last_accessed(&lt, id).await,
            None,
            "{ctx}：被拒的请求不触该行 last_accessed_at"
        );
    }

    // 有写权（bootstrap）：三条都 200，各触一次
    for (ctx, method, uri, body) in &faces {
        let resp = bearer(&app, BOOTSTRAP, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::OK, "{ctx}：有写权 → 200");
    }
    for (ctx, id) in &targets {
        assert!(
            last_accessed(&lt, id).await.is_some(),
            "{ctx}：有写权的编辑触该行 recency"
        );
    }

    // 不在场：三条都 404
    for (ctx, method, uri, body) in [
        (
            "PATCH",
            "PATCH",
            "/api/memories/01NOSUCHMEMORY00000000",
            r#"{"pinned":true}"#,
        ),
        (
            "edit-proposal",
            "POST",
            "/api/memories/01NOSUCHMEMORY00000000/edit-proposal",
            r#"{"body":"改写后的记忆正文"}"#,
        ),
        (
            "deprecate-proposal",
            "POST",
            "/api/memories/01NOSUCHMEMORY00000000/deprecate-proposal",
            r#"{"reason":"内容已过时"}"#,
        ),
    ] {
        let resp = bearer(&app, BOOTSTRAP, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{ctx}：不在场 → 404");
    }
}
```

`crates/lingtai-server/tests/conflicts.rs` 文件末尾追加（`seed_pair` / `get` / `ids` / `create_user_token` / `common::authed_test_app` 都已在文件里）：

```rust
/// 审阅队列的侧记忆快照是维护性读：列一次队列不触两侧行的
/// `last_accessed_at`（快照照常在场）；随后的单条 GET 才触。
#[tokio::test]
async fn queue_snapshot_does_not_touch_side_recency() {
    let data = DataDir::new();
    let (app, lt) = common::authed_test_app(data.path(), BOOTSTRAP);
    let bob_tok = create_user_token(&app, BOOTSTRAP, "bob").await;
    let (cf, old_id, new_id) = seed_pair(&lt, "bob").await;

    let (status, body) = get(&app, "/api/conflicts", Some(&bob_tok)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(ids(&body), vec![cf.id.as_str()], "{body}");
    assert_eq!(body[0]["left_memory"]["id"], old_id.as_str(), "左快照在场");
    assert_eq!(body[0]["right_memory"]["id"], new_id.as_str(), "右快照在场");
    for (ctx, id) in [("左侧", &old_id), ("右侧", &new_id)] {
        assert_eq!(
            lt.store
                .get_memory_quiet(id)
                .await
                .unwrap()
                .unwrap()
                .last_accessed_at,
            None,
            "列队列不触{ctx}行 last_accessed_at"
        );
    }

    // 对照锚：随后的单条 GET 才触
    let (status, _) = get(
        &app,
        &format!("/api/memories/{old_id}"),
        Some(&bob_tok),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "bob 读本人行");
    assert!(
        lt.store
            .get_memory_quiet(&old_id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at
            .is_some(),
        "单条 GET 触 recency（对照锚）"
    );
}
```

- [ ] **Step 2: 跑红测**——改前是断言红

Run: `cargo test -p lingtai-server --test proposals -- write_faces_authorize_before_touching_recency`
Expected: 1 failed，红在「PATCH：被拒的请求不触该行 last_accessed_at」。

Run: `cargo test -p lingtai-server --test conflicts -- queue_snapshot_does_not_touch_side_recency`
Expected: 1 failed，红在「列队列不触左侧行 last_accessed_at」。

- [ ] **Step 3: 实现**

`crates/lingtai-server/src/api/memories.rs`：

(3a) 头部 `use lingtai_mcp::{MemoryAddRequest, MemoryDto, SessionCaptureEvent, capture_event};` 之后加一行 `use lingtai_memory::Lingtai;`；文件底部测试模块里原有的同一行 `use lingtai_memory::Lingtai;`（`:1596`）删掉（模块有 `use super::*;`，顶层导入已可见）。

(3b) `memory_not_found` 函数（`:53-59`）之后加两个助手：

```rust
/// 三条写面（PATCH / edit-proposal / deprecate-proposal）的取行门：静默读（缺 id
/// 404）→ 判 Writer（403）→ 通过后才响读（有写权的编辑触本行 recency 一次，行为
/// 不变）→ 按响读到的现 scope 复判。被拒的请求不触任何行的 `last_accessed_at`。
async fn row_for_write(lt: &Lingtai, guard: &ScopeGuard, id: &str) -> Result<Memory, Response> {
    let quiet = match lt.store.get_memory_quiet(id).await {
        Ok(Some(m)) => m,
        Ok(None) => return Err(write_not_found(id)),
        Err(e) => return Err(error_response(e)),
    };
    if let Some(d) = guard.denied(&quiet.scope, Role::Writer) {
        return Err(d.rest());
    }
    match lt.get(id).await {
        Ok(Some(m)) => {
            // 静默读与响读之间行被迁 scope：按响读到的现 scope 复判
            match guard.denied(&m.scope, Role::Writer) {
                Some(d) => Err(d.rest()),
                None => Ok(m),
            }
        }
        // 静默读与响读之间被并发删除：与不在场同答
        Ok(None) => Err(write_not_found(id)),
        Err(e) => Err(error_response(e)),
    }
}

/// 写面缺 id 的 404 应答（三条写面既有形态，正文 `memory {id}`）。
fn write_not_found(id: &str) -> Response {
    error_response(anyhow::Error::new(CoreError::NotFound(format!(
        "memory {id}"
    ))))
}
```

(3c) `patch_memory`（`:246-259`）这段

```rust
    // 先取旧值（缺 id 404 语义保持）→ 写门（403，按条目 scope 判 writer）
    // → 合并更新；merged 携带 get 时刻的 status（archived 守卫由 store 原子判）
    let old = match lt.get(&id).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_response(anyhow::Error::new(CoreError::NotFound(format!(
                "memory {id}"
            ))));
        }
        Err(e) => return error_response(e),
    };
    if let Some(d) = guard.denied(&old.scope, Role::Writer) {
        return d.rest();
    }
```

替换为：

```rust
    // 取行门（row_for_write：静默读 → 缺 id 404 → 写门 403 → 响读）→ 合并更新；
    // merged 携带 get 时刻的 status（archived 守卫由 store 原子判）
    let old = match row_for_write(&lt, &guard, &id).await {
        Ok(m) => m,
        Err(resp) => return resp,
    };
```

(3d) `edit_proposal`（`:345-358`）与 `deprecate_proposal`（`:428-441`）里逐字相同的这段（取行后只用了 scope）

```rust
    let old = match lt.get(&id).await {
        Ok(Some(m)) => m,
        Ok(None) => {
            return error_response(anyhow::Error::new(CoreError::NotFound(format!(
                "memory {id}"
            ))));
        }
        Err(e) => return error_response(e),
    };
    if let Some(d) = guard.denied(&old.scope, Role::Writer) {
        return d.rest();
    }
```

都替换为：

```rust
    if let Err(resp) = row_for_write(&lt, &guard, &id).await {
        return resp;
    }
```

`crates/lingtai-server/src/api/conflicts.rs`：

(3e) `side_memory`（`:54-64`，含 rustdoc）替换为：

```rust
/// 侧记忆快照（M107/R7-A——裁决去盲盒：`left_memory`/`right_memory`
/// additive 可空键 = 两侧记忆体 [`super::to_dto`] 投影；静默读——列队列
/// 不触两侧行 recency）。缺行/purged → `null`（前端显式呈现「已不在」）。
async fn side_memory(st: &AppState, id: &str) -> serde_json::Value {
    match st.lt.store.get_memory_quiet(id).await {
        Ok(Some(m)) => serde_json::to_value(super::to_dto(&m)).unwrap_or(serde_json::Value::Null),
        _ => serde_json::Value::Null,
    }
}
```

(3f) `conflict_row_dto` 的 rustdoc 首行「列表行投影（逐行附两侧快照——批量形态即逐 id `get_memory` 点查，」改成「列表行投影（逐行附两侧快照——批量形态即逐 id `get_memory_quiet` 静默」并在第二行行首的「limit ≤ 100 × 2 次本地点查量级可忽略」前补「点查，」（即整句变为「批量形态即逐 id `get_memory_quiet` 静默点查，limit ≤ 100 × 2 次本地点查量级可忽略；……」）。

- [ ] **Step 4: 转绿**

Run: `cargo test -p lingtai-server --test proposals --test conflicts`
Expected: 全绿——`proposals` 21 条、`conflicts` 11 条。

Run: `cargo test -p lingtai-server --lib`
Expected: 全绿（`memories.rs` 测试模块照常）。

- [ ] **Step 5: 格式与 lint**

Run: `cargo fmt --all && cargo clippy -p lingtai-server --all-targets -- -D warnings`
Expected: clippy 零告警。

- [ ] **Step 6: 提交**（提交信息用中文，正文写清：三条写面统一取行门、404 应答体沿用、审阅队列快照静默读；wire 零变化）

---

### Task 3: 重嵌取行改静默读

**Files:**
- Modify: `crates/lingtai-search/src/engine.rs`（`embed_memory` 的取行 + rustdoc）
- Test: `crates/lingtai-memory/tests/backfill_matrix.rs`（1 条 → 2 条，抽出共享夹具 `matrix_memory`）、`crates/lingtai-server/tests/serve.rs`（既有用例改名并改两处断言，条数不变 104）

**Interfaces:**
- Consumes: 既有 `MemoriesRef::get_memory_quiet`（`crates/lingtai-store/src/views.rs:133`）。
- Produces: 无新接口——`SearchEngine::embed_memory` 行为变化：取行不触 `last_accessed_at`。

- [ ] **Step 1: 写红测**

`crates/lingtai-memory/tests/backfill_matrix.rs`：

(1a) `old_model()` 之后加共享夹具，并把既有用例里的同名闭包换掉（避免两份逐字相同的构造）：

```rust
/// 矩阵用的一条 active semantic 记忆（标题与正文按序号各不相同）。
fn matrix_memory(i: usize) -> NewMemory {
    NewMemory {
        type_: MemoryType::Semantic,
        scope: "personal:hjx".into(),
        title: Some(format!("矩阵记忆{i}")),
        body: format!("矩阵正文编号 {i}，各不相同"),
        confidence: 0.9,
        status: MemoryStatus::Active,
        tags: vec![],
        sources: vec![],
        expires_at: None,
        trigger_at: None,
        fired_at: None,
        occurred_at: None,
        pinned: None,
    }
}
```

既有用例 `backfill_and_reembed_matrix_across_backends` 里 `let mem = |i: usize| NewMemory { … };`（`:67-81`）整段删除，`lt.add(mem(i)).await.unwrap();`（`:83`）改成 `lt.add(matrix_memory(i)).await.unwrap();`。

(1b) 文件末尾追加：

```rust
/// 重嵌是维护性读：写入面的内联重嵌（门面 `embed_memory`）、缺行回填、强制重嵌三条
/// 路取行都走静默读——配了 embedder 的部署里，被嵌过的行 `last_accessed_at` 仍为空
/// （访问信号只来自真实的检索命中与读取）；响读一次之后才有值（对照锚）。
#[tokio::test]
async fn embed_paths_leave_last_accessed_untouched_across_backends() {
    let h = harness().await;
    for (name, b) in &h.cases {
        let dir = tempfile::tempdir().unwrap();
        let lt = Lingtai::open_with_backend(dir.path(), Arc::clone(b))
            .await
            .unwrap();

        // 没配 embedder 时落两行（写路径不产生记忆向量——缺行由回填补）
        let first = [
            lt.add(matrix_memory(0)).await.unwrap(),
            lt.add(matrix_memory(1)).await.unwrap(),
        ];
        let server = old_model().await;
        lt.set_embedder(Some(embedder_for(&server.uri())));
        // 配了 embedder 之后落第三行并内联重嵌——MCP 直连 add / REST PATCH /
        // dream 各 pass 走的都是这个门面入口（`lt.add` 自己不嵌记忆）
        let third = lt.add(matrix_memory(2)).await.unwrap();
        lt.embed_memory(&third.id).await.unwrap();

        // 缺行回填补前两行
        let rep = lt.backfill_embeddings(1).await.unwrap();
        assert_eq!((rep.embedded, rep.errors), (2, 0), "[{name}] 回填两行");

        // 强制重嵌全库：游标续跑到尾（至多十步——游标不前进时由条数断言兜住）
        let mut cursor: Option<String> = None;
        let mut reembedded = 0;
        for _ in 0..10 {
            let step = lt.reembed_step(10, cursor.as_deref()).await.unwrap();
            assert_eq!(
                (step.report.errors, step.report.segment_errors),
                (0, 0),
                "[{name}]"
            );
            reembedded += step.report.embedded;
            match step.cursor {
                Some(c) => cursor = Some(c),
                None => break,
            }
        }
        assert_eq!(reembedded, 3, "[{name}] 全库重嵌三行");

        assert_eq!(
            lt.store.get_all_vectors().await.unwrap().len(),
            3,
            "[{name}] 三行都有向量"
        );
        for (ctx, id) in [
            ("内联重嵌", third.id.as_str()),
            ("回填", first[0].id.as_str()),
            ("回填", first[1].id.as_str()),
        ] {
            assert_eq!(
                lt.store
                    .get_memory_quiet(id)
                    .await
                    .unwrap()
                    .unwrap()
                    .last_accessed_at,
                None,
                "[{name}] {ctx}过的行不触 last_accessed_at"
            );
        }

        // 对照锚：响读一次之后才有值
        lt.get(&third.id).await.unwrap().expect("行在场");
        assert!(
            lt.store
                .get_memory_quiet(&third.id)
                .await
                .unwrap()
                .unwrap()
                .last_accessed_at
                .is_some(),
            "[{name}] 响读触 recency（对照锚）"
        );
    }
}
```

`crates/lingtai-server/tests/serve.rs`：既有用例（`:2922` 起，函数名在 `:2925`）五处改动——

(1c) rustdoc 与函数名

```rust
/// 判存探测不触 recency；配了 embedder 时只有重嵌的两臂（新建 / 更新）经
/// 响读刷新 last_accessed_at——内容相同与 stale 跳过两臂不重嵌、也不触。
#[tokio::test]
async fn upsert_by_source_touches_recency_only_where_it_reembeds() {
```

改成：

```rust
/// 判存探测与重嵌都不触 recency；配了 embedder 时重嵌的两臂（新建 / 更新）照常
/// 打嵌入端点，但行上 `last_accessed_at` 仍为空（重嵌是维护性读）——内容相同与
/// stale 跳过两臂不重嵌、也不触。
#[tokio::test]
async fn upsert_by_source_reembed_does_not_touch_recency() {
```

(1d) 更新臂

```rust
    // 更新臂：落库后重嵌，重嵌是一次响读——现状如实
```

改成 `// 更新臂：落库后重嵌（静默读，不触）`；其后

```rust
    assert!(
        last_accessed(&lt, &m.id).await.is_some(),
        "更新臂重嵌经响读，触该行 last_accessed_at"
    );
```

改成：

```rust
    assert_eq!(
        last_accessed(&lt, &m.id).await,
        None,
        "更新臂重嵌走静默读，不触该行 last_accessed_at"
    );
```

(1e) 新建臂

```rust
    // 新建臂同理：新行一落库就带上访问时刻
```

改成 `// 新建臂同理：新行一落库不带访问时刻`；其后

```rust
    assert!(
        last_accessed(&lt, v["id"].as_str().unwrap())
            .await
            .is_some(),
        "新建臂重嵌经响读"
    );
```

改成：

```rust
    assert_eq!(
        last_accessed(&lt, v["id"].as_str().unwrap()).await,
        None,
        "新建臂重嵌走静默读——新行不带访问时刻"
    );
```

（用例其余部分——含 `.expect(2)` 的嵌入端点桩与末尾的 `server.verify()`——不动：重嵌照常发生，只是取行不再触。）

- [ ] **Step 2: 跑红测**——改前是断言红

Run: `cargo test -p lingtai-memory --test backfill_matrix -- embed_paths_leave_last_accessed_untouched_across_backends`
Expected: 1 failed，红在「[sqlite] 内联重嵌过的行不触 last_accessed_at」（pg 臂无 DSN 时 skip-warn，由控制者复核）。

Run: `cargo test -p lingtai-server --test serve -- upsert_by_source_reembed_does_not_touch_recency`
Expected: 1 failed，红在「更新臂重嵌走静默读，不触该行 last_accessed_at」。

- [ ] **Step 3: 实现**

`crates/lingtai-search/src/engine.rs` 的 `embed_memory`（`:689-716`）：rustdoc 三行替换为

```rust
    /// 取 title+\n\n+body 嵌入并 [`StoreBackend::upsert_vector`]（取行走静默读——重嵌是
    /// 维护性读，不触 `last_accessed_at`）。embedder 为 `None` 时 `Ok(())` 空转；LLM
    /// 失败返回 `Err`（调用方 warn 降级，不阻断主路径——save 永不因嵌入失败而失败）。
```

取行的 `.get_memory(id)`（`:700`）改成 `.get_memory_quiet(id)`。

- [ ] **Step 4: 转绿**

Run: `cargo test -p lingtai-memory --test backfill_matrix && cargo test -p lingtai-server --test serve -- upsert_by_source`
Expected: 全绿。

- [ ] **Step 5: 格式与 lint**

Run: `cargo fmt --all && cargo clippy -p lingtai-search -p lingtai-memory -p lingtai-server --all-targets -- -D warnings`
Expected: clippy 零告警。

- [ ] **Step 6: 提交**（提交信息用中文，正文写清：重嵌取行改静默读、三条路的用例、既有 upsert 用例随行为改写）
---

### Task 4: dream 横向对账的近邻回表 + 图谱命中的溯源回表改静默读

**Files:**
- Modify: `crates/lingtai-dream/src/cross_check.rs`（`:279-282` 近邻取行）
- Modify: `crates/lingtai-graph/src/service.rs`（`:206-211` 溯源状态取行）
- Test: `crates/lingtai-dream/tests/cross_check.rs`（19 条 → 20 条）、`crates/lingtai-graph/tests/graph_hits.rs`（10 条 → 11 条）

**Interfaces:**
- Consumes: 既有 `StoreBackend::get_memory_quiet`。
- Produces: 无新接口——两处回表不再触 `last_accessed_at`，判定与动作不变。

- [ ] **Step 1: 写红测**

`crates/lingtai-dream/tests/cross_check.rs` 文件末尾追加（`knn_harness` / `active_memory` / `seed_vector` / `chat_returning` / `SCOPE` / `OWNER` / `Q` / `NEAR` 都已在文件里）：

```rust
/// 近邻回表是维护性读：横向对账取近邻全文走静默读——对账走到裁决（coexist、
/// 不动作）之后近邻行的 `last_accessed_at` 仍为空（访问信号只来自真实的检索命中
/// 与读取，不来自 dream 的后台对账）。
#[tokio::test]
async fn neighbor_fetch_does_not_touch_recency() {
    let dir = tempfile::tempdir().unwrap();
    let (lt, _embed_server) = knn_harness(dir.path(), Q).await;
    let old = active_memory(&lt, SCOPE, "选型", "本仓库统一用 pnpm 管理依赖。").await;
    seed_vector(&lt, &old.id, NEAR).await;
    let new = active_memory(&lt, SCOPE, "改选", "本仓库统一用 npm 管理依赖。").await;
    assert_eq!(
        lt.store
            .get_memory_quiet(&old.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "夹具自证：起初未触 recency"
    );

    let (_server, chat) = chat_returning(r#"{"verdict":"coexist","reason":"依据"}"#).await;
    let outcome = cross_check(&lt, &chat, &new, OWNER, false, true, &mut 0).await;
    assert_eq!(
        outcome,
        Outcome::Decided(Verdict::Coexist),
        "走到裁决 = 近邻已回表"
    );

    assert_eq!(
        lt.store
            .get_memory_quiet(&old.id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "对账取近邻全文不触该行 last_accessed_at"
    );
}
```

`crates/lingtai-graph/tests/graph_hits.rs`：在 `graph_hits_matching_linearization_and_status`（`:69-122`）之后追加（`sem` / `seed_two_node` / `SCOPE` 都已在文件里；`StoreBackend` trait 已 `use`）：

```rust
/// 溯源状态回表是维护性读：graph_hits 取溯源记忆的 status / 过期位走静默读——
/// 命中之后溯源行的 `last_accessed_at` 仍为空（一次检索对命中行的 recency 回写只有
/// 引擎的命中回写一处；图谱回表不另触）。
#[tokio::test]
async fn graph_hits_hydration_does_not_touch_recency() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("lingtai.db")).unwrap());
    let svc = GraphService::new(store.clone());
    let mem_id = seed_two_node(&*store).await;
    svc.set_entity_graph_query(true, 1);
    assert_eq!(
        store
            .get_memory_quiet(&mem_id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "夹具自证：起初未触 recency"
    );

    let hits = svc.search_graph_hits("PostgreSQL", SCOPE, 1).await.unwrap();
    assert_eq!(hits.len(), 1, "命中 = 溯源行已回表取状态");
    assert_eq!(hits[0].src_status, "active");

    assert_eq!(
        store
            .get_memory_quiet(&mem_id)
            .await
            .unwrap()
            .unwrap()
            .last_accessed_at,
        None,
        "图谱回表不触溯源行 last_accessed_at"
    );
}
```

- [ ] **Step 2: 跑红测**——改前是断言红

Run: `cargo test -p lingtai-dream --test cross_check -- neighbor_fetch_does_not_touch_recency`
Expected: 1 failed，红在「对账取近邻全文不触该行 last_accessed_at」。

Run: `cargo test -p lingtai-graph --test graph_hits -- graph_hits_hydration_does_not_touch_recency`
Expected: 1 failed，红在「图谱回表不触溯源行 last_accessed_at」。

- [ ] **Step 3: 实现**

`crates/lingtai-dream/src/cross_check.rs`（`:279-282`）

```rust
    // 命中行回表取全文（knn 只给 id/余弦分；行缺/状态漂移防御性丢弃）
    let mut neighbors: Vec<Memory> = Vec::with_capacity(hits.len());
    for (id, _) in &hits {
        match lt.store.get_memory(id).await {
```

改成：

```rust
    // 命中行回表取全文（knn 只给 id/余弦分；行缺/状态漂移防御性丢弃）；静默读
    // ——对账是维护性读，不触近邻行的 last_accessed_at
    let mut neighbors: Vec<Memory> = Vec::with_capacity(hits.len());
    for (id, _) in &hits {
        match lt.store.get_memory_quiet(id).await {
```

`crates/lingtai-graph/src/service.rs`（`:203-210`）

```rust
                } else {
                    let (s, exp) = self
                        .store
                        .memories()
                        .get_memory(&rel.source_memory_id)
                        .await?
```

改成：

```rust
                } else {
                    // 溯源状态回表是维护性读：静默读，不触溯源行的 last_accessed_at
                    let (s, exp) = self
                        .store
                        .memories()
                        .get_memory_quiet(&rel.source_memory_id)
                        .await?
```

- [ ] **Step 4: 转绿**

Run: `cargo test -p lingtai-dream --test cross_check && cargo test -p lingtai-graph`
Expected: 全绿——`cross_check` 20 条、`graph_hits` 测试二进制 11 条（+ graph crate 其余既有）。

- [ ] **Step 5: 格式与 lint**

Run: `cargo fmt --all && cargo clippy -p lingtai-dream -p lingtai-graph --all-targets -- -D warnings`
Expected: clippy 零告警。

- [ ] **Step 6: 提交**（提交信息用中文，正文写清：两处维护性回表改静默读、判定与动作不变）

---

### Task 5: 文档两语随动（控制者落笔，随整分支终审）

代码四个任务合入分支后由控制者改（文档改动是判断密集型的逐句改写，不另派实现者；终审时整分支一起审）：

- `docs/architecture.md` + `architecture.zh-CN.md`：recency 一节按规格 §二 的不变量重写「谁触 `last_accessed_at`」——三类触点（检索命中：引擎命中异步回写，REST `/api/search` 与 MCP 直连 `memory_search` 的逐命中回表与之重复写一次；有读权的单行读取；有写权的编辑取行）+ 其余一律静默的清单（status / ack / versions / rollback、重嵌、回填、审阅队列快照、横向对账近邻回表、图谱溯源回表）；安全一节补「被拒的请求不触任何行的 `last_accessed_at`」与工具层 / REST 写面的取行序；已知边界里「重嵌触 recency」「MCP 直连 reminder_ack 触 recency」两条改写，新增「检索回表与命中回写重复写一次」「新行不再自带出生加成」两条。
- `docs/api.md` + `api.zh-CN.md`：upsert-by-source 一条的「重嵌经响读触 last_accessed_at」改为不触；PATCH / edit-proposal / deprecate-proposal 三条补取行序一句（静默读 → 404 → 判 Writer → 响读）；`GET /api/conflicts` 的侧快照说明 `get_memory` → `get_memory_quiet`；MCP `memory_get` / `reminder_ack` / `source_view` 条目的 recency 说明随动。
- `docs/configuration.md` + 中文版：`search.recency_weight` 的信号说明补「只反映真实访问（检索命中、有权限的读取与编辑）；重嵌与回填不写」。
- `docs/milestones.md` + 中文版：批 N 八级新行（状态格收口时填）。
- `docs/testing.md` + 中文版：全量标准校准句 2479 → 2489（收口时填读数）与变异清单记档。
- 完成后跑 `git grep -n 'get_memory\b' -- docs/*.md` 复核：现行板块里对响读的描述只剩检索回表、单行读取、编辑取行三处语义。

---

## 变异核验清单（控制者在独立检出 + 独立缓存上跑；每条须有点名的用例打红）

| # | 变异 | 应打红的用例 |
|---|---|---|
| M1 | `lib.rs` `ensure_identity_row` 的 `get_quiet` 改回 `get` | `access_tests::holding_row_precheck_authorizes_before_touching_recency` |
| M2 | `lib.rs` `memory_get` 的行级门短路（`needs_row_gate` 恒 `false`） | `access_tests::memory_get_authorizes_before_touching_recency` |
| M3 | `lib.rs` `touch_pointees` 读失败不降级（`if let Err(e) = … { warn }` 改成 `.expect("touch")`） | `access_tests::source_view_pointee_touch_failure_degrades_to_warn` |
| M4 | `direct.rs` `gated_target` 改回先响读后 owner 门（`get_memory_quiet` 换 `get`，响读留在 owner 门之前） | `tests/direct.rs` `propose_as_owner_gate_rejection_does_not_touch_target` |
| M5 | `rest.rs` `get_quiet` 改成恒 `Ok(None)` | `tests/rest.rs` `rest_backend_get_quiet_relays_single_get` |
| M6 | `memories.rs` `row_for_write` 改回先响读后判（静默读换响读并删掉尾部响读） | `tests/proposals.rs` `write_faces_authorize_before_touching_recency` |
| M7 | `conflicts.rs` `side_memory` 改回 `get_memory` | `tests/conflicts.rs` `queue_snapshot_does_not_touch_side_recency` |
| M8 | `engine.rs` `embed_memory` 改回 `get_memory` | `tests/backfill_matrix.rs` `embed_paths_leave_last_accessed_untouched_across_backends`（sqlite 臂；PG 臂带 DSN）+ `tests/serve.rs` `upsert_by_source_reembed_does_not_touch_recency` |
| M9 | `cross_check.rs` 近邻回表改回 `get_memory` | `tests/cross_check.rs` `neighbor_fetch_does_not_touch_recency` |
| M10 | `graph/service.rs` 溯源回表改回 `get_memory` | `tests/graph_hits.rs` `graph_hits_hydration_does_not_touch_recency` |

`row_for_write` 与 `memory_get` 里「响读后按现 scope 复判」的窄窗没有确定性用例（与批 N 六级单条 GET 同款），不列变异，如实记档。

## 收尾（控制者）

- 尖端全量门：`CARGO_TARGET_DIR=/private/tmp/lt-n8-target LINGTAI_TEST_ALL_LOG=/tmp/lt-n8-ctrl/gate/test-all-<尖端>.raw scripts/test-all.sh`（source `/tmp/lt-n8-ctrl/pg.env`），预期 2489 / 0 / 99。
- ui-verify 与 accept-m3 不重跑（`static/`、Web 路由文件、`scripts/`、`integrations/` 零 diff）。
- 收口记档：规格头 / §六 / 规格索引 / 里程碑两语 / testing 两语校准句；账本副本同步主工作区。
- **停在合并确认点**：合并与推送都等用户令。
