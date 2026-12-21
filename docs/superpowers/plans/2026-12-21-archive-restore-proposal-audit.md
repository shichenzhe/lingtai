# 批 N 十三级：归档行的恢复入口 + 提案行终态标注 + 提案应用的审计位 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 归档行的详情页主操作从「启用」（必答 422 的死路）改为「恢复」（回滚到归档前最后一版），归档的提案行标注「已应用 / 未应用」（已应用是终局、不提供恢复），提案应用的审计事件带上知情位与调用方 reason、审计页摘要把治理位前置。

**Architecture:** 纯前端三处（`common.js` 的提案 tag 共享函数、`memory-detail.js` 的恢复入口与终态标注、`audit.js` 的摘要）+ 服务端两处 additive（`lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED` 常量与两后端 apply 尾段改用它；`MemoryService::set_status_with_expectation` 的应用事件 payload 加两个键）与一处写面守卫（同方法的通用路径拒绝保留 reason——它成了「已应用」的事实源，只许 apply 事务写）。没有新端点、没有 DTO 扩形；「已应用」的事实源是提案行版本链里是否有一条应用归档快照（不是最新一条——已应用的提案行之后被置顶 / 编辑会落新快照）。

**Tech Stack:** Rust（axum / rusqlite / sqlx）、静态前端（原生 ES 模块 + `i18n.js` 字典）、Playwright 浏览器级套件（`scripts/ui-verify/`）。

**Spec:** `docs/specs/2026-12-21-archive-restore-proposal-audit.md`（设计与边界以它为准；本计划是它的实施论证）

## Global Constraints

- 事件 wire 对订阅方只 additive：应用事件只加键不删不改；`/api/events` 的 id 键投影不动（经它取数的 MCP rest 网关看不到新键），webhook 投原始 payload、新键以 additive 形式到达。
- 没有新端点、没有 DTO 扩形；「恢复」发既有的 `POST /api/memories/{id}/rollback/{version_no}`。
- `lingtai-store` 契约不动；两后端的提案行归档快照 reason 取同一个 types 常量，值与存量字面量逐字一致（`"proposal applied"`——存量版本链可读）。
- `"proposal applied"` 是保留 reason：状态裁决的通用路径带上它即 `Invalid`（单条 400、批量逐条 `invalid`），只许 apply 事务写。
- 用户可见文案双语（`i18n.js` zh / en 两表成对），键集守卫（两表相等、各自无重复、与 `t()` 引用双向相等）随动；退役键两表同删。
- rustdoc ≤ 3 行；测试测行为不测私有细节；文本守卫按计数不按截取。
- `i18n.js` 存量超 2000 行硬上限（本批前 2080 行、本批后 2126 行）——本批只加必要键，拆表是独立重构。
- 提交落在本批分支（`git -C /private/tmp/lt-n13-wt`），不设 `GIT_DIR`；每次提交后核对分支、父提交与 status。

---

---

### Task 1: 服务端——提案行归档 reason 单源 + 应用事件的审计位 + 保留 reason 守卫

**Files:**
- Modify: `crates/lingtai-types/src/reasons.rs`（常量、被拒文案、用例）
- Modify: `crates/lingtai-store/src/sqlite/memories.rs`、`crates/lingtai-store/src/pg/memories.rs`（apply 尾段改用常量——各一处）
- Modify: `crates/lingtai-memory/src/service.rs`（`set_status_with_expectation`：应用事件 payload、通用路径的保留 reason 护栏）
- Modify: `crates/lingtai-mcp/src/lib.rs`（rustdoc 的键域）
- Test: `crates/lingtai-memory/tests/proposals.rs`、`crates/lingtai-server/tests/proposals.rs`、`crates/lingtai-server/tests/static_ui.rs`

**Interfaces:**
- Produces: `lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED`（`&str`，值 `"proposal applied"`——与存量版本链里的字面量逐字一致）；`lingtai_types::reasons::reserved_reason_msg(reason) -> String`
- Produces: 两类 applied 事件（`memory.edit_applied` / `memory.deprecate_applied`）的 payload 键域 `{proposal_id, target_id, actor, target_pinned, expected_target_pinned, reason}`——后两个是 additive 键
- Produces: 通用状态路径带保留 reason → `CoreError::Invalid`（REST 单条 400、批量逐条 `invalid`）
- Consumes: Task 3 的前端常量 `PROPOSAL_APPLIED_REASON` 与 types 常量同值（由 `static_ui` 守卫钉住）；Task 3 的审计摘要读 `expected_target_pinned` / `target_pinned`

- [ ] **Step 1: 写领域层用例**（两个——应用事件的审计位；保留 reason 的写面守卫）

**`proposals.rs:805–918`（代码尖端 `5234b76f`，逐字）**

```rust
/// 应用的审计位：applied 事件带知情位 `expected_target_pinned`（带键的知情
/// 批准是那个布尔值、不带键是 null）与调用方 `reason` 原文；自动审的 actor
/// 是 "auto"、恒带「期望未置顶」、reason 是判定留痕。
#[tokio::test]
async fn applied_events_carry_informed_consent_and_reason() {
    let dir = tempdir();
    let lt = lt(&dir);

    // 带键的知情批准（置顶目标）→ true，reason 取调用方原文
    let pinned_t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    pin(&lt, &pinned_t).await;
    let p = lt
        .propose_edit(
            &pinned_t.id,
            &patch("知情批准置顶目标上的提案正文，长度足够通过校验"),
            "agent",
            "via MCP",
        )
        .await
        .unwrap();
    lt.set_status_with_expectation(
        &p.id,
        MemoryStatus::Active,
        "human:rev",
        "review batch",
        Some(true),
    )
    .await
    .unwrap();
    let applied = events(&lt, "memory.edit_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].1["target_pinned"], true);
    assert_eq!(
        applied[0].1["expected_target_pinned"], true,
        "带键的知情批准 → 那个布尔值"
    );
    assert_eq!(
        applied[0].1["reason"], "review batch",
        "reason 取调用方原文"
    );

    // 不带键的批准 → null（无知情确认）；两类提案同形
    let plain_t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    let p = lt
        .propose_deprecate(
            &plain_t.id,
            "不带键的批准所下线的目标，长度足够通过校验",
            "agent",
        )
        .await
        .unwrap();
    lt.set_status(&p.id, MemoryStatus::Active, "human:rev", "ui: 批准")
        .await
        .unwrap();
    let applied = events(&lt, "memory.deprecate_applied").await;
    assert_eq!(applied.len(), 1);
    assert_eq!(
        applied[0].1["expected_target_pinned"],
        serde_json::Value::Null,
        "不带键 → null"
    );
    assert_eq!(applied[0].1["reason"], "ui: 批准");

    // 自动审 → actor "auto"、恒带「期望未置顶」、reason 是判定留痕
    let auto_t = active_of(&lt, MemoryType::Semantic, "personal:hjx").await;
    lt.set_proposal_gate(review_gate(0.8, 0.9));
    let out = lt
        .propose_edit_reviewed(
            &auto_t.id,
            &patch("自动审应用的提案正文，长度足够通过校验"),
            "human:hjx",
            "t",
        )
        .await
        .unwrap();
    assert_eq!(out.id, auto_t.id, "自动应用返回目标行");
    let applied = events(&lt, "memory.edit_applied").await;
    assert_eq!(applied.len(), 2);
    let (_, auto) = applied
        .iter()
        .find(|(actor, _)| actor == "auto")
        .expect("自动审的事件 actor 是 auto");
    assert_eq!(
        auto["expected_target_pinned"], false,
        "自动审恒带「期望未置顶」"
    );
    let reason = auto["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("auto:"),
        "自动审的 reason 是判定留痕：{reason}"
    );
}

/// 判定器调用期间把目标置顶的桩：重演「域门槛已过 → 判定器在途 → 目标
/// 被人工置顶」的窄窗口；判定给过阈值的分。
struct PinningJudge {
    store: std::sync::Arc<dyn lingtai_store::backend::StoreBackend>,
    target_id: String,
}

#[async_trait::async_trait]
impl ProposalJudge for PinningJudge {
    async fn judge(&self, _input: &ProposalJudgeInput<'_>) -> anyhow::Result<f64> {
        let fresh = self
            .store
            .get_memory_quiet(&self.target_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("pinning judge: target row gone"))?;
        self.store
            .update_memory(&self.target_id, &pinned_new(&fresh), "human:hjx", "pin")
            .await?;
        Ok(0.9)
    }
}
```

**`proposals.rs:920–975`（代码尖端 `5234b76f`，逐字）**

```rust
/// 保留 reason：`PROPOSAL_ROW_ARCHIVED` 是提案行「已应用」的事实源（版本链里
/// 应用归档快照的 reason），只许 apply 事务写——通用状态路径带上它即拒（未应用
/// 的提案行否则可被标成已应用）：`Invalid` 且点名 reason，行与版本链都不动。
#[tokio::test]
async fn generic_status_path_rejects_reserved_applied_reason() {
    let dir = tempdir();
    let lt = lt(&dir);
    let t = active(&lt, "personal:u1").await;
    let p = lt
        .propose_edit(
            &t.id,
            &patch("保留 reason 守卫的提案正文十个汉字哦"),
            "agent",
            "edit proposal via MCP",
        )
        .await
        .unwrap();
    for (id, stays) in [
        (&p.id, MemoryStatus::Pending),
        (&t.id, MemoryStatus::Active),
    ] {
        let vers_before = lt.versions_of(id).await.unwrap().len();
        let err = lt
            .set_status(id, MemoryStatus::Archived, "u1", PROPOSAL_ROW_ARCHIVED)
            .await
            .expect_err("通用状态路径带保留 reason 应拒");
        assert!(
            matches!(err.downcast_ref::<CoreError>(), Some(CoreError::Invalid(s))
                if s == &reserved_reason_msg(PROPOSAL_ROW_ARCHIVED)),
            "Invalid 且文案点名 reason：{err:#}"
        );
        assert_eq!(quiet_row(&lt, id).await.status, stays, "行不动");
        assert_eq!(
            lt.versions_of(id).await.unwrap().len(),
            vers_before,
            "版本链不增"
        );
    }

    // 正向对照：不带保留 reason 的归档照常，版本链最新一条是调用方 reason——
    // 被驳回的提案行版本链里没有应用快照（详情页不会把它标成已应用）
    let out = lt
        .set_status(&p.id, MemoryStatus::Archived, "u1", "rejected by reviewer")
        .await
        .unwrap();
    assert_eq!(out.status, MemoryStatus::Archived, "普通 reason 的归档照常");
    let vers = lt.versions_of(&p.id).await.unwrap();
    let (_, _, latest, _, _) = vers.last().unwrap();
    assert_eq!(latest.as_deref(), Some("rejected by reviewer"));
    assert!(
        !vers
            .iter()
            .any(|(_, _, r, _, _)| r.as_deref() == Some(PROPOSAL_ROW_ARCHIVED)),
        "被驳回的提案行版本链里没有应用快照"
    );
}
```

- [ ] **Step 2: 跑红**（在未改的实现上；带 PG 环境跑——两后端矩阵由既有用例承载，这两个用例跑 SQLite 形态）

