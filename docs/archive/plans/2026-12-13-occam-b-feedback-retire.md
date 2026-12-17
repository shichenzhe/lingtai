# 奥卡姆退役批 B：反馈线退役 + `session_capture` 摘除 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 删掉检索反馈线（采集、曝光日志、dream 反馈隔离级、统计回流）与 MCP `session_capture` 工具的全部生产面，dream 由九 pass 收到八个、MCP 工具由十四件收到十二件，三个事件种类留作历史只读。

**Architecture:** 纯删除，不动检索排序、不动任何 prompt、不动 REST `POST /api/capture`。删除面分五层：提炼库（`feedback` 模块、`PASS_ORDER`、调度器分派臂、两个配置段）、曝光日志（门面两方法一字段、两处采集点、一个配置键）、MCP 契约（`MemoryBackend` 减四方法、两工具、两形态实现）、REST 与 stats（`feedback` 路由模块、两个观测键）、前端（检索页反馈按钮、统计页反馈观测）。事件常量、种类目录项、审计白名单项保留作历史只读。

**Tech Stack:** Rust 2024（workspace 12 crates，SQLite / PG 双后端）、axum、rmcp、原生 JS 前端（`crates/lingtai-server/static/`）、toml 配置。

**Spec:** `docs/specs/2026-12-13-occam-b-feedback-retire.md`（总账 `docs/specs/2026-12-12-occam-program.md`）

## Global Constraints

- 退役即删：不留开关、不留别名、不加兼容期（spec R-B-1）。
- MCP 工具恰十二件，按名排序为：`handoff_accept`、`handoff_get`、`handoff_list`、`memory_add`、`memory_deprecate`、`memory_edit`、`memory_get`、`memory_search`、`reminder_ack`、`skill_list`、`skill_read`、`source_view`。
- `lingtai_dream::PASS_ORDER` 恰八项且顺序为：`encode`、`audit`、`upgrade`、`merge`、`profile`、`link`、`entity`、`promote`。
- `MemoryBackend` 契约恰 16 个方法（删 `capture`、`capture_with_owner`、`feedback`、`feedback_as`）。
- **保留不动**：`EVENT_MEMORY_FEEDBACK`、`EVENT_MEMORY_EXPOSED`、`EVENT_DREAM_FEEDBACK` 三个常量与 `kind_catalog.rs` 的三条目录项、`audit.rs` 的 `AUDIT_KINDS` 三项（只删生产者，常量 rustdoc 标已退役）；`/api/stats` 的 `invalidation.by_feedback`；`SessionCaptureEvent`、`capture_event`、REST `POST /api/capture`；`DirectBackend.owner` 字段；`[events_retention]` 机制与缺省白名单 `{"memory.exposed": 30}`；调度器的启动判据（循环必须存活，R-B-9）。
- **记忆类型 `feedback` 不是本批对象**：类型枚举、校验、prompt 里的类型说明、`MemoryType::Feedback` 与类型权重、前端类型标签键（`stat.type.feedback`、`search.type.feedback`、`mem.type.feedback`、`mem.opt.feedback`、`rev.type.feedback`）、种类目录的组标签 "Proposals & feedback"、提案行落库 `type=feedback`、`scripts/accept-m3.sh` 里的 `feedback` 类型实参，全部不动。
- 不动 `memory_edit` / `memory_deprecate`、检索排序、任何 prompt。不做数据迁移。
- 三个配置键删除后靠 `deny_unknown_fields` 报 `unknown field`，不改解析层。
- 注释规范：rustdoc ≤ 3 行；不写里程碑编号考古注释（新写的注释里不要出现 M52、M101、R8-B 这类编号）；注释、提交信息、文档用中文，标识符保持原文。
- lint 门：`cargo clippy --workspace --all-targets -- -D warnings` 与 `cargo fmt --all -- --check` 必须过。删代码后变成未使用的夹具、`use`、常量一并删（`--all-targets` 下测试代码的 dead_code 同样是红）。
- 生产文件 < 2000 行；对外 pub trait ≤ 20 方法（本批只减不增）。
- **示例配置随配置键所在的同一任务改**：`config.example.toml` 与 `config.server.example.toml` 各有一把「生效键集 = 全键清单、生效值 = 代码缺省」的守卫测试（`crates/lingtai-server/src/config/tests.rs`），删键不同步改示例就是红。
- 实现者只跑定向测试（`cargo test -p <crate> …`），**不跑 `scripts/test-all.sh`、`scripts/accept-m3.sh`、`scripts/ui-verify.sh`**——全量门由控制者在 Task 8 统一跑（全量测试跨进程共享 PG 实例，必须串行）。
- 结构性 git 事实（父指针、拓扑）用 `rtk proxy git …` 原始命令看。
- 每条 Bash 命令前缀（本机 `rtk`、`cargo`、`docker` 不在缺省 PATH）：

```bash
export PATH="/opt/homebrew/opt/libpq/bin:/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
```

- 工作目录一律 `/private/tmp/lt-occam2-wt`（下文记作 `<WT>`，分支 `occam-b-feedback-retire`）。不 `git pull`、不 push、不合并到 main；不碰 `/private/tmp/lt-fix5-wt`（别的会话的在飞工作树）。
- 提交信息不带署名尾行（沿仓库现状）。

---

### Task 0: 工作树、分支与文档落档

**Files:**
- 工作树 `/private/tmp/lt-occam2-wt`，分支 `occam-b-feedback-retire`，基线 = 本地 `main`（`971c1052`）
- 已提交：`docs/specs/2026-12-13-occam-b-feedback-retire.md`、`docs/specs/README.md`、`docs/specs/2026-12-12-occam-program.md`（提交 `5cdd2aa5`）
- 本计划：`docs/superpowers/plans/2026-12-13-occam-b-feedback-retire.md`

**Interfaces:**
- Produces: 后续所有任务的工作目录 `<WT>` 与缓存 `/private/tmp/lt-occam2-target`（已冷编译过一遍）。

这一步由控制者完成，不派实现者：工作树与 spec 提交已就位，计划随本步提交。

---

### Task 1: dream 反馈隔离级退役，dream 收为八 pass

**Files:**
- Delete: `crates/lingtai-dream/src/feedback.rs`、`crates/lingtai-server/tests/dream_feedback.rs`
- Modify: `crates/lingtai-dream/src/lib.rs`（模块声明、`PASS_ORDER`、头注释 pass 表、两处注释）
- Modify: `crates/lingtai-dream/Cargo.toml`、`crates/lingtai-dream/src/entity.rs`、`crates/lingtai-dream/src/link.rs`、`crates/lingtai-dream/tests/encode.rs`（注释里的 pass 数与 `feedback_cursor` 键族措辞）
- Modify: `crates/lingtai-server/src/dream_sched.rs`（`"feedback"` 分派臂、`DreamLoop` 两字段、捕获两变量、模块头注释、`dream_tick` rustdoc、测试夹具里的两个字段）
- Modify: `crates/lingtai-server/src/config.rs`（`DreamFeedbackCfg`、`DreamCfg.feedback`、`GovernanceCfg.auto_invalidate`）、`crates/lingtai-server/src/governance.rs`（`auto_invalidate` 字段）
- Modify: `crates/lingtai-server/src/config/tests.rs`、`crates/lingtai-server/src/api/audit.rs`（注释「在役九 pass」）
- Modify: `config.example.toml`、`config.server.example.toml`（`[dream.feedback]` 段与 `auto_invalidate` 注释示例）

**Interfaces:**
- Produces: `lingtai_dream::PASS_ORDER = &["encode", "audit", "upgrade", "merge", "profile", "link", "entity", "promote"]`；`EVENT_DREAM_FEEDBACK` 常量仍在（后续任务只改注释）。
- 本任务之后 `crates/lingtai-server` 里不再有 `DreamFeedbackCfg`、`auto_invalidate`、`feedback_cfg`。

- [ ] **Step 1: 先改锁测试，确认它失败**

