# 批 N 三级（单条 GET quiet 回填目标置顶位 + 应用提案审计带置顶位）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** REST 单条 GET 缺省路径在提案行上回填目标置顶位（目标 quiet 读，不触目标行 recency）；应用提案的两类审计事件带「目标当时已置顶」位；详情页撤掉对目标行的两次自取。

**Architecture:** 回填落在 handler 层（与列表面同层、同语义），`MemoryDto` 零改动；审计位取 apply 返回的目标行（两后端的应用语句都不动 `pinned`）；前端弹框前重取改读提案行自身。

**Tech Stack:** Rust（axum handler + 记忆服务 + 集成测试）；原生 ES Module 前端（零构建链）；`scripts/ui-verify.sh`（playwright-core 无头 Chromium）。

**Spec:** `docs/archive/specs/2026-12-18-pinned-quiet-backfill.md`

## Global Constraints

- 零 schema、零新依赖、零 i18n 键；wire 与事件 payload 只 additive（提案行在 REST 单条 GET 缺省路径多一键；其余面零漂移）。
- 注释 ≤3 行 rustdoc、不写里程碑编号考古注释。
- 不在工作树里建 `target/`；cargo 一律带 `CARGO_TARGET_DIR=/private/tmp/lt-n3-target` 与 `--manifest-path /private/tmp/lt-n3-wt/Cargo.toml`，不 `cd`。
- git 一律 `git -C /private/tmp/lt-n3-wt …`，不设 `GIT_DIR`；每次提交后核对分支、父提交与 status。
- 提交信息中文；不推送、不合并。
- 代码块按「锚点整行恰一次」机械套用（替换 / 插入 / 文末追加）；锚点对 `419c6f1a` 的行号仅作导航。

---

### Task 1: 服务端回填 + 审计位 + 两条集成测试

**Files:**
- Test: `crates/lingtai-server/tests/proposals.rs`（文末追加）
- Test: `crates/lingtai-memory/tests/proposals.rs`（文末追加）
- Modify: `crates/lingtai-server/src/api/memories.rs:49-58`（rustdoc）、`:80-86`（缺省分支）
- Modify: `crates/lingtai-memory/src/service.rs:227-242`
- Modify: `crates/lingtai-mcp/src/lib.rs:110-112`（字段 rustdoc）、`:577-579`（事件键域注释）

**Interfaces:**
- Consumes: 既有契约 `StoreBackend::get_memory_quiet(&self, id) -> anyhow::Result<Option<Memory>>`（行不在答 `Ok(None)`）。
- Produces: REST `GET /api/memories/{id}` 缺省路径——带提案指针的行多一键 `proposal_target_pinned: bool`；事件 `memory.edit_applied` / `memory.deprecate_applied` payload 多一键 `target_pinned: bool`。

- [ ] **Step 1: server 集成测试（文末追加）**

