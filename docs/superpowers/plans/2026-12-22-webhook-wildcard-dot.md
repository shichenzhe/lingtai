# 批 N 十七级：Webhook 通配订阅按点分界 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 Webhook 订阅的 `prefix.*` 通配在点分界上匹配——只命中以 `prefix.` 开头的 kind。

**Architecture:** 只改 `lingtai-server::webhook_sched::kind_matches` 一个纯函数（投递循环里唯一的 kind 过滤点）；单元用例锁判定、集成用例经真实调度器与 wiremock 假端点锁投递面；文档两语随动。订阅面校验、存储、REST wire、Web UI 都不动。

**Tech Stack:** Rust（edition 2024 / 1.91）、axum、wiremock。

**Spec:** `docs/specs/2026-12-22-webhook-wildcard-dot.md`

## Global Constraints

- 中文注释；rustdoc ≤3 行；不写里程碑编号考古注释。
- 不动 `static/`、订阅面校验（`validate_kinds`）、存储、REST wire；没有迁移、没有配置键。
- 既有口径不变：点后缀任意层数；空前缀 `.*` = 订阅全部非空 kind；精确条目与空清单不变；容未知 kind。
- 测行为不测私有细节；集成用例复用 `tests/webhooks.rs` 既有的回放夹具（`replay_app` / `create_sub` / `tick` 直调 / wiremock）。
- 门只在分支尖端跑一遍（`CARGO_TARGET_DIR=/private/tmp/lt-n17-target`，读数落 `/tmp/lt-n17-ctrl`）；合并后不重跑。

---

### Task 1: 匹配判定与用例（TDD）

**Files:**
- Modify: `crates/lingtai-server/src/webhook_sched.rs`（`kind_matches`、文件内单测、模块头一行）
- Test: `crates/lingtai-server/src/webhook_sched.rs`（单测，同一文件）、`crates/lingtai-server/tests/webhooks.rs`（集成）

**Interfaces:**
- Consumes: `WebhookRecord.kinds`（订阅原样落库的字符串数组）与 `Event.kind`
- Produces: `kind_matches(&[String], &str) -> bool`（签名不变；通配按点分界）

- [ ] **Step 1: 写失败的用例**

单元（接在 `kind_matches_empty_wildcard_and_exact` 之后）：

**`crates/lingtai-server/src/webhook_sched.rs`（提交 `9bab92e6`，逐字）**

```rust
    /// 通配按点分界：`prefix.*` 只吃以 `prefix.` 开头的 kind——前缀之后不是
    /// 点的不算同域（`memories.*` 不吃 `memories2.custom`），多层前缀同理；
    /// 空前缀（条目 `.*`）仍是订阅全部。
    #[test]
    fn kind_matches_wildcard_stops_at_the_dot_boundary() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert!(kind_matches(&s(&["memories.*"]), "memories.added"));
        assert!(
            !kind_matches(&s(&["memories.*"]), "memories2.custom"),
            "前缀之后不是点：不是同一个域"
        );
        assert!(kind_matches(&s(&["a.b.*"]), "a.b.c.d"));
        assert!(!kind_matches(&s(&["a.b.*"]), "a.bc.d"));
        assert!(kind_matches(&s(&[".*"]), "anything.kind"));
        assert!(!kind_matches(&s(&[".*"]), ""));
    }
```

集成（helper 接在 `received_ids` 之后；用例接在文件末尾的 `rollback_event_is_delivered_with_full_payload` 之后）：

**`crates/lingtai-server/tests/webhooks.rs`（提交 `9bab92e6`，逐字）**

```rust
/// 端点收到的 envelope kind 序列（按到达序）。
async fn received_kinds(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| {
            serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}
```

**`crates/lingtai-server/tests/webhooks.rs`（提交 `9bab92e6`，逐字）**