Run: `cargo test -q -p lingtai-memory --test proposals`
Expected: `applied_events_carry_informed_consent_and_reason` FAIL——`left: Null / right: true`（payload 里没有知情位；这条红的原始输出只在终端里看过、没有落盘，见规格 §六）；`generic_status_path_rejects_reserved_applied_reason` FAIL——带保留 reason 归档在途提案成功、`status: Archived`（`proposals.rs:947`）

- [ ] **Step 3: 实现——types 常量、被拒文案与用例**

**`reasons.rs:39–46`（代码尖端 `5234b76f`，逐字）**

```rust
/// 提案被应用后、提案行归档快照落版本链的 reason（两后端 apply 事务
/// 同值）——非 edit/watch 前缀，不属编辑类；Web UI 详情页据它判提案行「已应用」。
pub const PROPOSAL_ROW_ARCHIVED: &str = "proposal applied";

/// 保留 reason 被拒时的文案（协议层英文；reason 原样带入）。
pub fn reserved_reason_msg(reason: &str) -> String {
    format!("reason is reserved for the proposal apply transaction: {reason}")
}
```

**`reasons.rs:113–122`（代码尖端 `5234b76f`，逐字）**

```rust
    /// 提案行归档快照 reason 的 wire 字面量（存量版本链可读）
    /// + 判定归属（非编辑类——是状态翻转）。
    #[test]
    fn proposal_row_archived_constant() {
        assert_eq!(PROPOSAL_ROW_ARCHIVED, "proposal applied");
        assert!(
            !is_edit_reason(PROPOSAL_ROW_ARCHIVED),
            "提案行归档是状态翻转非编辑类"
        );
    }
```

- [ ] **Step 4: 实现——两后端 apply 尾段改用常量**（值不变，存量版本链可读）

**`memories.rs:767–775`（代码尖端 `5234b76f`，逐字）**

```rust
        // 提案行归档：先快照后改（版本链账目完整）。连接互斥下归档守卫
        // 不会判负（提案行已在同事务校验 pending）。
        snapshot_old_version(
            &tx,
            proposal_id,
            actor,
            lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED,
            &now,
        )?;
```

**`memories.rs:792–802`（代码尖端 `5234b76f`，逐字）**

```rust
        // 提案行归档：先快照后改（版本链账目完整）。归档守卫判负 = 提案
        // 行已被并发事务应用归档（池化连接下 pending 前置校验与本次写之间
        // 的 TOCTOU）→ 与重放同口径拒绝。
        snapshot_old_version(
            &mut tx,
            proposal_id,
            actor,
            lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED,
            now,
        )
        .await?;
```

- [ ] **Step 5: 实现——应用事件 payload 合成一个构造、通用路径的保留 reason 护栏**

**`service.rs:255–263`（代码尖端 `5234b76f`，逐字）**

```rust
            // `target_pinned`：应用时目标已置顶——true 只出自带键的知情批准
            // （自动审恒带「期望未置顶」，进不到置顶目标上的应用），不以 actor 为准。
            // `expected_target_pinned`：知情位——请求带键才是那个布尔值、不带是
            // null；`reason`：调用方原文（入口痕迹，深语义见 docs/architecture.md §8.2）。
            let applied = serde_json::json!({
                "proposal_id": id, "target_id": mem.id, "actor": actor,
                "target_pinned": mem.pinned,
                "expected_target_pinned": expected_target_pinned, "reason": reason,
            });
```

**`service.rs:287–291`（代码尖端 `5234b76f`，逐字）**

```rust
        // 保留 reason 同理：它是提案行「已应用」的事实源（版本链里应用归档
        // 快照的 reason），只许 apply 事务写——通用路径带上它会伪造出「已应用」
        if reason == reasons::PROPOSAL_ROW_ARCHIVED {
            return Err(CoreError::Invalid(reasons::reserved_reason_msg(reason)).into());
        }
```

- [ ] **Step 6: 跑绿**

Run: `cargo test -q -p lingtai-memory --test proposals && cargo test -q -p lingtai-types reasons && cargo test -q -p lingtai-store --lib -- apply proposal pinned`
Expected: 21 passed；4 passed；31 passed（两后端矩阵）

- [ ] **Step 7: REST 层用例与静态守卫**（分流用例写于实现之后——红证据不计，判别力由变异给；守卫钉前后端常量同源与「启用」死路退役）

**`proposals.rs:382–447`（代码尖端 `5234b76f`，逐字）**

```rust
/// 应用的审计位与订阅面的分流：审计面（`/api/audit`，超管
/// 门）看全量 payload——知情位与调用方 reason 在场；订阅面（`/api/events`）
/// 的 id 键投影把两个新键连同 reason 滤掉，应用事件只剩 `target_id`。
#[tokio::test]
async fn applied_event_is_auditable_in_full_but_projected_for_subscribers() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "审计位断言用的目标记忆，长度足够通过校验").await;
    let resp = propose_edit(&app, &t, "审计位断言用的提案内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"active","reason":"review batch","expected_target_pinned":false}"#,
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK, "知情批准应 200");

    // 审计面：全量 payload
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        "/api/audit?kind=memory.edit_applied",
        "",
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let events = v["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "恰一条应用事件：{events:?}");
    let payload = &events[0]["payload"];
    assert_eq!(payload["proposal_id"], pid);
    assert_eq!(payload["target_id"], t);
    assert_eq!(payload["target_pinned"], false);
    assert_eq!(
        payload["expected_target_pinned"], false,
        "审计面带知情位：{payload}"
    );
    assert_eq!(
        payload["reason"], "review batch",
        "审计面带调用方 reason：{payload}"
    );

    // 订阅面：id 键投影——应用事件只剩 target_id，reason 不外泄
    let resp = bearer(&app, BOOTSTRAP, "GET", "/api/events?limit=100", "").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    let ev = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "memory.edit_applied")
        .expect("应用事件在订阅面可见");
    let payload = ev["payload"].as_object().unwrap();
    assert_eq!(payload.len(), 1, "应用事件投影恰一键：{payload:?}");
    assert_eq!(payload["target_id"], t);
    let body_str = serde_json::to_string(&v).unwrap();
    assert!(
        !body_str.contains("review batch"),
        "reason 不出 events 路由：{body_str}"
    );
}
```

**`proposals.rs:449–514`（代码尖端 `5234b76f`，逐字）**

```rust
/// 保留 reason 的写面：`"proposal applied"` 是提案行「已应用」的事实源，只许
/// apply 事务写——REST 单条面与批量面带上它即拒（单条 400 且文案点名 reason、
/// 批量逐条 `invalid`），行仍是在途提案、版本链里没有应用快照。
#[tokio::test]
async fn reserved_applied_reason_is_rejected_on_both_status_faces() {
    let dir = DataDir::new();
    let (app, _lt) = authed_test_app(dir.path(), BOOTSTRAP);
    let t = make_target(&app, "保留 reason 守卫的目标记忆，长度足够通过校验").await;
    let resp = propose_edit(&app, &t, "保留 reason 守卫的提案内容，长度足够通过校验").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let pid = json_body(resp).await["id"].as_str().unwrap().to_string();

    // 单条面：400，文案点名 reason
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        &format!("/api/memories/{pid}/status"),
        r#"{"status":"archived","reason":"proposal applied"}"#,
    )
    .await;
    assert_eq!(
        resp.status(),
        StatusCode::BAD_REQUEST,
        "冒用保留 reason 应 400"
    );
    let v = json_body(resp).await;
    assert_eq!(
        v["error"],
        reserved_reason_msg(PROPOSAL_ROW_ARCHIVED),
        "文案点名 reason：{v}"
    );

    // 批量面：逐条复用单条路径——这一条被拒，带结构化码
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "POST",
        "/api/memories/status-batch",
        &format!(r#"{{"ids":["{pid}"],"status":"archived","reason":"proposal applied"}}"#),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let v = json_body(resp).await;
    assert_eq!(v["results"][0]["ok"], false, "批量里这一条被拒：{v}");
    assert_eq!(v["results"][0]["code"], "invalid", "带结构化码：{v}");

    // 行仍是在途提案，版本链里没有应用快照
    let resp = bearer(&app, BOOTSTRAP, "GET", &format!("/api/memories/{pid}"), "").await;
    let v = json_body(resp).await;
    assert_eq!(v["status"], "pending", "行不动：{v}");
    let resp = bearer(
        &app,
        BOOTSTRAP,
        "GET",
        &format!("/api/memories/{pid}/versions"),
        "",
    )
    .await;
    let vers = json_body(resp).await;
    let vers = vers.as_array().unwrap();
    assert!(
        !vers.iter().any(|x| x["reason"] == PROPOSAL_ROW_ARCHIVED),
        "版本链里没有应用快照：{vers:?}"
    );
}
```

**`static_ui.rs:2087–2155`（代码尖端 `5234b76f`，逐字）**

```rust
/// 归档面的前后端常量同源、死路退役：「已应用」的前端常量须与
/// `lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED` 逐字一致；归档行的「启用」
///（必答 422）不再出现在详情页与文案表里，入口是「恢复」（发既有的回滚端点）。
#[test]
fn archived_rows_restore_via_rollback_and_share_the_applied_reason() {
    let common = std::fs::read_to_string("static/js/common.js").expect("common.js readable");
    let reasons =
        std::fs::read_to_string("../lingtai-types/src/reasons.rs").expect("reasons.rs readable");
    // marker 之后第一个双引号串
    let quoted_after = |src: &str, marker: &str| -> String {
        let at = src
            .find(marker)
            .unwrap_or_else(|| panic!("缺标记 {marker:?}"));
        let rest = &src[at..];
        let start = rest.find('"').expect("标记后应有双引号串") + 1;
        rest[start..start + rest[start..].find('"').expect("串未闭合")].to_string()
    };
    let front = quoted_after(&common, "export const PROPOSAL_APPLIED_REASON = ");
    let back = quoted_after(&reasons, "pub const PROPOSAL_ROW_ARCHIVED: &str = ");
    assert_eq!(
        front, back,
        "前端判「已应用」的 reason 须与 types 常量逐字一致"
    );
    assert_eq!(
        back, "proposal applied",
        "存量版本链里的字面量——改值即读不出已应用的提案行"
    );

    let detail =
        std::fs::read_to_string("static/js/memory-detail.js").expect("memory-detail.js readable");
    assert_eq!(
        detail.matches("id=\"btn-restore\"").count(),
        1,
        "详情页应有恰一个「恢复」按钮"
    );
    assert!(detail.contains("/rollback/"), "「恢复」发既有的回滚端点");
    assert!(
        !detail.contains("btn-enable"),
        "归档行的「启用」是必答 422 的死路——不得复活"
    );
    // 「已应用」看的是链上有没有应用快照，不是最新一条：已应用的提案行是归档行，
    // 详情页的置顶与编辑按钮对归档行也在、每次都落一条新快照——按最新一条判会
    // 把它翻回「未应用」并重新给出恢复入口
    let applied_fn = &detail[detail
        .find("function proposalApplied")
        .expect("详情页应有 proposalApplied")..];
    let applied_fn = &applied_fn[..applied_fn.find("\n}").expect("函数应有结尾") + 2];
    assert!(
        applied_fn.contains(".some((x) => x.reason === PROPOSAL_APPLIED_REASON)")
            && !applied_fn.contains("vers[0]"),
        "「已应用」应按链上是否存在应用快照判：{applied_fn}"
    );

    let i18n = std::fs::read_to_string("static/js/i18n.js").expect("i18n.js readable");
    assert!(
        !i18n.contains("\"mem.btn.enable\""),
        "「启用」键随死路退役（两表同删）"
    );
    assert!(
        i18n.matches("\"mem.btn.restore\"").count() >= 2,
        "i18n 缺双语键 mem.btn.restore"
    );
    for retired in ["可在详情页再启用", "can be re-enabled on the detail page"] {
        assert!(
            !i18n.contains(retired),
            "禁用确认文案残留「可再启用」：{retired:?}"
        );
    }
}
```

