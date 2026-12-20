# 批 N 十一级 实施计划：审核页批准入口的知情确认——单条 / 批量批准接置顶前置条件

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 审核页的单条批准与批量批准接上与详情页同一份知情确认（置顶前置条件）；批量面补通告式的期望键与失败项结构化码；顺带补裁决键盘流的置顶可见性与提案动词。

**Architecture:** 判定单源 `lingtai_types::model::proposal_approval_of`（pending 提案行 × 目标 Active → 提案类型）供服务层 apply 分支与 REST 批量 handler 共用。前端把详情页的知情确认抽成 `common.js` 的共享函数（`isLiveProposal` / `proposalApproval`），审核页两个批准入口改用；批量入口对目标置顶的提案不进批量、其余提案带「期望未置顶」。无新依赖、无 schema 改动、无新路由。

**Tech Stack:** Rust（axum / serde）、原生 ES 模块前端（零构建链）、Playwright（`scripts/ui-verify`）。

**Spec:** `docs/specs/2026-12-20-review-approve-pinned-precondition.md`

## Global Constraints

- 不带键的批量批准与此前逐位相同（wire 逐位不变）；新增键与失败项 `code` 都是 additive，`error` 原文不变。
- 期望键在批量面只对「批准在途提案」的条目生效（忽略而非拒绝）；单条面语义不变（通用路径带键仍 400）。
- 判定只有一处：服务层 apply 分支与批量 handler 都调 `proposal_approval_of`，不得各写一遍条件。
- 批量 handler 不含方言分支（行为不依赖存储后端）。
- 前端：i18n 键名须以静态字面量出现在 `t("…")` 里；用户可见文案双语；rustdoc ≤ 3 行；生产文件 < 2000 行。
- 改 `static/` 后须跑 `scripts/ui-verify.sh`（`--build`，两形态三套件）；新断言先在改动前的前端上跑出红。
- 下文各任务的「代码」段是该任务全部改动的 `git diff` 原文（落笔时由脚本从工作树导出，未手抄）。

---

### Task 1: 判定单源与服务层改用

**Files:**
- Modify: `crates/lingtai-types/src/model.rs`（`proposal_kind_of` 之后新增函数）
- Modify: `crates/lingtai-memory/src/service.rs`（`set_status_with_expectation` 的 apply 分支条件）

**Interfaces:**
- Produces: `pub fn lingtai_types::model::proposal_approval_of(row: &Memory, target: &MemoryStatus) -> Option<ProposalKind>`——pending 提案行 × 目标 Active 时给出提案类型，其余 `None`。Task 2 的批量 handler 按同名 import 使用。

这是纯重构（行为不变），没有新用例；等价性由既有用例守。

- [ ] **Step 1: 新增判定函数并把服务层的内联条件换成它**

```diff
diff --git a/crates/lingtai-memory/src/service.rs b/crates/lingtai-memory/src/service.rs
index 27d4b88c..401ae1f7 100644
--- a/crates/lingtai-memory/src/service.rs
+++ b/crates/lingtai-memory/src/service.rs
@@ -11,7 +11,7 @@ use lingtai_store::backend::VersionRow;
 use lingtai_types::model::{
     ConflictAction, ConflictRecord, ConflictSide, ConflictStatus, CoreError, Memory, MemoryStatus,
     NewEvent, NewMemory, ProposalKind, ProposalPatch, is_reserved_proposal_pointer,
-    proposal_kind_of, reserved_proposal_pointer, reserved_proposal_pointer_msg,
+    proposal_approval_of, reserved_proposal_pointer, reserved_proposal_pointer_msg,
 };
 use lingtai_types::reasons;
 
@@ -236,11 +236,12 @@ impl<'a> MemoryService<'a> {
         expected_target_pinned: Option<bool>,
     ) -> Result<Memory> {
         // 提案批准流单点：pending 提案行 × target=Active → 单事务 apply
-        // （返回目标行）；其余转换走既有路径。
+        // （返回目标行）；其余转换走既有路径。判定单源 proposal_approval_of
+        // （REST 批量面据同一函数决定期望键对哪一条生效）；目标非 Active 时
+        // 不读行——短路只决定要不要读，判定仍在单源里。
         if status == MemoryStatus::Active
             && let Some(p) = self.store.memories().get_memory_quiet(id).await?
-            && p.status == MemoryStatus::Pending
-            && let Some((kind, _)) = proposal_kind_of(&p.sources)
+            && let Some(kind) = proposal_approval_of(&p, &status)
         {
             let apply_reason = match kind {
                 ProposalKind::Edit => reasons::EDIT_PROPOSAL_APPLY,
diff --git a/crates/lingtai-types/src/model.rs b/crates/lingtai-types/src/model.rs
index a6f4aab6..94dcaba5 100644
--- a/crates/lingtai-types/src/model.rs
+++ b/crates/lingtai-types/src/model.rs
@@ -358,6 +358,15 @@ pub fn proposal_kind_of(sources: &[String]) -> Option<(ProposalKind, String)> {
     found
 }
 
+/// 批准在途提案的判定单源（服务层 apply 分支与 REST 批量面共用）：pending
+/// 提案行 × 目标状态 Active 时给出提案类型，其余 `None`。
+pub fn proposal_approval_of(row: &Memory, target: &MemoryStatus) -> Option<ProposalKind> {
+    if *target != MemoryStatus::Active || row.status != MemoryStatus::Pending {
+        return None;
+    }
+    proposal_kind_of(&row.sources).map(|(kind, _)| kind)
+}
+
 /// 是否提案行（目标行嵌套提案检查与门面批准分支共用）。
 pub fn is_proposal_memory(sources: &[String]) -> bool {
     proposal_kind_of(sources).is_some()
```

- [ ] **Step 2: 验证等价**

Run: `cargo test -p lingtai-types --lib`、`cargo test -p lingtai-memory --lib --test proposals`、`cargo test -p lingtai-server --test proposals`
Expected: 全绿——lingtai-types lib 31 / 0；lingtai-memory lib 33 / 0；lingtai-memory proposals 19 / 0；lingtai-server proposals 21 / 0（`tests/proposals.rs` 里含批 N 四级的 `status_expected_target_pinned_answers_409_on_mismatch`）。落盘读数：`/tmp/lt-n11-ctrl/t1b-types.out`、`t1b-memory.out`、`t1b-server.out`。

- [ ] **Step 3: Commit**

```bash
git add crates/lingtai-types/src/model.rs crates/lingtai-memory/src/service.rs
git commit -m "refactor: 批准在途提案的判定收成单源 proposal_approval_of——服务层 apply 分支改用（行为不变）"
```

---

### Task 2: 批量面——期望键、失败项结构化码、用例

**Files:**
- Modify: `crates/lingtai-server/src/api/memories.rs`（`StatusBatchRequest`、`batch_failure`、`status_batch`）
- Test: `crates/lingtai-server/tests/batch_status.rs`

**Interfaces:**
- Consumes: Task 1 的 `proposal_approval_of`；既有 `Lingtai::set_status_with_expectation(id, status, actor, reason, expected_target_pinned)`。
- Produces（REST）：`POST /api/memories/status-batch` 请求体可选键 `expected_target_pinned: Option<bool>`（只作用于「批准在途提案」的条目）；结果里 `ok:false` 的项多一个 `code` ∈ {`forbidden`, `not_found`, `invalid`, `illegal_transition`, `stale`, `error`}。Task 4 的审核页按 `code === "stale"` 计数。

第二条用例 `non_pending_proposal_rows_take_the_generic_path` 是审查之后补的：判定单源里的 `row.status != Pending` 在归档臂上被存储层 apply 事务自带的 pending 校验兜住（两条路径的拒绝同变体、只有文案不同），在单条面带键（400 对 422）与 conflict 提案行批量启用（成功对 `illegal_transition`）两臂上才有行为差异——三臂都落在这条用例里。

- [ ] **Step 1: 写用例（新增两条 + 既有两条各加一行 `code` 断言）**