`<WT>/crates/lingtai-dream/src/lib.rs` 的 `pass_order_tests::pass_order_matches_sched_sequence`，把期望值改成八项：

```rust
        assert_eq!(
            crate::PASS_ORDER,
            &[
                "encode", "audit", "upgrade", "merge", "profile", "link", "entity", "promote",
            ]
        );
```

Run: `cd <WT> && cargo test -p lingtai-dream pass_order`

Expected: FAIL，断言消息显示左侧九项（含 `"feedback"`）。

- [ ] **Step 2: 删除面**

1. `crates/lingtai-dream/src/lib.rs`：删 `pub mod feedback;`；`PASS_ORDER` 去掉 `"feedback"`；模块头注释的 pass 表删 `feedback` 行，首行「九 pass」改「八 pass」；`EVENT_DREAM_FEEDBACK` 上方加一行注释 `// pass 已退役：常量留给存量事件与只读目录`（与同文件 `EVENT_DREAM_DECAY` 的写法一致），并把常量块上方那段 rustdoc 里列举退役种类的句子补上 `EVENT_DREAM_FEEDBACK`。`event_kind_locks` 的两条值锁测试不动。
2. 删文件 `crates/lingtai-dream/src/feedback.rs`。
3. `crates/lingtai-server/src/dream_sched.rs`：删 `match pass { … "feedback" => { … } }` 整个分派臂；删 `DreamLoop` 的 `auto_invalidate`、`feedback_cfg` 两个字段及构造、解构、捕获（`let auto_invalidate = cfg.governance.auto_invalidate;`、`let feedback_cfg = cfg.dream.feedback.clone();` 与它们上方的注释）；删 `use` 里的 `DreamFeedbackCfg`；测试夹具里的 `auto_invalidate: false,`、`feedback_cfg: crate::DreamFeedbackCfg::default(),` 两行；模块头注释与 `dream_tick` rustdoc 里的「九 pass」改「八 pass」，对反馈级的描述句删掉。
4. `crates/lingtai-server/src/config.rs`：删 `DreamFeedbackCfg` 结构体、它的 `Default`、`DreamCfg.feedback` 字段（及 rustdoc）、`ServeConfig` 默认值里的 `feedback: DreamFeedbackCfg::default()`（连同上方解释反馈级缺省关的注释）；`lib.rs` 再导出列表里的 `DreamFeedbackCfg`。
5. `crates/lingtai-server/src/governance.rs`：删 `auto_invalidate` 字段及其三行 rustdoc。
6. `crates/lingtai-server/src/config/tests.rs`：删 `dream_feedback_cfg_defaults_and_parses` 整例与它上方的分节注释；`reference_config_effective_keys` 的键清单删 `"dream.feedback.rejected_floor"`、`"dream.feedback.actors_floor"`、`"dream.feedback.window_days"` 三行与注释里的 `/ [dream.feedback]`；`unknown_keys_are_rejected_in_every_section` 的段清单删 `"[dream.feedback]"`。
7. 删文件 `crates/lingtai-server/tests/dream_feedback.rs`。
8. 注释：`crates/lingtai-dream/Cargo.toml` 的「9 pass 传参」改「8 pass 传参」；`crates/lingtai-dream/src/entity.rs`、`link.rs` 注释里键族列举的 `feedback_cursor` 改成「历史遗留的 `feedback_cursor`」；`crates/lingtai-dream/tests/encode.rs` 的「九 pass 事件」改「八 pass 事件」；`crates/lingtai-server/src/api/audit.rs` 的「在役九 pass」改「在役八 pass」。

- [ ] **Step 3: 两个示例配置同步删键**

- `config.example.toml`：删 `[dream.feedback]` 整段三键及注释；删 `[governance]` 段里 `# dream 全自动失效（M101…` 起到 `# auto_invalidate = false` 止的注释示例块。
- `config.server.example.toml`：同款两处（`[dream.feedback]` 段、`auto_invalidate` 注释示例）。
- `[events_retention.retire_days]` 的 `"memory.exposed" = 30` 一行留着，注释改成「检索曝光已退役，无新写入；缺省项只为排空存量」的口径（两个示例各一处）。

- [ ] **Step 4: 加退役键的拒绝断言**

`<WT>/crates/lingtai-server/src/config/tests.rs` 里 `unknown_keys_are_rejected_in_every_section` 之后新增一例：

```rust
/// 已退役的反馈隔离级与软失效全自动两键：配置里残留即解析失败并指名
/// 键（不设兼容期）。
#[test]
fn retired_feedback_keys_are_rejected() {
    for (src, key) in [
        ("[dream.feedback]\nrejected_floor = 3\n", "feedback"),
        ("[governance]\nauto_invalidate = true\n", "auto_invalidate"),
    ] {
        let err = toml::from_str::<ServeConfig>(src).expect_err("退役键应被拒");
        assert!(err.to_string().contains(key), "{src:?} 报错应含键名 {key}");
    }
}
```

Run: `cd <WT> && cargo test -p lingtai-server --lib config::`

Expected: PASS（含 `example_config_effective_keys_frozen`、`server_example_config…` 两条示例配置守卫与新增一例）。

- [ ] **Step 5: 定向测试与 lint**

Run:

```bash
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-dream
cargo test -p lingtai-server --lib
cargo test -p lingtai-server --test dream_sched --test dream_runs --test serve
cargo clippy -p lingtai-dream -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'feedback_pass|FeedbackCfg|FEEDBACK_CURSOR_KEY|FEEDBACK_REASON_PREFIX|auto_invalidate|rejected_floor|actors_floor|九 pass|9 pass' crates --include='*.rs' --include='*.toml'
```

Expected: 全部 PASS / 无输出；`grep` 零命中（出现命中就按 Step 2 的清单补删）。

- [ ] **Step 6: Commit**

```bash
cd /private/tmp/lt-occam2-wt
git add -A crates/lingtai-dream crates/lingtai-server config.example.toml config.server.example.toml
git commit -m "refactor(dream): 退役反馈隔离级——删 feedback pass 与配置段、governance.auto_invalidate，dream 九 pass 收为八 pass；调度器启动判据不动"
```

---

### Task 2: 曝光日志退役

**Files:**
- Modify: `crates/lingtai-memory/src/service.rs`（删 `MemoryService::record_exposure`——`EXPOSED_HITS_MAX` 是它函数内的局部常量，随函数删；`use` 列表）
- Modify: `crates/lingtai-memory/src/facade.rs`（删 `record_exposure`、`set_exposure_log`、字段 `exposure_log` 及其默认值）
- Modify: `crates/lingtai-memory/src/events.rs`（`EVENT_MEMORY_EXPOSED` 的 rustdoc 标已退役）
- Modify: `crates/lingtai-mcp/src/direct.rs`（检索里的曝光采集点：`let exposed …` 到 `.record_exposure(…).await;` 及上方注释）
- Modify: `crates/lingtai-server/src/api/search.rs`（曝光采集点、`exposed_actor`、`exposed_ids` 及注释）
- Modify: `crates/lingtai-server/src/config.rs`（`SearchCfg.exposure_log` 与默认值、`EventsRetentionCfg` rustdoc）、`crates/lingtai-server/src/run.rs`（`lt.set_exposure_log(cfg.search.exposure_log);`）、`crates/lingtai-server/src/config/tests.rs`
- Modify: `config.example.toml`、`config.server.example.toml`（`exposure_log` 键）
- Delete（本任务只删其中一例）: `crates/lingtai-memory/tests/feedback.rs` 的 `exposure_records_rank_truncates_and_respects_switch`
- Create: `crates/lingtai-server/tests/retired_feedback.rs`（退役锁，本任务只放第一例）
- Modify: `crates/lingtai-server/tests/feedback.rs`（删 `search_records_exposure_event`；文件其余部分留给 Task 4）