```rust
/// 通配订阅按点分界（spec 2026-12-22-webhook-wildcard-dot §二-1）：订阅 `memories.*`
/// 的端点只收 `memories.` 开头的 kind——经采集面落库的 `memories2.custom`（首段不在域表里，
/// 采集面照收）不再被字符串前缀带进来；被过滤的那条游标照推。
#[tokio::test]
async fn wildcard_subscription_stops_at_the_dot_boundary() {
    let dir = DataDir::new();
    let (app, st, lt) = replay_app(dir.path());
    let server = MockServer::start().await;
    let id = create_sub(&app, &server.uri()).await;

    let kept = append_history(&lt, 1).await; // memories.approved
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/capture",
        r#"{"kind":"memories2.custom","payload":{"n":1}}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::NO_CONTENT,
        "采集面照收首段不在域表里的自定义 kind"
    );

    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    tick(&st, &no_proxy_client(), &replay_cfg(), 1000)
        .await
        .unwrap();

    assert_eq!(
        received_kinds(&server).await,
        vec!["memories.approved".to_string()],
        "前缀之后不是点的 kind 不投给 memories.*"
    );
    assert!(
        cursor_of(&lt, &id).await > kept,
        "游标越过被过滤的那条（照推）"
    );
}
```

- [ ] **Step 2: 跑红**（修前实现 `6773a470` 上的读数）

Run（`CARGO_TARGET_DIR=/private/tmp/lt-n17-target`，在检出根目录）: `cargo test -q -p lingtai-server --lib kind_matches`

Expected: `test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 176 filtered out; finished in 0.00s`——`crates/lingtai-server/src/webhook_sched.rs:491:9`「前缀之后不是点：不是同一个域」

Run: `cargo test -q -p lingtai-server --test webhooks wildcard_subscription`

Expected: `test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 11 filtered out; finished in 0.73s`——`crates/lingtai-server/tests/webhooks.rs:871:5`「assertion `left == right` failed: 前缀之后不是点的 kind 不投给 memories.*」（left: ["memories.approved", "memories2.custom"] / right: ["memories.approved"]）

（仪器红，如实记：单测的第一次读数是编译红——断言消息误写成了 `kind_matches` 的第三个实参，`error[E0061]: this function takes 2 arguments but 3 arguments were supplied`，读数 `t1-red-unit-compile-error.raw`；挪回 `assert!` 之后重取的就是上面这一份。）

- [ ] **Step 3: 改 `kind_matches`**（同时把模块头 rustdoc 里的「`prefix.*` 通配」改成「`prefix.*` 通配按点分界」）

**`crates/lingtai-server/src/webhook_sched.rs`（提交 `9bab92e6`，逐字）**

```rust
/// kinds 匹配：空 = 全部；`prefix.*` 通配按点分界（前缀之后必须是点——不吃
/// 只是字符串前缀相同的别的域；点后缀任意层数）；其余精确。容未知 kind（订阅
/// 方写了目录里没有的 kind 不报错——不在订阅内的直接不匹配）。
fn kind_matches(kinds: &[String], kind: &str) -> bool {
    if kinds.is_empty() {
        return true;
    }
    kinds.iter().any(|k| match k.strip_suffix(".*") {
        // 空前缀（条目 `.*`）= 订阅全部非空 kind（既有行为不变）
        Some("") => !kind.is_empty(),
        Some(prefix) => kind
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('.')),
        None => k == kind,
    })
}
```

- [ ] **Step 4: 跑绿**

Run: `cargo test -q -p lingtai-server --lib kind_matches`
Expected: `test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 176 filtered out; finished in 0.00s`

Run: `cargo test -q -p lingtai-server --test webhooks wildcard_subscription`
Expected: `test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 11 filtered out; finished in 0.75s`

连带：`cargo test -q -p lingtai-server --test webhooks`（整个测试目标）——`test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.03s`

- [ ] **Step 5: fmt / clippy**

Run: `cargo fmt --all -- --check` → `fmt rc=0`；`cargo clippy --workspace --all-targets -- -D warnings` → `clippy rc=0`

- [ ] **Step 6: 提交**

```bash
git -C /private/tmp/lt-n17-wt add crates/lingtai-server/src/webhook_sched.rs crates/lingtai-server/tests/webhooks.rs
git -C /private/tmp/lt-n17-wt commit -F /tmp/lt-n17-ctrl/msg-2.txt
```

---