```diff
diff --git a/crates/lingtai-server/tests/batch_status.rs b/crates/lingtai-server/tests/batch_status.rs
index c92af9d8..c0187c7d 100644
--- a/crates/lingtai-server/tests/batch_status.rs
+++ b/crates/lingtai-server/tests/batch_status.rs
@@ -95,6 +95,7 @@ async fn batch_approves_and_reports_per_item() {
     assert_eq!(results[0]["ok"], true, "第一条批准成功");
     assert_eq!(results[1]["id"], ghost);
     assert_eq!(results[1]["ok"], false, "幽灵 id 逐条 error");
+    assert_eq!(results[1]["code"], "not_found", "失败项带结构化码");
     assert_eq!(results[2]["ok"], true);
 
     // 生效验证：两条 active、幽灵不影响其余
@@ -137,7 +138,431 @@ async fn batch_denies_non_admin_on_foreign_scope() {
         .unwrap();
     let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
     assert_eq!(v["results"][0]["ok"], false, "越权条目逐条拒绝");
+    assert_eq!(v["results"][0]["code"], "forbidden", "越权项带结构化码");
     // 越权不生效
     let m = lt.store.get_memory_quiet(&ids[0]).await.unwrap().unwrap();
     assert_eq!(m.status, MemoryStatus::Pending);
 }
+
+/// 建 active 目标行（REST save 恒落 pending → /status 批准；proposals.rs 的
+/// `make_target` 同款），返回目标 id。
+async fn make_target(app: &axum::Router, body: &str) -> String {
+    let resp = bearer(
+        app,
+        BOOTSTRAP,
+        "POST",
+        "/api/memories",
+        &format!(r#"{{"type":"semantic","body":"{body}"}}"#),
+    )
+    .await;
+    assert_eq!(resp.status(), StatusCode::CREATED, "建目标记忆应 201");
+    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
+        .await
+        .unwrap();
+    let id = serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"]
+        .as_str()
+        .expect("建号响应应含 id")
+        .to_string();
+    let resp = bearer(
+        app,
+        BOOTSTRAP,
+        "POST",
+        &format!("/api/memories/{id}/status"),
+        r#"{"status":"active"}"#,
+    )
+    .await;
+    assert_eq!(resp.status(), StatusCode::OK, "目标批准转 active 应 200");
+    id
+}
+
+/// 对目标提一条 edit 提案（提案正文固定），按需先把目标置顶；返回提案行 id。
+async fn make_proposal(app: &axum::Router, target: &str, pinned: bool) -> String {
+    if pinned {
+        let resp = bearer(
+            app,
+            BOOTSTRAP,
+            "PATCH",
+            &format!("/api/memories/{target}"),
+            r#"{"pinned":true}"#,
+        )
+        .await;
+        assert_eq!(resp.status(), StatusCode::OK, "置顶 PATCH → 200");
+    }
+    let resp = bearer(
+        app,
+        BOOTSTRAP,
+        "POST",
+        &format!("/api/memories/{target}/edit-proposal"),
+        r#"{"body":"批量前置条件验证的提案修改内容，长度足够通过校验"}"#,
+    )
+    .await;
+    assert_eq!(resp.status(), StatusCode::OK, "提案落库 → 200");
+    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
+        .await
+        .unwrap();
+    serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"]
+        .as_str()
+        .expect("提案响应应含 id")
+        .to_string()
+}
+
+/// 批量翻转并取回结果体（整体恒 200）。
+async fn batch_json(app: &axum::Router, body: &serde_json::Value) -> serde_json::Value {
+    let resp = bearer(
+        app,
+        BOOTSTRAP,
+        "POST",
+        "/api/memories/status-batch",
+        &body.to_string(),
+    )
+    .await;
+    assert_eq!(
+        resp.status(),
+        StatusCode::OK,
+        "批量应 200（部分失败不上 4xx）"
+    );
+    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
+        .await
+        .unwrap();
+    serde_json::from_slice(&bytes).unwrap()
+}
+
+fn result_of<'a>(v: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
+    v["results"]
+        .as_array()
+        .expect("results 数组")
+        .iter()
+        .find(|r| r["id"] == id)
+        .unwrap_or_else(|| panic!("结果项应在场：{id}"))
+}
+
+/// 批 N 十一级：批量面的知情确认前置条件。带 `expected_target_pinned: false`
+/// 时——目标置顶的在途提案逐条 stale（提案留 pending、目标不动）；同批的
+/// 普通待审行照常 active（键对非提案条目不生效、不报 invalid）；同批目标
+/// 未置顶的在途提案照常应用。不带键时置顶行上的提案照常应用（不带键的
+/// 批准与此前逐位相同）。失败项带结构化 `code`。
+#[tokio::test]
+async fn batch_carries_pinned_precondition_for_proposal_rows_only() {
+    let dir = DataDir::new();
+    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
+    let t_pinned = make_target(&app, "批量前置条件·置顶目标的原始正文，长度足够通过校验").await;
+    let p_pinned = make_proposal(&app, &t_pinned, true).await;
+    let t_plain = make_target(&app, "批量前置条件·普通目标的原始正文，长度足够通过校验").await;
+    let p_plain = make_proposal(&app, &t_plain, false).await;
+    let plain = add_pending(&lt, 1, "personal:default").await.remove(0);
+
+    let v = batch_json(
+        &app,
+        &serde_json::json!({
+            "ids": [p_pinned, plain, p_plain],
+            "status": "active",
+            "expected_target_pinned": false,
+        }),
+    )
+    .await;
+    let stale = result_of(&v, &p_pinned);
+    assert_eq!(stale["ok"], false, "目标置顶的提案逐条失败：{stale}");
+    assert_eq!(stale["code"], "stale", "结构化码：{stale}");
+    assert!(
+        stale["error"]
+            .as_str()
+            .unwrap()
+            .contains("expected unpinned"),
+        "文案点明期望：{stale}"
+    );
+    assert_eq!(
+        result_of(&v, &plain)["ok"],
+        true,
+        "普通待审行照常批准（键对它不生效）"
+    );
+    assert_eq!(
+        result_of(&v, &p_plain)["ok"],
+        true,
+        "目标未置顶的提案照常应用"
+    );
+
+    // 零副作用：置顶目标上的提案留 pending、目标未被改写；另两条已生效
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&p_pinned)
+            .await
+            .unwrap()
+            .unwrap()
+            .status,
+        MemoryStatus::Pending,
+        "提案留 pending"
+    );
+    let target = lt.store.get_memory_quiet(&t_pinned).await.unwrap().unwrap();
+    assert_eq!(
+        target.body, "批量前置条件·置顶目标的原始正文，长度足够通过校验",
+        "目标未被改写"
+    );
+    assert!(target.pinned, "置顶位不动");
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&plain)
+            .await
+            .unwrap()
+            .unwrap()
+            .status,
+        MemoryStatus::Active,
+        "普通待审行已批准"
+    );
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&t_plain)
+            .await
+            .unwrap()
+            .unwrap()
+            .body,
+        "批量前置条件验证的提案修改内容，长度足够通过校验",
+        "未置顶目标已改写"
+    );
+
+    // 不带键：置顶行上的提案照常应用（不带键的批准与此前逐位相同）
+    let v = batch_json(
+        &app,
+        &serde_json::json!({ "ids": [p_pinned], "status": "active" }),
+    )
+    .await;
+    assert_eq!(v["results"][0]["ok"], true, "不带键照常应用：{v}");
+    let target = lt.store.get_memory_quiet(&t_pinned).await.unwrap().unwrap();
+    assert_eq!(
+        target.body, "批量前置条件验证的提案修改内容，长度足够通过校验",
+        "置顶目标已被改写"
+    );
+    assert!(target.pinned, "置顶位保留");
+
+    // 键只对「批准在途提案」生效：把在途提案行置 conflict 的批量带键，键不生效——
+    // 提案行转 conflict、目标不动。目标取置顶行：判定若不看目标状态（把非批准的
+    // 翻转也当成批准），带键的这条会被拒成 invalid
+    let t_c = make_target(
+        &app,
+        "批量前置条件·非批准翻转目标的原始正文，长度足够通过校验",
+    )
+    .await;
+    let p_c = make_proposal(&app, &t_c, true).await;
+    let v = batch_json(
+        &app,
+        &serde_json::json!({ "ids": [p_c], "status": "conflict", "expected_target_pinned": false }),
+    )
+    .await;
+    assert_eq!(
+        result_of(&v, &p_c)["ok"],
+        true,
+        "非批准的翻转带键：键不生效 {v}"
+    );
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&p_c)
+            .await
+            .unwrap()
+            .unwrap()
+            .status,
+        MemoryStatus::Conflict,
+        "提案行转 conflict"
+    );
+    let target = lt.store.get_memory_quiet(&t_c).await.unwrap().unwrap();
+    assert_eq!(
+        target.body, "批量前置条件·非批准翻转目标的原始正文，长度足够通过校验",
+        "目标不动"
+    );
+}
+
+/// 批 N 十一级：批量面带 `expected_target_pinned: true` = 知情批准置顶行上的提案
+/// （Web UI 的知情确认带的就是确认时看到的置顶态）——提案应用、目标改写、置顶位
+/// 不动；键的值不是布尔 → 整个请求在提取器上被拒、零副作用。
+#[tokio::test]
+async fn batch_informed_approval_applies_a_proposal_on_a_pinned_target() {
+    let dir = DataDir::new();
+    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
+    let t_pinned = make_target(&app, "批量知情批准·置顶目标的原始正文，长度足够通过校验").await;
+    let p_pinned = make_proposal(&app, &t_pinned, true).await;
+
+    // 非布尔：请求在提取器上被拒（与单条面同码），提案与目标都不动
+    let resp = bearer(
+        &app,
+        BOOTSTRAP,
+        "POST",
+        "/api/memories/status-batch",
+        &format!(
+            r#"{{"ids":["{}"],"status":"active","expected_target_pinned":"yes"}}"#,
+            p_pinned
+        ),
+    )
+    .await;
+    assert_eq!(
+        resp.status(),
+        StatusCode::UNPROCESSABLE_ENTITY,
+        "非布尔的期望键 → 422"
+    );
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&p_pinned)
+            .await
+            .unwrap()
+            .unwrap()
+            .status,
+        MemoryStatus::Pending,
+        "被拒的请求零副作用：提案留 pending"
+    );
+
+    let v = batch_json(
+        &app,
+        &serde_json::json!({
+            "ids": [p_pinned],
+            "status": "active",
+            "expected_target_pinned": true,
+        }),
+    )
+    .await;
+    let r = result_of(&v, &p_pinned);
+    assert_eq!(r["ok"], true, "知情批准置顶行上的提案：{r}");
+    let target = lt.store.get_memory_quiet(&t_pinned).await.unwrap().unwrap();
+    assert_eq!(
+        target.body, "批量前置条件验证的提案修改内容，长度足够通过校验",
+        "目标已改写"
+    );
+    assert!(target.pinned, "置顶位不动");
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&p_pinned)
+            .await
+            .unwrap()
+            .unwrap()
+            .status,
+        MemoryStatus::Archived,
+        "提案行已归档（apply 的既有语义：改写目标后提案行归档）"
+    );
+}
+
+/// 批 N 十一级：判定只在「pending 提案行 × 目标 Active」时成立——非在途的
+/// 提案行（指针还在）不算批准，带键也走通用路径：归档的提案行不能直接启用
+/// （既有的非法转换），单条面带键仍答 400；conflict 的提案行带键批量启用
+/// 照常成功、不会被当成批准重新应用。
+#[tokio::test]
+async fn non_pending_proposal_rows_take_the_generic_path() {
+    let dir = DataDir::new();
+    let (app, lt) = authed_test_app(dir.path(), BOOTSTRAP);
+
+    // 归档的提案行：批量带键启用 → 通用路径的非法转换
+    let t_archived = make_target(
+        &app,
+        "批量前置条件·归档提案目标的原始正文，长度足够通过校验",
+    )
+    .await;
+    let p_archived = make_proposal(&app, &t_archived, false).await;
+    let resp = bearer(
+        &app,
+        BOOTSTRAP,
+        "POST",
+        &format!("/api/memories/{p_archived}/status"),
+        r#"{"status":"archived"}"#,
+    )
+    .await;
+    assert_eq!(resp.status(), StatusCode::OK, "提案驳回 → 200");
+    let v = batch_json(
+        &app,
+        &serde_json::json!({
+            "ids": [p_archived],
+            "status": "active",
+            "expected_target_pinned": false,
+        }),
+    )
+    .await;
+    let r = result_of(&v, &p_archived);
+    assert_eq!(
+        r["ok"], false,
+        "归档的提案行不能直接启用，带键也不例外：{v}"
+    );
+    assert_eq!(r["code"], "illegal_transition", "走的是通用路径：{r}");
+    // 两条路径的拒绝同变体、不同文案——apply 事务自己也拒非在途的提案行
+    //（「proposal X is not pending」），文案是区分走没走错路的唯一可观察差异
+    let err = r["error"].as_str().unwrap_or_default();
+    assert!(
+        err.contains("cannot become active") && !err.contains("is not pending"),
+        "拒绝出自通用路径而不是 apply 事务：{err}"
+    );
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&p_archived)
+            .await
+            .unwrap()
+            .unwrap()
+            .status,
+        MemoryStatus::Archived,
+        "提案行不动"
+    );
+    let target = lt
+        .store
+        .get_memory_quiet(&t_archived)
+        .await
+        .unwrap()
+        .unwrap();
+    assert_eq!(
+        target.body, "批量前置条件·归档提案目标的原始正文，长度足够通过校验",
+        "归档过的提案不会被重新应用——目标未被改写"
+    );
+
+    // 单条面：带键落通用路径仍答 400（既有语义不变——拒而不静默忽略）
+    let resp = bearer(
+        &app,
+        BOOTSTRAP,
+        "POST",
+        &format!("/api/memories/{p_archived}/status"),
+        r#"{"status":"active","expected_target_pinned":false}"#,
+    )
+    .await;
+    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "单条面带键 → 400");
+
+    // conflict 的提案行（指针还在）：带键批量启用照常成功——不算批准、目标不动
+    let t_conflict = make_target(
+        &app,
+        "批量前置条件·冲突提案目标的原始正文，长度足够通过校验",
+    )
+    .await;
+    let p_conflict = make_proposal(&app, &t_conflict, false).await;
+    let resp = bearer(
+        &app,
+        BOOTSTRAP,
+        "POST",
+        &format!("/api/memories/{p_conflict}/status"),
+        r#"{"status":"conflict"}"#,
+    )
+    .await;
+    assert_eq!(resp.status(), StatusCode::OK, "提案行置冲突 → 200");
+    let v = batch_json(
+        &app,
+        &serde_json::json!({
+            "ids": [p_conflict],
+            "status": "active",
+            "expected_target_pinned": false,
+        }),
+    )
+    .await;
+    assert_eq!(
+        result_of(&v, &p_conflict)["ok"],
+        true,
+        "conflict 的提案行启用走通用路径、照常成功：{v}"
+    );
+    assert_eq!(
+        lt.store
+            .get_memory_quiet(&p_conflict)
+            .await
+            .unwrap()
+            .unwrap()
+            .status,
+        MemoryStatus::Active,
+        "提案行已启用"
+    );
+    let target = lt
+        .store
+        .get_memory_quiet(&t_conflict)
+        .await
+        .unwrap()
+        .unwrap();
+    assert_eq!(
+        target.body, "批量前置条件·冲突提案目标的原始正文，长度足够通过校验",
+        "不算批准——目标未被改写"
+    );
+}
```

- [ ] **Step 2: 跑红**

Run: `cargo test -p lingtai-server --test batch_status`
Expected（落盘 `/tmp/lt-n11-ctrl/t1-red.out`）：batch_status 1 过 3 红——既有两条红在 `code` 为 Null（期望 `not_found` / `forbidden`），新用例红在「目标置顶的提案逐条失败」（置顶行上的提案随批量被应用）

- [ ] **Step 3: 实现**