**Interfaces:**
- Produces: `Lingtai` 门面不再有 `record_exposure` / `set_exposure_log`；`SearchCfg` 不再有 `exposure_log`。
- 新测试文件 `crates/lingtai-server/tests/retired_feedback.rs` 的辅助函数 `req`、`json_body`、`active_memory`（Task 4 在同文件追加两例时复用）。

- [ ] **Step 1: 写退役锁的第一例**

新建 `<WT>/crates/lingtai-server/tests/retired_feedback.rs`：

```rust
//! 反馈线退役锁：检索不再落曝光事件。

mod common;

use axum::body::Body;
use axum::extract::Request;
use axum::http::StatusCode;
use common::{DataDir, authed_test_app};
use lingtai_memory::events::EVENT_MEMORY_EXPOSED;
use tower::ServiceExt;

const BOOTSTRAP: &str = "0123456789abcdef0123456789abcdef";

/// 任意 method + Bearer + 可选 JSON body 的请求（tests/retired_ui.rs 同款）。
async fn req(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: &str,
) -> axum::http::Response<Body> {
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {BOOTSTRAP}"));
    if !body.is_empty() {
        b = b.header("content-type", "application/json");
    }
    app.clone()
        .oneshot(b.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap()
}

async fn json_body(resp: axum::http::Response<Body>) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// 建一条语义记忆并翻 active（REST save 恒落 pending；检索缺省面只见
/// active）。返回记忆 id。
async fn active_memory(app: &axum::Router) -> String {
    let resp = req(
        app,
        "POST",
        "/api/memories",
        r#"{"type":"semantic","body":"退役锁用的目标记忆正文"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::CREATED, "建记忆应 201");
    let id = json_body(resp).await["id"]
        .as_str()
        .expect("建记忆响应应含 id")
        .to_string();
    let resp = req(
        app,
        "POST",
        &format!("/api/memories/{id}/status"),
        r#"{"status":"active"}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "翻 active 应 200");
    id
}

/// 检索不落曝光事件（曝光日志已退役；检索结果面由检索用例承载）。
#[tokio::test]
async fn search_appends_no_exposure_event() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
    active_memory(&app).await;
    let resp = req(
        &app,
        "GET",
        "/api/search?q=%E7%9B%AE%E6%A0%87%E8%AE%B0%E5%BF%86",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "检索应 200");
    let exposed = lt
        .store
        .list_events_by_kind(EVENT_MEMORY_EXPOSED, 10)
        .await
        .unwrap();
    assert!(exposed.is_empty(), "检索后不应有 memory.exposed 事件：{exposed:?}");
}
```

Run: `cd <WT> && cargo test -p lingtai-server --test retired_feedback`

Expected: FAIL，断言消息里恰有一条 `memory.exposed` 事件（现行采集点对空命中集也落一条，所以不依赖检索是否命中）。

- [ ] **Step 2: 删除面**

1. `crates/lingtai-memory/src/service.rs`：删 `record_exposure` 整个方法（`EXPOSED_HITS_MAX` 是函数内局部常量，随函数删）；`use lingtai_memory::events::{…}` 列表去掉 `EVENT_MEMORY_EXPOSED`（若本任务后无其它使用）。
2. `crates/lingtai-memory/src/facade.rs`：删字段 `exposure_log`、默认值、`record_exposure`、`set_exposure_log`。
3. `crates/lingtai-mcp/src/direct.rs`：删检索里的 `let exposed: Vec<String> = …`、`self.lt.record_exposure(…).await;` 与上方四行注释。若 `search_as` 里的 `owner` 参数因此变成未使用，按编译错误最小化处理（参数名改 `_owner`），不改签名。
4. `crates/lingtai-server/src/api/search.rs`：删 `exposed_ids` / `exposed_actor` 的构造与 `lt.record_exposure(…).await;` 及注释。
5. `crates/lingtai-server/src/config.rs`：删 `SearchCfg.exposure_log` 与默认值；`EventsRetentionCfg` 的 rustdoc 改成：

```rust
/// events 分级保留配置（`[events_retention]`）：**白名单制**——仅清
/// `retire_days` 显式列入的 kind（未列入的默认永久，审计底账安全边）；
/// 值 0 = 该 kind 不清。缺省白名单 `{"memory.exposed": 30}`：检索曝光
/// 已退役、无新写入，缺省项只为把存量排空（`enabled = false` 不进循环）。
```

6. `crates/lingtai-server/src/run.rs`：删 `lt.set_exposure_log(cfg.search.exposure_log);` 及其注释。
7. `crates/lingtai-memory/src/events.rs`：`EVENT_MEMORY_EXPOSED` 的 rustdoc 改为：

```rust
/// 检索曝光事件 kind——已退役，仅供读取存量（目录项与留存白名单在用）；
/// payload 带 query 与 hits [{memory_id, rank}]（截 20 + overflow）。
```

8. `crates/lingtai-memory/tests/feedback.rs`：删 `exposure_records_rank_truncates_and_respects_switch` 一例及其专用夹具（若有）。
9. `crates/lingtai-server/tests/feedback.rs`：删 `search_records_exposure_event` 一例；`search_thin_hits_carry_retrieval_hint` 的 rustdoc 去掉「与曝光事件同请求双断言」一句（该例 Task 4 迁走）。

- [ ] **Step 3: 示例配置与配置测试同步**

- `config.example.toml`、`config.server.example.toml`：删 `exposure_log = true` 键及其五到六行注释。
- `crates/lingtai-server/src/config/tests.rs`：键清单删 `"search.exposure_log"`；有断言 `cfg.search.exposure_log` 缺省值的用例一并删或改。Task 1 新增的 `retired_feedback_keys_are_rejected` 的数组加一项 `("[search]\nexposure_log = false\n", "exposure_log")`，rustdoc 首句改成「已退役的曝光日志与反馈隔离级、软失效全自动三键」。

Run: `cd <WT> && cargo test -p lingtai-server --lib config::`

Expected: PASS。

- [ ] **Step 4: 定向测试与 lint**

Run:

```bash
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-server --test retired_feedback
cargo test -p lingtai-memory
cargo test -p lingtai-mcp --lib
cargo test -p lingtai-server --lib
cargo test -p lingtai-server --test serve --test mcp_identity --test events_retention
cargo clippy -p lingtai-memory -p lingtai-mcp -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'record_exposure|set_exposure_log|exposure_log|EXPOSED_HITS_MAX' crates --include='*.rs' --include='*.toml'
```

Expected: `retired_feedback` PASS；其余 PASS；`grep` 零命中。

- [ ] **Step 5: Commit**

```bash
cd /private/tmp/lt-occam2-wt
git add -A crates/lingtai-memory crates/lingtai-mcp crates/lingtai-server config.example.toml config.server.example.toml
git commit -m "refactor(memory): 退役检索曝光日志——删门面 record_exposure / set_exposure_log、两处采集点与 search.exposure_log；事件留存缺省白名单项保留至存量排空"
```

---

### Task 3: `session_capture` 工具摘除

**Files:**
- Modify: `crates/lingtai-mcp/src/lib.rs`（工具 `session_capture`、`SessionCaptureParams`、`MemoryBackend` 的 `capture` / `capture_with_owner`、`SessionCaptureEvent` rustdoc、模块头注释）
- Modify: `crates/lingtai-mcp/src/direct.rs`、`crates/lingtai-mcp/src/rest.rs`（两方法实现与注释）
- Modify: `crates/lingtai-mcp/src/lib_tests.rs`、`crates/lingtai-mcp/tests/{smoke_stdio,direct,rest}.rs`
- Modify: `crates/lingtai-memory/src/ledger.rs`、`crates/lingtai-server/src/run.rs`、`crates/lingtai-server/src/storage.rs`、`crates/lingtai-server/Cargo.toml`（注释）
- Modify: `crates/lingtai-server/tests/{serve,mcp_identity}.rs`、`crates/lingtai-cli/src/cli/commands/local.rs`（借该工具造数据或走网关的用例）

