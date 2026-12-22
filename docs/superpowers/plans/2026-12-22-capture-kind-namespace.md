# 批 N 十五级：采集面保留服务端自有的事件域 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `POST /api/capture` 对非 transcript 事件拒绝服务端自有的事件域（kind 首段落在种类目录的域表里），堵掉 writer 冒写服务端事件的缺口。

**Architecture:** 判定函数 `reserved_capture_domain` 落在域表所在的 `crates/lingtai-server/src/api/kind_catalog.rs`——按域派生，不手抄 kind 清单；serve 的采集 handler 在鉴权之后、任何写入之前调用它，命中即 400 零写入（应答文案由同文件的 `reserved_capture_kind_msg` 构造，回显的 kind 截到 64 个字符）。`lingtai-mcp` 的 `capture_event` 不动（13 处测试调用点零改动），一条静态守卫钉住「生产调用点唯一」。没有新端点、没有 DTO 扩形、存储层零改动。

**Tech Stack:** Rust（axum / tokio / serde_json）。

**Spec:** `docs/specs/2026-12-22-capture-kind-namespace.md`（设计与边界以它为准；本计划是它的实施论证）

## Global Constraints

- 保留域单源 = `crates/lingtai-server/src/api/kind_catalog.rs` 的 `DOMAINS`；判定按域（kind 首段）派生，不手抄 kind 清单。
- 判定逐字节比对：区分大小写、不 trim；`transcript` 不特判（无点，首段不在域表里）。
- 拒绝 = 400 + `{"error": "kind uses a reserved event domain (<域>): <kind>"}`，零写入；超管与无鉴权信任态同拒；不落拒绝事件；回显的 kind 截到 64 个字符（它来自请求体——采集路由上限 64 MiB，错误正文不跟着放大）。
- `capture_event` 保持 `pub`、签名与行为不变；`crates/*/src` 下 `capture_event(` 恰两处（定义与 serve 的调用）。
- 注释：rustdoc ≤3 行（是什么 + 非显然为什么）；不写里程碑编号考古注释。
- 每条重命令显式带 `CARGO_TARGET_DIR=/private/tmp/lt-n15-target`（变异检出用 `/private/tmp/lt-n15-target-mut`）；git 一律 `git -C /private/tmp/lt-n15-wt`。PG 测试 DSN 只放本机不入库的文件，不进任何提交物。
- 门只在分支尖端跑一遍；合并（`--ff-only`）之后不重跑——合并树与分支尖端同树即采纳（仓库主人 2026-12-22 的指示）。
- 与用户交流、提交信息、文档、代码注释均用中文；技术术语与代码标识符保持原文。

---

### Task 1: 判定函数、应答文案与单元用例（`kind_catalog.rs`）

**Files:**
- Modify: `crates/lingtai-server/src/api/kind_catalog.rs`（`reserved_capture_domain`、`reserved_capture_kind_msg` + 测试模块 +3）

**Interfaces:**
- Produces: `pub(crate) fn reserved_capture_domain(kind: &str) -> Option<&'static str>`——kind 首段落在 `DOMAINS` 里时返回该域 id，否则 `None`（Task 2 的采集 handler 调用；Task 3 的静态守卫同文件）
- Produces: `pub(crate) fn reserved_capture_kind_msg(kind: &str, domain: &str) -> String`——拒绝文案（协议层英文；回显的 kind 截到 64 个字符，截了补 `…`；Step 6 加）

- [ ] **Step 1: 写失败用例**（`mod tests` 末尾——`catalog_zh_titles_do_not_mix_languages` 之后、模块闭合 `}` 之前）

**`crates/lingtai-server/src/api/kind_catalog.rs`（提交 `c347724d`，逐字）**

```rust
    /// 采集面的保留域 = 域表全表：每个域 id 都命中（裸域名 / 带动作）。
    #[test]
    fn reserved_capture_domain_covers_every_domain() {
        for d in DOMAINS {
            assert_eq!(
                reserved_capture_domain(d.id),
                Some(d.id),
                "裸域名 {:?}",
                d.id
            );
            let dotted = format!("{}.probe", d.id);
            assert_eq!(reserved_capture_domain(&dotted), Some(d.id), "{dotted}");
        }
    }

    /// 不在域表里的首段不保留：`transcript`（无点）与 writer 自有 kind
    /// （无点 / 带点）放行；形似值（大小写、前导空白）不折叠、照样放行。
    #[test]
    fn reserved_capture_domain_leaves_writer_kinds_alone() {
        for free in [
            "transcript",
            "hook",
            "note",
            "tool.x",
            "memories2.x",
            "",
            ".x",
        ] {
            assert_eq!(reserved_capture_domain(free), None, "{free:?}");
        }
        for lookalike in ["Memories.rolled_back", " memories.rolled_back"] {
            assert_eq!(reserved_capture_domain(lookalike), None, "{lookalike:?}");
        }
    }
```

- [ ] **Step 2: 跑红**

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --lib kind_catalog::tests`
Expected: 编译错 `error[E0425]: cannot find function `reserved_capture_domain` in this scope`（函数尚不存在；落盘读数 `t1-red.raw`——4 处）

- [ ] **Step 3: 最小实现**（`KIND_CATALOG` 的闭合 `];` 之后、`#[cfg(test)]` 之前）

**`crates/lingtai-server/src/api/kind_catalog.rs`（提交 `c347724d`，逐字）**

```rust
/// 采集面的保留事件域：kind 首段落在域表里即返回该域（服务端自有的事件
/// kind 全部在这些域里，采集入口据此拒绝 writer 冒写）。逐字节比对——
/// 区分大小写、不 trim，与各读面的匹配同口径；`transcript` 无点，不在域表里。
pub(crate) fn reserved_capture_domain(kind: &str) -> Option<&'static str> {
    kind.split('.')
        .next()
        .and_then(|head| DOMAINS.iter().map(|d| d.id).find(|id| *id == head))
}
```