### Task 2: 文档随动（两语）

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（`POST /api/webhooks` 的 kinds 句）
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（DDL 与迁移表 v19 里 kinds 列的注释）
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`（第 22 条）
- Modify: `docs/deployment.md`、`docs/deployment.zh-CN.md`（§4.3 的升级须知）

- [ ] **Step 1: 套用文档改动**（每处锚点断言恰一次；套用器 `/tmp/lt-n17-ctrl/docs_apply.py`）

```bash
python3 -I /tmp/lt-n17-ctrl/docs_apply.py
python3 -I /tmp/lt-n17-ctrl/docs_apply.py --write
```

- [ ] **Step 2: 核对落盘的行**（逐字取自 HEAD 的文档行）

**`docs/api.md`**

```markdown
- `POST /api/webhooks {url, kinds?, secret?}` creates a subscription (url must be http/https, ≤2048 chars; `kinds` entries are event kinds or `prefix.*` wildcards (a wildcard matches at a dot boundary: `prefix.*` matches only kinds that start with `prefix.`, so `memories.*` does not match `memories2.x`; the part after the dot may hold further dots — since 2026-12-22), each ≤128 chars — omitted or empty subscribes to every kind; an explicit secret needs ≥16 chars — absent means a server-generated 32-byte hex secret, visible **once** in the 201 response);
```

**`docs/api.zh-CN.md`**

```markdown
- `POST /api/webhooks {url, kinds?, secret?}` 建订阅（url 须为 http/https、≤2048 字符；`kinds` 条目是事件 kind 或 `prefix.*` 通配（通配按点分界：`prefix.*` 只匹配以 `prefix.` 开头的 kind，`memories.*` 不吃 `memories2.x`；点后缀可以还有多层——2026-12-22 起），每条 ≤128 字符——缺省或为空 = 订阅全部 kind；显式 secret 须 ≥16 字符，不传则服务端生成 32 字节 hex，且仅在 201 响应中出现**一次**）；
```

**`docs/architecture.md`**

```markdown
  kinds TEXT NOT NULL DEFAULT '[]',  -- JSON array (empty = all kinds, dot-boundary prefix.* wildcards)
```

**`docs/architecture.zh-CN.md`**

```markdown
  kinds TEXT NOT NULL DEFAULT '[]',  -- JSON 数组（空 = 全部，prefix.* 通配按点分界）