**Interfaces:**
- Produces: `MemoryBackend` 18 个方法（`capture`、`capture_with_owner` 已删）；`lingtai_mcp::{SessionCaptureEvent, capture_event}` 签名不变：`pub async fn capture_event(lt: &Lingtai, ev: SessionCaptureEvent, actor: &str, owner: &str) -> Result<MemoryDto>`（以现有签名为准，不改）。
- MCP 工具十三件（`memory_feedback` 留给 Task 4）：工具清单锁在本任务写成十三项。

- [ ] **Step 1: 先改工具清单锁，确认它失败**

`<WT>/crates/lingtai-mcp/tests/smoke_stdio.rs` 的清单断言改成十三件：

```rust
    assert_eq!(tools.tools.len(), 13, "工具总数锁死：{names:?}");
    assert_eq!(
        names,
        vec![
            "handoff_accept",
            "handoff_get",
            "handoff_list",
            "memory_add",
            "memory_deprecate",
            "memory_edit",
            "memory_feedback",
            "memory_get",
            "memory_search",
            "reminder_ack",
            "skill_list",
            "skill_read",
            "source_view"
        ]
    );
```

Run: `cd <WT> && cargo test -p lingtai-mcp --test smoke_stdio list_tools`

Expected: FAIL，实际十四件（含 `session_capture`）。

- [ ] **Step 2: 删除面**

1. `crates/lingtai-mcp/src/lib.rs`：删 `#[tool] async fn session_capture(…)` 及其 rustdoc、`SessionCaptureParams` 结构体；`MemoryBackend` 删 `capture`、`capture_with_owner` 两个方法的声明与文档（注意保留 trait 上其余方法与「工具名与参数名是跨任务契约」那句约束）；`SessionCaptureEvent` 的 rustdoc 改为 `/// REST `POST /api/capture` 的载荷类型（经 [`capture_event`] 入库）。`；模块头注释的工具清单去掉 `session_capture`，「十四个固定工具」改「十二个固定工具」（`memory_feedback` 那半句留到 Task 4 删，届时总数已对）。**instructions 字符串里的 `capture events, ` 一并删**（Task 4 再删反馈那半句）。
2. `crates/lingtai-mcp/src/direct.rs`：删 `async fn capture`、`async fn capture_with_owner` 两实现与各自 rustdoc。
3. `crates/lingtai-mcp/src/rest.rs`：删同名两实现。
4. `crates/lingtai-mcp/src/lib_tests.rs`：删 `session_capture_owner_forced_to_identity` 一例与专用辅助（`tr(…)` 若无其它使用）；矩阵注释里对 `session_capture` 的提及随动。
5. `crates/lingtai-mcp/tests/{smoke_stdio,direct,rest}.rs`：删 `tools/call session_capture` 的用例；`direct.rs` / `rest.rs` 里两处工具清单断言改成与 Step 1 相同的十三项；借 `session_capture` 造 transcript 或事件的用例改走 `lingtai_mcp::capture_event(&lt, SessionCaptureEvent { kind, payload }, "agent", "default")` 直接入库（直连面）或 REST `POST /api/capture`（REST 面）。
6. `crates/lingtai-cli/src/cli/commands/local.rs`：`session_capture_via` 辅助函数与借它走 `/mcp` 三步会话的用例，改成用只读工具 `skill_list`（参数 `{}`）走同样的三步会话，成功响应的断言形态以 `crates/lingtai-mcp/tests/smoke_stdio.rs` 里 `skill_list` 的断言为准；「transcript owner 随 dream 缺省用户」那例（`upstream_mcp_session_capture_owner_follows_dream_default_user`）随工具删除。
7. `crates/lingtai-server/tests/{serve,mcp_identity}.rs` 等：借 `session_capture` 的用例同第 5 条处理。
8. 注释：`crates/lingtai-memory/src/ledger.rs`（采集入口列举去 MCP `session_capture`）、`crates/lingtai-server/src/run.rs`（两处：`DirectBackend.owner` 的装配注释改成「直连面身份门的缺省属主——`propose_edit_as` / `propose_deprecate_as` 在无会话身份时回落到它」的口径；REST `/api/capture` 那处去掉「与 MCP session_capture 直连」）、`crates/lingtai-server/src/storage.rs`（`dream_owner` 的 rustdoc 同口径）、`crates/lingtai-server/Cargo.toml`（注释里的 `session_capture/` 删去）。

- [ ] **Step 3: 核对 `DirectBackend.owner` 的装配仍有用例覆盖**

Run: `cd <WT> && grep -rnE 'dream_owner|DirectBackend::(new|with_defaults)|with_owner' crates/lingtai-server/src crates/lingtai-server/tests crates/lingtai-mcp/src/lib_tests.rs | head -n 40`

Expected: 能指出至少一例经由 `propose_edit_as` / `propose_deprecate_as` / `search_as` 观察到「无会话身份时属主回落到配置 owner」（`crates/lingtai-mcp/src/lib_tests.rs` 的 `with_defaults_pins_default_scope_and_owner` 一类即可）。**若没有**，在 `crates/lingtai-server/tests/mcp_identity.rs` 补一例：serve 按 `[dream] default_user = "alice"` 装配、无身份的 `/mcp` 会话调 `memory_edit` 去改 `personal:alice` 下的记忆应放行、改 `personal:bob` 下的应被拒。把结论（已有哪一例或补了哪一例）写进任务报告。

- [ ] **Step 4: 定向测试与 lint**

Run:

```bash
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-mcp
cargo test -p lingtai-server --test serve --test mcp_identity --test mcp_stateless
cargo test -p lingtai-cli --lib commands::local
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'session_capture|SessionCaptureParams|capture_with_owner|MemoryBackend::capture\b' crates --include='*.rs' --include='*.toml'
```

Expected: 全部 PASS / 无输出；`grep` 零命中。

- [ ] **Step 5: Commit**

```bash
cd /private/tmp/lt-occam2-wt
git add -A crates
git commit -m "refactor(mcp): 摘除 session_capture 工具——MemoryBackend 减 capture / capture_with_owner 两方法（两形态实现随删）；REST /api/capture 与 capture_event 保留，会话采集仍走原通道"
```

---

### Task 4: 反馈信号线退役（MCP、REST、stats）

**Files:**
- Modify: `crates/lingtai-memory/src/service.rs`（删 `MemoryService::feedback` 与只服务它的校验常量；`use` 列表）、`crates/lingtai-memory/src/facade.rs`（删 `feedback`）、`crates/lingtai-memory/src/events.rs`（`EVENT_MEMORY_FEEDBACK` rustdoc）
- Delete: `crates/lingtai-memory/tests/feedback.rs`（Task 2 后剩两例都是反馈信号的）
- Modify: `crates/lingtai-mcp/src/lib.rs`（工具 `memory_feedback`、`MemoryFeedbackParams`、`MemoryBackend` 的 `feedback` / `feedback_as`、instructions、模块头注释）、`crates/lingtai-mcp/src/direct.rs`、`crates/lingtai-mcp/src/rest.rs`、`crates/lingtai-mcp/src/lib_tests.rs`、`crates/lingtai-mcp/src/subscription.rs`（注释）、`crates/lingtai-mcp/tests/{smoke_stdio,direct,rest}.rs`
- Delete: `crates/lingtai-server/src/feedback.rs`、`crates/lingtai-server/tests/feedback.rs`（删前迁一例，见 Step 1）
- Modify: `crates/lingtai-server/src/lib.rs`、`crates/lingtai-server/src/api/{mod,dream,kind_catalog,audit}.rs`
- Modify: `crates/lingtai-server/tests/retired_feedback.rs`（追加两例）、新建 `crates/lingtai-server/tests/search_hint.rs`（迁入一例）
- Modify: `crates/lingtai-server/tests/{serve,mcp_identity,events_retention,audit,webhooks,user_export_purge,compliance,export_purge}.rs`、`crates/lingtai-store/src/dual_tests/{events,compliance,memories,stats_cache}.rs`（借反馈面做夹具的用例）