- [ ] **Step 4: 跑绿**

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --lib kind_catalog::tests`
Expected: `test result: ok.`（既有 5 条 + 新 2 条 = 7 条通过；落盘读数 `t1-green.raw`。测试二进制内嵌路径自检：`strings` 里本批检出路径 ×9、上一批 ×0）

- [ ] **Step 5: fmt**（clippy 与提交并入 Task 2 的 Step 5——判定函数在接线之前是死代码，`-D warnings` 下 `dead_code` 必红；不为中间态加 `#[allow]`。裁定 R-15-2）

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo fmt --all`
Expected: 无输出（rc=0）。此时单独跑 clippy 是红——`t1-clippy.raw`：`error: function reserved_capture_domain is never used`、rc=101（接线之后的读数见 Task 2 Step 5）

- [ ] **Step 6: 控制者自查补强（裁定 R-15-4）——应答文案的回显截断**（400 的应答原样回显 `kind`，而采集路由的请求体上限是 64 MiB：首段为 `memories` 的超长 kind 会让错误正文跟着放大。文案构造提成函数、回显截到 64 个字符；先写它的单元用例）

**`crates/lingtai-server/src/api/kind_catalog.rs`——文案构造函数（接在判定函数之后；代码尖端，逐字）**

```rust
/// 采集入口拒绝保留域 kind 的应答文案（协议层英文）：回显的 kind 截到
/// 64 个字符——它来自请求体（采集路由上限 64 MiB），错误正文不跟着放大。
pub(crate) fn reserved_capture_kind_msg(kind: &str, domain: &str) -> String {
    let mut shown: String = kind.chars().take(64).collect();
    if shown.chars().count() < kind.chars().count() {
        shown.push('…');
    }
    format!("kind uses a reserved event domain ({domain}): {shown}")
}
```

**`crates/lingtai-server/src/api/kind_catalog.rs`——单元用例（测试模块末尾；代码尖端，逐字）**

```rust
    /// 拒绝文案点名域与 kind；回显的 kind 截到 64 个字符——它来自请求体
    /// （采集路由上限 64 MiB），错误正文不跟着放大。
    #[test]
    fn reserved_capture_kind_msg_names_domain_and_truncates_kind() {
        let msg = reserved_capture_kind_msg("memories.rolled_back", "memories");
        assert_eq!(
            msg,
            "kind uses a reserved event domain (memories): memories.rolled_back"
        );

        let long = format!("memories.{}", "x".repeat(300));
        let msg = reserved_capture_kind_msg(&long, "memories");
        let head: String = long.chars().take(64).collect();
        assert_eq!(
            msg,
            format!("kind uses a reserved event domain (memories): {head}…")
        );
    }
```

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --lib kind_catalog::tests`
Expected（先红后绿）：红 = 编译错 `error[E0425]: cannot find function `reserved_capture_kind_msg` in this scope`（落盘读数 `t7-red-unit.raw`——2 处）；绿 = `test result: ok.` 9 条通过（落盘读数 `t7-green-unit.raw`——此时 Task 3 的静态守卫已在）；clippy `--all-targets -D warnings` rc=0（`t7-clippy.raw`）。提交并入 Task 2 的 Step 6

### Task 2: 采集入口接线与 REST 用例

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs:1037–1117`（handler 的 rustdoc 末尾 + 鉴权之后的保留域判定）
- Test: `crates/lingtai-server/tests/serve.rs:264` 之后（`capture_transcript_lands_in_table` 与 `capture_transcript_upserts_per_session` 之间 +1）、`crates/lingtai-server/tests/acl_matrix.rs:1173` 之后（`actor_header_still_effective_in_no_auth_mode` 之前 +1）

**Interfaces:**
- Consumes: Task 1 的 `super::kind_catalog::reserved_capture_domain`（Step 6 起另消费 `reserved_capture_kind_msg`）

- [ ] **Step 1: 写失败用例**（无鉴权信任态：全目录 + 全域表 + 目录外同域 kind → 400 零写入；writer kind → 204）

**`crates/lingtai-server/tests/serve.rs`（插在 `capture_transcript_lands_in_table` 之后；提交 `c347724d`，逐字）**

```rust
/// 采集面保留服务端自有的事件域：种类目录里的每个 kind、每个裸域名、以及
/// 目录里还没有的同域 kind 都被拒（400、正文点名域与 kind、零写入）；
/// writer 自有的 kind（带点、大小写与前导空白不折叠的形似值）照旧落库。
#[tokio::test]
async fn capture_rejects_server_owned_event_domains() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 目录与域表经端点取（集成测试够不着 serve 的 pub(crate) 常量）
    let catalog = json_body(get(&app, "/api/events/kinds").await).await;
    let listed = |key: &str, field: &str| -> Vec<String> {
        catalog[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v[field].as_str().unwrap().to_string())
            .collect()
    };
    let kinds = listed("kinds", "kind");
    let domains = listed("domains", "id");
    assert!(kinds.iter().any(|k| k == "memories.rolled_back"));
    assert!(domains.iter().any(|d| d == "ingest"));

    let e0 = count(dir.path(), "events");
    let mut reserved = kinds.clone();
    reserved.extend(domains.iter().cloned());
    // 目录里还没有的同域 kind 同样保留——按域判，不按 kind 清单
    let uncataloged = "memories.probe_not_in_catalog";
    assert!(!kinds.iter().any(|k| k == uncataloged));
    reserved.push(uncataloged.to_string());
    for kind in &reserved {
        let body = format!(r#"{{"kind":"{kind}","payload":{{"n":1}}}}"#);
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "kind {kind:?} 应被拒"
        );
        let text = body_string(resp.into_body()).await;
        let domain = kind.split('.').next().unwrap();
        assert!(
            text.contains(&format!("reserved event domain ({domain})")) && text.contains(kind),
            "kind {kind:?} 的正文应点名域与 kind，得 {text:?}"
        );
    }
    assert_eq!(count(dir.path(), "events"), e0, "保留域的 kind 零写入");

    // writer 自有的 kind 照旧落库：带点 / 大小写与前导空白不折叠的形似值
    for kind in ["tool.done", "Memories.rolled_back", " memories.rolled_back"] {
        let body = format!(r#"{{"kind":"{kind}","payload":{{"n":1}}}}"#);
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::NO_CONTENT,
            "kind {kind:?} 应落库"
        );
    }
    assert_eq!(count(dir.path(), "events"), e0 + 3);
}
```

**`crates/lingtai-server/tests/acl_matrix.rs`（插在「capture 事件 actor 同口径」那条用例的闭合 `}` 之后；提交 `c347724d`，逐字）**

```rust
/// 采集面保留服务端自有的事件域对每种身份一致：普通用户与超管各发一个
/// 保留域 kind 都是 400、不落行（判的是 kind 的属主，不是请求者的权限）。
#[tokio::test]
async fn capture_reserved_domain_rejected_for_writer_and_admin() {
    let dir = DataDir::new();
    let state = seeded_state(dir.path()).await;
    let lt = Arc::clone(&state.lt);
    let (app, ids) = multi_router(state).await;
    let recent = lt.store.list_recent_events(500).await.unwrap().len();

    for tok in [&ids.bob, &ids.root] {
        let resp = req(
            &app,
            "POST",
            "/api/capture",
            &auth_json(tok),
            r#"{"kind":"memories.rolled_back","payload":{"memory_id":"01PROBE"}}"#,
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "保留域 kind 应被拒");
        let text = body_string(resp).await;
        assert!(
            text.contains("reserved event domain (memories)"),
            "得 {text:?}"
        );
    }
    assert_eq!(
        lt.store.list_recent_events(500).await.unwrap().len(),
        recent,
        "保留域的 kind 零写入"
    );
    assert!(
        lt.store
            .list_events_by_kind("memories.rolled_back", 5)
            .await
            .unwrap()
            .is_empty()
    );
}
```

- [ ] **Step 2: 跑红**

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --test serve --test acl_matrix --no-fail-fast capture_`
Expected: 两条新用例 FAILED——`capture_rejects_server_owned_event_domains` 在第一条目录 kind 上得 204（`kind "memories.added" 应被拒`），`capture_reserved_domain_rejected_for_writer_and_admin` 得 204（`保留域 kind 应被拒`）；既有 7 条 `capture_` 用例照绿（serve 6 + acl_matrix 1；落盘读数 `t2-red.raw`）