```rust
/// 单条 GET 缺省路径在提案行上回填目标置顶位（详情页的依据）：目标走
/// quiet 读（目标行 recency 不动）、目标行不在按 `false`；普通行与
/// `?at=` 历史读不带键。
#[tokio::test]
async fn get_annotates_proposal_target_pinned() {
    let dir = DataDir::new();
    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);

    let t = make_target(&app, "单条回填验证的原始正文内容，长度足够通过校验").await;

    // 普通行不带键
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("proposal_target_pinned").is_none(), "普通行不带该键");

    // 目标置顶 + 提案落库 → 单条 GET 提案行带 true
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":true}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
    let resp = propose_edit(&app, &t, "单条回填的提案修改内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
    let p = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 基线取在所有会改目标行的操作之后：再缺省 GET 目标一次触 recency
    bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{t}"), "").await;
    let before = lt
        .store
        .get_memory_quiet(&t)
        .await
        .unwrap()
        .expect("目标行在场")
        .last_accessed_at;
    assert!(before.is_some(), "基线：目标行 last_accessed_at 已置");

    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{p}"), "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["proposal_kind"], "edit");
    assert_eq!(v["proposal_target_pinned"], true, "置顶目标 → true");

    // 目标行 recency 不动（quiet 读）；时间戳纳秒精度，被触则必变
    let after = lt
        .store
        .get_memory_quiet(&t)
        .await
        .unwrap()
        .unwrap()
        .last_accessed_at;
    assert_eq!(after, before, "读提案行不触目标行的 last_accessed_at");

    // 目标取消置顶 → false
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "PATCH",
        &format!("/api/memories/{t}"),
        r#"{"pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "取消置顶 PATCH → 200");
    let v =
        json_body(bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{p}"), "").await).await;
    assert_eq!(v["proposal_target_pinned"], false, "非置顶目标 → false");

    // `?at=` 历史读不带键（现值标注不进历史读）；未来时刻命中当前行
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{p}?at=2999-01-01T00:00:00Z"),
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert!(v.get("proposal_target_pinned").is_none(), "as-of 不带键");
    assert!(v.get("as_of").is_some(), "as-of 读带 as_of 键");

    // 目标行不在（抹除后的存储态——测试直连库，照抹除的顺序先删版本链
    // 再删行：NO ACTION 外键下先删行会被拒）→ false
    let conn = rusqlite::Connection::open(dir.path().join("lingtai.db")).unwrap();
    conn.execute(
        "DELETE FROM memory_versions WHERE memory_id = ?1",
        rusqlite::params![t],
    )
    .unwrap();
    conn.execute("DELETE FROM memories WHERE id = ?1", rusqlite::params![t])
        .unwrap();
    drop(conn);
    let v =
        json_body(bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{p}"), "").await).await;
    assert_eq!(v["proposal_target_pinned"], false, "目标行不在 → false");
}
```

- [ ] **Step 2: memory 集成测试（文末追加）**

```rust
/// applied 事件带「目标当时已置顶」位：置顶目标上的提案只有人工批准才会
/// 应用（自动审的置顶门），事件上 `target_pinned: true` 即越过置顶保护的
/// 留痕；两类提案同形。
#[tokio::test]
async fn applied_events_carry_target_pinned() {
    let dir = tempdir();
    let lt = lt(&dir);

    // 置顶目标上的 edit 提案：人工批准 → edit_applied 带 true
    let pinned_t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    pin(&lt, &pinned_t).await;
    let p = lt
        .propose_edit(
            &pinned_t.id,
            &patch("置顶目标的人工批准改写正文十个字"),
            "agent",
            "via MCP",
        )
        .await
        .unwrap();
    let out = lt
        .set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准")
        .await
        .unwrap();
    assert_eq!(out.id, pinned_t.id, "apply 返回目标行");
    assert!(out.pinned, "应用不动置顶位");
    let applied = events(&lt, "memory.edit_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].1["target_pinned"], true, "置顶目标 → true");

    // 未置顶目标上的 deprecate 提案：人工批准 → deprecate_applied 带 false
    let plain_t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    let p = lt
        .propose_deprecate(&plain_t.id, "已被新结论取代，长度足够通过校验", "agent")
        .await
        .unwrap();
    let out = lt
        .set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准")
        .await
        .unwrap();
    assert_eq!(out.status, MemoryStatus::Conflict, "deprecate apply 置冲突");
    let applied = events(&lt, "memory.deprecate_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].1["target_pinned"], false, "未置顶目标 → false");
}
```