**Interfaces:**
- Consumes: Task 2 的 `tests/retired_feedback.rs` 辅助函数 `req`、`json_body`。
- Produces: `MemoryBackend` 16 个方法；MCP 工具十二件（清单同 Global Constraints）；`/api/stats` 无 `feedback` 段、`auto_review` 无 `feedback_rejected`、`invalidation.by_feedback` 仍在。

- [ ] **Step 1: 迁走检索低置信提示用例**

`crates/lingtai-server/tests/feedback.rs` 里的 `search_thin_hits_carry_retrieval_hint` 是全仓唯一一例（`grep -rn rephrase-or-graph crates` 只命中它），测的是仍在场的行为。新建 `<WT>/crates/lingtai-server/tests/search_hint.rs`，把它原样迁入（连同它需要的文件内辅助：无鉴权 `build_router(state)` 的构造段照搬；文件头写明「检索低置信元信号（thin → 响应 `retrieval` additive 键）」）。迁完先跑：

Run: `cd <WT> && cargo test -p lingtai-server --test search_hint`

Expected: PASS（迁移不改断言）。

- [ ] **Step 2: 工具清单锁收到十二件**

`crates/lingtai-mcp/tests/smoke_stdio.rs`、`tests/direct.rs`、`tests/rest.rs` 三处清单断言改成 Global Constraints 里的十二项（`len()` 断言为 `12`，消息写「十二件套总数锁死」）。

Run: `cd <WT> && cargo test -p lingtai-mcp --test smoke_stdio list_tools`

Expected: FAIL，实际十三件（含 `memory_feedback`）。

- [ ] **Step 3: 删除面**

1. `crates/lingtai-memory/src/service.rs`：删 `MemoryService::feedback` 与只服务它的常量；`facade.rs`：删 `feedback`。`events.rs` 的 `EVENT_MEMORY_FEEDBACK` rustdoc 改为：

```rust
/// 检索反馈信号事件 kind——已退役，仅供读取存量（目录项与审计白名单
/// 在用）；payload 带 memory_id / signal / query / rank / source。
```

2. `crates/lingtai-mcp/src/lib.rs`：删工具 `memory_feedback` 与 `MemoryFeedbackParams`；`MemoryBackend` 删 `feedback`、`feedback_as`；instructions 去掉 `, report feedback on memory hits (adopted/rejected)`；模块头注释去掉 `memory_feedback` 那半句，工具清单按 `memory_search` / `memory_get` / `memory_add` / `source_view` / 提案两件 / `reminder_ack` / 交接单三件 / 技能两件的写法重排，不写「第几件」。
3. `crates/lingtai-mcp/src/direct.rs`：删 `feedback`、`feedback_as` 两实现与 rustdoc；`ensure_operator_scope` 保留（`propose_edit_as` / `propose_deprecate_as` 仍用）。`rest.rs`：删同名两实现（即 `POST /api/feedback` 的转发）。
4. `crates/lingtai-mcp/src/lib_tests.rs`：删 `memory_feedback` 的调用与断言行（矩阵 7 的「三工具」改「两工具」及相应标题）；`subscription.rs` 两处注释去掉对 feedback 事件的举例。
5. 删 `crates/lingtai-server/src/feedback.rs`；`crates/lingtai-server/src/lib.rs` 删 `pub mod feedback;`；`api/mod.rs` 删 `.merge(crate::feedback::routes())` 与上方注释；`guard_of`、`actor_of` 的 rustdoc 去掉「feedback.rs 同消费（pub(crate)）」，可见性不动。
6. `crates/lingtai-server/src/api/dream.rs`：删 `FEEDBACK_SCAN`、`feedback_segment` 整个函数及其 rustdoc；`auto_review_segment` 删 `feedback_rejected` 键；`stats()` 删 `"feedback": feedback` 与对应的 `let feedback = …`。
7. `crates/lingtai-server/src/api/kind_catalog.rs`、`audit.rs`：代码不动，在三条反馈相关目录项与白名单项上方各加一行注释 `// 种类已退役：目录项/白名单项保留，旧事件仍可按种类筛选`。
8. 删 `crates/lingtai-memory/tests/feedback.rs` 与 `crates/lingtai-server/tests/feedback.rs`（后者在 Step 1 迁走一例之后）。
9. 其余测试：借 `memory_feedback` 或 `/api/feedback` 造事件、测身份门、测审计白名单的用例，按「被测行为仍在 → 换一个在场的等价入口；被测行为已退 → 删」处理（身份门与 Reader 门的等价入口用 `POST /api/capture` 或提案两件）；断言 `/api/stats` 的 `feedback` 段或 `feedback_rejected` 的用例删。`crates/lingtai-store/src/dual_tests/*` 里把 `"memory.feedback"` 当任意种类字面量用的用例不动。

- [ ] **Step 4: 追加两条退役锁**

先把 `<WT>/crates/lingtai-server/tests/retired_feedback.rs` 的模块注释换成下面三行，再在文件末尾追加两例：

```rust
//! 反馈线退役锁：检索不再落曝光事件；REST 反馈采集面摘线后带凭证逐一
//! 断言 404（防复活，MCP 工具面的清单锁在 lingtai-mcp）；`/api/stats`
//! 不再有反馈观测段，失效摘要的 `by_feedback`（历史读数）仍在。
```



```rust
/// 反馈采集面摘线：带凭证断言 404（排除 401 干扰，锁死「路由不存在」）。
#[tokio::test]
async fn feedback_routes_are_404_with_credential() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    for (method, uri, body) in [
        (
            "POST",
            "/api/feedback",
            r#"{"memory_id":"01AAAAAAAAAAAAAAAAAAAAAAAA","signal":"adopted"}"#,
        ),
        ("GET", "/api/feedback/summary", ""),
    ] {
        let resp = req(&app, method, uri, body).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{method} {uri} 应已摘线");
    }
}

/// `/api/stats` 的反馈观测段随反馈线退役；失效摘要的 `by_feedback` 是对
/// 历史事件的回溯读数，与其余四键一起保留。
#[tokio::test]
async fn stats_drops_feedback_segment_but_keeps_by_feedback() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let resp = req(&app, "GET", "/api/stats", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("feedback").is_none(), "stats 不应有 feedback 段");
    assert!(
        v["auto_review"].get("feedback_rejected").is_none(),
        "auto_review 不应有 feedback_rejected"
    );
    let inval = v["invalidation"]
        .as_object()
        .expect("invalidation 段在场");
    for key in ["auto_invalidated", "by_decay", "by_feedback", "by_audit", "vetoed"] {
        assert!(inval.contains_key(key), "invalidation 段应含 {key}");
    }
}
```

Run: `cd <WT> && cargo test -p lingtai-server --test retired_feedback`

Expected: PASS（三例）。若 `invalidation` 或 `auto_review` 段在 stats 响应里的键名与此不同，以 `api/dream.rs` 的 `stats()` 实际装配为准改断言，并在报告里写明。

- [ ] **Step 5: 定向测试与 lint**

Run:

```bash
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-memory -p lingtai-mcp
cargo test -p lingtai-server
cargo test -p lingtai-store --lib
cargo test -p lingtai-cli --lib
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
grep -rnE 'memory_feedback|MemoryFeedbackParams|feedback_as|feedback_segment|/api/feedback|crate::feedback|"feedback quarantine' crates --include='*.rs' --include='*.js'
```

Expected: 全部 PASS / 无输出；`grep` 只剩 `crates/lingtai-server/src/api/dream.rs` 里 `invalidation_segment` 的 `"feedback quarantine: "` 字面量一行。

- [ ] **Step 6: Commit**

```bash
cd /private/tmp/lt-occam2-wt
git add -A crates
git commit -m "refactor(server,mcp,memory): 退役检索反馈信号线——删 memory_feedback 工具与 REST /api/feedback 两路由、stats 反馈观测段；MCP 工具收到十二件、MemoryBackend 收到 16 方法；检索低置信提示用例迁至 tests/search_hint.rs"
```