rustdoc 的键域（`crates/lingtai-mcp/src/lib.rs`，整分支终审修复随动）：

**`lib.rs:581–583`（代码尖端 `5234b76f`，逐字）**

```rust
/// - `memory.edit_applied` / `memory.deprecate_applied`：`{proposal_id,
///   target_id, actor, target_pinned, expected_target_pinned, reason}`（提案批准
///   单点 lingtai-memory `set_status` apply 分支——后三个键：置顶位、知情位、调用方 reason）
```

Run: `cargo test -q -p lingtai-server --test proposals && cargo test -q -p lingtai-server --test static_ui`
Expected: 23 passed；43 passed

- [ ] **Step 8: Commit**（`feat: 批 N 十三级服务端（一）——…` 是 `aa961d20`；保留 reason 守卫是 `feat: 批 N 十三级自查修订（四）——…` `3262d3ca`；两后端 apply 尾段的常量在这两笔里）

```bash
git -C /private/tmp/lt-n13-wt add crates/lingtai-types/src/reasons.rs crates/lingtai-store crates/lingtai-memory crates/lingtai-server/tests crates/lingtai-mcp/src/lib.rs
git -C /private/tmp/lt-n13-wt commit -m "feat: 批 N 十三级服务端——提案应用的审计位 + 提案行归档 reason 单源"
```

### Task 2: 浏览器级套件（测试先行）

**Files:**
- Modify: `scripts/ui-verify/suite-pages.cjs`（8c 尾随动：批准后的提案行带「已应用」；新增 8e 段「归档面与提案行终态」）
- Modify: `scripts/ui-verify/suite-console.cjs`（末尾新增「审计摘要的治理位」段）

**Interfaces:**
- Consumes: Task 1 的事件 payload（控制台段经 route 改写应答造存量形态，不依赖服务端）；详情页 DOM 契约（Task 3 产出）：`#btn-restore`、头部 `.lt-tag`、`#lt-confirm[open] .lt-confirm-text`、`POST /api/memories/{id}/rollback/{version_no}`
- Produces: 页面套件 197 条断言（基线 163——批 N 十二级规格 §六；本批净增 34：新增的 8e 段 33 条断言调用、8c 尾随动〔退役 2 条旧断言、改写〕）、控制台套件 158 条（基线 153；本批净增 5——审计摘要段 4 条断言调用）

- [ ] **Step 1: 页面套件——8c 尾随动与 8e 段**（8e 段的等待都是软等待——条件不成立落在断言上，不让套件异常中止；「没有可恢复的版本」的两种形态用 route 改写版本链应答喂入，另带放行真实应答的对照）

**`suite-pages.cjs:596–632`（代码尖端 `5234b76f`，逐字）**

```js
    // 8c) 批准落地后的提案行（已应用 → 归档）：头部是终态标注「已应用」。
    // 批准这一下顺带验重入保护：把弹框前重取本行的 GET 扣住，期间连点两次
    // 「批准启用」——弹框是同一个实例，两份流程都在的话一次确认会双双
    // 落地；先点的那份让位
    let statusPosts = 0;
    const countStatus = (req) => { if (req.method() === "POST" && /\/status$/.test(req.url())) statusPosts += 1; };
    page.on("request", countStatus);
    let release;
    const gate = new Promise((r) => { release = r; });
    // 路由不在放行后撤：处理函数还在途时 unroute 会让路由被自动处理，随后
    // 的 continue() 撞「Route is already handled」——上下文收尾时随页一起走
    // 扣取对象必须就是弹框前重取的那个 URL：对不上时弹框会在第二次点击前
    // 出现，第二次点击被模态遮罩挡住——套件以超时中止，而不是清晰的红
    await page.route(`**/api/memories/${pr2.json.id}`, async (route) => {
      // 只扣 GET 本行（弹框前的那次重取）
      if (route.request().method() !== "GET") { await route.continue(); return; }
      await gate; await route.continue();
    });
    await page.click("#btn-approve");
    await page.click("#btn-approve");
    release();
    await page.waitForSelector("#lt-confirm[open]");
    await page.click("#lt-confirm [data-ok]");
    // 批准落地后页面重读本行：以头部状态 tag 变成「禁用」为准（两种实现下都成立——
    // 等待不成立要落在断言上，不让套件异常中止）
    const rereadDone = await page.waitForFunction(() =>
      [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")].some((s) => s.textContent.trim() === "禁用"),
      null, { timeout: 15000 }).then(() => true, () => false);
    page.off("request", countStatus);
    check("置顶：重取期间连点「批准启用」→ 只出一份弹框、只发一次状态请求",
      statusPosts === 1, `status POST × ${statusPosts}`);
    const applied = await page.$eval("#page-body .lt-card .lt-card-head", (h) =>
      [...h.querySelectorAll(".lt-tag")].map((s) => s.textContent.trim()));
    check("置顶：批准后的提案行头部带「已应用」标注，不带「提案」与置顶标注（已应用 → 归档）",
      rereadDone && applied.some((x) => x.includes("已应用")) && !applied.some((x) => x.includes("提案"))
        && !applied.some((x) => x.includes("置顶")), JSON.stringify(applied));
    await page.context().close();
```

**`suite-pages.cjs:633–1044`（代码尖端 `5234b76f`，逐字）**

```js
    // 8e) 归档面与提案行终态：归档行的主操作是「恢复」（回滚到
    // 归档前最后一版），「启用」退役；已应用的提案行是终局——不提供恢复；
    // 被驳回的提案行可恢复、恢复后重新待审；版本链判不出就不出标注与入口；
    // 矛盾态的提案行 tooltip 如实（不会被应用）。段内的等待都是软等待——条件
    // 不成立落在断言上（清晰的红），不让套件异常中止
    {
      const dpage = await newPage(browser, "archive-restore");
      await dpage.goto(base + `/?token=${rootTok}`);
      await dpage.waitForSelector(".lt-sider nav");
      // 详情页写请求与回滚应答的读数（恢复发的是回滚，不是状态翻转）
      const posts = [];
      let rollbackStatus = null;
      dpage.on("request", (req) => { if (req.method() === "POST") posts.push(req.url().replace(base, "")); });
      dpage.on("response", (res) => { if (/\/rollback\/\d+$/.test(res.url())) rollbackStatus = res.status(); });
      const head = () => dpage.evaluate(() => ({
        tags: [...document.querySelectorAll("#page-body .lt-card .lt-card-head .lt-tag")]
          .map((s) => [s.textContent.trim(), s.getAttribute("title") ?? ""]),
        buttons: [...document.querySelectorAll("#page-body .actions-row button")].map((b) => b.id),
      }));
      const openDetail = async (rid) => {
        await dpage.goto(base + `/app/memories/detail?id=${rid}`);
        await dpage.waitForSelector("#page-body .actions-row");
      };
      // 软等待：限时内成立 → true，超时 → false（不抛）
      const eventually = (fn, arg, ms = 15000) =>
        dpage.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
      const dialogOpen = () => eventually(() => !!document.querySelector("#lt-confirm[open]"), null, 8000);
      const readDialog = async () => ({
        text: await dpage.textContent("#lt-confirm[open] .lt-confirm-text"),
        danger: await dpage.$eval("#lt-confirm[open] [data-ok]", (b) => b.classList.contains("danger")),
      });
      const waitClosed = () => eventually(() => !document.querySelector("#lt-confirm[open]"));
      // 轻提示 2.8 秒即散：等待与取文本是同一次页面内求值（不经 eventually——
      // 它只回布尔、丢掉页面函数的返回值）
      const readTip = () => dpage.waitForFunction(() =>
        document.querySelector("#lt-message .item")?.textContent ?? null, null, { timeout: 15000 })
        .then((h) => h.jsonValue()).catch(() => "");
      const editProposal = async (target, body) => {
        const r = await api(`/api/memories/${target}/edit-proposal`, { method: "POST", body: JSON.stringify({ body }) });
        if (r.status >= 300) throw new Error("proposal seed failed " + r.status + " " + r.text);
        return r.json.id;
      };
      const setRow = async (rid, status, reason) => {
        const r = await api(`/api/memories/${rid}/status`, { method: "POST", body: JSON.stringify(reason ? { status, reason } : { status }) });
        if (r.status >= 300) throw new Error("status seed failed " + r.status + " " + r.text);
      };
      const has = (h, id) => h.buttons.includes(id);

      // 已应用的提案行（8c 的 pr2）：终局——没有「恢复」也没有「启用」；tooltip
      // 以历史陈述点明当次改写了哪个目标行与撤销去处
      await openDetail(pr2.json.id);
      const done = await head();
      check("归档面：已应用的提案行没有「恢复」与「启用」按钮",
        !has(done, "btn-restore") && !has(done, "btn-enable"), JSON.stringify(done.buttons));
      const doneTip = done.tags.find(([tx]) => tx.includes("已应用"))?.[1] ?? "";
      check("归档面：「已应用」的 tooltip 以历史陈述点明当次改写了哪个目标行与撤销去处",
        doneTip.includes(`当次改写了目标行 #${tTarget2.slice(0, 8)}`) && doneTip.includes("目标行的版本链回滚")
          && !doneTip.includes("已被改写"), doneTip);
      check("归档面：「已应用」行头部带「已应用」标注、不出「提案」标注",
        done.tags.some(([tx]) => tx.includes("已应用")) && !done.tags.some(([tx]) => tx.includes("提案")), JSON.stringify(done.tags));
      check("归档面：「已应用」行来源区的提案指针链接到目标行",
        (await dpage.$$eval("#page-body a", (as) => as.map((a) => a.getAttribute("href"))))
          .some((href) => href === `/app/memories/detail?id=${tTarget2}`), tTarget2);

      // 已应用之后这条归档行被置顶、再改标题（详情页的置顶与编辑按钮对归档行
      // 也在；两次 PATCH 各落一条新快照）——仍是终局：标注与入口不因版本链多出
      // 非应用快照而翻掉（「已应用」看的是链上有没有应用快照，不是最新一条）
      const pinRes = await api(`/api/memories/${pr2.json.id}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
      const titleRes = await api(`/api/memories/${pr2.json.id}`, { method: "PATCH", body: JSON.stringify({ title: "归档面 · 应用后改的标题" }) });
      const latestReason = (await api(`/api/memories/${pr2.json.id}/versions`)).json.at(-1)?.reason;
      await openDetail(pr2.json.id);
      await eventually(() => !!document.querySelector("#page-body .actions-row #btn-pin"), null);
      const afterEdit = await head();
      check("归档面：已应用的提案行之后被置顶、改标题（版本链多出非应用快照）——仍标「已应用」、不出「未应用」与「恢复」",
        pinRes.status === 200 && titleRes.status === 200 && latestReason === "edit via PATCH"
          && afterEdit.tags.some(([tx]) => tx === "已应用") && !afterEdit.tags.some(([tx]) => tx.includes("未应用"))
          && !has(afterEdit, "btn-restore") && !has(afterEdit, "btn-enable"),
        JSON.stringify({ pin: pinRes.status, title: titleRes.status, latestReason, tags: afterEdit.tags, buttons: afterEdit.buttons }));
      // 夹具收尾：取消置顶（后面的段按待审面取行，不碰这条归档行）
      await api(`/api/memories/${pr2.json.id}`, { method: "PATCH", body: JSON.stringify({ pinned: false }) });
      // 已应用提案行的版本链：回到非归档状态的回滚不提供（终局——同页的「回滚到此版」
      // 不能把已应用的提案变回在途）；归档后编辑落下的归档态快照照常可回退；卡片带说明。
      // 重开详情页——页面上的版本链要与下面的接口读数是同一条链
      await openDetail(pr2.json.id);
      const pr2Chain = (await api(`/api/memories/${pr2.json.id}/versions`)).json;
      const rbOffered = await dpage.$$eval("[data-rb]", (els) => els.map((b) => Number(b.dataset.rb)));
      const openSnaps = pr2Chain.filter((x) => x.snapshot?.status && x.snapshot.status !== "archived").map((x) => x.version_no);
      const archivedSnaps = pr2Chain.filter((x) => x.snapshot?.status === "archived").map((x) => x.version_no);
      const finalNote = await dpage.textContent("#page-body");
      check("归档面：已应用的提案行版本链不提供回到非归档状态的回滚（归档后的内容修改仍可回退），卡片带说明",
        openSnaps.length > 0 && archivedSnaps.length > 0
          && openSnaps.every((x) => !rbOffered.includes(x)) && archivedSnaps.every((x) => rbOffered.includes(x))
          && rbOffered.length === archivedSnaps.length
          && finalNote.includes("已应用的提案是终局") && finalNote.includes("目标行的版本链回滚"),
        JSON.stringify({ openSnaps, archivedSnaps, rbOffered }));

      // 被驳回的提案行（未应用）：头部「未应用」；有「恢复」无「启用」；确认
      // 点明恢复为待审、带版本号、恢复后重新待审；确认后发回滚、行回到待审
      const tTarget3 = await mk("归档面 · 被驳回提案的目标");
      await approve(tTarget3);
      const prU = await editProposal(tTarget3, "被驳回的提案内容，长度足够通过校验");
      await setRow(prU, "archived");
      posts.length = 0;
      rollbackStatus = null;
      await openDetail(prU);
      const rejected = await head();
      check("归档面：被驳回的提案行头部带「未应用」、不出「提案」；有「恢复」无「启用」",
        rejected.tags.some(([tx]) => tx.includes("未应用")) && !rejected.tags.some(([tx]) => tx.includes("提案"))
          && has(rejected, "btn-restore") && !has(rejected, "btn-enable"), JSON.stringify(rejected));
      let rejectedConf = null;
      if (has(rejected, "btn-restore")) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) rejectedConf = await readDialog();
      }
      const lastVersion = (await api(`/api/memories/${prU}/versions`)).json.length;
      check("归档面：恢复未应用的提案——确认正文写明恢复为待审、带链上最新版本号、恢复后重新待审；不转 danger",
        !!rejectedConf && rejectedConf.text.includes("恢复为待审") && rejectedConf.text.includes(`第 ${lastVersion} 版`)
          && rejectedConf.text.includes("重新进入待审面") && rejectedConf.danger === false,
        JSON.stringify({ ...(rejectedConf ?? { text: "确认框没有出现" }), lastVersion }));
      let tipPromise = Promise.resolve("");
      if (rejectedConf) {
        tipPromise = readTip();
        await dpage.click("#lt-confirm [data-ok]");
        await waitClosed();
      }
      // 回到待审的页面信号：详情页出「批准启用」按钮
      const backToPending = rejectedConf
        ? await eventually(() => !!document.querySelector("#page-body .actions-row #btn-approve")) : false;
      check("归档面：确认恢复 → 发的是回滚请求（恰一次、不是状态翻转）且 200",
        backToPending && posts.length === 1 && posts[0] === `/api/memories/${prU}/rollback/${lastVersion}`
          && rollbackStatus === 200,
        JSON.stringify({ posts, rollbackStatus, backToPending }));
      const restored = backToPending ? await head() : rejected;
      check("归档面：恢复后提案行回到待审、头部重新带「提案」tag、不出终态标注、不再有「恢复」",
        backToPending && restored.tags.some(([tx]) => tx.includes("提案")) && !restored.tags.some(([tx]) => tx.includes("应用"))
          && has(restored, "btn-approve") && !has(restored, "btn-restore"), JSON.stringify(restored));
      check("归档面：恢复后提示「已恢复」", backToPending && /已恢复/.test(await tipPromise), await tipPromise);
      const back = await api(`/api/memories/${prU}`);
      check("归档面：恢复后的提案行在服务端是待审、指针还在（重新是在途提案）",
        backToPending && back.json.status === "pending" && back.json.proposal_kind === "edit"
          && back.json.proposal_target === tTarget3,
        JSON.stringify({ status: back.json.status, kind: back.json.proposal_kind, target: back.json.proposal_target }));
      await dpage.goto(base + "/app/review");
      check("归档面：恢复后的提案行回到审核页待审面",
        backToPending && await eventually((x) =>
          !!document.querySelector(`button[data-status="active"][data-id="${x}"]`), prU), "");

      // 审核页行内「归档」的确认正文与详情页同口径：归档后的去处是「恢复」、
      // 没有「启用」（只读文案后取消——不发请求）
      let rowArchiveConf = { text: "（审核页没出该行的归档按钮）" };
      if (await eventually((x) => !!document.querySelector(`button[data-status="archived"][data-id="${x}"]`), prU)) {
        await dpage.click(`button[data-status="archived"][data-id="${prU}"]`);
        if (await dialogOpen()) {
          rowArchiveConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：审核页行内「归档」的确认文案同样说「恢复」、不说「再启用」",
        rowArchiveConf.text.includes("恢复") && !rowArchiveConf.text.includes("再启用"), rowArchiveConf.text);

      // 普通归档行：有「恢复」无「启用」；确认写明恢复为启用与版本号——版本是
      // 归档前那一版（归档行还能被编辑，编辑落下的归档态快照是链上最新一条，
      // 恢复目标要跳过它）；确认后回滚 200、行回到启用；全程没有状态翻转请求
      const plain = await mk("归档面 · 普通归档行");
      await approve(plain);
      // 归档原因带尖括号 / & / 引号：确认框正文整体转义一次——原因值要原字传进去
      const archiveReason = '人工归档 <b>& "备注"';
      await setRow(plain, "archived", archiveReason);
      // 归档之后这条行被编辑一次（详情页的编辑按钮对归档行也在）——链上多一条
      // 归档态快照，成为最新一条
      const pinAfterArchive = await api(`/api/memories/${plain}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
      const editAfterArchive = await api(`/api/memories/${plain}`, { method: "PATCH", body: JSON.stringify({ title: "归档面 · 归档后改的标题", confidence: 0.9 }) });
      const plainChain = (await api(`/api/memories/${plain}/versions`)).json;
      // 夹具读数：最新一条是编辑落下的归档态快照；归档前那一版 = 链上最后一条非归档快照
      const plainLatest = plainChain.at(-1)?.version_no;
      const plainLatestState = plainChain.at(-1)?.snapshot?.status;
      const plainVersion = plainChain.filter((x) => x.snapshot?.status && x.snapshot.status !== "archived").at(-1)?.version_no;
      posts.length = 0;
      rollbackStatus = null;
      await openDetail(plain);
      const archived = await head();
      check("归档面：普通归档行有「恢复」无「启用」，头部不出提案类标注",
        has(archived, "btn-restore") && !has(archived, "btn-enable")
          && archived.tags.every(([tx]) => !tx.includes("提案") && !tx.includes("应用")), JSON.stringify(archived));
      let plainConf = null;
      if (has(archived, "btn-restore")) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) plainConf = await readDialog();
      }
      check("归档面：普通归档行的恢复确认写明恢复为启用、版本是归档前那一版（跳过归档后编辑落下的最新一条）；不转 danger、不提提案",
        editAfterArchive.status === 200 && plainLatestState === "archived" && plainVersion < plainLatest
          && !!plainConf && plainConf.text.includes("恢复为启用") && plainConf.text.includes(`第 ${plainVersion} 版`)
          && !plainConf.text.includes(`第 ${plainLatest} 版`) && !plainConf.text.includes("提案") && plainConf.danger === false,
        JSON.stringify({ edit: editAfterArchive.status, plainVersion, plainLatest, plainLatestState,
          ...(plainConf ?? { text: "确认框没有出现" }) }));
      check("归档面：恢复确认点明将撤回归档后的修改（标题、置信度与置顶位）与归档原因（人工归档的行不出自动提炼的警示）",
        pinAfterArchive.status === 200 && !!plainConf && plainConf.text.includes("将撤回归档后的修改：标题")
          && plainConf.text.includes("置信度回到归档前") && plainConf.text.includes("置顶位回到归档前")
          && !plainConf.text.includes("类型回到归档前") && !plainConf.text.includes("所属范围回到归档前")
          && plainConf.text.includes(`归档原因：${archiveReason}`) && !plainConf.text.includes("自动提炼"),
        JSON.stringify({ pin: pinAfterArchive.status, ...(plainConf ?? { text: "确认框没有出现" }) }));
      // 读的是 textContent：转义一次 → 原字；转义两次 → 显示成实体原文
      check("归档面：恢复确认里的归档原因按原字显示（带尖括号 / & / 引号的原因不被转义两次）",
        !!plainConf && plainConf.text.includes(`归档原因：${archiveReason}`)
          && !plainConf.text.includes("&lt;") && !plainConf.text.includes("&amp;"),
        plainConf?.text ?? "确认框没有出现");
      if (plainConf) {
        await dpage.click("#lt-confirm [data-ok]");
        await waitClosed();
      }
      // 回到启用的页面信号：详情页出「禁用」按钮
      const backToActive = plainConf
        ? await eventually(() => !!document.querySelector("#page-body .actions-row #btn-archive")) : false;
      const revived = backToActive ? await head() : archived;
      check("归档面：普通归档行确认恢复 → 回滚 200、行回到启用、不再有「恢复」；全程没有状态翻转请求",
        backToActive && rollbackStatus === 200 && posts.length === 1
          && posts[0] === `/api/memories/${plain}/rollback/${plainVersion}`
          && revived.buttons.includes("btn-archive") && !revived.buttons.includes("btn-restore"),
        JSON.stringify({ posts, rollbackStatus, buttons: revived.buttons }));

      const plainAfter = backToActive ? (await api(`/api/memories/${plain}`)).json : null;
      check("归档面：归档后置顶过的行恢复后置顶位回到归档前",
        !!plainAfter && plainAfter.pinned === false, JSON.stringify({ pinned: plainAfter?.pinned ?? "（行没回到启用）" }));

      // 归档后类型与所属范围都变了的行：所属范围经同步 / 导入通道（按来源落库的
      // 更新分支——详情页没有改所属范围的入口，PATCH 也不经 scope；它按请求值
      // 写类型，所以先改范围），类型经详情页的编辑（PATCH）——撤回摘要要点名
      // 这两项，确认恢复后确实回到归档前
      const movedSrc = `probe://archive-face-${Date.now()}`;
      const upsert = (body, scope, mtime) => api("/api/memories/upsert-by-source", {
        method: "POST",
        body: JSON.stringify({ source: movedSrc, title: "归档面 · 归档后类型与所属范围都变了", body, scope, type: "semantic", mtime }),
      });
      const movedCreated = await upsert("按来源落库的正文——建行时的内容。", "team:demo", Date.now() / 1000);
      const moved = movedCreated.json?.id;
      if (moved) await setRow(moved, "archived");
      const scopeAfterArchive = moved ? await upsert("按来源落库的正文——归档后被同步通道改过一次。", "team:other", Date.now() / 1000 + 100) : { status: 0 };
      const typeAfterArchive = moved
        ? await api(`/api/memories/${moved}`, { method: "PATCH", body: JSON.stringify({ type: "episodic" }) }) : { status: 0 };
      const movedRow = moved ? (await api(`/api/memories/${moved}`)).json : null;
      check("归档面：夹具——归档后类型（经编辑）与所属范围（经按来源落库的更新分支）都变了、仍是归档态",
        movedCreated.status === 200 && typeAfterArchive.status === 200 && scopeAfterArchive.status === 200
          && movedRow?.type === "episodic" && movedRow?.scope === "team:other" && movedRow?.status === "archived",
        JSON.stringify({ created: movedCreated.status, type: typeAfterArchive.status, scope: scopeAfterArchive.status,
          skippedStale: scopeAfterArchive.json?.skipped_stale,
          row: movedRow && { type: movedRow.type, scope: movedRow.scope, status: movedRow.status } }));
      posts.length = 0;
      rollbackStatus = null;
      let movedConf = null;
      if (moved) {
        await openDetail(moved);
        if (await eventually(() => !!document.querySelector("#btn-restore"), null, 8000)) {
          await dpage.click("#btn-restore");
          if (await dialogOpen()) movedConf = await readDialog();
        }
      }
      check("归档面：归档后类型与所属范围都变过的行——恢复确认点名这两项回到归档前",
        !!movedConf && movedConf.text.includes("类型回到归档前") && movedConf.text.includes("所属范围回到归档前"),
        movedConf?.text ?? "确认框没有出现");
      let movedAfter = null;
      if (movedConf) {
        await dpage.click("#lt-confirm [data-ok]");
        await waitClosed();
        await eventually(() => !document.querySelector("#page-body .actions-row #btn-restore"), null, 15000);
        movedAfter = (await api(`/api/memories/${moved}`)).json;
      }
      check("归档面：确认恢复后类型与所属范围回到归档前（确认框点名的撤回确实发生）",
        !!movedAfter && movedAfter.type === "semantic" && movedAfter.scope === "team:demo",
        JSON.stringify(movedAfter && { type: movedAfter.type, scope: movedAfter.scope, status: movedAfter.status }));

      // 禁用确认文案：说可在详情页恢复，不再说「再启用」
      let disableConf = { text: "（行没有回到启用，禁用按钮不在）" };
      if (backToActive) {
        await dpage.click("#btn-archive");
        if (await dialogOpen()) {
          disableConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：禁用确认文案说「可在详情页恢复」、不再说「再启用」",
        disableConf.text.includes("恢复") && !disableConf.text.includes("再启用"), disableConf.text);

      // 没有可恢复的版本：版本链为空（取数失败的降级同形）与每条快照都是
      // 归档态 / 解析失败——两种都不出「恢复」（把版本链应答改写成这两种形态）；
      // plain 此刻是归档态（恢复没成时它本就还在归档态——幂等归档）
      await setRow(plain, "archived");
      const versionUrl = `**/api/memories/${plain}/versions`;
      for (const [label, chain] of [
        ["版本链为空", []],
        ["快照都是归档态或解析失败", [
          { version_no: 2, actor: "human:root", reason: "r", at: "2026-01-01T00:00:00Z", snapshot: null },
          { version_no: 1, actor: "human:root", reason: "s", at: "2026-01-01T00:00:00Z", snapshot: { status: "archived" } },
        ]],
      ]) {
        await dpage.route(versionUrl, (route) => route.fulfill({
          status: 200, contentType: "application/json", body: JSON.stringify(chain),
        }));
        await openDetail(plain);
        const noRevive = await head();
        check(`归档面：${label}的归档行不出「恢复」`,
          !noRevive.buttons.includes("btn-restore") && !noRevive.buttons.includes("btn-enable"), JSON.stringify(noRevive.buttons));
        await dpage.unroute(versionUrl);
      }
      // 对照：同一行放行真实版本链 → 「恢复」回来（上面的「不出」是版本链判定的
      // 结果，不是按钮根本没渲染过）
      await openDetail(plain);
      check("归档面：同一行放行真实版本链后「恢复」回来",
        (await head()).buttons.includes("btn-restore"), "");

      // 自动提炼归档的行：dream 归档没有翻案记忆（置顶是唯一豁免）——恢复确认
      // 带警示。浏览器级造不出 dream 的归档留痕（REST 的 actor 是账号），把版本链
      // 应答里归档那条快照改写成 actor=dream；放行真实应答后警示消失（对照）
      await dpage.route(versionUrl, async (route) => {
        const resp = await route.fetch();
        const body = await resp.json();
        for (const x of body) if (x.snapshot?.status && x.snapshot.status !== "archived") {
          x.actor = "dream"; x.reason = "upgraded to 01mdreamsemantic";
        }
        await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
      });
      await openDetail(plain);
      let dreamConf = null;
      if (await eventually(() => !!document.querySelector("#page-body .actions-row #btn-restore"), null)) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          dreamConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：自动提炼归档的行——恢复确认带归档原因与「可能再次归档、恢复之后再置顶」的警示（不说「同时置顶」——先置顶会被恢复撤掉）",
        !!dreamConf && dreamConf.text.includes("归档原因：upgraded to 01mdreamsemantic")
          && dreamConf.text.includes("自动提炼") && dreamConf.text.includes("可能再次归档")
          && dreamConf.text.includes("恢复之后再置顶") && !dreamConf.text.includes("同时置顶")
          && dreamConf.danger === false,
        dreamConf?.text ?? "确认框没有出现");
      await dpage.unroute(versionUrl);
      await openDetail(plain);
      const plainAgain = await head();
      let plainConfAgain = null;
      if (has(plainAgain, "btn-restore")) {
        await dpage.click("#btn-restore");
        if (await dialogOpen()) {
          plainConfAgain = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：同一行放行真实版本链后恢复确认不再带自动提炼的警示（对照）",
        !!plainConfAgain && !plainConfAgain.text.includes("自动提炼")
          && plainConfAgain.text.includes("归档原因：status change via REST"),
        plainConfAgain?.text ?? "确认框没有出现");

      // 矛盾态的提案行：详情页带「提案」tag、tooltip 说不会被应用；审核页
      // 矛盾段同一文案
      const tTarget4 = await mk("归档面 · 矛盾态提案的目标");
      await approve(tTarget4);
      const prC = await editProposal(tTarget4, "进矛盾段的提案内容，长度足够通过校验");
      await setRow(prC, "conflict");
      await openDetail(prC);
      const conflicted = await head();
      const conflictedTip = conflicted.tags.find(([tx]) => tx.includes("提案"))?.[1] ?? "";
      check("归档面：矛盾态的提案行在详情页带「提案」tag，tooltip 说不会被应用、不是将来时",
        conflicted.tags.some(([tx]) => tx.includes("提案")) && conflictedTip.includes("不会被应用")
          && !conflictedTip.includes("批准将"), JSON.stringify(conflicted));
      await dpage.goto(base + "/app/review");
      const conflictRowShown = await eventually((x) =>
        !!document.querySelector(`button[data-status="active"][data-id="${x}"]`), prC);
      const rowTip = conflictRowShown ? await dpage.$eval(`button[data-status="active"][data-id="${prC}"]`,
        (b) => b.closest("tr").querySelector(".lt-tag[title]")?.getAttribute("title") ?? "") : "";
      check("归档面：审核页矛盾段的提案行 tooltip 同样说不会被应用",
        conflictRowShown && rowTip.includes("不会被应用") && !rowTip.includes("批准将"), rowTip || "行没出现");
      // 收尾：本段造的两条提案行离开待审面与矛盾面——后面的批量段按待审段首页
      // 全选，多一条在途行会改变那一页的选择集
      await setRow(prU, "archived");
      await setRow(prC, "archived");

      // 版本链「回滚到此版」的确认点明状态变化：带指针的归档行回滚到待审态快照 =
      // 重新是在途提案——不能只像是一次无变化的内容回退（取消，不发请求）
      await openDetail(prU);
      posts.length = 0;
      let rbConf = null;
      if (await eventually(() => !!document.querySelector("[data-rb]"), null)) {
        const vno = await dpage.$eval("[data-rb]", (b) => b.dataset.rb);
        await dpage.click(`[data-rb="${vno}"]`);
        if (await dialogOpen()) {
          rbConf = await readDialog();
          await dpage.click("#lt-confirm [data-cancel]");
          await waitClosed();
        }
      }
      check("归档面：版本链「回滚到此版」的确认点明状态将变为待审、带指针的行追加「重新进入待审面」的备注；取消不发请求",
        !!rbConf && rbConf.text.includes("状态也将由「禁用」变为「待审」") && rbConf.text.includes("重新进入待审面")
          && posts.length === 0,
        JSON.stringify({ ...(rbConf ?? { text: "确认框没有出现" }), posts }));

      // 英文：标注与按钮都是英文（防漏译上屏裸键）
      await dpage.context().addCookies([{ name: "lt-lang", value: "en", url: base }]);
      await openDetail(pr2.json.id);
      const enDone = await head();
      check("归档面：英文下终态标注是「Applied」、恢复入口不出现",
        enDone.tags.some(([tx]) => tx === "Applied") && !enDone.buttons.includes("btn-restore"), JSON.stringify(enDone.tags));
      await openDetail(plain);
      const restoreBtn = await dpage.$("#btn-restore");
      check("归档面：英文下归档行的主操作是「Restore」",
        !!restoreBtn && (await dpage.$eval("#btn-restore", (b) => b.textContent.trim())) === "Restore",
        restoreBtn ? "" : "没有「恢复」按钮");
      await dpage.screenshot({ path: path.join(shots, "archive-restore-en.png"), fullPage: true });
      await dpage.context().close();
    }