```diff
diff --git a/crates/lingtai-server/src/api/memories.rs b/crates/lingtai-server/src/api/memories.rs
index da09a1da..75cc1055 100644
--- a/crates/lingtai-server/src/api/memories.rs
+++ b/crates/lingtai-server/src/api/memories.rs
@@ -10,7 +10,7 @@ use lingtai_memory::Lingtai;
 use lingtai_store::backend::{MemoryOrder, Role, ScopeSel, TimeRange, normalize_bound};
 use lingtai_types::model::{
     CoreError, Memory, MemoryStatus, MemoryType, NewMemory, ProposalPatch, is_reserved_pointer,
-    reserved_pointer_msg,
+    proposal_approval_of, reserved_pointer_msg,
 };
 use serde::Deserialize;
 
@@ -465,19 +465,35 @@ pub(super) struct SetStatusRequest {
     expected_target_pinned: Option<bool>,
 }
 
-/// 批量状态翻转请求体（status-batch）：ids 上限 100（批 15 A4a）。
+/// 批量状态翻转请求体（status-batch）：ids 上限 100（批 15 A4a）。可选的
+/// `expected_target_pinned` 与单条面同义，但只作用于「批准在途提案」的条目——
+/// 批里的行异构（普通待审行与提案行混选），其余条目忽略该键。
 #[derive(Deserialize)]
 pub(super) struct StatusBatchRequest {
     ids: Vec<String>,
     status: String,
     #[serde(default)]
     reason: Option<String>,
+    #[serde(default)]
+    expected_target_pinned: Option<bool>,
+}
+
+/// 批量结果的失败项：`error` 原文照旧，另挂结构化 `code`（按 `CoreError`
+/// 变体；认不出的落 `error`）——前端按 code 计数，不解析文案。
+fn batch_failure(id: &str, e: &anyhow::Error) -> serde_json::Value {
+    let code = match e.downcast_ref::<CoreError>() {
+        Some(CoreError::NotFound(_)) => "not_found",
+        Some(CoreError::Invalid(_)) => "invalid",
+        Some(CoreError::IllegalTransition(_)) => "illegal_transition",
+        Some(CoreError::Stale(_)) => "stale",
+        _ => "error",
+    };
+    serde_json::json!({ "id": id, "ok": false, "error": e.to_string(), "code": code })
 }
 
-/// POST /api/memories/status-batch 批量状态翻转（批 15 A4a）：逐条
-/// 复用单条面的门（行级 admin 预取）与 `lt.set_status` 单条路径——M51
-/// 提案检测/版本链/审计事件原样生效；部分失败逐条上报互不阻断
-/// （整体恒 200）；空 ids / 超 100 / 非法 status → 400。
+/// POST /api/memories/status-batch 批量状态翻转：逐条复用单条面的门与单条路径（提案检测 /
+/// 版本链 / 审计事件原样生效），部分失败逐条上报、整体恒 200；空 ids / 超 100 / 非法 status → 400。
+/// 期望键只交给「批准在途提案」的条目（判定与服务层 apply 分支同一单源 `proposal_approval_of`）。
 pub(super) async fn status_batch(
     State(st): State<Arc<AppState>>,
     auth: Option<Extension<AuthContext>>,
@@ -512,21 +528,35 @@ pub(super) async fn status_batch(
     for id in &req.ids {
         // 预取 + 行级门（set_status 同款三分支：越权逐条 forbidden、
         // 缺 id 透传单条路径的 NotFound、读失败 fail-closed 记 error）
-        match prefetch_denied(lt.store.get_memory_quiet(id).await, &guard, Role::Admin) {
+        // 期望键只交给「批准在途提案」的条目——判定与服务层 apply 分支同一单源
+        let quiet = lt.store.get_memory_quiet(id).await;
+        let is_approval =
+            matches!(&quiet, Ok(Some(p)) if proposal_approval_of(p, &target).is_some());
+        match prefetch_denied(quiet, &guard, Role::Admin) {
             Ok(Some(_)) => results.push(serde_json::json!({
-                "id": id, "ok": false, "error": "forbidden",
-            })),
-            Ok(None) => match lt.set_status(id, target.clone(), &actor, &reason).await {
-                Ok(m) => results.push(serde_json::json!({
-                    "id": id, "ok": true, "memory": to_dto(&m),
-                })),
-                Err(e) => results.push(serde_json::json!({
-                    "id": id, "ok": false, "error": e.to_string(),
-                })),
-            },
-            Err(e) => results.push(serde_json::json!({
-                "id": id, "ok": false, "error": e.to_string(),
+                "id": id, "ok": false, "error": "forbidden", "code": "forbidden",
             })),
+            Ok(None) => {
+                let res = if is_approval {
+                    lt.set_status_with_expectation(
+                        id,
+                        target.clone(),
+                        &actor,
+                        &reason,
+                        req.expected_target_pinned,
+                    )
+                    .await
+                } else {
+                    lt.set_status(id, target.clone(), &actor, &reason).await
+                };
+                match res {
+                    Ok(m) => results.push(serde_json::json!({
+                        "id": id, "ok": true, "memory": to_dto(&m),
+                    })),
+                    Err(e) => results.push(batch_failure(id, &e)),
+                }
+            }
+            Err(e) => results.push(batch_failure(id, &e)),
         }
     }
     (
```

- [ ] **Step 4: 跑绿**

Run: `cargo test -p lingtai-server --test batch_status`
Expected: `batch_status 4 / 0（任务审查修复后 5 / 0，`t1c-batch.out`；终审修复波次补到 6 / 0——新增 `batch_informed_approval_applies_a_proposal_on_a_pinned_target`，`batch_carries_pinned_precondition_for_proposal_rows_only` 末尾补「置 conflict 带键」一臂，`t4-batch.out`）`（落盘 `/tmp/lt-n11-ctrl/t1b-batch.out`）。

- [ ] **Step 5: Commit**

```bash
git add crates/lingtai-server/src/api/memories.rs crates/lingtai-server/tests/batch_status.rs
git commit -m "feat: status-batch 接置顶前置条件——期望键只作用于批准在途提案的条目、失败项带结构化 code"
```

---

### Task 3: 前端共享确认函数、详情页改用、提案动词文案

**Files:**
- Modify: `crates/lingtai-server/static/js/common.js`（导出 `isLiveProposal`、`proposalApproval`；`proposalTag` 的 tooltip 按提案类型取键）
- Modify: `crates/lingtai-server/static/js/memory-detail.js`（删本地 `isLiveProposal`，`setStatus` 的提案段改用共享函数；409 处理不变）
- Modify: `crates/lingtai-server/static/js/i18n.js`（`rev.proposal.tip` 拆成 `rev.proposal.edit.tip` / `rev.proposal.deprecate.tip`；新增 `rev.batch.proposal.tip` / `rev.batch.pinned.skip` / `rev.batch.stale`，两语）

**Interfaces:**
- Produces（`common.js`）:
  - `export const isLiveProposal = (m) => …`——`m.status === "pending"` 且带 `proposal_kind` 与 `proposal_target`。
  - `export async function proposalApproval({ id, m, stale })`——弹框前重取本行，返回 `{ expected, pinned, body, danger, okText }` 或 `null`（让位：`stale()` 为真）。

详情页行为逐位不变，由 C2 段既有断言守（Task 5 的跑绿一并对账）。

- [ ] **Step 1: 实现**

```diff
diff --git a/crates/lingtai-server/static/js/common.js b/crates/lingtai-server/static/js/common.js
index c83d7644..8b7d0cf2 100644
--- a/crates/lingtai-server/static/js/common.js
+++ b/crates/lingtai-server/static/js/common.js
@@ -68,11 +68,17 @@ export function confirmAction({ title, body, danger = false, okText = t("common.
   });
 }
 
+// 在途提案行（详情页与审核页共用）：pending 且带提案指针——只有它转启用才
+// 应用提案。提案类型：deprecate 下线目标行，其余（edit）改写目标行。
+export const isLiveProposal = (m) => m?.status === "pending" && !!m.proposal_kind && !!m.proposal_target;
+const proposalTip = (m, id) => m?.proposal_kind === "deprecate"
+  ? t("rev.proposal.deprecate.tip", { id }) : t("rev.proposal.edit.tip", { id });
+
 // 提案 / 置顶标注 tag（审核面与详情页共用；m = MemoryDto 同形）：提案行
 // 「⚠ 提案」、行自身置顶「置顶行」、提案行且目标置顶「目标已置顶」（置顶
 // 行上的提案不自动应用、恒留人审）。尾随空格供标题格拼接。
 export const proposalTag = (m) => m.proposal_kind
-  ? `<span class="lt-tag gold" title="${esc(t("rev.proposal.tip", { id: m.proposal_target?.slice(0, 8) ?? "?" }))}">⚠ ${t("rev.proposal.tag")}</span> `
+  ? `<span class="lt-tag gold" title="${esc(proposalTip(m, m.proposal_target?.slice(0, 8) ?? "?"))}">⚠ ${t("rev.proposal.tag")}</span> `
   : "";
 export const pinnedTag = (m) => m.pinned
   ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.tip"))}">📌 ${t("rev.pinned.tag")}</span> `
@@ -81,6 +87,30 @@ export const targetPinnedTag = (m) => m.proposal_kind && m.proposal_target_pinne
   ? `<span class="lt-tag gold" title="${esc(t("rev.pinned.target.tip", { id: m.proposal_target?.slice(0, 8) ?? "?" }))}">📌 ${t("rev.pinned.target.tag")}</span> `
   : "";
 