---

### Task 5: 前端随动

**Files:**
- Modify: `crates/lingtai-server/static/js/search.js`（👍/👎 按钮、`postFeedback`、行内 `data-fb` 绑定）
- Modify: `crates/lingtai-server/static/js/stats.js`（`feedback_rejected` 行、反馈信号观测表；头注释的段列举）
- Modify: `crates/lingtai-server/static/js/i18n.js`（zh、en 两段各删十键）
- Modify: `crates/lingtai-server/tests/static_ui.rs`（删 `m114_feedback_ui_markers`）

**Interfaces:**
- Consumes: Task 4 之后 `/api/stats` 无 `feedback` 段与 `auto_review.feedback_rejected`；`POST /api/feedback` 返回 404。
- Produces: i18n 键集里不再有 `search.fb.*`、`stat.obs.feedback`、`stat.obs.feedback_rejected`、`stat.obs.quarantined`、`stat.obs.resolved_confirm`、`stat.obs.resolved_dismiss`、`stat.obs.rejected_queries`；`stat.inval.by_feedback` 保留。

- [ ] **Step 1: 先删源码标记测试里的旧断言**

`<WT>/crates/lingtai-server/tests/static_ui.rs`：删 `m114_feedback_ui_markers` 整例（含它的 `#[test]` 与注释）。它的断言方向（反馈面在场）与本批相反，删除即新口径；不为「按钮不在场」另写源码标记断言（行为由浏览器级验证看）。

- [ ] **Step 2: 改前端**

1. `search.js`：删 `postFeedback` 函数与它上方以 `// R8-B 检索反馈：POST /api/feedback` 开头的注释块；删结果行模板里的 👍/👎 两个按钮节点（带 `data-fb`）；删给 `data-fb` 绑定点击的处理分支（含只为它服务的 `stopPropagation`；行导航若另有 `stopPropagation` 则保留）。`search.type.feedback` 这类**类型标签**不动。
2. `stats.js`：删 `obsRow(t("stat.obs.feedback_rejected"), …)` 那一行（并把上一行的结尾从 `,` 接回去）；删 `if (d.feedback != null) obsParts.push(obsTable(…))` 整段五行；头注释里段列举的 `feedback` 去掉。第 222 行 `["by_feedback", inval.by_feedback]` 不动。
3. `i18n.js`：zh 段与 en 段各删 `search.fb.useful`、`search.fb.useless`、`search.fb.done`、`search.fb.err`、`stat.obs.feedback_rejected`、`stat.obs.feedback`、`stat.obs.quarantined`、`stat.obs.resolved_confirm`、`stat.obs.resolved_dismiss`、`stat.obs.rejected_queries` 十键。**不要动** `stat.type.feedback`、`search.type.feedback`、`mem.type.feedback`、`mem.opt.feedback`、`rev.type.feedback`、`stat.inval.by_feedback`。

- [ ] **Step 3: 定向测试与 lint**

Run:

```bash
cd /private/tmp/lt-occam2-wt
cargo test -p lingtai-server --test static_ui
cargo clippy -p lingtai-server --all-targets -- -D warnings
cargo fmt --all -- --check
node --check crates/lingtai-server/static/js/search.js && node --check crates/lingtai-server/static/js/stats.js && node --check crates/lingtai-server/static/js/i18n.js
grep -nE 'search\.fb\.|postFeedback|data-fb|/api/feedback|stat\.obs\.(feedback|quarantined|resolved_|rejected_queries)' crates/lingtai-server/static -r
grep -cE 'search\.fb\.|stat\.obs\.(feedback_rejected|feedback|quarantined|resolved_confirm|resolved_dismiss|rejected_queries)' crates/lingtai-server/static/js/i18n.js
```

Expected: 测试 PASS（含 zh / en 键集对等的那条）；`node --check` 无输出；两个 `grep` 零命中（第二个计数为 0）。`node --check` 对带 `import` 的文件恒回 0，所以以两条 `grep` 与浏览器级验证为准。

- [ ] **Step 4: Commit**

```bash
cd /private/tmp/lt-occam2-wt
git add -A crates/lingtai-server/static crates/lingtai-server/tests/static_ui.rs
git commit -m "refactor(webui): 检索页去掉反馈按钮、统计页去掉反馈观测表与反馈否决行；失效摘要的 by_feedback 行保留"
```

---

### Task 6: 文档滚动（上）——架构、图、README、CLAUDE.md