```

- [ ] **Step 2: 控制台套件——审计摘要的治理位**（等待走软等待：变异轮里让该段异常中止的变异只能判 ERROR）

**`suite-console.cjs:2182–2276`（代码尖端 `5234b76f`，逐字）**

```js
  // ---- 审计摘要的治理位：两个应用类型的摘要把目标置顶位与
  // 知情位前置，再是提案与目标的短 id；存量事件（没有知情位键）不出知情 tag ----
  {
    const mkRow = async (title) => {
      const r = await api("/api/memories", {
        method: "POST",
        body: JSON.stringify({ type: "semantic", title, body: `${title} 的正文，用于浏览器级验证。`, scope: "team:demo" }),
      });
      if (r.status >= 300) throw new Error("seed failed " + r.status + " " + r.text);
      const a = await api(`/api/memories/${r.json.id}/status`, {
        method: "POST", body: JSON.stringify({ status: "active" }),
      });
      if (a.status >= 300) throw new Error("approve seed failed " + a.status + " " + a.text);
      return r.json.id;
    };
    const propose = async (target, body) => {
      const r = await api(`/api/memories/${target}/edit-proposal`, { method: "POST", body: JSON.stringify({ body }) });
      if (r.status >= 300) throw new Error("proposal seed failed " + r.status + " " + r.text);
      return r.json.id;
    };
    // 两条应用事件：知情批准置顶目标上的提案（目标已置顶 + 带键）、不带键的批准
    const pinnedT = await mkRow("审计摘要 · 置顶目标");
    const pin = await api(`/api/memories/${pinnedT}`, { method: "PATCH", body: JSON.stringify({ pinned: true }) });
    if (pin.status >= 300) throw new Error("pin seed failed " + pin.status + " " + pin.text);
    const informedP = await propose(pinnedT, "审计摘要验证用的提案内容，长度足够通过校验");
    const informed = await api(`/api/memories/${informedP}/status`, {
      method: "POST",
      body: JSON.stringify({ status: "active", reason: "review batch", expected_target_pinned: true }),
    });
    if (informed.status >= 300) throw new Error("informed approval failed " + informed.status + " " + informed.text);
    const plainT = await mkRow("审计摘要 · 未置顶目标");
    const plainP = await propose(plainT, "审计摘要验证用的第二条提案内容，长度足够通过校验");
    const plain = await api(`/api/memories/${plainP}/status`, { method: "POST", body: JSON.stringify({ status: "active" }) });
    if (plain.status >= 300) throw new Error("plain approval failed " + plain.status + " " + plain.text);
    const audit = (await api("/api/audit?kind=memory.edit_applied&limit=200")).json;
    const evOf = (pid) => (audit.events ?? []).find((e) => e.payload?.proposal_id === pid);
    const informedEv = evOf(informedP);
    const plainEv = evOf(plainP);
    if (!informedEv || !plainEv) throw new Error("applied events missing " + JSON.stringify(Object.keys(audit)));

    const page = await openApp("console-audit-brief", "/app/audit", "#toolbar");
    await page.selectOption('#toolbar select[name="kind"]', "memory.edit_applied");
    await page.click('#toolbar button[type="submit"]');
    // 软等待：限时内成立 → true，超时 → false（不抛）——条件不成立落在断言上，
    // 不让套件异常中止（与页面套件 8e 段同口径）
    const eventually = (fn, arg, ms = 10000) =>
      page.waitForFunction(fn, arg, { timeout: ms }).then(() => true, () => false);
    const brief = (id) => page.evaluate((x) => {
      const td = document.querySelector(`tr[data-x="${x}"] td:nth-child(4)`);
      if (!td) return { tags: [], code: [], row: false };
      return {
        tags: [...td.querySelectorAll(".lt-tag")].map((s) => s.textContent.trim()),
        code: [...td.querySelectorAll("code")].map((c) => c.textContent.trim()),
        row: true,
      };
    }, id);
    const rowsShown = await eventually((ids) => ids.every((x) => !!document.querySelector(`tr[data-x="${x}"]`)),
      [informedEv.id, plainEv.id]);
    const ib = await brief(informedEv.id);
    check("审计摘要：知情批准置顶目标的应用事件——「目标已置顶」「知情确认」两个位 tag 在前，其后是提案与目标的短 id",
      rowsShown && ib.tags.join("|") === "目标已置顶|知情确认" && ib.code.length === 2
        && ib.code[0] === informedP.slice(0, 12) && ib.code[1] === pinnedT.slice(0, 12),
      JSON.stringify(ib));
    const pb = await brief(plainEv.id);
    check("审计摘要：不带键的批准——摘要带「无知情确认」，不出「目标已置顶」",
      rowsShown && pb.tags.join("|") === "无知情确认" && pb.code.join() === [plainP.slice(0, 12), plainT.slice(0, 12)].join(),
      JSON.stringify(pb));
    // 展开行：全量载荷含知情位与调用方 reason
    await page.click(`tr[data-x="${informedEv.id}"]`);
    const detailShown = await eventually((id) => !!document.querySelector(`tr[data-detail="${id}"] pre`), informedEv.id);
    const detail = detailShown ? await page.textContent(`tr[data-detail="${informedEv.id}"] pre`) : "";
    check("审计摘要：展开行的载荷含知情位与调用方 reason",
      detailShown && detail.includes('"expected_target_pinned": true') && detail.includes('"reason": "review batch"'),
      detail.slice(0, 200));
    await page.screenshot({ path: path.join(shots, "console-audit-brief.png"), fullPage: true });
    // 存量形态：把审计应答里的知情位键摘掉再查——摘要不出任何知情 tag
    //（对照是上面同一条事件带「无知情确认」：差别只在键在不在）
    await page.route(/\/api\/audit\?/, async (route) => {
      const resp = await route.fetch();
      const body = await resp.json();
      for (const e of body.events ?? []) delete e.payload.expected_target_pinned;
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(body) });
    });
    await page.click('#toolbar button[type="submit"]');
    // 等这一行重读完成且不出知情 tag——等待条件与断言条件对齐
    const legacyDone = await eventually((id) => {
      const td = document.querySelector(`tr[data-x="${id}"] td:nth-child(4)`);
      return !!td && ![...td.querySelectorAll(".lt-tag")].some((s) => s.textContent.includes("知情"));
    }, plainEv.id);
    const legacy = await brief(plainEv.id);
    check("审计摘要：存量应用事件（载荷没有知情位键）——摘要不出任何知情 tag、短 id 照旧",
      legacyDone && legacy.tags.length === 0 && legacy.code.join() === pb.code.join(), JSON.stringify(legacy));
    await page.context().close();
  }
};
```

- [ ] **Step 3: 在未改的前端上跑红**（服务端 Task 1 已改；带 `--bin` 指向本批缓存的二进制）

Run: `cd /private/tmp/lt-n13-wt && scripts/ui-verify.sh --form dev --suite pages --bin /private/tmp/lt-n13-target/debug/lingtai`
Expected: **163 / 185**（`ui-pages-red-2.out`——本批断言各红在要修的那一点；第一遍红跑在旧前端上等「已应用」标注硬等超时异常中止，8e 段与 8c 尾全部改成软等待并入断言后重跑）

Run: `scripts/ui-verify.sh --form dev --suite console --bin /private/tmp/lt-n13-target/debug/lingtai`
Expected: **156 / 158**（`ui-console-red-1.out`——另 2 条新断言在旧前端上绿：展开行载荷那条靠的是已改的服务端，存量形态那条的判别力由变异给）

- [ ] **Step 4: Commit**（`test: 批 N 十三级浏览器级断言（二）——…` 是 `cb55f979`；整分支终审修复的断言在 `ded4f186a`、定向复审尾项的在 `5234b76f`）

```bash
git -C /private/tmp/lt-n13-wt add scripts/ui-verify/suite-pages.cjs scripts/ui-verify/suite-console.cjs
git -C /private/tmp/lt-n13-wt commit -m "test: 批 N 十三级浏览器级断言——归档面 8e 段与审计摘要的治理位"
```

### Task 3: 前端实现——恢复入口、提案行终态标注、审计摘要的治理位与文案键

**Files:**
- Modify: `crates/lingtai-server/static/js/common.js`（`PROPOSAL_APPLIED_REASON`、`proposalTag` 的 tooltip 按状态、`proposalEndTag`）
- Modify: `crates/lingtai-server/static/js/memory-detail.js`（「启用」→「恢复」、头部终态标注、版本链的终局、回滚确认点明状态变化）
- Modify: `crates/lingtai-server/static/js/audit.js`（两个应用类型的摘要前置治理位）
- Modify: `crates/lingtai-server/static/js/i18n.js`（两语各 24 键新增、1 键退役、2 键改写）

**Interfaces:**
- Consumes: Task 1 的 `PROPOSAL_ROW_ARCHIVED` 值（前端常量同值）与事件 payload 键；既有的 `POST /api/memories/{id}/rollback/{version_no}`、`GET /api/memories/{id}/versions`
- Produces: `proposalEndTag(m, applied)`（`true`「已应用」/ `false`「未应用」/ `null` 不出标注）、`isLiveProposal(m)`（既有）；详情页 DOM：归档行 `#btn-restore`（已应用的提案行不出）、头部 `.lt-tag`、确认框 `#lt-confirm[open] .lt-confirm-text`
- 设计要点（规格 §二）：「已应用」= 版本链里**有一条**应用归档快照（不是最新一条）；「恢复」= 回滚到新在前第一条快照 `status` 在场且非归档的版本；确认框正文整体由 `confirmAction` 转义一次——插值传原文