- [ ] **Step 3: 最小实现**

**`crates/lingtai-server/src/api/memories.rs`——handler rustdoc 的末两行（`compact`）之后接三行**

```rust
/// 非 transcript 事件的 kind 不得落在服务端自有的事件域里（种类目录的
/// 域表，见 [`super::kind_catalog::reserved_capture_domain`]）——400 零
/// 写入，超管与无鉴权信任态同拒。
```

**`crates/lingtai-server/src/api/memories.rs`——`system_write_denied` 判定之后、`let actor = …` 之前（提交 `c347724d`，逐字）**

```rust
    // 服务端自有的事件域不对采集面开放（writer 冒写的行会进审计、订阅
    // 与投递面）；`transcript` 无点，不在域表里
    if let Some(domain) = super::kind_catalog::reserved_capture_domain(&ev.kind) {
        return error_response(anyhow::Error::new(CoreError::Invalid(format!(
            "kind uses a reserved event domain ({domain}): {}",
            ev.kind
        ))));
    }
```

- [ ] **Step 4: 跑绿**

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --test serve --test acl_matrix --no-fail-fast capture_`
Expected: 8 条通过（acl_matrix 1 + serve 7：既有 6 + 新 1；落盘读数 `t2-green.raw`）

- [ ] **Step 5: fmt / clippy / 提交**

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo fmt --all && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo clippy -p lingtai-server --all-targets -- -D warnings`
Expected: 无输出（rc=0；落盘读数 `t2-clippy.raw`）

```bash
git -C /private/tmp/lt-n15-wt add crates/lingtai-server/src/api/kind_catalog.rs crates/lingtai-server/src/api/memories.rs crates/lingtai-server/tests/serve.rs crates/lingtai-server/tests/acl_matrix.rs
git -C /private/tmp/lt-n15-wt commit -m "feat(server): 采集面保留服务端自有的事件域——判定函数 reserved_capture_domain（kind 首段落在种类目录域表里即返回该域：按域派生、逐字节比对）+ 采集入口接线（POST /api/capture 对非 transcript 事件命中答 400 零写入，超管与无鉴权信任态同拒）+ 单元用例两条（域表全表命中 / writer kind 放行）与 REST 用例两条（全目录 / 全域表 / 目录外同域 kind 被拒、writer kind 照落；普通用户与超管同拒）"
```

- [ ] **Step 6: 控制者自查补强（裁定 R-15-4）——handler 改走文案构造函数 + REST 截断断言**（先给无鉴权用例加断言：一个 309 字符的超长 kind——`memories.` + 300 个 x——→ 400、正文不足 160 字符、零写入）

**`crates/lingtai-server/src/api/memories.rs`——保留域判定（代码尖端，逐字；替换 Step 3 的那段）**

```rust
    // 服务端自有的事件域不对采集面开放（writer 冒写的行会进审计、订阅
    // 与投递面）；`transcript` 无点，不在域表里
    if let Some(domain) = super::kind_catalog::reserved_capture_domain(&ev.kind) {
        let msg = super::kind_catalog::reserved_capture_kind_msg(&ev.kind, domain);
        return error_response(anyhow::Error::new(CoreError::Invalid(msg)));
    }
```

**`crates/lingtai-server/tests/serve.rs`——无鉴权用例（代码尖端，逐字）**