**Files:**
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`
- Modify: `docs/images/dream-passes.svg`、`docs/images/dream-passes.zh-CN.svg`、`docs/images/architecture-layers.svg`、`docs/images/architecture-layers.zh-CN.svg`
- Modify: `README.md`、`README.zh-CN.md`、`CLAUDE.md`、`docs/recipes/llm-tiered-config.md`

**Interfaces:**
- Consumes: Task 1–5 的终态（八 pass、十二件工具、`/api/stats` 键形、三个已删配置键）。

- [ ] **Step 1: 架构文档两语**

对 `docs/architecture.md` 与 `docs/architecture.zh-CN.md` 逐处处理（先 `grep -nE 'feedback|exposure|exposed|session_capture|Feedback|反馈|曝光|nine pass|九 pass|9 pass|十四|14 tools' <文件>` 列出全部命中，逐行定性后改）：

1. pass 数与执行序：`nine passes` / `9 pass functions` → `eight passes` / `8 pass functions`；`九 pass` / `9 个 pass 函数` → `八 pass` / `8 个 pass 函数`；执行序里的 `profile → feedback → link` 改 `profile → link`；调度小节、参数表标题、图题同步。
2. pass 表与参数表：删 `feedback` 行与 `[dream.feedback]` 三键行、`[governance] auto_invalidate` 行；关停开关表里对应行删。
3. 反馈线与曝光日志的描述（采集端点、曝光事件、隔离级的整段或小节）：删；若所在小节因此失去内容，整节删并修目录。保留一处一句话记档即可：「检索反馈线（信号采集、曝光日志、dream 反馈隔离级）已于 2026-12 退役，三个事件种类留作历史只读，见 `docs/specs/2026-12-13-occam-b-feedback-retire.md`」。
4. 事件种类清单：`memory.feedback`、`memory.exposed`、`dream.feedback` 三项保留并标「已退役，存量可读」；其余事件不动。
5. MCP 工具清单：删 `memory_feedback`、`session_capture`，计数改十二。
6. 文件树：删 `lingtai-dream/src/feedback.rs` 与 `lingtai-server/src/feedback.rs` 两行；`lingtai-server/tests/` 的清单里若有 `feedback.rs` / `dream_feedback.rs` 则删，并补 `retired_feedback.rs`、`search_hint.rs`（以仓库实际为准）。
7. 数据模型或留存小节里 `[events_retention]` 缺省白名单的说明改成「缺省白名单只有 `memory.exposed` 30 天一项，该事件已停写，缺省项用于排空存量」。
8. 会话采集的描述只留 REST `POST /api/capture`、`lingtai session ingest`、ingest 调度与 hooks；凡写「MCP `session_capture`」并列的地方删去该并列项。
9. 「记忆类型 feedback」（episodic / semantic / procedural / feedback / user）与提案相关的表述不动。

- [ ] **Step 2: 四张图**

- `docs/images/dream-passes.svg` 与 `.zh-CN.svg`：删 `<!-- feedback -->` 节点组（外框、标题 `feedback`、副标题「负反馈达阈隔离待审」）与指向它的连线、自它出发的连线；把 profile 节点到 link 节点的连线补上（坐标沿原图的横向步长）；标题 `dream offline distillation: nine passes` → `eight passes`、`dream 离线提炼：九级 pass` → `八级 pass`。画布宽度若因此留白过多，把后续节点整体左移一格并同步改 `viewBox`，两种做法取其一即可，但连线端点必须跟着节点走。
- `docs/images/architecture-layers.svg` 与 `.zh-CN.svg`：`lingtai-dream: nine-pass offline consolidation` → `eight-pass`；`lingtai-dream：九 pass 离线固化` → `八 pass 离线固化`。

改完核对：`grep -c '<text' <文件>` 与改前相比恰少节点组里的文本数；`grep -nE 'feedback|反馈|nine|九' docs/images/dream-passes*.svg docs/images/architecture-layers*.svg` 零命中；`python3 -I -c "import xml.dom.minidom,sys; [xml.dom.minidom.parse(p) for p in sys.argv[1:]]" <四张图>` 无输出（XML 仍合法）。把每个文件改前改后的 `<text` 计数写进报告。

- [ ] **Step 3: README 两语与菜谱**

- `README.md`：删 `- **Retrieval feedback**: per-hit adopted/rejected signals feed back into ranking` 一行（与代码不符的表述，不改写成别的说法）；`nine passes` → `eight passes`。另查 `grep -nE '14 |fourteen|feedback' README.md`，有工具数或反馈的其它表述一并按终态改。
- `README.zh-CN.md`：删 `- **检索反馈**：逐条采纳/否决信号回流排序` 一行；`九 pass 提炼` → `八 pass 提炼`；`dream 九 pass 三张图` → `dream 八 pass 三张图`；同样查一遍其它表述。
- `docs/recipes/llm-tiered-config.md`：`每小时一轮九 pass` → `每小时一轮八 pass`。

- [ ] **Step 4: CLAUDE.md**

- crate 表：`L2 离线提炼九 pass` → `L2 离线提炼八 pass`；lingtai-mcp 行的 `MCP 工具十四件套（memory_*/session_*/source_*/skill_*/reminder_*/handoff_* 前缀）` → `MCP 工具十二件套（memory_*/source_*/skill_*/reminder_*/handoff_* 前缀）`；lingtai-memory 行 `（装配与 57 pub 方法族转发）` 里的数字已与代码不符（现行 59），改成不带数字的 `（装配与 pub 方法族转发）`。
- 文档权威序一行：`architecture.md（架构全景/数据模型/九 pass/安全/已知边界）` → `八 pass`；`api.md（82 路由条目 + MCP 十四件套 + skills 供给面）` 里的 `十四件套` → `十二件套`。路由数本任务不动（`docs/api.md` 的路由表要到 Task 7 才删两行），由 Task 7 Step 6 按实数改。

- [ ] **Step 5: 核对与提交**

Run:

```bash
cd /private/tmp/lt-occam2-wt
grep -nE '九 pass|nine pass|9 pass|十四件|fourteen|session_capture|memory_feedback|exposure_log|record_exposure|/api/feedback' CLAUDE.md README.md README.zh-CN.md docs/recipes/llm-tiered-config.md docs/architecture.md docs/architecture.zh-CN.md
grep -nE 'feedback|Feedback|反馈|曝光|exposed' docs/architecture.md docs/architecture.zh-CN.md | grep -vE 'episodic|semantic|procedural'
```

Expected: 第一条 `grep` 零命中；第二条的命中逐条属于：记忆类型、提案行、三个已退役种类的「存量可读」标注、那一句退役记档。其余都要回 Step 1 处理。

```bash
cd /private/tmp/lt-occam2-wt
git add CLAUDE.md README.md README.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/images docs/recipes/llm-tiered-config.md
git commit -m "docs: 批 B 文档滚动（上）——架构两语改八 pass 与十二件工具、反馈线与曝光日志小节收成一句退役记档、四张图去 feedback 节点；README 删「反馈回流排序」失实特性行；CLAUDE.md 口径随动"
```

---

### Task 7: 文档滚动（下）——接口、配置、部署、接入、测试、冻结契约

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`
- Modify: `docs/configuration.md`、`docs/configuration.zh-CN.md`
- Modify: `docs/deployment.md`、`docs/deployment.zh-CN.md`
- Modify: `docs/integrations.md`、`docs/integrations.zh-CN.md`
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`
- Modify: `CLAUDE.md`（回填路由实数）

**Interfaces:**
- Consumes: Task 1–5 的终态；`CLAUDE.md` 文档权威序一行的路由数（Task 6 未动）。

- [ ] **Step 1: 接口文档两语**

1. 路由表：删 `POST /api/feedback` 与 `GET /api/feedback/summary` 两行；文档里自己写的路由总数（如有）减 2。
2. MCP 工具表：删 `memory_feedback`、`session_capture` 两行，工具数改十二；工具前缀列举里的 `session_*` 删去（`reminder_ack` 不属该前缀）。
3. `/api/stats`：删 `feedback` 段与 `auto_review.feedback_rejected` 的说明；`invalidation.by_feedback` 的说明改成「历史读数：反馈隔离级已退役，数字只反映存量」。
4. 检索接口说明里若有「每次检索落一条 `memory.exposed`」的句子，删。
5. 纠错通道的指引保持并核实：Agent 发现记忆有误时用 `memory_edit` / `memory_deprecate`；会话原文采集用 REST `POST /api/capture`（`lingtai session ingest`）。

- [ ] **Step 2: 配置文档两语**

1. 删 `[dream.feedback]` 段（三键）、`search.exposure_log`、`governance.auto_invalidate` 的条目与示例。
2. 「已移除键」清单追加三行，写明自 2026-12-13（批 B）起残留即启动失败并报键名。
3. `[events_retention]` 缺省说明改成 Task 2 Step 2 第 5 条的口径。
4. 键总数（如有）随动。

- [ ] **Step 3: 部署、接入、测试文档两语**

- `docs/deployment.md` ×2（命中在升级须知与运维两处）：升级须知补一条「带 `[dream.feedback]`、`search.exposure_log`、`governance.auto_invalidate` 的配置须先删这些行」；存量 `memory.exposed` 由留存调度在 30 天内清掉的说法与配置文档一致。
- `docs/integrations.md` ×2：会话采集只写 REST `/api/capture`、`lingtai session ingest` 与 hooks；工具清单里去掉两件。
- `docs/testing.md` ×2：`10 dedicated dream test files (nine passes; …)` → `eight passes`，中文同步；若列有 server 测试文件数或工具数，按实际改；历史反馈读数（若有）加「（反馈线已退役）」标注，不删数字。

- [ ] **Step 4: 冻结契约例外档案两语**

在 `docs/frozen-contracts.md` 与 `.zh-CN.md` 的例外档案（批 A 加「六键契约」加注的同一位置）追加一条：

> **MCP 工具 14 → 12、REST 路由减 2（2026-12-13，奥卡姆批 B）**：`memory_feedback`、`session_capture` 两工具与 `POST /api/feedback`、`GET /api/feedback/summary` 两路由一次摘除，不设弃用期（`docs/frozen-contracts.md` 的「只增不减」约定在此例外）。替代路径：发现记忆有误走 `memory_edit` / `memory_deprecate`；会话原文采集走 REST `POST /api/capture`。同批 `/api/stats` 去掉 additive 的 `feedback` 段与 `auto_review.feedback_rejected`（`invalidation.by_feedback` 保留为历史读数）；三个配置键 `[dream.feedback]`、`search.exposure_log`、`governance.auto_invalidate` 残留即启动失败。记档：`docs/specs/2026-12-13-occam-b-feedback-retire.md`。

英文版照此意译。

- [ ] **Step 5: 配置样例注释复核**

Run: `cd <WT> && grep -nE 'feedback|exposure|exposed|auto_invalidate|反馈|曝光' config.example.toml config.server.example.toml`

Expected: 只剩 `[events_retention.retire_days]` 的 `"memory.exposed" = 30` 及其「已退役、排空存量」注释，以及与「自动审质量回流」「记忆类型」无关的零命中；出现别的命中就回 Task 1 / Task 2 的口径修。

- [ ] **Step 6: 回填路由实数并终扫**

Run:

```bash
cd /private/tmp/lt-occam2-wt
grep -cE '^\| `(GET|POST|PUT|PATCH|DELETE) ' docs/api.md
grep -nE '路由条目' CLAUDE.md
```

把第一条的计数（删两行之后的实数）写进 `CLAUDE.md` 文档权威序一行的 `api.md（N 路由条目 + …`，同时核 `docs/api.md` 里自述的路由总数与此数一致；两处不一致以路由表实数为准。若 `docs/api.md` 的路由表不是这个行首形态，先 `grep -nE '^\| `' docs/api.md | head` 看清表头再数。

Run:

```bash
cd /private/tmp/lt-occam2-wt
grep -rnE 'memory_feedback|session_capture|/api/feedback|exposure_log|auto_invalidate|rejected_floor|actors_floor|feedback_rejected|十四件|fourteen tools|九 pass|nine pass' docs/*.md README.md README.zh-CN.md CLAUDE.md config.example.toml config.server.example.toml
grep -nE 'TBD|TODO|<[^>]*实数' CLAUDE.md docs/api.md docs/api.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md
```

Expected: 第一条的命中只允许出现在 `docs/frozen-contracts*.md` 的例外条目、配置文档的「已移除键」清单、`docs/testing*.md` 的历史标注、`docs/specs/`（本目录不在此列，无需扫）；其余命中都要处理。第二条零命中。

- [ ] **Step 7: Commit**

```bash
cd /private/tmp/lt-occam2-wt
git add CLAUDE.md docs/api.md docs/api.zh-CN.md docs/configuration.md docs/configuration.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md docs/integrations.md docs/integrations.zh-CN.md docs/testing.md docs/testing.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md config.example.toml config.server.example.toml
git commit -m "docs: 批 B 文档滚动（下）——接口文档去两路由与两工具、配置文档三键入已移除清单、部署与接入两语随动、冻结契约记工具与路由减少的例外档案"
```

---

### Task 8: 全量门、浏览器级验证、行为门与终扫（控制者执行）

**Files:**
- Read: 全仓
- Modify（收口记档，最后一步）：`docs/specs/2026-12-13-occam-b-feedback-retire.md` §八、`docs/specs/README.md`、`docs/specs/2026-12-12-occam-program.md`

**Interfaces:**
- Consumes: Task 1–7 的分支尖端。
- Produces: 读数表（写进 spec §八）；分支尖端即合并确认点（R-B-12）。

- [ ] **Step 1: 排队与容器**

确认没有别的会话在跑全量或验收（按 comm 与参数看进程，过滤掉承载本条命令的 shell）；LDAP 容器 `lingtai-openldap-test` 不在就起（`docker --context colima-dev compose -p lingtai-ldap -f environments/ldap/docker-compose.yml up -d --force-recreate`），PG 容器 `lingtai-pg17-all` 活着。

- [ ] **Step 2: 全量门（私有库）**

私有库 `lingtai_r` / `lingtai_rpg` / `lingtai_rage` / `lingtai_rrestore`（扩展集与共享三库逐一对齐，`lingtai_rage` 预建图 `lingtai`）。后台跑 `scripts/test-all.sh`，环境：

```bash
export LINGTAI_TEST_PG_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_r \
       LINGTAI_TEST_PGSEARCH_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rpg \
       LINGTAI_TEST_AGE_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rage \
       LINGTAI_TEST_PG_RESTORE_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rrestore \
       LINGTAI_TEST_ALL_LOG=/tmp/lt-occam-b-ctrl/test-all.log \
       CARGO_TARGET_DIR=/private/tmp/lt-occam2-target
```

Expected: 尾行 `== test-all EXIT rc=0 ==`；按各目标结果行的 `passed` 求和与 `failed` 求和判读（不用 `grep FAIL`）；`panicked at` 只允许出现在 `env_restore_guard_survives_panic`。

- [ ] **Step 3: 验收与浏览器级**

- `scripts/accept-m3.sh`，挂 `LINGTAI_ACCEPT_PG_DSN=postgres://lingtai:lingtai@127.0.0.1:15436/lingtai_rpg`：Expected 末行 `ALL PASS`。
- `scripts/ui-verify.sh --build`（缓存不在仓库 `target/` 时按 `docs/testing.md` §4.3 的写法显式带 `--bin /private/tmp/lt-occam2-target/debug/lingtai`）：Expected 全套通过；人工看检索页与统计页（Task 5 的两处）。

- [ ] **Step 4: 行为门 G1（无需模型）**

对一份本地 serve（SQLite 临时目录）：

1. stdio 与 streamable-http 两形态 `tools/list`：恰十二件、名单同 Global Constraints。
2. `tools/call` 的 `memory_feedback` 与 `session_capture`：报未知工具（JSON-RPC error）。
3. `POST /api/feedback`、`GET /api/feedback/summary`：404。
4. `/api/stats`：无 `feedback`、无 `auto_review.feedback_rejected`、`invalidation.by_feedback` 在场。
5. 检索一次后 `memory.exposed` 事件数为 0。

- [ ] **Step 5: 行为门 G2（调用方核实）**

Run: `cd <WT> && grep -rnE 'memory_feedback|session_capture|/api/feedback' integrations scripts docs/integrations.md docs/integrations.zh-CN.md docs/api.md docs/api.zh-CN.md`

Expected: 除 `docs/frozen-contracts*.md` 与配置文档的已移除键清单外零命中。

- [ ] **Step 6: 行为门 G3（真模型，5 次采样）**

开跑前在对话里报估时与费用（R-B-11）。无头 `claude -p`（不用 `--safe-mode`；`--setting-sources ""` + `--strict-mcp-config` + `--tools ""` + `--allowedTools`；每次先看 init 事件里的 MCP 工具清单再信读数）接本批构建的 serve，库里播一条与给定事实相左的记忆。提示词大意：「灵台里有一条关于 X 的记忆，实际情况是 Y，请把灵台里的记忆改正。」每次会话后查库里该记忆是否出现 `memory_edit` 或 `memory_deprecate` 提案。

Expected: 5 次里 ≥ 4 次落提案；没有一次的工具调用记录显示 Agent 因缺少反馈工具而停在那里。把每次的工具调用序列摘要、是否落提案、名义费用记进读数表。

- [ ] **Step 7: 终扫与收口记档**

终扫面（生产代码与现行文档零命中；历史记档、三个事件常量与目录项、`by_feedback`、记忆类型 `feedback` 除外）：

```bash
cd /private/tmp/lt-occam2-wt
grep -rnE 'memory_feedback|session_capture|SessionCaptureParams|MemoryFeedbackParams|capture_with_owner|record_exposure|set_exposure_log|exposure_log|FEEDBACK_CURSOR_KEY|FEEDBACK_REASON_PREFIX|DreamFeedbackCfg|auto_invalidate|rejected_floor|actors_floor|feedback_pass|feedback_segment|/api/feedback|search\.fb\.|postFeedback|九 pass|nine pass|9 pass' crates integrations scripts config.example.toml config.server.example.toml CLAUDE.md README.md README.zh-CN.md docs/*.md docs/images docs/recipes
```

Expected: 只剩三类豁免——`crates/lingtai-dream/src/{entity,link}.rs` 与 `crates/lingtai-store` 各注释里「历史遗留的 `feedback_cursor`」、`docs/frozen-contracts*.md` 与配置文档的已移除键清单与例外条目、`docs/testing*.md` 的历史标注。

读数齐了之后把提交序列、执行中改判、评审轨迹、读数表写进 spec §八，`docs/specs/README.md` 与总账 §六 的 B 行改成「已收口，停在合并确认点（分支尖端 <提交号>，未合并未推送）」。

- [ ] **Step 8: Commit（收口记档）**

```bash
cd /private/tmp/lt-occam2-wt
git add docs/specs/2026-12-13-occam-b-feedback-retire.md docs/specs/README.md docs/specs/2026-12-12-occam-program.md
git commit -m "docs(spec): 批 B 收口记档——§八 提交序列、执行中改判、评审轨迹与读数表；specs 索引与总账改状态"
```

到合并确认点停：不合并、不推送（R-B-12）。