- [ ] **Step 1: 实现——`common.js` 的常量与两个共享函数**

**`common.js:76–101`（代码尖端 `5234b76f`，逐字）**

```js
// 提案被应用后提案行归档快照的 reason——与 lingtai_types::reasons::PROPOSAL_ROW_ARCHIVED
// 同值（static_ui 守卫钉两端逐字一致）：详情页据版本链里有没有应用快照判「已应用」
export const PROPOSAL_APPLIED_REASON = "proposal applied";

// 提案 / 置顶标注 tag（审核面与详情页共用；m = MemoryDto 同形）：提案行
// 「⚠ 提案」、行自身置顶「置顶行」、提案行且目标置顶「目标已置顶」（置顶
// 行上的提案不自动应用、恒留人审）。尾随空格供标题格拼接。提案 tag 的
// tooltip 按状态取：在途是将来时「批准将改写 / 下线目标」；其它状态上的提案
// 行不会被应用——将来时对它不成立。
export const proposalTag = (m) => m.proposal_kind
  ? `<span class="lt-tag gold" title="${esc(isLiveProposal(m)
    ? proposalTip(m, m.proposal_target?.slice(0, 8) ?? "?") : t("rev.proposal.dormant.tip"))}">⚠ ${t("rev.proposal.tag")}</span> `
  : "";