```rust
/// 采集面保留服务端自有的事件域：种类目录里的每个 kind、每个裸域名、以及
/// 目录里还没有的同域 kind 都被拒（400、正文点名域与 kind、零写入）；
/// writer 自有的 kind（带点、大小写与前导空白不折叠的形似值）照旧落库。
#[tokio::test]
async fn capture_rejects_server_owned_event_domains() {
    let dir = DataDir::new();
    let app = build_router(test_state(dir.path()));

    // 目录与域表经端点取（集成测试够不着 serve 的 pub(crate) 常量）
    let catalog = json_body(get(&app, "/api/events/kinds").await).await;
    let listed = |key: &str, field: &str| -> Vec<String> {
        catalog[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v[field].as_str().unwrap().to_string())
            .collect()
    };
    let kinds = listed("kinds", "kind");
    let domains = listed("domains", "id");
    assert!(kinds.iter().any(|k| k == "memories.rolled_back"));
    assert!(domains.iter().any(|d| d == "ingest"));

    let e0 = count(dir.path(), "events");
    let mut reserved = kinds.clone();
    reserved.extend(domains.iter().cloned());
    // 目录里还没有的同域 kind 同样保留——按域判，不按 kind 清单
    let uncataloged = "memories.probe_not_in_catalog";
    assert!(!kinds.iter().any(|k| k == uncataloged));
    reserved.push(uncataloged.to_string());
    for kind in &reserved {
        let body = format!(r#"{{"kind":"{kind}","payload":{{"n":1}}}}"#);
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "kind {kind:?} 应被拒"
        );
        let text = body_string(resp.into_body()).await;
        let domain = kind.split('.').next().unwrap();
        assert!(
            text.contains(&format!("reserved event domain ({domain})")) && text.contains(kind),
            "kind {kind:?} 的正文应点名域与 kind，得 {text:?}"
        );
    }
    // 回显截断：超长 kind 的错误正文不跟着放大（kind 来自请求体）
    let long = format!("memories.{}", "x".repeat(300));
    let body = format!(r#"{{"kind":"{long}","payload":{{}}}}"#);
    let resp = post_json(&app, "/api/capture", &body).await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "超长 kind 应被拒");
    let text = body_string(resp.into_body()).await;
    assert!(
        text.contains("reserved event domain (memories)") && text.chars().count() < 160,
        "超长 kind 的错误正文应截断回显，得 {} 个字符",
        text.chars().count()
    );
    assert_eq!(count(dir.path(), "events"), e0, "保留域的 kind 零写入");

    // writer 自有的 kind 照旧落库：带点 / 大小写与前导空白不折叠的形似值
    for kind in ["tool.done", "Memories.rolled_back", " memories.rolled_back"] {
        let body = format!(r#"{{"kind":"{kind}","payload":{{"n":1}}}}"#);
        let resp = post_json(&app, "/api/capture", &body).await;
        assert_eq!(
            resp.status(),
            StatusCode::NO_CONTENT,
            "kind {kind:?} 应落库"
        );
    }
    assert_eq!(count(dir.path(), "events"), e0 + 3);
}
```