+/* 批准在途提案的知情确认（详情页与审核页共用）：弹框前重取本行——置顶位随
+   本行回填、不触目标行 recency（重取失败沿用加载时的值）；正文点明目标与
+   置顶态，目标置顶转 danger（置顶行上的提案不自动应用——人工裁决）。回
+   { expected, pinned, body, danger, okText }：expected = 请求体要带的前置条件
+   键。stale() 为真（重取期间已有弹框开着，或本次点击已被更新的一次取代）
+   → 回 null，调用方直接作废：确认框是单实例，叠着开会让一次确认推动多份动作。
+   这份快照与文案在重取之后的同一段同步代码里定下来——确认期间的任何重读
+   都改不了请求体，用户看到的与声明的一致。 */
+export async function proposalApproval({ id, m, stale }) {
+  const now = await api(`/api/memories/${encodeURIComponent(id)}`).catch(() => null);
+  if (stale()) return null;
+  const target = m.proposal_target;
+  const pinned = now?.proposal_target_pinned !== undefined
+    ? now.proposal_target_pinned === true : m.proposal_target_pinned === true;
+  const body = proposalTip(m, target);
+  return {
+    expected: { expected_target_pinned: pinned },
+    pinned,
+    body: pinned ? `${body}\n${t("rev.pinned.target.tip", { id: target })}` : body,
+    danger: pinned,
+    okText: t("rev.st.approve.ok"),
+  };
+}
+
 export function busy(btn) {
   const prev = btn.innerHTML;
   btn.disabled = true;
diff --git a/crates/lingtai-server/static/js/i18n.js b/crates/lingtai-server/static/js/i18n.js
index 72171637..7868e7bb 100644
--- a/crates/lingtai-server/static/js/i18n.js
+++ b/crates/lingtai-server/static/js/i18n.js
@@ -399,6 +399,10 @@ const dicts = {
     "rev.batch.done": "批量完成：{n} 条已处理",
     "rev.batch.fail": "批量完成：成功 {ok} 条、失败 {fail} 条（首个错误：{first}）",
     "rev.batch.toomany": "选中 {n} 条超出单批上限 100——请分批处理",
+    "rev.batch.proposal.tip": "其中 {n} 条是在途提案——批准会改写或下线目标行",
+    "rev.batch.pinned.skip": "{n} 条的目标是置顶行，不随批量批准——请逐条点行内「批准」或打开详情页裁决",
+    "rev.batch.stale": "{n} 条的目标置顶状态已变化、未批准——列表已刷新，请逐条裁决",
+    "rev.batch.reread.fail": "选中的行里有不在当前页的、读取失败——未执行批量，请刷新后重试",
     "rev.empty.short": "暂无",
     "rev.empty.pending": "暂无待审核记忆",
     "rev.empty.conflict": "暂无矛盾记忆",
@@ -408,7 +412,8 @@ const dicts = {
     "rev.page.next": "下一页",
     "rev.page.info": "第 {page} 页",
     "rev.proposal.tag": "提案",
-    "rev.proposal.tip": "批准将改写目标 #{id}",
+    "rev.proposal.edit.tip": "批准将改写目标 #{id}",
+    "rev.proposal.deprecate.tip": "批准将下线目标 #{id}",
     "rev.pinned.tip": "人工置顶的常驻行",
     "rev.pinned.tag": "置顶行",
     "rev.pinned.target.tag": "目标已置顶",
@@ -1413,6 +1418,10 @@ const dicts = {
     "rev.batch.done": "Batch done: {n} processed",
     "rev.batch.fail": "Batch done: {ok} succeeded, {fail} failed (first error: {first})",
     "rev.batch.toomany": "{n} selected exceeds the 100-per-batch limit — split the batch",
+    "rev.batch.proposal.tip": "{n} of them are open proposals — approving rewrites or retires their target rows",
+    "rev.batch.pinned.skip": "{n} target a pinned row and stay out of the batch — approve each in its row or open it to decide",
+    "rev.batch.stale": "{n} skipped: the target's pinned state changed — the list is refreshed, decide each one",
+    "rev.batch.reread.fail": "A selected row is off-page and could not be re-read — nothing was sent; refresh and try again",
     "rev.empty.short": "None",
     "rev.empty.pending": "No pending memories",
     "rev.empty.conflict": "No conflict memories",
@@ -1422,7 +1431,8 @@ const dicts = {
     "rev.page.next": "Next",
     "rev.page.info": "Page {page}",
     "rev.proposal.tag": "Proposal",
-    "rev.proposal.tip": "Approving rewrites target #{id}",
+    "rev.proposal.edit.tip": "Approving rewrites target #{id}",
+    "rev.proposal.deprecate.tip": "Approving retires target #{id}",
     "rev.pinned.tip": "Manually pinned row",
     "rev.pinned.tag": "Pinned row",
     "rev.pinned.target.tag": "Target pinned",
diff --git a/crates/lingtai-server/static/js/memory-detail.js b/crates/lingtai-server/static/js/memory-detail.js
index 1c961dcd..58d13ac3 100644
--- a/crates/lingtai-server/static/js/memory-detail.js
+++ b/crates/lingtai-server/static/js/memory-detail.js
@@ -2,7 +2,7 @@
 // 数据面：GET /api/memories/{id}；GET /api/memories/{id}/versions；
 //        PATCH /api/memories/{id}（type/title/body/tags/confidence/expires_at/pinned）；
 //        POST /api/memories/{id}/status；POST /api/memories/{id}/rollback/{version_no}
-import { $, api, esc, fmtAt, init, message, confirmAction, busy, modalForm, relAt, loadScopeNames, scopeHtml, actorTitle, proposalTag, targetPinnedTag } from "./common.js";
+import { $, api, esc, fmtAt, init, message, confirmAction, busy, modalForm, relAt, loadScopeNames, scopeHtml, actorTitle, isLiveProposal, proposalApproval, proposalTag, targetPinnedTag } from "./common.js";
 import { t } from "./i18n.js";
 
 const id = new URLSearchParams(location.search).get("id") ?? "";
@@ -142,9 +142,6 @@ function sourceLink(s, scope) {
     : code;
 }
 
-// 在途提案行：pending 且带提案指针——只有它转启用才应用提案（改写 / 下线
-// 目标行）；归档的提案行（已应用或被驳回）只是历史行，不做提案标注
-const isLiveProposal = (m) => m?.status === "pending" && !!m.proposal_kind && !!m.proposal_target;
 // 提案批准流程的点击序号：弹框前有一次重取的 await，只认最后一次点击
 let approveSeq = 0;
 
@@ -318,32 +315,26 @@ async function setStatus(status) {
     },
     archived: { title: t("mem.st.disable.title"), body: t("mem.st.archived.body"), danger: true, okText: t("mem.ok.disable") },
   }[status] ?? { title: t("mem.st.fallback.title"), body: t("mem.st.fallback.body", { status: STATUS_NAME[status] ?? esc(status) }), okText: t("common.ok") };
-  // 在途提案行批准 = 改写 / 下线目标行：正文点明目标与置顶态，目标置顶转
-  // danger（置顶行上的提案不自动应用——人工裁决）；弹框前重取本行（置顶位
-  // 随本行回填、不触目标行 recency；重取失败沿用加载时的值）
+  // 在途提案行批准 = 改写 / 下线目标行：走共享的知情确认（审核页同一份）——
+  // 正文点明目标与置顶态、目标置顶转 danger（置顶行上的提案不自动应用——
+  // 人工裁决）、前置条件键带上确认框据以渲染的置顶态（键缺席按未置顶——
+  // 目标实为置顶则 409，重读后下一次确认必带 danger）；弹框前重取与让位
+  // 守卫都在 proposalApproval 里
   let expected = {};
   if (status === "active" && isLiveProposal(state.m)) {
-    const target = state.m.proposal_target;
     const seq = ++approveSeq;
-    const now = await api(`/api/memories/${encodeURIComponent(id)}`).catch(() => null);
-    // 重取期间让位：期间已有弹框开着（重复点击后先到的那份，或另点了回滚 /
-    // 编辑等入口——弹框各自是单实例，叠着开会让一次确认推动多份动作），或
-    // 本次点击已被更新的一次点击取代（响应错峰时取消后会复开）
-    if (seq !== approveSeq || document.querySelector("dialog[open]")) return;
-    if (now?.proposal_target_pinned !== undefined) {
-      state.m.proposal_target_pinned = now.proposal_target_pinned === true;
-    }
-    conf.body = t("rev.proposal.tip", { id: target });
-    conf.okText = t("rev.st.approve.ok");
-    // 知情确认的前置条件：批准在途提案时带上确认框据以渲染的目标置顶态
-    //（键缺席按未置顶——目标实为置顶则 409，重读后下一次确认必带 danger）。
-    // 这份快照与弹框文案在同一段同步代码里定下来：确认期间的任何重读都改
-    // 不了请求体——用户看到的与声明的一致
-    expected = { expected_target_pinned: state.m.proposal_target_pinned === true };
-    if (expected.expected_target_pinned) {
-      conf.body += `\n${t("rev.pinned.target.tip", { id: target })}`;
-      conf.danger = true;
-    }
+    const a = await proposalApproval({
+      id, m: state.m,
+      // 重取期间让位：期间已有弹框开着（另点了回滚 / 编辑等入口），或本次点击
+      // 已被更新的一次点击取代（响应错峰时取消后会复开）
+      stale: () => seq !== approveSeq || !!document.querySelector("dialog[open]"),
+    });
+    if (!a) return;
+    state.m.proposal_target_pinned = a.pinned;
+    conf.body = a.body;
+    conf.danger = a.danger;
+    conf.okText = a.okText;
+    expected = a.expected;
   }
   if (!(await confirmAction(conf))) return;
   await guard(async () => {
```

- [ ] **Step 2: 静态界面守卫（含 i18n 三道键集守卫）**

Run: `cargo test -p lingtai-server --test static_ui`
Expected: 42 / 0（落盘 `/tmp/lt-n11-ctrl/t1b-server.out`）。

- [ ] **Step 3: Commit**

```bash
git add crates/lingtai-server/static/js/common.js crates/lingtai-server/static/js/memory-detail.js crates/lingtai-server/static/js/i18n.js
git commit -m "feat: 批准在途提案的知情确认抽成共享函数——详情页改用（行为不变），提案动词按类型分「改写 / 下线」"
```

---

### Task 4: 审核页两个批准入口、队列行的置顶标记、样式

**Files:**
- Modify: `crates/lingtai-server/static/js/review.js`（`setStatus`、`batchSetStatus`、队列行 id 单元格；模块级 `approveSeq`）
- Modify: `crates/lingtai-server/static/css/app.css`（`.conflict-side .side-h` 加 `flex-wrap: wrap`）

**Interfaces:**
- Consumes: Task 3 的 `isLiveProposal` / `proposalApproval`；Task 2 的批量期望键与失败项 `code`。

- [ ] **Step 1: 实现**

```diff
diff --git a/crates/lingtai-server/static/css/app.css b/crates/lingtai-server/static/css/app.css
index 7938ca62..c31927d9 100644
--- a/crates/lingtai-server/static/css/app.css
+++ b/crates/lingtai-server/static/css/app.css
@@ -653,7 +653,7 @@ dialog.lt-palette::backdrop { background: rgba(0, 0, 0, .35); }
   background: var(--ant-bg-container); padding: 10px 12px; min-width: 0;
 }
 .conflict-side .side-h {
-  display: flex; gap: 8px; align-items: center;
+  display: flex; gap: 8px; align-items: center; flex-wrap: wrap;
   font-weight: 600; margin-bottom: 8px;
 }
 .conflict-side .side-title { margin: 8px 0 4px; font-size: 13.5px; }
diff --git a/crates/lingtai-server/static/js/review.js b/crates/lingtai-server/static/js/review.js
index 669ec2a2..a4877087 100644
--- a/crates/lingtai-server/static/js/review.js
+++ b/crates/lingtai-server/static/js/review.js
@@ -3,7 +3,7 @@
 // 裁决操作（留左/留右/误报驳回）是队列快操作，保留行内。
 // 数据面：GET /api/memories?status=…；GET /api/conflicts + POST .../resolve；
 //        POST /api/memories/{id}/status（批准/归档快操作）
-import { $, api, esc, fmtAt, init, message, confirmAction, busy, loadScopeNames, scopeHtml, proposalTag, pinnedTag, targetPinnedTag } from "./common.js";
+import { $, api, esc, fmtAt, init, message, confirmAction, busy, loadScopeNames, scopeHtml, isLiveProposal, proposalApproval, proposalTag, pinnedTag, targetPinnedTag } from "./common.js";
 import { t } from "./i18n.js";
 
 // 三段分页（批 15b A4b）：每页条数 + limit+1 探测下一页存在性
@@ -23,6 +23,9 @@ const state = {
   kbd: null,
   pre: null,
 };
+// 批准流程的点击序号：弹框前有一次重取的 await，只认最后一次点击
+let approveSeq = 0;
+let batchSeq = 0; // 批量流程里「重取不在当前页的选中条目」期间的让位序号
 
 const app = init({
   active: "/app/review", area: t("common.area.default"), crumb: t("rev.crumb"),
@@ -208,8 +211,9 @@ function queueCard(sg) {
         <tr${open ? ` class="expandable${state.kbd === c.id ? " kbd-selected" : ""}" data-cid="${esc(c.id)}" title="${t("rev.queue.expand")}"` : ""}>
           <td>${open ? `<span class="caret${expandedRow ? " open" : ""}">▶</span>` : ""}</td>
           <td>${KIND_TAG[c.kind] ?? esc(c.kind)}</td>
-          <td><code>${esc(c.left_id.slice(0, 12))}</code>${
-            c.right_id ? ` <span class="text-body-3">/</span> <code>${esc(c.right_id.slice(0, 12))}</code>` : ""}</td>
+          <td><code>${esc(c.left_id.slice(0, 12))}</code>${c.left_memory?.pinned ? " " + pinnedTag(c.left_memory) : ""}${
+            c.right_id ? ` <span class="text-body-3">/</span> <code>${esc(c.right_id.slice(0, 12))}</code>${
+              c.right_memory?.pinned ? " " + pinnedTag(c.right_memory) : ""}` : ""}</td>
           <td>${CQ_STATUS[c.status] ?? esc(c.status)}${
             c.resolution ? `<div class="text-body-3" style="margin-top:2px">${esc(c.resolution)}</div>` : ""}</td>
           <td style="max-width:320px; overflow:hidden; text-overflow:ellipsis; white-space:nowrap" title="${esc(c.evidence ?? "")}">
@@ -280,13 +284,38 @@ async function setStatus(id, status) {
     active: { title: t("rev.st.approve.title"), body: t("rev.st.approve.body", { id: esc(id.slice(0, 12)) }), okText: t("rev.st.approve.ok") },
     archived: { title: t("rev.st.archive.title"), body: t("rev.st.archive.body", { id: esc(id.slice(0, 12)) }), danger: true, okText: t("rev.st.archive.ok") },
   }[status];
+  // 在途提案行的批准走共享的知情确认（详情页同一份）：正文点明目标与置顶态、
+  // 目标置顶转 danger、请求带前置条件键；普通待审行照旧
+  let expected = {};
+  const row = fromConflict ? null : state.pending.rows.find((m) => m.id === id);
+  if (status === "active" && isLiveProposal(row)) {
+    const seq = ++approveSeq;
+    const a = await proposalApproval({
+      id, m: row,
+      stale: () => seq !== approveSeq || !!document.querySelector("dialog[open]"),
+    });
+    if (!a) return;
+    conf.body = a.body;
+    conf.danger = a.danger;
+    conf.okText = a.okText;
+    expected = a.expected;
+  }
   if (!(await confirmAction(conf))) return;
   await guard(async () => {
     const body = { status };
     if (fromConflict && status === "active") body.reason = "veto:review";
-    await api(`/api/memories/${encodeURIComponent(id)}/status`, {
-      method: "POST", body: JSON.stringify(body),
-    });
+    try {
+      await api(`/api/memories/${encodeURIComponent(id)}/status`, {
+        method: "POST", body: JSON.stringify({ ...body, ...expected }),
+      });
+    } catch (e) {
+      // 409 = 目标置顶态与确认时看到的不符：提示并重读本页（行上的「目标已
+      // 置顶」tag 与下一次确认文案跟上），由用户重新裁决；其余错误照常上横幅
+      if (e.status !== 409) throw e;
+      message(t("mem.st.stale"), false);
+      await reload();
+      return;
+    }
     message(status === "active" ? t("rev.st.done.active") : t("rev.st.done.archived"));
     await reload();
   });
@@ -296,7 +325,7 @@ async function setStatus(id, status) {
 // 部分失败逐条上报（fail 计数 + 前若干条 error 文案）；一页最多
 // PAGE=100 行恰为服务端 BATCH_LIMIT=100，选中超限防御性截断。
 async function batchSetStatus(status) {
-  const ids = [...state.selected];
+  let ids = [...state.selected];
   if (!ids.length) return;
   if (ids.length > 100) {
     message(t("rev.batch.toomany", { n: ids.length }));
@@ -305,21 +334,69 @@ async function batchSetStatus(status) {
   const conf = status === "active"
     ? { title: t("rev.batch.approve.title"), body: t("rev.batch.approve.body", { n: ids.length }), okText: t("rev.batch.approve.ok") }
     : { title: t("rev.batch.archive.title"), body: t("rev.batch.archive.body", { n: ids.length }), danger: true, okText: t("rev.batch.archive.ok") };
+  // 批准时的在途提案（详情页同口径的知情确认，批量的形态）：目标置顶的不随
+  // 批量——置顶行上的提案恒留人审，逐条点行内「批准」或打开详情页裁决；其余
+  // 随批量并声明「确认时目标未置顶」，确认期间目标被置顶的由服务端逐条答 stale
+  let expected;
+  if (status === "active") {
+    // 选择集跨页保留：不在当前页行里的选中条目批量前逐条重取后再判（当前页
+    // 的行用加载时的置顶位）；读不到就整批不发——状态未知的行不进批量
+    const onPage = state.pending.rows.filter((m) => state.selected.has(m.id));
+    const onPageIds = new Set(onPage.map((m) => m.id));
+    const offPage = ids.filter((id) => !onPageIds.has(id));
+    const seq = ++batchSeq;
+    const offRows = [];
+    for (const id of offPage) {
+      const m = await api(`/api/memories/${encodeURIComponent(id)}`).catch(() => null);
+      if (seq !== batchSeq) return; // 重取期间又被更新的一次批量点击取代
+      if (!m) {
+        message(t("rev.batch.reread.fail"), false);
+        return;
+      }
+      offRows.push(m);
+    }
+    // 已有弹框开着（另一份流程已到确认）：这份让位
+    if (offPage.length && document.querySelector("dialog[open]")) return;
+    const props = [...onPage, ...offRows].filter(isLiveProposal);
+    const pinnedProps = props.filter((m) => m.proposal_target_pinned === true);
+    if (pinnedProps.length) {
+      const skip = new Set(pinnedProps.map((m) => m.id));
+      ids = ids.filter((id) => !skip.has(id));
+      if (!ids.length) {
+        message(t("rev.batch.pinned.skip", { n: pinnedProps.length }), false);
+        return;
+      }
+      conf.body = t("rev.batch.approve.body", { n: ids.length }); // 第一行报实际发出的条数（被排除的不计）
+    }
+    // 第二行只报实际随批的在途提案（被排除的不计）——与第一行同一口径
+    if (props.length > pinnedProps.length) conf.body += `\n${t("rev.batch.proposal.tip", { n: props.length - pinnedProps.length })}`;
+    if (pinnedProps.length) {
+      conf.body += `\n${t("rev.batch.pinned.skip", { n: pinnedProps.length })}`;
+      conf.danger = true;
+    }
+    if (props.length > pinnedProps.length) expected = { expected_target_pinned: false };
+  }
   if (!(await confirmAction(conf))) return;
   await guard(async () => {
     const r = await api("/api/memories/status-batch", {
       method: "POST",
-      body: JSON.stringify({ ids, status, reason: "review batch" }),
+      body: JSON.stringify({ ids, status, reason: "review batch", ...expected }),
     });
+    // stale 单独报（目标置顶态与加载时不符、未批准——重读后逐条裁决），不计进
+    // 通用失败；其余失败照旧逐条上报
     const fails = (r.results ?? []).filter((x) => !x.ok);
-    if (fails.length) {
+    const stale = fails.filter((x) => x.code === "stale");
+    const rest = fails.filter((x) => x.code !== "stale");
+    if (stale.length) message(t("rev.batch.stale", { n: stale.length }), false);
+    if (rest.length) {
       message(t("rev.batch.fail", {
         ok: ids.length - fails.length,
-        fail: fails.length,
-        first: fails[0]?.error ?? "",
-      }));
-    } else {
-      message(t("rev.batch.done", { n: ids.length }));
+        fail: rest.length,
+        first: rest[0]?.error ?? "",
+      }), false); // 失败提示用错误样式（此前落在成功样式上）
+    } else if (ids.length > fails.length) {
+      // 有条目 stale 时成功条目照样报数（stale 已单独提示、不计进失败）
+      message(t("rev.batch.done", { n: ids.length - fails.length }));
     }
     state.selected.clear();
     await reload();
```

- [ ] **Step 2: 语法门**

Run: `node -e 'require("./scripts/ui-verify/syntax-check.cjs").checkScriptSyntax(["crates/lingtai-server/static/js","scripts/ui-verify"])'`（空数组 = 通过；`scripts/ui-verify.sh` 开跑前也先过这一道）

- [ ] **Step 3: Commit**

```bash
git add crates/lingtai-server/static/js/review.js crates/lingtai-server/static/css/app.css
git commit -m "feat: 审核页的单条 / 批量批准接上知情确认——目标置顶的提案不进批量、409 与 stale 提示并重读；裁决队列行内置顶一侧带标记"
```

---

### Task 5: 浏览器级断言（页面套件 C2 段末新增一段 + 裁决队列一条）

**Files:**
- Modify: `scripts/ui-verify/suite-pages.cjs`（`await page.context().close();` 之后、`// 9) 裁决队列` 之前新增一段；段 9 展开前加一条行内标记断言）

新增 29 条断言（新段 28 条 + 段 9 一条；页面套件 116 → 145；按提交比对 `check(` 的名字——基线 `42bbf2ab` 77 条 → 尖端 106 条，无移除无改名）：审核页单条批准在途提案 ×2、目标置顶的提案 ×1、知情批准（请求体带 `expected_target_pinned: true`）×1、409 ×2、加载后才置顶时弹框前重取拿到置顶态 ×1、普通待审行 ×2（不变性——改动前即成立）、批量批准 ×3（确认正文 2〔第一行报实际发出的条数、第二行只报实际随批的在途提案〕、请求体 1）、批量后置顶行上的提案仍在途 ×1、批量前不重取当前页的选中条目 ×1（不变性）、批量 stale ×2（单独提示 / stale 混成功时成功条数照样报数）、选中的只有置顶行提案 ×1、下线动词 ×1、提案 tag 的 tooltip 按类型取动词 ×1、单条连点让位 ×1（确认路径——确认框按 id 复用同一个实例，取消路径对让位守卫失效不敏感）、跨页选中 ×8（知情确认、只重取别页、请求体、别页的置顶行提案不进不带键的批量、重取失败整批不发、重取期间连点批量、两份重取一败一成、重取期间单条批准先开框 → 批量让位）、队列行内「置顶行」标记 ×1。新段里的顶层标识符带 `rv` / `x` 前缀，避开 C2 段既有声明（`onPlain` / `onPinned` / `raceArmed` / `raced` / `staleTip` / `late`）；翻页用 `turnTo`（先等页码变成目标页、再等目标行在场——只等行的话，锚点与当前页的行同页时会在旧 DOM 上空转）。

- [ ] **Step 1: 写断言**

```diff
diff --git a/scripts/ui-verify/suite-pages.cjs b/scripts/ui-verify/suite-pages.cjs
index c9a04ae5..c3e91a42 100644
--- a/scripts/ui-verify/suite-pages.cjs
+++ b/scripts/ui-verify/suite-pages.cjs
@@ -637,6 +637,577 @@ module.exports = async (ctx) => {
       reenable.text.includes("状态转为启用") && !reenable.text.includes("改写目标") && reenable.danger === false,
       JSON.stringify(reenable));
     await page.context().close();
+    // 10) 审核页批准入口的知情确认（批 N 十一级）：单条批准在途提案 = 详情页
+    // 同一份确认（点明目标与置顶态、目标置顶转 danger、请求带前置条件键）；
+    // 普通待审行不带键；409 提示并重读；批量批准——目标置顶的提案不进批量、
+    // 其余提案带「期望未置顶」、确认期间目标被置顶的逐条 stale 并提示
+    const tPlain = await mk("审核页 · 未置顶目标的提案目标");
+    await approve(tPlain);
+    const prPlain = await api(`/api/memories/${tPlain}/edit-proposal`, {
+      method: "POST",
+      body: JSON.stringify({ body: "审核页单条批准验证的提案修改内容，长度足够通过校验" }),
+    });
+    if (prPlain.status >= 300) throw new Error("proposal seed failed " + prPlain.status + " " + prPlain.text);
+    const plain2 = await mk("审核页 · 普通待审行");
+    const rpage = await newPage(browser, "review-approve");
+    await rpage.goto(base + `/?token=${rootTok}`);
+    await rpage.waitForSelector(".lt-sider nav");
+    const posts = [];
+    const gets = [];
+    rpage.on("request", (req) => {
+      if (req.method() === "GET") gets.push(req.url().replace(base, ""));
+      if (req.method() === "POST" && /\/api\/memories\/(status-batch|[^/]+\/status)$/.test(req.url())) {
+        posts.push({ url: req.url().replace(base, ""), body: JSON.parse(req.postData() ?? "{}") });
+      }
+    });
+    // 审核页加载到指定行都在场（待审段按页取）
+    const openReview = async (ids) => {
+      await rpage.goto(base + "/app/review");
+      await rpage.waitForSelector("td.rowlink");
+      await rpage.waitForFunction((want) => want.every((id) =>
+        document.querySelector(`button[data-status="active"][data-id="${id}"]`)), ids, { timeout: 15000 });
+    };
+    // 读当前打开的确认框 → 取消（不发请求）；peekConfirm = 点某行的「批准」+ 读
+    const peekDialog = async () => {
+      await rpage.waitForSelector("#lt-confirm[open]");
+      const out = {
+        text: await rpage.textContent("#lt-confirm .lt-confirm-text"),
+        danger: await rpage.$eval("#lt-confirm [data-ok]", (b) => b.classList.contains("danger")),
+        ok: await rpage.$eval("#lt-confirm [data-ok]", (b) => b.textContent.trim()),
+      };
+      await rpage.click("#lt-confirm [data-cancel]");
+      await rpage.waitForFunction(() => !document.querySelector("#lt-confirm[open]"));
+      return out;
+    };
+    const peekConfirm = async (id) => {
+      await rpage.click(`button[data-status="active"][data-id="${id}"]`);
+      return peekDialog();
+    };
+    // 点「批准」→ 确认 → 等该行离开待审面
+    const approveRow = async (id) => {
+      await rpage.click(`button[data-status="active"][data-id="${id}"]`);
+      await rpage.waitForSelector("#lt-confirm[open]");
+      await rpage.click("#lt-confirm [data-ok]");
+      await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`),
+        id, { timeout: 15000 });
+    };
+    // 轻提示（2.8 秒后自动移除——等待与取文本是同一次页面内求值）
+    const errTip = () => rpage.waitForFunction(() =>
+      document.querySelector("#lt-message .item.err")?.textContent ?? null, null, { timeout: 15000 })
+      .then((h) => h.jsonValue()).catch(() => "");
+    const PROPOSAL_BODY = "审核页批量批准验证的提案修改内容，长度足够通过校验";
+    // 建一条 active 目标（按需置顶）并对它提一条 edit 提案
+    const mkProposal = async (title, pinned) => {
+      const t = await mk(title);
+      await approve(t);
+      if (pinned) await patchPin(t, true);
+      const r = await api(`/api/memories/${t}/edit-proposal`, { method: "POST", body: JSON.stringify({ body: PROPOSAL_BODY }) });
+      if (r.status >= 300) throw new Error("proposal seed failed " + r.status + " " + r.text);
+      return { t, p: r.json.id };
+    };
+    await openReview([pr.json.id, prPlain.json.id, plain2]);
+    gets.length = 0;
+    const rvPlain = await peekConfirm(prPlain.json.id);
+    check("审核页：单条批准在途提案 → 确认正文点明目标、确认键为「批准」、未置顶不转 danger；弹框前重取本行、不回查目标行",
+      rvPlain.text.includes(`批准将改写目标 #${tPlain}`) && !rvPlain.text.includes("已置顶")
+        && rvPlain.ok === "批准" && rvPlain.danger === false
+        && gets.filter((u) => u === `/api/memories/${prPlain.json.id}`).length === 1
+        && !gets.includes(`/api/memories/${tPlain}`),
+      JSON.stringify({ rvPlain, gets }));
+    await approveRow(prPlain.json.id);
+    check("审核页：单条批准在途提案的请求体带确认时看到的置顶态（未置顶）",
+      JSON.stringify(posts.at(-1)) === JSON.stringify({ url: `/api/memories/${prPlain.json.id}/status`,
+        body: { status: "active", expected_target_pinned: false } }), JSON.stringify(posts.at(-1)));
+    const rvPinned = await peekConfirm(pr.json.id);
+    check("审核页：单条批准目标置顶的提案 → 确认正文点明目标与置顶态、转 danger",
+      rvPinned.text.includes(`批准将改写目标 #${tTarget}`) && rvPinned.text.includes("已置顶")
+        && rvPinned.danger === true && rvPinned.ok === "批准", JSON.stringify(rvPinned));
+    await approveRow(pr.json.id);
+    check("审核页：知情批准置顶行上的提案 → 请求体带 expected_target_pinned: true、提案应用",
+      JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active", expected_target_pinned: true })
+        && (await api(`/api/memories/${tTarget}`)).json.body === "提案修改后的全新内容，长度足够通过校验",
+      JSON.stringify(posts.at(-1)));
+    const rvRow = await peekConfirm(plain2);
+    check("审核页：普通待审行走通用确认文案、不提目标、不转 danger",
+      rvRow.text.includes("批准生效") && !rvRow.text.includes("改写目标") && rvRow.danger === false, JSON.stringify(rvRow));
+    await approveRow(plain2);
+    check("审核页：普通待审行的批准请求体不带前置条件键（wire 逐位不变）",
+      JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active" }), JSON.stringify(posts.at(-1)));
+
+    // 409：弹框前重取说「未置顶」，重取到确认之间目标被置顶——带确认时看到的
+    // 置顶态发出去，服务端答 409，页面提示并重读本页
+    const rvRace = await mkProposal("审核页 · 竞态目标", false);
+    await openReview([rvRace.p]);
+    let rvRaceArmed = true;
+    await rpage.route(`**/api/memories/${rvRace.p}`, async (route) => {
+      if (!rvRaceArmed || route.request().method() !== "GET") { await route.continue(); return; }
+      rvRaceArmed = false;
+      const resp = await route.fetch();
+      await patchPin(rvRace.t, true);
+      await route.fulfill({ response: resp });
+    });
+    let rvRaceStatus = 0;
+    const rvOnRace = async (resp) => {
+      if (resp.request().method() === "POST" && resp.url().endsWith(`/api/memories/${rvRace.p}/status`)) rvRaceStatus = resp.status();
+    };
+    rpage.on("response", rvOnRace);
+    const rvRacePath = `/api/memories/${rvRace.p}/status`;
+    allow4xx.add(rvRacePath); // 有意制造的 409：在「无 4xx-5xx」守卫上放行本路径，用完即撤
+    await rpage.click(`button[data-status="active"][data-id="${rvRace.p}"]`);
+    await rpage.waitForSelector("#lt-confirm[open]");
+    const rvRaced = await rpage.textContent("#lt-confirm .lt-confirm-text");
+    await rpage.click("#lt-confirm [data-ok]");
+    const rvRaceTip = await errTip();
+    const rvRaceTag = await rpage.waitForFunction((id) =>
+      [...document.querySelectorAll(`tr:has(button[data-id="${id}"]) .lt-tag`)].some((s) => s.textContent.includes("目标已置顶")),
+      rvRace.p, { timeout: 15000 }).then(() => true).catch(() => false);
+    rpage.off("response", rvOnRace);
+    await rpage.unroute(`**/api/memories/${rvRace.p}`);
+    allow4xx.delete(rvRacePath);
+    check("审核页：重取到确认之间目标被置顶 → 批准请求带确认时看到的置顶态、服务端答 409",
+      !rvRaced.includes("已置顶") && rvRaceStatus === 409
+        && JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active", expected_target_pinned: false }),
+      JSON.stringify({ rvRaceStatus, rvRaced, post: posts.at(-1) }));
+    check("审核页：409 → 页面提示置顶状态已变并重读本页（行上带「目标已置顶」tag）",
+      /置顶状态已变化/.test(rvRaceTip ?? "") && rvRaceTag, JSON.stringify({ rvRaceTip, rvRaceTag }));
+
+    // 加载后目标才被置顶：弹框前重取拿到置顶态——确认带置顶提示、转 danger、请求带 true（软等待：没应用成就是断言红）
+    const rvLateCase = await mkProposal("审核页 · 加载后置顶的目标", false);
+    await openReview([rvLateCase.p]);
+    await patchPin(rvLateCase.t, true);
+    const rvLate = await peekConfirm(rvLateCase.p);
+    await rpage.click(`button[data-status="active"][data-id="${rvLateCase.p}"]`);
+    await rpage.waitForSelector("#lt-confirm[open]");
+    await rpage.click("#lt-confirm [data-ok]");
+    await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`), rvLateCase.p, { timeout: 15000 })
+      .catch(() => null);
+    check("审核页：加载后目标才被置顶 → 弹框前重取拿到置顶态（确认带置顶提示、转 danger、请求带 true、提案应用）",
+      rvLate.text.includes("已置顶") && rvLate.danger === true
+        && JSON.stringify(posts.at(-1)?.body) === JSON.stringify({ status: "active", expected_target_pinned: true })
+        && (await api(`/api/memories/${rvLateCase.t}`)).json.body === PROPOSAL_BODY,
+      JSON.stringify({ rvLate, post: posts.at(-1) }));
+
+    // 批量批准：目标置顶的提案不进批量（留在待审面）、其余提案带「期望未置顶」
+    const select = async (ids) => { for (const id of ids) await rpage.check(`input[data-sel="${id}"]`); };
+    const plain3 = await mk("审核页 · 批量普通行");
+    const bPlain = await mkProposal("审核页 · 批量未置顶目标", false);
+    const bPinned = await mkProposal("审核页 · 批量置顶目标", true);
+    await openReview([plain3, bPlain.p, bPinned.p]);
+    await select([plain3, bPlain.p, bPinned.p]);
+    gets.length = 0; // 批量前后的单条读取都记在 gets 里
+    await rpage.click('button[data-batch="active"]');
+    const batchConf = await peekDialog();
+    check("审核页：批量批准的确认正文第一行报实际发出的条数、第二行只报实际随批的在途提案、报置顶行提案条数、转 danger",
+    batchConf.text.includes("将把选中的 2 条记忆置为启用") && batchConf.text.includes("其中 1 条是在途提案")
+        && batchConf.text.includes("1 条的目标是置顶行，不随批量批准") && batchConf.danger === true, JSON.stringify(batchConf));
+    // 当前页的行用加载时的置顶位、不回查（回查会让「加载后才置顶」的行在确认前就被排除，
+    // 走不到 stale 那条路）——别页选中的才重取，见跨页那几条
+    check("审核页：批量前不重取当前页的选中条目（当前页的行用加载时的置顶位）",
+      ![plain3, bPlain.p, bPinned.p].some((id) => gets.includes(`/api/memories/${id}`)), JSON.stringify(gets));
+    // 取消后选中态保留（选择集在页面状态里）——再点一次并确认
+    await rpage.click('button[data-batch="active"]');
+    await rpage.waitForSelector("#lt-confirm[open]");
+    await rpage.click("#lt-confirm [data-ok]");
+    await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`), bPlain.p, { timeout: 15000 });
+    const batchPost = posts.filter((p) => p.url === "/api/memories/status-batch").at(-1);
+    check("审核页：批量批准的请求体不含置顶行上的提案、其余提案带「期望未置顶」",
+      !!batchPost && [...batchPost.body.ids].sort().join() === [plain3, bPlain.p].sort().join()
+        && batchPost.body.expected_target_pinned === false && batchPost.body.status === "active",
+      JSON.stringify(batchPost));
+    // 重读后置顶行上的提案回到待审面（软等待：被应用了就是断言红，不截断后面的断言）
+    const stayed = await rpage.waitForFunction((id) => !!document.querySelector(`button[data-status="active"][data-id="${id}"]`),
+      bPinned.p, { timeout: 15000 }).then(() => true, () => false);
+    const stillPinned = await api(`/api/memories/${bPinned.p}`);
+    const bTarget = await api(`/api/memories/${bPlain.t}`);
+    const qTarget = await api(`/api/memories/${bPinned.t}`);
+    check("审核页：批量后置顶行上的提案仍在待审面与在途、目标未被改写；未置顶目标的提案已应用",
+      stayed && stillPinned.json.status === "pending" && qTarget.json.body !== PROPOSAL_BODY && bTarget.json.body === PROPOSAL_BODY,
+      JSON.stringify({ stayed, status: stillPinned.json.status, q: qTarget.json.body, b: bTarget.json.body }));
+
+    // 批量 stale：加载后目标才被置顶——确认时行数据仍是「未置顶」，服务端对该条
+    // 答 stale，页面单独提示并重读（行上带「目标已置顶」tag）
+    const sCase = await mkProposal("审核页 · 批量竞态目标", false);
+    await openReview([sCase.p]);
+    await patchPin(sCase.t, true);
+    await select([sCase.p]);
+    await rpage.click('button[data-batch="active"]');
+    const rvStaleConf = await peekDialog();
+    await rpage.click('button[data-batch="active"]');
+    await rpage.waitForSelector("#lt-confirm[open]");
+    await rpage.click("#lt-confirm [data-ok]");
+    // 提示不分成败样式一并数（通用失败提示此前是成功样式——一并计入条数）
+    const tipsNow = () => rpage.waitForFunction(() => {
+      const els = [...document.querySelectorAll("#lt-message .item")];
+      return els.length ? els.map((e) => e.textContent.trim()) : null;
+    }, null, { timeout: 15000 }).then((h) => h.jsonValue()).catch(() => []);
+    await tipsNow();
+    await rpage.waitForTimeout(300); // 两条提示若同步连发，稳定后再取一次
+    const rvStaleTips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
+    const rvStaleTag = await rpage.waitForFunction((id) =>
+      [...document.querySelectorAll(`tr:has(button[data-id="${id}"]) .lt-tag`)].some((s) => s.textContent.includes("目标已置顶")),
+      sCase.p, { timeout: 15000 }).then(() => true).catch(() => false);
+    check("审核页：批量批准的确认正文报在途提案条数、目标未置顶不转 danger",
+      rvStaleConf.text.includes("其中 1 条是在途提案") && !rvStaleConf.text.includes("不随批量批准") && rvStaleConf.danger === false,
+      JSON.stringify(rvStaleConf));
+    check("审核页：批量里确认期间目标被置顶 → 该条 stale、页面单独提示（恰一条）并重读（提案仍在途）",
+      rvStaleTips.length === 1 && /1 条的目标置顶状态已变化/.test(rvStaleTips[0] ?? "") && rvStaleTag
+        && (await api(`/api/memories/${sCase.p}`)).json.status === "pending", JSON.stringify({ rvStaleTips, rvStaleTag }));
+
+      // stale 与成功混合：一条 stale、一条成功 → stale 单独提示，成功的条数照样
+      // 报数（此前这个形态只出 stale 提示，另一条成功与否不可见）
+      const mxMate = await mk("审核页 · 批量 stale 混成功的普通行");
+      const mxCase = await mkProposal("审核页 · 批量 stale 混成功的目标", false);
+      await openReview([mxCase.p, mxMate]);
+      await select([mxCase.p, mxMate]);
+      await patchPin(mxCase.t, true); // 页面行数据仍是「未置顶」→ 确认后该条 stale
+      await rpage.click('button[data-batch="active"]');
+      const mxConf = await peekDialog();
+      await rpage.click('button[data-batch="active"]');
+      await rpage.waitForSelector("#lt-confirm[open]");
+      await rpage.click("#lt-confirm [data-ok]");
+      await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
+        mxMate, { timeout: 15000 }).catch(() => null);
+      await rpage.waitForTimeout(400); // 两条提示若不同步连发，稳定后再取
+      const mxTips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
+      check("审核页：批量里一条 stale、一条成功 → stale 单独提示，成功的条数照样报数",
+        mxTips.length === 2 && mxTips.some((x) => /1 条的目标置顶状态已变化/.test(x))
+          && mxTips.some((x) => /批量完成：1 条已处理/.test(x))
+          && (await api(`/api/memories/${mxMate}`)).json.status === "active"
+          && (await api(`/api/memories/${mxCase.p}`)).json.status === "pending",
+        JSON.stringify({ mxConf, mxTips }));
+
+
+    // 选中的只有目标置顶的提案：不出确认框、直接提示、不发批量请求
+    const onlyPinned = await mkProposal("审核页 · 仅置顶行提案的批量", true);
+    await openReview([onlyPinned.p]);
+    await select([onlyPinned.p]);
+    const postsBeforeOnly = posts.length;
+    await rpage.click('button[data-batch="active"]');
+    const onlyTip = await errTip();
+    const onlyDialog = await rpage.$$eval("#lt-confirm[open]", (d) => d.length);
+    if (onlyDialog) await rpage.click("#lt-confirm [data-cancel]").catch(() => null);
+    check("审核页：选中的只有目标置顶的提案 → 不出确认框、直接提示「不随批量批准」、未发批量请求",
+      /1 条的目标是置顶行，不随批量批准/.test(onlyTip ?? "") && onlyDialog === 0 && posts.length === postsBeforeOnly
+        && (await api(`/api/memories/${onlyPinned.p}`)).json.status === "pending",
+      JSON.stringify({ onlyTip, onlyDialog, posts: posts.length - postsBeforeOnly }));
+
+    // 下线类提案的动词（批准 = 下线目标行，不是「改写」）
+    const tDep = await mk("审核页 · 下线提案目标");
+    await approve(tDep);
+    const prDep = await api(`/api/memories/${tDep}/deprecate-proposal`, { method: "POST",
+      body: JSON.stringify({ reason: "内容过时应废弃" }) });
+    if (prDep.status >= 300) throw new Error("proposal seed failed " + prDep.status + " " + prDep.text);
+    await openReview([prDep.json.id, onlyPinned.p]);
+    const rvOnDep = await peekConfirm(prDep.json.id);
+    check("审核页：下线类提案的确认正文是「下线目标」、不是「改写」",
+      rvOnDep.text.includes(`批准将下线目标 #${tDep}`) && !rvOnDep.text.includes("改写"), JSON.stringify(rvOnDep));
+
+      // 提案 tag 的 tooltip 按类型取动词（与确认正文同一个函数）；编辑类拿仍在
+      // 待审面的 onlyPinned 那条对照
+      const rvTagSel = (id) => `tr:has(button[data-id="${id}"]) span.lt-tag[title^="批准将"]`;
+      const rvDepTip = await rpage.$eval(rvTagSel(prDep.json.id), (el) => el.title).catch(() => null);
+      const rvEditTip = await rpage.$eval(rvTagSel(onlyPinned.p), (el) => el.title).catch(() => null);
+      check("审核页：提案 tag 的 tooltip 按类型取动词——下线类「批准将下线目标」、编辑类「批准将改写目标」",
+        rvDepTip === `批准将下线目标 #${tDep.slice(0, 8)}` && rvEditTip === `批准将改写目标 #${onlyPinned.t.slice(0, 8)}`,
+        JSON.stringify({ rvDepTip, rvEditTip }));
+
+
+    // 重入保护：把弹框前重取扣住，期间连点两次「批准」。确认框是同一个实例，
+    // 两份流程都在的话一次确认会双双落地——先点的那份让位，所以只发一次
+    // 状态请求（详情页同款断言）。改动前：第一份弹框立刻罩住页面，第二次点不下去
+    let depGate;
+    const depHold = new Promise((r) => { depGate = r; });
+    await rpage.route(`**/api/memories/${prDep.json.id}`, async (route) => {
+      if (route.request().method() !== "GET") { await route.continue(); return; }
+      await depHold; await route.continue();
+    });
+    const postsBefore = posts.length;
+    const depSel = `button[data-status="active"][data-id="${prDep.json.id}"]`;
+    await rpage.click(depSel);
+    const second = await rpage.click(depSel, { timeout: 5000 })
+      .then(() => "clicked", (e) => `blocked: ${String(e.message).split("\n")[0]}`);
+    depGate();
+    await rpage.waitForSelector("#lt-confirm[open]");
+    await rpage.click("#lt-confirm [data-ok]");
+    await rpage.waitForFunction((x) => !document.querySelector(`button[data-status="active"][data-id="${x}"]`),
+      prDep.json.id, { timeout: 15000 }).catch(() => null);
+    await rpage.waitForTimeout(400);
+    const reopened = await rpage.$$eval("dialog[open]", (d) => d.length);
+    // 路由不在放行后撤：处理函数还在途时 unroute 会让路由被自动处理
+    await rpage.unroute(`**/api/memories/${prDep.json.id}`);
+    check("审核页：重取期间连点「批准」→ 第二次点得下去、只出一份弹框、一次确认只发一次状态请求、之后不复开",
+      second === "clicked" && posts.length === postsBefore + 1 && reopened === 0,
+      JSON.stringify({ second, posts: posts.length - postsBefore, reopened }));
+
+    // 跨页选中：选择集跨页保留——不在当前页的选中条目批量前逐条重取后再判
+    //（待审面缺省按修改时间降序：先建的行落在后页）
+    const xOld = await mkProposal("审核页 · 跨页置顶目标", true); // 先建 → 第 2 页
+    let xFillLast = null; // 最新的填充行（确定在第 1 页——翻回时的在场锚点；最旧的那条与 xOld.p 同在第 2 页）
+    for (let i = 0; i < 105; i++) {
+      xFillLast = await mk(`审核页 · 跨页填充 ${i}`);
+    }
+    const xNew = await mkProposal("审核页 · 跨页未置顶目标", false);
+    const xPlain = await mk("审核页 · 跨页普通行");
+    // 翻页并等到位：先等页码变成期望页、再等目标行在场。只等行的话，翻页前就
+    // 在旧页上的行（最旧的填充行与 xOld.p 同在第 2 页）会让等待空转——实测翻页请求被
+    // 延迟时 32 毫秒即返回、页码未变，随后的批量落在哪一页取决于时序
+    // 页码可读才返回：上一小节的批量会触发整页重读，加载态下不渲染分页器
+    const rvPageNo = () => rpage.waitForFunction(() => {
+      const el = document.querySelector('button[data-seg="pending"][data-dir="1"]')?.parentElement?.querySelector("span");
+      const m = /(\d+)/.exec(el?.textContent ?? "");
+      return m ? Number(m[1]) : null;
+    }, null, { timeout: 15000 }).then((h) => h.jsonValue());
+    const turnTo = async (dir, id) => {
+      const from = await rvPageNo();
+      if (!Number.isInteger(from)) throw new Error("pager not rendered");
+      await rpage.click(`button[data-seg="pending"][data-dir="${dir}"]`);
+      await rpage.waitForFunction((want) => {
+        const el = document.querySelector('button[data-seg="pending"][data-dir="1"]')?.parentElement?.querySelector("span");
+        const m = /(\d+)/.exec(el?.textContent ?? "");
+        return !!m && Number(m[1]) === want;
+      }, from + dir, { timeout: 15000 });
+      await rpage.waitForFunction((x) => !!document.querySelector(`button[data-status="active"][data-id="${x}"]`),
+        id, { timeout: 15000 });
+    };
+    await openReview([xNew.p, xPlain]);
+    await select([xNew.p, xPlain]); // 第 1 页：未置顶目标的提案 + 普通行
+    await turnTo(1, xOld.p); // 第 2 页：置顶目标的提案
+    await select([xOld.p]);
+    await turnTo(-1, xNew.p); // 翻回第 1 页（选择集保留）
+    gets.length = 0;
+    await rpage.click('button[data-batch="active"]');
+    const xConf = await peekDialog();
+    check("审核页：跨页选中的置顶行提案也进知情确认——第一行报实际发出的条数、第二行只报实际随批的在途提案、第三行点明置顶行提案条数、转 danger",
+    xConf.text.includes("将把选中的 2 条记忆置为启用") && xConf.text.includes("其中 1 条是在途提案")
+        && xConf.text.includes("1 条的目标是置顶行，不随批量批准") && xConf.danger === true, JSON.stringify(xConf));
+    check("审核页：跨页批量只重取不在当前页的选中条目（当前页的行不回查）",
+      gets.filter((u) => u === `/api/memories/${xOld.p}`).length === 1
+        && !gets.includes(`/api/memories/${xNew.p}`) && !gets.includes(`/api/memories/${xPlain}`), JSON.stringify(gets));
+    // 取消后选择态保留——再点一次并确认
+    await rpage.click('button[data-batch="active"]');
+    await rpage.waitForSelector("#lt-confirm[open]");
+    await rpage.click("#lt-confirm [data-ok]");
+    await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
+      xNew.p, { timeout: 15000 });
+    const xPost = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
+    check("审核页：跨页批量的请求体不含别页的置顶行提案、其余提案带「期望未置顶」；别页那条仍在途、目标未被改写",
+      !!xPost && JSON.stringify([...xPost.body.ids].sort()) === JSON.stringify([xNew.p, xPlain].sort())
+        && xPost.body.expected_target_pinned === false
+        && (await api(`/api/memories/${xOld.p}`)).json.status === "pending"
+        && (await api(`/api/memories/${xOld.t}`)).json.body !== PROPOSAL_BODY
+        && (await api(`/api/memories/${xNew.t}`)).json.body === PROPOSAL_BODY, JSON.stringify(xPost));
+
+    // 危险形态：当前页只选了普通行（批里没有别的提案 → 不带键）——别页选中的
+    // 置顶行提案若漏判，会随批量被直接应用。前置：别页那条仍在待审面（上一条
+    // 断言若已红——它被应用掉了——这里直接判红，不截断后面的段）
+    const xPlain2 = await mk("审核页 · 跨页普通行二");
+    const xStill2 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
+    let xConf2 = null;
+    let xPost2 = null;
+    if (xStill2) {
+      await openReview([xPlain2]);
+      await select([xPlain2]);
+      await turnTo(1, xOld.p);
+      await select([xOld.p]);
+      await turnTo(-1, xPlain2);
+      await rpage.click('button[data-batch="active"]');
+      xConf2 = await peekDialog();
+      await rpage.click('button[data-batch="active"]');
+      await rpage.waitForSelector("#lt-confirm[open]");
+      await rpage.click("#lt-confirm [data-ok]");
+      await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
+        xPlain2, { timeout: 15000 });
+      xPost2 = posts.filter((x) => x.url === "/api/memories/status-batch").at(-1);
+    }
+    // 随批的没有在途提案就不出第二行（第二行说的是「其中」——第一行实际发出的那几条里）
+    check("审核页：当前页只选普通行时，别页选中的置顶行提案不进不带键的批量——仍在途、目标未被改写；随批没有在途提案就不出第二行",
+    xStill2 && xConf2.text.includes("将把选中的 1 条记忆置为启用") && !xConf2.text.includes("在途提案")
+    && xConf2.text.includes("1 条的目标是置顶行，不随批量批准") && xConf2.danger === true
+        && !!xPost2 && JSON.stringify(xPost2.body.ids) === JSON.stringify([xPlain2])
+        && xPost2.body.expected_target_pinned === undefined
+        && (await api(`/api/memories/${xOld.p}`)).json.status === "pending"
+        && (await api(`/api/memories/${xOld.t}`)).json.body !== PROPOSAL_BODY,
+      JSON.stringify({ xStill2, xConf2, xPost2 }));
+
+    // 重取失败 → 整批不发（状态未知的行不进批量）。前置：别页那条提案仍在
+    // 待审面（上一条断言若已红——它被应用掉了——这里直接判红，不截断后面的段）
+    const xStill = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
+    const postsBeforeX = posts.length;
+    let xFailTip = null;
+    let xFailDialog = -1;
+    if (xStill) {
+      await turnTo(1, xOld.p);
+      await select([xOld.p]);
+      await turnTo(-1, xFillLast);
+      const xFailPath = `/api/memories/${xOld.p}`;
+      allow4xx.add(xFailPath); // 有意制造的 500：在「无 4xx-5xx」守卫上放行本路径，用完即撤
+      let xArm = true;
+      await rpage.route(`**/api/memories/${xOld.p}`, async (route) => {
+        if (!xArm || route.request().method() !== "GET") { await route.continue(); return; }
+        xArm = false;
+        await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "reread probe" }) });
+      });
+      await rpage.click('button[data-batch="active"]');
+      xFailTip = await errTip();
+      xFailDialog = await rpage.$$eval("#lt-confirm[open]", (d) => d.length);
+      await rpage.unroute(`**/api/memories/${xOld.p}`);
+      allow4xx.delete(xFailPath);
+    }
+    check("审核页：不在当前页的选中条目重取失败 → 整批不发（提示、不出确认框、未发批量请求）",
+      xStill && /读取失败——未执行批量/.test(xFailTip ?? "") && xFailDialog === 0
+        && posts.length === postsBeforeX
+        && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
+      JSON.stringify({ xStill, xFailTip, xFailDialog, posts: posts.length - postsBeforeX }));
+
+      // 重取不在当前页的选中条目期间连点批量：两份流程只有一份走到确认——一次
+      // 确认只发一次批量请求、不出「读取失败」提示（让位守卫 batchSeq；单条入口
+      // 的同款断言在前）。前置：别页那条提案仍在待审面。新行靠翻页两次刷进
+      // 当前页（整页导航会丢选择集）
+      const xStill3 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
+      let xRace = { second: null, posts: -1, reopened: -1, tips: null, first: null };
+      if (xStill3) {
+        const xMate = await mk("审核页 · 跨页连点的同页普通行"); // 最新 → 第 1 页首位
+        await turnTo(1, xOld.p);
+        await turnTo(-1, xMate);
+        await select([xMate]); // 选择集 = {xOld.p（第 2 页）, xMate}
+        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
+        let xGate;
+        const xHold = new Promise((r) => { xGate = r; });
+        await rpage.route(`**/api/memories/${xOld.p}`, async (route) => {
+          if (route.request().method() !== "GET") { await route.continue(); return; }
+          await xHold; await route.continue();
+        });
+        const xPb = posts.length;
+        const xBatch = 'button[data-batch="active"]';
+        await rpage.click(xBatch);
+        xRace.second = await rpage.click(xBatch, { timeout: 5000 })
+          .then(() => "clicked", (e) => `blocked: ${String(e.message).split("\n")[0]}`);
+        xGate();
+        await rpage.waitForSelector("#lt-confirm[open]");
+        xRace.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
+        await rpage.click("#lt-confirm [data-ok]");
+        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
+          xMate, { timeout: 15000 }).catch(() => null);
+        await rpage.waitForTimeout(400);
+        xRace.posts = posts.filter((x, i) => i >= xPb && x.url === "/api/memories/status-batch").length;
+        xRace.reopened = await rpage.$$eval("dialog[open]", (d) => d.length);
+        xRace.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
+        await rpage.unroute(`**/api/memories/${xOld.p}`);
+      }
+      check("审核页：重取不在当前页的选中条目期间连点批量 → 一次确认只发一次批量请求、不出「读取失败」提示、之后不复开",
+        xStill3 && xRace.second === "clicked" && xRace.posts === 1 && xRace.reopened === 0
+          && !!xRace.tips && !xRace.tips.some((x) => /读取失败/.test(x))
+          && /将把选中的 1 条记忆置为启用/.test(xRace.first ?? "")
+          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
+        JSON.stringify(xRace));
+
+      // 两份重取一败一成：被取代的那份若先失败，不得多出「读取失败」提示（batchSeq
+      // 让位在失败分支之前）；取代的那份照常开确认。前置：上一条的批量已发出并清空
+      // 选择集、别页那条提案仍在待审面
+      const xUntil = async (cond, ms = 5000) => {
+        const t0 = Date.now();
+        while (!cond() && Date.now() - t0 < ms) await rpage.waitForTimeout(20);
+        return cond();
+      };
+      const xStill4 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
+      let xTwo = { second: null, held: 0, dialogs: -1, tips: null, first: null, posts: -1 };
+      if (xStill4) {
+        const xMate2 = await mk("审核页 · 跨页一败一成的同页普通行"); // 最新 → 第 1 页首位
+        await turnTo(1, xOld.p);
+        await select([xOld.p]);
+        await turnTo(-1, xMate2);
+        await select([xMate2]); // 选择集 = {xOld.p（第 2 页）, xMate2}
+        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
+        const xPath2 = `/api/memories/${xOld.p}`;
+        allow4xx.add(xPath2); // 有意制造的 500：在「无 4xx-5xx」守卫上放行本路径，用完即撤
+        const xHeld = [];
+        let xGate2;
+        const xHold2 = new Promise((r) => { xGate2 = r; });
+        await rpage.route(`**${xPath2}`, async (route) => {
+          if (route.request().method() !== "GET") { await route.continue(); return; }
+          const nth = xHeld.push(route) - 1;
+          await xHold2;
+          if (nth === 0) { // 第一份流程的重取失败、第二份照常
+            await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "reread probe" }) });
+          } else {
+            await route.continue();
+          }
+        });
+        const xPb2 = posts.length;
+        const xBatch2 = 'button[data-batch="active"]';
+        await rpage.click(xBatch2);
+        xTwo.second = await rpage.click(xBatch2, { timeout: 5000 })
+          .then(() => "clicked", (e) => `blocked: ${String(e.message).split("\n")[0]}`);
+        await xUntil(() => xHeld.length >= 2);
+        xTwo.held = xHeld.length;
+        xGate2();
+        await rpage.waitForSelector("#lt-confirm[open]");
+        xTwo.dialogs = await rpage.$$eval("dialog[open]", (d) => d.length);
+        xTwo.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
+        xTwo.tips = await rpage.$$eval("#lt-message .item", (els) => els.map((e) => e.textContent.trim()));
+        await rpage.click("#lt-confirm [data-ok]");
+        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
+          xMate2, { timeout: 15000 }).catch(() => null);
+        await rpage.waitForTimeout(400);
+        xTwo.posts = posts.filter((x, i) => i >= xPb2 && x.url === "/api/memories/status-batch").length;
+        await rpage.unroute(`**${xPath2}`);
+        allow4xx.delete(xPath2);
+      }
+      check("审核页：重取期间连点批量、两份重取一败一成 → 只出一份确认、不出「读取失败」提示、只发一次批量请求",
+        xStill4 && xTwo.second === "clicked" && xTwo.held === 2 && xTwo.dialogs === 1 && xTwo.posts === 1
+          && !!xTwo.tips && !xTwo.tips.some((x) => /读取失败/.test(x))
+          && /将把选中的 1 条记忆置为启用/.test(xTwo.first ?? "")
+          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
+        JSON.stringify(xTwo));
+
+      // 重取期间别的流程先开了框（这里是单条批准的确认）：批量让位——放行后仍只有
+      // 那一个框、正文没被改写成批量的，确认后只发单条那一次状态请求、不发批量
+      // 请求（dialog[open] 让位守卫；batchSeq 管不了这个触发源）。前置同上
+      const xStill5 = (await api(`/api/memories/${xOld.p}`)).json.status === "pending";
+      let xYield = { solo: null, first: null, dialogs: -1, after: null, status: null, batch: -1, reopened: -1 };
+      if (xStill5) {
+        const xYMate = await mk("审核页 · 跨页让位的同页普通行"); // 随批的那一条：没有它，批量只剩被排除的置顶行提案、走不到确认框
+        const xSolo = await mkProposal("审核页 · 跨页让位的同页提案", false); // 最新 → 第 1 页首位
+        xYield.solo = xSolo.p;
+        await turnTo(1, xOld.p);
+        await select([xOld.p]);
+        await turnTo(-1, xSolo.p);
+        await select([xYMate]); // 选择集 = {xOld.p（第 2 页）, xYMate}——放行后若不让位，会开出「将把选中的 1 条…」的批量确认
+        await rpage.waitForFunction(() => !document.querySelector("#lt-message .item"), null, { timeout: 10000 }).catch(() => null);
+        let xGate3;
+        const xHold3 = new Promise((r) => { xGate3 = r; });
+        await rpage.route(`**/api/memories/${xOld.p}`, async (route) => {
+          if (route.request().method() !== "GET") { await route.continue(); return; }
+          await xHold3; await route.continue();
+        });
+        const xPb3 = posts.length;
+        await rpage.click('button[data-batch="active"]'); // 批量：卡在重取别页那条
+        await rpage.click(`button[data-status="active"][data-id="${xSolo.p}"]`); // 单条批准先开框
+        await rpage.waitForSelector("#lt-confirm[open]");
+        xYield.first = await rpage.textContent("#lt-confirm .lt-confirm-text");
+        xGate3(); // 放行批量的重取
+        await rpage.waitForTimeout(400);
+        xYield.dialogs = await rpage.$$eval("dialog[open]", (d) => d.length);
+        xYield.after = await rpage.textContent("#lt-confirm .lt-confirm-text");
+        await rpage.click("#lt-confirm [data-ok]");
+        await rpage.waitForFunction((id) => !document.querySelector(`button[data-status="active"][data-id="${id}"]`),
+          xSolo.p, { timeout: 15000 }).catch(() => null);
+        await rpage.waitForTimeout(400);
+        const xSent = posts.slice(xPb3);
+        xYield.status = xSent.filter((x) => x.url.endsWith("/status"));
+        xYield.batch = xSent.filter((x) => x.url === "/api/memories/status-batch").length;
+        xYield.reopened = await rpage.$$eval("dialog[open]", (d) => d.length);
+        await rpage.unroute(`**/api/memories/${xOld.p}`);
+      }
+      check("审核页：重取期间单条批准先开了确认框 → 批量让位（仍只有一个框、正文没被改写、确认后只发单条那一次状态请求、不发批量请求）",
+        xStill5 && xYield.first !== null && /批准将改写目标/.test(xYield.first) && !/将把选中的/.test(xYield.first)
+          && xYield.dialogs === 1 && xYield.after === xYield.first
+          && JSON.stringify(xYield.status) === JSON.stringify([{ url: `/api/memories/${xYield.solo}/status`,
+            body: { status: "active", expected_target_pinned: false } }])
+          && xYield.batch === 0 && xYield.reopened === 0
+          && (await api(`/api/memories/${xOld.p}`)).json.status === "pending",
+        JSON.stringify(xYield));
+    await rpage.context().close();
     // 9) 裁决队列：置顶旧条被新条压过的矛盾对——冲突无 REST 写入口，沿实体图
     // 先例停服直插 sqlite 再起服；展开后置顶旧条栏带「置顶行」tag、新条栏无
     const cLeft = await mk("裁决 · 置顶旧条");