// 提案行的终态标注（带提案指针的归档行；applied 由详情页按版本链判）：true
// 「已应用」——终局，撤销去处是目标行的版本链；false「未应用」——可恢复；
// null 判不出（版本链为空）不出标注
export const proposalEndTag = (m, applied) => {
  if (applied == null) return "";
  const id = m?.proposal_target?.slice(0, 8) ?? "?";
  if (!applied) {
    return `<span class="lt-tag default" title="${esc(t("rev.proposal.unapplied.tip"))}">${t("rev.proposal.unapplied.tag")}</span> `;
  }
  const tip = m?.proposal_kind === "deprecate"
    ? t("rev.proposal.applied.deprecate.tip", { id }) : t("rev.proposal.applied.edit.tip", { id });
  return `<span class="lt-tag green" title="${esc(tip)}">${t("rev.proposal.applied.tag")}</span> `;
};
```

- [ ] **Step 2: 实现——`memory-detail.js`**（文件头注释一行、import、`render()` 的五处、回滚确认一处、新增的五个函数与 `restore()`）

**`memory-detail.js:5–5`（代码尖端 `5234b76f`，逐字）**

```js
//        （归档行的「恢复」——归档行转启用是必答 422 的死路，复活正门是版本链回滚）
```

**`memory-detail.js:6–6`（代码尖端 `5234b76f`，逐字）**

```js
import { $, api, esc, fmtAt, init, message, confirmAction, busy, modalForm, relAt, loadScopeNames, scopeHtml, actorTitle, isLiveProposal, proposalApproval, proposalTag, targetPinnedTag, PROPOSAL_APPLIED_REASON, proposalEndTag } from "./common.js";
```

`render()`——恢复目标与终局判定、主按钮、版本链卡片、回滚按钮、事件绑定：

**`memory-detail.js:174–179`（代码尖端 `5234b76f`，逐字）**

```js
  const m = state.m;
  const vers = sortedVersions();
  const propTags = proposalHeadTags(m, vers);
  // 归档行的恢复目标：归档前最后一版；已应用的提案行是终局，不给恢复
  const applied = m.status === "archived" && !!m.proposal_kind ? proposalApplied(vers) : false;
  const restoreTo = m.status === "archived" && !applied ? restoreVersion(vers) : null;