Run（红读数不带 `--no-fail-fast`——首个测试目标失败即停，读数里只有 serve 的汇总行；绿读数带）: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --test serve --test acl_matrix capture_`
Expected（先红后绿）：红 = `capture_rejects_server_owned_event_domains` 在 `serve.rs:317` 失败「超长 kind 的错误正文应截断回显，得 367 个字符」（serve 测试目标 0 passed; 1 failed；落盘读数 `t7-red-rest.raw`）；绿 = 8 条通过（acl_matrix 1 + serve 7；`t7-green-rest.raw`）；clippy rc=0（`t7-clippy.raw`）、`cargo fmt --all -- --check` 无差异

```bash
git -C /private/tmp/lt-n15-wt add crates/lingtai-server/src/api/kind_catalog.rs crates/lingtai-server/src/api/memories.rs crates/lingtai-server/tests/serve.rs
git -C /private/tmp/lt-n15-wt commit -m "fix(server): 采集面拒绝保留域 kind 的应答回显截到 64 个字符——kind 来自请求体（采集路由上限 64 MiB），错误正文不跟着放大；文案构造提成 reserved_capture_kind_msg + 单元用例（点名域与 kind、超长截断）与 REST 断言（超长 kind 的 400 正文不足 160 字符、零写入）；控制者自查补强"
```

### Task 3: 静态守卫——`capture_event` 的生产调用点唯一

**Files:**
- Modify: `crates/lingtai-server/src/api/kind_catalog.rs`（测试模块 +1）

**Interfaces:**
- Consumes: 无（读 `crates/*/src` 源码树）
- Produces: `capture_event_has_a_single_production_call_site`——`crates/*/src` 下 `capture_event(` 恰两处（`lingtai-mcp/src/direct.rs` 的定义 ×1、`lingtai-server/src/api/memories.rs` 的调用 ×1）

- [ ] **Step 1: 写用例**（Task 1 两条用例之后）

**`crates/lingtai-server/src/api/kind_catalog.rs`（代码尖端，逐字）**

```rust
    /// `capture_event` 的生产调用点唯一 = serve 的采集 handler（保留域的
    /// 判定在那里）：`crates/*/src` 下恰两处——定义与调用。测试与示例
    /// 目录不在扫描面里。
    #[test]
    fn capture_event_has_a_single_production_call_site() {
        fn rs_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read_dir") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    rs_files(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
        let mut files = Vec::new();
        for entry in std::fs::read_dir(&crates).expect("read_dir") {
            let src = entry.expect("entry").path().join("src");
            if src.is_dir() {
                rs_files(&src, &mut files);
            }
        }
        files.sort();
        // 针在运行时拼——源码里不出现连续字面量，本文件不把自己数进去
        let needle = ["capture_", "event("].concat();
        let hits: Vec<String> = files
            .iter()
            .filter_map(|f| {
                let src = std::fs::read_to_string(f).expect("read_to_string");
                let n = src.matches(needle.as_str()).count();
                (n > 0).then(|| format!("{}×{n}", f.strip_prefix(&crates).expect("前缀").display()))
            })
            .collect();
        assert_eq!(
            hits,
            [
                "lingtai-mcp/src/direct.rs×1",
                "lingtai-server/src/api/memories.rs×1"
            ]
        );
    }
```

- [ ] **Step 2: 跑绿**（守卫钉的是基线既有事实——基线上就该绿；判别力由变异 `S-M9` / `S-M10` 给。**没有落盘的修前红证据，但有两轮仪器红**，如实记：首跑 `left: []`〔`t3-green.raw`——针拼成了 `captureevent(`，漏下划线〕；修针后 `left` 多出 `lingtai-mcp/tests/direct.rs×13`〔`t3-green2.raw`——扫描面递归进了全部子目录〕；收窄到 `<crate>/src` 后 8 passed〔`t3-green3.raw`〕）

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --lib kind_catalog::tests`
Expected: `test result: ok.`（8 条通过；裁定 R-15-4 的文案用例加进来之后是 9 条）

- [ ] **Step 3: fmt / clippy / 提交**

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo fmt --all && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo clippy -p lingtai-server --all-targets -- -D warnings`
Expected: 无输出（rc=0；落盘读数 `t3-clippy.raw`）

```bash
git -C /private/tmp/lt-n15-wt add crates/lingtai-server/src/api/kind_catalog.rs
git -C /private/tmp/lt-n15-wt commit -m "test(server): 静态守卫——capture_event 的生产调用点唯一（crates/*/src 下恰两处：lingtai-mcp 的定义与 serve 采集 handler 的调用；针在运行时拼、守卫所在文件不把自己数进去）"
```

### Task 4: 代码注释随动（三处「命名空间对采集开放」的现状描述 + 两个指针）

**Files:**
- Modify: `crates/lingtai-server/src/webhook_sched.rs:5–6` `:316–318`、`crates/lingtai-mcp/src/direct.rs:447`、`crates/lingtai-mcp/src/lib.rs:317`

- [ ] **Step 1: 逐处替换**（只动注释）

| 位置 | 改前 | 改后 |
|---|---|---|
| `webhook_sched.rs:6` 模块注释 | `kind——kind 命名空间对 MCP capture 开放）→ 逐条 POST 外发。` | `kind——订阅方可以写目录里还没有的 kind）→ 逐条 POST 外发。` |
| `webhook_sched.rs:317–318` `kind_matches` 的 rustdoc | `精确。容未知 kind（命名空间对 MCP capture 开放——不在订阅内的直接`／`不匹配）。` | `精确。容未知 kind（订阅方写了目录里没有的 kind 不报错——不在订阅内`／`的直接不匹配）。` |
| `lingtai-mcp/src/direct.rs:447` `capture_event` 的 rustdoc | `/// - 其余 kind → 落 events，actor 取入参。` | `/// - 其余 kind → 落 events，actor 取入参（kind 不在本函数校验：采集入口`／`///   在 serve 的 REST handler，服务端自有的事件域在那里拒）。` |
| `lingtai-mcp/src/lib.rs:317` `SessionCaptureEvent` 的 rustdoc | `/// REST `POST /api/capture` 的载荷类型（经 [`capture_event`] 入库）。` | `/// REST `POST /api/capture` 的载荷类型（经 [`capture_event`] 入库；非`／`/// transcript 的 kind 不得落在服务端自有的事件域里——serve 的采集入口拒）。` |

- [ ] **Step 2: 核格式与守卫**

Run: `cd /private/tmp/lt-n15-wt && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo fmt --all -- --check && CARGO_TARGET_DIR=/private/tmp/lt-n15-target cargo test -p lingtai-server --lib kind_catalog::tests`
Expected: fmt 无差异；静态守卫照绿（8 条通过；落盘读数 `t4-guard.raw`——注释里写的是 `capture_event` 不带括号，守卫的针是 `capture_event(`）；clippy `--all-targets -D warnings` rc=0（`t4-clippy.raw`）

- [ ] **Step 3: 提交**

```bash
git -C /private/tmp/lt-n15-wt add crates/lingtai-server/src/webhook_sched.rs crates/lingtai-mcp/src/direct.rs crates/lingtai-mcp/src/lib.rs
git -C /private/tmp/lt-n15-wt commit -m "docs(code): 「kind 命名空间对采集开放」的现状描述随动——webhook 订阅面两处改为「订阅方可以写目录里还没有的 kind」，capture_event 与 SessionCaptureEvent 的 rustdoc 各留一行指针（kind 校验在 serve 的采集入口）；只动注释"
```

### Task 5: 文档随动

**Files:**
- Modify: `docs/api.md` `docs/api.zh-CN.md`（路由表 `/api/capture` 行 + Capture 段 +1 条）、`docs/architecture.md` `docs/architecture.zh-CN.md`（已知边界句改写）、`docs/frozen-contracts.md` `docs/frozen-contracts.zh-CN.md`（第一份清单 + 第 21 条）、`docs/deployment.md` `docs/deployment.zh-CN.md`（升级须知 +1 条，插在 2026-12-19「写面拒绝保留的提案指针批」那条之前）、`docs/milestones.md` `docs/milestones.zh-CN.md`（本批行，插在批 N 十四级那行之前）、`CLAUDE.md`（关键结构决策「回滚留痕」条的末句）、`docs/specs/README.md`（索引状态——收口时）

文档块逐字取自 HEAD 的文档行（回显截断的措辞随裁定 R-15-4 补入 api 与冻结契约两语——提交 `21155a66`）。

- [ ] **Step 1: `docs/api.md`**

路由表 `/api/capture` 行（`:49`）在 `kept for large one-shot imports` 之后接一个分句；Capture 段（`:127`）在 `kind="transcript"` 那条之后加一条：

```markdown
; since 2026-12-22 a non-transcript kind whose first dot-separated segment is a server-owned event domain is refused — `400`, zero writes
```

```markdown
- for any other `kind` the event is appended to the ledger as the requester's own (payload free-form, actor = the requester). Since 2026-12-22 a kind whose first dot-separated segment is a server-owned event domain — the kind catalog's 16 domains (`memories`, `memory`, `dream`, …; the rule is derived from the domain table, so a kind the catalog does not list yet is refused too) — is refused: `400` with `{"error": "kind uses a reserved event domain (<domain>): <kind>"}` (the echoed kind is cut at 64 characters) and nothing is written, for every requester (super admins and the unauthenticated trust state included). The match is byte-exact (case- and whitespace-sensitive): `Memories.rolled_back` is still a writer-chosen kind;
```

- [ ] **Step 2: `docs/api.zh-CN.md`**

```markdown
；2026-12-22 起 kind 首个点分段落在服务端自有的事件域里的非 transcript 事件被拒——`400`、零写入
```

```markdown
- 其它 `kind` 的事件以请求者本人的名义追加进底账（payload 自由形态，actor = 请求者）。2026-12-22 起 kind 的首个点分段落在服务端自有的事件域里（种类目录的 16 个域：`memories` / `memory` / `dream` / …；按域表派生——目录里还没有的同域 kind 同样拒）即拒：`400`、正文 `{"error": "kind uses a reserved event domain (<域>): <kind>"}`（回显的 kind 截到 64 个字符）、零写入，对任何请求者一致（超管与无鉴权信任态同拒）。比对逐字节（区分大小写、不 trim）：`Memories.rolled_back` 仍是 writer 自有的 kind；
```

- [ ] **Step 3: `docs/architecture.md` `:1634` 与 `docs/architecture.zh-CN.md` `:1550`——已知边界句改写**（所在条目「归档行：恢复是回滚…」的末句；改前取自基线 `e801e09f`）

改前（EN）：The events table itself is open to writers: `POST /api/capture` does not validate the kind of a non-transcript event, so a writer can append a forged `memories.rolled_back` row (signed as themselves) that reaches the audit whitelist, `/api/events`, webhook deliveries (empty and `memories.*` subscriptions — that face already received such rows before the event kind existed) and MCP notifications — read an audit row as the lead and the version chain as the fact (known gap; closing it means reserving the server-owned kind domains on the capture face).

```markdown
The events table is open to writers for writer-chosen kinds only: since 2026-12-22 `POST /api/capture` refuses a non-transcript kind whose first dot-separated segment is a server-owned event domain (the kind catalog's domain table — the rule is derived from the table, so a kind the catalog does not list yet is refused too) with `400` and zero writes, for every requester; the match is byte-exact, so `Memories.rolled_back` lands as a writer-chosen kind that no reader mistakes for a server event. Forged rows that predate the rule stay in the ledger — read an audit row as the lead and the version chain as the fact.
```

改前（ZH）：events 表本身对 writer 开放：`POST /api/capture` 不校验非 transcript 事件的 kind，writer 能写一条伪造的 `memories.rolled_back` 行（署名是本人）——它进审计白名单、`/api/events`、Webhook 投递（空订阅与 `memories.*` 通配——这个事件 kind 出现之前这一面就收得到这种行）与 MCP 订阅通知；审计行当线索、版本链当事实（已知边界；补法是采集面保留服务端自有的事件域）。

```markdown
events 表对 writer 只开放 writer 自有的 kind：2026-12-22 起 `POST /api/capture` 拒绝首个点分段落在服务端自有的事件域里的非 transcript kind（种类目录的域表——按域表派生，目录里还没有的同域 kind 同样拒），`400` 零写入，对任何请求者一致；比对逐字节，`Memories.rolled_back` 落库为 writer 自有 kind、任何读面都不会把它当成服务端事件。规则之前落库的伪造行留在底账里——审计行当线索、版本链当事实。
```

- [ ] **Step 4: `docs/frozen-contracts.md` `:53` 之后、`docs/frozen-contracts.zh-CN.md` `:46` 之后——第 21 条**

```markdown
21. **Announced wire tightening on the capture face** (2026-12-22, the capture-kind-namespace batch): `POST /api/capture` with a non-transcript `kind` whose first dot-separated segment is a server-owned event domain (the kind catalog's domain table — `memories`, `memory`, `dream`, …; derived from the table, so a kind the catalog does not list yet is refused too) now answers `400` with `{"error": "kind uses a reserved event domain (<domain>): <kind>"}` (the echoed kind is cut at 64 characters) and nothing is written — for every requester, super admins and the unauthenticated trust state included. Beforehand such a request appended the row as the requester's own event, and it reached the audit list, `/api/events`, webhook deliveries and MCP notifications. `kind="transcript"` and writer-chosen kinds outside the domain table are unchanged (the match is byte-exact — case- and whitespace-sensitive). No config key, no migration: forged rows that predate the upgrade stay in the ledger — read an audit row as the lead and the version chain as the fact. Record: `docs/specs/2026-12-22-capture-kind-namespace.md`.
```

```markdown
21. **采集面的预告性收紧**（2026-12-22，批 N 十五级 采集面保留服务端自有的事件域）：`POST /api/capture` 的非 transcript `kind` 首个点分段落在服务端自有的事件域里（种类目录的域表——`memories` / `memory` / `dream` / …；按域表派生，目录里还没有的同域 kind 同样拒）时改答 `400`、正文 `{"error": "kind uses a reserved event domain (<域>): <kind>"}`（回显的 kind 截到 64 个字符）、零写入——对任何请求者一致，超管与无鉴权信任态也不例外。此前这类请求以请求者本人的事件落库，进审计列表、`/api/events`、Webhook 投递与 MCP 订阅通知。`kind="transcript"` 与域表之外的 writer 自有 kind 不变（比对逐字节——区分大小写与空白）。无配置键、无迁移：升级之前落库的伪造行留在底账里——审计行当线索、版本链当事实。记档：`docs/specs/2026-12-22-capture-kind-namespace.md`。
```

- [ ] **Step 5: `docs/deployment.md` `:139` 之前、`docs/deployment.zh-CN.md` `:139` 之前——升级须知**

```markdown
- **Upgrade note — 2026-12-22, the capture-kind-namespace batch**: no config key, tool name, parameter, or event kind changed and nothing fails at startup, but one announced tightening takes effect ([frozen-contracts.md](frozen-contracts.md) item 21): `POST /api/capture` with a non-transcript `kind` whose first dot-separated segment is a server-owned event domain (the kind catalog's 16 domains) now answers `400` and nothing is written — for every requester, super admins included; beforehand the row was appended as the requester's own event and reached the audit list, `/api/events`, webhook deliveries and MCP notifications. A client that only sends `kind="transcript"` (the CLI's `session ingest` / `session flush`, the hooks) or writer-chosen kinds outside those domains is unaffected. No data is migrated: forged rows that predate the upgrade stay in the ledger.
```

```markdown
- **升级须知——2026-12-22，采集面保留服务端自有的事件域批**：没有增删配置键、工具名、参数与事件种类，启动不会失败，但有一处通告式收紧生效（破例记档见 [frozen-contracts.zh-CN.md](frozen-contracts.zh-CN.md) 第 21 条）：`POST /api/capture` 的非 transcript `kind` 首个点分段落在服务端自有的事件域里（种类目录的 16 个域）时改答 `400`、零写入——对任何请求者一致，超管也不例外；此前这类行以请求者本人的事件落库，进审计列表、`/api/events`、Webhook 投递与 MCP 订阅通知。只发 `kind="transcript"` 的客户端（CLI 的 `session ingest` / `session flush`、hooks）与发域外自定义 kind 的客户端不受影响。不做数据迁移：升级之前落库的伪造行留在底账里。
```

- [ ] **Step 6: `docs/milestones.md` `:249` 之前、`docs/milestones.zh-CN.md` `:240` 之前——本批行**（读数由 `docs_fix_close.py` 从 `gate.json` 取；行文与本节同一来源 `gen_plan.milestone_rows()`）

```markdown
| capture-kind-namespace | batch N tier 15: the capture face reserves the server-owned event domains — `POST /api/capture` refuses a non-transcript kind whose first dot-separated segment is in the kind catalog's domain table (16 domains; derived from the table — a kind the catalog does not list yet is refused too) with `400` and zero writes, for every requester (super admins and the unauthenticated trust state included); byte-exact match, so lookalikes stay writer-chosen kinds; the echoed kind is cut at 64 characters; the judgment sits in the serve handler (the single production call site of `capture_event`, pinned by a static guard), `lingtai-mcp` untouched; no new endpoint, no DTO change, no migration; spec `docs/specs/2026-12-22-capture-kind-namespace.md` | <收口时填：合入状态与门读数> |
```

```markdown
| 采集面保留服务端自有的事件域（capture-kind-namespace） | 批 N 十五级：采集面保留服务端自有的事件域——`POST /api/capture` 对 kind 首个点分段落在种类目录域表里的非 transcript 事件答 `400` 零写入（16 个域；按域表派生——目录里还没有的同域 kind 同样拒），对任何请求者一致（超管与无鉴权信任态同拒）；比对逐字节，形似值仍是 writer 自有的 kind；应答回显的 kind 截到 64 个字符；判定落在 serve 的采集 handler（`capture_event` 的唯一生产调用点——静态守卫钉住），`lingtai-mcp` 不动；没有新端点、没有 DTO 扩形、没有迁移；规格 `docs/specs/2026-12-22-capture-kind-namespace.md` | <收口时填：合入状态与门读数> |
```

- [ ] **Step 7: `CLAUDE.md` `:71`——末句替换**

改前：`事件 kind 的命名空间对 `POST /api/capture` 开放——服务端自有的 kind 能被 writer 冒写（已知边界）。`
改后：`服务端自有的事件域（种类目录的域表）对 `POST /api/capture` 保留——kind 首段落在域表里的非 transcript 事件答 400 零写入，超管同拒（按域派生、不手抄清单；`capture_event` 的生产调用点唯一 = serve 的采集 handler）。`

- [ ] **Step 8: 提交**

```bash
git -C /private/tmp/lt-n15-wt add docs/api.md docs/api.zh-CN.md docs/architecture.md docs/architecture.zh-CN.md docs/frozen-contracts.md docs/frozen-contracts.zh-CN.md docs/deployment.md docs/deployment.zh-CN.md CLAUDE.md
git -C /private/tmp/lt-n15-wt commit -m "docs: 批 N 十五级文档——api 两语（路由行与 capture 段）、architecture 两语（已知边界句改写为「events 表对 writer 只开放 writer 自有的 kind」）、冻结契约两语第 21 条、deployment 两语升级须知、CLAUDE.md 关键结构决策末句；本提交只动 docs/ 与 CLAUDE.md，没有用例读取"
```

### Task 6: 门、变异与审查链（读数由脚本从落盘文件读出；口径与逐条表见规格 §六）

- [ ] **Step 1: 变异核验**（变异检出 `/private/tmp/lt-n15-mut`〔detached 在代码尖端〕、缓存 `/private/tmp/lt-n15-target-mut`；每条变异在一个新检出上做，基线先干跑一轮）

为什么在代码尖端 `50d291b2` 上整批重跑过：首轮读数取在 `f291cd23` 上，其后自查补强（裁定 R-15-4——应答回显截断）改了实现——在跑的批停掉、变异检出还原、旧读数另存 `mut-old-f291cd23/`（6 份 `.out`，不计）；从基线起整批重跑 14 条（含针对截断的三条 S-M12 / S-M13 / S-M14）。

| 编号 | 变异 | 杀点 |
|---|---|---|
| S-M1 | handler 去掉保留域判定（回到基线行为） | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M2 | handler 的 CoreError::Invalid → CoreError::Stale（409） | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M3 | handler 把错误的域传给文案（正文点名别的域） | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1196`（得 "{\"error\":\"kind uses a reserved event domain (unkno）、`serve.rs:306`（kind "memories.added" 的正文应点名域与 kind，得 "{\"error\":\"kind） |
| S-M4 | 判定函数手抄两个域（memories / memory） | 单元「域表全表命中」：`kind_catalog.rs:619`（`conflicts` 裸域名）；REST 无鉴权用例：`serve.rs:299`（`conflicts.opened` 应被拒） |
| S-M5 | 判定函数拿整串 kind 比域 id | 单元「域表全表命中」：`kind_catalog.rs:625`（memories.probe）；REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M6 | 判定函数改按目录的精确 kind 清单 | 单元「域表全表命中」：`kind_catalog.rs:620`（`memories` 裸域名）；REST 无鉴权用例：`serve.rs:299`（`memories` 应被拒） |
| S-M7 | 判定函数大小写不敏感 | 单元「writer kind 放行」：`kind_catalog.rs:645`（`Memories.rolled_back`）；REST 无鉴权用例：`serve.rs:328`（`Memories.rolled_back` 应落库） |
| S-M8 | 判定函数先 trim | 单元「writer kind 放行」：`kind_catalog.rs:645`（` memories.rolled_back`）；REST 无鉴权用例：`serve.rs:328`（` memories.rolled_back` 应落库） |
| S-M9 | 静态守卫的扫描面缩到 lingtai-server | 静态守卫：`kind_catalog.rs:687`（得 ["lingtai-server/src/api/memories.rs×1"]） |
| S-M10 | 在 lingtai-dream 的 lib.rs 顶部加一行含针的注释 | 静态守卫：`kind_catalog.rs:683`（得 ["lingtai-dream/src/lib.rs×1", "lingtai-mcp/src/direct.rs×1", "lingt） |
| S-M11 | handler 的判定只在 transcript 分支生效 | REST 无鉴权用例 / REST 有身份用例：`acl_matrix.rs:1194`（保留域 kind 应被拒）、`serve.rs:299`（`memories.added` 应被拒） |
| S-M12 | handler 绕开文案构造函数（原样回显 kind，不截断） | REST 无鉴权用例：`serve.rs:317`（超长 kind 的错误正文应截断回显，得 367 个字符） |
| S-M13 | 文案构造函数不截断 | 单元「文案截断」：`kind_catalog.rs:705`（得 "kind uses a reserved event domain (memories): memories.xxxxxxxxxxxx）；REST 无鉴权用例：`serve.rs:317`（超长 kind 的错误正文应截断回显，得 367 个字符） |
| S-M14 | 文案构造函数截断位数错（63） | 单元「文案截断」：`kind_catalog.rs:705`（得 "kind uses a reserved event domain (memories): memories.xxxxxxxxxxxx） |

仪器红两处（都在出判决前或出判决时拦下，如实记）：① 判决器把「恰两条汇总行」写死给所有判据——`catalog` 判据只有一个测试目标，基线即 ERROR，改成按判据给期望条数；② `S-M9` 首版变异体是空操作（用「路径字符串含 `lingtai-server`」收窄扫描面，而 `crates` 路径本身含这个目录名——manifest 在 `crates/lingtai-server`、拼 `../../crates`）——独立核实后改成按目录项的文件名收窄，同一尖端上只补跑这一条 → killed。

Expected: 14 条全部 killed；20 份判据读数逐条对上预期表（用例名 + 杀点位置 + 断言消息——`mut_expect.py` 交叉断言），基线全绿（catalog 9 passed、rest 8 passed）；读数 `mut/verdicts-run1.json`（13 条）+ `mut/verdicts.json`（`S-M9` 补跑）→ `mut/summary.json`

- [ ] **Step 2: 全量门**

Run: `set -a; source /tmp/lt-n15-ctrl/pg.env; set +a; cd /private/tmp/lt-n15-wt && LINGTAI_TEST_ALL_LOG=/tmp/lt-n15-ctrl/test-all-1.raw CARGO_TARGET_DIR=/private/tmp/lt-n15-target scripts/test-all.sh`（后台；跑前 `pgbusy.py` 只读查占用）
Expected: 日志尾行 `== test-all EXIT rc=0 ==`（落盘读数 `test-all-1.raw`：**2531 / 0 / 102**、ALL PASS；四段 564 / 24 / 21 / 1 秒、总计 610 秒；起跑瞬间宿主 load1 读数 8.65——脚本自带的负载告警是提示性的〔占用来自系统进程，不是本会话的〕，并行的全量只有本会话这一轮，全程无假红。较上一校准 2525 / 0 / 102 净增 6 例——单元 3 条 + 静态守卫 1 条 + REST 2 条；测试目标数不变〔新用例都落在既有测试目标里〕）

- [ ] **Step 2b: accept-m3**（冻结契约档案「门槛」第 1 条——每批都跑，裁定 R-15-3；DSN 运行时从 `scripts/test-all.sh` 抽取进变量，不进任何文件）

Run: `cd /private/tmp/lt-n15-wt && scripts/accept-m3.sh`（后台；读数落 `/tmp/lt-n15-ctrl/accept-1.out`）
Expected: `ALL PASS`（落盘读数 `accept-1.out`：（提示：pg_dump 不在 PATH——段 B 快照与灾备冒烟断言将 SKIP（两者依赖 pg_dump））；（提示：pg_restore 不在 PATH——段 B 灾备冒烟断言将 SKIP（仅它依赖 pg_restore））；SKIP(B PG 快照): pg_dump 不在 PATH——快照与灾备冒烟断言跳过（已核对启动 warn）；尾行 ALL PASS）

- [ ] **Step 3: 审查链**（规格 §六 的审查链段与本节同一来源——`close_notes.md` 的 `REVIEW_CHAIN` 段）

（收口时填——整分支终审、修复波次与定向复审回来之后，从 `close_notes.md` 的 `REVIEW_CHAIN` 段读）

- [ ] **Step 4: 收口提交**（里程碑两语行、testing 两语校准句 2531 / 0 / 102、规格状态头与 §六、规格索引状态、本计划的读数——都由脚本从落盘读数生成）

```bash
git -C /private/tmp/lt-n15-wt add docs/
git -C /private/tmp/lt-n15-wt commit -m "收口时填"
```

## 自检（落笔时；收口时由生成器重新装配——代码块与读数逐字取自提交与落盘文件）

- 规格覆盖：§二-1 按域保留 → Task 1；§二-2 / §二-4 serve 边界判与应答（含回显截断——裁定 R-15-4）→ Task 1 Step 6 与 Task 2 Step 6；§二-5 四层守卫 → Task 1 / 2 / 3；§三 的注释随动（「命名空间对采集开放」不再成立）→ Task 4；对外契约收紧的通告 → Task 5；§四 的门与变异 → Task 6。
- 占位扫描：收口前 Task 5 Step 6 的里程碑状态格与 Task 6 的审查链是占位（标注「收口时填」），按仓内惯例从落盘读数填；生成器的假读数模式拒绝落盘。
- 类型一致：`reserved_capture_domain(&str) -> Option<&'static str>` 与 `reserved_capture_kind_msg(&str, &str) -> String` 在 Task 1 定义、Task 2 的采集 handler 以 `super::kind_catalog::` 前缀调用；REST 用例名与规格 §四 一致（R-15-1 去掉了单元层的第三条）。
- 期望条数对读数：每条「跑红 / 跑绿」的期望行写明落盘读数的文件名与条数（任务审查指出过手写期望行与读数脱节——裁定 R-15-5 起由生成器装配）。