- [ ] **Step 3: 跑两条测试 → 红**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n3-target cargo test --manifest-path /private/tmp/lt-n3-wt/Cargo.toml -p lingtai-memory --test proposals applied_events_carry_target_pinned
CARGO_TARGET_DIR=/private/tmp/lt-n3-target cargo test --manifest-path /private/tmp/lt-n3-wt/Cargo.toml -p lingtai-server --test proposals get_annotates_proposal_target_pinned
```

Expected: 两条均 FAIL——memory 侧 `target_pinned` 为 `null`（`assert_eq!(Value::Null, true)`）；server 侧 `proposal_target_pinned` 为 `null`。

- [ ] **Step 4: 实现（三文件五处）**

4a. `crates/lingtai-server/src/api/memories.rs`——rustdoc 的这 3 行（恰一次）：

```rust
/// 不存在）。缺省（无 at）走 `lt.get` 触 recency——现状零漂移；at 在场
/// → as-of 历史读（`get_memory_as_of`，quiet——历史读不触
/// last_accessed_at，沿 versions 面惯例），响应在 DTO 之上 additive 组装
```

替换为：

```rust
/// 不存在）。缺省（无 at）走 `lt.get` 触本行 recency；带提案指针的行在
/// DTO 上 additive 回填 `proposal_target_pinned`（目标 quiet 读——不触目标
/// 行 recency；目标已删按 `false`；与列表面同一语义）。at 在场 → as-of
/// 历史读（`get_memory_as_of`，quiet——历史读不触 last_accessed_at，沿
/// versions 面惯例；不带回填），响应在 DTO 之上 additive 组装
```

4b. 同文件——缺省分支的这 5 行（恰一次）：

```rust
        // 缺省分支：现状零改动（lt.get 触 recency + 纯 DTO 响应）
        None => match st.lt.get(&id).await {
            Ok(Some(m)) => {
                if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                    return d.rest();
                }
                (StatusCode::OK, Json(to_dto(&m))).into_response()
```

替换为：

```rust
        // 缺省分支：lt.get 触本行 recency；提案行在 DTO 上回填目标置顶位
        None => match st.lt.get(&id).await {
            Ok(Some(m)) => {
                if let Some(d) = guard.denied(&m.scope, Role::Reader) {
                    return d.rest();
                }
                let mut dto = to_dto(&m);
                // 目标 quiet 读（不触目标行 recency），行不在按 false——与列
                // 表面同一语义；非提案行不带键
                if let Some((_, target)) = lingtai_types::model::proposal_kind_of(&m.sources) {
                    let pinned = match st.lt.store.get_memory_quiet(&target).await {
                        Ok(t) => t.map(|t| t.pinned).unwrap_or(false),
                        Err(e) => return error_response(e),
                    };
                    dto.proposal_target_pinned = Some(pinned);
                }
                (StatusCode::OK, Json(dto)).into_response()
```

4c. `crates/lingtai-memory/src/service.rs`——edit 事件这一块（恰一次）：

```rust
                self.audit_event(
                    EVENT_MEMORY_EDIT_APPLIED,
                    actor,
                    serde_json::json!({
                        "proposal_id": id, "target_id": mem.id, "actor": actor,
                    }),
                )
```

替换为：

```rust
                // `target_pinned`：应用时目标已置顶 = 人工越过置顶保护（自动
                // 审的置顶门不会应用到置顶行）——治理留痕
                self.audit_event(
                    EVENT_MEMORY_EDIT_APPLIED,
                    actor,
                    serde_json::json!({
                        "proposal_id": id, "target_id": mem.id, "actor": actor,
                        "target_pinned": mem.pinned,
                    }),
                )
```

4d. 同文件——deprecate 事件这一块（恰一次）：

```rust
                self.audit_event(
                    EVENT_MEMORY_DEPRECATE_APPLIED,
                    actor,
                    serde_json::json!({
                        "proposal_id": id, "target_id": mem.id, "actor": actor,
                    }),
                )
```

替换为：

```rust
                self.audit_event(
                    EVENT_MEMORY_DEPRECATE_APPLIED,
                    actor,
                    serde_json::json!({
                        "proposal_id": id, "target_id": mem.id, "actor": actor,
                        "target_pinned": mem.pinned,
                    }),
                )
```

4e. `crates/lingtai-mcp/src/lib.rs`——字段 rustdoc 的这 3 行（恰一次）：

```rust
    /// 提案目标行的置顶位（**仅 REST 列表面在提案行上携带**，其余面恒
    /// 缺席）：目标行 `pinned` 的快照，目标已删按 `false`。review 面据此
    /// 渲染「目标已置顶」（置顶行上的提案不自动应用、恒留人审）。
```

替换为：

```rust
    /// 提案目标行的置顶位（**仅 REST 列表面与单条 GET 缺省路径在提案行
    /// 上携带**，其余面恒缺席）：目标行 `pinned` 的快照，目标已删按
    /// `false`。review 面与详情页据此渲染「目标已置顶」。
```

4f. 同文件——事件键域注释的这 3 行（恰一次）：

```rust
/// - `memory.edit_applied` / `memory.deprecate_applied`：`{proposal_id,
///   target_id, actor}`（提案批准单点 lingtai-memory `set_status` apply 分支——target
///   = 被改/被弃记忆行）
```

替换为：

```rust
/// - `memory.edit_applied` / `memory.deprecate_applied`：`{proposal_id,
///   target_id, actor, target_pinned}`（提案批准单点 lingtai-memory `set_status`
///   apply 分支——target = 被改/被弃记忆行；`target_pinned` 是应用时的置顶位）
```

- [ ] **Step 5: 跑两条测试 → 绿；同二进制零回归**

```bash
CARGO_TARGET_DIR=/private/tmp/lt-n3-target cargo test --manifest-path /private/tmp/lt-n3-wt/Cargo.toml -p lingtai-memory --test proposals
CARGO_TARGET_DIR=/private/tmp/lt-n3-target cargo test --manifest-path /private/tmp/lt-n3-wt/Cargo.toml -p lingtai-server --test proposals
```

Expected: 两个测试二进制全绿（各 +1）。

- [ ] **Step 6: fmt 与定向 clippy**

```bash
cargo fmt --manifest-path /private/tmp/lt-n3-wt/Cargo.toml --all -- --check
CARGO_TARGET_DIR=/private/tmp/lt-n3-target cargo clippy --manifest-path /private/tmp/lt-n3-wt/Cargo.toml -p lingtai-memory -p lingtai-server -p lingtai-mcp --all-targets -- -D warnings
```

Expected: 均零输出（退出码 0）。

- [ ] **Step 7: 核对改动面并提交**

```bash
rtk proxy git -C /private/tmp/lt-n3-wt status --short
```

Expected: 恰五个文件 `M`——`api/memories.rs`、`service.rs`、`lingtai-mcp/src/lib.rs`、两个 `tests/proposals.rs`。

```bash
git -C /private/tmp/lt-n3-wt add crates/lingtai-server/src/api/memories.rs crates/lingtai-memory/src/service.rs crates/lingtai-mcp/src/lib.rs crates/lingtai-server/tests/proposals.rs crates/lingtai-memory/tests/proposals.rs
git -C /private/tmp/lt-n3-wt commit -m "feat(api): 单条 GET 缺省路径在提案行上回填目标置顶位（目标 quiet 读、不触目标行 recency，行不在按 false；?at= 历史读不带）+ 应用提案的两类审计事件带 target_pinned（人工越过置顶保护的留痕）；两条集成测试"
```

提交后核对：`rtk proxy git -C /private/tmp/lt-n3-wt log --oneline -3`、`rtk proxy git -C /private/tmp/lt-n3-wt status --short`（空）、分支仍是 `pinned-quiet-backfill`。

---

### Task 2: 详情页撤自取 + 浏览器级断言

**Files:**
- Modify: `crates/lingtai-server/static/js/memory-detail.js:162-167`（删加载时自取）、`:327-333`（注释与重取对象）、`:338`（落值）
- Modify: `scripts/ui-verify/suite-pages.cjs:452-471`（`approveConfirm` 记录请求）、`:472` 之后（新断言）、`:503-508` 与 `:515`（8c 的扣取对象）

**Interfaces:**
- Consumes: Task 1 的回填——单条 GET 提案行上 `proposal_target_pinned` 恒为布尔。
- Produces: 无（详情页不再对目标行发任何请求）。

- [ ] **Step 1: `memory-detail.js` 撤自取、重取改读本行**

1a. 删除这 6 行（恰一次；删后 `]);` 与 `state.loading = false;` 相邻）：

```js
    // 在途提案行补取目标行的置顶位，落到与列表面同名的键上（单条 GET 不带
    // 列表面的回填）；目标取不到（已抹除 / 无权）按未置顶，批准交服务端裁决
    if (isLiveProposal(state.m)) {
      const target = await api(`/api/memories/${encodeURIComponent(state.m.proposal_target)}`).catch(() => null);
      state.m.proposal_target_pinned = target?.pinned === true;
    }
```

1b. 这 7 行（恰一次）：

```js
  // 在途提案行批准 = 改写 / 下线目标行：正文点明目标与置顶态，目标置顶转
  // danger（置顶行上的提案不自动应用——这一下是人工裁决）；弹框前重取目标
  // 置顶位（加载后可能有人置顶了目标），重取失败沿用加载时的值
  if (status === "active" && isLiveProposal(state.m)) {
    const target = state.m.proposal_target;
    const seq = ++approveSeq;
    const now = await api(`/api/memories/${encodeURIComponent(target)}`).catch(() => null);
```

替换为：

```js
  // 在途提案行批准 = 改写 / 下线目标行：正文点明目标与置顶态，目标置顶转
  // danger（置顶行上的提案不自动应用——这一下是人工裁决）；弹框前重取本行
  //（加载后可能有人置顶了目标；置顶位随本行回填，不触目标行 recency）
  if (status === "active" && isLiveProposal(state.m)) {
    const target = state.m.proposal_target;
    const seq = ++approveSeq;
    const now = await api(`/api/memories/${encodeURIComponent(id)}`).catch(() => null);
```

1c. 这 1 行（恰一次）：

```js
    if (now) state.m.proposal_target_pinned = now.pinned === true;
```

替换为：

```js
    if (now?.proposal_target_pinned !== undefined) {
      state.m.proposal_target_pinned = now.proposal_target_pinned === true;
    }
```

- [ ] **Step 2: `suite-pages.cjs` 记录请求、加断言、改扣取对象**

2a. `approveConfirm` 的注释尾与首两行——这 4 行（恰一次）：

```js
    // tag、文案不带置顶。这两个确认框都点取消——提案行留 pending
    const approveConfirm = async (pid) => {
      await page.goto(base + `/app/memories/detail?id=${pid}`);
      await page.waitForSelector("#btn-approve");
```

替换为：

```js
    // tag、文案不带置顶。这两个确认框都点取消——提案行留 pending。目标置顶位
    // 随提案行自身回填：全程记录请求，证明不回查目标行
    const approveConfirm = async (pid) => {
      const hits = [];
      const onReq = (req) => hits.push(req.url());
      page.on("request", onReq);
      await page.goto(base + `/app/memories/detail?id=${pid}`);
      await page.waitForSelector("#btn-approve");
```

2b. 同函数的收尾——这 4 行（恰一次）：

```js
      await page.click("#lt-confirm [data-cancel]");
      await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      return out;
    };
```

替换为：

```js
      await page.click("#lt-confirm [data-cancel]");
      await page.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
      page.off("request", onReq);
      return { ...out, hits };
    };
```

2c. 这 1 行（恰一次）的正下方插入新断言：

```js
    const onPinned = await approveConfirm(pr.json.id);
```

插入：

```js
    check("置顶：详情页打开与弹框前重取都不请求目标行（置顶位随提案行回填）",
      !onPinned.hits.some((u) => u.endsWith(`/api/memories/${tTarget}`)), JSON.stringify(onPinned.hits));
```

2d. 8c 的注释——这 6 行（恰一次）：

```js
    // 8c) 批准落地后的提案行（已应用 → 归档）只是历史行：不再带提案标注；
    // 点「启用」走通用确认文案、不转 danger（归档行转启用服务端必拒——
    // 文案不得说「批准将改写目标」）。批准这一下顺带验重入保护：把目标位
    // 重取的 GET 扣住，期间连点两次「批准启用」——弹框是同一个实例，两份
    // 流程都在的话一次确认会双双落地；后到的一份应让位
```

替换为：

```js
    // 8c) 批准落地后的提案行（已应用 → 归档）只是历史行：不再带提案标注；
    // 点「启用」走通用确认文案、不转 danger（归档行转启用服务端必拒——
    // 文案不得说「批准将改写目标」）。批准这一下顺带验重入保护：把弹框前
    // 重取本行的 GET 扣住，期间连点两次「批准启用」——弹框是同一个实例，
    // 两份流程都在的话一次确认会双双落地；先点的那份让位
```

2e. 8c 的路由——这 1 行（恰一次）：

```js
    await page.route(`**/api/memories/${tTarget2}`, async (route) => { await gate; await route.continue(); });
```

替换为：

```js
    // 扣取对象必须就是弹框前重取的那个 URL：对不上时弹框会在第二次点击前
    // 出现，第二次点击被模态遮罩挡住——套件以超时中止，而不是清晰的红
    await page.route(`**/api/memories/${pr2.json.id}`, async (route) => {
      // 只扣 GET 本行（弹框前的那次重取）
      if (route.request().method() !== "GET") { await route.continue(); return; }
      await gate; await route.continue();
    });
```

- [ ] **Step 3: 语法门 + 重建二进制 + 跑页面套件**

```bash
node -e 'const { checkScriptSyntax } = require("/private/tmp/lt-n3-wt/scripts/ui-verify/syntax-check.cjs"); const bad = checkScriptSyntax(["/private/tmp/lt-n3-wt/crates/lingtai-server/static/js", "/private/tmp/lt-n3-wt/scripts/ui-verify"]); console.log(bad.length ? bad.join("\n") : "SYNTAX OK");'
CARGO_TARGET_DIR=/private/tmp/lt-n3-target cargo build --manifest-path /private/tmp/lt-n3-wt/Cargo.toml -p lingtai-cli --bin lingtai
/private/tmp/lt-n3-wt/scripts/ui-verify.sh --form both --suite pages --bin /private/tmp/lt-n3-target/debug/lingtai
```

Expected: `SYNTAX OK`；页面套件尾行 `== 221/221 passed ==`（pages 110 × 两形态 + 沙箱自检 1），零失败。新断言名在场。

- [ ] **Step 4: 变异核验（三处，各还原后核文件哈希）**

| 变异 | 做法 | 预期红 |
|---|---|---|
| M1 服务端摘回填 | 4b 的 `dto.proposal_target_pinned = Some(pinned);` 整行注掉，重建二进制，跑 pages | 每形态三条：「详情页提案行带「提案」与「目标已置顶」tag」、「批准确认点明目标与置顶态、确认键为「批准」且转 danger」、8b〔执行订正：原稿写两条，漏计 danger 态依赖置顶位的那条〕 |
| M2 前端回查目标行 | 1b 的重取对象改回 `target`、1c 改回 `if (now) state.m.proposal_target_pinned = now.pinned === true;`，`--form dev` 跑 pages（免重建） | 新断言「不请求目标行」；其后 8c 会以 `page.click` 超时中止套件（次生效应——扣取对象不再是重取的 URL，见 2e 的注释护栏） |
| M3 quiet 换成触 recency 的读 | 4b 的 `st.lt.store.get_memory_quiet(&target)` 换成 `st.lt.get(&target)`，跑 server 集成测试 | `读提案行不触目标行的 last_accessed_at` |

- [ ] **Step 5: 核对改动面并提交**

```bash
rtk proxy git -C /private/tmp/lt-n3-wt status --short
```

Expected: 恰两个文件 `M`——`memory-detail.js`、`scripts/ui-verify/suite-pages.cjs`。

```bash
git -C /private/tmp/lt-n3-wt add crates/lingtai-server/static/js/memory-detail.js scripts/ui-verify/suite-pages.cjs
git -C /private/tmp/lt-n3-wt commit -m "refactor(webui): 详情页撤掉对目标行的两次自取——目标置顶位随提案行的单条 GET 回填（加载时直接用，弹框前重取改读本行），不再触目标行 recency；ui-verify 加「详情页全程不请求目标行」断言、重入断言改扣本行的重取"
```

提交后核对：`rtk proxy git -C /private/tmp/lt-n3-wt log --oneline -3`、`rtk proxy git -C /private/tmp/lt-n3-wt status --short`（空）、分支仍是 `pinned-quiet-backfill`。

---

### Task 3: 门与两语文档随动（控制器执行）

- [ ] **Step 1: 全套浏览器级**：`scripts/ui-verify.sh --form both --suite all --bin /private/tmp/lt-n3-target/debug/lingtai`（整条命令后台串行跑）。Expected：尾行 `== 645/645 passed ==`（批 N 二级 641 + pages 新增两条断言 × 两形态）。〔执行订正：原稿写 643——整分支终审修复轮加了 8b 的反向用例〕
- [ ] **Step 2: 全量门**：容器前置（`docker --context colima-dev ps` 见 `lingtai-pg17-all` 与 `lingtai-openldap-test`），`LINGTAI_TEST_ALL_LOG=/tmp/lt-n3-ctrl/test-all.log scripts/test-all.sh`，日志尾行 `== test-all EXIT rc=0 ==`。Expected：2443 通过 / 0 失败 / 99 目标。〔执行订正：原稿写 2442——任务 1 审查后的修复轮加了 rest 网关不透传的用例〕
- [ ] **Step 3: 两语随动**（rep1 恰一次脚本、先干跑后写）：api `:116`（单条 GET 缺省路径带键、`?at=` 与其余面不带；详情页不再自取目标行）、architecture 置顶面句（撤「根治待…」）、testing 读数校准句、milestones 本批行、specs 索引；规格 §五 记门读数。
- [ ] **Step 4: 提交 docs**（中文提交信息；提交后核对分支、父提交与 status）。

---

## 执行订正（任务 1）

1. **派发前干跑抓到四处断言形态**：三条断言的消息使参数区超过 `fn_call_width`（60），不是 rustfmt 稳定形态——两处 `let v = json_body(…)` 折成两行、两处消息缩短（「as-of 不带键」「deprecate apply 置冲突」）；上面的代码块已是修正后的文本。
2. **「目标行不在」的造法**（运行期显形，干跑抓不到）：先删 `memories` 行被 `memory_versions` 的外键拒（`FOREIGN KEY constraint failed`）——真实抹除是「FK 子行先行」（`lingtai-store/src/purge_ir.rs:39`）。测试改为照抹除的顺序：先删该行的版本链，再删行。上面的代码块已同步。
3. 变异核验补记：服务端两处——目标读换成会刷 recency 的 `lt.get` → recency 断言红（目标行 `last_accessed_at` 被刷新 322 微秒）；deprecate 事件摘掉置顶位 → `false` 态断言红（`Null` 对 `false`）。edit 事件的 `true` 态由红阶段证明（键缺席即红）。

## 执行订正（任务 2）

1. **变异读数**：M1 实际每形态红三条（上表已订正）；M2 新断言红之后，8c 以 `page.click` 超时中止套件——扣取对象不再是弹框前重取的 URL，弹框在第二次点击前出现，第二次点击被模态遮罩挡住。2e 的代码块因此加了两行注释护栏（说明这个前提），行为不变。
2. 页面套件实测 `221 / 221`，与 Step 3 的预期一致。

## 修复轮（任务 1 审查的 Minor，控制器提级处理）

任务 1 审查（sonnet）Approved，唯一一条 Minor：MCP rest 形态的 `RestBackend::get_graded` 转发单条 GET 时会把 `proposal_target_pinned` 透传进 MCP 响应，direct 形态恒 `None`——两形态 wire 在提案行上首次分歧，「其余面恒缺席」的现行陈述随之不实。控制器裁定按「MCP 面零漂移」处理（MCP 面没有消费该键的需求，按消费面扩位）：

1. `crates/lingtai-mcp/src/rest.rs` 的 `get_graded`：解码后置 `dto.proposal_target_pinned = None;`。
2. `crates/lingtai-mcp/tests/rest.rs` 加 `rest_get_does_not_relay_proposal_target_pinned`（wiremock：带键的提案行响应经网关后键缺席；提案两键照常解出作对照）——先红（`left: Some(true)`）后绿；`lingtai-mcp --test rest` 47 / 0、`--test direct` 46 / 0。
3. `direct.rs` 与 `MemoryDto` 字段的注释随动。

教训：计划的事实核查漏了「单条 GET 的全部消费方」这一层——REST 端点回填新键前要普查转发它的网关（`RestBackend` 的同名通道）。

## 修复轮（整分支终审，九条 Minor 全采纳）

终审（opus）结论「可以停在合并确认点」：零 Critical、零 Important、Minor 九条。

1. **F-1 审计位措辞收窄**：`target_pinned: true` 不严格等于「人工越过置顶保护」——自动审在判定与应用之间调判定器，窗口内目标被置顶会出 `actor = "auto"` 且 `true`。`service.rs` 注释、规格事实 7 与设计 2、拟写入的 api / architecture 文档四处都改为「应用时目标已置顶，实践中来自人工批准，以 `actor` 判别」。
2. **F-2** `api/mod.rs` 的 `to_dto` 注释过时（「仅 REST 列表面回填」）→ 改为列表与单条 GET 两处。顺带把 `get_memory` 的 rustdoc 从 12 行压到 6 行（基线已超仓规的 3 行，本批不再加长）。
3. **F-3** 「MCP 两形态同 wire」只钉了 rest 侧 → `tests/direct.rs` 既有的 `memory_get` 提案行用例加「不带 `proposal_target_pinned`」断言（以 `proposal_kind == "edit"` 作对照）。
4. **F-4** 浏览器级两处补强：「不请求目标行」断言加正向对照（提案行自身被读至少两次——监听没挂上时不再恒真）；8b 加反向用例 8b'（加载后目标取消置顶 → 弹框前重取后文案回落、danger 解除），pages 每形态 110 → 111。
5. **F-5** `setStatus` 注释补回「重取失败沿用加载时的值」。
6. **F-6** 本计划 Task 3 的两处 Expected（2442 → 2443、643 → 645）与规格 §四 变异条目同步实测。
7. **F-7** 拟写入文档补两句：CLI `lingtai memory get` 同样不带该键；弹框前重读刷的是提案行自身的 `last_accessed_at`。
8. **F-8 / F-9** 记后续账（规格 §七）：带前置条件的知情确认（status 请求体带可选 `expected_target_pinned`，不符答 409）；审计位的可查性（`/api/events` 按 payload 字段筛、审计页摘要截断）。

定向验证：`lingtai-mcp --test direct` 46 / 0；变异 D1（direct 的 `to_dto` 回填置顶位）→ 新断言红（45 / 1），还原后哈希一致；页面套件两形态 **223 / 223**（pages 111 × 2 + 沙箱自检 1）；变异 F-4b（前端改成只在 `true` 时落值）→ 8b' 红（110 / 111），还原后哈希一致。日志 `/tmp/lt-n3-ctrl/fix2.log`、`mut-f4b.log`。