```

**`docs/frozen-contracts.md`**

```markdown
22. **Webhook wildcard subscriptions match at a dot boundary — the wire is unchanged, one behaviour change on the delivery face** (2026-12-22, the webhook-wildcard-dot batch): a subscription `kinds` entry written `prefix.*` now matches only event kinds that start with `prefix.`. Beforehand it matched every kind that merely started with the `prefix` string, so a subscription to `memories.*` also received kinds such as `memories2.x` (the capture face admits writer-chosen kinds whose first dot-separated segment is not a server-owned domain). The request and response shapes are unchanged (`POST /api/webhooks`, `PATCH /api/webhooks/{id}` — `kinds` entries are stored as given) and no stored subscription is rewritten; the part after the dot may still hold further dots, an empty prefix (`.*`) still subscribes to every kind, and exact entries are untouched. To keep receiving a kind that the old string-prefix match had pulled in, add its exact entry, add its own `prefix.*`, or clear `kinds` (subscribe to everything). No config key, no migration. Record: `docs/specs/2026-12-22-webhook-wildcard-dot.md`.
```

**`docs/frozen-contracts.zh-CN.md`**

```markdown
22. **Webhook 通配订阅按点分界——wire 零变化，投递面一处行为变化**（2026-12-22，批 N 十七级 Webhook 通配订阅按点分界）：订阅 `kinds` 里写成 `prefix.*` 的条目自此只匹配以 `prefix.` 开头的 kind。此前按字符串前缀匹配，订阅 `memories.*` 的端点会连带收到 `memories2.x` 这类 kind（采集面放行首段不在服务端自有事件域里的 kind）。请求与应答形状不变（`POST /api/webhooks`、`PATCH /api/webhooks/{id}`——kinds 条目原样落库），存量订阅不改写；点后缀仍可多层、空前缀（`.*`）仍是订阅全部、精确条目不动。要继续收此前被字符串前缀带进来的 kind：加它的精确条目、加它自己的 `prefix.*`、或把 kinds 清空（订阅全部）。没有配置键、没有迁移。记档：`docs/specs/2026-12-22-webhook-wildcard-dot.md`。
```

**`docs/deployment.md`**

```markdown
- **Upgrade note — 2026-12-22, the webhook-wildcard-dot batch**: no config key, tool name, parameter, or event kind changed and nothing fails at startup, but webhook deliveries narrow ([frozen-contracts.md](frozen-contracts.md) item 22): a subscription `kinds` entry `prefix.*` now matches only kinds starting with `prefix.`. A subscription to `memories.*` no longer receives kinds such as `memories2.x` (writer-chosen kinds admitted by the capture face) — to keep one, add its exact entry, add its own `prefix.*`, or clear `kinds` (subscribe to everything). Stored subscriptions are not rewritten; subscriptions that only name exact kinds, or leave `kinds` empty, are unaffected.
```

**`docs/deployment.zh-CN.md`**

```markdown
- **升级须知——2026-12-22，Webhook 通配订阅按点分界批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，但 Webhook 投递面收窄（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 22 条）：订阅 `kinds` 里 `prefix.*` 的条目自此只匹配以 `prefix.` 开头的 kind——订阅 `memories.*` 不再收到 `memories2.x` 这类 kind（采集面放行的自定义 kind）；要继续收它，加它的精确条目、加它自己的 `prefix.*`、或把 kinds 清空（订阅全部）。存量订阅不改写；只写精确 kind 或留空 kinds 的订阅不受影响。
```

**`docs/architecture.md`（迁移表 v19 一行）**

```markdown
| v19 | webhooks event-delivery subscription table — url/secret/kinds JSON array (empty = all, dot-boundary `prefix.*` wildcard)/enabled/last_delivered_id delivery cursor (column semantics in the §3.1 DDL); pure additive, zero backfill |
```

**`docs/architecture.zh-CN.md`（迁移表 v19 一行）**

```markdown
| v19 | webhooks 事件外发订阅表——url/secret/kinds JSON 数组（空 = 全部，`prefix.*` 通配按点分界）/enabled/last_delivered_id 投递游标（列语义见 §3.1 DDL）；纯增量零回填 |
```

- [ ] **Step 3: 提交**

```bash
git -C /private/tmp/lt-n17-wt add docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md
git -C /private/tmp/lt-n17-wt commit -F /tmp/lt-n17-ctrl/msg-3.txt
```

---

### Task 3: 变异核验、审查链与门（读数由生成器从落盘文件装配；口径见规格 §四 / §六）

- [ ] **Step 1: 变异核验**——变异检出 `/private/tmp/lt-n17-mut`（detached 到代码尖端）+ 变异缓存 `/private/tmp/lt-n17-target-mut`；干跑核锚点 → 基线全绿 → 起跑 → 预期脚本交叉断言（预期表在起跑之前落盘）。清单与逐条判决在规格 §六「变异核验」。
- [ ] **Step 2: 审查链**——任务审查（sonnet，只读）→ 整分支终审（opus，只读）；改了 `crates/` 就在新尖端重跑 Step 1 与 Step 3。
- [ ] **Step 3: 门**（分支尖端；起跑前查机器负载与 PG 占用、错峰——全量门之后接 accept-m3，串行）；浏览器级全套不跑（不动 `static/`、UI 路由与 OAuth 授权流）；合并之后不重跑任何门。
- [ ] **Step 4: 收口**——规格 §六 / §七、里程碑两语行、testing 两语校准句、规格索引状态、账本终态段；**停在合并确认点**（合并与推送各等仓库主人的指令）

---

## 自检（落笔时由生成器重新装配——代码块逐字取自代码尖端 `9bab92e6`，文档块逐字取自 HEAD 的文档行，读数逐字取自落盘文件；`python3 -I /tmp/lt-n17-ctrl/plan_verify.py` 退出码 0）

- **规格覆盖**：§二-1 通配按点分界 → Task 1；§二-2 订阅面不动 → Global Constraints；§二-3 行为变化范围 → Task 2（契约条目与升级须知）；§四 单元与集成 → Task 1。
- **占位扫描**：没有留待后补的占位；读数（红 / 绿 / fmt / clippy）全部由生成器从落盘文件装配；变异与门的读数在规格 §六。
- **类型一致**：`kind_matches(&[String], &str) -> bool` 签名不变；集成用例只用既有夹具（`replay_app` / `create_sub` / `append_history` / `cursor_of` / `bearer` / `BOOTSTRAP`）与新增的 `received_kinds`。