@@ -653,6 +1224,12 @@ module.exports = async (ctx) => {
     await qpage.waitForSelector(".lt-sider nav");
     await qpage.goto(base + "/app/review");
     await qpage.waitForSelector(`button[data-qexp="${CID}"]`);
+    // 展开前：行内 id 单元格对置顶的一侧带「置顶行」tag（键盘流不展开也能看到）
+    const rowPins = await qpage.$$eval(`tr[data-cid="${CID}"] td:nth-child(3) .lt-tag`, (ts) =>
+      ts.map((x) => ({ text: x.textContent.trim(), tip: x.title })));
+    check("裁决队列：未展开的行内置顶一侧带「置顶行」tag（键盘流可见）",
+      rowPins.length === 1 && rowPins[0].text.includes("置顶行") && rowPins[0].tip === "人工置顶的常驻行",
+      JSON.stringify(rowPins));
     await qpage.click(`button[data-qexp="${CID}"]`);
     const sides = await (
       await qpage.waitForFunction((cid) => {
```

- [ ] **Step 2: 在改动前的前端上跑红**

把 Task 3 / 4 的五个前端文件还原到基线（`git diff -- crates/lingtai-server/static > 前端.patch`、`git apply --check -R 前端.patch`、`git checkout -- crates/lingtai-server/static`），用基线二进制跑源码树形态：

Run: `scripts/ui-verify.sh --form dev --suite pages --bin <独立缓存>/debug/lingtai`
Expected（落盘 `/tmp/lt-n11-ctrl/t5-red-baseline.out`——二进制是本批工作树构建的，起跑前用 `strings` 核过它内嵌的静态根指向本批工作树，读数文件第 2 行留有这一行）：119 / 143——失败 24 条全是新断言（审核页 23 条 + 裁决队列行内标记 1 条），其余全绿、无截断（另 3 条新断言是改动前即成立的不变性断言：普通待审行两条、「批量前不重取当前页的选中条目」一条）。此前的三轮红：更早一轮（`t2-red-final.out`）118 / 139、21 条红全是新断言；跨页修复前（`973794dd` 的前端 + 当时的套件，`t2-red5.out`）134 / 139、5 条跨页断言红；整分支终审修复波次套件先行（实现未改，`t3-red.out`）138 / 142、4 条红都是批量确认正文第一行的条数；定向复审尾项另有一轮（尾项之前的实现 + 最终套件，`t6-red.out`）142 / 145、三条红都是批量确认正文第二行的条数

- [ ] **Step 3: 应用回前端改动、构建、跑绿**

Run: `git apply 前端.patch`，然后 `scripts/ui-verify.sh --build --form dev --suite pages --bin <独立缓存>/debug/lingtai`
Expected（落盘 `/tmp/lt-n11-ctrl/t6-green-dev.out`）：145 / 145（rc 0；代码尖端 `3733b136` 的前端——落盘标签「复审尾项后」；连跑四遍同读数 `t6-stable.out`）；C2 段既有置顶断言照过（Task 3 的「详情页行为逐位不变」在此对账）。

- [ ] **Step 4: 全套（两形态三套件）**

Run: `scripts/ui-verify.sh --build --form both --suite all --bin <独立缓存>/debug/lingtai`
Expected（落盘 `/tmp/lt-n11-ctrl/t7-green-all.out`——代码尖端 `3733b136`）：页面套件：源码树形态 145 = 发布形态替身 145；OAuth 授权流套件：源码树形态 59 = 发布形态替身 59；管理控制台套件：源码树形态 153 = 发布形态替身 153；沙箱自检：发布形态替身 1（两形态各自全绿，合计 715 / 715，rc 0）。

- [ ] **Step 5: Commit**

```bash
git add scripts/ui-verify/suite-pages.cjs
git commit -m "test: 审核页批准入口的浏览器级断言——单条 / 批量知情确认、409 与 stale、下线动词、连点让位、队列行内置顶标记"
```

---

### Task 6: 文档

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`——`status-batch` 条目补可选键 `expected_target_pinned`（只作用于批准在途提案的条目）与失败项 `code` 六值；把「审核页的批准入口与 status-batch 不带该键」改写为三个入口都带、批量面的键只对在途提案条目生效。
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`——提案批准流的入口清单（详情页 / 审核页单条 / 批量）与批量面的两条规则（目标置顶的提案不进批量、判定单源 `proposal_approval_of`）。
- Modify: `docs/frozen-contracts.md`、`docs/frozen-contracts.zh-CN.md`——加第 20 条：批量面的通告式 additive 键与失败项 `code`。
- Modify: `docs/milestones.md`、`docs/milestones.zh-CN.md`（文件名落笔时核）——本批新行。
- Modify: `docs/testing.md`（校准句，落笔时核）——全量门与浏览器级读数，由脚本从落盘文件读出。
- Modify: 规格 `docs/specs/2026-12-20-review-approve-pinned-precondition.md` §四（按实际断言清单订正）与 §六（门与审查链）。

- [ ] **Step 1: 逐处对码后改写**（行号与现文落笔前 `sed -n` 核过；读数不手抄）
- [ ] **Step 2: Commit**

```bash
git add docs/
git commit -m "docs: 批 N 十一级——批量面的期望键与失败项 code 进 API 参考、架构与冻结契约，里程碑与测试校准随动"
```

---

## 自检（落笔时）

- **规格覆盖**：§二 第 1 条 → Task 1 + 2；第 2 条 → Task 2；第 3 条 → Task 3；第 4 条 → Task 4；第 5 条 → Task 2 + 4 + 5；第 6 条 → Task 4 + 5；第 7 条 → Task 3 + 5。§四 的服务端 1–3 → Task 2 用例；前端 4–11 → Task 5。
- **占位扫描**：无待办式措辞；各任务的代码段是 diff 原文。
- **名字一致**：`proposal_approval_of`（Task 1 定义、Task 2 使用）；`isLiveProposal` / `proposalApproval`（Task 3 定义、Task 4 使用）；`rev.batch.proposal.tip` / `rev.batch.pinned.skip` / `rev.batch.stale` / `rev.proposal.edit.tip` / `rev.proposal.deprecate.tip`（Task 3 定义、Task 4 使用、Task 5 断言按文案对账）；`code === "stale"`（Task 2 产出、Task 4 消费）。