```

**`memory-detail.js:198–200`（代码尖端 `5234b76f`，逐字）**

```js
        ${m.status === "pending" ? `<button class="lt-btn primary sm" id="btn-approve">${t("mem.btn.approve")}</button>` : ""}
        ${m.status === "active" ? `<button class="lt-btn danger sm" id="btn-archive">${t("mem.btn.archive")}</button>` : ""}
        ${restoreTo ? `<button class="lt-btn primary sm" id="btn-restore">${t("mem.btn.restore")}</button>` : ""}
```

**`memory-detail.js:206–207`（代码尖端 `5234b76f`，逐字）**

```js
  <div class="lt-card-head"><span>${t("mem.versions.title", { n: esc(state.vers.length) })}</span></div>
  ${applied ? `<div class="lt-card-body" style="padding-bottom:0">${t("mem.versions.final.note")}</div>` : ""}
```

**`memory-detail.js:217–220`（代码尖端 `5234b76f`，逐字）**

```js
          <td style="text-align:right">
            <button class="lt-btn sm" data-diff="${v.version_no}">${t("mem.versions.diff")}</button>
            ${rollbackOffered(v, applied) ? `<button class="lt-btn sm danger-ghost" data-rb="${v.version_no}">${t("mem.versions.rollback")}</button>` : ""}
          </td>
```

**`memory-detail.js:243–245`（代码尖端 `5234b76f`，逐字）**

```js
  const ap = $("btn-approve"); if (ap) ap.onclick = () => setStatus("active");
  const ar = $("btn-archive"); if (ar) ar.onclick = () => setStatus("archived");
  const rs = $("btn-restore"); if (rs) rs.onclick = () => restore(rs);
```

版本链「回滚到此版」的确认——目标快照的状态与当前不同就点明：

**`memory-detail.js:262–271`（代码尖端 `5234b76f`，逐字）**

```js
      if (tgt && state.m) {
        const parts = diffSummary(tgt, state.m).map((c) => `${FIELD_LABEL()[c.k]} ${c.n}`);
        if (parts.length) body = `${t("mem.rb.summary")}: ${parts.join("; ")}\n${body}`;
        // 回滚连同状态一起覆盖——目标快照的状态与当前不同就点明（提案行的批准 /
        // 归档不改内容，只看内容摘要会像是无变化）；带指针的行回到待审 = 重新是在途
        // 提案，追加备注
        if (tgt.status && tgt.status !== state.m.status) {
          body += `\n${t("mem.rb.status.change", statusVars(state.m.status, tgt.status))}`;
          if (state.m.proposal_kind && tgt.status === "pending") body += `\n${t("mem.restore.proposal.note")}`;
        }
```

新增的函数（`sortedVersions` 起到 `restore()` 结束）：

**`memory-detail.js:320–409`（代码尖端 `5234b76f`，逐字）**

```js
// 版本链新在前（展示与终态判定共用）
const sortedVersions = () => [...state.vers].sort((a, b) => b.version_no - a.version_no);

// 头部提案标注：不带指针的行不出；在途 = 提案 tag + 目标置顶 tag；归档 = 终态
// 标注（已应用 / 未应用，按版本链判）；其它状态（矛盾 / 启用）= 提案 tag——
// tooltip 说明它不会被应用
function proposalHeadTags(m, vers) {
  if (!m.proposal_kind) return "";
  if (isLiveProposal(m)) return (proposalTag(m) + targetPinnedTag(m)).trimEnd();
  if (m.status === "archived") return proposalEndTag(m, proposalApplied(vers)).trimEnd();
  return proposalTag(m).trimEnd();
}

// 归档的提案行是否已应用：版本链里有一条应用归档快照就是——看的是链上
// 有没有，不是最新一条（之后的置顶 / 编辑各落一条新快照，按最新一条判会
// 翻回「未应用」并重新给出恢复入口）；版本链为空（含取数失败降级）判不出
// → null
function proposalApplied(vers) {
  if (!vers.length) return null;
  return vers.some((x) => x.reason === PROPOSAL_APPLIED_REASON);
}

// 归档行的恢复目标：新在前第一条快照状态在场且不是归档态的版本——回滚到它
// 就是回到归档前；没有这样的版本 → null（不出恢复入口）
function restoreVersion(vers) {
  return vers.find((x) => {
    const s = snapOf(x)?.status;
    return !!s && s !== "archived";
  }) ?? null;
}

// 状态名插值（受控文案；快照缺 status 时回落原值。正文统一由 confirmAction
// 转义——这里再转一次会显示成实体原文）
const statusVars = (from, to, v) => ({
  status: STATUS_NAME[from] ?? from,
  from: STATUS_NAME[from] ?? from,
  to: STATUS_NAME[to] ?? to,
  v,
});
const DREAM_ACTOR = "dream";

// 版本链的「回滚到此版」对哪些版本提供：已应用的提案行是终局——回到非归档态
// 的回滚不提供（会让它重新在途、同一次改写可再发生）；归档后的内容修改仍可回退
const rollbackOffered = (v, applied) => {
  const s = snapOf(v)?.status;
  return !(applied && s && s !== "archived");
};

// 归档行「恢复」：确认框写明恢复成哪种状态与版本号、将撤回的归档后修改
//（标题 / 正文 / 标签的变化量与类型 / 所属范围 / 置信度 / 置顶位）、归档原因
//（未应用的提案行另点明恢复后重新待审；dream 归档的行警示会被重判），确认后
// 发既有的回滚端点
async function restore(btn) {
  const m = state.m;
  const v = restoreVersion(sortedVersions());
  if (!v) return;
  const snap = snapOf(v);
  const status = snap?.status;
  const lines = [];
  // 归档后这条行被改过（详情页的编辑 / 置顶按钮对归档行也在）——恢复会把
  // 这些修改连同置顶位一起撤回，先说清楚。回滚的覆盖集里还有类型 / 所属
  // 范围 / 置信度——逐个比，变了就点名
  const undone = diffSummary(snap ?? {}, m).map((c) => `${FIELD_LABEL()[c.k]} ${c.n}`);
  if (snap?.type && snap.type !== m.type) undone.push(t("mem.restore.undo.type"));
  if (snap?.scope && snap.scope !== m.scope) undone.push(t("mem.restore.undo.scope"));
  if (typeof snap?.confidence === "number" && snap.confidence !== m.confidence) {
    undone.push(t("mem.restore.undo.confidence", { v: snap.confidence.toFixed(2) }));
  }
  if (typeof snap?.pinned === "boolean" && snap.pinned !== m.pinned) undone.push(t("mem.restore.undo.pin"));
  if (undone.length) lines.push(t("mem.restore.undo", { changes: undone.join("; ") }));
  lines.push(t("mem.restore.body", statusVars(status, null, v.version_no)));
  // 归档操作的留痕就是目标快照自己的 reason / actor：dream 归档的行没有翻案
  // 记忆（置顶是唯一豁免）——恢复后下一轮提炼可能再次归档
  if (v.reason) lines.push(t("mem.restore.archived.by", { reason: v.reason }));
  if (v.actor === DREAM_ACTOR) lines.push(t("mem.restore.dream.note"));
  if (m.proposal_kind) lines.push(t("mem.restore.proposal.note"));
  const conf = {
    title: t("mem.restore.title"),
    body: lines.join("\n"),
    okText: t("mem.btn.restore"),
  };
  if (!(await confirmAction(conf))) return;
  const done = busy(btn);
  await guard(async () => {
    await api(`/api/memories/${encodeURIComponent(id)}/rollback/${v.version_no}`, { method: "POST" });
    message(t("mem.restore.done"));
    await reload();
  });
  done();
}
```

- [ ] **Step 3: 实现——`audit.js`**（文件头注释一行、`briefOf`、调用点）

**`audit.js:3–3`（代码尖端 `5234b76f`，逐字）**

```js
// 两个提案应用类型的摘要把治理位（目标置顶位、知情位）前置。
```

**`audit.js:35–50`（代码尖端 `5234b76f`，逐字）**

```js
// 行摘要：两个应用类型前置治理位——目标置顶位、知情位（带键的批准 → 知情确认；
// 没带键 → 无知情确认；载荷里没有这个键的存量事件不出），再是提案与目标的短
// id；其余类型照旧走通用截断。返回 HTML（载荷里的值都经 esc）
const APPLIED_KINDS = new Set(["memory.edit_applied", "memory.deprecate_applied"]);
const briefOf = (e) => {
  const p = e.payload && typeof e.payload === "object" && !Array.isArray(e.payload) ? e.payload : {};
  if (!APPLIED_KINDS.has(e.kind)) return esc(brief(p));
  const bits = [];
  if (p.target_pinned === true) bits.push(`<span class="lt-tag gold">${t("audit.brief.pinned")}</span>`);
  const informed = p.expected_target_pinned;
  if (informed === true || informed === false) bits.push(`<span class="lt-tag green">${t("audit.brief.informed")}</span>`);
  else if (informed === null) bits.push(`<span class="lt-tag default">${t("audit.brief.uninformed")}</span>`);
  const short = (v) => `<code>${esc(String(v ?? "").slice(0, 12))}</code>`;
  bits.push(t("audit.brief.applied", { proposal: short(p.proposal_id), target: short(p.target_id) }));
  return bits.join(" ");
};
```

**`audit.js:120–120`（代码尖端 `5234b76f`，逐字）**

```js
            ${briefOf(e)}</td>
```

- [ ] **Step 4: 实现——文案键两语**（`mem.btn.enable` 退役为 `mem.btn.restore`；`mem.st.archived.body` 与审核页行内归档的 `rev.st.archive.body` 不再写「可再启用」）

**`i18n.js`（代码尖端 `5234b76f`，逐字——相对基线新增与改写的行；zh 表 26 行、en 表 26 行）**

zh 表：

```js
    "mem.btn.restore": "恢复",
    "mem.versions.final.note": "已应用的提案是终局：回到非归档状态的回滚不提供（撤销请到目标行的版本链回滚）；归档后的内容修改仍可回退。",
    "mem.rb.status.change": "状态也将由「{from}」变为「{to}」。",
    "mem.st.archived.body": "禁用后该记忆不再参与检索，可在详情页恢复到禁用前的状态。",
    "mem.restore.title": "恢复确认",
    "mem.restore.body": "恢复为{status}（第 {v} 版）？当前状态将作为新版本入链，可再回滚。",
    "mem.restore.done": "已恢复",
    "mem.restore.undo": "将撤回归档后的修改：{changes}。",
    "mem.restore.undo.pin": "置顶位回到归档前",
    "mem.restore.archived.by": "归档原因：{reason}",
    "mem.restore.dream.note": "这是自动提炼归档的行——恢复后下一轮提炼可能再次归档；要长期保留，请在恢复之后再置顶（恢复会撤回归档后的置顶）。",
    "mem.restore.undo.type": "类型回到归档前",
    "mem.restore.undo.scope": "所属范围回到归档前",
    "mem.restore.undo.confidence": "置信度回到归档前（{v}）",
    "mem.restore.proposal.note": "这是未应用的提案——恢复后它重新进入待审面，再次批准会改写或下线目标。",
    "rev.proposal.dormant.tip": "提案行已不在待审面——不会被应用，目标行不受影响。",
    "rev.proposal.applied.tag": "已应用",
    "rev.proposal.applied.edit.tip": "提案已应用过——当次改写了目标行 #{id}。撤销请到目标行的版本链回滚。",
    "rev.proposal.applied.deprecate.tip": "提案已应用过——当次下线了目标行 #{id}。撤销请到目标行的版本链回滚。",
    "rev.proposal.unapplied.tag": "未应用",
    "rev.proposal.unapplied.tip": "提案未应用就归档。恢复后会重新进入待审面。",
    "rev.st.archive.body": "记忆 {id}… 禁用下架？禁用后不再参与检索，可在详情页恢复到禁用前的状态。",
    "audit.brief.pinned": "目标已置顶",
    "audit.brief.informed": "知情确认",
    "audit.brief.uninformed": "无知情确认",
    "audit.brief.applied": "提案 {proposal} → 目标 {target}",
```

en 表：

```js
    "mem.btn.restore": "Restore",
    "mem.versions.final.note": "An applied proposal is final: rollbacks that would leave the archived state are not offered here (to undo, roll back the target row's version chain); content edits made after archiving can still be reverted.",
    "mem.rb.status.change": "The status also changes from \"{from}\" to \"{to}\".",
    "mem.st.archived.body": "Once disabled, this memory is excluded from retrieval; it can be restored to its pre-disable state on the detail page.",
    "mem.restore.title": "Restore confirmation",
    "mem.restore.body": "Restore to {status} (v{v})? The current state will be chained as a new version and can be rolled back again.",
    "mem.restore.done": "Restored",
    "mem.restore.undo": "Edits made after archiving will be undone: {changes}.",
    "mem.restore.undo.pin": "the pinned flag returns to its pre-archive state",
    "mem.restore.archived.by": "Archived with reason: {reason}",
    "mem.restore.dream.note": "This row was archived by automatic distillation — the next distillation round may archive it again; to keep it, pin it after restoring (restoring undoes a pin made after archiving).",
    "mem.restore.undo.type": "the type returns to its pre-archive value",
    "mem.restore.undo.scope": "the scope returns to its pre-archive value",
    "mem.restore.undo.confidence": "the confidence returns to its pre-archive value ({v})",
    "mem.restore.proposal.note": "This proposal was not applied — once restored it returns to the review queue, and approving it again rewrites or retires the target.",
    "rev.proposal.dormant.tip": "This proposal row is no longer in the review queue — it will not be applied and the target row is untouched.",
    "rev.proposal.applied.tag": "Applied",
    "rev.proposal.applied.edit.tip": "Applied — this proposal rewrote target #{id}. To undo, roll back the target row's version chain.",
    "rev.proposal.applied.deprecate.tip": "Applied — this proposal retired target #{id}. To undo, roll back the target row's version chain.",
    "rev.proposal.unapplied.tag": "Not applied",
    "rev.proposal.unapplied.tip": "Archived without being applied. Restoring it returns it to the review queue.",
    "rev.st.archive.body": "Disable memory {id}…? Once disabled it is excluded from retrieval; it can be restored to its pre-disable state on the detail page.",
    "audit.brief.pinned": "Target pinned",
    "audit.brief.informed": "Informed approval",
    "audit.brief.uninformed": "No informed approval",
    "audit.brief.applied": "Proposal {proposal} → target {target}",
```

退役与改写前的旧行（两表同删 `mem.btn.enable`；两条归档确认文案的旧值——都写着「可再启用」）：

```js
    "mem.btn.enable": "启用",
    "mem.st.archived.body": "禁用后该记忆不再参与检索，可在详情页再启用。",
    "rev.st.archive.body": "记忆 {id}… 禁用下架？禁用后不再参与检索，可在详情页再启用。",
    "mem.btn.enable": "Enable",
    "mem.st.archived.body": "Once disabled, this memory is excluded from retrieval; it can be re-enabled on the detail page.",
    "rev.st.archive.body": "Disable memory {id}…? Once disabled it is excluded from retrieval; it can be re-enabled on the detail page.",
```

- [ ] **Step 5: 跑绿**（源码树形态；读数是最终形态上的——含整分支终审修复与定向复审尾项）

Run: `scripts/ui-verify.sh --form dev --suite pages --bin /private/tmp/lt-n13-target/debug/lingtai`
Expected: **197 / 197 passed**（`ui-pages-fix-7.out`）

Run: `scripts/ui-verify.sh --form dev --suite console --bin /private/tmp/lt-n13-target/debug/lingtai`
Expected: **158 / 158 passed**（`ui-console-fix-4.out`）

- [ ] **Step 6: 静态守卫与 lint**

Run: `cargo test -q -p lingtai-server --test static_ui && node scripts/ui-verify/syntax-check.cjs && cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings`
Expected: 43 passed；语法门 rc=0；fmt 与 clippy 干净

- [ ] **Step 7: Commit**（`feat: 批 N 十三级前端实现（三）——…` 是 `f9f107e7`；整分支终审修复是 `ded4f186a`；定向复审尾项是 `5234b76f`）

```bash
git -C /private/tmp/lt-n13-wt add crates/lingtai-server/static/js
git -C /private/tmp/lt-n13-wt commit -m "feat: 批 N 十三级前端实现——归档行的「恢复」、提案行终态标注、审计摘要的治理位"
```

### Task 4: 门与变异（读数由脚本从落盘文件读出；口径与逐条表见规格 §六）

- [ ] **Step 1: 变异核验**——36 条（前端 29、服务端 7）全部 killed，每条 killed 的杀点里都有它的目标断言（`mut_expect.py` 交叉断言）
- [ ] **Step 2: 浏览器级全套（两形态三套件，`--build`）**——829 / 829（245 秒；源码·页面套件 197、源码·OAuth 授权流套件 59、源码·管理控制台套件 158、发布·沙箱自检 1、发布·页面套件 197、发布·OAuth 授权流套件 59、发布·管理控制台套件 158）
- [ ] **Step 3: 全量门**——ALL PASS，2517 / 0 / 101（475 秒；四段 449 + 18 + 8 + 0）；起跑瞬间宿主 load1 读数 9.57；测试目标数不变，较上一校准（2511）净增 6 例——lingtai-types 单元用例 `proposal_row_archived_constant`、lingtai-memory 集成用例 `applied_events_carry_informed_consent_and_reason` 与 `generic_status_path_rejects_reserved_applied_reason`、lingtai-server 集成用例 `applied_event_is_auditable_in_full_but_projected_for_subscribers` 与 `reserved_applied_reason_is_rejected_on_both_status_faces`、`static_ui` 守卫 `archived_rows_restore_via_rollback_and_share_the_applied_reason`。
- [ ] **Step 4: accept-m3**——ALL PASS；有一处按脚本设计的 SKIP——宿主无 pg_dump / pg_restore，PG 段的快照与灾备冒烟断言跳过（脚本启动时已核对 warn，不算失败）；其余全过——段 A（sqlite 核心链）、段 B（PG 核心链，独立库、收尾已清）、段 C（两后端等价抽检：4 条逐字段一致、scope 集合与 transcript 通道 session_id 集合一致）
- [ ] **Step 5: 审查链**——控制者自查（任务审查之前）读码量出两个规格缺口 → `3262d3ca` + `ee34cddd`；任务审查（sonnet，只读）Approved（0 Critical / 0 Important / 4 Minor）→ `1309b6130`；整分支终审（opus，只读）With fixes（0 Critical / 4 Important / 10 Minor）→ `ded4f186a`；定向复审（opus，只读）四条 Important 全部 ADDRESSED、修复 diff 没有引入 Critical / Important → 复审尾项 `5234b76f`。裁定 R-13-1 ～ R-13-17 与如实记档项（没有落盘的红证据、提交信息里的一处计数错）在规格 §六。

### Task 5: 文档

**Files:**
- Modify: `docs/api.md`、`docs/api.zh-CN.md`（回滚端点是「恢复」的落点、保留 reason、提案 tag 与终态标注、事件 payload 的 additive 键与 webhook）
- Modify: `docs/architecture.md`、`docs/architecture.zh-CN.md`（审计事件段与已知边界）
- Modify: `docs/testing.md`、`docs/testing.zh-CN.md`（页面套件与控制台套件的清单句、校准句）
- Modify: `docs/milestones.md`、`docs/milestones.zh-CN.md`（本批行）
- Modify: `docs/specs/README.md`（索引行）、`docs/specs/2026-12-21-archive-restore-proposal-audit.md`（§六 与状态头）
- Modify: `CLAUDE.md`（关键结构决策里的保留 reason 一句）

- [ ] **Step 1: 逐处对码后改写**（现文落笔前核过；读数不手抄）
- [ ] **Step 2: Commit**（`docs: 批 N 十三级文档——…` 与收口提交 `docs: 批 N 十三级收口——…`）

```bash
git -C /private/tmp/lt-n13-wt add docs CLAUDE.md
git -C /private/tmp/lt-n13-wt commit -m "docs: 批 N 十三级文档——api / architecture / testing / milestones 两语随动、规格 §六 与索引"
```

## 自检（落笔时）

- 规格 §二 九条 ↔ 任务：第 1 条（恢复入口）Task 3 Step 2 + Task 2 的 8e 段；第 2 条（已应用不提供恢复、版本链同页终局）Task 3 Step 1 / 2；第 3 条（终态标注）Task 3 Step 1 / 2；第 4 条（审计摘要）Task 3 Step 3 + Task 2 Step 2；第 5 条（事件 additive 键）Task 1 Step 5 / 7；第 6 条（非在途 tooltip）Task 3 Step 1；第 7 条（保留 reason）Task 1 Step 5 / 7；第 8 条（文案）Task 3 Step 4；第 9 条（已应用判定按链上有没有）Task 3 Step 2 + `static_ui` 守卫。
- 占位扫描：本文件的代码块都是从代码尖端 `5234b76f` 按行号逐字抽取的（28 个片段，行号与首尾行由生成器断言）；读数都从落盘文件读出。
- 接口一致：`PROPOSAL_APPLIED_REASON`（common.js）== `PROPOSAL_ROW_ARCHIVED`（types）；`proposalEndTag(m, applied)` 的 `applied` 由 `proposalApplied(vers)` 给（`null` / `true` / `false`）；`rollbackOffered(v, applied)` 复用 `render()` 的 `applied`；`briefOf(e)` 的调用点只有一处。
